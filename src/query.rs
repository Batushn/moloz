//! Finding things in the world: tags on bodies, filtered rays and sphere casts, overlap
//! queries, and per-body helpers (bounds, velocity, damage, teleporting, layers).
//!
//! ```ignore
//! world.set_tag(door, "door", "");
//! world.set_tag(target, "health", "30");
//! let q = Query::new().require("target").reject(me);
//! if let Some(hit) = world.raycast_with(eye, dir, 100.0, &q) { /* ... */ }
//! for id in world.bodies_in_sphere(p, 3.0, &Query::new().only_dynamic()) { /* ... */ }
//! ```

use crate::physics::SweepHit;
use crate::world::{Body, BodyId, RayHit, World};
use glam::{Quat, Vec3};

/// A filter for world queries. `Query::new()` accepts every body with physics (no ghosts);
/// each call narrows it.
#[derive(Clone, Debug)]
pub struct Query {
    require: Vec<String>,
    exclude: Vec<String>,
    reject: Vec<BodyId>,
    statics: bool,
    dynamics: bool,
    ghosts: bool,
    layers: u32,
}

impl Default for Query {
    fn default() -> Self {
        Self::new()
    }
}

impl Query {
    pub fn new() -> Self {
        Self { require: Vec::new(), exclude: Vec::new(), reject: Vec::new(), statics: true, dynamics: true, ghosts: false, layers: u32::MAX }
    }

    /// Only bodies that have this tag.
    pub fn require(mut self, tag: &str) -> Self {
        self.require.push(tag.into());
        self
    }

    /// Skip bodies that have this tag.
    pub fn exclude(mut self, tag: &str) -> Self {
        self.exclude.push(tag.into());
        self
    }

    /// Skip this body (the shooter, the held object, …).
    pub fn reject(mut self, id: BodyId) -> Self {
        self.reject.push(id);
        self
    }

    pub fn reject_all(mut self, ids: &[BodyId]) -> Self {
        self.reject.extend_from_slice(ids);
        self
    }

    pub fn only_dynamic(mut self) -> Self {
        self.statics = false;
        self
    }

    pub fn only_static(mut self) -> Self {
        self.dynamics = false;
        self
    }

    /// Also hit hittable ghosts (characters' looks, held items). Rays only; physics-based
    /// queries never see ghosts.
    pub fn with_ghosts(mut self) -> Self {
        self.ghosts = true;
        self
    }

    /// Only bodies on at least one of these collision layers (bits).
    pub fn layers(mut self, layers: u32) -> Self {
        self.layers = layers;
        self
    }

    /// True if the query accepts this body.
    pub fn accepts(&self, id: BodyId, b: &Body) -> bool {
        if b.phys_handle().is_none() && !self.ghosts {
            return false;
        }
        if b.phys_handle().is_some() && ((b.dynamic && !self.dynamics) || (!b.dynamic && !self.statics) || b.layers & self.layers == 0) {
            return false;
        }
        !self.reject.contains(&id) && self.require.iter().all(|t| b.tags.contains_key(t)) && !self.exclude.iter().any(|t| b.tags.contains_key(t))
    }
}

/// A hit from [`World::spherecast`].
#[derive(Clone, Copy, Debug)]
pub struct SphereHit {
    pub body: BodyId,
    /// Where the sphere touched the body.
    pub pos: Vec3,
    pub normal: Vec3,
    /// How far the sphere's centre travelled.
    pub distance: f32,
}

impl World {
    // ---- Tags -------------------------------------------------------------------------

    /// Labels a body. Use `""` as the value for a plain flag.
    pub fn set_tag(&mut self, id: BodyId, tag: &str, value: &str) {
        if let Some(b) = self.bodies_get_mut(id) {
            b.tags.insert(tag.into(), value.into());
        }
    }

    pub fn remove_tag(&mut self, id: BodyId, tag: &str) {
        if let Some(b) = self.bodies_get_mut(id) {
            b.tags.remove(tag);
        }
    }

    pub fn has_tag(&self, id: BodyId, tag: &str) -> bool {
        self.body(id).is_some_and(|b| b.tags.contains_key(tag))
    }

    /// The tag's value (`Some("")` for a plain flag), or `None` without the tag.
    pub fn tag(&self, id: BodyId, tag: &str) -> Option<&str> {
        self.body(id).and_then(|b| b.tags.get(tag)).map(String::as_str)
    }

    /// Every body with this tag, oldest first.
    pub fn tagged(&self, tag: &str) -> Vec<BodyId> {
        self.bodies().filter(|(_, b)| b.tags.contains_key(tag)).map(|(id, _)| id).collect()
    }

    pub fn first_tagged(&self, tag: &str) -> Option<BodyId> {
        self.bodies().find(|(_, b)| b.tags.contains_key(tag)).map(|(id, _)| id)
    }

    // ---- Queries ----------------------------------------------------------------------

    /// Nearest voxel along a ray among the bodies `q` accepts. Exact (walks the voxels).
    pub fn raycast_with(&self, origin: Vec3, dir: Vec3, max_distance: f32, q: &Query) -> Option<RayHit> {
        let dir = dir.normalize_or_zero();
        let vs = self.voxel_size();
        let mut best: Option<RayHit> = None;
        for (id, body) in self.bodies() {
            if !body.hittable || !q.accepts(id, body) {
                continue;
            }
            let limit = best.map_or(max_distance, |h| h.distance);
            let inv = body.rot.inverse();
            let o = inv * (origin - body.pos) / vs;
            let d = inv * dir;
            if let Some((voxel, t, n)) = body.volume.raycast(o, d, limit / vs) {
                let distance = t * vs;
                if distance < limit {
                    best = Some(RayHit { body: id, voxel, pos: origin + dir * distance, normal: body.rot * n.as_vec3(), distance, material: body.volume.get(voxel) });
                }
            }
        }
        best
    }

    /// Moves a sphere along a ray and returns the first body it touches: a "thick" ray for
    /// melee swings, big projectiles, or checking whether something fits through a gap.
    /// Uses physics colliders, so ghosts are never hit and bodies added since the last step
    /// are not seen yet.
    pub fn spherecast(&self, origin: Vec3, dir: Vec3, max_distance: f32, radius: f32, q: &Query) -> Option<SphereHit> {
        let accept = |user: u32| self.body(user).is_some_and(|b| q.accepts(user, b));
        let SweepHit { user, point, normal, distance } = self.physics.sweep_sphere(origin, dir, max_distance, radius, &accept)?;
        Some(SphereHit { body: user, pos: point, normal, distance })
    }

    /// The closest point on any accepted body within `max_distance` of `point`.
    pub fn closest_point(&self, point: Vec3, max_distance: f32, q: &Query) -> Option<(BodyId, Vec3)> {
        let accept = |user: u32| self.body(user).is_some_and(|b| q.accepts(user, b));
        self.physics.closest_point(point, max_distance, &accept)
    }

    /// Bodies whose voxels overlap a sphere.
    pub fn bodies_in_sphere(&self, centre: Vec3, radius: f32, q: &Query) -> Vec<BodyId> {
        let accept = |user: u32| self.body(user).is_some_and(|b| q.accepts(user, b));
        let mut ids = self.physics.overlap_sphere(centre, radius, &accept);
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Bodies whose voxels overlap an axis-aligned box.
    pub fn bodies_in_box(&self, lo: Vec3, hi: Vec3, q: &Query) -> Vec<BodyId> {
        let accept = |user: u32| self.body(user).is_some_and(|b| q.accepts(user, b));
        let mut ids = self.physics.overlap_box(lo, hi, &accept);
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// The material of the voxel at a world point, and the body it belongs to.
    pub fn material_at(&self, p: Vec3) -> Option<(BodyId, u8)> {
        let vs = self.voxel_size();
        self.bodies().filter(|(_, b)| b.phys_handle().is_some()).find_map(|(id, b)| {
            let v = b.world_to_voxel(p, vs).floor().as_ivec3();
            let m = b.volume.get(v);
            (m != 0).then_some((id, m))
        })
    }

    // ---- Per-body helpers -------------------------------------------------------------

    /// World-space axis-aligned box around a body.
    pub fn bounds(&self, id: BodyId) -> Option<(Vec3, Vec3)> {
        self.body(id).map(|b| self.world_box(b))
    }

    /// Centre of mass in world space (the middle of the box for static bodies and ghosts).
    pub fn centre_of_mass(&self, id: BodyId) -> Option<Vec3> {
        let b = self.body(id)?;
        match b.phys_handle() {
            Some(h) if b.dynamic => Some(self.physics.centre_of_mass(h)),
            _ => {
                let (lo, hi) = self.world_box(b);
                Some((lo + hi) * 0.5)
            }
        }
    }

    /// (linear, angular) velocity. Zero for static bodies and ghosts.
    pub fn velocity(&self, id: BodyId) -> (Vec3, Vec3) {
        self.body(id).filter(|b| b.dynamic).and_then(|b| b.phys_handle()).map_or((Vec3::ZERO, Vec3::ZERO), |h| self.physics.velocity(h))
    }

    /// Velocity of the body's material at a world point (includes its spin).
    pub fn velocity_at(&self, id: BodyId, point: Vec3) -> Vec3 {
        self.body(id).filter(|b| b.dynamic).and_then(|b| b.phys_handle()).map_or(Vec3::ZERO, |h| self.physics.velocity_at(h, point))
    }

    /// Number of solid voxels left.
    pub fn voxel_count(&self, id: BodyId) -> usize {
        self.body(id).map_or(0, |b| b.voxels)
    }

    /// How much of the body has been destroyed, 0 (intact) to 1 (gone). Pieces that broke
    /// off count as destroyed.
    pub fn damage(&self, id: BodyId) -> f32 {
        self.body(id).map_or(1.0, |b| 1.0 - b.voxels as f32 / b.original_voxels.max(1) as f32)
    }

    /// Teleports a body with physics (dynamic or static) or moves a ghost.
    pub fn set_transform(&mut self, id: BodyId, pos: Vec3, rot: Quat) {
        let Some(b) = self.body(id) else { return };
        let Some(h) = b.phys_handle() else {
            self.set_pose(id, pos, rot);
            return;
        };
        let dynamic = b.dynamic;
        if !dynamic {
            let old = self.world_box(b);
            self.static_dirty_push(old);
        }
        self.physics.set_pose(h, pos, rot);
        let b = self.bodies_get_mut(id).expect("checked above");
        b.pos = pos;
        b.rot = rot;
        b.moved = true;
        b.revision += 1;
        if !dynamic {
            let new = self.world_box(self.body(id).expect("exists"));
            self.static_dirty_push(new);
            self.unsettled.push(id);
        }
    }

    /// Makes a static body dynamic (it falls) or freezes a dynamic one where it is.
    pub fn set_dynamic(&mut self, id: BodyId, dynamic: bool) {
        let Some(b) = self.body(id) else { return };
        if b.phys_handle().is_none() || b.dynamic == dynamic {
            return;
        }
        if dynamic {
            self.make_dynamic(id);
            return;
        }
        let mut body = self.bodies_remove(id).expect("checked above");
        if let Some(h) = body.phys.take() {
            self.physics.remove(h);
        }
        let vs = self.voxel_size();
        body.phys = Some(self.physics.add(&body.volume, vs, body.pos, body.rot, false, body.stats.density, Self::body_surface(&body, id)));
        body.dynamic = false;
        body.moved = true;
        body.revision += 1;
        let bx = self.world_box(&body);
        self.static_dirty_push(bx);
        self.bodies_insert(id, body);
    }

    /// Collision layers: the body is on `layers` (bits) and collides with bodies on `mask`.
    /// Two bodies touch only when each is on a layer the other collides with. Default: on
    /// layer 1, colliding with everything.
    pub fn set_layers(&mut self, id: BodyId, layers: u32, mask: u32) {
        let Some(b) = self.bodies_get_mut(id) else { return };
        b.layers = layers;
        b.mask = mask;
        if let Some(h) = b.phys_handle() {
            self.physics.set_layers(h, layers, mask);
        }
    }

    /// 1 = normal gravity, 0 = floats, negative = falls up.
    pub fn set_gravity_scale(&mut self, id: BodyId, scale: f32) {
        if let Some(h) = self.body(id).filter(|b| b.dynamic).and_then(|b| b.phys_handle()) {
            self.physics.set_gravity_scale(h, scale);
        }
    }

    /// Drag: how much linear and angular speed it loses per second (0 = none).
    pub fn set_damping(&mut self, id: BodyId, linear: f32, angular: f32) {
        if let Some(h) = self.body(id).filter(|b| b.dynamic).and_then(|b| b.phys_handle()) {
            self.physics.set_damping(h, linear, angular);
        }
    }

    /// Pulls a point of a dynamic body (given in world space at the body's current pose)
    /// towards `target`, like a hand holding it: its velocity is steered so the point gets
    /// there, at most `max_speed` m/s and changing by at most `max_accel` m/s² this step.
    /// Spin is damped. Call every frame while holding.
    pub fn drive_to(&mut self, id: BodyId, point: Vec3, target: Vec3, max_speed: f32, max_accel: f32, dt: f32) {
        let Some(h) = self.body(id).filter(|b| b.dynamic).and_then(|b| b.phys_handle()) else { return };
        let (lin, ang) = self.physics.velocity(h);
        let want = ((target - point) * 12.0).clamp_length_max(max_speed);
        let lin = lin + (want - lin).clamp_length_max(max_accel * dt.max(1e-4));
        self.physics.set_velocity(h, lin, ang * (-dt * 8.0).exp());
    }
}
