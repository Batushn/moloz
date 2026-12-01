//! The mixer: voices (playing patches) → spatialisation (distance, pan, air absorption,
//! occlusion) → buses (gain, muffling, ducking) → master (shared reverb of the current
//! space, limiter). Runs on the audio thread (or in the game thread when rendering
//! offline); the game talks to it only through `Cmd`s.

use super::dsp::{db, to_db, Delay, Diffuser, Drift, OnePole, Rng};
use super::fx::Effect;
use super::patch::{Layer, Params, Spatial, BLOCK};
use glam::Vec3;
use std::sync::{Arc, Mutex};

pub type VoiceId = u64;

/// Where the ears are.
#[derive(Clone, Copy, Debug)]
pub struct Listener {
    pub pos: Vec3,
    pub right: Vec3,
    pub forward: Vec3,
}

impl Default for Listener {
    fn default() -> Self {
        Listener { pos: Vec3::ZERO, right: Vec3::X, forward: Vec3::NEG_Z }
    }
}

/// The acoustics of the space the listener is in: drives the shared reverb.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Acoustics {
    /// Typical dimension of the space (m): spacing of reflections and echo density.
    pub size: f32,
    /// Reverb time (s to fall 60 dB).
    pub decay: f32,
    /// 0 = hard bright surfaces (tile, metal), 1 = soft absorbing ones (cloth, foliage).
    pub damping: f32,
    /// Reverb return level (dB).
    pub wet: f32,
    /// Early reflections 0..1 (strong in small hard rooms).
    pub early: f32,
}

impl Default for Acoustics {
    fn default() -> Self {
        Acoustics::named("room").expect("room")
    }
}

impl Acoustics {
    pub const NAMES: &'static str = "outdoor, forest, field, room, small, corridor, tiled, hall, bunker, cave, shaft, dead";

    pub fn named(n: &str) -> Option<Acoustics> {
        let a = |size, decay, damping, wet, early| Acoustics { size, decay, damping, wet, early };
        Some(match n {
            "outdoor" => a(40.0, 0.6, 0.75, -22.0, 0.05),
            "field" => a(60.0, 0.4, 0.8, -28.0, 0.0),
            "forest" => a(20.0, 1.0, 0.85, -16.0, 0.1),
            "room" => a(4.0, 0.5, 0.5, -15.0, 0.5),
            "small" => a(2.5, 0.3, 0.6, -16.0, 0.6),
            "corridor" => a(3.0, 1.3, 0.35, -11.0, 0.6),
            "tiled" => a(5.0, 1.5, 0.15, -10.0, 0.7),
            "hall" => a(18.0, 2.3, 0.4, -9.0, 0.4),
            "bunker" => a(10.0, 2.8, 0.28, -8.0, 0.5),
            "cave" => a(25.0, 3.6, 0.45, -6.0, 0.4),
            "shaft" => a(40.0, 5.0, 0.35, -6.0, 0.3),
            "dead" => a(2.0, 0.15, 0.95, -32.0, 0.1),
            _ => return None,
        })
    }

    /// Blend towards another (0 = self, 1 = other).
    pub fn lerp(&self, o: &Acoustics, k: f32) -> Acoustics {
        let l = |a: f32, b: f32| a + (b - a) * k;
        Acoustics { size: l(self.size, o.size), decay: l(self.decay, o.decay), damping: l(self.damping, o.damping), wet: l(self.wet, o.wet), early: l(self.early, o.early) }
    }
}

/// A playing patch.
pub struct Voice {
    pub id: VoiceId,
    pub name: String,
    pub layers: Vec<Layer>,
    pub fx: Vec<Box<dyn Effect>>,
    pub params: Params,
    pub targets: Vec<f32>,
    pub pitch: f32,
    pub gain: f32,
    /// Extra gain set while playing (`Audio::set_gain`), on top of `gain`.
    pub trim: f32,
    trim_cur: f32,
    pub bus: usize,
    pub pos: Option<Vec3>,
    pub spatial: Spatial,
    pub reverb: f32,
    pub length: Option<f32>,
    /// Fade in over this many seconds.
    pub fade_in: f32,
    t: f32,
    tail: f32,
    stop: Option<(f32, f32)>,
    occl: (f32, f32),
    g: [f32; 2],
    send: f32,
    air: [OnePole; 2],
    done: bool,
    buf: Vec<[f32; 2]>,
}

impl Voice {
    #[allow(clippy::too_many_arguments)]
    pub fn new(id: VoiceId, name: String, layers: Vec<Layer>, fx: Vec<Box<dyn Effect>>, params: Params, pitch: f32, gain: f32, bus: usize, pos: Option<Vec3>, spatial: Spatial, reverb: f32, length: Option<f32>, fade_in: f32, sr: f32) -> Voice {
        let targets = params.list.iter().map(|p| p.1).collect();
        let tail = fx.iter().map(|f| f.tail()).fold(0.0, f32::max) + 0.05;
        Voice { id, name, layers, fx, params, targets, pitch, gain, trim: 1.0, trim_cur: 1.0, bus, pos, spatial, reverb, length, fade_in, t: 0.0, tail, stop: None, occl: (0.0, 0.0), g: [0.0; 2], send: 0.0, air: [OnePole::new(20000.0, sr), OnePole::new(20000.0, sr)], done: false, buf: vec![[0.0; 2]; BLOCK] }
    }

    pub fn set_param(&mut self, name: &str, v: f32) {
        match self.params.list.iter().position(|p| p.0 == name) {
            Some(i) => self.targets[i] = v,
            None => {
                self.params.list.push((name.to_string(), v));
                self.targets.push(v);
            }
        }
    }

    /// Renders the dry patch output (before spatialisation) for one block.
    fn render(&mut self, n: usize, sr: f32) {
        let buf = &mut self.buf[..n];
        buf.fill([0.0; 2]);
        // Parameters glide (~40 ms).
        let k = 1.0 - (-(n as f32) / (0.04 * sr)).exp();
        for (p, t) in self.params.list.iter_mut().zip(&self.targets) {
            p.1 += (t - p.1) * k;
        }
        let mut alive = false;
        for l in &mut self.layers {
            l.render(buf, self.t, &self.params, self.pitch);
            alive |= !l.done();
        }
        for f in &mut self.fx {
            f.run(buf, self.t, &self.params);
        }
        let dt = n as f32 / sr;
        if !alive {
            self.tail -= dt;
            if self.tail <= 0.0 {
                self.done = true;
            }
        }
        // Fades: in, stop, hard length.
        let t0 = self.t;
        let len = self.length;
        let fade_in = self.fade_in;
        let stop = self.stop;
        let mut finished = false;
        for (i, s) in buf.iter_mut().enumerate() {
            let t = t0 + i as f32 / sr;
            let mut g = self.gain * (self.trim_cur + (self.trim - self.trim_cur) * (i as f32 / n as f32));
            if fade_in > 0.0 && t < fade_in {
                g *= t / fade_in;
            }
            if let Some(l) = len {
                g *= ((l - t) / 0.02).clamp(0.0, 1.0);
            }
            if let Some((t_stop, fade)) = stop {
                let k = 1.0 - ((t - t_stop) / fade.max(1e-3)).clamp(0.0, 1.0);
                g *= k;
                if k <= 0.0 {
                    finished = true;
                }
            }
            s[0] *= g;
            s[1] *= g;
        }
        self.trim_cur = self.trim;
        if finished || len.is_some_and(|l| t0 + dt >= l) {
            self.done = true;
        }
        self.t += dt;
    }
}

/// A mixing bus.
pub struct Bus {
    pub name: String,
    /// dB, smoothed.
    pub gain: f32,
    g: f32,
    /// Low-pass cutoff (Hz) for muffling (pause menus, underwater, deafness).
    pub cutoff: f32,
    lp: [OnePole; 2],
    /// While this bus is loud, turn these buses down by this many dB.
    pub ducks: Vec<(usize, f32)>,
    duck: f32,
    level: f32,
    buf: Vec<[f32; 2]>,
}

impl Bus {
    fn new(name: &str, sr: f32) -> Bus {
        Bus { name: name.into(), gain: 0.0, g: 1.0, cutoff: 20000.0, lp: [OnePole::new(20000.0, sr), OnePole::new(20000.0, sr)], ducks: Vec::new(), duck: 0.0, level: -120.0, buf: vec![[0.0; 2]; BLOCK] }
    }
}

pub const BUSES: [&str; 6] = ["sfx", "ui", "ambience", "machines", "music", "voice"];

/// The shared reverb: early reflections + an 8-line feedback delay network.
struct Reverb {
    early: Delay,
    taps: [Vec<(f32, f32)>; 2],
    lines: Vec<Delay>,
    lens: [f32; 8],
    fb: [f32; 8],
    damp: Vec<OnePole>,
    diff: Vec<Diffuser>,
    drift: [Drift; 2],
    cur: Acoustics,
    target: Acoustics,
    sr: f32,
    rng: Rng,
}

const FDN_MS: [f32; 8] = [23.1, 28.7, 33.3, 37.9, 42.1, 47.3, 53.9, 59.3];

impl Reverb {
    fn new(sr: f32) -> Reverb {
        let max = (0.25 * sr) as usize;
        let mut rng = Rng::new(99);
        let a = Acoustics::default();
        let mut r = Reverb {
            early: Delay::new((0.3 * sr) as usize),
            taps: [Vec::new(), Vec::new()],
            lines: (0..8).map(|_| Delay::new(max)).collect(),
            lens: [0.0; 8],
            fb: [0.0; 8],
            damp: (0..8).map(|_| OnePole::new(8000.0, sr)).collect(),
            diff: [0.0031, 0.0047, 0.0071, 0.0109].iter().map(|s| Diffuser::new((s * sr) as usize, 0.62)).collect(),
            drift: [Drift::new(rng.fork()), Drift::new(rng.fork())],
            cur: a,
            target: a,
            sr,
            rng,
        };
        r.configure(true);
        r
    }

    fn configure(&mut self, taps: bool) {
        let a = self.cur;
        let scale = (a.size / 8.0).clamp(0.12, 3.5).powf(0.7);
        for i in 0..8 {
            self.lens[i] = (FDN_MS[i] * scale * 0.001 * self.sr).clamp(40.0, self.lines[i].len() as f32 - 8.0);
            self.fb[i] = 10f32.powf(-3.0 * self.lens[i] / (a.decay.max(0.05) * self.sr));
            self.damp[i].set(13000.0 * (1.0 - a.damping * 0.85), self.sr);
        }
        if taps {
            for (c, side) in self.taps.iter_mut().enumerate() {
                side.clear();
                for i in 0..10 {
                    let path = a.size * (0.3 + self.rng.f() * (0.3 + i as f32 * 0.2));
                    let d = (path / 343.0 * self.sr).clamp(8.0, self.early.len() as f32 - 8.0);
                    let g = (1.0 / (1.0 + path * 0.25)) * if (i + c) % 2 == 0 { 1.0 } else { -0.85 };
                    side.push((d, g));
                }
            }
        }
    }

    fn set(&mut self, a: Acoustics) {
        self.target = a;
    }

    /// Mono-ish input (stereo send), adds the wet signal into `out`.
    fn run(&mut self, input: &[[f32; 2]], out: &mut [[f32; 2]]) {
        // Glide towards the target space (~0.5 s), re-tapping once it changed a lot.
        if self.cur != self.target {
            let big = (self.cur.size - self.target.size).abs() > self.cur.size * 0.2;
            self.cur = self.cur.lerp(&self.target, 0.03);
            if (self.cur.size - self.target.size).abs() < 0.01 && (self.cur.decay - self.target.decay).abs() < 0.01 {
                self.cur = self.target;
            }
            self.configure(big || self.cur == self.target);
        }
        let wet = db(self.cur.wet);
        let early = self.cur.early;
        let dt = 1.0 / self.sr;
        for (i, s) in input.iter().enumerate() {
            let x = (s[0] + s[1]) * 0.5;
            self.early.push(x);
            let mut e = [0.0f32; 2];
            for (c, side) in self.taps.iter().enumerate() {
                for &(d, g) in side {
                    e[c] += self.early.read(d) * g;
                }
            }
            // Diffuse the input, then the network.
            let mut d = x;
            for f in &mut self.diff {
                d = f.run(d);
            }
            let m0 = self.drift[0].next(0.6, dt) * 0.0006 * self.sr;
            let m1 = self.drift[1].next(0.45, dt) * 0.0005 * self.sr;
            let mut v = [0.0f32; 8];
            for k in 0..8 {
                let len = self.lens[k] + if k == 1 { m0 } else if k == 6 { m1 } else { 0.0 };
                v[k] = self.damp[k].lp(self.lines[k].read(len)) * self.fb[k];
            }
            // Hadamard 8.
            let mut h = v;
            let mut step = 1;
            while step < 8 {
                for j in (0..8).step_by(step * 2) {
                    for k in j..j + step {
                        let (a, b) = (h[k], h[k + step]);
                        h[k] = a + b;
                        h[k + step] = a - b;
                    }
                }
                step *= 2;
            }
            let norm = 0.353_553_4;
            for k in 0..8 {
                let sign = if k % 2 == 0 { 1.0 } else { -1.0 };
                self.lines[k].push(h[k] * norm + d * sign * 0.5);
            }
            let l = v[0] + v[2] + v[4] + v[6];
            let r = v[1] + v[3] + v[5] + v[7];
            out[i][0] += (l * 0.5 + e[0] * early) * wet;
            out[i][1] += (r * 0.5 + e[1] * early) * wet;
        }
    }
}

/// Messages from the game to the mixer.
pub enum Cmd {
    Play(Box<Voice>),
    Param(VoiceId, String, f32),
    Place(VoiceId, Vec3),
    Occlude(VoiceId, f32),
    Gain(VoiceId, f32),
    Stop(VoiceId, f32),
    StopAll(f32),
    Listener(Listener),
    Acoustics(Acoustics),
    BusGain(usize, f32),
    BusCutoff(usize, f32),
    BusDuck(usize, usize, f32),
    MasterGain(f32),
}

/// What the mixer reports back.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub finished: Vec<VoiceId>,
    pub voices: usize,
    /// Master peak and RMS (dB) of the last callback.
    pub peak: f32,
    pub rms: f32,
    /// Bus levels (dB) in `BUSES` order.
    pub buses: Vec<f32>,
    /// Limiter gain reduction (dB).
    pub limiting: f32,
    /// Share of real time spent mixing (0..1).
    pub load: f32,
}

pub struct Mixer {
    pub sr: f32,
    pub voices: Vec<Voice>,
    pub buses: Vec<Bus>,
    pub listener: Listener,
    reverb: Reverb,
    send: Vec<[f32; 2]>,
    master: Vec<[f32; 2]>,
    pub master_gain: f32,
    lim_env: f32,
    lim_delay: [Delay; 2],
    finished: Vec<VoiceId>,
    pub status: Option<Arc<Mutex<Status>>>,
    peak: f32,
    rms: f32,
    lim_min: f32,
    pub max_voices: usize,
}

impl Mixer {
    pub fn new(sr: f32) -> Mixer {
        Mixer {
            sr,
            voices: Vec::new(),
            buses: BUSES.iter().map(|n| Bus::new(n, sr)).collect(),
            listener: Listener::default(),
            reverb: Reverb::new(sr),
            send: vec![[0.0; 2]; BLOCK],
            master: vec![[0.0; 2]; BLOCK],
            master_gain: 1.0,
            lim_env: 0.0,
            lim_delay: [Delay::new(256), Delay::new(256)],
            finished: Vec::new(),
            status: None,
            peak: -120.0,
            rms: -120.0,
            lim_min: 1.0,
            max_voices: 128,
        }
    }

    pub fn bus_index(name: &str) -> Option<usize> {
        BUSES.iter().position(|b| *b == name)
    }

    pub fn handle(&mut self, c: Cmd) {
        match c {
            Cmd::Play(v) => {
                if self.voices.len() >= self.max_voices {
                    // Steal the oldest finite voice.
                    if let Some(i) = self.voices.iter().enumerate().filter(|(_, v)| v.length.is_some() || v.layers.len() < 8).max_by(|a, b| a.1.t.total_cmp(&b.1.t)).map(|(i, _)| i) {
                        let old = self.voices.swap_remove(i);
                        self.finished.push(old.id);
                    }
                }
                self.voices.push(*v);
            }
            Cmd::Param(id, name, x) => {
                if let Some(v) = self.voices.iter_mut().find(|v| v.id == id) {
                    v.set_param(&name, x);
                }
            }
            Cmd::Place(id, p) => {
                if let Some(v) = self.voices.iter_mut().find(|v| v.id == id) {
                    v.pos = Some(p);
                }
            }
            Cmd::Occlude(id, o) => {
                if let Some(v) = self.voices.iter_mut().find(|v| v.id == id) {
                    v.occl.1 = o;
                }
            }
            Cmd::Gain(id, g) => {
                if let Some(v) = self.voices.iter_mut().find(|v| v.id == id) {
                    v.trim = g;
                }
            }
            Cmd::Stop(id, fade) => {
                if let Some(v) = self.voices.iter_mut().find(|v| v.id == id) {
                    if v.stop.is_none() {
                        v.stop = Some((v.t, fade));
                    }
                }
            }
            Cmd::StopAll(fade) => {
                for v in &mut self.voices {
                    if v.stop.is_none() {
                        v.stop = Some((v.t, fade));
                    }
                }
            }
            Cmd::Listener(l) => self.listener = l,
            Cmd::Acoustics(a) => self.reverb.set(a),
            Cmd::BusGain(b, g) => {
                if let Some(b) = self.buses.get_mut(b) {
                    b.gain = g;
                }
            }
            Cmd::BusCutoff(b, f) => {
                if let Some(b) = self.buses.get_mut(b) {
                    b.cutoff = f;
                }
            }
            Cmd::BusDuck(from, to, amount) => {
                if let Some(b) = self.buses.get_mut(from) {
                    b.ducks.retain(|d| d.0 != to);
                    if amount != 0.0 {
                        b.ducks.push((to, amount));
                    }
                }
            }
            Cmd::MasterGain(g) => self.master_gain = g,
        }
    }

    /// Spatial gains, air low-pass cutoff and reverb send for a voice.
    fn place(&self, v: &Voice) -> ([f32; 2], f32, f32) {
        let Some(p) = v.pos else { return ([1.0, 1.0], 20000.0, v.reverb) };
        let rel = p - self.listener.pos;
        let d = rel.length();
        let dir = if d > 1e-3 { rel / d } else { self.listener.forward };
        let s = &v.spatial;
        let mut g = if d <= s.near { 1.0 } else { (s.near / d).powf(s.rolloff) };
        g *= ((s.far - d) / (s.far * 0.25).max(1.0)).clamp(0.0, 1.0);
        let pan = dir.dot(self.listener.right) * 0.85 * (d / (d + 0.5));
        let front = dir.dot(self.listener.forward);
        let mut cutoff = 20000.0 / (1.0 + d / 45.0);
        cutoff *= 0.6 + 0.4 * (front * 0.5 + 0.5);
        let o = v.occl.0;
        cutoff *= 1.0 - 0.88 * o;
        g *= db(-9.0 * o);
        let send = v.reverb * (if d <= s.near { 1.0 } else { (s.near / d).powf(s.rolloff * 0.45) }) * (1.0 + o);
        ([g * (1.0 - pan).sqrt(), g * (1.0 + pan).sqrt()], cutoff.max(200.0), send)
    }

    /// Mixes the next `out.len()` frames.
    pub fn render(&mut self, out: &mut [[f32; 2]]) {
        let start = std::time::Instant::now();
        let mut peak = 0.0f32;
        let mut sq = 0.0f32;
        let mut lim_min = 1.0f32;
        let mut bus_sq = vec![0.0f32; self.buses.len()];
        for chunk in out.chunks_mut(BLOCK) {
            let n = chunk.len();
            for b in &mut self.buses {
                b.buf[..n].fill([0.0; 2]);
            }
            self.send[..n].fill([0.0; 2]);
            let sr = self.sr;
            for vi in 0..self.voices.len() {
                let (g, cutoff, send) = self.place(&self.voices[vi]);
                let v = &mut self.voices[vi];
                v.occl.0 += (v.occl.1 - v.occl.0) * 0.05;
                for a in &mut v.air {
                    a.set(cutoff, sr);
                }
                let (g0, s0) = (v.g, v.send);
                v.g = g;
                v.send = send;
                let bus = v.bus.min(self.buses.len() - 1);
                let bus_gain = self.buses[bus].g;
                v.render(n, sr);
                let dry = std::mem::take(&mut v.buf);
                let filt = cutoff < 19000.0;
                for (i, s) in dry[..n].iter().enumerate() {
                    let k = i as f32 / n as f32;
                    let (mut l, mut r) = (s[0], s[1]);
                    if v.pos.is_some() {
                        // Mono centre panned, a little of the original width kept.
                        let mid = (l + r) * 0.5;
                        let side = (l - r) * 0.25;
                        l = mid + side;
                        r = mid - side;
                    }
                    if filt {
                        l = v.air[0].lp(l);
                        r = v.air[1].lp(r);
                    }
                    let gl = g0[0] + (g[0] - g0[0]) * k;
                    let gr = g0[1] + (g[1] - g0[1]) * k;
                    let sd = (s0 + (send - s0) * k) * bus_gain;
                    self.buses[bus].buf[i][0] += l * gl;
                    self.buses[bus].buf[i][1] += r * gr;
                    self.send[i][0] += l * sd * (gl + gr) * 0.5;
                    self.send[i][1] += r * sd * (gl + gr) * 0.5;
                }
                v.buf = dry;
            }
            // Finished voices.
            let mut i = 0;
            while i < self.voices.len() {
                if self.voices[i].done {
                    let v = self.voices.swap_remove(i);
                    self.finished.push(v.id);
                } else {
                    i += 1;
                }
            }
            // Ducking from bus levels of the previous block.
            let mut duck = vec![0.0f32; self.buses.len()];
            for b in &self.buses {
                let k = ((b.level + 42.0) / 24.0).clamp(0.0, 1.0);
                for &(to, amt) in &b.ducks {
                    if to < duck.len() {
                        duck[to] = duck[to].min(-amt.abs() * k);
                    }
                }
            }
            // Buses into master.
            self.master[..n].fill([0.0; 2]);
            for (bi, b) in self.buses.iter_mut().enumerate() {
                let target = db(b.gain + b.duck);
                let dk = if duck[bi] < b.duck { 0.25 } else { 0.02 };
                b.duck += (duck[bi] - b.duck) * dk;
                let g0 = b.g;
                b.g += (target - b.g) * 0.15;
                for lp in &mut b.lp {
                    lp.set(b.cutoff, sr);
                }
                let filt = b.cutoff < 19000.0;
                let mut s2 = 0.0;
                for i in 0..n {
                    let g = g0 + (b.g - g0) * (i as f32 / n as f32);
                    let (mut l, mut r) = (b.buf[i][0], b.buf[i][1]);
                    s2 += l * l + r * r;
                    if filt {
                        l = b.lp[0].lp(l);
                        r = b.lp[1].lp(r);
                    }
                    self.master[i][0] += l * g;
                    self.master[i][1] += r * g;
                }
                let lvl = to_db((s2 / (2.0 * n as f32)).sqrt());
                b.level = if lvl > b.level { lvl } else { b.level + (lvl - b.level) * 0.05 };
                bus_sq[bi] += s2;
            }
            self.reverb.run(&self.send[..n], &mut self.master[..n]);
            // Master: gain, 1.3 ms look-ahead limiter at -1 dBFS, soft safety clip.
            let ceiling = db(-1.0);
            let look = (0.0013 * sr) as usize;
            let rel = 1.0 - (-1.0 / (0.15 * sr)).exp();
            for i in 0..n {
                let (l, r) = (self.master[i][0] * self.master_gain, self.master[i][1] * self.master_gain);
                self.lim_delay[0].push(l);
                self.lim_delay[1].push(r);
                let x = l.abs().max(r.abs());
                self.lim_env = if x > self.lim_env { x } else { self.lim_env + (x - self.lim_env) * rel };
                let g = if self.lim_env > ceiling { ceiling / self.lim_env } else { 1.0 };
                lim_min = lim_min.min(g);
                let (l, r) = (self.lim_delay[0].tap(look) * g, self.lim_delay[1].tap(look) * g);
                let clip = |x: f32| if x.abs() < 0.95 { x } else { x.signum() * (0.95 + 0.05 * ((x.abs() - 0.95) / 0.05).tanh()) };
                chunk[i] = [clip(l), clip(r)];
                peak = peak.max(chunk[i][0].abs()).max(chunk[i][1].abs());
                sq += chunk[i][0] * chunk[i][0] + chunk[i][1] * chunk[i][1];
            }
        }
        let frames = out.len().max(1) as f32;
        self.peak = to_db(peak);
        self.rms = to_db((sq / (2.0 * frames)).sqrt());
        self.lim_min = lim_min;
        if let Some(st) = &self.status {
            if let Ok(mut s) = st.try_lock() {
                s.finished.append(&mut self.finished);
                s.voices = self.voices.len();
                s.peak = self.peak;
                s.rms = self.rms;
                s.buses = bus_sq.iter().map(|q| to_db((q / (2.0 * frames)).sqrt())).collect();
                s.limiting = to_db(lim_min);
                let real = frames / self.sr;
                s.load = s.load * 0.9 + 0.1 * (start.elapsed().as_secs_f32() / real);
            }
        }
    }

    /// Voices that ended since the last call (when there is no shared status).
    pub fn take_finished(&mut self) -> Vec<VoiceId> {
        std::mem::take(&mut self.finished)
    }
}
