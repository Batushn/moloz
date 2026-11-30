//! Fire that spreads over flammable voxels (`Material::flammability`), blackens them, burns
//! them away (so burning posts give way and roofs come down), lights its surroundings and
//! smokes. Water puts it out.
//!
//! ```ignore
//! world.ignite(hit.pos);                 // a match, a flare, a burning barrel
//! world.extinguish(lo, hi);              // a fire extinguisher, rain
//! let n = world.fire_count();
//! ```

use crate::events::Event;
use crate::light::Light;
use crate::particles::{Particle, Preset};
use crate::world::{noise, BodyId, World};
use glam::{IVec3, Vec3};
use std::collections::{HashMap, HashSet};

/// Fire runs at this many updates per second.
const FIRE_HZ: f32 = 10.0;

#[derive(Clone, Copy, Debug)]
struct Flame {
    body: BodyId,
    voxel: IVec3,
    age: f32,
    life: f32,
}

#[derive(Default)]
pub(crate) struct Fires {
    list: Vec<Flame>,
    burning: HashSet<(BodyId, IVec3)>,
    carry: f32,
    tick: u32,
}

impl World {
    /// Sets fire to the flammable voxel nearest `at` (within half a metre). Returns false
    /// when there is nothing there that burns.
    pub fn ignite(&mut self, at: Vec3) -> bool {
        let vs = self.voxel_size();
        let mut best: Option<(f32, BodyId, IVec3)> = None;
        for (id, b) in self.bodies().filter(|(_, b)| b.phys_handle().is_some()) {
            let c = b.world_to_voxel(at, vs);
            let r = (0.5 / vs).ceil() as i32;
            let base = c.floor().as_ivec3();
            for z in -r..=r {
                for y in -r..=r {
                    for x in -r..=r {
                        let p = base + IVec3::new(x, y, z);
                        let m = b.volume.get(p);
                        if m == 0 || self.palette.get(m).is_none_or(|mat| mat.flammability() <= 0.0) {
                            continue;
                        }
                        let d = (p.as_vec3() + 0.5).distance(c) * vs;
                        if d < 0.5 && best.is_none_or(|(bd, ..)| d < bd) {
                            best = Some((d, id, p));
                        }
                    }
                }
            }
        }
        let Some((_, id, p)) = best else { return false };
        let mut started = self.start_flame(id, p);
        // A small patch catches at once, so a single spark does not just die out.
        for d in [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::Z, IVec3::NEG_Z] {
            let exposed = self.body(id).is_some_and(|b| b.volume.get(p + d) != 0 && [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z].iter().any(|&n| b.volume.get(p + d + n) == 0));
            if exposed {
                started |= self.start_flame(id, p + d);
            }
        }
        if started {
            self.post(Event::Ignited { at });
        }
        started
    }

    /// Puts out every fire inside a box. Returns how many went out.
    pub fn extinguish(&mut self, lo: Vec3, hi: Vec3) -> usize {
        let vs = self.voxel_size();
        let before = self.fires.list.len();
        let mut keep = Vec::with_capacity(before);
        for f in std::mem::take(&mut self.fires.list) {
            let at = self.body(f.body).map(|b| b.voxel_to_world(f.voxel.as_vec3() + 0.5, vs));
            if at.is_some_and(|p| p.cmpge(lo).all() && p.cmple(hi).all()) {
                self.fires.burning.remove(&(f.body, f.voxel));
            } else {
                keep.push(f);
            }
        }
        self.fires.list = keep;
        before - self.fires.list.len()
    }

    /// Number of burning voxels.
    pub fn fire_count(&self) -> usize {
        self.fires.list.len()
    }

    /// Burning voxels inside a box.
    pub fn fires_in_box(&self, lo: Vec3, hi: Vec3) -> usize {
        self.fire_positions().filter(|p| p.cmpge(lo).all() && p.cmple(hi).all()).count()
    }

    /// The burning point nearest `p` within `max_distance`.
    pub fn closest_fire(&self, p: Vec3, max_distance: f32) -> Option<Vec3> {
        self.fire_positions().filter(|f| f.distance(p) <= max_distance).min_by(|a, b| a.distance(p).total_cmp(&b.distance(p)))
    }

    fn fire_positions(&self) -> impl Iterator<Item = Vec3> + '_ {
        let vs = self.voxel_size();
        self.fires.list.iter().filter_map(move |f| self.body(f.body).map(|b| b.voxel_to_world(f.voxel.as_vec3() + 0.5, vs)))
    }

    fn start_flame(&mut self, id: BodyId, p: IVec3) -> bool {
        if self.fires.list.len() >= self.max_fires || self.fires.burning.contains(&(id, p)) {
            return false;
        }
        let Some(b) = self.body(id) else { return false };
        let Some(mat) = self.palette.get(b.volume.get(p)) else { return false };
        let f = mat.flammability();
        if f <= 0.0 {
            return false;
        }
        let at = b.voxel_to_world(p.as_vec3() + 0.5, self.voxel_size());
        if self.in_water(at) {
            return false;
        }
        let life = (3.0 + 4.0 * noise(p * 3 + IVec3::splat(self.steps as i32))) / f.max(0.3);
        self.fires.burning.insert((id, p));
        self.fires.list.push(Flame { body: id, voxel: p, age: 0.0, life });
        true
    }

    /// Runs in `step`: burns, spreads, smokes and lights.
    pub(crate) fn update_fires(&mut self, dt: f32) {
        if self.fires.list.is_empty() {
            return;
        }
        self.fires.carry += dt;
        if self.fires.carry < 1.0 / FIRE_HZ {
            return;
        }
        let tick = self.fires.carry;
        self.fires.carry = 0.0;
        self.fires.tick = self.fires.tick.wrapping_add(1);
        let vs = self.voxel_size();
        let seed = self.fires.tick as i32;
        let mut burnt_out: HashMap<BodyId, Vec<IVec3>> = HashMap::new();
        let mut spread: Vec<(BodyId, IVec3)> = Vec::new();
        let mut reach: Vec<Vec3> = Vec::new();
        let mut scorch: Vec<(BodyId, IVec3)> = Vec::new();
        let mut alive = Vec::with_capacity(self.fires.list.len());
        let mut glow: HashMap<IVec3, (Vec3, f32)> = HashMap::new();
        let flames = std::mem::take(&mut self.fires.list);
        let total = flames.len().max(1) as f32;
        for mut f in flames {
            let Some(b) = self.body(f.body) else { continue };
            let m = b.volume.get(f.voxel);
            let at = b.voxel_to_world(f.voxel.as_vec3() + 0.5, vs);
            if m == 0 || self.in_water(at) {
                self.fires.burning.remove(&(f.body, f.voxel));
                continue;
            }
            f.age += tick;
            let heat = (f.age / f.life * 3.0).min(1.0) * (1.0 - ((f.age / f.life - 0.8) * 5.0).clamp(0.0, 1.0) * 0.6);
            // Flames and smoke, thinned out when many voxels burn at once.
            let r = noise(f.voxel * 5 + IVec3::splat(seed));
            let chance = (24.0 / total).min(0.8);
            if r < chance * heat {
                self.particles.emit_scaled(Preset::Fire, at + Vec3::Y * vs, Vec3::Y, 1, 0.5 + heat * 0.4);
            }
            if r > 1.0 - chance * 0.12 * heat {
                self.particles.emit_scaled(Preset::Smoke, at + Vec3::Y * vs * 3.0, Vec3::Y, 1, 0.7);
            }
            // Light: one per 2 m cell, as bright as the fire in it.
            let cell = (at / 2.0).floor().as_ivec3();
            let e = glow.entry(cell).or_insert((Vec3::ZERO, 0.0));
            e.0 += at * heat;
            e.1 += heat;
            // Spread, mostly upwards and with the wind.
            let flam = self.palette.get(m).map_or(0.0, |mat| mat.flammability());
            let tries = if noise(f.voxel * 11 + IVec3::splat(seed * 3)) < 0.18 * heat * flam * self.fire_spread { 1 } else { 0 };
            for t in 0..tries {
                let h = |k: i32| noise(f.voxel * (17 + k) + IVec3::splat(seed * 7 + t));
                let mut d = IVec3::new((h(1) * 3.0) as i32 - 1, (h(2) * 3.0) as i32 - 1, (h(3) * 3.0) as i32 - 1);
                if h(4) < 0.45 {
                    d.y = 1;
                }
                spread.push((f.body, f.voxel + d));
                // Jump to other bodies nearby (a plank resting on a burning beam).
                let wind = self.particles.wind * 0.08;
                reach.push(at + (Vec3::new(h(5), h(6), h(7)) - 0.5) * vs * 4.0 + Vec3::Y * vs * 1.5 + wind);
            }
            if f.age > f.life * 0.5 && noise(f.voxel * 23 + IVec3::splat(seed)) < 0.3 {
                scorch.push((f.body, f.voxel));
            }
            if f.age >= f.life {
                self.fires.burning.remove(&(f.body, f.voxel));
                burnt_out.entry(f.body).or_default().push(f.voxel);
                continue;
            }
            alive.push(f);
        }
        self.fires.list = alive;

        // Blacken voxels that have burnt for a while.
        for (id, p) in scorch {
            let m = self.body(id).map_or(0, |b| b.volume.get(p));
            if m == 0 {
                continue;
            }
            let dark = self.burnt(m);
            if let Some(b) = self.bodies_get_mut(id) {
                b.volume.set(p, dark);
                b.revision += 1;
                b.dirty.push((p, p));
            }
        }
        for (id, p) in spread {
            let exposed = self.body(id).is_some_and(|b| b.volume.get(p) != 0 && [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z].iter().any(|&n| b.volume.get(p + n) == 0));
            if exposed {
                self.start_flame(id, p);
            }
        }
        for at in reach {
            if let Some((id, _)) = self.material_at(at) {
                let p = self.body(id).map(|b| b.world_to_voxel(at, vs).floor().as_ivec3());
                if let Some(p) = p {
                    self.start_flame(id, p);
                }
            }
        }
        // Burnt-out voxels turn to ash: removed, so structures weaken and fall.
        for (id, voxels) in burnt_out {
            let res = self.remove_voxels(id, &voxels);
            if res.removed > 0 {
                if let Some(b) = self.body(id) {
                    let at = b.voxel_to_world(voxels[0].as_vec3() + 0.5, vs);
                    self.particles.spawn(Particle { pos: at, vel: Vec3::Y * 0.4, age: 0.0, life: 2.5, size: vs * 1.5, grow: 0.3, color: Vec3::splat(0.05), opacity: 0.9, glow: 0.0, gravity: 1.5, drag: 1.0, look: crate::particles::Look::Chip, bounce: true, seed: 0.5 });
                }
            }
        }
        // Lights for the biggest fires.
        let mut cells: Vec<(Vec3, f32)> = glow.into_values().filter(|(_, h)| *h > 0.0).map(|(sum, h)| (sum / h, h)).collect();
        cells.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (i, (pos, h)) in cells.into_iter().take(8).enumerate() {
            let flicker = 0.75 + 0.5 * noise(IVec3::new(i as i32, seed, 7));
            let light = Light { volumetric: 0.6, ..Light::point(pos + Vec3::Y * 0.3, "#ff9a4a", (1.5 + h.sqrt() * 2.5) * flicker, (2.5 + h.sqrt() * 1.2).min(12.0)) };
            self.flash_light(light, 1.5 / FIRE_HZ);
        }
    }
}
