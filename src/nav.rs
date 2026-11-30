//! Path finding for characters and flying things, on the world's occupancy grid (so it
//! follows destruction: a blown-out wall opens a new route at once).
//!
//! ```ignore
//! let path = world.find_path(npc_feet, target, &PathOptions::walker());
//! if path.reached { /* walk along path.points */ }
//! ```
//!
//! Only the area covered by the occupancy grid (the scene `bounds`) is searched. The
//! renderer refreshes the grid every frame; headless code calls `refresh_occupancy` first.

use crate::world::World;
use glam::{IVec3, Vec3};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

#[derive(Clone, Copy, Debug)]
pub struct PathOptions {
    /// Grid spacing in metres. Smaller finds narrower gaps and costs more.
    pub cell: f32,
    /// Free space needed above the feet (walkers) or around the centre (fliers, radius).
    pub height: f32,
    pub radius: f32,
    /// Highest ledge a walker steps up, and deepest drop it walks down.
    pub step: f32,
    pub drop: f32,
    /// Fliers move in 3D and need no ground.
    pub flying: bool,
    /// Walkers avoid wading through water.
    pub avoid_water: bool,
    /// Give up after visiting this many cells.
    pub max_nodes: usize,
    /// Arriving this close (metres) to the target counts.
    pub target_radius: f32,
}

impl PathOptions {
    /// A person: 1.7 m tall, steps 0.45 m, drops 2 m.
    pub fn walker() -> Self {
        Self { cell: 0.3, height: 1.7, radius: 0.3, step: 0.45, drop: 2.0, flying: false, avoid_water: true, max_nodes: 30_000, target_radius: 0.6 }
    }

    /// Something small that flies (a drone, a bird), 0.4 m across.
    pub fn flier() -> Self {
        Self { cell: 0.4, height: 0.4, radius: 0.2, step: 0.0, drop: 0.0, flying: true, avoid_water: false, max_nodes: 40_000, target_radius: 0.6 }
    }
}

/// A found path. `points` start at the start and are walking (or flying) positions: feet
/// for walkers, centres for fliers.
#[derive(Clone, Debug, Default)]
pub struct Path {
    pub points: Vec<Vec3>,
    /// False when the target could not be reached: `points` then lead as close as possible.
    pub reached: bool,
    pub length: f32,
}

impl Path {
    /// The point `distance` metres along the path.
    pub fn point_at(&self, distance: f32) -> Option<Vec3> {
        let mut left = distance.max(0.0);
        for w in self.points.windows(2) {
            let seg = w[0].distance(w[1]);
            if left <= seg {
                return Some(w[0].lerp(w[1], left / seg.max(1e-6)));
            }
            left -= seg;
        }
        self.points.last().copied()
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Open {
    f: f32,
    key: (i32, i32, i32),
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        other.f.total_cmp(&self.f)
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl World {
    /// Finds a route from `from` to `to` (feet positions for walkers). Returns `None` only
    /// when the start itself is not a place one can be.
    pub fn find_path(&self, from: Vec3, to: Vec3, opts: &PathOptions) -> Option<Path> {
        let cell = opts.cell.max(self.voxel_size());
        let origin = from;
        let pos_of = |k: (i32, i32, i32), y: f32| Vec3::new(origin.x + k.0 as f32 * cell, y, origin.z + k.2 as f32 * cell);
        let fly_pos = |k: (i32, i32, i32)| origin + Vec3::new(k.0 as f32, k.1 as f32, k.2 as f32) * cell;

        // Where each visited cell actually stands (walkers: ground height).
        let mut at: HashMap<(i32, i32, i32), Vec3> = HashMap::new();
        let start_pos = if opts.flying { self.free_sphere(from, opts.radius).then_some(from)? } else { self.stand(from, opts)? };
        let start = (0, 0, 0);
        at.insert(start, start_pos);
        let mut g: HashMap<(i32, i32, i32), f32> = HashMap::from([(start, 0.0)]);
        let mut came: HashMap<(i32, i32, i32), (i32, i32, i32)> = HashMap::new();
        let mut open = BinaryHeap::from([Open { f: start_pos.distance(to), key: start }]);
        let mut best = (start_pos.distance(to), start);
        let mut visited = 0;
        while let Some(Open { key, .. }) = open.pop() {
            let here = at[&key];
            let d = if opts.flying { here.distance(to) } else { Vec3::new(here.x - to.x, (here.y - to.y) * 0.5, here.z - to.z).length() };
            if d < best.0 {
                best = (d, key);
            }
            if d <= opts.target_radius.max(cell * 0.75) {
                break;
            }
            visited += 1;
            if visited > opts.max_nodes {
                break;
            }
            let gk = g[&key];
            let dirs: Vec<(i32, i32, i32)> = if opts.flying {
                let mut v = Vec::with_capacity(26);
                for x in -1..=1 {
                    for y in -1..=1 {
                        for z in -1..=1 {
                            if (x, y, z) != (0, 0, 0) {
                                v.push((x, y, z));
                            }
                        }
                    }
                }
                v
            } else {
                vec![(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (1, 0, 1), (1, 0, -1), (-1, 0, 1), (-1, 0, -1)]
            };
            for (dx, dy, dz) in dirs {
                let nk = (key.0 + dx, if opts.flying { key.1 + dy } else { 0 }, key.2 + dz);
                let next = if opts.flying {
                    let p = fly_pos(nk);
                    if !self.free_sphere(p, opts.radius) {
                        continue;
                    }
                    p
                } else {
                    // No cutting corners past walls.
                    if dx != 0 && dz != 0 && (!self.walkable_link(here, pos_of((key.0 + dx, 0, key.2), here.y), opts) || !self.walkable_link(here, pos_of((key.0, 0, key.2 + dz), here.y), opts)) {
                        continue;
                    }
                    let Some(p) = self.stand(pos_of(nk, here.y), opts) else { continue };
                    if (p.y - here.y) > opts.step + 1e-3 || (here.y - p.y) > opts.drop {
                        continue;
                    }
                    // Head room over the step between the two.
                    if !self.clear_above(Vec3::new((p.x + here.x) * 0.5, p.y.max(here.y), (p.z + here.z) * 0.5), opts) {
                        continue;
                    }
                    p
                };
                // Walkers keep a separate node per floor level at the same x, z.
                let nk = if opts.flying { nk } else { (nk.0, (next.y / opts.step.max(0.2)).round() as i32, nk.2) };
                let climb = if opts.flying { 0.0 } else { (next.y - here.y).max(0.0) * 1.5 };
                let cost = gk + here.distance(next) + climb;
                if g.get(&nk).is_none_or(|&old| cost < old) {
                    g.insert(nk, cost);
                    came.insert(nk, key);
                    at.insert(nk, next);
                    open.push(Open { f: cost + next.distance(to), key: nk });
                }
            }
        }
        // Walk back from the closest cell reached.
        let reached = best.0 <= opts.target_radius.max(cell * 0.75);
        let mut keys = vec![best.1];
        while let Some(&prev) = came.get(keys.last().expect("not empty")) {
            keys.push(prev);
        }
        keys.reverse();
        let mut points: Vec<Vec3> = keys.iter().map(|k| at[k]).collect();
        simplify(&mut points);
        let length = points.windows(2).map(|w| w[0].distance(w[1])).sum();
        Some(Path { points, reached, length })
    }

    /// Feet position near `p` where a walker can stand: ground below, room above, not in
    /// water if it should avoid it.
    fn stand(&self, p: Vec3, opts: &PathOptions) -> Option<Vec3> {
        let vs = self.voxel_size();
        let top = p.y + opts.step + vs;
        let steps = ((opts.step + opts.drop + vs) / vs).ceil() as i32;
        for i in 0..=steps {
            let y = top - i as f32 * vs;
            let feet = Vec3::new(p.x, (y / vs).floor() * vs, p.z);
            if self.occupancy.solid_at(feet - Vec3::Y * vs * 0.5) && !self.occupancy.solid_at(feet + Vec3::Y * vs * 0.5) {
                if !self.clear_above(feet, opts) {
                    return None;
                }
                if opts.avoid_water && self.in_water(feet + Vec3::Y * 0.3) {
                    return None;
                }
                return Some(feet);
            }
        }
        None
    }

    fn clear_above(&self, feet: Vec3, opts: &PathOptions) -> bool {
        let n = ((opts.height - 0.15) / 0.3).ceil().max(1.0) as i32;
        let r = opts.radius * 0.7;
        (0..=n).all(|i| {
            let c = feet + Vec3::Y * (0.15 + i as f32 * (opts.height - 0.15) / n as f32);
            !self.occupancy.solid_at(c) && [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::NEG_Z].iter().all(|d| !self.occupancy.solid_at(c + *d * r))
        })
    }

    fn walkable_link(&self, from: Vec3, to: Vec3, opts: &PathOptions) -> bool {
        self.stand(to, opts).is_some_and(|p| (p.y - from.y).abs() <= opts.step.max(opts.drop))
    }

    fn free_sphere(&self, c: Vec3, r: f32) -> bool {
        let offs = [IVec3::ZERO, IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z];
        offs.iter().all(|o| !self.occupancy.solid_at(c + o.as_vec3() * r))
    }
}

/// Drops points that lie on a straight line between their neighbours.
fn simplify(points: &mut Vec<Vec3>) {
    if points.len() < 3 {
        return;
    }
    let mut out = vec![points[0]];
    for i in 1..points.len() - 1 {
        let a = *out.last().expect("not empty");
        let (b, c) = (points[i], points[i + 1]);
        let (d1, d2) = ((b - a).normalize_or_zero(), (c - b).normalize_or_zero());
        if d1.dot(d2) < 0.999 {
            out.push(b);
        }
    }
    out.push(*points.last().expect("not empty"));
    *points = out;
}
