//! Local pipes use Unix sockets. A server keeps its listener between connections.
//!
//! Sockets carry bytes, so in a pipe for messages each one starts with its length.
use super::files::Overlapped;
use super::{fail, str_a, str_w, to_fd, Bool, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_HANDLE};
use super::{ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, INVALID_HANDLE};
use crate::modules::{api, Handle};
use crate::{sync, thread};
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

api! {
    CreateNamedPipeA CreateNamedPipeW ConnectNamedPipe DisconnectNamedPipe PeekNamedPipe WaitNamedPipeA WaitNamedPipeW
    SetNamedPipeHandleState TransactNamedPipe
}

const ERROR_PIPE_BUSY: u32 = 231;
const ERROR_PIPE_NOT_CONNECTED: u32 = 233;
const ERROR_PIPE_CONNECTED: u32 = 535;
pub const ERROR_BROKEN_PIPE: u32 = 109;
const ERROR_MORE_DATA: u32 = 234;
const READ_MESSAGES: u32 = 2;
const FOR_MESSAGES: u32 = 4;
const PENDING: usize = 0x103;
const CANCELLED: usize = 0xc000_0120;
const STATUS_BUFFER_OVERFLOW: usize = 0x8000_0005;

struct Server {
    listener: UnixListener,
    path: PathBuf,
    _lock: File,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(self.path.with_extension("ready"));
    }
}

#[derive(Default)]
struct State {
    stream: Option<Arc<UnixStream>>,
    pending: usize,
}
pub struct Pipe {
    server: Option<Server>,
    state: Mutex<State>,
    access: u32,
    /// The pipe carries messages. Both ends agree about this.
    has_messages: bool,
    /// Reading stops at the end of a message, even if there is room for more.
    reads_messages: AtomicBool,
    /// How much of the current message has not been read. Whoever reads holds this.
    rest: Mutex<usize>,
}

pub fn is_pipe(name: &str) -> bool {
    name.get(..9).is_some_and(|p| p.eq_ignore_ascii_case(r"\\.\pipe\"))
}
fn path(name: &str) -> Result<PathBuf, u32> {
    extern "C" { fn geteuid() -> u32; }
    if !is_pipe(name) || name.len() == 9 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Keep the path short enough for sockaddr_un and never use a guest name as a host path.
    let uid = unsafe { geteuid() };
    let dir = PathBuf::from(format!("/tmp/suttung-pipes-{uid}"));
    let _ = fs::DirBuilder::new().mode(0o700).create(&dir);
    let meta = dir.symlink_metadata().map_err(|_| ERROR_ACCESS_DENIED)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mut hash = DefaultHasher::new();
    std::env::var_os("HOME").hash(&mut hash);
    name.to_lowercase().hash(&mut hash);
    Ok(dir.join(format!("{:016x}", hash.finish())))
}

fn handle(pipe: Pipe) -> Handle {
    sync::create(None, sync::Kind::Other(Arc::new(pipe)))
}
// Publish the permitted client access atomically. Only one client can remove the ready file.
fn publish(path: &std::path::Path, access: u32, has_messages: bool) -> std::io::Result<()> {
    let temp = path.with_extension("new");
    fs::write(&temp, [access as u8, has_messages as u8])?;
    fs::rename(temp, path.with_extension("ready"))
}
fn listen(name: &str, open: u32, mode: u32, instances: u32) -> Result<Handle, u32> {
    if open & 3 == 0 || !(1..=255).contains(&instances) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    const NEVER_WAITS: u32 = 1;
    if mode & NEVER_WAITS != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let has_messages = mode & FOR_MESSAGES != 0;
    if mode & READ_MESSAGES != 0 && !has_messages {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let path = path(name)?;
    // A process can exit without running destructors. Only the lock owner may clear a stale socket.
    let lock = File::options().create(true).write(true).truncate(false).open(path.with_extension("lock"))
        .map_err(|_| ERROR_ACCESS_DENIED)?;
    lock.try_lock().map_err(|_| ERROR_PIPE_BUSY)?;
    let _ = fs::remove_file(path.with_extension("ready"));
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|_| ERROR_ACCESS_DENIED)?;
    listener.set_nonblocking(true).map_err(|_| ERROR_ACCESS_DENIED)?;
    let server = Server { listener, path, _lock: lock };
    publish(&server.path, open & 3, has_messages).map_err(|_| ERROR_ACCESS_DENIED)?;
    let server = Some(server);
    let reads_messages = AtomicBool::new(mode & READ_MESSAGES != 0);
    Ok(handle(Pipe { server, state: Mutex::default(), access: open & 3, has_messages, reads_messages, rest: Mutex::new(0) }))
}
unsafe extern "win64" fn CreateNamedPipeA(
    name: *const i8, open: u32, mode: u32, instances: u32, _out: u32, _in: u32, _timeout: u32, _security: usize,
) -> Handle {
    if name.is_null() { return fail(ERROR_INVALID_PARAMETER, INVALID_HANDLE) }
    listen(&str_a(name), open, mode, instances).unwrap_or_else(|e| fail(e, INVALID_HANDLE))
}
unsafe extern "win64" fn CreateNamedPipeW(
    name: *const u16, open: u32, mode: u32, instances: u32, _out: u32, _in: u32, _timeout: u32, _security: usize,
) -> Handle {
    if name.is_null() { return fail(ERROR_INVALID_PARAMETER, INVALID_HANDLE) }
    listen(&str_w(name), open, mode, instances).unwrap_or_else(|e| fail(e, INVALID_HANDLE))
}
pub fn open(name: &str, read: bool, write: bool) -> Handle {
    let path = match path(name) { Ok(p) => p, Err(e) => return fail(e, INVALID_HANDLE) };
    if !path.exists() { return fail(ERROR_FILE_NOT_FOUND, INVALID_HANDLE) }
    let ready = path.with_extension("ready");
    let Ok(mode) = fs::read(&ready) else { return fail(ERROR_PIPE_BUSY, INVALID_HANDLE) };
    let &[access, has_messages] = &mode[..] else { return fail(ERROR_PIPE_BUSY, INVALID_HANDLE) };
    if (read && access & 2 == 0) || (write && access & 1 == 0) {
        return fail(ERROR_ACCESS_DENIED, INVALID_HANDLE);
    }
    if fs::remove_file(ready).is_err() { return fail(ERROR_PIPE_BUSY, INVALID_HANDLE) }
    let Ok(stream) = UnixStream::connect(&path) else { return fail(ERROR_FILE_NOT_FOUND, INVALID_HANDLE) };
    let state = State { stream: Some(Arc::new(stream)), pending: 0 };
    handle(Pipe {
        server: None,
        state: Mutex::new(state),
        access: read as u32 | (write as u32) << 1,
        has_messages: has_messages != 0,
        reads_messages: AtomicBool::new(false), // until the program asks for it
        rest: Mutex::new(0),
    })
}

fn wait(name: &str, timeout: u32) -> Bool {
    let path = match path(name) { Ok(p) => p, Err(e) => return fail(e, 0) };
    let _blocking = thread::Blocking::enter();
    let deadline = sync::deadline(if timeout == 0 { 50 } else { timeout });
    loop {
        if !path.exists() { return fail(ERROR_FILE_NOT_FOUND, 0) }
        if path.with_extension("ready").exists() { return 1 }
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) { return fail(121, 0) }
        std::thread::sleep(Duration::from_millis(1));
    }
}
unsafe extern "win64" fn WaitNamedPipeA(name: *const i8, timeout: u32) -> Bool {
    if name.is_null() { return fail(ERROR_INVALID_PARAMETER, 0) }
    wait(&str_a(name), timeout)
}
unsafe extern "win64" fn WaitNamedPipeW(name: *const u16, timeout: u32) -> Bool {
    if name.is_null() { return fail(ERROR_INVALID_PARAMETER, 0) }
    wait(&str_w(name), timeout)
}

fn accept(server: &Server, state: &mut State) -> Result<bool, u32> {
    match server.listener.accept() {
        Ok((stream, _)) => {
            // It takes over from the listener that it never waits, but reading has to.
            stream.set_nonblocking(false).map_err(|_| ERROR_PIPE_NOT_CONNECTED)?;
            state.stream = Some(Arc::new(stream));
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(false),
        _ => Err(ERROR_PIPE_NOT_CONNECTED),
    }
}

unsafe fn complete(o: *mut Overlapped, status: usize, count: usize) {
    Overlapped::set_count(o, count);
    let event = Overlapped::event(o);
    Overlapped::set_status(o, status);
    if event != 0 {
        sync::set_event(event, true);
    }
}
unsafe extern "win64" fn ConnectNamedPipe(h: Handle, o: *mut Overlapped) -> Bool {
    let Some(pipe) = sync::other::<Pipe>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some(server) = &pipe.server else { return fail(ERROR_INVALID_HANDLE, 0) };
    let _blocking = thread::Blocking::enter();
    let mut state = pipe.state.lock().unwrap();
    if state.pending != 0 {
        return fail(ERROR_PIPE_BUSY, 0);
    }
    if state.stream.is_some() {
        return fail(ERROR_PIPE_CONNECTED, 0);
    }
    match accept(server, &mut state) {
        Ok(true) => return fail(ERROR_PIPE_CONNECTED, 0),
        Err(e) => return fail(e, 0),
        Ok(false) => {}
    }
    if o.is_null() {
        loop {
            drop(state);
            std::thread::sleep(Duration::from_millis(5));
            state = pipe.state.lock().unwrap();
            match accept(server, &mut state) {
                Ok(false) => continue,
                Ok(true) => return 1,
                Err(e) => return fail(e, 0),
            }
        }
    }
    if Overlapped::event(o) != 0 {
        sync::set_event(Overlapped::event(o), false);
    }
    Overlapped::set_status(o, PENDING);
    state.pending = o as usize;
    let pending = state.pending;
    let weak = Arc::downgrade(&pipe);
    // The pipe lock serializes cancellation with the last write to the caller's OVERLAPPED.
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(5));
        let Some(pipe) = weak.upgrade() else { break };
        let mut state = pipe.state.lock().unwrap();
        if state.pending != pending {
            break;
        }
        let status = match accept(pipe.server.as_ref().unwrap(), &mut state) {
            Ok(false) => continue,
            Ok(true) => 0,
            Err(_) => CANCELLED,
        };
        state.pending = 0;
        complete(pending as *mut Overlapped, status, 0);
        break;
    });
    fail(997, 0)
}
pub unsafe fn cancel(h: Handle, o: usize) -> bool {
    let Some(pipe) = sync::other::<Pipe>(h) else { return false };
    let mut state = pipe.state.lock().unwrap();
    if state.pending == 0 || (o != 0 && state.pending != o) {
        return false;
    }
    let pending = std::mem::take(&mut state.pending);
    complete(pending as *mut Overlapped, CANCELLED, 0);
    true
}
pub unsafe fn result(pipe: Arc<Pipe>, o: *const Overlapped, done: *mut u32, ms: u32) -> Bool {
    if o.is_null() || done.is_null() { return fail(ERROR_INVALID_PARAMETER, 0) }
    let _blocking = thread::Blocking::enter();
    let deadline = sync::deadline(ms);
    loop {
        let state = pipe.state.lock().unwrap();
        if state.pending != o as usize {
            *done = Overlapped::count(o) as u32;
            return match Overlapped::status(o) {
                CANCELLED => fail(995, 0),
                STATUS_BUFFER_OVERFLOW => fail(ERROR_MORE_DATA, 0),
                _ => 1,
            };
        }
        drop(state);
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            return fail(if ms == 0 { 996 } else { 258 }, 0);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
unsafe extern "win64" fn DisconnectNamedPipe(h: Handle) -> Bool {
    let Some(pipe) = sync::other::<Pipe>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some(server) = &pipe.server else { return fail(ERROR_INVALID_HANDLE, 0) };
    let Some(stream) = pipe.state.lock().unwrap().stream.take() else { return fail(ERROR_PIPE_NOT_CONNECTED, 0) };
    let _ = stream.shutdown(std::net::Shutdown::Both);
    *pipe.rest.lock().unwrap() = 0;
    if publish(&server.path, pipe.access, pipe.has_messages).is_err() { return fail(ERROR_ACCESS_DENIED, 0) }
    1
}

pub unsafe fn transfer(pipe: Arc<Pipe>, buf: *mut u8, n: u32, done: *mut u32, o: *mut Overlapped, write: bool) -> Bool {
    let _blocking = thread::Blocking::enter();
    if !done.is_null() { *done = 0 }
    if pipe.access & (if write { 2 } else { 1 }) == 0 { return fail(ERROR_ACCESS_DENIED, 0) }
    let Some(stream) = pipe.state.lock().unwrap().stream.clone() else { return fail(ERROR_PIPE_NOT_CONNECTED, 0) };
    let mut has_more = false;
    let count = if n == 0 && !(write && pipe.has_messages) {
        0
    } else if write {
        let is_sent = !pipe.has_messages || (&*stream).write_all(&n.to_le_bytes()).is_ok();
        if !is_sent || (&*stream).write_all(std::slice::from_raw_parts(buf, n as usize)).is_err() {
            return fail(ERROR_BROKEN_PIPE, 0);
        }
        n
    } else if pipe.has_messages {
        let mut rest = pipe.rest.lock().unwrap();
        let mut size = [0; 4];
        if *rest == 0 {
            if (&*stream).read_exact(&mut size).is_err() { return fail(ERROR_BROKEN_PIPE, 0) }
            *rest = u32::from_le_bytes(size) as usize;
        }
        let part = std::slice::from_raw_parts_mut(buf, rest.min(n as usize));
        if (&*stream).read_exact(part).is_err() { return fail(ERROR_BROKEN_PIPE, 0) }
        *rest -= part.len();
        has_more = *rest > 0 && pipe.reads_messages.load(SeqCst);
        part.len() as u32
    } else {
        match (&*stream).read(std::slice::from_raw_parts_mut(buf, n as usize)) {
            Ok(0) | Err(_) => return fail(ERROR_BROKEN_PIPE, 0),
            Ok(got) => got as u32,
        }
    };
    if !done.is_null() { *done = count }
    if has_more {
        if !o.is_null() { complete(o, STATUS_BUFFER_OVERFLOW, count as usize) }
        return fail(ERROR_MORE_DATA, 0);
    }
    if !o.is_null() { complete(o, 0, count as usize) }
    1
}
unsafe extern "win64" fn SetNamedPipeHandleState(h: Handle, mode: *const u32, _collect: *const u32, _wait: *const u32) -> Bool {
    let Some(pipe) = sync::other::<Pipe>(h) else {
        return if to_fd(h).is_some() { 1 } else { fail(ERROR_INVALID_HANDLE, 0) };
    };
    if let Some(mode) = mode.as_ref() {
        if mode & !READ_MESSAGES != 0 { return fail(ERROR_NOT_SUPPORTED, 0) }
        if mode & READ_MESSAGES != 0 && !pipe.has_messages { return fail(ERROR_INVALID_PARAMETER, 0) }
        pipe.reads_messages.store(mode & READ_MESSAGES != 0, SeqCst);
    }
    1
}
/// Sends a message and waits for the answer.
unsafe extern "win64" fn TransactNamedPipe(
    h: Handle, message: *mut u8, len: u32, out: *mut u8, room: u32, done: *mut u32, o: *mut Overlapped,
) -> Bool {
    let Some(pipe) = sync::other::<Pipe>(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    if !pipe.has_messages || !pipe.reads_messages.load(SeqCst) {
        const ERROR_BAD_PIPE: u32 = 230;
        return fail(ERROR_BAD_PIPE, 0);
    }
    let null = std::ptr::null_mut();
    if transfer(pipe.clone(), message, len, std::ptr::null_mut(), null, true) == 0 {
        return 0;
    }
    transfer(pipe, out, room, done, o, false)
}
unsafe extern "win64" fn PeekNamedPipe(
    h: Handle, out: *mut u8, room: u32, read: *mut u32, available: *mut u32, left: *mut u32,
) -> Bool {
    extern "C" {
        fn ioctl(fd: i32, request: usize, ...) -> i32;
        fn recv(fd: i32, buf: *mut u8, len: usize, flags: i32) -> isize;
    }
    const FIONREAD: usize = 0x4004_667f;
    const MSG_PEEK: i32 = 2;
    const MSG_DONTWAIT: i32 = 0x80;
    // Keeps the stream open for as long as its descriptor is used.
    let stream;
    // Of a pipe for messages, only the current message is seen.
    let mut rest = None;
    let fd = if let Some(pipe) = sync::other::<Pipe>(h) {
        if pipe.access & 1 == 0 { return fail(ERROR_ACCESS_DENIED, 0) }
        stream = pipe.state.lock().unwrap().stream.clone();
        let Some(stream) = &stream else { return fail(ERROR_PIPE_NOT_CONNECTED, 0) };
        if pipe.has_messages {
            // Another thread that waits for a message has the lock, so there is none.
            rest = Some(pipe.rest.try_lock().map_or(0, |r| *r));
        }
        stream.as_raw_fd()
    } else {
        // An end of CreatePipe.
        let Some(fd) = to_fd(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
        fd
    };
    let mut n = 0u32;
    if ioctl(fd, FIONREAD, &mut n) != 0 { return fail(ERROR_INVALID_HANDLE, 0) }
    if n == 0 && rest.is_none() {
        const POLLIN: i16 = 1;
        const POLLHUP: i16 = 0x10;
        #[repr(C)]
        struct Poll { fd: i32, events: i16, ready: i16 }
        extern "C" { fn poll(list: *mut Poll, count: u32, ms: i32) -> i32; }
        // Without an event to wait for, macOS does not tell that the other end is closed.
        let mut end = Poll { fd, events: POLLIN, ready: 0 };
        if poll(&mut end, 1, 0) > 0 && end.ready & POLLHUP != 0 { return fail(ERROR_BROKEN_PIPE, 0) }
    }
    let mut count = 0;
    let mut remains = 0;
    if let Some(mut len) = rest {
        const LENGTH: usize = 4;
        let mut data = vec![0; n as usize];
        let seen = recv(fd, data.as_mut_ptr(), data.len(), MSG_PEEK | MSG_DONTWAIT);
        data.truncate(seen.max(0) as usize);
        if len == 0 && data.len() >= LENGTH {
            len = u32::from_le_bytes(data[..LENGTH].try_into().unwrap()) as usize;
            data.drain(..LENGTH);
        }
        data.truncate(len);
        n = data.len() as u32;
        if !out.is_null() {
            count = room.min(n);
            std::ptr::copy_nonoverlapping(data.as_ptr(), out, count as usize);
        }
        remains = len as u32 - count;
    } else if !out.is_null() && room.min(n) > 0 {
        count = recv(fd, out, room.min(n) as usize, MSG_PEEK | MSG_DONTWAIT).max(0) as u32;
    }
    if !read.is_null() { *read = count }
    if !available.is_null() { *available = n }
    if !left.is_null() { *left = remains }
    1
}
