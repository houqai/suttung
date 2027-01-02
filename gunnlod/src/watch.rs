//! Protects the Mac while we look for a shader that never ends. A graphics card that hangs also stops the window
//! server, and macOS restarts that after 40 seconds together with all programs of the user.
//!
//! `GUNNLOD_WATCH=<folder>` sends off each pass and each dispatch on its own, writes the sources of all shaders into
//! the folder, and ends the process when commands run for longer than `GUNNLOD_WATCH_MS`, or when it needs more memory
//! than `GUNNLOD_WATCH_MB`. This is slow, and only for debugging.
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::metal::{self, Id, Obj};

struct Sent {
    commands: Obj,
    what: Vec<String>,
    /// Events that the commands wait for. As long as one is missing, the graphics card does nothing for them.
    waits: Vec<(Obj, u64)>,
    /// The buffers of shaders: the index in Metal, the buffer, the offset and the size.
    buffers: Vec<(usize, Obj, usize, usize)>,
    since: Instant,
}
static SENT: Mutex<VecDeque<Sent>> = Mutex::new(VecDeque::new());
thread_local! {
    static WHAT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static BUFFERS: RefCell<Vec<(usize, Obj, usize, usize)>> = const { RefCell::new(Vec::new()) };
    static WAITS: RefCell<Vec<(Obj, u64)>> = const { RefCell::new(Vec::new()) };
}

fn folder() -> Option<&'static PathBuf> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let folder = PathBuf::from(std::env::var_os("GUNNLOD_WATCH")?);
        let number = |name: &str, usual| std::env::var(name).ok().and_then(|n| n.parse().ok()).unwrap_or(usual);
        let (most, memory) = (number("GUNNLOD_WATCH_MS", 2000), number("GUNNLOD_WATCH_MB", 5500));
        std::thread::spawn(move || look(Duration::from_millis(most), memory << 20));
        Some(folder)
    }).as_ref()
}
pub fn is_on() -> bool {
    folder().is_some()
}
/// `GUNNLOD_PASSES=1` prints what the passes of one frame out of 300 do, and how much each draws.
pub fn lists_passes() -> bool {
    static IS_ON: OnceLock<bool> = OnceLock::new();
    *IS_ON.get_or_init(|| std::env::var_os("GUNNLOD_PASSES").is_some())
}
static FRAME: AtomicU32 = AtomicU32::new(0);
static PASS: Mutex<Option<(String, u32)>> = Mutex::new(None);
fn finish_pass(draws: u32) {
    if let Some((name, before)) = PASS.lock().unwrap().take() {
        eprintln!("gunnlod: pass with {} draws: {name}", draws.wrapping_sub(before));
    }
}
/// A pass begins. `draws` counts all drawing so far.
pub fn pass(name: &str, draws: u32) {
    const EVERY: u32 = 300;
    if lists_passes() && FRAME.load(Relaxed) % EVERY == 0 {
        finish_pass(draws);
        *PASS.lock().unwrap() = Some((name.to_owned(), draws));
    }
}
pub fn frame(draws: u32) {
    if lists_passes() {
        finish_pass(draws);
        let frame = FRAME.fetch_add(1, Relaxed);
        if frame % 300 == 299 {
            eprintln!("gunnlod: the passes of a frame:");
        }
    }
}
/// Keeps the source of a shader, under the name that `note` uses.
pub fn keep(function: Id, source: &str) {
    if let Some(folder) = folder() {
        let _ = std::fs::write(folder.join(format!("{:x}.metal", function as usize)), source);
    }
}
/// Tells what the next commands do.
pub fn note(what: impl FnOnce() -> String) {
    if is_on() {
        WHAT.with_borrow_mut(|all| all.push(what()));
    }
}
/// The next commands use this buffer.
pub fn uses(index: usize, buffer: Id, offset: usize, len: usize) {
    if is_on() {
        note(|| format!("[{index}]={:x}+{offset:x}:{len:x}", buffer as usize));
        BUFFERS.with_borrow_mut(|all| all.extend(Obj::retain(buffer).map(|b| (index, b, offset, len))));
    }
}
/// The next commands wait until the event has this value.
pub fn waits(event: Id, value: u64) {
    if is_on() {
        WAITS.with_borrow_mut(|all| all.extend(Obj::retain(event).map(|event| (event, value))));
    }
}
/// Called right before commands are sent off.
pub fn sent(commands: Id) {
    if is_on() {
        let Some(commands) = Obj::retain(commands) else { return };
        let (what, waits) = (WHAT.take(), WAITS.take());
        let buffers = BUFFERS.take();
        SENT.lock().unwrap().push_back(Sent { commands, what, waits, buffers, since: Instant::now() });
    }
}

fn look(most: Duration, memory: u64) {
    const COMPLETED: usize = 4;
    const ERROR: usize = 5;
    extern "C" {
        fn getpid() -> i32;
        fn kill(process: i32, signal: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    // The time that something was completed the last time. Before that the oldest commands may not have run.
    let mut last = Instant::now();
    let mut done: VecDeque<String> = VecDeque::new();
    loop {
        std::thread::sleep(Duration::from_millis(20));
        let mut sent = SENT.lock().unwrap();
        let before = sent.len();
        sent.retain(|s| {
            let status = msg!(s.commands.0, "status"; usize);
            if status == ERROR {
                eprintln!("gunnlod: failed: {}: {}", s.what.join(" "), metal::error(msg!(s.commands.0, "error"; Id)));
            }
            let is_done = status == COMPLETED || status == ERROR;
            if is_done {
                done.push_back(s.what.join(" "));
                if done.len() > 400 { done.pop_front(); }
            }
            !is_done
        });
        let is_blocked = sent.front().is_none_or(|s| {
            s.waits.iter().any(|(event, value)| msg!(event.0, "signaledValue"; u64) < *value)
        });
        if sent.len() < before || is_blocked {
            if last.elapsed().as_millis() > 300 {
                eprintln!("gunnlod: nothing was completed for {} ms, {} MB", last.elapsed().as_millis(), crate::hud::memory() >> 20);
            }
            last = Instant::now();
        }
        let used = crate::hud::memory();
        let is_stuck = sent.front().is_some_and(|s| s.since.elapsed().min(last.elapsed()) > most);
        if is_stuck || used > memory {
            // End first and talk later is not possible, but this takes no time.
            eprintln!("gunnlod: STOPPED, {} MB, {} command buffers are not done", used >> 20, sent.len());
            done.iter().for_each(|what| eprintln!("gunnlod: done before: {what}"));
            for (i, s) in sent.iter().take(3).enumerate() {
                for (index, buffer, offset, len) in &s.buffers {
                    save(&format!("stuck{i}.{index}.bin"), buffer.0, *offset, *len);
                }
            }
            for s in sent.iter().take(6) {
                let status = msg!(s.commands.0, "status"; usize);
                eprintln!("gunnlod: not done after {} ms, status {status}: {}", s.since.elapsed().as_millis(), s.what.join(" "));
            }
            unsafe { kill(getpid(), SIGKILL) };
        }
    }
}
/// Writes a part of a buffer into the folder, if the processor can see it.
fn save(name: &str, buffer: Id, offset: usize, len: usize) {
    const MOST: usize = 64 << 20;
    let contents = msg!(buffer, "contents"; *const u8);
    let len = len.min(msg!(buffer, "length"; usize).saturating_sub(offset)).min(MOST);
    if let (Some(folder), false) = (folder(), contents.is_null()) {
        let _ = std::fs::write(folder.join(name), unsafe { std::slice::from_raw_parts(contents.add(offset), len) });
    }
}
