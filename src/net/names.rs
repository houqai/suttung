//! Names and addresses: looking them up, and turning addresses into text and back.
use super::bsd::*;
use super::socket::set_failure;
use crate::kernel32::{fail, str_a, str_w, Bool};
use crate::modules::api;
use crate::sys;
use crate::thread::Blocking;
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::net::{Ipv4Addr, Ipv6Addr};

api! {
    gethostname GetHostNameW gethostbyname gethostbyaddr getaddrinfo GetAddrInfoW freeaddrinfo FreeAddrInfoW
    getnameinfo GetNameInfoW getservbyname getservbyport getprotobyname getprotobynumber
    htonl htons ntohl ntohs WSAHtonl WSAHtons WSANtohl WSANtohs inet_addr inet_ntoa inet_pton inet_ntop InetPtonW InetNtopW
    WSAStringToAddressA WSAStringToAddressW WSAAddressToStringA WSAAddressToStringW
}

const SOCKET_ERROR: i32 = -1;
const WSAHOST_NOT_FOUND: i32 = 11001;
const WSANO_DATA: i32 = 11004;
/// Not the name of the Mac, which often has that of its owner in it.
const OWN_NAME: &str = "suttung";

/// `struct addrinfo` of macOS. That of Windows has the same places, only the length is longer.
#[repr(C)]
struct Info {
    flags: c_int,
    family: c_int,
    kind: c_int,
    protocol: c_int,
    len: usize,
    name: *mut c_void,
    address: *mut u8,
    next: *mut Info,
}
narrow::unknown!(Info);
mod mac {
    use super::*;
    extern "C" {
        pub fn getaddrinfo(name: *const c_char, service: *const c_char, hints: *const Info, out: *mut *mut Info) -> c_int;
        pub fn freeaddrinfo(list: *mut Info);
        pub fn getnameinfo(
            address: *const u8, len: u32, host: *mut c_char, host_room: u32, service: *mut c_char, service_room: u32,
            flags: c_int,
        ) -> c_int;
    }
}

const PASSIVE: i32 = 1;
const WITH_NAME: i32 = 2;
const ONLY_NUMBERS: i32 = 4;
struct Found {
    kind: i32,
    protocol: i32,
    address: Address,
    name: Option<String>,
}
/// Looks up a name and a service. The numbers are those of Windows.
fn look_up(name: Option<&str>, service: Option<&str>, hints: [i32; 4]) -> Result<Vec<Found>, i32> {
    const SAME_FLAGS: i32 = PASSIVE | WITH_NAME | ONLY_NUMBERS | 0x100 | 0x400 | 0x800;
    let [flags, family, kind, protocol] = hints;
    let is_own = name.is_some_and(|name| name.is_empty() || name.eq_ignore_ascii_case(OWN_NAME));
    if is_own {
        return own(service, hints);
    }
    let family = match family {
        AF_UNSPEC | AF_INET => family,
        AF_INET6 => 30,
        _ => return Err(WSAEAFNOSUPPORT),
    };
    // macOS repeats every address for each kind of socket, Windows does not.
    let asked = if kind == 0 { STREAM } else { kind };
    let numeric_service = if flags & 8 != 0 { 0x1000 } else { 0 };
    let hints = Info {
        flags: flags & SAME_FLAGS | numeric_service,
        family,
        kind: asked,
        protocol: if kind == 0 { 0 } else { protocol },
        len: 0,
        name: std::ptr::null_mut(),
        address: std::ptr::null_mut(),
        next: std::ptr::null_mut(),
    };
    let text = |t: Option<&str>| t.map(|t| CString::new(t).map_err(|_| WSAHOST_NOT_FOUND)).transpose();
    let (name, service) = (text(name)?, text(service)?);
    let at = |t: &Option<CString>| t.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
    let mut first = std::ptr::null_mut();
    let code = {
        let _blocking = Blocking::enter();
        unsafe { mac::getaddrinfo(at(&name), at(&service), &hints, &mut first) }
    };
    if code != 0 {
        return Err(match code {
            2 => 11002, // try again
            3 => WSAEINVAL,
            4 => 11003,
            5 => WSAEAFNOSUPPORT,
            6 => 8, // no memory
            7 => WSANO_DATA,
            9 => 10109, // no such service
            10 => 10044,
            _ => WSAHOST_NOT_FOUND,
        });
    }
    let mut all = Vec::new();
    unsafe {
        let mut next = first;
        while let Some(info) = next.as_ref() {
            next = info.next;
            let Some(address) = Address::from_mac(info.address) else { continue };
            let name = (!info.name.is_null()).then(|| CStr::from_ptr(info.name.cast()).to_string_lossy().into_owned());
            all.push(Found { kind, protocol: if kind == 0 { protocol } else { info.protocol }, address, name });
        }
        mac::freeaddrinfo(first);
    }
    if all.is_empty() { Err(WSANO_DATA) } else { Ok(all) }
}
/// Programs look up their own name to find the addresses of this computer.
fn own(service: Option<&str>, hints: [i32; 4]) -> Result<Vec<Found>, i32> {
    let mut all = Vec::new();
    for address in super::adapters::own_addresses() {
        let ip = text_of(&address);
        if hints[1] == AF_UNSPEC || hints[1] == address.family() {
            all.extend(look_up(Some(&ip), service, [ONLY_NUMBERS, address.family(), hints[2], hints[3]])?);
        }
    }
    if hints[0] & WITH_NAME != 0 {
        if let Some(first) = all.first_mut() {
            first.name = Some(OWN_NAME.into());
        }
    }
    if all.is_empty() { Err(WSANO_DATA) } else { Ok(all) }
}
/// The IP address as text, without the port.
pub fn text_of(address: &Address) -> String {
    match address.ip() {
        ip if ip.len() == 4 => Ipv4Addr::from(<[u8; 4]>::try_from(ip).unwrap()).to_string(),
        ip => Ipv6Addr::from(<[u8; 16]>::try_from(ip).unwrap()).to_string(),
    }
}

/// Makes a list in the memory of the program, where each entry has its address right behind it.
unsafe fn make_list(found: Vec<Found>, wide: bool) -> *mut Info {
    const SIZE: usize = size_of::<Info>();
    let mut first = std::ptr::null_mut();
    for one in found.into_iter().rev() {
        let address = one.address.windows();
        let name: Vec<u8> = match one.name {
            Some(name) if wide => name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect(),
            Some(name) => name.into_bytes().into_iter().chain([0]).collect(),
            None => Vec::new(),
        };
        let at = sys::malloc(SIZE + 32 + name.len()) as *mut u8;
        std::ptr::copy_nonoverlapping(address.as_ptr(), at.add(SIZE), address.len());
        std::ptr::copy_nonoverlapping(name.as_ptr(), at.add(SIZE + 32), name.len());
        *(at as *mut Info) = Info {
            flags: 0,
            family: one.address.family(),
            kind: one.kind,
            protocol: one.protocol,
            len: address.len(),
            name: if name.is_empty() { std::ptr::null_mut() } else { at.add(SIZE + 32).cast() },
            address: at.add(SIZE),
            next: first,
        };
        first = at as *mut Info;
    }
    first
}
unsafe fn address_info(name: Option<String>, service: Option<String>, hints: *const Info, out: *mut *mut Info, wide: bool) -> i32 {
    *out = std::ptr::null_mut();
    if name.is_none() && service.is_none() {
        return fail(WSAHOST_NOT_FOUND as u32, WSAHOST_NOT_FOUND);
    }
    let hints = hints.as_ref().map_or([0; 4], |h| [h.flags, h.family, h.kind, h.protocol]);
    match look_up(name.as_deref(), service.as_deref(), hints) {
        Ok(found) => {
            *out = make_list(found, wide);
            0
        }
        Err(code) => fail(code as u32, code),
    }
}
unsafe extern "win64" fn getaddrinfo(name: *const i8, service: *const i8, hints: *const Info, out: *mut *mut Info) -> i32 {
    let text = |p: *const i8| (!p.is_null()).then(|| str_a(p));
    address_info(text(name), text(service), hints, out, false)
}
unsafe extern "win64" fn GetAddrInfoW(name: *const u16, service: *const u16, hints: *const Info, out: *mut *mut Info) -> i32 {
    let text = |p: *const u16| (!p.is_null()).then(|| str_w(p));
    address_info(text(name), text(service), hints, out, true)
}
unsafe extern "win64" fn freeaddrinfo(mut list: *mut Info) {
    while !list.is_null() {
        let next = (*list).next;
        sys::free(list.cast());
        list = next;
    }
}
unsafe extern "win64" fn FreeAddrInfoW(list: *mut Info) {
    freeaddrinfo(list)
}

/// Returns the name and the service of an address.
unsafe fn name_info(address: *const u8, len: i32, flags: i32) -> Result<(String, String), i32> {
    // The order of the flags differs.
    const FLAGS: [(i32, c_int); 5] = [(1, 1), (2, 2), (4, 4), (8, 8), (0x10, 0x10)];
    let address = Address::from_windows(address, len)?;
    let flags = FLAGS.iter().filter(|(own, _)| flags & own != 0).fold(0, |all, (_, mac)| all | mac);
    let (mut host, mut service) = ([0 as c_char; 1025], [0 as c_char; 32]);
    let code = {
        let _blocking = Blocking::enter();
        mac::getnameinfo(address.as_ptr(), address.len(), host.as_mut_ptr(), 1025, service.as_mut_ptr(), 32, flags)
    };
    if code != 0 {
        return Err(WSAHOST_NOT_FOUND);
    }
    let text = |t: &[c_char]| CStr::from_ptr(t.as_ptr()).to_string_lossy().into_owned();
    Ok((text(&host), text(&service)))
}
/// Copies text with a NUL if the program wants it and has room.
unsafe fn give<T: Copy>(text: &[T], out: *mut T, room: usize) -> Result<(), i32> {
    if out.is_null() || room == 0 {
        return Ok(());
    }
    if text.len() > room {
        return Err(122); // the buffer is too small
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    Ok(())
}
fn bytes(text: &str) -> Vec<u8> {
    text.bytes().chain([0]).collect()
}
fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
unsafe extern "win64" fn getnameinfo(
    address: *const u8, len: i32, host: *mut u8, host_room: u32, service: *mut u8, service_room: u32, flags: i32,
) -> i32 {
    let result = name_info(address, len, flags).and_then(|(name, port)| {
        give(&bytes(&name), host, host_room as usize)?;
        give(&bytes(&port), service, service_room as usize)
    });
    result.map_or_else(|code| fail(code as u32, code), |()| 0)
}
unsafe extern "win64" fn GetNameInfoW(
    address: *const u8, len: i32, host: *mut u16, host_room: u32, service: *mut u16, service_room: u32, flags: i32,
) -> i32 {
    let result = name_info(address, len, flags).and_then(|(name, port)| {
        give(&units(&name), host, host_room as usize)?;
        give(&units(&port), service, service_room as usize)
    });
    result.map_or_else(|code| fail(code as u32, code), |()| 0)
}

// --- The older functions. Each thread has room for one answer. ---

unsafe extern "win64" fn gethostname(out: *mut u8, room: i32) -> i32 {
    match give(&bytes(OWN_NAME), out, room.max(0) as usize) {
        Ok(()) if !out.is_null() && room > 0 => 0,
        _ => set_failure(WSAEFAULT, SOCKET_ERROR),
    }
}
unsafe extern "win64" fn GetHostNameW(out: *mut u16, room: i32) -> i32 {
    match give(&units(OWN_NAME), out, room.max(0) as usize) {
        Ok(()) if !out.is_null() && room > 0 => 0,
        _ => set_failure(WSAEFAULT, SOCKET_ERROR),
    }
}

thread_local! {
    static ANSWER: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    static TEXT: &'static RefCell<[u8; 16]> = crate::ucrt::lasting(RefCell::new([0; 16]));
}
/// HOSTENT, SERVENT or PROTOENT: a name, no other names, and two more words. Lists and texts follow them.
fn answer(name: &str, more: impl FnOnce(usize, &mut Vec<u64>) -> [u64; 2]) -> usize {
    ANSWER.with_borrow_mut(|memory| {
        // It must not move while the addresses in it are made.
        *memory = Vec::with_capacity(1024);
        let base = memory.as_ptr() as usize;
        memory.resize(5, 0); // the last one is the end of the empty list of other names
        let mut text = bytes(&name[..name.len().min(255)]);
        text.resize(text.len().next_multiple_of(8), 0);
        let name_at = base + memory.len() * 8;
        memory.extend(text.chunks(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())));
        let [third, fourth] = more(base, memory);
        memory[..4].copy_from_slice(&[name_at as u64, base as u64 + 32, third, fourth]);
        base
    })
}
fn host(name: &str, family: i32, addresses: &[Vec<u8>]) -> usize {
    answer(name, |base, memory| {
        let list = memory.len();
        let addresses = &addresses[..addresses.len().min(32)];
        let first = base + (list + addresses.len() + 1) * 8;
        memory.extend((0..addresses.len()).map(|i| (first + i * 16) as u64).chain([0]));
        for address in addresses {
            let mut room = [0u8; 16];
            room[..address.len()].copy_from_slice(address);
            memory.extend(room.chunks(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())));
        }
        let size = if family == AF_INET { 4 } else { 16 };
        [family as u64 | size << 16, (base + list * 8) as u64]
    })
}
unsafe extern "win64" fn gethostbyname(name: *const i8) -> usize {
    let name = if name.is_null() { String::new() } else { str_a(name) };
    match look_up(Some(&name), None, [WITH_NAME, AF_INET, STREAM, 0]) {
        Ok(found) => {
            let known = found[0].name.clone().unwrap_or(name);
            host(&known, AF_INET, &found.iter().map(|f| f.address.ip().to_vec()).collect::<Vec<_>>())
        }
        Err(code) => fail(code as u32, 0),
    }
}
unsafe extern "win64" fn gethostbyaddr(address: *const u8, len: i32, family: i32) -> usize {
    const NAME_REQUIRED: i32 = 4;
    let size = if family == AF_INET6 { 16 } else { 4 };
    if address.is_null() || len < size {
        return fail(WSAEFAULT as u32, 0);
    }
    let ip = std::slice::from_raw_parts(address, size as usize);
    let mut whole = [0u8; 28];
    whole[0] = family as u8;
    whole[if size == 4 { 4..8 } else { 8..24 }].copy_from_slice(ip);
    match name_info(whole.as_ptr(), 28, NAME_REQUIRED) {
        Ok((name, _)) => host(&name, family, &[ip.to_vec()]),
        Err(code) => fail(code as u32, 0),
    }
}

/// Those that programs ask for by name. All of them are the same for TCP and UDP.
const SERVICES: [(&str, u16); 12] = [
    ("echo", 7), ("ftp", 21), ("ssh", 22), ("telnet", 23), ("smtp", 25), ("domain", 53), ("http", 80), ("pop3", 110),
    ("ntp", 123), ("imap", 143), ("https", 443), ("ldap", 389),
];
fn service(found: Option<&(&str, u16)>, protocol: Option<String>) -> usize {
    let Some((name, port)) = found else { return fail(WSANO_DATA as u32, 0) };
    answer(name, |base, memory| {
        // The protocol comes before the port here.
        let at = base + memory.len() * 8;
        let mut text = [0u8; 8];
        let protocol = protocol.unwrap_or_else(|| "tcp".into());
        let n = protocol.len().min(7);
        text[..n].copy_from_slice(&protocol.as_bytes()[..n]);
        memory.push(u64::from_le_bytes(text));
        [at as u64, port.to_be().into()]
    })
}
unsafe extern "win64" fn getservbyname(name: *const i8, protocol: *const i8) -> usize {
    let name = str_a(name);
    service(SERVICES.iter().find(|(n, _)| *n == name), (!protocol.is_null()).then(|| str_a(protocol)))
}
unsafe extern "win64" fn getservbyport(port: i32, protocol: *const i8) -> usize {
    let port = u16::from_be(port as u16);
    service(SERVICES.iter().find(|(_, n)| *n == port), (!protocol.is_null()).then(|| str_a(protocol)))
}
const PROTOCOLS: [(&str, u64); 5] = [("ip", 0), ("icmp", 1), ("tcp", 6), ("udp", 17), ("ipv6", 41)];
fn protocol(found: Option<&(&str, u64)>) -> usize {
    found.map_or_else(|| fail(WSANO_DATA as u32, 0), |(name, number)| answer(name, |_, _| [*number, 0]))
}
unsafe extern "win64" fn getprotobyname(name: *const i8) -> usize {
    let name = str_a(name).to_lowercase();
    protocol(PROTOCOLS.iter().find(|(n, _)| *n == name))
}
unsafe extern "win64" fn getprotobynumber(number: i32) -> usize {
    protocol(PROTOCOLS.iter().find(|(_, n)| *n == number as u64))
}

// --- Numbers and text ---

unsafe extern "win64" fn htonl(v: u32) -> u32 {
    v.to_be()
}
unsafe extern "win64" fn htons(v: u16) -> u16 {
    v.to_be()
}
unsafe extern "win64" fn ntohl(v: u32) -> u32 {
    u32::from_be(v)
}
unsafe extern "win64" fn ntohs(v: u16) -> u16 {
    u16::from_be(v)
}
unsafe extern "win64" fn WSAHtonl(_socket: usize, v: u32, out: *mut u32) -> i32 {
    *out = v.to_be();
    0
}
unsafe extern "win64" fn WSAHtons(_socket: usize, v: u16, out: *mut u16) -> i32 {
    *out = v.to_be();
    0
}
unsafe extern "win64" fn WSANtohl(socket: usize, v: u32, out: *mut u32) -> i32 {
    WSAHtonl(socket, v, out)
}
unsafe extern "win64" fn WSANtohs(socket: usize, v: u16, out: *mut u16) -> i32 {
    WSAHtons(socket, v, out)
}
unsafe extern "win64" fn inet_addr(text: *const i8) -> u32 {
    let address: Result<Ipv4Addr, _> = str_a(text).trim().parse();
    address.map_or(u32::MAX, |a| u32::from_ne_bytes(a.octets()))
}
unsafe extern "win64" fn inet_ntoa(address: u32) -> *const u8 {
    let text = bytes(&Ipv4Addr::from(address.to_ne_bytes()).to_string());
    TEXT.with(|room| {
        let mut room = room.borrow_mut();
        room[..text.len()].copy_from_slice(&text);
        room.as_ptr()
    })
}
fn parse_ip(family: i32, text: &str) -> Result<Option<Vec<u8>>, i32> {
    match family {
        AF_INET => Ok(text.parse::<Ipv4Addr>().ok().map(|a| a.octets().to_vec())),
        AF_INET6 => Ok(text.parse::<Ipv6Addr>().ok().map(|a| a.octets().to_vec())),
        _ => Err(WSAEAFNOSUPPORT),
    }
}
/// Returns 1, or 0 if the text is not an address.
unsafe fn to_ip(family: i32, text: &str, out: *mut u8) -> i32 {
    match parse_ip(family, text) {
        Ok(Some(ip)) => {
            std::ptr::copy_nonoverlapping(ip.as_ptr(), out, ip.len());
            1
        }
        Ok(None) => 0,
        Err(code) => set_failure(code, -1),
    }
}
unsafe extern "win64" fn inet_pton(family: i32, text: *const i8, out: *mut u8) -> i32 {
    to_ip(family, &str_a(text), out)
}
unsafe extern "win64" fn InetPtonW(family: i32, text: *const u16, out: *mut u8) -> i32 {
    to_ip(family, &str_w(text), out)
}
unsafe fn ip_text(family: i32, ip: *const u8) -> Result<String, i32> {
    match family {
        AF_INET => Ok(Ipv4Addr::from((ip as *const [u8; 4]).read_unaligned()).to_string()),
        AF_INET6 => Ok(Ipv6Addr::from((ip as *const [u8; 16]).read_unaligned()).to_string()),
        _ => Err(WSAEAFNOSUPPORT),
    }
}
unsafe fn write_ip<T: Copy>(family: i32, ip: *const u8, out: *mut T, room: usize, encode: fn(&str) -> Vec<T>) -> *mut T {
    let result = ip_text(family, ip).and_then(|text| {
        let text = encode(&text);
        if room < text.len() { Err(WSAEINVAL) } else { give(&text, out, room) }
    });
    result.map_or_else(|code| set_failure(code, std::ptr::null_mut()), |()| out)
}
unsafe extern "win64" fn inet_ntop(family: i32, ip: *const u8, out: *mut u8, room: usize) -> *mut u8 {
    write_ip(family, ip, out, room, bytes)
}
unsafe extern "win64" fn InetNtopW(family: i32, ip: *const u8, out: *mut u16, room: usize) -> *mut u16 {
    write_ip(family, ip, out, room, units)
}

/// An address with a port, as in "192.0.2.1:80" and "[2001:db8::1]:80".
fn parse_address(family: i32, text: &str) -> Result<Vec<u8>, i32> {
    let (ip, port) = match family {
        AF_INET => text.split_once(':').unwrap_or((text, "0")),
        AF_INET6 => match text.strip_prefix('[').and_then(|t| t.split_once(']')) {
            Some((ip, rest)) => (ip, rest.strip_prefix(':').unwrap_or("0")),
            None => (text, "0"),
        },
        _ => return Err(WSAEINVAL),
    };
    let ip = parse_ip(family, ip)?.ok_or(WSAEINVAL)?;
    let port: u16 = port.parse().map_err(|_| WSAEINVAL)?;
    let mut out = vec![0u8; if family == AF_INET { 16 } else { 28 }];
    out[0] = family as u8;
    out[2..4].copy_from_slice(&port.to_be_bytes());
    let at = if family == AF_INET { 4 } else { 8 };
    out[at..at + ip.len()].copy_from_slice(&ip);
    Ok(out)
}
unsafe fn string_to_address(text: &str, family: i32, out: *mut u8, len: *mut i32) -> i32 {
    match parse_address(family, text) {
        Ok(address) => {
            let fits = *len as usize >= address.len();
            *len = address.len() as i32;
            if !fits {
                return set_failure(WSAEFAULT, SOCKET_ERROR);
            }
            std::ptr::copy_nonoverlapping(address.as_ptr(), out, address.len());
            0
        }
        Err(code) => set_failure(code, SOCKET_ERROR),
    }
}
unsafe extern "win64" fn WSAStringToAddressA(text: *const i8, family: i32, _protocol: usize, out: *mut u8, len: *mut i32) -> i32 {
    string_to_address(&str_a(text), family, out, len)
}
unsafe extern "win64" fn WSAStringToAddressW(text: *const u16, family: i32, _protocol: usize, out: *mut u8, len: *mut i32) -> i32 {
    string_to_address(&str_w(text), family, out, len)
}
unsafe fn address_to_string<T: Copy>(address: *const u8, len: u32, out: *mut T, room: *mut u32, encode: fn(&str) -> Vec<T>) -> i32 {
    let address = match Address::from_windows(address, len as i32) {
        Ok(address) => address,
        Err(code) => return set_failure(code, SOCKET_ERROR),
    };
    let bytes = address.windows();
    let port = u16::from_be_bytes([bytes[2], bytes[3]]);
    let text = match (text_of(&address), port) {
        (ip, 0) => ip,
        (ip, port) if address.family() == AF_INET => format!("{ip}:{port}"),
        (ip, port) => format!("[{ip}]:{port}"),
    };
    let text = encode(&text);
    let had = std::mem::replace(&mut *room, text.len() as u32);
    if (had as usize) < text.len() || out.is_null() {
        return set_failure(WSAEFAULT, SOCKET_ERROR);
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    0
}
unsafe extern "win64" fn WSAAddressToStringA(address: *const u8, len: u32, _protocol: usize, out: *mut u8, room: *mut u32) -> i32 {
    address_to_string(address, len, out, room, bytes)
}
unsafe extern "win64" fn WSAAddressToStringW(address: *const u8, len: u32, _protocol: usize, out: *mut u16, room: *mut u32) -> i32 {
    address_to_string(address, len, out, room, units)
}

/// Whether the answer of a function is a yes. Used by functions of other DLLs.
pub fn is_online() -> Bool {
    super::adapters::own_addresses().iter().any(|a| a.ip()[0] != 127) as Bool
}
