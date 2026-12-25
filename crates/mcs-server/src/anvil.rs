//! Anvil logic: durability repair/combination, enchantment merging, renaming and level
//! cost calculation.

use mcs_data as data;
use mcs_protocol::packet::play::sb::ItemStack;

/// Result of evaluating an anvil's two input slots and rename field.
#[derive(Debug, Clone)]
pub struct AnvilResult {
    pub result: ItemStack,
    pub cost: i32,
    /// Number of items consumed from the right slot when taking the result.
    pub right_consume: i32,
}

const MAX_LEVELS: [i32; 43] = [
    1, 5, 1, 4, 4, 1, 5, 3, 5, 4, 2, 4, 1, 3, 2, 5, 1, 2, 3, 3, 3, 3, 3, 1, 1, 4, 5, 4, 4, 2,
    3, 3, 3, 5, 1, 5, 3, 3, 3, 3, 3, 1, 3,
];

const EXCLUSIONS: &[(i32, i32)] = &[
    (1, 4), (1, 6), (1, 15), (1, 33), (1, 35),
    (3, 11), (3, 27), (3, 28),
    (4, 6), (4, 15), (4, 33), (4, 35),
    (5, 32),
    (6, 15), (6, 33), (6, 35),
    (7, 14),
    (11, 27), (11, 28),
    (13, 34),
    (15, 33), (15, 35),
    (16, 23),
    (19, 32),
    (24, 25),
    (27, 28),
    (33, 35),
];

pub fn excluded(a: i32, b: i32) -> bool {
    EXCLUSIONS
        .iter()
        .any(|&(x, y)| (x == a && y == b) || (x == b && y == a))
}

/// Maximum level of an enchantment id.
pub fn enchantment_max_level(id: i32) -> i32 {
    if id < 0 {
        return 1;
    }
    MAX_LEVELS.get(id as usize).copied().unwrap_or(1)
}

pub fn enchantment_name(id: i32) -> &'static str {
    match id {
        0 => "aqua_affinity",
        1 => "bane_of_arthropods",
        2 => "binding_curse",
        3 => "blast_protection",
        4 => "breach",
        5 => "channeling",
        6 => "density",
        7 => "depth_strider",
        8 => "efficiency",
        9 => "feather_falling",
        10 => "fire_aspect",
        11 => "fire_protection",
        12 => "flame",
        13 => "fortune",
        14 => "frost_walker",
        15 => "impaling",
        16 => "infinity",
        17 => "knockback",
        18 => "looting",
        19 => "loyalty",
        20 => "luck_of_the_sea",
        21 => "lunge",
        22 => "lure",
        23 => "mending",
        24 => "multishot",
        25 => "piercing",
        26 => "power",
        27 => "projectile_protection",
        28 => "protection",
        29 => "punch",
        30 => "quick_charge",
        31 => "respiration",
        32 => "riptide",
        33 => "sharpness",
        34 => "silk_touch",
        35 => "smite",
        36 => "soul_speed",
        37 => "sweeping_edge",
        38 => "swift_sneak",
        39 => "thorns",
        40 => "unbreaking",
        41 => "vanishing_curse",
        42 => "wind_burst",
        _ => "unknown",
    }
}

fn merge_enchantments(target: &mut Vec<(i32, i32)>, incoming: &[(i32, i32)], cost: &mut i32) -> bool {
    let mut changed = false;
    for &(id, level) in incoming {
        if level <= 0 {
            continue;
        }
        if target.iter().any(|&(e, _)| e != id && excluded(e, id)) {
            continue;
        }
        let max_level = enchantment_max_level(id);
        if let Some((_, current)) = target.iter_mut().find(|(e, _)| *e == id) {
            let new_level = if *current == level {
                (*current + 1).min(max_level)
            } else {
                (*current).max(level).min(max_level)
            };
            if new_level != *current {
                *current = new_level;
                *cost += new_level;
                changed = true;
            }
        } else if level <= max_level {
            target.push((id, level));
            target.sort_by_key(|(e, _)| *e);
            *cost += level;
            changed = true;
        }
    }
    changed
}

/// Evaluates the anvil inputs and rename text, returning the result stack and level cost.
pub fn evaluate(left: &ItemStack, right: &ItemStack, rename: &str) -> AnvilResult {
    let empty = AnvilResult {
        result: ItemStack::EMPTY,
        cost: 0,
        right_consume: 0,
    };
    if left.is_empty() {
        return empty;
    }
    let mut result = left.clone();
    result.count = 1;
    let mut cost = 0i32;
    let mut right_consume = 0i32;
    let mut operation = false;
    let max_dur = data::max_durability(left.item_id);

    if !right.is_empty() {
        if right.item_id == left.item_id && max_dur > 0 {
            // Combine two tools/armor pieces: sum remaining durability plus a 12% bonus.
            let bonus = (max_dur as f32 * 0.12).floor() as i32;
            result.damage = (left.damage + right.damage - max_dur - bonus).max(0);
            merge_enchantments(&mut result.enchantments, &right.enchantments, &mut cost);
            right_consume = 1;
            cost += 2;
            operation = true;
        } else if right.item_id == left.item_id || data::item_name(right.item_id) == Some("enchanted_book") {
            // Same item type without durability or an enchanted book: merge enchantments.
            let merged = merge_enchantments(&mut result.enchantments, &right.enchantments, &mut cost);
            if merged {
                right_consume = 1;
                cost += 2;
                operation = true;
            } else if right.item_id == left.item_id && !right.enchantments.is_empty() {
                // Incompatible enchantments only: the right item is consumed without change.
                right_consume = 1;
                operation = true;
            } else {
                return empty;
            }
        } else if max_dur > 0 && data::repair_items(left.item_id).contains(&right.item_id) {
            // Repair with a material: each unit restores 25% of max durability.
            let per = ((max_dur as f32 * 0.25).ceil() as i32).max(1);
            let need = ((left.damage + per - 1) / per).max(1).min(right.count);
            result.damage = (left.damage - per * need).max(0);
            right_consume = need;
            cost += need;
            operation = true;
        } else {
            return empty;
        }
    }

    let trimmed: String = rename.trim().chars().take(50).collect();
    let rename_changed = !trimmed.is_empty() && left.custom_name.as_deref() != Some(trimmed.as_str());
    if rename_changed {
        result.custom_name = Some(trimmed);
        cost += 1;
        operation = true;
    }

    if operation {
        cost += left.repair_cost + right.repair_cost;
        result.repair_cost = left.repair_cost.max(right.repair_cost) * 2 + 1;
    }

    AnvilResult {
        result,
        cost,
        right_consume,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::new(data::item_id(name).unwrap(), count)
    }

    #[test]
    fn repairs_combines_and_renames() {
        let max = data::max_durability(data::item_id("diamond_pickaxe").unwrap());
        let a = stack("diamond_pickaxe", 1).with_damage(max / 2);
        let b = stack("diamond_pickaxe", 1).with_damage(max / 2);
        let res = evaluate(&a, &b, "");
        assert_eq!(res.result.item_id, data::item_id("diamond_pickaxe").unwrap());
        assert!(res.result.damage < max / 2, "combining lowers damage");
        assert_eq!(res.right_consume, 1);
        assert!(res.cost >= 2);

        // Repair material.
        let damaged = stack("iron_pickaxe", 1).with_damage(200);
        let ingot = stack("iron_ingot", 3);
        let res = evaluate(&damaged, &ingot, "");
        assert_eq!(res.result.item_id, data::item_id("iron_pickaxe").unwrap());
        assert!(res.result.damage < damaged.damage);
        assert!(res.right_consume >= 1 && res.right_consume <= 3);

        // Rename only.
        let a = stack("diamond_sword", 1);
        let res = evaluate(&a, &ItemStack::EMPTY, "Excalibur");
        assert_eq!(res.result.custom_name.as_deref(), Some("Excalibur"));
        assert_eq!(res.cost, 1);
        assert_eq!(res.result.repair_cost, 1);
        assert_eq!(res.right_consume, 0);

        // Enchantment merge.
        let mut sword = stack("diamond_sword", 1).with_enchantment(33, 2);
        let book = stack("enchanted_book", 1).with_enchantment(33, 2).with_enchantment(40, 1);
        let res = evaluate(&sword, &book, "");
        assert!(res.result.enchantments.contains(&(33, 3)));
        assert!(res.result.enchantments.contains(&(40, 1)));
        assert_eq!(res.right_consume, 1);

        // Invalid combination.
        sword = stack("diamond_sword", 1);
        let dirt = stack("dirt", 1);
        assert!(evaluate(&sword, &dirt, "").result.is_empty());
        // Renaming with a second unrelated item still fails.
        assert!(evaluate(&sword, &dirt, "Name").result.is_empty());
    }
}
