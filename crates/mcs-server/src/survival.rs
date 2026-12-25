//! Survival systems: hunger, saturation/exhaustion, natural regeneration, starvation,
//! food consumption (with special-effect foods), armor equipping and mining speed modifiers.

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_world::DimensionKind;
use uuid::Uuid;

use crate::effects;
use crate::game::{DamageKind, Game, GameMode, INVENTORY_SLOTS};
use crate::potions;

/// Exhaustion threshold at which one saturation/food point is consumed.
const EXHAUSTION_PER_POINT: f32 = 4.0;

/// Adds exhaustion to a player, capped like vanilla.
pub fn add_exhaustion(game: &mut Game, uuid: &Uuid, amount: f32) {
    if let Some(player) = game.players.get_mut(uuid) {
        player.exhaustion = (player.exhaustion + amount).clamp(0.0, 40.0);
    }
}

/// Mining speed multiplier from Haste and Mining Fatigue.
pub fn mining_speed_multiplier(game: &Game, uuid: &Uuid) -> f32 {
    let Some(player) = game.players.get(uuid) else {
        return 1.0;
    };
    let mut mult = 1.0f32;
    if let Some(amp) = effects::has_effect(player, effects::HASTE) {
        mult *= 1.0 + 0.2 * f32::from(amp + 1);
    }
    if let Some(amp) = effects::has_effect(player, effects::MINING_FATIGUE) {
        mult *= 0.3f32.powi(i32::from(amp + 1));
    }
    if let Some(amp) = effects::has_effect(player, effects::CONDUIT_POWER) {
        mult *= 1.0 + 0.2 * f32::from(amp + 1);
    }
    mult.max(0.0001)
}

fn send_health(player: &crate::game::Player) {
    player.send_cb(&cb::UpdateHealth {
        health: player.health,
        food: player.food,
        food_saturation: player.food_saturation,
    });
}

/// Runs one tick of hunger, natural regeneration and starvation for every player.
pub fn tick_survival(game: &mut Game) {
    let uuids: Vec<Uuid> = game.players.keys().copied().collect();
    for uuid in uuids {
        let Some((dead, game_mode, difficulty, old_food, old_sat, old_health, mut exhaustion, mut saturation, mut food, mut food_tick, mut health)) =
            game.players.get(&uuid).map(|p| {
                (
                    p.dead,
                    p.game_mode,
                    game.difficulty,
                    p.food,
                    p.food_saturation,
                    p.health,
                    p.exhaustion,
                    p.food_saturation,
                    p.food,
                    p.food_tick,
                    p.health,
                )
            })
        else {
            continue;
        };
        if dead || game_mode == GameMode::Creative.as_i32() || game_mode == GameMode::Spectator.as_i32() {
            continue;
        }
        // Hunger effect slowly adds exhaustion.
        if let Some(player) = game.players.get(&uuid) {
            if let Some(amp) = effects::has_effect(player, effects::HUNGER) {
                exhaustion += 0.005 * f32::from(amp + 1);
            }
        }
        while exhaustion >= EXHAUSTION_PER_POINT {
            exhaustion -= EXHAUSTION_PER_POINT;
            if saturation > 0.0 {
                saturation = (saturation - 1.0).max(0.0);
            } else if food > 0 {
                food -= 1;
                if food == 0 {
                    saturation = 0.0;
                }
            }
        }
        let mut healed = false;
        let mut starve = false;
        if food >= 18 && health < 20.0 {
            food_tick = food_tick.saturating_add(1);
            let fast = saturation > 0.0 && food >= 20;
            let interval = if fast { 10 } else { 80 };
            if food_tick >= interval {
                food_tick = 0;
                health = (health + 1.0).min(20.0);
                healed = true;
                exhaustion += if fast { 1.5 } else { 6.0 };
            }
        } else if food == 0 && difficulty >= 1 {
            food_tick = food_tick.saturating_add(1);
            if food_tick >= 80 {
                food_tick = 0;
                starve = true;
            }
        } else {
            food_tick = 0;
        }
        if let Some(player) = game.players.get_mut(&uuid) {
            player.exhaustion = exhaustion.clamp(0.0, 40.0);
            player.food_saturation = saturation;
            player.food = food;
            player.food_tick = food_tick;
            player.health = health;
            if food != old_food || (saturation - old_sat).abs() > 1e-6 || healed || health != old_health {
                send_health(player);
            }
        }
        let _ = (old_food, old_sat, old_health);
        if starve {
            let damage = if difficulty >= 3 { 2.0 } else { 1.0 };
            game.damage_player(&uuid, damage, DamageKind::Starve);
        }
    }
}

/// Adds food and saturation, clamping saturation to the new food level.
fn apply_food(player: &mut crate::game::Player, points: i32, saturation: f32) {
    player.food = (player.food + points).clamp(0, 20);
    player.food_saturation = (player.food_saturation + saturation)
        .clamp(0.0, player.food as f32)
        .max(0.0);
}

fn always_edible(name: &str) -> bool {
    matches!(
        name,
        "golden_apple"
            | "enchanted_golden_apple"
            | "milk_bucket"
            | "honey_bottle"
            | "chorus_fruit"
            | "suspicious_stew"
    )
}

/// Handles right-clicking with a food, milk, honey, chorus fruit or suspicious stew.
/// Returns `true` when the item was consumed.
pub fn use_held_consumable(game: &mut Game, uuid: &Uuid) -> bool {
    let Some((stack, game_mode, x, y, z, dead)) = game.players.get(uuid).map(|p| {
        (
            p.held_item(),
            p.game_mode,
            p.x,
            p.y,
            p.z,
            p.dead,
        )
    }) else {
        return false;
    };
    if dead || stack.is_empty() {
        return false;
    }
    let Some(name) = data::item_name(stack.item_id) else {
        return false;
    };
    let is_food = data::food_stats(stack.item_id).is_some() && !name.ends_with("_bucket");
    let special_drink = matches!(name, "milk_bucket" | "honey_bottle");
    if !is_food && !special_drink {
        return false;
    }
    let creative = game_mode == GameMode::Creative.as_i32();
    let can_eat = creative
        || always_edible(name)
        || game.players.get(uuid).is_some_and(|p| p.food < 20);
    if !can_eat {
        return false;
    }
    // Apply hunger/saturation and special effects.
    if let Some(&(points, saturation)) = data::food_stats(stack.item_id).as_ref() {
        if let Some(player) = game.players.get_mut(uuid) {
            apply_food(player, points, saturation);
            player.exhaustion = (player.exhaustion + 0.1).min(40.0);
            send_health(player);
        }
    }
    match name {
        "milk_bucket" => {
            effects::clear_effects(game, uuid);
        }
        "honey_bottle" => {
            effects::remove_effect(game, uuid, effects::POISON);
        }
        "golden_apple" => {
            effects::apply_effect(game, uuid, effects::REGENERATION, 1, 100, false);
            effects::apply_effect(game, uuid, effects::ABSORPTION, 0, 2400, false);
            effects::apply_effect(game, uuid, effects::FIRE_RESISTANCE, 0, 6000, false);
            effects::apply_effect(game, uuid, effects::RESISTANCE, 0, 6000, false);
        }
        "enchanted_golden_apple" => {
            effects::apply_effect(game, uuid, effects::REGENERATION, 2, 400, false);
            effects::apply_effect(game, uuid, effects::ABSORPTION, 3, 2400, false);
            effects::apply_effect(game, uuid, effects::FIRE_RESISTANCE, 0, 6000, false);
            effects::apply_effect(game, uuid, effects::RESISTANCE, 0, 6000, false);
        }
        "spider_eye" | "poisonous_potato" => {
            effects::apply_effect(game, uuid, effects::POISON, 0, 100, false);
        }
        "rotten_flesh" => {
            effects::apply_effect(game, uuid, effects::HUNGER, 0, 600, false);
        }
        "raw_chicken" => {
            effects::apply_effect(game, uuid, effects::HUNGER, 0, 600, false);
        }
        "pufferfish" => {
            effects::apply_effect(game, uuid, effects::POISON, 1, 1200, false);
            effects::apply_effect(game, uuid, effects::HUNGER, 2, 300, false);
            effects::apply_effect(game, uuid, effects::NAUSEA, 1, 300, false);
        }
        "chorus_fruit" => {
            if let Some((dim, base_x, base_z, base_y)) = game.players.get(uuid).map(|p| {
                (
                    p.dim,
                    p.x.floor() as i32,
                    p.z.floor() as i32,
                    p.y.floor() as i32,
                )
            }) {
                let mut target = None;
                for _ in 0..16 {
                    let dx = rand::random::<i32>().rem_euclid(33) - 16;
                    let dz = rand::random::<i32>().rem_euclid(33) - 16;
                    if dx * dx + dz * dz > 256 {
                        continue;
                    }
                    let tx = base_x + dx;
                    let tz = base_z + dz;
                    if let Some(ty) = find_safe_y(game, dim, tx, tz, base_y) {
                        target = Some((tx, ty, tz));
                        break;
                    }
                }
                if let Some((tx, ty, tz)) = target {
                    game.teleport_player(
                        uuid,
                        f64::from(tx) + 0.5,
                        f64::from(ty),
                        f64::from(tz) + 0.5,
                    );
                }
            }
        }
        "suspicious_stew" => {
            let roll = rand::random::<u8>() % 4;
            let (id, amp, dur) = match roll {
                0 => (effects::NIGHT_VISION, 0, 100),
                1 => (effects::JUMP_BOOST, 0, 120),
                2 => (effects::REGENERATION, 0, 140),
                _ => (effects::POISON, 0, 200),
            };
            effects::apply_effect(game, uuid, id, amp, dur, false);
        }
        _ => {}
    }
    let leftover = match name {
        "mushroom_stew" | "rabbit_stew" | "beetroot_soup" | "suspicious_stew" => {
            data::item_id("bowl").unwrap_or(0)
        }
        "honey_bottle" => data::item_id("glass_bottle").unwrap_or(0),
        "milk_bucket" => data::item_id("bucket").unwrap_or(0),
        _ => 0,
    };
    if let Some(sound) = data::sound_id("entity.generic.eat") {
        game.broadcast_sound_at(sound, 7, x, y + 1.0, z, 0.5, 1.0);
    }
    potions::replace_held_after_consume(game, uuid, game_mode, leftover);
    true
}

fn find_safe_y(game: &mut Game, dim: DimensionKind, x: i32, z: i32, around: i32) -> Option<i32> {
    let info = game.world.info(dim).clone();
    for delta in 0..=24 {
        for y in [around + delta, around - delta] {
            if y <= info.min_y || y >= info.max_y() {
                continue;
            }
            let below = game.world.get_block(dim, x, y - 1, z);
            let feet = game.world.get_block(dim, x, y, z);
            let head = game.world.get_block(dim, x, y + 1, z);
            if !data::is_solid(below) || data::is_liquid(below) {
                continue;
            }
            if data::is_solid(feet) || data::is_solid(head) || data::is_liquid(feet) || data::is_liquid(head) {
                continue;
            }
            return Some(y);
        }
    }
    None
}

/// Right-clicks an armor piece: swaps it into the matching armor slot.
pub fn try_equip_armor(game: &mut Game, uuid: &Uuid) -> bool {
    let Some((stack, dead)) = game.players.get(uuid).map(|p| (p.held_item(), p.dead)) else {
        return false;
    };
    if dead || stack.is_empty() {
        return false;
    }
    let Some(slot_index) = data::armor_slot(stack.item_id) else {
        return false;
    };
    let target_slot = 5 + slot_index;
    let (equipped, window_open) = {
        let Some(player) = game.players.get_mut(uuid) else {
            return false;
        };
        let held_slot =
            (36 + player.held_slot).clamp(0, INVENTORY_SLOTS as i32 - 1) as usize;
        let old = player.inventory[target_slot].clone();
        player.inventory[target_slot] = player.inventory[held_slot].clone();
        player.inventory[held_slot] = old;
        let held_item = player.inventory[held_slot].clone();
        let equipped_item = player.inventory[target_slot].clone();
        player.send_cb(&cb::SetPlayerInventory {
            slot: held_slot as i32,
            item: held_item,
        });
        player.send_cb(&cb::SetPlayerInventory {
            slot: target_slot as i32,
            item: equipped_item,
        });
        (true, player.open_window.is_some())
    };
    if window_open {
        game.send_window_content(uuid);
    }
    let _ = equipped;
    if let Some(sound) = data::sound_id("item.armor.equip_generic") {
        if let Some(p) = game.players.get(uuid) {
            game.broadcast_sound_at(sound, 7, p.x, p.y + 1.0, p.z, 0.8, 1.0);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::game::{CancelToken, NewPlayer, Server};
    use mcs_protocol::packet::play::sb::ItemStack;
    use mcs_protocol::packet::ClientSettings;
    use mcs_protocol::BlockPos;
    use std::sync::Arc;

    fn test_game(tag: &str) -> (Arc<Server>, std::path::PathBuf, Uuid) {
        let dir = std::env::temp_dir().join(format!("mcsrust-survival-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        config.difficulty = 2;
        let server = Server::new(config).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Survivor");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            NewPlayer {
                uuid,
                name: "Survivor".into(),
                tx,
                cancel: CancelToken::new(),
                settings: ClientSettings::default(),
            },
        )
        .unwrap();
        game.players.get_mut(&uuid).unwrap().game_mode = 0;
        drop(game);
        (server, dir, uuid)
    }

    fn hold(game: &mut Game, uuid: Uuid, name: &str, count: i32) {
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory[36] = ItemStack::new(data::item_id(name).unwrap(), count);
        player.held_slot = 0;
    }

    #[test]
    fn eating_food_specials_leftovers_and_effects() {
        let (server, dir, uuid) = test_game("food");
        let mut game = server.game.lock().unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.food = 10;
            p.food_saturation = 0.0;
        }
        hold(&mut game, uuid, "bread", 2);
        assert!(use_held_consumable(&mut game, &uuid));
        let p = game.players.get(&uuid).unwrap();
        assert_eq!(p.food, 15);
        assert!(p.food_saturation > 5.0);
        assert_eq!(p.inventory[36].count, 1);

        // Golden apple is edible at full hunger, grants absorption/regeneration/resistance.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.food = 20;
            p.last_damage = None;
        }
        hold(&mut game, uuid, "golden_apple", 1);
        assert!(use_held_consumable(&mut game, &uuid));
        let p = game.players.get(&uuid).unwrap();
        assert!(effects::has_effect(p, effects::ABSORPTION).is_some());
        assert!(effects::has_effect(p, effects::REGENERATION).is_some());
        assert!(effects::has_effect(p, effects::RESISTANCE).is_some());
        assert!(p.absorption >= 4.0);

        // Milk clears all effects and leaves a bucket.
        hold(&mut game, uuid, "milk_bucket", 1);
        assert!(use_held_consumable(&mut game, &uuid));
        let p = game.players.get(&uuid).unwrap();
        assert!(p.effects.is_empty());
        assert_eq!(data::item_name(p.held_item().item_id), Some("bucket"));

        // Stew leaves a bowl.
        hold(&mut game, uuid, "mushroom_stew", 1);
        game.players.get_mut(&uuid).unwrap().food = 10;
        assert!(use_held_consumable(&mut game, &uuid));
        assert_eq!(
            data::item_name(game.players.get(&uuid).unwrap().held_item().item_id),
            Some("bowl")
        );

        // Normal food is refused when full, special food is not.
        hold(&mut game, uuid, "bread", 1);
        game.players.get_mut(&uuid).unwrap().food = 20;
        assert!(!use_held_consumable(&mut game, &uuid));
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exhaustion_regeneration_starvation_and_absorption() {
        let (server, dir, uuid) = test_game("hunger");
        let mut game = server.game.lock().unwrap();
        // Exhaustion consumes saturation first, then food.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.food = 20;
            p.food_saturation = 1.0;
            p.exhaustion = 8.5;
        }
        tick_survival(&mut game);
        let p = game.players.get(&uuid).unwrap();
        assert_eq!(p.food, 19, "exhaustion beyond saturation should consume food");
        assert!(p.food_saturation < 1.0);

        // Natural regeneration heals below full health when food >= 18.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 10.0;
            p.food = 18;
            p.food_saturation = 0.0;
            p.food_tick = 0;
            p.last_damage = None;
        }
        for _ in 0..80 {
            tick_survival(&mut game);
        }
        assert!(game.players.get(&uuid).unwrap().health > 10.0);

        // Starvation damages at food 0 on normal difficulty.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 20.0;
            p.food = 0;
            p.food_saturation = 0.0;
            p.food_tick = 0;
            p.last_damage = None;
        }
        for _ in 0..80 {
            tick_survival(&mut game);
        }
        assert!(game.players.get(&uuid).unwrap().health < 20.0);

        // Absorption buffer takes damage before health.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 20.0;
            p.food = 20;
            p.absorption = 4.0;
            p.last_damage = None;
        }
        assert!(game.damage_player(&uuid, 3.0, DamageKind::Mob("Zombie".into())));
        let p = game.players.get(&uuid).unwrap();
        assert!(p.health > 19.9, "absorption should absorb the hit");
        assert!((p.absorption - 1.0).abs() < 0.01);
        p_set_last_damage_none(&mut game, uuid);
        assert!(game.damage_player(&uuid, 3.0, DamageKind::Mob("Zombie".into())));
        let p = game.players.get(&uuid).unwrap();
        assert!(p.absorption <= 0.01);
        assert!(p.health < 19.9);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn p_set_last_damage_none(game: &mut Game, uuid: Uuid) {
        game.players.get_mut(&uuid).unwrap().last_damage = None;
    }

    #[test]
    fn armor_reduces_damage_wears_and_equips() {
        let (server, dir, uuid) = test_game("armor");
        let mut game = server.game.lock().unwrap();
        // Equipping via right-click moves armor into the right slot.
        hold(&mut game, uuid, "diamond_chestplate", 1);
        assert!(try_equip_armor(&mut game, &uuid));
        let p = game.players.get(&uuid).unwrap();
        assert_eq!(
            data::item_name(p.inventory[6].item_id),
            Some("diamond_chestplate")
        );
        assert!(p.held_item().is_empty());

        // Full diamond armor reduces a 10-damage hit.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.inventory[5] = ItemStack::new(data::item_id("diamond_helmet").unwrap(), 1);
            p.inventory[7] = ItemStack::new(data::item_id("diamond_leggings").unwrap(), 1);
            p.inventory[8] = ItemStack::new(data::item_id("diamond_boots").unwrap(), 1);
            p.health = 20.0;
            p.last_damage = None;
        }
        assert!(game.damage_player(&uuid, 10.0, DamageKind::Mob("Zombie".into())));
        let p = game.players.get(&uuid).unwrap();
        assert!(p.health > 15.0, "armor should reduce damage, health={}", p.health);
        assert!(p.inventory[6].damage >= 1, "armor should take durability damage");
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fire_lava_damage_and_mining_effects() {
        let (server, dir, uuid) = test_game("environment");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        // Standing in fire burns over time.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.health = 20.0;
            p.last_damage = None;
        }
        let pos = BlockPos::new(0, -60, 0);
        game.set_block_and_broadcast(ow, pos, data::default_state("fire").unwrap(), None);
        game.tick = 20;
        crate::fluids::tick_water_entities(&mut game);
        assert!(game.players.get(&uuid).unwrap().health < 20.0, "fire should damage the player");
        // Fire resistance blocks burn damage.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 20.0;
            p.last_damage = None;
            p.burn_ticks = 0;
        }
        effects::apply_effect(&mut game, &uuid, effects::FIRE_RESISTANCE, 0, 200, false);
        game.tick = 40;
        crate::fluids::tick_water_entities(&mut game);
        assert_eq!(game.players.get(&uuid).unwrap().health, 20.0);

        // Lava deals 4 damage every 10 ticks.
        game.set_block_and_broadcast(ow, pos, 0, None);
        game.set_block_and_broadcast(ow, pos, data::default_state("lava").unwrap(), None);
        effects::clear_effects(&mut game, &uuid);
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 20.0;
            p.last_damage = None;
        }
        game.tick = 50;
        crate::fluids::tick_water_entities(&mut game);
        assert!((game.players.get(&uuid).unwrap().health - 16.0).abs() < 0.01);

        // Haste speeds mining, mining fatigue slows it down.
        let base = mining_speed_multiplier(&game, &uuid);
        effects::apply_effect(&mut game, &uuid, effects::HASTE, 1, 100, false);
        assert!(mining_speed_multiplier(&game, &uuid) > base);
        effects::remove_effect(&mut game, &uuid, effects::HASTE);
        effects::apply_effect(&mut game, &uuid, effects::MINING_FATIGUE, 0, 100, false);
        assert!(mining_speed_multiplier(&game, &uuid) < base);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
