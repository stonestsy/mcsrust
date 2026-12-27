//! Potion definitions (custom `potion_contents` effects), drinking, splash application and
//! glass-bottle leftovers.

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::{ItemStack, UseItem};
use uuid::Uuid;

use crate::effects;
use crate::game::{Game, GameMode};

/// One potion definition: display name, RGB color and `(effect_id, amplifier, duration_ticks)`.
#[derive(Debug, Clone, Copy)]
pub struct PotionDef {
    pub name: &'static str,
    pub display: &'static str,
    pub color: i32,
    pub effects: &'static [(i32, i32, i32)],
}

const REGEN: &[(i32, i32, i32)] = &[(effects::REGENERATION as i32, 0, 900)];
const REGEN_LONG: &[(i32, i32, i32)] = &[(effects::REGENERATION as i32, 0, 1800)];
const REGEN_STRONG: &[(i32, i32, i32)] = &[(effects::REGENERATION as i32, 1, 450)];
const SWIFT: &[(i32, i32, i32)] = &[(effects::SPEED as i32, 0, 3600)];
const SWIFT_LONG: &[(i32, i32, i32)] = &[(effects::SPEED as i32, 0, 9600)];
const SWIFT_STRONG: &[(i32, i32, i32)] = &[(effects::SPEED as i32, 1, 1800)];
const SLOW: &[(i32, i32, i32)] = &[(effects::SLOWNESS as i32, 0, 1800)];
const SLOW_LONG: &[(i32, i32, i32)] = &[(effects::SLOWNESS as i32, 0, 4800)];
const SLOW_STRONG: &[(i32, i32, i32)] = &[(effects::SLOWNESS as i32, 3, 1800)];
const STRENGTH: &[(i32, i32, i32)] = &[(effects::STRENGTH as i32, 0, 3600)];
const STRENGTH_LONG: &[(i32, i32, i32)] = &[(effects::STRENGTH as i32, 0, 9600)];
const STRENGTH_STRONG: &[(i32, i32, i32)] = &[(effects::STRENGTH as i32, 1, 1800)];
const WEAKNESS: &[(i32, i32, i32)] = &[(effects::WEAKNESS as i32, 0, 1800)];
const WEAKNESS_LONG: &[(i32, i32, i32)] = &[(effects::WEAKNESS as i32, 0, 4800)];
const POISON: &[(i32, i32, i32)] = &[(effects::POISON as i32, 0, 900)];
const POISON_LONG: &[(i32, i32, i32)] = &[(effects::POISON as i32, 0, 1800)];
const POISON_STRONG: &[(i32, i32, i32)] = &[(effects::POISON as i32, 1, 432)];
const NIGHT_VISION: &[(i32, i32, i32)] = &[(effects::NIGHT_VISION as i32, 0, 3600)];
const NIGHT_VISION_LONG: &[(i32, i32, i32)] = &[(effects::NIGHT_VISION as i32, 0, 9600)];
const INVISIBILITY: &[(i32, i32, i32)] = &[(effects::INVISIBILITY as i32, 0, 3600)];
const INVISIBILITY_LONG: &[(i32, i32, i32)] = &[(effects::INVISIBILITY as i32, 0, 9600)];
const LEAPING: &[(i32, i32, i32)] = &[(effects::JUMP_BOOST as i32, 0, 3600)];
const LEAPING_LONG: &[(i32, i32, i32)] = &[(effects::JUMP_BOOST as i32, 0, 9600)];
const LEAPING_STRONG: &[(i32, i32, i32)] = &[(effects::JUMP_BOOST as i32, 1, 1800)];
const FIRE_RES: &[(i32, i32, i32)] = &[(effects::FIRE_RESISTANCE as i32, 0, 3600)];
const FIRE_RES_LONG: &[(i32, i32, i32)] = &[(effects::FIRE_RESISTANCE as i32, 0, 9600)];
const WATER_BREATHING: &[(i32, i32, i32)] = &[(effects::WATER_BREATHING as i32, 0, 3600)];
const WATER_BREATHING_LONG: &[(i32, i32, i32)] = &[(effects::WATER_BREATHING as i32, 0, 9600)];
const HEALING: &[(i32, i32, i32)] = &[(effects::INSTANT_HEALTH as i32, 0, 1)];
const HEALING_STRONG: &[(i32, i32, i32)] = &[(effects::INSTANT_HEALTH as i32, 1, 1)];
const HARMING: &[(i32, i32, i32)] = &[(effects::INSTANT_DAMAGE as i32, 0, 1)];
const HARMING_STRONG: &[(i32, i32, i32)] = &[(effects::INSTANT_DAMAGE as i32, 1, 1)];
const TURTLE_MASTER: &[(i32, i32, i32)] =
    &[(effects::RESISTANCE as i32, 0, 400), (effects::SLOWNESS as i32, 3, 400)];
const TURTLE_MASTER_LONG: &[(i32, i32, i32)] =
    &[(effects::RESISTANCE as i32, 0, 800), (effects::SLOWNESS as i32, 3, 800)];
const TURTLE_MASTER_STRONG: &[(i32, i32, i32)] =
    &[(effects::RESISTANCE as i32, 2, 400), (effects::SLOWNESS as i32, 5, 400)];
const SLOW_FALLING: &[(i32, i32, i32)] = &[(effects::SLOW_FALLING as i32, 0, 1800)];
const SLOW_FALLING_LONG: &[(i32, i32, i32)] = &[(effects::SLOW_FALLING as i32, 0, 4800)];
const LUCK: &[(i32, i32, i32)] = &[(effects::LUCK as i32, 0, 6000)];
const WIND_CHARGED: &[(i32, i32, i32)] = &[(effects::WIND_CHARGED as i32, 0, 3600)];
const WEAVING: &[(i32, i32, i32)] = &[(effects::WEAVING as i32, 0, 3600)];
const OOZING: &[(i32, i32, i32)] = &[(effects::OOZING as i32, 0, 3600)];
const INFESTED: &[(i32, i32, i32)] = &[(effects::INFESTED as i32, 0, 3600)];
const EMPTY: &[(i32, i32, i32)] = &[];

static POTIONS: &[PotionDef] = &[
    PotionDef { name: "water", display: "Water Bottle", color: 0x385dc6, effects: EMPTY },
    PotionDef { name: "mundane", display: "Mundane Potion", color: 0x385dc6, effects: EMPTY },
    PotionDef { name: "thick", display: "Thick Potion", color: 0x385dc6, effects: EMPTY },
    PotionDef { name: "awkward", display: "Awkward Potion", color: 0x385dc6, effects: EMPTY },
    PotionDef { name: "night_vision", display: "Potion of Night Vision", color: 0x1f1fa1, effects: NIGHT_VISION },
    PotionDef { name: "long_night_vision", display: "Potion of Night Vision", color: 0x1f1fa1, effects: NIGHT_VISION_LONG },
    PotionDef { name: "invisibility", display: "Potion of Invisibility", color: 0x7f8392, effects: INVISIBILITY },
    PotionDef { name: "long_invisibility", display: "Potion of Invisibility", color: 0x7f8392, effects: INVISIBILITY_LONG },
    PotionDef { name: "leaping", display: "Potion of Leaping", color: 0x22ff4c, effects: LEAPING },
    PotionDef { name: "long_leaping", display: "Potion of Leaping", color: 0x22ff4c, effects: LEAPING_LONG },
    PotionDef { name: "strong_leaping", display: "Potion of Leaping", color: 0x22ff4c, effects: LEAPING_STRONG },
    PotionDef { name: "fire_resistance", display: "Potion of Fire Resistance", color: 0xe49a3a, effects: FIRE_RES },
    PotionDef { name: "long_fire_resistance", display: "Potion of Fire Resistance", color: 0xe49a3a, effects: FIRE_RES_LONG },
    PotionDef { name: "swiftness", display: "Potion of Swiftness", color: 0x33ebff, effects: SWIFT },
    PotionDef { name: "long_swiftness", display: "Potion of Swiftness", color: 0x33ebff, effects: SWIFT_LONG },
    PotionDef { name: "strong_swiftness", display: "Potion of Swiftness", color: 0x33ebff, effects: SWIFT_STRONG },
    PotionDef { name: "slowness", display: "Potion of Slowness", color: 0x8ba1b5, effects: SLOW },
    PotionDef { name: "long_slowness", display: "Potion of Slowness", color: 0x8ba1b5, effects: SLOW_LONG },
    PotionDef { name: "strong_slowness", display: "Potion of Slowness", color: 0x8ba1b5, effects: SLOW_STRONG },
    PotionDef { name: "turtle_master", display: "Potion of the Turtle Master", color: 0x76929c, effects: TURTLE_MASTER },
    PotionDef { name: "long_turtle_master", display: "Potion of the Turtle Master", color: 0x76929c, effects: TURTLE_MASTER_LONG },
    PotionDef { name: "strong_turtle_master", display: "Potion of the Turtle Master", color: 0x76929c, effects: TURTLE_MASTER_STRONG },
    PotionDef { name: "water_breathing", display: "Potion of Water Breathing", color: 0x2b9fd7, effects: WATER_BREATHING },
    PotionDef { name: "long_water_breathing", display: "Potion of Water Breathing", color: 0x2b9fd7, effects: WATER_BREATHING_LONG },
    PotionDef { name: "healing", display: "Potion of Healing", color: 0xf82423, effects: HEALING },
    PotionDef { name: "strong_healing", display: "Potion of Healing", color: 0xf82423, effects: HEALING_STRONG },
    PotionDef { name: "harming", display: "Potion of Harming", color: 0x430a09, effects: HARMING },
    PotionDef { name: "strong_harming", display: "Potion of Harming", color: 0x430a09, effects: HARMING_STRONG },
    PotionDef { name: "poison", display: "Potion of Poison", color: 0x4e9331, effects: POISON },
    PotionDef { name: "long_poison", display: "Potion of Poison", color: 0x4e9331, effects: POISON_LONG },
    PotionDef { name: "strong_poison", display: "Potion of Poison", color: 0x4e9331, effects: POISON_STRONG },
    PotionDef { name: "regeneration", display: "Potion of Regeneration", color: 0xcd5cab, effects: REGEN },
    PotionDef { name: "long_regeneration", display: "Potion of Regeneration", color: 0xcd5cab, effects: REGEN_LONG },
    PotionDef { name: "strong_regeneration", display: "Potion of Regeneration", color: 0xcd5cab, effects: REGEN_STRONG },
    PotionDef { name: "strength", display: "Potion of Strength", color: 0x932423, effects: STRENGTH },
    PotionDef { name: "long_strength", display: "Potion of Strength", color: 0x932423, effects: STRENGTH_LONG },
    PotionDef { name: "strong_strength", display: "Potion of Strength", color: 0x932423, effects: STRENGTH_STRONG },
    PotionDef { name: "weakness", display: "Potion of Weakness", color: 0x484d48, effects: WEAKNESS },
    PotionDef { name: "long_weakness", display: "Potion of Weakness", color: 0x484d48, effects: WEAKNESS_LONG },
    PotionDef { name: "luck", display: "Potion of Luck", color: 0x339900, effects: LUCK },
    PotionDef { name: "slow_falling", display: "Potion of Slow Falling", color: 0xf7f3d6, effects: SLOW_FALLING },
    PotionDef { name: "long_slow_falling", display: "Potion of Slow Falling", color: 0xf7f3d6, effects: SLOW_FALLING_LONG },
    PotionDef { name: "wind_charged", display: "Potion of Wind Charging", color: 0xbdc9ff, effects: WIND_CHARGED },
    PotionDef { name: "weaving", display: "Potion of Weaving", color: 0x78695a, effects: WEAVING },
    PotionDef { name: "oozing", display: "Potion of Oozing", color: 0x99ff99, effects: OOZING },
    PotionDef { name: "infested", display: "Potion of Infestation", color: 0x8c9b8c, effects: INFESTED },
];

/// Looks up a potion definition by name (`swiftness`, `long_swiftness`, `healing`, ...).
pub fn potion_def(name: &str) -> Option<&'static PotionDef> {
    let key = name.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    POTIONS.iter().find(|p| p.name == key)
}

/// All known potion names.
pub fn potion_names() -> impl Iterator<Item = &'static str> {
    POTIONS.iter().map(|p| p.name)
}

/// Index of a potion definition in the built-in list.
pub fn potion_index(def: &PotionDef) -> u16 {
    POTIONS
        .iter()
        .position(|p| p.name == def.name)
        .map_or(0, |i| (i + 1) as u16)
}

/// Definition for a stored potion kind index.
pub fn potion_by_index(index: u16) -> Option<&'static PotionDef> {
    if index == 0 {
        return None;
    }
    POTIONS.get((index - 1) as usize)
}

/// Builds a potion item stack for a base item (`potion`, `splash_potion`, `lingering_potion`).
pub fn potion_item(base: &str, def: &PotionDef) -> Option<ItemStack> {
    let item_id = data::item_id(base)?;
    let display = match base {
        "splash_potion" => format!("Splash {}", def.display),
        "lingering_potion" => format!("Lingering {}", def.display),
        _ => def.display.to_string(),
    };
    let mut stack = ItemStack::new(item_id, 1);
    stack.potion_effects = def.effects.to_vec();
    stack.potion_color = Some(def.color & 0x00ff_ffff);
    stack.custom_name = Some(display);
    stack.potion_kind = potion_index(def);
    Some(stack)
}

/// Applies potion effects to a player; non-instant durations scale by `factor`.
pub fn apply_potion_effects(
    game: &mut Game,
    uuid: &Uuid,
    effects_list: &[(i32, i32, i32)],
    factor: f32,
) {
    for &(id, amplifier, duration) in effects_list {
        let is_instant = id == i32::from(effects::INSTANT_HEALTH)
            || id == i32::from(effects::INSTANT_DAMAGE);
        let dur = if is_instant {
            1
        } else {
            ((duration as f32) * factor).round().max(1.0) as i32
        };
        if (0..40).contains(&id) {
            effects::apply_effect(game, uuid, id as u8, amplifier.clamp(0, 255) as u8, dur, false);
        }
    }
}

pub(crate) fn replace_held_after_consume(game: &mut Game, uuid: &Uuid, game_mode: i32, leftover: i32) {
    if game_mode == GameMode::Creative.as_i32() {
        return;
    }
    let window_open = {
        let Some(player) = game.players.get_mut(uuid) else {
            return;
        };
        let slot = (36 + player.held_slot).clamp(0, crate::game::INVENTORY_SLOTS as i32 - 1) as usize;
        let stack_count = player.inventory[slot].count;
        if stack_count > 1 {
            player.inventory[slot].count -= 1;
            if let Some(bottle) = data::item_id("glass_bottle") {
                let _ = crate::containers::insert_item_into_inventory(
                    &mut player.inventory,
                    ItemStack::new(bottle, 1),
                );
            }
        } else if leftover > 0 {
            player.inventory[slot] = ItemStack::new(leftover, 1);
        } else {
            player.inventory[slot] = ItemStack::EMPTY;
        }
        let updated = player.inventory[slot].clone();
        player.send_cb(&cb::SetPlayerInventory {
            slot: slot as i32,
            item: updated,
        });
        player.open_window.is_some()
    };
    if window_open {
        game.send_window_content(uuid);
    }
}

/// Handles right-clicking with a potion, splash potion or lingering potion.
pub fn use_held_potion(game: &mut Game, uuid: &Uuid) -> bool {
    let Some((stack, game_mode, x, y, z, dead)) = game.players.get(uuid).map(|p| {
        (p.held_item(), p.game_mode, p.x, p.y, p.z, p.dead)
    }) else {
        return false;
    };
    if dead || stack.is_empty() || stack.potion_effects.is_empty() {
        return false;
    }
    let item_name = data::item_name(stack.item_id).unwrap_or("");
    if matches!(item_name, "splash_potion" | "lingering_potion") {
        // Thrown potions are projectiles handled by `handle_ranged_item_use`.
        return false;
    }
    let effects_list = stack.potion_effects.clone();
    apply_potion_effects(game, uuid, &effects_list, 1.0);
    if let Some(sound) = data::sound_id("entity.generic.drink") {
        game.broadcast_sound_at(sound, 7, x, y + 1.0, z, 0.5, 1.0);
    }
    let leftover = data::item_id("glass_bottle").unwrap_or(0);
    replace_held_after_consume(game, uuid, game_mode, leftover);
    true
}

impl Game {
    /// Handles the `use_item` packet (right-click with the held item).
    pub fn handle_use_item(&mut self, uuid: &Uuid, _item: &UseItem) {
        if self.handle_spawn_egg_use(uuid) {
            return;
        }
        if self.handle_vehicle_item_use(uuid) {
            return;
        }
        if crate::survival::use_held_consumable(self, uuid) {
            return;
        }
        if crate::survival::try_equip_armor(self, uuid) {
            return;
        }
        if self.handle_ranged_item_use(uuid) {
            return;
        }
        crate::potions::use_held_potion(self, uuid);
    }
}
