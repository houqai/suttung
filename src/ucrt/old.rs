//! What only the old msvcrt.dll has: variables in place of functions, times of 32 bits, `_findfirst`, the keyboard
//! of the console, and names without an underscore at the start.
use super::more::*;
use super::stream::{self, File, Record, AT_END, HAS_FAILED};
use super::*;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize};
use std::sync::LazyLock;

api! { lookup_here:
    __getmainargs __wgetmainargs __set_app_type __p__osver __p__winver __p__winmajor __p__winminor __p___initenv
    __p___winitenv __p__pgmptr __p___mb_cur_max __p__timezone __p__daylight __p__tzname __p__iob __p__pctype __p__mbctype
    __CppXcptFilter _set_error_mode _setmaxstdio _getmaxstdio _setmbcp _getmbcp _sleep _beep _seterrormode _heapmin
    _heapset _expand _resetstkoflw _abnormal_termination _set_SSE2_enable _fpreset _isctype isleadbyte
    _filbuf _flsbuf _flushall _fcloseall _getw _putw _fgetchar _fputchar _umask _creat _filelength _tell _eof _pipe
    gets fwprintf wprintf swscanf fscanf scanf fprintf_s printf_s fwprintf_s wprintf_s _snprintf_s _vsnprintf_s
    _vsnwprintf_s vwprintf vfwprintf vprintf_s vfprintf_s _vswprintf
    _splitpath _wsplitpath _makepath _wmakepath _getdrive _chdrive _getdcwd _wgetdcwd _searchenv _tempnam _mktemp
    _findfirst32 _findnext32 _wfindfirst32 _wfindnext32 _findclose _findfirst64 _findnext64 _wfindfirst64 _wfindnext64
    _findfirst64i32 _findnext64i32 _wfindfirst64i32 _wfindnext64i32 _stat32 _fstat32 _wstat32 _utime32 _utime64
    _time32 _localtime32 _gmtime32 _mktime32 _difftime32 _ctime32 _ftime32 _strdate _strtime
    _itow _ltow _ultow _i64tow _ui64tow _ecvt _fcvt _gcvt _swab _strset _strnset _wcsset _wcsnset _wcsrev _stricoll _wcsicoll
    _strncoll _strnicoll _wcsncoll _wcsnicoll _tolower _toupper __iscsym __iscsymf wcsspn wcscspn wctomb _wcserror
    _strerror _strlwr_s _strupr_s _wcslwr_s _wcsupr_s _lfind _lsearch _rotl _rotr _lrotl _lrotr _logb _chgsign _scalb _nextafter _cabs
    _j0 _j1 _jn _y0 _y1 _yn
    _getch _getche _ungetch _kbhit _putch _cprintf _cgets
}

pub fn lookup(name: &str) -> Option<usize> {
    if let Some(at) = variable(name) {
        return Some(at);
    }
    // `time_t` and the sizes of files had 32 bits at first. In programs of 64 bits only the sizes do.
    let same = match name {
        "time" | "localtime" | "gmtime" | "mktime" | "difftime" | "ctime" | "_ftime" | "_utime" | "utime" => {
            format!("_{}{}", name.trim_start_matches('_'), if narrow::is_on() { "32" } else { "64" })
        }
        "_stat" | "_fstat" | "_wstat" | "_findfirst" | "_findnext" | "_wfindfirst" | "_wfindnext" => {
            format!("{name}{}", if narrow::is_on() { "32" } else { "64i32" })
        }
        "_stati64" | "_fstati64" | "_wstati64" if !narrow::is_on() => name.replace("i64", "64"),
        "_stati64" => "_stat32i64".into(),
        "_strcmpi" | "strcmpi" | "strcasecmp" => "_stricmp".into(),
        "strncasecmp" => "_strnicmp".into(),
        "wcscmpi" => "_wcsicmp".into(),
        "_wcstok" | "_msize_debug" | "_swprintf" => name[1..].into(),
        "access" | "chdir" | "chmod" | "chsize" | "close" | "creat" | "dup" | "dup2" | "ecvt" | "eof" | "fcloseall" | "fcvt"
        | "fdopen" | "fgetchar" | "filelength" | "fileno" | "finite" | "flushall" | "fputchar" | "gcvt" | "getch" | "getche"
        | "getcwd" | "getpid" | "getw" | "isascii" | "isatty" | "itoa" | "j0" | "j1" | "jn" | "kbhit" | "lfind" | "lsearch"
        | "lseek" | "ltoa" | "memccpy" | "memicmp" | "mkdir" | "mktemp" | "open" | "putch" | "putenv" | "putw" | "read"
        | "rmdir" | "searchenv" | "setmode" | "sopen" | "strdup" | "stricmp" | "stricoll" | "strlwr" | "strnicmp"
        | "strnset" | "strrev" | "strset" | "strupr" | "swab" | "tell" | "tempnam" | "toascii" | "tzset" | "umask"
        | "ungetch" | "wcsdup" | "wcsicmp" | "wcsicoll" | "wcslwr" | "wcsnicmp" | "wcsnset" | "wcsrev" | "wcsset"
        | "wcsupr" | "write" | "y0" | "y1" | "yn" | "fpclass" => match name {
            "isascii" | "toascii" => format!("__{name}"),
            _ => format!("_{name}"),
        },
        _ => return lookup_here(name),
    };
    super::lookup(&same)
}

// --- Variables ---

/// Programs link with these directly, so the address of the variable stands in place of that of a function.
fn variable(name: &str) -> Option<usize> {
    const INFINITY: &f64 = &f64::INFINITY;
    static PROGRAM: LazyLock<[usize; 2]> = LazyLock::new(|| unsafe {
        // The first parameter is the path of the program.
        let first = |list: usize| if narrow::is_on() { *(list as *const u32) as usize } else { *(list as *const usize) };
        [first(*__p___argv()), first(*__p___wargv())]
    });
    static ZERO: AtomicUsize = AtomicUsize::new(0);
    static ONE: AtomicI32 = AtomicI32::new(1);
    Some(unsafe {
        match name {
            "_iob" => stream::old_streams(),
            "__argc" => __p___argc() as usize,
            "__argv" => __p___argv() as usize,
            "__wargv" => __p___wargv() as usize,
            "_environ" | "__initenv" => __p__environ() as usize,
            "_wenviron" | "__winitenv" => __p__wenviron() as usize,
            "_acmdln" => __p__acmdln() as usize,
            "_wcmdln" => __p__wcmdln() as usize,
            "_pgmptr" => &PROGRAM[0] as *const _ as usize,
            "_wpgmptr" => &PROGRAM[1] as *const _ as usize,
            "_fmode" => __p__fmode() as usize,
            "_commode" => __p__commode() as usize,
            "_HUGE" => INFINITY as *const f64 as usize,
            "_adjust_fdiv" | "_aexit_rtn" | "_dstbias" | "__lc_codepage" | "__lc_handle" | "__lc_collate_cp"
            | "__setlc_active" | "__unguarded_readlc_active" | "_crtDbgFlag" | "_crtBreakAlloc" => ZERO.as_ptr() as usize,
            "__mb_cur_max" => ONE.as_ptr() as usize,
            "_timezone" => __timezone() as usize,
            "_daylight" => __daylight() as usize,
            "_tzname" => __p__tzname() as usize,
            "_pctype" | "_pwctype" => __p__pctype() as usize,
            "_mbctype" => __p__mbctype() as usize,
            "_sys_nerr" => __sys_nerr() as usize,
            "_osver" => __p__osver() as usize,
            "_winver" => __p__winver() as usize,
            "_winmajor" => __p__winmajor() as usize,
            "_winminor" => __p__winminor() as usize,
            "_osplatform" => {
                static NT: u32 = 2;
                &raw const NT as usize
            }
            _ => return None,
        }
    })
}
/// Windows 10.
static VERSION: [u32; 4] = [19045, 0x0a00, 10, 0];
unsafe extern "win64" fn __p__osver() -> *const u32 {
    &VERSION[0]
}
unsafe extern "win64" fn __p__winver() -> *const u32 {
    &VERSION[1]
}
unsafe extern "win64" fn __p__winmajor() -> *const u32 {
    &VERSION[2]
}
unsafe extern "win64" fn __p__winminor() -> *const u32 {
    &VERSION[3]
}
unsafe extern "win64" fn __p___initenv() -> *const usize {
    __p__environ()
}
unsafe extern "win64" fn __p___winitenv() -> *const usize {
    __p__wenviron()
}
unsafe extern "win64" fn __p__pgmptr() -> usize {
    variable("_pgmptr").unwrap()
}
unsafe extern "win64" fn __p___mb_cur_max() -> usize {
    variable("__mb_cur_max").unwrap()
}
unsafe extern "win64" fn __p__timezone() -> *const i32 {
    __timezone()
}
unsafe extern "win64" fn __p__daylight() -> *const c_int {
    __daylight()
}
unsafe extern "win64" fn __p__tzname() -> *const usize {
    /// Copies, because programs of 32 bits cannot read the names of macOS, nor its pointers.
    static NAMES: LazyLock<[usize; 2]> = LazyLock::new(|| unsafe {
        let [a, b] = [0, 1].map(|i| c::strdup(*__tzname().add(i)) as usize);
        if narrow::is_on() { [a | b << 32, 0] } else { [a, b] }
    });
    NAMES.as_ptr()
}
unsafe extern "win64" fn __p__iob() -> usize {
    stream::old_streams()
}
unsafe extern "win64" fn __p__pctype() -> *const usize {
    static TABLE: LazyLock<usize> = LazyLock::new(|| unsafe { __pctype_func() as usize });
    &*TABLE
}
/// No byte starts a character of two bytes.
unsafe extern "win64" fn __p__mbctype() -> *const u8 {
    static NONE: [u8; 257] = [0; 257];
    NONE.as_ptr()
}

// --- Start and settings ---

unsafe extern "win64" fn __getmainargs(
    argc: *mut c_int, argv: *mut usize, environ: *mut usize, _wildcards: c_int, _mode: usize,
) -> c_int {
    (*argc, *argv, *environ) = (*__p___argc(), *__p___argv(), *__p__environ());
    0
}
unsafe extern "win64" fn __wgetmainargs(
    argc: *mut c_int, argv: *mut usize, environ: *mut usize, _wildcards: c_int, _mode: usize,
) -> c_int {
    (*argc, *argv, *environ) = (*__p___argc(), *__p___wargv(), *__p__wenviron());
    0
}
unsafe extern "win64" fn __set_app_type(_kind: c_int) {}
unsafe extern "win64" fn __CppXcptFilter(code: u32, pointers: usize) -> c_int {
    _XcptFilter(code, pointers)
}
unsafe extern "win64" fn _set_error_mode(_mode: c_int) -> c_int {
    0
}
static MOST_FILES: AtomicI32 = AtomicI32::new(512);
unsafe extern "win64" fn _setmaxstdio(n: c_int) -> c_int {
    if !(3..=8192).contains(&n) {
        return -1;
    }
    MOST_FILES.store(n, Relaxed);
    n
}
unsafe extern "win64" fn _getmaxstdio() -> c_int {
    MOST_FILES.load(Relaxed)
}
unsafe extern "win64" fn _setmbcp(_page: c_int) -> c_int {
    0
}
unsafe extern "win64" fn _getmbcp() -> c_int {
    0
}
unsafe extern "win64" fn _sleep(ms: u32) {
    let _blocking = crate::thread::Blocking::enter();
    std::thread::sleep(std::time::Duration::from_millis(ms.into()));
}
unsafe extern "win64" fn _beep(_frequency: u32, _ms: u32) {}
unsafe extern "win64" fn _seterrormode(_mode: c_int) {}
unsafe extern "win64" fn _heapmin() -> c_int {
    0
}
unsafe extern "win64" fn _heapset(_fill: u32) -> c_int {
    const OK: c_int = -2;
    OK
}
/// Makes a block larger only where it is.
unsafe extern "win64" fn _expand(p: Ptr, n: usize) -> Ptr {
    if n <= c::malloc_size(p) { p } else { std::ptr::null_mut() }
}
unsafe extern "win64" fn _resetstkoflw() -> c_int {
    1
}
unsafe extern "win64" fn _abnormal_termination() -> c_int {
    0
}
unsafe extern "win64" fn _set_SSE2_enable(_on: c_int) -> c_int {
    1
}
unsafe extern "win64" fn _fpreset() {}
unsafe extern "win64" fn _isctype(ch: c_int, mask: c_int) -> c_int {
    if !(-1..=255).contains(&ch) {
        return 0;
    }
    let classes = c_int::from(*__pctype_func().offset(ch as isize));
    // "Letter" follows from upper and lower case in the table.
    let letter = if classes & 3 != 0 { 0x100 } else { 0 };
    (classes | letter) & mask
}
unsafe extern "win64" fn isleadbyte(_ch: c_int) -> c_int {
    0
}

// --- Files ---

/// Macros of old compilers call this when a buffer is empty. Ours always are. They look at the flags after that.
unsafe extern "win64" fn _filbuf(record: *mut Record) -> c_int {
    let f = file_of(record);
    let ch = fgetc(f);
    if narrow::is_on() && ch == -1 {
        (*record).flags |= if feof(f) != 0 { AT_END } else { HAS_FAILED };
    }
    ch
}
unsafe extern "win64" fn _flsbuf(ch: c_int, record: *mut Record) -> c_int {
    fputc(ch, file_of(record))
}
fn file_of(record: *mut Record) -> File {
    use narrow::types::Translation;
    File::new(stream::Files::from_program(record as usize) as Ptr)
}
unsafe extern "win64" fn _flushall() -> c_int {
    fflush(File::null());
    3
}
unsafe extern "win64" fn _fcloseall() -> c_int {
    0
}
unsafe extern "win64" fn _getw(f: File) -> c_int {
    let mut value = 0;
    if fread(&raw mut value as *mut u8, 4, 1, f) == 1 { value } else { -1 }
}
unsafe extern "win64" fn _putw(value: c_int, f: File) -> c_int {
    if fwrite(&raw const value as *const u8, 4, 1, f) == 1 { value } else { -1 }
}
unsafe extern "win64" fn _fgetchar() -> c_int {
    getchar()
}
unsafe extern "win64" fn _fputchar(ch: c_int) -> c_int {
    putchar(ch)
}
unsafe extern "win64" fn _umask(mode: c_int) -> c_int {
    static MASK: AtomicI32 = AtomicI32::new(0);
    MASK.swap(mode, Relaxed)
}
unsafe extern "win64" fn _creat(path: Str, mode: c_int) -> c_int {
    const CREATE_EMPTY_FOR_BOTH: c_int = 0x302;
    files::_open(path, CREATE_EMPTY_FOR_BOTH, mode)
}
unsafe extern "win64" fn _filelength(fd: c_int) -> i32 {
    files::_filelengthi64(fd) as i32
}
unsafe extern "win64" fn _tell(fd: c_int) -> i32 {
    files::_telli64(fd) as i32
}
unsafe extern "win64" fn _eof(fd: c_int) -> c_int {
    let (at, len) = (files::_telli64(fd), files::_filelengthi64(fd));
    if at < 0 || len < 0 { -1 } else { (at >= len) as c_int }
}
unsafe extern "win64" fn _pipe(_ends: *mut c_int, _size: u32, _mode: c_int) -> c_int {
    set_errno(24); // EMFILE
    -1
}
/// Nobody can use this safely, but it exists.
unsafe extern "win64" fn gets(out: *mut u8) -> *mut u8 {
    let mut at = out;
    loop {
        match getchar() {
            -1 if at == out => return std::ptr::null_mut(),
            -1 | 10 => break,
            ch => {
                *at = ch as u8;
                at = at.add(1);
            }
        }
    }
    *at = 0;
    out
}

/// In wide formats of the old functions, %s stands for wide text too.
const WIDE: u64 = 4;
pub unsafe extern "win64" fn vfwprintf(f: File, fmt: *const u16, args: *const u64) -> c_int {
    __stdio_common_vfwprintf(WIDE, f, fmt, 0, args)
}
pub unsafe extern "win64" fn vwprintf(fmt: *const u16, args: *const u64) -> c_int {
    vfwprintf(stream::standard(1), fmt, args)
}
unsafe extern "win64" fn vfprintf_s(f: File, fmt: *const u8, args: *const u64) -> c_int {
    vfprintf(f, fmt, args)
}
unsafe extern "win64" fn vprintf_s(fmt: *const u8, args: *const u64) -> c_int {
    vprintf(fmt, args)
}
unsafe extern "win64" fn _vsnprintf_s(buf: *mut u8, size: usize, most: usize, fmt: *const u8, args: *const u64) -> c_int {
    __stdio_common_vsnprintf_s(0, buf, size, most, fmt, 0, args)
}
unsafe extern "win64" fn _vsnwprintf_s(buf: *mut u16, size: usize, most: usize, fmt: *const u16, args: *const u64) -> c_int {
    __stdio_common_vsnwprintf_s(WIDE, buf, size, most, fmt, 0, args)
}
unsafe extern "win64" fn _vswprintf(buf: *mut u16, fmt: *const u16, args: *const u64) -> c_int {
    _vsnwprintf(buf, usize::MAX >> 2, fmt, args)
}
unsafe extern "win64" fn vfscanf(f: File, fmt: Str, args: *const u64) -> c_int {
    __stdio_common_vfscanf(0, f, fmt, 0, args)
}
unsafe extern "win64" fn vscanf(fmt: Str, args: *const u64) -> c_int {
    vfscanf(stream::standard(0), fmt, args)
}
unsafe extern "win64" fn vswscanf(text: *const u16, fmt: *const u16, args: *const u64) -> c_int {
    __stdio_common_vswscanf(WIDE, text, usize::MAX, fmt, 0, args)
}
/// For programs of 32 bits: the function with a list, and how many parameters come before it.
pub fn with_list(name: &str) -> Option<(narrow::Slot, usize)> {
    Some(match name {
        "fwprintf" | "fwprintf_s" => (narrow::slot!(vfwprintf)?, 2),
        "wprintf" | "wprintf_s" => (narrow::slot!(vwprintf)?, 1),
        "fprintf_s" => (narrow::slot!(vfprintf_s)?, 2),
        "printf_s" | "_cprintf" => (narrow::slot!(vprintf_s)?, 1),
        "swscanf" => (narrow::slot!(vswscanf)?, 2),
        "fscanf" => (narrow::slot!(vfscanf)?, 2),
        "scanf" => (narrow::slot!(vscanf)?, 1),
        "_snprintf_s" => (narrow::slot!(_vsnprintf_s)?, 4),
        _ => return None,
    })
}
/// The same functions for programs of 64 bits. The parameters from registers go before the others.
macro_rules! listing {
    ($($name:ident after 1 => $f:ident;)* -- $($name2:ident after 2 => $f2:ident;)*) => {
        $(#[unsafe(naked)]
        unsafe extern "win64" fn $name(_fmt: *const u8) -> c_int {
            std::arch::naked_asm!("mov [rsp + 16], rdx", "mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea rdx, [rsp + 16]",
                "jmp {f}", f = sym $f)
        })*
        $(#[unsafe(naked)]
        unsafe extern "win64" fn $name2(_first: usize, _fmt: *const u8) -> c_int {
            std::arch::naked_asm!("mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea r8, [rsp + 24]", "jmp {f}", f = sym $f2)
        })*
    };
}
// parameters: none wprintf wprintf_s printf_s _cprintf scanf fwprintf fwprintf_s fprintf_s swscanf fscanf
listing! {
    wprintf after 1 => vwprintf;
    wprintf_s after 1 => vwprintf;
    printf_s after 1 => vprintf_s;
    _cprintf after 1 => vprintf_s;
    scanf after 1 => vscanf;
    --
    fwprintf after 2 => vfwprintf;
    fwprintf_s after 2 => vfwprintf;
    fprintf_s after 2 => vfprintf_s;
    swscanf after 2 => vswscanf;
    fscanf after 2 => vfscanf;
}
/// The list becomes the fifth argument, which has its place on the stack.
#[unsafe(naked)]
unsafe extern "win64" fn _snprintf_s(_buf: *mut u8, _size: usize, _most: usize, _fmt: *const u8) -> c_int {
    std::arch::naked_asm!(
        "lea rax, [rsp + 40]", "sub rsp, 56", "mov [rsp + 32], rax", "call {f}", "add rsp, 56", "ret", f = sym _vsnprintf_s
    )
}

// --- Paths and folders ---

const ROOM: usize = 260;
unsafe extern "win64" fn _splitpath(path: Str, drive: *mut u8, folder: *mut u8, name: *mut u8, extension: *mut u8) {
    _splitpath_s(path, drive, 3, folder, 256, name, 256, extension, 256);
}
unsafe extern "win64" fn _wsplitpath(path: *const u16, drive: *mut u16, folder: *mut u16, name: *mut u16, extension: *mut u16) {
    _wsplitpath_s(path, drive, 3, folder, 256, name, 256, extension, 256);
}
unsafe extern "win64" fn _wmakepath(
    out: *mut u16, drive: *const u16, folder: *const u16, name: *const u16, extension: *const u16,
) {
    _wmakepath_s(out, ROOM, drive, folder, name, extension);
}
unsafe extern "win64" fn _makepath(out: *mut u8, drive: Str, folder: Str, name: Str, extension: Str) {
    let parts = [drive, folder, name, extension].map(|p| wide_z(&if p.is_null() { String::new() } else { str_a(p) }));
    let mut path = [0u16; ROOM];
    _wmakepath(path.as_mut_ptr(), parts[0].as_ptr(), parts[1].as_ptr(), parts[2].as_ptr(), parts[3].as_ptr());
    give_text(&str_w(path.as_ptr()), out, ROOM);
}
unsafe fn give_text(text: &str, out: *mut u8, room: usize) -> bool {
    if text.len() >= room {
        return false;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    *out.add(text.len()) = 0;
    true
}
unsafe extern "win64" fn _getdrive() -> c_int {
    let mut path = [0u16; ROOM];
    if _wgetcwd(path.as_mut_ptr(), ROOM as c_int).is_null() {
        return 3;
    }
    c_int::from((path[0] as u8).to_ascii_uppercase()) - 64
}
unsafe extern "win64" fn _chdrive(drive: c_int) -> c_int {
    if drive == _getdrive() {
        return 0;
    }
    let root = format!("{}:\\", (64 + drive as u8) as char);
    _wchdir(wide_z(&root).as_ptr())
}
/// Only the current drive has a current folder here.
unsafe extern "win64" fn _getdcwd(_drive: c_int, out: *mut u8, room: c_int) -> *mut u8 {
    _getcwd(out, room)
}
unsafe extern "win64" fn _wgetdcwd(_drive: c_int, out: *mut u16, room: c_int) -> *mut u16 {
    _wgetcwd(out, room)
}
/// Looks for a file in the current folder and in those of a variable such as PATH.
unsafe extern "win64" fn _searchenv(name: Str, variable: Str, out: *mut u8) {
    let name = str_a(name);
    let list = getenv(variable);
    let folders = if list.is_null() { String::new() } else { str_a(list) };
    *out = 0;
    for folder in std::iter::once("").chain(folders.split(';').filter(|f| !f.is_empty())) {
        let path = if folder.is_empty() { name.clone() } else { format!("{}\\{name}", folder.trim_end_matches('\\')) };
        if crate::kernel32::files::std_path(&path).is_some_and(|p| p.is_file()) {
            give_text(&path, out, ROOM);
            return;
        }
    }
    set_errno(2); // ENOENT
}
unsafe extern "win64" fn _tempnam(folder: Str, prefix: Str) -> *mut c_char {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let folder = [c"TMP".as_ptr(), std::ptr::null()].into_iter().find_map(|name| {
        let given = if name.is_null() { folder } else { getenv(name) as Str };
        (!given.is_null() && crate::kernel32::files::std_path(&str_a(given)).is_some_and(|p| p.is_dir())).then(|| str_a(given))
    });
    let prefix = if prefix.is_null() { String::new() } else { str_a(prefix) };
    loop {
        let name = format!("{prefix}{}{}", std::process::id(), COUNT.fetch_add(1, Relaxed));
        let path = format!("{}\\{name}", folder.as_deref().unwrap_or("").trim_end_matches('\\'));
        if !crate::kernel32::files::std_path(&path).is_some_and(|p| p.exists()) {
            return CString::new(path).map_or(std::ptr::null_mut(), |p| c::strdup(p.as_ptr()));
        }
    }
}
/// Replaces six X at the end.
unsafe extern "win64" fn _mktemp(pattern: *mut u8) -> *mut u8 {
    let text = str_a(pattern as Str);
    let Some(start) = text.strip_suffix("XXXXXX") else {
        set_errno(EINVAL);
        return std::ptr::null_mut();
    };
    for letter in b'a'..=b'z' {
        let path = format!("{start}{}{:05}", letter as char, std::process::id() % 100_000);
        if !crate::kernel32::files::std_path(&path).is_some_and(|p| p.exists()) {
            give_text(&path, pattern, text.len() + 1);
            return pattern;
        }
    }
    std::ptr::null_mut()
}

// --- Searching files ---

/// `WIN32_FIND_DATAW`, as far as it counts here.
#[repr(C)]
struct Found {
    attributes: u32,
    times: [u32; 6],
    size_high: u32,
    size_low: u32,
    reserved: [u32; 2],
    name: [u16; 260],
    rest: [u16; 24],
}
unsafe fn find(path: Option<&str>, search: isize) -> Option<(isize, Found)> {
    let mut found = std::mem::zeroed::<Found>();
    let out = &raw mut found as *mut u8;
    const NONE: isize = -1;
    let result = match path {
        Some(path) => {
            let handle = crate::kernel32::files::FindFirstFileW(wide_z(path).as_ptr(), out) as isize;
            if handle == NONE { None } else { Some(handle) }
        }
        None => (crate::kernel32::files::FindNextFileW(search as usize, out) != 0).then_some(search),
    };
    if result.is_none() {
        set_errno(2); // ENOENT
    }
    Some((result?, found))
}
impl Found {
    fn time(&self, i: usize) -> i64 {
        const UNTIL_1970: u64 = 11_644_473_600;
        let time = u64::from(self.times[i * 2]) | u64::from(self.times[i * 2 + 1]) << 32;
        if time == 0 { -1 } else { (time / 10_000_000) as i64 - UNTIL_1970 as i64 }
    }
    fn attributes(&self) -> u32 {
        const NORMAL: u32 = 0x80;
        if self.attributes == NORMAL { 0 } else { self.attributes }
    }
    /// The fields before the name. Times and sizes have 32 or 64 bits.
    unsafe fn put(&self, out: *mut u8, long_times: bool, long_size: bool) -> *mut u8 {
        let mut at = out as *mut u32;
        *at = self.attributes();
        at = at.add(1);
        if long_times {
            at = at.add(1); // for the alignment
        }
        for i in 0..3 {
            if long_times {
                (at as *mut i64).write_unaligned(self.time(i));
                at = at.add(2);
            } else {
                *at = self.time(i) as u32;
                at = at.add(1);
            }
        }
        *at = self.size_low;
        at = at.add(1);
        if long_size {
            *at = self.size_high;
            at = at.add(1);
        }
        at as *mut u8
    }
    unsafe fn put_a(&self, out: *mut u8, long_times: bool, long_size: bool) {
        let name = self.put(out, long_times, long_size);
        give_text(&str_w(self.name.as_ptr()), name, ROOM);
    }
    unsafe fn put_w(&self, out: *mut u8, long_times: bool, long_size: bool) {
        let name = self.put(out, long_times, long_size) as *mut u16;
        std::ptr::copy_nonoverlapping(self.name.as_ptr(), name, ROOM);
    }
}
macro_rules! searches {
    ($($first:ident $next:ident $put:ident($text:ident: $of:ty) $times:literal $size:literal;)*) => { $(
        unsafe extern "win64" fn $first(path: *const $of, out: *mut u8) -> isize {
            let Some((search, found)) = find(Some(&$text(path)), 0) else { return -1 };
            found.$put(out, $times, $size);
            search
        }
        unsafe extern "win64" fn $next(search: isize, out: *mut u8) -> c_int {
            let Some((_, found)) = find(None, search) else { return -1 };
            found.$put(out, $times, $size);
            0
        }
    )* };
}
// parameters: 2 _findfirst32 _findnext32 _wfindfirst32 _wfindnext32 _findfirst64 _findnext64 _wfindfirst64 _wfindnext64
// parameters: 2 _findfirst64i32 _findnext64i32 _wfindfirst64i32 _wfindnext64i32
searches! {
    _findfirst32 _findnext32 put_a(str_a: c_char) false false;
    _wfindfirst32 _wfindnext32 put_w(str_w: u16) false false;
    _findfirst64 _findnext64 put_a(str_a: c_char) true true;
    _wfindfirst64 _wfindnext64 put_w(str_w: u16) true true;
    _findfirst64i32 _findnext64i32 put_a(str_a: c_char) true false;
    _wfindfirst64i32 _wfindnext64i32 put_w(str_w: u16) true false;
}
unsafe extern "win64" fn _findclose(search: isize) -> c_int {
    if crate::kernel32::files::FindClose(search as usize) != 0 { 0 } else { -1 }
}

/// `struct _stat32`
#[repr(C)]
struct StatOld {
    device: u32,
    inode: u16,
    mode: u16,
    links: i16,
    user: i16,
    group: i16,
    device_type: u32,
    size: i32,
    times: [i32; 3],
}
narrow::same!(StatOld);
unsafe fn give_stat(out: *mut StatOld, f: impl FnOnce(&mut files::Stat) -> c_int) -> c_int {
    let mut s = files::Stat::default();
    let result = f(&mut s);
    if result == 0 {
        let times = [s.accessed, s.modified, s.changed].map(|t| t as i32);
        let (device, inode, mode, links, user, group) = (s.device, s.inode, s.mode, s.links, s.user, s.group);
        *out = StatOld { device, inode, mode, links, user, group, device_type: s.device_type, size: s.size as i32, times };
    }
    result
}
unsafe extern "win64" fn _stat32(path: Str, out: *mut StatOld) -> c_int {
    give_stat(out, |s| files::stat(&str_a(path), s))
}
unsafe extern "win64" fn _wstat32(path: *const u16, out: *mut StatOld) -> c_int {
    give_stat(out, |s| files::stat(&str_w(path), s))
}
unsafe extern "win64" fn _fstat32(fd: c_int, out: *mut StatOld) -> c_int {
    give_stat(out, |s| files::fstat(fd, s))
}
unsafe fn set_times(path: Str, times: Option<[i64; 2]>) -> c_int {
    let time = |t: i64| std::time::UNIX_EPOCH + std::time::Duration::from_secs(t.max(0) as u64);
    let now = std::time::SystemTime::now();
    let [accessed, modified] = times.map_or([now; 2], |t| t.map(time));
    let times = std::fs::FileTimes::new().set_accessed(accessed).set_modified(modified);
    let file = crate::kernel32::files::std_path(&str_a(path)).and_then(|p| std::fs::File::open(p).ok());
    if file.is_some_and(|f| f.set_times(times).is_ok()) {
        return 0;
    }
    set_errno(2); // ENOENT
    -1
}
unsafe extern "win64" fn _utime32(path: Str, times: *const [i32; 2]) -> c_int {
    set_times(path, times.as_ref().map(|t| t.map(i64::from)))
}
unsafe extern "win64" fn _utime64(path: Str, times: *const [i64; 2]) -> c_int {
    set_times(path, times.as_ref().copied())
}

// --- Times of 32 bits ---

unsafe extern "win64" fn _time32(out: *mut i32) -> i32 {
    let now = _time64(std::ptr::null_mut()) as i32;
    if !out.is_null() {
        *out = now;
    }
    now
}
unsafe extern "win64" fn _localtime32(t: *const i32) -> *mut Tm {
    if t.is_null() || *t < 0 { std::ptr::null_mut() } else { _localtime64(&i64::from(*t)) }
}
unsafe extern "win64" fn _gmtime32(t: *const i32) -> *mut Tm {
    if t.is_null() || *t < 0 { std::ptr::null_mut() } else { _gmtime64(&i64::from(*t)) }
}
unsafe extern "win64" fn _mktime32(t: *mut [c_int; 9]) -> i32 {
    i32::try_from(_mktime64(t)).unwrap_or(-1)
}
unsafe extern "win64" fn _difftime32(a: i32, b: i32) -> f64 {
    f64::from(a) - f64::from(b)
}
unsafe extern "win64" fn _ctime32(t: *const i32) -> *const c_char {
    _ctime64(&i64::from(*t))
}
/// `struct __timeb32`
#[repr(C)]
struct MomentOld {
    seconds: u32,
    ms: u16,
    zone: i16,
    is_summer: i16,
}
narrow::same!(MomentOld);
unsafe extern "win64" fn _ftime32(out: *mut MomentOld) {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    let zone = (*__timezone() / 60) as i16;
    *out = MomentOld { seconds: now.as_secs() as u32, ms: now.subsec_millis() as u16, zone, is_summer: 0 };
}
unsafe fn now_as(format: &CStr, out: *mut u8) -> *mut u8 {
    let now = _localtime64(&_time64(std::ptr::null_mut()));
    strftime(out as *mut c_char, 9, format.as_ptr(), now as *const [c_int; 9]);
    out
}
unsafe extern "win64" fn _strdate(out: *mut u8) -> *mut u8 {
    now_as(c"%m/%d/%y", out)
}
unsafe extern "win64" fn _strtime(out: *mut u8) -> *mut u8 {
    now_as(c"%H:%M:%S", out)
}

// --- Numbers as text ---

unsafe extern "win64" fn _itow(value: i32, out: *mut u16, base: c_int) -> *mut u16 {
    _itow_s(value, out, 34, base);
    out
}
unsafe extern "win64" fn _ltow(value: i32, out: *mut u16, base: c_int) -> *mut u16 {
    _itow(value, out, base)
}
unsafe extern "win64" fn _ultow(value: u32, out: *mut u16, base: c_int) -> *mut u16 {
    _ui64tow(value.into(), out, base)
}
unsafe extern "win64" fn _i64tow(value: i64, out: *mut u16, base: c_int) -> *mut u16 {
    _i64tow_s(value, out, 66, base);
    out
}
unsafe extern "win64" fn _ui64tow(value: u64, out: *mut u16, base: c_int) -> *mut u16 {
    _ui64tow_s(value, out, 66, base);
    out
}
/// The digits without a point, whose place and the sign come back on their own.
unsafe fn digits(value: f64, count: usize, is_fixed: bool, point: *mut c_int, sign: *mut c_int) -> *mut u8 {
    thread_local! { static TEXT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) }; }
    *sign = value.is_sign_negative() as c_int;
    let value = value.abs();
    let (mut text, place) = if is_fixed {
        let all = format!("{value:.count$}");
        let whole = all.find('.').unwrap_or(all.len());
        let digits = all.replace('.', "");
        let zeros = digits.bytes().take_while(|b| *b == b'0').count();
        if value == 0.0 { (digits[1..].to_string(), 0) } else { (digits[zeros..].to_string(), whole as i32 - zeros as i32) }
    } else {
        let all = format!("{value:.*e}", count.max(1) - 1);
        let (digits, power) = all.split_once('e').unwrap_or((&all, "0"));
        let text = if count == 0 { String::new() } else { digits.replace('.', "") };
        (text, if value == 0.0 { 0 } else { power.parse::<i32>().unwrap_or(0) + 1 })
    };
    *point = place;
    text.push('\0');
    TEXT.with_borrow_mut(|out| {
        *out = text.into_bytes();
        out.as_mut_ptr()
    })
}
unsafe extern "win64" fn _ecvt(value: f64, count: c_int, point: *mut c_int, sign: *mut c_int) -> *mut u8 {
    digits(value, count.max(0) as usize, false, point, sign)
}
unsafe extern "win64" fn _fcvt(value: f64, count: c_int, point: *mut c_int, sign: *mut c_int) -> *mut u8 {
    digits(value, count.max(0) as usize, true, point, sign)
}
unsafe extern "win64" fn _gcvt(value: f64, count: c_int, out: *mut u8) -> *mut u8 {
    c::snprintf(out as *mut c_char, count.max(0) as usize + 9, c"%.*g".as_ptr(), count, value);
    out
}

// --- Text ---

unsafe extern "win64" fn _swab(from: *const u8, to: *mut u8, n: c_int) {
    for i in (0..(n.max(0) as usize & !1)).step_by(2) {
        let (a, b) = (*from.add(i), *from.add(i + 1));
        (*to.add(i), *to.add(i + 1)) = (b, a);
    }
}
unsafe fn fill<T: Copy + Default + PartialEq>(s: *mut T, with: T, most: usize) -> *mut T {
    (0..most).take_while(|&i| *s.add(i) != T::default()).for_each(|i| *s.add(i) = with);
    s
}
unsafe extern "win64" fn _strset(s: *mut u8, ch: c_int) -> *mut u8 {
    fill(s, ch as u8, usize::MAX)
}
unsafe extern "win64" fn _strnset(s: *mut u8, ch: c_int, n: usize) -> *mut u8 {
    fill(s, ch as u8, n)
}
unsafe extern "win64" fn _wcsset(s: *mut u16, ch: u16) -> *mut u16 {
    fill(s, ch, usize::MAX)
}
unsafe extern "win64" fn _wcsnset(s: *mut u16, ch: u16, n: usize) -> *mut u16 {
    fill(s, ch, n)
}
unsafe extern "win64" fn _wcsrev(s: *mut u16) -> *mut u16 {
    std::slice::from_raw_parts_mut(s, wcslen(s)).reverse();
    s
}
// Texts sort by the numbers of their characters, as in the locale "C".
unsafe extern "win64" fn _stricoll(a: Str, b: Str) -> c_int {
    _stricmp(a, b)
}
unsafe extern "win64" fn _wcsicoll(a: *const u16, b: *const u16) -> c_int {
    _wcsicmp(a, b)
}
unsafe extern "win64" fn _strncoll(a: Str, b: Str, n: usize) -> c_int {
    strncmp(a, b, n)
}
unsafe extern "win64" fn _strnicoll(a: Str, b: Str, n: usize) -> c_int {
    _strnicmp(a, b, n)
}
unsafe extern "win64" fn _wcsncoll(a: *const u16, b: *const u16, n: usize) -> c_int {
    wcsncmp(a, b, n)
}
unsafe extern "win64" fn _wcsnicoll(a: *const u16, b: *const u16, n: usize) -> c_int {
    _wcsnicmp(a, b, n)
}
unsafe extern "win64" fn _tolower(ch: c_int) -> c_int {
    ch + 0x20
}
unsafe extern "win64" fn _toupper(ch: c_int) -> c_int {
    ch - 0x20
}
unsafe extern "win64" fn __iscsym(ch: c_int) -> c_int {
    u8::try_from(ch).is_ok_and(|b| b.is_ascii_alphanumeric() || b == b'_') as c_int
}
unsafe extern "win64" fn __iscsymf(ch: c_int) -> c_int {
    u8::try_from(ch).is_ok_and(|b| b.is_ascii_alphabetic() || b == b'_') as c_int
}
unsafe fn span(s: *const u16, set: *const u16, is_in: bool) -> usize {
    let set = std::slice::from_raw_parts(set, wcslen(set));
    (0..).take_while(|&i| *s.add(i) != 0 && set.contains(&*s.add(i)) == is_in).count()
}
unsafe extern "win64" fn wcsspn(s: *const u16, set: *const u16) -> usize {
    span(s, set, true)
}
unsafe extern "win64" fn wcscspn(s: *const u16, set: *const u16) -> usize {
    span(s, set, false)
}
unsafe extern "win64" fn wctomb(out: *mut u8, ch: u16) -> c_int {
    if out.is_null() {
        return 0;
    }
    let Ok(byte) = u8::try_from(ch) else { return -1 };
    *out = byte;
    1
}
unsafe extern "win64" fn _wcserror(code: c_int) -> *const u16 {
    thread_local! { static TEXT: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) }; }
    let text = wide_z(&str_a(strerror(code)));
    TEXT.with_borrow_mut(|out| {
        *out = text;
        out.as_ptr()
    })
}
unsafe extern "win64" fn _strerror(prefix: Str) -> *const u8 {
    thread_local! { static TEXT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) }; }
    let message = str_a(strerror(ERRNO.get()));
    let text = if prefix.is_null() { format!("{message}\n\0") } else { format!("{}: {message}\n\0", str_a(prefix)) };
    TEXT.with_borrow_mut(|out| {
        *out = text.into_bytes();
        out.as_ptr()
    })
}
unsafe extern "win64" fn _strlwr_s(s: *mut u8, _room: usize) -> c_int {
    _strlwr(s);
    0
}
unsafe extern "win64" fn _strupr_s(s: *mut u8, _room: usize) -> c_int {
    _strupr(s);
    0
}
unsafe extern "win64" fn _wcslwr_s(s: *mut u16, _room: usize) -> c_int {
    _wcslwr(s);
    0
}
unsafe extern "win64" fn _wcsupr_s(s: *mut u16, _room: usize) -> c_int {
    _wcsupr(s);
    0
}

// --- Searching arrays, and numbers ---

unsafe extern "win64" fn _lfind(key: *const u8, base: *const u8, n: *mut u32, size: u32, compare: Compare) -> *const u8 {
    (0..*n as usize).map(|i| base.add(i * size as usize)).find(|p| compare(key as _, *p as _) == 0).unwrap_or(std::ptr::null())
}
unsafe extern "win64" fn _lsearch(key: *const u8, base: *mut u8, n: *mut u32, size: u32, compare: Compare) -> *const u8 {
    let found = _lfind(key, base, n, size, compare);
    if !found.is_null() {
        return found;
    }
    let new = base.add(*n as usize * size as usize);
    std::ptr::copy_nonoverlapping(key, new, size as usize);
    *n += 1;
    new
}
unsafe extern "win64" fn _rotl(value: u32, by: c_int) -> u32 {
    value.rotate_left(by as u32 % 32)
}
unsafe extern "win64" fn _rotr(value: u32, by: c_int) -> u32 {
    value.rotate_right(by as u32 % 32)
}
unsafe extern "win64" fn _lrotl(value: u32, by: c_int) -> u32 {
    value.rotate_left(by as u32 % 32)
}
unsafe extern "win64" fn _lrotr(value: u32, by: c_int) -> u32 {
    value.rotate_right(by as u32 % 32)
}
unsafe extern "win64" fn _logb(x: f64) -> f64 {
    c::logb(x)
}
unsafe extern "win64" fn _chgsign(x: f64) -> f64 {
    -x
}
unsafe extern "win64" fn _scalb(x: f64, power: i32) -> f64 {
    c::ldexp(x, power)
}
unsafe extern "win64" fn _nextafter(x: f64, to: f64) -> f64 {
    c::nextafter(x, to)
}
unsafe extern "win64" fn _cabs(x: f64, y: f64) -> f64 {
    x.hypot(y)
}
extern "C" {
    fn j0(x: f64) -> f64;
    fn j1(x: f64) -> f64;
    fn jn(n: c_int, x: f64) -> f64;
    fn y0(x: f64) -> f64;
    fn y1(x: f64) -> f64;
    fn yn(n: c_int, x: f64) -> f64;
}
unsafe extern "win64" fn _j0(x: f64) -> f64 {
    j0(x)
}
unsafe extern "win64" fn _j1(x: f64) -> f64 {
    j1(x)
}
unsafe extern "win64" fn _jn(n: c_int, x: f64) -> f64 {
    jn(n, x)
}
unsafe extern "win64" fn _y0(x: f64) -> f64 {
    y0(x)
}
unsafe extern "win64" fn _y1(x: f64) -> f64 {
    y1(x)
}
unsafe extern "win64" fn _yn(n: c_int, x: f64) -> f64 {
    yn(n, x)
}

// --- The console ---

static RETURNED: AtomicI32 = AtomicI32::new(-1);
unsafe extern "win64" fn _getch() -> c_int {
    match RETURNED.swap(-1, Relaxed) {
        -1 => getchar(),
        ch => ch,
    }
}
unsafe extern "win64" fn _getche() -> c_int {
    _getch()
}
unsafe extern "win64" fn _ungetch(ch: c_int) -> c_int {
    RETURNED.store(ch, Relaxed);
    ch
}
unsafe extern "win64" fn _kbhit() -> c_int {
    (RETURNED.load(Relaxed) != -1) as c_int
}
unsafe extern "win64" fn _putch(ch: c_int) -> c_int {
    putchar(ch)
}
/// The first byte of the buffer says how long it is, the second one how much was read.
unsafe extern "win64" fn _cgets(buffer: *mut u8) -> *mut u8 {
    let room = (*buffer).max(1) - 1;
    let mut n = 0;
    while n < room {
        match getchar() {
            -1 | 10 => break,
            ch => *buffer.add(2 + n as usize) = ch as u8,
        }
        n += 1;
    }
    *buffer.add(1) = n;
    *buffer.add(2 + n as usize) = 0;
    buffer.add(2)
}
