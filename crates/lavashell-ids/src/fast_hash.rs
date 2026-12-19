// SPDX-License-Identifier: GPL-3.0-only
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};

const HASH_INITIAL_STATE: u64 = 0x9e37_79b9_7f4a_7c15;
const HASH_MULTIPLIER: u64 = 0x517c_c1b7_2722_0a95;
const HASH_ROTATE_BITS: u32 = 5;
const FINISH_ROTATE_BITS: u32 = 26;

#[derive(Clone, Copy, Debug)]
pub struct FastHashBuilder {
    seed: u64,
}

impl FastHashBuilder {
    #[must_use]
    pub fn new() -> Self {
        let seed = RandomState::new().hash_one(HASH_INITIAL_STATE);
        Self {
            seed: if seed == 0 { HASH_INITIAL_STATE } else { seed },
        }
    }
}

impl Default for FastHashBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl BuildHasher for FastHashBuilder {
    type Hasher = FastHasher;

    fn build_hasher(&self) -> Self::Hasher {
        FastHasher::with_seed(self.seed)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FastHasher {
    state: u64,
}

impl FastHasher {
    #[must_use]
    pub const fn new() -> Self {
        Self::with_seed(HASH_INITIAL_STATE)
    }

    #[must_use]
    const fn with_seed(seed: u64) -> Self {
        Self { state: seed }
    }

    #[inline]
    fn mix_word(&mut self, word: u64) {
        self.state =
            (self.state.rotate_left(HASH_ROTATE_BITS) ^ word).wrapping_mul(HASH_MULTIPLIER);
    }

    #[inline]
    fn mix_full_words<'bytes>(&mut self, mut bytes: &'bytes [u8]) -> &'bytes [u8] {
        while let Some((chunk, rest)) = bytes.split_first_chunk::<8>() {
            self.mix_word(u64::from_ne_bytes(*chunk));
            bytes = rest;
        }
        bytes
    }
}

impl Default for FastHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.state.rotate_left(FINISH_ROTATE_BITS)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let rest = self.mix_full_words(bytes);
        if !rest.is_empty() {
            let mut tail = [0_u8; 8];
            tail[..rest.len()].copy_from_slice(rest);
            self.mix_word(u64::from_ne_bytes(tail));
        }
        self.write_usize(bytes.len());
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.mix_word(u64::from(value));
    }

    #[inline]
    fn write_u16(&mut self, value: u16) {
        self.mix_word(u64::from(value));
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.mix_word(u64::from(value));
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.mix_word(value);
    }

    #[inline]
    fn write_u128(&mut self, value: u128) {
        assert_eq!(self.mix_full_words(&value.to_ne_bytes()), []);
    }

    #[inline]
    fn write_usize(&mut self, value: usize) {
        if let Ok(word) = u64::try_from(value) {
            self.mix_word(word);
        } else {
            assert_eq!(self.mix_full_words(&value.to_ne_bytes()), []);
        }
    }

    #[inline]
    fn write_i8(&mut self, value: i8) {
        self.write_u8(value.cast_unsigned());
    }

    #[inline]
    fn write_i16(&mut self, value: i16) {
        self.write_u16(value.cast_unsigned());
    }

    #[inline]
    fn write_i32(&mut self, value: i32) {
        self.write_u32(value.cast_unsigned());
    }

    #[inline]
    fn write_i64(&mut self, value: i64) {
        self.write_u64(value.cast_unsigned());
    }

    #[inline]
    fn write_i128(&mut self, value: i128) {
        self.write_u128(value.cast_unsigned());
    }

    #[inline]
    fn write_isize(&mut self, value: isize) {
        self.write_usize(value.cast_unsigned());
    }
}

#[cfg(test)]
mod tests;
