//! Temporary in-progress chunk buffer used while generating terrain (blocks + WG heightmap).

use crate::chunk::ChunkPos;

pub struct GenChunk {
    pub pos: ChunkPos,
    pub min_y: i32,
    pub height: i32,
    blocks: Vec<u16>,
    /// First available (y + 1) for `WORLD_SURFACE_WG`, absolute y per column.
    world_surface: Vec<i32>,
}

impl GenChunk {
    pub fn new(pos: ChunkPos, min_y: i32, height: i32) -> Self {
        GenChunk {
            pos,
            min_y,
            height,
            blocks: vec![0u16; (16 * 16 * height) as usize],
            world_surface: vec![min_y; 256],
        }
    }

    #[inline]
    pub fn in_bounds(&self, y: i32) -> bool {
        y >= self.min_y && y < self.min_y + self.height
    }

    #[inline]
    fn index(&self, x: i32, y: i32, z: i32) -> usize {
        (((y - self.min_y) as usize) << 8) | ((z as usize & 15) << 4) | (x as usize & 15)
    }

    #[inline]
    pub fn get_block(&self, x: i32, y: i32, z: i32) -> u16 {
        if !self.in_bounds(y) {
            return 0;
        }
        self.blocks[self.index(x, y, z)]
    }

    #[inline]
    pub fn set_block(&mut self, x: i32, y: i32, z: i32, state: u16) {
        if !self.in_bounds(y) {
            return;
        }
        let idx = self.index(x, y, z);
        self.blocks[idx] = state;
    }

    /// `protoChunk.setBlockState` during worldgen statuses that update `WORLD_SURFACE_WG`.
    pub fn set_block_wg(&mut self, x: i32, y: i32, z: i32, state: u16) {
        if !self.in_bounds(y) {
            return;
        }
        let idx = self.index(x, y, z);
        self.blocks[idx] = state;
        self.update_world_surface(x, z, y, state);
    }

    #[inline]
    pub fn world_surface_first_available(&self, x: i32, z: i32) -> i32 {
        self.world_surface[((z as usize & 15) << 4) | (x as usize & 15)]
    }

    #[inline]
    pub fn get_height_wg(&self, x: i32, z: i32) -> i32 {
        self.world_surface_first_available(x, z) - 1
    }

    /// `Heightmap.update` for `WORLD_SURFACE_WG` (predicate: not air).
    pub fn update_world_surface(&mut self, x: i32, z: i32, y: i32, state: u16) {
        let col = ((z as usize & 15) << 4) | (x as usize & 15);
        let first_available = self.world_surface[col];
        if y <= first_available - 2 {
            return;
        }
        let opaque = !mcs_data::is_air(state);
        if opaque {
            if y >= first_available {
                self.world_surface[col] = y + 1;
            }
        } else if first_available - 1 == y {
            let mut yy = y - 1;
            while yy >= self.min_y {
                let idx = self.index(x, yy, z);
                if !mcs_data::is_air(self.blocks[idx]) {
                    self.world_surface[col] = yy + 1;
                    return;
                }
                yy -= 1;
            }
            self.world_surface[col] = self.min_y;
        }
    }

    pub fn blocks(&self) -> &[u16] {
        &self.blocks
    }
}
