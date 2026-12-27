//! Java-compatible random number generators ported from vanilla
//! (`LegacyRandomSource`, `XoroshiroRandomSource`, `PositionalRandomFactory`).

use md5::{Digest, Md5};
use sha2::Sha256;

use super::mth;

const LEGACY_MULTIPLIER: i64 = 25214903917;
const LEGACY_INCREMENT: i64 = 11;
const LEGACY_MASK: i64 = 281474976710655;
const FLOAT_UNIT: f32 = 5.9604645e-8;
const DOUBLE_UNIT: f64 = 1.1102230246251565e-16;
const GOLDEN_RATIO_64: i64 = -7046029254386353131;
const SILVER_RATIO_64: i64 = 7640891576956012809;

/// `RandomSupport.mixStafford13`.
#[inline]
pub fn mix_stafford13(mut z: i64) -> i64 {
    z = (z ^ ((z as u64) >> 30) as i64).wrapping_mul(-4658895280553007687);
    z = (z ^ ((z as u64) >> 27) as i64).wrapping_mul(-7723592293110705685);
    z ^ ((z as u64) >> 31) as i64
}

/// `RandomSupport.upgradeSeedTo128bit`.
pub fn upgrade_seed_to_128bit(seed: i64) -> (i64, i64) {
    let low = seed ^ SILVER_RATIO_64;
    let high = low.wrapping_add(GOLDEN_RATIO_64);
    (mix_stafford13(low), mix_stafford13(high))
}

/// `RandomSupport.seedFromHashOf` (MD5 of the UTF-8 name, two big-endian longs).
pub fn seed_from_hash_of(name: &str) -> (i64, i64) {
    let digest = Md5::digest(name.as_bytes());
    let mut lo = [0u8; 8];
    let mut hi = [0u8; 8];
    lo.copy_from_slice(&digest[0..8]);
    hi.copy_from_slice(&digest[8..16]);
    (i64::from_be_bytes(lo), i64::from_be_bytes(hi))
}

/// `BiomeManager.obfuscateSeed` (Guava `Hashing.sha256().hashLong(seed).asLong()`).
pub fn obfuscate_seed(seed: i64) -> i64 {
    let digest = Sha256::digest(seed.to_le_bytes());
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest[0..8]);
    i64::from_le_bytes(first)
}

/// Java `String.hashCode()`.
pub fn java_string_hash(name: &str) -> i32 {
    let mut h: i32 = 0;
    for unit in name.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(unit as i32);
    }
    h
}

/// `Xoroshiro128PlusPlus`.
#[derive(Clone, Copy, Debug)]
pub struct Xoroshiro128PlusPlus {
    seed_lo: i64,
    seed_hi: i64,
}

impl Xoroshiro128PlusPlus {
    fn new(seed_lo: i64, seed_hi: i64) -> Self {
        let mut r = Xoroshiro128PlusPlus { seed_lo, seed_hi };
        if (r.seed_lo | r.seed_hi) == 0 {
            r.seed_lo = GOLDEN_RATIO_64;
            r.seed_hi = SILVER_RATIO_64;
        }
        r
    }

    fn next_long(&mut self) -> i64 {
        let s0 = self.seed_lo;
        let s1 = self.seed_hi;
        let result = s0.wrapping_add(s1).rotate_left(17).wrapping_add(s0);
        let s1 = s1 ^ s0;
        self.seed_lo = s0.rotate_left(49) ^ s1 ^ (s1 << 21);
        self.seed_hi = s1.rotate_left(28);
        result
    }
}

#[derive(Clone, Debug)]
pub struct LegacyState {
    seed: i64,
}

impl LegacyState {
    fn new(seed: i64) -> Self {
        LegacyState {
            seed: (seed ^ LEGACY_MULTIPLIER) & LEGACY_MASK,
        }
    }

    fn set_seed(&mut self, seed: i64) {
        self.seed = (seed ^ LEGACY_MULTIPLIER) & LEGACY_MASK;
    }

    fn next(&mut self, bits: i32) -> i32 {
        let new_seed = (self.seed.wrapping_mul(LEGACY_MULTIPLIER).wrapping_add(LEGACY_INCREMENT)) & LEGACY_MASK;
        self.seed = new_seed;
        (new_seed >> (48 - bits)) as i32
    }
}

/// A vanilla `RandomSource` (either legacy LCG or Xoroshiro128++).
#[derive(Clone, Debug)]
pub enum Rng {
    Legacy(LegacyState),
    Xoroshiro(Xoroshiro128PlusPlus),
}

impl Rng {
    pub fn legacy(seed: i64) -> Self {
        Rng::Legacy(LegacyState::new(seed))
    }

    pub fn xoroshiro(seed: i64) -> Self {
        let (lo, hi) = upgrade_seed_to_128bit(seed);
        Rng::Xoroshiro(Xoroshiro128PlusPlus::new(lo, hi))
    }

    pub fn xoroshiro_raw(lo: i64, hi: i64) -> Self {
        Rng::Xoroshiro(Xoroshiro128PlusPlus::new(lo, hi))
    }

    pub fn set_seed(&mut self, seed: i64) {
        match self {
            Rng::Legacy(l) => l.set_seed(seed),
            Rng::Xoroshiro(r) => {
                let (lo, hi) = upgrade_seed_to_128bit(seed);
                *r = Xoroshiro128PlusPlus::new(lo, hi);
            }
        }
    }

    pub fn next_int(&mut self) -> i32 {
        match self {
            Rng::Legacy(l) => l.next(32),
            Rng::Xoroshiro(r) => r.next_long() as i32,
        }
    }

    pub fn next_int_bound(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "bound must be positive");
        match self {
            Rng::Legacy(l) => {
                if bound & (bound - 1) == 0 {
                    return ((bound as i64) * (l.next(31) as i64) >> 31) as i32;
                }
                loop {
                    let sample = l.next(31);
                    let modulo = sample % bound;
                    if sample.wrapping_sub(modulo).wrapping_add(bound - 1) >= 0 {
                        return modulo;
                    }
                }
            }
            Rng::Xoroshiro(r) => {
                let mut random_bits = r.next_long() as u32 as u64;
                let mut multiplied = random_bits * bound as u64;
                let mut fractional = multiplied & 0xFFFF_FFFF;
                if fractional < bound as u64 {
                    let neg = (bound as u32).wrapping_neg();
                    let threshold = (neg % bound as u32) as u64;
                    while fractional < threshold {
                        random_bits = r.next_long() as u32 as u64;
                        multiplied = random_bits * bound as u64;
                        fractional = multiplied & 0xFFFF_FFFF;
                    }
                }
                (multiplied >> 32) as i32
            }
        }
    }

    pub fn next_long(&mut self) -> i64 {
        match self {
            Rng::Legacy(l) => {
                let upper = l.next(32);
                let lower = l.next(32);
                ((upper as i64) << 32).wrapping_add(lower as i64)
            }
            Rng::Xoroshiro(r) => r.next_long(),
        }
    }

    pub fn next_boolean(&mut self) -> bool {
        match self {
            Rng::Legacy(l) => l.next(1) != 0,
            Rng::Xoroshiro(r) => (r.next_long() & 1) != 0,
        }
    }

    pub fn next_float(&mut self) -> f32 {
        match self {
            Rng::Legacy(l) => l.next(24) as f32 * FLOAT_UNIT,
            Rng::Xoroshiro(r) => ((r.next_long() as u64) >> 40) as f32 * FLOAT_UNIT,
        }
    }

    pub fn next_double(&mut self) -> f64 {
        match self {
            Rng::Legacy(l) => {
                let upper = l.next(26);
                let lower = l.next(27);
                let combined = ((upper as i64) << 27).wrapping_add(lower as i64);
                combined as f64 * DOUBLE_UNIT
            }
            Rng::Xoroshiro(r) => ((r.next_long() as u64) >> 11) as f64 * DOUBLE_UNIT,
        }
    }

    pub fn consume_count(&mut self, rounds: i32) {
        for _ in 0..rounds {
            match self {
                Rng::Legacy(l) => {
                    l.next(32);
                }
                Rng::Xoroshiro(r) => {
                    r.next_long();
                }
            }
        }
    }

    pub fn fork_positional(&mut self) -> PosFactory {
        match self {
            Rng::Legacy(l) => PosFactory::Legacy(l.next_long_wrapped()),
            Rng::Xoroshiro(r) => {
                let lo = r.next_long();
                let hi = r.next_long();
                PosFactory::Xoroshiro { lo, hi }
            }
        }
    }

    pub fn fork(&mut self) -> Rng {
        match self {
            Rng::Legacy(l) => Rng::Legacy(LegacyState::new(l.next_long_wrapped())),
            Rng::Xoroshiro(r) => {
                let lo = r.next_long();
                let hi = r.next_long();
                Rng::Xoroshiro(Xoroshiro128PlusPlus::new(lo, hi))
            }
        }
    }

    /// `WorldgenRandom.setLargeFeatureSeed`.
    pub fn set_large_feature_seed(&mut self, seed: i64, chunk_x: i32, chunk_z: i32) {
        self.set_seed(seed);
        let x_scale = self.next_long();
        let z_scale = self.next_long();
        let result = (chunk_x as i64).wrapping_mul(x_scale) ^ (chunk_z as i64).wrapping_mul(z_scale) ^ seed;
        self.set_seed(result);
    }
}

impl LegacyState {
    fn next_long_wrapped(&mut self) -> i64 {
        let upper = self.next(32);
        let lower = self.next(32);
        ((upper as i64) << 32).wrapping_add(lower as i64)
    }
}

/// `PositionalRandomFactory`.
#[derive(Clone, Copy, Debug)]
pub enum PosFactory {
    Legacy(i64),
    Xoroshiro { lo: i64, hi: i64 },
}

impl PosFactory {
    pub fn at(&self, x: i32, y: i32, z: i32) -> Rng {
        let positional_seed = mth::get_seed(x, y, z);
        match *self {
            PosFactory::Legacy(seed) => Rng::legacy(positional_seed ^ seed),
            PosFactory::Xoroshiro { lo, hi } => Rng::xoroshiro_raw(positional_seed ^ lo, hi),
        }
    }

    pub fn from_hash_of(&self, name: &str) -> Rng {
        match *self {
            PosFactory::Legacy(seed) => Rng::legacy((java_string_hash(name) as i64) ^ seed),
            PosFactory::Xoroshiro { lo, hi } => {
                let (hlo, hhi) = seed_from_hash_of(name);
                Rng::xoroshiro_raw(hlo ^ lo, hhi ^ hi)
            }
        }
    }

    pub fn from_seed(&self, seed: i64) -> Rng {
        match *self {
            PosFactory::Legacy(_) => Rng::legacy(seed),
            PosFactory::Xoroshiro { lo, hi } => Rng::xoroshiro_raw(seed ^ lo, seed ^ hi),
        }
    }
}
