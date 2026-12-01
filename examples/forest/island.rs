//! Generates the island: a heightmap shaped by temperature and moisture into biomes,
//! a chunked terrain body with ground cover, and trees, cacti and boulders on top.

use crate::palette::Mats;
use crate::trees::{self, Tree};
use moloz::procgen::{fbm2, hash2, hash3, ridge2, smoothstep, Rng};
use moloz::prelude::*;

pub const VS: f32 = 0.2;
/// Voxels per side of the island grid.
pub const SIZE: i32 = 512;
pub const HEIGHT: i32 = 128;
pub const ORIGIN: Vec3 = Vec3::new(-51.2, -2.0, -51.2);
pub const WATER: f32 = 3.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Biome {
    Sea,
    Beach,
    Forest,
    Meadow,
    Taiga,
    Desert,
}

impl Biome {
    pub fn name(self) -> &'static str {
        match self {
            Biome::Sea => "Sea",
            Biome::Beach => "Beach",
            Biome::Forest => "Ancient Forest",
            Biome::Meadow => "Flower Meadow",
            Biome::Taiga => "Snowy Pine Mountains",
            Biome::Desert => "Red Canyons",
        }
    }
}

#[derive(Clone, Copy)]
struct Column {
    /// Surface height in metres.
    h: f32,
    /// Index of the surface voxel.
    top: i32,
    /// Lowest voxel filled in this column (keeps neighbouring columns connected).
    bottom: i32,
    biome: Biome,
    /// Steep enough to show bare rock.
    steep: bool,
}

pub struct Island {
    cols: Vec<Column>,
    pub seed: u32,
}

impl Island {
    pub fn new(seed: u32) -> Self {
        let n = SIZE as usize;
        let mut heights = vec![0.0f32; n * n];
        let mut biomes = vec![Biome::Sea; n * n];
        for z in 0..SIZE {
            for x in 0..SIZE {
                let (h, b) = sample(seed, ORIGIN.x + (x as f32 + 0.5) * VS, ORIGIN.z + (z as f32 + 0.5) * VS);
                heights[z as usize * n + x as usize] = h;
                biomes[z as usize * n + x as usize] = b;
            }
        }
        let vox = |h: f32| (((h - ORIGIN.y) / VS).floor() as i32).clamp(1, HEIGHT - 8);
        let mut cols = Vec::with_capacity(n * n);
        for z in 0..SIZE {
            for x in 0..SIZE {
                let i = z as usize * n + x as usize;
                let top = vox(heights[i]);
                let mut lowest = top;
                for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    let (nx, nz) = ((x + dx).clamp(0, SIZE - 1), (z + dz).clamp(0, SIZE - 1));
                    lowest = lowest.min(vox(heights[nz as usize * n + nx as usize]));
                }
                cols.push(Column { h: heights[i], top, bottom: (lowest - 6).max(0), biome: biomes[i], steep: top - lowest > 2 });
            }
        }
        Self { cols, seed }
    }

    fn col(&self, x: i32, z: i32) -> &Column {
        &self.cols[(z.clamp(0, SIZE - 1) * SIZE + x.clamp(0, SIZE - 1)) as usize]
    }

    /// Biome and ground height (metres) at a world position.
    pub fn at(&self, x: f32, z: f32) -> (Biome, f32) {
        let c = self.col(((x - ORIGIN.x) / VS) as i32, ((z - ORIGIN.z) / VS) as i32);
        (c.biome, c.h)
    }

    /// Material of terrain voxel `p` (island grid coordinates), including ground cover.
    pub fn voxel(&self, m: &Mats, p: IVec3) -> u8 {
        let c = self.col(p.x, p.z);
        if p.y < c.bottom {
            return 0;
        }
        let depth = c.top - p.y;
        if depth < 0 {
            return self.cover(m, c, p, -depth);
        }
        let under_water = c.h < WATER - 0.1;
        let s = self.seed;
        match c.biome {
            Biome::Sea | Biome::Beach => {
                if depth == 0 && under_water {
                    if hash3(p, s) < 0.15 { m.gravel } else { m.sand_wet }
                } else if depth < 5 {
                    if c.h < WATER + 0.25 { m.sand_wet } else { m.sand }
                } else {
                    m.stone
                }
            }
            Biome::Desert => {
                // Sandstone in coloured bands, sand only on gentle tops.
                if depth == 0 && !c.steep && hash3(p, s) < 0.85 {
                    m.sand
                } else {
                    let band = ((p.y as f32 * VS + hash2(p.x / 6, p.z / 6, s) * 0.3) / 0.7) as i32;
                    [m.sandstone, m.sandstone_dark, m.sandstone, m.sandstone_light][band.rem_euclid(4) as usize]
                }
            }
            Biome::Taiga => {
                let snowy = c.h > 9.0 + hash2(p.x / 3, p.z / 3, s) * 2.0;
                if depth == 0 && snowy {
                    m.snow
                } else if c.steep || depth > 3 {
                    if hash3(p, s) < 0.35 { m.stone_dark } else { m.stone }
                } else if depth == 0 {
                    if hash3(p, s) < 0.3 { m.moss } else { m.grass_dry }
                } else {
                    m.dirt
                }
            }
            Biome::Forest | Biome::Meadow => {
                if c.steep && depth < 3 {
                    if hash3(p, s) < 0.4 { m.stone_dark } else { m.stone }
                } else if depth == 0 {
                    if under_water {
                        m.gravel
                    } else if c.biome == Biome::Forest {
                        let r = hash3(p, s);
                        if r < 0.45 { m.forest_floor } else if r < 0.8 { m.moss } else { m.grass }
                    } else if hash3(p, s) < 0.4 {
                        m.meadow
                    } else {
                        m.grass
                    }
                } else if depth < 4 {
                    m.dirt
                } else {
                    m.stone
                }
            }
        }
    }

    /// Small things growing on the ground: grass tufts, flowers, ferns, mushrooms, bushes.
    /// `up` is how many voxels above the surface.
    fn cover(&self, m: &Mats, c: &Column, p: IVec3, up: i32) -> u8 {
        if up > 3 || c.steep || c.h < WATER + 0.15 {
            return 0;
        }
        let s = self.seed;
        let r = hash2(p.x, p.z, s ^ 0x77);
        match c.biome {
            Biome::Meadow => {
                if r < 0.04 {
                    // A flower: stem, then a coloured head.
                    let colors = [m.flower_red, m.flower_yellow, m.flower_white, m.flower_purple];
                    let pick = colors[(hash2(p.x / 9, p.z / 9, s) * 4.0) as usize % 4];
                    return match up {
                        1 => m.tall_grass,
                        2 => pick,
                        _ => 0,
                    };
                }
                if r < 0.22 && up <= 1 + (r * 10.0) as i32 % 2 {
                    return m.tall_grass;
                }
                0
            }
            Biome::Forest => {
                if r < 0.07 && up <= 2 {
                    return m.fern;
                }
                if r > 0.997 {
                    let glow = hash2(p.x / 15, p.z / 15, s ^ 5) < 0.35;
                    return match up {
                        1 => m.mushroom_stem,
                        2 => if glow { m.glow_cap } else { m.mushroom_cap },
                        _ => 0,
                    };
                }
                0
            }
            Biome::Taiga => {
                if r < 0.02 && up == 1 && c.h < 9.0 {
                    return m.dry_bush;
                }
                0
            }
            Biome::Desert => {
                if r < 0.006 && up == 1 {
                    return m.dry_bush;
                }
                0
            }
            Biome::Beach | Biome::Sea => {
                if r < 0.004 && up == 1 {
                    return m.shell;
                }
                0
            }
        }
    }

    /// Glowing mushrooms, for placing lights next to them.
    pub fn glow_spots(&self, m: &Mats) -> Vec<Vec3> {
        let mut out = Vec::new();
        for z in 0..SIZE {
            for x in 0..SIZE {
                let c = self.col(x, z);
                let p = IVec3::new(x, c.top + 2, z);
                if self.voxel(m, p) == m.glow_cap {
                    out.push(ORIGIN + (p.as_vec3() + 0.5) * VS);
                }
            }
        }
        out
    }

    /// Where to put trees, cacti and boulders: (world position of the ground, what to grow).
    pub fn plants(&self) -> Vec<(Vec3, Plant)> {
        let mut out: Vec<(Vec3, Plant)> = Vec::new();
        let mut giants: Vec<Vec3> = Vec::new();
        let cell = 18; // voxels (3.6 m)
        for gz in 0..SIZE / cell {
            for gx in 0..SIZE / cell {
                let r = hash2(gx, gz, self.seed ^ 0x1234);
                let x = gx * cell + (hash2(gx, gz, self.seed ^ 1) * cell as f32) as i32;
                let z = gz * cell + (hash2(gx, gz, self.seed ^ 2) * cell as f32) as i32;
                let c = *self.col(x, z);
                if c.h < WATER + 0.4 && c.biome != Biome::Beach || c.steep {
                    continue;
                }
                let ground = ORIGIN + Vec3::new(x as f32 + 0.5, (c.top + 1) as f32, z as f32 + 0.5) * VS;
                let plant = match c.biome {
                    Biome::Forest => {
                        let far = giants.iter().all(|g| g.distance(ground) > 11.0);
                        if r < 0.32 && far {
                            giants.push(ground);
                            Some(Plant::GiantOak)
                        } else if r < 0.6 && giants.iter().all(|g| g.distance(ground) > 6.0) {
                            Some(Plant::Broadleaf)
                        } else if r > 0.93 {
                            Some(Plant::Boulder)
                        } else {
                            None
                        }
                    }
                    Biome::Meadow => {
                        if r < 0.12 {
                            Some(Plant::Birch)
                        } else if r > 0.97 {
                            Some(Plant::Boulder)
                        } else {
                            None
                        }
                    }
                    Biome::Taiga => {
                        if r < 0.5 {
                            Some(Plant::Pine)
                        } else if r > 0.9 {
                            Some(Plant::Boulder)
                        } else {
                            None
                        }
                    }
                    Biome::Desert => {
                        if r < 0.07 {
                            Some(Plant::Acacia)
                        } else if r < 0.2 {
                            Some(Plant::Cactus)
                        } else {
                            None
                        }
                    }
                    Biome::Beach => (r < 0.14 && c.h > WATER + 0.3).then_some(Plant::Palm),
                    Biome::Sea => None,
                };
                if let Some(p) = plant {
                    out.push((ground, p));
                }
            }
        }
        out
    }

    /// A good place to start: open dry ground near the forest, close to the middle,
    /// with nothing growing right next to it.
    pub fn spawn(&self) -> Vec3 {
        let plants = self.plants();
        let mut best: Option<(f32, Vec3)> = None;
        for z in (0..SIZE).step_by(8) {
            for x in (0..SIZE).step_by(8) {
                let c = self.col(x, z);
                if !matches!(c.biome, Biome::Forest | Biome::Meadow) || c.steep || c.h < WATER + 1.0 {
                    continue;
                }
                let p = ORIGIN + Vec3::new(x as f32 + 0.5, (c.top + 1) as f32, z as f32 + 0.5) * VS;
                if plants.iter().any(|(g, _)| Vec2::new(g.x - p.x, g.z - p.z).length() < 6.0) {
                    continue;
                }
                let d = Vec2::new(p.x, p.z).length();
                if best.is_none_or(|b| d < b.0) {
                    best = Some((d, p));
                }
            }
        }
        best.map_or(Vec3::new(0.0, 10.0, 0.0), |b| b.1)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Plant {
    GiantOak,
    Broadleaf,
    Birch,
    Pine,
    Acacia,
    Cactus,
    Palm,
    Boulder,
}

/// Height (metres) and biome of the island at a world position.
fn sample(seed: u32, x: f32, z: f32) -> (f32, Biome) {
    let s = seed;
    // Island outline: land in the middle, sea around, a ragged coast.
    let d = (x * x + z * z).sqrt() / 51.2 + (fbm2(x * 0.03, z * 0.03, 4, s ^ 9) - 0.5) * 0.3;
    let land = 1.0 - smoothstep(0.78, 1.02, d);

    // Climate: two slow noise fields, stretched so all biomes show up.
    let stretch = |v: f32| ((v - 0.5) * 2.6 + 0.5).clamp(0.0, 1.0);
    let temp = stretch(fbm2(x * 0.022 + 40.0, z * 0.022 - 13.0, 3, s ^ 21));
    let moist = stretch(fbm2(x * 0.026 - 25.0, z * 0.026 + 31.0, 3, s ^ 37));

    let cold = smoothstep(0.42, 0.22, temp);
    let hot_dry = smoothstep(0.58, 0.72, temp) * smoothstep(0.55, 0.4, moist);
    let mut h = 4.0 + (fbm2(x * 0.035, z * 0.035, 5, s) - 0.4) * 4.5;
    // Mountains where it is cold.
    h += cold * ridge2(x * 0.03, z * 0.03, 4, s ^ 3) * 17.0;
    // Mesas where it is hot and dry: terraced plateaus with cliffs.
    let mesa = smoothstep(0.52, 0.58, fbm2(x * 0.045, z * 0.045, 3, s ^ 7)) * hot_dry;
    let plateau = 4.5 + fbm2(x * 0.02, z * 0.02, 2, s ^ 8) * 4.0;
    h += (mesa * plateau / 1.3).floor() * 1.3;
    // Gentle rolling hills in the forest.
    h += smoothstep(0.5, 0.75, moist) * (1.0 - cold) * fbm2(x * 0.06, z * 0.06, 3, s ^ 11) * 2.5;
    // A few lakes inland.
    let lake = smoothstep(0.62, 0.72, fbm2(x * 0.03 + 9.0, z * 0.03 - 4.0, 3, s ^ 13)) * (1.0 - cold);
    h -= lake * 3.5;
    let h = h * land + (ORIGIN.y + 0.6) * (1.0 - land);

    // Jitter the climate a little per spot so biome borders mingle instead of being lines.
    let j = (hash2((x * 2.0) as i32, (z * 2.0) as i32, s) - 0.5) * 0.06;
    let t = temp + j - (h - 9.0).max(0.0) * 0.025;
    let biome = if h < WATER + 0.6 {
        if h < WATER - 1.2 { Biome::Sea } else { Biome::Beach }
    } else if t < 0.36 {
        Biome::Taiga
    } else if t > 0.6 && moist + j < 0.5 {
        Biome::Desert
    } else if moist + j > 0.5 {
        Biome::Forest
    } else {
        Biome::Meadow
    };
    (h, biome)
}

/// Builds the island into `world`. Returns the spawn point and the number of plants.
pub fn build(world: &mut World, m: &Mats, island: &Island) -> usize {
    world.add_chunked("terrain", ORIGIN, UVec3::new(SIZE as u32, HEIGHT as u32, SIZE as u32), 64, |p| island.voxel(m, p));

    // Grow every plant in parallel, then add them as bodies.
    let plants = island.plants();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let seed = island.seed;
    let grown: Vec<(Vec3, Tree)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let plants = &plants;
                s.spawn(move || {
                    let mut out = Vec::new();
                    for (i, (ground, plant)) in plants.iter().enumerate().skip(t).step_by(threads) {
                        let mut rng = Rng::new(seed as u64 * 7919 + i as u64);
                        let tree = match plant {
                            Plant::GiantOak => {
                                let autumn = rng.chance(0.18);
                                trees::giant_oak(m, &mut rng, autumn)
                            }
                            Plant::Broadleaf => trees::broadleaf(m, &mut rng),
                            Plant::Birch => trees::birch(m, &mut rng),
                            Plant::Pine => {
                                let snowy = island.at(ground.x, ground.z).1 > 11.0;
                                trees::pine(m, &mut rng, snowy)
                            }
                            Plant::Acacia => trees::acacia(m, &mut rng),
                            Plant::Cactus => trees::cactus(m, &mut rng),
                            Plant::Palm => trees::palm(m, &mut rng),
                            Plant::Boulder => trees::boulder(m, &mut rng, island.at(ground.x, ground.z).0 == Biome::Forest),
                        };
                        if let Some(tree) = tree {
                            out.push((*ground, tree));
                        }
                    }
                    out
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().expect("tree thread panicked")).collect()
    });
    let count = grown.len();
    for (ground, tree) in grown {
        // The tree's base voxel sits one voxel into the ground so it never floats.
        let pos = ground - (tree.base.as_vec3() + Vec3::new(0.5, 1.0, 0.5)) * VS;
        let snapped = (pos / VS).round() * VS;
        // Rooted: held by its bottom layer (a cut trunk still drops the top), and not a
        // structure leaning on its neighbours' overlapping canopies.
        if let Some(id) = world.add_body("plant", tree.volume, snapped, Quat::IDENTITY, false) {
            world.set_foundation(id, true);
        }
    }
    count
}
