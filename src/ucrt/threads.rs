//! Threads started through the C runtime.
use crate::modules::{api, Handle};
use crate::ucrt::set_errno;
use crate::{sync, thread};

const EAGAIN: i32 = 11;
const EINVAL: i32 = 22;

api! { _beginthreadex _endthreadex _beginthread _endthread }

unsafe extern "win64" fn _beginthreadex(
    _security: usize, stack_size: u32, start: Option<unsafe extern "win64" fn(usize) -> u32>, argument: usize,
    flags: u32, id_out: *mut u32,
) -> Handle {
    const CREATE_SUSPENDED: u32 = 4;
    let Some(start) = start else {
        set_errno(EINVAL);
        return 0;
    };
    let Some((handle, id)) = thread::spawn(stack_size as usize, start, argument, flags & CREATE_SUSPENDED != 0) else {
        set_errno(EAGAIN);
        return 0;
    };
    if !id_out.is_null() {
        *id_out = id;
    }
    handle
}
unsafe extern "win64" fn _endthreadex(code: u32) {
    thread::exit(code)
}

type SimpleStart = unsafe extern "win64" fn(usize);

/// Unlike `_beginthreadex`, the handle is closed when the thread ends.
unsafe extern "win64" fn _beginthread(start: Option<SimpleStart>, stack_size: u32, argument: usize) -> Handle {
    let Some(start) = start else {
        set_errno(EINVAL);
        return usize::MAX;
    };
    let data = Box::into_raw(Box::new((start, argument, 0usize)));
    let Some((handle, _)) = thread::spawn(stack_size as usize, run_simple, data as usize, true) else {
        drop(Box::from_raw(data));
        set_errno(EAGAIN);
        return usize::MAX;
    };
    // The thread is still suspended, so it cannot see the handle too early.
    (*data).2 = handle;
    thread::ResumeThread(handle);
    handle
}
thread_local! {
    static OWN_HANDLE: std::cell::Cell<Handle> = const { std::cell::Cell::new(0) };
}
unsafe extern "win64" fn run_simple(data: usize) -> u32 {
    let (start, argument, handle) = *Box::from_raw(data as *mut (SimpleStart, usize, Handle));
    OWN_HANDLE.set(handle);
    start(argument);
    _endthread();
    0
}
unsafe extern "win64" fn _endthread() {
    sync::close(OWN_HANDLE.get());
    thread::exit(0)
}
