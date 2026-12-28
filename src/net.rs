//! The network and certificates: ws2_32, winhttp, iphlpapi, crypt32 and bcrypt.
//!
//! There is no network yet. Programs find a computer that is not connected.
#![allow(non_snake_case)]
use crate::kernel32::{fail, Bool};
use crate::modules::{api, Handle};
use std::cell::Cell;
use std::ffi::c_void;

const WSAENETDOWN: i32 = 10050;
const WSAHOST_NOT_FOUND: i32 = 11001;
const INVALID_SOCKET: usize = usize::MAX;
const SOCKET_ERROR: i32 = -1;
const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;

api! {
    WSAStartup WSACleanup WSAGetLastError WSASetLastError socket WSASocketA WSASocketW closesocket shutdown
    bind connect listen accept send sendto recv recvfrom select ioctlsocket WSAIoctl WSAPoll getsockopt setsockopt
    getsockname getpeername WSASend WSARecv WSACreateEvent WSACloseEvent WSAEventSelect WSAEnumNetworkEvents
    WSAWaitForMultipleEvents __WSAFDIsSet gethostname gethostbyname gethostbyaddr getaddrinfo GetAddrInfoW freeaddrinfo
    FreeAddrInfoW getnameinfo getservbyname getservbyport getprotobyname
    htonl htons ntohl ntohs inet_addr inet_ntoa inet_pton inet_ntop
    WinHttpOpen WinHttpSetStatusCallback WinHttpGetIEProxyConfigForCurrentUser WinHttpGetDefaultProxyConfiguration
    WinHttpSetOption WinHttpConnect WinHttpSendRequest WinHttpQueryHeaders WinHttpReceiveResponse WinHttpOpenRequest
    WinHttpCloseHandle WinHttpReadData WinHttpSetTimeouts WinHttpWriteData WinHttpQueryDataAvailable
    WinHttpAddRequestHeaders WinHttpQueryOption WinHttpCrackUrl NotifyAddrChange
    GetAdaptersAddresses GetAdaptersInfo GetNetworkParams
    CertOpenStore CertOpenSystemStoreW CertOpenSystemStoreA CertCloseStore CertEnumCertificatesInStore
    CertFindCertificateInStore CertFreeCertificateContext CertDuplicateCertificateContext
    BCryptGenRandom BCryptOpenAlgorithmProvider BCryptCloseAlgorithmProvider
}
pub const ORDINALS: &[(u16, &str)] = &[
    (1, "accept"),
    (2, "bind"),
    (3, "closesocket"),
    (4, "connect"),
    (5, "getpeername"),
    (6, "getsockname"),
    (7, "getsockopt"),
    (8, "htonl"),
    (9, "htons"),
    (10, "ioctlsocket"),
    (11, "inet_addr"),
    (12, "inet_ntoa"),
    (13, "listen"),
    (14, "ntohl"),
    (15, "ntohs"),
    (16, "recv"),
    (17, "recvfrom"),
    (18, "select"),
    (19, "send"),
    (20, "sendto"),
    (21, "setsockopt"),
    (22, "shutdown"),
    (23, "socket"),
    (51, "gethostbyaddr"),
    (52, "gethostbyname"),
    (53, "getprotobyname"),
    (55, "getservbyname"),
    (56, "getservbyport"),
    (57, "gethostname"),
    (111, "WSAGetLastError"),
    (112, "WSASetLastError"),
    (115, "WSAStartup"),
    (116, "WSACleanup"),
    (151, "__WSAFDIsSet"),
];

thread_local! {
    static ERROR: Cell<i32> = const { Cell::new(0) };
}
fn no_network<T>(result: T) -> T {
    ERROR.set(WSAENETDOWN);
    result
}

// --- Sockets ---

/// Writes the versions 2.2, the two texts, and zeros.
unsafe extern "win64" fn WSAStartup(_version: u16, out: *mut u8) -> i32 {
    const SIZE: usize = 408;
    std::ptr::write_bytes(out, 0, SIZE);
    *(out as *mut [u16; 2]) = [0x202, 0x202];
    0
}
unsafe extern "win64" fn WSACleanup() -> i32 {
    0
}
unsafe extern "win64" fn WSAGetLastError() -> i32 {
    ERROR.get()
}
unsafe extern "win64" fn WSASetLastError(code: i32) {
    ERROR.set(code)
}
unsafe extern "win64" fn socket(_family: i32, _kind: i32, _protocol: i32) -> usize {
    no_network(INVALID_SOCKET)
}
unsafe extern "win64" fn WSASocketA(_family: i32, _kind: i32, _protocol: i32, _info: usize, _group: u32, _flags: u32) -> usize {
    no_network(INVALID_SOCKET)
}
unsafe extern "win64" fn WSASocketW(_family: i32, _kind: i32, _protocol: i32, _info: usize, _group: u32, _flags: u32) -> usize {
    no_network(INVALID_SOCKET)
}
unsafe extern "win64" fn accept(_socket: usize, _address: usize, _len: usize) -> usize {
    no_network(INVALID_SOCKET)
}
/// Functions that need a socket. Nobody can have one.
macro_rules! need_socket {
    ($($name:ident)*) => {
        $(unsafe extern "win64" fn $name() -> i32 {
            no_network(SOCKET_ERROR)
        })*
    };
}
need_socket! {
    closesocket shutdown bind connect listen send sendto recv recvfrom select ioctlsocket WSAIoctl WSAPoll getsockopt
    setsockopt getsockname getpeername WSASend WSARecv WSAEventSelect WSAEnumNetworkEvents
}
unsafe extern "win64" fn __WSAFDIsSet(_socket: usize, _set: usize) -> i32 {
    0
}
unsafe extern "win64" fn WSACreateEvent() -> Handle {
    crate::sync::new_event(false)
}
unsafe extern "win64" fn WSACloseEvent(event: Handle) -> Bool {
    crate::sync::close(event) as Bool
}
unsafe extern "win64" fn WSAWaitForMultipleEvents(_n: u32, _events: usize, _all: Bool, _ms: u32, _alertable: Bool) -> u32 {
    no_network(u32::MAX)
}

// --- Names and addresses ---

unsafe extern "win64" fn gethostname(out: *mut u8, room: i32) -> i32 {
    const NAME: &[u8] = b"suttung\0";
    const WSAEFAULT: i32 = 10014;
    if (room as usize) < NAME.len() {
        ERROR.set(WSAEFAULT);
        return SOCKET_ERROR;
    }
    std::ptr::copy_nonoverlapping(NAME.as_ptr(), out, NAME.len());
    0
}
macro_rules! not_found {
    ($($name:ident)*) => {
        $(unsafe extern "win64" fn $name() -> usize {
            ERROR.set(WSAHOST_NOT_FOUND);
            0
        })*
    };
}
not_found! { gethostbyname gethostbyaddr getservbyname getservbyport getprotobyname inet_ntoa }

unsafe extern "win64" fn getaddrinfo(_name: usize, _service: usize, _hints: usize, out: *mut usize) -> i32 {
    *out = 0;
    ERROR.set(WSAHOST_NOT_FOUND);
    WSAHOST_NOT_FOUND
}
unsafe extern "win64" fn GetAddrInfoW(name: usize, service: usize, hints: usize, out: *mut usize) -> i32 {
    getaddrinfo(name, service, hints, out)
}
unsafe extern "win64" fn freeaddrinfo(_list: usize) {}
unsafe extern "win64" fn FreeAddrInfoW(_list: usize) {}
unsafe extern "win64" fn getnameinfo(
    _address: usize, _len: i32, _host: usize, _host_room: u32, _service: usize, _service_room: u32, _flags: i32,
) -> i32 {
    WSAHOST_NOT_FOUND
}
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
const AF_INET: i32 = 2;
const AF_INET6: i32 = 23;
unsafe extern "win64" fn inet_addr(text: *const i8) -> u32 {
    let address: Result<std::net::Ipv4Addr, _> = crate::kernel32::str_a(text).parse();
    address.map_or(u32::MAX, |a| u32::from_ne_bytes(a.octets()))
}
/// Returns 1, or 0 if the text is not an address.
unsafe extern "win64" fn inet_pton(family: i32, text: *const i8, out: *mut u8) -> i32 {
    let text = crate::kernel32::str_a(text);
    let bytes = match family {
        AF_INET => text.parse::<std::net::Ipv4Addr>().map(|a| a.octets().to_vec()),
        AF_INET6 => text.parse::<std::net::Ipv6Addr>().map(|a| a.octets().to_vec()),
        _ => return no_network(-1),
    };
    let Ok(bytes) = bytes else { return 0 };
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    1
}
unsafe extern "win64" fn inet_ntop(family: i32, address: *const u8, out: *mut u8, room: usize) -> *mut u8 {
    let text = match family {
        AF_INET => std::net::Ipv4Addr::from(*(address as *const [u8; 4])).to_string(),
        AF_INET6 => std::net::Ipv6Addr::from(*(address as *const [u8; 16])).to_string(),
        _ => return no_network(std::ptr::null_mut()),
    };
    if text.len() >= room {
        return no_network(std::ptr::null_mut());
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    *out.add(text.len()) = 0;
    out
}

// --- winhttp and iphlpapi ---

unsafe extern "win64" fn WinHttpOpen(_agent: usize, _access: u32, _proxy: usize, _bypass: usize, _flags: u32) -> usize {
    const ERROR_NOT_SUPPORTED: u32 = 50;
    fail(ERROR_NOT_SUPPORTED, 0)
}
/// Nobody has a handle for it.
unsafe extern "win64" fn WinHttpSetStatusCallback(_handle: usize, _callback: usize, _which: u32, _reserved: usize) -> usize {
    const ERROR_INVALID_HANDLE: u32 = 6;
    const INVALID_CALLBACK: usize = usize::MAX;
    fail(ERROR_INVALID_HANDLE, INVALID_CALLBACK)
}
/// Functions for connections, which cannot exist.
macro_rules! no_connection {
    ($($name:ident)*) => {
        $(unsafe extern "win64" fn $name() -> usize {
            const ERROR_INVALID_HANDLE: u32 = 6;
            fail(ERROR_INVALID_HANDLE, 0)
        })*
    };
}
no_connection! {
    WinHttpSetOption WinHttpConnect WinHttpSendRequest WinHttpQueryHeaders WinHttpReceiveResponse WinHttpOpenRequest
    WinHttpCloseHandle WinHttpReadData WinHttpSetTimeouts WinHttpWriteData WinHttpQueryDataAvailable
    WinHttpAddRequestHeaders WinHttpQueryOption
}
unsafe extern "win64" fn WinHttpCrackUrl(_url: usize, _len: u32, _flags: u32, _out: usize) -> Bool {
    const ERROR_WINHTTP_INVALID_URL: u32 = 12005;
    fail(ERROR_WINHTTP_INVALID_URL, 0)
}
unsafe extern "win64" fn NotifyAddrChange(_out: usize, _overlapped: usize) -> u32 {
    const ERROR_NOT_SUPPORTED: u32 = 50;
    ERROR_NOT_SUPPORTED
}
/// No proxy.
unsafe extern "win64" fn WinHttpGetIEProxyConfigForCurrentUser(out: *mut [usize; 4]) -> Bool {
    *out = [0; 4];
    1
}
unsafe extern "win64" fn WinHttpGetDefaultProxyConfiguration(out: *mut [usize; 3]) -> Bool {
    const NO_PROXY: usize = 1;
    *out = [NO_PROXY, 0, 0];
    1
}
const ERROR_NO_DATA: u32 = 232;
unsafe extern "win64" fn GetAdaptersAddresses(_family: u32, _flags: u32, _reserved: usize, _out: usize, _len: usize) -> u32 {
    ERROR_NO_DATA
}
unsafe extern "win64" fn GetAdaptersInfo(_out: usize, _len: usize) -> u32 {
    ERROR_NO_DATA
}
unsafe extern "win64" fn GetNetworkParams(_out: usize, _len: usize) -> u32 {
    ERROR_NO_DATA
}

// --- crypt32: all lists of certificates are empty ---

const EMPTY_STORE: Handle = 0x5e80_0000;
unsafe extern "win64" fn CertOpenStore(_provider: usize, _encoding: u32, _key: usize, _flags: u32, _parameter: usize) -> Handle {
    EMPTY_STORE
}
unsafe extern "win64" fn CertOpenSystemStoreW(_provider: usize, _name: usize) -> Handle {
    EMPTY_STORE
}
unsafe extern "win64" fn CertOpenSystemStoreA(_provider: usize, _name: usize) -> Handle {
    EMPTY_STORE
}
unsafe extern "win64" fn CertCloseStore(_store: Handle, _flags: u32) -> Bool {
    1
}
unsafe extern "win64" fn CertEnumCertificatesInStore(_store: Handle, _previous: usize) -> usize {
    fail(CRYPT_E_NOT_FOUND, 0)
}
unsafe extern "win64" fn CertFindCertificateInStore(
    _store: Handle, _encoding: u32, _flags: u32, _kind: u32, _wanted: usize, _previous: usize,
) -> usize {
    fail(CRYPT_E_NOT_FOUND, 0)
}
unsafe extern "win64" fn CertFreeCertificateContext(_certificate: usize) -> Bool {
    1
}
unsafe extern "win64" fn CertDuplicateCertificateContext(certificate: usize) -> usize {
    certificate
}

// --- bcrypt ---

unsafe extern "win64" fn BCryptGenRandom(_algorithm: usize, out: *mut c_void, len: u32, _flags: u32) -> u32 {
    extern "C" {
        fn arc4random_buf(p: *mut c_void, n: usize);
    }
    arc4random_buf(out, len as usize);
    0
}
unsafe extern "win64" fn BCryptOpenAlgorithmProvider(out: *mut usize, _name: usize, _provider: usize, _flags: u32) -> u32 {
    *out = 0;
    STATUS_NOT_SUPPORTED
}
unsafe extern "win64" fn BCryptCloseAlgorithmProvider(_algorithm: usize, _flags: u32) -> u32 {
    0
}
