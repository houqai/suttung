//! System DLLs of which only a few functions exist here: d3d9, dwmapi, uiautomationcore,
//! shlwapi, dsound, xinput, secur32, wininet and avrt.
#![allow(non_snake_case)]
use crate::kernel32::{str_w, unix_path, Bool};
use crate::modules::api;

const S_OK: u32 = 0;
const E_NOTIMPL: u32 = 0x8000_4001;
const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
const DSERR_NODRIVER: u32 = 0x8878_0078;

api! {
    D3DPERF_BeginEvent D3DPERF_EndEvent D3DPERF_SetMarker D3DPERF_GetStatus
    DwmFlush DwmGetCompositionTimingInfo DwmIsCompositionEnabled DwmSetWindowAttribute DwmGetWindowAttribute
    DwmExtendFrameIntoClientArea DwmEnableMMCSS
    UiaClientsAreListening UiaHostProviderFromHwnd UiaRaiseAutomationEvent UiaRaiseAutomationPropertyChangedEvent
    UiaReturnRawElementProvider UiaDisconnectProvider
    PathFileExistsW PathRemoveFileSpecW PathAppendW PathFindFileNameW PathIsRelativeW
    DirectSoundCreate DirectSoundCreate8 DirectSoundEnumerateA DirectSoundEnumerateW DirectSoundCaptureCreate
    DirectSoundCaptureCreate8 DirectSoundCaptureEnumerateA DirectSoundCaptureEnumerateW GetDeviceID
    XInputGetState XInputSetState XInputGetCapabilities XInputEnable XInputGetBatteryInformation XInputGetKeystroke
    XInputGetStateEx
    InitSecurityInterfaceA InitSecurityInterfaceW InternetGetConnectedState
    AvSetMmThreadCharacteristicsA AvSetMmThreadCharacteristicsW AvRevertMmThreadCharacteristics AvSetMmThreadPriority
}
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
    if !flags.is_null() {
        *flags = 0x20; // INTERNET_CONNECTION_OFFLINE
    }
    0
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
