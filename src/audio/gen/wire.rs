//! Dispersive wires and springs, and resonating tubes.
//!
//! `wire`: strike a long tensioned steel wire (or a spring) and the high frequencies race
//! ahead of the low ones: the click arrives smeared into a falling "pew", and every round
//! trip along the wire smears it again. Film blasters were recorded exactly like this
//! (hitting a radio tower's guy-wire). Modelled as a chain of first-order all-passes
//! (frequency-dependent delay) inside a lossy feedback loop.
//!
//! `tube`: a pipe excited by turbulent air (optionally chopped by a rotor): the delay-line
//! resonator of an open or closed tube. Whistles, steam, pipes, sirens, bottles blown.

use super::super::dsp::{contact, Allpass1, DcBlock, Delay, Drift, Noise, OnePole};
use super::super::patch::{Build, Cx, Gen, Num, Spec};
use anyhow::{bail, Result};
use std::f32::consts::TAU;

pub const WIRE_DOC: &str = "A struck tensioned wire or spring: dispersion turns a hit into a falling chirp (\"pew\") that repeats as it travels the wire — lasers, blasters, zaps, springs, ricochets, cable twangs. stages: dispersion length (20..600, default 160; more = longer chirp). coef: 0.5..0.97 dispersion strength (default 0.82; higher = slower, lower-reaching sweep; may move: curves for warbles). loop: seconds per round trip (default 0.035; 0 = a single chirp). feedback: 0..0.95 strength of each return (default 0.45). damp: low-pass in the loop (Hz, default 7000). excite: click (hard hit), burst (scrape/zap), pluck (soft) — default click. burst: noise burst length in s (default 0.004). hardness: 0..1 of the hit (default 0.8). bright: 0..1 high-pass of the result (removes the low thud; default 0.5).";

pub const TUBE_DOC: &str = "A tube resonating on turbulent air: whistles, steam escaping a pipe, blown bottles, organ-pipe drones, mechanical sirens (chop). freq: resonance in Hz (may move: curves, \"$param\"). feedback: 0..0.995 how pure the tone (default 0.95). closed: true for a stopped pipe (odd harmonics, hollower). breath: 0..1 air noise driving it (default 0.6). chop: 0..1 how much a rotor chops the air at freq (sirens, reeds; default 0). damp: loop low-pass in Hz (default 5000). jitter: 0..1 pitch wobble of turbulence (default 0.3). wander: 0..1 slow pitch drift (a rotor or breath never holds still; default 0.3). level: Num linear multiplier (default 1).";

pub struct Wire {
    aps: [Vec<Allpass1>; 2],
    coef: Num,
    cur: f32,
    line: [Delay; 2],
    loop_len: f32,
    feedback: f32,
    damp: [OnePole; 2],
    hp: [OnePole; 2],
    bright: f32,
    excite: u8,
    burst: f32,
    width: f32,
    noise: Noise,
    gain: f32,
    t: f32,
    quiet: f32,
    sr: f32,
}

impl Gen for Wire {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let dt = 1.0 / self.sr;
        let c = cx.get(&self.coef).clamp(0.3, 0.985);
        if (c - self.cur).abs() > 1e-5 {
            self.cur = c;
            for (side, chain) in self.aps.iter_mut().enumerate() {
                let k = if side == 0 { 1.0 } else { 0.995 };
                for ap in chain.iter_mut() {
                    ap.a = -c * k;
                }
            }
        }
        let mut peak = 0.0f32;
        for s in out.iter_mut() {
            let x = match self.excite {
                0 => contact(self.t, self.width) * 2.0 / (self.width * self.sr).max(1.0),
                1 => {
                    if self.t < self.burst {
                        self.noise.white() * (1.0 - self.t / self.burst) * 0.6
                    } else {
                        0.0
                    }
                }
                _ => contact(self.t, self.width * 6.0) * 2.0 / (self.width * 6.0 * self.sr).max(1.0),
            };
            let mut y = [0.0f32; 2];
            for ch in 0..2 {
                let back = if self.feedback > 0.0 { self.damp[ch].lp(self.line[ch].read(self.loop_len * if ch == 0 { 1.0 } else { 1.013 })) * self.feedback } else { 0.0 };
                let mut v = x + back;
                for ap in self.aps[ch].iter_mut() {
                    v = ap.run(v);
                }
                if self.feedback > 0.0 {
                    self.line[ch].push(v);
                }
                y[ch] = v - self.hp[ch].lp(v) * self.bright;
            }
            s[0] += y[0] * self.gain;
            s[1] += y[1] * self.gain;
            peak = peak.max(y[0].abs());
            self.t += dt;
        }
        let excited = self.t < self.burst.max(self.width * 6.0) + 0.01;
        if peak < 1e-5 && !excited {
            self.quiet += n as f32 * dt;
        } else {
            self.quiet = 0.0;
        }
        excited || self.quiet < 0.15
    }
}

pub fn wire(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let stages = (spec.f("stages", 160.0, rng)? as usize).clamp(4, 800);
    let coef = spec.num("coef", 0.82, rng)?;
    let loop_s = spec.f("loop", 0.035, rng)?.clamp(0.0, 1.0);
    let feedback = spec.f("feedback", 0.45, rng)?.clamp(0.0, 0.95);
    let damp = spec.f("damp", 7000.0, rng)?;
    let excite = match spec.str("excite", "click")?.as_str() {
        "click" => 0,
        "burst" => 1,
        "pluck" => 2,
        e => bail!("{}: excite '{e}' (click, burst, pluck)", spec.what),
    };
    let burst = spec.f("burst", 0.004, rng)?.max(0.0005);
    let hardness = spec.f("hardness", 0.8, rng)?.clamp(0.0, 1.0);
    let bright = spec.f("bright", 0.5, rng)?.clamp(0.0, 1.0);
    let sr = b.sr;
    let c0 = coef.first().clamp(0.3, 0.985);
    // Overall level: the chirp spreads the hit over its group delay.
    let spread = (stages as f32 * (1.0 + c0) / (1.0 - c0)).sqrt();
    let chain = |k: f32| (0..stages).map(|_| { let mut ap = Allpass1::default(); ap.a = -c0 * k; ap }).collect::<Vec<_>>();
    let len = (loop_s * sr).max(2.0);
    Ok(Box::new(Wire {
        aps: [chain(1.0), chain(0.995)],
        coef,
        cur: c0,
        line: [Delay::new(len as usize + 64), Delay::new(len as usize + 64)],
        loop_len: len,
        feedback: if loop_s > 0.0 { feedback } else { 0.0 },
        damp: [OnePole::new(damp, sr), OnePole::new(damp * 0.93, sr)],
        hp: [OnePole::new(300.0, sr), OnePole::new(300.0, sr)],
        bright,
        excite,
        burst,
        width: 0.00008 + (1.0 - hardness) * 0.0008,
        noise: Noise::new(rng.fork()),
        gain: spread * if excite == 1 { 0.05 } else { 0.25 },
        t: 0.0,
        quiet: 0.0,
        sr,
    }))
}

pub struct Tube {
    freq: Num,
    feedback: f32,
    closed: bool,
    breath: f32,
    chop: f32,
    jitter: f32,
    wander: f32,
    dw: Drift,
    level: Num,
    line: [Delay; 2],
    lp: [OnePole; 2],
    dc: [DcBlock; 2],
    noise: [Noise; 2],
    d: Drift,
    phase: f32,
    sr: f32,
}

impl Gen for Tube {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        let n = out.len();
        let dt = 1.0 / self.sr;
        let wob = self.d.next(6.0, n as f32 * dt);
        let slow = self.dw.next(0.25, n as f32 * dt);
        let f = (cx.get(&self.freq) * cx.pitch * (1.0 + 0.006 * self.jitter * wob + 0.02 * self.wander * slow)).clamp(20.0, self.sr * 0.2);
        // Open: round trip = one period; closed (inverting): half a period.
        let len = if self.closed { self.sr / f * 0.5 } else { self.sr / f };
        let g = self.feedback * if self.closed { -1.0 } else { 1.0 };
        let lvl = cx.get(&self.level).max(0.0) * (1.0 - self.feedback).sqrt() * 1.2;
        for s in out.iter_mut() {
            self.phase = (self.phase + f * dt).fract();
            let ch = 0.5 + 0.5 * (TAU * self.phase).cos();
            let env = (1.0 - self.chop) + self.chop * ch * ch * 2.0;
            // A rotor lets air through in pulses (the pressure itself), plus turbulence.
            let pulse = self.chop * (ch * ch * 2.0 - 0.75) * 1.2;
            for c in 0..2 {
                let x = (self.noise[c].white() * env * (1.0 - 0.6 * self.chop) + pulse) * self.breath * 0.3;
                let back = self.lp[c].lp(self.line[c].read(len * if c == 0 { 1.0 } else { 1.002 }));
                let y = x + g * back;
                self.line[c].push(y);
                // Mostly the resonance; a little of the raw turbulence.
                s[c] += self.dc[c].run(back * g.signum() + x * 0.12) * lvl;
            }
        }
        true
    }
}

pub fn tube(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let rng = &mut b.rng;
    let freq = spec.num("freq", 440.0, rng)?;
    let feedback = spec.f("feedback", 0.95, rng)?.clamp(0.0, 0.995);
    let closed = spec.bool("closed", false)?;
    let breath = spec.f("breath", 0.6, rng)?.max(0.0);
    let chop = spec.f("chop", 0.0, rng)?.clamp(0.0, 1.0);
    let damp = spec.f("damp", 5000.0, rng)?;
    let jitter = spec.f("jitter", 0.3, rng)?.max(0.0);
    let wander = spec.f("wander", 0.3, rng)?.max(0.0);
    let level = spec.num("level", 1.0, rng)?;
    let sr = b.sr;
    let max = (sr / 20.0) as usize + 16;
    Ok(Box::new(Tube {
        freq,
        feedback,
        closed,
        breath,
        chop,
        jitter,
        wander,
        dw: Drift::new(rng.fork()),
        level,
        line: [Delay::new(max), Delay::new(max)],
        lp: [OnePole::new(damp, sr), OnePole::new(damp * 0.95, sr)],
        dc: [DcBlock::default(), DcBlock::default()],
        noise: [Noise::new(rng.fork()), Noise::new(rng.fork())],
        d: Drift::new(rng.fork()),
        phase: rng.f(),
        sr,
    }))
}
