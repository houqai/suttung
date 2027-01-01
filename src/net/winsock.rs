//! The functions of ws2_32 for sockets. What they do is in `socket`.
use super::bsd::{self, *};
use super::socket::{self, current_thread, get, set_failure, Connection, Listener, Operation, Routine, Socket, Work};
use crate::kernel32::files::Overlapped;
use crate::kernel32::{fail, Bool};
use crate::modules::{api, Handle};
use crate::sync::{self, INFINITE};
use std::collections::HashMap;
use std::sync::Arc;

api! {
    WSAStartup WSACleanup WSAGetLastError WSASetLastError socket WSASocketA WSASocketW WSADuplicateSocketA WSADuplicateSocketW closesocket shutdown
    bind connect listen accept send sendto recv recvfrom select WSAPoll getsockname getpeername
    WSASend WSASendTo WSARecv WSARecvFrom WSARecvMsg WSASendMsg WSAConnect WSAAccept WSAGetOverlappedResult
    AcceptEx GetAcceptExSockaddrs ConnectEx DisconnectEx WSACancelBlockingCall WSAIsBlocking
    WSACreateEvent WSACloseEvent WSASetEvent WSAResetEvent WSAEventSelect WSAEnumNetworkEvents WSAAsyncSelect
    WSAWaitForMultipleEvents __WSAFDIsSet
}

const INVALID_SOCKET: usize = usize::MAX;
const SOCKET_ERROR: i32 = -1;

/// For functions that return 0 or SOCKET_ERROR.
fn answer(result: Result<(), i32>) -> i32 {
    result.map_or_else(|code| set_failure(code, SOCKET_ERROR), |()| 0)
}
/// For functions that return a count.
fn counted(result: Result<usize, i32>) -> i32 {
    result.map_or_else(|code| set_failure(code, SOCKET_ERROR), |n| n as i32)
}

/// Writes the versions, the two texts, and zeros.
unsafe extern "win64" fn WSAStartup(version: u16, out: *mut u8) -> i32 {
    const SIZE: usize = 408;
    const WSAVERNOTSUPPORTED: i32 = 10092;
    const HIGHEST: u16 = 0x202;
    const TEXT: &[u8] = b"WinSock 2.0";
    const RUNNING: &[u8] = b"Running";
    if version & 0xff == 0 {
        return WSAVERNOTSUPPORTED;
    }
    if out.is_null() {
        return WSAEFAULT;
    }
    std::ptr::write_bytes(out, 0, SIZE);
    // The lower byte is the main number, so the bytes are compared in the other order.
    let version = if version.swap_bytes() > HIGHEST.swap_bytes() { HIGHEST } else { version };
    (out as *mut [u16; 2]).write_unaligned([version, HIGHEST]);
    let texts = out.add(16); // four numbers and a pointer are in front of the texts
    std::ptr::copy_nonoverlapping(TEXT.as_ptr(), texts, TEXT.len());
    std::ptr::copy_nonoverlapping(RUNNING.as_ptr(), texts.add(257), RUNNING.len());
    0
}
unsafe extern "win64" fn WSACleanup() -> i32 {
    0
}
unsafe extern "win64" fn WSAGetLastError() -> i32 {
    crate::kernel32::GetLastError() as i32
}
unsafe extern "win64" fn WSASetLastError(code: i32) {
    fail(code as u32, ())
}
unsafe extern "win64" fn WSACancelBlockingCall() -> i32 {
    answer(Err(WSAEOPNOTSUPP))
}
unsafe extern "win64" fn WSAIsBlocking() -> Bool {
    0
}

// --- Making and closing ---

fn make(family: i32, kind: i32, protocol: i32) -> Result<Handle, i32> {
    const WSAEPROTONOSUPPORT: i32 = 10043;
    const TCP: i32 = 6;
    const UDP: i32 = 17;
    let family = if family == AF_UNSPEC { AF_INET } else { family };
    let kind = match (kind, protocol) {
        (0, TCP) => STREAM,
        (0, UDP) => DGRAM,
        (STREAM, UDP) | (DGRAM, TCP) => return Err(WSAEPROTONOSUPPORT),
        _ => kind,
    };
    let fd = new_socket(family, kind, protocol)?;
    let protocol = match (protocol, kind) {
        (0, STREAM) => TCP,
        (0, DGRAM) => UDP,
        _ => protocol,
    };
    Ok(Socket::new(fd, family, kind, protocol).publish())
}
unsafe extern "win64" fn socket(family: i32, kind: i32, protocol: i32) -> Handle {
    make(family, kind, protocol).unwrap_or_else(|code| set_failure(code, INVALID_SOCKET))
}
unsafe extern "win64" fn WSASocketW(
    family: i32, kind: i32, protocol: i32, copy_of: usize, _group: u32, _flags: u32,
) -> Handle {
    if copy_of != 0 {
        gunnlod::once("suttung: sockets of other processes are not supported".into());
        return set_failure(WSAEOPNOTSUPP, INVALID_SOCKET);
    }
    socket(family, kind, protocol)
}
unsafe extern "win64" fn WSASocketA(family: i32, kind: i32, protocol: i32, copy_of: usize, group: u32, flags: u32) -> Handle {
    WSASocketW(family, kind, protocol, copy_of, group, flags)
}
unsafe extern "win64" fn WSADuplicateSocketW(_socket: Handle, _process: u32, _info: usize) -> i32 {
    gunnlod::once("suttung: sockets of other processes are not supported".into());
    set_failure(WSAEOPNOTSUPP, SOCKET_ERROR)
}
unsafe extern "win64" fn WSADuplicateSocketA(socket: Handle, process: u32, info: usize) -> i32 {
    WSADuplicateSocketW(socket, process, info)
}
unsafe extern "win64" fn closesocket(h: Handle) -> i32 {
    answer(get(h).map(|_| _ = crate::kernel32::CloseHandle(h)))
}
unsafe extern "win64" fn shutdown(h: Handle, how: i32) -> i32 {
    const SEND: i32 = 1;
    const BOTH: i32 = 2;
    answer(get(h).and_then(|socket| {
        if !(0..=BOTH).contains(&how) {
            return Err(WSAEINVAL);
        }
        check(bsd::shutdown(socket.fd, how))?;
        if how >= SEND {
            socket.state().sending_ended = true;
        }
        Ok(())
    }))
}

// --- Addresses and connections ---

unsafe extern "win64" fn bind(h: Handle, address: *const u8, len: i32) -> i32 {
    answer(get(h).and_then(|socket| {
        let address = Address::from_windows(address, len)?;
        check(bsd::bind(socket.fd, address.as_ptr(), address.len())).map(|_| ())
    }))
}
unsafe extern "win64" fn listen(h: Handle, backlog: i32) -> i32 {
    answer(get(h).and_then(|socket| {
        // SOMAXCONN of Windows is a very large number, and a negative one asks for just that many.
        check(bsd::listen(socket.fd, backlog.unsigned_abs().min(128) as i32))?;
        socket.state().connection = Connection::Listening;
        socket.arm(socket::FD_ACCEPT);
        Ok(())
    }))
}
unsafe extern "win64" fn connect(h: Handle, address: *const u8, len: i32) -> i32 {
    answer(get(h).and_then(|socket| socket.connect(&Address::from_windows(address, len)?)))
}
unsafe extern "win64" fn WSAConnect(
    h: Handle, address: *const u8, len: i32, _data: usize, _answer: usize, _quality: usize, _group: usize,
) -> i32 {
    connect(h, address, len)
}
unsafe extern "win64" fn accept(h: Handle, address: *mut u8, len: *mut i32) -> Handle {
    let accepted = get(h).and_then(|socket| {
        if socket.connection() != Connection::Listening {
            return Err(if socket.is_stream() { WSAEINVAL } else { WSAEOPNOTSUPP });
        }
        socket.accept()
    });
    let (new, from) = match accepted {
        Ok(new) => new,
        Err(code) => return set_failure(code, INVALID_SOCKET),
    };
    from.store(address, len);
    let is_selected = new.is_selected();
    let handle = new.publish();
    if is_selected {
        if let Ok(new) = get(handle) {
            socket::watch::add(&new);
        }
    }
    handle
}
unsafe extern "win64" fn WSAAccept(h: Handle, address: *mut u8, len: *mut i32, condition: usize, _data: usize) -> Handle {
    if condition != 0 {
        gunnlod::once("suttung: WSAAccept does not ask the program about connections".into());
    }
    accept(h, address, len)
}
unsafe fn give(address: Result<Address, i32>, out: *mut u8, len: *mut i32) -> i32 {
    if out.is_null() || len.is_null() {
        return answer(Err(WSAEFAULT));
    }
    answer(address.and_then(|a| if a.store(out, len) { Ok(()) } else { Err(WSAEFAULT) }))
}
unsafe extern "win64" fn getsockname(h: Handle, out: *mut u8, len: *mut i32) -> i32 {
    // Windows has no address for a socket before it is bound.
    let own = get(h).and_then(|socket| own_address(socket.fd)).and_then(|address| {
        let is_bound = address.windows()[2..4] != [0, 0];
        if is_bound { Ok(address) } else { Err(WSAEINVAL) }
    });
    give(own, out, len)
}
unsafe extern "win64" fn getpeername(h: Handle, out: *mut u8, len: *mut i32) -> i32 {
    give(get(h).and_then(|socket| peer_address(socket.fd)), out, len)
}

// --- Sending and receiving ---

const WAIT_FOR_ALL: u32 = 8;
/// The flags are the same, except for one.
fn mac_flags(flags: u32) -> i32 {
    const SAME: u32 = 7; // out-of-band data, only looking, and no routing
    (flags & SAME) as i32 | if flags & WAIT_FOR_ALL != 0 { 0x40 } else { 0 }
}
unsafe extern "win64" fn recvfrom(h: Handle, out: *mut u8, len: i32, flags: u32, from: *mut u8, from_len: *mut i32) -> i32 {
    counted(get(h).and_then(|socket| {
        let part = Part { at: out, len: len.max(0) as usize };
        let (n, address, _) = socket.receive(&[part], mac_flags(flags))?;
        if !socket.is_stream() {
            address.store(from, from_len);
        }
        Ok(n)
    }))
}
unsafe extern "win64" fn recv(h: Handle, out: *mut u8, len: i32, flags: u32) -> i32 {
    recvfrom(h, out, len, flags, std::ptr::null_mut(), std::ptr::null_mut())
}
/// Connected sockets of the stream kind ignore the address.
unsafe fn receiver(socket: &Socket, to: *const u8, len: i32) -> Result<Option<Address>, i32> {
    if to.is_null() || len == 0 || socket.is_stream() { Ok(None) } else { Address::from_windows(to, len).map(Some) }
}
unsafe extern "win64" fn sendto(h: Handle, data: *const u8, len: i32, flags: u32, to: *const u8, to_len: i32) -> i32 {
    counted(get(h).and_then(|socket| {
        let to = receiver(&socket, to, to_len)?;
        socket.send(&[Part { at: data.cast_mut(), len: len.max(0) as usize }], mac_flags(flags), to.as_ref())
    }))
}
unsafe extern "win64" fn send(h: Handle, data: *const u8, len: i32, flags: u32) -> i32 {
    sendto(h, data, len, flags, std::ptr::null(), 0)
}

/// WSABUF
#[repr(C)]
struct Buffer {
    len: u32,
    at: *mut u8,
}
narrow::shape!(Buffer { len: u32, at: *mut u8 });
unsafe fn parts(list: narrow::List<Buffer>, count: u32) -> Vec<Part> {
    list.to_vec(count as usize).iter().map(|b| Part { at: b.at, len: b.len as usize }).collect()
}
/// Starts an operation, and reports how it went. The count is only known if it is done.
unsafe fn start(
    socket: &Arc<Socket>, work: Work, overlapped: *mut Overlapped, routine: Option<Routine>, count: *mut u32,
) -> Result<(), i32> {
    let routine = routine.map(|f| (f, current_thread()));
    let (n, _) = socket.start(Operation { work, overlapped, routine, owner: None })?;
    if !count.is_null() {
        *count = n as u32;
    }
    Ok(())
}
unsafe extern "win64" fn WSARecvFrom(
    h: Handle, list: narrow::List<Buffer>, n: u32, count: *mut u32, flags: *mut u32, from: *mut u8, from_len: *mut i32,
    overlapped: *mut Overlapped, routine: Option<Routine>,
) -> i32 {
    answer(get(h).and_then(|socket| {
        let (parts, wanted) = (parts(list, n), if flags.is_null() { 0 } else { *flags });
        if !overlapped.is_null() {
            let work = Work::Receive { parts, flags: mac_flags(wanted), from, from_len };
            return start(&socket, work, overlapped, routine, count);
        }
        let (n, address, found) = socket.receive(&parts, mac_flags(wanted))?;
        if !socket.is_stream() {
            address.store(from, from_len);
        }
        if !flags.is_null() {
            *flags = found;
        }
        if !count.is_null() {
            *count = n as u32;
        }
        Ok(())
    }))
}
unsafe extern "win64" fn WSARecv(
    h: Handle, list: narrow::List<Buffer>, n: u32, count: *mut u32, flags: *mut u32, overlapped: *mut Overlapped,
    routine: Option<Routine>,
) -> i32 {
    WSARecvFrom(h, list, n, count, flags, std::ptr::null_mut(), std::ptr::null_mut(), overlapped, routine)
}
unsafe extern "win64" fn WSASendTo(
    h: Handle, list: narrow::List<Buffer>, n: u32, count: *mut u32, flags: u32, to: *const u8, to_len: i32,
    overlapped: *mut Overlapped, routine: Option<Routine>,
) -> i32 {
    answer(get(h).and_then(|socket| {
        let (parts, to) = (parts(list, n), receiver(&socket, to, to_len)?);
        if !overlapped.is_null() {
            let work = Work::Send { parts, flags: mac_flags(flags), to, sent: 0 };
            return start(&socket, work, overlapped, routine, count);
        }
        let n = socket.send(&parts, mac_flags(flags), to.as_ref())?;
        if !count.is_null() {
            *count = n as u32;
        }
        Ok(())
    }))
}
unsafe extern "win64" fn WSASend(
    h: Handle, list: narrow::List<Buffer>, n: u32, count: *mut u32, flags: u32, overlapped: *mut Overlapped,
    routine: Option<Routine>,
) -> i32 {
    WSASendTo(h, list, n, count, flags, std::ptr::null(), 0, overlapped, routine)
}
/// WSAMSG. More about the message, such as the network it came through, is never there.
#[repr(C)]
struct MessageInfo {
    address: *mut u8,
    address_len: i32,
    list: *const Buffer,
    count: u32,
    control: Buffer,
    flags: u32,
}
narrow::unknown!(MessageInfo);
unsafe extern "win64" fn WSARecvMsg(
    h: Handle, message: *mut MessageInfo, count: *mut u32, overlapped: *mut Overlapped, routine: Option<Routine>,
) -> i32 {
    let message = &mut *message;
    message.control.len = 0;
    let (address, len) = (message.address, &raw mut message.address_len);
    WSARecvFrom(h, message.list.into(), message.count, count, &mut message.flags, address, len, overlapped, routine)
}
unsafe extern "win64" fn WSASendMsg(
    h: Handle, message: *const MessageInfo, flags: u32, count: *mut u32, overlapped: *mut Overlapped,
    routine: Option<Routine>,
) -> i32 {
    let m = &*message;
    WSASendTo(h, m.list.into(), m.count, count, flags, m.address, m.address_len, overlapped, routine)
}
/// ReadFile and WriteFile with a socket.
pub unsafe fn transfer(h: Handle, at: *mut u8, len: u32, count: *mut u32, overlapped: *mut Overlapped, write: bool) -> Bool {
    let buffer = Buffer { len, at };
    let mut flags = 0;
    let result = if write {
        WSASend(h, (&raw const buffer).into(), 1, count, 0, overlapped, None)
    } else {
        WSARecv(h, (&raw const buffer).into(), 1, count, &mut flags, overlapped, None)
    };
    if result == 0 { 1 } else { fail(socket::system_error(WSAGetLastError()), 0) }
}
unsafe extern "win64" fn WSAGetOverlappedResult(
    h: Handle, overlapped: *const Overlapped, count: *mut u32, wait: Bool, flags: *mut u32,
) -> Bool {
    if let Err(code) = get(h) {
        return set_failure(code, 0);
    }
    if !flags.is_null() {
        *flags = 0;
    }
    match socket::result(overlapped, if wait != 0 { INFINITE } else { 0 }) {
        Ok(n) => {
            *count = n as u32;
            1
        }
        Err(code) => set_failure(code, 0),
    }
}

// --- The functions of mswsock ---

/// For functions that return a Bool.
fn done(result: Result<(), i32>) -> Bool {
    (answer(result) == 0) as Bool
}
unsafe extern "win64" fn AcceptEx(
    h: Handle, new: Handle, out: *mut u8, data: u32, own: u32, other: u32, count: *mut u32, overlapped: *mut Overlapped,
) -> Bool {
    done(get(h).and_then(|socket| {
        let new = get(new)?;
        if overlapped.is_null() || socket.connection() != Connection::Listening {
            return Err(WSAEINVAL);
        }
        let sizes = [data, own, other].map(|n| n as usize);
        start(&socket, Work::Accept { new, out, sizes, accepted: false }, overlapped, None, count)
    }))
}
unsafe extern "win64" fn GetAcceptExSockaddrs(
    at: *mut u8, data: u32, own: u32, other: u32, own_out: *mut *mut u8, own_len: *mut i32, other_out: *mut *mut u8,
    other_len: *mut i32,
) {
    let first = at.add(data as usize);
    for (at, room, out, len) in [(first, own, own_out, own_len), (first.add(own as usize), other, other_out, other_len)] {
        *out = at;
        *len = if room < 4 { 0 } else { (at.add(room as usize - 4) as *const i32).read_unaligned() };
    }
}
unsafe extern "win64" fn ConnectEx(
    h: Handle, address: *const u8, len: i32, data: *mut u8, data_len: u32, count: *mut u32, overlapped: *mut Overlapped,
) -> Bool {
    done(get(h).and_then(|socket| {
        if overlapped.is_null() {
            return Err(WSAEINVAL);
        }
        let to = Address::from_windows(address, len)?;
        if start_connection(socket.fd, &to)? {
            socket.state().connection = Connection::Done;
        } else {
            socket.state().connection = Connection::Started;
        }
        let parts = if data.is_null() { Vec::new() } else { vec![Part { at: data, len: data_len as usize }] };
        start(&socket, Work::Connect { parts, sent: 0 }, overlapped, None, count)
    }))
}
unsafe extern "win64" fn DisconnectEx(h: Handle, overlapped: *mut Overlapped, flags: u32, _reserved: u32) -> Bool {
    const REUSE: u32 = 2;
    done(get(h).and_then(|socket| {
        check(bsd::shutdown(socket.fd, 2))?;
        if flags & REUSE != 0 {
            socket.renew()?;
        }
        if !overlapped.is_null() {
            // Done at once, as a message without data.
            let work = Work::Connect { parts: Vec::new(), sent: 0 };
            start(&socket, work, overlapped, None, std::ptr::null_mut())?;
        }
        Ok(())
    }))
}

// --- Waiting for many ---

/// FD_SET
#[repr(C)]
struct Set {
    count: u32,
    sockets: [Handle; 64],
}
narrow::shape!(Set { count: u32, sockets: [Handle; 64] });
unsafe fn members(set: *const Set) -> Vec<Handle> {
    // Programs can make it larger than the usual 64.
    if set.is_null() { Vec::new() } else { (0..(*set).count as usize).map(|i| *(&raw const (*set).sockets as *const Handle).add(i)).collect() }
}
unsafe fn keep(set: *mut Set, ready: &[Handle]) {
    if !set.is_null() {
        (*set).count = ready.len() as u32;
        std::ptr::copy_nonoverlapping(ready.as_ptr(), &raw mut (*set).sockets as *mut Handle, ready.len());
    }
}
/// `time` is in microseconds. Waits until `look` finds something for the sockets.
fn wait_for(sockets: &[(Arc<Socket>, i16)], time: Option<u64>, mut look: impl FnMut(&[i16]) -> usize) -> usize {
    use std::time::{Duration, Instant};
    const LOOK: Duration = Duration::from_millis(100);
    let deadline = time.map(|time| Instant::now() + Duration::from_micros(time));
    // A socket can be in several sets. macOS must only see it once, or it tells just one of the entries.
    let mut list: Vec<Poll> = Vec::new();
    let mut known = HashMap::new();
    let places: Vec<usize> = sockets.iter().map(|(socket, events)| {
        let i = *known.entry(socket.fd).or_insert_with(|| {
            list.push(Poll { fd: socket.fd, events: 0, ready: 0 });
            list.len() - 1
        });
        list[i].events |= events;
        i
    }).collect();
    loop {
        list.iter_mut().for_each(|p| p.ready = 0);
        // The first look does not wait.
        wait(&mut list, 0);
        const ALWAYS: i16 = POLLERR | POLLHUP;
        let ready: Vec<i16> = sockets.iter().zip(&places).map(|((_, events), i)| list[*i].ready & (events | ALWAYS)).collect();
        let found = look(&ready);
        let left = deadline.map_or(LOOK, |d| d.saturating_duration_since(Instant::now())).min(LOOK);
        if found > 0 || left.is_zero() {
            return found;
        }
        let _blocking = crate::thread::Blocking::enter();
        wait(&mut list, left.as_micros().div_ceil(1000) as i32);
    }
}
unsafe extern "win64" fn select(_n: i32, read: *mut Set, write: *mut Set, except: *mut Set, time: *const [i32; 2]) -> i32 {
    let sets = [members(read), members(write), members(except)];
    if sets.iter().all(Vec::is_empty) {
        return answer(Err(WSAEINVAL));
    }
    let mut sockets = Vec::new();
    let mut places = Vec::new(); // the set and the handle of each socket in the list
    for (which, set) in sets.iter().enumerate() {
        let events = [POLLIN, POLLOUT, POLLPRI | POLLOUT][which];
        for h in set {
            match get(*h) {
                Ok(socket) => {
                    // Only connections that go on in the background can fail there.
                    let is_connecting = socket.connection() == Connection::Started;
                    sockets.push((socket, if which == 2 && !is_connecting { POLLPRI } else { events }));
                    places.push((which, *h));
                }
                Err(code) => return answer(Err(code)),
            }
        }
    }
    let time = (!time.is_null()).then(|| {
        let [seconds, more] = *time;
        seconds.max(0) as u64 * 1_000_000 + more.max(0) as u64
    });
    let mut found: [Vec<Handle>; 3] = Default::default();
    let n = wait_for(&sockets, time, |ready| {
        found = Default::default();
        for (((which, h), (socket, _)), ready) in places.iter().zip(&sockets).zip(ready) {
            let failed = matches!(socket.connection(), Connection::Failed(_));
            let is_ready = match which {
                0 => ready & (POLLIN | POLLHUP | POLLERR) != 0 && !failed,
                1 => ready & (POLLOUT | POLLHUP | POLLERR) != 0 && !failed && socket.connection() != Connection::Started,
                _ => failed || ready & POLLPRI != 0,
            };
            if is_ready {
                found[*which].push(*h);
            }
        }
        found.iter().map(Vec::len).sum()
    });
    for (set, ready) in [read, write, except].into_iter().zip(&found) {
        keep(set, ready);
    }
    n as i32
}
unsafe extern "win64" fn __WSAFDIsSet(h: Handle, set: *const Set) -> i32 {
    members(set).contains(&h) as i32
}

/// WSAPOLLFD
#[repr(C)]
struct PollEntry {
    socket: Handle,
    events: i16,
    ready: i16,
}
narrow::shape!(PollEntry { socket: Handle, events: i16, ready: i16 });
unsafe extern "win64" fn WSAPoll(list: narrow::List<PollEntry>, n: u32, ms: i32) -> i32 {
    const ERROR: i16 = 1;
    const HANG_UP: i16 = 2;
    const INVALID: i16 = 4;
    const WRITE: i16 = 0x10;
    const READ: i16 = 0x100;
    const URGENT: i16 = 0x200;
    if list.is_null() || n == 0 {
        return answer(Err(WSAEINVAL));
    }
    let (places_of_program, mut list) = (list, list.to_vec(n as usize));
    let mut sockets = Vec::new();
    let mut places = Vec::new();
    let mut invalid = 0;
    for (i, entry) in list.iter_mut().enumerate() {
        entry.ready = 0;
        if entry.socket as isize <= -1 {
            continue; // left out by the program
        }
        let Ok(socket) = get(entry.socket) else {
            entry.ready = INVALID;
            invalid += 1;
            continue;
        };
        let events = if entry.events & READ != 0 { POLLIN } else { 0 }
            | if entry.events & URGENT != 0 { POLLPRI } else { 0 }
            | if entry.events & WRITE != 0 { POLLOUT } else { 0 };
        sockets.push((socket, events));
        places.push(i);
    }
    let time = if invalid > 0 { Some(0) } else { (ms >= 0).then(|| ms as u64 * 1000) };
    let n = wait_for(&sockets, time, |ready| {
        let mut n = 0;
        for ((i, (socket, _)), ready) in places.iter().zip(&sockets).zip(ready) {
            let entry = &mut list[*i];
            entry.ready = if matches!(socket.connection(), Connection::Failed(_)) {
                ERROR | HANG_UP | (entry.events & WRITE)
            } else {
                const BITS: [(i16, i16); 5] =
                    [(POLLIN, READ), (POLLPRI, URGENT), (POLLOUT, WRITE), (POLLERR, ERROR), (POLLHUP, HANG_UP)];
                BITS.iter().filter(|(mac, _)| ready & mac != 0).map(|(_, own)| own).sum()
            };
            n += (entry.ready != 0) as usize;
        }
        n
    });
    for (i, entry) in list.into_iter().enumerate() {
        places_of_program.set(i, entry);
    }
    n as i32 + invalid
}

// --- Events ---

unsafe extern "win64" fn WSACreateEvent() -> Handle {
    sync::new_event(false)
}
unsafe extern "win64" fn WSACloseEvent(event: Handle) -> Bool {
    sync::close(event) as Bool
}
unsafe extern "win64" fn WSASetEvent(event: Handle) -> Bool {
    sync::set_event(event, true)
}
unsafe extern "win64" fn WSAResetEvent(event: Handle) -> Bool {
    sync::set_event(event, false)
}
unsafe extern "win64" fn WSAWaitForMultipleEvents(n: u32, events: narrow::List<Handle>, all: Bool, ms: u32, alertable: Bool) -> u32 {
    sync::WaitForMultipleObjectsEx(n, events, all, ms, alertable)
}
unsafe extern "win64" fn WSAEventSelect(h: Handle, event: Handle, events: i32) -> i32 {
    answer(get(h).map(|socket| socket.select((event != 0).then_some(Listener::Event(event)), events)))
}
unsafe extern "win64" fn WSAAsyncSelect(h: Handle, hwnd: usize, message: u32, events: i32) -> i32 {
    answer(get(h).map(|socket| socket.select(Some(Listener::Window(hwnd, message)), events)))
}
/// WSANETWORKEVENTS: which events have happened, and an error for each kind.
unsafe extern "win64" fn WSAEnumNetworkEvents(h: Handle, event: Handle, out: *mut [i32; 11]) -> i32 {
    answer(get(h).and_then(|socket| {
        if out.is_null() {
            return Err(WSAEFAULT);
        }
        let (happened, errors) = socket.take_events(event);
        let mut all = [happened; 11];
        all[1..].copy_from_slice(&errors);
        out.write_unaligned(all);
        Ok(())
    }))
}
