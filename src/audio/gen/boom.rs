//! Explosions and thunder. A blast is a Friedlander pressure wave (the sharp positive
//! jump and slower negative phase of a shock), the roar of the fireball, falling debris
//! crackle and a long low rumble; air and distance strip the highs. Thunder is the tearing
//! crack of a lightning channel (dense crackle) followed by rolls arriving from its far
//! parts, later and duller the further away.

use super::super::dsp::{db, DcBlock, Drift, Noise, OnePole, Rng, Svf};
use super::super::patch::{Build, Cx, Gen, Num, Spec};
use anyhow::{bail, Result};

pub const RUMBLE_DOC: &str = "Explosions, thunder, rumbles. kind: blast (default), thunder, or roll (a continuous rumble: earthquake, distant artillery, a collapsing building; never ends, use intensity). size: 0..1 (grenade 0.3, building 1). distance: 0..1 (0 at your feet, 1 kilometres away: later, duller, longer). intensity: 0..1 live level for kind roll (\"$intensity\"). crackle: 0..1 debris/crack crackle (default 0.6). rolls: thunder rolls (default 4). length: seconds of the rumble tail (default from size and distance).";

struct Burst {
    t0: f32,
    attack: f32,
    decay: f32,
    amp: f32,
    cut0: f32,
    cut1: f32,
    colour: f32,
    pan: f32,
    f: [Svf; 2],
    flutter: Drift,
}

pub struct Rumble {
    bursts: Vec<Burst>,
    /// Friedlander wave: (start, duration T, amplitude).
    wave: Option<(f32, f32, f32)>,
    /// Crackle: (start, end, rate at start, amplitude, brightness Hz).
    crackles: Vec<(f32, f32, f32, f32, f32)>,
    clicks: Vec<(f32, f32, f32, Svf)>,
    roll: Option<(Num, Drift)>,
    noise: [Noise; 2],
    air: [OnePole; 2],
    air2: [OnePole; 2],
    dc: [DcBlock; 2],
    rng: Rng,
    next_click: f32,
    end: f32,
    t: f32,
    sr: f32,
}

impl Gen for Rumble {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let dt = 1.0 / self.sr;
        let bdt = n as f32 * dt;
        // Per-block filter and gain targets.
        let mut gains = Vec::with_capacity(self.bursts.len());
        for b in &mut self.bursts {
            let tt = self.t - b.t0;
            let g = if tt < 0.0 {
                0.0
            } else if tt < b.attack {
                (tt / b.attack).powi(2)
            } else {
                db(-60.0 * (tt - b.attack) / b.decay)
            };
            let k = ((tt / b.decay).clamp(0.0, 1.0)).sqrt();
            let cut = b.cut0 * (b.cut1 / b.cut0).powf(k) * cx.pitch;
            for c in 0..2 {
                b.f[c].set(cut, 0.6, self.sr);
            }
            let fl = 1.0 + 0.35 * b.flutter.next(3.0, bdt);
            gains.push(g * b.amp * fl);
        }
        let roll_g = match &mut self.roll {
            Some((num, d)) => {
                let v = cx.get(num).clamp(0.0, 1.5);
                v * (0.75 + 0.25 * d.next(0.7, bdt)) * 1.2
            }
            None => 0.0,
        };
        let mut crate_rate = 0.0;
        let mut crate_amp = 0.0;
        let mut crate_hz = 3000.0;
        for &(a, e, r0, amp, hz) in &self.crackles {
            if self.t >= a && self.t < e {
                let k = (self.t - a) / (e - a);
                crate_rate += r0 * (1.0 - k).powi(2);
                crate_amp = f32::max(crate_amp, amp * (1.0 - k * 0.7));
                crate_hz = hz;
            }
        }
        for i in 0..n {
            let t = self.t + i as f32 * dt;
            let w = [self.noise[0].colour(0.0), self.noise[1].colour(0.0)];
            let br = [self.noise[0].brown(), self.noise[1].brown()];
            let pk = [self.noise[0].pink(), self.noise[1].pink()];
            let mut y = [0.0f32; 2];
            for (b, g) in self.bursts.iter_mut().zip(&gains) {
                if *g < 1e-6 {
                    continue;
                }
                for c in 0..2 {
                    let src = if b.colour >= 1.5 { br[c] } else { pk[c] };
                    let pan = if c == 0 { 1.0 - b.pan } else { 1.0 + b.pan };
                    y[c] += b.f[c].run(src).0 * g * pan;
                }
            }
            if let Some((t0, tt, amp)) = self.wave {
                let u = (t - t0) / tt;
                if (0.0..6.0).contains(&u) {
                    let p = amp * (1.0 - u) * (-1.5 * u).exp();
                    y[0] += p;
                    y[1] += p;
                }
            }
            if roll_g > 0.0 {
                y[0] += self.bursts.first().map_or(br[0], |_| br[0]) * roll_g * 0.25;
                y[1] += br[1] * roll_g * 0.25;
            }
            // Crackle: Poisson clicks, each a noise tick through its own resonance.
            if crate_rate > 0.0 {
                self.next_click -= dt;
                while self.next_click <= 0.0 {
                    self.next_click += self.rng.exp_interval(crate_rate);
                    if self.clicks.len() < 48 {
                        let f = crate_hz * (0.35 + self.rng.f() * 1.3);
                        let a = crate_amp * self.rng.f().powi(2);
                        self.clicks.push((0.0, a, self.rng.bi() * 0.8, Svf::new(f.min(self.sr * 0.4), 2.0, self.sr)));
                    }
                }
            }
            for c in self.clicks.iter_mut() {
                let e = (-c.0 / 0.0015).exp();
                let v = c.3.bp(w[0]) * c.1 * e;
                y[0] += v * (1.0 - c.2);
                y[1] += v * (1.0 + c.2);
                c.0 += dt;
            }
            for c in 0..2 {
                out[i][c] += self.dc[c].run(self.air2[c].lp(self.air[c].lp(y[c])));
            }
        }
        self.clicks.retain(|c| c.0 < 0.012);
        self.t += bdt;
        self.roll.is_some() || self.t < self.end || !self.clicks.is_empty()
    }
}

/// Waits for the first block to read `size` and `distance` (they may be play parameters),
/// then builds the events.
pub struct Lazy {
    kind: String,
    size: Num,
    dist: Num,
    crackle: f32,
    rolls: usize,
    intensity: Option<Num>,
    length: Option<f32>,
    rng: Rng,
    sr: f32,
    inner: Option<Rumble>,
}

impl Gen for Lazy {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        if self.inner.is_none() {
            let size = cx.get(&self.size).clamp(0.0, 1.5);
            let dist = cx.get(&self.dist).clamp(0.0, 1.0);
            self.inner = Some(make(&self.kind, size, dist, self.crackle, self.rolls, self.intensity.take(), self.length, &mut self.rng, self.sr));
        }
        self.inner.as_mut().is_some_and(|r| r.render(out, cx))
    }
}

pub fn rumble(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let kind = spec.str("kind", "blast")?;
    if !matches!(kind.as_str(), "blast" | "thunder" | "roll") {
        bail!("{}: kind '{kind}' (blast, thunder, roll)", spec.what);
    }
    let size = spec.num("size", 0.5, rng)?;
    let dist = spec.num("distance", 0.1, rng)?;
    let crackle = spec.f("crackle", 0.6, rng)?.max(0.0);
    let rolls = spec.f("rolls", 4.0, rng)?.max(0.0) as usize;
    let intensity = Some(spec.num("intensity", 0.6, rng)?);
    let length = spec.get("length").map(|_| spec.f("length", 0.0, rng)).transpose()?;
    Ok(Box::new(Lazy { kind, size, dist, crackle, rolls, intensity, length, rng: rng.fork(), sr: b.sr, inner: None }))
}

#[allow(clippy::too_many_arguments)]
fn make(kind: &str, size: f32, dist: f32, crackle: f32, rolls: usize, intensity: Option<Num>, length: Option<f32>, rng: &mut Rng, sr: f32) -> Rumble {
    let length = length.unwrap_or(match kind {
        "thunder" => 3.0 + 5.0 * dist,
        _ => 1.2 + 3.0 * size + 2.0 * dist,
    });
    let burst = |rng: &mut Rng, t0: f32, attack: f32, decay: f32, amp: f32, cut0: f32, cut1: f32, colour: f32| Burst {
        t0,
        attack,
        // Every blast is a little different: decay, level and colour vary.
        decay: decay * (0.75 + 0.5 * rng.f()),
        amp: amp * (0.75 + 0.5 * rng.f()),
        cut0: cut0 * (0.7 + 0.6 * rng.f()),
        cut1: cut1 * (0.8 + 0.4 * rng.f()),
        colour,
        pan: rng.bi() * 0.5,
        f: [Svf::new(cut0, 0.6, sr), Svf::new(cut0, 0.6, sr)],
        flutter: Drift::new(rng.fork()),
    };
    let mut bursts = Vec::new();
    let mut crackles = Vec::new();
    let mut wave = None;
    let mut roll = None;
    // Air absorption: near = open, far = only the lows.
    let air_cut = 14000.0 * (1.0 - dist).powf(2.5) + 350.0;
    match kind {
        "blast" => {
            let t_wave = 0.006 + 0.03 * size;
            wave = Some((0.0, t_wave * (1.0 + dist), (0.9 - 0.5 * dist) * (0.5 + 0.5 * size)));
            bursts.push(burst(rng, 0.0, 0.004, 0.5 + 1.6 * size, 0.9, 5000.0, 250.0, 1.0));
            bursts.push(burst(rng, 0.01, 0.06 + 0.1 * size, length, 1.1 * (0.4 + size), 400.0, 60.0, 2.0));
            let t2 = 0.2 + rng.f() * 0.3;
            bursts.push(burst(rng, t2, 0.3, length * 0.7, 0.5 * size, 220.0, 70.0, 2.0));
            crackles.push((0.0, 0.25 + 0.6 * size, 500.0 * (0.3 + size), 0.6 * crackle, 2500.0));
            // Debris landing afterwards.
            crackles.push((0.35 + 0.2 * size, 1.2 + 1.5 * size, 60.0 * (0.3 + size), 0.35 * crackle, 1800.0));
        }
        "thunder" => {
            if dist < 0.5 {
                let near = 1.0 - dist * 2.0;
                wave = Some((0.0, 0.012, 0.5 * near));
                crackles.push((0.0, 0.08 + 0.15 * rng.f(), 3000.0 * near, 0.8 * crackle * near, 3500.0));
                bursts.push(burst(rng, 0.0, 0.01, 0.6, 0.7 * near, 6000.0, 400.0, 1.0));
            }
            let span = 0.6 + 4.0 * dist;
            for k in 0..rolls.max(1) {
                let t0 = 0.05 + span * (k as f32 / rolls.max(1) as f32) + rng.f() * 0.6;
                let amp = (1.0 - k as f32 * 0.12).max(0.3) * (0.5 + 0.5 * rng.f());
                let (att, dec) = (0.15 + rng.f() * 0.35, 1.5 + rng.f() * 2.0 + 2.0 * dist);
                bursts.push(burst(rng, t0, att, dec, amp, 500.0 * (1.0 - 0.5 * dist), 70.0, 2.0));
            }
        }
        "roll" => {
            roll = Some((intensity.unwrap_or(Num::Const(0.6)), Drift::new(rng.fork())));
            bursts.push(burst(rng, 0.0, 0.5, 1e9, 0.0, 120.0, 120.0, 2.0));
            crackles.push((0.0, 1e9, 6.0 * crackle, 0.15 * crackle, 900.0));
        }
        _ => {}
    }
    Rumble {
        bursts,
        wave,
        crackles,
        clicks: Vec::new(),
        roll,
        noise: [Noise::new(rng.fork()), Noise::new(rng.fork())],
        air: [OnePole::new(air_cut, sr), OnePole::new(air_cut * 0.95, sr)],
        air2: [OnePole::new(air_cut * 1.5, sr), OnePole::new(air_cut * 1.5, sr)],
        dc: [DcBlock::default(), DcBlock::default()],
        rng: rng.fork(),
        next_click: 0.0,
        end: length + 0.5,
        t: 0.0,
        sr,
    }
}
