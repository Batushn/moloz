//! Particles: smoke, fire, sparks, dust, steam, embers, splashes and debris chips.
//! Simulated on the CPU in `World::step`, drawn as soft camera-facing sprites that are lit
//! by the sun (with shadows), the sky and every `Light`.
//!
//! ```ignore
//! world.particles.emit(Preset::Sparks, hit.pos, hit.normal, 24);
//! world.particles.chips(hit.pos, hit.normal, material_color, 12);
//! world.particles.add_emitter(Emitter::new(Preset::Fire, torch_top, 60.0));
//! ```

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// Ready-made particle behaviours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// Grey smoke that rises, spreads and fades over several seconds.
    Smoke,
    /// Flames: short-lived, glowing, rising.
    Fire,
    /// Glowing sparks that fly out, fall and bounce.
    Sparks,
    /// A puff of dust, e.g. where a bullet hits.
    Dust,
    /// Light white vapour rising.
    Steam,
    /// Slow glowing specks drifting up from a fire.
    Embers,
    /// Water droplets thrown up and a little mist.
    Splash,
    /// Large, faint, slowly drifting haze.
    Mist,
    /// Tiny glowing specks that wander slowly (fireflies, magic, spores).
    Fireflies,
}

/// How a particle is drawn. Matches `kind` in shaders/particles.wgsl.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Soft lit cloud (smoke, dust, steam).
    Puff = 0,
    /// Glowing cloud whose colour runs white-yellow → orange → dark red over its life.
    Flame = 1,
    /// Glowing streak stretched along its velocity.
    Spark = 2,
    /// Small solid lit square, for debris bits and droplets.
    Chip = 3,
}

#[derive(Clone, Copy, Debug)]
pub struct Particle {
    pub pos: Vec3,
    pub vel: Vec3,
    pub age: f32,
    /// Seconds it lives.
    pub life: f32,
    /// Diameter in metres at birth.
    pub size: f32,
    /// Size at death as a multiple of `size`.
    pub grow: f32,
    /// Linear RGB.
    pub color: Vec3,
    pub opacity: f32,
    /// Light it gives off (multiplies `color`). 0 for smoke and chips.
    pub glow: f32,
    /// Downward acceleration in m/s². Negative = rises.
    pub gravity: f32,
    /// Fraction of speed lost per second (roughly).
    pub drag: f32,
    pub look: Look,
    /// Bounces off solid voxels (costs a lookup per step).
    pub bounce: bool,
    /// Random number fixed for the particle's life; picks its shape and spin.
    pub seed: f32,
}

/// A continuous source, like a torch or a chimney.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Emitter {
    pub pos: Vec3,
    pub preset: Preset,
    /// Particles per second.
    pub rate: f32,
    /// Main direction particles leave in.
    pub dir: Vec3,
    /// Multiplies particle size and speed.
    pub scale: f32,
    pub enabled: bool,
    #[serde(skip)]
    carry: f32,
}

impl Default for Emitter {
    fn default() -> Self {
        Self { pos: Vec3::ZERO, preset: Preset::Smoke, rate: 10.0, dir: Vec3::Y, scale: 1.0, enabled: true, carry: 0.0 }
    }
}

impl Emitter {
    pub fn new(preset: Preset, pos: Vec3, rate: f32) -> Self {
        Self { preset, pos, rate, ..Self::default() }
    }

    /// Multiplies particle size and speed.
    pub fn scaled(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    /// Starts switched off (turn on later with `enabled = true`).
    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    pub fn toward(mut self, dir: Vec3) -> Self {
        self.dir = dir;
        self
    }
}

pub struct Particles {
    pub list: Vec<Particle>,
    pub emitters: Vec<Emitter>,
    /// New particles are dropped once this many exist.
    pub max: usize,
    /// Wind in m/s: smoke, flames and mist drift with it (sparks and chips barely).
    pub wind: Vec3,
    rng: u64,
}

impl Default for Particles {
    fn default() -> Self {
        Self { list: Vec::new(), emitters: Vec::new(), max: 40_000, wind: Vec3::ZERO, rng: 0x9E37_79B9_7F4A_7C15 }
    }
}

/// Fire colour over a flame's life (t = 0..1), linear RGB, before `glow`.
pub fn flame_color(t: f32) -> Vec3 {
    let hot = Vec3::new(1.0, 0.82, 0.45);
    let mid = Vec3::new(1.0, 0.35, 0.06);
    let cool = Vec3::new(0.35, 0.05, 0.02);
    if t < 0.35 {
        hot.lerp(mid, t / 0.35)
    } else {
        mid.lerp(cool, ((t - 0.35) / 0.65).min(1.0))
    }
}

impl Particles {
    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.rand()
    }

    /// Random unit vector.
    fn sphere(&mut self) -> Vec3 {
        let z = self.range(-1.0, 1.0);
        let a = self.range(0.0, std::f32::consts::TAU);
        let r = (1.0 - z * z).sqrt();
        Vec3::new(r * a.cos(), z, r * a.sin())
    }

    /// Random direction within `spread` (0 = exactly `dir`, 1 = the whole hemisphere).
    fn cone(&mut self, dir: Vec3, spread: f32) -> Vec3 {
        let d = dir.normalize_or(Vec3::Y);
        let mut v = (d + self.sphere() * spread).normalize_or(d);
        if v.dot(d) < 0.0 {
            v = -v;
        }
        v
    }

    pub fn spawn(&mut self, p: Particle) {
        if self.list.len() < self.max {
            self.list.push(p);
        }
    }

    pub fn add_emitter(&mut self, e: Emitter) -> usize {
        self.emitters.push(e);
        self.emitters.len() - 1
    }

    /// Spawns `count` particles of a preset at `pos`, heading roughly along `dir`
    /// (a surface normal for impacts, up for fires).
    pub fn emit(&mut self, preset: Preset, pos: Vec3, dir: Vec3, count: u32) {
        self.emit_scaled(preset, pos, dir, count, 1.0);
    }

    pub fn emit_scaled(&mut self, preset: Preset, pos: Vec3, dir: Vec3, count: u32, scale: f32) {
        let base = Particle {
            pos,
            vel: Vec3::ZERO,
            age: 0.0,
            life: 1.0,
            size: 0.2,
            grow: 1.0,
            color: Vec3::ONE,
            opacity: 1.0,
            glow: 0.0,
            gravity: 0.0,
            drag: 0.5,
            look: Look::Puff,
            bounce: false,
            seed: 0.0,
        };
        for _ in 0..count {
            let seed = self.rand();
            let jitter = self.sphere() * 0.05 * scale;
            let p = match preset {
                Preset::Smoke => {
                    let grey = self.range(0.10, 0.22);
                    Particle {
                        vel: self.cone(dir, 0.5) * self.range(0.4, 1.2) * scale,
                        life: self.range(4.0, 7.0),
                        size: self.range(0.35, 0.6) * scale,
                        grow: self.range(3.5, 5.5),
                        color: Vec3::splat(grey),
                        opacity: self.range(0.45, 0.7),
                        gravity: -0.5,
                        drag: 0.7,
                        ..base
                    }
                }
                Preset::Fire => Particle {
                    pos: pos + self.sphere() * Vec3::new(0.15, 0.05, 0.15) * scale,
                    vel: self.cone(dir, 0.25) * self.range(0.3, 0.9) * scale,
                    life: self.range(0.5, 1.0),
                    size: self.range(0.28, 0.45) * scale,
                    grow: 0.35,
                    color: Vec3::ONE,
                    opacity: 0.9,
                    glow: 5.0,
                    gravity: -3.0,
                    drag: 1.6,
                    look: Look::Flame,
                    ..base
                },
                Preset::Sparks => Particle {
                    vel: self.cone(dir, 0.9) * self.range(3.0, 9.0) * scale,
                    life: self.range(0.35, 0.9),
                    size: self.range(0.018, 0.03),
                    color: Vec3::new(1.0, 0.55, 0.18),
                    glow: 14.0,
                    gravity: 9.8,
                    drag: 0.4,
                    look: Look::Spark,
                    bounce: true,
                    ..base
                },
                Preset::Dust => Particle {
                    vel: self.cone(dir, 0.8) * self.range(0.6, 2.2) * scale,
                    life: self.range(1.2, 2.6),
                    size: self.range(0.10, 0.2) * scale,
                    grow: self.range(3.0, 5.0),
                    color: Vec3::new(0.42, 0.38, 0.33),
                    opacity: self.range(0.3, 0.5),
                    gravity: 0.15,
                    drag: 2.6,
                    ..base
                },
                Preset::Steam => Particle {
                    vel: self.cone(dir, 0.3) * self.range(0.5, 1.2) * scale,
                    life: self.range(1.8, 3.2),
                    size: self.range(0.15, 0.3) * scale,
                    grow: 4.0,
                    color: Vec3::splat(0.85),
                    opacity: 0.22,
                    gravity: -1.2,
                    drag: 1.2,
                    ..base
                },
                Preset::Embers => Particle {
                    vel: self.cone(dir, 0.6) * self.range(0.5, 1.6) * scale + self.sphere() * 0.3,
                    life: self.range(1.5, 3.0),
                    size: self.range(0.012, 0.022),
                    color: Vec3::new(1.0, 0.45, 0.1),
                    glow: 9.0,
                    gravity: -0.9,
                    drag: 0.9,
                    look: Look::Spark,
                    ..base
                },
                Preset::Splash => {
                    if seed < 0.75 {
                        Particle {
                            vel: self.cone(dir, 0.55) * self.range(1.5, 4.5) * scale,
                            life: self.range(0.6, 1.2),
                            size: self.range(0.025, 0.05),
                            color: Vec3::splat(0.75),
                            gravity: 9.8,
                            drag: 0.3,
                            look: Look::Chip,
                            ..base
                        }
                    } else {
                        Particle {
                            vel: self.cone(dir, 0.6) * self.range(0.3, 1.0) * scale,
                            life: self.range(0.8, 1.6),
                            size: self.range(0.2, 0.35) * scale,
                            grow: 3.0,
                            color: Vec3::splat(0.9),
                            opacity: 0.25,
                            gravity: 0.2,
                            drag: 2.0,
                            ..base
                        }
                    }
                }
                Preset::Fireflies => Particle {
                    pos: pos + self.sphere() * 2.5 * scale,
                    vel: self.sphere() * 0.35,
                    life: self.range(3.0, 7.0),
                    size: self.range(0.025, 0.045),
                    color: Vec3::new(0.75, 1.0, 0.35),
                    glow: 7.0,
                    gravity: self.range(-0.08, 0.05),
                    drag: 0.05,
                    look: Look::Spark,
                    ..base
                },
                Preset::Mist => Particle {
                    vel: self.sphere() * 0.1 + dir * 0.05,
                    life: self.range(6.0, 10.0),
                    size: self.range(1.2, 2.2) * scale,
                    grow: 2.0,
                    color: Vec3::splat(0.8),
                    opacity: 0.10,
                    drag: 0.2,
                    ..base
                },
            };
            self.spawn(Particle { pos: p.pos + jitter, seed, ..p });
        }
    }

    /// Bits of broken material flying off a surface. `color` is linear RGB
    /// (`hex_to_linear(&material.color)`).
    pub fn chips(&mut self, pos: Vec3, normal: Vec3, color: Vec3, count: u32) {
        for _ in 0..count {
            let seed = self.rand();
            let shade = self.range(0.7, 1.15);
            let p = Particle {
                pos: pos + normal * 0.03,
                vel: self.cone(normal, 0.8) * self.range(1.5, 5.0),
                age: 0.0,
                life: self.range(1.2, 2.5),
                size: self.range(0.03, 0.06),
                grow: 1.0,
                color: color * shade,
                opacity: 1.0,
                glow: 0.0,
                gravity: 9.8,
                drag: 0.3,
                look: Look::Chip,
                bounce: true,
                seed,
            };
            self.spawn(p);
        }
    }

    /// Advances every particle and emitter. `solid` says whether a world point is inside
    /// something; `water` is the water level, if any (and whether a point is over water).
    pub fn update(&mut self, dt: f32, solid: impl Fn(Vec3) -> bool, water: impl Fn(Vec3) -> bool) {
        for i in 0..self.emitters.len() {
            let e = &mut self.emitters[i];
            if !e.enabled {
                continue;
            }
            e.carry += e.rate * dt;
            let n = e.carry.floor();
            e.carry -= n;
            let (preset, pos, dir, scale) = (e.preset, e.pos, e.dir, e.scale);
            self.emit_scaled(preset, pos, dir, n as u32, scale);
        }

        let mut i = 0;
        while i < self.list.len() {
            let p = &mut self.list[i];
            p.age += dt;
            let mut dead = p.age >= p.life;
            if !dead {
                p.vel.y -= p.gravity * dt;
                // Light stuff is carried by the wind: drag pulls its velocity towards it.
                let carried = if matches!(p.look, Look::Puff | Look::Flame) { 1.0 } else { 0.08 };
                let air = self.wind * carried;
                p.vel = air + (p.vel - air) * (-p.drag.max(0.3 * carried) * dt).exp();
                let next = p.pos + p.vel * dt;
                if p.bounce && solid(next) {
                    // Work out which axis hit the surface and reflect that part of the velocity.
                    let mut v = p.vel;
                    for axis in 0..3 {
                        let mut probe = p.pos;
                        probe[axis] = next[axis];
                        if solid(probe) {
                            v[axis] = -v[axis] * 0.35;
                        } else {
                            v[axis] *= 0.7;
                        }
                    }
                    p.vel = v;
                    if v.length_squared() < 0.05 {
                        p.vel = Vec3::ZERO;
                        p.gravity = 0.0;
                    }
                } else {
                    p.pos = next;
                }
                if matches!(p.look, Look::Spark | Look::Chip) && water(p.pos) {
                    dead = true;
                }
            }
            if dead {
                self.list.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }
}
