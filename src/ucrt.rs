//! The C runtime (ucrtbase.dll and api-ms-win-crt-*).
//!
//! `FILE` is opaque to programs, so it is simply the macOS `FILE`. Functions that
//! behave the same on both systems are forwarded; the rest is written here.
//!
//! Known gaps: math functions do not set errno, signals are not delivered, Ctrl+Z does
//! not end a text file, and narrow text is always UTF-8.
#![allow(non_snake_case)]
mod extra;
mod files;
mod format;
mod jump;
mod locale;
pub mod more;
pub mod old;
mod scan;
pub mod stream;
mod threads;

use narrow::List;
use crate::kernel32::{command_line, str_a, str_w, unix_path};
use crate::modules::api;
use format::VaList;
use scan::{Input, Source};
use stream::File;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_int, c_long, c_void, CStr, CString};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

type Ptr = *mut c_void;
type Str = *const c_char;
type Callback = unsafe extern "win64" fn();
type Compare = unsafe extern "win64" fn(*const c_void, *const c_void) -> c_int;

const EINVAL: c_int = 22;
const ERANGE: c_int = 34;

/// Finds a function in this file or in one of its parts. Parts of Windows itself use names
/// that start with "_o_".
pub fn lookup(name: &str) -> Option<usize> {
    let name = name.strip_prefix("_o_").unwrap_or(name);
    lookup_here(name)
        .or_else(|| more::lookup(name))
        .or_else(|| extra::lookup(name))
        .or_else(|| extra::lookup_mangled(name))
        .or_else(|| files::lookup(name))
        .or_else(|| jump::lookup(name))
        .or_else(|| locale::lookup(name))
        .or_else(|| threads::lookup(name))
        .or_else(|| old::lookup(name))
}

api! { lookup_here:
    __p__acmdln __p__wcmdln raise
    __p__wenviron _get_initial_wide_environment __p___argc __p___argv __p___wargv __p__environ __p__commode __p__fmode _errno
    _configure_narrow_argv _configure_wide_argv _initialize_narrow_environment _initialize_wide_environment
    _get_initial_narrow_environment _set_app_type _set_new_mode _set_fmode _configthreadlocale __setusermatherr
    _set_invalid_parameter_handler _initterm _initterm_e
    _initialize_onexit_table _register_onexit_function _execute_onexit_table __dllonexit _onexit
    _crt_atexit _cexit exit _exit abort _assert signal getenv strerror

    malloc calloc realloc free _msize _aligned_malloc _aligned_free

    __acrt_iob_func fopen _wfopen fopen_s fclose fflush fread fwrite fgets fputs puts fgetc getc fputc putc
    putchar getchar ungetc fseek ftell _fseeki64 _ftelli64 rewind feof ferror clearerr setvbuf setbuf
    fgetws fgetwc getwc ungetwc fputwc putwc fputws _lock_file _unlock_file _fileno _isatty perror remove rename _unlink unlink
    __stdio_common_vfprintf __stdio_common_vfwprintf __stdio_common_vsprintf __stdio_common_vswprintf
    __stdio_common_vsprintf_s __stdio_common_vsnprintf_s __stdio_common_vsnwprintf_s
    __stdio_common_vsscanf __stdio_common_vswscanf __stdio_common_vfscanf

    strlen strcmp strncmp strcpy strncpy strcat strncat strchr strrchr strstr strspn strcspn strpbrk strtok
    _strdup _stricmp _strnicmp memcpy memmove memset memcmp memchr
    wcslen wcscmp wcsncmp wcscpy wcscat wcschr wcsstr _wcsicmp _wcsnicmp mbrlen
    _strlwr _strupr _strrev _itoa _ltoa _ultoa _i64toa _ui64toa lround lroundf isblank
    toupper tolower isalpha isdigit isalnum isspace isupper islower ispunct isprint isxdigit iscntrl isgraph

    atoi atol _atoi64 atoll atof strtod strtof strtol strtoul strtoll strtoull _strtoi64 _strtoui64
    qsort bsearch rand rand_s srand abs labs llabs _abs64

    sin cos tan asin acos atan sinh cosh tanh exp exp2 log log2 log10 sqrt cbrt floor ceil round trunc fabs
    sinf cosf tanf asinf acosf atanf sinhf coshf tanhf expf exp2f logf log2f log10f sqrtf cbrtf floorf ceilf nextafterf nextafter
    asinh acosh atanh asinhf acoshf atanhf logb logbf ilogb ilogbf fma fmaf
    roundf truncf pow atan2 fmod hypot fmin fmax powf atan2f fmodf fminf fmaxf ldexp frexp modf

    _time64 clock _localtime64 _gmtime64 _mktime64 _difftime64 strftime wcsftime
}

/// Generates a wrapper for each macOS function, to convert the calling convention.
/// With `| bad`, a result equal to `bad` is a failure and errno is copied.
macro_rules! forward {
    ($($name:ident($($a:ident: $t:ty),*) -> $r:ty $(| $bad:expr)?;)*) => {
        pub mod c {
            use super::*;
            pub use crate::sys::{calloc, free, malloc, malloc_size, posix_memalign, realloc};
            /// The program frees it.
            pub unsafe fn strdup(s: Str) -> *mut c_char {
                let size = strlen(s) + 1;
                let new = malloc(size).cast::<c_char>();
                if !new.is_null() {
                    new.copy_from_nonoverlapping(s.cast(), size);
                }
                new
            }
            extern "C" { $(pub fn $name($($a: $t),*) -> $r;)* }
            extern "C" {
                pub fn snprintf(buf: *mut c_char, n: usize, fmt: Str, ...) -> c_int;
                pub fn strtod(s: Str, end: *mut *mut c_char) -> f64;
                pub fn strtof(s: Str, end: *mut *mut c_char) -> f32;
                pub fn strtoll(s: Str, end: *mut *mut c_char, base: c_int) -> i64;
                pub fn strtoull(s: Str, end: *mut *mut c_char, base: c_int) -> u64;
                pub fn fopen(path: Str, mode: Str) -> File;
                pub fn fclose(f: File) -> c_int;
                pub fn fread(p: Ptr, size: usize, n: usize, f: File) -> usize;
                pub fn fwrite(p: *const c_void, size: usize, n: usize, f: File) -> usize;
                pub fn fgetc(f: File) -> c_int;
                pub fn setvbuf(f: File, buf: Ptr, mode: c_int, n: usize) -> c_int;
                pub fn fseeko(f: File, offset: i64, whence: c_int) -> c_int;
                pub fn ftello(f: File) -> i64;
                pub fn strcasecmp(a: Str, b: Str) -> c_int;
                pub fn strncasecmp(a: Str, b: Str, n: usize) -> c_int;
                pub fn fileno(f: File) -> c_int;
                pub fn isatty(fd: c_int) -> c_int;
                pub fn strerror(code: c_int) -> *mut c_char;
                pub fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
                pub fn gmtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
                pub fn strtok_r(s: *mut c_char, set: Str, next: *mut *mut c_char) -> *mut c_char;
                pub fn flockfile(f: File);
                pub fn funlockfile(f: File);
                pub fn mktime(t: *mut Tm) -> i64;
                pub fn strftime(buf: *mut c_char, n: usize, fmt: Str, t: *const Tm) -> usize;
                pub fn _exit(code: c_int) -> !;
                pub fn __error() -> *mut c_int;
                pub static __stdinp: File;
                pub static __stdoutp: File;
                pub static __stderrp: File;
            }
        }
        $(unsafe extern "win64" fn $name($($a: $t),*) -> $r {
            let result = c::$name($($a),*);
            $(if result == $bad { copy_errno(); })?
            result
        })*
    };
}

// parameters: 1 fflush rewind feof ferror clearerr strlen toupper tolower isalpha isdigit isalnum
// parameters: 1 isspace isupper islower ispunct isprint isxdigit iscntrl isgraph isblank atof sin cos tan asin
// parameters: 1 acos atan sinh cosh tanh exp exp2 log log2 log10 sqrt cbrt floor ceil round trunc fabs sinf cosf
// parameters: 1 tanf asinf acosf atanf sinhf coshf tanhf expf exp2f logf log2f log10f sqrtf cbrtf asinh acosh
// parameters: 1 atanh asinhf acoshf atanhf ilogb ilogbf logb logbf floorf ceilf roundf truncf
// parameters: 2 ungetc strcmp strcpy strcat strchr strrchr strstr strspn strcspn strpbrk nextafterf
// parameters: 2 nextafter pow atan2 fmod hypot fmin fmax powf atan2f fmodf fminf fmaxf ldexp frexp modf
// parameters: 3 strncmp strncpy strncat memcpy memmove memset memcmp memchr fma fmaf
forward! {
    fflush(f: File) -> c_int | -1;
    ungetc(ch: c_int, f: File) -> c_int;
    rewind(f: File) -> ();
    feof(f: File) -> c_int;
    ferror(f: File) -> c_int;
    clearerr(f: File) -> ();

    strlen(s: Str) -> usize;
    strcmp(a: Str, b: Str) -> c_int;
    strncmp(a: Str, b: Str, n: usize) -> c_int;
    strcpy(d: *mut c_char, s: Str) -> *mut c_char;
    strncpy(d: *mut c_char, s: Str, n: usize) -> *mut c_char;
    strcat(d: *mut c_char, s: Str) -> *mut c_char;
    strncat(d: *mut c_char, s: Str, n: usize) -> *mut c_char;
    strchr(s: Str, ch: c_int) -> *mut c_char;
    strrchr(s: Str, ch: c_int) -> *mut c_char;
    strstr(s: Str, t: Str) -> *mut c_char;
    strspn(s: Str, set: Str) -> usize;
    strcspn(s: Str, set: Str) -> usize;
    strpbrk(s: Str, set: Str) -> *mut c_char;
    memcpy(d: Ptr, s: *const c_void, n: usize) -> Ptr;
    memmove(d: Ptr, s: *const c_void, n: usize) -> Ptr;
    memset(d: Ptr, ch: c_int, n: usize) -> Ptr;
    memcmp(a: *const c_void, b: *const c_void, n: usize) -> c_int;
    memchr(p: *const c_void, ch: c_int, n: usize) -> Ptr;

    toupper(ch: c_int) -> c_int;
    tolower(ch: c_int) -> c_int;
    isalpha(ch: c_int) -> c_int;
    isdigit(ch: c_int) -> c_int;
    isalnum(ch: c_int) -> c_int;
    isspace(ch: c_int) -> c_int;
    isupper(ch: c_int) -> c_int;
    islower(ch: c_int) -> c_int;
    ispunct(ch: c_int) -> c_int;
    isprint(ch: c_int) -> c_int;
    isxdigit(ch: c_int) -> c_int;
    iscntrl(ch: c_int) -> c_int;
    isgraph(ch: c_int) -> c_int;
    isblank(ch: c_int) -> c_int;

    atof(s: Str) -> f64;
    sin(x: f64) -> f64;
    cos(x: f64) -> f64;
    tan(x: f64) -> f64;
    asin(x: f64) -> f64;
    acos(x: f64) -> f64;
    atan(x: f64) -> f64;
    sinh(x: f64) -> f64;
    cosh(x: f64) -> f64;
    tanh(x: f64) -> f64;
    exp(x: f64) -> f64;
    exp2(x: f64) -> f64;
    log(x: f64) -> f64;
    log2(x: f64) -> f64;
    log10(x: f64) -> f64;
    sqrt(x: f64) -> f64;
    cbrt(x: f64) -> f64;
    floor(x: f64) -> f64;
    ceil(x: f64) -> f64;
    round(x: f64) -> f64;
    trunc(x: f64) -> f64;
    fabs(x: f64) -> f64;
    sinf(x: f32) -> f32;
    cosf(x: f32) -> f32;
    tanf(x: f32) -> f32;
    asinf(x: f32) -> f32;
    acosf(x: f32) -> f32;
    atanf(x: f32) -> f32;
    sinhf(x: f32) -> f32;
    coshf(x: f32) -> f32;
    tanhf(x: f32) -> f32;
    expf(x: f32) -> f32;
    exp2f(x: f32) -> f32;
    logf(x: f32) -> f32;
    log2f(x: f32) -> f32;
    log10f(x: f32) -> f32;
    sqrtf(x: f32) -> f32;
    cbrtf(x: f32) -> f32;
    nextafterf(x: f32, towards: f32) -> f32;
    nextafter(x: f64, towards: f64) -> f64;
    asinh(x: f64) -> f64;
    acosh(x: f64) -> f64;
    atanh(x: f64) -> f64;
    asinhf(x: f32) -> f32;
    acoshf(x: f32) -> f32;
    atanhf(x: f32) -> f32;
    ilogb(x: f64) -> c_int;
    ilogbf(x: f32) -> c_int;
    logb(x: f64) -> f64;
    logbf(x: f32) -> f32;
    fma(x: f64, y: f64, z: f64) -> f64;
    fmaf(x: f32, y: f32, z: f32) -> f32;
    floorf(x: f32) -> f32;
    ceilf(x: f32) -> f32;
    roundf(x: f32) -> f32;
    truncf(x: f32) -> f32;
    pow(x: f64, y: f64) -> f64;
    atan2(x: f64, y: f64) -> f64;
    fmod(x: f64, y: f64) -> f64;
    hypot(x: f64, y: f64) -> f64;
    fmin(x: f64, y: f64) -> f64;
    fmax(x: f64, y: f64) -> f64;
    powf(x: f32, y: f32) -> f32;
    atan2f(x: f32, y: f32) -> f32;
    fmodf(x: f32, y: f32) -> f32;
    fminf(x: f32, y: f32) -> f32;
    fmaxf(x: f32, y: f32) -> f32;
    ldexp(x: f64, e: c_int) -> f64;
    frexp(x: f64, e: *mut c_int) -> f64;
    modf(x: f64, whole: *mut f64) -> f64;
}

// --- Text conversion shared with printf and scanf ---

/// UTF-8 bytes of a character, one per unit.
fn narrow_units(ch: char) -> Vec<u16> {
    ch.encode_utf8(&mut [0; 4]).bytes().map(u16::from).collect()
}
fn wide_units(text: &[u8]) -> Vec<u16> {
    String::from_utf8_lossy(text).encode_utf16().collect()
}

// --- errno ---

// Like the other hidden state of the runtime, errno belongs to the thread.
thread_local! {
    static ERRNO: &'static Cell<c_int> = lasting(Cell::new(0));
}
/// For state of threads that programs get the address of. macOS keeps its own memory for threads where programs of
/// 32 bits cannot reach it, unlike our heap. The few bytes stay when the thread ends.
pub fn lasting<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

fn errno() -> c_int {
    ERRNO.with(|code| code.get())
}
fn set_errno(code: c_int) {
    ERRNO.with(|own| own.set(code))
}
/// Error numbers up to 34 match, except for EDEADLK. Some later ones differ.
fn copy_errno() {
    set_errno(match unsafe { *c::__error() } {
        11 => 36, // EDEADLK
        35 => 11, // EAGAIN
        63 => 38, // ENAMETOOLONG
        66 => 41, // ENOTEMPTY
        78 => 40, // ENOSYS
        92 => 42, // EILSEQ
        code => code,
    })
}
unsafe extern "win64" fn _errno() -> *mut c_int {
    ERRNO.with(|code| code.as_ptr())
}
unsafe extern "win64" fn strerror(code: c_int) -> *mut c_char {
    // The texts of macOS are out of reach for programs of 32 bits.
    thread_local! {
        static TEXT: &'static RefCell<Vec<u8>> = lasting(RefCell::new(Vec::new()));
    }
    if code == 0 {
        return c"No error".as_ptr() as *mut c_char;
    }
    let text = c::strerror(match code {
        36 => 11,
        11 => 35,
        38 => 63,
        41 => 66,
        40 => 78,
        42 => 92,
        code => code,
    });
    TEXT.with(|own| {
        let mut own = own.borrow_mut();
        own.clear();
        own.extend_from_slice(CStr::from_ptr(text).to_bytes_with_nul());
        own.as_mut_ptr().cast()
    })
}
unsafe extern "win64" fn perror(prefix: Str) {
    let text = CStr::from_ptr(strerror(errno())).to_string_lossy();
    if prefix.is_null() || *prefix == 0 {
        eprintln!("{text}");
    } else {
        eprintln!("{}: {text}", str_a(prefix));
    }
}

// --- Startup and exit ---

/// NULL-terminated arrays of strings that live as long as the process.
struct Globals {
    argc: c_int,
    argv: usize,
    wargv: usize,
    environ: usize,
    wide_environ: usize,
}
static GLOBALS: OnceLock<Globals> = OnceLock::new();

pub fn init(args: &[String]) {
    // As the program reads them: two in each number if it has 32 bits.
    let pack = |list: Vec<usize>| list.chunks(2).map(|pair| pair[0] | pair.get(1).copied().unwrap_or(0) << 32).collect();
    let as_read = |list: Vec<usize>| if narrow::is_on() { pack(list) } else { list };
    let pointers = |list: Vec<usize>| Box::leak(as_read(list).into_boxed_slice()).as_ptr() as usize;
    let narrow = |s: &str| CString::new(s).map_or(0, |s| s.into_raw() as usize);
    let wide = |s: &String| pointers_u16(s);
    // Python looks for its variables in this list only, so those that every Windows has must be there too.
    let usual = crate::kernel32::system::missing_variables().into_iter().map(|(k, v)| (k.to_string(), v));
    let vars: Vec<(String, String)> = std::env::vars_os()
        .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
        .chain(usual)
        .collect();
    let _ = GLOBALS.set(Globals {
        argc: args.len() as c_int,
        argv: pointers(args.iter().map(|a| narrow(a)).chain([0]).collect()),
        wargv: pointers(args.iter().map(wide).chain([0]).collect()),
        environ: pointers(vars.iter().map(|(k, v)| narrow(&format!("{k}={v}"))).chain([0]).collect()),
        wide_environ: pointers(vars.iter().map(|(k, v)| pointers_u16(&format!("{k}={v}"))).chain([0]).collect()),
    });
}
fn pointers_u16(s: &str) -> usize {
    let units: Vec<u16> = s.encode_utf16().chain([0]).collect();
    Box::leak(units.into_boxed_slice()).as_ptr() as usize
}
fn globals() -> &'static Globals {
    GLOBALS.get().expect("ucrt::init was not called")
}

unsafe extern "win64" fn __p___argc() -> *const c_int {
    &globals().argc
}
unsafe extern "win64" fn __p___argv() -> *const usize {
    &globals().argv
}
unsafe extern "win64" fn __p___wargv() -> *const usize {
    &globals().wargv
}
/// The whole command line, for programs that split it themselves.
unsafe extern "win64" fn __p__acmdln() -> *const usize {
    static LINE: OnceLock<usize> = OnceLock::new();
    LINE.get_or_init(|| command_line().0 as usize)
}
unsafe extern "win64" fn __p__wcmdln() -> *const usize {
    static LINE: OnceLock<usize> = OnceLock::new();
    LINE.get_or_init(|| command_line().1 as usize)
}
unsafe extern "win64" fn __p__environ() -> *const usize {
    &globals().environ
}
unsafe extern "win64" fn _get_initial_narrow_environment() -> usize {
    globals().environ
}
unsafe extern "win64" fn __p__wenviron() -> *const usize {
    &globals().wide_environ
}
unsafe extern "win64" fn _get_initial_wide_environment() -> usize {
    globals().wide_environ
}
/// Names are not case-sensitive on Windows.
unsafe extern "win64" fn getenv(name: Str) -> Str {
    /// The result stays valid, also when the variable changes.
    static KNOWN: Mutex<Option<HashMap<String, &'static CStr>>> = Mutex::new(None);
    let Some((_, value)) = crate::kernel32::system::variable(&str_a(name)) else { return std::ptr::null() };
    let Ok(text) = CString::new(value.as_str()) else { return std::ptr::null() };
    KNOWN.lock().unwrap().get_or_insert_default().entry(value).or_insert_with(|| Box::leak(text.into_boxed_c_str())).as_ptr()
}

static COMMODE: AtomicU32 = AtomicU32::new(0);
static FMODE: AtomicU32 = AtomicU32::new(0x4000); // _O_TEXT
unsafe extern "win64" fn __p__commode() -> *mut u32 {
    COMMODE.as_ptr()
}
unsafe extern "win64" fn __p__fmode() -> *mut u32 {
    FMODE.as_ptr()
}
unsafe extern "win64" fn _set_fmode(mode: u32) -> c_int {
    FMODE.store(mode, Relaxed);
    0
}

// Arguments and the environment are ready before the program starts.
unsafe extern "win64" fn _configure_narrow_argv(_mode: c_int) -> c_int {
    0
}
unsafe extern "win64" fn _configure_wide_argv(_mode: c_int) -> c_int {
    0
}
unsafe extern "win64" fn _initialize_narrow_environment() -> c_int {
    0
}
unsafe extern "win64" fn _initialize_wide_environment() -> c_int {
    0
}
unsafe extern "win64" fn _set_app_type(_kind: c_int) {}
unsafe extern "win64" fn _set_new_mode(_mode: c_int) -> c_int {
    0
}
unsafe extern "win64" fn _configthreadlocale(_mode: c_int) -> c_int {
    2 // _DISABLE_PER_THREAD_LOCALE
}
unsafe extern "win64" fn __setusermatherr(_handler: usize) {}

type InvalidParameterHandler = unsafe extern "win64" fn(usize, usize, usize, u32, usize);
static INVALID_PARAMETER: Mutex<Option<InvalidParameterHandler>> = Mutex::new(None);

unsafe extern "win64" fn _set_invalid_parameter_handler(
    handler: Option<InvalidParameterHandler>,
) -> Option<InvalidParameterHandler> {
    std::mem::replace(&mut *INVALID_PARAMETER.lock().unwrap(), handler)
}
/// Without a handler Windows ends the program. We only return an error.
unsafe fn invalid_parameter() {
    set_errno(EINVAL);
    let handler = *INVALID_PARAMETER.lock().unwrap();
    if let Some(handler) = handler {
        handler(0, 0, 0, 0, 0); // release builds of the CRT pass no details either
    }
}

/// The entries are read one by one, because programs of 32 bits have shorter ones.
unsafe extern "win64" fn _initterm(mut f: List<Option<Callback>>, end: List<Option<Callback>>) {
    while f.address() < end.address() {
        if let Some(f) = f.read() {
            f();
        }
        f = f.at(1);
    }
}
type FallibleCallback = unsafe extern "win64" fn() -> c_int;
unsafe extern "win64" fn _initterm_e(mut f: List<Option<FallibleCallback>>, end: List<Option<FallibleCallback>>) -> c_int {
    while f.address() < end.address() {
        if let Some(f) = f.read() {
            let code = f();
            if code != 0 {
                return code;
            }
        }
        f = f.at(1);
    }
    0
}

/// Exit functions, tagged with their table. Table 0 belongs to the process.
static AT_EXIT: Mutex<Vec<(usize, Callback)>> = Mutex::new(Vec::new());

/// Runs functions in reverse order. They may register new ones, so the lock is not held.
unsafe fn run_exit_functions(table: usize) {
    loop {
        let next = {
            let mut list = AT_EXIT.lock().unwrap();
            list.iter().rposition(|(t, _)| *t == table).map(|i| list.remove(i).1)
        };
        match next {
            Some(f) => f(),
            None => break,
        }
    }
}
unsafe extern "win64" fn _crt_atexit(f: Option<Callback>) -> c_int {
    _register_onexit_function(0, f)
}
unsafe extern "win64" fn _initialize_onexit_table(_table: usize) -> c_int {
    0
}
unsafe extern "win64" fn _register_onexit_function(table: usize, f: Option<Callback>) -> c_int {
    match f {
        Some(f) => {
            AT_EXIT.lock().unwrap().push((table, f));
            0
        }
        None => -1,
    }
}
unsafe extern "win64" fn _execute_onexit_table(table: usize) -> c_int {
    run_exit_functions(table);
    0
}
unsafe extern "win64" fn _onexit(f: Option<Callback>) -> Option<Callback> {
    if _register_onexit_function(0, f) == 0 { f } else { None }
}
/// Appends `func` to a DLL's malloc-backed exit list (`*pbegin..*pend`), growing it when full.
unsafe extern "win64" fn __dllonexit(func: usize, pbegin: *mut *mut usize, pend: *mut *mut usize) -> usize {
    if pbegin.is_null() || pend.is_null() {
        return 0;
    }
    let mut begin = *pbegin;
    let mut end = *pend;
    let count = if begin.is_null() { 0 } else { (end as usize).saturating_sub(begin as usize) / size_of::<usize>() };
    let cap = if begin.is_null() { 0 } else { c::malloc_size(begin.cast()) / size_of::<usize>() };
    if count >= cap {
        let next = (count + 32).max(32);
        let grown = c::realloc(begin.cast(), next * size_of::<usize>()).cast::<usize>();
        if grown.is_null() {
            return 0;
        }
        begin = grown;
        end = grown.add(count);
        *pbegin = begin;
    }
    *end = func;
    *pend = end.add(1);
    func
}
unsafe extern "win64" fn _cexit() {
    run_exit_functions(0);
    c::fflush(File::null());
}
unsafe extern "win64" fn exit(code: c_int) {
    _cexit();
    crate::thread::exit_process(code as u32)
}
unsafe extern "win64" fn _exit(code: c_int) {
    c::_exit(code)
}
unsafe extern "win64" fn abort() {
    c::_exit(3)
}

unsafe extern "win64" fn _assert(message: Str, file: Str, line: u32) {
    eprintln!("Assertion failed: {}, file {}, line {line}", str_a(message), str_a(file));
    abort()
}

unsafe extern "win64" fn signal(number: c_int, handler: usize) -> usize {
    match signal_handler(number) {
        Some(slot) => slot.swap(handler, Relaxed),
        None => {
            set_errno(EINVAL);
            usize::MAX // SIG_ERR
        }
    }
}
fn signal_handler(number: c_int) -> Option<&'static AtomicUsize> {
    static HANDLERS: [AtomicUsize; 32] = [const { AtomicUsize::new(0) }; 32];
    usize::try_from(number).ok().and_then(|n| HANDLERS.get(n))
}
/// Calls the handler, which is only good for one time.
unsafe extern "win64" fn raise(number: c_int) -> c_int {
    const SIG_DFL: usize = 0;
    const SIG_IGN: usize = 1;
    let Some(slot) = signal_handler(number) else {
        set_errno(EINVAL);
        return -1;
    };
    match slot.load(Relaxed) {
        SIG_DFL => abort(),
        SIG_IGN => {}
        handler => {
            slot.store(SIG_DFL, Relaxed);
            crate::user32::procedure::call_program(handler, number as usize, 0, 0, 0);
        }
    }
    0
}

// --- Heap ---

unsafe fn checked(p: Ptr) -> Ptr {
    if p.is_null() {
        copy_errno();
    }
    p
}
unsafe extern "win64" fn malloc(n: usize) -> Ptr {
    checked(c::malloc(n))
}
unsafe extern "win64" fn calloc(n: usize, size: usize) -> Ptr {
    checked(c::calloc(n, size))
}
unsafe extern "win64" fn free(p: Ptr) {
    c::free(p)
}
unsafe extern "win64" fn realloc(p: Ptr, n: usize) -> Ptr {
    if n == 0 && !p.is_null() {
        c::free(p);
        return std::ptr::null_mut();
    }
    let q = c::realloc(p, n);
    if q.is_null() {
        copy_errno();
    }
    q
}
unsafe extern "win64" fn _msize(p: Ptr) -> usize {
    c::malloc_size(p)
}
unsafe extern "win64" fn _aligned_malloc(n: usize, align: usize) -> Ptr {
    let mut p = std::ptr::null_mut();
    match c::posix_memalign(&mut p, align.max(16), n) {
        0 => p,
        code => {
            set_errno(code);
            std::ptr::null_mut()
        }
    }
}
unsafe extern "win64" fn _aligned_free(p: Ptr) {
    c::free(p)
}

// --- Files ---

/// The stream of macOS for one of a program.
fn stream(f: File) -> File {
    stream::resolved(f)
}
unsafe extern "win64" fn __acrt_iob_func(index: u32) -> File {
    stream::standard(index)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// stdin, stdout, stderr: text, but with macOS line ends, so that pipes and terminals work.
    Standard,
    /// LF in the program is CRLF in the file.
    Text,
    Binary,
}
/// Modes of the files opened by the program, by number. The macOS FILE always holds raw
/// bytes, so positions and sizes are the same as on Windows.
static MODES: Mutex<Option<HashMap<c_int, Mode>>> = Mutex::new(None);

fn mode_of_number(fd: c_int) -> Mode {
    MODES.lock().unwrap().as_ref().and_then(|m| m.get(&fd).copied()).unwrap_or(Mode::Standard)
}
fn mode_of(f: File) -> Mode {
    mode_of_number(unsafe { c::fileno(f) })
}
fn set_mode(fd: c_int, mode: Mode) {
    MODES.lock().unwrap().get_or_insert_default().insert(fd, mode);
}
/// Must be called before the file is closed.
fn take_mode(fd: c_int) {
    if let Some(modes) = MODES.lock().unwrap().as_mut() {
        modes.remove(&fd);
    }
}
fn default_mode() -> Mode {
    const O_BINARY: u32 = 0x8000;
    if FMODE.load(Relaxed) & O_BINARY != 0 { Mode::Binary } else { Mode::Text }
}
/// Splits the mode of fopen into the part that macOS knows and the translation.
fn parse_mode(mode: &str) -> (CString, Mode) {
    // Drop the Windows-only parts: "t", "c", "n", "S" and so on, and ", ccs=UTF-8".
    let mode = mode.split(',').next().unwrap_or("");
    let translation = match mode {
        m if m.contains('b') => Mode::Binary,
        m if m.contains('t') => Mode::Text,
        _ => default_mode(),
    };
    let native: String = mode.chars().filter(|ch| "rwa+bx".contains(*ch)).collect();
    (CString::new(native).unwrap(), translation)
}
/// Turns LF into CR LF for text files.
fn to_file_bytes(bytes: &[u8], mode: Mode) -> Cow<'_, [u8]> {
    if mode != Mode::Text || !bytes.contains(&b'\n') {
        return bytes.into();
    }
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 16);
    for &b in bytes {
        if b == b'\n' {
            out.push(b'\r');
        }
        out.push(b);
    }
    out.into()
}

unsafe fn read_byte(f: File, mode: Mode) -> Option<u8> {
    let b = u8::try_from(c::fgetc(f)).ok()?;
    if b == b'\r' && mode == Mode::Text {
        match c::fgetc(f) {
            10 => return Some(b'\n'),
            next => c::ungetc(next, f), // does nothing at the end of the file
        };
    }
    Some(b)
}
/// Returns false on failure, with errno set.
unsafe fn write_bytes(f: File, bytes: &[u8]) -> bool {
    let data = to_file_bytes(bytes, mode_of(f));
    let ok = c::fwrite(data.as_ptr() as *const c_void, 1, data.len(), f) == data.len();
    if !ok {
        copy_errno();
    }
    ok
}

unsafe extern "win64" fn fclose(f: File) -> c_int {
    take_mode(c::fileno(f));
    stream::forget(f);
    let result = c::fclose(f);
    if result != 0 {
        copy_errno();
    }
    result
}
unsafe extern "win64" fn fread(p: *mut u8, size: usize, n: usize, f: File) -> usize {
    let mode = mode_of(f);
    if mode != Mode::Text || size == 0 {
        return c::fread(p as Ptr, size, n, f);
    }
    let total = size.saturating_mul(n);
    let mut got = 0;
    while got < total {
        let Some(b) = read_byte(f, mode) else { break };
        *p.add(got) = b;
        got += 1;
    }
    got / size
}
unsafe extern "win64" fn fwrite(p: *const u8, size: usize, n: usize, f: File) -> usize {
    if size == 0 || n == 0 {
        return 0;
    }
    let f = stream(f);
    if mode_of(f) != Mode::Text {
        return c::fwrite(p as *const c_void, size, n, f);
    }
    if write_bytes(f, std::slice::from_raw_parts(p, size * n)) { n } else { 0 }
}
unsafe extern "win64" fn fgets(p: *mut u8, n: c_int, f: File) -> *mut u8 {
    let mode = mode_of(f);
    let mut len = 0;
    while len + 1 < n.max(0) as usize {
        let Some(b) = read_byte(f, mode) else { break };
        *p.add(len) = b;
        len += 1;
        if b == b'\n' {
            break;
        }
    }
    if len == 0 && n != 1 {
        return std::ptr::null_mut();
    }
    *p.add(len) = 0;
    p
}
/// Reads one character as (bytes in the file, UTF-16 units).
/// Binary files hold UTF-16, others hold UTF-8.
unsafe fn read_wide(f: File, mode: Mode) -> Option<(Vec<u8>, Vec<u16>)> {
    let first = read_byte(f, mode)?;
    let len = match first {
        _ if mode == Mode::Binary => 2,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    };
    let mut bytes = vec![first];
    while bytes.len() < len {
        let Some(b) = read_byte(f, mode) else { break };
        bytes.push(b);
    }
    let units = match (mode, &bytes[..]) {
        (Mode::Binary, [a, b]) => vec![u16::from_le_bytes([*a, *b])],
        (Mode::Binary, _) => return None, // half a character
        _ => wide_units(&bytes),
    };
    Some((bytes, units))
}
unsafe extern "win64" fn fgetws(p: *mut u16, n: c_int, f: File) -> *mut u16 {
    let mode = mode_of(f);
    let room = usize::try_from(n - 1).unwrap_or(0);
    let mut units: Vec<u16> = Vec::new();
    while units.len() < room && units.last() != Some(&10) {
        let Some((bytes, next)) = read_wide(f, mode) else { break };
        if units.len() + next.len() > room {
            for b in bytes.into_iter().rev() {
                c::ungetc(b.into(), f);
            }
            break;
        }
        units.extend(next);
    }
    if units.is_empty() {
        return std::ptr::null_mut();
    }
    units.push(0);
    std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
    p
}
const WEOF: u16 = 0xffff;
/// A character that needs two units becomes U+FFFD, as there is no place for the second one.
unsafe extern "win64" fn fgetwc(f: File) -> u16 {
    match read_wide(f, mode_of(f)) {
        Some((_, units)) => if let [unit] = units[..] { unit } else { 0xfffd },
        None => WEOF,
    }
}
unsafe extern "win64" fn getwc(f: File) -> u16 {
    fgetwc(f)
}
unsafe extern "win64" fn ungetwc(unit: u16, f: File) -> u16 {
    if unit == WEOF {
        return WEOF;
    }
    for b in wide_to_bytes(&[unit], mode_of(f)).into_iter().rev() {
        c::ungetc(b.into(), f);
    }
    unit
}
fn wide_to_bytes(units: &[u16], mode: Mode) -> Vec<u8> {
    match mode {
        Mode::Binary => units.iter().flat_map(|u| u.to_le_bytes()).collect(),
        _ => String::from_utf16_lossy(units).into_bytes(),
    }
}
unsafe extern "win64" fn fputwc(unit: u16, f: File) -> u16 {
    if write_bytes(f, &wide_to_bytes(&[unit], mode_of(f))) { unit } else { WEOF }
}
unsafe extern "win64" fn putwc(unit: u16, f: File) -> u16 {
    fputwc(unit, f)
}
unsafe extern "win64" fn fputws(s: *const u16, f: File) -> c_int {
    let units: Vec<u16> = units_w(s).unwrap_or_default();
    if write_bytes(f, &wide_to_bytes(&units, mode_of(f))) { 0 } else { -1 }
}
unsafe extern "win64" fn fputs(s: Str, f: File) -> c_int {
    if write_bytes(stream(f), CStr::from_ptr(s).to_bytes()) { 0 } else { -1 }
}
unsafe extern "win64" fn puts(s: Str) -> c_int {
    if write_bytes(c::__stdoutp, &[CStr::from_ptr(s).to_bytes(), b"\n"].concat()) { 0 } else { -1 }
}
unsafe extern "win64" fn fgetc(f: File) -> c_int {
    read_byte(f, mode_of(f)).map_or(-1, c_int::from)
}
unsafe extern "win64" fn getc(f: File) -> c_int {
    fgetc(f)
}
unsafe extern "win64" fn getchar() -> c_int {
    fgetc(c::__stdinp)
}
unsafe extern "win64" fn fputc(ch: c_int, f: File) -> c_int {
    if write_bytes(stream(f), &[ch as u8]) { ch as u8 as c_int } else { -1 }
}
unsafe extern "win64" fn putc(ch: c_int, f: File) -> c_int {
    fputc(ch, f)
}
unsafe extern "win64" fn putchar(ch: c_int) -> c_int {
    fputc(ch, c::__stdoutp)
}

fn open_file(path: &str, mode: &str) -> File {
    let Some(path) = unix_path(path) else {
        set_errno(2); // ENOENT
        return File::null();
    };
    let (native, translation) = parse_mode(mode);
    let f = unsafe { c::fopen(path.as_ptr(), native.as_ptr()) };
    if f.is_null() {
        copy_errno();
    } else {
        set_mode(unsafe { c::fileno(f) }, translation);
    }
    f
}
unsafe extern "win64" fn fopen(path: Str, mode: Str) -> File {
    open_file(&str_a(path), &str_a(mode))
}
unsafe extern "win64" fn _wfopen(path: *const u16, mode: *const u16) -> File {
    open_file(&str_w(path), &str_w(mode))
}
unsafe extern "win64" fn fopen_s(out: *mut File, path: Str, mode: Str) -> c_int {
    if out.is_null() || path.is_null() || mode.is_null() {
        set_errno(EINVAL);
        return EINVAL;
    }
    *out = fopen(path, mode);
    if (*out).is_null() { errno() } else { 0 }
}

unsafe extern "win64" fn _fseeki64(f: File, offset: i64, whence: c_int) -> c_int {
    let result = c::fseeko(f, offset, whence);
    if result != 0 {
        copy_errno();
    }
    result
}
unsafe extern "win64" fn _ftelli64(f: File) -> i64 {
    let result = c::ftello(f);
    if result < 0 {
        copy_errno();
    }
    result
}
// `long` is 32 bits on Windows.
unsafe extern "win64" fn fseek(f: File, offset: i32, whence: c_int) -> c_int {
    _fseeki64(f, offset.into(), whence)
}
unsafe extern "win64" fn ftell(f: File) -> i32 {
    i32::try_from(_ftelli64(f)).unwrap_or_else(|_| {
        set_errno(EINVAL);
        -1
    })
}

unsafe extern "win64" fn setvbuf(f: File, buf: Ptr, mode: c_int, n: usize) -> c_int {
    let mode = match mode {
        0x00 | 0x40 => 0, // Windows treats line buffering as full buffering
        0x04 => 2,        // _IONBF
        _ => {
            set_errno(EINVAL);
            return -1;
        }
    };
    c::setvbuf(f, buf, mode, n)
}
unsafe extern "win64" fn setbuf(f: File, buf: Ptr) {
    setvbuf(f, buf, if buf.is_null() { 0x04 } else { 0 }, 512);
}
unsafe extern "win64" fn _lock_file(f: File) {
    c::flockfile(f)
}
unsafe extern "win64" fn _unlock_file(f: File) {
    c::funlockfile(f)
}
unsafe extern "win64" fn _fileno(f: File) -> c_int {
    c::fileno(f)
}
unsafe extern "win64" fn _isatty(fd: c_int) -> c_int {
    c::isatty(fd)
}

fn io_status(result: std::io::Result<()>) -> c_int {
    match result {
        Ok(()) => 0,
        Err(e) => {
            // Errors without a code are made up by Rust, for example for a bad path.
            unsafe { *c::__error() = e.raw_os_error().unwrap_or(EINVAL) };
            copy_errno();
            -1
        }
    }
}
fn std_path(path: &str) -> std::path::PathBuf {
    // A drive that does not exist becomes an empty path, so the call fails with ENOENT.
    unix_path(path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default().into()
}
unsafe extern "win64" fn remove(path: Str) -> c_int {
    io_status(std::fs::remove_file(std_path(&str_a(path))))
}
unsafe extern "win64" fn _unlink(path: Str) -> c_int {
    remove(path)
}
unsafe extern "win64" fn unlink(path: Str) -> c_int {
    remove(path)
}
/// Unlike on macOS, an existing target is an error.
unsafe extern "win64" fn rename(from: Str, to: Str) -> c_int {
    let to = std_path(&str_a(to));
    if to.exists() {
        set_errno(17); // EEXIST
        return -1;
    }
    io_status(std::fs::rename(std_path(&str_a(from)), to))
}

// --- printf ---

unsafe fn units_a(p: *const u8) -> Option<Vec<u16>> {
    if p.is_null() {
        return None;
    }
    Some(CStr::from_ptr(p as Str).to_bytes().iter().map(|&b| b.into()).collect())
}
unsafe fn units_w(p: *const u16) -> Option<Vec<u16>> {
    if p.is_null() {
        return None;
    }
    Some((0..).map(|i| *p.add(i)).take_while(|&u| u != 0).collect())
}

/// Formats, or reports an invalid parameter.
unsafe fn formatted(options: u64, fmt: Option<Vec<u16>>, wide: bool, args: *const u64) -> Option<Vec<u16>> {
    let out = fmt.and_then(|fmt| format::format(options, &fmt, wide, VaList(args)));
    if out.is_none() {
        invalid_parameter();
    }
    out
}
unsafe fn write_units(f: File, units: &[u16], wide: bool) -> c_int {
    if f.is_null() {
        invalid_parameter();
        return -1;
    }
    let bytes: Vec<u8> = if !wide {
        units.iter().map(|&u| u as u8).collect()
    } else {
        wide_to_bytes(units, mode_of(f))
    };
    if write_bytes(f, &bytes) { units.len() as c_int } else { -1 }
}
unsafe extern "win64" fn __stdio_common_vfprintf(options: u64, f: File, fmt: *const u8, _locale: usize, args: *const u64) -> c_int {
    match formatted(options, units_a(fmt), false, args) {
        Some(out) => write_units(stream(f), &out, false),
        None => -1,
    }
}
unsafe extern "win64" fn __stdio_common_vfwprintf(options: u64, f: File, fmt: *const u16, _locale: usize, args: *const u64) -> c_int {
    match formatted(options, units_w(fmt), true, args) {
        Some(out) => write_units(stream(f), &out, true),
        None => -1,
    }
}

/// Stores the result of the sprintf family. `cast` converts a unit to a character of the buffer.
unsafe fn store<T>(options: u64, buf: *mut T, size: usize, out: &[u16], cast: fn(u16) -> T) -> c_int {
    let len = out.len();
    if buf.is_null() {
        return if size == 0 { len as c_int } else { -1 };
    }
    for (i, &u) in out.iter().take(size).enumerate() {
        buf.add(i).write_unaligned(cast(u));
    }
    if len < size {
        buf.add(len).write_unaligned(cast(0));
        return len as c_int;
    }
    if options & format::LEGACY_VSPRINTF != 0 {
        // _snprintf: a full buffer is not terminated.
        return if len == size { len as c_int } else { -1 };
    }
    if size > 0 {
        buf.add(size - 1).write_unaligned(cast(0));
    }
    match (options & format::STANDARD_SNPRINTF != 0, size) {
        (true, _) => len as c_int, // the length it needed
        (false, 0) => -1,
        (false, _) => -2,
    }
}
unsafe extern "win64" fn __stdio_common_vsprintf(
    options: u64, buf: *mut u8, size: usize, fmt: *const u8, _locale: usize, args: *const u64,
) -> c_int {
    match formatted(options, units_a(fmt), false, args) {
        Some(out) => store(options, buf, size, &out, |u| u as u8),
        None => -1,
    }
}
unsafe extern "win64" fn __stdio_common_vswprintf(
    options: u64, buf: *mut u16, size: usize, fmt: *const u16, _locale: usize, args: *const u64,
) -> c_int {
    match formatted(options, units_w(fmt), true, args) {
        Some(out) => store(options, buf, size, &out, |u| u),
        None => -1,
    }
}
unsafe extern "win64" fn __stdio_common_vsprintf_s(
    options: u64, buf: *mut u8, size: usize, fmt: *const u8, locale: usize, args: *const u64,
) -> c_int {
    __stdio_common_vsnprintf_s(options, buf, size, usize::MAX - 1, fmt, locale, args)
}
unsafe extern "win64" fn __stdio_common_vsnprintf_s(
    options: u64, buf: *mut u8, size: usize, max: usize, fmt: *const u8, _locale: usize, args: *const u64,
) -> c_int {
    store_checked(buf, size, max, || formatted(options, units_a(fmt), false, args), |u| u as u8)
}
unsafe extern "win64" fn __stdio_common_vsnwprintf_s(
    options: u64, buf: *mut u16, size: usize, max: usize, fmt: *const u16, _locale: usize, args: *const u64,
) -> c_int {
    store_checked(buf, size, max, || formatted(options, units_w(fmt), true, args), |u| u)
}
/// `max` is the most characters to store. usize::MAX (_TRUNCATE) means "as many as fit".
unsafe fn store_checked<T>(
    buf: *mut T, size: usize, max: usize, text: impl FnOnce() -> Option<Vec<u16>>, cast: fn(u16) -> T,
) -> c_int {
    if buf.is_null() || size == 0 {
        invalid_parameter();
        return -1;
    }
    let Some(out) = text() else {
        buf.write(cast(0));
        return -1;
    };
    let mut n = out.len().min(max);
    if n >= size {
        if max != usize::MAX {
            buf.write(cast(0));
            invalid_parameter();
            set_errno(ERANGE);
            return -1;
        }
        n = size - 1;
    }
    for (i, &u) in out[..n].iter().enumerate() {
        buf.add(i).write(cast(u));
    }
    buf.add(n).write(cast(0));
    if n == out.len() { n as c_int } else { -1 }
}

// --- scanf ---

unsafe extern "win64" fn __stdio_common_vsscanf(
    options: u64, buf: *const u8, size: usize, fmt: Str, _locale: usize, args: *const u64,
) -> c_int {
    scan::scan(options, &mut Input::new(Source::Memory(buf, size)), CStr::from_ptr(fmt).to_bytes(), VaList(args))
}
/// Works on UTF-8, so widths count bytes.
unsafe extern "win64" fn __stdio_common_vswscanf(
    options: u64, buf: *const u16, size: usize, fmt: *const u16, _locale: usize, args: *const u64,
) -> c_int {
    let len = (0..size).take_while(|&i| *buf.add(i) != 0).count();
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(buf, len));
    let source = Source::Memory(text.as_ptr(), text.len());
    scan::scan(options | scan::WIDE, &mut Input::new(source), str_w(fmt).as_bytes(), VaList(args))
}
unsafe extern "win64" fn __stdio_common_vfscanf(options: u64, f: File, fmt: Str, _locale: usize, args: *const u64) -> c_int {
    scan::scan(options, &mut Input::new(Source::File(f)), CStr::from_ptr(fmt).to_bytes(), VaList(args))
}

// --- Strings ---

unsafe extern "win64" fn _strdup(s: Str) -> *mut c_char {
    if s.is_null() { std::ptr::null_mut() } else { c::strdup(s) }
}
unsafe extern "win64" fn _stricmp(a: Str, b: Str) -> c_int {
    c::strcasecmp(a, b)
}
unsafe extern "win64" fn _strnicmp(a: Str, b: Str, n: usize) -> c_int {
    c::strncasecmp(a, b, n)
}

unsafe extern "win64" fn strtok(s: *mut c_char, set: Str) -> *mut c_char {
    thread_local! {
        static NEXT: Cell<*mut c_char> = const { Cell::new(std::ptr::null_mut()) };
    }
    if s.is_null() && NEXT.get().is_null() {
        return std::ptr::null_mut();
    }
    NEXT.with(|next| c::strtok_r(s, set, next.as_ptr()))
}

// wchar_t is 16 bits on Windows and 32 bits on macOS, so these cannot be forwarded.
unsafe extern "win64" fn wcslen(s: *const u16) -> usize {
    (0..).take_while(|&i| *s.add(i) != 0).count()
}
unsafe extern "win64" fn wcscmp(a: *const u16, b: *const u16) -> c_int {
    let mut i = 0;
    while *a.add(i) != 0 && *a.add(i) == *b.add(i) {
        i += 1;
    }
    (*a.add(i)).cmp(&*b.add(i)) as c_int
}
unsafe extern "win64" fn wcscpy(d: *mut u16, s: *const u16) -> *mut u16 {
    std::ptr::copy_nonoverlapping(s, d, wcslen(s) + 1);
    d
}
unsafe extern "win64" fn wcscat(d: *mut u16, s: *const u16) -> *mut u16 {
    wcscpy(d.add(wcslen(d)), s);
    d
}
unsafe extern "win64" fn wcschr(s: *const u16, ch: u16) -> *const u16 {
    // The terminator can be searched for too.
    (0..=wcslen(s)).map(|i| s.add(i)).find(|p| **p == ch).unwrap_or(std::ptr::null())
}
unsafe extern "win64" fn wcsstr(s: *const u16, t: *const u16) -> *const u16 {
    let text = std::slice::from_raw_parts(s, wcslen(s));
    let part = std::slice::from_raw_parts(t, wcslen(t));
    if part.is_empty() {
        return s;
    }
    text.windows(part.len()).position(|w| w == part).map_or(std::ptr::null(), |i| s.add(i))
}
/// Compares up to `n` units, each changed by `f` first.
unsafe fn compare_wide(a: *const u16, b: *const u16, n: usize, f: fn(u16) -> u16) -> c_int {
    for i in 0..n {
        let (x, y) = (f(*a.add(i)), f(*b.add(i)));
        if x != y || x == 0 {
            return c_int::from(x) - c_int::from(y);
        }
    }
    0
}
/// Letters outside of the basic plane keep their case.
fn lower_wide(unit: u16) -> u16 {
    let mut lower = char::from_u32(unit.into()).into_iter().flat_map(char::to_lowercase);
    match (lower.next(), lower.next()) {
        (Some(c), None) => u16::try_from(u32::from(c)).unwrap_or(unit),
        _ => unit,
    }
}
unsafe extern "win64" fn wcsncmp(a: *const u16, b: *const u16, n: usize) -> c_int {
    compare_wide(a, b, n, |u| u)
}
unsafe extern "win64" fn _wcsicmp(a: *const u16, b: *const u16) -> c_int {
    compare_wide(a, b, usize::MAX, lower_wide)
}
unsafe extern "win64" fn _wcsnicmp(a: *const u16, b: *const u16, n: usize) -> c_int {
    compare_wide(a, b, n, lower_wide)
}

/// The length of the first UTF-8 character. -1 is an error and -2 means that it is cut off.
unsafe extern "win64" fn mbrlen(s: *const u8, n: usize, _state: usize) -> usize {
    const INVALID: usize = usize::MAX;
    const INCOMPLETE: usize = usize::MAX - 1;
    if s.is_null() {
        return 0;
    }
    for len in 1..=n.min(4) {
        match std::str::from_utf8(std::slice::from_raw_parts(s, len)) {
            Ok("\0") => return 0,
            Ok(_) => return len,
            Err(e) if e.error_len().is_some() => {
                set_errno(42); // EILSEQ
                return INVALID;
            }
            Err(_) => {}
        }
    }
    INCOMPLETE
}

unsafe fn change_bytes(s: *mut u8, f: fn(&mut [u8])) -> *mut u8 {
    f(std::slice::from_raw_parts_mut(s, CStr::from_ptr(s as Str).count_bytes()));
    s
}
unsafe extern "win64" fn _strlwr(s: *mut u8) -> *mut u8 {
    change_bytes(s, <[u8]>::make_ascii_lowercase)
}
unsafe extern "win64" fn _strupr(s: *mut u8) -> *mut u8 {
    change_bytes(s, <[u8]>::make_ascii_uppercase)
}
unsafe extern "win64" fn _strrev(s: *mut u8) -> *mut u8 {
    change_bytes(s, <[u8]>::reverse)
}

/// Writes a number in base 2 to 36.
unsafe fn write_number(mut value: u64, negative: bool, out: *mut u8, base: c_int) -> *mut u8 {
    if !(2..=36).contains(&base) {
        *out = 0;
        set_errno(EINVAL);
        return out;
    }
    let mut text = Vec::new();
    loop {
        text.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(value % base as u64) as usize]);
        value /= base as u64;
        if value == 0 {
            break;
        }
    }
    if negative {
        text.push(b'-');
    }
    text.reverse();
    text.push(0);
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    out
}
/// Only decimal numbers have a sign.
unsafe extern "win64" fn _itoa(value: i32, out: *mut u8, base: c_int) -> *mut u8 {
    let negative = base == 10 && value < 0;
    let magnitude = if negative { value.unsigned_abs() } else { value as u32 };
    write_number(magnitude.into(), negative, out, base)
}
unsafe extern "win64" fn _ltoa(value: i32, out: *mut u8, base: c_int) -> *mut u8 {
    _itoa(value, out, base)
}
unsafe extern "win64" fn _ultoa(value: u32, out: *mut u8, base: c_int) -> *mut u8 {
    write_number(value.into(), false, out, base)
}
unsafe extern "win64" fn _i64toa(value: i64, out: *mut u8, base: c_int) -> *mut u8 {
    let negative = base == 10 && value < 0;
    write_number(if negative { value.unsigned_abs() } else { value as u64 }, negative, out, base)
}
unsafe extern "win64" fn _ui64toa(value: u64, out: *mut u8, base: c_int) -> *mut u8 {
    write_number(value, false, out, base)
}
/// `long` has 32 bits on Windows.
unsafe extern "win64" fn lround(x: f64) -> i32 {
    x.round() as i64 as i32
}
unsafe extern "win64" fn lroundf(x: f32) -> i32 {
    x.round() as i64 as i32
}

// --- Numbers ---

unsafe extern "win64" fn strtoll(s: Str, end: *mut *mut c_char, base: c_int) -> i64 {
    *c::__error() = 0;
    let v = c::strtoll(s, end, base);
    if *c::__error() != 0 {
        copy_errno();
    }
    v
}
unsafe extern "win64" fn strtoull(s: Str, end: *mut *mut c_char, base: c_int) -> u64 {
    *c::__error() = 0;
    let v = c::strtoull(s, end, base);
    if *c::__error() != 0 {
        copy_errno();
    }
    v
}
unsafe extern "win64" fn _strtoi64(s: Str, end: *mut *mut c_char, base: c_int) -> i64 {
    strtoll(s, end, base)
}
unsafe extern "win64" fn _strtoui64(s: Str, end: *mut *mut c_char, base: c_int) -> u64 {
    strtoull(s, end, base)
}
unsafe extern "win64" fn strtol(s: Str, end: *mut *mut c_char, base: c_int) -> i32 {
    let v = strtoll(s, end, base);
    let clamped = v.clamp(i32::MIN.into(), i32::MAX.into());
    if v != clamped {
        set_errno(ERANGE);
    }
    clamped as i32
}
unsafe extern "win64" fn strtoul(s: Str, end: *mut *mut c_char, base: c_int) -> u32 {
    // "-1" is valid and wraps to the largest value, so check the magnitude.
    let v = strtoull(s, end, base);
    if u32::try_from(v).is_ok() || u32::try_from(v.wrapping_neg()).is_ok() {
        return v as u32;
    }
    set_errno(ERANGE);
    u32::MAX
}
unsafe extern "win64" fn atoi(s: Str) -> c_int {
    strtol(s, std::ptr::null_mut(), 10)
}
unsafe extern "win64" fn atol(s: Str) -> i32 {
    strtol(s, std::ptr::null_mut(), 10)
}
unsafe extern "win64" fn atoll(s: Str) -> i64 {
    strtoll(s, std::ptr::null_mut(), 10)
}
unsafe extern "win64" fn _atoi64(s: Str) -> i64 {
    strtoll(s, std::ptr::null_mut(), 10)
}
unsafe extern "win64" fn strtod(s: Str, end: *mut *mut c_char) -> f64 {
    *c::__error() = 0;
    let v = c::strtod(s, end);
    if *c::__error() != 0 {
        copy_errno();
    }
    v
}
unsafe extern "win64" fn strtof(s: Str, end: *mut *mut c_char) -> f32 {
    *c::__error() = 0;
    let v = c::strtof(s, end);
    if *c::__error() != 0 {
        copy_errno();
    }
    v
}

unsafe extern "win64" fn abs(v: c_int) -> c_int {
    v.wrapping_abs()
}
unsafe extern "win64" fn labs(v: i32) -> i32 {
    v.wrapping_abs()
}
unsafe extern "win64" fn llabs(v: i64) -> i64 {
    v.wrapping_abs()
}
unsafe extern "win64" fn _abs64(v: i64) -> i64 {
    v.wrapping_abs()
}

// The same sequence as on Windows, separate for each thread: some programs depend on it.
thread_local! {
    static RAND_STATE: Cell<u32> = const { Cell::new(1) };
}
unsafe extern "win64" fn srand(seed: u32) {
    RAND_STATE.set(seed);
}
unsafe extern "win64" fn rand() -> c_int {
    let next = RAND_STATE.get().wrapping_mul(214_013).wrapping_add(2_531_011);
    RAND_STATE.set(next);
    (next >> 16 & 0x7fff) as c_int
}

unsafe extern "win64" fn rand_s(out: *mut u32) -> c_int {
    extern "C" {
        fn arc4random() -> u32;
    }
    if out.is_null() {
        set_errno(EINVAL);
        return EINVAL;
    }
    *out = arc4random();
    0
}

/// Merge sort. It stays within bounds even if the comparison function is inconsistent.
unsafe extern "win64" fn qsort(base: *mut u8, n: usize, size: usize, compare: Compare) {
    let Some(bytes) = n.checked_mul(size).filter(|&b| b > 0 && n > 1) else { return };
    let temp = c::malloc(bytes) as *mut u8;
    if temp.is_null() {
        return set_errno(12); // ENOMEM
    }
    let (mut from, mut to) = (base, temp);
    let mut run = 1;
    while run < n {
        for start in (0..n).step_by(run * 2) {
            let middle = (start + run).min(n);
            let end = (start + run * 2).min(n);
            let (mut a, mut b) = (start, middle);
            for i in start..end {
                let first = b >= end
                    || (a < middle && compare(from.add(a * size) as _, from.add(b * size) as _) <= 0);
                let next = if first { &mut a } else { &mut b };
                std::ptr::copy_nonoverlapping(from.add(*next * size), to.add(i * size), size);
                *next += 1;
            }
        }
        std::mem::swap(&mut from, &mut to);
        run *= 2;
    }
    if from != base {
        std::ptr::copy_nonoverlapping(from, base, bytes);
    }
    c::free(temp as Ptr);
}
unsafe extern "win64" fn bsearch(key: *const c_void, base: *const u8, n: usize, size: usize, compare: Compare) -> *const u8 {
    let (mut low, mut high) = (0, n);
    while low < high {
        let middle = low + (high - low) / 2;
        let p = base.add(middle * size);
        match compare(key, p as *const c_void) {
            0 => return p,
            r if r < 0 => high = middle,
            _ => low = middle + 1,
        }
    }
    std::ptr::null()
}

// --- Time ---

/// The macOS `struct tm`. The Windows one is only the first nine fields.
#[repr(C)]
pub struct Tm {
    fields: [c_int; 9],
    gmtoff: c_long,
    zone: *const c_char,
}
/// Adds the time zone fields that a Windows `struct tm` lacks.
unsafe fn full_tm(t: *const [c_int; 9]) -> Tm {
    let mut tm = Tm { fields: *t, gmtoff: 0, zone: c"".as_ptr() };
    let mut copy = Tm { fields: *t, gmtoff: 0, zone: std::ptr::null() };
    if c::mktime(&mut copy) != -1 {
        (tm.gmtoff, tm.zone) = (copy.gmtoff, copy.zone);
    }
    tm
}
unsafe extern "win64" fn _time64(out: *mut i64) -> i64 {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_secs() as i64;
    if !out.is_null() {
        *out = now;
    }
    now
}
/// Milliseconds of real time since the first call, not processor time, as on Windows.
unsafe extern "win64" fn clock() -> i32 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as i32
}
/// Both functions share one result buffer for each thread.
type Convert = unsafe extern "C" fn(*const i64, *mut Tm) -> *mut Tm;
unsafe fn broken_down(t: *const i64, convert: Convert) -> *mut Tm {
    thread_local! {
        static RESULT: &'static RefCell<Tm> = lasting(RefCell::new(Tm { fields: [0; 9], gmtoff: 0, zone: std::ptr::null() }));
    }
    RESULT.with(|result| convert(t, result.as_ptr()))
}
unsafe extern "win64" fn _localtime64(t: *const i64) -> *mut Tm {
    broken_down(t, c::localtime_r)
}
unsafe extern "win64" fn _gmtime64(t: *const i64) -> *mut Tm {
    broken_down(t, c::gmtime_r)
}
unsafe extern "win64" fn _mktime64(t: *mut [c_int; 9]) -> i64 {
    let mut tm = Tm { fields: *t, gmtoff: 0, zone: std::ptr::null() };
    let result = c::mktime(&mut tm);
    if result != -1 {
        *t = tm.fields;
    }
    result
}
unsafe extern "win64" fn _difftime64(a: i64, b: i64) -> f64 {
    (a - b) as f64
}
unsafe extern "win64" fn strftime(buf: *mut c_char, n: usize, fmt: Str, t: *const [c_int; 9]) -> usize {
    c::strftime(buf, n, fmt, &full_tm(t))
}
unsafe extern "win64" fn wcsftime(buf: *mut u16, n: usize, fmt: *const u16, t: *const [c_int; 9]) -> usize {
    let fmt = CString::new(str_w(fmt)).unwrap_or_default();
    // Each unit needs at most 3 bytes.
    let mut text = vec![0u8; n.saturating_mul(3).min(1 << 16)];
    let len = c::strftime(text.as_mut_ptr() as *mut c_char, text.len(), fmt.as_ptr(), &full_tm(t));
    let units = wide_units(&text[..len]);
    if units.len() >= n {
        return 0;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), buf, units.len());
    *buf.add(units.len()) = 0;
    units.len()
}
