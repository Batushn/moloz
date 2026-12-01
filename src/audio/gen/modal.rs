//! Struck objects: modal synthesis. An object rings at its modes (frequencies set by its
//! shape and size, decays by its material); a hit is a short force pulse whose length (the
//! hardness of the contact) decides which modes it reaches, plus the broadband noise of
//! the contact itself. Bounces re-strike the same object.

use super::super::dsp::{contact, Mode, Noise, OnePole, Rng, Svf};
use super::super::patch::{Build, Cx, Gen, Num, Spec};
use anyhow::{anyhow, Result};

pub const IMPACT_DOC: &str = "A struck object (modal synthesis). material: wood, metal, glass, stone, concrete, ceramic, plastic, rubber, dirt, flesh, cardboard, cloth, ice (a list picks one per play). shape: bar, plate, shell (hollow: pots, barrels, bells), tube, block (solid chunks), membrane (drums, stretched skins). size: metres (sets the pitch; 0.05 a coin, 0.3 a box, 2 a door). freq: override the fundamental (Hz). force: 0..1 hit strength (loudness and brightness; may be \"$power\"). hardness: 0..1 of what hits it (0 a hand or rubber, 1 a hammer). ring: × the material's ring time. damp: 0..1 held or resting on something. noise: × the contact noise. modes: number of modes (default per material). spread: random detuning of modes (0..0.1). bounces: count of re-strikes, bounce_time: first gap (s), restitution: 0..1 (gap and strength ratio per bounce). thump: × the low thump given to what it hits (0 for things hanging free).";

/// Acoustic material: how high a 1 m object sounds, how long and how its modes ring, how
/// fast its spectrum falls, how soft the contact is, the colour of its contact noise and
/// the weight of the thump it gives what it hits.
///
/// Tuned against recordings (`sfx compare`): real knocks put most of their energy in the
/// low hundreds of hertz and fall 15–25 dB per octave above ~1 kHz; a struck object that
/// is not hanging free stops ringing within a fraction of a second.
#[derive(Clone, Copy, Debug)]
pub struct Material {
    /// Fundamental (Hz) of a 1 m object; scales as 1/size.
    pub f1: f32,
    /// T60 (s) of low modes.
    pub ring: f32,
    /// Above this frequency, decay times shrink proportionally.
    pub fdamp: f32,
    /// Random detuning of mode frequencies.
    pub spread: f32,
    /// Explicit modes.
    pub modes: usize,
    /// High-mode amplitude tilt (amplitude ∝ ratio^-tilt).
    pub tilt: f32,
    /// Contact softness (0 = glassy hard .. 2 = soft); longer, duller contacts.
    pub soft: f32,
    /// Contact noise: level, low-pass cut-off (Hz), decay (s).
    pub noise: (f32, f32, f32),
    /// The low thump of momentum given to what is hit and to the air: level, Hz.
    pub thump: (f32, f32),
    pub shape: &'static str,
}

pub fn material(name: &str) -> Option<Material> {
    #[allow(clippy::too_many_arguments)]
    let m = |f1, ring, fdamp, spread, modes, tilt, soft, noise, thump, shape| Material { f1, ring, fdamp, spread, modes, tilt, soft, noise, thump, shape };
    Some(match name {
        "metal" | "steel" | "iron" => m(260.0, 1.3, 3500.0, 0.006, 36, 0.75, 0.35, (0.3, 4500.0, 0.006), (0.35, 95.0), "plate"),
        "tin" | "sheet" => m(180.0, 0.6, 2000.0, 0.01, 40, 1.0, 0.3, (0.8, 3000.0, 0.01), (0.8, 110.0), "plate"),
        "glass" => m(300.0, 0.9, 3500.0, 0.004, 24, 1.1, 0.3, (0.3, 4000.0, 0.003), (0.9, 140.0), "shell"),
        "ceramic" | "porcelain" => m(350.0, 0.45, 3000.0, 0.01, 20, 0.95, 0.5, (0.35, 4000.0, 0.004), (0.4, 130.0), "shell"),
        "ice" => m(350.0, 0.35, 3500.0, 0.02, 18, 1.0, 0.5, (0.45, 4500.0, 0.004), (0.4, 120.0), "block"),
        "wood" => m(90.0, 0.3, 600.0, 0.03, 16, 1.7, 0.9, (0.55, 1300.0, 0.014), (0.6, 120.0), "plate"),
        "plastic" => m(160.0, 0.12, 1000.0, 0.03, 14, 1.5, 0.9, (0.5, 2200.0, 0.009), (0.5, 110.0), "shell"),
        "stone" | "rock" => m(260.0, 0.1, 1300.0, 0.05, 12, 1.7, 0.8, (0.8, 2000.0, 0.012), (0.7, 85.0), "block"),
        "concrete" | "brick" => m(200.0, 0.08, 900.0, 0.06, 12, 1.9, 1.0, (0.85, 1500.0, 0.016), (0.85, 75.0), "block"),
        "cardboard" | "paper" => m(90.0, 0.06, 500.0, 0.06, 10, 2.0, 1.1, (0.8, 1400.0, 0.022), (0.7, 90.0), "plate"),
        "rubber" => m(70.0, 0.05, 350.0, 0.06, 8, 2.2, 1.6, (0.4, 800.0, 0.02), (0.9, 80.0), "block"),
        "dirt" | "earth" | "sand" | "grass" | "snow" => m(45.0, 0.04, 260.0, 0.1, 8, 2.2, 1.6, (1.0, 900.0, 0.035), (1.0, 60.0), "block"),
        "flesh" | "body" => m(40.0, 0.05, 250.0, 0.08, 8, 2.4, 1.8, (0.9, 650.0, 0.03), (1.1, 70.0), "block"),
        "cloth" | "fabric" => m(80.0, 0.025, 300.0, 0.1, 6, 2.6, 2.0, (1.0, 1300.0, 0.03), (0.6, 80.0), "block"),
        _ => return None,
    })
}

pub const MATERIALS: &str = "wood, metal, tin, glass, ceramic, ice, plastic, stone, concrete, cardboard, rubber, dirt, flesh, cloth";

/// Mode frequency ratios of a shape (fundamental = 1). Random ones are drawn with `rng`.
pub fn ratios(shape: &str, n: usize, rng: &mut Rng) -> Result<Vec<f32>> {
    let mut r: Vec<f32> = match shape {
        // Free-free beam: (2k+1)²/9 roughly, exact for the first few.
        "bar" => {
            let mut v = vec![1.0, 2.756, 5.404, 8.933, 13.344];
            let mut k = 6.0f32;
            while v.len() < n {
                v.push(((2.0 * k - 1.0) / 3.0).powi(2) * 0.995);
                k += 1.0;
            }
            // Torsional and side modes of a real (3D) bar.
            let extra: Vec<f32> = (0..n / 3).map(|i| 1.5 + i as f32 * 2.1 + rng.f()).collect();
            v.extend(extra);
            v
        }
        // Rectangular plate of random proportions: f_mn ∝ m²/a² + n²/b².
        "plate" => {
            let aspect = 1.0 + rng.f() * 1.6;
            let mut v = Vec::new();
            for m in 1..12 {
                for k in 1..12 {
                    v.push(((m * m) as f32 + (k * k) as f32 * aspect * aspect) / (1.0 + aspect * aspect));
                }
            }
            v
        }
        // Thin shells (bells, pots, bottles, barrels): doublets that beat slowly.
        "shell" => {
            let base = [1.0, 1.51, 1.98, 2.44, 2.67, 3.01, 3.52, 4.12, 4.47, 5.09, 5.62, 6.33, 6.94, 7.81, 8.60];
            let mut v = Vec::new();
            for (i, b) in base.iter().enumerate() {
                let b = b * (1.0 + rng.bi() * 0.02 * (i as f32 / 4.0));
                v.push(b);
                v.push(b * (1.0 + 0.0015 + rng.f() * 0.004));
            }
            let mut k = 9.3f32;
            while v.len() < n {
                v.push(k * (1.0 + rng.bi() * 0.03));
                k *= 1.12;
            }
            v
        }
        // Pipe: bending modes plus ring modes.
        "tube" => {
            let mut v = vec![1.0, 2.756, 5.404, 8.933, 13.344, 19.0];
            let mut k = 3.3f32;
            while v.len() < n {
                v.push(k * (1.0 + rng.bi() * 0.02));
                k *= 1.31;
            }
            v
        }
        // Solid irregular chunk: dense, log-spread modes.
        "block" => {
            let mut v = vec![1.0];
            let mut k = 1.0f32;
            while v.len() < n {
                k *= 1.18 + rng.f() * 0.35;
                v.push(k);
            }
            v
        }
        // Circular membrane (Bessel zeros).
        "membrane" => {
            let mut v = vec![1.0, 1.594, 2.136, 2.296, 2.653, 2.918, 3.156, 3.501, 3.600, 3.652, 4.060, 4.154, 4.229, 4.601, 4.832, 4.903, 5.131, 5.412, 5.649];
            while v.len() < n {
                let last = *v.last().unwrap_or(&5.0);
                v.push(last * (1.04 + rng.f() * 0.06));
            }
            v
        }
        _ => return Err(anyhow!("unknown shape '{shape}' (bar, plate, shell, tube, block, membrane)")),
    };
    r.sort_by(|a, b| a.total_cmp(b));
    r.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    r.truncate(n);
    Ok(r)
}

/// A struck object with any number of strikes.
pub struct Impact {
    modes: Vec<Mode>,
    pans: Vec<f32>,
    base: Vec<(f32, f32)>,
    pitch: f32,
    /// Strikes: (time, amplitude, contact width).
    strikes: Vec<(f32, f32, f32)>,
    noise: Noise,
    nfilt: [Svf; 2],
    nhp: [OnePole; 2],
    thump: Mode,
    thump_base: (f32, f32),
    nlevel: f32,
    ndecay: f32,
    t: f32,
    sr: f32,
    pub force: Num,
}

impl Impact {
    /// Rebuilds mode frequencies for a pitch ratio.
    fn retune(&mut self, pitch: f32) {
        for (m, (f, d)) in self.modes.iter_mut().zip(&self.base) {
            m.tune(f * pitch, *d, self.sr);
        }
        self.thump.tune(self.thump_base.0 * pitch.sqrt(), self.thump_base.1, self.sr);
        self.pitch = pitch;
    }
}

impl Gen for Impact {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        if (cx.pitch - self.pitch).abs() > 1e-4 {
            self.retune(cx.pitch);
        }
        let dt = 1.0 / self.sr;
        let force = cx.get(&self.force).max(0.0);
        let mut excited = false;
        for frame in out.iter_mut() {
            // Contact force: the sum of the strikes in progress.
            let mut x = 0.0;
            let mut nx = 0.0;
            // Harder hits are shorter contacts (Hertzian: ∝ v^-1/5), so they reach higher modes.
            let wk = (0.25 + force).powf(-0.25);
            for &(t0, amp, w) in &self.strikes {
                let w = w * wk;
                let tt = self.t - t0;
                if tt >= 0.0 {
                    if tt <= w {
                        // Normalised so that the pulse's area is `amp` samples-worth.
                        x += contact(tt, w) * amp * 2.0 / (w * self.sr).max(1.0);
                        excited = true;
                    }
                    if tt < self.ndecay * 8.0 {
                        nx += amp * (-tt / self.ndecay).exp() * if tt < w { tt / w } else { 1.0 };
                        excited = true;
                    }
                }
            }
            x *= force;
            let (mut l, mut r) = (0.0, 0.0);
            for (m, p) in self.modes.iter_mut().zip(&self.pans) {
                let y = m.run(x);
                l += y * (1.0 - p);
                r += y * (1.0 + p);
            }
            let th = self.thump.run(x);
            l += th;
            r += th;
            if nx > 1e-5 {
                // Contact noise: pink, low-passed by the material (real contact noise is dull),
                // decorrelated between the ears.
                let n = nx * force * self.nlevel;
                let (a, b) = (self.noise.pink(), self.noise.pink());
                l += self.nhp[0].hp(self.nfilt[0].run(a).0) * n;
                r += self.nhp[1].hp(self.nfilt[1].run(a * 0.6 + b * 0.4).0) * n;
            }
            frame[0] += l;
            frame[1] += r;
            self.t += dt;
        }
        let pending = self.strikes.iter().any(|s| s.0 > self.t);
        excited || pending || self.thump.energy() > 1e-10 || self.modes.iter().any(|m| m.energy() > 1e-10)
    }
}

pub fn impact(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let mname = spec.choice("material", "wood", rng)?;
    let mat = material(&mname).ok_or_else(|| anyhow!("unknown material '{mname}' ({MATERIALS})"))?;
    let shape = spec.choice("shape", mat.shape, rng)?;
    let size = spec.f("size", 0.3, rng)?.max(0.005);
    let freq = spec.f("freq", mat.f1 / size, rng)?;
    let force = spec.num("force", 0.8, rng)?;
    let hardness = spec.f("hardness", 0.5, rng)?.clamp(0.0, 1.0);
    let ring = spec.f("ring", 1.0, rng)?.max(0.0);
    let damp = spec.f("damp", 0.0, rng)?.clamp(0.0, 1.0);
    let noise = spec.f("noise", 1.0, rng)?.max(0.0);
    let n = spec.f("modes", mat.modes as f32, rng)? as usize;
    let spread = spec.f("spread", mat.spread, rng)?;
    let bounces = spec.f("bounces", 0.0, rng)? as usize;
    let bounce_time = spec.f("bounce_time", 0.12, rng)?;
    let restitution = spec.f("restitution", 0.45, rng)?.clamp(0.0, 0.95);
    let thump = spec.f("thump", 1.0, rng)?.max(0.0);

    let ratios = ratios(&shape, n.max(1), rng)?;
    // Where it is struck changes which modes speak: a random position per play.
    let pos = 0.1 + rng.f() * 0.4;
    let sr = b.sr;
    let ring_k = ring * (1.0 - damp * 0.9);
    let mut modes = Vec::new();
    let mut pans = Vec::new();
    let mut base = Vec::new();
    for (k, r) in ratios.iter().enumerate() {
        let f = freq * r * (1.0 + rng.gauss() * spread);
        if f > sr * 0.45 || f < 20.0 {
            continue;
        }
        let t60 = (mat.ring * ring_k / (1.0 + f / mat.fdamp)).max(0.004);
        // Amplitude: tilt down the spectrum, strike position, random spread.
        let shape_amp = ((k as f32 + 1.0) * std::f32::consts::PI * pos).sin().abs() * 0.7 + 0.3;
        let a = r.powf(-mat.tilt) * shape_amp * (0.4 + rng.f() * 0.6);
        modes.push(Mode::new(f, t60, a, sr));
        pans.push(rng.bi() * 0.35);
        base.push((f, t60));
        // Real ringing objects are never perfectly symmetric: modes split into close
        // pairs that beat slowly (shells already have them).
        if mat.ring * ring_k > 0.5 && shape != "shell" && rng.chance(0.6) {
            let f2 = f * (1.0 + 0.0008 + rng.f() * 0.004);
            if f2 < sr * 0.45 {
                modes.push(Mode::new(f2, t60, a * (0.4 + rng.f() * 0.5), sr));
                pans.push(rng.bi() * 0.35);
                base.push((f2, t60));
            }
        }
    }
    // Normalise so that a full-force hit peaks near 0 dBFS-ish across sizes.
    let sum: f32 = modes.iter().map(|m| m.gain).sum::<f32>().max(1e-3);
    for m in &mut modes {
        m.gain *= 0.9 / sum.sqrt();
    }
    // Contact time: 0.1 ms (hammer on steel) .. 6 ms (hand on cloth), longer for soft materials.
    let soft = (1.0 - hardness) * mat.soft.min(2.0);
    let width = 0.00012 * (50.0f32).powf(soft.min(1.6));
    let mut strikes = vec![(0.0, 1.0, width)];
    let (mut gap, mut amp, mut at) = (bounce_time, 1.0, 0.0);
    for _ in 0..bounces {
        at += gap * (0.85 + rng.f() * 0.3);
        amp *= restitution * (0.8 + rng.f() * 0.4);
        gap *= restitution.sqrt();
        strikes.push((at, amp, width * (1.0 + rng.f() * 0.5)));
    }
    let nf = mat.noise.1 * (0.5 + hardness * 0.9) * (1.0 + rng.bi() * 0.15);
    // The thump: lower for bigger things, a few cycles long.
    let tf = mat.thump.1 * (0.3 / size).powf(0.25).clamp(0.6, 1.8) * (1.0 + rng.bi() * 0.15);
    let tt60 = 0.08 * (size / 0.3).powf(0.3).clamp(0.6, 2.0);
    let thump_mode = Mode::new(tf, tt60, mat.thump.0 * thump * 0.5, sr);
    Ok(Box::new(Impact {
        modes,
        pans,
        base,
        pitch: 1.0,
        strikes,
        noise: Noise::new(rng.fork()),
        nfilt: [Svf::new(nf, 0.6, sr), Svf::new(nf * 1.07, 0.6, sr)],
        nhp: [OnePole::new(45.0, sr), OnePole::new(45.0, sr)],
        thump: thump_mode,
        thump_base: (tf, tt60),
        nlevel: mat.noise.0 * noise * 0.6,
        ndecay: mat.noise.2 * (0.6 + soft * 0.4),
        t: 0.0,
        sr,
        force,
    }))
}
