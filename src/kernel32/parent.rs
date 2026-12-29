//! The program of Windows that started this one. Programs such as crash reporters look into the
//! memory of their parent. macOS does not allow that for other processes, so the parent itself
//! answers: it gives each child one end of a socket, and a thread waits at the other end.
//!
//! First it tells who it is: four numbers and the path. Then each request is an address and a
//! length. The answer is a byte, which is 1 if the memory follows.
use super::files::fcntl;
use super::process::accessible;
use crate::modules::Handle;
use crate::sync::{self, Kind};
use crate::{loader, sys, thread};
use std::io::{Read, Result, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{parent_id, CommandExt};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

const VARIABLE: &str = "SUTTUNG_PARENT";
/// Longer memory is read in parts, so that nobody has to trust a length.
const MOST: usize = 0x1_0000;
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;

/// The main module, as programs ask for it.
pub struct Parent {
    pub id: u32,
    /// A FILETIME.
    pub started: u64,
    /// Where the program is, its size and its entry point.
    pub module: [usize; 3],
    pub path: String,
    stream: Mutex<UnixStream>,
}
static PARENT: OnceLock<Option<Parent>> = OnceLock::new();

/// None if macOS or Steam has started this program, or if the parent has ended.
pub fn get() -> Option<&'static Parent> {
    // Orphans get another parent.
    PARENT.get()?.as_ref().filter(|p| p.id == parent_id())
}
/// Must run before there are other threads, and before anything else looks at the environment.
pub fn init() {
    let Some(value) = std::env::var_os(VARIABLE) else { return };
    std::env::remove_var(VARIABLE);
    let Some(fd) = value.to_str().and_then(|v| v.parse::<i32>().ok()) else { return };
    // Only the first process gets it, not those that it starts.
    if unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) } != 0 {
        return;
    }
    let stream = UnixStream::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let _ = PARENT.set(greet(stream).ok());
}
fn number(stream: &mut UnixStream) -> Result<u64> {
    let mut bytes = [0; 8];
    stream.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}
fn greet(mut stream: UnixStream) -> Result<Parent> {
    let started = number(&mut stream)?;
    let module = [number(&mut stream)? as usize, number(&mut stream)? as usize, number(&mut stream)? as usize];
    let mut path = vec![0; (number(&mut stream)? as usize).min(MOST)];
    stream.read_exact(&mut path)?;
    let path = String::from_utf8_lossy(&path).into_owned();
    Ok(Parent { id: parent_id(), started, module, path, stream: Mutex::new(stream) })
}

impl Parent {
    pub fn name(&self) -> &str {
        self.path.rsplit('\\').next().unwrap_or("")
    }
    pub fn read(&self, at: usize, out: &mut [u8]) -> bool {
        let _blocking = thread::Blocking::enter();
        let mut stream = self.stream.lock().unwrap();
        let mut at = at as u64;
        out.chunks_mut(MOST).all(|part| {
            let request = [at, part.len() as u64].map(u64::to_le_bytes).concat();
            at = at.wrapping_add(part.len() as u64);
            let mut answer = [0];
            let is_there = stream.write_all(&request).and_then(|_| stream.read_exact(&mut answer)).is_ok();
            is_there && answer[0] == 1 && stream.read_exact(part).is_ok()
        })
    }
}

/// Lets a program that is about to start look into this one. The result must live until it runs.
pub fn offer(command: &mut Command) -> Result<UnixStream> {
    let (ours, theirs) = UnixStream::pair()?;
    let fd = theirs.as_raw_fd();
    command.env(VARIABLE, fd.to_string());
    unsafe {
        command.pre_exec(move || match fcntl(fd, F_SETFD, 0) {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        });
    }
    // Ends with an error as soon as the child has ended.
    std::thread::spawn(move || answer(ours));
    Ok(theirs)
}
fn answer(mut stream: UnixStream) -> Result<()> {
    let program = loader::program();
    let path = loader::path_of(0).unwrap_or_default();
    let numbers = [super::process::start_time(), program.image.base as u64, program.image.size as u64, program.entry() as u64];
    let mut greeting = numbers.map(u64::to_le_bytes).concat();
    greeting.extend((path.len() as u64).to_le_bytes());
    greeting.extend(path.bytes());
    stream.write_all(&greeting)?;
    loop {
        let (at, len) = (number(&mut stream)? as usize, number(&mut stream)? as usize);
        let mut data = vec![0; len.min(MOST) + 1];
        // The program goes on meanwhile and may free the memory, so macOS does the copying.
        let is_read = len <= MOST && accessible(at, len, sys::PROT_READ) && sys::read_memory(at, &mut data[1..]);
        data[0] = is_read as u8;
        stream.write_all(if is_read { &data } else { &data[..1] })?;
    }
}

// --- As an object of Windows ---

struct Process;

pub fn open() -> Handle {
    sync::create(None, Kind::Other(Arc::new(Process)))
}
/// The parent, if the handle stands for it.
pub fn by_handle(process: Handle) -> Option<&'static Parent> {
    sync::other::<Process>(process)?;
    get()
}

/// What lists of processes show.
pub struct Entry {
    pub id: u32,
    pub parent: u32,
    pub name: String,
}
/// This process and the one that started it. No other one is visible.
pub fn processes() -> Vec<Entry> {
    let path = loader::path_of(0).unwrap_or_default();
    let name = path.rsplit('\\').next().unwrap_or("").to_owned();
    let mut all = vec![Entry { id: std::process::id(), parent: parent_id(), name }];
    all.extend(get().map(|p| Entry { id: p.id, parent: 0, name: p.name().to_owned() }));
    all
}
