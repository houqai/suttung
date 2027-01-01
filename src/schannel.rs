//! Client Schannel over Secure Transport and LibreSSL. SSPI hands us TLS records, not a socket.
//! Leave certificate and host name validation enabled even for callers that also check the peer.
#![allow(non_snake_case)]
use crate::kernel32::{str_a, str_w};
use crate::{crypt32, sys, thread, trace};
use std::collections::HashMap;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::sync::atomic::{AtomicUsize, Ordering};
pub mod chain;
mod packages;
mod revocation;
mod tls;
use packages::*;

crate::modules::api! {
    InitSecurityInterfaceA InitSecurityInterfaceW AcquireCredentialsHandleA AcquireCredentialsHandleW
    FreeCredentialsHandle InitializeSecurityContextA InitializeSecurityContextW DeleteSecurityContext
    QueryContextAttributesA QueryContextAttributesW FreeContextBuffer EncryptMessage DecryptMessage ApplyControlToken
    EnumerateSecurityPackagesA EnumerateSecurityPackagesW QuerySecurityPackageInfoA QuerySecurityPackageInfoW
    QueryCredentialsAttributesA QueryCredentialsAttributesW
}

const INVALID: u32 = 0x8009_0301;
const UNSUPPORTED: u32 = 0x8009_0302;
const TOKEN_ERROR: u32 = 0x8009_0308;
const INCOMPLETE: u32 = 0x8009_0318;
const SMALL: u32 = 0x8009_0321;
const CONTINUE: u32 = 0x90312;
const EXPIRED: u32 = 0x90317;
const ALLOCATE: u32 = 0x100;
const WOULD_BLOCK: i32 = -9803;
const DATA: u32 = 1;
const TOKEN: u32 = 2;
const MISSING: u32 = 4;
const EXTRA: u32 = 5;
const TRAILER: u32 = 6;
const HEADER: u32 = 7;
const MAX: usize = 16384;
// TLS 1.2 AES-GCM uses a five byte record header, an explicit nonce and an authentication tag.
const PREFIX: usize = 13;
const TAG: usize = 16;
const TLS12: u32 = 0x800;
const TLS13: u32 = 0x2000;
const CERT_UNKNOWN: u32 = 0x8009_0327;

#[derive(Clone, Copy)]
struct Policy {
    protocols: u32,
    revocation: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Handle(usize, usize);
narrow::unknown!(Handle);
#[repr(C)]
#[derive(Clone, Copy)]
struct Buffer {
    len: u32,
    kind: u32,
    data: *mut u8,
}
narrow::unknown!(Buffer);
#[repr(C)]
struct Desc {
    version: u32,
    count: u32,
    buffers: *mut Buffer,
}
narrow::unknown!(Desc);
unsafe fn buffers<'a>(desc: *mut Desc) -> &'a mut [Buffer] {
    let Some(d) = desc.as_ref() else { return &mut [] };
    if d.version != 0 || d.buffers.is_null() || d.count > 64 { return &mut [] }
    std::slice::from_raw_parts_mut(d.buffers, d.count as usize)
}
impl Buffer {
    unsafe fn bytes(&self) -> &[u8] {
        if self.data.is_null() { &[] } else { std::slice::from_raw_parts(self.data, self.len as usize) }
    }
}

type Ref = *const std::ffi::c_void;
#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SSLCreateContext(allocator: usize, side: i32, kind: i32) -> usize;
    fn SSLSetConnection(ctx: usize, io: Ref) -> i32;
    fn SSLSetIOFuncs(ctx: usize, read: IoFn, write: IoFn) -> i32;
    fn SSLSetPeerDomainName(ctx: usize, name: *const u8, length: usize) -> i32;
    fn SSLSetProtocolVersionMin(ctx: usize, version: i32) -> i32;
    fn SSLSetProtocolVersionMax(ctx: usize, version: i32) -> i32;
    fn SSLSetEnabledCiphers(ctx: usize, suites: *const u32, count: usize) -> i32;
    fn SSLGetNegotiatedCipher(ctx: usize, suite: *mut u32) -> i32;
    fn SSLHandshake(ctx: usize) -> i32;
    fn SSLRead(ctx: usize, out: *mut u8, size: usize, done: *mut usize) -> i32;
    fn SSLWrite(ctx: usize, input: *const u8, size: usize, done: *mut usize) -> i32;
    fn SSLClose(ctx: usize) -> i32;
    fn SSLCopyPeerTrust(ctx: usize, trust: *mut Ref) -> i32;
    fn SecTrustGetCertificateAtIndex(trust: Ref, index: isize) -> Ref;
    fn SecTrustGetCertificateCount(trust: Ref) -> isize;
    fn SecTrustCopyPolicies(trust: Ref, policies: *mut Ref) -> i32;
    fn SecTrustSetPolicies(trust: Ref, policies: Ref) -> i32;
    fn SecTrustEvaluateWithError(trust: Ref, error: *mut Ref) -> bool;
    fn SecTrustSetNetworkFetchAllowed(trust: Ref, allowed: u8) -> i32;
    fn CFErrorGetCode(error: Ref) -> isize;
    fn SecPolicyCreateRevocation(flags: usize) -> Ref;
    fn CFArrayCreateMutableCopy(allocator: Ref, capacity: isize, original: Ref) -> Ref;
    fn CFArrayAppendValue(array: Ref, value: Ref);
    fn SecCertificateCopyData(cert: Ref) -> Ref;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFRelease(object: Ref);
}
type IoFn = unsafe extern "C" fn(*mut Io, *mut u8, *mut usize) -> i32;
#[derive(Default)]
struct Io {
    input: Vec<u8>,
    at: usize,
    output: Vec<u8>,
}
unsafe extern "C" fn receive(io: *mut Io, out: *mut u8, size: *mut usize) -> i32 {
    let io = &mut *io;
    let n = (*size).min(io.input.len() - io.at);
    if n > 0 { copy_nonoverlapping(io.input.as_ptr().add(io.at), out, n) }
    io.at += n;
    if n == *size { return 0 }
    *size = n;
    WOULD_BLOCK
}
unsafe extern "C" fn send(io: *mut Io, data: *mut u8, size: *mut usize) -> i32 {
    if *size > 0 { (*io).output.extend_from_slice(std::slice::from_raw_parts(data, *size)) }
    0
}
struct Client {
    ssl: usize,
    stream: Option<tls::Stream>,
    revocation: bool,
    io: Box<Io>,
    ready: bool,
    closing: bool,
    failed: Option<u32>,
}
impl Drop for Client {
    fn drop(&mut self) {
        let _qos = thread::fibers::host_qos();
        if self.ssl != 0 { unsafe { CFRelease(self.ssl as Ref) } }
    }
}
impl Client {
    unsafe fn new(name: &str, policy: Policy) -> Result<Self, u32> {
        if name.is_empty() { return Err(0x8009_0303) }
        let mut client = Self {
            ssl: 0, stream: None, revocation: policy.revocation, io: Box::default(),
            ready: false, closing: false, failed: None,
        };
        if policy.protocols & TLS13 != 0 {
            client.stream = Some(tls::Stream::new(name, policy)?);
            return Ok(client);
        }
        let ssl = SSLCreateContext(0, 1, 0);
        if ssl == 0 { return Err(0x8009_0300) }
        client.ssl = ssl;
        // ECDHE with RSA or ECDSA and AES-128/256-GCM. SSLCipherSuite is 32 bits on Intel macOS.
        let suites = [0xc02f, 0xc02b, 0xc030, 0xc02c];
        let io = std::ptr::from_mut(&mut *client.io).cast();
        if SSLSetIOFuncs(ssl, receive, send) != 0 || SSLSetConnection(ssl, io) != 0
            || SSLSetProtocolVersionMin(ssl, 8) != 0 || SSLSetProtocolVersionMax(ssl, 8) != 0
            || SSLSetEnabledCiphers(ssl, suites.as_ptr(), suites.len()) != 0
            || SSLSetPeerDomainName(ssl, name.as_ptr(), name.len()) != 0 {
            return Err(UNSUPPORTED);
        }
        Ok(client)
    }
    fn feed(&mut self, record: &[u8]) {
        self.io.input.clear();
        self.io.input.extend_from_slice(record);
        self.io.at = 0;
    }
    unsafe fn trust(&self) -> Option<Owned> {
        let mut trust = std::ptr::null();
        if SSLCopyPeerTrust(self.ssl, &mut trust) != 0 { return None }
        Owned::new(trust)
    }
    fn modern(&self) -> bool { self.stream.as_ref().is_some_and(tls::Stream::modern) }
    fn sizes(&self) -> (usize, usize) {
        if self.modern() { (5, TAG + 1) } else { (PREFIX, TAG) }
    }
    unsafe fn peer(&self, out: *mut usize) -> u32 {
        if let Some(stream) = &self.stream {
            let der = stream.leaf();
            *out = crypt32::CertCreateCertificateContext(1, der.as_ptr(), der.len() as u32) as usize;
            return if *out == 0 { TOKEN_ERROR } else { 0 };
        }
        let Some(trust) = self.trust() else { return INVALID };
        let leaf = SecTrustGetCertificateAtIndex(trust.0, 0);
        if leaf.is_null() { return INVALID }
        let data = SecCertificateCopyData(leaf);
        if data.is_null() { return INVALID }
        *out = crypt32::CertCreateCertificateContext(1, CFDataGetBytePtr(data), CFDataGetLength(data) as u32) as usize;
        CFRelease(data);
        if *out == 0 { TOKEN_ERROR } else { 0 }
    }
}

fn trust_error(code: isize) -> u32 {
    match code {
        -67602 => 0x8009_0322, // Host name mismatch.
        -67612 | -67843 | -25318 => 0x8009_0325,
        -67818 | -67819 => 0x8009_0328,
        -67820 => 0x800b_010c, // CERT_E_REVOKED
        -67635 => 0x8009_2012, // CRYPT_E_NO_REVOCATION_CHECK
        -67632 | -67636 | -67643 => 0x8009_0353, // SEC_E_REVOCATION_OFFLINE_C
        _ => CERT_UNKNOWN,
    }
}
// Report only protocol and error codes. Names, certificates and tokens can identify users.
fn diagnostic(message: impl FnOnce() -> String) {
    if std::env::var_os("SUTTUNG_TLS").is_some() {
        eprintln!("suttung: Schannel {}", message());
    } else {
        trace::event(|| format!("Schannel {}", message()));
    }
}
// Only read extension identifiers. Security performs all validation and network requests.
fn methods(der: &[u8]) -> Option<(bool, bool)> {
    use crate::wintrust::{fields, item, items};
    const AIA: &[u8] = &[43, 6, 1, 5, 5, 7, 1, 1];
    const OCSP: &[u8] = &[43, 6, 1, 5, 5, 7, 48, 1];
    let list = fields(der)?;
    let ext = list.iter().find(|e| e.tag == 0xa3)?;
    let (mut ocsp, mut crl) = (false, false);
    for field in items(item(ext.body)?.body)? {
        let parts = items(field.body)?;
        match parts.first()?.body {
            [85, 29, 31] => crl = true,
            AIA => {
                for access in items(item(parts.last()?.body)?.body)? {
                    ocsp |= item(access.body)?.body == OCSP;
                }
            }
            _ => {}
        }
    }
    Some((ocsp, crl))
}
unsafe fn certificate_methods(trust: Ref, index: isize) -> Option<(bool, bool)> {
    let cert = SecTrustGetCertificateAtIndex(trust, index);
    if cert.is_null() { return None }
    let data = Owned::new(SecCertificateCopyData(cert))?;
    let der = std::slice::from_raw_parts(CFDataGetBytePtr(data.0), CFDataGetLength(data.0) as usize);
    methods(der)
}
unsafe fn log_methods(trust: Ref) {
    for index in 0..SecTrustGetCertificateCount(trust) {
        if let Some((ocsp, crl)) = certificate_methods(trust, index) {
            diagnostic(|| format!("certificate {index}, OCSP {ocsp}, CRL {crl}"));
        }
    }
}
unsafe fn chain(trust: Ref) -> Option<Vec<Vec<u8>>> {
    (0..SecTrustGetCertificateCount(trust)).map(|index| {
        let cert = SecTrustGetCertificateAtIndex(trust, index);
        if cert.is_null() { return None }
        let data = Owned::new(SecCertificateCopyData(cert))?;
        Some(std::slice::from_raw_parts(CFDataGetBytePtr(data.0), CFDataGetLength(data.0) as usize).to_vec())
    }).collect()
}
unsafe fn trust_code(trust: &Owned) -> Option<isize> {
    let mut error = std::ptr::null();
    if SecTrustEvaluateWithError(trust.0, &mut error) { return Some(0) }
    Some(CFErrorGetCode(Owned::new(error)?.0))
}
/// The policies of the trust, such as the host name, stay in force for revocation checks.
unsafe fn evaluate(trust: &Owned, revocation: bool) -> Option<u32> {
    const BOTH_METHODS: usize = 1 | 2;
    const REQUIRE_POSITIVE_RESPONSE: usize = 8;
    const UNCONFIRMED: [isize; 4] = [-67635, -67632, -67636, -67643];
    if !revocation {
        let code = trust_code(trust)?;
        if code != 0 { diagnostic(|| format!("trust error {code}, revocation false")) }
        return Some(if code == 0 { 0 } else { trust_error(code) });
    }
    let mut policies = std::ptr::null();
    if SecTrustCopyPolicies(trust.0, &mut policies) != 0 { return None }
    let original = Owned::new(policies)?;
    let all = Owned::new(CFArrayCreateMutableCopy(std::ptr::null(), 0, original.0))?;
    let policy = Owned::new(SecPolicyCreateRevocation(BOTH_METHODS | REQUIRE_POSITIVE_RESPONSE))?;
    CFArrayAppendValue(all.0, policy.0);
    if SecTrustSetPolicies(trust.0, all.0) != 0 || SecTrustSetNetworkFetchAllowed(trust.0, 1) != 0 { return None }
    let mut code = trust_code(trust)?;
    if code == 0 { return Some(0) }
    if UNCONFIRMED.contains(&code) {
        // macOS has no answer from OCSP. Everything else must be right before the lists count.
        if SecTrustSetPolicies(trust.0, original.0) != 0 { return None }
        code = trust_code(trust)?;
        if code == 0 {
            let result = revocation::check(&chain(trust.0)?);
            diagnostic(|| format!("revocation lists {result:#x}"));
            if result != 0 && std::env::var_os("SUTTUNG_TLS").is_some() { log_methods(trust.0) }
            return Some(result);
        }
    }
    diagnostic(|| format!("trust error {code}, revocation true"));
    Some(trust_error(code))
}
struct Owned(Ref);
impl Owned {
    fn new(p: Ref) -> Option<Self> {
        if p.is_null() { None } else { Some(Self(p)) }
    }
}
impl Drop for Owned {
    fn drop(&mut self) { unsafe { CFRelease(self.0) } }
}
fn status(code: i32) -> u32 {
    match code {
        0 => 0,
        WOULD_BLOCK => CONTINUE,
        -9805 => EXPIRED,
        -9843 => 0x8009_0322,
        -9812 | -9813 => 0x8009_0325,
        -9814 | -9815 => 0x8009_0328,
        -9807 | -9808 => 0x8009_0327,
        -9846 | -9845 => 0x8009_030f,
        _ => 0x8009_0326,
    }
}

// Programs can copy handles. Never treat an old handle as a pointer after the last close.
type Session = Arc<Mutex<Client>>;
enum Object {
    Credentials(Policy),
    Context(Session),
}
fn credentials(h: &Handle) -> Option<Policy> {
    if h.1 != 0 { return None }
    match OBJECTS.lock().unwrap().get(&h.0)? {
        Object::Credentials(policy) => Some(*policy),
        _ => None,
    }
}
static OBJECTS: LazyLock<Mutex<HashMap<usize, Object>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT: AtomicUsize = AtomicUsize::new(1);
fn insert(session: Object) -> Handle {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let kind = matches!(session, Object::Context(_)) as usize;
    OBJECTS.lock().unwrap().insert(id, session);
    Handle(id, kind)
}
unsafe fn session(h: *const Handle) -> Option<Session> {
    let handle = h.as_ref()?;
    if handle.1 != 1 { return None }
    match OBJECTS.lock().unwrap().get(&handle.0)? {
        Object::Context(s) => Some(s.clone()),
        _ => None,
    }
}
unsafe fn remove(h: *const Handle, kind: usize) -> u32 {
    let Some(handle) = h.as_ref() else { return INVALID };
    let mut map = OBJECTS.lock().unwrap();
    let Some(obj) = map.get(&handle.0) else { return INVALID };
    if handle.1 != kind || matches!(obj, Object::Context(_)) as usize != kind { return INVALID }
    let old = map.remove(&handle.0);
    drop(map);
    drop(old);
    0
}
unsafe extern "win64" fn FreeCredentialsHandle(h: *const Handle) -> u32 { remove(h, 0) }
unsafe extern "win64" fn DeleteSecurityContext(h: *const Handle) -> u32 { remove(h, 1) }
unsafe extern "win64" fn FreeContextBuffer(p: *mut u8) -> u32 {
    sys::free(p.cast());
    0
}

unsafe fn acquire(package: &str, usage: u32, auth: *const u32, out: *mut Handle, expiry: *mut i64) -> u32 {
    if !packages::supported(package) {
        return 0x8009_0305;
    }
    if usage != 2 || out.is_null() { return UNSUPPORTED }
    let mut revocation = false;
    let mut protocols = TLS12 | TLS13;
    if !auth.is_null() {
        // These are the x64 layouts of SCHANNEL_CRED and SCH_CREDENTIALS. Reject client
        // certificates, custom trust stores and policies we cannot enforce.
        let word = |n: usize| *auth.add(n);
        let pointer = |n: usize| auth.add(n).cast::<usize>().read_unaligned();
        trace::event(|| match word(0) {
            4 => format!("Schannel v4 certs {} roots {} algs {} protocols {:#x} strength {}-{} flags {:#x}",
                word(1), pointer(4) != 0, word(10), word(14), word(15), word(16), word(18)),
            5 => format!("Schannel v5 certs {} roots {} options {} flags {:#x}",
                word(2), pointer(6) != 0, word(14), word(13)),
            _ => "Schannel unsupported credentials".into(),
        });
        let flags = match word(0) {
            4 => {
                if word(14) != 0 { protocols &= word(14) }
                if word(1) != 0 || pointer(4) != 0 || word(6) != 0 || word(10) != 0
                    || word(15) > 128
                    || (word(16) != 0 && word(16) < 256) { return UNSUPPORTED }
                word(18)
            }
            5 if word(2) == 0 && pointer(6) == 0 && word(8) == 0 => {
                if word(14) != 0 {
                    let options = pointer(16) as *const u32;
                    if word(14) != 1 || options.is_null() { return UNSUPPORTED }
                    if *options != 0 || *options.add(5) != 0 { return UNSUPPORTED }
                    protocols &= !*options.add(4);
                }
                word(13)
            }
            _ => return UNSUPPORTED,
        };
        revocation = flags & 0x700 != 0;
        if flags & 0x4000 != 0 { return UNSUPPORTED }
    }
    if protocols & TLS13 != 0 && !tls::available() { protocols &= !TLS13 }
    if protocols == 0 { return UNSUPPORTED }
    *out = insert(Object::Credentials(Policy { protocols, revocation }));
    if !expiry.is_null() { *expiry = i64::MAX }
    0
}

// Keep partial records in the caller's buffer. The next SSPI call repeats those bytes.
fn record(data: &[u8], spare: &mut [Buffer]) -> Result<usize, u32> {
    let needed = if data.len() < 5 { 5 } else { 5 + u16::from_be_bytes([data[3], data[4]]) as usize };
    if needed > MAX + 2048 + 5 { return Err(TOKEN_ERROR) }
    if needed > data.len() {
        if let Some(b) = spare.iter_mut().find(|b| b.kind == 0) {
            *b = Buffer { len: (needed - data.len()) as u32, kind: MISSING, data: null_mut() };
        }
        return Err(INCOMPLETE);
    }
    Ok(needed)
}

unsafe fn advance(client: &mut Client, data: &[u8]) -> u32 {
    if let Some(stream) = &mut client.stream { return stream.handshake(data, &mut client.io.output) }
    client.feed(data);
    status(SSLHandshake(client.ssl))
}
unsafe fn handshake(client: &mut Client, first: bool, input: &mut [Buffer]) -> u32 {
    client.io.output.clear();
    if let Some(error) = client.failed { return error }
    if client.closing {
        client.ready = false;
        if let Some(stream) = &client.stream { return stream.close(&mut client.io.output) }
        return status(SSLClose(client.ssl));
    }
    if client.ready { return UNSUPPORTED }
    let mut code = if first { advance(client, &[]) } else { CONTINUE };
    if !first {
        let Some(token) = input.iter().find(|b| b.kind == TOKEN).copied() else { return INCOMPLETE };
        let mut bytes = token.bytes();
        loop {
            let n = match record(bytes, input) {
                Ok(n) => n,
                Err(e) => return e,
            };
            code = advance(client, &bytes[..n]);
            bytes = &bytes[n..];
            if code != CONTINUE || bytes.is_empty() { break }
            // Return a partial tail as EXTRA. Only the first incomplete record may be retried in full.
            if record(bytes, &mut []).is_err() { break }
        }
        if !bytes.is_empty() && code & 0x8000_0000 == 0 {
            let Some(b) = input.iter_mut().find(|b| b.kind == 0) else { return TOKEN_ERROR };
            *b = Buffer { len: bytes.len() as u32, kind: EXTRA, data: bytes.as_ptr().cast_mut() };
        }
    }
    let result = if code == 0 && client.stream.is_none() && client.revocation {
        client.trust().and_then(|t| evaluate(&t, true)).unwrap_or(CERT_UNKNOWN)
    } else { code };
    client.ready = result == 0;
    if client.ready {
        diagnostic(|| format!("TLS {} connected, revocation {}", if client.modern() { "1.3" } else { "1.2" },
            client.revocation));
    }
    trace::event(|| format!("Schannel handshake {result:#x}, output {}", client.io.output.len()));
    if result & 0x8000_0000 != 0 { client.failed = Some(result) }
    result
}

unsafe fn initialize(
    cred: *const Handle, old: *const Handle, name: &str, request: u32, input: *mut Desc, new: *mut Handle,
    output: *mut Desc, attrs: *mut u32, expiry: *mut i64,
) -> u32 {
    let _host = thread::WithoutPeb::enter();
    let list = buffers(output);
    let slot = list.iter().position(|b| b.kind == TOKEN)
        .or_else(|| list.iter().position(|b| b.kind == 0 && request & ALLOCATE != 0));
    let Some(index) = slot else {
        trace::event(|| format!("Schannel output types {:?}", list.iter().map(|b| b.kind).collect::<Vec<_>>()));
        return TOKEN_ERROR;
    };
    let out = &mut list[index];
    out.kind = TOKEN;
    let capacity = out.len as usize;
    out.len = 0;
    if request & ALLOCATE != 0 { out.data = null_mut() }
    let first = old.is_null();
    let shared = if first {
        let Some(h) = cred.as_ref() else { return INVALID };
        if new.is_null() || h.1 != 0 { return INVALID }
        let Some(policy) = credentials(h) else { return INVALID };
        match Client::new(name, policy) {
            Ok(c) => Arc::new(Mutex::new(c)),
            Err(e) => return e,
        }
    } else {
        let Some(s) = session(old) else { return INVALID };
        s
    };
    let mut client = shared.lock().unwrap();
    let code = handshake(&mut client, first, buffers(input));
    if code & 0x8000_0000 != 0 { return code }
    let bytes = &client.io.output;
    if !bytes.is_empty() {
        if request & ALLOCATE != 0 {
            out.data = sys::malloc(bytes.len()).cast();
            if out.data.is_null() { return 0x8009_0300 }
        } else if capacity < bytes.len() || out.data.is_null() {
            return SMALL;
        }
        copy_nonoverlapping(bytes.as_ptr(), out.data, bytes.len());
        out.len = bytes.len() as u32;
    }
    if !attrs.is_null() {
        // Told at every step, also without data: curl refuses the finished connection otherwise.
        *attrs = 0x1801c | request & ALLOCATE;
    }
    if !expiry.is_null() { *expiry = i64::MAX }
    if !new.is_null() { *new = if first { insert(Object::Context(shared.clone())) } else { *old } }
    code
}

unsafe fn attributes(h: *const Handle, kind: u32, out: *mut usize, wide: bool) -> u32 {
    let _qos = thread::fibers::host_qos();
    let Some(shared) = session(h) else { return INVALID };
    let client = shared.lock().unwrap();
    if out.is_null() || !client.ready { return INVALID }
    match kind {
        10 => return packages::package("Schannel", wide, out.cast()),
        4 => {
            let (prefix, tag) = client.sizes();
            out.cast::<[u32; 5]>().write([prefix as u32, tag as u32, MAX as u32, 4, 1]);
        }
        0x53 => return client.peer(out),
        0x5a => {
            let mut suite = 0;
            if let Some(stream) = &client.stream {
                suite = stream.suite();
            } else if SSLGetNegotiatedCipher(client.ssl, &mut suite) != 0 { return INVALID }
            let strong = matches!(suite, 0xc030 | 0xc02c | 0x1302);
            let (alg, bits, hash, size) = if strong { (0x6611, 256, 0x800d, 384) } else { (0x660e, 128, 0x800c, 256) };
            let (alg, bits) = if suite == 0x1303 { (0, 256) } else { (alg, bits) };
            let protocol = if client.modern() { TLS13 } else { TLS12 };
            out.cast::<[u32; 7]>().write([protocol, alg, bits, hash, size, 0xaa06, 0]);
        }
        _ => return UNSUPPORTED,
    }
    0
}
unsafe extern "win64" fn QueryContextAttributesW(h: *const Handle, kind: u32, out: *mut usize) -> u32 {
    attributes(h, kind, out, true)
}
unsafe extern "win64" fn QueryContextAttributesA(h: *const Handle, kind: u32, out: *mut usize) -> u32 {
    attributes(h, kind, out, false)
}
unsafe extern "win64" fn ApplyControlToken(h: *const Handle, input: *mut Desc) -> u32 {
    let Some(shared) = session(h) else { return INVALID };
    if !buffers(input).iter().any(|b| b.kind == TOKEN && b.bytes() == 1u32.to_le_bytes()) { return UNSUPPORTED }
    shared.lock().unwrap().closing = true;
    0
}
unsafe extern "win64" fn EncryptMessage(h: *const Handle, qop: u32, desc: *mut Desc, _seq: u32) -> u32 {
    let _host = thread::WithoutPeb::enter();
    let Some(shared) = session(h) else { return INVALID };
    let mut c = shared.lock().unwrap();
    if !c.ready || c.closing { return INVALID }
    if qop != 0 { return UNSUPPORTED }
    let [head, data, tail, ..] = buffers(desc) else { return TOKEN_ERROR };
    if (head.kind, data.kind, tail.kind) != (HEADER, DATA, TRAILER) { return TOKEN_ERROR }
    let n = data.len as usize;
    let (prefix, tag) = c.sizes();
    if n == 0 || n > MAX || head.bytes().len() < prefix || tail.bytes().len() < tag || data.data.is_null() {
        return SMALL;
    }
    c.io.output.clear();
    let c = &mut *c;
    if let Some(stream) = &c.stream {
        if !stream.write(data.bytes(), &mut c.io.output) { return TOKEN_ERROR }
    } else {
        let mut done = 0;
        let code = SSLWrite(c.ssl, data.data, n, &mut done);
        if code != 0 { return status(code) }
        if done != n { return TOKEN_ERROR }
    }
    if c.io.output.len() != prefix + n + tag { return TOKEN_ERROR }
    let src = c.io.output.as_ptr();
    copy_nonoverlapping(src, head.data, prefix);
    copy_nonoverlapping(src.add(prefix), data.data, n);
    copy_nonoverlapping(src.add(prefix + n), tail.data, tag);
    head.len = prefix as u32;
    tail.len = tag as u32;
    0
}
unsafe extern "win64" fn DecryptMessage(h: *const Handle, desc: *mut Desc, _seq: u32, qop: *mut u32) -> u32 {
    let _host = thread::WithoutPeb::enter();
    let Some(shared) = session(h) else { return INVALID };
    let mut c = shared.lock().unwrap();
    if !c.ready { return INVALID }
    let list = buffers(desc);
    if list.len() < 4 || list[0].kind != DATA { return TOKEN_ERROR }
    let src = list[0];
    let bytes = src.bytes();
    let n = match record(bytes, list) {
        Ok(n) => n,
        Err(e) => return e,
    };
    c.io.output.clear();
    let mut plain = [0u8; MAX];
    let mut done = 0;
    let (prefix, tag) = c.sizes();
    if let Some(stream) = &c.stream {
        done = match stream.read(&bytes[..n], &mut plain) {
            Ok(size) => size,
            Err(e) => { c.ready = false; return e }
        };
    } else {
        c.feed(&bytes[..n]);
        let code = SSLRead(c.ssl, plain.as_mut_ptr(), MAX, &mut done);
        if code == -9805 { c.ready = false; return EXPIRED }
        if code != 0 && (code != WOULD_BLOCK || done == 0) {
            c.ready = false;
            return if code == WOULD_BLOCK { TOKEN_ERROR } else { status(code) };
        }
    }
    if n < prefix + done + tag { return TOKEN_ERROR }
    let extra = bytes.len() - n;
    copy_nonoverlapping(plain.as_ptr(), src.data.add(prefix), done);
    list[0] = Buffer { kind: HEADER, len: prefix as u32, data: src.data };
    list[1] = Buffer { kind: DATA, len: done as u32, data: src.data.add(prefix) };
    list[2] = Buffer { kind: TRAILER, len: (n - prefix - done) as u32, data: src.data.add(prefix + done) };
    list[3] = if extra > 0 {
        Buffer { kind: EXTRA, len: extra as u32, data: src.data.add(n) }
    } else {
        Buffer { kind: 0, len: 0, data: null_mut() }
    };
    if !qop.is_null() { *qop = 0 }
    0
}

unsafe extern "win64" fn refuse() -> u32 { UNSUPPORTED }
#[repr(C)]
struct Table {
    version: u32,
    functions: [usize; 31],
}
macro_rules! interface {
    ($init:ident, $acquire:ident, $start:ident, $query:ident, $char:ty, $string:ident) => {
        unsafe extern "win64" fn $acquire(
            _principal: usize, package: *const $char, usage: u32, _id: usize, auth: *const u32,
            _key: usize, _arg: usize, out: *mut Handle, expiry: *mut i64,
        ) -> u32 {
            if package.is_null() { return TOKEN_ERROR }
            let result = acquire(&$string(package), usage, auth, out, expiry);
            trace::event(|| format!("Schannel acquire {result:#x}"));
            result
        }
        unsafe extern "win64" fn $start(
            cred: *const Handle, old: *const Handle, target: *const $char, request: u32, _reserved: u32,
            _format: u32, input: *mut Desc, _reserved2: u32, new: *mut Handle, output: *mut Desc,
            attrs: *mut u32, expiry: *mut i64,
        ) -> u32 {
            let name = if target.is_null() || !old.is_null() { String::new() } else { $string(target) };
            let result = initialize(cred, old, &name, request, input, new, output, attrs, expiry);
            trace::event(|| format!("Schannel initialize {result:#x}, request {request:#x}"));
            result
        }
        unsafe extern "win64" fn $init() -> *const Table {
            static TABLE: OnceLock<Table> = OnceLock::new();
            TABLE.get_or_init(|| {
                let mut f = [refuse as *const () as usize; 31];
                if size_of::<$char>() == 1 {
                    f[0] = EnumerateSecurityPackagesA as *const () as usize;
                    f[1] = QueryCredentialsAttributesA as *const () as usize;
                    f[16] = QuerySecurityPackageInfoA as *const () as usize;
                } else {
                    f[0] = EnumerateSecurityPackagesW as *const () as usize;
                    f[1] = QueryCredentialsAttributesW as *const () as usize;
                    f[16] = QuerySecurityPackageInfoW as *const () as usize;
                }
                f[2] = $acquire as *const () as usize;
                f[3] = FreeCredentialsHandle as *const () as usize;
                f[5] = $start as *const () as usize;
                f[8] = DeleteSecurityContext as *const () as usize;
                f[9] = ApplyControlToken as *const () as usize;
                f[10] = $query as *const () as usize;
                f[15] = FreeContextBuffer as *const () as usize;
                f[24] = EncryptMessage as *const () as usize;
                f[25] = DecryptMessage as *const () as usize;
                Table { version: 4, functions: f }
            })
        }
    };
}
// parameters: none InitSecurityInterfaceA InitSecurityInterfaceW AcquireCredentialsHandleA AcquireCredentialsHandleW
// parameters: none InitializeSecurityContextA InitializeSecurityContextW
interface!(InitSecurityInterfaceA, AcquireCredentialsHandleA, InitializeSecurityContextA,
    QueryContextAttributesA, i8, str_a);
interface!(InitSecurityInterfaceW, AcquireCredentialsHandleW, InitializeSecurityContextW,
    QueryContextAttributesW, u16, str_w);

#[cfg(test)]
mod tests;
