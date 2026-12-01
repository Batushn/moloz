# Sprite format

Pixel-art sprites for Moloz (`src/sprite.rs`), written as JSON text so they can be drawn
and edited by hand or by an AI. Load with `world.load_sprite(path)`; check without a game
with `cargo run --release --example sprite -- FILE.sprite.json OUT.png [SCALE]`.

Sprites are lit by the world like voxels. Normal maps are generated, never drawn: a
rounded "pillow" from each part's silhouette plus detail from the colours (darker swatches
sit lower), rotated with the part.

```jsonc
{
  "pixel": 0.046,           // metres per pixel in the world (default 0.05)
  "canvas": [48, 48],       // frame size in pixels
  "origin": [24, 46.5],     // pixel at the sprite's position (between the feet), from top-left
  "depth": 0.3,             // shadow slab thickness in metres (default 0.3)
  "outline": "k",           // optional: 1-pixel outline of this swatch around every frame
  "bump": 0.8,              // shading detail in the normals (0 = silhouette only; default 1)
  "round": 2.0,             // pixels from the edge to flat (bigger = rounder; default 2.5)
  "palette": {              // one character per swatch; "." and " " are empty
    "k": "#0b0c12",                                   // colour only
    "s": { "color": "#c3ccd0", "rough": 0.25 },       // glossy
    "l": { "color": "#3a3d44", "metal": 1.0, "rough": 0.35 },
    "L": { "color": "#fff1c2", "glow": 8.0, "flat": true }, // emissive, normal straight out
    "b": { "color": "#3060a0", "height": 1.0 }        // raised by a pixel in the height field
  },
  "parts": {                // rigged sprites: images drawn hanging down, facing right
    "arm": { "pivot": [1.5, 0.5], "rows": ["pPp", "pPQ", "pPQ"] }
  },
  "bones": [                // a tree; the root has no parent and sits on the canvas
    { "name": "hip", "at": [24, 29] },
    { "name": "torso", "part": "torso", "parent": "hip", "at": [0, 0], "z": 3 },
    { "name": "arm_f", "part": "arm", "parent": "torso", "at": [5.5, 1.5], "z": 6, "angle": 3 }
  ],
  "animations": {
    "walk": { "preset": "walk", "frames": 8, "fps": 11 },
    "wave": { "frames": 6, "fps": 8, "keys": { "arm_f": [[0, 0], [0.5, 140], [1, 0]] } },
    "nod":  { "frames": 4, "keys": { "head": { "angle": [[0, 0], [0.5, -10]], "y": [[0, 0], [0.5, -1]] } } },
    "blink": { "fps": 6, "drawn": [["..aa..", ".aaaa."], ["..aa..", ".a..a."]] },
    "land": { "preset": "land", "frames": 4, "looping": false }
  }
}
```

- **parts**: `rows` top to bottom; `pivot` is where the part rotates and attaches (pixel
  coordinates from its top-left, fractions allowed).
- **bones**: `at` is the attachment point in the parent's part (or on the canvas for the
  root, or relative to a part-less parent's position). `z` orders drawing (higher in
  front). `angle` is the rest angle in degrees, counter-clockwise.
- **animations**: `frames` evenly spaced over the loop (or over the run for `"looping":
  false`); `keys` per bone are `[[time 0..1, degrees], …]` or `{ "angle", "x", "y" }`
  tracks (pixels, y up), eased between keys and added to the `preset`. `amount` scales a
  preset. `drawn` replaces the rig with whole hand-drawn frames (canvas-sized rows).
- **presets** drive the standard bones: `hip` (root), `torso`, `head`, `arm_b`/`forearm_b`,
  `arm_f`/`forearm_f`, `leg_b`/`shin_b`, `leg_f`/`shin_f`. Limbs hang down when drawn;
  positive angles swing them forwards. Draw back limbs a shade darker (separate parts).
  Movement: `idle`, `walk` (contact and passing poses, knees bend), `run` (with a flight
  phase), `turn` (skid), `sneak`, `crouch`, `push`, `jump`, `fall`, `land`, `climb`,
  `hang`, `swing` (on a rope or vine). Moments: `caught`, `kneel`, `wake` (getting up from
  lying down), `look` (glancing around when idle). Give walk 16 frames and run 12 for
  smooth contact poses.

Each swatch becomes a world material (`"sprite NAME KEY"`), so the palette's 255 entries
are shared with voxel materials. Errors name the file, part, frame, row and column.

In the game:

```rust
let hero = world.load_sprite("assets/hero.sprite.json")?;
let me = world.add_sprite(hero, feet);          // a card in the x-y plane at z = feet.z
world.sprites.play(me, "run");                  // keeps playing if already on it
let s = world.sprites.get_mut(me).unwrap();
s.pos = feet; s.facing = -1.0; s.speed = 1.3;   // mirrored, faster
s.shadow = true;                                // stamped into occupancy: casts shadows
s.tilt = 6.0;                                   // degrees, about `pos` (lean into speed)
s.squash = Vec2::new(1.1, 0.9);                 // scale about `pos` (landing squash)
world.sprites.finished(me);                     // a non-looping animation reached its end
```

Look: light sprites from in front of their plane (lamps over the walking line, a fill
light near the character); light from behind only gives a rim. For crisp pixels, set
`style.pixel_height` (e.g. 360) and size the camera so one art pixel is one render pixel:
`visible height = 2 · distance · tan(fov / 2) = pixel_height · pixel`.

## Puppets: 3D characters drawn as pixels (`puppet.rs`)

For a main character, prefer a **puppet** to a baked rig. A puppet is a 3D skeleton dressed
in simple solids; every frame it is posed and splatted into the sprite's pixel grid with a
depth buffer, writing true 3D normals. The result is still crisp pixel art lit by the world,
but the motion is continuous (no frame steps), moves blend into each other, feet stay
planted, and the figure turns slightly towards the camera (`view_yaw`), so it has volume.

```json
{ "pixel": 0.011, "canvas": [170, 152], "origin": [85, 148], "view_yaw": 22,
  "outline": "ink", "inner_lines": 0.55, "far_shade": 0.74,
  "palette": { "skin": "#dfa785", "cloth": "#a17a2f", "ink": "#120f10",
               "buckle": { "color": "#c9b98e", "metal": 0.8, "rough": 0.35 } },
  "bones": [ { "name": "pelvis", "at": [0, 0.68, 0] },
             { "name": "spine", "parent": "pelvis", "at": [0, 0.06, 0] }, … ],
  "shapes": [ { "bone": "head", "swatch": "skin", "egg": [0, 0.105, 0, 0.104, 0.112, 0.094] },
              { "bone": "thigh_l", "swatch": "cloth", "limb": [0, 0, 0, 0, -0.31, 0, 0.068, 0.056] },
              { "bone": "head", "swatch": "ink", "ball": [0.083, 0.113, 0.05, 0.012] } ] }
```

- Metres; x forward, y up, z towards the camera; the figure stands facing +x with limbs
  hanging straight down. `at` is the offset from the parent bone; parents come first.
- Solids, in the bone's frame: `ball` [x, y, z, r], `limb` [a xyz, b xyz, r at a, r at b]
  (tapered capsule), `egg` [x, y, z, rx, ry, rz] with optional `turn` (degrees x, y, z).
  Overlap them generously at joints; solids of one bone merge without lines.
- Bones named `*_r` (and their children) are the far side: drawn `far_shade` darker. An
  `inner_lines` darkening marks where one part's silhouette passes in front of another
  (an arm across the body); `outline` rings the figure.
- The **biped animator** drives the standard skeleton: `pelvis`, `spine`, `chest`,
  `neck`, `head`, `thigh_l/r`, `shin_l/r`, `foot_l/r`, `upper_arm_l/r`, `forearm_l/r`,
  `hand_l/r`, optional `hair` (a spring). It answers to every preset name (idle, walk,
  run, turn, sneak, crouch, push, jump, fall, land, climb, hang, swing, caught, kneel,
  wake, look) from the animation playing, its time, the velocity and landings: the gait's
  phase advances with distance walked (stride from speed, the pelvis sinking as far as the
  stride needs), legs reach their feet by IK, arms counter-swing, the body leans into
  acceleration, knees give on landing, and one-shot moves are key-framed and blended.
- In a game: `SideScroller::spawn_puppet(&mut world, &def, "child", feet, config)` (or
  `world.add_puppet` / `load_puppet` and `Puppet::animate` + `render` →
  `world.sprites.set_frame(sheet, 0, frame)` yourself). Each frame costs well under a
  millisecond of CPU; only the changed frame is uploaded.
- **Pixel-art painting** (`"pixel_art": { "light", "bands", "shadow", "highlight",
  "texture", "grain", "relief" }`, all optional): instead of shading the figure like a
  3D model, each swatch becomes three tones (a cool darker shadow, the colour, a warm
  light) and each pixel takes the tone its surface faces towards a painted key light, in
  clean clusters broken by a cloth texture that sticks to the surface, with a tone of
  shadow where parts cross and lone pixels cleaned up; the world lights it through coarse
  normals (`relief`). Use ~0.017–0.02 m pixels (a person ≈ 85 px tall), chunky shapes (one
  torso egg, thick limbs, coat skirts as panels on the thighs), no outline. This is the
  look to use for characters (`../games/siginak/assets/people.py`).
- Preview: `cargo run --release --example puppet -- PATH.puppet.json OUT.png [SCALE]
  [walk,run,…]` — ten moments of each move, colours | lit. Worked example:
  `../games/glix/assets/puppet.py` (writes `child.puppet.json`).
