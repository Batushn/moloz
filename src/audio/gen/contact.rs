//! Things touching things: many small pieces colliding (`scatter`), surfaces rubbing
//! (`friction`: scrape, creak, squeak) and wheels rolling (`roll`). All of them drive the
//! modes of real objects (`modal::material`) with physically shaped excitations, so a
//! gravel step, a door hinge and a cart sound like the materials they are made of.

use super::super::dsp::{Drift, Mode, Noise, OnePole, Rng, Svf};
use super::super::patch::{Build, Cx, Gen, Num, Spec};
use super::modal::{self, Material};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;

/// Reads `material` as one name or a list; for scatter every piece picks from the list.
fn materials(spec: &Spec, default: &str) -> Result<Vec<(String, Material)>> {
    let names: Vec<String> = match spec.get("material") {
        None => vec![default.to_string()],
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) if !a.is_empty() => a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| anyhow!("{}: material names are text", spec.what))).collect::<Result<_>>()?,
        Some(v) => bail!("{}: material wants a name or a list of names, got {v}", spec.what),
    };
    names
        .into_iter()
        .map(|n| {
            if n == "water" {
                // Bubbles: handled by scatter; the table entry only sets the noise colour.
                Ok((n, modal::material("rubber").expect("rubber")))
            } else {
                let m = modal::material(&n).ok_or_else(|| anyhow!("{}: unknown material '{n}' ({}, and water for scatter)", spec.what, modal::MATERIALS))?;
                Ok((n, m))
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// scatter

pub const SCATTER_DOC: &str = "Many small pieces colliding (PhISEM-like): gravel and snow crunch, debris, glass shards, coins, rattles, pouring, splashes. material: a name or a list (each piece picks one; \"water\" makes bubbles instead of hard pieces). size: piece size as in impact (sets the pitch: material f1/size; 0.06..0.2 gives the 2..8 kHz clicks of pebbles and shards; much smaller pieces ring above hearing and only make contact noise — right for grit and dust), size_spread: ratio between the biggest and smallest piece (default 3). Burst: count pieces over spread seconds, shape decay (front-loaded, default), even, or swell. Continuous: rate pieces per second (may be \"$param\"; ends only when stopped). force: 0..1 strength (may be \"$param\"). dynamics: 0..1 how unequal the pieces are (many soft, few loud). hardness 0..1, ring (× ring time), noise (× contact noise), modes per piece (default 3), pool: most pieces sounding at once (default 24), shape_of: mode shape of pieces (default block). surface: material the pieces land on (every piece also thumps it: rubble on concrete, coins on a wooden table), surface_size (m, default 1.5), surface_gain (default 0.5).";

struct Piece {
    modes: [Mode; 4],
    n: usize,
    pan: f32,
    life: f32,
    /// Bubble: (current freq, rise per second, T60) — retuned each block.
    bubble: Option<(f32, f32, f32)>,
}

pub struct Scatter {
    mats: Vec<(String, Material)>,
    ratios: Vec<f32>,
    size: Num,
    size_spread: f32,
    force: Num,
    hardness: f32,
    ring: f32,
    noise_amt: f32,
    nmodes: usize,
    dynamics: f32,
    rate: Option<Num>,
    /// Burst: (time, amplitude) sorted by time.
    times: Vec<(f32, f32)>,
    next: usize,
    next_t: f32,
    pool: Vec<Piece>,
    max: usize,
    rng: Rng,
    noise: Noise,
    nfilt: [Svf; 2],
    nenv: [f32; 2],
    ndecay: f32,
    t: f32,
    sr: f32,
    pitch: f32,
    /// What the pieces land on: one shared bank every piece strikes (the thud of rubble
    /// on a floor, coins on a table).
    surface: Vec<(Mode, f32)>,
    surface_amt: f32,
}

impl Scatter {
    fn spawn(&mut self, amp: f32, size: f32, pitch: f32) {
        if amp <= 1e-5 {
            return;
        }
        // Bigger pieces push the surface harder.
        let push = amp * self.surface_amt * (size / 0.01).sqrt().min(4.0) * (0.5 + self.rng.f());
        for (m, g) in &mut self.surface {
            m.strike(push * *g, 0.0);
        }
        let rng = &mut self.rng;
        let (name, mat) = &self.mats[rng.below(self.mats.len())];
        let s = size * self.size_spread.powf(rng.bi() * 0.5);
        let pan = rng.bi() * 0.7;
        let sr = self.sr;
        let mut p = Piece { modes: Default::default(), n: 0, pan, life: 0.0, bubble: None };
        if name == "water" {
            // A bubble: radius ~ size/2, Minnaert frequency 3.26/r Hz, rising as it nears
            // the surface; damping after van den Doel.
            let r = (s * 0.5).clamp(0.0004, 0.02);
            let f = (3.26 / r * pitch).min(sr * 0.4);
            let delta = 0.043 * f + 0.0014 * f.powf(1.5);
            let t60 = (6.9 / delta).clamp(0.01, 0.5) * self.ring;
            let a = amp * (r / 0.003).powf(0.6).min(2.0);
            let mut m = Mode::new(f, t60, 1.0, sr);
            m.strike(a * 0.6, 0.0);
            p.modes[0] = m;
            p.n = 1;
            p.life = t60 * 1.2;
            p.bubble = Some((f, f * 0.1 * delta * (0.5 + rng.f()), t60));
        } else {
            let f0 = mat.f1 / s.max(0.002) * pitch;
            let mut sum = 0.0;
            let mut gains = [0.0f32; 4];
            let mut n = 0;
            for k in 0..self.nmodes.min(4) {
                let r = self.ratios.get(k).copied().unwrap_or(1.0 + k as f32 * 1.7) * (1.0 + rng.bi() * 0.06);
                let f = f0 * r;
                if f > sr * 0.45 {
                    break;
                }
                let t60 = (mat.ring * self.ring / (1.0 + f / mat.fdamp)).clamp(0.003, 3.0);
                // Soft contacts barely reach the higher modes.
                let g = r.powf(-mat.tilt * 0.5 - (1.0 - self.hardness) * 0.8) * (0.4 + rng.f() * 0.6);
                gains[k] = g;
                sum += g;
                p.modes[k] = Mode::new(f, t60, 1.0, sr);
                p.life = p.life.max(t60 * 1.1);
                n += 1;
            }
            // Pieces too small to ring within hearing: only their click.
            for k in 0..n {
                p.modes[k].strike(amp * gains[k] / sum.max(1e-3), 0.0);
            }
            p.n = n;
        }
        // Contact noise of this piece.
        let na = amp * mat.noise.0 * self.noise_amt * 0.5;
        self.nenv[0] += na * (1.0 - pan * 0.5);
        self.nenv[1] += na * (1.0 + pan * 0.5);
        if p.n == 0 {
            return;
        }
        if self.pool.len() < self.max {
            self.pool.push(p);
        } else {
            // Replace the piece that is furthest through its life.
            let i = self.pool.iter().enumerate().max_by(|a, b| a.1.life.total_cmp(&b.1.life).reverse()).map(|x| x.0).unwrap_or(0);
            self.pool[i] = p;
        }
    }
}

impl Gen for Scatter {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let dt = 1.0 / self.sr;
        let force = cx.get(&self.force).max(0.0);
        let size = cx.get(&self.size).max(0.0005);
        self.pitch = cx.pitch;
        // Bubbles glide upwards.
        let blk = out.len() as f32 * dt;
        for p in &mut self.pool {
            if let Some((f, rise, t60)) = &mut p.bubble {
                *f += *rise * blk;
                p.modes[0].tune(*f, *t60, self.sr);
            }
        }
        let rate = self.rate.as_ref().map(|r| cx.get(r).max(0.0));
        let ndk = (-dt / self.ndecay).exp();
        for frame in out.iter_mut() {
            // New pieces.
            if let Some(rate) = rate {
                if rate < 1e-3 {
                    self.next_t = self.t + 0.02;
                } else {
                    while self.next_t <= self.t {
                        let u = self.rng.f();
                        let amp = force * u.powf(1.0 + self.dynamics * 3.0);
                        self.spawn(amp, size, self.pitch);
                        self.next_t += self.rng.exp_interval(rate);
                    }
                }
            } else {
                while self.next < self.times.len() && self.times[self.next].0 <= self.t {
                    let a = self.times[self.next].1 * force;
                    self.next += 1;
                    self.spawn(a, size, self.pitch);
                }
            }
            let (mut l, mut r) = (0.0, 0.0);
            for p in &mut self.pool {
                let mut y = 0.0;
                for m in &mut p.modes[..p.n] {
                    y += m.run(0.0);
                }
                l += y * (1.0 - p.pan);
                r += y * (1.0 + p.pan);
            }
            for (i, (m, _)) in self.surface.iter_mut().enumerate() {
                let y = m.run(0.0);
                if i % 2 == 0 {
                    l += y * 1.2;
                    r += y * 0.8;
                } else {
                    l += y * 0.8;
                    r += y * 1.2;
                }
            }
            if self.nenv[0] + self.nenv[1] > 1e-6 {
                let w = self.noise.white();
                let w2 = self.noise.white();
                l += self.nfilt[0].bp(w) * self.nenv[0];
                r += self.nfilt[1].bp(w * 0.6 + w2 * 0.4) * self.nenv[1];
                self.nenv[0] *= ndk;
                self.nenv[1] *= ndk;
            }
            frame[0] += l;
            frame[1] += r;
            self.t += dt;
        }
        for p in &mut self.pool {
            p.life -= blk;
        }
        self.pool.retain(|p| p.life > 0.0 || p.modes[..p.n].iter().any(|m| m.energy() > 1e-9));
        let surface = self.surface.iter().any(|(m, _)| m.energy() > 1e-10);
        self.rate.is_some() || self.next < self.times.len() || !self.pool.is_empty() || self.nenv[0] + self.nenv[1] > 1e-5 || surface
    }
}

pub fn scatter(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let mats = materials(spec, "stone")?;
    let rng = &mut b.rng;
    let size = spec.num("size", 0.01, rng)?;
    let size_spread = spec.f("size_spread", 3.0, rng)?.max(1.0);
    let force = spec.num("force", 0.8, rng)?;
    let hardness = spec.f("hardness", 0.6, rng)?.clamp(0.0, 1.0);
    let ring = spec.f("ring", 1.0, rng)?.max(0.01);
    let noise_amt = spec.f("noise", 1.0, rng)?.max(0.0);
    let nmodes = (spec.f("modes", 3.0, rng)? as usize).clamp(1, 4);
    let dynamics = spec.f("dynamics", 0.5, rng)?.clamp(0.0, 1.0);
    let max = (spec.f("pool", 24.0, rng)? as usize).clamp(1, 96);
    let shape = spec.str("shape_of", "block")?;
    let rate = if spec.has("rate") { Some(spec.num("rate", 50.0, rng)?) } else { None };
    let count = spec.f("count", 20.0, rng)?.max(0.0) as usize;
    let spread = spec.f("spread", 0.2, rng)?.max(0.0);
    let bshape = spec.str("shape", "decay")?;
    let mut times = Vec::new();
    if rate.is_none() {
        for _ in 0..count {
            let u = rng.f();
            let t = match bshape.as_str() {
                "decay" => spread * (-(1.0 - u * (1.0 - (-4.0f32).exp())).ln() / 4.0),
                "even" => spread * u,
                "swell" => spread * u.sqrt(),
                s => bail!("{}: shape '{s}' (decay, even, swell)", spec.what),
            };
            let front = if bshape == "decay" { 1.0 - 0.7 * t / spread.max(1e-4) } else { 1.0 };
            let amp = front * rng.f().powf(1.0 + dynamics * 3.0);
            times.push((t, amp));
        }
        times.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    let ratios = modal::ratios(&shape, 4, rng)?;
    let m0 = mats[0].1;
    let mut surface = Vec::new();
    let surface_name = spec.str("surface", "")?;
    let surface_amt = spec.f("surface_gain", 0.5, rng)?.max(0.0);
    if !surface_name.is_empty() {
        let sm = modal::material(&surface_name).ok_or_else(|| anyhow!("{}: unknown surface '{surface_name}' ({})", spec.what, modal::MATERIALS))?;
        let ssize = spec.f("surface_size", 1.5, rng)?.max(0.05);
        let f0 = sm.f1 / ssize;
        let rs = modal::ratios(sm.shape, 8, rng)?;
        let mut sum = 0.0;
        for r in &rs {
            let f = f0 * r * (1.0 + rng.gauss() * sm.spread);
            if !(20.0..b.sr * 0.45).contains(&f) {
                continue;
            }
            let t60 = (sm.ring / (1.0 + f / sm.fdamp)).max(0.01);
            let g = r.powf(-sm.tilt * 0.5) * (0.5 + rng.f() * 0.5);
            sum += g;
            surface.push((Mode::new(f, t60, 1.0, b.sr), g));
        }
        for s in &mut surface {
            s.1 /= sum.max(1e-3);
        }
    }
    // Contact noise colour: brighter for harder contacts; bubbles splash around 1.5-4 kHz.
    let nf = if mats[0].0 == "water" { 2500.0 } else { m0.noise.1 } * (0.6 + hardness * 0.8) * (1.0 + rng.bi() * 0.1);
    let sr = b.sr;
    Ok(Box::new(Scatter {
        mats,
        ratios,
        size,
        size_spread,
        force,
        hardness,
        ring,
        noise_amt,
        nmodes,
        dynamics,
        rate,
        times,
        next: 0,
        next_t: 0.0,
        pool: Vec::with_capacity(max),
        max,
        noise: Noise::new(rng.fork()),
        rng: rng.fork(),
        nfilt: [Svf::new(nf, 0.8, sr), Svf::new(nf * 1.08, 0.8, sr)],
        nenv: [0.0; 2],
        ndecay: (m0.noise.2 * 0.35).max(0.0015),
        t: 0.0,
        sr,
        pitch: 1.0,
        surface,
        surface_amt,
    }))
}

// ---------------------------------------------------------------------------------------
// friction

pub const FRICTION_DOC: &str = "Surfaces rubbing, driving the modes of the object. kind: scrape (dragging, sliding: noise and surface bumps, brighter when faster), creak (stick-slip: a pulse train whose rate follows speed — hinges, ropes, floorboards, leather), squeak (fast near-periodic stick-slip — rubber on glass, dry metal). speed: 0..1 (may be \"$param\" or a curve; 0 = still and silent), pressure: 0..1 (louder, slower and harsher stick-slip). material, shape, size, modes, ring: the object that resonates (as in impact). roughness: 0..1 surface bumps (scrape). rate: [slow, fast] stick-slip pulses per second at speed 0..1 (creak default [12, 140], squeak [500, 1300]). jitter: 0..1 irregularity of the stick-slip. direct: 0..1 how much of the raw rubbing noise is heard besides the resonances.";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Scrape,
    Creak,
    Squeak,
}

pub struct Friction {
    kind: Kind,
    modes: Vec<Mode>,
    pans: Vec<f32>,
    base: Vec<(f32, f32)>,
    pitch: f32,
    speed: Num,
    pressure: Num,
    roughness: f32,
    rate: (f32, f32),
    jitter: f32,
    direct: f32,
    noise: Noise,
    lp: [OnePole; 2],
    hp: [OnePole; 2],
    drift: Drift,
    drift2: Drift,
    v: f32,
    p: f32,
    phase: f32,
    period: f32,
    pulse_amp: f32,
    pulse_left: f32,
    pulse_len: f32,
    t: f32,
    sr: f32,
    rng: Rng,
    norm: f32,
}

impl Gen for Friction {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        if (cx.pitch - self.pitch).abs() > 1e-4 {
            for (m, (f, d)) in self.modes.iter_mut().zip(&self.base) {
                m.tune(f * cx.pitch, *d, self.sr);
            }
            self.pitch = cx.pitch;
        }
        let dt = 1.0 / self.sr;
        let vt = cx.get(&self.speed).max(0.0);
        let pt = cx.get(&self.pressure).clamp(0.0, 1.5);
        let n = out.len() as f32;
        let k = 1.0 - (-n * dt / 0.02).exp();
        let (v0, p0) = (self.v, self.p);
        self.v += (vt - self.v) * k;
        self.p += (pt - self.p) * k;
        // Colour of the rubbing noise: brighter with speed.
        let cut = 250.0 + 5500.0 * self.v.min(1.5) * (0.4 + self.roughness);
        for f in &mut self.lp {
            f.set(cut, self.sr);
        }
        for (i, frame) in out.iter_mut().enumerate() {
            let a = i as f32 / n;
            let v = v0 + (self.v - v0) * a;
            let p = p0 + (self.p - p0) * a;
            let wob = self.drift.next(2.0, dt);
            let mut exc = 0.0;
            let mut dir = [0.0f32; 2];
            match self.kind {
                Kind::Scrape => {
                    let amp = p * v.powf(0.7);
                    let w = self.noise.white();
                    let w2 = self.noise.white();
                    let body = w * amp;
                    exc += body * 0.25;
                    // Surface bumps: impulses at a rate ∝ speed × roughness.
                    let rate = v * self.roughness * 260.0;
                    if self.rng.f() < rate * dt {
                        exc += amp * (0.6 + self.rng.f() * 1.8) * if self.rng.chance(0.5) { 1.0 } else { -1.0 };
                    }
                    // Amplitude flutter: real scrapes are uneven.
                    let flutter = 1.0 + 0.35 * wob * self.jitter.max(0.3);
                    dir[0] = self.lp[0].lp(self.hp[0].hp(w)) * amp * flutter;
                    dir[1] = self.lp[1].lp(self.hp[1].hp(w * 0.7 + w2 * 0.3)) * amp * flutter;
                }
                Kind::Creak | Kind::Squeak => {
                    if v > 0.015 && p > 0.01 {
                        let vn = v.min(1.5);
                        let mut rate = self.rate.0 + (self.rate.1 - self.rate.0) * vn.powf(0.8);
                        rate *= 1.25 - 0.5 * p.min(1.0);
                        rate *= 1.0 + wob * 0.12 * (0.3 + self.jitter) + self.drift2.next(0.4, dt) * 0.08;
                        self.phase += rate * dt;
                        if self.phase >= self.period {
                            self.phase -= self.period;
                            // The next stick lasts a little more or less.
                            // Faster sliding locks into a steadier rhythm (the creak turns into a groan).
                            let j = self.jitter * (1.2 - vn).clamp(0.15, 1.0);
                            self.period = (1.0 + self.rng.gauss() * 0.25 * j).clamp(0.4, 1.8);
                            // Slower slips release more stored energy.
                            let strength = p.min(1.0) * (0.35 + 0.65 * vn.min(1.0)) * (1.0 - self.jitter * 0.5 + self.rng.f() * self.jitter) * (0.7 + 0.3 * wob);
                            // A sometimes-missing slip at low speed: the halting creak.
                            if !(self.kind == Kind::Creak && vn < 0.25 && self.rng.chance(0.25 * self.jitter)) {
                                self.pulse_amp = strength;
                                self.pulse_len = if self.kind == Kind::Squeak { 0.00025 } else { 0.0005 + self.rng.f() * 0.0004 };
                                self.pulse_left = self.pulse_len;
                            }
                        }
                    }
                    if self.pulse_left > 0.0 {
                        // The slip: a sharp release and the rebound (one zero-mean cycle,
                        // so no DC builds up), a little noisy.
                        let w = self.noise.white();
                        let x = 1.0 - self.pulse_left / self.pulse_len;
                        exc += self.pulse_amp * ((std::f32::consts::TAU * x).sin() + w * 0.3);
                        dir[0] += self.pulse_amp * w * 0.4;
                        dir[1] -= self.pulse_amp * w * 0.4;
                        self.pulse_left -= dt;
                    }
                    // Between slips the surfaces still hiss a little.
                    let h = self.noise.white() * p * v.min(1.0) * 0.04;
                    dir[0] += self.lp[0].lp(h);
                    dir[1] += self.lp[1].lp(h);
                }
            }
            let (mut l, mut r) = (0.0, 0.0);
            for (m, pn) in self.modes.iter_mut().zip(&self.pans) {
                let y = m.run(exc);
                l += y * (1.0 - pn);
                r += y * (1.0 + pn);
            }
            frame[0] += l * self.norm + dir[0] * self.direct;
            frame[1] += r * self.norm + dir[1] * self.direct;
            self.t += dt;
        }
        true
    }
}

fn object_modes(spec: &Spec, b: &mut Build, default_mat: &str, ring_default: f32, default_size: f32) -> Result<(Vec<Mode>, Vec<f32>, Vec<(f32, f32)>)> {
    let rng = &mut b.rng;
    let mname = spec.choice("material", default_mat, rng)?;
    let mat = modal::material(&mname).ok_or_else(|| anyhow!("{}: unknown material '{mname}' ({})", spec.what, modal::MATERIALS))?;
    let shape = spec.choice("shape", mat.shape, rng)?;
    let size = spec.f("size", default_size, rng)?.max(0.005);
    let freq = spec.f("freq", mat.f1 / size, rng)?;
    let ring = spec.f("ring", ring_default, rng)?.max(0.0);
    let n = spec.f("modes", (mat.modes as f32 * 0.6).max(4.0), rng)? as usize;
    let ratios = modal::ratios(&shape, n.max(1), rng)?;
    let sr = b.sr;
    let (mut modes, mut pans, mut base) = (Vec::new(), Vec::new(), Vec::new());
    let mut sum = 0.0;
    for r in ratios {
        let f = freq * r * (1.0 + rng.gauss() * mat.spread);
        if !(20.0..sr * 0.45).contains(&f) {
            continue;
        }
        let t60 = (mat.ring * ring / (1.0 + f / mat.fdamp)).max(0.004);
        let g = r.powf(-mat.tilt * 0.5) * (0.4 + rng.f() * 0.6);
        sum += g;
        modes.push(Mode::new(f, t60, g, sr));
        pans.push(rng.bi() * 0.35);
        base.push((f, t60));
    }
    for m in &mut modes {
        m.gain /= sum.max(1e-3).sqrt();
    }
    Ok((modes, pans, base))
}

fn range(spec: &Spec, key: &str, default: (f32, f32)) -> Result<(f32, f32)> {
    match spec.get(key) {
        None => Ok(default),
        Some(Value::Array(a)) if a.len() == 2 => Ok((a[0].as_f64().unwrap_or(0.0) as f32, a[1].as_f64().unwrap_or(0.0) as f32)),
        Some(v) => bail!("{}: '{key}' wants [low, high], got {v}", spec.what),
    }
}

pub fn friction(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let kind = match spec.str("kind", "scrape")?.as_str() {
        "scrape" | "slide" => Kind::Scrape,
        "creak" => Kind::Creak,
        "squeak" => Kind::Squeak,
        k => bail!("{}: kind '{k}' (scrape, creak, squeak)", spec.what),
    };
    let (dm, ring) = match kind {
        Kind::Scrape => ("wood", 0.6),
        Kind::Creak => ("wood", 1.0),
        Kind::Squeak => ("metal", 0.4),
    };
    let (modes, pans, base) = object_modes(spec, b, dm, ring, if kind == Kind::Squeak { 0.15 } else { 0.8 })?;
    let rng = &mut b.rng;
    let speed = spec.num("speed", 0.5, rng)?;
    let pressure = spec.num("pressure", 0.6, rng)?;
    let roughness = spec.f("roughness", 0.5, rng)?.clamp(0.0, 1.0);
    let rate = range(spec, "rate", if kind == Kind::Squeak { (500.0, 1300.0) } else { (18.0, 220.0) })?;
    let jitter = spec.f("jitter", if kind == Kind::Squeak { 0.15 } else { 0.6 }, rng)?.clamp(0.0, 1.0);
    let direct = spec.f("direct", if kind == Kind::Scrape { 0.5 } else { 0.25 }, rng)?.max(0.0);
    let sr = b.sr;
    let norm = match kind {
        Kind::Scrape => 0.6,
        Kind::Creak => 0.12,
        Kind::Squeak => 0.06,
    };
    Ok(Box::new(Friction {
        kind,
        modes,
        pans,
        base,
        pitch: 1.0,
        speed,
        pressure,
        roughness,
        rate,
        jitter,
        direct,
        noise: Noise::new(rng.fork()),
        lp: [OnePole::new(2000.0, sr), OnePole::new(2000.0, sr)],
        hp: [OnePole::new(120.0, sr), OnePole::new(120.0, sr)],
        drift: Drift::new(rng.fork()),
        drift2: Drift::new(rng.fork()),
        v: 0.0,
        p: 0.0,
        phase: rng.f(),
        period: 1.0,
        pulse_amp: 0.0,
        pulse_left: 0.0,
        pulse_len: 0.0005,
        t: 0.0,
        sr,
        rng: rng.fork(),
        norm,
    }))
}

// ---------------------------------------------------------------------------------------
// roll

pub const ROLL_DOC: &str = "Something rolling: wheels, carts, balls, barrels. speed: 0..1 (× top_speed m/s; may be \"$speed\"). top_speed: m/s at speed 1 (default 2). radius: wheel radius (m; sets the once-per-turn thump). flat: 0..1 a flat spot or seam on the wheel (thump each turn). roughness: 0..1 bumps of the ground. rumble: 0..1 low rolling noise (hard wheels on concrete). rattle: 0..1 loose parts knocking (metal carts, trolleys). material, shape, size, modes, ring: the body that carries it all (as in impact; default a metal cart).";

struct Rattle {
    modes: [Mode; 3],
    pan: f32,
}

pub struct Roll {
    modes: Vec<Mode>,
    pans: Vec<f32>,
    speed: Num,
    top: f32,
    radius: f32,
    flat: f32,
    roughness: f32,
    rumble: f32,
    rattle: f32,
    rattles: Vec<Rattle>,
    rattle_next: usize,
    noise: Noise,
    rlp: [OnePole; 2],
    rhp: [OnePole; 2],
    v: f32,
    phase: f32,
    t: f32,
    sr: f32,
    rng: Rng,
    norm: f32,
}

impl Gen for Roll {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let dt = 1.0 / self.sr;
        let vt = cx.get(&self.speed).max(0.0);
        let n = out.len() as f32;
        let v0 = self.v;
        self.v += (vt - self.v) * (1.0 - (-n * dt / 0.05).exp());
        let cut = 150.0 + 1200.0 * self.v.min(1.5) * (0.5 + self.roughness);
        for f in &mut self.rlp {
            f.set(cut, self.sr);
        }
        for (i, frame) in out.iter_mut().enumerate() {
            let v = v0 + (self.v - v0) * (i as f32 / n);
            let ms = v * self.top;
            let mut exc = 0.0;
            // Once per turn: the flat spot.
            self.phase += ms / (std::f32::consts::TAU * self.radius) * dt;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
                exc += self.flat * v.sqrt() * (0.8 + self.rng.f() * 0.4) * 2.0;
            }
            // Ground bumps: ~25 per metre on rough ground.
            if self.rng.f() < ms * 25.0 * self.roughness * dt {
                exc += v.sqrt() * self.rng.f().powf(2.0) * 2.5 * if self.rng.chance(0.5) { 1.0 } else { -1.0 };
            }
            // Loose parts.
            if !self.rattles.is_empty() && self.rng.f() < self.rattle * ms * 6.0 * dt {
                let i = self.rattle_next % self.rattles.len();
                self.rattle_next += 1;
                let a = v.sqrt() * (0.3 + self.rng.f() * 0.7) * self.rattle * 0.5;
                for m in &mut self.rattles[i].modes {
                    m.strike(a, 0.0);
                }
            }
            // Rolling noise: pink, band-limited between ~40 Hz and a speed-dependent top.
            let w = self.noise.pink();
            let w2 = self.noise.pink();
            let a = self.rlp[0].lp(w);
            let b = self.rlp[1].lp(w * 0.6 + w2 * 0.4);
            let rum = [self.rhp[0].hp(a), self.rhp[1].hp(b)];
            let ramp = self.rumble * v.min(1.5).powf(0.8) * 0.6;
            // The body hears the rumble only faintly; it rings at bumps and seams.
            exc += rum[0] * ramp * 0.04;
            let (mut l, mut r) = (rum[0] * ramp, rum[1] * ramp);
            for (m, p) in self.modes.iter_mut().zip(&self.pans) {
                let y = m.run(exc) * self.norm;
                l += y * (1.0 - p);
                r += y * (1.0 + p);
            }
            for rt in &mut self.rattles {
                let mut y = 0.0;
                for m in &mut rt.modes {
                    y += m.run(0.0);
                }
                l += y * (1.0 - rt.pan);
                r += y * (1.0 + rt.pan);
            }
            frame[0] += l;
            frame[1] += r;
            self.t += dt;
        }
        true
    }
}

pub fn roll(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let (modes, pans, _) = object_modes(spec, b, "metal", 0.35, 0.7)?;
    let rng = &mut b.rng;
    let speed = spec.num("speed", 0.5, rng)?;
    let top = spec.f("top_speed", 2.0, rng)?.max(0.01);
    let radius = spec.f("radius", 0.06, rng)?.max(0.005);
    let flat = spec.f("flat", 0.3, rng)?.max(0.0);
    let roughness = spec.f("roughness", 0.5, rng)?.clamp(0.0, 1.0);
    let rumble = spec.f("rumble", 0.5, rng)?.max(0.0);
    let rattle = spec.f("rattle", 0.4, rng)?.max(0.0);
    let sr = b.sr;
    let rattles = (0..5)
        .map(|_| {
            let f0 = 1200.0 * (1.0 + rng.f() * 3.0);
            let mk = |r: f32, rng: &mut Rng| Mode::new(f0 * r * (1.0 + rng.bi() * 0.03), 0.04 + rng.f() * 0.12, 1.0 / (r * 1.5), sr);
            Rattle { modes: [mk(1.0, rng), mk(2.32, rng), mk(4.1, rng)], pan: rng.bi() * 0.6 }
        })
        .collect();
    Ok(Box::new(Roll { modes, pans, speed, top, radius, flat, roughness, rumble, rattle, rattles, rattle_next: 0, noise: Noise::new(rng.fork()), rlp: [OnePole::new(200.0, sr), OnePole::new(200.0, sr)], rhp: [OnePole::new(45.0, sr), OnePole::new(45.0, sr)], v: 0.0, phase: rng.f(), t: 0.0, sr, rng: rng.fork(), norm: 0.5 }))
}

#[cfg(test)]
mod tests {
    use super::super::super::dsp::Rng;
    use super::super::super::library::Library;
    use super::super::super::patch::{Build, Cx, Params, Spec, BLOCK};

    fn run(json: &str, seconds: f32) -> (f32, bool) {
        let lib = Library::new(48000.0);
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let spec = Spec::new(&v, "test").unwrap();
        let mut b = Build { sr: 48000.0, rng: Rng::new(3), lib: &lib, dir: ".".into(), depth: 0 };
        let kind = spec.str("type", "").unwrap();
        let mut g = super::super::build(&kind, &spec, &mut b).unwrap();
        spec.finish().unwrap();
        let params = Params { list: vec![("speed".into(), 0.7)] };
        let mut peak = 0.0f32;
        let mut alive = true;
        let mut t = 0.0;
        while t < seconds && alive {
            let mut buf = [[0.0f32; 2]; BLOCK];
            alive = g.render(&mut buf, &Cx { sr: 48000.0, t, params: &params, pitch: 1.0 });
            for s in buf {
                assert!(s[0].is_finite() && s[1].is_finite());
                peak = peak.max(s[0].abs()).max(s[1].abs());
            }
            t += BLOCK as f32 / 48000.0;
        }
        (peak, alive)
    }

    #[test]
    fn scatter_burst_sounds_and_ends() {
        let (peak, alive) = run(r#"{"type": "scatter", "material": ["stone", "water"], "size": 0.08, "count": 30, "spread": 0.2, "surface": "concrete"}"#, 5.0);
        assert!(peak > 1e-3, "{peak}");
        assert!(!alive);
    }

    #[test]
    fn friction_and_roll_follow_speed() {
        for kind in ["scrape", "creak", "squeak"] {
            let (peak, alive) = run(&format!(r#"{{"type": "friction", "kind": "{kind}", "speed": "$speed"}}"#), 0.5);
            assert!(peak > 1e-4 && alive, "{kind}: {peak}");
        }
        let (peak, _) = run(r#"{"type": "roll", "speed": "$speed"}"#, 0.5);
        assert!(peak > 1e-4);
        // Held still: silent.
        let (peak, _) = run(r#"{"type": "friction", "kind": "creak", "speed": 0}"#, 0.5);
        assert!(peak < 1e-3, "{peak}");
    }
}
