---
name: moloz-procgen
description: Build procedural worlds on Moloz — noise-driven terrain and biomes, chunked terrain bodies, trees and rocks from capsules and blobs, ground cover, placement, memory and speed budgets. Use when asked for generated levels, landscapes, biomes, forests, islands, caves or cities.
---

# Procedural worlds on Moloz

Worked example: `examples/forest/` in this repository (`cargo run --release --example forest`; island with forest, meadow, taiga, desert canyons,
beaches, lakes; giant oaks, birches, pines, acacias, palms, cacti, boulders). Copy its
structure: `palette.rs` (materials), `island.rs` (columns, biomes, terrain voxels,
placement), `trees.rs` (plant builders), `main.rs` (game, time of day, HUD, commands).

## Building blocks (`moloz::procgen`)

- `fbm2(x, z, octaves, seed)` 0..1 smooth noise; `ridge2` for mountain crests; `noise3`;
  `hash2`/`hash3` for per-voxel randomness; `smoothstep`; `Rng` for seeded choices.
- `capsule(vol, a, b, r0, r1, mat)` tapered cylinder (trunks, branches, roots, arms).
- `blob(vol, centre, radii, fill, seed, mat)` ragged ellipsoid that only fills empty
  voxels (foliage over trunks, bushes, boulders). `fill` 0.45–0.6 reads as leaves.
- `cylinder(vol, cx, cz, r, y0, y1, mat)`.
- `World::add_chunked(name, origin, size, chunk, |p| material)` builds a huge static
  volume as chunk bodies in parallel; `Volume::cropped()` trims a generous build volume.

## Recipe

1. Pick voxel size and bounds from the budget: occupancy ≈ 2.2 B/voxel CPU + 1.15 GPU.
   512×128×512 at 0.2 m = 102 m island, ~75 MB CPU.
2. Precompute columns once (height in metres, biome, steepness, lowest neighbour).
   Biomes from two slow noise fields (temperature, moisture), stretched around 0.5 so all
   show up; jitter them per spot so borders mingle. Mountains where cold (`ridge2`), mesas
   where hot and dry (terraced `floor(h / step) * step`), lakes where a third noise is high.
3. Terrain voxel closure: empty above the surface except ground cover (tufts, flowers,
   ferns, mushrooms by hash), surface material by biome, a few layers of dirt/sand, then
   stone — and empty below `min(neighbours) - 6`, so chunks stay light but connected.
4. Plants: jittered grid, probability per biome, minimum spacing for giants; grow them in
   threads (pure functions of seed + index), add as static bodies, base one voxel into the
   ground, positions snapped to the voxel grid.
5. Life: emitters (`Preset::Fireflies`, `Mist`), lights at glowing things (max ~24), water
   with `area: None` around an island, volumetric fog for light shafts under canopies.
6. Commands: `view X Y Z YAW PITCH`, `overview`, `tp X Z`, `biome X Z` (probe a grid of
   these to find where each biome ended up before framing screenshots).

## Pitfalls

- A screenshot camera inside terrain shows only fog: probe heights with `biome X Z` first.
- Trunk materials need high `strength`, or one blast drops a 100 k-voxel crown as a dynamic
  body (slow physics).
- Keep total solid voxels in the low millions; colliders are built from them.
