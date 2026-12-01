//! Sound: generated and recorded, placed in the world, mixed. `engine.audio` is an
//! [`Audio`]. The format of sounds and the design rules are in `docs/audio.md`; the skill
//! `moloz-audio` is the workflow for making new ones.
//!
//! ```ignore
//! let door = e.audio.load("moloz:door/wood_open")?;      // a patch (.sfx.json)
//! e.audio.play_at(door, hinge_pos);                       // one-shot in the world
//! let gen = e.audio.load("moloz:machine/generator")?;
//! let v = e.audio.play_with(gen, Play::at(pos).param("load", 0.3));
//! e.audio.set(v, "load", 0.9);                            // live parameter
//! e.audio.set_acoustics(Acoustics::named("bunker").unwrap());
//! e.audio.set_ambience(Some("moloz:scape/bunker"), 2.0)?;     // a soundscape (ambience.rs)
//! e.audio.ambience_param("alarm", 1.0);
//! let surface = Audio::surface_at(&e.world, feet);          // footsteps (world_sounds.rs)
//! e.audio.footstep(feet, surface, 0.5);
//! ```
//!
//! Impacts, debris, collapses, explosions and thunder sound by themselves
//! (`audio.world_sounds`, `world_sounds.rs`). Recordings: `library.rs` (+ `sfx index/search`).
//!
//! Patches are layered *models* of where sounds come from (struck objects, friction, air,
//! bubbles, engines, recordings), rebuilt with new random numbers on every play, so no two
//! plays are identical and nothing sounds like a bare oscillator.

pub mod ambience;
pub mod analysis;
pub mod dsp;
pub mod fx;
pub mod gen;
pub mod library;
pub mod mixer;
pub mod patch;
#[cfg(test)]
mod tests;
pub mod world_sounds;

use anyhow::{anyhow, bail, Context, Result};
use glam::Vec3;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

pub use library::{Library, Sample};
pub use mixer::{Acoustics, Listener, Status, VoiceId, BUSES};
pub use patch::{Patch, BLOCK};

use dsp::Rng;
use mixer::{Cmd, Mixer, Voice};
use patch::{Build, Params};

/// A loaded patch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SoundId(pub u32);

/// How to play a sound: where, with which parameters, louder or higher.
#[derive(Clone, Debug, Default)]
pub struct Play {
    pub pos: Option<Vec3>,
    pub params: Vec<(String, f32)>,
    /// dB on top of the patch's gain.
    pub gain: f32,
    /// Semitones on top of the patch's pitch.
    pub pitch: f32,
    /// Fixed random seed (same seed = same variation). None = new each play.
    pub seed: Option<u64>,
    pub fade_in: f32,
    /// Another bus than the patch's.
    pub bus: Option<String>,
}

impl Play {
    pub fn at(pos: Vec3) -> Play {
        Play { pos: Some(pos), ..Default::default() }
    }
    pub fn param(mut self, name: &str, v: f32) -> Play {
        self.params.push((name.to_string(), v));
        self
    }
    pub fn gain(mut self, db: f32) -> Play {
        self.gain = db;
        self
    }
    pub fn pitch(mut self, semis: f32) -> Play {
        self.pitch = semis;
        self
    }
    pub fn seed(mut self, s: u64) -> Play {
        self.seed = Some(s);
        self
    }
    pub fn fade_in(mut self, s: f32) -> Play {
        self.fade_in = s;
        self
    }
    pub fn bus(mut self, b: &str) -> Play {
        self.bus = Some(b.to_string());
        self
    }
}

struct Entry {
    name: String,
    path: Option<PathBuf>,
    patch: Arc<Patch>,
    mtime: Option<SystemTime>,
    last: f32,
}

/// A voice the game side keeps track of (for limits, loops, occlusion, `playing`).
struct Live {
    id: VoiceId,
    sound: SoundId,
    play: Play,
    looping: bool,
    occluded: f32,
}

enum Out {
    Device { _stream: cpal::Stream, tx: Sender<Cmd>, status: Arc<Mutex<Status>> },
    Offline { mixer: Box<Mixer>, record: Option<Vec<[f32; 2]>>, carry: f64, status: Arc<Mutex<Status>> },
    Null,
}

pub struct Audio {
    out: Out,
    pub sr: f32,
    pub library: Library,
    sounds: Vec<Entry>,
    by_name: HashMap<String, SoundId>,
    live: Vec<Live>,
    rng: Rng,
    next_id: VoiceId,
    /// The engine moves the listener with the camera each frame (default). Turn off and
    /// call `set_listener` to hear from somewhere else (a 2.5D game: the player's x).
    pub listener_follows_camera: bool,
    listener: Listener,
    acoustics: Acoustics,
    time: f32,
    reload_timer: f32,
    occl_timer: f32,
    /// Trace rays from the listener to positioned sounds and muffle the blocked ones.
    pub occlusion: bool,
    status: Status,
    errors: Vec<String>,
    /// Sound names that failed to load (not looked up again by `play_first`).
    missing: HashSet<String>,
    /// The current soundscape (`set_ambience`, `ambience_param`).
    ambience: ambience::Ambience,
    /// Make sounds for impacts, debris, collapses, explosions and thunder by themselves.
    pub world_sounds: bool,
    world_state: world_sounds::WorldSounds,
}

impl Audio {
    fn with(out: Out, sr: f32) -> Audio {
        let seed = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        Audio {
            out,
            sr,
            library: Library::new(sr),
            sounds: Vec::new(),
            by_name: HashMap::new(),
            live: Vec::new(),
            rng: Rng::new(seed),
            next_id: 1,
            listener_follows_camera: true,
            listener: Listener::default(),
            acoustics: Acoustics::default(),
            time: 0.0,
            reload_timer: 0.0,
            occl_timer: 0.0,
            occlusion: true,
            status: Status::default(),
            errors: Vec::new(),
            missing: HashSet::new(),
            ambience: ambience::Ambience::default(),
            world_sounds: true,
            world_state: world_sounds::WorldSounds::default(),
        }
    }

    /// No output: plays nothing, costs nothing (headless runs, `--mute`).
    pub fn null() -> Audio {
        Audio::with(Out::Null, 48000.0)
    }

    /// Mixes in the calling thread, `advance` by `advance`; `record` keeps the output.
    pub fn offline(sr: f32, record: bool) -> Audio {
        let mut mixer = Box::new(Mixer::new(sr));
        let status = Arc::new(Mutex::new(Status::default()));
        mixer.status = Some(status.clone());
        Audio::with(Out::Offline { mixer, record: record.then(Vec::new), carry: 0.0, status }, sr)
    }

    /// The default output device (falls back to `null` with a warning).
    pub fn device() -> Audio {
        match open_device() {
            Ok((stream, tx, status, sr)) => Audio::with(Out::Device { _stream: stream, tx, status }, sr),
            Err(e) => {
                log::warn!("no audio output: {e:#}");
                Audio::null()
            }
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self.out, Out::Null)
    }

    fn send(&mut self, c: Cmd) {
        match &mut self.out {
            Out::Device { tx, .. } => {
                let _ = tx.send(c);
            }
            Out::Offline { mixer, .. } => mixer.handle(c),
            Out::Null => {}
        }
    }

    // ---- Loading -------------------------------------------------------------------

    /// Where a sound name points: `moloz:impact/wood` → `moloz/sounds/impact/wood.sfx.json`,
    /// a path ending in `.json` as is, anything else looked up in the library roots.
    pub fn locate(&self, name: &str) -> Result<PathBuf> {
        if let Some(rest) = name.strip_prefix("moloz:") {
            let p = library::builtin_dir().join(format!("{rest}.sfx.json"));
            return if p.is_file() { Ok(p) } else { Err(anyhow!("no built-in sound '{name}' ({} missing); `sfx list` shows them", p.display())) };
        }
        let p = Path::new(name);
        if name.ends_with(".json") && p.is_file() {
            return Ok(p.to_path_buf());
        }
        for root in &self.library.roots {
            for cand in [root.join(format!("{name}.sfx.json")), root.join(name)] {
                if cand.is_file() {
                    return Ok(cand);
                }
            }
        }
        bail!("sound '{name}' not found (built-ins are 'moloz:...', files end in .sfx.json)")
    }

    /// Loads a patch by name (once; later calls return the same id).
    pub fn load(&mut self, name: &str) -> Result<SoundId> {
        if let Some(id) = self.by_name.get(name) {
            return Ok(*id);
        }
        let path = self.locate(name)?;
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let id = self.add(name, &text, Some(path))?;
        Ok(id)
    }

    /// Adds a patch from JSON text (tests, generated sounds).
    pub fn load_str(&mut self, name: &str, json: &str) -> Result<SoundId> {
        if let Some(id) = self.by_name.get(name).copied() {
            let patch = self.parse(name, json, None)?;
            self.sounds[id.0 as usize].patch = Arc::new(patch);
            return Ok(id);
        }
        self.add(name, json, None)
    }

    fn parse(&self, name: &str, text: &str, path: Option<&Path>) -> Result<Patch> {
        let dir = path.and_then(Path::parent).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        let patch = Patch::parse(text, name, dir)?;
        // Build it once to catch errors now rather than on the first play.
        let mut b = Build { sr: self.sr, rng: Rng::new(1), lib: &self.library, dir: patch.dir.clone(), depth: 0 };
        patch.build_layers(&mut b)?;
        for (i, f) in patch.fx.iter().enumerate() {
            fx::build(f, &mut b, &format!("{name}: fx {}", i + 1))?;
        }
        Ok(patch)
    }

    fn add(&mut self, name: &str, text: &str, path: Option<PathBuf>) -> Result<SoundId> {
        let patch = self.parse(name, text, path.as_deref())?;
        let mtime = path.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
        let id = SoundId(self.sounds.len() as u32);
        self.sounds.push(Entry { name: name.to_string(), path, patch: Arc::new(patch), mtime, last: -1e9 });
        self.by_name.insert(name.to_string(), id);
        Ok(id)
    }

    pub fn patch(&self, id: SoundId) -> Option<&Patch> {
        self.sounds.get(id.0 as usize).map(|e| &*e.patch)
    }

    /// Re-reads patch files that changed on disk (the engine calls it twice a second).
    pub fn reload_changed(&mut self) {
        for i in 0..self.sounds.len() {
            let Some(path) = self.sounds[i].path.clone() else { continue };
            let Ok(m) = std::fs::metadata(&path).and_then(|m| m.modified()) else { continue };
            if Some(m) == self.sounds[i].mtime {
                continue;
            }
            self.sounds[i].mtime = Some(m);
            let name = self.sounds[i].name.clone();
            match std::fs::read_to_string(&path).map_err(anyhow::Error::from).and_then(|t| self.parse(&name, &t, Some(&path))) {
                Ok(p) => {
                    log::info!("reloaded sound {name}");
                    self.sounds[i].patch = Arc::new(p);
                }
                Err(e) => log::error!("sound {name}: {e:#}"),
            }
        }
    }

    // ---- Playing -------------------------------------------------------------------

    /// Plays a sound without a place (UI, music, the player's own body).
    pub fn play(&mut self, id: SoundId) -> VoiceId {
        self.play_with(id, Play::default())
    }

    /// Plays a sound at a point in the world.
    pub fn play_at(&mut self, id: SoundId, pos: Vec3) -> VoiceId {
        self.play_with(id, Play::at(pos))
    }

    /// Loads (once) and plays by name; errors are logged once per name.
    pub fn play_named(&mut self, name: &str, play: Play) -> VoiceId {
        match self.load(name) {
            Ok(id) => self.play_with(id, play),
            Err(e) => {
                self.error(format!("{e:#}"));
                0
            }
        }
    }

    /// Plays with options. Returns 0 if it did not start (cooldown, error, no output).
    pub fn play_with(&mut self, id: SoundId, play: Play) -> VoiceId {
        let Some(e) = self.sounds.get(id.0 as usize) else { return 0 };
        let patch = e.patch.clone();
        if patch.cooldown > 0.0 && self.time - e.last < patch.cooldown {
            return 0;
        }
        if self.is_null() {
            return 0;
        }
        self.sounds[id.0 as usize].last = self.time;
        if patch.limit > 0 {
            let mine: Vec<VoiceId> = self.live.iter().filter(|l| l.sound == id).map(|l| l.id).collect();
            if mine.len() >= patch.limit {
                self.stop(mine[0], 0.04);
            }
        }
        let vid = self.next_id;
        self.next_id += 1;
        match self.build_voice(vid, &patch, &play) {
            Ok(v) => {
                self.send(Cmd::Play(Box::new(v)));
                self.live.push(Live { id: vid, sound: id, play, looping: patch.looping, occluded: 0.0 });
                vid
            }
            Err(err) => {
                self.error(format!("{}: {err:#}", patch.name));
                0
            }
        }
    }

    fn build_voice(&mut self, vid: VoiceId, patch: &Patch, play: &Play) -> Result<Voice> {
        let seed = play.seed.unwrap_or_else(|| ((self.rng.next() as u64) << 32) | self.rng.next() as u64);
        let mut b = Build { sr: self.sr, rng: Rng::new(seed), lib: &self.library, dir: patch.dir.clone(), depth: 0 };
        let layers = patch.build_layers(&mut b)?;
        let fx = patch.fx.iter().enumerate().map(|(i, f)| fx::build(f, &mut b, &format!("{}: fx {}", patch.name, i + 1))).collect::<Result<Vec<_>>>()?;
        let mut params = Params { list: patch.params.clone() };
        for (n, v) in &play.params {
            match params.list.iter_mut().find(|p| &p.0 == n) {
                Some(p) => p.1 = *v,
                None => params.list.push((n.clone(), *v)),
            }
        }
        let pitch = dsp::semis(patch.pitch + play.pitch + patch.vary_pitch * b.rng.bi());
        let gain = dsp::db(patch.gain + play.gain + patch.vary_gain * b.rng.bi());
        let bus_name = play.bus.as_deref().unwrap_or(&patch.bus);
        let bus = Mixer::bus_index(bus_name).ok_or_else(|| anyhow!("unknown bus '{bus_name}' ({})", BUSES.join(", ")))?;
        let reverb = patch.reverb.unwrap_or(match bus_name {
            "ui" | "music" => 0.0,
            "ambience" => 0.12,
            "voice" => 0.15,
            _ => 0.3,
        });
        Ok(Voice::new(vid, patch.name.clone(), layers, fx, params, pitch, gain, bus, play.pos, patch.spatial.clone(), reverb, patch.length, play.fade_in, self.sr))
    }

    fn error(&mut self, msg: String) {
        if !self.errors.contains(&msg) {
            log::error!("audio: {msg}");
            self.errors.push(msg);
        }
    }

    /// Errors met so far (bad patches, missing files), each once.
    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// Changes a live parameter (smoothed over ~40 ms).
    pub fn set(&mut self, v: VoiceId, param: &str, value: f32) {
        if let Some(l) = self.live.iter_mut().find(|l| l.id == v) {
            match l.play.params.iter_mut().find(|p| p.0 == param) {
                Some(p) => p.1 = value,
                None => l.play.params.push((param.to_string(), value)),
            }
        }
        self.send(Cmd::Param(v, param.to_string(), value));
    }

    /// Moves a playing sound.
    pub fn place(&mut self, v: VoiceId, pos: Vec3) {
        if let Some(l) = self.live.iter_mut().find(|l| l.id == v) {
            l.play.pos = Some(pos);
        }
        self.send(Cmd::Place(v, pos));
    }

    /// Voice gain in dB on top of the patch's own gain and variation (0 = as played).
    pub fn set_gain(&mut self, v: VoiceId, db: f32) {
        self.send(Cmd::Gain(v, dsp::db(db)));
    }

    /// Fades a voice out over `fade` seconds (loops stop for good).
    pub fn stop(&mut self, v: VoiceId, fade: f32) {
        if let Some(l) = self.live.iter_mut().find(|l| l.id == v) {
            l.looping = false;
        }
        self.send(Cmd::Stop(v, fade));
    }

    pub fn stop_all(&mut self, fade: f32) {
        for l in &mut self.live {
            l.looping = false;
        }
        self.send(Cmd::StopAll(fade));
    }

    pub fn playing(&self, v: VoiceId) -> bool {
        self.live.iter().any(|l| l.id == v)
    }

    // ---- Mix -----------------------------------------------------------------------

    /// Bus level in dB (`sfx`, `ui`, `ambience`, `machines`, `music`, `voice`).
    pub fn set_bus(&mut self, bus: &str, db: f32) {
        if let Some(b) = Mixer::bus_index(bus) {
            self.send(Cmd::BusGain(b, db));
        }
    }

    /// Low-pass a bus (20000 = open): pause menus, underwater, a blast's deafness.
    pub fn muffle(&mut self, bus: &str, cutoff: f32) {
        if let Some(b) = Mixer::bus_index(bus) {
            self.send(Cmd::BusCutoff(b, cutoff));
        }
    }

    /// While `from` plays, turn `to` down by up to `db` (0 removes the rule).
    pub fn duck(&mut self, from: &str, to: &str, db: f32) {
        if let (Some(a), Some(b)) = (Mixer::bus_index(from), Mixer::bus_index(to)) {
            self.send(Cmd::BusDuck(a, b, db));
        }
    }

    pub fn set_master(&mut self, db: f32) {
        self.send(Cmd::MasterGain(dsp::db(db)));
    }

    /// The space the listener is in (the shared reverb glides to it).
    pub fn set_acoustics(&mut self, a: Acoustics) {
        if a != self.acoustics {
            self.acoustics = a;
            self.send(Cmd::Acoustics(a));
        }
    }

    pub fn acoustics(&self) -> Acoustics {
        self.acoustics
    }

    pub fn set_listener(&mut self, pos: Vec3, right: Vec3, forward: Vec3) {
        self.listener = Listener { pos, right: right.normalize_or_zero(), forward: forward.normalize_or_zero() };
        self.send(Cmd::Listener(self.listener));
    }

    pub fn listener(&self) -> Listener {
        self.listener
    }

    /// Meters and the voice count from the mixer.
    pub fn status(&self) -> &Status {
        &self.status
    }

    // ---- Frame ---------------------------------------------------------------------

    /// Called by the engine once a frame after `Game::update`.
    pub fn update(&mut self, world: &mut crate::world::World, cam: &crate::camera::Camera, dt: f32) {
        self.time += dt;
        if self.listener_follows_camera {
            let f = cam.forward();
            let right = f.cross(Vec3::Y).normalize_or_zero();
            self.set_listener(cam.pos, right, f);
        }
        self.world_events(world);
        let weather = world.weather.clone();
        self.update_ambience(Some(&weather), dt);
        self.reload_timer += dt;
        if self.reload_timer > 0.5 {
            self.reload_timer = 0.0;
            self.reload_changed();
        }
        if self.occlusion {
            self.occl_timer += dt;
            if self.occl_timer > 0.1 {
                self.occl_timer = 0.0;
                let ear = self.listener.pos;
                let mut cmds = Vec::new();
                for l in &mut self.live {
                    let Some(p) = l.play.pos else { continue };
                    let d = p - ear;
                    let dist = d.length();
                    let o = if dist < 0.6 {
                        0.0
                    } else {
                        match world.raycast(ear, d / dist, dist - 0.4) {
                            Some(_) => 1.0,
                            None => 0.0,
                        }
                    };
                    if o != l.occluded {
                        l.occluded = o;
                        cmds.push(Cmd::Occlude(l.id, o));
                    }
                }
                for c in cmds {
                    self.send(c);
                }
            }
        }
        self.advance(dt);
        self.poll();
    }

    /// Advances time without a world (tools, tests): mixes offline, collects finished voices.
    pub fn pump(&mut self, dt: f32) {
        self.time += dt;
        self.advance(dt);
        self.poll();
    }

    /// Renders `dt` seconds when mixing offline (no-op otherwise).
    pub fn advance(&mut self, dt: f32) {
        if let Out::Offline { mixer, record, carry, .. } = &mut self.out {
            *carry += dt as f64 * self.sr as f64;
            let n = carry.floor() as usize;
            *carry -= n as f64;
            let mut buf = vec![[0.0f32; 2]; n];
            mixer.render(&mut buf);
            if let Some(r) = record {
                r.extend_from_slice(&buf);
            }
        }
    }

    fn poll(&mut self) {
        let finished = match &mut self.out {
            Out::Device { status, .. } | Out::Offline { status, .. } => {
                let mut s = status.lock().unwrap();
                let f = std::mem::take(&mut s.finished);
                self.status = s.clone();
                f
            }
            Out::Null => self.live.iter().map(|l| l.id).collect(),
        };
        if finished.is_empty() {
            return;
        }
        let mut restart = Vec::new();
        self.live.retain(|l| {
            if finished.contains(&l.id) {
                if l.looping {
                    restart.push((l.id, l.sound, l.play.clone()));
                }
                false
            } else {
                true
            }
        });
        // Loops: the same voice id plays the patch again.
        for (id, sound, play) in restart {
            let patch = self.sounds[sound.0 as usize].patch.clone();
            if let Ok(v) = self.build_voice(id, &patch, &play) {
                self.send(Cmd::Play(Box::new(v)));
                self.live.push(Live { id, sound, play, looping: true, occluded: 0.0 });
            }
        }
    }

    /// Everything mixed so far when recording offline.
    pub fn recording(&self) -> Option<&[[f32; 2]]> {
        match &self.out {
            Out::Offline { record: Some(r), .. } => Some(r),
            _ => None,
        }
    }

    /// Writes the offline recording as a WAV file.
    pub fn save_recording(&self, path: &Path) -> Result<()> {
        let r = self.recording().ok_or_else(|| anyhow!("not recording (run headless with --audio FILE.wav)"))?;
        library::write_wav(path, r, self.sr as u32)
    }

    /// Script commands: `sound NAME [X Y Z]`, `sound stop`, `acoustics NAME`, `bus NAME DB`,
    /// `ambience NAME [FADE]`, `ambience off [FADE]`, `ambience` (current + params),
    /// `ambience_param NAME VALUE`, `audio` (status). Returns None for other commands.
    pub fn command(&mut self, line: &str) -> Option<Result<String>> {
        let w: Vec<&str> = line.split_whitespace().collect();
        let f = |i: usize| w.get(i).and_then(|x| x.parse::<f32>().ok());
        Some(match w.as_slice() {
            ["sound", "stop", ..] => {
                self.stop_all(0.1);
                Ok(String::new())
            }
            ["sound", name, ..] => {
                let play = match (f(2), f(3), f(4)) {
                    (Some(x), Some(y), Some(z)) => Play::at(Vec3::new(x, y, z)),
                    _ => Play::default(),
                };
                match self.load(name) {
                    Ok(id) => Ok(format!("voice {}", self.play_with(id, play))),
                    Err(e) => Err(e),
                }
            }
            ["acoustics", name] => match Acoustics::named(name) {
                Some(a) => {
                    self.set_acoustics(a);
                    Ok(String::new())
                }
                None => Err(anyhow!("acoustics: {}", Acoustics::NAMES)),
            },
            ["bus", name, db] => match db.parse() {
                Ok(v) => {
                    self.set_bus(name, v);
                    Ok(String::new())
                }
                Err(_) => Err(anyhow!("bus NAME DB")),
            },
            ["ambience", "off", ..] => self.set_ambience(None, f(2).unwrap_or(1.0)).map(|_| String::new()),
            ["ambience", name, ..] => self.set_ambience(Some(name), f(2).unwrap_or(1.0)).map(|_| String::new()),
            ["ambience"] => Ok(format!("{:?} params {:?}", self.ambience.current_name(), self.ambience.params)),
            ["ambience_param", name, v] => match v.parse() {
                Ok(x) => {
                    self.ambience_param(name, x);
                    Ok(String::new())
                }
                Err(_) => Err(anyhow!("ambience_param NAME VALUE")),
            },
            ["audio"] => Ok(format!("{} voices, peak {:.1} dB, rms {:.1} dB, limiting {:.1} dB, load {:.0}%", self.status.voices, self.status.peak, self.status.rms, self.status.limiting, self.status.load * 100.0)),
            _ => return None,
        })
    }
}

fn open_device() -> Result<(cpal::Stream, Sender<Cmd>, Arc<Mutex<Status>>, f32)> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or_else(|| anyhow!("no output device"))?;
    let supported = device.default_output_config().map_err(|e| anyhow!("{e}"))?;
    let format = supported.sample_format();
    let mut config: cpal::StreamConfig = supported.into();
    let sr = config.sample_rate as f32;
    let channels = config.channels as usize;
    let status = Arc::new(Mutex::new(Status::default()));
    let (tx, rx) = channel::<Cmd>();
    let mut mixer = Mixer::new(sr);
    mixer.status = Some(status.clone());
    let state = Arc::new(Mutex::new((mixer, rx)));

    fn build<T: cpal::SizedSample + cpal::FromSample<f32> + Send + 'static>(device: &cpal::Device, config: &cpal::StreamConfig, channels: usize, state: Arc<Mutex<(Mixer, Receiver<Cmd>)>>) -> Result<cpal::Stream> {
        use cpal::traits::DeviceTrait;
        let mut scratch: Vec<[f32; 2]> = vec![[0.0; 2]; 8192];
        let stream = device
            .build_output_stream(
                config.clone(),
                move |data: &mut [T], _| {
                    let frames = data.len() / channels.max(1);
                    if scratch.len() < frames {
                        scratch.resize(frames, [0.0; 2]);
                    }
                    let buf = &mut scratch[..frames];
                    match state.try_lock() {
                        Ok(mut st) => {
                            let (mixer, rx) = &mut *st;
                            while let Ok(c) = rx.try_recv() {
                                mixer.handle(c);
                            }
                            mixer.render(buf);
                        }
                        Err(_) => buf.fill([0.0; 2]),
                    }
                    for (f, out) in buf.iter().zip(data.chunks_mut(channels.max(1))) {
                        for (c, s) in out.iter_mut().enumerate() {
                            *s = T::from_sample(if c % 2 == 0 { f[0] } else { f[1] });
                        }
                    }
                },
                |e| log::warn!("audio stream: {e}"),
                None,
            )
            .map_err(|e| anyhow!("{e}"))?;
        Ok(stream)
    }

    // Ask for ~10 ms buffers; fall back to the device's default.
    let mut tries = vec![cpal::BufferSize::Fixed(512), cpal::BufferSize::Default];
    let mut last = anyhow!("no stream");
    while let Some(bs) = tries.first().cloned() {
        tries.remove(0);
        config.buffer_size = bs;
        let r = match format {
            cpal::SampleFormat::F32 => build::<f32>(&device, &config, channels, state.clone()),
            cpal::SampleFormat::I16 => build::<i16>(&device, &config, channels, state.clone()),
            cpal::SampleFormat::I32 => build::<i32>(&device, &config, channels, state.clone()),
            f => Err(anyhow!("unsupported sample format {f:?}")),
        };
        match r {
            Ok(s) => {
                s.play().map_err(|e| anyhow!("{e}"))?;
                return Ok((s, tx, status, sr));
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}
