//! Vanilla noise synthesizers ported from `net.minecraft.world.level.levelgen.synth`.

use super::mth;
use super::random::Rng;

pub const GRADIENT: [[i32; 3]; 16] = [
    [1, 1, 0],
    [-1, 1, 0],
    [1, -1, 0],
    [-1, -1, 0],
    [1, 0, 1],
    [-1, 0, 1],
    [1, 0, -1],
    [-1, 0, -1],
    [0, 1, 1],
    [0, -1, 1],
    [0, 1, -1],
    [0, -1, -1],
    [1, 1, 0],
    [0, -1, 1],
    [-1, 1, 0],
    [0, -1, -1],
];

#[inline]
fn grad_dot(hash: usize, x: f64, y: f64, z: f64) -> f64 {
    let g = GRADIENT[hash & 15];
    g[0] as f64 * x + g[1] as f64 * y + g[2] as f64 * z
}

/// `ImprovedNoise`.
pub struct ImprovedNoise {
    p: [u8; 256],
    pub xo: f64,
    pub yo: f64,
    pub zo: f64,
}

impl ImprovedNoise {
    pub fn new(random: &mut Rng) -> Self {
        let xo = random.next_double() * 256.0;
        let yo = random.next_double() * 256.0;
        let zo = random.next_double() * 256.0;
        let mut p = [0u8; 256];
        for (i, slot) in p.iter_mut().enumerate() {
            *slot = i as u8;
        }
        for i in 0..256 {
            let offset = random.next_int_bound(256 - i as i32) as usize;
            p.swap(i, i + offset);
        }
        ImprovedNoise { p, xo, yo, zo }
    }

    pub fn noise(&self, x_in: f64, y_in: f64, z_in: f64) -> f64 {
        self.noise_with_y_scale(x_in, y_in, z_in, 0.0, 0.0)
    }

    pub fn noise_with_y_scale(&self, x_in: f64, y_in: f64, z_in: f64, y_scale: f64, y_fudge: f64) -> f64 {
        let x = x_in + self.xo;
        let y = y_in + self.yo;
        let z = z_in + self.zo;
        let xf = mth::floor(x);
        let yf = mth::floor(y);
        let zf = mth::floor(z);
        let xr = x - xf as f64;
        let yr = y - yf as f64;
        let zr = z - zf as f64;
        let yr_fudge = if y_scale != 0.0 {
            let fudge_limit = if y_fudge >= 0.0 && y_fudge < yr { y_fudge } else { yr };
            (mth::floor(fudge_limit / y_scale + 1.0e-7f32 as f64) as f64) * y_scale
        } else {
            0.0
        };
        self.sample_and_lerp(xf, yf, zf, xr, yr - yr_fudge, zr, yr)
    }

    #[inline]
    fn p(&self, x: i32) -> i32 {
        self.p[(x & 0xFF) as usize] as i32
    }

    #[allow(clippy::too_many_arguments)]
    fn sample_and_lerp(&self, x: i32, y: i32, z: i32, xr: f64, yr: f64, zr: f64, yr_original: f64) -> f64 {
        let x0 = self.p(x);
        let x1 = self.p(x + 1);
        let xy00 = self.p(x0 + y);
        let xy01 = self.p(x0 + y + 1);
        let xy10 = self.p(x1 + y);
        let xy11 = self.p(x1 + y + 1);
        let d000 = grad_dot(self.p(xy00 + z) as usize, xr, yr, zr);
        let d100 = grad_dot(self.p(xy10 + z) as usize, xr - 1.0, yr, zr);
        let d010 = grad_dot(self.p(xy01 + z) as usize, xr, yr - 1.0, zr);
        let d110 = grad_dot(self.p(xy11 + z) as usize, xr - 1.0, yr - 1.0, zr);
        let d001 = grad_dot(self.p(xy00 + z + 1) as usize, xr, yr, zr - 1.0);
        let d101 = grad_dot(self.p(xy10 + z + 1) as usize, xr - 1.0, yr, zr - 1.0);
        let d011 = grad_dot(self.p(xy01 + z + 1) as usize, xr, yr - 1.0, zr - 1.0);
        let d111 = grad_dot(self.p(xy11 + z + 1) as usize, xr - 1.0, yr - 1.0, zr - 1.0);
        let x_alpha = mth::smoothstep(xr);
        let y_alpha = mth::smoothstep(yr_original);
        let z_alpha = mth::smoothstep(zr);
        mth::lerp3(x_alpha, y_alpha, z_alpha, d000, d100, d010, d110, d001, d101, d011, d111)
    }
}

/// `PerlinNoise`.
pub struct PerlinNoise {
    noise_levels: Vec<Option<ImprovedNoise>>,
    amplitudes: Vec<f64>,
    lowest_freq_value_factor: f64,
    lowest_freq_input_factor: f64,
    max_value: f64,
}

impl PerlinNoise {
    /// `PerlinNoise.create(random, firstOctave, amplitudes)` (new positional initialization).
    pub fn create(random: &mut Rng, first_octave: i32, amplitudes: Vec<f64>) -> Self {
        let octaves = amplitudes.len();
        let zero_octave_index = -first_octave;
        let mut noise_levels: Vec<Option<ImprovedNoise>> = (0..octaves).map(|_| None).collect();
        let positional = random.fork_positional();
        for i in 0..octaves {
            if amplitudes[i] != 0.0 {
                let octave = first_octave + i as i32;
                let mut octave_random = positional.from_hash_of(&format!("octave_{octave}"));
                noise_levels[i] = Some(ImprovedNoise::new(&mut octave_random));
            }
        }
        let lowest_freq_input_factor = 2.0f64.powi(-zero_octave_index);
        let lowest_freq_value_factor =
            2.0f64.powi((octaves as i32) - 1) / (2.0f64.powi(octaves as i32) - 1.0);
        let mut out = PerlinNoise {
            noise_levels,
            amplitudes,
            lowest_freq_value_factor,
            lowest_freq_input_factor,
            max_value: 0.0,
        };
        out.max_value = out.edge_value(2.0);
        out
    }

    /// Legacy initialization used by `BlendedNoise` (`createLegacyForBlendedNoise`).
    pub fn create_legacy_for_blended_noise(random: &mut Rng, min_octave: i32, max_octave: i32) -> Self {
        let low_freq_octaves = -min_octave;
        let high_freq_octaves = max_octave;
        let octaves = low_freq_octaves + high_freq_octaves + 1;
        let mut amplitudes = vec![0.0f64; octaves as usize];
        for octave in min_octave..=max_octave {
            amplitudes[(octave + low_freq_octaves) as usize] = 1.0;
        }
        let first_octave = -low_freq_octaves;
        Self::create_legacy(random, first_octave, amplitudes)
    }

    fn create_legacy(random: &mut Rng, first_octave: i32, amplitudes: Vec<f64>) -> Self {
        let octaves = amplitudes.len() as i32;
        let zero_octave_index = -first_octave;
        let mut noise_levels: Vec<Option<ImprovedNoise>> = (0..octaves).map(|_| None).collect();
        let zero_octave = ImprovedNoise::new(random);
        if zero_octave_index >= 0 && zero_octave_index < octaves && amplitudes[zero_octave_index as usize] != 0.0 {
            noise_levels[zero_octave_index as usize] = Some(zero_octave);
        }
        for i in (0..zero_octave_index).rev() {
            if i < octaves {
                if amplitudes[i as usize] != 0.0 {
                    noise_levels[i as usize] = Some(ImprovedNoise::new(random));
                } else {
                    random.consume_count(262);
                }
            } else {
                random.consume_count(262);
            }
        }
        let lowest_freq_input_factor = 2.0f64.powi(-zero_octave_index);
        let lowest_freq_value_factor =
            2.0f64.powi(octaves - 1) / (2.0f64.powi(octaves) - 1.0);
        let mut out = PerlinNoise {
            noise_levels,
            amplitudes,
            lowest_freq_value_factor,
            lowest_freq_input_factor,
            max_value: 0.0,
        };
        out.max_value = out.edge_value(2.0);
        out
    }

    pub fn max_value(&self) -> f64 {
        self.max_value
    }

    pub fn max_broken_value(&self, y_scale: f64) -> f64 {
        self.edge_value(y_scale + 2.0)
    }

    fn edge_value(&self, noise_value: f64) -> f64 {
        let mut value = 0.0;
        let mut value_factor = self.lowest_freq_value_factor;
        for (i, level) in self.noise_levels.iter().enumerate() {
            if level.is_some() {
                value += self.amplitudes[i] * noise_value * value_factor;
            }
            value_factor /= 2.0;
        }
        value
    }

    pub fn get_value(&self, x: f64, y: f64, z: f64) -> f64 {
        self.get_value_with_y_scale(x, y, z, 0.0, 0.0)
    }

    pub fn get_value_with_y_scale(&self, x: f64, y: f64, z: f64, y_scale: f64, y_fudge: f64) -> f64 {
        let mut value = 0.0;
        let mut factor = self.lowest_freq_input_factor;
        let mut value_factor = self.lowest_freq_value_factor;
        for (i, noise) in self.noise_levels.iter().enumerate() {
            if let Some(noise) = noise {
                let noise_val = noise.noise_with_y_scale(
                    Self::wrap(x * factor),
                    Self::wrap(y * factor),
                    Self::wrap(z * factor),
                    y_scale * factor,
                    y_fudge * factor,
                );
                value += self.amplitudes[i] * noise_val * value_factor;
            }
            factor *= 2.0;
            value_factor /= 2.0;
        }
        value
    }

    pub fn get_octave_noise(&self, i: usize) -> Option<&ImprovedNoise> {
        self.noise_levels[self.noise_levels.len() - 1 - i].as_ref()
    }

    #[inline]
    pub fn wrap(x: f64) -> f64 {
        x - (mth::lfloor(x / 3.3554432E7 + 0.5) as f64) * 3.3554432E7
    }
}

/// Noise parameters loaded from `worldgen/noise/*.json`.
#[derive(Clone, Debug)]
pub struct NoiseParameters {
    pub first_octave: i32,
    pub amplitudes: Vec<f64>,
}

/// `NormalNoise`.
pub struct NormalNoise {
    value_factor: f64,
    first: PerlinNoise,
    second: PerlinNoise,
    max_value: f64,
}

impl NormalNoise {
    pub fn create(random: &mut Rng, params: &NoiseParameters) -> Self {
        let first = PerlinNoise::create(random, params.first_octave, params.amplitudes.clone());
        let second = PerlinNoise::create(random, params.first_octave, params.amplitudes.clone());
        let mut min_octave = i32::MAX;
        let mut max_octave = i32::MIN;
        for (i, amp) in params.amplitudes.iter().enumerate() {
            if *amp != 0.0 {
                min_octave = min_octave.min(i as i32);
                max_octave = max_octave.max(i as i32);
            }
        }
        let value_factor = 0.16666666666666666 / expected_deviation(max_octave - min_octave);
        let max_value = (first.max_value() + second.max_value()) * value_factor;
        NormalNoise {
            value_factor,
            first,
            second,
            max_value,
        }
    }

    pub fn max_value(&self) -> f64 {
        self.max_value
    }

    pub fn get_value(&self, x: f64, y: f64, z: f64) -> f64 {
        let x2 = x * 1.0181268882175227;
        let y2 = y * 1.0181268882175227;
        let z2 = z * 1.0181268882175227;
        (self.first.get_value(x, y, z) + self.second.get_value(x2, y2, z2)) * self.value_factor
    }
}

fn expected_deviation(octave_span: i32) -> f64 {
    0.1 * (1.0 + 1.0 / (octave_span as f64 + 1.0))
}

/// `BlendedNoise` (legacy 3D noise, used as `base_3d_noise`).
pub struct BlendedNoise {
    min_limit_noise: PerlinNoise,
    max_limit_noise: PerlinNoise,
    main_noise: PerlinNoise,
    xz_multiplier: f64,
    y_multiplier: f64,
    xz_factor: f64,
    y_factor: f64,
    smear_scale_multiplier: f64,
    max_value: f64,
}

impl BlendedNoise {
    pub fn new(
        random: &mut Rng,
        xz_scale: f64,
        y_scale: f64,
        xz_factor: f64,
        y_factor: f64,
        smear_scale_multiplier: f64,
    ) -> Self {
        let min_limit_noise = PerlinNoise::create_legacy_for_blended_noise(random, -15, 0);
        let max_limit_noise = PerlinNoise::create_legacy_for_blended_noise(random, -15, 0);
        let main_noise = PerlinNoise::create_legacy_for_blended_noise(random, -7, 0);
        let xz_multiplier = 684.412 * xz_scale;
        let y_multiplier = 684.412 * y_scale;
        let max_value = min_limit_noise.max_broken_value(y_multiplier);
        BlendedNoise {
            min_limit_noise,
            max_limit_noise,
            main_noise,
            xz_multiplier,
            y_multiplier,
            xz_factor,
            y_factor,
            smear_scale_multiplier,
            max_value,
        }
    }

    pub fn compute(&self, block_x: i32, block_y: i32, block_z: i32) -> f64 {
        let limit_x = block_x as f64 * self.xz_multiplier;
        let limit_y = block_y as f64 * self.y_multiplier;
        let limit_z = block_z as f64 * self.xz_multiplier;
        let main_x = limit_x / self.xz_factor;
        let main_y = limit_y / self.y_factor;
        let main_z = limit_z / self.xz_factor;
        let limit_smear = self.y_multiplier * self.smear_scale_multiplier;
        let main_smear = limit_smear / self.y_factor;
        let mut blend_min = 0.0;
        let mut blend_max = 0.0;
        let mut main_noise_value = 0.0;
        let mut pow = 1.0;
        for i in 0..8 {
            if let Some(noise) = self.main_noise.get_octave_noise(i) {
                main_noise_value += noise.noise_with_y_scale(
                    PerlinNoise::wrap(main_x * pow),
                    PerlinNoise::wrap(main_y * pow),
                    PerlinNoise::wrap(main_z * pow),
                    main_smear * pow,
                    main_y * pow,
                ) / pow;
            }
            pow /= 2.0;
        }
        let factor = (main_noise_value / 10.0 + 1.0) / 2.0;
        let is_max = factor >= 1.0;
        let is_min = factor <= 0.0;
        let mut pow = 1.0;
        for i in 0..16 {
            let wx = PerlinNoise::wrap(limit_x * pow);
            let wy = PerlinNoise::wrap(limit_y * pow);
            let wz = PerlinNoise::wrap(limit_z * pow);
            let y_scale_pow = limit_smear * pow;
            if !is_max {
                if let Some(min_noise) = self.min_limit_noise.get_octave_noise(i) {
                    blend_min += min_noise.noise_with_y_scale(wx, wy, wz, y_scale_pow, limit_y * pow) / pow;
                }
            }
            if !is_min {
                if let Some(max_noise) = self.max_limit_noise.get_octave_noise(i) {
                    blend_max += max_noise.noise_with_y_scale(wx, wy, wz, y_scale_pow, limit_y * pow) / pow;
                }
            }
            pow /= 2.0;
        }
        mth::clamped_lerp(factor, blend_min / 512.0, blend_max / 512.0) / 128.0
    }

    #[allow(dead_code)]
    pub fn max_value(&self) -> f64 {
        self.max_value
    }
}

/// `SimplexNoise` (2D evaluation is enough for biome temperature noise).
pub struct SimplexNoise {
    p: [u8; 256],
    pub xo: f64,
    pub yo: f64,
    pub zo: f64,
}

impl SimplexNoise {
    pub fn new(random: &mut Rng) -> Self {
        let xo = random.next_double() * 256.0;
        let yo = random.next_double() * 256.0;
        let zo = random.next_double() * 256.0;
        let mut p = [0u8; 256];
        for (i, slot) in p.iter_mut().enumerate() {
            *slot = i as u8;
        }
        for ix in 0..256 {
            let offset = random.next_int_bound(256 - ix as i32) as usize;
            p.swap(ix, ix + offset);
        }
        SimplexNoise { p, xo, yo, zo }
    }

    #[inline]
    fn p(&self, x: i32) -> i32 {
        self.p[(x & 0xFF) as usize] as i32
    }

    fn get_corner_noise_3d(&self, index: usize, x: f64, y: f64, z: f64, base: f64) -> f64 {
        let mut t0 = base - x * x - y * y - z * z;
        if t0 < 0.0 {
            0.0
        } else {
            t0 *= t0;
            let g = GRADIENT[index];
            t0 * t0 * (g[0] as f64 * x + g[1] as f64 * y + g[2] as f64 * z)
        }
    }

    pub fn get_value(&self, xin: f64, yin: f64) -> f64 {
        let sqrt_3 = 3.0f64.sqrt();
        let f2 = 0.5 * (sqrt_3 - 1.0);
        let g2 = (3.0 - sqrt_3) / 6.0;
        let s = (xin + yin) * f2;
        let i = mth::floor(xin + s);
        let j = mth::floor(yin + s);
        let t = (i + j) as f64 * g2;
        let x0 = xin - (i as f64 - t);
        let y0 = yin - (j as f64 - t);
        let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
        let x1 = x0 - i1 as f64 + g2;
        let y1 = y0 - j1 as f64 + g2;
        let x2 = x0 - 1.0 + 2.0 * g2;
        let y2 = y0 - 1.0 + 2.0 * g2;
        let ii = i & 0xFF;
        let jj = j & 0xFF;
        let gi0 = self.p(ii + self.p(jj)) % 12;
        let gi1 = self.p(ii + i1 + self.p(jj + j1)) % 12;
        let gi2 = self.p(ii + 1 + self.p(jj + 1)) % 12;
        let n0 = self.get_corner_noise_3d(gi0 as usize, x0, y0, 0.0, 0.5);
        let n1 = self.get_corner_noise_3d(gi1 as usize, x1, y1, 0.0, 0.5);
        let n2 = self.get_corner_noise_3d(gi2 as usize, x2, y2, 0.0, 0.5);
        70.0 * (n0 + n1 + n2)
    }
}

/// `PerlinSimplexNoise` (2D only).
pub struct PerlinSimplexNoise {
    noise_levels: Vec<Option<SimplexNoise>>,
    highest_freq_value_factor: f64,
    highest_freq_input_factor: f64,
}

impl PerlinSimplexNoise {
    pub fn new(random: &mut Rng, octave_set: &[i32]) -> Self {
        let sorted: Vec<i32> = {
            let mut v = octave_set.to_vec();
            v.sort_unstable();
            v.dedup();
            v
        };
        let low_freq_octaves = -sorted[0];
        let high_freq_octaves = *sorted.last().unwrap();
        let octaves = low_freq_octaves + high_freq_octaves + 1;
        let mut noise_levels: Vec<Option<SimplexNoise>> = (0..octaves).map(|_| None).collect();
        let zero_octave = SimplexNoise::new(random);
        let zero_octave_index = high_freq_octaves;
        if zero_octave_index >= 0 && zero_octave_index < octaves && sorted.contains(&0) {
            noise_levels[zero_octave_index as usize] = Some(zero_octave);
        }
        for i in (zero_octave_index + 1)..octaves {
            if i >= 0 && sorted.contains(&(zero_octave_index - i)) {
                noise_levels[i as usize] = Some(SimplexNoise::new(random));
            } else {
                random.consume_count(262);
            }
        }
        if high_freq_octaves > 0 {
            let zero = noise_levels[zero_octave_index as usize].as_ref().unwrap();
            let positive_octave_seed = (zero.get_value(zero.xo, zero.yo) * (9.223372E18f32 as f64)) as i64;
            let mut high_freq_random = Rng::legacy(positive_octave_seed);
            for i in (0..zero_octave_index).rev() {
                if i < octaves && sorted.contains(&(zero_octave_index - i)) {
                    noise_levels[i as usize] = Some(SimplexNoise::new(&mut high_freq_random));
                } else {
                    high_freq_random.consume_count(262);
                }
            }
        }
        let highest_freq_input_factor = 2.0f64.powi(high_freq_octaves);
        let highest_freq_value_factor = 1.0 / (2.0f64.powi(octaves) - 1.0);
        PerlinSimplexNoise {
            noise_levels,
            highest_freq_value_factor,
            highest_freq_input_factor,
        }
    }

    pub fn get_value(&self, x: f64, y: f64, use_noise_start: bool) -> f64 {
        let mut value = 0.0;
        let mut factor = self.highest_freq_input_factor;
        let mut value_factor = self.highest_freq_value_factor;
        for noise_level in &self.noise_levels {
            if let Some(noise) = noise_level {
                value += noise.get_value(
                    x * factor + if use_noise_start { noise.xo } else { 0.0 },
                    y * factor + if use_noise_start { noise.yo } else { 0.0 },
                ) * value_factor;
            }
            factor /= 2.0;
            value_factor *= 2.0;
        }
        value
    }
}
