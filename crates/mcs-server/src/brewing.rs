//! Brewing stands: potion recipes, blaze-powder fuel, 400-tick brewing, block entity
//! persistence and window handling.

use mcs_data as data;
use mcs_nbt::Tag;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::block_entities::{nbt_i32, slots_from_nbt, slots_to_list};
use crate::game::{Game, Player};
use crate::potions;

/// One brewing stand's live state: ingredient, three bottles, fuel and brew timer.
#[derive(Debug, Clone)]
pub struct BrewingState {
    pub slots: [ItemStack; 5],
    pub brew_time: i32,
    pub fuel: i32,
}

impl Default for BrewingState {
    fn default() -> Self {
        BrewingState {
            slots: std::array::from_fn(|_| ItemStack::EMPTY),
            brew_time: 0,
            fuel: 0,
        }
    }
}

pub fn brewing_nbt(pos: BlockPos, state: &BrewingState) -> Tag {
    Tag::compound(vec![
        (
            "id".to_string(),
            Tag::String("minecraft:brewing_stand".to_string()),
        ),
        ("x".to_string(), Tag::Int(pos.x)),
        ("y".to_string(), Tag::Int(pos.y)),
        ("z".to_string(), Tag::Int(pos.z)),
        ("Items".to_string(), slots_to_list(&state.slots)),
        (
            "BrewTime".to_string(),
            Tag::Short(state.brew_time.clamp(0, i16::MAX as i32) as i16),
        ),
        (
            "Fuel".to_string(),
            Tag::Short(state.fuel.clamp(0, i16::MAX as i32) as i16),
        ),
    ])
}

pub fn brewing_from_nbt(nbt: &Tag) -> BrewingState {
    let mut state = BrewingState::default();
    let slots = slots_from_nbt(nbt, 5);
    for (i, item) in slots.into_iter().enumerate() {
        state.slots[i] = item;
    }
    state.brew_time = nbt.get("BrewTime").and_then(nbt_i32).unwrap_or(0).max(0);
    state.fuel = nbt.get("Fuel").and_then(nbt_i32).unwrap_or(0).max(0);
    state
}

fn base_item_name(stack: &ItemStack) -> &'static str {
    match data::item_name(stack.item_id) {
        Some("splash_potion") => "splash_potion",
        Some("lingering_potion") => "lingering_potion",
        _ => "potion",
    }
}

/// Computes the potion transformation for one bottle stack and an ingredient name.
/// Returns `(result_base_item, result_potion_def)`.
fn brew_target(bottle: &ItemStack, ingredient: &str) -> Option<(&'static str, &'static potions::PotionDef)> {
    if bottle.is_empty() || bottle.potion_kind == 0 {
        return None;
    }
    let raw_def = potions::potion_by_index(bottle.potion_kind)?;
    let base = base_item_name(bottle);
    // Container conversions.
    if ingredient == "gunpowder" {
        if base == "potion" {
            return Some(("splash_potion", raw_def));
        }
        return None;
    }
    if ingredient == "dragon_breath" {
        if base == "splash_potion" {
            return Some(("lingering_potion", raw_def));
        }
        return None;
    }
    let raw_name = raw_def.name;
    let (root, level) = if let Some(rest) = raw_name.strip_prefix("long_") {
        (rest, "long")
    } else if let Some(rest) = raw_name.strip_prefix("strong_") {
        (rest, "strong")
    } else {
        (raw_name, "")
    };
    // Duration/amplifier modifiers.
    if ingredient == "redstone" {
        if level == "long" {
            return None;
        }
        let target = format!("long_{root}");
        return potions::potion_def(&target).map(|def| (base, def));
    }
    if ingredient == "glowstone_dust" {
        if level == "strong" {
            return None;
        }
        let target = format!("strong_{root}");
        return potions::potion_def(&target).map(|def| (base, def));
    }
    // Water + nether wart starts the awkward base.
    if raw_name == "water" && ingredient == "nether_wart" {
        return potions::potion_def("awkward").map(|def| (base, def));
    }
    // Ingredient additions only apply to awkward potions (and night vision for invisibility).
    if raw_name != "awkward" && raw_name != "night_vision" {
        return None;
    }
    let target = match (raw_name, ingredient) {
        ("awkward", "sugar") => "swiftness",
        ("awkward", "rabbit_foot") => "leaping",
        ("awkward", "glistering_melon_slice") => "healing",
        ("awkward", "spider_eye") => "poison",
        ("awkward", "ghast_tear") => "regeneration",
        ("awkward", "magma_cream") => "fire_resistance",
        ("awkward", "blaze_powder") => "strength",
        ("awkward", "turtle_helmet") => "turtle_master",
        ("awkward", "phantom_membrane") => "slow_falling",
        ("awkward", "stone") => "weakness",
        ("night_vision", "fermented_spider_eye") => "invisibility",
        _ => return None,
    };
    potions::potion_def(target).map(|def| (base, def))
}

/// Whether any occupied bottle slot can be brewed with `ingredient`.
fn can_brew(state: &BrewingState) -> bool {
    let ingredient_id = state.slots[0].item_id;
    if state.slots[0].is_empty() {
        return false;
    }
    let Some(ingredient) = data::item_name(ingredient_id) else {
        return false;
    };
    state.slots[1..4]
        .iter()
        .any(|bottle| brew_target(bottle, ingredient).is_some())
}

fn bottle_properties(state: &BrewingState) -> [bool; 3] {
    [
        !state.slots[1].is_empty(),
        !state.slots[2].is_empty(),
        !state.slots[3].is_empty(),
    ]
}

fn send_brew_progress(player: &Player, window_id: i32, state: &BrewingState) {
    player.send_cb(&cb::ContainerSetData {
        window_id,
        property: 0,
        value: state.brew_time,
    });
}

impl Game {
    pub fn ensure_brewing(&mut self, dim: DimensionKind, pos: BlockPos) -> BrewingState {
        if let Some(state) = self.brewing.get(&(dim, pos)) {
            return state.clone();
        }
        self.world
            .ensure_chunk(dim, ChunkPos::from_block(pos.x, pos.z));
        let state = self
            .world
            .block_entity(dim, pos.x, pos.y, pos.z)
            .map(|be| brewing_from_nbt(&be.nbt))
            .unwrap_or_default();
        self.brewing.insert((dim, pos), state.clone());
        let nbt = brewing_nbt(pos, &state);
        self.world.set_block_entity(dim, "brewing_stand", nbt);
        state
    }

    pub fn store_brewing(&mut self, dim: DimensionKind, pos: BlockPos, state: &BrewingState) {
        self.brewing.insert((dim, pos), state.clone());
        let nbt = brewing_nbt(pos, state);
        self.world.set_block_entity(dim, "brewing_stand", nbt);
        // Sync has_bottle_* block properties so the client renders filled bottles.
        let block_state = self.world.get_block(dim, pos.x, pos.y, pos.z);
        if data::block_name(block_state) == "brewing_stand" {
            let props = bottle_properties(state);
            let mut new_state = block_state;
            for (i, value) in props.iter().enumerate() {
                let key = format!("has_bottle_{i}");
                if let Some(updated) =
                    data::with_state_property(new_state, &key, if *value { "true" } else { "false" })
                {
                    new_state = updated;
                }
            }
            if new_state != block_state {
                self.set_block_and_broadcast(dim, pos, new_state, None);
            }
        }
    }

    pub fn open_brewing_stand(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        let state = self.ensure_brewing(dim, pos);
        let pending = {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            let pending = if let Some(old) = player.open_window.take() {
                player.send_cb(&cb::CloseContainer {
                    window_id: old.window_id,
                });
                crate::containers::close_window_into(
                    &mut self.chests,
                    &mut player.inventory,
                    &mut player.cursor,
                    Some(old),
                )
            } else {
                None
            };
            player.next_window_id = player.next_window_id.wrapping_add(1).max(1);
            let window_id = player.next_window_id;
            player.open_window = Some(crate::containers::OpenWindow {
                window_id,
                kind: crate::containers::WindowKind::Brewing,
                state_id: 0,
                slots: state.slots.to_vec(),
                pos: Some(pos),
                dim: Some(dim),
                vehicle: None,
                rename: String::new(),
            });
            player.send_cb(&cb::OpenScreen {
                window_id,
                inventory_type: data::menu_id("brewing_stand").unwrap_or(11),
                title: crate::text::plain_text_nbt("Brewing Stand"),
            });
            send_brew_progress(player, window_id, &state);
            pending
        };
        if let Some((d, p, slots)) = pending {
            self.store_chest_slots(d, p, &slots);
        }
        self.send_window_content(uuid);
    }

    /// Copies the brewing window slots back into the stand state after a click.
    pub fn apply_brewing_click(
        &mut self,
        player: &mut Player,
        dim: DimensionKind,
        pos: BlockPos,
        window_id: i32,
    ) {
        let Some(window) = player.open_window.as_ref() else {
            return;
        };
        if window.window_id != window_id || window.slots.len() < 5 {
            return;
        }
        let slots = window.slots.clone();
        let mut state = self.ensure_brewing(dim, pos);
        for i in 0..5 {
            state.slots[i] = slots[i].clone();
        }
        if !can_brew(&state) {
            state.brew_time = 0;
        }
        self.store_brewing(dim, pos, &state);
        let window_id = player.open_window.as_ref().map(|w| w.window_id);
        if let Some(wid) = window_id {
            if let Some(window) = player.open_window.as_mut() {
                window.slots = state.slots.to_vec();
            }
            send_brew_progress(player, wid, &state);
        }
    }

    /// Advances all brewing stands: fuel, 400-tick progress and potion conversion.
    pub fn tick_brewing(&mut self) {
        if self.tick % 20 == 0 {
            let be_type = data::block_entity_type_id("brewing_stand").unwrap_or(12);
            let mut discovered: Vec<(DimensionKind, BlockPos, BrewingState)> = Vec::new();
            for dim_kind in DimensionKind::ALL {
                for chunk in self.world.dim(dim_kind).chunks.values() {
                    for be in &chunk.block_entities {
                        if be.type_id != be_type {
                            continue;
                        }
                        let key = (dim_kind, BlockPos::new(be.x, be.y, be.z));
                        if !self.brewing.contains_key(&key) {
                            discovered.push((dim_kind, key.1, brewing_from_nbt(&be.nbt)));
                        }
                    }
                }
            }
            for (dim, pos, state) in discovered {
                self.brewing.insert((dim, pos), state);
            }
        }
        let keys: Vec<(DimensionKind, BlockPos)> = self.brewing.keys().copied().collect();
        let mut updates: Vec<(Uuid, DimensionKind, BlockPos, bool)> = Vec::new();
        for (dim, pos) in keys {
            if self
                .world
                .loaded_chunk(dim, ChunkPos::from_block(pos.x, pos.z))
                .is_none()
            {
                continue;
            }
            let block_state = self.world.get_block(dim, pos.x, pos.y, pos.z);
            if data::block_name(block_state) != "brewing_stand" {
                self.brewing.remove(&(dim, pos));
                continue;
            }
            let Some(mut state) = self.brewing.get(&(dim, pos)).cloned() else {
                continue;
            };
            let mut changed = false;
            let brewable = can_brew(&state);
            if state.brew_time > 0 && !brewable {
                state.brew_time = 0;
                changed = true;
            }
            if state.brew_time == 0 && brewable && state.fuel == 0 {
                // Consume blaze powder for 20 brewing operations.
                if !state.slots[4].is_empty()
                    && data::item_name(state.slots[4].item_id) == Some("blaze_powder")
                {
                    state.slots[4].count -= 1;
                    if state.slots[4].count <= 0 {
                        state.slots[4] = ItemStack::EMPTY;
                    }
                    state.fuel = 20;
                    changed = true;
                }
            }
            if brewable && state.fuel > 0 {
                state.brew_time += 1;
                if state.brew_time >= 400 {
                    state.brew_time = 0;
                    state.fuel -= 1;
                    let ingredient = data::item_name(state.slots[0].item_id)
                        .unwrap_or("")
                        .to_string();
                    for bottle in state.slots[1..4].iter_mut() {
                        if let Some((base, def)) = brew_target(bottle, &ingredient) {
                            if let Some(new_stack) = potions::potion_item(base, def) {
                                *bottle = new_stack;
                            }
                        }
                    }
                    if !state.slots[0].is_empty() {
                        state.slots[0].count -= 1;
                        if state.slots[0].count <= 0 {
                            state.slots[0] = ItemStack::EMPTY;
                        }
                    }
                    changed = true;
                }
                if state.brew_time % 20 == 0 {
                    changed = true;
                }
            }
            if changed {
                self.store_brewing(dim, pos, &state);
            } else {
                self.brewing.insert((dim, pos), state.clone());
            }
            for player in self.players.values() {
                if player.open_window.as_ref().is_some_and(|w| {
                    w.kind == crate::containers::WindowKind::Brewing
                        && w.dim == Some(dim)
                        && w.pos == Some(pos)
                }) {
                    updates.push((player.uuid, dim, pos, changed));
                }
            }
        }
        for (uuid, dim, pos, changed) in updates {
            let state = self.brewing.get(&(dim, pos)).cloned().unwrap_or_default();
            let window_id = {
                let Some(player) = self.players.get_mut(&uuid) else {
                    continue;
                };
                let Some(w) = player.open_window.as_mut() else {
                    continue;
                };
                if w.kind != crate::containers::WindowKind::Brewing
                    || w.dim != Some(dim)
                    || w.pos != Some(pos)
                {
                    continue;
                }
                if changed {
                    w.slots = state.slots.to_vec();
                }
                w.window_id
            };
            if let Some(player) = self.players.get(&uuid) {
                send_brew_progress(player, window_id, &state);
            }
            if changed {
                self.send_window_content(&uuid);
            }
        }
    }

    pub fn drop_brewing_contents(&mut self, dim: DimensionKind, pos: BlockPos, uuid: &Uuid) {
        let state = self
            .brewing
            .remove(&(dim, pos))
            .or_else(|| {
                self.world
                    .block_entity(dim, pos.x, pos.y, pos.z)
                    .map(|be| brewing_from_nbt(&be.nbt))
            })
            .unwrap_or_default();
        if let Some(player) = self.players.get_mut(uuid) {
            for stack in state.slots {
                if !stack.is_empty() {
                    let _ = crate::containers::insert_item_into_inventory(&mut player.inventory, stack);
                }
            }
        }
        self.send_window_content(uuid);
    }
}
