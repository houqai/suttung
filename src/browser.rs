//! What browsers such as Chromium ask for when they start. Games made with NW.js and Electron are such a browser
//! with a web page. Most of it is about being told of changes, and nothing of that kind changes here.
#![allow(non_snake_case)]
use crate::kernel32::{fail, str_a, str_w, Bool, ERROR_INVALID_PARAMETER};
use crate::modules::{api, Handle};
use crate::sys;
use gunnlod::once;

pub mod rest;

const ERROR_NOT_SUPPORTED: u32 = 50;

// --- userenv ---

api! {
    lookup_userenv: RegisterGPNotification UnregisterGPNotification CreateEnvironmentBlock DestroyEnvironmentBlock
    GetUserProfileDirectoryW
}
/// Tells of new rules of an administrator. There is none, so the event is never set.
unsafe extern "win64" fn RegisterGPNotification(_event: Handle, _machine: Bool) -> Bool {
    1
}
unsafe extern "win64" fn UnregisterGPNotification(_event: Handle) -> Bool {
    1
}
unsafe extern "win64" fn CreateEnvironmentBlock(out: *mut usize, _token: Handle, _inherit: Bool) -> Bool {
    if out.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let text: Vec<u16> = crate::kernel32::process::environment().encode_utf16().collect();
    let block = sys::malloc(text.len() * 2).cast::<u16>();
    std::ptr::copy_nonoverlapping(text.as_ptr(), block, text.len());
    *out = block as usize;
    1
}
unsafe extern "win64" fn DestroyEnvironmentBlock(block: usize) -> Bool {
    sys::free(block as *mut _);
    1
}
unsafe extern "win64" fn GetUserProfileDirectoryW(_token: Handle, out: *mut u16, room: *mut u32) -> Bool {
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    if room.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let folder = crate::kernel32::system::variable("USERPROFILE").map(|(_, v)| v).unwrap_or_default();
    let text: Vec<u16> = folder.encode_utf16().chain([0]).collect();
    let had = std::mem::replace(&mut *room, text.len() as u32);
    if out.is_null() || (had as usize) < text.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    1
}

// --- shlwapi and shell32 ---

api! { lookup_paths: SHCreateMemStream IsOS PathMatchSpecW PathMatchSpecA }
api! {
    lookup_shell: IsUserAnAdmin SHChangeNotify SHChangeNotifyRegister SHChangeNotifyDeregister Shell_NotifyIconW
    Shell_NotifyIconA Shell_NotifyIconGetRect SHAppBarMessage SHQueryUserNotificationState SHGetFileInfoW SHGetStockIconInfo
    SHOpenFolderAndSelectItems
}
pub const SHELL32_ORDINALS: &[(u16, &str)] =
    &[(2, "SHChangeNotifyRegister"), (4, "SHChangeNotifyDeregister"), (680, "IsUserAnAdmin")];
const E_NOTIMPL: u32 = 0x8000_4001;

/// Tells the Explorer of Windows about changed files. There is none that could show them.
unsafe extern "win64" fn SHChangeNotify(_event: i32, _flags: u32, _a: usize, _b: usize) {}
unsafe extern "win64" fn SHChangeNotifyRegister(
    _window: usize, _sources: i32, _events: i32, _message: u32, _count: i32, _list: usize,
) -> u32 {
    0
}
unsafe extern "win64" fn SHChangeNotifyDeregister(_id: u32) -> Bool {
    0
}
/// There is no taskbar with room for small pictures, as in a session of Windows without the Explorer.
unsafe extern "win64" fn Shell_NotifyIconW(_what: u32, _data: usize) -> Bool {
    once("suttung: pictures in the taskbar are not supported".into());
    0
}
unsafe extern "win64" fn Shell_NotifyIconA(what: u32, data: usize) -> Bool {
    Shell_NotifyIconW(what, data)
}
unsafe extern "win64" fn Shell_NotifyIconGetRect(_which: usize, _out: usize) -> u32 {
    const E_FAIL: u32 = 0x8000_4005;
    E_FAIL
}
unsafe extern "win64" fn SHAppBarMessage(_what: u32, _data: usize) -> usize {
    0
}
unsafe extern "win64" fn SHQueryUserNotificationState(out: *mut u32) -> u32 {
    const ACCEPTS_NOTIFICATIONS: u32 = 5;
    *out = ACCEPTS_NOTIFICATIONS;
    0
}
unsafe extern "win64" fn SHGetFileInfoW(_path: usize, _attributes: u32, _out: usize, _size: u32, _what: u32) -> usize {
    once("suttung: SHGetFileInfoW is not supported".into());
    0
}
unsafe extern "win64" fn SHGetStockIconInfo(_which: u32, _flags: u32, _out: usize) -> u32 {
    E_NOTIMPL
}
unsafe extern "win64" fn SHOpenFolderAndSelectItems(_folder: usize, _count: u32, _items: usize, _flags: u32) -> u32 {
    E_NOTIMPL
}

unsafe extern "win64" fn SHCreateMemStream(data: *const u8, len: u32) -> usize {
    let mut stream = 0;
    let handle = if data.is_null() || len == 0 {
        std::ptr::null_mut()
    } else {
        const MOVEABLE: u32 = 2;
        let p = crate::kernel32::system::GlobalAlloc(MOVEABLE, len as usize);
        if p.is_null() {
            return 0;
        }
        std::ptr::copy_nonoverlapping(data, p.cast(), len as usize);
        p
    };
    crate::ole32::CreateStreamOnHGlobal(handle, 1, &mut stream);
    stream
}
/// The answers of a home edition of Windows 10 that belongs to no company.
unsafe extern "win64" fn IsOS(what: u32) -> Bool {
    const NT: u32 = 1;
    const NT4_OR_GREATER: u32 = 3;
    const WIN2000_OR_GREATER: u32 = 7;
    const XP_OR_GREATER: u32 = 18;
    const HOME: u32 = 19;
    const WOW64: u32 = 30;
    match what {
        NT | NT4_OR_GREATER | WIN2000_OR_GREATER | XP_OR_GREATER | HOME => 1,
        WOW64 => narrow::is_on() as Bool,
        _ => 0,
    }
}
/// Whether a name fits a pattern with `*` and `?`.
fn fits(name: &[char], pattern: &[char]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some('*'), _) => fits(name, &pattern[1..]) || (!name.is_empty() && fits(&name[1..], pattern)),
        (Some('?'), Some(_)) => fits(&name[1..], &pattern[1..]),
        (Some(a), Some(b)) if a == b => fits(&name[1..], &pattern[1..]),
        _ => false,
    }
}
/// Several patterns have semicolons between them.
fn matches(name: &str, patterns: &str) -> Bool {
    let letters = |text: &str| text.to_lowercase().chars().collect::<Vec<_>>();
    let name = letters(name);
    patterns.split(';').any(|p| p.trim_start() == "*.*" || fits(&name, &letters(p.trim_start()))) as Bool
}
unsafe extern "win64" fn PathMatchSpecW(name: *const u16, patterns: *const u16) -> Bool {
    if name.is_null() || patterns.is_null() { 0 } else { matches(&str_w(name), &str_w(patterns)) }
}
unsafe extern "win64" fn PathMatchSpecA(name: *const i8, patterns: *const i8) -> Bool {
    if name.is_null() || patterns.is_null() { 0 } else { matches(&str_a(name), &str_a(patterns)) }
}
unsafe extern "win64" fn IsUserAnAdmin() -> Bool {
    0
}

// --- oleacc: descriptions of windows for tools that read the screen to people. There are no such tools here. ---

api! {
    lookup_reading: CreateStdAccessibleObject LresultFromObject AccessibleObjectFromWindow AccessibleObjectFromEvent
    AccessibleChildren WindowFromAccessibleObject ObjectFromLresult
}
unsafe fn nothing(out: *mut usize) -> u32 {
    if !out.is_null() {
        *out = 0;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn CreateStdAccessibleObject(_window: usize, _object: i32, _id: usize, out: *mut usize) -> u32 {
    nothing(out)
}
/// The answer of a window to the question for its description. 0 means that it has none.
unsafe extern "win64" fn LresultFromObject(_id: usize, _w: usize, _object: usize) -> usize {
    0
}
unsafe extern "win64" fn ObjectFromLresult(_result: usize, _id: usize, _w: usize, out: *mut usize) -> u32 {
    nothing(out)
}
unsafe extern "win64" fn AccessibleObjectFromWindow(_window: usize, _object: u32, _id: usize, out: *mut usize) -> u32 {
    nothing(out)
}
unsafe extern "win64" fn AccessibleObjectFromEvent(
    _window: usize, _object: u32, _child: u32, out: *mut usize, _value: usize,
) -> u32 {
    nothing(out)
}
unsafe extern "win64" fn AccessibleChildren(_object: usize, _from: i32, _count: i32, _out: usize, found: *mut i32) -> u32 {
    if !found.is_null() {
        *found = 0;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn WindowFromAccessibleObject(_object: usize, out: *mut usize) -> u32 {
    nothing(out)
}

// --- netapi32 ---

api! { lookup_accounts: NetGetJoinInformation NetUserGetInfo }
/// This computer belongs to no domain. The name is freed with NetApiBufferFree.
unsafe extern "win64" fn NetGetJoinInformation(_server: usize, name: *mut *mut u16, status: *mut u32) -> u32 {
    const WORKGROUP: u32 = 2;
    if name.is_null() || status.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let text: Vec<u16> = "WORKGROUP\0".encode_utf16().collect();
    let p = sys::malloc(text.len() * 2).cast::<u16>();
    std::ptr::copy_nonoverlapping(text.as_ptr(), p, text.len());
    (*name, *status) = (p, WORKGROUP);
    0
}
unsafe extern "win64" fn NetUserGetInfo(_server: usize, _user: usize, _level: u32, out: *mut usize) -> u32 {
    const USER_NOT_FOUND: u32 = 2221;
    if !out.is_null() {
        *out = 0;
    }
    USER_NOT_FOUND
}

// --- secur32 ---

api! { lookup_names: GetUserNameExW }
/// The name of the account as `computer\user`. The other forms need a domain.
unsafe extern "win64" fn GetUserNameExW(form: i32, out: *mut u16, room: *mut u32) -> u8 {
    const SAM_COMPATIBLE: i32 = 2;
    const ERROR_NONE_MAPPED: u32 = 1332;
    const ERROR_MORE_DATA: u32 = 234;
    if form != SAM_COMPATIBLE {
        return fail(ERROR_NONE_MAPPED, 0);
    }
    let value = |name| crate::kernel32::system::variable(name).map(|(_, v)| v);
    let computer = value("COMPUTERNAME").unwrap_or("suttung".into());
    let user = value("USERNAME").unwrap_or("steamuser".into());
    let text: Vec<u16> = format!("{computer}\\{user}\0").encode_utf16().collect();
    let had = std::mem::replace(&mut *room, text.len() as u32);
    if out.is_null() || (had as usize) < text.len() {
        return fail(ERROR_MORE_DATA, 0);
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    *room = text.len() as u32 - 1;
    1
}

// --- ws2_32 ---

api! { lookup_services: WSALookupServiceBeginW WSALookupServiceBeginA WSALookupServiceNextW WSALookupServiceNextA WSALookupServiceEnd }
const SERVICE_NOT_FOUND: u32 = 10108;
/// Looks for names of networks and for Bluetooth devices. None are found.
unsafe extern "win64" fn WSALookupServiceBeginW(_wanted: usize, _flags: u32, out: *mut Handle) -> i32 {
    if !out.is_null() {
        *out = 0;
    }
    fail(SERVICE_NOT_FOUND, -1)
}
unsafe extern "win64" fn WSALookupServiceBeginA(wanted: usize, flags: u32, out: *mut Handle) -> i32 {
    WSALookupServiceBeginW(wanted, flags, out)
}
unsafe extern "win64" fn WSALookupServiceNextW(_lookup: Handle, _flags: u32, _len: *mut u32, _out: usize) -> i32 {
    fail(SERVICE_NOT_FOUND, -1)
}
unsafe extern "win64" fn WSALookupServiceNextA(_lookup: Handle, _flags: u32, _len: *mut u32, _out: usize) -> i32 {
    fail(SERVICE_NOT_FOUND, -1)
}
unsafe extern "win64" fn WSALookupServiceEnd(_lookup: Handle) -> i32 {
    const INVALID_HANDLE: u32 = 6;
    fail(INVALID_HANDLE, -1)
}

// --- kernel32, advapi32, user32 and iphlpapi ---

api! { lookup_kernel: FindFirstChangeNotificationW FindFirstChangeNotificationA FindNextChangeNotification FindCloseChangeNotification }
api! { lookup_registry: RegNotifyChangeKeyValue }
api! { lookup_user: SetWinEventHook UnhookWinEvent NotifyWinEvent }
api! { lookup_network: GetIfTable2 GetIfTable2Ex FreeMibTable }

const INVALID_HANDLE: Handle = usize::MAX;
unsafe extern "win64" fn FindFirstChangeNotificationW(path: *const u16, _with_folders: Bool, _what: u32) -> Handle {
    once(format!("suttung: nobody tells of changes in folders: {}", str_w(path)));
    fail(ERROR_NOT_SUPPORTED, INVALID_HANDLE)
}
unsafe extern "win64" fn FindFirstChangeNotificationA(_path: usize, _with_folders: Bool, _what: u32) -> Handle {
    fail(ERROR_NOT_SUPPORTED, INVALID_HANDLE)
}
unsafe extern "win64" fn FindNextChangeNotification(_handle: Handle) -> Bool {
    fail(ERROR_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn FindCloseChangeNotification(_handle: Handle) -> Bool {
    fail(ERROR_NOT_SUPPORTED, 0)
}
/// With an event the call returns at once. Only this program changes its registry, so the event stays as it is.
unsafe extern "win64" fn RegNotifyChangeKeyValue(
    _key: Handle, _with_keys: Bool, _what: u32, _event: Handle, returns_at_once: Bool,
) -> u32 {
    if returns_at_once != 0 { 0 } else { ERROR_NOT_SUPPORTED }
}
/// Events for tools that read the screen to people.
unsafe extern "win64" fn SetWinEventHook(
    _first: u32, _last: u32, _module: Handle, _function: usize, _process: u32, _thread: u32, _flags: u32,
) -> Handle {
    once("suttung: SetWinEventHook is not supported".into());
    fail(ERROR_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn UnhookWinEvent(_hook: Handle) -> Bool {
    0
}
unsafe extern "win64" fn NotifyWinEvent(_event: u32, _window: usize, _object: i32, _child: i32) {}
unsafe extern "win64" fn GetIfTable2(out: *mut usize) -> u32 {
    if !out.is_null() {
        *out = 0;
    }
    once("suttung: GetIfTable2 is not supported".into());
    ERROR_NOT_SUPPORTED
}
unsafe extern "win64" fn GetIfTable2Ex(_level: u32, out: *mut usize) -> u32 {
    GetIfTable2(out)
}
/// There are no tables that came from here.
unsafe extern "win64" fn FreeMibTable(_table: usize) {}
