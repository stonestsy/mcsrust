//! Workstation windows: stonecutter, smithing table and grindstone with functional
//! recipes, plus cartography table, loom, lectern and beacon (beacon effect selection).

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::{ItemStack, SetBeaconEffect, WindowClick};
use mcs_protocol::BlockPos;
use mcs_world::{DimensionKind, World};
use uuid::Uuid;

use crate::containers::{self, OpenWindow, WindowKind};
use crate::game::{Game, GameMode, Player};

/// Effects a beacon may grant.
pub const BEACON_EFFECTS: &[u8] = &[
    crate::effects::SPEED,
    crate::effects::HASTE,
    crate::effects::RESISTANCE,
    crate::effects::JUMP_BOOST,
    crate::effects::STRENGTH,
    crate::effects::REGENERATION,
];

/// Blocks accepted in a beacon pyramid.
const BEACON_BASE_BLOCKS: &[&str] = &[
    "iron_block",
    "gold_block",
    "diamond_block",
    "emerald_block",
    "netherite_block",
];

/// Selected beacon effects stored per placed beacon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BeaconState {
    pub primary: Option<u8>,
    pub secondary: Option<u8>,
}

/// Book stored on a lectern (in-memory; dropped as an item when the lectern breaks).
#[derive(Debug, Clone, Default)]
pub struct LecternState {
    pub book: Option<ItemStack>,
}

/// Pyramid level (0..=4) beneath a beacon at `pos`: each complete 3×3, 5×5, 7×7, 9×9
/// layer of beacon base blocks adds one level.
pub fn beacon_level(world: &mut World, dim: DimensionKind, pos: BlockPos) -> i32 {
    let mut level = 0;
    for layer in 1..=4i32 {
        let y = pos.y - layer;
        let r = layer;
        let mut complete = true;
        'scan: for dx in -r..=r {
            for dz in -r..=r {
                let state = world.get_block(dim, pos.x + dx, y, pos.z + dz);
                if !BEACON_BASE_BLOCKS.contains(&data::block_name(state)) {
                    complete = false;
                    break 'scan;
                }
            }
        }
        if !complete {
            break;
        }
        level = layer;
    }
    level
}

/// Effect radius in blocks for a beacon of the given pyramid level (20/30/40/50).
pub fn beacon_range(level: i32) -> f64 {
    10.0 + 10.0 * f64::from(level.clamp(1, 4))
}

fn is_lectern_book(item_id: i32) -> bool {
    matches!(
        data::item_name(item_id),
        Some("book") | Some("written_book") | Some("writable_book")
    )
}

/// Right-clicking a lectern: places a held book on an empty lectern, otherwise opens the
/// lectern window showing the stored book.
pub fn use_lectern(
    game: &mut Game,
    uuid: &Uuid,
    dim: DimensionKind,
    pos: BlockPos,
    held: &ItemStack,
    game_mode: i32,
) {
    if data::block_name(game.world.get_block(dim, pos.x, pos.y, pos.z)) != "lectern" {
        return;
    }
    let stored = game.ensure_lectern_book(dim, pos);
    if stored.is_none() && is_lectern_book(held.item_id) {
        let mut one = held.clone();
        one.count = 1;
        game.set_lectern_book(dim, pos, Some(one));
        if game_mode != GameMode::Creative.as_i32() {
            crate::ticking::consume_held_item(game, uuid);
        }
        game.play_world_sound(
            "item.book.page_turn",
            4,
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
            1.0,
            1.0,
        );
        return;
    }
    game.open_lectern(uuid, dim, pos);
}

/// Stonecutter recipes: `input item name -> [(output item name, count)]`.
const STONECUTTER_RECIPES: &[(&str, &[(&str, i32)])] = &[
    (
        "stone",
        &[
            ("stone_slab", 2),
            ("stone_stairs", 1),
            ("stone_bricks", 1),
            ("stone_brick_slab", 2),
            ("stone_brick_stairs", 1),
            ("chiseled_stone_bricks", 1),
        ],
    ),
    (
        "cobblestone",
        &[
            ("cobblestone_slab", 2),
            ("cobblestone_stairs", 1),
            ("stone_bricks", 1),
        ],
    ),
    (
        "stone_bricks",
        &[
            ("stone_brick_slab", 2),
            ("stone_brick_stairs", 1),
            ("chiseled_stone_bricks", 1),
        ],
    ),
    (
        "andesite",
        &[
            ("andesite_slab", 2),
            ("andesite_stairs", 1),
            ("polished_andesite", 1),
        ],
    ),
    (
        "diorite",
        &[
            ("diorite_slab", 2),
            ("diorite_stairs", 1),
            ("polished_diorite", 1),
        ],
    ),
    (
        "granite",
        &[
            ("granite_slab", 2),
            ("granite_stairs", 1),
            ("polished_granite", 1),
        ],
    ),
    (
        "sandstone",
        &[
            ("sandstone_slab", 2),
            ("sandstone_stairs", 1),
            ("cut_sandstone", 1),
            ("chiseled_sandstone", 1),
        ],
    ),
    (
        "red_sandstone",
        &[
            ("red_sandstone_slab", 2),
            ("red_sandstone_stairs", 1),
            ("cut_red_sandstone", 1),
        ],
    ),
    (
        "deepslate",
        &[
            ("deepslate_slab", 2),
            ("deepslate_stairs", 1),
            ("polished_deepslate", 1),
        ],
    ),
    (
        "cobbled_deepslate",
        &[
            ("cobbled_deepslate_slab", 2),
            ("cobbled_deepslate_stairs", 1),
            ("polished_deepslate", 1),
        ],
    ),
    (
        "quartz_block",
        &[
            ("quartz_slab", 2),
            ("quartz_stairs", 1),
            ("chiseled_quartz_block", 1),
        ],
    ),
    (
        "copper_block",
        &[
            ("cut_copper", 4),
            ("cut_copper_slab", 8),
            ("cut_copper_stairs", 4),
        ],
    ),
    ("bricks", &[("brick_slab", 2), ("brick_stairs", 1)]),
];

fn stonecutter_output(input: &ItemStack) -> ItemStack {
    if input.is_empty() {
        return ItemStack::EMPTY;
    }
    let Some(name) = data::item_name(input.item_id) else {
        return ItemStack::EMPTY;
    };
    let Some((_, recipes)) = STONECUTTER_RECIPES.iter().find(|(n, _)| *n == name) else {
        return ItemStack::EMPTY;
    };
    for &(out_name, count) in *recipes {
        if let Some(item_id) = data::item_id(out_name) {
            return ItemStack::new(item_id, count.max(1));
        }
    }
    ItemStack::EMPTY
}

fn netherite_upgrade(base_item: i32) -> Option<i32> {
    let name = data::item_name(base_item)?;
    let rest = name.strip_prefix("diamond_")?;
    if !matches!(
        rest,
        "sword" | "pickaxe" | "axe" | "shovel" | "hoe" | "helmet" | "chestplate" | "leggings" | "boots"
    ) {
        return None;
    }
    data::item_id(&format!("netherite_{rest}"))
}

fn smithing_output(template: &ItemStack, base: &ItemStack, addition: &ItemStack) -> ItemStack {
    if template.is_empty() || base.is_empty() || addition.is_empty() {
        return ItemStack::EMPTY;
    }
    if data::item_name(addition.item_id) != Some("netherite_ingot") {
        return ItemStack::EMPTY;
    }
    let is_template = data::item_name(template.item_id)
        .is_some_and(|name| name.ends_with("smithing_template"));
    if !is_template {
        return ItemStack::EMPTY;
    }
    let Some(upgraded) = netherite_upgrade(base.item_id) else {
        return ItemStack::EMPTY;
    };
    let mut result = base.clone();
    result.item_id = upgraded;
    result.count = 1;
    result
}

fn grindstone_output(first: &ItemStack, second: &ItemStack) -> ItemStack {
    if first.is_empty() && second.is_empty() {
        return ItemStack::EMPTY;
    }
    if !first.is_empty() && !second.is_empty() && first.item_id != second.item_id {
        return ItemStack::EMPTY;
    }
    let mut result = if !first.is_empty() {
        first.clone()
    } else {
        second.clone()
    };
    result.count = 1;
    result.enchantments.clear();
    result.repair_cost = 0;
    result.custom_name = None;
    if !first.is_empty() && !second.is_empty() {
        // Combine durability and grant the vanilla 5% repair bonus.
        let max = data::max_durability(first.item_id).max(1);
        let combined = first.damage + second.damage - (max * 5 / 100);
        result.damage = combined.clamp(0, max - 1);
    }
    result
}

fn recompute(kind: WindowKind, slots: &mut [ItemStack]) {
    match kind {
        WindowKind::Stonecutter => {
            slots[1] = stonecutter_output(&slots[0]);
        }
        WindowKind::Smithing => {
            slots[3] = smithing_output(&slots[0], &slots[1], &slots[2]);
        }
        WindowKind::Grindstone => {
            slots[2] = grindstone_output(&slots[0], &slots[1]);
        }
        _ => {}
    }
}

impl Game {
    #[allow(clippy::too_many_arguments)]
    fn open_workstation(
        &mut self,
        uuid: &Uuid,
        dim: DimensionKind,
        pos: BlockPos,
        kind: WindowKind,
        menu_name: &str,
        fallback_menu: i32,
        title: &str,
        slots: Vec<ItemStack>,
    ) {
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
            if let Some((cdim, cpos, chest_slots)) = containers::close_window_into(
                &mut self.chests,
                &mut player.inventory,
                &mut player.cursor,
                Some(old),
            ) {
                self.store_chest_slots(cdim, cpos, &chest_slots);
            }
        }
        player.next_window_id = player.next_window_id.wrapping_add(1).max(1);
        let window_id = player.next_window_id;
        player.open_window = Some(OpenWindow {
            window_id,
            kind,
            state_id: 0,
            slots,
            pos: Some(pos),
            dim: Some(dim),
            vehicle: None,
            rename: String::new(),
        });
        player.send_cb(&cb::OpenScreen {
            window_id,
            inventory_type: data::menu_id(menu_name).unwrap_or(fallback_menu),
            title: crate::text::plain_text_nbt(title),
        });
        self.players.insert(*uuid, player);
        self.send_window_content(uuid);
    }

    pub fn open_stonecutter(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        self.open_workstation(
            uuid,
            dim,
            pos,
            WindowKind::Stonecutter,
            "stonecutter",
            24,
            "Stonecutter",
            vec![ItemStack::EMPTY; 2],
        );
    }

    pub fn open_smithing(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        self.open_workstation(
            uuid,
            dim,
            pos,
            WindowKind::Smithing,
            "smithing",
            21,
            "Smithing Table",
            vec![ItemStack::EMPTY; 4],
        );
    }

    pub fn open_grindstone(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        self.open_workstation(
            uuid,
            dim,
            pos,
            WindowKind::Grindstone,
            "grindstone",
            25,
            "Grindstone",
            vec![ItemStack::EMPTY; 3],
        );
    }

    pub fn open_cartography(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        self.open_workstation(
            uuid,
            dim,
            pos,
            WindowKind::Cartography,
            "cartography_table",
            23,
            "Cartography Table",
            vec![ItemStack::EMPTY; 3],
        );
    }

    pub fn open_loom(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        self.open_workstation(
            uuid,
            dim,
            pos,
            WindowKind::Loom,
            "loom",
            18,
            "Loom",
            vec![ItemStack::EMPTY; 4],
        );
    }

    /// Returns the book currently resting on a lectern, if any.
    pub fn ensure_lectern_book(&mut self, dim: DimensionKind, pos: BlockPos) -> Option<ItemStack> {
        self.lecterns.get(&(dim, pos)).and_then(|state| state.book.clone())
    }

    /// Stores or removes the book on a lectern and syncs the `has_book` block state.
    pub fn set_lectern_book(&mut self, dim: DimensionKind, pos: BlockPos, book: Option<ItemStack>) {
        match &book {
            Some(_) => {
                self.lecterns.insert((dim, pos), LecternState { book: book.clone() });
            }
            None => {
                self.lecterns.remove(&(dim, pos));
            }
        }
        let state = self.world.get_block(dim, pos.x, pos.y, pos.z);
        if data::block_name(state) == "lectern" {
            let has_book = if book.is_some() { "true" } else { "false" };
            if let Some(new_state) = data::with_state_property(state, "has_book", has_book) {
                if new_state != state {
                    self.set_block_and_broadcast(dim, pos, new_state, None);
                }
            }
        }
    }

    /// Drops the stored book when a lectern block is broken.
    pub fn drop_lectern_contents(&mut self, dim: DimensionKind, pos: BlockPos) {
        if let Some(state) = self.lecterns.remove(&(dim, pos)) {
            if let Some(book) = state.book {
                self.spawn_item_entity(
                    dim,
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                    book,
                    0.0,
                    0.2,
                    0.0,
                    10,
                );
            }
        }
    }

    pub fn open_lectern(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        let book = self.ensure_lectern_book(dim, pos).unwrap_or(ItemStack::EMPTY);
        self.open_workstation(
            uuid,
            dim,
            pos,
            WindowKind::Lectern,
            "lectern",
            17,
            "Lectern",
            vec![book],
        );
    }

    pub fn open_beacon(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        self.open_workstation(
            uuid,
            dim,
            pos,
            WindowKind::Beacon,
            "beacon",
            9,
            "Beacon",
            vec![ItemStack::EMPTY; 1],
        );
    }

    /// Applies a beacon's stored effects to nearby players (with amplifiers based on the
    /// pyramid level: level 4 upgrades the primary effect to II and enables a secondary).
    fn apply_beacon_effects(&mut self, dim: DimensionKind, pos: BlockPos, state: BeaconState, level: i32) {
        if level <= 0 {
            return;
        }
        let primary_amp: u8 = if level >= 4 { 1 } else { 0 };
        let range = beacon_range(level);
        let duration = 220 + 20 * level;
        let cx = f64::from(pos.x) + 0.5;
        let cy = f64::from(pos.y) + 0.5;
        let cz = f64::from(pos.z) + 0.5;
        let targets: Vec<Uuid> = self
            .players
            .values()
            .filter(|p| {
                let dx = p.x - cx;
                let dy = p.y - cy;
                let dz = p.z - cz;
                p.dim == dim && dx * dx + dy * dy + dz * dz <= range * range
            })
            .map(|p| p.uuid)
            .collect();
        for target in targets {
            if let Some(primary) = state.primary {
                crate::effects::apply_effect(self, &target, primary, primary_amp, duration, true);
            }
            if level >= 4 {
                if let Some(secondary) = state.secondary {
                    if Some(secondary) != state.primary {
                        crate::effects::apply_effect(self, &target, secondary, 0, duration, true);
                    }
                }
            }
        }
    }

    /// Refreshes active beacon effects every second while the pyramid stays valid.
    pub fn tick_beacons(&mut self) {
        if self.tick % 20 != 0 || self.beacons.is_empty() {
            return;
        }
        let keys: Vec<(DimensionKind, BlockPos)> = self.beacons.keys().copied().collect();
        for (dim, pos) in keys {
            let state = self.beacons.get(&(dim, pos)).copied().unwrap_or_default();
            if data::block_name(self.world.get_block(dim, pos.x, pos.y, pos.z)) != "beacon" {
                self.beacons.remove(&(dim, pos));
                continue;
            }
            let level = beacon_level(&mut self.world, dim, pos);
            if level <= 0 {
                self.beacons.remove(&(dim, pos));
                continue;
            }
            self.apply_beacon_effects(dim, pos, state, level);
        }
    }

    /// Handles `set_beacon_effect`: validates the pyramid, stores the selected effects,
    /// applies them to nearby players and consumes one payment item.
    pub fn handle_set_beacon_effect(&mut self, uuid: &Uuid, packet: &SetBeaconEffect) {
        let beacon = {
            let Some(player) = self.players.get(uuid) else {
                return;
            };
            let Some(window) = player.open_window.as_ref() else {
                return;
            };
            if window.kind != WindowKind::Beacon {
                return;
            }
            let (Some(pos), Some(dim)) = (window.pos, window.dim) else {
                return;
            };
            let payment_ok = window.slots.first().is_some_and(|stack| {
                !stack.is_empty()
                    && matches!(
                        data::item_name(stack.item_id),
                        Some("iron_ingot")
                            | Some("gold_ingot")
                            | Some("emerald")
                            | Some("diamond")
                            | Some("netherite_ingot")
                    )
            });
            if !payment_ok {
                return;
            }
            (pos, dim)
        };
        let Some(primary) = packet.primary_effect else {
            return;
        };
        if !(0..=255).contains(&primary) || !BEACON_EFFECTS.contains(&(primary as u8)) {
            return;
        }
        let primary = primary as u8;
        let secondary = match packet.secondary_effect {
            Some(id) => {
                if !(0..=255).contains(&id) {
                    return;
                }
                let id = id as u8;
                if !BEACON_EFFECTS.contains(&id) || id == primary {
                    return;
                }
                Some(id)
            }
            None => None,
        };
        let (pos, dim) = beacon;
        if data::block_name(self.world.get_block(dim, pos.x, pos.y, pos.z)) != "beacon" {
            return;
        }
        let level = beacon_level(&mut self.world, dim, pos);
        if level <= 0 || (secondary.is_some() && level < 4) {
            return;
        }
        let state = BeaconState {
            primary: Some(primary),
            secondary,
        };
        self.beacons.insert((dim, pos), state);
        self.apply_beacon_effects(dim, pos, state, level);
        if let Some(player) = self.players.get_mut(uuid) {
            if let Some(window) = player.open_window.as_mut() {
                if let Some(slot) = window.slots.first_mut() {
                    containers::consume_one(slot);
                }
            }
        }
        self.send_window_content(uuid);
    }
}

/// Handles clicks in stonecutter/smithing/grindstone windows: result-slot crafting and
/// regular input/inventory clicks.
pub fn workstation_click(game: &mut Game, player: &mut Player, click: &WindowClick) {
    let _ = game;
    let Some(mut window) = player.open_window.take() else {
        return;
    };
    let kind = window.kind;
    let slot_count = match kind {
        WindowKind::Stonecutter => 2,
        WindowKind::Smithing => 4,
        WindowKind::Grindstone => 3,
        _ => {
            player.open_window = Some(window);
            return;
        }
    };
    let result_slot = slot_count - 1;
    let mut slots = window.slots.clone();
    slots.extend_from_slice(&player.inventory[9..45]);
    let mut cursor = player.cursor.clone();
    let ctx = containers::click_context(Some(&window));
    if click.slot == result_slot as i16 {
        let result = if matches!(click.mode, 0 | 1) {
            window.slots[result_slot].clone()
        } else {
            ItemStack::EMPTY
        };
        if !result.is_empty() {
            let fits = if click.mode == 0 {
                cursor.is_empty()
                    || (cursor.same_kind(&result)
                        && cursor.count + result.count <= data::max_stack_size(result.item_id))
            } else {
                let range = (slot_count, slot_count + 36);
                containers::range_can_fit(&slots, range, result.clone())
            };
            if fits {
                match kind {
                    WindowKind::Stonecutter => {
                        containers::consume_one(&mut slots[0]);
                    }
                    WindowKind::Grindstone => {
                        for slot in slots.iter_mut().take(2) {
                            if !slot.is_empty() {
                                containers::consume_one(slot);
                            }
                        }
                    }
                    WindowKind::Smithing => {
                        // Base and addition are consumed; the template is reusable.
                        containers::consume_one(&mut slots[1]);
                        containers::consume_one(&mut slots[2]);
                    }
                    _ => {}
                }
                if click.mode == 0 {
                    if cursor.is_empty() {
                        cursor = result;
                    } else {
                        cursor.count += result.count;
                    }
                } else {
                    let _ = containers::insert_into_range(
                        &mut slots,
                        (slot_count, slot_count + 36),
                        result,
                    );
                }
            }
        }
    } else {
        containers::apply_click(&mut slots, &mut cursor, click, &ctx);
    }
    window.slots.clone_from_slice(&slots[..slot_count]);
    player.inventory[9..45].clone_from_slice(&slots[slot_count..slot_count + 36]);
    recompute(kind, &mut window.slots);
    window.state_id = window.state_id.wrapping_add(1);
    player.cursor = cursor;
    if player.game_mode == GameMode::Creative.as_i32() {
        // Creative players keep their cursor stack untouched; nothing else to adjust.
    }
    player.open_window = Some(window);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(name: &str) -> ItemStack {
        ItemStack::new(data::item_id(name).unwrap(), 1)
    }

    #[test]
    fn stonecutter_smithing_and_grindstone_recipes() {
        let out = stonecutter_output(&stack("stone"));
        assert_eq!(data::item_name(out.item_id), Some("stone_slab"));
        assert_eq!(out.count, 2);
        assert!(stonecutter_output(&ItemStack::EMPTY).is_empty());

        let diamond_sword = stack("diamond_sword");
        let ingot = stack("netherite_ingot");
        let template = stack("netherite_upgrade_smithing_template");
        let upgraded = smithing_output(&template, &diamond_sword, &ingot);
        assert_eq!(data::item_name(upgraded.item_id), Some("netherite_sword"));
        assert!(
            smithing_output(&ItemStack::EMPTY, &diamond_sword, &ingot).is_empty(),
            "a smithing template is required for the netherite upgrade"
        );
        assert!(smithing_output(&template, &stack("diamond_pickaxe"), &ingot).item_id
            == data::item_id("netherite_pickaxe").unwrap());
        assert!(smithing_output(&template, &stack("diamond_block"), &ingot).is_empty());
        assert!(smithing_output(&template, &diamond_sword, &stack("iron_ingot")).is_empty());

        let enchanted = stack("diamond_sword").with_enchantment(33, 3).with_damage(100);
        let ground = grindstone_output(&enchanted, &ItemStack::EMPTY);
        assert!(ground.enchantments.is_empty());
        assert_eq!(ground.damage, 100);
    }
}
