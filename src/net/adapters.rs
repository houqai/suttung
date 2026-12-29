//! The network adapters of the Mac, for iphlpapi and for programs that look for their own address.
use super::bsd::*;
use super::changes::{interfaces, Interface};
use super::names::text_of;
use crate::modules::api;
use std::ffi::{c_char, c_int, CStr};

api! {
    GetAdaptersAddresses GetAdaptersInfo GetNetworkParams GetBestInterface GetBestInterfaceEx if_nametoindex
    if_indextoname GetNumberOfInterfaces
}

const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NO_DATA: u32 = 232;
const ERROR_NETWORK_UNREACHABLE: u32 = 1231;

mod mac {
    use super::*;
    extern "C" {
        pub fn if_nametoindex(name: *const c_char) -> u32;
        pub fn if_indextoname(index: u32, out: *mut c_char) -> *mut c_char;
    }
}

struct Adapter {
    name: String,
    index: u32,
    hardware: Vec<u8>,
    is_loopback: bool,
    /// Each address with the number of bits that the network has.
    addresses: Vec<(Address, u8)>,
}

/// Only those that work and have an address. The Mac has many more for its own purposes.
fn adapters() -> Vec<Adapter> {
    const UP: u32 = 1;
    const LOOPBACK: u32 = 8;
    const RUNNING: u32 = 0x40;
    const AF_LINK: u8 = 18;
    let mut all: Vec<Adapter> = Vec::new();
    interfaces(|item: &Interface| unsafe {
        if item.flags & (UP | RUNNING) != UP | RUNNING || item.address.is_null() {
            return;
        }
        let name = CStr::from_ptr(item.name).to_string_lossy().into_owned();
        let adapter = match all.iter_mut().position(|a| a.name == name) {
            Some(i) => &mut all[i],
            None => {
                let index = mac::if_nametoindex(item.name);
                let is_loopback = item.flags & LOOPBACK != 0;
                all.push(Adapter { name, index, hardware: Vec::new(), is_loopback, addresses: Vec::new() });
                all.last_mut().unwrap()
            }
        };
        let family = *item.address.add(1);
        if family == AF_LINK {
            // sockaddr_dl: the lengths of the name and of the address, which follow each other.
            let (name, len) = (usize::from(*item.address.add(5)), usize::from(*item.address.add(6)));
            adapter.hardware = std::slice::from_raw_parts(item.address.add(8 + name), len.min(8)).to_vec();
        } else if let Some(address) = Address::from_mac(item.address) {
            let start = if address.family() == AF_INET6 { 8 } else { 4 };
            let mask = |i: usize| if item.mask.is_null() { 0 } else { *item.mask.add(start + i) };
            let bits = (0..address.ip().len()).map(|i| mask(i).count_ones() as u8).sum();
            adapter.addresses.push((address, bits));
        }
    });
    all.retain(|a| !a.addresses.is_empty());
    // That for the internet first, as programs often take the first one.
    let best = address_towards(&somewhere()).ok();
    all.sort_by_key(|a| (a.is_loopback, !a.addresses.iter().any(|(x, _)| best.is_some_and(|b| b.ip() == x.ip()))));
    all
}
/// A public address, only to find the way there. Nothing is sent.
fn somewhere() -> Address {
    let bytes = [2u8, 0, 0, 53, 198, 41, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0]; // a root server for names
    unsafe { Address::from_windows(bytes.as_ptr(), 16) }.unwrap()
}
/// The address that this computer would use to talk to another one.
pub fn address_towards(to: &Address) -> Result<Address, i32> {
    let fd = new_socket(to.family(), DGRAM, 0)?;
    // For this kind nothing is sent, but the way is chosen.
    let result = start_connection(fd, to).and_then(|_| own_address(fd));
    unsafe { crate::sys::close(fd) };
    let mut address = result?;
    address.forget_port();
    Ok(address)
}
/// All addresses that others can use, or that of the loopback if there are none.
pub fn own_addresses() -> Vec<Address> {
    let all = adapters();
    let of = |loopback: bool| -> Vec<Address> {
        let some = all.iter().filter(|a| a.is_loopback == loopback).flat_map(|a| &a.addresses).map(|(a, _)| *a);
        // Addresses that only work in one network need to be told which one.
        some.filter(|a| !(a.family() == AF_INET6 && a.ip()[0] == 0xfe)).collect()
    };
    let others = of(false);
    if others.is_empty() { of(true) } else { others }
}
/// INTERFACE_INFO for each IPv4 address: the flags, the address, that for all, and the mask.
pub fn interface_list() -> Vec<u8> {
    const UP: u32 = 1;
    const BROADCAST: u32 = 2;
    const LOOPBACK: u32 = 4;
    const MULTICAST: u32 = 0x10;
    let mut out = Vec::new();
    for adapter in adapters() {
        for (address, bits) in adapter.addresses.iter().filter(|(a, _)| a.family() == AF_INET) {
            let flags = UP | MULTICAST | if adapter.is_loopback { LOOPBACK } else { BROADCAST };
            let ip = u32::from_be_bytes(address.ip().try_into().unwrap());
            let mask = mask_of(*bits);
            out.extend(flags.to_le_bytes());
            for ip in [ip, ip | !mask, mask] {
                // Each has room for the longer addresses of IPv6.
                let mut one = [0u8; 24];
                one[0] = AF_INET as u8;
                one[4..8].copy_from_slice(&ip.to_be_bytes());
                out.extend(one);
            }
        }
    }
    out
}
fn mask_of(bits: u8) -> u32 {
    u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0)
}
/// The servers for names and the way to other networks, from the settings of macOS.
fn name_servers() -> Vec<Address> {
    let text = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let servers = text.lines().filter_map(|line| line.strip_prefix("nameserver")).filter_map(|t| t.trim().parse().ok());
    servers.map(|ip: std::net::IpAddr| {
        let mut bytes = [0u8; 28];
        match ip {
            std::net::IpAddr::V4(ip) => {
                bytes[0] = AF_INET as u8;
                bytes[4..8].copy_from_slice(&ip.octets());
            }
            std::net::IpAddr::V6(ip) => {
                bytes[0] = AF_INET6 as u8;
                bytes[8..24].copy_from_slice(&ip.octets());
            }
        }
        unsafe { Address::from_windows(bytes.as_ptr(), 28) }.unwrap()
    }).collect()
}

/// A block of memory for the program that has addresses inside. It is made at the place where it will be.
struct Block {
    base: usize,
    bytes: Vec<u8>,
}
impl Block {
    fn add(&mut self, data: &[u8]) -> usize {
        self.bytes.resize(self.bytes.len().next_multiple_of(8), 0);
        let at = self.bytes.len();
        self.bytes.extend_from_slice(data);
        at
    }
    fn put(&mut self, at: usize, data: &[u8]) {
        self.bytes[at..at + data.len()].copy_from_slice(data);
    }
    fn number(&mut self, at: usize, value: u32) {
        self.put(at, &value.to_le_bytes());
    }
    /// Stores the address of another part.
    fn point(&mut self, at: usize, to: usize) {
        self.put(at, &((self.base + to) as u64).to_le_bytes());
    }
    fn wide(&mut self, at: usize, text: &str) {
        let units: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let to = self.add(&units);
        self.point(at, to);
    }
    /// SOCKET_ADDRESS
    fn address(&mut self, at: usize, address: &Address) {
        let bytes = address.windows();
        let to = self.add(&bytes);
        self.point(at, to);
        self.number(at + 8, bytes.len() as u32);
    }
}
/// Copies the block if there is room, and tells the size in any case.
unsafe fn deliver(out: *mut u8, len: *mut u32, make: impl FnOnce(&mut Block)) -> u32 {
    if len.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut block = Block { base: out as usize, bytes: Vec::new() };
    make(&mut block);
    if block.bytes.is_empty() {
        return ERROR_NO_DATA;
    }
    let had = std::mem::replace(&mut *len, block.bytes.len() as u32);
    if out.is_null() || (had as usize) < block.bytes.len() {
        return ERROR_BUFFER_OVERFLOW;
    }
    std::ptr::copy_nonoverlapping(block.bytes.as_ptr(), out, block.bytes.len());
    0
}
const TYPE_ETHERNET: u32 = 6;
const TYPE_LOOPBACK: u32 = 24;
/// A name like those of Windows, which stays the same.
fn guid_of(adapter: &Adapter) -> String {
    format!("{{5E770000-0000-4000-8000-{:012X}}}", adapter.index)
}

unsafe extern "win64" fn GetAdaptersAddresses(family: u32, flags: u32, _reserved: usize, out: *mut u8, len: *mut u32) -> u32 {
    const SKIP_UNICAST: u32 = 1;
    const SKIP_DNS: u32 = 8;
    const SIZE: usize = 448;
    const UP: u32 = 1;
    let fits = |a: &Address| family == AF_UNSPEC as u32 || a.family() as u32 == family;
    let servers = name_servers();
    deliver(out, len, |block| {
        let mut last = None;
        for adapter in adapters() {
            let addresses: Vec<_> = adapter.addresses.iter().filter(|(a, _)| fits(a)).collect();
            if addresses.is_empty() {
                continue;
            }
            let at = block.add(&[0; SIZE]);
            if let Some(last) = last.replace(at) {
                block.point(last + 8, at);
            }
            let has = |family| adapter.addresses.iter().any(|(a, _)| a.family() == family);
            block.number(at, SIZE as u32);
            block.number(at + 4, if has(AF_INET) { adapter.index } else { 0 });
            let name = guid_of(&adapter).into_bytes().into_iter().chain([0]).collect::<Vec<u8>>();
            let name = block.add(&name);
            block.point(at + 16, name);
            block.wide(at + 56, "");
            block.wide(at + 64, if adapter.is_loopback { "Software Loopback Interface" } else { "Network Adapter" });
            block.wide(at + 72, &adapter.name);
            block.put(at + 80, &adapter.hardware);
            block.number(at + 88, adapter.hardware.len() as u32);
            block.number(at + 92, 0x80 | 0x100); // it works with both kinds of addresses
            block.number(at + 96, 1500);
            block.number(at + 100, if adapter.is_loopback { TYPE_LOOPBACK } else { TYPE_ETHERNET });
            block.number(at + 104, UP);
            block.number(at + 108, if has(AF_INET6) { adapter.index } else { 0 });
            for speed in [184, 192] {
                block.put(at + speed, &1_000_000_000u64.to_le_bytes());
            }
            block.number(at + 216, 25);
            block.number(at + 220, 25);
            block.number(at + 268, 1); // a connection that is always there
            if flags & SKIP_UNICAST == 0 {
                let mut place = at + 24;
                for (address, bits) in addresses {
                    const PREFERRED: u32 = 4;
                    let one = block.add(&[0; 64]);
                    block.number(one, 64);
                    block.point(place, one);
                    block.address(one + 16, address);
                    block.number(one + 32, 3); // both parts come from a server
                    block.number(one + 36, 3);
                    block.number(one + 40, PREFERRED);
                    for time in [44, 48, 52] {
                        block.number(one + time, u32::MAX);
                    }
                    block.put(one + 56, &[*bits]);
                    place = one + 8;
                }
            }
            if flags & SKIP_DNS == 0 && !adapter.is_loopback {
                let mut place = at + 48;
                for server in servers.iter().filter(|s| fits(s)) {
                    let one = block.add(&[0; 32]);
                    block.number(one, 32);
                    block.point(place, one);
                    block.address(one + 16, server);
                    place = one + 8;
                }
            }
        }
    })
}

/// Fills an IP_ADDR_STRING.
fn put_texts(block: &mut Block, at: usize, ip: &str, mask: &str) {
    block.put(at + 8, ip.as_bytes());
    block.put(at + 24, mask.as_bytes());
}
unsafe extern "win64" fn GetAdaptersInfo(out: *mut u8, len: *mut u32) -> u32 {
    const SIZE: usize = 704;
    deliver(out, len, |block| {
        let mut last = None;
        for adapter in adapters().iter().filter(|a| !a.is_loopback) {
            let list: Vec<_> = adapter.addresses.iter().filter(|(a, _)| a.family() == AF_INET).collect();
            if list.is_empty() {
                continue;
            }
            let at = block.add(&[0; SIZE]);
            if let Some(last) = last.replace(at) {
                block.point(last, at);
            }
            block.number(at + 8, adapter.index);
            block.put(at + 12, guid_of(adapter).as_bytes());
            block.put(at + 272, b"Network Adapter");
            block.number(at + 404, adapter.hardware.len() as u32);
            block.put(at + 408, &adapter.hardware);
            block.number(at + 416, adapter.index);
            block.number(at + 420, TYPE_ETHERNET);
            put_texts(block, at + 488, "0.0.0.0", "0.0.0.0");
            let mut place = at + 440;
            for (i, (address, bits)) in list.iter().enumerate() {
                if i > 0 {
                    let next = block.add(&[0; 48]);
                    block.point(place, next);
                    place = next;
                }
                let mask = std::net::Ipv4Addr::from(mask_of(*bits)).to_string();
                put_texts(block, place, &text_of(address), &mask);
            }
        }
    })
}
/// FIXED_INFO: the names of this computer and its servers for names.
unsafe extern "win64" fn GetNetworkParams(out: *mut u8, len: *mut u32) -> u32 {
    const SIZE: usize = 600;
    const HYBRID: u32 = 8;
    deliver(out, len, |block| {
        let at = block.add(&[0; SIZE]);
        block.put(at, b"suttung");
        block.number(at + 320, HYBRID);
        let mut place = at + 272;
        for (i, server) in name_servers().iter().filter(|s| s.family() == AF_INET).enumerate() {
            if i > 0 {
                let next = block.add(&[0; 48]);
                block.point(place, next);
                place = next;
            }
            put_texts(block, place, &text_of(server), "");
        }
    })
}
fn index_towards(to: &Address) -> Option<u32> {
    let own = address_towards(to).ok()?;
    adapters().iter().find(|a| a.addresses.iter().any(|(x, _)| x.ip() == own.ip())).map(|a| a.index)
}
unsafe extern "win64" fn GetBestInterfaceEx(address: *const u8, out: *mut u32) -> u32 {
    let Ok(to) = Address::from_windows(address, 28) else { return ERROR_INVALID_PARAMETER };
    let Some(index) = index_towards(&to) else { return ERROR_NETWORK_UNREACHABLE };
    *out = index;
    0
}
unsafe extern "win64" fn GetBestInterface(ip: u32, out: *mut u32) -> u32 {
    let mut address = [0u8; 28];
    address[0] = AF_INET as u8;
    address[4..8].copy_from_slice(&ip.to_ne_bytes());
    address[3] = 53;
    GetBestInterfaceEx(address.as_ptr(), out)
}
unsafe extern "win64" fn GetNumberOfInterfaces(out: *mut u32) -> u32 {
    *out = adapters().len() as u32;
    0
}
unsafe extern "win64" fn if_nametoindex(name: *const c_char) -> u32 {
    mac::if_nametoindex(name)
}
unsafe extern "win64" fn if_indextoname(index: u32, out: *mut c_char) -> *mut c_char {
    mac::if_indextoname(index as c_int as u32, out)
}
