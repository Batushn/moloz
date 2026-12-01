---
name: moloz-new-game
description: Start a new game on the Moloz voxel engine — crate layout in the separate games repo, the Game trait, building the world in code or from a scene file, a first-person player, scripted commands, and the headless check loop. Use when asked to make, prototype or scaffold a game or a test scene with Moloz.
---

# Starting a game on Moloz

Games live in their own crate, never inside the engine repository (the only exceptions
are the engine's examples: `examples/hello.rs` is the smallest game, `examples/forest/` a
complete one — read them first).

## 1. Crate

Anywhere, depending on the engine from GitHub:

```toml
[package]
name = "<name>"
version = "0.1.0"
edition = "2021"

[dependencies]
moloz = { git = "https://github.com/Batushn/moloz" }
```

In the original workspace (an engine checkout with a `../games` workspace next to it, its
own git repository), put it in `../games/<name>/` with `moloz = { path = "../../moloz" }`
and add `"<name>"` to `members` in `../games/Cargo.toml`. Build with `--release` (debug
builds are too slow for voxel worlds), or copy the `[profile.dev]` opt-levels from
`../games/Cargo.toml`.

## 2. Skeleton

```rust
use moloz::prelude::*;

struct MyGame { me: Option<FirstPerson> }

impl Game for MyGame {
    fn init(&mut self, e: &mut Engine) -> Result<()> {
        // Either load a scene file ...
        //   e.load_scene("scenes/level.json")?;
        // ... or build in code. World bounds = the region that gets shadows/AO.
        e.world = World::new(0.1, Vec3::new(-25.6, -3.2, -25.6), UVec3::new(512, 160, 512));
        let stone = e.world.palette.add(Material::new("stone", "#8d8f98").rough(0.8).strong(2.0));
        let mut floor = Volume::new(UVec3::new(256, 4, 256));
        floor.fill_box(IVec3::ZERO, IVec3::new(255, 3, 255), stone);
        e.world.add_body("floor", floor, Vec3::new(-12.8, -0.4, -12.8), Quat::IDENTITY, false);
        self.me = Some(FirstPerson::spawn(&mut e.world, Vec3::new(0.0, 0.1, 5.0)));
        Ok(())
    }

    fn update(&mut self, e: &mut Engine, dt: f32) {
        if let Some(me) = &mut self.me {
            me.update(e, dt); // look, walk, jump, swim, V = fly; sets e.camera
        }
        e.ui.text(16.0, 16.0, 20.0, Ui::color("#ffffff", 0.9), "hello");
    }

    // Scripted commands for headless testing: --do "FRAME: mycmd ..."
    fn command(&mut self, _e: &mut Engine, line: &str) -> Option<Result<String>> {
        match line.split_whitespace().next()? {
            "status" => Some(Ok("ok".into())),
            _ => None,
        }
    }
}

fn main() -> Result<()> {
    run("My game", MyGame { me: None })
}
```

## 3. Rules that save time

- Read `CLAUDE.md` in the engine root before using an API you have not used yet; it lists
  every module and convention (Y up, metres, a body's `pos` is its min corner, colours as
  `"#rrggbb"`).
- Give every game a `status` command and commands to place the camera, so the verification
  loop (skill `moloz-verify`) can drive it without a window.
- Static bodies: unrotated, positioned on multiples of the voxel size, at most 512 voxels
  per axis. Make a material's `strength` high for things that must not break.
- For buildings that should stand, bend and collapse believably, turn on structural physics:
  `world.foundation_level = 0.05` (top of the ground), give materials a `Behavior`
  (`.behave(Behavior::Metal)`, …; metallic ones are metal already), build the level, then
  `world.settle_all()`. Use `world.impact(at, dir, power)` for bullets and
  `world.blast(at, radius, strength)` for explosions. See "Structural physics" in `CLAUDE.md`
  and `../games/lab` for a worked example.
- Gameplay building blocks already exist (see "Gameplay APIs" in `CLAUDE.md`): tags and
  filtered queries, joints and ropes, triggers, an event queue, fire, holes by hardness,
  paint, voxel building, path finding, debug drawing, `.vox` import, slow motion, camera
  shake, carrying and throwing. Use them before writing your own.
- Sky and mood: `world.weather = Weather::fair()` (or `set_weather(Weather::storm(), 20.0)`
  to blend), `world.set_quality(Quality::Medium)` for slower GPUs, `style.gi` to tone the
  bounced light up or down. Lightning arrives as `Event::Lightning { distance, .. }`.
- Use `FirstPerson` for first-person movement, `procgen` for noise and shapes,
  `world.particles` presets for effects, `world.lights` for light, `World::scorch` for marks.
- If a game needs something general that the engine lacks, add it to the engine (with
  docs in `CLAUDE.md`), not as a copy inside the game.
