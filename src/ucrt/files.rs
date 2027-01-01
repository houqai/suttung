//! Files by number, as `_open` returns them, and information about files.
//!
//! The numbers are macOS file descriptors. Text mode belongs to the number, so a `FILE`
//! and its number always agree.
use super::{copy_errno, default_mode, io_status, set_errno, set_mode, std_path, Mode, Str, EINVAL};
use super::{mode_of_number, take_mode};
use crate::kernel32::{str_a, str_w, to_fd, to_handle, unix_path};
use crate::modules::{api, Handle};
use crate::{sys, thread};
use std::ffi::{c_char, c_int, c_void};
use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};

api! {
    _open _wopen _sopen _wsopen _chsize _chsize_s _close _read _write _lseek _lseeki64 _telli64 _filelengthi64 _commit _locking _dup _dup2
    _setmode _fdopen _wfdopen _get_osfhandle _open_osfhandle
    _fstat64 _fstat64i32 _stat64 _stat64i32 _wstat64 _wstat64i32
}

extern "C" {
    fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
    fn dup(fd: c_int) -> c_int;
    fn dup2(fd: c_int, to: c_int) -> c_int;
    fn fsync(fd: c_int) -> c_int;
    fn fdopen(fd: c_int, mode: *const c_char) -> super::File;
}

const O_WRONLY: c_int = 0x0001;
const O_RDWR: c_int = 0x0002;
const O_APPEND: c_int = 0x0008;
const O_CREAT: c_int = 0x0100;
const O_TRUNC: c_int = 0x0200;
const O_EXCL: c_int = 0x0400;
const O_TEXT: c_int = 0x4000;
const O_BINARY: c_int = 0x8000;
/// _O_WTEXT, _O_U16TEXT and _O_U8TEXT. Wide text is always UTF-8 here.
const O_UNICODE: c_int = 0x1_0000 | 0x2_0000 | 0x4_0000;

/// Copies errno if the macOS call has failed.
fn checked<T: PartialEq + From<i8>>(result: T) -> T {
    if result == T::from(-1) {
        copy_errno();
    }
    result
}

fn mode_from_flags(flags: c_int) -> Mode {
    match flags {
        f if f & O_BINARY != 0 => Mode::Binary,
        f if f & (O_TEXT | O_UNICODE) != 0 => Mode::Text,
        _ => default_mode(),
    }
}

fn open(path: &str, flags: c_int, permissions: c_int) -> c_int {
    const S_IWRITE: c_int = 0x80;
    let Some(path) = unix_path(path) else {
        set_errno(2); // ENOENT
        return -1;
    };
    let mut native = match flags & 3 {
        O_WRONLY => sys::O_WRONLY,
        O_RDWR => sys::O_RDWR,
        _ => sys::O_RDONLY,
    } | sys::O_CLOEXEC;
    for (flag, value) in
        [(O_APPEND, sys::O_APPEND), (O_CREAT, sys::O_CREAT), (O_TRUNC, sys::O_TRUNC), (O_EXCL, sys::O_EXCL)]
    {
        if flags & flag != 0 {
            native |= value;
        }
    }
    let permissions: c_int = if permissions & S_IWRITE != 0 { 0o644 } else { 0o444 };
    let fd = checked(unsafe { sys::open(path.as_ptr(), native, permissions) });
    if fd >= 0 {
        set_mode(fd, mode_from_flags(flags));
    }
    fd
}
// These have variable arguments. The third one is only there with _O_CREAT.
pub unsafe extern "win64" fn _open(path: Str, flags: c_int, permissions: c_int) -> c_int {
    open(&str_a(path), flags, permissions)
}
pub unsafe extern "win64" fn _wopen(path: *const u16, flags: c_int, permissions: c_int) -> c_int {
    open(&str_w(path), flags, permissions)
}
/// Other programs can always share the file.
pub unsafe extern "win64" fn _sopen(path: Str, flags: c_int, _share: c_int, permissions: c_int) -> c_int {
    open(&str_a(path), flags, permissions)
}
pub unsafe extern "win64" fn _wsopen(path: *const u16, flags: c_int, _share: c_int, permissions: c_int) -> c_int {
    open(&str_w(path), flags, permissions)
}
/// Changes the size of a file. Returns the number of an error.
pub unsafe extern "win64" fn _chsize_s(fd: c_int, size: i64) -> c_int {
    extern "C" {
        fn ftruncate(fd: c_int, len: i64) -> c_int;
    }
    if checked(ftruncate(fd, size)) == 0 { 0 } else { *super::_errno() }
}
pub unsafe extern "win64" fn _chsize(fd: c_int, size: i32) -> c_int {
    if _chsize_s(fd, size.into()) == 0 { 0 } else { -1 }
}
pub unsafe extern "win64" fn _close(fd: c_int) -> c_int {
    // Before closing, because another thread may get the same number right after.
    take_mode(fd);
    checked(sys::close(fd))
}

unsafe fn read_raw(fd: c_int, buf: *mut u8, n: usize) -> isize {
    let _blocking = thread::Blocking::enter();
    checked(sys::read(fd, buf as *mut c_void, n))
}
pub unsafe extern "win64" fn _read(fd: c_int, buf: *mut u8, n: u32) -> c_int {
    const SEEK_CUR: c_int = 1;
    let got = read_raw(fd, buf, n as usize);
    if got <= 0 || mode_of_number(fd) != Mode::Text {
        return got as c_int;
    }
    // CR LF becomes LF, in place.
    let data = std::slice::from_raw_parts_mut(buf, got as usize);
    let mut len = 0;
    for i in 0..data.len() {
        let followed_by_lf = match data.get(i + 1) {
            Some(next) => *next == b'\n',
            // Look at the next byte in the file, unless it is a pipe or a terminal.
            None if data[i] == b'\r' && lseek(fd, 0, SEEK_CUR) >= 0 => {
                let mut next = 0u8;
                let more = read_raw(fd, &mut next, 1) == 1;
                if more && next != b'\n' {
                    lseek(fd, -1, SEEK_CUR);
                }
                if more && next == b'\n' {
                    data[len] = b'\n';
                    len += 1;
                    break;
                }
                false
            }
            None => false,
        };
        if data[i] == b'\r' && followed_by_lf {
            continue;
        }
        data[len] = data[i];
        len += 1;
    }
    len as c_int
}
pub unsafe extern "win64" fn _write(fd: c_int, buf: *const u8, n: u32) -> c_int {
    if n == 0 {
        return 0;
    }
    let bytes = std::slice::from_raw_parts(buf, n as usize);
    let translated = super::to_file_bytes(bytes, mode_of_number(fd));
    let mut rest = &translated[..];
    while !rest.is_empty() {
        let sent = checked(sys::write(fd, rest.as_ptr() as *const c_void, rest.len()));
        if sent < 0 {
            return -1;
        }
        rest = &rest[sent as usize..];
    }
    n as c_int
}

pub unsafe extern "win64" fn _lseeki64(fd: c_int, offset: i64, whence: c_int) -> i64 {
    checked(lseek(fd, offset, whence))
}
pub unsafe extern "win64" fn _lseek(fd: c_int, offset: i32, whence: c_int) -> i32 {
    i32::try_from(_lseeki64(fd, offset.into(), whence)).unwrap_or_else(|_| {
        set_errno(EINVAL);
        -1
    })
}
pub unsafe extern "win64" fn _telli64(fd: c_int) -> i64 {
    const SEEK_CUR: c_int = 1;
    _lseeki64(fd, 0, SEEK_CUR)
}
pub unsafe extern "win64" fn _filelengthi64(fd: c_int) -> i64 {
    let mut stat = Stat::default();
    if fstat(fd, &mut stat) == 0 { stat.size } else { -1 }
}
pub unsafe extern "win64" fn _commit(fd: c_int) -> c_int {
    checked(fsync(fd))
}
/// Locks a part of a file against other programs. As with `LockFile`, there are none here that would touch it.
pub unsafe extern "win64" fn _locking(fd: c_int, mode: c_int, len: i32) -> c_int {
    const LAST_MODE: c_int = 4; // _LK_NBRLCK
    if !(0..=LAST_MODE).contains(&mode) || len < 0 {
        set_errno(EINVAL);
        return -1;
    }
    // Fails for a number that is no file.
    if _filelengthi64(fd) < 0 { -1 } else { 0 }
}
pub unsafe extern "win64" fn _dup(fd: c_int) -> c_int {
    let new = checked(dup(fd));
    if new >= 0 {
        set_mode(new, mode_of_number(fd));
    }
    new
}
pub unsafe extern "win64" fn _dup2(fd: c_int, to: c_int) -> c_int {
    if checked(dup2(fd, to)) < 0 {
        return -1;
    }
    set_mode(to, mode_of_number(fd));
    0 // not the number, as on macOS
}

/// Returns the previous mode.
pub unsafe extern "win64" fn _setmode(fd: c_int, flags: c_int) -> c_int {
    let mode = match flags {
        O_BINARY => Mode::Binary,
        // Keep macOS line ends for the standard streams.
        f if f & (O_TEXT | O_UNICODE) != 0 => if fd <= 2 { Mode::Standard } else { Mode::Text },
        _ => {
            set_errno(EINVAL);
            return -1;
        }
    };
    let previous = mode_of_number(fd);
    set_mode(fd, mode);
    if previous == Mode::Binary { O_BINARY } else { O_TEXT }
}
fn open_number(fd: c_int, mode: &str) -> super::File {
    let (native, translation) = super::parse_mode(mode);
    let f = unsafe { fdopen(fd, native.as_ptr()) };
    if f.is_null() {
        copy_errno();
    } else {
        set_mode(fd, translation);
    }
    f
}
pub unsafe extern "win64" fn _fdopen(fd: c_int, mode: Str) -> super::File {
    open_number(fd, &str_a(mode))
}
pub unsafe extern "win64" fn _wfdopen(fd: c_int, mode: *const u16) -> super::File {
    open_number(fd, &str_w(mode))
}
pub unsafe extern "win64" fn _get_osfhandle(fd: c_int) -> Handle {
    if fd < 0 {
        set_errno(9); // EBADF
        return usize::MAX;
    }
    to_handle(fd)
}
pub unsafe extern "win64" fn _open_osfhandle(handle: Handle, flags: c_int) -> c_int {
    let Some(fd) = to_fd(handle) else {
        set_errno(9); // EBADF
        return -1;
    };
    set_mode(fd, if flags & O_TEXT != 0 { Mode::Text } else { Mode::Binary });
    fd
}

// --- Information about files ---

/// `struct _stat64`
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Stat {
    pub device: u32,
    pub inode: u16,
    pub mode: u16,
    pub links: i16,
    pub user: i16,
    pub group: i16,
    pub device_type: u32,
    pub size: i64,
    pub accessed: i64,
    pub modified: i64,
    pub changed: i64,
}
narrow::same!(Stat);
/// `struct _stat64i32`, with a small size
#[repr(C)]
pub struct Stat32 {
    device: u32,
    inode: u16,
    mode: u16,
    links: i16,
    user: i16,
    group: i16,
    device_type: u32,
    size: i32,
    accessed: i64,
    modified: i64,
    changed: i64,
}
narrow::same!(Stat32);
const _: () = assert!(size_of::<Stat>() == 56 && size_of::<Stat32>() == 48);
impl From<Stat> for Stat32 {
    fn from(s: Stat) -> Stat32 {
        Stat32 {
            device: s.device,
            inode: s.inode,
            mode: s.mode,
            links: s.links,
            user: s.user,
            group: s.group,
            device_type: s.device_type,
            size: s.size as i32,
            accessed: s.accessed,
            modified: s.modified,
            changed: s.changed,
        }
    }
}

fn fill(out: &mut Stat, found: std::io::Result<std::fs::Metadata>, executable: bool) -> c_int {
    let info = match found {
        Ok(info) => info,
        Err(e) => return io_status(Err(e)),
    };
    let kind = info.file_type();
    let mut mode: u16 = match () {
        _ if kind.is_dir() => 0x4000,
        _ if kind.is_char_device() => 0x2000,
        _ if kind.is_fifo() || kind.is_socket() => 0x1000,
        _ => 0x8000,
    };
    // Windows has the same rights for everybody.
    let mut rights = 0o4;
    if info.permissions().mode() & 0o200 != 0 {
        rights |= 0o2;
    }
    if kind.is_dir() || executable {
        rights |= 0o1;
    }
    mode |= rights << 6 | rights << 3 | rights;
    *out = Stat {
        mode,
        links: info.nlink().min(i16::MAX as u64) as i16,
        size: if kind.is_file() { info.len() as i64 } else { 0 },
        accessed: info.atime(),
        modified: info.mtime(),
        changed: info.ctime(),
        ..Stat::default()
    };
    0
}
pub fn fstat(fd: c_int, out: &mut Stat) -> c_int {
    if fd < 0 {
        set_errno(9); // EBADF
        return -1;
    }
    let file = ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
    fill(out, file.metadata(), false)
}
pub fn stat(path: &str, out: &mut Stat) -> c_int {
    let lower = path.to_ascii_lowercase();
    let executable = [".exe", ".bat", ".cmd", ".com"].iter().any(|end| lower.ends_with(end));
    fill(out, std::fs::metadata(std_path(path)), executable)
}
/// Calls a function with a full `Stat` and stores the small variant.
unsafe fn small(out: *mut Stat32, f: impl FnOnce(&mut Stat) -> c_int) -> c_int {
    let mut full = Stat::default();
    let result = f(&mut full);
    if result == 0 && full.size > i32::MAX as i64 {
        set_errno(132); // EOVERFLOW
        return -1;
    }
    if result == 0 {
        out.write(full.into());
    }
    result
}
pub unsafe extern "win64" fn _fstat64(fd: c_int, out: *mut Stat) -> c_int {
    fstat(fd, &mut *out)
}
pub unsafe extern "win64" fn _fstat64i32(fd: c_int, out: *mut Stat32) -> c_int {
    small(out, |s| fstat(fd, s))
}
pub unsafe extern "win64" fn _stat64(path: Str, out: *mut Stat) -> c_int {
    stat(&str_a(path), &mut *out)
}
pub unsafe extern "win64" fn _stat64i32(path: Str, out: *mut Stat32) -> c_int {
    small(out, |s| stat(&str_a(path), s))
}
pub unsafe extern "win64" fn _wstat64(path: *const u16, out: *mut Stat) -> c_int {
    stat(&str_w(path), &mut *out)
}
pub unsafe extern "win64" fn _wstat64i32(path: *const u16, out: *mut Stat32) -> c_int {
    small(out, |s| stat(&str_w(path), s))
}
