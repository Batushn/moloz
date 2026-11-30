//! Tools for building worlds in code: repeatable noise, a seeded random generator, voxel
//! shapes (tapered capsules for trunks and branches, noisy blobs for foliage and rocks),
//! and `World::add_chunked`, which turns one huge static volume into many chunk bodies.
//!
//! Everything is deterministic: the same seed builds the same world.
//!
//! ```ignore
//! use moloz::procgen::*;
//! let h = |x: f32, z: f32| 4.0 + fbm2(x * 0.02, z * 0.02, 5, 7) * 10.0;   // metres
//! world.add_chunked("terrain", origin, UVec3::new(512, 128, 512), 64, |p| { ... });
//! capsule(&mut vol, a, b, 6.0, 3.0, |_| bark);
//! ```

use crate::volume::Volume;
use crate::world::{BodyId, World};
use glam::{IVec3, Quat, UVec3, Vec3};

/// Random value in 0..1 for an integer position and a seed.
pub fn hash3(p: IVec3, seed: u32) -> f32 {
    let mut h = (p.x as u32).wrapping_mul(0x8da6_b343) ^ (p.y as u32).wrapping_mul(0xd816_3841) ^ (p.z as u32).wrapping_mul(0xcb1a_b31f) ^ seed.wrapping_mul(0x2545_f491);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    (h & 0xffffff) as f32 / 0x1000000 as f32
}

pub fn hash2(x: i32, z: i32, seed: u32) -> f32 {
    hash3(IVec3::new(x, 0, z), seed)
}

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// Smooth value noise in 0..1. One unit of input is one noise cell.
pub fn noise2(x: f32, z: f32, seed: u32) -> f32 {
    let (ix, iz) = (x.floor() as i32, z.floor() as i32);
    let (fx, fz) = (smooth(x - ix as f32), smooth(z - iz as f32));
    let a = hash2(ix, iz, seed);
    let b = hash2(ix + 1, iz, seed);
    let c = hash2(ix, iz + 1, seed);
    let d = hash2(ix + 1, iz + 1, seed);
    let top = a + (b - a) * fx;
    let bottom = c + (d - c) * fx;
    top + (bottom - top) * fz
}

/// Several octaves of `noise2`, each twice as fine and half as strong. Result in 0..1.
pub fn fbm2(x: f32, z: f32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm, mut f) = (0.0, 0.5, 0.0, 1.0);
    for i in 0..octaves {
        // Rotate each octave a little so the grid does not line up.
        let (rx, rz) = (x * 0.8 - z * 0.6, x * 0.6 + z * 0.8);
        sum += noise2(rx * f + i as f32 * 17.3, rz * f - i as f32 * 9.1, seed.wrapping_add(i)) * amp;
        norm += amp;
        amp *= 0.5;
        f *= 2.03;
    }
    sum / norm
}

/// Ridged noise in 0..1: sharp crests, good for mountain ranges.
pub fn ridge2(x: f32, z: f32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm, mut f) = (0.0, 0.5, 0.0, 1.0);
    for i in 0..octaves {
        let n = 1.0 - (noise2(x * f + i as f32 * 31.7, z * f, seed.wrapping_add(i * 7)) * 2.0 - 1.0).abs();
        sum += n * n * amp;
        norm += amp;
        amp *= 0.5;
        f *= 2.1;
    }
    sum / norm
}

/// Smooth 3D value noise in 0..1.
pub fn noise3(p: Vec3, seed: u32) -> f32 {
    let i = p.floor().as_ivec3();
    let f = p - p.floor();
    let (u, v, w) = (smooth(f.x), smooth(f.y), smooth(f.z));
    let h = |dx: i32, dy: i32, dz: i32| hash3(i + IVec3::new(dx, dy, dz), seed);
    let x00 = h(0, 0, 0) + (h(1, 0, 0) - h(0, 0, 0)) * u;
    let x10 = h(0, 1, 0) + (h(1, 1, 0) - h(0, 1, 0)) * u;
    let x01 = h(0, 0, 1) + (h(1, 0, 1) - h(0, 0, 1)) * u;
    let x11 = h(0, 1, 1) + (h(1, 1, 1) - h(0, 1, 1)) * u;
    let y0 = x00 + (x10 - x00) * v;
    let y1 = x01 + (x11 - x01) * v;
    y0 + (y1 - y0) * w
}

/// `x` mapped from `a..b` to `0..1` with a smooth curve (clamped).
pub fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    smooth(((x - a) / (b - a)).clamp(0.0, 1.0))
}

/// Small, fast, seeded random generator.
#[derive(Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// 0.0 ..< 1.0
    pub fn f(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f()
    }

    /// lo ..= hi
    pub fn int(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next_u64() % (hi - lo + 1).max(1) as u64) as i32
    }

    pub fn chance(&mut self, p: f32) -> bool {
        self.f() < p
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[(self.next_u64() % items.len() as u64) as usize]
    }

    /// Random unit vector.
    pub fn dir(&mut self) -> Vec3 {
        let z = self.range(-1.0, 1.0);
        let a = self.range(0.0, std::f32::consts::TAU);
        let r = (1.0 - z * z).sqrt();
        Vec3::new(r * a.cos(), z, r * a.sin())
    }
}

/// Fills a capsule from `a` to `b` (voxel units) whose radius goes from `r0` to `r1`.
/// Good for trunks, branches and roots.
pub fn capsule(vol: &mut Volume, a: Vec3, b: Vec3, r0: f32, r1: f32, mut mat: impl FnMut(IVec3) -> u8) {
    let r = r0.max(r1);
    let lo = (a.min(b) - r - 1.0).floor().as_ivec3();
    let hi = (a.max(b) + r + 1.0).ceil().as_ivec3();
    let ab = b - a;
    let len2 = ab.length_squared().max(1e-6);
    let size = vol.size().as_ivec3();
    let (lo, hi) = (lo.max(IVec3::ZERO), hi.min(size - 1));
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let p = IVec3::new(x, y, z);
                let q = p.as_vec3() + 0.5;
                let t = ((q - a).dot(ab) / len2).clamp(0.0, 1.0);
                let rad = r0 + (r1 - r0) * t;
                if q.distance_squared(a + ab * t) <= rad * rad {
                    let m = mat(p);
                    if m != 0 {
                        vol.set(p, m);
                    }
                }
            }
        }
    }
}

/// Fills an ellipsoid with ragged edges (foliage, bushes, boulders). `radius` per axis in
/// voxels; `fill` 0..1 is how solid the inside is (1 = solid, 0.5 = airy foliage).
/// Only empty voxels are filled, so a blob never overwrites a trunk.
pub fn blob(vol: &mut Volume, c: Vec3, radius: Vec3, fill: f32, seed: u32, mut mat: impl FnMut(IVec3) -> u8) {
    let lo = (c - radius - 1.0).floor().as_ivec3().max(IVec3::ZERO);
    let hi = (c + radius + 1.0).ceil().as_ivec3().min(vol.size().as_ivec3() - 1);
    let scale = 2.5 / radius.max_element().max(1.0);
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let p = IVec3::new(x, y, z);
                let d = ((p.as_vec3() + 0.5 - c) / radius).length();
                let wobble = noise3(p.as_vec3() * scale, seed) * 0.45;
                if d + wobble - 0.2 < 1.0 && vol.get(p) == 0 {
                    // Denser in the core, airy at the rim.
                    let keep = fill + (1.0 - d) * 0.5;
                    if hash3(p, seed ^ 0x5bd1) < keep {
                        vol.set(p, mat(p));
                    }
                }
            }
        }
    }
}

/// Upright cylinder centred on (cx, cz) in voxel units, filling layers `y0..=y1`.
pub fn cylinder(vol: &mut Volume, cx: f32, cz: f32, r: f32, y0: i32, y1: i32, mut mat: impl FnMut(IVec3) -> u8) {
    let lo = IVec3::new((cx - r).floor() as i32, y0, (cz - r).floor() as i32);
    let hi = IVec3::new((cx + r).ceil() as i32, y1, (cz + r).ceil() as i32);
    let size = vol.size().as_ivec3();
    let (lo, hi) = (lo.max(IVec3::ZERO), hi.min(size - 1));
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let (dx, dz) = (x as f32 + 0.5 - cx, z as f32 + 0.5 - cz);
                if dx * dx + dz * dz <= r * r {
                    vol.set(IVec3::new(x, y, z), mat(IVec3::new(x, y, z)));
                }
            }
        }
    }
}

impl World {
    /// Builds one huge static volume as square chunk bodies (`chunk` voxels wide, full
    /// height), generated in parallel. `f(p)` returns the material at voxel `p` of the
    /// whole volume (0 = empty). Each chunk is cropped to the layers that hold voxels, so
    /// fill terrain from some depth below the surface up, not from the world floor: the
    /// lowest solid layer of each chunk anchors it (see `Volume::loose_pieces`).
    /// `origin` is the world position (metres) of voxel (0, 0, 0). Returns the new bodies,
    /// which are marked as foundations for structural mode.
    pub fn add_chunked(&mut self, name: &str, origin: Vec3, size: UVec3, chunk: u32, f: impl Fn(IVec3) -> u8 + Sync) -> Vec<BodyId> {
        let (nx, nz) = (size.x.div_ceil(chunk), size.z.div_ceil(chunk));
        let jobs: Vec<(u32, u32)> = (0..nz).flat_map(|z| (0..nx).map(move |x| (x, z))).collect();
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(jobs.len().max(1));
        let f = &f;
        let built: Vec<(IVec3, Volume)> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    let jobs = &jobs;
                    s.spawn(move || {
                        let mut out = Vec::new();
                        for &(cx, cz) in jobs.iter().skip(t).step_by(threads) {
                            let base = IVec3::new((cx * chunk) as i32, 0, (cz * chunk) as i32);
                            let w = (size.x - cx * chunk).min(chunk);
                            let d = (size.z - cz * chunk).min(chunk);
                            let mut vol = Volume::new(UVec3::new(w, size.y, d));
                            let (mut ymin, mut ymax) = (i32::MAX, i32::MIN);
                            vol.fill_with(IVec3::ZERO, IVec3::new(w as i32 - 1, size.y as i32 - 1, d as i32 - 1), |p| {
                                let m = f(base + p);
                                if m != 0 {
                                    ymin = ymin.min(p.y);
                                    ymax = ymax.max(p.y);
                                }
                                m
                            });
                            if ymin > ymax {
                                continue;
                            }
                            let mut cropped = Volume::new(UVec3::new(w, (ymax - ymin + 1) as u32, d));
                            cropped.fill_with(IVec3::ZERO, cropped.size().as_ivec3() - 1, |p| vol.get(p + IVec3::new(0, ymin, 0)));
                            out.push((base + IVec3::new(0, ymin, 0), cropped));
                        }
                        out
                    })
                })
                .collect();
            handles.into_iter().flat_map(|h| h.join().expect("chunk thread panicked")).collect()
        });
        let vs = self.voxel_size();
        let mut ids = Vec::new();
        for (at, vol) in built {
            if let Some(id) = self.add_body(name, vol, origin + at.as_vec3() * vs, Quat::IDENTITY, false) {
                // Terrain is only a shell over nothing: it must hold itself up.
                self.set_foundation(id, true);
                ids.push(id);
            }
        }
        ids
    }
}
