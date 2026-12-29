//! The sockets of macOS: functions, addresses and error numbers, and how Windows writes them.
use std::ffi::{c_int, c_void};

pub const AF_UNSPEC: i32 = 0;
pub const AF_INET: i32 = 2;
/// Of Windows. macOS has another number for it.
pub const AF_INET6: i32 = 23;
const MAC_INET6: c_int = 30;

pub const STREAM: i32 = 1;
pub const DGRAM: i32 = 2;

pub const WSAEINTR: i32 = 10004;
pub const WSAEACCES: i32 = 10013;
pub const WSAEFAULT: i32 = 10014;
pub const WSAEINVAL: i32 = 10022;
pub const WSAEWOULDBLOCK: i32 = 10035;
pub const WSAEALREADY: i32 = 10037;
pub const WSAENOTSOCK: i32 = 10038;
pub const WSAEMSGSIZE: i32 = 10040;
pub const WSAENOPROTOOPT: i32 = 10042;
pub const WSAEOPNOTSUPP: i32 = 10045;
pub const WSAEAFNOSUPPORT: i32 = 10047;
pub const WSAECONNABORTED: i32 = 10053;
pub const WSAECONNRESET: i32 = 10054;
pub const WSAEISCONN: i32 = 10056;
pub const WSAENOTCONN: i32 = 10057;
pub const WSAESHUTDOWN: i32 = 10058;
pub const WSAETIMEDOUT: i32 = 10060;
pub const WSAECONNREFUSED: i32 = 10061;

pub const SOL_SOCKET: c_int = 0xffff;
pub const SO_REUSEADDR: c_int = 4;
pub const SO_REUSEPORT: c_int = 0x200;
pub const SO_SNDBUF: c_int = 0x1001;
pub const SO_ERROR: c_int = 0x1007;
const SO_NOSIGPIPE: c_int = 0x1022;
const IPV6_V6ONLY: c_int = 27;

pub const MSG_PEEK: c_int = 2;
pub const MSG_TRUNC: c_int = 0x10;

pub const POLLIN: i16 = 1;
pub const POLLPRI: i16 = 2;
pub const POLLOUT: i16 = 4;
pub const POLLERR: i16 = 8;
pub const POLLHUP: i16 = 0x10;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Poll {
    pub fd: c_int,
    pub events: i16,
    pub ready: i16,
}
/// A part of the program's memory.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Part {
    pub at: *mut u8,
    pub len: usize,
}
#[repr(C)]
struct Message {
    address: *mut c_void,
    address_len: u32,
    parts: *const Part,
    part_count: c_int,
    control: *mut c_void,
    control_len: u32,
    flags: c_int,
}
extern "C" {
    fn socket(family: c_int, kind: c_int, protocol: c_int) -> c_int;
    pub fn bind(fd: c_int, address: *const u8, len: u32) -> c_int;
    fn connect(fd: c_int, address: *const u8, len: u32) -> c_int;
    pub fn listen(fd: c_int, backlog: c_int) -> c_int;
    fn accept(fd: c_int, address: *mut u8, len: *mut u32) -> c_int;
    pub fn shutdown(fd: c_int, how: c_int) -> c_int;
    fn getsockname(fd: c_int, address: *mut u8, len: *mut u32) -> c_int;
    fn getpeername(fd: c_int, address: *mut u8, len: *mut u32) -> c_int;
    pub fn getsockopt(fd: c_int, level: c_int, name: c_int, value: *mut u8, len: *mut u32) -> c_int;
    pub fn setsockopt(fd: c_int, level: c_int, name: c_int, value: *const u8, len: u32) -> c_int;
    fn sendmsg(fd: c_int, message: *const Message, flags: c_int) -> isize;
    fn recvmsg(fd: c_int, message: *mut Message, flags: c_int) -> isize;
    fn poll(list: *mut Poll, count: u32, ms: c_int) -> c_int;
    fn fcntl(fd: c_int, what: c_int, ...) -> c_int;
    pub fn ioctl(fd: c_int, what: usize, ...) -> c_int;
}

/// The number that Windows has for an error of macOS. Most are the same with 10000 added, because
/// both come from BSD.
pub fn windows_error(code: i32) -> i32 {
    match code {
        1 => WSAEACCES,
        4 | 9 | 13 | 14 | 22 | 24 | 35..=65 => 10_000 + code,
        12 => 10_055, // no memory
        32 => WSAECONNRESET, // the other side has closed the connection
        _ => WSAEINVAL,
    }
}
pub fn last_error() -> i32 {
    windows_error(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
}
/// For functions that return -1 when they fail.
pub fn check(result: c_int) -> Result<c_int, i32> {
    if result < 0 { Err(last_error()) } else { Ok(result) }
}

/// An address as macOS wants it. Only the first two bytes differ: here they are the length and
/// the family, on Windows only the family.
#[derive(Clone, Copy)]
pub struct Address {
    bytes: [u8; 128],
    len: u32,
}
impl Address {
    pub const EMPTY: Address = Address { bytes: [0; 128], len: 128 };

    pub unsafe fn from_windows(at: *const u8, len: i32) -> Result<Address, i32> {
        if at.is_null() || len < 2 {
            return Err(WSAEFAULT);
        }
        let family = i32::from((at as *const u16).read_unaligned());
        let (size, family) = match family {
            AF_UNSPEC => (16, 0),
            AF_INET => (16, AF_INET as u8),
            AF_INET6 => (28, MAC_INET6 as u8),
            _ => return Err(WSAEAFNOSUPPORT),
        };
        if len < size {
            return Err(WSAEFAULT);
        }
        let mut address = Address { bytes: [0; 128], len: size as u32 };
        std::ptr::copy_nonoverlapping(at, address.bytes.as_mut_ptr(), size as usize);
        address.bytes[0] = size as u8;
        address.bytes[1] = family;
        Ok(address)
    }
    /// From one of macOS, which has its length in front.
    pub unsafe fn from_mac(at: *const u8) -> Option<Address> {
        if at.is_null() || !matches!(c_int::from(*at.add(1)), AF_INET | MAC_INET6) {
            return None;
        }
        let len = if c_int::from(*at.add(1)) == AF_INET { 16 } else { 28 };
        let mut address = Address { bytes: [0; 128], len };
        std::ptr::copy_nonoverlapping(at, address.bytes.as_mut_ptr(), len as usize);
        Some(address)
    }
    pub fn family(&self) -> i32 {
        match c_int::from(self.bytes[1]) {
            MAC_INET6 => AF_INET6,
            other => other,
        }
    }
    /// The bytes of the Windows form.
    pub fn windows(&self) -> Vec<u8> {
        let mut bytes = self.bytes[..self.len.min(128) as usize].to_vec();
        if bytes.len() >= 2 {
            (bytes[0], bytes[1]) = (self.family() as u8, 0);
        }
        bytes
    }
    /// Stores it with its length. Returns false if there is not enough room.
    pub unsafe fn store(&self, out: *mut u8, room: *mut i32) -> bool {
        if out.is_null() || room.is_null() {
            return true;
        }
        let bytes = self.windows();
        let fits = *room as usize >= bytes.len();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len().min((*room).max(0) as usize));
        *room = bytes.len() as i32;
        fits
    }
    pub fn forget_port(&mut self) {
        self.bytes[2..4].fill(0);
    }
    /// The bytes of the IP address alone.
    pub fn ip(&self) -> &[u8] {
        if self.family() == AF_INET6 { &self.bytes[8..24] } else { &self.bytes[4..8] }
    }
    pub fn as_ptr(&self) -> *const u8 {
        self.bytes.as_ptr()
    }
    pub fn len(&self) -> u32 {
        self.len
    }
}

/// A new socket that never waits, sends no signals, and is not inherited.
pub fn new_socket(family: i32, kind: i32, protocol: i32) -> Result<c_int, i32> {
    let mac = match family {
        AF_INET => AF_INET,
        AF_INET6 => MAC_INET6,
        _ => return Err(WSAEAFNOSUPPORT),
    };
    let fd = check(unsafe { socket(mac, kind, protocol) })?;
    prepare(fd);
    if family == AF_INET6 {
        // Windows does not mix it with IPv4 unless it is told to.
        set(fd, 41, IPV6_V6ONLY, 1);
    }
    match kind {
        // On Windows a server can use its port again at once.
        STREAM => set(fd, SOL_SOCKET, SO_REUSEADDR, 1),
        // macOS only lets short messages through at first.
        DGRAM => set(fd, SOL_SOCKET, SO_SNDBUF, 0xffff),
        _ => {}
    }
    Ok(fd)
}
fn prepare(fd: c_int) {
    const F_SETFD: c_int = 2;
    const F_SETFL: c_int = 4;
    const FD_CLOEXEC: c_int = 1;
    const O_NONBLOCK: c_int = 4;
    unsafe {
        fcntl(fd, F_SETFD, FD_CLOEXEC);
        fcntl(fd, F_SETFL, O_NONBLOCK);
    }
    set(fd, SOL_SOCKET, SO_NOSIGPIPE, 1);
}
pub fn set(fd: c_int, level: c_int, name: c_int, value: c_int) {
    unsafe { setsockopt(fd, level, name, (&raw const value).cast(), 4) };
}
pub fn take_connection(fd: c_int) -> Result<(c_int, Address), i32> {
    let mut address = Address::EMPTY;
    let new = check(unsafe { accept(fd, address.bytes.as_mut_ptr(), &mut address.len) })?;
    prepare(new);
    Ok((new, address))
}
/// Ok(false) means that it goes on in the background.
pub fn start_connection(fd: c_int, to: &Address) -> Result<bool, i32> {
    const EINTR: i32 = 4;
    const EINPROGRESS: i32 = 36;
    if unsafe { connect(fd, to.as_ptr(), to.len) } == 0 {
        return Ok(true);
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(EINTR | EINPROGRESS) => Ok(false),
        other => Err(windows_error(other.unwrap_or(0))),
    }
}
pub fn own_address(fd: c_int) -> Result<Address, i32> {
    let mut address = Address::EMPTY;
    check(unsafe { getsockname(fd, address.bytes.as_mut_ptr(), &mut address.len) })?;
    Ok(address)
}
pub fn peer_address(fd: c_int) -> Result<Address, i32> {
    let mut address = Address::EMPTY;
    check(unsafe { getpeername(fd, address.bytes.as_mut_ptr(), &mut address.len) })?;
    Ok(address)
}
/// Takes the error that a connection had in the background, as Windows numbers it. 0 is none.
pub fn take_error(fd: c_int) -> i32 {
    let (mut code, mut len) = (0i32, 4);
    unsafe { getsockopt(fd, SOL_SOCKET, SO_ERROR, (&raw mut code).cast(), &mut len) };
    if code == 0 { 0 } else { windows_error(code) }
}
/// The most parts that macOS takes at once.
const MOST_PARTS: usize = 1024;
pub fn send(fd: c_int, parts: &[Part], flags: c_int, to: Option<&Address>) -> Result<usize, i32> {
    let message = Message {
        address: to.map_or(std::ptr::null_mut(), |a| a.as_ptr() as *mut c_void),
        address_len: to.map_or(0, |a| a.len),
        parts: parts.as_ptr(),
        part_count: parts.len().min(MOST_PARTS) as c_int,
        control: std::ptr::null_mut(),
        control_len: 0,
        flags: 0,
    };
    let n = unsafe { sendmsg(fd, &message, flags) };
    if n < 0 { Err(last_error()) } else { Ok(n as usize) }
}
/// Returns how much there was, from whom, and the flags that macOS adds.
pub fn receive(fd: c_int, parts: &[Part], flags: c_int) -> Result<(usize, Address, c_int), i32> {
    let mut from = Address::EMPTY;
    let mut message = Message {
        address: from.bytes.as_mut_ptr().cast(),
        address_len: from.len,
        parts: parts.as_ptr(),
        part_count: parts.len().min(MOST_PARTS) as c_int,
        control: std::ptr::null_mut(),
        control_len: 0,
        flags: 0,
    };
    let n = unsafe { recvmsg(fd, &mut message, flags) };
    if n < 0 {
        return Err(last_error());
    }
    let (len, flags) = (message.address_len, message.flags);
    from.len = len;
    Ok((n as usize, from, flags))
}
/// Waits until something is ready. Interruptions count as nothing.
pub fn wait(list: &mut [Poll], ms: c_int) -> usize {
    unsafe { poll(list.as_mut_ptr(), list.len() as u32, ms) }.max(0) as usize
}
pub fn ready_now(fd: c_int, events: i16) -> i16 {
    let mut one = [Poll { fd, events, ready: 0 }];
    wait(&mut one, 0);
    one[0].ready
}
