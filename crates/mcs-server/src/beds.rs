//! Beds and respawn anchors: two-block bed placement/breaking, spawn point storage,
//! glowstone charging and the dimension-specific bad-respawn explosions (beds in the
//! Nether/End, charged respawn anchors outside the Nether).

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::game::{DamageKind, Game, GameMode};

/// Vanilla bad-respawn explosion power (beds in wrong dimensions and anchors outside the Nether).
pub const BAD_RESPAWN_POWER: f32 = 5.0;
/// Radius (in blocks) of the block crater carved by a bad-respawn explosion.
const BLAST_BLOCK_RADIUS: i32 = 6;
/// Chance (in percent) that a surviving surface cell around the crater catches fire.
const FIRE_CHANCE: u32 = 30;

/// Horizontal facing of a bed from a player yaw (Minecraft yaw: 0 = south).
pub fn bed_facing_for_yaw(yaw: f32) -> &'static str {
    let yaw = yaw.rem_euclid(360.0);
    if yaw < 45.0 || yaw >= 315.0 {
        "south"
    } else if yaw < 135.0 {
        "west"
    } else if yaw < 225.0 {
        "north"
    } else {
        "east"
    }
}

/// Offset from the foot half to the head half for a bed facing direction.
pub fn bed_head_offset(facing: &str) -> (i32, i32) {
    match facing {
        "south" => (0, 1),
        "west" => (-1, 0),
        "east" => (1, 0),
        _ => (0, -1),
    }
}

fn send_actionbar(game: &Game, uuid: &Uuid, message: &str) {
    if let Some(player) = game.players.get(uuid) {
        player.send_cb(&cb::SystemChat {
            content: crate::text::plain_text_nbt(message),
            action_bar: true,
        });
    }
}

fn charges_of(state: u16) -> u8 {
    data::state_property(state, "charges")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(0)
}

/// Right-clicking a bed: sets the spawn point in the Overworld, or removes both bed halves
/// and explodes in the Nether and End.
pub fn use_bed(game: &mut Game, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
    if dim != DimensionKind::Overworld {
        game.set_block_and_broadcast(dim, pos, 0, None);
        let (x, y, z) = (
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        );
        explode_at(game, dim, x, y, z, BAD_RESPAWN_POWER, true, "Intentional Game Design");
        return;
    }
    if let Some(player) = game.players.get_mut(uuid) {
        player.respawn_point = Some((DimensionKind::Overworld, pos));
    }
    send_actionbar(game, uuid, "Respawn point set");
}

/// Right-clicking a respawn anchor. Returns `true` when the click was handled (charged,
/// exploded or spawn point set) and `false` when it should fall through (uncharged anchor
/// clicked without glowstone).
pub fn use_respawn_anchor(
    game: &mut Game,
    uuid: &Uuid,
    dim: DimensionKind,
    pos: BlockPos,
    state: u16,
    held: ItemStack,
    game_mode: i32,
) -> bool {
    let charges = charges_of(state);
    // Glowstone adds one charge up to four, in any dimension.
    if data::item_name(held.item_id) == Some("glowstone") && charges < 4 {
        let next = (charges + 1).to_string();
        if let Some(new_state) = data::with_state_property(state, "charges", &next) {
            if game.set_block_and_broadcast(dim, pos, new_state, None) {
                if game_mode != GameMode::Creative.as_i32() {
                    crate::ticking::consume_held_item(game, uuid);
                }
                if let Some(sound) = data::sound_id("block.respawn_anchor.charge") {
                    game.broadcast_sound(sound, 4, pos, 1.0, 1.0);
                }
            }
        }
        return true;
    }
    if charges == 0 {
        return false;
    }
    if dim != DimensionKind::Nether {
        // Using a charged anchor outside the Nether detonates it.
        game.set_block_and_broadcast(dim, pos, 0, None);
        let (x, y, z) = (
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        );
        explode_at(game, dim, x, y, z, BAD_RESPAWN_POWER, true, "Intentional Game Design");
        return true;
    }
    // In the Nether a charged anchor sets the respawn point without consuming charges.
    if let Some(player) = game.players.get_mut(uuid) {
        player.respawn_point = Some((DimensionKind::Nether, pos));
    }
    if let Some(sound) = data::sound_id("block.respawn_anchor.set_spawn") {
        game.broadcast_sound(sound, 4, pos, 1.0, 1.0);
    }
    send_actionbar(game, uuid, "Respawn point set");
    true
}

/// Consumes a player's stored respawn point when they respawn. Returns `true` when the
/// player was moved to their bed/anchor; otherwise clears an invalid point and returns
/// `false` so the caller falls back to the world spawn.
pub fn consume_respawn_point(game: &mut Game, uuid: &Uuid) -> bool {
    let Some(point) = game.players.get(uuid).and_then(|p| p.respawn_point) else {
        return false;
    };
    let (dim, pos) = point;
    let state = game.world.get_block(dim, pos.x, pos.y, pos.z);
    let name = data::block_name(state);
    if dim == DimensionKind::Overworld && name.ends_with("_bed") {
        let (x, y, z) = (
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 0.5,
        );
        game.change_dimension_to(uuid, DimensionKind::Overworld, x, y, z, true);
        return true;
    }
    if dim == DimensionKind::Nether && name == "respawn_anchor" {
        let charges = charges_of(state);
        if charges == 0 {
            if let Some(player) = game.players.get_mut(uuid) {
                player.respawn_point = None;
            }
            return false;
        }
        let next = (charges - 1).to_string();
        if let Some(new_state) = data::with_state_property(state, "charges", &next) {
            game.set_block_and_broadcast(dim, pos, new_state, None);
        }
        if charges == 1 {
            if let Some(sound) = data::sound_id("block.respawn_anchor.deplete") {
                game.broadcast_sound(sound, 4, pos, 1.0, 1.0);
            }
        }
        let (x, y, z) = (
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 0.5,
        );
        game.change_dimension_to(uuid, DimensionKind::Nether, x, y, z, true);
        return true;
    }
    if let Some(player) = game.players.get_mut(uuid) {
        player.respawn_point = None;
    }
    false
}

/// Keeps paired bed halves consistent: removing one half removes the other.
pub fn on_block_changed(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    old_state: u16,
    new_state: u16,
) {
    let old_name = data::block_name(old_state);
    if !old_name.ends_with("_bed") || data::block_name(new_state) == old_name {
        return;
    }
    let facing = data::state_property(old_state, "facing").unwrap_or("north");
    let part = data::state_property(old_state, "part").unwrap_or("foot");
    let (fx, fz) = bed_head_offset(facing);
    let other = if part == "head" {
        BlockPos::new(pos.x - fx, pos.y, pos.z - fz)
    } else {
        BlockPos::new(pos.x + fx, pos.y, pos.z + fz)
    };
    let other_state = game.world.get_block(dim, other.x, other.y, other.z);
    if data::block_name(other_state) == old_name && other != pos {
        game.set_block_and_broadcast(dim, other, 0, None);
    }
}

/// Whether a block state is destroyed by a bad-respawn explosion.
fn block_affected_by_explosion(state: u16) -> bool {
    if state == 0 || data::is_air(state) || data::is_liquid(state) {
        return false;
    }
    let name = data::block_name(state);
    // Existing fire is cleared by the blast without counting as blast-resistant.
    if name == "fire" || name == "soul_fire" || name.ends_with("_bed") {
        return true;
    }
    if matches!(
        name,
        "bedrock"
            | "barrier"
            | "structure_void"
            | "command_block"
            | "chain_command_block"
            | "repeating_command_block"
            | "end_portal_frame"
            | "end_portal"
            | "end_gateway"
            | "nether_portal"
            | "reinforced_deepslate"
            | "obsidian"
            | "crying_obsidian"
            | "ancient_debris"
            | "netherite_block"
            | "respawn_anchor"
            | "enchanting_table"
            | "ender_chest"
            | "anvil"
            | "chipped_anvil"
            | "damaged_anvil"
            | "beacon"
            | "bubble_column"
            | "moving_piston"
    ) {
        return false;
    }
    let hardness = data::block_hardness(state);
    hardness >= 0.0 && hardness <= 10.0
}

/// Vanilla-style explosion damage for a given falloff factor (`0..=1`).
fn explosion_damage(impact: f32, power: f32) -> f32 {
    ((impact * impact + impact) * 0.5 * 7.0 * power * 2.0 + 1.0) as f32
}

fn fire_roll(x: i32, y: i32, z: i32) -> u32 {
    let mut h = (x as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (y as i64 as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f)
        ^ (z as i64 as u64).wrapping_mul(0x1656_67b1_9e37_79f9);
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    ((h ^ (h >> 31)) % 100) as u32
}

/// Detonates a generic explosion (bed/respawn anchor bad-respawn, TNT, ...): vanilla-style
/// damage falloff over a `power * 2` entity radius, a block crater, optional surface fires
/// and chain-ignition of nearby TNT blocks.
pub fn explode_at(
    game: &mut Game,
    dim: DimensionKind,
    x: f64,
    y: f64,
    z: f64,
    power: f32,
    fire: bool,
    source_name: &str,
) {
    let radius = power * 2.0;
    let source = source_name.to_string();
    let player_victims: Vec<(Uuid, f32)> = game
        .players
        .values()
        .filter(|p| p.dim == dim && !p.dead)
        .filter_map(|p| {
            let dx = p.x - x;
            let dy = (p.y + 0.9) - y;
            let dz = p.z - z;
            let d = (dx * dx + dy * dy + dz * dz).sqrt();
            if d >= f64::from(radius) {
                return None;
            }
            let impact = (1.0 - d / f64::from(radius)) as f32;
            Some((p.uuid, explosion_damage(impact, power)))
        })
        .collect();
    for (uuid, dmg) in player_victims {
        game.damage_player(&uuid, dmg, DamageKind::Explosion(source.clone()));
    }
    let mob_victims: Vec<(i32, f32)> = game
        .mobs
        .values()
        .filter(|m| m.dim == dim)
        .filter_map(|m| {
            let dx = m.x - x;
            let dy = (m.y + 0.9) - y;
            let dz = m.z - z;
            let d = (dx * dx + dy * dy + dz * dz).sqrt();
            if d >= f64::from(radius) {
                return None;
            }
            let impact = (1.0 - d / f64::from(radius)) as f32;
            Some((m.id, explosion_damage(impact, power)))
        })
        .collect();
    for (id, dmg) in mob_victims {
        game.damage_mob(id, dmg, "Intentional Game Design");
    }

    // Carve the block crater (unloaded chunks and blast-resistant blocks are skipped).
    let info = game.world.info(dim).clone();
    let (bcx, bcy, bcz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let mut changed: Vec<BlockPos> = Vec::new();
    for dy in -BLAST_BLOCK_RADIUS..=BLAST_BLOCK_RADIUS {
        for dz in -BLAST_BLOCK_RADIUS..=BLAST_BLOCK_RADIUS {
            for dx in -BLAST_BLOCK_RADIUS..=BLAST_BLOCK_RADIUS {
                if dx * dx + dy * dy + dz * dz > BLAST_BLOCK_RADIUS * BLAST_BLOCK_RADIUS {
                    continue;
                }
                let p = BlockPos::new(bcx + dx, bcy + dy, bcz + dz);
                if info.section_index(p.y).is_none() {
                    continue;
                }
                if game
                    .world
                    .loaded_chunk(dim, ChunkPos::from_block(p.x, p.z))
                    .is_none()
                {
                    continue;
                }
                let state = game.world.get_block(dim, p.x, p.y, p.z);
                if !block_affected_by_explosion(state) {
                    continue;
                }
                let name = data::block_name(state);
                if name == "tnt" {
                    let fuse = 10 + (game.tick as i32 % 20);
                    if crate::redstone::prime_tnt_silent(game, dim, p, fuse) {
                        changed.push(p);
                    }
                    continue;
                }
                if name == "chest" || name == "trapped_chest" || name == "barrel" {
                    game.chests.remove(&(dim, p));
                }
                if game.apply_block_change(dim, p, 0) {
                    changed.push(p);
                }
            }
        }
    }
    // Scatter fire on surviving surfaces around the crater (deterministic per position).
    if fire {
    if let Some(fire) = data::default_state("fire") {
        let fire_radius = BLAST_BLOCK_RADIUS - 1;
        for dz in -fire_radius..=fire_radius {
            for dx in -fire_radius..=fire_radius {
                if dx * dx + dz * dz > fire_radius * fire_radius {
                    continue;
                }
                let fx = bcx + dx;
                let fz = bcz + dz;
                if game
                    .world
                    .loaded_chunk(dim, ChunkPos::from_block(fx, fz))
                    .is_none()
                {
                    continue;
                }
                let max_y = (bcy + BLAST_BLOCK_RADIUS).min(info.max_y());
                for fy in (bcy - BLAST_BLOCK_RADIUS)..=max_y {
                    if info.section_index(fy).is_none() {
                        continue;
                    }
                    let state = game.world.get_block(dim, fx, fy, fz);
                    if !data::is_air(state) {
                        continue;
                    }
                    let below = game.world.get_block(dim, fx, fy - 1, fz);
                    let below_name = data::block_name(below);
                    if below_name == "fire" || below_name == "soul_fire" {
                        continue;
                    }
                    if !data::is_solid(below) || data::is_liquid(below) {
                        continue;
                    }
                    if fire_roll(fx, fy, fz) < FIRE_CHANCE {
                        let p = BlockPos::new(fx, fy, fz);
                        if game.apply_block_change(dim, p, fire) {
                            changed.push(p);
                        }
                    }
                    break;
                }
            }
        }
    }
    }
    if !changed.is_empty() {
        game.send_light_updates(dim, &changed);
    }
    if let Some(sound) = data::sound_id("entity.generic.explode") {
        game.broadcast_sound_at(sound, 6, x, y, z, 4.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::game::{CancelToken, GameMode, NewPlayer, Server};
    use mcs_protocol::packet::ClientSettings;
    use std::sync::Arc;

    fn test_game(tag: &str) -> (Arc<Server>, std::path::PathBuf, Uuid) {
        let dir = std::env::temp_dir().join(format!("mcsrust-beds-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        config.difficulty = 0;
        let server = Server::new(config).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Sleeper");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            NewPlayer {
                uuid,
                name: "Sleeper".into(),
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

    fn use_on(location: BlockPos, direction: i32) -> mcs_protocol::packet::play::sb::UseItemOn {
        mcs_protocol::packet::play::sb::UseItemOn {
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

    fn set_held(game: &mut Game, uuid: Uuid, name: Option<&str>, count: i32) {
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory[36] = match name {
            Some(name) => ItemStack::new(data::item_id(name).unwrap(), count),
            None => ItemStack::EMPTY,
        };
        player.held_slot = 0;
    }

    fn bed_states(color: &str, facing: &str) -> (u16, u16) {
        let foot = data::state_by_property_pairs(
            color,
            &[("facing", facing), ("occupied", "false"), ("part", "foot")],
        )
        .unwrap();
        let head = data::state_by_property_pairs(
            color,
            &[("facing", facing), ("occupied", "false"), ("part", "head")],
        )
        .unwrap();
        (foot, head)
    }

    fn has_fire_near(game: &mut Game, dim: DimensionKind, x: i32, y: i32, z: i32, r: i32) -> bool {
        for dy in -r..=r {
            for dz in -r..=r {
                for dx in -r..=r {
                    if data::block_name(game.world.get_block(dim, x + dx, y + dy, z + dz)) == "fire" {
                        return true;
                    }
                }
            }
        }
        false
    }

    #[test]
    fn bed_places_two_halves_sets_spawn_and_explodes_in_nether_and_end() {
        let (server, dir, uuid) = test_game("bed");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 10.5;
            p.y = -60.0;
            p.z = 9.5;
            p.yaw = 0.0;
        }
        set_held(&mut game, uuid, Some("white_bed"), 1);
        // Right-click the top of the grass block at (8, -61, 9).
        game.handle_use_item_on(&uuid, &use_on(BlockPos::new(8, -61, 9), 1));
        let foot_pos = BlockPos::new(8, -60, 9);
        let head_pos = BlockPos::new(8, -60, 10);
        let foot = game.world.get_block(ow, foot_pos.x, foot_pos.y, foot_pos.z);
        let head = game.world.get_block(ow, head_pos.x, head_pos.y, head_pos.z);
        assert_eq!(data::block_name(foot), "white_bed");
        assert_eq!(data::state_property(foot, "part"), Some("foot"));
        assert_eq!(data::state_property(foot, "facing"), Some("south"));
        assert_eq!(data::block_name(head), "white_bed");
        assert_eq!(data::state_property(head, "part"), Some("head"));
        assert!(game.players.get(&uuid).unwrap().held_item().is_empty());
        assert_eq!(game.players.get(&uuid).unwrap().health, 20.0);

        // Using the bed in the Overworld sets the respawn point without exploding.
        game.handle_use_item_on(&uuid, &use_on(foot_pos, 1));
        assert_eq!(
            game.players.get(&uuid).unwrap().respawn_point,
            Some((ow, foot_pos))
        );
        assert_eq!(data::block_name(game.world.get_block(ow, foot_pos.x, foot_pos.y, foot_pos.z)), "white_bed");
        assert_eq!(game.players.get(&uuid).unwrap().health, 20.0);

        // Respawning after death places the player at the bed.
        assert!(game.damage_player(&uuid, 100.0, DamageKind::Generic));
        game.handle_respawn(&uuid);
        {
            let p = game.players.get(&uuid).unwrap();
            assert!(!p.dead);
            assert_eq!(p.dim, ow);
            assert!((p.x - 8.5).abs() < 0.01 && (p.z - 9.5).abs() < 0.01 && (p.y - -59.0).abs() < 0.01);
        }

        // Breaking one half removes the other half.
        game.set_block_and_broadcast(ow, head_pos, 0, None);
        assert_eq!(game.world.get_block(ow, foot_pos.x, foot_pos.y, foot_pos.z), 0);
        assert_eq!(game.world.get_block(ow, head_pos.x, head_pos.y, head_pos.z), 0);

        // Using a bed in the Nether detonates it: both halves vanish and the player is hurt.
        let nether = DimensionKind::Nether;
        let (nfoot, nhead) = bed_states("red_bed", "south");
        let nf = BlockPos::new(4, 33, 4);
        let nh = BlockPos::new(4, 33, 5);
        game.set_block_and_broadcast(nether, nf, nfoot, None);
        game.set_block_and_broadcast(nether, nh, nhead, None);
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.dim = nether;
            p.x = 11.5;
            p.y = 33.0;
            p.z = 4.5;
            p.health = 20.0;
            p.dead = false;
            p.last_damage = None;
            p.respawn_point = None;
        }
        set_held(&mut game, uuid, None, 0);
        game.handle_use_item_on(&uuid, &use_on(nf, 1));
        assert_eq!(data::block_name(game.world.get_block(nether, nf.x, nf.y, nf.z)), "air");
        assert_eq!(data::block_name(game.world.get_block(nether, nh.x, nh.y, nh.z)), "air");
        let p = game.players.get(&uuid).unwrap();
        assert!(p.health < 20.0 && p.health > 0.0, "bed explosion should hurt the nearby player, health={}", p.health);
        assert!(p.respawn_point.is_none());
        assert_eq!(
            data::block_name(game.world.get_block(nether, 4, 32, 4)),
            "air",
            "bed explosion should blast away the ground below"
        );
        assert!(
            has_fire_near(&mut game, nether, 4, 33, 4, 7),
            "a bed explosion in the nether should leave fire behind"
        );

        // Using a bed in the End also detonates it.
        let end = DimensionKind::End;
        let (efoot, ehead) = bed_states("blue_bed", "south");
        let ef = BlockPos::new(4, 64, 4);
        let eh = BlockPos::new(4, 64, 5);
        game.set_block_and_broadcast(end, ef, efoot, None);
        game.set_block_and_broadcast(end, eh, ehead, None);
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.dim = end;
            p.x = 11.5;
            p.y = 64.0;
            p.z = 4.5;
            p.health = 20.0;
            p.dead = false;
            p.last_damage = None;
            p.respawn_point = None;
        }
        game.handle_use_item_on(&uuid, &use_on(ef, 1));
        assert_eq!(data::block_name(game.world.get_block(end, ef.x, ef.y, ef.z)), "air");
        assert_eq!(data::block_name(game.world.get_block(end, eh.x, eh.y, eh.z)), "air");
        let p = game.players.get(&uuid).unwrap();
        assert!(p.health < 20.0 && p.health > 0.0, "End bed explosion should hurt the player, health={}", p.health);
        assert!(p.respawn_point.is_none());
        assert_eq!(
            data::block_name(game.world.get_block(end, 4, 63, 4)),
            "air",
            "End bed explosion should blast away the end stone platform"
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn respawn_anchor_charges_explodes_outside_nether_and_is_consumed_on_respawn() {
        let (server, dir, uuid) = test_game("anchor");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let anchor = data::default_state("respawn_anchor").unwrap();
        let apos = BlockPos::new(8, -60, 8);
        game.set_block_and_broadcast(ow, apos, anchor, None);
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 15.5;
            p.y = -60.0;
            p.z = 8.5;
            p.health = 20.0;
            p.dead = false;
            p.last_damage = None;
            p.respawn_point = None;
        }
        // Glowstone charges the anchor up to four charges.
        set_held(&mut game, uuid, Some("glowstone"), 2);
        game.handle_use_item_on(&uuid, &use_on(apos, 1));
        let s1 = game.world.get_block(ow, apos.x, apos.y, apos.z);
        assert_eq!(data::state_property(s1, "charges"), Some("1"));
        assert_eq!(game.players.get(&uuid).unwrap().held_item().count, 1);
        game.handle_use_item_on(&uuid, &use_on(apos, 1));
        let s2 = game.world.get_block(ow, apos.x, apos.y, apos.z);
        assert_eq!(data::state_property(s2, "charges"), Some("2"));
        assert!(game.players.get(&uuid).unwrap().held_item().is_empty());
        assert_eq!(game.players.get(&uuid).unwrap().health, 20.0, "charging must not explode");

        // Using a charged anchor in the Overworld detonates it.
        set_held(&mut game, uuid, None, 0);
        game.handle_use_item_on(&uuid, &use_on(apos, 1));
        assert_eq!(data::block_name(game.world.get_block(ow, apos.x, apos.y, apos.z)), "air");
        let p = game.players.get(&uuid).unwrap();
        assert!(p.health < 20.0 && p.health > 0.0, "anchor explosion should hurt the player, health={}", p.health);
        assert!(p.respawn_point.is_none());
        assert_eq!(
            data::block_name(game.world.get_block(ow, 8, -61, 8)),
            "air",
            "anchor explosion should blast away the ground below"
        );
        assert!(
            has_fire_near(&mut game, ow, 8, -60, 8, 7),
            "anchor explosion should leave fire behind"
        );

        // An uncharged anchor outside the Nether does nothing.
        let zero_pos = BlockPos::new(12, -60, 12);
        game.set_block_and_broadcast(ow, zero_pos, anchor, None);
        let health_before = game.players.get(&uuid).unwrap().health;
        game.handle_use_item_on(&uuid, &use_on(zero_pos, 1));
        assert_eq!(
            data::block_name(game.world.get_block(ow, zero_pos.x, zero_pos.y, zero_pos.z)),
            "respawn_anchor"
        );
        assert_eq!(game.players.get(&uuid).unwrap().health, health_before);

        // In the Nether, charging and using the anchor sets the spawn point without exploding.
        let nether = DimensionKind::Nether;
        let npos = BlockPos::new(4, 33, 4);
        game.set_block_and_broadcast(nether, npos, anchor, None);
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.dim = nether;
            p.x = 11.5;
            p.y = 33.0;
            p.z = 4.5;
            p.health = 20.0;
            p.dead = false;
            p.last_damage = None;
            p.respawn_point = None;
        }
        set_held(&mut game, uuid, Some("glowstone"), 1);
        game.handle_use_item_on(&uuid, &use_on(npos, 1));
        let ns = game.world.get_block(nether, npos.x, npos.y, npos.z);
        assert_eq!(data::state_property(ns, "charges"), Some("1"));
        assert!(game.players.get(&uuid).unwrap().held_item().is_empty());
        set_held(&mut game, uuid, None, 0);
        game.handle_use_item_on(&uuid, &use_on(npos, 1));
        let p = game.players.get(&uuid).unwrap();
        assert_eq!(p.respawn_point, Some((nether, npos)));
        assert_eq!(p.health, 20.0, "using an anchor in the nether must not explode");
        assert_eq!(data::state_property(game.world.get_block(nether, npos.x, npos.y, npos.z), "charges"), Some("1"));

        // Dying respawns on top of the anchor and consumes one charge.
        assert!(game.damage_player(&uuid, 100.0, DamageKind::Generic));
        assert!(game.players.get(&uuid).unwrap().dead);
        game.handle_respawn(&uuid);
        {
            let p = game.players.get(&uuid).unwrap();
            assert!(!p.dead);
            assert_eq!(p.dim, nether);
            assert!((p.x - 4.5).abs() < 0.01 && (p.z - 4.5).abs() < 0.01 && (p.y - 34.0).abs() < 0.01);
            assert_eq!(p.health, 20.0);
        }
        assert_eq!(
            data::state_property(game.world.get_block(nether, npos.x, npos.y, npos.z), "charges"),
            Some("0"),
            "respawning at an anchor consumes one charge"
        );

        // With no charges left, dying falls back to the world spawn and clears the point.
        assert!(game.damage_player(&uuid, 100.0, DamageKind::Generic));
        game.handle_respawn(&uuid);
        let (sx, sy, sz) = game.world.arrival_position(ow);
        let p = game.players.get(&uuid).unwrap();
        assert!(!p.dead);
        assert_eq!(p.dim, ow);
        assert!(p.respawn_point.is_none());
        assert!((p.x - sx).abs() < 0.01 && (p.y - sy).abs() < 0.01 && (p.z - sz).abs() < 0.01);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
