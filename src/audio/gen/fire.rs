//! Fire: the low lapping roar of turbulent combustion (flickering at a few hertz), the hiss
//! of venting gas, and crackles — sparse sharp snaps of splitting wood, often in clusters,
//! with the odd lower pop of a sap pocket.

use super::super::dsp::{Drift, Mode, Noise, OnePole, Rng, Svf};
use super::super::patch::{Build, Cx, Gen, Num, Spec};
use anyhow::Result;

pub const FIRE_DOC: &str = "Fire: lapping roar, gas hiss, wood crackles and sap pops. size: 0..1 (candle 0.1, campfire 0.5, burning house 1; may be \"$size\"). crackle: 0..1 amount of snaps (default 0.6). roar: 0..1 (default 0.7). hiss: 0..1 (default 0.4). flicker: flicker speed in Hz (default 5). pops: 0..1 share of low sap pops (default 0.15).";

struct Snap {
    m: Mode,
    click: f32,
    n: u32,
    pan: f32,
}

pub struct Fire {
    size: Num,
    crackle: f32,
    roar: f32,
    hiss: f32,
    flicker: f32,
    pops: f32,
    noise: [Noise; 2],
    roar_lp: [Svf; 2],
    roar_lp2: [OnePole; 2],
    hiss_f: [[Svf; 2]; 2],
    d_flick: [Drift; 2],
    d_slow: Drift,
    snaps: Vec<Snap>,
    pending: Vec<f32>,
    next: f32,
    rng: Rng,
    prev: [f32; 2],
    t: f32,
    sr: f32,
}

impl Gen for Fire {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let dt = 1.0 / self.sr;
        let bdt = n as f32 * dt;
        let size = cx.get(&self.size).clamp(0.0, 1.5);
        let slow = self.d_slow.next(0.2, bdt);
        let mut roar_g = [0.0; 2];
        for c in 0..2 {
            let f = self.d_flick[c].next(self.flicker, bdt);
            // Flames lap: the level swells and dips, brighter when it swells.
            let lap = (0.65 + 0.35 * f + 0.15 * slow).max(0.05);
            roar_g[c] = self.roar * size.powf(0.8) * lap * 0.45;
            let cut = (140.0 + 420.0 * size) * (0.7 + 0.6 * lap) * cx.pitch;
            self.roar_lp[c].set(cut, 0.9, self.sr);
        }
        let hiss_g = self.hiss * size.powf(1.3) * (0.7 + 0.3 * slow) * 0.05;
        let rate = self.crackle * (0.5 + 30.0 * size * size);
        let p = self.prev;
        self.prev = roar_g;
        for i in 0..n {
            // Crackles: Poisson events, often clustered.
            if rate > 0.0 {
                self.next -= dt;
                while self.next <= 0.0 {
                    self.next += self.rng.exp_interval(rate);
                    self.pending.push(self.t);
                    if self.rng.chance(0.4) {
                        let k = 1 + self.rng.below(4);
                        for _ in 0..k {
                            let at = self.t + 0.003 + self.rng.f() * 0.035;
                            self.pending.push(at);
                        }
                    }
                }
            }
            if !self.pending.is_empty() {
                let now = self.t;
                let mut j = 0;
                while j < self.pending.len() {
                    if self.pending[j] <= now {
                        self.pending.swap_remove(j);
                        if self.snaps.len() < 32 {
                            let loud = (self.rng.f().powi(3) * 0.85 + 0.15) * (0.4 + size);
                            let pan = self.rng.bi() * 0.8;
                            let (f, d, g) = if self.rng.chance(self.pops) { (300.0 + self.rng.f() * 600.0, 0.02 + self.rng.f() * 0.025, 0.5) } else { (1200.0 * (5.0f32).powf(self.rng.f()), 0.003 + self.rng.f() * 0.01, 1.0) };
                            let mut m = Mode::new(f * cx.pitch, d, g * loud * 0.5, self.sr);
                            m.strike(1.0, 0.0);
                            self.snaps.push(Snap { m, click: loud * 0.7, n: 0, pan });
                        }
                    } else {
                        j += 1;
                    }
                }
            }
            let k = i as f32 / n as f32;
            let (mut l, mut r) = (0.0, 0.0);
            for c in 0..2 {
                let br = self.noise[c].brown();
                let w = self.noise[c].white();
                let g = p[c] + (roar_g[c] - p[c]) * k;
                let ro = self.roar_lp2[c].lp(self.roar_lp[c].run(br).0) * g;
                let h1 = self.hiss_f[c][0].run(w).2;
                let hs = self.hiss_f[c][1].run(h1).0 * hiss_g;
                if c == 0 {
                    l += ro + hs;
                } else {
                    r += ro + hs;
                }
            }
            for s in &mut self.snaps {
                let mut y = s.m.run(0.0);
                if s.n < 6 {
                    y += self.noise[0].white() * s.click * (1.0 - s.n as f32 / 6.0);
                }
                s.n += 1;
                l += y * (1.0 - s.pan);
                r += y * (1.0 + s.pan);
            }
            out[i][0] += l;
            out[i][1] += r;
            self.t += dt;
        }
        self.snaps.retain(|s| s.n < 6 || s.m.energy() > 1e-9);
        true
    }
}

pub fn fire(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let size = spec.num("size", 0.5, rng)?;
    let crackle = spec.f("crackle", 0.6, rng)?.max(0.0);
    let roar = spec.f("roar", 0.7, rng)?.max(0.0);
    let hiss = spec.f("hiss", 0.4, rng)?.max(0.0);
    let flicker = spec.f("flicker", 5.0, rng)?.max(0.1);
    let pops = spec.f("pops", 0.15, rng)?.clamp(0.0, 1.0);
    let sr = b.sr;
    let hf = || [Svf::new(2500.0, 0.7, sr), Svf::new(9000.0, 0.7, sr)];
    Ok(Box::new(Fire {
        size,
        crackle,
        roar,
        hiss,
        flicker,
        pops,
        noise: [Noise::new(rng.fork()), Noise::new(rng.fork())],
        roar_lp: [Svf::new(200.0, 0.9, sr), Svf::new(200.0, 0.9, sr)],
        roar_lp2: [OnePole::new(600.0, sr), OnePole::new(600.0, sr)],
        hiss_f: [hf(), hf()],
        d_flick: [Drift::new(rng.fork()), Drift::new(rng.fork())],
        d_slow: Drift::new(rng.fork()),
        snaps: Vec::new(),
        pending: Vec::new(),
        next: 0.0,
        rng: rng.fork(),
        prev: [0.0; 2],
        t: 0.0,
        sr,
    }))
}
