//! Point lights and spot lights. Put them in `world.lights`; change them any time
//! (flicker a torch by changing `intensity` every frame).
//!
//! ```ignore
//! world.lights.push(Light::point(Vec3::new(0.0, 2.0, 0.0), "#ffb46b", 6.0, 8.0));
//! world.lights.push(Light::spot(eye, forward, "#fff4e0", 40.0, 25.0, 30.0).with_shadows());
//! ```

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// At most this many lights are drawn; the rest are ignored.
pub const MAX_LIGHTS: usize = 128;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Light {
    pub pos: Vec3,
    pub color: String,
    /// Brightness. A white wall 1 m away facing the light receives about this much light.
    pub intensity: f32,
    /// Nothing beyond this many metres is lit. Smaller = cheaper.
    pub range: f32,
    /// Spot lights only: the direction the light points.
    pub dir: Vec3,
    /// Full opening angle of a spot light in degrees. 0 = point light (shines everywhere).
    pub cone: f32,
    /// Trace shadows for this light. Costs a ray per lit pixel; use for a few key lights.
    pub shadows: bool,
    /// How strongly it lights up volumetric fog (0 = not at all, 1 = physically).
    pub volumetric: f32,
}

impl Default for Light {
    fn default() -> Self {
        Self { pos: Vec3::ZERO, color: "#ffffff".into(), intensity: 5.0, range: 10.0, dir: Vec3::NEG_Y, cone: 0.0, shadows: false, volumetric: 1.0 }
    }
}

impl Light {
    pub fn point(pos: Vec3, color: &str, intensity: f32, range: f32) -> Self {
        Self { pos, color: color.into(), intensity, range, ..Self::default() }
    }

    /// `cone` is the full opening angle in degrees.
    pub fn spot(pos: Vec3, dir: Vec3, color: &str, intensity: f32, cone: f32, range: f32) -> Self {
        Self { pos, dir: dir.normalize_or(Vec3::NEG_Y), color: color.into(), intensity, range, cone, ..Self::default() }
    }

    pub fn with_shadows(mut self) -> Self {
        self.shadows = true;
        self
    }
}
