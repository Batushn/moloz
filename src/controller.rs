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
//! fly down, V toggles flying (no collisions), E picks up / drops a light object (left
//! click while holding throws it; check `holding()` before firing a weapon).

use crate::app::Engine;
use crate::input::Key;
use crate::particles::Preset;
use crate::physics::CharHandle;
use crate::query::Query;
use crate::world::{BodyId, RayHit, World};
use glam::{Quat, Vec2, Vec3};

/// Something the character is carrying.
#[derive(Clone, Copy, Debug)]
pub struct Held {
    pub body: BodyId,
    /// The grabbed point in the body's voxel grid.
    pub local: Vec3,
    /// How far in front of the eyes it is held.
    pub distance: f32,
}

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
    /// Advances with walking: +1 per step (games can use it for weapon sway).
    pub bob: f32,
    /// Head motion while walking: 0 = none, 1 = natural, more = exaggerated. Includes the
    /// rise and fall of each step, side-to-side sway, a little roll, a dip on landing,
    /// leaning into strafes and slow breathing when standing.
    pub head_bob: f32,
    /// True on the frame a foot lands (for footstep sounds).
    pub stepped: bool,
    /// Speed (m/s) of the landing this frame, 0 if none (for thud sounds and damage).
    pub landed: f32,
    /// How strongly the walk is felt (0..1), follows the speed smoothly.
    bob_amount: f32,
    /// Landing dip spring: offset (m) and its velocity.
    dip: (f32, f32),
    /// Roll from strafing, smoothed.
    lean: f32,
    fall_speed: f32,
    was_grounded: bool,
    /// Key that picks up and drops things (`None` disables carrying).
    pub grab_key: Option<Key>,
    /// Heaviest thing it can pick up, kg.
    pub max_carry: f32,
    /// How far it can reach, metres.
    pub reach: f32,
    /// Speed a thrown object leaves the hands with (m/s, for a 10 kg object; heavier ones go slower).
    pub throw_speed: f32,
    pub held: Option<Held>,
    /// True on the frame something was thrown (so the game does not also fire).
    pub threw: bool,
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
            head_bob: 1.0,
            stepped: false,
            landed: 0.0,
            bob_amount: 0.0,
            dip: (0.0, 0.0),
            lean: 0.0,
            fall_speed: 0.0,
            was_grounded: true,
            grab_key: Some(Key::KeyE),
            max_carry: 250.0,
            reach: 3.0,
            throw_speed: 14.0,
            held: None,
            threw: false,
        }
    }

    /// What the crosshair points at within `reach` (bodies with physics only).
    pub fn aim(&self, e: &Engine) -> Option<RayHit> {
        let fwd = self.view_rot() * Vec3::NEG_Z;
        e.world.raycast_with(self.eye(e), fwd, self.reach, &Query::new())
    }

    /// The body under the crosshair within reach that is tagged `interact` (doors, buttons,
    /// pickups). Show a hint when it is `Some`, act on a key press.
    pub fn interact_target(&self, e: &Engine) -> Option<BodyId> {
        let fwd = self.view_rot() * Vec3::NEG_Z;
        let hit = e.world.raycast_with(self.eye(e), fwd, self.reach, &Query::new())?;
        e.world.has_tag(hit.body, "interact").then_some(hit.body)
    }

    /// The body being carried, if any.
    pub fn holding(&self) -> Option<BodyId> {
        self.held.map(|h| h.body)
    }

    /// Picks up the dynamic body under the crosshair if it is light enough.
    pub fn grab(&mut self, e: &Engine) -> bool {
        let Some(hit) = self.aim(e) else { return false };
        let Some(b) = e.world.body(hit.body) else { return false };
        if !b.dynamic || e.world.mass(hit.body) > self.max_carry || e.world.has_tag(hit.body, "nograb") {
            return false;
        }
        let local = b.world_to_voxel(hit.pos, e.world.voxel_size());
        self.held = Some(Held { body: hit.body, local, distance: hit.distance.clamp(1.2, self.reach) });
        true
    }

    pub fn release(&mut self) {
        self.held = None;
    }

    /// Throws what is held along the view direction.
    pub fn throw(&mut self, e: &mut Engine) {
        let Some(h) = self.held.take() else { return };
        let fwd = self.view_rot() * Vec3::NEG_Z;
        let mass = e.world.mass(h.body).max(1.0);
        let speed = self.throw_speed * (10.0 / mass).sqrt().clamp(0.15, 1.0);
        let (_, ang) = e.world.velocity(h.body);
        e.world.set_velocity(h.body, fwd * speed + Vec3::Y * 1.5, ang);
        self.threw = true;
    }

    fn carry(&mut self, e: &mut Engine, dt: f32) {
        self.threw = false;
        let pressed = |k: Option<Key>| k.is_some_and(|k| e.input.key_pressed(k));
        if self.enabled && pressed(self.grab_key) {
            if self.held.is_some() {
                self.release();
            } else {
                self.grab(e);
            }
        }
        let Some(h) = self.held else { return };
        let vs = e.world.voxel_size();
        let Some(point) = e.world.body(h.body).filter(|b| b.dynamic).map(|b| b.voxel_to_world(h.local, vs)) else {
            self.held = None;
            return;
        };
        let eye = self.eye(e);
        let target = eye + self.view_rot() * Vec3::NEG_Z * h.distance;
        if point.distance(target) > self.reach * 1.5 {
            // Snagged on something or knocked away.
            self.held = None;
            return;
        }
        if self.enabled && e.input.mouse_pressed(crate::input::MOUSE_LEFT) {
            self.throw(e);
            return;
        }
        let mass = e.world.mass(h.body).max(1.0);
        let accel = (6000.0 / mass).clamp(15.0, 120.0);
        e.world.drive_to(h.body, point, target, 10.0, accel, dt);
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
            // Steps: longer strides when running, one step per stride length walked.
            self.stepped = false;
            if ground_speed > 0.3 && self.grounded {
                let stride = 0.62 + ground_speed * 0.06;
                let before = self.bob;
                self.bob += dt * ground_speed / stride;
                self.stepped = before.floor() != self.bob.floor();
            }
            // Landing: how fast we were falling when the feet touched down.
            self.landed = 0.0;
            if self.grounded && !self.was_grounded && !self.swimming {
                self.landed = self.fall_speed;
                self.dip.1 -= (self.fall_speed - 1.0).max(0.0) * 0.35;
                self.stepped |= self.fall_speed > 1.0;
            }
            self.was_grounded = self.grounded;
            self.fall_speed = (-vel.y).max(0.0);
            let target = if self.grounded { (ground_speed / self.walk_speed).min(1.6) * (1.0 - self.crouch * 0.4) } else { 0.0 };
            self.bob_amount += (target - self.bob_amount) * (1.0 - (-8.0 * dt).exp());
            let side_speed = Vec3::new(v.x, 0.0, v.z).dot(right);
            self.lean += (side_speed / self.sprint_speed * 1.6 - self.lean) * (1.0 - (-6.0 * dt).exp());
            // Wading leaves little splashes.
            if let Some(level) = water {
                if depth > 0.2 && ground_speed > 1.0 && e.frame % 6 == 0 {
                    e.world.particles.emit(Preset::Splash, Vec3::new(pos.x, level, pos.z), Vec3::Y, 3);
                }
            }
        }

        self.carry(e, dt);

        // Landing dip: an underdamped spring pulling the head back up.
        let (x, xv) = self.dip;
        let xv = xv + (-x * 160.0 - xv * 14.0) * dt;
        self.dip = (((x + xv * dt).clamp(-0.22, 0.05)), xv);

        let (mut offset, mut pitch, mut roll) = (Vec3::ZERO, 0.0, 0.0);
        if !self.flying && self.head_bob > 0.0 {
            let k = self.head_bob;
            let a = self.bob_amount;
            let tau = std::f32::consts::TAU;
            // The head is lowest when a foot strikes (twice per stride), highest in between,
            // and sways towards the foot that carries the weight (once per stride).
            let phase = self.bob * 0.5 * tau;
            let up = -(phase * 2.0).cos() * 0.5 - 0.5;
            let sway = phase.sin();
            offset = Vec3::Y * up * 0.032 * a + right * sway * 0.018 * a;
            pitch = (phase * 2.0).cos() * 0.35 * a;
            roll = sway * 0.45 * a + self.lean;
            // Breathing when still.
            let breath = (e.time * 1.6).sin() * (1.0 - a.min(1.0));
            offset.y += breath * 0.004;
            pitch += breath * 0.08;
            offset *= k;
            pitch *= k;
            roll *= k;
            offset.y += self.dip.0 * k.min(1.0);
            pitch += self.dip.0 * 12.0 * k.min(1.0);
        }
        e.camera.pos = self.eye(e) + offset;
        e.camera.yaw = self.yaw;
        e.camera.pitch = (self.pitch + pitch).clamp(-89.0, 89.0);
        e.camera.roll = roll;
    }
}
