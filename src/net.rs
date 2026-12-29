//! The network: ws2_32, mswsock, iphlpapi and winhttp.
//!
//! `bsd` has the sockets of macOS, `socket` makes those of Windows from them, and `winsock` and
//! `options` have the functions that programs call. Names are in `names`, network adapters in
//! `adapters`, news about addresses in `changes`, and winhttp in `http`.
#![allow(non_snake_case)]
use crate::modules::api;
pub(crate) mod adapters;
mod bsd;
pub(crate) mod changes;
pub(crate) mod http;
pub(crate) mod names;
mod options;
pub(crate) mod socket;
pub(crate) mod winsock;
use changes::{CancelIPChangeNotify, NotifyAddrChange};

api! { lookup_changes: NotifyAddrChange CancelIPChangeNotify }
/// For ws2_32, wsock32 and mswsock.
pub fn lookup(name: &str) -> Option<usize> {
    winsock::lookup(name).or_else(|| options::lookup(name)).or_else(|| names::lookup(name))
}
pub fn lookup_adapters(name: &str) -> Option<usize> {
    adapters::lookup(name).or_else(|| lookup_changes(name))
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
    (54, "getprotobynumber"),
    (57, "gethostname"),
    (101, "WSAAsyncSelect"),
    (111, "WSAGetLastError"),
    (112, "WSASetLastError"),
    (115, "WSAStartup"),
    (116, "WSACleanup"),
    (151, "__WSAFDIsSet"),
];
