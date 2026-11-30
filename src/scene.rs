//! Scene files: a whole level as one JSON document. See `scenes/` for examples
//! and `docs/scene-format.md` for every field.
//!
//! Unknown fields are rejected, so a typo produces an error instead of being silently ignored.

use crate::camera::Camera;
use crate::env::{Environment, Style, Water};
use crate::light::Light;
use crate::particles::Emitter;
use crate::material::Material;
use crate::volume::Volume;
use crate::world::World;
use anyhow::{bail, Context, Result};
use glam::{EulerRot, IVec3, Quat, UVec3, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneFile {
    /// Edge length of one voxel in metres.
    #[serde(default = "default_voxel_size")]
    pub voxel_size: f32,
    /// Region that receives shadows and ambient occlusion.
    #[serde(default)]
    pub bounds: Bounds,
    #[serde(default)]
    pub camera: CameraDef,
    #[serde(default)]
    pub environment: Environment,
    #[serde(default)]
    pub style: Style,
    /// Clouds, rain, snow, wind (see `weather.rs`).
    #[serde(default)]
    pub weather: crate::weather::Weather,
    pub materials: Vec<Material>,
    pub bodies: Vec<BodyDef>,
    /// Point and spot lights.
    #[serde(default)]
    pub lights: Vec<Light>,
    /// A water surface.
    #[serde(default)]
    pub water: Option<Water>,
    /// Continuous particle sources (fires, chimneys, fountains).
    #[serde(default)]
    pub emitters: Vec<Emitter>,
}

fn default_voxel_size() -> f32 {
    0.1
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    /// World position (metres) of the region's minimum corner.
    pub origin: [f32; 3],
    /// Size in voxels. Rounded up to multiples of 16.
    pub size: [u32; 3],
}

impl Default for Bounds {
    fn default() -> Self {
        Self { origin: [-25.6, -3.2, -25.6], size: [512, 160, 512] }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraDef {
    pub pos: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub fov: f32,
}

impl Default for CameraDef {
    fn default() -> Self {
        let c = Camera::default();
        Self { pos: c.pos.to_array(), yaw: c.yaw, pitch: c.pitch, fov: c.fov }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyDef {
    #[serde(default)]
    pub name: String,
    /// World position (metres) of the body's minimum corner.
    pub pos: [f32; 3],
    /// Rotation in degrees around X, Y, Z, applied about the minimum corner.
    #[serde(default)]
    pub rot: [f32; 3],
    #[serde(default)]
    pub dynamic: bool,
    /// Grid size in voxels.
    pub size: [u32; 3],
    /// Applied in order; later shapes overwrite earlier ones.
    pub shapes: Vec<Shape>,
}

/// Coordinates are voxel indices inside the body. Use material "empty" to carve.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    /// Inclusive box from `min` to `max`.
    Box {
        min: [i32; 3],
        max: [i32; 3],
        material: String,
        #[serde(default)]
        pattern: Option<Pattern>,
    },
    Sphere {
        center: [f32; 3],
        radius: f32,
        material: String,
        #[serde(default)]
        pattern: Option<Pattern>,
    },
    /// Upright cylinder standing on `base`.
    Cylinder {
        base: [f32; 3],
        radius: f32,
        height: f32,
        material: String,
        #[serde(default)]
        pattern: Option<Pattern>,
    },
}

/// Mixes a second material (`alt`) into a shape.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Pattern {
    /// Running-bond brickwork; `alt` is the mortar between bricks.
    Bricks { alt: String, width: i32, height: i32 },
    /// Random speckle; `amount` is the share of `alt` voxels (0..1).
    Noise { alt: String, amount: f32 },
    /// 3D checkerboard with cubes of `size` voxels.
    Checker { alt: String, size: i32 },
}

fn hash(p: IVec3) -> f32 {
    let mut h = (p.x as u32).wrapping_mul(0x8da6b343) ^ (p.y as u32).wrapping_mul(0xd8163841) ^ (p.z as u32).wrapping_mul(0xcb1ab31f);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b3c6d);
    h ^= h >> 12;
    (h & 0xffffff) as f32 / 0x1000000 as f32
}

impl Pattern {
    fn alt(&self) -> &str {
        match self {
            Pattern::Bricks { alt, .. } | Pattern::Noise { alt, .. } | Pattern::Checker { alt, .. } => alt,
        }
    }

    /// True where the alternate material should be used.
    fn pick_alt(&self, p: IVec3) -> bool {
        match *self {
            Pattern::Bricks { width, height, .. } => {
                let (w, h) = (width.max(2), height.max(2));
                let row = p.y.div_euclid(h);
                let shift = if row % 2 == 0 { 0 } else { w / 2 };
                // Walls along X and along Z both get vertical joints.
                p.y.rem_euclid(h) == 0 || (p.x + p.z + shift).rem_euclid(w) == 0
            }
            Pattern::Noise { amount, .. } => hash(p) < amount,
            Pattern::Checker { size, .. } => {
                let s = size.max(1);
                (p.x.div_euclid(s) + p.y.div_euclid(s) + p.z.div_euclid(s)) % 2 != 0
            }
        }
    }
}

impl SceneFile {
    pub fn parse(json: &str) -> Result<Self> {
        serde_json::from_str(json).context("scene file is not valid")
    }

    pub fn load(path: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read scene '{path}'"))?;
        Self::parse(&text).with_context(|| format!("in scene '{path}'"))
    }

    /// Builds the world and camera this scene describes.
    pub fn build(&self) -> Result<(World, Camera)> {
        let mut world = World::new(self.voxel_size, Vec3::from(self.bounds.origin), UVec3::from(self.bounds.size));
        world.env = self.environment.clone();
        world.style = self.style.clone();
        world.weather = self.weather.clone();
        world.lights = self.lights.clone();
        world.water = self.water.clone();
        for e in &self.emitters {
            world.particles.add_emitter(e.clone());
        }
        for m in &self.materials {
            world.palette.add(m.clone());
        }
        let material = |name: &str| -> Result<u8> {
            if name == "empty" {
                return Ok(0);
            }
            match world.palette.find(name) {
                Some(id) => Ok(id),
                None => bail!(
                    "unknown material '{name}'. defined: {:?}",
                    world.palette.materials().iter().map(|m| &m.name).collect::<Vec<_>>()
                ),
            }
        };

        let mut built = Vec::new();
        for (i, def) in self.bodies.iter().enumerate() {
            let label = if def.name.is_empty() { format!("body #{i}") } else { format!("body '{}'", def.name) };
            let size = UVec3::from(def.size);
            if size.min_element() == 0 || size.max_element() > Volume::MAX_DIM {
                bail!("{label}: size {size} must be between 1 and {} per axis", Volume::MAX_DIM);
            }
            let mut volume = Volume::new(size);
            for shape in &def.shapes {
                let (name, pattern) = match shape {
                    Shape::Box { material, pattern, .. }
                    | Shape::Sphere { material, pattern, .. }
                    | Shape::Cylinder { material, pattern, .. } => (material, pattern),
                };
                let base = material(name).with_context(|| label.clone())?;
                let alt = match pattern {
                    Some(p) => material(p.alt()).with_context(|| label.clone())?,
                    None => base,
                };
                let pick = |p: IVec3| match pattern {
                    Some(pat) if pat.pick_alt(p) => alt,
                    _ => base,
                };
                let all = (IVec3::ZERO, size.as_ivec3() - 1);
                match *shape {
                    Shape::Box { min, max, .. } => volume.fill_with(min.into(), max.into(), pick),
                    Shape::Sphere { center, radius, .. } => {
                        let c = Vec3::from(center);
                        let (lo, hi) = ((c - radius).floor().as_ivec3(), (c + radius).ceil().as_ivec3());
                        let inside = |p: IVec3| (p.as_vec3() + 0.5).distance_squared(c) <= radius * radius;
                        let old = volume.clone();
                        volume.fill_with(lo.max(all.0), hi.min(all.1), |p| if inside(p) { pick(p) } else { old.get(p) });
                    }
                    Shape::Cylinder { base: b, radius, height, .. } => {
                        let b = Vec3::from(b);
                        let lo = Vec3::new(b.x - radius, b.y, b.z - radius).floor().as_ivec3();
                        let hi = Vec3::new(b.x + radius, b.y + height - 1.0, b.z + radius).ceil().as_ivec3();
                        let inside = |p: IVec3| {
                            let q = p.as_vec3() + 0.5;
                            (q.x - b.x).powi(2) + (q.z - b.z).powi(2) <= radius * radius && q.y >= b.y && q.y <= b.y + height
                        };
                        let old = volume.clone();
                        volume.fill_with(lo.max(all.0), hi.min(all.1), |p| if inside(p) { pick(p) } else { old.get(p) });
                    }
                }
            }
            if volume.is_empty() {
                bail!("{label}: has no solid voxels after applying its shapes");
            }
            let r = def.rot.map(f32::to_radians);
            built.push((def.name.clone(), volume, Vec3::from(def.pos), Quat::from_euler(EulerRot::YXZ, r[1], r[0], r[2]), def.dynamic));
        }
        for (name, volume, pos, rot, dynamic) in built {
            world.add_body(&name, volume, pos, rot, dynamic);
        }

        let c = &self.camera;
        let camera = Camera { pos: c.pos.into(), yaw: c.yaw, pitch: c.pitch, fov: c.fov, ..Camera::default() };
        Ok((world, camera))
    }
}
