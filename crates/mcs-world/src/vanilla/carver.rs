//! Port of vanilla cave/canyon carvers (`WorldCarver`, `CaveWorldCarver`, `CanyonWorldCarver`).

use std::collections::HashSet;
use std::sync::OnceLock;

use serde_json::Value;

use super::biome::{BiomeTable, ClimateSampler};
use super::gen_chunk::GenChunk;
use super::mth;
use super::noise_chunk::{Ctx, NoiseChunk};
use super::random::Rng;
use super::surface::{RuleSource, SurfaceSystem, VerticalAnchor};
use crate::chunk::ChunkPos;
use crate::vanilla_assets;

const CARVER_REPLACEABLES_TXT: &str = include_str!("../../assets/vanilla/carver_replaceables.txt");

pub const MIN_GEN_Y: i32 = -64;
pub const GEN_DEPTH: i32 = 384;

fn replaceables() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| CARVER_REPLACEABLES_TXT.lines().filter(|l| !l.trim().is_empty()).collect())
}

fn block_id(name: &str) -> u16 {
    mcs_data::default_state(name).unwrap_or_else(|| panic!("missing block {name}"))
}

#[derive(Clone, Debug)]
enum FloatProvider {
    Constant(f32),
    Uniform { min: f32, max: f32 },
    Trapezoid { min: f32, max: f32, plateau: f32 },
}

impl FloatProvider {
    fn parse(v: &Value) -> Self {
        if let Some(f) = v.as_f64() {
            return FloatProvider::Constant(f as f32);
        }
        let ty = v["type"].as_str().unwrap_or("minecraft:constant");
        let ty = ty.strip_prefix("minecraft:").unwrap_or(ty);
        match ty {
            "constant" => FloatProvider::Constant(v["value"].as_f64().unwrap() as f32),
            "uniform" => FloatProvider::Uniform {
                min: v["min_inclusive"].as_f64().unwrap() as f32,
                max: v["max_exclusive"].as_f64().unwrap() as f32,
            },
            "trapezoid" => FloatProvider::Trapezoid {
                min: v["min"].as_f64().unwrap() as f32,
                max: v["max"].as_f64().unwrap() as f32,
                plateau: v["plateau"].as_f64().unwrap() as f32,
            },
            other => panic!("unsupported float provider {other}"),
        }
    }

    fn sample(&self, random: &mut Rng) -> f32 {
        match *self {
            FloatProvider::Constant(v) => v,
            FloatProvider::Uniform { min, max } => mth::random_between(random, min, max),
            FloatProvider::Trapezoid { min, max, plateau } => {
                let range = max - min;
                let plateau_start = (range - plateau) / 2.0f32;
                let plateau_end = range - plateau_start;
                min + random.next_float() * plateau_end + random.next_float() * plateau_start
            }
        }
    }
}

#[derive(Clone, Debug)]
enum HeightProvider {
    Uniform { min: VerticalAnchor, max: VerticalAnchor },
    Constant(VerticalAnchor),
}

impl HeightProvider {
    fn parse(v: &Value) -> Self {
        let ty = v.get("type").and_then(|t| t.as_str());
        match ty.map(|t| t.strip_prefix("minecraft:").unwrap_or(t)) {
            Some("uniform") => HeightProvider::Uniform {
                min: VerticalAnchor::parse_anchor(&v["min_inclusive"]),
                max: VerticalAnchor::parse_anchor(&v["max_inclusive"]),
            },
            Some("constant") => HeightProvider::Constant(VerticalAnchor::parse_anchor(&v["value"])),
            None => HeightProvider::Constant(VerticalAnchor::parse_anchor(v)),
            Some(other) => panic!("unsupported height provider {other}"),
        }
    }

    fn sample(&self, random: &mut Rng) -> i32 {
        match self {
            HeightProvider::Constant(a) => a.resolve_y(MIN_GEN_Y, GEN_DEPTH),
            HeightProvider::Uniform { min, max } => {
                let min = min.resolve_y(MIN_GEN_Y, GEN_DEPTH);
                let max = max.resolve_y(MIN_GEN_Y, GEN_DEPTH);
                if min > max {
                    min
                } else {
                    mth::random_between_inclusive(random, min, max)
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
struct CarverBaseConfig {
    probability: f32,
    y: HeightProvider,
    y_scale: FloatProvider,
    lava_level: VerticalAnchor,
}

impl CarverBaseConfig {
    fn parse(v: &Value) -> Self {
        CarverBaseConfig {
            probability: v["probability"].as_f64().unwrap() as f32,
            y: HeightProvider::parse(&v["y"]),
            y_scale: FloatProvider::parse(&v["yScale"]),
            lava_level: VerticalAnchor::parse_anchor(&v["lava_level"]),
        }
    }
}

#[derive(Clone, Debug)]
struct CaveConfig {
    base: CarverBaseConfig,
    horizontal_radius_multiplier: FloatProvider,
    vertical_radius_multiplier: FloatProvider,
    floor_level: FloatProvider,
}

impl CaveConfig {
    fn parse(root: &Value) -> Self {
        let config = &root["config"];
        CaveConfig {
            base: CarverBaseConfig::parse(config),
            horizontal_radius_multiplier: FloatProvider::parse(&config["horizontal_radius_multiplier"]),
            vertical_radius_multiplier: FloatProvider::parse(&config["vertical_radius_multiplier"]),
            floor_level: FloatProvider::parse(&config["floor_level"]),
        }
    }
}

#[derive(Clone, Debug)]
struct CanyonShape {
    distance_factor: FloatProvider,
    thickness: FloatProvider,
    width_smoothness: i32,
    horizontal_radius_factor: FloatProvider,
    vertical_radius_default_factor: f32,
    vertical_radius_center_factor: f32,
}

#[derive(Clone, Debug)]
struct CanyonConfig {
    base: CarverBaseConfig,
    vertical_rotation: FloatProvider,
    shape: CanyonShape,
}

impl CanyonConfig {
    fn parse(root: &Value) -> Self {
        let config = &root["config"];
        let shape = &config["shape"];
        CanyonConfig {
            base: CarverBaseConfig::parse(config),
            vertical_rotation: FloatProvider::parse(&config["vertical_rotation"]),
            shape: CanyonShape {
                distance_factor: FloatProvider::parse(&shape["distance_factor"]),
                thickness: FloatProvider::parse(&shape["thickness"]),
                width_smoothness: shape["width_smoothness"].as_i64().unwrap() as i32,
                horizontal_radius_factor: FloatProvider::parse(&shape["horizontal_radius_factor"]),
                vertical_radius_default_factor: shape["vertical_radius_default_factor"].as_f64().unwrap() as f32,
                vertical_radius_center_factor: shape["vertical_radius_center_factor"].as_f64().unwrap() as f32,
            },
        }
    }
}

pub struct Carvers {
    cave: CaveConfig,
    cave_extra: CaveConfig,
    canyon: CanyonConfig,
}

struct CarvingMask {
    bits: Vec<u64>,
    min_y: i32,
}

impl CarvingMask {
    fn new(height: i32, min_y: i32) -> Self {
        CarvingMask {
            bits: vec![0; ((256 * height) as usize).div_ceil(64)],
            min_y,
        }
    }

    #[inline]
    fn index(x: i32, y: i32, z: i32, min_y: i32) -> usize {
        ((x & 15) | ((z & 15) << 4) | ((y - min_y) << 8)) as usize
    }

    fn get(&self, x: i32, y: i32, z: i32) -> bool {
        let idx = Self::index(x, y, z, self.min_y);
        (self.bits[idx >> 6] >> (idx & 63)) & 1 != 0
    }

    fn set(&mut self, x: i32, y: i32, z: i32) {
        let idx = Self::index(x, y, z, self.min_y);
        self.bits[idx >> 6] |= 1u64 << (idx & 63);
    }
}

enum Skip<'b> {
    Cave { floor_level: f64 },
    Canyon { width_factors: &'b [f32] },
}

struct CarveEnv<'a, 'g, 's> {
    chunk: &'a mut GenChunk,
    noise_chunk: &'a mut NoiseChunk<'g>,
    sampler: &'a ClimateSampler<'s>,
    surface: &'a SurfaceSystem,
    rule: &'a RuleSource,
    zoom_seed: i64,
    mask: CarvingMask,
}

impl<'a, 'g, 's> CarveEnv<'a, 'g, 's> {
    fn should_skip(&self, skip: &Skip, xd: f64, yd: f64, zd: f64, world_y: i32) -> bool {
        match *skip {
            Skip::Cave { floor_level } => yd <= floor_level || xd * xd + yd * yd + zd * zd >= 1.0,
            Skip::Canyon { width_factors } => {
                let y_index = (world_y - self.chunk.min_y) as usize;
                (xd * xd + zd * zd) * width_factors[y_index - 1] as f64 + yd * yd / 6.0 >= 1.0
            }
        }
    }

    fn is_replaceable(&self, state: u16) -> bool {
        replaceables().contains(mcs_data::block_name(state))
    }

    fn get_carve_state(&mut self, base: &CarverBaseConfig, block_x: i32, block_y: i32, block_z: i32) -> Option<u16> {
        if block_y <= base.lava_level.resolve_y(MIN_GEN_Y, GEN_DEPTH) {
            return Some(block_id("lava"));
        }
        let state = self
            .noise_chunk
            .compute_aquifer_substance(Ctx::single(block_x, block_y, block_z), 0.0);
        state
    }

    #[allow(clippy::too_many_arguments)]
    fn carve_block(
        &mut self,
        base: &CarverBaseConfig,
        block_x: i32,
        block_y: i32,
        block_z: i32,
        lx: i32,
        lz: i32,
        has_grass: &mut bool,
    ) -> bool {
        let block_state = self.chunk.get_block(lx, block_y, lz);
        let name = mcs_data::block_name(block_state);
        if name == "grass_block" || name == "mycelium" {
            *has_grass = true;
        }
        if !self.is_replaceable(block_state) {
            return false;
        }
        let Some(state) = self.get_carve_state(base, block_x, block_y, block_z) else {
            return false;
        };
        self.chunk.set_block(lx, block_y, lz, state);
        if *has_grass {
            let below_y = block_y - 1;
            if self.chunk.in_bounds(below_y)
                && mcs_data::block_name(self.chunk.get_block(lx, below_y, lz)) == "dirt"
            {
                let state_fluid = {
                    let n = mcs_data::block_name(state);
                    n == "water" || n == "lava"
                };
                let top = self.surface.top_material(
                    self.rule,
                    self.chunk,
                    self.noise_chunk,
                    self.sampler,
                    self.zoom_seed,
                    block_x,
                    below_y,
                    block_z,
                    state_fluid,
                );
                if let Some(top) = top {
                    self.chunk.set_block(lx, below_y, lz, top);
                }
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn carve_ellipsoid(
        &mut self,
        base: &CarverBaseConfig,
        x: f64,
        y: f64,
        z: f64,
        horizontal_radius: f64,
        vertical_radius: f64,
        skip: &Skip,
    ) -> bool {
        let chunk_pos = self.chunk.pos;
        let center_x = (chunk_pos.x << 4) as f64 + 8.0;
        let center_z = (chunk_pos.z << 4) as f64 + 8.0;
        let max_delta = 16.0 + horizontal_radius * 2.0;
        if (x - center_x).abs() > max_delta || (z - center_z).abs() > max_delta {
            return false;
        }
        let chunk_min_x = chunk_pos.x << 4;
        let chunk_min_z = chunk_pos.z << 4;
        let min_x_index = (mth::floor(x - horizontal_radius) - chunk_min_x - 1).max(0);
        let max_x_index = (mth::floor(x + horizontal_radius) - chunk_min_x).min(15);
        let min_y = (mth::floor(y - vertical_radius) - 1).max(MIN_GEN_Y + 1);
        let protected_blocks_on_top = 7;
        let max_y = (mth::floor(y + vertical_radius) + 1).min(MIN_GEN_Y + GEN_DEPTH - 1 - protected_blocks_on_top);
        let min_z_index = (mth::floor(z - horizontal_radius) - chunk_min_z - 1).max(0);
        let max_z_index = (mth::floor(z + horizontal_radius) - chunk_min_z).min(15);
        let mut carved = false;
        for x_index in min_x_index..=max_x_index {
            let world_x = chunk_pos.x * 16 + x_index;
            let xd = (world_x as f64 + 0.5 - x) / horizontal_radius;
            for z_index in min_z_index..=max_z_index {
                let world_z = chunk_pos.z * 16 + z_index;
                let zd = (world_z as f64 + 0.5 - z) / horizontal_radius;
                if xd * xd + zd * zd >= 1.0 {
                    continue;
                }
                let mut has_grass = false;
                let mut world_y = max_y;
                while world_y > min_y {
                    let yd = (world_y as f64 - 0.5 - y) / vertical_radius;
                    if !self.should_skip(skip, xd, yd, zd, world_y) && !self.mask.get(x_index, world_y, z_index) {
                        self.mask.set(x_index, world_y, z_index);
                        if self.carve_block(base, world_x, world_y, world_z, x_index, z_index, &mut has_grass) {
                            carved = true;
                        }
                    }
                    world_y -= 1;
                }
            }
        }
        carved
    }

    fn can_reach(chunk_pos: ChunkPos, x: f64, z: f64, current_step: i32, total_steps: i32, thickness: f32) -> bool {
        let x_mid = (chunk_pos.x as f64 * 16.0) + 8.0;
        let z_mid = (chunk_pos.z as f64 * 16.0) + 8.0;
        let xd = x - x_mid;
        let zd = z - z_mid;
        let remaining = (total_steps - current_step) as f64;
        let rr = (thickness + 2.0f32 + 16.0f32) as f64;
        xd * xd + zd * zd - remaining * remaining <= rr * rr
    }
}

impl Carvers {
    pub fn load() -> Self {
        let get = |name: &str| {
            vanilla_assets::CARVERS
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, text)| serde_json::from_str::<Value>(text).expect("carver json"))
                .unwrap_or_else(|| panic!("missing carver asset {name}"))
        };
        Carvers {
            cave: CaveConfig::parse(&get("cave")),
            cave_extra: CaveConfig::parse(&get("cave_extra_underground")),
            canyon: CanyonConfig::parse(&get("canyon")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_carvers(
        &self,
        world_seed: i64,
        chunk: &mut GenChunk,
        noise_chunk: &mut NoiseChunk,
        sampler: &ClimateSampler,
        rule: &RuleSource,
        surface: &SurfaceSystem,
        zoom_seed: i64,
        table: &BiomeTable,
    ) {
        let mut random = Rng::legacy(0);
        let mask_height = chunk.height;
        let mask_min_y = chunk.min_y;
        let target_pos = chunk.pos;
        let mut env = CarveEnv {
            chunk,
            noise_chunk,
            sampler,
            surface,
            rule,
            zoom_seed,
            mask: CarvingMask::new(mask_height, mask_min_y),
        };
        for dx in -8..=8 {
            for dz in -8..=8 {
                let source_pos = ChunkPos::new(target_pos.x + dx, target_pos.z + dz);
                let qx = (source_pos.x << 4) >> 2;
                let qz = (source_pos.z << 4) >> 2;
                let biome_idx = sampler.noise_biome(qx, 0, qz);
                let carvers = table.biomes[biome_idx].carvers.clone();
                for (index, carver_id) in carvers.iter().enumerate() {
                    let seed = world_seed.wrapping_add(index as i64);
                    random.set_large_feature_seed(seed, source_pos.x, source_pos.z);
                    let is_start = match *carver_id {
                        super::biome::CARVER_CAVE => random.next_float() <= self.cave.base.probability,
                        super::biome::CARVER_CAVE_EXTRA_UNDERGROUND => {
                            random.next_float() <= self.cave_extra.base.probability
                        }
                        super::biome::CARVER_CANYON => random.next_float() <= self.canyon.base.probability,
                        _ => false,
                    };
                    if !is_start {
                        continue;
                    }
                    match *carver_id {
                        super::biome::CARVER_CAVE => self.carve_cave(&mut env, &self.cave, &mut random, source_pos),
                        super::biome::CARVER_CAVE_EXTRA_UNDERGROUND => {
                            self.carve_cave(&mut env, &self.cave_extra, &mut random, source_pos)
                        }
                        super::biome::CARVER_CANYON => self.carve_canyon(&mut env, &self.canyon, &mut random, source_pos),
                        _ => {}
                    }
                }
            }
        }
    }

    fn carve_cave(&self, env: &mut CarveEnv, config: &CaveConfig, random: &mut Rng, source_pos: ChunkPos) {
        let max_distance = (4 * 2 - 1) << 4;
        let a = random.next_int_bound(15) + 1;
        let b = random.next_int_bound(a) + 1;
        let cave_count = random.next_int_bound(b);
        for _ in 0..cave_count {
            let x = (source_pos.x * 16 + random.next_int_bound(16)) as f64;
            let y = config.base.y.sample(random) as f64;
            let z = (source_pos.z * 16 + random.next_int_bound(16)) as f64;
            let horizontal_radius_multiplier = config.horizontal_radius_multiplier.sample(random) as f64;
            let vertical_radius_multiplier = config.vertical_radius_multiplier.sample(random) as f64;
            let floor_level = config.floor_level.sample(random) as f64;
            let skip = Skip::Cave { floor_level };
            let mut tunnels = 1;
            if random.next_int_bound(4) == 0 {
                let y_scale = config.base.y_scale.sample(random) as f64;
                let thickness = 1.0f32 + random.next_float() * 6.0f32;
                let horizontal_radius = 1.5 + (mth::sin(((std::f64::consts::PI / 2.0) as f32) as f64) * thickness) as f64;
                let vertical_radius = horizontal_radius * y_scale;
                env.carve_ellipsoid(
                    &config.base,
                    x + 1.0,
                    y,
                    z,
                    horizontal_radius,
                    vertical_radius,
                    &skip,
                );
                tunnels += random.next_int_bound(4);
            }
            for _ in 0..tunnels {
                let horizontal_rotation = random.next_float() * ((std::f64::consts::PI * 2.0) as f32);
                let vertical_rotation = (random.next_float() - 0.5f32) / 4.0f32;
                let thickness = {
                    let mut t = random.next_float() * 2.0f32 + random.next_float();
                    if random.next_int_bound(10) == 0 {
                        t *= random.next_float() * random.next_float() * 3.0f32 + 1.0f32;
                    }
                    t
                };
                let distance = max_distance - random.next_int_bound(max_distance / 4);
                let tunnel_seed = random.next_long();
                Self::create_cave_tunnel(
                    env,
                    config,
                    tunnel_seed,
                    x,
                    y,
                    z,
                    horizontal_radius_multiplier,
                    vertical_radius_multiplier,
                    thickness,
                    horizontal_rotation,
                    vertical_rotation,
                    0,
                    distance,
                    1.0,
                    &skip,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_cave_tunnel(
        env: &mut CarveEnv,
        config: &CaveConfig,
        tunnel_seed: i64,
        mut x: f64,
        mut y: f64,
        mut z: f64,
        horizontal_radius_multiplier: f64,
        vertical_radius_multiplier: f64,
        thickness: f32,
        mut horizontal_rotation: f32,
        mut vertical_rotation: f32,
        step: i32,
        dist: i32,
        y_scale: f64,
        skip: &Skip,
    ) {
        let mut random = Rng::legacy(tunnel_seed);
        let split_point = random.next_int_bound(dist / 2) + dist / 4;
        let steep = random.next_int_bound(6) == 0;
        let mut y_rota = 0.0f32;
        let mut x_rota = 0.0f32;
        let mut current_step = step;
        while current_step < dist {
            let arg = (std::f32::consts::PI * current_step as f32) / dist as f32;
            let horizontal_radius = 1.5 + (mth::sin(arg as f64) * thickness) as f64;
            let vertical_radius = horizontal_radius * y_scale;
            let cos_x = mth::cos(vertical_rotation as f64);
            x += (mth::cos(horizontal_rotation as f64) * cos_x) as f64;
            y += mth::sin(vertical_rotation as f64) as f64;
            z += (mth::sin(horizontal_rotation as f64) * cos_x) as f64;
            vertical_rotation *= if steep { 0.92f32 } else { 0.7f32 };
            vertical_rotation += x_rota * 0.1f32;
            horizontal_rotation += y_rota * 0.1f32;
            x_rota *= 0.9f32;
            y_rota *= 0.75f32;
            x_rota += (random.next_float() - random.next_float()) * random.next_float() * 2.0f32;
            y_rota += (random.next_float() - random.next_float()) * random.next_float() * 4.0f32;
            if current_step == split_point && thickness > 1.0f32 {
                let seed1 = random.next_long();
                let th1 = random.next_float() * 0.5f32 + 0.5f32;
                let hrot1 = horizontal_rotation - ((std::f64::consts::PI / 2.0) as f32);
                let vrot1 = vertical_rotation / 3.0f32;
                Self::create_cave_tunnel(
                    env,
                    config,
                    seed1,
                    x,
                    y,
                    z,
                    horizontal_radius_multiplier,
                    vertical_radius_multiplier,
                    th1,
                    hrot1,
                    vrot1,
                    current_step,
                    dist,
                    1.0,
                    skip,
                );
                let seed2 = random.next_long();
                let th2 = random.next_float() * 0.5f32 + 0.5f32;
                let hrot2 = horizontal_rotation + ((std::f64::consts::PI / 2.0) as f32);
                let vrot2 = vertical_rotation / 3.0f32;
                Self::create_cave_tunnel(
                    env,
                    config,
                    seed2,
                    x,
                    y,
                    z,
                    horizontal_radius_multiplier,
                    vertical_radius_multiplier,
                    th2,
                    hrot2,
                    vrot2,
                    current_step,
                    dist,
                    1.0,
                    skip,
                );
                return;
            }
            if random.next_int_bound(4) != 0 {
                if !CarveEnv::can_reach(env.chunk.pos, x, z, current_step, dist, thickness) {
                    return;
                }
                env.carve_ellipsoid(
                    &config.base,
                    x,
                    y,
                    z,
                    horizontal_radius * horizontal_radius_multiplier,
                    vertical_radius * vertical_radius_multiplier,
                    skip,
                );
            }
            current_step += 1;
        }
    }

    fn carve_canyon(&self, env: &mut CarveEnv, config: &CanyonConfig, random: &mut Rng, source_pos: ChunkPos) {
        let max_distance = (4 * 2 - 1) * 16;
        let x = (source_pos.x * 16 + random.next_int_bound(16)) as f64;
        let y = config.base.y.sample(random) as f64;
        let z = (source_pos.z * 16 + random.next_int_bound(16)) as f64;
        let horizontal_rotation = random.next_float() * ((std::f64::consts::PI * 2.0) as f32);
        let vertical_rotation = config.vertical_rotation.sample(random);
        let y_scale = config.base.y_scale.sample(random) as f64;
        let thickness = config.shape.thickness.sample(random);
        let distance = (max_distance as f32 * config.shape.distance_factor.sample(random)) as i32;
        let tunnel_seed = random.next_long();
        Self::do_carve_canyon(
            env,
            config,
            tunnel_seed,
            x,
            y,
            z,
            thickness,
            horizontal_rotation,
            vertical_rotation,
            0,
            distance,
            y_scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn do_carve_canyon(
        env: &mut CarveEnv,
        config: &CanyonConfig,
        tunnel_seed: i64,
        mut x: f64,
        mut y: f64,
        mut z: f64,
        thickness: f32,
        mut horizontal_rotation: f32,
        mut vertical_rotation: f32,
        step: i32,
        distance: i32,
        y_scale: f64,
    ) {
        let mut random = Rng::legacy(tunnel_seed);
        let depth = env.chunk.height;
        let mut width_factor_per_height = vec![0.0f32; depth as usize];
        let mut width_factor = 1.0f32;
        for y_index in 0..depth {
            if y_index == 0 || random.next_int_bound(config.shape.width_smoothness) == 0 {
                width_factor = 1.0f32 + random.next_float() * random.next_float();
            }
            width_factor_per_height[y_index as usize] = width_factor * width_factor;
        }
        let mut y_rota = 0.0f32;
        let mut x_rota = 0.0f32;
        let mut current_step = step;
        while current_step < distance {
            let arg = (current_step as f32 * std::f32::consts::PI) / distance as f32;
            let mut horizontal_radius = 1.5 + (mth::sin(arg as f64) * thickness) as f64;
            let mut vertical_radius = horizontal_radius * y_scale;
            horizontal_radius *= config.shape.horizontal_radius_factor.sample(&mut random) as f64;
            let vertical_multiplier = 1.0f32
                - (0.5f32 - (current_step as f32 / distance as f32)).abs() * 2.0f32;
            let factor = config.shape.vertical_radius_default_factor
                + config.shape.vertical_radius_center_factor * vertical_multiplier;
            vertical_radius = (factor as f64)
                * vertical_radius
                * (mth::random_between(&mut random, 0.75f32, 1.0f32) as f64);
            let xc = mth::cos(vertical_rotation as f64);
            let xs = mth::sin(vertical_rotation as f64);
            x += (mth::cos(horizontal_rotation as f64) * xc) as f64;
            y += xs as f64;
            z += (mth::sin(horizontal_rotation as f64) * xc) as f64;
            vertical_rotation *= 0.7f32;
            vertical_rotation += x_rota * 0.05f32;
            horizontal_rotation += y_rota * 0.05f32;
            x_rota *= 0.8f32;
            y_rota *= 0.5f32;
            x_rota += (random.next_float() - random.next_float()) * random.next_float() * 2.0f32;
            y_rota += (random.next_float() - random.next_float()) * random.next_float() * 4.0f32;
            if random.next_int_bound(4) != 0 {
                if !CarveEnv::can_reach(env.chunk.pos, x, z, current_step, distance, thickness) {
                    return;
                }
                let skip = Skip::Canyon {
                    width_factors: &width_factor_per_height,
                };
                env.carve_ellipsoid(
                    &config.base,
                    x,
                    y,
                    z,
                    horizontal_radius,
                    vertical_radius,
                    &skip,
                );
            }
            current_step += 1;
        }
    }
}


