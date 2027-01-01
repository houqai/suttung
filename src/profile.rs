//! For looking into slow programs: with `SUTTUNG_PROFILE`, the places where its threads spend their time are printed
//! every ten seconds. Tools of macOS cannot name the code of Windows programs, and see nothing of 32-bit ones.
use crate::exceptions::signals::MachineContext;
use crate::{loader, sys};
use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

const SIGPROF: c_int = 27;
const ROOM: usize = 1 << 16;
static PLACES: [AtomicUsize; ROOM] = [const { AtomicUsize::new(0) }; ROOM];
static COUNT: AtomicUsize = AtomicUsize::new(0);

pub fn start() {
    if std::env::var_os("SUTTUNG_PROFILE").is_none() {
        return;
    }
    extern "C" {
        fn setitimer(which: c_int, new: *const [i64; 4], old: *mut c_void) -> c_int;
    }
    const PROCESSOR_TIME: c_int = 2;
    const EVERY: i64 = 1000; // microseconds
    sys::set_signal_handler(SIGPROF, on_tick as *const () as usize);
    unsafe { setitimer(PROCESSOR_TIME, &[0, EVERY, 0, EVERY], std::ptr::null_mut()) };
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(10));
        report();
    });
}
unsafe extern "C" fn on_tick(_signal: c_int, _info: usize, context: *const *const MachineContext) {
    const MACHINE_CONTEXT: usize = 6; // its place in ucontext_t
    let at = (**context.add(MACHINE_CONTEXT)).rip as usize;
    PLACES[COUNT.fetch_add(1, SeqCst) % ROOM].store(at, SeqCst);
}
fn report() {
    /// Places that are this close together are mostly the same loop.
    const NEAR: usize = 64;
    let count = COUNT.swap(0, SeqCst).min(ROOM);
    if count == 0 {
        return;
    }
    let mut places: HashMap<usize, usize> = HashMap::new();
    for place in &PLACES[..count] {
        *places.entry(place.load(SeqCst) / NEAR * NEAR).or_default() += 1;
    }
    let mut places: Vec<_> = places.into_iter().collect();
    places.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    eprintln!("suttung: {count} samples");
    for (at, n) in places.iter().take(16) {
        eprintln!("  {:4.1}% {}", *n as f64 * 100.0 / count as f64, loader::describe(*at));
    }
}
