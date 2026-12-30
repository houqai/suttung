//! Functions of many DLLs that programs seldom need, or that have nothing to tell here: rpcrt4,
//! sensapi, sfc, tbs and wevtapi as a whole, and some of kernel32, user32, shlwapi, crypt32 and others.
#![allow(non_snake_case)]
use crate::kernel32::{fail, str_a, str_w, Bool, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::modules::{api, Handle};
use crate::sys;
use gunnlod::com::Guid;
use gunnlod::once;
use std::ffi::{c_int, c_void};

const ERROR_NOT_SUPPORTED: u32 = 50;

// --- kernel32 ---

api! {
    lookup_kernel: CreateActCtxW ActivateActCtx DeactivateActCtx ReleaseActCtx StartThreadpoolIo
}
/// Only the versions of DLLs depend on these contexts, and there is one of each here.
const CONTEXT: Handle = 0x5ac7_0000;
unsafe extern "win64" fn CreateActCtxW(_what: usize) -> Handle {
    CONTEXT
}
unsafe extern "win64" fn ActivateActCtx(_context: Handle, cookie: *mut usize) -> Bool {
    if cookie.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    *cookie = 1;
    1
}
unsafe extern "win64" fn DeactivateActCtx(_flags: u32, _cookie: usize) -> Bool {
    1
}
unsafe extern "win64" fn ReleaseActCtx(_context: Handle) {}
/// Nobody has such an object, since CreateThreadpoolIo is missing.
unsafe extern "win64" fn StartThreadpoolIo(_io: usize) {}

// --- user32 ---

api! { lookup_user: wsprintfW }
/// The text never has more than 1024 characters, with the NUL.
unsafe extern "win64" fn wide_format(out: *mut u16, format: *const u16, args: *const u64) -> c_int {
    const MOST: usize = 1024;
    let mut text = [0u16; MOST];
    let n = crate::ucrt::more::_vsnwprintf(text.as_mut_ptr(), MOST - 1, format, args);
    let n = if n < 0 { MOST - 1 } else { n as usize };
    text[n] = 0;
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, n + 1);
    n as c_int
}
/// Puts the arguments that came in registers before the others, which makes a list of them all.
#[unsafe(naked)]
unsafe extern "win64" fn wsprintfW(_out: *mut u16, _format: *const u16) -> c_int {
    std::arch::naked_asm!(
        "mov [rsp + 24], r8", "mov [rsp + 32], r9", "lea r8, [rsp + 24]", "jmp {format}", format = sym wide_format
    )
}

// --- shlwapi ---

api! {
    lookup_paths: PathCombineA PathStripPathA PathRemoveFileSpecA PathFindExtensionW PathRemoveExtensionW
    PathStripToRootW PathIsUNCW SHStrDupW AssocQueryStringW
}
const MAX_PATH: usize = 260;
unsafe extern "win64" fn PathCombineA(out: *mut u8, folder: *const i8, file: *const i8) -> *mut u8 {
    let text = |p: *const i8| if p.is_null() { String::new() } else { str_a(p) };
    let (folder, file) = (text(folder), text(file));
    let is_whole = file.starts_with("\\\\") || file.as_bytes().get(1) == Some(&b':');
    let path = if folder.is_empty() || is_whole {
        file
    } else if let Some(rest) = file.strip_prefix('\\') {
        // From the root of the same drive.
        format!("{}\\{rest}", folder.get(..2).filter(|d| d.ends_with(':')).unwrap_or(""))
    } else {
        format!("{}\\{file}", folder.trim_end_matches('\\'))
    };
    // Parts like ".." are taken out without looking at the disk.
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('\\') {
        match part {
            "." => {}
            ".." if parts.len() > 1 => _ = parts.pop(),
            ".." => {}
            _ => parts.push(part),
        }
    }
    let mut path = parts.join("\\");
    if path.len() == 2 && path.ends_with(':') {
        path.push('\\');
    }
    if path.is_empty() || path.len() >= MAX_PATH {
        *out = 0;
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(path.as_ptr(), out, path.len());
    *out.add(path.len()) = 0;
    out
}
unsafe extern "win64" fn PathStripPathA(path: *mut u8) {
    let text = str_a(path.cast());
    let start = text.rfind(['\\', '/', ':']).map_or(0, |i| i + 1);
    if start < text.len() {
        std::ptr::copy(path.add(start), path, text.len() - start + 1);
    }
}
/// Cuts off the last part. Returns whether there was one.
unsafe extern "win64" fn PathRemoveFileSpecA(path: *mut u8) -> i32 {
    let text = str_a(path.cast());
    let end = match text.rfind(['\\', '/']) {
        // The root keeps its backslash.
        Some(at) if at == 0 || text[..at].ends_with(':') => at + 1,
        Some(at) => at,
        None => 0,
    };
    let is_shorter = end < text.len();
    if is_shorter {
        *path.add(end) = 0;
    }
    is_shorter.into()
}
unsafe extern "win64" fn PathFindExtensionW(path: *mut u16) -> *mut u16 {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut len = 0usize;
    let mut dot = None;
    while *path.add(len) != 0 {
        match *path.add(len) {
            0x2e => dot = Some(len),
            0x5c | 0x2f | 0x3a => dot = None,
            _ => {}
        }
        len += 1;
    }
    path.add(dot.unwrap_or(len))
}
unsafe extern "win64" fn PathRemoveExtensionW(path: *mut u16) {
    let ext = PathFindExtensionW(path);
    if !ext.is_null() {
        *ext = 0;
    }
}
unsafe extern "win64" fn PathStripToRootW(path: *mut u16) -> Bool {
    if path.is_null() {
        return 0;
    }
    let text = str_w(path);
    let end = if text.as_bytes().get(1) == Some(&b':') {
        if text.as_bytes().get(2).is_some_and(|c| *c == b'\\' || *c == b'/') { 3 } else { 2 }
    } else if text.starts_with("\\\\") {
        let mut slashes = 0;
        let mut cut = text.len();
        for (i, c) in text.char_indices().skip(2) {
            if c == '\\' {
                slashes += 1;
                if slashes == 2 {
                    cut = i;
                    break;
                }
            }
        }
        cut
    } else {
        return 0;
    };
    let units: Vec<u16> = text[..end].encode_utf16().collect();
    std::ptr::copy_nonoverlapping(units.as_ptr(), path, units.len());
    *path.add(units.len()) = 0;
    1
}
unsafe extern "win64" fn PathIsUNCW(path: *const u16) -> Bool {
    (!path.is_null() && str_w(path).starts_with("\\\\")) as Bool
}
unsafe extern "win64" fn SHStrDupW(text: *const u16, out: *mut *mut u16) -> u32 {
    const E_OUTOFMEMORY: u32 = 0x8007_000e;
    if text.is_null() || out.is_null() {
        return 0x8007_0057;
    }
    let mut len = 0usize;
    while *text.add(len) != 0 {
        len += 1;
    }
    let p = sys::malloc((len + 1) * 2).cast::<u16>();
    if p.is_null() {
        *out = std::ptr::null_mut();
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(text, p, len + 1);
    *out = p;
    0
}
/// No kind of file belongs to a program.
unsafe extern "win64" fn AssocQueryStringW(
    _flags: u32, _what: u32, _kind: usize, _extra: usize, _out: usize, _len: usize,
) -> u32 {
    const NO_ASSOCIATION: u32 = 0x8007_0483;
    NO_ASSOCIATION
}

// --- rpcrt4 ---

api! { lookup_rpc: UuidCreate UuidToStringA RpcStringFreeA }
unsafe extern "win64" fn UuidCreate(out: *mut Guid) -> u32 {
    crate::ole32::CoCreateGuid(out)
}
unsafe extern "win64" fn UuidToStringA(id: *const Guid, out: *mut *mut u8) -> u32 {
    const RPC_S_OUT_OF_MEMORY: u32 = 14;
    let text = crate::ole32::format_guid(*id).trim_matches(['{', '}']).to_lowercase();
    *out = sys::malloc(text.len() + 1) as *mut u8;
    if (*out).is_null() {
        return RPC_S_OUT_OF_MEMORY;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), *out, text.len());
    *(*out).add(text.len()) = 0;
    0
}
unsafe extern "win64" fn RpcStringFreeA(text: *mut *mut c_void) -> u32 {
    sys::free(*text);
    *text = std::ptr::null_mut();
    0
}

// --- sensapi, sfc, tbs and wevtapi ---

api! {
    lookup_system: IsNetworkAlive SfcIsFileProtected Tbsi_Context_Create Tbsip_Context_Close Tbsip_Submit_Command
    EvtClose EvtQuery EvtNext EvtRender EvtCreateRenderContext EvtOpenPublisherMetadata EvtFormatMessage EvtSubscribe
}
unsafe extern "win64" fn IsNetworkAlive(kind: *mut u32) -> Bool {
    const LAN: u32 = 1;
    let is_online = crate::net::names::is_online();
    if !kind.is_null() {
        *kind = if is_online != 0 { LAN } else { 0 };
    }
    fail(0, is_online)
}
/// Windows protects its own files. There are none.
unsafe extern "win64" fn SfcIsFileProtected(_rpc: Handle, _path: *const u16) -> Bool {
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    fail(ERROR_FILE_NOT_FOUND, 0)
}
/// Macs have no TPM.
const TBS_E_TPM_NOT_FOUND: u32 = 0x8028_400f;
const TBS_E_INVALID_CONTEXT: u32 = 0x8028_4003;
unsafe extern "win64" fn Tbsi_Context_Create(_version: usize, out: *mut usize) -> u32 {
    if !out.is_null() {
        *out = 0;
    }
    TBS_E_TPM_NOT_FOUND
}
unsafe extern "win64" fn Tbsip_Context_Close(_context: usize) -> u32 {
    TBS_E_INVALID_CONTEXT
}
unsafe extern "win64" fn Tbsip_Submit_Command(
    _context: usize, _locality: u32, _priority: u32, _command: usize, _len: u32, _out: usize, _out_len: usize,
) -> u32 {
    TBS_E_INVALID_CONTEXT
}
// Windows Event Log does not exist on macOS.
unsafe extern "win64" fn EvtClose(_event: Handle) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn EvtQuery(_session: Handle, _path: usize, _query: usize, _flags: u32) -> Handle {
    fail(ERROR_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn EvtNext(
    _result: Handle, _size: u32, _events: usize, _timeout: u32, _flags: u32, returned: *mut u32,
) -> Bool {
    if !returned.is_null() {
        *returned = 0;
    }
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn EvtRender(
    _context: Handle, _fragment: Handle, _flags: u32, _size: u32, _buffer: usize, used: *mut u32, count: *mut u32,
) -> Bool {
    if !used.is_null() {
        *used = 0;
    }
    if !count.is_null() {
        *count = 0;
    }
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn EvtCreateRenderContext(_count: u32, _paths: usize, _flags: u32) -> Handle {
    fail(ERROR_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn EvtOpenPublisherMetadata(
    _session: Handle, _publisher: usize, _path: usize, _locale: u32, _flags: u32,
) -> Handle {
    fail(ERROR_NOT_SUPPORTED, 0)
}
unsafe extern "win64" fn EvtFormatMessage(
    _metadata: Handle, _event: Handle, _id: u32, _count: u32, _values: usize, _flags: u32, _size: u32, _out: usize,
    used: *mut u32,
) -> Bool {
    if !used.is_null() {
        *used = 0;
    }
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn EvtSubscribe(
    _session: Handle, _signal: Handle, _channel: usize, _query: usize, _bookmark: Handle, _context: usize,
    _callback: usize, _flags: u32,
) -> Handle {
    fail(ERROR_NOT_SUPPORTED, 0)
}

// --- crypt32 ---

api! {
    lookup_certificates: CertFindExtension CryptStringToBinaryA CryptStringToBinaryW CertFreeCRLContext CertFreeCTLContext
    CertFreeCertificateChain CertFreeCertificateChainEngine CertCreateCertificateChainEngine CertGetCertificateChain
    CertVerifyCertificateChainPolicy CertAddCertificateContextToStore CertGetNameStringA CertGetNameStringW PFXImportCertStore
}
/// CERT_EXTENSION: the name, whether it is critical, and the value.
#[repr(C)]
struct Extension {
    name: *const i8,
    is_critical: Bool,
    len: u32,
    value: *const u8,
}
unsafe extern "win64" fn CertFindExtension(name: *const i8, count: u32, list: *const Extension) -> *const Extension {
    let wanted = str_a(name);
    (0..count as usize).map(|i| list.add(i)).find(|e| str_a((**e).name) == wanted).unwrap_or(std::ptr::null())
}
/// Text without a header, in base64 or as hexadecimal numbers.
fn decode(text: &str, is_hex: bool) -> Option<Vec<u8>> {
    let (alphabet, bits): (&[u8], u32) = if is_hex {
        (b"0123456789abcdef", 4)
    } else {
        (b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/", 6)
    };
    let (mut out, mut value, mut have) = (Vec::new(), 0u32, 0);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace()) {
        if c == b'=' && !is_hex {
            break;
        }
        let c = if is_hex { c.to_ascii_lowercase() } else { c };
        value = value << bits | alphabet.iter().position(|a| *a == c)? as u32;
        have += bits;
        if have >= 8 {
            have -= 8;
            out.push((value >> have) as u8);
            value &= (1 << have) - 1;
        }
    }
    Some(out)
}
unsafe fn string_to_binary(
    all: &str, kind: u32, out: *mut u8, size: *mut u32, skipped: *mut u32, used: *mut u32,
) -> Bool {
    const ERROR_INVALID_DATA: u32 = 13;
    const ERROR_MORE_DATA: u32 = 234;
    const WITH_HEADER: u32 = 0;
    const BASE64: u32 = 1;
    const HEX: u32 = 4;
    const BASE64_ANY: u32 = 6;
    const HEX_RAW: u32 = 12;
    let all = all.trim_end_matches('\0');
    let start = all.find("-----BEGIN").filter(|_| matches!(kind, WITH_HEADER | BASE64_ANY));
    let body = start.and_then(|start| {
        let rest = &all[start..];
        let rest = &rest[rest.find('\n')? + 1..];
        Some(&rest[..rest.find("-----END")?])
    });
    let found = match (kind, body) {
        (WITH_HEADER | BASE64_ANY, Some(body)) => decode(body, false),
        (BASE64 | BASE64_ANY, _) => decode(all, false),
        (HEX | HEX_RAW, _) => decode(all, true),
        _ => None,
    };
    let Some(found) = found else { return fail(ERROR_INVALID_DATA, 0) };
    let room = std::mem::replace(&mut *size, found.len() as u32);
    if !skipped.is_null() {
        *skipped = start.unwrap_or(0) as u32;
    }
    if !used.is_null() {
        *used = if body.is_some() { WITH_HEADER } else { kind };
    }
    if out.is_null() {
        return 1;
    }
    if (room as usize) < found.len() {
        return fail(ERROR_MORE_DATA, 0);
    }
    std::ptr::copy_nonoverlapping(found.as_ptr(), out, found.len());
    1
}
unsafe extern "win64" fn CryptStringToBinaryA(
    text: *const u8, len: u32, kind: u32, out: *mut u8, size: *mut u32, skipped: *mut u32, used: *mut u32,
) -> Bool {
    let bytes = if len == 0 { str_a(text.cast()).into_bytes() } else { std::slice::from_raw_parts(text, len as usize).to_vec() };
    string_to_binary(&String::from_utf8_lossy(&bytes), kind, out, size, skipped, used)
}
unsafe extern "win64" fn CryptStringToBinaryW(
    text: *const u16, len: u32, kind: u32, out: *mut u8, size: *mut u32, skipped: *mut u32, used: *mut u32,
) -> Bool {
    let text = if len == 0 {
        str_w(text)
    } else {
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len as usize))
    };
    string_to_binary(&text, kind, out, size, skipped, used)
}
/// Nobody can have these objects.
unsafe extern "win64" fn CertFreeCRLContext(_list: usize) -> Bool {
    1
}
unsafe extern "win64" fn CertFreeCTLContext(_list: usize) -> Bool {
    1
}
unsafe extern "win64" fn CertFreeCertificateChain(_chain: usize) {}
unsafe extern "win64" fn CertFreeCertificateChainEngine(_engine: Handle) {}
macro_rules! no_certificates {
    ($($name:ident)*) => {
        $(unsafe extern "win64" fn $name() -> usize {
            once(format!("suttung: {} is not supported", stringify!($name)));
            fail(ERROR_NOT_SUPPORTED, 0)
        })*
    };
}
// Whether a certificate is good is never answered without a real check, so there is an error.
no_certificates! {
    CertCreateCertificateChainEngine CertGetCertificateChain CertVerifyCertificateChainPolicy
    CertAddCertificateContextToStore PFXImportCertStore
}
/// The answer for a name that is not there: an empty text.
unsafe extern "win64" fn CertGetNameStringA(
    _certificate: usize, _kind: u32, _flags: u32, _parameter: usize, out: *mut u8, room: u32,
) -> u32 {
    once("suttung: CertGetNameStringA is not supported".into());
    if !out.is_null() && room > 0 {
        *out = 0;
    }
    1
}
unsafe extern "win64" fn CertGetNameStringW(
    _certificate: usize, _kind: u32, _flags: u32, _parameter: usize, out: *mut u16, room: u32,
) -> u32 {
    once("suttung: CertGetNameStringW is not supported".into());
    if !out.is_null() && room > 0 {
        *out = 0;
    }
    1
}

// --- advapi32 ---

api! { lookup_keys: CryptImportKey CryptDestroyKey CryptEncrypt }
macro_rules! no_keys {
    ($($name:ident)*) => {
        $(unsafe extern "win64" fn $name() -> Bool {
            const NTE_BAD_KEY: u32 = 0x8009_0003;
            once(format!("suttung: {} is not supported", stringify!($name)));
            fail(NTE_BAD_KEY, 0)
        })*
    };
}
no_keys! { CryptImportKey CryptDestroyKey CryptEncrypt }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_become_bytes() {
        assert_eq!(decode("aGVs\nbG8=", false).unwrap(), b"hello");
        assert_eq!(decode("00 fF 10", true).unwrap(), [0, 255, 16]);
        assert!(decode("a*", false).is_none());
        let combine = |folder: &[u8], file: &[u8]| unsafe {
            let mut out = [0u8; MAX_PATH];
            PathCombineA(out.as_mut_ptr(), folder.as_ptr().cast(), file.as_ptr().cast());
            str_a(out.as_ptr().cast())
        };
        assert_eq!(combine(b"C:\\a\\b\\\0", b"..\\c.txt\0"), "C:\\a\\c.txt");
        assert_eq!(combine(b"C:\\a\0", b"\\x\0"), "C:\\x");
        assert_eq!(combine(b"C:\\a\0", b"D:\\\0"), "D:\\");
    }
}
