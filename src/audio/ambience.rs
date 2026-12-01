//! Soundscapes (`*.amb.json`): the sound of a place, mixed from patches by the state of the
//! game. Beds play all the time (room tone, air handling, rain), their levels and
//! parameters following the soundscape's params; spots are one-shots placed at random
//! points around the listener (drips, distant clanks, a gust in the trees). Switching
//! soundscape crossfades. Params named `rain`, `snow`, `wind` and `thunder` follow
//! `world.weather` unless the game sets them.
//!
//! ```json
//! {
//!   "about": "A concrete bunker room",
//!   "acoustics": "bunker",
//!   "params": {"alarm": 0, "rain": 0},
//!   "beds": [
//!     {"sound": "moloz:amb/roomtone_concrete", "gain": -4},
//!     {"sound": "moloz:amb/hvac", "gain": {"param": "alarm", "map": [[0, -10], [1, -24]]}},
//!     {"sound": "moloz:amb/rain", "gain": {"param": "rain", "map": [[0, -60], [0.05, -20], [1, -6]]},
//!      "params": {"intensity": "$rain"}, "min": -50}
//!   ],
//!   "spots": [
//!     {"sound": "moloz:amb/drip", "rate": 8, "distance": [3, 12], "height": [-1, 3], "gain": -8},
//!     {"sound": "moloz:amb/distant_machinery", "rate": {"param": "alarm", "map": [[0, 1], [1, 6]]},
//!      "distance": [15, 35], "params": {"size": {"rand": [0.4, 1]}}, "limit": 2}
//!   ]
//! }
//! ```
//!
//! Every number may be a constant, a curve over seconds since the soundscape started, a
//! `"$param"` or a mapped param (`patch.rs`); bed `gain` and spot `gain` are dB, spot `rate`
//! is per minute. A bed whose gain is below `min` (default -60 dB) is stopped and restarted
//! when it comes back. Spots: `distance` [near, far] metres from the listener in a random
//! direction (or one of `points` [[x, y, z], ...] when given), `height` [low, high] metres
//! relative to the listener, `params` patch params evaluated (and randomised) per play,
//! `limit` how many may sound at once.

use super::dsp::Rng;
use super::mixer::Acoustics;
use super::patch::{Num, Params, Spec};
use super::{Audio, Play, VoiceId};
use anyhow::{anyhow, bail, Context, Result};
use glam::Vec3;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A bed of a soundscape.
#[derive(Clone, Debug)]
pub struct Bed {
    pub sound: String,
    pub gain: Num,
    pub params: Vec<(String, Num)>,
    pub min: f32,
    pub pos: Option<Vec3>,
}

/// A kind of one-shot scattered around the listener.
#[derive(Clone, Debug)]
pub struct SpotDef {
    pub sound: String,
    /// Plays per minute.
    pub rate: Num,
    pub distance: (f32, f32),
    pub height: (f32, f32),
    pub gain: Num,
    /// Raw JSON numbers, parsed (and randomised) per play.
    pub params: Vec<(String, Value)>,
    pub points: Vec<Vec3>,
    pub limit: usize,
}

/// A parsed `.amb.json`.
#[derive(Clone, Debug)]
pub struct Soundscape {
    pub name: String,
    pub about: String,
    pub acoustics: Option<Acoustics>,
    pub params: Vec<(String, f32)>,
    pub beds: Vec<Bed>,
    pub spots: Vec<SpotDef>,
}

pub const SCAPE_FIELDS: &str = "about, acoustics (name or {size, decay, damping, wet, early}), params {name: default}, beds [{sound, gain, params, min, pos}], spots [{sound, rate, distance, height, gain, params, points, limit}]";

fn pair(v: Option<&Value>, d: (f32, f32), what: &str) -> Result<(f32, f32)> {
    match v {
        None => Ok(d),
        Some(Value::Array(a)) if a.len() == 2 && a.iter().all(Value::is_number) => Ok((a[0].as_f64().unwrap_or(0.0) as f32, a[1].as_f64().unwrap_or(0.0) as f32)),
        Some(Value::Number(n)) => {
            let x = n.as_f64().unwrap_or(0.0) as f32;
            Ok((x, x))
        }
        Some(v) => bail!("{what}: expected [a, b], got {v}"),
    }
}

fn vec3(v: &Value, what: &str) -> Result<Vec3> {
    let a = v.as_array().filter(|a| a.len() == 3 && a.iter().all(Value::is_number)).ok_or_else(|| anyhow!("{what}: expected [x, y, z], got {v}"))?;
    let f = |i: usize| a[i].as_f64().unwrap_or(0.0) as f32;
    Ok(Vec3::new(f(0), f(1), f(2)))
}

impl Soundscape {
    pub fn parse(text: &str, name: &str) -> Result<Soundscape> {
        let v: Value = serde_json::from_str(text).with_context(|| format!("{name}: not valid JSON"))?;
        let s = Spec::new(&v, name)?;
        let mut rng = Rng::new(1);
        let acoustics = match s.get("acoustics") {
            None => None,
            Some(Value::String(n)) => Some(Acoustics::named(n).ok_or_else(|| anyhow!("{name}: acoustics '{n}' unknown ({})", Acoustics::NAMES))?),
            Some(o @ Value::Object(_)) => Some(serde_json::from_value(o.clone()).with_context(|| format!("{name}: acoustics"))?),
            Some(o) => bail!("{name}: acoustics wants a name or an object, got {o}"),
        };
        let params = match s.get("params") {
            None => Vec::new(),
            Some(Value::Object(m)) => m.iter().map(|(k, v)| Ok((k.clone(), v.as_f64().ok_or_else(|| anyhow!("{name}: params.{k} must be a number"))? as f32))).collect::<Result<_>>()?,
            Some(v) => bail!("{name}: params wants {{\"name\": default}}, got {v}"),
        };
        let list = |key: &str| -> Result<Vec<Value>> {
            match s.get(key) {
                None => Ok(Vec::new()),
                Some(Value::Array(a)) => Ok(a.clone()),
                Some(v) => bail!("{name}: '{key}' must be a list, got {v}"),
            }
        };
        let mut beds = Vec::new();
        for (i, b) in list("beds")?.iter().enumerate() {
            let what = format!("{name}: bed {}", i + 1);
            let bs = Spec::new(b, what.clone())?;
            let sound = bs.str("sound", "")?;
            if sound.is_empty() {
                bail!("{what}: missing \"sound\"");
            }
            let mut ps = Vec::new();
            if let Some(Value::Object(m)) = bs.get("params") {
                for (k, v) in m {
                    ps.push((k.clone(), Num::parse(v, &mut rng).with_context(|| format!("{what}: params.{k}"))?));
                }
            }
            let pos = bs.get("pos").map(|p| vec3(p, &what)).transpose()?;
            beds.push(Bed { sound, gain: bs.num("gain", 0.0, &mut rng)?, params: ps, min: bs.f("min", -60.0, &mut rng)?, pos });
            bs.finish()?;
        }
        let mut spots = Vec::new();
        for (i, b) in list("spots")?.iter().enumerate() {
            let what = format!("{name}: spot {}", i + 1);
            let ss = Spec::new(b, what.clone())?;
            let sound = ss.str("sound", "")?;
            if sound.is_empty() {
                bail!("{what}: missing \"sound\"");
            }
            let params = match ss.get("params") {
                Some(Value::Object(m)) => {
                    for (k, v) in m {
                        Num::parse(v, &mut rng).with_context(|| format!("{what}: params.{k}"))?;
                    }
                    m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
                }
                Some(v) => bail!("{what}: params wants an object, got {v}"),
                None => Vec::new(),
            };
            let points = match ss.get("points") {
                Some(Value::Array(a)) => a.iter().map(|p| vec3(p, &what)).collect::<Result<_>>()?,
                Some(v) => bail!("{what}: points wants [[x, y, z], ...], got {v}"),
                None => Vec::new(),
            };
            spots.push(SpotDef {
                sound,
                rate: ss.num("rate", 6.0, &mut rng)?,
                distance: pair(ss.get("distance"), (3.0, 15.0), &what)?,
                height: pair(ss.get("height"), (-1.0, 3.0), &what)?,
                gain: ss.num("gain", 0.0, &mut rng)?,
                params,
                points,
                limit: ss.f("limit", 4.0, &mut rng)?.max(1.0) as usize,
            });
            ss.finish()?;
        }
        let sc = Soundscape { name: name.to_string(), about: s.str("about", "")?, acoustics, params, beds, spots };
        s.finish()?;
        Ok(sc)
    }
}

struct BedState {
    bed: Bed,
    voice: VoiceId,
    gain: f32,
    /// The gain the voice started with (set_gain is relative to it).
    base: f32,
    sent: Vec<f32>,
    dead: bool,
}

struct Running {
    scape: Soundscape,
    beds: Vec<BedState>,
    spots: Vec<(f32, Vec<VoiceId>)>,
    t: f32,
}

/// The soundscape manager inside `Audio`.
#[derive(Default)]
pub struct Ambience {
    current: Option<Running>,
    cache: HashMap<String, Soundscape>,
    /// Current param values (soundscape defaults, weather, the game).
    pub params: HashMap<String, f32>,
    /// Params the game set itself (never overwritten by the weather).
    pub set_by_game: HashSet<String>,
    rng: Option<Rng>,
    fade: f32,
}

/// Where a soundscape name points (`moloz:scape/bunker` → `moloz/sounds/scape/bunker.amb.json`).
pub fn locate(name: &str, roots: &[PathBuf]) -> Result<PathBuf> {
    if let Some(rest) = name.strip_prefix("moloz:") {
        let p = super::library::builtin_dir().join(format!("{rest}.amb.json"));
        return if p.is_file() { Ok(p) } else { Err(anyhow!("no built-in soundscape '{name}' ({} missing)", p.display())) };
    }
    let p = Path::new(name);
    if name.ends_with(".json") && p.is_file() {
        return Ok(p.to_path_buf());
    }
    for root in roots {
        for cand in [root.join(format!("{name}.amb.json")), root.join(name)] {
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }
    bail!("soundscape '{name}' not found (built-ins are 'moloz:scape/...', files end in .amb.json)")
}

impl Ambience {
    pub fn current_name(&self) -> Option<&str> {
        self.current.as_ref().map(|r| r.scape.name.as_str())
    }

    fn params(&self) -> Params {
        Params { list: self.params.iter().map(|(k, v)| (k.clone(), *v)).collect() }
    }
}

impl Audio {
    /// Loads a soundscape by name (`moloz:scape/bunker`, a `.amb.json` path, or a name in the
    /// library roots) without playing it.
    pub fn load_soundscape(&mut self, name: &str) -> Result<Soundscape> {
        if let Some(s) = self.ambience.cache.get(name) {
            return Ok(s.clone());
        }
        let path = locate(name, &self.library.roots)?;
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let s = Soundscape::parse(&text, name)?;
        self.ambience.cache.insert(name.to_string(), s.clone());
        Ok(s)
    }

    /// Crossfades to a soundscape over `fade` seconds (`None` = silence).
    pub fn set_ambience(&mut self, name: Option<&str>, fade: f32) -> Result<()> {
        if name.is_some() && name == self.ambience.current_name() {
            return Ok(());
        }
        let next = name.map(|n| self.load_soundscape(n)).transpose()?;
        if let Some(old) = self.ambience.current.take() {
            for b in old.beds {
                if b.voice != 0 {
                    self.stop(b.voice, fade.max(0.05));
                }
            }
        }
        let Some(scape) = next else { return Ok(()) };
        for (k, v) in &scape.params {
            if !self.ambience.params.contains_key(k) || !self.ambience.set_by_game.contains(k) {
                self.ambience.params.insert(k.clone(), *v);
            }
        }
        if let Some(a) = scape.acoustics {
            self.set_acoustics(a);
        }
        let beds = scape.beds.iter().map(|b| BedState { bed: b.clone(), voice: 0, gain: f32::NAN, base: 0.0, sent: vec![f32::NAN; b.params.len()], dead: false }).collect();
        let spots = scape.spots.iter().map(|_| (0.0, Vec::new())).collect();
        self.ambience.fade = fade.max(0.05);
        self.ambience.current = Some(Running { scape, beds, spots, t: 0.0 });
        Ok(())
    }

    /// Sets a soundscape parameter (kept across soundscape changes; stops it following the
    /// weather if it is one of rain, snow, wind, thunder).
    pub fn ambience_param(&mut self, name: &str, value: f32) {
        self.ambience.params.insert(name.to_string(), value);
        self.ambience.set_by_game.insert(name.to_string());
    }

    /// Hands a parameter back to the weather (or the soundscape default).
    pub fn release_ambience_param(&mut self, name: &str) {
        self.ambience.set_by_game.remove(name);
    }

    /// Each frame: weather params, bed levels and params, spot one-shots.
    pub(crate) fn update_ambience(&mut self, weather: Option<&crate::weather::Weather>, dt: f32) {
        if let Some(w) = weather {
            let wind = Vec3::from(w.wind).length();
            for (k, v) in [("rain", w.rain), ("snow", w.snow), ("wind", (wind / 15.0).clamp(0.0, 1.0)), ("thunder", w.lightning)] {
                if !self.ambience.set_by_game.contains(k) {
                    self.ambience.params.insert(k.to_string(), v);
                }
            }
        }
        let Some(mut run) = self.ambience.current.take() else { return };
        run.t += dt;
        let params = self.ambience.params();
        let fade = self.ambience.fade;
        let t = run.t;
        for b in &mut run.beds {
            if b.dead {
                continue;
            }
            let g = b.bed.gain.at(t, &params);
            let on = g > b.bed.min;
            if b.voice != 0 && !self.playing(b.voice) {
                b.voice = 0;
            }
            if on && b.voice == 0 {
                match self.load(&b.bed.sound) {
                    Ok(id) => {
                        let mut play = Play { pos: b.bed.pos, fade_in: if t < 0.1 { fade } else { 0.5 }, bus: Some("ambience".into()), ..Default::default() };
                        for (k, n) in &b.bed.params {
                            play.params.push((k.clone(), n.at(t, &params)));
                        }
                        play.gain = g;
                        b.voice = self.play_with(id, play);
                        b.gain = g;
                        b.base = g;
                        b.sent = b.bed.params.iter().map(|(_, n)| n.at(t, &params)).collect();
                        if b.voice == 0 && !self.is_null() {
                            b.dead = true;
                        }
                    }
                    Err(e) => {
                        self.error(format!("soundscape {}: {e:#}", run.scape.name));
                        b.dead = true;
                    }
                }
            } else if !on && b.voice != 0 {
                self.stop(b.voice, 0.6);
                b.voice = 0;
            } else if b.voice != 0 {
                if (g - b.gain).abs() > 0.05 {
                    b.gain = g;
                    self.set_gain(b.voice, g - b.base);
                }
                for (i, (k, n)) in b.bed.params.iter().enumerate() {
                    let v = n.at(t, &params);
                    if (v - b.sent[i]).abs() > 1e-4 || b.sent[i].is_nan() {
                        b.sent[i] = v;
                        self.set(b.voice, k, v);
                    }
                }
            }
        }
        let mut rng = self.ambience.rng.take().unwrap_or_else(|| Rng::new(0x5ca9e));
        let ear = self.listener.pos;
        for (i, def) in run.scape.spots.iter().enumerate() {
            let (_, live) = &mut run.spots[i];
            live.retain(|v| self.playing(*v));
            // Poisson: on average `rate` per minute, at irregular times.
            let rate = def.rate.at(t, &params).max(0.0) / 60.0;
            if !rng.chance(rate * dt) {
                continue;
            }
            if live.len() >= def.limit {
                continue;
            }
            let pos = if def.points.is_empty() {
                let a = rng.f() * std::f32::consts::TAU;
                let d = def.distance.0 + (def.distance.1 - def.distance.0) * rng.f().sqrt();
                ear + Vec3::new(a.cos() * d, def.height.0 + (def.height.1 - def.height.0) * rng.f(), a.sin() * d)
            } else {
                def.points[rng.below(def.points.len())]
            };
            let mut play = Play::at(pos).bus("ambience");
            play.gain = def.gain.at(t, &params);
            for (k, v) in &def.params {
                if let Ok(n) = Num::parse(v, &mut rng) {
                    play.params.push((k.clone(), n.at(t, &params)));
                }
            }
            match self.load(&def.sound) {
                Ok(id) => {
                    let v = self.play_with(id, play);
                    if v != 0 {
                        live.push(v);
                    }
                }
                Err(e) => self.error(format!("soundscape {}: {e:#}", run.scape.name)),
            }
        }
        self.ambience.rng = Some(rng);
        self.ambience.current = Some(run);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_soundscape() {
        let s = Soundscape::parse(
            r#"{"acoustics": "bunker", "params": {"rain": 0.2},
                "beds": [{"sound": "moloz:amb/hvac", "gain": {"param": "rain", "map": [[0, -60], [1, 0]]}, "params": {"intensity": "$rain"}}],
                "spots": [{"sound": "moloz:amb/drip", "rate": 12, "distance": [2, 8], "params": {"size": {"rand": [0.1, 1]}}}]}"#,
            "t",
        )
        .unwrap();
        assert_eq!(s.beds.len(), 1);
        assert_eq!(s.spots[0].distance, (2.0, 8.0));
        let p = Params { list: vec![("rain".into(), 0.5)] };
        assert!((s.beds[0].gain.at(0.0, &p) + 30.0).abs() < 1e-3);
        assert!(Soundscape::parse(r#"{"beds": [{"sound": "x", "gian": 1}]}"#, "t").is_err());
    }

    #[test]
    fn spots_and_beds_play_offline() {
        let mut a = Audio::offline(48000.0, true);
        a.load_str("tick", r#"{"layers": [{"type": "impact", "material": "glass", "size": 0.05}]}"#).unwrap();
        a.load_str("bed", r#"{"loop": true, "layers": [{"type": "impact", "material": "metal", "size": 0.4, "ring": 4}]}"#).unwrap();
        let dir = std::env::temp_dir().join("moloz_amb_test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.amb.json");
        std::fs::write(&p, r#"{"beds": [{"sound": "bed", "gain": -6}, {"sound": "moloz:does/not_exist"}], "spots": [{"sound": "tick", "rate": 240, "distance": [1, 3]}]}"#).unwrap();
        a.set_ambience(Some(p.to_str().unwrap()), 0.2).unwrap();
        for _ in 0..200 {
            a.update_ambience(None, 0.01);
            a.pump(0.01);
        }
        let r = a.recording().unwrap();
        let peak = r.iter().map(|f| f[0].abs()).fold(0.0, f32::max);
        assert!(peak > 0.01, "silent soundscape");
        assert!(a.errors().iter().any(|e| e.contains("not_exist")));
    }
}
