//! Settings of sockets: getsockopt, setsockopt, ioctlsocket and WSAIoctl.
use super::bsd::{self, *};
use super::socket::{get, set_failure, Connection, Socket};
use crate::kernel32::files::Overlapped;
use crate::modules::{api, Handle};
use gunnlod::once;
use std::ffi::c_int;

api! { getsockopt setsockopt ioctlsocket WSAIoctl }

const SOCKET_ERROR: i32 = -1;
const TCP: i32 = 6;
const IP: i32 = 0;
const IPV6: i32 = 41;

const SO_LINGER: i32 = 0x80;
const SO_DONTLINGER: i32 = !SO_LINGER;
const SO_EXCLUSIVEADDRUSE: i32 = !SO_REUSEADDR;
const SO_SNDTIMEO: i32 = 0x1005;
const SO_RCVTIMEO: i32 = 0x1006;
const SO_MAX_MSG_SIZE: i32 = 0x2003;
const SO_PROTOCOL_INFO: i32 = 0x2004;
const SO_UPDATE_ACCEPT_CONTEXT: i32 = 0x700b;
const SO_CONNECT_TIME: i32 = 0x700c;
const SO_UPDATE_CONNECT_CONTEXT: i32 = 0x7010;
/// Of macOS: counts in seconds, unlike the older one.
const SO_LINGER_SEC: c_int = 0x1080;

/// Where an option is in macOS. None if it is not there, but does not matter either.
fn place(level: i32, name: i32) -> Result<Option<(c_int, c_int)>, i32> {
    const SAME_SOCKET: [i32; 13] = [
        1, 2, SO_REUSEADDR, 8, 0x10, 0x20, 0x100, SO_SNDBUF, 0x1002, 0x1003, 0x1004, SO_ERROR, 0x1008,
    ];
    let name = match (level, name) {
        (SOL_SOCKET, name) if SAME_SOCKET.contains(&name) => name,
        // Binding exclusively is the rule here, the others are hints.
        (SOL_SOCKET, SO_EXCLUSIVEADDRUSE | SO_UPDATE_ACCEPT_CONTEXT | SO_UPDATE_CONNECT_CONTEXT | 0x3002..=0x3008) => return Ok(None),
        (TCP, 1) => 1, // no delay
        (TCP, 3) => 0x10, // the idle time before asking whether the other side is there
        (TCP, 16) => 0x102, // how often it is asked
        (TCP, 17) => 0x101, // the time in between
        (TCP, _) => return Ok(None),
        (IP, 1..=4 | 9..=13) => name,
        (IP, 14) => 28, // no fragments
        (IP, 39 | 40) => name + 31, // members of one source
        (IPV6, 4 | 9..=13 | 27) => name,
        (IPV6, 14) => 62,
        _ => return Err(WSAENOPROTOOPT),
    };
    Ok(Some((level, name)))
}
unsafe fn number(value: *const u8, len: i32) -> Result<i32, i32> {
    match len {
        _ if value.is_null() => Err(WSAEFAULT),
        1 => Ok((*value).into()),
        2 | 3 => Ok((value as *const u16).read_unaligned().into()),
        4.. => Ok((value as *const i32).read_unaligned()),
        _ => Err(WSAEFAULT),
    }
}

unsafe fn set_option(socket: &Socket, level: i32, name: i32, value: *const u8, len: i32) -> Result<(), i32> {
    if level == SOL_SOCKET {
        match name {
            SO_RCVTIMEO => return Ok(socket.state().receive_timeout = number(value, len)? as u32),
            SO_SNDTIMEO => return Ok(socket.state().send_timeout = number(value, len)? as u32),
            SO_REUSEADDR => {
                let on = (number(value, len)? != 0) as c_int;
                socket.state().reuses_address = on != 0;
                if !socket.is_stream() {
                    // On Windows this one also lets several programs listen to the same port.
                    set(socket.fd, SOL_SOCKET, SO_REUSEADDR, on);
                    set(socket.fd, SOL_SOCKET, SO_REUSEPORT, on);
                }
                return Ok(());
            }
            SO_LINGER | SO_DONTLINGER => {
                // Windows has two numbers of 16 bits, macOS two of 32.
                let [on, seconds] = match name {
                    SO_LINGER if value.is_null() || len < 4 => return Err(WSAEFAULT),
                    SO_LINGER => (value as *const [u16; 2]).read_unaligned(),
                    _ => [(number(value, len)? == 0) as u16, 0],
                };
                let both = [i32::from(on), i32::from(seconds)];
                return check(bsd::setsockopt(socket.fd, SOL_SOCKET, SO_LINGER_SEC, both.as_ptr().cast(), 8)).map(|_| ());
            }
            _ => {}
        }
    }
    let Some((level, place)) = place(level, name)? else { return Ok(()) };
    // Members of groups and addresses are longer. Short numbers have to grow.
    let is_long = level != SOL_SOCKET && matches!((level, name), (IP, 1 | 9 | 12 | 13 | 39 | 40) | (IPV6, 12 | 13));
    if is_long {
        return check(bsd::setsockopt(socket.fd, level, place, value, len.max(0) as u32)).map(|_| ());
    }
    let value = number(value, len)?;
    match check(bsd::setsockopt(socket.fd, level, place, (&raw const value).cast(), 4)) {
        // Windows takes buffers of any size, macOS has a limit.
        Err(_) if level == SOL_SOCKET && matches!(name, 0x1001 | 0x1002) => Ok(()),
        other => other.map(|_| ()),
    }
}
/// Returns the bytes of the value.
unsafe fn get_option(socket: &Socket, level: i32, name: i32) -> Result<Vec<u8>, i32> {
    let as_bytes = |n: i32| Ok(n.to_le_bytes().to_vec());
    if level == SOL_SOCKET {
        match name {
            SO_ERROR => {
                if let Connection::Failed(code) = socket.connection() {
                    return as_bytes(code);
                }
                return as_bytes(take_error(socket.fd));
            }
            SO_RCVTIMEO => return as_bytes(socket.state().receive_timeout as i32),
            SO_SNDTIMEO => return as_bytes(socket.state().send_timeout as i32),
            SO_REUSEADDR => return as_bytes(socket.state().reuses_address.into()),
            SO_EXCLUSIVEADDRUSE => return as_bytes(0),
            SO_MAX_MSG_SIZE => return as_bytes(65507),
            SO_CONNECT_TIME => return as_bytes(if socket.connection() == Connection::Done { 1 } else { -1 }),
            SO_LINGER | SO_DONTLINGER => {
                let (mut both, mut len) = ([0i32; 2], 8);
                check(bsd::getsockopt(socket.fd, SOL_SOCKET, SO_LINGER_SEC, both.as_mut_ptr().cast(), &mut len))?;
                if name == SO_DONTLINGER {
                    return as_bytes((both[0] == 0).into());
                }
                return as_bytes((both[0] != 0) as i32 | both[1] << 16);
            }
            SO_PROTOCOL_INFO => return Err(WSAENOPROTOOPT),
            _ => {}
        }
    }
    let Some((level, name)) = place(level, name)? else { return as_bytes(0) };
    let (mut value, mut len) = ([0u8; 64], 64);
    check(bsd::getsockopt(socket.fd, level, name, value.as_mut_ptr(), &mut len))?;
    let mut value = value[..len as usize].to_vec();
    if matches!((level, name), (SOL_SOCKET, 1 | 2 | 8 | 0x10 | 0x20 | 0x100) | (TCP, 1)) {
        // macOS gives the number of the flag in place of 1.
        value = i32::from(value.iter().any(|b| *b != 0)).to_le_bytes().to_vec();
    }
    Ok(value)
}

unsafe extern "win64" fn setsockopt(h: Handle, level: i32, name: i32, value: *const u8, len: i32) -> i32 {
    let result = get(h).and_then(|socket| set_option(&socket, level, name, value, len));
    match result {
        Ok(()) => 0,
        Err(code) => {
            if code == WSAENOPROTOOPT {
                once(format!("suttung: setsockopt does not know {level:#x}, {name:#x}"));
            }
            set_failure(code, SOCKET_ERROR)
        }
    }
}
unsafe extern "win64" fn getsockopt(h: Handle, level: i32, name: i32, out: *mut u8, len: *mut i32) -> i32 {
    if out.is_null() || len.is_null() {
        return set_failure(WSAEFAULT, SOCKET_ERROR);
    }
    match get(h).and_then(|socket| get_option(&socket, level, name)) {
        Ok(value) => {
            // Yes and no fit in one byte too.
            let n = value.len().min((*len).max(0) as usize);
            if n == 0 {
                return set_failure(WSAEFAULT, SOCKET_ERROR);
            }
            std::ptr::copy_nonoverlapping(value.as_ptr(), out, n);
            *len = n as i32;
            0
        }
        Err(code) => set_failure(code, SOCKET_ERROR),
    }
}

const FIONBIO: u32 = 0x8004_667e;
const FIONREAD: u32 = 0x4004_667f;
const SIOCATMARK: u32 = 0x4004_7307;
unsafe fn control(socket: &Socket, what: u32, value: *mut u32) -> Result<(), i32> {
    if value.is_null() {
        return Err(WSAEFAULT);
    }
    match what {
        FIONBIO => {
            let waits = *value == 0;
            if waits && socket.is_selected() {
                return Err(WSAEINVAL); // selected events need a socket that does not wait
            }
            socket.state().waits = waits;
            Ok(())
        }
        FIONREAD | SIOCATMARK => {
            let mut n: c_int = 0;
            check(ioctl(socket.fd, what as usize, &mut n))?;
            *value = n as u32;
            Ok(())
        }
        _ => Err(WSAEOPNOTSUPP),
    }
}
unsafe extern "win64" fn ioctlsocket(h: Handle, what: u32, value: *mut u32) -> i32 {
    match get(h).and_then(|socket| control(&socket, what, value)) {
        Ok(()) => 0,
        Err(code) => set_failure(code, SOCKET_ERROR),
    }
}

/// The functions that programs only get in this way, by the first part of their GUID.
fn extension(id: u32) -> Option<&'static str> {
    Some(match id {
        0xb536_7df1 => "AcceptEx",
        0xb536_7df2 => "GetAcceptExSockaddrs",
        0x25a2_07b9 => "ConnectEx",
        0x7fda_2e11 => "DisconnectEx",
        0xf689_d7c8 => "WSARecvMsg",
        0xa441_e712 => "WSASendMsg",
        _ => return None,
    })
}
/// Returns the bytes of the answer.
unsafe fn long_control(h: Handle, what: u32, input: *const u8, len: u32) -> Result<Vec<u8>, i32> {
    const EXTENSION_FUNCTION: u32 = 0xc800_0006;
    const BASE_HANDLE: u32 = 0x4800_0022;
    const KEEPALIVE_VALUES: u32 = 0x9800_0004;
    const UDP_CONNRESET: u32 = 0x9800_000c;
    const UDP_NETRESET: u32 = 0x9800_000f;
    const ROUTING_INTERFACE: u32 = 0xc800_0014;
    const INTERFACE_LIST: u32 = 0x4004_747f;
    let socket = get(h)?;
    let has = |n: u32| if input.is_null() || len < n { Err(WSAEFAULT) } else { Ok(()) };
    match what {
        FIONBIO => {
            has(4)?;
            control(&socket, what, input as *mut u32).map(|()| Vec::new())
        }
        FIONREAD | SIOCATMARK => {
            let mut value = 0;
            control(&socket, what, &mut value).map(|()| value.to_le_bytes().to_vec())
        }
        EXTENSION_FUNCTION => {
            has(16)?;
            let id = (input as *const u32).read_unaligned();
            let f = extension(id).and_then(super::winsock::lookup);
            if f.is_none() {
                once(format!("suttung: no socket function has the id {id:#x}"));
            }
            f.map(|f| f.to_le_bytes().to_vec()).ok_or(WSAEINVAL)
        }
        BASE_HANDLE => Ok(h.to_le_bytes().to_vec()),
        KEEPALIVE_VALUES => {
            has(12)?;
            let [on, idle, between] = (input as *const [u32; 3]).read_unaligned();
            set(socket.fd, SOL_SOCKET, 8, (on != 0) as c_int);
            if on != 0 {
                // Windows counts in milliseconds, macOS in seconds.
                set(socket.fd, TCP, 0x10, idle.div_ceil(1000).max(1) as c_int);
                set(socket.fd, TCP, 0x101, between.div_ceil(1000).max(1) as c_int);
            }
            Ok(Vec::new())
        }
        // Whether refused messages are errors for the next call. Those of connected sockets always are.
        UDP_CONNRESET | UDP_NETRESET => Ok(Vec::new()),
        ROUTING_INTERFACE => {
            let to = Address::from_windows(input, len as i32)?;
            super::adapters::address_towards(&to).map(|a| a.windows())
        }
        INTERFACE_LIST => Ok(super::adapters::interface_list()),
        _ => {
            once(format!("suttung: WSAIoctl does not know {what:#x}"));
            Err(WSAEOPNOTSUPP)
        }
    }
}
unsafe extern "win64" fn WSAIoctl(
    h: Handle, what: u32, input: *const u8, len: u32, out: *mut u8, room: u32, done: *mut u32,
    overlapped: *mut Overlapped, _routine: usize,
) -> i32 {
    let answer = match long_control(h, what, input, len) {
        Ok(answer) => answer,
        Err(code) => return set_failure(code, SOCKET_ERROR),
    };
    if !done.is_null() {
        *done = answer.len() as u32;
    }
    if answer.len() > room as usize || (out.is_null() && !answer.is_empty()) {
        return set_failure(WSAEFAULT, SOCKET_ERROR);
    }
    std::ptr::copy_nonoverlapping(answer.as_ptr(), out, answer.len());
    // It is never pending.
    if !overlapped.is_null() {
        Overlapped::set_count(overlapped, answer.len());
        Overlapped::set_status(overlapped, 0);
        if Overlapped::event(overlapped) & !1 != 0 {
            crate::sync::set_event(Overlapped::event(overlapped) & !1, true);
        }
    }
    0
}
