//! Full 26.1.2 crafting recipe matcher for the 2×2 player grid and 3×3 crafting table.
//!
//! Recipes are embedded from the 26.1 recipe data (`recipes_crafting_775.txt`): 1362 shaped
//! and 322 shapeless recipes covering planks, tools, armor, redstone components, rails,
//! transport, decorations and all wood/stone/copper variants.

use std::sync::OnceLock;

use mcs_data as data;
use mcs_protocol::packet::play::sb::ItemStack;

const RECIPES_TEXT: &str = include_str!("../../mcs-data/assets/recipes_crafting_775.txt");

#[derive(Debug, Clone)]
struct Recipe {
    shaped: bool,
    result_id: i32,
    result_count: i32,
    width: usize,
    height: usize,
    /// Row-major pattern; `None` means the cell must be empty (shaped recipes only).
    cells: Vec<Option<i32>>,
    /// Shapeless ingredients (shaped recipes leave this empty).
    ingredients: Vec<i32>,
}

fn trimmed_pattern(cells: &[Option<i32>], rows: usize, cols: usize) -> (usize, usize, Vec<Option<i32>>) {
    let mut min_r = rows;
    let mut max_r = 0usize;
    let mut min_c = cols;
    let mut max_c = 0usize;
    let mut any = false;
    for r in 0..rows {
        for c in 0..cols {
            if cells[r * cols + c].is_some() {
                any = true;
                min_r = min_r.min(r);
                max_r = max_r.max(r);
                min_c = min_c.min(c);
                max_c = max_c.max(c);
            }
        }
    }
    if !any {
        return (0, 0, Vec::new());
    }
    let h = max_r - min_r + 1;
    let w = max_c - min_c + 1;
    let mut out = Vec::with_capacity(w * h);
    for r in min_r..=max_r {
        for c in min_c..=max_c {
            out.push(cells[r * cols + c]);
        }
    }
    (h, w, out)
}

fn recipes() -> &'static OnceLock<Vec<Recipe>> {
    static RECIPES: OnceLock<Vec<Recipe>> = OnceLock::new();
    &RECIPES
}

fn load_recipes() -> &'static [Recipe] {
    recipes().get_or_init(|| {
        let mut out = Vec::with_capacity(1700);
        for line in RECIPES_TEXT.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split('|').collect();
            if parts.len() < 5 {
                continue;
            }
            let Ok(result_id) = parts[1].parse::<i32>() else {
                continue;
            };
            let result_count = parts[2].parse::<i32>().unwrap_or(1).max(1);
            if parts[0] == "S" {
                let Ok(rows) = parts[3].parse::<usize>() else {
                    continue;
                };
                let Ok(cols) = parts[4].parse::<usize>() else {
                    continue;
                };
                if rows == 0 || cols == 0 || parts.len() < 6 {
                    continue;
                }
                let raw: Vec<Option<i32>> = parts[5]
                    .split(',')
                    .map(|v| v.trim().parse::<i32>().ok())
                    .collect();
                if raw.len() != rows * cols {
                    continue;
                }
                let (height, width, cells) = trimmed_pattern(&raw, rows, cols);
                if height == 0 || width == 0 {
                    continue;
                }
                out.push(Recipe {
                    shaped: true,
                    result_id,
                    result_count,
                    width,
                    height,
                    cells,
                    ingredients: Vec::new(),
                });
            } else if parts[0] == "L" {
                let Ok(count) = parts[3].parse::<usize>() else {
                    continue;
                };
                if parts.len() < 5 {
                    continue;
                }
                let ingredients: Vec<i32> = parts[4]
                    .split(',')
                    .filter_map(|v| v.trim().parse::<i32>().ok())
                    .collect();
                if ingredients.len() != count || count == 0 {
                    continue;
                }
                out.push(Recipe {
                    shaped: false,
                    result_id,
                    result_count,
                    width: 0,
                    height: 0,
                    cells: Vec::new(),
                    ingredients,
                });
            }
        }
        out
    })
}

/// Matches the crafting grid (`size * size` slots, row-major) and returns the recipe result.
pub fn match_recipe(grid: &[ItemStack], size: usize) -> Option<ItemStack> {
    if (size != 2 && size != 3) || grid.len() < size * size {
        return None;
    }
    let raw: Vec<Option<i32>> = grid[..size * size]
        .iter()
        .map(|stack| (!stack.is_empty()).then_some(stack.item_id))
        .collect();
    let (grid_h, grid_w, grid_cells) = trimmed_pattern(&raw, size, size);
    if grid_h == 0 || grid_w == 0 {
        return None;
    }
    let mut grid_ids: Vec<i32> = grid_cells.iter().filter_map(|v| *v).collect();
    grid_ids.sort_unstable();

    let find = |cells: &[Option<i32>], ids: &[i32], allow_species_specific: bool| -> Option<ItemStack> {
        for recipe in load_recipes() {
            if recipe.shaped {
                if grid_h != recipe.height || grid_w != recipe.width {
                    continue;
                }
                if cells == recipe.cells.as_slice() {
                    if !allow_species_specific {
                        let name = data::item_name(recipe.result_id).unwrap_or("");
                        if is_species_specific(name) {
                            continue;
                        }
                    }
                    return Some(ItemStack::new(recipe.result_id, recipe.result_count));
                }
            } else {
                if ids.len() != recipe.ingredients.len() {
                    continue;
                }
                let mut needed = recipe.ingredients.clone();
                needed.sort_unstable();
                if ids == needed.as_slice() {
                    if !allow_species_specific {
                        let name = data::item_name(recipe.result_id).unwrap_or("");
                        if is_species_specific(name) {
                            continue;
                        }
                    }
                    return Some(ItemStack::new(recipe.result_id, recipe.result_count));
                }
            }
        }
        None
    };
    if let Some(result) = find(&grid_cells, &grid_ids, true) {
        return Some(result);
    }
    // Mixed wood planks are valid ingredients for species-independent recipes (sticks,
    // chests, crafting tables, wooden tools, beds, ...). Normalize planks to oak and retry.
    let is_plank = |id: i32| data::item_name(id).is_some_and(|n| n.ends_with("_planks"));
    if grid_ids.iter().any(|id| is_plank(*id)) {
        let Some(oak_planks) = data::item_id("oak_planks") else {
            return None;
        };
        let norm_cells: Vec<Option<i32>> = grid_cells
            .iter()
            .map(|cell| match cell {
                Some(id) if is_plank(*id) => Some(oak_planks),
                other => *other,
            })
            .collect();
        let mut norm_ids: Vec<i32> = norm_cells.iter().filter_map(|v| *v).collect();
        norm_ids.sort_unstable();
        if let Some(result) = find(&norm_cells, &norm_ids, false) {
            return Some(result);
        }
    }
    None
}

fn is_species_specific(result_name: &str) -> bool {
    const SPECIES: &[&str] = &[
        "oak_", "spruce_", "birch_", "jungle_", "acacia_", "cherry_", "dark_oak_",
        "pale_oak_", "mangrove_", "bamboo_", "crimson_", "warped_",
    ];
    SPECIES.iter().any(|prefix| result_name.contains(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcs_data as data;

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::new(data::item_id(name).unwrap(), count)
    }

    fn grid(size: usize, entries: &[(usize, usize, ItemStack)]) -> Vec<ItemStack> {
        let mut slots = vec![ItemStack::EMPTY; size * size];
        for (row, col, item) in entries {
            slots[row * size + col] = item.clone();
        }
        slots
    }

    #[test]
    fn basic_recipes() {
        let g2 = grid(2, &[(0, 0, stack("oak_log", 1))]);
        let planks = match_recipe(&g2, 2).expect("log -> planks");
        assert_eq!(planks.item_id, data::item_id("oak_planks").unwrap());
        assert_eq!(planks.count, 4);

        let g2 = grid(2, &[(0, 0, stack("oak_planks", 1)), (1, 0, stack("oak_planks", 1))]);
        let sticks = match_recipe(&g2, 2).expect("planks -> sticks");
        assert_eq!(sticks.item_id, data::item_id("stick").unwrap());
        assert_eq!(sticks.count, 4);
        // Mixed wood planks still craft species-independent items.
        let mixed = grid(2, &[(0, 0, stack("oak_planks", 1)), (1, 0, stack("birch_planks", 1))]);
        let mixed_sticks = match_recipe(&mixed, 2).expect("mixed planks -> sticks");
        assert_eq!(mixed_sticks.item_id, data::item_id("stick").unwrap());
        assert_eq!(mixed_sticks.count, 4);

        let g2 = grid(
            2,
            &[
                (0, 0, stack("oak_planks", 1)),
                (0, 1, stack("oak_planks", 1)),
                (1, 0, stack("oak_planks", 1)),
                (1, 1, stack("oak_planks", 1)),
            ],
        );
        let table = match_recipe(&g2, 2).expect("planks -> crafting table");
        assert_eq!(table.item_id, data::item_id("crafting_table").unwrap());

        let g3 = grid(
            3,
            &[
                (0, 0, stack("coal", 1)),
                (1, 0, stack("stick", 1)),
            ],
        );
        let torches = match_recipe(&g3, 3).expect("coal + stick -> torches");
        assert_eq!(torches.item_id, data::item_id("torch").unwrap());
        assert_eq!(torches.count, 4);
        // Unrelated leftovers invalidate the recipe.
        let mut invalid = grid(
            3,
            &[
                (0, 0, stack("coal", 1)),
                (1, 0, stack("stick", 1)),
            ],
        );
        invalid[8] = stack("oak_planks", 1);
        assert!(match_recipe(&invalid, 3).is_none());
    }

    #[test]
    fn tool_armor_and_utility_recipes() {
        let planks = stack("oak_planks", 1);
        let stick = stack("stick", 1);
        // Wooden pickaxe: three planks on top, two sticks in the middle column.
        let pick = grid(
            3,
            &[
                (0, 0, planks.clone()),
                (0, 1, planks.clone()),
                (0, 2, planks.clone()),
                (1, 1, stick.clone()),
                (2, 1, stick.clone()),
            ],
        );
        let result = match_recipe(&pick, 3).expect("wooden pickaxe");
        assert_eq!(result.item_id, data::item_id("wooden_pickaxe").unwrap());

        // Furnace: eight cobblestone around an empty centre.
        let mut entries = Vec::new();
        for r in 0..3 {
            for c in 0..3 {
                if r == 1 && c == 1 {
                    continue;
                }
                entries.push((r, c, stack("cobblestone", 1)));
            }
        }
        let furnace = match_recipe(&grid(3, &entries), 3).expect("furnace");
        assert_eq!(furnace.item_id, data::item_id("furnace").unwrap());

        // Bed: three matching wool above three matching planks.
        let bed = grid(
            3,
            &[
                (0, 0, stack("red_wool", 1)),
                (0, 1, stack("red_wool", 1)),
                (0, 2, stack("red_wool", 1)),
                (1, 0, stack("oak_planks", 1)),
                (1, 1, stack("oak_planks", 1)),
                (1, 2, stack("oak_planks", 1)),
            ],
        );
        let bed_result = match_recipe(&bed, 3).expect("red bed");
        assert_eq!(bed_result.item_id, data::item_id("red_bed").unwrap());
    }

    #[test]
    fn shaped_recipes_respect_position_and_rejects_extra_items() {
        // Sticks must be vertically centred for a pickaxe; shift pattern horizontally.
        let mut g = vec![ItemStack::EMPTY; 9];
        for cell in g.iter_mut().take(3) {
            *cell = stack("oak_planks", 1);
        }
        g[4] = stack("stick", 1);
        g[7] = stack("stick", 1);
        assert!(match_recipe(&g, 3).is_some());
        // All three rows filled with planks is not a pickaxe.
        let mut g2 = vec![ItemStack::EMPTY; 9];
        for cell in g2.iter_mut() {
            *cell = stack("oak_planks", 1);
        }
        assert!(match_recipe(&g2, 3).is_none());
    }
}
