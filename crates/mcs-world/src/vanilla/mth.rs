//! Java-compatible math helpers used by the vanilla worldgen port.
//!
//! Kept small and faithful to `net.minecraft.util.Mth` so floating point evaluation
//! order matches the reference implementation.

use std::sync::OnceLock;

#[inline]
pub fn floor(v: f64) -> i32 {
    v.floor() as i32
}

#[inline]
pub fn lfloor(v: f64) -> i64 {
    v.floor() as i64
}

#[inline]
pub fn floor_div(a: i32, b: i32) -> i32 {
    a.div_euclid(b)
}

#[inline]
pub fn floor_mod(a: i32, b: i32) -> i32 {
    a.rem_euclid(b)
}

#[inline]
pub fn lerp(alpha: f64, p0: f64, p1: f64) -> f64 {
    p0 + alpha * (p1 - p0)
}

#[inline]
pub fn lerp_f32(alpha: f32, p0: f32, p1: f32) -> f32 {
    p0 + alpha * (p1 - p0)
}

#[inline]
pub fn lerp2(a1: f64, a2: f64, x00: f64, x10: f64, x01: f64, x11: f64) -> f64 {
    lerp(a2, lerp(a1, x00, x10), lerp(a1, x01, x11))
}

#[allow(clippy::too_many_arguments)]
#[inline]
pub fn lerp3(
    a1: f64,
    a2: f64,
    a3: f64,
    x000: f64,
    x100: f64,
    x010: f64,
    x110: f64,
    x001: f64,
    x101: f64,
    x011: f64,
    x111: f64,
) -> f64 {
    lerp(
        a3,
        lerp2(a1, a2, x000, x100, x010, x110),
        lerp2(a1, a2, x001, x101, x011, x111),
    )
}

#[inline]
pub fn clamp(value: f64, min: f64, max: f64) -> f64 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

#[inline]
pub fn clamped_lerp(factor: f64, min: f64, max: f64) -> f64 {
    if factor < 0.0 {
        min
    } else if factor > 1.0 {
        max
    } else {
        lerp(factor, min, max)
    }
}

#[inline]
pub fn inverse_lerp(value: f64, min: f64, max: f64) -> f64 {
    (value - min) / (max - min)
}

#[inline]
pub fn clamped_map(value: f64, from_min: f64, from_max: f64, to_min: f64, to_max: f64) -> f64 {
    clamped_lerp(inverse_lerp(value, from_min, from_max), to_min, to_max)
}

#[inline]
pub fn map(value: f64, from_min: f64, from_max: f64, to_min: f64, to_max: f64) -> f64 {
    lerp(inverse_lerp(value, from_min, from_max), to_min, to_max)
}

#[inline]
pub fn smoothstep(x: f64) -> f64 {
    x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
}

#[inline]
pub fn square(x: f64) -> f64 {
    x * x
}

#[inline]
pub fn quantize(value: f64, resolution: i32) -> i32 {
    floor(value / resolution as f64) * resolution
}

/// Java `Mth.getSeed(x, y, z)`.
///
/// Note `x * 3129871` is 32-bit integer arithmetic in Java (the literal has no `L` suffix) and is
/// then sign-extended to a long before the xor, while `z * 116129781L` is 64-bit.
#[inline]
pub fn get_seed(x: i32, y: i32, z: i32) -> i64 {
    let x_term = x.wrapping_mul(3129871) as i64;
    let z_term = (z as i64).wrapping_mul(116129781);
    let mut seed = x_term ^ z_term ^ (y as i64);
    seed = seed
        .wrapping_mul(seed)
        .wrapping_mul(42317861)
        .wrapping_add(seed.wrapping_mul(11));
    seed >> 16
}

/// Java `Mth.binarySearch(from, to, predicate)`.
pub fn binary_search(mut from: i32, to: i32, predicate: impl Fn(i32) -> bool) -> i32 {
    let mut len = to - from;
    while len > 0 {
        let half = len / 2;
        let middle = from + half;
        if predicate(middle) {
            len = half;
        } else {
            from = middle + 1;
            len -= half + 1;
        }
    }
    from
}

fn sin_table() -> &'static [f32; 65536] {
    static TABLE: OnceLock<Box<[f32; 65536]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut arr = Box::new([0.0f32; 65536]);
        for (i, slot) in arr.iter_mut().enumerate() {
            *slot = ((i as f64) / 10430.378350470453).sin() as f32;
        }
        arr
    })
}

#[inline]
pub fn sin(value: f64) -> f32 {
    let idx = ((value * 10430.378350470453) as i64 & 65535) as usize;
    sin_table()[idx]
}

#[inline]
pub fn cos(value: f64) -> f32 {
    let idx = ((value * 10430.378350470453 + 16384.0) as i64 & 65535) as usize;
    sin_table()[idx]
}

#[inline]
pub fn random_between(rand: &mut crate::vanilla::random::Rng, min: f32, max_exclusive: f32) -> f32 {
    rand.next_float() * (max_exclusive - min) + min
}

/// Java `Mth.randomBetweenInclusive`.
#[inline]
pub fn random_between_inclusive(rand: &mut crate::vanilla::random::Rng, min: i32, max_inclusive: i32) -> i32 {
    rand.next_int_bound(max_inclusive - min + 1) + min
}
