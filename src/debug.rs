//! Debug drawing in the world: lines, crosses, boxes, labels, watched values and a log, all
//! drawn on top of the frame (through walls). Anything drawn is shown on the next frame and
//! then forgotten, so draw every frame what should stay. Watches and the log persist.
//!
//! ```ignore
//! world.debug.line(a, b, "#ff4040");
//! world.debug.cross(target, 0.3, "#40ff40");
//! world.debug.watch("speed", format!("{:.1}", v.length()));
//! world.debug.print("door opened");
//! ```
//! Works headless too, so a `--shot` shows it.

use crate::camera::Camera;
use crate::ui::{Color, Ui};
use glam::{Quat, Vec2, Vec3};
use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
pub struct DebugDraw {
    /// False hides everything (drawing calls still cost almost nothing).
    pub hidden: bool,
    lines: Vec<(Vec3, Vec3, Color)>,
    /// Lines that stay for a while: (a, b, colour, seconds left).
    kept: Vec<(Vec3, Vec3, Color, f32)>,
    labels: Vec<(Vec3, String, Color)>,
    watches: BTreeMap<String, String>,
    log: VecDeque<String>,
}

fn col(hex: &str) -> Color {
    Ui::color(hex, 0.95)
}

impl DebugDraw {
    pub fn line(&mut self, a: Vec3, b: Vec3, color: &str) {
        self.lines.push((a, b, col(color)));
    }

    /// A line that stays on screen for `seconds` without being drawn again.
    pub fn line_for(&mut self, a: Vec3, b: Vec3, color: &str, seconds: f32) {
        self.kept.push((a, b, col(color), seconds));
    }

    /// A polyline that stays for `seconds`.
    pub fn path_for(&mut self, points: &[Vec3], color: &str, seconds: f32) {
        for w in points.windows(2) {
            self.line_for(w[0], w[1], color, seconds);
        }
    }

    /// A polyline through `points`.
    pub fn path(&mut self, points: &[Vec3], color: &str) {
        for w in points.windows(2) {
            self.line(w[0], w[1], color);
        }
    }

    pub fn cross(&mut self, p: Vec3, size: f32, color: &str) {
        let h = size * 0.5;
        for d in [Vec3::X, Vec3::Y, Vec3::Z] {
            self.line(p - d * h, p + d * h, color);
        }
    }

    pub fn aabb(&mut self, lo: Vec3, hi: Vec3, color: &str) {
        let c = |i: u32| Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z });
        for (a, b) in [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)] {
            self.line(c(a), c(b), color);
        }
    }

    /// Red, green and blue lines along a rotation's X, Y and Z axes.
    pub fn axes(&mut self, pos: Vec3, rot: Quat, size: f32) {
        self.line(pos, pos + rot * Vec3::X * size, "#ff4040");
        self.line(pos, pos + rot * Vec3::Y * size, "#40ff40");
        self.line(pos, pos + rot * Vec3::Z * size, "#4080ff");
    }

    /// Text at a world point.
    pub fn label(&mut self, p: Vec3, text: impl Into<String>) {
        self.labels.push((p, text.into(), col("#ffffff")));
    }

    /// A named value shown in the top-left corner until changed or removed.
    pub fn watch(&mut self, name: &str, value: impl ToString) {
        self.watches.insert(name.into(), value.to_string());
    }

    pub fn unwatch(&mut self, name: &str) {
        self.watches.remove(name);
    }

    /// Adds a line to the on-screen log (the last 20 are shown).
    pub fn print(&mut self, text: impl Into<String>) {
        if self.log.len() >= 20 {
            self.log.pop_front();
        }
        self.log.push_back(text.into());
    }

    /// Draws everything into the UI and forgets the lines and labels. The engine calls this
    /// once per frame after `Game::update`.
    pub fn draw(&mut self, ui: &mut Ui, camera: &Camera, screen: Vec2, dt: f32) {
        let mut lines = std::mem::take(&mut self.lines);
        for k in &mut self.kept {
            lines.push((k.0, k.1, k.2));
            k.3 -= dt;
        }
        self.kept.retain(|k| k.3 > 0.0);
        let labels = std::mem::take(&mut self.labels);
        if self.hidden {
            return;
        }
        let k = ui.height() / screen.y.max(1.0);
        let fwd = camera.forward();
        let near = camera.near.max(0.05) * 2.0;
        let project = |p: Vec3| camera.project(p, screen).map(|s| s * k);
        for (a, b, c) in lines {
            // Clip against a plane just in front of the camera.
            let (da, db) = ((a - camera.pos).dot(fwd) - near, (b - camera.pos).dot(fwd) - near);
            if da < 0.0 && db < 0.0 {
                continue;
            }
            let (a, b) = if da < 0.0 { (a.lerp(b, da / (da - db)), b) } else if db < 0.0 { (a, a.lerp(b, da / (da - db))) } else { (a, b) };
            if let (Some(sa), Some(sb)) = (project(a), project(b)) {
                ui.line(sa, sb, 1.6, c);
            }
        }
        for (p, text, c) in labels {
            if (p - camera.pos).dot(fwd) > near {
                if let Some(s) = project(p) {
                    let w = ui.text_width(14.0, &text);
                    ui.rect(s.x - w * 0.5 - 4.0, s.y - 10.0, w + 8.0, 20.0, 4.0, Ui::color("#000000", 0.55));
                    ui.text_centered(s.x, s.y - 9.0, 14.0, c, &text);
                }
            }
        }
        let mut y = 12.0;
        let ink = Ui::color("#e8f0ff", 0.95);
        for (name, value) in &self.watches {
            ui.text(12.0, y, 14.0, ink, &format!("{name}: {value}"));
            y += 17.0;
        }
        for line in &self.log {
            ui.text(12.0, y, 13.0, Ui::color("#ffe9a8", 0.9), line);
            y += 16.0;
        }
    }
}
