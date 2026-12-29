//! COM (ole32.dll and oleaut32.dll): memory, identifiers and strings. The only class is the
//! list of sound devices.
#![allow(non_snake_case)]
use crate::kernel32::{str_w, Bool};
use crate::modules::api;
use crate::{sys, wasapi};
use gunnlod::com;
use std::cell::Cell;
use std::ffi::{c_void, CStr};

const S_OK: u32 = 0;
const S_FALSE: u32 = 1;
const E_POINTER: u32 = 0x8000_4003;
const E_INVALIDARG: u32 = 0x8007_0057;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const CO_E_CLASSSTRING: u32 = 0x8004_01f3;
const RPC_E_CHANGED_MODE: u32 = 0x8001_0106;

api! {
    CoInitialize CoInitializeEx CoUninitialize OleInitialize OleUninitialize CoCreateInstance CoGetContextToken
    CoTaskMemAlloc CoTaskMemRealloc CoTaskMemFree CoGetMalloc PropVariantClear
    CLSIDFromString IIDFromString StringFromGUID2 CoCreateGuid IsEqualGUID
    SysAllocString SysAllocStringLen SysReAllocStringLen SysFreeString SysStringLen SysStringByteLen
    PropVariantCopy VariantInit VariantClear VariantCopy
    RegisterDragDrop RevokeDragDrop ReleaseStgMedium
    CoInitializeSecurity CoSetProxyBlanket RoInitialize RoUninitialize RoGetActivationFactory RoActivateInstance
    WindowsDuplicateString WindowsCompareStringOrdinal
    WindowsCreateString WindowsCreateStringReference WindowsDeleteString WindowsGetStringRawBuffer WindowsGetStringLen
}
pub const OLEAUT32_ORDINALS: &[(u16, &str)] = &[
    (2, "SysAllocString"),
    (4, "SysAllocStringLen"),
    (5, "SysReAllocStringLen"),
    (6, "SysFreeString"),
    (7, "SysStringLen"),
    (8, "VariantInit"),
    (9, "VariantClear"),
    (10, "VariantCopy"),
    (149, "SysStringByteLen"),
];

type Guid = [u8; 16];

// Kinds of values in a PROPVARIANT that own something.
const VT_BSTR: u16 = 8;
const VT_UNKNOWN: u16 = 13;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_BLOB: u16 = 65;
const VT_CLSID: u16 = 72;
const VT_BYTES: u16 = 0x1011;

thread_local! {
    /// How often this thread was initialized, and with which kind of apartment.
    static APARTMENT: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    static STA: std::cell::RefCell<Option<com::Ref<Context>>> = const { std::cell::RefCell::new(None) };
}

struct Context;
impl com::Class for Context {
    fn interfaces(&self) -> &'static [com::Interface] {
        gunnlod::interfaces!(Context, "Context"; [] {})
    }
}
unsafe extern "win64" fn CoGetContextToken(out: *mut usize) -> u32 {
    const CO_E_NOTINITIALIZED: u32 = 0x8004_01f0;
    static MTA: std::sync::OnceLock<com::Ref<Context>> = std::sync::OnceLock::new();
    if out.is_null() { return E_POINTER }
    // The token borrows the identity of the apartment without taking another reference.
    *out = match APARTMENT.get() {
        (0, _) => return CO_E_NOTINITIALIZED,
        (_, 0) => MTA.get_or_init(|| com::Ref::new(Context)).address(),
        _ => STA.with_borrow_mut(|slot| slot.get_or_insert_with(|| com::Ref::new(Context)).address()),
    };
    S_OK
}

unsafe extern "win64" fn CoInitializeEx(_reserved: usize, flags: u32) -> u32 {
    const APARTMENT_THREADED: u32 = 2;
    let kind = flags & APARTMENT_THREADED;
    match APARTMENT.get() {
        (0, _) => {
            APARTMENT.set((1, kind));
            S_OK
        }
        (n, old) if old == kind => {
            APARTMENT.set((n + 1, kind));
            S_FALSE
        }
        _ => RPC_E_CHANGED_MODE,
    }
}
unsafe extern "win64" fn CoInitialize(reserved: usize) -> u32 {
    CoInitializeEx(reserved, 2)
}
unsafe extern "win64" fn OleInitialize(reserved: usize) -> u32 {
    CoInitializeEx(reserved, 2)
}
unsafe extern "win64" fn CoUninitialize() {
    let (n, kind) = APARTMENT.get();
    APARTMENT.set((n.saturating_sub(1), kind));
    if n == 1 && kind != 0 {
        STA.with_borrow_mut(|slot| drop(slot.take()));
    }
}
unsafe extern "win64" fn OleUninitialize() {
    CoUninitialize()
}
unsafe extern "win64" fn CoCreateInstance(
    class: *const Guid, outer: usize, _context: u32, interface: *const Guid, out: *mut usize,
) -> u32 {
    const CLASS_E_NOAGGREGATION: u32 = 0x8004_0110;
    if out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    if crate::wic::FACTORIES.contains(&*class) && outer == 0 {
        return crate::wic::create_factory(interface, out);
    }
    if *class != wasapi::CLSID_MM_DEVICE_ENUMERATOR {
        return REGDB_E_CLASSNOTREG;
    }
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let object = wasapi::enumerator();
    com::query(com::from_address::<wasapi::Enumerator>(object.address()), interface, out)
}

unsafe extern "win64" fn CoTaskMemAlloc(n: usize) -> *mut c_void {
    sys::malloc(n.max(1))
}
unsafe extern "win64" fn CoTaskMemRealloc(p: *mut c_void, n: usize) -> *mut c_void {
    extern "C" {
        fn realloc(p: *mut c_void, n: usize) -> *mut c_void;
    }
    realloc(p, n.max(1))
}
unsafe extern "win64" fn CoTaskMemFree(p: *mut c_void) {
    sys::free(p)
}
/// The memory of `CoTaskMemAlloc` as an object.
struct Malloc;
impl com::Class for Malloc {
    fn interfaces(&self) -> &'static [com::Interface] {
        const IMALLOC: com::Guid = com::guid(2, 0, 0, 0xc000_0000_0000_0046);
        gunnlod::interfaces!(Malloc, "IMalloc"; [IMALLOC] { Alloc Realloc Free GetSize DidAlloc HeapMinimize })
    }
}
unsafe extern "win64" fn Alloc(_this: usize, n: usize) -> *mut c_void {
    CoTaskMemAlloc(n)
}
unsafe extern "win64" fn Realloc(_this: usize, p: *mut c_void, n: usize) -> *mut c_void {
    CoTaskMemRealloc(p, n)
}
unsafe extern "win64" fn Free(_this: usize, p: *mut c_void) {
    CoTaskMemFree(p)
}
unsafe extern "win64" fn GetSize(_this: usize, p: *mut c_void) -> usize {
    extern "C" {
        fn malloc_size(p: *mut c_void) -> usize;
    }
    if p.is_null() { usize::MAX } else { malloc_size(p) }
}
/// -1 means that it is not known.
unsafe extern "win64" fn DidAlloc(_this: usize, _p: *const c_void) -> i32 {
    -1
}
unsafe extern "win64" fn HeapMinimize(_this: usize) {}
unsafe extern "win64" fn CoGetMalloc(_context: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    com::Ref::new(Malloc).give_to(out);
    S_OK
}
/// Frees what a value owns.
unsafe extern "win64" fn PropVariantClear(value: *mut [usize; 3]) -> u32 {
    if value.is_null() {
        return S_OK;
    }
    match (*value)[0] as u16 {
        VT_BSTR => SysFreeString((*value)[1] as *mut u16),
        VT_LPSTR | VT_LPWSTR => CoTaskMemFree((*value)[1] as *mut c_void),
        VT_CLSID => CoTaskMemFree((*value)[1] as *mut c_void),
        VT_BLOB | VT_BYTES => CoTaskMemFree((*value)[2] as *mut c_void), // the size is in front of it
        VT_UNKNOWN if (*value)[1] != 0 => drop(com::Unknown((*value)[1])),
        _ => {}
    }
    *value = [0; 3];
    S_OK
}
pub unsafe fn clear(value: *mut [usize; 3]) {
    PropVariantClear(value);
}
pub unsafe fn copy(out: *mut [usize; 3], value: *const [usize; 3]) -> u32 {
    PropVariantCopy(out, value)
}

unsafe extern "win64" fn PropVariantCopy(out: *mut [usize; 3], value: *const [usize; 3]) -> u32 {
    let copy = |p: usize, len: usize| {
        let new = CoTaskMemAlloc(len);
        std::ptr::copy_nonoverlapping(p as *const u8, new as *mut u8, len);
        new as usize
    };
    let mut new = *value;
    match new[0] as u16 {
        VT_BSTR => new[1] = SysAllocStringLen(new[1] as *const u16, SysStringLen(new[1] as *const u16)) as usize,
        VT_LPSTR => new[1] = copy(new[1], CStr::from_ptr(new[1] as *const i8).to_bytes_with_nul().len()),
        VT_LPWSTR => new[1] = copy(new[1], ((0..).take_while(|&i| *(new[1] as *const u16).add(i) != 0).count() + 1) * 2),
        VT_CLSID => new[1] = copy(new[1], size_of::<Guid>()),
        VT_BLOB | VT_BYTES => new[2] = copy(new[2], new[1] as u32 as usize),
        VT_UNKNOWN => std::mem::forget(com::Unknown::new(new[1])),
        _ => {}
    }
    *out = new;
    S_OK
}
// A VARIANT looks the same, but only texts can own something here.
unsafe extern "win64" fn VariantInit(value: *mut [usize; 3]) {
    *value = [0; 3];
}
unsafe extern "win64" fn VariantClear(value: *mut [usize; 3]) -> u32 {
    PropVariantClear(value)
}
unsafe extern "win64" fn VariantCopy(out: *mut [usize; 3], value: *const [usize; 3]) -> u32 {
    PropVariantClear(out);
    PropVariantCopy(out, value)
}

// Nothing can be dropped on windows yet.
unsafe extern "win64" fn RegisterDragDrop(_hwnd: usize, _target: usize) -> u32 {
    S_OK
}
unsafe extern "win64" fn RevokeDragDrop(_hwnd: usize) -> u32 {
    S_OK
}
unsafe extern "win64" fn ReleaseStgMedium(_medium: usize) {}

/// Parses `{00112233-4455-6677-8899-aabbccddeeff}`. The first three numbers are little-endian.
fn parse_guid(text: &str) -> Option<Guid> {
    let inner = text.strip_prefix('{')?.strip_suffix('}')?;
    let shape = inner.bytes().enumerate().all(|(i, c)| match i {
        8 | 13 | 18 | 23 => c == b'-',
        _ => c.is_ascii_hexdigit(),
    });
    if inner.len() != 36 || !shape {
        return None;
    }
    let digits = inner.replace('-', "");
    let mut out = [0; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digits[i * 2..i * 2 + 2], 16).ok()?;
    }
    out[..4].reverse();
    out[4..6].reverse();
    out[6..8].reverse();
    Some(out)
}
pub fn format_guid(mut g: Guid) -> String {
    g[..4].reverse();
    g[4..6].reverse();
    g[6..8].reverse();
    let hex = |r: std::ops::Range<usize>| g[r].iter().map(|b| format!("{b:02X}")).collect::<String>();
    format!("{{{}-{}-{}-{}-{}}}", hex(0..4), hex(4..6), hex(6..8), hex(8..10), hex(10..16))
}
unsafe extern "win64" fn CLSIDFromString(text: *const u16, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = [0; 16];
    if text.is_null() {
        return S_OK;
    }
    match parse_guid(&str_w(text)) {
        Some(guid) => {
            *out = guid;
            S_OK
        }
        None => CO_E_CLASSSTRING,
    }
}
unsafe extern "win64" fn IIDFromString(text: *const u16, out: *mut Guid) -> u32 {
    CLSIDFromString(text, out)
}
/// Returns the length with the NUL, or 0 if there is no room.
unsafe extern "win64" fn StringFromGUID2(guid: *const Guid, out: *mut u16, room: i32) -> i32 {
    let text: Vec<u16> = format_guid(*guid).encode_utf16().chain([0]).collect();
    if room < text.len() as i32 {
        return 0;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    text.len() as i32
}
pub unsafe extern "win64" fn CoCreateGuid(out: *mut Guid) -> u32 {
    extern "C" {
        fn arc4random_buf(p: *mut c_void, n: usize);
    }
    arc4random_buf(out as *mut c_void, 16);
    // Marks it as a random one, version 4.
    (*out)[7] = (*out)[7] & 0x0f | 0x40;
    (*out)[8] = (*out)[8] & 0x3f | 0x80;
    S_OK
}
unsafe extern "win64" fn IsEqualGUID(a: *const Guid, b: *const Guid) -> Bool {
    (*a == *b) as Bool
}

// --- BSTR: a text with its length in bytes in front of it ---

const HEADER: usize = 16; // keeps the text aligned

unsafe extern "win64" fn SysAllocStringLen(text: *const u16, len: u32) -> *mut u16 {
    let bytes = len as usize * 2;
    let p = sys::calloc(1, HEADER + bytes + 2) as *mut u8;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    let start = p.add(HEADER);
    *(start as *mut u32).sub(1) = bytes as u32;
    if !text.is_null() {
        std::ptr::copy_nonoverlapping(text as *const u8, start, bytes);
    }
    start as *mut u16
}
/// The new text may be a part of the old one.
unsafe extern "win64" fn SysReAllocStringLen(place: *mut *mut u16, text: *const u16, len: u32) -> i32 {
    let new = SysAllocStringLen(text, len);
    if new.is_null() {
        return 0;
    }
    SysFreeString(std::mem::replace(&mut *place, new));
    1
}
unsafe extern "win64" fn SysAllocString(text: *const u16) -> *mut u16 {
    if text.is_null() {
        return std::ptr::null_mut();
    }
    let len = (0..).take_while(|&i| *text.add(i) != 0).count();
    SysAllocStringLen(text, len as u32)
}
unsafe extern "win64" fn SysFreeString(text: *mut u16) {
    if !text.is_null() {
        sys::free((text as *mut u8).sub(HEADER) as *mut c_void);
    }
}
unsafe extern "win64" fn SysStringByteLen(text: *const u16) -> u32 {
    if text.is_null() { 0 } else { *(text as *const u32).sub(1) }
}
unsafe extern "win64" fn SysStringLen(text: *const u16) -> u32 {
    SysStringByteLen(text) / 2
}

// Security only matters between processes.
unsafe extern "win64" fn CoInitializeSecurity() -> u32 {
    S_OK
}
unsafe extern "win64" fn CoSetProxyBlanket() -> u32 {
    S_OK
}

// --- The Windows Runtime. It has texts, but no classes. ---

/// What an HSTRING points to. An empty text is a null pointer.
#[repr(C)]
struct RuntimeText {
    /// Whether it has memory of its own, which follows.
    owned: u32,
    len: u32,
    text: *const u16,
}

unsafe extern "win64" fn RoInitialize(kind: u32) -> u32 {
    const MULTITHREADED: u32 = 1;
    CoInitializeEx(0, if kind == MULTITHREADED { 0 } else { 2 })
}
unsafe extern "win64" fn RoUninitialize() {
    CoUninitialize()
}
unsafe extern "win64" fn RoGetActivationFactory(_class: *const RuntimeText, _id: usize, out: *mut usize) -> u32 {
    *out = 0;
    REGDB_E_CLASSNOTREG
}
unsafe extern "win64" fn RoActivateInstance(_class: *const RuntimeText, out: *mut usize) -> u32 {
    *out = 0;
    REGDB_E_CLASSNOTREG
}
/// The program provides the memory and keeps the text alive.
unsafe extern "win64" fn WindowsCreateStringReference(
    text: *const u16, len: u32, header: *mut RuntimeText, out: *mut *mut RuntimeText,
) -> u32 {
    if header.is_null() || out.is_null() || len > 0 && text.is_null() {
        return E_INVALIDARG;
    }
    *header = RuntimeText { owned: 0, len, text };
    *out = if len == 0 { std::ptr::null_mut() } else { header };
    S_OK
}
unsafe extern "win64" fn WindowsCreateString(text: *const u16, len: u32, out: *mut *mut RuntimeText) -> u32 {
    if out.is_null() || len > 0 && text.is_null() {
        return E_INVALIDARG;
    }
    *out = std::ptr::null_mut();
    if len > 0 {
        let new = sys::malloc(size_of::<RuntimeText>() + (len as usize + 1) * 2) as *mut RuntimeText;
        let copy = new.add(1) as *mut u16;
        std::ptr::copy_nonoverlapping(text, copy, len as usize);
        *copy.add(len as usize) = 0;
        *new = RuntimeText { owned: 1, len, text: copy };
        *out = new;
    }
    S_OK
}
unsafe extern "win64" fn WindowsDuplicateString(text: *const RuntimeText, out: *mut *mut RuntimeText) -> u32 {
    let mut len = 0;
    let start = WindowsGetStringRawBuffer(text, &mut len);
    WindowsCreateString(start, len, out)
}
unsafe extern "win64" fn WindowsCompareStringOrdinal(a: *const RuntimeText, b: *const RuntimeText, out: *mut i32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let [a, b] = [a, b].map(|text| {
        let mut len = 0;
        let start = WindowsGetStringRawBuffer(text, &mut len);
        std::slice::from_raw_parts(start, len as usize)
    });
    *out = a.cmp(b) as i32;
    S_OK
}
unsafe extern "win64" fn WindowsDeleteString(text: *mut RuntimeText) -> u32 {
    if !text.is_null() && (*text).owned != 0 {
        sys::free(text as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn WindowsGetStringRawBuffer(text: *const RuntimeText, len: *mut u32) -> *const u16 {
    static EMPTY: u16 = 0;
    let (units, start) = if text.is_null() { (0, &EMPTY as *const u16) } else { ((*text).len, (*text).text) };
    if !len.is_null() {
        *len = units;
    }
    start
}
unsafe extern "win64" fn WindowsGetStringLen(text: *const RuntimeText) -> u32 {
    if text.is_null() { 0 } else { (*text).len }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guids() {
        let text = "{00112233-4455-6677-8899-AABBCCDDEEFF}";
        let guid = parse_guid(text).unwrap();
        assert_eq!(guid[..9], [0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88]);
        assert_eq!(format_guid(guid), text);
        assert_eq!(parse_guid("{0011223-34455-6677-8899-AABBCCDDEEFF}"), None);
        assert_eq!(parse_guid("00112233-4455-6677-8899-AABBCCDDEEFF"), None);
    }
}
