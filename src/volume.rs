//! `Volume`: a dense 3D grid of material ids. 0 = empty, 1..=255 = index into the `Palette`.
//!
//! This is the only voxel storage in the engine. Every `Body` owns exactly one `Volume`.
//! Coordinates are voxel indices; voxel (x,y,z) fills the cube [x,x+1]×[y,y+1]×[z,z+1].

use glam::{IVec3, UVec3, Vec3};

#[derive(Clone)]
pub struct Volume {
    size: UVec3,
    data: Vec<u8>,
}

/// A piece found by [`Volume::loose_pieces`].
pub struct Piece {
    pub min: IVec3,
    pub max: IVec3,
    pub voxels: Vec<IVec3>,
}

/// One connected piece of a volume, as found by [`Volume::components`].
#[derive(Clone, Copy, Debug)]
pub struct Component {
    /// Inclusive bounds of the piece, in the parent volume's voxel coordinates.
    pub min: IVec3,
    pub max: IVec3,
    pub count: usize,
    /// True if any voxel of the piece lies on the parent's bottom layer (y == 0).
    pub touches_bottom: bool,
    /// Label of this piece inside the `labels` grid returned next to it.
    pub label: u32,
}

impl Volume {
    pub const MAX_DIM: u32 = 512;

    pub fn new(size: UVec3) -> Self {
        assert!(size.min_element() > 0 && size.max_element() <= Self::MAX_DIM, "bad volume size {size}");
        Self { size, data: vec![0; (size.x * size.y * size.z) as usize] }
    }

    pub fn size(&self) -> UVec3 {
        self.size
    }

    /// Raw voxels, x-fastest then y then z. Same layout the GPU 3D texture uses.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    #[inline]
    pub fn in_bounds(&self, p: IVec3) -> bool {
        p.cmpge(IVec3::ZERO).all() && p.cmplt(self.size.as_ivec3()).all()
    }

    #[inline]
    fn index(&self, p: IVec3) -> usize {
        (p.x as u32 + self.size.x * (p.y as u32 + self.size.y * p.z as u32)) as usize
    }

    /// Material at `p`; 0 when empty or out of bounds.
    #[inline]
    pub fn get(&self, p: IVec3) -> u8 {
        if self.in_bounds(p) {
            self.data[self.index(p)]
        } else {
            0
        }
    }

    /// Writes a voxel. Out-of-bounds writes are ignored.
    #[inline]
    pub fn set(&mut self, p: IVec3, material: u8) {
        if self.in_bounds(p) {
            let i = self.index(p);
            self.data[i] = material;
        }
    }

    pub fn count(&self) -> usize {
        self.data.iter().filter(|&&v| v != 0).count()
    }

    pub fn is_empty(&self) -> bool {
        self.data.iter().all(|&v| v == 0)
    }

    /// Calls `f(position, material)` for every solid voxel.
    pub fn for_each_solid(&self, mut f: impl FnMut(IVec3, u8)) {
        let s = self.size.as_ivec3();
        let mut i = 0;
        for z in 0..s.z {
            for y in 0..s.y {
                for x in 0..s.x {
                    let v = self.data[i];
                    if v != 0 {
                        f(IVec3::new(x, y, z), v);
                    }
                    i += 1;
                }
            }
        }
    }

    /// Sets every voxel in the inclusive box `min..=max` using `f(position) -> material`.
    pub fn fill_with(&mut self, min: IVec3, max: IVec3, mut f: impl FnMut(IVec3) -> u8) {
        let min = min.max(IVec3::ZERO);
        let max = max.min(self.size.as_ivec3() - 1);
        for z in min.z..=max.z {
            for y in min.y..=max.y {
                for x in min.x..=max.x {
                    let p = IVec3::new(x, y, z);
                    let i = self.index(p);
                    self.data[i] = f(p);
                }
            }
        }
    }

    /// Fills the inclusive box `min..=max` with one material (0 carves it out).
    pub fn fill_box(&mut self, min: IVec3, max: IVec3, material: u8) {
        self.fill_with(min, max, |_| material);
    }

    /// Fills a sphere. `center` and `radius` are in voxel units.
    pub fn fill_sphere(&mut self, center: Vec3, radius: f32, material: u8) {
        let lo = (center - radius).floor().as_ivec3();
        let hi = (center + radius).ceil().as_ivec3();
        let (min, max) = (lo.max(IVec3::ZERO), hi.min(self.size.as_ivec3() - 1));
        for z in min.z..=max.z {
            for y in min.y..=max.y {
                for x in min.x..=max.x {
                    let p = IVec3::new(x, y, z);
                    if (p.as_vec3() + 0.5).distance_squared(center) <= radius * radius {
                        let i = self.index(p);
                        self.data[i] = material;
                    }
                }
            }
        }
    }

    /// Removes solid voxels inside a sphere when `can_break(material)` allows it.
    /// Returns the voxels that were removed.
    pub fn carve_sphere(&mut self, center: Vec3, radius: f32, mut can_break: impl FnMut(u8) -> bool) -> Vec<IVec3> {
        let lo = (center - radius).floor().as_ivec3().max(IVec3::ZERO);
        let hi = (center + radius).ceil().as_ivec3().min(self.size.as_ivec3() - 1);
        let mut removed = Vec::new();
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let p = IVec3::new(x, y, z);
                    let i = self.index(p);
                    let v = self.data[i];
                    if v != 0 && (p.as_vec3() + 0.5).distance_squared(center) <= radius * radius && can_break(v) {
                        self.data[i] = 0;
                        removed.push(p);
                    }
                }
            }
        }
        removed
    }

    /// Finds the 6-connected solid pieces. Returns the pieces plus a label grid
    /// (same layout as `data`, 0 = empty, otherwise `Component::label`).
    pub fn components(&self) -> (Vec<Component>, Vec<u32>) {
        let s = self.size.as_ivec3();
        let mut labels = vec![0u32; self.data.len()];
        let mut out = Vec::new();
        let mut stack: Vec<IVec3> = Vec::new();
        const NEIGHBORS: [IVec3; 6] = [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z];
        for z in 0..s.z {
            for y in 0..s.y {
                for x in 0..s.x {
                    let start = IVec3::new(x, y, z);
                    let si = self.index(start);
                    if self.data[si] == 0 || labels[si] != 0 {
                        continue;
                    }
                    let label = out.len() as u32 + 1;
                    let mut c = Component { min: start, max: start, count: 0, touches_bottom: false, label };
                    labels[si] = label;
                    stack.push(start);
                    while let Some(p) = stack.pop() {
                        c.count += 1;
                        c.min = c.min.min(p);
                        c.max = c.max.max(p);
                        c.touches_bottom |= p.y == 0;
                        for n in NEIGHBORS {
                            let q = p + n;
                            if !self.in_bounds(q) {
                                continue;
                            }
                            let qi = self.index(q);
                            if self.data[qi] != 0 && labels[qi] == 0 {
                                labels[qi] = label;
                                stack.push(q);
                            }
                        }
                    }
                    out.push(c);
                }
            }
        }
        (out, labels)
    }

    /// A copy with `lo` empty layers added before and `hi` after, along each axis.
    pub fn padded(&self, lo: IVec3, hi: IVec3) -> Volume {
        let size = (self.size.as_ivec3() + lo + hi).as_uvec3();
        let mut out = Volume::new(size);
        self.for_each_solid(|p, m| out.set(p + lo, m));
        out
    }

    /// The smallest volume holding every solid voxel, and where its corner sat in this one.
    /// `None` when there are no solid voxels.
    pub fn cropped(&self) -> Option<(Volume, IVec3)> {
        let (mut lo, mut hi) = (IVec3::MAX, IVec3::MIN);
        self.for_each_solid(|p, _| {
            lo = lo.min(p);
            hi = hi.max(p);
        });
        if lo.cmpgt(hi).any() {
            return None;
        }
        let mut out = Volume::new((hi - lo + 1).as_uvec3());
        out.fill_with(IVec3::ZERO, hi - lo, |p| self.get(p + lo));
        Some((out, lo))
    }

    /// After voxels were removed at `removed`, finds the pieces that no longer connect to
    /// the bottom layer (y == 0). Only searches around the change, heading downwards first,
    /// so it stays cheap on huge bodies. A search that grows past `limit` voxels is assumed
    /// to be anchored (a rare false "still attached" is better than a frame-long freeze).
    pub fn loose_pieces(&self, removed: &[IVec3], limit: usize) -> Vec<Piece> {
        self.loose_pieces_with(removed, limit, |p| p.y == 0, |_| false)
    }

    /// `loose_pieces` with your own rules: `anchor(p)` says whether voxel `p` is held by
    /// something (the ground, another body…), and voxels for which `ignore(p)` is true are
    /// treated as already gone (to ask "what would fall if these broke too?").
    pub fn loose_pieces_with(&self, removed: &[IVec3], limit: usize, anchor: impl Fn(IVec3) -> bool, ignore: impl Fn(IVec3) -> bool) -> Vec<Piece> {
        use std::cmp::Reverse;
        use std::collections::{BinaryHeap, HashSet};
        const NEIGHBORS: [IVec3; 6] = [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z];
        let open = |p: IVec3| self.get(p) != 0 && !ignore(p);
        let mut anchored: HashSet<IVec3> = HashSet::new();
        let mut loose: HashSet<IVec3> = HashSet::new();
        let mut pieces = Vec::new();
        for &r in removed {
            for n in NEIGHBORS {
                let seed = r + n;
                if !open(seed) || anchored.contains(&seed) || loose.contains(&seed) {
                    continue;
                }
                let mut seen: HashSet<IVec3> = HashSet::from([seed]);
                let mut heap = BinaryHeap::from([Reverse((seed.y, seed.x, seed.z))]);
                let mut is_anchored = false;
                while let Some(Reverse((y, x, z))) = heap.pop() {
                    let p = IVec3::new(x, y, z);
                    if seen.len() > limit || anchored.contains(&p) || anchor(p) {
                        is_anchored = true;
                        break;
                    }
                    for n in NEIGHBORS {
                        let q = p + n;
                        if open(q) && seen.insert(q) {
                            heap.push(Reverse((q.y, q.x, q.z)));
                        }
                    }
                }
                if is_anchored {
                    anchored.extend(seen);
                } else {
                    let (mut min, mut max) = (IVec3::MAX, IVec3::MIN);
                    for &p in &seen {
                        min = min.min(p);
                        max = max.max(p);
                    }
                    let voxels: Vec<IVec3> = seen.iter().copied().collect();
                    loose.extend(seen);
                    pieces.push(Piece { min, max, voxels });
                }
            }
        }
        pieces
    }

    /// Moves the voxels carrying `label` out of this volume into a new, tightly cropped one.
    pub fn extract(&mut self, c: &Component, labels: &[u32]) -> Volume {
        let mut out = Volume::new((c.max - c.min + 1).as_uvec3());
        for z in c.min.z..=c.max.z {
            for y in c.min.y..=c.max.y {
                for x in c.min.x..=c.max.x {
                    let p = IVec3::new(x, y, z);
                    let i = self.index(p);
                    if labels[i] == c.label {
                        out.set(p - c.min, self.data[i]);
                        self.data[i] = 0;
                    }
                }
            }
        }
        out
    }

    /// Walks a ray through the grid (both in voxel units) and returns the first solid voxel:
    /// `(voxel, distance along dir, face normal)`.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max_t: f32) -> Option<(IVec3, f32, IVec3)> {
        let size = self.size.as_vec3();
        let inv = dir.recip();
        // Slabs. An axis the ray does not move along: inside it or a miss. (Computing it
        // as 0 × ∞ gave NaN, which min/max skip, so a ray lying exactly in a face plane of
        // the box, e.g. z = 0 for a body starting at the walking line, hit it from anywhere.)
        let mut tmin = Vec3::splat(f32::NEG_INFINITY);
        let mut tmax = Vec3::splat(f32::INFINITY);
        for a in 0..3 {
            if dir[a] == 0.0 {
                if origin[a] < 0.0 || origin[a] >= size[a] {
                    return None;
                }
            } else {
                let (t1, t2) = ((0.0 - origin[a]) * inv[a], (size[a] - origin[a]) * inv[a]);
                tmin[a] = t1.min(t2);
                tmax[a] = t1.max(t2);
            }
        }
        let t_near = tmin.max_element();
        let t_far = tmax.min_element().min(max_t);
        let t0 = t_near.max(0.0);
        if t0 > t_far || t_far.is_nan() || t0.is_nan() {
            return None;
        }
        let step = IVec3::new(sign(dir.x), sign(dir.y), sign(dir.z));
        let delta = inv.abs();
        let p = origin + dir * (t0 + 1e-4);
        let mut cell = p.floor().as_ivec3().clamp(IVec3::ZERO, self.size.as_ivec3() - 1);
        let mut side = (step.as_vec3() * (cell.as_vec3() - p) + step.as_vec3() * 0.5 + 0.5) * delta;
        // Entry face normal of the bounding box, used when the very first cell is solid.
        let mut normal = IVec3::ZERO;
        if t_near > 0.0 {
            let axis = if tmin.x >= tmin.y && tmin.x >= tmin.z { 0 } else if tmin.y >= tmin.z { 1 } else { 2 };
            normal[axis] = -step[axis];
        }
        let mut t = t0;
        loop {
            if self.get(cell) != 0 {
                return Some((cell, t, normal));
            }
            let axis = if side.x <= side.y && side.x <= side.z { 0 } else if side.y <= side.z { 1 } else { 2 };
            t = t0 + side[axis];
            side[axis] += delta[axis];
            cell[axis] += step[axis];
            normal = IVec3::ZERO;
            normal[axis] = -step[axis];
            if t > t_far || !self.in_bounds(cell) {
                return None;
            }
        }
    }
}

fn sign(v: f32) -> i32 {
    if v > 0.0 {
        1
    } else if v < 0.0 {
        -1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_in_a_face_plane_misses_from_outside() {
        let mut v = Volume::new(UVec3::new(4, 4, 1));
        v.fill_box(IVec3::ZERO, IVec3::new(3, 3, 0), 1);
        // Moving along x at z = 0 (the box's face), far above it: no hit.
        assert!(v.raycast(Vec3::new(-2.0, 10.0, 0.0), Vec3::X, 20.0).is_none());
        // Through it at the same z: a hit on the near face.
        let (c, t, n) = v.raycast(Vec3::new(-2.0, 1.5, 0.0), Vec3::X, 20.0).expect("hit");
        assert_eq!((c, n), (IVec3::new(0, 1, 0), IVec3::new(-1, 0, 0)));
        assert!((t - 2.0).abs() < 1e-3);
    }

    #[test]
    fn components_split_and_extract() {
        let mut v = Volume::new(UVec3::new(8, 4, 4));
        v.fill_box(IVec3::ZERO, IVec3::new(7, 3, 3), 1);
        v.fill_box(IVec3::new(3, 0, 0), IVec3::new(4, 3, 3), 0);
        let (comps, labels) = v.components();
        assert_eq!(comps.len(), 2);
        assert_eq!(comps[0].count, 3 * 4 * 4);
        let piece = v.extract(&comps[1], &labels);
        assert_eq!(piece.size(), UVec3::new(3, 4, 4));
        assert_eq!(v.count(), 3 * 4 * 4);
    }

    #[test]
    fn loose_pieces_finds_only_unsupported_parts() {
        // A column on a floor, with an arm sticking out near the top.
        let mut v = Volume::new(UVec3::new(10, 12, 10));
        v.fill_box(IVec3::ZERO, IVec3::new(9, 0, 9), 1);
        v.fill_box(IVec3::new(4, 1, 4), IVec3::new(5, 11, 5), 1);
        v.fill_box(IVec3::new(6, 9, 4), IVec3::new(9, 9, 5), 1);
        // Cutting through the column frees everything above the cut, arm included.
        let cut = v.carve_sphere(Vec3::new(5.0, 5.5, 5.0), 1.6, |_| true);
        let pieces = v.loose_pieces(&cut, 10_000);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].min.y, 7);
        assert!(pieces[0].voxels.contains(&IVec3::new(9, 9, 5)));
        // A dent in the floor frees nothing.
        let dent = v.carve_sphere(Vec3::new(1.0, 0.5, 1.0), 1.0, |_| true);
        assert!(v.loose_pieces(&dent, 10_000).is_empty());
    }

    #[test]
    fn raycast_hits_face() {
        let mut v = Volume::new(UVec3::splat(8));
        v.fill_box(IVec3::new(4, 0, 0), IVec3::new(7, 7, 7), 2);
        let (cell, t, n) = v.raycast(Vec3::new(-2.0, 3.5, 3.5), Vec3::X, 100.0).unwrap();
        assert_eq!(cell, IVec3::new(4, 3, 3));
        assert!((t - 6.0).abs() < 1e-3);
        assert_eq!(n, IVec3::NEG_X);
    }
}
