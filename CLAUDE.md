# Moloz

A voxel engine in Rust: ray-marched, physically based voxel rendering, destructible bodies,
rigid-body physics, water, particles, volumetric fog. Games live in **another repository**
(`../games`) and depend on this crate by path: `moloz = { path = "../../moloz" }`.

This repository is the engine: library, docs, examples (the scene viewer, the forest
island game, the sound/sprite/puppet workbenches), media for the README, and the skills in
`.claude/skills/` (how to start a game, verify changes, build procedural worlds, sprites,
sound). `README.md` is the front page for people; `ROADMAP.md` the goal, plan and
milestones (keep both current when features land); `CONTRIBUTING.md` how outside
contributions are checked. MIT licence (`LICENSE`); the font is OFL (`assets/OFL.txt`). Do not put other game code here; add
an engine feature only when a game needs it and it is general enough for other games.

## Layout

| Path | What lives there |
|---|---|
| `src/volume.rs` | `Volume`: dense 3D grid of material ids. Fill, carve, connected pieces, ray walk. |
| `src/material.rs` | `Material`, `Palette` (id 0 = empty, 1..=255 = materials). |
| `src/world.rs` | `World`: bodies, `raycast`, `carve_sphere`, `explode`, `step`. **The gameplay API.** |
| `src/structure.rs` | Structural physics: what holds what up, overloads, tipping, plastic hinges, dents, `impact`, `blast`. |
| `src/query.rs` | Tags on bodies, `Query` filters, `raycast_with`, `spherecast`, `closest_point`, `bodies_in_sphere/box`, `material_at`, per-body helpers (bounds, velocity, damage, `set_transform`, `set_dynamic`, layers, `drive_to`). |
| `src/joints.rs` | `add_joint` (ball, hinge, slider, fixed; limits, motors, break force), ropes (`add_rope`, `break_rope`). |
| `src/trigger.rs` | Box and sphere triggers: `bodies_in_trigger`, `point_in_trigger`, enter/exit events. |
| `src/events.rs` | `Event` queue: explosions, collapses, impacts, broken joints, triggers, fires, custom. |
| `src/fire.rs` | Fire spreading over flammable voxels (`ignite`, `extinguish`, `fire_count`). |
| `src/edit.rs` | `make_hole` (soft/medium/hard reach), `paint`, `set_voxels`, `remove_voxels`. |
| `src/nav.rs` | `find_path` for walkers and fliers on the occupancy grid. |
| `src/debug.rs` | `world.debug`: lines, crosses, boxes, labels, watches, log drawn over the frame. |
| `src/vox.rs` | MagicaVoxel `.vox` load (`World::add_vox`) and save. |
| `src/physics.rs` | The only file that talks to rapier3d. |
| `src/occupancy.rs` | World-wide solid/empty grid with mips, used for shadows and AO. |
| `src/env.rs` | `Environment` (sun, sky, haze, volumetric fog), `Water`, `Style` (post-processing, GI, clouds and art knobs), `Quality` presets. |
| `src/sprite.rs` | Pixel-art sprites from JSON (`docs/sprites.md`): generated normal maps, rigs, animation presets, baking; `world.sprites`, drawn into the G-buffer and stamped into occupancy. |
| `src/puppet.rs` | `Puppet`: a 3D figure (skeleton + balls/limbs/eggs, JSON) rendered into a sprite's pixels every frame with true normals; `Biped` animates the standard skeleton procedurally (gait with planted feet, IK, blends, key-framed moves, gaze, sit/point/cower/bang). `pixel_art` paints it as pixel art (tone ramps, clustered light, surface texture) — the look for characters. Preview: `examples/puppet.rs`. |
| `src/side.rs` | `SideScroller`: ready 2.5D character drawn as a sprite. Inside-like feel: momentum (`accel`/`brake`, `air_control`), turn skid, variable jump with lighter apex and heavier fall, coyote time, lean into speed and landing squash, footstep dust, crouch/sneak (Ctrl), ledge climb (not onto bodies tagged `noclimb`), push `pushable` bodies, landing tiers (`landed`, `fell_to_death` past `fatal_fall`), `SideMode::Script` for ropes and cut scenes. |
| `src/font5.rs` | 5×9 pixel font (Latin, Turkish, Cyrillic) for signs built from voxels: `font5::pixels(text)`. |
| `src/weather.rs` | `Weather` (clouds, rain, snow, wind, lightning), `set_weather` blending, wetness and snow cover, splashes. |
| `src/light.rs` | `Light`: point and spot lights, in `world.lights`. |
| `src/particles.rs` | `Particles` (in `world.particles`): presets, `emit`, `chips`, emitters. Simulated in `World::step`. |
| `src/gpu_timer.rs` | GPU time per render pass (timestamp queries). |
| `src/scene.rs` | JSON scene files → `World`. Format: `docs/scene-format.md`. Scenes: `scenes/`. |
| `src/render.rs` | wgpu renderer; the pass list is at the top of the file. |
| `src/brickpool.rs` | GPU voxel storage: one pool of 8³ bricks shared by all bodies, a brick table per body. |
| `src/shaders/` | One file per pass. `common.wgsl` (globals, occupancy tracing, clouds, GI sampling) is prepended to all but `noise.wgsl` and `shelter.wgsl`; `ssr.wgsl` also to `reflect` and `water`. |
| `src/audio/` | Sound (`engine.audio`, `docs/audio.md`): JSON patches of physically modelled layers (`patch.rs`, generators in `gen/`: struck modes, grains, friction, air, water, fire, motors, engines, wires, recordings), effects (`fx.rs`), the mixer on the audio thread (`mixer.rs`: spatial voices with occlusion, buses, ducking, shared reverb from `Acoustics`, limiter), recordings and the library (`library.rs`), soundscapes, measurements and spectrograms (`analysis.rs`). Built-in sounds: `sounds/` (`moloz:NAME`). |
| `src/app.rs` | Window loop, `Engine`, `Game` trait, headless mode, `--do` commands. |
| `src/ui.rs` | Immediate-mode UI: `rect`, `panel`, `text`, `button`. Virtual 720-tall coordinates. |
| `src/input.rs`, `camera.rs` | Input state (keys, mouse, cursor) and camera (`ray`, `project`). |
| `src/procgen.rs` | Noise (`fbm2`, `ridge2`, `noise3`), `Rng`, shapes (`capsule`, `blob`, `cylinder`), `World::add_chunked` for huge terrain. |
| `src/controller.rs` | `FirstPerson`: ready mouse-look/walk/sprint/crouch/jump/swim/fly character with carrying (E) and throwing, natural head bob (`head_bob`, `stepped`, `landed`); one `update` call per frame. |
| `examples/viewer.rs` | Flies around a scene file: `scenes/demo.json` (plain), `scenes/cozy.json` (cozy diorama). The engine's own test bed. |
| `examples/forest/` | **Forest Island**, the example game: a procedural island with biomes (`island.rs`: columns, biomes, chunked terrain; `trees.rs`: plants; `palette.rs`: materials), day and night, weather, fireflies, footsteps and a weather soundscape. Commands: `view X Y Z YAW PITCH` / `view off`, `overview`, `tp X Z [YAW PITCH]`, `time 0..3`, `biome X Z`, `blast X Y Z`, `hud off`, `status`; K cycles the weather; `-- SEED`, `--occupancy 2`. |
| `tools/` | `gif.sh` (record a GIF of any program headless: `--live` frames → ffmpeg), `fetch_library.sh` (CC0 sound packs into the library). |
| `docs/media/` | GIFs and stills used by `README.md` (recorded with `tools/gif.sh`). |
| `examples/sprite.rs` | Bakes a sprite file into a preview sheet (colours, normals, lit). |
| `examples/puppet.rs` | Poses a puppet through every move into a preview sheet. |
| `examples/sfx.rs` | The sound workbench: `render` (WAV + spectrogram + measurements and warnings), `play`, `gens`, `list`, `check`. |
| `.claude/skills/` | `moloz-new-game`, `moloz-verify`, `moloz-procgen`, `moloz-sprites`, `moloz-audio`. |

## Build, run, verify

```sh
cargo build --release
cargo test --release                               # volume, structures, every gameplay API (feature_tests.rs)
cargo run --release --example viewer               # window: WASD, mouse, LMB break, RMB throw, E explode
cargo run --release --example viewer -- scenes/cozy.json
```

The forest island (`cargo run --release --example forest`, 0.2 m voxels, 3.6 M voxels,
~200 bodies) is the big test scene in this repository. More live in `../games` (a separate
repository, when present): `showcase` (renderer features + benchmark flight), `lab`
(structural physics stations); their commands are in `../games/CLAUDE.md`.

**Check any visual or gameplay change without a window.** `--shot` runs headless, simulates
`--frames` frames at 60 Hz, saves a PNG and prints body/voxel counts. `--do "FRAME: COMMAND"`
scripts what happens. Then open the PNG and look at it.

```sh
V=./target/release/examples/viewer
$V --shot shots/a.png --frames 90 \
  --do "5: carve -1.5 1.2 1 1.3" --do "20: explode 6 0 2.5 8 4" --do "89: cam 11 3 8 40 -15"
$V --shot shots/b.png --bench 120     # ms per frame: update, render, GPU per pass
$V scenes/cozy.json --shot shots/c.png --do "style posterize 5" --do "env fog_density 0.03"
../games/target/release/showcase --shot shots/d.png --size 1920x1080 --do "0: path 14" --bench 120
```

`--bench` prints wall time per frame, CPU time inside `render`, **GPU milliseconds per
pass** plus the whole GPU frame, the worst update / GPU frame with its frame number (put
an event like `--do "40: blast X Y Z"` inside the bench to catch hitches), and voxel GPU
memory (brick pool vs what dense textures would take). `MOLOZ_TIMELINE=N` adds a line
every N bench frames (update, render, worst frame, render CPU per stage, body/particle
counts, RSS, physics and internal collection sizes): run a long bench with periodic blasts
to check that nothing degrades over time. Use it before and
after any rendering or destruction change. Screenshots render 24 warm-up frames first so TAA
and auto exposure settle; `--live` instead draws every simulated frame (TAA in motion), and
then `--do "N: snap PATH.png"` saves frame N as well: one run gives a motion strip (check
animation and camera follow frame by frame).
`MOLOZ_SLOW=1` prints any physics step slower than 8 ms (`MOLOZ_SLOW=3`: 3 ms) with where
its time went, slow `after_edit` parts (loose pieces, splitting, necks), slow occupancy
refreshes (static/dynamic/mips cells) and oversized dynamic stamps. `MOLOZ_STRUCT=1` prints structural
decisions (what fell, why, neck sizes, hinge bend and force); `MOLOZ_IMPACTS=1` prints every
impact the engine turned into damage. `MOLOZ_TRACE=1` (window) prints
every 2 s where frame time goes: tick, swapchain acquire, render (CPU), present, GPU frame.
Windowed frame rate on Wayland is capped by the monitor the window lands on, even with
`--novsync`, and an idle-ish GPU clocks down; judge GPU cost by `--bench` headless.

Commands (`Engine::command` in `app.rs`): `cam X Y Z YAW PITCH`, `look X Y Z`,
`carve X Y Z RADIUS [POWER]`, `shoot RADIUS [POWER]`, `blast X Y Z RADIUS [STRENGTH]` (carve, scorch, push, dents: `World::blast`), `explode X Y Z RADIUS STRENGTH` (pushes dynamic bodies only),
`style KEY VALUE`, `env KEY VALUE`, `click X Y` (press the left button at a pixel for one frame), `info`,
`fallen` (lists dynamic bodies that are not debris: what came down), `timescale S`, `shake S`,
`ignite X Y Z`, `extinguish X Y Z R`, `fires`, `hole X Y Z SOFT MEDIUM HARD`,
`paint X Y Z R #RRGGBB [ALPHA] [CHANCE]`, `rope X1 Y1 Z1 X2 Y2 Z2 [SLACK]`,
`path X1 Y1 Z1 X2 Y2 Z2` (draws the path), `events` (prints and clears the queue), `debug`,
`weather NAME [SECONDS]` (clear, fair, cloudy, overcast, rain, storm, snow, fog),
`weather KEY VALUE`, `weather` (prints it), `wind X Y Z`, `wet V`, `snowcover V`, `strike`,
`quality low|medium|high|ultra`, `sound NAME [X Y Z]`, `sound stop`, `acoustics NAME`,
`bus NAME DB`, `audio`.
**Sound** is checked the same way: `--audio FILE.wav` mixes the game's sound offline in
step with the frames and saves it with `FILE.spectrum.png`; look at the picture. Single
sounds: `cargo run --release --example sfx -- render NAME` (skill `moloz-audio`).
`style debug 1..5` shows lighting only, normals, fog, distance or GI only. `MOLOZ_SLOW=1` also
prints where the time of any slow `World::step` went (settle, physics, loads, fire…). Add new ones there when a feature needs scripting.
A game adds its own by implementing `Game::command` (see `../games/CLAUDE.md` for theirs).

Reference numbers (RTX 3070, 1920×1080): showcase path 14 ≈ 5 ms GPU per frame (GI 0.6);
forest overview ≈ 6.5 ms (gbuffer 1.8, GI 0.8), 11.6 MB of voxel bricks where dense
textures took 32 MB; forest with fair clouds filling the sky: clouds 0.23 ms; rain or snow
0.03 ms. Quality low on the forest: 3.7 ms. Blasts cost 2–7 ms CPU, with no lasting
slowdown over 40 blasts.

## Conventions

- Right-handed, Y up, metres. One voxel = `World::voxel_size()` (0.1 m in most scenes, 0.2 m on the forest island).
- A body's `pos` is the world position of its volume's **minimum corner**; `rot` rotates about that corner.
  Voxel `(x,y,z)` occupies `[x,x+1]×[y,y+1]×[z,z+1]` in voxel units.
- Static bodies should sit on multiples of the voxel size and be unrotated, so they line up
  with the occupancy grid and get exact shadows.
- Camera yaw 0 looks down −Z; yaw and pitch are in degrees.
- Colours are `"#rrggbb"` sRGB strings everywhere in data.
- Scene files reject unknown fields: a typo is an error, not a silent no-op.

## How rendering works

Deferred, HDR, physically based. Everything that needs to know "what is out there" — sun
shadows, AO, GI, off-screen reflections, fog shafts, where rain falls — traces rays through
one world-wide occupancy grid (software ray tracing on voxels, like Teardown; no RT cores
needed, and it follows destruction for free). Level 0 of the grid stores each cell's
material id, so a traced ray knows the colour, roughness and glow of what it hit.

In order (see the top of `render.rs`):

0. **Shelter** (`shelter.wgsl`, compute, only after the grid changed and while the weather
   needs it): per grid column the highest solid cell: rain falls and surfaces get wet
   or snowy only above it.
1. **GI probes** (`gi.wgsl`, compute): probes every ≥0.6 m (at most 160 k) store the light
   arriving from 6 directions. Each frame ~8 k of them trace `gi_rays` rays (2×2×2-cell
   steps once a few cells out): misses see the sky and the cheap clouds, hits are shaded
   with sun (shadow ray), last frame's probes (so light bounces again and again), lamps and
   glow. Updated in place in a buffer, blended 10% per update, copied to a filterable 3D
   texture. Probes far from any geometry trace a quarter of the rays. The first 12 frames
   trace every probe.
1b. **Upload** (`brickpool.rs`): changed regions (`Body::dirty`) are cut into 8×8×8 bricks;
   non-empty bricks go into one shared GPU pool (a 3D texture that grows in depth), empty
   ones give their slot back, and each body's brick table (one storage buffer for all)
   says where its bricks are. GPU memory follows content, not bounding boxes, and new
   debris never creates textures.
2. **G-buffer**: each body inside the view frustum is one draw call of its bounding box.
   Sprites follow as instanced cards that read the sprite atlas (normal x, y and material
   id per pixel, unfiltered) and write exactly what voxels write.
   The fragment shader walks the view ray through the body's bricks (empty ones in one
   step) and voxels. Writes colour + material id, normal, ray distance and depth. No meshes
   exist anywhere.
2b. **Clouds** (`clouds.wgsl`, quarter size, only when `weather.clouds` > 0): a curved
   cloud layer ray-marched through tiling Perlin-Worley noise (made on the GPU at start,
   `noise.wgsl`), light marched towards the sun, multiple-scattering approximation.
   Checkerboarded (half the pixels per frame) and blended into last frame's result,
   reprojected by direction. 14–28 steps (`style clouds`), 3 light steps (4 on 2).
3. **Lighting**: GGX shading using each material's `roughness`/`metallic` (palette row 1).
   Sun shadows are rays traced through the world occupancy grid's mip pyramid, dimmed by
   `cloud_shadow` (one look at the cloud layer along the sun). Ambient light is the GI
   probes around the pixel (8 probes, those behind the surface ignored so light does not
   leak through walls) times AO from the same mips. Point/spot lights loop over
   `world.lights` (optional traced shadows). Wet surfaces darken and gloss up (puddles
   with rain ripples on flat ground), snow covers upward faces, lightning flashes. Under
   water: absorption and animated caustics. Sky pixels get the clouds. Also writes how
   much environment each pixel reflects.
4. **Reflect**: screen-space reflections; where they find nothing, the ray is traced
   through the occupancy grid and the hit shaded (sun with a shadow ray, GI, glow) —
   ray-traced reflections of things off screen. Blurry ones read the GI probes in the
   reflected direction. Glossy lobes are jittered per frame; TAA averages them.
5. **Water**: Gerstner-wave grid around the camera; refraction of a copy of the scene,
   depth tint, SSR, shadow-aware sun glitter, shore foam.
6. **Volumetric** (half size): ray-marched fog with sun shafts (coarse occupancy shadows),
   sky light and lights, 8–20 steps with an ordered 4×4 dither that shifts each frame;
   composite blurs it with 8 depth-aware taps. Under water it becomes murk.
7. **Composite**: haze, under-water absorption, fog; outline ink is computed here and
   carried in alpha. Haze blends towards `sky_base` (the sky **without** the sun disc):
   mixing in `sky()` made the sun shine through walls in hazy distance.
8. **Particles**: sorted soft sprites, lit per particle; premultiplied alpha so smoke and
   additive glow share one pipeline.
8b. **Precipitation** (`precip.wgsl`): rain streaks / snowflakes generated from the
   instance index and time (no CPU work), hidden under roofs (shelter map) and behind
   geometry, drawn into their own layer that post lays over the image.
9. **TAA**: jittered camera; bodies write motion vectors in the G-buffer (from last frame's
   model matrix), sky and water reproject by depth; YCoCg variance clipping. Outline ink
   rides along in alpha.
10. **Bloom** (13-tap down / tent up, 6 levels), **anamorphic** streaks, **auto exposure**.
11. **Post**: upscales when `Style::render_scale` < 1, then chromatic aberration, tilt shift,
    sharpen, depth of field (`style.dof`, `focus`: gathered from the distance buffer,
    foreground blur spills over what is behind it), rain/snow layer, natural lens
    vignetting (cos⁴, scales with the fov), bloom,
    lens flare, exposure, ACES or AgX, outline ink, contrast, saturation, posterize, grain,
    crosshair, cinema bars (`style.letterbox` = aspect ratio).

Cost control: `world.set_quality(Quality::Low | Medium | High | Ultra)` (command `quality
low`) sets render scale, GI on/off and rays, traced reflections, cloud steps, shadow rays
and precipitation density together. Low turns off GI, traced reflections, SSR and the
cloud ray-march.

Noise control: soft shadows, glossy reflections and fog are stochastic (a few rays per pixel,
changing every frame) and TAA averages them. Reflections sample a narrowed GGX lobe and clamp
bright hits on rough surfaces; fog is blurred when composited. If you add a stochastic
effect, keep its per-pixel variance low or it shows as a crawling dither.

Every look knob is data in `Environment`, `Style` and `Water` (see `docs/scene-format.md`),
changeable at runtime with `--do "style KEY VALUE"` / `env KEY VALUE`. The cozy look:
`bevel`, `shadow_tint`, `tilt_shift`, `outline`, pastel palette, narrow `fov`. The cinematic
look (showcase): `volumetric`, `auto_exposure`, `anamorphic`, `lens_flare`, `chromatic`, `grain`.

`Globals` in `render.rs` and `common.wgsl` must stay identical, field for field. Same for
`BodyUniform`/`BodyU`, `LightGpu`/`Light`, `ParticleGpu`/`Inst`. WGSL notes: index arrays
with a loop variable only when they are `var`, not `let` (it silently misbehaved); `patch`
is a reserved word. Effects applied before tone mapping lose contrast on bright pixels —
that is why outline ink is applied in post, after tone mapping.

### Keeping frames even (lessons from profiling)

- Occupancy is refreshed only where things changed: changed boxes are merged only when
  that saves work, dynamic bodies are re-stamped only after moving a third of a voxel (or
  changing voxels), and sparse or tilted bodies are splatted voxel by voxel instead of
  sampling every cell of their box. Merging all boxes into one once cost 100–1600 ms per
  frame with debris spread around the lab.
- Dents grow a body only as far as voxels can move, and dynamic bodies that became mostly
  empty are cropped (`shrink_to_fit`): a dented tower piece once had a 89×92×88 grid for 4 voxels.
- Structural contacts are cached per body revision; centres of mass are kept incrementally.
- `World::set_occupancy_cell(m)`: cells bigger than voxels (a cell is solid when any voxel
  in it is). 2× the voxel size = 1/8 of the memory and cheaper shadow, AO and fog rays;
  use it for big worlds or fine voxels (forest: `--occupancy 2`).

## Lights, water, particles

- `world.lights.push(Light::point(pos, "#ffb46b", 6.0, 10.0))`, `Light::spot(pos, dir, color,
  intensity, cone_deg, range).with_shadows()`. Edit `intensity`/`pos` every frame to flicker
  or follow. Max 128; each costs a loop iteration per pixel within its range.
- `world.water = Some(Water { level, area, .. })`. `world.in_water(p)`, `world.water_hit(o, d, max)`.
  Dynamic bodies get buoyancy from their voxel volume (density < 1000 floats).
- `world.particles.emit(Preset::Sparks, pos, normal, 20)`, `.chips(pos, normal, color, 12)`,
  `.add_emitter(Emitter::new(Preset::Fire, pos, 60.0).scaled(0.8))`, or `spawn(Particle { .. })`.
  Sparks and chips bounce off solid voxels and die in water.
- `World::set_scale(ghost, s)` draws a ghost at a finer voxel size (first-person weapons).

## Characters and ghosts

- `FirstPerson::spawn(&mut world, feet)` + `me.update(engine, dt)` is a complete
  first-person character (V toggles flying). Build on it rather than writing movement again.
- `world.physics.add_character` makes an upright, frictionless capsule that collides with
  everything. Steer it by reading and setting its velocity (`character`, `set_character_velocity`).
- `World::add_ghost` makes a body that is drawn but has no physics and cannot be carved;
  move it with `set_pose`. Flags: `hittable` (rays stop at it), `shadow`, `visible`.
  Typical uses: character figures, held weapons, ropes.
- UI is immediate mode: call `engine.ui.panel/text/button` every frame inside `Game::update`.
  Check `engine.ui.hot()` before treating a click as a click on the world. The font is
  `assets/font.ttf` (Noto Sans Bold, OFL licence); it includes Turkish letters.
- Mouse: first-person games leave `engine.capture_cursor` true. Cursor-driven games set it
  to false and use `engine.input.cursor` with `camera.ray(cursor, engine.screen)`.
- `Style::crosshair` draws a centre dot; `Engine::status` shows text in the window title.

## How destruction works

`World::carve_sphere` removes voxels whose material `strength` ≤ the tool's `power`, then
`after_edit` finds what broke off. Pieces no longer attached become new dynamic bodies;
pieces under `min_debris_voxels` are deleted.

- Static bodies: `Volume::loose_pieces` searches only around the hole, heading downwards
  first, for pieces that no longer reach the bottom layer (y = 0). Cost depends on the hole,
  not the body (0.5 ms on a 2-million-voxel floor; a full flood fill took 29 ms).
- Dynamic bodies: full `components()`, keep the largest piece (they are small).
- Static colliders get fixed zero mass properties (`physics.rs`); otherwise rapier
  recomputes the mass of every voxel when one is removed (77 ms on the showcase floor).
- `World::scorch(center, radius)` blackens exposed surfaces (each material gets a
  `"<name>#burnt"` twin). `World::set_scale` is for drawing only.

## Structural physics

Off unless a game sets `world.foundation_level` (a height in metres). Then:

- **Foundations** are static bodies whose bottom is below `foundation_level` (anchored in
  the ground), plus anything `set_foundation(id, true)` marks (`add_chunked` marks its
  chunks). `set_foundation(id, false)` makes a body that merely stands on the ground.
- Every other static body must be held up through a chain of touching static bodies down
  to a foundation, or it falls. Call `world.settle_all()` once after building the level;
  later checks run by themselves around every change (`settle`).
- **Loads**: a body carries its own weight, what rests on it (shared between its
  supports) and what hangs from it. Contacts below carry compression, contacts beside and
  above carry tension and bending; capacities scale with contact area, material `strength`,
  the `behavior` factors (`structural_factors`) and `world.structural_strength`.
  Separate bodies hanging from each other only hold light things (`BOND`).
- **Tipping**: a body that only rests on things (nothing beside it, nothing shared resting
  on top) falls over when its centre of mass leaves the area it stands on.
- **Necks**: after a cut, a piece of the same body held only by a thin neck (found by a
  min-cut, `neck_cut`) holds, snaps (brittle: the crack crumbles, the piece falls) or bends:
  metal and wood become a dynamic piece on a plastic hinge (`add_hinge`: a joint whose motor
  resists up to the yield torque, so it bends slowly and stops). Hinges break past
  `max_bend` (wood ≈ 17°) or `max_force`.
- **Impacts**: contact force events give the point; the jolt (mass × change of velocity)
  gives the damage, divided by `impact_resistance` and by the hitter's footprint. Metal
  dents (`dent` pushes voxels in, growing the body if needed), brittle stuff carves and
  shatters. Dynamic loads resting on static bodies are re-checked every 20 steps.
- Gameplay API: `world.impact(at, dir, power)` for bullets, `world.blast(at, radius,
  strength)` for explosions (carve, scorch, push, dents, then settle), `world.dent`.
  `max_debris` caps loose debris bodies (oldest go first).

Tuning: strengths are game-scale, not real MPa. `../games/lab` has one station per
behaviour (beams in walls, a pavilion, loaded steel and wood shelves, plates to shoot, a
hut to drop blocks on, a free-standing steel tower) and the unit tests in `structure.rs`
lock in the basics: floating falls, off-balance tips, steel bends, wood snaps.

## Gameplay APIs

A toolbox in the spirit of what voxel sandbox games expose to scripts; all on `World`
unless noted, all covered by `src/feature_tests.rs`.

- **Tags and queries** (`query.rs`): `set_tag(id, "door", "")`, `tagged`, `tag`. Filters:
  `Query::new().require("enemy").exclude("dead").reject(me).only_dynamic()`, then
  `raycast_with` (exact voxels), `spherecast` (thick ray), `closest_point`,
  `bodies_in_sphere/box`. Physics-based queries see bodies only after the next `step`.
- **Bodies**: `bounds`, `centre_of_mass`, `velocity(_at)`, `damage` (0..1 lost),
  `set_transform`, `set_dynamic`, `set_gravity_scale`, `set_damping`, `set_layers(id, layers,
  mask)` (collide only when each is in the other's mask), `drive_to` (pull a point towards a
  target: holding, magnets, cranes). Tag a body `keep` so debris cleanup never removes it.
- **Joints** (`joints.rs`): `add_joint(a, Some(b) | None, JointSpec::new(JointKind::Hinge, at)
  .axis(Vec3::Y).limits(0.0, 1.9))`, `set_joint_motor`, `set_joint_target`,
  `set_joint_break_force`, `joint_movement`, `jointed_bodies`. Ropes: `add_rope(a, pa, b, pb,
  RopeSpec::new(material).slack(0.1))` makes jointed segments (layer 30, they do not collide
  with each other); shooting a segment cuts it. Joints vanish when either body is removed or
  rebuilt as another rigid body (`grow_body`, a static anchor turning dynamic).
- **Triggers** (`trigger.rs`): `add_trigger(Trigger::boxed(name, lo, hi))`, `bodies_in_trigger`
  (body centres), `point_in_trigger`, `trigger_empty`; enter/exit events at 10 Hz.
- **Events** (`events.rs`): `take_events()` each frame for sounds, score, quests;
  `post_event(name, value)` for your own.
- **Fire** (`fire.rs`): `Material::flammable` (auto: wood 1, soft 0.5, others 0). `ignite(p)`
  lights a small patch; flames spread (mostly upwards and with `particles.wind`), blacken,
  burn voxels away (structures then fail), light their surroundings (`flash_light`) and smoke.
  Water and `extinguish(lo, hi)` put it out; `max_fires` caps it, `fire_spread` scales it,
  `blast_ignites` lets explosions start fires.
- **Editing** (`edit.rs`): `make_hole(p, soft, medium, hard)` reaches further into weak
  materials (`HOLE_SOFT/MEDIUM/HARD` strength classes); `paint(p, r, "#hex", alpha, chance)`
  recolours surfaces (palette twins `name@rrggbb`, quantised); `set_voxels` builds (grows the
  body when needed), `remove_voxels` removes with the usual consequences.
- **Paths** (`nav.rs`): `find_path(from, to, &PathOptions::walker() | flier())` → `Path {
  points, reached, length }` on the occupancy grid (follows destruction; headless code calls
  `refresh_occupancy` first).
- **Debug drawing** (`debug.rs`): `world.debug.line/cross/aabb/axes/label/path`, `line_for`
  (stays N seconds), `watch(name, value)`, `print(text)`. Drawn over the frame after
  `Game::update`, also in `--shot` images.
- **.vox** (`vox.rs`): `world.add_vox(path, pos, dynamic, &base_material)` adds every model
  (Z-up converted to Y-up, scene translations kept, MATL metal/glass/emit mapped);
  `vox::save(path, &volume, &palette)`.
- **Engine** (`app.rs`): `engine.time_scale` (slow motion), `engine.shake(strength)` and
  `world.shake_at(p, s)` (camera shake, used by `blast`), `view_camera()` (the camera with
  shake, what is drawn). `world.flash_light(light, seconds)` for muzzle flashes and blasts.
- **Weather** (`weather.rs`): `world.weather` (clouds, rain, snow, wind, lightning, haze;
  also a `weather` block in scene files), `set_weather(Weather::storm(), 20.0)` blends over
  20 s, `Weather::named("rain")`. The engine calls `update_weather` each frame: surfaces
  get wet in ~25 s of rain and dry over minutes (`wetness()`), snow settles (`snow_cover()`),
  clouds drift with the wind, wind drives `particles.wind` while it blows, splashes land
  around the camera (`rain_lands_at`), lightning posts `Event::Lightning { at, distance }`
  (thunder after `distance / 343` s) and flashes the scene (`strike_lightning` by hand).
- **Sprites** (`sprite.rs`, `docs/sprites.md`, skill `moloz-sprites`): `load_sprite`,
  `add_sprite`, `sprites.play / finished / get_mut` (`pos`, `facing`, `speed`, `shadow`).
  Shadow-casting sprites are stamped into the occupancy grid as a slab, so they shadow
  lamps and cut light beams in fog. `style.pixel_height` renders a fixed-height image blown
  up with hard pixels and no camera jitter. Sprites take `tilt` (degrees) and `squash`
  (scale), both about `pos`. `world.lock_2d(body)` and
  `physics.lock_character_2d` keep a 2.5D game in its plane; `SideScroller` (`side.rs`)
  is a complete 2.5D character; `SideScroller::spawn_puppet` draws it as a `Puppet`
  (`puppet.rs`, a posed 3D figure rendered to pixels each frame — use it for main
  characters). `sprites.set_frame` replaces a frame at runtime (only it is uploaded). Lights with shadows also shadow their volumetric beams
  (only where they add visible light; same for surface shadow rays).
- **Big fine-voxel worlds**: `World::with_cells(voxel, origin, size, cell)` sets up the
  occupancy grid with cells coarser than the voxels from the start (glix: 5 cm voxels,
  20 cm cells over 150 m).
- **Follow cameras**: `camera.keep_in_view(p, aspect, letterbox, safe)` slides the camera
  just enough that `p` stays inside the middle share `safe` of the picture — a guarantee
  on top of any framing (glix pans with it sideways and tilts for height).
- **Cinematic** (`Style`): `dof` + `focus` (depth of field; set `focus` to the distance of
  what matters, e.g. the gameplay plane), `letterbox` (2.39), `camera.roll`.
- **Player** (`controller.rs`): `FirstPerson` picks up dynamic bodies up to `max_carry` kg with
  E (`grab_key`), holds them with `drive_to`, throws with LMB (`threw` is true that frame;
  check `holding()` before firing a weapon). `interact_target` is the `interact`-tagged body
  under the crosshair; `aim` the body there. Tag `nograb` to forbid carrying.

## Procedural worlds

`procgen.rs` has the building blocks; `examples/forest/` is the worked example (biomes from
temperature/moisture noise, chunked terrain, parallel tree growth). Rules learned there:

- Precompute per-column data (height, biome) once, then let `add_chunked`'s per-voxel
  closure only read it. 33 M voxels generate in well under a second on 16 threads.
- Fill terrain only a few voxels below the surface, but down to the lowest neighbouring
  column, so the shell stays connected and each chunk's lowest layer anchors it.
- Big plants are separate static bodies: build into a generous `Volume`, then `cropped()`.
- Budget: occupancy costs about 2.2 bytes per voxel of `bounds` on the CPU and 1.15 on the
  GPU; a larger voxel size (0.2 m) buys a bigger world.

## Known limits / next steps

- One draw call per visible body; fine for hundreds to a few thousand, not tens of thousands.
  The brick indirection costs ~10% gbuffer time against the old per-body textures.
- Each body's CPU `Volume` is still dense (its bounding box); big worlds are many bodies
  (`add_chunked`). Occupancy is dense over the scene bounds (shrink it with
  `set_occupancy_cell`).
- A body is at most 512 voxels per axis. Big levels = several bodies.
- Shadows and AO only exist inside the scene's `bounds`.
- The occupancy texture is sized when the renderer starts; do not swap in a `World` with
  different bounds afterwards.
- GI is coarse (probes ≥ 0.6 m apart) and lags ~1 s behind sudden changes; thin walls can
  still let a little light through, and dense foliage counts as solid (forests get dark
  under the canopy). Emissive voxels light their surroundings only through GI (soft, no
  shadows); place a `Light` for a sharp glow.
- Fog outside the occupancy grid sees the sun (out of the grid counts as open sky). Scenes
  that are closed overhead but have open air in front of the camera (cross-sections) should
  use spot lights for daylight instead of the sun (see `../games/siginak`). The light loop
  in fog and lighting is not clustered: dozens of lights cost (siginak: ~55 lights, fog
  1.4–1.9 ms at 1080p).
- Clouds are a layer far overhead: the camera cannot fly into them. Rain and snow fill a
  box around the camera; the shelter map only knows the highest solid cell per column
  (an overhang keeps everything below it dry).
- Voxel normals are axis-aligned, so curved mirror surfaces look blocky; flat ones reflect well.
- The water surface is one plane per world.
- Bending is a single kink at the hinge, not a smooth curve; a bent piece stays one rigid body.
- Structural checks treat static bodies as unrotated; centres of mass assume uniform density.
  Contacts between static bodies are cached by body revision (`face_cache`); a new blast still
  re-counts the contacts of every body it touched (~20 ms in the forest's dense canopies).
- Triggers test body centres; `.vox` model rotations are ignored; paths only exist inside
  the occupancy bounds.
- Not built yet: save files, networking, vehicles, skeletal animation, sprites in
  the world, quality presets beyond `render_scale`.
