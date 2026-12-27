//! Multi-noise biome source, biome metadata and `BiomeManager` zoom lookup.

use std::collections::HashMap;
use std::io::Read;
use std::sync::OnceLock;

use flate2::read::GzDecoder;

use super::density::{DensityGraph, NoiseData};
use super::mth;
use super::noise::PerlinSimplexNoise;
use super::random::{obfuscate_seed, Rng};

const BIOMES_TSV: &str = include_str!("../../assets/vanilla/biomes.tsv");
const OVERWORLD_BIOMES_GZ: &[u8] = include_bytes!("../../assets/vanilla/overworld_biomes.bin.gz");

pub const CARVER_CAVE: usize = 0;
pub const CARVER_CAVE_EXTRA_UNDERGROUND: usize = 1;
pub const CARVER_CANYON: usize = 2;
pub const CARVER_NETHER_CAVE: usize = 3;

#[derive(Clone, Debug)]
pub struct BiomeMeta {
    pub name: String,
    pub temperature: f32,
    #[allow(dead_code)]
    pub has_precipitation: bool,
    pub frozen: bool,
    pub carvers: Vec<usize>,
    pub network_id: u8,
}

#[derive(Clone, Debug)]
pub struct BiomeTable {
    pub biomes: Vec<BiomeMeta>,
    pub by_name: HashMap<String, usize>,
}

impl BiomeTable {
    pub fn load() -> Self {
        let mut biomes = Vec::new();
        let mut by_name = HashMap::new();
        for line in BIOMES_TSV.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            let name = parts[0].to_string();
            let temperature: f32 = parts[1].parse().unwrap();
            let has_precipitation = parts[2] == "1";
            let frozen = parts[3] == "frozen";
            let carvers = if parts.len() > 4 && !parts[4].is_empty() {
                parts[4]
                    .split(',')
                    .map(|c| match c {
                        "cave" => CARVER_CAVE,
                        "cave_extra_underground" => CARVER_CAVE_EXTRA_UNDERGROUND,
                        "canyon" => CARVER_CANYON,
                        "nether_cave" => CARVER_NETHER_CAVE,
                        other => panic!("unknown carver {other}"),
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let network_id = mcs_data::biome_id(&name)
                .unwrap_or_else(|| panic!("missing network biome id for {name}")) as u8;
            let idx = biomes.len();
            by_name.insert(name.clone(), idx);
            biomes.push(BiomeMeta {
                name,
                temperature,
                has_precipitation,
                frozen,
                carvers,
                network_id,
            });
        }
        BiomeTable { biomes, by_name }
    }

    pub fn id_of(&self, key: &str) -> Option<usize> {
        self.by_name.get(key).copied()
    }

    pub fn name_of(&self, idx: usize) -> &str {
        &self.biomes[idx].name
    }

    pub fn get_temperature(&self, idx: usize, x: i32, y: i32, z: i32, sea_level: i32) -> f32 {
        let meta = &self.biomes[idx];
        let adjusted = if meta.frozen {
            frozen_modify_temperature(x, z, meta.temperature)
        } else {
            meta.temperature
        };
        let snow_level = sea_level + 17;
        if y > snow_level {
            let noise = temperature_noise();
            let v = (noise.get_value((x as f32 / 8.0f32) as f64, (z as f32 / 8.0f32) as f64, false) * 8.0) as f32;
            adjusted - (((v + y as f32) - snow_level as f32) * 0.05f32) / 40.0f32
        } else {
            adjusted
        }
    }

    pub fn cold_enough_to_snow(&self, idx: usize, x: i32, y: i32, z: i32, sea_level: i32) -> bool {
        !(self.get_temperature(idx, x, y, z, sea_level) >= 0.15f32)
    }

    pub fn melt_iceberg(&self, idx: usize, x: i32, y: i32, z: i32, sea_level: i32) -> bool {
        self.get_temperature(idx, x, y, z, sea_level) > 0.1f32
    }
}

fn temperature_noise() -> &'static PerlinSimplexNoise {
    static NOISE: OnceLock<PerlinSimplexNoise> = OnceLock::new();
    NOISE.get_or_init(|| {
        let mut rng = Rng::legacy(1234);
        PerlinSimplexNoise::new(&mut rng, &[0])
    })
}

fn frozen_temperature_noise() -> &'static PerlinSimplexNoise {
    static NOISE: OnceLock<PerlinSimplexNoise> = OnceLock::new();
    NOISE.get_or_init(|| {
        let mut rng = Rng::legacy(3456);
        PerlinSimplexNoise::new(&mut rng, &[-2, -1, 0])
    })
}

fn biome_info_noise() -> &'static PerlinSimplexNoise {
    static NOISE: OnceLock<PerlinSimplexNoise> = OnceLock::new();
    NOISE.get_or_init(|| {
        let mut rng = Rng::legacy(2345);
        PerlinSimplexNoise::new(&mut rng, &[0])
    })
}

fn frozen_modify_temperature(x: i32, z: i32, base_temperature: f32) -> f32 {
    let ground_value_large_variation = frozen_temperature_noise().get_value(x as f64 * 0.05, z as f64 * 0.05, false) * 7.0;
    let ground_value_edge_variation = biome_info_noise().get_value(x as f64 * 0.2, z as f64 * 0.2, false);
    let ice_patches = ground_value_large_variation + ground_value_edge_variation;
    if ice_patches < 0.3 {
        let ground_value_small_variation = biome_info_noise().get_value(x as f64 * 0.09, z as f64 * 0.09, false);
        if ground_value_small_variation < 0.8 {
            return 0.2;
        }
    }
    base_temperature
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Parameter {
    min: i64,
    max: i64,
}

impl Parameter {
    fn distance(&self, target: i64) -> i64 {
        let above = target - self.max;
        let below = self.min - target;
        if above > 0 {
            above
        } else {
            below.max(0)
        }
    }

    fn span(&self, other: Option<Parameter>) -> Parameter {
        match other {
            None => *self,
            Some(o) => Parameter {
                min: self.min.min(o.min),
                max: self.max.max(o.max),
            },
        }
    }
}

#[derive(Clone, Debug)]
enum RNode {
    Leaf { params: [Parameter; 7], biome: usize },
    SubTree { params: [Parameter; 7], children: Vec<RNode> },
}

impl RNode {
    fn params(&self) -> &[Parameter; 7] {
        match self {
            RNode::Leaf { params, .. } => params,
            RNode::SubTree { params, .. } => params,
        }
    }

    fn distance(&self, target: &[i64; 7]) -> i64 {
        let params = self.params();
        let mut distance = 0i64;
        for i in 0..7 {
            let d = params[i].distance(target[i]);
            distance = distance.wrapping_add(d * d);
        }
        distance
    }
}

fn build_parameter_space(children: &[RNode]) -> [Parameter; 7] {
    let mut bounds: [Option<Parameter>; 7] = [None; 7];
    for child in children {
        let p = child.params();
        for d in 0..7 {
            bounds[d] = Some(p[d].span(bounds[d]));
        }
    }
    bounds.map(|b| b.unwrap())
}

fn cost(params: &[Parameter; 7]) -> i64 {
    let mut result = 0i64;
    for p in params {
        result += (p.max - p.min).abs();
    }
    result
}

fn comparator_key(node: &RNode, dim: usize, absolute: bool) -> i64 {
    let p = &node.params()[dim];
    let center = (p.min + p.max) / 2;
    if absolute {
        center.abs()
    } else {
        center
    }
}

fn sort_nodes(nodes: &mut [RNode], dimensions: usize, dimension: usize, absolute: bool) {
    nodes.sort_by(|a, b| {
        for d in 0..dimensions {
            let dim = (dimension + d) % dimensions;
            let ka = comparator_key(a, dim, absolute);
            let kb = comparator_key(b, dim, absolute);
            let ord = ka.cmp(&kb);
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        std::cmp::Ordering::Equal
    });
}

struct Bucket {
    params: [Parameter; 7],
    children: Vec<RNode>,
}

fn bucketize(nodes: &[RNode]) -> Vec<Bucket> {
    let expected = 6.0f64.powf(((nodes.len() as f64 - 0.01).ln() / 6.0f64.ln()).floor()) as usize;
    let expected = expected.max(1);
    let mut buckets = Vec::new();
    let mut children = Vec::new();
    for child in nodes {
        children.push(child.clone());
        if children.len() >= expected {
            let params = build_parameter_space(&children);
            buckets.push(Bucket {
                params,
                children: std::mem::take(&mut children),
            });
        }
    }
    if !children.is_empty() {
        let params = build_parameter_space(&children);
        buckets.push(Bucket { params, children });
    }
    buckets
}

fn build_tree(children: Vec<RNode>) -> RNode {
    if children.len() == 1 {
        return children.into_iter().next().unwrap();
    }
    if children.len() <= 6 {
        let mut children = children;
        let dims = 7;
        children.sort_by(|a, b| {
            let mag = |n: &RNode| -> i64 {
                let mut total = 0i64;
                for d in 0..dims {
                    let p = &n.params()[d];
                    total += ((p.min + p.max) / 2).abs();
                }
                total
            };
            mag(a).cmp(&mag(b))
        });
        let params = build_parameter_space(&children);
        return RNode::SubTree { params, children };
    }
    let dims = 7;
    let mut best_cost = i64::MAX;
    let mut chosen_dim = 0usize;
    let mut best_buckets: Vec<Bucket> = Vec::new();
    let mut working = children;
    for d in 0..dims {
        sort_nodes(&mut working, dims, d, false);
        let buckets = bucketize(&working);
        let total_cost: i64 = buckets.iter().map(|b| cost(&b.params)).sum();
        if best_cost > total_cost {
            best_cost = total_cost;
            chosen_dim = d;
            best_buckets = buckets;
        }
    }
    sort_nodes_buckets(&mut best_buckets, chosen_dim, true);
    let children: Vec<RNode> = best_buckets.into_iter().map(|b| build_tree(b.children)).collect();
    let params = build_parameter_space(&children);
    RNode::SubTree { params, children }
}

fn sort_nodes_buckets(buckets: &mut [Bucket], dimension: usize, absolute: bool) {
    buckets.sort_by(|a, b| {
        for d in 0..7 {
            let dim = (dimension + d) % 7;
            let ka = {
                let p = &a.params[dim];
                let c = (p.min + p.max) / 2;
                if absolute { c.abs() } else { c }
            };
            let kb = {
                let p = &b.params[dim];
                let c = (p.min + p.max) / 2;
                if absolute { c.abs() } else { c }
            };
            let ord = ka.cmp(&kb);
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        std::cmp::Ordering::Equal
    });
}

fn search_tree<'s>(node: &'s RNode, target: &[i64; 7], candidate: Option<&'s RNode>) -> &'s RNode {
    match node {
        RNode::Leaf { .. } => node,
        RNode::SubTree { children, .. } => {
            let mut min_distance = match candidate {
                Some(c) => c.distance(target),
                None => i64::MAX,
            };
            let mut closest = candidate;
            for child in children {
                let child_distance = child.distance(target);
                if min_distance > child_distance {
                    let leaf = search_tree(child, target, closest);
                    let leaf_distance = if std::ptr::eq(child, leaf) {
                        child_distance
                    } else {
                        leaf.distance(target)
                    };
                    if min_distance > leaf_distance {
                        min_distance = leaf_distance;
                        closest = Some(leaf);
                    }
                }
            }
            closest.expect("tree search finds a leaf")
        }
    }
}

pub struct BiomeSource {
    pub table: BiomeTable,
    root: RNode,
}

impl BiomeSource {
    pub fn load() -> Self {
        let table = BiomeTable::load();
        let mut decoder = GzDecoder::new(OVERWORLD_BIOMES_GZ);
        let mut raw = Vec::new();
        decoder.read_to_end(&mut raw).expect("decompress biome parameters");
        let mut pos = 0usize;
        let read_u32 = |raw: &[u8], pos: &mut usize| {
            let v = u32::from_le_bytes(raw[*pos..*pos + 4].try_into().unwrap());
            *pos += 4;
            v
        };
        let read_i32 = |raw: &[u8], pos: &mut usize| {
            let v = i32::from_le_bytes(raw[*pos..*pos + 4].try_into().unwrap());
            *pos += 4;
            v
        };
        let count = read_u32(&raw, &mut pos) as usize;
        let mut leaves = Vec::with_capacity(count);
        for _ in 0..count {
            let biome = u16::from_le_bytes(raw[pos..pos + 2].try_into().unwrap()) as usize;
            pos += 2;
            let mut bounds = [0i64; 13];
            for b in bounds.iter_mut() {
                *b = read_i32(&raw, &mut pos) as i64;
            }
            let params = [
                Parameter { min: bounds[0], max: bounds[1] },
                Parameter { min: bounds[2], max: bounds[3] },
                Parameter { min: bounds[4], max: bounds[5] },
                Parameter { min: bounds[6], max: bounds[7] },
                Parameter { min: bounds[8], max: bounds[9] },
                Parameter { min: bounds[10], max: bounds[11] },
                Parameter { min: bounds[12], max: bounds[12] },
            ];
            leaves.push(RNode::Leaf { params, biome });
        }
        let root = build_tree(leaves);
        BiomeSource { table, root }
    }

    pub fn find_biome(&self, target: &TargetPoint) -> usize {
        let arr = [target.temperature, target.humidity, target.continentalness, target.erosion, target.depth, target.weirdness, 0];
        match search_tree(&self.root, &arr, None) {
            RNode::Leaf { biome, .. } => *biome,
            _ => unreachable!(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TargetPoint {
    pub temperature: i64,
    pub humidity: i64,
    pub continentalness: i64,
    pub erosion: i64,
    pub depth: i64,
    pub weirdness: i64,
}

#[inline]
fn quantize_coord(coord: f32) -> i64 {
    (coord * 10000.0f32) as i64
}

/// Climate sampler with the vanilla `RandomState` flattener semantics (markers stripped).
pub struct ClimateSampler<'a> {
    pub graph: &'a DensityGraph,
    pub noises: &'a NoiseData,
    pub source: &'a BiomeSource,
}

impl<'a> ClimateSampler<'a> {
    pub fn sample(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> TargetPoint {
        let block_x = quart_x << 2;
        let block_y = quart_y << 2;
        let block_z = quart_z << 2;
        let r = &self.graph.router;
        let eval = |node: usize| -> f32 {
            self.graph.flat_eval(self.noises, node, block_x, block_y, block_z) as f32
        };
        TargetPoint {
            temperature: quantize_coord(eval(r.temperature)),
            humidity: quantize_coord(eval(r.vegetation)),
            continentalness: quantize_coord(eval(r.continents)),
            erosion: quantize_coord(eval(r.erosion)),
            depth: quantize_coord(eval(r.depth)),
            weirdness: quantize_coord(eval(r.ridges)),
        }
    }

    pub fn noise_biome(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> usize {
        let target = self.sample(quart_x, quart_y, quart_z);
        self.source.find_biome(&target)
    }

    /// `BiomeManager.getBiome(BlockPos)` with the fiddled corner search.
    pub fn biome_at(&self, zoom_seed: i64, pos_x: i32, pos_y: i32, pos_z: i32) -> usize {
        let abs_x = pos_x - 2;
        let abs_y = pos_y - 2;
        let abs_z = pos_z - 2;
        let parent_x = abs_x >> 2;
        let parent_y = abs_y >> 2;
        let parent_z = abs_z >> 2;
        let fract_x = (abs_x & 3) as f64 / 4.0;
        let fract_y = (abs_y & 3) as f64 / 4.0;
        let fract_z = (abs_z & 3) as f64 / 4.0;
        let mut min_i = 0;
        let mut min_fiddled_distance = f64::INFINITY;
        for i in 0..8 {
            let x_even = (i & 4) == 0;
            let y_even = (i & 2) == 0;
            let z_even = (i & 1) == 0;
            let corner_x = if x_even { parent_x } else { parent_x + 1 };
            let corner_y = if y_even { parent_y } else { parent_y + 1 };
            let corner_z = if z_even { parent_z } else { parent_z + 1 };
            let distance_x = if x_even { fract_x } else { fract_x - 1.0 };
            let distance_y = if y_even { fract_y } else { fract_y - 1.0 };
            let distance_z = if z_even { fract_z } else { fract_z - 1.0 };
            let next = get_fiddled_distance(zoom_seed, corner_x, corner_y, corner_z, distance_x, distance_y, distance_z);
            if min_fiddled_distance > next {
                min_i = i;
                min_fiddled_distance = next;
            }
        }
        let biome_x = if (min_i & 4) == 0 { parent_x } else { parent_x + 1 };
        let biome_y = if (min_i & 2) == 0 { parent_y } else { parent_y + 1 };
        let biome_z = if (min_i & 1) == 0 { parent_z } else { parent_z + 1 };
        self.noise_biome(biome_x, biome_y, biome_z)
    }
}

pub fn biome_zoom_seed(world_seed: i64) -> i64 {
    obfuscate_seed(world_seed)
}

/// One entry of `noise_settings.spawn_target` (a climate parameter point).
#[derive(Clone, Debug)]
pub struct SpawnTarget {
    params: [[i64; 2]; 6],
    offset: i64,
}

fn quantize_json_coord(v: f64) -> i64 {
    ((v as f32) * 10000.0f32) as i64
}

fn parse_interval(v: &serde_json::Value) -> [i64; 2] {
    if let Some(n) = v.as_f64() {
        let q = quantize_json_coord(n);
        [q, q]
    } else if let Some(arr) = v.as_array() {
        [
            quantize_json_coord(arr[0].as_f64().unwrap()),
            quantize_json_coord(arr[1].as_f64().unwrap()),
        ]
    } else {
        panic!("invalid spawn target coordinate {v}");
    }
}

impl SpawnTarget {
    pub fn parse_list(v: &serde_json::Value) -> Vec<SpawnTarget> {
        v.as_array()
            .map(|arr| {
                arr.iter()
                    .map(|entry| {
                        let params = [
                            parse_interval(&entry["temperature"]),
                            parse_interval(&entry["humidity"]),
                            parse_interval(&entry["continentalness"]),
                            parse_interval(&entry["erosion"]),
                            parse_interval(&entry["depth"]),
                            parse_interval(&entry["weirdness"]),
                        ];
                        let offset = entry
                            .get("offset")
                            .and_then(|o| o.as_f64())
                            .map(quantize_json_coord)
                            .unwrap_or(0);
                        SpawnTarget { params, offset }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn fitness(&self, target: &TargetPoint) -> i64 {
        let values = [
            target.temperature,
            target.humidity,
            target.continentalness,
            target.erosion,
            target.depth,
            target.weirdness,
        ];
        let mut fitness = self.offset.wrapping_mul(self.offset);
        for (i, &value) in values.iter().enumerate() {
            let min = self.params[i][0];
            let max = self.params[i][1];
            let above = value - max;
            let below = min - value;
            let d = if above > 0 { above } else { below.max(0) };
            fitness = fitness.wrapping_add(d.wrapping_mul(d));
        }
        fitness
    }
}

/// `Climate.findSpawnPosition` spiral search.
pub fn find_spawn_xz(sampler: &ClimateSampler, targets: &[SpawnTarget]) -> (i32, i32) {
    if targets.is_empty() {
        return (0, 0);
    }
    fn position_and_fitness(sampler: &ClimateSampler, targets: &[SpawnTarget], block_x: i32, block_z: i32) -> (i32, i32, i64) {
        let tp = sampler.sample(block_x >> 2, 0, block_z >> 2);
        let zero_depth = TargetPoint { depth: 0, ..tp };
        let mut min_fitness = i64::MAX;
        for t in targets {
            min_fitness = min_fitness.min(t.fitness(&zero_depth));
        }
        let distance_bias = (block_x as i64).wrapping_mul(block_x as i64)
            .wrapping_add((block_z as i64).wrapping_mul(block_z as i64));
        let fitness = min_fitness
            .wrapping_mul(2048i64 * 2048i64)
            .wrapping_add(distance_bias);
        (block_x, block_z, fitness)
    }
    fn radial_search(sampler: &ClimateSampler, targets: &[SpawnTarget], max_radius: f32, radius_increment: f32, result: &mut (i32, i32, i64)) {
        let mut angle = 0.0f32;
        let mut radius = radius_increment;
        let origin = (result.0, result.1);
        while radius <= max_radius {
            let x = origin.0 + (((angle as f64).sin() * radius as f64) as i32);
            let z = origin.1 + (((angle as f64).cos() * radius as f64) as i32);
            let candidate = position_and_fitness(sampler, targets, x, z);
            if candidate.2 < result.2 {
                *result = candidate;
            }
            angle += radius_increment / radius;
            if (angle as f64) > std::f64::consts::PI * 2.0 {
                angle = 0.0;
                radius += radius_increment;
            }
        }
    }
    let mut result = position_and_fitness(sampler, targets, 0, 0);
    radial_search(sampler, targets, 2048.0, 512.0, &mut result);
    radial_search(sampler, targets, 512.0, 32.0, &mut result);
    (result.0, result.1)
}

#[inline]
fn lcg_next(rval: i64, c: i64) -> i64 {
    let multiplied = rval.wrapping_mul(rval.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407));
    multiplied.wrapping_add(c)
}

fn get_fiddled_distance(
    seed: i64,
    x_random: i32,
    y_random: i32,
    z_random: i32,
    distance_x: f64,
    distance_y: f64,
    distance_z: f64,
) -> f64 {
    let mut rval = seed;
    rval = lcg_next(rval, x_random as i64);
    rval = lcg_next(rval, y_random as i64);
    rval = lcg_next(rval, z_random as i64);
    rval = lcg_next(rval, x_random as i64);
    rval = lcg_next(rval, y_random as i64);
    rval = lcg_next(rval, z_random as i64);
    let fiddle_x = get_fiddle(rval);
    rval = lcg_next(rval, seed);
    let fiddle_y = get_fiddle(rval);
    rval = lcg_next(rval, seed);
    let fiddle_z = get_fiddle(rval);
    mth::square(distance_z + fiddle_z) + mth::square(distance_y + fiddle_y) + mth::square(distance_x + fiddle_x)
}

fn get_fiddle(rval: i64) -> f64 {
    let uniform = ((rval >> 24).rem_euclid(1024)) as f64 / 1024.0;
    (uniform - 0.5) * 0.9
}
