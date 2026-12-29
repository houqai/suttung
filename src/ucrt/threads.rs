//! Threads started through the C runtime.
use crate::modules::{api, Handle};
use crate::ucrt::set_errno;
use crate::{sync, thread};
use std::sync::{Condvar, Mutex};

const EAGAIN: i32 = 11;
const EINVAL: i32 = 22;

api! { _beginthreadex _endthreadex _beginthread _endthread _lock _unlock }

/// The locks of the old runtime, which programs of GCC take around some of its functions. Each has a
/// number, and a thread can take one several times.
#[derive(Clone, Copy)]
struct Lock {
    owner: u32,
    times: u32,
}
static LOCKS: Mutex<[Lock; 64]> = Mutex::new([Lock { owner: 0, times: 0 }; 64]);
static UNLOCKED: Condvar = Condvar::new();

unsafe extern "win64" fn _lock(number: i32) {
    let (i, own) = (number as usize % 64, thread::current_id());
    let mut locks = LOCKS.lock().unwrap();
    if locks[i].times > 0 && locks[i].owner != own {
        let _blocking = thread::Blocking::enter();
        locks = UNLOCKED.wait_while(locks, |locks| locks[i].times > 0).unwrap();
    }
    locks[i] = Lock { owner: own, times: locks[i].times + 1 };
}
unsafe extern "win64" fn _unlock(number: i32) {
    let i = number as usize % 64;
    let mut locks = LOCKS.lock().unwrap();
    locks[i].times = locks[i].times.saturating_sub(1);
    if locks[i].times == 0 {
        UNLOCKED.notify_all();
    }
}

unsafe extern "win64" fn _beginthreadex(
    _security: usize, stack_size: u32, start: Option<unsafe extern "win64" fn(usize) -> u32>, argument: usize,
    flags: u32, id_out: *mut u32,
) -> Handle {
    let Some(start) = start else {
        set_errno(EINVAL);
        return 0;
    };
    let Some((handle, id)) = thread::spawn(stack_size as usize, start, argument, flags) else {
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
    let Some((handle, _)) = thread::spawn(stack_size as usize, run_simple, data as usize, thread::CREATE_SUSPENDED) else {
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
