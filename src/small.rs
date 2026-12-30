//! System DLLs of which only a few functions exist here: d3d9, dwmapi, uxtheme, uiautomationcore,
//! shlwapi, dsound, xinput, hid, secur32, wininet, avrt, propsys, wtsapi32 and dbghelp.
#![allow(non_snake_case)]
use crate::kernel32::{str_w, unix_path, Bool};
use crate::loader;
use crate::modules::api;
use gunnlod::com::{guid, Guid, Unknown, IUNKNOWN};

const S_OK: u32 = 0;
const E_NOTIMPL: u32 = 0x8000_4001;
const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
const DSERR_NODRIVER: u32 = 0x8878_0078;

api! {
    D3DPERF_BeginEvent D3DPERF_EndEvent D3DPERF_SetMarker D3DPERF_GetStatus
    DwmFlush DwmGetCompositionTimingInfo DwmIsCompositionEnabled DwmSetWindowAttribute DwmGetWindowAttribute
    DwmExtendFrameIntoClientArea DwmEnableMMCSS
    IsThemeActive IsAppThemed GetCurrentThemeName SetWindowTheme OpenThemeData CloseThemeData
    UiaClientsAreListening UiaHostProviderFromHwnd UiaRaiseAutomationEvent UiaRaiseAutomationPropertyChangedEvent
    UiaReturnRawElementProvider UiaDisconnectProvider
    PathFileExistsW PathRemoveFileSpecW PathAppendW PathFindFileNameW PathIsRelativeW
    DirectSoundCreate DirectSoundCreate8 DirectSoundEnumerateA DirectSoundEnumerateW DirectSoundCaptureCreate
    DirectSoundCaptureCreate8 DirectSoundCaptureEnumerateA DirectSoundCaptureEnumerateW GetDeviceID
    XInputGetState XInputSetState XInputGetCapabilities XInputEnable XInputGetBatteryInformation XInputGetKeystroke
    XInputGetStateEx
    InitSecurityInterfaceA InitSecurityInterfaceW InternetGetConnectedState
    AvSetMmThreadCharacteristicsA AvSetMmThreadCharacteristicsW AvRevertMmThreadCharacteristics AvSetMmThreadPriority
    QISearch HidD_GetHidGuid PropVariantToStringAlloc ImageDirectoryEntryToData ImageNtHeader MiniDumpWriteDump
    EnumerateLoadedModules64 EnumerateLoadedModulesW64 SymFunctionTableAccess64 StackWalk64
    WTSRegisterSessionNotification WTSUnRegisterSessionNotification WTSQuerySessionInformationW WTSFreeMemory
    HidD_FreePreparsedData HidD_GetAttributes HidD_GetFeature HidD_SetFeature HidD_GetInputReport HidD_SetOutputReport
    HidD_GetManufacturerString HidD_GetProductString HidD_GetSerialNumberString HidD_GetPreparsedData
    HidP_GetCaps HidP_GetValueCaps HidP_GetButtonCaps
}
pub const SHLWAPI_ORDINALS: &[(u16, &str)] = &[(219, "QISearch")];
pub const DSOUND_ORDINALS: &[(u16, &str)] = &[
    (1, "DirectSoundCreate"),
    (2, "DirectSoundEnumerateA"),
    (3, "DirectSoundEnumerateW"),
    (6, "DirectSoundCaptureCreate"),
    (7, "DirectSoundCaptureEnumerateA"),
    (8, "DirectSoundCaptureEnumerateW"),
    (9, "GetDeviceID"),
    (11, "DirectSoundCreate8"),
    (12, "DirectSoundCaptureCreate8"),
];
pub const XINPUT_ORDINALS: &[(u16, &str)] = &[
    (2, "XInputGetState"),
    (3, "XInputSetState"),
    (4, "XInputGetCapabilities"),
    (5, "XInputEnable"),
    (7, "XInputGetBatteryInformation"),
    (8, "XInputGetKeystroke"),
    (100, "XInputGetStateEx"),
];

// --- d3d9: names for parts of a frame, for debuggers ---

unsafe extern "win64" fn D3DPERF_BeginEvent(_color: u32, _name: usize) -> i32 {
    0
}
unsafe extern "win64" fn D3DPERF_EndEvent() -> i32 {
    0
}
unsafe extern "win64" fn D3DPERF_SetMarker(_color: u32, _name: usize) {}
unsafe extern "win64" fn D3DPERF_GetStatus() -> u32 {
    0
}

// --- dwmapi ---

/// Waits for about one frame.
unsafe extern "win64" fn DwmFlush() -> u32 {
    let _blocking = crate::thread::Blocking::enter();
    std::thread::sleep(std::time::Duration::from_micros(16_667));
    S_OK
}
unsafe extern "win64" fn DwmGetCompositionTimingInfo(_hwnd: usize, _out: usize) -> u32 {
    E_NOTIMPL
}
unsafe extern "win64" fn DwmIsCompositionEnabled(out: *mut Bool) -> u32 {
    *out = 1;
    S_OK
}
unsafe extern "win64" fn DwmSetWindowAttribute(_hwnd: usize, _what: u32, _value: usize, _len: u32) -> u32 {
    S_OK
}
unsafe extern "win64" fn DwmGetWindowAttribute(_hwnd: usize, _what: u32, _out: usize, _len: u32) -> u32 {
    E_NOTIMPL
}
unsafe extern "win64" fn DwmExtendFrameIntoClientArea(_hwnd: usize, _margins: usize) -> u32 {
    S_OK
}
unsafe extern "win64" fn DwmEnableMMCSS(_enable: Bool) -> u32 {
    S_OK
}

// --- uxtheme: windows look like those of Windows without a theme ---

unsafe extern "win64" fn IsThemeActive() -> Bool {
    0
}
unsafe extern "win64" fn IsAppThemed() -> Bool {
    0
}
unsafe extern "win64" fn GetCurrentThemeName(
    _file: usize, _file_len: i32, _color: usize, _color_len: i32, _size: usize, _size_len: i32,
) -> u32 {
    const E_FAIL: u32 = 0x8000_4005;
    E_FAIL
}
unsafe extern "win64" fn SetWindowTheme(_hwnd: usize, _name: usize, _classes: usize) -> u32 {
    S_OK
}
/// Programs draw with their own means if there is no data.
unsafe extern "win64" fn OpenThemeData(_hwnd: usize, _classes: usize) -> usize {
    0
}
unsafe extern "win64" fn CloseThemeData(_theme: usize) -> u32 {
    S_OK
}

// --- uiautomationcore: no screen reader is running ---

unsafe extern "win64" fn UiaClientsAreListening() -> Bool {
    0
}
unsafe extern "win64" fn UiaHostProviderFromHwnd(_hwnd: usize, out: *mut usize) -> u32 {
    *out = 0;
    E_NOTIMPL
}
unsafe extern "win64" fn UiaRaiseAutomationEvent(_provider: usize, _event: i32) -> u32 {
    S_OK
}
unsafe extern "win64" fn UiaRaiseAutomationPropertyChangedEvent(_provider: usize, _what: i32, _old: usize, _new: usize) -> u32 {
    S_OK
}
unsafe extern "win64" fn UiaReturnRawElementProvider(_hwnd: usize, _w: usize, _l: isize, _provider: usize) -> isize {
    0
}
unsafe extern "win64" fn UiaDisconnectProvider(_provider: usize) -> u32 {
    S_OK
}

// --- shlwapi: paths of at most 260 units ---

const MAX_PATH: usize = 260;

unsafe extern "win64" fn PathFileExistsW(path: *const u16) -> Bool {
    if path.is_null() {
        return 0;
    }
    unix_path(&str_w(path)).is_some_and(|p| std::path::Path::new(p.to_string_lossy().as_ref()).exists()) as Bool
}
/// Cuts off the last part. Returns whether there was one.
unsafe extern "win64" fn PathRemoveFileSpecW(path: *mut u16) -> Bool {
    let text = str_w(path);
    let Some(at) = text.rfind(['\\', '/']) else {
        let had = !text.is_empty();
        *path = 0;
        return had as Bool;
    };
    // The root keeps its backslash.
    let end = if text[..at].ends_with(':') || at == 0 { at + 1 } else { at };
    let units = text[..end].encode_utf16().count();
    *path.add(units) = 0;
    (end < text.len()) as Bool
}
unsafe extern "win64" fn PathAppendW(path: *mut u16, more: *const u16) -> Bool {
    let text = format!("{}\\{}", str_w(path).trim_end_matches('\\'), str_w(more).trim_start_matches('\\'));
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    if units.len() > MAX_PATH {
        return 0;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), path, units.len());
    1
}
unsafe extern "win64" fn PathFindFileNameW(path: *const u16) -> *const u16 {
    let units: Vec<u16> = str_w(path).encode_utf16().collect();
    let start = units.iter().rposition(|u| matches!(char::from_u32((*u).into()), Some('\\' | '/' | ':')));
    path.add(start.map_or(0, |i| i + 1))
}
unsafe extern "win64" fn PathIsRelativeW(path: *const u16) -> Bool {
    let path = str_w(path);
    !(path.starts_with(['\\', '/']) || path.as_bytes().get(1) == Some(&b':')) as Bool
}

/// Finds an interface in a table of ids and offsets in the object, for QueryInterface.
unsafe extern "win64" fn QISearch(object: usize, table: *const (*const Guid, u32), id: *const Guid, out: *mut usize) -> u32 {
    const E_NOINTERFACE: u32 = 0x8000_4002;
    const E_POINTER: u32 = 0x8000_4003;
    if out.is_null() {
        return E_POINTER;
    }
    *out = 0;
    for i in 0.. {
        let (known, offset) = *table.add(i);
        if known.is_null() {
            break;
        }
        if *known == *id || *id == IUNKNOWN {
            let found = object + offset as usize;
            std::mem::forget(Unknown::new(found));
            *out = found;
            return S_OK;
        }
    }
    E_NOINTERFACE
}

// --- hid ---

unsafe extern "win64" fn HidD_GetHidGuid(out: *mut Guid) {
    *out = guid(0x4d1e_55b2, 0xf16f, 0x11cf, 0x88cb_0011_1100_0030);
}

/// Functions for a device. All of them fail with 0, or with a status that is not success.
macro_rules! no_devices {
    ($($name:ident = $result:expr;)*) => {
        $(unsafe extern "win64" fn $name() -> u32 {
            $result
        })*
    };
}
const HIDP_STATUS_INVALID_PREPARSED_DATA: u32 = 0xc011_0001;
no_devices! {
    HidD_FreePreparsedData = 0;
    HidD_GetAttributes = 0;
    HidD_GetFeature = 0;
    HidD_SetFeature = 0;
    HidD_GetInputReport = 0;
    HidD_SetOutputReport = 0;
    HidD_GetManufacturerString = 0;
    HidD_GetProductString = 0;
    HidD_GetSerialNumberString = 0;
    HidD_GetPreparsedData = 0;
    HidP_GetCaps = HIDP_STATUS_INVALID_PREPARSED_DATA;
    HidP_GetValueCaps = HIDP_STATUS_INVALID_PREPARSED_DATA;
    HidP_GetButtonCaps = HIDP_STATUS_INVALID_PREPARSED_DATA;
}

// --- propsys ---

/// The text is allocated like all memory of COM.
unsafe extern "win64" fn PropVariantToStringAlloc(value: *const [usize; 3], out: *mut *mut u16) -> u32 {
    const E_INVALIDARG: u32 = 0x8007_0057;
    let text = match ((*value)[0] as u16, (*value)[1]) {
        (0, _) => String::new(),
        (31, text) if text != 0 => str_w(text as *const u16), // VT_LPWSTR
        (3, number) => (number as i32).to_string(),           // VT_I4
        (19, number) => (number as u32).to_string(),          // VT_UI4
        (21, number) => (number as u64).to_string(),          // VT_UI8
        _ => {
            *out = std::ptr::null_mut();
            return E_INVALIDARG;
        }
    };
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    *out = crate::sys::malloc(units.len() * 2) as *mut u16;
    std::ptr::copy_nonoverlapping(units.as_ptr(), *out, units.len());
    S_OK
}

// --- dbghelp ---

unsafe extern "win64" fn ImageNtHeader(image: usize) -> usize {
    const MZ: u16 = 0x5a4d;
    if image == 0 || *(image as *const u16) != MZ {
        return 0;
    }
    image + *((image + 0x3c) as *const u32) as usize
}
/// Only works for loaded images, where addresses are not the same as places in the file.
unsafe extern "win64" fn ImageDirectoryEntryToData(image: usize, mapped: u8, index: u16, size: *mut u32) -> usize {
    const FIRST: usize = 24 + 112; // in the headers of a 64-bit image
    *size = 0;
    let headers = ImageNtHeader(image & !3);
    if headers == 0 || mapped == 0 || index >= 16 {
        return 0;
    }
    let [start, len] = *((headers + FIRST + usize::from(index) * 8) as *const [u32; 2]);
    *size = len;
    if start == 0 { 0 } else { (image & !3) + start as usize }
}

/// Calls a function for each module of this process, until it returns 0.
fn each_module(f: impl Fn(&str, usize, u32) -> i32) -> i32 {
    for module in loader::handles() {
        let (Some(path), Some((size, _))) = (loader::path_of(module), loader::extent_of(module)) else { continue };
        if f(&path, module, size as u32) == 0 {
            break;
        }
    }
    1
}
unsafe extern "win64" fn EnumerateLoadedModules64(
    _process: usize, f: unsafe extern "win64" fn(*const u8, usize, u32, usize) -> i32, argument: usize,
) -> i32 {
    each_module(|path, base, size| f(format!("{path}\0").as_ptr(), base, size, argument))
}
unsafe extern "win64" fn EnumerateLoadedModulesW64(
    _process: usize, f: unsafe extern "win64" fn(*const u16, usize, u32, usize) -> i32, argument: usize,
) -> i32 {
    each_module(|path, base, size| {
        let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
        f(path.as_ptr(), base, size, argument)
    })
}

/// For this process the exception dispatcher already knows both static and registered tables.
unsafe extern "win64" fn SymFunctionTableAccess64(process: usize, pc: usize) -> usize {
    const ERROR_NOT_FOUND: u32 = 1168;
    if !crate::kernel32::process::is_own(process) {
        return crate::kernel32::fail(crate::kernel32::ERROR_INVALID_HANDLE, 0);
    }
    match crate::exceptions::find_function(pc) {
        Some(entry) => entry as *const _ as usize,
        None => crate::kernel32::fail(ERROR_NOT_FOUND, 0),
    }
}

/// Says at once that the stack has ended, so reports of crashes only have the first place.
unsafe extern "win64" fn StackWalk64() -> i32 {
    0
}
/// Programs write their memory to a file when they crash. Reports without it have to do.
unsafe extern "win64" fn MiniDumpWriteDump(
    _process: usize, _id: u32, _file: usize, _kind: u32, _exception: usize, _streams: usize, _callback: usize,
) -> i32 {
    const NOT_SUPPORTED: u32 = 0x8007_0032;
    eprintln!("suttung: memory dumps are not supported");
    crate::kernel32::fail(NOT_SUPPORTED, 0)
}

// --- wtsapi32: the user is always at this screen, so there is nothing to tell ---

unsafe extern "win64" fn WTSRegisterSessionNotification(_hwnd: usize, _flags: u32) -> i32 {
    1
}
unsafe extern "win64" fn WTSUnRegisterSessionNotification(_hwnd: usize) -> i32 {
    1
}
unsafe extern "win64" fn WTSQuerySessionInformationW(
    _server: usize, _session: u32, _what: u32, out: *mut usize, size: *mut u32,
) -> i32 {
    const ERROR_NOT_SUPPORTED: u32 = 50;
    (*out, *size) = (0, 0);
    crate::kernel32::fail(ERROR_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn WTSFreeMemory(_memory: usize) {}

// --- dsound: no devices, so that programs use another way ---

unsafe extern "win64" fn DirectSoundCreate(_device: usize, _out: usize, _outer: usize) -> u32 {
    DSERR_NODRIVER
}
unsafe extern "win64" fn DirectSoundCreate8(_device: usize, _out: usize, _outer: usize) -> u32 {
    DSERR_NODRIVER
}
unsafe extern "win64" fn DirectSoundCaptureCreate(_device: usize, _out: usize, _outer: usize) -> u32 {
    DSERR_NODRIVER
}
unsafe extern "win64" fn DirectSoundCaptureCreate8(_device: usize, _out: usize, _outer: usize) -> u32 {
    DSERR_NODRIVER
}
unsafe extern "win64" fn DirectSoundEnumerateA(_f: usize, _argument: usize) -> u32 {
    S_OK
}
unsafe extern "win64" fn DirectSoundEnumerateW(_f: usize, _argument: usize) -> u32 {
    S_OK
}
unsafe extern "win64" fn DirectSoundCaptureEnumerateA(_f: usize, _argument: usize) -> u32 {
    S_OK
}
unsafe extern "win64" fn DirectSoundCaptureEnumerateW(_f: usize, _argument: usize) -> u32 {
    S_OK
}
unsafe extern "win64" fn GetDeviceID(_wanted: usize, _out: usize) -> u32 {
    DSERR_NODRIVER
}

// --- secur32: a table of functions that all refuse ---

unsafe extern "win64" fn refuse() -> u32 {
    const SEC_E_UNSUPPORTED_FUNCTION: u32 = 0x8009_0302;
    SEC_E_UNSUPPORTED_FUNCTION
}
/// The version of the table, and its functions.
#[repr(C)]
struct SecurityTable {
    version: u32,
    functions: [unsafe extern "win64" fn() -> u32; 30],
}
unsafe extern "win64" fn InitSecurityInterfaceW() -> *const SecurityTable {
    static TABLE: SecurityTable = SecurityTable { version: 4, functions: [refuse; 30] };
    &TABLE
}
unsafe extern "win64" fn InitSecurityInterfaceA() -> *const SecurityTable {
    InitSecurityInterfaceW()
}
unsafe extern "win64" fn InternetGetConnectedState(flags: *mut u32, _reserved: u32) -> Bool {
    const LAN: u32 = 2;
    const OFFLINE: u32 = 0x20;
    let is_online = crate::net::names::is_online();
    if !flags.is_null() {
        *flags = if is_online != 0 { LAN } else { OFFLINE };
    }
    is_online
}

// --- avrt: threads for sound. Every thread may ask for a higher priority. ---

extern "C" {
    fn mach_thread_self() -> u32;
    static mach_task_self_: u32;
    fn mach_port_deallocate(task: u32, port: u32) -> i32;
    fn mach_timebase_info(out: *mut [u32; 2]) -> i32;
    fn thread_policy_set(thread: u32, policy: u32, data: *const u32, count: u32) -> i32;
}
/// Tells macOS that the current thread has a little to do in each period of 10 ms, and that
/// it must not be late.
fn set_real_time(on: bool) {
    const STANDARD: u32 = 1;
    const TIME_CONSTRAINT: u32 = 2;
    unsafe {
        let mut base = [1, 1];
        mach_timebase_info(&mut base);
        let ms = |n: u64| (n * 1_000_000 * u64::from(base[1]) / u64::from(base[0])) as u32;
        // The period, the work in it, until when it has to be done, and whether it can be interrupted.
        let policy = [ms(10), ms(3), ms(10), 1];
        let thread = mach_thread_self();
        if on {
            thread_policy_set(thread, TIME_CONSTRAINT, policy.as_ptr(), 4);
        } else {
            thread_policy_set(thread, STANDARD, policy.as_ptr(), 0);
        }
        mach_port_deallocate(mach_task_self_, thread);
    }
}
unsafe extern "win64" fn AvSetMmThreadCharacteristicsW(_task: usize, index: *mut u32) -> usize {
    set_real_time(true);
    *index = 1;
    1
}
unsafe extern "win64" fn AvSetMmThreadCharacteristicsA(task: usize, index: *mut u32) -> usize {
    AvSetMmThreadCharacteristicsW(task, index)
}
unsafe extern "win64" fn AvRevertMmThreadCharacteristics(_task: usize) -> Bool {
    set_real_time(false);
    1
}
unsafe extern "win64" fn AvSetMmThreadPriority(_task: usize, _priority: i32) -> Bool {
    1
}

// --- xinput: no game controller is connected ---

unsafe extern "win64" fn XInputGetState(_user: u32, _out: usize) -> u32 {
    ERROR_DEVICE_NOT_CONNECTED
}
unsafe extern "win64" fn XInputGetStateEx(_user: u32, _out: usize) -> u32 {
    ERROR_DEVICE_NOT_CONNECTED
}
unsafe extern "win64" fn XInputSetState(_user: u32, _vibration: usize) -> u32 {
    ERROR_DEVICE_NOT_CONNECTED
}
unsafe extern "win64" fn XInputGetCapabilities(_user: u32, _flags: u32, _out: usize) -> u32 {
    ERROR_DEVICE_NOT_CONNECTED
}
unsafe extern "win64" fn XInputEnable(_enable: Bool) {}
unsafe extern "win64" fn XInputGetBatteryInformation(_user: u32, _device: u8, _out: usize) -> u32 {
    ERROR_DEVICE_NOT_CONNECTED
}
unsafe extern "win64" fn XInputGetKeystroke(_user: u32, _reserved: u32, _out: usize) -> u32 {
    ERROR_DEVICE_NOT_CONNECTED
}
