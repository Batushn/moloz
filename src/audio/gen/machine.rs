//! Machines: mains hum and transformer buzz, rotating machines (fans, motors, turbines,
//! flywheels, pumps) and combustion engines (firing pulses through exhaust pipes).
//!
//! Tones here always come out of a mechanism — a rotation rate, blades chopping air, a
//! magnetic core buzzing at twice the mains, pressure pulses ringing a pipe — and carry the
//! irregularity of one: drifting harmonic weights, cycle-to-cycle jitter, noise everywhere.

use super::super::dsp::{DcBlock, Delay, Drift, Mode, Noise, OnePole, Rng, Svf};
use super::super::patch::{Build, Cx, Gen, Num, Spec};
use anyhow::Result;
use std::f32::consts::TAU;

pub const HUM_DOC: &str = "Electrical hum and buzz: mains harmonics with drifting, uneven weights, magnetostriction buzz rattling a casing, a little hiss — transformers, fluorescent tubes, amplifiers, power lines. freq: fundamental in Hz (50 or 60 mains; 100/120 for a transformer's core; may move). harmonics: count (default 10). even: 0..1 weight of even harmonics (default 0.6). buzz: 0..1 gritty pulses at twice freq through the casing (default 0.4). sharp: 2..16 how needle-like the buzz pulses are (default 6; fluorescent 12). casing: centre of the casing resonance in Hz (default 450). noise: 0..1 hiss (default 0.2). drift: 0..1 wander of pitch and harmonic weights (default 0.5). level: Num linear multiplier (default 1).";

pub const MOTOR_DOC: &str = "A rotating machine: fans, electric motors, turbines, flywheels, pumps. rpm: revolutions per minute (usually {\"param\": \"speed\", \"map\": [[0, 0], [1, 1450]]}); spin-up and down follow it. ref_rpm: speed at which the levels below are nominal (default 1500). blades: blade count (0 = none; a fan 5..7): air chopped at the blade-pass rate plus its tonal peaks. air: 0..1 broadband air noise (default 0.5). whine: 0..1 magnetic/gear whine (default 0.3). order: whine frequency as a multiple of the rotation rate (default 24). bearing: 0..1 hiss and grit of bearings (default 0.3). rattle: 0..1 loose parts knocking once per turn (default 0.1). thrum: 0..1 low imbalance throb at the rotation rate (default 0.4). hum: 0..1 electrical 100 Hz (default 0). wander: 0..1 slow speed changes under varying load (default 0.2). size: metres (bigger = lower air noise, default 0.5).";

pub const ENGINE_DOC: &str = "A combustion engine: each cylinder's firing pulse (cycle-to-cycle jitter, per-cylinder differences) through exhaust pipe resonances and a muffler, intake roar, valve-train ticks, block resonance. rpm: crank revolutions per minute (idle 700..900, red line 6000..8000; usually {\"param\": \"rpm\", \"map\": [[0, 800], [1, 6500]]}). throttle: 0..1 load (louder, rougher, more intake). cylinders: 1..12 (default 4). two_stroke: true for two-strokes (fires every revolution). exhaust: exhaust pipe length in metres (default 1.6; short = brighter, raspier). muffler: 0..1 (0 straight pipe, 1 quiet car; default 0.5). intake: 0..1 (default 0.4). mech: 0..1 mechanical ticking (default 0.4). jitter: 0..1 firing irregularity (default 0.3). uneven: 0..1 uneven firing intervals (V-twins, cross-plane V8 burble; default 0). body: block resonance in Hz (default 900). size: 0.5..2 displacement (bigger = deeper, default 1).";

// ---------------------------------------------------------------------------------------

pub struct Hum {
    freq: Num,
    amps: Vec<f32>,
    drifts: Vec<Drift>,
    buzz: f32,
    sharp: i32,
    noise_amt: f32,
    drift: f32,
    level: Num,
    re: f32,
    im: f32,
    d_freq: Drift,
    noise: [Noise; 2],
    casing: [[Svf; 2]; 2],
    hp: [Svf; 2],
    hiss: [Svf; 2],
    cur: Vec<f32>,
    sr: f32,
}

impl Gen for Hum {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let bdt = n as f32 / self.sr;
        let df = self.d_freq.next(0.07, bdt);
        let f = cx.get(&self.freq) * cx.pitch * (1.0 + 0.0008 * self.drift * df);
        let w = TAU * f / self.sr;
        let (rs, rc) = w.sin_cos();
        let lvl = cx.get(&self.level).max(0.0);
        for (k, d) in self.drifts.iter_mut().enumerate() {
            let v = d.next(0.15 + 0.05 * k as f32, bdt);
            self.cur[k] = self.amps[k] * (1.0 + 0.45 * self.drift * v).max(0.0);
        }
        let h = self.amps.len();
        let nyq = (self.sr * 0.45 / f.max(1.0)) as usize;
        for s in out.iter_mut() {
            let re = self.re * rc - self.im * rs;
            self.im = self.re * rs + self.im * rc;
            self.re = re;
            // Harmonics by repeated multiplication of the unit phasor.
            let (mut pr, mut pi) = (self.re, self.im);
            let mut y = 0.0;
            for k in 0..h.min(nyq) {
                y += self.cur[k] * pi;
                let nr = pr * self.re - pi * self.im;
                pi = pr * self.im + pi * self.re;
                pr = nr;
            }
            // Magnetostriction: needle pulses at twice the frequency, gritty with noise.
            let p = (self.im * self.im).powi(self.sharp);
            let wn = self.noise[0].white();
            let grit = p * (0.6 + 0.8 * wn.abs());
            let (a, b) = (self.noise[0].pink(), self.noise[1].pink());
            let mut out2 = [0.0f32; 2];
            for c in 0..2 {
                let x = self.hp[c].run(grit).2;
                let bz = self.casing[c][0].bp(x) * 1.4 + self.casing[c][1].bp(x) * 0.8;
                let hs = self.hiss[c].run(if c == 0 { a } else { b }).2;
                out2[c] = (y * 0.12 + bz * self.buzz * 0.25 + hs * self.noise_amt * 0.06) * lvl;
            }
            s[0] += out2[0];
            s[1] += out2[1];
        }
        let m = (self.re * self.re + self.im * self.im).sqrt();
        self.re /= m;
        self.im /= m;
        true
    }
}

pub fn hum(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let freq = spec.num("freq", 50.0, rng)?;
    let harmonics = (spec.f("harmonics", 10.0, rng)? as usize).clamp(1, 40);
    let even = spec.f("even", 0.6, rng)?.clamp(0.0, 1.0);
    let buzz = spec.f("buzz", 0.4, rng)?.max(0.0);
    let sharp = spec.f("sharp", 6.0, rng)?.clamp(1.0, 16.0) as i32;
    let casing = spec.f("casing", 450.0, rng)?;
    let noise_amt = spec.f("noise", 0.2, rng)?.max(0.0);
    let drift = spec.f("drift", 0.5, rng)?.clamp(0.0, 1.0);
    let level = spec.num("level", 1.0, rng)?;
    let sr = b.sr;
    let amps: Vec<f32> = (1..=harmonics).map(|k| (k as f32).powf(-1.1) * if k % 2 == 0 { even } else { 1.0 } * (0.25 + 0.75 * rng.f())).collect();
    let cf = casing * (1.0 + rng.bi() * 0.1);
    Ok(Box::new(Hum {
        freq,
        drifts: (0..harmonics).map(|_| Drift::new(rng.fork())).collect(),
        cur: amps.clone(),
        amps,
        buzz,
        sharp,
        noise_amt,
        drift,
        level,
        re: 1.0,
        im: 0.0,
        d_freq: Drift::new(rng.fork()),
        noise: [Noise::new(rng.fork()), Noise::new(rng.fork())],
        casing: [[Svf::new(cf, 3.0, sr), Svf::new(cf * 1.73, 4.0, sr)], [Svf::new(cf * 1.04, 3.0, sr), Svf::new(cf * 1.69, 4.0, sr)]],
        hp: [Svf::new(150.0, 0.7, sr), Svf::new(150.0, 0.7, sr)],
        hiss: [Svf::new(200.0, 0.7, sr), Svf::new(200.0, 0.7, sr)],
        sr,
    }))
}

// ---------------------------------------------------------------------------------------

struct Knock {
    modes: [Mode; 2],
    pan: f32,
}

pub struct Motor {
    rpm: Num,
    ref_rpm: f32,
    blades: f32,
    air: f32,
    whine: f32,
    order: f32,
    bearing: f32,
    rattle: f32,
    thrum: f32,
    hum: f32,
    wander: f32,
    d_wander: Drift,
    size: f32,
    theta: f32,
    wphase: f32,
    hphase: f32,
    noise: [Noise; 2],
    air_f: [Svf; 2],
    bpf: [[Svf; 2]; 2],
    whine_f: [Svf; 2],
    bear_f: [[Svf; 2]; 2],
    thrum_lp: [OnePole; 2],
    d_whine: Drift,
    d_air: Drift,
    d_jit: Drift,
    knocks: Vec<Knock>,
    rng: Rng,
    prev: [f32; 6],
    sr: f32,
}

impl Gen for Motor {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let dt = 1.0 / self.sr;
        let bdt = n as f32 * dt;
        let rpm = cx.get(&self.rpm).max(0.0) * cx.pitch;
        let jit = self.d_jit.next(1.3, bdt);
        let wd = self.d_wander.next(0.12, bdt);
        let rev = rpm / 60.0 * (1.0 + 0.004 * jit + 0.05 * self.wander * wd);
        let s = (rpm / self.ref_rpm).max(0.0);
        let size = self.size;
        // Air noise centre: faster and smaller = higher.
        let fc = ((250.0 + 900.0 * s) / size.sqrt()).clamp(60.0, 9000.0);
        let da = self.d_air.next(0.3, bdt);
        let bpf = rev * self.blades;
        let wf = rev * self.order * (1.0 + 0.003 * self.d_whine.next(0.5, bdt));
        for c in 0..2 {
            self.air_f[c].set(fc * (1.0 + 0.05 * c as f32), 0.7, self.sr);
            if self.blades > 0.0 {
                self.bpf[c][0].set(bpf.clamp(20.0, self.sr * 0.4), 14.0, self.sr);
                self.bpf[c][1].set((bpf * 2.02).clamp(20.0, self.sr * 0.4), 18.0, self.sr);
            }
            self.whine_f[c].set(wf.clamp(40.0, self.sr * 0.4), 25.0, self.sr);
        }
        let now = [
            self.air * s * s * (1.0 + 0.15 * da) * 0.5,
            if self.blades > 0.0 { self.air * s.powf(2.2) * 0.9 } else { 0.0 },
            self.whine * s.min(2.0).powf(1.5) * 0.08 * (1.0 + 0.4 * self.d_air.next(0.05, 0.0)),
            self.bearing * s * 0.03,
            self.thrum * s.min(2.0) * 0.15,
            self.hum * 0.04 * if rpm > 1.0 { 1.0 } else { 0.0 },
        ];
        let p = self.prev;
        self.prev = now;
        for (i, smp) in out.iter_mut().enumerate() {
            let k = i as f32 / n as f32;
            let g: Vec<f32> = (0..6).map(|j| p[j] + (now[j] - p[j]) * k).collect();
            let old = self.theta;
            self.theta += rev * dt;
            // A loose part knocks once per turn (not every turn, never exactly on time).
            if self.rattle > 0.0 && self.theta.floor() != old.floor() && self.rng.chance(0.55) && self.knocks.len() < 8 {
                let f = 900.0 + self.rng.f() * 1800.0;
                let a = self.rattle * s.min(1.5) * (0.3 + 0.7 * self.rng.f()) * 0.12;
                let mut m = [Mode::new(f * cx.pitch, 0.012 + self.rng.f() * 0.015, a, self.sr), Mode::new(f * 1.63 * cx.pitch, 0.008, a * 0.6, self.sr)];
                m[0].strike(1.0, 0.0);
                m[1].strike(1.0, 0.0);
                self.knocks.push(Knock { modes: m, pan: self.rng.bi() * 0.4 });
            }
            if self.theta > 1e4 {
                self.theta -= 1e4;
            }
            let chop_ph = TAU * self.theta * self.blades;
            let chop = 0.55 + 0.45 * chop_ph.cos();
            let turn = (TAU * self.theta).sin();
            self.wphase = (self.wphase + wf * dt).fract();
            self.hphase = (self.hphase + 100.0 * dt).fract();
            let (mut l, mut r) = (0.0, 0.0);
            for c in 0..2 {
                let pk = self.noise[c].pink();
                let w = self.noise[c].white();
                let br = self.noise[c].brown();
                let mut y = self.air_f[c].bp(pk) * g[0] * if self.blades > 0.0 { chop } else { 1.0 };
                if self.blades > 0.0 {
                    y += (self.bpf[c][0].bp(w) * 1.0 + self.bpf[c][1].bp(w) * 0.5) * g[1];
                }
                // Whine: narrow noise around the order plus a faint tonal core.
                y += (self.whine_f[c].bp(w) * 3.0 + (TAU * self.wphase).sin() * 0.1) * g[2];
                let bh = self.bear_f[c][0].run(w).2;
                let bear = self.bear_f[c][1].run(bh).0 * (1.0 + 0.4 * turn);
                y += bear * g[3];
                y += self.thrum_lp[c].lp(br) * (0.6 + 0.4 * turn) * g[4];
                if g[5] > 0.0 {
                    let hs = (TAU * self.hphase).sin();
                    y += (hs + 0.3 * hs * hs * hs) * g[5];
                }
                if c == 0 {
                    l = y;
                } else {
                    r = y;
                }
            }
            for kn in &mut self.knocks {
                let y = kn.modes[0].run(0.0) + kn.modes[1].run(0.0);
                l += y * (1.0 - kn.pan);
                r += y * (1.0 + kn.pan);
            }
            smp[0] += l;
            smp[1] += r;
        }
        self.knocks.retain(|k| k.modes[0].energy() > 1e-10);
        true
    }
}

pub fn motor(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let rpm = spec.num("rpm", 1500.0, rng)?;
    let ref_rpm = spec.f("ref_rpm", 1500.0, rng)?.max(1.0);
    let blades = spec.f("blades", 0.0, rng)?.max(0.0).round();
    let air = spec.f("air", 0.5, rng)?.max(0.0);
    let whine = spec.f("whine", 0.3, rng)?.max(0.0);
    let order = spec.f("order", 24.0, rng)?.max(0.5);
    let bearing = spec.f("bearing", 0.3, rng)?.max(0.0);
    let rattle = spec.f("rattle", 0.1, rng)?.max(0.0);
    let thrum = spec.f("thrum", 0.4, rng)?.max(0.0);
    let hum = spec.f("hum", 0.0, rng)?.max(0.0);
    let wander = spec.f("wander", 0.2, rng)?.clamp(0.0, 1.0);
    let size = spec.f("size", 0.5, rng)?.clamp(0.05, 20.0);
    let sr = b.sr;
    let sv = |f, q| Svf::new(f, q, sr);
    Ok(Box::new(Motor {
        rpm,
        ref_rpm,
        blades,
        air,
        whine,
        order,
        bearing,
        rattle,
        thrum,
        hum,
        wander,
        d_wander: Drift::new(rng.fork()),
        size,
        theta: rng.f(),
        wphase: 0.0,
        hphase: 0.0,
        noise: [Noise::new(rng.fork()), Noise::new(rng.fork())],
        air_f: [sv(500.0, 0.7), sv(500.0, 0.7)],
        bpf: [[sv(100.0, 14.0), sv(200.0, 18.0)], [sv(100.0, 14.0), sv(200.0, 18.0)]],
        whine_f: [sv(1000.0, 45.0), sv(1000.0, 45.0)],
        bear_f: [[sv(3000.0, 0.7), sv(8000.0, 0.7)], [sv(3100.0, 0.7), sv(8200.0, 0.7)]],
        thrum_lp: [OnePole::new(90.0, sr), OnePole::new(95.0, sr)],
        d_whine: Drift::new(rng.fork()),
        d_air: Drift::new(rng.fork()),
        d_jit: Drift::new(rng.fork()),
        knocks: Vec::new(),
        rng: rng.fork(),
        prev: [0.0; 6],
        sr,
    }))
}

// ---------------------------------------------------------------------------------------

struct Pulse {
    t: f32,
    amp: f32,
    tau: f32,
}

/// A pipe as a delay line with a lossy, inverting reflection at its open end.
struct Pipe {
    d: Delay,
    len: f32,
    lp: OnePole,
    r: f32,
}

impl Pipe {
    fn new(length_m: f32, r: f32, damp: f32, sr: f32) -> Pipe {
        let len = (2.0 * length_m / 500.0 * sr).max(4.0);
        Pipe { d: Delay::new(len as usize + 16), len, lp: OnePole::new(damp, sr), r }
    }
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let back = self.lp.lp(self.d.read(self.len));
        let y = x - self.r * back;
        self.d.push(y);
        y
    }
}

pub struct Engine {
    rpm: Num,
    throttle: Num,
    events: Vec<f32>,
    gains: Vec<f32>,
    two_stroke: bool,
    intake: f32,
    mech: f32,
    jitter: f32,
    phase: f32,
    base: f32,
    next_at: f32,
    next_ev: usize,
    pulses: Vec<Pulse>,
    ticks: Vec<(f32, f32)>,
    pipes: [Pipe; 2],
    side: Pipe,
    muffle: [Svf; 2],
    muffle2: [Svf; 2],
    cut: f32,
    turb: f32,
    chamber: Svf,
    chamber_g: f32,
    in_f: [Svf; 2],
    body: Vec<Mode>,
    tick_modes: Vec<Mode>,
    dc: [DcBlock; 2],
    noise: [Noise; 2],
    d_rough: Drift,
    rng: Rng,
    size: f32,
    in_env: f32,
    sr: f32,
}

impl Gen for Engine {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let dt = 1.0 / self.sr;
        let bdt = n as f32 * dt;
        let rpm = cx.get(&self.rpm).max(0.0) * cx.pitch;
        let thr = cx.get(&self.throttle).clamp(0.0, 1.0);
        let rough = self.d_rough.next(2.0, bdt);
        // Engine cycles per second (4-stroke: two revolutions).
        let cyc = rpm / 60.0 / if self.two_stroke { 1.0 } else { 2.0 } * (1.0 + 0.006 * rough * self.jitter);
        let s = (rpm / 3000.0).clamp(0.0, 3.0);
        // The exhaust pressure pulse lasts a good part of the firing interval (the valve
        // stays open ~1/4 of a cycle): at idle a soft low thud, at speed a buzz. Short
        // clicks here are what make engines sound like a synthesizer.
        let ncyl_f = self.events.len().max(1) as f32;
        let fire = (cyc * ncyl_f).max(1.0);
        let tau = (0.16 / fire).clamp(0.0006, 0.009) * self.size.sqrt();
        // The muffler opens up with revs and load.
        let cut = self.cut * (0.22 + 0.78 * (s / 1.6).min(1.0)) * (0.65 + 0.35 * thr);
        for (i, f) in self.muffle.iter_mut().chain(self.muffle2.iter_mut()).enumerate() {
            f.set(cut * if i % 2 == 0 { 1.0 } else { 1.06 }, 0.7, self.sr);
        }
        let intake_g = self.intake * (0.15 + thr) * (0.2 + s) * 0.08;
        let mech_g = self.mech * (0.3 + s) * 0.25;
        let ncyl = self.events.len();
        for smp in out.iter_mut() {
            if cyc > 0.0 {
                self.phase += cyc * dt;
                while self.phase >= self.next_at {
                    let k = self.next_ev;
                    let misfire = self.rng.chance(0.004 * self.jitter * (1.0 - thr));
                    if !misfire && self.pulses.len() < 32 {
                        let amp = self.gains[k] * (0.35 + 0.65 * thr) * (1.0 + self.jitter * 0.35 * self.rng.gauss()).max(0.2);
                        // Cycle-to-cycle combustion varies: a few % of the firing interval.
                        let delay = self.rng.f() * self.jitter * 0.05 / fire;
                        self.pulses.push(Pulse { t: -delay, amp, tau: tau * (1.0 + 0.15 * self.rng.bi()) });
                        // A valve tick half a firing interval later.
                        self.ticks.push((-(0.5 / (cyc * ncyl as f32).max(1.0)), 0.5 + 0.5 * self.rng.f()));
                    }
                    self.next_ev += 1;
                    if self.next_ev == ncyl {
                        self.next_ev = 0;
                        self.base += 1.0;
                    }
                    self.next_at = self.base + self.events[self.next_ev];
                }
                if self.phase > 1000.0 {
                    self.phase -= 1000.0;
                    self.base -= 1000.0;
                    self.next_at -= 1000.0;
                }
            }
            // Pressure into the exhaust: gamma-shaped pulses plus combustion noise.
            let mut x = 0.0;
            let mut nz = 0.0;
            for p in &mut self.pulses {
                if p.t >= 0.0 {
                    let u = p.t / p.tau;
                    x += p.amp * u * (1.0 - u).exp();
                    nz += p.amp * (-p.t / (p.tau * 1.5)).exp();
                }
                p.t += dt;
            }
            self.pulses.retain(|p| p.t < p.tau * 12.0);
            let w0 = self.noise[0].pink();
            let w1 = self.noise[1].pink();
            // Gas rushing out: turbulence that swells with every pulse (the burble).
            self.turb += (x.abs() - self.turb) * 0.004;
            let src = x + nz * w0 * 0.25 + self.turb * w1 * 0.5;
            let a = self.pipes[0].run(src);
            let b = self.pipes[1].run(a * 0.7 + src * 0.3);
            let c = self.side.run(src);
            let ex = b + c * 0.35;
            let m0 = self.muffle2[0].run(self.muffle[0].run(ex).0).0;
            let m1 = self.muffle2[1].run(self.muffle[1].run(ex + w0 * nz * 0.05).0).0;
            let ch = self.chamber.bp(ex) * self.chamber_g;
            // Intake: noise breathing with the pulses.
            self.in_env += (x - self.in_env) * 0.01;
            let ia = self.in_f[0].bp(w0) * self.in_env * intake_g * 6.0;
            let ib = self.in_f[1].bp(w1) * self.in_env * intake_g * 6.0;
            // Block and valve train.
            let mut blk = 0.0;
            for m in &mut self.body {
                blk += m.run(x * 0.02);
            }
            let mut tk = 0.0;
            for t in &mut self.ticks {
                if t.0 < 0.0 && t.0 + dt >= 0.0 {
                    for m in &mut self.tick_modes {
                        m.strike(t.1 * mech_g * 0.05, 0.0);
                    }
                }
                t.0 += dt;
            }
            self.ticks.retain(|t| t.0 < 0.0);
            for m in &mut self.tick_modes {
                tk += m.run(0.0);
            }
            let l = self.dc[0].run(m0 * 0.5 + ch + ia + blk + tk);
            let r = self.dc[1].run(m1 * 0.5 + ch * 0.8 + ib + blk * 0.9 + tk * 0.8);
            smp[0] += l;
            smp[1] += r;
        }
        true
    }
}

pub fn engine(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let rpm = spec.num("rpm", 900.0, rng)?;
    let throttle = spec.num("throttle", 0.3, rng)?;
    let cylinders = (spec.f("cylinders", 4.0, rng)? as usize).clamp(1, 12);
    let two_stroke = spec.bool("two_stroke", false)?;
    let exhaust = spec.f("exhaust", 1.6, rng)?.clamp(0.1, 6.0);
    let muffler = spec.f("muffler", 0.5, rng)?.clamp(0.0, 1.0);
    let intake = spec.f("intake", 0.4, rng)?.max(0.0);
    let mech = spec.f("mech", 0.4, rng)?.max(0.0);
    let jitter = spec.f("jitter", 0.3, rng)?.clamp(0.0, 1.0);
    let uneven = spec.f("uneven", 0.0, rng)?.clamp(0.0, 1.0);
    let body = spec.f("body", 900.0, rng)?;
    let size = spec.f("size", 1.0, rng)?.clamp(0.3, 3.0);
    let sr = b.sr;
    let mut events: Vec<f32> = (0..cylinders).map(|k| (k as f32 + uneven * 0.35 * rng.bi()) / cylinders as f32).map(|e| e.rem_euclid(1.0)).collect();
    events.sort_by(|a, b| a.total_cmp(b));
    let gains = (0..cylinders).map(|_| 0.8 + 0.4 * rng.f()).collect();
    let damp = 1500.0 + 5000.0 * (1.0 - muffler);
    let cut = (350.0 + 3500.0 * (1.0 - muffler).powi(2)) / size.sqrt();
    let body_modes = [1.0, 1.58, 2.37, 3.1].iter().map(|r| Mode::new(body * r * (1.0 + 0.03 * rng.bi()) / size.sqrt(), 0.06, 0.4 / r, sr)).collect();
    let tick_modes = [2.1, 3.4, 5.3].iter().map(|r| Mode::new(body * r * (1.0 + 0.04 * rng.bi()), 0.012, 1.0 / r, sr)).collect();
    Ok(Box::new(Engine {
        rpm,
        throttle,
        events,
        gains,
        two_stroke,
        intake,
        mech,
        jitter,
        phase: 0.0,
        base: 0.0,
        next_at: 0.0,
        next_ev: 0,
        pulses: Vec::new(),
        ticks: Vec::new(),
        pipes: [Pipe::new(exhaust * 0.35, 0.55, damp, sr), Pipe::new(exhaust, 0.7 - muffler * 0.25, damp, sr)],
        side: Pipe::new(exhaust * 0.61, 0.5, damp * 0.7, sr),
        muffle: [Svf::new(cut, 0.7, sr), Svf::new(cut * 1.06, 0.7, sr)],
        muffle2: [Svf::new(cut, 0.7, sr), Svf::new(cut * 1.06, 0.7, sr)],
        cut,
        turb: 0.0,
        chamber: Svf::new(cut * 0.45 * (1.0 + 0.1 * rng.bi()), 2.5, sr),
        chamber_g: 0.2 + 0.3 * muffler,
        in_f: [Svf::new(1400.0 * (1.0 + 0.2 * rng.bi()), 1.5, sr), Svf::new(1900.0, 1.5, sr)],
        body: body_modes,
        tick_modes,
        dc: [DcBlock::default(), DcBlock::default()],
        noise: [Noise::new(rng.fork()), Noise::new(rng.fork())],
        d_rough: Drift::new(rng.fork()),
        rng: rng.fork(),
        size,
        in_env: 0.0,
        sr,
    }))
}
