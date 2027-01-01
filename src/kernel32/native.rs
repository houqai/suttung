//! Functions of ntdll, those that name a process (only this one is visible), lists of processes,
//! threads and modules, atoms, and what volumes are called.
use super::native_files::last_status;
use super::process::{all_processors, GetThreadContext, SetThreadContext};
use super::parent;
use super::system::{copy_or_size, wide};
use super::{fail, str_a, str_w, Bool, VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery};
use super::{ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, INVALID_HANDLE};
use crate::exceptions::context::Context;
use crate::loader::{self, Symbol};
use crate::modules::{api, Handle};
use crate::sync::{self, Kind};
use crate::user32::system::message_box;
use crate::{sys, thread};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

api! {
    FlushInstructionCache VirtualProtectEx VirtualAllocEx VirtualFreeEx VirtualQueryEx WriteProcessMemory
    CreateRemoteThread CheckRemoteDebuggerPresent GetProcessIdOfThread GetCurrentPackageId GetCurrentPackageFullName
    NtProtectVirtualMemory NtQuerySystemInformation NtQueryInformationProcess NtOpenSection NtClose
    NtGetContextThread NtSetContextThread NtSuspendThread NtResumeThread
    NtRaiseHardError NtSetInformationProcess LdrGetProcedureAddress NtSetInformationThread NtQueryInformationThread NtQueryObject NtQuerySection
    RtlInitializeBitMap RtlSetBits RtlClearBits RtlFindClearBitsAndSet DbgPrintEx DbgPrompt
    RtlInitUnicodeString RtlInitString RtlInitAnsiString RtlAnsiStringToUnicodeString RtlFreeUnicodeString RtlDosPathNameToNtPathName_U
    RtlFormatCurrentUserKeyPath RtlNtStatusToDosError
    CreateToolhelp32Snapshot Process32First Process32FirstW Process32Next Process32NextW Thread32First Thread32Next
    Module32First Module32FirstW Module32Next Module32NextW
    GlobalAddAtomA GlobalAddAtomW GlobalFindAtomA GlobalFindAtomW GlobalDeleteAtom
    GlobalGetAtomNameA GlobalGetAtomNameW AddAtomA AddAtomW FindAtomA FindAtomW DeleteAtom GetAtomNameA GetAtomNameW
    GetVolumeInformationA GetVolumeInformationW GetLogicalDriveStringsA GetLogicalDriveStringsW QueryDosDeviceA QueryDosDeviceW
    GetVolumePathNameA GetVolumePathNameW GetVolumeNameForVolumeMountPointA GetVolumeNameForVolumeMountPointW
    GetTempFileNameA GetTempFileNameW
}

/// The identifier of the account that everything runs under.
pub const USER: &str = "S-1-5-21-1000000000-1000000000-1000000000-1000";
const ERROR_NO_MORE_FILES: u32 = 18;

pub const STATUS_SUCCESS: u32 = 0;
pub const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xc000_0004;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
pub const STATUS_INVALID_INFO_CLASS: u32 = 0xc000_0003;
const STATUS_OBJECT_NAME_NOT_FOUND: u32 = 0xc000_0034;
const STATUS_PROCEDURE_NOT_FOUND: u32 = 0xc000_007a;

// --- This process, by a handle ---

pub fn is_own(process: Handle) -> bool {
    super::process::is_own(process) || fail(ERROR_INVALID_HANDLE, false)
}
/// The processors keep their instructions up to date themselves.
unsafe extern "win64" fn FlushInstructionCache(_process: Handle, _at: usize, _len: usize) -> Bool {
    1
}
unsafe extern "win64" fn VirtualProtectEx(process: Handle, at: usize, len: usize, protect: u32, old: *mut u32) -> Bool {
    if is_own(process) { VirtualProtect(at, len, protect, old) } else { 0 }
}
unsafe extern "win64" fn VirtualAllocEx(process: Handle, at: usize, len: usize, kind: u32, protect: u32) -> usize {
    if is_own(process) { VirtualAlloc(at, len, kind, protect) } else { 0 }
}
unsafe extern "win64" fn VirtualFreeEx(process: Handle, at: usize, len: usize, kind: u32) -> Bool {
    if is_own(process) { VirtualFree(at, len, kind) } else { 0 }
}
unsafe extern "win64" fn VirtualQueryEx(
    process: Handle, at: usize, out: *mut super::MemoryBasicInformation, len: usize,
) -> usize {
    if is_own(process) { VirtualQuery(at, out, len) } else { 0 }
}
/// Pages that cannot be written are made writable for a moment, as on Windows.
pub unsafe extern "win64" fn WriteProcessMemory(process: Handle, at: usize, data: *const u8, len: usize, done: *mut usize) -> Bool {
    if !is_own(process) {
        return 0;
    }
    const PAGE: usize = 0x1000;
    const ERROR_NOACCESS: u32 = 998;
    let (start, end) = (at & !(PAGE - 1), at.saturating_add(len));
    let mut changed = Vec::new();
    for page in (start..end).step_by(PAGE) {
        let Some(region) = sys::region(page).filter(|r| r.start <= page) else { return fail(ERROR_NOACCESS, 0) };
        if region.prot & sys::PROT_WRITE == 0 {
            changed.push((page, region.prot));
        }
    }
    let set = |page: usize, prot| sys::mprotect(page as *mut c_void, PAGE, prot);
    for (page, _) in &changed {
        if set(*page, sys::PROT_READ | sys::PROT_WRITE) != 0 {
            return fail(ERROR_NOACCESS, 0);
        }
    }
    std::ptr::copy_nonoverlapping(data, at as *mut u8, len);
    for (page, prot) in changed {
        set(page, prot);
    }
    if !done.is_null() {
        *done = len;
    }
    1
}
unsafe extern "win64" fn CreateRemoteThread(
    process: Handle, security: usize, stack: usize, start: Option<thread::Start>, argument: usize, flags: u32, id: *mut u32,
) -> Handle {
    if is_own(process) { thread::CreateThread(security, stack, start, argument, flags, id) } else { 0 }
}
unsafe extern "win64" fn CheckRemoteDebuggerPresent(process: Handle, out: *mut Bool) -> Bool {
    if !is_own(process) {
        return 0;
    }
    *out = 0;
    1
}
unsafe extern "win64" fn GetProcessIdOfThread(_thread: Handle) -> u32 {
    std::process::id()
}
// Packages are for programs from the Microsoft store.
const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;
unsafe extern "win64" fn GetCurrentPackageId(_len: usize, _out: usize) -> u32 {
    APPMODEL_ERROR_NO_PACKAGE
}
unsafe extern "win64" fn GetCurrentPackageFullName(_len: usize, _out: usize) -> u32 {
    APPMODEL_ERROR_NO_PACKAGE
}

// --- ntdll. Its functions return a status instead of setting the last error. ---

unsafe extern "win64" fn NtProtectVirtualMemory(
    process: Handle, at: *mut usize, len: *mut usize, protect: u32, old: *mut u32,
) -> u32 {
    const STATUS_ACCESS_VIOLATION: u32 = 0xc000_0005;
    if VirtualProtectEx(process, *at, *len, protect, old) == 0 {
        return STATUS_ACCESS_VIOLATION;
    }
    let end = (*at + *len + 0xfff) & !0xfff;
    *at &= !0xfff;
    *len = end - *at;
    STATUS_SUCCESS
}
/// Copies an answer whose length must fit exactly.
unsafe fn answer(data: &[u8], out: *mut u8, room: u32, needed: *mut u32) -> u32 {
    if !needed.is_null() {
        *needed = data.len() as u32;
    }
    if (room as usize) < data.len() {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    STATUS_SUCCESS
}
/// SYSTEM_PROCESS_INFORMATION for each visible process, as it will be at `at`, with its threads and its name.
fn process_list(at: u64) -> Vec<u8> {
    const PROCESS_SIZE: usize = 0x100;
    const THREAD_SIZE: usize = 0x50;
    const NORMAL_PRIORITY: u32 = 8;
    const WAITING: u32 = 5;
    let mut all = Vec::new();
    let mut last = 0;
    for process in parent::processes() {
        let is_own = process.id == std::process::id();
        // The threads of others are not known, and thread 0 does not exist.
        let threads = if is_own { thread::all_ids() } else { Vec::new() };
        let name = wide(&process.name);
        let name_at = PROCESS_SIZE + threads.len() * THREAD_SIZE;
        let mut data = vec![0; name_at];
        let mut put = |at: usize, value: u32| data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        put(0x04, threads.len() as u32);
        let name_len = name.len() as u32 * 2;
        put(0x38, name_len | (name_len + 2) << 16);
        let text = at + (all.len() + name_at) as u64;
        put(0x40, text as u32);
        put(0x44, (text >> 32) as u32);
        put(0x48, NORMAL_PRIORITY);
        put(0x50, process.id);
        put(0x58, process.parent);
        put(0x64, 1); // the session of the user, as programs of the system have 0
        for (i, thread) in threads.iter().enumerate() {
            let start = PROCESS_SIZE + i * THREAD_SIZE;
            put(start + 0x28, process.id);
            put(start + 0x30, *thread);
            put(start + 0x38, NORMAL_PRIORITY);
            put(start + 0x3c, NORMAL_PRIORITY);
            put(start + 0x44, WAITING);
        }
        data.extend(name.iter().chain(&[0]).flat_map(|unit| unit.to_le_bytes()));
        data.resize(data.len().next_multiple_of(8), 0);
        // Each entry starts with the distance to the next one, which is 0 at the end.
        if !all.is_empty() {
            let distance = (all.len() - last) as u32;
            all[last..last + 4].copy_from_slice(&distance.to_le_bytes());
        }
        last = all.len();
        all.extend(data);
    }
    all
}
unsafe extern "win64" fn NtQuerySystemInformation(class: u32, out: *mut u8, room: u32, needed: *mut u32) -> u32 {
    const BASIC: u32 = 0;
    const TIME_OF_DAY: u32 = 3;
    const PROCESSES: u32 = 5;
    const KERNEL_DEBUGGER: u32 = 35;
    match class {
        BASIC => {
            let pages = (super::system::physical_memory() / 0x1000) as u32;
            // The length of a tick, the size of a page, the first and the last page, and the granularity.
            let numbers = [0, 156_250, 0x1000, pages, 1, pages, 0x1_0000, 0];
            let addresses = [0x1_0000, 0x7fff_fffe_ffff, all_processors() as u64];
            let mut data = numbers.map(u32::to_le_bytes).concat();
            data.extend(addresses.map(u64::to_le_bytes).concat());
            data.extend(u64::from(super::process::processors()).to_le_bytes());
            answer(&data, out, room, needed)
        }
        TIME_OF_DAY => {
            // When the computer was started, the time now, the distance to UTC, the number of the time zone, and two
            // corrections of the first one.
            let mut now = 0u64;
            super::GetSystemTimeAsFileTime(&mut now);
            let running = super::GetTickCount64() * 10_000;
            let data = [now - running, now, 0, 0, 0, 0];
            answer(&data.map(u64::to_le_bytes).concat(), out, room, needed)
        }
        PROCESSES => answer(&process_list(out as u64), out, room, needed),
        KERNEL_DEBUGGER => answer(&[0, 1], out, room, needed), // not enabled, and not present
        _ => {
            gunnlod::once(format!("NtQuerySystemInformation: class {class} is missing"));
            STATUS_INVALID_INFO_CLASS
        }
    }
}
/// Shows a message, either a text of the program or what the status means.
unsafe extern "win64" fn NtRaiseHardError(
    status: u32, count: u32, _texts: u32, values: *const usize, _options: u32, response: *mut u32,
) -> u32 {
    const SERVICE_NOTIFICATION: u32 = 0x4000_0018;
    const OVERRIDE: u32 = 0x1000_0000;
    let shown = if status & !OVERRIDE == SERVICE_NOTIFICATION && count >= 3 {
        let text = |i: usize| {
            let text = *values.add(i) as *const NativeText<u16>;
            if text.is_null() {
                return String::new();
            }
            let units = std::slice::from_raw_parts((*text).text, (*text).len as usize / 2);
            String::from_utf16_lossy(units).trim_end_matches('\0').to_owned()
        };
        message_box(text(0), text(1), *values.add(2) as u32)
    } else {
        message_box(format!("The program reports the error {status:#x}."), "Error".into(), 0x10)
    };
    if !response.is_null() {
        // From the numbers of the buttons of a message box.
        *response = match shown {
            1 => 6,
            2 => 3,
            3 => 2,
            4 => 7,
            5 => 4,
            6 => 8,
            7 => 5,
            10 => 9,
            11 => 10,
            _ => 1,
        };
    }
    STATUS_SUCCESS
}
unsafe extern "win64" fn NtQueryInformationProcess(
    process: Handle, class: u32, out: *mut u8, room: u32, needed: *mut u32,
) -> u32 {
    const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
    const STATUS_PORT_NOT_SET: u32 = 0xc000_0353;
    const BASIC: u32 = 0;
    const DEBUG_PORT: u32 = 7;
    const DEBUG_OBJECT: u32 = 30;
    const DEBUG_FLAGS: u32 = 31;
    if !is_own(process) {
        return STATUS_INVALID_HANDLE;
    }
    match class {
        BASIC => {
            // The exit status, the PEB, the processors, the priority, and the ids of this process and its parent.
            let id = u64::from(std::process::id());
            let peb = thread::peb() as u64;
            let data: [u64; 6] = [0x103, peb, all_processors() as u64, 8, id, u64::from(std::os::unix::process::parent_id())];
            answer(&data.map(u64::to_le_bytes).concat(), out, room, needed)
        }
        // No debugger.
        DEBUG_PORT => answer(&[0; 8], out, room, needed),
        DEBUG_OBJECT => STATUS_PORT_NOT_SET,
        DEBUG_FLAGS => answer(&[1, 0, 0, 0], out, room, needed),
        _ => {
            gunnlod::once(format!("NtQueryInformationProcess: class {class} is missing"));
            STATUS_INVALID_INFO_CLASS
        }
    }
}
unsafe extern "win64" fn NtSetInformationProcess(process: Handle, class: u32, data: *const usize, len: u32) -> u32 {
    const HARD_ERROR_MODE: u32 = 12;
    const AFFINITY_MASK: u32 = 21;
    const PRIORITY_BOOST: u32 = 22;
    const INSTRUMENTATION_CALLBACK: u32 = 40;
    if !is_own(process) {
        return 0xc000_0008; // STATUS_INVALID_HANDLE
    }
    match class {
        AFFINITY_MASK => check_affinity(data),
        HARD_ERROR_MODE | PRIORITY_BOOST => STATUS_SUCCESS,
        // Code to run after each system call. There never is any, so taking it away changes nothing.
        INSTRUMENTATION_CALLBACK if len == 8 && data.read_unaligned() == 0 => STATUS_SUCCESS,
        INSTRUMENTATION_CALLBACK if len == 16 && data.add(1).read_unaligned() == 0 => STATUS_SUCCESS,
        _ => {
            gunnlod::once(format!("NtSetInformationProcess: class {class} is missing"));
            STATUS_INVALID_INFO_CLASS
        }
    }
}
unsafe extern "win64" fn NtGetContextThread(handle: Handle, out: *mut Context) -> u32 {
    if GetThreadContext(handle, out) != 0 { STATUS_SUCCESS } else { last_status() }
}
unsafe extern "win64" fn NtSetContextThread(handle: Handle, from: *const Context) -> u32 {
    if SetThreadContext(handle, from) != 0 { STATUS_SUCCESS } else { last_status() }
}
unsafe extern "win64" fn NtSuspendThread(handle: Handle, before: *mut u32) -> u32 {
    count_before(thread::SuspendThread(handle), before)
}
unsafe extern "win64" fn NtResumeThread(handle: Handle, before: *mut u32) -> u32 {
    count_before(thread::ResumeThread(handle), before)
}
unsafe fn count_before(count: u32, out: *mut u32) -> u32 {
    if count == u32::MAX {
        return last_status();
    }
    if !out.is_null() {
        *out = count;
    }
    STATUS_SUCCESS
}
/// Accepted when the mask names processors that exist. Threads run where macOS puts them.
unsafe fn check_affinity(mask: *const usize) -> u32 {
    let mask = mask.read_unaligned();
    if mask != 0 && mask & !all_processors() == 0 { STATUS_SUCCESS } else { STATUS_INVALID_PARAMETER }
}
unsafe extern "win64" fn NtSetInformationThread(handle: Handle, class: u32, data: *const usize, len: u32) -> u32 {
    const AFFINITY_MASK: u32 = 4;
    if class == AFFINITY_MASK {
        return check_affinity(data);
    }
    const HIDE_FROM_DEBUGGER: u32 = 17; // there never is one
    if class == HIDE_FROM_DEBUGGER {
        if len != 0 {
            return STATUS_INFO_LENGTH_MISMATCH;
        }
        return match thread::GetThreadId(handle) {
            0 => 0xc000_0008, // STATUS_INVALID_HANDLE
            id => {
                thread::hide(id);
                STATUS_SUCCESS
            }
        };
    }
    gunnlod::once(format!("NtSetInformationThread: class {class} is missing"));
    STATUS_INVALID_INFO_CLASS
}
unsafe extern "win64" fn NtQueryInformationThread(
    handle: Handle, class: u32, out: *mut u8, room: u32, needed: *mut u32,
) -> u32 {
    const BASIC: u32 = 0;
    const START_ADDRESS: u32 = 9;
    const IS_LAST: u32 = 12;
    const HIDE_FROM_DEBUGGER: u32 = 17;
    let mut exit_code = 0;
    if thread::GetExitCodeThread(handle, &mut exit_code) == 0 {
        return 0xc000_0008; // STATUS_INVALID_HANDLE
    }
    let id = thread::GetThreadId(handle);
    match class {
        BASIC => {
            // The exit status, the TEB, the ids of process and thread, the processors, and two priorities.
            let teb = thread::teb_of(id).unwrap_or(0) as u64;
            let data = [exit_code.into(), teb, std::process::id().into(), id.into(), all_processors() as u64, 8 << 32 | 8];
            answer(&data.map(u64::to_le_bytes).concat(), out, room, needed)
        }
        START_ADDRESS => answer(&thread::start_of(id).unwrap_or(0).to_le_bytes(), out, room, needed),
        IS_LAST => answer(&u32::from(thread::all_ids().len() == 1).to_le_bytes(), out, room, needed),
        HIDE_FROM_DEBUGGER => answer(&[thread::is_hidden(id) as u8], out, room, needed),
        _ => {
            gunnlod::once(format!("NtQueryInformationThread: class {class} is missing"));
            STATUS_INVALID_INFO_CLASS
        }
    }
}
/// What Windows calls the kind of an object.
fn type_of(handle: Handle) -> Option<&'static str> {
    if let Some(kind) = sync::objects().get(handle).as_ref().map(|o| o.kind()) {
        return Some(match &*kind {
            Kind::Event { .. } | Kind::Memory { .. } => "Event",
            Kind::Mutex { .. } => "Mutant",
            Kind::Semaphore { .. } => "Semaphore",
            Kind::Thread { .. } => "Thread",
            Kind::Child { .. } => "Process",
            Kind::Timer { .. } => "Timer",
            Kind::Other(thing) if thing.is::<super::pipes::Pipe>() => "File",
            Kind::Other(thing) if thing.is::<super::files::Section>() => "Section",
            Kind::Other(_) => "Object",
        });
    }
    if super::system::metadata(handle).is_some() { Some("File") } else { None }
}
unsafe extern "win64" fn NtQueryObject(handle: Handle, class: u32, out: *mut u8, room: u32, needed: *mut u32) -> u32 {
    const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
    const BASIC: u32 = 0;
    const TYPE: u32 = 2;
    let is_process = handle == sync::CURRENT_PROCESS;
    let Some(name) = (if is_process { Some("Process") } else { type_of(handle) }) else { return STATUS_INVALID_HANDLE };
    match class {
        BASIC => {
            // No attributes, all rights, one handle and one pointer.
            let mut data = [0u8; 56];
            for (at, value) in [(4, 0x1f_ffff_u32), (8, 1), (12, 1)] {
                data[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            answer(&data, out, room, needed)
        }
        TYPE if !narrow::is_on() => {
            // OBJECT_TYPE_INFORMATION starts with a UNICODE_STRING. Its text follows the structure.
            const SIZE: usize = 0x68;
            let text: Vec<u8> = name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            let mut data = vec![0u8; SIZE];
            data[..2].copy_from_slice(&(text.len() as u16 - 2).to_le_bytes());
            data[2..4].copy_from_slice(&(text.len() as u16).to_le_bytes());
            data[8..16].copy_from_slice(&(out as u64 + SIZE as u64).to_le_bytes());
            data.extend(text);
            answer(&data, out, room, needed)
        }
        _ => {
            gunnlod::once(format!("NtQueryObject: class {class} is missing"));
            STATUS_INVALID_INFO_CLASS
        }
    }
}
/// SECTION_BASIC_INFORMATION: no address, committed memory, and its size.
unsafe extern "win64" fn NtQuerySection(handle: Handle, class: u32, out: *mut u8, room: usize, needed: *mut usize) -> u32 {
    const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
    const BASIC: u32 = 0;
    const SEC_COMMIT: usize = 0x800_0000;
    let Some(section) = sync::other::<super::files::Section>(handle) else { return STATUS_INVALID_HANDLE };
    if class != BASIC || narrow::is_on() {
        gunnlod::once(format!("NtQuerySection: class {class} is missing"));
        return STATUS_INVALID_INFO_CLASS;
    }
    let data = [0, SEC_COMMIT, section.size().next_multiple_of(0x1000)].map(usize::to_le_bytes).concat();
    if room < data.len() {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    if !needed.is_null() {
        *needed = data.len();
    }
    STATUS_SUCCESS
}
unsafe extern "win64" fn NtOpenSection(_out: usize, _access: u32, _name: usize) -> u32 {
    STATUS_OBJECT_NAME_NOT_FOUND
}
unsafe extern "win64" fn NtClose(handle: Handle) -> u32 {
    const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
    if super::CloseHandle(handle) != 0 { STATUS_SUCCESS } else { STATUS_INVALID_HANDLE }
}
pub unsafe extern "win64" fn RtlNtStatusToDosError(status: u32) -> u32 {
    const ERROR_MR_MID_NOT_FOUND: u32 = 317;
    match status {
        STATUS_SUCCESS => 0,
        0xc000_0005 => 998,
        0xc000_0008 => ERROR_INVALID_HANDLE,
        STATUS_INFO_LENGTH_MISMATCH => 24,
        STATUS_INVALID_PARAMETER | STATUS_INVALID_INFO_CLASS => ERROR_INVALID_PARAMETER,
        0xc000_0022 => super::ERROR_ACCESS_DENIED,
        STATUS_OBJECT_NAME_NOT_FOUND => ERROR_FILE_NOT_FOUND,
        STATUS_PROCEDURE_NOT_FOUND => 127,
        0xc000_000f => ERROR_FILE_NOT_FOUND,
        0xc000_003a => 3,  // path not found
        0x8000_0005 => 234, // more data
        0x8000_0006 => 18, // no more files
        0xc000_0035 => 183, // already exists
        0xc000_0101 => 145, // the folder is not empty
        0xc000_0103 => 267, // not a folder
        0xc000_0120 => 995, // cancelled
        // Made from an error number.
        0xc007_0000..=0xc007_ffff => status & 0xffff,
        _ => ERROR_MR_MID_NOT_FOUND,
    }
}

/// UNICODE_STRING or ANSI_STRING: both lengths are in bytes.
#[repr(C)]
pub struct NativeText<T> {
    pub len: u16,
    pub room: u16,
    pub text: *const T,
}
narrow::shape!(NativeText<T> { len: u16, room: u16, text: *const T });
unsafe fn describe<T: Copy + Default + PartialEq>(out: *mut NativeText<T>, text: *const T) {
    let count = if text.is_null() { 0 } else { (0..).take_while(|&i| *text.add(i) != T::default()).count() };
    let unit = size_of::<T>();
    let bytes = (count * unit).min(0xffff - unit);
    *out = NativeText { len: bytes as u16, room: if text.is_null() { 0 } else { (bytes + unit) as u16 }, text };
}
/// RTL_BITMAP: many bits, whose memory belongs to the program.
#[repr(C)]
struct BitMap {
    size: u32,
    bits: *mut u32,
}
narrow::shape!(BitMap { size: u32, bits: *mut u32 });
impl BitMap {
    unsafe fn get(&self, i: u32) -> bool {
        *self.bits.add(i as usize / 32) >> (i % 32) & 1 != 0
    }
    unsafe fn set(&self, start: u32, count: u32, value: bool) {
        for i in start..start.saturating_add(count).min(self.size) {
            let word = self.bits.add(i as usize / 32);
            *word = *word & !(1 << (i % 32)) | (value as u32) << (i % 32);
        }
    }
    /// The first place from `from` on where so many bits are 0.
    unsafe fn find_clear(&self, count: u32, from: u32) -> Option<u32> {
        let mut free = 0;
        for i in from..self.size {
            free = if self.get(i) { 0 } else { free + 1 };
            if free >= count {
                return Some(i + 1 - count);
            }
        }
        None
    }
}
unsafe extern "win64" fn RtlInitializeBitMap(out: *mut BitMap, bits: *mut u32, size: u32) {
    out.write(BitMap { size, bits });
}
unsafe extern "win64" fn RtlSetBits(map: *const BitMap, start: u32, count: u32) {
    (*map).set(start, count, true);
}
unsafe extern "win64" fn RtlClearBits(map: *const BitMap, start: u32, count: u32) {
    (*map).set(start, count, false);
}
/// The search starts at the hint and then once more at the beginning.
unsafe extern "win64" fn RtlFindClearBitsAndSet(map: *const BitMap, count: u32, hint: u32) -> u32 {
    const NOT_FOUND: u32 = u32::MAX;
    if count == 0 {
        return NOT_FOUND;
    }
    let map = &*map;
    let hint = if hint < map.size { hint } else { 0 };
    let Some(found) = map.find_clear(count, hint).or_else(|| map.find_clear(count, 0)) else { return NOT_FOUND };
    map.set(found, count, true);
    found
}
/// Only debuggers show these messages.
unsafe extern "win64" fn DbgPrintEx(_component: u32, _level: u32, _format: usize) -> u32 {
    STATUS_SUCCESS
}
unsafe extern "win64" fn DbgPrompt(_prompt: usize, _answer: usize, _room: u32) -> u32 {
    0
}
unsafe extern "win64" fn RtlInitUnicodeString(out: *mut NativeText<u16>, text: *const u16) {
    describe(out, text);
}
unsafe extern "win64" fn RtlInitString(out: *mut NativeText<u8>, text: *const u8) {
    describe(out, text);
}
unsafe extern "win64" fn RtlInitAnsiString(out: *mut NativeText<u8>, text: *const u8) {
    describe(out, text);
}
/// For a text that `RtlFreeUnicodeString` can free.
unsafe fn allocate(out: *mut NativeText<u16>, text: &str) {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let copy = sys::malloc(units.len() * 2) as *mut u16;
    std::ptr::copy_nonoverlapping(units.as_ptr(), copy, units.len());
    describe(out, copy);
}
unsafe extern "win64" fn RtlFreeUnicodeString(text: *mut NativeText<u16>) {
    sys::free((*text).text as *mut c_void);
    *text = NativeText { len: 0, room: 0, text: std::ptr::null() };
}
unsafe extern "win64" fn RtlAnsiStringToUnicodeString(out: *mut NativeText<u16>, from: *const NativeText<u8>, allocates: u8) -> u32 {
    const STATUS_BUFFER_OVERFLOW: u32 = 0x8000_0005;
    const STATUS_INVALID_PARAMETER_2: u32 = 0xc000_00f0;
    let from = &*from;
    let bytes = if from.len == 0 { &[] } else { std::slice::from_raw_parts(from.text, from.len.into()) };
    let text = String::from_utf8_lossy(bytes);
    let units: Vec<u16> = text.encode_utf16().collect();
    let Ok(room) = u16::try_from(units.len() * 2 + 2) else { return STATUS_INVALID_PARAMETER_2 };
    if allocates != 0 {
        (*out).text = sys::malloc(room.into()) as *const u16;
        (*out).room = room;
    }
    (*out).len = room - 2;
    if (*out).room < room {
        return STATUS_BUFFER_OVERFLOW;
    }
    let to = (*out).text as *mut u16;
    std::ptr::copy_nonoverlapping(units.as_ptr(), to, units.len());
    *to.add(units.len()) = 0;
    0
}
unsafe extern "win64" fn RtlDosPathNameToNtPathName_U(
    path: *const u16, out: *mut NativeText<u16>, name: *mut *const u16, _folder: usize,
) -> u8 {
    if path.is_null() || *path == 0 {
        return 0;
    }
    allocate(out, &format!("\\??\\{}", super::files::full_path(&str_w(path))));
    if !name.is_null() {
        let units = std::slice::from_raw_parts((*out).text, usize::from((*out).len) / 2);
        let last = units.iter().rposition(|u| *u == u16::from(b'\\')).map_or(0, |i| i + 1);
        *name = if last == units.len() { std::ptr::null() } else { (*out).text.add(last) };
    }
    1
}
unsafe extern "win64" fn RtlFormatCurrentUserKeyPath(out: *mut NativeText<u16>) -> u32 {
    allocate(out, &format!("\\REGISTRY\\USER\\{USER}"));
    STATUS_SUCCESS
}
unsafe extern "win64" fn LdrGetProcedureAddress(
    module: Handle, name: *const NativeText<u8>, ordinal: u32, out: *mut usize,
) -> u32 {
    let text;
    let symbol = if name.is_null() {
        Symbol::Ordinal(ordinal as u16)
    } else {
        let bytes = std::slice::from_raw_parts((*name).text, (*name).len.into());
        text = String::from_utf8_lossy(bytes).into_owned();
        Symbol::Name(&text)
    };
    *out = loader::function(module, symbol);
    if *out == 0 { STATUS_PROCEDURE_NOT_FOUND } else { STATUS_SUCCESS }
}

// --- Lists of processes, threads and modules ---

#[derive(Clone)]
struct Module {
    base: usize,
    size: u32,
    path: String,
}
struct Snapshot {
    processes: Vec<parent::Entry>,
    threads: Vec<u32>,
    modules: Vec<Module>,
    /// The next process, thread and module to report.
    next: Mutex<[usize; 3]>,
}
unsafe extern "win64" fn CreateToolhelp32Snapshot(what: u32, process: u32) -> Handle {
    const PROCESSES: u32 = 2;
    const THREADS: u32 = 4;
    const MODULES: u32 = 8 | 16;
    if process != 0 && process != std::process::id() && what & MODULES != 0 {
        return fail(super::ERROR_ACCESS_DENIED, INVALID_HANDLE);
    }
    let modules = || {
        let list = loader::handles().into_iter();
        list.filter_map(|h| Some(Module { base: h, size: loader::size_of_image(h), path: loader::path_of(h)? })).collect()
    };
    let snapshot = Snapshot {
        processes: if what & PROCESSES != 0 { parent::processes() } else { Vec::new() },
        threads: if what & THREADS != 0 { thread::all_ids() } else { Vec::new() },
        modules: if what & MODULES != 0 { modules() } else { Vec::new() },
        next: Mutex::new([0; 3]),
    };
    sync::create(None, Kind::Other(Arc::new(snapshot)))
}
/// The place of the next entry of a kind. `first` starts again.
fn advance(snapshot: &Snapshot, kind: usize, first: bool, count: usize) -> Option<usize> {
    let mut next = snapshot.next.lock().unwrap();
    if first {
        next[kind] = 0;
    }
    if next[kind] >= count {
        return fail(ERROR_NO_MORE_FILES, None);
    }
    next[kind] += 1;
    Some(next[kind] - 1)
}
unsafe fn put<T: Copy>(out: *mut u8, at: usize, value: T) {
    (out.add(at) as *mut T).write_unaligned(value);
}
/// Writes a text with a NUL into a field for `room` units.
unsafe fn put_text(out: *mut u8, at: usize, room: usize, text: &str, is_wide: bool) {
    if is_wide {
        let units: Vec<u16> = text.encode_utf16().take(room - 1).chain([0]).collect();
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, out.add(at), units.len() * 2);
    } else {
        let bytes: Vec<u8> = text.bytes().take(room - 1).chain([0]).collect();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.add(at), bytes.len());
    }
}
const MAX_PATH: usize = 260;
fn file_name(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

unsafe fn next_process(h: Handle, out: *mut u8, first: bool, is_wide: bool) -> Bool {
    let Some(snapshot) = sync::other::<Snapshot>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some(i) = advance(&snapshot, 0, first, snapshot.processes.len()) else { return 0 };
    let process = &snapshot.processes[i];
    let threads = if process.id == std::process::id() { thread::all_ids().len() } else { 1 };
    const PRIORITY: i32 = 8;
    put(out, 4, 0u32);
    put(out, 8, process.id);
    put(out, 16, [0u64; 1]);
    put(out, 24, [0, threads as u32, process.parent, PRIORITY as u32, 0]);
    put_text(out, 44, MAX_PATH, &process.name, is_wide);
    1
}
unsafe extern "win64" fn Process32First(h: Handle, out: *mut u8) -> Bool {
    next_process(h, out, true, false)
}
unsafe extern "win64" fn Process32FirstW(h: Handle, out: *mut u8) -> Bool {
    next_process(h, out, true, true)
}
unsafe extern "win64" fn Process32Next(h: Handle, out: *mut u8) -> Bool {
    next_process(h, out, false, false)
}
unsafe extern "win64" fn Process32NextW(h: Handle, out: *mut u8) -> Bool {
    next_process(h, out, false, true)
}
unsafe fn next_thread(h: Handle, out: *mut u8, first: bool) -> Bool {
    let Some(snapshot) = sync::other::<Snapshot>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some(i) = advance(&snapshot, 1, first, snapshot.threads.len()) else { return 0 };
    const PRIORITY: u32 = 8;
    put(out, 4, [0, snapshot.threads[i], std::process::id(), PRIORITY, 0, 0]);
    1
}
unsafe extern "win64" fn Thread32First(h: Handle, out: *mut u8) -> Bool {
    next_thread(h, out, true)
}
unsafe extern "win64" fn Thread32Next(h: Handle, out: *mut u8) -> Bool {
    next_thread(h, out, false)
}
unsafe fn next_module(h: Handle, out: *mut u8, first: bool, is_wide: bool) -> Bool {
    let Some(snapshot) = sync::other::<Snapshot>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some(i) = advance(&snapshot, 2, first, snapshot.modules.len()) else { return 0 };
    const NAME: usize = 48;
    const NAME_ROOM: usize = 256;
    let module = &snapshot.modules[i];
    put(out, 4, [1, std::process::id(), 1, 1]);
    put(out, 24, module.base);
    put(out, 32, module.size);
    put(out, 40, module.base);
    put_text(out, NAME, NAME_ROOM, file_name(&module.path), is_wide);
    put_text(out, NAME + NAME_ROOM * if is_wide { 2 } else { 1 }, MAX_PATH, &module.path, is_wide);
    1
}
unsafe extern "win64" fn Module32First(h: Handle, out: *mut u8) -> Bool {
    next_module(h, out, true, false)
}
unsafe extern "win64" fn Module32FirstW(h: Handle, out: *mut u8) -> Bool {
    next_module(h, out, true, true)
}
unsafe extern "win64" fn Module32Next(h: Handle, out: *mut u8) -> Bool {
    next_module(h, out, false, false)
}
unsafe extern "win64" fn Module32NextW(h: Handle, out: *mut u8) -> Bool {
    next_module(h, out, false, true)
}

// --- Atoms: numbers for texts. Case does not matter. ---

const FIRST_ATOM: usize = 0xc000;
/// Each text and how often it was added.
static ATOMS: Mutex<Vec<(String, u32)>> = Mutex::new(Vec::new());

/// Small "pointers" and texts like "#123" are numbers already.
unsafe fn atom(name: usize, read: impl FnOnce() -> String, add: bool) -> u16 {
    if name < 0x1_0000 {
        return name as u16;
    }
    let raw = read();
    let lower = raw.to_lowercase();
    if let Some(number) = lower.strip_prefix('#').and_then(|n| n.parse().ok()).filter(|n| usize::from(*n) < FIRST_ATOM) {
        return number;
    }
    let mut atoms = ATOMS.lock().unwrap();
    let found = atoms.iter().position(|(n, count)| n.to_lowercase() == lower && *count > 0);
    let Some(i) = found.or_else(|| add.then_some(atoms.len())) else { return fail(ERROR_FILE_NOT_FOUND, 0) };
    if i == atoms.len() {
        atoms.push((raw, 0));
    }
    atoms[i].1 += add as u32;
    (FIRST_ATOM + i) as u16
}
unsafe extern "win64" fn GlobalAddAtomA(name: *const i8) -> u16 {
    atom(name as usize, || str_a(name), true)
}
unsafe extern "win64" fn GlobalAddAtomW(name: *const u16) -> u16 {
    atom(name as usize, || str_w(name), true)
}
unsafe extern "win64" fn GlobalFindAtomA(name: *const i8) -> u16 {
    atom(name as usize, || str_a(name), false)
}
unsafe extern "win64" fn GlobalFindAtomW(name: *const u16) -> u16 {
    atom(name as usize, || str_w(name), false)
}
unsafe extern "win64" fn GlobalDeleteAtom(atom: u16) -> u16 {
    if let Some(i) = usize::from(atom).checked_sub(FIRST_ATOM) {
        if let Some((_, count)) = ATOMS.lock().unwrap().get_mut(i) {
            *count = count.saturating_sub(1);
        }
    }
    0
}
fn atom_name(atom: u16) -> Option<String> {
    if usize::from(atom) < FIRST_ATOM {
        return (atom != 0).then(|| format!("#{atom}"));
    }
    let atoms = ATOMS.lock().unwrap();
    atoms.get(usize::from(atom) - FIRST_ATOM).filter(|(_, count)| *count > 0).map(|(name, _)| name.clone())
}
unsafe extern "win64" fn GlobalGetAtomNameA(atom: u16, out: *mut u8, room: i32) -> u32 {
    if out.is_null() || room <= 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let Some(name) = atom_name(atom) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let bytes = name.as_bytes();
    let n = bytes.len().min(room as usize - 1);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
    *out.add(n) = 0;
    n as u32
}
unsafe extern "win64" fn GlobalGetAtomNameW(atom: u16, out: *mut u16, room: i32) -> u32 {
    if out.is_null() || room <= 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let Some(name) = atom_name(atom) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let units = wide(&name);
    let n = units.len().min(room as usize - 1);
    std::ptr::copy_nonoverlapping(units.as_ptr(), out, n);
    *out.add(n) = 0;
    n as u32
}
unsafe extern "win64" fn AddAtomA(name: *const i8) -> u16 {
    GlobalAddAtomA(name)
}
unsafe extern "win64" fn AddAtomW(name: *const u16) -> u16 {
    GlobalAddAtomW(name)
}
unsafe extern "win64" fn FindAtomA(name: *const i8) -> u16 {
    GlobalFindAtomA(name)
}
unsafe extern "win64" fn FindAtomW(name: *const u16) -> u16 {
    GlobalFindAtomW(name)
}
unsafe extern "win64" fn DeleteAtom(atom: u16) -> u16 {
    GlobalDeleteAtom(atom)
}
unsafe extern "win64" fn GetAtomNameA(atom: u16, out: *mut u8, room: i32) -> u32 {
    GlobalGetAtomNameA(atom, out, room)
}
unsafe extern "win64" fn GetAtomNameW(atom: u16, out: *mut u16, room: i32) -> u32 {
    GlobalGetAtomNameW(atom, out, room)
}

// --- Volumes and temporary files ---

/// A number that stays the same on this Mac: when its system volume was made.
fn serial_number() -> u32 {
    let made = std::fs::metadata("/").and_then(|data| data.created());
    made.map_or(1, |t| super::file_time(t) as u32 ^ (super::file_time(t) >> 32) as u32)
}
unsafe fn volume(serial: *mut u32, longest: *mut u32, flags: *mut u32) {
    const KEEPS_CASE_AND_KNOWS_UNICODE: u32 = 2 | 4;
    for (out, value) in [(serial, serial_number()), (longest, 255), (flags, KEEPS_CASE_AND_KNOWS_UNICODE)] {
        if !out.is_null() {
            *out = value;
        }
    }
}
unsafe extern "win64" fn GetVolumeInformationA(
    _root: *const i8, name: *mut u8, name_room: u32, serial: *mut u32, longest: *mut u32, flags: *mut u32,
    system: *mut u8, system_room: u32,
) -> Bool {
    volume(serial, longest, flags);
    if !name.is_null() && name_room > 0 {
        *name = 0;
    }
    (system.is_null() || copy_or_size(b"NTFS", system, system_room) == 4) as Bool
}
unsafe extern "win64" fn GetVolumeInformationW(
    _root: *const u16, name: *mut u16, name_room: u32, serial: *mut u32, longest: *mut u32, flags: *mut u32,
    system: *mut u16, system_room: u32,
) -> Bool {
    volume(serial, longest, flags);
    if !name.is_null() && name_room > 0 {
        *name = 0;
    }
    (system.is_null() || copy_or_size(&wide("NTFS"), system, system_room) == 4) as Bool
}
unsafe extern "win64" fn GetLogicalDriveStringsA(room: u32, out: *mut u8) -> u32 {
    copy_or_size(b"C:\\\0Z:\\\0", out, room)
}
unsafe extern "win64" fn GetLogicalDriveStringsW(room: u32, out: *mut u16) -> u32 {
    copy_or_size(&wide("C:\\\0Z:\\\0"), out, room)
}
fn volume_path(path: &str) -> &'static str {
    if super::files::full_path(path).to_ascii_lowercase().starts_with("c:") { "C:\\" } else { "Z:\\" }
}
unsafe extern "win64" fn GetVolumePathNameA(path: *const i8, out: *mut u8, room: u32) -> Bool {
    (copy_or_size(volume_path(&str_a(path)).as_bytes(), out, room) == 3) as Bool
}
unsafe extern "win64" fn GetVolumePathNameW(path: *const u16, out: *mut u16, room: u32) -> Bool {
    (copy_or_size(&wide(volume_path(&str_w(path))), out, room) == 3) as Bool
}
fn volume_name() -> String {
    format!("\\\\?\\Volume{{{:08x}-0000-0000-0000-100000000000}}\\", serial_number())
}
unsafe extern "win64" fn GetVolumeNameForVolumeMountPointA(_path: *const i8, out: *mut u8, room: u32) -> Bool {
    let name = volume_name();
    (copy_or_size(name.as_bytes(), out, room) as usize == name.len()) as Bool
}
unsafe extern "win64" fn GetVolumeNameForVolumeMountPointW(_path: *const u16, out: *mut u16, room: u32) -> Bool {
    let name = wide(&volume_name());
    (copy_or_size(&name, out, room) as usize == name.len()) as Bool
}
/// The name that the kernel uses for a path that starts with the letter of a drive.
pub fn device_path(path: &str) -> Option<String> {
    let device = dos_device(path.get(..2)?)?.trim_end_matches('\0');
    Some(format!("{device}{}", &path[2..]))
}
fn dos_device(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("z:") {
        Some("\\Device\\HarddiskVolume1\0\0")
    } else if name.eq_ignore_ascii_case("c:") {
        Some("\\Device\\HarddiskVolume2\0\0")
    } else {
        None
    }
}
unsafe extern "win64" fn QueryDosDeviceA(name: *const i8, out: *mut u8, room: u32) -> u32 {
    let Some(text) = (!name.is_null()).then(|| dos_device(&str_a(name))).flatten() else {
        return fail(ERROR_FILE_NOT_FOUND, 0);
    };
    let bytes = text.as_bytes();
    if (room as usize) < bytes.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    bytes.len() as u32
}
unsafe extern "win64" fn QueryDosDeviceW(name: *const u16, out: *mut u16, room: u32) -> u32 {
    let Some(text) = (!name.is_null()).then(|| dos_device(&str_w(name))).flatten() else {
        return fail(ERROR_FILE_NOT_FOUND, 0);
    };
    let text = wide(text);
    if (room as usize) < text.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    text.len() as u32
}

/// Makes an empty file with a new name, unless the program gives the number for the name.
fn temporary_file(folder: &str, prefix: &str, number: u32) -> Option<(String, u32)> {
    const ERROR_DIRECTORY: u32 = 267;
    let prefix: String = prefix.chars().take(3).collect();
    let name = |n: u32| format!("{}\\{prefix}{n:X}.TMP", folder.trim_end_matches('\\'));
    if number & 0xffff != 0 {
        return Some((name(number & 0xffff), number & 0xffff));
    }
    let start = super::ticks() as u32;
    for i in 0..0xffff {
        let n = (start.wrapping_add(i) & 0xffff).max(1);
        let Some(path) = super::unix_path(&name(n)) else { break };
        let path = path.to_string_lossy().into_owned();
        match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(_) => return Some((name(n), n)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => break,
        }
    }
    fail(ERROR_DIRECTORY, None)
}
/// The prefix may be missing.
unsafe extern "win64" fn GetTempFileNameA(folder: *const i8, prefix: *const i8, number: u32, out: *mut u8) -> u32 {
    let start = if prefix.is_null() { String::new() } else { str_a(prefix) };
    let Some((name, number)) = temporary_file(&str_a(folder), &start, number) else { return 0 };
    if copy_or_size(name.as_bytes(), out, MAX_PATH as u32) as usize == name.len() { number } else { 0 }
}
unsafe extern "win64" fn GetTempFileNameW(folder: *const u16, prefix: *const u16, number: u32, out: *mut u16) -> u32 {
    let start = if prefix.is_null() { String::new() } else { str_w(prefix) };
    let Some((name, number)) = temporary_file(&str_w(folder), &start, number) else { return 0 };
    let units = wide(&name);
    if copy_or_size(&units, out, MAX_PATH as u32) as usize == units.len() { number } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atoms() {
        unsafe {
            let first = GlobalAddAtomA(c"Suttung".as_ptr());
            assert_eq!(GlobalFindAtomA(c"SUTTUNG".as_ptr()), first);
            assert_eq!(GlobalFindAtomA(c"#77".as_ptr()), 77);
            GlobalDeleteAtom(first);
            assert_eq!(GlobalFindAtomA(c"suttung".as_ptr()), 0);
        }
    }
}
