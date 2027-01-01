//! Functions that Chromium may call long after its start, when it measures its memory, looks at its modules or meets
//! a certain web page. A missing one would end the game then. Nearly all of them are about things that are not here,
//! such as serial ports, printers and debuggers, so they say so.
#![allow(non_snake_case)]
use super::ERROR_NOT_SUPPORTED;
use crate::kernel32::{fail, query_memory, system, Bool, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::modules::{api, Handle};
use gunnlod::once;

const ERROR_BAD_LENGTH: u32 = 24;
const ERROR_INVALID_SID: u32 = 1337;
const ERROR_NOT_LOGGED_ON: u32 = 1245;
const E_NOTIMPL: usize = 0x8000_4001;
const NONE: usize = usize::MAX;
/// Functions that return an error instead of storing it.
const NOT_SUPPORTED: usize = ERROR_NOT_SUPPORTED as usize;

/// Each one stores an error and returns a result.
macro_rules! refuse {
    ($($name:ident($($p:ident)*) = $error:expr, $result:expr;)*) => {
        $(unsafe extern "win64" fn $name($($p: usize),*) -> usize {
            once(format!("suttung: {} is not supported", stringify!($name)));
            fail($error, $result)
        })*
    };
}

api! {
    lookup_kernel: K32QueryWorkingSetEx K32GetPerformanceInfo K32EmptyWorkingSet RaiseFailFastException GetConsoleDisplayMode
    ClearCommError EscapeCommFunction GetCommModemStatus GetCommState PurgeComm SetCommMask SetCommState SetCommTimeouts
    WaitCommEvent ContinueDebugEvent DebugActiveProcess WaitForDebugEvent FindFirstVolumeW FindNextVolumeW FindVolumeClose
    GetVolumePathNamesForVolumeNameW GetNamedPipeHandleStateA GetNamedPipeHandleStateW TerminateJobObject
    FillConsoleOutputAttribute FillConsoleOutputCharacterW GetConsoleCursorInfo SetConsoleCursorInfo GetConsoleTitleW
    GetNumberOfConsoleInputEvents ReadConsoleInputW WriteConsoleInputW
}
api! { lookup_network: GetInterfaceInfo IpReleaseAddress IpRenewAddress ConvertInterfaceIndexToLuid ConvertInterfaceLuidToNameW }
api! { lookup_logon: CompleteAuthToken LsaConnectUntrusted LsaDeregisterLogonProcess LsaFreeReturnBuffer LsaLogonUser }
api! {
    lookup_catalogs: CryptCATAdminAcquireContext CryptCATAdminCalcHashFromFileHandle CryptCATAdminEnumCatalogFromHash
    CryptCATAdminReleaseCatalogContext CryptCATAdminReleaseContext CryptCATCatalogInfoFromContext
}
api! {
    lookup_printers: FindFirstPrinterChangeNotification FindNextPrinterChangeNotification FindClosePrinterChangeNotification
    GetJobW GetPrinterDriverW
}
api! { lookup_dhcp: DhcpCApiInitialize DhcpRequestParams }
api! { lookup_user: OpenInputDesktop CloseDesktop SetThreadDesktop PrivateExtractIconsW }
api! {
    lookup_security: GetTokenInformation SetTokenInformation GetAce GetKernelObjectSecurity SetKernelObjectSecurity GetSecurityInfo
    SetSecurityInfo SetEntriesInAclA SetEntriesInAclW LogonUserW ImpersonateAnonymousToken ImpersonateLoggedOnUser
    CreateProcessAsUserW RegisterEventSourceA ReportEventA LsaNtStatusToWinError
}
api! { lookup_power: PowerDeterminePlatformRoleEx PowerGetActiveScheme PowerReadACValue PowerReadDCValue }
api! { lookup_com: CoAllowSetForegroundWindow CoCreateFreeThreadedMarshaler }
api! { lookup_shell: SHCreateItemFromParsingName SHOpenWithDialog }

// parameters: 1 FindVolumeClose DebugActiveProcess
// parameters: 2 EscapeCommFunction GetCommModemStatus GetCommState PurgeComm SetCommMask SetCommState SetCommTimeouts
// parameters: 2 WaitForDebugEvent FindFirstVolumeW TerminateJobObject GetConsoleCursorInfo SetConsoleCursorInfo
// parameters: 2 GetConsoleTitleW GetNumberOfConsoleInputEvents
// parameters: 3 ClearCommError WaitCommEvent ContinueDebugEvent FindNextVolumeW
// parameters: 4 GetVolumePathNamesForVolumeNameW ReadConsoleInputW WriteConsoleInputW
// parameters: 5 FillConsoleOutputAttribute FillConsoleOutputCharacterW
// parameters: 7 GetNamedPipeHandleStateA GetNamedPipeHandleStateW
refuse! {
    // Nobody can have opened a serial port, started a debugger or made a job.
    ClearCommError(_a _b _c) = ERROR_INVALID_HANDLE, 0;
    EscapeCommFunction(_a _b) = ERROR_INVALID_HANDLE, 0;
    GetCommModemStatus(_a _b) = ERROR_INVALID_HANDLE, 0;
    GetCommState(_a _b) = ERROR_INVALID_HANDLE, 0;
    PurgeComm(_a _b) = ERROR_INVALID_HANDLE, 0;
    SetCommMask(_a _b) = ERROR_INVALID_HANDLE, 0;
    SetCommState(_a _b) = ERROR_INVALID_HANDLE, 0;
    SetCommTimeouts(_a _b) = ERROR_INVALID_HANDLE, 0;
    WaitCommEvent(_a _b _c) = ERROR_INVALID_HANDLE, 0;
    ContinueDebugEvent(_a _b _c) = ERROR_INVALID_PARAMETER, 0;
    DebugActiveProcess(_a) = ERROR_NOT_SUPPORTED, 0;
    WaitForDebugEvent(_a _b) = ERROR_INVALID_HANDLE, 0;
    TerminateJobObject(_a _b) = ERROR_NOT_SUPPORTED, 0;
    FindFirstVolumeW(_a _b) = ERROR_NOT_SUPPORTED, NONE;
    FindNextVolumeW(_a _b _c) = ERROR_INVALID_HANDLE, 0;
    FindVolumeClose(_a) = ERROR_INVALID_HANDLE, 0;
    GetVolumePathNamesForVolumeNameW(_a _b _c _d) = ERROR_NOT_SUPPORTED, 0;
    GetNamedPipeHandleStateA(_a _b _c _d _e _f _g) = ERROR_NOT_SUPPORTED, 0;
    GetNamedPipeHandleStateW(_a _b _c _d _e _f _g) = ERROR_NOT_SUPPORTED, 0;
    // The output is a stream without places.
    FillConsoleOutputAttribute(_a _b _c _d _e) = ERROR_INVALID_HANDLE, 0;
    FillConsoleOutputCharacterW(_a _b _c _d _e) = ERROR_INVALID_HANDLE, 0;
    GetConsoleCursorInfo(_a _b) = ERROR_INVALID_HANDLE, 0;
    SetConsoleCursorInfo(_a _b) = ERROR_INVALID_HANDLE, 0;
    GetConsoleTitleW(_a _b) = ERROR_NOT_SUPPORTED, 0;
    GetNumberOfConsoleInputEvents(_a _b) = ERROR_INVALID_HANDLE, 0;
    ReadConsoleInputW(_a _b _c _d) = ERROR_INVALID_HANDLE, 0;
    WriteConsoleInputW(_a _b _c _d) = ERROR_INVALID_HANDLE, 0;
}
// parameters: 1 IpReleaseAddress IpRenewAddress LsaConnectUntrusted LsaDeregisterLogonProcess LsaFreeReturnBuffer
// parameters: 2 GetInterfaceInfo ConvertInterfaceIndexToLuid CompleteAuthToken CryptCATAdminReleaseContext
// parameters: 3 ConvertInterfaceLuidToNameW CryptCATAdminAcquireContext CryptCATAdminReleaseCatalogContext
// parameters: 3 CryptCATCatalogInfoFromContext
// parameters: 4 CryptCATAdminCalcHashFromFileHandle
// parameters: 5 CryptCATAdminEnumCatalogFromHash
// parameters: 14 LsaLogonUser
refuse! {
    GetInterfaceInfo(_a _b) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    IpReleaseAddress(_a) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    IpRenewAddress(_a) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    ConvertInterfaceIndexToLuid(_a _b) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    ConvertInterfaceLuidToNameW(_a _b _c) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    // These have statuses of their own: an unsupported function, and a denied access.
    CompleteAuthToken(_a _b) = ERROR_NOT_SUPPORTED, 0x8009_0302;
    LsaConnectUntrusted(_a) = ERROR_NOT_SUPPORTED, 0xc000_0022;
    LsaDeregisterLogonProcess(_a) = ERROR_INVALID_HANDLE, 0xc000_0008;
    LsaFreeReturnBuffer(_a) = ERROR_INVALID_PARAMETER, 0xc000_000d;
    LsaLogonUser(_a _b _c _d _e _f _g _h _i _j _k _l _m _n) = ERROR_NOT_SUPPORTED, 0xc000_0022;
    // The lists of files that Microsoft has signed.
    CryptCATAdminAcquireContext(_a _b _c) = ERROR_NOT_SUPPORTED, 0;
    CryptCATAdminCalcHashFromFileHandle(_a _b _c _d) = ERROR_NOT_SUPPORTED, 0;
    CryptCATAdminEnumCatalogFromHash(_a _b _c _d _e) = ERROR_NOT_SUPPORTED, 0;
    CryptCATAdminReleaseCatalogContext(_a _b _c) = ERROR_INVALID_HANDLE, 0;
    CryptCATAdminReleaseContext(_a _b) = ERROR_INVALID_HANDLE, 0;
    CryptCATCatalogInfoFromContext(_a _b _c) = ERROR_INVALID_HANDLE, 0;
}
// parameters: 1 FindClosePrinterChangeNotification ImpersonateAnonymousToken ImpersonateLoggedOnUser
// parameters: 2 RegisterEventSourceA CoCreateFreeThreadedMarshaler CoAllowSetForegroundWindow SHOpenWithDialog
// parameters: 2 PowerGetActiveScheme
// parameters: 3 GetAce SetKernelObjectSecurity
// parameters: 4 FindFirstPrinterChangeNotification FindNextPrinterChangeNotification SetTokenInformation SetEntriesInAclA
// parameters: 4 SetEntriesInAclW SHCreateItemFromParsingName
// parameters: 5 GetTokenInformation GetKernelObjectSecurity
// parameters: 6 GetJobW GetPrinterDriverW LogonUserW
// parameters: 7 SetSecurityInfo PowerReadACValue PowerReadDCValue
// parameters: 8 GetSecurityInfo PrivateExtractIconsW
// parameters: 9 ReportEventA DhcpRequestParams
// parameters: 11 CreateProcessAsUserW
refuse! {
    FindFirstPrinterChangeNotification(_a _b _c _d) = ERROR_INVALID_HANDLE, NONE;
    FindNextPrinterChangeNotification(_a _b _c _d) = ERROR_INVALID_HANDLE, 0;
    FindClosePrinterChangeNotification(_a) = ERROR_INVALID_HANDLE, 0;
    GetJobW(_a _b _c _d _e _f) = ERROR_INVALID_HANDLE, 0;
    GetPrinterDriverW(_a _b _c _d _e _f) = ERROR_INVALID_HANDLE, 0;
    // No server has told the address of this computer. Chromium asks it for the address of a proxy.
    DhcpRequestParams(_a _b _c _d _e _f _g _h _i) = 2, 2;
    PrivateExtractIconsW(_a _b _c _d _e _f _g _h) = ERROR_NOT_SUPPORTED, 0;
    // Nobody gets a token, see OpenProcessToken.
    GetTokenInformation(_a _b _c _d _e) = ERROR_INVALID_HANDLE, 0;
    SetTokenInformation(_a _b _c _d) = ERROR_INVALID_HANDLE, 0;
    ImpersonateAnonymousToken(_a) = ERROR_NOT_SUPPORTED, 0;
    ImpersonateLoggedOnUser(_a) = ERROR_INVALID_HANDLE, 0;
    LogonUserW(_a _b _c _d _e _f) = ERROR_NOT_LOGGED_ON, 0;
    CreateProcessAsUserW(_a _b _c _d _e _f _g _h _i _j _k) = ERROR_INVALID_HANDLE, 0;
    GetAce(_a _b _c) = ERROR_INVALID_SID, 0;
    GetKernelObjectSecurity(_a _b _c _d _e) = ERROR_NOT_SUPPORTED, 0;
    SetKernelObjectSecurity(_a _b _c) = ERROR_NOT_SUPPORTED, 0;
    GetSecurityInfo(_a _b _c _d _e _f _g _h) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    SetSecurityInfo(_a _b _c _d _e _f _g) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    SetEntriesInAclA(_a _b _c _d) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    SetEntriesInAclW(_a _b _c _d) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    RegisterEventSourceA(_a _b) = ERROR_NOT_SUPPORTED, 0;
    ReportEventA(_a _b _c _d _e _f _g _h _i) = ERROR_INVALID_HANDLE, 0;
    PowerGetActiveScheme(_a _b) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    PowerReadACValue(_a _b _c _d _e _f _g) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    PowerReadDCValue(_a _b _c _d _e _f _g) = ERROR_NOT_SUPPORTED, NOT_SUPPORTED;
    CoAllowSetForegroundWindow(_a _b) = ERROR_NOT_SUPPORTED, E_NOTIMPL;
    CoCreateFreeThreadedMarshaler(_a _b) = ERROR_NOT_SUPPORTED, E_NOTIMPL;
    SHCreateItemFromParsingName(_a _b _c _d) = ERROR_NOT_SUPPORTED, E_NOTIMPL;
    SHOpenWithDialog(_a _b) = ERROR_NOT_SUPPORTED, E_NOTIMPL;
}

// --- Those with a real answer ---

/// Tells for each address whether its page is in memory, and how it is protected.
unsafe extern "win64" fn K32QueryWorkingSetEx(_process: Handle, list: usize, size: u32) -> Bool {
    extern "C" {
        fn mincore(at: *const std::ffi::c_void, len: usize, out: *mut u8) -> i32;
    }
    const VALID: usize = 1;
    const SHARED: usize = 1 << 15;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_PRIVATE: u32 = 0x2_0000;
    const PAGE: usize = 0x1000;
    let entry = 2 * size_of::<usize>() as u32;
    if list == 0 || size % entry != 0 {
        return fail(ERROR_BAD_LENGTH, 0);
    }
    if narrow::is_on() {
        return fail(ERROR_NOT_SUPPORTED, 0);
    }
    let list = list as *mut [usize; 2];
    for i in 0..(size / entry) as usize {
        let [address, flags] = &mut *list.add(i);
        *flags = 0;
        let Some(memory) = query_memory(*address).filter(|m| m.state == MEM_COMMIT) else { continue };
        let mut is_there = 0u8;
        if mincore((*address & !(PAGE - 1)) as *const _, 1, &mut is_there) != 0 || is_there & 1 == 0 {
            continue;
        }
        let shared = if memory.kind == MEM_PRIVATE { 0 } else { SHARED | 1 << 1 };
        *flags = VALID | (memory.protect as usize & 0x7ff) << 4 | shared;
    }
    1
}
/// PERFORMANCE_INFORMATION, counted in pages.
unsafe extern "win64" fn K32GetPerformanceInfo(out: usize, size: u32) -> Bool {
    const LEN: u32 = 104;
    const PAGE: u64 = 0x1000;
    if narrow::is_on() {
        return fail(ERROR_NOT_SUPPORTED, 0);
    }
    if out == 0 || size < LEN {
        return fail(ERROR_BAD_LENGTH, 0);
    }
    let out = out as *mut [usize; 13];
    let (all, free) = (system::physical_memory() / PAGE, system::free_memory() / PAGE);
    let used = all - free;
    *out = [0; 13];
    // The sizes: committed now, at most and ever, physical and free memory, and three of the kernel that are not known.
    let pages = [used, all, used, all, free, 0, 0, 0, 0, PAGE];
    for (to, value) in (&mut (*out))[1..].iter_mut().zip(pages) {
        *to = value as usize;
    }
    (*out)[0] = LEN as usize;
    // Handles and processes share a word. Only this program is known.
    (*out)[11] = 1 << 32;
    (*out)[12] = 1;
    1
}
/// Only a wish to give memory back.
unsafe extern "win64" fn K32EmptyWorkingSet(_process: Handle) -> Bool {
    1
}
/// The program ends at once, without its handlers.
unsafe extern "win64" fn RaiseFailFastException(record: *const u32, _context: usize, _flags: u32) -> ! {
    const FAIL_FAST: u32 = 0xc000_0602;
    let code = if record.is_null() { FAIL_FAST } else { *record };
    eprintln!("suttung: the program ends itself with {code:#x}");
    crate::thread::exit_process(code)
}
unsafe extern "win64" fn GetConsoleDisplayMode(out: *mut u32) -> Bool {
    *out = 0; // in a window
    1
}
unsafe extern "win64" fn DhcpCApiInitialize(version: *mut u32) -> u32 {
    *version = 2;
    0
}
/// There is only one desktop, and it always gets the input.
unsafe extern "win64" fn OpenInputDesktop(_flags: u32, _inherit: Bool, _access: u32) -> Handle {
    crate::user32::STATION
}
unsafe extern "win64" fn CloseDesktop(_desktop: Handle) -> Bool {
    1
}
unsafe extern "win64" fn SetThreadDesktop(_desktop: Handle) -> Bool {
    1
}
unsafe extern "win64" fn LsaNtStatusToWinError(status: u32) -> u32 {
    crate::kernel32::native::RtlNtStatusToDosError(status)
}
/// A Mac is a desktop computer, as far as programs need to know.
unsafe extern "win64" fn PowerDeterminePlatformRoleEx(_version: u32) -> u32 {
    const DESKTOP: u32 = 1;
    DESKTOP
}
