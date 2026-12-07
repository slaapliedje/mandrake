//! A small deterministic hasher for the sprite tables. The standard library's default (SipHash
//! with a random key) does 64-bit arithmetic, which a 68k does slowly: in the V4 port it took a
//! third of building the sprite set. Nothing iterates these maps for its output, so the hasher
//! does not change what is drawn.

use std::hash::{BuildHasherDefault, Hasher};

const K: u32 = 0x9e37_79b9;

/// FxHash's mixing step over 32-bit words.
#[derive(Clone, Copy, Default)]
pub struct FastHasher(u32);

impl FastHasher {
    #[inline]
    fn add(&mut self, word: u32) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(K);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<4>();
        for w in words {
            self.add(u32::from_le_bytes(*w));
        }
        if !rest.is_empty() {
            let mut last = [0u8; 4];
            last[..rest.len()].copy_from_slice(rest);
            self.add(u32::from_le_bytes(last) ^ (rest.len() as u32) << 29);
        }
    }

    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.add(u32::from(n));
    }

    #[inline]
    fn write_u16(&mut self, n: u16) {
        self.add(u32::from(n));
    }

    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.add(n);
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.add(n as u32);
        self.add((n >> 32) as u32);
    }

    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    #[inline]
    fn write_i16(&mut self, n: i16) {
        self.write_u16(n as u16);
    }

    #[inline]
    fn write_i32(&mut self, n: i32) {
        self.add(n as u32);
    }

    #[inline]
    fn finish(&self) -> u64 {
        // hashbrown takes its 7-bit tag from the top of a usize: spread the 32 bits up to there.
        #[cfg(target_pointer_width = "64")]
        {
            u64::from(self.0).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        }
        #[cfg(not(target_pointer_width = "64"))]
        {
            u64::from(self.0)
        }
    }
}

pub type FastBuild = BuildHasherDefault<FastHasher>;
pub type FastMap<K, V> = std::collections::HashMap<K, V, FastBuild>;
pub type FastSet<K> = std::collections::HashSet<K, FastBuild>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{BuildHasher, Hash};

    fn h<T: Hash>(t: &T) -> u64 {
        FastBuild::default().hash_one(t)
    }

    #[test]
    fn equal_values_hash_equal_and_small_changes_move_the_hash() {
        assert_eq!(h(&(3u32, 7i16)), h(&(3u32, 7i16)));
        assert_ne!(h(&(3u32, 7i16)), h(&(3u32, 8i16)));
        assert_ne!(h(&[1u8, 2, 3]), h(&[1u8, 2, 3, 0]));
        let mut m: FastMap<u16, usize> = FastMap::default();
        for i in 0..1000u16 {
            m.insert(i, usize::from(i));
        }
        assert!((0..1000u16).all(|i| m[&i] == usize::from(i)));
    }
}
