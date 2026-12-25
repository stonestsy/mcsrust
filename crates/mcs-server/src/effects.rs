//! Experience, status effects and their tick/packet handling.

use mcs_protocol::packet::play::cb;
use uuid::Uuid;
use serde::{Deserialize, Serialize};

use crate::game::{DamageKind, Game, GameMode, Player};

pub const SPEED: u8 = 0;
pub const SLOWNESS: u8 = 1;
pub const HASTE: u8 = 2;
pub const MINING_FATIGUE: u8 = 3;
pub const STRENGTH: u8 = 4;
pub const INSTANT_HEALTH: u8 = 5;
pub const INSTANT_DAMAGE: u8 = 6;
pub const JUMP_BOOST: u8 = 7;
pub const NAUSEA: u8 = 8;
pub const REGENERATION: u8 = 9;
pub const RESISTANCE: u8 = 10;
pub const FIRE_RESISTANCE: u8 = 11;
pub const WATER_BREATHING: u8 = 12;
pub const INVISIBILITY: u8 = 13;
pub const BLINDNESS: u8 = 14;
pub const NIGHT_VISION: u8 = 15;
pub const HUNGER: u8 = 16;
pub const WEAKNESS: u8 = 17;
pub const POISON: u8 = 18;
pub const WITHER: u8 = 19;
pub const HEALTH_BOOST: u8 = 20;
pub const ABSORPTION: u8 = 21;
pub const SATURATION: u8 = 22;
pub const GLOWING: u8 = 23;
pub const LEVITATION: u8 = 24;
pub const LUCK: u8 = 25;
pub const UNLUCK: u8 = 26;
pub const SLOW_FALLING: u8 = 27;
pub const CONDUIT_POWER: u8 = 28;
pub const DOLPHINS_GRACE: u8 = 29;
pub const BAD_OMEN: u8 = 30;
pub const HERO_OF_THE_VILLAGE: u8 = 31;
pub const DARKNESS: u8 = 32;
pub const TRIAL_OMEN: u8 = 33;
pub const RAID_OMEN: u8 = 34;
pub const WIND_CHARGED: u8 = 35;
pub const WEAVING: u8 = 36;
pub const OOZING: u8 = 37;
pub const INFESTED: u8 = 38;

/// An active status effect on a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveEffect {
    pub id: u8,
    pub amplifier: u8,
    pub duration: i32,
    #[serde(default)]
    pub ambient: bool,
    #[serde(default = "default_true")]
    pub show_particles: bool,
    #[serde(default = "default_true")]
    pub show_icon: bool,
}

fn default_true() -> bool {
    true
}

/// Experience required to reach `level` from level 0.
pub fn total_experience_for_level(level: i32) -> i32 {
    let mut total = 0i32;
    let mut l = 0i32;
    while l < level.max(0) {
        let step = if l < 16 {
            2 * l + 7
        } else if l < 31 {
            5 * l - 38
        } else {
            9 * l - 158
        };
        total = total.saturating_add(step);
        l += 1;
    }
    total
}

/// Recomputes level and progress bar from the total experience points.
pub fn refresh_xp_level(player: &mut Player) {
    let total = player.experience_total.max(0);
    let mut level = 0i32;
    let mut remaining = total;
    loop {
        let step = if level < 16 {
            2 * level + 7
        } else if level < 31 {
            5 * level - 38
        } else {
            9 * level - 158
        };
        if remaining < step || level >= 21863 {
            break;
        }
        remaining -= step;
        level += 1;
    }
    let step = if level < 16 {
        2 * level + 7
    } else if level < 31 {
        5 * level - 38
    } else {
        9 * level - 158
    };
    player.experience_level = level;
    player.experience_progress = if step > 0 {
        (remaining as f32 / step as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
}

pub fn effect_name(id: u8) -> String {
    format!("effect_{id}")
}

/// Looks up an effect id by registry-style name (snake_case or display name).
pub fn effect_id_by_name(name: &str) -> Option<u8> {
    let key = name.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    let id = match key.as_str() {
        "speed" => SPEED,
        "slowness" => SLOWNESS,
        "haste" | "faster_mining" => HASTE,
        "mining_fatigue" | "slower_mining" => MINING_FATIGUE,
        "strength" | "increase_damage" => STRENGTH,
        "instant_health" | "heal" => INSTANT_HEALTH,
        "instant_damage" | "harm" => INSTANT_DAMAGE,
        "jump_boost" | "jump" => JUMP_BOOST,
        "nausea" | "confusion" => NAUSEA,
        "regeneration" => REGENERATION,
        "resistance" | "damage_resistance" => RESISTANCE,
        "fire_resistance" => FIRE_RESISTANCE,
        "water_breathing" => WATER_BREATHING,
        "invisibility" => INVISIBILITY,
        "blindness" => BLINDNESS,
        "night_vision" => NIGHT_VISION,
        "hunger" => HUNGER,
        "weakness" => WEAKNESS,
        "poison" => POISON,
        "wither" => WITHER,
        "health_boost" => HEALTH_BOOST,
        "absorption" => ABSORPTION,
        "saturation" => SATURATION,
        "glowing" => GLOWING,
        "levitation" => LEVITATION,
        "luck" => LUCK,
        "unluck" | "bad_luck" => UNLUCK,
        "slow_falling" => SLOW_FALLING,
        "conduit_power" => CONDUIT_POWER,
        "dolphins_grace" => DOLPHINS_GRACE,
        "bad_omen" => BAD_OMEN,
        "hero_of_the_village" | "village_hero" => HERO_OF_THE_VILLAGE,
        "darkness" => DARKNESS,
        "trial_omen" => TRIAL_OMEN,
        "raid_omen" => RAID_OMEN,
        "wind_charged" => WIND_CHARGED,
        "weaving" => WEAVING,
        "oozing" => OOZING,
        "infested" => INFESTED,
        _ => return key.parse::<u8>().ok().filter(|id| *id < 40),
    };
    Some(id)
}

pub fn has_effect(player: &Player, id: u8) -> Option<u8> {
    player
        .effects
        .iter()
        .find(|e| e.id == id)
        .map(|e| e.amplifier)
}

fn effect_flags(effect: &ActiveEffect) -> u8 {
    let mut flags = 0u8;
    if effect.ambient {
        flags |= 0x01;
    }
    if effect.show_particles {
        flags |= 0x02;
    }
    if effect.show_icon {
        flags |= 0x04;
    }
    flags
}

fn send_effect_packet(game: &Game, player: &Player, effect: &ActiveEffect) {
    if !player.loaded {
        // The join bundle sends the full effect list once the player is registered.
    }
    player.send_cb(&cb::UpdateMobEffect {
        entity_id: player.entity_id,
        effect_id: i32::from(effect.id),
        amplifier: i32::from(effect.amplifier),
        duration: effect.duration,
        flags: effect_flags(effect),
    });
    let _ = game;
}

/// Applies (or refreshes) a status effect on a player, handling instant effects immediately.
pub fn apply_effect(
    game: &mut Game,
    uuid: &Uuid,
    id: u8,
    amplifier: u8,
    duration: i32,
    ambient: bool,
) {
    let Some((dead, game_mode, entity_id)) = game
        .players
        .get(uuid)
        .map(|p| (p.dead, p.game_mode, p.entity_id))
    else {
        return;
    };
    if dead || game_mode == GameMode::Spectator.as_i32() {
        return;
    }
    match id {
        INSTANT_HEALTH => {
            let heal = 4.0 * ((1u32 << u32::from(amplifier.min(4))) as f32);
            if let Some(player) = game.players.get_mut(uuid) {
                player.health = (player.health + heal).min(20.0);
            }
            game.send_cb_to(
                uuid,
                &cb::UpdateHealth {
                    health: game.players.get(uuid).map_or(20.0, |p| p.health),
                    food: game.players.get(uuid).map_or(20, |p| p.food),
                    food_saturation: game.players.get(uuid).map_or(5.0, |p| p.food_saturation),
                },
            );
            return;
        }
        INSTANT_DAMAGE => {
            let dmg = 6.0 * ((1u32 << u32::from(amplifier.min(4))) as f32);
            game.damage_player(uuid, dmg, DamageKind::Magic);
            return;
        }
        SATURATION => {
            if let Some(player) = game.players.get_mut(uuid) {
                player.food = 20;
                player.food_saturation = 20.0;
            }
            game.send_cb_to(
                uuid,
                &cb::UpdateHealth {
                    health: game.players.get(uuid).map_or(20.0, |p| p.health),
                    food: 20,
                    food_saturation: 20.0,
                },
            );
            return;
        }
        ABSORPTION => {
            let bonus = 4.0 * ((1u32 << u32::from(amplifier.min(4))) as f32);
            if let Some(player) = game.players.get_mut(uuid) {
                player.absorption = player.absorption.max(bonus);
            }
        }
        _ => {}
    }
    if duration <= 0 {
        return;
    }
    let effect = ActiveEffect {
        id,
        amplifier: amplifier.min(255),
        duration,
        ambient,
        show_particles: true,
        show_icon: true,
    };
    let Some(player) = game.players.get_mut(uuid) else {
        return;
    };
    if let Some(existing) = player.effects.iter_mut().find(|e| e.id == id) {
        if existing.amplifier > effect.amplifier
            || (existing.amplifier == effect.amplifier && existing.duration >= effect.duration)
        {
            return;
        }
        *existing = effect;
    } else {
        player.effects.push(effect);
    }
    let packet = cb::UpdateMobEffect {
        entity_id,
        effect_id: i32::from(effect.id),
        amplifier: i32::from(effect.amplifier),
        duration: effect.duration,
        flags: effect_flags(&effect),
    };
    player.send_cb(&packet);
}

/// Removes an effect and notifies the client.
pub fn remove_effect(game: &mut Game, uuid: &Uuid, id: u8) {
    let Some(player) = game.players.get_mut(uuid) else {
        return;
    };
    let before = player.effects.len();
    player.effects.retain(|e| e.id != id);
    if player.effects.len() != before {
        player.send_cb(&cb::RemoveMobEffect {
            entity_id: player.entity_id,
            effect_id: i32::from(id),
        });
    }
}

pub fn clear_effects(game: &mut Game, uuid: &Uuid) {
    let Some(player) = game.players.get_mut(uuid) else {
        return;
    };
    let removed: Vec<u8> = player.effects.iter().map(|e| e.id).collect();
    player.effects.clear();
    for id in removed {
        player.send_cb(&cb::RemoveMobEffect {
            entity_id: player.entity_id,
            effect_id: i32::from(id),
        });
    }
}

/// Sends all active effects to a player (used after join and respawn).
pub fn send_all_effects(game: &Game, uuid: &Uuid) {
    let Some(player) = game.players.get(uuid) else {
        return;
    };
    for effect in &player.effects {
        send_effect_packet(game, player, effect);
    }
}

/// Ticks all active effects: countdown, expiry, regeneration/poison/wither pulses.
pub fn tick_effects(game: &mut Game) {
    let uuids: Vec<Uuid> = game.players.keys().copied().collect();
    for uuid in uuids {
        let Some((dead, game_mode, mut effects)) = game
            .players
            .get(&uuid)
            .map(|p| (p.dead, p.game_mode, p.effects.clone()))
        else {
            continue;
        };
        if effects.is_empty() {
            continue;
        }
        let mut removed = Vec::new();
        let mut heal = 0.0f32;
        let mut poison = 0.0f32;
        let mut wither = 0.0f32;
        for effect in effects.iter_mut() {
            let remaining = effect.duration;
            if !dead && game_mode != GameMode::Creative.as_i32() && game_mode != GameMode::Spectator.as_i32() {
                match effect.id {
                    REGENERATION => {
                        let interval = (50i32 >> effect.amplifier.min(5)).max(1);
                        if remaining > 0 && remaining % interval == 0 {
                            heal += 1.0;
                        }
                    }
                    POISON => {
                        let interval = (25i32 >> effect.amplifier.min(5)).max(1);
                        if remaining > 0 && remaining % interval == 0 {
                            poison += 1.0;
                        }
                    }
                    WITHER => {
                        let interval = (40i32 >> effect.amplifier.min(5)).max(1);
                        if remaining > 0 && remaining % interval == 0 {
                            wither += 1.0;
                        }
                    }
                    _ => {}
                }
            }
            effect.duration -= 1;
            if effect.duration <= 0 {
                removed.push(effect.id);
            }
        }
        effects.retain(|e| e.duration > 0);
        if let Some(player) = game.players.get_mut(&uuid) {
            player.effects = effects;
        }
        for id in removed {
            if id == ABSORPTION {
                if let Some(player) = game.players.get_mut(&uuid) {
                    player.absorption = 0.0;
                }
            }
            if let Some(player) = game.players.get_mut(&uuid) {
                player.send_cb(&cb::RemoveMobEffect {
                    entity_id: player.entity_id,
                    effect_id: i32::from(id),
                });
            }
        }
        if heal > 0.0 && !dead {
            if let Some(player) = game.players.get_mut(&uuid) {
                player.health = (player.health + heal).min(20.0);
            }
            let (health, food, saturation) = game
                .players
                .get(&uuid)
                .map_or((20.0, 20, 5.0), |p| (p.health, p.food, p.food_saturation));
            game.send_cb_to(
                &uuid,
                &cb::UpdateHealth {
                    health,
                    food,
                    food_saturation: saturation,
                },
            );
        }
        if wither > 0.0 && !dead {
            game.damage_player(&uuid, wither, DamageKind::Wither);
        }
        if poison > 0.0 && !dead {
            // Poison never kills: it only reduces health down to 1.
            let (health, last_damage) = game
                .players
                .get(&uuid)
                .map_or((20.0, None), |p| (p.health, p.last_damage));
            let can_damage = last_damage.map_or(true, |t| t.elapsed().as_millis() >= 400);
            if can_damage && health > 1.0 {
                let amount = poison.min(health - 1.0).max(0.0);
                game.damage_player(&uuid, amount, DamageKind::Poison);
            }
        }
    }
}

impl Game {
    /// Sends the player's current experience bar/level/total.
    pub fn send_experience(&self, uuid: &Uuid) {
        let Some(player) = self.players.get(uuid) else {
            return;
        };
        player.send_cb(&cb::SetExperience {
            bar: player.experience_progress,
            level: player.experience_level,
            total: player.experience_total,
        });
    }

    /// Adds experience points to a player and updates level/progress.
    pub fn add_experience(&mut self, uuid: &Uuid, amount: i32) {
        if amount <= 0 {
            return;
        }
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        add_player_experience(player, amount);
    }

    /// Sets total experience points directly.
    pub fn set_experience_total(&mut self, uuid: &Uuid, total: i32) {
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        player.experience_total = total.max(0);
        refresh_xp_level(player);
        let packet = cb::SetExperience {
            bar: player.experience_progress,
            level: player.experience_level,
            total: player.experience_total,
        };
        player.send_cb(&packet);
    }

    /// Consumes experience levels (anvil work). Returns false when the player lacks levels.
    pub fn consume_experience_levels(&mut self, uuid: &Uuid, levels: i32) -> bool {
        if levels <= 0 {
            return true;
        }
        let Some(player) = self.players.get_mut(uuid) else {
            return false;
        };
        consume_player_levels(player, levels)
    }
}

/// Adds experience to an owned [`Player`] and syncs the client bar.
pub fn add_player_experience(player: &mut Player, amount: i32) {
    if amount <= 0 {
        return;
    }
    player.experience_total = player.experience_total.saturating_add(amount);
    refresh_xp_level(player);
    player.send_cb(&cb::SetExperience {
        bar: player.experience_progress,
        level: player.experience_level,
        total: player.experience_total,
    });
}

/// Consumes levels on an owned [`Player`] (also used while the player is temporarily
/// removed from the map during container clicks).
pub fn consume_player_levels(player: &mut Player, levels: i32) -> bool {
    if levels <= 0 {
        return true;
    }
    if player.game_mode == GameMode::Creative.as_i32() {
        return true;
    }
    if player.experience_level < levels {
        return false;
    }
    let new_level = player.experience_level - levels;
    player.experience_total = total_experience_for_level(new_level);
    refresh_xp_level(player);
    player.send_cb(&cb::SetExperience {
        bar: player.experience_progress,
        level: player.experience_level,
        total: player.experience_total,
    });
    true
}
