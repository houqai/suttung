//! The "C" locale: the only one supported, and the one every program starts with.
//! In it, a narrow character is one byte with the same value as the wide one.
use crate::kernel32::{str_a, str_w};
use crate::modules::api;
use crate::ucrt::{set_errno, wcscmp, wcslen, Str};
use std::ffi::{c_char, c_int};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const EILSEQ: c_int = 42;

api! {
    _wsetlocale _create_locale _wcreate_locale _free_locale setlocale localeconv ___mb_cur_max_func ___lc_codepage_func mbrtowc wcrtomb mbsrtowcs
    mbtowc mbsrtowcs_s wcsrtombs_s
    strcoll strxfrm wcscoll wcsxfrm strnlen wcsnlen towupper towlower wctype iswctype __initialize_lconv_for_unsigned_char
}

/// Returns NULL for any other locale, which means "not available".
unsafe extern "win64" fn setlocale(_category: c_int, name: Str) -> Str {
    if name.is_null() || matches!(str_a(name).as_str(), "" | "C") { c"C".as_ptr() } else { std::ptr::null() }
}

unsafe extern "win64" fn _wsetlocale(_category: c_int, name: *const u16) -> *const u16 {
    static C: [u16; 2] = [b'C' as u16, 0];
    if name.is_null() || matches!(str_w(name).as_str(), "" | "C") { C.as_ptr() } else { std::ptr::null() }
}
/// Functions with a locale ignore it, so any address will do.
unsafe extern "win64" fn _create_locale(category: c_int, name: Str) -> *const c_char {
    if name.is_null() { name } else { setlocale(category, name) }
}
unsafe extern "win64" fn _wcreate_locale(category: c_int, name: *const u16) -> *const u16 {
    if name.is_null() { name } else { _wsetlocale(category, name) }
}
unsafe extern "win64" fn _free_locale(_locale: usize) {}

/// The Windows `struct lconv`: 10 strings, 8 numbers, then wide copies of 8 strings.
#[repr(C)]
struct Lconv {
    text: [&'static [u8; 2]; 10],
    numbers: [c_char; 8],
    wide: [&'static [u16; 2]; 8],
}
/// The numbers are all "not specified", which is the largest value of `char`.
const fn conventions(unspecified: c_char) -> Lconv {
    Lconv {
        text: [b".\0", b"\0\0", b"\0\0", b"\0\0", b"\0\0", b"\0\0", b"\0\0", b"\0\0", b"\0\0", b"\0\0"],
        numbers: [unspecified; 8],
        wide: [&[b'.' as u16, 0], &[0, 0], &[0, 0], &[0, 0], &[0, 0], &[0, 0], &[0, 0], &[0, 0]],
    }
}
static LCONV: Lconv = conventions(c_char::MAX);
static LCONV_UNSIGNED: Lconv = conventions(-1); // 255 for programs whose `char` has no sign
static IS_CHAR_UNSIGNED: AtomicBool = AtomicBool::new(false);
unsafe extern "win64" fn localeconv() -> *const Lconv {
    if IS_CHAR_UNSIGNED.load(Relaxed) { &LCONV_UNSIGNED } else { &LCONV }
}
/// Programs that were compiled with /J call this at the start.
unsafe extern "win64" fn __initialize_lconv_for_unsigned_char() -> c_int {
    IS_CHAR_UNSIGNED.store(true, Relaxed);
    0
}
unsafe extern "win64" fn ___mb_cur_max_func() -> c_int {
    1
}
unsafe extern "win64" fn ___lc_codepage_func() -> u32 {
    0
}

unsafe extern "win64" fn mbrtowc(out: *mut u16, s: *const u8, n: usize, _state: usize) -> usize {
    if s.is_null() {
        return 0;
    }
    if n == 0 {
        return -2isize as usize; // incomplete
    }
    if !out.is_null() {
        *out = (*s).into();
    }
    (*s != 0) as usize
}
unsafe extern "win64" fn wcrtomb(out: *mut u8, ch: u16, _state: usize) -> usize {
    if out.is_null() {
        return 1;
    }
    match u8::try_from(ch) {
        Ok(b) => {
            *out = b;
            1
        }
        Err(_) => {
            set_errno(EILSEQ);
            usize::MAX
        }
    }
}
unsafe extern "win64" fn mbsrtowcs(out: *mut u16, s: *mut *const u8, n: usize, _state: usize) -> usize {
    let text = *s;
    if out.is_null() {
        return strnlen(text, usize::MAX);
    }
    for i in 0..n {
        *out.add(i) = (*text.add(i)).into();
        if *text.add(i) == 0 {
            *s = std::ptr::null();
            return i;
        }
    }
    *s = text.add(n);
    n
}

unsafe extern "win64" fn mbtowc(out: *mut u16, s: *const u8, n: usize) -> c_int {
    if s.is_null() || n == 0 { 0 } else { mbrtowc(out, s, n, 0) as c_int }
}
// All of the text is converted at once, so nothing is left for a later call.
unsafe extern "win64" fn mbsrtowcs_s(
    count: *mut usize, out: *mut u16, room: usize, from: *mut Str, max: usize, _state: usize,
) -> c_int {
    let result = super::more::mbstowcs_s(count, out, room, *from, max);
    if !out.is_null() && result == 0 {
        *from = std::ptr::null();
    }
    result
}
unsafe extern "win64" fn wcsrtombs_s(
    count: *mut usize, out: *mut u8, room: usize, from: *mut *const u16, max: usize, _state: usize,
) -> c_int {
    let result = super::more::wcstombs_s(count, out, room, *from, max);
    if !out.is_null() && result == 0 {
        *from = std::ptr::null();
    }
    result
}

unsafe extern "win64" fn strcoll(a: Str, b: Str) -> c_int {
    std::ffi::CStr::from_ptr(a).cmp(std::ffi::CStr::from_ptr(b)) as c_int
}
unsafe extern "win64" fn wcscoll(a: *const u16, b: *const u16) -> c_int {
    wcscmp(a, b)
}
unsafe extern "win64" fn strxfrm(out: *mut u8, s: *const u8, n: usize) -> usize {
    transform(out, s, strnlen(s, usize::MAX), n)
}
unsafe extern "win64" fn wcsxfrm(out: *mut u16, s: *const u16, n: usize) -> usize {
    transform(out, s, wcslen(s), n)
}
/// Sort keys are the strings themselves. Copies only if the terminator fits.
unsafe fn transform<T>(out: *mut T, s: *const T, len: usize, room: usize) -> usize {
    if len < room {
        std::ptr::copy_nonoverlapping(s, out, len + 1);
    }
    len
}

unsafe extern "win64" fn strnlen(s: *const u8, n: usize) -> usize {
    (0..n).take_while(|&i| *s.add(i) != 0).count()
}
unsafe extern "win64" fn wcsnlen(s: *const u16, n: usize) -> usize {
    (0..n).take_while(|&i| *s.add(i) != 0).count()
}

/// Applies a conversion that keeps the character one unit long.
fn convert(ch: u16, f: impl Fn(char) -> Option<char>) -> u16 {
    char::from_u32(ch.into()).and_then(f).and_then(|c| u16::try_from(c as u32).ok()).unwrap_or(ch)
}
pub unsafe extern "win64" fn towupper(ch: u16) -> u16 {
    convert(ch, |c| c.to_uppercase().next().filter(|_| c.to_uppercase().len() == 1))
}
unsafe extern "win64" fn towlower(ch: u16) -> u16 {
    convert(ch, |c| c.to_lowercase().next().filter(|_| c.to_lowercase().len() == 1))
}

const UPPER: u16 = 0x01;
const LOWER: u16 = 0x02;
const DIGIT: u16 = 0x04;
const SPACE: u16 = 0x08;
const PUNCT: u16 = 0x10;
const CONTROL: u16 = 0x20;
const BLANK: u16 = 0x40;
const HEX: u16 = 0x80;
const ALPHA: u16 = 0x100;

pub fn classes(ch: u16) -> u16 {
    let Some(c) = char::from_u32(ch.into()) else { return 0 };
    let mut found = 0;
    for (class, yes) in [
        (UPPER, c.is_uppercase()),
        (LOWER, c.is_lowercase()),
        (DIGIT, c.is_ascii_digit()),
        (SPACE, c.is_whitespace()),
        (PUNCT, c.is_ascii_punctuation() || (!c.is_ascii() && !c.is_alphanumeric() && !c.is_whitespace() && !c.is_control())),
        (CONTROL, c.is_control()),
        (BLANK, matches!(c, ' ' | '\t')),
        (HEX, c.is_ascii_hexdigit()),
        (ALPHA, c.is_alphabetic()),
    ] {
        if yes {
            found |= class;
        }
    }
    found
}
pub unsafe extern "win64" fn wctype(name: Str) -> u16 {
    match str_a(name).as_str() {
        "alnum" => ALPHA | DIGIT,
        "alpha" => ALPHA,
        "blank" => BLANK,
        "cntrl" => CONTROL,
        "digit" => DIGIT,
        "graph" => ALPHA | DIGIT | PUNCT,
        "lower" => LOWER,
        // A tab is blank, but not printable; `iswctype` handles that.
        "print" => ALPHA | DIGIT | PUNCT | BLANK,
        "punct" => PUNCT,
        "space" => SPACE,
        "upper" => UPPER,
        "xdigit" => HEX,
        _ => 0,
    }
}
pub unsafe extern "win64" fn iswctype(ch: u16, class: u16) -> c_int {
    const PRINT: u16 = ALPHA | DIGIT | PUNCT | BLANK;
    if ch == b'\t' as u16 && class & PRINT == PRINT {
        return 0;
    }
    (classes(ch) & class).into()
}
