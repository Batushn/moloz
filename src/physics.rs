//! Thin wrapper around rapier3d. Each `Body` gets one rigid body with one voxel-shaped collider.
//! Nothing outside this file (and `world.rs`) should need to touch rapier types.

use crate::volume::Volume;
use glam::{IVec3, Quat, Vec3};
use rapier3d::prelude::*;
use std::sync::Mutex;

/// Surface and identity settings for one body's collider.
#[derive(Clone, Copy)]
pub struct Surface {
    pub friction: f32,
    pub bounce: f32,
    /// Stored on the collider so contacts can be traced back to the body (`World` body id).
    pub user: u32,
}

impl Default for Surface {
    fn default() -> Self {
        Self { friction: 0.8, bounce: 0.05, user: u32::MAX }
    }
}

/// A hard contact between two bodies during the last step.
#[derive(Clone, Copy, Debug)]
pub struct Impact {
    /// `Surface::user` of the two colliders (`u32::MAX` for characters).
    pub a: u32,
    pub b: u32,
    pub point: Vec3,
    /// Contact normal, pointing from `a` towards `b`.
    pub normal: Vec3,
    /// Sum of contact force magnitudes × step (N·s). Large even for heavy things simply
    /// resting on many voxels, so it says *where* bodies touch, not how hard they hit.
    pub impulse: f32,
}

#[derive(Default)]
struct ImpactCollector(Mutex<Vec<Impact>>);

impl EventHandler for ImpactCollector {
    fn handle_collision_event(&self, _: &RigidBodySet, _: &ColliderSet, _: CollisionEvent, _: Option<&ContactPair>) {}

    fn handle_contact_force_event(&self, dt: Real, _: &RigidBodySet, colliders: &ColliderSet, pair: &ContactPair, total: Real) {
        let Some((manifold, contact)) = pair.find_deepest_contact() else { return };
        let (Some(c1), Some(c2)) = (colliders.get(pair.collider1), colliders.get(pair.collider2)) else { return };
        // Voxel colliders are composite shapes: contact points are local to the voxel hit.
        let local = manifold.subshape_pos1().map_or(contact.local_p1, |sub| sub.transform_point(contact.local_p1));
        let point = c1.position().transform_point(local);
        let impact = Impact { a: c1.user_data as u32, b: c2.user_data as u32, point, normal: manifold.data.normal, impulse: total * dt };
        if let Ok(mut list) = self.0.lock() {
            list.push(impact);
        }
    }

    fn handle_soft_body_tear_event(&self, _: &SoftBodySet, _: &SoftBodyTearEvent) {}
}

/// A joint between two bodies (see `Physics::add_hinge`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct JointHandle(ImpulseJointHandle);

pub struct Physics {
    pub gravity: Vec3,
    params: IntegrationParameters,
    pipeline: PhysicsPipeline,
    islands: IslandManager,
    broad_phase: BroadPhaseBvh,
    narrow_phase: NarrowPhase,
    bodies: RigidBodySet,
    colliders: ColliderSet,
    impulse_joints: ImpulseJointSet,
    multibody_joints: MultibodyJointSet,
    soft_bodies: SoftBodySet,
    ccd: CCDSolver,
    impacts: ImpactCollector,
}

/// Handles of one body inside rapier.
#[derive(Clone, Copy)]
pub struct PhysHandle {
    pub(crate) rb: RigidBodyHandle,
    pub(crate) col: ColliderHandle,
}

/// A character: an upright capsule that physics moves but never tips over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CharHandle(RigidBodyHandle);

fn solid_keys(volume: &Volume) -> Vec<IVec3> {
    let mut keys = Vec::new();
    volume.for_each_solid(|p, _| keys.push(p));
    keys
}

fn make_collider(volume: &Volume, voxel_size: f32, density: f32, dynamic: bool, surface: Surface) -> Collider {
    let builder = ColliderBuilder::voxels(Vec3::splat(voxel_size), &solid_keys(volume))
        .friction(surface.friction)
        .restitution(surface.bounce)
        .user_data(surface.user as u128);
    if dynamic {
        // Report hard hits (the threshold is set once the mass is known).
        builder.density(density).active_events(ActiveEvents::CONTACT_FORCE_EVENTS).build()
    } else {
        // Static bodies never need mass. Giving them none up front stops rapier from
        // recomputing the mass of every voxel each time one is removed (tens of ms on big bodies).
        builder.mass_properties(MassProperties::new(Vec3::ZERO, 0.0, Vec3::ZERO)).build()
    }
}

impl Default for Physics {
    fn default() -> Self {
        Self {
            gravity: Vec3::new(0.0, -9.81, 0.0),
            params: IntegrationParameters::default(),
            pipeline: PhysicsPipeline::new(),
            islands: IslandManager::new(),
            broad_phase: BroadPhaseBvh::new(),
            narrow_phase: NarrowPhase::new(),
            bodies: RigidBodySet::new(),
            colliders: ColliderSet::new(),
            impulse_joints: ImpulseJointSet::new(),
            multibody_joints: MultibodyJointSet::new(),
            soft_bodies: SoftBodySet::new(),
            ccd: CCDSolver::new(),
            impacts: ImpactCollector::default(),
        }
    }
}

impl Physics {
    /// Registers a body. `volume` must contain at least one solid voxel.
    pub fn add(&mut self, volume: &Volume, voxel_size: f32, pos: Vec3, rot: Quat, dynamic: bool, density: f32, surface: Surface) -> PhysHandle {
        let builder = if dynamic { RigidBodyBuilder::dynamic() } else { RigidBodyBuilder::fixed() };
        let rb = self.bodies.insert(builder.pose(Pose::from_parts(pos, rot)).build());
        let col = self.colliders.insert_with_parent(make_collider(volume, voxel_size, density, dynamic, surface), rb, &mut self.bodies);
        let h = PhysHandle { rb, col };
        if dynamic {
            self.set_impact_threshold(h);
        }
        h
    }

    /// Contacts are reported from about half the body's weight up, so both hits and things
    /// resting on structures (their load) are seen.
    fn set_impact_threshold(&mut self, h: PhysHandle) {
        let mass = self.bodies[h.rb].mass().max(1.0);
        if let Some(c) = self.colliders.get_mut(h.col) {
            c.set_contact_force_event_threshold(mass * 9.81 * 0.5);
        }
    }

    /// Impacts collected during the last `step` calls (cleared by this call).
    pub fn take_impacts(&mut self) -> Vec<Impact> {
        self.impacts.0.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default()
    }

    /// Fills individual voxels of a static body's collider (counterpart of `remove_voxels`).
    pub fn add_voxels(&mut self, h: PhysHandle, keys: &[IVec3]) {
        if let Some(voxels) = self.colliders.get_mut(h.col).and_then(|c| c.shape_mut().as_voxels_mut()) {
            for &k in keys {
                voxels.set_voxel(k, true);
            }
        }
    }

    /// Ties a dynamic `piece` to `anchor` at the world point `at`, like a bent metal joint:
    /// it holds rigid until the torque on it exceeds `yield_torque` (N·m), then gives way
    /// slowly and stays where it bent. The two bodies stop colliding with each other.
    pub fn add_hinge(&mut self, piece: PhysHandle, anchor: PhysHandle, at: Vec3, yield_torque: f32) -> JointHandle {
        let pa = *self.bodies[piece.rb].position();
        let pb = *self.bodies[anchor.rb].position();
        let mut builder = SphericalJointBuilder::new()
            .local_anchor1(pa.inverse_transform_point(at))
            .local_anchor2(pb.inverse_transform_point(at))
            .contacts_enabled(false);
        for axis in [JointAxis::AngX, JointAxis::AngY, JointAxis::AngZ] {
            // A very stiff velocity motor clamped at the yield torque acts like friction in the
            // joint: no motion below the yield, slow plastic flow above it.
            builder = builder.motor_velocity(axis, 0.0, 1.0e7).motor_max_force(axis, yield_torque);
        }
        let mut joint = builder.build();
        for axis in [JointAxis::AngX, JointAxis::AngY, JointAxis::AngZ] {
            joint.data.set_motor_model(axis, MotorModel::ForceBased);
        }
        JointHandle(self.impulse_joints.insert(piece.rb, anchor.rb, joint, true))
    }

    /// Linear force (N) the joint carried in the last step.
    pub fn joint_force(&self, j: JointHandle, dt: f32) -> f32 {
        self.impulse_joints.get(j.0).map_or(0.0, |joint| Vec3::new(joint.impulses[0], joint.impulses[1], joint.impulses[2]).length() / dt.max(1e-4))
    }

    pub fn remove_joint(&mut self, j: JointHandle) {
        self.impulse_joints.remove(j.0, true);
    }

    pub fn has_joint(&self, j: JointHandle) -> bool {
        self.impulse_joints.get(j.0).is_some()
    }

    pub fn remove(&mut self, h: PhysHandle) {
        self.bodies.remove(
            h.rb,
            &mut self.islands,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            &mut self.soft_bodies,
            true,
        );
    }

    /// Clears individual voxels of an existing collider. Cheap; used for static bodies,
    /// whose mass does not matter.
    pub fn remove_voxels(&mut self, h: PhysHandle, keys: &[IVec3]) {
        if let Some(voxels) = self.colliders.get_mut(h.col).and_then(|c| c.shape_mut().as_voxels_mut()) {
            for &k in keys {
                voxels.set_voxel(k, false);
            }
        }
    }

    /// Replaces the collider from scratch so mass and centre of mass are recomputed.
    pub fn rebuild(&mut self, h: &mut PhysHandle, volume: &Volume, voxel_size: f32, density: f32, surface: Surface) {
        self.colliders.remove(h.col, &mut self.islands, &mut self.bodies, &mut self.soft_bodies, true);
        h.col = self.colliders.insert_with_parent(make_collider(volume, voxel_size, density, true, surface), h.rb, &mut self.bodies);
        self.set_impact_threshold(*h);
    }

    pub fn step(&mut self, dt: f32) {
        self.params.dt = dt;
        self.pipeline.step(
            self.gravity,
            &self.params,
            &mut self.islands,
            &mut self.broad_phase,
            &mut self.narrow_phase,
            &mut self.bodies,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            &mut self.soft_bodies,
            &mut self.ccd,
            &(),
            &self.impacts,
        );
    }

    /// Position, rotation and whether the body is asleep.
    pub fn pose(&self, h: PhysHandle) -> (Vec3, Quat, bool) {
        let rb = &self.bodies[h.rb];
        let p = rb.position();
        (p.translation, p.rotation, rb.is_sleeping())
    }

    pub fn velocity(&self, h: PhysHandle) -> (Vec3, Vec3) {
        let rb = &self.bodies[h.rb];
        (rb.linvel(), rb.angvel())
    }

    pub fn set_velocity(&mut self, h: PhysHandle, linear: Vec3, angular: Vec3) {
        let rb = &mut self.bodies[h.rb];
        rb.set_linvel(linear, true);
        rb.set_angvel(angular, true);
    }

    /// Pushes a body at a world-space point. `impulse` is in kg·m/s.
    pub fn apply_impulse_at(&mut self, h: PhysHandle, impulse: Vec3, point: Vec3) {
        self.bodies[h.rb].apply_impulse_at_point(impulse, point, true);
    }

    pub fn wake(&mut self, h: PhysHandle) {
        self.bodies[h.rb].wake_up(true);
    }

    pub fn mass(&self, h: PhysHandle) -> f32 {
        self.bodies[h.rb].mass()
    }

    /// Adds a character capsule centred on `pos`. Its total height is `2 * (half_height + radius)`.
    /// It collides with bodies and other characters, has no friction, and never rotates;
    /// steer it by changing its velocity.
    pub fn add_character(&mut self, pos: Vec3, radius: f32, half_height: f32, mass: f32) -> CharHandle {
        let rb = self.bodies.insert(
            RigidBodyBuilder::dynamic().translation(pos).lock_rotations().ccd_enabled(true).can_sleep(false).build(),
        );
        let collider = ColliderBuilder::capsule_y(half_height, radius)
            .mass(mass)
            .friction(0.0)
            .friction_combine_rule(CoefficientCombineRule::Min)
            .restitution(0.0)
            .user_data(u32::MAX as u128)
            .build();
        self.colliders.insert_with_parent(collider, rb, &mut self.bodies);
        CharHandle(rb)
    }

    pub fn remove_character(&mut self, h: CharHandle) {
        self.bodies.remove(
            h.0,
            &mut self.islands,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            &mut self.soft_bodies,
            true,
        );
    }

    /// Centre position and velocity of a character.
    pub fn character(&self, h: CharHandle) -> (Vec3, Vec3) {
        let rb = &self.bodies[h.0];
        (rb.translation(), rb.linvel())
    }

    pub fn set_character_velocity(&mut self, h: CharHandle, velocity: Vec3) {
        self.bodies[h.0].set_linvel(velocity, true);
    }

    /// Teleports a character and stops it.
    pub fn set_character_position(&mut self, h: CharHandle, pos: Vec3) {
        let rb = &mut self.bodies[h.0];
        rb.set_translation(pos, true);
        rb.set_linvel(Vec3::ZERO, true);
    }
}
