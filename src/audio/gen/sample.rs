//! Recordings: `sample` plays a file (one variant per play), `grain` spins an endless,
//! never-repeating texture out of one or more files (granular synthesis).

use super::super::dsp::Rng;
use super::super::library::Sample;
use super::super::patch::{Build, Cx, Gen, Num, Spec};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::sync::Arc;

pub const SAMPLE_DOC: &str = "A recording. file: path or pattern with * (one match per play; relative to the patch folder or a library root, e.g. \"kenney/impact-sounds/Audio/footstep_concrete_*.ogg\"; a list picks one pattern). start: seconds into the file (or {\"rand\": [a, b]}), start_frac: 0..1 of the file instead. region: [from, to] seconds to play (default whole file). speed: playback rate (1 = as recorded; may follow a param, e.g. an engine's rpm; also follows the layer pitch). reverse: true. loop: true repeats the region seamlessly with an equal-power crossfade of xfade seconds (default 0.08). attack: fade-in seconds (default 0.002). normalize: true scales the file's peak to 0 dBFS (mix recordings of unknown level).";

pub const GRAIN_DOC: &str = "Granular texture from recordings: endless and never repeating (crowd murmur, rain, room tone, fire from a few seconds of material). file: pattern; every match is a source (up to 16). density: grains per second (default 30; may follow a param). size: grain length s (default 0.12), size_jitter 0..1. position: 0..1 in the source (default: anywhere; may be a curve or a param to scrub), spread: position jitter as a share of the file (default 1 when position is not given, else 0.02). speed: playback rate, pitch_jitter: semitones of random per grain. pan_spread: 0..1 stereo spread (default 0.6). reverse_chance: 0..1. normalize: true scales sources to 0 dBFS peak.";

/// Cubic (Catmull-Rom) read at a fractional frame.
#[inline]
fn read(data: &[[f32; 2]], pos: f64) -> [f32; 2] {
    let n = data.len() as i64;
    if n == 0 {
        return [0.0; 2];
    }
    let i = pos.floor() as i64;
    let f = (pos - i as f64) as f32;
    let at = |k: i64| if k < 0 || k >= n { [0.0; 2] } else { data[k as usize] };
    let (p0, p1, p2, p3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
    let mut out = [0.0; 2];
    for c in 0..2 {
        let (a, b, cc, d) = (p0[c], p1[c], p2[c], p3[c]);
        out[c] = b + 0.5 * f * (cc - a + f * (2.0 * a - 5.0 * b + 4.0 * cc - d + f * (3.0 * (b - cc) + d - a)));
    }
    out
}

fn peak_gain(s: &Sample) -> f32 {
    let pk = s.data.iter().map(|f| f[0].abs().max(f[1].abs())).fold(0.0f32, f32::max);
    if pk > 1e-5 {
        1.0 / pk
    } else {
        1.0
    }
}

fn patterns(spec: &Spec, rng: &mut Rng) -> Result<String> {
    match spec.get("file") {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(a)) if !a.is_empty() => a[rng.below(a.len())].as_str().map(str::to_string).ok_or_else(|| anyhow!("{}: file choices must be text", spec.what)),
        Some(v) => bail!("{}: file must be a path or pattern, got {v}", spec.what),
        None => bail!("{}: missing \"file\"", spec.what),
    }
}

pub struct SamplePlayer {
    s: Arc<Sample>,
    pos: f64,
    from: f64,
    to: f64,
    speed: Num,
    reverse: bool,
    looping: bool,
    xfade: f64,
    attack: f32,
    gain: f32,
    t: f32,
}

impl Gen for SamplePlayer {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let rate = (cx.get(&self.speed) * cx.pitch).max(0.0) as f64;
        let dir = if self.reverse { -1.0 } else { 1.0 };
        let dt = 1.0 / cx.sr;
        for f in out.iter_mut() {
            let mut v = read(&self.s.data, self.pos);
            if self.looping && self.xfade > 0.0 {
                // Distance to the loop end in the direction of travel.
                let left = if self.reverse { self.pos - self.from } else { self.to - self.pos };
                if left < self.xfade {
                    let k = (1.0 - left / self.xfade) as f32;
                    let other = if self.reverse { self.to - (self.xfade - left) } else { self.from + (self.xfade - left) };
                    let w = read(&self.s.data, other);
                    let (a, b) = ((k * std::f32::consts::FRAC_PI_2).cos(), (k * std::f32::consts::FRAC_PI_2).sin());
                    v = [v[0] * a + w[0] * b, v[1] * a + w[1] * b];
                }
            }
            let g = self.gain * if self.attack > 0.0 { (self.t / self.attack).min(1.0) } else { 1.0 };
            f[0] += v[0] * g;
            f[1] += v[1] * g;
            self.t += dt;
            self.pos += rate * dir;
            if self.looping {
                if !self.reverse && self.pos >= self.to {
                    self.pos = self.from + self.xfade + (self.pos - self.to);
                } else if self.reverse && self.pos <= self.from {
                    self.pos = self.to - self.xfade - (self.from - self.pos);
                }
            } else if (!self.reverse && self.pos >= self.to) || (self.reverse && self.pos <= self.from) {
                return false;
            }
        }
        true
    }
}

pub fn sample(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let pat = patterns(spec, rng)?;
    let s = b.lib.pick(&pat, &b.dir, rng)?;
    let sr = s.sr as f64;
    let n = s.data.len() as f64;
    let (mut from, mut to) = (0.0, n);
    if let Some(r) = spec.get("region") {
        let pts = r.as_array().filter(|a| a.len() == 2).ok_or_else(|| anyhow!("{}: region wants [from, to] seconds", spec.what))?;
        let a = pts[0].as_f64().unwrap_or(0.0) * sr;
        let bb = pts[1].as_f64().unwrap_or(0.0) * sr;
        from = a.clamp(0.0, n);
        to = bb.clamp(from, n);
    }
    let start = if spec.has("start_frac") {
        from + spec.f("start_frac", 0.0, rng)?.clamp(0.0, 1.0) as f64 * (to - from)
    } else {
        from + spec.f("start", 0.0, rng)?.max(0.0) as f64 * sr
    };
    let reverse = spec.bool("reverse", false)?;
    let looping = spec.bool("loop", false)?;
    let xfade = (spec.f("xfade", 0.08, rng)?.max(0.0) as f64 * sr).min((to - from) * 0.45);
    let attack = spec.f("attack", 0.002, rng)?;
    let speed = spec.num("speed", 1.0, rng)?;
    let gain = if spec.bool("normalize", false)? { peak_gain(&s) } else { 1.0 };
    if to - from < 2.0 {
        bail!("{}: '{}' is empty in that region", spec.what, s.path.display());
    }
    let pos = if reverse { (if spec.has("start") || spec.has("start_frac") { start } else { to - 1.0 }).clamp(from, to - 1.0) } else { start.clamp(from, to - 1.0) };
    Ok(Box::new(SamplePlayer { s, pos, from, to, speed, reverse, looping, xfade, attack, gain, t: 0.0 }))
}

struct Grain {
    src: usize,
    pos: f64,
    step: f64,
    len: f32,
    t: f32,
    pan: [f32; 2],
}

pub struct Granular {
    srcs: Vec<(Arc<Sample>, f32)>,
    grains: Vec<Grain>,
    density: Num,
    size: Num,
    size_jitter: f32,
    position: Option<Num>,
    spread: f32,
    speed: Num,
    pitch_jitter: f32,
    pan_spread: f32,
    reverse_chance: f32,
    next: f32,
    rng: Rng,
}

impl Gen for Granular {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let density = cx.get(&self.density).max(0.0);
        let size = cx.get(&self.size).max(0.005);
        let speed = (cx.get(&self.speed) * cx.pitch).max(0.01);
        let center = self.position.as_ref().map(|p| cx.get(p).clamp(0.0, 1.0));
        // Overlapping grains add up; keep the level about that of one source.
        let norm = 1.0 / (density * size * 0.5).max(1.0).sqrt();
        let dt = 1.0 / cx.sr;
        for (i, f) in out.iter_mut().enumerate() {
            self.next -= dt;
            while self.next <= 0.0 && density > 0.0 {
                // Jittered regular spacing (not Poisson): never leaves holes in the texture.
                self.next += (0.5 + self.rng.f()) / density;
                if self.grains.len() >= 96 {
                    continue;
                }
                let src = self.rng.below(self.srcs.len());
                let n = self.srcs[src].0.data.len() as f32;
                let len = size * (1.0 + self.rng.bi() * self.size_jitter).max(0.1);
                let semis = self.rng.bi() * self.pitch_jitter;
                let rate = speed * super::super::dsp::semis(semis);
                let reverse = self.rng.chance(self.reverse_chance);
                let span = len * cx.sr * rate;
                let frac = match center {
                    Some(c) => (c + self.rng.bi() * self.spread).clamp(0.0, 1.0),
                    None => self.rng.f(),
                };
                let mut pos = frac * (n - span).max(1.0);
                if reverse {
                    pos += span;
                }
                let p = self.rng.bi() * self.pan_spread;
                self.grains.push(Grain { src, pos: pos as f64, step: if reverse { -rate as f64 } else { rate as f64 }, len, t: -(i as f32) * 0.0, pan: [(1.0 - p).min(1.0), (1.0 + p).min(1.0)] });
            }
            let (mut l, mut r) = (0.0, 0.0);
            for g in &mut self.grains {
                let (s, gain) = (&self.srcs[g.src].0, self.srcs[g.src].1);
                let k = (g.t / g.len).clamp(0.0, 1.0);
                // Hann window.
                let w = 0.5 - 0.5 * (std::f32::consts::TAU * k).cos();
                let v = read(&s.data, g.pos);
                l += v[0] * w * g.pan[0] * gain;
                r += v[1] * w * g.pan[1] * gain;
                g.pos += g.step;
                g.t += dt;
            }
            self.grains.retain(|g| g.t < g.len);
            f[0] += l * norm;
            f[1] += r * norm;
        }
        true
    }
}

pub fn grain(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let pat = patterns(spec, rng)?;
    let files = b.lib.resolve(&pat, &b.dir);
    if files.is_empty() {
        bail!("{}: no sound file matches '{pat}'", spec.what);
    }
    let normalize = spec.bool("normalize", false)?;
    let mut srcs = Vec::new();
    // Up to 16 sources, spread over the matches.
    let step = (files.len() as f32 / 16.0).max(1.0);
    let mut k = 0.0;
    while (k as usize) < files.len() && srcs.len() < 16 {
        let s = b.lib.load(&files[k as usize])?;
        if s.data.len() > 64 {
            let g = if normalize { peak_gain(&s) } else { 1.0 };
            srcs.push((s, g));
        }
        k += step;
    }
    if srcs.is_empty() {
        bail!("{}: '{pat}' files are empty", spec.what);
    }
    let position = if spec.has("position") { Some(spec.num("position", 0.5, rng)?) } else { None };
    let spread = spec.f("spread", if position.is_some() { 0.02 } else { 1.0 }, rng)?;
    Ok(Box::new(Granular {
        srcs,
        grains: Vec::new(),
        density: spec.num("density", 30.0, rng)?,
        size: spec.num("size", 0.12, rng)?,
        size_jitter: spec.f("size_jitter", 0.3, rng)?.clamp(0.0, 0.9),
        position,
        spread,
        speed: spec.num("speed", 1.0, rng)?,
        pitch_jitter: spec.f("pitch_jitter", 0.0, rng)?,
        pan_spread: spec.f("pan_spread", 0.6, rng)?.clamp(0.0, 1.0),
        reverse_chance: spec.f("reverse_chance", 0.0, rng)?.clamp(0.0, 1.0),
        next: 0.0,
        rng: rng.fork(),
    }))
}

#[cfg(test)]
mod tests {
    use crate::audio::{library, Audio, Play};

    /// A looped recording whose end does not meet its start must not click at the seam,
    /// and a grain texture must keep sounding.
    #[test]
    fn loops_are_seamless_and_grains_flow() {
        let dir = std::env::temp_dir().join("moloz_sample_test");
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        // 0.25 s of a 203 Hz tone: the loop point lands mid-cycle.
        let data: Vec<[f32; 2]> = (0..12000).map(|i| {
            let v = (i as f32 * std::f32::consts::TAU * 203.0 / 48000.0).sin() * 0.5;
            [v, v]
        }).collect();
        library::write_wav(&wav, &data, 48000).unwrap();
        let mut a = Audio::offline(48000.0, true);
        let json = format!(r#"{{"bus": "ui", "loop": true, "layers": [{{"type": "sample", "file": "{}", "loop": true, "xfade": 0.03}}]}}"#, wav.display());
        let id = a.load_str("loop", &json).unwrap();
        let v = a.play_with(id, Play::default());
        for _ in 0..100 {
            a.pump(0.01);
        }
        assert!(a.playing(v));
        let r = a.recording().unwrap();
        let worst = r.windows(2).skip(200).map(|w| (w[1][0] - w[0][0]).abs()).fold(0.0, f32::max);
        // A 203 Hz sine at 0.5 moves at most ~0.013 per sample; a click would jump far more.
        assert!(worst < 0.03, "seam jump {worst}");
        let json = format!(r#"{{"bus": "ui", "loop": true, "layers": [{{"type": "grain", "file": "{}", "density": 40, "size": 0.08}}]}}"#, wav.display());
        let id = a.load_str("grains", &json).unwrap();
        a.stop_all(0.01);
        a.play_with(id, Play::default());
        let start = a.recording().unwrap().len();
        for _ in 0..100 {
            a.pump(0.01);
        }
        let r = &a.recording().unwrap()[start + 4800..];
        let quiet = r.chunks(2400).filter(|c| c.iter().map(|f| f[0].abs()).fold(0.0, f32::max) < 0.01).count();
        assert!(quiet == 0, "{quiet} silent 50 ms stretches in the grain texture");
    }
}
