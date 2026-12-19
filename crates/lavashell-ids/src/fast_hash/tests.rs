// SPDX-License-Identifier: GPL-3.0-only
use super::{FastHashBuilder, FastHasher};
use crate::UniqueId;
use std::collections::HashSet;
use std::hash::{BuildHasher, Hasher};

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = FastHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

#[test]
fn fast_hasher_distinguishes_empty_short_tail_and_large_byte_slices() {
    assert_ne!(hash_bytes(b"abcdefg\x07"), hash_bytes(b"abcdefg"));
    assert_ne!(hash_bytes(b"abcdefg\x00"), hash_bytes(b"abcdefg"));

    let mut zero_hashes = HashSet::new();
    let mut nonzero_hashes = HashSet::new();
    for len in 0..=16_usize {
        let zeros = vec![0_u8; len];
        let zero_digest = hash_bytes(&zeros);
        assert_eq!(zero_digest, hash_bytes(&zeros));
        assert!(
            zero_hashes.insert(zero_digest),
            "duplicate zero hash at len={len}"
        );

        let nonzero = vec![0x5a_u8; len];
        let nonzero_digest = hash_bytes(&nonzero);
        assert_eq!(nonzero_digest, hash_bytes(&nonzero));
        assert!(
            nonzero_hashes.insert(nonzero_digest),
            "duplicate nonzero hash at len={len}"
        );
    }

    let base: Vec<u8> = (0..24_u8).collect();
    let mut perturbed_hashes = HashSet::from([hash_bytes(&base)]);
    for index in 0..base.len() {
        let mut mutated = base.clone();
        mutated[index] ^= 1;
        assert!(
            perturbed_hashes.insert(hash_bytes(&mutated)),
            "bit flip at {index} collided"
        );
    }

    let large_a: Vec<u8> = (0..4_u8)
        .flat_map(|repeat| (0..=u8::MAX).map(move |byte| byte.wrapping_add(repeat)))
        .collect();
    let mut large_b = large_a.clone();
    large_b[1023] ^= 0x80;
    assert_ne!(hash_bytes(&large_a), hash_bytes(&large_b));
}

#[test]
fn fast_hasher_handles_integer_widths_and_builder_distributes_id_keys() {
    let mut width_hashes = HashSet::new();
    let mut record = |write: &dyn Fn(&mut FastHasher)| {
        let mut hasher = FastHasher::new();
        write(&mut hasher);
        assert!(width_hashes.insert(hasher.finish()));
    };
    record(&|hasher| hasher.write_u8(1));
    record(&|hasher| hasher.write_u16(0x0102));
    record(&|hasher| hasher.write_u32(0x0102_0304));
    record(&|hasher| hasher.write_u64(0x0102_0304_0506_0708));
    record(&|hasher| hasher.write_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10));
    record(&|hasher| hasher.write_usize(0x1234_5678));
    record(&|hasher| hasher.write_i8(-1));
    record(&|hasher| hasher.write_i16(-2));
    record(&|hasher| hasher.write_i32(-3));
    record(&|hasher| hasher.write_i64(-4));
    record(&|hasher| hasher.write_i128(-5));
    record(&|hasher| hasher.write_isize(-6));

    let owner = UniqueId::new();
    let builder = FastHashBuilder::new();
    let mut full_hashes = HashSet::new();
    let mut low_buckets = HashSet::new();
    let mut top_tags = HashSet::new();
    for index in 0..256_u32 {
        let composite_key = (owner.clone(), index, 12_u32);
        let digest = builder.hash_one(&composite_key);
        assert_eq!(digest, builder.hash_one(&composite_key));
        assert!(full_hashes.insert(digest));
        low_buckets.extend([digest & 0xff]);
        top_tags.extend([digest >> 57]);
    }
    assert!(
        low_buckets.len() > 100,
        "low bucket spread: {}",
        low_buckets.len()
    );
    assert!(top_tags.len() > 80, "top tag spread: {}", top_tags.len());
}
