//! `SideScroller`: a ready 2.5D character for games played in one x-y plane, tuned to feel
//! like the cinematic platformers: weight and momentum, a skid when turning at speed,
//! jumps that are short when tapped and float a moment at the top, snappy falls, landings
//! that squash, a lean into the run, dust at every step. A physics capsule locked to the
//! plane, drawn as a sprite (`sprite.rs`) with the standard animation names.
//!
//! ```ignore
//! let hero = world.load_sprite("assets/hero.sprite.json")?;
//! let mut me = SideScroller::spawn(&mut world, hero, feet, SideConfig::default());
//! // every frame:
//! me.update(engine, dt);
//! if me.fell_to_death { /* restart */ }
//! ```
//!
//! Keys: A/D or arrows move, Shift runs, Space / W / Up jumps (at a ledge: climbs), Ctrl or
//! S / Down crouches (sneaks when moving). Animations used (missing ones are skipped):
//! idle, walk, run, jump, fall, land, push, climb, caught, turn, crouch, sneak, look.
//! `SideMode::Script` hands the body to the game (ropes, cut-scenes). Bodies tagged
//! `pushable` get pushed; ledges of bodies tagged `noclimb` cannot be climbed.
//!
//! `spawn_puppet` draws the character as a `Puppet` (`puppet.rs`) instead of a baked sheet:
//! a 3D figure posed every frame by the biped animator from the same state (planted feet,
//! blended moves), rendered to pixels.

use crate::app::Engine;
use crate::input::Key;
use crate::particles::Preset;
use crate::physics::CharHandle;
use crate::puppet::{Puppet, PuppetDef, PuppetInput};
use crate::sprite::{SheetId, SpriteId};
use crate::world::{RayHit, World};
use glam::{Vec2, Vec3};

#[derive(Clone, Copy, Debug)]
pub struct SideConfig {
    pub radius: f32,
    /// Half the length of the capsule's straight part; height = 2 × (half_height + radius).
    pub half_height: f32,
    pub walk: f32,
    pub run: f32,
    pub push: f32,
    /// Speed when crouched.
    pub sneak: f32,
    /// Upward speed of a jump (m/s); 0 = cannot jump.
    pub jump: f32,
    /// Highest ledge it climbs onto, metres above the feet (0 = no climbing).
    pub climb: f32,
    /// The z of the gameplay plane.
    pub plane: f32,
    pub mass: f32,
    /// Ground acceleration and braking (m/s²).
    pub accel: f32,
    pub brake: f32,
    /// Share of ground control in the air.
    pub air_control: f32,
    /// Gravity multiplier while falling (snappy) and near the top of a held jump (floaty).
    pub fall_gravity: f32,
    pub apex_gravity: f32,
    /// Degrees the figure leans into full speed.
    pub lean: f32,
    /// Landing faster than this (m/s) is a hard landing; faster than `fatal_fall` kills.
    pub hard_landing: f32,
    pub fatal_fall: f32,
    /// Kick up dust at steps, skids and landings.
    pub dust: bool,
}

impl Default for SideConfig {
    fn default() -> Self {
        Self {
            radius: 0.25,
            half_height: 0.55,
            walk: 2.3,
            run: 4.8,
            push: 1.3,
            sneak: 1.1,
            jump: 5.3,
            climb: 1.65,
            plane: 0.0,
            mass: 70.0,
            accel: 14.0,
            brake: 18.0,
            air_control: 0.45,
            fall_gravity: 1.7,
            apex_gravity: 0.65,
            lean: 7.0,
            hard_landing: 8.0,
            fatal_fall: 15.0,
            dust: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SideMode {
    Free,
    /// Pulling up onto a ledge: from, to (feet positions), progress 0..1.
    Climb(Vec3, Vec3, f32),
    /// Knocked down: seconds since.
    Down(f32),
    /// The game moves the body (`set_feet`) and picks the animation.
    Script,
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
    pub crouching: bool,
    /// False = ignore input (cut-scenes); `drive` can still move it.
    pub control: bool,
    /// Scripted movement (-1..1) used while `control` is false.
    pub drive: f32,
    /// Seconds since the last input; cameras use it to drift in on an idle player.
    pub idle_time: f32,
    /// True on the frame a foot touches down (footstep sounds).
    pub stepped: bool,
    /// Fall speed of the landing this frame (0 = none).
    pub landed: f32,
    /// Set when a fall was too high to survive; the character is down.
    pub fell_to_death: bool,
    /// Velocity as of the last update.
    pub velocity: Vec3,
    /// Drawn as a posed 3D figure (see `spawn_puppet`).
    pub puppet: Option<Puppet>,
    coyote: f32,
    jump_buffer: f32,
    jump_held: bool,
    air_speed: f32,
    landing: f32,
    turning: f32,
    smooth_feet: Vec3,
    tilt: f32,
    squash: (f32, f32),
    last_frame: usize,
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
            crouching: false,
            control: true,
            drive: 0.0,
            idle_time: 0.0,
            stepped: false,
            landed: 0.0,
            fell_to_death: false,
            velocity: Vec3::ZERO,
            puppet: None,
            coyote: 0.0,
            jump_buffer: 0.0,
            jump_held: false,
            air_speed: 0.0,
            landing: 0.0,
            turning: 0.0,
            smooth_feet: feet,
            tilt: 0.0,
            squash: (1.0, 0.0),
            last_frame: usize::MAX,
        }
    }

    /// Like `spawn`, drawn as a puppet (a 3D figure rendered to pixels every frame).
    pub fn spawn_puppet(w: &mut World, def: &PuppetDef, name: &str, feet: Vec3, config: SideConfig) -> anyhow::Result<Self> {
        let puppet = w.add_puppet(def, name)?;
        let mut me = Self::spawn(w, puppet.sheet, feet, config);
        me.puppet = Some(puppet);
        Ok(me)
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
        self.fell_to_death = false;
        self.air_speed = 0.0;
        self.smooth_feet = Vec3::new(feet.x, feet.y, self.config.plane);
        w.sprites.play(self.sprite, "idle");
    }

    /// In `SideMode::Script`: puts the feet somewhere (velocity is kept for the next free step).
    pub fn set_feet(&mut self, w: &mut World, feet: Vec3, velocity: Vec3) {
        let p = Vec3::new(feet.x, feet.y, self.config.plane);
        w.physics.set_character_position(self.body, p + Vec3::Y * self.lift());
        w.physics.set_character_velocity(self.body, velocity);
        self.smooth_feet = p;
        self.velocity = velocity;
    }

    /// Plays an animation (for scripted moments). False if the sheet lacks it.
    pub fn play(&self, w: &mut World, anim: &str, rate: f32) -> bool {
        Self::play_on(w, self.sprite, anim, rate)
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
        if hit.normal.y < 0.7 || w.has_tag(hit.body, "noclimb") {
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

    fn play_on(w: &mut World, id: SpriteId, anim: &str, rate: f32) -> bool {
        if w.sprites.play(id, anim) {
            if let Some(s) = w.sprites.get_mut(id) {
                s.speed = rate;
            }
            true
        } else {
            false
        }
    }

    fn dust(&self, w: &mut World, at: Vec3, n: u32) {
        if self.config.dust && n > 0 {
            w.particles.emit(Preset::Dust, at + Vec3::Y * 0.03, Vec3::new(-self.velocity.x.signum() * 0.3, 1.0, 0.0), n);
        }
    }

    pub fn update(&mut self, e: &mut Engine, dt: f32) {
        let lag = e.physics_lag();
        let c = self.config;
        let lift = self.lift();
        let keys = |k: &[Key]| k.iter().any(|&k| e.input.key(k));
        let pressed = |k: &[Key]| k.iter().any(|&k| e.input.key_pressed(k));
        let down = matches!(self.mode, SideMode::Down(_));
        let input = if down {
            0.0
        } else if self.control {
            (e.input.axis(Key::KeyA, Key::KeyD) + e.input.axis(Key::ArrowLeft, Key::ArrowRight)).clamp(-1.0, 1.0)
        } else {
            self.drive.clamp(-1.0, 1.0)
        };
        let run = self.control && keys(&[Key::ShiftLeft, Key::ShiftRight]);
        let jump_keys = [Key::Space, Key::KeyW, Key::ArrowUp];
        let jump = self.control && c.jump > 0.0 && pressed(&jump_keys);
        self.jump_held = self.control && keys(&jump_keys);
        let crouch = self.control && keys(&[Key::ControlLeft, Key::KeyS, Key::ArrowDown]);
        self.idle_time = if input != 0.0 || jump { 0.0 } else { self.idle_time + dt };
        self.stepped = false;
        self.landed = 0.0;

        let w = &mut e.world;
        let (pos, mut vel) = w.physics.character(self.body);
        let feet = pos - Vec3::Y * lift;

        if self.mode == SideMode::Script {
            self.velocity = vel;
            self.finish(w, lag, dt);
            return;
        }

        let was_grounded = self.grounded;
        let r = c.radius * 0.65;
        self.grounded = vel.y < 2.0 && [-r, 0.0, r].iter().any(|dx| self.ray(w, Vec3::new(feet.x + dx, feet.y + 0.2, c.plane), Vec3::NEG_Y, 0.3).is_some());
        self.coyote = if self.grounded { 0.12 } else { (self.coyote - dt).max(0.0) };
        self.jump_buffer = if jump { 0.15 } else { (self.jump_buffer - dt).max(0.0) };
        if !was_grounded && self.grounded {
            let speed = self.air_speed;
            self.landed = speed;
            if speed > c.fatal_fall && !down {
                self.fell_to_death = true;
                self.knock_down(w, true);
            } else if speed > c.hard_landing {
                self.landing = 0.45;
                self.squash = (0.72, -1.5);
                self.dust(w, feet, 10);
            } else if speed > 3.0 {
                self.landing = 0.18;
                self.squash = (1.0 - (speed / c.hard_landing) * 0.2, -1.0);
                self.dust(w, feet, 4);
            }
            self.stepped = speed > 1.0;
        }
        self.air_speed = if self.grounded { 0.0 } else { self.air_speed.max(-vel.y) };
        self.landing = (self.landing - dt).max(0.0);
        self.turning = (self.turning - dt).max(0.0);
        let down = matches!(self.mode, SideMode::Down(_));

        match self.mode {
            SideMode::Free if !down => {
                self.crouching = crouch && self.grounded;
                // Turning round at speed: a skid first.
                if self.grounded && input != 0.0 && input.signum() != vel.x.signum() && vel.x.abs() > 2.6 && self.turning <= 0.0 {
                    self.turning = 0.22;
                    self.dust(w, feet, 6);
                    Self::play_on(w, self.sprite, "turn", 1.0);
                    w.sprites.restart(self.sprite);
                }
                if input != 0.0 && self.turning <= 0.0 {
                    self.facing = input.signum();
                }
                self.pushing = false;
                if self.grounded && input != 0.0 && !self.crouching {
                    if let Some(hit) = self.wall(w, feet, 0.45, 0.2) {
                        if w.has_tag(hit.body, "pushable") {
                            self.pushing = true;
                            let (cv, _) = w.velocity(hit.body);
                            w.set_velocity(hit.body, Vec3::new(input * c.push, cv.y.min(0.0), 0.0), Vec3::ZERO);
                        }
                    }
                }
                let top = if self.pushing {
                    c.push
                } else if self.crouching {
                    c.sneak
                } else if run {
                    c.run
                } else {
                    c.walk
                };
                let target = if self.turning > 0.0 { 0.0 } else { input * top };
                let speeding_up = target.abs() > vel.x.abs() && target * vel.x >= 0.0;
                let mut rate = if speeding_up { c.accel } else { c.brake };
                if !self.grounded {
                    rate *= c.air_control;
                }
                if self.landing > 0.2 {
                    rate *= 0.3; // a hard landing costs a moment
                }
                let dv = (target - vel.x).clamp(-rate * dt, rate * dt);
                vel.x += dv;
                vel.z = 0.0;

                let mut climbed = false;
                if c.climb > 0.0 && !self.crouching && (input * self.facing > 0.0 || self.jump_buffer > 0.0) {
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
                        Self::play_on(w, self.sprite, "climb", 1.0);
                        w.sprites.restart(self.sprite);
                        climbed = true;
                    }
                }
                if !climbed && self.jump_buffer > 0.0 && self.coyote > 0.0 && !self.crouching {
                    vel.y = c.jump;
                    self.jump_buffer = 0.0;
                    self.coyote = 0.0;
                    self.squash = (1.12, 0.0);
                    self.dust(w, feet, 3);
                }
                // Short hop when the jump is let go early; float at the top while held; fall fast.
                if !self.grounded && vel.y > 0.0 && !self.jump_held {
                    vel.y *= (1.0 - 12.0 * dt).max(0.0);
                }
                let g = if self.grounded {
                    1.0
                } else if vel.y < -0.5 {
                    c.fall_gravity
                } else if vel.y.abs() < 1.2 && self.jump_held {
                    c.apex_gravity
                } else {
                    1.0
                };
                w.physics.set_character_gravity_scale(self.body, g);
                w.physics.set_character_velocity(self.body, vel);
                if (pos.z - c.plane).abs() > 0.02 {
                    w.physics.set_character_position(self.body, Vec3::new(pos.x, pos.y, c.plane));
                    w.physics.set_character_velocity(self.body, vel);
                }
                if !climbed {
                    let speed = vel.x.abs();
                    let (anim, rate) = if self.turning > 0.0 {
                        ("turn", 1.0)
                    } else if !self.grounded {
                        (if vel.y > 0.5 { "jump" } else { "fall" }, 1.0)
                    } else if self.landing > 0.0 && speed < 1.5 {
                        ("land", if self.landing > 0.2 { 0.7 } else { 1.2 })
                    } else if self.pushing {
                        ("push", 1.0)
                    } else if self.crouching {
                        if speed > 0.2 { ("sneak", (speed / c.sneak).max(0.5)) } else { ("crouch", 1.0) }
                    } else if speed > (c.walk + c.run) * 0.5 {
                        ("run", speed / c.run)
                    } else if speed > 0.3 {
                        ("walk", (speed / c.walk).max(0.45))
                    } else if self.idle_time > 7.0 && ((self.idle_time - 7.0) % 9.0) < 2.6 {
                        ("look", 1.0)
                    } else {
                        ("idle", 1.0)
                    };
                    if !Self::play_on(w, self.sprite, anim, rate) {
                        let fallback = match anim {
                            "sneak" | "crouch" => "walk",
                            "turn" | "land" | "look" => "idle",
                            _ => "idle",
                        };
                        Self::play_on(w, self.sprite, fallback, rate);
                    }
                }
            }
            SideMode::Climb(from, to, t) => {
                let t = (t + dt / 0.75).min(1.0);
                let up = (t / 0.6).min(1.0);
                let over = ((t - 0.45) / 0.55).clamp(0.0, 1.0);
                let ease = |k: f32| k * k * (3.0 - 2.0 * k);
                let p = Vec3::new(from.x + (to.x - from.x) * ease(over), from.y + (to.y - from.y) * ease(up), c.plane);
                w.physics.set_character_position(self.body, p + Vec3::Y * lift);
                w.physics.set_character_velocity(self.body, Vec3::ZERO);
                self.mode = if t >= 1.0 { SideMode::Free } else { SideMode::Climb(from, to, t) };
            }
            SideMode::Down(t) => {
                self.mode = SideMode::Down(t + dt);
                vel.x *= 0.8;
                vel.z = 0.0;
                w.physics.set_character_gravity_scale(self.body, 1.0);
                w.physics.set_character_velocity(self.body, vel);
            }
            _ => {}
        }
        self.velocity = vel;

        // Footsteps: the walk and run cycles touch down twice per loop.
        let step = w.sprites.get(self.sprite).and_then(|s| {
            let frame = w.sprites.frame(s);
            let anim = w.sprites.playing(self.sprite)?;
            let sheet = w.sprites.sheet(s.sheet);
            let frames = &sheet.anims[sheet.anim(anim)?].frames;
            let i = frames.iter().position(|&f| f == frame)?;
            let n = frames.len();
            Some((frame, (anim == "walk" || anim == "run") && (i == n / 4 || i == (3 * n) / 4), anim == "run"))
        });
        if let Some((frame, contact, running)) = step {
            if contact && frame != self.last_frame {
                self.stepped = true;
                if running {
                    self.dust(w, feet, 1);
                }
            }
            self.last_frame = frame;
        }
        self.finish(w, lag, dt);
    }

    /// Sprite placement, lean and squash.
    fn finish(&mut self, w: &mut World, lag: f32, dt: f32) {
        let c = self.config;
        let (pos, vel) = w.physics.character(self.body);
        self.smooth_feet = Vec3::new(pos.x + vel.x * lag, pos.y - self.lift() + vel.y * lag, c.plane);
        // Lean into speed (forward is clockwise when facing +x). Puppets lean their body instead.
        let lean = if self.grounded && self.mode == SideMode::Free && self.puppet.is_none() { -vel.x / c.run.max(0.1) * c.lean } else { 0.0 };
        self.tilt += (lean - self.tilt) * (1.0 - (-8.0 * dt).exp());
        // Squash spring back to 1.
        let (y, v) = self.squash;
        let v = v + ((1.0 - y) * 220.0 - v * 16.0) * dt;
        let y = if self.puppet.is_some() { 1.0 } else { (y + v * dt).clamp(0.6, 1.4) };
        self.squash = (y, v);
        if let Some(p) = &mut self.puppet {
            let (anim, time) = match w.sprites.get(self.sprite) {
                Some(s) => (w.sprites.playing(self.sprite).unwrap_or("idle").to_string(), s.time),
                None => ("idle".to_string(), 0.0),
            };
            let input = PuppetInput { anim: &anim, time, velocity: vel, facing: self.facing, grounded: self.grounded, landed: self.landed, walk: c.walk, run: c.run, dt };
            let stepped = p.animate(&input);
            let frame = p.render();
            w.sprites.set_frame(p.sheet, 0, frame);
            if stepped {
                self.stepped = true;
                if vel.x.abs() > (c.walk + c.run) * 0.5 {
                    self.dust(w, self.smooth_feet, 1);
                }
            }
        }
        if let Some(s) = w.sprites.get_mut(self.sprite) {
            s.pos = self.smooth_feet;
            s.facing = self.facing;
            s.tilt = self.tilt;
            s.squash = Vec2::new(1.0 / y.sqrt(), y);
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
