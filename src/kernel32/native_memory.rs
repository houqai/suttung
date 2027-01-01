//! Memory and mapped files as ntdll offers them, on top of the functions of kernel32.
use super::native::{is_own, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_INFO_CLASS, STATUS_SUCCESS};
use super::native_files::last_status;
use super::{files, process, Bool, MemoryBasicInformation, VirtualAlloc, VirtualFree, query_memory, INVALID_HANDLE};
use crate::modules::{api, Handle};
use crate::sync::INFINITE;

api! {
    NtAllocateVirtualMemory NtFreeVirtualMemory NtQueryVirtualMemory NtReadVirtualMemory NtWriteVirtualMemory
    NtCreateSection NtMapViewOfSection NtUnmapViewOfSection NtDelayExecution NtTerminateProcess
    NtQueryTimerResolution NtSetTimerResolution
}

const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;

unsafe extern "win64" fn NtAllocateVirtualMemory(
    process: Handle, at: *mut usize, _zero_bits: usize, len: *mut usize, kind: u32, protect: u32,
) -> u32 {
    if !is_own(process) {
        return STATUS_INVALID_HANDLE;
    }
    let found = VirtualAlloc(*at, *len, kind, protect);
    if found == 0 {
        return last_status();
    }
    // Both are rounded to whole pages.
    let end = if *at == 0 { found + *len } else { *at + *len };
    *at = found;
    *len = ((end + 0xfff) & !0xfff) - found;
    STATUS_SUCCESS
}
unsafe extern "win64" fn NtFreeVirtualMemory(process: Handle, at: *mut usize, len: *mut usize, kind: u32) -> u32 {
    if !is_own(process) {
        return STATUS_INVALID_HANDLE;
    }
    if VirtualFree(*at, *len, kind) != 0 { STATUS_SUCCESS } else { last_status() }
}
unsafe extern "win64" fn NtQueryVirtualMemory(
    process: Handle, at: usize, class: u32, out: *mut u8, room: usize, needed: *mut usize,
) -> u32 {
    const BASIC: u32 = 0;
    if !is_own(process) {
        return STATUS_INVALID_HANDLE;
    }
    if class != BASIC {
        gunnlod::once(format!("NtQueryVirtualMemory: class {class} is missing"));
        return STATUS_INVALID_INFO_CLASS;
    }
    if room < narrow::types::size::<MemoryBasicInformation>() {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let Some(info) = query_memory(at) else { return last_status() };
    narrow::types::write(out as *mut MemoryBasicInformation, info);
    if !needed.is_null() {
        *needed = narrow::types::size::<MemoryBasicInformation>();
    }
    STATUS_SUCCESS
}
fn status(ok: Bool) -> u32 {
    if ok != 0 { STATUS_SUCCESS } else { last_status() }
}
unsafe extern "win64" fn NtReadVirtualMemory(process: Handle, at: usize, out: *mut u8, len: usize, done: *mut usize) -> u32 {
    status(process::ReadProcessMemory(process, at, out, len, done))
}
unsafe extern "win64" fn NtWriteVirtualMemory(
    process: Handle, at: usize, data: *const u8, len: usize, done: *mut usize,
) -> u32 {
    status(super::native::WriteProcessMemory(process, at, data, len, done))
}

/// Mapping a file as a program or a DLL is not supported this way.
unsafe extern "win64" fn NtCreateSection(
    out: *mut Handle, _access: u32, _attributes: usize, most: *const u64, protect: u32, kind: u32, file: Handle,
) -> u32 {
    const SEC_IMAGE: u32 = 0x100_0000;
    if kind & SEC_IMAGE != 0 {
        gunnlod::once("NtCreateSection: images are missing".into());
        return STATUS_NOT_SUPPORTED;
    }
    let size = if most.is_null() { 0 } else { *most as usize };
    *out = files::create_mapping(if file == 0 { INVALID_HANDLE } else { file }, protect, size, None);
    if *out != 0 { STATUS_SUCCESS } else { last_status() }
}
unsafe extern "win64" fn NtMapViewOfSection(
    section: Handle, process: Handle, at: *mut usize, _zero_bits: usize, _commit: usize, offset: *const u64,
    len: *mut usize, _inherit: u32, _kind: u32, protect: u32,
) -> u32 {
    const COPY: u32 = 1;
    const WRITE: u32 = 2;
    const READ: u32 = 4;
    const EXECUTE: u32 = 0x20;
    if !is_own(process) {
        return STATUS_INVALID_HANDLE;
    }
    let access = match protect & 0xff {
        0x04 => WRITE,
        0x08 => COPY,
        0x10 | 0x20 => READ | EXECUTE,
        0x40 => WRITE | EXECUTE,
        0x80 => COPY | EXECUTE,
        _ => READ,
    };
    let offset = if offset.is_null() { 0 } else { *offset };
    let found = files::MapViewOfFileEx(section, access, (offset >> 32) as u32, offset as u32, *len, *at);
    if found == 0 {
        return last_status();
    }
    *at = found;
    *len = (files::view_len(found) + 0xfff) & !0xfff;
    STATUS_SUCCESS
}
unsafe extern "win64" fn NtUnmapViewOfSection(process: Handle, at: usize) -> u32 {
    if !is_own(process) {
        return STATUS_INVALID_HANDLE;
    }
    // Unlike the function of kernel32, this one takes any address in the view.
    let start = files::view_containing(at).or_else(|| crate::loader::containing(at).map(|l| l.image.base));
    status(files::UnmapViewOfFile(start.unwrap_or(at)))
}

/// Negative times count from now, in units of 100 ns.
unsafe extern "win64" fn NtDelayExecution(alertable: u8, time: *const i64) -> u32 {
    let ms = match time.read_unaligned() {
        i64::MIN => INFINITE,
        t if t <= 0 => (t.unsigned_abs().div_ceil(10_000)).min(u64::from(INFINITE - 1)) as u32,
        t => ((t as u64).saturating_sub(super::file_time(std::time::SystemTime::now())) / 10_000) as u32,
    };
    super::SleepEx(ms, alertable.into()) // STATUS_USER_APC is the same number as WAIT_IO_COMPLETION
}
/// The longest and shortest time between two ticks of the clock that wakes threads, in units of 100 ns. macOS is
/// always as exact as Windows at its best.
const COARSEST: u32 = 156_250;
const FINEST: u32 = 5_000;
unsafe extern "win64" fn NtQueryTimerResolution(coarsest: *mut u32, finest: *mut u32, current: *mut u32) -> u32 {
    (*coarsest, *finest, *current) = (COARSEST, FINEST, FINEST);
    0
}
unsafe extern "win64" fn NtSetTimerResolution(_wanted: u32, _set: u8, current: *mut u32) -> u32 {
    *current = FINEST;
    0
}
unsafe extern "win64" fn NtTerminateProcess(process: Handle, code: u32) -> u32 {
    if process != 0 && !is_own(process) {
        return STATUS_INVALID_HANDLE;
    }
    crate::thread::exit_process(code)
}
