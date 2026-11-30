//! `SideScroller`: a ready 2.5D character for games played in one x-y plane. A physics
//! capsule locked to the plane, drawn as a sprite (`sprite.rs`) with the standard
//! animation names: walks, runs, jumps (with coyote time and a jump buffer), climbs ledges,
//! pushes bodies tagged `pushable`, and can be knocked down.
//!
//! ```ignore
//! let hero = world.load_sprite("assets/hero.sprite.json")?;
//! let mut me = SideScroller::spawn(&mut world, hero, feet, SideConfig::default());
//! // every frame:
//! me.update(engine, dt);
//! let feet = me.feet(&engine.world);
//! ```
//!
//! Keys: A/D or arrows move, Shift runs, Space / W / Up jumps (at a ledge: climbs).
//! Animations used: idle, walk, run, jump, fall, land, push, climb, caught (missing ones
//! are skipped).

use crate::app::Engine;
use crate::input::Key;
use crate::physics::CharHandle;
use crate::sprite::{SheetId, SpriteId};
use crate::world::{RayHit, World};
use glam::Vec3;

#[derive(Clone, Copy, Debug)]
pub struct SideConfig {
    pub radius: f32,
    /// Half the length of the capsule's straight part; height = 2 × (half_height + radius).
    pub half_height: f32,
    pub walk: f32,
    pub run: f32,
    pub push: f32,
    /// Upward speed of a jump (m/s); 0 = cannot jump.
    pub jump: f32,
    /// Highest ledge it climbs onto, metres above the feet (0 = no climbing).
    pub climb: f32,
    /// The z of the gameplay plane.
    pub plane: f32,
    pub mass: f32,
}

impl Default for SideConfig {
    fn default() -> Self {
        Self { radius: 0.25, half_height: 0.55, walk: 2.3, run: 4.8, push: 1.3, jump: 5.3, climb: 1.65, plane: 0.0, mass: 70.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SideMode {
    Free,
    /// Pulling up onto a ledge: from, to (feet positions), progress 0..1.
    Climb(Vec3, Vec3, f32),
    /// Knocked down: seconds since.
    Down(f32),
}

pub struct SideScroller {
    pub body: CharHandle,
    pub sprite: SpriteId,
    pub config: SideConfig,
    /// 1 = facing +x, -1 = facing -x.
    pub facing: f32,
    pub mode: SideMode,
    pub grounded: bool,
    pub pushing: bool,
    /// False = ignore input (cut-scenes); `drive` can still move it.
    pub control: bool,
    /// Scripted movement (-1..1) used while `control` is false.
    pub drive: f32,
    /// Seconds since the last input; cameras use it to drift in on an idle player.
    pub idle_time: f32,
    coyote: f32,
    jump_buffer: f32,
    air_speed: f32,
    landing: f32,
    smooth_feet: Vec3,
}

impl SideScroller {
    pub fn spawn(w: &mut World, sheet: SheetId, feet: Vec3, config: SideConfig) -> Self {
        let feet = Vec3::new(feet.x, feet.y, config.plane);
        let body = w.physics.add_character(feet + Vec3::Y * (config.half_height + config.radius), config.radius, config.half_height, config.mass);
        w.physics.lock_character_2d(body);
        let sprite = w.add_sprite(sheet, feet);
        w.sprites.play(sprite, "idle");
        Self {
            body,
            sprite,
            config,
            facing: 1.0,
            mode: SideMode::Free,
            grounded: false,
            pushing: false,
            control: true,
            drive: 0.0,
            idle_time: 0.0,
            coyote: 0.0,
            jump_buffer: 0.0,
            air_speed: 0.0,
            landing: 0.0,
            smooth_feet: feet,
        }
    }

    fn lift(&self) -> f32 {
        self.config.half_height + self.config.radius
    }

    /// Feet position from physics.
    pub fn feet(&self, w: &World) -> Vec3 {
        w.physics.character(self.body).0 - Vec3::Y * self.lift()
    }

    /// Feet as drawn this frame (smoothed between physics steps): use it for cameras and lights.
    pub fn drawn_feet(&self) -> Vec3 {
        self.smooth_feet
    }

    pub fn teleport(&mut self, w: &mut World, feet: Vec3) {
        w.physics.set_character_position(self.body, Vec3::new(feet.x, feet.y, self.config.plane) + Vec3::Y * self.lift());
        self.mode = SideMode::Free;
        self.pushing = false;
        self.smooth_feet = Vec3::new(feet.x, feet.y, self.config.plane);
        w.sprites.play(self.sprite, "idle");
    }

    fn ray(&self, w: &World, from: Vec3, dir: Vec3, dist: f32) -> Option<RayHit> {
        w.raycast(from, dir, dist)
    }

    /// Something solid in front, at `height` above the feet, within `reach`.
    fn wall(&self, w: &World, feet: Vec3, height: f32, reach: f32) -> Option<RayHit> {
        self.ray(w, Vec3::new(feet.x, feet.y + height, self.config.plane), Vec3::X * self.facing, self.config.radius + reach)
    }

    /// A ledge in front whose top is between `lo` and `hi` metres above the feet, with room
    /// to stand on it: the feet position up there.
    fn ledge(&self, w: &World, feet: Vec3, lo: f32, hi: f32) -> Option<Vec3> {
        let z = self.config.plane;
        self.wall(w, feet, lo.max(0.2), 0.35)?;
        let x = feet.x + self.facing * (self.config.radius + 0.3);
        let hit = self.ray(w, Vec3::new(x, feet.y + hi + 0.05, z), Vec3::NEG_Y, hi - lo + 0.05)?;
        if hit.normal.y < 0.7 {
            return None;
        }
        let top = hit.pos.y;
        let height = 2.0 * self.lift();
        let up = Vec3::new(x + self.facing * 0.1, top + 0.05, z);
        if self.ray(w, up, Vec3::Y, height + 0.05).is_some() || self.ray(w, Vec3::new(feet.x, feet.y + height - 0.1, z), Vec3::Y, top - feet.y + 0.2).is_some() {
            return None;
        }
        Some(Vec3::new(x + self.facing * 0.1, top + 0.02, z))
    }

    fn play(w: &mut World, id: SpriteId, anim: &str, rate: f32) {
        if w.sprites.play(id, anim) {
            if let Some(s) = w.sprites.get_mut(id) {
                s.speed = rate;
            }
        }
    }

    pub fn update(&mut self, e: &mut Engine, dt: f32) {
        let lag = e.physics_lag();
        let c = self.config;
        let lift = self.lift();
        let w = &mut e.world;
        let (pos, mut vel) = w.physics.character(self.body);
        let feet = pos - Vec3::Y * lift;
        let down = matches!(self.mode, SideMode::Down(_));
        let input = if down {
            0.0
        } else if self.control {
            (e.input.axis(Key::KeyA, Key::KeyD) + e.input.axis(Key::ArrowLeft, Key::ArrowRight)).clamp(-1.0, 1.0)
        } else {
            self.drive.clamp(-1.0, 1.0)
        };
        let run = self.control && (e.input.key(Key::ShiftLeft) || e.input.key(Key::ShiftRight));
        let jump = self.control && c.jump > 0.0 && (e.input.key_pressed(Key::Space) || e.input.key_pressed(Key::KeyW) || e.input.key_pressed(Key::ArrowUp));
        self.idle_time = if input != 0.0 || jump { 0.0 } else { self.idle_time + dt };

        let was_grounded = self.grounded;
        let r = c.radius * 0.65;
        self.grounded = vel.y < 2.0 && [-r, 0.0, r].iter().any(|dx| self.ray(w, Vec3::new(feet.x + dx, feet.y + 0.2, c.plane), Vec3::NEG_Y, 0.3).is_some());
        self.coyote = if self.grounded { 0.12 } else { (self.coyote - dt).max(0.0) };
        self.jump_buffer = if jump { 0.15 } else { (self.jump_buffer - dt).max(0.0) };
        if !was_grounded && self.grounded && self.air_speed > 5.5 {
            self.landing = 0.25;
        }
        self.air_speed = if self.grounded { 0.0 } else { self.air_speed.max(-vel.y) };
        self.landing = (self.landing - dt).max(0.0);

        match self.mode {
            SideMode::Free => {
                if input != 0.0 {
                    self.facing = input.signum();
                }
                self.pushing = false;
                if self.grounded && input != 0.0 {
                    if let Some(hit) = self.wall(w, feet, 0.45, 0.2) {
                        if w.has_tag(hit.body, "pushable") {
                            self.pushing = true;
                            let (cv, _) = w.velocity(hit.body);
                            w.set_velocity(hit.body, Vec3::new(input * c.push, cv.y.min(0.0), 0.0), Vec3::ZERO);
                        }
                    }
                }
                let target = input * if self.pushing { c.push } else if run { c.run } else { c.walk };
                let accel = if self.grounded { 16.0 } else { 6.0 };
                vel.x += (target - vel.x) * (1.0 - (-accel * dt).exp());
                vel.z = 0.0;

                let mut climbed = false;
                if c.climb > 0.0 && (input * self.facing > 0.0 || self.jump_buffer > 0.0) {
                    let grab = if self.grounded && self.jump_buffer > 0.0 {
                        self.ledge(w, feet, 0.55, c.climb)
                    } else if !self.grounded && vel.y < 2.5 && input * self.facing > 0.0 {
                        self.ledge(w, feet, 0.15, c.climb - 0.15)
                    } else {
                        None
                    };
                    if let Some(to) = grab {
                        self.mode = SideMode::Climb(feet, to, 0.0);
                        self.jump_buffer = 0.0;
                        Self::play(w, self.sprite, "climb", 1.0);
                        w.sprites.restart(self.sprite);
                        climbed = true;
                    }
                }
                if !climbed && self.jump_buffer > 0.0 && self.coyote > 0.0 {
                    vel.y = c.jump;
                    self.jump_buffer = 0.0;
                    self.coyote = 0.0;
                }
                w.physics.set_character_velocity(self.body, vel);
                if (pos.z - c.plane).abs() > 0.02 {
                    w.physics.set_character_position(self.body, Vec3::new(pos.x, pos.y, c.plane));
                    w.physics.set_character_velocity(self.body, vel);
                }
                if !climbed {
                    let speed = vel.x.abs();
                    let (anim, rate) = if !self.grounded {
                        (if vel.y > 0.5 { "jump" } else { "fall" }, 1.0)
                    } else if self.landing > 0.0 && speed < 1.0 {
                        ("land", 1.0)
                    } else if self.pushing {
                        ("push", 1.0)
                    } else if speed > (c.walk + c.run) * 0.5 {
                        ("run", speed / c.run)
                    } else if speed > 0.35 {
                        ("walk", (speed / c.walk).max(0.5))
                    } else {
                        ("idle", 1.0)
                    };
                    Self::play(w, self.sprite, anim, rate);
                }
            }
            SideMode::Climb(from, to, t) => {
                let t = (t + dt / 0.75).min(1.0);
                let up = (t / 0.6).min(1.0);
                let over = ((t - 0.45) / 0.55).clamp(0.0, 1.0);
                let ease = |k: f32| k * k * (3.0 - 2.0 * k);
                let p = Vec3::new(from.x + (to.x - from.x) * ease(over), from.y + (to.y - from.y) * ease(up), c.plane);
                w.physics.set_character_position(self.body, p + Vec3::Y * lift);
                self.mode = if t >= 1.0 { SideMode::Free } else { SideMode::Climb(from, to, t) };
            }
            SideMode::Down(t) => {
                self.mode = SideMode::Down(t + dt);
                vel.x *= 0.8;
                vel.z = 0.0;
                w.physics.set_character_velocity(self.body, vel);
            }
        }

        let (pos, vel) = w.physics.character(self.body);
        self.smooth_feet = Vec3::new(pos.x + vel.x * lag, pos.y - lift + vel.y * lag, c.plane);
        if let Some(s) = w.sprites.get_mut(self.sprite) {
            s.pos = self.smooth_feet;
            s.facing = self.facing;
        }
    }

    /// Knocked down (caught, hurt, fell): input stops; `animate` plays "caught".
    pub fn knock_down(&mut self, w: &mut World, animate: bool) {
        if matches!(self.mode, SideMode::Down(_)) {
            return;
        }
        self.mode = SideMode::Down(0.0);
        if animate {
            w.sprites.play(self.sprite, "caught");
            w.sprites.restart(self.sprite);
        }
    }
}
