//! Secure Transport stops at TLS 1.2. Use the system LibreSSL with memory BIOs for
//! newer clients. All trust decisions go through macOS Security, including the host name.
use super::*;
use std::ffi::{c_char, c_void, CString};
use std::ptr::null;

extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFArrayCreate(allocator: Ref, values: *const Ref, count: isize, callbacks: Ref) -> Ref;
    static kCFTypeArrayCallBacks: c_void;
    fn SecCertificateCreateWithData(allocator: Ref, data: Ref) -> Ref;
    fn SecPolicyCreateSSL(server: u8, hostname: Ref) -> Ref;
    fn SecTrustCreateWithCertificates(certs: Ref, policies: Ref, trust: *mut Ref) -> i32;
    fn SecTrustSetOCSPResponse(trust: Ref, data: Ref) -> i32;
    #[cfg(test)]
    fn SecTrustSetAnchorCertificates(trust: Ref, anchors: Ref) -> i32;
}

// Use a specific ABI from the system shared cache. Never search the game's directory.
// If this library is absent, credentials restricted to TLS 1.3 must fail at acquisition.
macro_rules! library {
    ($($name:ident: fn($($arg:ty),*) -> $result:ty;)*) => {
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) -> $result,)*
        }
        unsafe fn load() -> Option<Api> {
            let handle = dlopen(c"/usr/lib/libssl.48.dylib".as_ptr(), 6);
            if handle.is_null() { return None }
            Some(Api {
                $($name: {
                    let symbol = dlsym(handle, concat!(stringify!($name), "\0").as_ptr().cast());
                    if symbol.is_null() { return None }
                    std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) -> $result>(symbol)
                },)*
            })
        }
    };
}
type Verify = unsafe extern "C" fn(usize, *mut Validation) -> i32;
library! {
    TLS_client_method: fn() -> usize;
    SSL_CTX_new: fn(usize) -> usize;
    SSL_CTX_free: fn(usize) -> ();
    SSL_CTX_set_verify: fn(usize, i32, usize) -> ();
    SSL_CTX_set_cert_verify_callback: fn(usize, Verify, *mut Validation) -> ();
    SSL_new: fn(usize) -> usize;
    SSL_free: fn(usize) -> ();
    SSL_set_min_proto_version: fn(usize, u16) -> i32;
    SSL_set_max_proto_version: fn(usize, u16) -> i32;
    SSL_set_cipher_list: fn(usize, *const c_char) -> i32;
    SSL_ctrl: fn(usize, i32, isize, *mut c_void) -> isize;
    SSL_set_bio: fn(usize, usize, usize) -> ();
    SSL_connect: fn(usize) -> i32;
    SSL_get_error: fn(usize, i32) -> i32;
    SSL_version: fn(usize) -> i32;
    SSL_get_current_cipher: fn(usize) -> usize;
    SSL_CIPHER_get_id: fn(usize) -> usize;
    SSL_read: fn(usize, *mut u8, i32) -> i32;
    SSL_write: fn(usize, *const u8, i32) -> i32;
    SSL_shutdown: fn(usize) -> i32;
    BIO_s_mem: fn() -> usize;
    BIO_new: fn(usize) -> usize;
    BIO_free: fn(usize) -> i32;
    BIO_read: fn(usize, *mut u8, i32) -> i32;
    BIO_write: fn(usize, *const u8, i32) -> i32;
    X509_STORE_CTX_get0_cert: fn(usize) -> usize;
    X509_STORE_CTX_get0_untrusted: fn(usize) -> usize;
    X509_STORE_CTX_set_error: fn(usize, i32) -> ();
    sk_num: fn(usize) -> i32;
    sk_value: fn(usize, i32) -> usize;
    i2d_X509: fn(usize, *mut *mut u8) -> i32;
    ERR_clear_error: fn() -> ();
}
static API: LazyLock<Option<Api>> = LazyLock::new(|| unsafe { load() });
pub(super) fn available() -> bool {
    let _guard = thread::fibers::host_qos();
    API.is_some()
}

struct Validation {
    api: &'static Api,
    ssl: usize,
    host: CString,
    revocation: bool,
    error: u32,
    leaf: Vec<u8>,
    #[cfg(test)]
    anchors: usize,
}
impl Validation {
    unsafe fn certificate(&self, cert: usize) -> Option<Vec<u8>> {
        if cert == 0 { return None }
        let len = (self.api.i2d_X509)(cert, null_mut());
        if len <= 0 { return None }
        let mut data = vec![0; len as usize];
        let mut at = data.as_mut_ptr();
        if (self.api.i2d_X509)(cert, &mut at) != len { return None }
        Some(data)
    }
    unsafe fn check(&mut self, store: usize) -> Option<u32> {
        let api = self.api;
        let leaf = (api.X509_STORE_CTX_get0_cert)(store);
        self.leaf = self.certificate(leaf)?;
        let chain = (api.X509_STORE_CTX_get0_untrusted)(store);
        let certificates = Owned::new(CFArrayCreate(null(), null(), 0, &raw const kCFTypeArrayCallBacks))?;
        let list = Owned::new(CFArrayCreateMutableCopy(null(), 0, certificates.0))?;
        let count = if chain == 0 { 0 } else { (api.sk_num)(chain) };
        for index in -1..count {
            let der = if index < 0 { self.leaf.clone() } else {
                let cert = (api.sk_value)(chain, index);
                if cert == leaf { continue }
                self.certificate(cert)?
            };
            let data = Owned::new(CFDataCreate(null(), der.as_ptr(), der.len() as isize))?;
            let item = Owned::new(SecCertificateCreateWithData(null(), data.0))?;
            CFArrayAppendValue(list.0, item.0);
        }
        let host = Owned::new(CFStringCreateWithCString(null(), self.host.as_ptr(), 0x0800_0100))?;
        let policy = Owned::new(SecPolicyCreateSSL(1, host.0))?;
        let mut trust = null();
        if SecTrustCreateWithCertificates(list.0, policy.0, &mut trust) != 0 { return None }
        let trust = Owned::new(trust)?;
        #[cfg(test)]
        if self.anchors != 0 && SecTrustSetAnchorCertificates(trust.0, self.anchors as Ref) != 0 { return None }
        // Pass the stapled OCSP response to Security when the server provides one.
        let mut response: *const u8 = null();
        let len = (api.SSL_ctrl)(self.ssl, 70, 0, (&mut response as *mut *const u8).cast());
        if len > 0 && !response.is_null() {
            let data = Owned::new(CFDataCreate(null(), response, len))?;
            if SecTrustSetOCSPResponse(trust.0, data.0) != 0 { return None }
        }
        evaluate(&trust, self.revocation)
    }
}
unsafe extern "C" fn verify(store: usize, state: *mut Validation) -> i32 {
    let state = &mut *state;
    state.error = state.check(store).unwrap_or(CERT_UNKNOWN);
    let ok = state.error == 0;
    (state.api.X509_STORE_CTX_set_error)(store, if ok { 0 } else { 28 });
    ok as i32
}

pub(super) struct Stream {
    api: &'static Api,
    ssl: usize,
    input: usize,
    output: usize,
    validation: Box<Validation>,
}
impl Drop for Stream {
    fn drop(&mut self) {
        let _guard = thread::fibers::host_qos();
        unsafe { (self.api.SSL_free)(self.ssl) }
    }
}
impl Stream {
    pub(super) unsafe fn new(name: &str, policy: Policy) -> Result<Self, u32> {
        let api = API.as_ref().ok_or(UNSUPPORTED)?;
        let host = CString::new(name).map_err(|_| TOKEN_ERROR)?;
        let mut validation = Box::new(Validation {
            api, host, ssl: 0, revocation: policy.revocation, error: CERT_UNKNOWN, leaf: vec![],
            #[cfg(test)] anchors: 0,
        });
        let ctx = (api.SSL_CTX_new)((api.TLS_client_method)());
        if ctx == 0 { return Err(UNSUPPORTED) }
        (api.SSL_CTX_set_verify)(ctx, 1, 0);
        (api.SSL_CTX_set_cert_verify_callback)(ctx, verify, &mut *validation);
        let ssl = (api.SSL_new)(ctx);
        (api.SSL_CTX_free)(ctx);
        if ssl == 0 { return Err(UNSUPPORTED) }
        validation.ssl = ssl;
        let mut stream = Self { api, ssl, input: 0, output: 0, validation };
        let min = if policy.protocols & TLS12 != 0 { 0x303 } else { 0x304 };
        let ciphers = c"ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES128-GCM-SHA256:\
            ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-AES256-GCM-SHA384";
        if (api.SSL_set_min_proto_version)(ssl, min) != 1 || (api.SSL_set_max_proto_version)(ssl, 0x304) != 1
            || (api.SSL_set_cipher_list)(ssl, ciphers.as_ptr()) != 1
            || (api.SSL_ctrl)(ssl, 55, 0, stream.validation.host.as_ptr().cast_mut().cast()) != 1 {
            return Err(UNSUPPORTED);
        }
        (api.SSL_ctrl)(ssl, 65, 1, null_mut());
        stream.input = (api.BIO_new)((api.BIO_s_mem)());
        stream.output = (api.BIO_new)((api.BIO_s_mem)());
        if stream.input == 0 || stream.output == 0 {
            if stream.input != 0 { (api.BIO_free)(stream.input); }
            if stream.output != 0 { (api.BIO_free)(stream.output); }
            return Err(0x8009_0300);
        }
        (api.SSL_set_bio)(ssl, stream.input, stream.output);
        Ok(stream)
    }
    #[cfg(test)]
    pub(super) fn anchors(&mut self, roots: Ref) { self.validation.anchors = roots as usize }
    pub(super) fn leaf(&self) -> &[u8] { &self.validation.leaf }
    pub(super) fn modern(&self) -> bool { unsafe { (self.api.SSL_version)(self.ssl) == 0x304 } }
    pub(super) unsafe fn suite(&self) -> u32 {
        let cipher = (self.api.SSL_get_current_cipher)(self.ssl);
        if cipher == 0 { return 0 }
        (self.api.SSL_CIPHER_get_id)(cipher) as u32 & 0xffff
    }
    unsafe fn feed(&self, data: &[u8]) -> bool {
        data.is_empty() || (self.api.BIO_write)(self.input, data.as_ptr(), data.len() as i32) == data.len() as i32
    }
    unsafe fn drain(&self, out: &mut Vec<u8>) {
        let mut chunk = [0; 4096];
        loop {
            let n = (self.api.BIO_read)(self.output, chunk.as_mut_ptr(), chunk.len() as i32);
            if n <= 0 { break }
            out.extend_from_slice(&chunk[..n as usize]);
        }
    }
    pub(super) unsafe fn handshake(&mut self, data: &[u8], out: &mut Vec<u8>) -> u32 {
        if !self.feed(data) { return TOKEN_ERROR }
        (self.api.ERR_clear_error)();
        let n = (self.api.SSL_connect)(self.ssl);
        let result = if n == 1 {
            // Never accept a session unless the trust callback completed successfully.
            self.validation.error
        } else if (self.api.SSL_get_error)(self.ssl, n) == 2 {
            CONTINUE
        } else if !self.validation.leaf.is_empty() && self.validation.error != 0 {
            self.validation.error
        } else {
            0x8009_0326
        };
        if result == 0 || result == CONTINUE { self.drain(out) }
        result
    }
    pub(super) unsafe fn close(&self, out: &mut Vec<u8>) -> u32 {
        if (self.api.SSL_shutdown)(self.ssl) < 0 { return TOKEN_ERROR }
        self.drain(out);
        0
    }
    pub(super) unsafe fn write(&self, data: &[u8], out: &mut Vec<u8>) -> bool {
        if (self.api.SSL_write)(self.ssl, data.as_ptr(), data.len() as i32) != data.len() as i32 { return false }
        self.drain(out);
        true
    }
    pub(super) unsafe fn read(&self, data: &[u8], out: &mut [u8]) -> Result<usize, u32> {
        if !self.feed(data) { return Err(TOKEN_ERROR) }
        (self.api.ERR_clear_error)();
        let n = (self.api.SSL_read)(self.ssl, out.as_mut_ptr(), out.len() as i32);
        if n > 0 { return Ok(n as usize) }
        match (self.api.SSL_get_error)(self.ssl, n) {
            2 => Ok(0), // TLS 1.3 post-handshake tickets do not contain application bytes.
            6 => Err(EXPIRED),
            _ => Err(0x8009_030f),
        }
    }
}
