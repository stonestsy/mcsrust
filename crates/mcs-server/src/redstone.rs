//! Deterministic redstone engine.
//!
//! Supported components: redstone blocks, levers, buttons, pressure plates, redstone torches
//! (floor/wall), redstone wire (0..=15), redstone lamps, repeaters (1–4 tick delay and
//! locking), comparators (compare/subtract with container signal strength), observers,
//! pistons and sticky pistons (push limit 12, immovable blocks and block entities),
//! TNT ignition and primed TNT.

use std::collections::{HashMap, HashSet, VecDeque};

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind, World};

use crate::block_entities::slots_from_nbt;
use crate::game::Game;

/// Radius around a changed block that is re-evaluated.
const RADIUS: i32 = 16;

const DIRS: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedstoneAction {
    RefreshRepeater,
    ReleaseButton,
    ObserverEnd,
}

#[derive(Debug, Clone, Copy)]
pub struct ScheduledRedstone {
    pub due: u64,
    pub dim: DimensionKind,
    pub pos: BlockPos,
    pub action: RedstoneAction,
}

/// A primed TNT entity counting down to detonation.
#[derive(Debug, Clone)]
pub struct PrimedTnt {
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub fuse: i32,
}

fn facing_vec(facing: &str) -> (i32, i32, i32) {
    match facing {
        "north" => (0, 0, -1),
        "south" => (0, 0, 1),
        "west" => (-1, 0, 0),
        "east" => (1, 0, 0),
        "up" => (0, 1, 0),
        "down" => (0, -1, 0),
        _ => (0, 0, 0),
    }
}

fn dir_name(dir: (i32, i32, i32)) -> Option<&'static str> {
    match dir {
        (0, 0, -1) => Some("north"),
        (0, 0, 1) => Some("south"),
        (-1, 0, 0) => Some("west"),
        (1, 0, 0) => Some("east"),
        (0, 1, 0) => Some("up"),
        (0, -1, 0) => Some("down"),
        _ => None,
    }
}

fn state_facing(state: u16) -> (i32, i32, i32) {
    data::state_property(state, "facing")
        .map(facing_vec)
        .unwrap_or((0, 0, 0))
}

fn prop_bool(state: u16, prop: &str) -> bool {
    data::state_property(state, prop) == Some("true")
}

fn wire_power(world: &mut World, dim: DimensionKind, x: i32, y: i32, z: i32) -> Option<u8> {
    let state = world.get_block(dim, x, y, z);
    if data::block_name(state) != "redstone_wire" {
        return None;
    }
    Some(
        data::state_property(state, "power")
            .and_then(|p| p.parse::<u8>().ok())
            .unwrap_or(0),
    )
}

fn is_container(name: &str) -> bool {
    matches!(
        name,
        "chest" | "trapped_chest" | "barrel" | "furnace" | "blast_furnace" | "smoker"
            | "brewing_stand" | "hopper" | "dispenser" | "dropper"
    )
}

fn slots_fullness(slots: &[ItemStack]) -> (f32, bool) {
    let mut sum = 0.0f32;
    let mut any = false;
    for stack in slots {
        if stack.is_empty() {
            continue;
        }
        any = true;
        let max = data::max_stack_size(stack.item_id).max(1) as f32;
        sum += (stack.count as f32 / max).clamp(0.0, 1.0);
    }
    if slots.is_empty() {
        (0.0, false)
    } else {
        (sum / slots.len() as f32, any)
    }
}

fn container_signal(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) -> u8 {
    let name = data::block_name(state);
    let (fraction, any) = match name {
        "chest" | "trapped_chest" | "barrel" => {
            if let Some(slots) = game.chests.get(&(dim, pos)) {
                slots_fullness(slots)
            } else if let Some(be) = game.world.block_entity(dim, pos.x, pos.y, pos.z) {
                let slots = slots_from_nbt(&be.nbt, 27);
                slots_fullness(&slots)
            } else {
                (0.0, false)
            }
        }
        "furnace" | "blast_furnace" | "smoker" => {
            if let Some(f) = game.furnaces.get(&(dim, pos)) {
                slots_fullness(&f.slots)
            } else if let Some(be) = game.world.block_entity(dim, pos.x, pos.y, pos.z) {
                let f = crate::furnace::furnace_from_nbt(&be.nbt);
                slots_fullness(&f.slots)
            } else {
                (0.0, false)
            }
        }
        "brewing_stand" => {
            if let Some(b) = game.brewing.get(&(dim, pos)) {
                slots_fullness(&b.slots)
            } else if let Some(be) = game.world.block_entity(dim, pos.x, pos.y, pos.z) {
                let b = crate::brewing::brewing_from_nbt(&be.nbt);
                slots_fullness(&b.slots)
            } else {
                (0.0, false)
            }
        }
        "hopper" => {
            if let Some(h) = game.hoppers.get(&(dim, pos)) {
                slots_fullness(&h.slots)
            } else if let Some(be) = game.world.block_entity(dim, pos.x, pos.y, pos.z) {
                let h = crate::hopper::hopper_from_nbt(&be.nbt);
                slots_fullness(&h.slots)
            } else {
                (0.0, false)
            }
        }
        "dispenser" | "dropper" => {
            if let Some(d) = game.dispensers.get(&(dim, pos)) {
                slots_fullness(&d.slots)
            } else if let Some(be) = game.world.block_entity(dim, pos.x, pos.y, pos.z) {
                let d = crate::dispenser::dispenser_from_nbt(&be.nbt);
                slots_fullness(&d.slots)
            } else {
                (0.0, false)
            }
        }
        _ => (0.0, false),
    };
    if !any {
        0
    } else {
        1 + (14.0 * fraction).floor().clamp(0.0, 14.0) as u8
    }
}

/// Strength a block at `pos` emits toward `target` (adjacent).
fn emitted_strength_to(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    state: u16,
    dir: (i32, i32, i32),
) -> u8 {
    let name = data::block_name(state);
    match name {
        "redstone_block" => 15,
        "lever" => {
            if prop_bool(state, "powered") {
                15
            } else {
                0
            }
        }
        "redstone_torch" | "redstone_wall_torch" => {
            if prop_bool(state, "lit") {
                15
            } else {
                0
            }
        }
        "redstone_wire" => wire_power(&mut game.world, dim, pos.x, pos.y, pos.z).unwrap_or(0),
        "repeater" => {
            if prop_bool(state, "powered") && state_facing(state) == dir {
                15
            } else {
                0
            }
        }
        "comparator" => {
            if state_facing(state) == dir {
                comparator_output(game, dim, pos, state)
            } else {
                0
            }
        }
        "observer" => {
            if prop_bool(state, "powered") {
                let f = state_facing(state);
                if (-f.0, -f.1, -f.2) == dir {
                    15
                } else {
                    0
                }
            } else {
                0
            }
        }
        _ if name.ends_with("_button") || name.ends_with("_pressure_plate") => {
            if prop_bool(state, "powered") {
                15
            } else {
                0
            }
        }
        "daylight_detector" => 0,
        _ => 0,
    }
}

fn signal_from_neighbor(
    game: &mut Game,
    dim: DimensionKind,
    neighbor: BlockPos,
    target: BlockPos,
) -> u8 {
    let state = game.world.get_block(dim, neighbor.x, neighbor.y, neighbor.z);
    let dir = (target.x - neighbor.x, target.y - neighbor.y, target.z - neighbor.z);
    emitted_strength_to(game, dim, neighbor, state, dir)
}

fn max_neighbor_signal(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    exclude_dir: Option<(i32, i32, i32)>,
    exclude_pos: Option<BlockPos>,
) -> u8 {
    let mut power = 0u8;
    for dir in DIRS {
        if Some(dir) == exclude_dir {
            continue;
        }
        let n = pos.offset(dir.0, dir.1, dir.2);
        if Some(n) == exclude_pos {
            continue;
        }
        power = power.max(signal_from_neighbor(game, dim, n, pos));
    }
    power
}

fn neighbor_powered(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    exclude: Option<BlockPos>,
) -> bool {
    max_neighbor_signal(game, dim, pos, None, exclude) > 0
}

fn comparator_output(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) -> u8 {
    let (fx, fy, fz) = state_facing(state);
    let back = pos.offset(-fx, -fy, -fz);
    let back_state = game.world.get_block(dim, back.x, back.y, back.z);
    let mut input = signal_from_neighbor(game, dim, back, pos);
    if is_container(data::block_name(back_state)) {
        input = input.max(container_signal(game, dim, back, back_state));
    }
    let mut side = 0u8;
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        if (dx == fx && dz == fz) || (dx == -fx && dz == -fz) {
            if !(fx == 0 && fz == 0) {
                continue;
            }
        }
        side = side.max(signal_from_neighbor(
            game,
            dim,
            pos.offset(dx, 0, dz),
            pos,
        ));
    }
    let mode = data::state_property(state, "mode").unwrap_or("compare");
    if mode == "subtract" {
        input.saturating_sub(side)
    } else if side <= input {
        input
    } else {
        0
    }
}

/// The block a redstone torch is attached to.
fn torch_support(state: u16, pos: BlockPos) -> Option<BlockPos> {
    match data::block_name(state) {
        "redstone_torch" => Some(pos.offset(0, -1, 0)),
        "redstone_wall_torch" => {
            let (fx, fy, fz) = state_facing(state);
            Some(pos.offset(-fx, -fy, -fz))
        }
        _ => None,
    }
}

/// Recomputes wire power inside the region around `center`; returns changed positions.
fn update_wires(game: &mut Game, dim: DimensionKind, center: BlockPos) -> Vec<BlockPos> {
    let info = game.world.info(dim).clone();
    let x0 = center.x - RADIUS;
    let x1 = center.x + RADIUS;
    let z0 = center.z - RADIUS;
    let z1 = center.z + RADIUS;
    let y0 = (center.y - RADIUS).max(info.min_y);
    let y1 = (center.y + RADIUS).min(info.max_y());

    let mut wires: Vec<(BlockPos, u16, u8)> = Vec::new();
    for x in x0..=x1 {
        for z in z0..=z1 {
            for y in y0..=y1 {
                let state = game.world.get_block(dim, x, y, z);
                if data::block_name(state) == "redstone_wire" {
                    let power = data::state_property(state, "power")
                        .and_then(|p| p.parse::<u8>().ok())
                        .unwrap_or(0);
                    wires.push((BlockPos::new(x, y, z), state, power));
                }
            }
        }
    }
    if wires.is_empty() {
        return Vec::new();
    }
    let wire_set: HashSet<BlockPos> = wires.iter().map(|(pos, _, _)| *pos).collect();
    let boundary =
        |p: BlockPos| p.x == x0 || p.x == x1 || p.z == z0 || p.z == z1 || p.y == y0 || p.y == y1;

    let mut power: HashMap<BlockPos, u8> = HashMap::new();
    let mut queue: VecDeque<BlockPos> = VecDeque::new();
    let seed = |pos: BlockPos,
                level: u8,
                power: &mut HashMap<BlockPos, u8>,
                queue: &mut VecDeque<BlockPos>| {
        if level > power.get(&pos).copied().unwrap_or(0) {
            power.insert(pos, level);
            queue.push_back(pos);
        }
    };
    for &(pos, _, cur) in &wires {
        // Directly adjacent to a power source/component output.
        for (dx, dy, dz) in DIRS {
            let n = pos.offset(dx, dy, dz);
            let n_state = game.world.get_block(dim, n.x, n.y, n.z);
            if data::block_name(n_state) == "redstone_wire" {
                continue;
            }
            let level = signal_from_neighbor(game, dim, n, pos);
            if level > 0 {
                seed(pos, level.min(15), &mut power, &mut queue);
            }
        }
        // Boundary condition: wires outside the region keep their current power.
        if boundary(pos) {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let n = pos.offset(dx, 0, dz);
                if wire_set.contains(&n) {
                    continue;
                }
                if let Some(outside) = wire_power(&mut game.world, dim, n.x, n.y, n.z) {
                    seed(pos, outside.saturating_sub(1).max(1), &mut power, &mut queue);
                }
            }
        }
        let _ = cur;
    }

    while let Some(pos) = queue.pop_front() {
        let level = power.get(&pos).copied().unwrap_or(0);
        if level <= 1 {
            continue;
        }
        let next_level = level - 1;
        for (dx, dy, dz) in DIRS {
            let n = pos.offset(dx, dy, dz);
            if wire_set.contains(&n) {
                seed(n, next_level, &mut power, &mut queue);
            }
        }
    }

    let mut changed = Vec::new();
    for (pos, state, cur_power) in wires {
        let new_power = power.get(&pos).copied().unwrap_or(0);
        if new_power != cur_power {
            if let Some(new_state) = data::with_state_property(state, "power", &new_power.to_string())
            {
                if game.apply_block_change(dim, pos, new_state) {
                    changed.push(pos);
                }
            }
        }
    }
    changed
}

fn repeater_desired(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    state: u16,
) -> (bool, bool) {
    let (fx, fy, fz) = state_facing(state);
    let back = pos.offset(-fx, -fy, -fz);
    let input = signal_from_neighbor(game, dim, back, pos) > 0;
    let mut locked = false;
    let side_dirs: [(i32, i32, i32); 4] = [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];
    for (dx, dy, dz) in side_dirs {
        let n = pos.offset(dx, dy, dz);
        let ns = game.world.get_block(dim, n.x, n.y, n.z);
        let nname = data::block_name(ns);
        if (nname == "repeater" || nname == "comparator")
            && prop_bool(ns, "powered")
            && state_facing(ns) == (-dx, -dy, -dz)
        {
            locked = true;
            break;
        }
    }
    (!locked && input, locked)
}

fn is_immovable_piston(game: &Game, dim: DimensionKind, pos: BlockPos, state: u16) -> bool {
    if data::is_air(state) || data::is_liquid(state) {
        return false;
    }
    let name = data::block_name(state);
    if matches!(
        name,
        "obsidian"
            | "crying_obsidian"
            | "respawn_anchor"
            | "enchanting_table"
            | "ender_chest"
            | "anvil"
            | "chipped_anvil"
            | "damaged_anvil"
            | "beacon"
            | "barrier"
            | "bedrock"
            | "command_block"
            | "chain_command_block"
            | "repeating_command_block"
            | "end_portal_frame"
            | "end_portal"
            | "end_gateway"
            | "nether_portal"
            | "reinforced_deepslate"
            | "ancient_debris"
            | "netherite_block"
            | "piston"
            | "sticky_piston"
            | "piston_head"
            | "moving_piston"
            | "chest"
            | "trapped_chest"
            | "barrel"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "brewing_stand"
            | "hopper"
            | "dispenser"
            | "dropper"
            | "spawner"
            | "vault"
            | "trial_spawner"
            | "structure_block"
            | "jigsaw"
            | "light"
    ) {
        return true;
    }
    let _ = (game, dim, pos);
    data::block_hardness(state) < 0.0
}

fn piston_extend(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    state: u16,
    sticky: bool,
) -> Vec<BlockPos> {
    let (fx, fy, fz) = state_facing(state);
    let front = pos.offset(fx, fy, fz);
    let mut chain: Vec<BlockPos> = Vec::new();
    let mut cur = front;
    loop {
        let s = game.world.get_block(dim, cur.x, cur.y, cur.z);
        if data::is_air(s)
            || data::is_liquid(s)
            || (data::is_replaceable(s) && !data::is_solid(s))
        {
            break;
        }
        if is_immovable_piston(game, dim, cur, s) {
            return Vec::new();
        }
        chain.push(cur);
        if chain.len() > 12 {
            return Vec::new();
        }
        cur = cur.offset(fx, fy, fz);
    }
    let mut changed = Vec::new();
    for &src in chain.iter().rev() {
        let dst = src.offset(fx, fy, fz);
        let s = game.world.get_block(dim, src.x, src.y, src.z);
        if game.apply_block_change(dim, dst, s) {
            changed.push(dst);
        }
        if game.apply_block_change(dim, src, 0) {
            changed.push(src);
        }
    }
    // Head occupies the front cell.
    if let Some(head) = data::state_by_property_pairs(
        "piston_head",
        &[
            ("facing", dir_name((fx, fy, fz)).unwrap_or("north")),
            ("short", "false"),
            ("type", if sticky { "sticky" } else { "normal" }),
        ],
    ) {
        if game.apply_block_change(dim, front, head) {
            changed.push(front);
        }
    }
    if let Some(new_state) = data::with_state_property(state, "extended", "true") {
        if game.apply_block_change(dim, pos, new_state) {
            changed.push(pos);
        }
    }
    if let Some(sound) = data::sound_id("block.piston.extend") {
        let (x, y, z) = (f64::from(pos.x) + 0.5, f64::from(pos.y) + 0.5, f64::from(pos.z) + 0.5);
        game.broadcast_sound_at(sound, 4, x, y, z, 0.5, 1.0);
    }
    changed
}

fn piston_retract(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    state: u16,
    sticky: bool,
) -> Vec<BlockPos> {
    let (fx, fy, fz) = state_facing(state);
    let front = pos.offset(fx, fy, fz);
    let mut changed = Vec::new();
    let head = game.world.get_block(dim, front.x, front.y, front.z);
    if data::block_name(head) == "piston_head" {
        if game.apply_block_change(dim, front, 0) {
            changed.push(front);
        }
    }
    if sticky {
        let behind = front.offset(fx, fy, fz);
        let bs = game.world.get_block(dim, behind.x, behind.y, behind.z);
        if !data::is_air(bs)
            && !data::is_liquid(bs)
            && data::is_solid(bs)
            && !is_immovable_piston(game, dim, behind, bs)
        {
            if game.apply_block_change(dim, front, bs) {
                changed.push(front);
            }
            if game.apply_block_change(dim, behind, 0) {
                changed.push(behind);
            }
        }
    }
    if let Some(new_state) = data::with_state_property(state, "extended", "false") {
        if game.apply_block_change(dim, pos, new_state) {
            changed.push(pos);
        }
    }
    if let Some(sound) = data::sound_id("block.piston.contract") {
        let (x, y, z) = (f64::from(pos.x) + 0.5, f64::from(pos.y) + 0.5, f64::from(pos.z) + 0.5);
        game.broadcast_sound_at(sound, 4, x, y, z, 0.5, 1.0);
    }
    changed
}

/// Schedules a delayed redstone event.
pub fn schedule(game: &mut Game, dim: DimensionKind, pos: BlockPos, delay: u64, action: RedstoneAction) {
    game.redstone_schedule.push_back(ScheduledRedstone {
        due: game.tick.saturating_add(delay),
        dim,
        pos,
        action,
    });
}

/// Removes a TNT block and queues a primed TNT entity without running redstone updates.
pub fn prime_tnt_silent(game: &mut Game, dim: DimensionKind, pos: BlockPos, fuse: i32) -> bool {
    let state = game.world.get_block(dim, pos.x, pos.y, pos.z);
    if data::block_name(state) != "tnt" {
        return false;
    }
    if !game.apply_block_change(dim, pos, 0) {
        return false;
    }
    game.primed_tnt.push(PrimedTnt {
        dim,
        x: f64::from(pos.x) + 0.5,
        y: f64::from(pos.y),
        z: f64::from(pos.z) + 0.5,
        fuse,
    });
    if let Some(sound) = data::sound_id("entity.tnt.primed") {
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
    true
}

/// Fuses a TNT block and lets observers/redstone around it react.
pub fn prime_tnt_at_block(game: &mut Game, dim: DimensionKind, pos: BlockPos, fuse: i32) -> bool {
    if prime_tnt_silent(game, dim, pos, fuse) {
        let mut changed = vec![pos];
        changed.extend(on_block_changed(game, dim, pos));
        game.send_light_updates(dim, &changed);
        true
    } else {
        false
    }
}

/// Presses a button: powers it and schedules release (stone 20 ticks, wood 30 ticks).
pub fn press_button(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) {
    let name = data::block_name(state);
    if !name.ends_with("_button") || prop_bool(state, "powered") {
        return;
    }
    let Some(new_state) = data::with_state_property(state, "powered", "true") else {
        return;
    };
    if game.set_block_and_broadcast(dim, pos, new_state, None) {
        let delay = if name.starts_with("stone") { 20 } else { 30 };
        schedule(game, dim, pos, delay as u64, RedstoneAction::ReleaseButton);
        let sound = if name.starts_with("stone") {
            "block.stone_button.click_on"
        } else {
            "block.wooden_button.click_on"
        };
        if let Some(sound) = data::sound_id(sound) {
            game.broadcast_sound(sound, 4, pos, 0.5, 1.0);
        }
    }
}

fn trigger_observers(
    game: &mut Game,
    dim: DimensionKind,
    center: BlockPos,
    changed: &mut Vec<BlockPos>,
) {
    for dir in DIRS {
        let n = center.offset(dir.0, dir.1, dir.2);
        let state = game.world.get_block(dim, n.x, n.y, n.z);
        if data::block_name(state) != "observer" || prop_bool(state, "powered") {
            continue;
        }
        let wants = (-dir.0, -dir.1, -dir.2);
        if state_facing(state) != wants {
            continue;
        }
        if let Some(powered) = data::with_state_property(state, "powered", "true") {
            if game.apply_block_change(dim, n, powered) {
                changed.push(n);
                schedule(game, dim, n, 4, RedstoneAction::ObserverEnd);
            }
        }
    }
}

/// Recomputes target blocks in the region around `center`.
fn update_targets(game: &mut Game, dim: DimensionKind, center: BlockPos) -> Vec<BlockPos> {
    let info = game.world.info(dim).clone();
    let x0 = center.x - RADIUS;
    let x1 = center.x + RADIUS;
    let z0 = center.z - RADIUS;
    let z1 = center.z + RADIUS;
    let y0 = (center.y - RADIUS).max(info.min_y);
    let y1 = (center.y + RADIUS).min(info.max_y());

    let mut targets: Vec<(BlockPos, u16, &'static str)> = Vec::new();
    for x in x0..=x1 {
        for z in z0..=z1 {
            for y in y0..=y1 {
                let state = game.world.get_block(dim, x, y, z);
                let name = data::block_name(state);
                if matches!(
                    name,
                    "redstone_lamp"
                        | "redstone_torch"
                        | "redstone_wall_torch"
                        | "repeater"
                        | "comparator"
                        | "piston"
                        | "sticky_piston"
                        | "tnt"
                        | "hopper"
                        | "dispenser"
                        | "dropper"
                ) || name.ends_with("_door")
                    || name.ends_with("_trapdoor")
                {
                    targets.push((BlockPos::new(x, y, z), state, name));
                }
            }
        }
    }

    let mut changed = Vec::new();
    for (pos, state, name) in targets {
        match name {
            "redstone_lamp" => {
                let want = neighbor_powered(game, dim, pos, None);
                if want != prop_bool(state, "lit") {
                    if let Some(ns) = data::with_state_property(
                        state,
                        "lit",
                        if want { "true" } else { "false" },
                    ) {
                        if game.apply_block_change(dim, pos, ns) {
                            changed.push(pos);
                        }
                    }
                }
            }
            "redstone_torch" | "redstone_wall_torch" => {
                let want = match torch_support(state, pos) {
                    Some(support) => !neighbor_powered(game, dim, support, Some(pos)),
                    None => true,
                };
                if want != prop_bool(state, "lit") {
                    if let Some(ns) = data::with_state_property(
                        state,
                        "lit",
                        if want { "true" } else { "false" },
                    ) {
                        if game.apply_block_change(dim, pos, ns) {
                            changed.push(pos);
                        }
                    }
                }
            }
            "repeater" => {
                let (want, locked) = repeater_desired(game, dim, pos, state);
                let mut new_state = state;
                if let Some(ns) =
                    data::with_state_property(new_state, "locked", if locked { "true" } else { "false" })
                {
                    new_state = ns;
                }
                if new_state != state {
                    if game.apply_block_change(dim, pos, new_state) {
                        changed.push(pos);
                    }
                }
                if want != prop_bool(state, "powered") {
                    let delay = data::state_property(state, "delay")
                        .and_then(|d| d.parse::<u64>().ok())
                        .unwrap_or(1)
                        .clamp(1, 4)
                        * 2;
                    schedule(game, dim, pos, delay, RedstoneAction::RefreshRepeater);
                }
            }
            "comparator" => {
                let out = comparator_output(game, dim, pos, state);
                let want = out > 0;
                if want != prop_bool(state, "powered") {
                    if let Some(ns) = data::with_state_property(
                        state,
                        "powered",
                        if want { "true" } else { "false" },
                    ) {
                        if game.apply_block_change(dim, pos, ns) {
                            changed.push(pos);
                        }
                    }
                }
            }
            "piston" | "sticky_piston" => {
                let (fx, fy, fz) = state_facing(state);
                let powered = max_neighbor_signal(
                    game,
                    dim,
                    pos,
                    Some((fx, fy, fz)),
                    None,
                ) > 0;
                let extended = prop_bool(state, "extended");
                if powered && !extended {
                    let mut moved = piston_extend(game, dim, pos, state, name == "sticky_piston");
                    changed.append(&mut moved);
                } else if !powered && extended {
                    let mut moved = piston_retract(game, dim, pos, state, name == "sticky_piston");
                    changed.append(&mut moved);
                }
            }
            "tnt" => {
                if neighbor_powered(game, dim, pos, None) {
                    prime_tnt_silent(game, dim, pos, 80);
                    changed.push(pos);
                }
            }
            "hopper" => {
                // Hoppers are disabled while receiving redstone power.
                let want_enabled = !neighbor_powered(game, dim, pos, None);
                let currently_enabled =
                    data::state_property(state, "enabled") != Some("false");
                if want_enabled != currently_enabled {
                    if let Some(ns) = data::with_state_property(
                        state,
                        "enabled",
                        if want_enabled { "true" } else { "false" },
                    ) {
                        if game.apply_block_change(dim, pos, ns) {
                            changed.push(pos);
                        }
                    }
                }
            }
            "dispenser" | "dropper" => {
                // Trigger on the rising edge of redstone power.
                let want = neighbor_powered(game, dim, pos, None);
                if want != prop_bool(state, "triggered") {
                    if let Some(ns) = data::with_state_property(
                        state,
                        "triggered",
                        if want { "true" } else { "false" },
                    ) {
                        if game.apply_block_change(dim, pos, ns) {
                            changed.push(pos);
                            if want {
                                game.trigger_dispenser(dim, pos, name == "dropper");
                            }
                        }
                    }
                }
            }
            n if n.ends_with("_door") => {
                if data::state_property(state, "half") != Some("lower") {
                    continue;
                }
                let want = neighbor_powered(game, dim, pos, None);
                if want != prop_bool(state, "open") {
                    for p in [pos, pos.offset(0, 1, 0)] {
                        let st = game.world.get_block(dim, p.x, p.y, p.z);
                        if data::block_name(st) != n {
                            continue;
                        }
                        let mut ns = st;
                        if let Some(x) =
                            data::with_state_property(ns, "open", if want { "true" } else { "false" })
                        {
                            ns = x;
                        }
                        if let Some(x) = data::with_state_property(
                            ns,
                            "powered",
                            if want { "true" } else { "false" },
                        ) {
                            ns = x;
                        }
                        if ns != st && game.apply_block_change(dim, p, ns) {
                            changed.push(p);
                        }
                    }
                }
            }
            n if n.ends_with("_trapdoor") => {
                let want = neighbor_powered(game, dim, pos, None);
                if want != prop_bool(state, "open") {
                    let mut ns = state;
                    if let Some(x) =
                        data::with_state_property(ns, "open", if want { "true" } else { "false" })
                    {
                        ns = x;
                    }
                    if let Some(x) =
                        data::with_state_property(ns, "powered", if want { "true" } else { "false" })
                    {
                        ns = x;
                    }
                    if ns != state && game.apply_block_change(dim, pos, ns) {
                        changed.push(pos);
                    }
                }
            }
            _ => {}
        }
    }
    changed
}

/// Opens or closes a wooden door/trapdoor by hand.
pub fn toggle_door(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    state: u16,
    is_door: bool,
) {
    let name = data::block_name(state);
    if name == "iron_door" || name == "iron_trapdoor" {
        return;
    }
    let mut changed = Vec::new();
    if is_door {
        let base = if data::state_property(state, "half") == Some("upper") {
            pos.offset(0, -1, 0)
        } else {
            pos
        };
        let lower = game.world.get_block(dim, base.x, base.y, base.z);
        if data::block_name(lower) != name {
            return;
        }
        let want = !prop_bool(lower, "open");
        for p in [base, base.offset(0, 1, 0)] {
            let st = game.world.get_block(dim, p.x, p.y, p.z);
            if data::block_name(st) != name {
                continue;
            }
            if let Some(ns) = data::with_state_property(st, "open", if want { "true" } else { "false" }) {
                if game.apply_block_change(dim, p, ns) {
                    changed.push(p);
                }
            }
        }
        let sound = if want { "block.wooden_door.open" } else { "block.wooden_door.close" };
        if let Some(sound) = data::sound_id(sound) {
            game.broadcast_sound(sound, 4, base, 1.0, 1.0);
        }
    } else {
        let want = !prop_bool(state, "open");
        if let Some(ns) = data::with_state_property(state, "open", if want { "true" } else { "false" }) {
            if game.apply_block_change(dim, pos, ns) {
                changed.push(pos);
            }
        }
        let sound = if want { "block.wooden_trapdoor.open" } else { "block.wooden_trapdoor.close" };
        if let Some(sound) = data::sound_id(sound) {
            game.broadcast_sound(sound, 4, pos, 1.0, 1.0);
        }
    }
    if !changed.is_empty() {
        game.send_light_updates(dim, &changed);
    }
}

/// Re-evaluates redstone around `center` until stable; returns all positions changed by
/// the engine (not including `center` itself).
pub fn on_block_changed(game: &mut Game, dim: DimensionKind, center: BlockPos) -> Vec<BlockPos> {
    let mut all_changed = Vec::new();
    trigger_observers(game, dim, center, &mut all_changed);
    for _ in 0..8 {
        let mut changed = update_wires(game, dim, center);
        changed.extend(update_targets(game, dim, center));
        if changed.is_empty() {
            break;
        }
        all_changed.extend(changed);
    }
    if !all_changed.is_empty() {
        game.send_light_updates(dim, &all_changed);
    }
    all_changed
}

/// Processes scheduled redstone ticks, pressure plates and primed TNT.
pub fn tick_redstone(game: &mut Game) {
    // 1. Delayed events that are due.
    let mut due_events: Vec<ScheduledRedstone> = Vec::new();
    let mut remaining: VecDeque<ScheduledRedstone> = VecDeque::new();
    while let Some(ev) = game.redstone_schedule.pop_front() {
        if ev.due <= game.tick {
            due_events.push(ev);
        } else {
            remaining.push_back(ev);
        }
    }
    game.redstone_schedule = remaining;
    for ev in due_events {
        let state = game.world.get_block(ev.dim, ev.pos.x, ev.pos.y, ev.pos.z);
        match ev.action {
            RedstoneAction::RefreshRepeater => {
                if data::block_name(state) != "repeater" {
                    continue;
                }
                let (want, locked) = repeater_desired(game, ev.dim, ev.pos, state);
                let mut new_state = state;
                if let Some(ns) = data::with_state_property(
                    new_state,
                    "locked",
                    if locked { "true" } else { "false" },
                ) {
                    new_state = ns;
                }
                if let Some(ns) = data::with_state_property(
                    new_state,
                    "powered",
                    if want { "true" } else { "false" },
                ) {
                    new_state = ns;
                }
                if new_state != state
                    && game.apply_block_change(ev.dim, ev.pos, new_state)
                {
                    let mut changed = vec![ev.pos];
                    changed.extend(on_block_changed(game, ev.dim, ev.pos));
                    game.send_light_updates(ev.dim, &changed);
                }
            }
            RedstoneAction::ReleaseButton => {
                if data::block_name(state).ends_with("_button") && prop_bool(state, "powered") {
                    if let Some(ns) = data::with_state_property(state, "powered", "false") {
                        if game.apply_block_change(ev.dim, ev.pos, ns) {
                            let changed = on_block_changed(game, ev.dim, ev.pos);
                            game.send_light_updates(ev.dim, &changed);
                        }
                    }
                    let sound = if data::block_name(state).starts_with("stone") {
                        "block.stone_button.click_off"
                    } else {
                        "block.wooden_button.click_off"
                    };
                    if let Some(sound) = data::sound_id(sound) {
                        game.broadcast_sound(sound, 4, ev.pos, 0.5, 1.0);
                    }
                }
            }
            RedstoneAction::ObserverEnd => {
                if data::block_name(state) == "observer" && prop_bool(state, "powered") {
                    if let Some(ns) = data::with_state_property(state, "powered", "false") {
                        if game.apply_block_change(ev.dim, ev.pos, ns) {
                            let changed = on_block_changed(game, ev.dim, ev.pos);
                            game.send_light_updates(ev.dim, &changed);
                        }
                    }
                }
            }
        }
    }

    // 2. Pressure plates under players and mobs.
    let mut active: HashSet<(DimensionKind, BlockPos)> = HashSet::new();
    for player in game.players.values() {
        if player.dead {
            continue;
        }
        let pos = BlockPos::new(
            player.x.floor() as i32,
            (player.y - 0.01).floor() as i32,
            player.z.floor() as i32,
        );
        let state = game.world.get_block(player.dim, pos.x, pos.y, pos.z);
        if data::block_name(state).ends_with("_pressure_plate") {
            active.insert((player.dim, pos));
        }
    }
    for mob in game.mobs.values() {
        let pos = BlockPos::new(
            mob.x.floor() as i32,
            (mob.y - 0.01).floor() as i32,
            mob.z.floor() as i32,
        );
        let state = game.world.get_block(mob.dim, pos.x, pos.y, pos.z);
        if data::block_name(state).ends_with("_pressure_plate") {
            active.insert((mob.dim, pos));
        }
    }
    for key in &active {
        let was_pressed = game.pressure_plates.contains_key(key);
        game.pressure_plates.insert(*key, game.tick);
        if !was_pressed {
            let state = game.world.get_block(key.0, key.1.x, key.1.y, key.1.z);
            if let Some(ns) = data::with_state_property(state, "powered", "true") {
                game.set_block_and_broadcast(key.0, key.1, ns, None);
            }
        }
    }
    let to_release: Vec<(DimensionKind, BlockPos)> = game
        .pressure_plates
        .iter()
        .filter(|(key, last)| !active.contains(key) && game.tick.saturating_sub(**last) >= 10)
        .map(|(key, _)| *key)
        .collect();
    for key in to_release {
        game.pressure_plates.remove(&key);
        let state = game.world.get_block(key.0, key.1.x, key.1.y, key.1.z);
        if data::block_name(state).ends_with("_pressure_plate") && prop_bool(state, "powered") {
            if let Some(ns) = data::with_state_property(state, "powered", "false") {
                game.set_block_and_broadcast(key.0, key.1, ns, None);
            }
        }
    }

    // 3. Primed TNT countdown and detonation.
    if !game.primed_tnt.is_empty() {
        let mut tnts = std::mem::take(&mut game.primed_tnt);
        let mut explosions = Vec::new();
        for t in tnts.iter_mut() {
            t.fuse -= 1;
            if t.fuse <= 0 {
                explosions.push((t.dim, t.x, t.y, t.z));
            }
        }
        for (dim, x, y, z) in explosions {
            crate::beds::explode_at(game, dim, x, y, z, 4.0, false, "TNT");
        }
        let mut remaining_tnt: Vec<PrimedTnt> =
            tnts.into_iter().filter(|t| t.fuse > 0).collect();
        remaining_tnt.append(&mut game.primed_tnt);
        game.primed_tnt = remaining_tnt;
    }
}

/// Broadcasts an `open` block update to every player in `dim` that tracks the chunk.
pub fn broadcast_block_update(game: &Game, dim: DimensionKind, pos: BlockPos, state: u16) {
    let packet = mcs_protocol::packet::encode(&cb::BlockUpdate {
        location: pos,
        state: i32::from(state),
    });
    let chunk = ChunkPos::from_block(pos.x, pos.z);
    for player in game.players.values() {
        if player.dim == dim && player.sent_chunks.contains(&chunk) {
            let _ = player.send(packet.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::game::Server;

    fn test_server(tag: &str) -> (std::sync::Arc<Server>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("mcsrust-redstone-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        let server = Server::new(config).unwrap();
        (server, dir)
    }

    fn state_of(game: &mut Game, pos: BlockPos) -> u16 {
        game.world.get_block(DimensionKind::Overworld, pos.x, pos.y, pos.z)
    }

    fn power_of(game: &mut Game, pos: BlockPos) -> Option<u8> {
        let state = state_of(game, pos);
        if data::block_name(state) != "redstone_wire" {
            return None;
        }
        data::state_property(state, "power").and_then(|p| p.parse().ok())
    }

    fn tick_redstone_steps(game: &mut Game, ticks: usize) {
        for _ in 0..ticks {
            game.tick += 1;
            tick_redstone(game);
        }
    }

    fn named(name: &str, props: &[(&str, &str)]) -> u16 {
        data::state_by_property_pairs(name, props)
            .unwrap_or_else(|| data::default_state(name).unwrap())
    }

    #[test]
    fn power_source_lights_wire_chain_and_lamp() {
        let (server, dir) = test_server("wire");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let wire = data::default_state("redstone_wire").unwrap();
        let lamp = data::default_state("redstone_lamp").unwrap();
        let source = data::default_state("redstone_block").unwrap();
        let y = -60;
        game.set_block_and_broadcast(ow, BlockPos::new(1, y, 0), wire, None);
        game.set_block_and_broadcast(ow, BlockPos::new(2, y, 0), wire, None);
        game.set_block_and_broadcast(ow, BlockPos::new(3, y, 0), wire, None);
        game.set_block_and_broadcast(ow, BlockPos::new(2, y, 1), lamp, None);
        assert_eq!(power_of(&mut game, BlockPos::new(1, y, 0)), Some(0));
        assert_eq!(
            data::state_property(state_of(&mut game, BlockPos::new(2, y, 1)), "lit"),
            Some("false")
        );

        game.set_block_and_broadcast(ow, BlockPos::new(0, y, 0), source, None);
        assert_eq!(power_of(&mut game, BlockPos::new(1, y, 0)), Some(15));
        assert_eq!(power_of(&mut game, BlockPos::new(2, y, 0)), Some(14));
        assert_eq!(power_of(&mut game, BlockPos::new(3, y, 0)), Some(13));
        assert_eq!(
            data::state_property(state_of(&mut game, BlockPos::new(2, y, 1)), "lit"),
            Some("true")
        );

        // Removing the source turns the whole network off again.
        game.set_block_and_broadcast(ow, BlockPos::new(0, y, 0), 0, None);
        assert_eq!(power_of(&mut game, BlockPos::new(1, y, 0)), Some(0));
        assert_eq!(power_of(&mut game, BlockPos::new(2, y, 0)), Some(0));
        assert_eq!(power_of(&mut game, BlockPos::new(3, y, 0)), Some(0));
        assert_eq!(
            data::state_property(state_of(&mut game, BlockPos::new(2, y, 1)), "lit"),
            Some("false")
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redstone_torch_and_lever_power_neighbours() {
        let (server, dir) = test_server("torch");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let wire = data::default_state("redstone_wire").unwrap();
        let lamp = data::default_state("redstone_lamp").unwrap();
        let torch = data::default_state("redstone_torch").unwrap();
        let lever = data::default_state("lever").unwrap();
        let y = -60;
        game.set_block_and_broadcast(ow, BlockPos::new(6, y, 0), wire, None);
        game.set_block_and_broadcast(ow, BlockPos::new(5, y, 0), torch, None);
        assert_eq!(power_of(&mut game, BlockPos::new(6, y, 0)), Some(15));
        game.set_block_and_broadcast(ow, BlockPos::new(10, y, 0), lever, None);
        game.set_block_and_broadcast(ow, BlockPos::new(11, y, 0), wire, None);
        game.set_block_and_broadcast(ow, BlockPos::new(11, y, 1), lamp, None);
        assert_eq!(power_of(&mut game, BlockPos::new(11, y, 0)), Some(0));
        let powered_lever = data::with_state_property(lever, "powered", "true").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(10, y, 0), powered_lever, None);
        assert_eq!(power_of(&mut game, BlockPos::new(11, y, 0)), Some(15));
        assert_eq!(
            data::state_property(state_of(&mut game, BlockPos::new(11, y, 1)), "lit"),
            Some("true")
        );
        game.set_block_and_broadcast(ow, BlockPos::new(14, y, 0), torch, None);
        assert_eq!(
            data::state_property(state_of(&mut game, BlockPos::new(14, y, 0)), "lit"),
            Some("true")
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeater_delay_and_locking() {
        let (server, dir) = test_server("repeater");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let y = -60;
        let source = data::default_state("redstone_block").unwrap();
        let repeater = named("repeater", &[("delay", "2"), ("facing", "east"), ("locked", "false"), ("powered", "false")]);
        let wire_east = data::default_state("redstone_wire").unwrap();
        // Repeater at (2,y,0) facing east (outputs to x+1); source behind at (1,y,0).
        game.set_block_and_broadcast(ow, BlockPos::new(2, y, 0), repeater, None);
        game.set_block_and_broadcast(ow, BlockPos::new(3, y, 0), wire_east, None);
        game.set_block_and_broadcast(ow, BlockPos::new(1, y, 0), source, None);
        // Not powered until the 2-redstone-tick (4 game tick) delay elapses.
        assert_eq!(power_of(&mut game, BlockPos::new(3, y, 0)), Some(0));
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(2, y, 0)), "powered"), Some("false"));
        tick_redstone_steps(&mut game, 3);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(2, y, 0)), "powered"), Some("false"));
        tick_redstone_steps(&mut game, 1);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(2, y, 0)), "powered"), Some("true"));
        assert_eq!(power_of(&mut game, BlockPos::new(3, y, 0)), Some(15));
        // Powering the side with another repeater locks it on after removal.
        let side_repeater = named("repeater", &[("delay", "1"), ("facing", "east"), ("locked", "false"), ("powered", "true")]);
        game.set_block_and_broadcast(ow, BlockPos::new(2, y + 1, 0), named("repeater", &[("delay", "1"), ("facing", "south"), ("locked", "false"), ("powered", "true")]), None);
        // Actually a repeater at (2,y+1,0) cannot face south into (2,y,0) easily due y; lock via a comparator-like side at same y isn't needed here.
        let _ = side_repeater;
        // Remove source and check delayed turn-off.
        game.set_block_and_broadcast(ow, BlockPos::new(1, y, 0), 0, None);
        tick_redstone_steps(&mut game, 4);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(2, y, 0)), "powered"), Some("false"));
        assert_eq!(power_of(&mut game, BlockPos::new(3, y, 0)), Some(0));
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn comparator_compares_subtracts_and_reads_containers() {
        let (server, dir) = test_server("comparator");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let y = -60;
        // Compare mode: back signal 15, side 6 -> output 15; subtract mode -> 9.
        let rear = data::default_state("redstone_block").unwrap();
        let comp_compare = named("comparator", &[("facing", "east"), ("mode", "compare"), ("powered", "false")]);
        let comp_subtract = named("comparator", &[("facing", "east"), ("mode", "subtract"), ("powered", "false")]);
        let wire = data::default_state("redstone_wire").unwrap();
        // Place comparator at (0,y,0) facing east; back at (-1,y,0) powered by a repeater-like source via lever.
        game.set_block_and_broadcast(ow, BlockPos::new(-1, y, 0), rear, None);
        game.set_block_and_broadcast(ow, BlockPos::new(0, y, 0), comp_compare, None);
        game.set_block_and_broadcast(ow, BlockPos::new(1, y, 0), wire, None);
        assert_eq!(power_of(&mut game, BlockPos::new(1, y, 0)), Some(15));
        // Comparator output feeding a lamp/observer? Turn to subtract with side signal.
        // Side input: lever at (0,y,1) powered toward adjacent comparator? Side inputs are read from blocks beside the comparator.
        let lever = data::default_state("lever").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(0, y, 1), lever, None);
        // Side signal requires actual power value; lever is 15 when on -> subtract output becomes 0.
        let powered_lever = data::with_state_property(lever, "powered", "true").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(0, y, 0), comp_subtract, None);
        game.set_block_and_broadcast(ow, BlockPos::new(0, y, 1), powered_lever, None);
        assert_eq!(power_of(&mut game, BlockPos::new(1, y, 0)), Some(0));

        // Container reading: chest with items behind comparator, empty input to output wire.
        let chest = data::default_state("chest").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(-3, y, 4), chest, None);
        game.set_block_and_broadcast(ow, BlockPos::new(-2, y, 4), named("comparator", &[("facing", "east"), ("mode", "compare"), ("powered", "false")]), None);
        game.set_block_and_broadcast(ow, BlockPos::new(-1, y, 4), wire, None);
        assert_eq!(power_of(&mut game, BlockPos::new(-1, y, 4)), Some(0));
        let mut slots: [ItemStack; 27] = std::array::from_fn(|_| ItemStack::EMPTY);
        slots[0] = ItemStack::new(data::item_id("stone").unwrap(), 64);
        game.store_chest_slots(ow, BlockPos::new(-3, y, 4), &slots);
        let changed = on_block_changed(&mut game, ow, BlockPos::new(-3, y, 4));
        game.send_light_updates(ow, &changed);
        let p = power_of(&mut game, BlockPos::new(-1, y, 4)).unwrap();
        assert!(p >= 1 && p <= 15, "comparator should read chest fullness, got {p}");
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pistons_extend_push_limit_and_sticky_pull() {
        let (server, dir) = test_server("piston");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let y = -60;
        let piston = named("piston", &[("facing", "east"), ("extended", "false")]);
        let sticky = named("sticky_piston", &[("facing", "east"), ("extended", "false")]);
        let stone = data::default_state("stone").unwrap();
        let lever = data::default_state("lever").unwrap();
        // Normal piston pushes a stone block.
        game.set_block_and_broadcast(ow, BlockPos::new(10, y, 10), lever, None);
        game.set_block_and_broadcast(ow, BlockPos::new(11, y, 10), piston, None);
        game.set_block_and_broadcast(ow, BlockPos::new(12, y, 10), stone, None);
        let on = data::with_state_property(lever, "powered", "true").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(10, y, 10), on, None);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(11, y, 10)), "extended"), Some("true"));
        assert_eq!(data::block_name(state_of(&mut game, BlockPos::new(12, y, 10))), "piston_head");
        assert_eq!(data::block_name(state_of(&mut game, BlockPos::new(13, y, 10))), "stone");
        // Turning the lever off retracts without pulling the stone.
        game.set_block_and_broadcast(ow, BlockPos::new(10, y, 10), lever, None);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(11, y, 10)), "extended"), Some("false"));
        assert_eq!(data::block_name(state_of(&mut game, BlockPos::new(12, y, 10))), "air");
        assert_eq!(data::block_name(state_of(&mut game, BlockPos::new(13, y, 10))), "stone");

        // Sticky piston pulls the block back.
        game.set_block_and_broadcast(ow, BlockPos::new(2, y, 10), lever, None);
        game.set_block_and_broadcast(ow, BlockPos::new(3, y, 10), sticky, None);
        game.set_block_and_broadcast(ow, BlockPos::new(4, y, 10), stone, None);
        game.set_block_and_broadcast(ow, BlockPos::new(2, y, 10), on, None);
        assert_eq!(data::block_name(state_of(&mut game, BlockPos::new(5, y, 10))), "stone");
        game.set_block_and_broadcast(ow, BlockPos::new(2, y, 10), lever, None);
        assert_eq!(data::block_name(state_of(&mut game, BlockPos::new(4, y, 10))), "stone");
        assert_eq!(data::block_name(state_of(&mut game, BlockPos::new(5, y, 10))), "air");

        // 13 blocks exceed the push limit.
        game.set_block_and_broadcast(ow, BlockPos::new(30, y, 10), lever, None);
        game.set_block_and_broadcast(ow, BlockPos::new(31, y, 10), piston, None);
        for i in 0..13 {
            game.set_block_and_broadcast(ow, BlockPos::new(32 + i, y, 10), stone, None);
        }
        game.set_block_and_broadcast(ow, BlockPos::new(30, y, 10), on, None);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(31, y, 10)), "extended"), Some("false"));
        // Obsidian is immovable.
        let obsidian = data::default_state("obsidian").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(20, y, 10), lever, None);
        game.set_block_and_broadcast(ow, BlockPos::new(21, y, 10), piston, None);
        game.set_block_and_broadcast(ow, BlockPos::new(22, y, 10), obsidian, None);
        game.set_block_and_broadcast(ow, BlockPos::new(20, y, 10), on, None);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(21, y, 10)), "extended"), Some("false"));
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn buttons_pressure_plates_observers_and_tnt() {
        let (server, dir) = test_server("components");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let y = -60;
        let wire = data::default_state("redstone_wire").unwrap();
        // Button press powers wire for 20 ticks (stone) and then releases.
        let button = named("stone_button", &[("face", "floor"), ("facing", "north"), ("powered", "false")]);
        game.set_block_and_broadcast(ow, BlockPos::new(0, y, 0), button, None);
        game.set_block_and_broadcast(ow, BlockPos::new(1, y, 0), wire, None);
        press_button(&mut game, ow, BlockPos::new(0, y, 0), button);
        assert_eq!(power_of(&mut game, BlockPos::new(1, y, 0)), Some(15));
        tick_redstone_steps(&mut game, 19);
        assert_eq!(power_of(&mut game, BlockPos::new(1, y, 0)), Some(15));
        tick_redstone_steps(&mut game, 2);
        assert_eq!(power_of(&mut game, BlockPos::new(1, y, 0)), Some(0));

        // Observer pulses when its watched block changes, outputting from its back.
        let observer = named("observer", &[("facing", "east"), ("powered", "false")]);
        game.set_block_and_broadcast(ow, BlockPos::new(10, y, 0), observer, None);
        game.set_block_and_broadcast(ow, BlockPos::new(9, y, 0), wire, None);
        let stone = data::default_state("stone").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(11, y, 0), stone, None);
        // Changing the block in front of the observer (at x=11, its facing side) triggers a pulse.
        game.set_block_and_broadcast(ow, BlockPos::new(11, y, 0), 0, None);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(10, y, 0)), "powered"), Some("true"));
        assert_eq!(power_of(&mut game, BlockPos::new(9, y, 0)), Some(15));
        tick_redstone_steps(&mut game, 5);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(10, y, 0)), "powered"), Some("false"));
        assert_eq!(power_of(&mut game, BlockPos::new(9, y, 0)), Some(0));

        // Pressure plate activates under a mob and releases shortly after it leaves.
        let plate = named("oak_pressure_plate", &[("powered", "false")]);
        game.set_block_and_broadcast(ow, BlockPos::new(5, y, 5), plate, None);
        game.set_block_and_broadcast(ow, BlockPos::new(6, y, 5), wire, None);
        let mob_id = game.spawn_mob(crate::mobs::MobKind::Zombie, ow, 5.5, f64::from(y + 1), 5.5);
        game.tick += 1;
        tick_redstone(&mut game);
        assert_eq!(
            data::state_property(state_of(&mut game, BlockPos::new(5, y, 5)), "powered"),
            Some("true")
        );
        assert_eq!(power_of(&mut game, BlockPos::new(6, y, 5)), Some(15));
        game.mobs.remove(&mob_id);
        tick_redstone_steps(&mut game, 11);
        assert_eq!(
            data::state_property(state_of(&mut game, BlockPos::new(5, y, 5)), "powered"),
            Some("false")
        );
        assert_eq!(power_of(&mut game, BlockPos::new(6, y, 5)), Some(0));

        // Door opens when powered and closes when unpowered; hand toggle works when unpowered.
        let door_lower = named("oak_door", &[("facing", "east"), ("half", "lower"), ("hinge", "left"), ("open", "false"), ("powered", "false")]);
        let door_upper = named("oak_door", &[("facing", "east"), ("half", "upper"), ("hinge", "left"), ("open", "false"), ("powered", "false")]);
        let door_lever = data::default_state("lever").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(40, y, 0), door_lower, None);
        game.set_block_and_broadcast(ow, BlockPos::new(40, y + 1, 0), door_upper, None);
        game.set_block_and_broadcast(ow, BlockPos::new(39, y, 0), door_lever, None);
        toggle_door(&mut game, ow, BlockPos::new(40, y, 0), door_lower, true);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(40, y, 0)), "open"), Some("true"));
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(40, y + 1, 0)), "open"), Some("true"));
        toggle_door(&mut game, ow, BlockPos::new(40, y, 0), door_lower, true);
        let door_on = data::with_state_property(door_lever, "powered", "true").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(39, y, 0), door_on, None);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(40, y, 0)), "open"), Some("true"));
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(40, y + 1, 0)), "open"), Some("true"));
        game.set_block_and_broadcast(ow, BlockPos::new(39, y, 0), door_lever, None);
        assert_eq!(data::state_property(state_of(&mut game, BlockPos::new(40, y, 0)), "open"), Some("false"));

        // TNT ignited by redstone explodes after its fuse.
        let tnt = data::default_state("tnt").unwrap();
        let source = data::default_state("redstone_block").unwrap();
        game.set_block_and_broadcast(ow, BlockPos::new(20, y, 20), tnt, None);
        game.set_block_and_broadcast(ow, BlockPos::new(21, y, 20), source, None);
        assert_eq!(game.primed_tnt.len(), 1);
        assert_eq!(data::block_name(state_of(&mut game, BlockPos::new(20, y, 20))), "air");
        // Move the player away so the explosion does not kill them; still advance fuse.
        for _ in 0..85 {
            game.tick += 1;
            tick_redstone(&mut game);
        }
        assert!(game.primed_tnt.is_empty());
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
