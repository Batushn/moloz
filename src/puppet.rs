//! Puppets: 3D characters drawn as pixel art, posed every frame.
//!
//! A puppet is a 3D skeleton (bones with offsets) dressed in simple solids — balls, tapered
//! limbs and ellipsoids — each painted with a palette swatch. Every frame the skeleton is
//! posed, the solids are splatted into the sprite's pixel grid with a depth buffer, and the
//! result (material and true 3D normal per pixel) replaces the sprite's frame. So the
//! character is pixel art lit by the world like any sprite, but its animation is
//! continuous: no baked frames, poses blend, feet stay planted, and it turns slightly
//! towards the camera (`view_yaw`) for volume. Parts on the far side (bones ending in `_r`)
//! are a shade darker; a dark outline goes round the figure and an inner line where one
//! part passes in front of another, the way pixel artists draw.
//!
//! `Biped` animates the standard skeleton procedurally from what the character is doing
//! (animation name, time in it, velocity, landing): a gait whose phase advances with the
//! distance walked (stride from speed, limited by leg reach), leg IK, pelvis bob, lean
//! into acceleration, counter-swinging arms, a spring in the knees on landing, spring hair,
//! and key-framed moves (climb, kneel, wake, caught) blended into each other.
//!
//! ```ignore
//! let def: PuppetDef = serde_json::from_str(&std::fs::read_to_string("assets/child.puppet.json")?)?;
//! let mut me = SideScroller::spawn_puppet(&mut world, &def, "child", feet, SideConfig::default())?;
//! ```
//!
//! Format: `docs/sprites.md` (Puppets). Preview: `cargo run --release --example puppet --
//! assets/child.puppet.json shots/child.png`.

use crate::material::{parse_hex, Material, Palette};
use crate::sprite::{SheetId, SpriteAnim, SpriteFrame, SpriteSheet, Swatch, SwatchDef};
use anyhow::{anyhow, bail, Result};
use glam::{Mat3, Quat, Vec2, Vec3};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};

// ---------------------------------------------------------------- definition (JSON)

fn d_depth() -> f32 {
    0.3
}
fn d_yaw() -> f32 {
    22.0
}
fn d_shade() -> f32 {
    0.78
}
fn d_line() -> f32 {
    0.55
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PuppetDef {
    /// Metres per pixel.
    pub pixel: f32,
    /// Frame size in pixels: [width, height]. Leave room for raised arms.
    pub canvas: [u32; 2],
    /// The pixel (from the top-left) under the feet.
    pub origin: [f32; 2],
    /// Thickness of the shadow slab (see sprites).
    #[serde(default = "d_depth")]
    pub depth: f32,
    /// Degrees the figure is turned towards the camera (0 = pure profile).
    #[serde(default = "d_yaw")]
    pub view_yaw: f32,
    /// Swatches by name (any length).
    pub palette: BTreeMap<String, Swatch>,
    /// Swatch for a one-pixel line round the figure.
    #[serde(default)]
    pub outline: Option<String>,
    /// Brightness of the inner lines where one part passes in front of another (1 = none).
    #[serde(default = "d_line")]
    pub inner_lines: f32,
    /// Brightness of parts on the far side (bones named `*_r` and their children).
    #[serde(default = "d_shade")]
    pub far_shade: f32,
    /// Parents before children. The root is the pelvis; `at` is the offset from the parent
    /// in metres (x forward, y up, z towards the camera) with the figure standing.
    pub bones: Vec<BoneDef>,
    pub shapes: Vec<ShapeDef>,
    /// Paint it like pixel art instead of shading it like a 3D model (see `PixelArtDef`).
    #[serde(default)]
    pub pixel_art: Option<PixelArtDef>,
}

fn d_key() -> [f32; 3] {
    [-0.45, 0.75, 0.5]
}
fn d_bands() -> [f32; 2] {
    [0.18, 0.62]
}
fn d_cool() -> String {
    "#2c2440".into()
}
fn d_warm() -> String {
    "#ffe4b8".into()
}
fn d_texture() -> f32 {
    0.16
}
fn d_grain() -> f32 {
    0.045
}
fn d_relief() -> f32 {
    0.3
}

/// Pixel-art painting: each swatch becomes a ramp of three hand-picked-looking tones (a
/// cool, darker shadow; the colour; a warm light), each pixel takes the tone its surface
/// faces towards a key light — in clean clusters, broken a little by a cloth-like texture
/// that sticks to the surface (it does not crawl when the figure moves) — parts cast a
/// tone of shadow on what they cross, lone pixels are cleaned up, and the normals handed
/// to the world are coarse, so scene lamps also light it in flat clusters.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PixelArtDef {
    /// Towards the painted key light, in the figure's frame (x forward, y up, z camera).
    #[serde(default = "d_key")]
    pub light: [f32; 3],
    /// n·light thresholds between shadow / mid and mid / light.
    #[serde(default = "d_bands")]
    pub bands: [f32; 2],
    /// Colour mixed into shadows and into lights.
    #[serde(default = "d_cool")]
    pub shadow: String,
    #[serde(default = "d_warm")]
    pub highlight: String,
    /// How much the surface texture moves pixels between tones, and its cell size (m).
    #[serde(default = "d_texture")]
    pub texture: f32,
    #[serde(default = "d_grain")]
    pub grain: f32,
    /// How much of the 3D shape the world's lights still see (0 = flat card, 1 = full).
    #[serde(default = "d_relief")]
    pub relief: f32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoneDef {
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub at: [f32; 3],
}

/// One solid on a bone, in the bone's frame. Exactly one of `ball`, `limb`, `egg`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeDef {
    pub bone: String,
    pub swatch: String,
    /// [x, y, z, radius]
    #[serde(default)]
    pub ball: Option<[f32; 4]>,
    /// [ax, ay, az, bx, by, bz, radius at a, radius at b]: a tapered capsule.
    #[serde(default)]
    pub limb: Option<[f32; 8]>,
    /// [x, y, z, radius x, radius y, radius z]: an ellipsoid, turned by `turn`.
    #[serde(default)]
    pub egg: Option<[f32; 6]>,
    /// Degrees about x, y, z (eggs).
    #[serde(default)]
    pub turn: [f32; 3],
}

impl PuppetDef {
    /// Reads a `.puppet.json` file.
    pub fn load(path: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow!("cannot read puppet '{path}': {e}"))?;
        serde_json::from_str(&text).map_err(|e| anyhow!("puppet '{path}': {e}"))
    }
}

// ---------------------------------------------------------------- rig and pose

#[derive(Clone, Debug)]
pub struct Rig {
    pub names: Vec<String>,
    pub parent: Vec<Option<usize>>,
    pub at: Vec<Vec3>,
}

impl Rig {
    pub fn find(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// Local rotation of every bone plus an offset of the root.
#[derive(Clone, Debug)]
pub struct Pose {
    pub offset: Vec3,
    pub rot: Vec<Quat>,
}

impl Pose {
    pub fn rest(n: usize) -> Self {
        Self { offset: Vec3::ZERO, rot: vec![Quat::IDENTITY; n] }
    }
}

#[derive(Clone, Copy, Debug)]
enum Prim {
    Ball { c: Vec3, r: f32 },
    Limb { a: Vec3, b: Vec3, ra: f32, rb: f32 },
    Egg { c: Vec3, r: Vec3, turn: Quat },
}

#[derive(Clone, Debug)]
struct Shape {
    bone: usize,
    prim: Prim,
    /// Base, far-side and line materials.
    mats: [u8; 3],
    far: bool,
}

// ---------------------------------------------------------------- the puppet

/// Animation names a puppet's sheet answers to (so `SideScroller` and games can `play`
/// them), with whether they loop and how long the one-shot ones last.
pub const PUPPET_ANIMS: &[(&str, bool, f32)] = &[
    ("idle", true, 1.0),
    ("walk", true, 1.0),
    ("run", true, 1.0),
    ("jump", true, 1.0),
    ("fall", true, 1.0),
    ("land", false, 0.28),
    ("push", true, 1.0),
    ("climb", false, 0.8),
    ("caught", false, 1.0),
    ("turn", false, 0.2),
    ("hang", true, 1.0),
    ("swing", true, 1.0),
    ("crouch", true, 1.0),
    ("sneak", true, 1.0),
    ("kneel", false, 1.2),
    ("wake", false, 2.0),
    ("look", true, 2.3),
    ("sit", true, 1.0),
    ("point", true, 1.0),
    ("cower", true, 1.0),
    ("bang", true, 1.0),
];

pub struct Puppet {
    pub sheet: SheetId,
    pub rig: Rig,
    pub pose: Pose,
    pub animator: Option<Biped>,
    shapes: Vec<Shape>,
    width: usize,
    height: usize,
    origin: Vec2,
    pixel: f32,
    yaw: Quat,
    outline: Option<u8>,
    art: Option<PixelArtDef>,
    hit: Vec<Vec3>,
    depth: Vec<f32>,
    who: Vec<u16>,
    /// Per pixel: bones whose solids cover it at any depth (bit = bone index % 64).
    covers: Vec<u64>,
    bit: u64,
    normal: Vec<Vec3>,
}

/// What the character is doing, for `Biped::animate`.
#[derive(Clone, Copy, Debug)]
pub struct PuppetInput<'a> {
    /// The animation playing (see `PUPPET_ANIMS`).
    pub anim: &'a str,
    /// Seconds into it.
    pub time: f32,
    pub velocity: Vec3,
    pub facing: f32,
    pub grounded: bool,
    /// Fall speed of a landing this frame (0 = none).
    pub landed: f32,
    /// The character's walking and running speeds (m/s).
    pub walk: f32,
    pub run: f32,
    pub dt: f32,
}

impl Puppet {
    /// Builds the rig and materials, and the sheet (one frame, rewritten every frame).
    pub fn build(def: &PuppetDef, name: &str, palette: &mut Palette) -> Result<(Puppet, SpriteSheet)> {
        let (w, h) = (def.canvas[0] as usize, def.canvas[1] as usize);
        if w == 0 || h == 0 || w > 512 || h > 512 {
            bail!("{name}: canvas must be 1..512 pixels each way");
        }
        if def.pixel <= 0.0 {
            bail!("{name}: pixel must be positive");
        }
        // Swatches → three materials each: as painted, far side, line (or, painted as pixel
        // art: shadow, mid and light tones).
        let mut swatches: BTreeMap<&str, [u8; 3]> = BTreeMap::new();
        let art = def.pixel_art.clone();
        let tint = |hex: &str| parse_hex(hex).map(|c| Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32)).unwrap_or(Vec3::ZERO);
        for (key, s) in &def.palette {
            let d = match s {
                Swatch::Color(color) => SwatchDef { color: color.clone(), rough: 0.75, metal: 0.0, glow: 0.0, flat: false, height: 0.0 },
                Swatch::Full(d) => d.clone(),
            };
            let Some(rgb) = parse_hex(&d.color) else { bail!("{name}: swatch '{key}' has a bad colour '{}' (use \"#rrggbb\")", d.color) };
            let shade = |k: f32| format!("#{:02x}{:02x}{:02x}", (rgb[0] as f32 * k) as u8, (rgb[1] as f32 * k) as u8, (rgb[2] as f32 * k) as u8);
            let mut add = |suffix: &str, color: &str| palette.add(Material::new(&format!("puppet {name} {key}{suffix}"), color).rough(d.rough).metal(d.metal).glow(d.glow));
            if let Some(a) = &art {
                let c = Vec3::new(rgb[0] as f32, rgb[1] as f32, rgb[2] as f32);
                let hex = |v: Vec3| format!("#{:02x}{:02x}{:02x}", v.x.clamp(0.0, 255.0) as u8, v.y.clamp(0.0, 255.0) as u8, v.z.clamp(0.0, 255.0) as u8);
                let dark = (c * 0.58).lerp(tint(&a.shadow), 0.28);
                let light = (c * 1.16 + Vec3::splat(6.0)).lerp(tint(&a.highlight), 0.2);
                let t0 = add(" t0", &hex(dark));
                let t1 = add(" t1", &d.color);
                let t2 = add(" t2", &hex(light));
                swatches.insert(key.as_str(), [t0, t1, t2]);
                continue;
            }
            let base = add("", &d.color);
            let far = add(" far", &shade(def.far_shade));
            let line = add(" line", &shade(def.inner_lines));
            swatches.insert(key.as_str(), [base, far, line]);
        }
        let outline = match &def.outline {
            Some(k) => Some(swatches.get(k.as_str()).ok_or_else(|| anyhow!("{name}: outline '{k}' is not in the palette"))?[0]),
            None => None,
        };
        // Bones, parents first.
        let mut rig = Rig { names: Vec::new(), parent: Vec::new(), at: Vec::new() };
        for b in &def.bones {
            if rig.find(&b.name).is_some() {
                bail!("{name}: bone '{}' twice", b.name);
            }
            let parent = match &b.parent {
                Some(p) => Some(rig.find(p).ok_or_else(|| anyhow!("{name}: bone '{}' has parent '{p}', which must come before it", b.name))?),
                None => None,
            };
            rig.names.push(b.name.clone());
            rig.parent.push(parent);
            rig.at.push(Vec3::from(b.at));
        }
        if rig.is_empty() {
            bail!("{name}: no bones");
        }
        // A bone is on the far side when it or an ancestor is named `*_r`.
        let far_bone: Vec<bool> = (0..rig.len())
            .map(|i| {
                let mut j = Some(i);
                while let Some(k) = j {
                    if rig.names[k].ends_with("_r") {
                        return true;
                    }
                    j = rig.parent[k];
                }
                false
            })
            .collect();
        let mut shapes = Vec::new();
        for (n, s) in def.shapes.iter().enumerate() {
            let bone = rig.find(&s.bone).ok_or_else(|| anyhow!("{name}: shape {n} is on bone '{}', which does not exist", s.bone))?;
            let mats = *swatches.get(s.swatch.as_str()).ok_or_else(|| anyhow!("{name}: shape {n} uses swatch '{}', which is not in the palette", s.swatch))?;
            let prim = match (s.ball, s.limb, s.egg) {
                (Some(b), None, None) => Prim::Ball { c: Vec3::new(b[0], b[1], b[2]), r: b[3] },
                (None, Some(l), None) => Prim::Limb { a: Vec3::new(l[0], l[1], l[2]), b: Vec3::new(l[3], l[4], l[5]), ra: l[6], rb: l[7] },
                (None, None, Some(e)) => {
                    let t = s.turn;
                    Prim::Egg { c: Vec3::new(e[0], e[1], e[2]), r: Vec3::new(e[3], e[4], e[5]).max(Vec3::splat(1e-3)), turn: Quat::from_euler(glam::EulerRot::XYZ, t[0].to_radians(), t[1].to_radians(), t[2].to_radians()) }
                }
                _ => bail!("{name}: shape {n} (on '{}') needs exactly one of ball, limb, egg", s.bone),
            };
            shapes.push(Shape { bone, prim, mats, far: far_bone[bone] });
        }
        let anims = PUPPET_ANIMS
            .iter()
            .map(|&(n, looping, dur)| SpriteAnim { name: n.to_string(), fps: 2.0 / dur, looping, frames: vec![0, 0] })
            .collect();
        let sheet = SpriteSheet {
            name: name.to_string(),
            width: w as u32,
            height: h as u32,
            origin: Vec2::from(def.origin),
            pixel: def.pixel,
            depth: def.depth,
            frames: vec![SpriteFrame { mat: vec![0; w * h], normal: vec![[0, 0]; w * h] }],
            anims,
        };
        let animator = Biped::new(&rig).ok();
        let pose = Pose::rest(rig.len());
        let puppet = Puppet {
            sheet: 0,
            rig,
            pose,
            animator,
            shapes,
            width: w,
            height: h,
            origin: Vec2::from(def.origin),
            pixel: def.pixel,
            yaw: Quat::from_rotation_y(-def.view_yaw.to_radians()),
            outline,
            depth: vec![f32::NEG_INFINITY; w * h],
            who: vec![0; w * h],
            covers: vec![0; w * h],
            bit: 0,
            normal: vec![Vec3::Z; w * h],
            art: def.pixel_art.clone(),
            hit: vec![Vec3::ZERO; w * h],
        };
        Ok((puppet, sheet))
    }

    /// Runs the biped animator (if the rig has the standard bones). True when a foot touched down.
    pub fn animate(&mut self, input: &PuppetInput) -> bool {
        match &mut self.animator {
            Some(a) => a.animate(&self.rig, &mut self.pose, input),
            None => false,
        }
    }

    /// World-space (character-space) bone positions and rotations for the current pose.
    pub fn bones(&self) -> (Vec<Vec3>, Vec<Quat>) {
        let n = self.rig.len();
        let (mut p, mut r) = (vec![Vec3::ZERO; n], vec![Quat::IDENTITY; n]);
        for i in 0..n {
            match self.rig.parent[i] {
                None => {
                    p[i] = self.rig.at[i] + self.pose.offset;
                    r[i] = self.pose.rot[i];
                }
                Some(q) => {
                    p[i] = p[q] + r[q] * self.rig.at[i];
                    r[i] = r[q] * self.pose.rot[i];
                }
            }
        }
        (p, r)
    }

    /// Where a point on a bone (in the bone's frame) is drawn, relative to the sprite's
    /// position, for a sprite facing +x (mirror x when facing −x). For things that ride
    /// on a puppet: badges, held lights, sparks from a hand.
    pub fn locate(&self, bone: &str, local: Vec3) -> Option<Vec3> {
        let i = self.rig.find(bone)?;
        let (p, r) = self.bones();
        Some(self.yaw * (p[i] + r[i] * local))
    }

    /// Draws the current pose into a frame.
    pub fn render(&mut self) -> SpriteFrame {
        let (bp, br) = self.bones();
        self.depth.fill(f32::NEG_INFINITY);
        self.who.fill(0);
        self.covers.fill(0);
        for si in 0..self.shapes.len() {
            let s = self.shapes[si].clone();
            let (p, r) = (self.yaw * bp[s.bone], self.yaw * br[s.bone]);
            let id = si as u16 + 1;
            self.bit = 1u64 << (s.bone % 64);
            match s.prim {
                Prim::Ball { c, r: rad } => self.ball(p + r * c, rad, id),
                Prim::Limb { a, b, ra, rb } => {
                    let (a, b) = (p + r * a, p + r * b);
                    let len = (b - a).length();
                    let n = ((len / (ra.min(rb).max(0.004) * 0.3)).ceil() as usize).max(1);
                    for k in 0..=n {
                        let t = k as f32 / n as f32;
                        self.ball(a.lerp(b, t), ra + (rb - ra) * t, id);
                    }
                }
                Prim::Egg { c, r: radii, turn } => self.egg(p + r * c, Mat3::from_quat(r * turn), radii, id),
            }
        }
        if self.art.is_some() {
            return self.paint(&bp, &br);
        }
        // Materials, inner lines, outline.
        let (w, h) = (self.width, self.height);
        let mut mat = vec![0u8; w * h];
        let mut normal = vec![[0i8; 2]; w * h];
        let enc = |n: Vec3| [(n.x * 127.0).round() as i8, (n.y * 127.0).round() as i8];
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let who = self.who[i];
                if who == 0 {
                    continue;
                }
                let s = &self.shapes[who as usize - 1];
                let z = self.depth[i];
                let mut behind = false;
                for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    // A line only where another part's silhouette passes in front of this
                    // pixel (that part does not cover it), not where solids merge.
                    let other = self.who[j];
                    if other != 0 && self.covers[i] & (1u64 << (self.shapes[other as usize - 1].bone % 64)) == 0 && self.depth[j] - z > 0.03 {
                        behind = true;
                    }
                }
                mat[i] = if behind { s.mats[2] } else if s.far { s.mats[1] } else { s.mats[0] };
                normal[i] = enc(self.normal[i]);
            }
        }
        if let Some(ink) = self.outline {
            let filled: Vec<bool> = self.who.iter().map(|&k| k != 0).collect();
            for y in 0..h {
                for x in 0..w {
                    let i = y * w + x;
                    if filled[i] {
                        continue;
                    }
                    for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                            continue;
                        }
                        let j = ny as usize * w + nx as usize;
                        if filled[j] {
                            mat[i] = ink;
                            normal[i] = enc(self.normal[j]);
                            break;
                        }
                    }
                }
            }
        }
        SpriteFrame { mat, normal }
    }

    /// The pixel-art painter (see `PixelArtDef`).
    fn paint(&mut self, bp: &[Vec3], br: &[Quat]) -> SpriteFrame {
        let a = self.art.clone().expect("pixel art");
        let (w, h) = (self.width, self.height);
        let key = Vec3::from(a.light).normalize_or(Vec3::Z);
        let inv_yaw = self.yaw.inverse();
        let mut tone = vec![0u8; w * h];
        let get = |x: i32, y: i32| -> Option<usize> { (x >= 0 && y >= 0 && x < w as i32 && y < h as i32).then(|| y as usize * w + x as usize) };
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let i = y as usize * w + x as usize;
                let who = self.who[i];
                if who == 0 {
                    continue;
                }
                let s = &self.shapes[who as usize - 1];
                let n = self.normal[i];
                let mut l = n.dot(key);
                // Cloth: noise in the bone's own frame, so it stays on the surface.
                let local = br[s.bone].inverse() * (inv_yaw * self.hit[i] - bp[s.bone]);
                l += a.texture * value_noise(local / a.grain.max(0.005));
                // Parts passing in front cast a tone of shadow just beside their edge.
                let z = self.depth[i];
                'near: for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (-2, 0), (2, 0), (0, -2), (-1, -1), (1, -1)] {
                    if let Some(j) = get(x + dx, y + dy) {
                        let other = self.who[j];
                        if other != 0 && self.covers[i] & (1u64 << (self.shapes[other as usize - 1].bone % 64)) == 0 && self.depth[j] - z > 0.035 {
                            l -= 0.45;
                            break 'near;
                        }
                    }
                }
                if s.far {
                    l -= 0.22;
                }
                tone[i] = if l < a.bands[0] { 0 } else if l < a.bands[1] { 1 } else { 2 };
            }
        }
        // Clean-up: a lone pixel takes the tone its same-part neighbours agree on.
        let snapshot = tone.clone();
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let i = y as usize * w + x as usize;
                let who = self.who[i];
                if who == 0 {
                    continue;
                }
                let mut seen: Option<u8> = None;
                let mut agree = true;
                let mut count = 0;
                for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                    if let Some(j) = get(x + dx, y + dy) {
                        if self.who[j] != who {
                            continue;
                        }
                        count += 1;
                        match seen {
                            None => seen = Some(snapshot[j]),
                            Some(t) if t != snapshot[j] => agree = false,
                            _ => {}
                        }
                    }
                }
                if let (true, Some(t)) = (agree && count >= 3, seen) {
                    if t != snapshot[i] {
                        tone[i] = t;
                    }
                }
            }
        }
        let mut mat = vec![0u8; w * h];
        let mut normal = vec![[0i8; 2]; w * h];
        for i in 0..w * h {
            let who = self.who[i];
            if who == 0 {
                continue;
            }
            let s = &self.shapes[who as usize - 1];
            mat[i] = s.mats[tone[i] as usize];
            // Coarse normals: scene lamps light the figure in flat clusters too.
            let n = self.normal[i];
            let q = Vec3::new((n.x * 2.0).round() / 2.0, (n.y * 2.0).round() / 2.0, 1.0).normalize();
            let o = Vec3::Z.lerp(q, a.relief).normalize();
            normal[i] = [(o.x * 127.0).round() as i8, (o.y * 127.0).round() as i8];
        }
        if let Some(ink) = self.outline {
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    let i = y as usize * w + x as usize;
                    if self.who[i] != 0 {
                        continue;
                    }
                    for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                        if let Some(j) = get(x + dx, y + dy) {
                            if self.who[j] != 0 {
                                mat[i] = ink;
                                normal[i] = normal[j];
                                break;
                            }
                        }
                    }
                }
            }
        }
        SpriteFrame { mat, normal }
    }

    /// Pixel range covering [lo, hi] in x (metres from the feet) and in y.
    fn span(&self, lo: Vec2, hi: Vec2) -> (usize, usize, usize, usize) {
        let (px, o) = (self.pixel, self.origin);
        let x0 = ((lo.x / px + o.x - 0.5).floor().max(0.0)) as usize;
        let x1 = ((hi.x / px + o.x - 0.5).ceil().max(0.0) as usize).min(self.width.saturating_sub(1));
        let y0 = ((o.y - 0.5 - hi.y / px).floor().max(0.0)) as usize;
        let y1 = ((o.y - 0.5 - lo.y / px).ceil().max(0.0) as usize).min(self.height.saturating_sub(1));
        (x0, x1, y0, y1)
    }

    fn at(&self, x: usize, y: usize) -> Vec2 {
        Vec2::new((x as f32 + 0.5 - self.origin.x) * self.pixel, (self.origin.y - y as f32 - 0.5) * self.pixel)
    }

    fn ball(&mut self, c: Vec3, r: f32, id: u16) {
        let (x0, x1, y0, y1) = self.span(c.truncate() - Vec2::splat(r), c.truncate() + Vec2::splat(r));
        let r2 = r * r;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = self.at(x, y) - c.truncate();
                let d2 = d.length_squared();
                if d2 >= r2 {
                    continue;
                }
                let dz = (r2 - d2).sqrt();
                let i = y * self.width + x;
                self.covers[i] |= self.bit;
                if c.z + dz > self.depth[i] {
                    self.depth[i] = c.z + dz;
                    self.who[i] = id;
                    self.normal[i] = Vec3::new(d.x, d.y, dz) / r;
                    self.hit[i] = Vec3::new(c.x + d.x, c.y + d.y, c.z + dz);
                }
            }
        }
    }

    fn egg(&mut self, c: Vec3, m: Mat3, r: Vec3, id: u16) {
        let reach = r.max_element();
        let (x0, x1, y0, y1) = self.span(c.truncate() - Vec2::splat(reach), c.truncate() + Vec2::splat(reach));
        // Ray along -z from far in front; in the unit-sphere space u = S⁻¹ Mᵀ (p - c).
        let inv = Mat3::from_diagonal(r.recip()) * m.transpose();
        let d = inv * Vec3::NEG_Z;
        let a = d.length_squared();
        let z0 = c.z + reach + 1.0;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let p = self.at(x, y);
                let o = inv * (Vec3::new(p.x, p.y, z0) - c);
                let b = 2.0 * o.dot(d);
                let cc = o.length_squared() - 1.0;
                let disc = b * b - 4.0 * a * cc;
                if disc < 0.0 {
                    continue;
                }
                let t = (-b - disc.sqrt()) / (2.0 * a);
                let z = z0 - t;
                let i = y * self.width + x;
                self.covers[i] |= self.bit;
                if z > self.depth[i] {
                    let u = o + d * t;
                    self.depth[i] = z;
                    self.who[i] = id;
                    self.normal[i] = (m * (u / r)).normalize_or(Vec3::Z);
                    self.hit[i] = Vec3::new(p.x, p.y, z);
                }
            }
        }
    }
}

impl crate::world::World {
    /// Builds a puppet and its sheet; place it with `add_sprite(puppet.sheet, pos)`.
    pub fn add_puppet(&mut self, def: &PuppetDef, name: &str) -> Result<Puppet> {
        let (mut p, sheet) = Puppet::build(def, name, &mut self.palette)?;
        p.sheet = self.sprites.add_sheet(sheet);
        Ok(p)
    }

    /// Reads a `.puppet.json` file.
    pub fn load_puppet(&mut self, path: &str) -> Result<Puppet> {
        let def = PuppetDef::load(path)?;
        let name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).trim_end_matches(".json").trim_end_matches(".puppet").to_string();
        self.add_puppet(&def, &name)
    }
}

/// Smooth value noise in -1..1.
fn value_noise(p: Vec3) -> f32 {
    let hash = |x: i32, y: i32, z: i32| {
        let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ (z as u32).wrapping_mul(0xcb1a_b31f);
        h ^= h >> 13;
        h = h.wrapping_mul(0x5bd1_e995);
        h ^= h >> 15;
        (h & 0xffff) as f32 / 32767.5 - 1.0
    };
    let i = p.floor();
    let f = p - i;
    let f = f * f * (Vec3::splat(3.0) - 2.0 * f);
    let (x, y, z) = (i.x as i32, i.y as i32, i.z as i32);
    let l = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let x00 = l(hash(x, y, z), hash(x + 1, y, z), f.x);
    let x10 = l(hash(x, y + 1, z), hash(x + 1, y + 1, z), f.x);
    let x01 = l(hash(x, y, z + 1), hash(x + 1, y, z + 1), f.x);
    let x11 = l(hash(x, y + 1, z + 1), hash(x + 1, y + 1, z + 1), f.x);
    l(l(x00, x10, f.y), l(x01, x11, f.y), f.z)
}

// ---------------------------------------------------------------- biped animator

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// A pose as angles (radians; + = forwards for limbs, backwards for the body), blended
/// between moves and then written into the bones.
#[derive(Clone, Copy, Debug, Default)]
struct K {
    off: Vec3,
    pelvis: f32,
    twist: f32,
    spine: f32,
    chest: f32,
    chest_twist: f32,
    neck: f32,
    head: f32,
    head_yaw: f32,
    upper: [f32; 2],
    elbow: [f32; 2],
    hand: [f32; 2],
    thigh: [f32; 2],
    shin: [f32; 2],
    foot: [f32; 2],
    hair: f32,
}

impl K {
    fn lerp(&self, o: &K, t: f32) -> K {
        let l = |a: f32, b: f32| a + (b - a) * t;
        let l2 = |a: [f32; 2], b: [f32; 2]| [l(a[0], b[0]), l(a[1], b[1])];
        K {
            off: self.off.lerp(o.off, t),
            pelvis: l(self.pelvis, o.pelvis),
            twist: l(self.twist, o.twist),
            spine: l(self.spine, o.spine),
            chest: l(self.chest, o.chest),
            chest_twist: l(self.chest_twist, o.chest_twist),
            neck: l(self.neck, o.neck),
            head: l(self.head, o.head),
            head_yaw: l(self.head_yaw, o.head_yaw),
            upper: l2(self.upper, o.upper),
            elbow: l2(self.elbow, o.elbow),
            hand: l2(self.hand, o.hand),
            thigh: l2(self.thigh, o.thigh),
            shin: l2(self.shin, o.shin),
            foot: l2(self.foot, o.foot),
            hair: l(self.hair, o.hair),
        }
    }

    /// Key-framed moves: (time, pose) pairs, eased between.
    fn keys(keys: &[(f32, K)], t: f32) -> K {
        if t <= keys[0].0 {
            return keys[0].1;
        }
        for w in keys.windows(2) {
            if t <= w[1].0 {
                let k = smooth(0.0, 1.0, (t - w[0].0) / (w[1].0 - w[0].0).max(1e-4));
                return w[0].1.lerp(&w[1].1, k);
            }
        }
        keys[keys.len() - 1].1
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Family {
    Ground,
    Air,
    Climb,
    Hang,
    Down,
    Kneel,
    Wake,
    Sit,
}

fn family(anim: &str) -> Family {
    match anim {
        "jump" | "fall" => Family::Air,
        "climb" => Family::Climb,
        "hang" | "swing" => Family::Hang,
        "caught" => Family::Down,
        "kneel" => Family::Kneel,
        "wake" => Family::Wake,
        "sit" => Family::Sit,
        _ => Family::Ground,
    }
}

struct Bones {
    pelvis: usize,
    spine: usize,
    chest: usize,
    neck: usize,
    head: usize,
    thigh: [usize; 2],
    shin: [usize; 2],
    foot: [usize; 2],
    upper: [usize; 2],
    fore: [usize; 2],
    hand: [usize; 2],
    hair: Option<usize>,
}

/// Procedural animation for the standard skeleton: pelvis, spine, chest, neck, head,
/// thigh_l/r, shin_l/r, foot_l/r, upper_arm_l/r, forearm_l/r, hand_l/r (optional: hair).
/// `_l` is the side towards the camera when facing +x. Limbs hang straight down at rest.
pub struct Biped {
    b: Bones,
    l1: f32,
    l2: f32,
    hip: [Vec3; 2],
    pelvis_rest: Vec3,
    ankle: f32,
    phase: f32,
    last_p: [f32; 2],
    speed: f32,
    move_w: f32,
    run_w: f32,
    crouch_w: f32,
    push_w: f32,
    turn_w: f32,
    look_w: f32,
    point_w: f32,
    cower_w: f32,
    bang_w: f32,
    gaze_w: f32,
    gaze_now: f32,
    /// Where the head turns (radians; + = towards the camera, − = away), e.g. a crowd
    /// staring at the player. `None` lets the moves decide.
    pub gaze: Option<f32>,
    accel: f32,
    prev_fwd: f32,
    vy: f32,
    spring: (f32, f32),
    hair: (f32, f32),
    time: f32,
    family: Family,
    current: K,
    from: Option<K>,
    blend: f32,
    blend_len: f32,
    air_lead: usize,
}

impl Biped {
    pub fn new(rig: &Rig) -> Result<Self> {
        let f = |n: &str| rig.find(n).ok_or_else(|| anyhow!("biped: no bone '{n}'"));
        let pair = |n: &str| -> Result<[usize; 2]> { Ok([f(&format!("{n}_l"))?, f(&format!("{n}_r"))?]) };
        let b = Bones {
            pelvis: f("pelvis")?,
            spine: f("spine")?,
            chest: f("chest")?,
            neck: f("neck")?,
            head: f("head")?,
            thigh: pair("thigh")?,
            shin: pair("shin")?,
            foot: pair("foot")?,
            upper: pair("upper_arm")?,
            fore: pair("forearm")?,
            hand: pair("hand")?,
            hair: rig.find("hair"),
        };
        let l1 = rig.at[b.shin[0]].length();
        let l2 = rig.at[b.foot[0]].length();
        let pelvis_rest = rig.at[b.pelvis];
        let hip = [rig.at[b.thigh[0]], rig.at[b.thigh[1]]];
        let ankle = pelvis_rest.y + hip[0].y - l1 - l2;
        Ok(Self {
            b,
            l1,
            l2,
            hip,
            pelvis_rest,
            ankle,
            phase: 0.0,
            last_p: [0.0, 0.5],
            speed: 0.0,
            move_w: 0.0,
            run_w: 0.0,
            crouch_w: 0.0,
            push_w: 0.0,
            turn_w: 0.0,
            look_w: 0.0,
            point_w: 0.0,
            cower_w: 0.0,
            bang_w: 0.0,
            gaze_w: 0.0,
            gaze_now: 0.0,
            gaze: None,
            accel: 0.0,
            prev_fwd: 0.0,
            vy: 0.0,
            spring: (0.0, 0.0),
            hair: (0.0, 0.0),
            time: 0.0,
            family: Family::Ground,
            current: K::default(),
            from: None,
            blend: 1.0,
            blend_len: 0.2,
            air_lead: 0,
        })
    }

    /// Two-bone leg IK in the x-y plane: absolute thigh and shin angles (knee forwards).
    fn leg_ik(&self, hip: Vec2, ankle: Vec2) -> (f32, f32) {
        let v = ankle - hip;
        let d = v.length().clamp(0.05, (self.l1 + self.l2) * 0.9995);
        let tv = v.x.atan2(-v.y);
        let a = ((self.l1 * self.l1 + d * d - self.l2 * self.l2) / (2.0 * self.l1 * d)).clamp(-1.0, 1.0).acos();
        let b = ((self.l2 * self.l2 + d * d - self.l1 * self.l1) / (2.0 * self.l2 * d)).clamp(-1.0, 1.0).acos();
        (tv + a, tv - b)
    }

    /// Hip joint positions (x, y) for a pelvis offset and pitch.
    fn hips(&self, k: &K) -> [Vec2; 2] {
        let r = Quat::from_rotation_z(k.pelvis) * Quat::from_rotation_y(k.twist);
        let base = self.pelvis_rest + k.off;
        [(base + r * self.hip[0]).truncate(), (base + r * self.hip[1]).truncate()]
    }

    /// Fills thigh/shin/foot so the ankles reach `ankles` (character space, x-y).
    fn place_feet(&self, k: &mut K, ankles: [Vec2; 2], foot_abs: [f32; 2]) {
        let hips = self.hips(k);
        for s in 0..2 {
            let (t, sh) = self.leg_ik(hips[s], ankles[s]);
            k.thigh[s] = t - k.pelvis;
            k.shin[s] = sh - t;
            k.foot[s] = foot_abs[s] - sh;
        }
    }

    pub fn animate(&mut self, rig: &Rig, pose: &mut Pose, input: &PuppetInput) -> bool {
        let dt = input.dt.clamp(1e-4, 0.1);
        let ease = |rate: f32| 1.0 - (-rate * dt).exp();
        self.time += dt;
        let fam = family(input.anim);
        if fam != self.family {
            self.from = Some(self.current);
            self.blend = 0.0;
            self.blend_len = match (self.family, fam) {
                (Family::Air, Family::Ground) => 0.06,
                (_, Family::Air) => 0.09,
                (Family::Hang, _) => 0.12,
                (_, Family::Down) => 0.08,
                _ => 0.22,
            };
            if fam == Family::Air {
                // Lead with the leg that is forward now.
                self.air_lead = if (self.phase.fract()) < 0.5 { 0 } else { 1 };
            }
            self.family = fam;
        }
        let fwd = input.velocity.x * input.facing;
        self.speed += (fwd.abs() - self.speed) * ease(14.0);
        let accel = (fwd - self.prev_fwd) / dt;
        self.prev_fwd = fwd;
        self.accel += (accel.clamp(-30.0, 30.0) - self.accel) * ease(5.0);
        self.vy += (input.velocity.y - self.vy) * ease(16.0);
        if input.landed > 1.5 {
            self.spring.1 -= (input.landed * 0.11).min(1.6);
        }
        let (y, v) = self.spring;
        let v = v + (-y * 260.0 - v * 22.0) * dt;
        self.spring = (v * dt + y, v);
        self.spring.0 = self.spring.0.clamp(-0.26, 0.04);

        let mut stepped = false;
        let mut k = match fam {
            Family::Ground => self.ground(input, dt, &mut stepped),
            Family::Air => self.air(input),
            Family::Climb => self.climb(input.time / 0.8),
            Family::Hang => self.hang(input),
            Family::Down => self.down(input.time),
            Family::Kneel => self.kneel(input.time),
            Family::Wake => self.wake(input.time / 2.0),
            Family::Sit => self.sit(input.time),
        };
        // Hair lags behind the head.
        let drive = -self.accel * 0.006 + self.vy.clamp(-8.0, 8.0) * 0.02 + self.speed * 0.03;
        let (h, hv) = self.hair;
        let hv = hv + ((drive - h) * 180.0 - hv * 9.0) * dt;
        self.hair = ((h + hv * dt).clamp(-0.6, 0.6), hv);
        k.hair = self.hair.0;

        // A gaze set by the game turns the head (and a little of the neck and chest).
        let ease = |rate: f32| 1.0 - (-rate * dt).exp();
        self.gaze_w += (if self.gaze.is_some() { 1.0 } else { 0.0 } - self.gaze_w) * ease(4.0);
        if let Some(g) = self.gaze {
            self.gaze_now += (g.clamp(-1.4, 1.4) - self.gaze_now) * ease(5.0);
        }
        if self.gaze_w > 0.001 {
            let g = -self.gaze_now * self.gaze_w;
            k.head_yaw = k.head_yaw * (1.0 - self.gaze_w) + g * 0.75;
            k.chest_twist += g * 0.25;
        }
        if let Some(from) = self.from {
            self.blend += dt;
            let t = (self.blend / self.blend_len).min(1.0);
            k = from.lerp(&k, smooth(0.0, 1.0, t));
            if t >= 1.0 {
                self.from = None;
            }
        }
        self.current = k;
        self.write(rig, pose, &k);
        stepped
    }

    fn write(&self, rig: &Rig, pose: &mut Pose, k: &K) {
        let b = &self.b;
        if pose.rot.len() != rig.len() {
            *pose = Pose::rest(rig.len());
        }
        let z = Quat::from_rotation_z;
        pose.offset = k.off;
        pose.rot[b.pelvis] = z(k.pelvis) * Quat::from_rotation_y(k.twist);
        pose.rot[b.spine] = z(k.spine);
        pose.rot[b.chest] = z(k.chest) * Quat::from_rotation_y(k.chest_twist);
        pose.rot[b.neck] = z(k.neck);
        pose.rot[b.head] = Quat::from_rotation_y(k.head_yaw) * z(k.head);
        for s in 0..2 {
            let out = if s == 0 { -0.09 } else { 0.09 };
            pose.rot[b.upper[s]] = z(k.upper[s]) * Quat::from_rotation_x(out);
            pose.rot[b.fore[s]] = z(k.elbow[s]);
            pose.rot[b.hand[s]] = z(k.hand[s]);
            pose.rot[b.thigh[s]] = z(k.thigh[s]);
            pose.rot[b.shin[s]] = z(k.shin[s]);
            pose.rot[b.foot[s]] = z(k.foot[s]);
        }
        if let Some(h) = b.hair {
            pose.rot[h] = z(k.hair);
        }
    }

    /// Standing, walking, running, sneaking, pushing, skidding, landing, looking round.
    fn ground(&mut self, input: &PuppetInput, dt: f32, stepped: &mut bool) -> K {
        let ease = |rate: f32| 1.0 - (-rate * dt).exp();
        let anim = input.anim;
        let on = |b: bool| if b { 1.0 } else { 0.0 };
        self.crouch_w += (on(anim == "crouch" || anim == "sneak") - self.crouch_w) * ease(9.0);
        self.push_w += (on(anim == "push") - self.push_w) * ease(9.0);
        self.turn_w += (on(anim == "turn") - self.turn_w) * ease(22.0);
        let look = if anim == "look" { (PI * (input.time / 2.2).clamp(0.0, 1.0)).sin() } else { 0.0 };
        self.look_w += (look - self.look_w) * ease(5.0);
        self.point_w += (on(anim == "point") - self.point_w) * ease(7.0);
        self.cower_w += (on(anim == "cower") - self.cower_w) * ease(6.0);
        self.bang_w += (on(anim == "bang") - self.bang_w) * ease(8.0);
        self.move_w += (smooth(0.08, 0.45, self.speed) - self.move_w) * ease(9.0);
        self.run_w += (smooth(input.walk * 1.05, input.run * 0.92, self.speed) - self.run_w) * ease(6.0);
        let (mw, rw, cw, pw) = (self.move_w, self.run_w, self.crouch_w, self.push_w);

        // Gait: stance share and stride from speed. The pelvis sinks as far as the stride
        // needs (bent knees), up to a limit; beyond it the stride shortens and steps quicken.
        let duty = lerp(lerp(0.6, 0.37, rw), 0.7, cw.max(pw));
        let lift = lerp(0.065, 0.17, rw) * (1.0 - 0.45 * cw);
        let legs = (self.l1 + self.l2) * 0.985;
        let rest_vert = self.pelvis_rest.y + self.hip[0].y - self.ankle;
        let pose_drop = 0.018 + 0.01 * mw + 0.03 * rw + 0.2 * cw + 0.05 * pw;
        let want = (0.42 + 0.34 * self.speed).clamp(0.5, 2.3);
        let max_drop = pose_drop + 0.07 + 0.05 * rw;
        let half_max = (legs * legs - (rest_vert - max_drop).min(legs).powi(2)).max(0.0).sqrt();
        let cycle = want.min(2.0 * half_max / duty).max(0.25);
        let half_s = duty * cycle * 0.5;
        let stride_drop = (rest_vert - (legs * legs - half_s * half_s).max(0.0).sqrt()).max(0.0);
        let drop = pose_drop.max(stride_drop * mw);
        self.phase = (self.phase + self.speed * dt / cycle).fract();

        let mut k = K::default();
        // Pelvis: bob lowest at contact when walking, mid-stance when running; idle breath and sway.
        let psi = (self.phase * 2.0).fract();
        let low = lerp(0.0, duty, rw);
        let bob = -lerp(0.016, 0.04, rw) * (TAU * (psi - low)).cos() * mw + lerp(0.016, 0.0, rw) * mw;
        let breath = (TAU * self.time * 0.28).sin();
        let sway = 0.012 * (TAU * self.time * 0.11).sin() * (1.0 - mw);
        k.off = Vec3::new(-0.07 * pw + sway, -drop + bob + self.spring.0 + 0.004 * breath * (1.0 - mw), 0.0);
        let lean_speed = 0.05 * mw + 0.16 * rw;
        let lean_accel = (self.accel * 0.025).clamp(-0.22, 0.25);
        let torso = -(lean_speed + lean_accel) - 0.42 * pw - 0.32 * cw + 0.38 * self.turn_w + self.spring.0 * 1.2;
        k.pelvis = -(0.05 * rw + 0.22 * cw + 0.12 * pw) + 0.1 * self.turn_w;
        k.twist = 0.14 * (TAU * self.phase).sin() * mw * (1.0 - pw);
        k.spine = torso * 0.45;
        k.chest = torso * 0.55 + 0.02 * breath;
        k.chest_twist = -k.twist * 1.6;
        let body = k.pelvis + k.spine + k.chest;
        k.neck = -body * 0.35;
        k.head = -body * 0.45 + 0.18 * cw + 0.05 * (TAU * self.time * 0.07).sin() * (1.0 - mw) - 0.1 * self.spring.0;
        k.head_yaw = -0.95 * self.look_w;

        // Feet: planted during stance, swung forward with a lift; idle stance when still.
        let half = half_s;
        let mut ankles = [Vec2::ZERO; 2];
        let mut foot = [0.0f32; 2];
        let idle = [Vec2::new(0.05, self.ankle), Vec2::new(-0.06, self.ankle)];
        for s in 0..2 {
            let p = (self.phase + 0.5 * s as f32).fract();
            if mw > 0.4 && self.last_p[s] > 0.8 && p < 0.2 {
                *stepped = true;
            }
            self.last_p[s] = p;
            let (x, y, pitch) = if p < duty {
                let u = p / duty;
                let toe = smooth(0.72, 1.0, u) * lerp(0.35, 0.8, rw);
                (half - 2.0 * half * u, toe * 0.06, -toe)
            } else {
                let u = (p - duty) / (1.0 - duty);
                let e = smooth(0.0, 1.0, u.powf(lerp(1.0, 1.6, rw)));
                let heel = rw * 0.12 * (PI * u.min(0.6) / 0.6).sin();
                (-half + 2.0 * half * e, lift * (PI * u).sin() + heel, lerp(-0.55, 0.2, smooth(0.3, 1.0, u)))
            };
            let gait = Vec2::new(k.off.x + x - 0.05 * pw, self.ankle + y);
            ankles[s] = idle[s].lerp(gait, mw);
            foot[s] = pitch * mw;
        }
        // Skid: front foot braced ahead.
        ankles[0].x += 0.12 * self.turn_w;
        self.place_feet(&mut k, ankles, foot);

        // Arms swing against the legs (relative to the world's vertical).
        let amp = lerp(0.38, 0.95, rw) * mw * (1.0 - 0.6 * cw) * (1.0 - pw);
        for s in 0..2 {
            let sw = -(TAU * (self.phase + 0.5 * s as f32)).cos();
            let mut upper = amp * sw * if s == 0 { 1.0 } else { 0.9 } + 0.06;
            let mut elbow = 0.14 + lerp(0.18, 1.45, rw) * mw + 0.35 * sw.max(0.0) * mw;
            upper = lerp(upper, 1.32, pw);
            elbow = lerp(elbow, 0.25, pw);
            upper += 0.35 * cw + 0.85 * self.turn_w - self.spring.0 * 3.0;
            elbow += 0.45 * cw + 0.3 * self.turn_w - self.spring.0 * 3.5 + 0.03 * breath * (1.0 - mw);
            // Pointing (near arm), cowering (arms up before the face), banging on a door.
            let (pw2, cw2, bw) = (if s == 0 { self.point_w } else { 0.0 }, self.cower_w, self.bang_w);
            upper = lerp(upper, 1.45 + body, pw2);
            elbow = lerp(elbow, 0.08, pw2);
            upper = lerp(upper, 1.9 + 0.2 * s as f32, cw2);
            elbow = lerp(elbow, 1.9, cw2);
            let hit = (self.time * 8.5 + s as f32 * 1.6).sin();
            upper = lerp(upper, 1.75 + 0.35 * hit, bw);
            elbow = lerp(elbow, 0.7 + 0.45 * hit, bw);
            k.upper[s] = upper - body;
            k.elbow[s] = elbow;
            k.hand[s] = 0.15 * elbow;
        }
        // Cowering leans back and sinks; banging leans in.
        k.spine += 0.12 * self.cower_w - 0.1 * self.bang_w;
        k.chest += 0.14 * self.cower_w - 0.12 * self.bang_w;
        k.head += -0.25 * self.cower_w + 0.1 * self.point_w;
        k.off.y -= 0.05 * self.cower_w;
        k
    }

    /// Sitting on something about knee high (a bunk, a bench): hunched, hands on the knees.
    fn sit(&self, t: f32) -> K {
        let breath = (TAU * self.time * 0.25).sin();
        let seat = self.pelvis_rest.y - (self.l1 + self.l2) * 0.72;
        K {
            off: Vec3::new(-0.08, -seat, 0.0),
            pelvis: 0.05,
            spine: -0.18,
            chest: -0.14 + 0.02 * breath,
            neck: 0.1,
            head: 0.12 + 0.04 * (t * 0.3).sin(),
            thigh: [1.5, 1.42],
            shin: [-1.45, -1.3],
            foot: [-0.05, -0.12],
            upper: [0.55, 0.5],
            elbow: [0.85, 0.9],
            hand: [0.2, 0.2],
            ..K::default()
        }
    }

    fn air(&mut self, input: &PuppetInput) -> K {
        let up = smooth(-3.5, 2.0, self.vy);
        let leap = smooth(1.0, input.run.max(1.5), self.speed);
        let mut k = K { off: Vec3::new(0.0, 0.03 * up, 0.0), ..K::default() };
        k.pelvis = -0.12 * leap;
        let torso = lerp(0.06, -0.14 - 0.12 * leap, up);
        k.spine = torso * 0.45;
        k.chest = torso * 0.55;
        let body = k.pelvis + k.spine + k.chest;
        k.neck = -body * 0.3;
        k.head = -body * 0.4 + 0.18 * (1.0 - up);
        let hips = self.hips(&k);
        let lead = self.air_lead;
        let mut ankles = [Vec2::ZERO; 2];
        for s in 0..2 {
            let leading = s == lead;
            let rise = if leading { Vec2::new(0.15 + 0.12 * leap, -0.3) } else { Vec2::new(-0.12 - 0.17 * leap, -0.49) };
            let fall = if leading { Vec2::new(0.1 + 0.08 * leap, -0.53) } else { Vec2::new(-0.03 - 0.1 * leap, -0.57) };
            ankles[s] = hips[s] + fall.lerp(rise, up);
        }
        self.place_feet(&mut k, ankles, [lerp(0.15, -0.35, up), lerp(0.1, -0.5, up)]);
        let flail = smooth(-4.0, -8.0, self.vy);
        for s in 0..2 {
            let f = (self.time * 11.0 + s as f32 * 2.1).sin() * 0.35 * flail;
            let rise = if s == lead { 0.5 } else { 1.5 };
            let upper = lerp(2.0 + f, rise, up);
            k.upper[s] = upper - body;
            k.elbow[s] = lerp(0.35, 0.7, up);
            k.hand[s] = 0.1;
        }
        k
    }

    fn standing() -> K {
        K { upper: [0.06, 0.06], elbow: [0.14, 0.14], hand: [0.02, 0.02], ..K::default() }
    }

    fn climb(&self, u: f32) -> K {
        let hang = K { upper: [2.95, 2.9], elbow: [0.2, 0.2], thigh: [0.25, -0.05], shin: [-0.35, -0.2], head: 0.15, ..K::default() };
        let pull = K { pelvis: -0.2, spine: -0.15, chest: -0.15, upper: [1.9, 1.85], elbow: [1.75, 1.7], thigh: [1.65, 0.15], shin: [-2.05, -0.45], foot: [0.3, 0.1], head: 0.25, ..K::default() };
        let push = K { off: Vec3::new(0.0, -0.06, 0.0), pelvis: -0.4, spine: -0.25, chest: -0.25, upper: [0.75, 0.7], elbow: [1.2, 1.15], thigh: [1.45, -0.25], shin: [-2.2, -0.55], foot: [0.4, 0.2], head: 0.4, ..K::default() };
        K::keys(&[(0.0, hang), (0.35, pull), (0.68, push), (1.0, Self::standing())], u)
    }

    fn hang(&self, input: &PuppetInput) -> K {
        let v = input.velocity.x * input.facing;
        let swing = if input.anim == "swing" { 1.0 } else { 0.5 };
        let legs = (v * 0.16 * swing).clamp(-0.5, 0.85) + 0.08 * (self.time * 2.3).sin();
        K {
            spine: -0.04,
            chest: -0.04,
            head: 0.18,
            upper: [3.0, 2.92],
            elbow: [-0.05, 0.05],
            hand: [0.0, 0.0],
            thigh: [legs + 0.1, legs - 0.12],
            shin: [-0.3 - 0.5 * legs.max(0.0), -0.45 - 0.3 * legs.max(0.0)],
            foot: [-0.3, -0.3],
            ..K::default()
        }
    }

    fn down(&self, t: f32) -> K {
        let lie = Vec3::new(-0.3, -(self.pelvis_rest.y - 0.12), 0.0);
        let hit = K { pelvis: 0.35, spine: 0.2, chest: 0.2, head: 0.4, upper: [1.4, 1.2], elbow: [0.6, 0.5], thigh: [0.5, 0.2], shin: [-0.6, -0.3], ..K::default() };
        let flat = K { off: lie, pelvis: 1.5, spine: 0.05, chest: 0.0, head: -0.1, upper: [2.4, 2.0], elbow: [0.5, 0.3], thigh: [0.25, -0.05], shin: [-0.5, -0.15], foot: [0.6, 0.6], ..K::default() };
        K::keys(&[(0.0, Self::standing()), (0.15, hit), (0.6, flat)], t)
    }

    fn kneel(&self, t: f32) -> K {
        let knelt = K {
            off: Vec3::new(-0.02, -0.3, 0.0),
            pelvis: -0.1,
            spine: -0.18,
            chest: -0.2,
            neck: -0.05,
            head: -0.2,
            thigh: [1.35, 0.12],
            shin: [-1.45, -1.6],
            foot: [0.1, 1.2],
            upper: [0.75, 0.7],
            elbow: [2.1, 2.0],
            hand: [0.4, 0.4],
            ..K::default()
        };
        let mut k = K::keys(&[(0.0, Self::standing()), (0.6, knelt)], t / 1.0);
        if t > 0.6 {
            let bite = (TAU * (t - 0.6) / 0.7).sin().max(0.0);
            k.elbow[0] += 0.35 * bite;
            k.elbow[1] += 0.3 * bite;
            k.head -= 0.14 * bite;
        }
        k
    }

    fn wake(&self, u: f32) -> K {
        let lie_y = -(self.pelvis_rest.y - 0.12);
        let curled = K { off: Vec3::new(-0.25, lie_y, 0.0), pelvis: 1.4, spine: -0.15, chest: -0.15, head: 0.35, upper: [0.6, 0.5], elbow: [1.9, 1.8], thigh: [0.5, 0.3], shin: [-1.35, -1.15], foot: [0.3, 0.3], ..K::default() };
        let stir = K { head: -0.25, upper: [1.1, 0.9], ..curled };
        let sit = K { off: Vec3::new(-0.12, -(self.pelvis_rest.y - 0.17), 0.0), pelvis: 0.25, spine: -0.15, chest: -0.1, head: 0.05, upper: [-0.7, -0.6], elbow: [0.15, 0.15], hand: [-0.6, -0.6], thigh: [1.5, 1.35], shin: [-1.35, -1.25], foot: [0.1, 0.1], ..K::default() };
        let rise = K { off: Vec3::new(0.0, -0.27, 0.0), pelvis: -0.3, spine: -0.3, chest: -0.25, head: 0.4, upper: [0.7, 0.5], elbow: [0.6, 0.5], thigh: [1.45, 0.6], shin: [-2.0, -1.4], foot: [0.55, 0.8], ..K::default() };
        K::keys(&[(0.0, curled), (0.3, stir), (0.55, sit), (0.8, rise), (1.0, Self::standing())], u)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child() -> PuppetDef {
        serde_json::from_str(
            r##"{ "pixel": 0.02, "canvas": [64, 90], "origin": [32, 86], "outline": "ink",
            "palette": { "skin": "#d0a080", "cloth": "#806030", "ink": "#101010" },
            "bones": [
              { "name": "pelvis", "at": [0, 0.7, 0] },
              { "name": "spine", "parent": "pelvis", "at": [0, 0.05, 0] },
              { "name": "chest", "parent": "spine", "at": [0, 0.15, 0] },
              { "name": "neck", "parent": "chest", "at": [0, 0.2, 0] },
              { "name": "head", "parent": "neck", "at": [0, 0.06, 0] },
              { "name": "thigh_l", "parent": "pelvis", "at": [0, -0.04, 0.07] },
              { "name": "shin_l", "parent": "thigh_l", "at": [0, -0.32, 0] },
              { "name": "foot_l", "parent": "shin_l", "at": [0, -0.3, 0] },
              { "name": "thigh_r", "parent": "pelvis", "at": [0, -0.04, -0.07] },
              { "name": "shin_r", "parent": "thigh_r", "at": [0, -0.32, 0] },
              { "name": "foot_r", "parent": "shin_r", "at": [0, -0.3, 0] },
              { "name": "upper_arm_l", "parent": "chest", "at": [0, 0.17, 0.12] },
              { "name": "forearm_l", "parent": "upper_arm_l", "at": [0, -0.22, 0] },
              { "name": "hand_l", "parent": "forearm_l", "at": [0, -0.2, 0] },
              { "name": "upper_arm_r", "parent": "chest", "at": [0, 0.17, -0.12] },
              { "name": "forearm_r", "parent": "upper_arm_r", "at": [0, -0.22, 0] },
              { "name": "hand_r", "parent": "forearm_r", "at": [0, -0.2, 0] }
            ],
            "shapes": [
              { "bone": "head", "swatch": "skin", "ball": [0, 0.1, 0, 0.11] },
              { "bone": "chest", "swatch": "cloth", "egg": [0, 0.08, 0, 0.12, 0.17, 0.1] },
              { "bone": "thigh_l", "swatch": "cloth", "limb": [0, 0, 0, 0, -0.32, 0, 0.06, 0.05] },
              { "bone": "shin_l", "swatch": "skin", "limb": [0, 0, 0, 0, -0.3, 0, 0.045, 0.035] },
              { "bone": "thigh_r", "swatch": "cloth", "limb": [0, 0, 0, 0, -0.32, 0, 0.06, 0.05] },
              { "bone": "shin_r", "swatch": "skin", "limb": [0, 0, 0, 0, -0.3, 0, 0.045, 0.035] },
              { "bone": "upper_arm_l", "swatch": "skin", "limb": [0, 0, 0, 0, -0.22, 0, 0.035, 0.03] }
            ] }"##,
        )
        .expect("valid puppet")
    }

    fn input(anim: &str, vx: f32) -> PuppetInput<'_> {
        PuppetInput { anim, time: 0.0, velocity: Vec3::new(vx, 0.0, 0.0), facing: 1.0, grounded: true, landed: 0.0, walk: 1.8, run: 4.5, dt: 1.0 / 60.0 }
    }

    #[test]
    fn puppet_draws_with_outline_and_shading() {
        let mut pal = Palette::default();
        let (mut p, _) = Puppet::build(&child(), "c", &mut pal).unwrap();
        let f = p.render();
        let ink = pal.find("puppet c ink").unwrap();
        let skin = pal.find("puppet c skin").unwrap();
        assert!(f.mat.contains(&ink) && f.mat.contains(&skin));
        // The far leg is shaded.
        assert!(f.mat.contains(&pal.find("puppet c cloth far").unwrap()) || f.mat.contains(&pal.find("puppet c skin far").unwrap()));
    }

    #[test]
    fn walking_plants_feet_and_steps() {
        let mut pal = Palette::default();
        let (mut p, _) = Puppet::build(&child(), "c", &mut pal).unwrap();
        let foot = p.rig.find("foot_l").unwrap();
        let mut steps = 0;
        let mut xs = Vec::new();
        for i in 0..240 {
            if p.animate(&input("walk", 1.8)) {
                steps += 1;
            }
            let (bp, _) = p.bones();
            if i > 60 {
                xs.push(bp[foot].x);
            }
        }
        assert!(steps >= 4, "steps {steps}");
        // The foot goes back and forth by a stride's worth.
        let (lo, hi) = xs.iter().fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
        assert!(hi - lo > 0.2, "stride {}", hi - lo);
        // Standing still, the ankles return near the ground.
        for _ in 0..120 {
            p.animate(&input("idle", 0.0));
        }
        let (bp, _) = p.bones();
        assert!(bp[foot].y < 0.12, "ankle {}", bp[foot].y);
    }
}
