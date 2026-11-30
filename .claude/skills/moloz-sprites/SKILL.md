---
name: moloz-sprites
description: Make pixel-art sprites and animations for Moloz games as JSON text — palettes with surface properties, rigged parts, preset and keyed animations, hand-drawn frames — preview them headless, and put them in a game lit by the world (normal maps are generated). Use when asked for characters, enemies, props or animations in pixel art, or a 2D / 2.5D game on Moloz.
---

# Pixel-art sprites on Moloz

Format reference: `docs/sprites.md`. Worked example: `../games/vardiya/assets/`
(`hero.sprite.json` rigged with presets, `drone.sprite.json` and `lever.sprite.json`
hand-drawn).

**Main characters: use a puppet** (`docs/sprites.md`, Puppets): a 3D skeleton of balls,
limbs and eggs rendered to pixels every frame and animated procedurally (planted feet,
blended moves, true normals). Baked rigs feel stiff next to it; keep them for props,
enemies and small things. Example: `../games/glix/assets/puppet.py`; preview with
`cargo run --release --example puppet -- FILE.puppet.json OUT.png`, then look at it.

## Loop

1. **Write** `assets/NAME.sprite.json`. Start from the hero file for a person (copy its
   bones and parts, redraw the rows), or use `drawn` frames for small or rigid things.
2. **Preview** (no game needed):
   ```sh
   cargo run --release --example sprite -- path/NAME.sprite.json shots/NAME.png 4
   ```
   It prints every animation and writes a sheet: colours | normal map | lit. **Open the
   PNG and look at it.** Crop rows and enlarge with PIL to judge single pixels.
3. **Fix** what reads badly, repeat. Then load it in the game and check with `--shot`
   (`--live` for motion).

## Drawing rules that work

- Characters ~30–45 px tall at `pixel` ≈ 0.045 m. Draw limbs hanging straight down,
  2–4 px wide, facing right; parts overlap at joints by a pixel.
- Keep shading in the colours light: 2–3 shades per material. The lights do the rest, and
  the normal map takes its bumps from those shades.
- Back limbs: separate parts in darker swatches, lower `z`.
- An `outline` swatch (near-black) keeps silhouettes readable against busy backgrounds.
- Glowing bits (`glow`, `flat: true`) light nothing by themselves — add a `Light` in the
  game if they should (GI spreads some glow onto nearby voxels).
- Rotations are sampled at pixel centres: avoid 1-px-wide diagonal details on moving parts.
- Preset motion too strong or weak for a body shape: `"amount": 0.7`, or add `keys`.

## In the game

- `world.load_sprite`, `world.add_sprite(sheet, pos)`, `world.sprites.play(id, "walk")`,
  set `pos` / `facing` / `speed` each frame; the engine advances animation time.
- `SideScroller::spawn(world, sheet, feet, SideConfig { .. })` + `update(engine, dt)` is a
  complete 2.5D character using the preset animation names (momentum, turn skid, variable
  jump, lean, landing squash, footstep dust, crouch/sneak, ledge climb, push). Its
  `SideMode::Script` hands the body to game code (`set_feet`, `play`) for ropes and cut
  scenes. Rig the sprite with every preset it may play (see `../games/glix/assets/gen.py`).
- Generating sprites from code is often easier than typing rows: see
  `../games/siginak/assets/gen.py` (shape helpers writing the JSON; a hand-drawn head).
- Sprites are cards in the x-y plane: a 2.5D game keeps its gameplay at z = 0 and the
  camera looking down −z (`yaw 0`). Use `world.physics.lock_character_2d` and
  `world.lock_2d(body)` to keep physics in the plane.
- `shadow: false` for things that carry their own light (a drone's searchlight would
  otherwise start inside its own shadow slab).
- Pixel-art look: `style.pixel_height = 360.0`, and a camera distance / fov where one art
  pixel is one render pixel (see `docs/sprites.md`).
