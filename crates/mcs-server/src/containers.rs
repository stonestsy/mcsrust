//! Crafting grids, opened containers and `window_click` handling.
//!
//! Slot layouts follow vanilla:
//! * player inventory window 0: 0 result, 1..=4 crafting grid, 5..=8 armor, 9..=35 main
//!   inventory, 36..=44 hotbar, 45 offhand;
//! * crafting table: 0 result, 1..=9 grid, then 27 main + 9 hotbar player slots;
//! * chest: 27 chest slots, then 27 main + 9 hotbar player slots.

use std::collections::HashMap;

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::{ItemStack, WindowClick};
use mcs_protocol::BlockPos;
use mcs_world::DimensionKind;
use uuid::Uuid;

use crate::game::{Game, GameMode, Player, INVENTORY_SLOTS};
use crate::recipes;
use crate::text;

pub const MAX_STACK: i32 = 64;

/// The container block behind an open window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    CraftingTable,
    Chest,
    Furnace,
    Anvil,
    Brewing,
    Enchant,
    Hopper,
    Dispenser,
    Merchant,
    Stonecutter,
    Smithing,
    Grindstone,
    Cartography,
    Loom,
    Lectern,
    Beacon,
}

/// A container window currently opened by a player.
#[derive(Debug, Clone)]
pub struct OpenWindow {
    pub window_id: i32,
    pub kind: WindowKind,
    pub state_id: i32,
    /// Container slots: crafting table = `[result, grid 0..9]` (10); chest = 27 slots;
    /// furnace = `[input, fuel, output]`; anvil = `[left, right, result]`.
    pub slots: Vec<ItemStack>,
    pub pos: Option<BlockPos>,
    pub dim: Option<DimensionKind>,
    /// Vehicle whose storage is open (chest/hopper minecart, chest boat), if any.
    pub vehicle: Option<i32>,
    /// Current anvil rename text.
    pub rename: String,
}

/// Where a chest inventory lives in memory (keyed by dimension and block position).
pub type ChestMap = HashMap<(DimensionKind, BlockPos), [ItemStack; 27]>;

/// Merges `item` into the player inventory slots (main inventory + hotbar, 9..45).
/// Returns the indices of changed slots and the remainder that did not fit.
pub fn max_stack_for(stack: &ItemStack) -> i32 {
    if stack.item_id == 0 {
        return MAX_STACK;
    }
    if !stack.potion_effects.is_empty() || !stack.enchantments.is_empty() {
        return 1;
    }
    data::max_stack_size(stack.item_id)
}

pub(crate) fn insert_item_into_inventory(
    inv: &mut [ItemStack; INVENTORY_SLOTS],
    item: ItemStack,
) -> (Vec<usize>, ItemStack) {
    if item.is_empty() {
        return (Vec::new(), ItemStack::EMPTY);
    }
    let max_stack = max_stack_for(&item);
    let mut remaining = item.count;
    let mut changed: Vec<usize> = Vec::new();
    for slot in 9..45usize {
        let stack = &mut inv[slot];
        if stack.is_empty() || !stack.same_kind(&item) || stack.count >= max_stack {
            continue;
        }
        let moved = (max_stack - stack.count).min(remaining);
        stack.count += moved;
        remaining -= moved;
        if !changed.contains(&slot) {
            changed.push(slot);
        }
        if remaining == 0 {
            return (changed, ItemStack::EMPTY);
        }
    }
    for slot in 9..45usize {
        let stack = &mut inv[slot];
        if !stack.is_empty() {
            continue;
        }
        let moved = max_stack.min(remaining);
        let mut placed = item.clone();
        placed.count = moved;
        *stack = placed;
        remaining -= moved;
        changed.push(slot);
        if remaining == 0 {
            return (changed, ItemStack::EMPTY);
        }
    }
    let mut leftover = item;
    leftover.count = remaining;
    (changed, leftover)
}

/// Inserts `item` into a slot range; returns the leftover.
pub(crate) fn insert_into_range(slots: &mut [ItemStack], (start, end): (usize, usize), item: ItemStack) -> ItemStack {
    if item.is_empty() {
        return item;
    }
    let max_stack = max_stack_for(&item);
    let mut remaining = item.count;
    for slot in start..end {
        let stack = &mut slots[slot];
        if stack.is_empty() || !stack.same_kind(&item) || stack.count >= max_stack {
            continue;
        }
        let moved = (max_stack - stack.count).min(remaining);
        stack.count += moved;
        remaining -= moved;
        if remaining == 0 {
            return ItemStack::EMPTY;
        }
    }
    for slot in start..end {
        let stack = &mut slots[slot];
        if !stack.is_empty() {
            continue;
        }
        let moved = max_stack.min(remaining);
        let mut placed = item.clone();
        placed.count = moved;
        *stack = placed;
        remaining -= moved;
        if remaining == 0 {
            return ItemStack::EMPTY;
        }
    }
    let mut leftover = item;
    leftover.count = remaining;
    leftover
}

pub(crate) fn range_can_fit(slots: &[ItemStack], (start, end): (usize, usize), item: ItemStack) -> bool {
    let max_stack = max_stack_for(&item);
    let mut remaining = item.count;
    for stack in &slots[start..end] {
        if !stack.is_empty() && stack.same_kind(&item) {
            remaining -= (max_stack - stack.count).min(remaining);
        }
    }
    for stack in &slots[start..end] {
        if stack.is_empty() {
            remaining -= max_stack.min(remaining);
        }
    }
    remaining <= 0
}

pub(crate) fn consume_one(stack: &mut ItemStack) {
    if stack.count > 0 {
        stack.count -= 1;
        if stack.count <= 0 {
            *stack = ItemStack::EMPTY;
        }
    }
}

fn consume_grid(slots: &mut [ItemStack], (grid_start, grid_end): (usize, usize)) {
    for slot in grid_start..grid_end {
        let stack = &mut slots[slot];
        if stack.is_empty() {
            continue;
        }
        stack.count -= 1;
        if stack.count <= 0 {
            *stack = ItemStack::EMPTY;
        }
    }
}

/// Computes the crafting result for the grid and stores it in the result slot.
fn recompute_result(slots: &mut [ItemStack], result_slot: usize, grid: (usize, usize), size: usize) {
    let recipe = recipes::match_recipe(&slots[grid.0..grid.1], size).unwrap_or(ItemStack::EMPTY);
    slots[result_slot] = recipe;
}

pub(crate) struct ClickCtx {
    result_slot: Option<usize>,
    /// `(result slot, grid range, grid width)`.
    pub(crate) craft: Option<(usize, (usize, usize), usize)>,
    pub(crate) container_len: usize,
    pub(crate) storage: (usize, usize),
    /// Container slots that reject manual placement (furnace/anvil output etc.).
    pub(crate) blocked_slots: &'static [usize],
    furnace: bool,
    hopper: bool,
    smithing: bool,
}

pub(crate) fn click_context(window: Option<&OpenWindow>) -> ClickCtx {
    match window {
        None => ClickCtx {
            result_slot: Some(0),
            craft: Some((0, (1, 5), 2)),
            container_len: 0,
            storage: (9, 45),
            blocked_slots: &[],
            furnace: false,
            hopper: false,
            smithing: false,
        },
        Some(w) => {
            let len = w.slots.len();
            match w.kind {
                WindowKind::CraftingTable => ClickCtx {
                    result_slot: Some(0),
                    craft: Some((0, (1, 10), 3)),
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Chest => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Furnace => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[2],
                    smithing: false,
                    furnace: true,
                    hopper: false,
                },
                WindowKind::Anvil => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[2],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Brewing => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Enchant => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Hopper => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[],
                    smithing: false,
                    furnace: false,
                    hopper: true,
                },
                WindowKind::Dispenser => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Merchant => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[0, 1, 2],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Stonecutter => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[1],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Smithing => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[3],
                    smithing: true,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Grindstone | WindowKind::Cartography => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[2],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Loom => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[3],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
                WindowKind::Lectern | WindowKind::Beacon => ClickCtx {
                    result_slot: None,
                    craft: None,
                    container_len: len,
                    storage: (len, len + 36),
                    blocked_slots: &[],
                    smithing: false,
                    furnace: false,
                    hopper: false,
                },
            }
        }
    }
}

fn click_pickup(slots: &mut [ItemStack], cursor: &mut ItemStack, click: &WindowClick, ctx: &ClickCtx) {
    if click.slot == -999 {
        // Clicked outside the window: drop the cursor stack (or one item on right click).
        if click.mouse_button == 0 {
            *cursor = ItemStack::EMPTY;
        } else if click.mouse_button == 1 && !cursor.is_empty() {
            cursor.count -= 1;
            if cursor.count <= 0 {
                *cursor = ItemStack::EMPTY;
            }
        }
        return;
    }
    if click.slot < 0 || click.slot as usize >= slots.len() {
        return;
    }
    let slot = click.slot as usize;
    if ctx.blocked_slots.contains(&slot) && !cursor.is_empty() {
        return;
    }
    // Armor slots (5..=8) only accept armor pieces of the matching type.
    if ctx.container_len == 0 && (5..=8).contains(&slot) && !cursor.is_empty() {
        if data::armor_slot(cursor.item_id) != Some(slot - 5) {
            return;
        }
    }
    // Smithing table: slot 0 takes smithing templates, slots 1/2 take base/addition items.
    if ctx.smithing && slot < 3 && !cursor.is_empty() {
        let name = data::item_name(cursor.item_id).unwrap_or("");
        let is_template = name.ends_with("smithing_template");
        let accepted = if slot == 0 { is_template } else { !is_template };
        if !accepted {
            return;
        }
    }
    // Enchanting table lapis slot only accepts lapis lazuli.
    if ctx.container_len == 2 && slot == 1 && !cursor.is_empty() {
        if data::item_name(cursor.item_id) != Some("lapis_lazuli") {
            return;
        }
    }
    if ctx.result_slot == Some(slot) {
        let result = slots[slot].clone();
        if result.is_empty() {
            return;
        }
        if cursor.is_empty() {
            *cursor = result;
            if let Some((_, graph, _)) = ctx.craft {
                consume_grid(slots, graph);
            }
        } else if cursor.same_kind(&result) && cursor.count + result.count <= MAX_STACK {
            cursor.count += result.count;
            if let Some((_, graph, _)) = ctx.craft {
                consume_grid(slots, graph);
            }
        }
        return;
    }
    let target = slots[slot].clone();
    match click.mouse_button {
        0 => {
            if cursor.is_empty() {
                if !target.is_empty() {
                    *cursor = target;
                    slots[slot] = ItemStack::EMPTY;
                }
            } else if target.is_empty() {
                slots[slot] = cursor.clone();
                *cursor = ItemStack::EMPTY;
            } else if target.item_id == cursor.item_id && target.same_kind(cursor) {
                let moved = (MAX_STACK - target.count).min(cursor.count);
                if moved > 0 {
                    slots[slot].count += moved;
                    cursor.count -= moved;
                    if cursor.count <= 0 {
                        *cursor = ItemStack::EMPTY;
                    }
                }
            } else {
                slots[slot] = cursor.clone();
                *cursor = target;
            }
        }
        1 => {
            if cursor.is_empty() {
                if !target.is_empty() {
                    let take = (target.count + 1) / 2;
                    let mut part = target.clone();
                    part.count = take;
                    *cursor = part;
                    slots[slot].count -= take;
                    if slots[slot].count <= 0 {
                        slots[slot] = ItemStack::EMPTY;
                    }
                }
            } else if target.is_empty() {
                let mut one = cursor.clone();
                one.count = 1;
                slots[slot] = one;
                cursor.count -= 1;
                if cursor.count <= 0 {
                    *cursor = ItemStack::EMPTY;
                }
            } else if target.item_id == cursor.item_id && target.same_kind(cursor) && target.count < MAX_STACK {
                slots[slot].count += 1;
                cursor.count -= 1;
                if cursor.count <= 0 {
                    *cursor = ItemStack::EMPTY;
                }
            }
        }
        _ => {}
    }
}

fn click_shift(slots: &mut Vec<ItemStack>, cursor: &mut ItemStack, click: &WindowClick, ctx: &ClickCtx) {
    if click.slot < 0 || click.slot as usize >= slots.len() {
        return;
    }
    let slot = click.slot as usize;
    if ctx.result_slot == Some(slot) {
        // Craft as many times as the inventory can hold.
        if let Some((_, graph, _)) = ctx.craft {
            for _ in 0..MAX_STACK {
                let result = slots[slot].clone();
                if result.is_empty() || !range_can_fit(slots, ctx.storage, result.clone()) {
                    break;
                }
                consume_grid(slots, graph);
                let _ = insert_into_range(slots, ctx.storage, result);
                recompute_result(slots, slot, graph, if ctx.container_len == 0 { 2 } else { 3 });
            }
        }
        return;
    }
    let item = slots[slot].clone();
    if item.is_empty() {
        return;
    }
    let in_player_storage = slot >= ctx.storage.0 && slot < ctx.storage.1;
    if in_player_storage {
        if ctx.container_len > 0 {
            // Move from the player inventory into the container (never into the result slot).
            let start = if ctx.result_slot == Some(0) { 1 } else { 0 };
            let leftover = if ctx.furnace && ctx.container_len == 3 {
                // Furnace: fuel goes to the fuel slot, everything else to the input slot.
                let range = if crate::furnace::fuel_ticks(item.item_id) > 0 {
                    (1, 2)
                } else {
                    (0, 1)
                };
                insert_into_range(slots, range, item)
            } else if ctx.container_len == 3 && ctx.blocked_slots.contains(&2) {
                // Anvil: fill the left input slot first, then the right slot.
                let leftover = insert_into_range(slots, (0, 1), item.clone());
                if leftover.is_empty() {
                    leftover
                } else {
                    insert_into_range(slots, (1, 2), leftover)
                }
            } else if ctx.hopper {
                // Hopper: all 5 slots are plain storage.
                if ctx.container_len >= 5 {
                    insert_into_range(slots, (0, 5), item)
                } else {
                    insert_into_range(slots, (start, ctx.container_len), item)
                }
            } else if ctx.smithing && ctx.container_len == 4 {
                // Smithing table: template -> slot 0, netherite ingot -> addition slot 2,
                // everything else -> base slot 1.
                let name = data::item_name(item.item_id).unwrap_or("");
                let range = if name.ends_with("smithing_template") {
                    (0, 1)
                } else if name == "netherite_ingot" {
                    (2, 3)
                } else {
                    (1, 2)
                };
                insert_into_range(slots, range, item)
            } else if !ctx.blocked_slots.is_empty() {
                // Workstation windows (merchant/stonecutter/smithing/grindstone/...):
                // only the input slots before the blocked result slot accept items.
                let end = ctx
                    .blocked_slots
                    .iter()
                    .copied()
                    .filter(|&b| b >= start)
                    .min()
                    .unwrap_or(ctx.container_len)
                    .min(ctx.container_len);
                insert_into_range(slots, (start, end), item)
            } else if ctx.container_len == 5 {
                // Brewing stand: fuel to slot 4, potions to slots 1..4, else ingredient slot 0.
                let name = data::item_name(item.item_id).unwrap_or("");
                let range = if name == "blaze_powder" {
                    (4, 5)
                } else if name.contains("potion") {
                    (1, 4)
                } else {
                    (0, 1)
                };
                insert_into_range(slots, range, item)
            } else if ctx.container_len == 2 {
                // Enchanting table: lapis to slot 1, items to slot 0.
                let range = if data::item_name(item.item_id) == Some("lapis_lazuli") {
                    (1, 2)
                } else {
                    (0, 1)
                };
                insert_into_range(slots, range, item)
            } else {
                insert_into_range(slots, (start, ctx.container_len), item)
            };
            slots[slot] = leftover;
        } else if slot < 36 {
            // Window 0: main inventory -> hotbar.
            let leftover = insert_into_range(slots, (36, 45), item);
            slots[slot] = leftover;
        } else {
            // Window 0: hotbar -> main inventory.
            let leftover = insert_into_range(slots, (9, 36), item);
            slots[slot] = leftover;
        }
    } else {
        // Container slot or special player slot (grid/armor/offhand): move to storage.
        let leftover = insert_into_range(slots, ctx.storage, item);
        slots[slot] = leftover;
    }
    let _ = cursor;
}

fn click_number(slots: &mut [ItemStack], click: &WindowClick, ctx: &ClickCtx) {
    if !(0..9).contains(&click.mouse_button) {
        return;
    }
    if click.slot < 0 || click.slot as usize >= slots.len() {
        return;
    }
    let slot = click.slot as usize;
    let hotbar = click.mouse_button as usize;
    let hotbar_slot = if ctx.container_len == 0 {
        36 + hotbar
    } else {
        ctx.container_len + 27 + hotbar
    };
    if hotbar_slot >= slots.len() || slot == hotbar_slot {
        return;
    }
    if ctx.blocked_slots.contains(&slot) || ctx.blocked_slots.contains(&hotbar_slot) {
        return;
    }
    if ctx.result_slot == Some(slot) {
        let result = slots[slot].clone();
        if result.is_empty() {
            return;
        }
        let dest = slots[hotbar_slot].clone();
        let max_stack = max_stack_for(&result);
        let fits = dest.is_empty()
            || (dest.same_kind(&result) && dest.count + result.count <= max_stack);
        if fits {
            if let Some((_, graph, _)) = ctx.craft {
                consume_grid(slots, graph);
            }
            slots[hotbar_slot] = if dest.is_empty() {
                result
            } else {
                let mut merged = dest;
                merged.count += result.count;
                merged
            };
        }
        return;
    }
    slots.swap(slot, hotbar_slot);
}

fn click_drop(slots: &mut [ItemStack], click: &WindowClick, ctx: &ClickCtx) {
    if click.slot < 0 || click.slot as usize >= slots.len() {
        return;
    }
    let slot = click.slot as usize;
    if ctx.result_slot == Some(slot) {
        return;
    }
    let target = slots[slot].clone();
    if target.is_empty() {
        return;
    }
    if click.mouse_button == 0 {
        if target.count > 1 {
            slots[slot].count -= 1;
        } else {
            slots[slot] = ItemStack::EMPTY;
        }
    } else {
        slots[slot] = ItemStack::EMPTY;
    }
}

pub(crate) fn apply_click(slots: &mut Vec<ItemStack>, cursor: &mut ItemStack, click: &WindowClick, ctx: &ClickCtx) {
    match click.mode {
        0 => click_pickup(slots, cursor, click, ctx),
        1 => click_shift(slots, cursor, click, ctx),
        2 => click_number(slots, click, ctx),
        4 => click_drop(slots, click, ctx),
        _ => {}
    }
    if let Some((result_slot, graph, size)) = ctx.craft {
        recompute_result(slots, result_slot, graph, size);
    }
}

/// Commits an open window: saves chest contents, returns grid and cursor items to the
/// player's inventory and clears the cursor.
pub fn close_window_into(
    chests: &mut ChestMap,
    inventory: &mut [ItemStack; INVENTORY_SLOTS],
    cursor: &mut ItemStack,
    window: Option<OpenWindow>,
) -> Option<(DimensionKind, BlockPos, [ItemStack; 27])> {
    let mut pending_chest = None;
    if let Some(w) = window {
        match w.kind {
            WindowKind::Chest => {
                if let (Some(pos), Some(dim)) = (w.pos, w.dim) {
                    if w.slots.len() == 27 {
                        let mut slots: [ItemStack; 27] = std::array::from_fn(|_| ItemStack::EMPTY);
                        slots.clone_from_slice(&w.slots);
                        chests.insert((dim, pos), slots.clone());
                        pending_chest = Some((dim, pos, slots));
                    }
                }
            }
            WindowKind::CraftingTable => {
                for item in w.slots.iter().skip(1).take(9) {
                    if !item.is_empty() {
                        let _ = insert_item_into_inventory(inventory, item.clone());
                    }
                }
            }
            WindowKind::Furnace | WindowKind::Brewing | WindowKind::Hopper | WindowKind::Dispenser => {
                // Contents stay in the block's own inventory.
            }
            WindowKind::Anvil => {
                // Return both input slots to the player; the computed result is discarded.
                for item in w.slots.iter().take(2) {
                    if !item.is_empty() {
                        let _ = insert_item_into_inventory(inventory, item.clone());
                    }
                }
            }
            WindowKind::Enchant => {
                for item in w.slots.iter().take(2) {
                    if !item.is_empty() {
                        let _ = insert_item_into_inventory(inventory, item.clone());
                    }
                }
            }
            WindowKind::Merchant => {
                // Merchant slots 0..=2 are ghost previews; real items live in the inventory.
            }
            WindowKind::Stonecutter => {
                if let Some(item) = w.slots.first() {
                    if !item.is_empty() {
                        let _ = insert_item_into_inventory(inventory, item.clone());
                    }
                }
            }
            WindowKind::Smithing => {
                for item in w.slots.iter().take(3) {
                    if !item.is_empty() {
                        let _ = insert_item_into_inventory(inventory, item.clone());
                    }
                }
            }
            WindowKind::Grindstone | WindowKind::Cartography => {
                for item in w.slots.iter().take(2) {
                    if !item.is_empty() {
                        let _ = insert_item_into_inventory(inventory, item.clone());
                    }
                }
            }
            WindowKind::Loom => {
                for item in w.slots.iter().take(3) {
                    if !item.is_empty() {
                        let _ = insert_item_into_inventory(inventory, item.clone());
                    }
                }
            }
            WindowKind::Lectern => {
                // The book in the lectern slot belongs to the lectern and is synced on every
                // click; closing the window does not return it to the player.
            }
            WindowKind::Beacon => {
                if let Some(item) = w.slots.first() {
                    if !item.is_empty() {
                        let _ = insert_item_into_inventory(inventory, item.clone());
                    }
                }
            }
        }
    }
    if !cursor.is_empty() {
        let carried = cursor.clone();
        let _ = insert_item_into_inventory(inventory, carried);
        *cursor = ItemStack::EMPTY;
    }
    pending_chest
}

impl Game {
    /// Sends the full content of the player's current window (or window 0) and the cursor.
    pub fn send_window_content(&self, uuid: &Uuid) {
        let Some(player) = self.players.get(uuid) else {
            return;
        };
        let (items, window_id, state_id) = match &player.open_window {
            Some(w) => {
                let mut items = w.slots.clone();
                items.extend_from_slice(&player.inventory[9..45]);
                (items, w.window_id, w.state_id)
            }
            None => (player.inventory.to_vec(), 0, 0),
        };
        player.send_cb(&cb::SetCursorItem {
            item: player.cursor.clone(),
        });
        player.send_cb(&cb::ContainerSetContent {
            window_id,
            state_id,
            items,
            carried: player.cursor.clone(),
        });
    }

    /// Gives an item to a player, merging into the inventory and syncing the client.
    pub fn add_item_to_player(&mut self, uuid: &Uuid, item_id: i32, count: i32) {
        if count <= 0 || !data::is_valid_item(item_id) {
            return;
        }
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        let (changed, _leftover) =
            insert_item_into_inventory(&mut player.inventory, ItemStack::new(item_id, count));
        if changed.is_empty() {
            return;
        }
        if player.open_window.is_some() {
            // The inventory slots are part of the open window payload; resync everything.
            let _ = player;
            self.send_window_content(uuid);
        } else if let Some(player) = self.players.get(uuid) {
            for slot in changed {
                player.send_cb(&cb::SetPlayerInventory {
                    slot: slot as i32,
                    item: player.inventory[slot].clone(),
                });
            }
        }
    }

    /// Opens the 3×3 crafting table window for a player.
    pub fn open_crafting_table(&mut self, uuid: &Uuid) {
        let pending = {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            let pending = if let Some(old) = player.open_window.take() {
                player.send_cb(&cb::CloseContainer {
                    window_id: old.window_id,
                });
                close_window_into(&mut self.chests, &mut player.inventory, &mut player.cursor, Some(old))
            } else {
                None
            };
            player.next_window_id = player.next_window_id.wrapping_add(1).max(1);
            let window_id = player.next_window_id;
            player.open_window = Some(OpenWindow {
                window_id,
                kind: WindowKind::CraftingTable,
                state_id: 0,
                slots: vec![ItemStack::EMPTY; 10],
                pos: None,
                dim: None,
                vehicle: None,
                rename: String::new(),
            });
            player.send_cb(&cb::OpenScreen {
                window_id,
                inventory_type: data::menu_id("crafting").unwrap_or(12),
                title: text::plain_text_nbt("Crafting"),
            });
            pending
        };
        if let Some((dim, pos, slots)) = pending {
            self.store_chest_slots(dim, pos, &slots);
        }
        self.send_window_content(uuid);
    }

    /// Opens a chest at `pos`, loading its stored contents.
    pub fn open_chest(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        let slots = self.load_chest_slots(dim, pos);
        self.persist_cached_chest(dim, pos);
        let block = data::block_name(self.world.get_block(dim, pos.x, pos.y, pos.z));
        let title = match block {
            "barrel" => "Barrel",
            "trapped_chest" => "Trapped Chest",
            _ => "Chest",
        };
        let pending = {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            let pending = if let Some(old) = player.open_window.take() {
                player.send_cb(&cb::CloseContainer {
                    window_id: old.window_id,
                });
                close_window_into(&mut self.chests, &mut player.inventory, &mut player.cursor, Some(old))
            } else {
                None
            };
            player.next_window_id = player.next_window_id.wrapping_add(1).max(1);
            let window_id = player.next_window_id;
            player.open_window = Some(OpenWindow {
                window_id,
                kind: WindowKind::Chest,
                state_id: 0,
                slots: slots.to_vec(),
                pos: Some(pos),
                dim: Some(dim),
                vehicle: None,
                rename: String::new(),
            });
            player.send_cb(&cb::OpenScreen {
                window_id,
                inventory_type: data::menu_id("generic_9x3").unwrap_or(2),
                title: text::plain_text_nbt(title),
            });
            pending
        };
        if let Some((d, p, s)) = pending {
            self.store_chest_slots(d, p, &s);
        }
        self.send_window_content(uuid);
    }

    /// Opens the anvil window for a player.
    pub fn open_anvil(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        let pending = {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            let pending = if let Some(old) = player.open_window.take() {
                player.send_cb(&cb::CloseContainer {
                    window_id: old.window_id,
                });
                close_window_into(&mut self.chests, &mut player.inventory, &mut player.cursor, Some(old))
            } else {
                None
            };
            player.next_window_id = player.next_window_id.wrapping_add(1).max(1);
            let window_id = player.next_window_id;
            player.open_window = Some(OpenWindow {
                window_id,
                kind: WindowKind::Anvil,
                state_id: 0,
                slots: vec![ItemStack::EMPTY; 3],
                pos: Some(pos),
                dim: Some(dim),
                vehicle: None,
                rename: String::new(),
            });
            player.send_cb(&cb::OpenScreen {
                window_id,
                inventory_type: data::menu_id("anvil").unwrap_or(8),
                title: text::plain_text_nbt("Anvil"),
            });
            player.send_cb(&cb::ContainerSetData {
                window_id,
                property: 0,
                value: 0,
            });
            pending
        };
        if let Some((d, p, s)) = pending {
            self.store_chest_slots(d, p, &s);
        }
        self.send_window_content(uuid);
    }

    /// Handles the anvil rename text field update.
    pub fn handle_rename_item(&mut self, uuid: &Uuid, name: &str) {
        let updated = {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            let Some(w) = player.open_window.as_mut() else {
                return;
            };
            if w.kind != WindowKind::Anvil {
                return;
            }
            w.rename = name.chars().take(50).collect();
            let eval = crate::anvil::evaluate(&w.slots[0], &w.slots[1], &w.rename);
            w.slots[2] = eval.result;
            let window_id = w.window_id;
            player.send_cb(&cb::ContainerSetData {
                window_id,
                property: 0,
                value: eval.cost,
            });
            true
        };
        if updated {
            self.send_window_content(uuid);
        }
    }

    /// Handles a `window_click` packet from a player.
    pub fn handle_window_click(&mut self, uuid: &Uuid, click: &WindowClick) {
        let Some(mut player) = self.players.remove(uuid) else {
            return;
        };
        self.handle_window_click_inner(&mut player, click);
        self.players.insert(*uuid, player);
        self.send_window_content(uuid);
    }

    fn handle_window_click_inner(&mut self, player: &mut Player, click: &WindowClick) {
        if player.dead {
            return;
        }
        let kind = player.open_window.as_ref().map(|w| w.kind);
        let expected_id = player.open_window.as_ref().map_or(0, |w| w.window_id);
        if click.window_id != expected_id {
            return;
        }
        if let Some(w) = player.open_window.as_ref() {
            if click.state_id != w.state_id {
                return;
            }
        }
        if kind == Some(WindowKind::Anvil) {
            self.anvil_click(player, click);
            return;
        }
        if kind == Some(WindowKind::Merchant) {
            crate::merchant::merchant_click(self, player, click);
            return;
        }
        if matches!(
            kind,
            Some(WindowKind::Stonecutter | WindowKind::Smithing | WindowKind::Grindstone)
        ) {
            crate::workstations::workstation_click(self, player, click);
            return;
        }
        let Some(mut window) = player.open_window.take() else {
            // Player inventory window 0.
            let ctx = click_context(None);
            let mut slots = player.inventory.to_vec();
            let mut cursor = player.cursor.clone();
            apply_click(&mut slots, &mut cursor, click, &ctx);
            if slots.len() == INVENTORY_SLOTS {
                player.inventory.clone_from_slice(&slots[..INVENTORY_SLOTS]);
                player.cursor = cursor;
            }
            return;
        };
        let ctx = click_context(Some(&window));
        let n = window.slots.len();
        let mut slots = window.slots.clone();
        slots.extend_from_slice(&player.inventory[9..45]);
        let mut cursor = player.cursor.clone();
        apply_click(&mut slots, &mut cursor, click, &ctx);
        if slots.len() == n + 36 {
            window.slots.clone_from_slice(&slots[..n]);
            player.inventory[9..45].clone_from_slice(&slots[n..]);
            window.state_id = window.state_id.wrapping_add(1);
        }
        player.cursor = cursor;
        let window_kind = window.kind;
        let dim = window.dim;
        let pos = window.pos;
        let vehicle_id = window.vehicle;
        let window_id = window.window_id;
        player.open_window = Some(window);
        match window_kind {
            WindowKind::Chest => {
                if let (Some(dim), Some(pos)) = (dim, pos) {
                    if let Some(w) = player.open_window.as_ref() {
                        if w.slots.len() == 27 {
                            let mut stored: [ItemStack; 27] =
                                std::array::from_fn(|_| ItemStack::EMPTY);
                            stored.clone_from_slice(&w.slots);
                            self.store_chest_slots(dim, pos, &stored);
                        }
                    }
                } else if let (Some(vehicle_id), Some(w)) = (vehicle_id, player.open_window.as_ref()) {
                    if let Some(vehicle) = self.vehicles.get_mut(&vehicle_id) {
                        if vehicle.slots.len() == w.slots.len() {
                            vehicle.slots.clone_from_slice(&w.slots);
                        }
                    }
                }
            }
            WindowKind::Furnace => {
                if let (Some(dim), Some(pos)) = (dim, pos) {
                    self.apply_furnace_click(player, dim, pos, window_id);
                    if let Some(w) = player.open_window.as_ref() {
                        if let Some(state) = self.furnaces.get(&(dim, pos)) {
                            crate::furnace::send_furnace_progress(player, w.window_id, state);
                        }
                    }
                }
            }
            WindowKind::Brewing => {
                if let (Some(dim), Some(pos)) = (dim, pos) {
                    self.apply_brewing_click(player, dim, pos, window_id);
                }
            }
            WindowKind::Enchant => {
                crate::enchanting::refresh_offers_with_player(self, player);
            }
            WindowKind::Hopper => {
                if let (Some(dim), Some(pos)) = (dim, pos) {
                    self.apply_hopper_click(player, dim, pos, window_id);
                } else if let (Some(vehicle_id), Some(w)) = (vehicle_id, player.open_window.as_ref()) {
                    if let Some(vehicle) = self.vehicles.get_mut(&vehicle_id) {
                        if vehicle.slots.len() == w.slots.len() {
                            vehicle.slots.clone_from_slice(&w.slots);
                        }
                    }
                }
            }
            WindowKind::Dispenser => {
                if let (Some(dim), Some(pos)) = (dim, pos) {
                    self.apply_dispenser_click(player, dim, pos, window_id);
                }
            }
            WindowKind::Lectern => {
                if let (Some(dim), Some(pos)) = (dim, pos) {
                    let book = player
                        .open_window
                        .as_ref()
                        .and_then(|w| w.slots.first())
                        .filter(|stack| !stack.is_empty())
                        .cloned();
                    self.set_lectern_book(dim, pos, book);
                }
            }
            _ => {}
        }
    }

    fn anvil_click(&mut self, player: &mut Player, click: &WindowClick) {
        let Some(mut window) = player.open_window.take() else {
            return;
        };
        if window.kind != WindowKind::Anvil {
            player.open_window = Some(window);
            return;
        }
        let mut slots = window.slots.clone();
        slots.extend_from_slice(&player.inventory[9..45]);
        let mut cursor = player.cursor.clone();
        if click.slot == 2 {
            match click.mode {
                0 | 1 => {
                    let eval = crate::anvil::evaluate(&slots[0], &slots[1], &window.rename);
                    if !eval.result.is_empty() {
                        let creative = player.game_mode == GameMode::Creative.as_i32();
                        let affordable = creative
                            || (eval.cost < 40 && player.experience_level >= eval.cost);
                        let target_ok = if click.mode == 0 {
                            cursor.is_empty()
                                || (cursor.same_kind(&eval.result)
                                    && cursor.count + eval.result.count
                                        <= data::max_stack_size(eval.result.item_id))
                        } else {
                            range_can_fit(&slots, (3, 39), eval.result.clone())
                        };
                        if affordable && target_ok {
                            let paid = if creative || eval.cost <= 0 {
                                true
                            } else {
                                crate::effects::consume_player_levels(player, eval.cost)
                            };
                            if paid {
                                consume_one(&mut slots[0]);
                                if eval.right_consume > 0 {
                                    let take = eval.right_consume.min(slots[1].count);
                                    slots[1].count -= take;
                                    if slots[1].count <= 0 {
                                        slots[1] = ItemStack::EMPTY;
                                    }
                                }
                                if click.mode == 0 {
                                    if cursor.is_empty() {
                                        cursor = eval.result;
                                    } else {
                                        cursor.count += eval.result.count;
                                    }
                                } else {
                                    let _ = insert_into_range(&mut slots, (3, 39), eval.result);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        } else {
            let ctx = click_context(Some(&window));
            apply_click(&mut slots, &mut cursor, click, &ctx);
        }
        window.slots.clone_from_slice(&slots[..3]);
        player.inventory[9..45].clone_from_slice(&slots[3..39]);
        let eval = crate::anvil::evaluate(&window.slots[0], &window.slots[1], &window.rename);
        window.slots[2] = eval.result;
        window.state_id = window.state_id.wrapping_add(1);
        player.cursor = cursor;
        let window_id = window.window_id;
        player.open_window = Some(window);
        player.send_cb(&cb::ContainerSetData {
            window_id,
            property: 0,
            value: eval.cost,
        });
    }

    /// Handles the client closing its open window.
    pub fn handle_container_close(&mut self, uuid: &Uuid, window_id: i32) {
        let pending = {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            let matches = player.open_window.as_ref().is_some_and(|w| w.window_id == window_id);
            if !matches {
                return;
            }
            let window = player.open_window.take();
            let pending = close_window_into(&mut self.chests, &mut player.inventory, &mut player.cursor, window);
            let items = player.inventory.to_vec();
            player.send_cb(&cb::SetCursorItem {
                item: ItemStack::EMPTY,
            });
            player.send_cb(&cb::ContainerSetContent {
                window_id: 0,
                state_id: 0,
                items,
                carried: ItemStack::EMPTY,
            });
            pending
        };
        if let Some((dim, pos, slots)) = pending {
            self.store_chest_slots(dim, pos, &slots);
        }
    }

    /// Closes any open window of a player (used on death, dimension travel and disconnect).
    /// The caller is responsible for syncing the inventory if the player stays online.
    pub fn close_player_window(&mut self, player: &mut Player) {
        if let Some(window) = player.open_window.take() {
            let _ = close_window_into(&mut self.chests, &mut player.inventory, &mut player.cursor, Some(window));
        } else if !player.cursor.is_empty() {
            let carried = player.cursor.clone();
            let _ = insert_item_into_inventory(&mut player.inventory, carried);
            player.cursor = ItemStack::EMPTY;
        }
    }
}
