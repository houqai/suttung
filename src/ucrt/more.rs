//! Functions that mostly the Visual C++ runtime needs: checked copies, wide numbers, character
//! classes, times, folders, and settings of the processor.
use super::format::POSITIONS;
use super::locale::{iswctype, wctype};
use super::*;
use std::sync::LazyLock;

const ENOENT: c_int = 2;
const TRUNCATE: usize = usize::MAX;
const STRUNCATE: c_int = 80;

api! {
    strcpy_s strncpy_s strcat_s strncat_s wcscpy_s wcsncpy_s wcscat_s wcsncat_s memcpy_s memmove_s wmemcpy_s
    wcsncpy wcsncat wcsrchr wcspbrk wcstok wmemcpy wmemset _wcsdup _wcslwr _wcsupr _memicmp _mbscmp __strncnt
    _mbspbrk _mbschr _mbsnbcmp _mbsnbcpy
    strerror_s wcstombs_s mbstowcs_s wcstombs mbstowcs btowc wctob _itoa_s _itow_s _i64toa_s _ui64toa_s _ltoa_s
    _wtoi _wtol _wtoi64 _wtof wcstol wcstoul wcstoll wcstoull _wcstoi64 _wcstoui64 wcstod wcstof
    __isascii __toascii iswascii iswalnum iswalpha iswdigit iswlower iswspace iswupper iswxdigit iswprint iswpunct iswcntrl iswgraph
    __pctype_func ___lc_locale_name_func ___lc_collate_cp_func _lock_locales _unlock_locales
    _i64tow_s _ui64tow_s _wcstod_l _strtod_l _strtof_l _strtol_l lgamma lgammaf lgammal _ldclass _mkgmtime64
    _dsign _fdsign _dtest _fdtest _finite _isnan _fpclass _fpclassf lrint lrintf llrint llrintf rint rintf nearbyint
    _dpcomp nan nanf
    nearbyintf modff expm1 log1p expm1f log1pf copysign copysignf _copysign _hypot _hypotf div ldiv lldiv llround llroundf
    _control87 _controlfp _controlfp_s _clearfp _statusfp
    _strtoi64_l _strtoui64_l scalbn scalbnf _ldsign __fpe_flt_rounds fegetround fesetround _wputenv_s
    __sys_nerr __sys_errlist __doserrno _c_exit _getpid _wassert terminate _invoke_watson _invalid_parameter_noinfo
    _invalid_parameter_noinfo_noreturn _register_thread_local_exe_atexit_callback __std_type_info_destroy_list _seh_filter_exe _seh_filter_dll
    _XcptFilter _amsg_exit _purecall _crt_at_quick_exit quick_exit _set_new_handler _callnewh _get_heap_handle _heapchk
    _get_narrow_winmain_command_line _get_wide_winmain_command_line _calloc_base _malloc_base _free_base _recalloc
    __stdio_common_vfprintf_s __stdio_common_vfwprintf_s __stdio_common_vswprintf_s __stdio_common_vsprintf_p __stdio_common_vswprintf_p _cputs _vsnprintf _vsnwprintf _vscprintf _vscwprintf
    sprintf fprintf printf sscanf sprintf_s _snprintf _snwprintf swprintf_s _snwprintf_s sscanf_s vsprintf vfprintf vprintf
    _wfsopen _fsopen _wfopen_s _get_stream_buffer_pointers fgetpos fsetpos
    _dclass _fdclass _putenv _wputenv _wgetenv _wgetenv_s getenv_s _putenv_s _wdupenv_s _dupenv_s _getcwd _wgetcwd _chdir _wchdir _mkdir _wmkdir _rmdir _wrmdir
    _wremove _wrename _wunlink _access _waccess _fullpath _wfullpath
    _splitpath_s _wsplitpath_s _wmakepath_s
    __timezone __tzname __daylight _tzset _gmtime64_s _localtime64_s asctime _ctime64 _wctime64
    _Getdays _Getmonths _W_Getdays _W_Getmonths _Gettnames _W_Gettnames _Strftime _Wcsftime
}

// --- Numbers ---

pub unsafe extern "win64" fn _strtoi64_l(s: Str, end: *mut *mut c_char, base: c_int, _locale: usize) -> i64 {
    _strtoi64(s, end, base)
}
pub unsafe extern "win64" fn _strtoui64_l(s: Str, end: *mut *mut c_char, base: c_int, _locale: usize) -> u64 {
    _strtoui64(s, end, base)
}
pub unsafe extern "win64" fn scalbn(x: f64, power: c_int) -> f64 {
    extern "C" {
        fn scalbn(x: f64, power: c_int) -> f64;
    }
    scalbn(x, power)
}
pub unsafe extern "win64" fn scalbnf(x: f32, power: c_int) -> f32 {
    extern "C" {
        fn scalbnf(x: f32, power: c_int) -> f32;
    }
    scalbnf(x, power)
}
/// `long double` is the same as `double` on Windows.
pub unsafe extern "win64" fn _ldsign(x: f64) -> c_int {
    _dsign(x)
}
/// Numbers are always rounded to the nearest one, which is 1 for FLT_ROUNDS and 0 for FE_TONEAREST.
pub unsafe extern "win64" fn __fpe_flt_rounds() -> c_int {
    1
}
pub unsafe extern "win64" fn fegetround() -> c_int {
    0
}
/// Returns 0 if the mode is set.
pub unsafe extern "win64" fn fesetround(mode: c_int) -> c_int {
    if mode != 0 {
        gunnlod::once("suttung: fesetround only knows rounding to the nearest number".into());
    }
    (mode != 0) as c_int
}

// --- Checked copies ---

/// Appends at most `n` elements to the first `used` ones. With `TRUNCATE`, what does not fit is cut off.
unsafe fn append<T: Copy + Default + PartialEq>(out: *mut T, room: usize, used: usize, from: *const T, n: usize) -> c_int {
    if out.is_null() || room == 0 {
        set_errno(EINVAL);
        return EINVAL;
    }
    let bad = |code| {
        *out = T::default();
        set_errno(code);
        code
    };
    if used >= room || from.is_null() && n != 0 {
        return bad(EINVAL);
    }
    let len = (0..n).take_while(|&i| *from.add(i) != T::default()).count();
    let left = room - used - 1;
    if len > left && n != TRUNCATE {
        return bad(ERANGE);
    }
    std::ptr::copy(from, out.add(used), len.min(left));
    *out.add(used + len.min(left)) = T::default();
    if len > left { STRUNCATE } else { 0 }
}
/// The length of a text in a buffer. It is `room` if there is no NUL.
unsafe fn used<T: Default + PartialEq>(p: *const T, room: usize) -> usize {
    if p.is_null() { 0 } else { (0..room).take_while(|&i| *p.add(i) != T::default()).count() }
}
/// "Everything", which is not the same as `TRUNCATE`.
const ALL: usize = usize::MAX - 1;

pub unsafe extern "win64" fn strcpy_s(out: *mut u8, room: usize, from: *const u8) -> c_int {
    append(out, room, 0, from, ALL)
}
pub unsafe extern "win64" fn strncpy_s(out: *mut u8, room: usize, from: *const u8, n: usize) -> c_int {
    append(out, room, 0, from, n)
}
pub unsafe extern "win64" fn strcat_s(out: *mut u8, room: usize, from: *const u8) -> c_int {
    append(out, room, used(out, room), from, ALL)
}
pub unsafe extern "win64" fn strncat_s(out: *mut u8, room: usize, from: *const u8, n: usize) -> c_int {
    append(out, room, used(out, room), from, n)
}
pub unsafe extern "win64" fn wcscpy_s(out: *mut u16, room: usize, from: *const u16) -> c_int {
    append(out, room, 0, from, ALL)
}
pub unsafe extern "win64" fn wcsncpy_s(out: *mut u16, room: usize, from: *const u16, n: usize) -> c_int {
    append(out, room, 0, from, n)
}
pub unsafe extern "win64" fn wcscat_s(out: *mut u16, room: usize, from: *const u16) -> c_int {
    append(out, room, used(out, room), from, ALL)
}
pub unsafe extern "win64" fn wcsncat_s(out: *mut u16, room: usize, from: *const u16, n: usize) -> c_int {
    append(out, room, used(out, room), from, n)
}
pub unsafe extern "win64" fn memmove_s(out: *mut u8, room: usize, from: *const u8, n: usize) -> c_int {
    if n == 0 {
        return 0;
    }
    if out.is_null() || from.is_null() || n > room {
        let code = if out.is_null() || from.is_null() { EINVAL } else { ERANGE };
        set_errno(code);
        return code;
    }
    std::ptr::copy(from, out, n);
    0
}
pub unsafe extern "win64" fn memcpy_s(out: *mut u8, room: usize, from: *const u8, n: usize) -> c_int {
    memmove_s(out, room, from, n)
}
pub unsafe extern "win64" fn wmemcpy_s(out: *mut u8, room: usize, from: *const u8, n: usize) -> c_int {
    memmove_s(out, room * 2, from, n * 2)
}

// --- Wide text ---

/// Fills the rest with zeros. There is no NUL if the text is too long.
pub unsafe extern "win64" fn wcsncpy(out: *mut u16, from: *const u16, n: usize) -> *mut u16 {
    let len = used(from, n);
    std::ptr::copy_nonoverlapping(from, out, len);
    std::ptr::write_bytes(out.add(len), 0, n - len);
    out
}
pub unsafe extern "win64" fn wcsncat(out: *mut u16, from: *const u16, n: usize) -> *mut u16 {
    let (start, len) = (wcslen(out), used(from, n));
    std::ptr::copy_nonoverlapping(from, out.add(start), len);
    *out.add(start + len) = 0;
    out
}
pub unsafe extern "win64" fn wcsrchr(s: *const u16, ch: u16) -> *const u16 {
    (0..=wcslen(s)).rev().map(|i| s.add(i)).find(|p| **p == ch).unwrap_or(std::ptr::null())
}
pub unsafe extern "win64" fn wcspbrk(s: *const u16, set: *const u16) -> *const u16 {
    let set = std::slice::from_raw_parts(set, wcslen(set));
    (0..wcslen(s)).map(|i| s.add(i)).find(|p| set.contains(&**p)).unwrap_or(std::ptr::null())
}
pub unsafe extern "win64" fn wcstok(s: *mut u16, set: *const u16, next: *mut *mut u16) -> *mut u16 {
    thread_local! {
        static NEXT: Cell<*mut u16> = const { Cell::new(std::ptr::null_mut()) };
    }
    let next = if next.is_null() { NEXT.with(|n| n.as_ptr()) } else { next };
    let set = std::slice::from_raw_parts(set, wcslen(set));
    let mut start = if s.is_null() { *next } else { s };
    if start.is_null() {
        return start;
    }
    while *start != 0 && set.contains(&*start) {
        start = start.add(1);
    }
    let mut end = start;
    while *end != 0 && !set.contains(&*end) {
        end = end.add(1);
    }
    *next = if *end == 0 { std::ptr::null_mut() } else { end.add(1) };
    *end = 0;
    if start == end { std::ptr::null_mut() } else { start }
}
pub unsafe extern "win64" fn wmemcpy(out: *mut u16, from: *const u16, n: usize) -> *mut u16 {
    std::ptr::copy_nonoverlapping(from, out, n);
    out
}
pub unsafe extern "win64" fn wmemset(out: *mut u16, unit: u16, n: usize) -> *mut u16 {
    (0..n).for_each(|i| *out.add(i) = unit);
    out
}
/// New memory with a copy, for the program to free.
unsafe fn allocated<T: Copy>(data: &[T]) -> *mut T {
    let p = c::realloc(std::ptr::null_mut(), size_of_val(data).max(1)) as *mut T;
    std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
    p
}
pub unsafe extern "win64" fn _wcsdup(s: *const u16) -> *mut u16 {
    if s.is_null() { std::ptr::null_mut() } else { allocated(std::slice::from_raw_parts(s, wcslen(s) + 1)) }
}
pub unsafe extern "win64" fn _wcslwr(s: *mut u16) -> *mut u16 {
    (0..wcslen(s)).for_each(|i| *s.add(i) = lower_wide(*s.add(i)));
    s
}
pub unsafe extern "win64" fn _wcsupr(s: *mut u16) -> *mut u16 {
    (0..wcslen(s)).for_each(|i| *s.add(i) = locale::towupper(*s.add(i)));
    s
}
pub unsafe extern "win64" fn _memicmp(a: *const u8, b: *const u8, n: usize) -> c_int {
    let lower = |p: *const u8, i: usize| c_int::from((*p.add(i)).to_ascii_lowercase());
    (0..n).map(|i| lower(a, i) - lower(b, i)).find(|d| *d != 0).unwrap_or(0)
}
pub unsafe extern "win64" fn _mbscmp(a: Str, b: Str) -> c_int {
    CStr::from_ptr(a).cmp(CStr::from_ptr(b)) as c_int
}
pub unsafe extern "win64" fn _mbschr(s: *const u8, ch: u32) -> *mut u8 {
    let mut at = s;
    loop {
        let byte = *at;
        if byte == ch as u8 || byte == 0 {
            return if byte == ch as u8 { at as *mut u8 } else { std::ptr::null_mut() };
        }
        at = at.add(1);
    }
}
pub unsafe extern "win64" fn _mbspbrk(s: *const u8, set: *const u8) -> *mut u8 {
    let mut at = s;
    loop {
        let byte = *at;
        if byte == 0 {
            return std::ptr::null_mut();
        }
        let mut test = set;
        loop {
            let wanted = *test;
            if wanted == 0 {
                break;
            }
            if wanted == byte {
                return at as *mut u8;
            }
            test = test.add(1);
        }
        at = at.add(1);
    }
}
pub unsafe extern "win64" fn _mbsnbcmp(a: *const u8, b: *const u8, n: usize) -> c_int {
    for i in 0..n {
        let left = *a.add(i);
        let right = *b.add(i);
        if left != right || left == 0 {
            return c_int::from(left) - c_int::from(right);
        }
    }
    0
}
pub unsafe extern "win64" fn _mbsnbcpy(out: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    let mut i = 0;
    while i < n && *from.add(i) != 0 {
        *out.add(i) = *from.add(i);
        i += 1;
    }
    while i < n {
        *out.add(i) = 0;
        i += 1;
    }
    out
}
pub unsafe extern "win64" fn __strncnt(s: *const u8, n: usize) -> usize {
    used(s, n)
}

pub unsafe extern "win64" fn strerror_s(out: *mut u8, room: usize, code: c_int) -> c_int {
    append(out, room, 0, c::strerror(code) as *const u8, TRUNCATE)
}

/// Converts for the functions with `_s`. Without `out` it only counts, and the NUL counts too.
unsafe fn store_converted<T: Copy + Default + PartialEq>(
    mut text: Vec<T>, count: *mut usize, out: *mut T, room: usize, max: usize,
) -> c_int {
    let cut = max != TRUNCATE && text.len() > max;
    if cut {
        text.truncate(max);
    }
    if !count.is_null() {
        *count = text.len() + 1;
    }
    if out.is_null() {
        return 0;
    }
    text.push(T::default());
    let n = if max == TRUNCATE { TRUNCATE } else { ALL };
    append(out, room, 0, text.as_ptr(), n)
}
pub unsafe extern "win64" fn wcstombs_s(count: *mut usize, out: *mut u8, room: usize, from: *const u16, max: usize) -> c_int {
    store_converted(str_w(from).into_bytes(), count, out, room, max)
}
pub unsafe extern "win64" fn mbstowcs_s(count: *mut usize, out: *mut u16, room: usize, from: Str, max: usize) -> c_int {
    store_converted(str_a(from).encode_utf16().collect(), count, out, room, max)
}
unsafe fn convert_all<T: Copy + Default>(text: &[T], out: *mut T, room: usize) -> usize {
    if !out.is_null() {
        let n = text.len().min(room);
        std::ptr::copy_nonoverlapping(text.as_ptr(), out, n);
        if n < room {
            *out.add(n) = T::default();
        }
        return n;
    }
    text.len()
}
pub unsafe extern "win64" fn wcstombs(out: *mut u8, from: *const u16, room: usize) -> usize {
    convert_all(str_w(from).as_bytes(), out, room)
}
pub unsafe extern "win64" fn mbstowcs(out: *mut u16, from: Str, room: usize) -> usize {
    convert_all(&str_a(from).encode_utf16().collect::<Vec<_>>(), out, room)
}
pub unsafe extern "win64" fn btowc(ch: c_int) -> u16 {
    if (0..128).contains(&ch) { ch as u16 } else { u16::MAX }
}
pub unsafe extern "win64" fn wctob(ch: u16) -> c_int {
    if ch < 128 { ch.into() } else { -1 }
}

// --- Numbers and text ---

unsafe fn number_s(value: u64, negative: bool, out: *mut u8, room: usize, base: c_int) -> c_int {
    let mut text = [0u8; 72];
    write_number(value, negative, text.as_mut_ptr(), base);
    append(out, room, 0, text.as_ptr(), ALL)
}
pub unsafe extern "win64" fn _itoa_s(value: i32, out: *mut u8, room: usize, base: c_int) -> c_int {
    let negative = base == 10 && value < 0;
    number_s(if negative { value.unsigned_abs() } else { value as u32 }.into(), negative, out, room, base)
}
pub unsafe extern "win64" fn _ltoa_s(value: i32, out: *mut u8, room: usize, base: c_int) -> c_int {
    _itoa_s(value, out, room, base)
}
pub unsafe extern "win64" fn _i64toa_s(value: i64, out: *mut u8, room: usize, base: c_int) -> c_int {
    let negative = base == 10 && value < 0;
    number_s(if negative { value.unsigned_abs() } else { value as u64 }, negative, out, room, base)
}
pub unsafe extern "win64" fn _ui64toa_s(value: u64, out: *mut u8, room: usize, base: c_int) -> c_int {
    number_s(value, false, out, room, base)
}
pub unsafe extern "win64" fn _itow_s(value: i32, out: *mut u16, room: usize, base: c_int) -> c_int {
    let mut text = [0u8; 40];
    _itoa_s(value, text.as_mut_ptr(), text.len(), base);
    append(out, room, 0, text.map(u16::from).as_ptr(), ALL)
}

pub unsafe extern "win64" fn _i64tow_s(value: i64, out: *mut u16, room: usize, base: c_int) -> c_int {
    let mut text = [0u8; 80];
    _i64toa_s(value, text.as_mut_ptr(), text.len(), base);
    append(out, room, 0, text.map(u16::from).as_ptr(), ALL)
}
pub unsafe extern "win64" fn _ui64tow_s(value: u64, out: *mut u16, room: usize, base: c_int) -> c_int {
    let mut text = [0u8; 80];
    _ui64toa_s(value, text.as_mut_ptr(), text.len(), base);
    append(out, room, 0, text.map(u16::from).as_ptr(), ALL)
}

/// Calls a function for narrow text with the start of a wide one, up to the first unit that is
/// not ASCII. Then the end that it reports is the same in both.
unsafe fn from_wide<T>(s: *const u16, end: *mut *const u16, f: impl FnOnce(Str, *mut *mut c_char) -> T) -> T {
    let spaces = (0..).take_while(|&i| matches!(*s.add(i), 9..=13 | 32 | 0xa0 | 0x3000)).count();
    let start = s.add(spaces);
    let mut text: Vec<u8> = (0..).map(|i| *start.add(i)).take_while(|u| (1..128).contains(u)).map(|u| u as u8).collect();
    text.push(0);
    let first = text.as_ptr() as *const c_char;
    let mut stop = first as *mut c_char;
    let value = f(first, &mut stop);
    if !end.is_null() {
        let used = stop as usize - first as usize;
        *end = if used == 0 { s } else { start.add(used) };
    }
    value
}
pub unsafe extern "win64" fn wcstol(s: *const u16, end: *mut *const u16, base: c_int) -> i32 {
    from_wide(s, end, |s, end| strtol(s, end, base))
}
pub unsafe extern "win64" fn wcstoul(s: *const u16, end: *mut *const u16, base: c_int) -> u32 {
    from_wide(s, end, |s, end| strtoul(s, end, base))
}
pub unsafe extern "win64" fn wcstoll(s: *const u16, end: *mut *const u16, base: c_int) -> i64 {
    from_wide(s, end, |s, end| strtoll(s, end, base))
}
pub unsafe extern "win64" fn wcstoull(s: *const u16, end: *mut *const u16, base: c_int) -> u64 {
    from_wide(s, end, |s, end| strtoull(s, end, base))
}
pub unsafe extern "win64" fn _wcstoi64(s: *const u16, end: *mut *const u16, base: c_int) -> i64 {
    wcstoll(s, end, base)
}
pub unsafe extern "win64" fn _wcstoui64(s: *const u16, end: *mut *const u16, base: c_int) -> u64 {
    wcstoull(s, end, base)
}
pub unsafe extern "win64" fn wcstod(s: *const u16, end: *mut *const u16) -> f64 {
    from_wide(s, end, |s, end| strtod(s, end))
}
pub unsafe extern "win64" fn _strtod_l(s: Str, end: *mut *mut c_char, _locale: usize) -> f64 {
    super::strtod(s, end)
}
pub unsafe extern "win64" fn _strtof_l(s: Str, end: *mut *mut c_char, _locale: usize) -> f32 {
    super::strtof(s, end)
}
pub unsafe extern "win64" fn _strtol_l(s: Str, end: *mut *mut c_char, base: c_int, _locale: usize) -> i32 {
    super::strtol(s, end, base)
}
pub unsafe extern "win64" fn _wcstod_l(s: *const u16, end: *mut *const u16, _locale: usize) -> f64 {
    wcstod(s, end)
}
pub unsafe extern "win64" fn wcstof(s: *const u16, end: *mut *const u16) -> f32 {
    from_wide(s, end, |s, end| strtof(s, end))
}
pub unsafe extern "win64" fn _wtoi(s: *const u16) -> c_int {
    wcstol(s, std::ptr::null_mut(), 10)
}
pub unsafe extern "win64" fn _wtol(s: *const u16) -> i32 {
    wcstol(s, std::ptr::null_mut(), 10)
}
pub unsafe extern "win64" fn _wtoi64(s: *const u16) -> i64 {
    wcstoll(s, std::ptr::null_mut(), 10)
}
pub unsafe extern "win64" fn _wtof(s: *const u16) -> f64 {
    wcstod(s, std::ptr::null_mut())
}

// --- Characters ---

macro_rules! wide_classes {
    ($($name:ident $class:literal)*) => {
        $(unsafe extern "win64" fn $name(ch: u16) -> c_int {
            iswctype(ch, wctype($class.as_ptr()))
        })*
    };
}
pub unsafe extern "win64" fn __isascii(ch: c_int) -> c_int {
    (0..128).contains(&ch) as c_int
}
pub unsafe extern "win64" fn __toascii(ch: c_int) -> c_int {
    ch & 0x7f
}
pub unsafe extern "win64" fn iswascii(ch: u16) -> c_int {
    (ch < 128) as c_int
}
// parameters: 1 iswalnum iswalpha iswdigit iswlower iswspace iswupper iswxdigit iswprint iswpunct iswcntrl iswgraph
wide_classes! {
    iswalnum c"alnum" iswalpha c"alpha" iswdigit c"digit" iswlower c"lower" iswspace c"space" iswupper c"upper"
    iswxdigit c"xdigit" iswprint c"print" iswpunct c"punct" iswcntrl c"cntrl" iswgraph c"graph"
}
/// The classes of -1 (the end of a file) to 255. Only ASCII has any in the C locale.
pub unsafe extern "win64" fn __pctype_func() -> *const u16 {
    static TABLE: LazyLock<Vec<u16>> = LazyLock::new(|| {
        const ALPHA: u16 = 0x100; // follows from "upper" or "lower" here
        (0..257u16).map(|i| if (1..=128).contains(&i) { locale::classes(i - 1) & !ALPHA } else { 0 }).collect()
    });
    TABLE.as_ptr().add(1)
}
/// The name for each category. NULL is the C locale.
pub unsafe extern "win64" fn ___lc_locale_name_func() -> *const usize {
    static NAMES: [usize; 6] = [0; 6];
    NAMES.as_ptr()
}
pub unsafe extern "win64" fn ___lc_collate_cp_func() -> u32 {
    0
}
pub unsafe extern "win64" fn _lock_locales() {}
pub unsafe extern "win64" fn _unlock_locales() {}

// --- Mathematics ---

extern "C" {
    #[link_name = "llrint"]
    fn c_llrint(x: f64) -> i64;
    #[link_name = "rint"]
    fn c_rint(x: f64) -> f64;
    #[link_name = "expm1"]
    fn c_expm1(x: f64) -> f64;
    #[link_name = "log1p"]
    fn c_log1p(x: f64) -> f64;
}
pub unsafe extern "win64" fn _dsign(x: f64) -> c_int {
    if x.is_sign_negative() { 0x8000 } else { 0 }
}
pub unsafe extern "win64" fn _fdsign(x: f32) -> c_int {
    if x.is_sign_negative() { 0x8000 } else { 0 }
}
/// The FP_* number of a value, as the macros of Microsoft have it.
fn class_number(class: std::num::FpCategory) -> i16 {
    match class {
        std::num::FpCategory::Nan => 2,
        std::num::FpCategory::Infinite => 1,
        std::num::FpCategory::Zero => 0,
        std::num::FpCategory::Subnormal => -2,
        std::num::FpCategory::Normal => -1,
    }
}
pub unsafe extern "win64" fn _dtest(x: *const f64) -> i16 {
    class_number((*x).classify())
}
pub unsafe extern "win64" fn _fdtest(x: *const f32) -> i16 {
    class_number((*x).classify())
}
extern "C" {
    #[link_name = "lgamma"]
    fn c_lgamma(x: f64) -> f64;
    #[link_name = "lgammaf"]
    fn c_lgammaf(x: f32) -> f32;
    fn timegm(t: *mut Tm) -> i64;
}
pub unsafe extern "win64" fn lgamma(x: f64) -> f64 {
    c_lgamma(x)
}
pub unsafe extern "win64" fn lgammaf(x: f32) -> f32 {
    c_lgammaf(x)
}
// A `long double` of Visual C++ is a `double`.
pub unsafe extern "win64" fn lgammal(x: f64) -> f64 {
    c_lgamma(x)
}
pub unsafe extern "win64" fn _ldclass(x: f64) -> i16 {
    _dclass(x)
}
/// The inverse of `gmtime`.
pub unsafe extern "win64" fn _mkgmtime64(t: *mut [c_int; 9]) -> i64 {
    let mut tm = Tm { fields: *t, gmtoff: 0, zone: std::ptr::null() };
    let result = timegm(&mut tm);
    if result != -1 {
        *t = tm.fields;
    }
    result
}
pub unsafe extern "win64" fn _dclass(x: f64) -> i16 {
    class_number(x.classify())
}
pub unsafe extern "win64" fn _fdclass(x: f32) -> i16 {
    class_number(x.classify())
}
pub unsafe extern "win64" fn _finite(x: f64) -> c_int {
    x.is_finite().into()
}
pub unsafe extern "win64" fn _isnan(x: f64) -> c_int {
    x.is_nan().into()
}
pub unsafe extern "win64" fn _dpcomp(x: f64, y: f64) -> c_int {
    if x.is_nan() || y.is_nan() {
        0
    } else if x < y {
        1
    } else if x > y {
        4
    } else {
        2
    }
}
pub unsafe extern "win64" fn nan(_tag: Str) -> f64 {
    f64::NAN
}
pub unsafe extern "win64" fn nanf(_tag: Str) -> f32 {
    f32::NAN
}
pub unsafe extern "win64" fn _fpclass(x: f64) -> c_int {
    let negative = x.is_sign_negative();
    match class_number(x.classify()) {
        2 => 2, // a quiet NaN
        1 => if negative { 0x04 } else { 0x200 },
        0 => if negative { 0x20 } else { 0x40 },
        -2 => if negative { 0x10 } else { 0x80 },
        _ => if negative { 0x08 } else { 0x100 },
    }
}
pub unsafe extern "win64" fn _fpclassf(x: f32) -> c_int {
    // A small f32 is an ordinary number as an f64.
    if x.is_subnormal() { if x < 0.0 { 0x10 } else { 0x80 } } else { _fpclass(x.into()) }
}
pub unsafe extern "win64" fn llrint(x: f64) -> i64 {
    c_llrint(x)
}
pub unsafe extern "win64" fn llrintf(x: f32) -> i64 {
    c_llrint(x.into())
}
pub unsafe extern "win64" fn lrint(x: f64) -> i32 {
    c_llrint(x) as i32
}
pub unsafe extern "win64" fn lrintf(x: f32) -> i32 {
    c_llrint(x.into()) as i32
}
pub unsafe extern "win64" fn llround(x: f64) -> i64 {
    x.round() as i64
}
pub unsafe extern "win64" fn llroundf(x: f32) -> i64 {
    x.round() as i64
}
pub unsafe extern "win64" fn rint(x: f64) -> f64 {
    c_rint(x)
}
pub unsafe extern "win64" fn rintf(x: f32) -> f32 {
    c_rint(x.into()) as f32
}
pub unsafe extern "win64" fn nearbyint(x: f64) -> f64 {
    c_rint(x)
}
pub unsafe extern "win64" fn nearbyintf(x: f32) -> f32 {
    c_rint(x.into()) as f32
}
pub unsafe extern "win64" fn modff(x: f32, whole: *mut f32) -> f32 {
    *whole = x.trunc();
    let part = if x.is_infinite() { 0.0 } else { x - x.trunc() };
    part.copysign(x)
}
pub unsafe extern "win64" fn expm1(x: f64) -> f64 {
    c_expm1(x)
}
pub unsafe extern "win64" fn log1p(x: f64) -> f64 {
    c_log1p(x)
}
pub unsafe extern "win64" fn expm1f(x: f32) -> f32 {
    c_expm1(x.into()) as f32
}
pub unsafe extern "win64" fn log1pf(x: f32) -> f32 {
    c_log1p(x.into()) as f32
}
pub unsafe extern "win64" fn copysign(x: f64, sign: f64) -> f64 {
    x.copysign(sign)
}
pub unsafe extern "win64" fn copysignf(x: f32, sign: f32) -> f32 {
    x.copysign(sign)
}
pub unsafe extern "win64" fn _copysign(x: f64, sign: f64) -> f64 {
    x.copysign(sign)
}
pub unsafe extern "win64" fn _hypot(x: f64, y: f64) -> f64 {
    x.hypot(y)
}
pub unsafe extern "win64" fn _hypotf(x: f32, y: f32) -> f32 {
    x.hypot(y)
}
/// The quotient is in the lower half of the register, the remainder in the upper one.
pub unsafe extern "win64" fn div(a: i32, b: i32) -> u64 {
    u64::from(a.wrapping_div(b) as u32) | u64::from(a.wrapping_rem(b) as u32) << 32
}
pub unsafe extern "win64" fn ldiv(a: i32, b: i32) -> u64 {
    div(a, b)
}
pub unsafe extern "win64" fn lldiv(out: *mut [i64; 2], a: i64, b: i64) -> *mut [i64; 2] {
    *out = [a.wrapping_div(b), a.wrapping_rem(b)];
    out
}

// The processor's settings for numbers. Only the default ones are supported: all exceptions are
// masked, and results are rounded to the nearest number.
const DEFAULT_CONTROL: u32 = 0x9001f;

pub unsafe extern "win64" fn _control87(_new: u32, _mask: u32) -> u32 {
    DEFAULT_CONTROL
}
pub unsafe extern "win64" fn _controlfp(_new: u32, _mask: u32) -> u32 {
    DEFAULT_CONTROL
}
pub unsafe extern "win64" fn _controlfp_s(current: *mut u32, _new: u32, _mask: u32) -> c_int {
    if !current.is_null() {
        *current = DEFAULT_CONTROL;
    }
    0
}
pub unsafe extern "win64" fn _clearfp() -> u32 {
    0
}
pub unsafe extern "win64" fn _statusfp() -> u32 {
    0
}

// --- The process ---

pub unsafe extern "win64" fn __sys_nerr() -> *const c_int {
    static COUNT: c_int = 43;
    &COUNT
}
pub unsafe extern "win64" fn __sys_errlist() -> *mut *mut c_char {
    static TABLE: LazyLock<[usize; 43]> = LazyLock::new(|| unsafe {
        let mut table = [0usize; 43];
        for (code, entry) in table.iter_mut().enumerate() {
            // The next call overwrites the text.
            *entry = CStr::from_ptr(strerror(code as c_int)).to_owned().into_raw() as usize;
        }
        table
    });
    TABLE.as_ptr() as *mut *mut c_char
}
pub unsafe extern "win64" fn __doserrno() -> *mut u32 {
    thread_local! {
        static CODE: &'static Cell<u32> = super::lasting(Cell::new(0));
    }
    CODE.with(|c| c.as_ptr())
}
pub unsafe extern "win64" fn _c_exit() {}
pub unsafe extern "win64" fn _getpid() -> c_int {
    std::process::id() as c_int
}
pub unsafe extern "win64" fn _wassert(message: *const u16, file: *const u16, line: u32) {
    eprintln!("Assertion failed: {}, file {}, line {line}", str_w(message), str_w(file));
    abort()
}
pub unsafe extern "win64" fn terminate() {
    super::extra::before_terminating();
    abort()
}
pub unsafe extern "win64" fn _invoke_watson(_expression: usize, _function: usize, _file: usize, _line: u32, _reserved: usize) {
    abort()
}
pub unsafe extern "win64" fn _invalid_parameter_noinfo() {
    invalid_parameter()
}
pub unsafe extern "win64" fn _invalid_parameter_noinfo_noreturn() {
    invalid_parameter();
    abort()
}
pub unsafe extern "win64" fn _register_thread_local_exe_atexit_callback(_f: usize) {}
/// Names of types that a DLL has asked for. They stay until the process ends.
pub unsafe extern "win64" fn __std_type_info_destroy_list(_list: usize) {}

/// Exceptions go on to whoever handles them, such as a crash reporter.
const EXCEPTION_CONTINUE_SEARCH: c_int = 0;
pub unsafe extern "win64" fn _seh_filter_exe(_code: u32, _pointers: usize) -> c_int {
    EXCEPTION_CONTINUE_SEARCH
}
pub unsafe extern "win64" fn _seh_filter_dll(_code: u32, _pointers: usize) -> c_int {
    EXCEPTION_CONTINUE_SEARCH
}
pub unsafe extern "win64" fn _XcptFilter(_code: u32, _pointers: usize) -> c_int {
    EXCEPTION_CONTINUE_SEARCH
}
pub unsafe extern "win64" fn _amsg_exit(code: c_int) {
    eprintln!("runtime error {code}");
    _exit(255)
}
pub unsafe extern "win64" fn _purecall() {
    eprintln!("runtime error: a pure virtual function was called");
    abort()
}
const QUICK_EXIT: usize = 1; // a table in `AT_EXIT`
pub unsafe extern "win64" fn _crt_at_quick_exit(f: Option<Callback>) -> c_int {
    _register_onexit_function(QUICK_EXIT, f)
}
pub unsafe extern "win64" fn quick_exit(code: c_int) {
    run_exit_functions(QUICK_EXIT);
    _exit(code)
}
type NewHandler = unsafe extern "win64" fn(usize) -> c_int;
static NEW_HANDLER: Mutex<Option<NewHandler>> = Mutex::new(None);
pub unsafe extern "win64" fn _set_new_handler(handler: Option<NewHandler>) -> Option<NewHandler> {
    std::mem::replace(&mut *NEW_HANDLER.lock().unwrap(), handler)
}
/// Returns whether the program may have made some memory free.
pub unsafe extern "win64" fn _callnewh(n: usize) -> c_int {
    let handler = *NEW_HANDLER.lock().unwrap();
    handler.map_or(0, |f| f(n))
}
pub unsafe extern "win64" fn _get_heap_handle() -> usize {
    1
}
pub unsafe extern "win64" fn _heapchk() -> c_int {
    -2 // _HEAPOK
}
/// The part of the command line after the name of the program.
fn arguments<T: Copy + PartialEq + From<u8>>(line: &[T]) -> &[T] {
    let is = |c: T, b: u8| c == T::from(b);
    let mut quoted = false;
    let mut at = 0;
    while at < line.len() && !is(line[at], 0) && (quoted || !is(line[at], b' ')) {
        quoted ^= is(line[at], b'"');
        at += 1;
    }
    while at < line.len() && is(line[at], b' ') {
        at += 1;
    }
    &line[at..]
}
pub unsafe extern "win64" fn _get_narrow_winmain_command_line() -> *const u8 {
    let line = command_line().0;
    arguments(CStr::from_ptr(line).to_bytes_with_nul()).as_ptr()
}
pub unsafe extern "win64" fn _get_wide_winmain_command_line() -> *const u16 {
    let line = command_line().1;
    arguments(std::slice::from_raw_parts(line, wcslen(line) + 1)).as_ptr()
}
pub unsafe extern "win64" fn _malloc_base(n: usize) -> Ptr {
    c::malloc(n)
}
pub unsafe extern "win64" fn _calloc_base(n: usize, size: usize) -> Ptr {
    c::calloc(n, size)
}
pub unsafe extern "win64" fn _free_base(p: Ptr) {
    c::free(p)
}
/// Like realloc, but new memory is zero.
pub unsafe extern "win64" fn _recalloc(p: Ptr, n: usize, size: usize) -> Ptr {
    let old = if p.is_null() { 0 } else { c::malloc_size(p) };
    let Some(bytes) = n.checked_mul(size) else { return std::ptr::null_mut() };
    let new = realloc(p, bytes);
    if !new.is_null() && bytes > old {
        std::ptr::write_bytes((new as *mut u8).add(old), 0, bytes - old);
    }
    new
}

// --- Files ---

pub unsafe extern "win64" fn __stdio_common_vfprintf_s(options: u64, f: File, fmt: *const u8, locale: usize, args: *const u64) -> c_int {
    __stdio_common_vfprintf(options, f, fmt, locale, args)
}
pub unsafe extern "win64" fn __stdio_common_vfwprintf_s(options: u64, f: File, fmt: *const u16, locale: usize, args: *const u64) -> c_int {
    __stdio_common_vfwprintf(options, f, fmt, locale, args)
}
/// The formats of these two may name arguments by number.
pub unsafe extern "win64" fn __stdio_common_vsprintf_p(
    options: u64, buf: *mut u8, size: usize, fmt: *const u8, locale: usize, args: *const u64,
) -> c_int {
    __stdio_common_vsnprintf_s(options | POSITIONS, buf, size, usize::MAX - 1, fmt, locale, args)
}
pub unsafe extern "win64" fn __stdio_common_vswprintf_p(
    options: u64, buf: *mut u16, size: usize, fmt: *const u16, locale: usize, args: *const u64,
) -> c_int {
    __stdio_common_vsnwprintf_s(options | POSITIONS, buf, size, usize::MAX - 1, fmt, locale, args)
}
pub unsafe extern "win64" fn __stdio_common_vswprintf_s(
    options: u64, buf: *mut u16, size: usize, fmt: *const u16, locale: usize, args: *const u64,
) -> c_int {
    __stdio_common_vsnwprintf_s(options, buf, size, usize::MAX - 1, fmt, locale, args)
}
/// The old functions of msvcrt.dll: no NUL if the text does not fit, and -1.
const LEGACY: u64 = 1;
/// In wide formats of these, %s stands for wide text too.
const WIDE_SPECIFIERS: u64 = 4;
pub unsafe extern "win64" fn _vsnprintf(buf: *mut u8, size: usize, fmt: *const u8, args: *const u64) -> c_int {
    __stdio_common_vsprintf(LEGACY, buf, size, fmt, 0, args)
}
pub unsafe extern "win64" fn _vsnwprintf(buf: *mut u16, size: usize, fmt: *const u16, args: *const u64) -> c_int {
    __stdio_common_vswprintf(LEGACY | WIDE_SPECIFIERS, buf, size, fmt, 0, args)
}
/// Only count the letters.
pub unsafe extern "win64" fn _vscprintf(fmt: *const u8, args: *const u64) -> c_int {
    const STANDARD: u64 = 2; // the length is the answer even without room
    __stdio_common_vsprintf(STANDARD, std::ptr::null_mut(), 0, fmt, 0, args)
}
pub unsafe extern "win64" fn _vscwprintf(fmt: *const u16, args: *const u64) -> c_int {
    const STANDARD: u64 = 2;
    __stdio_common_vswprintf(STANDARD | WIDE_SPECIFIERS, std::ptr::null_mut(), 0, fmt, 0, args)
}
/// Newer programs have these inside, and call the functions above. Those of msvcrt.dll look for them there.
pub unsafe extern "win64" fn vsprintf(buf: *mut u8, fmt: *const u8, args: *const u64) -> c_int {
    __stdio_common_vsprintf(LEGACY, buf, usize::MAX, fmt, 0, args)
}
pub unsafe extern "win64" fn vfprintf(f: File, fmt: *const u8, args: *const u64) -> c_int {
    __stdio_common_vfprintf(0, f, fmt, 0, args)
}
pub unsafe extern "win64" fn vprintf(fmt: *const u8, args: *const u64) -> c_int {
    vfprintf(__acrt_iob_func(1), fmt, args)
}
/// For programs of 32 bits: the function with a list, and how many parameters come before it.
pub fn with_list(name: &str) -> Option<(narrow::Slot, usize)> {
    Some(match name {
        "sprintf" => (narrow::slot!(vsprintf)?, 2),
        "fprintf" => (narrow::slot!(vfprintf)?, 2),
        "printf" => (narrow::slot!(vprintf)?, 1),
        "sscanf" => (narrow::slot!(plain_scan)?, 2),
        "sscanf_s" => (narrow::slot!(checked_scan)?, 2),
        "sprintf_s" => (narrow::slot!(checked_format)?, 3),
        "swprintf_s" => (narrow::slot!(checked_format_wide)?, 3),
        "_snwprintf_s" => (narrow::slot!(checked_format_most)?, 4),
        "_snprintf" => (narrow::slot!(_vsnprintf)?, 3),
        "_snwprintf" => (narrow::slot!(_vsnwprintf)?, 3),
        _ => return None,
    })
}
/// Puts the arguments that came in registers before the others, which makes a list of them all.
#[unsafe(naked)]
pub unsafe extern "win64" fn sprintf(_buf: *mut u8, _fmt: *const u8) -> c_int {
    std::arch::naked_asm!(
        "mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea r8, [rsp + 24]", "jmp {vsprintf}", vsprintf = sym vsprintf
    )
}
pub unsafe extern "win64" fn checked_format(buf: *mut u8, size: usize, fmt: *const u8, args: *const u64) -> c_int {
    __stdio_common_vsprintf_s(0, buf, size, fmt, 0, args)
}
pub unsafe extern "win64" fn checked_format_wide(buf: *mut u16, size: usize, fmt: *const u16, args: *const u64) -> c_int {
    __stdio_common_vsnwprintf_s(WIDE_SPECIFIERS, buf, size, usize::MAX - 1, fmt, 0, args)
}
pub unsafe extern "win64" fn checked_format_most(
    buf: *mut u16, size: usize, most: usize, fmt: *const u16, args: *const u64,
) -> c_int {
    __stdio_common_vsnwprintf_s(WIDE_SPECIFIERS, buf, size, most, fmt, 0, args)
}
pub unsafe extern "win64" fn checked_scan(text: *const u8, fmt: Str, args: *const u64) -> c_int {
    const SIZES_FOLLOW: u64 = 1;
    __stdio_common_vsscanf(SIZES_FOLLOW, text, usize::MAX, fmt, 0, args)
}
pub unsafe extern "win64" fn plain_scan(text: *const u8, fmt: Str, args: *const u64) -> c_int {
    __stdio_common_vsscanf(0, text, usize::MAX, fmt, 0, args)
}
#[unsafe(naked)]
pub unsafe extern "win64" fn sscanf(_text: *const u8, _fmt: Str) -> c_int {
    std::arch::naked_asm!(
        "mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea r8, [rsp + 24]", "jmp {f}", f = sym plain_scan
    )
}
#[unsafe(naked)]
pub unsafe extern "win64" fn fprintf(_f: Ptr, _fmt: *const u8) -> c_int {
    std::arch::naked_asm!(
        "mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea r8, [rsp + 24]", "jmp {f}", f = sym vfprintf
    )
}
#[unsafe(naked)]
pub unsafe extern "win64" fn printf(_fmt: *const u8) -> c_int {
    std::arch::naked_asm!(
        "mov [rsp + 16], rdx", "mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea rdx, [rsp + 16]", "jmp {f}", f = sym vprintf
    )
}
#[unsafe(naked)]
pub unsafe extern "win64" fn sprintf_s(_buf: *mut u8, _size: usize, _fmt: *const u8) -> c_int {
    std::arch::naked_asm!("mov [rsp + 32], r9", "lea r9, [rsp + 32]", "jmp {f}", f = sym checked_format)
}
#[unsafe(naked)]
pub unsafe extern "win64" fn swprintf_s(_buf: *mut u16, _size: usize, _fmt: *const u16) -> c_int {
    std::arch::naked_asm!("mov [rsp + 32], r9", "lea r9, [rsp + 32]", "jmp {f}", f = sym checked_format_wide)
}
#[unsafe(naked)]
pub unsafe extern "win64" fn _snprintf(_buf: *mut u8, _size: usize, _fmt: *const u8) -> c_int {
    std::arch::naked_asm!("mov [rsp + 32], r9", "lea r9, [rsp + 32]", "jmp {f}", f = sym _vsnprintf)
}
#[unsafe(naked)]
pub unsafe extern "win64" fn _snwprintf(_buf: *mut u16, _size: usize, _fmt: *const u16) -> c_int {
    std::arch::naked_asm!("mov [rsp + 32], r9", "lea r9, [rsp + 32]", "jmp {f}", f = sym _vsnwprintf)
}
/// The list becomes the fifth argument, which has its place on the stack.
#[unsafe(naked)]
pub unsafe extern "win64" fn _snwprintf_s(_buf: *mut u16, _size: usize, _most: usize, _fmt: *const u16) -> c_int {
    std::arch::naked_asm!(
        "lea rax, [rsp + 40]", "sub rsp, 56", "mov [rsp + 32], rax", "call {f}", "add rsp, 56", "ret",
        f = sym checked_format_most
    )
}
#[unsafe(naked)]
pub unsafe extern "win64" fn sscanf_s(_text: *const u8, _fmt: Str) -> c_int {
    std::arch::naked_asm!(
        "mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea r8, [rsp + 24]", "jmp {f}", f = sym checked_scan
    )
}
pub unsafe extern "win64" fn _cputs(s: Str) -> c_int {
    print!("{}", str_a(s));
    0
}
pub unsafe extern "win64" fn _wfsopen(path: *const u16, mode: *const u16, _share: c_int) -> File {
    _wfopen(path, mode)
}
pub unsafe extern "win64" fn _fsopen(path: Str, mode: Str, _share: c_int) -> File {
    fopen(path, mode)
}
pub unsafe extern "win64" fn _wfopen_s(out: *mut File, path: *const u16, mode: *const u16) -> c_int {
    *out = _wfopen(path, mode);
    if (*out).is_null() { *_errno() } else { 0 }
}
/// The streams of C++ want to use the buffer of a file directly. They get an empty one for
/// each file, so they call the ordinary functions.
pub unsafe extern "win64" fn _get_stream_buffer_pointers(
    f: File, base: *mut *mut usize, next: *mut *mut usize, count: *mut *mut usize,
) -> c_int {
    static EMPTY: Mutex<Option<HashMap<usize, Box<[usize; 3]>>>> = Mutex::new(None);
    let mut all = EMPTY.lock().unwrap();
    let buffer = all.get_or_insert_default().entry(f.0 as usize).or_default();
    **buffer = [0; 3];
    let start = buffer.as_mut_ptr();
    for (i, out) in [base, next, count].into_iter().enumerate() {
        if !out.is_null() {
            *out = start.add(i);
        }
    }
    0
}
pub unsafe extern "win64" fn fgetpos(f: File, out: *mut i64) -> c_int {
    *out = _ftelli64(f);
    if *out < 0 { -1 } else { 0 }
}
pub unsafe extern "win64" fn fsetpos(f: File, at: *const i64) -> c_int {
    _fseeki64(f, *at, 0)
}

// --- The environment and folders ---

/// Sets "NAME=value". An empty value removes the variable.
fn put_variable(text: &str) -> c_int {
    match text.split_once('=') {
        Some((name, value)) if !name.is_empty() => {
            unsafe { if value.is_empty() { std::env::remove_var(name) } else { std::env::set_var(name, value) } };
            0
        }
        _ => -1,
    }
}
pub unsafe extern "win64" fn _putenv(text: Str) -> c_int {
    put_variable(&str_a(text))
}
pub unsafe extern "win64" fn _wputenv(text: *const u16) -> c_int {
    put_variable(&str_w(text))
}
pub unsafe extern "win64" fn _putenv_s(name: Str, value: Str) -> c_int {
    if put_variable(&format!("{}={}", str_a(name), str_a(value))) == 0 { 0 } else { EINVAL }
}
pub unsafe extern "win64" fn _wputenv_s(name: *const u16, value: *const u16) -> c_int {
    if put_variable(&format!("{}={}", str_w(name), str_w(value))) == 0 { 0 } else { EINVAL }
}
fn variable(name: &str) -> Option<String> {
    crate::kernel32::system::variable(name).map(|(_, value)| value)
}
/// The result stays valid, also when the variable changes.
pub unsafe extern "win64" fn _wgetenv(name: *const u16) -> *const u16 {
    static KNOWN: Mutex<Option<HashMap<String, &'static [u16]>>> = Mutex::new(None);
    let Some(value) = variable(&str_w(name)) else { return std::ptr::null() };
    let mut known = KNOWN.lock().unwrap();
    known.get_or_insert_default().entry(value.clone()).or_insert_with(|| wide_z(&value).leak()).as_ptr()
}
pub unsafe extern "win64" fn _wgetenv_s(needed: *mut usize, out: *mut u16, room: usize, name: *const u16) -> c_int {
    const ERANGE: c_int = 34;
    let value = variable(&str_w(name)).map(|v| wide_z(&v)).unwrap_or_default();
    *needed = value.len();
    if room > 0 && !out.is_null() {
        *out = 0;
        if value.len() > room {
            return ERANGE;
        }
        std::ptr::copy_nonoverlapping(value.as_ptr(), out, value.len());
    }
    0
}
pub unsafe extern "win64" fn getenv_s(needed: *mut usize, out: *mut u8, room: usize, name: Str) -> c_int {
    const ERANGE: c_int = 34;
    let value = variable(&str_a(name)).map(|v| [v.as_bytes(), &[0]].concat()).unwrap_or_default();
    *needed = value.len();
    if room > 0 && !out.is_null() {
        *out = 0;
        if value.len() > room {
            return ERANGE;
        }
        std::ptr::copy_nonoverlapping(value.as_ptr(), out, value.len());
    }
    0
}
pub fn wide_z(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
pub unsafe extern "win64" fn _dupenv_s(out: *mut *mut u8, len: *mut usize, name: Str) -> c_int {
    let value = variable(&str_a(name)).map(|v| [v.as_bytes(), &[0]].concat());
    *out = value.as_ref().map_or(std::ptr::null_mut(), |v| allocated(v));
    if !len.is_null() {
        *len = value.map_or(0, |v| v.len());
    }
    0
}
pub unsafe extern "win64" fn _wdupenv_s(out: *mut *mut u16, len: *mut usize, name: *const u16) -> c_int {
    let value = variable(&str_w(name)).map(|v| wide_z(&v));
    *out = value.as_ref().map_or(std::ptr::null_mut(), |v| allocated(v));
    if !len.is_null() {
        *len = value.map_or(0, |v| v.len());
    }
    0
}

/// Copies a path with its NUL to `out`, or to new memory if that is NULL.
unsafe fn give_path<T: Copy>(path: &[T], out: *mut T, room: usize) -> *mut T {
    if out.is_null() {
        return allocated(path);
    }
    if path.len() > room {
        set_errno(ERANGE);
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(path.as_ptr(), out, path.len());
    out
}
pub unsafe extern "win64" fn _getcwd(out: *mut u8, room: c_int) -> *mut u8 {
    let path = crate::kernel32::system::current_directory();
    give_path(&[path.as_bytes(), &[0]].concat(), out, room as usize)
}
pub unsafe extern "win64" fn _wgetcwd(out: *mut u16, room: c_int) -> *mut u16 {
    give_path(&wide_z(&crate::kernel32::system::current_directory()), out, room as usize)
}
pub unsafe extern "win64" fn _fullpath(out: *mut u8, path: Str, room: usize) -> *mut u8 {
    let path = crate::kernel32::files::full_path(&str_a(path));
    give_path(&[path.as_bytes(), &[0]].concat(), out, room)
}
pub unsafe extern "win64" fn _wfullpath(out: *mut u16, path: *const u16, room: usize) -> *mut u16 {
    give_path(&wide_z(&crate::kernel32::files::full_path(&str_w(path))), out, room)
}
pub unsafe extern "win64" fn _chdir(path: Str) -> c_int {
    io_status(std::env::set_current_dir(std_path(&str_a(path))))
}
pub unsafe extern "win64" fn _wchdir(path: *const u16) -> c_int {
    io_status(std::env::set_current_dir(std_path(&str_w(path))))
}
pub unsafe extern "win64" fn _mkdir(path: Str) -> c_int {
    io_status(std::fs::create_dir(std_path(&str_a(path))))
}
pub unsafe extern "win64" fn _wmkdir(path: *const u16) -> c_int {
    io_status(std::fs::create_dir(std_path(&str_w(path))))
}
pub unsafe extern "win64" fn _rmdir(path: Str) -> c_int {
    io_status(std::fs::remove_dir(std_path(&str_a(path))))
}
pub unsafe extern "win64" fn _wrmdir(path: *const u16) -> c_int {
    io_status(std::fs::remove_dir(std_path(&str_w(path))))
}
pub unsafe extern "win64" fn _wremove(path: *const u16) -> c_int {
    io_status(std::fs::remove_file(std_path(&str_w(path))))
}
pub unsafe extern "win64" fn _wunlink(path: *const u16) -> c_int {
    _wremove(path)
}
pub unsafe extern "win64" fn _wrename(from: *const u16, to: *const u16) -> c_int {
    io_status(std::fs::rename(std_path(&str_w(from)), std_path(&str_w(to))))
}
/// Only checks that the file exists, and with 2 that it can be changed.
fn access(path: &str, mode: c_int) -> c_int {
    const EACCES: c_int = 13;
    match std::fs::metadata(std_path(path)) {
        Ok(data) if mode & 2 != 0 && data.permissions().readonly() => {
            set_errno(EACCES);
            -1
        }
        Ok(_) => 0,
        Err(_) => {
            set_errno(ENOENT);
            -1
        }
    }
}
pub unsafe extern "win64" fn _access(path: Str, mode: c_int) -> c_int {
    access(&str_a(path), mode)
}
pub unsafe extern "win64" fn _waccess(path: *const u16, mode: c_int) -> c_int {
    access(&str_w(path), mode)
}

/// Splits a path into the drive, the folder, the name and the extension.
fn split_path(path: &str) -> [&str; 4] {
    let (drive, rest) = if path.as_bytes().get(1) == Some(&b':') { path.split_at(2) } else { ("", path) };
    let (folder, file) = rest.split_at(rest.rfind(['\\', '/']).map_or(0, |i| i + 1));
    let (name, extension) = file.split_at(file.rfind('.').unwrap_or(file.len()));
    [drive, folder, name, extension]
}
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn _splitpath_s(
    path: Str, drive: *mut u8, drive_room: usize, folder: *mut u8, folder_room: usize, name: *mut u8, name_room: usize,
    extension: *mut u8, extension_room: usize,
) -> c_int {
    let path = str_a(path);
    let out = [(drive, drive_room), (folder, folder_room), (name, name_room), (extension, extension_room)];
    for (part, (out, room)) in split_path(&path).into_iter().zip(out) {
        if !out.is_null() {
            let code = append(out, room, 0, [part.as_bytes(), &[0]].concat().as_ptr(), ALL);
            if code != 0 {
                return code;
            }
        }
    }
    0
}
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn _wsplitpath_s(
    path: *const u16, drive: *mut u16, drive_room: usize, folder: *mut u16, folder_room: usize, name: *mut u16,
    name_room: usize, extension: *mut u16, extension_room: usize,
) -> c_int {
    let path = str_w(path);
    let out = [(drive, drive_room), (folder, folder_room), (name, name_room), (extension, extension_room)];
    for (part, (out, room)) in split_path(&path).into_iter().zip(out) {
        if !out.is_null() {
            let code = append(out, room, 0, wide_z(part).as_ptr(), ALL);
            if code != 0 {
                return code;
            }
        }
    }
    0
}
pub unsafe extern "win64" fn _wmakepath_s(
    out: *mut u16, room: usize, drive: *const u16, folder: *const u16, name: *const u16, extension: *const u16,
) -> c_int {
    let [drive, folder, name, extension] =
        [drive, folder, name, extension].map(|p| if p.is_null() { String::new() } else { str_w(p) });
    let mut path = String::new();
    if let Some(letter) = drive.chars().next() {
        path = format!("{letter}:");
    }
    path += &folder;
    if !folder.is_empty() && !folder.ends_with(['\\', '/']) {
        path.push('\\');
    }
    path += &name;
    if !extension.is_empty() && !extension.starts_with('.') {
        path.push('.');
    }
    append(out, room, 0, wide_z(&(path + &extension)).as_ptr(), ALL)
}

// --- Times ---

extern "C" {
    fn tzset();
    static timezone: c_long;
    static daylight: c_int;
    static tzname: [*const c_char; 2];
}
/// Seconds to the west of UTC.
pub unsafe extern "win64" fn __timezone() -> *const i32 {
    static SECONDS: AtomicU32 = AtomicU32::new(0);
    tzset();
    SECONDS.store(timezone as i32 as u32, Relaxed);
    SECONDS.as_ptr() as *const i32
}
pub unsafe extern "win64" fn __tzname() -> *const *const c_char {
    tzset();
    (&raw const tzname) as *const *const c_char
}
pub unsafe extern "win64" fn __daylight() -> *const c_int {
    tzset();
    &raw const daylight
}
pub unsafe extern "win64" fn _tzset() {
    tzset()
}
/// The structure of Windows is shorter than the one of macOS.
unsafe fn store_time(out: *mut [c_int; 9], t: *const i64, convert: Convert) -> c_int {
    let mut tm = Tm { fields: [0; 9], gmtoff: 0, zone: std::ptr::null() };
    if out.is_null() || t.is_null() || *t < 0 || convert(t, &mut tm).is_null() {
        set_errno(EINVAL);
        return EINVAL;
    }
    *out = tm.fields;
    0
}
pub unsafe extern "win64" fn _gmtime64_s(out: *mut [c_int; 9], t: *const i64) -> c_int {
    store_time(out, t, c::gmtime_r)
}
pub unsafe extern "win64" fn _localtime64_s(out: *mut [c_int; 9], t: *const i64) -> c_int {
    store_time(out, t, c::localtime_r)
}
/// Such as "Wed Jan 02 02:03:55 1980\n".
pub unsafe extern "win64" fn asctime(t: *const [c_int; 9]) -> *const c_char {
    thread_local! {
        static TEXT: &'static RefCell<[c_char; 32]> = super::lasting(RefCell::new([0; 32]));
    }
    TEXT.with(|text| {
        let mut text = text.borrow_mut();
        c::strftime(text.as_mut_ptr(), text.len(), c"%a %b %d %H:%M:%S %Y\n".as_ptr(), &full_tm(t));
        text.as_ptr()
    })
}
pub unsafe extern "win64" fn _ctime64(t: *const i64) -> *const c_char {
    let mut tm = [0; 9];
    if _localtime64_s(&mut tm, t) != 0 { std::ptr::null() } else { asctime(&tm) }
}
pub unsafe extern "win64" fn _wctime64(t: *const i64) -> *const u16 {
    thread_local! {
        static TEXT: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
    }
    let text = _ctime64(t);
    if text.is_null() {
        return std::ptr::null();
    }
    TEXT.with_borrow_mut(|wide| {
        *wide = wide_z(&str_a(text));
        wide.as_ptr()
    })
}

// What the streams of C++ need to print times. Both kinds of names are in one text.
const DAYS: &str = ":Sun:Sunday:Mon:Monday:Tue:Tuesday:Wed:Wednesday:Thu:Thursday:Fri:Friday:Sat:Saturday\0";
const MONTHS: &str = ":Jan:January:Feb:February:Mar:March:Apr:April:May:May:Jun:June:Jul:July:Aug:August\
    :Sep:September:Oct:October:Nov:November:Dec:December\0";
pub unsafe extern "win64" fn _Getdays() -> *mut u8 {
    allocated(DAYS.as_bytes())
}
pub unsafe extern "win64" fn _Getmonths() -> *mut u8 {
    allocated(MONTHS.as_bytes())
}
pub unsafe extern "win64" fn _W_Getdays() -> *mut u16 {
    allocated(&DAYS.encode_utf16().collect::<Vec<_>>())
}
pub unsafe extern "win64" fn _W_Getmonths() -> *mut u16 {
    allocated(&MONTHS.encode_utf16().collect::<Vec<_>>())
}
/// Settings that only come back to the two functions below, which do not need them.
pub unsafe extern "win64" fn _Gettnames() -> *mut u8 {
    allocated(&[0u8; 1024])
}
pub unsafe extern "win64" fn _W_Gettnames() -> *mut u8 {
    allocated(&[0u8; 1024])
}
pub unsafe extern "win64" fn _Strftime(buf: *mut c_char, n: usize, fmt: Str, t: *const [c_int; 9], _names: usize) -> usize {
    strftime(buf, n, fmt, t)
}
pub unsafe extern "win64" fn _Wcsftime(buf: *mut u16, n: usize, fmt: *const u16, t: *const [c_int; 9], _names: usize) -> usize {
    wcsftime(buf, n, fmt, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_copies() {
        let mut buf = [1u8; 6];
        unsafe {
            assert_eq!(strcpy_s(buf.as_mut_ptr(), 6, b"abc\0".as_ptr()), 0);
            assert_eq!(strcat_s(buf.as_mut_ptr(), 6, b"de\0".as_ptr()), 0);
            assert_eq!(&buf, b"abcde\0");
            assert_eq!(strncpy_s(buf.as_mut_ptr(), 6, b"1234567\0".as_ptr(), TRUNCATE), STRUNCATE);
            assert_eq!(&buf, b"12345\0");
            assert_eq!(strcpy_s(buf.as_mut_ptr(), 6, b"1234567\0".as_ptr()), ERANGE);
            assert_eq!(buf[0], 0);
        }
    }

    #[test]
    fn wide_numbers() {
        let text = wide_z(" -12.5x");
        let mut end = std::ptr::null();
        unsafe {
            assert_eq!(wcstod(text.as_ptr(), &mut end), -12.5);
            assert_eq!(end.offset_from(text.as_ptr()), 6);
            assert_eq!(wcstol(wide_z("x").as_ptr(), std::ptr::null_mut(), 10), 0);
        }
    }

    #[test]
    fn paths() {
        assert_eq!(split_path(r"Z:\a.b\c.txt"), ["Z:", r"\a.b\", "c", ".txt"]);
        assert_eq!(split_path("c"), ["", "", "c", ""]);
    }

    #[test]
    fn command_line_arguments() {
        assert_eq!(arguments(b"\"a b.exe\"  -x y\0"), b"-x y\0");
        assert_eq!(arguments(b"a.exe\0"), b"\0");
    }
}
