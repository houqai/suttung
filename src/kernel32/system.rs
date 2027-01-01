//! The state of the computer, the environment, error texts, and more about files.
use super::{fail, fail_errno, input, output, str_a, str_w, to_fd, unix_path, Bool};
use super::{ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use super::files::Overlapped;
use crate::modules::{api, Handle};
use crate::sys;
use std::cmp::Ordering;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_NEGATIVE_SEEK: u32 = 131;
const ERROR_ENVVAR_NOT_FOUND: u32 = 203;
const ERROR_INVALID_FLAGS: u32 = 1004;
const ERROR_OLD_WIN_VERSION: u32 = 1150;
const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;

/// The version of Windows that programs see.
pub const VERSION: (u32, u32, u32) = (10, 0, 19045);

api! {
    GetFileSize GetFileSizeEx SetFilePointer SetFilePointerEx SetEndOfFile FlushFileBuffers GetFileTime GetFileType
    CreateDirectoryA CreateDirectoryW GetFileAttributesA GetFileAttributesW GetCurrentDirectoryA GetCurrentDirectoryW
    CancelIo CancelIoEx GetOverlappedResult GetOverlappedResultEx ReadFileEx CreateFile2 DeviceIoControl
    GetEnvironmentVariableA GetEnvironmentVariableW SetEnvironmentVariableA SetEnvironmentVariableW
    GetSystemInfo GetNativeSystemInfo GlobalMemoryStatus GlobalMemoryStatusEx GetSystemPowerStatus SetThreadExecutionState
    CreateMemoryResourceNotification QueryMemoryResourceNotification GetPhysicallyInstalledSystemMemory
    GetVersion GetVersionExA GetVersionExW RtlGetVersion RtlVerifyVersionInfo VerSetConditionMask VerifyVersionInfoA VerifyVersionInfoW
    GlobalAlloc GlobalReAlloc GlobalLock GlobalUnlock GlobalSize GlobalFree GlobalFlags GlobalHandle
    LocalAlloc LocalReAlloc LocalLock LocalUnlock LocalSize LocalFree
    FormatMessageA FormatMessageW OutputDebugStringW SetErrorMode TerminateProcess
    GetLocaleInfoA GetLocaleInfoW CompareStringA CompareStringW IsDBCSLeadByte IsDBCSLeadByteEx
    GetProfileIntA GetProfileIntW GetProfileStringA GetProfileStringW
    GetPrivateProfileIntA GetPrivateProfileIntW GetPrivateProfileStringA GetPrivateProfileStringW
    WritePrivateProfileStringA WritePrivateProfileStringW SearchPathA SearchPathW
    EnumResourceNamesA EnumResourceNamesW RtlCaptureStackBackTrace
}

extern "C" {
    fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
    fn ftruncate(fd: c_int, len: i64) -> c_int;
    fn fsync(fd: c_int) -> c_int;
    fn mkdir(path: *const c_char, mode: u16) -> c_int;
    fn sysctlbyname(name: *const c_char, old: *mut c_void, len: *mut usize, new: *const c_void, new_len: usize) -> c_int;
}

// --- Files ---

/// Reads the properties of an open file, without closing it.
pub fn metadata(h: Handle) -> Option<std::fs::Metadata> {
    use std::os::fd::FromRawFd;
    let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, None) };
    let file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
    file.metadata().ok().or_else(|| fail_errno(None))
}
unsafe extern "win64" fn GetFileSizeEx(h: Handle, out: *mut i64) -> Bool {
    let Some(data) = metadata(h) else { return 0 };
    out.write_unaligned(data.len() as i64);
    1
}
unsafe extern "win64" fn GetFileSize(h: Handle, high: *mut u32) -> u32 {
    let Some(data) = metadata(h) else { return u32::MAX };
    if !high.is_null() {
        *high = (data.len() >> 32) as u32;
    }
    fail(0, data.len() as u32)
}
/// Returns the new position. The numbers for `from` are the same on both systems.
fn seek(h: Handle, distance: i64, from: u32) -> Option<i64> {
    const EINVAL: i32 = 22;
    let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, None) };
    if from > 2 {
        return fail(ERROR_INVALID_PARAMETER, None);
    }
    match unsafe { lseek(fd, distance, from as c_int) } {
        -1 if std::io::Error::last_os_error().raw_os_error() == Some(EINVAL) => fail(ERROR_NEGATIVE_SEEK, None),
        -1 => fail_errno(None),
        at => Some(at),
    }
}
pub unsafe extern "win64" fn SetFilePointerEx(h: Handle, distance: i64, out: *mut i64, from: u32) -> Bool {
    let Some(at) = seek(h, distance, from) else { return 0 };
    if !out.is_null() {
        out.write_unaligned(at);
    }
    1
}
unsafe extern "win64" fn SetFilePointer(h: Handle, low: i32, high: *mut i32, from: u32) -> u32 {
    let distance = if high.is_null() { i64::from(low) } else { i64::from(*high) << 32 | i64::from(low as u32) };
    let Some(at) = seek(h, distance, from) else { return u32::MAX };
    if !high.is_null() {
        *high = (at >> 32) as i32;
    }
    // The result alone could also mean a failure.
    fail(0, at as u32)
}
unsafe extern "win64" fn SetEndOfFile(h: Handle) -> Bool {
    const FILE_CURRENT: u32 = 1;
    let Some(at) = seek(h, 0, FILE_CURRENT) else { return 0 };
    match to_fd(h) {
        Some(fd) if ftruncate(fd, at) == 0 => 1,
        _ => fail_errno(0),
    }
}
pub unsafe extern "win64" fn FlushFileBuffers(h: Handle) -> Bool {
    let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    if fsync(fd) == 0 { 1 } else { fail_errno(0) }
}
unsafe extern "win64" fn GetFileTime(h: Handle, created: *mut u64, used: *mut u64, written: *mut u64) -> Bool {
    let Some(data) = metadata(h) else { return 0 };
    for (out, time) in [(created, data.created()), (used, data.accessed()), (written, data.modified())] {
        if !out.is_null() {
            out.write_unaligned(time.map_or(0, super::file_time));
        }
    }
    1
}
pub unsafe extern "win64" fn GetFileType(h: Handle) -> u32 {
    const FILE_TYPE_DISK: u32 = 1;
    const FILE_TYPE_CHAR: u32 = 2;
    const FILE_TYPE_PIPE: u32 = 3;
    if crate::sync::other::<super::pipes::Pipe>(h).is_some() { return FILE_TYPE_PIPE }
    let Some(data) = metadata(h) else { return 0 };
    match data.mode() & 0o170000 {
        0o020000 => FILE_TYPE_CHAR,
        0o010000 | 0o140000 => FILE_TYPE_PIPE,
        _ => FILE_TYPE_DISK,
    }
}

pub fn create_directory(path: &str) -> Bool {
    let Some(path) = unix_path(path) else { return fail(ERROR_PATH_NOT_FOUND, 0) };
    if unsafe { mkdir(path.as_ptr(), 0o755) } == 0 {
        return 1;
    }
    const ENOENT: i32 = 2;
    const EEXIST: i32 = 17;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    match std::io::Error::last_os_error().raw_os_error() {
        Some(ENOENT) => fail(ERROR_PATH_NOT_FOUND, 0),
        Some(EEXIST) => fail(ERROR_ALREADY_EXISTS, 0),
        _ => fail_errno(0),
    }
}
unsafe extern "win64" fn CreateDirectoryA(path: *const i8, _security: usize) -> Bool {
    create_directory(&str_a(path))
}
pub unsafe extern "win64" fn CreateDirectoryW(path: *const u16, _security: usize) -> Bool {
    create_directory(&str_w(path))
}
fn attributes(path: &str) -> u32 {
    const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
    let Some(path) = unix_path(path) else { return fail(ERROR_PATH_NOT_FOUND, INVALID_FILE_ATTRIBUTES) };
    match std::fs::metadata(path.to_string_lossy().as_ref()) {
        Ok(data) => super::files::attributes_of(&data),
        Err(_) => fail_errno(INVALID_FILE_ATTRIBUTES),
    }
}
unsafe extern "win64" fn GetFileAttributesA(path: *const i8) -> u32 {
    attributes(&str_a(path))
}
unsafe extern "win64" fn GetFileAttributesW(path: *const u16) -> u32 {
    attributes(&str_w(path))
}
/// Copies text with a NUL and returns its length. If it does not fit, returns the needed room.
pub unsafe fn copy_or_size<T: Copy + Default>(text: &[T], out: *mut T, room: u32) -> u32 {
    if text.len() >= room as usize {
        return fail(ERROR_INSUFFICIENT_BUFFER, text.len() as u32 + 1);
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    *out.add(text.len()) = T::default();
    text.len() as u32
}
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}
pub fn current_directory() -> String {
    super::windows_path(&std::env::current_dir().unwrap_or_else(|_| "/".into()))
}
unsafe extern "win64" fn GetCurrentDirectoryA(room: u32, out: *mut u8) -> u32 {
    copy_or_size(current_directory().as_bytes(), out, room)
}
unsafe extern "win64" fn GetCurrentDirectoryW(room: u32, out: *mut u16) -> u32 {
    copy_or_size(&wide(&current_directory()), out, room)
}

// Overlapped operations are always done at once. Devices do not exist here.
unsafe extern "win64" fn CancelIo(h: Handle) -> Bool {
    if let Ok(socket) = crate::net::socket::get(h) {
        socket.cancel(None);
    }
    1
}
unsafe extern "win64" fn CancelIoEx(h: Handle, overlapped: usize) -> Bool {
    const ERROR_NOT_FOUND: u32 = 1168;
    if super::pipes::cancel(h, overlapped) { return 1 }
    let which = (overlapped != 0).then_some(overlapped);
    if crate::net::socket::get(h).is_ok_and(|socket| socket.cancel(which)) {
        return 1;
    }
    fail(ERROR_NOT_FOUND, 0)
}
unsafe extern "win64" fn GetOverlappedResult(h: Handle, overlapped: *const Overlapped, done: *mut u32, wait: Bool) -> Bool {
    GetOverlappedResultEx(h, overlapped, done, if wait != 0 { u32::MAX } else { 0 }, 0)
}
unsafe extern "win64" fn GetOverlappedResultEx(
    h: Handle, overlapped: *const Overlapped, done: *mut u32, ms: u32, _alertable: Bool,
) -> Bool {
    if let Some(pipe) = crate::sync::other::<super::pipes::Pipe>(h) {
        return super::pipes::result(pipe, overlapped, done, ms);
    }
    if crate::net::socket::get(h).is_ok() {
        return match crate::net::socket::result(overlapped, ms) {
            Ok(count) => {
                *done = count as u32;
                1
            }
            Err(code) => fail(crate::net::socket::system_error(code), 0),
        };
    }
    if crate::net::changes::owns(h) {
        return crate::net::changes::result(overlapped, done, ms);
    }
    super::files::overlapped_result(overlapped, done)
}
/// It would have to call the program back while this thread waits, which is not supported yet.
unsafe extern "win64" fn ReadFileEx(_h: Handle, _out: usize, _len: u32, _overlapped: usize, _callback: usize) -> Bool {
    gunnlod::once("ReadFileEx is not supported".into());
    fail(ERROR_NOT_SUPPORTED, 0)
}
/// The attributes and the flags are in a structure.
unsafe extern "win64" fn CreateFile2(
    path: *const u16, access: u32, _share: u32, disposition: u32, more: *const [u32; 3],
) -> Handle {
    let flags = if more.is_null() { 0 } else { (*more)[1] | (*more)[2] };
    super::create_file(&str_w(path), access, disposition, flags)
}
unsafe extern "win64" fn DeviceIoControl(
    _h: Handle, _code: u32, _in: usize, _in_len: u32, _out: usize, _out_len: u32, done: *mut u32, _overlapped: usize,
) -> Bool {
    if !done.is_null() {
        *done = 0;
    }
    fail(ERROR_NOT_SUPPORTED, 0)
}

// --- The environment ---

/// Names are not case-sensitive on Windows.
pub fn variable(name: &str) -> Option<(String, String)> {
    let all = std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
    all.into_iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .or_else(|| Some((name.to_owned(), usual_variable(name)?)))
        .or_else(|| fail(ERROR_ENVVAR_NOT_FOUND, None))
}
/// Variables that every Windows has, besides those with the folders of `drive`.
const USUAL: [&str; 6] = ["TEMP", "TMP", "SystemRoot", "windir", "OS", "PROCESSOR_ARCHITECTURE"];
const FOLDERS: [(&str, &str); 17] = [
    ("SystemDrive", "C:"),
    ("HOMEDRIVE", "C:"),
    ("HOMEPATH", "\\users\\steamuser"),
    ("USERPROFILE", "C:\\users\\steamuser"),
    ("APPDATA", "C:\\users\\steamuser\\AppData\\Roaming"),
    ("LOCALAPPDATA", "C:\\users\\steamuser\\AppData\\Local"),
    ("PUBLIC", "C:\\users\\Public"),
    ("ProgramData", "C:\\ProgramData"),
    ("ALLUSERSPROFILE", "C:\\ProgramData"),
    ("ProgramFiles", "C:\\Program Files"),
    ("ProgramW6432", "C:\\Program Files"),
    ("ProgramFiles(x86)", "C:\\Program Files (x86)"),
    ("CommonProgramFiles", "C:\\Program Files\\Common Files"),
    ("CommonProgramW6432", "C:\\Program Files\\Common Files"),
    ("CommonProgramFiles(x86)", "C:\\Program Files (x86)\\Common Files"),
    ("ComSpec", "C:\\Windows\\System32\\cmd.exe"),
    ("PATHEXT", ".COM;.EXE;.BAT;.CMD"),
];
fn usual_variable(name: &str) -> Option<String> {
    if let Some((_, value)) = FOLDERS.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)) {
        return Some((*value).to_owned());
    }
    Some(match name.to_ascii_uppercase().as_str() {
        "TEMP" | "TMP" => super::files::temporary_folder().trim_end_matches('\\').to_owned(),
        "SYSTEMROOT" | "WINDIR" => "C:\\Windows".into(),
        "OS" => "Windows_NT".into(),
        "PROCESSOR_ARCHITECTURE" => "AMD64".into(),
        "NUMBER_OF_PROCESSORS" => std::thread::available_parallelism().map_or(1, |n| n.get()).to_string(),
        _ => return None,
    })
}
/// The usual variables that the environment of macOS does not have. Programs with a C library of
/// their own read the whole environment, and find these only there.
pub fn missing_variables() -> Vec<(&'static str, String)> {
    let known: Vec<String> = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).collect();
    let is_missing = |name: &&str| !known.iter().any(|k| k.eq_ignore_ascii_case(name));
    let names = FOLDERS.iter().map(|(name, _)| *name).chain(USUAL).filter(is_missing);
    names.filter_map(|name| Some((name, usual_variable(name)?))).collect()
}
/// An empty value is a success with the length 0, so the last error is cleared.
unsafe extern "win64" fn GetEnvironmentVariableA(name: *const i8, out: *mut u8, room: u32) -> u32 {
    let Some((_, value)) = variable(&str_a(name)) else { return 0 };
    fail(0, ());
    copy_or_size(value.as_bytes(), out, room)
}
unsafe extern "win64" fn GetEnvironmentVariableW(name: *const u16, out: *mut u16, room: u32) -> u32 {
    let Some((_, value)) = variable(&str_w(name)) else { return 0 };
    fail(0, ());
    copy_or_size(&wide(&value), out, room)
}
fn set_variable(name: &str, value: Option<String>) -> Bool {
    if name.is_empty() || name.contains('=') {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let name = variable(name).map_or(name.to_owned(), |(k, _)| k);
    unsafe {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
    1
}
unsafe extern "win64" fn SetEnvironmentVariableA(name: *const i8, value: *const i8) -> Bool {
    set_variable(&str_a(name), (!value.is_null()).then(|| str_a(value)))
}
unsafe extern "win64" fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> Bool {
    set_variable(&str_w(name), (!value.is_null()).then(|| str_w(value)))
}

// --- The computer ---

#[repr(C)]
struct SystemInfo {
    architecture: u16,
    reserved: u16,
    page: u32,
    lowest: usize,
    highest: usize,
    processors: usize,
    count: u32,
    kind: u32,
    granularity: u32,
    level: u16,
    revision: u16,
}
narrow::shape!(SystemInfo { architecture: u16, reserved: u16, page: u32, lowest: usize, highest: usize, processors: usize, count: u32, kind: u32, granularity: u32, level: u16, revision: u16 });
unsafe extern "win64" fn GetSystemInfo(out: *mut SystemInfo) {
    const AMD64: u16 = 9;
    let count = std::thread::available_parallelism().map_or(1, |n| n.get()).min(64);
    out.write(SystemInfo {
        architecture: AMD64,
        reserved: 0,
        page: 0x1000,
        lowest: 0x1_0000,
        highest: 0x7fff_fffe_ffff,
        processors: usize::MAX >> (64 - count),
        count: count as u32,
        kind: 8664,
        granularity: 0x1_0000,
        level: 6,
        revision: 0,
    })
}
unsafe extern "win64" fn GetNativeSystemInfo(out: *mut SystemInfo) {
    GetSystemInfo(out)
}

fn system_value<T: Default>(name: &CStr) -> Option<T> {
    let (mut value, mut len) = (T::default(), size_of::<T>());
    let status =
        unsafe { sysctlbyname(name.as_ptr(), &mut value as *mut T as *mut c_void, &mut len, std::ptr::null(), 0) };
    (status == 0).then_some(value)
}
pub fn physical_memory() -> u64 {
    system_value(c"hw.memsize").unwrap_or(8 << 30)
}
fn free_percent() -> u64 {
    system_value::<c_int>(c"kern.memorystatus_level").unwrap_or(50).clamp(1, 100) as u64
}
pub fn free_memory() -> u64 {
    physical_memory() / 100 * free_percent()
}
/// In kilobytes.
unsafe extern "win64" fn GetPhysicallyInstalledSystemMemory(out: *mut u64) -> Bool {
    if out.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    out.write_unaligned(physical_memory() / 1024);
    1
}
pub fn low_memory() -> bool {
    // macOS reports normal pressure as 1, warning as 2 and critical as 4.
    system_value::<c_int>(c"kern.memorystatus_vm_pressure_level").unwrap_or(1) > 1
}
unsafe extern "win64" fn CreateMemoryResourceNotification(kind: u32) -> Handle {
    if kind > 1 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    crate::sync::create(None, crate::sync::Kind::Memory { low: kind == 0 })
}
unsafe extern "win64" fn QueryMemoryResourceNotification(handle: Handle, out: *mut Bool) -> Bool {
    let Some(object) = crate::sync::objects().get(handle) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let crate::sync::Kind::Memory { low } = *object.kind() else { return fail(ERROR_INVALID_HANDLE, 0) };
    *out = (low_memory() == low) as Bool;
    1
}
#[repr(C)]
struct MemoryStatus {
    len: u32,
    load: u32,
    physical: [u64; 2], // all and free, as the others
    page_file: [u64; 2],
    address_space: [u64; 2],
    extended: u64,
}
narrow::same!(MemoryStatus);
/// How many bytes macOS can still swap out. It makes files for that as it needs them, as long as the disk has room.
/// A part of the disk stays free, because macOS itself needs some.
pub fn swap_room() -> u64 {
    let (mut available, null) = (0, std::ptr::null_mut());
    unsafe { super::files::free_space("Z:\\private\\var\\vm", &mut available, null, null) };
    available / 2
}
unsafe extern "win64" fn GlobalMemoryStatusEx(out: *mut MemoryStatus) -> Bool {
    if (*out).len as usize != size_of::<MemoryStatus>() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let free = free_percent();
    let memory = [physical_memory(), free_memory()];
    const ADDRESSES: u64 = 0x7fff_fffe_0000;
    let load = 100 - free as u32;
    out.write(MemoryStatus {
        load,
        physical: memory,
        page_file: memory.map(|m| m + swap_room()),
        address_space: [ADDRESSES; 2],
        extended: 0,
        len: (*out).len,
    });
    1
}
/// The older form lacks the last field, and its length does not have to be set.
unsafe extern "win64" fn GlobalMemoryStatus(out: *mut u8) {
    const LEN: usize = 56;
    let mut status: MemoryStatus = std::mem::zeroed();
    status.len = size_of::<MemoryStatus>() as u32;
    GlobalMemoryStatusEx(&mut status);
    status.len = LEN as u32;
    std::ptr::copy_nonoverlapping(&raw const status as *const u8, out, LEN);
}
/// Everything is "unknown".
unsafe extern "win64" fn GetSystemPowerStatus(out: *mut [u8; 12]) -> Bool {
    *out = [255, 255, 255, 0, 255, 255, 255, 255, 255, 255, 255, 255];
    1
}
/// Programs ask to keep the screen on. That is ignored.
unsafe extern "win64" fn SetThreadExecutionState(_state: u32) -> u32 {
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    ES_CONTINUOUS
}

unsafe extern "win64" fn GetVersion() -> u32 {
    VERSION.2 << 16 | VERSION.1 << 8 | VERSION.0
}
/// The start of OSVERSIONINFO is the same for both kinds of text. The rest stays 0.
unsafe fn version_info(out: *mut u32, sizes: [u32; 2]) -> Bool {
    let size = *out;
    if !sizes.contains(&size) {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    const WIN32_NT: u32 = 2;
    const VER_NT_WORKSTATION: u8 = 1;
    std::ptr::write_bytes(out as *mut u8, 0, size as usize);
    for (i, value) in [size, VERSION.0, VERSION.1, VERSION.2, WIN32_NT].into_iter().enumerate() {
        *out.add(i) = value;
    }
    if size == sizes[1] {
        *(out as *mut u8).add(size as usize - 2) = VER_NT_WORKSTATION;
    }
    1
}
unsafe extern "win64" fn GetVersionExA(out: *mut u32) -> Bool {
    version_info(out, [148, 156])
}
unsafe extern "win64" fn GetVersionExW(out: *mut u32) -> Bool {
    version_info(out, [276, 284])
}
unsafe extern "win64" fn RtlGetVersion(out: *mut u32) -> i32 {
    version_info(out, [276, 284]);
    0
}

/// Each kind of number has a bit in `kinds`, and three bits for the condition in the mask.
unsafe extern "win64" fn VerSetConditionMask(mask: u64, kinds: u32, condition: u8) -> u64 {
    (0..8).filter(|i| kinds >> i & 1 != 0).fold(mask, |mask, i| mask | u64::from(condition & 7) << (i * 3))
}
unsafe extern "win64" fn VerifyVersionInfoW(wanted: *const u8, kinds: u32, mask: u64) -> Bool {
    verify_version(wanted, 276, kinds, mask)
}
unsafe extern "win64" fn VerifyVersionInfoA(wanted: *const u8, kinds: u32, mask: u64) -> Bool {
    verify_version(wanted, 148, kinds, mask)
}
unsafe extern "win64" fn RtlVerifyVersionInfo(wanted: *const u8, kinds: u32, mask: u64) -> u32 {
    const STATUS_REVISION_MISMATCH: u32 = 0xc000_0059;
    if VerifyVersionInfoW(wanted, kinds, mask) != 0 { 0 } else { STATUS_REVISION_MISMATCH }
}
/// `service_pack` is where that number is. A text of either kind is in front of it.
unsafe fn verify_version(wanted: *const u8, service_pack: usize, kinds: u32, mask: u64) -> Bool {
    const MINOR: u32 = 0;
    const MAJOR: u32 = 1;
    const BUILD: u32 = 2;
    const SERVICE_PACK_MINOR: u32 = 4;
    const SERVICE_PACK_MAJOR: u32 = 5;
    let number = |at: usize| (wanted.add(at) as *const u32).read_unaligned();
    let short = |at: usize| u32::from((wanted.add(at) as *const u16).read_unaligned());
    let meets = |order: Ordering, condition: u64| match condition {
        1 => order.is_eq(),
        2 => order.is_gt(),
        3 => order.is_ge(),
        4 => order.is_lt(),
        5 => order.is_le(),
        _ => false,
    };
    let condition = |kind: u32| mask >> (kind * 3) & 7;
    // These are parts of one number. The condition of the first one counts.
    let parts = [
        (MAJOR, VERSION.0, number(4)),
        (MINOR, VERSION.1, number(8)),
        (SERVICE_PACK_MAJOR, 0, short(service_pack)),
        (SERVICE_PACK_MINOR, 0, short(service_pack + 2)),
    ];
    let asked: Vec<_> = parts.into_iter().filter(|(kind, ..)| kinds >> kind & 1 != 0).collect();
    let order = asked.iter().map(|(_, own, other)| own.cmp(other)).find(|o| o.is_ne()).unwrap_or(Ordering::Equal);
    let version_fits = asked.first().is_none_or(|(kind, ..)| meets(order, condition(*kind)));
    let build_fits = kinds >> BUILD & 1 == 0 || meets(VERSION.2.cmp(&number(12)), condition(BUILD));
    if version_fits && build_fits { 1 } else { fail(ERROR_OLD_WIN_VERSION, 0) }
}

// --- Old memory functions. A handle is the address itself. ---

pub unsafe extern "win64" fn GlobalAlloc(flags: u32, n: usize) -> *mut c_void {
    const ZERO: u32 = 0x40;
    if flags & ZERO != 0 { sys::calloc(1, n.max(1)) } else { sys::malloc(n.max(1)) }
}
unsafe extern "win64" fn GlobalReAlloc(p: *mut c_void, n: usize, flags: u32) -> *mut c_void {
    const ZERO: u32 = 0x40;
    let old = if p.is_null() { 0 } else { sys::malloc_size(p) };
    let new = sys::realloc(p, n.max(1));
    if flags & ZERO != 0 && !new.is_null() && n > old {
        (new as *mut u8).add(old).write_bytes(0, n - old);
    }
    new
}
unsafe extern "win64" fn GlobalLock(p: *mut c_void) -> *mut c_void {
    p
}
/// Zero and no error mean that nothing is locked any more.
unsafe extern "win64" fn GlobalUnlock(_p: *mut c_void) -> Bool {
    fail(0, 0)
}
pub unsafe extern "win64" fn GlobalSize(p: *mut c_void) -> usize {
    if p.is_null() { fail(ERROR_INVALID_HANDLE, 0) } else { sys::malloc_size(p) }
}
pub unsafe extern "win64" fn GlobalFree(p: *mut c_void) -> usize {
    sys::free(p);
    0
}
unsafe extern "win64" fn GlobalFlags(p: *mut c_void) -> u32 {
    if p.is_null() { fail(ERROR_INVALID_HANDLE, 0x8000) } else { 0 }
}
unsafe extern "win64" fn GlobalHandle(p: *mut c_void) -> *mut c_void {
    if p.is_null() { fail(ERROR_INVALID_HANDLE, std::ptr::null_mut()) } else { p }
}
unsafe extern "win64" fn LocalAlloc(flags: u32, n: usize) -> *mut c_void {
    GlobalAlloc(flags, n)
}
unsafe extern "win64" fn LocalReAlloc(p: *mut c_void, n: usize, flags: u32) -> *mut c_void {
    GlobalReAlloc(p, n, flags)
}
unsafe extern "win64" fn LocalLock(p: *mut c_void) -> *mut c_void {
    GlobalLock(p)
}
unsafe extern "win64" fn LocalUnlock(p: *mut c_void) -> Bool {
    GlobalUnlock(p)
}
unsafe extern "win64" fn LocalSize(p: *mut c_void) -> usize {
    GlobalSize(p)
}
unsafe extern "win64" fn LocalFree(p: *mut c_void) -> usize {
    GlobalFree(p)
}

// --- Errors ---

fn error_text(code: u32) -> String {
    let known = match code {
        0 => "The operation completed successfully.",
        2 => "The system cannot find the file specified.",
        3 => "The system cannot find the path specified.",
        5 => "Access is denied.",
        6 => "The handle is invalid.",
        8 | 0x8007_000e => "Not enough memory.",
        50 | 0x8007_0032 => "The request is not supported.",
        80 => "The file exists.",
        87 | 0x8007_0057 => "The parameter is incorrect.",
        122 => "The buffer is too small.",
        126 => "The specified module could not be found.",
        127 => "The specified procedure could not be found.",
        131 => "The position is before the start of the file.",
        183 => "The file already exists.",
        1400 => "Invalid window handle.",
        0x8004_0154 => "Class not registered.",
        _ => return format!("Error {code:#x}.\r\n"),
    };
    format!("{known}\r\n")
}
/// Only texts of the system. Returns None with the last error set.
fn system_message(flags: u32, code: u32) -> Option<String> {
    const FROM_SYSTEM: u32 = 0x1000;
    if flags & FROM_SYSTEM == 0 { fail(ERROR_NOT_SUPPORTED, None) } else { Some(error_text(code)) }
}
/// With this flag, `out` is a place for a pointer to new memory.
unsafe fn message_to<T: Copy + Default>(flags: u32, text: &[T], out: *mut T, room: u32) -> u32 {
    const ALLOCATE_BUFFER: u32 = 0x100;
    if flags & ALLOCATE_BUFFER != 0 {
        let p = sys::calloc((text.len() + 1).max(room as usize), size_of::<T>()) as *mut T;
        *(out as *mut *mut T) = p;
        return copy_or_size(text, p, text.len() as u32 + 1);
    }
    if text.len() >= room as usize { fail(ERROR_INSUFFICIENT_BUFFER, 0) } else { copy_or_size(text, out, room) }
}
unsafe extern "win64" fn FormatMessageA(
    flags: u32, _source: usize, code: u32, _language: u32, out: *mut u8, room: u32, _arguments: usize,
) -> u32 {
    system_message(flags, code).map_or(0, |text| message_to(flags, text.as_bytes(), out, room))
}
unsafe extern "win64" fn FormatMessageW(
    flags: u32, _source: usize, code: u32, _language: u32, out: *mut u16, room: u32, _arguments: usize,
) -> u32 {
    system_message(flags, code).map_or(0, |text| message_to(flags, &wide(&text), out, room))
}
unsafe extern "win64" fn OutputDebugStringW(_text: *const u16) {}
unsafe extern "win64" fn SetErrorMode(mode: u32) -> u32 {
    static MODE: AtomicU32 = AtomicU32::new(0);
    MODE.swap(mode, Relaxed)
}
/// Only for the program itself.
unsafe extern "win64" fn TerminateProcess(process: Handle, code: u32) -> Bool {
    const CURRENT_PROCESS: Handle = usize::MAX;
    if process == CURRENT_PROCESS {
        sys::_exit(code as i32);
    }
    if super::child::end(process) {
        return 1;
    }
    fail(ERROR_INVALID_HANDLE, 0)
}

// --- Languages. The user always has American English. ---

pub fn locale_info(what: u32) -> Option<&'static str> {
    const NO_USER_OVERRIDE: u32 = 0x8000_0000;
    const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
        "December",
    ];
    let what = what & !NO_USER_OVERRIDE;
    Some(match what {
        0x01 | 0x09 => "0409",
        0x02 | 0x72 | 0x73 => "English (United States)",
        0x03 => "ENU",
        0x04 | 0x1001 => "English",
        0x05 | 0x0a => "1",
        0x06 | 0x08 | 0x1002 => "United States",
        0x07 | 0x5e => "USA",
        0x0b | 0x1004 => "65001",
        0x0c => ",",
        // Numbers and money
        0x0d => "1", // no metric system
        0x0e | 0x16 => ".",
        0x0f | 0x17 => ",",
        0x10 | 0x18 => "3;0",
        0x11 | 0x19 | 0x1a => "2",
        0x12 => "1",
        0x13 => "0123456789",
        0x14 => "$",
        0x15 => "USD",
        0x1b | 0x1c => "0",
        0x50 => "",
        0x51 => "-",
        0x52 => "3",
        0x53 => "0",
        0x69 => "NaN",
        0x6a => "∞",
        0x6b => "-∞",
        0x74 | 0x75 => "1",
        0x76 => "%",
        0x77 => "‰",
        0x1007 | 0x1008 => "US Dollar",
        0x1010 | 0x1014 => "1",
        // Dates and times
        0x1d => "/",
        0x1e => ":",
        0x1f => "M/d/yyyy",
        0x20 => "dddd, MMMM d, yyyy",
        0x21 | 0x23 | 0x25 => "0",
        0x24 => "1",
        0x28 => "AM",
        0x29 => "PM",
        0x2a..=0x30 => DAYS[what as usize - 0x2a],
        0x31..=0x37 => &DAYS[what as usize - 0x31][..3],
        0x38..=0x43 => MONTHS[what as usize - 0x38],
        0x44..=0x4f => &MONTHS[what as usize - 0x44][..3],
        0x78 => "MMMM d",
        0x79 => "h:mm tt",
        0x1003 => "h:mm:ss tt",
        0x1006 => "MMMM yyyy",
        0x1009 => "1",
        0x100c => "6", // weeks start on Sunday
        0x100d => "0",
        // Names in standards
        0x59 => "en",
        0x5a => "US",
        0x5b => "244",
        0x5c => "en-US",
        0x5d | 0x67 => "eng",
        0x70 => "0", // from left to right
        0x100a => "1",
        _ => return fail(ERROR_INVALID_PARAMETER, None),
    })
}
/// The same for other languages, which only differ in their names, their code pages and how they write numbers.
fn info_of(locale: u32, what: u32) -> Option<String> {
    let other = super::languages::by_number(locale).and_then(|l| l.about(what));
    other.or_else(|| locale_info(what).map(str::to_owned))
}
unsafe extern "win64" fn GetLocaleInfoA(locale: u32, what: u32, out: *mut u8, room: i32) -> i32 {
    info_of(locale, what).map_or(0, |s| output(&[s.as_bytes(), &[0]].concat(), out, room))
}
pub unsafe extern "win64" fn GetLocaleInfoW(locale: u32, what: u32, out: *mut u16, room: i32) -> i32 {
    const RETURN_NUMBER: u32 = 0x2000_0000;
    if what & RETURN_NUMBER != 0 {
        let Some(text) = info_of(locale, what & !RETURN_NUMBER) else { return 0 };
        // Only the number of a language is written with base 16.
        let base = if matches!(what & 0xffff, 0x01 | 0x09) { 16 } else { 10 };
        let Ok(number) = u32::from_str_radix(&text, base) else { return fail(ERROR_INVALID_FLAGS, 0) };
        return output(&[number as u16, (number >> 16) as u16], out, room);
    }
    info_of(locale, what).map_or(0, |s| output(&[wide(&s), vec![0]].concat(), out, room))
}
/// 1 is less, 2 is equal, 3 is greater. Compares code points, as `lstrcmpW` does.
fn compare(flags: u32, a: String, b: String) -> i32 {
    const IGNORE_CASE: u32 = 1;
    let order = if flags & IGNORE_CASE != 0 { a.to_lowercase().cmp(&b.to_lowercase()) } else { a.cmp(&b) };
    order as i32 + 2
}
/// Removes the terminator that `input` includes for a length of -1.
fn text_only<T: Default + PartialEq>(text: &[T], len: i32) -> &[T] {
    if len == -1 { &text[..text.len() - 1] } else { text }
}
pub unsafe extern "win64" fn CompareStringA(_locale: u32, flags: u32, a: *const u8, a_len: i32, b: *const u8, b_len: i32) -> i32 {
    let (Some(x), Some(y)) = (input(a, a_len), input(b, b_len)) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    let text = |s: &[u8]| String::from_utf8_lossy(s).into_owned();
    compare(flags, text(text_only(x, a_len)), text(text_only(y, b_len)))
}
pub unsafe extern "win64" fn CompareStringW(_locale: u32, flags: u32, a: *const u16, a_len: i32, b: *const u16, b_len: i32) -> i32 {
    let (Some(x), Some(y)) = (input(a, a_len), input(b, b_len)) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    compare(flags, String::from_utf16_lossy(text_only(x, a_len)), String::from_utf16_lossy(text_only(y, b_len)))
}
unsafe extern "win64" fn IsDBCSLeadByte(_byte: u8) -> Bool {
    0
}
unsafe extern "win64" fn IsDBCSLeadByteEx(code_page: u32, byte: u8) -> Bool {
    super::languages::is_lead_byte(code_page, byte) as Bool
}

// --- INI files and path search ---

fn profile_path(file: &str) -> Option<std::path::PathBuf> {
    let unix = unix_path(file)?;
    Some(std::path::PathBuf::from(unix.to_string_lossy().into_owned()))
}
fn read_ini(file: &str, section: &str, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(profile_path(file)?).ok()?;
    let mut in_section = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_section = name.trim().eq_ignore_ascii_case(section);
            continue;
        }
        if in_section {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    let v = v.trim();
                    let v = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(v);
                    return Some(v.to_owned());
                }
            }
        }
    }
    None
}
fn write_ini(file: &str, section: &str, key: Option<&str>, value: Option<&str>) -> Bool {
    let Some(path) = profile_path(file) else { return fail(ERROR_PATH_NOT_FOUND, 0) };
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(String::from).collect();
    let mut sec_start = None;
    let mut sec_end = lines.len();
    for (i, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if sec_start.is_some() {
                sec_end = i;
                break;
            }
            if name.trim().eq_ignore_ascii_case(section) {
                sec_start = Some(i);
            }
        }
    }
    match (key, value) {
        (None, _) => {
            if let Some(start) = sec_start {
                lines.drain(start..sec_end);
            }
        }
        (Some(k), val) => {
            if let Some(start) = sec_start {
                let found = (start + 1..sec_end).find(|&i| {
                    lines[i].split_once('=').is_some_and(|(lhs, _)| lhs.trim().eq_ignore_ascii_case(k))
                });
                match (found, val) {
                    (Some(i), Some(v)) => lines[i] = format!("{k}={v}"),
                    (Some(i), None) => _ = lines.remove(i),
                    (None, Some(v)) => lines.insert(sec_end, format!("{k}={v}")),
                    (None, None) => {}
                }
            } else if let Some(v) = val {
                lines.push(format!("[{section}]"));
                lines.push(format!("{k}={v}"));
            }
        }
    }
    let body = if lines.is_empty() { String::new() } else { format!("{}\r\n", lines.join("\r\n")) };
    if std::fs::write(path, body).is_ok() { 1 } else { fail_errno(0) }
}
fn parse_ini_int(text: &str, default: i32) -> u32 {
    let s = text.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).unwrap_or(default as u32)
    } else {
        s.parse::<i32>().map_or(default as u32, |n| n as u32)
    }
}
unsafe fn write_profile_out<T: Copy + Default>(text: &[T], out: *mut T, room: u32) -> u32 {
    if out.is_null() || room == 0 {
        return 0;
    }
    let n = text.len().min(room as usize - 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, n);
    *out.add(n) = T::default();
    n as u32
}
unsafe extern "win64" fn GetProfileIntA(_section: *const i8, _key: *const i8, default: i32) -> u32 {
    default as u32
}
unsafe extern "win64" fn GetProfileIntW(_section: *const u16, _key: *const u16, default: i32) -> u32 {
    default as u32
}
unsafe extern "win64" fn GetProfileStringA(
    _section: *const i8, _key: *const i8, default: *const i8, out: *mut u8, room: u32,
) -> u32 {
    let text = if default.is_null() { String::new() } else { str_a(default) };
    write_profile_out(text.as_bytes(), out, room)
}
unsafe extern "win64" fn GetProfileStringW(
    _section: *const u16, _key: *const u16, default: *const u16, out: *mut u16, room: u32,
) -> u32 {
    let text = if default.is_null() { String::new() } else { str_w(default) };
    write_profile_out(&wide(&text), out, room)
}
unsafe extern "win64" fn GetPrivateProfileIntA(section: *const i8, key: *const i8, default: i32, file: *const i8) -> u32 {
    if section.is_null() || key.is_null() || file.is_null() {
        return default as u32;
    }
    read_ini(&str_a(file), &str_a(section), &str_a(key)).map_or(default as u32, |v| parse_ini_int(&v, default))
}
unsafe extern "win64" fn GetPrivateProfileIntW(section: *const u16, key: *const u16, default: i32, file: *const u16) -> u32 {
    if section.is_null() || key.is_null() || file.is_null() {
        return default as u32;
    }
    read_ini(&str_w(file), &str_w(section), &str_w(key)).map_or(default as u32, |v| parse_ini_int(&v, default))
}
unsafe extern "win64" fn GetPrivateProfileStringA(
    section: *const i8, key: *const i8, default: *const i8, out: *mut u8, room: u32, file: *const i8,
) -> u32 {
    let fallback = if default.is_null() { String::new() } else { str_a(default).trim_end().to_owned() };
    let text = if !section.is_null() && !key.is_null() && !file.is_null() {
        read_ini(&str_a(file), &str_a(section), &str_a(key)).unwrap_or(fallback)
    } else {
        fallback
    };
    write_profile_out(text.as_bytes(), out, room)
}
unsafe extern "win64" fn GetPrivateProfileStringW(
    section: *const u16, key: *const u16, default: *const u16, out: *mut u16, room: u32, file: *const u16,
) -> u32 {
    let fallback = if default.is_null() { String::new() } else { str_w(default).trim_end().to_owned() };
    let text = if !section.is_null() && !key.is_null() && !file.is_null() {
        read_ini(&str_w(file), &str_w(section), &str_w(key)).unwrap_or(fallback)
    } else {
        fallback
    };
    write_profile_out(&wide(&text), out, room)
}
unsafe extern "win64" fn WritePrivateProfileStringA(
    section: *const i8, key: *const i8, value: *const i8, file: *const i8,
) -> Bool {
    if section.is_null() || file.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let key = (!key.is_null()).then(|| str_a(key));
    let value = (!value.is_null()).then(|| str_a(value));
    write_ini(&str_a(file), &str_a(section), key.as_deref(), value.as_deref())
}
unsafe extern "win64" fn WritePrivateProfileStringW(
    section: *const u16, key: *const u16, value: *const u16, file: *const u16,
) -> Bool {
    if section.is_null() || file.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let key = (!key.is_null()).then(|| str_w(key));
    let value = (!value.is_null()).then(|| str_w(value));
    write_ini(&str_w(file), &str_w(section), key.as_deref(), value.as_deref())
}
fn search_path(dirs: Option<&str>, file: &str, ext: Option<&str>) -> Option<String> {
    let name = match ext {
        Some(ext) if !file.contains('.') => format!("{file}{ext}"),
        _ => file.to_owned(),
    };
    let mut candidates = Vec::new();
    if let Some(dirs) = dirs {
        candidates.extend(dirs.split(';').filter(|d| !d.is_empty()).map(String::from));
    } else {
        candidates.push(current_directory());
    }
    for dir in candidates {
        let full = super::files::full_path(&format!("{}\\{name}", dir.trim_end_matches(['\\', '/'])));
        if let Some(unix) = unix_path(&full) {
            if std::path::Path::new(&unix.to_string_lossy().into_owned()).exists() {
                return Some(full);
            }
        }
    }
    None
}
unsafe extern "win64" fn SearchPathA(
    path: *const i8, file: *const i8, ext: *const i8, room: u32, out: *mut u8, part: *mut *mut u8,
) -> u32 {
    if file.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let dirs = (!path.is_null()).then(|| str_a(path));
    let ext = (!ext.is_null()).then(|| str_a(ext));
    let Some(found) = search_path(dirs.as_deref(), &str_a(file), ext.as_deref()) else {
        return fail(super::ERROR_FILE_NOT_FOUND, 0);
    };
    let len = copy_or_size(found.as_bytes(), out, room);
    if !part.is_null() && !out.is_null() && len < room {
        let at = found.rfind(['\\', '/']).map_or(0, |i| i + 1);
        *part = out.add(at);
    }
    len
}
unsafe extern "win64" fn SearchPathW(
    path: *const u16, file: *const u16, ext: *const u16, room: u32, out: *mut u16, part: *mut *mut u16,
) -> u32 {
    if file.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let dirs = (!path.is_null()).then(|| str_w(path));
    let ext = (!ext.is_null()).then(|| str_w(ext));
    let Some(found) = search_path(dirs.as_deref(), &str_w(file), ext.as_deref()) else {
        return fail(super::ERROR_FILE_NOT_FOUND, 0);
    };
    let units = wide(&found);
    let len = copy_or_size(&units, out, room);
    if !part.is_null() && !out.is_null() && len < room {
        let at = found.rfind(['\\', '/']).map_or(0, |i| i + 1);
        *part = out.add(wide(&found[..at]).len());
    }
    len
}

// --- Not there yet ---

unsafe extern "win64" fn EnumResourceNamesA(_module: Handle, _kind: usize, _f: usize, _argument: isize) -> Bool {
    fail(ERROR_RESOURCE_DATA_NOT_FOUND, 0)
}
unsafe extern "win64" fn EnumResourceNamesW(_module: Handle, _kind: usize, _f: usize, _argument: isize) -> Bool {
    fail(ERROR_RESOURCE_DATA_NOT_FOUND, 0)
}
unsafe extern "win64" fn RtlCaptureStackBackTrace(_skip: u32, _count: u32, _out: usize, _hash: usize) -> u16 {
    0
}
