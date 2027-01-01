//! Functions of the C runtime that few programs use.
use super::files::{stat, Stat};
use super::{c, copy_errno, errno, parse_mode, set_errno, Ptr, Str, EINVAL};
use crate::kernel32::{str_a, unix_path};
use crate::modules::api;
use gunnlod::once;
use std::ffi::{c_char, c_int};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

api! { _wfreopen _popen _pclose _sopen_s
    _aligned_realloc _stat32i64 _get_errno _set_errno set_terminate freopen system _memccpy strtok_s _ftime64 __iob_func _mbstrlen _CxxThrowException __CxxFrameHandler }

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
narrow::same!(StatShort);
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
    *out = errno();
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
        narrow::function_at::<unsafe extern "win64" fn()>(f)();
    }
}

unsafe extern "win64" fn freopen(path: Str, mode: Str, file: super::File) -> super::File {
    extern "C" {
        fn freopen(path: Str, mode: Str, file: super::File) -> super::File;
    }
    // Consoles have names of their own. Here the streams lead there already.
    if ["conout$", "conin$", "con"].contains(&&*str_a(path).to_lowercase()) {
        return file;
    }
    let Some(path) = unix_path(&str_a(path)) else {
        set_errno(2); // ENOENT
        return super::File::null();
    };
    let new = freopen(path.as_ptr(), parse_mode(&str_a(mode)).0.as_ptr(), file);
    if new.is_null() {
        copy_errno();
    }
    new
}
unsafe extern "win64" fn _wfreopen(path: *const u16, mode: *const u16, file: super::File) -> super::File {
    let narrow = |text: *const u16| std::ffi::CString::new(crate::kernel32::str_w(text)).unwrap_or_default();
    freopen(narrow(path).as_ptr(), narrow(mode).as_ptr(), file)
}
unsafe extern "win64" fn _popen(command: Str, _mode: Str) -> super::File {
    once(format!("suttung: does not run the command {}", str_a(command)));
    set_errno(2);
    super::File::null()
}
unsafe extern "win64" fn _pclose(_file: super::File) -> c_int {
    -1
}
unsafe extern "win64" fn _sopen_s(out: *mut c_int, path: Str, flags: c_int, share: c_int, permissions: c_int) -> c_int {
    *out = super::files::_sopen(path, flags, share, permissions);
    if *out == -1 { *super::_errno() } else { 0 }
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
narrow::same!(Moment);
unsafe extern "win64" fn _ftime64(out: *mut Moment) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    *out = Moment { seconds: now.as_secs() as i64, ms: now.subsec_millis() as u16, zone: 0, is_summer: 0 };
}
/// The three streams of the old runtime, which are entries of 48 bytes in one array. Programs only pass
/// their addresses on.
unsafe extern "win64" fn __iob_func() -> usize {
    super::stream::old_streams()
}
unsafe extern "win64" fn _mbstrlen(s: Str) -> usize {
    if s.is_null() { 0 } else { std::ffi::CStr::from_ptr(s).to_bytes().len() }
}
unsafe extern "win64" fn _CxxThrowException(object: usize, info: usize) {
    const CXX_EXCEPTION: u32 = 0xe06d_7363;
    const NONCONTINUABLE: u32 = 1;
    const MAGIC: u64 = 0x1993_0520;
    let base = crate::loader::containing(info).map_or(0, |l| l.image.base as u64);
    let args = [MAGIC, object as u64, info as u64, base];
    let raise: unsafe extern "win64" fn(u32, u32, u32, *const u64) =
        std::mem::transmute(crate::exceptions::lookup("RaiseException").unwrap());
    raise(CXX_EXCEPTION, NONCONTINUABLE, 4, args.as_ptr());
}
unsafe extern "win64" fn __CxxFrameHandler(
    _record: usize, _frame: usize, _context: usize, _dispatcher: usize,
) -> u32 {
    1 // ExceptionContinueSearch
}

// --- Mangled C++ symbols exported by msvcrt.dll ---

#[repr(C)]
struct MsvcException {
    vtable: *const usize,
    message: *const c_char,
    owned: u8,
}
static EXCEPTION_VTABLE: std::sync::LazyLock<[usize; 2]> = std::sync::LazyLock::new(|| [
    exception_dtor as *const () as usize,
    exception_what as *const () as usize,
]);
unsafe extern "win64" fn cxx_new(n: usize) -> Ptr {
    c::malloc(n.max(1))
}
unsafe extern "win64" fn cxx_delete(p: Ptr) {
    c::free(p)
}
unsafe extern "win64" fn exception_ctor_empty(this: *mut MsvcException) -> *mut MsvcException {
    *this = MsvcException { vtable: EXCEPTION_VTABLE.as_ptr(), message: std::ptr::null(), owned: 0 };
    this
}
unsafe extern "win64" fn exception_ctor_copy_str(this: *mut MsvcException, msg: *const Str) -> *mut MsvcException {
    let text = if msg.is_null() || (*msg).is_null() { std::ptr::null() } else { c::strdup(*msg) };
    *this = MsvcException { vtable: EXCEPTION_VTABLE.as_ptr(), message: text, owned: u8::from(!text.is_null()) };
    this
}
unsafe extern "win64" fn exception_ctor_static_str(
    this: *mut MsvcException, msg: *const Str, _no_alloc: c_int,
) -> *mut MsvcException {
    let text = if msg.is_null() { std::ptr::null() } else { *msg };
    *this = MsvcException { vtable: EXCEPTION_VTABLE.as_ptr(), message: text, owned: 0 };
    this
}
unsafe extern "win64" fn exception_ctor_copy(this: *mut MsvcException, other: *const MsvcException) -> *mut MsvcException {
    if other.is_null() {
        return exception_ctor_empty(this);
    }
    let (msg, owned) = if (*other).owned != 0 && !(*other).message.is_null() {
        (c::strdup((*other).message) as *const c_char, 1)
    } else {
        ((*other).message, 0)
    };
    *this = MsvcException { vtable: EXCEPTION_VTABLE.as_ptr(), message: msg, owned };
    this
}
unsafe extern "win64" fn exception_assign(this: *mut MsvcException, other: *const MsvcException) -> *mut MsvcException {
    if this != other as *mut MsvcException {
        exception_dtor(this);
        exception_ctor_copy(this, other);
    }
    this
}
unsafe extern "win64" fn exception_dtor(this: *mut MsvcException) {
    if !this.is_null() && (*this).owned != 0 && !(*this).message.is_null() {
        c::free((*this).message as Ptr);
        (*this).message = std::ptr::null();
        (*this).owned = 0;
    }
}
unsafe extern "win64" fn exception_what(this: *const MsvcException) -> Str {
    if !this.is_null() && !(*this).message.is_null() {
        (*this).message
    } else {
        c"Unknown exception".as_ptr()
    }
}
unsafe extern "win64" fn type_info_dtor(this: *mut usize) {
    if !this.is_null() && *this.add(1) != 0 {
        c::free(*this.add(1) as Ptr);
        *this.add(1) = 0;
    }
}
unsafe extern "win64" fn cxx_terminate() {
    before_terminating();
    crate::thread::exit_process(3);
}

pub fn lookup_mangled(name: &str) -> Option<usize> {
    if name == "*" {
        crate::modules::list(&[
            "??2@YAPEAX_K@Z", "??3@YAXPEAX@Z", "??_U@YAPEAX_K@Z", "??_V@YAXPEAX@Z",
            "??0exception@@QEAA@XZ", "??0exception@@QEAA@AEBQEBD@Z", "??0exception@@QEAA@AEBQEBDH@Z",
            "??0exception@@QEAA@AEBV0@@Z", "??4exception@@QEAAAEAV0@AEBV0@@Z", "??1exception@@UEAA@XZ",
            "?what@exception@@UEBAPEBDXZ", "??1type_info@@UEAA@XZ", "?terminate@@YAXXZ",
        ]);
        return None;
    }
    Some(match name {
        "??2@YAPEAX_K@Z" | "??_U@YAPEAX_K@Z" => cxx_new as *const () as usize,
        "??3@YAXPEAX@Z" | "??_V@YAXPEAX@Z" => cxx_delete as *const () as usize,
        "??0exception@@QEAA@XZ" => exception_ctor_empty as *const () as usize,
        "??0exception@@QEAA@AEBQEBD@Z" => exception_ctor_copy_str as *const () as usize,
        "??0exception@@QEAA@AEBQEBDH@Z" => exception_ctor_static_str as *const () as usize,
        "??0exception@@QEAA@AEBV0@@Z" => exception_ctor_copy as *const () as usize,
        "??4exception@@QEAAAEAV0@AEBV0@@Z" => exception_assign as *const () as usize,
        "??1exception@@UEAA@XZ" => exception_dtor as *const () as usize,
        "?what@exception@@UEBAPEBDXZ" => exception_what as *const () as usize,
        "??1type_info@@UEAA@XZ" => type_info_dtor as *const () as usize,
        "?terminate@@YAXXZ" => cxx_terminate as *const () as usize,
        _ => return None,
    })
}
