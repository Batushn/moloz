//! Tree builders. Each returns a volume whose trunk base sits at the middle of its bottom
//! face, plus the voxel position of that base, so the caller can plant it on the ground.
//! All sizes are in voxels (0.2 m each in this game).

use crate::palette::Mats;
use moloz::procgen::{blob, capsule, hash3, noise3, Rng};
use moloz::prelude::*;

pub struct Tree {
    pub volume: Volume,
    /// Voxel inside `volume` that should sit on the ground surface.
    pub base: IVec3,
}

fn finish(vol: Volume, base: IVec3) -> Option<Tree> {
    let (vol, off) = vol.cropped()?;
    Some(Tree { volume: vol, base: base - off })
}

/// Random direction leaning away from `dir` by `spread` (0 = straight, 1 = very wide),
/// with a pull towards the sky of `up`.
fn bend(rng: &mut Rng, dir: Vec3, spread: f32, up: f32) -> Vec3 {
    (dir + rng.dir() * spread + Vec3::Y * up).normalize_or(Vec3::Y)
}

/// Bark material with patches of moss low on the trunk.
fn bark_at(m: &Mats, mossy: bool) -> impl Fn(IVec3) -> u8 + '_ {
    move |p: IVec3| {
        let n = noise3(p.as_vec3() * 0.3, 11);
        if mossy && p.y < 30 && n > 0.62 - p.y as f32 * 0.004 {
            m.moss
        } else if hash3(p, 3) < 0.3 {
            m.bark_dark
        } else {
            m.bark
        }
    }
}

/// A huge old broadleaf tree: root flares, a thick trunk, limbs that split three times,
/// clouds of leaves at the tips. `autumn` swaps the greens for orange and red.
pub fn giant_oak(m: &Mats, rng: &mut Rng, autumn: bool) -> Option<Tree> {
    let height = rng.range(80.0, 115.0);
    let r0 = rng.range(6.5, 9.0);
    let w = 170;
    let mut vol = Volume::new(UVec3::new(w, height as u32 + 50, w));
    let base = Vec3::new(w as f32 * 0.5, 6.0, w as f32 * 0.5);
    let bark = bark_at(m, true);
    let leaves: [u8; 3] = if autumn { [m.autumn_a, m.autumn_b, m.autumn_c] } else { [m.leaves_a, m.leaves_b, m.leaves_c] };
    let leaf = |p: IVec3| {
        let n = noise3(p.as_vec3() * 0.12, 5);
        leaves[if n < 0.4 { 0 } else if n < 0.62 { 1 } else { 2 }]
    };

    // Roots spreading out over the ground.
    let roots = rng.int(5, 7);
    for i in 0..roots {
        let a = i as f32 / roots as f32 * std::f32::consts::TAU + rng.range(-0.3, 0.3);
        let out = Vec3::new(a.cos(), 0.0, a.sin());
        let end = base + out * rng.range(r0 * 2.2, r0 * 3.2) - Vec3::Y * 5.0;
        capsule(&mut vol, base + Vec3::Y * r0 * 1.2, end, r0 * 0.6, 1.5, &bark);
    }
    // Trunk with a slight lean and a kink.
    let lean = Vec3::new(rng.range(-0.12, 0.12), 1.0, rng.range(-0.12, 0.12)).normalize();
    let mid = base + lean * height * 0.3 + Vec3::new(rng.range(-3.0, 3.0), 0.0, rng.range(-3.0, 3.0));
    let top = mid + bend(rng, lean, 0.15, 0.5) * height * 0.28;
    capsule(&mut vol, base - Vec3::Y * 4.0, mid, r0, r0 * 0.85, &bark);
    capsule(&mut vol, mid, top, r0 * 0.85, r0 * 0.65, &bark);

    // Limbs: split three times, leaves at the tips.
    let mut tips: Vec<(Vec3, f32)> = Vec::new();
    let mut stack: Vec<(Vec3, Vec3, f32, f32, u32)> = Vec::new();
    let limbs = rng.int(4, 6);
    for i in 0..limbs {
        let a = i as f32 / limbs as f32 * std::f32::consts::TAU + rng.range(-0.4, 0.4);
        let dir = Vec3::new(a.cos() * 0.85, rng.range(0.55, 0.9), a.sin() * 0.85).normalize();
        let from = mid.lerp(top, rng.range(0.35, 1.0));
        stack.push((from, dir, height * rng.range(0.26, 0.34), r0 * 0.55, 3));
    }
    stack.push((top, lean, height * 0.25, r0 * 0.5, 2));
    while let Some((from, dir, len, r, depth)) = stack.pop() {
        let to = from + dir * len;
        capsule(&mut vol, from, to, r, (r * 0.68).max(1.0), &bark);
        if depth == 0 || r < 1.4 {
            tips.push((to, len));
            continue;
        }
        let kids = rng.int(2, 3);
        for _ in 0..kids {
            let d = bend(rng, dir, 0.75, 0.25);
            let start = from.lerp(to, rng.range(0.6, 1.0));
            stack.push((start, d, len * rng.range(0.62, 0.78), r * 0.66, depth - 1));
        }
    }
    let seed = rng.int(0, 1 << 20) as u32;
    for (i, (tip, len)) in tips.iter().enumerate() {
        let r = (len * 0.9).clamp(9.0, 17.0) * rng.range(0.85, 1.15);
        blob(&mut vol, *tip + Vec3::Y * 2.0, Vec3::new(r, r * 0.72, r), 0.45, seed + i as u32, leaf);
    }
    finish(vol, base.as_ivec3())
}

/// A medium broadleaf tree (beech-like), for filling the forest between the giants.
pub fn broadleaf(m: &Mats, rng: &mut Rng) -> Option<Tree> {
    let height = rng.range(45.0, 65.0);
    let r0 = rng.range(2.5, 3.5);
    let w = 90;
    let mut vol = Volume::new(UVec3::new(w, height as u32 + 30, w));
    let base = Vec3::new(w as f32 * 0.5, 3.0, w as f32 * 0.5);
    let bark = bark_at(m, true);
    let top = base + bend(rng, Vec3::Y, 0.12, 0.0) * height * 0.7;
    capsule(&mut vol, base - Vec3::Y * 3.0, top, r0, r0 * 0.5, &bark);
    let seed = rng.int(0, 1 << 20) as u32;
    let mut k = 0;
    for _ in 0..rng.int(3, 5) {
        let d = bend(rng, Vec3::Y, 0.9, 0.3);
        let from = base.lerp(top, rng.range(0.55, 0.9));
        let to = from + d * height * rng.range(0.2, 0.3);
        capsule(&mut vol, from, to, r0 * 0.45, 1.0, &bark);
        let r = rng.range(8.0, 12.0);
        blob(&mut vol, to, Vec3::new(r, r * 0.75, r), 0.5, seed + k, |p| if hash3(p, 9) < 0.5 { m.leaves_b } else { m.leaves_a });
        k += 1;
    }
    let r = rng.range(10.0, 14.0);
    blob(&mut vol, top + Vec3::Y * 4.0, Vec3::new(r, r * 0.8, r), 0.5, seed + 99, |p| if hash3(p, 9) < 0.5 { m.leaves_c } else { m.leaves_a });
    finish(vol, base.as_ivec3())
}

/// A conifer: straight trunk, drooping tiers of needles that shrink towards the top,
/// optionally carrying snow.
pub fn pine(m: &Mats, rng: &mut Rng, snowy: bool) -> Option<Tree> {
    let height = rng.range(50.0, 85.0);
    let radius = height * rng.range(0.2, 0.26);
    let w = (radius * 2.0) as u32 + 8;
    let mut vol = Volume::new(UVec3::new(w, height as u32 + 8, w));
    let base = Vec3::new(w as f32 * 0.5, 3.0, w as f32 * 0.5);
    let c = base.x;
    capsule(&mut vol, base - Vec3::Y * 3.0, base + Vec3::Y * height, 2.6, 0.8, |p| if hash3(p, 4) < 0.3 { m.bark_dark } else { m.pine_bark });
    let start = height * 0.18;
    let mut y = start;
    let mut tier = 0;
    while y < height {
        let t = (y - start) / (height - start);
        let r = radius * (1.0 - t).powf(0.85) + 2.0;
        let thick = 3.0 + (1.0 - t) * 2.0;
        let seed = tier * 13 + 5;
        // A flattened, ragged disc; its rim droops a little.
        let lo = IVec3::new((c - r - 1.0) as i32, (base.y + y - 3.0) as i32, (c - r - 1.0) as i32).max(IVec3::ZERO);
        let hi = IVec3::new((c + r + 1.0) as i32, (base.y + y + thick) as i32, (c + r + 1.0) as i32).min(vol.size().as_ivec3() - 1);
        for zz in lo.z..=hi.z {
            for yy in lo.y..=hi.y {
                for xx in lo.x..=hi.x {
                    let p = IVec3::new(xx, yy, zz);
                    let (dx, dz) = (xx as f32 + 0.5 - c, zz as f32 + 0.5 - c);
                    let d = (dx * dx + dz * dz).sqrt();
                    let edge = r * (0.8 + noise3(p.as_vec3() * 0.35, seed) * 0.4);
                    let droop = (d / r) * 3.0;
                    let layer_y = yy as f32 - (base.y + y - droop);
                    if d < edge && (0.0..thick * (1.0 - d / r * 0.6)).contains(&layer_y) && vol.get(p) == 0 && hash3(p, seed) < 0.8 {
                        let top_side = layer_y > thick * (1.0 - d / r * 0.6) - 1.5;
                        let mat = if snowy && top_side && hash3(p, 77) < 0.55 { m.snow } else if hash3(p, 8) < 0.5 { m.pine_a } else { m.pine_b };
                        vol.set(p, mat);
                    }
                }
            }
        }
        y += 5.5 + t * 2.0;
        tier += 1;
    }
    finish(vol, base.as_ivec3())
}

/// A slim white birch with dark bark marks and small light-green crowns.
pub fn birch(m: &Mats, rng: &mut Rng) -> Option<Tree> {
    let height = rng.range(40.0, 60.0);
    let w = 56;
    let mut vol = Volume::new(UVec3::new(w, height as u32 + 20, w));
    let base = Vec3::new(w as f32 * 0.5, 3.0, w as f32 * 0.5);
    let top = base + bend(rng, Vec3::Y, 0.15, 0.0) * height;
    let marks = |p: IVec3| if hash3(IVec3::new(p.x / 2, p.y, p.z / 2), 21) < 0.18 { m.birch_mark } else { m.birch };
    capsule(&mut vol, base - Vec3::Y * 3.0, top, 1.9, 0.8, marks);
    let seed = rng.int(0, 1 << 20) as u32;
    for k in 0..rng.int(4, 6) {
        let from = base.lerp(top, rng.range(0.45, 0.95));
        let to = from + bend(rng, Vec3::Y, 1.0, 0.4) * rng.range(6.0, 10.0);
        capsule(&mut vol, from, to, 0.9, 0.6, marks);
        let r = rng.range(5.5, 8.0);
        blob(&mut vol, to, Vec3::new(r, r * 1.1, r), 0.5, seed + k as u32, |_| m.birch_leaf);
    }
    blob(&mut vol, top, Vec3::new(7.0, 9.0, 7.0), 0.5, seed + 50, |_| m.birch_leaf);
    finish(vol, base.as_ivec3())
}

/// Savanna acacia: a leaning, forking trunk under a wide flat crown.
pub fn acacia(m: &Mats, rng: &mut Rng) -> Option<Tree> {
    let height = rng.range(32.0, 45.0);
    let w = 100;
    let mut vol = Volume::new(UVec3::new(w, height as u32 + 16, w));
    let base = Vec3::new(w as f32 * 0.5, 3.0, w as f32 * 0.5);
    let bark = |p: IVec3| if hash3(p, 2) < 0.4 { m.bark_dark } else { m.bark };
    let fork = base + bend(rng, Vec3::Y, 0.3, 0.0) * height * 0.45;
    capsule(&mut vol, base - Vec3::Y * 3.0, fork, 2.8, 2.0, bark);
    let seed = rng.int(0, 1 << 20) as u32;
    for k in 0..rng.int(2, 4) {
        let d = bend(rng, Vec3::Y, 1.1, 0.2);
        let end = fork + d * height * 0.55;
        capsule(&mut vol, fork, end, 1.8, 1.0, bark);
        let r = rng.range(12.0, 18.0);
        blob(&mut vol, end + Vec3::Y * 2.0, Vec3::new(r, 3.5, r), 0.6, seed + k as u32, |p| if hash3(p, 6) < 0.4 { m.leaves_b } else { m.acacia_leaf });
    }
    finish(vol, base.as_ivec3())
}

/// A palm for the beaches: a curved, ringed trunk and drooping fronds.
pub fn palm(m: &Mats, rng: &mut Rng) -> Option<Tree> {
    let height = rng.range(35.0, 50.0);
    let w = 70;
    let mut vol = Volume::new(UVec3::new(w, height as u32 + 16, w));
    let base = Vec3::new(w as f32 * 0.5, 3.0, w as f32 * 0.5);
    let a = rng.range(0.0, std::f32::consts::TAU);
    let lean = Vec3::new(a.cos(), 0.0, a.sin());
    let mut p = base - Vec3::Y * 3.0;
    let segs = 8;
    for i in 0..segs {
        let t = (i + 1) as f32 / segs as f32;
        let next = base + Vec3::Y * height * t + lean * (t * t) * height * 0.35;
        capsule(&mut vol, p, next, 2.0, 1.6, |q| if q.y % 3 == 0 { m.bark_dark } else { m.palm_bark });
        p = next;
    }
    for k in 0..7 {
        let ang = k as f32 / 7.0 * std::f32::consts::TAU + rng.range(-0.2, 0.2);
        let out = Vec3::new(ang.cos(), 0.0, ang.sin());
        let mid = p + out * 7.0 + Vec3::Y * 2.0;
        let end = p + out * 14.0 - Vec3::Y * 4.0;
        capsule(&mut vol, p, mid, 1.3, 1.0, |_| m.palm_leaf);
        capsule(&mut vol, mid, end, 1.0, 0.5, |_| m.palm_leaf);
    }
    for k in 0..3 {
        let o = Vec3::new((k as f32 * 2.1).cos(), -1.5, (k as f32 * 2.1).sin()) * 1.6;
        capsule(&mut vol, p + o, p + o, 1.1, 1.1, |_| m.coconut);
    }
    finish(vol, base.as_ivec3())
}

/// A saguaro cactus with a couple of upturned arms.
pub fn cactus(m: &Mats, rng: &mut Rng) -> Option<Tree> {
    let height = rng.range(14.0, 26.0);
    let w = 24;
    let mut vol = Volume::new(UVec3::new(w, height as u32 + 6, w));
    let base = Vec3::new(w as f32 * 0.5, 2.0, w as f32 * 0.5);
    let ribs = |p: IVec3| if (p.x + p.z) % 3 == 0 { m.leaves_b } else { m.cactus };
    capsule(&mut vol, base - Vec3::Y * 2.0, base + Vec3::Y * height, 2.2, 2.0, ribs);
    for k in 0..rng.int(1, 2) {
        let side = if k == 0 { Vec3::X } else { Vec3::NEG_X };
        let at = base + Vec3::Y * height * rng.range(0.35, 0.6);
        let elbow = at + side * 5.0;
        capsule(&mut vol, at, elbow, 1.6, 1.6, ribs);
        capsule(&mut vol, elbow, elbow + Vec3::Y * rng.range(5.0, 9.0), 1.6, 1.5, ribs);
    }
    finish(vol, base.as_ivec3())
}

/// A big rounded boulder.
pub fn boulder(m: &Mats, rng: &mut Rng, mossy: bool) -> Option<Tree> {
    let r = rng.range(4.0, 9.0);
    let w = (r * 2.6) as u32;
    let mut vol = Volume::new(UVec3::new(w, (r * 2.0) as u32, w));
    let c = Vec3::new(w as f32 * 0.5, r * 0.6, w as f32 * 0.5);
    let seed = rng.int(0, 1 << 20) as u32;
    blob(&mut vol, c, Vec3::new(r * 1.2, r * 0.9, r), 1.0, seed, |p| {
        if mossy && p.y as f32 > c.y + r * 0.2 && noise3(p.as_vec3() * 0.4, seed) > 0.45 {
            m.moss
        } else if hash3(p, seed) < 0.3 {
            m.stone_dark
        } else {
            m.stone
        }
    });
    finish(vol, IVec3::new(w as i32 / 2, 1, w as i32 / 2))
}
