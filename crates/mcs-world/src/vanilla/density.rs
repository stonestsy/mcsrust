//! JSON-driven density function graph port of vanilla's `NoiseRouter` / `DensityFunctions`.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

use super::mth;
use super::noise::{BlendedNoise, NoiseParameters, NormalNoise};
use super::random::PosFactory;
use crate::vanilla_assets;

pub const OVERWORLD_SETTINGS_JSON: &str = include_str!("../../assets/vanilla/noise_settings/overworld.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappedOp {
    Abs,
    Square,
    Cube,
    HalfNegative,
    QuarterNegative,
    Invert,
    Squeeze,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerKind {
    Interpolated,
    FlatCache,
    Cache2D,
    CacheOnce,
    CacheAllInCell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RarityMapper {
    Type1,
    Type2,
}

/// One node of the density function graph. `Copy` so evaluation can copy it out before recursion.
#[derive(Clone, Copy, Debug)]
pub enum Df {
    Constant(f64),
    /// `HolderHolder`: transparent at evaluation time, but prevents constant folding just like
    /// vanilla's registry references.
    Holder(usize),
    YClampedGradient {
        from_y: i32,
        to_y: i32,
        from_value: f64,
        to_value: f64,
    },
    Add(usize, usize),
    Mul(usize, usize),
    Min(usize, usize),
    Max(usize, usize),
    /// Constant-folded add/mul (`DensityFunctions.MulOrAdd`).
    MulOrAdd {
        is_add: bool,
        input: usize,
        argument: f64,
    },
    Clamp {
        input: usize,
        min: f64,
        max: f64,
    },
    Mapped {
        op: MappedOp,
        input: usize,
    },
    Noise {
        noise: usize,
        xz_scale: f64,
        y_scale: f64,
    },
    ShiftedNoise {
        shift_x: usize,
        shift_y: usize,
        shift_z: usize,
        xz_scale: f64,
        y_scale: f64,
        noise: usize,
    },
    ShiftA(usize),
    ShiftB(usize),
    Shift(usize),
    OldBlendedNoise(usize),
    WeirdScaledSampler {
        input: usize,
        noise: usize,
        rarity: RarityMapper,
    },
    Spline(usize),
    RangeChoice {
        input: usize,
        min_inclusive: f64,
        max_exclusive: f64,
        when_in_range: usize,
        when_out_of_range: usize,
    },
    FindTopSurface {
        density: usize,
        upper_bound: usize,
        lower_bound: i32,
        cell_height: i32,
    },
    Marker {
        kind: MarkerKind,
        input: usize,
    },
    BlendAlpha,
    BlendOffset,
    BlendDensity(usize),
    Beardifier,
}

#[derive(Clone, Debug)]
pub enum SplineNode {
    Constant(f32),
    Multipoint {
        coordinate: usize,
        locations: Vec<f32>,
        values: Vec<SplineNode>,
        derivatives: Vec<f32>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct BlendedParams {
    pub xz_scale: f64,
    pub y_scale: f64,
    pub xz_factor: f64,
    pub y_factor: f64,
    pub smear_scale_multiplier: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct RouterIds {
    pub barrier: usize,
    pub fluid_level_floodedness: usize,
    pub fluid_level_spread: usize,
    pub lava: usize,
    pub temperature: usize,
    pub vegetation: usize,
    pub continents: usize,
    pub erosion: usize,
    pub depth: usize,
    pub ridges: usize,
    pub preliminary_surface_level: usize,
    pub final_density: usize,
    pub vein_toggle: usize,
    pub vein_ridged: usize,
    pub vein_gap: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct NoiseSettingsCfg {
    pub min_y: i32,
    pub height: i32,
    pub size_horizontal: i32,
    pub size_vertical: i32,
    pub sea_level: i32,
    pub aquifers_enabled: bool,
    pub ore_veins_enabled: bool,
    pub legacy_random_source: bool,
}

impl NoiseSettingsCfg {
    pub fn cell_width(&self) -> i32 {
        self.size_horizontal * 4
    }
    pub fn cell_height(&self) -> i32 {
        self.size_vertical * 4
    }
}

/// Noise instances bound to one world seed.
pub struct NoiseData {
    pub noises: Vec<NormalNoise>,
    pub blended: Vec<BlendedNoise>,
}

pub struct DensityGraph {
    pub nodes: Vec<Df>,
    pub splines: Vec<SplineNode>,
    pub noise_names: Vec<String>,
    pub blended_params: Vec<BlendedParams>,
    pub router: RouterIds,
    /// Synthetic `cache_all_in_cell(add(final_density, beardifier))` node used by `NoiseChunk`.
    pub full_noise_node: usize,
    pub settings: NoiseSettingsCfg,
    pub surface_rule_json: Value,
    pub spawn_target_json: Value,
}

struct Parser {
    nodes: Vec<Df>,
    splines: Vec<SplineNode>,
    named_cache: HashMap<String, usize>,
    noise_names: Vec<String>,
    noise_slots: HashMap<String, usize>,
    blended_params: Vec<BlendedParams>,
}

fn density_functions() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| vanilla_assets::DENSITY_FUNCTIONS.iter().copied().collect())
}

pub fn noise_parameters(name: &str) -> NoiseParameters {
    static MAP: OnceLock<HashMap<&'static str, NoiseParameters>> = OnceLock::new();
    let map = MAP.get_or_init(|| {
        let mut m = HashMap::new();
        for (name, text) in vanilla_assets::NOISES {
            let v: Value = serde_json::from_str(text).expect("valid noise json");
            let first_octave = v["firstOctave"].as_i64().unwrap() as i32;
            let amplitudes = v["amplitudes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect();
            m.insert(*name, NoiseParameters { first_octave, amplitudes });
        }
        m
    });
    map.get(name)
        .unwrap_or_else(|| panic!("missing noise parameters for {name}"))
        .clone()
}

impl Parser {
    fn new() -> Self {
        Parser {
            nodes: Vec::new(),
            splines: Vec::new(),
            named_cache: HashMap::new(),
            noise_names: Vec::new(),
            noise_slots: HashMap::new(),
            blended_params: Vec::new(),
        }
    }

    fn add(&mut self, node: Df) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    fn noise_slot(&mut self, name: &str) -> usize {
        if let Some(slot) = self.noise_slots.get(name) {
            return *slot;
        }
        let slot = self.noise_names.len();
        self.noise_names.push(name.to_string());
        self.noise_slots.insert(name.to_string(), slot);
        slot
    }

    fn parse_named(&mut self, name: &str) -> usize {
        if let Some(id) = self.named_cache.get(name) {
            return self.add(Df::Holder(*id));
        }
        let text = density_functions()
            .get(name)
            .unwrap_or_else(|| panic!("unknown density function {name}"));
        let v: Value = serde_json::from_str(text).expect("valid density function json");
        let id = self.parse_value(&v);
        self.named_cache.insert(name.to_string(), id);
        self.add(Df::Holder(id))
    }

    fn parse_value(&mut self, v: &Value) -> usize {
        match v {
            Value::Number(n) => {
                let val = n.as_f64().unwrap();
                self.add(Df::Constant(val))
            }
            Value::String(s) => self.parse_named(s),
            Value::Object(map) => {
                let ty = map.get("type").and_then(|t| t.as_str()).expect("density function type");
                let ty = ty.strip_prefix("minecraft:").unwrap_or(ty);
                match ty {
                    "constant" => {
                        let val = map.get("argument").and_then(|a| a.as_f64()).expect("constant argument");
                        self.add(Df::Constant(val))
                    }
                    "y_clamped_gradient" => self.add(Df::YClampedGradient {
                        from_y: map["from_y"].as_i64().unwrap() as i32,
                        to_y: map["to_y"].as_i64().unwrap() as i32,
                        from_value: map["from_value"].as_f64().unwrap(),
                        to_value: map["to_value"].as_f64().unwrap(),
                    }),
                    "add" | "mul" | "min" | "max" => {
                        let a = self.parse_value(&map["argument1"]);
                        let b = self.parse_value(&map["argument2"]);
                        let is_add = ty == "add";
                        if ty == "add" || ty == "mul" {
                            if let Df::Constant(val) = self.nodes[a] {
                                return self.add(Df::MulOrAdd {
                                    is_add,
                                    input: b,
                                    argument: val,
                                });
                            }
                            if let Df::Constant(val) = self.nodes[b] {
                                return self.add(Df::MulOrAdd {
                                    is_add,
                                    input: a,
                                    argument: val,
                                });
                            }
                        }
                        self.add(match ty {
                            "add" => Df::Add(a, b),
                            "mul" => Df::Mul(a, b),
                            "min" => Df::Min(a, b),
                            _ => Df::Max(a, b),
                        })
                    }
                    "clamp" => {
                        let input = self.parse_value(&map["input"]);
                        self.add(Df::Clamp {
                            input,
                            min: map["min"].as_f64().unwrap(),
                            max: map["max"].as_f64().unwrap(),
                        })
                    }
                    "abs" | "square" | "cube" | "half_negative" | "quarter_negative" | "invert" | "squeeze" => {
                        let input = self.parse_value(&map["argument"]);
                        let op = match ty {
                            "abs" => MappedOp::Abs,
                            "square" => MappedOp::Square,
                            "cube" => MappedOp::Cube,
                            "half_negative" => MappedOp::HalfNegative,
                            "quarter_negative" => MappedOp::QuarterNegative,
                            "invert" => MappedOp::Invert,
                            _ => MappedOp::Squeeze,
                        };
                        self.add(Df::Mapped { op, input })
                    }
                    "noise" => {
                        let noise = self.noise_slot(map["noise"].as_str().unwrap());
                        self.add(Df::Noise {
                            noise,
                            xz_scale: map["xz_scale"].as_f64().unwrap(),
                            y_scale: map["y_scale"].as_f64().unwrap(),
                        })
                    }
                    "shifted_noise" => {
                        let shift_x = self.parse_value(&map["shift_x"]);
                        let shift_y = self.parse_value(&map["shift_y"]);
                        let shift_z = self.parse_value(&map["shift_z"]);
                        let noise = self.noise_slot(map["noise"].as_str().unwrap());
                        self.add(Df::ShiftedNoise {
                            shift_x,
                            shift_y,
                            shift_z,
                            xz_scale: map["xz_scale"].as_f64().unwrap(),
                            y_scale: map["y_scale"].as_f64().unwrap(),
                            noise,
                        })
                    }
                    "shift_a" => {
                        let noise = self.noise_slot(map["argument"].as_str().unwrap());
                        self.add(Df::ShiftA(noise))
                    }
                    "shift_b" => {
                        let noise = self.noise_slot(map["argument"].as_str().unwrap());
                        self.add(Df::ShiftB(noise))
                    }
                    "shift" => {
                        let noise = self.noise_slot(map["argument"].as_str().unwrap());
                        self.add(Df::Shift(noise))
                    }
                    "old_blended_noise" => {
                        let slot = self.blended_params.len();
                        self.blended_params.push(BlendedParams {
                            xz_scale: map["xz_scale"].as_f64().unwrap(),
                            y_scale: map["y_scale"].as_f64().unwrap(),
                            xz_factor: map["xz_factor"].as_f64().unwrap(),
                            y_factor: map["y_factor"].as_f64().unwrap(),
                            smear_scale_multiplier: map["smear_scale_multiplier"].as_f64().unwrap(),
                        });
                        self.add(Df::OldBlendedNoise(slot))
                    }
                    "weird_scaled_sampler" => {
                        let input = self.parse_value(&map["input"]);
                        let noise = self.noise_slot(map["noise"].as_str().unwrap());
                        let rarity = match map["rarity_value_mapper"].as_str().unwrap() {
                            "type_1" => RarityMapper::Type1,
                            "type_2" => RarityMapper::Type2,
                            other => panic!("unknown rarity mapper {other}"),
                        };
                        self.add(Df::WeirdScaledSampler { input, noise, rarity })
                    }
                    "spline" => {
                        let spline = self.parse_spline(&map["spline"]);
                        let id = self.splines.len();
                        self.splines.push(spline);
                        self.add(Df::Spline(id))
                    }
                    "range_choice" => {
                        let input = self.parse_value(&map["input"]);
                        let when_in_range = self.parse_value(&map["when_in_range"]);
                        let when_out_of_range = self.parse_value(&map["when_out_of_range"]);
                        self.add(Df::RangeChoice {
                            input,
                            min_inclusive: map["min_inclusive"].as_f64().unwrap(),
                            max_exclusive: map["max_exclusive"].as_f64().unwrap(),
                            when_in_range,
                            when_out_of_range,
                        })
                    }
                    "find_top_surface" => {
                        let density = self.parse_value(&map["density"]);
                        let upper_bound = self.parse_value(&map["upper_bound"]);
                        self.add(Df::FindTopSurface {
                            density,
                            upper_bound,
                            lower_bound: map["lower_bound"].as_i64().unwrap() as i32,
                            cell_height: map["cell_height"].as_i64().unwrap() as i32,
                        })
                    }
                    "interpolated" | "flat_cache" | "cache_2d" | "cache_once" | "cache_all_in_cell" => {
                        let input = self.parse_value(&map["argument"]);
                        let kind = match ty {
                            "interpolated" => MarkerKind::Interpolated,
                            "flat_cache" => MarkerKind::FlatCache,
                            "cache_2d" => MarkerKind::Cache2D,
                            "cache_once" => MarkerKind::CacheOnce,
                            _ => MarkerKind::CacheAllInCell,
                        };
                        self.add(Df::Marker { kind, input })
                    }
                    "blend_alpha" => self.add(Df::BlendAlpha),
                    "blend_offset" => self.add(Df::BlendOffset),
                    "beardifier" => self.add(Df::Beardifier),
                    "blend_density" => {
                        let input = self.parse_value(&map["argument"]);
                        self.add(Df::BlendDensity(input))
                    }
                    other => panic!("unsupported density function type {other}"),
                }
            }
            other => panic!("unexpected density function JSON value: {other}"),
        }
    }

    fn parse_spline(&mut self, v: &Value) -> SplineNode {
        match v {
            Value::Number(n) => SplineNode::Constant(n.as_f64().unwrap() as f32),
            Value::Object(map) => {
                let coordinate = self.parse_value(&map["coordinate"]);
                let points = map["points"].as_array().expect("spline points");
                let mut locations = Vec::with_capacity(points.len());
                let mut values = Vec::with_capacity(points.len());
                let mut derivatives = Vec::with_capacity(points.len());
                for p in points {
                    locations.push(p["location"].as_f64().unwrap() as f32);
                    derivatives.push(p["derivative"].as_f64().unwrap() as f32);
                    values.push(self.parse_spline(&p["value"]));
                }
                SplineNode::Multipoint {
                    coordinate,
                    locations,
                    values,
                    derivatives,
                }
            }
            other => panic!("unexpected spline value: {other}"),
        }
    }
}

impl DensityGraph {
    pub fn parse() -> Self {
        let settings_json: Value = serde_json::from_str(OVERWORLD_SETTINGS_JSON).expect("overworld settings json");
        let noise_cfg = &settings_json["noise"];
        let settings = NoiseSettingsCfg {
            min_y: noise_cfg["min_y"].as_i64().unwrap() as i32,
            height: noise_cfg["height"].as_i64().unwrap() as i32,
            size_horizontal: noise_cfg["size_horizontal"].as_i64().unwrap() as i32,
            size_vertical: noise_cfg["size_vertical"].as_i64().unwrap() as i32,
            sea_level: settings_json["sea_level"].as_i64().unwrap() as i32,
            aquifers_enabled: settings_json["aquifers_enabled"].as_bool().unwrap(),
            ore_veins_enabled: settings_json["ore_veins_enabled"].as_bool().unwrap(),
            legacy_random_source: settings_json["legacy_random_source"].as_bool().unwrap(),
        };
        let mut parser = Parser::new();
        let router_json = &settings_json["noise_router"];
        let field = |p: &mut Parser, name: &str| p.parse_value(&router_json[name]);
        let barrier = field(&mut parser, "barrier");
        let fluid_level_floodedness = field(&mut parser, "fluid_level_floodedness");
        let fluid_level_spread = field(&mut parser, "fluid_level_spread");
        let lava = field(&mut parser, "lava");
        let temperature = field(&mut parser, "temperature");
        let vegetation = field(&mut parser, "vegetation");
        let continents = field(&mut parser, "continents");
        let erosion = field(&mut parser, "erosion");
        let depth = field(&mut parser, "depth");
        let ridges = field(&mut parser, "ridges");
        let preliminary_surface_level = field(&mut parser, "preliminary_surface_level");
        let final_density = field(&mut parser, "final_density");
        let vein_toggle = field(&mut parser, "vein_toggle");
        let vein_ridged = field(&mut parser, "vein_ridged");
        let vein_gap = field(&mut parser, "vein_gap");
        let router = RouterIds {
            barrier,
            fluid_level_floodedness,
            fluid_level_spread,
            lava,
            temperature,
            vegetation,
            continents,
            erosion,
            depth,
            ridges,
            preliminary_surface_level,
            final_density,
            vein_toggle,
            vein_ridged,
            vein_gap,
        };
        let beardifier = parser.add(Df::Beardifier);
        let full_noise_filler = parser.add(Df::Add(final_density, beardifier));
        let full_noise_node = parser.add(Df::Marker {
            kind: MarkerKind::CacheAllInCell,
            input: full_noise_filler,
        });
        DensityGraph {
            nodes: parser.nodes,
            splines: parser.splines,
            noise_names: parser.noise_names,
            blended_params: parser.blended_params,
            router,
            full_noise_node,
            settings,
            surface_rule_json: settings_json["surface_rule"].clone(),
            spawn_target_json: settings_json["spawn_target"].clone(),
        }
    }

    pub fn build_noise_data(&self, random: &PosFactory) -> NoiseData {
        let mut noises = Vec::with_capacity(self.noise_names.len());
        for name in &self.noise_names {
            let params = noise_parameters(name);
            let mut rng = random.from_hash_of(name);
            noises.push(NormalNoise::create(&mut rng, &params));
        }
        let mut blended = Vec::with_capacity(self.blended_params.len());
        for p in &self.blended_params {
            let mut rng = random.from_hash_of("minecraft:terrain");
            blended.push(BlendedNoise::new(
                &mut rng,
                p.xz_scale,
                p.y_scale,
                p.xz_factor,
                p.y_factor,
                p.smear_scale_multiplier,
            ));
        }
        NoiseData { noises, blended }
    }
}

#[inline]
pub fn mapped_transform(op: MappedOp, input: f64) -> f64 {
    match op {
        MappedOp::Abs => input.abs(),
        MappedOp::Square => input * input,
        MappedOp::Cube => input * input * input,
        MappedOp::HalfNegative => {
            if input > 0.0 {
                input
            } else {
                input * 0.5
            }
        }
        MappedOp::QuarterNegative => {
            if input > 0.0 {
                input
            } else {
                input * 0.25
            }
        }
        MappedOp::Invert => 1.0 / input,
        MappedOp::Squeeze => {
            let c = mth::clamp(input, -1.0, 1.0);
            c / 2.0 - c * c * c / 24.0
        }
    }
}

#[inline]
pub fn rarity_scale(mapper: RarityMapper, rarity_factor: f64) -> f64 {
    match mapper {
        RarityMapper::Type1 => {
            if rarity_factor < -0.5 {
                0.75
            } else if rarity_factor < 0.0 {
                1.0
            } else if rarity_factor < 0.5 {
                1.5
            } else {
                2.0
            }
        }
        RarityMapper::Type2 => {
            if rarity_factor < -0.75 {
                0.5
            } else if rarity_factor < -0.5 {
                0.75
            } else if rarity_factor < 0.5 {
                1.0
            } else if rarity_factor < 0.75 {
                2.0
            } else {
                3.0
            }
        }
    }
}

/// Evaluate a cubic spline; `coord` evaluates the coordinate density function to a double.
pub fn eval_spline(
    spline: &SplineNode,
    coord: &mut dyn FnMut(usize) -> f64,
) -> f64 {
    fn linear_extend(input: f32, location: f32, value: f32, derivative: f32) -> f32 {
        if derivative == 0.0 {
            value
        } else {
            value + derivative * (input - location)
        }
    }
    fn apply(node: &SplineNode, coord: &mut dyn FnMut(usize) -> f64) -> f32 {
        match node {
            SplineNode::Constant(v) => *v,
            SplineNode::Multipoint {
                coordinate,
                locations,
                values,
                derivatives,
            } => {
                let input = coord(*coordinate) as f32;
                let start = mth::binary_search(0, locations.len() as i32, |i| input < locations[i as usize]) - 1;
                let last_index = locations.len() as i32 - 1;
                if start < 0 {
                    return linear_extend(input, locations[0], apply(&values[0], coord), derivatives[0]);
                }
                if start == last_index {
                    let idx = last_index as usize;
                    return linear_extend(input, locations[idx], apply(&values[idx], coord), derivatives[idx]);
                }
                let idx = start as usize;
                let x1 = locations[idx];
                let x2 = locations[idx + 1];
                let t = (input - x1) / (x2 - x1);
                let y1 = apply(&values[idx], coord);
                let y2 = apply(&values[idx + 1], coord);
                let d1 = derivatives[idx];
                let d2 = derivatives[idx + 1];
                let a = d1 * (x2 - x1) - (y2 - y1);
                let b = -d2 * (x2 - x1) + (y2 - y1);
                mth::lerp_f32(t, y1, y2) + t * (1.0f32 - t) * mth::lerp_f32(t, a, b)
            }
        }
    }
    apply(spline, coord) as f64
}

impl DensityGraph {
    /// Evaluation with all markers (`flat_cache`, `interpolated`, caches) stripped, matching
    /// `RandomState`'s `noiseFlattener` climate sampler.
    pub fn flat_eval(&self, noises: &NoiseData, node: usize, x: i32, y: i32, z: i32) -> f64 {
        match self.nodes[node] {
            Df::Constant(v) => v,
            Df::Holder(inner) => self.flat_eval(noises, inner, x, y, z),
            Df::YClampedGradient {
                from_y,
                to_y,
                from_value,
                to_value,
            } => mth::clamped_map(y as f64, from_y as f64, to_y as f64, from_value, to_value),
            Df::Add(a, b) => self.flat_eval(noises, a, x, y, z) + self.flat_eval(noises, b, x, y, z),
            Df::Mul(a, b) => self.flat_eval(noises, a, x, y, z) * self.flat_eval(noises, b, x, y, z),
            Df::Min(a, b) => self.flat_eval(noises, a, x, y, z).min(self.flat_eval(noises, b, x, y, z)),
            Df::Max(a, b) => self.flat_eval(noises, a, x, y, z).max(self.flat_eval(noises, b, x, y, z)),
            Df::MulOrAdd {
                is_add,
                input,
                argument,
            } => {
                let v = self.flat_eval(noises, input, x, y, z);
                if is_add {
                    v + argument
                } else {
                    v * argument
                }
            }
            Df::Clamp { input, min, max } => mth::clamp(self.flat_eval(noises, input, x, y, z), min, max),
            Df::Mapped { op, input } => mapped_transform(op, self.flat_eval(noises, input, x, y, z)),
            Df::Noise { noise, xz_scale, y_scale } => noises.noises[noise].get_value(
                x as f64 * xz_scale,
                y as f64 * y_scale,
                z as f64 * xz_scale,
            ),
            Df::ShiftedNoise {
                shift_x,
                shift_y,
                shift_z,
                xz_scale,
                y_scale,
                noise,
            } => {
                let sx = self.flat_eval(noises, shift_x, x, y, z);
                let sy = self.flat_eval(noises, shift_y, x, y, z);
                let sz = self.flat_eval(noises, shift_z, x, y, z);
                noises.noises[noise].get_value(
                    x as f64 * xz_scale + sx,
                    y as f64 * y_scale + sy,
                    z as f64 * xz_scale + sz,
                )
            }
            Df::ShiftA(noise) => noises.noises[noise].get_value(x as f64 * 0.25, 0.0, z as f64 * 0.25) * 4.0,
            Df::ShiftB(noise) => noises.noises[noise].get_value(z as f64 * 0.25, x as f64 * 0.25, 0.0) * 4.0,
            Df::Shift(noise) => {
                noises.noises[noise].get_value(x as f64 * 0.25, y as f64 * 0.25, z as f64 * 0.25) * 4.0
            }
            Df::OldBlendedNoise(slot) => noises.blended[slot].compute(x, y, z),
            Df::WeirdScaledSampler { input, noise, rarity } => {
                let v = self.flat_eval(noises, input, x, y, z);
                let r = rarity_scale(rarity, v);
                r * noises.noises[noise]
                    .get_value(x as f64 / r, y as f64 / r, z as f64 / r)
                    .abs()
            }
            Df::Spline(id) => {
                let spline = &self.splines[id];
                eval_spline(spline, &mut |node| self.flat_eval(noises, node, x, y, z))
            }
            Df::RangeChoice {
                input,
                min_inclusive,
                max_exclusive,
                when_in_range,
                when_out_of_range,
            } => {
                let v = self.flat_eval(noises, input, x, y, z);
                if v >= min_inclusive && v < max_exclusive {
                    self.flat_eval(noises, when_in_range, x, y, z)
                } else {
                    self.flat_eval(noises, when_out_of_range, x, y, z)
                }
            }
            Df::FindTopSurface {
                density,
                upper_bound,
                lower_bound,
                cell_height,
            } => {
                let top_y = mth::floor(self.flat_eval(noises, upper_bound, x, y, z) / cell_height as f64) * cell_height;
                if top_y <= lower_bound {
                    return lower_bound as f64;
                }
                let mut block_y = top_y;
                while block_y >= lower_bound {
                    if self.flat_eval(noises, density, x, block_y, z) > 0.0 {
                        return block_y as f64;
                    }
                    block_y -= cell_height;
                }
                lower_bound as f64
            }
            Df::Marker { input, .. } => self.flat_eval(noises, input, x, y, z),
            Df::BlendAlpha => 1.0,
            Df::BlendOffset => 0.0,
            Df::BlendDensity(inner) => self.flat_eval(noises, inner, x, y, z),
            Df::Beardifier => 0.0,
        }
    }
}
