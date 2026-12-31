use std::ffi::{c_void, CStr};
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::OnceLock;

const ERROR_NO_MORE_FILES: i32 = 18;
const ERROR_INVALID_PARAMETER: i32 = 87;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xc000_0004u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xc000_0023u32 as i32;
const STATUS_INVALID_CID: i32 = 0xc000_000bu32 as i32;
const STATUS_PROCESS_IS_TERMINATING: i32 = 0xc000_010au32 as i32;
const MAX_COMMAND_LINE_BYTES: usize = 65536 + size_of::<UnicodeString>();

type QueryProcess = unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32, *mut u32) -> i32;

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    default_heap: usize,
    module_id: u32,
    threads: u32,
    parent_pid: u32,
    priority: i32,
    flags: u32,
    executable: [u16; 260],
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
    fn Process32FirstW(snapshot: *mut c_void, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: *mut c_void, entry: *mut ProcessEntry) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

pub(super) fn is_project_open(project: &str) -> io::Result<bool> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(2, 0) };
    if snapshot == -1isize as *mut c_void {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry: ProcessEntry = unsafe { zeroed() };
    entry.size = size_of::<ProcessEntry>() as u32;
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    let mut failure = None;
    while more != 0 {
        let length = entry
            .executable
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(entry.executable.len());
        let name = String::from_utf16_lossy(&entry.executable[..length]);
        if name.to_ascii_lowercase().contains("godot") {
            match command_line(entry.pid) {
                Ok(Some(command)) => {
                    if super::core::line_reports_godot_project(
                        &format!("{name} {command}"),
                        project,
                    ) {
                        return Ok(true);
                    }
                }
                Ok(None) => {}
                Err(error) => failure = Some(error),
            }
        }
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES) {
        return Err(error);
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(false),
    }
}

fn command_line(pid: u32) -> io::Result<Option<String>> {
    let process = unsafe { OpenProcess(0x1000, 0, pid) };
    if process.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    read_command_line(process.as_raw_handle(), query_process()?)
}

fn query_process() -> io::Result<QueryProcess> {
    static QUERY: OnceLock<Option<QueryProcess>> = OnceLock::new();
    QUERY
        .get_or_init(|| {
            let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
            let module = unsafe { GetModuleHandleW(name.as_ptr()) };
            if module.is_null() {
                return None;
            }
            let name = CStr::from_bytes_with_nul(b"NtQueryInformationProcess\0").unwrap();
            let address = unsafe { GetProcAddress(module, name.as_ptr().cast()) };
            if address.is_null() {
                None
            } else {
                Some(unsafe { std::mem::transmute::<*mut c_void, QueryProcess>(address) })
            }
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "process inspection unavailable"))
}

fn read_command_line(process: *mut c_void, query: QueryProcess) -> io::Result<Option<String>> {
    let mut bytes: usize = 512;
    for _ in 0..3 {
        let mut buffer = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let capacity = buffer.len() * size_of::<usize>();
        let mut written = 0;
        let status = unsafe {
            query(
                process,
                60,
                buffer.as_mut_ptr().cast(),
                capacity as u32,
                &mut written,
            )
        };
        match status {
            0 => return decode_command_line(&buffer, written as usize).map(Some),
            STATUS_INVALID_CID | STATUS_PROCESS_IS_TERMINATING => return Ok(None),
            STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_TOO_SMALL
                if written as usize > capacity && written as usize <= MAX_COMMAND_LINE_BYTES =>
            {
                bytes = written as usize;
            }
            _ => {
                return Err(io::Error::other(format!(
                    "could not inspect editor process (NTSTATUS {:#010x})",
                    status as u32
                )));
            }
        }
    }
    Err(io::Error::other(
        "editor command line changed during inspection",
    ))
}

fn decode_command_line(buffer: &[usize], written: usize) -> io::Result<String> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid editor command line");
    let capacity = std::mem::size_of_val(buffer);
    if written < size_of::<UnicodeString>() || written > capacity {
        return Err(invalid());
    }
    let string = unsafe { &*buffer.as_ptr().cast::<UnicodeString>() };
    let start = buffer.as_ptr() as usize;
    let text = string.buffer as usize;
    let length = string.length as usize;
    if length % 2 != 0
        || text % 2 != 0
        || string.length > string.maximum_length
        || text < start + size_of::<UnicodeString>()
        || text
            .checked_add(length)
            .is_none_or(|end| end > start + written)
    {
        return Err(invalid());
    }
    let units = unsafe { std::slice::from_raw_parts(string.buffer, length / 2) };
    String::from_utf16(units).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn reads_the_running_process_command_line() {
        let command = command_line(std::process::id()).unwrap().unwrap();
        let executable = std::env::current_exe().unwrap();
        assert!(command.contains(executable.file_name().unwrap().to_str().unwrap()));
    }

    #[test]
    fn an_exited_process_is_not_an_open_project() {
        assert_eq!(command_line(u32::MAX).unwrap(), None);
    }

    unsafe extern "system" fn denied(
        _: *mut c_void,
        _: u32,
        _: *mut c_void,
        _: u32,
        _: *mut u32,
    ) -> i32 {
        0xc000_0022u32 as i32
    }

    #[test]
    fn an_unreadable_process_is_unknown_instead_of_closed() {
        assert!(read_command_line(ptr::null_mut(), denied).is_err());
    }

    unsafe extern "system" fn long_command(
        _: *mut c_void,
        _: u32,
        buffer: *mut c_void,
        capacity: u32,
        written: *mut u32,
    ) -> i32 {
        let command: Vec<u16> = format!("Godot.exe --path C:\\{}", "project ".repeat(100))
            .encode_utf16()
            .collect();
        let needed = size_of::<UnicodeString>() + command.len() * 2;
        *written = needed as u32;
        if capacity < needed as u32 {
            return STATUS_INFO_LENGTH_MISMATCH;
        }
        let text = buffer
            .cast::<u8>()
            .add(size_of::<UnicodeString>())
            .cast::<u16>();
        ptr::copy_nonoverlapping(command.as_ptr(), text, command.len());
        ptr::write(
            buffer.cast::<UnicodeString>(),
            UnicodeString {
                length: (command.len() * 2) as u16,
                maximum_length: (command.len() * 2) as u16,
                buffer: text,
            },
        );
        0
    }

    #[test]
    fn long_editor_command_lines_are_retried_without_truncation() {
        let command = read_command_line(ptr::null_mut(), long_command)
            .unwrap()
            .unwrap();
        assert_eq!(
            command,
            format!("Godot.exe --path C:\\{}", "project ".repeat(100))
        );
    }

    #[test]
    fn malformed_native_buffers_are_rejected() {
        let mut buffer = vec![0usize; 16];
        assert!(decode_command_line(&buffer, 0).is_err());
        assert!(decode_command_line(&buffer, 129).is_err());
        assert!(decode_command_line(&buffer, 128).is_err());
        let outside = UnicodeString {
            length: 4,
            maximum_length: 4,
            buffer: ptr::dangling(),
        };
        unsafe { ptr::write(buffer.as_mut_ptr().cast::<UnicodeString>(), outside) };
        assert!(decode_command_line(&buffer, 128).is_err());
    }
}
