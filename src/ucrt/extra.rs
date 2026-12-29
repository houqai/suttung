//! Functions of the C runtime that few programs use.
use super::files::{stat, Stat};
use super::{c, copy_errno, parse_mode, set_errno, Ptr, Str, EINVAL, ERRNO};
use crate::kernel32::{str_a, unix_path};
use crate::modules::api;
use gunnlod::once;
use std::ffi::{c_char, c_int};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

api! { _aligned_realloc _stat32i64 _get_errno _set_errno set_terminate freopen system _memccpy strtok_s _ftime64 __iob_func }

unsafe extern "win64" fn _aligned_realloc(p: Ptr, n: usize, align: usize) -> Ptr {
    if n == 0 {
        c::free(p);
        return std::ptr::null_mut();
    }
    let mut new = std::ptr::null_mut();
    let code = c::posix_memalign(&mut new, align.max(16), n);
    if code != 0 {
        set_errno(code);
        return std::ptr::null_mut();
    }
    if !p.is_null() {
        std::ptr::copy_nonoverlapping(p as *const u8, new as *mut u8, c::malloc_size(p).min(n));
        c::free(p);
    }
    new
}

/// `struct _stat32i64`, with short times
#[repr(C)]
struct StatShort {
    device: u32,
    inode: u16,
    mode: u16,
    links: i16,
    user: i16,
    group: i16,
    device_type: u32,
    size: i64,
    accessed: i32,
    modified: i32,
    changed: i32,
}
unsafe extern "win64" fn _stat32i64(path: Str, out: *mut StatShort) -> c_int {
    let mut s = Stat::default();
    let result = stat(&str_a(path), &mut s);
    if result == 0 {
        *out = StatShort {
            device: s.device,
            inode: s.inode,
            mode: s.mode,
            links: s.links,
            user: s.user,
            group: s.group,
            device_type: s.device_type,
            size: s.size,
            accessed: s.accessed as i32,
            modified: s.modified as i32,
            changed: s.changed as i32,
        };
    }
    result
}
unsafe extern "win64" fn _get_errno(out: *mut c_int) -> c_int {
    if out.is_null() {
        return EINVAL;
    }
    *out = ERRNO.get();
    0
}
unsafe extern "win64" fn _set_errno(code: c_int) -> c_int {
    set_errno(code);
    0
}

static TERMINATE: AtomicUsize = AtomicUsize::new(0);
unsafe extern "win64" fn set_terminate(f: usize) -> usize {
    TERMINATE.swap(f, SeqCst)
}
/// Calls what the program wants to happen at the end, if there is anything.
pub unsafe fn before_terminating() {
    let f = TERMINATE.load(SeqCst);
    if f != 0 {
        std::mem::transmute::<usize, unsafe extern "win64" fn()>(f)();
    }
}

unsafe extern "win64" fn freopen(path: Str, mode: Str, file: Ptr) -> Ptr {
    extern "C" {
        fn freopen(path: Str, mode: Str, file: Ptr) -> Ptr;
    }
    // Consoles have names of their own. Here the streams lead there already.
    if ["conout$", "conin$", "con"].contains(&&*str_a(path).to_lowercase()) {
        return file;
    }
    let Some(path) = unix_path(&str_a(path)) else {
        set_errno(2); // ENOENT
        return std::ptr::null_mut();
    };
    let new = freopen(path.as_ptr(), parse_mode(&str_a(mode)).0.as_ptr(), file);
    if new.is_null() {
        copy_errno();
    }
    new
}
/// There is no interpreter for commands.
unsafe extern "win64" fn system(command: Str) -> c_int {
    if command.is_null() {
        return 0;
    }
    once(format!("suttung: does not run the command {}", str_a(command)));
    set_errno(2);
    -1
}

/// Copies up to a certain byte. Returns the place after it, or NULL if it was not there.
unsafe extern "win64" fn _memccpy(to: *mut u8, from: *const u8, last: c_int, n: usize) -> *mut u8 {
    for i in 0..n {
        *to.add(i) = *from.add(i);
        if *from.add(i) == last as u8 {
            return to.add(i + 1);
        }
    }
    std::ptr::null_mut()
}
unsafe extern "win64" fn strtok_s(s: *mut c_char, set: Str, next: *mut *mut c_char) -> *mut c_char {
    c::strtok_r(s, set, next)
}
/// `struct __timeb64`: seconds, milliseconds, the time zone and whether it is summer.
#[repr(C)]
struct Moment {
    seconds: i64,
    ms: u16,
    zone: i16,
    is_summer: i16,
}
unsafe extern "win64" fn _ftime64(out: *mut Moment) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    *out = Moment { seconds: now.as_secs() as i64, ms: now.subsec_millis() as u16, zone: 0, is_summer: 0 };
}
/// The three streams of the old runtime, which are entries of 48 bytes in one array. Programs only pass
/// their addresses on.
unsafe extern "win64" fn __iob_func() -> usize {
    super::OLD_STREAMS.as_ptr() as usize
}
