//! Paths, searching folders, properties of files, and files mapped into memory.
use super::system::{copy_or_size, wide};
use super::{create_file, fail, fail_errno, file_time, str_a, str_w, to_fd, unix_path, windows_path, Bool};
use super::{ERROR_FILE_NOT_FOUND, ERROR_INVALID_ADDRESS, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, INVALID_HANDLE};
use crate::modules::{api, Handle};
use crate::sync::{self, Kind};
use crate::{loader, sys};
use std::collections::{BTreeMap, HashSet};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs::Metadata;
use std::os::unix::fs::{DirEntryExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_NO_MORE_FILES: u32 = 18;
const ERROR_HANDLE_EOF: u32 = 38;
const ERROR_ALREADY_EXISTS: u32 = 183;
const MAX_PATH: usize = 260;

api! {
    FindFirstFileA FindFirstFileW FindFirstFileExA FindFirstFileExW FindNextFileA FindNextFileW FindClose
    FindFirstFileNameW FindNextFileNameW FindFirstStreamW FindNextStreamW
    GetFileAttributesExA GetFileAttributesExW SetFileAttributesA SetFileAttributesW SetFileTime
    GetFullPathNameA GetFullPathNameW GetLongPathNameA GetShortPathNameA GetLongPathNameW GetShortPathNameW GetTempPathA GetTempPathW GetTempPath2W
    GetSystemDirectoryA GetSystemDirectoryW GetWindowsDirectoryA GetWindowsDirectoryW GetSystemWindowsDirectoryW
    SetCurrentDirectoryA SetCurrentDirectoryW RemoveDirectoryA RemoveDirectoryW
    MoveFileA MoveFileW MoveFileExA MoveFileExW CopyFileA CopyFileW CopyFileExA CopyFileExW ReplaceFileW
    GetDiskFreeSpaceA GetDiskFreeSpaceW GetDiskFreeSpaceExA GetDiskFreeSpaceExW GetDriveTypeA GetDriveTypeW GetLogicalDrives
    GetFinalPathNameByHandleW ReOpenFile GetFileInformationByHandle GetFileInformationByHandleEx SetFileInformationByHandle
    CreateHardLinkA CreateHardLinkW CreateSymbolicLinkW CreateDirectoryExW
    CreateFileMappingA CreateFileMappingW OpenFileMappingA OpenFileMappingW MapViewOfFile MapViewOfFileEx UnmapViewOfFile FlushViewOfFile
}

extern "C" {
    pub fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    fn dup(fd: c_int) -> c_int;
    fn ftruncate(fd: c_int, len: i64) -> c_int;
    fn mkstemp(template: *mut c_char) -> c_int;
    fn msync(p: *mut c_void, len: usize, flags: c_int) -> c_int;
    fn statvfs(path: *const c_char, out: *mut FileSystem) -> c_int;
    fn futimes(fd: c_int, times: *const [[i64; 2]; 2]) -> c_int;
}

pub fn std_path(path: &str) -> Option<PathBuf> {
    let path = unix_path(path).or_else(|| fail(ERROR_PATH_NOT_FOUND, None))?;
    Some(PathBuf::from(path.to_string_lossy().into_owned()))
}
fn done(result: std::io::Result<()>) -> Bool {
    match result {
        Ok(()) => 1,
        Err(_) => fail_errno(0),
    }
}

// --- Overlapped reading and writing. It happens at once, so nothing is ever really pending. ---

/// Two words, the offset in 64 bits, and the handle of an event. The program keeps it in its memory during the
/// whole operation, and there a word is as wide as an address.
#[repr(transparent)]
pub struct Overlapped([u8; 0]);
narrow::same!(Overlapped);
impl Overlapped {
    fn word(o: *const Overlapped, i: usize) -> narrow::List<usize> {
        let word = narrow::types::size::<usize>();
        narrow::List((o as usize + if i < 2 { i * word } else { 2 * word + 8 }) as *mut usize)
    }
    pub unsafe fn status(o: *const Overlapped) -> usize {
        Self::word(o, 0).read()
    }
    /// After this the program may use the memory for something else.
    pub unsafe fn set_status(o: *mut Overlapped, status: usize) {
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        Self::word(o, 0).write(status)
    }
    pub unsafe fn count(o: *const Overlapped) -> usize {
        Self::word(o, 1).read()
    }
    pub unsafe fn set_count(o: *mut Overlapped, count: usize) {
        Self::word(o, 1).write(count)
    }
    unsafe fn offset(o: *const Overlapped) -> u64 {
        ((o as usize + 2 * narrow::types::size::<usize>()) as *const u64).read_unaligned()
    }
    pub unsafe fn event(o: *const Overlapped) -> Handle {
        Self::word(o, 2).read()
    }
}
const STATUS_END_OF_FILE: usize = 0xc000_0011;

/// Reads or writes at the position in `o`, and signals its event.
pub unsafe fn overlapped(h: Handle, buf: *mut c_void, n: u32, done: *mut u32, o: *mut Overlapped, write: bool) -> Bool {
    extern "C" {
        fn pread(fd: c_int, buf: *mut c_void, n: usize, at: i64) -> isize;
        fn pwrite(fd: c_int, buf: *const c_void, n: usize, at: i64) -> isize;
    }
    let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let at = Overlapped::offset(o) as i64;
    let count = if write { pwrite(fd, buf, n as usize, at) } else { pread(fd, buf, n as usize, at) };
    if count < 0 {
        return fail_errno(0);
    }
    let at_end = !write && count == 0 && n > 0;
    Overlapped::set_count(o, count as usize);
    Overlapped::set_status(o, if at_end { STATUS_END_OF_FILE } else { 0 });
    if !done.is_null() {
        *done = count as u32;
    }
    if Overlapped::event(o) != 0 {
        sync::set_event(Overlapped::event(o), true);
    }
    if at_end {
        return fail(ERROR_HANDLE_EOF, 0);
    }
    if super::pool::completed(h, count as u32, o as usize) {
        // The packet tells the rest. DirectStorage takes success to mean that no packet comes, and posts one itself.
        return fail(super::pool::ERROR_IO_PENDING, 0);
    }
    1
}
pub unsafe fn overlapped_result(o: *const Overlapped, done: *mut u32) -> Bool {
    *done = Overlapped::count(o) as u32;
    if Overlapped::status(o) == STATUS_END_OF_FILE { fail(ERROR_HANDLE_EOF, 0) } else { 1 }
}

// --- Properties ---

pub fn attributes_of(data: &Metadata) -> u32 {
    const READONLY: u32 = 1;
    const DIRECTORY: u32 = 0x10;
    const NORMAL: u32 = 0x80;
    match data {
        d if d.is_dir() => DIRECTORY,
        d if d.permissions().readonly() => READONLY,
        _ => NORMAL,
    }
}
/// The attributes, the times of creation, access and change, and the size: high half first.
fn properties(data: &Metadata) -> [u32; 9] {
    let time = |t: std::io::Result<std::time::SystemTime>| t.map_or(0, file_time);
    let [created, used, written] = [data.created(), data.accessed(), data.modified()].map(time);
    let size = if data.is_dir() { 0 } else { data.len() };
    let [c, u, w] = [created, used, written].map(|t| [t as u32, (t >> 32) as u32]);
    [attributes_of(data), c[0], c[1], u[0], u[1], w[0], w[1], (size >> 32) as u32, size as u32]
}
pub unsafe fn get_attributes(path: &str, out: *mut [u32; 9]) -> Bool {
    let Some(path) = std_path(path) else { return 0 };
    let Ok(data) = std::fs::metadata(path) else { return fail_errno(0) };
    out.write_unaligned(properties(&data));
    1
}
unsafe extern "win64" fn GetFileAttributesExA(path: *const i8, _level: u32, out: *mut [u32; 9]) -> Bool {
    get_attributes(&str_a(path), out)
}
unsafe extern "win64" fn GetFileAttributesExW(path: *const u16, _level: u32, out: *mut [u32; 9]) -> Bool {
    get_attributes(&str_w(path), out)
}
/// Only "read-only" exists on macOS too.
fn set_attributes(path: &str, attributes: u32) -> Bool {
    let Some(path) = std_path(path) else { return 0 };
    let Ok(data) = std::fs::metadata(&path) else { return fail_errno(0) };
    let mut permissions = data.permissions();
    let readonly = attributes & 1 != 0;
    if data.is_dir() || permissions.readonly() == readonly {
        return 1;
    }
    use std::os::unix::fs::PermissionsExt;
    let mode = permissions.mode();
    permissions.set_mode(if readonly { mode & !0o222 } else { mode | 0o200 });
    done(std::fs::set_permissions(path, permissions))
}
unsafe extern "win64" fn SetFileAttributesA(path: *const i8, attributes: u32) -> Bool {
    set_attributes(&str_a(path), attributes)
}
unsafe extern "win64" fn SetFileAttributesW(path: *const u16, attributes: u32) -> Bool {
    set_attributes(&str_w(path), attributes)
}
/// The time of creation stays as it is.
unsafe extern "win64" fn SetFileTime(h: Handle, _created: *const u64, used: *const u64, written: *const u64) -> Bool {
    let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some(data) = super::system::metadata(h) else { return 0 };
    let unix = |given: *const u64, old: std::io::Result<std::time::SystemTime>| {
        let time = if given.is_null() { old.map_or(0, file_time) } else { given.read_unaligned() };
        let micros = (time as i64 - super::UNIX_EPOCH as i64) / 10;
        [micros.div_euclid(1_000_000), micros.rem_euclid(1_000_000)]
    };
    let times = [unix(used, data.accessed()), unix(written, data.modified())];
    if futimes(fd, &times) == 0 { 1 } else { fail_errno(0) }
}
#[repr(C)]
pub struct FileInformation {
    attributes_and_times: [u32; 7],
    volume: u32,
    size: [u32; 2],
    links: u32,
    index: [u32; 2],
}
narrow::same!(FileInformation);
pub unsafe extern "win64" fn GetFileInformationByHandle(h: Handle, out: *mut FileInformation) -> Bool {
    let Some(data) = super::system::metadata(h) else { return 0 };
    let p = properties(&data);
    out.write(FileInformation {
        attributes_and_times: p[..7].try_into().unwrap(),
        volume: data.dev() as u32,
        size: [p[7], p[8]],
        links: data.nlink() as u32,
        index: [(data.ino() >> 32) as u32, data.ino() as u32],
    });
    1
}

// --- Searching a folder ---

/// `*` is any text and `?` any character. Case does not matter.
fn matches(pattern: &[char], name: &[char]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some('*'), _) => matches(&pattern[1..], name) || !name.is_empty() && matches(pattern, &name[1..]),
        (Some('?'), Some(_)) => matches(&pattern[1..], &name[1..]),
        (Some(a), Some(b)) if a.to_lowercase().eq(b.to_lowercase()) => matches(&pattern[1..], &name[1..]),
        _ => false,
    }
}
pub struct Found {
    pub name: String,
    pub properties: [u32; 9],
    pub id: u64,
}
/// What is left to report, last one first.
pub type Search = Vec<Found>;

pub fn search(path: &str) -> Option<Search> {
    let path = path.replace('\\', "/");
    let (dir, pattern) = path.rsplit_once('/').map_or((".", &path[..]), |(d, p)| (if d.is_empty() { "/" } else { d }, p));
    let dir = std_path(&if dir.ends_with(':') { format!("{dir}/") } else { dir.to_owned() })?;
    let found = |name: &str, path: &Path| {
        let data = std::fs::metadata(path).ok()?;
        let id = data.ino();
        Some(Found { name: name.to_owned(), properties: properties(&data), id })
    };
    let mut all = Vec::new();
    if pattern.contains(['*', '?']) {
        let pattern: Vec<char> = if pattern == "*.*" { vec!['*'] } else { pattern.chars().collect() };
        let fits = |name: &str| matches(&pattern, &name.chars().collect::<Vec<_>>());
        let Ok(entries) = std::fs::read_dir(&dir) else { return fail(ERROR_PATH_NOT_FOUND, None) };
        for name in [".", ".."] {
            all.extend(fits(name).then(|| found(name, &dir.join(name))).flatten());
        }
        let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        // On disks of Windows, macOS keeps its own data about "name" in "._name". Nobody expects such files.
        let all_names: HashSet<String> = names.iter().cloned().collect();
        names.retain(|n| n.strip_prefix("._").is_none_or(|n| !all_names.contains(n)));
        names.sort_by_cached_key(|n| n.to_lowercase());
        all.extend(names.iter().filter(|n| fits(n)).filter_map(|n| found(n, &dir.join(n))));
    } else {
        all.extend(found(pattern, &dir.join(pattern)));
    }
    all.reverse();
    if all.is_empty() { fail(ERROR_FILE_NOT_FOUND, None) } else { Some(all) }
}
/// Writes WIN32_FIND_DATA, for both kinds of text.
unsafe fn write_found<T: Copy + Default>(found: &Found, name: &[T], out: *mut u8) {
    const HEADER: usize = 44;
    const SHORT_NAME: usize = 14;
    std::ptr::write_bytes(out, 0, HEADER + (MAX_PATH + SHORT_NAME) * size_of::<T>());
    (out as *mut [u32; 9]).write_unaligned(found.properties);
    std::ptr::copy_nonoverlapping(name.as_ptr(), out.add(HEADER) as *mut T, name.len().min(MAX_PATH - 1));
}
unsafe fn write_found_w(found: &Found, out: *mut u8) {
    write_found(found, &wide(&found.name), out)
}
unsafe fn write_found_a(found: &Found, out: *mut u8) {
    write_found(found, found.name.as_bytes(), out)
}
// All three searches end with FindClose. A stale handle or a call to the wrong
// FindNext function must never be interpreted as a pointer to a different list.
enum Listing {
    Files(Search),
    Links(Vec<String>),
    Streams,
}
fn listing(list: Listing) -> Handle {
    sync::create(None, Kind::Other(Arc::new(Mutex::new(list))))
}
unsafe fn find_first(path: &str, out: *mut u8, write: unsafe fn(&Found, *mut u8)) -> Handle {
    let Some(mut search) = search(path) else { return INVALID_HANDLE };
    write(&search.pop().expect("a search is never empty"), out);
    listing(Listing::Files(search))
}
unsafe fn find_next(h: Handle, out: *mut u8, write: unsafe fn(&Found, *mut u8)) -> Bool {
    let Some(list) = sync::other::<Mutex<Listing>>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let mut list = list.lock().unwrap();
    let Listing::Files(files) = &mut *list else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some(found) = files.pop() else { return fail(ERROR_NO_MORE_FILES, 0) };
    write(&found, out);
    1
}
unsafe extern "win64" fn FindFirstFileA(path: *const i8, out: *mut u8) -> Handle {
    find_first(&str_a(path), out, write_found_a)
}
pub unsafe extern "win64" fn FindFirstFileW(path: *const u16, out: *mut u8) -> Handle {
    find_first(&str_w(path), out, write_found_w)
}
unsafe extern "win64" fn FindFirstFileExA(
    path: *const i8, _level: u32, out: *mut u8, _operation: u32, _filter: usize, _flags: u32,
) -> Handle {
    find_first(&str_a(path), out, write_found_a)
}
unsafe extern "win64" fn FindFirstFileExW(
    path: *const u16, _level: u32, out: *mut u8, _operation: u32, _filter: usize, _flags: u32,
) -> Handle {
    find_first(&str_w(path), out, write_found_w)
}
unsafe extern "win64" fn FindNextFileA(h: Handle, out: *mut u8) -> Bool {
    find_next(h, out, write_found_a)
}
pub unsafe extern "win64" fn FindNextFileW(h: Handle, out: *mut u8) -> Bool {
    find_next(h, out, write_found_w)
}
pub unsafe extern "win64" fn FindClose(h: Handle) -> Bool {
    if sync::other::<Mutex<Listing>>(h).is_none() || !sync::close(h) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    1
}

// macOS has no directory of all names for an inode. Remember the folders where
// the program made links so we need not walk the whole host disk for a search.
type FileId = (u64, u64);
static LINK_FOLDERS: Mutex<BTreeMap<FileId, HashSet<PathBuf>>> = Mutex::new(BTreeMap::new());

fn link_names(path: &Path, data: &Metadata) -> Vec<String> {
    let id = (data.dev(), data.ino());
    let mut names = Vec::new();
    if data.nlink() > 1 {
        let mut folders = LINK_FOLDERS.lock().unwrap().get(&id).cloned().unwrap_or_default();
        if let Some(parent) = path.parent() {
            folders.insert(parent.to_owned());
        }
        for folder in folders {
            let Ok(entries) = std::fs::read_dir(folder) else { continue };
            for entry in entries.flatten().filter(|e| e.ino() == data.ino()) {
                // A name may have been removed or replaced since the link was made.
                if entry.metadata().is_ok_and(|m| (m.dev(), m.ino()) == id) {
                    names.push(windows_path(&entry.path()));
                }
            }
        }
    }
    let first = windows_path(path);
    names.retain(|n| n[..2] == first[..2] && n != &first);
    names.sort();
    names.dedup();
    names.push(first);
    names
}

unsafe fn next_link(names: &mut Vec<String>, room: *mut u32, out: *mut u16) -> Bool {
    const ERROR_MORE_DATA: u32 = 234;
    let Some(name) = names.last() else { return fail(ERROR_HANDLE_EOF, 0) };
    // Link names start at the volume root. A short buffer must not consume the name.
    let text = wide(&name[2..]);
    if *room as usize <= text.len() {
        *room = text.len() as u32 + 1;
        return fail(ERROR_MORE_DATA, 0);
    }
    copy_or_size(&text, out, *room);
    names.pop();
    1
}
unsafe extern "win64" fn FindFirstFileNameW(path: *const u16, flags: u32, room: *mut u32, out: *mut u16) -> Handle {
    if path.is_null() || flags != 0 || room.is_null() || (out.is_null() && *room != 0) {
        return fail(ERROR_INVALID_PARAMETER, INVALID_HANDLE);
    }
    let Some(path) = std_path(&str_w(path)) else { return INVALID_HANDLE };
    let Ok(path) = path.canonicalize() else { return fail_errno(INVALID_HANDLE) };
    let Ok(data) = path.metadata() else { return fail_errno(INVALID_HANDLE) };
    if !data.is_file() { return fail(ERROR_INVALID_PARAMETER, INVALID_HANDLE) }
    let mut names = link_names(&path, &data);
    if next_link(&mut names, room, out) == 0 { return INVALID_HANDLE }
    listing(Listing::Links(names))
}
unsafe extern "win64" fn FindNextFileNameW(h: Handle, room: *mut u32, out: *mut u16) -> Bool {
    let Some(list) = sync::other::<Mutex<Listing>>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let mut list = list.lock().unwrap();
    let Listing::Links(names) = &mut *list else { return fail(ERROR_INVALID_HANDLE, 0) };
    if room.is_null() || (out.is_null() && *room != 0) { return fail(ERROR_INVALID_PARAMETER, 0) }
    next_link(names, room, out)
}

// Files have one unnamed data stream. macOS extended attributes are not Windows streams.
#[repr(C)]
struct StreamData {
    size: i64,
    name: [u16; MAX_PATH + 36],
}
narrow::same!(StreamData);
unsafe extern "win64" fn FindFirstStreamW(path: *const u16, level: u32, out: *mut StreamData, flags: u32) -> Handle {
    if path.is_null() || level != 0 || out.is_null() || flags != 0 {
        return fail(ERROR_INVALID_PARAMETER, INVALID_HANDLE);
    }
    let Some(path) = std_path(&str_w(path)) else { return INVALID_HANDLE };
    let Ok(data) = path.metadata() else { return fail_errno(INVALID_HANDLE) };
    if !data.is_file() { return fail(ERROR_HANDLE_EOF, INVALID_HANDLE) }
    let mut stream = StreamData { size: data.len() as i64, name: [0; MAX_PATH + 36] };
    stream.name[..7].copy_from_slice(&wide("::$DATA"));
    out.write_unaligned(stream);
    listing(Listing::Streams)
}
unsafe extern "win64" fn FindNextStreamW(h: Handle, _out: *mut StreamData) -> Bool {
    let Some(list) = sync::other::<Mutex<Listing>>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    if !matches!(*list.lock().unwrap(), Listing::Streams) { return fail(ERROR_INVALID_HANDLE, 0) }
    fail(ERROR_HANDLE_EOF, 0)
}

// --- Paths ---

/// Makes a path absolute, and removes "." and "..". The file does not have to exist.
pub fn full_path(path: &str) -> String {
    let path = path.replace('/', "\\");
    let (drive, rest) = match path.as_bytes() {
        [b'\\', b'\\', ..] => return path,
        [d, b':', ..] => (format!("{}:", *d as char), path[2..].to_owned()),
        [b'\\', ..] => ("Z:".to_owned(), path),
        _ => ("Z:".to_owned(), format!("{}\\{path}", &super::system::current_directory()[2..])),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    let end = if rest.ends_with('\\') && !parts.is_empty() { "\\" } else { "" };
    format!("{drive}\\{}{end}", parts.join("\\"))
}
/// `name` gets the address of the last part of the path, if there is one.
unsafe fn write_full_path<T: Copy + Default + PartialEq + From<u8>>(
    full: &[T], room: u32, out: *mut T, name: *mut *mut T,
) -> u32 {
    let len = copy_or_size(full, out, room);
    if !name.is_null() {
        let start = full.iter().rposition(|c| *c == T::from(b'\\')).map_or(0, |i| i + 1);
        let fits = len < room && start < full.len();
        *name = if fits { out.add(start) } else { std::ptr::null_mut() };
    }
    len
}
unsafe extern "win64" fn GetFullPathNameA(path: *const i8, room: u32, out: *mut u8, name: *mut *mut u8) -> u32 {
    write_full_path(full_path(&str_a(path)).as_bytes(), room, out, name)
}
unsafe extern "win64" fn GetFullPathNameW(path: *const u16, room: u32, out: *mut u16, name: *mut *mut u16) -> u32 {
    write_full_path(&wide(&full_path(&str_w(path))), room, out, name)
}
unsafe extern "win64" fn GetLongPathNameA(path: *const i8, out: *mut u8, room: u32) -> u32 {
    let path = str_a(path);
    let Some(unix) = std_path(&path) else { return 0 };
    if std::fs::metadata(unix).is_err() { fail_errno(0) } else { copy_or_size(path.as_bytes(), out, room) }
}
unsafe extern "win64" fn GetShortPathNameA(path: *const i8, out: *mut u8, room: u32) -> u32 {
    GetLongPathNameA(path, out, room)
}
/// There are no short names, so this only checks that the file exists.
unsafe extern "win64" fn GetLongPathNameW(path: *const u16, out: *mut u16, room: u32) -> u32 {
    let path = str_w(path);
    let Some(unix) = std_path(&path) else { return 0 };
    if std::fs::metadata(unix).is_err() { fail_errno(0) } else { copy_or_size(&wide(&path), out, room) }
}
unsafe extern "win64" fn GetShortPathNameW(path: *const u16, out: *mut u16, room: u32) -> u32 {
    GetLongPathNameW(path, out, room)
}
pub fn temporary_folder() -> String {
    let path = windows_path(&std::env::temp_dir());
    if path.ends_with('\\') { path } else { path + "\\" }
}
unsafe extern "win64" fn GetTempPathA(room: u32, out: *mut u8) -> u32 {
    copy_or_size(temporary_folder().as_bytes(), out, room)
}
unsafe extern "win64" fn GetTempPathW(room: u32, out: *mut u16) -> u32 {
    copy_or_size(&wide(&temporary_folder()), out, room)
}
unsafe extern "win64" fn GetTempPath2W(room: u32, out: *mut u16) -> u32 {
    GetTempPathW(room, out)
}
unsafe extern "win64" fn GetSystemDirectoryA(out: *mut u8, room: u32) -> u32 {
    copy_or_size(b"C:\\Windows\\System32", out, room)
}
unsafe extern "win64" fn GetSystemDirectoryW(out: *mut u16, room: u32) -> u32 {
    copy_or_size(&wide("C:\\Windows\\System32"), out, room)
}
unsafe extern "win64" fn GetWindowsDirectoryA(out: *mut u8, room: u32) -> u32 {
    copy_or_size(b"C:\\Windows", out, room)
}
unsafe extern "win64" fn GetWindowsDirectoryW(out: *mut u16, room: u32) -> u32 {
    copy_or_size(&wide("C:\\Windows"), out, room)
}
unsafe extern "win64" fn GetSystemWindowsDirectoryW(out: *mut u16, room: u32) -> u32 {
    GetWindowsDirectoryW(out, room)
}

// --- Changing folders and files ---

fn change_directory(path: &str) -> Bool {
    std_path(path).map_or(0, |path| done(std::env::set_current_dir(path)))
}
unsafe extern "win64" fn SetCurrentDirectoryA(path: *const i8) -> Bool {
    change_directory(&str_a(path))
}
unsafe extern "win64" fn SetCurrentDirectoryW(path: *const u16) -> Bool {
    change_directory(&str_w(path))
}
unsafe extern "win64" fn RemoveDirectoryA(path: *const i8) -> Bool {
    std_path(&str_a(path)).map_or(0, |path| done(std::fs::remove_dir(path)))
}
unsafe extern "win64" fn RemoveDirectoryW(path: *const u16) -> Bool {
    std_path(&str_w(path)).map_or(0, |path| done(std::fs::remove_dir(path)))
}
fn move_file(from: &str, to: &str, flags: u32) -> Bool {
    const REPLACE_EXISTING: u32 = 1;
    let (Some(from), Some(to)) = (std_path(from), std_path(to)) else { return 0 };
    // Changing only the case of a name is not a conflict.
    let same = || std::fs::canonicalize(&from).ok() == std::fs::canonicalize(&to).ok();
    if flags & REPLACE_EXISTING == 0 && to.exists() && !same() {
        return fail(ERROR_ALREADY_EXISTS, 0);
    }
    done(std::fs::rename(from, to))
}
unsafe extern "win64" fn MoveFileA(from: *const i8, to: *const i8) -> Bool {
    move_file(&str_a(from), &str_a(to), 0)
}
unsafe extern "win64" fn MoveFileW(from: *const u16, to: *const u16) -> Bool {
    move_file(&str_w(from), &str_w(to), 0)
}
unsafe extern "win64" fn MoveFileExA(from: *const i8, to: *const i8, flags: u32) -> Bool {
    move_file(&str_a(from), &str_a(to), flags)
}
unsafe extern "win64" fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> Bool {
    move_file(&str_w(from), &str_w(to), flags)
}
unsafe extern "win64" fn ReplaceFileW(
    to: *const u16, from: *const u16, backup: *const u16, _flags: u32, _exclude: usize, _reserved: usize,
) -> Bool {
    if !backup.is_null() && move_file(&str_w(to), &str_w(backup), 1) == 0 {
        return 0;
    }
    move_file(&str_w(from), &str_w(to), 1)
}
fn copy_file(from: &str, to: &str, keep: Bool) -> Bool {
    unsafe { copy_file_ex(from, to, None, 0, std::ptr::null(), (keep != 0) as u32) }
}
unsafe extern "win64" fn CopyFileA(from: *const i8, to: *const i8, keep: Bool) -> Bool {
    copy_file(&str_a(from), &str_a(to), keep)
}
unsafe extern "win64" fn CopyFileW(from: *const u16, to: *const u16, keep: Bool) -> Bool {
    copy_file(&str_w(from), &str_w(to), keep)
}
pub type CopyProgress = unsafe extern "win64" fn(i64, i64, i64, i64, u32, u32, Handle, Handle, usize) -> u32;
unsafe fn copy_file_ex(
    from: &str, to: &str, progress: Option<CopyProgress>, data: usize, cancel: *const Bool, flags: u32,
) -> Bool {
    const COPY_FILE_FAIL_IF_EXISTS: u32 = 1;
    const ERROR_REQUEST_ABORTED: u32 = 1235;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    let cancelled = || !cancel.is_null() && cancel.read_volatile() != 0;
    if cancelled() {
        return fail(ERROR_REQUEST_ABORTED, 0);
    }
    let (Some(from), Some(to)) = (std_path(from), std_path(to)) else { return 0 };
    let Ok(mut source) = std::fs::File::open(from) else { return fail_errno(0) };
    let Ok(info) = source.metadata() else { return fail_errno(0) };
    if !info.is_file() { return fail(super::ERROR_ACCESS_DENIED, 0) }
    let target = std::fs::OpenOptions::new().write(true).create(true)
        .create_new(flags & COPY_FILE_FAIL_IF_EXISTS != 0).open(&to);
    let Ok(mut target) = target else { return fail_errno(0) };
    // Compare the open files before truncating. Two different paths can name the same inode.
    let Ok(dest) = target.metadata() else { return fail_errno(0) };
    if (info.dev(), info.ino()) == (dest.dev(), dest.ino()) {
        return fail(super::ERROR_ACCESS_DENIED, 0);
    }
    if target.set_len(0).is_err() { return fail_errno(0) }
    let mut progress = progress;
    let mut copied = 0;
    let size = info.len() as i64;
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let action = progress.map_or(0, |f| {
            f(size, copied, size, copied, 1, (copied == 0) as u32,
                super::to_handle(source.as_raw_fd()), super::to_handle(target.as_raw_fd()), data)
        });
        if action == 1 || cancelled() {
            // PROGRESS_CANCEL deletes the partial copy. PROGRESS_STOP keeps it.
            // The callback may have moved the file and created a new one at the same path.
            if std::fs::symlink_metadata(&to).is_ok_and(|m| (m.dev(), m.ino()) == (dest.dev(), dest.ino())) {
                let _ = std::fs::remove_file(&to);
            }
            return fail(ERROR_REQUEST_ABORTED, 0);
        }
        if action == 2 { return fail(ERROR_REQUEST_ABORTED, 0) }
        if action == 3 { progress = None }
        let Ok(n) = source.read(&mut buffer) else { return fail_errno(0) };
        if n == 0 { break }
        if target.write_all(&buffer[..n]).is_err() { return fail_errno(0) }
        copied += n as i64;
    }
    done(target.set_permissions(info.permissions()))
}
unsafe extern "win64" fn CopyFileExA(
    from: *const i8, to: *const i8, progress: Option<CopyProgress>, data: usize, cancel: *const Bool, flags: u32,
) -> Bool {
    copy_file_ex(&str_a(from), &str_a(to), progress, data, cancel, flags)
}
pub unsafe extern "win64" fn CopyFileExW(
    from: *const u16, to: *const u16, progress: Option<CopyProgress>, data: usize, cancel: *const Bool, flags: u32,
) -> Bool {
    copy_file_ex(&str_w(from), &str_w(to), progress, data, cancel, flags)
}

// --- Drives ---

#[repr(C)]
#[derive(Default)]
struct FileSystem {
    block: u64,
    unit: u64,
    blocks: u32,
    free: u32,
    available: u32,
    others: [u32; 3],
    id: u64,
    flags: u64,
    name_max: u64,
}
pub unsafe fn free_space(path: &str, available: *mut u64, all: *mut u64, free: *mut u64) -> Bool {
    let Some(path) = unix_path(path) else { return fail(ERROR_PATH_NOT_FOUND, 0) };
    let mut data = FileSystem::default();
    if statvfs(path.as_ptr(), &mut data) != 0 {
        return fail_errno(0);
    }
    for (out, blocks) in [(available, data.available), (all, data.blocks), (free, data.free)] {
        if !out.is_null() {
            out.write_unaligned(u64::from(blocks) * data.unit);
        }
    }
    1
}
unsafe extern "win64" fn GetDiskFreeSpaceExA(path: *const i8, available: *mut u64, all: *mut u64, free: *mut u64) -> Bool {
    let path = if path.is_null() { ".".into() } else { str_a(path) };
    free_space(&path, available, all, free)
}
unsafe extern "win64" fn GetDiskFreeSpaceExW(path: *const u16, available: *mut u64, all: *mut u64, free: *mut u64) -> Bool {
    let path = if path.is_null() { ".".into() } else { str_w(path) };
    free_space(&path, available, all, free)
}
/// The same in units of 32 KB, which are 64 sectors. Their number has to fit.
unsafe fn free_units(path: &str, sectors: *mut u32, sector: *mut u32, free: *mut u32, all: *mut u32) -> Bool {
    const UNIT: u64 = 0x8000;
    let (mut available, mut total) = (0, 0);
    if free_space(path, &mut available, &mut total, std::ptr::null_mut()) == 0 {
        return 0;
    }
    let units = |bytes: u64| (bytes / UNIT).min(u32::MAX.into()) as u32;
    for (out, value) in [(sectors, 64), (sector, 512), (free, units(available)), (all, units(total))] {
        if !out.is_null() {
            *out = value;
        }
    }
    1
}
unsafe extern "win64" fn GetDiskFreeSpaceA(path: *const i8, sectors: *mut u32, sector: *mut u32, free: *mut u32, all: *mut u32) -> Bool {
    let path = if path.is_null() { ".".into() } else { str_a(path) };
    free_units(&path, sectors, sector, free, all)
}
unsafe extern "win64" fn GetDiskFreeSpaceW(path: *const u16, sectors: *mut u32, sector: *mut u32, free: *mut u32, all: *mut u32) -> Bool {
    let path = if path.is_null() { ".".into() } else { str_w(path) };
    free_units(&path, sectors, sector, free, all)
}
const DRIVE_NO_ROOT_DIR: u32 = 1;
const DRIVE_FIXED: u32 = 3;
unsafe extern "win64" fn GetDriveTypeA(path: *const i8) -> u32 {
    if path.is_null() || unix_path(&str_a(path)).is_some() { DRIVE_FIXED } else { DRIVE_NO_ROOT_DIR }
}
unsafe extern "win64" fn GetDriveTypeW(path: *const u16) -> u32 {
    if path.is_null() || unix_path(&str_w(path)).is_some() { DRIVE_FIXED } else { DRIVE_NO_ROOT_DIR }
}
/// Drives C and Z.
unsafe extern "win64" fn GetLogicalDrives() -> u32 {
    1 << 2 | 1 << 25
}

// --- Open files ---

pub fn path_of(h: Handle) -> Option<PathBuf> {
    const F_GETPATH: c_int = 50;
    let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, None) };
    let mut buf = [0 as c_char; 1024];
    if unsafe { fcntl(fd, F_GETPATH, buf.as_mut_ptr()) } < 0 {
        return fail_errno(None);
    }
    Some(PathBuf::from(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned()))
}
unsafe extern "win64" fn GetFinalPathNameByHandleW(h: Handle, out: *mut u16, room: u32, _flags: u32) -> u32 {
    let Some(path) = path_of(h) else { return 0 };
    copy_or_size(&wide(&format!("\\\\?\\{}", windows_path(&path))), out, room)
}
unsafe extern "win64" fn ReOpenFile(h: Handle, access: u32, _share: u32, flags: u32) -> Handle {
    const OPEN_EXISTING: u32 = 3;
    let Some(path) = path_of(h) else { return INVALID_HANDLE };
    create_file(&windows_path(&path), access, OPEN_EXISTING, flags)
}

const FILE_BASIC_INFO: u32 = 0;

pub unsafe extern "win64" fn GetFileInformationByHandleEx(h: Handle, class: u32, out: *mut u8, room: u32) -> Bool {
    const STANDARD: u32 = 1;
    const NAME: u32 = 2;
    const ATTRIBUTE_TAG: u32 = 9;
    const STORAGE: u32 = 16;
    const ALIGNMENT: u32 = 17;
    const ID: u32 = 18;
    const SECTOR: u32 = 4096;
    if let Some(ok) = super::native_files::list_by_handle(h, class, out, room) {
        return ok;
    }
    let Some(data) = super::system::metadata(h) else { return 0 };
    let p = properties(&data);
    let words = |list: &[u32]| list.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let info = match class {
        // Creation, access, writing and any other change.
        FILE_BASIC_INFO => words(&[p[1], p[2], p[3], p[4], p[5], p[6], p[5], p[6], p[0], 0]),
        STANDARD => {
            let used = data.blocks() * 512;
            let is_folder = (data.is_dir() as u32) << 8;
            words(&[used as u32, (used >> 32) as u32, p[8], p[7], data.nlink() as u32, is_folder])
        }
        NAME => {
            let Some(path) = path_of(h) else { return 0 };
            let path = windows_path(&path);
            let units: Vec<u8> = path[2..].encode_utf16().flat_map(u16::to_le_bytes).collect();
            [words(&[units.len() as u32]), units].concat()
        }
        ATTRIBUTE_TAG => words(&[p[0], 0]),
        STORAGE => words(&[SECTOR, SECTOR, SECTOR, SECTOR, 3, 0, 0]), // the sectors are aligned
        ALIGNMENT => words(&[0]),
        ID => words(&[data.dev() as u32, 0, data.ino() as u32, (data.ino() >> 32) as u32, 0, 0]),
        _ => {
            gunnlod::once(format!("GetFileInformationByHandleEx: class {class} is missing"));
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
    };
    if (room as usize) < info.len() {
        const ERROR_MORE_DATA: u32 = 234;
        return fail(if class == NAME { ERROR_MORE_DATA } else { super::ERROR_BAD_LENGTH }, 0);
    }
    std::ptr::copy_nonoverlapping(info.as_ptr(), out, info.len());
    1
}
pub unsafe extern "win64" fn SetFileInformationByHandle(h: Handle, class: u32, data: *const u8, _len: u32) -> Bool {
    const RENAME: u32 = 3;
    const DISPOSITION: u32 = 4;
    const ALLOCATION: u32 = 5;
    const END_OF_FILE: u32 = 6;
    const IO_PRIORITY_HINT: u32 = 12;
    const DISPOSITION_EX: u32 = 21;
    const RENAME_EX: u32 = 22;
    let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    match class {
        FILE_BASIC_INFO => {
            // A time of 0 stays as it is.
            let time = |i: usize| (data as *const u64).add(i);
            let given = |p: *const u64| if p.read_unaligned() == 0 { std::ptr::null() } else { p };
            SetFileTime(h, std::ptr::null(), given(time(1)), given(time(2)))
        }
        RENAME | RENAME_EX => {
            let len = (data.add(16) as *const u32).read_unaligned() as usize / 2;
            let units: Vec<u16> = (0..len).map(|i| (data.add(20) as *const u16).add(i).read_unaligned()).collect();
            let Some(from) = path_of(h) else { return 0 };
            move_file(&windows_path(&from), &String::from_utf16_lossy(&units), (*data & 1).into())
        }
        // The file stays usable for those who have it open.
        DISPOSITION | DISPOSITION_EX if *data & 1 != 0 => {
            let Some(path) = path_of(h) else { return 0 };
            done(if path.is_dir() { std::fs::remove_dir(path) } else { std::fs::remove_file(path) })
        }
        DISPOSITION | DISPOSITION_EX | ALLOCATION | IO_PRIORITY_HINT => 1,
        END_OF_FILE => {
            if ftruncate(fd, (data as *const i64).read_unaligned()) == 0 { 1 } else { fail_errno(0) }
        }
        _ => fail(ERROR_INVALID_PARAMETER, 0),
    }
}
fn create_hard_link(new: &str, existing: &str) -> Bool {
    let (Some(new), Some(existing)) = (std_path(new), std_path(existing)) else { return 0 };
    if std::fs::hard_link(&existing, &new).is_err() { return fail_errno(0) }
    if let Ok(data) = new.symlink_metadata() {
        let folders = [existing, new].map(|p| {
            let dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
            dir.canonicalize().ok()
        });
        let mut known = LINK_FOLDERS.lock().unwrap();
        known.entry((data.dev(), data.ino())).or_default().extend(folders.into_iter().flatten());
    }
    1
}
unsafe extern "win64" fn CreateHardLinkA(new: *const i8, existing: *const i8, _security: usize) -> Bool {
    create_hard_link(&str_a(new), &str_a(existing))
}
unsafe extern "win64" fn CreateHardLinkW(new: *const u16, existing: *const u16, _security: usize) -> Bool {
    create_hard_link(&str_w(new), &str_w(existing))
}
/// Windows only allows this to administrators.
unsafe extern "win64" fn CreateSymbolicLinkW(_new: *const u16, _target: *const u16, _flags: u32) -> u8 {
    const ERROR_PRIVILEGE_NOT_HELD: u32 = 1314;
    fail(ERROR_PRIVILEGE_NOT_HELD, 0)
}
unsafe extern "win64" fn CreateDirectoryExW(_template: *const u16, path: *const u16, security: usize) -> Bool {
    super::system::CreateDirectoryW(path, security)
}

// --- Files in memory ---

pub struct Section {
    fd: c_int,
    pages: Option<usize>,
    size: usize,
    writable: bool,
    /// The handle does not give the right to write, whatever the memory itself allows.
    is_for_reading: bool,
}
impl Section {
    pub fn size(&self) -> usize {
        self.size
    }
    pub fn is_for_reading(&self) -> bool {
        self.is_for_reading
    }
    /// The same memory without the right to write. None for memory that is not in a file, which has only one owner.
    pub fn for_reading(&self) -> Option<Section> {
        if self.pages.is_some() {
            return None;
        }
        let fd = unsafe { dup(self.fd) };
        (fd >= 0).then(|| Section { fd, pages: None, size: self.size, writable: self.writable, is_for_reading: true })
    }
}
impl Drop for Section {
    fn drop(&mut self) {
        if let Some(base) = self.pages {
            unsafe { sys::munmap(base as *mut c_void, self.size) };
        } else {
            unsafe { sys::close(self.fd) };
        }
    }
}
/// The mapped views: start and length.
pub static VIEWS: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());
/// The first use of a lock allocates memory, which a signal handler must not do.
pub fn prepare_views() {
    drop(VIEWS.lock());
}
/// The start of the view that contains an address.
pub fn view_containing(at: usize) -> Option<usize> {
    VIEWS.lock().unwrap().range(..=at).next_back().filter(|(base, len)| at - **base < **len).map(|(base, _)| *base)
}

/// A file without a name, for memory that is not from a file.
fn unnamed_file() -> Option<c_int> {
    let path = std::env::temp_dir().join("suttung-XXXXXX");
    let path = CString::new(path.to_string_lossy().into_owned()).ok()?.into_raw();
    unsafe {
        let fd = mkstemp(path);
        let path = CString::from_raw(path);
        if fd < 0 {
            return fail_errno(None);
        }
        let _ = std::fs::remove_file(path.to_string_lossy().as_ref());
        Some(fd)
    }
}
pub fn create_mapping(file: Handle, protect: u32, size: usize, name: Option<String>) -> Handle {
    const ERROR_FILE_INVALID: u32 = 1006;
    let writable = matches!(protect & 0xff, 0x04 | 0x40); // PAGE_READWRITE and PAGE_EXECUTE_READWRITE
    let (fd, old) = if file == INVALID_HANDLE {
        if size == 0 {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        // macOS rejects shared executable mappings of temporary files. CoreCLR uses this
        // kind of section for code, so give its views a common anonymous backing instead.
        if protect & 0xff == 0x40 {
            let Some(base) = sys::map_anon(0, size, sys::PROT_READ | sys::PROT_WRITE) else {
                return fail(super::ERROR_NOT_ENOUGH_MEMORY, 0);
            };
            let section = Section { fd: -1, pages: Some(base), size, writable, is_for_reading: false };
            return sync::create(name, Kind::Other(Arc::new(section)));
        }
        let Some(fd) = unnamed_file() else { return 0 };
        (fd, 0)
    } else {
        let Some(data) = super::system::metadata(file) else { return 0 };
        let fd = to_fd(file).map_or(-1, |fd| unsafe { dup(fd) });
        (fd, data.len() as usize)
    };
    let section = Section { fd, pages: None, size: if size == 0 { old } else { size }, writable, is_for_reading: false };
    if section.size == 0 {
        return fail(ERROR_FILE_INVALID, 0);
    }
    if section.size > old && unsafe { ftruncate(fd, section.size as i64) } != 0 {
        return fail_errno(0);
    }
    sync::create(name, Kind::Other(Arc::new(section)))
}
unsafe extern "win64" fn CreateFileMappingA(
    file: Handle, _security: usize, protect: u32, high: u32, low: u32, name: *const i8,
) -> Handle {
    let size = (high as usize) << 32 | low as usize;
    create_mapping(file, protect, size, (!name.is_null()).then(|| str_a(name)))
}
unsafe extern "win64" fn CreateFileMappingW(
    file: Handle, _security: usize, protect: u32, high: u32, low: u32, name: *const u16,
) -> Handle {
    let size = (high as usize) << 32 | low as usize;
    create_mapping(file, protect, size, (!name.is_null()).then(|| str_w(name)))
}
/// Only finds what this program has made. Others do not share memory by name.
unsafe extern "win64" fn OpenFileMappingA(_access: u32, _inherit: Bool, name: *const i8) -> Handle {
    sync::open((!name.is_null()).then(|| str_a(name)), is_section)
}
unsafe extern "win64" fn OpenFileMappingW(_access: u32, _inherit: Bool, name: *const u16) -> Handle {
    sync::open((!name.is_null()).then(|| str_w(name)), is_section)
}
fn is_section(kind: &Kind) -> bool {
    matches!(kind, Kind::Other(thing) if thing.is::<Section>())
}
pub unsafe extern "win64" fn MapViewOfFileEx(h: Handle, access: u32, high: u32, low: u32, size: usize, hint: usize) -> usize {
    const FILE_MAP_COPY: u32 = 1;
    const FILE_MAP_WRITE: u32 = 2;
    const FILE_MAP_EXECUTE: u32 = 0x20;
    const MAP_SHARED: c_int = 1;
    let Some(section) = sync::other::<Section>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let offset = (high as usize) << 32 | low as usize;
    if offset % 0x1_0000 != 0 || offset >= section.size || size > section.size - offset {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let len = if size == 0 { section.size - offset } else { size };
    // FILE_MAP_ALL_ACCESS has both bits, and means the memory itself.
    let copy = access & (FILE_MAP_COPY | FILE_MAP_WRITE) == FILE_MAP_COPY;
    if section.is_for_reading && !copy && access & FILE_MAP_WRITE != 0 {
        return fail(super::ERROR_ACCESS_DENIED, 0);
    }
    let mut protection = sys::PROT_READ;
    if copy || access & FILE_MAP_WRITE != 0 && section.writable {
        protection |= sys::PROT_WRITE;
    }
    if access & FILE_MAP_EXECUTE != 0 {
        protection |= sys::PROT_EXEC;
    }
    if let Some(base) = section.pages {
        let Some(view) = sys::view(base + offset, len, hint, copy, protection) else {
            return fail(ERROR_INVALID_ADDRESS, 0);
        };
        VIEWS.lock().unwrap().insert(view, len);
        return view;
    }
    let flags = if copy { sys::MAP_PRIVATE } else { MAP_SHARED };
    // Programs expect a multiple of 64 KiB, but macOS only looks at pages. So the view takes the place of empty pages.
    const GRANULARITY: usize = 0x1_0000;
    const MAP_FIXED: c_int = 0x0010;
    let all = len.next_multiple_of(GRANULARITY);
    let Some(raw) = sys::map_anon(0, all + GRANULARITY, sys::PROT_READ) else { return fail(super::ERROR_NOT_ENOUGH_MEMORY, 0) };
    let start = raw.next_multiple_of(GRANULARITY);
    let at = sys::mmap(start as *mut c_void, len, protection, flags | MAP_FIXED, section.fd, offset as i64);
    if at as isize == -1 {
        let result = fail_errno(0);
        sys::munmap(raw as *mut c_void, all + GRANULARITY);
        return result;
    }
    const PAGE: usize = 0x1000;
    let end = start + len.next_multiple_of(PAGE);
    for (from, to) in [(raw, start), (end, raw + all + GRANULARITY)] {
        if from < to {
            sys::munmap(from as *mut c_void, to - from);
        }
    }
    VIEWS.lock().unwrap().insert(at as usize, len);
    at as usize
}
unsafe extern "win64" fn MapViewOfFile(h: Handle, access: u32, high: u32, low: u32, size: usize) -> usize {
    MapViewOfFileEx(h, access, high, low, size, 0)
}
pub fn view_len(at: usize) -> usize {
    VIEWS.lock().unwrap().get(&at).copied().unwrap_or(0)
}
pub unsafe extern "win64" fn UnmapViewOfFile(at: usize) -> Bool {
    // Programs and DLLs are views too. Some put a view of their own in the place of one.
    let view = VIEWS.lock().unwrap().remove(&at);
    let Some(len) = view.or_else(|| loader::mapped_size(at)) else { return fail(ERROR_INVALID_ADDRESS, 0) };
    sys::munmap(at as *mut c_void, len);
    1
}
unsafe extern "win64" fn FlushViewOfFile(at: usize, size: usize) -> Bool {
    const MS_SYNC: c_int = 0x10;
    let view = VIEWS.lock().unwrap().range(..=at).next_back().map(|(b, n)| (*b, *n));
    let Some((base, len)) = view.filter(|(b, n)| at - b < *n) else { return fail(ERROR_INVALID_ADDRESS, 0) };
    let start = at & !0xfff;
    let end = if size == 0 { base + len } else { (at + size).min(base + len) };
    if msync(start as *mut c_void, end - start, MS_SYNC) == 0 { 1 } else { fail_errno(0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        let fits = |p: &str, n: &str| matches(&p.chars().collect::<Vec<_>>(), &n.chars().collect::<Vec<_>>());
        assert!(fits("*.PAK", "game.pak") && fits("a?c*", "abc") && fits("*", ""));
        assert!(!fits("*.pak", "game.pak.sig") && !fits("a?", "a"));
    }

    #[test]
    fn full_paths() {
        assert_eq!(full_path(r"Z:\a\.\b/..\c\"), r"Z:\a\c\");
        assert_eq!(full_path(r"C:\..\x"), r"C:\x");
        assert_eq!(full_path(r"\tmp"), r"Z:\tmp");
        assert!(full_path("x").ends_with(r"\x"));
    }
}
