//! Keys of bcrypt.dll: AES in the modes CBC, ECB and GCM. macOS encrypts the blocks.
//!
//! Keys in pairs are in `rsa`. Programs get an error when they ask for another such algorithm.
#![allow(non_snake_case)]
use crate::kernel32::str_w;
use crate::modules::{api, Handle};
use crate::rsa::{self, Pair};
use crate::sync::{self, Kind};
use std::ffi::{c_int, c_void};
use std::sync::{Arc, Mutex};

api! {
    BCryptSetProperty BCryptGenerateSymmetricKey BCryptImportKey BCryptExportKey BCryptDuplicateKey BCryptDestroyKey
    BCryptEncrypt BCryptDecrypt BCryptImportKeyPair BCryptGenerateKeyPair BCryptFinalizeKeyPair BCryptSignHash
    BCryptVerifySignature BCryptSecretAgreement BCryptDeriveKey BCryptDestroySecret
}

const STATUS_SUCCESS: u32 = 0;
const STATUS_UNSUCCESSFUL: u32 = 0xc000_0001;
const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_BUFFER_TOO_SMALL: u32 = 0xc000_0023;
const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;
const STATUS_INVALID_BUFFER_SIZE: u32 = 0xc000_0206;
const BLOCK: usize = 16;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Cbc,
    Ecb,
    Gcm,
}
impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Cbc => "ChainingModeCBC",
            Mode::Ecb => "ChainingModeECB",
            Mode::Gcm => "ChainingModeGCM",
        }
    }
}
/// An open algorithm. New keys take its mode.
struct Aes(Mutex<Mode>);
struct Key {
    secret: Vec<u8>,
    mode: Mutex<Mode>,
}

pub fn open() -> Handle {
    sync::create(None, Kind::Other(Arc::new(Aes(Mutex::new(Mode::Cbc)))))
}
/// Does nothing for the algorithms with constant handles.
pub fn close(algorithm: Handle) {
    if sync::other::<Aes>(algorithm).is_some() {
        sync::close(algorithm);
    }
}
/// A property of an algorithm or of a key. The inner result is None for one that is not known.
pub fn property(object: Handle, name: &str) -> Option<Option<Vec<u8>>> {
    let pair = sync::other::<Pair>(object);
    if object == rsa::ALGORITHM || pair.is_some() {
        return Some(rsa::property(pair.as_deref(), name));
    }
    let key = sync::other::<Key>(object);
    let mode = match &key {
        Some(key) => *key.mode.lock().unwrap(),
        None => *sync::other::<Aes>(object)?.0.lock().unwrap(),
    };
    let numbers = |list: &[u32]| list.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
    let text = |s: &str| s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    Some(match (name, key) {
        ("ObjectLength", _) => Some(numbers(&[512])), // ours is elsewhere, so any size will do
        ("BlockLength", _) => Some(numbers(&[BLOCK as u32])),
        ("BlockSizeList", _) => Some(numbers(&[BLOCK as u32])),
        ("KeyLengths", _) => Some(numbers(&[128, 256, 64])), // the smallest, the largest, and the step
        ("KeyLength" | "KeyStrength", Some(key)) => Some(numbers(&[key.secret.len() as u32 * 8])),
        ("AuthTagLength", _) => Some(numbers(&[12, 16, 1])),
        ("ChainingMode", _) => Some(text(mode.name())),
        ("AlgorithmName", _) => Some(text("AES")),
        _ => None,
    })
}
unsafe extern "win64" fn BCryptSetProperty(object: Handle, name: *const u16, value: *const u16, len: u32, _flags: u32) -> u32 {
    if let Some(pair) = sync::other::<Pair>(object) {
        if name.is_null() || value.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        return match &*str_w(name) {
            "KeyLength" if len == 4 => rsa::set_size(&pair, value.cast::<u32>().read_unaligned()),
            "KeyLength" => STATUS_INVALID_PARAMETER,
            _ => STATUS_NOT_SUPPORTED,
        };
    }
    let (algorithm, key) = (sync::other::<Aes>(object), sync::other::<Key>(object));
    if algorithm.is_none() && key.is_none() {
        return STATUS_INVALID_HANDLE;
    }
    if name.is_null() || value.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let name = str_w(name);
    if name != "ChainingMode" {
        gunnlod::once(format!("suttung: bcrypt does not know the property {name}"));
        return STATUS_NOT_SUPPORTED;
    }
    let wanted = str_w(value);
    let Some(mode) = [Mode::Cbc, Mode::Ecb, Mode::Gcm].into_iter().find(|m| m.name() == wanted) else {
        gunnlod::once(format!("suttung: bcrypt does not know {wanted}"));
        return STATUS_NOT_SUPPORTED;
    };
    if let Some(algorithm) = algorithm {
        *algorithm.0.lock().unwrap() = mode;
    }
    if let Some(key) = key {
        *key.mode.lock().unwrap() = mode;
    }
    STATUS_SUCCESS
}

fn new_key(secret: Vec<u8>, mode: Mode) -> Handle {
    sync::create(None, Kind::Other(Arc::new(Key { secret, mode: Mutex::new(mode) })))
}
unsafe extern "win64" fn BCryptGenerateSymmetricKey(
    algorithm: Handle, out: *mut Handle, _object: usize, _object_len: u32, secret: *const u8, len: u32, _flags: u32,
) -> u32 {
    let Some(algorithm) = sync::other::<Aes>(algorithm) else { return STATUS_INVALID_HANDLE };
    if out.is_null() || secret.is_null() || !matches!(len, 16 | 24 | 32) {
        return STATUS_INVALID_PARAMETER;
    }
    let secret = std::slice::from_raw_parts(secret, len as usize).to_vec();
    *out = new_key(secret, *algorithm.0.lock().unwrap());
    STATUS_SUCCESS
}
/// BCRYPT_KEY_DATA_BLOB_HEADER: "KDBM", the version, and the size of the key behind it.
const MAGIC: u32 = u32::from_le_bytes(*b"KDBM");
const HEADER: usize = 12;
unsafe extern "win64" fn BCryptImportKey(
    algorithm: Handle, _wrapped_by: Handle, kind: *const u16, out: *mut Handle, object: usize, object_len: u32,
    data: *const u8, len: u32, flags: u32,
) -> u32 {
    if sync::other::<Aes>(algorithm).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    if kind.is_null() || data.is_null() || (len as usize) < HEADER {
        return STATUS_INVALID_PARAMETER;
    }
    if str_w(kind) != "KeyDataBlob" {
        return STATUS_NOT_SUPPORTED;
    }
    let [magic, version, size] = data.cast::<[u32; 3]>().read_unaligned();
    if magic != MAGIC || version != 1 || size as usize > len as usize - HEADER {
        return STATUS_INVALID_PARAMETER;
    }
    BCryptGenerateSymmetricKey(algorithm, out, object, object_len, data.add(HEADER), size, flags)
}
unsafe extern "win64" fn BCryptExportKey(
    key: Handle, _wrap_with: Handle, kind: *const u16, out: *mut u8, room: u32, len: *mut u32, _flags: u32,
) -> u32 {
    if kind.is_null() || len.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if let Some(pair) = sync::other::<Pair>(key) {
        return match rsa::export(&pair, &str_w(kind)) {
            Ok(data) => give(&data, out, room, len),
            Err(error) => error,
        };
    }
    let Some(key) = sync::other::<Key>(key) else { return STATUS_INVALID_HANDLE };
    if str_w(kind) != "KeyDataBlob" {
        return STATUS_NOT_SUPPORTED;
    }
    let header = [MAGIC, 1, key.secret.len() as u32].map(u32::to_le_bytes).concat();
    give(&[header, key.secret.clone()].concat(), out, room, len)
}
unsafe extern "win64" fn BCryptDuplicateKey(key: Handle, out: *mut Handle, _object: usize, _object_len: u32, _flags: u32) -> u32 {
    let Some(key) = sync::other::<Key>(key) else { return STATUS_INVALID_HANDLE };
    *out = new_key(key.secret.clone(), *key.mode.lock().unwrap());
    STATUS_SUCCESS
}
unsafe extern "win64" fn BCryptDestroyKey(key: Handle) -> u32 {
    if sync::other::<Key>(key).is_none() && sync::other::<Pair>(key).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    sync::close(key);
    STATUS_SUCCESS
}

/// Gives a result to a program that may only ask for the size.
unsafe fn give(data: &[u8], out: *mut u8, room: u32, len: *mut u32) -> u32 {
    if !len.is_null() {
        *len = data.len() as u32;
    }
    if out.is_null() {
        return STATUS_SUCCESS;
    }
    if (room as usize) < data.len() {
        return STATUS_BUFFER_TOO_SMALL;
    }
    // The result may take the place of the input.
    std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    STATUS_SUCCESS
}
/// Whole blocks only. None if macOS refuses.
fn run(key: &Key, mode: Mode, is_encrypting: bool, start: &[u8; BLOCK], data: &[u8]) -> Option<Vec<u8>> {
    extern "C" {
        fn CCCrypt(
            operation: u32, algorithm: u32, options: u32, key: *const u8, key_len: usize, start: *const u8,
            data: *const u8, len: usize, out: *mut c_void, room: usize, done: *mut usize,
        ) -> c_int;
    }
    const AES: u32 = 0;
    const ECB: u32 = 2;
    let options = if mode == Mode::Ecb { ECB } else { 0 };
    let (mut out, mut done) = (vec![0; data.len()], 0);
    let status = unsafe {
        CCCrypt(
            !is_encrypting as u32, AES, options, key.secret.as_ptr(), key.secret.len(), start.as_ptr(),
            data.as_ptr(), data.len(), out.as_mut_ptr().cast(), out.len(), &mut done,
        )
    };
    (status == 0 && done == data.len()).then_some(out)
}

// --- GCM ---

/// BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO
#[repr(C)]
struct Sealed {
    size: u32,
    version: u32,
    nonce: *const u8,
    nonce_len: u32,
    open: *const u8,
    open_len: u32,
    tag: *mut u8,
    tag_len: u32,
    context: *mut u8,
    context_len: u32,
    open_so_far: u32,
    data_so_far: u64,
    flags: u32,
}
narrow::shape!(Sealed {
    size: u32, version: u32, nonce: *const u8, nonce_len: u32, open: *const u8, open_len: u32, tag: *mut u8, tag_len: u32,
    context: *mut u8, context_len: u32, open_so_far: u32, data_so_far: u64, flags: u32
});
/// The product in the field of GCM, where the first bit is the lowest one.
fn multiply(a: u128, b: u128) -> u128 {
    const REDUCE: u128 = 0xe1 << 120;
    let (mut product, mut b) = (0, b);
    for bit in (0..128).rev() {
        if a >> bit & 1 != 0 {
            product ^= b;
        }
        b = if b & 1 != 0 { b >> 1 ^ REDUCE } else { b >> 1 };
    }
    product
}
/// Every part is filled up with zeros to whole blocks.
fn digest(key: u128, parts: &[&[u8]]) -> u128 {
    parts.iter().flat_map(|part| part.chunks(BLOCK)).fold(0, |sum, chunk| {
        let mut block = [0; BLOCK];
        block[..chunk.len()].copy_from_slice(chunk);
        multiply(sum ^ u128::from_be_bytes(block), key)
    })
}
fn lengths(open: usize, data: usize) -> [u8; BLOCK] {
    ((open as u128 * 8) << 64 | data as u128 * 8).to_be_bytes()
}
/// Encrypts or decrypts, which is the same. Returns the data and the tag of the encrypted side.
fn seal(key: &Key, nonce: &[u8], open: &[u8], data: &[u8], is_encrypting: bool) -> Option<(Vec<u8>, [u8; BLOCK])> {
    let blocks = |plain: &[u8]| run(key, Mode::Ecb, true, &[0; BLOCK], plain);
    let hash_key = u128::from_be_bytes(blocks(&[0; BLOCK])?.try_into().ok()?);
    let first = if nonce.len() == 12 {
        let mut block = [0; BLOCK];
        block[..12].copy_from_slice(nonce);
        block[BLOCK - 1] = 1;
        u128::from_be_bytes(block)
    } else {
        digest(hash_key, &[nonce, &lengths(0, nonce.len())])
    };
    // Only the last 32 bits count.
    let counter = |i: usize| (first >> 32 << 32 | u128::from((first as u32).wrapping_add(i as u32))).to_be_bytes();
    let stream = blocks(&(0..=data.len().div_ceil(BLOCK)).flat_map(counter).collect::<Vec<u8>>())?;
    let (mask, stream) = stream.split_at(BLOCK);
    let result: Vec<u8> = data.iter().zip(stream).map(|(a, b)| a ^ b).collect();
    let encrypted = if is_encrypting { &result } else { data };
    let tag = digest(hash_key, &[open, encrypted, &lengths(open.len(), data.len())]);
    let tag = tag ^ u128::from_be_bytes(mask.try_into().ok()?);
    Some((result, tag.to_be_bytes()))
}
/// BCryptEncrypt and BCryptDecrypt in this mode. The data is as long as before.
unsafe fn run_sealed(
    key: &Key, data: &[u8], more: *const c_void, out: *mut u8, room: u32, len: *mut u32, is_encrypting: bool,
) -> u32 {
    const STATUS_AUTH_TAG_MISMATCH: u32 = 0xc000_a002;
    let bytes = |at: *const u8, len: u32| if at.is_null() { &[][..] } else { std::slice::from_raw_parts(at, len as usize) };
    if out.is_null() && !data.is_empty() {
        return give(data, out, room, len);
    }
    if more.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let more: Sealed = rsa::read(more);
    if more.flags != 0 {
        gunnlod::once("suttung: bcrypt cannot seal data in several parts".into());
        return STATUS_NOT_SUPPORTED;
    }
    if more.nonce.is_null() || more.nonce_len == 0 || more.tag.is_null() || !(12..=16).contains(&more.tag_len) {
        return STATUS_INVALID_PARAMETER;
    }
    let sealed = seal(key, bytes(more.nonce, more.nonce_len), bytes(more.open, more.open_len), data, is_encrypting);
    let Some((result, tag)) = sealed else { return STATUS_UNSUCCESSFUL };
    let tag = &tag[..more.tag_len as usize];
    // Changed data never gets out.
    if !is_encrypting && bytes(more.tag, more.tag_len).iter().zip(tag).fold(0, |all, (a, b)| all | (a ^ b)) != 0 {
        return STATUS_AUTH_TAG_MISMATCH;
    }
    let status = give(&result, out, room, len);
    if is_encrypting && status == STATUS_SUCCESS {
        std::ptr::copy_nonoverlapping(tag.as_ptr(), more.tag, tag.len());
    }
    status
}

// --- Calls for data ---

const PADDING: u32 = 1;
/// The start value is replaced with the last encrypted block, so that the next call goes on from there.
unsafe fn start_value(mode: Mode, at: *const u8, len: u32) -> Result<[u8; BLOCK], u32> {
    if mode == Mode::Ecb || at.is_null() {
        return Ok([0; BLOCK]);
    }
    if len as usize != BLOCK { Err(STATUS_INVALID_PARAMETER) } else { Ok(at.cast::<[u8; BLOCK]>().read()) }
}
unsafe fn go_on(mode: Mode, at: *mut u8, encrypted: &[u8]) {
    if mode == Mode::Cbc && !at.is_null() && encrypted.len() >= BLOCK {
        std::ptr::copy_nonoverlapping(encrypted[encrypted.len() - BLOCK..].as_ptr(), at, BLOCK);
    }
}
/// What `more` points to depends on the key and the padding.
unsafe extern "win64" fn BCryptEncrypt(
    key: Handle, data: *const u8, data_len: u32, more: *const c_void, start: *mut u8, start_len: u32, out: *mut u8, room: u32,
    len: *mut u32, flags: u32,
) -> u32 {
    if let Some(pair) = sync::other::<Pair>(key) {
        let data = if data.is_null() { &[][..] } else { std::slice::from_raw_parts(data, data_len as usize) };
        return rsa::encrypt(&pair, data, more, out, room, len, flags);
    }
    let Some(key) = sync::other::<Key>(key) else { return STATUS_INVALID_HANDLE };
    let mode = *key.mode.lock().unwrap();
    let mut data = if data.is_null() { Vec::new() } else { std::slice::from_raw_parts(data, data_len as usize).to_vec() };
    if mode == Mode::Gcm {
        return run_sealed(&key, &data, more, out, room, len, true);
    }
    if flags & PADDING != 0 {
        // Each added byte is the number of them, and there is always at least one.
        let missing = BLOCK - data.len() % BLOCK;
        data.resize(data.len() + missing, missing as u8);
    }
    if data.len() % BLOCK != 0 {
        return STATUS_INVALID_BUFFER_SIZE;
    }
    if out.is_null() || (room as usize) < data.len() {
        return give(&data, out, room, len);
    }
    let first = match start_value(mode, start, start_len) {
        Ok(first) => first,
        Err(error) => return error,
    };
    let Some(result) = run(&key, mode, true, &first, &data) else { return STATUS_UNSUCCESSFUL };
    go_on(mode, start, &result);
    give(&result, out, room, len)
}
unsafe extern "win64" fn BCryptDecrypt(
    key: Handle, data: *const u8, data_len: u32, more: *const c_void, start: *mut u8, start_len: u32, out: *mut u8, room: u32,
    len: *mut u32, flags: u32,
) -> u32 {
    if let Some(pair) = sync::other::<Pair>(key) {
        let data = if data.is_null() { &[][..] } else { std::slice::from_raw_parts(data, data_len as usize) };
        return rsa::decrypt(&pair, data, more, out, room, len, flags);
    }
    let Some(key) = sync::other::<Key>(key) else { return STATUS_INVALID_HANDLE };
    let mode = *key.mode.lock().unwrap();
    let data = if data.is_null() { Vec::new() } else { std::slice::from_raw_parts(data, data_len as usize).to_vec() };
    if mode == Mode::Gcm {
        return run_sealed(&key, &data, more, out, room, len, false);
    }
    if data.len() % BLOCK != 0 {
        return STATUS_INVALID_BUFFER_SIZE;
    }
    if out.is_null() {
        return give(&data, out, room, len);
    }
    let first = match start_value(mode, start, start_len) {
        Ok(first) => first,
        Err(error) => return error,
    };
    let Some(mut result) = run(&key, mode, false, &first, &data) else { return STATUS_UNSUCCESSFUL };
    if flags & PADDING != 0 {
        let added = result.last().map_or(0, |n| *n as usize);
        if !(1..=BLOCK).contains(&added) || result[result.len() - added..].iter().any(|b| *b as usize != added) {
            return STATUS_UNSUCCESSFUL;
        }
        result.truncate(result.len() - added);
    }
    let status = give(&result, out, room, len);
    if status == STATUS_SUCCESS {
        go_on(mode, start, &data);
    }
    status
}

// --- Keys in pairs ---

unsafe fn give_handle(made: Result<Handle, u32>, out: *mut Handle) -> u32 {
    match made {
        Ok(handle) => {
            *out = handle;
            STATUS_SUCCESS
        }
        Err(error) => error,
    }
}
unsafe extern "win64" fn BCryptImportKeyPair(
    algorithm: Handle, _wrapped_by: Handle, kind: *const u16, out: *mut Handle, data: *const u8, len: u32, _flags: u32,
) -> u32 {
    if algorithm != rsa::ALGORITHM {
        return STATUS_INVALID_HANDLE;
    }
    if kind.is_null() || out.is_null() || data.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    give_handle(rsa::import(&str_w(kind), std::slice::from_raw_parts(data, len as usize)), out)
}
unsafe extern "win64" fn BCryptGenerateKeyPair(algorithm: Handle, out: *mut Handle, bits: u32, _flags: u32) -> u32 {
    if algorithm != rsa::ALGORITHM {
        return STATUS_INVALID_HANDLE;
    }
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    give_handle(rsa::generate(bits), out)
}
unsafe extern "win64" fn BCryptFinalizeKeyPair(key: Handle, _flags: u32) -> u32 {
    sync::other::<Pair>(key).map_or(STATUS_INVALID_HANDLE, |pair| rsa::finalize(&pair))
}
unsafe extern "win64" fn BCryptSignHash(
    key: Handle, about: *const c_void, hash: *const u8, hash_len: u32, out: *mut u8, room: u32, len: *mut u32, flags: u32,
) -> u32 {
    let Some(pair) = sync::other::<Pair>(key) else { return STATUS_INVALID_HANDLE };
    rsa::sign(&pair, about, hash, hash_len, out, room, len, flags)
}
unsafe extern "win64" fn BCryptVerifySignature(
    key: Handle, about: *const c_void, hash: *const u8, hash_len: u32, signature: *const u8, signature_len: u32, flags: u32,
) -> u32 {
    let Some(pair) = sync::other::<Pair>(key) else { return STATUS_INVALID_HANDLE };
    rsa::verify(&pair, about, hash, hash_len, signature, signature_len, flags)
}

/// Nobody can have a handle for these, since the algorithms cannot be opened.
macro_rules! no_pairs {
    ($($name:ident($($p:ident)*))*) => {
        $(unsafe extern "win64" fn $name($($p: usize),*) -> u32 {
            gunnlod::once(format!("suttung: {} is not supported", stringify!($name)));
            STATUS_INVALID_HANDLE
        })*
    };
}
// parameters: 7 BCryptDeriveKey
// parameters: 4 BCryptSecretAgreement
// parameters: 1 BCryptDestroySecret
no_pairs! { BCryptDeriveKey(_a _b _c _d _e _f _g) BCryptSecretAgreement(_a _b _c _d) BCryptDestroySecret(_a) }
