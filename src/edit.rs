//! Changing voxels directly: add or remove single voxels, paint surfaces, and punch holes
//! that go further through soft materials than hard ones.
//!
//! ```ignore
//! world.make_hole(hit.pos, 0.6, 0.35, 0.15);          // wood, then brick, then steel
//! world.paint(hit.pos, 0.4, "#d6402f", 0.6);           // spray paint
//! world.set_voxels(id, &[(IVec3::new(3, 0, 2), brick)]); // build
//! ```

use crate::world::{noise, BodyId, CarveResult, World};
use glam::{IVec3, Vec3};

/// Material strength classes for `World::make_hole`: up to this `strength` a material is
/// soft (glass, wood, plaster, dirt), medium (brick, concrete, weak metal), hard (steel,
/// hard stone). Stronger than `HOLE_HARD` never breaks.
pub const HOLE_SOFT: f32 = 1.25;
pub const HOLE_MEDIUM: f32 = 2.6;
pub const HOLE_HARD: f32 = 5.0;

impl World {
    /// Punches a hole with three reaches: `soft` metres into soft materials, `medium` into
    /// medium ones and `hard` into hard ones (see `HOLE_SOFT`…). A bullet might be
    /// `(0.2, 0.1, 0.0)`, a sledgehammer `(0.5, 0.3, 0.1)`, a charge `(1.5, 1.0, 0.6)`.
    pub fn make_hole(&mut self, center: Vec3, soft: f32, medium: f32, hard: f32) -> CarveResult {
        let mut total = CarveResult::default();
        for (r, power) in [(soft, HOLE_SOFT), (medium.min(soft), HOLE_MEDIUM), (hard.min(medium).min(soft), HOLE_HARD)] {
            if r <= 0.0 {
                continue;
            }
            let res = self.carve_sphere(center, r, power);
            total.removed += res.removed;
            total.new_bodies.extend(res.new_bodies);
            total.resisted = res.resisted;
            if total.by_material.is_empty() {
                total.by_material = res.by_material;
            } else if !res.by_material.is_empty() {
                for (a, b) in total.by_material.iter_mut().zip(res.by_material) {
                    *a += b;
                }
            }
        }
        total
    }

    /// Removes the listed voxels (local grid coordinates) from a body, with all the usual
    /// consequences: loose pieces fall, structures re-check.
    pub fn remove_voxels(&mut self, id: BodyId, voxels: &[IVec3]) -> CarveResult {
        let mut result = CarveResult::default();
        let Some(body) = self.bodies_get_mut(id) else { return result };
        if body.phys_handle().is_none() {
            return result;
        }
        let mut removed = Vec::with_capacity(voxels.len());
        for &p in voxels {
            if body.volume.get(p) != 0 {
                body.volume.set(p, 0);
                removed.push(p);
            }
        }
        if removed.is_empty() {
            return result;
        }
        result.removed = removed.len();
        self.after_edit(id, &removed, &mut result.new_bodies);
        result
    }

    /// Sets voxels of a body (local grid coordinates; material 0 removes). Voxels outside
    /// the body's grid grow it (which drops its joints). Use for building, repairing and
    /// recolouring.
    pub fn set_voxels(&mut self, id: BodyId, voxels: &[(IVec3, u8)]) {
        let Some(body) = self.body(id) else { return };
        if body.phys_handle().is_none() {
            return;
        }
        // Grow first if anything lands outside.
        let size = body.volume.size().as_ivec3();
        let (mut lo, mut hi) = (IVec3::ZERO, size - 1);
        for &(p, m) in voxels {
            if m != 0 {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        let shift = (-lo).max(IVec3::ZERO);
        if lo.cmplt(IVec3::ZERO).any() || hi.cmpge(size).any() {
            self.grow_body(id, shift, (hi - size + 1).max(IVec3::ZERO));
        }
        let Some(body) = self.bodies_get_mut(id) else { return };
        let (mut added, mut removed) = (Vec::new(), Vec::new());
        let (mut dlo, mut dhi) = (IVec3::MAX, IVec3::MIN);
        for &(p, m) in voxels {
            let p = p + shift;
            let old = body.volume.get(p);
            if !body.volume.in_bounds(p) || old == m {
                continue;
            }
            if m == 0 {
                removed.push(p);
                continue;
            }
            body.volume.set(p, m);
            if old == 0 {
                added.push(p);
            }
            dlo = dlo.min(p);
            dhi = dhi.max(p);
        }
        if dlo.cmple(dhi).all() {
            body.revision += 1;
            body.dirty.push((dlo, dhi));
            body.voxels += added.len();
            body.voxel_sum += crate::world::sum_of(&added);
            body.moved = true;
            let (dynamic, phys) = (body.dynamic, body.phys_handle());
            let stats = self.stats_of(&self.body(id).expect("exists").volume);
            let vs = self.voxel_size();
            let body = self.bodies_get_mut(id).expect("exists");
            body.stats = stats;
            if let Some(mut h) = phys {
                if dynamic {
                    let surface = Self::body_surface(body, id);
                    let volume = body.volume.clone();
                    self.physics.rebuild(&mut h, &volume, vs, stats.density, surface);
                    self.bodies_get_mut(id).expect("exists").phys = Some(h);
                } else {
                    self.physics.add_voxels(h, &added);
                    let b = self.body(id).expect("exists");
                    let (a, c) = (b.voxel_to_world(dlo.as_vec3(), vs), b.voxel_to_world((dhi + 1).as_vec3(), vs));
                    self.static_dirty_push((a.min(c), a.max(c)));
                    self.unsettled.push(id);
                }
            }
        }
        if !removed.is_empty() {
            let mut news = Vec::new();
            for &p in &removed {
                if let Some(b) = self.bodies_get_mut(id) {
                    b.volume.set(p, 0);
                }
            }
            self.after_edit(id, &removed, &mut news);
        }
    }

    /// Paints exposed voxels inside a sphere: blends their colour towards `color` by `alpha`
    /// (1 = cover), each voxel with chance `probability` (spray). The material stays the
    /// same otherwise. Returns how many voxels changed. Each distinct colour costs a palette
    /// entry; when the palette is nearly full the closest existing shade is reused.
    pub fn paint(&mut self, center: Vec3, radius: f32, color: &str, alpha: f32, probability: f32) -> usize {
        let Some(paint) = crate::material::parse_hex(color) else { return 0 };
        let vs = self.voxel_size();
        let r = radius / vs;
        let seed = self.steps as i32;
        let mut changes: Vec<(BodyId, Vec<(IVec3, u8)>)> = Vec::new();
        for (id, body) in self.bodies().filter(|(_, b)| b.phys_handle().is_some()) {
            let c = body.world_to_voxel(center, vs);
            let size = body.volume.size().as_ivec3();
            let lo = (c - r).floor().as_ivec3().max(IVec3::ZERO);
            let hi = (c + r).ceil().as_ivec3().min(size - 1);
            if lo.cmpgt(hi).any() {
                continue;
            }
            let mut list = Vec::new();
            for z in lo.z..=hi.z {
                for y in lo.y..=hi.y {
                    for x in lo.x..=hi.x {
                        let p = IVec3::new(x, y, z);
                        let m = body.volume.get(p);
                        if m == 0 || (p.as_vec3() + 0.5).distance(c) > r {
                            continue;
                        }
                        let exposed = [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z].iter().any(|&n| body.volume.get(p + n) == 0);
                        if exposed && noise(p + IVec3::new(seed, seed * 7, seed * 13)) < probability {
                            list.push((p, m));
                        }
                    }
                }
            }
            if !list.is_empty() {
                changes.push((id, list));
            }
        }
        let mut twins = std::collections::HashMap::new();
        let mut count = 0;
        for (id, list) in changes {
            let mut mapped: Vec<(IVec3, u8)> = Vec::with_capacity(list.len());
            for (p, m) in list {
                let to = match twins.get(&m) {
                    Some(&t) => t,
                    None => {
                        let t = self.painted(m, paint, alpha);
                        twins.insert(m, t);
                        t
                    }
                };
                if to != m {
                    mapped.push((p, to));
                }
            }
            count += mapped.len();
            let Some(body) = self.bodies_get_mut(id) else { continue };
            let (mut lo, mut hi) = (IVec3::MAX, IVec3::MIN);
            for (p, m) in mapped {
                body.volume.set(p, m);
                lo = lo.min(p);
                hi = hi.max(p);
            }
            if lo.cmple(hi).all() {
                body.revision += 1;
                body.dirty.push((lo, hi));
            }
        }
        count
    }

    /// The twin of material `id` with its colour blended towards `paint`.
    fn painted(&mut self, id: u8, paint: [u8; 3], alpha: f32) -> u8 {
        let Some(m) = self.palette.get(id).cloned() else { return id };
        if m.emissive > 0.0 {
            return id;
        }
        let base = m.name.split('@').next().unwrap_or(&m.name).to_string();
        let old = m.rgb8();
        let a = alpha.clamp(0.0, 1.0);
        // Quantised so repeated spraying converges on a few shades instead of filling the palette.
        let mix = |o: u8, p: u8| (((o as f32 * (1.0 - a) + p as f32 * a) / 17.0).round() * 17.0).clamp(0.0, 255.0) as u8;
        let rgb = [mix(old[0], paint[0]), mix(old[1], paint[1]), mix(old[2], paint[2])];
        let hex = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
        let name = format!("{base}@{}", &hex[1..]);
        if let Some(found) = self.palette.find(&name) {
            return found;
        }
        if self.palette.materials().len() >= 250 {
            // Nearly full: reuse the closest shade of the same base material.
            let dist = |c: [u8; 3]| (0..3).map(|i| (c[i] as i32 - rgb[i] as i32).pow(2)).sum::<i32>();
            return self
                .palette
                .materials()
                .iter()
                .enumerate()
                .filter(|(_, x)| x.name.split('@').next() == Some(base.as_str()))
                .min_by_key(|(_, x)| dist(x.rgb8()))
                .map_or(id, |(i, _)| i as u8 + 1);
        }
        self.palette.add(crate::material::Material { name, color: hex, ..m })
    }
}
