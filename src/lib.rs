//! Moloz: a voxel engine with ray-marched, physically based rendering and destructible bodies.
//! Start with `CLAUDE.md` at the repository root for the map of the code.

pub mod env;
pub mod light;
pub mod particles;
pub mod material;
pub mod occupancy;
pub mod physics;
pub mod volume;
pub mod world;

pub use glam;
pub mod camera;
pub mod render;
mod brickpool;
pub mod gpu_timer;
pub mod app;
pub mod audio;
pub mod input;
pub mod scene;
pub mod ui;
pub mod controller;
pub mod procgen;
mod structure;
pub mod query;
pub mod events;
pub mod joints;
pub mod trigger;
pub mod edit;
mod fire;
pub mod nav;
pub mod debug;
pub mod vox;
pub mod weather;
pub mod sprite;
pub mod side;
pub mod puppet;
pub mod font5;

/// Everything a game usually needs: `use moloz::prelude::*;`
pub mod prelude {
    pub use crate::app::{run, Engine, Game, FIXED_STEP};
    pub use crate::camera::Camera;
    pub use crate::controller::FirstPerson;
    pub use crate::env::{Environment, Quality, Style, Water};
    pub use crate::weather::Weather;
    pub use crate::sprite::{SheetId, SpriteDef, SpriteId};
    pub use crate::side::{SideConfig, SideMode, SideScroller};
    pub use crate::light::Light;
    pub use crate::particles::{Emitter, Particle, Preset};
    pub use crate::material::hex_to_linear;
    pub use crate::input::{Input, Key, MOUSE_LEFT, MOUSE_MIDDLE, MOUSE_RIGHT};
    pub use crate::material::{Behavior, Material, Palette};
    pub use crate::scene::SceneFile;
    pub use crate::ui::Ui;
    pub use crate::volume::Volume;
    pub use crate::physics::{CharHandle, JointKind, JointSpec};
    pub use crate::query::{Query, SphereHit};
    pub use crate::events::Event;
    pub use crate::joints::{JointId, RopeId, RopeSpec};
    pub use crate::trigger::{Trigger, TriggerId, TriggerShape};
    pub use crate::nav::{Path, PathOptions};
    pub use crate::world::{Body, BodyId, CarveResult, RayHit, World};
    pub use anyhow::{anyhow, Result};
    pub use glam::{IVec3, Quat, UVec3, Vec2, Vec3};
}
#[cfg(test)]
mod feature_tests;
