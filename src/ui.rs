//! Immediate-mode UI: every frame the game calls `rect`, `text`, `button`… and the renderer
//! draws them on top of the world. Nothing is retained between frames.
//!
//! Coordinates are **virtual pixels**: the screen is always 720 units tall, and
//! `Ui::width()` units wide (1280 at 16:9), whatever the real window size.
//!
//! ```ignore
//! let ui = &mut engine.ui;
//! ui.panel(20.0, 20.0, 260.0, 80.0, 16.0, Ui::color("#fff6e9", 0.92));
//! ui.text(36.0, 34.0, 34.0, Ui::color("#5b4636", 1.0), "1 250");
//! if ui.button(20.0, 120.0, 260.0, 56.0, "Upgrade", true) { /* clicked */ }
//! if !ui.hot() { /* the cursor is over the world, not a widget */ }
//! ```

use crate::material::hex_to_linear;
use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use std::collections::HashMap;

pub const ATLAS_SIZE: u32 = 512;
/// Glyphs are rasterised once at this size and scaled when drawn.
const BASE_PX: f32 = 40.0;
const EXTRA_CHARS: &str = "ğüşıöçĞÜŞİÖÇ×•→←↑↓…°";
pub const VIRTUAL_HEIGHT: f32 = 720.0;

pub type Color = [f32; 4];

/// Must match the vertex inputs in shaders/ui.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct UiVertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
    /// Position relative to the rectangle's centre, and the rectangle's half size (real pixels).
    local: [f32; 2],
    half: [f32; 2],
    /// Corner radius in real pixels; negative for text.
    radius: [f32; 2],
}

#[derive(Clone, Copy)]
struct Glyph {
    uv: [f32; 4],
    size: Vec2,
    offset: Vec2,
    advance: f32,
}

pub struct Ui {
    glyphs: HashMap<char, Glyph>,
    ascent: f32,
    atlas: Vec<u8>,
    verts: Vec<UiVertex>,
    scale: f32,
    size: Vec2,
    cursor: Vec2,
    pressed: bool,
    hot: bool,
}

impl Default for Ui {
    fn default() -> Self {
        Self::new()
    }
}

impl Ui {
    pub fn new() -> Self {
        let font = fontdue::Font::from_bytes(include_bytes!("../assets/font.ttf") as &[u8], fontdue::FontSettings::default())
            .expect("embedded font is valid");
        let mut atlas = vec![0u8; (ATLAS_SIZE * ATLAS_SIZE) as usize];
        // A solid block in the corner: rectangles sample it so one shader serves text and shapes.
        for y in 0..4 {
            for x in 0..4 {
                atlas[(y * ATLAS_SIZE + x) as usize] = 255;
            }
        }
        let mut glyphs = HashMap::new();
        let (mut pen_x, mut pen_y, mut row_h) = (6u32, 1u32, 0u32);
        for ch in (32u8..127).map(char::from).chain(EXTRA_CHARS.chars()) {
            let (m, bitmap) = font.rasterize(ch, BASE_PX);
            let (w, h) = (m.width as u32, m.height as u32);
            if pen_x + w + 1 > ATLAS_SIZE {
                pen_x = 1;
                pen_y += row_h + 1;
                row_h = 0;
            }
            assert!(pen_y + h < ATLAS_SIZE, "font atlas is full");
            for y in 0..h {
                let dst = ((pen_y + y) * ATLAS_SIZE + pen_x) as usize;
                atlas[dst..dst + w as usize].copy_from_slice(&bitmap[(y * w) as usize..((y + 1) * w) as usize]);
            }
            let s = ATLAS_SIZE as f32;
            glyphs.insert(
                ch,
                Glyph {
                    uv: [pen_x as f32 / s, pen_y as f32 / s, (pen_x + w) as f32 / s, (pen_y + h) as f32 / s],
                    size: Vec2::new(w as f32, h as f32),
                    offset: Vec2::new(m.xmin as f32, m.ymin as f32),
                    advance: m.advance_width,
                },
            );
            pen_x += w + 1;
            row_h = row_h.max(h);
        }
        let ascent = font.horizontal_line_metrics(BASE_PX).map_or(BASE_PX * 0.8, |m| m.ascent);
        Self {
            glyphs,
            ascent,
            atlas,
            verts: Vec::new(),
            scale: 1.0,
            size: Vec2::new(1280.0, VIRTUAL_HEIGHT),
            cursor: Vec2::ZERO,
            pressed: false,
            hot: false,
        }
    }

    /// Starts a frame. Called by the engine before `Game::update`.
    pub fn begin(&mut self, screen: Vec2, cursor_px: Vec2, pressed: bool) {
        self.verts.clear();
        self.scale = screen.y / VIRTUAL_HEIGHT;
        self.size = screen / self.scale;
        self.cursor = cursor_px / self.scale;
        self.pressed = pressed;
        self.hot = false;
    }

    pub fn atlas(&self) -> &[u8] {
        &self.atlas
    }

    pub fn vertices(&self) -> &[UiVertex] {
        &self.verts
    }

    /// Screen width in virtual pixels (the height is always 720).
    pub fn width(&self) -> f32 {
        self.size.x
    }

    pub fn height(&self) -> f32 {
        self.size.y
    }

    /// Cursor position in virtual pixels.
    pub fn cursor(&self) -> Vec2 {
        self.cursor
    }

    /// True if the cursor is over any panel or button drawn so far this frame.
    pub fn hot(&self) -> bool {
        self.hot
    }

    /// "#rrggbb" plus opacity, converted for drawing.
    pub fn color(hex: &str, alpha: f32) -> Color {
        let [r, g, b] = hex_to_linear(hex);
        [r, g, b, alpha]
    }

    fn quad(&mut self, x: f32, y: f32, w: f32, h: f32, uv: [f32; 4], color: Color, radius: f32) {
        let s = self.scale;
        let (x0, y0, x1, y1) = (x * s, y * s, (x + w) * s, (y + h) * s);
        let half = [(x1 - x0) * 0.5, (y1 - y0) * 0.5];
        let corner = |px: f32, py: f32, u: f32, v: f32, lx: f32, ly: f32| UiVertex {
            pos: [px, py],
            uv: [u, v],
            color,
            local: [lx * half[0], ly * half[1]],
            half,
            radius: [if radius < 0.0 { -1.0 } else { radius * s }, 0.0],
        };
        let (a, b, c, d) = (
            corner(x0, y0, uv[0], uv[1], -1.0, -1.0),
            corner(x1, y0, uv[2], uv[1], 1.0, -1.0),
            corner(x1, y1, uv[2], uv[3], 1.0, 1.0),
            corner(x0, y1, uv[0], uv[3], -1.0, 1.0),
        );
        self.verts.extend_from_slice(&[a, b, c, a, c, d]);
    }

    /// A filled rectangle with rounded corners. Purely visual.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
        let t = 2.0 / ATLAS_SIZE as f32;
        self.quad(x, y, w, h, [t, t, t, t], color, radius.min(w * 0.5).min(h * 0.5).max(0.0));
    }

    /// A straight line from `a` to `b` (virtual pixels), `width` virtual pixels thick.
    pub fn line(&mut self, a: Vec2, b: Vec2, width: f32, color: Color) {
        let d = b - a;
        let len = d.length();
        if len < 1e-4 {
            return;
        }
        let n = Vec2::new(-d.y, d.x) / len * width * 0.5;
        let s = self.scale;
        let t = 2.0 / ATLAS_SIZE as f32;
        // Negative radius = no rounded-box mask; the solid atlas corner gives full coverage.
        let v = |p: Vec2| UiVertex { pos: (p * s).to_array(), uv: [t, t], color, local: [0.0; 2], half: [1.0; 2], radius: [-1.0, 0.0] };
        let (p0, p1, p2, p3) = (v(a + n), v(b + n), v(b - n), v(a - n));
        self.verts.extend_from_slice(&[p0, p1, p2, p0, p2, p3]);
    }

    /// Like `rect`, but also blocks clicks from reaching the world behind it (see `hot`).
    pub fn panel(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
        self.hot |= self.inside(x, y, w, h);
        self.rect(x, y, w, h, radius, color);
    }

    pub fn inside(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        self.cursor.x >= x && self.cursor.x < x + w && self.cursor.y >= y && self.cursor.y < y + h
    }

    /// Width of a string at the given text height.
    pub fn text_width(&self, size: f32, text: &str) -> f32 {
        let s = size / BASE_PX;
        text.chars().map(|c| self.glyphs.get(&c).or(self.glyphs.get(&'?')).map_or(0.0, |g| g.advance * s)).sum()
    }

    /// Draws text with its top-left corner at `(x, y)`. `size` is the line height. Returns the width.
    pub fn text(&mut self, x: f32, y: f32, size: f32, color: Color, text: &str) -> f32 {
        let s = size / BASE_PX;
        let baseline = y + self.ascent * s;
        let mut pen = x;
        for ch in text.chars() {
            let Some(g) = self.glyphs.get(&ch).or(self.glyphs.get(&'?')).copied() else { continue };
            if g.size.x > 0.0 {
                let top = baseline - (g.offset.y + g.size.y) * s;
                self.quad(pen + g.offset.x * s, top, g.size.x * s, g.size.y * s, g.uv, color, -1.0);
            }
            pen += g.advance * s;
        }
        pen - x
    }

    /// Text centred horizontally on `cx`.
    pub fn text_centered(&mut self, cx: f32, y: f32, size: f32, color: Color, text: &str) {
        let w = self.text_width(size, text);
        self.text(cx - w * 0.5, y, size, color, text);
    }

    /// A clickable rounded button with a centred label. Returns true on the frame it is clicked.
    /// Disabled buttons are greyed out and never return true.
    pub fn button(&mut self, x: f32, y: f32, w: f32, h: f32, label: &str, enabled: bool) -> bool {
        let over = self.inside(x, y, w, h);
        self.hot |= over;
        let fill = match (enabled, over) {
            (false, _) => Self::color("#d9cfc4", 0.9),
            (true, false) => Self::color("#ffd98a", 0.97),
            (true, true) => Self::color("#ffe9b8", 1.0),
        };
        self.rect(x, y + 3.0, w, h, 14.0, Self::color("#7a5a48", if enabled { 0.55 } else { 0.25 }));
        self.rect(x, y, w, h, 14.0, fill);
        let ink = Self::color(if enabled { "#5b4636" } else { "#9c8f84" }, 1.0);
        let size = (h * 0.42).min(26.0);
        self.text_centered(x + w * 0.5, y + (h - size * 1.25) * 0.5, size, ink, label);
        enabled && over && self.pressed
    }
}
