//! Functions of many DLLs that programs seldom need, or that have nothing to tell here: rpcrt4,
//! sensapi, sfc, tbs and wevtapi as a whole, and some of kernel32, user32, shlwapi, crypt32 and others.
#![allow(non_snake_case)]
use crate::kernel32::{fail, str_a, str_w, Bool, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::modules::{api, Handle};
use crate::sys;
use gunnlod::com::Guid;
use gunnlod::once;
use std::ffi::{c_int, c_void};

const ERROR_NOT_SUPPORTED: u32 = 50;

// --- kernel32 ---

api! {
    lookup_kernel: CreateActCtxW ActivateActCtx DeactivateActCtx ReleaseActCtx StartThreadpoolIo
    CreateJobObjectA CreateJobObjectW AssignProcessToJobObject SetInformationJobObject
    PowerCreateRequest PowerSetRequest PowerClearRequest
    GetNumaNodeProcessorMask GetNumaNodeProcessorMaskEx GetNumaProcessorNode GetNumaProcessorNodeEx
    GetThreadIdealProcessorEx QueryUnbiasedInterruptTime GetProcessIoCounters QueryProcessCycleTime
    QueryIdleProcessorCycleTime GetCurrentThreadStackLimits GetThreadErrorMode FatalAppExitA GetSystemFirmwareTable
    GetProcessMitigationPolicy ReadConsoleA ReadDirectoryChangesW WriteFileEx HeapWalk GetWriteWatch
    WerRegisterCustomMetadata WerUnregisterCustomMetadata QueryIoRingCapabilities CreateIoRing CopyFile2 QueryThreadCycleTime
    GetConsoleScreenBufferInfoEx SetConsoleScreenBufferInfoEx SetCurrentConsoleFontEx GetNamedPipeClientProcessId
}
/// COPYFILE2_EXTENDED_PARAMETERS begins with its size and the same flags that CopyFileEx has. Returns an HRESULT.
unsafe extern "win64" fn CopyFile2(from: *const u16, to: *const u16, more: *const [u32; 2]) -> u32 {
    let flags = if more.is_null() { 0 } else { (*more)[1] };
    if crate::kernel32::files::CopyFileExW(from, to, None, 0, std::ptr::null(), flags) != 0 {
        return 0;
    }
    0x8007_0000 | crate::kernel32::GetLastError()
}
/// In nanoseconds, and only for the thread that asks.
unsafe extern "win64" fn QueryThreadCycleTime(_thread: Handle, out: *mut u64) -> Bool {
    extern "C" {
        fn clock_gettime_nsec_np(clock: u32) -> u64;
    }
    const CLOCK_THREAD_CPUTIME_ID: u32 = 16;
    *out = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID);
    1
}
/// Errors are never shown in windows, so there is no mode either.
unsafe extern "win64" fn GetThreadErrorMode() -> u32 {
    0
}
unsafe extern "win64" fn FatalAppExitA(_action: u32, text: *const i8) {
    eprintln!("suttung: the program ends itself: {}", str_a(text));
    crate::thread::exit_process(3)
}
macro_rules! no_kernel {
    ($($name:ident($($p:ident)*))*) => {
        $(unsafe extern "win64" fn $name($($p: usize),*) -> Bool {
            once(format!("suttung: {} is not supported", stringify!($name)));
            fail(ERROR_NOT_SUPPORTED, 0)
        })*
    };
}
// parameters: 4 GetSystemFirmwareTable
// parameters: 5 ReadConsoleA WriteFileEx
// parameters: 2 HeapWalk GetConsoleScreenBufferInfoEx SetConsoleScreenBufferInfoEx GetNamedPipeClientProcessId
// parameters: 3 SetCurrentConsoleFontEx
// parameters: 8 ReadDirectoryChangesW
no_kernel! {
    GetConsoleScreenBufferInfoEx(_a _b) SetConsoleScreenBufferInfoEx(_a _b) GetNamedPipeClientProcessId(_a _b)
    SetCurrentConsoleFontEx(_a _b _c)
    GetSystemFirmwareTable(_a _b _c _d) ReadConsoleA(_a _b _c _d _e) WriteFileEx(_a _b _c _d _e) HeapWalk(_a _b)
    ReadDirectoryChangesW(_a _b _c _d _e _f _g _h)
}
/// This one tells of a failure with a number that is not 0.
unsafe extern "win64" fn GetWriteWatch(
    _flags: u32, _start: usize, _size: usize, _out: usize, _count: usize, _unit: usize,
) -> u32 {
    once("suttung: GetWriteWatch is not supported".into());
    fail(ERROR_NOT_SUPPORTED, u32::MAX)
}
/// None of the restrictions that a program can put on itself are in force.
unsafe extern "win64" fn GetProcessMitigationPolicy(_process: Handle, _what: i32, out: *mut u8, len: usize) -> Bool {
    if out.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    std::ptr::write_bytes(out, 0, len);
    1
}
/// Nobody sends reports about crashes, so the notes for them have no reader.
unsafe extern "win64" fn WerRegisterCustomMetadata(_key: usize, _value: usize) -> u32 {
    0
}
unsafe extern "win64" fn WerUnregisterCustomMetadata(_key: usize) -> u32 {
    0
}
const E_NOTIMPL: u32 = 0x8000_4001;
/// Programs read files in the usual way then. This is new in Windows 11.
unsafe extern "win64" fn QueryIoRingCapabilities(_out: usize) -> u32 {
    E_NOTIMPL
}
unsafe extern "win64" fn CreateIoRing(_version: u32, _flags: u64, _submissions: u32, _completions: u32, _out: usize) -> u32 {
    E_NOTIMPL
}
/// Only the versions of DLLs depend on these contexts, and there is one of each here.
const CONTEXT: Handle = 0x5ac7_0000;
unsafe extern "win64" fn CreateActCtxW(_what: usize) -> Handle {
    CONTEXT
}
unsafe extern "win64" fn ActivateActCtx(_context: Handle, cookie: *mut usize) -> Bool {
    if cookie.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    *cookie = 1;
    1
}
unsafe extern "win64" fn DeactivateActCtx(_flags: u32, _cookie: usize) -> Bool {
    1
}
unsafe extern "win64" fn ReleaseActCtx(_context: Handle) {}
/// Nobody has such an object, since CreateThreadpoolIo is missing.
unsafe extern "win64" fn StartThreadpoolIo(_io: usize) {}
unsafe extern "win64" fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize) {
    (*low, *high) = crate::thread::stack_bounds();
}

/// Groups of processes. Programs mostly want their helpers to end with them, and helpers here notice that themselves.
struct Job;
unsafe extern "win64" fn CreateJobObjectW(_security: usize, _name: *const u16) -> Handle {
    crate::sync::create(None, crate::sync::Kind::Other(std::sync::Arc::new(Job)))
}
unsafe extern "win64" fn CreateJobObjectA(security: usize, _name: *const i8) -> Handle {
    CreateJobObjectW(security, std::ptr::null())
}
fn job_answer(job: Handle) -> Bool {
    if crate::sync::other::<Job>(job).is_none() {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    once("suttung: limits for groups of processes have no effect".into());
    1
}
unsafe extern "win64" fn AssignProcessToJobObject(job: Handle, _process: Handle) -> Bool {
    job_answer(job)
}
unsafe extern "win64" fn SetInformationJobObject(job: Handle, _kind: u32, _data: usize, _len: u32) -> Bool {
    job_answer(job)
}

/// Programs ask with these that the computer stays awake. Like with SetThreadExecutionState, macOS decides alone.
struct PowerRequest;
unsafe extern "win64" fn PowerCreateRequest(_reason: usize) -> Handle {
    crate::sync::create(None, crate::sync::Kind::Other(std::sync::Arc::new(PowerRequest)))
}
unsafe extern "win64" fn PowerSetRequest(request: Handle, _kind: u32) -> Bool {
    match crate::sync::other::<PowerRequest>(request) {
        Some(_) => 1,
        None => fail(ERROR_INVALID_HANDLE, 0),
    }
}
unsafe extern "win64" fn PowerClearRequest(request: Handle, kind: u32) -> Bool {
    PowerSetRequest(request, kind)
}

/// GROUP_AFFINITY. All processors are in one group and near all memory.
#[repr(C)]
struct Group {
    mask: u64,
    group: u16,
    reserved: [u16; 3],
}
narrow::same!(Group);
fn all_processors() -> u64 {
    let count = std::thread::available_parallelism().map_or(1, |n| n.get());
    if count >= 64 { u64::MAX } else { (1 << count) - 1 }
}
unsafe extern "win64" fn GetNumaNodeProcessorMask(node: u8, out: *mut u64) -> Bool {
    if node != 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    *out = all_processors();
    1
}
unsafe extern "win64" fn GetNumaNodeProcessorMaskEx(node: u16, out: *mut Group) -> Bool {
    if node != 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    out.write(Group { mask: all_processors(), group: 0, reserved: [0; 3] });
    1
}
unsafe extern "win64" fn GetNumaProcessorNode(processor: u8, out: *mut u8) -> Bool {
    let is_there = processor < 64 && all_processors() >> processor & 1 != 0;
    *out = if is_there { 0 } else { 0xff };
    if is_there { 1 } else { fail(ERROR_INVALID_PARAMETER, 0) }
}
/// The processor is a group and a number in it.
unsafe extern "win64" fn GetNumaProcessorNodeEx(processor: *const [u8; 4], out: *mut u16) -> Bool {
    let [group, _, number, _] = *processor;
    let mut node = 0;
    let is_there = group == 0 && GetNumaProcessorNode(number, &mut node) != 0;
    *out = if is_there { 0 } else { 0xffff };
    if is_there { 1 } else { fail(ERROR_INVALID_PARAMETER, 0) }
}
unsafe extern "win64" fn GetThreadIdealProcessorEx(_thread: Handle, out: *mut u32) -> Bool {
    *out = 0;
    1
}
unsafe extern "win64" fn QueryUnbiasedInterruptTime(out: *mut u64) -> Bool {
    extern "C" {
        fn clock_gettime_nsec_np(clock: u32) -> u64;
    }
    // This one stands still while the computer sleeps.
    const CLOCK_UPTIME_RAW: u32 = 8;
    if out.is_null() {
        return 0;
    }
    *out = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 100;
    1
}
/// Reads and writes of files are not counted.
unsafe extern "win64" fn GetProcessIoCounters(_process: Handle, out: *mut [u64; 6]) -> Bool {
    *out = [0; 6];
    1
}
unsafe extern "win64" fn QueryProcessCycleTime(_process: Handle, out: *mut u64) -> Bool {
    extern "C" {
        fn clock_gettime_nsec_np(clock: u32) -> u64;
    }
    const CLOCK_PROCESS_CPUTIME_ID: u32 = 12;
    *out = clock_gettime_nsec_np(CLOCK_PROCESS_CPUTIME_ID);
    1
}
unsafe extern "win64" fn QueryIdleProcessorCycleTime(len: *mut u32, out: *mut u64) -> Bool {
    let need = 8 * all_processors().count_ones();
    let room = std::mem::replace(&mut *len, need);
    if out.is_null() {
        return 1;
    }
    if room < need {
        const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::write_bytes(out, 0, need as usize / 8);
    1
}

// --- Functions that always fail ---

/// Each one has the error and the result that programs know from Windows.
macro_rules! always {
    ($($name:ident($($p:ident)*) = $error:expr, $result:expr;)*) => {
        $(unsafe extern "win64" fn $name($($p: usize),*) -> u32 {
            once(format!("suttung: {} is not supported", stringify!($name)));
            fail($error, $result)
        })*
    };
}
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_NO_SUCH_LOGON_SESSION: u32 = 1312;
const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_NO_SUCH_DEVICE: u32 = 433;
api! {
    lookup_symbols: SymInitialize SymInitializeW SymCleanup SymSetOptions SymGetOptions SymGetLineFromAddr64 SymGetModuleBase64
    SymGetModuleInfo64 SymGetModuleInfoW64 SymGetSymFromAddr64 SymFromAddr SymLoadModule64 SymLoadModuleExW SymUnloadModule64
    SymSetSearchPath SymSetSearchPathW SymGetSearchPathW SymRefreshModuleList SymSrvStoreFileW
}
api! { lookup_counters: PdhOpenQueryW PdhAddCounterW PdhCollectQueryData PdhGetFormattedCounterValue PdhCloseQuery }
api! { lookup_reports: ReportFault }
api! { lookup_passwords: CredReadW CredWriteW CredDeleteW CredFree }
api! { lookup_routes: GetIpForwardTable IcmpCreateFile IcmpCloseHandle IcmpSendEcho }
api! {
    lookup_devices: SetupDiGetDeviceInterfacePropertyW SetupDiOpenDeviceInterfaceW SetupDiClassGuidsFromNameA
    CM_Get_DevNode_Status
}
api! { lookup_input_methods: ImmDisableIME }
// parameters: 1 SymCleanup SymRefreshModuleList PdhCollectQueryData PdhCloseQuery IcmpCloseHandle
// parameters: 2 SymGetModuleBase64 SymSetSearchPath SymSetSearchPathW SymUnloadModule64 ReportFault CredWriteW
// parameters: 3 SymInitialize SymInitializeW SymGetModuleInfo64 SymGetModuleInfoW64 SymGetSearchPathW PdhOpenQueryW CredDeleteW
// parameters: 3 GetIpForwardTable
// parameters: 4 SymGetLineFromAddr64 SymGetSymFromAddr64 SymFromAddr PdhAddCounterW PdhGetFormattedCounterValue CredReadW
// parameters: 4 SetupDiOpenDeviceInterfaceW SetupDiClassGuidsFromNameA CM_Get_DevNode_Status
// parameters: 5 SymSrvStoreFileW
// parameters: 6 SymLoadModule64
// parameters: 8 SymLoadModuleExW IcmpSendEcho SetupDiGetDeviceInterfacePropertyW
always! {
    // The names of functions in a program, which are in files of its maker.
    SymInitialize(_a _b _c) = ERROR_NOT_SUPPORTED, 0;
    SymInitializeW(_a _b _c) = ERROR_NOT_SUPPORTED, 0;
    SymCleanup(_a) = ERROR_INVALID_HANDLE, 0;
    SymGetLineFromAddr64(_a _b _c _d) = ERROR_MOD_NOT_FOUND, 0;
    SymGetModuleBase64(_a _b) = ERROR_MOD_NOT_FOUND, 0;
    SymGetModuleInfo64(_a _b _c) = ERROR_MOD_NOT_FOUND, 0;
    SymGetModuleInfoW64(_a _b _c) = ERROR_MOD_NOT_FOUND, 0;
    SymGetSymFromAddr64(_a _b _c _d) = ERROR_MOD_NOT_FOUND, 0;
    SymFromAddr(_a _b _c _d) = ERROR_MOD_NOT_FOUND, 0;
    SymLoadModule64(_a _b _c _d _e _f) = ERROR_MOD_NOT_FOUND, 0;
    SymLoadModuleExW(_a _b _c _d _e _f _g _h) = ERROR_MOD_NOT_FOUND, 0;
    SymUnloadModule64(_a _b) = ERROR_MOD_NOT_FOUND, 0;
    SymSetSearchPath(_a _b) = ERROR_INVALID_HANDLE, 0;
    SymSetSearchPathW(_a _b) = ERROR_INVALID_HANDLE, 0;
    SymGetSearchPathW(_a _b _c) = ERROR_INVALID_HANDLE, 0;
    SymRefreshModuleList(_a) = ERROR_INVALID_HANDLE, 0;
    SymSrvStoreFileW(_a _b _c _d _e) = ERROR_NOT_SUPPORTED, 0;
    // Counters of the system. The result is the error, PDH_CSTATUS_NO_MACHINE or PDH_INVALID_HANDLE.
    PdhOpenQueryW(_a _b _c) = 0, 0x8000_07d0;
    PdhAddCounterW(_a _b _c _d) = 0, 0xc000_0bbc;
    PdhCollectQueryData(_a) = 0, 0xc000_0bbc;
    PdhGetFormattedCounterValue(_a _b _c _d) = 0, 0xc000_0bbc;
    PdhCloseQuery(_a) = 0, 0xc000_0bbc;
    ReportFault(_a _b) = 0, 3; // frrvErr
    // There is no store for passwords.
    CredReadW(_a _b _c _d) = ERROR_NOT_FOUND, 0;
    CredWriteW(_a _b) = ERROR_NO_SUCH_LOGON_SESSION, 0;
    CredDeleteW(_a _b _c) = ERROR_NOT_FOUND, 0;
    GetIpForwardTable(_a _b _c) = ERROR_NOT_SUPPORTED, ERROR_NOT_SUPPORTED;
    IcmpCloseHandle(_a) = ERROR_INVALID_HANDLE, 0;
    IcmpSendEcho(_a _b _c _d _e _f _g _h) = ERROR_INVALID_HANDLE, 0;
    SetupDiGetDeviceInterfacePropertyW(_a _b _c _d _e _f _g _h) = ERROR_NO_SUCH_DEVICE, 0;
    SetupDiOpenDeviceInterfaceW(_a _b _c _d) = ERROR_NO_SUCH_DEVICE, 0;
    SetupDiClassGuidsFromNameA(_a _b _c _d) = ERROR_NOT_SUPPORTED, 0;
    CM_Get_DevNode_Status(_a _b _c _d) = 0, 13; // CR_NO_SUCH_DEVNODE
}
unsafe extern "win64" fn SymSetOptions(options: u32) -> u32 {
    options
}
unsafe extern "win64" fn SymGetOptions() -> u32 {
    0
}
unsafe extern "win64" fn CredFree(_memory: usize) {}
unsafe extern "win64" fn IcmpCreateFile() -> Handle {
    once("suttung: IcmpCreateFile is not supported".into());
    fail(ERROR_NOT_SUPPORTED, usize::MAX)
}
/// Input methods of Windows are never there.
unsafe extern "win64" fn ImmDisableIME(_thread: u32) -> Bool {
    1
}

// --- shell32 ---

api! { lookup_shell: SHCreateDirectoryExW }
/// Also makes the folders above it. Returns an error.
unsafe extern "win64" fn SHCreateDirectoryExW(_hwnd: usize, path: *const u16, _security: usize) -> u32 {
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_BAD_PATHNAME: u32 = 161;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    let path = str_w(path);
    if !path.starts_with("\\\\") && path.as_bytes().get(1) != Some(&b':') {
        return ERROR_BAD_PATHNAME;
    }
    let Some(path) = crate::kernel32::unix_path(&path) else { return ERROR_PATH_NOT_FOUND };
    let path = std::path::PathBuf::from(path.to_string_lossy().as_ref());
    if path.exists() {
        return ERROR_ALREADY_EXISTS;
    }
    if std::fs::create_dir_all(path).is_ok() { 0 } else { ERROR_ACCESS_DENIED }
}

// --- user32 ---

api! { lookup_user: wsprintfA wsprintfW LoadAcceleratorsW LoadAcceleratorsA AddClipboardFormatListener
    RemoveClipboardFormatListener ActivateKeyboardLayout GetPhysicalCursorPos SetPhysicalCursorPos
    LogicalToPhysicalPoint PhysicalToLogicalPoint RealGetWindowClassA }
// Windows are never stretched, so both kinds of places are the same.
unsafe extern "win64" fn GetPhysicalCursorPos(out: *mut crate::user32::Point) -> Bool {
    crate::user32::input::GetCursorPos(out)
}
unsafe extern "win64" fn SetPhysicalCursorPos(x: i32, y: i32) -> Bool {
    crate::user32::input::SetCursorPos(x, y)
}
unsafe extern "win64" fn LogicalToPhysicalPoint(_hwnd: usize, _point: usize) -> Bool {
    1
}
unsafe extern "win64" fn PhysicalToLogicalPoint(_hwnd: usize, _point: usize) -> Bool {
    1
}
unsafe extern "win64" fn RealGetWindowClassA(hwnd: usize, out: *mut u8, room: u32) -> u32 {
    crate::user32::GetClassNameA(hwnd, out, room as i32) as u32
}
/// Tables of keys in the resources of a program.
unsafe extern "win64" fn LoadAcceleratorsW(_module: Handle, _name: usize) -> Handle {
    const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;
    fail(ERROR_RESOURCE_NAME_NOT_FOUND, 0)
}
unsafe extern "win64" fn LoadAcceleratorsA(module: Handle, name: usize) -> Handle {
    LoadAcceleratorsW(module, name)
}
unsafe extern "win64" fn AddClipboardFormatListener(_hwnd: usize) -> Bool {
    once("suttung: programs are not told about changes of the clipboard".into());
    1
}
unsafe extern "win64" fn RemoveClipboardFormatListener(_hwnd: usize) -> Bool {
    1
}
/// The user chooses the keyboard in macOS. The answer is the one that was there.
unsafe extern "win64" fn ActivateKeyboardLayout(_layout: usize, _flags: u32) -> usize {
    crate::user32::input::GetKeyboardLayout(0)
}
/// The text never has more than 1024 characters, with the NUL.
unsafe extern "win64" fn wide_format(out: *mut u16, format: *const u16, args: *const u64) -> c_int {
    const MOST: usize = 1024;
    let mut text = [0u16; MOST];
    let n = crate::ucrt::more::_vsnwprintf(text.as_mut_ptr(), MOST - 1, format, args);
    let n = if n < 0 { MOST - 1 } else { n as usize };
    text[n] = 0;
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, n + 1);
    n as c_int
}
unsafe extern "win64" fn narrow_format(out: *mut u8, format: *const u8, args: *const u64) -> c_int {
    const MOST: usize = 1024;
    let mut text = [0u8; MOST];
    let n = crate::ucrt::more::_vsnprintf(text.as_mut_ptr(), MOST - 1, format, args);
    let n = if n < 0 { MOST - 1 } else { n as usize };
    text[n] = 0;
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, n + 1);
    n as c_int
}
/// For programs of 32 bits: the function with a list, and how many parameters come before it.
pub fn with_list(name: &str) -> Option<(narrow::Slot, usize)> {
    Some(match name {
        "wsprintfA" => (narrow::slot!(narrow_format)?, 2),
        "wsprintfW" => (narrow::slot!(wide_format)?, 2),
        _ => return None,
    })
}
#[unsafe(naked)]
unsafe extern "win64" fn wsprintfA(_out: *mut u8, _format: *const u8) -> c_int {
    std::arch::naked_asm!(
        "mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea r8, [rsp + 24]", "jmp {format}", format = sym narrow_format
    )
}
/// Puts the arguments that came in registers before the others, which makes a list of them all.
#[unsafe(naked)]
unsafe extern "win64" fn wsprintfW(_out: *mut u16, _format: *const u16) -> c_int {
    std::arch::naked_asm!(
        "mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea r8, [rsp + 24]", "jmp {format}", format = sym wide_format
    )
}

// --- shlwapi ---

api! {
    lookup_paths: PathCombineA PathCombineW PathCanonicalizeA PathCanonicalizeW PathRenameExtensionW PathStripPathA PathRemoveFileSpecA PathFindExtensionW PathRemoveExtensionW
    PathStripToRootA PathStripToRootW PathSkipRootA PathSkipRootW PathIsUNCA PathIsUNCW SHStrDupW AssocQueryStringW
}
unsafe extern "win64" fn PathIsUNCA(path: *const i8) -> Bool {
    (!path.is_null() && str_a(path).starts_with("\\\\")) as Bool
}
const MAX_PATH: usize = 260;
/// Takes parts like ".." out without looking at the disk.
fn canonical(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('\\') {
        match part {
            "." => {}
            ".." if parts.len() > 1 => _ = parts.pop(),
            ".." => {}
            _ => parts.push(part),
        }
    }
    let mut path = parts.join("\\");
    if path.is_empty() || path.len() == 2 && path.ends_with(':') {
        path.push('\\');
    }
    path
}
/// None if there is nothing to combine.
fn combined(folder: Option<String>, file: Option<String>) -> Option<String> {
    if folder.is_none() && file.is_none() {
        return None;
    }
    let (folder, file) = (folder.unwrap_or_default(), file.unwrap_or_default());
    let is_whole = file.starts_with("\\\\") || file.as_bytes().get(1) == Some(&b':');
    let path = if folder.is_empty() || is_whole {
        file
    } else if file.is_empty() {
        folder
    } else if let Some(rest) = file.strip_prefix('\\') {
        // From the root of the same drive.
        format!("{}\\{rest}", folder.get(..2).filter(|d| d.ends_with(':')).unwrap_or(""))
    } else {
        format!("{}\\{file}", folder.trim_end_matches('\\'))
    };
    Some(canonical(&path))
}
/// Writes a path with its NUL, or an empty one if there is no path or no room.
unsafe fn give_path<T: Copy + Default>(path: Option<String>, out: *mut T, units: impl Fn(&str) -> Vec<T>) -> bool {
    if out.is_null() {
        return false;
    }
    let units = path.map(|p| units(&p)).filter(|u| u.len() < MAX_PATH);
    let is_there = units.is_some();
    let units = units.unwrap_or_default();
    std::ptr::copy_nonoverlapping(units.as_ptr(), out, units.len());
    *out.add(units.len()) = T::default();
    is_there
}
fn wide_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}
unsafe extern "win64" fn PathCombineA(out: *mut u8, folder: *const i8, file: *const i8) -> *mut u8 {
    let text = |p: *const i8| (!p.is_null()).then(|| str_a(p));
    let is_there = give_path(combined(text(folder), text(file)), out, |t| t.as_bytes().to_vec());
    if is_there { out } else { std::ptr::null_mut() }
}
unsafe extern "win64" fn PathCombineW(out: *mut u16, folder: *const u16, file: *const u16) -> *mut u16 {
    let text = |p: *const u16| (!p.is_null()).then(|| str_w(p));
    let is_there = give_path(combined(text(folder), text(file)), out, wide_units);
    if is_there { out } else { std::ptr::null_mut() }
}
unsafe extern "win64" fn PathCanonicalizeA(out: *mut u8, path: *const i8) -> Bool {
    if out.is_null() || path.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    give_path(Some(canonical(&str_a(path))), out, |t| t.as_bytes().to_vec()) as Bool
}
unsafe extern "win64" fn PathCanonicalizeW(out: *mut u16, path: *const u16) -> Bool {
    if out.is_null() || path.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    give_path(Some(canonical(&str_w(path))), out, wide_units) as Bool
}
unsafe extern "win64" fn PathRenameExtensionW(path: *mut u16, extension: *const u16) -> Bool {
    let end = PathFindExtensionW(path);
    if end.is_null() || extension.is_null() {
        return 0;
    }
    let (kept, units) = (end.offset_from(path) as usize, wide_units(&str_w(extension)));
    if kept + units.len() >= MAX_PATH {
        return 0;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), end, units.len());
    *end.add(units.len()) = 0;
    1
}
unsafe extern "win64" fn PathStripPathA(path: *mut u8) {
    let text = str_a(path.cast());
    let start = text.rfind(['\\', '/', ':']).map_or(0, |i| i + 1);
    if start < text.len() {
        std::ptr::copy(path.add(start), path, text.len() - start + 1);
    }
}
/// Cuts off the last part. Returns whether there was one.
unsafe extern "win64" fn PathRemoveFileSpecA(path: *mut u8) -> i32 {
    let text = str_a(path.cast());
    let end = match text.rfind(['\\', '/']) {
        // The root keeps its backslash.
        Some(at) if at == 0 || text[..at].ends_with(':') => at + 1,
        Some(at) => at,
        None => 0,
    };
    let is_shorter = end < text.len();
    if is_shorter {
        *path.add(end) = 0;
    }
    is_shorter.into()
}
unsafe extern "win64" fn PathFindExtensionW(path: *mut u16) -> *mut u16 {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut len = 0usize;
    let mut dot = None;
    while *path.add(len) != 0 {
        match *path.add(len) {
            0x2e => dot = Some(len),
            0x5c | 0x2f | 0x3a => dot = None,
            _ => {}
        }
        len += 1;
    }
    path.add(dot.unwrap_or(len))
}
unsafe extern "win64" fn PathRemoveExtensionW(path: *mut u16) {
    let ext = PathFindExtensionW(path);
    if !ext.is_null() {
        *ext = 0;
    }
}
/// How much of a path is its root, as `C:\` or `\\server\folder`.
fn root_of(text: &str) -> Option<usize> {
    Some(if text.as_bytes().get(1) == Some(&b':') {
        if text.as_bytes().get(2).is_some_and(|c| *c == b'\\' || *c == b'/') { 3 } else { 2 }
    } else if text.starts_with("\\\\") {
        let mut slashes = 0;
        let mut cut = text.len();
        for (i, c) in text.char_indices().skip(2) {
            if c == '\\' {
                slashes += 1;
                if slashes == 2 {
                    cut = i;
                    break;
                }
            }
        }
        cut
    } else {
        return None;
    })
}
/// How much of a path comes before its first folder, with the slash. `C:` alone has no root to skip.
fn skipped_by(text: &str) -> Option<usize> {
    let end = root_of(text)?;
    if text.starts_with("\\\\") {
        return Some(if text[end..].starts_with('\\') { end + 1 } else { end });
    }
    (end == 3).then_some(end)
}
unsafe extern "win64" fn PathSkipRootA(path: *const u8) -> *const u8 {
    let end = if path.is_null() { None } else { skipped_by(&str_a(path.cast())) };
    end.map_or(std::ptr::null(), |end| path.add(end))
}
unsafe extern "win64" fn PathSkipRootW(path: *const u16) -> *const u16 {
    if path.is_null() {
        return path;
    }
    let text = str_w(path);
    skipped_by(&text).map_or(std::ptr::null(), |end| path.add(text[..end].encode_utf16().count()))
}
unsafe extern "win64" fn PathStripToRootA(path: *mut u8) -> Bool {
    if path.is_null() {
        return 0;
    }
    let Some(end) = root_of(&str_a(path.cast())) else { return 0 };
    *path.add(end) = 0;
    1
}
unsafe extern "win64" fn PathStripToRootW(path: *mut u16) -> Bool {
    if path.is_null() {
        return 0;
    }
    let text = str_w(path);
    let Some(end) = root_of(&text) else { return 0 };
    let units: Vec<u16> = text[..end].encode_utf16().collect();
    std::ptr::copy_nonoverlapping(units.as_ptr(), path, units.len());
    *path.add(units.len()) = 0;
    1
}
unsafe extern "win64" fn PathIsUNCW(path: *const u16) -> Bool {
    (!path.is_null() && str_w(path).starts_with("\\\\")) as Bool
}
unsafe extern "win64" fn SHStrDupW(text: *const u16, out: *mut *mut u16) -> u32 {
    const E_OUTOFMEMORY: u32 = 0x8007_000e;
    if text.is_null() || out.is_null() {
        return 0x8007_0057;
    }
    let mut len = 0usize;
    while *text.add(len) != 0 {
        len += 1;
    }
    let p = sys::malloc((len + 1) * 2).cast::<u16>();
    if p.is_null() {
        *out = std::ptr::null_mut();
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(text, p, len + 1);
    *out = p;
    0
}
/// No kind of file belongs to a program.
unsafe extern "win64" fn AssocQueryStringW(
    _flags: u32, _what: u32, _kind: usize, _extra: usize, _out: usize, _len: usize,
) -> u32 {
    const NO_ASSOCIATION: u32 = 0x8007_0483;
    NO_ASSOCIATION
}

// --- rpcrt4 ---

api! { lookup_rpc: UuidCreate UuidToStringA RpcStringFreeA }
unsafe extern "win64" fn UuidCreate(out: *mut Guid) -> u32 {
    crate::ole32::CoCreateGuid(out)
}
unsafe extern "win64" fn UuidToStringA(id: *const Guid, out: *mut *mut u8) -> u32 {
    const RPC_S_OUT_OF_MEMORY: u32 = 14;
    let text = crate::ole32::format_guid(*id).trim_matches(['{', '}']).to_lowercase();
    *out = sys::malloc(text.len() + 1) as *mut u8;
    if (*out).is_null() {
        return RPC_S_OUT_OF_MEMORY;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), *out, text.len());
    *(*out).add(text.len()) = 0;
    0
}
unsafe extern "win64" fn RpcStringFreeA(text: *mut *mut c_void) -> u32 {
    sys::free(*text);
    *text = std::ptr::null_mut();
    0
}

// --- sensapi, sfc, tbs and wevtapi ---

api! {
    lookup_system: IsNetworkAlive SfcIsFileProtected Tbsi_Context_Create Tbsip_Context_Close Tbsip_Submit_Command
    EvtClose EvtQuery EvtNext EvtRender EvtCreateRenderContext EvtOpenPublisherMetadata EvtFormatMessage EvtSubscribe
}
unsafe extern "win64" fn IsNetworkAlive(kind: *mut u32) -> Bool {
    const LAN: u32 = 1;
    let is_online = crate::net::names::is_online();
    if !kind.is_null() {
        *kind = if is_online != 0 { LAN } else { 0 };
    }
    fail(0, is_online)
}
/// Windows protects its own files. There are none.
unsafe extern "win64" fn SfcIsFileProtected(_rpc: Handle, _path: *const u16) -> Bool {
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    fail(ERROR_FILE_NOT_FOUND, 0)
}
/// Macs have no TPM.
const TBS_E_TPM_NOT_FOUND: u32 = 0x8028_400f;
const TBS_E_INVALID_CONTEXT: u32 = 0x8028_4003;
unsafe extern "win64" fn Tbsi_Context_Create(_version: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        *out = 0;
    }
    TBS_E_TPM_NOT_FOUND
}
unsafe extern "win64" fn Tbsip_Context_Close(_context: usize) -> u32 {
    TBS_E_INVALID_CONTEXT
}
unsafe extern "win64" fn Tbsip_Submit_Command(
    _context: usize, _locality: u32, _priority: u32, _command: usize, _len: u32, _out: usize, _out_len: usize,
) -> u32 {
    TBS_E_INVALID_CONTEXT
}
// Windows Event Log does not exist on macOS.
unsafe extern "win64" fn EvtClose(_event: Handle) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn EvtQuery(_session: Handle, _path: usize, _query: usize, _flags: u32) -> Handle {
    fail(ERROR_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn EvtNext(
    _result: Handle, _size: u32, _events: usize, _timeout: u32, _flags: u32, returned: *mut u32,
) -> Bool {
    if !returned.is_null() {
        *returned = 0;
    }
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn EvtRender(
    _context: Handle, _fragment: Handle, _flags: u32, _size: u32, _buffer: usize, used: *mut u32, count: *mut u32,
) -> Bool {
    if !used.is_null() {
        *used = 0;
    }
    if !count.is_null() {
        *count = 0;
    }
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn EvtCreateRenderContext(_count: u32, _paths: usize, _flags: u32) -> Handle {
    fail(ERROR_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn EvtOpenPublisherMetadata(
    _session: Handle, _publisher: usize, _path: usize, _locale: u32, _flags: u32,
) -> Handle {
    fail(ERROR_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn EvtFormatMessage(
    _metadata: Handle, _event: Handle, _id: u32, _count: u32, _values: usize, _flags: u32, _size: u32, _out: usize,
    used: *mut u32,
) -> Bool {
    if !used.is_null() {
        *used = 0;
    }
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn EvtSubscribe(
    _session: Handle, _signal: Handle, _channel: usize, _query: usize, _bookmark: Handle, _context: usize,
    _callback: usize, _flags: u32,
) -> Handle {
    fail(ERROR_NOT_SUPPORTED, 0)
}

// --- crypt32 ---

api! {
    lookup_certificates: CertFindExtension CryptStringToBinaryA CryptStringToBinaryW CryptBinaryToStringA CryptBinaryToStringW CertFreeCRLContext CertFreeCTLContext
    CertFreeCertificateChainEngine CertCreateCertificateChainEngine CertGetNameStringA CertGetNameStringW PFXImportCertStore
}
/// CERT_EXTENSION: the name, whether it is critical, and the value.
#[repr(C)]
struct Extension {
    name: *const i8,
    is_critical: Bool,
    /// The value is a structure of its own, and begins where a pointer can.
    value: (u32, *const u8),
}
narrow::unknown!(Extension);
unsafe extern "win64" fn CertFindExtension(name: *const i8, count: u32, list: *const Extension) -> *const Extension {
    let wanted = str_a(name);
    (0..count as usize).map(|i| list.add(i)).find(|e| str_a((**e).name) == wanted).unwrap_or(std::ptr::null())
}
/// Text without a header, in base64 or as hexadecimal numbers.
fn decode(text: &str, is_hex: bool) -> Option<Vec<u8>> {
    let (alphabet, bits): (&[u8], u32) = if is_hex {
        (b"0123456789abcdef", 4)
    } else {
        (b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/", 6)
    };
    let (mut out, mut value, mut have) = (Vec::new(), 0u32, 0);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace()) {
        if c == b'=' && !is_hex {
            break;
        }
        let c = if is_hex { c.to_ascii_lowercase() } else { c };
        value = value << bits | alphabet.iter().position(|a| *a == c)? as u32;
        have += bits;
        if have >= 8 {
            have -= 8;
            out.push((value >> have) as u8);
            value &= (1 << have) - 1;
        }
    }
    Some(out)
}
unsafe fn string_to_binary(
    all: &str, kind: u32, out: *mut u8, size: *mut u32, skipped: *mut u32, used: *mut u32,
) -> Bool {
    const ERROR_INVALID_DATA: u32 = 13;
    const ERROR_MORE_DATA: u32 = 234;
    const WITH_HEADER: u32 = 0;
    const BASE64: u32 = 1;
    const HEX: u32 = 4;
    const BASE64_ANY: u32 = 6;
    const HEX_RAW: u32 = 12;
    let all = all.trim_end_matches('\0');
    let start = all.find("-----BEGIN").filter(|_| matches!(kind, WITH_HEADER | BASE64_ANY));
    let body = start.and_then(|start| {
        let rest = &all[start..];
        let rest = &rest[rest.find('\n')? + 1..];
        Some(&rest[..rest.find("-----END")?])
    });
    let found = match (kind, body) {
        (WITH_HEADER | BASE64_ANY, Some(body)) => decode(body, false),
        (BASE64 | BASE64_ANY, _) => decode(all, false),
        (HEX | HEX_RAW, _) => decode(all, true),
        _ => None,
    };
    let Some(found) = found else { return fail(ERROR_INVALID_DATA, 0) };
    let room = std::mem::replace(&mut *size, found.len() as u32);
    if !skipped.is_null() {
        *skipped = start.unwrap_or(0) as u32;
    }
    if !used.is_null() {
        *used = if body.is_some() { WITH_HEADER } else { kind };
    }
    if out.is_null() {
        return 1;
    }
    if (room as usize) < found.len() {
        return fail(ERROR_MORE_DATA, 0);
    }
    std::ptr::copy_nonoverlapping(found.as_ptr(), out, found.len());
    1
}
unsafe extern "win64" fn CryptStringToBinaryA(
    text: *const u8, len: u32, kind: u32, out: *mut u8, size: *mut u32, skipped: *mut u32, used: *mut u32,
) -> Bool {
    let bytes = if len == 0 { str_a(text.cast()).into_bytes() } else { std::slice::from_raw_parts(text, len as usize).to_vec() };
    string_to_binary(&String::from_utf8_lossy(&bytes), kind, out, size, skipped, used)
}
unsafe extern "win64" fn CryptStringToBinaryW(
    text: *const u16, len: u32, kind: u32, out: *mut u8, size: *mut u32, skipped: *mut u32, used: *mut u32,
) -> Bool {
    let text = if len == 0 {
        str_w(text)
    } else {
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len as usize))
    };
    string_to_binary(&text, kind, out, size, skipped, used)
}
/// The opposite: text in lines, as base64 with 64 characters in each, or as hexadecimal numbers with 16.
fn encode(data: &[u8], kind: u32) -> Option<String> {
    const HEADER: u32 = 0;
    const BASE64: u32 = 1;
    const HEX: u32 = 4;
    const HEX_RAW: u32 = 12;
    const ONE_LINE: u32 = 0x4000_0000;
    const ONLY_LF: u32 = 0x8000_0000;
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let end = if kind & ONE_LINE != 0 { "" } else if kind & ONLY_LF != 0 { "\n" } else { "\r\n" };
    let kind = kind & !(ONE_LINE | ONLY_LF);
    let lines: Vec<String> = match kind {
        HEADER | BASE64 => data.chunks(48).map(|line| {
            line.chunks(3).flat_map(|three| {
                let at = |i: usize| u32::from(three.get(i).copied().unwrap_or(0));
                let all = at(0) << 16 | at(1) << 8 | at(2);
                let letter = move |i: usize| ALPHABET[(all >> (18 - 6 * i) & 63) as usize] as char;
                let len = three.len();
                (0..4).map(move |i| if i <= len { letter(i) } else { '=' })
            }).collect()
        }).collect(),
        HEX => data.chunks(16).map(|line| {
            let halves: Vec<String> = line.chunks(8).map(|half| {
                half.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
            }).collect();
            halves.join("  ")
        }).collect(),
        HEX_RAW => vec![data.iter().map(|b| format!("{b:02x}")).collect()],
        _ => return None,
    };
    // Without ends of lines, numbers still need something between them.
    let between = if kind == HEX && end.is_empty() { " " } else { end };
    let body = lines.join(between) + end;
    Some(if kind == HEADER {
        format!("-----BEGIN CERTIFICATE-----{end}{body}-----END CERTIFICATE-----{end}")
    } else {
        body
    })
}
/// The size counts the 0 at the end only if the text was not written.
unsafe fn binary_to_string<T: Copy>(
    data: *const u8, len: u32, kind: u32, out: *mut T, size: *mut u32, unit: impl Fn(u8) -> T,
) -> Bool {
    const ERROR_MORE_DATA: u32 = 234;
    if data.is_null() || size.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let Some(text) = encode(std::slice::from_raw_parts(data, len as usize), kind) else {
        once(format!("suttung: CryptBinaryToString cannot make the kind {kind:#x}"));
        return fail(ERROR_INVALID_PARAMETER, 0);
    };
    let needed = text.len() as u32 + 1;
    let room = std::mem::replace(&mut *size, needed);
    if out.is_null() {
        return 1;
    }
    if room < needed {
        return fail(ERROR_MORE_DATA, 0);
    }
    for (i, byte) in text.bytes().chain([0]).enumerate() {
        *out.add(i) = unit(byte);
    }
    *size = needed - 1;
    1
}
unsafe extern "win64" fn CryptBinaryToStringA(data: *const u8, len: u32, kind: u32, out: *mut u8, size: *mut u32) -> Bool {
    binary_to_string(data, len, kind, out, size, |b| b)
}
unsafe extern "win64" fn CryptBinaryToStringW(data: *const u8, len: u32, kind: u32, out: *mut u16, size: *mut u32) -> Bool {
    binary_to_string(data, len, kind, out, size, u16::from)
}
/// Nobody can have these objects.
unsafe extern "win64" fn CertFreeCRLContext(_list: usize) -> Bool {
    1
}
unsafe extern "win64" fn CertFreeCTLContext(_list: usize) -> Bool {
    1
}
unsafe extern "win64" fn CertFreeCertificateChainEngine(_engine: Handle) {}
macro_rules! no_certificates {
    ($($name:ident)*) => {
        $(unsafe extern "win64" fn $name() -> usize {
            once(format!("suttung: {} is not supported", stringify!($name)));
            fail(ERROR_NOT_SUPPORTED, 0)
        })*
    };
}
// Whether a certificate is good is never answered without a real check, so there is an error.
// parameters: 0 CertCreateCertificateChainEngine PFXImportCertStore
no_certificates! {
    CertCreateCertificateChainEngine PFXImportCertStore
}
/// The answer for a name that is not there: an empty text.
unsafe extern "win64" fn CertGetNameStringA(
    _certificate: usize, _kind: u32, _flags: u32, _parameter: usize, out: *mut u8, room: u32,
) -> u32 {
    once("suttung: CertGetNameStringA is not supported".into());
    if !out.is_null() && room > 0 {
        *out = 0;
    }
    1
}
unsafe extern "win64" fn CertGetNameStringW(
    _certificate: usize, _kind: u32, _flags: u32, _parameter: usize, out: *mut u16, room: u32,
) -> u32 {
    once("suttung: CertGetNameStringW is not supported".into());
    if !out.is_null() && room > 0 {
        *out = 0;
    }
    1
}

// --- netapi32 and powrprof ---

api! { lookup_network: NetShareGetInfo NetApiBufferFree }
/// This computer shares no folders.
unsafe extern "win64" fn NetShareGetInfo(_server: usize, _name: usize, _level: u32, out: *mut usize) -> u32 {
    const NERR_NET_NAME_NOT_FOUND: u32 = 2310;
    if !out.is_null() {
        *out = 0;
    }
    NERR_NET_NAME_NOT_FOUND
}
unsafe extern "win64" fn NetApiBufferFree(buffer: *mut c_void) -> u32 {
    sys::free(buffer);
    0
}
api! { lookup_power: CallNtPowerInformation }
unsafe extern "win64" fn CallNtPowerInformation(_what: i32, _in: usize, _in_len: u32, _out: usize, _len: u32) -> u32 {
    const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;
    once("suttung: CallNtPowerInformation is not supported".into());
    STATUS_NOT_SUPPORTED
}

// --- advapi32 ---

api! {
    lookup_keys: CryptImportKey CryptDestroyKey CryptEncrypt CryptDecrypt CryptExportKey CryptSetHashParam CryptGetProvParam
    CryptSignHashW
}
macro_rules! no_keys {
    ($($name:ident($($p:ident)*))*) => {
        $(unsafe extern "win64" fn $name($($p: usize),*) -> Bool {
            const NTE_BAD_KEY: u32 = 0x8009_0003;
            once(format!("suttung: {} is not supported", stringify!($name)));
            fail(NTE_BAD_KEY, 0)
        })*
    };
}
// parameters: 1 CryptDestroyKey
// parameters: 4 CryptSetHashParam
// parameters: 5 CryptGetProvParam
// parameters: 6 CryptImportKey CryptDecrypt CryptExportKey CryptSignHashW
// parameters: 7 CryptEncrypt
no_keys! {
    CryptImportKey(_a _b _c _d _e _f) CryptDestroyKey(_a) CryptEncrypt(_a _b _c _d _e _f _g) CryptDecrypt(_a _b _c _d _e _f)
    CryptExportKey(_a _b _c _d _e _f) CryptSetHashParam(_a _b _c _d) CryptGetProvParam(_a _b _c _d _e)
    CryptSignHashW(_a _b _c _d _e _f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_become_bytes() {
        assert_eq!(decode("aGVs\nbG8=", false).unwrap(), b"hello");
        assert_eq!(decode("00 fF 10", true).unwrap(), [0, 255, 16]);
        assert!(decode("a*", false).is_none());
        let combine = |folder: &[u8], file: &[u8]| unsafe {
            let mut out = [0u8; MAX_PATH];
            PathCombineA(out.as_mut_ptr(), folder.as_ptr().cast(), file.as_ptr().cast());
            str_a(out.as_ptr().cast())
        };
        assert_eq!(combine(b"C:\\a\\b\\\0", b"..\\c.txt\0"), "C:\\a\\c.txt");
        assert_eq!(combine(b"C:\\a\0", b"\\x\0"), "C:\\x");
        assert_eq!(combine(b"C:\\a\0", b"D:\\\0"), "D:\\");
    }
}
