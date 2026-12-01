# Moloz

*Moloz* is Turkish for rubble. A voxel engine in Rust where everything can break, light
is traced through the world, and sound comes from physical models rather than recordings.

![Forest Island at sunset: a procedurally generated island, flown over](docs/media/forest_flyover.gif)

*`examples/forest`: a procedurally generated island with biomes, giant trees, water,
volumetric light and clouds. All of it voxels, built in half a second.*

| Weather | Destruction | Structural collapse |
|---|---|---|
| ![Weather changing from fair to storm to snow](docs/media/forest_weather.gif) | ![A house, a tree and a wall blasted apart](docs/media/destruction.gif) | ![A steel tower losing two legs and tipping over](docs/media/collapse.gif) |
| Clouds, rain, lightning and snow blend over seconds; surfaces get wet, snow settles. | `world.blast`: voxels carve, scorch and fall as debris bodies with real physics. | With structural physics on, cut supports and the rest holds, bends, tips or snaps. |

## The goal

**An engine for small teams — and AI agents — to make physically rich, atmospheric games
that are generated and simulated, not hand-assembled from asset packs.** Worlds are voxels
that can be dug, burnt and knocked down; light, shadow, fog, rain and reflections come from
one ray-traced picture of the world, so they follow every change; characters are posed 3D
figures painted as pixel art each frame; sounds are synthesized from how things vibrate.
Everything is data in readable text formats (scenes, sprites, puppets, sound patches) and
everything can be checked headless — screenshots, GIFs, benchmarks and recorded audio with
spectrograms — so a person or an agent can build and verify a game without opening a
window. Where it goes next: [ROADMAP.md](ROADMAP.md).

## What is in it

**Rendering** (wgpu: Vulkan, Metal, DX12)
- Ray-marched voxels, no meshes: one draw per body, empty space skipped per 8³ brick; one
  shared GPU brick pool, so memory follows content.
- Software ray tracing through a world occupancy grid (no RT cores): sun shadows, AO,
  probe GI with infinite bounces, off-screen reflections, volumetric fog with light shafts.
- Physically based materials (roughness, metal, glow), point and spot lights with traced
  shadows, water with refraction, caustics and buoyancy.
- Weather: ray-marched clouds, rain, snow, lightning, wetness and puddles, snow cover.
- TAA, bloom, auto exposure, depth of field, lens effects, outlines, posterize, letterbox;
  quality presets.

**World and physics** (rapier3d)
- Carving, holes by material strength, debris bodies, scorch marks, fire that spreads and
  burns structures down, paint.
- Structural physics: loads, foundations, tipping, plastic hinges that bend, brittle
  snapping, dents in metal.
- Joints and ropes, triggers, tags and queries, path finding on the voxel grid, events.

**Characters**
- `FirstPerson`: walk, sprint, crouch, jump, swim, fly, carry and throw.
- `SideScroller`: a 2.5D character with an Inside-like feel (momentum, ledge climbing,
  pushing, landing tiers, scripted mode).
- Pixel-art sprites from JSON with generated normal maps, lit by the voxel world.
- Puppets: 3D figures (skeleton + balls/limbs/eggs) rendered into pixel art every frame
  and animated procedurally (planted feet, IK, blended moves, gaze).

**Sound** ([docs/audio.md](docs/audio.md))
- Patches are JSON recipes of physical models — struck modes, colliding grains,
  stick-slip friction, turbulent air, bubbles, rain, fire, motors, combustion engines,
  dispersive wires — rebuilt with new random numbers on every play. No bare oscillators.
- 100+ built-in sounds (footsteps per surface, impacts per material, breaking, doors,
  levers, UI, machines, weather, weapons, explosions), soundscapes driven by parameters and
  the weather, automatic sounds for the world's impacts, collapses and explosions.
- Spatial voices with occlusion, buses and ducking, a shared reverb per space, a limiter.
- Recordings from a library (wav, ogg, flac, mp3): CC0 packs via `tools/fetch_library.sh`;
  built-ins prefer a recording when one is installed and fall back to generation.
- `sfx`: render to WAV + spectrogram with measurements, compare against real recordings.

**Tooling**
- Headless runs: `--shot` screenshots, `--do "FRAME: COMMAND"` scripts, `--bench` with GPU
  time per pass, `--live` motion frames, `--audio` recordings of the game's mix.
- `tools/gif.sh` records GIFs of any program headless (the ones above were made with it).
- Scene files, MagicaVoxel `.vox` import/export, procedural generation helpers, immediate
  mode UI, debug drawing.

![The laser pistol's sound: a falling dispersion chirp, as the sfx workbench draws it](docs/media/sfx_laser.png)

*The sound workbench's picture of `moloz:weapon/laser_pistol` — a struck tensioned wire,
which is how film blasters were made. You can't hear a PNG, but an agent can read one.*

## Quick start

You need a recent stable Rust (developed on 1.99) and a GPU with Vulkan, Metal or DX12.
On Linux also the ALSA headers for sound: `libasound2-dev` (Debian/Ubuntu),
`alsa-lib-devel` (Fedora) or `alsa-lib` (Arch). `ffmpeg` only for recording GIFs.

```sh
git clone https://github.com/Batushn/moloz.git
cd moloz
cargo run --release --example forest      # the island: WASD, mouse, V fly, K weather, 1–4 time of day
cargo run --release --example hello       # the smallest game: a brick tower to blast
cargo run --release --example viewer      # a scene file to fly around and break
cargo run --release --example viewer -- scenes/cozy.json
cargo test --release
```

| Example | What it shows |
|---|---|
| `forest` | A whole game: procedural island (`-- SEED`), biomes, trees, water, day/night, weather (K), digging and blasting, footsteps and a weather soundscape. |
| `hello` | The smallest game, ~60 lines: build a world in code, a first-person player, blasting. |
| `viewer` | Loads a JSON scene (`scenes/`), break things (LMB), throw (RMB), explode (E). |
| `sfx` | The sound workbench: `list`, `render`, `play`, `compare`, `gens`, `check`, `index`, `search`. |
| `sprite`, `puppet` | Bake a sprite or pose a puppet into a preview sheet. |

Sounds: `cargo run --release --example sfx -- play moloz:step/gravel` plays a built-in;
`tools/fetch_library.sh` adds ~470 CC0 recordings to `~/.local/share/moloz/library`.

## Making a game

A game is its own crate that depends on Moloz and implements `Game`:

```toml
[dependencies]
moloz = { git = "https://github.com/Batushn/moloz" }
```

```rust
use moloz::prelude::*;

struct MyGame { me: Option<FirstPerson> }

impl Game for MyGame {
    fn init(&mut self, e: &mut Engine) -> Result<()> {
        e.world = World::new(0.1, Vec3::new(-25.6, -3.2, -25.6), UVec3::new(512, 160, 512));
        let stone = e.world.palette.add(Material::new("stone", "#5f5c57").strong(50.0));
        let mut floor = Volume::new(UVec3::new(256, 4, 256));
        floor.fill_box(IVec3::ZERO, IVec3::new(255, 3, 255), stone);
        e.world.add_body("floor", floor, Vec3::new(-12.8, -0.4, -12.8), Quat::IDENTITY, false);
        self.me = Some(FirstPerson::spawn(&mut e.world, Vec3::new(0.0, 0.1, 4.0)));
        Ok(())
    }

    fn update(&mut self, e: &mut Engine, dt: f32) {
        if let Some(me) = &mut self.me {
            me.update(e, dt);
        }
    }
}

fn main() -> Result<()> {
    run("My game", MyGame { me: None })
}
```

Then check it without a window, the way every feature here was checked:

```sh
cargo run --release -- --shot shot.png --frames 120 --do "60: blast 0 1 -3 1.5"   # screenshot after a blast
cargo run --release -- --shot shot.png --bench 300                               # GPU ms per pass
cargo run --release -- --shot shot.png --frames 600 --audio mix.wav              # the sound, + mix.spectrum.png
tools/gif.sh clip.gif 0 240 3 640 -- ./target/release/my-game --size 1280x720    # a GIF
```

The full map of the API is [CLAUDE.md](CLAUDE.md) (written for agents, useful for people):
every module, the conventions (Y up, metres, `#rrggbb` colours), how each subsystem works,
the script commands and the known limits.

## Made with Moloz

| | |
|---|---|
| ![Glix: a child in a misty forest](docs/media/made_glix.jpg) | ![Glix: a dusty abandoned street](docs/media/made_glix_city.jpg) |
| **Glix** — a wordless 2.5D cinematic platformer: a misty forest, an abandoned city. | |
| ![Sığınak: waking on an operating table](docs/media/made_siginak_theatre.jpg) | ![Sığınak: the dormitories of a bunker](docs/media/made_siginak_dorms.jpg) |
| **Sığınak** — a 15-minute chapter in a Soviet magepunk bunker: puppets painted as pixel art, crowds that stare, chases, puzzles, a fully generated soundtrack of footsteps, machines and sirens. | |
| ![Son Vardiya: a harbour at night in the rain](docs/media/made_vardiya.jpg) | |
| **Son Vardiya** — a harbour plant on a stormy night: pixel-art sprites lit by the voxel world, rain, neon, searchlight drones. | |

These live in a separate games repository.

## Documentation

| | |
|---|---|
| [CLAUDE.md](CLAUDE.md) | The engine map: layout, build and verify, rendering passes, destruction, structural physics, gameplay APIs, procedural worlds, known limits. |
| [docs/scene-format.md](docs/scene-format.md) | JSON scene files: materials, bodies, environment, style, water, weather. |
| [docs/sprites.md](docs/sprites.md) | Sprites and puppets: formats, rigs, animation presets, pixel-art painting. |
| [docs/audio.md](docs/audio.md) | Sound: the API, patch format, generators, mixer, soundscapes, the library, the workbench. |
| [ROADMAP.md](ROADMAP.md) | The goal, where things stand, milestones and the next steps. |
| `.claude/skills/` | Workflows for AI agents (Claude Code picks them up): `moloz-new-game`, `moloz-verify`, `moloz-procgen`, `moloz-sprites`, `moloz-audio`. |

## Working with an AI agent

This repository is set up to be worked on by coding agents. `CLAUDE.md` is the map they
read first; the skills in `.claude/skills/` are step-by-step workflows (start a game,
verify a change headless, build a procedural world, draw sprites, design a sound). Every
format rejects unknown fields with the list of known ones, and every result can be seen as
a picture: screenshots and motion strips for visuals, spectrograms plus measurements for
sound (`sfx render`, `sfx compare` against real recordings). Ask for "a creaking door",
"a storm over the island" or "a 2.5D level in a flooded mine" and the agent has what it
needs to make it and to check it.

## Layout

```
src/            the engine (see CLAUDE.md for every file)
  shaders/      one WGSL file per render pass
  audio/        sound: patches, generators, mixer, library, analysis
examples/       forest/ (the example game), hello, viewer, sfx, sprite, puppet
scenes/         JSON scenes for the viewer
sounds/         built-in sound patches and soundscapes (moloz:NAME)
docs/           formats and subsystems; media/ for this page
tools/          gif.sh, fetch_library.sh
.claude/skills/ agent workflows
```

## Status

Moloz is young and moving fast: the API changes as games need things, and there are no
releases yet. It is developed on Linux with an NVIDIA GPU; other platforms should work
through wgpu and cpal but are not tested regularly. See [ROADMAP.md](ROADMAP.md) for what
comes next and the known limits in [CLAUDE.md](CLAUDE.md).

## Contributing

Moloz is meant to grow like Blender: built by the people who use it. Pick anything from
[ROADMAP.md](ROADMAP.md), fix a known limit, add sounds, scenes or examples, or test it on
your hardware — [CONTRIBUTING.md](CONTRIBUTING.md) explains how to build, check and send a
change.

## Licence

[MIT](LICENSE) — use it for anything, commercial games included. The bundled font
(`assets/font.ttf`, Noto Sans) is under the SIL Open Font License ([assets/OFL.txt](assets/OFL.txt)).
Sound recordings fetched by `tools/fetch_library.sh` are CC0 and are not part of the
repository.
