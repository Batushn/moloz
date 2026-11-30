//! `Occupancy`: one world-aligned grid that says "is there something solid here?".
//!
//! Every body is stamped into it. The lighting shader traces rays through it for sun
//! shadows and samples its mips for ambient occlusion, so lighting never needs to know
//! about individual bodies. (Teardown calls this the shadow volume.)
//!
//! Level 0 has one cell per voxel (255 = solid). Each higher level halves the resolution
//! and stores the rounded-up average of its 8 children, so a cell is non-zero exactly
//! when anything inside it is solid. That lets rays skip empty space in big steps.

use crate::volume::Volume;
use glam::{IVec3, Quat, UVec3, Vec3};

pub const LEVELS: usize = 5;

/// Inclusive box of level-0 cells.
pub type CellBox = (IVec3, IVec3);

pub struct Occupancy {
    pub origin: Vec3,
    pub voxel_size: f32,
    dims: UVec3,
    levels: Vec<Vec<u8>>,
    /// Level 0 with only static bodies in it. Dynamic bodies are stamped on top each time they move.
    stat: Vec<u8>,
    uploads: Vec<CellBox>,
    upload_all: bool,
}

fn level_dims(dims: UVec3, level: usize) -> UVec3 {
    dims >> level as u32
}

fn idx(dims: UVec3, p: IVec3) -> usize {
    (p.x as u32 + dims.x * (p.y as u32 + dims.y * p.z as u32)) as usize
}

impl Occupancy {
    /// `dims` is rounded up to a multiple of 16 so every level divides evenly.
    pub fn new(origin: Vec3, voxel_size: f32, dims: UVec3) -> Self {
        let dims = (dims + 15) / 16 * 16;
        let levels = (0..LEVELS)
            .map(|l| {
                let d = level_dims(dims, l);
                vec![0u8; (d.x * d.y * d.z) as usize]
            })
            .collect::<Vec<_>>();
        let stat = levels[0].clone();
        Self { origin, voxel_size, dims, levels, stat, uploads: Vec::new(), upload_all: true }
    }

    pub fn dims(&self) -> UVec3 {
        self.dims
    }

    pub fn level_dims(&self, level: usize) -> UVec3 {
        level_dims(self.dims, level)
    }

    pub fn level(&self, level: usize) -> &[u8] {
        &self.levels[level]
    }

    /// True if the level-0 cell containing the world point is solid.
    pub fn solid_at(&self, world: Vec3) -> bool {
        let c = ((world - self.origin) / self.voxel_size).floor().as_ivec3();
        c.cmpge(IVec3::ZERO).all() && c.cmplt(self.dims.as_ivec3()).all() && self.levels[0][idx(self.dims, c)] != 0
    }

    /// The cells a body's oriented box can touch, clamped to the grid. `None` if fully outside.
    pub fn body_cells(&self, volume: &Volume, pos: Vec3, rot: Quat, body_voxel: f32) -> Option<CellBox> {
        let size = volume.size().as_vec3() * body_voxel;
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for i in 0..8 {
            let corner = Vec3::new((i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32) * size;
            let w = pos + rot * corner;
            lo = lo.min(w);
            hi = hi.max(w);
        }
        self.clamp_box(
            ((lo - self.origin) / self.voxel_size).floor().as_ivec3(),
            ((hi - self.origin) / self.voxel_size).floor().as_ivec3(),
        )
    }

    /// The cells covered by a world-space box, clamped to the grid.
    pub fn world_cells(&self, lo: Vec3, hi: Vec3) -> Option<CellBox> {
        self.clamp_box(
            ((lo - self.origin) / self.voxel_size).floor().as_ivec3(),
            ((hi - self.origin) / self.voxel_size).floor().as_ivec3(),
        )
    }

    fn clamp_box(&self, lo: IVec3, hi: IVec3) -> Option<CellBox> {
        let lo = lo.max(IVec3::ZERO);
        let hi = hi.min(self.dims.as_ivec3() - 1);
        lo.cmple(hi).all().then_some((lo, hi))
    }

    /// Empties the static layer inside `cells`.
    pub fn clear_static(&mut self, cells: CellBox) {
        fill(&mut self.stat, self.dims, cells, 0);
    }

    /// Stamps a body into the static layer, touching only `clip`.
    pub fn stamp_static(&mut self, volume: &Volume, pos: Vec3, rot: Quat, body_voxel: f32, clip: CellBox) {
        let (origin, vs, dims) = (self.origin, self.voxel_size, self.dims);
        stamp(&mut self.stat, dims, origin, vs, volume, pos, rot, body_voxel, clip);
    }

    /// Resets `cells` of the combined grid back to the static layer.
    pub fn restore_static(&mut self, cells: CellBox) {
        let (lo, hi) = cells;
        let row = (hi.x - lo.x + 1) as usize;
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                let i = idx(self.dims, IVec3::new(lo.x, y, z));
                self.levels[0][i..i + row].copy_from_slice(&self.stat[i..i + row]);
            }
        }
    }

    /// Stamps a dynamic body into the combined grid.
    pub fn stamp_dynamic(&mut self, volume: &Volume, pos: Vec3, rot: Quat, body_voxel: f32, clip: CellBox) {
        let (origin, vs, dims) = (self.origin, self.voxel_size, self.dims);
        stamp(&mut self.levels[0], dims, origin, vs, volume, pos, rot, body_voxel, clip);
    }

    /// Recomputes the coarse levels over `cells` and queues the region for GPU upload.
    pub fn finish(&mut self, cells: CellBox) {
        let (mut lo, mut hi) = cells;
        for l in 1..LEVELS {
            lo >>= 1;
            hi >>= 1;
            let (fine_dims, coarse_dims) = (level_dims(self.dims, l - 1), level_dims(self.dims, l));
            let (fine, coarse) = {
                let (a, b) = self.levels.split_at_mut(l);
                (&a[l - 1], &mut b[0])
            };
            for z in lo.z..=hi.z {
                for y in lo.y..=hi.y {
                    for x in lo.x..=hi.x {
                        let mut sum = 0u32;
                        for k in 0..8 {
                            let p = IVec3::new(x * 2 + (k & 1), y * 2 + ((k >> 1) & 1), z * 2 + ((k >> 2) & 1));
                            sum += fine[idx(fine_dims, p)] as u32;
                        }
                        coarse[idx(coarse_dims, IVec3::new(x, y, z))] = sum.div_ceil(8) as u8;
                    }
                }
            }
        }
        self.uploads.push(cells);
    }

    /// Regions changed since the last call. `None` means "upload everything".
    pub fn take_uploads(&mut self) -> Option<Vec<CellBox>> {
        if std::mem::take(&mut self.upload_all) {
            self.uploads.clear();
            return None;
        }
        Some(std::mem::take(&mut self.uploads))
    }

    /// Copies the bytes of an inclusive cell box out of one level, x-fastest.
    pub fn read_region(&self, level: usize, lo: IVec3, hi: IVec3) -> Vec<u8> {
        let dims = level_dims(self.dims, level);
        let row = (hi.x - lo.x + 1) as usize;
        let mut out = Vec::with_capacity(row * ((hi.y - lo.y + 1) * (hi.z - lo.z + 1)) as usize);
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                let i = idx(dims, IVec3::new(lo.x, y, z));
                out.extend_from_slice(&self.levels[level][i..i + row]);
            }
        }
        out
    }
}

fn fill(grid: &mut [u8], dims: UVec3, cells: CellBox, value: u8) {
    let (lo, hi) = cells;
    let row = (hi.x - lo.x + 1) as usize;
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            let i = idx(dims, IVec3::new(lo.x, y, z));
            grid[i..i + row].fill(value);
        }
    }
}

/// Marks every grid cell whose centre falls inside a solid voxel of the body.
/// Sampling from the grid side (instead of pushing voxels) leaves no holes when the body is rotated.
#[allow(clippy::too_many_arguments)]
fn stamp(
    grid: &mut [u8],
    dims: UVec3,
    origin: Vec3,
    voxel_size: f32,
    volume: &Volume,
    pos: Vec3,
    rot: Quat,
    body_voxel: f32,
    clip: CellBox,
) {
    let (lo, hi) = clip;
    let inv = rot.inverse();
    let to_local = |cell: Vec3| inv * (origin + (cell + 0.5) * voxel_size - pos) / body_voxel;
    let base = to_local(lo.as_vec3());
    let dx = inv * Vec3::X * (voxel_size / body_voxel);
    let dy = inv * Vec3::Y * (voxel_size / body_voxel);
    let dz = inv * Vec3::Z * (voxel_size / body_voxel);
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            let row = base + dy * (y - lo.y) as f32 + dz * (z - lo.z) as f32;
            let i = idx(dims, IVec3::new(lo.x, y, z));
            for x in lo.x..=hi.x {
                let p = (row + dx * (x - lo.x) as f32).floor().as_ivec3();
                if volume.get(p) != 0 {
                    grid[i + (x - lo.x) as usize] = 255;
                }
            }
        }
    }
}
