//! Viewer: fly around a scene file and break things. Also the smallest example of a game on Moloz.
//!
//!   cargo run --release --example viewer -- [scene.json]
//!
//! WASD move, Space/Ctrl up/down, Shift fast, mouse look (click to grab, Esc to release).
//! Left click: break. Right click: throw a ball. Scroll: tool size. E: explosion.

use moloz::prelude::*;

struct Viewer {
    tool_radius: f32,
}

impl Game for Viewer {
    fn init(&mut self, e: &mut Engine) -> Result<()> {
        let scene = e.args.first().cloned().unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/demo.json").into());
        e.load_scene(&scene)
    }

    fn update(&mut self, e: &mut Engine, dt: f32) {
        // Look.
        e.camera.yaw -= e.input.mouse_delta.x * 0.12;
        e.camera.pitch = (e.camera.pitch - e.input.mouse_delta.y * 0.12).clamp(-89.0, 89.0);

        // Fly.
        let speed = if e.input.key(Key::ShiftLeft) { 14.0 } else { 5.0 };
        let forward = e.camera.forward();
        let wish = forward * e.input.axis(Key::KeyS, Key::KeyW)
            + e.camera.right() * e.input.axis(Key::KeyA, Key::KeyD)
            + Vec3::Y * e.input.axis(Key::ControlLeft, Key::Space);
        e.camera.pos += wish.normalize_or_zero() * speed * dt;

        self.tool_radius = (self.tool_radius + e.input.scroll * 0.1).clamp(0.2, 3.0);

        if e.input.mouse_pressed(MOUSE_LEFT) {
            if let Some(hit) = e.world.raycast(e.camera.pos, forward, 100.0) {
                e.world.carve_sphere(hit.pos, self.tool_radius, 1.0);
            }
        }

        if e.input.key_pressed(Key::KeyE) {
            if let Some(hit) = e.world.raycast(e.camera.pos, forward, 100.0) {
                e.world.carve_sphere(hit.pos, self.tool_radius * 2.5, 2.0);
                e.world.explode(hit.pos, self.tool_radius * 6.0, 9.0);
            }
        }

        if e.input.mouse_pressed(MOUSE_RIGHT) {
            // Build a small ball out of the first material and throw it.
            let mut ball = Volume::new(UVec3::splat(6));
            ball.fill_sphere(Vec3::splat(3.0), 3.0, 1);
            let start = e.camera.pos + forward * 0.8 - Vec3::splat(0.3);
            if let Some(id) = e.world.add_body("ball", ball, start, Quat::IDENTITY, true) {
                e.world.set_velocity(id, forward * 22.0, Vec3::ZERO);
            }
        }
    }
}

fn main() -> Result<()> {
    run("Moloz viewer", Viewer { tool_radius: 0.6 })
}
