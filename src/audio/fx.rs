//! Effects on a whole patch (`"fx": [...]`), after its layers are summed:
//!
//! - `eq`: `{"type": "eq", "bands": [["hp", 80], ["peak", 2500, 1.2, 4]]}` (filters as in layers)
//! - `drive`: `{"type": "drive", "amount": 1.5, "tone": 6000}` saturation, then a low-pass
//! - `comp`: `{"type": "comp", "threshold": -18, "ratio": 4, "attack": 0.005, "release": 0.12, "makeup": 4}`
//! - `room`: `{"type": "room", "size": 4, "wet": 0.3, "damp": 0.5}` early reflections of a
//!   space of `size` metres: the sound happened *somewhere* (the mixer's reverb adds the tail)
//! - `delay`: `{"type": "delay", "time": 0.32, "feedback": 0.35, "wet": 0.25, "tone": 3000}` echoes

use super::dsp::{db, saturate, Delay, Diffuser, OnePole};
use super::patch::{Build, Filters, Num, Params, Spec};
use anyhow::{bail, Result};
use serde_json::Value;

pub trait Effect: Send {
    fn run(&mut self, buf: &mut [[f32; 2]], t: f32, params: &Params);
    /// Seconds it keeps sounding after its input stops.
    fn tail(&self) -> f32 {
        0.0
    }
}

pub const FX_DOC: &str = "eq {bands}, drive {amount, tone}, comp {threshold, ratio, attack, release, makeup}, room {size, wet, damp}, delay {time, feedback, wet, tone}";

pub fn build(v: &Value, b: &mut Build, what: &str) -> Result<Box<dyn Effect>> {
    let s = Spec::new(v, what)?;
    let kind = s.str("type", "")?;
    let rng = &mut b.rng;
    let sr = b.sr;
    let fx: Box<dyn Effect> = match kind.as_str() {
        "eq" => {
            let bands = s.get("bands").ok_or_else(|| anyhow::anyhow!("{what}: eq wants \"bands\""))?;
            Box::new(Eq { f: Filters::parse(bands, rng, sr)?, sr })
        }
        "drive" => Box::new(Drive { amount: s.num("amount", 1.0, rng)?, lp: [OnePole::new(s.f("tone", 12000.0, rng)?, sr), OnePole::new(s.f("tone", 12000.0, rng)?, sr)] }),
        "comp" => Box::new(Comp {
            threshold: s.f("threshold", -18.0, rng)?,
            ratio: s.f("ratio", 4.0, rng)?.max(1.0),
            att: 1.0 - (-1.0 / (s.f("attack", 0.005, rng)?.max(1e-4) * sr)).exp(),
            rel: 1.0 - (-1.0 / (s.f("release", 0.12, rng)?.max(1e-3) * sr)).exp(),
            makeup: db(s.f("makeup", 0.0, rng)?),
            env: 0.0,
        }),
        "room" => {
            let size = s.f("size", 4.0, rng)?.clamp(0.5, 60.0);
            let wet = s.f("wet", 0.3, rng)?;
            let damp = s.f("damp", 0.5, rng)?.clamp(0.0, 1.0);
            let mut taps = [Vec::new(), Vec::new()];
            // First- and second-order reflections: paths 0.4..2.5 × the size.
            for (c, side) in taps.iter_mut().enumerate() {
                for i in 0..9 {
                    let path = size * (0.35 + rng.f() * (0.4 + i as f32 * 0.25));
                    let d = (path / 343.0 * sr) as usize + 1;
                    let g = (1.0 / (1.0 + path * 0.35)) * if (i + c) % 2 == 0 { 1.0 } else { -0.8 };
                    side.push((d, g));
                }
            }
            let maxd = taps.iter().flatten().map(|t| t.0).max().unwrap_or(1) + 4;
            let cut = 9000.0 * (1.0 - damp * 0.8);
            Box::new(Room {
                line: Delay::new(maxd),
                taps,
                wet,
                lp: [OnePole::new(cut, sr), OnePole::new(cut, sr)],
                diff: [Diffuser::new((0.0047 * sr) as usize, 0.6), Diffuser::new((0.0061 * sr) as usize, 0.6)],
                tail: size / 343.0 * 3.0 + 0.05,
            })
        }
        "delay" => {
            let time = s.f("time", 0.3, rng)?.clamp(0.001, 4.0);
            let len = (time * sr) as usize + 4;
            let tone = s.f("tone", 4000.0, rng)?;
            let feedback = s.f("feedback", 0.35, rng)?.clamp(0.0, 0.95);
            Box::new(Echo {
                line: [Delay::new(len + 8), Delay::new(len + 8)],
                d: time * sr,
                feedback,
                wet: s.f("wet", 0.25, rng)?,
                lp: [OnePole::new(tone, sr), OnePole::new(tone, sr)],
                tail: time * (1.0 + (60.0 / (-20.0 * feedback.max(0.01).log10())).min(20.0)),
            })
        }
        "" => bail!("{what}: missing \"type\" ({FX_DOC})"),
        k => bail!("{what}: unknown effect '{k}' ({FX_DOC})"),
    };
    s.finish()?;
    Ok(fx)
}

struct Eq {
    f: Filters,
    sr: f32,
}

impl Effect for Eq {
    fn run(&mut self, buf: &mut [[f32; 2]], t: f32, params: &Params) {
        self.f.run(buf, t, params, self.sr);
    }
}

struct Drive {
    amount: Num,
    lp: [OnePole; 2],
}

impl Effect for Drive {
    fn run(&mut self, buf: &mut [[f32; 2]], t: f32, params: &Params) {
        let a = self.amount.at(t, params);
        for s in buf {
            for c in 0..2 {
                s[c] = self.lp[c].lp(saturate(s[c], a));
            }
        }
    }
}

struct Comp {
    threshold: f32,
    ratio: f32,
    att: f32,
    rel: f32,
    makeup: f32,
    env: f32,
}

impl Effect for Comp {
    fn run(&mut self, buf: &mut [[f32; 2]], _t: f32, _p: &Params) {
        for s in buf {
            let x = s[0].abs().max(s[1].abs());
            let k = if x > self.env { self.att } else { self.rel };
            self.env += (x - self.env) * k;
            let over = super::dsp::to_db(self.env) - self.threshold;
            let g = if over > 0.0 { db(-over * (1.0 - 1.0 / self.ratio)) } else { 1.0 } * self.makeup;
            s[0] *= g;
            s[1] *= g;
        }
    }
}

struct Room {
    line: Delay,
    taps: [Vec<(usize, f32)>; 2],
    wet: f32,
    lp: [OnePole; 2],
    diff: [Diffuser; 2],
    tail: f32,
}

impl Effect for Room {
    fn run(&mut self, buf: &mut [[f32; 2]], _t: f32, _p: &Params) {
        for s in buf {
            self.line.push((s[0] + s[1]) * 0.5);
            for c in 0..2 {
                let mut r = 0.0;
                for &(d, g) in &self.taps[c] {
                    r += self.line.tap(d) * g;
                }
                let r = self.diff[c].run(self.lp[c].lp(r));
                s[c] += r * self.wet * 0.5;
            }
        }
    }
    fn tail(&self) -> f32 {
        self.tail
    }
}

struct Echo {
    line: [Delay; 2],
    d: f32,
    feedback: f32,
    wet: f32,
    lp: [OnePole; 2],
    tail: f32,
}

impl Effect for Echo {
    fn run(&mut self, buf: &mut [[f32; 2]], _t: f32, _p: &Params) {
        for s in buf {
            // Ping-pong: each side feeds the other.
            let (a, b) = (self.line[0].read(self.d), self.line[1].read(self.d * 1.07));
            let (fa, fb) = (self.lp[0].lp(a), self.lp[1].lp(b));
            self.line[0].push(s[0] + fb * self.feedback);
            self.line[1].push(s[1] + fa * self.feedback);
            s[0] += a * self.wet;
            s[1] += b * self.wet;
        }
    }
    fn tail(&self) -> f32 {
        self.tail
    }
}
