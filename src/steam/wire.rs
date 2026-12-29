//! Connects the real steamclient64.dll of Windows with the Steam that runs on this Mac.
//!
//! In contrast to the bridge, nothing in that library is changed: its own code runs, and only the way
//! to the other process differs. In Windows, that is a small shared memory with three names, where
//! the library asks for a connection and gets two pipes and an event. In macOS, Steam listens on a
//! local port. What goes over both is the same: messages with their length in front. So this file
//! plays the part of the shared memory, and passes the messages on without looking into them.
//! All answers come from Steam itself.
//!
//! Both sides must have the same version, since only the messages of one version fit together.
use crate::kernel32::{files, to_handle};
use crate::modules::Handle;
use crate::sync::{self, Kind};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpStream};
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Where Steam for macOS listens.
const PORT: u16 = 57343;
/// The names of the three objects start with this.
const NAME: &str = "Steam3Master_SharedMem";
/// How long the library waits for each step.
const PATIENCE: Duration = Duration::from_secs(5);

/// The library cannot work without these, which come with it.
pub const COMPANIONS: [&str; 2] = ["tier0_s64.dll", "vstdlib_s64.dll"];

/// The shared memory. The library leaves the handles to us, because it cannot open the process with
/// the number that we give.
#[repr(C)]
struct Desk {
    in_use: AtomicU32,
    /// One of the constants below.
    state: AtomicU32,
    server: AtomicU32,
    client: AtomicU32,
    /// Handles for the client: to read, to write, one that it fills in, and the event for new messages.
    read: AtomicU32,
    write: AtomicU32,
    _send_event: AtomicU32,
    event: AtomicU32,
    has_handles: AtomicU32,
}
const FREE: u32 = 0;
const ASKED: u32 = 1;
const ANSWERED: u32 = 2;
const TAKEN: u32 = 3;
impl Desk {
    fn clear(&self) {
        for n in [&self.in_use, &self.server, &self.client, &self.read, &self.write, &self._send_event, &self.event,
            &self.has_handles, &self.state]
        {
            n.store(FREE, SeqCst);
        }
    }
}

/// Makes the objects that the library looks for. Must come before its own code runs.
pub fn start() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| {
        const READ_WRITE: u32 = 4;
        const FILE_MAP_WRITE: u32 = 2;
        const SIZE: usize = 0x400;
        let event = |what: &str, set| sync::create(Some(format!("{NAME}{what}")), Kind::Event { manual: false, set });
        let memory = files::create_mapping(usize::MAX, READ_WRITE, SIZE, Some(format!("{NAME}File")));
        let desk = unsafe { files::MapViewOfFileEx(memory, FILE_MAP_WRITE, 0, 0, 0, 0) };
        if desk == 0 {
            return false;
        }
        let (lock, connect) = (event("Lock", true), event("Connect", false));
        std::thread::spawn(move || serve(unsafe { &*(desk as *const Desk) }, lock, connect));
        true
    })
}
fn wait(event: Handle, ms: u32) {
    let object = sync::objects().get(event);
    sync::wait(object.into_iter().collect(), false, ms);
}
fn serve(desk: &Desk, lock: Handle, connect: Handle) {
    const FOREVER: u32 = u32::MAX;
    loop {
        wait(connect, FOREVER);
        if desk.state.load(SeqCst) != ASKED {
            continue;
        }
        match open() {
            Ok(ends) => {
                desk.read.store(ends[0], SeqCst);
                desk.write.store(ends[1], SeqCst);
                desk.event.store(ends[2], SeqCst);
                desk.has_handles.store(0, SeqCst);
                desk.in_use.store(1, SeqCst);
                desk.state.store(ANSWERED, SeqCst);
                let start = Instant::now();
                while desk.state.load(SeqCst) != TAKEN && start.elapsed() < PATIENCE {
                    wait(connect, 50);
                }
            }
            Err(e) => eprintln!("suttung: cannot connect to Steam: {e}"),
        }
        // The next one can ask.
        desk.clear();
        sync::set_event(lock, true);
    }
}
/// Connects to Steam. Returns the three handles for the library.
fn open() -> io::Result<[u32; 3]> {
    let steam = TcpStream::connect((Ipv4Addr::LOCALHOST, PORT))?;
    steam.set_nodelay(true)?;
    let (to_client, client_reads) = UnixStream::pair()?;
    let (from_client, client_writes) = UnixStream::pair()?;
    let event = sync::new_event(false);
    let (answers, questions) = (steam.try_clone()?, steam);
    std::thread::spawn(move || {
        let _ = pass_answers(&answers, &to_client, event);
        let _ = to_client.shutdown(Shutdown::Both);
        sync::set_event(event, true);
    });
    std::thread::spawn(move || {
        let _ = io::copy(&mut &from_client, &mut &questions);
        let _ = questions.shutdown(Shutdown::Both);
    });
    Ok([to_handle(client_reads.into_raw_fd()), to_handle(client_writes.into_raw_fd()), event].map(|h| h as u32))
}
/// The library waits for the event, so it must be set after each whole message.
fn pass_answers(mut steam: &TcpStream, mut client: &UnixStream, event: Handle) -> io::Result<()> {
    loop {
        let mut len = [0; 4];
        steam.read_exact(&mut len)?;
        client.write_all(&len)?;
        // The library starts to read as soon as there is something. A long message needs that.
        sync::set_event(event, true);
        let expected = u64::from(u32::from_le_bytes(len));
        if io::copy(&mut steam.take(expected), &mut client)? != expected {
            return Ok(());
        }
        sync::set_event(event, true);
    }
}
