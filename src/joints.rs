//! Joints between bodies (hinges, sliders, ball joints, welds) with limits, motors and a
//! breaking force, and ropes made of short jointed segments.
//!
//! ```ignore
//! // A door on a wall: turns around a vertical axis, opens 0..110°, breaks off at 20 kN.
//! let j = world.add_joint(door, Some(wall), JointSpec::new(JointKind::Hinge, hinge_pos)
//!     .axis(Vec3::Y).limits(0.0, 110f32.to_radians())).unwrap();
//! world.set_joint_break_force(j, 20_000.0);
//! world.set_joint_motor(j, 1.5, 200.0);          // swing it open
//! // A lamp hanging from the ceiling:
//! world.add_rope(Some(ceiling), top, Some(lamp), lamp_top, RopeSpec::new(rope_material));
//! ```

use crate::events::Event;
use crate::physics::{JointHandle, JointKind, JointSpec};
use crate::volume::Volume;
use crate::world::{BodyId, World};
use glam::{Quat, UVec3, Vec3};

pub type JointId = u32;
pub type RopeId = u32;

/// Collision layer of rope segments: they do not collide with each other.
const ROPE_LAYER: u32 = 1 << 30;

pub(crate) struct JointInfo {
    pub(crate) a: BodyId,
    pub(crate) b: Option<BodyId>,
    pub(crate) handle: JointHandle,
    kind: JointKind,
    limits: Option<[f32; 2]>,
    /// Newtons; the joint tears apart above this. Infinite = never.
    break_force: f32,
}

pub(crate) struct Rope {
    segments: Vec<BodyId>,
    joints: Vec<JointId>,
}

/// How to make a rope (see `World::add_rope`).
#[derive(Clone, Copy, Debug)]
pub struct RopeSpec {
    /// Material of the segments (its colour and density are used).
    pub material: u8,
    /// Extra length over the straight distance, as a fraction (0.1 = 10% longer, sags).
    pub slack: f32,
    /// Length of one segment in metres. Shorter = smoother, costs more bodies.
    pub segment: f32,
    /// Force in newtons that tears the rope. Infinite = unbreakable (it can still be cut).
    pub strength: f32,
}

impl RopeSpec {
    pub fn new(material: u8) -> Self {
        Self { material, slack: 0.05, segment: 0.3, strength: f32::INFINITY }
    }

    pub fn slack(mut self, slack: f32) -> Self {
        self.slack = slack.max(0.0);
        self
    }

    pub fn segment(mut self, length: f32) -> Self {
        self.segment = length.max(0.05);
        self
    }

    pub fn strength(mut self, newtons: f32) -> Self {
        self.strength = newtons;
        self
    }
}

impl World {
    /// Joins dynamic body `a` to `b` (static or dynamic), or to the fixed world when `b` is
    /// `None`. Returns `None` if `a` is not a dynamic body with physics or `b` has none.
    pub fn add_joint(&mut self, a: BodyId, b: Option<BodyId>, spec: JointSpec) -> Option<JointId> {
        let ha = self.body(a).filter(|x| x.dynamic).and_then(|x| x.phys_handle())?;
        let hb = match b {
            Some(b) => Some(self.body(b).and_then(|x| x.phys_handle())?),
            None => None,
        };
        let handle = self.physics.add_joint(ha, hb, spec);
        let id = self.next_joint;
        self.next_joint += 1;
        self.joints.insert(id, JointInfo { a, b, handle, kind: spec.kind, limits: spec.limits, break_force: f32::INFINITY });
        Some(id)
    }

    /// The joint tears apart when it carries more than `newtons`.
    pub fn set_joint_break_force(&mut self, j: JointId, newtons: f32) {
        if let Some(info) = self.joints.get_mut(&j) {
            info.break_force = newtons;
        }
    }

    /// Hinge or slider motor: drive at `velocity` (rad/s or m/s) with at most `max_force`
    /// (N·m or N). `max_force` 0 turns it off.
    pub fn set_joint_motor(&mut self, j: JointId, velocity: f32, max_force: f32) {
        if let Some(info) = self.joints.get(&j) {
            self.physics.set_joint_motor(info.handle, velocity, max_force);
            self.wake_joint(j);
        }
    }

    /// Hinge or slider servo: pull towards `target` (radians or metres) like a spring of
    /// `stiffness`, with at most `max_force`.
    pub fn set_joint_target(&mut self, j: JointId, target: f32, stiffness: f32, max_force: f32) {
        if let Some(info) = self.joints.get(&j) {
            self.physics.set_joint_target(info.handle, target, stiffness, max_force);
            self.wake_joint(j);
        }
    }

    fn wake_joint(&mut self, j: JointId) {
        if let Some(h) = self.joints.get(&j).and_then(|info| self.body(info.a)).and_then(|b| b.phys_handle()) {
            self.physics.wake(h);
        }
    }

    /// Hinge angle (radians) or slider offset (metres) since the joint was made.
    pub fn joint_movement(&self, j: JointId) -> f32 {
        self.joints.get(&j).map_or(0.0, |info| self.physics.joint_movement(info.handle))
    }

    pub fn joint_limits(&self, j: JointId) -> Option<[f32; 2]> {
        self.joints.get(&j).and_then(|info| info.limits)
    }

    pub fn joint_kind(&self, j: JointId) -> Option<JointKind> {
        self.joints.get(&j).map(|info| info.kind)
    }

    /// The two bodies (`None` = the world).
    pub fn joint_bodies(&self, j: JointId) -> Option<(BodyId, Option<BodyId>)> {
        self.joints.get(&j).map(|info| (info.a, info.b))
    }

    /// Force the joint carried in the last step (N).
    pub fn joint_force(&self, j: JointId) -> f32 {
        self.joints.get(&j).map_or(0.0, |info| self.physics.joint_force(info.handle, crate::app::FIXED_STEP))
    }

    /// False once the joint broke or was removed.
    pub fn joint_exists(&self, j: JointId) -> bool {
        self.joints.contains_key(&j)
    }

    pub fn remove_joint(&mut self, j: JointId) {
        if let Some(info) = self.joints.remove(&j) {
            self.physics.remove_joint(info.handle);
        }
    }

    /// Every joint touching a body.
    pub fn joints_of(&self, id: BodyId) -> Vec<JointId> {
        self.joints.iter().filter(|(_, i)| i.a == id || i.b == Some(id)).map(|(&j, _)| j).collect()
    }

    /// All dynamic bodies connected to `id` through joints, including itself.
    pub fn jointed_bodies(&self, id: BodyId) -> Vec<BodyId> {
        let mut seen = vec![id];
        let mut i = 0;
        while i < seen.len() {
            let cur = seen[i];
            for info in self.joints.values() {
                let other = if info.a == cur { info.b } else if info.b == Some(cur) { Some(info.a) } else { None };
                if let Some(o) = other.filter(|o| !seen.contains(o) && self.body(*o).is_some_and(|b| b.dynamic)) {
                    seen.push(o);
                }
            }
            i += 1;
        }
        seen
    }

    /// Breaks overloaded joints and forgets joints whose bodies are gone. Runs in `step`.
    pub(crate) fn update_joints(&mut self) {
        let mut broken = Vec::new();
        for (&j, info) in &self.joints {
            let gone = !self.physics.has_joint(info.handle) || self.body(info.a).is_none() || info.b.is_some_and(|b| self.body(b).is_none());
            let torn = info.break_force.is_finite() && self.physics.joint_force(info.handle, crate::app::FIXED_STEP) > info.break_force;
            if gone || torn {
                broken.push(j);
            }
        }
        for j in broken {
            self.remove_joint(j);
            self.post(Event::JointBroke { joint: j });
        }
        let dead: Vec<RopeId> = self.ropes.iter().filter(|(_, r)| !r.segments.iter().any(|s| self.bodies_has(*s))).map(|(&id, _)| id).collect();
        for r in dead {
            self.ropes.remove(&r);
        }
    }

    fn bodies_has(&self, id: BodyId) -> bool {
        self.body(id).is_some()
    }

    // ---- Ropes ------------------------------------------------------------------------

    /// A rope from `pa` (on body `a`, or fixed in the world) to `pb` (on `b`, or fixed),
    /// made of short dynamic segments joined by ball joints. Shooting or carving a segment
    /// cuts it; `RopeSpec::strength` makes it snap under load.
    pub fn add_rope(&mut self, a: Option<BodyId>, pa: Vec3, b: Option<BodyId>, pb: Vec3, spec: RopeSpec) -> Option<RopeId> {
        let vs = self.voxel_size();
        let straight = pa.distance(pb);
        if straight < 1e-3 {
            return None;
        }
        let length = straight * (1.0 + spec.slack);
        let n = (length / spec.segment).ceil().max(1.0) as usize;
        let points = sag_curve(pa, pb, length, n);
        let mut segments = Vec::with_capacity(n);
        for w in points.windows(2) {
            let dir = (w[1] - w[0]).normalize_or(Vec3::NEG_Y);
            let k = ((w[1] - w[0]).length() / vs).round().max(1.0) as u32;
            let mut v = Volume::new(UVec3::new(1, 1, k));
            v.fill_box(glam::IVec3::ZERO, glam::IVec3::new(0, 0, k as i32 - 1), spec.material);
            let rot = Quat::from_rotation_arc(Vec3::Z, dir);
            let pos = w[0] - rot * Vec3::new(0.5 * vs, 0.5 * vs, 0.0);
            let id = self.add_body("rope", v, pos, rot, true)?;
            self.set_layers(id, ROPE_LAYER, !ROPE_LAYER);
            self.set_damping(id, 0.3, 0.6);
            segments.push(id);
        }
        let rope_id = self.next_rope;
        self.next_rope += 1;
        for &s in &segments {
            self.set_tag(s, "rope", &rope_id.to_string());
        }
        let mut joints = Vec::new();
        let ball = |at: Vec3| JointSpec::new(JointKind::Ball, at);
        joints.push(self.add_joint(segments[0], a, ball(points[0]))?);
        for i in 0..n - 1 {
            joints.push(self.add_joint(segments[i + 1], Some(segments[i]), ball(points[i + 1]))?);
        }
        joints.push(self.add_joint(segments[n - 1], b, ball(points[n]))?);
        for &j in &joints {
            self.set_joint_break_force(j, spec.strength);
        }
        self.ropes.insert(rope_id, Rope { segments, joints });
        Some(rope_id)
    }

    /// Current shape of a rope: the joint points from start to end (missing once cut).
    pub fn rope_points(&self, r: RopeId) -> Vec<Vec3> {
        let Some(rope) = self.ropes.get(&r) else { return Vec::new() };
        let vs = self.voxel_size();
        let mut pts = Vec::new();
        for &s in &rope.segments {
            if let Some(b) = self.body(s) {
                pts.push(b.voxel_to_world(Vec3::new(0.5, 0.5, 0.0), vs));
                pts.push(b.voxel_to_world(Vec3::new(0.5, 0.5, b.volume.size().z as f32), vs));
            }
        }
        pts.dedup_by(|a, b| a.distance(*b) < vs * 0.5);
        pts
    }

    /// True while every joint of the rope holds.
    pub fn rope_intact(&self, r: RopeId) -> bool {
        self.ropes.get(&r).is_some_and(|rope| rope.joints.iter().all(|j| self.joints.contains_key(j)))
    }

    /// Cuts the rope at the joint nearest `at`.
    pub fn break_rope(&mut self, r: RopeId, at: Vec3) {
        let Some(rope) = self.ropes.get(&r) else { return };
        let nearest = rope
            .joints
            .iter()
            .filter_map(|&j| {
                let info = self.joints.get(&j)?;
                let p = self.body(info.a)?.pos;
                Some((j, p.distance(at)))
            })
            .min_by(|x, y| x.1.total_cmp(&y.1));
        if let Some((j, _)) = nearest {
            self.remove_joint(j);
            self.post(Event::JointBroke { joint: j });
        }
    }

    /// Every rope.
    pub fn ropes(&self) -> Vec<RopeId> {
        self.ropes.keys().copied().collect()
    }
}

/// `n + 1` points from `a` to `b` along a sagging curve whose length is about `length`.
fn sag_curve(a: Vec3, b: Vec3, length: f32, n: usize) -> Vec<Vec3> {
    let curve = |sag: f32, t: f32| a.lerp(b, t) + Vec3::NEG_Y * sag * 4.0 * t * (1.0 - t);
    let arc = |sag: f32| {
        let mut len = 0.0;
        let mut prev = a;
        for i in 1..=64 {
            let p = curve(sag, i as f32 / 64.0);
            len += p.distance(prev);
            prev = p;
        }
        len
    };
    // Bisection on how far the middle hangs down.
    let (mut lo, mut hi) = (0.0f32, length);
    for _ in 0..40 {
        let mid = (lo + hi) * 0.5;
        if arc(mid) < length {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let sag = lo;
    // Resample at equal arc length.
    let fine: Vec<Vec3> = (0..=256).map(|i| curve(sag, i as f32 / 256.0)).collect();
    let mut cum = vec![0.0f32];
    for w in fine.windows(2) {
        cum.push(cum.last().copied().unwrap_or(0.0) + w[0].distance(w[1]));
    }
    let total = *cum.last().unwrap_or(&1.0);
    (0..=n)
        .map(|i| {
            let target = total * i as f32 / n as f32;
            let k = cum.partition_point(|&c| c < target).clamp(1, fine.len() - 1);
            let t = (target - cum[k - 1]) / (cum[k] - cum[k - 1]).max(1e-6);
            fine[k - 1].lerp(fine[k], t)
        })
        .collect()
}
