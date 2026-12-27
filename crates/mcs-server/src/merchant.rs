//! Villager trading: offer list, merchant window (`merchant`), trade selection
//! (`select_trade`) and result-slot clicks that consume inputs and award experience.

use std::collections::HashMap;

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::{ItemStack, SelectTrade, UseEntity, WindowClick};
use uuid::Uuid;

use crate::containers::{self, OpenWindow, WindowKind};
use crate::game::{Game, GameMode, Player};

/// One villager offer (emerald-style barter: input1 (+ optional input2) -> output).
#[derive(Debug, Clone)]
pub struct MerchantOffer {
    /// Villager level (1..=5) required before this offer is shown.
    pub min_level: i32,
    pub input1: (i32, i32),
    pub input2: Option<(i32, i32)>,
    pub output: ItemStack,
    pub max_uses: i32,
    pub xp: i32,
}

/// Per-player trading session kept while the merchant window is in use.
#[derive(Debug, Clone, Default)]
pub struct MerchantSession {
    pub offers: Vec<MerchantOffer>,
    pub uses: Vec<i32>,
    /// Index into the unlocked (visible) offer list.
    pub selected: usize,
    /// `day_time / 12000` of the last restock (villagers restock twice a day).
    pub restock_period: i64,
}

fn offer(
    min_level: i32,
    input1: (&str, i32),
    input2: Option<(&str, i32)>,
    output: (&str, i32),
    max_uses: i32,
    xp: i32,
) -> Option<MerchantOffer> {
    Some(MerchantOffer {
        min_level,
        input1: (data::item_id(input1.0)?, input1.1),
        input2: match input2 {
            Some((name, count)) => Some((data::item_id(name)?, count)),
            None => None,
        },
        output: ItemStack::new(data::item_id(output.0)?, output.1),
        max_uses,
        xp,
    })
}

/// Default villager offers grouped by the villager level that unlocks them.
pub fn default_villager_offers() -> Vec<MerchantOffer> {
    [
        offer(1, ("wheat", 20), None, ("emerald", 1), 16, 2),
        offer(1, ("emerald", 1), None, ("bread", 6), 16, 1),
        offer(2, ("potato", 16), None, ("emerald", 1), 16, 2),
        offer(2, ("emerald", 1), Some(("book", 1)), ("bookshelf", 1), 12, 5),
        offer(3, ("carrot", 20), None, ("emerald", 1), 16, 2),
        offer(3, ("emerald", 1), None, ("baked_potato", 6), 16, 1),
        offer(4, ("emerald", 1), Some(("glass_pane", 1)), ("glowstone", 4), 12, 5),
        offer(4, ("emerald", 2), None, ("gold_ingot", 4), 8, 3),
        offer(5, ("emerald", 3), None, ("diamond", 1), 12, 10),
        offer(5, ("emerald", 8), None, ("diamond_block", 1), 4, 15),
    ]
    .into_iter()
    .flatten()
    .collect()
}

impl MerchantSession {
    pub fn new(restock_period: i64) -> Self {
        let offers = default_villager_offers();
        let uses = vec![0; offers.len()];
        MerchantSession {
            offers,
            uses,
            selected: 0,
            restock_period,
        }
    }

    /// Resets all trade uses when a new half-day period starts.
    pub fn restock_if_due(&mut self, period: i64) -> bool {
        if period != self.restock_period {
            self.restock_period = period;
            for uses in &mut self.uses {
                *uses = 0;
            }
            true
        } else {
            false
        }
    }

    pub fn experience(&self) -> i32 {
        self.uses
            .iter()
            .enumerate()
            .map(|(i, uses)| uses * self.offers.get(i).map_or(0, |o| o.xp))
            .sum()
    }

    /// Villager level 1..=5 derived from the experience earned so far.
    pub fn level(&self) -> i32 {
        (1 + self.experience() / 10).clamp(1, 5)
    }

    pub fn uses_of(&self, index: usize) -> i32 {
        self.uses.get(index).copied().unwrap_or(0)
    }

    /// Global offer indices unlocked at the current villager level.
    pub fn visible(&self) -> Vec<usize> {
        let level = self.level();
        self.offers
            .iter()
            .enumerate()
            .filter(|(_, offer)| offer.min_level <= level)
            .map(|(i, _)| i)
            .collect()
    }

    /// The currently selected unlocked offer and its global index.
    pub fn selected_offer(&self) -> Option<(&MerchantOffer, usize)> {
        let global = *self.visible().get(self.selected)?;
        self.offers.get(global).map(|offer| (offer, global))
    }
}

/// Builds the `trade_list` packet for a merchant window (only unlocked offers).
pub fn trade_list_packet(window_id: i32, session: &MerchantSession) -> cb::TradeList {
    cb::TradeList {
        window_id,
        trades: session
            .visible()
            .into_iter()
            .filter_map(|i| {
                let offer = session.offers.get(i)?;
                Some(cb::TradeOffer {
                    input1: cb::TradeOfferInput {
                        item_id: offer.input1.0,
                        count: offer.input1.1,
                    },
                    output: offer.output.clone(),
                    input2: offer.input2.map(|(item_id, count)| cb::TradeOfferInput { item_id, count }),
                    disabled: session.uses_of(i) >= offer.max_uses,
                    uses: session.uses_of(i),
                    max_uses: offer.max_uses,
                    xp: offer.xp,
                    special_price: 0,
                    price_multiplier: 0.05,
                    demand: 0,
                })
            })
            .collect(),
        villager_level: session.level(),
        experience: session.experience(),
        is_regular_villager: true,
        can_restock: true,
    }
}

/// Fills the three merchant slots with the selected offer's required inputs/output.
fn preview_for(session: &MerchantSession, slots: &mut [ItemStack]) {
    let mut preview = vec![ItemStack::EMPTY; 3];
    if let Some((offer, index)) = session.selected_offer() {
        if session.uses_of(index) < offer.max_uses {
            preview[0] = ItemStack::new(offer.input1.0, offer.input1.1);
            preview[1] = match offer.input2 {
                Some((id, count)) => ItemStack::new(id, count),
                None => ItemStack::EMPTY,
            };
            preview[2] = offer.output.clone();
        }
    }
    slots[..3].clone_from_slice(&preview);
}

/// Total count of `item_id` in the player's main inventory and hotbar (slots 9..45).
fn inventory_count(inventory: &[ItemStack], item_id: i32) -> i32 {
    inventory[9..45]
        .iter()
        .filter(|stack| stack.item_id == item_id && !stack.is_empty())
        .map(|stack| stack.count)
        .sum()
}

/// Removes `count` items of `item_id` from the player's main inventory and hotbar.
fn consume_from_inventory(inventory: &mut [ItemStack; crate::game::INVENTORY_SLOTS], item_id: i32, mut count: i32) {
    for stack in inventory[9..45].iter_mut() {
        if stack.item_id != item_id || stack.is_empty() {
            continue;
        }
        let take = stack.count.min(count);
        stack.count -= take;
        count -= take;
        if stack.count <= 0 {
            *stack = ItemStack::EMPTY;
        }
        if count <= 0 {
            break;
        }
    }
}

/// Whether the selected offer's inputs are all present in the player's inventory.
fn can_afford(inventory: &[ItemStack], session: &MerchantSession) -> bool {
    let Some((offer, index)) = session.selected_offer() else {
        return false;
    };
    if session.uses_of(index) >= offer.max_uses {
        return false;
    }
    let mut need: Vec<(i32, i32)> = vec![offer.input1];
    if let Some(second) = offer.input2 {
        if let Some(entry) = need.iter_mut().find(|(id, _)| *id == second.0) {
            entry.1 += second.1;
        } else {
            need.push(second);
        }
    }
    need.iter()
        .all(|&(item_id, count)| inventory_count(inventory, item_id) >= count)
}

/// Whether the player inventory can hold `item` without leftovers.
fn inventory_can_fit(inventory: &[ItemStack; crate::game::INVENTORY_SLOTS], item: &ItemStack) -> bool {
    let mut copy = inventory.clone();
    let (_, leftover) = containers::insert_item_into_inventory(&mut copy, item.clone());
    leftover.is_empty()
}

impl Game {
    /// Opens the merchant window for a player, sending the offer list.
    pub fn open_merchant(&mut self, uuid: &Uuid) {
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
            if let Some((cdim, cpos, slots)) = containers::close_window_into(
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
        let period = self.world.day_time.div_euclid(12_000);
        let session = self.merchant_sessions.entry(*uuid).or_insert_with(|| MerchantSession::new(period));
        session.restock_if_due(period);
        session.selected = 0;
        let session_snapshot = session.clone();
        let mut slots = vec![ItemStack::EMPTY; 3];
        preview_for(&session_snapshot, &mut slots);
        player.open_window = Some(OpenWindow {
            window_id,
            kind: WindowKind::Merchant,
            state_id: 0,
            slots,
            pos: None,
            dim: None,
            vehicle: None,
            rename: String::new(),
        });
        player.send_cb(&cb::OpenScreen {
            window_id,
            inventory_type: data::menu_id("merchant").unwrap_or(19),
            title: crate::text::plain_text_nbt("Villager"),
        });
        player.send_cb(&trade_list_packet(window_id, &session_snapshot));
        self.players.insert(*uuid, player);
        self.send_window_content(uuid);
    }

    /// Handles `select_trade`: switches the selected offer and refreshes the input slots.
    pub fn handle_select_trade(&mut self, uuid: &Uuid, packet: &SelectTrade) {
        let Some(window_id) = self
            .players
            .get(uuid)
            .and_then(|p| p.open_window.as_ref())
            .filter(|w| w.kind == WindowKind::Merchant)
            .map(|w| w.window_id)
        else {
            return;
        };
        let Some(session) = self.merchant_sessions.get_mut(uuid) else {
            return;
        };
        if packet.slot < 0 || packet.slot as usize >= session.visible().len() {
            return;
        }
        session.selected = packet.slot as usize;
        let session_snapshot = session.clone();
        if let Some(player) = self.players.get_mut(uuid) {
            if let Some(window) = player.open_window.as_mut() {
                if window.window_id == window_id {
                    preview_for(&session_snapshot, &mut window.slots);
                    window.state_id = window.state_id.wrapping_add(1);
                }
            }
        }
        self.send_window_content(uuid);
    }
}

/// Handles clicks inside a merchant window. Slots 0..=2 are ghost display slots: the
/// required inputs are consumed from the player's inventory when the result is taken.
pub fn merchant_click(game: &mut Game, player: &mut Player, click: &WindowClick) {
    let Some(mut window) = player.open_window.take() else {
        return;
    };
    if window.kind != WindowKind::Merchant {
        player.open_window = Some(window);
        return;
    }
    let session = game
        .merchant_sessions
        .get(&player.uuid)
        .cloned()
        .unwrap_or_default();
    let mut traded_xp = 0;
    if click.slot < 3 {
        if click.slot == 2 && matches!(click.mode, 0 | 1) {
            if let Some((offer, offer_index)) = session
                .selected_offer()
                .map(|(offer, index)| (offer.clone(), index))
            {
                if can_afford(&player.inventory, &session) {
                    let result = offer.output.clone();
                    let fits = if click.mode == 0 {
                        player.cursor.is_empty()
                            || (player.cursor.same_kind(&result)
                                && player.cursor.count + result.count
                                    <= data::max_stack_size(result.item_id))
                    } else {
                        inventory_can_fit(&player.inventory, &result)
                    };
                    if fits {
                        consume_from_inventory(
                            &mut player.inventory,
                            offer.input1.0,
                            offer.input1.1,
                        );
                        if let Some((item_id, count)) = offer.input2 {
                            consume_from_inventory(&mut player.inventory, item_id, count);
                        }
                        if click.mode == 0 {
                            if player.cursor.is_empty() {
                                player.cursor = result;
                            } else {
                                player.cursor.count += result.count;
                            }
                        } else {
                            let _ = containers::insert_item_into_inventory(
                                &mut player.inventory,
                                result,
                            );
                        }
                        if let Some(session) = game.merchant_sessions.get_mut(&player.uuid) {
                            if let Some(uses) = session.uses.get_mut(offer_index) {
                                *uses += 1;
                            }
                        }
                        traded_xp = offer.xp;
                    }
                }
            }
        }
    } else {
        // Regular inventory/container clicks on the player's own slots (window slots 3..39).
        let mut slots = window.slots.clone();
        slots.extend_from_slice(&player.inventory[9..45]);
        let mut cursor = player.cursor.clone();
        let ctx = containers::click_context(Some(&window));
        containers::apply_click(&mut slots, &mut cursor, click, &ctx);
        player.inventory[9..45].clone_from_slice(&slots[3..39]);
        player.cursor = cursor;
    }
    if traded_xp > 0 && player.game_mode != GameMode::Creative.as_i32() {
        crate::effects::add_player_experience(player, traded_xp);
    }
    let session = game
        .merchant_sessions
        .get(&player.uuid)
        .cloned()
        .unwrap_or_default();
    preview_for(&session, &mut window.slots);
    window.state_id = window.state_id.wrapping_add(1);
    let window_id = window.window_id;
    player.open_window = Some(window);
    player.send_cb(&trade_list_packet(window_id, &session));
}

/// Right-clicking a villager opens the merchant window.
pub fn handle_use_entity(game: &mut Game, uuid: &Uuid, packet: &UseEntity) {
    if packet.hand != 0 {
        return;
    }
    let Some((px, py, pz, dim, dead)) = game
        .players
        .get(uuid)
        .map(|p| (p.x, p.y, p.z, p.dim, p.dead))
    else {
        return;
    };
    if dead {
        return;
    }
    let Some(mob) = game.mobs.get(&packet.target) else {
        return;
    };
    if mob.kind != crate::mobs::MobKind::Villager || mob.dim != dim {
        return;
    }
    let dx = mob.x - px;
    let dy = mob.y - (py + 1.0);
    let dz = mob.z - pz;
    if dx * dx + dy * dy + dz * dz > 6.0 * 6.0 {
        return;
    }
    game.open_merchant(uuid);
}

/// Removes a player's trading session (called when they disconnect).
pub fn clear_session(sessions: &mut HashMap<Uuid, MerchantSession>, uuid: &Uuid) {
    sessions.remove(uuid);
}
