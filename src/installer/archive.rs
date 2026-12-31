use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use super::types::{InstallerError, Result};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_entries: u64,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 20_000,
            max_entry_bytes: 2 * 1024 * 1024 * 1024,
            max_total_bytes: 4 * 1024 * 1024 * 1024,
        }
    }
}

fn invalid(message: &str) -> InstallerError {
    InstallerError::operational("ARCHIVE_INVALID", message)
}

fn extraction_failed(message: &str) -> InstallerError {
    InstallerError::operational("EXTRACTION_FAILED", message)
}

pub fn safe_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.is_empty() || bytes[0] == b'/' || bytes[0] == b'\\' {
        return false;
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    if bytes.contains(&b'\\') || bytes.contains(&0) {
        return false;
    }
    !path.split('/').any(|part| part == "..")
}

fn open_archive(archive_path: &Path) -> Result<zip::ZipArchive<fs::File>> {
    let file = fs::File::open(archive_path).map_err(|_| invalid("could not open ZIP archive"))?;
    zip::ZipArchive::new(file).map_err(|_| invalid("ZIP central directory is invalid"))
}

pub fn validate_zip(archive_path: &Path, limits: Limits) -> Result<()> {
    let mut archive = open_archive(archive_path)?;
    let mut total: u64 = 0;
    if archive.len() as u64 > limits.max_entries {
        return Err(invalid("ZIP archive exceeds safety limits"));
    }
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|_| invalid("ZIP entry is invalid"))?;
        let size = entry.size();
        if size > limits.max_entry_bytes {
            return Err(invalid("ZIP archive exceeds safety limits"));
        }
        total = total
            .checked_add(size)
            .ok_or_else(|| invalid("ZIP archive exceeds safety limits"))?;
        if total > limits.max_total_bytes {
            return Err(invalid("ZIP archive exceeds safety limits"));
        }
        let name = entry.name().map_err(|_| invalid("ZIP entry is invalid"))?;
        if name.is_empty() {
            return Err(invalid("ZIP archive exceeds safety limits"));
        }
        if !safe_path(&name) {
            return Err(invalid("archive contains an unsafe path"));
        }
    }
    Ok(())
}

pub fn zip_entry_names(archive_path: &Path) -> Result<Vec<String>> {
    let mut archive = open_archive(archive_path)?;
    let mut names = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|_| invalid("ZIP entry is invalid"))?;
        let name = entry.name().map_err(|_| invalid("ZIP entry is invalid"))?;
        names.push(name.into_owned());
    }
    Ok(names)
}

pub struct ZstdStream {
    sender: Option<mpsc::SyncSender<Vec<u8>>>,
    decoder: Option<std::thread::JoinHandle<Result<()>>>,
}

impl ZstdStream {
    pub fn start(destination: &Path) -> Self {
        let (sender, receiver) = mpsc::sync_channel(4);
        let destination = destination.to_path_buf();
        let decoder = std::thread::spawn(move || {
            let input = Received {
                receiver,
                pending: Vec::new(),
                offset: 0,
            };
            decode_zstd_from(input, &destination)
        });
        Self {
            sender: Some(sender),
            decoder: Some(decoder),
        }
    }

    pub fn finish(mut self) -> Result<()> {
        self.sender = None;
        self.decoder
            .take()
            .expect("the decoder is only taken by finish")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
}

impl Write for ZstdStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(sender) = &self.sender {
            if sender.send(bytes.to_vec()).is_err() {
                self.sender = None;
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for ZstdStream {
    fn drop(&mut self) {
        self.sender = None;
        if let Some(decoder) = self.decoder.take() {
            let _ = decoder.join();
        }
    }
}

struct Received {
    receiver: mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
    offset: usize,
}

impl Read for Received {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.offset == self.pending.len() {
            match self.receiver.recv() {
                Ok(next) => {
                    self.pending = next;
                    self.offset = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let count = buf.len().min(self.pending.len() - self.offset);
        buf[..count].copy_from_slice(&self.pending[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}

fn decode_zstd_from(input: impl Read, destination: &Path) -> Result<()> {
    let mut decoder =
        ruzstd::decoding::StreamingDecoder::new_with_max_window_size(input, 128 * 1024 * 1024)
            .map_err(|_| invalid("invalid zstd frame"))?;
    let mut output = fs::File::create_new(destination)
        .map_err(|_| extraction_failed("could not stage decoded archive"))?;
    let limit = Limits::default().max_total_bytes + 64 * 1024 * 1024;
    let size = io::copy(&mut decoder.by_ref().take(limit + 1), &mut output)
        .map_err(|_| invalid("could not decode zstd archive"))?;
    if size > limit {
        return Err(invalid("decoded archive exceeds safety limits"));
    }
    if decoder
        .decoder
        .get_checksum_from_data()
        .is_some_and(|checksum| Some(checksum) != decoder.decoder.get_calculated_checksum())
    {
        return Err(invalid("zstd content checksum does not match"));
    }
    if decoder
        .into_inner()
        .read(&mut [0u8; 1])
        .map_err(|_| invalid("could not finish zstd archive"))?
        != 0
    {
        return Err(invalid("zstd archive contains trailing frames or bytes"));
    }
    Ok(())
}

pub struct ValidatedArchive<'a> {
    path: &'a Path,
    names: Vec<String>,
}

impl ValidatedArchive<'_> {
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn extract(&self, destination: &Path) -> Result<()> {
        if self
            .path
            .extension()
            .is_some_and(|extension| extension == "tar")
        {
            extract_tar(self.path, destination)
        } else {
            extract_zip(self.path, destination)
        }
    }
}

pub fn validate_archive(path: &Path, limits: Limits) -> Result<ValidatedArchive<'_>> {
    let names = if path.extension().is_some_and(|extension| extension == "tar") {
        validate_tar(path, limits)?
    } else {
        validate_zip(path, limits)?;
        zip_entry_names(path)?
    };
    Ok(ValidatedArchive { path, names })
}

fn open_tar(path: &Path) -> Result<tar::Archive<fs::File>> {
    fs::File::open(path)
        .map(tar::Archive::new)
        .map_err(|_| invalid("could not open TAR archive"))
}

fn validate_tar(path: &Path, limits: Limits) -> Result<Vec<String>> {
    let mut archive = open_tar(path)?;
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut total = 0u64;
    for entry in archive
        .entries()
        .map_err(|_| invalid("invalid TAR archive"))?
    {
        let mut entry = entry.map_err(|_| invalid("invalid TAR entry"))?;
        let bytes = entry.path_bytes();
        let name = std::str::from_utf8(&bytes).map_err(|_| invalid("invalid TAR path"))?;
        if !safe_path(name) || !safe_path(&String::from_utf8_lossy(&entry.header().path_bytes())) {
            return Err(invalid("archive contains an unsafe path"));
        }
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(invalid("TAR archive contains a link or unsupported entry"));
        }
        let normalized = name
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .collect::<Vec<_>>()
            .join("/")
            .to_lowercase();
        if normalized.is_empty() || !seen.insert(normalized) {
            return Err(invalid("TAR archive contains duplicate paths"));
        }
        let name = name.to_string();
        total = total
            .checked_add(entry.size())
            .ok_or_else(|| invalid("TAR archive exceeds safety limits"))?;
        if names.len() as u64 >= limits.max_entries
            || entry.size() > limits.max_entry_bytes
            || total > limits.max_total_bytes
        {
            return Err(invalid("TAR archive exceeds safety limits"));
        }
        let copied =
            io::copy(&mut entry, &mut io::sink()).map_err(|_| invalid("truncated TAR entry"))?;
        if copied != entry.size() {
            return Err(invalid("truncated TAR entry"));
        }
        names.push(name);
    }
    Ok(names)
}

fn extract_tar(path: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)
        .map_err(|_| extraction_failed("could not create extraction directory"))?;
    let mut archive = open_tar(path)?;
    let mut files = Vec::new();
    for entry in archive
        .entries()
        .map_err(|_| invalid("invalid TAR archive"))?
    {
        let mut entry = entry.map_err(|_| invalid("invalid TAR entry"))?;
        let name = String::from_utf8(entry.path_bytes().into_owned())
            .map_err(|_| invalid("invalid TAR path"))?;
        if entry.header().entry_type().is_dir() {
            if !entry
                .unpack_in(destination)
                .map_err(|_| extraction_failed("could not extract TAR directory"))?
            {
                return Err(invalid("archive contains an unsafe path"));
            }
            continue;
        }
        let mut hasher = crc32fast::Hasher::new();
        let mut content = vec![0u8; 64 * 1024];
        let size = entry.size();
        let mode = entry
            .header()
            .mode()
            .map_err(|_| invalid("invalid TAR permissions"))?;
        let output_path = destination.join(&name);
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|_| extraction_failed("could not extract TAR entry"))?;
        }
        let mut output = fs::File::create_new(&output_path)
            .map_err(|_| extraction_failed("could not extract TAR entry"))?;
        loop {
            let count = entry
                .read(&mut content)
                .map_err(|_| invalid("truncated TAR entry"))?;
            if count == 0 {
                break;
            }
            hasher.update(&content[..count]);
            std::io::Write::write_all(&mut output, &content[..count])
                .map_err(|_| extraction_failed("could not extract TAR entry"))?;
        }
        drop(output);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&output_path, fs::Permissions::from_mode(mode & 0o777))
                .map_err(|_| extraction_failed("could not set TAR permissions"))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        files.push(PlannedEntry {
            index: 0,
            name,
            size,
            crc32: hasher.finalize(),
        });
    }
    for file in &files {
        verify_extracted_crc(file, destination)?;
    }
    Ok(())
}

struct PlannedEntry {
    index: usize,
    name: String,
    size: u64,
    crc32: u32,
}

pub fn extract_zip(archive_path: &Path, destination: &Path) -> Result<()> {
    validate_zip(archive_path, Limits::default())?;
    fs::create_dir_all(destination)
        .map_err(|_| extraction_failed("could not create extraction directory"))?;
    let mut files: Vec<PlannedEntry> = Vec::new();
    {
        let mut archive = open_archive(archive_path)?;
        for index in 0..archive.len() {
            let entry = archive
                .by_index_raw(index)
                .map_err(|_| extraction_failed("could not extract ZIP archive"))?;
            let name = entry
                .name()
                .map_err(|_| extraction_failed("could not extract ZIP archive"))?
                .into_owned();
            if !safe_path(&name) {
                return Err(invalid("archive contains an unsafe path"));
            }
            let output_path = destination.join(&name);
            let directory = if name.ends_with('/') {
                Some(output_path.as_path())
            } else {
                output_path.parent()
            };
            if let Some(directory) = directory {
                fs::create_dir_all(directory)
                    .map_err(|_| extraction_failed("could not extract ZIP archive"))?;
            }
            if name.ends_with('/') {
                continue;
            }
            files.push(PlannedEntry {
                index,
                name,
                size: entry.size(),
                crc32: entry.crc32(),
            });
        }
    }
    files.sort_by_key(|file| std::cmp::Reverse(file.size));
    for_each_in_parallel(
        &files,
        || open_archive(archive_path),
        |archive, file| extract_entry(archive, file, destination),
    )?;
    for_each_in_parallel(
        &files,
        || Ok(()),
        |_, file| verify_extracted_crc(file, destination),
    )
}

fn for_each_in_parallel<S>(
    files: &[PlannedEntry],
    init: impl Fn() -> Result<S> + Sync,
    work: impl Fn(&mut S, &PlannedEntry) -> Result<()> + Sync,
) -> Result<()> {
    let workers = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .clamp(1, 8)
        .min(files.len().max(1));
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let results: Vec<Result<()>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| -> Result<()> {
                    let mut state = init()?;
                    while !stop.load(Ordering::Relaxed) {
                        let Some(file) = files.get(next.fetch_add(1, Ordering::Relaxed)) else {
                            break;
                        };
                        if let Err(error) = work(&mut state, file) {
                            stop.store(true, Ordering::Relaxed);
                            return Err(error);
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    results.into_iter().collect()
}

fn extract_entry(
    archive: &mut zip::ZipArchive<fs::File>,
    file: &PlannedEntry,
    destination: &Path,
) -> Result<()> {
    let mut entry = archive
        .by_index(file.index)
        .map_err(|_| extraction_failed("could not extract ZIP archive"))?;
    if !entry.name().is_ok_and(|name| name == file.name) {
        return Err(invalid("archive contains an unsafe path"));
    }
    let output_path = destination.join(&file.name);
    let mut output = fs::File::create(&output_path)
        .map_err(|_| extraction_failed("could not extract ZIP archive"))?;
    io::copy(&mut entry, &mut output)
        .map_err(|_| extraction_failed("could not extract ZIP archive"))?;
    drop(output);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some(mode) = entry.unix_mode() {
            let _ = fs::set_permissions(&output_path, fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

fn verify_extracted_crc(file: &PlannedEntry, destination: &Path) -> Result<()> {
    let failed = || extraction_failed("archive entry checksum verification failed");
    let output_path: PathBuf = destination.join(&file.name);
    let metadata = fs::metadata(&output_path).map_err(|_| failed())?;
    if metadata.len() != file.size {
        return Err(failed());
    }
    let mut output = fs::File::open(&output_path).map_err(|_| failed())?;
    let mut hasher = crc32fast::Hasher::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = output.read(&mut chunk).map_err(|_| failed())?;
        if read == 0 {
            break;
        }
        hasher.update(&chunk[..read]);
    }
    if hasher.finalize() != file.crc32 {
        return Err(failed());
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn tar_bytes(entries: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, body, kind) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(*kind);
            header.set_mode(0o755);
            header.set_size(body.len() as u64);
            let bytes = name.as_bytes();
            header.as_mut_bytes()[..bytes.len()].copy_from_slice(bytes);
            if kind.is_symlink() || kind.is_hard_link() {
                header.set_link_name("../outside").unwrap();
            }
            header.set_cksum();
            builder.append(&header, *body).unwrap();
        }
        builder.into_inner().unwrap()
    }

    pub(in crate::installer) fn zstd_raw(body: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x28, 0xb5, 0x2f, 0xfd, 0xa0];
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        for (index, chunk) in body.chunks(128 * 1024).enumerate() {
            let last = (index + 1) * 128 * 1024 >= body.len();
            let header = ((chunk.len() as u32) << 3) | u32::from(last);
            bytes.extend_from_slice(&header.to_le_bytes()[..3]);
            bytes.extend_from_slice(chunk);
        }
        bytes
    }

    #[test]
    fn decodes_zstd_and_installs_a_tar_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let content = tar_bytes(&[(
            "addons/ziva_agent/ziva_agent.gdextension",
            b"[configuration]",
            tar::EntryType::Regular,
        )]);
        let decoded = tmp.path().join("payload.tar");
        decode_streamed(&zstd_raw(&content), 4096, &decoded).unwrap();
        assert_eq!(fs::read(&decoded).unwrap(), content);
        let archive = validate_archive(&decoded, Limits::default()).unwrap();
        assert_eq!(
            archive.names(),
            &["addons/ziva_agent/ziva_agent.gdextension"]
        );
        let destination = tmp.path().join("out");
        archive.extract(&destination).unwrap();
        let path = destination.join("addons/ziva_agent/ziva_agent.gdextension");
        assert_eq!(fs::read(&path).unwrap(), b"[configuration]");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o755
            );
        }
    }

    fn decode_streamed(encoded: &[u8], piece: usize, destination: &Path) -> Result<()> {
        let mut stream = ZstdStream::start(destination);
        for chunk in encoded.chunks(piece) {
            stream.write_all(chunk).unwrap();
        }
        stream.finish()
    }

    #[test]
    fn a_streamed_zstd_archive_decodes_whatever_the_write_sizes() {
        let tmp = tempfile::tempdir().unwrap();
        let content: Vec<u8> = (0..300_000u32).map(|value| (value % 251) as u8).collect();
        let encoded = zstd_raw(&content);
        for piece in [3, 7_000, encoded.len()] {
            let decoded = tmp.path().join(format!("out{piece}"));
            decode_streamed(&encoded, piece, &decoded).unwrap();
            assert_eq!(fs::read(&decoded).unwrap(), content, "piece {piece}");
        }
    }

    #[test]
    fn a_streamed_zstd_archive_rejects_bad_frames_truncation_and_trailing_data() {
        let tmp = tempfile::tempdir().unwrap();
        let mut trailing = zstd_raw(b"hello");
        trailing.push(1);
        let mut bad_then_more = b"not zstd".to_vec();
        bad_then_more.extend(vec![0u8; 4 * 1024 * 1024]);
        for (index, body) in [bad_then_more, zstd_raw(b"hello")[..10].to_vec(), trailing]
            .iter()
            .enumerate()
        {
            let decoded = tmp.path().join(format!("out{index}"));
            assert_eq!(
                decode_streamed(body, 4096, &decoded).unwrap_err().code,
                "ARCHIVE_INVALID"
            );
        }
    }

    #[test]
    fn rejects_hostile_tar_entries_before_creating_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("hostile.tar");
        for (name, kind) in [
            ("../escape", tar::EntryType::Regular),
            ("/absolute", tar::EntryType::Regular),
            ("C:/escape", tar::EntryType::Regular),
            ("safe\\escape", tar::EntryType::Regular),
            ("link", tar::EntryType::Symlink),
            ("hardlink", tar::EntryType::Link),
            ("device", tar::EntryType::Char),
        ] {
            fs::write(&path, tar_bytes(&[(name, b"", kind)])).unwrap();
            let destination = tmp.path().join("out");
            assert_eq!(
                validate_archive(&path, Limits::default())
                    .and_then(|archive| archive.extract(&destination))
                    .err()
                    .unwrap()
                    .code,
                "ARCHIVE_INVALID",
                "{name}"
            );
            assert!(!destination.exists());
        }
    }

    #[test]
    fn rejects_duplicate_tar_paths_and_size_limits() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("duplicate.tar");
        fs::write(
            &path,
            tar_bytes(&[
                ("a.txt", b"a", tar::EntryType::Regular),
                ("A.txt", b"b", tar::EntryType::Regular),
            ]),
        )
        .unwrap();
        assert!(validate_archive(&path, Limits::default()).is_err());
        fs::write(
            &path,
            tar_bytes(&[("a.txt", b"ab", tar::EntryType::Regular)]),
        )
        .unwrap();
        for limits in [
            Limits {
                max_entries: 0,
                ..Limits::default()
            },
            Limits {
                max_entry_bytes: 1,
                ..Limits::default()
            },
            Limits {
                max_total_bytes: 1,
                ..Limits::default()
            },
        ] {
            assert!(validate_archive(&path, limits).is_err());
        }
    }

    #[test]
    fn validates_the_entire_tar_before_extraction() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("payload.tar");
        let valid = (
            "addons/ziva_agent/ziva_agent.gdextension",
            &b"payload"[..],
            tar::EntryType::Regular,
        );
        let mut truncated = tar_bytes(&[valid]);
        truncated.truncate(515);
        for body in [
            tar_bytes(&[valid, ("../escape", b"bad", tar::EntryType::Regular)]),
            tar_bytes(&[
                valid,
                (
                    "ADDONS/ziva_agent/ziva_agent.gdextension",
                    b"bad",
                    tar::EntryType::Regular,
                ),
            ]),
            truncated,
        ] {
            fs::write(&path, body).unwrap();
            let destination = tmp.path().join("out");
            let error = validate_archive(&path, Limits::default())
                .and_then(|archive| archive.extract(&destination))
                .err()
                .unwrap();
            assert_eq!(error.code, "ARCHIVE_INVALID");
            assert!(!destination.exists());
        }
    }

    fn stored_zip(path: &Path, name: &str, content: &[u8]) {
        let file = fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file(
                name,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(content).unwrap();
        writer.finish().unwrap();
    }

    #[test]
    fn rejects_traversal_absolute_windows_and_backslash_paths() {
        assert!(!safe_path("../escape"));
        assert!(!safe_path("nested/../../escape"));
        assert!(!safe_path("/absolute"));
        assert!(!safe_path("C:/escape"));
        assert!(!safe_path("safe\\escape"));
        assert!(!safe_path(""));
        assert!(safe_path("addons/ziva_agent/plugin.cfg"));
    }

    #[test]
    fn an_extracted_file_that_differs_from_its_entry_fails_verification() {
        let tmp = tempfile::tempdir().unwrap();
        let destination = tmp.path().join("out");
        fs::create_dir_all(&destination).unwrap();
        let entry = PlannedEntry {
            index: 0,
            name: "plugin.cfg".to_string(),
            size: 8,
            crc32: crc32fast::hash(b"[plugin]"),
        };
        fs::write(destination.join("plugin.cfg"), b"[plugin]").unwrap();
        assert!(verify_extracted_crc(&entry, &destination).is_ok());
        fs::write(destination.join("plugin.cfg"), b"[tamper]").unwrap();
        assert!(verify_extracted_crc(&entry, &destination).is_err());
    }

    #[test]
    fn extracts_every_file_of_a_many_entry_deflated_zip() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("many.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        writer
            .add_directory("addons/ziva_agent/bin/", SimpleFileOptions::default())
            .unwrap();
        for index in 0..40 {
            let options = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(if index % 2 == 0 { 0o755 } else { 0o644 });
            writer
                .start_file(format!("addons/ziva_agent/bin/f{index}.bin"), options)
                .unwrap();
            writer
                .write_all(&vec![index as u8; 1000 + index * 4096])
                .unwrap();
        }
        writer.finish().unwrap();
        let destination = tmp.path().join("out");
        extract_zip(&archive, &destination).unwrap();
        for index in 0..40 {
            let path = destination.join(format!("addons/ziva_agent/bin/f{index}.bin"));
            assert_eq!(
                fs::read(&path).unwrap(),
                vec![index as u8; 1000 + index * 4096]
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, if index % 2 == 0 { 0o755 } else { 0o644 });
            }
        }
    }

    #[test]
    fn a_repeated_entry_name_extracts_once_as_its_last_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("dupe.zip");
        let mut body: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        for content in [&b"first"[..], &b"final"[..]] {
            let offset = body.len() as u32;
            let crc = crc32fast::hash(content);
            let size = content.len() as u32;
            body.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            body.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            body.extend_from_slice(&crc.to_le_bytes());
            body.extend_from_slice(&size.to_le_bytes());
            body.extend_from_slice(&size.to_le_bytes());
            body.extend_from_slice(&5u16.to_le_bytes());
            body.extend_from_slice(&0u16.to_le_bytes());
            body.extend_from_slice(b"a.txt");
            body.extend_from_slice(content);
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&5u16.to_le_bytes());
            central.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(b"a.txt");
        }
        let central_offset = body.len() as u32;
        body.extend_from_slice(&central);
        body.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        body.extend_from_slice(&[0, 0, 0, 0, 2, 0, 2, 0]);
        body.extend_from_slice(&(central.len() as u32).to_le_bytes());
        body.extend_from_slice(&central_offset.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        fs::write(&archive, body).unwrap();
        assert_eq!(open_archive(&archive).unwrap().len(), 1);
        extract_zip(&archive, &tmp.path().join("out")).unwrap();
        assert_eq!(fs::read(tmp.path().join("out/a.txt")).unwrap(), b"final");
    }

    #[test]
    fn rejects_a_traversal_zip_before_writing_anything() {
        let tmp = tempfile::tempdir().unwrap();
        let unsafe_zip = tmp.path().join("unsafe.zip");
        stored_zip(&unsafe_zip, "../escape", b"bad");
        let error = validate_zip(&unsafe_zip, Limits::default()).unwrap_err();
        assert_eq!(error.code, "ARCHIVE_INVALID");
        let destination = tmp.path().join("out");
        assert!(extract_zip(&unsafe_zip, &destination).is_err());
        assert!(!tmp.path().join("escape").exists());
    }

    #[test]
    fn entry_count_limit_rejects_oversized_archives() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("many.zip");
        stored_zip(&archive, "a.txt", b"a");
        let limits = Limits {
            max_entries: 0,
            ..Limits::default()
        };
        assert!(validate_zip(&archive, limits).is_err());
    }
}
