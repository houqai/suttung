//! What programs of 32 bits need, besides the conversion of parameters in the crate `narrow`.
//!
//! They run in our process, which has 64 bits like all of macOS. All memory that they get to see is below 2 GB,
//! including stacks, so addresses mean the same on both sides. See `narrow::gate` for the way between both.
#![allow(non_snake_case)]
pub mod block;
pub mod exceptions;
pub mod runtime;

use crate::modules::api;
use crate::pe;
use narrow::Slot;
use std::sync::atomic::{AtomicI32, AtomicI64, Ordering::SeqCst};

/// Prepares the memory of the process, which depends on the program. Must be called before anything that the
/// program may get to see is there.
pub fn start(path: &str) {
    use std::io::Read;
    let mut head = Vec::new();
    let is_read = std::fs::File::open(path).is_ok_and(|f| f.take(0x1000).read_to_end(&mut head).is_ok());
    if is_read && pe::is_32(&head) {
        narrow::gate::start();
        narrow::gate::set_on_return(block::on_return);
    } else {
        narrow::low::reserve();
    }
}

/// The address of one of our functions for the program. `file` is the source file with its list.
pub fn publish(name: &str, slot: Option<Slot>, file: &str) -> Option<usize> {
    let more = crate::ucrt::more::with_list(name).or_else(|| crate::ucrt::old::with_list(name)).or_else(|| crate::rare::with_list(name));
    if let Some((slot, fixed)) = more {
        return Some(with_any_parameters(slot, fixed));
    }
    let slot = exceptions::slot(name).or(slot)?;
    // The C runtime leaves the parameters on the stack for the caller, all other DLLs remove them.
    Some(if file.contains("ucrt") { slot.cdecl() } else { slot }.publish())
}

/// A function with any number of parameters, from one that takes the address of a list after its `fixed` ones.
fn with_any_parameters(slot: Slot, fixed: usize) -> usize {
    const MOST: usize = 5;
    assert!(fixed < MOST);
    unsafe extern "sysv64" fn gather(target: usize, parameters: *const u32) -> u64 {
        let (slot, fixed) = &*(target as *const (Slot, usize));
        let mut all = [0u32; MOST];
        std::ptr::copy_nonoverlapping(parameters, all.as_mut_ptr(), *fixed);
        all[*fixed] = parameters.add(*fixed) as usize as u32;
        (slot.adapter)(slot.target, all.as_ptr())
    }
    let target = Box::leak(Box::new((slot, fixed))) as *const _ as usize;
    Slot { adapter: gather, target, pop: 0, is_float: 0 }.publish()
}

// --- Functions that kernel32 only has in 32 bits. Compilers for 64 bits have instructions for them. ---

api! { lookup_kernel:
    InterlockedIncrement InterlockedDecrement InterlockedExchange InterlockedExchangeAdd InterlockedCompareExchange
    InterlockedCompareExchange64
}
pub fn lookup(name: &str) -> Option<usize> {
    narrow::is_on().then(|| lookup_kernel(name)).flatten()
}
unsafe extern "win64" fn InterlockedIncrement(value: *const AtomicI32) -> i32 {
    (*value).fetch_add(1, SeqCst).wrapping_add(1)
}
unsafe extern "win64" fn InterlockedDecrement(value: *const AtomicI32) -> i32 {
    (*value).fetch_sub(1, SeqCst).wrapping_sub(1)
}
unsafe extern "win64" fn InterlockedExchange(value: *const AtomicI32, new: i32) -> i32 {
    (*value).swap(new, SeqCst)
}
unsafe extern "win64" fn InterlockedExchangeAdd(value: *const AtomicI32, more: i32) -> i32 {
    (*value).fetch_add(more, SeqCst)
}
unsafe extern "win64" fn InterlockedCompareExchange(value: *const AtomicI32, new: i32, expected: i32) -> i32 {
    (*value).compare_exchange(expected, new, SeqCst, SeqCst).unwrap_or_else(|old| old)
}
unsafe extern "win64" fn InterlockedCompareExchange64(value: *const AtomicI64, new: i64, expected: i64) -> i64 {
    (*value).compare_exchange(expected, new, SeqCst, SeqCst).unwrap_or_else(|old| old)
}
