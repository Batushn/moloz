---
name: moloz-verify
description: Check a Moloz engine or game change without a window — headless screenshots, scripted input, benchmarks with GPU time per pass, hitch hunting, TAA-in-motion renders, and window frame tracing. Use after any change to rendering, physics, destruction, a scene or a game, and before telling the user it works.
---

# Verifying Moloz changes

Every Moloz binary (the engine's `viewer` example and every game) accepts these flags.

## Look at it

```sh
BIN --shot shots/x.png --frames 90 --size 1600x900 --do "0: <game command>" --do "40: <command>"
```

Simulates `--frames` frames at 60 Hz without a window, renders (with 24 warm-up frames so
TAA and auto exposure settle) and saves a PNG. **Open the PNG and look at it** — compile
success says nothing about pictures. Crop and enlarge (Python PIL) to inspect noise or edges.

- `--live`: draws every simulated frame instead, so TAA sees real motion (slower).
- Engine commands: `cam X Y Z YAW PITCH`, `look X Y Z`, `carve X Y Z R [POWER]`,
  `shoot R [POWER]`, `explode X Y Z R STRENGTH`, `style KEY VALUE`, `env KEY VALUE`,
  `click X Y`, `info`, `fallen`, `style debug 1..5` (lighting, normals, fog, distance, GI),
  `weather NAME` (clear, fair, cloudy, overcast, rain, storm, snow, fog) with `wet 1` /
  `snowcover 1` to skip the minute surfaces take to get wet or white, `strike`,
  `quality low|medium|high|ultra`,
  `ignite`, `fires`, `hole`, `paint`, `rope`, `path` (draws the route), `events`,
  `timescale`, `shake`, `debug`. Anything a game draws with `world.debug` (lines, labels,
  watches) shows in the PNG — draw what you want to check.
  Games add their own (`status`, camera placement, …).
- A game whose controller overrides the camera needs its own fixed-camera command
  (`path`, `view`); the engine's `cam` is overwritten each frame by such games.

## Measure it

```sh
BIN --shot shots/x.png --size 1920x1080 --do "0: <place camera>" --bench 150
```

Prints update/render ms per frame, CPU time inside `render`, **GPU ms per pass and for the
whole frame**, and the worst update and GPU frame with their frame numbers. To catch a
hitch, schedule the event inside the bench: `--do "40: blast X Y Z" --bench 150` (bench
frames continue counting after `--frames`).

- `MOLOZ_SLOW=1` prints physics steps slower than 8 ms and, per slow `World::step`, how long
  settle, physics, impacts, loads, joints/triggers, fire and debris took.
- Long sessions: `MOLOZ_TIMELINE=500 BIN --shot x.png --bench 6000 --do "100: blast …" --do
  "250: blast …" …` prints a line per 500 frames; render CPU, worst frame, RSS and the
  collection sizes must stay flat. The machine may be busy (check `uptime`): judge by
  counts and GPU ms, not by one noisy CPU number.
- `MOLOZ_TRACE=1` (window only) prints every 2 s where frame time goes: tick, acquire,
  render (CPU), present, GPU.
- Windowed fps on Wayland is capped by the monitor's refresh even with `--novsync`, and a
  lightly loaded GPU clocks down. Judge GPU cost from headless `--bench`.
- Always compare before/after numbers and report both. For a fair before/after, build the
  old commit in a git worktree of both repos (`git worktree add`, own `CARGO_TARGET_DIR`)
  and render the same commands with each.
- GI and clouds converge over frames: plain `--shot` gives them 24 warm-up frames (GI
  traces every probe for the first 12). To see flicker, render `--live` frames N and N+30
  of a still camera and diff them.

## Check structures and impacts

For anything that should stand, bend, break or fall (games with `world.foundation_level` set):

```sh
MOLOZ_STRUCT=1 BIN --shot shots/s.png --frames 300 --do "10: carve X Y Z R 10" --do "299: fallen"
```

- `fallen` lists dynamic bodies that are not debris: right after start it should list only
  props meant to move. Anything else there means a level piece has no support or is
  overloaded; `MOLOZ_STRUCT=1` says which and why (`has no path to a foundation`,
  `is overloaded`, neck sizes, hinge bend and force every 15 steps).
- `MOLOZ_IMPACTS=1` prints each impact that became damage (jolt, power, footprint).
- A cut must really sever: a sphere on a square column leaves corner slivers, and rings or
  braces next to the cut can keep the parts joined. Look at the PNG.
- `cargo test --release` in the engine runs the structural unit tests.

## Window smoke test

```sh
timeout 8 BIN; echo "exit $?"      # 124 = killed by timeout = it ran; anything else: read the log
```

Say plainly what was only checked headless and what was played by hand.
