//! Dynamic block ticks: random block ticks (crop growth, sapling growth, leaf decay,
//! grass spread, farmland hydration, bamboo/sugar cane/cactus/kelp growth), bone meal
//! growth and weather-driven snow accumulation/melting (including snow on tree leaves).

use std::collections::{HashMap, HashSet, VecDeque};

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind, Perlin};
use uuid::Uuid;

use crate::game::{alloc_entity_id, Game, INVENTORY_SLOTS};
use crate::mobs::MobKind;
use crate::redstone;

/// A short-lived lightning bolt entity spawned by thunder cells.
#[derive(Debug, Clone)]
pub struct LightningBolt {
    pub id: i32,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub ticks_left: u32,
}

/// Random block ticks performed per 16³ section per game tick (vanilla: 3).
pub const RANDOM_TICKS_PER_SECTION: usize = 3;
/// Weather column sweep cadence in ticks (4 sweeps per second).
pub const WEATHER_SWEEP_INTERVAL: u64 = 5;
/// Columns processed per chunk per sweep; 64 → a full chunk every second.
const WEATHER_COLUMNS_PER_SWEEP: usize = 64;
/// Upper bound of pending leaf decay checks handled per tick.
const PENDING_LEAF_LIMIT: usize = 512;
const DIRECTIONS: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];

/// Whether a block name is a tree log/trunk block.
pub fn is_log_name(name: &str) -> bool {
    name.ends_with("_log") || name.ends_with("_wood") || name.ends_with("_stem") || name.ends_with("_hyphae")
}

/// Maximum age property value of a growable crop block.
pub fn crop_max_age(name: &str) -> Option<u8> {
    match name {
        "wheat" | "pumpkin_stem" | "melon_stem" => Some(7),
        "cocoa" => Some(2),
        "carrots" | "potatoes" | "beetroots" | "nether_wart" | "sweet_berry_bush" => Some(3),
        _ => None,
    }
}

/// Crop block placed by a seed item.
pub fn crop_block_for_item(item_id: i32) -> Option<&'static str> {
    match data::item_name(item_id)? {
        "wheat_seeds" => Some("wheat"),
        "carrot" => Some("carrots"),
        "potato" => Some("potatoes"),
        "beetroot_seeds" => Some("beetroots"),
        "pumpkin_seeds" => Some("pumpkin_stem"),
        "melon_seeds" => Some("melon_stem"),
        _ => None,
    }
}

fn snow_state(layers: i32) -> u16 {
    let layers = layers.clamp(1, 8).to_string();
    data::state_by_property_pairs("snow", &[("layers", &layers)])
        .unwrap_or_else(|| data::default_state("snow").unwrap_or(0))
}

fn weather_roll(x: i32, z: i32, tick: u64) -> u64 {
    let mut h = (x as i64 as u64)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (z as i64 as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f)
        ^ (tick as i64 as u64).wrapping_mul(0x1000_0003);
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    (h ^ (h >> 31)) % 1000
}

/// Loaded chunks near online players within the simulation distance.
fn active_chunks(game: &Game) -> Vec<(DimensionKind, ChunkPos)> {
    let sim = game.simulation_distance.clamp(2, 12);
    let mut set: HashSet<(DimensionKind, ChunkPos)> = HashSet::new();
    for player in game.players.values() {
        if player.dead {
            continue;
        }
        let center = ChunkPos::from_block(player.x.floor() as i32, player.z.floor() as i32);
        for dz in -sim..=sim {
            for dx in -sim..=sim {
                if dx * dx + dz * dz > sim * sim {
                    continue;
                }
                let cp = ChunkPos::new(center.x + dx, center.z + dz);
                if game.world.loaded_chunk(player.dim, cp).is_some() {
                    set.insert((player.dim, cp));
                }
            }
        }
    }
    set.into_iter().collect()
}

/// Runs random block ticks for one game tick over the active chunks.
pub fn random_tick_pass(game: &mut Game) {
    let chunks = active_chunks(game);
    for (dim, cp) in chunks {
        let info = game.world.info(dim).clone();
        let (ox, oz) = cp.block_origin();
        for sec in 0..info.sections {
            for _ in 0..RANDOM_TICKS_PER_SECTION {
                let rnd = rand::random::<u32>();
                let lx = (rnd & 15) as i32;
                let lz = ((rnd >> 4) & 15) as i32;
                let ly = ((rnd >> 8) & 15) as i32;
                let pos = BlockPos::new(ox + lx, info.min_y + (sec as i32) * 16 + ly, oz + lz);
                random_tick_block(game, dim, pos);
            }
        }
    }
}

/// Performs the random-tick behavior of a single block position.
pub fn random_tick_block(game: &mut Game, dim: DimensionKind, pos: BlockPos) {
    if game
        .world
        .loaded_chunk(dim, ChunkPos::from_block(pos.x, pos.z))
        .is_none()
    {
        return;
    }
    let state = game.world.get_block(dim, pos.x, pos.y, pos.z);
    if state == 0 {
        return;
    }
    let name = data::block_name(state);
    if let Some(max_age) = crop_max_age(name) {
        random_tick_crop(game, dim, pos, state, name, max_age);
        return;
    }
    if name.ends_with("_sapling") {
        if rand::random::<u32>() % 9 == 0 {
            let _ = grow_sapling_at(game, dim, pos, state);
        }
        return;
    }
    if name.ends_with("_leaves") {
        if data::state_property(state, "persistent") != Some("true") && !leaf_supported(game, dim, pos) {
            decay_leaf(game, dim, pos, state);
        }
        return;
    }
    match name {
        "bamboo" => {
            if rand::random::<u32>() % 8 == 0 {
                let _ = grow_bamboo(game, dim, pos, 1);
            }
        }
        "sugar_cane" => {
            if rand::random::<u32>() % 10 == 0 {
                random_tick_stalk(game, dim, pos, "sugar_cane", 3);
            }
        }
        "cactus" => {
            if rand::random::<u32>() % 12 == 0 {
                random_tick_stalk(game, dim, pos, "cactus", 3);
            }
        }
        "kelp" | "kelp_plant" => {
            if rand::random::<u32>() % 12 == 0 {
                let _ = grow_kelp(game, dim, pos, 1);
            }
        }
        "grass_block" => random_tick_grass_spread(game, dim, pos),
        "farmland" => random_tick_farmland(game, dim, pos, state),
        _ => {}
    }
}

fn magically_hydrated_water(name: &str) -> bool {
    name == "water"
}

fn farmland_hydrated(game: &mut Game, dim: DimensionKind, farmland_pos: BlockPos) -> bool {
    for dz in -4..=4 {
        for dx in -4..=4 {
            for dy in 0..=1 {
                let p = farmland_pos.offset(dx, dy, dz);
                let state = game.world.get_block(dim, p.x, p.y, p.z);
                if magically_hydrated_water(data::block_name(state)) {
                    return true;
                }
            }
        }
    }
    false
}

fn random_tick_crop(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    state: u16,
    name: &str,
    max_age: u8,
) {
    let age = data::state_property(state, "age")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(0);
    if age >= max_age {
        // Mature pumpkin/melon stems occasionally grow a fruit on a neighbouring soil block.
        if matches!(name, "pumpkin_stem" | "melon_stem") && rand::random::<u32>() % 25 == 0 {
            grow_stem_fruit(game, dim, pos, name);
        }
        return;
    }
    // Crops require soil below them (farmland, or plain dirt/grass for convenience);
    // nether wart needs soul sand and cocoa hangs on a jungle log.
    let soil_pos = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let soil = game.world.get_block(dim, soil_pos.x, soil_pos.y, soil_pos.z);
    let soil_name = data::block_name(soil);
    let chance = match name {
        "cocoa" => 35u32,
        "nether_wart" => {
            if soil_name != "soul_sand" {
                return;
            }
            35
        }
        _ => {
            if !matches!(soil_name, "farmland" | "dirt" | "grass_block") {
                return;
            }
            let hydrated = soil_name == "farmland" && farmland_hydrated(game, dim, soil_pos);
            if hydrated && data::state_property(soil, "moisture") != Some("7") {
                if let Some(moist) = data::with_state_property(soil, "moisture", "7") {
                    game.apply_block_change(dim, soil_pos, moist);
                }
            }
            // Wet farmland speeds growth up dramatically; dry soil is slow.
            match soil_name {
                "farmland" if hydrated => 65,
                "farmland" => 28,
                _ => 16,
            }
        }
    };
    if rand::random::<u32>() % 100 >= chance {
        return;
    }
    let new_age = age + 1;
    let _ = name;
    if let Some(new_state) = data::with_state_property(state, "age", &new_age.to_string()) {
        game.apply_block_change(dim, pos, new_state);
    }
}

/// Grows a pumpkin or melon next to a mature stem and turns the stem into its attached
/// variant facing the fruit.
fn grow_stem_fruit(game: &mut Game, dim: DimensionKind, stem_pos: BlockPos, stem_name: &str) -> bool {
    let (fruit_name, attached_name) = if stem_name == "pumpkin_stem" {
        ("pumpkin", "attached_pumpkin_stem")
    } else {
        ("melon", "attached_melon_stem")
    };
    let dirs = [("north", 0i32, -1i32), ("south", 0, 1), ("west", -1, 0), ("east", 1, 0)];
    let start = (rand::random::<u32>() % 4) as usize;
    for k in 0..4 {
        let (facing, dx, dz) = dirs[(start + k) % 4];
        let target = stem_pos.offset(dx, 0, dz);
        if !data::is_air(game.world.get_block(dim, target.x, target.y, target.z)) {
            continue;
        }
        let below = game.world.get_block(dim, target.x, target.y - 1, target.z);
        if !matches!(
            data::block_name(below),
            "dirt" | "grass_block" | "farmland" | "coarse_dirt" | "podzol"
        ) {
            continue;
        }
        let Some(fruit) = data::default_state(fruit_name) else {
            continue;
        };
        if !game.apply_block_change(dim, target, fruit) {
            continue;
        }
        if let Some(attached) = data::state_by_property_pairs(attached_name, &[("facing", facing)]) {
            game.apply_block_change(dim, stem_pos, attached);
        }
        return true;
    }
    false
}

/// Reacts to a block being removed: pumpkins/melons revert their attached stem to a
/// mature, unattached stem.
pub fn handle_block_removed(game: &mut Game, dim: DimensionKind, pos: BlockPos, old_name: &str, new_name: &str) {
    if old_name == new_name {
        return;
    }
    let (fruit, attached, stem) = match old_name {
        "pumpkin" => ("pumpkin", "attached_pumpkin_stem", "pumpkin_stem"),
        "melon" => ("melon", "attached_melon_stem", "melon_stem"),
        _ => return,
    };
    if !game.world.loaded_chunk(dim, ChunkPos::from_block(pos.x, pos.z)).is_some() {
        return;
    }
    let _ = fruit;
    let dirs = [("north", 0i32, -1i32), ("south", 0, 1), ("west", -1, 0), ("east", 1, 0)];
    for (facing, dx, dz) in dirs {
        // The fruit grew at stem + offset, so the stem sits opposite the direction.
        let stem_pos = pos.offset(-dx, 0, -dz);
        if game
            .world
            .loaded_chunk(dim, ChunkPos::from_block(stem_pos.x, stem_pos.z))
            .is_none()
        {
            continue;
        }
        let state = game.world.get_block(dim, stem_pos.x, stem_pos.y, stem_pos.z);
        if data::block_name(state) == attached && data::state_property(state, "facing") == Some(facing) {
            if let Some(reverted) = data::state_by_property_pairs(stem, &[("age", "7")]) {
                game.apply_block_change(dim, stem_pos, reverted);
            }
        }
    }
}

fn random_tick_stalk(game: &mut Game, dim: DimensionKind, pos: BlockPos, name: &str, max_height: i32) {
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    if game.world.get_block(dim, above.x, above.y, above.z) != 0 {
        return;
    }
    let mut bottom = pos.y;
    while bottom > pos.y - max_height {
        let below = game.world.get_block(dim, pos.x, bottom - 1, pos.z);
        if data::block_name(below) != name {
            break;
        }
        bottom -= 1;
    }
    if pos.y - bottom + 1 >= max_height {
        return;
    }
    if let Some(state) = data::default_state(name) {
        game.apply_block_change(dim, above, state);
    }
}

fn random_tick_grass_spread(game: &mut Game, dim: DimensionKind, pos: BlockPos) {
    if data::block_name(game.world.get_block(dim, pos.x, pos.y + 1, pos.z)) != "air" {
        return;
    }
    let dirs = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let (dx, dz) = dirs[(rand::random::<u32>() % 4) as usize];
    let target = pos.offset(dx, 0, dz);
    let state = game.world.get_block(dim, target.x, target.y, target.z);
    if data::block_name(state) != "dirt" {
        return;
    }
    if !data::is_air(game.world.get_block(dim, target.x, target.y + 1, target.z)) {
        return;
    }
    if rand::random::<u32>() % 100 < 18 {
        if let Some(grass) = data::default_state("grass_block") {
            game.apply_block_change(dim, target, grass);
        }
    }
}

fn random_tick_farmland(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) {
    let hydrated = farmland_hydrated(game, dim, pos);
    let current = data::state_property(state, "moisture")
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(0);
    let wanted = if hydrated {
        7
    } else {
        (current - 1).max(0)
    };
    if wanted != current {
        if let Some(new_state) = data::with_state_property(state, "moisture", &wanted.to_string()) {
            game.apply_block_change(dim, pos, new_state);
        }
    }
}

/// Grows a sapling at `pos` into its tree, broadcasting updates and light changes.
pub fn grow_sapling_at(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) -> bool {
    let Some(kind) = mcs_world::sapling_tree_kind(data::block_name(state)) else {
        return false;
    };
    // Require headroom above the sapling.
    for dy in 1..=5 {
        let block = game.world.get_block(dim, pos.x, pos.y + dy, pos.z);
        if !data::is_air(block) {
            return false;
        }
    }
    let roll = rand::random::<u64>();
    let changed = game.world.grow_tree_at(dim, pos.x, pos.z, pos.y, kind, roll);
    if changed.is_empty() {
        return false;
    }
    let mut positions = Vec::with_capacity(changed.len());
    for (x, y, z) in &changed {
        let p = BlockPos::new(*x, *y, *z);
        let state = game.world.get_block(dim, *x, *y, *z);
        redstone::broadcast_block_update(game, dim, p, state);
        positions.push(p);
    }
    game.send_light_updates(dim, &positions);
    refresh_leaf_distances(game, dim, pos, 6);
    true
}

/// Grows a bamboo stalk by up to `steps` blocks, respecting the 12-block cap.
fn grow_bamboo(game: &mut Game, dim: DimensionKind, pos: BlockPos, steps: i32) -> bool {
    let mut top = pos.y;
    while top < pos.y + 32 && data::block_name(game.world.get_block(dim, pos.x, top + 1, pos.z)) == "bamboo" {
        top += 1;
    }
    let mut bottom = pos.y;
    while bottom > pos.y - 32 && data::block_name(game.world.get_block(dim, pos.x, bottom - 1, pos.z)) == "bamboo" {
        bottom -= 1;
    }
    let height = top - bottom + 1;
    if height >= 12 {
        return false;
    }
    let Some(state) = data::default_state("bamboo") else {
        return false;
    };
    let mut grown = 0;
    let mut y = top + 1;
    while grown < steps && height + grown < 12 {
        let p = BlockPos::new(pos.x, y, pos.z);
        if game.world.get_block(dim, p.x, p.y, p.z) != 0 {
            break;
        }
        game.apply_block_change(dim, p, state);
        grown += 1;
        y += 1;
    }
    grown > 0
}

/// Extends a kelp stalk upward through water; the top block becomes a stalk and a fresh
/// kelp head is placed above it.
fn grow_kelp(game: &mut Game, dim: DimensionKind, pos: BlockPos, steps: i32) -> bool {
    let mut top = pos.y;
    while top < pos.y + 32 {
        let name = data::block_name(game.world.get_block(dim, pos.x, top + 1, pos.z));
        if name == "kelp" || name == "kelp_plant" {
            top += 1;
        } else {
            break;
        }
    }
    let Some(head) = data::default_state("kelp") else {
        return false;
    };
    let Some(stalk) = data::default_state("kelp_plant") else {
        return false;
    };
    let mut grown = 0;
    let mut y = top + 1;
    while grown < steps {
        let target = BlockPos::new(pos.x, y, pos.z);
        if data::block_name(game.world.get_block(dim, target.x, target.y, target.z)) != "water" {
            break;
        }
        let below = BlockPos::new(pos.x, y - 1, pos.z);
        if data::block_name(game.world.get_block(dim, below.x, below.y, below.z)) == "kelp" {
            game.apply_block_change(dim, below, stalk);
        }
        game.apply_block_change(dim, target, head);
        grown += 1;
        y += 1;
    }
    grown > 0
}

/// Recomputes the synced `distance` property (1..=4 from a log, 7 when farther/unconnected)
/// for leaves within `update_radius` of `center`. Leaves pushed to distance >= 5 are queued
/// for decay. Logs and leaves up to four extra blocks away take part in the BFS so boundary
/// leaves keep correct distances.
pub fn refresh_leaf_distances(game: &mut Game, dim: DimensionKind, center: BlockPos, update_radius: i32) {
    let info = game.world.info(dim).clone();
    let gather = update_radius + 4;
    let mut candidates: Vec<BlockPos> = Vec::new();
    let mut in_gather: HashSet<BlockPos> = HashSet::new();
    for dy in -gather..=gather {
        for dz in -gather..=gather {
            for dx in -gather..=gather {
                let p = center.offset(dx, dy, dz);
                if info.section_index(p.y).is_none() {
                    continue;
                }
                if game.world.loaded_chunk(dim, ChunkPos::from_block(p.x, p.z)).is_none() {
                    continue;
                }
                let state = game.world.get_block(dim, p.x, p.y, p.z);
                if !data::block_name(state).ends_with("_leaves") {
                    continue;
                }
                in_gather.insert(p);
                if dx.abs() <= update_radius && dy.abs() <= update_radius && dz.abs() <= update_radius {
                    candidates.push(p);
                }
            }
        }
    }
    if candidates.is_empty() {
        return;
    }
    let mut dist: HashMap<BlockPos, u8> = HashMap::new();
    let mut queue: VecDeque<BlockPos> = VecDeque::new();
    for &leaf in &in_gather {
        for (dx, dy, dz) in DIRECTIONS {
            let n = leaf.offset(dx, dy, dz);
            let state = game.world.get_block(dim, n.x, n.y, n.z);
            if is_log_name(data::block_name(state)) {
                let entry = dist.entry(leaf).or_insert(7);
                if *entry > 1 {
                    *entry = 1;
                    queue.push_back(leaf);
                }
                break;
            }
        }
    }
    while let Some(p) = queue.pop_front() {
        let d = dist.get(&p).copied().unwrap_or(7);
        if d >= 6 {
            continue;
        }
        for (dx, dy, dz) in DIRECTIONS {
            let n = p.offset(dx, dy, dz);
            if !in_gather.contains(&n) {
                continue;
            }
            let nd = d + 1;
            let entry = dist.entry(n).or_insert(7);
            if *entry > nd {
                *entry = nd;
                if nd < 7 {
                    queue.push_back(n);
                }
            }
        }
    }
    for leaf in candidates {
        let state = game.world.get_block(dim, leaf.x, leaf.y, leaf.z);
        if !data::block_name(state).ends_with("_leaves") {
            continue;
        }
        let new_dist = dist.get(&leaf).copied().unwrap_or(7);
        let current = data::state_property(state, "distance")
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(7);
        if current != new_dist {
            if let Some(updated) = data::with_state_property(state, "distance", &new_dist.to_string()) {
                game.apply_block_change(dim, leaf, updated);
            }
        }
        let persistent = data::state_property(state, "persistent") == Some("true");
        if !persistent && new_dist >= 5 {
            game.enqueue_leaf_check(dim, leaf);
        }
    }
}

/// Whether a leaf block is within four leaf steps of a log (or is persistent).
pub fn leaf_supported(game: &mut Game, dim: DimensionKind, pos: BlockPos) -> bool {
    let mut visited: HashSet<BlockPos> = HashSet::new();
    let mut queue: VecDeque<(BlockPos, i32)> = VecDeque::new();
    queue.push_back((pos, 0));
    visited.insert(pos);
    while let Some((p, depth)) = queue.pop_front() {
        if depth >= 4 {
            continue;
        }
        for (dx, dy, dz) in DIRECTIONS {
            let n = p.offset(dx, dy, dz);
            if game.world.loaded_chunk(dim, ChunkPos::from_block(n.x, n.z)).is_none() {
                continue;
            }
            let state = game.world.get_block(dim, n.x, n.y, n.z);
            let name = data::block_name(state);
            if is_log_name(name) {
                return true;
            }
            if name.ends_with("_leaves") && visited.insert(n) {
                queue.push_back((n, depth + 1));
            }
        }
    }
    false
}

fn decay_leaf(game: &mut Game, dim: DimensionKind, pos: BlockPos, old_state: u16) {
    if !game.apply_block_change(dim, pos, 0) {
        return;
    }
    // Leaves attenuate sky light, so removing one brightens the cells below it.
    game.send_light_updates(dim, &[pos]);
    game.broadcast_level_event(dim, pos, 2001, i32::from(old_state));
    for (dx, dy, dz) in DIRECTIONS {
        let n = pos.offset(dx, dy, dz);
        if game.world.loaded_chunk(dim, ChunkPos::from_block(n.x, n.z)).is_none() {
            continue;
        }
        let state = game.world.get_block(dim, n.x, n.y, n.z);
        if data::block_name(state).ends_with("_leaves") {
            game.enqueue_leaf_check(dim, n);
        }
    }
    // Refresh synced distances around the removed leaf so the decay cascades correctly.
    refresh_leaf_distances(game, dim, pos, 4);
}

impl Game {
    /// Queues a leaf position for a decay/support check (deduplicated, bounded).
    pub fn enqueue_leaf_check(&mut self, dim: DimensionKind, pos: BlockPos) {
        if self.pending_leaf_checks.len() < 4096 && !self.pending_leaf_checks.contains(&(dim, pos)) {
            self.pending_leaf_checks.push((dim, pos));
        }
    }

    /// Queues every leaf in a cube around `pos` (called when a log is removed).
    pub fn enqueue_leaves_around(&mut self, dim: DimensionKind, pos: BlockPos, radius: i32) {
        let mut found = Vec::new();
        for dy in -radius..=radius {
            for dz in -radius..=radius {
                for dx in -radius..=radius {
                    let p = pos.offset(dx, dy, dz);
                    if self.world.loaded_chunk(dim, ChunkPos::from_block(p.x, p.z)).is_none() {
                        continue;
                    }
                    let state = self.world.get_block(dim, p.x, p.y, p.z);
                    if data::block_name(state).ends_with("_leaves") {
                        found.push(p);
                    }
                }
            }
        }
        for p in found {
            self.enqueue_leaf_check(dim, p);
        }
    }

    /// Processes pending leaf decay checks (cascading through unsupported leaves).
    pub fn process_pending_leaf_checks(&mut self) {
        let mut processed = 0usize;
        while processed < PENDING_LEAF_LIMIT {
            let Some((dim, pos)) = self.pending_leaf_checks.pop() else {
                break;
            };
            processed += 1;
            if self.world.loaded_chunk(dim, ChunkPos::from_block(pos.x, pos.z)).is_none() {
                continue;
            }
            let state = self.world.get_block(dim, pos.x, pos.y, pos.z);
            if !data::block_name(state).ends_with("_leaves") {
                continue;
            }
            if data::state_property(state, "persistent") == Some("true") {
                continue;
            }
            if !leaf_supported(self, dim, pos) {
                decay_leaf(self, dim, pos, state);
            }
        }
    }
}

/// Updates the `snowy` visual state of grass/podzol under a snow layer.
fn set_grass_snowy(game: &mut Game, dim: DimensionKind, pos: BlockPos, snowy: bool) {
    if game.world.loaded_chunk(dim, ChunkPos::from_block(pos.x, pos.z)).is_none() {
        return;
    }
    let state = game.world.get_block(dim, pos.x, pos.y, pos.z);
    let name = data::block_name(state);
    if matches!(name, "grass_block" | "podzol") {
        let want = if snowy { "true" } else { "false" };
        if data::state_property(state, "snowy") != Some(want) {
            if let Some(new_state) = data::with_state_property(state, "snowy", want) {
                game.apply_block_change(dim, pos, new_state);
            }
        }
    }
}

/// One weather step for a single column: thicken/melt snow layers, form new snow on
/// exposed ground, ice and tree leaves, and keep the `snowy` property in sync.
pub fn weather_tick_column(
    game: &mut Game,
    dim: DimensionKind,
    cp: ChunkPos,
    lx: i32,
    lz: i32,
    snow_capable: bool,
) {
    let info = game.world.info(dim).clone();
    let (ox, oz) = cp.block_origin();
    let wx = ox + lx;
    let wz = oz + lz;
    let (top_y, top_state) = {
        let Some(chunk) = game.world.loaded_chunk(dim, cp) else {
            return;
        };
        let top_y = chunk.top_non_air(&info, lx as usize, lz as usize);
        if top_y < info.min_y {
            return;
        }
        (top_y, chunk.get_block(&info, wx, top_y, wz))
    };
    let top_name = data::block_name(top_state);
    let roll = weather_roll(wx, wz, game.tick);
    let raining = game.world.raining;
    let top_pos = BlockPos::new(wx, top_y, wz);

    if top_name == "snow" {
        let layers = data::state_property(top_state, "layers")
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(1);
        let support_y = top_y - 1;
        if support_y < info.min_y {
            return;
        }
        let support_pos = BlockPos::new(wx, support_y, wz);
        let support_name = {
            let Some(chunk) = game.world.loaded_chunk(dim, cp) else {
                return;
            };
            data::block_name(chunk.get_block(&info, wx, support_y, wz)).to_string()
        };
        let on_leaves = support_name.ends_with("_leaves");
        let max_layers = if on_leaves { 4 } else { 8 };
        if raining && snow_capable {
            if layers < max_layers && roll < 260 {
                game.apply_block_change(dim, top_pos, snow_state(layers + 1));
                set_grass_snowy(game, dim, support_pos, true);
            }
        } else {
            let melt_chance = if snow_capable { 50 } else { 180 };
            if roll < melt_chance {
                if layers > 1 {
                    game.apply_block_change(dim, top_pos, snow_state(layers - 1));
                } else {
                    game.apply_block_change(dim, top_pos, 0);
                    if !on_leaves {
                        set_grass_snowy(game, dim, support_pos, false);
                    }
                }
            }
        }
        return;
    }

    if !raining || !snow_capable {
        return;
    }
    // Snow forms only on exposed solid blocks and tree leaves.
    if !(data::is_solid(top_state) || top_name.ends_with("_leaves")) {
        return;
    }
    if matches!(top_name, "cactus" | "bamboo" | "sugar_cane") {
        return;
    }
    let above_y = top_y + 1;
    if above_y > info.max_y() {
        return;
    }
    let above_empty = {
        let Some(chunk) = game.world.loaded_chunk(dim, cp) else {
            return;
        };
        chunk.get_block(&info, wx, above_y, wz) == 0
    };
    if !above_empty || roll >= 140 {
        return;
    }
    let on_leaves = top_name.ends_with("_leaves");
    game.apply_block_change(dim, BlockPos::new(wx, above_y, wz), snow_state(1));
    if !on_leaves {
        set_grass_snowy(game, dim, top_pos, true);
    }
}

fn snow_climate_chunk(game: &mut Game, cp: ChunkPos) -> Vec<bool> {
    if let Some(cached) = game.snow_climate_cache.get(&cp) {
        return cached.clone();
    }
    let (ox, oz) = cp.block_origin();
    let mut climate = Vec::with_capacity(256);
    for lz in 0..16 {
        for lx in 0..16 {
            climate.push(
                game.world
                    .snow_capable(DimensionKind::Overworld, ox + lx, oz + lz),
            );
        }
    }
    game.snow_climate_cache.insert(cp, climate.clone());
    climate
}

/// Rotating weather sweep over the active overworld chunks (a quarter of each chunk per
/// sweep, so every column is updated once per second at 20 TPS).
pub fn weather_sweep(game: &mut Game) {
    let chunks: Vec<ChunkPos> = active_chunks(game)
        .into_iter()
        .filter(|(dim, _)| *dim == DimensionKind::Overworld)
        .map(|(_, cp)| cp)
        .collect();
    if chunks.is_empty() {
        return;
    }
    let pass = (game.tick / WEATHER_SWEEP_INTERVAL) as usize;
    for cp in chunks {
        let climate = snow_climate_chunk(game, cp);
        let offset = (cp.x.unsigned_abs() as usize * 17 + cp.z.unsigned_abs() as usize * 31) & 255;
        let start = (pass * WEATHER_COLUMNS_PER_SWEEP + offset) & 255;
        for k in 0..WEATHER_COLUMNS_PER_SWEEP {
            let idx = (start + k) & 255;
            let lx = (idx % 16) as i32;
            let lz = (idx / 16) as i32;
            weather_tick_column(game, DimensionKind::Overworld, cp, lx, lz, climate[idx]);
        }
    }
}

/// Processes every column of every active overworld chunk (used by tests and diagnostics).
pub fn weather_sweep_all(game: &mut Game) {
    let chunks: Vec<ChunkPos> = active_chunks(game)
        .into_iter()
        .filter(|(dim, _)| *dim == DimensionKind::Overworld)
        .map(|(_, cp)| cp)
        .collect();
    for cp in chunks {
        let climate = snow_climate_chunk(game, cp);
        for lz in 0..16 {
            for lx in 0..16 {
                let idx = (lz * 16 + lx) as usize;
                weather_tick_column(game, DimensionKind::Overworld, cp, lx, lz, climate[idx]);
            }
        }
    }
}

/// Maximum number of fire blocks simulated at once (protects against runaway wildfires).
const FIRE_CAP: usize = 512;
/// Fire age property at which burning/spreading begins (0.75 s after ignition).
const FIRE_MAX_AGE: u8 = 15;

/// Whether a block name can burn (plants, leaves, wood, wool, etc.).
pub fn is_flammable(name: &str) -> bool {
    if matches!(
        name,
        "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dead_bush"
            | "vine"
            | "bamboo"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "red_tulip"
            | "orange_tulip"
            | "white_tulip"
            | "pink_tulip"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "brown_mushroom"
            | "red_mushroom"
            | "sweet_berry_bush"
            | "wheat"
            | "carrots"
            | "potatoes"
            | "beetroots"
            | "bookshelf"
            | "crafting_table"
            | "chest"
            | "trapped_chest"
            | "barrel"
            | "lectern"
            | "hay_block"
    ) {
        return true;
    }
    name.ends_with("_log")
        || name.ends_with("_wood")
        || name.ends_with("_planks")
        || name.ends_with("_fence")
        || name.ends_with("_gate")
        || name.ends_with("_slab")
        || name.ends_with("_stairs")
        || name.ends_with("_wool")
        || name.ends_with("_carpet")
        || name.ends_with("_leaves")
}

/// Solid fuel blocks are replaced by fire when consumed; plants simply burn away.
fn is_solid_fuel(name: &str) -> bool {
    is_flammable(name)
        && (name.ends_with("_log")
            || name.ends_with("_wood")
            || name.ends_with("_planks")
            || name.ends_with("_fence")
            || name.ends_with("_gate")
            || name.ends_with("_slab")
            || name.ends_with("_stairs")
            || name.ends_with("_wool")
            || name.ends_with("_carpet")
            || name.ends_with("_leaves")
            || matches!(
                name,
                "bookshelf" | "crafting_table" | "chest" | "trapped_chest" | "barrel" | "lectern" | "hay_block"
            ))
}

/// Per-tick chance (percent) that a fuel block is consumed once fire picks it as a target:
/// plants, leaves and wool catch quickly, worked wood burns moderately, logs smoulder.
fn burn_odds(name: &str) -> u32 {
    if name.ends_with("_leaves")
        || name.ends_with("_wool")
        || name.ends_with("_carpet")
        || matches!(
            name,
            "short_grass"
                | "tall_grass"
                | "fern"
                | "large_fern"
                | "dead_bush"
                | "vine"
                | "bamboo"
                | "dandelion"
                | "poppy"
                | "blue_orchid"
                | "allium"
                | "azure_bluet"
                | "red_tulip"
                | "orange_tulip"
                | "white_tulip"
                | "pink_tulip"
                | "oxeye_daisy"
                | "cornflower"
                | "lily_of_the_valley"
                | "sunflower"
                | "lilac"
                | "rose_bush"
                | "peony"
                | "brown_mushroom"
                | "red_mushroom"
                | "sweet_berry_bush"
                | "wheat"
                | "carrots"
                | "potatoes"
                | "beetroots"
        )
    {
        return 30;
    }
    if name.ends_with("_log") || name.ends_with("_wood") {
        return 8;
    }
    14
}

fn fire_has_fuel(game: &mut Game, dim: DimensionKind, pos: BlockPos) -> bool {
    let below = game.world.get_block(dim, pos.x, pos.y - 1, pos.z);
    if is_flammable(data::block_name(below)) {
        return true;
    }
    for (dx, dy, dz) in DIRECTIONS {
        let n = pos.offset(dx, dy, dz);
        let state = game.world.get_block(dim, n.x, n.y, n.z);
        if is_flammable(data::block_name(state)) {
            return true;
        }
    }
    false
}

fn can_ignite_at(game: &mut Game, dim: DimensionKind, target: BlockPos) -> bool {
    let below = game.world.get_block(dim, target.x, target.y - 1, target.z);
    if is_flammable(data::block_name(below)) {
        return true;
    }
    for (dx, dy, dz) in DIRECTIONS {
        let n = target.offset(dx, dy, dz);
        let state = game.world.get_block(dim, n.x, n.y, n.z);
        if is_flammable(data::block_name(state)) {
            return true;
        }
    }
    false
}

/// Writes a fire/air change and refreshes light when a 15-light fire appears or vanishes.
fn set_fire_block(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) {
    let old_name = data::block_name(game.world.get_block(dim, pos.x, pos.y, pos.z));
    let new_name = data::block_name(state);
    if game.apply_block_change(dim, pos, state) && old_name != new_name {
        game.send_light_updates(dim, &[pos]);
    }
}

fn extinguish_fire(game: &mut Game, dim: DimensionKind, pos: BlockPos, sound: bool) {
    let state = game.world.get_block(dim, pos.x, pos.y, pos.z);
    if data::block_name(state) != "fire" {
        game.fire_blocks.remove(&(dim, pos));
        return;
    }
    set_fire_block(game, dim, pos, 0);
    if sound {
        if let Some(sound) = data::sound_id("block.fire.extinguish") {
            game.broadcast_sound_at(
                sound,
                4,
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
                0.6,
                1.0,
            );
        }
    }
}

fn tick_single_fire(game: &mut Game, dim: DimensionKind, pos: BlockPos) {
    let info = game.world.info(dim).clone();
    if info.section_index(pos.y).is_none() {
        game.fire_blocks.remove(&(dim, pos));
        return;
    }
    let cp = ChunkPos::from_block(pos.x, pos.z);
    if game.world.loaded_chunk(dim, cp).is_none() {
        return;
    }
    let state = game.world.get_block(dim, pos.x, pos.y, pos.z);
    if data::block_name(state) != "fire" {
        game.fire_blocks.remove(&(dim, pos));
        return;
    }
    let age = data::state_property(state, "age")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(0);

    // Rain (not snowfall) extinguishes fires exposed to the sky in temperate overworld columns.
    if dim == DimensionKind::Overworld
        && game.world.raining
        && !game.world.snow_capable(dim, pos.x, pos.z)
    {
        let exposed = game.world.loaded_chunk(dim, cp).is_some_and(|chunk| {
            chunk.top_non_air(&info, (pos.x & 15) as usize, (pos.z & 15) as usize) == pos.y
        });
        if exposed {
            extinguish_fire(game, dim, pos, true);
            return;
        }
    }

    if age < FIRE_MAX_AGE {
        if let Some(next) = data::with_state_property(state, "age", &(age + 1).to_string()) {
            game.apply_block_change(dim, pos, next);
        }
        return;
    }

    let infinite = dim == DimensionKind::Nether;
    let fuel = fire_has_fuel(game, dim, pos);
    if !fuel {
        if infinite {
            return; // Netherrack keeps nether fires burning forever.
        }
        extinguish_fire(game, dim, pos, true);
        return;
    }
    if game.fire_blocks.len() >= FIRE_CAP {
        return;
    }

    // More surrounding fuel makes the fire front advance faster (vanilla-like density).
    let mut fuel_neighbors = 0u32;
    for (dx, dy, dz) in DIRECTIONS {
        let n = pos.offset(dx, dy, dz);
        let st = game.world.get_block(dim, n.x, n.y, n.z);
        if is_flammable(data::block_name(st)) {
            fuel_neighbors += 1;
        }
    }
    let below_state = game.world.get_block(dim, pos.x, pos.y - 1, pos.z);
    if is_flammable(data::block_name(below_state)) {
        fuel_neighbors += 1;
    }
    let spread_chance = 12 + 7 * fuel_neighbors.min(4);

    // Spread into a random adjacent air cell that has flammable fuel around it.
    if rand::random::<u32>() % 100 < spread_chance {
        let dirs = [
            (1i32, 0i32, 0i32),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
            (0, 1, 0),
            (0, -1, 0),
        ];
        let start = (rand::random::<u32>() % 6) as usize;
        for k in 0..6 {
            let (dx, dy, dz) = dirs[(start + k) % 6];
            let target = pos.offset(dx, dy, dz);
            if info.section_index(target.y).is_none() {
                continue;
            }
            if data::block_name(game.world.get_block(dim, target.x, target.y, target.z)) != "air" {
                continue;
            }
            if !can_ignite_at(game, dim, target) {
                continue;
            }
            if let Some(fire0) = data::default_state("fire") {
                let age0 = (rand::random::<u8>() % 4).to_string();
                let state0 = data::with_state_property(fire0, "age", &age0).unwrap_or(fire0);
                set_fire_block(game, dim, target, state0);
            }
            break;
        }
    }

    // Consume one neighbouring fuel block: plants burn away, solid fuel turns into fire.
    if rand::random::<u32>() % 100 < 26 {
        let below = pos.offset(0, -1, 0);
        let mut target: Option<(BlockPos, u16, &'static str)> = None;
        let bstate = game.world.get_block(dim, below.x, below.y, below.z);
        let bname = data::block_name(bstate);
        if is_flammable(bname) {
            target = Some((below, bstate, bname));
        }
        if target.is_none() {
            let dirs = [(1i32, 0i32, 0i32), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];
            let start = (rand::random::<u32>() % 4) as usize;
            for k in 0..4 {
                let (dx, dy, dz) = dirs[(start + k) % 4];
                let p = pos.offset(dx, dy, dz);
                let s = game.world.get_block(dim, p.x, p.y, p.z);
                let n = data::block_name(s);
                if is_flammable(n) {
                    target = Some((p, s, n));
                    break;
                }
            }
        }
        if let Some((tp, old_state, old_name)) = target {
            if rand::random::<u32>() % 100 >= burn_odds(old_name) {
                // The fuel resisted this tick; it will be targeted again later.
            } else if !is_solid_fuel(old_name) {
                game.apply_block_change(dim, tp, 0);
                game.broadcast_level_event(dim, tp, 2001, i32::from(old_state));
                if let Some(sound) = data::sound_id("block.fire.extinguish") {
                    game.broadcast_sound_at(
                        sound,
                        4,
                        f64::from(tp.x) + 0.5,
                        f64::from(tp.y) + 0.5,
                        f64::from(tp.z) + 0.5,
                        0.35,
                        1.2,
                    );
                }
            } else if game.fire_blocks.len() < FIRE_CAP {
                if let Some(fire0) = data::default_state("fire") {
                    set_fire_block(game, dim, tp, fire0);
                }
            } else {
                game.apply_block_change(dim, tp, 0);
            }
        }
    }

    if rand::random::<u32>() % 40 == 0 {
        if let Some(sound) = data::sound_id("block.fire.ambient") {
            game.broadcast_sound_at(
                sound,
                4,
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
                1.0,
                1.0,
            );
        }
    }
}

/// Advances every tracked fire block by one game tick: ages the block, spreads it into
/// nearby air with flammable neighbours, consumes fuel and extinguishes it in rain or
/// when it runs out of fuel.
pub fn tick_fire(game: &mut Game) {
    let discovered = std::mem::take(&mut game.world.pending_fire_blocks);
    for (dim, x, y, z) in discovered {
        game.fire_blocks.insert((dim, BlockPos::new(x, y, z)));
    }
    if game.fire_blocks.is_empty() {
        return;
    }
    let fires: Vec<(DimensionKind, BlockPos)> = game.fire_blocks.iter().copied().collect();
    for (dim, pos) in fires {
        tick_single_fire(game, dim, pos);
    }
}

/// Storm fronts drift across the world with the prevailing wind (blocks per second).
pub const THUNDER_FRONT_WIND_X: f64 = 14.0;
pub const THUNDER_FRONT_WIND_Z: f64 = 5.0;
/// Spatial scale of a thunderstorm cell (~420 blocks across).
pub const THUNDER_FRONT_SCALE: f64 = 420.0;
/// Front value above which a position is inside an active thunderstorm cell.
pub const THUNDER_FRONT_THRESHOLD: f64 = 0.10;
/// Non-lattice sample offset so thunder cells exist around the world origin as well.
const THUNDER_FRONT_OFFSET_X: f64 = 137.31;
const THUNDER_FRONT_OFFSET_Z: f64 = -91.77;

/// Signed intensity of the moving thunderstorm front at a world position and game time.
///
/// The field is a 2D noise function sampled at coordinates shifted by the wind over time,
/// so storm cells drift smoothly across the world instead of snapping between grid cells.
pub fn thunder_front_value(seed: i64, game_time: i64, x: f64, z: f64) -> f64 {
    let seconds = game_time as f64 / 20.0;
    let perlin = Perlin::new(seed ^ 0x7a1b_9c3d_5e2f);
    perlin.fbm2(
        (x + seconds * THUNDER_FRONT_WIND_X + THUNDER_FRONT_OFFSET_X) / THUNDER_FRONT_SCALE,
        (z + seconds * THUNDER_FRONT_WIND_Z + THUNDER_FRONT_OFFSET_Z) / THUNDER_FRONT_SCALE,
        3,
        2.0,
        0.5,
    )
}

/// Whether a world position lies inside a local thunderstorm cell at this time.
pub fn thunder_cell_active(seed: i64, game_time: i64, x: f64, z: f64) -> bool {
    thunder_front_value(seed, game_time, x, z) > THUNDER_FRONT_THRESHOLD
}

/// Spawns a lightning bolt entity at `(x, y, z)`: broadcasts it to nearby players, hurts
/// players/mobs within 3.5 blocks, ignites exposed ground and plays thunder sounds.
pub fn strike_lightning_at(game: &mut Game, dim: DimensionKind, x: f64, y: f64, z: f64) -> i32 {
    let id = alloc_entity_id();
    let entity_type = data::entity_type_id("lightning_bolt").unwrap_or(0);
    let uuid = Uuid::from_u128((u128::from(id as u32) << 64) | 0x1157_0000_0000_0001);
    let packet = mcs_protocol::packet::encode(&cb::AddEntity {
        entity_id: id,
        uuid,
        entity_type,
        x,
        y,
        z,
        pitch: 0,
        yaw: 0,
        head_pitch: 0,
        data: 0,
    });
    for player in game.players.values_mut() {
        if player.dim != dim {
            continue;
        }
        let dx = player.x - x;
        let dy = player.y - y;
        let dz = player.z - z;
        if dx * dx + dy * dy + dz * dz <= 96.0 * 96.0 {
            player.known_entities.insert(id);
            let _ = player.send(packet.clone());
        }
    }
    game.lightning_bolts.push(LightningBolt {
        id,
        dim,
        x,
        y,
        z,
        ticks_left: 10,
    });
    let victims: Vec<Uuid> = game
        .players
        .values()
        .filter(|p| {
            p.dim == dim
                && !p.dead
                && {
                    let dx = p.x - x;
                    let dy = p.y - y;
                    let dz = p.z - z;
                    dx * dx + dy * dy + dz * dz <= 3.5 * 3.5
                }
        })
        .map(|p| p.uuid)
        .collect();
    for victim in victims {
        game.damage_player(&victim, 5.0, crate::game::DamageKind::Lightning);
    }
    // Lightning side effects: creepers become charged, villagers turn into witches and
    // other mobs take lightning damage.
    let mut charged: Vec<i32> = Vec::new();
    let mut villagers: Vec<(i32, f64, f64, f64)> = Vec::new();
    let mut hurt: Vec<i32> = Vec::new();
    for mob in game.mobs.values() {
        if mob.dim != dim {
            continue;
        }
        let dx = mob.x - x;
        let dy = (mob.y + 0.5) - y;
        let dz = mob.z - z;
        if dx * dx + dy * dy + dz * dz > 3.5 * 3.5 {
            continue;
        }
        match mob.kind {
            MobKind::Creeper => {
                if mob.charged {
                    hurt.push(mob.id);
                } else {
                    charged.push(mob.id);
                }
            }
            MobKind::Villager => villagers.push((mob.id, mob.x, mob.y, mob.z)),
            _ => hurt.push(mob.id),
        }
    }
    for id in charged {
        if let Some(mob) = game.mobs.get_mut(&id) {
            mob.charged = true;
        }
    }
    for (id, mx, my, mz) in villagers {
        game.remove_mob(id);
        let _ = game.spawn_mob(MobKind::Witch, dim, mx, my, mz);
        if let Some(sound) = data::sound_id("entity.zombie_villager.converted") {
            game.broadcast_sound_at(sound, 5, mx, my + 1.0, mz, 1.0, 1.0);
        }
    }
    for id in hurt {
        game.damage_mob(id, 5.0, "Lightning");
    }
    // Ignite exposed ground beneath the bolt.
    let bx = x.floor() as i32;
    let by = y.floor() as i32;
    let bz = z.floor() as i32;
    let info = game.world.info(dim).clone();
    if (info.min_y..=info.max_y()).contains(&by)
        && game.world.loaded_chunk(dim, ChunkPos::from_block(bx, bz)).is_some()
    {
        let here = game.world.get_block(dim, bx, by, bz);
        let below = game.world.get_block(dim, bx, by - 1, bz);
        if data::is_air(here) && data::is_solid(below) && data::block_name(below) != "ice" {
            if let Some(fire) = data::default_state("fire") {
                game.set_block_and_broadcast(dim, BlockPos::new(bx, by, bz), fire, None);
            }
        }
    }
    if let Some(sound) = data::sound_id("entity.lightning_bolt.thunder") {
        game.broadcast_sound_at(sound, 3, x, y, z, 1.0, 1.0);
    }
    if let Some(sound) = data::sound_id("entity.lightning_bolt.impact") {
        game.broadcast_sound_at(sound, 3, x, y, z, 0.5, 1.0);
    }
    id
}

/// Advances lightning bolts (expiry packets) and spawns new localized strikes in active
/// thunder cells around overworld players while thundering.
pub fn tick_lightning_pass(game: &mut Game) {
    if !game.lightning_bolts.is_empty() {
        let mut remaining = Vec::with_capacity(game.lightning_bolts.len());
        let mut expired: Vec<LightningBolt> = Vec::new();
        for mut bolt in game.lightning_bolts.drain(..) {
            if bolt.ticks_left <= 1 {
                expired.push(bolt);
            } else {
                bolt.ticks_left -= 1;
                remaining.push(bolt);
            }
        }
        game.lightning_bolts = remaining;
        for bolt in expired {
            let packet = mcs_protocol::packet::encode(&cb::RemoveEntities {
                entity_ids: vec![bolt.id],
            });
            for player in game.players.values_mut() {
                if player.known_entities.remove(&bolt.id) {
                    let _ = player.send(packet.clone());
                }
            }
        }
    }
    if !(game.world.raining && game.world.thundering) || game.tick % 10 != 0 {
        return;
    }
    let players: Vec<(f64, f64, f64)> = game
        .players
        .values()
        .filter(|p| p.dim == DimensionKind::Overworld && !p.dead)
        .map(|p| (p.x, p.y, p.z))
        .collect();
    for (px, py, pz) in players {
        if rand::random::<u32>() % 100 >= 22 {
            continue;
        }
        let ox = f64::from(rand::random::<f32>() * 2.0 - 1.0) * 72.0;
        let oz = f64::from(rand::random::<f32>() * 2.0 - 1.0) * 72.0;
        if ox * ox + oz * oz < 36.0 {
            continue;
        }
        let x = px + ox;
        let z = pz + oz;
        if !thunder_cell_active(game.world.seed(), game.world.game_time, x, z) {
            continue;
        }
        let cp = ChunkPos::from_block(x.floor() as i32, z.floor() as i32);
        if game.world.loaded_chunk(DimensionKind::Overworld, cp).is_none() {
            continue;
        }
        let bx = x.floor() as i32;
        let bz = z.floor() as i32;
        let info = game.world.info(DimensionKind::Overworld).clone();
        let start = (py.floor() as i32 + 32).clamp(info.min_y, info.max_y());
        let mut surface: Option<i32> = None;
        for y in (info.min_y..=start).rev() {
            let state = game.world.get_block(DimensionKind::Overworld, bx, y, bz);
            if !data::is_air(state) {
                if !data::is_liquid(state) && data::block_name(state) != "snow" {
                    surface = Some(y + 1);
                }
                break;
            }
        }
        if let Some(sy) = surface {
            strike_lightning_at(game, DimensionKind::Overworld, x, f64::from(sy), z);
        }
    }
}

/// Consumes one item from the player's main hand and syncs their inventory.
pub(crate) fn consume_held_item(game: &mut Game, uuid: &Uuid) {
    let window_open = {
        let Some(player) = game.players.get_mut(uuid) else {
            return;
        };
        let slot = (36 + player.held_slot).clamp(0, INVENTORY_SLOTS as i32 - 1) as usize;
        let item = &mut player.inventory[slot];
        if item.is_empty() {
            return;
        }
        item.count -= 1;
        if item.count <= 0 {
            *item = mcs_protocol::packet::play::sb::ItemStack::EMPTY;
        }
        let updated = item.clone();
        if player.open_window.is_none() {
            player.send_cb(&cb::SetPlayerInventory {
                slot: slot as i32,
                item: updated,
            });
        }
        player.open_window.is_some()
    };
    if window_open {
        game.send_window_content(uuid);
    }
}

fn paired_half_states(name: &str) -> Option<(u16, u16)> {
    let lower = data::state_by_property_pairs(name, &[("half", "lower")])?;
    let upper = data::state_by_property_pairs(name, &[("half", "upper")])?;
    Some((lower, upper))
}

/// Uses a held bone meal on the clicked block. Returns whether it was consumed.
pub fn use_bone_meal(
    game: &mut Game,
    uuid: &Uuid,
    dim: DimensionKind,
    pos: BlockPos,
    clicked_state: u16,
) -> bool {
    let Some(player) = game.players.get(uuid) else {
        return false;
    };
    if player.dead || data::item_name(player.held_item().item_id) != Some("bone_meal") {
        return false;
    }
    let clicked_name = data::block_name(clicked_state);
    let mut applied = false;

    // 1. Crops: advance 2..=5 growth stages. Mature stems grow a fruit when bonemealed.
    if let Some(max_age) = crop_max_age(clicked_name) {
        let age = data::state_property(clicked_state, "age")
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(0);
        let is_stem = matches!(clicked_name, "pumpkin_stem" | "melon_stem");
        if age < max_age {
            let step = 2 + (rand::random::<u8>() % 4);
            let new_age = (age + step).min(max_age);
            if let Some(new_state) = data::with_state_property(clicked_state, "age", &new_age.to_string()) {
                game.apply_block_change(dim, pos, new_state);
                applied = true;
                if is_stem && new_age == max_age {
                    grow_stem_fruit(game, dim, pos, clicked_name);
                }
            }
        } else if is_stem {
            applied = grow_stem_fruit(game, dim, pos, clicked_name);
        }
    }

    // 2. Saplings: grow the tree instantly.
    if !applied && clicked_name.ends_with("_sapling") {
        applied = grow_sapling_at(game, dim, pos, clicked_state);
    }

    // 3. Short grass grows into tall grass.
    if !applied && clicked_name == "short_grass" {
        if game.world.get_block(dim, pos.x, pos.y + 1, pos.z) == 0 {
            if let Some((lower, upper)) = paired_half_states("tall_grass") {
                game.apply_block_change(dim, pos, lower);
                game.apply_block_change(dim, BlockPos::new(pos.x, pos.y + 1, pos.z), upper);
                applied = true;
            }
        }
    }

    // 4. Grass blocks sprout grass, tall grass or a flower above them.
    if !applied && clicked_name == "grass_block" {
        let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
        if game.world.get_block(dim, above.x, above.y, above.z) == 0 {
            let pick = rand::random::<u32>() % 100;
            if pick < 55 {
                let name = if pick < 35 { "short_grass" } else { "tall_grass" };
                if name == "tall_grass" {
                    if game.world.get_block(dim, above.x, above.y + 1, above.z) == 0 {
                        if let Some((lower, upper)) = paired_half_states("tall_grass") {
                            game.apply_block_change(dim, above, lower);
                            game.apply_block_change(dim, BlockPos::new(above.x, above.y + 1, above.z), upper);
                            applied = true;
                        }
                    }
                } else if let Some(state) = data::default_state(name) {
                    game.apply_block_change(dim, above, state);
                    applied = true;
                }
            } else {
                let flower = match rand::random::<u32>() % 5 {
                    0 => "dandelion",
                    1 => "poppy",
                    2 => "cornflower",
                    3 => "oxeye_daisy",
                    _ => "azure_bluet",
                };
                if let Some(state) = data::default_state(flower) {
                    game.apply_block_change(dim, above, state);
                    applied = true;
                }
            }
        }
    }

    // 5. Bamboo: grow 1..=3 stalks.
    if !applied && clicked_name == "bamboo" {
        applied = grow_bamboo(game, dim, pos, 1 + (rand::random::<u32>() % 3) as i32);
    }

    // 6. Kelp: extend the stalk under water.
    if !applied && matches!(clicked_name, "kelp" | "kelp_plant") {
        applied = grow_kelp(game, dim, pos, 1 + (rand::random::<u32>() % 2) as i32);
    }

    if applied {
        game.broadcast_level_event(dim, pos, 1505, 15);
        if let Some(sound) = data::sound_id("item.bone_meal.use") {
            game.broadcast_sound_at(
                sound,
                7,
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
                1.0,
                1.0,
            );
        }
        consume_held_item(game, uuid);
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::game::{GameMode, Server};
    use mcs_protocol::packet::play::sb::ItemStack;
    use std::sync::Arc;

    fn test_game(tag: &str) -> (Arc<Server>, std::path::PathBuf, Uuid) {
        let dir = std::env::temp_dir().join(format!("mcsrust-ticking-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        config.difficulty = 0;
        config.view_distance = 3;
        config.simulation_distance = 3;
        let server = Server::new(config).unwrap();
        let uuid = crate::auth::offline_uuid("Ticker");
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            crate::game::NewPlayer {
                uuid,
                name: "Ticker".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        let player = game.players.get_mut(&uuid).unwrap();
        player.game_mode = GameMode::Survival.as_i32();
        player.x = 0.5;
        player.y = -60.0;
        player.z = 0.5;
        drop(game);
        (server, dir, uuid)
    }

    fn cleanup(server: Arc<Server>, dir: &std::path::Path) {
        drop(server);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bone_meal_and_random_ticks_grow_crops() {
        let (server, dir, uuid) = test_game("crops");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let farmland = data::default_state("farmland").unwrap();
        let wheat = data::default_state("wheat").unwrap();
        let soil = BlockPos::new(2, -60, 2);
        let crop = BlockPos::new(2, -59, 2);
        game.set_block_and_broadcast(ow, soil, farmland, None);
        game.set_block_and_broadcast(ow, crop, wheat, None);
        {
            let player = game.players.get_mut(&uuid).unwrap();
            player.inventory[36] = ItemStack::new(data::item_id("bone_meal").unwrap(), 8);
            player.held_slot = 0;
        }
        // One bone meal advances the crop by 2..=5 stages and consumes one item.
        assert!(use_bone_meal(&mut game, &uuid, ow, crop, wheat));
        let after = game.world.get_block(ow, crop.x, crop.y, crop.z);
        let age = data::state_property(after, "age").and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
        assert!((2..=5).contains(&age), "unexpected age after bone meal: {age}");
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, 7);
        // Repeated bone meal matures the crop; mature crops reject further bone meal.
        for _ in 0..10 {
            let state = game.world.get_block(ow, crop.x, crop.y, crop.z);
            if data::state_property(state, "age") == Some("7") {
                break;
            }
            assert!(use_bone_meal(&mut game, &uuid, ow, crop, state));
        }
        let mature = game.world.get_block(ow, crop.x, crop.y, crop.z);
        assert_eq!(data::state_property(mature, "age"), Some("7"));
        let left = game.players.get(&uuid).unwrap().inventory[36].count;
        assert!(!use_bone_meal(&mut game, &uuid, ow, crop, mature));
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, left);

        // Random ticks grow a nearly-mature crop on wet farmland.
        let crop2 = BlockPos::new(3, -59, 2);
        let soil2 = BlockPos::new(3, -60, 2);
        game.set_block_and_broadcast(ow, soil2, farmland, None);
        let near = data::with_state_property(wheat, "age", "6").unwrap();
        game.set_block_and_broadcast(ow, crop2, near, None);
        for _ in 0..200 {
            random_tick_block(&mut game, ow, crop2);
            let state = game.world.get_block(ow, crop2.x, crop2.y, crop2.z);
            if data::state_property(state, "age") == Some("7") {
                break;
            }
        }
        let state = game.world.get_block(ow, crop2.x, crop2.y, crop2.z);
        assert_eq!(data::state_property(state, "age"), Some("7"), "crop should grow via random ticks");

        // Seed items map to their crop blocks.
        assert_eq!(crop_block_for_item(data::item_id("wheat_seeds").unwrap()), Some("wheat"));
        assert_eq!(crop_block_for_item(data::item_id("carrot").unwrap()), Some("carrots"));
        assert_eq!(crop_block_for_item(data::item_id("potato").unwrap()), Some("potatoes"));
        assert_eq!(crop_block_for_item(data::item_id("beetroot_seeds").unwrap()), Some("beetroots"));
        drop(game);
        cleanup(server, &dir);
    }

    #[test]
    fn sapling_grows_into_tree_with_bone_meal() {
        let (server, dir, _uuid) = test_game("sapling");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let sapling_pos = BlockPos::new(5, -60, 5);
        let sapling = data::default_state("oak_sapling").unwrap();
        game.set_block_and_broadcast(ow, sapling_pos, sapling, None);
        let oak_log = data::default_state("oak_log").unwrap();
        assert!(grow_sapling_at(&mut game, ow, sapling_pos, sapling), "sapling should grow");
        assert_eq!(game.world.get_block(ow, sapling_pos.x, sapling_pos.y, sapling_pos.z), oak_log);
        let mut leaves = 0;
        let mut near_leaf = false;
        for dx in -3..=3 {
            for dy in 0..=8 {
                for dz in -3..=3 {
                    let state = game.world.get_block(ow, sapling_pos.x + dx, sapling_pos.y + dy, sapling_pos.z + dz);
                    if data::block_name(state) == "oak_leaves" {
                        leaves += 1;
                        if data::state_property(state, "distance")
                            .and_then(|v| v.parse::<u8>().ok())
                            .is_some_and(|d| d <= 4)
                        {
                            near_leaf = true;
                        }
                    }
                }
            }
        }
        assert!(leaves > 10, "expected an oak canopy after growing, found {leaves} leaves");
        assert!(near_leaf, "grown leaves should have refreshed distance properties");
        drop(game);
        cleanup(server, &dir);
    }

    #[test]
    fn leaves_decay_after_logs_are_removed_but_persistent_leaves_survive() {
        let (server, dir, _uuid) = test_game("leaves");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let log = data::default_state("oak_log").unwrap();
        let leaves = data::default_state("oak_leaves").unwrap();
        let persistent = data::with_state_property(leaves, "persistent", "true").unwrap();
        let log_pos = BlockPos::new(6, -60, 6);
        let near = BlockPos::new(7, -60, 6);
        let far = BlockPos::new(8, -60, 6);
        let isolated = BlockPos::new(10, -60, 10);
        let kept = BlockPos::new(6, -59, 8);
        for (pos, state) in [(log_pos, log), (near, leaves), (far, leaves), (isolated, leaves), (kept, persistent)] {
            game.set_block_and_broadcast(ow, pos, state, None);
        }
        refresh_leaf_distances(&mut game, ow, log_pos, 4);
        let near_state = game.world.get_block(ow, near.x, near.y, near.z);
        assert_eq!(data::state_property(near_state, "distance"), Some("1"), "adjacent leaf distance");
        let far_state = game.world.get_block(ow, far.x, far.y, far.z);
        assert_eq!(data::state_property(far_state, "distance"), Some("2"), "second leaf distance");
        let isolated_state = game.world.get_block(ow, isolated.x, isolated.y, isolated.z);
        assert_eq!(data::state_property(isolated_state, "distance"), Some("7"), "isolated leaf distance");
        assert!(leaf_supported(&mut game, ow, near));
        assert!(leaf_supported(&mut game, ow, far));
        assert!(!leaf_supported(&mut game, ow, isolated), "isolated leaf must be unsupported");

        // Breaking the trunk queues nearby leaves and cascades once processing runs.
        game.set_block_and_broadcast(ow, log_pos, 0, None);
        for _ in 0..16 {
            game.process_pending_leaf_checks();
        }
        assert_eq!(game.world.get_block(ow, near.x, near.y, near.z), 0, "leaf should decay");
        assert_eq!(game.world.get_block(ow, far.x, far.y, far.z), 0, "cascade should reach far leaf");
        assert_eq!(game.world.get_block(ow, kept.x, kept.y, kept.z), persistent, "persistent leaves survive");

        // Random ticks decay unsupported non-persistent leaves as well.
        random_tick_block(&mut game, ow, isolated);
        assert_eq!(game.world.get_block(ow, isolated.x, isolated.y, isolated.z), 0);
        drop(game);
        cleanup(server, &dir);
    }

    #[test]
    fn weather_accumulates_and_melts_snow_on_ground_leaves_and_ice() {
        let (server, dir, _uuid) = test_game("snow");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        // Base terrain at flat spawn: grass at y=-61, air above.
        let ground_col = (2i32, 2i32);
        let ground_y = -60; // cell directly above the grass
        // A floating canopy of leaves: snow should settle on top of it.
        let leaf_col = (4i32, 4i32);
        let leaf_pos = BlockPos::new(4, -60, 4);
        let leaves = data::default_state("oak_leaves").unwrap();
        game.set_block_and_broadcast(ow, leaf_pos, leaves, None);
        let leaf_snow_y = -59;
        // Ice on water: put an ice block to verify snow on frozen water too.
        let ice_col = (5i32, 5i32);
        let ice_pos = BlockPos::new(5, -60, 5);
        let ice = data::default_state("ice").unwrap();
        game.set_block_and_broadcast(ow, ice_pos, ice, None);

        let cp = ChunkPos::new(0, 0);
        game.world.raining = true;
        game.world.thundering = false;
        // Accumulate snow while cold precipitation is active.
        for _ in 0..600 {
            game.tick += 1;
            weather_tick_column(&mut game, ow, cp, ground_col.0, ground_col.1, true);
            if data::block_name(game.world.get_block(ow, 2, ground_y, 2)) == "snow" {
                break;
            }
        }
        assert_eq!(
            data::block_name(game.world.get_block(ow, 2, ground_y, 2)),
            "snow",
            "snow should accumulate on grass"
        );
        let grass = game.world.get_block(ow, 2, -61, 2);
        assert_eq!(data::state_property(grass, "snowy"), Some("true"), "grass under snow becomes snowy");
        for _ in 0..600 {
            game.tick += 1;
            weather_tick_column(&mut game, ow, cp, leaf_col.0, leaf_col.1, true);
            if data::block_name(game.world.get_block(ow, 4, leaf_snow_y, 4)) == "snow" {
                break;
            }
        }
        assert_eq!(
            data::block_name(game.world.get_block(ow, 4, leaf_snow_y, 4)),
            "snow",
            "snow should rest on top of tree leaves"
        );
        // The layer on top of leaves is capped at 4 while ground layers can reach 8.
        let mut leaf_layers_max = 0;
        for _ in 0..1200 {
            game.tick += 1;
            weather_tick_column(&mut game, ow, cp, leaf_col.0, leaf_col.1, true);
            let state = game.world.get_block(ow, 4, leaf_snow_y, 4);
            if let Some(l) = data::state_property(state, "layers").and_then(|v| v.parse::<i32>().ok()) {
                leaf_layers_max = leaf_layers_max.max(l);
            }
        }
        assert_eq!(leaf_layers_max, 4, "snow on leaves should cap at four layers");
        for _ in 0..1200 {
            game.tick += 1;
            weather_tick_column(&mut game, ow, cp, ice_col.0, ice_col.1, true);
            if data::block_name(game.world.get_block(ow, 5, -59, 5)) == "snow" {
                break;
            }
        }
        assert_eq!(
            data::block_name(game.world.get_block(ow, 5, -59, 5)),
            "snow",
            "snow should settle on ice"
        );

        // Clear, warm weather melts everything back to air.
        game.world.raining = false;
        for _ in 0..4000 {
            game.tick += 1;
            weather_tick_column(&mut game, ow, cp, ground_col.0, ground_col.1, false);
            weather_tick_column(&mut game, ow, cp, leaf_col.0, leaf_col.1, false);
            weather_tick_column(&mut game, ow, cp, ice_col.0, ice_col.1, false);
            let grounded = data::block_name(game.world.get_block(ow, 2, ground_y, 2)) != "snow";
            let on_leaves = data::block_name(game.world.get_block(ow, 4, leaf_snow_y, 4)) != "snow";
            let on_ice = data::block_name(game.world.get_block(ow, 5, -59, 5)) != "snow";
            if grounded && on_leaves && on_ice {
                break;
            }
        }
        assert_eq!(game.world.get_block(ow, 2, ground_y, 2), 0, "ground snow should melt");
        assert_eq!(game.world.get_block(ow, 4, leaf_snow_y, 4), 0, "leaf snow should melt");
        assert_eq!(game.world.get_block(ow, 5, -59, 5), 0, "ice snow should melt");
        assert_eq!(game.world.get_block(ow, 4, -60, 4), leaves, "leaves stay after snow melts");
        let grass = game.world.get_block(ow, 2, -61, 2);
        assert_eq!(data::state_property(grass, "snowy"), Some("false"), "grass snowy resets after melt");
        drop(game);
        cleanup(server, &dir);
    }

    #[test]
    fn bamboo_and_kelp_grow_with_bone_meal_and_random_ticks() {
        let (server, dir, uuid) = test_game("grow");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let bamboo = data::default_state("bamboo").unwrap();
        let base = BlockPos::new(3, -60, 3);
        game.set_block_and_broadcast(ow, base, bamboo, None);
        {
            let player = game.players.get_mut(&uuid).unwrap();
            player.inventory[36] = ItemStack::new(data::item_id("bone_meal").unwrap(), 4);
            player.held_slot = 0;
        }
        let top_before = -59; // cell above the first bamboo
        assert!(use_bone_meal(&mut game, &uuid, ow, base, bamboo));
        assert_eq!(game.world.get_block(ow, 3, top_before, 3), bamboo, "bone meal grows bamboo");
        for _ in 0..300 {
            random_tick_block(&mut game, ow, base);
            if game.world.get_block(ow, 3, -58, 3) == bamboo || game.world.get_block(ow, 3, -57, 3) == bamboo {
                break;
            }
        }
        let height = (-60..=-55).filter(|y| data::block_name(game.world.get_block(ow, 3, *y, 3)) == "bamboo").count();
        assert!(height >= 2, "bamboo should grow via random ticks, height={height}");

        // Kelp grows through water under the surface.
        let kelp_pos = BlockPos::new(6, -60, 6);
        let water = data::default_state("water").unwrap();
        let kelp = data::default_state("kelp").unwrap();
        let kelp_plant = data::default_state("kelp_plant").unwrap();
        for y in -60..=-57 {
            game.set_block_and_broadcast(ow, BlockPos::new(6, y, 6), water, None);
        }
        game.set_block_and_broadcast(ow, kelp_pos, kelp, None);
        assert!(use_bone_meal(&mut game, &uuid, ow, kelp_pos, kelp));
        assert_eq!(game.world.get_block(ow, 6, -60, 6), kelp_plant, "old kelp head becomes a stalk");
        let above1 = game.world.get_block(ow, 6, -59, 6);
        let above2 = game.world.get_block(ow, 6, -58, 6);
        assert!(
            (above1 == kelp && data::block_name(above2) == "water")
                || (above1 == kelp_plant && above2 == kelp),
            "a new kelp head should be placed above the stalk (got {above1}, {above2})"
        );
        drop(game);
        cleanup(server, &dir);
    }

    #[test]
    fn stems_fruit_cocoa_and_nether_wart_grow_and_revert() {
        let (server, dir, uuid) = test_game("more_crops");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let farmland = data::default_state("farmland").unwrap();
        {
            let player = game.players.get_mut(&uuid).unwrap();
            player.inventory[36] = ItemStack::new(data::item_id("bone_meal").unwrap(), 16);
            player.held_slot = 0;
        }
        // --- Pumpkin stem: bone meal matures it and grows a pumpkin on adjacent soil ---
        let soil = BlockPos::new(2, -61, 2);
        let stem_pos = BlockPos::new(2, -60, 2);
        game.set_block_and_broadcast(ow, soil, farmland, None);
        let stem_near = data::with_state_property(data::default_state("pumpkin_stem").unwrap(), "age", "6").unwrap();
        game.set_block_and_broadcast(ow, stem_pos, stem_near, None);
        assert_eq!(
            crop_block_for_item(data::item_id("pumpkin_seeds").unwrap()),
            Some("pumpkin_stem")
        );
        assert!(use_bone_meal(&mut game, &uuid, ow, stem_pos, stem_near));
        for _ in 0..2000 {
            random_tick_block(&mut game, ow, stem_pos);
            let stem = game.world.get_block(ow, stem_pos.x, stem_pos.y, stem_pos.z);
            if data::block_name(stem) == "attached_pumpkin_stem" {
                break;
            }
        }
        let stem = game.world.get_block(ow, stem_pos.x, stem_pos.y, stem_pos.z);
        assert_eq!(data::block_name(stem), "attached_pumpkin_stem", "mature stem should attach to a fruit");
        let facing = data::state_property(stem, "facing").unwrap_or("north");
        let (fx, fz) = match facing {
            "north" => (0, -1),
            "south" => (0, 1),
            "west" => (-1, 0),
            _ => (1, 0),
        };
        let fruit_pos = stem_pos.offset(fx, 0, fz);
        assert_eq!(data::block_name(game.world.get_block(ow, fruit_pos.x, fruit_pos.y, fruit_pos.z)), "pumpkin");
        // Breaking the pumpkin reverts the attached stem to a mature stem.
        game.set_block_and_broadcast(ow, fruit_pos, 0, None);
        let reverted = game.world.get_block(ow, stem_pos.x, stem_pos.y, stem_pos.z);
        assert_eq!(data::block_name(reverted), "pumpkin_stem");
        assert_eq!(data::state_property(reverted, "age"), Some("7"));

        // --- Nether wart on soul sand: bone meal and random ticks advance age 0 -> 3 ---
        let soul_pos = BlockPos::new(4, -60, 2);
        let wart_pos = BlockPos::new(4, -59, 2);
        let soul = data::default_state("soul_sand").unwrap();
        let wart = data::default_state("nether_wart").unwrap();
        game.set_block_and_broadcast(ow, soul_pos, soul, None);
        game.set_block_and_broadcast(ow, wart_pos, wart, None);
        assert!(use_bone_meal(&mut game, &uuid, ow, wart_pos, wart));
        let after = game.world.get_block(ow, wart_pos.x, wart_pos.y, wart_pos.z);
        let age = data::state_property(after, "age").and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
        assert!(age >= 2, "bone meal should advance nether wart age, got {age}");
        for _ in 0..2000 {
            random_tick_block(&mut game, ow, wart_pos);
            let state = game.world.get_block(ow, wart_pos.x, wart_pos.y, wart_pos.z);
            if data::state_property(state, "age") == Some("3") {
                break;
            }
        }
        let mature_wart = game.world.get_block(ow, wart_pos.x, wart_pos.y, wart_pos.z);
        assert_eq!(data::state_property(mature_wart, "age"), Some("3"));

        // --- Cocoa beans: placed on the side of a jungle log, grown by bone meal ---
        let log_pos = BlockPos::new(6, -60, 6);
        let log = data::default_state("jungle_log").unwrap();
        game.set_block_and_broadcast(ow, log_pos, log, None);
        {
            let player = game.players.get_mut(&uuid).unwrap();
            player.x = 4.5;
            player.y = -60.0;
            player.z = 4.5;
            player.inventory[36] = ItemStack::new(data::item_id("cocoa_beans").unwrap(), 4);
            player.held_slot = 0;
        }
        let place = mcs_protocol::packet::play::sb::UseItemOn {
            hand: 0,
            location: log_pos,
            direction: 5, // east face of the log
            cursor_x: 0.5,
            cursor_y: 0.5,
            cursor_z: 0.5,
            inside_block: false,
            world_border_hit: false,
            sequence: 1,
        };
        game.handle_use_item_on(&uuid, &place);
        let cocoa_pos = BlockPos::new(7, -60, 6);
        let cocoa = game.world.get_block(ow, cocoa_pos.x, cocoa_pos.y, cocoa_pos.z);
        assert_eq!(data::block_name(cocoa), "cocoa", "cocoa should attach to the log's east face");
        assert_eq!(data::state_property(cocoa, "facing"), Some("east"));
        assert_eq!(data::state_property(cocoa, "age"), Some("0"));
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, 3);
        {
            let player = game.players.get_mut(&uuid).unwrap();
            player.inventory[36] = ItemStack::new(data::item_id("bone_meal").unwrap(), 8);
        }
        assert!(use_bone_meal(&mut game, &uuid, ow, cocoa_pos, cocoa));
        let cocoa_after = game.world.get_block(ow, cocoa_pos.x, cocoa_pos.y, cocoa_pos.z);
        assert_eq!(data::state_property(cocoa_after, "age"), Some("2"), "cocoa matures with bone meal");
        drop(game);
        cleanup(server, &dir);
    }

    #[test]
    fn lightning_strikes_damage_ignite_and_expire() {
        let (server, dir, uuid) = test_game("lightning");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        {
            let player = game.players.get_mut(&uuid).unwrap();
            player.x = 2.5;
            player.y = -60.0;
            player.z = 2.5;
            player.health = 20.0;
            player.last_damage = None;
        }
        game.world.ensure_chunk(ow, ChunkPos::new(0, 0));
        let bolt = strike_lightning_at(&mut game, ow, 2.5, -60.0, 2.5);
        assert!(bolt > 0);
        assert_eq!(game.lightning_bolts.len(), 1);
        let player = game.players.get(&uuid).unwrap();
        assert!(player.health < 20.0, "lightning should hurt the player, health={}", player.health);
        assert_eq!(
            data::block_name(game.world.get_block(ow, 2, -60, 2)),
            "fire",
            "lightning should ignite exposed ground"
        );
        // The bolt entity expires after its short lifetime.
        for _ in 0..12 {
            tick_lightning_pass(&mut game);
        }
        assert!(game.lightning_bolts.is_empty(), "lightning bolt should expire");
        // Thunder cells are deterministic, local and drift smoothly with the wind.
        let active_a = thunder_cell_active(42, 0, 0.5, 0.5);
        assert_eq!(active_a, thunder_cell_active(42, 0, 0.5, 0.5));
        assert!((1..5000).any(|s| thunder_cell_active(s, 0, 0.5, 0.5)));
        let seed = 42i64;
        let v0 = thunder_front_value(seed, 0, 100.0, 50.0);
        let secs = 5.0f64;
        let ticks = (secs * 20.0) as i64;
        let v1 = thunder_front_value(
            seed,
            ticks,
            100.0 - secs * THUNDER_FRONT_WIND_X,
            50.0 - secs * THUNDER_FRONT_WIND_Z,
        );
        assert!(
            (v0 - v1).abs() < 1e-9,
            "storm front should translate with the wind: {v0} vs {v1}"
        );
        // A fixed position sees the front change as it passes over (moving front).
        let mut changed = false;
        for secs in (0..600).step_by(30) {
            let t = (secs as f64 * 20.0) as i64;
            if (thunder_front_value(seed, t, 100.0, 50.0) - v0).abs() > 0.02 {
                changed = true;
                break;
            }
        }
        assert!(changed, "thunder front should move across a fixed position over time");
        game.world.raining = true;
        game.world.thundering = true;
        game.world.game_time = 0;
        let expected = if thunder_cell_active(game.world.seed(), 0, 2.5, 2.5) { 1.0 } else { 0.0 };
        assert_eq!(game.local_thunder_level(ow, 2.5, 2.5), expected);
        assert_eq!(game.local_thunder_level(DimensionKind::Nether, 2.5, 2.5), 0.0);
        drop(game);
        cleanup(server, &dir);
    }

    #[test]
    fn fire_ages_spreads_consumes_fuel_and_extinguishes() {
        let (server, dir, uuid) = test_game("fire");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let fire0 = data::default_state("fire").unwrap();
        let planks = data::default_state("oak_planks").unwrap();
        let log = data::default_state("oak_log").unwrap();
        let leaves = data::default_state("oak_leaves").unwrap();
        // Fuel bed: planks under the fire, a log beside it and leaves above.
        game.set_block_and_broadcast(ow, BlockPos::new(2, -61, 2), planks, None);
        game.set_block_and_broadcast(ow, BlockPos::new(3, -61, 2), log, None);
        game.set_block_and_broadcast(ow, BlockPos::new(2, -60, 3), leaves, None);
        let fire_pos = BlockPos::new(2, -60, 2);
        game.set_block_and_broadcast(ow, fire_pos, fire0, None);
        assert!(game.fire_blocks.contains(&(ow, fire_pos)), "fire must be tracked");

        // Age advances one tick at a time up to 15.
        for expected in 1..=3u8 {
            tick_fire(&mut game);
            let state = game.world.get_block(ow, fire_pos.x, fire_pos.y, fire_pos.z);
            assert_eq!(
                data::state_property(state, "age"),
                Some(expected.to_string().as_str()),
                "fire age after {expected} ticks"
            );
        }
        // Keep burning: the fire spreads into adjacent air and consumes wooden fuel.
        let mut spread = false;
        let mut consumed = false;
        for _ in 0..400 {
            tick_fire(&mut game);
            if game.fire_blocks.len() >= 2 {
                spread = true;
            }
            if data::block_name(game.world.get_block(ow, 2, -61, 2)) != "oak_planks" {
                consumed = true;
            }
            if spread && consumed {
                break;
            }
        }
        assert!(spread, "fire should spread or turn fuel into new fires");
        assert!(consumed, "fire should consume the wooden planks fuel");

        // Rain extinguishes exposed fire on temperate overworld ground.
        let mut rain_pos = None;
        'search: for z in (-64..64).step_by(2) {
            for x in (-64..64).step_by(2) {
                if !game.world.snow_capable(ow, x, z) {
                    rain_pos = Some(BlockPos::new(x, -60, z));
                    break 'search;
                }
            }
        }
        let rain_pos = rain_pos.expect("a temperate flat column");
        game.set_block_and_broadcast(ow, rain_pos, fire0, None);
        game.world.raining = true;
        tick_fire(&mut game);
        assert_eq!(
            game.world.get_block(ow, rain_pos.x, rain_pos.y, rain_pos.z),
            0,
            "rain should extinguish exposed fire"
        );
        assert!(!game.fire_blocks.contains(&(ow, rain_pos)));

        // In clear weather, fire without any fuel burns out after age 15.
        game.world.raining = false;
        let mut lone = rain_pos.offset(1, 0, 0);
        if game.fire_blocks.contains(&(ow, lone)) || data::block_name(game.world.get_block(ow, lone.x, lone.y, lone.z)) != "air" {
            lone = BlockPos::new(12, -60, 12);
            game.set_block_and_broadcast(ow, BlockPos::new(12, -60, 12), 0, None);
        }
        game.set_block_and_broadcast(ow, lone, fire0, None);
        for _ in 0..40 {
            tick_fire(&mut game);
        }
        assert_eq!(
            game.world.get_block(ow, lone.x, lone.y, lone.z),
            0,
            "fuel-less fire should extinguish after its age reaches 15"
        );

        // Netherrack keeps nether fires alive indefinitely.
        let nether = DimensionKind::Nether;
        game.set_block_and_broadcast(nether, BlockPos::new(2, 33, 2), fire0, None);
        for _ in 0..60 {
            tick_fire(&mut game);
        }
        assert_eq!(
            data::block_name(game.world.get_block(nether, 2, 33, 2)),
            "fire",
            "nether fire burns forever without fuel"
        );

        // Flint and steel ignites a fire block in the clicked adjacent air cell.
        {
            let player = game.players.get_mut(&uuid).unwrap();
            player.x = 5.5;
            player.y = -60.0;
            player.z = 5.5;
            player.inventory[36] = ItemStack::new(data::item_id("flint_and_steel").unwrap(), 1);
            player.held_slot = 0;
        }
        game.set_block_and_broadcast(ow, BlockPos::new(5, -60, 5), 0, None);
        let place = mcs_protocol::packet::play::sb::UseItemOn {
            hand: 0,
            location: BlockPos::new(5, -61, 5),
            direction: 1,
            cursor_x: 0.5,
            cursor_y: 0.5,
            cursor_z: 0.5,
            inside_block: false,
            world_border_hit: false,
            sequence: 2,
        };
        game.handle_use_item_on(&uuid, &place);
        assert_eq!(
            data::block_name(game.world.get_block(ow, 5, -60, 5)),
            "fire",
            "flint and steel should ignite a fire block"
        );
        drop(game);
        cleanup(server, &dir);
    }

    #[test]
    fn random_tick_pass_and_weather_sweep_run_on_loaded_chunks() {
        let (server, dir, _uuid) = test_game("pass");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        // Load chunks around the player like chunk streaming would.
        for cz in -3..=3 {
            for cx in -3..=3 {
                game.world.ensure_chunk(ow, ChunkPos::new(cx, cz));
            }
        }
        game.world.raining = true;
        game.world.weather_ticks = 10_000;
        for _ in 0..4 {
            game.tick += 1;
            random_tick_pass(&mut game);
            weather_sweep(&mut game);
            weather_sweep_all(&mut game);
            game.process_pending_leaf_checks();
        }
        // Advance the weather clock to trigger an automatic cycle change.
        game.world.weather_ticks = 1;
        game.advance_weather();
        assert!(!game.world.raining, "weather should toggle after the timer expires");
        assert!(game.world.weather_ticks > 0);
        drop(game);
        cleanup(server, &dir);
    }
}
