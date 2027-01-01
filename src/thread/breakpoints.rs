//! Breakpoints of the processor: the debug registers in the context of a thread.
//!
//! Rosetta knows those that stop before an instruction, but it only looks where a jump or a call leads to. So they work
//! at the start of a function, and not in the middle of a row of instructions. It ends the whole process if it gets one
//! that stops at reads or writes, so these never reach it. It also ignores the flag that lets a thread pass the
//! breakpoint where it has just stopped, see `next`.
use super::{next, Control, CONTROL};
use crate::exceptions::signals::MachineContext;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::Arc;

/// The flag in EFLAGS that lets a thread pass a breakpoint.
const RESUME: u32 = 0x1_0000;
/// The bit in DR6 for a single step.
const WAS_STEP: u64 = 0x4000;

/// The debug registers of a thread: DR0 to DR3, DR6 and DR7.
#[derive(Default)]
pub struct Breakpoints {
    places: [AtomicU64; 4],
    status: AtomicU64,
    control: AtomicU64,
    /// The thread may pass the breakpoint at this address once.
    passes: AtomicU64,
}
fn is_enabled(control: u64, i: usize) -> bool {
    control >> (i * 2) & 3 != 0
}
impl Breakpoints {
    pub fn read(&self) -> [u64; 6] {
        let [a, b, c, d] = self.places.each_ref().map(|p| p.load(SeqCst));
        [a, b, c, d, self.status.load(SeqCst), self.control.load(SeqCst)]
    }
    /// Returns false for those that stop at reads and writes. Call `apply` afterwards.
    pub fn write(&self, new: [u64; 6]) -> bool {
        let [places @ .., status, control] = new;
        let is_other_kind = |i: usize| is_enabled(control, i) && control >> (16 + i * 4) & 15 != 0;
        if (0..4).any(is_other_kind) {
            gunnlod::once("breakpoints of the processor for reads and writes are not supported".into());
            return false;
        }
        for (to, place) in self.places.iter().zip(places) {
            to.store(place, SeqCst);
        }
        self.status.store(status, SeqCst);
        self.control.store(control, SeqCst);
        true
    }
    /// Gives them to the processor. `pthread` is 0 for a thread that has not started.
    pub fn apply(&self, pthread: usize) {
        extern "C" {
            fn pthread_mach_thread_np(pthread: *mut c_void) -> u32;
            fn thread_set_state(thread: u32, kind: i32, state: *const u64, words: u32) -> i32;
        }
        const DEBUG_STATE_64: i32 = 11;
        if pthread == 0 {
            return;
        }
        let [places @ .., _, control] = self.read();
        let mut state = [0; 8];
        for i in (0..4).filter(|i| is_enabled(control, *i)) {
            state[i] = places[i];
            state[7] |= 1 << (i * 2);
        }
        unsafe { thread_set_state(pthread_mach_thread_np(pthread as *mut c_void), DEBUG_STATE_64, state.as_ptr(), 16) };
    }
    /// The thread continues at `ip` with these flags.
    pub fn note_flags(&self, ip: u64, eflags: u32) {
        if eflags & RESUME != 0 && self.at(ip).is_some() {
            self.passes.store(ip, SeqCst);
        }
    }
    fn at(&self, address: u64) -> Option<usize> {
        let control = self.control.load(SeqCst);
        (0..4).find(|i| is_enabled(control, *i) && self.places[*i].load(SeqCst) == address)
    }
}

/// For the signal handler too, which may have interrupted a change of this very place.
fn control() -> Option<Arc<Control>> {
    CONTROL.try_with(|c| c.try_borrow().ok().and_then(|c| c.clone())).ok().flatten()
}
fn pthread() -> usize {
    unsafe { crate::sys::pthread_self() as usize }
}
/// The debug registers of the current thread.
pub fn here() -> [u64; 6] {
    control().map_or([0; 6], |c| c.breakpoints.read())
}
/// Takes those from a context that the program continues with. `flags` has the parts that it consists of.
pub fn continue_with(flags: u32, debug: [u64; 6], ip: u64, eflags: u32) {
    const DEBUG: u32 = 0x10;
    let Some(control) = control() else { return };
    let breakpoints = &control.breakpoints;
    if flags & DEBUG != 0 && debug != breakpoints.read() && breakpoints.write(debug) {
        breakpoints.apply(pthread());
    }
    breakpoints.note_flags(ip, eflags);
}

/// The current thread may pass a breakpoint here, since it has stopped there already.
pub fn let_pass(ip: u64) {
    if let Some(control) = control() {
        control.breakpoints.note_flags(ip, RESUME);
    }
}

/// What to do about a trap.
#[derive(PartialEq)]
pub enum Trap {
    /// It was ours, and the thread goes on.
    Done,
    /// A breakpoint or a step that the program wants to see.
    Step,
    /// An instruction that is a breakpoint.
    Other,
}
/// Called by the signal handler for each trap.
pub fn on_trap(machine: &mut MachineContext) -> Trap {
    const INSTRUCTION: u16 = 3;
    let Some(control) = control() else { return Trap::Other };
    let breakpoints = &control.breakpoints;
    let Some(i) = breakpoints.at(machine.rip) else {
        if machine.trap() != INSTRUCTION {
            breakpoints.status.store(WAS_STEP, SeqCst);
        }
        return Trap::Other;
    };
    if breakpoints.passes.swap(0, SeqCst) == machine.rip {
        let mut here = machine.here();
        if unsafe { next::pass(&mut here) } {
            machine.go(&here);
        } else {
            gunnlod::once(format!("a breakpoint of the processor at {:#x} cannot be passed, so it is gone", machine.rip));
            breakpoints.control.fetch_and(!(3 << (i * 2)), SeqCst);
            breakpoints.apply(pthread());
        }
        return Trap::Done;
    }
    breakpoints.status.store(1 << i, SeqCst);
    Trap::Step
}
