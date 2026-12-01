---
name: moloz-audio
description: Design, generate, verify and hook up sounds for Moloz games — footsteps, impacts, breaking, doors, levers, buttons, UI, machines and engines, weapons, explosions, weather, room tone and whole soundscapes — as physically modelled JSON patches (optionally layered with recordings), checked by spectrogram and measurements since you cannot listen. Use whenever a game needs a sound ("put a sound on the laser gun", "the door needs to creak", "make the bunker feel alive").
---

# Sounds on Moloz

Reference: `docs/audio.md` (API, patch format, mixer). Field list of every generator:
`cargo run --release --example sfx -- gens`. Built-ins: `sfx list` (`moloz/sounds/`).

**You cannot hear.** You judge a sound by physics (does the recipe match how the thing
makes sound?), by its spectrogram picture and by the numbers `sfx render` prints. Do all
three every time.

## Loop

1. **Reuse first.** `sfx list`: if a built-in fits, use it (`moloz:door/metal_open`), or
   copy it into the game's `assets/sounds/` and adjust. `sfx search WORDS` finds
   recordings in the library (`~/.local/share/moloz/library`: CC0 Kenney packs from
   `tools/fetch_library.sh`; the user may have unpacked Sonniss GDC bundles there — the
   best source of real recordings; run `sfx index` after adding files). A good recording
   plus generated layers for variation beats either alone (`sounds/hybrid/`).
2. **Analyse the source** before writing JSON (write it as a `note` in the patch):
   - What vibrates? (material, size, shape: plate, bar, shell, block, membrane, tube, air,
     water, a wire)
   - How is it excited? (struck, scraped, rolled, rubbed, blown, burst, bubbling, firing)
   - How does it unfold in time? **transient** (contact, 0–20 ms) → **body** (resonance,
     20–300 ms) → **tail** (decay, debris, settling, the room)
   - Where is it? (close or far, small hard room, open air) — that is `fx room` + the
     game's acoustics, not baked reverb.
3. **Write the patch** as 2–5 layers, one physical process each (see recipes). Put
   `{"rand": [a, b]}` on everything that varies in reality (size, force, hardness, timing,
   which material/shape) and `vary {pitch, gain}` on the whole.
4. **Render and look**:
   ```sh
   cargo run --release --example sfx -- render path/x.sfx.json            # 4 variants
   cargo run --release --example sfx -- render path/x.sfx.json --param speed=0..1 --seconds 6
   ```
   Open `shots/sfx/x.png`. Read every WARNING and fix it (or say why it is right).
   Check against the targets below.
   **Then match it against a real recording** whenever the library has one of the same
   kind of thing (`sfx search`):
   ```sh
   cargo run --release --example sfx -- compare path/x.sfx.json "kenney/impact-sounds/Audio/impactWood_medium_*.ogg"
   ```
   It prints both octave-band shapes, the difference per band, centroid, flatness, T60
   and a spectral shape error with hints. Aim under ~6 dB. This is the step that catches
   "synth" sounds: the usual faults are **too bright** (real knocks and steps fall 15–25 dB
   per octave above ~1 kHz; centroids of a few hundred Hz), **no weight** (real impacts
   carry a thump at 50–150 Hz), **rings too long** (things resting on something stop within
   tenths of a second) and **too regular** (engines: perfectly periodic sharp pulses).
5. **Hook it up** (`docs/audio.md`): `play_at` at the right point, params from gameplay
   (speed, force, rpm), loops started once and `set` each frame, `stop` with a fade.
   Verify in the game headless: `--shot x.png --frames N --audio x.wav` and look at
   `x.spectrum.png` (is it there, at the right moment, not clipping, not buried?).
6. Tell the user what to listen for and how: `sfx play NAME` plays it through the speakers.

## Rules that keep it from sounding synthetic

- **No bare tones.** There are no oscillators to reach for; pitched sounds come from modes
  of objects, air columns, wires or engines. If the analysis says "clean harmonic series
  with little noise", add contact noise, inharmonic modes (`spread`), drift, a noise layer.
- **Noise is always there**: every real sound carries broadband noise (contact, air,
  friction, the room). Flatness under ~0.01 on a whole sound is suspicious.
- **Nothing is still**: loops and long sounds must drift (gusts, load wobble, rpm jitter).
  "static spectrum" warnings mean it will sound like a test tone.
- **Nothing repeats**: one-shots must vary ≥ 0.7 dB between plays (the variation line).
  Pick among shapes/materials, random sizes, random timing of sub-events (bounces,
  debris, heel–toe gap).
- **Transients make the material**: hardness (contact time) and noise colour tell wood
  from metal more than the pitch does. A dull thud with a bright click on top reads as
  "a hard object hit a soft one".
- **Size is pitch and time**: bigger = lower and longer and slower in every sub-event.
- **Layer by frequency too**: weight (40–150 Hz), body (150–1500 Hz), detail (2–12 kHz).
  Big events need weight; UI needs almost none.
- **Space is not baked in**: use `fx room` only for the early reflections of something that
  happens inside a small object or room; the game sets `Acoustics` for the reverb.

## Targets

| Kind | Peak (full power, near) | Length | Notes |
|---|---|---|---|
| Footstep | -12..-6 dBFS | 0.1–0.4 s | `weight` param; heel + toe; cooldown 0.08 |
| Impact / drop | -9..-3 | by material | `power` param (the engine's world sounds use it) |
| Door, lever, button | -12..-6 | 0.2–3 s | mechanism clicks + body + bump |
| UI | -18..-10 | < 0.15 s (clicks) | bus `ui`, no reverb, small and soft |
| Machine loop | rms -24..-14 | loop | live params, drift, bus `machines` |
| Ambience bed | rms -32..-22 | loop | bus `ambience`, very slow movement |
| Explosion | -3..0 (the limiter catches it) | 2–6 s | weight + crack + debris tail |

## Recipes (generator names from `sfx gens`)

- **Struck things** (`impact`): material + shape + size; `bounces` for drops; two impacts
  (a small hard one on top of a big soft one) for "metal tool on a wooden table".
- **Footsteps**: two `impact`s (heel, then toe 40–110 ms later, softer), surface texture
  (`scatter` for gravel/snow/leaves, water bubbles for puddles), a little cloth/shoe
  scuff (`friction`), `weight` mapped to force and timing.
- **Breaking**: the hit (`impact`) + pieces (`scatter` with the material, falling and
  bouncing over 0.3–1.5 s) + for wood a creak/crack (`friction` creak, fast).
- **Doors / hatches**: latch click (small metal `impact`), hinge (`friction` creak or
  squeak, rate from speed), the panel's body (`impact` big plate), the bump at the end;
  heavy ones add a low `rumble`, metal ones a ringing plate.
- **Levers, valves, cranks**: ratchet (`repeat` of small metal impacts), friction under
  load, a final clunk. Live speed → `friction` speed and ratchet rate.
- **UI**: tiny plastic/glass/felt impacts (size 0.01–0.04 m, soft hardness), maybe a
  second softer one (release); confirm = two rising strikes, error = a dull double knock,
  hover = barely there. Keep them short, dry, consistent within a game.
- **Machines**: `motor` (rpm → blade pass, air noise, bearing whine), `engine` (cylinders,
  rpm, load), `hum` for electrical parts; plus rattles (`scatter` at low rate) and the
  housing's resonance (`filter` peaks). Expose rpm/load/speed as params.
- **Weapons**: laser/blaster = a tapped tensioned wire (`wire`: dispersion chirp) + the
  trigger mechanism (tiny metal `impact`) + an electric crackle; ricochet = a short `wire`
  with a falling chirp and distance. Projectile hits = `impact` of the target material.
- **Explosions / thunder**: `rumble` (weight and crack), `scatter` debris falling for
  seconds after, distance = less highs, more reverb (`thunder` has a distance param).
- **Weather and air**: `wind` (strength param), `rain` (intensity, surface), `noise` beds;
  room tone = very quiet `noise` + `hum` far away.
- **A place** ("make the bunker feel alive"): a soundscape `*.amb.json` (docs/audio.md):
  2–4 beds (room tone, air, machinery, weather) with gains driven by params the game sets
  (alarm, power, crowd, indoor), spot sounds placed at random around the listener (drips,
  distant clanks, creaks; rate per minute, distance range), and the acoustics name. Then
  `set_ambience` per area and `ambience_param` from gameplay.
- **Prefer recordings, fall back to generation**: `{"type": "first", "options": [{"type":
  "group", "layers": [a sample + generated layers a little lower]}, {"type": "group",
  "layers": [all generated]}]}` — the built-in footsteps and impacts work this way, so they
  use the library when it is installed and still work without it.
- **Recordings**: `sample` (a file or `*` variants) when a real recording exists — then
  add synthesized layers for variation (random pitch/start, a modal body, a noise
  sweetener). `grain` makes endless beds from short recordings.

## Worked example: "put a sound on the laser gun"

Reasoning: film blasters were made by striking a tensioned steel guy-wire — a stiff wire
is dispersive (high frequencies travel faster), so a strike arrives as a falling chirp
"pew". Our gun: the chirp (`wire`), the trigger mechanism (small metal `impact`, before
the shot), an electric crackle (filtered noise burst with fast flicker), and a short room.
See `moloz/sounds/weapon/laser_pistol.sfx.json`; render it, look for the falling chirp
line in the spectrogram, then in the game: `e.audio.play_at(gun_sound, muzzle)` on fire,
the hit sound at the hit point with the target's material (`Audio::surface_at`).
