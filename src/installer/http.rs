use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use sha2::Digest;

use super::certificates;
use super::types::{progress_write_failed, InstallerError, ProgressSink, ProgressUpdate, Result};

pub const USER_AGENT: &str = concat!("ziva-installer/", env!("CARGO_PKG_VERSION"));

const MAX_HTTP_METADATA_BYTES: usize = 16 * 1024 * 1024;
const MAX_ARTIFACT_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const DOWNLOAD_PROGRESS_MIN_INTERVAL: u64 = 256 * 1024;
const DOWNLOAD_PROGRESS_MIN_INTERVAL_UNKNOWN_TOTAL: u64 = 5 * 1024 * 1024;
const DOWNLOAD_READ_TIMEOUT_SECONDS: u64 = 30;
const MAX_REDIRECTS: u32 = 3;
const CHUNK_BYTES: u64 = 8 * 1024 * 1024;
const CHUNK_CONNECTIONS: usize = 4;
const CHUNK_WINDOW: u64 = 8;

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .tls_config(certificates::tls_config())
        .redirects(MAX_REDIRECTS)
        .timeout_connect(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(DOWNLOAD_READ_TIMEOUT_SECONDS))
        .max_idle_connections_per_host(CHUNK_CONNECTIONS)
        .build()
}

pub fn host_of(url: &str) -> String {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("unknown");
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
    if host.is_empty() {
        "unknown".to_string()
    } else {
        host.to_string()
    }
}

fn describe_http_status(host: &str, status: u16, status_text: &str) -> String {
    format!("{host} returned HTTP {status} ({status_text})")
}

fn describe_network_error(host: &str, error: &ureq::Error) -> String {
    if let ureq::Error::Transport(transport) = error {
        if let Some(refusal) = certificates::refusal(transport) {
            return format!("could not reach {host}: {refusal}");
        }
    }
    let reason = match error {
        ureq::Error::Status(status, response) => {
            return describe_http_status(host, *status, response.status_text())
        }
        ureq::Error::Transport(transport) => match transport.kind() {
            ureq::ErrorKind::Dns => "host could not be resolved",
            ureq::ErrorKind::ConnectionFailed => "connection failed",
            ureq::ErrorKind::TooManyRedirects => "too many redirects",
            ureq::ErrorKind::BadHeader => "server sent invalid HTTP headers",
            ureq::ErrorKind::BadStatus => "server sent an invalid HTTP status",
            ureq::ErrorKind::InvalidUrl => "invalid URL",
            ureq::ErrorKind::UnknownScheme => "unsupported URL scheme",
            ureq::ErrorKind::InsecureRequestHttpsOnly => "insecure request rejected",
            ureq::ErrorKind::ProxyConnect => "proxy connection failed",
            ureq::ErrorKind::ProxyUnauthorized => "proxy rejected the request",
            ureq::ErrorKind::Io => "request timed out or the connection dropped",
            _ => "request failed",
        },
    };
    format!("could not reach {host}: {reason}")
}

fn describe_io_error(host: &str, error: &std::io::Error) -> String {
    let reason = match error.kind() {
        std::io::ErrorKind::ConnectionRefused => "connection refused",
        std::io::ErrorKind::ConnectionReset => "connection reset by peer",
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "request timed out",
        std::io::ErrorKind::UnexpectedEof => "server closed the connection unexpectedly",
        _ => "the connection dropped",
    };
    format!("could not reach {host}: {reason}")
}

pub fn http_get(url: &str, limit: usize, lookup: &str) -> Result<Vec<u8>> {
    read_answer(url, limit, lookup, agent().get(url).call())
}

pub fn git_tags(repository: &str, prefix: &str, lookup: &str) -> Result<Vec<String>> {
    let url = format!("{repository}/git-upload-pack");
    let filter = format!("ref-prefix refs/tags/{prefix}\n");
    let answer = agent()
        .post(&url)
        .set("Git-Protocol", "version=2")
        .set("Content-Type", "application/x-git-upload-pack-request")
        .send_string(&format!(
            "0014command=ls-refs\n0001{:04x}{filter}0000",
            filter.len() + 4
        ));
    let body = read_answer(&url, 1024 * 1024, lookup, answer)?;
    parse_git_tags(&body).ok_or_else(|| unreadable_answer(lookup, &host_of(&url)))
}

fn parse_git_tags(body: &[u8]) -> Option<Vec<String>> {
    let refs = std::str::from_utf8(body).ok()?.strip_suffix("0000")?;
    refs.lines()
        .map(|line| Some(line.split_once(" refs/tags/")?.1.to_string()))
        .collect()
}

fn read_answer(
    url: &str,
    limit: usize,
    lookup: &str,
    answer: std::result::Result<ureq::Response, ureq::Error>,
) -> Result<Vec<u8>> {
    let host = host_of(url);
    let limit = limit.min(MAX_HTTP_METADATA_BYTES);
    let mut body = Vec::new();
    answer
        .map_err(|error| lookup_failed(lookup, &host, &error))?
        .into_reader()
        .take(limit as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|error| unreachable(lookup, describe_io_error(&host, &error)))?;
    if body.len() > limit {
        return Err(unreadable_answer(lookup, &host));
    }
    Ok(body)
}

fn lookup_failed(lookup: &str, host: &str, error: &ureq::Error) -> InstallerError {
    let reason = describe_network_error(host, error);
    let (cause, advice) = match error {
        ureq::Error::Status(403 | 429, _) => (
            "LIMIT_REACHED",
            "Too many requests may have come from your network, which happens on a VPN or in a \
             school or office. Try another network or turn the VPN off, or try again in an hour.",
        ),
        ureq::Error::Status(404, _) => (
            "NOT_FOUND",
            "If you chose a version yourself, check that it exists.",
        ),
        ureq::Error::Status(..) => ("HTTP_ERROR", "Try again in a few minutes."),
        ureq::Error::Transport(transport) if certificates::refusal(transport).is_some() => (
            "CERTIFICATE_REFUSED",
            "Check this computer's date and time, or try another network.",
        ),
        ureq::Error::Transport(transport) => match transport.kind() {
            ureq::ErrorKind::BadHeader
            | ureq::ErrorKind::BadStatus
            | ureq::ErrorKind::TooManyRedirects => return unreadable_answer(lookup, host),
            _ => return unreachable(lookup, reason),
        },
    };
    InstallerError::operational(&format!("{lookup}_{cause}"), format!("{reason}. {advice}"))
}

fn unreachable(lookup: &str, reason: String) -> InstallerError {
    InstallerError::operational(
        &format!("{lookup}_UNREACHABLE"),
        format!(
            "{reason}. Check your internet connection. A firewall, antivirus program or VPN can \
             also block the installer."
        ),
    )
}

pub fn unreadable_answer(lookup: &str, host: &str) -> InstallerError {
    InstallerError::operational(
        &format!("{lookup}_ANSWER_INVALID"),
        format!(
            "{host} sent an answer the installer cannot read. A Wi-Fi login page or web filter \
             can cause this. Open https://{host} in your browser, then try again."
        ),
    )
}

pub fn post_report(url: &str, report: &str) -> std::result::Result<(), String> {
    agent()
        .post(url)
        .timeout(Duration::from_secs(15))
        .set("Content-Type", "application/json")
        .send_string(report)
        .map(|_| ())
        .map_err(|error| describe_network_error(&host_of(url), &error))
}

pub fn download_file<H: Digest>(
    url: &str,
    path: &Path,
    message: &str,
    step: u8,
    step_count: u8,
    progress: ProgressSink<'_>,
    tee: Option<&mut dyn Write>,
) -> Result<String> {
    download_in_chunks_of::<H>(
        url,
        path,
        message,
        step,
        step_count,
        progress,
        CHUNK_BYTES,
        tee,
    )
}

fn download_in_chunks_of<H: Digest>(
    url: &str,
    path: &Path,
    message: &str,
    step: u8,
    step_count: u8,
    progress: ProgressSink<'_>,
    chunk_bytes: u64,
    tee: Option<&mut dyn Write>,
) -> Result<String> {
    let host = host_of(url);
    let failed = |reason: String| InstallerError::operational("DOWNLOAD_FAILED", reason);
    let mut progress = Progress {
        sink: progress,
        message,
        step,
        step_count,
        total: None,
        next_report: 0,
    };
    progress.report(0)?;

    let agent = agent();
    let get = |range: Option<String>| {
        let request = agent.get(url);
        match range {
            Some(range) => request.set("Range", &range),
            None => request,
        }
        .call()
        .map_err(|error| failed(describe_network_error(&host, &error)))
    };
    let mut response = match agent
        .get(url)
        .set("Range", &format!("bytes=0-{}", chunk_bytes - 1))
        .call()
    {
        Err(ureq::Error::Status(..)) => get(None)?,
        first => first.map_err(|error| failed(describe_network_error(&host, &error)))?,
    };
    let mut ranged = None;
    if response.status() == 206 {
        match content_range(&response) {
            Some((0, last, total)) if last == (chunk_bytes - 1).min(total - 1) => {
                ranged = Some(total)
            }
            _ => response = get(None)?,
        }
    }
    let total = ranged.or_else(|| {
        response
            .header("Content-Length")
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|value| *value > 0)
    });
    if total.is_some_and(|total| total > MAX_ARTIFACT_BYTES) {
        return Err(failed(
            "download exceeds the maximum supported artifact size".to_string(),
        ));
    }
    progress.set_total(total);

    let file = fs::File::create(path).map_err(|_| {
        InstallerError::operational("TEMP_FILE_FAILED", "could not create temporary download")
    })?;
    let mut writer = Writer {
        file,
        path,
        hasher: H::new(),
        written: 0,
        tee,
    };
    match ranged {
        Some(total) if total > chunk_bytes => download_chunks(
            &agent,
            url,
            response,
            total,
            chunk_bytes,
            &mut writer,
            &mut progress,
        )?,
        _ => stream(response, &mut writer, &mut progress, &host)?,
    }

    writer
        .file
        .flush()
        .map_err(|_| failed("could not flush download".to_string()))?;
    let Writer {
        file,
        hasher,
        written,
        ..
    } = writer;
    drop(file);
    if ranged.is_some_and(|total| total != written) {
        return Err(failed(format!("{host} closed the connection unexpectedly")));
    }
    let size = fs::metadata(path)
        .map_err(|_| failed("could not stat download".to_string()))?
        .len();
    progress.set_total(Some(size));
    progress.report(size)?;
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

struct Progress<'a, 'm> {
    sink: ProgressSink<'a>,
    message: &'m str,
    step: u8,
    step_count: u8,
    total: Option<u64>,
    next_report: u64,
}

impl Progress<'_, '_> {
    fn set_total(&mut self, total: Option<u64>) {
        self.total = total;
        self.next_report = self.interval();
    }

    fn interval(&self) -> u64 {
        match self.total {
            Some(total) => DOWNLOAD_PROGRESS_MIN_INTERVAL.max(total / 100),
            None => DOWNLOAD_PROGRESS_MIN_INTERVAL_UNKNOWN_TOTAL,
        }
    }

    fn report(&mut self, downloaded: u64) -> Result<()> {
        (self.sink)(&ProgressUpdate {
            message: self.message.to_string(),
            step: self.step,
            step_count: self.step_count,
            bytes_downloaded: Some(downloaded),
            bytes_total: self.total,
        })
        .map_err(|_| progress_write_failed())
    }

    fn update(&mut self, downloaded: u64) -> Result<()> {
        if downloaded >= self.next_report || self.total.is_some_and(|total| downloaded >= total) {
            self.report(downloaded)?;
            self.next_report = downloaded + self.interval();
        }
        Ok(())
    }
}

struct Writer<'p, 't, H> {
    file: fs::File,
    path: &'p Path,
    hasher: H,
    written: u64,
    tee: Option<&'t mut dyn Write>,
}

impl<H: Digest> Writer<'_, '_, H> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.file.write_all(bytes).map_err(|_| {
            InstallerError::operational(
                "DOWNLOAD_FAILED",
                format!("could not write download to {}", self.path.display()),
            )
        })?;
        if let Some(tee) = self.tee.as_mut() {
            tee.write_all(bytes).map_err(|_| {
                InstallerError::operational("DOWNLOAD_FAILED", "could not process download")
            })?;
        }
        self.hasher.update(bytes);
        self.written += bytes.len() as u64;
        if self.written > MAX_ARTIFACT_BYTES {
            return Err(InstallerError::operational(
                "DOWNLOAD_FAILED",
                "download exceeds the maximum supported artifact size",
            ));
        }
        Ok(())
    }
}

fn stream<H: Digest>(
    response: ureq::Response,
    writer: &mut Writer<'_, '_, H>,
    progress: &mut Progress<'_, '_>,
    host: &str,
) -> Result<()> {
    let mut reader = Uninterrupted(response.into_reader());
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut chunk).map_err(|error| {
            InstallerError::operational("DOWNLOAD_FAILED", describe_io_error(host, &error))
        })?;
        if read == 0 {
            return Ok(());
        }
        writer.write(&chunk[..read])?;
        progress.update(writer.written)?;
    }
}

struct Uninterrupted<R>(R);

impl<R: Read> Read for Uninterrupted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            match self.0.read(buf) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }
}

fn content_range(response: &ureq::Response) -> Option<(u64, u64, u64)> {
    let value = response
        .header("Content-Range")?
        .trim()
        .strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let (first, last, total) = (
        first.trim().parse().ok()?,
        last.trim().parse().ok()?,
        total.trim().parse().ok()?,
    );
    (first <= last && last < total).then_some((first, last, total))
}

#[derive(Default)]
struct Chunks {
    next: u64,
    written: u64,
    ready: BTreeMap<u64, Vec<u8>>,
    failed: Option<InstallerError>,
}

fn download_chunks<H: Digest>(
    agent: &ureq::Agent,
    url: &str,
    first: ureq::Response,
    total: u64,
    chunk_bytes: u64,
    writer: &mut Writer<'_, '_, H>,
    progress: &mut Progress<'_, '_>,
) -> Result<()> {
    let host = host_of(url);
    let chunk_url = first.get_url().to_string();
    let count = total.div_ceil(chunk_bytes);
    let received = AtomicU64::new(0);
    let stop = AtomicBool::new(false);
    let state = Mutex::new(Chunks {
        next: 1,
        ..Chunks::default()
    });
    let changed = Condvar::new();
    let range = |index: u64| {
        let first = index * chunk_bytes;
        (first, (first + chunk_bytes).min(total) - 1)
    };

    std::thread::scope(|scope| {
        let worker = || loop {
            let index = {
                let mut chunks = state.lock().unwrap();
                loop {
                    if stop.load(Ordering::Relaxed) || chunks.next >= count {
                        return;
                    }
                    if chunks.next < chunks.written + CHUNK_WINDOW {
                        break;
                    }
                    chunks = changed.wait(chunks).unwrap();
                }
                chunks.next += 1;
                chunks.next - 1
            };
            let (first, last) = range(index);
            let fetched = fetch_range(agent, &chunk_url, first, last, total, &received, &stop)
                .or_else(|error| {
                    if stop.load(Ordering::Relaxed) {
                        return Err(error);
                    }
                    fetch_range(agent, url, first, last, total, &received, &stop)
                });
            let mut chunks = state.lock().unwrap();
            match fetched {
                Ok(bytes) => {
                    chunks.ready.insert(index, bytes);
                }
                Err(error) => {
                    chunks.failed.get_or_insert(error);
                    stop.store(true, Ordering::Relaxed);
                }
            }
            changed.notify_all();
        };
        for _ in 1..CHUNK_CONNECTIONS.min(count as usize) {
            scope.spawn(worker);
        }

        let result = (|| -> Result<()> {
            let (_, last) = range(0);
            let mut reader = Uninterrupted(first.into_reader()).take(last + 1);
            let mut piece = vec![0u8; 64 * 1024];
            loop {
                let read = reader.read(&mut piece).map_err(|error| {
                    InstallerError::operational("DOWNLOAD_FAILED", describe_io_error(&host, &error))
                })?;
                if read == 0 {
                    break;
                }
                writer.write(&piece[..read])?;
                received.fetch_add(read as u64, Ordering::Relaxed);
                progress.update(received.load(Ordering::Relaxed))?;
            }
            if writer.written != last + 1 {
                return Err(InstallerError::operational(
                    "DOWNLOAD_FAILED",
                    format!("{host} closed the connection unexpectedly"),
                ));
            }
            scope.spawn(worker);
            for index in 1..count {
                let bytes = loop {
                    {
                        let mut chunks = state.lock().unwrap();
                        if let Some(bytes) = chunks.ready.remove(&index) {
                            chunks.written = index + 1;
                            changed.notify_all();
                            break bytes;
                        }
                        if let Some(error) = chunks.failed.take() {
                            return Err(error);
                        }
                        drop(
                            changed
                                .wait_timeout(chunks, Duration::from_millis(100))
                                .unwrap(),
                        );
                    }
                    progress.update(received.load(Ordering::Relaxed))?;
                };
                writer.write(&bytes)?;
                progress.update(received.load(Ordering::Relaxed))?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _chunks = state.lock().unwrap();
            stop.store(true, Ordering::Relaxed);
            changed.notify_all();
        }
        result
    })
}

fn fetch_range(
    agent: &ureq::Agent,
    url: &str,
    first: u64,
    last: u64,
    total: u64,
    received: &AtomicU64,
    stop: &AtomicBool,
) -> Result<Vec<u8>> {
    let host = host_of(url);
    let failed = |reason: String| InstallerError::operational("DOWNLOAD_FAILED", reason);
    let response = agent
        .get(url)
        .set("Range", &format!("bytes={first}-{last}"))
        .call()
        .map_err(|error| failed(describe_network_error(&host, &error)))?;
    if response.status() != 206 || content_range(&response) != Some((first, last, total)) {
        return Err(failed(format!("{host} sent an unexpected byte range")));
    }
    let length = last - first + 1;
    let mut body = Vec::with_capacity(length as usize);
    let mut reader = Uninterrupted(response.into_reader()).take(length);
    let mut piece = vec![0u8; 64 * 1024];
    let outcome = loop {
        if stop.load(Ordering::Relaxed) {
            break Err(failed("download cancelled".to_string()));
        }
        match reader.read(&mut piece) {
            Ok(0) if body.len() as u64 == length => break Ok(()),
            Ok(0) => break Err(failed(format!("{host} closed the connection unexpectedly"))),
            Ok(read) => {
                body.extend_from_slice(&piece[..read]);
                received.fetch_add(read as u64, Ordering::Relaxed);
            }
            Err(error) => break Err(failed(describe_io_error(&host, &error))),
        }
    };
    if let Err(error) = outcome {
        received.fetch_sub(body.len() as u64, Ordering::Relaxed);
        return Err(error);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn serve<F>(body: Vec<u8>, respond: F) -> u16
    where
        F: Fn(Option<(u64, u64)>) -> (&'static str, Option<(u64, u64)>) + Send + Sync + 'static,
    {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = std::sync::Arc::new((body, respond));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let shared = shared.clone();
                std::thread::spawn(move || {
                    let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                    let mut requested = None;
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 2 {
                        if let Some(range) = line.to_ascii_lowercase().strip_prefix("range: bytes=")
                        {
                            let (first, last) = range.trim().split_once('-').unwrap();
                            requested = Some((first.parse().unwrap(), last.parse().unwrap()));
                        }
                        line.clear();
                    }
                    let (body, respond) = &*shared;
                    let (status, range) = respond(requested);
                    let total = body.len() as u64;
                    let _ = match range {
                        Some((first, last)) => {
                            let last = last.min(total - 1);
                            write!(
                                stream,
                                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Range: bytes {first}-{last}/{total}\r\nConnection: close\r\n\r\n",
                                last - first + 1
                            )
                            .and_then(|_| stream.write_all(&body[first as usize..=last as usize]))
                        }
                        None => write!(
                            stream,
                            "HTTP/1.1 {status}\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        )
                        .and_then(|_| stream.write_all(body)),
                    };
                });
            }
        });
        port
    }

    fn download_from(port: u16, chunk_bytes: u64) -> (Result<String>, Vec<u8>, Vec<u64>) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("artifact.zip");
        let mut reported = Vec::new();
        let mut record = |update: &ProgressUpdate| {
            reported.push(update.bytes_downloaded.unwrap_or(0));
            Ok(())
        };
        let mut teed = Vec::new();
        let digest = download_in_chunks_of::<sha2::Sha256>(
            &format!("http://127.0.0.1:{port}/artifact.zip"),
            &path,
            "Downloading",
            2,
            6,
            &mut record,
            chunk_bytes,
            Some(&mut teed),
        );
        let written = fs::read(&path).unwrap_or_default();
        if digest.is_ok() {
            assert_eq!(teed, written, "the tee sees the file's bytes in order");
        }
        (digest, written, reported)
    }

    fn payload() -> Vec<u8> {
        (0..300_000u32)
            .map(|value| (value * 7 % 251) as u8)
            .collect()
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        sha2::Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[test]
    fn a_ranged_download_writes_and_hashes_its_chunks_in_order() {
        let body = payload();
        let port = serve(body.clone(), |range| ("206 Partial Content", range));
        let (digest, written, reported) = download_from(port, 7_000);
        assert_eq!(digest.unwrap(), sha256_hex(&body));
        assert_eq!(written, body);
        assert!(reported.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(reported.last(), Some(&(body.len() as u64)));
    }

    #[test]
    fn a_chunk_that_fails_once_is_fetched_again() {
        let body = payload();
        let failed_once = AtomicBool::new(false);
        let port = serve(body.clone(), move |range| match range {
            Some((first, _)) if first == 70_000 && !failed_once.swap(true, Ordering::SeqCst) => {
                ("503 Service Unavailable", None)
            }
            range => ("206 Partial Content", range),
        });
        let (digest, written, _) = download_from(port, 7_000);
        assert_eq!(digest.unwrap(), sha256_hex(&body));
        assert_eq!(written, body);
    }

    #[test]
    fn a_server_that_ignores_ranges_is_streamed_whole() {
        let body = payload();
        let port = serve(body.clone(), |_| ("200 OK", None));
        let (digest, written, _) = download_from(port, 7_000);
        assert_eq!(digest.unwrap(), sha256_hex(&body));
        assert_eq!(written, body);
    }

    fn serve_slowly(body: Vec<u8>, ranged: bool) -> u16 {
        let port = serve(body, move |range| match range {
            Some(range) if ranged => ("206 Partial Content", Some(range)),
            _ => ("200 OK", None),
        });
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(mut client) = client else { return };
                std::thread::spawn(move || {
                    let mut upstream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                    let mut request = client.try_clone().unwrap();
                    let mut forward = upstream.try_clone().unwrap();
                    std::thread::spawn(move || std::io::copy(&mut request, &mut forward));
                    let mut piece = [0u8; 8 * 1024];
                    while let Ok(read @ 1..) = upstream.read(&mut piece) {
                        if client.write_all(&piece[..read]).is_err() {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                });
            }
        });
        slow_port
    }

    #[cfg(unix)]
    #[test]
    fn a_download_survives_child_processes_exiting_around_it() {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let spawners: Vec<_> = (0..3)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _ = std::process::Command::new("true").status();
                    }
                })
            })
            .collect();
        let body: Vec<u8> = (0..2_000_000u32).map(|value| (value % 251) as u8).collect();
        for ranged in [false, true] {
            let port = serve_slowly(body.clone(), ranged);
            let (digest, written, _) = download_from(port, 256 * 1024);
            assert_eq!(digest.unwrap(), sha256_hex(&body), "ranged: {ranged}");
            assert_eq!(written, body);
        }
        stop.store(true, Ordering::Relaxed);
        for spawner in spawners {
            spawner.join().unwrap();
        }
    }

    #[test]
    fn a_server_that_rejects_ranges_is_fetched_with_one_plain_request() {
        let body = payload();
        let port = serve(body.clone(), |range| match range {
            Some(_) => ("416 Range Not Satisfiable", None),
            None => ("200 OK", None),
        });
        let (digest, written, _) = download_from(port, 7_000);
        assert_eq!(digest.unwrap(), sha256_hex(&body));
        assert_eq!(written, body);
    }

    #[test]
    fn a_malformed_first_range_falls_back_to_one_plain_request() {
        let body = payload();
        let port = serve(body.clone(), |range| match range {
            Some((first, last)) => ("206 Partial Content", Some((first + 1, last))),
            None => ("200 OK", None),
        });
        let (digest, written, _) = download_from(port, 7_000);
        assert_eq!(digest.unwrap(), sha256_hex(&body));
        assert_eq!(written, body);
    }

    #[test]
    fn a_chunk_with_the_wrong_range_fails_the_download() {
        let port = serve(payload(), |range| match range {
            Some((first, last)) if first > 0 => ("206 Partial Content", Some((first + 1, last))),
            range => ("206 Partial Content", range),
        });
        let error = download_from(port, 7_000).0.unwrap_err();
        assert_eq!(error.code, "DOWNLOAD_FAILED");
    }

    #[test]
    fn each_failed_lookup_says_why_in_its_code() {
        let code = |url: &str| {
            http_get(url, 1024, "GODOT_RELEASE")
                .and_then(|body| {
                    parse_git_tags(&body).ok_or_else(|| unreadable_answer("GODOT_RELEASE", "x"))
                })
                .map_err(|error| error.code)
        };
        let answer = |status: &'static str, body: &str| {
            let port = serve(body.into(), move |_| (status, None));
            code(&format!("http://127.0.0.1:{port}/"))
        };
        let failed = |cause: &str| Err(format!("GODOT_RELEASE_{cause}"));
        assert_eq!(answer("403 Forbidden", ""), failed("LIMIT_REACHED"));
        assert_eq!(answer("429 Too Many Requests", ""), failed("LIMIT_REACHED"));
        assert_eq!(answer("404 Not Found", ""), failed("NOT_FOUND"));
        assert_eq!(answer("502 Bad Gateway", ""), failed("HTTP_ERROR"));
        assert_eq!(answer("200 OK", "<html>"), failed("ANSWER_INVALID"));
        assert_eq!(
            answer("200 OK", &"0".repeat(2048)),
            failed("ANSWER_INVALID")
        );
        assert_eq!(code("http://127.0.0.1:1/"), failed("UNREACHABLE"));
        assert_eq!(
            answer(
                "200 OK",
                "0042876b refs/tags/4.5-stable\n0044f62f refs/tags/4.5.1-stable\n0000"
            ),
            Ok(vec!["4.5-stable".to_string(), "4.5.1-stable".to_string()])
        );
    }
}
