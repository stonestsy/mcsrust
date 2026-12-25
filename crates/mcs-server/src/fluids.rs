//! Fluid simulation (water/lava flow, falling columns, infinite water sources, water-lava
//! interactions) and block-update processing (falling sand/gravel, support-dependent
//! plants, torches, redstone components and two-block plants).

use mcs_data as data;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind, World};
use uuid::Uuid;

use crate::game::{DamageKind, Game};

/// Maximum queued block updates (protects against runaway cascades).
pub const MAX_QUEUED_UPDATES: usize = 16_384;
/// Updates processed per game tick.
pub const UPDATES_PER_TICK: usize = 1024;

const DIRS6: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];

/// Fluid or bubble-column medium occupying a block cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FluidKind {
    Water,
    Lava,
    BubbleUp,
    BubbleDown,
}

/// Whether a block state carries water (`waterlogged=true`).
pub fn is_waterlogged_state(state: u16) -> bool {
    data::state_property(state, "waterlogged") == Some("true")
}

/// Returns the same block state with `waterlogged=true` when the block supports it and is
/// currently not waterlogged.
fn waterloggable_state(state: u16) -> Option<u16> {
    if data::state_property(state, "waterlogged") == Some("false") {
        data::with_state_property(state, "waterlogged", "true")
    } else {
        None
    }
}

fn bubble_state(drag: bool) -> Option<u16> {
    data::state_by_property_pairs(
        "bubble_column",
        &[("drag", if drag { "true" } else { "false" })],
    )
}

/// Fluid medium at a world block position (water, lava, waterlogged block or bubble column).
pub fn fluid_kind_at(
    world: &mut World,
    dim: DimensionKind,
    x: i32,
    y: i32,
    z: i32,
) -> Option<FluidKind> {
    let (min_y, height) = {
        let info = world.info(dim);
        (info.min_y, info.height)
    };
    if y < min_y || y >= min_y + height {
        return None;
    }
    let state = world.get_block(dim, x, y, z);
    if state == 0 {
        return None;
    }
    let name = data::block_name(state);
    match name {
        "water" => Some(FluidKind::Water),
        "lava" => Some(FluidKind::Lava),
        "bubble_column" => Some(if data::state_property(state, "drag") == Some("true") {
            FluidKind::BubbleDown
        } else {
            FluidKind::BubbleUp
        }),
        _ if is_waterlogged_state(state) => Some(FluidKind::Water),
        _ => None,
    }
}

/// Queues a block position for a fluid/gravity/support update.
pub fn enqueue(game: &mut Game, dim: DimensionKind, pos: BlockPos) {
    if game.block_update_queue.len() < MAX_QUEUED_UPDATES {
        game.block_update_queue.push_back((dim, pos));
    }
}

/// Called by `Game::apply_block_change` whenever a block changes in a way that can affect
/// its neighbours (name change or fluid level change).
pub fn enqueue_around(game: &mut Game, dim: DimensionKind, pos: BlockPos) {
    enqueue(game, dim, pos);
    for (dx, dy, dz) in DIRS6 {
        enqueue(game, dim, pos.offset(dx, dy, dz));
    }
}

fn is_fluid_name(name: &str) -> bool {
    name == "water" || name == "lava"
}

fn fluid_state(name: &str, level: u8) -> Option<u16> {
    let base = data::default_state(name)?;
    data::with_state_property(base, "level", &level.to_string())
}

fn level_of(state: u16) -> u8 {
    data::state_property(state, "level")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(0)
}

fn max_spread(name: &str, dim: DimensionKind) -> u8 {
    if name == "lava" && dim != DimensionKind::Nether {
        3
    } else {
        7
    }
}

/// Whether a block can be replaced by a flowing fluid.
fn can_replace_with_fluid(state: u16) -> bool {
    if data::is_air(state) {
        return true;
    }
    let name = data::block_name(state);
    if is_fluid_name(name) {
        return false;
    }
    data::is_replaceable(state) && !data::is_liquid(state)
}

/// Writes a block change and refreshes light when opacity or emission changed.
fn set_block_with_light(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) {
    let old = game.world.get_block(dim, pos.x, pos.y, pos.z);
    if old == state {
        return;
    }
    let old_light = (data::block_light_emission(old), data::is_transparent(old));
    let new_light = (data::block_light_emission(state), data::is_transparent(state));
    if game.apply_block_change(dim, pos, state) && old_light != new_light {
        game.send_light_updates(dim, &[pos]);
    }
}

/// Expected fluid level for a non-source block given its neighbours, or `None` when no
/// upstream supplies it anymore.
fn expected_level(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    name: &str,
    max_level: u8,
) -> Option<u8> {
    let above = pos.offset(0, 1, 0);
    let above_state = game.world.get_block(dim, above.x, above.y, above.z);
    if data::block_name(above_state) == name {
        return Some(8);
    }
    let mut best: Option<u8> = None;
    for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
        let n = pos.offset(dx, 0, dz);
        let ns = game.world.get_block(dim, n.x, n.y, n.z);
        if name == "water" && is_waterlogged_state(ns) {
            // Waterlogged blocks act as water sources for adjacent flow.
            best = Some(best.map_or(1, |b: u8| b.min(1)));
            continue;
        }
        if data::block_name(ns) != name {
            continue;
        }
        let nl = level_of(ns);
        let cand = if nl >= 8 {
            // A falling column feeds horizontal flow only where its downward path is blocked.
            let below_n = n.offset(0, -1, 0);
            let bns = game.world.get_block(dim, below_n.x, below_n.y, below_n.z);
            let below_name = data::block_name(bns);
            if below_name == name || can_replace_with_fluid(bns) {
                continue;
            }
            1
        } else if nl == 0 {
            1
        } else {
            nl + 1
        };
        if cand <= max_level {
            best = Some(best.map_or(cand, |b: u8| b.min(cand)));
        }
    }
    best
}

/// Simulates one fluid block: lava/water mixing, infinite water sources, level decay,
/// downward flow and horizontal spreading.
pub fn fluid_tick(game: &mut Game, dim: DimensionKind, pos: BlockPos) {
    let state = game.world.get_block(dim, pos.x, pos.y, pos.z);
    let name = data::block_name(state);
    if !is_fluid_name(name) {
        return;
    }
    let (min_y, height) = {
        let info = game.world.info(dim);
        (info.min_y, info.height)
    };
    let in_bounds = |y: i32| y >= min_y && y < min_y + height;
    if !in_bounds(pos.y) {
        return;
    }

    // Water evaporates in the ultra-warm nether.
    if name == "water" && dim == DimensionKind::Nether {
        set_block_with_light(game, dim, pos, 0);
        game.broadcast_level_event(dim, pos, 1503, 0);
        if let Some(sound) = data::sound_id("block.fire.extinguish") {
            game.broadcast_sound(sound, 4, pos, 0.5, 1.0);
        }
        return;
    }

    // Water sources directly above soul sand / magma blocks become bubble columns.
    if name == "water" {
        let below = pos.offset(0, -1, 0);
        if in_bounds(below.y) {
            let bs = game.world.get_block(dim, below.x, below.y, below.z);
            let bname = data::block_name(bs);
            if (bname == "soul_sand" || bname == "magma_block") && level_of(state) == 0 {
                if let Some(st) = bubble_state(bname == "magma_block") {
                    set_block_with_light(game, dim, pos, st);
                }
                return;
            }
        }
    }

    // Water and lava react when they touch: lava sources become obsidian, flowing lava
    // solidifies into cobblestone.
    if name == "water" {
        for (dx, dy, dz) in DIRS6 {
            let n = pos.offset(dx, dy, dz);
            let ns = game.world.get_block(dim, n.x, n.y, n.z);
            if data::block_name(ns) == "lava" {
                let target = if level_of(ns) == 0 { "obsidian" } else { "cobblestone" };
                if let Some(st) = data::default_state(target) {
                    set_block_with_light(game, dim, n, st);
                }
            }
        }
    } else {
        for (dx, dy, dz) in DIRS6 {
            let n = pos.offset(dx, dy, dz);
            let ns = game.world.get_block(dim, n.x, n.y, n.z);
            if data::block_name(ns) == "water" || is_waterlogged_state(ns) {
                let target = if level_of(state) == 0 { "obsidian" } else { "cobblestone" };
                if let Some(st) = data::default_state(target) {
                    set_block_with_light(game, dim, pos, st);
                }
                return;
            }
        }
    }

    let level = level_of(state);
    let source = level == 0;
    let max_level = max_spread(name, dim);

    if !source {
        // Infinite water source: two horizontal source neighbours over solid ground.
        if name == "water" {
            let horizontal_sources = [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .filter(|&&(dx, dz)| {
                    let n = pos.offset(dx, 0, dz);
                    let s = game.world.get_block(dim, n.x, n.y, n.z);
                    (data::block_name(s) == "water" && level_of(s) == 0)
                        || is_waterlogged_state(s)
                })
                .count();
            let below = game.world.get_block(dim, pos.x, pos.y - 1, pos.z);
            if horizontal_sources >= 2 && data::is_solid(below) {
                if let Some(st) = fluid_state("water", 0) {
                    set_block_with_light(game, dim, pos, st);
                }
                return;
            }
        }
        match expected_level(game, dim, pos, name, max_level) {
            Some(exp) => {
                if exp != level {
                    if let Some(st) = fluid_state(name, exp) {
                        set_block_with_light(game, dim, pos, st);
                    }
                    return;
                }
            }
            None => {
                set_block_with_light(game, dim, pos, 0);
                return;
            }
        }
    }

    // Flow downward first; falling fluids do not spread sideways from the same cell.
    let below_pos = pos.offset(0, -1, 0);
    if !in_bounds(below_pos.y) {
        return; // bottom of the world acts as a drain
    }
    let below_state = game.world.get_block(dim, below_pos.x, below_pos.y, below_pos.z);
    if name == "water" {
        if let Some(wl) = waterloggable_state(below_state) {
            set_block_with_light(game, dim, below_pos, wl);
            return;
        }
    }
    let below_name = data::block_name(below_state);
    let below_is_same = below_name == name;
    let below_level = if below_is_same { level_of(below_state) } else { 255 };
    let can_fall = can_replace_with_fluid(below_state)
        || (below_is_same && below_level != 0 && below_level != 8);
    if can_fall {
        if below_level != 8 {
            if let Some(st) = fluid_state(name, 8) {
                set_block_with_light(game, dim, below_pos, st);
            }
        }
        return;
    }
    if below_is_same && below_level == 8 {
        return;
    }

    // Spread horizontally with attenuation (falling columns spread at level 1).
    let spread_level = if level >= 8 { 1 } else { level + 1 };
    if spread_level > max_level {
        return;
    }
    for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
        let n = pos.offset(dx, 0, dz);
        let ns = game.world.get_block(dim, n.x, n.y, n.z);
        let n_name = data::block_name(ns);
        if can_replace_with_fluid(ns) {
            if let Some(st) = fluid_state(name, spread_level) {
                set_block_with_light(game, dim, n, st);
            }
        } else if name == "water" && waterloggable_state(ns).is_some() {
            if let Some(wl) = waterloggable_state(ns) {
                set_block_with_light(game, dim, n, wl);
            }
        } else if n_name == name {
            let nl = level_of(ns);
            // Only strengthen weaker horizontal flow; never overwrite sources or falling columns.
            if nl != 0 && nl < 8 && nl > spread_level {
                if let Some(st) = fluid_state(name, spread_level) {
                    set_block_with_light(game, dim, n, st);
                }
            }
        }
    }
}

/// Maintains a bubble column block: checks support (soul sand / magma block / column
/// below), syncs the drag direction and extends upward through water sources.
fn bubble_column_tick(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) {
    let (min_y, height) = {
        let info = game.world.info(dim);
        (info.min_y, info.height)
    };
    let in_bounds = |y: i32| y >= min_y && y < min_y + height;
    let below_pos = pos.offset(0, -1, 0);
    let below_state = if in_bounds(below_pos.y) {
        game.world.get_block(dim, below_pos.x, below_pos.y, below_pos.z)
    } else {
        0
    };
    let below_name = data::block_name(below_state);
    if !matches!(below_name, "soul_sand" | "magma_block" | "bubble_column") {
        // Support removed: release the water source the column replaced.
        if let Some(st) = fluid_state("water", 0) {
            set_block_with_light(game, dim, pos, st);
        }
        return;
    }
    let drag = data::state_property(state, "drag") == Some("true");
    let expected_drag = match below_name {
        "magma_block" => true,
        "soul_sand" => false,
        _ => data::state_property(below_state, "drag") == Some("true"),
    };
    if expected_drag != drag {
        if let Some(st) = bubble_state(expected_drag) {
            set_block_with_light(game, dim, pos, st);
        }
    }
    let above_pos = pos.offset(0, 1, 0);
    if in_bounds(above_pos.y) {
        let above_state = game.world.get_block(dim, above_pos.x, above_pos.y, above_pos.z);
        if data::block_name(above_state) == "water" && level_of(above_state) == 0 {
            if let Some(st) = bubble_state(expected_drag) {
                set_block_with_light(game, dim, above_pos, st);
            }
        }
    }
}

/// Waterlogged blocks behave like water sources: react with adjacent lava and flow down
/// or spread horizontally into air, replaceable blocks and empty waterloggable blocks.
fn waterlogged_tick(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) {
    // Waterlogged blocks cannot retain water in the ultra-warm nether.
    if dim == DimensionKind::Nether {
        if let Some(stripped) = data::with_state_property(state, "waterlogged", "false") {
            set_block_with_light(game, dim, pos, stripped);
        }
        return;
    }
    let (min_y, height) = {
        let info = game.world.info(dim);
        (info.min_y, info.height)
    };
    let in_bounds = |y: i32| y >= min_y && y < min_y + height;
    for (dx, dy, dz) in DIRS6 {
        let n = pos.offset(dx, dy, dz);
        let ns = game.world.get_block(dim, n.x, n.y, n.z);
        if data::block_name(ns) == "lava" {
            let target = if level_of(ns) == 0 { "obsidian" } else { "cobblestone" };
            if let Some(st) = data::default_state(target) {
                set_block_with_light(game, dim, n, st);
            }
        }
    }
    let below_pos = pos.offset(0, -1, 0);
    if in_bounds(below_pos.y) {
        let bs = game.world.get_block(dim, below_pos.x, below_pos.y, below_pos.z);
        let bname = data::block_name(bs);
        if can_replace_with_fluid(bs) {
            if let Some(st) = fluid_state("water", 8) {
                set_block_with_light(game, dim, below_pos, st);
            }
            return;
        }
        if let Some(wl) = waterloggable_state(bs) {
            set_block_with_light(game, dim, below_pos, wl);
            return;
        }
        if bname == "water" {
            let bl = level_of(bs);
            if bl != 0 && bl != 8 {
                if let Some(st) = fluid_state("water", 8) {
                    set_block_with_light(game, dim, below_pos, st);
                }
            }
            return;
        }
    }
    for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
        let n = pos.offset(dx, 0, dz);
        let ns = game.world.get_block(dim, n.x, n.y, n.z);
        if can_replace_with_fluid(ns) {
            if let Some(st) = fluid_state("water", 1) {
                set_block_with_light(game, dim, n, st);
            }
        } else if let Some(wl) = waterloggable_state(ns) {
            set_block_with_light(game, dim, n, wl);
        }
    }
}

fn is_falling_block(name: &str) -> bool {
    matches!(name, "sand" | "red_sand" | "gravel" | "suspicious_sand" | "suspicious_gravel")
}

fn is_plant_like(name: &str) -> bool {
    matches!(
        name,
        "short_grass"
            | "fern"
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
            | "brown_mushroom"
            | "red_mushroom"
            | "dead_bush"
            | "sweet_berry_bush"
            | "wheat"
            | "carrots"
            | "potatoes"
            | "beetroots"
            | "pumpkin_stem"
            | "melon_stem"
            | "attached_pumpkin_stem"
            | "attached_melon_stem"
            | "torch"
            | "soul_torch"
            | "redstone_torch"
            | "redstone_wire"
            | "lever"
            | "snow"
            | "cactus"
    )
}

fn is_double_plant(name: &str) -> bool {
    matches!(
        name,
        "tall_grass" | "fern" | "large_fern" | "lilac" | "rose_bush" | "peony" | "sunflower"
    )
}

fn requires_support(name: &str) -> bool {
    is_plant_like(name)
        || is_double_plant(name)
        || matches!(
            name,
            "wall_torch"
                | "soul_wall_torch"
                | "redstone_wall_torch"
                | "lily_pad"
                | "vine"
                | "cocoa"
                | "nether_wart"
                | "sugar_cane"
                | "bamboo"
        )
}

/// Horizontal offset from a facing property name.
fn facing_offset(facing: &str) -> (i32, i32) {
    match facing {
        "north" => (0, -1),
        "south" => (0, 1),
        "west" => (-1, 0),
        _ => (1, 0),
    }
}

fn is_supported(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    state: u16,
    name: &str,
) -> bool {
    let below_pos = pos.offset(0, -1, 0);
    let below = game.world.get_block(dim, below_pos.x, below_pos.y, below_pos.z);
    let below_name = data::block_name(below);
    match name {
        "lily_pad" => below_name == "water",
        "nether_wart" => below_name == "soul_sand",
        "cactus" => matches!(below_name, "sand" | "red_sand" | "cactus"),
        "sugar_cane" => matches!(
            below_name,
            "sand" | "dirt" | "grass_block" | "coarse_dirt" | "podzol" | "mud" | "sugar_cane"
        ),
        "bamboo" => below_name == "bamboo" || data::is_solid(below),
        "cocoa" => {
            let facing = data::state_property(state, "facing").unwrap_or("north");
            let (dx, dz) = facing_offset(facing);
            let support_pos = pos.offset(-dx, 0, -dz);
            let support = game.world.get_block(dim, support_pos.x, support_pos.y, support_pos.z);
            matches!(data::block_name(support), "jungle_log" | "jungle_wood")
        }
        "wall_torch" | "soul_wall_torch" | "redstone_wall_torch" => {
            let facing = data::state_property(state, "facing").unwrap_or("north");
            let (dx, dz) = facing_offset(facing);
            let support_pos = pos.offset(-dx, 0, -dz);
            let support = game.world.get_block(dim, support_pos.x, support_pos.y, support_pos.z);
            data::is_solid(support)
        }
        "vine" => {
            let mut attached = false;
            for (dx, dy, dz) in DIRS6 {
                let n = pos.offset(dx, dy, dz);
                let s = game.world.get_block(dim, n.x, n.y, n.z);
                if data::is_solid(s) && !data::is_air(s) {
                    attached = true;
                    break;
                }
            }
            attached
        }
        _ if is_double_plant(name) => {
            if data::state_property(state, "half") == Some("upper") {
                below_name == name
            } else {
                data::is_solid(below)
            }
        }
        _ if is_plant_like(name) => data::is_solid(below),
        _ => true,
    }
}

/// Processes one queued block update: fluids, falling blocks and support checks.
fn process_update(game: &mut Game, dim: DimensionKind, pos: BlockPos) {
    let (min_y, height) = {
        let info = game.world.info(dim);
        (info.min_y, info.height)
    };
    if pos.y < min_y || pos.y >= min_y + height {
        return;
    }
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
    if name == "bubble_column" {
        bubble_column_tick(game, dim, pos, state);
        return;
    }
    if is_waterlogged_state(state) {
        waterlogged_tick(game, dim, pos, state);
        return;
    }
    if is_fluid_name(name) {
        fluid_tick(game, dim, pos);
        return;
    }
    if is_falling_block(name) {
        let below = pos.offset(0, -1, 0);
        if below.y >= min_y && below.y < min_y + height {
            let bs = game.world.get_block(dim, below.x, below.y, below.z);
            let replaceable = data::is_air(bs)
                || data::is_liquid(bs)
                || (data::is_replaceable(bs) && !data::is_liquid(bs));
            if replaceable {
                set_block_with_light(game, dim, below, state);
                set_block_with_light(game, dim, pos, 0);
                // Keep falling on the following ticks.
                enqueue(game, dim, below);
            }
        }
        return;
    }
    if requires_support(name) && !is_supported(game, dim, pos, state, name) {
        set_block_with_light(game, dim, pos, 0);
        game.broadcast_level_event(dim, pos, 2001, i32::from(state));
    }
}

/// Processes up to [`UPDATES_PER_TICK`] queued fluid/block updates.
pub fn tick_block_updates(game: &mut Game) {
    let mut budget = UPDATES_PER_TICK;
    while budget > 0 {
        let Some((dim, pos)) = game.block_update_queue.pop_front() else {
            break;
        };
        budget -= 1;
        process_update(game, dim, pos);
    }
}

/// Per-tick water effects on players: tracks swimming state, applies drowning damage and
/// pushes players inside bubble columns upward or downward.
pub fn tick_water_entities(game: &mut Game) {
    let now_tick = game.tick;
    let players: Vec<(Uuid, DimensionKind, f64, f64, f64, i32, bool)> = game
        .players
        .values()
        .map(|p| (p.uuid, p.dim, p.x, p.y, p.z, p.game_mode, p.dead))
        .collect();
    for (uuid, dim, x, y, z, game_mode, dead) in players {
        let fx = x.floor() as i32;
        let fy = y.floor() as i32;
        let fz = z.floor() as i32;
        let head_y = (y + 1.62).floor() as i32;
        let feet_kind = fluid_kind_at(&mut game.world, dim, fx, fy, fz);
        let head_kind = fluid_kind_at(&mut game.world, dim, fx, head_y, fz);
        let is_water = |k: Option<FluidKind>| {
            matches!(
                k,
                Some(FluidKind::Water | FluidKind::BubbleUp | FluidKind::BubbleDown)
            )
        };
        let in_water = is_water(feet_kind) || is_water(head_kind);
        let in_lava = matches!(feet_kind, Some(FluidKind::Lava))
            || matches!(head_kind, Some(FluidKind::Lava));
        let head_underwater = is_water(head_kind);
        let feet_name = data::block_name(game.world.get_block(dim, fx, fy, fz));
        let head_name = data::block_name(game.world.get_block(dim, fx, head_y, fz));
        let in_fire = feet_name == "fire"
            || feet_name == "soul_fire"
            || head_name == "fire"
            || head_name == "soul_fire";
        let mut drown_damage = false;
        let mut lava_damage = false;
        let mut burn_damage = false;
        if let Some(p) = game.players.get_mut(&uuid) {
            p.in_water = in_water;
            p.in_lava = in_lava;
            p.head_underwater = head_underwater;
            let water_breathing =
                crate::effects::has_effect(p, crate::effects::WATER_BREATHING).is_some();
            if head_underwater && !dead && game_mode != 1 && game_mode != 3 && !water_breathing {
                p.drown_ticks = p.drown_ticks.saturating_add(1);
                if p.drown_ticks >= 300 && (p.drown_ticks - 300) % 20 == 0 {
                    drown_damage = true;
                }
            } else {
                p.drown_ticks = 0;
            }
            if !dead && game_mode != 1 && game_mode != 3 {
                let fire_res =
                    crate::effects::has_effect(p, crate::effects::FIRE_RESISTANCE).is_some();
                if in_lava {
                    p.burn_ticks = p.burn_ticks.max(160);
                    if now_tick % 10 == 0 && !fire_res {
                        lava_damage = true;
                    }
                } else if in_fire {
                    p.burn_ticks = p.burn_ticks.max(160);
                } else if in_water {
                    p.burn_ticks = 0;
                }
                if p.burn_ticks > 0 {
                    if !in_lava && !in_water && now_tick % 20 == 0 && !fire_res {
                        burn_damage = true;
                    }
                    p.burn_ticks = p.burn_ticks.saturating_sub(1);
                }
            }
        }
        if drown_damage {
            game.damage_player(&uuid, 2.0, DamageKind::Drown);
        }
        if lava_damage {
            game.damage_player(&uuid, 4.0, DamageKind::Lava);
        }
        if burn_damage {
            game.damage_player(&uuid, 1.0, DamageKind::Fire);
        }
        if dead {
            continue;
        }
        // Bubble columns push players upward (soul sand) or downward (magma).
        let bubble = match (feet_kind, head_kind) {
            (Some(FluidKind::BubbleUp), _) | (_, Some(FluidKind::BubbleUp)) => {
                Some(FluidKind::BubbleUp)
            }
            (Some(FluidKind::BubbleDown), _) | (_, Some(FluidKind::BubbleDown)) => {
                Some(FluidKind::BubbleDown)
            }
            _ => None,
        };
        if let Some(kind) = bubble {
            let delta = match kind {
                FluidKind::BubbleUp => 0.28,
                _ => -0.22,
            };
            let new_y = y + delta;
            let blocked = if delta > 0.0 {
                let check_y = (new_y + 1.8).floor() as i32;
                data::is_solid(game.world.get_block(dim, fx, check_y, fz))
            } else {
                let check_y = new_y.floor() as i32;
                data::is_solid(game.world.get_block(dim, fx, check_y, fz))
            };
            if !blocked && new_y.is_finite() {
                game.teleport_player(&uuid, x, new_y, z);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::game::{CancelToken, GameMode, NewPlayer, Server};

    fn test_game(tag: &str) -> (std::sync::Arc<Server>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("mcsrust-fluids-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        config.difficulty = 0;
        let server = Server::new(config).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let uuid = crate::auth::offline_uuid("Flow");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            NewPlayer {
                uuid,
                name: "Flow".into(),
                tx,
                cancel: CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        game.players.get_mut(&uuid).unwrap().game_mode = GameMode::Survival.as_i32();
        drop(game);
        (server, dir)
    }

    fn pump(game: &mut Game, ticks: usize) {
        for _ in 0..ticks {
            let mut guard = 0;
            while !game.block_update_queue.is_empty() && guard < 200 {
                tick_block_updates(game);
                guard += 1;
            }
        }
    }

    fn state_of(name: &str, level: u8) -> u16 {
        fluid_state(name, level).unwrap()
    }

    #[test]
    fn water_falls_spreads_and_dries_up() {
        let (server, dir) = test_game("water");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        // Solid platform under the source and over the surrounding flat terrain.
        let source = BlockPos::new(2, -58, 2);
        game.set_block_and_broadcast(ow, source, state_of("water", 0), None);
        pump(&mut game, 60);

        let below = game.world.get_block(ow, 2, -59, 2);
        assert_eq!(data::block_name(below), "water");
        assert_eq!(level_of(below), 8, "water under a source must be falling");
        // The falling column reaches the ground (top solid y=-61, fluid at y=-60).
        assert_eq!(level_of(game.world.get_block(ow, 2, -60, 2)), 8);
        // Horizontal spread along the ground: level 1 adjacent, fading with distance.
        assert_eq!(level_of(game.world.get_block(ow, 3, -60, 2)), 1);
        assert_eq!(level_of(game.world.get_block(ow, 4, -60, 2)), 2);
        assert_eq!(level_of(game.world.get_block(ow, 5, -60, 2)), 3);
        assert_eq!(level_of(game.world.get_block(ow, 6, -60, 2)), 4);
        // Water does not spread forever (max horizontal distance 7).
        assert_ne!(data::block_name(game.world.get_block(ow, 10, -60, 2)), "water");
        // It also spreads in the other directions at the bottom of the column.
        assert_eq!(level_of(game.world.get_block(ow, 2, -60, 3)), 1);

        // Removing the source makes every flowing block dry up.
        game.set_block_and_broadcast(ow, source, 0, None);
        pump(&mut game, 80);
        assert_eq!(game.world.get_block(ow, 2, -59, 2), 0);
        assert_eq!(game.world.get_block(ow, 2, -60, 2), 0);
        assert_eq!(game.world.get_block(ow, 3, -60, 2), 0);
        assert_eq!(game.world.get_block(ow, 5, -60, 2), 0);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn infinite_water_source_and_lava_interactions() {
        let (server, dir) = test_game("mixin");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        // Two water sources with a one-block gap over solid ground form a new source.
        let left = BlockPos::new(2, -60, 2);
        let gap = BlockPos::new(3, -60, 2);
        let right = BlockPos::new(4, -60, 2);
        game.set_block_and_broadcast(ow, left, state_of("water", 0), None);
        game.set_block_and_broadcast(ow, right, state_of("water", 0), None);
        assert_eq!(data::block_name(game.world.get_block(ow, gap.x, gap.y, gap.z)), "air");
        pump(&mut game, 40);
        let gap_state = game.world.get_block(ow, gap.x, gap.y, gap.z);
        assert_eq!(data::block_name(gap_state), "water");
        assert_eq!(level_of(gap_state), 0, "gap between two sources becomes an infinite source");

        // Flowing lava adjacent to water turns into cobblestone; lava sources become obsidian.
        let flowing_lava = BlockPos::new(8, -60, 8);
        let water_next = BlockPos::new(9, -60, 8);
        game.set_block_and_broadcast(ow, flowing_lava, state_of("lava", 1), None);
        game.set_block_and_broadcast(ow, water_next, state_of("water", 0), None);
        pump(&mut game, 10);
        assert_eq!(
            data::block_name(game.world.get_block(ow, flowing_lava.x, flowing_lava.y, flowing_lava.z)),
            "cobblestone",
            "flowing lava solidifies when touching water"
        );
        let lava_src = BlockPos::new(11, -60, 11);
        let water_src = BlockPos::new(12, -60, 11);
        game.set_block_and_broadcast(ow, lava_src, state_of("lava", 0), None);
        game.set_block_and_broadcast(ow, water_src, state_of("water", 0), None);
        pump(&mut game, 10);
        let names = [
            data::block_name(game.world.get_block(ow, lava_src.x, lava_src.y, lava_src.z)),
            data::block_name(game.world.get_block(ow, water_src.x, water_src.y, water_src.z)),
        ];
        assert!(
            names.contains(&"obsidian"),
            "lava source + water should produce obsidian, got {names:?}"
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lava_spread_distance_is_limited_in_overworld() {
        let (server, dir) = test_game("lava");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let src = BlockPos::new(2, -60, 10);
        game.set_block_and_broadcast(ow, src, state_of("lava", 0), None);
        pump(&mut game, 40);
        assert_eq!(level_of(game.world.get_block(ow, 3, -60, 10)), 1);
        assert_eq!(level_of(game.world.get_block(ow, 4, -60, 10)), 2);
        assert_eq!(level_of(game.world.get_block(ow, 5, -60, 10)), 3);
        assert_ne!(
            data::block_name(game.world.get_block(ow, 6, -60, 10)),
            "lava",
            "overworld lava spreads at most three blocks horizontally"
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waterlogged_blocks_fill_flow_and_release_water() {
        let (server, dir) = test_game("waterlogged");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let slab_default = data::default_state("oak_slab").unwrap();
        assert_eq!(data::state_property(slab_default, "waterlogged"), Some("false"));
        let slab_pos = BlockPos::new(2, -60, 2);
        game.set_block_and_broadcast(ow, slab_pos, slab_default, None);
        game.set_block_and_broadcast(ow, BlockPos::new(1, -60, 2), state_of("water", 0), None);
        pump(&mut game, 20);
        let slab_state = game.world.get_block(ow, 2, -60, 2);
        assert_eq!(data::block_name(slab_state), "oak_slab");
        assert_eq!(
            data::state_property(slab_state, "waterlogged"),
            Some("true"),
            "flowing water should waterlog the slab"
        );

        // A waterlogged block acts as a water source and flows into nearby air.
        let waterlogged_slab =
            data::with_state_property(slab_default, "waterlogged", "true").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(10, -60, 10), waterlogged_slab, None);
        pump(&mut game, 10);
        let neighbor = game.world.get_block(ow, 11, -60, 10);
        assert_eq!(data::block_name(neighbor), "water");
        assert_eq!(level_of(neighbor), 1, "waterlogged block spreads level-1 water");

        // Breaking a waterlogged block releases water as a source block.
        let break_pos = BlockPos::new(14, -60, 14);
        game.set_block_and_broadcast(ow, break_pos, waterlogged_slab, None);
        pump(&mut game, 2);
        game.set_block_and_broadcast(ow, break_pos, 0, None);
        let released = game.world.get_block(ow, 14, -60, 14);
        assert_eq!(data::block_name(released), "water");
        assert_eq!(level_of(released), 0, "broken waterlogged block releases a source");
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bubble_columns_form_extend_and_move_entities() {
        use crate::mobs::MobKind;
        let (server, dir) = test_game("bubble");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        // Upward bubble column: soul sand below water sources at y=-60 and y=-59.
        game.set_block_and_broadcast(
            ow,
            BlockPos::new(2, -61, 2),
            data::default_state("soul_sand").unwrap(),
            None,
        );
        game.set_block_and_broadcast(ow, BlockPos::new(2, -60, 2), state_of("water", 0), None);
        game.set_block_and_broadcast(ow, BlockPos::new(2, -59, 2), state_of("water", 0), None);
        pump(&mut game, 20);
        for y in [-60, -59] {
            let state = game.world.get_block(ow, 2, y, 2);
            assert_eq!(data::block_name(state), "bubble_column", "bubble at y={y}");
            assert_eq!(data::state_property(state, "drag"), Some("false"));
        }
        // Mobs are lifted by upward bubble columns.
        let cow = game.spawn_mob(MobKind::Cow, ow, 2.5, -60.0, 2.5);
        let start_y = game.mobs.get(&cow).unwrap().y;
        for _ in 0..5 {
            game.tick_mobs();
        }
        assert!(
            game.mobs.get(&cow).map_or(true, |m| m.y > start_y + 0.3),
            "cow should be lifted by the bubble column"
        );
        // Players are pushed upward as well.
        let uuid = crate::auth::offline_uuid("Flow");
        game.teleport_player(&uuid, 2.5, -60.0, 2.5);
        let before = game.players.get(&uuid).unwrap().y;
        crate::fluids::tick_water_entities(&mut game);
        let player = game.players.get(&uuid).unwrap();
        assert!(player.y > before, "player should rise inside an upward bubble column");
        assert!(player.in_water);

        // Downward bubble column: magma block below the water sources.
        game.set_block_and_broadcast(
            ow,
            BlockPos::new(8, -61, 8),
            data::default_state("magma_block").unwrap(),
            None,
        );
        game.set_block_and_broadcast(ow, BlockPos::new(8, -60, 8), state_of("water", 0), None);
        game.set_block_and_broadcast(ow, BlockPos::new(8, -59, 8), state_of("water", 0), None);
        pump(&mut game, 20);
        let state = game.world.get_block(ow, 8, -60, 8);
        assert_eq!(data::block_name(state), "bubble_column");
        assert_eq!(data::state_property(state, "drag"), Some("true"));
        let cow2 = game.spawn_mob(MobKind::Cow, ow, 8.5, -59.0, 8.5);
        let start_y2 = game.mobs.get(&cow2).unwrap().y;
        for _ in 0..5 {
            game.tick_mobs();
        }
        assert!(
            game.mobs.get(&cow2).map_or(true, |m| m.y < start_y2 - 0.1),
            "cow should be pulled down by a downward bubble column"
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn water_cushions_falls_mobs_swim_and_players_drown() {
        use crate::mobs::MobKind;
        let (server, dir) = test_game("swim");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let uuid = crate::auth::offline_uuid("Flow");
        // A single static water source cushions a 5-block fall.
        game.set_block_and_broadcast(ow, BlockPos::new(5, -60, 5), state_of("water", 0), None);
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 5.5;
            p.y = -55.0;
            p.z = 5.5;
            p.on_ground = false;
            p.was_on_ground = false;
            p.peak_y = -55.0;
            p.fall_start_y = -55.0;
            p.health = 20.0;
            p.last_damage = None;
            p.dead = false;
        }
        game.handle_movement(&uuid, Some(5.5), Some(-60.0), Some(5.5), None, None, true);
        assert_eq!(
            game.players.get(&uuid).unwrap().health,
            20.0,
            "landing in water should prevent fall damage"
        );
        // The same fall on dry ground damages the player.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 7.5;
            p.y = -55.0;
            p.z = 7.5;
            p.on_ground = false;
            p.was_on_ground = false;
            p.peak_y = -55.0;
            p.fall_start_y = -55.0;
            p.health = 20.0;
            p.last_damage = None;
        }
        game.handle_movement(&uuid, Some(7.5), Some(-60.0), Some(7.5), None, None, true);
        assert!(
            game.players.get(&uuid).unwrap().health < 20.0,
            "falling on dry land should hurt"
        );

        // A 3-block static water column: player's eyes are underwater and they drown
        // after 15 seconds (300 ticks), taking 2 damage every second afterwards.
        for y in [-60, -59, -58] {
            game.set_block_and_broadcast(ow, BlockPos::new(9, y, 9), state_of("water", 0), None);
        }
        game.teleport_player(&uuid, 9.5, -59.5, 9.5);
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 20.0;
            p.last_damage = None;
            p.drown_ticks = 0;
            p.dead = false;
        }
        for _ in 0..299 {
            tick_water_entities(&mut game);
        }
        let p = game.players.get(&uuid).unwrap();
        assert!(p.in_water && p.head_underwater);
        assert_eq!(p.health, 20.0, "no drowning before 300 ticks underwater");
        tick_water_entities(&mut game);
        let p = game.players.get(&uuid).unwrap();
        assert!(p.health < 20.0, "drowning damage should start at 300 ticks");

        // Submerged mobs swim upward via buoyancy.
        for y in [-60, -59, -58] {
            game.set_block_and_broadcast(ow, BlockPos::new(12, y, 12), state_of("water", 0), None);
        }
        let cow = game.spawn_mob(MobKind::Cow, ow, 12.5, -60.0, 12.5);
        let start_y = game.mobs.get(&cow).unwrap().y;
        for _ in 0..5 {
            game.tick_mobs();
        }
        assert!(
            game.mobs.get(&cow).map_or(true, |m| m.y > start_y + 0.05),
            "submerged cow should float upward"
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gravity_blocks_fall_and_unsupported_blocks_pop() {
        let (server, dir) = test_game("gravity");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let sand_state = data::default_state("sand").unwrap();
        let sand_start = BlockPos::new(4, -55, 4);
        game.set_block_and_broadcast(ow, sand_start, sand_state, None);
        pump(&mut game, 20);
        assert_eq!(game.world.get_block(ow, 4, -55, 4), 0, "sand should leave its start position");
        assert_eq!(
            game.world.get_block(ow, 4, -60, 4),
            sand_state,
            "sand should land on the flat surface at y=-60"
        );

        // Torch and flower pop when the block supporting them is removed.
        let soil = BlockPos::new(6, -61, 6);
        let torch_pos = BlockPos::new(6, -60, 6);
        game.set_block_and_broadcast(ow, torch_pos, data::default_state("torch").unwrap(), None);
        pump(&mut game, 5);
        assert_eq!(data::block_name(game.world.get_block(ow, 6, -60, 6)), "torch");
        game.set_block_and_broadcast(ow, soil, 0, None);
        pump(&mut game, 5);
        assert_eq!(
            game.world.get_block(ow, 6, -60, 6),
            0,
            "torch should break when its supporting block is removed"
        );
        // Tall grass pops when the soil below disappears.
        let grass_soil = BlockPos::new(8, -61, 8);
        let lower = BlockPos::new(8, -60, 8);
        let upper = BlockPos::new(8, -59, 8);
        let tall = data::state_by_property_pairs("tall_grass", &[("half", "lower")]).unwrap();
        let tall_upper = data::state_by_property_pairs("tall_grass", &[("half", "upper")]).unwrap();
        game.set_block_and_broadcast(ow, lower, tall, None);
        game.set_block_and_broadcast(ow, upper, tall_upper, None);
        pump(&mut game, 5);
        assert_eq!(game.world.get_block(ow, 8, -60, 8), tall);
        game.set_block_and_broadcast(ow, grass_soil, 0, None);
        pump(&mut game, 5);
        assert_eq!(game.world.get_block(ow, 8, -60, 8), 0, "lower tall grass should pop");
        assert_eq!(game.world.get_block(ow, 8, -59, 8), 0, "upper tall grass should pop too");
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
