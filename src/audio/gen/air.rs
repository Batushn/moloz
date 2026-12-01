//! Moving air: noise beds (room tone, ducts, hiss, distant wash) and wind (turbulence that
//! gusts, edge whistles that come and go).

use super::super::dsp::{db, Drift, Noise, OnePole, Rng, Svf};
use super::super::patch::{Build, Cx, Gen, Num, Spec};
use anyhow::{bail, Result};
use serde_json::Value;

pub const NOISE_DOC: &str = "A noise bed that never sits still (room tone, air handling, hiss, distant traffic, steam). colour: 0 white, 1 pink, 2 brown (fractions blend). low / high: high-pass and low-pass cutoffs in Hz (may move: curves, \"$param\"). drift: 0..1 how much level and brightness wander. rate: drift speed in Hz (default 0.15). gusts: 0..1 slow swells in level. stereo: 0..1 left/right independence (default 1). resonances: [[freq, q, gain_dB], ...] narrow peaks that wobble slightly (room modes, duct tones, pipe whistles). level: Num, linear multiplier (default 1; use it for live control).";

pub const WIND_DOC: &str = "Wind: turbulence band-passed where the air speed puts it, gusting; low buffeting; edge whistles that appear in strong gusts. strength: 0..1 (\"$strength\"). gust: 0..1 gustiness (default 0.6). rate: gust speed (Hz, default 0.12). tone: centre of the rush at full strength (Hz, default 520). whistle: 0..1 amount of edge whistles (default 0.3). whistle_freq: base whistle pitch in Hz (default 700). rumble: 0..1 low buffeting (default 0.6). hiss: 0..1 high leaf/edge hiss (default 0.4).";

/// Two decorrelated noise channels mixed by `stereo`.
struct Stereo {
    n: [Noise; 2],
    colour: f32,
    stereo: f32,
}

impl Stereo {
    fn new(rng: &mut Rng, colour: f32, stereo: f32) -> Self {
        Stereo { n: [Noise::new(rng.fork()), Noise::new(rng.fork())], colour, stereo }
    }
    #[inline]
    fn next(&mut self) -> (f32, f32) {
        let a = self.n[0].colour(self.colour);
        let b = self.n[1].colour(self.colour);
        (a, a + (b - a) * self.stereo)
    }
}

struct Res {
    freq: f32,
    q: f32,
    gain: f32,
    f: [Svf; 2],
    d: Drift,
}

pub struct NoiseBed {
    src: Stereo,
    low: Num,
    high: Num,
    hp: [Svf; 2],
    lp: [Svf; 2],
    res: Vec<Res>,
    drift: f32,
    rate: f32,
    gusts: f32,
    level: Num,
    d_level: Drift,
    d_tone: Drift,
    d_gust: Drift,
    g_prev: f32,
    sr: f32,
}

impl Gen for NoiseBed {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let bdt = n as f32 / self.sr;
        let tone = self.d_tone.next(self.rate, bdt);
        let lvl = self.d_level.next(self.rate * 1.3, bdt);
        let gust = self.d_gust.next(self.rate * 0.4, bdt);
        let swell = 1.0 + self.gusts * 0.6 * gust.max(-0.8) + self.gusts * 0.2 * gust * gust;
        let g = db(self.drift * 3.5 * lvl) * swell.max(0.05) * cx.get(&self.level).max(0.0) * 0.4;
        let lo = cx.get(&self.low) * cx.pitch;
        let hi = cx.get(&self.high) * cx.pitch * 2f32.powf(self.drift * 0.6 * tone);
        for c in 0..2 {
            self.hp[c].set(lo.max(10.0), 0.6, self.sr);
            self.lp[c].set(hi.max(40.0), 0.6, self.sr);
        }
        for r in &mut self.res {
            let w = r.d.next(0.2, bdt);
            let f = r.freq * cx.pitch * (1.0 + 0.012 * w * (0.3 + self.drift));
            for c in 0..2 {
                r.f[c].set(f, r.q, self.sr);
            }
        }
        let g0 = self.g_prev;
        self.g_prev = g;
        for (i, s) in out.iter_mut().enumerate() {
            let gg = g0 + (g - g0) * (i as f32 / n as f32);
            let (a, b) = self.src.next();
            let mut v = [a, b];
            for c in 0..2 {
                let x = self.hp[c].run(v[c]).2;
                let x = self.lp[c].run(x).0;
                let mut y = x;
                for r in &mut self.res {
                    // Resonances ring on the unfiltered noise so they stay audible.
                    y += r.f[c].bp(v[c]) * r.gain * (r.q.sqrt() * 0.6);
                }
                v[c] = y;
            }
            s[0] += v[0] * gg;
            s[1] += v[1] * gg;
        }
        true
    }
}

fn resonances(spec: &Spec, b: &mut Build) -> Result<Vec<Res>> {
    let mut out = Vec::new();
    match spec.get("resonances") {
        None => {}
        Some(Value::Array(list)) => {
            for r in list {
                let items = r.as_array().filter(|a| (2..=3).contains(&a.len())).ok_or_else(|| anyhow::anyhow!("{}: resonances are [freq, q, gain_dB]", spec.what))?;
                let mut a = Vec::new();
                for x in items {
                    match crate::audio::patch::Num::parse(x, &mut b.rng)? {
                        crate::audio::patch::Num::Const(v) => a.push(v),
                        _ => bail!("{}: resonance values are numbers or {{\"rand\": [a, b]}}", spec.what),
                    }
                }
                let (freq, q, gain) = (a[0], a[1].max(0.5), db(a.get(2).copied().unwrap_or(0.0)));
                out.push(Res { freq, q, gain, f: [Svf::new(freq, q, b.sr), Svf::new(freq, q, b.sr)], d: Drift::new(b.rng.fork()) });
            }
        }
        Some(v) => bail!("{}: resonances wants [[freq, q, gain_dB], ...], got {v}", spec.what),
    }
    Ok(out)
}

pub fn noise(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let colour = spec.f("colour", 1.0, rng)?.clamp(0.0, 2.0);
    let stereo = spec.f("stereo", 1.0, rng)?.clamp(0.0, 1.0);
    let low = spec.num("low", 20.0, rng)?;
    let high = spec.num("high", 16000.0, rng)?;
    let drift = spec.f("drift", 0.4, rng)?.clamp(0.0, 1.0);
    let rate = spec.f("rate", 0.15, rng)?.max(0.001);
    let gusts = spec.f("gusts", 0.0, rng)?.clamp(0.0, 1.0);
    let level = spec.num("level", 1.0, rng)?;
    let sr = b.sr;
    let src = Stereo::new(rng, colour, stereo);
    let (d_level, d_tone, d_gust) = (Drift::new(rng.fork()), Drift::new(rng.fork()), Drift::new(rng.fork()));
    let res = resonances(spec, b)?;
    let (lo, hi) = (low.first(), high.first());
    Ok(Box::new(NoiseBed {
        src,
        low,
        high,
        hp: [Svf::new(lo, 0.6, sr), Svf::new(lo, 0.6, sr)],
        lp: [Svf::new(hi, 0.6, sr), Svf::new(hi, 0.6, sr)],
        res,
        drift,
        rate,
        gusts,
        level,
        d_level,
        d_tone,
        d_gust,
        g_prev: 0.0,
        sr,
    }))
}

struct Whistle {
    ratio: f32,
    q: f32,
    f: [Svf; 2],
    d: Drift,
    g: f32,
}

pub struct Wind {
    strength: Num,
    gust: f32,
    rate: f32,
    tone: f32,
    whistle: f32,
    whistle_freq: f32,
    rumble: f32,
    hiss: f32,
    n: [Noise; 2],
    d_gust: Drift,
    d_fast: Drift,
    d_side: [Drift; 2],
    low: [OnePole; 2],
    band: [Svf; 2],
    high: [Svf; 2],
    whistles: Vec<Whistle>,
    prev: [f32; 4],
    sr: f32,
}

impl Gen for Wind {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let bdt = n as f32 / self.sr;
        let s = cx.get(&self.strength).clamp(0.0, 1.5);
        let g = self.d_gust.next(self.rate, bdt);
        let fast = self.d_fast.next(self.rate * 6.0, bdt);
        // Air speed: mean strength, slow gusts, quick turbulence on top.
        let u = (s * (1.0 + self.gust * (0.8 * g + 0.2 * fast))).max(0.0);
        let side = [self.d_side[0].next(0.3, bdt), self.d_side[1].next(0.3, bdt)];
        for c in 0..2 {
            let uc = u * (1.0 + 0.1 * side[c]);
            let fc = self.tone * cx.pitch * (0.35 + 0.9 * uc) * (1.0 + 0.04 * fast);
            self.band[c].set(fc.max(60.0), 0.55 + 0.5 * uc.min(1.2), self.sr);
            self.high[c].set((2400.0 + 2600.0 * uc) * cx.pitch, 0.7, self.sr);
        }
        let main = u * u * 2.2;
        let low = u * u * self.rumble * 0.35;
        let hiss = u.powf(2.5) * self.hiss * 0.25;
        let wk = ((u - 0.3) / 0.5).clamp(0.0, 1.0);
        for w in &mut self.whistles {
            let d = w.d.next(0.25, bdt);
            let f = self.whistle_freq * w.ratio * cx.pitch * (0.7 + 0.7 * u) * (1.0 + 0.015 * d);
            for c in 0..2 {
                w.f[c].set(f.min(self.sr * 0.4), w.q, self.sr);
            }
            // Comes and goes: only while its own drift is up and the wind strong.
            w.g = self.whistle * wk * d.max(0.0).powi(2) * w.q.sqrt() * 0.9;
        }
        let p = self.prev;
        let now = [main, low, hiss, 0.0];
        self.prev = now;
        for (i, smp) in out.iter_mut().enumerate() {
            let k = i as f32 / n as f32;
            let m = p[0] + (now[0] - p[0]) * k;
            let l = p[1] + (now[1] - p[1]) * k;
            let h = p[2] + (now[2] - p[2]) * k;
            for c in 0..2 {
                let w = self.n[c].white();
                let pk = self.n[c].pink();
                let br = self.n[c].brown();
                let mut y = self.band[c].bp(pk) * m;
                y += self.low[c].lp(br) * l;
                y += self.high[c].run(w).2 * h;
                for wh in &mut self.whistles {
                    if wh.g > 1e-4 {
                        y += wh.f[c].bp(w) * wh.g;
                    }
                }
                smp[c] += y * 0.5;
            }
        }
        true
    }
}

pub fn wind(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let strength = spec.num("strength", 0.5, rng)?;
    let gust = spec.f("gust", 0.6, rng)?.clamp(0.0, 1.0);
    let rate = spec.f("rate", 0.12, rng)?.max(0.001);
    let tone = spec.f("tone", 520.0, rng)?;
    let whistle = spec.f("whistle", 0.3, rng)?.max(0.0);
    let whistle_freq = spec.f("whistle_freq", 700.0, rng)?;
    let rumble = spec.f("rumble", 0.6, rng)?.max(0.0);
    let hiss = spec.f("hiss", 0.4, rng)?.max(0.0);
    let sr = b.sr;
    let whistles = (0..3)
        .map(|i| {
            let ratio = [1.0, 1.47, 2.13][i] * (1.0 + rng.bi() * 0.06);
            let q = 30.0 + rng.f() * 40.0;
            Whistle { ratio, q, f: [Svf::new(700.0, q, sr), Svf::new(700.0, q, sr)], d: Drift::new(rng.fork()), g: 0.0 }
        })
        .collect();
    Ok(Box::new(Wind {
        strength,
        gust,
        rate,
        tone,
        whistle,
        whistle_freq,
        rumble,
        hiss,
        n: [Noise::new(rng.fork()), Noise::new(rng.fork())],
        d_gust: Drift::new(rng.fork()),
        d_fast: Drift::new(rng.fork()),
        d_side: [Drift::new(rng.fork()), Drift::new(rng.fork())],
        low: [OnePole::new(110.0, sr), OnePole::new(110.0, sr)],
        band: [Svf::new(400.0, 0.7, sr), Svf::new(400.0, 0.7, sr)],
        high: [Svf::new(3000.0, 0.7, sr), Svf::new(3000.0, 0.7, sr)],
        whistles,
        prev: [0.0; 4],
        sr,
    }))
}
