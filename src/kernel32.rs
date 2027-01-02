//! Our kernel32: Windows functions on top of macOS ones.
//!
//! To add a function, write it as `unsafe extern "win64" fn` and list it in `api!`.
#![allow(non_snake_case)]
pub mod files;
pub mod heap;
mod languages;
mod locale;
pub mod native;
mod native_files;
mod native_memory;
mod native_threads;
pub mod child;
pub mod parent;
mod pipes;
pub mod pool;
pub mod process;
pub mod system;
mod work;

use crate::loader::{self, Symbol};
use crate::modules::{api, Handle, Module};
use crate::{redist, steam, sync, sys, thread};
use files::Overlapped;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{c_void, CStr, CString};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

pub type Bool = i32;

const INVALID_HANDLE: Handle = usize::MAX;

pub const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_INVALID_HANDLE: u32 = 6;
pub const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_BAD_LENGTH: u32 = 24;
const ERROR_GEN_FAILURE: u32 = 31;
pub const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_FILE_EXISTS: u32 = 80;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_INVALID_ADDRESS: u32 = 487;
const ERROR_NO_UNICODE_TRANSLATION: u32 = 1113;

/// Finds a function in this file or in one of its parts.
pub fn lookup(name: &str) -> Option<usize> {
    lookup_here(name)
        .or_else(|| system::lookup(name))
        .or_else(|| files::lookup(name))
        .or_else(|| pipes::lookup(name))
        .or_else(|| process::lookup(name))
        .or_else(|| locale::lookup(name))
        .or_else(|| pool::lookup(name))
        .or_else(|| work::lookup(name))
        .or_else(|| {
            // ntdll has two names for each of these.
            let name = name.strip_prefix("Zw").map_or(name.to_owned(), |rest| format!("Nt{rest}"));
            native::lookup(&name).or_else(|| native_files::lookup(&name)).or_else(|| native_memory::lookup(&name))
                .or_else(|| native_threads::lookup(&name))
        })
}

api! { lookup_here:
    ExitProcess GetLastError SetLastError GetCommandLineA GetCommandLineW
    GetStdHandle CreateFileA CreateFileW ReadFile WriteFile CloseHandle
    DeleteFileA DeleteFileW WriteConsoleA WriteConsoleW
    GetProcessHeap HeapAlloc HeapFree RtlAllocateHeap RtlFreeHeap VirtualAlloc VirtualFree VirtualProtect DiscardVirtualMemory
    GetModuleHandleA GetModuleHandleW GetModuleHandleExA GetModuleHandleExW GetProcAddress FreeLibrary
    LoadLibraryA LoadLibraryW LoadLibraryExA LoadLibraryExW GetModuleFileNameA GetModuleFileNameW
    DisableThreadLibraryCalls
    Sleep SleepEx GetTickCount64 QueryPerformanceCounter QueryPerformanceFrequency GetSystemTimeAsFileTime
    GetCurrentProcessId GetTickCount GetProcessAffinityMask IsDebuggerPresent OutputDebugStringA VirtualQuery
    timeGetTime timeBeginPeriod timeEndPeriod timeGetDevCaps GetStartupInfoA GetStartupInfoW MulDiv
    MultiByteToWideChar WideCharToMultiByte lstrlenA lstrlenW lstrcmpW
}

struct Process {
    command_line_a: CString,
    command_line_w: Vec<u16>,
    start: Instant,
}
thread_local! {
    static LAST_ERROR: Cell<u32> = const { Cell::new(0) };
}
static PROCESS: OnceLock<Process> = OnceLock::new();
/// VirtualAlloc regions: base address to size. VirtualFree is not told the size.
static REGIONS: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

pub fn init(args: &[String]) {
    // The first use of a lock allocates memory, which `is_program_code` must not do in a signal handler.
    drop(REGIONS.lock());
    files::prepare_views();
    let line = args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");
    let _ = PROCESS.set(Process {
        command_line_w: line.encode_utf16().chain([0]).collect(),
        command_line_a: CString::new(line).expect("arguments cannot contain NUL"),
        start: Instant::now(),
    });
}

/// Whether an address belongs to the program: an image, or memory it has allocated or mapped for code.
/// Safe to call from a signal handler.
pub fn is_program_code(at: usize) -> bool {
    if loader::containing(at).is_some() {
        return true;
    }
    // If this thread was interrupted while it held the lock, it was in our code. So give up after a while.
    let within = |list: &Mutex<BTreeMap<usize, usize>>| {
        for _ in 0..1000 {
            if let Ok(list) = list.try_lock() {
                return list.range(..=at).next_back().is_some_and(|(base, size)| at - base < *size);
            }
            std::thread::yield_now();
        }
        false
    };
    within(&REGIONS) || within(&files::VIEWS)
}

fn process() -> &'static Process {
    PROCESS.get().expect("winapi::init was not called")
}

/// Quotes one argument the way Windows programs expect to parse it back.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.into();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '"' {
            // Backslashes before a quote are doubled, and the quote is escaped.
            out.push_str(&"\\".repeat(slashes + 1));
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        out.push(c);
    }
    out.push_str(&"\\".repeat(slashes));
    out.push('"');
    out
}

/// `Z:\` is the macOS root, as in Wine. Drive C is a folder of the program, see `drive`. The DLLs
/// that we replace and perhaps files of Steam seem to be on it too.
/// Other drives, devices and servers do not exist.
pub fn unix_path(path: &str) -> Option<CString> {
    const SYSTEM: &str = "c:/windows/system32/";
    let lower = path.to_ascii_lowercase().replace('\\', "/");
    if let Some(name) = lower.trim_start_matches("//?/").strip_prefix(SYSTEM) {
        let real = steam::windows_files().map(|folder| folder.join(name)).filter(|p| steam::is_windows_client(p));
        if let Some(path) = real {
            return CString::new(path.to_str()?).ok();
        }
        if let Some(path) = redist::find(name, loader::program().path()) {
            return CString::new(path.to_str()?).ok();
        }
        let module = Module::by_name(name).filter(|m| m.file_name() == name)?;
        return CString::new(module.file()?.to_str()?).ok();
    }
    if let Some(name) = lower.trim_start_matches("//?/").strip_prefix(steam::WINDOWS_FOLDER) {
        return CString::new(steam::windows_files()?.join(name).to_str()?).ok();
    }
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    if path.starts_with("//") {
        return None;
    }
    let path = match path.as_bytes() {
        [b'z' | b'Z', b':'] => "/",
        [b'z' | b'Z', b':', rest @ ..] if rest.first() == Some(&b'/') => &path[2..],
        [b'c' | b'C', b':', rest @ ..] if rest.is_empty() || rest[0] == b'/' => {
            return CString::new(crate::drive::file(&path[2..])?.to_str()?).ok();
        }
        [_, b':', ..] => return None,
        _ => &path[..],
    };
    CString::new(path).ok()
}

pub fn windows_path(path: &std::path::Path) -> String {
    if let Some(name) = steam::windows_files().and_then(|folder| path.strip_prefix(folder).ok()) {
        return format!("C:\\Program Files (x86)\\Steam\\{}", name.to_string_lossy().replace('/', "\\"));
    }
    if let Some(name) = redist::folder().and_then(|folder| path.strip_prefix(folder).ok()).and_then(|p| p.file_name()) {
        return format!("C:\\Windows\\System32\\{}", name.to_string_lossy());
    }
    if let Some(name) = crate::drive::place().and_then(|root| path.strip_prefix(root).ok()) {
        return format!("C:\\{}", name.to_string_lossy().replace('/', "\\"));
    }
    format!("Z:{}", path.to_string_lossy().replace('/', "\\"))
}

/// Sets the last error of the thread and returns `value`.
pub fn fail<T>(code: u32, value: T) -> T {
    LAST_ERROR.set(code);
    value
}
fn fail_errno<T>(value: T) -> T {
    let code = match std::io::Error::last_os_error().raw_os_error() {
        Some(2) => ERROR_FILE_NOT_FOUND,
        Some(9) => ERROR_INVALID_HANDLE,
        Some(12) => ERROR_NOT_ENOUGH_MEMORY,
        Some(1 | 13) => ERROR_ACCESS_DENIED,
        Some(17) => ERROR_FILE_EXISTS,
        _ => ERROR_GEN_FAILURE,
    };
    fail(code, value)
}

pub unsafe fn str_a(p: *const i8) -> String {
    CStr::from_ptr(p).to_string_lossy().into_owned()
}
pub unsafe fn str_w(p: *const u16) -> String {
    let len = (0..).take_while(|&i| *p.add(i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

// Handles are file descriptors, shifted so that no valid handle is 0.
pub fn to_handle(fd: i32) -> Handle {
    (fd as usize + 1) * 4
}
pub fn to_fd(h: Handle) -> Option<i32> {
    (h != 0 && h % 4 == 0).then(|| i32::try_from(h / 4 - 1).ok()).flatten()
}

// --- Process ---

unsafe extern "win64" fn ExitProcess(code: u32) {
    thread::exit_process(code)
}
pub(crate) unsafe extern "win64" fn GetLastError() -> u32 {
    LAST_ERROR.get()
}
unsafe extern "win64" fn SetLastError(code: u32) {
    LAST_ERROR.set(code)
}
pub fn command_line() -> (*const i8, *const u16) {
    (process().command_line_a.as_ptr(), process().command_line_w.as_ptr())
}
unsafe extern "win64" fn GetCommandLineA()-> *const i8 {
    process().command_line_a.as_ptr()
}
unsafe extern "win64" fn GetCommandLineW() -> *const u16 {
    process().command_line_w.as_ptr()
}
unsafe extern "win64" fn GetCurrentProcessId() -> u32 {
    std::process::id()
}

/// One bit for each processor.
unsafe extern "win64" fn GetProcessAffinityMask(_process: Handle, process: *mut usize, system: *mut usize) -> Bool {
    let n = std::thread::available_parallelism().map_or(1, |n| n.get()).min(64);
    let mask = usize::MAX >> (64 - n);
    (*process, *system) = (mask, mask);
    1
}
unsafe extern "win64" fn IsDebuggerPresent() -> Bool {
    0
}
unsafe extern "win64" fn OutputDebugStringA(_text: *const i8) {}

// --- Files and console ---

unsafe extern "win64" fn GetStdHandle(which: u32) -> Handle {
    match which as i32 {
        -10 => to_handle(0),
        -11 => to_handle(1),
        -12 => to_handle(2),
        _ => fail(ERROR_INVALID_HANDLE, INVALID_HANDLE),
    }
}

fn create_file(path: &str, access: u32, disposition: u32, flags: u32) -> Handle {
    const GENERIC_ALL: u32 = 0x1000_0000;
    const READ: u32 = 0x8000_0000 | GENERIC_ALL | 1; // GENERIC_READ or FILE_READ_DATA
    const APPEND: u32 = 4;
    const WRITE: u32 = 0x4000_0000 | GENERIC_ALL | 2 | APPEND; // GENERIC_WRITE or FILE_WRITE_DATA
    const FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    if pipes::is_pipe(path) {
        if disposition != 3 { return fail(ERROR_INVALID_PARAMETER, INVALID_HANDLE) }
        return pipes::open(path, access & READ != 0, access & WRITE != 0);
    }
    let Some(path) = unix_path(path) else {
        return fail(ERROR_FILE_NOT_FOUND, INVALID_HANDLE);
    };
    let mut mode = match (access & READ != 0, access & WRITE != 0) {
        (true, true) => sys::O_RDWR,
        (false, true) => sys::O_WRONLY,
        _ => sys::O_RDONLY,
    };
    if access & WRITE == APPEND {
        mode |= sys::O_APPEND;
    }
    let create = match disposition {
        1 => sys::O_CREAT | sys::O_EXCL,  // CREATE_NEW
        2 => sys::O_CREAT | sys::O_TRUNC, // CREATE_ALWAYS
        3 => 0,                           // OPEN_EXISTING
        4 => sys::O_CREAT,                // OPEN_ALWAYS
        5 => sys::O_TRUNC,                // TRUNCATE_EXISTING
        _ => return fail(ERROR_INVALID_PARAMETER, INVALID_HANDLE),
    };
    let file = std::path::PathBuf::from(path.to_string_lossy().into_owned());
    let old = std::fs::metadata(&file).ok();
    if flags & FLAG_BACKUP_SEMANTICS == 0 && old.as_ref().is_some_and(|data| data.is_dir()) {
        return fail(ERROR_ACCESS_DENIED, INVALID_HANDLE);
    }
    match unsafe { sys::open(path.as_ptr(), mode | create | sys::O_CLOEXEC, 0o644) } {
        -1 if old.is_none() && file.parent().is_some_and(|dir| !dir.as_os_str().is_empty() && !dir.exists()) => {
            fail(ERROR_PATH_NOT_FOUND, INVALID_HANDLE)
        }
        -1 => fail_errno(INVALID_HANDLE),
        // CREATE_ALWAYS and OPEN_ALWAYS tell whether the file is new.
        fd => fail(if old.is_some() && matches!(disposition, 2 | 4) { ERROR_ALREADY_EXISTS } else { 0 }, to_handle(fd)),
    }
}
unsafe extern "win64" fn CreateFileA(
    path: *const i8, access: u32, _share: u32, _security: usize, disposition: u32, flags: u32, _template: Handle,
) -> Handle {
    create_file(&str_a(path), access, disposition, flags)
}
unsafe extern "win64" fn CreateFileW(
    path: *const u16, access: u32, _share: u32, _security: usize, disposition: u32, flags: u32, _template: Handle,
) -> Handle {
    create_file(&str_w(path), access, disposition, flags)
}

unsafe extern "win64" fn ReadFile(h: Handle, buf: *mut c_void, n: u32, done: *mut u32, overlapped: *mut Overlapped) -> Bool {
    if let Some(pipe) = sync::other::<pipes::Pipe>(h) {
        return pipes::transfer(pipe, buf.cast(), n, done, overlapped, false);
    }
    if crate::net::socket::get(h).is_ok() {
        return crate::net::winsock::transfer(h, buf.cast(), n, done, overlapped, false);
    }
    if !done.is_null() {
        *done = 0;
    }
    let _blocking = thread::Blocking::enter();
    if !overlapped.is_null() {
        return files::overlapped(h, buf, n, done, overlapped, false);
    }
    let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let got = sys::read(fd, buf, n as usize);
    if got < 0 {
        return fail_errno(0);
    }
    // A file just gives nothing at its end, but a pipe without a writer is an error. The crash handler of Unity
    // reads from its parent until then, and would go on forever after the game has ended.
    if got == 0 && n != 0 && system::GetFileType(h) == system::FILE_TYPE_PIPE {
        return fail(pipes::ERROR_BROKEN_PIPE, 0);
    }
    if !done.is_null() {
        *done = got as u32;
    }
    1
}

/// Writes everything, or returns None with the last error set.
unsafe fn write_all(h: Handle, buf: *const u8, n: usize) -> Option<()> {
    let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, None) };
    let mut sent = 0;
    while sent < n {
        match sys::write(fd, buf.add(sent) as *const c_void, n - sent) {
            r if r <= 0 => return fail_errno(None),
            r => sent += r as usize,
        }
    }
    Some(())
}
unsafe fn report(result: Option<()>, n: u32, done: *mut u32) -> Bool {
    if !done.is_null() {
        *done = if result.is_some() { n } else { 0 };
    }
    result.is_some() as Bool
}
unsafe extern "win64" fn WriteFile(h: Handle, buf: *const u8, n: u32, done: *mut u32, overlapped: *mut Overlapped) -> Bool {
    if let Some(pipe) = sync::other::<pipes::Pipe>(h) {
        return pipes::transfer(pipe, buf.cast_mut(), n, done, overlapped, true);
    }
    if crate::net::socket::get(h).is_ok() {
        return crate::net::winsock::transfer(h, buf as *mut u8, n, done, overlapped, true);
    }
    if !overlapped.is_null() {
        return files::overlapped(h, buf as *mut c_void, n, done, overlapped, true);
    }
    report(write_all(h, buf, n as usize), n, done)
}
unsafe extern "win64" fn WriteConsoleA(h: Handle, buf: *const u8, n: u32, done: *mut u32, _reserved: usize) -> Bool {
    report(write_all(h, buf, n as usize), n, done)
}
unsafe extern "win64" fn WriteConsoleW(h: Handle, buf: *const u16, n: u32, done: *mut u32, _reserved: usize) -> Bool {
    if n == 0 {
        return report(Some(()), 0, done);
    }
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(buf, n as usize));
    report(write_all(h, text.as_ptr(), text.len()), n, done)
}

pub unsafe extern "win64" fn CloseHandle(h: Handle) -> Bool {
    if let Ok(socket) = crate::net::socket::get(h) {
        socket.close();
        pool::file_closed(h);
    }
    if sync::close(h) {
        return 1;
    }
    pool::file_closed(h);
    native_files::folder_closed(h);
    match to_fd(h) {
        // The loader shares these with the program, so they stay open.
        Some(0..=2) => 1,
        Some(fd) if sys::close(fd) == 0 => 1,
        _ => fail(ERROR_INVALID_HANDLE, 0),
    }
}

fn delete_file(path: &str) -> Bool {
    let Some(path) = unix_path(path) else { return fail(ERROR_FILE_NOT_FOUND, 0) };
    match std::fs::remove_file(path.to_string_lossy().as_ref()) {
        Ok(()) => 1,
        Err(_) => fail_errno(0),
    }
}
unsafe extern "win64" fn DeleteFileA(path: *const i8) -> Bool {
    delete_file(&str_a(path))
}
unsafe extern "win64" fn DeleteFileW(path: *const u16) -> Bool {
    delete_file(&str_w(path))
}

// --- Memory ---

unsafe extern "win64" fn GetProcessHeap() -> Handle {
    1
}
unsafe extern "win64" fn HeapAlloc(heap: Handle, flags: u32, n: usize) -> *mut c_void {
    const HEAP_ZERO_MEMORY: u32 = 8;
    if heap::has_own_pages(heap) {
        let new = heap::allocate(heap, n) as *mut c_void;
        if flags & HEAP_ZERO_MEMORY != 0 && !new.is_null() {
            new.write_bytes(0, n);
        }
        return new;
    }
    if flags & HEAP_ZERO_MEMORY != 0 {
        sys::calloc(1, n.max(1))
    } else {
        sys::malloc(n.max(1))
    }
}
unsafe extern "win64" fn HeapFree(heap: Handle, _flags: u32, p: *mut c_void) -> Bool {
    if heap::has_own_pages(heap) && !p.is_null() {
        return if heap::free(heap, p as usize) { 1 } else { fail(ERROR_INVALID_PARAMETER, 0) };
    }
    sys::free(p);
    1
}
unsafe extern "win64" fn RtlAllocateHeap(heap: Handle, flags: u32, n: usize) -> *mut c_void {
    HeapAlloc(heap, flags, n)
}
unsafe extern "win64" fn RtlFreeHeap(heap: Handle, flags: u32, p: *mut c_void) -> Bool {
    HeapFree(heap, flags, p)
}

fn unix_protection(protect: u32) -> Option<i32> {
    use sys::{PROT_EXEC as X, PROT_NONE, PROT_READ as R, PROT_WRITE as W};
    Some(match protect & 0xff {
        0x01 => PROT_NONE,
        0x02 => R,
        0x04 | 0x08 => R | W,
        0x10 | 0x20 => R | X,
        0x40 | 0x80 => R | W | X,
        _ => return None,
    })
}
fn page_span(addr: usize, size: usize) -> (usize, usize) {
    let start = addr & !0xfff;
    (start, ((addr + size + 0xfff) & !0xfff) - start)
}

/// The program does not need the contents any more, but goes on using the memory. So it gets new pages in the same place,
/// since `madvise` does nothing for programs for Intel.
unsafe fn reset(addr: usize, size: usize) -> bool {
    const PAGE: usize = 0x1000;
    // What is only partly inside must stay.
    let (start, end) = ((addr + PAGE - 1) & !(PAGE - 1), (addr + size) & !(PAGE - 1));
    let regions = REGIONS.lock().unwrap();
    if !regions.range(..=addr).next_back().is_some_and(|(b, n)| addr + size <= b + n) {
        return false;
    }
    let mut at = start;
    while at < end {
        // Parts can have different protections, and those without any are not in use.
        let Some(region) = sys::region(at).filter(|r| r.start <= at) else { return false };
        let len = (region.start + region.size).min(end) - at;
        if region.prot != sys::PROT_NONE && !sys::replace_with_new(at, len, region.prot) {
            return false;
        }
        at += len;
    }
    true
}
/// The newer way to say the same as with MEM_RESET.
unsafe extern "win64" fn DiscardVirtualMemory(addr: usize, size: usize) -> u32 {
    if addr & 0xfff != 0 || size & 0xfff != 0 || size == 0 || !reset(addr, size) { ERROR_INVALID_PARAMETER } else { 0 }
}

unsafe extern "win64" fn VirtualAlloc(addr: usize, size: usize, kind: u32, protect: u32) -> usize {
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RESET: u32 = 0x8_0000;
    const MEM_RESET_UNDO: u32 = 0x100_0000;
    const GRANULARITY: usize = 0x1_0000;
    let Some(prot) = unix_protection(protect) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if kind == MEM_RESET {
        return if reset(addr, size) { addr } else { fail(ERROR_INVALID_ADDRESS, 0) };
    }
    // The contents are gone, and this is how Windows says so.
    if kind == MEM_RESET_UNDO {
        return fail(ERROR_INVALID_ADDRESS, 0);
    }
    if size == 0 || size > 1 << 46 || kind & (MEM_COMMIT | MEM_RESERVE) == 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let mut regions = REGIONS.lock().unwrap();

    // Committing part of an earlier reservation.
    if addr != 0 && kind & MEM_RESERVE == 0 {
        let (start, len) = page_span(addr, size);
        let inside = regions.range(..=start).next_back().is_some_and(|(b, n)| start + len <= b + n);
        if !inside {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        return if sys::mprotect(start as *mut c_void, len, prot) == 0 { start } else { fail_errno(0) };
    }
    let prot = if kind & MEM_COMMIT != 0 { prot } else { sys::PROT_NONE };
    // A reservation at a fixed address works only if that is free.
    if addr != 0 {
        let start = addr & !(GRANULARITY - 1);
        let (_, len) = page_span(start, addr - start + size);
        return match sys::map_anon(start, len, prot) {
            Some(base) if base == start => {
                regions.insert(base, len);
                base
            }
            Some(other) => {
                sys::munmap(other as *mut c_void, len);
                fail(ERROR_INVALID_ADDRESS, 0)
            }
            None => fail(ERROR_INVALID_ADDRESS, 0),
        };
    }

    // Windows aligns reservations to 64 KiB: map extra, then trim both ends.
    let (_, len) = page_span(0, size);
    let Some(raw) = sys::map_anon(0, len + GRANULARITY, prot) else { return fail(ERROR_NOT_ENOUGH_MEMORY, 0) };
    let base = (raw + GRANULARITY - 1) & !(GRANULARITY - 1);
    if base > raw {
        sys::munmap(raw as *mut c_void, base - raw);
    }
    sys::munmap((base + len) as *mut c_void, raw + GRANULARITY - base);
    regions.insert(base, len);
    base
}

unsafe extern "win64" fn VirtualFree(addr: usize, size: usize, kind: u32) -> Bool {
    const MEM_DECOMMIT: u32 = 0x4000;
    const MEM_RELEASE: u32 = 0x8000;
    if kind == MEM_DECOMMIT {
        let regions = REGIONS.lock().unwrap();
        let region = regions.range(..=addr).next_back().filter(|(b, n)| addr - **b < **n);
        let Some((base, len)) = region else { return fail(ERROR_INVALID_ADDRESS, 0) };
        let (start, count) = if size == 0 { (*base, *len) } else { page_span(addr, size) };
        if start + count > base + len {
            return fail(ERROR_INVALID_ADDRESS, 0);
        }
        // New pages in the same place: they use no memory, and are zero once they are committed again.
        return if sys::replace_with_empty(start, count) { 1 } else { fail_errno(0) };
    }
    if kind != MEM_RELEASE {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    match REGIONS.lock().unwrap().remove(&addr) {
        Some(len) if sys::munmap(addr as *mut c_void, len) == 0 => 1,
        _ => fail(ERROR_INVALID_PARAMETER, 0),
    }
}

unsafe extern "win64" fn VirtualProtect(addr: usize, size: usize, protect: u32, old: *mut u32) -> Bool {
    let Some(prot) = unix_protection(protect) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if old.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let (start, len) = page_span(addr, size);
    let previous = match sys::region(start) {
        Some(r) if r.start <= start => windows_protection(r.prot),
        _ => return fail(ERROR_INVALID_ADDRESS, 0),
    };
    if sys::mprotect(start as *mut c_void, len, prot) != 0 {
        return fail_errno(0);
    }
    *old = previous;
    1
}

fn windows_protection(prot: i32) -> u32 {
    use sys::{PROT_EXEC as X, PROT_READ as R, PROT_WRITE as W};
    match (prot & R != 0, prot & W != 0, prot & X != 0) {
        (false, false, false) => 0x01,
        (true, false, false) => 0x02,
        (_, true, false) => 0x04,
        (false, false, true) => 0x10,
        (true, false, true) => 0x20,
        (_, true, true) => 0x40,
    }
}

#[repr(C)]
pub struct MemoryBasicInformation {
    base: usize,
    allocation_base: usize,
    allocation_protect: u32,
    partition: narrow::types::OnlyWide<u16>,
    size: usize,
    pub state: u32,
    pub protect: u32,
    pub kind: u32,
}
narrow::shape!(MemoryBasicInformation { base: usize, allocation_base: usize, allocation_protect: u32, partition: narrow::types::OnlyWide<u16>,
    size: usize, state: u32, protect: u32, kind: u32 });
/// The start and the size of the memory from `VirtualAlloc` or a file mapping around an address.
pub fn allocation(address: usize) -> Option<(usize, usize)> {
    if let Some(start) = files::view_containing(address) {
        return Some((start, files::view_len(start)));
    }
    let (start, size) = REGIONS.lock().unwrap().range(..=address).next_back().map(|(b, n)| (*b, *n))?;
    (address < start + size).then_some((start, size))
}
unsafe extern "win64" fn VirtualQuery(addr: usize, out: *mut MemoryBasicInformation, len: usize) -> usize {
    let n = narrow::types::size::<MemoryBasicInformation>();
    if len < n {
        return fail(ERROR_BAD_LENGTH, 0);
    }
    let Some(info) = query_memory(addr) else { return 0 };
    out.write(info);
    n
}
pub unsafe fn query_memory(addr: usize) -> Option<MemoryBasicInformation> {
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_FREE: u32 = 0x1_0000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_PRIVATE: u32 = 0x2_0000;
    const MEM_MAPPED: u32 = 0x4_0000;
    const MEM_IMAGE: u32 = 0x100_0000;
    const PAGE_NOACCESS: u32 = 0x01;
    let base = addr & !0xfff;
    let Some(region) = sys::region(base) else { return fail(ERROR_INVALID_PARAMETER, None) };
    let mut info = MemoryBasicInformation {
        base,
        allocation_base: 0,
        allocation_protect: 0,
        partition: Default::default(),
        size: region.start.wrapping_sub(base),
        state: MEM_FREE,
        protect: PAGE_NOACCESS,
        kind: 0,
    };
    if region.start <= base {
        let protect = windows_protection(region.prot);
        let image = loader::containing(base).map(|l| l.image.base).or_else(|| Module::containing(base));
        let known = REGIONS.lock().unwrap().range(..=base).next_back().map(|(b, n)| (*b, *n));
        let view = files::view_containing(base);
        info.allocation_base = match known {
            Some((b, n)) if base < b + n => b,
            _ => view.or(image).unwrap_or(region.start),
        };
        info.allocation_protect = protect;
        info.size = region.start + region.size - base;
        info.state = MEM_COMMIT;
        info.protect = protect;
        info.kind = match (view, image) {
            (Some(_), _) => MEM_MAPPED,
            (_, Some(_)) => MEM_IMAGE,
            _ => MEM_PRIVATE,
        };
        if region.prot == sys::PROT_NONE {
            (info.state, info.protect) = (MEM_RESERVE, 0);
        }
    }
    Some(info)
}

// --- Modules ---

unsafe extern "win64" fn GetModuleHandleA(name: *const i8) -> Handle {
    loader::find((!name.is_null()).then(|| str_a(name)).as_deref())
}
unsafe extern "win64" fn GetModuleHandleW(name: *const u16) -> Handle {
    loader::find((!name.is_null()).then(|| str_w(name)).as_deref())
}
/// Returns the module that contains an address, or the one with a name.
unsafe fn module_ex(flags: u32, address: usize, name: impl FnOnce() -> String, out: *mut Handle) -> Bool {
    const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 4;
    *out = if flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS != 0 {
        loader::containing(address)
            .map(|l| l.image.base)
            .or_else(|| Module::containing(address))
            .unwrap_or_else(|| fail(ERROR_MOD_NOT_FOUND, 0))
    } else {
        loader::find((address != 0).then(name).as_deref())
    };
    (*out != 0) as Bool
}
unsafe extern "win64" fn GetModuleHandleExA(flags: u32, name: *const i8, out: *mut Handle) -> Bool {
    module_ex(flags, name as usize, || str_a(name), out)
}
unsafe extern "win64" fn GetModuleHandleExW(flags: u32, name: *const u16, out: *mut Handle) -> Bool {
    module_ex(flags, name as usize, || str_w(name), out)
}
unsafe extern "win64" fn LoadLibraryA(name: *const i8) -> Handle {
    loader::load_library(&str_a(name))
}
unsafe extern "win64" fn LoadLibraryW(name: *const u16) -> Handle {
    loader::load_library(&str_w(name))
}
// The flags choose other search paths, or loading only for the resources. Both are ignored.
fn load_library_ex(name: &str, flags: u32) -> Handle {
    const WITH_ALTERED_SEARCH_PATH: u32 = 8;
    const SEARCH_DLL_LOAD_DIR: u32 = 0x100;
    let is_path = name.contains(['\\', '/']);
    if is_path && flags & (WITH_ALTERED_SEARCH_PATH | SEARCH_DLL_LOAD_DIR) != 0 {
        loader::load_library_beside(name)
    } else {
        loader::load_library(name)
    }
}
unsafe extern "win64" fn LoadLibraryExA(name: *const i8, _file: Handle, flags: u32) -> Handle {
    load_library_ex(&str_a(name), flags)
}
unsafe extern "win64" fn LoadLibraryExW(name: *const u16, _file: Handle, flags: u32) -> Handle {
    load_library_ex(&str_w(name), flags)
}
/// DLLs stay loaded.
unsafe extern "win64" fn FreeLibrary(_module: Handle) -> Bool {
    1
}
unsafe extern "win64" fn GetProcAddress(module: Handle, name: *const i8) -> usize {
    // A small "pointer" is an ordinal.
    if (name as usize) < 0x1_0000 {
        return loader::function(module, Symbol::Ordinal(name as u16));
    }
    loader::function(module, Symbol::Name(&str_a(name)))
}
unsafe extern "win64" fn DisableThreadLibraryCalls(module: Handle) -> Bool {
    loader::disable_thread_calls(module) as Bool
}
/// Copies text with a NUL. If it does not fit, it is cut off and the result is `room`.
unsafe fn copy_cut<T: Copy + Default>(text: &[T], out: *mut T, room: u32) -> u32 {
    let room = room as usize;
    let len = text.len().min(room.saturating_sub(1));
    if room > 0 {
        std::ptr::copy_nonoverlapping(text.as_ptr(), out, len);
        *out.add(len) = T::default();
    }
    if len < text.len() { fail(ERROR_INSUFFICIENT_BUFFER, room as u32) } else { len as u32 }
}
pub unsafe extern "win64" fn GetModuleFileNameA(module: Handle, out: *mut u8, room: u32) -> u32 {
    loader::path_of(module).map_or(0, |path| copy_cut(path.as_bytes(), out, room))
}
pub unsafe extern "win64" fn GetModuleFileNameW(module: Handle, out: *mut u16, room: u32) -> u32 {
    let units = |path: String| path.encode_utf16().collect::<Vec<_>>();
    loader::path_of(module).map_or(0, |path| copy_cut(&units(path), out, room))
}

/// Everything has its default value.
unsafe extern "win64" fn GetStartupInfoA(out: *mut child::StartupInfo) {
    *out = child::StartupInfo::empty();
}
unsafe extern "win64" fn GetStartupInfoW(out: *mut child::StartupInfo) {
    GetStartupInfoA(out)
}
/// Multiplies and divides without overflow, rounded to the nearest number.
unsafe extern "win64" fn MulDiv(a: i32, b: i32, c: i32) -> i32 {
    if c == 0 {
        return -1;
    }
    let (product, c) = (i64::from(a) * i64::from(b), i64::from(c));
    let half = if (product < 0) == (c < 0) { c.abs() / 2 } else { -c.abs() / 2 };
    i32::try_from((product + if c < 0 { -half } else { half }) / c).unwrap_or(-1)
}

// --- Time ---

unsafe extern "win64" fn Sleep(ms: u32) {
    if ms == 0 {
        // Programs do this while they wait for another thread, which may need this very processor.
        std::thread::yield_now();
        return;
    }
    let _blocking = thread::Blocking::enter();
    std::thread::sleep(std::time::Duration::from_millis(ms.into()))
}
/// Asynchronous calls for this thread end an alertable sleep.
unsafe extern "win64" fn SleepEx(ms: u32, alertable: Bool) -> u32 {
    if alertable != 0 {
        let is_interrupted = sync::wait_alertable(Vec::new(), false, ms) == sync::WAIT_IO_COMPLETION;
        return if is_interrupted { sync::WAIT_IO_COMPLETION } else { 0 };
    }
    Sleep(ms);
    0
}
unsafe extern "win64" fn GetTickCount() -> u32 {
    GetTickCount64() as u32
}
/// Milliseconds since the start.
pub fn ticks() -> u64 {
    process().start.elapsed().as_millis() as u64
}
unsafe extern "win64" fn GetTickCount64() -> u64 {
    ticks()
}
// These four belong to winmm.dll. The timers of macOS are always precise.
unsafe extern "win64" fn timeGetDevCaps(out: *mut [u32; 2], _size: u32) -> u32 {
    *out = [1, 1_000_000]; // the shortest and the longest period in milliseconds
    0
}
unsafe extern "win64" fn timeGetTime() -> u32 {
    ticks() as u32
}
unsafe extern "win64" fn timeBeginPeriod(_ms: u32) -> u32 {
    0
}
unsafe extern "win64" fn timeEndPeriod(_ms: u32) -> u32 {
    0
}
unsafe extern "win64" fn QueryPerformanceCounter(out: *mut i64) -> Bool {
    *out = performance_counter() as i64;
    1
}
pub fn performance_counter() -> u64 {
    (process().start.elapsed().as_nanos() / 100) as u64
}
unsafe extern "win64" fn QueryPerformanceFrequency(out: *mut i64) -> Bool {
    *out = 10_000_000;
    1
}

/// The start of 1970 in units of 100 ns since 1601.
const UNIX_EPOCH: u64 = 116_444_736_000_000_000;
/// 100 ns units since 1601.
pub fn file_time(time: std::time::SystemTime) -> u64 {
    let since = time.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    UNIX_EPOCH + (since.as_nanos() / 100) as u64
}
pub unsafe extern "win64" fn GetSystemTimeAsFileTime(out: *mut u64) {
    out.write_unaligned(file_time(std::time::SystemTime::now()))
}

// --- Text ---
//
// Every code page is treated as UTF-8, which Windows also allows as the system one.

/// An input string given as a pointer and a length, where -1 means NUL-terminated.
/// Then the terminator is part of the text.
unsafe fn input<'a, T: Copy + Default + PartialEq>(p: *const T, len: i32) -> Option<&'a [T]> {
    let len = match len {
        _ if p.is_null() => return None,
        -1 => (0..).take_while(|&i| *p.add(i) != T::default()).count() + 1,
        n if n > 0 => n as usize,
        _ => return None,
    };
    Some(std::slice::from_raw_parts(p, len))
}
/// With no room, returns the needed size.
unsafe fn output<T: Copy>(text: &[T], out: *mut T, room: i32) -> i32 {
    if room == 0 {
        return text.len() as i32;
    }
    if room < 0 || out.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len().min(room as usize));
    if text.len() > room as usize {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    text.len() as i32
}
unsafe extern "win64" fn MultiByteToWideChar(page: u32, flags: u32, p: *const u8, len: i32, out: *mut u16, room: i32) -> i32 {
    const MB_ERR_INVALID_CHARS: u32 = 8;
    let Some(text) = input(p, len) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    match languages::decode(page, text, flags & MB_ERR_INVALID_CHARS != 0) {
        Some(Ok(units)) => return output(&units, out, room),
        Some(Err(())) => return fail(ERROR_NO_UNICODE_TRANSLATION, 0),
        None => {}
    }
    if flags & MB_ERR_INVALID_CHARS != 0 && std::str::from_utf8(text).is_err() {
        return fail(ERROR_NO_UNICODE_TRANSLATION, 0);
    }
    let units: Vec<u16> = String::from_utf8_lossy(text).encode_utf16().collect();
    output(&units, out, room)
}
unsafe extern "win64" fn WideCharToMultiByte(
    page: u32, flags: u32, p: *const u16, len: i32, out: *mut u8, room: i32, default: *const u8, used_default: *mut Bool,
) -> i32 {
    const WC_ERR_INVALID_CHARS: u32 = 0x80;
    let Some(text) = input(p, len) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if let Some((bytes, is_lossy)) = languages::encode(page, text, if default.is_null() { b'?' } else { *default }) {
        if !used_default.is_null() {
            *used_default = is_lossy as Bool;
        }
        return output(&bytes, out, room);
    }
    if flags & WC_ERR_INVALID_CHARS != 0 && String::from_utf16(text).is_err() {
        return fail(ERROR_NO_UNICODE_TRANSLATION, 0);
    }
    if !used_default.is_null() {
        *used_default = 0;
    }
    output(String::from_utf16_lossy(text).as_bytes(), out, room)
}
pub unsafe extern "win64" fn lstrlenA(p: *const u8) -> i32 {
    input(p, -1).map_or(0, |s| s.len() as i32 - 1)
}
pub unsafe extern "win64" fn lstrlenW(p: *const u16) -> i32 {
    input(p, -1).map_or(0, |s| s.len() as i32 - 1)
}
/// Compares code units. Windows uses the rules of the user's language.
unsafe extern "win64" fn lstrcmpW(a: *const u16, b: *const u16) -> i32 {
    input(a, -1).cmp(&input(b, -1)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("two words"), "\"two words\"");
        assert_eq!(quote(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote(r"a b\"), r#""a b\\""#);
    }

    #[test]
    fn paths() {
        let p = |s| unix_path(s).map(|c| c.into_string().unwrap());
        assert_eq!(p(r"dir\file.txt").as_deref(), Some("dir/file.txt"));
        assert_eq!(p(r"Z:\tmp\x").as_deref(), Some("/tmp/x"));
        assert_eq!(p(r"C:\Windows"), None); // no drive was chosen
    }
}
