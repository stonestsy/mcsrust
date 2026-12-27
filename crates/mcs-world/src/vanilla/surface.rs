//! Port of vanilla `SurfaceSystem` / `SurfaceRules` and the serialized overworld surface rule.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use super::biome::{BiomeTable, ClimateSampler};
use super::density::noise_parameters;
use super::gen_chunk::GenChunk;
use super::mth;
use super::noise::NormalNoise;
use super::noise_chunk::NoiseChunk;
use super::random::{PosFactory, Rng};

const WAY_BELOW_MIN_Y: i32 = -32512;

#[derive(Clone, Copy, Debug)]
pub enum VerticalAnchor {
    Absolute(i32),
    AboveBottom(i32),
    BelowTop(i32),
}

impl VerticalAnchor {
    pub fn parse_anchor(v: &Value) -> Self {
        Self::parse(v)
    }

    fn parse(v: &Value) -> Self {
        if let Some(a) = v.get("absolute").and_then(|x| x.as_i64()) {
            VerticalAnchor::Absolute(a as i32)
        } else if let Some(a) = v.get("above_bottom").and_then(|x| x.as_i64()) {
            VerticalAnchor::AboveBottom(a as i32)
        } else if let Some(a) = v.get("below_top").and_then(|x| x.as_i64()) {
            VerticalAnchor::BelowTop(a as i32)
        } else {
            panic!("invalid vertical anchor {v}")
        }
    }

    pub fn resolve_y(&self, min_gen_y: i32, gen_depth: i32) -> i32 {
        match *self {
            VerticalAnchor::Absolute(y) => y,
            VerticalAnchor::AboveBottom(offset) => min_gen_y + offset,
            VerticalAnchor::BelowTop(offset) => gen_depth - 1 + min_gen_y - offset,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ConditionSource {
    AbovePreliminarySurface,
    Biome(Vec<usize>),
    Hole,
    NoiseThreshold { noise: String, min_threshold: f64, max_threshold: f64 },
    Not(Box<ConditionSource>),
    Steep,
    StoneDepth { offset: i32, add_surface_depth: bool, secondary_depth_range: i32, ceiling: bool },
    Temperature,
    VerticalGradient {
        random_name: String,
        true_at_and_below: VerticalAnchor,
        false_at_and_above: VerticalAnchor,
    },
    Water { offset: i32, surface_depth_multiplier: i32, add_stone_depth: bool },
    YAbove { anchor: VerticalAnchor, surface_depth_multiplier: i32, add_stone_depth: bool },
}

#[derive(Clone, Debug)]
pub enum RuleSource {
    Block(u16),
    Bandlands,
    Sequence(Vec<RuleSource>),
    Condition { if_true: ConditionSource, then_run: Box<RuleSource> },
}

fn parse_block_state(v: &Value) -> u16 {
    let name = v["Name"].as_str().expect("block state name");
    if let Some(props) = v.get("Properties").and_then(|p| p.as_object()) {
        let pairs: Vec<(&str, &str)> = props
            .iter()
            .map(|(k, val)| (k.as_str(), val.as_str().expect("property value")))
            .collect();
        mcs_data::state_by_property_pairs(name, &pairs)
            .unwrap_or_else(|| panic!("unknown block state {name} {pairs:?}"))
    } else {
        mcs_data::default_state(name).unwrap_or_else(|| panic!("unknown block state {name}"))
    }
}

fn parse_condition(v: &Value, table: &BiomeTable, noise_names: &mut Vec<String>) -> ConditionSource {
    let ty = v["type"].as_str().expect("condition type");
    let ty = ty.strip_prefix("minecraft:").unwrap_or(ty);
    match ty {
        "above_preliminary_surface" => ConditionSource::AbovePreliminarySurface,
        "biome" => {
            let biomes = v["biome_is"]
                .as_array()
                .expect("biome_is")
                .iter()
                .map(|b| {
                    let key = b.as_str().unwrap();
                    table.id_of(key).unwrap_or_else(|| panic!("unknown surface biome {key}"))
                })
                .collect();
            ConditionSource::Biome(biomes)
        }
        "hole" => ConditionSource::Hole,
        "noise_threshold" => {
            let noise = v["noise"].as_str().unwrap().to_string();
            noise_names.push(noise.clone());
            ConditionSource::NoiseThreshold {
                noise,
                min_threshold: v["min_threshold"].as_f64().unwrap(),
                max_threshold: v["max_threshold"].as_f64().unwrap(),
            }
        }
        "not" => ConditionSource::Not(Box::new(parse_condition(&v["invert"], table, noise_names))),
        "steep" => ConditionSource::Steep,
        "stone_depth" => ConditionSource::StoneDepth {
            offset: v["offset"].as_i64().unwrap() as i32,
            add_surface_depth: v["add_surface_depth"].as_bool().unwrap(),
            secondary_depth_range: v["secondary_depth_range"].as_i64().unwrap() as i32,
            ceiling: v["surface_type"].as_str().unwrap() == "ceiling",
        },
        "temperature" => ConditionSource::Temperature,
        "vertical_gradient" => ConditionSource::VerticalGradient {
            random_name: v["random_name"].as_str().unwrap().to_string(),
            true_at_and_below: VerticalAnchor::parse(&v["true_at_and_below"]),
            false_at_and_above: VerticalAnchor::parse(&v["false_at_and_above"]),
        },
        "water" => ConditionSource::Water {
            offset: v["offset"].as_i64().unwrap() as i32,
            surface_depth_multiplier: v["surface_depth_multiplier"].as_i64().unwrap() as i32,
            add_stone_depth: v["add_stone_depth"].as_bool().unwrap(),
        },
        "y_above" => ConditionSource::YAbove {
            anchor: VerticalAnchor::parse(&v["anchor"]),
            surface_depth_multiplier: v["surface_depth_multiplier"].as_i64().unwrap() as i32,
            add_stone_depth: v["add_stone_depth"].as_bool().unwrap(),
        },
        other => panic!("unsupported surface condition {other}"),
    }
}

fn parse_rule(v: &Value, table: &BiomeTable, noise_names: &mut Vec<String>) -> RuleSource {
    let ty = v["type"].as_str().expect("rule type");
    let ty = ty.strip_prefix("minecraft:").unwrap_or(ty);
    match ty {
        "block" => RuleSource::Block(parse_block_state(&v["result_state"])),
        "bandlands" => RuleSource::Bandlands,
        "sequence" => {
            let rules = v["sequence"]
                .as_array()
                .expect("sequence")
                .iter()
                .map(|r| parse_rule(r, table, noise_names))
                .collect();
            RuleSource::Sequence(rules)
        }
        "condition" => RuleSource::Condition {
            if_true: parse_condition(&v["if_true"], table, noise_names),
            then_run: Box::new(parse_rule(&v["then_run"], table, noise_names)),
        },
        other => panic!("unsupported surface rule {other}"),
    }
}

pub fn parse_surface_rule(json: &Value, table: &BiomeTable) -> (RuleSource, Vec<String>) {
    let mut noise_names = Vec::new();
    let rule = parse_rule(json, table, &mut noise_names);
    (rule, noise_names)
}

pub struct SurfaceSystem {
    pub default_block: u16,
    pub sea_level: i32,
    clay_bands: [u16; 192],
    clay_bands_offset_noise: Arc<NormalNoise>,
    surface_noise: Arc<NormalNoise>,
    surface_secondary_noise: Arc<NormalNoise>,
    badlands_pillar_noise: Arc<NormalNoise>,
    badlands_pillar_roof_noise: Arc<NormalNoise>,
    badlands_surface_noise: Arc<NormalNoise>,
    iceberg_pillar_noise: Arc<NormalNoise>,
    iceberg_pillar_roof_noise: Arc<NormalNoise>,
    iceberg_surface_noise: Arc<NormalNoise>,
    noise_random: PosFactory,
    noises: HashMap<String, Arc<NormalNoise>>,
}

fn make_noise(random: &PosFactory, name: &str) -> NormalNoise {
    let params = noise_parameters(name);
    let mut rng = random.from_hash_of(name);
    NormalNoise::create(&mut rng, &params)
}

fn block(name: &str) -> u16 {
    mcs_data::default_state(name).unwrap_or_else(|| panic!("missing block {name}"))
}

fn is_fluid(name: &str) -> bool {
    name == "water" || name == "lava"
}

impl SurfaceSystem {
    pub fn new(random: &PosFactory, sea_level: i32, default_block: u16, rule_noise_names: &[String]) -> Self {
        let mut rng = random.from_hash_of("minecraft:clay_bands");
        let clay_bands = generate_bands(&mut rng);
        let mut noises: HashMap<String, Arc<NormalNoise>> = HashMap::new();
        for name in [
            "minecraft:surface",
            "minecraft:surface_secondary",
            "minecraft:badlands_pillar",
            "minecraft:badlands_pillar_roof",
            "minecraft:badlands_surface",
            "minecraft:iceberg_pillar",
            "minecraft:iceberg_pillar_roof",
            "minecraft:iceberg_surface",
            "minecraft:clay_bands_offset",
        ] {
            noises.insert(name.to_string(), Arc::new(make_noise(random, name)));
        }
        for name in rule_noise_names {
            noises
                .entry(name.clone())
                .or_insert_with(|| Arc::new(make_noise(random, name)));
        }
        let get = |name: &str| -> Arc<NormalNoise> {
            noises
                .get(name)
                .unwrap_or_else(|| panic!("missing surface noise {name}"))
                .clone()
        };
        let clay_bands_offset_noise = get("minecraft:clay_bands_offset");
        let surface_noise = get("minecraft:surface");
        let surface_secondary_noise = get("minecraft:surface_secondary");
        let badlands_pillar_noise = get("minecraft:badlands_pillar");
        let badlands_pillar_roof_noise = get("minecraft:badlands_pillar_roof");
        let badlands_surface_noise = get("minecraft:badlands_surface");
        let iceberg_pillar_noise = get("minecraft:iceberg_pillar");
        let iceberg_pillar_roof_noise = get("minecraft:iceberg_pillar_roof");
        let iceberg_surface_noise = get("minecraft:iceberg_surface");
        SurfaceSystem {
            default_block,
            sea_level,
            clay_bands,
            clay_bands_offset_noise,
            surface_noise,
            surface_secondary_noise,
            badlands_pillar_noise,
            badlands_pillar_roof_noise,
            badlands_surface_noise,
            iceberg_pillar_noise,
            iceberg_pillar_roof_noise,
            iceberg_surface_noise,
            noise_random: *random,
            noises,
        }
    }

    fn noise(&self, name: &str) -> &NormalNoise {
        self.noises
            .get(name)
            .unwrap_or_else(|| panic!("missing surface noise {name}"))
            .as_ref()
    }

    fn get_surface_depth(&self, block_x: i32, block_z: i32) -> i32 {
        let noise_value = self.surface_noise.get_value(block_x as f64, 0.0, block_z as f64);
        let random_value = self.noise_random.at(block_x, 0, block_z).next_double();
        (noise_value * 2.75 + 3.0 + random_value * 0.25) as i32
    }

    fn get_surface_secondary(&self, block_x: i32, block_z: i32) -> f64 {
        self.surface_secondary_noise.get_value(block_x as f64, 0.0, block_z as f64)
    }

    fn get_band(&self, world_x: i32, y: i32, world_z: i32) -> u16 {
        let v = self.clay_bands_offset_noise.get_value(world_x as f64, 0.0, world_z as f64) * 4.0;
        let offset = (v + 0.5).floor() as i32;
        let idx = (y + offset + self.clay_bands.len() as i32).rem_euclid(self.clay_bands.len() as i32);
        self.clay_bands[idx as usize]
    }

    pub fn build_surface(
        &self,
        rule: &RuleSource,
        chunk: &mut GenChunk,
        noise_chunk: &mut NoiseChunk,
        sampler: &ClimateSampler,
        zoom_seed: i64,
        table: &BiomeTable,
    ) {
        let min_block_x = chunk.pos.x << 4;
        let min_block_z = chunk.pos.z << 4;
        let min_gen_y = chunk.min_y;
        let gen_depth = chunk.height;
        let eroded_badlands = table.id_of("minecraft:eroded_badlands").unwrap();
        let frozen_ocean = table.id_of("minecraft:frozen_ocean").unwrap();
        let deep_frozen_ocean = table.id_of("minecraft:deep_frozen_ocean").unwrap();
        let mut context = RuleContext::new();
        for x in 0..16i32 {
            for z in 0..16i32 {
                let block_x = min_block_x + x;
                let block_z = min_block_z + z;
                let starting_height = chunk.get_height_wg(x, z) + 1;
                let surface_biome = sampler.biome_at(zoom_seed, block_x, starting_height, block_z);
                if surface_biome == eroded_badlands {
                    self.eroded_badlands_extension(chunk, block_x, block_z, starting_height, x, z);
                }
                let height = chunk.get_height_wg(x, z) + 1;
                context.update_xz(self, block_x, block_z);
                let mut stone_above_depth = 0i32;
                let mut water_height = i32::MIN;
                let mut next_ceiling_stone_y = i32::MAX;
                let end_y = min_gen_y;
                let mut y = height;
                while y >= end_y {
                    let old = chunk.get_block(x, y, z);
                    if mcs_data::is_air(old) {
                        stone_above_depth = 0;
                        water_height = i32::MIN;
                    } else if is_fluid(mcs_data::block_name(old)) {
                        if water_height == i32::MIN {
                            water_height = y + 1;
                        }
                    } else {
                        if next_ceiling_stone_y >= y {
                            next_ceiling_stone_y = WAY_BELOW_MIN_Y;
                            let mut lookahead_y = y - 1;
                            while lookahead_y >= end_y - 1 {
                                let next_state = chunk.get_block(x, lookahead_y, z);
                                if !is_stone(next_state) {
                                    next_ceiling_stone_y = lookahead_y + 1;
                                    break;
                                }
                                lookahead_y -= 1;
                            }
                        }
                        stone_above_depth += 1;
                        let stone_below_depth = y - next_ceiling_stone_y + 1;
                        context.update_y(
                            sampler,
                            zoom_seed,
                            stone_above_depth,
                            stone_below_depth,
                            water_height,
                            block_x,
                            y,
                            block_z,
                        );
                        if old == self.default_block {
                            let state = eval_rule(
                                rule,
                                &mut context,
                                self,
                                noise_chunk,
                                sampler,
                                zoom_seed,
                                chunk,
                                min_gen_y,
                                gen_depth,
                            );
                            if let Some(state) = state {
                                chunk.set_block_wg(x, y, z, state);
                            }
                        }
                    }
                    y -= 1;
                }
                if surface_biome == frozen_ocean || surface_biome == deep_frozen_ocean {
                    let min_surface_level = context.get_min_surface_level(noise_chunk);
                    self.frozen_ocean_extension(
                        min_surface_level,
                        surface_biome,
                        chunk,
                        block_x,
                        block_z,
                        starting_height,
                        table,
                        x,
                        z,
                    );
                }
            }
        }
    }

    fn eroded_badlands_extension(
        &self,
        chunk: &mut GenChunk,
        block_x: i32,
        block_z: i32,
        height: i32,
        lx: i32,
        lz: i32,
    ) {
        let pillar_buffer = (self.badlands_surface_noise.get_value(block_x as f64, 0.0, block_z as f64) * 8.25)
            .abs()
            .min(self.badlands_pillar_noise.get_value(block_x as f64 * 0.2, 0.0, block_z as f64 * 0.2) * 15.0);
        if pillar_buffer <= 0.0 {
            return;
        }
        let pillar_floor = (self
            .badlands_pillar_roof_noise
            .get_value(block_x as f64 * 0.75, 0.0, block_z as f64 * 0.75)
            * 1.5)
            .abs();
        let extension_top = 64.0 + (pillar_buffer * pillar_buffer * 2.5).min((pillar_floor * 50.0).ceil() + 24.0);
        let start_y = mth::floor(extension_top);
        if height <= start_y {
            let mut y = start_y;
            while y >= chunk.min_y {
                let old_state = chunk.get_block(lx, y, lz);
                if mcs_data::block_name(old_state) == "stone" {
                    break;
                }
                if mcs_data::block_name(old_state) == "water" {
                    return;
                }
                y -= 1;
            }
            let mut y = start_y;
            while y >= chunk.min_y && mcs_data::is_air(chunk.get_block(lx, y, lz)) {
                chunk.set_block_wg(lx, y, lz, self.default_block);
                y -= 1;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn frozen_ocean_extension(
        &self,
        min_surface_level: i32,
        surface_biome: usize,
        chunk: &mut GenChunk,
        block_x: i32,
        block_z: i32,
        height: i32,
        table: &BiomeTable,
        lx: i32,
        lz: i32,
    ) {
        let iceberg = (self.iceberg_surface_noise.get_value(block_x as f64, 0.0, block_z as f64) * 8.25)
            .abs()
            .min(self.iceberg_pillar_noise.get_value(block_x as f64 * 1.28, 0.0, block_z as f64 * 1.28) * 15.0);
        if iceberg <= 1.8 {
            return;
        }
        let iceberg_roof = (self
            .iceberg_pillar_roof_noise
            .get_value(block_x as f64 * 1.17, 0.0, block_z as f64 * 1.17)
            * 1.5)
            .abs();
        let mut top = (iceberg * iceberg * 1.2).min((iceberg_roof * 40.0).ceil() + 14.0);
        if table.melt_iceberg(surface_biome, block_x, self.sea_level, block_z, self.sea_level) {
            top -= 2.0;
        }
        let extension_bottom;
        if top > 2.0 {
            extension_bottom = self.sea_level as f64 - top - 7.0;
            top += self.sea_level as f64;
        } else {
            top = 0.0;
            extension_bottom = 0.0;
        }
        let extension_top = top;
        let mut random = self.noise_random.at(block_x, 0, block_z);
        let max_snow_depth = 2 + random.next_int_bound(4);
        let min_snow_height = self.sea_level + 18 + random.next_int_bound(10);
        let mut snow_depth = 0;
        let snow_block = block("snow_block");
        let packed_ice = block("packed_ice");
        let start_y = height.max(extension_top as i32 + 1);
        let mut y = start_y;
        while y >= min_surface_level {
            let state = chunk.get_block(lx, y, lz);
            let first = mcs_data::is_air(state) && y < extension_top as i32 && random.next_double() > 0.01;
            let second = !first
                && mcs_data::block_name(state) == "water"
                && y > extension_bottom as i32
                && y < self.sea_level
                && extension_bottom != 0.0
                && random.next_double() > 0.15;
            if first || second {
                if snow_depth <= max_snow_depth && y > min_snow_height {
                    chunk.set_block_wg(lx, y, lz, snow_block);
                    snow_depth += 1;
                } else {
                    chunk.set_block_wg(lx, y, lz, packed_ice);
                }
            }
            y -= 1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn top_material(
        &self,
        rule: &RuleSource,
        chunk: &GenChunk,
        noise_chunk: &mut NoiseChunk,
        sampler: &ClimateSampler,
        zoom_seed: i64,
        block_x: i32,
        block_y: i32,
        block_z: i32,
        under_fluid: bool,
    ) -> Option<u16> {
        let mut context = RuleContext::new();
        context.update_xz(self, block_x, block_z);
        context.update_y(
            sampler,
            zoom_seed,
            1,
            1,
            if under_fluid { block_y + 1 } else { i32::MIN },
            block_x,
            block_y,
            block_z,
        );
        eval_rule(
            rule,
            &mut context,
            self,
            noise_chunk,
            sampler,
            zoom_seed,
            chunk,
            chunk.min_y,
            chunk.height,
        )
    }
}

#[inline]
fn is_stone(state: u16) -> bool {
    !mcs_data::is_air(state) && !is_fluid(mcs_data::block_name(state))
}

fn generate_bands(random: &mut Rng) -> [u16; 192] {
    let terracotta = block("terracotta");
    let orange = block("orange_terracotta");
    let yellow = block("yellow_terracotta");
    let brown = block("brown_terracotta");
    let red = block("red_terracotta");
    let white = block("white_terracotta");
    let light_gray = block("light_gray_terracotta");
    let mut clay_bands = [terracotta; 192];
    let mut i = 0i32;
    while i < 192 {
        i += random.next_int_bound(5) + 1;
        if i < 192 {
            clay_bands[i as usize] = orange;
        }
        i += 1;
    }
    make_bands(random, &mut clay_bands, 1, yellow);
    make_bands(random, &mut clay_bands, 2, brown);
    make_bands(random, &mut clay_bands, 1, red);
    let white_band_count = random.next_int_bound(15 - 9 + 1) + 9;
    let mut i = 0;
    let mut start = 0i32;
    while i < white_band_count && start < 192 {
        clay_bands[start as usize] = white;
        if start - 1 > 0 && random.next_boolean() {
            clay_bands[(start - 1) as usize] = light_gray;
        }
        if start + 1 < 192 && random.next_boolean() {
            clay_bands[(start + 1) as usize] = light_gray;
        }
        i += 1;
        start += random.next_int_bound(16) + 4;
    }
    clay_bands
}

fn make_bands(random: &mut Rng, clay_bands: &mut [u16; 192], base_width: i32, state: u16) {
    let band_count = random.next_int_bound(15 - 6 + 1) + 6;
    for _ in 0..band_count {
        let width = base_width + random.next_int_bound(3);
        let start = random.next_int_bound(192);
        let mut p = 0;
        while start + p < 192 && p < width {
            clay_bands[(start + p) as usize] = state;
            p += 1;
        }
    }
}

struct RuleContext {
    last_update_xz: i64,
    last_update_y: i64,
    block_x: i32,
    block_z: i32,
    surface_depth: i32,
    last_surface_depth2_update: i64,
    surface_secondary: f64,
    last_min_surface_level_update: i64,
    min_surface_level: i32,
    last_preliminary_surface_cell_origin: Option<(i32, i32)>,
    preliminary_surface_cache: [i32; 4],
    block_y: i32,
    water_height: i32,
    stone_depth_below: i32,
    stone_depth_above: i32,
    biome_cache: Option<usize>,
}

impl RuleContext {
    fn new() -> Self {
        let base = -9223372036854775807i64;
        RuleContext {
            last_update_xz: base,
            last_update_y: base,
            block_x: 0,
            block_z: 0,
            surface_depth: 0,
            last_surface_depth2_update: base - 1,
            surface_secondary: 0.0,
            last_min_surface_level_update: base - 1,
            min_surface_level: 0,
            last_preliminary_surface_cell_origin: None,
            preliminary_surface_cache: [0; 4],
            block_y: 0,
            water_height: 0,
            stone_depth_below: 0,
            stone_depth_above: 0,
            biome_cache: None,
        }
    }

    fn update_xz(&mut self, system: &SurfaceSystem, block_x: i32, block_z: i32) {
        self.last_update_xz += 1;
        self.last_update_y += 1;
        self.block_x = block_x;
        self.block_z = block_z;
        self.surface_depth = system.get_surface_depth(block_x, block_z);
    }

    #[allow(clippy::too_many_arguments)]
    fn update_y(
        &mut self,
        _sampler: &ClimateSampler,
        _zoom_seed: i64,
        stone_depth_above: i32,
        stone_depth_below: i32,
        water_height: i32,
        block_x: i32,
        block_y: i32,
        block_z: i32,
    ) {
        self.last_update_y += 1;
        self.block_x = block_x;
        self.block_z = block_z;
        self.block_y = block_y;
        self.water_height = water_height;
        self.stone_depth_below = stone_depth_below;
        self.stone_depth_above = stone_depth_above;
        self.biome_cache = None;
    }

    fn get_surface_secondary(&mut self, system: &SurfaceSystem) -> f64 {
        if self.last_surface_depth2_update != self.last_update_xz {
            self.last_surface_depth2_update = self.last_update_xz;
            self.surface_secondary = system.get_surface_secondary(self.block_x, self.block_z);
        }
        self.surface_secondary
    }

    fn get_min_surface_level(&mut self, noise_chunk: &mut NoiseChunk) -> i32 {
        if self.last_min_surface_level_update != self.last_update_xz {
            self.last_min_surface_level_update = self.last_update_xz;
            let corner_cell_x = self.block_x >> 4;
            let corner_cell_z = self.block_z >> 4;
            if self.last_preliminary_surface_cell_origin != Some((corner_cell_x, corner_cell_z)) {
                self.last_preliminary_surface_cell_origin = Some((corner_cell_x, corner_cell_z));
                self.preliminary_surface_cache[0] =
                    noise_chunk.preliminary_surface_level(corner_cell_x << 4, corner_cell_z << 4);
                self.preliminary_surface_cache[1] =
                    noise_chunk.preliminary_surface_level((corner_cell_x + 1) << 4, corner_cell_z << 4);
                self.preliminary_surface_cache[2] =
                    noise_chunk.preliminary_surface_level(corner_cell_x << 4, (corner_cell_z + 1) << 4);
                self.preliminary_surface_cache[3] =
                    noise_chunk.preliminary_surface_level((corner_cell_x + 1) << 4, (corner_cell_z + 1) << 4);
            }
            let preliminary_surface_level = mth::floor(mth::lerp2(
                (self.block_x & 15) as f64 / 16.0,
                (self.block_z & 15) as f64 / 16.0,
                self.preliminary_surface_cache[0] as f64,
                self.preliminary_surface_cache[1] as f64,
                self.preliminary_surface_cache[2] as f64,
                self.preliminary_surface_cache[3] as f64,
            ));
            self.min_surface_level = preliminary_surface_level + self.surface_depth - 8;
        }
        self.min_surface_level
    }

    fn get_biome(&mut self, sampler: &ClimateSampler, zoom_seed: i64) -> usize {
        if self.biome_cache.is_none() {
            self.biome_cache = Some(sampler.biome_at(zoom_seed, self.block_x, self.block_y, self.block_z));
        }
        self.biome_cache.unwrap()
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_rule(
    rule: &RuleSource,
    ctx: &mut RuleContext,
    system: &SurfaceSystem,
    noise_chunk: &mut NoiseChunk,
    sampler: &ClimateSampler,
    zoom_seed: i64,
    chunk: &GenChunk,
    min_gen_y: i32,
    gen_depth: i32,
) -> Option<u16> {
    match rule {
        RuleSource::Block(state) => Some(*state),
        RuleSource::Bandlands => Some(system.get_band(ctx.block_x, ctx.block_y, ctx.block_z)),
        RuleSource::Sequence(rules) => {
            for r in rules {
                if let Some(state) = eval_rule(r, ctx, system, noise_chunk, sampler, zoom_seed, chunk, min_gen_y, gen_depth) {
                    return Some(state);
                }
            }
            None
        }
        RuleSource::Condition { if_true, then_run } => {
            if eval_condition(if_true, ctx, system, noise_chunk, sampler, zoom_seed, chunk, min_gen_y, gen_depth) {
                eval_rule(then_run, ctx, system, noise_chunk, sampler, zoom_seed, chunk, min_gen_y, gen_depth)
            } else {
                None
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_condition(
    cond: &ConditionSource,
    ctx: &mut RuleContext,
    system: &SurfaceSystem,
    noise_chunk: &mut NoiseChunk,
    sampler: &ClimateSampler,
    zoom_seed: i64,
    chunk: &GenChunk,
    min_gen_y: i32,
    gen_depth: i32,
) -> bool {
    match cond {
        ConditionSource::AbovePreliminarySurface => ctx.block_y >= ctx.get_min_surface_level(noise_chunk),
        ConditionSource::Biome(biomes) => {
            let b = ctx.get_biome(sampler, zoom_seed);
            biomes.contains(&b)
        }
        ConditionSource::Hole => ctx.surface_depth <= 0,
        ConditionSource::NoiseThreshold {
            noise,
            min_threshold,
            max_threshold,
        } => {
            let value = system.noise(noise).get_value(ctx.block_x as f64, 0.0, ctx.block_z as f64);
            value >= *min_threshold && value <= *max_threshold
        }
        ConditionSource::Not(inner) => {
            !eval_condition(inner, ctx, system, noise_chunk, sampler, zoom_seed, chunk, min_gen_y, gen_depth)
        }
        ConditionSource::Steep => {
            let chunk_block_x = ctx.block_x & 15;
            let chunk_block_z = ctx.block_z & 15;
            let z_north = (chunk_block_z - 1).max(0);
            let z_south = (chunk_block_z + 1).min(15);
            let height_north = chunk.get_height_wg(chunk_block_x, z_north);
            let height_south = chunk.get_height_wg(chunk_block_x, z_south);
            if height_south >= height_north + 4 {
                return true;
            }
            let x_west = (chunk_block_x - 1).max(0);
            let x_east = (chunk_block_x + 1).min(15);
            let height_west = chunk.get_height_wg(x_west, chunk_block_z);
            let height_east = chunk.get_height_wg(x_east, chunk_block_z);
            height_west >= height_east + 4
        }
        ConditionSource::StoneDepth {
            offset,
            add_surface_depth,
            secondary_depth_range,
            ceiling,
        } => {
            let stone_depth = if *ceiling { ctx.stone_depth_below } else { ctx.stone_depth_above };
            let surface_depth = if *add_surface_depth { ctx.surface_depth } else { 0 };
            let secondary_surface_depth = if *secondary_depth_range == 0 {
                0
            } else {
                mth::map(
                    ctx.get_surface_secondary(system),
                    -1.0,
                    1.0,
                    0.0,
                    *secondary_depth_range as f64,
                ) as i32
            };
            stone_depth <= 1 + offset + surface_depth + secondary_surface_depth
        }
        ConditionSource::Temperature => {
            let biome = ctx.get_biome(sampler, zoom_seed);
            sampler.source.table.cold_enough_to_snow(
                biome,
                ctx.block_x,
                ctx.block_y,
                ctx.block_z,
                system.sea_level,
            )
        }
        ConditionSource::VerticalGradient {
            random_name,
            true_at_and_below,
            false_at_and_above,
        } => {
            let true_at_and_below = true_at_and_below.resolve_y(min_gen_y, gen_depth);
            let false_at_and_above = false_at_and_above.resolve_y(min_gen_y, gen_depth);
            let block_y = ctx.block_y;
            if block_y <= true_at_and_below {
                return true;
            }
            if block_y >= false_at_and_above {
                return false;
            }
            let probability = mth::map(
                block_y as f64,
                true_at_and_below as f64,
                false_at_and_above as f64,
                1.0,
                0.0,
            );
            let mut factory_rng = system.noise_random.from_hash_of(random_name);
            let factory = factory_rng.fork_positional();
            let mut random = factory.at(ctx.block_x, block_y, ctx.block_z);
            (random.next_float() as f64) < probability
        }
        ConditionSource::Water {
            offset,
            surface_depth_multiplier,
            add_stone_depth,
        } => {
            ctx.water_height == i32::MIN
                || ctx.block_y + (if *add_stone_depth { ctx.stone_depth_above } else { 0 })
                    >= ctx.water_height + offset + ctx.surface_depth * surface_depth_multiplier
        }
        ConditionSource::YAbove {
            anchor,
            surface_depth_multiplier,
            add_stone_depth,
        } => {
            ctx.block_y + (if *add_stone_depth { ctx.stone_depth_above } else { 0 })
                >= anchor.resolve_y(min_gen_y, gen_depth) + ctx.surface_depth * surface_depth_multiplier
        }
    }
}

