//! Pixel-art sprites lit like the rest of the world.
//!
//! A sprite is written as text (JSON): a palette of one-letter swatches (colour plus surface:
//! roughness, metal, glow) and pixel rows. Normal maps are never drawn by hand: each part
//! gets a rounded "pillow" height from its silhouette plus detail from the shading the
//! artist already put in the colours, and normals come from that. Characters are rigs:
//! parts (head, torso, upper arm, …) on bones; animations are a few keyed angles per bone or
//! a ready preset (`walk`, `run`, `idle`, `jump`, `fall`, `push`, `climb`, `land`, `caught`)
//! and are baked into pixel frames (rotated parts sampled at pixel centres, normals rotated
//! with them). Simple things can be drawn frame by frame instead (`drawn`).
//!
//! In the world a sprite is a flat card standing in the x-y plane (the 2.5D gameplay plane),
//! drawn into the G-buffer like voxels, so the sun, lamps, shadows, GI, reflections, fog
//! and post-processing all apply. Sprites with `shadow` on are also stamped into the
//! occupancy grid as a slab `depth` thick, so they cast shadows and block light beams.
//!
//! ```ignore
//! let hero = world.load_sprite("assets/hero.sprite.json")?;   // bakes all animations
//! let me = world.add_sprite(hero, Vec3::new(2.0, 1.0, 0.0));
//! world.sprites.play(me, "run");
//! world.sprites.get_mut(me).unwrap().facing = -1.0;            // face left
//! ```
//!
//! Format: `docs/sprites.md`. Preview without a game: `cargo run --release --example
//! sprite -- path.sprite.json out.png` (albedo, normals and a lit version of every frame).

use crate::material::{parse_hex, Material, Palette};
use crate::occupancy::CellBox;
use anyhow::{anyhow, bail, Context, Result};
use glam::{IVec3, Vec2, Vec3};
use serde::Deserialize;
use std::collections::BTreeMap;

pub type SheetId = usize;
pub type SpriteId = u32;

// ---------------------------------------------------------------- definition (JSON)

fn d_pixel() -> f32 {
    0.05
}
fn d_depth() -> f32 {
    0.3
}
fn d_one() -> f32 {
    1.0
}
fn d_round() -> f32 {
    2.5
}
fn d_fps() -> f32 {
    10.0
}
fn d_frames() -> usize {
    1
}
fn d_true() -> bool {
    true
}
fn d_rough() -> f32 {
    0.75
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpriteDef {
    /// Metres per pixel in the world.
    #[serde(default = "d_pixel")]
    pub pixel: f32,
    /// Frame size in pixels: [width, height].
    pub canvas: [u32; 2],
    /// The pixel (from the top-left, may be fractional) that sits at the sprite's position,
    /// usually between the feet.
    pub origin: [f32; 2],
    /// Thickness in metres of the slab stamped into the occupancy grid for shadows.
    #[serde(default = "d_depth")]
    pub depth: f32,
    /// One-character keys. "." and " " are always empty.
    pub palette: BTreeMap<String, Swatch>,
    /// A swatch key: draws a one-pixel outline of it around every frame.
    #[serde(default)]
    pub outline: Option<String>,
    /// Strength of the normal map's detail from shading (0 = only the rounded silhouette).
    #[serde(default = "d_one")]
    pub bump: f32,
    /// How many pixels in from its edge a part becomes flat (bigger = rounder).
    #[serde(default = "d_round")]
    pub round: f32,
    #[serde(default)]
    pub parts: BTreeMap<String, PartDef>,
    /// The rig: bones in any order; a bone without a parent is placed on the canvas.
    #[serde(default)]
    pub bones: Vec<BoneDef>,
    pub animations: BTreeMap<String, AnimDef>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Swatch {
    Color(String),
    Full(SwatchDef),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwatchDef {
    pub color: String,
    #[serde(default = "d_rough")]
    pub rough: f32,
    #[serde(default)]
    pub metal: f32,
    /// Emissive strength (screens, eyes, lamps).
    #[serde(default)]
    pub glow: f32,
    /// Normal points straight out (no bump), e.g. glass and screens.
    #[serde(default)]
    pub flat: bool,
    /// Raises (+) or sinks (-) these pixels in the height field, in pixels.
    #[serde(default)]
    pub height: f32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartDef {
    pub rows: Vec<String>,
    /// Point (pixels from the part's top-left) it rotates about and attaches at.
    #[serde(default)]
    pub pivot: [f32; 2],
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoneDef {
    pub name: String,
    /// Part drawn by this bone (none = an invisible joint).
    #[serde(default)]
    pub part: Option<String>,
    #[serde(default)]
    pub parent: Option<String>,
    /// Where the bone attaches: pixels in the parent's part (from its top-left), or on the
    /// canvas for a bone without a parent.
    pub at: [f32; 2],
    /// Draw order: higher is in front.
    #[serde(default)]
    pub z: f32,
    /// Rest angle in degrees, counter-clockwise.
    #[serde(default)]
    pub angle: f32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimDef {
    #[serde(default = "d_fps")]
    pub fps: f32,
    #[serde(default = "d_frames")]
    pub frames: usize,
    #[serde(default = "d_true")]
    pub looping: bool,
    /// A ready motion for the standard bones (see `PRESETS`).
    #[serde(default)]
    pub preset: Option<String>,
    /// Scales the preset's motion.
    #[serde(default = "d_one")]
    pub amount: f32,
    /// Per bone: keys over the animation (time 0..1), added to the preset.
    #[serde(default)]
    pub keys: BTreeMap<String, Track>,
    /// Hand-drawn frames (full canvas rows each) instead of the rig.
    #[serde(default)]
    pub drawn: Vec<Vec<String>>,
}

/// `[[t, degrees], …]`, or `{ "angle": [...], "x": [...], "y": [...] }` (x, y in pixels, y up).
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Track {
    Angle(Vec<[f32; 2]>),
    Full {
        #[serde(default)]
        angle: Vec<[f32; 2]>,
        #[serde(default)]
        x: Vec<[f32; 2]>,
        #[serde(default)]
        y: Vec<[f32; 2]>,
    },
}

/// Names of the motions `preset` accepts. They drive the standard bones: `hip` (root),
/// `torso`, `head`, `arm_b`/`forearm_b` (back arm), `arm_f`/`forearm_f`, `leg_b`/`shin_b`,
/// `leg_f`/`shin_f`. Limbs are drawn hanging down; positive angles swing them forwards
/// (towards +x, where the sprite faces).
pub const PRESETS: &[&str] = &["idle", "walk", "run", "jump", "fall", "land", "push", "climb", "caught", "turn", "hang", "swing", "crouch", "sneak", "kneel", "wake", "look"];

// ---------------------------------------------------------------- baked sheet

/// One baked frame: per pixel the world material id (0 = empty) and the normal's x, y
/// (sprite space: x right, y up, z towards the viewer), row by row from the top.
#[derive(Clone, Debug)]
pub struct SpriteFrame {
    pub mat: Vec<u8>,
    pub normal: Vec<[i8; 2]>,
}

#[derive(Clone, Debug)]
pub struct SpriteAnim {
    pub name: String,
    pub fps: f32,
    pub looping: bool,
    /// Indices into `SpriteSheet::frames`.
    pub frames: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct SpriteSheet {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub origin: Vec2,
    pub pixel: f32,
    pub depth: f32,
    pub frames: Vec<SpriteFrame>,
    pub anims: Vec<SpriteAnim>,
}

impl SpriteSheet {
    pub fn anim(&self, name: &str) -> Option<usize> {
        self.anims.iter().position(|a| a.name == name)
    }

    /// Size of a frame in metres.
    pub fn size(&self) -> Vec2 {
        Vec2::new(self.width as f32, self.height as f32) * self.pixel
    }
}

// ---------------------------------------------------------------- baking

struct Grid {
    w: i32,
    h: i32,
    /// Index into the swatch list + 1 (0 = empty).
    px: Vec<u8>,
}

impl Grid {
    fn parse(rows: &[String], keys: &BTreeMap<char, u8>, what: &str) -> Result<Grid> {
        let h = rows.len() as i32;
        let w = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0) as i32;
        let mut px = vec![0u8; (w * h) as usize];
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.chars().enumerate() {
                if c == '.' || c == ' ' {
                    continue;
                }
                let k = keys.get(&c).ok_or_else(|| anyhow!("{what}: '{c}' (row {y}, column {x}) is not in the palette"))?;
                px[y * w as usize + x] = *k;
            }
        }
        Ok(Grid { w, h, px })
    }

    fn get(&self, x: i32, y: i32) -> u8 {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            0
        } else {
            self.px[(y * self.w + x) as usize]
        }
    }
}

struct Swatches {
    mats: Vec<u8>,
    lum: Vec<f32>,
    flat: Vec<bool>,
    height: Vec<f32>,
}

/// A part with its normals worked out (sprite space, y up).
struct Part {
    grid: Grid,
    pivot: Vec2,
    normal: Vec<Vec3>,
}

fn lum_of(hex: &str) -> f32 {
    let [r, g, b] = parse_hex(hex).unwrap_or([128, 128, 128]);
    (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0
}

/// Normals of a pixel grid: a pillow from the distance to the silhouette edge, plus detail
/// from the swatches' brightness (dark = lower) and explicit heights.
fn normals(grid: &Grid, sw: &Swatches, round: f32, bump: f32) -> Vec<Vec3> {
    let (w, h) = (grid.w, grid.h);
    // Chamfer distance to the nearest empty pixel (outside counts as empty).
    let mut dist: Vec<f32> = grid.px.iter().map(|&p| if p != 0 { 1e6 } else { 0.0 }).collect();
    let at = |d: &Vec<f32>, x: i32, y: i32| if x < 0 || y < 0 || x >= w || y >= h { 0.0 } else { d[(y * w + x) as usize] };
    for pass in 0..2 {
        let (ys, xs, s): (Vec<i32>, Vec<i32>, i32) = if pass == 0 { ((0..h).collect(), (0..w).collect(), -1) } else { ((0..h).rev().collect(), (0..w).rev().collect(), 1) };
        for &y in &ys {
            for &x in &xs {
                let i = (y * w + x) as usize;
                if dist[i] == 0.0 {
                    continue;
                }
                let v = dist[i].min(at(&dist, x + s, y) + 1.0).min(at(&dist, x, y + s) + 1.0).min(at(&dist, x + s, y + s) + 1.41).min(at(&dist, x - s, y + s) + 1.41);
                dist[i] = v;
            }
        }
    }
    let mut mean = 0.0;
    let mut count = 0.0;
    for &p in &grid.px {
        if p != 0 {
            mean += sw.lum[p as usize - 1];
            count += 1.0;
        }
    }
    let mean = if count > 0.0 { mean / count } else { 0.5 };
    let round = round.max(0.5);
    let height = |x: i32, y: i32| -> f32 {
        let p = grid.get(x, y);
        if p == 0 {
            return 0.0;
        }
        let d = (dist[(y * w + x) as usize] - 0.5).max(0.0);
        let k = (d / round).min(1.0);
        let pillow = (1.0 - (1.0 - k) * (1.0 - k)).sqrt() * round;
        pillow + (sw.lum[p as usize - 1] - mean) * 3.0 * bump + sw.height[p as usize - 1]
    };
    let mut out = vec![Vec3::Z; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let p = grid.get(x, y);
            if p == 0 || sw.flat[p as usize - 1] {
                continue;
            }
            let hc = height(x, y);
            // Neighbours outside the shape count as a drop to zero.
            let hx = |dx: i32| if grid.get(x + dx, y) != 0 { height(x + dx, y) } else { hc - 1.0 };
            let hy = |dy: i32| if grid.get(x, y + dy) != 0 { height(x, y + dy) } else { hc - 1.0 };
            let dx = (hx(1) - hx(-1)) * 0.5;
            let dy_img = (hy(1) - hy(-1)) * 0.5;
            // Image y runs down; sprite space y runs up.
            out[(y * w + x) as usize] = Vec3::new(-dx, dy_img, 1.0).normalize();
        }
    }
    out
}

fn rot(v: Vec2, deg: f32) -> Vec2 {
    let (s, c) = deg.to_radians().sin_cos();
    Vec2::new(v.x * c - v.y * s, v.x * s + v.y * c)
}

/// Smoothly interpolated value of keys `[[t, v], …]` at time `t` (0..1).
fn sample(keys: &[[f32; 2]], t: f32, looping: bool) -> f32 {
    match keys.len() {
        0 => 0.0,
        1 => keys[0][1],
        _ => {
            let n = keys.len();
            for i in 0..n {
                let (a, b) = (keys[i], keys[(i + 1) % n]);
                let b_t = if i + 1 == n { if looping { b[0] + 1.0 } else { return a[1] } } else { b[0] };
                if t >= a[0] && t <= b_t {
                    let f = ((t - a[0]) / (b_t - a[0]).max(1e-6)).clamp(0.0, 1.0);
                    let f = 0.5 - 0.5 * (f * std::f32::consts::PI).cos();
                    return a[1] + (b[1] - a[1]) * f;
                }
            }
            // Before the first key: wrap from the last one when looping.
            if looping {
                let (a, b) = (keys[n - 1], keys[0]);
                let span = b[0] + 1.0 - a[0];
                let f = ((t + 1.0 - a[0]) / span.max(1e-6)).clamp(0.0, 1.0);
                let f = 0.5 - 0.5 * (f * std::f32::consts::PI).cos();
                a[1] + (b[1] - a[1]) * f
            } else {
                keys[0][1]
            }
        }
    }
}

/// (angle in degrees, x, y offsets in pixels) of the standard bones for a preset at time `t`.
/// Cycles (walk, run, sneak, idle, swing) run over t = 0..1; one-shots (land, climb, turn,
/// kneel, wake, caught) go from their first pose to their last.
fn preset_pose(name: &str, bone: &str, t: f32, k: f32) -> (f32, f32, f32) {
    use std::f32::consts::{PI, TAU};
    let ph = t * TAU;
    let s = ph.sin();
    let c = ph.cos();
    // Knee bend for a leg whose swing phase is `p`: the knee folds while the leg comes
    // forward and is nearly straight on contact.
    let knee = |p: f32, amount: f32, base: f32| -(base + amount * (p + 0.35).cos().max(0.0).powf(1.4));
    let ease = |x: f32| x * x * (3.0 - 2.0 * x);
    let e = ease(t.clamp(0.0, 1.0));
    let pose = match (name, bone) {
        ("idle", "hip") => (0.0, 0.0, -0.4 + 0.4 * c),
        ("idle", "torso") => (0.8 * s, 0.0, 0.0),
        ("idle", "head") => (-1.5 * s + 1.0 * (ph * 0.5).sin(), 0.0, 0.0),
        ("idle", "arm_f") => (3.0 + 1.5 * s, 0.0, 0.0),
        ("idle", "arm_b") => (2.0 - 1.5 * s, 0.0, 0.0),
        ("idle", "forearm_f") | ("idle", "forearm_b") => (8.0 + 2.0 * s, 0.0, 0.0),
        ("idle", "leg_f") => (3.0, 0.0, 0.0),
        ("idle", "leg_b") => (-3.0, 0.0, 0.0),

        // Walk: contact (legs apart, lowest), passing (legs together, highest).
        ("walk", "hip") => (0.0, 0.0, 0.7 - 1.5 * s.abs()),
        ("walk", "torso") => (-3.0 + 1.2 * (2.0 * ph).cos(), 0.0, 0.0),
        ("walk", "head") => (2.5 - 1.2 * (2.0 * ph).cos(), 0.0, 0.0),
        ("walk", "leg_f") => (26.0 * s + 2.0, 0.0, 0.0),
        ("walk", "shin_f") => (knee(ph, 40.0, 4.0), 0.0, 0.0),
        ("walk", "leg_b") => (-26.0 * s + 2.0, 0.0, 0.0),
        ("walk", "shin_b") => (knee(ph + PI, 40.0, 4.0), 0.0, 0.0),
        ("walk", "arm_f") => (-22.0 * s + 2.0, 0.0, 0.0),
        ("walk", "forearm_f") => (12.0 + 16.0 * (-s).max(0.0), 0.0, 0.0),
        ("walk", "arm_b") => (22.0 * s + 2.0, 0.0, 0.0),
        ("walk", "forearm_b") => (12.0 + 16.0 * s.max(0.0), 0.0, 0.0),

        // Run: a flight phase at passing, strong knee drive, pumping arms.
        ("run", "hip") => (0.0, 0.0, 1.8 - 2.8 * s.abs()),
        ("run", "torso") => (-12.0 + 2.0 * (2.0 * ph).cos(), 0.0, 0.0),
        ("run", "head") => (8.0 - 2.0 * (2.0 * ph).cos(), 0.0, 0.0),
        ("run", "leg_f") => (46.0 * s + 10.0, 0.0, 0.0),
        ("run", "shin_f") => (knee(ph, 95.0, 12.0), 0.0, 0.0),
        ("run", "leg_b") => (-46.0 * s + 10.0, 0.0, 0.0),
        ("run", "shin_b") => (knee(ph + PI, 95.0, 12.0), 0.0, 0.0),
        ("run", "arm_f") => (-48.0 * s + 8.0, 0.0, 0.0),
        ("run", "forearm_f") => (70.0 + 15.0 * (-s).max(0.0), 0.0, 0.0),
        ("run", "arm_b") => (48.0 * s + 8.0, 0.0, 0.0),
        ("run", "forearm_b") => (70.0 + 15.0 * s.max(0.0), 0.0, 0.0),

        // Crouched: low, leaning, ready. Sneak walks like that.
        ("crouch", "hip") | ("sneak", "hip") => (0.0, 0.0, -7.0 + if name == "sneak" { 0.6 - 1.2 * s.abs() } else { 0.4 * c }),
        ("crouch", "torso") | ("sneak", "torso") => (-24.0, 0.0, 0.0),
        ("crouch", "head") | ("sneak", "head") => (18.0, 0.0, 0.0),
        ("crouch", "leg_f") => (68.0, 0.0, 0.0),
        ("crouch", "shin_f") => (-112.0, 0.0, 0.0),
        ("crouch", "leg_b") => (40.0, 0.0, 0.0),
        ("crouch", "shin_b") => (-100.0, 0.0, 0.0),
        ("sneak", "leg_f") => (55.0 + 22.0 * s, 0.0, 0.0),
        ("sneak", "shin_f") => (-100.0 + 25.0 * (-s).max(0.0), 0.0, 0.0),
        ("sneak", "leg_b") => (55.0 - 22.0 * s, 0.0, 0.0),
        ("sneak", "shin_b") => (-100.0 + 25.0 * s.max(0.0), 0.0, 0.0),
        ("crouch", "arm_f") | ("sneak", "arm_f") => (35.0 + if name == "sneak" { 8.0 * s } else { 0.0 }, 0.0, 0.0),
        ("crouch", "arm_b") | ("sneak", "arm_b") => (20.0 - if name == "sneak" { 8.0 * s } else { 0.0 }, 0.0, 0.0),
        ("crouch", "forearm_f") | ("crouch", "forearm_b") | ("sneak", "forearm_f") | ("sneak", "forearm_b") => (40.0, 0.0, 0.0),

        // Jump: takes off with arms thrown up, knees tucking.
        ("jump", "hip") => (0.0, 0.0, 0.5),
        ("jump", "torso") => (-6.0, 0.0, 0.0),
        ("jump", "head") => (4.0, 0.0, 0.0),
        ("jump", "leg_f") => (50.0 + 6.0 * t, 0.0, 0.0),
        ("jump", "shin_f") => (-70.0 - 10.0 * t, 0.0, 0.0),
        ("jump", "leg_b") => (-15.0, 0.0, 0.0),
        ("jump", "shin_b") => (-40.0, 0.0, 0.0),
        ("jump", "arm_f") => (135.0 + 8.0 * t, 0.0, 0.0),
        ("jump", "forearm_f") => (20.0, 0.0, 0.0),
        ("jump", "arm_b") => (-35.0, 0.0, 0.0),
        ("jump", "forearm_b") => (35.0, 0.0, 0.0),

        ("fall", "torso") => (2.0, 0.0, 0.0),
        ("fall", "head") => (-8.0, 0.0, 0.0),
        ("fall", "leg_f") => (25.0 + 8.0 * s, 0.0, 0.0),
        ("fall", "shin_f") => (-35.0 - 8.0 * c, 0.0, 0.0),
        ("fall", "leg_b") => (-8.0 - 8.0 * s, 0.0, 0.0),
        ("fall", "shin_b") => (-18.0 + 6.0 * c, 0.0, 0.0),
        ("fall", "arm_f") => (105.0 + 14.0 * s, 0.0, 0.0),
        ("fall", "forearm_f") => (25.0, 0.0, 0.0),
        ("fall", "arm_b") => (-105.0 - 14.0 * s, 0.0, 0.0),
        ("fall", "forearm_b") => (-25.0, 0.0, 0.0),

        // Landing: absorbs the fall, then springs back.
        ("land", "hip") => (0.0, 0.0, -4.0 * (1.0 - e)),
        ("land", "torso") => (-20.0 * (1.0 - e), 0.0, 0.0),
        ("land", "head") => (12.0 * (1.0 - e), 0.0, 0.0),
        ("land", "leg_f") => (45.0 * (1.0 - e), 0.0, 0.0),
        ("land", "shin_f") => (-80.0 * (1.0 - e), 0.0, 0.0),
        ("land", "leg_b") => (30.0 * (1.0 - e), 0.0, 0.0),
        ("land", "shin_b") => (-70.0 * (1.0 - e), 0.0, 0.0),
        ("land", "arm_f") => (40.0 * (1.0 - e), 0.0, 0.0),
        ("land", "arm_b") => (-30.0 * (1.0 - e), 0.0, 0.0),
        ("land", "forearm_f") | ("land", "forearm_b") => (30.0 * (1.0 - e), 0.0, 0.0),

        // Turning at speed: plants the front foot and leans back.
        ("turn", "hip") => (0.0, 0.0, -2.0 * (t * PI).sin()),
        ("turn", "torso") => (16.0 * (t * PI).sin(), 0.0, 0.0),
        ("turn", "head") => (-8.0 * (t * PI).sin(), 0.0, 0.0),
        ("turn", "leg_f") => (38.0, 0.0, 0.0),
        ("turn", "shin_f") => (-6.0, 0.0, 0.0),
        ("turn", "leg_b") => (-20.0, 0.0, 0.0),
        ("turn", "shin_b") => (-45.0, 0.0, 0.0),
        ("turn", "arm_f") => (-40.0 + 70.0 * e, 0.0, 0.0),
        ("turn", "arm_b") => (60.0 - 50.0 * e, 0.0, 0.0),
        ("turn", "forearm_f") | ("turn", "forearm_b") => (35.0, 0.0, 0.0),

        ("push", "hip") => (0.0, -1.0, -1.5 - 0.6 * s.abs()),
        ("push", "torso") => (-30.0, 0.0, 0.0),
        ("push", "head") => (20.0, 0.0, 0.0),
        ("push", "leg_f") => (18.0 * s + 16.0, 0.0, 0.0),
        ("push", "shin_f") => (knee(ph, 35.0, 18.0), 0.0, 0.0),
        ("push", "leg_b") => (-18.0 * s - 14.0, 0.0, 0.0),
        ("push", "shin_b") => (knee(ph + PI, 35.0, 8.0), 0.0, 0.0),
        ("push", "arm_f") => (98.0 + 3.0 * s, 0.0, 0.0),
        ("push", "forearm_f") => (-25.0, 0.0, 0.0),
        ("push", "arm_b") => (94.0 - 3.0 * s, 0.0, 0.0),
        ("push", "forearm_b") => (-20.0, 0.0, 0.0),

        // Hanging from a rope or an edge; swinging pumps the legs.
        ("hang", "arm_f") | ("hang", "arm_b") | ("swing", "arm_f") | ("swing", "arm_b") => (172.0, 0.0, 0.0),
        ("hang", "forearm_f") | ("hang", "forearm_b") | ("swing", "forearm_f") | ("swing", "forearm_b") => (-6.0, 0.0, 0.0),
        ("hang", "torso") => (2.0 * s, 0.0, 0.0),
        ("hang", "leg_f") => (6.0 + 6.0 * s, 0.0, 0.0),
        ("hang", "leg_b") => (-4.0 - 6.0 * s, 0.0, 0.0),
        ("hang", "shin_f") | ("hang", "shin_b") => (-12.0, 0.0, 0.0),
        ("swing", "torso") => (-6.0 * s, 0.0, 0.0),
        ("swing", "leg_f") => (30.0 * s + 15.0, 0.0, 0.0),
        ("swing", "shin_f") => (-40.0 - 30.0 * s.max(0.0), 0.0, 0.0),
        ("swing", "leg_b") => (30.0 * s + 5.0, 0.0, 0.0),
        ("swing", "shin_b") => (-30.0 - 30.0 * s.max(0.0), 0.0, 0.0),

        ("climb", "hip") => (0.0, 0.0, (t * 3.0).min(1.0) * 4.0 - 4.0),
        ("climb", "torso") => (-25.0 * (t * PI).sin(), 0.0, 0.0),
        ("climb", "head") => (10.0 * (t * PI).sin(), 0.0, 0.0),
        ("climb", "arm_f") | ("climb", "arm_b") => (170.0 - 150.0 * e, 0.0, 0.0),
        ("climb", "forearm_f") | ("climb", "forearm_b") => (-10.0 - 60.0 * (t * PI).sin(), 0.0, 0.0),
        ("climb", "leg_f") => (85.0 * (t * PI).sin(), 0.0, 0.0),
        ("climb", "shin_f") => (-95.0 * (t * PI).sin(), 0.0, 0.0),
        ("climb", "leg_b") => (-10.0 + 20.0 * e, 0.0, 0.0),
        ("climb", "shin_b") => (-35.0 * (t * PI).sin(), 0.0, 0.0),

        // Kneel (to pick up, to eat): down onto one knee, hands come to the mouth.
        ("kneel", "hip") => (0.0, 0.0, -10.0 * e),
        ("kneel", "torso") => (-18.0 * e + 8.0 * ease(((t - 0.6) / 0.4).clamp(0.0, 1.0)), 0.0, 0.0),
        ("kneel", "head") => (10.0 * e, 0.0, 0.0),
        ("kneel", "leg_f") => (85.0 * e, 0.0, 0.0),
        ("kneel", "shin_f") => (-95.0 * e, 0.0, 0.0),
        ("kneel", "leg_b") => (-5.0 * e, 0.0, 0.0),
        ("kneel", "shin_b") => (-115.0 * e, 0.0, 0.0),
        ("kneel", "arm_f") => (55.0 * e + 40.0 * ease(((t - 0.6) / 0.4).clamp(0.0, 1.0)), 0.0, 0.0),
        ("kneel", "forearm_f") => (40.0 * e + 80.0 * ease(((t - 0.6) / 0.4).clamp(0.0, 1.0)), 0.0, 0.0),
        ("kneel", "arm_b") => (35.0 * e, 0.0, 0.0),
        ("kneel", "forearm_b") => (50.0 * e, 0.0, 0.0),

        // Getting up from the ground: curled, onto a knee, up, a stagger.
        ("wake", "hip") => (0.0, 0.0, -14.0 * (1.0 - e)),
        ("wake", "torso") => (-55.0 * (1.0 - e) + 5.0 * (t * TAU * 1.5).sin() * (1.0 - t), 0.0, 0.0),
        ("wake", "head") => (30.0 * (1.0 - e) - 6.0 * (t * TAU).sin() * (1.0 - t), 0.0, 0.0),
        ("wake", "leg_f") => (95.0 * (1.0 - e), 0.0, 0.0),
        ("wake", "shin_f") => (-125.0 * (1.0 - e), 0.0, 0.0),
        ("wake", "leg_b") => (70.0 * (1.0 - e), 0.0, 0.0),
        ("wake", "shin_b") => (-130.0 * (1.0 - e), 0.0, 0.0),
        ("wake", "arm_f") => (60.0 * (1.0 - e) + 10.0 * (t * PI).sin(), 0.0, 0.0),
        ("wake", "arm_b") => (40.0 * (1.0 - e), 0.0, 0.0),
        ("wake", "forearm_f") | ("wake", "forearm_b") => (30.0 * (1.0 - e), 0.0, 0.0),

        // Looking around while idle: the head tilts up, then over the shoulder.
        ("look", "head") => (18.0 * (t * PI).sin().powi(2) - 10.0 * (t * TAU).sin().max(0.0), 0.0, 0.0),
        ("look", "torso") => (3.0 * (t * PI).sin(), 0.0, 0.0),
        ("look", "arm_f") | ("look", "arm_b") => (3.0, 0.0, 0.0),
        ("look", "forearm_f") | ("look", "forearm_b") => (8.0, 0.0, 0.0),

        ("caught", "hip") => (0.0, 0.0, -7.0 * e),
        ("caught", "torso") => (10.0 * e, 0.0, 0.0),
        ("caught", "head") => (-18.0 * e, 0.0, 0.0),
        ("caught", "arm_f") => (150.0 * (1.0 - e) + 10.0, 0.0, 0.0),
        ("caught", "arm_b") => (-120.0 * (1.0 - e), 0.0, 0.0),
        ("caught", "forearm_f") | ("caught", "forearm_b") => (25.0, 0.0, 0.0),
        ("caught", "leg_f") => (85.0 * e, 0.0, 0.0),
        ("caught", "shin_f") => (-95.0 * e, 0.0, 0.0),
        ("caught", "leg_b") => (-20.0 * e, 0.0, 0.0),
        ("caught", "shin_b") => (-110.0 * e, 0.0, 0.0),
        _ => (0.0, 0.0, 0.0),
    };
    (pose.0 * k, pose.1 * k, pose.2 * k)
}

/// Bakes a definition into frames. Swatches become world materials (one per swatch,
/// named "sprite <name> <key>") in `palette`.
pub fn bake(def: &SpriteDef, name: &str, palette: &mut Palette) -> Result<SpriteSheet> {
    let (cw, ch) = (def.canvas[0] as i32, def.canvas[1] as i32);
    if cw <= 0 || ch <= 0 || cw > 512 || ch > 512 {
        bail!("{name}: canvas must be 1..512 pixels each way");
    }
    // Swatches → world materials.
    let mut keys: BTreeMap<char, u8> = BTreeMap::new();
    let mut sw = Swatches { mats: Vec::new(), lum: Vec::new(), flat: Vec::new(), height: Vec::new() };
    for (k, s) in &def.palette {
        let mut chars = k.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else { bail!("{name}: palette key '{k}' must be one character") };
        if c == '.' || c == ' ' {
            bail!("{name}: '.' and ' ' mean empty and cannot be palette keys");
        }
        let d = match s {
            Swatch::Color(color) => SwatchDef { color: color.clone(), rough: d_rough(), metal: 0.0, glow: 0.0, flat: false, height: 0.0 },
            Swatch::Full(d) => d.clone(),
        };
        if parse_hex(&d.color).is_none() {
            bail!("{name}: swatch '{c}' has a bad colour '{}' (use \"#rrggbb\")", d.color);
        }
        let m = palette.add(Material::new(&format!("sprite {name} {c}"), &d.color).rough(d.rough).metal(d.metal).glow(d.glow));
        sw.mats.push(m);
        sw.lum.push(lum_of(&d.color));
        sw.flat.push(d.flat);
        sw.height.push(d.height);
        keys.insert(c, sw.mats.len() as u8);
    }
    let outline = match &def.outline {
        Some(k) => Some(*keys.get(&k.chars().next().unwrap_or(' ')).ok_or_else(|| anyhow!("{name}: outline '{k}' is not in the palette"))?),
        None => None,
    };

    let mut parts: BTreeMap<String, Part> = BTreeMap::new();
    for (pname, p) in &def.parts {
        let grid = Grid::parse(&p.rows, &keys, &format!("{name} part '{pname}'"))?;
        let normal = normals(&grid, &sw, def.round, def.bump);
        parts.insert(pname.clone(), Part { grid, pivot: Vec2::from(p.pivot), normal });
    }
    for b in &def.bones {
        if let Some(p) = &b.part {
            if !parts.contains_key(p) {
                bail!("{name}: bone '{}' uses unknown part '{p}'", b.name);
            }
        }
        if let Some(p) = &b.parent {
            if !def.bones.iter().any(|x| &x.name == p) {
                bail!("{name}: bone '{}' has unknown parent '{p}'", b.name);
            }
        }
    }
    // Parents before children.
    let mut order: Vec<usize> = Vec::new();
    while order.len() < def.bones.len() {
        let before = order.len();
        for (i, b) in def.bones.iter().enumerate() {
            if order.contains(&i) {
                continue;
            }
            let ready = b.parent.as_ref().is_none_or(|p| order.iter().any(|&j| &def.bones[j].name == p));
            if ready {
                order.push(i);
            }
        }
        if order.len() == before {
            bail!("{name}: bones form a loop");
        }
    }

    let mut sheet = SpriteSheet {
        name: name.into(),
        width: cw as u32,
        height: ch as u32,
        origin: Vec2::from(def.origin),
        pixel: def.pixel,
        depth: def.depth,
        frames: Vec::new(),
        anims: Vec::new(),
    };
    for (aname, a) in &def.animations {
        if let Some(p) = &a.preset {
            if !PRESETS.contains(&p.as_str()) {
                bail!("{name}: animation '{aname}' has unknown preset '{p}'; presets: {}", PRESETS.join(", "));
            }
        }
        for bone in a.keys.keys() {
            if !def.bones.iter().any(|b| &b.name == bone) {
                bail!("{name}: animation '{aname}' keys unknown bone '{bone}'");
            }
        }
        let mut frames = Vec::new();
        if !a.drawn.is_empty() {
            for (i, rows) in a.drawn.iter().enumerate() {
                let grid = Grid::parse(rows, &keys, &format!("{name} animation '{aname}' frame {i}"))?;
                let normal = normals(&grid, &sw, def.round, def.bump);
                let part = Part { grid, pivot: Vec2::ZERO, normal };
                let mut f = Canvas::new(cw, ch);
                f.draw(&part, Vec2::new(0.0, ch as f32), 0.0, &sw);
                frames.push(f.finish(outline, &sw));
            }
        } else {
            if def.bones.is_empty() {
                bail!("{name}: animation '{aname}' has no `drawn` frames and the sprite has no bones");
            }
            let n = a.frames.max(1);
            for i in 0..n {
                let t = if a.looping { i as f32 / n as f32 } else if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 };
                // Bone transforms: position (canvas pixels, y up) and angle.
                let mut tf: BTreeMap<&str, (Vec2, f32)> = BTreeMap::new();
                for &bi in &order {
                    let b = &def.bones[bi];
                    let (mut ang, mut ox, mut oy) = a.preset.as_deref().map_or((0.0, 0.0, 0.0), |p| preset_pose(p, &b.name, t, a.amount));
                    if let Some(tr) = a.keys.get(&b.name) {
                        match tr {
                            Track::Angle(k) => ang += sample(k, t, a.looping),
                            Track::Full { angle, x, y } => {
                                ang += sample(angle, t, a.looping);
                                ox += sample(x, t, a.looping);
                                oy += sample(y, t, a.looping);
                            }
                        }
                    }
                    let (pos, angle) = match &b.parent {
                        None => (Vec2::new(b.at[0], ch as f32 - b.at[1]) + Vec2::new(ox, oy), b.angle + ang),
                        Some(p) => {
                            let (ppos, pang) = tf[p.as_str()];
                            let pb = def.bones.iter().find(|x| &x.name == p).expect("checked");
                            let pivot = pb.part.as_ref().map_or(Vec2::ZERO, |pp| parts[pp].pivot);
                            let rel = Vec2::new(b.at[0] - pivot.x, pivot.y - b.at[1]) + Vec2::new(ox, oy);
                            (ppos + rot(rel, pang), pang + b.angle + ang)
                        }
                    };
                    tf.insert(&b.name, (pos, angle));
                }
                let mut f = Canvas::new(cw, ch);
                let mut draw: Vec<&BoneDef> = def.bones.iter().filter(|b| b.part.is_some()).collect();
                draw.sort_by(|x, y| x.z.total_cmp(&y.z));
                for b in draw {
                    let (pos, angle) = tf[b.name.as_str()];
                    f.draw(&parts[b.part.as_ref().expect("filtered")], pos, angle, &sw);
                }
                frames.push(f.finish(outline, &sw));
            }
        }
        let first = sheet.frames.len();
        let count = frames.len();
        sheet.frames.extend(frames);
        sheet.anims.push(SpriteAnim { name: aname.clone(), fps: a.fps.max(0.1), looping: a.looping, frames: (first..first + count).collect() });
    }
    Ok(sheet)
}

/// A frame being put together.
struct Canvas {
    w: i32,
    h: i32,
    /// Swatch index + 1 per pixel.
    px: Vec<u8>,
    normal: Vec<Vec3>,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Self {
        Self { w, h, px: vec![0; (w * h) as usize], normal: vec![Vec3::Z; (w * h) as usize] }
    }

    /// Draws `part` with its pivot at `pos` (canvas pixels, y up), rotated by `angle` degrees.
    fn draw(&mut self, part: &Part, pos: Vec2, angle: f32, _sw: &Swatches) {
        let g = &part.grid;
        // Canvas box the rotated part can cover.
        let corners = [Vec2::ZERO, Vec2::new(g.w as f32, 0.0), Vec2::new(0.0, g.h as f32), Vec2::new(g.w as f32, g.h as f32)];
        let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        for c in corners {
            let local = Vec2::new(c.x - part.pivot.x, part.pivot.y - c.y);
            let p = pos + rot(local, angle);
            lo = lo.min(p);
            hi = hi.max(p);
        }
        let (x0, x1) = ((lo.x.floor() as i32 - 1).max(0), (hi.x.ceil() as i32 + 1).min(self.w - 1));
        let (y0u, y1u) = (lo.y.floor() as i32 - 1, hi.y.ceil() as i32 + 1);
        for yu in y0u..=y1u {
            let y = self.h - 1 - yu; // image row
            if y < 0 || y >= self.h {
                continue;
            }
            for x in x0..=x1 {
                let c = Vec2::new(x as f32 + 0.5, yu as f32 + 0.5);
                let local = rot(c - pos, -angle);
                let (ix, iy) = ((local.x + part.pivot.x).floor() as i32, (part.pivot.y - local.y).floor() as i32);
                let p = g.get(ix, iy);
                if p == 0 {
                    continue;
                }
                let n = part.normal[(iy * g.w + ix) as usize];
                let nr = rot(Vec2::new(n.x, n.y), angle);
                let i = (y * self.w + x) as usize;
                self.px[i] = p;
                self.normal[i] = Vec3::new(nr.x, nr.y, n.z);
            }
        }
    }

    fn finish(mut self, outline: Option<u8>, sw: &Swatches) -> SpriteFrame {
        if let Some(o) = outline {
            let src = self.px.clone();
            let get = |x: i32, y: i32| if x < 0 || y < 0 || x >= self.w || y >= self.h { 0 } else { src[(y * self.w + x) as usize] };
            for y in 0..self.h {
                for x in 0..self.w {
                    if get(x, y) != 0 {
                        continue;
                    }
                    let mut dir = Vec2::ZERO;
                    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        if get(x + dx, y + dy) != 0 {
                            dir -= Vec2::new(dx as f32, -dy as f32);
                        }
                    }
                    if dir != Vec2::ZERO {
                        let i = (y * self.w + x) as usize;
                        self.px[i] = o;
                        let d = dir.normalize() * 0.75;
                        self.normal[i] = Vec3::new(d.x, d.y, 0.66).normalize();
                    }
                }
            }
        }
        let mat = self.px.iter().map(|&p| if p == 0 { 0 } else { sw.mats[p as usize - 1] }).collect();
        let normal = self.normal.iter().map(|n| [(n.x * 127.0).round() as i8, (n.y * 127.0).round() as i8]).collect();
        SpriteFrame { mat, normal }
    }
}

// ---------------------------------------------------------------- sprites in the world

#[derive(Clone, Debug)]
pub struct Sprite {
    pub sheet: SheetId,
    /// Where the sheet's `origin` pixel sits (usually the feet).
    pub pos: Vec3,
    /// 1 = facing right (+x) as drawn, -1 = mirrored.
    pub facing: f32,
    pub scale: f32,
    pub visible: bool,
    /// Stamped into the occupancy grid: casts shadows, blocks light beams.
    pub shadow: bool,
    /// Animation speed multiplier.
    pub speed: f32,
    /// Degrees the card leans about the sprite's position (counter-clockwise), e.g. into a run.
    pub tilt: f32,
    /// Scale of the card about the sprite's position: (1, 1) as drawn; (1.1, 0.85) squashed.
    pub squash: Vec2,
    pub(crate) anim: usize,
    /// Seconds into the current animation (set it to start a sprite part-way through).
    pub time: f32,
    pub(crate) prev_pos: Vec3,
    pub(crate) last_stamp: Option<CellBox>,
    pub(crate) stamp_key: Option<(IVec3, usize, bool, u32)>,
    pub(crate) stamp_cells: Vec<(IVec3, u8)>,
}

/// Every sprite sheet and sprite of a world (`world.sprites`).
#[derive(Default)]
pub struct Sprites {
    pub(crate) sheets: Vec<SpriteSheet>,
    list: BTreeMap<SpriteId, Sprite>,
    next: SpriteId,
    /// Bumped when sheets are added (the renderer re-packs its atlas).
    pub revision: u32,
    /// Frames rewritten since the renderer last looked (`set_frame`).
    pub(crate) dirty: Vec<(SheetId, usize)>,
    /// Per sheet: how many times its frames were rewritten.
    pub(crate) serial: Vec<u32>,
}

impl Sprites {
    pub fn add_sheet(&mut self, sheet: SpriteSheet) -> SheetId {
        self.sheets.push(sheet);
        self.serial.push(0);
        self.revision += 1;
        self.sheets.len() - 1
    }

    /// Replaces a frame (puppets draw theirs every frame); the renderer uploads only it.
    pub fn set_frame(&mut self, sheet: SheetId, frame: usize, f: SpriteFrame) {
        let sh = &mut self.sheets[sheet];
        assert_eq!(f.mat.len(), (sh.width * sh.height) as usize, "frame size must match the sheet");
        sh.frames[frame] = f;
        self.serial[sheet] = self.serial[sheet].wrapping_add(1);
        if !self.dirty.contains(&(sheet, frame)) {
            self.dirty.push((sheet, frame));
        }
    }

    pub(crate) fn take_dirty(&mut self) -> Vec<(SheetId, usize)> {
        std::mem::take(&mut self.dirty)
    }

    pub fn sheet(&self, id: SheetId) -> &SpriteSheet {
        &self.sheets[id]
    }

    pub fn sheets(&self) -> &[SpriteSheet] {
        &self.sheets
    }

    pub(crate) fn spawn(&mut self, sheet: SheetId, pos: Vec3) -> SpriteId {
        let id = self.next;
        self.next += 1;
        self.list.insert(
            id,
            Sprite { sheet, pos, facing: 1.0, scale: 1.0, visible: true, shadow: true, speed: 1.0, tilt: 0.0, squash: Vec2::ONE, anim: 0, time: 0.0, prev_pos: pos, last_stamp: None, stamp_key: None, stamp_cells: Vec::new() },
        );
        id
    }

    pub(crate) fn take(&mut self, id: SpriteId) -> Option<Sprite> {
        self.list.remove(&id)
    }

    pub fn get(&self, id: SpriteId) -> Option<&Sprite> {
        self.list.get(&id)
    }

    pub fn get_mut(&mut self, id: SpriteId) -> Option<&mut Sprite> {
        self.list.get_mut(&id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (SpriteId, &Sprite)> {
        self.list.iter().map(|(&k, v)| (k, v))
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = (SpriteId, &mut Sprite)> {
        self.list.iter_mut().map(|(&k, v)| (k, v))
    }

    /// Switches to an animation (from its start, unless it is already playing). False if
    /// the sheet has no such animation.
    pub fn play(&mut self, id: SpriteId, anim: &str) -> bool {
        let Some(s) = self.list.get(&id) else { return false };
        let Some(a) = self.sheets[s.sheet].anim(anim) else { return false };
        let s = self.list.get_mut(&id).expect("checked");
        if s.anim != a {
            s.anim = a;
            s.time = 0.0;
        }
        true
    }

    /// Restarts the current animation.
    pub fn restart(&mut self, id: SpriteId) {
        if let Some(s) = self.list.get_mut(&id) {
            s.time = 0.0;
        }
    }

    /// Name of the animation playing.
    pub fn playing(&self, id: SpriteId) -> Option<&str> {
        let s = self.list.get(&id)?;
        Some(&self.sheets[s.sheet].anims[s.anim].name)
    }

    /// True once a non-looping animation has shown its last frame.
    pub fn finished(&self, id: SpriteId) -> bool {
        self.list.get(&id).is_some_and(|s| {
            let a = &self.sheets[s.sheet].anims[s.anim];
            !a.looping && s.time * a.fps >= a.frames.len() as f32
        })
    }

    /// Index into the sheet's frames of what the sprite shows now.
    pub fn frame(&self, s: &Sprite) -> usize {
        let a = &self.sheets[s.sheet].anims[s.anim];
        let n = a.frames.len();
        let i = (s.time * a.fps).floor().max(0.0) as usize;
        a.frames[if a.looping { i % n } else { i.min(n - 1) }]
    }

    /// Advances every animation. The engine calls it once per frame.
    pub fn update(&mut self, dt: f32) {
        for s in self.list.values_mut() {
            s.time += dt * s.speed;
        }
    }

    /// The world-space box a sprite's card covers: (bottom-left corner, size).
    pub fn card(&self, s: &Sprite) -> (Vec3, Vec2) {
        let sh = &self.sheets[s.sheet];
        let size = sh.size() * s.scale;
        let ox = if s.facing < 0.0 { sh.width as f32 - sh.origin.x } else { sh.origin.x };
        let corner = s.pos - Vec3::new(ox * sh.pixel * s.scale, (sh.height as f32 - sh.origin.y) * sh.pixel * s.scale, 0.0);
        (corner, size)
    }
}

impl crate::world::World {
    /// Reads and bakes a sprite file (see `docs/sprites.md`).
    pub fn load_sprite(&mut self, path: &str) -> Result<SheetId> {
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read sprite '{path}'"))?;
        let def: SpriteDef = serde_json::from_str(&text).with_context(|| format!("sprite '{path}'"))?;
        let name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).trim_end_matches(".json").trim_end_matches(".sprite").to_string();
        self.add_sprite_sheet(&def, &name)
    }

    /// Bakes a sprite definition built in code.
    pub fn add_sprite_sheet(&mut self, def: &SpriteDef, name: &str) -> Result<SheetId> {
        let sheet = bake(def, name, &mut self.palette)?;
        Ok(self.sprites.add_sheet(sheet))
    }

    /// Places a sprite; it plays the sheet's first animation (alphabetically) until told otherwise.
    pub fn add_sprite(&mut self, sheet: SheetId, pos: Vec3) -> SpriteId {
        self.sprites.spawn(sheet, pos)
    }

    pub fn remove_sprite(&mut self, id: SpriteId) {
        if let Some(s) = self.sprites.take(id) {
            if let Some(b) = s.last_stamp {
                self.ghost_stamps_push(b);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(json: &str) -> SpriteDef {
        serde_json::from_str(json).expect("valid sprite json")
    }

    #[test]
    fn drawn_frames_get_rounded_normals() {
        let d = def(r##"{ "canvas": [5, 5], "origin": [2.5, 5], "palette": { "a": "#808080" },
            "animations": { "still": { "drawn": [["aaaaa", "aaaaa", "aaaaa", "aaaaa", "aaaaa"]] } } }"##);
        let mut pal = Palette::default();
        let sheet = bake(&d, "t", &mut pal).unwrap();
        let f = &sheet.frames[0];
        assert!(f.mat.iter().all(|&m| m == pal.find("sprite t a").unwrap()));
        // Left edge leans left, right edge right, top edge up, centre faces the viewer.
        assert!(f.normal[2 * 5][0] < -40, "{:?}", f.normal[2 * 5]);
        assert!(f.normal[2 * 5 + 4][0] > 40);
        assert!(f.normal[2][1] > 40);
        assert!(f.normal[2 * 5 + 2][0].abs() < 10 && f.normal[2 * 5 + 2][1].abs() < 10);
    }

    #[test]
    fn rig_presets_bake_and_move_limbs() {
        let d = def(r##"{ "canvas": [16, 16], "origin": [8, 16], "outline": "k",
            "palette": { "k": "#000000", "b": "#3060a0", "l": "#a06030" },
            "parts": { "body": { "pivot": [1, 5], "rows": ["bb", "bb", "bb", "bb", "bb"] },
                       "leg": { "pivot": [0.5, 0.5], "rows": ["l", "l", "l", "l", "l", "l"] } },
            "bones": [ { "name": "hip", "at": [8, 10] },
                       { "name": "torso", "part": "body", "parent": "hip", "at": [0, 0] },
                       { "name": "leg_f", "part": "leg", "parent": "hip", "at": [0.5, 0], "z": 1 } ],
            "animations": { "walk": { "preset": "walk", "frames": 4 }, "idle": { "preset": "idle", "frames": 2 } } }"##);
        let mut pal = Palette::default();
        let sheet = bake(&d, "rig", &mut pal).unwrap();
        let walk = &sheet.anims[sheet.anim("walk").unwrap()];
        assert_eq!(walk.frames.len(), 4);
        let leg = pal.find("sprite rig l").unwrap();
        // Frame 1 (leg forward) has leg pixels further right than frame 3 (leg back).
        let max_x = |f: &SpriteFrame| (0..16 * 16).filter(|&i| f.mat[i] == leg).map(|i| i % 16).max().unwrap();
        assert!(max_x(&sheet.frames[walk.frames[1]]) > max_x(&sheet.frames[walk.frames[3]]));
        // The outline surrounds the figure.
        let k = pal.find("sprite rig k").unwrap();
        assert!(sheet.frames[0].mat.contains(&k));
    }

    #[test]
    fn bad_input_is_explained() {
        let d = def(r##"{ "canvas": [2, 2], "origin": [1, 2], "palette": { "a": "#808080" },
            "animations": { "x": { "drawn": [["az"]] } } }"##);
        let err = bake(&d, "bad", &mut Palette::default()).unwrap_err().to_string();
        assert!(err.contains("'z'") && err.contains("not in the palette"), "{err}");
    }
}
