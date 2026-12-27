//! Hoppers: 5-slot item logistics with push/pull transfers, cooldowns, redstone disabling,
//! block entity persistence and window handling.

use mcs_data as data;
use mcs_nbt::Tag;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::block_entities::{nbt_i32, slots_from_nbt, slots_to_list};
use crate::game::{Game, Player};

#[derive(Debug, Clone)]
pub struct HopperState {
    pub slots: [ItemStack; 5],
    pub cooldown: i32,
}

impl Default for HopperState {
    fn default() -> Self {
        HopperState {
            slots: std::array::from_fn(|_| ItemStack::EMPTY),
            cooldown: 0,
        }
    }
}

pub fn hopper_nbt(pos: BlockPos, state: &HopperState) -> Tag {
    Tag::compound(vec![
        ("id".to_string(), Tag::String("minecraft:hopper".to_string())),
        ("x".to_string(), Tag::Int(pos.x)),
        ("y".to_string(), Tag::Int(pos.y)),
        ("z".to_string(), Tag::Int(pos.z)),
        ("Items".to_string(), slots_to_list(&state.slots)),
        (
            "TransferCooldown".to_string(),
            Tag::Short(state.cooldown.clamp(0, i16::MAX as i32) as i16),
        ),
    ])
}

pub fn hopper_from_nbt(nbt: &Tag) -> HopperState {
    let mut state = HopperState::default();
    let slots = slots_from_nbt(nbt, 5);
    for (i, item) in slots.into_iter().enumerate() {
        state.slots[i] = item;
    }
    state.cooldown = nbt
        .get("TransferCooldown")
        .and_then(nbt_i32)
        .unwrap_or(0)
        .max(0);
    state
}

/// Moves as many items as possible from `item` into `slots`.
fn insert_slots(slots: &mut [ItemStack], item: &mut ItemStack) -> bool {
    if item.is_empty() {
        return false;
    }
    let max = data::max_stack_size(item.item_id);
    let mut moved = false;
    for stack in slots.iter_mut() {
        if stack.is_empty() || !stack.same_kind(item) || stack.count >= max {
            continue;
        }
        let n = (max - stack.count).min(item.count);
        if n > 0 {
            stack.count += n;
            item.count -= n;
            moved = true;
        }
        if item.is_empty() {
            return true;
        }
    }
    for stack in slots.iter_mut() {
        if !stack.is_empty() {
            continue;
        }
        let n = max.min(item.count);
        let mut placed = item.clone();
        placed.count = n;
        *stack = placed;
        item.count -= n;
        moved = true;
        if item.is_empty() {
            return true;
        }
    }
    moved
}

fn take_one(slots: &mut [ItemStack], order: &[usize]) -> Option<(usize, ItemStack)> {
    for &idx in order {
        let Some(slot) = slots.get_mut(idx) else {
            continue;
        };
        if slot.is_empty() {
            continue;
        }
        let mut one = slot.clone();
        one.count = 1;
        slot.count -= 1;
        if slot.count <= 0 {
            *slot = ItemStack::EMPTY;
        }
        return Some((idx, one));
    }
    None
}

fn restore_item(slots: &mut [ItemStack], idx: usize, item: ItemStack) {
    if let Some(slot) = slots.get_mut(idx) {
        if slot.is_empty() {
            *slot = item;
        } else if slot.same_kind(&item) {
            slot.count += item.count;
        }
    }
}

/// Tries to push one item into a container block at `pos`.
pub(crate) fn push_into_block(game: &mut Game, dim: DimensionKind, pos: BlockPos, item: &mut ItemStack) -> bool {
    let state = game.world.get_block(dim, pos.x, pos.y, pos.z);
    let name = data::block_name(state);
    match name {
        "chest" | "trapped_chest" | "barrel" => {
            let mut slots = game.load_chest_slots(dim, pos);
            let moved = insert_slots(&mut slots, item);
            if moved {
                game.store_chest_slots(dim, pos, &slots);
            }
            moved
        }
        "hopper" => {
            let mut hopper = game.ensure_hopper(dim, pos);
            let moved = insert_slots(&mut hopper.slots, item);
            if moved {
                game.store_hopper(dim, pos, &hopper);
            }
            moved
        }
        "furnace" | "blast_furnace" | "smoker" => {
            let mut furnace = game.ensure_furnace(dim, pos);
            let kind = crate::furnace::SmeltKind::for_block(name);
            let moved = if crate::furnace::smelt_result_for(kind, item.item_id).is_some() {
                insert_slots(&mut furnace.slots[0..1], item)
            } else if crate::furnace::fuel_ticks(item.item_id) > 0 {
                insert_slots(&mut furnace.slots[1..2], item)
            } else {
                false
            };
            if moved {
                game.store_furnace(dim, pos, &furnace);
            }
            moved
        }
        "dispenser" | "dropper" => {
            let mut dispenser = game.ensure_dispenser(dim, pos);
            let moved = insert_slots(&mut dispenser.slots, item);
            if moved {
                game.store_dispenser(dim, pos, &dispenser);
            }
            moved
        }
        "brewing_stand" => {
            let mut brew = game.ensure_brewing(dim, pos);
            let item_name = data::item_name(item.item_id).unwrap_or("");
            let moved = if item_name.contains("potion") {
                insert_slots(&mut brew.slots[1..4], item)
            } else if item_name == "blaze_powder" {
                insert_slots(&mut brew.slots[4..5], item)
            } else {
                insert_slots(&mut brew.slots[0..1], item)
            };
            if moved {
                game.store_brewing(dim, pos, &brew);
            }
            moved
        }
        _ => false,
    }
}

fn try_pull_from_block(
    game: &mut Game,
    dim: DimensionKind,
    pos: BlockPos,
    dest: &mut [ItemStack; 5],
) -> bool {
    let state = game.world.get_block(dim, pos.x, pos.y, pos.z);
    let name = data::block_name(state);
    match name {
        "chest" | "trapped_chest" | "barrel" => {
            let order: Vec<usize> = (0..27).collect();
            let mut slots = game.load_chest_slots(dim, pos);
            let Some((idx, mut item)) = take_one(&mut slots, &order) else {
                return false;
            };
            if insert_slots(dest, &mut item) {
                game.store_chest_slots(dim, pos, &slots);
                true
            } else {
                restore_item(&mut slots, idx, item);
                false
            }
        }
        "hopper" => {
            let order = [0usize, 1, 2, 3, 4];
            let mut hopper = game.ensure_hopper(dim, pos);
            let Some((idx, mut item)) = take_one(&mut hopper.slots, &order) else {
                return false;
            };
            if insert_slots(dest, &mut item) {
                game.store_hopper(dim, pos, &hopper);
                true
            } else {
                restore_item(&mut hopper.slots, idx, item);
                false
            }
        }
        "furnace" | "blast_furnace" | "smoker" => {
            let order = [2usize, 1, 0];
            let mut furnace = game.ensure_furnace(dim, pos);
            let Some((idx, mut item)) = take_one(&mut furnace.slots, &order) else {
                return false;
            };
            if insert_slots(dest, &mut item) {
                game.store_furnace(dim, pos, &furnace);
                true
            } else {
                restore_item(&mut furnace.slots, idx, item);
                false
            }
        }
        "dispenser" | "dropper" => {
            let order = [0usize, 1, 2, 3, 4, 5, 6, 7, 8];
            let mut dispenser = game.ensure_dispenser(dim, pos);
            let Some((idx, mut item)) = take_one(&mut dispenser.slots, &order) else {
                return false;
            };
            if insert_slots(dest, &mut item) {
                game.store_dispenser(dim, pos, &dispenser);
                true
            } else {
                restore_item(&mut dispenser.slots, idx, item);
                false
            }
        }
        "brewing_stand" => {
            let order = [1usize, 2, 3, 0, 4];
            let mut brew = game.ensure_brewing(dim, pos);
            let Some((idx, mut item)) = take_one(&mut brew.slots, &order) else {
                return false;
            };
            if insert_slots(dest, &mut item) {
                game.store_brewing(dim, pos, &brew);
                true
            } else {
                restore_item(&mut brew.slots, idx, item);
                false
            }
        }
        _ => false,
    }
}

fn facing_offset(name: &str, facing: &str) -> (i32, i32, i32) {
    let _ = name;
    match facing {
        "down" => (0, -1, 0),
        "north" => (0, 0, -1),
        "south" => (0, 0, 1),
        "west" => (-1, 0, 0),
        "east" => (1, 0, 0),
        "up" => (0, 1, 0),
        _ => (0, -1, 0),
    }
}

impl Game {
    /// Pulls one dropped item entity resting on top of the hopper into its slots.
    fn suck_item_entities(&mut self, dim: DimensionKind, pos: BlockPos, slots: &mut [ItemStack; 5]) -> bool {
        let min_x = f64::from(pos.x);
        let min_y = f64::from(pos.y) + 1.0;
        let min_z = f64::from(pos.z);
        let candidates: Vec<i32> = self
            .dropped_items
            .values()
            .filter(|i| {
                i.dim == dim
                    && i.x >= min_x
                    && i.x < min_x + 1.0
                    && i.y >= min_y
                    && i.y < min_y + 1.5
                    && i.z >= min_z
                    && i.z < min_z + 1.0
            })
            .map(|i| i.id)
            .collect();
        for id in candidates {
            let Some(mut item) = self.dropped_items.get(&id).cloned() else {
                continue;
            };
            let mut one = item.stack.clone();
            one.count = 1;
            if !insert_slots(slots, &mut one) {
                continue;
            }
            item.stack.count -= 1;
            if item.stack.count <= 0 {
                self.dropped_items.remove(&id);
                let remove = mcs_protocol::packet::encode(&mcs_protocol::packet::play::cb::RemoveEntities {
                    entity_ids: vec![id],
                });
                for p in self.players.values_mut() {
                    if p.known_entities.remove(&id) {
                        let _ = p.send(remove.clone());
                    }
                }
            } else if let Some(entry) = self.dropped_items.get_mut(&id) {
                entry.stack = item.stack;
            }
            return true;
        }
        false
    }

    pub fn ensure_hopper(&mut self, dim: DimensionKind, pos: BlockPos) -> HopperState {
        if let Some(state) = self.hoppers.get(&(dim, pos)) {
            return state.clone();
        }
        self.world
            .ensure_chunk(dim, ChunkPos::from_block(pos.x, pos.z));
        let state = self
            .world
            .block_entity(dim, pos.x, pos.y, pos.z)
            .map(|be| hopper_from_nbt(&be.nbt))
            .unwrap_or_default();
        self.hoppers.insert((dim, pos), state.clone());
        let nbt = hopper_nbt(pos, &state);
        self.world.set_block_entity(dim, "hopper", nbt);
        state
    }

    pub fn store_hopper(&mut self, dim: DimensionKind, pos: BlockPos, state: &HopperState) {
        self.hoppers.insert((dim, pos), state.clone());
        let nbt = hopper_nbt(pos, state);
        self.world.set_block_entity(dim, "hopper", nbt);
    }

    pub fn open_hopper(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        let state = self.ensure_hopper(dim, pos);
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
            if let Some((cdim, cpos, slots)) = crate::containers::close_window_into(
                &mut self.chests,
                &mut player.inventory,
                &mut player.cursor,
                Some(old),
            ) {
                self.store_chest_slots(cdim, cpos, &slots);
            }
        }
        player.next_window_id = player.next_window_id.wrapping_add(1).max(1);
        let window_id = player.next_window_id;
        player.open_window = Some(crate::containers::OpenWindow {
            window_id,
            kind: crate::containers::WindowKind::Hopper,
            state_id: 0,
            slots: state.slots.to_vec(),
            pos: Some(pos),
            dim: Some(dim),
            vehicle: None,
            rename: String::new(),
        });
        player.send_cb(&cb::OpenScreen {
            window_id,
            inventory_type: data::menu_id("hopper").unwrap_or(16),
            title: crate::text::plain_text_nbt("Hopper"),
        });
        self.players.insert(*uuid, player);
        self.send_window_content(uuid);
    }

    pub fn apply_hopper_click(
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
        let mut state = HopperState::default();
        for i in 0..5 {
            state.slots[i] = window.slots[i].clone();
        }
        self.store_hopper(dim, pos, &state);
    }

    /// Runs hopper item transfers (one attempt per hopper every 8 ticks).
    pub fn tick_hoppers(&mut self) {
        if self.tick % 20 == 0 {
            let hopper_type = data::block_entity_type_id("hopper").unwrap_or(18);
            let mut discovered: Vec<(DimensionKind, BlockPos, HopperState)> = Vec::new();
            for dim_kind in DimensionKind::ALL {
                for chunk in self.world.dim(dim_kind).chunks.values() {
                    for be in &chunk.block_entities {
                        if be.type_id != hopper_type {
                            continue;
                        }
                        let key = (dim_kind, BlockPos::new(be.x, be.y, be.z));
                        if !self.hoppers.contains_key(&key) {
                            discovered.push((dim_kind, key.1, hopper_from_nbt(&be.nbt)));
                        }
                    }
                }
            }
            for (dim, pos, state) in discovered {
                self.hoppers.insert((dim, pos), state);
            }
        }
        let keys: Vec<(DimensionKind, BlockPos)> = self.hoppers.keys().copied().collect();
        for (dim, pos) in keys {
            if self
                .world
                .loaded_chunk(dim, ChunkPos::from_block(pos.x, pos.z))
                .is_none()
            {
                continue;
            }
            let block_state = self.world.get_block(dim, pos.x, pos.y, pos.z);
            if data::block_name(block_state) != "hopper" {
                self.hoppers.remove(&(dim, pos));
                continue;
            }
            let enabled = data::state_property(block_state, "enabled") != Some("false");
            let Some(mut state) = self.hoppers.get(&(dim, pos)).cloned() else {
                continue;
            };
            let mut changed = false;
            if !enabled {
                if state.cooldown != 0 {
                    state.cooldown = 0;
                    self.hoppers.insert((dim, pos), state);
                }
                continue;
            }
            if state.cooldown > 0 {
                state.cooldown -= 1;
                self.hoppers.insert((dim, pos), state);
                continue;
            }
            let facing = data::state_property(block_state, "facing").unwrap_or("down");
            let (fx, fy, fz) = facing_offset("hopper", facing);
            let target = pos.offset(fx, fy, fz);
            let mut pushed = false;
            for i in 0..5 {
                if state.slots[i].is_empty() {
                    continue;
                }
                let mut one = state.slots[i].clone();
                one.count = 1;
                if push_into_block(self, dim, target, &mut one) {
                    state.slots[i].count -= 1;
                    if state.slots[i].count <= 0 {
                        state.slots[i] = ItemStack::EMPTY;
                    }
                    pushed = true;
                    break;
                }
            }
            let mut pulled = false;
            if !pushed {
                let above = pos.offset(0, 1, 0);
                pulled = try_pull_from_block(self, dim, above, &mut state.slots);
                if !pulled {
                    pulled = self.suck_item_entities(dim, pos, &mut state.slots);
                }
            }
            if pushed || pulled {
                state.cooldown = 8;
                changed = true;
            }
            if changed {
                self.store_hopper(dim, pos, &state);
                let uuids: Vec<Uuid> = self
                    .players
                    .values()
                    .filter(|p| {
                        p.open_window.as_ref().is_some_and(|w| {
                            w.kind == crate::containers::WindowKind::Hopper
                                && w.dim == Some(dim)
                                && w.pos == Some(pos)
                        })
                    })
                    .map(|p| p.uuid)
                    .collect();
                for uuid in uuids {
                    if let Some(p) = self.players.get_mut(&uuid) {
                        if let Some(w) = p.open_window.as_mut() {
                            w.slots = state.slots.to_vec();
                        }
                    }
                    self.send_window_content(&uuid);
                }
            } else {
                self.hoppers.insert((dim, pos), state);
            }
        }
    }

    pub fn drop_hopper_contents(&mut self, dim: DimensionKind, pos: BlockPos, uuid: &Uuid) {
        let state = self
            .hoppers
            .remove(&(dim, pos))
            .or_else(|| {
                self.world
                    .block_entity(dim, pos.x, pos.y, pos.z)
                    .map(|be| hopper_from_nbt(&be.nbt))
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
