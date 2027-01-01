//! Stops a thread when it returns from our code to the program.
//!
//! Every function that the program can call notes the stack pointer first, see `api!`. It
//! points to the return address. To stop the thread there, the address is replaced by that
//! of `trap`, which waits and then returns to the original place.
use super::stop_if_suspended;
use crate::kernel32::is_program_code;
use std::arch::{asm, naked_asm};
use std::cell::Cell;

/// Where `api!` stores the stack pointer: a place in the TEB block behind the real TEB.
pub const ENTRY_OFFSET: usize = 0x1f00;

/// Replaced return addresses as (stack address, original value). (0, 0) is unused.
type Replaced = [(usize, usize); 8];
thread_local! {
    static REPLACED: Cell<Replaced> = const { Cell::new([(0, 0); 8]) };
}

/// For the signal handler, after it has interrupted our code with the stack pointer `sp`.
/// Returns false if there is no safe place to stop.
pub fn arm(sp: usize) -> bool {
    let (low, high) = super::stack_bounds();
    if !(low..high).contains(&sp) {
        return false; // in another signal handler, which has its own stack
    }
    let entry: usize;
    unsafe {
        asm!("mov {0}, gs:[0x30]", "mov {0}, [{0} + {1}]", out(reg) entry, const ENTRY_OFFSET,
            options(nostack, readonly, preserves_flags));
    }
    // If they are equal, the function may not have noted its own entry yet.
    if entry <= sp || entry >= high {
        return false;
    }
    let slot = entry as *mut usize;
    let mut list = REPLACED.get();
    let original = unsafe { *slot };
    if original == trap as *const () as usize {
        return list.iter().any(|(at, _)| *at == entry);
    }
    if !is_program_code(original) {
        return false; // left over from a call that has ended
    }
    // Entries below the stack pointer belong to calls that were left by an exception.
    let Some(free) = list.iter_mut().find(|(at, _)| *at < sp || *at == entry) else { return false };
    *free = (entry, original);
    REPLACED.set(list);
    unsafe { *slot = trap as *const () as usize };
    true
}

/// The original value of a return address that was at `slot`, if it was replaced.
pub fn original(address: usize, slot: usize) -> Option<usize> {
    let found = || REPLACED.get().iter().find(|(at, _)| *at == slot).map(|(_, original)| *original);
    (address == trap as *const () as usize).then(found).flatten()
}

/// Runs with the result of the function in rax or xmm0, which must be kept.
#[unsafe(naked)]
unsafe extern "win64" fn trap() {
    naked_asm!(
        "sub rsp, 8",
        "push rax",
        "sub rsp, 0x30",
        "movups [rsp + 0x20], xmm0",
        "lea rcx, [rsp + 0x38]",
        "call {returned}",
        "mov [rsp + 0x38], rax",
        "movups xmm0, [rsp + 0x20]",
        "add rsp, 0x30",
        "pop rax",
        "ret",
        returned = sym returned,
    )
}
extern "win64" fn returned(slot: usize) -> usize {
    let change = stop_if_suspended();
    let mut list = REPLACED.get();
    let found = list.iter_mut().find(|(at, _)| *at == slot).expect("unknown return address");
    let original = std::mem::take(found).1;
    REPLACED.set(list);
    if let Some(new) = change {
        unsafe { super::continue_with(&new) };
    }
    original
}
