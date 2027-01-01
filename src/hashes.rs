//! Hashes: the functions of bcrypt.dll, and the older ones of advapi32.dll. macOS does the work.
//!
//! AES is in `ciphers`, and RSA in `rsa`. Programs get an error for all other algorithms, when they ask for one.
#![allow(non_snake_case)]
use crate::{ciphers, rsa};
use crate::kernel32::{fail, str_w, Bool, ERROR_INVALID_HANDLE};
use crate::modules::{api, Handle};
use crate::sync::{self, Kind};
use std::ffi::{c_int, c_void};
use std::sync::{Arc, Mutex};

api! {
    BCryptGenRandom BCryptOpenAlgorithmProvider BCryptCloseAlgorithmProvider BCryptGetProperty BCryptCreateHash
    BCryptDuplicateHash BCryptHashData BCryptFinishHash BCryptDestroyHash BCryptHash
}
api! {
    lookup_old: CryptCreateHash CryptHashData CryptGetHashParam CryptDestroyHash
}

const STATUS_SUCCESS: u32 = 0;
const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_BUFFER_TOO_SMALL: u32 = 0xc000_0023;
const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;
const STATUS_NOT_FOUND: u32 = 0xc000_0225;

#[derive(Clone, Copy, PartialEq)]
struct Algorithm {
    name: &'static str,
    /// The number of a Hmac in CommonCrypto.
    number: c_int,
    size: usize,
    block: usize,
    /// ALG_ID, for the old functions.
    old: u32,
}
const fn algorithm(name: &'static str, number: c_int, size: usize, block: usize, old: u32) -> Algorithm {
    Algorithm { name, number, size, block, old }
}
/// In the order of the handles that need not be opened: 0x21, 0x31 and so on.
const ALGORITHMS: [Algorithm; 5] = [
    algorithm("MD5", 1, 16, 64, 0x8003),
    algorithm("SHA1", 0, 20, 64, 0x8004),
    algorithm("SHA256", 2, 32, 64, 0x800c),
    algorithm("SHA384", 3, 48, 128, 0x800d),
    algorithm("SHA512", 4, 64, 128, 0x800e),
];
const RANDOM: usize = 0x81;
const FIRST_PLAIN: usize = 0x21;
const FIRST_KEYED: usize = 0x91;

/// What an algorithm handle stands for, and whether it uses a key.
fn by_handle(handle: usize) -> Option<(Algorithm, bool)> {
    let place = |first: usize| {
        let from_first = handle.checked_sub(first)?;
        (from_first % 0x10 == 0).then(|| ALGORITHMS.get(from_first / 0x10)).flatten()
    };
    let plain = place(FIRST_PLAIN).map(|a| (*a, false));
    plain.or_else(|| place(FIRST_KEYED).map(|a| (*a, true)))
}

type Start = unsafe extern "C" fn(*mut c_void) -> c_int;
type Add = unsafe extern "C" fn(*mut c_void, *const u8, u32) -> c_int;
type End = unsafe extern "C" fn(*mut u8, *mut c_void) -> c_int;
macro_rules! functions {
    ($($start:ident $add:ident $end:ident)*) => {
        extern "C" {
            $(fn $start(state: *mut c_void) -> c_int;
            fn $add(state: *mut c_void, data: *const u8, len: u32) -> c_int;
            fn $end(out: *mut u8, state: *mut c_void) -> c_int;)*
        }
        /// In the order of `ALGORITHMS`.
        const FUNCTIONS: [(Start, Add, End); 5] = [$(($start, $add, $end)),*];
    };
}
functions! {
    CC_MD5_Init CC_MD5_Update CC_MD5_Final
    CC_SHA1_Init CC_SHA1_Update CC_SHA1_Final
    CC_SHA256_Init CC_SHA256_Update CC_SHA256_Final
    CC_SHA384_Init CC_SHA384_Update CC_SHA384_Final
    CC_SHA512_Init CC_SHA512_Update CC_SHA512_Final
}
extern "C" {
    fn CCHmacInit(state: *mut c_void, algorithm: c_int, key: *const u8, len: usize);
    fn CCHmacUpdate(state: *mut c_void, data: *const u8, len: usize);
    fn CCHmacFinal(state: *mut c_void, out: *mut u8);
}

/// Larger than all states of CommonCrypto. They have no addresses inside, so a copy goes on by itself.
type State = [u64; 64];
#[derive(Clone)]
struct Hash {
    algorithm: Algorithm,
    state: State,
    key: Option<Vec<u8>>,
    /// With this flag it starts again after the end.
    is_reusable: bool,
    /// Set by the old functions, which can be asked for the result many times.
    result: Option<Vec<u8>>,
}
impl Hash {
    fn new(algorithm: Algorithm, key: Option<Vec<u8>>, is_reusable: bool) -> Hash {
        let mut hash = Hash { algorithm, state: [0; 64], key, is_reusable, result: None };
        hash.start();
        hash
    }
    fn functions(&self) -> (Start, Add, End) {
        FUNCTIONS[ALGORITHMS.iter().position(|a| *a == self.algorithm).unwrap()]
    }
    fn start(&mut self) {
        let state = self.state.as_mut_ptr().cast();
        unsafe {
            match &self.key {
                Some(key) => CCHmacInit(state, self.algorithm.number, key.as_ptr(), key.len()),
                None => _ = self.functions().0(state),
            }
        }
    }
    fn add(&mut self, data: &[u8]) {
        let add = self.functions().1;
        let state = self.state.as_mut_ptr().cast();
        unsafe {
            if self.key.is_some() {
                return CCHmacUpdate(state, data.as_ptr(), data.len());
            }
            // The length is a 32-bit number.
            data.chunks(1 << 30).for_each(|chunk| _ = add(state, chunk.as_ptr(), chunk.len() as u32));
        }
    }
    fn end(&mut self) -> Vec<u8> {
        let mut out = vec![0; self.algorithm.size];
        let end = self.functions().2;
        let state = self.state.as_mut_ptr().cast();
        unsafe {
            if self.key.is_some() {
                CCHmacFinal(state, out.as_mut_ptr());
            } else {
                end(out.as_mut_ptr(), state);
            }
        }
        out
    }
}
/// The hash of all parts together. The name is the one that programs use, and None comes for one that is not known.
pub fn hash_of(name: &str, parts: &[&[u8]]) -> Option<Vec<u8>> {
    let mut hash = Hash::new(*ALGORITHMS.iter().find(|a| a.name == name)?, None, false);
    parts.iter().for_each(|part| hash.add(part));
    Some(hash.end())
}
struct Shared(Mutex<Hash>);
fn add_object(hash: Hash) -> Handle {
    sync::create(None, Kind::Other(Arc::new(Shared(Mutex::new(hash)))))
}
unsafe fn bytes<'a>(at: *const u8, len: u32) -> &'a [u8] {
    if at.is_null() { &[] } else { std::slice::from_raw_parts(at, len as usize) }
}

// --- bcrypt ---

unsafe extern "win64" fn BCryptGenRandom(_algorithm: usize, out: *mut c_void, len: u32, _flags: u32) -> u32 {
    extern "C" {
        fn arc4random_buf(p: *mut c_void, n: usize);
    }
    arc4random_buf(out, len as usize);
    STATUS_SUCCESS
}
unsafe extern "win64" fn BCryptOpenAlgorithmProvider(
    out: *mut usize, name: *const u16, _provider: usize, flags: u32,
) -> u32 {
    const HMAC: u32 = 8;
    if out.is_null() || name.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    *out = 0;
    let name = str_w(name);
    if name.eq_ignore_ascii_case("AES") && flags & HMAC == 0 {
        *out = ciphers::open();
        return STATUS_SUCCESS;
    }
    if ["RSA", "RSA_SIGN"].iter().any(|n| name.eq_ignore_ascii_case(n)) && flags & HMAC == 0 {
        *out = rsa::ALGORITHM;
        return STATUS_SUCCESS;
    }
    let first = if flags & HMAC != 0 { FIRST_KEYED } else { FIRST_PLAIN };
    let found = ALGORITHMS.iter().position(|a| a.name.eq_ignore_ascii_case(&name)).map(|i| first + i * 0x10);
    let Some(handle) = found.or(name.eq_ignore_ascii_case("RNG").then_some(RANDOM)) else {
        gunnlod::once(format!("suttung: bcrypt does not know {name}"));
        return STATUS_NOT_FOUND;
    };
    *out = handle;
    STATUS_SUCCESS
}
unsafe extern "win64" fn BCryptCloseAlgorithmProvider(algorithm: usize, _flags: u32) -> u32 {
    ciphers::close(algorithm);
    STATUS_SUCCESS
}
/// For algorithms, hashes and keys.
unsafe extern "win64" fn BCryptGetProperty(
    object: usize, name: *const u16, out: *mut u8, room: u32, len: *mut u32, _flags: u32,
) -> u32 {
    let hash = || sync::other::<Shared>(object).map(|h| h.0.lock().unwrap().algorithm);
    let name = str_w(name);
    let value = match by_handle(object).map(|(a, _)| a).or_else(hash) {
        Some(algorithm) => match &*name {
            "ObjectLength" => (size_of::<State>() as u32).to_le_bytes().to_vec(),
            "HashDigestLength" => (algorithm.size as u32).to_le_bytes().to_vec(),
            "HashBlockLength" => (algorithm.block as u32).to_le_bytes().to_vec(),
            "AlgorithmName" => algorithm.name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect(),
            _ => return STATUS_NOT_SUPPORTED,
        },
        None => match ciphers::property(object, &name) {
            Some(Some(value)) => value,
            Some(None) => return STATUS_NOT_SUPPORTED,
            None => return STATUS_INVALID_HANDLE,
        },
    };
    if !len.is_null() {
        *len = value.len() as u32;
    }
    if out.is_null() {
        return STATUS_SUCCESS;
    }
    if (room as usize) < value.len() {
        return STATUS_BUFFER_TOO_SMALL;
    }
    std::ptr::copy_nonoverlapping(value.as_ptr(), out, value.len());
    STATUS_SUCCESS
}
/// The memory for the object is not needed, ours is elsewhere.
unsafe extern "win64" fn BCryptCreateHash(
    algorithm: usize, out: *mut Handle, _object: usize, _object_len: u32, key: *const u8, key_len: u32, flags: u32,
) -> u32 {
    const REUSABLE: u32 = 0x20;
    let Some((algorithm, has_key)) = by_handle(algorithm) else { return STATUS_INVALID_HANDLE };
    let key = has_key.then(|| bytes(key, key_len).to_vec());
    *out = add_object(Hash::new(algorithm, key, flags & REUSABLE != 0));
    STATUS_SUCCESS
}
unsafe extern "win64" fn BCryptDuplicateHash(
    hash: Handle, out: *mut Handle, _object: usize, _object_len: u32, _flags: u32,
) -> u32 {
    let Some(hash) = sync::other::<Shared>(hash) else { return STATUS_INVALID_HANDLE };
    let copy = hash.0.lock().unwrap().clone();
    *out = add_object(copy);
    STATUS_SUCCESS
}
unsafe extern "win64" fn BCryptHashData(hash: Handle, data: *const u8, len: u32, _flags: u32) -> u32 {
    let Some(hash) = sync::other::<Shared>(hash) else { return STATUS_INVALID_HANDLE };
    hash.0.lock().unwrap().add(bytes(data, len));
    STATUS_SUCCESS
}
unsafe extern "win64" fn BCryptFinishHash(hash: Handle, out: *mut u8, len: u32, _flags: u32) -> u32 {
    let Some(hash) = sync::other::<Shared>(hash) else { return STATUS_INVALID_HANDLE };
    let mut hash = hash.0.lock().unwrap();
    if len as usize != hash.algorithm.size {
        return STATUS_INVALID_PARAMETER;
    }
    let result = hash.end();
    std::ptr::copy_nonoverlapping(result.as_ptr(), out, result.len());
    if hash.is_reusable {
        hash.start();
    }
    STATUS_SUCCESS
}
unsafe extern "win64" fn BCryptDestroyHash(hash: Handle) -> u32 {
    if sync::other::<Shared>(hash).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    sync::close(hash);
    STATUS_SUCCESS
}
unsafe extern "win64" fn BCryptHash(
    algorithm: usize, key: *const u8, key_len: u32, data: *const u8, len: u32, out: *mut u8, out_len: u32,
) -> u32 {
    let mut hash = 0;
    match BCryptCreateHash(algorithm, &mut hash, 0, 0, key, key_len, 0) {
        STATUS_SUCCESS => {}
        error => return error,
    }
    BCryptHashData(hash, data, len, 0);
    let result = BCryptFinishHash(hash, out, out_len, 0);
    BCryptDestroyHash(hash);
    result
}

// --- advapi32 ---

unsafe extern "win64" fn CryptCreateHash(_provider: Handle, kind: u32, key: Handle, _flags: u32, out: *mut Handle) -> Bool {
    const NTE_BAD_ALGID: u32 = 0x8009_0008;
    // Only hashes with a key use one, and nobody can have it.
    let found = ALGORITHMS.iter().find(|a| a.old == kind && key == 0);
    let Some(algorithm) = found else { return fail(NTE_BAD_ALGID, 0) };
    *out = add_object(Hash::new(*algorithm, None, false));
    1
}
unsafe extern "win64" fn CryptHashData(hash: Handle, data: *const u8, len: u32, _flags: u32) -> Bool {
    const NTE_BAD_HASH_STATE: u32 = 0x8009_000c;
    let Some(hash) = sync::other::<Shared>(hash) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let mut hash = hash.0.lock().unwrap();
    if hash.result.is_some() {
        return fail(NTE_BAD_HASH_STATE, 0);
    }
    hash.add(bytes(data, len));
    1
}
unsafe extern "win64" fn CryptGetHashParam(hash: Handle, what: u32, out: *mut u8, len: *mut u32, _flags: u32) -> Bool {
    const ERROR_MORE_DATA: u32 = 234;
    const NTE_BAD_TYPE: u32 = 0x8009_000a;
    const ALGORITHM: u32 = 1;
    const VALUE: u32 = 2;
    const SIZE: u32 = 4;
    let Some(hash) = sync::other::<Shared>(hash) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let mut hash = hash.0.lock().unwrap();
    let value = match what {
        ALGORITHM => hash.algorithm.old.to_le_bytes().to_vec(),
        SIZE => (hash.algorithm.size as u32).to_le_bytes().to_vec(),
        VALUE if out.is_null() => vec![0; hash.algorithm.size], // only the size is asked for
        VALUE => {
            let result = hash.result.take().unwrap_or_else(|| hash.end());
            hash.result.insert(result).clone()
        }
        _ => return fail(NTE_BAD_TYPE, 0),
    };
    let room = std::mem::replace(&mut *len, value.len() as u32);
    if out.is_null() {
        return 1;
    }
    if (room as usize) < value.len() {
        return fail(ERROR_MORE_DATA, 0);
    }
    std::ptr::copy_nonoverlapping(value.as_ptr(), out, value.len());
    1
}
unsafe extern "win64" fn CryptDestroyHash(hash: Handle) -> Bool {
    if sync::other::<Shared>(hash).is_none() {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    sync::close(hash);
    1
}
