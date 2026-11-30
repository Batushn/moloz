# Moloz

*Moloz* is Turkish for rubble. A voxel engine in Rust where everything can break.

- Ray-marched voxel rendering, no meshes; empty space skipped per 8³ brick
- Physically based materials (roughness, metallic, emissive), sun shadows and AO traced
  through a world occupancy grid, point and spot lights
- Water with refraction, reflections, caustics and buoyancy; screen-space reflections
- Volumetric fog with light shafts; particles (smoke, fire, sparks, splashes, fireflies…)
- TAA with motion vectors, bloom, anamorphic streaks, lens flare, auto exposure, ACES/AgX,
  outlines and other art-direction knobs, render scale
- Destruction with rapier3d physics: carving, loose pieces fall, scorch marks
- Procedural generation helpers, a ready first-person controller, immediate-mode UI
- Headless screenshots, scripted commands and GPU-timed benchmarks for automated checks

```sh
cargo run --release --example viewer -- scenes/cozy.json
cargo test
```

Games are kept in a separate repository and depend on this crate by path. Start with
`CLAUDE.md` for the map of the code and `docs/scene-format.md` for scene files.
