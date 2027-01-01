//! RSA for bcrypt.dll: keys in pairs, signatures and encryption.
//!
//! macOS calculates with the large numbers. What goes around the data (PKCS #1 and PSS for signatures, PKCS #1 and OAEP
//! for encryption, all from RFC 8017) is written here, since programs choose sizes that macOS has no names for.
//! A signature is only good if it was made with the key and for exactly this hash.
#![allow(non_upper_case_globals)]
use crate::hashes::hash_of;
use crate::kernel32::str_w;
use crate::modules::Handle;
use crate::sync::{self, Kind};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

const STATUS_SUCCESS: u32 = 0;
const STATUS_UNSUCCESSFUL: u32 = 0xc000_0001;
const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_BUFFER_TOO_SMALL: u32 = 0xc000_0023;
const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;
const STATUS_INVALID_BUFFER_SIZE: u32 = 0xc000_0206;
const STATUS_DECRYPTION_FAILED: u32 = 0xc000_028b;
const STATUS_INVALID_SIGNATURE: u32 = 0xc000_a000;

type Answer<T> = Result<T, u32>;

/// BCRYPT_RSA_ALG_HANDLE, which programs can also use without opening it.
pub const ALGORITHM: Handle = 0xe1;

// --- Large numbers, with the highest byte first ---

fn trimmed(number: &[u8]) -> &[u8] {
    &number[number.iter().position(|b| *b != 0).unwrap_or(number.len())..]
}
fn bit_length(number: &[u8]) -> usize {
    let number = trimmed(number);
    number.first().map_or(0, |first| number.len() * 8 - first.leading_zeros() as usize)
}
/// With zeros in front. None if the number is longer.
fn filled(number: &[u8], len: usize) -> Option<Vec<u8>> {
    let number = trimmed(number);
    let zeros = len.checked_sub(number.len())?;
    Some([&vec![0; zeros], number].concat())
}

/// The same with the lowest word first, for what a key of two primes leaves out.
type Words = Vec<u32>;
fn words(number: &[u8]) -> Words {
    number.rchunks(4).map(|c| c.iter().fold(0, |all, b| all << 8 | u32::from(*b))).collect()
}
fn bytes_of(words: &[u32]) -> Vec<u8> {
    let all: Vec<u8> = words.iter().rev().flat_map(|w| w.to_be_bytes()).collect();
    trimmed(&all).to_vec()
}
fn is_zero(a: &[u32]) -> bool {
    a.iter().all(|w| *w == 0)
}
fn is_one(a: &[u32]) -> bool {
    a.first() == Some(&1) && is_zero(&a[1..])
}
fn is_less(a: &[u32], b: &[u32]) -> bool {
    let word = |n: &[u32], i: usize| n.get(i).copied().unwrap_or(0);
    let differs = (0..a.len().max(b.len())).rev().find(|i| word(a, *i) != word(b, *i));
    differs.is_some_and(|i| word(a, i) < word(b, i))
}
fn add(a: &mut Words, b: &[u32]) {
    a.resize(a.len().max(b.len()) + 1, 0);
    let mut carry = 0;
    for (i, word) in a.iter_mut().enumerate() {
        let sum = u64::from(*word) + u64::from(b.get(i).copied().unwrap_or(0)) + carry;
        (*word, carry) = (sum as u32, sum >> 32);
    }
}
/// `b` must not be larger.
fn subtract(a: &mut [u32], b: &[u32]) {
    let mut borrow = 0;
    for (i, word) in a.iter_mut().enumerate() {
        let difference = i64::from(*word) - i64::from(b.get(i).copied().unwrap_or(0)) - borrow;
        (*word, borrow) = (difference as u32, (difference < 0) as i64);
    }
}
fn halve(a: &mut [u32]) {
    let mut carry = 0;
    for word in a.iter_mut().rev() {
        (*word, carry) = (*word >> 1 | carry << 31, *word & 1);
    }
}
fn multiply(a: &[u32], b: &[u32]) -> Words {
    let mut product = vec![0; a.len() + b.len()];
    for (i, x) in a.iter().enumerate() {
        let mut carry = 0;
        for (j, y) in b.iter().enumerate() {
            let sum = u64::from(*x) * u64::from(*y) + u64::from(product[i + j]) + carry;
            (product[i + j], carry) = (sum as u32, sum >> 32);
        }
        product[i + b.len()] = carry as u32;
    }
    product
}
/// Divides in place and returns the rest.
fn divide(a: &mut [u32], by: u32) -> u32 {
    a.iter_mut().rev().fold(0, |rest, word| {
        let all = u64::from(rest) << 32 | u64::from(*word);
        *word = (all / u64::from(by)) as u32;
        (all % u64::from(by)) as u32
    })
}
/// What gives 1 when multiplied with a small number, in numbers modulo `modulus`.
fn inverse_of_small(small: u32, modulus: &[u32]) -> Option<Words> {
    let rest = divide(&mut modulus.to_vec(), small);
    // Some multiple of the modulus plus 1 can be divided by the small number.
    let (mut before, mut now, mut a, mut b) = (0, 1, i64::from(small), i64::from(rest));
    while b != 0 {
        (before, now, a, b) = (now, before - a / b * now, b, a % b);
    }
    if a != 1 {
        return None;
    }
    let times = (-before).rem_euclid(i64::from(small)) as u32;
    let mut all = multiply(modulus, &[times]);
    add(&mut all, &[1]);
    (divide(&mut all, small) == 0).then_some(all)
}
/// The same for any number, and a modulus that is odd.
fn inverse(number: &[u32], modulus: &[u32]) -> Option<Words> {
    if is_zero(number) || modulus.first()? & 1 == 0 {
        return None;
    }
    let (mut u, mut v) = (number.to_vec(), modulus.to_vec());
    // Times the number they are u and v.
    let (mut x, mut y) = (vec![1], vec![0]);
    let make_odd = |n: &mut Words, factor: &mut Words| {
        while n[0] & 1 == 0 {
            halve(n);
            if factor[0] & 1 != 0 {
                add(factor, modulus);
            }
            halve(factor);
        }
    };
    let take_away = |from: &mut Words, other: &[u32]| {
        if is_less(from, other) {
            add(from, modulus);
        }
        from.resize(from.len().max(other.len()), 0);
        subtract(from, other);
    };
    loop {
        make_odd(&mut u, &mut x);
        make_odd(&mut v, &mut y);
        if is_one(&u) {
            return Some(x);
        }
        if is_one(&v) {
            return Some(y);
        }
        if is_less(&u, &v) {
            subtract(&mut v, &u);
            take_away(&mut y, &x);
        } else {
            u.resize(u.len().max(v.len()), 0);
            subtract(&mut u, &v);
            take_away(&mut x, &y);
            if is_zero(&u) {
                return None; // they have a common divisor
            }
        }
        x.truncate(modulus.len() + 1);
        y.truncate(modulus.len() + 1);
    }
}

// --- Keys ---

/// What only the owner of a key has.
#[derive(Clone, Debug, PartialEq)]
struct Secret {
    primes: [Vec<u8>; 2],
    /// The private exponent, modulo each prime without 1.
    short: [Vec<u8>; 2],
    /// Times the second prime it is 1 modulo the first.
    coefficient: Vec<u8>,
    exponent: Vec<u8>,
}
#[derive(Clone, Debug, PartialEq)]
struct Numbers {
    modulus: Vec<u8>,
    exponent: Vec<u8>,
    secret: Option<Secret>,
}
impl Secret {
    /// Calculates what follows from the primes.
    fn new(modulus: &[u8], exponent: &[u8], primes: [&[u8]; 2]) -> Option<Secret> {
        let small = trimmed(exponent);
        if small.len() > 4 {
            return None;
        }
        let small = small.iter().fold(0, |all, b| all << 8 | u32::from(*b));
        let [p, q] = primes.map(words);
        if small < 3 || small & 1 == 0 || bytes_of(&multiply(&p, &q)) != trimmed(modulus) {
            return None;
        }
        let without_one = |n: &Words| {
            let mut n = n.clone();
            subtract(&mut n, &[1]);
            n
        };
        let (p_less, q_less) = (without_one(&p), without_one(&q));
        if is_zero(&p_less) || is_zero(&q_less) {
            return None;
        }
        Some(Secret {
            primes: primes.map(|n| trimmed(n).to_vec()),
            short: [bytes_of(&inverse_of_small(small, &p_less)?), bytes_of(&inverse_of_small(small, &q_less)?)],
            coefficient: bytes_of(&inverse(&q, &p)?),
            exponent: bytes_of(&inverse_of_small(small, &multiply(&p_less, &q_less))?),
        })
    }
}
impl Numbers {
    /// RSAPublicKey or RSAPrivateKey of PKCS #1, which macOS reads.
    fn der(&self, with_secret: bool) -> Option<Vec<u8>> {
        fn item(tag: u8, body: &[u8]) -> Vec<u8> {
            let len = body.len().to_be_bytes();
            let len = trimmed(&len);
            let mut all = vec![tag];
            if body.len() >= 0x80 {
                all.push(0x80 | len.len() as u8);
            }
            all.extend(if body.is_empty() { &[0] } else { len });
            all.extend(body);
            all
        }
        // A number with the highest bit set would be below zero.
        let number = |n: &[u8]| {
            let n = trimmed(n);
            item(2, &if n.first().is_none_or(|b| b & 0x80 != 0) { [&[0], n].concat() } else { n.to_vec() })
        };
        let mut list: Vec<&[u8]> = vec![&self.modulus, &self.exponent];
        if with_secret {
            let s = self.secret.as_ref()?;
            list.insert(0, &[]); // the version
            list.extend([&s.exponent, &s.primes[0], &s.primes[1], &s.short[0], &s.short[1], &s.coefficient].map(|n| &n[..]));
        }
        Some(item(0x30, &list.into_iter().flat_map(number).collect::<Vec<u8>>()))
    }
    fn from_private_der(der: &[u8]) -> Option<Numbers> {
        fn item(from: &[u8], wanted: u8) -> Option<(&[u8], &[u8])> {
            let (&tag, rest) = from.split_first()?;
            let (&first, mut rest) = rest.split_first()?;
            let mut len = usize::from(first);
            if first & 0x80 != 0 {
                let (long, after) = rest.split_at_checked(usize::from(first & 0x7f))?;
                len = long.iter().try_fold(0usize, |all, b| Some(all.checked_mul(256)? + usize::from(*b)))?;
                rest = after;
            }
            if tag == wanted { rest.split_at_checked(len) } else { None }
        }
        let (mut rest, _) = item(der, 0x30)?;
        let mut next = || {
            let (body, after) = item(rest, 2)?;
            rest = after;
            Some(trimmed(body).to_vec())
        };
        next()?;
        let (modulus, exponent, d) = (next()?, next()?, next()?);
        let secret = Secret { primes: [next()?, next()?], short: [next()?, next()?], coefficient: next()?, exponent: d };
        Some(Numbers { modulus, exponent, secret: Some(secret) })
    }
    fn size(&self) -> usize {
        self.modulus.len()
    }
}

type Ref = *const c_void;
struct Owned(Ref);
// Keys of macOS can be used on all threads.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}
impl Owned {
    fn new(from: Ref) -> Option<Owned> {
        (!from.is_null()).then_some(Owned(from))
    }
    unsafe fn data(from: &[u8]) -> Option<Owned> {
        Owned::new(CFDataCreate(std::ptr::null(), from.as_ptr(), from.len() as isize))
    }
    /// The contents of data.
    unsafe fn bytes(&self) -> Vec<u8> {
        std::slice::from_raw_parts(CFDataGetBytePtr(self.0), CFDataGetLength(self.0) as usize).to_vec()
    }
    unsafe fn dictionary(keys: &[Ref], values: &[Ref]) -> Option<Owned> {
        let (for_keys, for_values) = (&raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks);
        let count = keys.len() as isize;
        Owned::new(CFDictionaryCreate(std::ptr::null(), keys.as_ptr(), values.as_ptr(), count, for_keys.cast(), for_values.cast()))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: [usize; 6];
    static kCFTypeDictionaryValueCallBacks: [usize; 5];
    fn CFRelease(object: Ref);
    fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFNumberCreate(allocator: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFDictionaryCreate(
        allocator: Ref, keys: *const Ref, values: *const Ref, count: isize, for_keys: Ref, for_values: Ref,
    ) -> Ref;
}
#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecAttrKeyType: Ref;
    static kSecAttrKeyTypeRSA: Ref;
    static kSecAttrKeySizeInBits: Ref;
    static kSecAttrKeyClass: Ref;
    static kSecAttrKeyClassPublic: Ref;
    static kSecAttrKeyClassPrivate: Ref;
    static kSecKeyAlgorithmRSAEncryptionRaw: Ref;
    fn SecKeyCreateWithData(data: Ref, attributes: Ref, error: *mut Ref) -> Ref;
    fn SecKeyCreateRandomKey(attributes: Ref, error: *mut Ref) -> Ref;
    fn SecKeyCopyExternalRepresentation(key: Ref, error: *mut Ref) -> Ref;
    fn SecKeyCreateEncryptedData(key: Ref, algorithm: Ref, data: Ref, error: *mut Ref) -> Ref;
    fn SecKeyCreateDecryptedData(key: Ref, algorithm: Ref, data: Ref, error: *mut Ref) -> Ref;
}

struct Ready {
    numbers: Numbers,
    public: Owned,
    private: Option<Owned>,
}
impl Ready {
    fn new(numbers: Numbers) -> Option<Ready> {
        let key = |with_secret: bool| unsafe {
            let class = if with_secret { kSecAttrKeyClassPrivate } else { kSecAttrKeyClassPublic };
            let about = Owned::dictionary(&[kSecAttrKeyType, kSecAttrKeyClass], &[kSecAttrKeyTypeRSA, class])?;
            let data = Owned::data(&numbers.der(with_secret)?)?;
            Owned::new(SecKeyCreateWithData(data.0, about.0, std::ptr::null_mut()))
        };
        let public = key(false)?;
        let private = if numbers.secret.is_some() { Some(key(true)?) } else { None };
        Some(Ready { numbers, public, private })
    }
    /// A new key, which is in no keychain.
    fn generate(bits: u32) -> Option<Ready> {
        const INT: isize = 9;
        unsafe {
            let bits = Owned::new(CFNumberCreate(std::ptr::null(), INT, (&raw const bits).cast()))?;
            let about = Owned::dictionary(&[kSecAttrKeyType, kSecAttrKeySizeInBits], &[kSecAttrKeyTypeRSA, bits.0])?;
            let key = Owned::new(SecKeyCreateRandomKey(about.0, std::ptr::null_mut()))?;
            let der = Owned::new(SecKeyCopyExternalRepresentation(key.0, std::ptr::null_mut()))?;
            Ready::new(Numbers::from_private_der(&der.bytes())?)
        }
    }
    /// The calculation itself. The number has the size of the key before and after it.
    fn run(&self, number: &[u8], with_secret: bool) -> Answer<Vec<u8>> {
        let size = self.numbers.size();
        // Both have the same size, so this compares the numbers.
        if number.len() != size || number >= &self.numbers.modulus[..] {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let result = unsafe {
            let data = Owned::data(number).ok_or(STATUS_UNSUCCESSFUL)?;
            let error = std::ptr::null_mut();
            Owned::new(if with_secret {
                let key = self.private.as_ref().ok_or(STATUS_INVALID_PARAMETER)?;
                SecKeyCreateDecryptedData(key.0, kSecKeyAlgorithmRSAEncryptionRaw, data.0, error)
            } else {
                SecKeyCreateEncryptedData(self.public.0, kSecKeyAlgorithmRSAEncryptionRaw, data.0, error)
            }).ok_or(STATUS_UNSUCCESSFUL)?.bytes()
        };
        filled(&result, size).ok_or(STATUS_UNSUCCESSFUL)
    }
}
/// What a program has a handle for.
pub struct Pair {
    bits: Mutex<u32>,
    /// None until a new key is finished.
    ready: Mutex<Option<Arc<Ready>>>,
}
impl Pair {
    fn ready(&self) -> Answer<Arc<Ready>> {
        self.ready.lock().unwrap().clone().ok_or(STATUS_INVALID_HANDLE)
    }
}
fn status(answer: Answer<()>) -> u32 {
    answer.err().unwrap_or(STATUS_SUCCESS)
}
fn is_size(bits: u32) -> bool {
    (512..=16384).contains(&bits) && bits % 64 == 0
}
fn add_pair(bits: u32, ready: Option<Ready>) -> Handle {
    sync::create(None, Kind::Other(Arc::new(Pair { bits: Mutex::new(bits), ready: Mutex::new(ready.map(Arc::new)) })))
}

pub fn generate(bits: u32) -> Answer<Handle> {
    if is_size(bits) { Ok(add_pair(bits, None)) } else { Err(STATUS_INVALID_PARAMETER) }
}
/// Programs may choose another size until this.
pub fn finalize(pair: &Pair) -> u32 {
    let mut ready = pair.ready.lock().unwrap();
    if ready.is_some() {
        return STATUS_INVALID_HANDLE;
    }
    let bits = *pair.bits.lock().unwrap();
    *ready = Ready::generate(bits).map(Arc::new);
    if ready.is_none() {
        gunnlod::once(format!("suttung: macOS makes no RSA keys of {bits} bits"));
        return STATUS_NOT_SUPPORTED;
    }
    STATUS_SUCCESS
}
pub fn set_size(pair: &Pair, bits: u32) -> u32 {
    if pair.ready.lock().unwrap().is_some() {
        return STATUS_INVALID_HANDLE;
    }
    if !is_size(bits) {
        return STATUS_INVALID_PARAMETER;
    }
    *pair.bits.lock().unwrap() = bits;
    STATUS_SUCCESS
}
/// A property of the algorithm, or of a key.
pub fn property(pair: Option<&Pair>, name: &str) -> Option<Vec<u8>> {
    const ALL_PADDING: u32 = 0x1e; // PKCS #1 for both, OAEP and PSS
    let bits = pair.map(|pair| *pair.bits.lock().unwrap());
    let numbers = |list: &[u32]| Some(list.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>());
    match (name, bits) {
        ("AlgorithmName", _) => Some("RSA\0".encode_utf16().flat_map(u16::to_le_bytes).collect()),
        ("ObjectLength", _) => numbers(&[512]), // ours is elsewhere, so any size will do
        ("KeyLengths", _) => numbers(&[512, 16384, 64]),
        ("PaddingSchemes", _) => numbers(&[ALL_PADDING]),
        ("KeyLength" | "KeyStrength" | "PublicKeyLength", Some(bits)) => numbers(&[bits]),
        ("SignatureLength" | "BlockLength", Some(bits)) => numbers(&[bits.div_ceil(8)]),
        _ => None,
    }
}

// --- Keys as bytes ---

const PUBLIC: u32 = u32::from_le_bytes(*b"RSA1");
const WITH_PRIMES: u32 = u32::from_le_bytes(*b"RSA2");
const WITH_ALL: u32 = u32::from_le_bytes(*b"RSA3");
/// BLOBHEADER of the older functions: public, private, the version, and the algorithm for exchanging keys.
const OLD_PUBLIC: u8 = 6;
const OLD_PRIVATE: u8 = 7;
const OLD_VERSION: u8 = 2;
const OLD_ALGORITHM: u32 = 0xa400;

/// Takes the parts one after the other.
struct Parts<'a>(&'a [u8]);
impl<'a> Parts<'a> {
    fn next(&mut self, len: usize) -> Option<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(part)
    }
    fn number(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.next(4)?.try_into().ok()?))
    }
}
fn read_blob(kind: &str, data: &[u8]) -> Option<Numbers> {
    let mut parts = Parts(data);
    let magic = parts.number()?;
    let bits = parts.number()?;
    let mut size = || parts.number().map(|n| n as usize);
    let (exponent, modulus, first, second) = (size()?, size()?, size()?, size()?);
    let (exponent, modulus) = (parts.next(exponent)?, parts.next(modulus)?);
    let wanted = match kind {
        "RSAPUBLICBLOB" => PUBLIC,
        "RSAPRIVATEBLOB" => WITH_PRIMES,
        _ => WITH_ALL,
    };
    if magic != wanted || bit_length(modulus) != bits as usize {
        return None;
    }
    let secret = if magic == PUBLIC {
        None
    } else {
        // The rest of a full key follows from this, so it need not be believed.
        Some(Secret::new(modulus, exponent, [parts.next(first)?, parts.next(second)?])?)
    };
    Some(Numbers { modulus: trimmed(modulus).to_vec(), exponent: trimmed(exponent).to_vec(), secret })
}
/// The older form has the lowest byte first.
fn read_old_blob(kind: &str, data: &[u8]) -> Option<Numbers> {
    let is_private = kind == "CAPIPRIVATEBLOB";
    let mut parts = Parts(data);
    let header = parts.next(8)?;
    let (magic, bits, exponent) = (parts.number()?, parts.number()?, parts.number()?);
    let wanted = if is_private { (OLD_PRIVATE, WITH_PRIMES) } else { (OLD_PUBLIC, PUBLIC) };
    if (header[0], magic) != wanted {
        return None;
    }
    let mut number = |len: usize| Some(parts.next(len)?.iter().rev().copied().collect::<Vec<u8>>());
    let (size, half) = ((bits as usize).div_ceil(8), (bits as usize).div_ceil(16));
    let modulus = number(size)?;
    let exponent = trimmed(&exponent.to_be_bytes()).to_vec();
    if bit_length(&modulus) != bits as usize {
        return None;
    }
    let secret = if is_private { Some(Secret::new(&modulus, &exponent, [&number(half)?, &number(half)?])?) } else { None };
    Some(Numbers { modulus, exponent, secret })
}
fn is_old(kind: &str) -> Option<bool> {
    match kind {
        "RSAPUBLICBLOB" | "RSAPRIVATEBLOB" | "RSAFULLPRIVATEBLOB" => Some(false),
        "CAPIPUBLICBLOB" | "CAPIPRIVATEBLOB" => Some(true),
        _ => None,
    }
}
pub fn import(kind: &str, data: &[u8]) -> Answer<Handle> {
    let numbers = match is_old(kind) {
        Some(true) => read_old_blob(kind, data),
        Some(false) => read_blob(kind, data),
        None => {
            gunnlod::once(format!("suttung: bcrypt does not know keys as {kind}"));
            return Err(STATUS_NOT_SUPPORTED);
        }
    };
    let numbers = numbers.ok_or(STATUS_INVALID_PARAMETER)?;
    let bits = bit_length(&numbers.modulus) as u32;
    if !(512..=16384).contains(&bits) || numbers.exponent.is_empty() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let Some(ready) = Ready::new(numbers) else {
        gunnlod::once(format!("suttung: macOS does not take an RSA key of {bits} bits"));
        return Err(STATUS_NOT_SUPPORTED);
    };
    Ok(add_pair(bits, Some(ready)))
}
pub fn export(pair: &Pair, kind: &str) -> Answer<Vec<u8>> {
    let ready = pair.ready()?;
    let n = &ready.numbers;
    let is_old = is_old(kind).ok_or(STATUS_NOT_SUPPORTED)?;
    let is_public = matches!(kind, "RSAPUBLICBLOB" | "CAPIPUBLICBLOB");
    // Without the secret only the public half can leave.
    let secret = if is_public { None } else { Some(n.secret.as_ref().ok_or(STATUS_INVALID_PARAMETER)?) };
    let (size, half) = (n.size(), n.size().div_ceil(2));
    let bits = bit_length(&n.modulus) as u32;
    let mut numbers = vec![(&n.modulus, size)];
    if let Some(s) = secret {
        numbers.extend([(&s.primes[0], half), (&s.primes[1], half)]);
        if kind != "RSAPRIVATEBLOB" {
            numbers.extend([(&s.short[0], half), (&s.short[1], half), (&s.coefficient, half), (&s.exponent, size)]);
        }
    }
    let numbers: Option<Vec<Vec<u8>>> = numbers.into_iter().map(|(number, len)| filled(number, len)).collect();
    let mut numbers = numbers.ok_or(STATUS_NOT_SUPPORTED)?;
    let mut all = Vec::new();
    if is_old {
        let exponent = filled(&n.exponent, 4).ok_or(STATUS_NOT_SUPPORTED)?;
        let (kind, magic) = if is_public { (OLD_PUBLIC, PUBLIC) } else { (OLD_PRIVATE, WITH_PRIMES) };
        all.extend([kind, OLD_VERSION, 0, 0]);
        all.extend([OLD_ALGORITHM, magic, bits].iter().flat_map(|n| n.to_le_bytes()));
        all.extend(exponent.iter().rev());
        numbers.iter_mut().for_each(|n| n.reverse());
    } else {
        let magic = match kind {
            "RSAPUBLICBLOB" => PUBLIC,
            "RSAPRIVATEBLOB" => WITH_PRIMES,
            _ => WITH_ALL,
        };
        let prime = if is_public { 0 } else { half as u32 };
        let header = [magic, bits, n.exponent.len() as u32, size as u32, prime, prime];
        all.extend(header.iter().flat_map(|n| n.to_le_bytes()));
        all.extend(&n.exponent);
    }
    all.extend(numbers.concat());
    Ok(all)
}

// --- What goes around the data ---

const PAD_NONE: u32 = 1;
const PAD_PKCS1: u32 = 2;
const PAD_OAEP: u32 = 4;
const PAD_PSS: u32 = 8;

/// BCRYPT_PKCS1_PADDING_INFO
#[repr(C)]
struct AboutPkcs1 {
    hash: *const u16,
}
narrow::shape!(AboutPkcs1 { hash: *const u16 });
/// BCRYPT_PSS_PADDING_INFO
#[repr(C)]
struct AboutPss {
    hash: *const u16,
    salt: u32,
}
narrow::shape!(AboutPss { hash: *const u16, salt: u32 });
/// BCRYPT_OAEP_PADDING_INFO
#[repr(C)]
struct AboutOaep {
    hash: *const u16,
    label: *const u8,
    label_len: u32,
}
narrow::shape!(AboutOaep { hash: *const u16, label: *const u8, label_len: u32 });

/// A structure behind a pointer whose type depends on other parameters, so that nobody has converted it yet.
pub unsafe fn read<T: narrow::Shape>(at: *const c_void) -> T {
    if narrow::is_on() { T::widen(&*at.cast::<T::Guest>()) } else { at.cast::<T>().read_unaligned() }
}
/// The size of a hash, and what PKCS #1 writes before it: its name and its size as ASN.1.
fn about_hash(name: &str) -> Option<(usize, Vec<u8>)> {
    let sha2 = |kind: u8, size: u8| {
        [&[0x30, 0x11 + size, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, kind, 5, 0, 4][..], &[size]].concat()
    };
    Some(match name {
        "MD5" => (16, vec![0x30, 0x20, 0x30, 0x0c, 6, 8, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 2, 5, 5, 0, 4, 0x10]),
        "SHA1" => (20, vec![0x30, 0x21, 0x30, 9, 6, 5, 0x2b, 0x0e, 3, 2, 0x1a, 5, 0, 4, 0x14]),
        "SHA256" => (32, sha2(1, 32)),
        "SHA384" => (48, sha2(2, 48)),
        "SHA512" => (64, sha2(3, 64)),
        _ => return None,
    })
}
fn random(len: usize) -> Vec<u8> {
    extern "C" {
        fn arc4random_buf(p: *mut c_void, n: usize);
    }
    let mut out = vec![0; len];
    unsafe { arc4random_buf(out.as_mut_ptr().cast(), len) };
    out
}
/// MGF1: as many bytes as are wanted, all from the seed. They are mixed into the data.
fn mix(hash: &str, seed: &[u8], data: &mut [u8]) -> Option<()> {
    let size = about_hash(hash)?.0;
    for (i, chunk) in data.chunks_mut(size).enumerate() {
        let mask = hash_of(hash, &[seed, &(i as u32).to_be_bytes()])?;
        chunk.iter_mut().zip(mask).for_each(|(a, b)| *a ^= b);
    }
    Some(())
}
fn is_same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |all, (a, b)| all | (a ^ b)) == 0
}

enum Signing {
    /// The name of the hash, or None if only the bytes are signed.
    Pkcs1(Option<String>),
    Pss(String, usize),
}
impl Signing {
    unsafe fn read(about: *const c_void, flags: u32) -> Answer<Signing> {
        let name = |p: *const u16| str_w(p).to_ascii_uppercase();
        if about.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        match flags & (PAD_PKCS1 | PAD_PSS) {
            PAD_PKCS1 => {
                let hash = read::<AboutPkcs1>(about).hash;
                Ok(Signing::Pkcs1((!hash.is_null()).then(|| name(hash))))
            }
            PAD_PSS => {
                let about = read::<AboutPss>(about);
                if about.hash.is_null() { Err(STATUS_INVALID_PARAMETER) } else { Ok(Signing::Pss(name(about.hash), about.salt as usize)) }
            }
            _ => Err(STATUS_INVALID_PARAMETER),
        }
    }
    /// The hash has to have the size that its name says.
    fn check(&self, hash: &[u8]) -> Answer<()> {
        let name = match self {
            Signing::Pkcs1(None) => return Ok(()),
            Signing::Pkcs1(Some(name)) | Signing::Pss(name, _) => name,
        };
        let (size, _) = about_hash(name).ok_or(STATUS_NOT_SUPPORTED)?;
        if hash.len() == size { Ok(()) } else { Err(STATUS_INVALID_PARAMETER) }
    }
}
/// 0, 1, many 0xff, 0, and the hash with its name. There is only one way to write it, so this also serves for checking.
fn pkcs1_signed(name: Option<&str>, hash: &[u8], size: usize) -> Option<Vec<u8>> {
    let prefix = name.map_or(Some(Vec::new()), |name| Some(about_hash(name)?.1))?;
    let fill = size.checked_sub(3 + prefix.len() + hash.len()).filter(|n| *n >= 8)?;
    Some([&[0, 1][..], &vec![0xff; fill], &[0], &prefix, hash].concat())
}
/// The number has one bit less than the key, so it is always below the modulus.
fn pss_signed(name: &str, hash: &[u8], salt: &[u8], bits: usize) -> Option<Vec<u8>> {
    let len = (bits - 1).div_ceil(8);
    let inner = hash_of(name, &[&[0; 8], hash, salt])?;
    let fill = len.checked_sub(inner.len() + salt.len() + 2)?;
    let mut data = [&vec![0; fill][..], &[1], salt].concat();
    mix(name, &inner, &mut data)?;
    data[0] &= 0xff >> (len * 8 - (bits - 1));
    Some([&data[..], &inner, &[0xbc]].concat())
}
fn is_pss_signed(name: &str, hash: &[u8], salt_len: usize, signed: &[u8], bits: usize) -> Option<bool> {
    let len = (bits - 1).div_ceil(8);
    let size = about_hash(name)?.0;
    let (front, signed) = signed.split_at_checked(signed.len().checked_sub(len)?)?;
    let data_len = len.checked_sub(size + 1)?;
    let fill = data_len.checked_sub(salt_len + 1)?;
    let (data, rest) = signed.split_at(data_len);
    let (inner, end) = rest.split_at(size);
    let unused = !(0xff_u8 >> (len * 8 - (bits - 1)));
    if front.iter().any(|b| *b != 0) || end != [0xbc] || data[0] & unused != 0 {
        return Some(false);
    }
    let mut data = data.to_vec();
    mix(name, inner, &mut data)?;
    data[0] &= !unused;
    let (zeros, salt) = data.split_at(fill + 1);
    let is_filled = zeros[..fill].iter().all(|b| *b == 0) && zeros[fill] == 1;
    Some(is_filled && is_same(&hash_of(name, &[&[0; 8], hash, salt])?, inner))
}

unsafe fn bytes<'a>(at: *const u8, len: u32) -> &'a [u8] {
    if at.is_null() { &[] } else { std::slice::from_raw_parts(at, len as usize) }
}
/// Whether the program only asks for the size. An error if it has too little room.
unsafe fn asks_for_size(size: usize, out: *mut u8, room: u32, len: *mut u32) -> Answer<bool> {
    if !len.is_null() {
        *len = size as u32;
    }
    if out.is_null() {
        return Ok(true);
    }
    if (room as usize) < size { Err(STATUS_BUFFER_TOO_SMALL) } else { Ok(false) }
}
/// Everything that BCryptSignHash gets after the key.
pub unsafe fn sign(
    pair: &Pair, about: *const c_void, hash: *const u8, hash_len: u32, out: *mut u8, room: u32, len: *mut u32, flags: u32,
) -> u32 {
    status((|| {
        let key = pair.ready()?;
        let (size, bits) = (key.numbers.size(), bit_length(&key.numbers.modulus));
        if key.private.is_none() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if asks_for_size(size, out, room, len)? {
            return Ok(());
        }
        let hash = bytes(hash, hash_len);
        let signing = Signing::read(about, flags)?;
        signing.check(hash)?;
        let data = match &signing {
            Signing::Pkcs1(name) => pkcs1_signed(name.as_deref(), hash, size),
            Signing::Pss(name, salt) if *salt <= size => pss_signed(name, hash, &random(*salt), bits),
            Signing::Pss(..) => None,
        };
        let data = data.and_then(|data| filled(&data, size)).ok_or(STATUS_INVALID_PARAMETER)?;
        let signature = key.run(&data, true)?;
        std::ptr::copy_nonoverlapping(signature.as_ptr(), out, size);
        Ok(())
    })())
}
pub unsafe fn verify(
    pair: &Pair, about: *const c_void, hash: *const u8, hash_len: u32, signature: *const u8, signature_len: u32, flags: u32,
) -> u32 {
    status((|| {
        let key = pair.ready()?;
        let (size, bits) = (key.numbers.size(), bit_length(&key.numbers.modulus));
        let hash = bytes(hash, hash_len);
        let signing = Signing::read(about, flags)?;
        signing.check(hash)?;
        let signed = key.run(bytes(signature, signature_len), false).map_err(|_| STATUS_INVALID_SIGNATURE)?;
        let is_good = match &signing {
            Signing::Pkcs1(name) => pkcs1_signed(name.as_deref(), hash, size).is_some_and(|wanted| is_same(&wanted, &signed)),
            Signing::Pss(name, salt) => is_pss_signed(name, hash, *salt, &signed, bits) == Some(true),
        };
        if is_good { Ok(()) } else { Err(STATUS_INVALID_SIGNATURE) }
    })())
}

/// The name of the hash and the label.
unsafe fn read_oaep(about: *const c_void) -> Answer<(String, Vec<u8>)> {
    if about.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let about = read::<AboutOaep>(about);
    if about.hash.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let name = str_w(about.hash).to_ascii_uppercase();
    about_hash(&name).ok_or(STATUS_NOT_SUPPORTED)?;
    Ok((name, bytes(about.label, about.label_len).to_vec()))
}
fn pkcs1_hidden(data: &[u8], size: usize) -> Option<Vec<u8>> {
    let fill = size.checked_sub(3 + data.len()).filter(|n| *n >= 8)?;
    let fill: Vec<u8> = std::iter::repeat_with(|| random(1)[0]).filter(|b| *b != 0).take(fill).collect();
    Some([&[0, 2][..], &fill, &[0], data].concat())
}
fn pkcs1_shown(all: &[u8]) -> Option<Vec<u8>> {
    let rest = all.strip_prefix(&[0, 2])?;
    let end = rest.iter().position(|b| *b == 0).filter(|n| *n >= 8)?;
    Some(rest[end + 1..].to_vec())
}
fn oaep_hidden(hash: &str, label: &[u8], data: &[u8], size: usize) -> Option<Vec<u8>> {
    let hash_size = about_hash(hash)?.0;
    let fill = size.checked_sub(2 * hash_size + 2 + data.len())?;
    let mut body = [&hash_of(hash, &[label])?[..], &vec![0; fill], &[1], data].concat();
    let mut seed = random(hash_size);
    mix(hash, &seed, &mut body)?;
    mix(hash, &body, &mut seed)?;
    Some([&[0], &seed[..], &body].concat())
}
fn oaep_shown(hash: &str, label: &[u8], all: &[u8]) -> Option<Vec<u8>> {
    let hash_size = about_hash(hash)?.0;
    if all.len() < 2 * hash_size + 2 {
        return None;
    }
    let (mut seed, mut body) = (all[1..=hash_size].to_vec(), all[1 + hash_size..].to_vec());
    mix(hash, &body, &mut seed)?;
    mix(hash, &seed, &mut body)?;
    let (own, rest) = body.split_at(hash_size);
    let start = rest.iter().position(|b| *b != 0)?;
    // All are checked before the answer, which does not tell what was wrong.
    let is_good = is_same(own, &hash_of(hash, &[label])?) & (all[0] == 0) & (rest[start] == 1);
    is_good.then(|| rest[start + 1..].to_vec())
}
/// Everything that BCryptEncrypt gets after the key, without the start value.
pub unsafe fn encrypt(pair: &Pair, data: &[u8], about: *const c_void, out: *mut u8, room: u32, len: *mut u32, flags: u32) -> u32 {
    status((|| {
        let key = pair.ready()?;
        let size = key.numbers.size();
        if asks_for_size(size, out, room, len)? {
            return Ok(());
        }
        let padded = match flags {
            0 | PAD_NONE if data.len() != size => return Err(STATUS_INVALID_BUFFER_SIZE),
            0 | PAD_NONE => Some(data.to_vec()),
            PAD_PKCS1 => pkcs1_hidden(data, size),
            PAD_OAEP => {
                let (hash, label) = read_oaep(about)?;
                oaep_hidden(&hash, &label, data, size)
            }
            _ => None,
        };
        let result = key.run(&padded.ok_or(STATUS_INVALID_PARAMETER)?, false)?;
        std::ptr::copy_nonoverlapping(result.as_ptr(), out, size);
        Ok(())
    })())
}
pub unsafe fn decrypt(pair: &Pair, data: &[u8], about: *const c_void, out: *mut u8, room: u32, len: *mut u32, flags: u32) -> u32 {
    status((|| {
        let key = pair.ready()?;
        let size = key.numbers.size();
        if key.private.is_none() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if data.len() != size {
            return Err(STATUS_INVALID_BUFFER_SIZE);
        }
        // How much it is comes out later. It is never more than this.
        if out.is_null() {
            return asks_for_size(size, out, room, len).map(|_| ());
        }
        let about = if flags == PAD_OAEP { Some(read_oaep(about)?) } else { None };
        let all = key.run(data, true)?;
        let result = match flags {
            0 | PAD_NONE => Some(all),
            PAD_PKCS1 => pkcs1_shown(&all),
            PAD_OAEP => about.and_then(|(hash, label)| oaep_shown(&hash, &label, &all)),
            _ => return Err(STATUS_INVALID_PARAMETER),
        };
        let result = result.ok_or(STATUS_DECRYPTION_FAILED)?;
        asks_for_size(result.len(), out, room, len)?;
        std::ptr::copy_nonoverlapping(result.as_ptr(), out, result.len());
        Ok(())
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What macOS makes, and what is calculated here from the primes alone, must be the same.
    #[test]
    fn primes_give_the_whole_key() {
        for bits in [1024, 2048] {
            let made = Ready::generate(bits).unwrap().numbers;
            let secret = made.secret.as_ref().unwrap();
            let own = Secret::new(&made.modulus, &made.exponent, [&secret.primes[0], &secret.primes[1]]).unwrap();
            assert_eq!((&own.primes, &own.short, &own.coefficient), (&secret.primes, &secret.short, &secret.coefficient));
            // There are several private exponents, which do the same.
            let key = Ready::new(Numbers { secret: Some(own), ..made.clone() }).unwrap();
            let number = filled(b"a number", key.numbers.size()).unwrap();
            assert_eq!(key.run(&key.run(&number, false).unwrap(), true).unwrap(), number);
            // Wrong primes are noticed.
            assert!(Secret::new(&made.modulus, &made.exponent, [&secret.primes[0], &secret.primes[0]]).is_none());
        }
    }

    #[test]
    fn small_inverses() {
        for (number, modulus) in [(3, 7), (10, 7), (65537, 1_000_003), (2, 9), (1, 5)] {
            let found = bytes_of(&inverse(&[number], &[modulus]).unwrap()).iter().fold(0u64, |all, b| all << 8 | u64::from(*b));
            assert_eq!(found * u64::from(number) % u64::from(modulus), 1, "{number} {modulus}");
        }
        assert!(inverse(&[6], &[9]).is_none() && inverse_of_small(3, &[9]).is_none());
        assert_eq!(inverse_of_small(3, &[20]).map(|n| bytes_of(&n)), Some(vec![7]));
    }
}
