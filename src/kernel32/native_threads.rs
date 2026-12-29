//! Threads and the lock of the loader, as ntdll offers them.
use super::native::{is_own, STATUS_SUCCESS};
use crate::exceptions::{context::Context, RtlRestoreContext};
use crate::modules::{api, Handle};
use crate::thread::{self, Start, CREATE_SUSPENDED};
use crate::{loader, sync};

api! {
    LdrLockLoaderLock LdrUnlockLoaderLock NtFlushInstructionCache NtContinue NtTestAlert
    NtCreateThreadEx NtGetNextThread
}

const STATUS_NO_MORE_ENTRIES: u32 = 0x8000_001a;
const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_NO_MEMORY: u32 = 0xc000_0017;

/// The cookie names the thread that has the lock. No thread has the number 0.
unsafe extern "win64" fn LdrLockLoaderLock(flags: u32, state: *mut u32, cookie: *mut usize) -> u32 {
    const ONLY_TRY: u32 = 2;
    const ALL: u32 = 3; // the other one asks for exceptions in place of error numbers
    const ACQUIRED: u32 = 1;
    const NOT_ACQUIRED: u32 = 2;
    if cookie.is_null() || flags & !ALL != 0 || (flags & ONLY_TRY != 0 && state.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    let is_ours = loader::lock(flags & ONLY_TRY == 0);
    *cookie = if is_ours { thread::current_id() as usize } else { 0 };
    if !state.is_null() {
        *state = if is_ours { ACQUIRED } else { NOT_ACQUIRED };
    }
    STATUS_SUCCESS
}
unsafe extern "win64" fn LdrUnlockLoaderLock(_flags: u32, cookie: usize) -> u32 {
    if cookie == 0 {
        return STATUS_SUCCESS;
    }
    let is_ours = cookie == thread::current_id() as usize && loader::unlock();
    if is_ours { STATUS_SUCCESS } else { STATUS_INVALID_PARAMETER }
}

/// The processors keep their instructions up to date themselves.
unsafe extern "win64" fn NtFlushInstructionCache(_process: Handle, _at: usize, _len: usize) -> u32 {
    STATUS_SUCCESS
}
unsafe extern "win64" fn NtContinue(context: *const Context, alertable: u8) -> u32 {
    if alertable != 0 {
        sync::make_calls();
    }
    RtlRestoreContext(context, std::ptr::null());
    STATUS_SUCCESS
}
unsafe extern "win64" fn NtTestAlert() -> u32 {
    sync::make_calls();
    STATUS_SUCCESS
}

unsafe extern "win64" fn NtCreateThreadEx(
    out: *mut Handle, _access: u32, _attributes: usize, process: Handle, start: Option<Start>, argument: usize,
    flags: u32, _zero_bits: usize, stack_size: usize, _max_stack_size: usize, _more: usize,
) -> u32 {
    const SUSPENDED: u32 = 1;
    const HIDE_FROM_DEBUGGER: u32 = 4;
    if !is_own(process) {
        return STATUS_INVALID_HANDLE;
    }
    let Some(start) = start else { return STATUS_INVALID_PARAMETER };
    let suspended = if flags & SUSPENDED != 0 { CREATE_SUSPENDED } else { 0 };
    let Some((handle, id)) = thread::spawn(stack_size, start, argument, suspended) else { return STATUS_NO_MEMORY };
    if flags & HIDE_FROM_DEBUGGER != 0 {
        thread::hide(id);
    }
    *out = handle;
    STATUS_SUCCESS
}
/// Goes through the threads by their numbers. The handle 0 stands before the first one.
unsafe extern "win64" fn NtGetNextThread(
    process: Handle, last: Handle, _access: u32, _attributes: u32, _flags: u32, out: *mut Handle,
) -> u32 {
    if !is_own(process) {
        return STATUS_INVALID_HANDLE;
    }
    let last = if last == 0 { 0 } else { thread::GetThreadId(last) };
    let mut ids = thread::all_ids();
    ids.sort_unstable();
    for id in ids.into_iter().filter(|id| *id > last) {
        // It may have ended in the meantime.
        if let Some(object) = thread::by_id(id) {
            *out = sync::objects().add(object);
            return STATUS_SUCCESS;
        }
    }
    STATUS_NO_MORE_ENTRIES
}
