//! The smallest Moloz game: a stone floor, a brick tower, you in first person.
//! Left click blasts a hole where you look (with sound), V flies, F3 shows timings.
//!
//!   cargo run --release --example hello
//!   cargo run --release --example hello -- --shot hello.png --frames 120 --do "60: blast 0 2 -6 1.5"

use moloz::prelude::*;

struct Hello {
    me: Option<FirstPerson>,
}

impl Game for Hello {
    fn init(&mut self, e: &mut Engine) -> Result<()> {
        // The world's bounds are where shadows, AO and GI exist: 51 × 16 × 51 m of 10 cm voxels.
        e.world = World::new(0.1, Vec3::new(-25.6, -3.2, -25.6), UVec3::new(512, 160, 512));
        let stone = e.world.palette.add(Material::new("stone", "#5f5c57").rough(0.85).strong(50.0));
        let brick = e.world.palette.add(Material::new("brick", "#b4553c").rough(0.9).strong(2.0));
        let mortar = e.world.palette.add(Material::new("mortar", "#d8d2c4").rough(0.95).strong(1.5));

        let mut floor = Volume::new(UVec3::new(256, 4, 256));
        floor.fill_box(IVec3::ZERO, IVec3::new(255, 3, 255), stone);
        e.world.add_body("floor", floor, Vec3::new(-12.8, -0.4, -12.8), Quat::IDENTITY, false);

        // A hollow brick tower with mortar lines, 2.4 m wide and 5 m tall.
        let mut tower = Volume::new(UVec3::new(24, 50, 24));
        for y in 0..50i32 {
            for z in 0..24i32 {
                for x in 0..24i32 {
                    let wall = x < 3 || x > 20 || z < 3 || z > 20;
                    let door = z > 20 && (9..15).contains(&x) && y < 22;
                    if wall && !door {
                        let joint = y % 5 == 4 || (x + z + if (y / 5) % 2 == 0 { 0 } else { 5 }) % 10 == 0;
                        tower.set(IVec3::new(x, y, z), if joint { mortar } else { brick });
                    }
                }
            }
        }
        e.world.add_body("tower", tower, Vec3::new(-1.2, 0.0, -7.2), Quat::IDENTITY, false);

        e.world.env.sun_dir = [-0.5, -0.8, -0.35];
        e.audio.set_acoustics(moloz::audio::Acoustics::named("outdoor").expect("preset"));
        self.me = Some(FirstPerson::spawn(&mut e.world, Vec3::new(0.0, 0.1, 4.0)));
        Ok(())
    }

    fn update(&mut self, e: &mut Engine, dt: f32) {
        let Some(me) = &mut self.me else { return };
        me.update(e, dt); // look, walk, jump, swim, V = fly; moves e.camera

        if e.input.captured && e.input.mouse_pressed(MOUSE_LEFT) {
            let ray = e.camera.forward();
            if let Some(hit) = e.world.raycast(e.camera.pos, ray, 40.0) {
                e.world.blast(hit.pos, 1.2, 4.0); // carve, scorch, push; the sound plays by itself
            }
        }
        e.ui.text(16.0, 16.0, 18.0, Ui::color("#ffffff", 0.9), "Click to blast  •  WASD, Space, V fly");
    }
}

fn main() -> Result<()> {
    run("Hello Moloz", Hello { me: None })
}
