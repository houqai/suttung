//! Windows sockets on top of those of macOS.
//!
//! The sockets of macOS never wait. When a program wants to wait, `Socket::until` does it, so that
//! timeouts, closing in another thread and suspending work as on Windows. What goes on in the
//! background belongs to one thread, see `watch`: operations with an OVERLAPPED that cannot be done
//! at once, and the events that a program has selected with WSAEventSelect or WSAAsyncSelect.
use super::bsd::*;
use crate::kernel32::files::Overlapped;
use crate::kernel32::{fail, pool};
use crate::modules::Handle;
use crate::sync::{self, Kind};
use crate::thread::{self, Blocking};
use std::collections::VecDeque;
use std::ffi::c_int;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

pub const FD_READ: i32 = 1;
pub const FD_WRITE: i32 = 2;
pub const FD_OOB: i32 = 4;
pub const FD_ACCEPT: i32 = 8;
pub const FD_CONNECT: i32 = 16;
pub const FD_CLOSE: i32 = 32;

const PENDING: usize = 0x103;
const STATUS_CANCELLED: usize = 0xc000_0120;
const ERROR_OPERATION_ABORTED: i32 = 995;
pub const WSA_IO_PENDING: i32 = 997;

/// How long to sleep before looking whether another thread has closed the socket.
const LOOK: Duration = Duration::from_millis(100);

pub struct Socket {
    pub fd: c_int,
    pub kind: i32,
    pub family: i32,
    pub protocol: i32,
    state: Mutex<State>,
}
impl Drop for Socket {
    fn drop(&mut self) {
        unsafe { crate::sys::close(self.fd) };
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Connection {
    None,
    Listening,
    Started,
    Done,
    Failed(i32),
}
/// Who hears of the selected events.
#[derive(Clone, Copy)]
pub enum Listener {
    Event(Handle),
    Window(usize, u32),
}
pub struct State {
    pub waits: bool,
    pub closed: bool,
    pub sending_ended: bool,
    pub connection: Connection,
    pub receive_timeout: u32,
    pub send_timeout: u32,
    /// As the program has set it.
    pub reuses_address: bool,
    /// Whether finished operations are reported to the port even if they did not have to wait.
    pub skips_port: bool,
    pub handle: Handle,

    listener: Option<Listener>,
    selected: i32,
    /// Events that can come. Each comes once, until the program calls the function for it.
    armed: i32,
    happened: i32,
    /// The end of the data only comes once, even if the program reads again after it.
    end_reported: bool,
    errors: [i32; 10],

    receiving: VecDeque<Operation>,
    sending: VecDeque<Operation>,
}

/// What to call when an operation is done: the error, the count, the OVERLAPPED and the flags.
pub type Routine = unsafe extern "win64" fn(u32, u32, *mut Overlapped, u32);

pub enum Work {
    Receive { parts: Vec<Part>, flags: c_int, from: *mut u8, from_len: *mut i32 },
    Send { parts: Vec<Part>, flags: c_int, to: Option<Address>, sent: usize },
    /// AcceptEx: the new socket, the memory for data and the two addresses, and the three sizes.
    Accept { new: Arc<Socket>, out: *mut u8, sizes: [usize; 3], accepted: bool },
    /// ConnectEx, with data to send first.
    Connect { parts: Vec<Part>, sent: usize },
}
pub struct Operation {
    pub work: Work,
    pub overlapped: *mut Overlapped,
    /// The thread that calls it, while it waits.
    pub routine: Option<(Routine, u32)>,
    /// The socket that it is reported for, if it goes on in another one.
    pub owner: Option<Handle>,
}
// The addresses belong to the program, which keeps them valid until the operation ends.
unsafe impl Send for Operation {}

static DONE: Condvar = Condvar::new();
/// Guards the results in all structures of programs.
static RESULTS: Mutex<()> = Mutex::new(());

/// The errors that functions of kernel32 give for those of sockets.
const SYSTEM_ERRORS: [(i32, i32); 6] = [
    (WSAEMSGSIZE, 234),
    (WSAECONNRESET, 64),
    (WSAECONNABORTED, 1236),
    (WSAETIMEDOUT, 121),
    (WSAECONNREFUSED, 1225),
    (WSAESHUTDOWN, 64),
];
pub fn system_error(code: i32) -> u32 {
    SYSTEM_ERRORS.iter().find(|(own, _)| *own == code).map_or(code, |(_, system)| *system) as u32
}
/// Statuses of this kind have the error number in their lower half.
const FROM_ERROR: usize = 0xc007_0000;
fn status_of(code: i32) -> usize {
    match code {
        0 => 0,
        ERROR_OPERATION_ABORTED => STATUS_CANCELLED,
        code => FROM_ERROR | code as usize,
    }
}
fn error_of(status: usize) -> i32 {
    match status {
        0 => 0,
        STATUS_CANCELLED => ERROR_OPERATION_ABORTED,
        status => (status & 0xffff) as i32,
    }
}

impl Operation {
    /// Tells the program in all ways that it has asked for.
    unsafe fn finish(self, socket: Handle, result: Result<(usize, u32), i32>, reports_to_port: bool) {
        let (count, flags, code) = result.map_or_else(|code| (0, 0, code), |(count, flags)| (count, flags, 0));
        let overlapped = self.overlapped;
        let event = (*overlapped).event;
        {
            let _guard = RESULTS.lock().unwrap();
            (*overlapped).count = count;
            // After this the program may reuse the memory at any time.
            std::sync::atomic::AtomicUsize::from_ptr(&raw mut (*overlapped).status)
                .store(status_of(code), std::sync::atomic::Ordering::SeqCst);
        }
        DONE.notify_all();
        if let Some((routine, thread)) = self.routine {
            struct Call(Routine, u32, u32, *mut Overlapped, u32);
            unsafe extern "win64" fn call(call: usize) {
                let Call(f, code, count, overlapped, flags) = *Box::from_raw(call as *mut Call);
                f(code, count, overlapped, flags);
            }
            let made = Box::new(Call(routine, code as u32, count as u32, overlapped, flags));
            sync::call_in(thread, (call, Box::into_raw(made) as usize));
            return;
        }
        // The lowest bit of the event asks for no report to the port.
        if event & !1 != 0 {
            sync::set_event(event & !1, true);
        }
        if reports_to_port && event & 1 == 0 {
            let socket = self.owner.unwrap_or(socket);
            pool::socket_completed(socket, count as u32, overlapped as usize, system_error(code), status_of(code));
        }
    }
}
/// For GetOverlappedResult and WSAGetOverlappedResult. Returns the count, or the error of a socket.
pub unsafe fn result(overlapped: *const Overlapped, ms: u32) -> Result<usize, i32> {
    const WSA_IO_INCOMPLETE: i32 = 996;
    let deadline = sync::deadline(ms);
    let _blocking = Blocking::enter();
    let mut guard = RESULTS.lock().unwrap();
    while (&raw const (*overlapped).status).read_volatile() == PENDING {
        let left = deadline.map_or(LOOK, |d| d.saturating_duration_since(Instant::now()));
        if left.is_zero() {
            return Err(if ms == 0 { WSA_IO_INCOMPLETE } else { sync::WAIT_TIMEOUT as i32 });
        }
        guard = DONE.wait_timeout(guard, left).unwrap().0;
    }
    match error_of((*overlapped).status) {
        0 => Ok((*overlapped).count),
        code => Err(code),
    }
}

pub fn get(handle: Handle) -> Result<Arc<Socket>, i32> {
    sync::other::<Socket>(handle).ok_or(WSAENOTSOCK)
}

impl Socket {
    pub fn new(fd: c_int, family: i32, kind: i32, protocol: i32) -> Socket {
        let state = State {
            waits: true,
            closed: false,
            sending_ended: false,
            connection: Connection::None,
            receive_timeout: 0,
            send_timeout: 0,
            reuses_address: false,
            skips_port: false,
            handle: 0,
            listener: None,
            selected: 0,
            armed: 0,
            happened: 0,
            end_reported: false,
            errors: [0; 10],
            receiving: VecDeque::new(),
            sending: VecDeque::new(),
        };
        Socket { fd, kind, family, protocol, state: Mutex::new(state) }
    }
    pub fn publish(self) -> Handle {
        let socket = Arc::new(self);
        let handle = sync::create(None, Kind::Other(socket.clone()));
        socket.state().handle = handle;
        handle
    }
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    pub fn is_stream(&self) -> bool {
        self.kind == STREAM
    }

    /// Finds out how a connection in the background has gone, if that is known.
    fn settle(&self, state: &mut State) {
        if state.connection != Connection::Started || ready_now(self.fd, POLLOUT) == 0 {
            return;
        }
        let code = take_error(self.fd);
        state.connection = if code == 0 { Connection::Done } else { Connection::Failed(code) };
    }
    pub fn connection(&self) -> Connection {
        let mut state = self.state();
        self.settle(&mut state);
        state.connection
    }

    /// Repeats something until it does not have to wait any more.
    fn until<T>(&self, events: i16, timeout: u32, mut f: impl FnMut() -> Result<T, i32>) -> Result<T, i32> {
        let deadline = (timeout != 0).then(|| Instant::now() + Duration::from_millis(timeout.into()));
        loop {
            match f() {
                Err(WSAEWOULDBLOCK) => {}
                Err(WSAEINTR) => continue,
                other => return other,
            }
            let left = deadline.map_or(LOOK, |d| d.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                return Err(WSAETIMEDOUT);
            }
            let _blocking = Blocking::enter();
            let ms = left.min(LOOK).as_micros().div_ceil(1000) as c_int;
            wait(&mut [Poll { fd: self.fd, events, ready: 0 }], ms);
            if self.state().closed {
                return Err(WSAEINTR);
            }
        }
    }

    // --- Single tries, which end with WSAEWOULDBLOCK if they have to wait ---

    unsafe fn try_receive(&self, parts: &[Part], flags: c_int) -> Result<(usize, Address, c_int), i32> {
        const WAIT_FOR_ALL: c_int = 0x40;
        let empty = parts.iter().all(|p| p.len == 0);
        if empty && self.is_stream() {
            // Programs wait for data in this way, without giving any memory for it.
            let mut byte = 0u8;
            return receive(self.fd, &[Part { at: &mut byte, len: 1 }], MSG_PEEK).map(|(_, from, _)| (0, from, 0));
        }
        match receive(self.fd, parts, flags & !WAIT_FOR_ALL) {
            // A message that was refused by the other side.
            Err(WSAECONNREFUSED) if !self.is_stream() => Err(WSAECONNRESET),
            other => other,
        }
    }
    unsafe fn try_send(&self, parts: &[Part], flags: c_int, to: Option<&Address>) -> Result<usize, i32> {
        const WSAENOBUFS: i32 = 10055;
        let result = match send(self.fd, parts, flags, to) {
            // Windows lets a program name the address again that the socket is connected to.
            Err(WSAEISCONN) if !self.is_stream() => {
                let same = peer_address(self.fd).is_ok_and(|peer| to.is_some_and(|to| to.windows() == peer.windows()));
                if same { send(self.fd, parts, flags, None) } else { Err(WSAEISCONN) }
            }
            other => other,
        };
        match result {
            Err(_) if self.state().sending_ended => Err(WSAESHUTDOWN),
            Err(WSAENOBUFS) => Err(WSAEWOULDBLOCK),
            Err(WSAECONNREFUSED) if !self.is_stream() => Err(WSAECONNRESET),
            other => other,
        }
    }

    // --- Functions that may wait ---

    /// Returns the count, the address and the flags of Windows.
    pub unsafe fn receive(&self, parts: &[Part], flags: c_int) -> Result<(usize, Address, u32), i32> {
        const WAIT_FOR_ALL: c_int = 0x40;
        let (waits, timeout) = {
            let state = self.state();
            (state.waits, state.receive_timeout)
        };
        let total: usize = parts.iter().map(|p| p.len).sum();
        let mut rest = parts.to_vec();
        let mut done = 0;
        let result = loop {
            let once = || self.try_receive(&rest, flags);
            let (n, from, more) = match if waits { self.until(POLLIN, timeout, once) } else { once() } {
                Ok(found) => found,
                Err(_) if done > 0 => break Ok((done, Address::EMPTY, 0)),
                Err(code) => break Err(code),
            };
            done += n;
            if self.is_stream() && waits && flags & WAIT_FOR_ALL != 0 && flags & MSG_PEEK == 0 && n > 0 && done < total {
                skip(&mut rest, n);
                continue;
            }
            // The part that fits is there all the same.
            break if !self.is_stream() && more & MSG_TRUNC != 0 { Err(WSAEMSGSIZE) } else { Ok((done, from, 0)) };
        };
        self.arm(FD_READ | FD_CLOSE);
        result
    }
    pub unsafe fn send(&self, parts: &[Part], flags: c_int, to: Option<&Address>) -> Result<usize, i32> {
        let (waits, timeout) = {
            let state = self.state();
            (state.waits, state.send_timeout)
        };
        let total: usize = parts.iter().map(|p| p.len).sum();
        let mut rest = parts.to_vec();
        let mut done = 0;
        loop {
            let once = || self.try_send(&rest, flags, to);
            let result = if waits { self.until(POLLOUT, timeout, once) } else { self.try_send(&rest, flags, to) };
            match result {
                Ok(n) => done += n,
                Err(_) if done > 0 => return Ok(done),
                Err(code) => {
                    if code == WSAEWOULDBLOCK {
                        self.arm(FD_WRITE);
                    }
                    return Err(code);
                }
            }
            if done >= total || !self.is_stream() {
                return Ok(done);
            }
            let left: usize = rest.iter().map(|p| p.len).sum();
            skip(&mut rest, done + left - total);
            if !waits {
                // The rest does not fit now. The program hears when there is room again.
                self.arm(FD_WRITE);
                return Ok(done);
            }
        }
    }
    pub fn connect(&self, to: &Address) -> Result<(), i32> {
        let waits = {
            let mut state = self.state();
            self.settle(&mut state);
            match state.connection {
                Connection::Started => return Err(WSAEALREADY),
                Connection::Done if self.is_stream() => return Err(WSAEISCONN),
                Connection::Listening => return Err(WSAEINVAL),
                _ => {}
            }
            if start_connection(self.fd, to)? {
                state.connection = Connection::Done;
            } else {
                state.connection = Connection::Started;
            }
            state.happened &= !(FD_CONNECT | FD_WRITE);
            state.end_reported = false;
            state.armed |= FD_CONNECT | FD_WRITE | FD_READ | FD_CLOSE;
            state.waits
        };
        watch::look_again();
        if !self.is_stream() {
            return Ok(());
        }
        let once = || match self.connection() {
            Connection::Started => Err(WSAEWOULDBLOCK),
            Connection::Failed(code) => Err(code),
            _ => Ok(()),
        };
        if waits {
            return self.until(POLLOUT, 0, once);
        }
        // Programs rely on hearing that it goes on in the background, however fast it was.
        match once() {
            Ok(()) | Err(WSAEWOULDBLOCK) => Err(WSAEWOULDBLOCK),
            other => other,
        }
    }
    /// The new socket gets the settings of this one.
    pub fn accept(&self) -> Result<(Socket, Address), i32> {
        let waits = self.state().waits;
        let once = || take_connection(self.fd);
        let result = if waits { self.until(POLLIN, 0, once) } else { once() };
        self.arm(FD_ACCEPT);
        let (fd, address) = result?;
        let new = Socket::new(fd, self.family, self.kind, self.protocol);
        {
            let old = self.state();
            let mut state = new.state();
            state.connection = Connection::Done;
            (state.waits, state.listener, state.selected) = (old.waits, old.listener, old.selected);
            state.armed = FD_READ | FD_WRITE | FD_CLOSE;
        }
        Ok((new, address))
    }

    // --- Operations with an OVERLAPPED ---

    /// Starts it. Ok has the result if it did not have to wait.
    pub unsafe fn start(self: &Arc<Socket>, mut operation: Operation) -> Result<(usize, u32), i32> {
        let overlapped = operation.overlapped;
        ((*overlapped).status, (*overlapped).count) = (PENDING, 0);
        let event = (*overlapped).event & !1;
        if event != 0 && operation.routine.is_none() {
            sync::set_event(event, false);
        }
        let is_receiving = matches!(operation.work, Work::Receive { .. } | Work::Accept { .. });
        // Others that came before go first.
        let has_others = {
            let state = self.state();
            !if is_receiving { &state.receiving } else { &state.sending }.is_empty()
        };
        let result = if has_others { Err(WSAEWOULDBLOCK) } else { self.go_on(&mut operation) };
        match result {
            Err(WSAEWOULDBLOCK) => {
                let handle = self.state().handle;
                let Some(operation) = hand_over(operation, handle) else { return Err(WSA_IO_PENDING) };
                let mut state = self.state();
                if state.closed {
                    return Err(WSAENOTSOCK);
                }
                if is_receiving { &mut state.receiving } else { &mut state.sending }.push_back(operation);
                drop(state);
                watch::add(self);
                Err(WSA_IO_PENDING)
            }
            Err(code) => {
                (*overlapped).status = status_of(code);
                Err(code)
            }
            Ok(done) => {
                let (handle, reports) = {
                    let state = self.state();
                    (state.handle, !state.skips_port)
                };
                operation.finish(handle, Ok(done), reports);
                Ok(done)
            }
        }
    }
    unsafe fn go_on(&self, operation: &mut Operation) -> Result<(usize, u32), i32> {
        match &mut operation.work {
            Work::Receive { parts, flags, from, from_len } => {
                let result = self.try_receive(parts, *flags);
                if !matches!(result, Err(WSAEWOULDBLOCK)) {
                    self.arm(FD_READ | FD_CLOSE);
                }
                let (n, address, more) = result?;
                if !self.is_stream() {
                    address.store(*from, *from_len);
                    if more & MSG_TRUNC != 0 {
                        return Err(WSAEMSGSIZE);
                    }
                }
                Ok((n, 0))
            }
            Work::Send { parts, flags, to, sent } => self.send_rest(parts, *flags, to.as_ref(), sent),
            Work::Connect { parts, sent } => match self.connection() {
                Connection::Started => Err(WSAEWOULDBLOCK),
                Connection::Failed(code) => Err(code),
                _ => self.send_rest(parts, 0, None, sent),
            },
            Work::Accept { new, out, sizes: [data, own, other], accepted } => {
                if !*accepted {
                    let (fd, peer) = take_connection(self.fd)?;
                    // The number of the socket that the program has made stays the same.
                    new.replace(fd)?;
                    new.state().connection = Connection::Done;
                    *accepted = true;
                    store_at_end(own_address(new.fd)?, out.add(*data), *own);
                    store_at_end(peer, out.add(*data + *own), *other);
                }
                if *data == 0 {
                    return Ok((0, 0));
                }
                new.try_receive(&[Part { at: *out, len: *data }], 0).map(|(n, ..)| (n, 0))
            }
        }
    }
    /// Such operations only end when everything is sent.
    unsafe fn send_rest(
        &self, parts: &mut Vec<Part>, flags: c_int, to: Option<&Address>, sent: &mut usize,
    ) -> Result<(usize, u32), i32> {
        loop {
            if *sent > 0 && parts.iter().all(|p| p.len == 0) || self.is_stream() && parts.iter().all(|p| p.len == 0) {
                return Ok((*sent, 0));
            }
            let n = self.try_send(parts, flags, to)?;
            *sent += n;
            if !self.is_stream() {
                return Ok((*sent, 0));
            }
            skip(parts, n);
        }
    }
    /// Puts another socket of macOS in the place of this one, which had not been used.
    fn replace(&self, fd: c_int) -> Result<(), i32> {
        extern "C" {
            fn dup2(from: c_int, to: c_int) -> c_int;
            fn fcntl(fd: c_int, what: c_int, ...) -> c_int;
        }
        const F_SETFD: c_int = 2;
        let result = check(unsafe { dup2(fd, self.fd) });
        unsafe {
            fcntl(self.fd, F_SETFD, 1);
            crate::sys::close(fd);
        }
        result.map(|_| ())
    }
    /// DisconnectEx with the wish to use the socket for another connection.
    pub fn renew(&self) -> Result<(), i32> {
        self.replace(new_socket(self.family, self.kind, self.protocol)?)?;
        let mut state = self.state();
        (state.connection, state.sending_ended) = (Connection::None, false);
        Ok(())
    }
    /// Ends one operation, or all if there is no address. Returns whether there was one.
    pub fn cancel(&self, which: Option<usize>) -> bool {
        let mut found = Vec::new();
        let handle = {
            let mut guard = self.state();
            let state = &mut *guard;
            for queue in [&mut state.receiving, &mut state.sending] {
                for operation in std::mem::take(queue) {
                    if which.is_none_or(|at| at == operation.overlapped as usize) {
                        found.push(operation);
                    } else {
                        queue.push_back(operation);
                    }
                }
            }
            state.handle
        };
        let any = !found.is_empty();
        found.into_iter().for_each(|o| unsafe { o.finish(handle, Err(ERROR_OPERATION_ABORTED), true) });
        any
    }
    pub fn close(&self) {
        {
            let mut state = self.state();
            state.closed = true;
            (state.listener, state.selected) = (None, 0);
        }
        self.cancel(None);
        watch::look_again();
    }

    // --- Selected events ---

    pub fn select(self: &Arc<Socket>, listener: Option<Listener>, events: i32) {
        {
            let mut state = self.state();
            self.settle(&mut state);
            state.waits = false;
            state.listener = listener.filter(|_| events != 0);
            state.selected = events;
            (state.happened, state.errors, state.end_reported) = (0, [0; 10], false);
            state.armed = match state.connection {
                Connection::Listening => FD_ACCEPT,
                Connection::Started => FD_CONNECT | FD_WRITE | FD_READ | FD_CLOSE,
                Connection::Done => FD_READ | FD_WRITE | FD_CLOSE,
                _ if !self.is_stream() => FD_READ | FD_WRITE,
                _ => 0,
            };
        }
        watch::add(self);
    }
    pub fn is_selected(&self) -> bool {
        self.state().listener.is_some()
    }
    /// Lets events come again, after the function that they are for was called.
    pub fn arm(&self, events: i32) {
        let mut state = self.state();
        if state.listener.is_none() || state.armed & events == events {
            return;
        }
        let events = if state.end_reported { events & !FD_CLOSE } else { events };
        state.armed |= events;
        drop(state);
        watch::look_again();
    }
    /// For WSAEnumNetworkEvents: takes what has happened, and the errors.
    pub fn take_events(&self, event: Handle) -> (i32, [i32; 10]) {
        let mut state = self.state();
        if event != 0 {
            sync::set_event(event, false);
        }
        (std::mem::take(&mut state.happened), std::mem::take(&mut state.errors))
    }
    fn report(&self, state: &mut State, event: i32, code: i32) {
        state.armed &= !event;
        state.end_reported |= event == FD_CLOSE;
        if state.selected & event == 0 {
            return;
        }
        state.happened |= event;
        state.errors[event.trailing_zeros() as usize] = code;
        match state.listener {
            Some(Listener::Event(handle)) => _ = sync::set_event(handle, true),
            Some(Listener::Window(hwnd, message)) => {
                state.happened &= !event;
                crate::user32::messages::post(hwnd, message, state.handle, (event | code << 16) as isize);
            }
            None => {}
        }
    }
    /// What the watching thread should wait for.
    fn wanted(&self) -> i16 {
        let state = self.state();
        let events = if state.listener.is_some() { state.armed & state.selected } else { 0 };
        let reads = !state.receiving.is_empty() || events & (FD_READ | FD_ACCEPT) != 0;
        let is_connecting = state.connection == Connection::Started && state.listener.is_some();
        let writes = !state.sending.is_empty() || events & (FD_WRITE | FD_CONNECT) != 0 || is_connecting;
        let urgent = events & FD_OOB != 0;
        [(reads, POLLIN), (writes, POLLOUT), (urgent, POLLPRI)].iter().filter(|(on, _)| *on).map(|(_, bit)| bit).sum()
    }
    /// The end can hide behind data that the program does not want to hear of. Nothing wakes us then.
    fn wants_end(&self) -> bool {
        let state = self.state();
        state.listener.is_some() && state.armed & state.selected & FD_CLOSE != 0
    }
    fn is_busy(&self) -> bool {
        let state = self.state();
        !state.closed && (state.listener.is_some() || !state.receiving.is_empty() || !state.sending.is_empty())
    }
    /// Called by the watching thread.
    fn look(&self, ready: i16) {
        let failed = ready & (POLLERR | POLLHUP) != 0;
        if ready & POLLIN != 0 || failed {
            self.serve(true);
        }
        if ready & POLLOUT != 0 || failed {
            self.serve(false);
        }
        let mut guard = self.state();
        let state = &mut *guard;
        if state.listener.is_none() {
            return;
        }
        if state.connection == Connection::Started {
            self.settle(state);
        }
        match state.connection {
            Connection::Started => return,
            Connection::Failed(code) => {
                if state.armed & FD_CONNECT != 0 {
                    state.armed = 0;
                    self.report(state, FD_CONNECT, code);
                }
                return;
            }
            Connection::Done if state.armed & FD_CONNECT != 0 => self.report(state, FD_CONNECT, 0),
            Connection::Listening => {
                if state.armed & FD_ACCEPT != 0 && ready_now(self.fd, POLLIN) & POLLIN != 0 {
                    self.report(state, FD_ACCEPT, 0);
                }
                return;
            }
            _ => {}
        }
        if state.armed & FD_WRITE != 0 && ready_now(self.fd, POLLOUT) & POLLOUT != 0 {
            self.report(state, FD_WRITE, 0);
        }
        if state.armed & FD_OOB != 0 && ready & POLLPRI != 0 {
            self.report(state, FD_OOB, 0);
        }
        if state.armed & (FD_READ | FD_CLOSE) != 0 {
            let mut byte = 0u8;
            match receive(self.fd, &[Part { at: &mut byte, len: 1 }], MSG_PEEK) {
                Err(WSAEWOULDBLOCK | WSAEINTR | WSAENOTCONN) => {}
                Ok((0, ..)) if self.is_stream() => {
                    if state.armed & FD_CLOSE != 0 {
                        self.report(state, FD_CLOSE, 0);
                    }
                    state.armed &= !FD_READ;
                }
                Err(code) if self.is_stream() => {
                    if state.armed & FD_CLOSE != 0 {
                        self.report(state, FD_CLOSE, code);
                    }
                    state.armed &= !FD_READ;
                }
                _ if state.armed & FD_READ != 0 => self.report(state, FD_READ, 0),
                _ => {}
            }
        }
    }
    /// Goes on with the operations that wait in one direction.
    fn serve(&self, receiving: bool) {
        loop {
            let (mut operation, handle) = {
                let mut state = self.state();
                let queue = if receiving { &mut state.receiving } else { &mut state.sending };
                let Some(operation) = queue.pop_front() else { return };
                (operation, state.handle)
            };
            match unsafe { self.go_on(&mut operation) } {
                Err(WSAEWOULDBLOCK) => {
                    let Some(operation) = hand_over(operation, handle) else { continue };
                    let mut state = self.state();
                    if !state.closed {
                        if receiving { &mut state.receiving } else { &mut state.sending }.push_front(operation);
                        return;
                    }
                    // It was closed in the meantime, when the operation was in neither place.
                    drop(state);
                    unsafe { operation.finish(handle, Err(ERROR_OPERATION_ABORTED), true) };
                }
                result => unsafe { operation.finish(handle, result, true) },
            }
        }
    }
}

/// After AcceptEx has a connection, its data comes through the new socket, which waits for it. So the
/// next connection does not have to wait for the data of this one. Returns other operations.
fn hand_over(mut operation: Operation, handle: Handle) -> Option<Operation> {
    let new = match &operation.work {
        Work::Accept { new, accepted: true, .. } if operation.owner.is_none() => new.clone(),
        _ => return Some(operation),
    };
    operation.owner = Some(handle);
    let mut state = new.state();
    if state.closed {
        drop(state);
        unsafe { operation.finish(handle, Err(ERROR_OPERATION_ABORTED), true) };
        return None;
    }
    state.receiving.push_front(operation);
    drop(state);
    watch::add(&new);
    None
}
/// Leaves out the first bytes of a list.
fn skip(parts: &mut Vec<Part>, mut n: usize) {
    parts.retain_mut(|part| {
        let cut = n.min(part.len);
        n -= cut;
        part.at = part.at.wrapping_add(cut);
        part.len -= cut;
        part.len > 0
    });
}
/// AcceptEx keeps the length of an address at the end of the room for it.
unsafe fn store_at_end(address: Address, at: *mut u8, room: usize) {
    let bytes = address.windows();
    if room >= bytes.len() + 4 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
        (at.add(room - 4) as *mut u32).write_unaligned(bytes.len() as u32);
    }
}

/// The thread that waits for all sockets with something in the background.
pub mod watch {
    use super::*;

    static SOCKETS: Mutex<Vec<Arc<Socket>>> = Mutex::new(Vec::new());
    /// The two ends of a pipe that wakes the thread.
    static WAKE: OnceLock<[c_int; 2]> = OnceLock::new();

    pub fn add(socket: &Arc<Socket>) {
        {
            let mut all = SOCKETS.lock().unwrap();
            if !all.iter().any(|s| Arc::ptr_eq(s, socket)) {
                all.push(socket.clone());
            }
        }
        WAKE.get_or_init(|| {
            extern "C" {
                fn pipe(ends: *mut c_int) -> c_int;
                fn fcntl(fd: c_int, what: c_int, ...) -> c_int;
            }
            const F_SETFD: c_int = 2;
            const F_SETFL: c_int = 4;
            const O_NONBLOCK: c_int = 4;
            let mut ends = [0; 2];
            unsafe {
                assert!(pipe(ends.as_mut_ptr()) == 0, "cannot make a pipe");
                for end in ends {
                    fcntl(end, F_SETFD, 1);
                    fcntl(end, F_SETFL, O_NONBLOCK);
                }
            }
            std::thread::Builder::new().name("sockets".into()).spawn(move || run(ends[0])).expect("cannot make a thread");
            ends
        });
        look_again();
    }
    /// Call it after something has changed that the thread may wait for.
    pub fn look_again() {
        if let Some([_, end]) = WAKE.get() {
            unsafe { crate::sys::write(*end, [1u8].as_ptr().cast(), 1) };
        }
    }
    fn run(wake: c_int) {
        loop {
            // Sockets with nothing left to do come back through `add`.
            let sockets: Vec<Arc<Socket>> = {
                let mut all = SOCKETS.lock().unwrap();
                all.retain(|s| s.is_busy());
                all.clone()
            };
            let mut list = vec![Poll { fd: wake, events: POLLIN, ready: 0 }];
            // A closed connection is always reported, even if nobody wants to know more about it. Those stay out.
            list.extend(sockets.iter().map(|s| {
                let events = s.wanted();
                Poll { fd: if events == 0 { -1 } else { s.fd }, events, ready: 0 }
            }));
            let ends = sockets.iter().any(|s| s.wants_end());
            wait(&mut list, if ends { LOOK.as_millis() as c_int } else { -1 });
            if list[0].ready != 0 {
                let mut bytes = [0u8; 64];
                while unsafe { crate::sys::read(wake, bytes.as_mut_ptr().cast(), 64) } == 64 {}
            }
            for (socket, poll) in sockets.iter().zip(&list[1..]) {
                if poll.ready != 0 || socket.wants_end() {
                    socket.look(poll.ready);
                }
            }
        }
    }
}

pub fn set_failure<T>(code: i32, value: T) -> T {
    fail(code as u32, value)
}
pub fn current_thread() -> u32 {
    thread::current_id()
}
