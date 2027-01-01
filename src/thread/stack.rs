//! Stacks for the threads of programs of 32 bits, which must be at low addresses. macOS only chooses the place
//! itself if it may also free the memory, so that happens here.
use crate::sys;
use std::ffi::c_void;
use std::sync::Mutex;

struct Stack {
    start: usize,
    size: usize,
    /// The pthread_t of its thread, once that is about to end.
    ended: Option<usize>,
}
static STACKS: Mutex<Vec<Stack>> = Mutex::new(Vec::new());

/// Sets the size in the attributes of a new thread, and the place too if it matters. None if there is no room.
pub unsafe fn choose(attributes: *mut c_void, size: usize) -> Option<usize> {
    if !narrow::is_on() {
        return (sys::pthread_attr_setstacksize(attributes, size) == 0).then_some(0);
    }
    let mut stacks = STACKS.lock().unwrap();
    stacks.retain(|old| {
        let Some(thread) = old.ended else { return true };
        // It may not have left its stack yet.
        sys::pthread_join(thread as *mut c_void, std::ptr::null_mut());
        sys::munmap(old.start as *mut c_void, old.size);
        false
    });
    const PAGE: usize = 0x1000;
    let start = sys::map_anon(0, size, sys::PROT_READ | sys::PROT_WRITE)?;
    sys::mprotect(start as *mut c_void, PAGE, sys::PROT_NONE);
    stacks.push(Stack { start, size, ended: None });
    (sys::pthread_attr_setstack(attributes, start as *mut c_void, size) == 0).then_some(start)
}
/// No thread could be made for a stack.
pub fn give_back(start: usize) {
    STACKS.lock().unwrap().retain(|s| {
        if s.start == start {
            unsafe { sys::munmap(s.start as *mut c_void, s.size) };
        }
        s.start != start
    });
}
/// The current thread is about to end.
pub fn finished() {
    if narrow::is_on() {
        let (start, _) = super::stack_bounds();
        let own = unsafe { sys::pthread_self() } as usize;
        STACKS.lock().unwrap().iter_mut().filter(|s| s.start == start).for_each(|s| s.ended = Some(own));
    }
}
