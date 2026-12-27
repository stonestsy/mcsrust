//! Faithful port of vanilla `NoiseChunk`, its wrapper caches, `Aquifer` and `OreVeinifier`.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::density::{
    eval_spline, mapped_transform, rarity_scale, Df, DensityGraph, MarkerKind, NoiseData,
};
use super::mth;
use super::random::PosFactory;
use crate::chunk::ChunkPos;

/// Java `DimensionType.WAY_BELOW_MIN_Y` for the 26.1.2 BlockPos packing (MIN_Y = -2032).
const WAY_BELOW_MIN_Y: i32 = -32512;

const SURFACE_SAMPLING_OFFSETS: [(i32, i32); 13] = [
    (0, 0),
    (-2, -1),
    (-1, -1),
    (0, -1),
    (1, -1),
    (-3, 0),
    (-2, 0),
    (-1, 0),
    (1, 0),
    (-2, 1),
    (-1, 1),
    (0, 1),
    (1, 1),
];

fn air_id() -> u16 {
    0
}

fn lava_id() -> u16 {
    static ID: OnceLock<u16> = OnceLock::new();
    *ID.get_or_init(|| mcs_data::default_state("lava").expect("lava default state"))
}

fn water_id() -> u16 {
    static ID: OnceLock<u16> = OnceLock::new();
    *ID.get_or_init(|| mcs_data::default_state("water").expect("water default state"))
}

fn block_id(name: &str) -> u16 {
    mcs_data::default_state(name).unwrap_or_else(|| panic!("missing block state {name}"))
}

#[derive(Clone, Copy, Debug)]
pub struct Ctx {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub is_chunk: bool,
}

impl Ctx {
    #[inline]
    pub fn single(x: i32, y: i32, z: i32) -> Self {
        Ctx {
            x,
            y,
            z,
            is_chunk: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ProviderKind {
    Slice,
    Chunk,
}

#[derive(Clone, Debug)]
struct InterpState {
    slice0: Vec<f64>,
    slice1: Vec<f64>,
    noise000: f64,
    noise001: f64,
    noise100: f64,
    noise101: f64,
    noise010: f64,
    noise011: f64,
    noise110: f64,
    noise111: f64,
    value_xz00: f64,
    value_xz10: f64,
    value_xz01: f64,
    value_xz11: f64,
    value_z0: f64,
    value_z1: f64,
    value: f64,
}

impl InterpState {
    fn new(cell_count_xz: i32, cell_count_y: i32) -> Self {
        let len = ((cell_count_xz + 1) * (cell_count_y + 1)) as usize;
        InterpState {
            slice0: vec![0.0; len],
            slice1: vec![0.0; len],
            noise000: 0.0,
            noise001: 0.0,
            noise100: 0.0,
            noise101: 0.0,
            noise010: 0.0,
            noise011: 0.0,
            noise110: 0.0,
            noise111: 0.0,
            value_xz00: 0.0,
            value_xz10: 0.0,
            value_xz01: 0.0,
            value_xz11: 0.0,
            value_z0: 0.0,
            value_z1: 0.0,
            value: 0.0,
        }
    }

    fn select(&mut self, cell_y_index: i32, cell_z_index: i32, cell_count_y: i32) {
        let row = (cell_count_y + 1) as usize;
        let cz = cell_z_index as usize;
        let cy = cell_y_index as usize;
        let idx = |cz: usize, cy: usize| cz * row + cy;
        self.noise000 = self.slice0[idx(cz, cy)];
        self.noise001 = self.slice0[idx(cz + 1, cy)];
        self.noise100 = self.slice1[idx(cz, cy)];
        self.noise101 = self.slice1[idx(cz + 1, cy)];
        self.noise010 = self.slice0[idx(cz, cy + 1)];
        self.noise011 = self.slice0[idx(cz + 1, cy + 1)];
        self.noise110 = self.slice1[idx(cz, cy + 1)];
        self.noise111 = self.slice1[idx(cz + 1, cy + 1)];
    }

    fn update_y(&mut self, factor_y: f64) {
        self.value_xz00 = mth::lerp(factor_y, self.noise000, self.noise010);
        self.value_xz10 = mth::lerp(factor_y, self.noise100, self.noise110);
        self.value_xz01 = mth::lerp(factor_y, self.noise001, self.noise011);
        self.value_xz11 = mth::lerp(factor_y, self.noise101, self.noise111);
    }

    fn update_x(&mut self, factor_x: f64) {
        self.value_z0 = mth::lerp(factor_x, self.value_xz00, self.value_xz10);
        self.value_z1 = mth::lerp(factor_x, self.value_xz01, self.value_xz11);
    }

    fn update_z(&mut self, factor_z: f64) {
        self.value = mth::lerp(factor_z, self.value_z0, self.value_z1);
    }
}

#[derive(Clone, Debug)]
enum WrapState {
    Interpolated(InterpState),
    FlatCache { values: Vec<f64>, filled: bool },
    Cache2D { last_pos: i64, last_value: f64 },
    CacheOnce {
        last_counter: i64,
        last_array_counter: i64,
        last_value: f64,
        last_array: Option<Vec<f64>>,
    },
    CacheAllInCell { values: Vec<f64> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FluidStatus {
    fluid_level: i32,
    fluid_type: u16,
}

impl FluidStatus {
    fn at(&self, block_y: i32) -> u16 {
        if block_y < self.fluid_level {
            self.fluid_type
        } else {
            air_id()
        }
    }
}

struct AquiferState {
    positional: PosFactory,
    aquifer_cache: Vec<Option<FluidStatus>>,
    location_cache: Vec<Option<(i32, i32, i32)>>,
    should_schedule_fluid_update: bool,
    skip_sampling_above_y: i32,
    min_grid_x: i32,
    min_grid_y: i32,
    min_grid_z: i32,
    grid_size_x: i32,
    grid_size_z: i32,
}

#[inline]
fn similarity(distance_sqr1: i32, distance_sqr2: i32) -> f64 {
    1.0 - (distance_sqr2 as f64 - distance_sqr1 as f64) / 25.0
}

fn flowing_update_similarity() -> f64 {
    similarity(10 * 10, 12 * 12)
}

pub struct NoiseChunk<'a> {
    pub graph: &'a DensityGraph,
    pub noises: &'a NoiseData,
    ore_random: PosFactory,
    cell_width: i32,
    cell_height: i32,
    cell_count_xz: i32,
    cell_count_y: i32,
    cell_noise_min_y: i32,
    first_cell_x: i32,
    first_cell_z: i32,
    first_noise_x: i32,
    first_noise_z: i32,
    noise_size_xz: i32,
    interpolating: bool,
    filling_cell: bool,
    cell_start_block_x: i32,
    cell_start_block_y: i32,
    cell_start_block_z: i32,
    in_cell_x: i32,
    in_cell_y: i32,
    in_cell_z: i32,
    interpolation_counter: i64,
    array_interpolation_counter: i64,
    array_index: usize,
    states: Vec<Option<WrapState>>,
    interpolators: Vec<usize>,
    cell_caches: Vec<usize>,
    aquifer: Option<AquiferState>,
    preliminary_cache: HashMap<(i32, i32), i32>,
}

impl<'a> NoiseChunk<'a> {
    pub fn new(
        graph: &'a DensityGraph,
        noises: &'a NoiseData,
        pos: ChunkPos,
        aquifer_random: PosFactory,
        ore_random: PosFactory,
    ) -> Self {
        let settings = &graph.settings;
        let cell_width = settings.cell_width();
        let cell_height = settings.cell_height();
        let cell_count_xz = 16 / cell_width;
        let cell_count_y = mth::floor_div(settings.height, cell_height);
        let cell_noise_min_y = mth::floor_div(settings.min_y, cell_height);
        let chunk_min_x = pos.x << 4;
        let chunk_min_z = pos.z << 4;
        let first_cell_x = mth::floor_div(chunk_min_x, cell_width);
        let first_cell_z = mth::floor_div(chunk_min_z, cell_width);
        let first_noise_x = chunk_min_x >> 2;
        let first_noise_z = chunk_min_z >> 2;
        let noise_size_xz = (cell_count_xz * cell_width) >> 2;
        let size_xz = (noise_size_xz + 1) as usize;
        let mut states: Vec<Option<WrapState>> = (0..graph.nodes.len()).map(|_| None).collect();
        let mut interpolators = Vec::new();
        let mut cell_caches = Vec::new();
        for (i, node) in graph.nodes.iter().enumerate() {
            if let Df::Marker { kind, .. } = *node {
                match kind {
                    MarkerKind::Interpolated => {
                        states[i] = Some(WrapState::Interpolated(InterpState::new(cell_count_xz, cell_count_y)));
                        interpolators.push(i);
                    }
                    MarkerKind::FlatCache => {
                        states[i] = Some(WrapState::FlatCache {
                            values: vec![0.0; size_xz * size_xz],
                            filled: false,
                        });
                    }
                    MarkerKind::Cache2D => {
                        states[i] = Some(WrapState::Cache2D {
                            last_pos: i64::MIN,
                            last_value: 0.0,
                        });
                    }
                    MarkerKind::CacheOnce => {
                        states[i] = Some(WrapState::CacheOnce {
                            last_counter: 0,
                            last_array_counter: 0,
                            last_value: 0.0,
                            last_array: None,
                        });
                    }
                    MarkerKind::CacheAllInCell => {
                        states[i] = Some(WrapState::CacheAllInCell {
                            values: vec![0.0; (cell_width * cell_width * cell_height) as usize],
                        });
                        cell_caches.push(i);
                    }
                }
            }
        }
        let mut chunk = NoiseChunk {
            graph,
            noises,
            ore_random,
            cell_width,
            cell_height,
            cell_count_xz,
            cell_count_y,
            cell_noise_min_y,
            first_cell_x,
            first_cell_z,
            first_noise_x,
            first_noise_z,
            noise_size_xz,
            interpolating: false,
            filling_cell: false,
            cell_start_block_x: 0,
            cell_start_block_y: 0,
            cell_start_block_z: 0,
            in_cell_x: 0,
            in_cell_y: 0,
            in_cell_z: 0,
            interpolation_counter: 0,
            array_interpolation_counter: 0,
            array_index: 0,
            states,
            interpolators,
            cell_caches,
            aquifer: None,
            preliminary_cache: HashMap::new(),
        };
        if graph.settings.aquifers_enabled {
            chunk.init_aquifer(pos, aquifer_random);
        }
        chunk
    }

    #[inline]
    pub fn cell_width(&self) -> i32 {
        self.cell_width
    }

    #[inline]
    pub fn cell_height(&self) -> i32 {
        self.cell_height
    }

    #[inline]
    fn chunk_ctx(&self) -> Ctx {
        Ctx {
            x: self.cell_start_block_x + self.in_cell_x,
            y: self.cell_start_block_y + self.in_cell_y,
            z: self.cell_start_block_z + self.in_cell_z,
            is_chunk: true,
        }
    }

    fn init_aquifer(&mut self, pos: ChunkPos, positional: PosFactory) {
        let min_block_x = pos.x << 4;
        let max_block_x = min_block_x + 15;
        let min_block_z = pos.z << 4;
        let max_block_z = min_block_z + 15;
        let min_block_y = self.graph.settings.min_y;
        let y_block_size = self.graph.settings.height;
        let grid_x = |b: i32| b >> 4;
        let grid_z = |b: i32| b >> 4;
        let grid_y = |b: i32| mth::floor_div(b, 12);
        let from_grid_x = |g: i32, off: i32| (g << 4) + off;
        let from_grid_z = |g: i32, off: i32| (g << 4) + off;
        let from_grid_y = |g: i32, off: i32| g * 12 + off;
        let min_grid_x = grid_x(min_block_x - 5);
        let max_grid_x = grid_x(max_block_x - 5) + 1;
        let grid_size_x = max_grid_x - min_grid_x + 1;
        let min_grid_y = grid_y(min_block_y + 1) - 1;
        let max_grid_y = grid_y(min_block_y + y_block_size + 1) + 1;
        let grid_size_y = max_grid_y - min_grid_y + 1;
        let min_grid_z = grid_z(min_block_z - 5);
        let max_grid_z = grid_z(max_block_z - 5) + 1;
        let grid_size_z = max_grid_z - min_grid_z + 1;
        let total = (grid_size_x * grid_size_y * grid_size_z) as usize;
        let max_prelim = self.max_preliminary_surface_level(
            from_grid_x(min_grid_x, 0),
            from_grid_z(min_grid_z, 0),
            from_grid_x(max_grid_x, 9),
            from_grid_z(max_grid_z, 9),
        );
        let max_adjusted = max_prelim + 8;
        let skip_sampling_above_grid_y = grid_y(max_adjusted + 12) + 1;
        let skip_sampling_above_y = from_grid_y(skip_sampling_above_grid_y, 11) - 1;
        self.aquifer = Some(AquiferState {
            positional,
            aquifer_cache: vec![None; total],
            location_cache: vec![None; total],
            should_schedule_fluid_update: false,
            skip_sampling_above_y,
            min_grid_x,
            min_grid_y,
            min_grid_z,
            grid_size_x,
            grid_size_z,
        });
    }

    pub fn preliminary_surface_level(&mut self, sample_x: i32, sample_z: i32) -> i32 {
        let quantized_x = (sample_x >> 2) << 2;
        let quantized_z = (sample_z >> 2) << 2;
        if let Some(v) = self.preliminary_cache.get(&(quantized_x, quantized_z)) {
            return *v;
        }
        let node = self.graph.router.preliminary_surface_level;
        let val = mth::floor(self.eval(node, Ctx::single(quantized_x, 0, quantized_z)));
        self.preliminary_cache.insert((quantized_x, quantized_z), val);
        val
    }

    pub fn max_preliminary_surface_level(&mut self, min_block_x: i32, min_block_z: i32, max_block_x: i32, max_block_z: i32) -> i32 {
        let mut max_y = i32::MIN;
        let mut block_z = min_block_z;
        while block_z <= max_block_z {
            let mut block_x = min_block_x;
            while block_x <= max_block_x {
                let surface = self.preliminary_surface_level(block_x, block_z);
                if surface > max_y {
                    max_y = surface;
                }
                block_x += 4;
            }
            block_z += 4;
        }
        max_y
    }

    fn ensure_flat_cache(&mut self, node: usize) {
        let need = match &self.states[node] {
            Some(WrapState::FlatCache { filled, .. }) => !*filled,
            _ => false,
        };
        if !need {
            return;
        }
        let inner = match self.graph.nodes[node] {
            Df::Marker { input, .. } => input,
            _ => unreachable!("flat cache marker"),
        };
        let size = (self.noise_size_xz + 1) as usize;
        let mut values = vec![0.0; size * size];
        for x in 0..size {
            let quart_x = self.first_noise_x + x as i32;
            let block_x = quart_x << 2;
            for z in 0..size {
                let quart_z = self.first_noise_z + z as i32;
                let block_z = quart_z << 2;
                values[x + z * size] = self.eval(inner, Ctx::single(block_x, 0, block_z));
            }
        }
        if let Some(WrapState::FlatCache { values: v, filled }) = &mut self.states[node] {
            *v = values;
            *filled = true;
        }
    }

    pub fn eval(&mut self, node: usize, ctx: Ctx) -> f64 {
        let graph = self.graph;
        match graph.nodes[node] {
            Df::Constant(v) => v,
            Df::Holder(inner) => self.eval(inner, ctx),
            Df::YClampedGradient {
                from_y,
                to_y,
                from_value,
                to_value,
            } => mth::clamped_map(ctx.y as f64, from_y as f64, to_y as f64, from_value, to_value),
            Df::Add(a, b) => self.eval(a, ctx) + self.eval(b, ctx),
            Df::Mul(a, b) => self.eval(a, ctx) * self.eval(b, ctx),
            Df::Min(a, b) => {
                let va = self.eval(a, ctx);
                let vb = self.eval(b, ctx);
                va.min(vb)
            }
            Df::Max(a, b) => {
                let va = self.eval(a, ctx);
                let vb = self.eval(b, ctx);
                va.max(vb)
            }
            Df::MulOrAdd {
                is_add,
                input,
                argument,
            } => {
                let v = self.eval(input, ctx);
                if is_add {
                    v + argument
                } else {
                    v * argument
                }
            }
            Df::Clamp { input, min, max } => mth::clamp(self.eval(input, ctx), min, max),
            Df::Mapped { op, input } => mapped_transform(op, self.eval(input, ctx)),
            Df::Noise { noise, xz_scale, y_scale } => self.noises.noises[noise].get_value(
                ctx.x as f64 * xz_scale,
                ctx.y as f64 * y_scale,
                ctx.z as f64 * xz_scale,
            ),
            Df::ShiftedNoise {
                shift_x,
                shift_y,
                shift_z,
                xz_scale,
                y_scale,
                noise,
            } => {
                let sx = self.eval(shift_x, ctx);
                let sy = self.eval(shift_y, ctx);
                let sz = self.eval(shift_z, ctx);
                self.noises.noises[noise].get_value(
                    ctx.x as f64 * xz_scale + sx,
                    ctx.y as f64 * y_scale + sy,
                    ctx.z as f64 * xz_scale + sz,
                )
            }
            Df::ShiftA(noise) => {
                self.noises.noises[noise].get_value(ctx.x as f64 * 0.25, 0.0, ctx.z as f64 * 0.25) * 4.0
            }
            Df::ShiftB(noise) => {
                self.noises.noises[noise].get_value(ctx.z as f64 * 0.25, ctx.x as f64 * 0.25, 0.0) * 4.0
            }
            Df::Shift(noise) => {
                self.noises.noises[noise].get_value(ctx.x as f64 * 0.25, ctx.y as f64 * 0.25, ctx.z as f64 * 0.25)
                    * 4.0
            }
            Df::OldBlendedNoise(slot) => self.noises.blended[slot].compute(ctx.x, ctx.y, ctx.z),
            Df::WeirdScaledSampler { input, noise, rarity } => {
                let v = self.eval(input, ctx);
                let r = rarity_scale(rarity, v);
                r * self.noises.noises[noise]
                    .get_value(ctx.x as f64 / r, ctx.y as f64 / r, ctx.z as f64 / r)
                    .abs()
            }
            Df::Spline(id) => {
                let spline = &graph.splines[id];
                eval_spline(spline, &mut |n| self.eval(n, ctx))
            }
            Df::RangeChoice {
                input,
                min_inclusive,
                max_exclusive,
                when_in_range,
                when_out_of_range,
            } => {
                let v = self.eval(input, ctx);
                if v >= min_inclusive && v < max_exclusive {
                    self.eval(when_in_range, ctx)
                } else {
                    self.eval(when_out_of_range, ctx)
                }
            }
            Df::FindTopSurface {
                density,
                upper_bound,
                lower_bound,
                cell_height,
            } => {
                let top_y = mth::floor(self.eval(upper_bound, ctx) / cell_height as f64) * cell_height;
                if top_y <= lower_bound {
                    return lower_bound as f64;
                }
                let mut block_y = top_y;
                while block_y >= lower_bound {
                    if self.eval(density, Ctx::single(ctx.x, block_y, ctx.z)) > 0.0 {
                        return block_y as f64;
                    }
                    block_y -= cell_height;
                }
                lower_bound as f64
            }
            Df::Marker { kind, input } => match kind {
                MarkerKind::Interpolated => {
                    if !ctx.is_chunk {
                        return self.eval(input, ctx);
                    }
                    if !self.interpolating {
                        panic!("Trying to sample interpolator outside the interpolation loop");
                    }
                    if self.filling_cell {
                        let st = match &self.states[node] {
                            Some(WrapState::Interpolated(st)) => st,
                            _ => unreachable!("interpolated state"),
                        };
                        mth::lerp3(
                            self.in_cell_x as f64 / self.cell_width as f64,
                            self.in_cell_y as f64 / self.cell_height as f64,
                            self.in_cell_z as f64 / self.cell_width as f64,
                            st.noise000,
                            st.noise100,
                            st.noise010,
                            st.noise110,
                            st.noise001,
                            st.noise101,
                            st.noise011,
                            st.noise111,
                        )
                    } else {
                        match &self.states[node] {
                            Some(WrapState::Interpolated(st)) => st.value,
                            _ => unreachable!("interpolated state"),
                        }
                    }
                }
                MarkerKind::FlatCache => {
                    self.ensure_flat_cache(node);
                    let quart_x = ctx.x >> 2;
                    let quart_z = ctx.z >> 2;
                    let x = quart_x - self.first_noise_x;
                    let z = quart_z - self.first_noise_z;
                    let size = self.noise_size_xz + 1;
                    if x >= 0 && z >= 0 && x < size && z < size {
                        match &self.states[node] {
                            Some(WrapState::FlatCache { values, .. }) => values[(x + z * size) as usize],
                            _ => unreachable!("flat cache state"),
                        }
                    } else {
                        self.eval(input, ctx)
                    }
                }
                MarkerKind::Cache2D => {
                    let pos2d = ((ctx.x as u32 as u64) | ((ctx.z as u32 as u64) << 32)) as i64;
                    if let Some(WrapState::Cache2D { last_pos, last_value }) = &self.states[node] {
                        if *last_pos == pos2d {
                            return *last_value;
                        }
                    }
                    let value = self.eval(input, ctx);
                    if let Some(WrapState::Cache2D { last_pos, last_value }) = &mut self.states[node] {
                        *last_pos = pos2d;
                        *last_value = value;
                    }
                    value
                }
                MarkerKind::CacheOnce => {
                    if !ctx.is_chunk {
                        return self.eval(input, ctx);
                    }
                    if let Some(WrapState::CacheOnce {
                        last_array,
                        last_array_counter,
                        ..
                    }) = &self.states[node]
                    {
                        if *last_array_counter == self.array_interpolation_counter {
                            if let Some(arr) = last_array {
                                return arr[self.array_index];
                            }
                        }
                    }
                    if let Some(WrapState::CacheOnce { last_counter, last_value, .. }) = &self.states[node] {
                        if *last_counter == self.interpolation_counter {
                            return *last_value;
                        }
                    }
                    let value = self.eval(input, ctx);
                    if let Some(WrapState::CacheOnce { last_counter, last_value, .. }) = &mut self.states[node] {
                        *last_counter = self.interpolation_counter;
                        *last_value = value;
                    }
                    value
                }
                MarkerKind::CacheAllInCell => {
                    if !ctx.is_chunk {
                        return self.eval(input, ctx);
                    }
                    if !self.interpolating {
                        panic!("Trying to sample interpolator outside the interpolation loop");
                    }
                    let xi = self.in_cell_x;
                    let yi = self.in_cell_y;
                    let zi = self.in_cell_z;
                    if xi >= 0
                        && yi >= 0
                        && zi >= 0
                        && xi < self.cell_width
                        && yi < self.cell_height
                        && zi < self.cell_width
                    {
                        let idx = (((self.cell_height - 1 - yi) as usize * self.cell_width as usize + xi as usize)
                            * self.cell_width as usize)
                            + zi as usize;
                        match &self.states[node] {
                            Some(WrapState::CacheAllInCell { values }) => values[idx],
                            _ => unreachable!("cache all in cell state"),
                        }
                    } else {
                        self.eval(input, ctx)
                    }
                }
            },
            Df::BlendAlpha => 1.0,
            Df::BlendOffset => 0.0,
            Df::BlendDensity(inner) => self.eval(inner, ctx),
            Df::Beardifier => 0.0,
        }
    }

    fn provider_fill_all_directly(&mut self, out: &mut [f64], node: usize, provider: ProviderKind) {
        match provider {
            ProviderKind::Slice => {
                let rows = self.cell_count_y + 1;
                for cell_y_index in 0..rows {
                    self.cell_start_block_y = (cell_y_index + self.cell_noise_min_y) * self.cell_height;
                    self.interpolation_counter += 1;
                    self.in_cell_y = 0;
                    self.array_index = cell_y_index as usize;
                    let ctx = self.chunk_ctx();
                    out[cell_y_index as usize] = self.eval(node, ctx);
                }
            }
            ProviderKind::Chunk => {
                self.array_index = 0;
                let height = self.cell_height;
                let width = self.cell_width;
                for y_in_cell in (0..height).rev() {
                    self.in_cell_y = y_in_cell;
                    for x_in_cell in 0..width {
                        self.in_cell_x = x_in_cell;
                        for z_in_cell in 0..width {
                            self.in_cell_z = z_in_cell;
                            let ctx = self.chunk_ctx();
                            let value = self.eval(node, ctx);
                            out[self.array_index] = value;
                            self.array_index += 1;
                        }
                    }
                }
            }
        }
    }

    fn set_for_index(&mut self, index: usize, provider: ProviderKind) {
        match provider {
            ProviderKind::Slice => {
                let cell_y_index = index as i32;
                self.cell_start_block_y = (cell_y_index + self.cell_noise_min_y) * self.cell_height;
                self.interpolation_counter += 1;
                self.in_cell_y = 0;
                self.array_index = index;
            }
            ProviderKind::Chunk => {
                let cw = self.cell_width;
                let z_in_cell = mth::floor_mod(index as i32, cw);
                let xy_index = mth::floor_div(index as i32, cw);
                let x_in_cell = mth::floor_mod(xy_index, cw);
                let y_in_cell = self.cell_height - 1 - mth::floor_div(xy_index, cw);
                self.in_cell_x = x_in_cell;
                self.in_cell_y = y_in_cell;
                self.in_cell_z = z_in_cell;
                self.array_index = index;
            }
        }
    }

    fn fill_array(&mut self, node: usize, out: &mut [f64], provider: ProviderKind) {
        let graph = self.graph;
        match graph.nodes[node] {
            Df::Constant(v) => out.fill(v),
            Df::Holder(inner) => self.fill_array(inner, out, provider),
            Df::Beardifier | Df::BlendOffset => out.fill(0.0),
            Df::BlendAlpha => out.fill(1.0),
            Df::BlendDensity(inner) => {
                self.fill_array(inner, out, provider);
                for i in 0..out.len() {
                    self.set_for_index(i, provider);
                }
            }
            Df::Mapped { op, input } => {
                self.fill_array(input, out, provider);
                for v in out.iter_mut() {
                    *v = mapped_transform(op, *v);
                }
            }
            Df::Clamp { input, min, max } => {
                self.fill_array(input, out, provider);
                for v in out.iter_mut() {
                    *v = mth::clamp(*v, min, max);
                }
            }
            Df::MulOrAdd {
                is_add,
                input,
                argument,
            } => {
                self.fill_array(input, out, provider);
                if is_add {
                    for v in out.iter_mut() {
                        *v += argument;
                    }
                } else {
                    for v in out.iter_mut() {
                        *v *= argument;
                    }
                }
            }
            Df::Add(a, b) => {
                self.fill_array(a, out, provider);
                let mut v2 = vec![0.0; out.len()];
                self.fill_array(b, &mut v2, provider);
                for i in 0..out.len() {
                    out[i] += v2[i];
                }
            }
            Df::Mul(a, b) => {
                self.fill_array(a, out, provider);
                for i in 0..out.len() {
                    let v = out[i];
                    if v == 0.0 {
                        out[i] = 0.0;
                    } else {
                        self.set_for_index(i, provider);
                        let ctx = self.chunk_ctx();
                        let v2 = self.eval(b, ctx);
                        out[i] = v * v2;
                    }
                }
            }
            Df::Min(a, b) => {
                self.fill_array(a, out, provider);
                for i in 0..out.len() {
                    let v = out[i];
                    self.set_for_index(i, provider);
                    let ctx = self.chunk_ctx();
                    let v2 = self.eval(b, ctx);
                    out[i] = v.min(v2);
                }
            }
            Df::Max(a, b) => {
                self.fill_array(a, out, provider);
                for i in 0..out.len() {
                    let v = out[i];
                    self.set_for_index(i, provider);
                    let ctx = self.chunk_ctx();
                    let v2 = self.eval(b, ctx);
                    out[i] = v.max(v2);
                }
            }
            Df::RangeChoice {
                input,
                min_inclusive,
                max_exclusive,
                when_in_range,
                when_out_of_range,
            } => {
                self.fill_array(input, out, provider);
                for i in 0..out.len() {
                    let v = out[i];
                    self.set_for_index(i, provider);
                    let ctx = self.chunk_ctx();
                    if v >= min_inclusive && v < max_exclusive {
                        out[i] = self.eval(when_in_range, ctx);
                    } else {
                        out[i] = self.eval(when_out_of_range, ctx);
                    }
                }
            }
            Df::WeirdScaledSampler { input, noise, rarity } => {
                self.fill_array(input, out, provider);
                for i in 0..out.len() {
                    let v = out[i];
                    self.set_for_index(i, provider);
                    let ctx = self.chunk_ctx();
                    let r = rarity_scale(rarity, v);
                    out[i] = r
                        * self.noises.noises[noise]
                            .get_value(ctx.x as f64 / r, ctx.y as f64 / r, ctx.z as f64 / r)
                            .abs();
                }
            }
            Df::Marker { kind, input } => match kind {
                MarkerKind::Interpolated => {
                    if self.filling_cell {
                        self.provider_fill_all_directly(out, node, provider);
                    } else {
                        self.fill_array(input, out, provider);
                    }
                }
                MarkerKind::FlatCache => {
                    self.provider_fill_all_directly(out, node, provider);
                }
                MarkerKind::Cache2D => {
                    self.fill_array(input, out, provider);
                }
                MarkerKind::CacheOnce => {
                    let mut reused = false;
                    if let Some(WrapState::CacheOnce {
                        last_array,
                        last_array_counter,
                        ..
                    }) = &self.states[node]
                    {
                        if *last_array_counter == self.array_interpolation_counter {
                            if let Some(arr) = last_array {
                                if arr.len() == out.len() {
                                    out.copy_from_slice(arr);
                                    reused = true;
                                }
                            }
                        }
                    }
                    if !reused {
                        self.fill_array(input, out, provider);
                        if let Some(WrapState::CacheOnce {
                            last_array,
                            last_array_counter,
                            ..
                        }) = &mut self.states[node]
                        {
                            *last_array = Some(out.to_vec());
                            *last_array_counter = self.array_interpolation_counter;
                        }
                    }
                }
                MarkerKind::CacheAllInCell => {
                    self.provider_fill_all_directly(out, node, provider);
                }
            },
            Df::YClampedGradient { .. }
            | Df::Noise { .. }
            | Df::ShiftedNoise { .. }
            | Df::ShiftA(_)
            | Df::ShiftB(_)
            | Df::Shift(_)
            | Df::OldBlendedNoise(_)
            | Df::Spline(_)
            | Df::FindTopSurface { .. } => {
                self.provider_fill_all_directly(out, node, provider);
            }
        }
    }

    fn fill_slice(&mut self, slice0: bool, cell_x: i32) {
        self.cell_start_block_x = cell_x * self.cell_width;
        self.in_cell_x = 0;
        let slice_len = (self.cell_count_y + 1) as usize;
        let interps = self.interpolators.clone();
        for cell_z_index in 0..=self.cell_count_xz {
            let cell_z = self.first_cell_z + cell_z_index;
            self.cell_start_block_z = cell_z * self.cell_width;
            self.in_cell_z = 0;
            self.array_interpolation_counter += 1;
            for &node in &interps {
                let inner = match self.graph.nodes[node] {
                    Df::Marker { input, .. } => input,
                    _ => unreachable!("interpolator marker"),
                };
                let mut tmp = vec![0.0; slice_len];
                self.fill_array(inner, &mut tmp, ProviderKind::Slice);
                let offset = cell_z_index as usize * slice_len;
                if let Some(WrapState::Interpolated(st)) = &mut self.states[node] {
                    let dst = if slice0 { &mut st.slice0 } else { &mut st.slice1 };
                    dst[offset..offset + slice_len].copy_from_slice(&tmp);
                }
            }
        }
        self.array_interpolation_counter += 1;
    }

    pub fn initialize_for_first_cell_x(&mut self) {
        if self.interpolating {
            panic!("Staring interpolation twice");
        }
        self.interpolating = true;
        self.interpolation_counter = 0;
        self.fill_slice(true, self.first_cell_x);
    }

    pub fn advance_cell_x(&mut self, cell_x_index: i32) {
        self.fill_slice(false, self.first_cell_x + cell_x_index + 1);
        self.cell_start_block_x = (self.first_cell_x + cell_x_index) * self.cell_width;
    }

    pub fn select_cell_yz(&mut self, cell_y_index: i32, cell_z_index: i32) {
        let cell_count_y = self.cell_count_y;
        let interps = self.interpolators.clone();
        for node in interps {
            if let Some(WrapState::Interpolated(st)) = &mut self.states[node] {
                st.select(cell_y_index, cell_z_index, cell_count_y);
            }
        }
        self.filling_cell = true;
        self.cell_start_block_y = (cell_y_index + self.cell_noise_min_y) * self.cell_height;
        self.cell_start_block_z = (self.first_cell_z + cell_z_index) * self.cell_width;
        self.array_interpolation_counter += 1;
        let caches = self.cell_caches.clone();
        for node in caches {
            let inner = match self.graph.nodes[node] {
                Df::Marker { input, .. } => input,
                _ => unreachable!("cell cache marker"),
            };
            let mut values = vec![0.0; (self.cell_width * self.cell_width * self.cell_height) as usize];
            self.fill_array(inner, &mut values, ProviderKind::Chunk);
            if let Some(WrapState::CacheAllInCell { values: v }) = &mut self.states[node] {
                *v = values;
            }
        }
        self.array_interpolation_counter += 1;
        self.filling_cell = false;
    }

    pub fn update_for_y(&mut self, pos_y: i32, factor_y: f64) {
        self.in_cell_y = pos_y - self.cell_start_block_y;
        for node in &self.interpolators {
            if let Some(WrapState::Interpolated(st)) = &mut self.states[*node] {
                st.update_y(factor_y);
            }
        }
    }

    pub fn update_for_x(&mut self, pos_x: i32, factor_x: f64) {
        self.in_cell_x = pos_x - self.cell_start_block_x;
        for node in &self.interpolators {
            if let Some(WrapState::Interpolated(st)) = &mut self.states[*node] {
                st.update_x(factor_x);
            }
        }
    }

    pub fn update_for_z(&mut self, pos_z: i32, factor_z: f64) {
        self.in_cell_z = pos_z - self.cell_start_block_z;
        self.interpolation_counter += 1;
        for node in &self.interpolators {
            if let Some(WrapState::Interpolated(st)) = &mut self.states[*node] {
                st.update_z(factor_z);
            }
        }
    }

    pub fn stop_interpolation(&mut self) {
        if !self.interpolating {
            panic!("Staring interpolation twice");
        }
        self.interpolating = false;
    }

    pub fn swap_slices(&mut self) {
        for node in &self.interpolators {
            if let Some(WrapState::Interpolated(st)) = &mut self.states[*node] {
                std::mem::swap(&mut st.slice0, &mut st.slice1);
            }
        }
    }

    // ------------------------------------------------------------------
    // Aquifer
    // ------------------------------------------------------------------

    fn aq_grid_index(&self, gx: i32, gy: i32, gz: i32) -> usize {
        let aq = self.aquifer.as_ref().expect("aquifer");
        (((gy - aq.min_grid_y) * aq.grid_size_z + (gz - aq.min_grid_z)) * aq.grid_size_x + (gx - aq.min_grid_x))
            as usize
    }

    fn global_fluid(&self, _x: i32, y: i32, _z: i32) -> FluidStatus {
        let sea_level = self.graph.settings.sea_level;
        if y < (-54).min(sea_level) {
            FluidStatus {
                fluid_level: -54,
                fluid_type: lava_id(),
            }
        } else {
            FluidStatus {
                fluid_level: sea_level,
                fluid_type: water_id(),
            }
        }
    }

    fn aq_get_status(&mut self, index: usize) -> FluidStatus {
        if let Some(status) = self.aquifer.as_ref().expect("aquifer").aquifer_cache[index] {
            return status;
        }
        let (x, y, z) = self.aquifer.as_ref().expect("aquifer").location_cache[index]
            .expect("aquifer location cached");
        let status = self.aq_compute_fluid(x, y, z);
        self.aquifer.as_mut().expect("aquifer").aquifer_cache[index] = Some(status);
        status
    }

    fn is_deep_dark_region(&mut self, ctx: Ctx) -> bool {
        let erosion = self.eval(self.graph.router.erosion, ctx);
        let depth = self.eval(self.graph.router.depth, ctx);
        erosion < (-0.225f32 as f64) && depth > (0.9f32 as f64)
    }

    fn aq_compute_fluid(&mut self, x: i32, y: i32, z: i32) -> FluidStatus {
        let global_fluid = self.global_fluid(x, y, z);
        let mut lowest_preliminary_surface = i32::MAX;
        let top_of_acquifer_cell = y + 12;
        let bottom_of_acquifer_cell = y - 12;
        let mut surface_at_center_is_under_global_fluid_level = false;
        for (ox, oz) in SURFACE_SAMPLING_OFFSETS {
            let sample_x = x + (ox << 4);
            let sample_z = z + (oz << 4);
            let preliminary_surface_level = self.preliminary_surface_level(sample_x, sample_z);
            let adjusted_surface_level = preliminary_surface_level + 8;
            let start = ox == 0 && oz == 0;
            if start && bottom_of_acquifer_cell > adjusted_surface_level {
                return global_fluid;
            }
            let top_pokes = top_of_acquifer_cell > adjusted_surface_level;
            if top_pokes || start {
                let global_at_surface = self.global_fluid(sample_x, adjusted_surface_level, sample_z);
                if global_at_surface.at(adjusted_surface_level) != air_id() {
                    if start {
                        surface_at_center_is_under_global_fluid_level = true;
                    }
                    if top_pokes {
                        return global_at_surface;
                    }
                }
            }
            if preliminary_surface_level < lowest_preliminary_surface {
                lowest_preliminary_surface = preliminary_surface_level;
            }
        }
        let fluid_surface_level = self.aq_compute_surface_level(
            x,
            y,
            z,
            global_fluid,
            lowest_preliminary_surface,
            surface_at_center_is_under_global_fluid_level,
        );
        let fluid_type = self.aq_compute_fluid_type(x, y, z, global_fluid, fluid_surface_level);
        FluidStatus {
            fluid_level: fluid_surface_level,
            fluid_type,
        }
    }

    fn aq_compute_surface_level(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        global_fluid: FluidStatus,
        lowest_preliminary_surface: i32,
        surface_at_center_is_under_global_fluid_level: bool,
    ) -> i32 {
        let ctx = Ctx::single(x, y, z);
        let (partially_floodedness, fully_floodedness) = if self.is_deep_dark_region(ctx) {
            (-1.0, -1.0)
        } else {
            let distance_below_surface = lowest_preliminary_surface + 8 - y;
            let floodedness_factor = if surface_at_center_is_under_global_fluid_level {
                mth::clamped_map(distance_below_surface as f64, 0.0, 64.0, 1.0, 0.0)
            } else {
                0.0
            };
            let floodedness_noise = mth::clamp(
                self.eval(self.graph.router.fluid_level_floodedness, ctx),
                -1.0,
                1.0,
            );
            let fully_flooded_threshold = mth::map(floodedness_factor, 1.0, 0.0, -0.3, 0.8);
            let partially_flooded_threshold = mth::map(floodedness_factor, 1.0, 0.0, -0.8, 0.4);
            (
                floodedness_noise - partially_flooded_threshold,
                floodedness_noise - fully_flooded_threshold,
            )
        };
        if fully_floodedness > 0.0 {
            global_fluid.fluid_level
        } else if partially_floodedness > 0.0 {
            self.aq_compute_randomized_fluid_surface_level(x, y, z, lowest_preliminary_surface)
        } else {
            WAY_BELOW_MIN_Y
        }
    }

    fn aq_compute_randomized_fluid_surface_level(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        lowest_preliminary_surface: i32,
    ) -> i32 {
        let fluid_level_cell_x = mth::floor_div(x, 16);
        let fluid_level_cell_y = mth::floor_div(y, 40);
        let fluid_level_cell_z = mth::floor_div(z, 16);
        let fluid_cell_middle_y = fluid_level_cell_y * 40 + 20;
        let fluid_level_spread = self.eval(
            self.graph.router.fluid_level_spread,
            Ctx::single(fluid_level_cell_x, fluid_level_cell_y, fluid_level_cell_z),
        ) * 10.0;
        let fluid_level_spread_quantized = mth::quantize(fluid_level_spread, 3);
        let target_fluid_surface_level = fluid_cell_middle_y + fluid_level_spread_quantized;
        lowest_preliminary_surface.min(target_fluid_surface_level)
    }

    fn aq_compute_fluid_type(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        global_fluid: FluidStatus,
        fluid_surface_level: i32,
    ) -> u16 {
        let mut fluid_type = global_fluid.fluid_type;
        if fluid_surface_level <= -10
            && fluid_surface_level != WAY_BELOW_MIN_Y
            && global_fluid.fluid_type != lava_id()
        {
            let fluid_type_cell_x = mth::floor_div(x, 64);
            let fluid_type_cell_y = mth::floor_div(y, 40);
            let fluid_type_cell_z = mth::floor_div(z, 64);
            let lava_noise_value = self.eval(
                self.graph.router.lava,
                Ctx::single(fluid_type_cell_x, fluid_type_cell_y, fluid_type_cell_z),
            );
            if lava_noise_value.abs() > 0.3 {
                fluid_type = lava_id();
            }
        }
        fluid_type
    }

    fn calculate_pressure(
        &mut self,
        ctx: Ctx,
        barrier_noise_value: &mut Option<f64>,
        status1: FluidStatus,
        status2: FluidStatus,
    ) -> f64 {
        let pos_y = ctx.y;
        let type1 = status1.at(pos_y);
        let type2 = status2.at(pos_y);
        let lava = lava_id();
        let water = water_id();
        if !((type1 == lava && type2 == water) || (type1 == water && type2 == lava)) {
            let fluid_y_diff = (status1.fluid_level - status2.fluid_level).abs();
            if fluid_y_diff == 0 {
                return 0.0;
            }
            let average_fluid_y = 0.5 * (status1.fluid_level as f64 + status2.fluid_level as f64);
            let how_far_above_average = pos_y as f64 + 0.5 - average_fluid_y;
            let base_value = fluid_y_diff as f64 / 2.0;
            let distance_from_edge = base_value - how_far_above_average.abs();
            let gradient = if how_far_above_average > 0.0 {
                if distance_from_edge > 0.0 {
                    distance_from_edge / 1.5
                } else {
                    distance_from_edge / 2.5
                }
            } else {
                let center_point = 3.0 + distance_from_edge;
                if center_point > 0.0 {
                    center_point / 3.0
                } else {
                    center_point / 10.0
                }
            };
            let noise_value = if !(gradient < -2.0) && !(gradient > 2.0) {
                match *barrier_noise_value {
                    Some(v) => v,
                    None => {
                        let n = self.eval(self.graph.router.barrier, ctx);
                        *barrier_noise_value = Some(n);
                        n
                    }
                }
            } else {
                0.0
            };
            2.0 * (noise_value + gradient)
        } else {
            2.0
        }
    }

    pub fn compute_aquifer_substance(&mut self, ctx: Ctx, density: f64) -> Option<u16> {
        if self.aquifer.is_none() {
            // Disabled aquifers: `Aquifer.createDisabled`.
            if density > 0.0 {
                return None;
            }
            return Some(self.global_fluid(ctx.x, ctx.y, ctx.z).at(ctx.y));
        }
        if density > 0.0 {
            self.aquifer.as_mut().unwrap().should_schedule_fluid_update = false;
            return None;
        }
        let pos_x = ctx.x;
        let pos_y = ctx.y;
        let pos_z = ctx.z;
        let global_fluid = self.global_fluid(pos_x, pos_y, pos_z);
        let skip_y = self.aquifer.as_ref().unwrap().skip_sampling_above_y;
        if pos_y > skip_y {
            self.aquifer.as_mut().unwrap().should_schedule_fluid_update = false;
            return Some(global_fluid.at(pos_y));
        }
        if global_fluid.at(pos_y) == lava_id() {
            self.aquifer.as_mut().unwrap().should_schedule_fluid_update = false;
            return Some(lava_id());
        }
        let x_anchor = (pos_x - 5) >> 4;
        let y_anchor = mth::floor_div(pos_y + 1, 12);
        let z_anchor = (pos_z - 5) >> 4;
        let mut distance_sqr1 = i32::MAX;
        let mut distance_sqr2 = i32::MAX;
        let mut distance_sqr3 = i32::MAX;
        let mut distance_sqr4 = i32::MAX;
        let mut closest_index1 = 0usize;
        let mut closest_index2 = 0usize;
        let mut closest_index3 = 0usize;
        let mut closest_index4 = 0usize;
        for x1 in 0..=1 {
            for y1 in -1..=1 {
                for z1 in 0..=1 {
                    let spaced_x = x_anchor + x1;
                    let spaced_y = y_anchor + y1;
                    let spaced_z = z_anchor + z1;
                    let index = self.aq_grid_index(spaced_x, spaced_y, spaced_z);
                    let location = match self.aquifer.as_ref().unwrap().location_cache[index] {
                        Some(l) => l,
                        None => {
                            let mut random = self.aquifer.as_ref().unwrap().positional.at(spaced_x, spaced_y, spaced_z);
                            let lx = (spaced_x << 4) + random.next_int_bound(10);
                            let ly = spaced_y * 12 + random.next_int_bound(9);
                            let lz = (spaced_z << 4) + random.next_int_bound(10);
                            self.aquifer.as_mut().unwrap().location_cache[index] = Some((lx, ly, lz));
                            (lx, ly, lz)
                        }
                    };
                    let dx = location.0 - pos_x;
                    let dy = location.1 - pos_y;
                    let dz = location.2 - pos_z;
                    let new_distance = dx * dx + dy * dy + dz * dz;
                    if distance_sqr1 >= new_distance {
                        closest_index4 = closest_index3;
                        closest_index3 = closest_index2;
                        closest_index2 = closest_index1;
                        closest_index1 = index;
                        distance_sqr4 = distance_sqr3;
                        distance_sqr3 = distance_sqr2;
                        distance_sqr2 = distance_sqr1;
                        distance_sqr1 = new_distance;
                    } else if distance_sqr2 >= new_distance {
                        closest_index4 = closest_index3;
                        closest_index3 = closest_index2;
                        closest_index2 = index;
                        distance_sqr4 = distance_sqr3;
                        distance_sqr3 = distance_sqr2;
                        distance_sqr2 = new_distance;
                    } else if distance_sqr3 >= new_distance {
                        closest_index4 = closest_index3;
                        closest_index3 = index;
                        distance_sqr4 = distance_sqr3;
                        distance_sqr3 = new_distance;
                    } else if distance_sqr4 >= new_distance {
                        closest_index4 = index;
                        distance_sqr4 = new_distance;
                    }
                }
            }
        }
        let closest_status1 = self.aq_get_status(closest_index1);
        let similarity12 = similarity(distance_sqr1, distance_sqr2);
        let fluid_state = closest_status1.at(pos_y);
        let flowing_similarity = flowing_update_similarity();
        if similarity12 <= 0.0 {
            if similarity12 >= flowing_similarity {
                let closest_status2 = self.aq_get_status(closest_index2);
                self.aquifer.as_mut().unwrap().should_schedule_fluid_update = closest_status1 != closest_status2;
            } else {
                self.aquifer.as_mut().unwrap().should_schedule_fluid_update = false;
            }
            return Some(fluid_state);
        }
        if fluid_state == water_id()
            && self.global_fluid(pos_x, pos_y - 1, pos_z).at(pos_y - 1) == lava_id()
        {
            self.aquifer.as_mut().unwrap().should_schedule_fluid_update = true;
            return Some(fluid_state);
        }
        let mut barrier_noise_value: Option<f64> = None;
        let closest_status2 = self.aq_get_status(closest_index2);
        let barrier12 = similarity12 * self.calculate_pressure(ctx, &mut barrier_noise_value, closest_status1, closest_status2);
        if density + barrier12 > 0.0 {
            self.aquifer.as_mut().unwrap().should_schedule_fluid_update = false;
            return None;
        }
        let closest_status3 = self.aq_get_status(closest_index3);
        let similarity13 = similarity(distance_sqr1, distance_sqr3);
        if similarity13 > 0.0 {
            let barrier13 = similarity12
                * similarity13
                * self.calculate_pressure(ctx, &mut barrier_noise_value, closest_status1, closest_status3);
            if density + barrier13 > 0.0 {
                self.aquifer.as_mut().unwrap().should_schedule_fluid_update = false;
                return None;
            }
        }
        let similarity23 = similarity(distance_sqr2, distance_sqr3);
        if similarity23 > 0.0 {
            let barrier23 = similarity12
                * similarity23
                * self.calculate_pressure(ctx, &mut barrier_noise_value, closest_status2, closest_status3);
            if density + barrier23 > 0.0 {
                self.aquifer.as_mut().unwrap().should_schedule_fluid_update = false;
                return None;
            }
        }
        let may_flow12 = closest_status1 != closest_status2;
        let may_flow23 = similarity23 >= flowing_similarity && closest_status2 != closest_status3;
        let may_flow13 = similarity13 >= flowing_similarity && closest_status1 != closest_status3;
        if !may_flow12 && !may_flow23 && !may_flow13 {
            let mut should = similarity13 >= flowing_similarity
                && similarity(distance_sqr1, distance_sqr4) >= flowing_similarity;
            if should {
                let s4 = self.aq_get_status(closest_index4);
                should = closest_status1 != s4;
            }
            self.aquifer.as_mut().unwrap().should_schedule_fluid_update = should;
        } else {
            self.aquifer.as_mut().unwrap().should_schedule_fluid_update = true;
        }
        Some(fluid_state)
    }

    // ------------------------------------------------------------------
    // Ore veins and block state rule
    // ------------------------------------------------------------------

    fn ore_veinifier(&mut self, ctx: Ctx) -> Option<u16> {
        let ore_veininess_noise = self.eval(self.graph.router.vein_toggle, ctx);
        let pos_y = ctx.y;
        let copper = ore_veininess_noise > 0.0;
        let (ore, raw_ore, filler, min_y, max_y) = if copper {
            (
                block_id("copper_ore"),
                block_id("raw_copper_block"),
                block_id("granite"),
                0,
                50,
            )
        } else {
            (
                block_id("deepslate_iron_ore"),
                block_id("raw_iron_block"),
                block_id("tuff"),
                -60,
                -8,
            )
        };
        let veininess_ridged = ore_veininess_noise.abs();
        let distance_from_top = max_y - pos_y;
        let distance_from_bottom = pos_y - min_y;
        if distance_from_bottom >= 0 && distance_from_top >= 0 {
            let distance_from_edge = distance_from_top.min(distance_from_bottom);
            let edge_roundoff = mth::clamped_map(distance_from_edge as f64, 0.0, 20.0, -0.2, 0.0);
            if veininess_ridged + edge_roundoff < 0.4f32 as f64 {
                return None;
            }
            let mut positional_random = self.ore_random.at(ctx.x, pos_y, ctx.z);
            if positional_random.next_float() > 0.7f32 {
                return None;
            }
            if self.eval(self.graph.router.vein_ridged, ctx) >= 0.0 {
                return None;
            }
            let richness = mth::clamped_map(
                veininess_ridged,
                0.4f32 as f64,
                0.6f32 as f64,
                0.1f32 as f64,
                0.3f32 as f64,
            );
            if (positional_random.next_float() as f64) < richness
                && self.eval(self.graph.router.vein_gap, ctx) > (-0.3f32 as f64)
            {
                if positional_random.next_float() < 0.02f32 {
                    return Some(raw_ore);
                }
                return Some(ore);
            }
            return Some(filler);
        }
        None
    }

    pub fn get_interpolated_state(&mut self) -> Option<u16> {
        let graph = self.graph;
        let ctx = self.chunk_ctx();
        let full_noise = self.eval(graph.full_noise_node, ctx);
        if let Some(state) = self.compute_aquifer_substance(ctx, full_noise) {
            return Some(state);
        }
        if graph.settings.ore_veins_enabled {
            if let Some(state) = self.ore_veinifier(ctx) {
                return Some(state);
            }
        }
        None
    }
}
