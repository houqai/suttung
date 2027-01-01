//! crypt32: reads signed messages and the certificates in them.
//!
//! It only takes them apart. Whether a signature is good is decided in `wintrust`, and a certificate in `schannel::chain`. The list of
//! authorities is that of macOS, the other lists that belong to Windows itself are empty.
#![allow(non_snake_case)]
use crate::kernel32::{fail, str_a, str_w, unix_path, Bool, ERROR_FILE_NOT_FOUND, ERROR_INVALID_HANDLE};
use crate::modules::{api, Handle};
use crate::sync;
use crate::wintrust::{fields, item, items, seconds, Image, Item, Signed};
use std::ffi::{c_char, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};

api! {
    CertOpenStore CertOpenSystemStoreW CertOpenSystemStoreA CertCloseStore CertEnumCertificatesInStore
    CertFindCertificateInStore CertGetIssuerCertificateFromStore CertCreateCertificateContext
    CertFreeCertificateContext CertDuplicateCertificateContext CertGetCertificateContextProperty
    CertAddEncodedCertificateToStore CertAddCertificateContextToStore
    CertGetCertificateChain CertDuplicateCertificateChain CertFreeCertificateChain
    CertVerifyCertificateChainPolicy CertVerifyTimeValidity CertCompareCertificateName CertGetIntendedKeyUsage
    CertSetCertificateContextProperty CertFindChainInStore CryptAcquireCertificatePrivateKey
    CryptInstallOIDFunctionAddress CryptVerifyCertificateSignatureEx
    CertNameToStrA CertNameToStrW
    CryptQueryObject CryptMsgOpenToDecode CryptMsgUpdate CryptMsgGetParam CryptMsgClose CryptDecodeObjectEx
    CryptMemAlloc CryptMemRealloc CryptMemFree CryptProtectData CryptUnprotectData
}

const ERROR_MORE_DATA: u32 = 234;
const CRYPT_E_EXISTS: u32 = 0x8009_2005;
const CRYPT_E_INVALID_MSG_TYPE: u32 = 0x8009_1004;
const CRYPT_E_INVALID_INDEX: u32 = 0x8009_1008;
const CRYPT_E_BAD_ENCODE: u32 = 0x8009_2002;
const CRYPT_E_FILE_ERROR: u32 = 0x8009_2003;
const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
const CRYPT_E_NO_MATCH: u32 = 0x8009_2009;
const X509_AND_PKCS7: u32 = 0x1_0001;

#[repr(C)]
#[derive(Clone, Copy)]
struct Blob {
    len: u32,
    at: *const u8,
}
narrow::shape!(Blob { len: u32, at: *const u8 });
impl Blob {
    unsafe fn get(&self) -> &[u8] {
        if self.at.is_null() { &[] } else { std::slice::from_raw_parts(self.at, self.len as usize) }
    }
}

/// Builds a structure together with all that it points to, in one piece of memory at a known address.
struct Builder {
    base: usize,
    bytes: Vec<u8>,
}
impl Builder {
    /// `size` is that of the structure itself, which comes first.
    fn new(base: usize, size: usize) -> Builder {
        Builder { base, bytes: vec![0; size] }
    }
    /// Adds data behind the structure. Returns its address.
    fn add(&mut self, data: &[u8]) -> u64 {
        self.bytes.resize(self.bytes.len().next_multiple_of(8), 0);
        let at = self.base + self.bytes.len();
        self.bytes.extend_from_slice(data);
        at as u64
    }
    fn words(&mut self, words: &[u64]) -> u64 {
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.add(&bytes)
    }
    fn blob(&mut self, data: &[u8]) -> [u64; 2] {
        [data.len() as u64, self.add(data)]
    }
    fn name(&mut self, name: &[u8]) -> u64 {
        self.add(&[dotted(name).as_bytes(), b"\0"].concat())
    }
    /// An algorithm: its name and parameters.
    fn algorithm(&mut self, list: &[u8]) -> Option<[u64; 3]> {
        let list = items(list)?;
        let [len, at] = self.blob(list.get(1).map_or(&[], |i| i.all));
        Some([self.name(list.first()?.body), len, at])
    }
    fn attributes(&mut self, list: &[Item]) -> Option<[u64; 2]> {
        let mut all = Vec::new();
        for attribute in list {
            let parts = items(attribute.body)?;
            let mut values = Vec::new();
            for value in items(parts.get(1)?.body)? {
                values.extend(self.blob(value.all));
            }
            all.extend([self.name(parts[0].body), values.len() as u64 / 2, self.words(&values)]);
        }
        Some([list.len() as u64, self.words(&all)])
    }
    fn finish(mut self, structure: &[u64]) -> Vec<u8> {
        for (place, word) in self.bytes.chunks_exact_mut(8).zip(structure) {
            place.copy_from_slice(&word.to_le_bytes());
        }
        self.bytes
    }
}
/// The usual way to write an object identifier, like 1.2.840.
pub(crate) fn dotted(name: &[u8]) -> String {
    let mut numbers = Vec::new();
    let mut n = 0u64;
    for byte in name {
        n = n << 7 | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            if numbers.is_empty() {
                let first = (n / 40).min(2);
                numbers.push(first);
                n -= first * 40;
            }
            numbers.push(n);
            n = 0;
        }
    }
    numbers.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
}
/// Windows has numbers with the lowest byte first.
fn reversed(number: &[u8]) -> Vec<u8> {
    number.iter().rev().copied().collect()
}
/// Gives a result to a program that asks for the size first.
unsafe fn give(data: &[u8], out: *mut u8, len: *mut u32) -> Bool {
    let room = std::mem::replace(&mut *len, data.len() as u32) as usize;
    if out.is_null() {
        return 1;
    }
    if room < data.len() {
        return fail(ERROR_MORE_DATA, 0);
    }
    out.copy_from_nonoverlapping(data.as_ptr(), data.len());
    1
}

// --- Certificates ---

/// What programs get to see of a certificate. The rest belongs to us.
#[repr(C)]
pub(crate) struct Certificate {
    encoding: u32,
    encoded: *const u8,
    len: u32,
    info: *const u64,
    store: Handle,
    users: AtomicU32,
    index: usize,
    bytes: Vec<u8>,
    _info: Vec<u64>,
}
narrow::unknown!(Certificate);
/// Where these are in CERT_INFO, in words.
const INFO_SERIAL: usize = 1;
const INFO_ISSUER: usize = 6;
const INFO_TIMES: usize = 8;
const INFO_EXTENSIONS: usize = 24;
const INFO_WORDS: usize = 26;

fn certificate_info(from: &[u8]) -> Option<Vec<u64>> {
    let list = fields(from)?;
    let [serial, algorithm, issuer, times, subject, key] = list.get(..6)? else { return None };
    let make = |base: usize| {
        let mut b = Builder::new(base, INFO_WORDS * 8);
        let mut info = vec![2]; // version 3
        info.extend(b.blob(&reversed(serial.body)));
        info.extend(b.algorithm(algorithm.body)?);
        info.extend(b.blob(issuer.all));
        info.extend(items(times.body)?.iter().map(file_time).collect::<Option<Vec<u64>>>()?);
        info.extend(b.blob(subject.all));
        let key = items(key.body)?;
        info.extend(b.algorithm(key.first()?.body)?);
        // Bits, with the number of unused ones in front.
        let (unused, bits) = key.get(1)?.body.split_first()?;
        info.extend(b.blob(bits));
        info.push(u64::from(*unused));
        info.extend([0; 6]); // unique identifiers, which nobody has
        const EXTENSIONS: u8 = 0xa3;
        const BOOLEAN: u8 = 1;
        let extensions = match list.iter().find(|i| i.tag == EXTENSIONS) {
            Some(all) => items(item(all.body)?.body)?,
            None => Vec::new(),
        };
        let mut all = Vec::new();
        for extension in &extensions {
            let parts = items(extension.body)?;
            let is_critical = parts.get(1).is_some_and(|p| p.tag == BOOLEAN && p.body != [0]);
            let [len, at] = b.blob(parts.last()?.body);
            all.extend([b.name(parts.first()?.body), u64::from(is_critical), len, at]);
        }
        info.extend([extensions.len() as u64, if all.is_empty() { 0 } else { b.words(&all) }]);
        Some(b.finish(&info))
    };
    // The addresses inside depend on where it is.
    let mut memory = vec![0u64; make(0)?.len().div_ceil(8)];
    let made = make(memory.as_ptr() as usize)?;
    for (word, bytes) in memory.iter_mut().zip(made.chunks(8)) {
        let mut whole = [0; 8];
        whole[..bytes.len()].copy_from_slice(bytes);
        *word = u64::from_le_bytes(whole);
    }
    Some(memory)
}
const FROM_1601_TO_2001: f64 = 12_622_780_800.0;
fn file_time(at: &Item) -> Option<u64> {
    Some(((time(at)? + FROM_1601_TO_2001) * 1e7) as u64)
}
/// In seconds since 2001.
pub(crate) fn time(time: &Item) -> Option<f64> {
    const UTC_TIME: u8 = 0x17;
    let mut text = time.body.to_vec();
    if time.tag == UTC_TIME {
        // Two digits for the year.
        let century: &[u8] = if *text.first()? >= b'5' { b"19" } else { b"20" };
        text.splice(0..0, century.iter().copied());
    }
    seconds(&text)
}

struct Store {
    certificates: Mutex<Vec<Vec<u8>>>,
    writable: bool,
}
fn new_store(list: Vec<Vec<u8>>, writable: bool) -> Handle {
    let store = Store { certificates: Mutex::new(list), writable };
    sync::create(None, sync::Kind::Other(Arc::new(store)))
}
unsafe extern "win64" fn CertOpenStore(provider: usize, _encoding: u32, _key: usize, flags: u32, parameter: usize) -> Handle {
    const OF_MESSAGE: usize = 1;
    const MEMORY: usize = 2;
    const READ_ONLY: u32 = 0x8000;
    const OF_PKCS7: usize = 5;
    const SYSTEM_A: usize = 9;
    const SYSTEM_W: usize = 10;
    const SYSTEM_REGISTRY_W: usize = 13;
    match provider {
        OF_MESSAGE => match sync::other::<Message>(parameter) {
            Some(message) => store_of(&message.0.lock().unwrap()),
            None => fail(ERROR_INVALID_HANDLE, 0),
        },
        MEMORY => new_store(Vec::new(), flags & READ_ONLY == 0),
        OF_PKCS7 if parameter != 0 => store_of((*(parameter as *const Blob)).get()),
        SYSTEM_A if parameter != 0 => system_store(&str_a(parameter as *const i8)),
        SYSTEM_W | SYSTEM_REGISTRY_W if parameter != 0 => system_store(&str_w(parameter as *const u16)),
        _ => empty_store(),
    }
}
/// Programs that check certificates themselves take those of the authorities from the store "ROOT".
fn system_store(name: &str) -> Handle {
    static ROOTS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    if !name.eq_ignore_ascii_case("root") {
        return empty_store();
    }
    let certificates = ROOTS.get_or_init(crate::wintrust::authorities).clone();
    new_store(certificates, false)
}
fn store_of(message: &[u8]) -> Handle {
    let Some(signed) = Signed::new(message) else { return fail(CRYPT_E_BAD_ENCODE, 0) };
    let certificates = signed.certificates.iter().map(|c| c.to_vec()).collect();
    new_store(certificates, false)
}
fn empty_store() -> Handle {
    new_store(Vec::new(), false)
}
unsafe extern "win64" fn CertOpenSystemStoreW(_provider: usize, name: *const u16) -> Handle {
    system_store(&str_w(name))
}
unsafe extern "win64" fn CertOpenSystemStoreA(_provider: usize, name: *const i8) -> Handle {
    system_store(&str_a(name))
}
unsafe extern "win64" fn CertCloseStore(store: Handle, _flags: u32) -> Bool {
    if store == 0 || sync::close(store) { 1 } else { fail(ERROR_INVALID_HANDLE, 0) }
}
/// The issuer and serial number identify a certificate even if its encoding changes.
fn identity(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let parts = fields(bytes)?;
    let serial = parts.first()?.body;
    let zeros = serial.iter().take_while(|b| **b == 0).count();
    Some((parts.get(2)?.all, &serial[zeros..]))
}
unsafe extern "win64" fn CertAddEncodedCertificateToStore(
    handle: Handle, encoding: u32, encoded: *const u8, len: u32, disposition: u32,
    context: *mut *mut Certificate,
) -> Bool {
    const NEW: u32 = 1;
    const USE_EXISTING: u32 = 2;
    const ALWAYS: u32 = 4;
    const NEWER: u32 = 6;
    const NEWER_INHERIT: u32 = 7;
    if !context.is_null() {
        *context = std::ptr::null_mut();
    }
    if encoding & 0xffff != 1 || !(NEW..=NEWER_INHERIT).contains(&disposition) {
        return fail(crate::kernel32::ERROR_INVALID_PARAMETER, 0);
    }
    if encoded.is_null() || len == 0 {
        return fail(CRYPT_E_BAD_ENCODE, 0);
    }
    let mut bytes = std::slice::from_raw_parts(encoded, len as usize).to_vec();
    let Some(mut info) = certificate_info(&bytes) else { return fail(CRYPT_E_BAD_ENCODE, 0) };
    let mut index = 0;
    if handle != 0 {
        let Some(store) = sync::other::<Store>(handle) else { return fail(ERROR_INVALID_HANDLE, 0) };
        if !store.writable {
            return fail(5, 0); // ERROR_ACCESS_DENIED
        }
        let mut list = store.certificates.lock().unwrap();
        let id = identity(&bytes);
        let existing = if disposition == ALWAYS { None } else { list.iter().position(|c| identity(c) == id) };
        if let Some(i) = existing {
            index = i;
            match disposition {
                NEW => return fail(CRYPT_E_EXISTS, 0),
                USE_EXISTING => {
                    bytes = list[i].clone();
                    info = certificate_info(&bytes).unwrap();
                }
                _ => {
                    // NotBefore follows the issuer blob in CERT_INFO. Only encoded data is stored.
                    if matches!(disposition, NEWER | NEWER_INHERIT) {
                        let old = certificate_info(&list[i]).unwrap();
                        if info[INFO_ISSUER + 2] <= old[INFO_ISSUER + 2] {
                            return fail(CRYPT_E_EXISTS, 0);
                        }
                    }
                    list[i] = bytes.clone();
                }
            }
        } else {
            index = list.len();
            list.push(bytes.clone());
        }
    }
    if !context.is_null() {
        *context = make_context(handle, index, encoding, bytes, info);
    }
    1
}
unsafe extern "win64" fn CertAddCertificateContextToStore(
    store: Handle, certificate: *const Certificate, disposition: u32, context: *mut *mut Certificate,
) -> Bool {
    let Some(c) = certificate.as_ref() else { return fail(crate::kernel32::ERROR_INVALID_PARAMETER, 0) };
    CertAddEncodedCertificateToStore(store, c.encoding, c.encoded, c.len, disposition, context)
}
unsafe extern "win64" fn CertEnumCertificatesInStore(store: Handle, previous: *mut Certificate) -> *mut Certificate {
    next_certificate(store, previous, |_| true)
}
unsafe extern "win64" fn CertFindCertificateInStore(
    store: Handle, _encoding: u32, _flags: u32, kind: u32, wanted: *const u64, previous: *mut Certificate,
) -> *mut Certificate {
    const ANY: u32 = 0;
    const SUBJECT: u32 = 11 << 16;
    match kind {
        ANY => next_certificate(store, previous, |_| true),
        // Its issuer has given a certificate this number.
        SUBJECT if !wanted.is_null() => {
            let wanted_blob = |at: usize| (*wanted.add(at).cast::<Blob>()).get();
            let (issuer, mut serial) = (wanted_blob(INFO_ISSUER), reversed(wanted_blob(INFO_SERIAL)));
            let zeros = serial.iter().take_while(|b| **b == 0).count();
            serial.drain(..zeros);
            next_certificate(store, previous, |c| {
                fields(c).is_some_and(|f| {
                    let zeros = f[0].body.iter().take_while(|b| **b == 0).count();
                    f.get(2).is_some_and(|i| i.all == issuer) && f[0].body[zeros..] == serial
                })
            })
        }
        _ => {
            eprintln!("suttung: cannot look for certificates by {:#x}", kind);
            CertFreeCertificateContext(previous);
            fail(CRYPT_E_NOT_FOUND, std::ptr::null_mut())
        }
    }
}
unsafe extern "win64" fn CertGetIssuerCertificateFromStore(
    store: Handle, subject: *const Certificate, previous: *mut Certificate, _flags: *mut u32,
) -> *mut Certificate {
    const CRYPT_E_SELF_SIGNED: u32 = 0x8009_2007;
    let none = std::ptr::null_mut();
    let Some(subject_fields) = (!subject.is_null()).then(|| fields(&(*subject).bytes)).flatten() else {
        CertFreeCertificateContext(previous);
        return fail(CRYPT_E_NOT_FOUND, none);
    };
    let (Some(issuer), Some(sub_name)) = (subject_fields.get(2), subject_fields.get(4)) else {
        CertFreeCertificateContext(previous);
        return fail(CRYPT_E_NOT_FOUND, none);
    };
    if issuer.all == sub_name.all {
        CertFreeCertificateContext(previous);
        return fail(CRYPT_E_SELF_SIGNED, none);
    }
    // Keep the requested verification bits set. A matching issuer name alone proves no signature.
    next_certificate(store, previous, |c| {
        fields(c).is_some_and(|f| f.get(4).is_some_and(|s| s.all == issuer.all))
    })
}
/// The first one after `previous`, which is given back, that fits.
unsafe fn next_certificate(handle: Handle, previous: *mut Certificate, fits: impl Fn(&[u8]) -> bool) -> *mut Certificate {
    let none = std::ptr::null_mut();
    let Some(store) = sync::other::<Store>(handle) else { return fail(ERROR_INVALID_HANDLE, none) };
    // ADD_ALWAYS can leave identical certificates at different positions.
    let start = if previous.is_null() { 0 } else { (*previous).index + 1 };
    CertFreeCertificateContext(previous);
    let list = store.certificates.lock().unwrap();
    let found = list.iter().enumerate().skip(start).filter(|(_, c)| fits(c))
        .find_map(|(i, c)| Some((i, c.clone(), certificate_info(c)?)));
    let Some((index, bytes, info)) = found else { return fail(CRYPT_E_NOT_FOUND, none) };
    make_context(handle, index, X509_AND_PKCS7, bytes, info)
}
fn make_context(handle: Handle, index: usize, encoding: u32, bytes: Vec<u8>, info: Vec<u64>) -> *mut Certificate {
    Box::into_raw(Box::new(Certificate {
        encoding,
        encoded: bytes.as_ptr(),
        len: bytes.len() as u32,
        info: info.as_ptr(),
        store: handle,
        users: AtomicU32::new(1),
        index,
        bytes,
        _info: info,
    }))
}
pub(crate) unsafe extern "win64" fn CertCreateCertificateContext(
    encoding: u32, encoded: *const u8, len: u32,
) -> *mut Certificate {
    let none = std::ptr::null_mut();
    if encoded.is_null() || len == 0 {
        return fail(CRYPT_E_BAD_ENCODE, none);
    }
    let bytes = std::slice::from_raw_parts(encoded, len as usize).to_vec();
    let Some(info) = certificate_info(&bytes) else { return fail(CRYPT_E_BAD_ENCODE, none) };
    make_context(0, 0, if encoding == 0 { X509_AND_PKCS7 } else { encoding }, bytes, info)
}
pub(crate) unsafe extern "win64" fn CertFreeCertificateContext(certificate: *mut Certificate) -> Bool {
    if !certificate.is_null() && (*certificate).users.fetch_sub(1, SeqCst) == 1 {
        drop(Box::from_raw(certificate));
    }
    1
}
unsafe extern "win64" fn CertDuplicateCertificateContext(certificate: *mut Certificate) -> *mut Certificate {
    if !certificate.is_null() {
        (*certificate).users.fetch_add(1, SeqCst);
    }
    certificate
}

// --- Chains of certificates ---

/// CERT_CHAIN_ELEMENT
#[repr(C)]
struct Element {
    size: u32,
    certificate: *mut Certificate,
    errors: u32,
    info: u32,
    revocation: usize,
    issuance: usize,
    application: usize,
    text: usize,
}
/// CERT_SIMPLE_CHAIN
#[repr(C)]
struct SimpleChain {
    size: u32,
    errors: u32,
    info: u32,
    count: u32,
    elements: *const *const Element,
    trust_list: usize,
    has_freshness: Bool,
    freshness: u32,
}
/// CERT_CHAIN_CONTEXT, and behind it what belongs to us.
#[repr(C)]
struct ChainContext {
    size: u32,
    errors: u32,
    info: u32,
    count: u32,
    chains: *const *const SimpleChain,
    worse_count: u32,
    worse: usize,
    has_freshness: Bool,
    freshness: u32,
    flags: u32,
    id: [u32; 4],
    users: AtomicU32,
    elements: Vec<Element>,
    _places: Vec<*const Element>,
    _chain: Box<SimpleChain>,
    _chain_place: Box<*const SimpleChain>,
}
narrow::unknown!(ChainContext);
/// The start of CERT_CHAIN_PARA: which usages the certificate must allow.
#[repr(C)]
struct ChainWishes {
    size: u32,
    _space: u32,
    kind: u32,
    _space_of_kind: u32,
    count: u32,
    usages: *const *const i8,
}
narrow::unknown!(ChainWishes);
unsafe extern "win64" fn CertGetCertificateChain(
    engine: Handle, certificate: *const Certificate, time: *const u64, more: Handle, wishes: *const ChainWishes,
    flags: u32, _reserved: usize, out: *mut *mut ChainContext,
) -> Bool {
    use crate::schannel::chain;
    const LOCAL_MACHINE: Handle = 1;
    const CACHE_ONLY: u32 = 4;
    const REVOCATION: u32 = 0x7000_0000;
    const REVOCATION_CACHE_ONLY: u32 = 0x8000_0000;
    const NAME_MATCHES_ISSUER: u32 = 4;
    const SELF_SIGNED: u32 = 8;
    const PREFERRED_ISSUER: u32 = 0x100;
    if certificate.is_null() || out.is_null() || engine > LOCAL_MACHINE {
        return fail(crate::kernel32::ERROR_INVALID_PARAMETER, 0);
    }
    *out = std::ptr::null_mut();
    let mut certificates = vec![(*certificate).bytes.clone()];
    for store in [(*certificate).store, more] {
        if let Some(store) = sync::other::<Store>(store) {
            certificates.extend(store.certificates.lock().unwrap().iter().cloned());
        }
    }
    let usages = match wishes.as_ref() {
        Some(w) if w.size as usize >= size_of::<ChainWishes>() && !w.usages.is_null() => {
            (0..w.count as usize).map(|i| str_a(*w.usages.add(i))).collect()
        }
        _ => Vec::new(),
    };
    let wanted = chain::Wanted {
        time: (!time.is_null()).then(|| time.read_unaligned() as f64 / 1e7 - FROM_1601_TO_2001),
        usages,
        needs_all: wishes.as_ref().is_some_and(|w| w.kind == 0),
        revocation: flags & REVOCATION != 0,
        may_ask_network: flags & CACHE_ONLY == 0,
        may_ask_network_for_revocation: flags & (CACHE_ONLY | REVOCATION_CACHE_ONLY) == 0,
    };
    let Some(found) = chain::build(&certificates, &wanted) else { return fail(CRYPT_E_BAD_ENCODE, 0) };
    let mut elements = Vec::new();
    for link in found.links {
        let info = if link.is_self_signed { SELF_SIGNED } else { NAME_MATCHES_ISSUER } | PREFERRED_ISSUER;
        let certificate = CertCreateCertificateContext(0, link.encoded.as_ptr(), link.encoded.len() as u32);
        let size = size_of::<Element>() as u32;
        elements.push(Element {
            size, certificate, errors: link.errors, info, revocation: 0, issuance: 0, application: 0, text: 0,
        });
    }
    let places: Vec<*const Element> = elements.iter().map(|e| e as *const Element).collect();
    let chain = Box::new(SimpleChain {
        size: size_of::<SimpleChain>() as u32,
        errors: found.errors,
        info: PREFERRED_ISSUER,
        count: places.len() as u32,
        elements: places.as_ptr(),
        trust_list: 0,
        has_freshness: 0,
        freshness: 0,
    });
    let chain_place = Box::new(&*chain as *const SimpleChain);
    *out = Box::into_raw(Box::new(ChainContext {
        size: std::mem::offset_of!(ChainContext, users).next_multiple_of(8) as u32,
        errors: found.errors,
        info: PREFERRED_ISSUER,
        count: 1,
        chains: &*chain_place,
        worse_count: 0,
        worse: 0,
        has_freshness: 0,
        freshness: 0,
        flags,
        id: [0; 4],
        users: AtomicU32::new(1),
        elements,
        _places: places,
        _chain: chain,
        _chain_place: chain_place,
    }));
    1
}
/// CERT_CHAIN_POLICY_PARA
#[repr(C)]
struct PolicyWishes {
    size: u32,
    flags: u32,
    more: *const ServerWishes,
}
narrow::unknown!(PolicyWishes);
/// SSL_EXTRA_CERT_CHAIN_POLICY_PARA
#[repr(C)]
struct ServerWishes {
    size: u32,
    side: u32,
    ignored: u32,
    host: *const u16,
}
/// CERT_CHAIN_POLICY_STATUS
#[repr(C)]
struct PolicyStatus {
    size: u32,
    error: u32,
    chain: i32,
    element: i32,
    more: usize,
}
narrow::unknown!(PolicyStatus);
/// Says whether a chain is good enough for a purpose. Programs may name problems to overlook.
unsafe extern "win64" fn CertVerifyCertificateChainPolicy(
    policy: usize, chain: *const ChainContext, wishes: *const PolicyWishes, status: *mut PolicyStatus,
) -> Bool {
    use crate::schannel::chain::*;
    const BASE: usize = 1;
    const PROGRAMS: usize = 2;
    const SERVERS: usize = 4;
    const FOR_PROGRAMS: &str = "1.3.6.1.5.5.7.3.3";
    const FOR_CLIENTS: &str = "1.3.6.1.5.5.7.3.2";
    // In the flags of all policies, and in those for servers.
    const ANY_TIME: (u32, u32) = (1, 0x2000);
    const ANY_AUTHORITY: (u32, u32) = (0x10, 0x100);
    const ANY_USAGE: (u32, u32) = (0x20, 0x200);
    const ANY_NAME: (u32, u32) = (0x40, 0x1000);
    const ANY_REVOCATION: (u32, u32) = (0x100, 0x80);
    const CLIENT: u32 = 1;
    if chain.is_null() || status.is_null() {
        return fail(crate::kernel32::ERROR_INVALID_PARAMETER, 0);
    }
    if !matches!(policy, BASE | PROGRAMS | SERVERS) {
        eprintln!("suttung: the policy {policy:#x} for certificates is not supported");
        return fail(ERROR_FILE_NOT_FOUND, 0);
    }
    let flags = wishes.as_ref().map_or(0, |w| w.flags);
    let server = wishes.as_ref().filter(|_| policy == SERVERS).and_then(|w| w.more.as_ref());
    let overlooks = |(general, for_servers): (u32, u32)| {
        flags & general != 0 || server.is_some_and(|s| s.ignored & for_servers != 0)
    };
    let elements = &(*chain).elements;
    let leaf = &(*elements[0].certificate).bytes;
    let usage = match policy {
        PROGRAMS => Some(FOR_PROGRAMS),
        SERVERS if server.is_some_and(|s| s.side == CLIENT) => Some(FOR_CLIENTS),
        SERVERS => Some(SERVER),
        _ => None,
    };
    let errors = (*chain).errors;
    let has = |error: u32| errors & error != 0;
    let is_wrong_usage = has(NOT_VALID_FOR_USAGE) || usage.is_some_and(|u| !allows(leaf, u));
    let is_wrong_host = server.is_some_and(|s| {
        s.side != CLIENT && !s.host.is_null() && !is_for_host(leaf, &str_w(s.host))
    });
    let at = |error: u32| elements.iter().position(|e| e.errors & error != 0).map_or(-1, |i| i as i32);
    // The worst comes first.
    let (error, element) = if has(IS_REVOKED) {
        (0x8009_2010, at(IS_REVOKED))
    } else if has(PARTIAL_CHAIN) {
        (0x800b_010a, -1)
    } else if has(UNTRUSTED_ROOT) && !overlooks(ANY_AUTHORITY) {
        (0x800b_0109, at(UNTRUSTED_ROOT))
    } else if has(NOT_TIME_VALID) && !overlooks(ANY_TIME) {
        (0x800b_0101, at(NOT_TIME_VALID))
    } else if is_wrong_usage && !overlooks(ANY_USAGE) {
        (0x800b_0110, at(NOT_VALID_FOR_USAGE).max(0))
    } else if is_wrong_host && !overlooks(ANY_NAME) {
        (0x800b_010f, 0)
    } else if has(OFFLINE_REVOCATION) && !overlooks(ANY_REVOCATION) {
        (0x8009_2013, 0)
    } else if has(REVOCATION_UNKNOWN) && !overlooks(ANY_REVOCATION) {
        (0x8009_2012, 0)
    } else {
        (0, -1)
    };
    (*status).error = error;
    (*status).chain = if error == 0 { -1 } else { 0 };
    (*status).element = element;
    // A result, even a bad one, counts as success of the call.
    1
}
unsafe extern "win64" fn CertDuplicateCertificateChain(chain: *mut ChainContext) -> *mut ChainContext {
    if !chain.is_null() {
        (*chain).users.fetch_add(1, SeqCst);
    }
    chain
}
unsafe extern "win64" fn CertFreeCertificateChain(chain: *mut ChainContext) {
    if !chain.is_null() && (*chain).users.fetch_sub(1, SeqCst) == 1 {
        for element in &Box::from_raw(chain).elements {
            CertFreeCertificateContext(element.certificate);
        }
    }
}

/// -1 if the certificate is not valid yet, and 1 if it is no longer.
unsafe extern "win64" fn CertVerifyTimeValidity(at: *const u64, info: *const u64) -> i32 {
    let mut now = 0u64;
    if at.is_null() {
        crate::kernel32::GetSystemTimeAsFileTime(&mut now);
    } else {
        now = at.read_unaligned();
    }
    let [from, to] = [0, 1].map(|i| *info.add(INFO_TIMES + i));
    if now < from { -1 } else { (now > to) as i32 }
}
unsafe extern "win64" fn CertCompareCertificateName(_encoding: u32, a: *const Blob, b: *const Blob) -> Bool {
    ((*a).get() == (*b).get()) as Bool
}
/// The bits for what the key may be used for. Without them the last error is 0.
unsafe extern "win64" fn CertGetIntendedKeyUsage(_encoding: u32, info: *const u64, out: *mut u8, room: u32) -> Bool {
    const KEY_USAGE: &str = "2.5.29.15";
    std::ptr::write_bytes(out, 0, room as usize);
    let count = *info.add(INFO_EXTENSIONS) as u32 as usize;
    for i in 0..count {
        let extension = (*info.add(INFO_EXTENSIONS + 1) as *const u64).add(i * 4);
        if str_a(*extension as *const i8) != KEY_USAGE {
            continue;
        }
        let value = (*extension.add(2).cast::<Blob>()).get();
        // The first byte tells how many bits at the end are not used.
        let Some((_, bits)) = item(value).and_then(|i| i.body.split_first()) else { break };
        out.copy_from_nonoverlapping(bits.as_ptr(), bits.len().min(room as usize));
        return 1;
    }
    fail(0, 0)
}
/// Our certificates only have the properties that can be worked out from them.
unsafe extern "win64" fn CertSetCertificateContextProperty(_: *const Certificate, id: u32, _flags: u32, _data: usize) -> Bool {
    gunnlod::once(format!("suttung: property {id} of certificates cannot be set"));
    fail(crate::kernel32::ERROR_NOT_SUPPORTED, 0)
}
/// Looks for certificates that tell a server who the user is. There are none, since we have no private keys.
unsafe extern "win64" fn CertFindChainInStore(
    _store: Handle, _encoding: u32, _flags: u32, _kind: u32, _wanted: usize, previous: *mut ChainContext,
) -> *mut ChainContext {
    CertFreeCertificateChain(previous);
    fail(CRYPT_E_NOT_FOUND, std::ptr::null_mut())
}
unsafe extern "win64" fn CryptAcquireCertificatePrivateKey(
    _: *const Certificate, _flags: u32, _parameters: usize, _key: usize, _kind: usize, _must_free: usize,
) -> Bool {
    const CRYPT_E_NO_KEY_PROPERTY: u32 = 0x8009_200b;
    fail(CRYPT_E_NO_KEY_PROPERTY, 0)
}
/// Chromium wants its own list of revoked certificates to be asked too. macOS checks the chains, and never asks the
/// program, so it must not believe that.
unsafe extern "win64" fn CryptInstallOIDFunctionAddress(
    _module: Handle, _encoding: u32, _name: usize, _count: u32, _functions: usize, _flags: u32,
) -> Bool {
    gunnlod::once("suttung: programs cannot take part in checking certificates".into());
    fail(crate::kernel32::ERROR_NOT_SUPPORTED, 0)
}
/// Never says that a signature is good without a check.
unsafe extern "win64" fn CryptVerifyCertificateSignatureEx(
    _provider: usize, _encoding: u32, _kind: u32, _subject: usize, _issuer_kind: u32, _issuer: usize, _flags: u32, _extra: usize,
) -> Bool {
    gunnlod::once("suttung: CryptVerifyCertificateSignatureEx is not supported".into());
    fail(crate::kernel32::ERROR_NOT_SUPPORTED, 0)
}

unsafe extern "win64" fn CertGetCertificateContextProperty(
    certificate: *const Certificate, id: u32, out: *mut u8, len: *mut u32,
) -> Bool {
    const CERT_SHA1_HASH_PROP_ID: u32 = 3;
    const CERT_MD5_HASH_PROP_ID: u32 = 4;
    const CERT_SHA256_HASH_PROP_ID: u32 = 107;
    extern "C" {
        fn CC_MD5(data: *const u8, len: u32, out: *mut u8) -> *mut u8;
        fn CC_SHA1(data: *const u8, len: u32, out: *mut u8) -> *mut u8;
        fn CC_SHA256(data: *const u8, len: u32, out: *mut u8) -> *mut u8;
    }
    if certificate.is_null() || len.is_null() {
        return fail(CRYPT_E_NOT_FOUND, 0);
    }
    let bytes = std::slice::from_raw_parts((*certificate).encoded, (*certificate).len as usize);
    let mut hash = [0u8; 32];
    let size = match id {
        CERT_SHA1_HASH_PROP_ID => {
            CC_SHA1(bytes.as_ptr(), bytes.len() as u32, hash.as_mut_ptr());
            20
        }
        CERT_MD5_HASH_PROP_ID => {
            CC_MD5(bytes.as_ptr(), bytes.len() as u32, hash.as_mut_ptr());
            16
        }
        CERT_SHA256_HASH_PROP_ID => {
            CC_SHA256(bytes.as_ptr(), bytes.len() as u32, hash.as_mut_ptr());
            32
        }
        _ => return fail(CRYPT_E_NOT_FOUND, 0),
    };
    give(&hash[..size], out, len)
}
fn format_name(der: &[u8], kind: u32) -> String {
    const X500: u32 = 3;
    let mut parts = Vec::new();
    let Some(seq) = item(der).and_then(|s| items(s.body)) else { return String::new() };
    for rdn in seq {
        let Some(attrs) = items(rdn.body) else { continue };
        for attr in attrs {
            let Some(pair) = items(attr.body) else { continue };
            let [oid, val] = pair.as_slice() else { continue };
            let text = String::from_utf8_lossy(val.body).into_owned();
            if kind & 0xff == X500 {
                let oid = dotted(oid.body);
                let label = match oid.as_str() {
                    "2.5.4.3" => "CN",
                    "2.5.4.6" => "C",
                    "2.5.4.7" => "L",
                    "2.5.4.8" => "S",
                    "2.5.4.10" => "O",
                    "2.5.4.11" => "OU",
                    _ => &oid,
                };
                parts.push(format!("{label}={text}"));
            } else {
                parts.push(text);
            }
        }
    }
    parts.join(", ")
}
unsafe extern "win64" fn CertNameToStrA(_encoding: u32, name: *const Blob, kind: u32, out: *mut u8, room: u32) -> u32 {
    let text = if name.is_null() { String::new() } else { format_name((*name).get(), kind) };
    let bytes = text.as_bytes();
    if !out.is_null() && room > 0 {
        let n = bytes.len().min(room as usize - 1);
        out.copy_from_nonoverlapping(bytes.as_ptr(), n);
        *out.add(n) = 0;
        return (n + 1) as u32;
    }
    (bytes.len() + 1) as u32
}
unsafe extern "win64" fn CertNameToStrW(_encoding: u32, name: *const Blob, kind: u32, out: *mut u16, room: u32) -> u32 {
    let text = if name.is_null() { String::new() } else { format_name((*name).get(), kind) };
    let units: Vec<u16> = text.encode_utf16().collect();
    if !out.is_null() && room > 0 {
        let n = units.len().min(room as usize - 1);
        out.copy_from_nonoverlapping(units.as_ptr(), n);
        *out.add(n) = 0;
        return (n + 1) as u32;
    }
    (units.len() + 1) as u32
}

// --- Messages ---

/// A signed message, as it was given to us.
struct Message(Mutex<Vec<u8>>);
fn new_message(bytes: Vec<u8>) -> Handle {
    sync::create(None, sync::Kind::Other(Arc::new(Message(Mutex::new(bytes)))))
}

unsafe extern "win64" fn CryptQueryObject(
    from: u32, object: *const Blob, contents: u32, _formats: u32, _flags: u32, encoding: *mut u32, content: *mut u32,
    format: *mut u32, store: *mut Handle, message: *mut Handle, context: *mut usize,
) -> Bool {
    const FROM_FILE: u32 = 1;
    const PKCS7_SIGNED: u32 = 8;
    const PKCS7_SIGNED_EMBED: u32 = 10;
    const BINARY: u32 = 1;
    let bytes = if from == FROM_FILE {
        let path = unix_path(&str_w(object.cast()));
        let Some(file) = path.and_then(|p| std::fs::read(OsStr::from_bytes(p.to_bytes())).ok()) else {
            return fail(CRYPT_E_FILE_ERROR, 0);
        };
        file
    } else {
        (*object).get().to_vec()
    };
    let (kind, signature) = match Image::new(&bytes) {
        Some(image) => (PKCS7_SIGNED_EMBED, image.signature),
        None => (PKCS7_SIGNED, &bytes[..]),
    };
    if contents & 1 << kind == 0 || Signed::new(signature).is_none() {
        return fail(CRYPT_E_NO_MATCH, 0);
    }
    for (out, value) in [(encoding, X509_AND_PKCS7), (content, kind), (format, BINARY)] {
        if !out.is_null() {
            *out = value;
        }
    }
    if !store.is_null() {
        *store = store_of(signature);
    }
    if !message.is_null() {
        *message = new_message(signature.to_vec());
    }
    if !context.is_null() {
        *context = 0;
    }
    1
}
unsafe extern "win64" fn CryptMsgOpenToDecode(
    _encoding: u32, _flags: u32, _kind: u32, _provider: usize, _recipient: usize, _stream: usize,
) -> Handle {
    new_message(Vec::new())
}
unsafe extern "win64" fn CryptMsgUpdate(message: Handle, data: *const u8, len: u32, is_last: Bool) -> Bool {
    let Some(message) = sync::other::<Message>(message) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let mut bytes = message.0.lock().unwrap();
    bytes.extend_from_slice(Blob { len, at: data }.get());
    if is_last != 0 && Signed::new(&bytes).is_none() {
        return fail(CRYPT_E_BAD_ENCODE, 0);
    }
    1
}
unsafe extern "win64" fn CryptMsgClose(message: Handle) -> Bool {
    if message == 0 || sync::close(message) { 1 } else { fail(ERROR_INVALID_HANDLE, 0) }
}
unsafe extern "win64" fn CryptMsgGetParam(message: Handle, what: u32, index: u32, out: *mut u8, len: *mut u32) -> Bool {
    const SIGNER_COUNT: u32 = 5;
    const SIGNER_INFO: u32 = 6;
    const CERTIFICATE_COUNT: u32 = 11;
    const CERTIFICATE: u32 = 12;
    let Some(message) = sync::other::<Message>(message) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let bytes = message.0.lock().unwrap();
    let Some(signed) = Signed::new(&bytes) else { return fail(CRYPT_E_BAD_ENCODE, 0) };
    match what {
        SIGNER_COUNT => give(&1u32.to_le_bytes(), out, len),
        SIGNER_INFO if index > 0 => fail(CRYPT_E_INVALID_INDEX, 0),
        SIGNER_INFO => match signer_info(&signed, out as usize) {
            Some(info) => give(&info, out, len),
            None => fail(CRYPT_E_BAD_ENCODE, 0),
        },
        CERTIFICATE_COUNT => give(&(signed.certificates.len() as u32).to_le_bytes(), out, len),
        CERTIFICATE => match signed.certificates.get(index as usize) {
            Some(certificate) => give(certificate, out, len),
            None => fail(CRYPT_E_INVALID_INDEX, 0),
        },
        _ => {
            eprintln!("suttung: CryptMsgGetParam cannot tell {what}");
            fail(CRYPT_E_INVALID_MSG_TYPE, 0)
        }
    }
}
fn signer_info(signed: &Signed, base: usize) -> Option<Vec<u8>> {
    const WORDS: usize = 17;
    let mut b = Builder::new(base, WORDS * 8);
    let mut info = vec![1]; // the version
    info.extend(b.blob(signed.issuer));
    info.extend(b.blob(&reversed(signed.serial)));
    info.extend(b.algorithm(signed.hash_list)?);
    info.extend(b.algorithm(signed.algorithm_list)?);
    info.extend(b.blob(signed.signature));
    let signed_too = signed.signed_too.map_or(Some(Vec::new()), |list| items(list.body))?;
    info.extend(b.attributes(&signed_too)?);
    info.extend(b.attributes(&signed.attributes)?);
    Some(b.finish(&info))
}

/// Turns ASN.1 into structures. Only the two forms of a public RSA key are known.
unsafe extern "win64" fn CryptDecodeObjectEx(
    _encoding: u32, kind: *const c_char, from: *const u8, from_len: u32, flags: u32, _how: usize, out: *mut u8, len: *mut u32,
) -> Bool {
    const ALLOCATE: u32 = 0x8000;
    const RSA_FOR_CSP: usize = 19;
    const RSA_FOR_CNG: usize = 72;
    let from = Blob { len: from_len, at: from };
    let make: fn(&[u8], &[u8]) -> Vec<u8> = match kind as usize {
        RSA_FOR_CSP => csp_key,
        RSA_FOR_CNG => cng_key,
        other => {
            eprintln!("suttung: CryptDecodeObjectEx does not know type {other:#x}");
            return fail(ERROR_FILE_NOT_FOUND, 0);
        }
    };
    let numbers = item(from.get()).and_then(|key| items(key.body));
    let Some([modulus, exponent]) = numbers.as_deref() else { return fail(CRYPT_E_BAD_ENCODE, 0) };
    // A zero in front only says that the number is positive.
    let positive = |i: &Item| i.body[i.body.iter().take_while(|b| **b == 0).count()..].to_vec();
    let key = make(&positive(modulus), &positive(exponent));
    if flags & ALLOCATE == 0 {
        return give(&key, out, len);
    }
    // Programs free it with LocalFree.
    let memory = crate::sys::malloc(key.len()).cast::<u8>();
    memory.copy_from_nonoverlapping(key.as_ptr(), key.len());
    out.cast::<*mut u8>().write_unaligned(memory);
    *len = key.len() as u32;
    1
}
const RSA1: u32 = u32::from_le_bytes(*b"RSA1");
fn cng_key(modulus: &[u8], exponent: &[u8]) -> Vec<u8> {
    let header = [RSA1, modulus.len() as u32 * 8, exponent.len() as u32, modulus.len() as u32, 0, 0];
    [&header.map(u32::to_le_bytes).concat(), exponent, modulus].concat()
}
fn csp_key(modulus: &[u8], exponent: &[u8]) -> Vec<u8> {
    const PUBLIC_KEY: u32 = 0x0206;
    const RSA_KEY_EXCHANGE: u32 = 0xa400;
    let exponent = exponent.iter().fold(0, |n, b| n << 8 | u32::from(*b));
    let header = [PUBLIC_KEY, RSA_KEY_EXCHANGE, RSA1, modulus.len() as u32 * 8, exponent];
    [header.map(u32::to_le_bytes).concat(), reversed(modulus)].concat()
}

unsafe extern "win64" fn CryptMemAlloc(len: u32) -> *mut std::ffi::c_void {
    crate::sys::malloc((len as usize).max(1))
}
unsafe extern "win64" fn CryptMemRealloc(p: *mut std::ffi::c_void, len: u32) -> *mut std::ffi::c_void {
    crate::sys::realloc(p, (len as usize).max(1))
}
unsafe extern "win64" fn CryptMemFree(p: *mut std::ffi::c_void) {
    crate::sys::free(p);
}

// Callers may save the result as a credential. Never return plaintext as protected data.
unsafe fn no_data_protection(input: *const Blob, output: *mut Blob) -> Bool {
    if input.is_null() || output.is_null() {
        return fail(crate::kernel32::ERROR_INVALID_PARAMETER, 0);
    }
    *output = Blob { len: 0, at: std::ptr::null() };
    gunnlod::once("Windows data protection is not supported".into());
    fail(50, 0) // ERROR_NOT_SUPPORTED
}
unsafe extern "win64" fn CryptProtectData(
    data_in: *const Blob, _descr: *const u16, _entropy: *const Blob, _reserved: usize, _prompt: usize, _flags: u32,
    data_out: *mut Blob,
) -> Bool {
    no_data_protection(data_in, data_out)
}
unsafe extern "win64" fn CryptUnprotectData(
    data_in: *const Blob, descr_out: *mut *mut u16, _entropy: *const Blob, _reserved: usize, _prompt: usize, _flags: u32,
    data_out: *mut Blob,
) -> Bool {
    if !descr_out.is_null() {
        *descr_out = std::ptr::null_mut();
    }
    no_data_protection(data_in, data_out)
}
