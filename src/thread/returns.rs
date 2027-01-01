//! Stops a thread when it returns from our code to the program.
//!
//! Every function that the program can call notes the stack pointer first, see `api!`. It
//! points to the return address. To stop the thread there, the address is replaced by that
//! of `trap`, which waits and then returns to the original place.
use super::stop_if_suspended;
use crate::exceptions::context::{restore, Context, RtlCaptureContext, RSP};
use crate::kernel32::is_program_code;
use std::arch::{asm, naked_asm};
use std::cell::{Cell, RefCell};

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

/// Runs with the result of the function in rax or xmm0, and with the other registers of the program.
#[unsafe(naked)]
unsafe extern "win64" fn trap() {
    naked_asm!(
        // The address where the return address was, and below it the context, which must be aligned.
        "sub rsp, 0x510",
        "mov [rsp + 0x20], rcx",
        "lea rcx, [rsp + 0x30]",
        "call {capture}",
        "lea rcx, [rsp + 0x30]",
        "lea rdx, [rsp + 0x508]",
        "call {returned}",
        capture = sym RtlCaptureContext,
        returned = sym returned,
    )
}
unsafe extern "win64" fn returned(context: &mut Context, slot: usize) -> ! {
    let mut list = REPLACED.get();
    let found = list.iter().position(|(at, _)| *at == slot).expect("unknown return address");
    (context.rip, context.regs[RSP]) = (list[found].1 as u64, slot as u64 + 8);
    let change = stop_if_suspended();
    list = REPLACED.get();
    list[found] = (0, 0);
    REPLACED.set(list);
    if let Some(new) = change {
        remember(context);
        super::continue_with(&new);
    }
    restore(context)
}

// --- The way back ---

// A program can stop a thread in one of our functions, send it to its own code, and expect that this code jumps back to
// the place that `GetThreadContext` has reported. Our function has ended by then. So that place is always `way_back`,
// and leads to where the function would have returned.
thread_local! {
    /// The stack pointers that were reported, and what the thread would have continued with.
    static LEFT: RefCell<Vec<(u64, Box<Context>)>> = const { RefCell::new(Vec::new()) };
}
/// The thread goes somewhere else instead of continuing with this.
pub fn remember(context: &Context) {
    /// Most threads never come back, and more at once than this make no sense.
    const MOST: usize = 16;
    let Some(reported) = super::left_from() else { return };
    LEFT.with_borrow_mut(|left| {
        if left.len() == MOST {
            left.remove(0);
        }
        left.push((reported, Box::new(*context)));
    });
}
/// What `GetThreadContext` reports as the place of a thread that is in one of our functions.
#[unsafe(naked)]
pub unsafe extern "win64" fn way_back() {
    naked_asm!("mov rcx, rsp", "and rsp, -16", "sub rsp, 0x20", "call {come_back}", come_back = sym come_back)
}
unsafe extern "win64" fn come_back(sp: u64) -> ! {
    let found = LEFT.with_borrow_mut(|left| {
        let at = left.iter().rposition(|(reported, _)| *reported == sp)?;
        left.drain(at..).next()
    });
    let Some((_, context)) = found else {
        eprintln!("suttung: a thread goes back into a function that it has not left, rsp {sp:#x}");
        std::process::exit(crate::EXIT_LOADER_ERROR)
    };
    // This function never ends, so its own copy goes on the stack.
    let context = *context;
    crate::exceptions::resume(&context)
}
