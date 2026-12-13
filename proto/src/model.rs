//! A model's 64-bit key from its name, as GTA VI keys models: the low 64 bits of MurmurHash3_x64_128 (seed 0) of
//! the lower-case name. "a_m_m_aa_bigshot_beachpop_mixed_high_00" is 0x32EDCFD0174003E8, the bots' ped. The game's
//! natives and VI:MP's APPEARANCE node take the key; scripts may give a name instead (CreateVehicle('adder', ...)).
//! The rule was found by Kerosene (its model.rs); MurmurHash3 is Austin Appleby's, public domain; written anew here.

fn fmix(mut k: u64) -> u64 {
    k ^= k >> 33;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^ (k >> 33)
}

/// MurmurHash3_x64_128 of `data` with seed 0: (h1, h2).
pub fn murmur3_x64_128(data: &[u8]) -> (u64, u64) {
    const C1: u64 = 0x87c3_7b91_1142_53d5;
    const C2: u64 = 0x4cf5_ad43_2745_937f;
    let (mut h1, mut h2) = (0u64, 0u64);
    let blocks = data.len() / 16;
    for i in 0..blocks {
        let mut k1 = u64::from_le_bytes(data[16 * i..16 * i + 8].try_into().unwrap());
        let mut k2 = u64::from_le_bytes(data[16 * i + 8..16 * i + 16].try_into().unwrap());
        k1 = k1.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
        h1 ^= k1;
        h1 = h1.rotate_left(27).wrapping_add(h2).wrapping_mul(5).wrapping_add(0x52dc_e729);
        k2 = k2.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
        h2 ^= k2;
        h2 = h2.rotate_left(31).wrapping_add(h1).wrapping_mul(5).wrapping_add(0x3849_5ab5);
    }
    let tail = &data[16 * blocks..];
    let (mut k1, mut k2) = (0u64, 0u64);
    for (i, &b) in tail.iter().enumerate().rev() {
        if i >= 8 {
            k2 ^= (b as u64) << ((i - 8) * 8);
        } else {
            k1 ^= (b as u64) << (i * 8);
        }
    }
    if tail.len() > 8 {
        k2 = k2.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
        h2 ^= k2;
    }
    if !tail.is_empty() {
        k1 = k1.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
        h1 ^= k1;
    }
    let len = data.len() as u64;
    h1 ^= len;
    h2 ^= len;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    h1 = fmix(h1);
    h2 = fmix(h2);
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    (h1, h2)
}

/// A model's key from its name.
pub fn model_key(name: &str) -> u64 {
    murmur3_x64_128(name.to_ascii_lowercase().as_bytes()).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_keys_and_murmurs_reference_values() {
        assert_eq!(model_key("a_m_m_aa_bigshot_beachpop_mixed_high_00"), 0x32ED_CFD0_1740_03E8);
        assert_eq!(model_key("A_M_M_AA_BIGSHOT_BEACHPOP_MIXED_HIGH_00"), 0x32ED_CFD0_1740_03E8, "case does not matter");
        // MurmurHash3_x64_128 reference: the empty input with seed 0 is all zeros.
        assert_eq!(murmur3_x64_128(b""), (0, 0));
        // Every tail length gives a different value (no byte is lost).
        let all: std::collections::HashSet<u64> = (0..40).map(|n| murmur3_x64_128(&vec![b'x'; n]).0).collect();
        assert_eq!(all.len(), 40);
    }
}
