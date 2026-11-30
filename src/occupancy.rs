//! `Occupancy`: one world-aligned grid that says "is there something solid here?".
//!
//! Every body is stamped into it. The lighting shader traces rays through it for sun
//! shadows and samples its mips for ambient occlusion, so lighting never needs to know
//! about individual bodies. (Teardown calls this the shadow volume.)
//!
//! Level 0 has one cell per voxel by default and stores the material id of what fills it
//! (0 = empty), so rays traced through it know the colour they hit; `World::set_occupancy_cell`
//! makes cells bigger than voxels (a cell is solid when any voxel in it is), which cuts
//! memory by the cube of the ratio for big worlds and fine voxels. Each higher level halves the resolution
//! and stores the rounded-up share of its 8 children that are solid (255 = all), so a cell is
//! non-zero exactly when anything inside it is solid. That lets rays skip empty space in big steps.

use crate::volume::Volume;
use glam::{IVec3, Quat, UVec3, Vec3};

pub const LEVELS: usize = 5;

/// Inclusive box of level-0 cells.
pub type CellBox = (IVec3, IVec3);

pub struct Occupancy {
    pub origin: Vec3,
    /// Edge length of one cell in metres (the voxel size unless set otherwise).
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

    /// Material id in the level-0 cell containing the world point (0 = empty or outside).
    pub fn material_at(&self, world: Vec3) -> u8 {
        let c = ((world - self.origin) / self.voxel_size).floor().as_ivec3();
        if c.cmpge(IVec3::ZERO).all() && c.cmplt(self.dims.as_ivec3()).all() {
            self.levels[0][idx(self.dims, c)]
        } else {
            0
        }
    }

    /// Top of the highest solid cell in the column (x, z) at or below `from_y`, in metres.
    /// `None` when the column is empty down there or outside the grid.
    pub fn top_below(&self, x: f32, z: f32, from_y: f32) -> Option<f32> {
        let c = ((Vec3::new(x, from_y, z) - self.origin) / self.voxel_size).floor().as_ivec3();
        let d = self.dims.as_ivec3();
        if c.x < 0 || c.z < 0 || c.x >= d.x || c.z >= d.z || c.y < 0 {
            return None;
        }
        // Skip empty space in steps of level-2 cells (4 cells tall).
        let (l2, d2) = (&self.levels[2], level_dims(self.dims, 2));
        let mut y = c.y.min(d.y - 1);
        while y >= 0 {
            let coarse = IVec3::new(c.x >> 2, y >> 2, c.z >> 2);
            if l2[idx(d2, coarse)] == 0 {
                y = (y & !3) - 1;
                continue;
            }
            if self.levels[0][idx(self.dims, IVec3::new(c.x, y, c.z))] != 0 {
                return Some(self.origin.y + (y + 1) as f32 * self.voxel_size);
            }
            y -= 1;
        }
        None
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
        if (body_voxel - vs).abs() < 1e-6 {
            stamp(&mut self.stat, dims, origin, vs, volume, pos, rot, body_voxel, clip);
        } else {
            splat(&mut self.stat, dims, origin, vs, volume, pos, rot, body_voxel, clip);
        }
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

    /// Stamps a dynamic body into the combined grid. `voxels` is its solid voxel count: when
    /// that is much smaller than the box it covers (thin, hollow or tilted bodies), its voxels
    /// are splatted instead of sampling every cell of the box.
    pub fn stamp_dynamic(&mut self, volume: &Volume, voxels: usize, pos: Vec3, rot: Quat, body_voxel: f32, clip: CellBox) {
        let (origin, vs, dims) = (self.origin, self.voxel_size, self.dims);
        let d = (clip.1 - clip.0 + 1).as_i64vec3();
        let cells = (d.x * d.y * d.z) as usize;
        if voxels * 3 < cells || (body_voxel - vs).abs() > 1e-6 {
            splat(&mut self.levels[0], dims, origin, vs, volume, pos, rot, body_voxel, clip);
        } else {
            stamp(&mut self.levels[0], dims, origin, vs, volume, pos, rot, body_voxel, clip);
        }
    }

    /// Writes single level-0 cells (material ids) that fall inside `clip` (sprite stamps).
    pub fn set_cells(&mut self, cells: &[(IVec3, u8)], clip: CellBox) {
        let (lo, hi) = clip;
        for &(c, m) in cells {
            if c.cmpge(lo).all() && c.cmple(hi).all() {
                self.levels[0][idx(self.dims, c)] = m;
            }
        }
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
                            let v = fine[idx(fine_dims, p)] as u32;
                            // Level 0 holds material ids: any of them counts as fully solid.
                            sum += if l == 1 { (v != 0) as u32 * 255 } else { v };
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

/// Marks the cells under each solid voxel of a body (cells may be bigger than voxels). A
/// tilted voxel marks the cells around its centre within a third of a voxel, so no gaps
/// open between neighbouring voxels. Unrotated bodies only visit the voxels under `clip`.
#[allow(clippy::too_many_arguments)]
fn splat(grid: &mut [u8], dims: UVec3, origin: Vec3, cell: f32, volume: &Volume, pos: Vec3, rot: Quat, body_voxel: f32, clip: CellBox) {
    let (lo, hi) = clip;
    let aligned = rot.angle_between(Quat::IDENTITY) < 1e-4;
    let k = body_voxel / cell;
    let base = (pos - origin) / cell;
    let (dx, dy, dz) = (rot * Vec3::X * k, rot * Vec3::Y * k, rot * Vec3::Z * k);
    let size = volume.size().as_ivec3();
    let data = volume.data();
    // Voxels that can land in `clip` (exact for unrotated bodies, all of them otherwise).
    let (vlo, vhi) = if aligned {
        let a = ((lo.as_vec3() - base) / k).floor().as_ivec3() - 1;
        let b = (((hi + 1).as_vec3() - base) / k).ceil().as_ivec3() + 1;
        (a.max(IVec3::ZERO), b.min(size - 1))
    } else {
        (IVec3::ZERO, size - 1)
    };
    if vlo.cmpgt(vhi).any() {
        return;
    }
    let r = 0.35 * k;
    let mut mark = |c: IVec3, m: u8| {
        if c.cmpge(lo).all() && c.cmple(hi).all() {
            grid[idx(dims, c)] = m;
        }
    };
    for z in vlo.z..=vhi.z {
        for y in vlo.y..=vhi.y {
            let row = base + dy * (y as f32 + 0.5) + dz * (z as f32 + 0.5);
            let i0 = (size.x * (y + size.y * z)) as usize;
            for x in vlo.x..=vhi.x {
                let m = data[i0 + x as usize];
                if m == 0 {
                    continue;
                }
                let c = row + dx * (x as f32 + 0.5);
                if aligned {
                    mark(c.floor().as_ivec3(), m);
                } else {
                    let (a, b) = ((c - r).floor().as_ivec3(), (c + r).floor().as_ivec3());
                    for n in 0..8 {
                        mark(IVec3::new(if n & 1 == 0 { a.x } else { b.x }, if n & 2 == 0 { a.y } else { b.y }, if n & 4 == 0 { a.z } else { b.z }), m);
                    }
                }
            }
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
                let m = volume.get(p);
                if m != 0 {
                    grid[i + (x - lo.x) as usize] = m;
                }
            }
        }
    }
}
