//! Deterministic structure generation: villages, ruined portals, desert pyramids and
//! strongholds in the overworld noise generator, plus nether fortresses. Structures are
//! placed on region grids and emit only the blocks inside the currently generated chunk,
//! so multi-chunk structures stitch together seamlessly.

use mcs_data as data;
use mcs_nbt::Tag;

use crate::chunk::{BlockEntity, Chunk, ChunkPos, DimensionInfo};
use crate::nether::NetherGenerator;
use crate::noise::{Biome, NoiseTerrain, WATER_LEVEL};

const VILLAGE_SPACING: i32 = 512;
const PORTAL_SPACING: i32 = 256;
const PYRAMID_SPACING: i32 = 384;
const STRONGHOLD_SPACING: i32 = 1024;
const FORTRESS_SPACING: i32 = 256;
const MINESHAFT_SPACING: i32 = 384;
const JUNGLE_TEMPLE_SPACING: i32 = 384;
const WITCH_HUT_SPACING: i32 = 384;
const IGLOO_SPACING: i32 = 384;
const SHIPWRECK_SPACING: i32 = 320;
const OCEAN_RUIN_SPACING: i32 = 256;
const MONUMENT_SPACING: i32 = 640;
const MANSION_SPACING: i32 = 1024;
const BASTION_SPACING: i32 = 384;
const TRIAL_SPACING: i32 = 1024;
const FOSSIL_SPACING: i32 = 320;
const END_CITY_SPACING: i32 = 512;
/// How far a surface structure anchor may slide to find a valid biome / dry, level land.
const SITE_SEARCH_RADIUS: i32 = 72;
/// Extra overlap margin used when a relocated structure may slide into the chunk.
const SITE_MARGIN: i32 = SITE_SEARCH_RADIUS + 24;

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn cell_hash(seed: i64, cx: i32, cz: i32, salt: u64) -> u64 {
    let mut state = (seed as u64)
        ^ ((cx as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
        ^ ((cz as i64 as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f))
        ^ salt;
    splitmix64(&mut state)
}

fn chest_nbt(x: i32, y: i32, z: i32, loot: &[(&str, i32)]) -> Tag {
    let mut items = Vec::new();
    for (slot, &(name, count)) in loot.iter().enumerate() {
        let Some(item_id) = data::item_id(name) else {
            continue;
        };
        let _ = item_id;
        items.push(Tag::compound(vec![
            ("Slot".to_string(), Tag::Byte(slot as i8)),
            (
                "id".to_string(),
                Tag::String(format!("minecraft:{name}")),
            ),
            ("count".to_string(), Tag::Int(count)),
        ]));
    }
    Tag::compound(vec![
        ("id".to_string(), Tag::String("minecraft:chest".to_string())),
        ("x".to_string(), Tag::Int(x)),
        ("y".to_string(), Tag::Int(y)),
        ("z".to_string(), Tag::Int(z)),
        ("Items".to_string(), Tag::List(items)),
    ])
}

struct Build<'a> {
    cx: i32,
    cz: i32,
    gy: i32,
    emit: &'a mut dyn FnMut(i32, i32, i32, u16, bool),
    add_be: &'a mut dyn FnMut(BlockEntity),
}

impl<'a> Build<'a> {
    fn set(&mut self, dx: i32, dy: i32, dz: i32, name: &str) {
        if let Some(state) = data::default_state(name) {
            (self.emit)(self.cx + dx, self.gy + dy, self.cz + dz, state, true);
        }
    }

    fn set_state(&mut self, dx: i32, dy: i32, dz: i32, state: u16) {
        (self.emit)(self.cx + dx, self.gy + dy, self.cz + dz, state, true);
    }

    fn clear(&mut self, dx: i32, dy: i32, dz: i32) {
        (self.emit)(self.cx + dx, self.gy + dy, self.cz + dz, 0, true);
    }

    fn fill(&mut self, x0: i32, x1: i32, y0: i32, y1: i32, z0: i32, z1: i32, name: &str) {
        for y in y0..=y1 {
            for z in z0..=z1 {
                for x in x0..=x1 {
                    self.set(x, y, z, name);
                }
            }
        }
    }

    fn clear_box(&mut self, x0: i32, x1: i32, y0: i32, y1: i32, z0: i32, z1: i32) {
        for y in y0..=y1 {
            for z in z0..=z1 {
                for x in x0..=x1 {
                    self.clear(x, y, z);
                }
            }
        }
    }

    fn chest(&mut self, dx: i32, dy: i32, dz: i32, loot: &[(&str, i32)]) {
        self.set(dx, dy, dz, "chest");
        let (wx, wy, wz) = (self.cx + dx, self.gy + dy, self.cz + dz);
        if let Some(type_id) = data::block_entity_type_id("chest") {
            (self.add_be)(BlockEntity {
                x: wx,
                y: wy,
                z: wz,
                type_id,
                nbt: chest_nbt(wx, wy, wz, loot),
            });
        }
    }
}

/// Searches outward from `(ax, az)` in rings for a column accepted by `ok`, returning
/// `(x, z, surface_y, biome)`. Keeps structure placement deterministic while nudging
/// anchors that landed on water or an unsuitable biome onto nearby valid land.
fn find_structure_site(
    terrain: &NoiseTerrain,
    ax: i32,
    az: i32,
    radius: i32,
    step: i32,
    mut ok: impl FnMut(i32, i32, i32, Biome) -> bool,
) -> Option<(i32, i32, i32, Biome)> {
    let check = |x: i32,
                 z: i32,
                 ok: &mut dyn FnMut(i32, i32, i32, Biome) -> bool|
     -> Option<(i32, i32, i32, Biome)> {
        let gy = terrain.height_at(x, z);
        let biome = terrain.biome_at(x, z, gy);
        ok(x, z, gy, biome).then_some((x, z, gy, biome))
    };
    if let Some(site) = check(ax, az, &mut ok) {
        return Some(site);
    }
    let mut r = step;
    while r <= radius {
        let mut t = -r;
        while t <= r {
            for (x, z) in [
                (ax + t, az - r),
                (ax + t, az + r),
                (ax - r, az + t),
                (ax + r, az + t),
            ] {
                if let Some(site) = check(x, z, &mut ok) {
                    return Some(site);
                }
            }
            t += step;
        }
        r += step;
    }
    None
}

/// Resolves a village grid cell to a concrete village site `(x, z, surface_y, biome)`:
/// the rolled anchor, or the nearest reasonably level, dry, village-friendly column
/// within [`SITE_SEARCH_RADIUS`] blocks.
fn village_site(
    terrain: &NoiseTerrain,
    cell_x: i32,
    cell_z: i32,
) -> Option<(i32, i32, i32, Biome)> {
    let h = cell_hash(terrain.seed(), cell_x, cell_z, 0x51_11);
    if h % 100 >= 60 {
        return None;
    }
    let ax = cell_x * VILLAGE_SPACING + 64 + ((h >> 8) % 384) as i32;
    let az = cell_z * VILLAGE_SPACING + 64 + ((h >> 20) % 384) as i32;
    find_structure_site(terrain, ax, az, SITE_SEARCH_RADIUS, 8, |x, z, gy, biome| {
        if !(WATER_LEVEL + 2..=100).contains(&gy) {
            return false;
        }
        if !matches!(
            biome,
            Biome::Plains
                | Biome::Forest
                | Biome::Savanna
                | Biome::Desert
                | Biome::Taiga
                | Biome::BirchForest
                | Biome::SnowyPlains
                | Biome::SunflowerPlains
        ) {
            return false;
        }
        // Keep villages off steep hillsides: the outer quarters must be near the centre.
        [(12, 0), (-12, 0), (0, 12), (0, -12)]
            .iter()
            .all(|&(dx, dz)| (terrain.height_at(x + dx, z + dz) - gy).abs() <= 7)
    })
}

/// Returns the village sites `(x, z, surface_y)` whose centre lies within `radius` blocks
/// of `(x, z)` for the given world seed. Used by the server to populate villages with
/// villagers, iron golems and farm animals when a player comes near.
pub fn village_sites_near(seed: i64, x: i32, z: i32, radius: i32) -> Vec<(i32, i32, i32)> {
    let terrain = NoiseTerrain::new(seed);
    let reach = radius + 40 + SITE_SEARCH_RADIUS;
    let cells_x0 = (x - reach).div_euclid(VILLAGE_SPACING);
    let cells_x1 = (x + reach).div_euclid(VILLAGE_SPACING);
    let cells_z0 = (z - reach).div_euclid(VILLAGE_SPACING);
    let cells_z1 = (z + reach).div_euclid(VILLAGE_SPACING);
    let mut out = Vec::new();
    for cx in cells_x0..=cells_x1 {
        for cz in cells_z0..=cells_z1 {
            if let Some((vx, vz, gy, _)) = village_site(&terrain, cx, cz) {
                if (vx - x).abs() <= radius && (vz - z).abs() <= radius {
                    out.push((vx, vz, gy));
                }
            }
        }
    }
    out
}

/// Emits overworld structures intersecting the chunk at `pos`.
pub fn generate_overworld(
    terrain: &NoiseTerrain,
    _info: &DimensionInfo,
    pos: ChunkPos,
    emit: &mut dyn FnMut(i32, i32, i32, u16, bool),
    add_be: &mut dyn FnMut(BlockEntity),
) {
    let (ox, oz) = pos.block_origin();
    let seed = terrain.seed();
    let overlaps = |cx: i32, cz: i32, radius: i32| -> bool {
        cx + radius >= ox && cx - radius < ox + 16 && cz + radius >= oz && cz - radius < oz + 16
    };

    // --- Villages -------------------------------------------------------------------
    // The cell range is widened by the relocation radius so a village that slides onto
    // neighboring chunks still stitches together from both sides.
    let margin = 40 + SITE_MARGIN;
    let cells_x0 = (ox - margin).div_euclid(VILLAGE_SPACING);
    let cells_x1 = (ox + 16 + margin).div_euclid(VILLAGE_SPACING);
    let cells_z0 = (oz - margin).div_euclid(VILLAGE_SPACING);
    let cells_z1 = (oz + 16 + margin).div_euclid(VILLAGE_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let Some((cx, cz, gy, biome)) = village_site(terrain, cell_x, cell_z) else {
                continue;
            };
            if !overlaps(cx, cz, 24) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_village(&mut b, biome);
        }
    }

    // --- Ruined portals -------------------------------------------------------------
    let cells_x0 = (ox - 12 - 48).div_euclid(PORTAL_SPACING);
    let cells_x1 = (ox + 16 + 12 + 48).div_euclid(PORTAL_SPACING);
    let cells_z0 = (oz - 12 - 48).div_euclid(PORTAL_SPACING);
    let cells_z1 = (oz + 16 + 12 + 48).div_euclid(PORTAL_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_22);
            if h % 100 >= 42 {
                continue;
            }
            let ax = cell_x * PORTAL_SPACING + 48 + ((h >> 8) % 160) as i32;
            let az = cell_z * PORTAL_SPACING + 48 + ((h >> 20) % 160) as i32;
            let Some((cx, cz, gy, _)) = find_structure_site(terrain, ax, az, 48, 8, |_, _, gy, _| {
                (WATER_LEVEL + 2..=110).contains(&gy)
            }) else {
                continue;
            };
            if !overlaps(cx, cz, 10) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_ruined_portal(&mut b, (h >> 32) as u32);
        }
    }

    // --- Desert pyramids ------------------------------------------------------------
    let cells_x0 = (ox - 16 - 64).div_euclid(PYRAMID_SPACING);
    let cells_x1 = (ox + 16 + 16 + 64).div_euclid(PYRAMID_SPACING);
    let cells_z0 = (oz - 16 - 64).div_euclid(PYRAMID_SPACING);
    let cells_z1 = (oz + 16 + 16 + 64).div_euclid(PYRAMID_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_33);
            if h % 100 >= 55 {
                continue;
            }
            let ax = cell_x * PYRAMID_SPACING + 64 + ((h >> 8) % 256) as i32;
            let az = cell_z * PYRAMID_SPACING + 64 + ((h >> 20) % 256) as i32;
            let Some((cx, cz, gy, _)) =
                find_structure_site(terrain, ax, az, 64, 8, |x, z, gy, biome| {
                    if !(WATER_LEVEL + 2..=100).contains(&gy) || biome != Biome::Desert {
                        return false;
                    }
                    [(8, 8), (8, -8), (-8, 8), (-8, -8)]
                        .iter()
                        .all(|&(dx, dz)| (terrain.height_at(x + dx, z + dz) - gy).abs() <= 6)
                })
            else {
                continue;
            };
            if !overlaps(cx, cz, 12) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_desert_pyramid(&mut b);
        }
    }

    // --- Strongholds ----------------------------------------------------------------
    let cells_x0 = (ox - 16).div_euclid(STRONGHOLD_SPACING);
    let cells_x1 = (ox + 16 + 16).div_euclid(STRONGHOLD_SPACING);
    let cells_z0 = (oz - 16).div_euclid(STRONGHOLD_SPACING);
    let cells_z1 = (oz + 16 + 16).div_euclid(STRONGHOLD_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_44);
            if h % 100 >= 70 {
                continue;
            }
            let cx = cell_x * STRONGHOLD_SPACING + 96 + ((h >> 8) % 256) as i32;
            let cz = cell_z * STRONGHOLD_SPACING + 96 + ((h >> 20) % 256) as i32;
            if !overlaps(cx, cz, 16) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy: 24,
                emit,
                add_be,
            };
            build_stronghold(&mut b);
        }
    }

    // --- Abandoned mineshafts -------------------------------------------------------
    let cells_x0 = (ox - 22).div_euclid(MINESHAFT_SPACING);
    let cells_x1 = (ox + 16 + 22).div_euclid(MINESHAFT_SPACING);
    let cells_z0 = (oz - 22).div_euclid(MINESHAFT_SPACING);
    let cells_z1 = (oz + 16 + 22).div_euclid(MINESHAFT_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_66);
            if h % 100 >= 62 {
                continue;
            }
            let cx = cell_x * MINESHAFT_SPACING + 64 + ((h >> 8) % 224) as i32;
            let cz = cell_z * MINESHAFT_SPACING + 64 + ((h >> 20) % 224) as i32;
            if !overlaps(cx, cz, 19) {
                continue;
            }
            let surface = terrain.height_at(cx, cz);
            if surface <= WATER_LEVEL + 2 {
                continue;
            }
            let gy = (surface - 20).clamp(-48, 42);
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_mineshaft(&mut b);
        }
    }

    // --- Jungle temples -------------------------------------------------------------
    let cells_x0 = (ox - 12 - 56).div_euclid(JUNGLE_TEMPLE_SPACING);
    let cells_x1 = (ox + 16 + 12 + 56).div_euclid(JUNGLE_TEMPLE_SPACING);
    let cells_z0 = (oz - 12 - 56).div_euclid(JUNGLE_TEMPLE_SPACING);
    let cells_z1 = (oz + 16 + 12 + 56).div_euclid(JUNGLE_TEMPLE_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_77);
            if h % 100 >= 52 {
                continue;
            }
            let ax = cell_x * JUNGLE_TEMPLE_SPACING + 48 + ((h >> 8) % 224) as i32;
            let az = cell_z * JUNGLE_TEMPLE_SPACING + 48 + ((h >> 20) % 224) as i32;
            let Some((cx, cz, gy, _)) =
                find_structure_site(terrain, ax, az, 56, 8, |_, _, gy, biome| {
                    (WATER_LEVEL + 2..=100).contains(&gy)
                        && matches!(
                            biome,
                            Biome::Jungle | Biome::BambooJungle | Biome::SparseJungle
                        )
                })
            else {
                continue;
            };
            if !overlaps(cx, cz, 11) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_jungle_temple(&mut b);
        }
    }

    // --- Witch huts -----------------------------------------------------------------
    let cells_x0 = (ox - 12 - 56).div_euclid(WITCH_HUT_SPACING);
    let cells_x1 = (ox + 16 + 12 + 56).div_euclid(WITCH_HUT_SPACING);
    let cells_z0 = (oz - 12 - 56).div_euclid(WITCH_HUT_SPACING);
    let cells_z1 = (oz + 16 + 12 + 56).div_euclid(WITCH_HUT_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_88);
            if h % 100 >= 55 {
                continue;
            }
            let ax = cell_x * WITCH_HUT_SPACING + 48 + ((h >> 8) % 224) as i32;
            let az = cell_z * WITCH_HUT_SPACING + 48 + ((h >> 20) % 224) as i32;
            let Some((cx, cz, gy, _)) =
                find_structure_site(terrain, ax, az, 56, 8, |_, _, gy, biome| {
                    biome == Biome::Swamp && (WATER_LEVEL - 1..=100).contains(&gy)
                })
            else {
                continue;
            };
            if !overlaps(cx, cz, 9) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_witch_hut(&mut b);
        }
    }

    // --- Igloos ---------------------------------------------------------------------
    let cells_x0 = (ox - 10 - 56).div_euclid(IGLOO_SPACING);
    let cells_x1 = (ox + 16 + 10 + 56).div_euclid(IGLOO_SPACING);
    let cells_z0 = (oz - 10 - 56).div_euclid(IGLOO_SPACING);
    let cells_z1 = (oz + 16 + 10 + 56).div_euclid(IGLOO_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_99);
            if h % 100 >= 58 {
                continue;
            }
            let ax = cell_x * IGLOO_SPACING + 48 + ((h >> 8) % 224) as i32;
            let az = cell_z * IGLOO_SPACING + 48 + ((h >> 20) % 224) as i32;
            let Some((cx, cz, gy, _)) =
                find_structure_site(terrain, ax, az, 56, 8, |_, _, gy, biome| {
                    (WATER_LEVEL + 2..=100).contains(&gy)
                        && matches!(
                            biome,
                            Biome::SnowyPlains | Biome::SnowyTaiga | Biome::FrozenRiver
                        )
                })
            else {
                continue;
            };
            if !overlaps(cx, cz, 9) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_igloo(&mut b);
        }
    }

    // --- Shipwrecks -----------------------------------------------------------------
    let cells_x0 = (ox - 12).div_euclid(SHIPWRECK_SPACING);
    let cells_x1 = (ox + 16 + 12).div_euclid(SHIPWRECK_SPACING);
    let cells_z0 = (oz - 12).div_euclid(SHIPWRECK_SPACING);
    let cells_z1 = (oz + 16 + 12).div_euclid(SHIPWRECK_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_aa);
            if h % 100 >= 58 {
                continue;
            }
            let cx = cell_x * SHIPWRECK_SPACING + 48 + ((h >> 8) % 160) as i32;
            let cz = cell_z * SHIPWRECK_SPACING + 48 + ((h >> 20) % 160) as i32;
            if !overlaps(cx, cz, 12) {
                continue;
            }
            let surface = terrain.height_at(cx, cz);
            let biome = terrain.biome_at(cx, cz, surface);
            if !matches!(biome, Biome::Ocean | Biome::Beach | Biome::River) {
                continue;
            }
            let gy = if surface < WATER_LEVEL - 3 {
                WATER_LEVEL - 6
            } else {
                surface + 1
            };
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_shipwreck(&mut b, (h >> 32) as u32);
        }
    }

    // --- Ocean ruins ----------------------------------------------------------------
    let cells_x0 = (ox - 9).div_euclid(OCEAN_RUIN_SPACING);
    let cells_x1 = (ox + 16 + 9).div_euclid(OCEAN_RUIN_SPACING);
    let cells_z0 = (oz - 9).div_euclid(OCEAN_RUIN_SPACING);
    let cells_z1 = (oz + 16 + 9).div_euclid(OCEAN_RUIN_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_bb);
            if h % 100 >= 50 {
                continue;
            }
            let cx = cell_x * OCEAN_RUIN_SPACING + 48 + ((h >> 8) % 160) as i32;
            let cz = cell_z * OCEAN_RUIN_SPACING + 48 + ((h >> 20) % 160) as i32;
            if !overlaps(cx, cz, 8) {
                continue;
            }
            let surface = terrain.height_at(cx, cz);
            let biome = terrain.biome_at(cx, cz, surface);
            if !matches!(biome, Biome::Ocean | Biome::Beach) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy: surface + 1,
                emit,
                add_be,
            };
            build_ocean_ruin(&mut b, (h >> 32) as u32);
        }
    }

    // --- Ocean monuments ------------------------------------------------------------
    let cells_x0 = (ox - 16).div_euclid(MONUMENT_SPACING);
    let cells_x1 = (ox + 16 + 16).div_euclid(MONUMENT_SPACING);
    let cells_z0 = (oz - 16).div_euclid(MONUMENT_SPACING);
    let cells_z1 = (oz + 16 + 16).div_euclid(MONUMENT_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_cc);
            if h % 100 >= 55 {
                continue;
            }
            let cx = cell_x * MONUMENT_SPACING + 96 + ((h >> 8) % 448) as i32;
            let cz = cell_z * MONUMENT_SPACING + 96 + ((h >> 20) % 448) as i32;
            if !overlaps(cx, cz, 13) {
                continue;
            }
            let surface = terrain.height_at(cx, cz);
            if surface > WATER_LEVEL - 6 {
                continue;
            }
            if terrain.biome_at(cx, cz, surface) != Biome::Ocean {
                continue;
            }
            let gy = (surface + 1)
                .max(WATER_LEVEL - 20)
                .min(WATER_LEVEL - 14);
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_ocean_monument(&mut b);
        }
    }

    // --- Woodland mansions ----------------------------------------------------------
    let cells_x0 = (ox - 20 - 64).div_euclid(MANSION_SPACING);
    let cells_x1 = (ox + 16 + 20 + 64).div_euclid(MANSION_SPACING);
    let cells_z0 = (oz - 20 - 64).div_euclid(MANSION_SPACING);
    let cells_z1 = (oz + 16 + 20 + 64).div_euclid(MANSION_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_dd);
            if h % 100 >= 55 {
                continue;
            }
            let ax = cell_x * MANSION_SPACING + 96 + ((h >> 8) % 256) as i32;
            let az = cell_z * MANSION_SPACING + 96 + ((h >> 20) % 256) as i32;
            let Some((cx, cz, gy, _)) =
                find_structure_site(terrain, ax, az, 64, 8, |_, _, gy, biome| {
                    (WATER_LEVEL + 2..=100).contains(&gy)
                        && matches!(biome, Biome::Forest | Biome::BirchForest | Biome::Taiga)
                })
            else {
                continue;
            };
            if !overlaps(cx, cz, 18) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy,
                emit,
                add_be,
            };
            build_mansion(&mut b);
        }
    }

    // --- Trial chambers -------------------------------------------------------------
    let cells_x0 = (ox - 12).div_euclid(TRIAL_SPACING);
    let cells_x1 = (ox + 16 + 12).div_euclid(TRIAL_SPACING);
    let cells_z0 = (oz - 12).div_euclid(TRIAL_SPACING);
    let cells_z1 = (oz + 16 + 12).div_euclid(TRIAL_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_ee);
            if h % 100 >= 55 {
                continue;
            }
            let cx = cell_x * TRIAL_SPACING + 96 + ((h >> 8) % 256) as i32;
            let cz = cell_z * TRIAL_SPACING + 96 + ((h >> 20) % 256) as i32;
            if !overlaps(cx, cz, 12) {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy: -20,
                emit,
                add_be,
            };
            build_trial_chamber(&mut b);
        }
    }

    // --- Fossils --------------------------------------------------------------------
    let cells_x0 = (ox - 7).div_euclid(FOSSIL_SPACING);
    let cells_x1 = (ox + 16 + 7).div_euclid(FOSSIL_SPACING);
    let cells_z0 = (oz - 7).div_euclid(FOSSIL_SPACING);
    let cells_z1 = (oz + 16 + 7).div_euclid(FOSSIL_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_f1);
            if h % 100 >= 35 {
                continue;
            }
            let cx = cell_x * FOSSIL_SPACING + 48 + ((h >> 8) % 224) as i32;
            let cz = cell_z * FOSSIL_SPACING + 48 + ((h >> 20) % 224) as i32;
            if !overlaps(cx, cz, 6) {
                continue;
            }
            let surface = terrain.height_at(cx, cz);
            let biome = terrain.biome_at(cx, cz, surface);
            if !matches!(biome, Biome::Desert | Biome::Swamp) || surface <= WATER_LEVEL + 2 {
                continue;
            }
            let mut b = Build {
                cx,
                cz,
                gy: surface - 14,
                emit,
                add_be,
            };
            build_fossil(&mut b);
        }
    }
}

/// One village house: 7x7 plank house with log corners, glass-pane windows, a doorway
/// facing `door` (`(dx, dz)` along one axis), a stepped roof and a loot chest. The plot is
/// levelled and given a deep cobblestone foundation so it sits cleanly on sloped ground.
fn village_house(
    b: &mut Build,
    hx: i32,
    hz: i32,
    door: (i32, i32),
    wall: &str,
    log: &str,
    roof: &str,
) {
    b.clear_box(hx - 4, hx + 4, 1, 8, hz - 4, hz + 4);
    b.fill(hx - 3, hx + 3, -5, 0, hz - 3, hz + 3, "cobblestone");
    // Floor.
    b.fill(hx - 3, hx + 3, 1, 1, hz - 3, hz + 3, wall);
    // Walls, corners and windows.
    for y in 2..=4 {
        for x in (hx - 3)..=(hx + 3) {
            for z in (hz - 3)..=(hz + 3) {
                let edge = x == hx - 3 || x == hx + 3 || z == hz - 3 || z == hz + 3;
                if !edge {
                    continue;
                }
                let corner = (x == hx - 3 || x == hx + 3) && (z == hz - 3 || z == hz + 3);
                if corner {
                    b.set(x, y, z, log);
                } else if y == 3 && (x == hx || z == hz) {
                    b.set(x, y, z, "glass_pane");
                } else {
                    b.set(x, y, z, wall);
                }
            }
        }
    }
    // Two-block doorway on the side facing `door`.
    let (ddx, ddz) = door;
    for dy in 2..=3 {
        if ddx != 0 {
            b.clear(hx + ddx * 3, dy, hz);
        } else {
            b.clear(hx, dy, hz + ddz * 3);
        }
    }
    // Stepped roof.
    b.fill(hx - 4, hx + 4, 5, 5, hz - 4, hz + 4, roof);
    b.fill(hx - 2, hx + 2, 6, 6, hz - 2, hz + 2, roof);
    // Chest against the back wall with modest village loot.
    b.chest(
        hx - ddx * 2,
        2,
        hz - ddz * 2,
        &[("bread", 2), ("apple", 2), ("oak_planks", 4), ("iron_ingot", 1)],
    );
}

/// Places one path block (with dirt below it when it would otherwise hang over a dip).
fn village_path(b: &mut Build, x: i32, z: i32, path: &str) {
    b.set(x, 0, z, "dirt");
    b.set(x, 1, z, path);
}

/// Lays an L-shaped path from `(x0, z0)` to the edge of the central plaza (`|x|, |z| <= 3`).
fn village_path_to_plaza(b: &mut Build, x0: i32, z0: i32, path: &str) {
    let (mut x, mut z) = (x0, z0);
    while x.abs() > 3 {
        village_path(b, x, z, path);
        x -= x.signum();
    }
    while z.abs() > 3 {
        village_path(b, x, z, path);
        z -= z.signum();
    }
}

fn build_village(b: &mut Build, biome: Biome) {
    let desert = biome == Biome::Desert;
    let path = if desert { "sandstone" } else { "dirt_path" };
    let wall = if desert { "sandstone" } else { "oak_planks" };
    let log = if desert { "cut_sandstone" } else { "oak_log" };
    let roof = if desert { "sandstone" } else { "spruce_planks" };

    // Houses around the plaza, each doorway facing the centre.
    let houses = [
        (-12, -7, (1, 0)),
        (8, -7, (-1, 0)),
        (-12, 8, (1, 0)),
        (8, 8, (-1, 0)),
        (-2, -17, (0, 1)),
    ];
    for (hx, hz, door) in houses {
        village_house(b, hx, hz, door, wall, log, roof);
    }

    // Central plaza with a cobblestone meeting floor and a roofed well.
    b.clear_box(-3, 3, 1, 9, -3, 3);
    b.fill(-3, 3, 0, 0, -3, 3, "dirt");
    b.fill(-3, 3, 1, 1, -3, 3, "cobblestone");
    b.fill(-1, 1, 2, 2, -1, 1, "cobblestone");
    b.set(0, 2, 0, "water");
    for (px, pz) in [(-1, -1), (1, -1), (-1, 1), (1, 1)] {
        for y in 3..=4 {
            b.set(px, y, pz, "oak_fence");
        }
    }
    b.fill(-2, 2, 5, 5, -2, 2, roof);

    // Paths from every doorway and from the farm to the plaza.
    for (hx, hz, (ddx, ddz)) in houses {
        village_path_to_plaza(b, hx + ddx * 4, hz + ddz * 4, path);
    }
    village_path_to_plaza(b, 16, 0, path);

    // Lamp posts on the plaza corners.
    for (px, pz) in [(-3, -3), (3, -3), (-3, 3), (3, 3)] {
        for y in 1..=3 {
            b.set(px, y, pz, "oak_fence");
        }
        b.set(px, 4, pz, "lantern");
    }

    // Irrigated wheat farm east of the plaza (7x7 log border, water in the middle).
    let (fx, fz) = (19, 0);
    b.clear_box(fx - 3, fx + 3, 1, 4, fz - 3, fz + 3);
    b.fill(fx - 3, fx + 3, 0, 0, fz - 3, fz + 3, "dirt");
    for x in (fx - 3)..=(fx + 3) {
        for z in (fz - 3)..=(fz + 3) {
            let edge = x == fx - 3 || x == fx + 3 || z == fz - 3 || z == fz + 3;
            if edge {
                b.set(x, 1, z, "oak_log");
            } else if x == fx && z == fz {
                b.set(x, 1, z, "water");
            } else {
                b.set(x, 1, z, "farmland");
                b.set(x, 2, z, "wheat");
            }
        }
    }
    for (px, pz) in [
        (fx - 3, fz - 3),
        (fx + 3, fz - 3),
        (fx - 3, fz + 3),
        (fx + 3, fz + 3),
    ] {
        b.set(px, 2, pz, "oak_log");
        b.set(px, 3, pz, "oak_log");
    }
    // Hay bales beside the farm.
    b.set(fx - 4, 1, fz + 2, "hay_block");
    b.set(fx - 4, 2, fz + 2, "hay_block");
}

fn build_ruined_portal(b: &mut Build, roll: u32) {
    // Partially ruined 4x5 obsidian frame in the XY plane at z = 0.
    for x in -1..=2 {
        if x == 1 && roll % 3 == 0 {
            continue;
        }
        b.set(x, 1, 0, "obsidian");
        if !(x == 0 && roll % 4 == 0) {
            b.set(x, 5, 0, "obsidian");
        }
    }
    for y in 2..=4 {
        b.set(-1, y, 0, "obsidian");
        if y == 3 {
            b.set(2, y, 0, if roll % 2 == 0 { "crying_obsidian" } else { "obsidian" });
        } else if roll % 5 != 0 {
            b.set(2, y, 0, "obsidian");
        }
    }
    // Netherrack/gold rubble around the base.
    b.set(-2, 1, 1, "netherrack");
    b.set(3, 1, -1, "netherrack");
    if roll % 2 == 0 {
        b.set(-2, 1, -1, "gold_block");
    }
    b.set(0, 1, 1, "magma_block");
    b.clear(-2, 2, 2);
    b.chest(
        3,
        1,
        1,
        &[("gold_ingot", 2), ("flint_and_steel", 1), ("obsidian", 2), ("golden_apple", 1)],
    );
}

fn build_desert_pyramid(b: &mut Build) {
    // 11x11 sandstone pyramid with a terraced top and an inner treasure room.
    for layer in 0..4 {
        let half = 5 - layer;
        b.fill(-half, half, 1 + layer, 1 + layer, -half, half, "sandstone");
    }
    b.fill(-1, 1, 5, 5, -1, 1, "sandstone");
    b.fill(-1, 1, 6, 6, -1, 1, "cut_sandstone");
    // Treasure room.
    b.clear_box(-2, 2, 1, 3, -2, 2);
    b.fill(-2, 2, 0, 0, -2, 2, "sandstone");
    // Entrance passage on the -z face.
    b.clear(0, 1, -5);
    b.clear(0, 2, -5);
    b.clear(0, 1, -4);
    b.clear(0, 2, -4);
    b.clear(0, 1, -3);
    b.clear(0, 2, -3);
    // Hidden chests.
    b.chest(-2, 1, 2, &[("gold_ingot", 3), ("iron_ingot", 2), ("diamond", 1)]);
    b.chest(2, 1, 2, &[("gold_ingot", 2), ("bone", 3), ("rotten_flesh", 2)]);
}

fn build_stronghold(b: &mut Build) {
    // Main portal room: 11x11 footprint, floor at gy+0 (world y 24).
    b.fill(-5, 5, 0, 0, -5, 5, "stone_bricks");
    b.fill(-5, 5, 6, 6, -5, 5, "stone_bricks");
    for y in 1..=5 {
        for x in -5..=5 {
            for z in -5..=5 {
                let edge = x == -5 || x == 5 || z == -5 || z == 5;
                if !edge {
                    continue;
                }
                let mossy = (x * 31 + z * 17 + y * 13 + b.cx + b.cz) % 11 == 0;
                if mossy {
                    b.set(x, y, z, "mossy_stone_bricks");
                } else {
                    b.set(x, y, z, "stone_bricks");
                }
            }
        }
    }
    // Interior clearance (including floor-level air above the floor).
    b.clear_box(-4, 4, 1, 5, -4, 4);
    // 12 End portal frames on the ring around the centre, all without eyes.
    if let Some(frame) = data::state_by_property_pairs(
        "end_portal_frame",
        &[("eye", "false"), ("facing", "north")],
    ) {
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                let ring = (dx.abs() == 2 && dz.abs() <= 1) || (dz.abs() == 2 && dx.abs() <= 1);
                if ring {
                    b.set_state(dx, 1, dz, frame);
                }
            }
        }
    }
    // Small lava pit under the portal ring for atmosphere.
    b.set(0, 0, 0, "lava");
    // Two loot chests in the corners.
    b.chest(-4, 1, -4, &[("ender_pearl", 2), ("book", 2), ("iron_ingot", 3), ("diamond", 1)]);
    b.chest(4, 1, 4, &[("bread", 3), ("ender_pearl", 1), ("gold_ingot", 2)]);
    // Corridor stub extending east from the room.
    for x in 6..=12 {
        b.fill(x, x, 0, 0, -1, 1, "stone_bricks");
        b.fill(x, x, 4, 4, -1, 1, "stone_bricks");
        for y in 1..=3 {
            b.set(x, y, -1, "stone_bricks");
            b.set(x, y, 1, "stone_bricks");
            b.clear(x, y, 0);
        }
    }
}

fn rail_state(shape: &str) -> Option<u16> {
    data::state_by_property_pairs("rail", &[("shape", shape), ("waterlogged", "false")])
        .or_else(|| data::default_state("rail"))
}

fn build_mineshaft(b: &mut Build) {
    let rail_ew = rail_state("east_west").unwrap_or(0);
    let rail_ns = rail_state("north_south").unwrap_or(0);
    let loot = [("iron_ingot", 2), ("coal", 4), ("bread", 2), ("gold_ingot", 1)];
    // Main east-west corridor (3 wide, 3 high) plus a north-south crossing.
    for x in -16..=16 {
        for z in -1..=1 {
            b.set(x, 0, z, "oak_planks");
            b.clear(x, 1, z);
            b.clear(x, 2, z);
            b.set(x, 3, z, "oak_planks");
        }
        if rail_ew != 0 {
            b.set_state(x, 1, 0, rail_ew);
        }
        if x % 6 == 0 {
            for y in 1..=3 {
                b.set(x, y, -1, "oak_fence");
                b.set(x, y, 1, "oak_fence");
            }
        }
        if x % 9 == 0 {
            b.clear(x, 1, 1);
            b.set(x, 1, 1, "torch");
            b.set(x, 2, -1, "cobweb");
        }
    }
    for z in -16..=16 {
        for x in -1..=1 {
            b.set(x, 0, z, "oak_planks");
            b.clear(x, 1, z);
            b.clear(x, 2, z);
            b.set(x, 3, z, "oak_planks");
        }
        if rail_ns != 0 {
            b.set_state(0, 1, z, rail_ns);
        }
        if z % 6 == 0 {
            for y in 1..=3 {
                b.set(-1, y, z, "oak_fence");
                b.set(1, y, z, "oak_fence");
            }
        }
        if z.abs() > 2 && z % 8 == 0 {
            b.clear(1, 1, z);
            b.set(1, 1, z, "torch");
        }
    }
    // Small storage bay beside the crossing.
    b.fill(3, 5, 0, 0, 2, 4, "oak_planks");
    b.fill(3, 5, 3, 3, 2, 4, "oak_planks");
    b.clear_box(3, 5, 1, 2, 2, 4);
    b.clear(3, 1, 2);
    b.clear(3, 2, 2);
    b.chest(12, 1, 1, &loot);
    b.chest(-12, 1, -1, &loot);
    b.chest(4, 1, 4, &loot);
    b.set(4, 2, 3, "cobweb");
}

fn build_jungle_temple(b: &mut Build) {
    // Three mossy/cobblestone terraces with a central treasure chamber.
    for layer in 0i32..3 {
        let half = 4 - layer;
        for x in -half..=half {
            for z in -half..=half {
                let edge = x.abs() == half || z.abs() == half;
                if layer < 2 || edge {
                    let mossy = (x * 7 + z * 11 + layer * 5 + b.cx) % 3 != 0;
                    b.set(
                        x,
                        1 + layer,
                        z,
                        if mossy { "mossy_cobblestone" } else { "cobblestone" },
                    );
                }
            }
        }
    }
    b.fill(-1, 1, 3, 3, -1, 1, "chiseled_stone_bricks");
    // Chamber inside the base.
    b.clear_box(-2, 2, 1, 2, -2, 2);
    b.fill(-2, 2, 0, 0, -2, 2, "cobblestone");
    b.clear(0, 1, -4);
    b.clear(0, 2, -4);
    b.clear(0, 1, -3);
    b.clear(0, 2, -3);
    b.chest(-1, 1, 2, &[("gold_ingot", 2), ("iron_ingot", 3), ("bread", 2)]);
    b.chest(1, 1, -2, &[("emerald", 1), ("diamond", 1), ("bone", 2)]);
    // Decorative pillar and tripwire-like dispenser trap block.
    b.set(0, 4, 0, "cobblestone");
    b.set(0, 5, 0, "chiseled_stone_bricks");
    b.set(0, 1, 0, "dispenser");
}

fn build_witch_hut(b: &mut Build) {
    // Raised hut on fence stilts over the swamp.
    for (x, z) in [(-2, -2), (2, -2), (-2, 2), (2, 2), (0, 2)] {
        for y in 1..=2 {
            b.set(x, y, z, "oak_fence");
        }
    }
    b.fill(-2, 2, 2, 2, -2, 2, "spruce_planks");
    b.clear_box(-1, 1, 3, 4, -1, 1);
    for y in 3..=4 {
        for x in -2..=2 {
            for z in -2..=2 {
                let edge = x == -2 || x == 2 || z == -2 || z == 2;
                if edge {
                    b.set(x, y, z, "spruce_planks");
                }
            }
        }
    }
    b.clear(0, 3, 2);
    b.clear(0, 4, 2);
    b.fill(-3, 3, 5, 5, -3, 3, "dark_oak_planks");
    b.fill(-2, 2, 6, 6, -2, 2, "dark_oak_planks");
    b.set(0, 7, 0, "dark_oak_log");
    b.set(1, 3, -1, "cauldron");
    b.set(-1, 3, -1, "brewing_stand");
    b.set(1, 3, 1, "flower_pot");
    b.chest(1, 3, 0, &[("glowstone_dust", 2), ("redstone", 3), ("spider_eye", 2), ("sugar", 3)]);
}

fn build_igloo(b: &mut Build) {
    // Snow-block igloo with a fur rug, plus a hidden basement laboratory below.
    b.fill(-3, 3, 0, 0, -3, 3, "snow_block");
    b.clear_box(-2, 2, 1, 3, -2, 2);
    b.fill(-2, 2, 1, 1, -2, 2, "white_wool");
    for y in 1..=3 {
        for x in -2..=2 {
            for z in -2..=2 {
                let edge = x == -2 || x == 2 || z == -2 || z == 2;
                if edge && !(y <= 2 && x == 0 && z == 2) {
                    b.set(x, y, z, "snow_block");
                }
            }
        }
    }
    b.fill(-3, 3, 4, 4, -3, 3, "snow_block");
    b.fill(-2, 2, 5, 5, -2, 2, "snow_block");
    b.fill(-1, 1, 6, 6, -1, 1, "snow_block");
    b.set(1, 1, -1, "packed_ice");
    // Basement (floor at gy-3, ceiling at gy-1) with brewing supplies.
    b.fill(-2, 2, -3, -3, -2, 2, "cobblestone");
    for y in -2..=-1 {
        for x in -2..=2 {
            for z in -2..=2 {
                let edge = x == -2 || x == 2 || z == -2 || z == 2;
                if edge {
                    b.set(x, y, z, "stone_bricks");
                } else {
                    b.clear(x, y, z);
                }
            }
        }
    }
    b.clear(0, -2, 0);
    b.clear(0, -1, 0);
    b.chest(-1, -2, 1, &[("gold_ingot", 1), ("bread", 2), ("iron_ingot", 2), ("redstone", 2)]);
    b.set(1, -2, -1, "brewing_stand");
}

fn build_shipwreck(b: &mut Build, roll: u32) {
    let species = match roll % 3 {
        0 => "oak",
        1 => "spruce",
        _ => "dark_oak",
    };
    let planks = format!("{species}_planks");
    let log = format!("{species}_log");
    let fence = format!("{species}_fence");
    let loot = [("iron_ingot", 2), ("gold_ingot", 1), ("bread", 3), ("oak_planks", 4)];
    // Hull: long axis along Z, rounded bow and stern.
    for z in -6i32..=6 {
        let half = if z.abs() == 6 { 1 } else if z.abs() == 5 { 1 } else { 2 };
        for x in -half..=half {
            b.set(x, 0, z, &planks);
        }
    }
    for y in 1..=2 {
        for z in -5i32..=5 {
            let half = if z.abs() == 5 { 1 } else { 2 };
            b.set(-half, y, z, &planks);
            b.set(half, y, z, &planks);
        }
        for x in -1..=1 {
            b.set(x, y, -6, &planks);
            b.set(x, y, 6, &planks);
        }
    }
    // Interior and deck.
    b.clear_box(-1, 1, 1, 2, -5, 5);
    for z in -5..=5 {
        for x in -2..=2 {
            if (x + z + roll as i32) % 5 != 0 {
                b.set(x, 3, z, &planks);
            }
        }
    }
    // Mast, cabin roofs and railings.
    for y in 1..=8 {
        b.set(0, y, 0, &log);
    }
    for z in -5..=5 {
        b.set(-2, 4, z, &fence);
        b.set(2, 4, z, &fence);
    }
    b.set(-1, 3, -3, &planks);
    b.set(1, 3, -3, &planks);
    b.chest(0, 1, -2, &loot);
    b.chest(1, 1, 2, &[("emerald", 1), ("iron_ingot", 2), ("golden_apple", 1)]);
}

fn build_ocean_ruin(b: &mut Build, roll: u32) {
    // Scattered mossy stone brick / sandstone foundation with partial columns.
    let block = if roll % 2 == 0 { "mossy_stone_bricks" } else { "sandstone" };
    let trim = if roll % 2 == 0 { "cracked_stone_bricks" } else { "cut_sandstone" };
    for x in -3..=3 {
        for z in -3..=3 {
            if (x + z + roll as i32) % 4 == 0 {
                continue;
            }
            b.set(x, -1, z, if (x * 3 + z * 5 + roll as i32) % 3 == 0 { trim } else { block });
        }
    }
    for y in 0..=2 {
        b.set(-3, y, -3, block);
        b.set(3, y, 3, trim);
        if y <= 1 {
            b.set(3, y, -3, block);
        }
    }
    b.set(0, 0, 0, "chiseled_stone_bricks");
    b.chest(1, 0, 0, &[("iron_ingot", 2), ("emerald", 1), ("fishing_rod", 1), ("bread", 2)]);
}

fn build_ocean_monument(b: &mut Build) {
    // Stepped prismarine ziggurat with a lit core and gold treasure.
    let layer = |b: &mut Build, half: i32, y0: i32, y1: i32, wall: &str, trim: &str| {
        for y in y0..=y1 {
            for x in -half..=half {
                for z in -half..=half {
                    let edge = x.abs() == half || z.abs() == half;
                    if !edge {
                        continue;
                    }
                    let corner = x.abs() == half && z.abs() == half;
                    let block = if corner || (x + z + y) % 7 == 0 {
                        trim
                    } else {
                        wall
                    };
                    b.set(x, y, z, block);
                }
            }
        }
    };
    b.fill(-10, 10, 0, 0, -10, 10, "prismarine_bricks");
    layer(b, 10, 1, 2, "prismarine_bricks", "dark_prismarine");
    layer(b, 8, 3, 4, "prismarine", "prismarine_bricks");
    layer(b, 6, 5, 6, "prismarine", "dark_prismarine");
    layer(b, 4, 7, 8, "prismarine_bricks", "dark_prismarine");
    b.fill(-3, 3, 9, 9, -3, 3, "dark_prismarine");
    // Interior treasure chamber.
    b.fill(-4, 4, 1, 1, -4, 4, "prismarine_bricks");
    b.clear_box(-3, 3, 2, 3, -2, 2);
    b.set(0, 2, 0, "gold_block");
    b.set(0, 3, 0, "gold_block");
    b.set(-2, 2, 0, "sea_lantern");
    b.set(2, 2, 0, "sea_lantern");
    b.set(-2, 2, -2, "sea_lantern");
    b.set(2, 2, 2, "sea_lantern");
    b.chest(0, 2, -2, &[("gold_block", 2), ("gold_ingot", 4), ("diamond", 2), ("emerald", 2)]);
    b.set(0, 10, 0, "sea_lantern");
}

fn build_mansion(b: &mut Build) {
    // Two-storey dark oak and cobblestone mansion with several loot rooms.
    b.fill(-8, 8, 0, 0, -6, 6, "cobblestone");
    b.fill(-8, 8, 1, 1, -6, 6, "dark_oak_planks");
    b.clear_box(-7, 7, 2, 6, -5, 5);
    for y in 2..=6 {
        for x in -8i32..=8 {
            for z in -6i32..=6 {
                let edge = x == -8 || x == 8 || z == -6 || z == 6;
                if !edge {
                    continue;
                }
                let corner = x.abs() == 8 && z.abs() == 6;
                if corner {
                    b.set(x, y, z, "dark_oak_log");
                } else if y == 3 && (x % 4 == 0 || z % 4 == 0) {
                    b.set(x, y, z, "glass_pane");
                } else {
                    b.set(x, y, z, "dark_oak_planks");
                }
            }
        }
    }
    // Doorways and partition walls.
    b.clear(0, 2, 6);
    b.clear(0, 3, 6);
    b.clear(0, 4, 6);
    for z in -5..=5 {
        if !(-1..=1).contains(&z) {
            for y in 2..=5 {
                b.set(0, y, z, "dark_oak_planks");
            }
        }
    }
    for x in -7i32..=7 {
        if x.abs() > 1 {
            for y in 2..=5 {
                b.set(x, y, 0, "dark_oak_planks");
            }
        }
    }
    for y in (2..=5).rev() {
        b.clear(0, y, 0);
    }
    // Roof and upper storey.
    b.fill(-9, 9, 7, 7, -7, 7, "dark_oak_planks");
    b.fill(-5, 5, 8, 8, -4, 4, "dark_oak_planks");
    b.fill(-2, 2, 9, 9, -2, 2, "dark_oak_planks");
    let loot = [("diamond", 1), ("gold_ingot", 2), ("bread", 3), ("iron_ingot", 3), ("emerald", 1)];
    b.chest(-5, 2, -3, &loot);
    b.chest(5, 2, 3, &loot);
    b.chest(5, 2, -3, &[("golden_apple", 1), ("iron_sword", 1), ("bread", 2)]);
    b.chest(-5, 2, 3, &[("emerald", 2), ("gold_ingot", 3)]);
}

fn build_trial_chamber(b: &mut Build) {
    // Underground tuff/copper hall with spawners, copper bulbs and vault chests.
    b.fill(-6, 6, 0, 0, -6, 6, "tuff_bricks");
    b.fill(-6, 6, 8, 8, -6, 6, "tuff_bricks");
    b.clear_box(-5, 5, 1, 7, -5, 5);
    for y in 1..=7 {
        for x in -6i32..=6 {
            for z in -6i32..=6 {
                let edge = x == -6 || x == 6 || z == -6 || z == 6;
                if !edge {
                    continue;
                }
                let corner = x.abs() == 6 && z.abs() == 6;
                if corner {
                    b.set(x, y, z, if y % 2 == 0 { "copper_block" } else { "polished_tuff" });
                } else if (x + z + y) % 9 == 0 {
                    b.set(x, y, z, "chiseled_copper");
                } else {
                    b.set(x, y, z, "tuff_bricks");
                }
            }
        }
    }
    b.clear(0, 1, 6);
    b.clear(0, 2, 6);
    // Interior pillars and partitions.
    for (x, z) in [(-3, -3), (3, -3), (-3, 3), (3, 3)] {
        for y in 1..=5 {
            b.set(x, y, z, "polished_tuff");
        }
    }
    for x in -5i32..=5 {
        if x.abs() > 1 {
            for y in 1..=5 {
                b.set(x, y, -1, "tuff_bricks");
            }
        }
    }
    b.clear(-1, 1, -1);
    b.clear(-1, 2, -1);
    for (x, z) in [(0, 0), (-4, -4), (4, -4), (-4, 4), (4, 4)] {
        b.set(x, 7, z, "copper_bulb");
    }
    b.set(-4, 1, -4, "spawner");
    b.set(4, 1, -4, "spawner");
    b.set(0, 1, 4, "vault");
    b.chest(-4, 1, 3, &[("emerald", 3), ("diamond", 1), ("iron_ingot", 4), ("golden_apple", 1)]);
    b.chest(4, 1, 3, &[("emerald", 2), ("gold_ingot", 2), ("bread", 3)]);
}

#[allow(dead_code)]
fn build_geode(b: &mut Build) {
    // Layered amethyst geode: smooth basalt shell, calcite, amethyst, budding core.
    for dy in -5..=5 {
        for dx in -6..=6 {
            for dz in -6..=6 {
                let d = (dx * dx + dz * dz) as f32 / 36.0 + (dy * dy) as f32 / 25.0;
                if d > 1.0 {
                    continue;
                }
                let block = if d > 0.72 {
                    "smooth_basalt"
                } else if d > 0.46 {
                    "calcite"
                } else if d > 0.16 {
                    "amethyst_block"
                } else {
                    "budding_amethyst"
                };
                b.set(dx, dy, dz, block);
            }
        }
    }
}

fn build_fossil(b: &mut Build) {
    // Small buried spine and rib cage.
    for x in -3..=3 {
        b.set(x, 0, 0, "bone_block");
    }
    for x in [-2, 0, 2] {
        for y in 0..=1 {
            b.set(x, y, -1, "bone_block");
            b.set(x, y, 1, "bone_block");
        }
    }
    b.set(4, 0, 0, "bone_block");
    b.set(4, 1, 0, "bone_block");
    b.set(-4, 0, 0, "bone_block");
    b.set(1, -1, 0, "coal_ore");
    b.set(-2, -1, 1, "coal_ore");
}

/// Median nether floor height around `(cx, cz)` (sampled on a 5x5 grid with `step` spacing),
/// lifted by `lift` blocks and clamped so nether structures sit on the local terrain in the
/// open cavern instead of being buried inside netherrack.
fn nether_base_y(
    generator: &NetherGenerator,
    cx: i32,
    cz: i32,
    step: i32,
    lift: i32,
    max_y: i32,
) -> i32 {
    let mut heights = Vec::new();
    for dz in -2..=2 {
        for dx in -2..=2 {
            if let Some(h) = generator.surface_height(cx + dx * step, cz + dz * step) {
                heights.push(h);
            }
        }
    }
    heights.sort_unstable();
    let median = heights.get(heights.len() / 2).copied().unwrap_or(33);
    (median + lift).clamp(34, max_y)
}

/// Emits a nether bastion remnant intersecting the nether chunk at `pos`.
pub fn generate_nether_bastion(info: &DimensionInfo, pos: ChunkPos, seed: i64, chunk: &mut Chunk) {
    let (ox, oz) = pos.block_origin();
    let cells_x0 = (ox - 12).div_euclid(BASTION_SPACING);
    let cells_x1 = (ox + 16 + 12).div_euclid(BASTION_SPACING);
    let cells_z0 = (oz - 12).div_euclid(BASTION_SPACING);
    let cells_z1 = (oz + 16 + 12).div_euclid(BASTION_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_b1);
            if h % 100 >= 55 {
                continue;
            }
            let cx = cell_x * BASTION_SPACING + 48 + ((h >> 8) % 224) as i32;
            let cz = cell_z * BASTION_SPACING + 48 + ((h >> 20) % 224) as i32;
            if !(cx + 10 >= ox && cx - 10 < ox + 16 && cz + 10 >= oz && cz - 10 < oz + 16) {
                continue;
            }
            let mut writes: Vec<(i32, i32, i32, u16)> = Vec::new();
            let mut pending_bes: Vec<BlockEntity> = Vec::new();
            {
                let mut emit = |wx: i32, y: i32, wz: i32, state: u16, _overwrite: bool| {
                    if wx >= ox
                        && wx < ox + 16
                        && wz >= oz
                        && wz < oz + 16
                        && info.section_index(y).is_some()
                    {
                        writes.push((wx, y, wz, state));
                    }
                };
                let mut add_be = |be: BlockEntity| {
                    if be.x >= ox && be.x < ox + 16 && be.z >= oz && be.z < oz + 16 {
                        pending_bes.push(be);
                    }
                };
                let generator = NetherGenerator::new(seed);
                let gy = nether_base_y(&generator, cx, cz, 5, 1, 58);
                let mut b = Build {
                    cx,
                    cz,
                    gy,
                    emit: &mut emit,
                    add_be: &mut add_be,
                };
                // Carve a pocket so the keep stands in open air, and run blackstone piers
                // down from the platform into the surrounding terrain.
                b.clear_box(-9, 9, 1, 10, -9, 9);
                for (px, pz) in [
                    (-7, -7),
                    (7, -7),
                    (-7, 7),
                    (7, 7),
                    (-7, 0),
                    (7, 0),
                    (0, -7),
                    (0, 7),
                ] {
                    for dy in -1..=-6 {
                        b.set(px, dy, pz, "blackstone");
                    }
                }
                // Platform and outer blackstone walls.
                b.fill(-7, 7, 0, 0, -7, 7, "blackstone");
                b.fill(-6, 6, 0, 0, -6, 6, "polished_blackstone");
                b.fill(-7, 7, 7, 7, -7, 7, "polished_blackstone_bricks");
                for y in 1..=6 {
                    for x in -7i32..=7 {
                        for z in -7i32..=7 {
                            let edge = x.abs() == 7 || z.abs() == 7;
                            if !edge {
                                continue;
                            }
                            let corner = x.abs() == 7 && z.abs() == 7;
                            let block = if corner {
                                "chiseled_polished_blackstone"
                            } else if (x * 5 + z * 3 + y * 7 + b.cx) % 13 == 0 {
                                "gilded_blackstone"
                            } else if (x + z + y) % 2 == 0 {
                                "polished_blackstone_bricks"
                            } else {
                                "blackstone"
                            };
                            b.set(x, y, z, block);
                        }
                    }
                }
                b.clear_box(-6, 6, 1, 6, -6, 6);
                // Inner gold-lined keep.
                b.fill(-3, 3, 1, 1, -3, 3, "polished_blackstone_bricks");
                b.clear_box(-2, 2, 2, 4, -2, 2);
                for y in 2..=4 {
                    for x in -3i32..=3 {
                        for z in -3i32..=3 {
                            let edge = x.abs() == 3 || z.abs() == 3;
                            if edge && !(y <= 3 && x == 0 && z == 3) {
                                b.set(x, y, z, if y == 3 { "gilded_blackstone" } else { "blackstone" });
                            }
                        }
                    }
                }
                b.fill(-3, 3, 5, 5, -3, 3, "polished_blackstone_bricks");
                b.set(0, 2, 2, "gold_block");
                b.set(0, 3, 2, "gold_block");
                b.clear(0, 1, 7);
                b.clear(0, 2, 7);
                b.clear(0, 3, 7);
                b.clear(0, 1, 3);
                b.clear(0, 2, 3);
                b.chest(
                    0,
                    2,
                    0,
                    &[("gold_block", 2), ("gold_ingot", 4), ("ancient_debris", 1), ("diamond", 1)],
                );
                b.chest(4, 1, 4, &[("gold_ingot", 3), ("iron_ingot", 4), ("bread", 2)]);
            }
            for (wx, y, wz, state) in writes {
                chunk.set_block(info, wx, y, wz, state);
            }
            chunk.block_entities.extend(pending_bes);
        }
    }
}

fn build_end_city(b: &mut Build, roll: u32) {
    // Floating end stone island with a purpur tower and chorus plants.
    for dy in -3..=0 {
        let radius = 9 + dy;
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                if dx * dx + dz * dz <= radius * radius {
                    b.set(dx, dy, dz, "end_stone");
                }
            }
        }
    }
    // Main tower.
    b.fill(-4, 4, 1, 1, -4, 4, "end_stone_bricks");
    b.clear_box(-3, 3, 2, 8, -3, 3);
    for y in 2..=10 {
        for x in -4i32..=4 {
            for z in -4i32..=4 {
                let edge = x.abs() == 4 || z.abs() == 4;
                if !edge {
                    continue;
                }
                let corner = x.abs() == 4 && z.abs() == 4;
                let block = if corner {
                    "purpur_pillar"
                } else if y == 5 && (x == 0 || z == 0) {
                    "magenta_stained_glass"
                } else if (y + x + z + roll as i32) % 4 == 0 {
                    "end_stone_bricks"
                } else {
                    "purpur_block"
                };
                b.set(x, y, z, block);
            }
        }
    }
    // Roof tiers and top spire.
    b.fill(-5, 5, 11, 11, -5, 5, "purpur_block");
    b.fill(-3, 3, 12, 12, -3, 3, "end_stone_bricks");
    b.fill(-1, 1, 13, 13, -1, 1, "purpur_block");
    b.set(0, 14, 0, "purpur_pillar");
    b.set(0, 15, 0, "end_rod");
    // Treasure room chests.
    b.chest(2, 2, -2, &[("elytra", 1), ("diamond", 2), ("gold_ingot", 3), ("chorus_fruit", 4)]);
    b.chest(-2, 2, 2, &[("emerald", 3), ("diamond", 2), ("gold_ingot", 2)]);
    // Chorus garden around the island (single-block chorus plants with flowers).
    for (dx, dz, height) in [(6, 4, 3), (-6, -2, 2), (4, -6, 4), (-4, 5, 2)] {
        for y in 1..=height {
            b.set(dx, y, dz, "chorus_plant");
        }
        b.set(dx, height + 1, dz, "chorus_flower");
    }
}

/// Emits End cities (with floating islands and purpur towers) in the End dimension.
pub fn generate_end_structures(info: &DimensionInfo, pos: ChunkPos, seed: i64, chunk: &mut Chunk) {
    let (ox, oz) = pos.block_origin();
    let cells_x0 = (ox - 16).div_euclid(END_CITY_SPACING);
    let cells_x1 = (ox + 16 + 16).div_euclid(END_CITY_SPACING);
    let cells_z0 = (oz - 16).div_euclid(END_CITY_SPACING);
    let cells_z1 = (oz + 16 + 16).div_euclid(END_CITY_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_e1);
            if h % 100 >= 58 {
                continue;
            }
            let cx = cell_x * END_CITY_SPACING + 96 + ((h >> 8) % 240) as i32;
            let cz = cell_z * END_CITY_SPACING + 96 + ((h >> 20) % 240) as i32;
            if cx.abs() < 96 && cz.abs() < 96 {
                continue;
            }
            if !(cx + 16 >= ox && cx - 16 < ox + 16 && cz + 16 >= oz && cz - 16 < oz + 16) {
                continue;
            }
            let mut writes: Vec<(i32, i32, i32, u16)> = Vec::new();
            let mut pending_bes: Vec<BlockEntity> = Vec::new();
            {
                let mut emit = |wx: i32, y: i32, wz: i32, state: u16, _overwrite: bool| {
                    if wx >= ox
                        && wx < ox + 16
                        && wz >= oz
                        && wz < oz + 16
                        && info.section_index(y).is_some()
                    {
                        writes.push((wx, y, wz, state));
                    }
                };
                let mut add_be = |be: BlockEntity| {
                    if be.x >= ox && be.x < ox + 16 && be.z >= oz && be.z < oz + 16 {
                        pending_bes.push(be);
                    }
                };
                let mut b = Build {
                    cx,
                    cz,
                    gy: 72,
                    emit: &mut emit,
                    add_be: &mut add_be,
                };
                build_end_city(&mut b, (h >> 32) as u32);
            }
            for (wx, y, wz, state) in writes {
                chunk.set_block(info, wx, y, wz, state);
            }
            chunk.block_entities.extend(pending_bes);
        }
    }
}

/// Emits a nether fortress intersecting the nether chunk at `pos` (called from the nether
/// chunk generator; `chunk` is the freshly built chunk).
pub fn generate_nether_fortress(info: &DimensionInfo, pos: ChunkPos, seed: i64, chunk: &mut Chunk) {
    let (ox, oz) = pos.block_origin();
    let cells_x0 = (ox - 16).div_euclid(FORTRESS_SPACING);
    let cells_x1 = (ox + 16 + 16).div_euclid(FORTRESS_SPACING);
    let cells_z0 = (oz - 16).div_euclid(FORTRESS_SPACING);
    let cells_z1 = (oz + 16 + 16).div_euclid(FORTRESS_SPACING);
    for cell_x in cells_x0..=cells_x1 {
        for cell_z in cells_z0..=cells_z1 {
            let h = cell_hash(seed, cell_x, cell_z, 0x51_55);
            if h % 100 >= 55 {
                continue;
            }
            let cx = cell_x * FORTRESS_SPACING + 48 + ((h >> 8) % 160) as i32;
            let cz = cell_z * FORTRESS_SPACING + 48 + ((h >> 20) % 160) as i32;
            if !(cx + 14 >= ox && cx - 14 < ox + 16 && cz + 8 >= oz && cz - 8 < oz + 16) {
                continue;
            }
            let generator = NetherGenerator::new(seed);
            let gy = nether_base_y(&generator, cx, cz, 4, 2, 56);
            let mut writes: Vec<(i32, i32, i32, u16)> = Vec::new();
            let mut pending_bes: Vec<BlockEntity> = Vec::new();
            {
                let mut emit = |wx: i32, y: i32, wz: i32, state: u16, _overwrite: bool| {
                    if wx >= ox
                        && wx < ox + 16
                        && wz >= oz
                        && wz < oz + 16
                        && info.section_index(y).is_some()
                    {
                        writes.push((wx, y, wz, state));
                    }
                };
                let mut add_be = |be: BlockEntity| {
                    if be.x >= ox && be.x < ox + 16 && be.z >= oz && be.z < oz + 16 {
                        pending_bes.push(be);
                    }
                };
                let mut b = Build {
                    cx,
                    cz,
                    gy,
                    emit: &mut emit,
                    add_be: &mut add_be,
                };
                // Clear the space around the bridge and towers and add brick piers below.
                b.clear_box(-13, 13, 1, 9, -5, 5);
                for (px, pz) in [(-12, -3), (-12, 3), (12, -3), (12, 3), (-5, 0), (5, 0)] {
                    for dy in -1..=-7 {
                        b.set(px, dy, pz, "nether_bricks");
                    }
                }
                // Bridge corridor along X.
                b.fill(-10, 10, 0, 0, -1, 1, "nether_bricks");
                for y in 1..=2 {
                    for x in -10..=10 {
                        b.set(x, y, -1, "nether_brick_fence");
                        b.set(x, y, 1, "nether_brick_fence");
                    }
                }
                // Tower rooms at both ends.
                for end in [-10, 10] {
                    b.fill(end - 2, end + 2, 0, 0, -3, 3, "nether_bricks");
                    b.fill(end - 2, end + 2, 4, 4, -3, 3, "nether_bricks");
                    for y in 1..=3 {
                        for x in (end - 2)..=(end + 2) {
                            for z in -3..=3 {
                                let edge = x == end - 2 || x == end + 2 || z == -3 || z == 3;
                                if edge {
                                    b.set(x, y, z, "nether_bricks");
                                } else {
                                    b.clear(x, y, z);
                                }
                            }
                        }
                    }
                    // Doorway toward the bridge.
                    b.clear(end, 1, 0);
                    b.clear(end, 2, 0);
                }
                // Chest inside the west tower.
                b.chest(
                    -11,
                    1,
                    1,
                    &[("diamond", 1), ("gold_ingot", 2), ("nether_bricks", 4), ("saddle", 1)],
                );
                // Nether wart patch near the east tower.
                b.fill(5, 7, 0, 0, -2, -2, "soul_sand");
                for x in 5..=7 {
                    b.set(x, 1, -2, "nether_wart");
                }
            }
            for (wx, y, wz, state) in writes {
                chunk.set_block(info, wx, y, wz, state);
            }
            chunk.block_entities.extend(pending_bes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn village_center(seed: i64) -> Option<(i32, i32)> {
        let terrain = NoiseTerrain::new(seed);
        for cx in -2..=2 {
            for cz in -2..=2 {
                if let Some((x, z, _, _)) = village_site(&terrain, cx, cz) {
                    return Some((x, z));
                }
            }
        }
        None
    }

    #[test]
    fn ores_and_deepslate_generate_in_noise_chunks() {
        let terrain = NoiseTerrain::new(0x5eed);
        let info = DimensionInfo::overworld();
        let mut counts: HashMap<&'static str, usize> = HashMap::new();
        for cx in 0..3 {
            for cz in 0..3 {
                let chunk = terrain.generate(&info, ChunkPos::new(cx, cz));
                for x in 0..16 {
                    for z in 0..16 {
                        for y in -64..=64 {
                            let name = data::block_name(chunk.get_block(
                                &info,
                                cx * 16 + x,
                                y,
                                cz * 16 + z,
                            ));
                            if name.ends_with("_ore") || name == "deepslate" {
                                *counts.entry(name).or_default() += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(counts.get("deepslate").copied().unwrap_or(0) > 100, "deepslate strata missing");
        let families: &[&[&str]] = &[
            &["coal_ore", "deepslate_coal_ore"],
            &["iron_ore", "deepslate_iron_ore"],
            &["copper_ore", "deepslate_copper_ore"],
            &["gold_ore", "deepslate_gold_ore"],
            &["redstone_ore", "deepslate_redstone_ore"],
            &["lapis_ore", "deepslate_lapis_ore"],
            &["diamond_ore", "deepslate_diamond_ore"],
        ];
        for family in families {
            let total: usize = family
                .iter()
                .map(|name| counts.get(name).copied().unwrap_or(0))
                .sum();
            assert!(total > 0, "no ore of family {family:?} generated: {counts:?}");
        }
    }

    #[test]
    fn structures_generate_chunks_with_chests_and_portal_rooms() {
        let seed = 0x1234_5678;
        let terrain = NoiseTerrain::new(seed);
        let info = DimensionInfo::overworld();
        let (vx, vz) = village_center(seed).expect("a village cell near origin");
        let center_chunk = ChunkPos::from_block(vx, vz);
        let mut chest_entities = 0;
        let mut village_blocks = 0;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let cp = ChunkPos::new(center_chunk.x + dx, center_chunk.z + dz);
                let chunk = terrain.generate(&info, cp);
                chest_entities += chunk.block_entities.len();
                let (ox, oz) = cp.block_origin();
                for x in 0..16 {
                    for z in 0..16 {
                        for y in -64..=200 {
                            let name = data::block_name(chunk.get_block(&info, ox + x, y, oz + z));
                            if matches!(
                                name,
                                "oak_planks" | "spruce_planks" | "chest" | "dirt_path" | "sandstone"
                            ) {
                                village_blocks += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(chest_entities >= 1, "village houses should contain loot chests");
        assert!(village_blocks > 20, "village blocks should be generated, got {village_blocks}");
        // Chunk generation is deterministic for the same position and seed.
        let a = terrain.generate(&info, center_chunk);
        let b = terrain.generate(&info, center_chunk);
        assert_eq!(a.block_entities.len(), b.block_entities.len());
        assert_eq!(
            a.get_block(&info, vx, terrain.height_at(vx, vz) + 2, vz),
            b.get_block(&info, vx, terrain.height_at(vx, vz) + 2, vz)
        );

        // Stronghold: portal room with 12 End portal frames and two chests.
        let mut stronghold = None;
        for cx in -1..=1 {
            for cz in -1..=1 {
                let h = cell_hash(seed, cx, cz, 0x51_44);
                if h % 100 < 70 {
                    let x = cx * STRONGHOLD_SPACING + 96 + ((h >> 8) % 256) as i32;
                    let z = cz * STRONGHOLD_SPACING + 96 + ((h >> 20) % 256) as i32;
                    stronghold = Some((x, z));
                }
            }
        }
        let (sx, sz) = stronghold.expect("a stronghold cell near origin");
        let scp = ChunkPos::from_block(sx, sz);
        let mut frames = 0;
        let mut stronghold_chests = 0;
        let mut bricks = 0;
        for dx in -2..=2 {
            for dz in -2..=2 {
                let cp = ChunkPos::new(scp.x + dx, scp.z + dz);
                let chunk = terrain.generate(&info, cp);
                stronghold_chests += chunk.block_entities.len();
                let (ox, oz) = cp.block_origin();
                for x in 0..16 {
                    for z in 0..16 {
                        for y in 20..=32 {
                            let name = data::block_name(chunk.get_block(&info, ox + x, y, oz + z));
                            match name {
                                "end_portal_frame" => frames += 1,
                                "stone_bricks" | "mossy_stone_bricks" => bricks += 1,
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(frames, 12, "stronghold portal room should hold 12 End portal frames");
        assert!(bricks > 100, "stronghold brick room missing, got {bricks}");
        assert!(stronghold_chests >= 2, "stronghold chests missing");

        // Ruined portal: obsidian and crying obsidian appear near a portal cell.
        let mut portal = None;
        for cx in -2..=2 {
            for cz in -2..=2 {
                let h = cell_hash(seed, cx, cz, 0x51_22);
                if h % 100 < 42 {
                    let x = cx * PORTAL_SPACING + 48 + ((h >> 8) % 160) as i32;
                    let z = cz * PORTAL_SPACING + 48 + ((h >> 20) % 160) as i32;
                    let gy = terrain.height_at(x, z);
                    if gy > WATER_LEVEL + 1 && gy <= 110 {
                        portal = Some((x, z));
                        break;
                    }
                }
            }
        }
        let (px, pz) = portal.expect("a ruined portal cell near origin");
        let pcp = ChunkPos::from_block(px, pz);
        let mut obsidian = 0;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let cp = ChunkPos::new(pcp.x + dx, pcp.z + dz);
                let chunk = terrain.generate(&info, cp);
                let (ox, oz) = cp.block_origin();
                for x in 0..16 {
                    for z in 0..16 {
                        for y in 40..=140 {
                            let name = data::block_name(chunk.get_block(&info, ox + x, y, oz + z));
                            if name == "obsidian" || name == "crying_obsidian" {
                                obsidian += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(obsidian >= 3, "ruined portal obsidian frame missing, got {obsidian}");
    }

    #[test]
    fn nether_fortress_and_ores_generate() {
        let seed = 0x2222;
        let info = DimensionInfo::nether();
        let mut fort = None;
        for cx in -1..=1 {
            for cz in -1..=1 {
                let h = cell_hash(seed, cx, cz, 0x51_55);
                if h % 100 < 55 {
                    let x = cx * FORTRESS_SPACING + 48 + ((h >> 8) % 160) as i32;
                    let z = cz * FORTRESS_SPACING + 48 + ((h >> 20) % 160) as i32;
                    fort = Some((x, z));
                    break;
                }
            }
            if fort.is_some() {
                break;
            }
        }
        let (fx, fz) = fort.expect("fortress cell");
        let c0 = ChunkPos::from_block(fx - 16, fz - 8);
        let c1 = ChunkPos::from_block(fx + 16, fz + 8);
        let mut bricks = 0;
        let mut chests = 0;
        for cx in c0.x..=c1.x {
            for cz in c0.z..=c1.z {
                let mut chunk = Chunk::new(ChunkPos::new(cx, cz), &info);
                generate_nether_fortress(&info, ChunkPos::new(cx, cz), seed, &mut chunk);
                chests += chunk.block_entities.len();
                let (ox, oz) = chunk.pos.block_origin();
                for x in 0..16 {
                    for z in 0..16 {
                        for y in 24..=80 {
                            let name = data::block_name(chunk.get_block(&info, ox + x, y, oz + z));
                            if name == "nether_bricks" || name == "nether_brick_fence" {
                                bricks += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(bricks > 50, "fortress bricks missing, got {bricks}");
        assert!(chests >= 1, "fortress chest missing");
    }

    fn run_builder(
        f: impl FnOnce(&mut Build),
    ) -> (HashMap<(i32, i32, i32), u16>, Vec<BlockEntity>) {
        let mut blocks = HashMap::new();
        let mut bes = Vec::new();
        {
            let mut emit = |x: i32, y: i32, z: i32, state: u16, _overwrite: bool| {
                blocks.insert((x, y, z), state);
            };
            let mut add_be = |be: BlockEntity| bes.push(be);
            let mut b = Build {
                cx: 100,
                cz: -200,
                gy: 30,
                emit: &mut emit,
                add_be: &mut add_be,
            };
            f(&mut b);
        }
        (blocks, bes)
    }

    fn names(blocks: &HashMap<(i32, i32, i32), u16>) -> HashMap<&'static str, usize> {
        let mut out = HashMap::new();
        for &state in blocks.values() {
            *out.entry(data::block_name(state)).or_insert(0) += 1;
        }
        out
    }

    #[test]
    fn additional_structure_templates_are_complete() {
        use super::*;

        let (blocks, bes) = run_builder(|b| build_mineshaft(b));
        let n = names(&blocks);
        assert!(n.get("oak_planks").copied().unwrap_or(0) > 80);
        assert!(n.get("rail").copied().unwrap_or(0) > 20);
        assert!(n.get("oak_fence").copied().unwrap_or(0) > 10);
        assert!(bes.len() >= 3, "mineshaft chests missing");

        let (blocks, bes) = run_builder(|b| build_jungle_temple(b));
        let n = names(&blocks);
        assert!(n.get("mossy_cobblestone").copied().unwrap_or(0) > 20);
        assert!(n.get("dispenser").copied().unwrap_or(0) >= 1);
        assert!(bes.len() >= 2);

        let (blocks, bes) = run_builder(|b| build_witch_hut(b));
        let n = names(&blocks);
        assert!(n.get("cauldron").copied().unwrap_or(0) >= 1);
        assert!(n.get("brewing_stand").copied().unwrap_or(0) >= 1);
        assert!(n.get("oak_fence").copied().unwrap_or(0) >= 5);
        assert_eq!(bes.len(), 1);

        let (blocks, bes) = run_builder(|b| build_igloo(b));
        let n = names(&blocks);
        assert!(n.get("snow_block").copied().unwrap_or(0) > 40);
        assert!(n.get("white_wool").copied().unwrap_or(0) >= 9);
        assert!(n.get("stone_bricks").copied().unwrap_or(0) > 15);
        assert_eq!(bes.len(), 1);

        let (blocks, bes) = run_builder(|b| build_shipwreck(b, 1));
        let n = names(&blocks);
        assert!(n.get("spruce_planks").copied().unwrap_or(0) > 50);
        assert!(n.get("spruce_log").copied().unwrap_or(0) >= 2);
        assert!(bes.len() >= 2);

        let (blocks, bes) = run_builder(|b| build_ocean_ruin(b, 0));
        let n = names(&blocks);
        assert!(n.get("mossy_stone_bricks").copied().unwrap_or(0) > 5);
        assert_eq!(bes.len(), 1);

        let (blocks, bes) = run_builder(|b| build_ocean_monument(b));
        let n = names(&blocks);
        assert!(n.get("prismarine_bricks").copied().unwrap_or(0) > 100);
        assert!(n.get("dark_prismarine").copied().unwrap_or(0) > 50);
        assert!(n.get("gold_block").copied().unwrap_or(0) >= 2);
        assert!(n.get("sea_lantern").copied().unwrap_or(0) >= 4);
        assert!(bes.len() >= 1);

        let (blocks, bes) = run_builder(|b| build_mansion(b));
        let n = names(&blocks);
        assert!(n.get("dark_oak_planks").copied().unwrap_or(0) > 150);
        assert!(n.get("dark_oak_log").copied().unwrap_or(0) >= 4);
        assert!(bes.len() >= 4);

        let (blocks, bes) = run_builder(|b| build_trial_chamber(b));
        let n = names(&blocks);
        assert!(n.get("tuff_bricks").copied().unwrap_or(0) > 150);
        assert!(n.get("copper_bulb").copied().unwrap_or(0) >= 4);
        assert!(n.get("spawner").copied().unwrap_or(0) >= 1);
        assert!(n.get("vault").copied().unwrap_or(0) >= 1);
        assert!(bes.len() >= 2);

        let (blocks, _) = run_builder(|b| build_geode(b));
        let n = names(&blocks);
        assert!(n.get("smooth_basalt").copied().unwrap_or(0) > 30);
        assert!(n.get("calcite").copied().unwrap_or(0) > 20);
        assert!(n.get("amethyst_block").copied().unwrap_or(0) > 10);
        assert!(n.get("budding_amethyst").copied().unwrap_or(0) > 0);

        let (blocks, _) = run_builder(|b| build_fossil(b));
        let n = names(&blocks);
        assert!(n.get("bone_block").copied().unwrap_or(0) > 8);
        assert!(n.get("coal_ore").copied().unwrap_or(0) >= 2);

        let (blocks, bes) = run_builder(|b| build_end_city(b, 3));
        let n = names(&blocks);
        assert!(n.get("end_stone").copied().unwrap_or(0) > 100);
        assert!(n.get("purpur_block").copied().unwrap_or(0) > 80);
        assert!(n.get("end_stone_bricks").copied().unwrap_or(0) > 40);
        assert!(n.get("chorus_flower").copied().unwrap_or(0) >= 2);
        assert!(bes.len() >= 2);
    }

    #[test]
    fn nether_bastion_and_end_city_generate_in_chunks() {
        let seed = 0x3333;
        let nether_info = DimensionInfo::nether();
        let mut bastion = None;
        for cx in -1..=1 {
            for cz in -1..=1 {
                let h = cell_hash(seed, cx, cz, 0x51_b1);
                if h % 100 < 55 {
                    let x = cx * BASTION_SPACING + 48 + ((h >> 8) % 224) as i32;
                    let z = cz * BASTION_SPACING + 48 + ((h >> 20) % 224) as i32;
                    bastion = Some((x, z));
                    break;
                }
            }
            if bastion.is_some() {
                break;
            }
        }
        let (bx, bz) = bastion.expect("bastion cell");
        let c0 = ChunkPos::from_block(bx - 9, bz - 9);
        let c1 = ChunkPos::from_block(bx + 9, bz + 9);
        let mut blackstone = 0;
        let mut gold = 0;
        let mut bastion_chests = 0;
        for cx in c0.x..=c1.x {
            for cz in c0.z..=c1.z {
                let mut chunk = Chunk::new(ChunkPos::new(cx, cz), &nether_info);
                generate_nether_bastion(&nether_info, ChunkPos::new(cx, cz), seed, &mut chunk);
                bastion_chests += chunk.block_entities.len();
                let (ox, oz) = chunk.pos.block_origin();
                for x in 0..16 {
                    for z in 0..16 {
                        for y in 24..=80 {
                            let name = data::block_name(chunk.get_block(&nether_info, ox + x, y, oz + z));
                            match name {
                                "blackstone" | "polished_blackstone" | "polished_blackstone_bricks"
                                | "chiseled_polished_blackstone" | "gilded_blackstone" => blackstone += 1,
                                "gold_block" => gold += 1,
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        assert!(blackstone > 200, "bastion walls missing, got {blackstone}");
        assert!(gold >= 2, "bastion gold blocks missing");
        assert!(bastion_chests >= 2, "bastion chests missing");

        let end_info = DimensionInfo::end();
        let mut end_city = None;
        for cx in -2..=2 {
            for cz in -2..=2 {
                let h = cell_hash(seed, cx, cz, 0x51_e1);
                if h % 100 >= 58 {
                    continue;
                }
                let x = cx * END_CITY_SPACING + 96 + ((h >> 8) % 240) as i32;
                let z = cz * END_CITY_SPACING + 96 + ((h >> 20) % 240) as i32;
                if x.abs() >= 96 || z.abs() >= 96 {
                    end_city = Some((x, z));
                    break;
                }
            }
            if end_city.is_some() {
                break;
            }
        }
        let (ex, ez) = end_city.expect("end city cell");
        let e0 = ChunkPos::from_block(ex - 10, ez - 10);
        let e1 = ChunkPos::from_block(ex + 10, ez + 10);
        let mut purpur = 0;
        let mut city_chests = 0;
        for cx in e0.x..=e1.x {
            for cz in e0.z..=e1.z {
                let mut chunk = Chunk::new(ChunkPos::new(cx, cz), &end_info);
                generate_end_structures(&end_info, ChunkPos::new(cx, cz), seed, &mut chunk);
                city_chests += chunk.block_entities.len();
                let (ox, oz) = chunk.pos.block_origin();
                for x in 0..16 {
                    for z in 0..16 {
                        for y in 68..=90 {
                            let name = data::block_name(chunk.get_block(&end_info, ox + x, y, oz + z));
                            if name == "purpur_block" || name == "purpur_pillar" {
                                purpur += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(purpur > 100, "end city tower missing, got {purpur}");
        assert!(city_chests >= 2, "end city chests missing");
    }

    #[test]
    fn gridded_trial_chamber_and_mineshaft_generate_through_noise() {
        let seed = 0x1234_5678;
        let terrain = NoiseTerrain::new(seed);
        let info = DimensionInfo::overworld();
        // Trial chamber: fixed underground y=-20, independent of biome.
        let mut trial = None;
        for cx in -2..=2 {
            for cz in -2..=2 {
                let h = cell_hash(seed, cx, cz, 0x51_ee);
                if h % 100 < 55 {
                    let x = cx * TRIAL_SPACING + 96 + ((h >> 8) % 256) as i32;
                    let z = cz * TRIAL_SPACING + 96 + ((h >> 20) % 256) as i32;
                    trial = Some((x, z));
                    break;
                }
            }
            if trial.is_some() {
                break;
            }
        }
        let (tx, tz) = trial.expect("trial chamber cell");
        let cp = ChunkPos::from_block(tx, tz);
        let mut tuff = 0;
        let mut chests = 0;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let chunk = terrain.generate(&info, ChunkPos::new(cp.x + dx, cp.z + dz));
                chests += chunk.block_entities.len();
                let (ox, oz) = chunk.pos.block_origin();
                for x in 0..16 {
                    for z in 0..16 {
                        for y in -22..=-10 {
                            if data::block_name(chunk.get_block(&info, ox + x, y, oz + z)) == "tuff_bricks" {
                                tuff += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(tuff > 100, "trial chamber not generated through noise chunks, got {tuff}");
        assert!(chests >= 2, "trial chamber chests missing");

        // Mineshaft: underground wooden corridor with rails.
        let mut shaft = None;
        for cx in -2..=2 {
            for cz in -2..=2 {
                let h = cell_hash(seed, cx, cz, 0x51_66);
                if h % 100 >= 62 {
                    continue;
                }
                let x = cx * MINESHAFT_SPACING + 64 + ((h >> 8) % 224) as i32;
                let z = cz * MINESHAFT_SPACING + 64 + ((h >> 20) % 224) as i32;
                if terrain.height_at(x, z) <= WATER_LEVEL + 2 {
                    continue;
                }
                shaft = Some((x, z));
                break;
            }
            if shaft.is_some() {
                break;
            }
        }
        let (mx, mz) = shaft.expect("mineshaft cell");
        let layers = terrain.height_at(mx, mz);
        let gy = (layers - 20).clamp(-48, 42);
        let mut planks = 0;
        let mut rails = 0;
        for dx in -2..=2 {
            for dz in -2..=2 {
                let cp = ChunkPos::from_block(mx, mz);
                let chunk = terrain.generate(&info, ChunkPos::new(cp.x + dx, cp.z + dz));
                let (ox, oz) = chunk.pos.block_origin();
                for x in 0..16 {
                    for z in 0..16 {
                        for y in gy..=gy + 3 {
                            let name = data::block_name(chunk.get_block(&info, ox + x, y, oz + z));
                            if name == "oak_planks" {
                                planks += 1;
                            } else if name == "rail" {
                                rails += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(planks > 20 && rails > 5, "mineshaft not generated through noise chunks: planks={planks} rails={rails}");
    }

}
