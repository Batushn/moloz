//! Water: bubbles (each a Minnaert resonance: pitch from its radius, decaying fast with a
//! rising chirp — van den Doel's liquid model) as populations for drips, streams, pouring
//! and splashes; rain as drops on a surface (each a tiny struck resonance or a bubble on
//! water) over the wash of the distant ones, optionally drumming a shared body (a roof).

use super::super::dsp::{Mode, Noise, Rng, Svf};
use super::super::patch::{Build, Cx, Gen, Num, Spec};
use super::modal;
use anyhow::{anyhow, Result};

pub const BUBBLES_DOC: &str = "Bubbles in liquid (Minnaert resonances with the rising chirp of real bubbles): drips, streams, pouring, boiling, splashes. rate: bubbles per second (may be \"$param\"). rmin / rmax: radius range in mm (0.5..10; 1 mm ≈ 3 kHz, 5 mm ≈ 650 Hz). small: 0..3 bias towards small bubbles (default 1). rise: chirp strength (0.1 a stream, 0.3..0.6 a drip's \"plip\"). count: total bubbles then stop (0 = forever). spread: seconds over which `count` bubbles start (default count / rate). wash: 0..1 fizz of countless tiny bubbles. width: 0..1 stereo spread of bubbles (default 0.7).";

pub const RAIN_DOC: &str = "Rain on a surface: distinct near drops (each a tiny struck resonance, or a bubble on water) over the wash of distant ones. intensity: 0..1 (\"$intensity\"). surface: concrete, metal, tin, wood, leaves, glass, dirt, water, cloth. drops: drops per second at full intensity (default 400). near: 0..1 share of close, distinct drops (default 0.3). wash: 0..1 level of the distant hiss (default 1). body: a material whose panel the drops also drum (metal or tin roof, wood shed; default none). body_size: its size in metres (default 2).";

struct Bubble {
    c: f32,
    s: f32,
    w: f32,
    w0: f32,
    /// Chirp per sample: w = w0 (1 + σ t).
    wmul: f32,
    amp: f32,
    r: f32,
    pan: f32,
    k: u32,
}

impl Bubble {
    /// Advances one sample; the oscillation starts at zero so there is no click.
    #[inline]
    fn next(&mut self) -> f32 {
        if self.k & 15 == 0 {
            self.w = self.w0 * (1.0 + self.wmul * self.k as f32);
            // Renormalise the phasor against rounding drift.
            let m = (self.c * self.c + self.s * self.s).sqrt().max(1e-9);
            self.c /= m;
            self.s /= m;
        }
        self.k = self.k.wrapping_add(1);
        let (sw, cw) = self.w.min(2.8).sin_cos();
        let c = self.c * cw - self.s * sw;
        self.s = self.c * sw + self.s * cw;
        self.c = c;
        self.amp *= self.r;
        self.s * self.amp
    }
}

/// Builds a bubble of radius `r_mm` (pitch ratio applied) with chirp strength `rise`.
fn bubble(r_mm: f32, rise: f32, amp: f32, pan: f32, pitch: f32, sr: f32) -> Bubble {
    let r = (r_mm * 0.001).max(0.0002);
    let f0 = (3.26 / r * pitch).min(sr * 0.4);
    let d = 0.043 * f0 + 0.0014 * f0.powf(1.5);
    let sigma = rise * d;
    let w = std::f32::consts::TAU * f0 / sr;
    // f(t) = f0 (1 + σ t), updated every 16 samples.
    let wmul = sigma / sr;
    Bubble { c: 1.0, s: 0.0, w, w0: w, wmul, amp, r: (-d / sr).exp(), pan, k: 1 }
}

pub struct Bubbles {
    rate: Num,
    rmin: f32,
    rmax: f32,
    small: f32,
    rise: f32,
    width: f32,
    wash: f32,
    /// Remaining scheduled starts for a fixed count (seconds from now), else empty.
    schedule: Option<Vec<f32>>,
    next: f32,
    live: Vec<Bubble>,
    rng: Rng,
    noise: Noise,
    fizz: [Svf; 2],
    t: f32,
    sr: f32,
}

impl Bubbles {
    fn spawn(&mut self, pitch: f32) {
        let u = self.rng.f().powf(1.0 + self.small);
        let r = self.rmin * (self.rmax / self.rmin).powf(u);
        // Bigger bubbles are louder; random spread on top.
        let amp = (r / 3.0).powf(0.7) * (0.3 + 0.7 * self.rng.f()) * 0.35;
        let rise = self.rise * (0.6 + 0.8 * self.rng.f());
        let pan = self.rng.bi() * self.width;
        if self.live.len() < 64 {
            self.live.push(bubble(r, rise, amp, pan, pitch, self.sr));
        }
    }
}

impl Gen for Bubbles {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let dt = 1.0 / self.sr;
        let rate = cx.get(&self.rate).max(0.0);
        let n = out.len();
        for i in 0..n {
            match &mut self.schedule {
                Some(list) => {
                    let mut k = 0;
                    while list.last().is_some_and(|t| *t <= self.t) {
                        list.pop();
                        k += 1;
                    }
                    for _ in 0..k {
                        self.spawn(cx.pitch);
                    }
                }
                None => {
                    if rate > 0.0 {
                        self.next -= dt;
                        while self.next <= 0.0 {
                            self.spawn(cx.pitch);
                            self.next += self.rng.exp_interval(rate);
                        }
                    }
                }
            }
            let (mut l, mut r) = (0.0, 0.0);
            for b in &mut self.live {
                let y = b.next();
                l += y * (1.0 - b.pan);
                r += y * (1.0 + b.pan);
            }
            if self.wash > 0.0 {
                let a = self.noise.white();
                let b = self.noise.white();
                let w = self.wash * 0.02 * (rate / 50.0).min(4.0).sqrt();
                l += self.fizz[0].bp(a) * w;
                r += self.fizz[1].bp(b) * w;
            }
            out[i][0] += l;
            out[i][1] += r;
            self.t += dt;
        }
        self.live.retain(|b| b.amp > 1e-4);
        match &self.schedule {
            Some(list) => !list.is_empty() || !self.live.is_empty(),
            None => true,
        }
    }
}

pub fn bubbles(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let rate = spec.num("rate", 20.0, rng)?;
    let rmin = spec.f("rmin", 1.0, rng)?.max(0.2);
    let rmax = spec.f("rmax", 4.0, rng)?.max(rmin);
    let small = spec.f("small", 1.0, rng)?.clamp(0.0, 3.0);
    let rise = spec.f("rise", 0.1, rng)?.max(0.0);
    let count = spec.f("count", 0.0, rng)?.max(0.0) as usize;
    let r0 = rate.first().max(0.1);
    let spread = spec.f("spread", count as f32 / r0, rng)?.max(0.0);
    let wash = spec.f("wash", 0.0, rng)?.max(0.0);
    let width = spec.f("width", 0.7, rng)?.clamp(0.0, 1.0);
    let schedule = if count > 0 {
        // Poisson-ish times inside `spread`, first one at 0; stored latest first.
        let mut v: Vec<f32> = (0..count).map(|i| if i == 0 { 0.0 } else { rng.f() * spread }).collect();
        v.sort_by(|a, b| b.total_cmp(a));
        Some(v)
    } else {
        None
    };
    let sr = b.sr;
    Ok(Box::new(Bubbles {
        rate,
        rmin,
        rmax,
        small,
        rise,
        width,
        wash,
        schedule,
        next: 0.0,
        live: Vec::new(),
        rng: rng.fork(),
        noise: Noise::new(rng.fork()),
        fizz: [Svf::new(6000.0, 0.7, sr), Svf::new(6500.0, 0.7, sr)],
        t: 0.0,
        sr,
    }))
}

/// How drops sound on a surface: (lowest, highest resonance Hz), (shortest, longest decay
/// s), click noise level, chance of a bubble instead of a struck sound.
struct Surface {
    f: (f32, f32),
    decay: (f32, f32),
    click: f32,
    bubble: f32,
    wash: (f32, f32),
}

fn surface(name: &str) -> Option<Surface> {
    let s = |f, decay, click, bubble, wash| Surface { f, decay, click, bubble, wash };
    Some(match name {
        "concrete" | "stone" | "asphalt" => s((1400.0, 6000.0), (0.002, 0.006), 1.0, 0.12, (500.0, 9000.0)),
        "metal" => s((900.0, 5200.0), (0.03, 0.12), 0.35, 0.0, (700.0, 9000.0)),
        "tin" => s((600.0, 3600.0), (0.05, 0.2), 0.35, 0.0, (600.0, 8000.0)),
        "wood" => s((700.0, 3200.0), (0.006, 0.02), 0.7, 0.0, (400.0, 7000.0)),
        "leaves" | "grass" => s((2500.0, 9000.0), (0.002, 0.005), 1.0, 0.0, (900.0, 11000.0)),
        "glass" => s((2000.0, 7000.0), (0.02, 0.06), 0.3, 0.0, (800.0, 10000.0)),
        "dirt" | "earth" | "sand" => s((350.0, 1500.0), (0.002, 0.004), 1.0, 0.0, (300.0, 5000.0)),
        "cloth" | "canvas" | "tent" => s((250.0, 900.0), (0.004, 0.012), 0.8, 0.0, (250.0, 4000.0)),
        "water" => s((800.0, 3000.0), (0.002, 0.004), 0.25, 0.65, (500.0, 9000.0)),
        _ => return None,
    })
}

struct Drop {
    m: Mode,
    click: f32,
    cw: f32,
    t: f32,
    pan: f32,
}

pub struct Rain {
    intensity: Num,
    surf: Surface,
    drops: f32,
    near: f32,
    wash: f32,
    live: Vec<Drop>,
    bubbles: Vec<Bubble>,
    body: Option<(Vec<Mode>, Vec<f32>)>,
    noise: Noise,
    wfilt: [[Svf; 2]; 2],
    next: f32,
    rng: Rng,
    prev: f32,
    sr: f32,
}

impl Gen for Rain {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let dt = 1.0 / self.sr;
        let it = cx.get(&self.intensity).clamp(0.0, 1.5);
        let rate = self.drops * it * it.sqrt() * self.near;
        let wash = it.powf(0.8) * self.wash * 0.22;
        let hi = self.surf.wash.1 * (0.5 + 0.5 * it.min(1.0)) * cx.pitch;
        for c in 0..2 {
            self.wfilt[c][0].set(self.surf.wash.0 * cx.pitch, 0.6, self.sr);
            self.wfilt[c][1].set(hi.min(self.sr * 0.45), 0.6, self.sr);
        }
        let w0 = self.prev;
        self.prev = wash;
        for i in 0..n {
            if rate > 0.0 {
                self.next -= dt;
                while self.next <= 0.0 {
                    self.next += self.rng.exp_interval(rate);
                    let loud = self.rng.f().powi(3) * 0.9 + 0.1;
                    let pan = self.rng.bi() * 0.9;
                    if self.rng.chance(self.surf.bubble) {
                        let r = 1.0 + self.rng.f().powi(2) * 3.0;
                        if self.bubbles.len() < 32 {
                            self.bubbles.push(bubble(r, 0.3 + 0.3 * self.rng.f(), loud * 0.25, pan, cx.pitch, self.sr));
                        }
                    } else if self.live.len() < 48 {
                        let (fa, fb) = self.surf.f;
                        let f = fa * (fb / fa).powf(self.rng.f()) * cx.pitch;
                        let (da, db) = self.surf.decay;
                        let d = da + (db - da) * self.rng.f();
                        self.live.push(Drop { m: Mode::new(f, d, loud * 0.3, self.sr), click: loud * self.surf.click * 0.1, cw: 0.0003 + self.rng.f() * 0.0012, t: 0.0, pan });
                    }
                }
            }
            let (mut l, mut r) = (0.0, 0.0);
            let mut exc = 0.0;
            for d in &mut self.live {
                // A tiny contact pulse: raised cosine of `cw` seconds.
                // Normalised to unit area, so the mode rings at about its gain.
                let x = if d.t < d.cw { (0.5 - 0.5 * (std::f32::consts::TAU * d.t / d.cw).cos()) * 2.0 / (d.cw * self.sr) } else { 0.0 };
                let nz = if d.t < d.cw * 3.0 { self.noise.white() * d.click * (1.0 - d.t / (d.cw * 3.0)) } else { 0.0 };
                let y = d.m.run(x) + nz;
                exc += x * d.m.gain;
                l += y * (1.0 - d.pan);
                r += y * (1.0 + d.pan);
                d.t += dt;
            }
            for b in &mut self.bubbles {
                let y = b.next();
                l += y * (1.0 - b.pan);
                r += y * (1.0 + b.pan);
            }
            if let Some((modes, pans)) = &mut self.body {
                for (m, p) in modes.iter_mut().zip(pans.iter()) {
                    let y = m.run(exc * 0.15);
                    l += y * (1.0 - p);
                    r += y * (1.0 + p);
                }
            }
            let wg = w0 + (wash - w0) * (i as f32 / n as f32);
            if wg > 1e-5 {
                for c in 0..2 {
                    let x = self.noise.pink();
                    let x = self.wfilt[c][0].run(x).2;
                    let x = self.wfilt[c][1].run(x).0;
                    if c == 0 {
                        l += x * wg;
                    } else {
                        r += x * wg;
                    }
                }
            }
            out[i][0] += l;
            out[i][1] += r;
        }
        self.live.retain(|d| d.t < d.cw * 3.0 || d.m.energy() > 1e-9);
        self.bubbles.retain(|b| b.amp > 1e-4);
        true
    }
}

pub fn rain(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let intensity = spec.num("intensity", 0.5, rng)?;
    let sname = spec.choice("surface", "concrete", rng)?;
    let surf = surface(&sname).ok_or_else(|| anyhow!("unknown rain surface '{sname}' (concrete, metal, tin, wood, leaves, glass, dirt, cloth, water)"))?;
    let drops = spec.f("drops", 400.0, rng)?.max(0.0);
    let near = spec.f("near", 0.3, rng)?.clamp(0.0, 1.0);
    let wash = spec.f("wash", 1.0, rng)?.max(0.0);
    let body_name = spec.str("body", "")?;
    let body_size = spec.f("body_size", 2.0, rng)?.max(0.1);
    let sr = b.sr;
    let body = if body_name.is_empty() {
        None
    } else {
        let mat = modal::material(&body_name).ok_or_else(|| anyhow!("unknown body material '{body_name}' ({})", modal::MATERIALS))?;
        let ratios = modal::ratios("plate", 24, rng)?;
        let f0 = mat.f1 / body_size;
        let mut modes = Vec::new();
        let mut pans = Vec::new();
        for r in ratios {
            let f = f0 * r * (1.0 + rng.gauss() * 0.01);
            if f > sr * 0.4 {
                continue;
            }
            let t60 = (mat.ring * 0.22 / (1.0 + f / mat.fdamp)).max(0.01);
            modes.push(Mode::new(f, t60, r.powf(-0.3) * (0.4 + 0.6 * rng.f()), sr));
            pans.push(rng.bi() * 0.5);
        }
        Some((modes, pans))
    };
    let w = |f| Svf::new(f, 0.6, sr);
    Ok(Box::new(Rain {
        intensity,
        drops,
        near,
        wash,
        live: Vec::new(),
        bubbles: Vec::new(),
        body,
        noise: Noise::new(rng.fork()),
        wfilt: [[w(surf.wash.0), w(surf.wash.1)], [w(surf.wash.0), w(surf.wash.1)]],
        surf,
        next: 0.0,
        rng: rng.fork(),
        prev: 0.0,
        sr,
    }))
}
