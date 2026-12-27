//! Enchanting table: offer generation, bookshelf power, lapis/level costs and applying the
//! selected enchantments to the item slot.

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::{EnchantItem, ItemStack};
use mcs_protocol::BlockPos;
use mcs_world::DimensionKind;
use uuid::Uuid;

use crate::anvil;
use crate::containers::{close_window_into, OpenWindow, WindowKind};
use crate::effects;
use crate::game::{Game, GameMode};

#[derive(Debug, Clone, Default)]
pub struct EnchantOffer {
    pub cost: i32,
    pub lapis_cost: i32,
    pub enchantments: Vec<(i32, i32)>,
}

const ALL_ENCHANTS: &[i32] = &[
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
    25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42,
];
const SWORD: &[i32] = &[1, 10, 17, 18, 21, 23, 33, 35, 37, 40, 41];
const TOOL: &[i32] = &[8, 13, 23, 34, 40, 41];
const ARMOR: &[i32] = &[3, 11, 23, 27, 28, 39, 40, 41];
const HELMET: &[i32] = &[0, 3, 11, 23, 27, 28, 31, 39, 40, 41];
const BOOTS: &[i32] = &[3, 7, 9, 11, 14, 23, 27, 28, 36, 39, 40, 41];
const LEGGINGS: &[i32] = &[3, 11, 23, 27, 28, 38, 39, 40, 41];
const BOW: &[i32] = &[12, 16, 23, 26, 29, 40, 41];
const CROSSBOW: &[i32] = &[23, 24, 25, 30, 40, 41];
const TRIDENT: &[i32] = &[5, 15, 19, 23, 32, 40, 41];
const FISHING: &[i32] = &[20, 22, 23, 40, 41];
const SHIELD_ELYTRA: &[i32] = &[23, 40, 41];

fn pool_for(item_id: i32) -> &'static [i32] {
    let Some(name) = data::item_name(item_id) else {
        return &[];
    };
    if name == "book" {
        return ALL_ENCHANTS;
    }
    if name == "shield" || name == "elytra" {
        return SHIELD_ELYTRA;
    }
    if name == "bow" {
        return BOW;
    }
    if name == "crossbow" {
        return CROSSBOW;
    }
    if name == "trident" {
        return TRIDENT;
    }
    if name == "fishing_rod" {
        return FISHING;
    }
    if name.ends_with("_sword") {
        return SWORD;
    }
    if name.ends_with("_pickaxe") || name.ends_with("_shovel") || name.ends_with("_axe") || name.ends_with("_hoe") {
        return TOOL;
    }
    if name.ends_with("_helmet") || name == "turtle_helmet" {
        return HELMET;
    }
    if name.ends_with("_boots") {
        return BOOTS;
    }
    if name.ends_with("_leggings") {
        return LEGGINGS;
    }
    if name.ends_with("_chestplate") {
        return ARMOR;
    }
    &[]
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn offer_seed(uuid: &Uuid, item: &ItemStack, bookshelves: i32) -> u64 {
    let mut state = 0x1234_5678_9abc_def0u64;
    for &b in uuid.as_bytes() {
        state = state.wrapping_mul(0x100_0000_01b3) ^ u64::from(b);
    }
    state ^= (item.item_id as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    state ^= (item.damage as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
    state ^= (item.enchantments.len() as u64) << 32;
    state ^= (bookshelves.max(0) as u64).wrapping_mul(0x1656_67b1_9e37_79f9);
    state
}

/// Generates the three offers shown by an enchanting table for an item and bookshelf count.
pub fn compute_offers(uuid: &Uuid, item: &ItemStack, bookshelves: i32) -> [EnchantOffer; 3] {
    let mut offers: [EnchantOffer; 3] = std::array::from_fn(|_| EnchantOffer::default());
    let pool = pool_for(item.item_id);
    if item.is_empty() || pool.is_empty() {
        return offers;
    }
    let b = bookshelves.clamp(0, 15);
    let mut rng = offer_seed(uuid, item, b);
    for (slot, offer) in offers.iter_mut().enumerate() {
        let j = (splitmix(&mut rng) % 8) as i32
            + 1
            + b / 2
            + (splitmix(&mut rng) % (b as u64 + 1)) as i32;
        let cost = match slot {
            0 => (j / 3).max(1),
            1 => (j * 2 / 3 + 1).max(1),
            _ => j.max(b * 2).max(1),
        }
        .clamp(1, 30);
        let want_count = match slot {
            0 => 1,
            1 => 1 + (splitmix(&mut rng) % 2) as usize,
            _ => 2 + (splitmix(&mut rng) % 2) as usize,
        };
        let mut chosen: Vec<(i32, i32)> = Vec::new();
        let mut attempts = 0;
        while chosen.len() < want_count && attempts < 40 {
            attempts += 1;
            let id = pool[(splitmix(&mut rng) % pool.len() as u64) as usize];
            if chosen.iter().any(|(e, _)| *e == id) {
                continue;
            }
            if chosen.iter().any(|(e, _)| anvil::excluded(*e, id)) {
                continue;
            }
            let max = anvil::enchantment_max_level(id).max(1);
            let level = (1 + cost / 8 + (splitmix(&mut rng) % 3) as i32).clamp(1, max);
            chosen.push((id, level));
        }
        if chosen.is_empty() {
            let id = pool[(splitmix(&mut rng) % pool.len() as u64) as usize];
            chosen.push((id, 1));
        }
        chosen.sort_by_key(|(id, _)| *id);
        *offer = EnchantOffer {
            cost,
            lapis_cost: slot as i32 + 1,
            enchantments: chosen,
        };
    }
    offers
}

/// Counts bookshelves within enchanting-table range (capped at 15).
pub fn bookshelf_count(game: &mut Game, dim: DimensionKind, pos: BlockPos) -> i32 {
    let mut count = 0;
    for dx in -2..=2 {
        for dz in -2..=2 {
            for dy in 0..=1 {
                let name = data::block_name(game.world.get_block(dim, pos.x + dx, pos.y + dy, pos.z + dz));
                if name == "bookshelf" || name == "chiseled_bookshelf" {
                    count += 1;
                }
            }
        }
    }
    count.min(15)
}

/// Sends the three costs, enchantment clues and level clues as container properties.
pub fn send_offer_data(player: &crate::game::Player, window_id: i32, offers: &[EnchantOffer; 3]) {
    for slot in 0..3 {
        let offer = &offers[slot];
        let (clue_id, clue_level) = offer
            .enchantments
            .first()
            .copied()
            .unwrap_or((0, 0));
        let properties = [
            (slot, offer.cost),
            (3 + slot, if offer.cost > 0 { clue_id } else { 0 }),
            (6 + slot, if offer.cost > 0 { clue_level } else { 0 }),
        ];
        for (property, value) in properties {
            player.send_cb(&cb::ContainerSetData {
                window_id,
                property: property as i32,
                value,
            });
        }
    }
}

/// Recomputes and sends offers for a player's currently open enchanting window.
pub fn refresh_offers_with_player(game: &mut Game, player: &mut crate::game::Player) {
    let Some((window_id, dim, pos, slots)) = player.open_window.as_ref().and_then(|w| {
        if w.kind == WindowKind::Enchant {
            Some((w.window_id, w.dim, w.pos, w.slots.clone()))
        } else {
            None
        }
    }) else {
        return;
    };
    let books = match (dim, pos) {
        (Some(dim), Some(pos)) => bookshelf_count(game, dim, pos),
        _ => 0,
    };
    let item = slots.first().cloned().unwrap_or(ItemStack::EMPTY);
    let offers = compute_offers(&player.uuid, &item, books);
    game.enchant_offers.insert(player.uuid, offers.clone());
    send_offer_data(player, window_id, &offers);
}

impl Game {
    /// Opens the enchanting table window at `pos`.
    pub fn open_enchanting_table(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        let Some(mut player) = self.players.remove(uuid) else {
            return;
        };
        if player.dead {
            self.players.insert(*uuid, player);
            return;
        }
        if let Some(old) = player.open_window.take() {
            player.send_cb(&cb::CloseContainer {
                window_id: old.window_id,
            });
            if let Some((cdim, cpos, slots)) =
                close_window_into(&mut self.chests, &mut player.inventory, &mut player.cursor, Some(old))
            {
                self.store_chest_slots(cdim, cpos, &slots);
            }
        }
        player.next_window_id = player.next_window_id.wrapping_add(1).max(1);
        let window_id = player.next_window_id;
        player.open_window = Some(OpenWindow {
            window_id,
            kind: WindowKind::Enchant,
            state_id: 0,
            slots: vec![ItemStack::EMPTY; 2],
            pos: Some(pos),
            dim: Some(dim),
            vehicle: None,
            rename: String::new(),
        });
        player.send_cb(&cb::OpenScreen {
            window_id,
            inventory_type: data::menu_id("enchantment").unwrap_or(13),
            title: crate::text::plain_text_nbt("Enchant"),
        });
        refresh_offers_with_player(self, &mut player);
        self.players.insert(*uuid, player);
        self.send_window_content(uuid);
    }

    /// Applies the selected enchanting-table offer (`enchant_item` packet).
    pub fn handle_enchant_item(&mut self, uuid: &Uuid, packet: &EnchantItem) {
        let Some(mut player) = self.players.remove(uuid) else {
            return;
        };
        let valid_window = player.open_window.as_ref().is_some_and(|w| {
            w.kind == WindowKind::Enchant
                && w.window_id == packet.window_id
                && (0..3).contains(&packet.enchantment)
        });
        if !valid_window || player.dead {
            self.players.insert(*uuid, player);
            return;
        }
        let offers = self
            .enchant_offers
            .get(uuid)
            .cloned()
            .unwrap_or_else(|| std::array::from_fn(|_| EnchantOffer::default()));
        let index = packet.enchantment as usize;
        let offer = offers[index].clone();
        let lapis_id = data::item_id("lapis_lazuli").unwrap_or(0);
        let creative = player.game_mode == GameMode::Creative.as_i32();
        let mut applied = false;
        if offer.cost > 0 && !offer.enchantments.is_empty() {
            let (has_lapis, item_ok) = player
                .open_window
                .as_ref()
                .map(|w| {
                    (
                        w.slots.len() >= 2
                            && w.slots[1].item_id == lapis_id
                            && w.slots[1].count >= offer.lapis_cost,
                        w.slots.first().is_some_and(|s| !s.is_empty()),
                    )
                })
                .unwrap_or((false, false));
            let has_levels = creative || player.experience_level >= offer.cost;
            if has_lapis && has_levels && item_ok {
                if !creative {
                    effects::consume_player_levels(&mut player, offer.cost);
                    if let Some(w) = player.open_window.as_mut() {
                        w.slots[1].count -= offer.lapis_cost;
                        if w.slots[1].count <= 0 {
                            w.slots[1] = ItemStack::EMPTY;
                        }
                    }
                }
                if let Some(w) = player.open_window.as_mut() {
                    let mut item = w.slots[0].clone();
                    for &(id, level) in &offer.enchantments {
                        let existing = item
                            .enchantments
                            .iter()
                            .find(|(e, _)| *e == id)
                            .map(|(_, l)| *l)
                            .unwrap_or(0);
                        if level > existing {
                            item = item.with_enchantment(id, level);
                        }
                    }
                    w.slots[0] = item;
                    w.state_id = w.state_id.wrapping_add(1);
                }
                apply_sound(&player);
                refresh_offers_with_player(self, &mut player);
                applied = true;
            }
        }
        let _ = applied;
        self.players.insert(*uuid, player);
        self.send_window_content(uuid);
    }
}

fn apply_sound(player: &crate::game::Player) {
    if let Some(sound) = data::sound_id("block.enchantment_table.use") {
        let _ = player.send(mcs_protocol::packet::encode(&cb::SoundEffect {
            sound_id: sound,
            category: 4,
            x: player.x,
            y: player.y,
            z: player.z,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_scale_with_bookshelves_and_are_deterministic() {
        let uuid = crate::auth::offline_uuid("Enchanter");
        let sword = ItemStack::new(data::item_id("diamond_sword").unwrap(), 1);
        let a = compute_offers(&uuid, &sword, 0);
        let b = compute_offers(&uuid, &sword, 0);
        for i in 0..3 {
            assert_eq!(a[i].cost, b[i].cost);
            assert_eq!(a[i].enchantments, b[i].enchantments);
            assert!(a[i].cost >= 1);
            assert!(!a[i].enchantments.is_empty());
            assert_eq!(a[i].lapis_cost, i as i32 + 1);
        }
        let full = compute_offers(&uuid, &sword, 15);
        assert!(full[2].cost >= a[2].cost);
        // Non-enchantable items receive no offers.
        let dirt = ItemStack::new(data::item_id("dirt").unwrap(), 1);
        let none = compute_offers(&uuid, &dirt, 15);
        assert_eq!(none[0].cost, 0);
        assert!(none[0].enchantments.is_empty());
    }
}
