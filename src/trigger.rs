//! Triggers: invisible boxes and spheres that notice what is inside them (a goal zone, a
//! pressure plate, "has the building been cleared?").
//!
//! ```ignore
//! let zone = world.add_trigger(Trigger::boxed("goal", lo, hi));
//! if world.point_in_trigger(zone, player_feet) { /* … */ }
//! // Or react to Event::TriggerEnter { trigger, body } from `take_events`.
//! ```

use crate::events::Event;
use crate::world::{BodyId, World};
use glam::Vec3;

pub type TriggerId = u32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TriggerShape {
    Box { lo: Vec3, hi: Vec3 },
    Sphere { centre: Vec3, radius: f32 },
}

#[derive(Clone, Debug)]
pub struct Trigger {
    pub name: String,
    pub shape: TriggerShape,
    /// Bodies with fewer voxels than this are ignored (debris, ropes). 0 = count everything.
    pub min_voxels: usize,
    /// Bodies whose centre is inside, as of the last step.
    pub(crate) inside: Vec<BodyId>,
}

impl Trigger {
    pub fn boxed(name: &str, lo: Vec3, hi: Vec3) -> Self {
        Self { name: name.into(), shape: TriggerShape::Box { lo: lo.min(hi), hi: lo.max(hi) }, min_voxels: 0, inside: Vec::new() }
    }

    pub fn sphere(name: &str, centre: Vec3, radius: f32) -> Self {
        Self { name: name.into(), shape: TriggerShape::Sphere { centre, radius }, min_voxels: 0, inside: Vec::new() }
    }

    /// Ignore bodies smaller than `voxels`.
    pub fn min_voxels(mut self, voxels: usize) -> Self {
        self.min_voxels = voxels;
        self
    }

    pub fn contains(&self, p: Vec3) -> bool {
        self.distance(p) <= 0.0
    }

    /// Distance from the surface: negative inside.
    pub fn distance(&self, p: Vec3) -> f32 {
        match self.shape {
            TriggerShape::Sphere { centre, radius } => p.distance(centre) - radius,
            TriggerShape::Box { lo, hi } => {
                let c = (lo + hi) * 0.5;
                let h = (hi - lo) * 0.5;
                let q = (p - c).abs() - h;
                q.max(Vec3::ZERO).length() + q.max_element().min(0.0)
            }
        }
    }

    /// The point of the trigger closest to `p` (`p` itself when inside).
    pub fn closest_point(&self, p: Vec3) -> Vec3 {
        match self.shape {
            TriggerShape::Sphere { centre, radius } => {
                let d = p - centre;
                if d.length() <= radius { p } else { centre + d.normalize_or_zero() * radius }
            }
            TriggerShape::Box { lo, hi } => p.clamp(lo, hi),
        }
    }

    pub fn bounds(&self) -> (Vec3, Vec3) {
        match self.shape {
            TriggerShape::Sphere { centre, radius } => (centre - radius, centre + radius),
            TriggerShape::Box { lo, hi } => (lo, hi),
        }
    }
}

impl World {
    pub fn add_trigger(&mut self, t: Trigger) -> TriggerId {
        let id = self.next_trigger;
        self.next_trigger += 1;
        self.triggers.insert(id, t);
        id
    }

    pub fn remove_trigger(&mut self, id: TriggerId) {
        self.triggers.remove(&id);
    }

    pub fn trigger(&self, id: TriggerId) -> Option<&Trigger> {
        self.triggers.get(&id)
    }

    /// Moves or reshapes a trigger.
    pub fn set_trigger_shape(&mut self, id: TriggerId, shape: TriggerShape) {
        if let Some(t) = self.triggers.get_mut(&id) {
            t.shape = shape;
        }
    }

    pub fn find_trigger(&self, name: &str) -> Option<TriggerId> {
        self.triggers.iter().find(|(_, t)| t.name == name).map(|(&id, _)| id)
    }

    pub fn point_in_trigger(&self, id: TriggerId, p: Vec3) -> bool {
        self.triggers.get(&id).is_some_and(|t| t.contains(p))
    }

    /// Whether a body's centre is inside (as of the last step for dynamic bodies).
    pub fn body_in_trigger(&self, id: TriggerId, body: BodyId) -> bool {
        let Some(t) = self.triggers.get(&id) else { return false };
        self.bounds(body).is_some_and(|(lo, hi)| t.contains((lo + hi) * 0.5))
    }

    /// Bodies (with physics, not ghosts) whose centre is inside right now.
    pub fn bodies_in_trigger(&self, id: TriggerId) -> Vec<BodyId> {
        let Some(t) = self.triggers.get(&id) else { return Vec::new() };
        let (tlo, thi) = t.bounds();
        self.bodies()
            .filter(|(_, b)| b.phys_handle().is_some() && b.voxels >= t.min_voxels)
            .filter_map(|(bid, b)| {
                let (lo, hi) = self.world_box(b);
                let c = (lo + hi) * 0.5;
                (c.cmpge(tlo).all() && c.cmple(thi).all() && t.contains(c)).then_some(bid)
            })
            .collect()
    }

    /// True when no dynamic body (of at least `min_voxels`) is inside.
    pub fn trigger_empty(&self, id: TriggerId) -> bool {
        self.bodies_in_trigger(id).iter().all(|&b| !self.body(b).is_some_and(|x| x.dynamic))
    }

    /// Updates which dynamic bodies are inside each trigger and posts enter/exit events.
    pub(crate) fn update_triggers(&mut self) {
        if self.triggers.is_empty() {
            return;
        }
        let ids: Vec<TriggerId> = self.triggers.keys().copied().collect();
        for id in ids {
            let now: Vec<BodyId> = self.bodies_in_trigger(id).into_iter().filter(|&b| self.body(b).is_some_and(|x| x.dynamic)).collect();
            let before = std::mem::take(&mut self.triggers.get_mut(&id).expect("listed").inside);
            for &b in now.iter().filter(|b| !before.contains(b)) {
                self.post(Event::TriggerEnter { trigger: id, body: b });
            }
            for &b in before.iter().filter(|b| !now.contains(b)) {
                self.post(Event::TriggerExit { trigger: id, body: b });
            }
            self.triggers.get_mut(&id).expect("listed").inside = now;
        }
    }
}
