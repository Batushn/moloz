//! Materials and the palette. A voxel stores one byte: the index of its material here.

use serde::{Deserialize, Serialize};

/// How a material fails and moves. `Auto` picks from the other properties: metallic → `Metal`,
/// low density and weak → `Soft`, everything else → `Brittle`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Behavior {
    #[default]
    Auto,
    /// Stone, brick, concrete, glass: holds a lot, then snaps or crumbles.
    Brittle,
    /// Bends a little under load, then splinters.
    Wood,
    /// Dents when hit, bends under load and only tears when it is badly overloaded.
    Metal,
    /// Dirt, sand, leaves, snow: no strength to speak of, crumbles.
    Soft,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Material {
    pub name: String,
    /// sRGB colour as "#rrggbb".
    pub color: String,
    /// Light the voxel gives off (0 = none). Values above 1 bloom past white.
    #[serde(default)]
    pub emissive: f32,
    /// How hard it is to break. A tool removes a voxel when its power >= strength.
    #[serde(default = "one")]
    pub strength: f32,
    /// kg per cubic metre. Drives the mass of dynamic bodies. Below 1000 floats in water.
    #[serde(default = "default_density")]
    pub density: f32,
    /// 0 = mirror-smooth, 1 = completely matte.
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    /// 0 = stone, wood, plastic…; 1 = metal (its colour tints its reflections).
    #[serde(default)]
    pub metallic: f32,
    /// How it breaks and bends (see `Behavior`).
    #[serde(default)]
    pub behavior: Behavior,
    /// Surface friction; negative = pick from `behavior`.
    #[serde(default = "minus_one")]
    pub friction: f32,
    /// Bounciness 0..1; negative = pick from `behavior`.
    #[serde(default = "minus_one")]
    pub bounce: f32,
    /// How readily it catches fire and burns, 0 (never) to 1 (dry wood); negative = pick
    /// from `behavior` (wood 1, soft 0.5, others 0).
    #[serde(default = "minus_one")]
    pub flammable: f32,
}

fn minus_one() -> f32 {
    -1.0
}

fn one() -> f32 {
    1.0
}
fn default_roughness() -> f32 {
    0.8
}
fn default_density() -> f32 {
    800.0
}

impl Material {
    pub fn new(name: &str, color: &str) -> Self {
        Self { name: name.into(), color: color.into(), emissive: 0.0, strength: 1.0, density: default_density(), roughness: default_roughness(), metallic: 0.0, behavior: Behavior::Auto, friction: -1.0, bounce: -1.0, flammable: -1.0 }
    }

    /// Colour as sRGB bytes. Falls back to magenta when the string is malformed.
    /// Builder-style setters, for compact palettes in code.
    pub fn rough(mut self, roughness: f32) -> Self {
        self.roughness = roughness;
        self
    }

    pub fn metal(mut self, metallic: f32) -> Self {
        self.metallic = metallic;
        self
    }

    pub fn glow(mut self, emissive: f32) -> Self {
        self.emissive = emissive;
        self
    }

    pub fn strong(mut self, strength: f32) -> Self {
        self.strength = strength;
        self
    }

    pub fn dense(mut self, density: f32) -> Self {
        self.density = density;
        self
    }

    pub fn behave(mut self, behavior: Behavior) -> Self {
        self.behavior = behavior;
        self
    }

    /// The behaviour actually used (resolves `Auto`).
    pub fn kind(&self) -> Behavior {
        match self.behavior {
            Behavior::Auto if self.metallic > 0.5 => Behavior::Metal,
            Behavior::Auto if self.density < 700.0 && self.strength < 1.0 => Behavior::Soft,
            Behavior::Auto => Behavior::Brittle,
            b => b,
        }
    }

    pub fn friction_value(&self) -> f32 {
        if self.friction >= 0.0 {
            return self.friction;
        }
        match self.kind() {
            Behavior::Metal => 0.45,
            Behavior::Wood => 0.65,
            Behavior::Soft => 0.95,
            _ => 0.8,
        }
    }

    pub fn bounce_value(&self) -> f32 {
        if self.bounce >= 0.0 {
            return self.bounce;
        }
        match self.kind() {
            Behavior::Metal => 0.15,
            Behavior::Wood => 0.1,
            Behavior::Soft => 0.0,
            _ => 0.04,
        }
    }

    /// Sets how readily it burns (0..1).
    pub fn burns(mut self, flammable: f32) -> Self {
        self.flammable = flammable;
        self
    }

    pub fn flammability(&self) -> f32 {
        if self.flammable >= 0.0 {
            return self.flammable.min(1.0);
        }
        if self.emissive > 0.0 {
            return 0.0;
        }
        match self.kind() {
            Behavior::Wood => 1.0,
            Behavior::Soft => 0.5,
            _ => 0.0,
        }
    }

    pub fn rgb8(&self) -> [u8; 3] {
        parse_hex(&self.color).unwrap_or([255, 0, 255])
    }
}

pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(h, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// "#rrggbb" to linear RGB in 0..1.
pub fn hex_to_linear(s: &str) -> [f32; 3] {
    let c = parse_hex(s).unwrap_or([255, 0, 255]);
    c.map(|v| {
        let x = v as f32 / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    })
}

/// Up to 255 materials. Id 0 is reserved for "empty", so material ids start at 1.
#[derive(Clone, Default)]
pub struct Palette {
    materials: Vec<Material>,
    /// Bumped on every change so the renderer knows to re-upload.
    pub revision: u32,
}

impl Palette {
    /// Adds a material (or replaces the one with the same name) and returns its id.
    pub fn add(&mut self, m: Material) -> u8 {
        self.revision += 1;
        if let Some(i) = self.materials.iter().position(|x| x.name == m.name) {
            self.materials[i] = m;
            return i as u8 + 1;
        }
        assert!(self.materials.len() < 255, "palette is full (255 materials)");
        self.materials.push(m);
        self.materials.len() as u8
    }

    /// Id of the named material, if it exists.
    pub fn find(&self, name: &str) -> Option<u8> {
        self.materials.iter().position(|m| m.name == name).map(|i| i as u8 + 1)
    }

    /// Id of the named material. Panics with the list of known names when missing.
    pub fn id(&self, name: &str) -> u8 {
        self.find(name).unwrap_or_else(|| {
            let known: Vec<&str> = self.materials.iter().map(|m| m.name.as_str()).collect();
            panic!("unknown material '{name}'. known: {known:?}")
        })
    }

    pub fn get(&self, id: u8) -> Option<&Material> {
        self.materials.get((id as usize).checked_sub(1)?)
    }

    pub fn materials(&self) -> &[Material] {
        &self.materials
    }
}
