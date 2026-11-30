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
pub mod gpu_timer;
pub mod app;
pub mod input;
pub mod scene;
pub mod ui;
pub mod controller;
pub mod procgen;
mod structure;

/// Everything a game usually needs: `use moloz::prelude::*;`
pub mod prelude {
    pub use crate::app::{run, Engine, Game, FIXED_STEP};
    pub use crate::camera::Camera;
    pub use crate::controller::FirstPerson;
    pub use crate::env::{Environment, Style, Water};
    pub use crate::light::Light;
    pub use crate::particles::{Emitter, Particle, Preset};
    pub use crate::material::hex_to_linear;
    pub use crate::input::{Input, Key, MOUSE_LEFT, MOUSE_MIDDLE, MOUSE_RIGHT};
    pub use crate::material::{Behavior, Material, Palette};
    pub use crate::scene::SceneFile;
    pub use crate::ui::Ui;
    pub use crate::volume::Volume;
    pub use crate::physics::CharHandle;
    pub use crate::world::{Body, BodyId, CarveResult, RayHit, World};
    pub use anyhow::{anyhow, Result};
    pub use glam::{IVec3, Quat, UVec3, Vec2, Vec3};
}
