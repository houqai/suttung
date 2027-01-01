//! COM (ole32.dll and oleaut32.dll): apartments, memory streams, identifiers and strings.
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
    CoInitialize CoInitializeEx CoUninitialize OleInitialize OleUninitialize CoCreateInstance CoGetContextToken CoGetApartmentType
    CoTaskMemAlloc CoTaskMemRealloc CoTaskMemFree CoGetMalloc PropVariantClear
    CLSIDFromString IIDFromString StringFromCLSID StringFromGUID2 CoCreateGuid IsEqualGUID
    SysAllocString SysAllocStringLen SysReAllocStringLen SysFreeString SysStringLen SysStringByteLen
    GetErrorInfo SetErrorInfo
    PropVariantCopy VariantInit VariantClear VariantCopy
    RegisterDragDrop RevokeDragDrop ReleaseStgMedium CreateStreamOnHGlobal GetHGlobalFromStream
    CoInitializeSecurity CoSetProxyBlanket RoInitialize RoUninitialize RoGetActivationFactory RoActivateInstance
    RoSetErrorReportingFlags RoGetErrorReportingFlags RoOriginateError RoOriginateErrorW RoTransformError RoTransformErrorW
    RoClearError GetRestrictedErrorInfo SetRestrictedErrorInfo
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
    (11, "VariantCopyInd"),
    (12, "VariantChangeType"),
    (15, "SafeArrayCreate"),
    (16, "SafeArrayDestroy"),
    (17, "SafeArrayGetDim"),
    (18, "SafeArrayGetElemsize"),
    (19, "SafeArrayGetUBound"),
    (20, "SafeArrayGetLBound"),
    (21, "SafeArrayLock"),
    (22, "SafeArrayUnlock"),
    (23, "SafeArrayAccessData"),
    (24, "SafeArrayUnaccessData"),
    (25, "SafeArrayGetElement"),
    (26, "SafeArrayPutElement"),
    (147, "VariantChangeTypeEx"),
    (148, "SafeArrayPtrOfIndex"),
    (411, "SafeArrayCreateVector"),
    (200, "GetErrorInfo"),
    (201, "SetErrorInfo"),
];

type Guid = [u8; 16];

// Kinds of values in a PROPVARIANT that own something.
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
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
    static ERROR_INFO: std::cell::RefCell<Option<com::Unknown>> = const { std::cell::RefCell::new(None) };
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
unsafe extern "win64" fn CoGetApartmentType(kind: *mut i32, qualifier: *mut i32) -> u32 {
    const CO_E_NOTINITIALIZED: u32 = 0x8004_01f0;
    const APTTYPE_CURRENT: i32 = -1;
    const APTTYPE_STA: i32 = 0;
    const APTTYPE_MTA: i32 = 1;
    if kind.is_null() || qualifier.is_null() {
        return E_INVALIDARG;
    }
    *qualifier = 0;
    match APARTMENT.get() {
        (0, _) => {
            *kind = APTTYPE_CURRENT;
            CO_E_NOTINITIALIZED
        }
        (_, 0) => {
            *kind = APTTYPE_MTA;
            S_OK
        }
        _ => {
            *kind = APTTYPE_STA;
            S_OK
        }
    }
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
    if gunnlod::ddraw::CLASSES.contains(&*class) && outer == 0 {
        return gunnlod::ddraw::create_instance(&*class, interface, out);
    }
    if crate::dsound::CLASSES.contains(&*class) && outer == 0 {
        return crate::dsound::create_instance(interface, out);
    }
    if let (Some(result), 0) = (crate::dmusic::create_instance(&*class, interface, out), outer) {
        return result;
    }
    if let Some(result) = crate::directx::create_instance(&*class, outer, interface, out) {
        return result;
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
    sys::realloc(p, n.max(1))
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
    if p.is_null() { usize::MAX } else { sys::malloc_size(p) }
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
/// VARIANT and PROPVARIANT: the kind, and then a number of 64 bits, an address, or a length with an address.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct Value(pub [usize; 3]);
impl narrow::Shape for Value {
    type Guest = [u32; 4];
    const SAME: bool = false;
    unsafe fn widen(from: &[u32; 4]) -> Self {
        let kind = from[0] as u16;
        let (low, high) = (from[2] as usize, from[3] as usize);
        // A list is a length with an address.
        let is_pair = kind == VT_BLOB || kind & 0xf000 == VT_BYTES & 0xf000;
        let (a, b) = if is_pair { (low, high) } else { (low | high << 32, 0) };
        // The other half next to an address may be anything.
        let is_address = matches!(kind, VT_BSTR | VT_DISPATCH | VT_UNKNOWN | VT_LPSTR | VT_LPWSTR | VT_CLSID);
        Value([from[0] as usize | (from[1] as usize) << 32, if is_address { low } else { a }, b])
    }
    unsafe fn narrow(&self) -> [u32; 4] {
        let [kind, a, b] = self.0;
        let is_pair = kind as u16 == VT_BLOB || kind as u16 & 0xf000 == VT_BYTES & 0xf000;
        [kind as u32, (kind >> 32) as u32, a as u32, if is_pair { b as u32 } else { (a >> 32) as u32 }]
    }
}
/// For the types that other modules have for it.
macro_rules! same_as_value {
    ($t:ty) => {
        impl narrow::Shape for $t {
            type Guest = [u32; 4];
            const SAME: bool = false;
            unsafe fn widen(from: &[u32; 4]) -> Self {
                std::mem::transmute(<$crate::ole32::Value as narrow::Shape>::widen(from))
            }
            unsafe fn narrow(&self) -> [u32; 4] {
                narrow::Shape::narrow(&*(self as *const Self).cast::<$crate::ole32::Value>())
            }
        }
    };
}
pub(crate) use same_as_value;

/// Frees what a value owns.
unsafe extern "win64" fn PropVariantClear(value: *mut Value) -> u32 {
    if value.is_null() {
        return S_OK;
    }
    match (*value).0[0] as u16 {
        VT_BSTR => SysFreeString((*value).0[1] as *mut u16),
        VT_LPSTR | VT_LPWSTR => CoTaskMemFree((*value).0[1] as *mut c_void),
        VT_CLSID => CoTaskMemFree((*value).0[1] as *mut c_void),
        VT_BLOB | VT_BYTES => CoTaskMemFree((*value).0[2] as *mut c_void), // the size is in front of it
        VT_DISPATCH | VT_UNKNOWN if (*value).0[1] != 0 => drop(com::Unknown((*value).0[1])),
        _ => {}
    }
    *value = Value([0; 3]);
    S_OK
}
/// Puts a copy of a value in the place of another one.
pub unsafe fn replace(out: *mut Value, value: *const Value) -> u32 {
    VariantCopy(out, value)
}
/// The content of a BSTR, which may be null.
pub unsafe fn text_of(text: usize) -> String {
    let len = SysStringLen(text as *const u16) as usize;
    if len == 0 { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(text as *const u16, len)) }
}
pub unsafe fn new_text(text: &str) -> usize {
    let units: Vec<u16> = text.encode_utf16().collect();
    SysAllocStringLen(units.as_ptr(), units.len() as u32) as usize
}
pub unsafe fn malloc(out: *mut usize) -> u32 {
    CoGetMalloc(1, out)
}
pub unsafe fn clear(value: *mut Value) {
    PropVariantClear(value);
}
pub unsafe fn copy(out: *mut Value, value: *const Value) -> u32 {
    PropVariantCopy(out, value)
}

unsafe extern "win64" fn PropVariantCopy(out: *mut Value, value: *const Value) -> u32 {
    let copy = |p: usize, len: usize| {
        let new = CoTaskMemAlloc(len);
        std::ptr::copy_nonoverlapping(p as *const u8, new as *mut u8, len);
        new as usize
    };
    let mut new = (*value).0;
    match new[0] as u16 {
        VT_BSTR => new[1] = SysAllocStringLen(new[1] as *const u16, SysStringLen(new[1] as *const u16)) as usize,
        VT_LPSTR => new[1] = copy(new[1], CStr::from_ptr(new[1] as *const i8).to_bytes_with_nul().len()),
        VT_LPWSTR => new[1] = copy(new[1], ((0..).take_while(|&i| *(new[1] as *const u16).add(i) != 0).count() + 1) * 2),
        VT_CLSID => new[1] = copy(new[1], size_of::<Guid>()),
        VT_BLOB | VT_BYTES => new[2] = copy(new[2], new[1] as u32 as usize),
        VT_DISPATCH | VT_UNKNOWN => std::mem::forget(com::Unknown::new(new[1])),
        _ => {}
    }
    *out = Value(new);
    S_OK
}
// A VARIANT looks the same, but only texts can own something here.
unsafe extern "win64" fn VariantInit(value: *mut Value) {
    *value = Value([0; 3]);
}
unsafe extern "win64" fn VariantClear(value: *mut Value) -> u32 {
    PropVariantClear(value)
}
unsafe extern "win64" fn VariantCopy(out: *mut Value, value: *const Value) -> u32 {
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
/// The program frees the text with CoTaskMemFree.
unsafe extern "win64" fn StringFromCLSID(guid: *const Guid, out: *mut *mut u16) -> u32 {
    const E_OUTOFMEMORY: u32 = 0x8007_000e;
    const LEN: usize = 39;
    *out = CoTaskMemAlloc(LEN * 2).cast();
    if (*out).is_null() {
        return E_OUTOFMEMORY;
    }
    StringFromGUID2(guid, *out, LEN as i32);
    S_OK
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
narrow::unknown!(RuntimeText);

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
// Errors of the Windows Runtime can carry a text for debuggers. There is no debugger, so nothing is kept. The flags
// only say how errors are reported.
static ERROR_FLAGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1); // RO_ERROR_REPORTING_USESETERRORINFO
unsafe extern "win64" fn RoSetErrorReportingFlags(flags: u32) -> u32 {
    ERROR_FLAGS.store(flags, std::sync::atomic::Ordering::Relaxed);
    S_OK
}
unsafe extern "win64" fn RoGetErrorReportingFlags(out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    *out = ERROR_FLAGS.load(std::sync::atomic::Ordering::Relaxed);
    S_OK
}
unsafe extern "win64" fn RoOriginateError(_error: u32, _message: *const RuntimeText) -> Bool {
    0
}
unsafe extern "win64" fn RoOriginateErrorW(_error: u32, _len: u32, _message: *const u16) -> Bool {
    0
}
unsafe extern "win64" fn RoTransformError(_old: u32, _new: u32, _message: *const RuntimeText) -> Bool {
    0
}
unsafe extern "win64" fn RoTransformErrorW(_old: u32, _new: u32, _len: u32, _message: *const u16) -> Bool {
    0
}
unsafe extern "win64" fn RoClearError() {}
unsafe extern "win64" fn GetRestrictedErrorInfo(out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    S_FALSE
}
unsafe extern "win64" fn SetRestrictedErrorInfo(_info: usize) -> u32 {
    S_OK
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

// --- IStream on an HGLOBAL ---

const STG_E_INVALIDFUNCTION: u32 = 0x8003_0001;
const STG_E_INVALIDPOINTER: u32 = 0x8003_0009;
const OWN_HGLOBAL_STREAM: com::Guid = com::guid(0x7375_7474, 0x756e, 0x6701, 0x4847_4c4f_4241_4c53);

struct GlobalBuffer {
    handle: *mut c_void,
    size: usize,
    capacity: usize,
    delete_on_release: bool,
}
unsafe impl Send for GlobalBuffer {}
impl Drop for GlobalBuffer {
    fn drop(&mut self) {
        if self.delete_on_release && !self.handle.is_null() {
            unsafe { crate::kernel32::system::GlobalFree(self.handle) };
        }
    }
}
impl GlobalBuffer {
    fn resize(&mut self, needed: usize) -> bool {
        if needed > isize::MAX as usize { return false }
        if needed <= self.capacity && !self.handle.is_null() {
            return true;
        }
        let next = needed.max(1);
        let p = unsafe { sys::realloc(self.handle, next) };
        if p.is_null() {
            return false;
        }
        if next > self.capacity {
            unsafe { (p as *mut u8).add(self.capacity).write_bytes(0, next - self.capacity) };
        }
        self.handle = p;
        self.capacity = next;
        true
    }
}
struct GlobalStream {
    buffer: std::sync::Arc<std::sync::Mutex<GlobalBuffer>>,
    at: std::sync::Mutex<usize>,
}
impl com::Class for GlobalStream {
    fn interfaces(&self) -> &'static [com::Interface] {
        const ISEQUENTIAL_STREAM: com::Guid = com::guid(0x0c73_3a30, 0x2a1c, 0x11ce, 0xade5_00aa_0044_773d);
        const ISTREAM: com::Guid = com::guid(0x0000_000c, 0, 0, 0xc000_0000_0000_0046);
        gunnlod::interfaces!(GlobalStream, "IStream"; [ISTREAM, ISEQUENTIAL_STREAM, OWN_HGLOBAL_STREAM] {
            StreamRead StreamWrite StreamSeek StreamSetSize StreamCopyTo StreamCommit StreamRevert
            StreamLockRegion StreamUnlockRegion StreamStat StreamClone
        })
    }
}
unsafe extern "win64" fn StreamRead(this: com::This<GlobalStream>, out: *mut u8, len: u32, done: *mut u32) -> u32 {
    if out.is_null() && len > 0 {
        return STG_E_INVALIDPOINTER;
    }
    let buffer = this.buffer.lock().unwrap();
    let mut at = this.at.lock().unwrap();
    let left = buffer.size.saturating_sub(*at);
    let n = (len as usize).min(left);
    if n > 0 {
        std::ptr::copy_nonoverlapping((buffer.handle as *const u8).add(*at), out, n);
        *at += n;
    }
    if !done.is_null() {
        *done = n as u32;
    }
    if n < len as usize { S_FALSE } else { S_OK }
}
unsafe extern "win64" fn StreamWrite(this: com::This<GlobalStream>, data: *const u8, len: u32, done: *mut u32) -> u32 {
    if data.is_null() && len > 0 {
        return STG_E_INVALIDPOINTER;
    }
    let mut buffer = this.buffer.lock().unwrap();
    let mut at = this.at.lock().unwrap();
    let Some(end) = at.checked_add(len as usize) else { return 0x8007_000e };
    if len > 0 && end > buffer.size && !buffer.resize(end) {
        return 0x8007_000e; // E_OUTOFMEMORY
    }
    if len > 0 {
        // A clone can still have its old position after SetSize truncated the shared stream.
        if *at > buffer.size {
            (buffer.handle as *mut u8).add(buffer.size).write_bytes(0, *at - buffer.size);
        }
        std::ptr::copy_nonoverlapping(data, (buffer.handle as *mut u8).add(*at), len as usize);
        *at = end;
        buffer.size = buffer.size.max(end);
    }
    if !done.is_null() {
        *done = len;
    }
    S_OK
}
unsafe extern "win64" fn StreamSeek(this: com::This<GlobalStream>, delta: i64, from: u32, out: *mut u64) -> u32 {
    let size = this.buffer.lock().unwrap().size as i64;
    let mut at = this.at.lock().unwrap();
    let base = match from {
        0 => 0,
        1 => *at as i64,
        2 => size,
        _ => return STG_E_INVALIDFUNCTION,
    };
    let Some(next) = base.checked_add(delta).filter(|n| *n >= 0) else { return STG_E_INVALIDFUNCTION };
    *at = next as usize;
    if !out.is_null() {
        *out = next as u64;
    }
    S_OK
}
unsafe extern "win64" fn StreamSetSize(this: com::This<GlobalStream>, size: u64) -> u32 {
    let mut buffer = this.buffer.lock().unwrap();
    let size = size as usize;
    if size > buffer.size && !buffer.resize(size) {
        return 0x8007_000e;
    }
    if size > buffer.size {
        (buffer.handle as *mut u8).add(buffer.size).write_bytes(0, size - buffer.size);
    }
    buffer.size = size;
    S_OK
}
unsafe extern "win64" fn StreamCopyTo(
    this: com::This<GlobalStream>, target: usize, len: u64, read_out: *mut u64, written_out: *mut u64,
) -> u32 {
    if target == 0 {
        return STG_E_INVALIDPOINTER;
    }
    // Limit the copy to the original data even if the target is a clone that appends to this buffer.
    let mut left = {
        let buffer = this.buffer.lock().unwrap();
        let at = this.at.lock().unwrap();
        (len as usize).min(buffer.size.saturating_sub(*at))
    };
    let mut chunk = vec![0; left.min(64 * 1024)];
    let (mut read_total, mut written_total) = (0u64, 0u64);
    let write: unsafe extern "win64" fn(usize, *const u8, u32, *mut u32) -> u32 =
        narrow::method(target, 4);
    let mut hr = S_OK;
    while left > 0 {
        let mut read = 0;
        StreamRead(this, chunk.as_mut_ptr(), left.min(chunk.len()) as u32, &mut read);
        if read == 0 { break }
        left -= read as usize;
        read_total += read as u64;
        let mut written = 0;
        hr = write(target, chunk.as_ptr(), read, &mut written);
        written_total += written as u64;
        if hr != S_OK { break }
        if written != read {
            hr = 0x8003_0070; // STG_E_MEDIUMFULL
            break;
        }
    }
    if !read_out.is_null() {
        *read_out = read_total;
    }
    if !written_out.is_null() {
        *written_out = written_total;
    }
    hr
}
unsafe extern "win64" fn StreamCommit(_this: com::This<GlobalStream>, _flags: u32) -> u32 {
    S_OK
}
unsafe extern "win64" fn StreamRevert(_this: com::This<GlobalStream>) -> u32 {
    S_OK
}
unsafe extern "win64" fn StreamLockRegion(_this: com::This<GlobalStream>, _at: u64, _len: u64, _kind: u32) -> u32 {
    STG_E_INVALIDFUNCTION
}
unsafe extern "win64" fn StreamUnlockRegion(_this: com::This<GlobalStream>, _at: u64, _len: u64, _kind: u32) -> u32 {
    STG_E_INVALIDFUNCTION
}
#[repr(C)]
struct StatStg {
    name: *mut u16,
    kind: u32,
    size: u64,
    mtime: u64,
    ctime: u64,
    atime: u64,
    mode: u32,
    locks: u32,
    clsid: Guid,
    state_bits: u32,
    reserved: u32,
}
narrow::shape!(StatStg { name: *mut u16, kind: u32, size: u64, mtime: u64, ctime: u64, atime: u64, mode: u32, locks: u32,
    clsid: Guid, state_bits: u32, reserved: u32 });
unsafe extern "win64" fn StreamStat(this: com::This<GlobalStream>, out: *mut StatStg, _flags: u32) -> u32 {
    if out.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let size = this.buffer.lock().unwrap().size as u64;
    out.write(StatStg {
        name: std::ptr::null_mut(), kind: 2, size, mtime: 0, ctime: 0, atime: 0, mode: 0, locks: 0,
        clsid: [0; 16], state_bits: 0, reserved: 0,
    });
    S_OK
}
unsafe extern "win64" fn StreamClone(this: com::This<GlobalStream>, out: *mut usize) -> u32 {
    if out.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let at = *this.at.lock().unwrap();
    com::Ref::new(GlobalStream { buffer: this.buffer.clone(), at: std::sync::Mutex::new(at) }).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn CreateStreamOnHGlobal(handle: *mut c_void, delete_on_release: Bool, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let (handle, size, capacity) = if handle.is_null() {
        let p = crate::kernel32::system::GlobalAlloc(0x40, 1);
        if p.is_null() {
            return 0x8007_000e;
        }
        (p, 0, 1)
    } else {
        let n = crate::kernel32::system::GlobalSize(handle);
        (handle, n, n)
    };
    let buffer = std::sync::Arc::new(std::sync::Mutex::new(GlobalBuffer {
        handle, size, capacity, delete_on_release: delete_on_release != 0,
    }));
    com::Ref::new(GlobalStream { buffer, at: std::sync::Mutex::new(0) }).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetHGlobalFromStream(stream: usize, out: *mut *mut c_void) -> u32 {
    if stream == 0 || out.is_null() {
        return E_INVALIDARG;
    }
    let mut found = 0usize;
    let qi: unsafe extern "win64" fn(usize, *const com::Guid, *mut usize) -> u32 =
        narrow::method(stream, 0);
    if qi(stream, &OWN_HGLOBAL_STREAM, &mut found) != S_OK {
        return E_INVALIDARG;
    }
    let object = com::from_address::<GlobalStream>(found).get();
    let release: unsafe extern "win64" fn(usize) -> u32 =
        narrow::method(found, 2);
    release(found);
    let Some(object) = object else { return E_INVALIDARG };
    *out = object.buffer.lock().unwrap().handle;
    S_OK
}
unsafe extern "win64" fn GetErrorInfo(reserved: u32, out: *mut usize) -> u32 {
    if reserved != 0 || out.is_null() {
        return E_INVALIDARG;
    }
    match ERROR_INFO.with_borrow_mut(Option::take) {
        Some(info) => {
            *out = info.0;
            std::mem::forget(info);
            S_OK
        }
        None => {
            *out = 0;
            S_FALSE
        }
    }
}
unsafe extern "win64" fn SetErrorInfo(reserved: u32, info: usize) -> u32 {
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let next = if info != 0 {
        let add_ref: unsafe extern "win64" fn(usize) -> u32 =
            narrow::method(info, 1);
        add_ref(info);
        Some(com::Unknown(info))
    } else {
        None
    };
    // Release may reenter COM. Drop the old reference after releasing the borrow.
    drop(ERROR_INFO.replace(next));
    S_OK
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
