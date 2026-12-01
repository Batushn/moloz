//! Signal-processing parts every generator and the mixer build on: random numbers,
//! smoothing, filters (biquad, state-variable, one-pole), coloured noise, modal resonators,
//! delay lines, slow random drift, saturation.
//!
//! All of it is per-sample, allocation-free after construction, and stable when its
//! parameters change every block.

use std::f32::consts::{PI, TAU};

/// Decibels to a linear gain.
#[inline]
pub fn db(x: f32) -> f32 {
    10f32.powf(x / 20.0)
}

/// A linear gain to decibels (floored at -120).
#[inline]
pub fn to_db(x: f32) -> f32 {
    20.0 * x.abs().max(1e-6).log10()
}

/// Semitones to a frequency ratio.
#[inline]
pub fn semis(x: f32) -> f32 {
    2f32.powf(x / 12.0)
}

/// A small, fast random generator (PCG-like). Every sound instance has its own, seeded at
/// trigger time, so no two plays are the same and offline renders are reproducible.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut r = Rng(seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) | 1);
        r.next();
        r
    }
    #[inline]
    pub fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let x = ((self.0 >> 18) ^ self.0) >> 27;
        let rot = (self.0 >> 59) as u32;
        (x as u32).rotate_right(rot)
    }
    /// 0..1
    #[inline]
    pub fn f(&mut self) -> f32 {
        (self.next() >> 8) as f32 * (1.0 / 16_777_216.0)
    }
    /// -1..1
    #[inline]
    pub fn bi(&mut self) -> f32 {
        self.f() * 2.0 - 1.0
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
    /// Roughly normal (mean 0, deviation 1).
    pub fn gauss(&mut self) -> f32 {
        (self.f() + self.f() + self.f() + self.f() - 2.0) * 1.732
    }
    pub fn chance(&mut self, p: f32) -> bool {
        self.f() < p
    }
    pub fn below(&mut self, n: usize) -> usize {
        ((self.f() * n as f32) as usize).min(n.saturating_sub(1))
    }
    /// A new generator split off this one (for sub-parts that need their own stream).
    pub fn fork(&mut self) -> Rng {
        Rng::new(((self.next() as u64) << 32) | self.next() as u64)
    }
    /// Seconds until the next event of a Poisson process with `rate` events per second.
    pub fn exp_interval(&mut self, rate: f32) -> f32 {
        -(1.0 - self.f()).max(1e-9).ln() / rate.max(1e-6)
    }
}

/// One-pole smoothing of a control value (no zipper noise). `time` is the 63% time.
#[derive(Clone, Debug)]
pub struct Smooth {
    pub value: f32,
    pub target: f32,
    k: f32,
}

impl Smooth {
    pub fn new(value: f32, time: f32, sr: f32) -> Self {
        let mut s = Smooth { value, target: value, k: 1.0 };
        s.set_time(time, sr);
        s
    }
    pub fn set_time(&mut self, time: f32, sr: f32) {
        self.k = if time <= 0.0 { 1.0 } else { 1.0 - (-1.0 / (time * sr)).exp() };
    }
    #[inline]
    pub fn next(&mut self) -> f32 {
        self.value += (self.target - self.value) * self.k;
        self.value
    }
    /// Advances `n` samples at once (control rate).
    pub fn skip(&mut self, n: usize) -> f32 {
        let k = 1.0 - (1.0 - self.k).powi(n as i32);
        self.value += (self.target - self.value) * k;
        self.value
    }
}

/// One-pole low-pass (and high-pass as `x - lp`).
#[derive(Clone, Debug, Default)]
pub struct OnePole {
    pub z: f32,
    a: f32,
}

impl OnePole {
    pub fn new(freq: f32, sr: f32) -> Self {
        let mut f = OnePole { z: 0.0, a: 1.0 };
        f.set(freq, sr);
        f
    }
    pub fn set(&mut self, freq: f32, sr: f32) {
        self.a = 1.0 - (-TAU * freq.clamp(1.0, sr * 0.49) / sr).exp();
    }
    #[inline]
    pub fn lp(&mut self, x: f32) -> f32 {
        self.z += (x - self.z) * self.a;
        self.z
    }
    #[inline]
    pub fn hp(&mut self, x: f32) -> f32 {
        x - self.lp(x)
    }
}

/// Removes DC (a 10 Hz high-pass).
#[derive(Clone, Debug, Default)]
pub struct DcBlock {
    x1: f32,
    y1: f32,
}

impl DcBlock {
    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + 0.9987 * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

/// The filter shapes of `Biquad`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Lowpass,
    Highpass,
    /// Band-pass with 0 dB at the centre.
    Bandpass,
    Notch,
    /// Bell with `gain` dB.
    Peak,
    LowShelf,
    HighShelf,
    Allpass,
}

impl Shape {
    pub fn named(s: &str) -> Option<Shape> {
        Some(match s {
            "lp" | "lowpass" => Shape::Lowpass,
            "hp" | "highpass" => Shape::Highpass,
            "bp" | "bandpass" => Shape::Bandpass,
            "notch" => Shape::Notch,
            "peak" | "bell" => Shape::Peak,
            "lowshelf" | "ls" => Shape::LowShelf,
            "highshelf" | "hs" => Shape::HighShelf,
            "allpass" | "ap" => Shape::Allpass,
            _ => return None,
        })
    }
}

/// RBJ cookbook biquad, transposed direct form II.
#[derive(Clone, Debug)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Default for Biquad {
    fn default() -> Self {
        Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 }
    }
}

impl Biquad {
    pub fn new(shape: Shape, freq: f32, q: f32, gain_db: f32, sr: f32) -> Self {
        let mut b = Biquad::default();
        b.set(shape, freq, q, gain_db, sr);
        b
    }
    pub fn set(&mut self, shape: Shape, freq: f32, q: f32, gain_db: f32, sr: f32) {
        let w = TAU * freq.clamp(5.0, sr * 0.49) / sr;
        let (s, c) = w.sin_cos();
        let q = q.max(0.05);
        let alpha = s / (2.0 * q);
        let a = 10f32.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match shape {
            Shape::Lowpass => ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
            Shape::Highpass => ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
            Shape::Bandpass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
            Shape::Notch => (1.0, -2.0 * c, 1.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
            Shape::Allpass => (1.0 - alpha, -2.0 * c, 1.0 + alpha, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
            Shape::Peak => (1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a),
            Shape::LowShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (a * ((a + 1.0) - (a - 1.0) * c + sq), 2.0 * a * ((a - 1.0) - (a + 1.0) * c), a * ((a + 1.0) - (a - 1.0) * c - sq), (a + 1.0) + (a - 1.0) * c + sq, -2.0 * ((a - 1.0) + (a + 1.0) * c), (a + 1.0) + (a - 1.0) * c - sq)
            }
            Shape::HighShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (a * ((a + 1.0) + (a - 1.0) * c + sq), -2.0 * a * ((a - 1.0) + (a + 1.0) * c), a * ((a + 1.0) + (a - 1.0) * c - sq), (a + 1.0) - (a - 1.0) * c + sq, 2.0 * ((a - 1.0) - (a + 1.0) * c), (a + 1.0) - (a - 1.0) * c - sq)
            }
        };
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }
    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// State-variable filter (Simper/Cytomic): cheap to retune every sample, so use it for
/// swept filters (wind, engines, wah). `run` returns (low, band, high).
#[derive(Clone, Debug, Default)]
pub struct Svf {
    ic1: f32,
    ic2: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    k: f32,
}

impl Svf {
    pub fn new(freq: f32, q: f32, sr: f32) -> Self {
        let mut f = Svf::default();
        f.set(freq, q, sr);
        f
    }
    #[inline]
    pub fn set(&mut self, freq: f32, q: f32, sr: f32) {
        let g = (PI * freq.clamp(5.0, sr * 0.48) / sr).tan();
        self.k = 1.0 / q.max(0.05);
        self.a1 = 1.0 / (1.0 + g * (g + self.k));
        self.a2 = g * self.a1;
        self.a3 = g * self.a2;
    }
    #[inline]
    pub fn run(&mut self, x: f32) -> (f32, f32, f32) {
        let v3 = x - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        (v2, v1, x - self.k * v1 - v2)
    }
    /// Band-pass normalised to 0 dB at the centre.
    #[inline]
    pub fn bp(&mut self, x: f32) -> f32 {
        let k = self.k;
        self.run(x).1 * k
    }
}

/// White, pink and brown noise from one generator.
#[derive(Clone, Debug)]
pub struct Noise {
    pub rng: Rng,
    b: [f32; 7],
    brown: f32,
}

impl Noise {
    pub fn new(rng: Rng) -> Self {
        Noise { rng, b: [0.0; 7], brown: 0.0 }
    }
    #[inline]
    pub fn white(&mut self) -> f32 {
        self.rng.bi()
    }
    /// Pink (-3 dB/octave), Paul Kellet's filter; about the level of `white`.
    #[inline]
    pub fn pink(&mut self) -> f32 {
        let w = self.rng.bi();
        let b = &mut self.b;
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.96900 * b[2] + w * 0.1538520;
        b[3] = 0.86650 * b[3] + w * 0.3104856;
        b[4] = 0.55000 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.0168980;
        let p = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115926;
        p * 0.2
    }
    /// Brown (-6 dB/octave), a leaky integrator; about the level of `white`.
    #[inline]
    pub fn brown(&mut self) -> f32 {
        self.brown = (self.brown * 0.996 + self.rng.bi() * 0.06).clamp(-1.0, 1.0);
        self.brown * 2.0
    }
    /// 0 = white, 1 = pink, 2 = brown, fractional values blend.
    pub fn colour(&mut self, c: f32) -> f32 {
        if c <= 0.0 {
            self.white()
        } else if c < 1.0 {
            let w = self.white();
            let p = self.pink();
            w + (p - w) * c
        } else if c < 2.0 {
            let p = self.pink();
            let b = self.brown();
            p + (b - p) * (c - 1.0)
        } else {
            self.brown()
        }
    }
}

/// Smooth random drift in -1..1 at about `rate` changes per second (cubic-interpolated
/// value noise). Use it for anything that should never be perfectly still: pitch wander,
/// gusts, flicker, a machine's load.
#[derive(Clone, Debug)]
pub struct Drift {
    rng: Rng,
    pts: [f32; 4],
    phase: f32,
}

impl Drift {
    pub fn new(mut rng: Rng) -> Self {
        let pts = [rng.bi(), rng.bi(), rng.bi(), rng.bi()];
        Drift { rng, pts, phase: 0.0 }
    }
    /// Advances by `dt` seconds at `rate` Hz and returns the value.
    #[inline]
    pub fn next(&mut self, rate: f32, dt: f32) -> f32 {
        self.phase += rate * dt;
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            self.pts = [self.pts[1], self.pts[2], self.pts[3], self.rng.bi()];
        }
        let [p0, p1, p2, p3] = self.pts;
        let t = self.phase;
        // Catmull-Rom
        let v = 0.5 * ((2.0 * p1) + (-p0 + p2) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t);
        v.clamp(-1.0, 1.0)
    }
}

/// One mode of vibration: a decaying complex phasor `z ← z·r·e^{iω} + x`. The output is
/// the imaginary part (a damped sine when struck). Retuning is click-free.
#[derive(Clone, Debug, Default)]
pub struct Mode {
    re: f32,
    im: f32,
    cr: f32,
    ci: f32,
    pub gain: f32,
}

impl Mode {
    /// `decay` is the time (s) to fall 60 dB.
    pub fn new(freq: f32, decay: f32, gain: f32, sr: f32) -> Self {
        let mut m = Mode { gain, ..Default::default() };
        m.tune(freq, decay, sr);
        m
    }
    pub fn tune(&mut self, freq: f32, decay: f32, sr: f32) {
        let r = if decay <= 0.0 { 0.0 } else { (-6.9078 / (decay * sr)).exp() };
        let w = TAU * freq.clamp(1.0, sr * 0.49) / sr;
        self.cr = r * w.cos();
        self.ci = r * w.sin();
    }
    /// Excites with `x` and returns the output.
    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        let re = self.re * self.cr - self.im * self.ci + x;
        let im = self.re * self.ci + self.im * self.cr;
        self.re = re;
        self.im = im;
        im * self.gain
    }
    pub fn energy(&self) -> f32 {
        (self.re * self.re + self.im * self.im) * self.gain * self.gain
    }
    /// Sets the phase and amplitude directly (a "pluck" without an excitation signal).
    pub fn strike(&mut self, amp: f32, phase: f32) {
        self.re += amp * phase.cos();
        self.im += amp * phase.sin();
    }
}

/// A bank of modes driven by one excitation; ends when all have rung out.
#[derive(Clone, Debug, Default)]
pub struct ModalBank {
    pub modes: Vec<Mode>,
}

impl ModalBank {
    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        let mut y = 0.0;
        for m in &mut self.modes {
            y += m.run(x);
        }
        y
    }
    pub fn energy(&self) -> f32 {
        self.modes.iter().map(|m| m.energy()).sum()
    }
}

/// A delay line with fractional (cubic) reads.
#[derive(Clone, Debug)]
pub struct Delay {
    buf: Vec<f32>,
    w: usize,
}

impl Delay {
    /// Holds up to `max` samples of delay.
    pub fn new(max: usize) -> Self {
        Delay { buf: vec![0.0; max.max(4).next_power_of_two()], w: 0 }
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    #[inline]
    pub fn push(&mut self, x: f32) {
        let mask = self.buf.len() - 1;
        self.w = (self.w + 1) & mask;
        self.buf[self.w] = x;
    }
    /// The sample written `d` samples ago (integer).
    #[inline]
    pub fn tap(&self, d: usize) -> f32 {
        let mask = self.buf.len() - 1;
        self.buf[(self.w.wrapping_sub(d)) & mask]
    }
    /// The signal `d` samples ago, cubic-interpolated (d ≥ 1).
    #[inline]
    pub fn read(&self, d: f32) -> f32 {
        let d = d.clamp(1.0, (self.buf.len() - 3) as f32);
        let i = d.floor() as usize;
        let f = d - i as f32;
        let (x0, x1, x2, x3) = (self.tap(i - 1), self.tap(i), self.tap(i + 1), self.tap(i + 2));
        let c1 = 0.5 * (x2 - x0);
        let c2 = x0 - 2.5 * x1 + 2.0 * x2 - 0.5 * x3;
        let c3 = 0.5 * (x3 - x0) + 1.5 * (x1 - x2);
        ((c3 * f + c2) * f + c1) * f + x1
    }
}

/// A Schroeder all-pass (diffusion in reverbs, smearing transients).
#[derive(Clone, Debug)]
pub struct Diffuser {
    d: Delay,
    len: usize,
    g: f32,
}

impl Diffuser {
    pub fn new(len: usize, g: f32) -> Self {
        Diffuser { d: Delay::new(len + 2), len: len.max(1), g }
    }
    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        let z = self.d.tap(self.len - 1);
        let v = x + z * self.g;
        self.d.push(v);
        z - v * self.g
    }
}

/// First-order all-pass with coefficient `a` (-1..1). Chains of these smear an impulse into
/// a falling or rising chirp (dispersion: springs, wires, ice).
#[derive(Clone, Debug, Default)]
pub struct Allpass1 {
    pub a: f32,
    x1: f32,
    y1: f32,
}

impl Allpass1 {
    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        let y = self.a * (x - self.y1) + self.x1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

/// Soft saturation: `drive` 0 = clean, 1 = warm, 3+ = crunchy. Keeps the level about equal.
#[inline]
pub fn saturate(x: f32, drive: f32) -> f32 {
    if drive <= 0.0 {
        return x;
    }
    let k = 1.0 + drive * 2.0;
    let y = (x * k).tanh() / k.tanh();
    // A touch of asymmetry (even harmonics) like real overloaded parts.
    y + 0.06 * drive.min(2.0) * (y * y - 0.25 * y.abs())
}

/// A raised-cosine pulse of `width` seconds sampled at time `t` (s) after its start: the
/// force of a contact. Short = hard and bright, long = soft and dull.
#[inline]
pub fn contact(t: f32, width: f32) -> f32 {
    if t < 0.0 || t > width {
        0.0
    } else {
        0.5 - 0.5 * (TAU * t / width).cos()
    }
}

/// Linear interpolation through sorted `(x, y)` points (clamped at the ends).
pub fn interp(points: &[[f32; 2]], x: f32) -> f32 {
    match points {
        [] => 0.0,
        [p] => p[1],
        _ => {
            if x <= points[0][0] {
                return points[0][1];
            }
            for w in points.windows(2) {
                if x <= w[1][0] {
                    let span = (w[1][0] - w[0][0]).max(1e-9);
                    return w[0][1] + (w[1][1] - w[0][1]) * (x - w[0][0]) / span;
                }
            }
            points[points.len() - 1][1]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_decays_in_its_time() {
        let sr = 48000.0;
        let mut m = Mode::new(440.0, 0.5, 1.0, sr);
        m.run(1.0);
        let e0 = m.energy();
        for _ in 0..(0.5 * sr) as usize {
            m.run(0.0);
        }
        let ratio = (m.energy() / e0).sqrt();
        assert!((to_db(ratio) + 60.0).abs() < 1.0, "{}", to_db(ratio));
    }

    #[test]
    fn delay_reads_back() {
        let mut d = Delay::new(64);
        for i in 0..40 {
            d.push(i as f32);
        }
        assert_eq!(d.tap(0), 39.0);
        assert!((d.read(10.5) - 28.5).abs() < 1e-4);
    }

    #[test]
    fn biquad_lowpass_passes_dc() {
        let mut b = Biquad::new(Shape::Lowpass, 1000.0, 0.707, 0.0, 48000.0);
        let mut y = 0.0;
        for _ in 0..4000 {
            y = b.run(1.0);
        }
        assert!((y - 1.0).abs() < 1e-3);
    }
}
