//! Nether and End portals: frame ignition, portal block lifecycle, End frame eye
//! placement/activation checks and dimension travel (coordinate scaling, link search,
//! automatic portal construction, cooldowns and travel sounds).

use std::collections::{HashSet, VecDeque};

use mcs_data as data;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::game::Game;

/// Ticks a survival player must stand inside a nether portal before travelling.
pub const NETHER_PORTAL_WAIT: u32 = 80;
/// Ticks a creative player must stand inside a nether portal before travelling.
pub const CREATIVE_PORTAL_WAIT: u32 = 1;
/// Ticks after a dimension change before portals can be used again.
pub const PORTAL_COOLDOWN: u32 = 300;
/// Maximum width/height of a nether portal interior (vanilla limit).
const MAX_PORTAL_INTERIOR: i32 = 21;
/// Search radius in chunks for an existing portal near the scaled destination.
const PORTAL_SEARCH_CHUNKS: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    X,
    Z,
}

impl Axis {
    fn name(self) -> &'static str {
        match self {
            Axis::X => "x",
            Axis::Z => "z",
        }
    }
}

fn is_frame_block(state: u16) -> bool {
    matches!(data::block_name(state), "obsidian" | "crying_obsidian")
}

fn is_portal_interior(state: u16) -> bool {
    data::is_air(state) || data::block_name(state) == "fire"
}

fn nether_portal_state(axis: &str) -> Option<u16> {
    data::state_by_property_pairs("nether_portal", &[("axis", axis)])
}

fn get_plane_block(game: &mut Game, dim: DimensionKind, plane: i32, axis: Axis, u: i32, y: i32) -> u16 {
    match axis {
        Axis::X => game.world.get_block(dim, u, y, plane),
        Axis::Z => game.world.get_block(dim, plane, y, u),
    }
}

fn plane_pos(plane: i32, axis: Axis, u: i32, y: i32) -> BlockPos {
    match axis {
        Axis::X => BlockPos::new(u, y, plane),
        Axis::Z => BlockPos::new(plane, y, u),
    }
}

/// Finds the open rectangular interior surrounding `inside` inside a portal plane.
/// Returns `(min_u, max_u, min_y, max_y)` where `u` is the horizontal plane coordinate.
fn plane_rect(
    game: &mut Game,
    dim: DimensionKind,
    inside: BlockPos,
    axis: Axis,
) -> Option<(i32, i32, i32, i32)> {
    let (plane, u0) = match axis {
        Axis::X => (inside.z, inside.x),
        Axis::Z => (inside.x, inside.z),
    };
    if !is_portal_interior(get_plane_block(game, dim, plane, axis, u0, inside.y)) {
        return None;
    }
    let mut min_u = u0;
    while u0 - min_u < MAX_PORTAL_INTERIOR {
        let s = get_plane_block(game, dim, plane, axis, min_u - 1, inside.y);
        if is_portal_interior(s) {
            min_u -= 1;
        } else {
            break;
        }
    }
    let mut max_u = u0;
    while max_u - u0 < MAX_PORTAL_INTERIOR {
        let s = get_plane_block(game, dim, plane, axis, max_u + 1, inside.y);
        if is_portal_interior(s) {
            max_u += 1;
        } else {
            break;
        }
    }
    let width = max_u - min_u + 1;
    if !(2..=MAX_PORTAL_INTERIOR).contains(&width) {
        return None;
    }
    let mut min_y = inside.y;
    while inside.y - min_y < MAX_PORTAL_INTERIOR {
        let s = get_plane_block(game, dim, plane, axis, u0, min_y - 1);
        if is_portal_interior(s) {
            min_y -= 1;
        } else {
            break;
        }
    }
    let mut max_y = inside.y;
    while max_y - inside.y < MAX_PORTAL_INTERIOR {
        let s = get_plane_block(game, dim, plane, axis, u0, max_y + 1);
        if is_portal_interior(s) {
            max_y += 1;
        } else {
            break;
        }
    }
    let height = max_y - min_y + 1;
    if !(3..=MAX_PORTAL_INTERIOR).contains(&height) {
        return None;
    }
    for u in min_u..=max_u {
        for y in min_y..=max_y {
            if !is_portal_interior(get_plane_block(game, dim, plane, axis, u, y)) {
                return None;
            }
        }
    }
    Some((min_u, max_u, min_y, max_y))
}

/// Verifies that a full obsidian frame surrounds the interior rectangle.
fn rect_frame_valid(
    game: &mut Game,
    dim: DimensionKind,
    plane: i32,
    axis: Axis,
    rect: (i32, i32, i32, i32),
) -> bool {
    let (min_u, max_u, min_y, max_y) = rect;
    for u in (min_u - 1)..=(max_u + 1) {
        if !is_frame_block(get_plane_block(game, dim, plane, axis, u, min_y - 1)) {
            return false;
        }
        if !is_frame_block(get_plane_block(game, dim, plane, axis, u, max_y + 1)) {
            return false;
        }
    }
    for y in min_y..=max_y {
        if !is_frame_block(get_plane_block(game, dim, plane, axis, min_u - 1, y)) {
            return false;
        }
        if !is_frame_block(get_plane_block(game, dim, plane, axis, max_u + 1, y)) {
            return false;
        }
    }
    true
}

/// Attempts to light a nether portal whose open interior contains `inside`. Fills the
/// interior with `nether_portal` blocks and returns whether a portal was created.
pub fn try_ignite_nether_portal(game: &mut Game, dim: DimensionKind, inside: BlockPos) -> bool {
    if dim == DimensionKind::End {
        return false;
    }
    if !is_portal_interior(game.world.get_block(dim, inside.x, inside.y, inside.z)) {
        return false;
    }
    for axis in [Axis::X, Axis::Z] {
        let Some(rect) = plane_rect(game, dim, inside, axis) else {
            continue;
        };
        let plane = match axis {
            Axis::X => inside.z,
            Axis::Z => inside.x,
        };
        if !rect_frame_valid(game, dim, plane, axis, rect) {
            continue;
        }
        let Some(portal_state) = nether_portal_state(axis.name()) else {
            continue;
        };
        let (min_u, max_u, min_y, max_y) = rect;
        let mut placed = false;
        for u in min_u..=max_u {
            for y in min_y..=max_y {
                let pos = plane_pos(plane, axis, u, y);
                if game.set_block_and_broadcast(dim, pos, portal_state, None) {
                    placed = true;
                }
            }
        }
        if placed {
            let center = plane_pos(plane, axis, (min_u + max_u) / 2, (min_y + max_y) / 2);
            if let Some(sound) = data::sound_id("block.portal.trigger") {
                game.broadcast_sound(sound, 4, center, 0.5, 1.0);
            }
            return true;
        }
    }
    false
}

fn portal_cluster(
    game: &mut Game,
    dim: DimensionKind,
    start: BlockPos,
    axis: Axis,
) -> Vec<BlockPos> {
    let start_state = game.world.get_block(dim, start.x, start.y, start.z);
    if data::block_name(start_state) != "nether_portal" {
        return Vec::new();
    }
    let neighbours: [(i32, i32, i32); 4] = match axis {
        Axis::X => [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0)],
        Axis::Z => [(0, 0, 1), (0, 0, -1), (0, 1, 0), (0, -1, 0)],
    };
    let mut visited: HashSet<BlockPos> = HashSet::new();
    let mut queue: VecDeque<BlockPos> = VecDeque::new();
    visited.insert(start);
    queue.push_back(start);
    while let Some(p) = queue.pop_front() {
        for (dx, dy, dz) in neighbours {
            let n = p.offset(dx, dy, dz);
            if visited.contains(&n) {
                continue;
            }
            let s = game.world.get_block(dim, n.x, n.y, n.z);
            if data::block_name(s) == "nether_portal" {
                visited.insert(n);
                queue.push_back(n);
            }
        }
    }
    visited.into_iter().collect()
}

/// Removes every connected nether portal block of the same plane orientation.
fn break_portal_cluster(game: &mut Game, dim: DimensionKind, start: BlockPos, axis: Axis) {
    let cluster = portal_cluster(game, dim, start, axis);
    for pos in cluster {
        game.set_block_and_broadcast(dim, pos, 0, None);
    }
}

/// Re-validates the portal cluster containing `pos` after a frame block changed and removes
/// the whole portal when its obsidian frame is no longer intact.
fn revalidate_portal_at(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) {
    let axis = match data::state_property(state, "axis") {
        Some("z") => Axis::Z,
        _ => Axis::X,
    };
    let cluster = portal_cluster(game, dim, pos, axis);
    if cluster.is_empty() {
        return;
    }
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;
    let mut min_z = i32::MAX;
    let mut max_z = i32::MIN;
    for p in &cluster {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
        min_z = min_z.min(p.z);
        max_z = max_z.max(p.z);
    }
    let (min_u, max_u, plane) = match axis {
        Axis::X => (min_x, max_x, pos.z),
        Axis::Z => (min_z, max_z, pos.x),
    };
    let area = (max_u - min_u + 1) * (max_y - min_y + 1);
    let mut complete = cluster.len() as i32 == area;
    if complete {
        let set: HashSet<BlockPos> = cluster.iter().copied().collect();
        'cells: for u in min_u..=max_u {
            for y in min_y..=max_y {
                if !set.contains(&plane_pos(plane, axis, u, y)) {
                    complete = false;
                    break 'cells;
                }
            }
        }
    }
    let valid = complete
        && rect_frame_valid(game, dim, plane, axis, (min_u, max_u, min_y, max_y));
    if !valid {
        break_portal_cluster(game, dim, pos, axis);
    }
}

/// Called after a block change to keep nether portals consistent with their frames.
pub fn on_block_changed(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    old_state: u16,
    new_state: u16,
) {
    let old_name = data::block_name(old_state);
    let new_name = data::block_name(new_state);
    if is_frame_block(old_state) && !is_frame_block(new_state) {
        // A frame block was removed: revalidate any portal blocks near it. A radius of two
        // also covers the corner frame blocks, which are two blocks away from the interior.
        let mut portals = Vec::new();
        for dy in -2..=2 {
            for dx in -2..=2 {
                for dz in -2..=2 {
                    let n = pos.offset(dx, dy, dz);
                    let s = game.world.get_block(dim, n.x, n.y, n.z);
                    if data::block_name(s) == "nether_portal" {
                        portals.push((n, s));
                    }
                }
            }
        }
        for (p, s) in portals {
            revalidate_portal_at(game, dim, p, s);
        }
    } else if old_name == "nether_portal" && new_name != "nether_portal" {
        let axis = match data::state_property(old_state, "axis") {
            Some("z") => Axis::Z,
            _ => Axis::X,
        };
        break_portal_cluster(game, dim, pos, axis);
    }
}

/// Fills an End portal frame with an eye of ender and activates the portal when the
/// surrounding 12-frame ring is complete. Returns whether the frame was filled.
pub fn fill_end_portal_frame(game: &mut Game, dim: DimensionKind, pos: BlockPos, state: u16) -> bool {
    if data::block_name(state) != "end_portal_frame" {
        return false;
    }
    if data::state_property(state, "eye") == Some("true") {
        return false;
    }
    let Some(filled) = data::with_state_property(state, "eye", "true") else {
        return false;
    };
    if !game.set_block_and_broadcast(dim, pos, filled, None) {
        return false;
    }
    if let Some(sound) = data::sound_id("block.end_portal_frame.fill") {
        game.broadcast_sound(sound, 4, pos, 1.0, 1.0);
    }
    check_end_portal_completion(game, dim, pos);
    true
}

/// Checks whether the frame at `frame_pos` belongs to a complete ring of 12 eye-filled
/// frames and, if so, creates the 3×3 `end_portal` block field.
pub fn check_end_portal_completion(game: &mut Game, dim: DimensionKind, frame_pos: BlockPos) -> bool {
    let mut candidates = Vec::new();
    for e in -1..=1 {
        for sx in [-2, 2] {
            candidates.push((frame_pos.x + sx, frame_pos.z + e));
        }
        for sz in [-2, 2] {
            candidates.push((frame_pos.x + e, frame_pos.z + sz));
        }
    }
    for (cx, cz) in candidates {
        // The frame itself must sit on the ring around the candidate center.
        let fdx = frame_pos.x - cx;
        let fdz = frame_pos.z - cz;
        if !(fdx.abs() == 2 && fdz.abs() <= 1) && !(fdz.abs() == 2 && fdx.abs() <= 1) {
            continue;
        }
        let mut complete = true;
        'ring: for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                if (dx.abs() < 2 && dz.abs() < 2) || (dx.abs() == 2 && dz.abs() == 2) {
                    continue;
                }
                let s = game.world.get_block(dim, cx + dx, frame_pos.y, cz + dz);
                if data::block_name(s) != "end_portal_frame"
                    || data::state_property(s, "eye") != Some("true")
                {
                    complete = false;
                    break 'ring;
                }
            }
        }
        if !complete {
            continue;
        }
        let Some(portal) = data::default_state("end_portal") else {
            return false;
        };
        let mut changed = false;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let p = BlockPos::new(cx + dx, frame_pos.y, cz + dz);
                if game.set_block_and_broadcast(dim, p, portal, None) {
                    changed = true;
                }
            }
        }
        if changed {
            if let Some(sound) = data::sound_id("block.end_portal.spawn") {
                game.broadcast_sound(sound, 4, BlockPos::new(cx, frame_pos.y, cz), 1.0, 1.0);
            }
        }
        return changed;
    }
    false
}

/// Ensures the End arrival platform and its return portal exist (used when entering the End).
pub fn ensure_end_exit_portal(game: &mut Game) {
    let top = 63;
    let end = DimensionKind::End;
    // Make sure there is a solid arrival platform around the center column.
    if !data::is_solid(game.world.get_block(end, 0, top, 0)) {
        if let Some(stone) = data::default_state("end_stone") {
            for dx in -2..=2 {
                for dz in -2..=2 {
                    game.set_block_and_broadcast(end, BlockPos::new(dx, top, dz), stone, None);
                    for y in (top + 1)..=(top + 3) {
                        if game.world.get_block(end, dx, y, dz) != 0 {
                            game.set_block_and_broadcast(end, BlockPos::new(dx, y, dz), 0, None);
                        }
                    }
                }
            }
        }
    }
    // Look for an existing exit portal near the platform.
    let mut exists = false;
    'scan: for y in 60..=66 {
        for x in 0..=8 {
            for z in 0..=8 {
                if data::block_name(game.world.get_block(end, x, y, z)) == "end_portal" {
                    exists = true;
                    break 'scan;
                }
            }
        }
    }
    if exists {
        return;
    }
    let Some(portal) = data::default_state("end_portal") else {
        return;
    };
    let pos = BlockPos::new(6, 64, 6);
    if !data::is_solid(game.world.get_block(end, pos.x, pos.y - 1, pos.z)) {
        if let Some(stone) = data::default_state("end_stone") {
            game.set_block_and_broadcast(end, BlockPos::new(pos.x, pos.y - 1, pos.z), stone, None);
        }
    }
    if game.world.get_block(end, pos.x, pos.y, pos.z) != 0 {
        game.set_block_and_broadcast(end, pos, 0, None);
    }
    game.set_block_and_broadcast(end, pos, portal, None);
}

fn bottom_of_portal(game: &mut Game, dim: DimensionKind, pos: BlockPos) -> BlockPos {
    let min_y = game.world.info(dim).min_y;
    let mut y = pos.y;
    while y > min_y {
        let below = game.world.get_block(dim, pos.x, y - 1, pos.z);
        if data::block_name(below) == "nether_portal" {
            y -= 1;
        } else {
            break;
        }
    }
    BlockPos::new(pos.x, y, pos.z)
}

/// Finds the closest existing nether portal in loaded chunks near the scaled destination.
fn find_existing_portal(
    game: &mut Game,
    target_dim: DimensionKind,
    tx: i32,
    tz: i32,
) -> Option<BlockPos> {
    let center = ChunkPos::from_block(tx, tz);
    let info = game.world.info(target_dim).clone();
    let portal_ids: Vec<u16> = [Axis::X, Axis::Z]
        .iter()
        .filter_map(|a| nether_portal_state(a.name()))
        .collect();
    let mut chunk_positions = Vec::new();
    for dz in -PORTAL_SEARCH_CHUNKS..=PORTAL_SEARCH_CHUNKS {
        for dx in -PORTAL_SEARCH_CHUNKS..=PORTAL_SEARCH_CHUNKS {
            let cp = ChunkPos::new(center.x + dx, center.z + dz);
            if game.world.loaded_chunk(target_dim, cp).is_some() {
                chunk_positions.push(cp);
            }
        }
    }
    let mut best: Option<(i64, BlockPos)> = None;
    for cp in chunk_positions {
        let Some(chunk) = game.world.loaded_chunk(target_dim, cp) else {
            continue;
        };
        for (sec_index, sec) in chunk.sections.iter().enumerate() {
            let Some(blocks) = sec.blocks() else {
                continue;
            };
            if !blocks.iter().any(|s| portal_ids.contains(s)) {
                continue;
            }
            for (idx, &s) in blocks.iter().enumerate() {
                if !portal_ids.contains(&s) {
                    continue;
                }
                let lx = (idx & 15) as i32;
                let lz = ((idx >> 4) & 15) as i32;
                let ly = ((idx >> 8) & 15) as i32;
                let y = info.min_y + (sec_index as i32) * 16 + ly;
                let bx = cp.x * 16 + lx;
                let bz = cp.z * 16 + lz;
                let dx = i64::from(bx - tx);
                let dz = i64::from(bz - tz);
                let dist = dx * dx + dz * dz;
                if best.as_ref().map_or(true, |(d, _)| dist < *d) {
                    best = Some((dist, BlockPos::new(bx, y, bz)));
                }
            }
        }
    }
    best.map(|(_, pos)| bottom_of_portal(game, target_dim, pos))
}

/// Builds a fresh 4×5 obsidian portal near the target coordinates and returns the safe
/// arrival position inside the newly created portal.
fn build_portal(game: &mut Game, dim: DimensionKind, tx: i32, ty: i32, tz: i32) -> (f64, f64, f64) {
    let info = game.world.info(dim).clone();
    let (mut bx, mut bz) = (tx, tz);
    let mut ground: Option<i32> = None;
    'search: for radius in 0i32..=12 {
        for dz in -radius..=radius {
            for dx in -radius..=radius {
                if radius > 0 && dx.abs() != radius && dz.abs() != radius {
                    continue;
                }
                let cx = tx + dx;
                let cz = tz + dz;
                let start_y = match dim {
                    DimensionKind::Nether => ty.clamp(40, (info.max_y() - 8).max(info.min_y)),
                    _ => info.max_y() - 1,
                };
                let mut found = None;
                for y in (info.min_y..=start_y).rev() {
                    let s = game.world.get_block(dim, cx, y, cz);
                    if s == 0 {
                        continue;
                    }
                    let name = data::block_name(s);
                    if matches!(name, "water" | "lava" | "nether_portal" | "end_portal")
                        || name == "bubble_column"
                    {
                        break;
                    }
                    if data::is_solid(s) && !name.ends_with("_leaves") && !name.ends_with("_log") {
                        let mut clear = true;
                        for cy in (y + 1)..=(y + 7) {
                            if cy > info.max_y() {
                                clear = false;
                                break;
                            }
                            let above = game.world.get_block(dim, cx, cy, cz);
                            if !data::is_air(above)
                                && !(data::is_replaceable(above) && !data::is_solid(above))
                            {
                                clear = false;
                                break;
                            }
                        }
                        if clear {
                            found = Some(y);
                        }
                        break;
                    }
                }
                if let Some(y) = found {
                    bx = cx;
                    bz = cz;
                    ground = Some(y);
                    break 'search;
                }
            }
        }
    }
    let gy = ground.unwrap_or(match dim {
        DimensionKind::Nether => 32,
        _ => 63,
    });
    let Some(obsidian) = data::default_state("obsidian") else {
        return (f64::from(bx) + 0.5, f64::from(gy) + 1.0, f64::from(bz) + 0.5);
    };
    let Some(portal) = nether_portal_state("x") else {
        return (f64::from(bx) + 0.5, f64::from(gy) + 1.0, f64::from(bz) + 0.5);
    };
    // Clear the portal interior, standing area in front/behind and the space above.
    for cx in (bx - 1)..=(bx + 2) {
        for cz in (bz - 2)..=(bz + 1) {
            for cy in (gy + 1)..=(gy + 4) {
                let p = BlockPos::new(cx, cy, cz);
                if game.world.get_block(dim, cx, cy, cz) != 0 {
                    game.set_block_and_broadcast(dim, p, 0, None);
                }
            }
        }
    }
    // Ensure solid ground under the portal and the immediate standing area.
    for cx in (bx - 2)..=(bx + 3) {
        for cz in (bz - 2)..=(bz + 2) {
            if !data::is_solid(game.world.get_block(dim, cx, gy, cz)) {
                game.set_block_and_broadcast(dim, BlockPos::new(cx, gy, cz), obsidian, None);
            }
        }
    }
    // Bottom row and top row of the obsidian frame.
    for cx in (bx - 1)..=(bx + 2) {
        game.set_block_and_broadcast(dim, BlockPos::new(cx, gy, bz), obsidian, None);
        game.set_block_and_broadcast(dim, BlockPos::new(cx, gy + 4, bz), obsidian, None);
    }
    // Side columns.
    for cy in (gy + 1)..=(gy + 3) {
        game.set_block_and_broadcast(dim, BlockPos::new(bx - 1, cy, bz), obsidian, None);
        game.set_block_and_broadcast(dim, BlockPos::new(bx + 2, cy, bz), obsidian, None);
    }
    // Portal interior blocks.
    for cx in bx..=(bx + 1) {
        for cy in (gy + 1)..=(gy + 3) {
            game.set_block_and_broadcast(dim, BlockPos::new(cx, cy, bz), portal, None);
        }
    }
    (f64::from(bx) + 0.5, f64::from(gy) + 1.0, f64::from(bz) + 0.5)
}

fn travel_nether(
    game: &mut Game,
    uuid: &Uuid,
    from_dim: DimensionKind,
    x: f64,
    y: f64,
    z: f64,
) {
    let target = match from_dim {
        DimensionKind::Overworld => DimensionKind::Nether,
        DimensionKind::Nether => DimensionKind::Overworld,
        DimensionKind::End => return,
    };
    let (tx, ty, tz) = match from_dim {
        DimensionKind::Overworld => (
            (x / 8.0).floor() as i32,
            y.floor() as i32,
            (z / 8.0).floor() as i32,
        ),
        _ => (
            (x * 8.0).floor() as i32,
            y.floor() as i32,
            (z * 8.0).floor() as i32,
        ),
    };
    let (dest_x, dest_y, dest_z) = if let Some(portal_pos) = find_existing_portal(game, target, tx, tz) {
        (
            f64::from(portal_pos.x) + 0.5,
            f64::from(portal_pos.y),
            f64::from(portal_pos.z) + 0.5,
        )
    } else {
        build_portal(game, target, tx, ty, tz)
    };
    if let Some(sound) = data::sound_id("block.portal.travel") {
        let feet = BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32);
        game.broadcast_sound(sound, 4, feet, 0.25, 1.0);
    }
    game.change_dimension_to(uuid, target, dest_x, dest_y, dest_z, false);
}

/// Per-tick portal processing: cooldown countdown, portal occupancy tracking and travel.
pub fn tick_portals(game: &mut Game) {
    let players: Vec<(Uuid, DimensionKind, f64, f64, f64, i32, bool, u32, u32)> = game
        .players
        .values()
        .map(|p| {
            (
                p.uuid,
                p.dim,
                p.x,
                p.y,
                p.z,
                p.game_mode,
                p.dead,
                p.portal_ticks,
                p.portal_cooldown,
            )
        })
        .collect();
    for (uuid, dim, x, y, z, game_mode, dead, portal_ticks, portal_cooldown) in players {
        if dead {
            if let Some(p) = game.players.get_mut(&uuid) {
                p.portal_ticks = 0;
            }
            continue;
        }
        if portal_cooldown > 0 {
            if let Some(p) = game.players.get_mut(&uuid) {
                p.portal_cooldown = portal_cooldown - 1;
                p.portal_ticks = 0;
            }
            continue;
        }
        let fx = x.floor() as i32;
        let fy = y.floor() as i32;
        let fz = z.floor() as i32;
        let feet = game.world.get_block(dim, fx, fy, fz);
        let head = game.world.get_block(dim, fx, fy + 1, fz);
        let feet_name = data::block_name(feet);
        let head_name = data::block_name(head);
        if feet_name == "end_portal" || head_name == "end_portal" {
            let (target, dx, dy, dz) = if dim == DimensionKind::End {
                let (sx, sy, sz) = game.world.arrival_position(DimensionKind::Overworld);
                (DimensionKind::Overworld, sx, sy, sz)
            } else {
                let (ex, ey, ez) = game.world.arrival_position(DimensionKind::End);
                (DimensionKind::End, ex, ey, ez)
            };
            if let Some(sound) = data::sound_id("block.portal.travel") {
                game.broadcast_sound(sound, 4, BlockPos::new(fx, fy, fz), 0.25, 1.0);
            }
            game.change_dimension_to(&uuid, target, dx, dy, dz, false);
            continue;
        }
        let in_nether_portal = feet_name == "nether_portal" || head_name == "nether_portal";
        if !in_nether_portal || dim == DimensionKind::End {
            if let Some(p) = game.players.get_mut(&uuid) {
                p.portal_ticks = 0;
            }
            continue;
        }
        let wait = if game_mode == 1 {
            CREATIVE_PORTAL_WAIT
        } else {
            NETHER_PORTAL_WAIT
        };
        let new_ticks = portal_ticks.saturating_add(1);
        if let Some(p) = game.players.get_mut(&uuid) {
            p.portal_ticks = new_ticks;
        }
        if new_ticks >= wait {
            travel_nether(game, &uuid, dim, x, y, z);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::fluids::{tick_block_updates, tick_water_entities};
    use crate::game::{CancelToken, GameMode, NewPlayer, Server};
    use mcs_protocol::packet::play::sb::{ItemStack, UseItemOn};
    use mcs_protocol::packet::ClientSettings;
    use std::sync::Arc;

    fn test_game(tag: &str) -> (Arc<Server>, std::path::PathBuf, Uuid) {
        let dir = std::env::temp_dir().join(format!("mcsrust-portals-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        config.difficulty = 0;
        let server = Server::new(config).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Portal");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            NewPlayer {
                uuid,
                name: "Portal".into(),
                tx,
                cancel: CancelToken::new(),
                settings: ClientSettings::default(),
            },
        )
        .unwrap();
        game.players.get_mut(&uuid).unwrap().game_mode = GameMode::Survival.as_i32();
        drop(game);
        (server, dir, uuid)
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

    fn place_frame(game: &mut Game, dim: DimensionKind, bx: i32, gy: i32, bz: i32) {
        let ow = dim;
        let obsidian = data::default_state("obsidian").unwrap();
        for x in (bx - 1)..=(bx + 2) {
            game.set_block_and_broadcast(ow, BlockPos::new(x, gy, bz), obsidian, None);
            game.set_block_and_broadcast(ow, BlockPos::new(x, gy + 4, bz), obsidian, None);
        }
        for y in (gy + 1)..=(gy + 3) {
            game.set_block_and_broadcast(ow, BlockPos::new(bx - 1, y, bz), obsidian, None);
            game.set_block_and_broadcast(ow, BlockPos::new(bx + 2, y, bz), obsidian, None);
        }
    }

    fn set_held(game: &mut Game, uuid: Uuid, name: &str, count: i32) {
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory[36] = ItemStack::new(data::item_id(name).unwrap(), count);
        player.held_slot = 0;
    }

    fn use_on(location: BlockPos, direction: i32) -> UseItemOn {
        UseItemOn {
            hand: 0,
            location,
            direction,
            cursor_x: 0.5,
            cursor_y: 0.5,
            cursor_z: 0.5,
            inside_block: false,
            world_border_hit: false,
            sequence: 1,
        }
    }

    #[test]
    fn ignition_transfers_player_and_coordinates_scale() {
        let (server, dir, uuid) = test_game("ignite");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        // Flat world surface top is y = -61; build a frame resting on it.
        let (bx, gy, bz) = (10, -60, 10);
        // The flat world's top solid block is at -61, so put the bottom frame there.
        place_frame(&mut game, ow, bx, gy, bz);
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 10.5;
            p.y = -60.0;
            p.z = 12.5;
        }
        set_held(&mut game, uuid, "flint_and_steel", 1);
        // Click the top face of the bottom frame block: target cell is interior bottom.
        game.handle_use_item_on(&uuid, &use_on(BlockPos::new(10, gy, bz), 1));
        assert_eq!(
            data::block_name(game.world.get_block(ow, 10, gy + 1, bz)),
            "nether_portal",
            "flint and steel should light a valid obsidian frame"
        );
        assert_eq!(data::state_property(game.world.get_block(ow, 10, gy + 1, bz), "axis"), Some("x"));
        assert_eq!(data::block_name(game.world.get_block(ow, 11, gy + 3, bz)), "nether_portal");

        // Break a frame block: the whole portal must vanish.
        game.set_block_and_broadcast(ow, BlockPos::new(bx - 1, gy + 1, bz), 0, None);
        assert_eq!(game.world.get_block(ow, 10, gy + 1, bz), 0);
        assert_eq!(game.world.get_block(ow, 11, gy + 3, bz), 0);
        // Rebuild and relight, then verify a corner block breaks the portal too.
        place_frame(&mut game, ow, bx, gy, bz);
        assert!(try_ignite_nether_portal(&mut game, ow, BlockPos::new(bx, gy + 1, bz)));
        game.set_block_and_broadcast(ow, BlockPos::new(bx - 1, gy, bz), 0, None);
        assert_eq!(
            game.world.get_block(ow, 10, gy + 1, bz),
            0,
            "breaking a corner frame block must destroy the portal"
        );
        // Rebuild and relight for the travel test.
        place_frame(&mut game, ow, bx, gy, bz);
        assert!(try_ignite_nether_portal(&mut game, ow, BlockPos::new(bx, gy + 1, bz)));

        // Stand inside the portal; survival wait is 80 ticks.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 10.5;
            p.y = f64::from(gy + 1);
            p.z = 10.5;
            p.portal_ticks = 0;
            p.portal_cooldown = 0;
        }
        for _ in 0..79 {
            tick_portals(&mut game);
        }
        assert_eq!(game.players.get(&uuid).unwrap().dim, ow, "not yet teleported after 79 ticks");
        tick_portals(&mut game);
        let p = game.players.get(&uuid).unwrap();
        assert_eq!(p.dim, DimensionKind::Nether, "80 ticks inside a nether portal must travel");
        assert!(p.portal_cooldown > 0);
        assert!(p.portal_ticks == 0);
        assert!((p.x - 1.5).abs() <= 13.0, "scaled x should stay near 10/8 = 1, got {}", p.x);
        assert!((p.z - 1.5).abs() <= 13.0, "scaled z should stay near 10/8 = 1, got {}", p.z);
        let target_x = p.x.floor() as i32;
        let target_y = p.y.floor() as i32;
        let target_z = p.z.floor() as i32;
        assert_eq!(
            data::block_name(game.world.get_block(DimensionKind::Nether, target_x, target_y, target_z)),
            "nether_portal",
            "a new portal must be built at the arrival point"
        );

        // Cooldown prevents immediate re-entry.
        let before = game.players.get(&uuid).unwrap().dim;
        for _ in 0..50 {
            tick_portals(&mut game);
        }
        assert_eq!(game.players.get(&uuid).unwrap().dim, before, "cooldown blocks instant return");

        // After cooldown, standing inside travels back with 1:8 expansion.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.portal_cooldown = 0;
            p.portal_ticks = 0;
        }
        for _ in 0..81 {
            tick_portals(&mut game);
        }
        let (return_dim, return_x, return_y, return_z) = {
            let p = game.players.get(&uuid).unwrap();
            (p.dim, p.x, p.y, p.z)
        };
        assert_eq!(return_dim, ow, "nether portal in the nether returns to the overworld");
        assert!(
            (return_x - (f64::from(target_x) + 0.5)).abs() > 1.0
                || (return_z - (f64::from(target_z) + 0.5)).abs() > 1.0,
            "overworld coords must be expanded 8x"
        );
        assert_eq!(
            data::block_name(game.world.get_block(
                ow,
                return_x.floor() as i32,
                return_y.floor() as i32,
                return_z.floor() as i32
            )),
            "nether_portal",
            "the return trip should link back into the existing overworld portal"
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn end_portal_frames_eyes_and_travel() {
        let (server, dir, uuid) = test_game("end");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        // Build the 12 End portal frames around center (20, -60, 20) at frame y = -60.
        let cx = 20;
        let cz = 20;
        let fy = -60;
        let frame_base = data::state_by_property_pairs("end_portal_frame", &[("eye", "false"), ("facing", "north")]).unwrap();
        let mut frames = Vec::new();
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                if (dx.abs() < 2 && dz.abs() < 2) || (dx.abs() == 2 && dz.abs() == 2) {
                    continue;
                }
                let pos = BlockPos::new(cx + dx, fy, cz + dz);
                game.set_block_and_broadcast(ow, pos, frame_base, None);
                frames.push(pos);
            }
        }
        // Placing an eye into 11 of 12 frames does not activate the portal.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 20.5;
            p.y = -59.0;
            p.z = 20.5;
        }
        set_held(&mut game, uuid, "ender_eye", 12);
        for pos in &frames[..11] {
            game.handle_use_item_on(&uuid, &use_on(*pos, 1));
        }
        assert_eq!(
            data::block_name(game.world.get_block(ow, cx, fy, cz)),
            "air",
            "11 eyes must not activate the portal"
        );
        assert_eq!(game.players.get(&uuid).unwrap().held_item().count, 1, "each eye consumes one item");
        // The last eye activates the 3×3 end portal.
        game.handle_use_item_on(&uuid, &use_on(frames[11], 1));
        for dx in -1..=1 {
            for dz in -1..=1 {
                assert_eq!(
                    data::block_name(game.world.get_block(ow, cx + dx, fy, cz + dz)),
                    "end_portal",
                    "all 9 center blocks should become end portals"
                );
            }
        }
        assert_eq!(game.players.get(&uuid).unwrap().held_item(), ItemStack::EMPTY);

        // Stepping into the portal teleports to the End and creates the exit portal.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = f64::from(cx) + 0.5;
            p.y = f64::from(fy);
            p.z = f64::from(cz) + 0.5;
            p.portal_cooldown = 0;
        }
        tick_portals(&mut game);
        let p = game.players.get(&uuid).unwrap();
        assert_eq!(p.dim, DimensionKind::End, "end portal must travel to the End");
        assert!(p.portal_cooldown > 0);
        let arrival = game.world.get_block(DimensionKind::End, 6, 64, 6);
        assert_eq!(data::block_name(arrival), "end_portal", "an exit portal is created in the End");

        // Step into the exit portal after cooldown to return to the overworld spawn.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 6.5;
            p.y = 64.0;
            p.z = 6.5;
            p.portal_cooldown = 0;
            p.portal_ticks = 0;
        }
        tick_portals(&mut game);
        let p = game.players.get(&uuid).unwrap();
        assert_eq!(p.dim, ow, "the End exit portal returns to the overworld");
        let (sx, sy, sz) = game.world.arrival_position(ow);
        assert!((p.x - sx).abs() < 0.01 && (p.y - sy).abs() < 0.01 && (p.z - sz).abs() < 0.01);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn portal_blocks_are_unbreakable_and_nether_water_evaporates() {
        let (server, dir, _uuid) = test_game("rules");
        let mut game = server.game.lock().unwrap();
        // Portal blocks report negative hardness so survival mining rejects them.
        let portal = data::state_by_property_pairs("nether_portal", &[("axis", "x")]).unwrap();
        assert!(data::block_hardness(portal) < 0.0);
        let end_portal = data::default_state("end_portal").unwrap();
        assert!(data::block_hardness(end_portal) < 0.0);
        let frame = data::default_state("end_portal_frame").unwrap();
        assert!(data::block_hardness(frame) < 0.0);

        // Water placed in the nether evaporates immediately.
        let n = DimensionKind::Nether;
        let water = data::with_state_property(data::default_state("water").unwrap(), "level", "0").unwrap();
        let pos = BlockPos::new(4, 40, 4);
        let changed = game.set_block_and_broadcast(n, pos, water, None);
        assert!(!changed || game.world.get_block(n, pos.x, pos.y, pos.z) == 0);
        assert_eq!(game.world.get_block(n, pos.x, pos.y, pos.z), 0, "water must evaporate in the nether");
        assert_eq!(data::block_name(game.world.get_block(n, pos.x, pos.y, pos.z)), "air");
        // A lingering water block queued for update also evaporates.
        game.world.set_block(n, pos.x, pos.y, pos.z, water);
        crate::fluids::enqueue(&mut game, n, pos);
        pump(&mut game, 2);
        tick_water_entities(&mut game);
        assert_eq!(game.world.get_block(n, pos.x, pos.y, pos.z), 0);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
