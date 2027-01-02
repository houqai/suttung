//! A hash for keys that programs look up with every drawing. Such a key can have hundreds of bytes, and the hash of the
//! standard library is slow because it expects attackers, which these keys do not have.
use std::hash::{BuildHasherDefault, Hasher};

/// A map with this hash.
pub type Map<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<Quick>>;

#[derive(Default)]
pub struct Quick(u64);

impl Quick {
    fn add(&mut self, n: u64) {
        const ODD: u64 = 0x9e37_79b9_7f4a_7c15;
        // Both halves of the product are kept, so that each bit of the key can change each bit of the hash.
        let product = (self.0 ^ n) as u128 * ODD as u128;
        self.0 = (product as u64).rotate_left(23) ^ (product >> 64) as u64;
    }
}
impl Hasher for Quick {
    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        words.iter().for_each(|w| self.add(u64::from_le_bytes(*w)));
        if !rest.is_empty() {
            let mut last = [0; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(last));
        }
    }
    fn write_u8(&mut self, n: u8) {
        self.add(n.into());
    }
    fn write_u32(&mut self, n: u32) {
        self.add(n.into());
    }
    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }
    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::hash::{BuildHasher, Hash};

    /// Maps take the place from the low bits and a check from the high ones, so both must differ.
    #[test]
    fn similar_keys_are_spread() {
        let hash = |key: &[u32; 32]| {
            let mut hasher = BuildHasherDefault::<Quick>::default().build_hasher();
            key.hash(&mut hasher);
            hasher.finish()
        };
        let mut all = Vec::new();
        for place in 0..32 {
            for bit in 0..32 {
                let mut key = [0; 32];
                key[place] = 1 << bit;
                all.push(hash(&key));
            }
        }
        let different = |part: fn(u64) -> u64| all.iter().map(|h| part(*h)).collect::<HashSet<_>>().len();
        assert_eq!(different(|h| h), 1024);
        // Random numbers would fill 647 of 1024 places, and all 128 checks.
        assert!(different(|h| h & 1023) > 600, "{}", different(|h| h & 1023));
        assert!(different(|h| h >> 57) > 120, "{}", different(|h| h >> 57));
    }
}
