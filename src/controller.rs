//! A ready first-person character: mouse look, walk, sprint, crouch, jump, swim, and a
//! fly mode for looking around. One call per frame moves it and places the camera.
//!
//! ```ignore
//! let mut me = FirstPerson::spawn(&mut engine.world, Vec3::new(0.0, 2.0, 0.0));
//! // every frame:
//! me.update(engine, dt);            // reads input, moves, sets engine.camera
//! ```
//!
//! Keys: WASD move, Shift sprint, Space jump / swim up / fly up, Ctrl crouch / dive /
//! fly down, V toggles flying (no collisions).

use crate::app::Engine;
use crate::input::Key;
use crate::particles::Preset;
use crate::physics::CharHandle;
use crate::world::World;
use glam::{Quat, Vec2, Vec3};

pub struct FirstPerson {
    pub body: CharHandle,
    /// Degrees; 0 looks down -Z.
    pub yaw: f32,
    pub pitch: f32,
    pub walk_speed: f32,
    pub sprint_speed: f32,
    pub fly_speed: f32,
    pub jump_speed: f32,
    /// Degrees of turn per pixel of mouse movement.
    pub sensitivity: f32,
    /// False = ignore input (cutscenes, menus); the body still falls and floats.
    pub enabled: bool,
    pub flying: bool,
    pub grounded: bool,
    pub swimming: bool,
    /// 0..1, how far down the crouch is.
    pub crouch: f32,
    /// Advances with walking; drives head bob (games can use it for weapon sway).
    pub bob: f32,
}

pub const RADIUS: f32 = 0.3;
pub const HALF_HEIGHT: f32 = 0.55;
/// Eye height above the capsule's centre (feet are `HALF_HEIGHT + RADIUS` below the centre).
pub const EYE: f32 = 0.62;

impl FirstPerson {
    /// Adds the character with its feet at `feet`.
    pub fn spawn(world: &mut World, feet: Vec3) -> Self {
        let body = world.physics.add_character(feet + Vec3::Y * (HALF_HEIGHT + RADIUS), RADIUS, HALF_HEIGHT, 75.0);
        Self {
            body,
            yaw: 0.0,
            pitch: 0.0,
            walk_speed: 4.6,
            sprint_speed: 7.5,
            fly_speed: 12.0,
            jump_speed: 5.6,
            sensitivity: 0.1,
            enabled: true,
            flying: false,
            grounded: false,
            swimming: false,
            crouch: 0.0,
            bob: 0.0,
        }
    }

    /// Camera rotation for the current yaw and pitch.
    pub fn view_rot(&self) -> Quat {
        Quat::from_rotation_y(self.yaw.to_radians()) * Quat::from_rotation_x(self.pitch.to_radians())
    }

    /// Where the eyes are, smoothed between physics steps.
    pub fn eye(&self, e: &Engine) -> Vec3 {
        let (p, v) = e.world.physics.character(self.body);
        p + v * e.physics_lag() + Vec3::Y * (EYE - self.crouch * 0.5)
    }

    /// Feet position.
    pub fn feet(&self, world: &World) -> Vec3 {
        world.physics.character(self.body).0 - Vec3::Y * (HALF_HEIGHT + RADIUS)
    }

    pub fn teleport(&mut self, world: &mut World, feet: Vec3) {
        world.physics.set_character_position(self.body, feet + Vec3::Y * (HALF_HEIGHT + RADIUS));
    }

    /// Turns the view towards a point.
    pub fn look_at(&mut self, e: &Engine, target: Vec3) {
        let d = (target - self.eye(e)).normalize_or(Vec3::NEG_Z);
        self.yaw = (-d.x).atan2(-d.z).to_degrees();
        self.pitch = d.y.asin().to_degrees();
    }

    /// Reads input, moves the body and places `e.camera` at the eyes.
    pub fn update(&mut self, e: &mut Engine, dt: f32) {
        let on = self.enabled;
        if on {
            self.yaw -= e.input.mouse_delta.x * self.sensitivity;
            self.pitch = (self.pitch - e.input.mouse_delta.y * self.sensitivity).clamp(-89.0, 89.0);
            if e.input.key_pressed(Key::KeyV) {
                self.flying = !self.flying;
            }
        }
        let rot = self.view_rot();
        let forward = rot * Vec3::NEG_Z;
        let right = rot * Vec3::X;
        let flat_fwd = Vec3::new(forward.x, 0.0, forward.z).normalize_or_zero();
        let axis = |a: Key, b: Key| if on { e.input.axis(a, b) } else { 0.0 };
        let key = |k: Key| on && e.input.key(k);

        let (pos, vel) = e.world.physics.character(self.body);
        if self.flying {
            let wish = forward * axis(Key::KeyS, Key::KeyW) + right * axis(Key::KeyA, Key::KeyD) + Vec3::Y * axis(Key::ControlLeft, Key::Space);
            let speed = if key(Key::ShiftLeft) { self.fly_speed * 3.0 } else { self.fly_speed };
            e.world.physics.set_character_position(self.body, pos + wish.normalize_or_zero() * speed * dt);
            self.grounded = false;
            self.swimming = false;
        } else {
            let feet = pos.y - HALF_HEIGHT - RADIUS;
            self.grounded = e.world.raycast(pos, Vec3::NEG_Y, HALF_HEIGHT + RADIUS + 0.12).is_some();
            let water = e.world.water.as_ref().filter(|w| w.covers(pos.x, pos.z)).map(|w| w.level);
            let depth = water.map_or(0.0, |level| level - feet);
            self.swimming = depth > 1.1;
            let crouching = key(Key::ControlLeft) && !self.swimming;
            self.crouch += ((crouching as u32 as f32) - self.crouch) * (1.0 - (-12.0 * dt).exp());

            let wish = (flat_fwd * axis(Key::KeyS, Key::KeyW) + right * axis(Key::KeyA, Key::KeyD)).normalize_or_zero();
            let mut speed = if key(Key::ShiftLeft) { self.sprint_speed } else { self.walk_speed };
            if crouching {
                speed = self.walk_speed * 0.45;
            }
            if depth > 0.4 {
                speed *= 0.55;
            }
            let mut v = vel;
            let accel = if self.grounded || self.swimming { 14.0 } else { 3.0 };
            let target = wish * speed;
            let flat = Vec2::new(v.x, v.z).lerp(Vec2::new(target.x, target.z), 1.0 - (-accel * dt).exp());
            v.x = flat.x;
            v.z = flat.y;
            if self.swimming {
                // Float with the head out of the water; Space swims up, Ctrl dives.
                let level = water.unwrap_or(0.0);
                let mut up = ((level + 0.15 - (pos.y + EYE)) * 4.0).clamp(-2.0, 3.0);
                if key(Key::Space) {
                    up = 2.5;
                }
                if key(Key::ControlLeft) {
                    up = -2.0;
                }
                // Cancel this step's gravity first, or the swimmer settles too low.
                v.y += 9.81 * dt;
                v.y += (up - v.y) * (1.0 - (-6.0 * dt).exp());
            } else if self.grounded && on && e.input.key_pressed(Key::Space) {
                v.y = self.jump_speed;
            }
            e.world.physics.set_character_velocity(self.body, v);

            let ground_speed = Vec2::new(v.x, v.z).length();
            if ground_speed > 0.5 && self.grounded {
                self.bob += dt * ground_speed * 1.6;
            }
            // Wading leaves little splashes.
            if let Some(level) = water {
                if depth > 0.2 && ground_speed > 1.0 && e.frame % 6 == 0 {
                    e.world.particles.emit(Preset::Splash, Vec3::new(pos.x, level, pos.z), Vec3::Y, 3);
                }
            }
        }

        let bob = if self.flying { Vec3::ZERO } else { Vec3::Y * (self.bob * 2.0).sin().abs() * 0.035 + right * self.bob.sin() * 0.02 };
        e.camera.pos = self.eye(e) + bob;
        e.camera.yaw = self.yaw;
        e.camera.pitch = self.pitch;
    }
}
