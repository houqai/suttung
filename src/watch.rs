//! For looking into problems: with `SUTTUNG_WATCH`, each place in the program is printed that reads
//! the process environment block, the lists of modules, or the headers and exports of our DLLs
//! itself. The pages cannot be read then. A read stops at a fault, gets the page for the time of
//! one instruction, and goes on.
use crate::exceptions::signals::MachineContext;
use crate::kernel32::is_program_code;
use crate::{loader, sys, thread};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::{Mutex, OnceLock};

const PAGE: usize = 0x1000;
const SINGLE_STEP: u64 = 0x100;

struct Area {
    name: String,
    start: usize,
    len: usize,
}
static AREAS: Mutex<Vec<Area>> = Mutex::new(Vec::new());
static SEEN: Mutex<BTreeSet<(usize, usize)>> = Mutex::new(BTreeSet::new());
thread_local! {
    /// The page that this thread may use for one instruction.
    static OPEN: Cell<usize> = const { Cell::new(0) };
}

pub fn is_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SUTTUNG_WATCH").is_some())
}
/// Watches whole pages.
pub fn add(name: &str, start: usize, len: usize) {
    if is_on() {
        AREAS.lock().unwrap().push(Area { name: name.to_owned(), start, len });
        unsafe { sys::mprotect(start as *mut _, len, sys::PROT_NONE) };
    }
}

/// Called for a fault. Returns whether the instruction can be repeated.
pub fn allow(machine: &mut MachineContext) -> bool {
    if !is_on() {
        return false;
    }
    let at = machine.fault_address as usize;
    let areas = AREAS.lock().unwrap();
    let Some(area) = areas.iter().find(|a| (a.start..a.start + a.len).contains(&at)) else { return false };
    let page = at & !(PAGE - 1);
    let from = machine.rip as usize;
    if at != from && is_program_code(from) && SEEN.lock().unwrap().insert((from, at)) {
        let offset = at - area.start;
        eprintln!("{} reads {}+{offset:#x} from {}", thread::current_id(), area.name, loader::describe(from));
    }
    // An instruction may touch two pages. Then this comes twice, and both stay open until its end.
    let more = if area.name.ends_with("code") { sys::PROT_EXEC } else { sys::PROT_WRITE };
    unsafe { sys::mprotect(page as *mut _, PAGE, sys::PROT_READ | more) };
    OPEN.set(page);
    machine.rflags |= SINGLE_STEP;
    true
}
/// Called after a single step. Returns whether it was one of ours.
pub fn close(machine: &mut MachineContext) -> bool {
    let page = OPEN.take();
    if page == 0 {
        return false;
    }
    unsafe { sys::mprotect(page as *mut _, PAGE, sys::PROT_NONE) };
    machine.rflags &= !SINGLE_STEP;
    true
}
