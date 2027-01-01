//! Smaller system DLLs: shell32, advapi32, version, setupapi, imm32 and comctl32.
//!
//! No devices are listed, and there are no input methods. Programs have to cope with that on
//! Windows too, so they get the ordinary errors.
#![allow(non_snake_case)]
use crate::kernel32::{fail, str_a, str_w, windows_path, Bool};
use crate::modules::{api, Handle};
use crate::{cocoa, ole32, sys};
use std::path::PathBuf;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
const E_FAIL: u32 = 0x8000_4005;
const E_INVALIDARG: u32 = 0x8007_0057;

api! {
    ExtractIconExW
    SHGetFolderPathW SHGetFolderPathA ShellExecuteW CommandLineToArgvW DragAcceptFiles DragQueryFileW DragFinish
    GetFileVersionInfoA GetFileVersionInfoW GetFileVersionInfoSizeA GetFileVersionInfoSizeW VerQueryValueA VerQueryValueW
    GetFileVersionInfoSizeExW GetFileVersionInfoExW
    SetupDiEnumDeviceInterfaces SetupDiGetDeviceInterfaceDetailA SetupDiGetDeviceInterfaceDetailW CM_Locate_DevNodeA CM_Get_Parent CM_Get_Device_IDA
    ImmAssociateContextEx ImmGetConversionStatus ImmSetConversionStatus
    ImmGetContext ImmReleaseContext ImmAssociateContext ImmGetCompositionStringW ImmSetCompositionStringW
    ImmSetCompositionWindow ImmSetCandidateWindow ImmGetCandidateListW ImmNotifyIME ImmGetIMEFileNameA
    InitCommonControls InitCommonControlsEx InitNetworkAddressControl TaskDialogIndirect DllGetVersion
    ImageList_Create ImageList_Destroy ImageList_GetIconSize ImageList_GetImageCount
    ImageList_Add ImageList_Replace ImageList_Draw ImageList_SetIconSize ImageList_SetBkColor ImageList_GetBkColor
    ImageList_Read ImageList_Write ImageList_SetDragCursorImage ImageList_GetDragImage ImageList_BeginDrag
    ImageList_EndDrag ImageList_DragEnter ImageList_DragLeave ImageList_DragMove ImageList_DragShowNolock
    ImageList_AddMasked ImageList_ReplaceIcon ImageList_Remove ImageList_GetIcon ImageList_DrawEx
    SHGetSpecialFolderLocation SHGetFolderLocation SHGetPathFromIDListA SHGetPathFromIDListW ILFree
    SHGetSpecialFolderPathA SHGetKnownFolderPath SHGetSpecialFolderPathW ShellExecuteExW
    GetUserNameA GetUserNameW CheckTokenMembership OpenProcessToken OpenThreadToken DuplicateToken DuplicateTokenEx
    LookupPrivilegeValueA LookupPrivilegeValueW
    AdjustTokenPrivileges AllocateLocallyUniqueId RegisterEventSourceW DeregisterEventSource ReportEventW
    RegisterTraceGuidsW RegisterTraceGuidsA UnregisterTraceGuids GetTraceLoggerHandle GetTraceEnableLevel
    GetTraceEnableFlags TraceMessage TraceEvent EventRegister EventUnregister EventWriteTransfer
    CryptAcquireContextA CryptAcquireContextW CryptReleaseContext CryptGenRandom CryptEnumProvidersW
    CryptGetUserKey SystemFunction036
    OpenSCManagerA OpenSCManagerW OpenServiceA OpenServiceW CloseServiceHandle QueryServiceStatus QueryServiceStatusEx
    StartServiceA StartServiceW ControlService EnumServicesStatusW
    SetupDiOpenDevRegKey SetupGetInfDriverStoreLocationW CM_Get_Device_IDW
    ImmCreateContext ImmDestroyContext ImmGetDescriptionW ImmGetIMEFileNameW ImmGetOpenStatus ImmSetOpenStatus ImmGetVirtualKey ImmIsUIMessageA ImmIsUIMessageW ImmGetProperty
    CM_Get_Device_ID_ListW CM_Get_Device_ID_List_SizeW CM_Get_DevNode_PropertyW CM_Locate_DevNodeW CM_MapCrToWin32Err
    ImmGetDefaultIMEWnd PrivilegeCheck
    GetCurrentProcessExplicitAppUserModelID SetCurrentProcessExplicitAppUserModelID
    ShellExecuteA EventSetInformation EventWrite EventEnabled EventProviderEnabled
}
pub const COMCTL32_ORDINALS: &[(u16, &str)] = &[(345, "TaskDialogIndirect")];

// --- shell32 ---

/// Numbers of our own for folders that have only a GUID.
const LOCAL_LOW: u32 = 0x80;
const SAVED_GAMES: u32 = 0x81;
const DOWNLOADS: u32 = 0x82;

/// The macOS folder for a CSIDL number. All of them are on drive C of the program.
fn folder(id: u32) -> Option<PathBuf> {
    const CREATE_AND_OTHER_FLAGS: u32 = 0xff00;
    let of_user = match id & !CREATE_AND_OTHER_FLAGS {
        0x00 | 0x10 => "Desktop",
        0x05 => "Documents",
        0x0d => "Music",
        0x0e => "Videos",
        0x27 => "Pictures",
        0x28 => "",
        0x1a => "AppData/Roaming",
        0x1c => "AppData/Local",
        LOCAL_LOW => "AppData/LocalLow",
        SAVED_GAMES => "Saved Games",
        DOWNLOADS => "Downloads",
        other => {
            let shared = match other {
                0x23 => "ProgramData",
                0x26 => "Program Files",
                0x2a => "Program Files (x86)",
                0x2b => "Program Files/Common Files",
                0x2c => "Program Files (x86)/Common Files",
                0x2e => "users/Public/Documents",
                _ => return None,
            };
            return Some(crate::drive::root()?.join(shared));
        }
    };
    crate::drive::of_user(of_user)
}
unsafe extern "win64" fn SHGetFolderPathW(_owner: usize, id: u32, _token: Handle, _flags: u32, out: *mut u16) -> u32 {
    const MAX_PATH: usize = 260;
    let Some(path) = folder(id) else { return E_INVALIDARG };
    let text: Vec<u16> = windows_path(&path).encode_utf16().chain([0]).collect();
    if text.len() > MAX_PATH {
        return E_FAIL;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    0
}
unsafe extern "win64" fn SHGetFolderPathA(_owner: usize, id: u32, _token: Handle, _flags: u32, out: *mut u8) -> u32 {
    const MAX_PATH: usize = 260;
    let Some(path) = folder(id) else { return E_INVALIDARG };
    let text = windows_path(&path);
    if text.len() >= MAX_PATH {
        return E_FAIL;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    *out.add(text.len()) = 0;
    0
}
unsafe extern "win64" fn SHGetSpecialFolderPathA(owner: usize, out: *mut u8, id: u32, _create: Bool) -> Bool {
    (SHGetFolderPathA(owner, id, 0, 0, out) == 0) as Bool
}
/// Programs only pass these lists on. Ours have one item: its size in bytes, and the path with a NUL. A size of 0 ends
/// the list.
unsafe extern "win64" fn SHGetFolderLocation(_owner: usize, id: u32, _token: Handle, _flags: u32, out: *mut *mut u16) -> u32 {
    const E_OUTOFMEMORY: u32 = 0x8007_000e;
    *out = std::ptr::null_mut();
    let Some(path) = folder(id) else { return E_INVALIDARG };
    let text: Vec<u16> = windows_path(&path).encode_utf16().chain([0]).collect();
    let size = (text.len() + 1) * 2;
    let list = sys::malloc(size + 2) as *mut u16; // freed with CoTaskMemFree
    if list.is_null() {
        return E_OUTOFMEMORY;
    }
    list.write(size as u16);
    std::ptr::copy_nonoverlapping(text.as_ptr(), list.add(1), text.len());
    list.add(1 + text.len()).write(0);
    *out = list;
    0
}
unsafe extern "win64" fn SHGetSpecialFolderLocation(owner: usize, id: u32, out: *mut *mut u16) -> u32 {
    SHGetFolderLocation(owner, id, 0, 0, out)
}
unsafe extern "win64" fn SHGetPathFromIDListW(list: *const u16, out: *mut u16) -> Bool {
    if list.is_null() || *list < 4 {
        return 0;
    }
    std::ptr::copy_nonoverlapping(list.add(1), out, usize::from(*list) / 2 - 1);
    1
}
unsafe extern "win64" fn SHGetPathFromIDListA(list: *const u16, out: *mut u8) -> Bool {
    if list.is_null() || *list < 4 {
        return 0;
    }
    let path = crate::kernel32::str_w(list.add(1));
    std::ptr::copy_nonoverlapping(path.as_ptr(), out, path.len());
    *out.add(path.len()) = 0;
    1
}
unsafe extern "win64" fn ILFree(list: *mut u16) {
    sys::free(list as _)
}
unsafe extern "win64" fn SHGetSpecialFolderPathW(owner: usize, out: *mut u16, id: u32, _create: Bool) -> Bool {
    (SHGetFolderPathW(owner, id, 0, 0, out) == 0) as Bool
}
unsafe extern "win64" fn SHGetKnownFolderPath(id: *const [u8; 16], _flags: u32, _token: Handle, out: *mut *mut u16) -> u32 {
    const ERROR_FILE_NOT_FOUND: u32 = 0x8007_0002;
    *out = std::ptr::null_mut();
    let id = match &ole32::format_guid(*id)[..] {
        "{B4BFCC3A-DB2C-424C-B029-7FE99A87C641}" => 0x10, // the desktop
        "{FDD39AD0-238F-46AF-ADB4-6C85480369C7}" => 0x05, // documents
        "{4BD8D571-6D19-48D3-BE97-422220080E43}" => 0x0d, // music
        "{18989B1D-99B5-455B-841C-AB7C74E4DDFC}" => 0x0e, // videos
        "{33E28130-4E1E-4676-835A-98395C3BC3BB}" => 0x27, // pictures
        "{5E6C858F-0E22-4760-9AFE-EA3317B67173}" => 0x28, // the home folder
        "{62AB5D82-FDC1-4DC3-A9DD-070D1D495D97}" => 0x23, // for all users
        "{3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}" => 0x1a, // settings, in three kinds
        "{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}" => 0x1c,
        "{A520A1A4-1780-4FF6-BD18-167343C5AF16}" => LOCAL_LOW,
        "{4C5C32FF-BB9D-43B0-B5B4-2D72E54EAAA4}" => SAVED_GAMES,
        "{374DE290-123F-4565-9164-39C4925E467B}" => DOWNLOADS,
        "{905E63B6-C1BF-494E-B29C-65B732D3D21A}" | "{6D809377-6AF0-444B-8957-A3773F02200E}" => 0x26, // programs
        "{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}" => 0x2a,
        "{F7F1ED05-9F6D-47A2-AAAE-29D317C6F066}" => 0x2b,
        "{ED4824AF-DCE4-45A8-81E2-FC7965083634}" => 0x2e, // documents of all users
        _ => return ERROR_FILE_NOT_FOUND,
    };
    let Some(path) = folder(id) else { return ERROR_FILE_NOT_FOUND };
    let text: Vec<u16> = windows_path(&path).trim_end_matches('\\').encode_utf16().chain([0]).collect();
    let copy = sys::malloc(text.len() * 2) as *mut u16; // freed with CoTaskMemFree
    std::ptr::copy_nonoverlapping(text.as_ptr(), copy, text.len());
    *out = copy;
    0
}
#[repr(C)]
struct ExecuteInfo {
    size: u32,
    mask: u32,
    owner: Handle,
    verb: *const u16,
    file: *const u16,
    parameters: *const u16,
    directory: *const u16,
    show: i32,
    instance: Handle,
    list: usize,
    class: usize,
    key: Handle,
    hot_key: u32,
    icon: Handle,
    process: Handle,
}
narrow::sized_shape!(ExecuteInfo { size: u32, mask: u32, owner: Handle, verb: *const u16, file: *const u16, parameters: *const u16, directory: *const u16, show: i32,
    instance: Handle, list: usize, class: usize, key: Handle, hot_key: u32, icon: Handle, process: Handle });

const ERROR_NO_ASSOCIATION: u32 = 1155;
pub const ERROR_DIRECTORY: u32 = 267;
pub const ERROR_BAD_EXE_FORMAT: u32 = 193;

/// Files have no icons here. Windows then uses its own.
unsafe extern "win64" fn ExtractIconExW(_file: *const u16, _index: i32, large: *mut usize, small: *mut usize, count: u32) -> u32 {
    for list in [large, small] {
        if !list.is_null() {
            std::ptr::write_bytes(list, 0, count as usize);
        }
    }
    0
}

unsafe extern "win64" fn ShellExecuteExW(info: *mut ExecuteInfo) -> Bool {
    const ERROR_INVALID_PARAMETER: u32 = 87;
    if info.is_null() || (*info).size as usize != size_of::<ExecuteInfo>() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let info = &mut *info;
    info.process = 0;
    match launch(info) {
        Ok(handle) => {
            info.instance = 33;
            info.process = handle;
            1
        }
        Err(code) => {
            // Older callers use the shell error in hInstApp instead of GetLastError.
            info.instance = match code {
                ERROR_NO_ASSOCIATION => 31,
                ERROR_BAD_EXE_FORMAT => 11,
                ERROR_DIRECTORY => 3,
                _ => code as usize,
            };
            fail(code, 0)
        }
    }
}

unsafe fn launch(info: &ExecuteInfo) -> Result<Handle, u32> {
    use crate::sync::objects;
    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x40;
    let text = |p: *const u16| if p.is_null() { String::new() } else { str_w(p) };
    let verb = text(info.verb);
    let file = text(info.file);
    if file.is_empty() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    if (!verb.is_empty() && !verb.eq_ignore_ascii_case("open")) || !file.to_ascii_lowercase().ends_with(".exe") {
        return Err(ERROR_NO_ASSOCIATION);
    }
    let path = |s: &str| crate::kernel32::unix_path(s).map(|p| PathBuf::from(p.to_string_lossy().as_ref()));
    let directory = text(info.directory);
    let dir = path(if directory.is_empty() { "." } else { &directory }).ok_or(ERROR_DIRECTORY)?;
    if !dir.is_dir() {
        return Err(ERROR_DIRECTORY);
    }
    let file = dir.join(path(&file).ok_or(ERROR_FILE_NOT_FOUND)?);
    // The first word has special quoting rules. All parameters use the ordinary rules.
    let args = split(&format!("program {}", text(info.parameters)));
    let child = crate::kernel32::child::start(&file, &args[1..], &dir, Default::default())?;
    Ok(if info.mask & SEE_MASK_NOCLOSEPROCESS != 0 { objects().add(child) } else { 0 })
}
/// A Windows program must not start programs of macOS, so nothing is opened.
unsafe extern "win64" fn ShellExecuteW(
    _owner: usize, _verb: *const u16, _file: *const u16, _parameters: *const u16, _directory: *const u16, _show: i32,
) -> usize {
    const SE_ERR_NOASSOC: usize = 31;
    fail(ERROR_NO_ASSOCIATION, SE_ERR_NOASSOC)
}

unsafe extern "win64" fn ShellExecuteA(
    owner: usize, _verb: usize, _file: usize, _parameters: usize, _directory: usize, show: i32,
) -> usize {
    let none = std::ptr::null();
    ShellExecuteW(owner, none, none, none, none, show)
}

/// The name under which windows are grouped in the task bar.
unsafe extern "win64" fn SetCurrentProcessExplicitAppUserModelID(_id: *const u16) -> u32 {
    0
}
unsafe extern "win64" fn GetCurrentProcessExplicitAppUserModelID(out: *mut usize) -> u32 {
    *out = 0;
    E_FAIL
}

/// Splits a command line by the rules of Windows: 2n backslashes before a quote are n
/// backslashes, and one more makes the quote ordinary.
pub fn split(line: &str) -> Vec<String> {
    let mut chars = line.chars().peekable();
    // The program name has no escapes.
    let mut name = String::new();
    let mut quoted = false;
    while let Some(c) = chars.next_if(|c| quoted || !matches!(c, ' ' | '\t')) {
        if c == '"' { quoted = !quoted } else { name.push(c) }
    }
    let mut out = vec![name];
    loop {
        while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
        if chars.peek().is_none() {
            return out;
        }
        let (mut word, mut quoted, mut slashes) = (String::new(), false, 0);
        while let Some(c) = chars.next_if(|c| quoted || !matches!(c, ' ' | '\t')) {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    word.extend(std::iter::repeat_n('\\', slashes / 2));
                    if slashes % 2 == 1 {
                        word.push('"');
                    } else if quoted && chars.next_if_eq(&'"').is_some() {
                        word.push('"'); // two quotes inside of quotes
                    } else {
                        quoted = !quoted;
                    }
                    slashes = 0;
                }
                _ => {
                    word.extend(std::iter::repeat_n('\\', slashes));
                    slashes = 0;
                    word.push(c);
                }
            }
        }
        word.extend(std::iter::repeat_n('\\', slashes));
        out.push(word);
    }
}
/// The list and its texts are one piece of memory, freed with LocalFree.
unsafe extern "win64" fn CommandLineToArgvW(line: *const u16, count: *mut i32) -> *mut *mut u16 {
    let words: Vec<Vec<u16>> = split(&str_w(line)).iter().map(|w| w.encode_utf16().chain([0]).collect()).collect();
    let list_size = (words.len() + 1) * size_of::<usize>();
    let list = sys::calloc(1, list_size + words.iter().map(Vec::len).sum::<usize>() * 2) as *mut *mut u16;
    let mut text = (list as *mut u8).add(list_size) as *mut u16;
    for (i, word) in words.iter().enumerate() {
        std::ptr::copy_nonoverlapping(word.as_ptr(), text, word.len());
        *list.add(i) = text;
        text = text.add(word.len());
    }
    *count = words.len() as i32;
    list
}

// Files cannot be dropped on windows yet.
unsafe extern "win64" fn DragAcceptFiles(_hwnd: usize, _accept: Bool) {}
unsafe extern "win64" fn DragQueryFileW(_drop: Handle, _index: u32, _out: *mut u16, _room: u32) -> u32 {
    0
}
unsafe extern "win64" fn DragFinish(_drop: Handle) {}

// --- advapi32 ---

/// The name of the user is private, so programs get a made-up one.
unsafe extern "win64" fn GetUserNameW(out: *mut u16, len: *mut u32) -> Bool {
    const NAME: [u16; 7] = [b'p' as u16, b'l' as u16, b'a' as u16, b'y' as u16, b'e' as u16, b'r' as u16, 0];
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let room = std::mem::replace(&mut *len, NAME.len() as u32);
    if (room as usize) < NAME.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(NAME.as_ptr(), out, NAME.len());
    1
}
unsafe extern "win64" fn GetUserNameA(out: *mut u8, len: *mut u32) -> Bool {
    let mut name = [0u16; 16];
    let mut n = name.len() as u32;
    GetUserNameW(name.as_mut_ptr(), &mut n);
    if *len < n {
        *len = n;
        return 0;
    }
    *len = n;
    (0..n as usize).for_each(|i| *out.add(i) = name[i] as u8);
    1
}

// Programs have no special rights and cannot get any.
unsafe extern "win64" fn OpenProcessToken(_process: Handle, _access: u32, out: *mut Handle) -> Bool {
    *out = 0;
    fail(ERROR_ACCESS_DENIED, 0)
}
unsafe extern "win64" fn OpenThreadToken(_thread: Handle, _access: u32, _own: Bool, out: *mut Handle) -> Bool {
    const ERROR_NO_TOKEN: u32 = 1008;
    *out = 0;
    if crate::security::access::is_acting() {
        // Something that can be closed. AccessCheck knows the user without it.
        *out = crate::sync::new_event(true);
        return 1;
    }
    fail(ERROR_NO_TOKEN, 0)
}
unsafe extern "win64" fn DuplicateToken(_token: Handle, _level: u32, out: *mut Handle) -> Bool {
    if !out.is_null() {
        *out = 0;
    }
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn DuplicateTokenEx(
    _token: Handle, _access: u32, _attributes: usize, _level: u32, _kind: u32, out: *mut Handle,
) -> Bool {
    if !out.is_null() {
        *out = 0;
    }
    fail(ERROR_INVALID_HANDLE, 0)
}
/// Whether the user belongs to a group. Programs ask that to find out if they run as an administrator.
unsafe extern "win64" fn CheckTokenMembership(_token: Handle, group: *const u8, out: *mut Bool) -> Bool {
    const ERROR_INVALID_SID: u32 = 1337;
    // Everyone, and all users of this computer: S-1-1-0, S-1-5-11 and S-1-5-32-545.
    const GROUPS: [&[u8]; 3] = [
        &[1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0],
        &[1, 1, 0, 0, 0, 0, 0, 5, 11, 0, 0, 0],
        &[1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 2, 0, 0],
    ];
    if group.is_null() || *group != 1 || out.is_null() {
        return fail(ERROR_INVALID_SID, 0);
    }
    let sid = std::slice::from_raw_parts(group, 8 + 4 * *group.add(1) as usize);
    *out = GROUPS.contains(&sid) as Bool;
    1
}
/// The program has no special rights.
unsafe extern "win64" fn PrivilegeCheck(_token: Handle, _wanted: usize, out: *mut Bool) -> Bool {
    *out = 0;
    1
}
unsafe extern "win64" fn LookupPrivilegeValueA(_system: usize, _name: usize, _out: usize) -> Bool {
    fail(ERROR_ACCESS_DENIED, 0)
}
unsafe extern "win64" fn LookupPrivilegeValueW(_system: usize, _name: usize, _out: usize) -> Bool {
    fail(ERROR_ACCESS_DENIED, 0)
}
unsafe extern "win64" fn AdjustTokenPrivileges(
    _token: Handle, _disable: Bool, _new: usize, _len: u32, _old: usize, _needed: usize,
) -> Bool {
    fail(ERROR_ACCESS_DENIED, 0)
}
/// A number that no one else gets until the next start of the computer.
unsafe extern "win64" fn AllocateLocallyUniqueId(out: *mut u64) -> Bool {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0x1_0000);
    out.write_unaligned(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    1
}

// The event log and event tracing do not exist. Programs do not notice.
unsafe extern "win64" fn RegisterEventSourceW(_server: usize, _name: usize) -> Handle {
    fail(ERROR_ACCESS_DENIED, 0)
}
unsafe extern "win64" fn DeregisterEventSource(_log: Handle) -> Bool {
    1
}
unsafe extern "win64" fn ReportEventW(
    _log: Handle, _kind: u16, _category: u16, _id: u32, _user: usize, _strings: u16, _len: u32, _text: usize, _data: usize,
) -> Bool {
    1
}
unsafe extern "win64" fn EventRegister(_provider: usize, _callback: usize, _argument: usize, out: *mut u64) -> u32 {
    *out = 0;
    0
}
// The older kind of events. Nobody listens to those either.
unsafe extern "win64" fn RegisterTraceGuidsW(
    _callback: usize, _context: usize, _provider: usize, _count: u32, _guids: usize, _path: usize, _name: usize, out: *mut u64,
) -> u32 {
    *out = 0;
    0
}
unsafe extern "win64" fn RegisterTraceGuidsA(
    callback: usize, context: usize, provider: usize, count: u32, guids: usize, path: usize, name: usize, out: *mut u64,
) -> u32 {
    RegisterTraceGuidsW(callback, context, provider, count, guids, path, name, out)
}
unsafe extern "win64" fn UnregisterTraceGuids(_registration: u64) -> u32 {
    0
}
unsafe extern "win64" fn GetTraceLoggerHandle(_buffer: usize) -> u64 {
    fail(ERROR_INVALID_HANDLE, u64::MAX)
}
unsafe extern "win64" fn GetTraceEnableLevel(_session: u64) -> u8 {
    0
}
unsafe extern "win64" fn GetTraceEnableFlags(_session: u64) -> u32 {
    0
}
unsafe extern "win64" fn TraceMessage(_session: u64, _flags: u32, _guid: usize, _number: u16) -> u32 {
    0
}
unsafe extern "win64" fn TraceEvent(_session: u64, _event: usize) -> u32 {
    0
}
unsafe extern "win64" fn EventSetInformation(_registration: u64, _class: u32, _data: usize, _len: u32) -> u32 {
    0
}
unsafe extern "win64" fn EventWrite(_registration: u64, _event: usize, _count: u32, _data: usize) -> u32 {
    0
}
unsafe extern "win64" fn EventEnabled(_registration: u64, _event: usize) -> u8 {
    0
}
unsafe extern "win64" fn EventProviderEnabled(_registration: u64, _level: u8, _keyword: u64) -> u8 {
    0
}
unsafe extern "win64" fn EventUnregister(_registration: u64) -> u32 {
    0
}
unsafe extern "win64" fn EventWriteTransfer(
    _registration: u64, _event: usize, _activity: usize, _related: usize, _count: u32, _data: usize,
) -> u32 {
    0
}
unsafe extern "win64" fn OpenSCManagerA(_computer: usize, _database: usize, _access: u32) -> Handle {
    fail(ERROR_ACCESS_DENIED, 0)
}
unsafe extern "win64" fn OpenSCManagerW(_computer: usize, _database: usize, _access: u32) -> Handle {
    fail(ERROR_ACCESS_DENIED, 0)
}
/// Functions of services. They all need a handle that nobody can have.
macro_rules! no_services {
    ($($name:ident)*) => {
        $(unsafe extern "win64" fn $name() -> Handle {
            fail(ERROR_INVALID_HANDLE, 0)
        })*
    };
}
// parameters: 0 OpenServiceA OpenServiceW CloseServiceHandle QueryServiceStatus QueryServiceStatusEx StartServiceA
// parameters: 0 StartServiceW ControlService EnumServicesStatusW
no_services! {
    OpenServiceA OpenServiceW CloseServiceHandle QueryServiceStatus QueryServiceStatusEx StartServiceA StartServiceW
    ControlService EnumServicesStatusW
}

// Of the old cryptography only random numbers and hashes work, the latter are in `hashes`.
const NTE_NO_KEY: u32 = 0x8009_000d;
const CRYPTOGRAPHY: Handle = 0x5ea0_0000;
unsafe extern "win64" fn CryptAcquireContextW(
    out: *mut Handle, _container: usize, _provider: usize, _kind: u32, _flags: u32,
) -> Bool {
    *out = CRYPTOGRAPHY;
    1
}
unsafe extern "win64" fn CryptAcquireContextA(
    out: *mut Handle, container: usize, provider: usize, kind: u32, flags: u32,
) -> Bool {
    CryptAcquireContextW(out, container, provider, kind, flags)
}
unsafe extern "win64" fn CryptReleaseContext(_provider: Handle, _flags: u32) -> Bool {
    1
}
unsafe extern "win64" fn CryptGenRandom(_provider: Handle, len: u32, out: *mut u8) -> Bool {
    SystemFunction036(out, len)
}
/// Its other name is RtlGenRandom.
unsafe extern "win64" fn SystemFunction036(out: *mut u8, len: u32) -> Bool {
    extern "C" {
        fn arc4random_buf(p: *mut std::ffi::c_void, n: usize);
    }
    arc4random_buf(out as *mut _, len as usize);
    1
}
unsafe extern "win64" fn CryptGetUserKey(_provider: Handle, _kind: u32, _out: usize) -> Bool {
    fail(NTE_NO_KEY, 0)
}
unsafe extern "win64" fn CryptEnumProvidersW(
    _index: u32, _reserved: usize, _flags: u32, _kind: usize, _name: usize, _len: usize,
) -> Bool {
    fail(ERROR_NO_MORE_ITEMS, 0)
}

// --- version ---

/// What the resources of a system DLL say: only the version of Windows that we answer to, in numbers.
fn system_version() -> Vec<u8> {
    const SIGNATURE: u32 = 0xfeef_04bd;
    const WINDOWS_NT: u32 = 0x4_0004;
    const DLL: u32 = 2;
    let (major, minor, build) = crate::kernel32::system::VERSION;
    let (high, low) = (major << 16 | minor, build << 16);
    let fixed = [SIGNATURE, 0x1_0000, high, low, high, low, 0x3f, 0, WINDOWS_NT, DLL, 0, 0, 0];
    let fixed: Vec<u16> = fixed.iter().flat_map(|n| [*n as u16, (*n >> 16) as u16]).collect();
    // English in Unicode. Chromium does not accept a version without a language.
    let language = version_node("Translation", false, &[0x409, 1200], &[]);
    let about = version_node("VS_VERSION_INFO", false, &fixed, &version_node("VarFileInfo", true, &[], &language));
    about.into_iter().flat_map(u16::to_le_bytes).collect()
}
/// A piece of a version: its length, that of the value, the kind, the key, the value, and the pieces in it.
fn version_node(key: &str, is_text: bool, value: &[u16], inside: &[u16]) -> Vec<u16> {
    let len = if is_text { value.len() } else { size_of_val(value) };
    let mut words: Vec<u16> = [0, len as u16, is_text as u16].into_iter().chain(key.encode_utf16()).chain([0]).collect();
    words.resize(words.len().next_multiple_of(2), 0);
    words.extend(value);
    words.extend(inside);
    words[0] = size_of_val(&words[..]) as u16;
    words
}
unsafe fn version_path(given: &str) -> Result<Vec<u8>, u32> {
    // The system DLLs are no files, or ones of ours without resources. Chromium learns the version of Windows
    // from kernel32.dll.
    let is_ours = crate::modules::Module::by_name(given).is_some();
    version_in_file(given).or_else(|e| if is_ours { Ok(system_version()) } else { Err(e) })
}
unsafe fn version_in_file(path: &str) -> Result<Vec<u8>, u32> {
    let path = crate::kernel32::unix_path(path).ok_or(ERROR_FILE_NOT_FOUND)?;
    let path = PathBuf::from(path.to_string_lossy().as_ref());
    let bytes = std::fs::read(&path).map_err(|_| ERROR_FILE_NOT_FOUND)?;
    let pe = crate::pe::parse(&bytes).map_err(|_| ERROR_RESOURCE_DATA_NOT_FOUND)?;
    let program = crate::about::Program { path: &path, file: &bytes, pe: &pe };
    program.resource(16, None).map(|v| v.to_vec()).ok_or(ERROR_RESOURCE_DATA_NOT_FOUND)
}
unsafe fn version(file: *const u16) -> Result<Vec<u8>, u32> {
    if file.is_null() { return Err(ERROR_FILE_NOT_FOUND) }
    version_path(&str_w(file))
}
unsafe extern "win64" fn GetFileVersionInfoSizeA(file: *const i8, ignored: *mut u32) -> u32 {
    if !ignored.is_null() {
        *ignored = 0;
    }
    if file.is_null() { return fail(ERROR_FILE_NOT_FOUND, 0) }
    version_path(&str_a(file)).map_or_else(|e| fail(e, 0), |v| v.len() as u32)
}
unsafe extern "win64" fn GetFileVersionInfoSizeExW(_flags: u32, file: *const u16, ignored: *mut u32) -> u32 {
    if !ignored.is_null() { *ignored = 0 }
    version(file).map_or_else(|e| fail(e, 0), |v| v.len() as u32)
}
unsafe extern "win64" fn GetFileVersionInfoSizeW(file: *const u16, ignored: *mut u32) -> u32 {
    GetFileVersionInfoSizeExW(0, file, ignored)
}
unsafe extern "win64" fn GetFileVersionInfoA(file: *const i8, _ignored: u32, len: u32, out: *mut u8) -> Bool {
    if file.is_null() { return fail(ERROR_FILE_NOT_FOUND, 0) }
    let data = match version_path(&str_a(file)) { Ok(v) => v, Err(e) => return fail(e, 0) };
    if out.is_null() || data.len() > len as usize { return fail(122, 0) }
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    1
}
unsafe extern "win64" fn GetFileVersionInfoExW(
    _flags: u32, file: *const u16, _ignored: u32, len: u32, out: *mut u8,
) -> Bool {
    let data = match version(file) { Ok(v) => v, Err(e) => return fail(e, 0) };
    if out.is_null() || data.len() > len as usize { return fail(122, 0) }
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    1
}
unsafe extern "win64" fn GetFileVersionInfoW(file: *const u16, ignored: u32, len: u32, out: *mut u8) -> Bool {
    GetFileVersionInfoExW(0, file, ignored, len, out)
}
// Each version node starts with three words and a terminated key. Both the value
// and its children start on DWORD boundaries. Text lengths count UTF-16 units.
fn version_value(block: &[u16], path: &str) -> Option<(usize, u32, bool)> {
    let mut start = 0;
    let mut end = block.len();
    let mut parts = path.split('\\').filter(|key| !key.is_empty());
    loop {
        let node = block.get(start..end)?;
        let len = *node.get(1)? as usize;
        let is_text = *node.get(2)? == 1;
        let units = if is_text { len } else { len.div_ceil(2) };
        let key = node.get(3..)?.iter().position(|&u| u == 0)?;
        let value = start + ((key + 5) & !1);
        if value + units > end { return None }
        let Some(part) = parts.next() else { return Some((value, len as u32, is_text)) };
        start = (value + units + 1) & !1;
        loop {
            let size = (*block.get(start)? as usize).div_ceil(2);
            if size < 4 || start + size > end { return None }
            let name = &block[start + 3..start + size];
            let length = name.iter().position(|&u| u == 0)?;
            if String::from_utf16_lossy(&name[..length]).eq_ignore_ascii_case(part) {
                end = start + size;
                break;
            }
            start += (size + 1) & !1;
        }
    }
}
unsafe extern "win64" fn VerQueryValueA(block: *const u16, path: *const i8, out: *mut *const u8, len: *mut u32) -> Bool {
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    static TEXTS: Mutex<BTreeMap<Vec<u16>, Box<[u8]>>> = Mutex::new(BTreeMap::new());
    if block.is_null() || path.is_null() || out.is_null() || len.is_null() { return fail(87, 0) }
    let words = std::slice::from_raw_parts(block, *block as usize / 2);
    let Some((at, size, is_text)) = version_value(words, &str_a(path)) else {
        return fail(ERROR_RESOURCE_DATA_NOT_FOUND, 0);
    };
    if !is_text {
        *out = block.add(at) as *const u8;
        *len = size;
        return 1;
    }
    let slice = &words[at..at + size as usize];
    let mut texts = TEXTS.lock().unwrap();
    let bytes = texts.entry(slice.to_vec()).or_insert_with(|| {
        let mut out = String::from_utf16_lossy(slice).into_bytes();
        if out.last() != Some(&0) {
            out.push(0);
        }
        out.into_boxed_slice()
    });
    *out = bytes.as_ptr();
    *len = bytes.len() as u32;
    1
}
unsafe extern "win64" fn VerQueryValueW(block: *const u16, path: *const u16, out: *mut *const u16, len: *mut u32) -> Bool {
    if block.is_null() || path.is_null() || out.is_null() || len.is_null() { return fail(87, 0) }
    let words = std::slice::from_raw_parts(block, *block as usize / 2);
    let Some((at, size, _)) = version_value(words, &str_w(path)) else { return fail(ERROR_RESOURCE_DATA_NOT_FOUND, 0) };
    *out = block.add(at);
    *len = size;
    1
}

// --- setupapi ---

// The lists of devices are in `devices`. No device has interfaces.
const ERROR_NO_MORE_ITEMS: u32 = 259;
const CR_NO_SUCH_DEVNODE: u32 = 13;

unsafe extern "win64" fn SetupDiEnumDeviceInterfaces(
    _list: Handle, _device: usize, _class: usize, _index: u32, _out: usize,
) -> Bool {
    fail(ERROR_NO_MORE_ITEMS, 0)
}
unsafe extern "win64" fn SetupDiGetDeviceInterfaceDetailA(
    _list: Handle, _interface: usize, _out: usize, _len: u32, _needed: usize, _device: usize,
) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn SetupDiGetDeviceInterfaceDetailW(
    _list: Handle, _interface: usize, _out: usize, _len: u32, _needed: usize, _device: usize,
) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn CM_Locate_DevNodeA(_out: usize, _id: usize, _flags: u32) -> u32 {
    CR_NO_SUCH_DEVNODE
}
unsafe extern "win64" fn CM_Get_Parent(_out: usize, _device: u32, _flags: u32) -> u32 {
    CR_NO_SUCH_DEVNODE
}
unsafe extern "win64" fn CM_Get_Device_IDA(_device: u32, _out: usize, _len: u32, _flags: u32) -> u32 {
    CR_NO_SUCH_DEVNODE
}

unsafe extern "win64" fn CM_Locate_DevNodeW(_out: usize, _id: usize, _flags: u32) -> u32 {
    CR_NO_SUCH_DEVNODE
}
unsafe extern "win64" fn CM_Get_DevNode_PropertyW(
    _device: u32, _key: usize, _kind: usize, _out: usize, _len: usize, _flags: u32,
) -> u32 {
    CR_NO_SUCH_DEVNODE
}
/// An empty list still has a NUL at its end.
unsafe extern "win64" fn CM_Get_Device_ID_List_SizeW(out: *mut u32, _filter: usize, _flags: u32) -> u32 {
    *out = 1;
    0
}
unsafe extern "win64" fn CM_Get_Device_ID_ListW(_filter: usize, out: *mut u16, room: u32, _flags: u32) -> u32 {
    if room > 0 {
        *out = 0;
    }
    0
}
unsafe extern "win64" fn CM_MapCrToWin32Err(result: u32, default: u32) -> u32 {
    if result == 0 { 0 } else { default }
}
unsafe extern "win64" fn SetupDiOpenDevRegKey(
    _list: Handle, _device: usize, _scope: u32, _profile: u32, _kind: u32, _access: u32,
) -> Handle {
    fail(ERROR_INVALID_HANDLE, usize::MAX)
}
unsafe extern "win64" fn SetupGetInfDriverStoreLocationW(
    _file: usize, _platform: usize, _locale: usize, _out: usize, _len: u32, _needed: usize,
) -> Bool {
    fail(ERROR_FILE_NOT_FOUND, 0)
}
unsafe extern "win64" fn CM_Get_Device_IDW(_device: u32, _out: usize, _len: u32, _flags: u32) -> u32 {
    CR_NO_SUCH_DEVNODE
}

// --- imm32 ---

unsafe extern "win64" fn ImmCreateContext() -> Handle {
    0
}
unsafe extern "win64" fn ImmDestroyContext(_context: Handle) -> Bool {
    0
}
unsafe extern "win64" fn ImmGetDescriptionW(_layout: Handle, _out: usize, _len: u32) -> u32 {
    0
}
unsafe extern "win64" fn ImmGetIMEFileNameW(_layout: Handle, _out: usize, _len: u32) -> u32 {
    0
}
/// No input method is ever open.
unsafe extern "win64" fn ImmGetOpenStatus(_context: Handle) -> Bool {
    0
}
unsafe extern "win64" fn ImmSetOpenStatus(_context: Handle, _is_open: Bool) -> Bool {
    0
}
unsafe extern "win64" fn ImmGetVirtualKey(_hwnd: usize) -> u32 {
    const VK_PROCESSKEY: u32 = 0xe5;
    VK_PROCESSKEY
}
unsafe extern "win64" fn ImmIsUIMessageA(_window: usize, _message: u32, _w: usize, _l: isize) -> Bool {
    0
}
unsafe extern "win64" fn ImmIsUIMessageW(_window: usize, _message: u32, _w: usize, _l: isize) -> Bool {
    0
}
unsafe extern "win64" fn ImmGetProperty(_layout: Handle, _what: u32) -> u32 {
    0
}

unsafe extern "win64" fn ImmGetContext(_hwnd: usize) -> Handle {
    0
}
unsafe extern "win64" fn ImmGetDefaultIMEWnd(_hwnd: usize) -> usize {
    0
}
unsafe extern "win64" fn ImmReleaseContext(_hwnd: usize, _context: Handle) -> Bool {
    1
}
unsafe extern "win64" fn ImmAssociateContext(_hwnd: usize, _context: Handle) -> Handle {
    0
}
unsafe extern "win64" fn ImmAssociateContextEx(_hwnd: usize, _context: Handle, _flags: u32) -> Bool {
    1
}
unsafe extern "win64" fn ImmSetConversionStatus(_context: Handle, _conversion: u32, _sentence: u32) -> Bool {
    0
}
unsafe extern "win64" fn ImmGetConversionStatus(_context: Handle, conversion: *mut u32, sentence: *mut u32) -> Bool {
    for out in [conversion, sentence] {
        if !out.is_null() {
            *out = 0;
        }
    }
    1
}
unsafe extern "win64" fn ImmGetCompositionStringW(_context: Handle, _what: u32, _out: usize, _len: u32) -> i32 {
    0
}
unsafe extern "win64" fn ImmSetCompositionStringW(
    _context: Handle, _what: u32, _text: usize, _len: u32, _reading: usize, _reading_len: u32,
) -> Bool {
    0
}
unsafe extern "win64" fn ImmSetCompositionWindow(_context: Handle, _form: usize) -> Bool {
    0
}
unsafe extern "win64" fn ImmSetCandidateWindow(_context: Handle, _form: usize) -> Bool {
    0
}
unsafe extern "win64" fn ImmGetCandidateListW(_context: Handle, _index: u32, _out: usize, _len: u32) -> u32 {
    0
}
unsafe extern "win64" fn ImmNotifyIME(_context: Handle, _action: u32, _index: u32, _value: u32) -> Bool {
    0
}
unsafe extern "win64" fn ImmGetIMEFileNameA(_layout: Handle, _out: usize, _len: u32) -> u32 {
    0
}

// --- comctl32 ---

unsafe extern "win64" fn InitCommonControls() {}
unsafe extern "win64" fn InitCommonControlsEx(_which: usize) -> Bool {
    1
}
unsafe extern "win64" fn InitNetworkAddressControl() -> Bool {
    1
}
unsafe extern "win64" fn DllGetVersion(info: *mut u32) -> u32 {
    if info.is_null() || *info < 20 {
        return E_INVALIDARG;
    }
    *info.add(1) = 6; // major
    *info.add(2) = 10; // minor
    *info.add(3) = 19045; // build
    *info.add(4) = 2; // DLLVER_PLATFORM_NT
    0
}

/// The background of a list whose pictures are drawn with holes.
const NO_COLOR: u32 = u32::MAX;
struct ImageList {
    width: i32,
    height: i32,
    images: Vec<Handle>,
    background: u32,
}
static IMAGE_LISTS: std::sync::LazyLock<std::sync::Mutex<(std::collections::HashMap<Handle, ImageList>, usize)>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new((std::collections::HashMap::new(), 0x5ec0_0000)));

unsafe extern "win64" fn ImageList_Create(cx: i32, cy: i32, _flags: u32, _initial: i32, _grow: i32) -> Handle {
    let mut table = IMAGE_LISTS.lock().unwrap();
    table.1 += 1;
    let handle = table.1;
    table.0.insert(handle, ImageList { width: cx.max(1), height: cy.max(1), images: Vec::new(), background: NO_COLOR });
    handle
}
unsafe extern "win64" fn ImageList_Destroy(handle: Handle) -> Bool {
    (handle == 0 || IMAGE_LISTS.lock().unwrap().0.remove(&handle).is_some()) as Bool
}
unsafe extern "win64" fn ImageList_GetIconSize(handle: Handle, cx: *mut i32, cy: *mut i32) -> Bool {
    let table = IMAGE_LISTS.lock().unwrap();
    let Some(list) = table.0.get(&handle) else { return 0 };
    if !cx.is_null() {
        *cx = list.width;
    }
    if !cy.is_null() {
        *cy = list.height;
    }
    1
}
unsafe extern "win64" fn ImageList_GetImageCount(handle: Handle) -> i32 {
    IMAGE_LISTS.lock().unwrap().0.get(&handle).map_or(0, |l| l.images.len() as i32)
}
unsafe extern "win64" fn ImageList_AddMasked(handle: Handle, bitmap: Handle, _mask: u32) -> i32 {
    let mut table = IMAGE_LISTS.lock().unwrap();
    let Some(list) = table.0.get_mut(&handle) else { return -1 };
    let start = list.images.len() as i32;
    let count = crate::gdi32::bitmap_size(bitmap).map_or(1, |(w, _)| (w / list.width).max(1)) as usize;
    list.images.extend(std::iter::repeat_n(bitmap, count));
    start
}
unsafe extern "win64" fn ImageList_ReplaceIcon(handle: Handle, index: i32, icon: Handle) -> i32 {
    let mut table = IMAGE_LISTS.lock().unwrap();
    let Some(list) = table.0.get_mut(&handle) else { return -1 };
    if index < 0 {
        list.images.push(icon);
        list.images.len() as i32 - 1
    } else if (index as usize) < list.images.len() {
        list.images[index as usize] = icon;
        index
    } else {
        -1
    }
}
unsafe extern "win64" fn ImageList_Remove(handle: Handle, index: i32) -> Bool {
    let mut table = IMAGE_LISTS.lock().unwrap();
    let Some(list) = table.0.get_mut(&handle) else { return 0 };
    if index < 0 {
        list.images.clear();
        return 1;
    }
    if (index as usize) < list.images.len() {
        list.images.remove(index as usize);
        return 1;
    }
    0
}
unsafe extern "win64" fn ImageList_GetIcon(handle: Handle, index: i32, _flags: u32) -> Handle {
    let table = IMAGE_LISTS.lock().unwrap();
    table.0.get(&handle).and_then(|l| usize::try_from(index).ok().and_then(|i| l.images.get(i))).copied().unwrap_or(0)
}
unsafe extern "win64" fn ImageList_DrawEx(
    handle: Handle, index: i32, dc: Handle, x: i32, y: i32, dx: i32, dy: i32, _bk: u32, _fg: u32, _style: u32,
) -> Bool {
    let (item, w, h) = {
        let table = IMAGE_LISTS.lock().unwrap();
        let Some(list) = table.0.get(&handle) else { return 0 };
        let Some(&item) = usize::try_from(index).ok().and_then(|i| list.images.get(i)) else { return 0 };
        (item, if dx > 0 { dx } else { list.width }, if dy > 0 { dy } else { list.height })
    };
    let r = crate::gdi32::region::Rect::new(x, y, x + w, y + h);
    let _ = crate::gdi32::draw_bitmap(dc, item, r);
    1
}

unsafe extern "win64" fn ImageList_Draw(handle: Handle, index: i32, dc: Handle, x: i32, y: i32, style: u32) -> Bool {
    ImageList_DrawEx(handle, index, dc, x, y, 0, 0, NO_COLOR, NO_COLOR, style)
}
unsafe extern "win64" fn ImageList_Add(handle: Handle, bitmap: Handle, _mask: Handle) -> i32 {
    ImageList_AddMasked(handle, bitmap, NO_COLOR)
}
unsafe extern "win64" fn ImageList_Replace(handle: Handle, index: i32, bitmap: Handle, _mask: Handle) -> Bool {
    (index >= 0 && ImageList_ReplaceIcon(handle, index, bitmap) >= 0) as Bool
}
/// Also removes all pictures.
unsafe extern "win64" fn ImageList_SetIconSize(handle: Handle, cx: i32, cy: i32) -> Bool {
    let mut table = IMAGE_LISTS.lock().unwrap();
    let Some(list) = table.0.get_mut(&handle) else { return 0 };
    (list.width, list.height) = (cx.max(1), cy.max(1));
    list.images.clear();
    1
}
unsafe extern "win64" fn ImageList_GetBkColor(handle: Handle) -> u32 {
    IMAGE_LISTS.lock().unwrap().0.get(&handle).map_or(NO_COLOR, |l| l.background)
}
unsafe extern "win64" fn ImageList_SetBkColor(handle: Handle, color: u32) -> u32 {
    let mut table = IMAGE_LISTS.lock().unwrap();
    table.0.get_mut(&handle).map_or(NO_COLOR, |l| std::mem::replace(&mut l.background, color))
}
/// Reads from an IStream of the program until there are enough bytes.
unsafe fn read_stream(stream: usize, len: usize) -> Option<Vec<u8>> {
    const READ: usize = 3; // the first method after those of IUnknown
    let mut data = vec![0u8; len];
    let mut at = 0;
    while at < len {
        let mut count = 0u32;
        let (to, left) = (data.as_mut_ptr().add(at), (len - at) as u32);
        let result = if narrow::is_on() {
            let methods = *(stream as *const u32) as usize as *const u32;
            narrow::call(*methods.add(READ) as usize, &[stream as u32, to as u32, left, &raw mut count as u32]) as u32
        } else {
            let methods = *(stream as *const *const usize);
            let read: unsafe extern "win64" fn(usize, *mut u8, u32, *mut u32) -> u32 =
                std::mem::transmute(*methods.add(READ));
            read(stream, to, left, &mut count)
        };
        if result as i32 <= -1 || count == 0 || count > left {
            return None;
        }
        at += count as usize;
    }
    Some(data)
}
/// Goes past a picture as it would be in a .bmp file.
unsafe fn skip_picture(stream: usize) -> Option<()> {
    let head = read_stream(stream, 14 + 40)?;
    let number = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap());
    let bits = number(14 + 12) >> 16;
    if head[..2] != *b"BM" || number(14) != 40 || bits > 32 {
        return None;
    }
    let (width, height) = (number(18), (number(22) as i32).unsigned_abs());
    let colors = if bits <= 8 && number(14 + 32) == 0 { 1 << bits } else { number(14 + 32).min(256) };
    let row = u64::from(width).checked_mul(bits.into())?.div_ceil(32) * 4;
    let size = row.checked_mul(height.into())? + u64::from(colors) * 4;
    const MOST: u64 = 64 << 20;
    (size <= MOST).then_some(())?;
    read_stream(stream, size as usize).map(|_| ())
}
/// Reads a list that a program has saved, for example into its own resources. The number and the size of its
/// pictures are right, but the pictures are not drawn.
unsafe extern "win64" fn ImageList_Read(stream: usize) -> Handle {
    const HAS_MASK: u16 = 1;
    let Some(head) = read_stream(stream, 28) else { return 0 };
    let short = |at: usize| u16::from_le_bytes([head[at], head[at + 1]]);
    let (count, cx, cy, flags) = (short(4), short(10), short(12), short(18));
    if head[..2] != *b"IL" || skip_picture(stream).is_none() {
        return 0;
    }
    if flags & HAS_MASK != 0 && skip_picture(stream).is_none() {
        return 0;
    }
    gunnlod::once("suttung: lists of pictures that come from streams are not drawn".into());
    let handle = ImageList_Create(cx.into(), cy.into(), flags.into(), count.into(), 0);
    let mut table = IMAGE_LISTS.lock().unwrap();
    let list = table.0.get_mut(&handle).unwrap();
    list.images = vec![0; count.into()];
    list.background = u32::from_le_bytes(head[14..18].try_into().unwrap());
    handle
}
unsafe extern "win64" fn ImageList_Write(_handle: Handle, _stream: usize) -> Bool {
    gunnlod::once("suttung: lists of pictures cannot be saved".into());
    0
}
// Pictures do not follow the mouse.
unsafe extern "win64" fn ImageList_SetDragCursorImage(_handle: Handle, _index: i32, _x: i32, _y: i32) -> Bool {
    1
}
unsafe extern "win64" fn ImageList_GetDragImage(_at: usize, _hot: usize) -> Handle {
    0
}
unsafe extern "win64" fn ImageList_BeginDrag(_handle: Handle, _index: i32, _x: i32, _y: i32) -> Bool {
    1
}
unsafe extern "win64" fn ImageList_EndDrag() {}
unsafe extern "win64" fn ImageList_DragEnter(_hwnd: usize, _x: i32, _y: i32) -> Bool {
    1
}
unsafe extern "win64" fn ImageList_DragLeave(_hwnd: usize) -> Bool {
    1
}
unsafe extern "win64" fn ImageList_DragMove(_x: i32, _y: i32) -> Bool {
    1
}
unsafe extern "win64" fn ImageList_DragShowNolock(_shows: Bool) -> Bool {
    1
}

/// A message with buttons of the program's own. Links, progress bars and choices are ignored.
unsafe extern "win64" fn TaskDialogIndirect(
    config: *const u8, pressed: *mut i32, radio: *mut i32, verification: *mut Bool,
) -> u32 {
    const SIZE: u32 = 160;
    const ERROR_ICON: usize = 0xfffe;
    let number = |at: usize| (config.add(at) as *const u32).read_unaligned();
    let pointer = |at: usize| (config.add(at) as *const usize).read_unaligned();
    // A small "pointer" is the number of a resource.
    let text = |p: usize| if p < 0x1_0000 { String::new() } else { str_w(p as *const u16) };
    if config.is_null() || number(0) != SIZE {
        return E_INVALIDARG;
    }
    let common = number(24);
    let (title, heading, content) = (text(pointer(28)), text(pointer(44)), text(pointer(52)));
    let (count, list, default) = (number(60) as usize, pointer(64), number(72) as i32);

    let mut buttons: Vec<(String, i32)> = Vec::new();
    for i in 0..count {
        let button = (list + i * 12) as *const u8; // an i32 and a pointer, packed
        let id = (button as *const i32).read_unaligned();
        buttons.push((text((button.add(4) as *const usize).read_unaligned()), id));
    }
    for (flag, name, id) in [(1, "OK", 1), (2, "Yes", 6), (4, "No", 7), (0x10, "Retry", 4), (8, "Cancel", 2), (0x20, "Close", 8)] {
        if common & flag != 0 {
            buttons.push((name.into(), id));
        }
    }
    if buttons.is_empty() {
        buttons.push(("OK".into(), 1));
    }
    let names: Vec<&str> = buttons.iter().map(|b| b.0.as_str()).collect();
    let first = buttons.iter().position(|b| b.1 == default).unwrap_or(0);
    let body = [heading, content].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
    let chosen = cocoa::message(title, body, &names, first, pointer(36) == ERROR_ICON);
    if !pressed.is_null() {
        *pressed = buttons[chosen].1;
    }
    if !radio.is_null() {
        *radio = 0;
    }
    if !verification.is_null() {
        *verification = 0;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        assert_eq!(split(r#""a b.exe" one "two words" "#), ["a b.exe", "one", "two words"]);
        assert_eq!(split(r#"x "a\"b" c\\d "e\\" """#), ["x", "a\"b", r"c\\d", r"e\", ""]);
        assert_eq!(split(r#"x "a""b""#), ["x", "a\"b"]);
    }
}
