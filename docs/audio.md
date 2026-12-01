# Sound in Moloz

`engine.audio` (`src/audio/`) generates, plays, places and mixes every sound of a game.
Sounds are **patches**: small JSON recipes (`*.sfx.json`) that model where a sound comes
from — a struck object's modes, grains colliding, stick-slip friction, turbulent air,
bubbles, firing cylinders, a tapped wire, a recording — rather than playing oscillators.
Every play rebuilds the recipe with new random numbers, so no two footsteps are the same.

The workflow for making a new sound (and the design rules that keep it from sounding
synthetic) is the skill `.claude/skills/moloz-audio`. The exact fields of every
generator are printed by `sfx gens` (from the code, never out of date).

## Using sounds in a game

```rust
use moloz::audio::{Acoustics, Play};

let door = e.audio.load("moloz:door/wood_open")?;          // built-in: moloz/sounds/door/wood_open.sfx.json
e.audio.play_at(door, hinge);                               // one-shot in the world
e.audio.play(e.audio.load("moloz:ui/click")?);              // no position: UI, the player's own body
e.audio.play_named("assets/sounds/lift.sfx.json", Play::at(p)); // load once + play, errors logged once

let gen = e.audio.load("moloz:machine/generator")?;         // a loop with live parameters
let v = e.audio.play_with(gen, Play::at(pos).param("rpm", 0.2).fade_in(1.0));
e.audio.set(v, "rpm", 0.8);                                 // glides over ~40 ms
e.audio.place(v, new_pos);                                  // moving sources
e.audio.stop(v, 0.5);                                       // fade out

e.audio.set_acoustics(Acoustics::named("bunker").unwrap()); // the space: shared reverb glides to it
e.audio.set_bus("ambience", -6.0);                          // buses: sfx ui ambience machines music voice
e.audio.duck("voice", "music", 8.0);                        // voice turns music down while it plays
e.audio.muffle("sfx", 600.0);                               // pause menu / underwater / deafened
```

- **Listener**: follows the camera by default. 2.5D games set
  `e.audio.listener_follows_camera = false` and call `set_listener(pos, right, forward)`
  each frame (e.g. at the player's x, a few metres in front of the plane), so distance
  attenuation means something.
- **Spatial**: positioned voices are panned, attenuated (`spatial.near/far/rolloff` in the
  patch), darkened by distance (air) and behind the listener, and **occluded**: every 0.1 s
  a ray from the listener to each source; a blocked source is muffled and quieter but keeps
  its reverb (`e.audio.occlusion = false` to turn off).
- **Loops**: `"loop": true` patches play until `stop`; continuous generators never end,
  one-shot layers are replayed (same voice id) when they finish.
- **Limits**: `"limit": N` stops the oldest when an (N+1)th starts; `"cooldown": s` drops
  plays that come too soon (a footstep spammed by physics).
- **Hot reload**: patch files are re-read when they change on disk (twice a second), so a
  sound can be tuned while the game runs.
- **World sounds** (`world_sounds.rs`, on by default: `e.audio.world_sounds`): the world's
  own events play by themselves — `Impact` → `moloz:impact/<material class under the
  point>` with `power`, `Carved` → `impact/debris` (`amount`), `Collapsed` →
  `impact/collapse` (`size`), `Explosion` → `boom/explosion` (`size`), `Lightning` →
  `boom/thunder` after distance/343 s (`distance`). They read a separate queue
  (`world.take_sound_events`), so games still get every event from `take_events`.
- **Footsteps**: `e.audio.footstep(pos, Audio::surface_at(&e.world, feet), weight)` plays
  `moloz:step/<surface>` (concrete, wood, metal, grate, gravel, dirt, grass, sand, snow,
  tile, water, carpet) for the material under the feet; `weight` 0 sneaking .. 1 running.

## Soundscapes (`*.amb.json`)

The sound of a place, mixed from parameters: **beds** (loops whose gain follows the
params) and **spots** (one-shots placed at random around the listener: drips, distant
clanks, a dog far away), plus the place's acoustics.

```json
{
  "about": "A room deep in a concrete bunker. Params: alarm 0..1, power 0..1 (0 = blackout).",
  "acoustics": "bunker",
  "params": {"alarm": 0, "power": 1},
  "beds": [
    {"sound": "moloz:amb/roomtone_concrete", "gain": -4},
    {"sound": "moloz:amb/hvac", "gain": {"param": "power", "map": [[0, -70], [0.3, -22], [1, -12]]}}
  ],
  "spots": [
    {"sound": "moloz:amb/drip", "rate": 9, "distance": [2, 9], "height": [-1, 2.5], "gain": -10, "limit": 3},
    {"sound": "moloz:impact/metal", "rate": {"param": "alarm", "map": [[0, 1.5], [1, 6]]},
     "distance": [12, 30], "gain": -16, "params": {"power": {"rand": [0.2, 0.6]}}, "limit": 2}
  ]
}
```

Fields: `about, acoustics (name or {size, decay, damping, wet, early}), params, beds
[{sound, gain, params, min, pos}], spots [{sound, rate (per minute), distance, height,
gain, params, points, limit}]`. `e.audio.set_ambience(Some("moloz:scape/bunker"), 3.0)`
crossfades to a soundscape (`None` fades out), `e.audio.ambience_param("alarm", 1.0)`
moves it. Params named `rain`, `wind`, `snow`, `thunder` follow `world.weather` unless the
game sets them (`release_ambience_param` hands them back). Built-ins: `scape/bunker`,
`bunker_hall`, `cave`, `outdoor_storm`, `snowy_outside`. Commands: `ambience NAME
[FADE]`, `ambience off`, `ambience_param NAME V`.

## Patch format (`*.sfx.json`)

```json
{
  "about": "Heavy wooden door swinging open: creak then a soft bump. Param speed 0..1.",
  "bus": "sfx",
  "gain": -3,
  "params": {"speed": 0.6},
  "vary": {"pitch": 0.6, "gain": 1.5},
  "spatial": {"near": 1.5, "far": 50},
  "fx": [{"type": "room", "size": 4, "wet": 0.25}],
  "layers": [
    {"type": "impact", "material": "metal", "size": 0.04, "force": 0.4, "gain": -14, "note": "the latch"},
    {"type": "friction", "...": "creak fields", "at": 0.05, "dur": 1.4},
    {"type": "impact", "material": "wood", "shape": "plate", "size": 2.0, "at": 1.5, "force": 0.5}
  ]
}
```

Top level: `name, about, bus, gain (dB), pitch (semitones), vary {pitch, gain} (± per play),
loop, length (s, hard cut with fade), params {name: default}, layers, fx, reverb (send
0..1; default by bus), spatial {near, far, rolloff}, limit, cooldown, note`.

Every layer: `type, at (s), gain (dB), env ({attack, hold, decay} with decay = time to -60
dB, or a curve of linear amplitude), pan (-1..1), width (0 mono..1), pitch (semitones),
filter (["lp", 2000] / ["bp", 800, 2] / ["peak", 2500, 1.4, 6] / a list), drive (0..3),
dur (s), fade (s), chance (0..1), repeat {count, every, jitter, gain, pitch}, note`.
Grouping: `group {layers}` (a nested stack on its own clock) and `pick {options,
weights}` (one option per play).

Numbers anywhere in a layer:

| Form | Meaning |
|---|---|
| `0.4` | constant |
| `[[0, 200], [0.3, 1200]]` | curve over the layer's seconds |
| `"$rpm"` | a live parameter |
| `{"param": "rpm", "map": [[0, 800], [1, 6000]]}` | a parameter mapped through points |
| `{"rand": [0.8, 1.2]}`, `{"rand": [0.1, 2], "log": true}` | random per play |
| `{"mul": [a, b]}` | product (a curve × a parameter…) |

Text fields given as a list pick one per play: `"material": ["wood", "cardboard"]`.
Unknown fields are errors (with the list of known ones); `"note"` is free text.

Layer types (fields: `sfx gens`):

| Type | Models | Use for |
|---|---|---|
| `impact` | struck object: modes of a material/shape/size, contact pulse, bounces | knocks, drops, hits, bells, UI ticks |
| `scatter` | many small pieces colliding (PhISEM) | gravel, debris, shards, coins, snow crunch, splashes |
| `friction` | scrape, creak (stick-slip), squeak through an object's modes | hinges, dragging, ropes, floorboards, brakes |
| `roll` | wheels and balls: surface noise, bumps, flat spots, rattle | carts, trolleys, barrels, boulders |
| `noise` | coloured noise with drifting filters, gusts, resonances | room tone, air handling, hiss, washes |
| `wind` | gusting turbulence, edge whistles, rumble | weather, drafts, shafts |
| `bubbles` | Minnaert bubbles (radius → pitch, rising chirp) | drips, streams, pouring, splashes |
| `rain` | drops on a surface material + the wash of far ones | rain on concrete, metal roofs, leaves, water |
| `fire` | roar, hiss, crackles, pops | candles to burning houses |
| `hum` | mains harmonics, magnetostriction buzz, casing rattle | transformers, lights, amplifiers |
| `motor` | rotation: blade pass, air, bearing whine, rattle | fans, turbines, electric motors, pumps, flywheels |
| `engine` | combustion: per-cylinder firing through exhaust and muffler, intake, valve train | cars, generators, motorbikes |
| `wire` | struck tensioned wire/spring: dispersion chirps | lasers, blasters, zaps, springs, ricochets |
| `tube` | air column on turbulent air | whistles, steam in pipes, sirens, blown bottles |
| `rumble` | blasts, thunder rolls, continuous rumbles | explosions, thunder, earthquakes |
| `sample` | a recording (variants, region, loop with crossfade, speed) | anything recorded |
| `grain` | granular texture from recordings | endless beds from short recordings |
| `group`, `pick`, `first` | nested stacks; one of several per play; the first that can be built (recording, else generated) | structure, alternatives, fallbacks |

Patch effects (`fx`): `eq {bands}`, `drive {amount, tone}`, `comp {threshold, ratio,
attack, release, makeup}`, `room {size, wet, damp}` (early reflections: the sound happened
in a space of that size), `delay {time, feedback, wet, tone}`.

## The mixer

Voices → spatialisation → 6 buses (`sfx`, `ui`, `ambience`, `machines`, `music`,
`voice`; gain, low-pass, ducking) → master: the shared reverb of the current `Acoustics`
(early reflections + 8-line feedback delay network; `outdoor, field, forest, room,
small, corridor, tiled, hall, bunker, cave, shaft, dead`, or your own `{size, decay,
damping, wet, early}`), then a look-ahead limiter at -1 dBFS. Patches send to the reverb
by bus (sfx 0.3, ambience 0.12, ui and music 0); far sounds keep more reverb than direct
sound, as in real rooms.

Output: the default device through cpal at its rate (usually 48 kHz, ~10 ms buffers).
Headless runs mix nothing unless `--audio FILE.wav` is given: then the game's whole mix is
rendered offline in step with the frames and saved with a spectrogram
(`FILE.spectrum.png`). `--mute` turns sound off in a window.

Script commands (`--do`): `sound NAME [X Y Z]`, `sound stop`, `acoustics NAME`,
`bus NAME DB`, `audio` (voices, levels, limiter, CPU load).

## Recordings

`{"type": "sample", "file": "footsteps/concrete_*.wav"}` picks one matching file per
play; files are found next to the patch, in `moloz/sounds`, in folders the game adds
(`e.audio.library.add_root("assets/sounds")`), in `$MOLOZ_SOUND_LIBRARY` and in
`~/.local/share/moloz/library` (CC0 packs from `tools/fetch_library.sh`; unpack big
libraries such as the free Sonniss GDC Game Audio Bundles there, then `sfx index`).
`grain` turns short recordings into endless textures. Recordings (wav, ogg, flac, mp3)
are decoded once, resampled to the mixer rate and cached (least recently used dropped
past 768 MB).

- `tools/fetch_library.sh` downloads CC0 packs (Kenney: impact, interface, rpg, sci-fi,
  ui, digital) into `~/.local/share/moloz/library/kenney/` and indexes them.
- **Sonniss GDC Game Audio Bundles** (free, royalty-free, tens of GB of professional
  recordings; their site blocks scripted downloads): download from
  sonniss.com/gameaudiogdc in a browser, unzip into `~/.local/share/moloz/library/sonniss/`,
  run `sfx index`. Never commit library audio to a repository.
- `sfx index [DIR]` writes `index.json` per root (duration, level, brightness, tags from
  folder and file names); `sfx search door creak -metal` ranks files. Patches then name
  them relative to the library root (`"file": "kenney/impact-sounds/Audio/footstep_concrete_*.ogg"`).
- Hybrid examples (recording + generated layers): `moloz/sounds/hybrid/`.

## The workbench: `examples/sfx.rs`

```sh
cargo run --release --example sfx -- gens                       # every generator and field
cargo run --release --example sfx -- list                       # built-in sounds
cargo run --release --example sfx -- render moloz:step/gravel   # 4 variants → shots/sfx/step_gravel.{wav,png}
cargo run --release --example sfx -- render my.sfx.json --param rpm=0.1..0.9 --seconds 6
cargo run --release --example sfx -- play moloz:door/wood_open  # through the speakers
cargo run --release --example sfx -- compare moloz:impact/wood "kenney/impact-sounds/Audio/impactWood_medium_*.ogg"
cargo run --release --example sfx -- check                      # parse + render every built-in
```

`render` prints, per variant: length, peak, RMS, attack, T60, spectral centroid,
flatness (0 tonal..1 noise), flux (how much the spectrum moves), resonances, harmonic
series, octave band levels, and warnings: clipping, clicks, cut-off endings, static
spectra, clean harmonic stacks ("may sound like an oscillator"), near-identical variants.
The PNG shows the waveform and a log-frequency spectrogram (30 Hz–20 kHz).

`compare` renders a sound and a reference (a patch or a recording) dry, several times,
and prints their octave-band shapes side by side, the difference per band, centroid,
flatness, T60, length, attack, a spectral shape error (under ~4 dB close, under ~8 near)
and hints (too bright, no weight, rings too long, too tonal). The material table of
`impact` was tuned this way against recordings: real knocks and steps put their energy in
the low hundreds of hertz, fall 15–25 dB per octave above ~1 kHz, carry a low thump of
the hit's momentum and stop ringing quickly unless hanging free. The built-in footsteps
and impacts prefer a recording from the library (`first`) and add generated layers for
weight and variety; without the library they are fully generated.
