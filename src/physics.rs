//! Thin wrapper around rapier3d. Each `Body` gets one rigid body with one voxel-shaped collider.
//! Nothing outside this file (and `world.rs`) should need to touch rapier types.

use crate::volume::Volume;
use glam::{IVec3, Quat, Vec3};
use rapier3d::prelude::*;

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

fn make_collider(volume: &Volume, voxel_size: f32, density: f32, dynamic: bool) -> Collider {
    let builder = ColliderBuilder::voxels(Vec3::splat(voxel_size), &solid_keys(volume)).friction(0.8).restitution(0.05);
    if dynamic {
        builder.density(density).build()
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
        }
    }
}

impl Physics {
    /// Registers a body. `volume` must contain at least one solid voxel.
    pub fn add(&mut self, volume: &Volume, voxel_size: f32, pos: Vec3, rot: Quat, dynamic: bool, density: f32) -> PhysHandle {
        let builder = if dynamic { RigidBodyBuilder::dynamic() } else { RigidBodyBuilder::fixed() };
        let rb = self.bodies.insert(builder.pose(Pose::from_parts(pos, rot)).build());
        let col = self.colliders.insert_with_parent(make_collider(volume, voxel_size, density, dynamic), rb, &mut self.bodies);
        PhysHandle { rb, col }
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
    pub fn rebuild(&mut self, h: &mut PhysHandle, volume: &Volume, voxel_size: f32, density: f32) {
        self.colliders.remove(h.col, &mut self.islands, &mut self.bodies, &mut self.soft_bodies, true);
        h.col = self.colliders.insert_with_parent(make_collider(volume, voxel_size, density, true), h.rb, &mut self.bodies);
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
            &(),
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
