//! wintrust: checks the signature inside a program or DLL.
//!
//! The answer must be true, since the caller relies on it. A file is good only if
//! 1. its contents have the hash that the signature names,
//! 2. the key of the signer's certificate has made the signature,
//! 3. that certificate may sign code, and leads to a root that macOS trusts.
//!
//! A certificate is valid for a few years only. A second signature, by a clock service, proves when the
//! first one was made, and the certificate has to be valid at that time. Everything is ASN.1: nested items
//! with a tag and a length. Lists of revoked certificates are not asked for, because that needs a network.
#![allow(non_snake_case, non_upper_case_globals)]
use crate::kernel32::{fail, str_w, unix_path};
use crate::modules::api;
use std::ffi::{c_void, OsStr};
use std::os::unix::ffi::OsStrExt;

api! { WinVerifyTrust WinVerifyTrustEx }

const TRUST_E_PROVIDER_UNKNOWN: u32 = 0x800b_0001;
const TRUST_E_SUBJECT_FORM_UNKNOWN: u32 = 0x800b_0003;
const TRUST_E_NOSIGNATURE: u32 = 0x800b_0100;
const CERT_E_CHAINING: u32 = 0x800b_010a;
const CERT_E_WRONG_USAGE: u32 = 0x800b_0110;
const TRUST_E_CERT_SIGNATURE: u32 = 0x8009_6004;
const TRUST_E_TIME_STAMP: u32 = 0x8009_6005;
const TRUST_E_BAD_DIGEST: u32 = 0x8009_6010;
const CRYPT_E_FILE_ERROR: u32 = 0x8009_2003;
const CRYPT_E_BAD_ENCODE: u32 = 0x8009_2002;
type Answer<T> = Result<T, u32>;

#[repr(C)]
struct TrustData {
    size: u32,
    policy: usize,
    sip: usize,
    ui: u32,
    revocation: u32,
    kind: u32,
    file: *const FileInfo,
    action: u32,
    state: usize,
    url: usize,
    flags: u32,
    ui_context: u32,
    settings: *mut Settings,
}
narrow::unknown!(TrustData);
#[repr(C)]
struct FileInfo {
    size: u32,
    path: *const u16,
    file: usize,
    subject: usize,
}
/// Which signature of the file is meant, if it has more than one.
#[repr(C)]
struct Settings {
    size: u32,
    index: u32,
    flags: u32,
    others: u32,
    verified: u32,
    policy: usize,
}

unsafe extern "win64" fn WinVerifyTrust(_hwnd: usize, action: *const [u8; 16], data: *mut TrustData) -> u32 {
    /// 00AAC56B-CD44-11D0-8CC2-00C04FC295EE
    const GENERIC_VERIFY_V2: [u8; 16] = [
        0x6b, 0xc5, 0xaa, 0x00, 0x44, 0xcd, 0xd0, 0x11, 0x8c, 0xc2, 0x00, 0xc0, 0x4f, 0xc2, 0x95, 0xee,
    ];
    const CHOICE_FILE: u32 = 1;
    const STATE_CLOSE: u32 = 2;
    if action.is_null() || action.read_unaligned() != GENERIC_VERIFY_V2 || data.is_null() {
        return fail(TRUST_E_PROVIDER_UNKNOWN, TRUST_E_PROVIDER_UNKNOWN);
    }
    let data = &*data;
    if data.action == STATE_CLOSE {
        return 0;
    }
    if data.kind != CHOICE_FILE || data.file.is_null() || (*data.file).path.is_null() {
        return fail(TRUST_E_SUBJECT_FORM_UNKNOWN, TRUST_E_SUBJECT_FORM_UNKNOWN);
    }
    let has_settings = data.size as usize >= size_of::<TrustData>() && !data.settings.is_null();
    let settings = has_settings.then(|| &mut *data.settings);
    let path = unix_path(&str_w((*data.file).path));
    let result = match path.and_then(|p| std::fs::read(OsStr::from_bytes(p.to_bytes())).ok()) {
        Some(file) => check(&file, settings),
        None => Err(CRYPT_E_FILE_ERROR),
    };
    result.map_or_else(|e| fail(e, e), |()| 0)
}
unsafe extern "win64" fn WinVerifyTrustEx(hwnd: usize, action: *const [u8; 16], data: *mut TrustData) -> u32 {
    WinVerifyTrust(hwnd, action, data)
}

fn check(file: &[u8], settings: Option<&mut Settings>) -> Answer<()> {
    const VERIFY_SPECIFIC: u32 = 1;
    const COUNT_OTHERS: u32 = 2;
    let image = Image::new(file).ok_or(TRUST_E_NOSIGNATURE)?;
    let first = Signed::new(image.signature).ok_or(CRYPT_E_BAD_ENCODE)?;
    let others = first.attribute(NESTED_SIGNATURE).unwrap_or_default();
    let mut chosen = 0;
    if let Some(settings) = settings {
        if settings.flags & COUNT_OTHERS != 0 {
            settings.others = others.len() as u32;
        }
        if settings.flags & VERIFY_SPECIFIC != 0 {
            chosen = settings.index as usize;
        }
        settings.verified = chosen as u32;
    }
    if chosen == 0 {
        return image.check(&first);
    }
    let other = others.get(chosen - 1).ok_or(TRUST_E_NOSIGNATURE)?;
    image.check(&Signed::new(other.all).ok_or(CRYPT_E_BAD_ENCODE)?)
}

// --- The file ---

pub struct Image<'a> {
    /// All that the hash covers: not the checksum, nor the signature and where it is.
    parts: [&'a [u8]; 4],
    pub signature: &'a [u8],
}
impl<'a> Image<'a> {
    pub fn new(file: &'a [u8]) -> Option<Image<'a>> {
        const PE32_PLUS: u16 = 0x20b;
        const SIGNED_DATA: u16 = 2;
        let u16_at = |at: usize| Some(u16::from_le_bytes(file.get(at..at + 2)?.try_into().ok()?));
        let u32_at = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?) as usize);
        let header = u32_at(60)?;
        if file.get(..2)? != b"MZ" || file.get(header..header + 4)? != b"PE\0\0" {
            return None;
        }
        let optional = header + 24;
        let checksum = optional + 64;
        let directories = optional + if u16_at(optional)? == PE32_PLUS { 112 } else { 96 };
        let entry = directories + 4 * 8;
        // The entries end with this number, which stands before them.
        if u32_at(directories - 4)? < 5 {
            return None;
        }
        let (start, len) = (u32_at(entry)?, u32_at(entry + 4)?);
        let table = file.get(start..start.checked_add(len)?)?;
        if start < entry + 8 || len < 8 || u16_at(start + 6)? != SIGNED_DATA {
            return None;
        }
        let parts = [&file[..checksum], &file[checksum + 4..entry], &file[entry + 8..start], &file[start + len..]];
        Some(Image { parts, signature: table.get(8..u32_at(start)?)? })
    }
    fn check(&self, signed: &Signed) -> Answer<()> {
        if signed.kind != INDIRECT_DATA {
            return Err(TRUST_E_SUBJECT_FORM_UNKNOWN);
        }
        // What was signed is a type, and then the hash of the file.
        let named = (|| digest_info(items(signed.content)?.get(1)?.body))();
        let (hash, expected) = named.ok_or(CRYPT_E_BAD_ENCODE)?;
        if hash.of(&self.parts) != expected {
            return Err(TRUST_E_BAD_DIGEST);
        }
        signed.check()?;
        let time = signed.time()?;
        signed.check_chain(CODE_SIGNING, time)
    }
}

// --- ASN.1 ---

/// Object identifiers, as they are written in the file.
const INDIRECT_DATA: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 4];
const NESTED_SIGNATURE: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 4, 1];
const TIME_STAMP: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 3, 3, 1];
const TIME_STAMP_INFO: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 0x10, 1, 4];
const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];
const MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 4];
const EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
const CODE_SIGNING: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 3];
const TIME_STAMPING: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 8];
const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1];
const RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 10];
const ELLIPTIC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d];

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const OCTETS: u8 = 4;
const OBJECT: u8 = 6;
const GENERALIZED_TIME: u8 = 0x18;
/// Tags whose meaning depends on the place.
const PLACE_0: u8 = 0xa0;
const PLACE_1: u8 = 0xa1;
const PLACE_3: u8 = 0xa3;

#[derive(Clone, Copy)]
pub struct Item<'a> {
    pub tag: u8,
    pub body: &'a [u8],
    /// With the tag and the length.
    pub all: &'a [u8],
}
pub fn item(from: &[u8]) -> Option<Item<'_>> {
    let (&tag, &first) = (from.first()?, from.get(1)?);
    let (start, len) = if first < 0x80 {
        (2, first as usize)
    } else {
        let count = (first & 0x7f) as usize;
        if !(1..=4).contains(&count) {
            return None;
        }
        (2 + count, from.get(2..2 + count)?.iter().fold(0, |n, b| n << 8 | *b as usize))
    };
    let all = from.get(..start.checked_add(len)?)?;
    Some(Item { tag, body: &all[start..], all })
}
pub fn items(mut from: &[u8]) -> Option<Vec<Item<'_>>> {
    let mut found = Vec::new();
    while !from.is_empty() {
        let next = item(from)?;
        from = &from[next.all.len()..];
        found.push(next);
    }
    Some(found)
}
/// The name in front of a list, like that of an algorithm with its parameters.
fn name(list: &[u8]) -> Option<&[u8]> {
    item(list).filter(|i| i.tag == OBJECT).map(|i| i.body)
}
/// An algorithm and the hash that it gave.
fn digest_info(from: &[u8]) -> Option<(Hash, &[u8])> {
    let list = items(from)?;
    Some((Hash::new(name(list.first()?.body)?)?, list.get(1).filter(|i| i.tag == OCTETS)?.body))
}

// --- Signatures ---

pub struct Signed<'a> {
    /// What kind of thing is signed, and the thing.
    kind: &'a [u8],
    content: &'a [u8],
    pub certificates: Vec<&'a [u8]>,
    /// Which of them belongs to the signer, and its names in there.
    mine: usize,
    pub issuer: &'a [u8],
    pub serial: &'a [u8],
    /// Two algorithms, each with a name and parameters.
    pub hash_list: &'a [u8],
    pub algorithm_list: &'a [u8],
    /// More that is signed. It contains the hash of the content, then.
    pub signed_too: Option<Item<'a>>,
    pub signature: &'a [u8],
    pub attributes: Vec<Item<'a>>,
}
impl<'a> Signed<'a> {
    pub fn new(from: &'a [u8]) -> Option<Signed<'a>> {
        let outer = items(item(from)?.body)?;
        if outer.first()?.body != SIGNED_DATA {
            return None;
        }
        let data = items(item(outer.get(1)?.body)?.body)?;
        let content = items(data.get(2)?.body)?;
        let mut certificates: Vec<&[u8]> = Vec::new();
        if let Some(list) = data.iter().find(|i| i.tag == PLACE_0) {
            certificates = items(list.body)?.iter().filter(|i| i.tag == SEQUENCE).map(|i| i.all).collect();
        }
        let signer = items(item(data.last().filter(|i| i.tag == SET)?.body)?.body)?;
        let who = items(signer.get(1).filter(|i| i.tag == SEQUENCE)?.body)?;
        let (issuer, serial) = (who.first()?.all, who.get(1)?.body);
        let mine = certificates.iter().position(|c| issuer_and_serial(c) == Some((issuer, serial)))?;

        let mut rest = signer[2..].iter().copied().peekable();
        let hash_list = rest.next()?.body;
        let signed_too = rest.next_if(|i| i.tag == PLACE_0);
        let algorithm_list = rest.next()?.body;
        let signature = rest.next().filter(|i| i.tag == OCTETS)?.body;
        let attributes = match rest.next().filter(|i| i.tag == PLACE_1) {
            Some(list) => items(list.body)?,
            None => Vec::new(),
        };
        Some(Signed {
            kind: content.first()?.body,
            content: item(content.get(1)?.body)?.body,
            certificates, mine, issuer, serial, hash_list, algorithm_list, signed_too, signature, attributes,
        })
    }
    /// The values of something added after the signature was made.
    fn attribute(&self, kind: &[u8]) -> Option<Vec<Item<'a>>> {
        find_attribute(&self.attributes, kind)
    }

    /// Whether the key of the certificate has signed the content.
    fn check(&self) -> Answer<()> {
        let hash = name(self.hash_list).and_then(Hash::new).ok_or(TRUST_E_CERT_SIGNATURE)?;
        let mut message = self.content.to_vec();
        if let Some(more) = self.signed_too {
            let named = items(more.body).and_then(|list| find_attribute(&list, MESSAGE_DIGEST));
            let named = named.as_ref().and_then(|values| values.first()).ok_or(CRYPT_E_BAD_ENCODE)?;
            if named.body != hash.of(&[self.content]) {
                return Err(TRUST_E_BAD_DIGEST);
            }
            // Signed as what it is, not with the tag for its place here.
            message = more.all.to_vec();
            message[0] = SET;
        }
        let algorithm = name(self.algorithm_list).and_then(|name| hash.algorithm(name)).ok_or(TRUST_E_CERT_SIGNATURE)?;
        let is_good = unsafe {
            let certificate = certificate(self.certificates[self.mine]).ok_or(CRYPT_E_BAD_ENCODE)?;
            let key = Owned::new(SecCertificateCopyKey(certificate.0)).ok_or(TRUST_E_CERT_SIGNATURE)?;
            let (message, signature) = (bytes(&message), bytes(self.signature));
            SecKeyVerifySignature(key.0, algorithm, message.0, signature.0, std::ptr::null_mut()) != 0
        };
        if is_good { Ok(()) } else { Err(TRUST_E_CERT_SIGNATURE) }
    }

    /// When a clock service has seen the signature, in seconds since 2001. None if it was not asked.
    fn time(&self) -> Answer<Option<f64>> {
        let Some(tokens) = self.attribute(TIME_STAMP) else { return Ok(None) };
        let token = tokens.first().and_then(|t| Signed::new(t.all)).ok_or(TRUST_E_TIME_STAMP)?;
        let parsed = (|| {
            let info = items(item(token.content)?.body)?;
            let seen = digest_info(info.get(2)?.body)?;
            Some((seen, seconds(info.get(4).filter(|i| i.tag == GENERALIZED_TIME)?.body)?))
        })();
        let ((hash, seen), time) = parsed.ok_or(TRUST_E_TIME_STAMP)?;
        if token.kind != TIME_STAMP_INFO || hash.of(&[self.signature]) != seen {
            return Err(TRUST_E_TIME_STAMP);
        }
        token.check().and_then(|()| token.check_chain(TIME_STAMPING, Some(time))).map_err(|_| TRUST_E_TIME_STAMP)?;
        Ok(Some(time))
    }

    /// Whether the certificate is meant for this, and trusted at that time, or now.
    fn check_chain(&self, usage: &[u8], time: Option<f64>) -> Answer<()> {
        if !allows(self.certificates[self.mine], usage).unwrap_or(false) {
            return Err(CERT_E_WRONG_USAGE);
        }
        let _qos = crate::thread::fibers::host_qos();
        unsafe {
            // The one to check comes first.
            let ordered = [self.certificates[self.mine]].into_iter().chain(self.certificates.iter().copied());
            let chain: Vec<Owned> = ordered.filter_map(|c| certificate(c)).collect();
            let list: Vec<Ref> = chain.iter().map(|c| c.0).collect();
            let count = list.len() as isize;
            let list = CFArrayCreate(std::ptr::null(), list.as_ptr(), count, &raw const kCFTypeArrayCallBacks);
            let list = Owned::new(list).ok_or(CERT_E_CHAINING)?;
            let policy = Owned::new(SecPolicyCreateBasicX509()).ok_or(CERT_E_CHAINING)?;
            let mut trust = std::ptr::null();
            if SecTrustCreateWithCertificates(list.0, policy.0, &mut trust) != 0 {
                return Err(CERT_E_CHAINING);
            }
            let trust = Owned::new(trust).ok_or(CERT_E_CHAINING)?;
            if SecTrustSetNetworkFetchAllowed(trust.0, 0) != 0 {
                return Err(CERT_E_CHAINING);
            }
            if let Some(time) = time {
                let date = Owned::new(CFDateCreate(std::ptr::null(), time)).ok_or(CERT_E_CHAINING)?;
                if SecTrustSetVerifyDate(trust.0, date.0) != 0 {
                    return Err(CERT_E_CHAINING);
                }
            }
            if SecTrustEvaluateWithError(trust.0, std::ptr::null_mut()) { Ok(()) } else { Err(CERT_E_CHAINING) }
        }
    }
}
fn find_attribute<'a>(list: &[Item<'a>], kind: &[u8]) -> Option<Vec<Item<'a>>> {
    let found = list.iter().find(|i| name(i.body) == Some(kind))?;
    items(items(found.body)?.get(1).filter(|i| i.tag == SET)?.body)
}

/// The fields of a certificate, without the version, which may be absent.
pub fn fields(certificate: &[u8]) -> Option<Vec<Item<'_>>> {
    let mut list = items(item(item(certificate)?.body)?.body)?;
    if list.first()?.tag == PLACE_0 {
        list.remove(0);
    }
    Some(list)
}
/// Whether the owner of a certificate has signed this. The algorithm must name its hash, which RSA-PSS does elsewhere.
pub fn signed_by(signer: &[u8], algorithm: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let hash = match algorithm {
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 11] | [0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2] => Hash::Sha256,
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 12] | [0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 3] => Hash::Sha384,
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 13] | [0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 4] => Hash::Sha512,
        _ => return false,
    };
    let _qos = crate::thread::fibers::host_qos();
    (|| unsafe {
        let certificate = certificate(signer)?;
        let key = Owned::new(SecCertificateCopyKey(certificate.0))?;
        let (message, signature) = (bytes(message), bytes(signature));
        let kind = hash.algorithm(algorithm)?;
        Some(SecKeyVerifySignature(key.0, kind, message.0, signature.0, std::ptr::null_mut()) != 0)
    })().unwrap_or(false)
}
fn issuer_and_serial(certificate: &[u8]) -> Option<(&[u8], &[u8])> {
    let fields = fields(certificate)?;
    Some((fields.get(2)?.all, fields.first()?.body))
}
fn allows(certificate: &[u8], usage: &[u8]) -> Option<bool> {
    let fields = fields(certificate)?;
    let extensions = items(item(fields.iter().find(|i| i.tag == PLACE_3)?.body)?.body)?;
    let found = extensions.iter().find(|e| name(e.body) == Some(EXTENDED_KEY_USAGE))?;
    let value = items(found.body)?.last().filter(|i| i.tag == OCTETS)?.body;
    Some(items(item(value)?.body)?.iter().any(|i| i.body == usage))
}
/// Seconds from 2001 to a time like 20250618184123Z.
pub fn seconds(text: &[u8]) -> Option<f64> {
    if text.len() < 15 || !text[..14].iter().all(u8::is_ascii_digit) || text.last() != Some(&b'Z') {
        return None;
    }
    let part = |from: usize, len: usize| text[from..from + len].iter().fold(0i64, |n, d| n * 10 + i64::from(d - b'0'));
    let (year, month, day) = (part(0, 4), part(4, 2), part(6, 2));
    // Years that begin in March have the odd day at their end.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = |y: i64, m: i64, d: i64| y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + d;
    let since = days(y, m, day) - days(2000, 10, 1);
    Some((since * 86400 + part(8, 2) * 3600 + part(10, 2) * 60 + part(12, 2)) as f64)
}

#[derive(Clone, Copy)]
enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}
impl Hash {
    fn new(name: &[u8]) -> Option<Hash> {
        Some(match name {
            [0x2b, 0x0e, 3, 2, 0x1a] => Hash::Sha1,
            [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1] => Hash::Sha256,
            [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 2] => Hash::Sha384,
            [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3] => Hash::Sha512,
            _ => return None,
        })
    }
    fn of(self, parts: &[&[u8]]) -> Vec<u8> {
        // Larger than the state of each of them.
        let mut state = [0u64; 64];
        let state = state.as_mut_ptr().cast();
        let mut out = vec![0; 64];
        let out_at = out.as_mut_ptr();
        let (start, add, end, len): (Start, Add, End, usize) = match self {
            Hash::Sha1 => (CC_SHA1_Init, CC_SHA1_Update, CC_SHA1_Final, 20),
            Hash::Sha256 => (CC_SHA256_Init, CC_SHA256_Update, CC_SHA256_Final, 32),
            Hash::Sha384 => (CC_SHA384_Init, CC_SHA384_Update, CC_SHA384_Final, 48),
            Hash::Sha512 => (CC_SHA512_Init, CC_SHA512_Update, CC_SHA512_Final, 64),
        };
        unsafe {
            start(state);
            // The length is a 32-bit number.
            for chunk in parts.iter().flat_map(|p| p.chunks(1 << 30)) {
                add(state, chunk.as_ptr(), chunk.len() as u32);
            }
            end(out_at, state);
        }
        out.truncate(len);
        out
    }
    /// What macOS calls a signature with this hash.
    fn algorithm(self, name: &[u8]) -> Option<Ref> {
        if name == RSA_PSS {
            return None;
        }
        unsafe {
            Some(match (name.starts_with(RSA), name.starts_with(ELLIPTIC), self) {
                (true, _, Hash::Sha1) => kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA1,
                (true, _, Hash::Sha256) => kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA256,
                (true, _, Hash::Sha384) => kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA384,
                (true, _, Hash::Sha512) => kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA512,
                (_, true, Hash::Sha256) => kSecKeyAlgorithmECDSASignatureMessageX962SHA256,
                (_, true, Hash::Sha384) => kSecKeyAlgorithmECDSASignatureMessageX962SHA384,
                (_, true, Hash::Sha512) => kSecKeyAlgorithmECDSASignatureMessageX962SHA512,
                _ => return None,
            })
        }
    }
}

// --- macOS ---

type Ref = *const c_void;
type Start = unsafe extern "C" fn(*mut c_void) -> i32;
type Add = unsafe extern "C" fn(*mut c_void, *const u8, u32) -> i32;
type End = unsafe extern "C" fn(*mut u8, *mut c_void) -> i32;

/// An object that is released at the end.
struct Owned(Ref);
impl Owned {
    fn new(object: Ref) -> Option<Owned> {
        (!object.is_null()).then(|| Owned(object))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}
unsafe fn bytes(from: &[u8]) -> Owned {
    Owned(CFDataCreate(std::ptr::null(), from.as_ptr(), from.len() as isize))
}
unsafe fn certificate(from: &[u8]) -> Option<Owned> {
    Owned::new(SecCertificateCreateWithData(std::ptr::null(), bytes(from).0))
}

/// The certificates that macOS trusts from the start.
pub fn authorities() -> Vec<Vec<u8>> {
    let _qos = crate::thread::fibers::host_qos();
    let mut all = Vec::new();
    unsafe {
        let mut list = std::ptr::null();
        if SecTrustCopyAnchorCertificates(&mut list) != 0 {
            return all;
        }
        let list = Owned(list);
        for i in 0..CFArrayGetCount(list.0) {
            if let Some(data) = Owned::new(SecCertificateCopyData(CFArrayGetValueAtIndex(list.0, i))) {
                let len = CFDataGetLength(data.0) as usize;
                all.push(std::slice::from_raw_parts(CFDataGetBytePtr(data.0), len).to_vec());
            }
        }
    }
    all
}

extern "C" {
    fn CC_SHA1_Init(state: *mut c_void) -> i32;
    fn CC_SHA1_Update(state: *mut c_void, data: *const u8, len: u32) -> i32;
    fn CC_SHA1_Final(out: *mut u8, state: *mut c_void) -> i32;
    fn CC_SHA256_Init(state: *mut c_void) -> i32;
    fn CC_SHA256_Update(state: *mut c_void, data: *const u8, len: u32) -> i32;
    fn CC_SHA256_Final(out: *mut u8, state: *mut c_void) -> i32;
    fn CC_SHA384_Init(state: *mut c_void) -> i32;
    fn CC_SHA384_Update(state: *mut c_void, data: *const u8, len: u32) -> i32;
    fn CC_SHA384_Final(out: *mut u8, state: *mut c_void) -> i32;
    fn CC_SHA512_Init(state: *mut c_void) -> i32;
    fn CC_SHA512_Update(state: *mut c_void, data: *const u8, len: u32) -> i32;
    fn CC_SHA512_Final(out: *mut u8, state: *mut c_void) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    fn CFRelease(object: Ref);
    fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFArrayCreate(allocator: Ref, values: *const Ref, count: isize, calls: *const c_void) -> Ref;
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, i: isize) -> Ref;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDateCreate(allocator: Ref, seconds: f64) -> Ref;
}
#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA1: Ref;
    static kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA256: Ref;
    static kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA384: Ref;
    static kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA512: Ref;
    static kSecKeyAlgorithmECDSASignatureMessageX962SHA256: Ref;
    static kSecKeyAlgorithmECDSASignatureMessageX962SHA384: Ref;
    static kSecKeyAlgorithmECDSASignatureMessageX962SHA512: Ref;
    fn SecCertificateCreateWithData(allocator: Ref, data: Ref) -> Ref;
    fn SecCertificateCopyData(certificate: Ref) -> Ref;
    fn SecTrustCopyAnchorCertificates(out: *mut Ref) -> i32;
    fn SecCertificateCopyKey(certificate: Ref) -> Ref;
    fn SecKeyVerifySignature(key: Ref, algorithm: Ref, data: Ref, signature: Ref, error: *mut Ref) -> u8;
    fn SecPolicyCreateBasicX509() -> Ref;
    fn SecTrustCreateWithCertificates(certificates: Ref, policies: Ref, trust: *mut Ref) -> i32;
    fn SecTrustSetNetworkFetchAllowed(trust: Ref, allowed: u8) -> i32;
    fn SecTrustSetVerifyDate(trust: Ref, date: Ref) -> i32;
    fn SecTrustEvaluateWithError(trust: Ref, error: *mut Ref) -> bool;
}
