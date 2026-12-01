# Roadmap

## Goal

Make physically rich, atmospheric games quickly — alone, in a small team, or with an AI
agent doing much of the work. That means:

1. **Simulated, not faked.** The world is voxels that really break; light, shadows, fog and
   reflections are traced through the same world, so they follow every change; sound comes
   from models of how things vibrate. A game gets all of it without asking.
2. **Generated, not hand-assembled.** Terrain, plants, buildings, characters (puppets),
   animation (a procedural animator) and sound (patches) are made by code and data. Assets
   from outside are welcome but never required.
3. **Text in, pictures out.** Every format is readable JSON (or Rust) with strict
   validation, and every result can be checked headless as an image, a GIF, numbers or a
   spectrogram. That is what lets an agent make a game and know it works.
4. **Fast on ordinary hardware.** A mid-range GPU at 1080p, 60 fps, in rich scenes, with
   a quality preset for weaker ones.

## Where it stands (December 2026)

Done and used by the games in the games repository (Glix, Sığınak, Son Vardiya, the lab):

- Rendering: brick-pool voxels, traced shadows/AO/GI/reflections, volumetric fog, water,
  clouds and weather, full post stack, quality presets, GPU timing per pass.
- World: carving, debris, fire, paint, structural physics (loads, hinges, tipping, dents),
  joints and ropes, triggers, queries, path finding, events, `.vox`, scene files.
- Characters: first-person controller, 2.5D side-scroller, pixel-art sprites, puppets with
  a procedural biped animator painted as pixel art.
- Sound: physically modelled patches (17 generators), 100+ built-ins, soundscapes, world
  sounds, spatial mixer with occlusion and reverb, recordings library, analysis and
  comparison against recordings.
- Tooling: headless screenshots, scripts, benchmarks, motion strips, audio recordings,
  GIFs; agent skills for games, verification, procgen, sprites and sound.

Known limits are listed at the end of [CLAUDE.md](CLAUDE.md).

## Milestones

### 0.2 — Usable by others *(next)*
Someone who clones the repository can make a small game in an afternoon.
- [x] Example game in the repository (`examples/forest`), smallest game (`examples/hello`)
- [x] README with media, quick start, documentation map; this roadmap
- [x] GIF recording tool, headless audio recording
- [ ] CI green on Linux, Windows and macOS (`.github/workflows/ci.yml` builds, tests and
      checks every sound; still to add: a headless shot on a software adapter)
- [x] Open source under the MIT licence; CONTRIBUTING.md
- [ ] `cargo generate` / template for a new game crate; `moloz-new-game` skill updated for it
- [ ] API pass on the prelude: names, error messages, docs on every public item
- [ ] Settings basics every game needs: window mode, resolution scale, volume sliders,
      key rebinding, gamepad input

### 0.3 — Bigger worlds
Islands become continents; bunkers become cities.
- [ ] Sparse CPU volumes (brick maps instead of dense boxes) and bodies beyond 512³
- [ ] Streaming: load and unload chunks around the camera; occupancy as a moving clipmap
- [ ] Clustered lights (hundreds of lamps), batched draws for thousands of small bodies
- [ ] Save and load a world (edited voxels, bodies, fire, weather, game state)
- [ ] Faster GI response to sudden changes (doors opening, walls blown away)

### 0.4 — Living worlds
- [ ] Vehicles: wheels and suspension on rapier, engine and tyre sounds driven by them
- [ ] 3D skeletal characters in the world (puppets as voxel figures, not only pixel art)
- [ ] Crowds and agents: steering, avoidance, simple behaviours on the nav grid
- [ ] Adaptive music system on the sound engine (stems, intensity, stingers)
- [ ] Sound: occlusion through materials (not just blocked/clear), diffraction around
      corners, convolution reverb from measured spaces, Doppler

### 0.5 — Shippable
- [ ] Packaging per platform, a crash reporter, a performance HUD for players
- [ ] Localisation of UI text, fonts for more scripts
- [ ] A Steam Deck-class quality preset holding 60 fps

### Later
- An in-engine level editor (place, paint, carve, light, preview sound)
- Scripting or mods (WASM)
- Networking for small co-op games
- A web build on WebGPU

## Plan for the next weeks

1. **CI** — the GitHub Actions workflow (build, tests, `sfx check` on three platforms) has
   to go green; then add a headless `--shot` of `hello` on a software (lavapipe) adapter.
2. **New-game template** — a `templates/game` crate copied by a script or `cargo generate`,
   with `status`/`view` commands, a sound, and the verify loop wired in; update the skill.
3. **Settings and input** — a small `settings` module (resolution scale, volumes per bus,
   bindings) with a ready menu built on the UI, gamepad through `gilrs`.
4. **Sparse volumes** — the biggest limit for large worlds; start with a brick-map
   `Volume` behind the same API, measured on the forest (memory, carve cost, build time).
5. **Sound realism** — keep matching generated sounds against recordings with
   `sfx compare` (impacts and footsteps first, then engines and doors), and grow the
   material table with more references (Sonniss GDC bundles in the library).
