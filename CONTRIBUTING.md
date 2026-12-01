# Contributing to Moloz

Moloz is open source under the [MIT licence](LICENSE) and meant to grow the way Blender
did: people build what they need for their own games, and the good, general parts come
back into the engine. Fixes, features, examples, sounds, docs, benchmarks on your hardware
and bug reports are all welcome.

## Where to start

- [ROADMAP.md](ROADMAP.md) lists the milestones and the next steps; any unchecked item is
  open. Say in an issue what you are taking so work does not overlap.
- The known limits at the end of [CLAUDE.md](CLAUDE.md) are good, well-scoped problems.
- Small and very welcome: more built-in sounds (`sounds/`, checked with
  `sfx compare` against recordings), scenes (`scenes/`), sprite or puppet examples,
  platform fixes (Windows, macOS, AMD/Intel GPUs), and making error messages clearer.

## Before you open a pull request

1. Read [CLAUDE.md](CLAUDE.md): the map of the code, its conventions (Y up, metres, a
   body's `pos` is its minimum corner, `#rrggbb` colours) and how each subsystem works.
2. Build and test:
   ```sh
   cargo build --release --all-targets
   cargo test --release
   cargo run --release --example sfx -- check     # if you touched sound
   ```
3. **Show that it works.** Every change that can be seen or heard is checked headless and
   the result goes into the pull request:
   - visuals: a `--shot` before and after (`--live` + `snap` for motion, `tools/gif.sh`
     for a clip);
   - performance-sensitive changes: `--bench` numbers before and after (GPU ms per pass);
   - sound: the `sfx render` spectrogram and report, or `--audio` from a game run.
4. Keep docs in step: new APIs and commands go into `CLAUDE.md` (and `docs/*.md` for
   formats); finished roadmap items get ticked in `ROADMAP.md`.

## Style

- Plain, readable Rust that matches the code around it (lines run up to ~200 columns;
  there is no rustfmt config yet); no new warnings.
- Comments say *why*, in full sentences; module docs at the top of each file say what it
  is for. Measured numbers (ms, MB) next to the decisions they justify are encouraged.
- Data formats reject unknown fields and say which fields exist: keep it that way.
- Engine code stays general. Game-specific code belongs in your game; add an engine
  feature when a game needs it and other games would too.
- Dependencies: keep them few; prefer writing a small focused piece over pulling a large
  crate.

## AI-assisted contributions

Welcome — the repository is set up for agents (`CLAUDE.md`, `.claude/skills/`). The same
rule applies as for everyone: the pull request shows the screenshots, numbers or
spectrograms that prove the change works, and a person has looked at them.

## Licence

By contributing you agree that your contribution is licensed under the MIT licence of
this repository. Assets you add must be your own or under a licence that allows
redistribution (CC0 preferred); note their source and licence next to them.
