//! Sound patches: the JSON recipe of a sound (`*.sfx.json`, see `docs/audio.md`).
//!
//! A patch is a stack of **layers**, each a generator (`impact`, `scatter`, `friction`,
//! `wind`, `motor`, `sample`…; `gen::GENERATORS`) plus common controls (start time, gain,
//! envelope, filters, pan, pitch, repeats). Every play builds the layers afresh with a new
//! random seed, so random ranges (`{"rand": [a, b]}`) give a new variation each time.
//!
//! Any number in a layer can be:
//! - a constant: `0.4`
//! - a curve over the layer's time in seconds: `[[0, 200], [0.3, 1200]]`
//! - a live parameter of the voice: `"$rpm"`, or mapped: `{"param": "rpm", "map": [[800, 0.2], [6000, 1]]}`
//! - random per play: `{"rand": [0.8, 1.2]}`
//! - a product of these: `{"mul": [[[0, 1], [1, 0]], "$speed"]}`

use super::dsp::{self, db, interp, Biquad, Rng, Shape};
use super::library::Library;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

/// Frames per control block: parameters, curves and filters update this often.
pub const BLOCK: usize = 64;

/// A voice's live parameters (smoothed values, by name).
#[derive(Clone, Debug, Default)]
pub struct Params {
    pub list: Vec<(String, f32)>,
}

impl Params {
    pub fn get(&self, name: &str) -> Option<f32> {
        self.list.iter().find(|(n, _)| n == name).map(|(_, v)| *v)
    }
}

/// A number in a patch: constant, time curve, live parameter or product.
#[derive(Clone, Debug)]
pub enum Num {
    Const(f32),
    /// Points (seconds since the layer started, value).
    Curve(Vec<[f32; 2]>),
    /// A voice parameter, optionally mapped through points (parameter value, result).
    Param { name: String, map: Vec<[f32; 2]>, default: f32 },
    Mul(Box<Num>, Box<Num>),
    /// A number plus a constant (repeat steps).
    Add(Box<Num>, f32),
}

impl Num {
    #[inline]
    pub fn at(&self, t: f32, p: &Params) -> f32 {
        match self {
            Num::Const(v) => *v,
            Num::Curve(c) => interp(c, t),
            Num::Param { name, map, default } => {
                let v = p.get(name).unwrap_or(*default);
                if map.is_empty() {
                    v
                } else {
                    interp(map, v)
                }
            }
            Num::Mul(a, b) => a.at(t, p) * b.at(t, p),
            Num::Add(a, x) => a.at(t, p) + x,
        }
    }
    /// This number plus a constant.
    pub fn plus(self, x: f32) -> Num {
        match self {
            Num::Const(v) => Num::Const(v + x),
            other if x == 0.0 => other,
            other => Num::Add(Box::new(other), x),
        }
    }
    pub fn is_const(&self) -> bool {
        matches!(self, Num::Const(_))
    }
    /// The value at the start with default parameters (for sizing things at build time).
    pub fn first(&self) -> f32 {
        self.at(0.0, &Params::default())
    }
    /// The last time point of a curve (0 for anything else).
    pub fn end_time(&self) -> f32 {
        match self {
            Num::Curve(c) => c.last().map_or(0.0, |p| p[0]),
            Num::Mul(a, b) => a.end_time().max(b.end_time()),
            Num::Add(a, _) => a.end_time(),
            _ => 0.0,
        }
    }
    /// Parses the JSON forms listed in the module docs; `{"rand"}` is resolved with `rng`.
    pub fn parse(v: &Value, rng: &mut Rng) -> Result<Num> {
        Ok(match v {
            Value::Number(n) => Num::Const(n.as_f64().unwrap_or(0.0) as f32),
            Value::String(s) if s.starts_with('$') => Num::Param { name: s[1..].to_string(), map: Vec::new(), default: 0.0 },
            Value::Array(_) => Num::Curve(points(v)?),
            Value::Object(m) => {
                if let Some(r) = m.get("rand") {
                    let r = points1(r)?;
                    if r.len() != 2 {
                        bail!("rand wants [min, max]");
                    }
                    // "log": true picks evenly in ratio (sizes, frequencies).
                    let log = m.get("log").and_then(Value::as_bool).unwrap_or(false);
                    let f = rng.f();
                    let v = if log && r[0] > 0.0 && r[1] > 0.0 { r[0] * (r[1] / r[0]).powf(f) } else { r[0] + (r[1] - r[0]) * f };
                    Num::Const(v)
                } else if let Some(name) = m.get("param") {
                    let name = name.as_str().ok_or_else(|| anyhow!("param wants a name"))?.to_string();
                    let map = match m.get("map") {
                        Some(mv) => points(mv)?,
                        None => Vec::new(),
                    };
                    let default = m.get("default").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                    Num::Param { name, map, default }
                } else if let Some(Value::Array(list)) = m.get("mul") {
                    let mut it = list.iter();
                    let mut acc = Num::parse(it.next().ok_or_else(|| anyhow!("mul wants a list"))?, rng)?;
                    for x in it {
                        acc = Num::Mul(Box::new(acc), Box::new(Num::parse(x, rng)?));
                    }
                    acc
                } else {
                    bail!("a number object wants rand, param or mul, got {}", Value::Object(m.clone()))
                }
            }
            _ => bail!("expected a number, curve, \"$param\" or object, got {v}"),
        })
    }
}

fn points1(v: &Value) -> Result<Vec<f32>> {
    let a = v.as_array().ok_or_else(|| anyhow!("expected a list of numbers, got {v}"))?;
    a.iter().map(|x| x.as_f64().map(|f| f as f32).ok_or_else(|| anyhow!("expected a number, got {x}"))).collect()
}

/// `[[x, y], ...]` sorted by x.
pub fn points(v: &Value) -> Result<Vec<[f32; 2]>> {
    let a = v.as_array().ok_or_else(|| anyhow!("expected [[x, y], ...], got {v}"))?;
    let mut out = Vec::with_capacity(a.len());
    for p in a {
        let p = points1(p).with_context(|| "a curve point")?;
        if p.len() != 2 {
            bail!("curve points are [x, y] pairs, got {p:?}");
        }
        out.push([p[0], p[1]]);
    }
    if out.windows(2).any(|w| w[1][0] < w[0][0]) {
        bail!("curve points must be sorted by their first number");
    }
    Ok(out)
}

/// Reads one JSON object, remembering which keys were used, so `finish` can reject typos.
pub struct Spec<'a> {
    pub map: &'a Map<String, Value>,
    used: RefCell<Vec<String>>,
    /// Where this object is, for error messages ("layer 2 (impact)").
    pub what: String,
}

impl<'a> Spec<'a> {
    pub fn new(v: &'a Value, what: impl Into<String>) -> Result<Self> {
        let what = what.into();
        let map = v.as_object().ok_or_else(|| anyhow!("{what}: expected an object, got {v}"))?;
        Ok(Spec { map, used: RefCell::new(Vec::new()), what })
    }
    pub fn get(&self, key: &str) -> Option<&'a Value> {
        self.used.borrow_mut().push(key.to_string());
        self.map.get(key)
    }
    pub fn has(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }
    /// A number that may change over time or with parameters.
    pub fn num(&self, key: &str, default: f32, rng: &mut Rng) -> Result<Num> {
        match self.get(key) {
            None => Ok(Num::Const(default)),
            Some(v) => Num::parse(v, rng).with_context(|| format!("{}: '{key}'", self.what)),
        }
    }
    /// A number fixed for the whole play (random ranges allowed, curves and params not).
    pub fn f(&self, key: &str, default: f32, rng: &mut Rng) -> Result<f32> {
        match self.num(key, default, rng)? {
            Num::Const(v) => Ok(v),
            _ => bail!("{}: '{key}' must be a plain number or {{\"rand\": [a, b]}}", self.what),
        }
    }
    /// `[low, high]` (each a number or `{"rand": [a, b]}`), or one number for both.
    pub fn pair(&self, key: &str, default: (f32, f32), rng: &mut Rng) -> Result<(f32, f32)> {
        let one = |v: &Value, rng: &mut Rng| -> Result<f32> {
            match Num::parse(v, rng)? {
                Num::Const(x) => Ok(x),
                _ => bail!("{}: '{key}' items must be numbers or {{\"rand\": [a, b]}}", self.what),
            }
        };
        match self.get(key) {
            None => Ok(default),
            Some(Value::Array(a)) if a.len() == 2 => Ok((one(&a[0], rng)?, one(&a[1], rng)?)),
            Some(v @ Value::Number(_)) | Some(v @ Value::Object(_)) => {
                let x = one(v, rng)?;
                Ok((x, x))
            }
            Some(v) => bail!("{}: '{key}' wants [low, high], got {v}", self.what),
        }
    }
    pub fn str(&self, key: &str, default: &str) -> Result<String> {
        match self.get(key) {
            None => Ok(default.to_string()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(v) => bail!("{}: '{key}' must be text, got {v}", self.what),
        }
    }
    /// A string chosen at random when given as a list: `"material": ["wood", "metal"]`.
    pub fn choice(&self, key: &str, default: &str, rng: &mut Rng) -> Result<String> {
        match self.get(key) {
            Some(Value::Array(a)) if !a.is_empty() => {
                let v = &a[rng.below(a.len())];
                v.as_str().map(str::to_string).ok_or_else(|| anyhow!("{}: '{key}' choices must be text", self.what))
            }
            _ => self.str(key, default),
        }
    }
    pub fn bool(&self, key: &str, default: bool) -> Result<bool> {
        match self.get(key) {
            None => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(v) => bail!("{}: '{key}' must be true or false, got {v}", self.what),
        }
    }
    /// Fails on keys nobody read (typos), listing the ones that exist.
    pub fn finish(&self) -> Result<()> {
        let used = self.used.borrow();
        let unknown: Vec<&String> = self.map.keys().filter(|k| !used.iter().any(|u| u == *k) && *k != "note").collect();
        if !unknown.is_empty() {
            let mut known: Vec<String> = used.clone();
            known.sort();
            known.dedup();
            bail!("{}: unknown field(s) {:?}; this one reads {:?} (and \"note\" for comments)", self.what, unknown, known);
        }
        Ok(())
    }
}

/// What generators get while being built.
pub struct Build<'a> {
    pub sr: f32,
    pub rng: Rng,
    pub lib: &'a Library,
    /// The patch file's folder (relative sample paths start here).
    pub dir: PathBuf,
    pub depth: u32,
}

/// What generators get while rendering a block.
pub struct Cx<'a> {
    pub sr: f32,
    /// Seconds since the layer started (at the block's first frame).
    pub t: f32,
    pub params: &'a Params,
    /// Frequency ratio to apply to everything pitched (patch pitch × layer pitch × random).
    pub pitch: f32,
}

impl Cx<'_> {
    #[inline]
    pub fn get(&self, n: &Num) -> f32 {
        n.at(self.t, self.params)
    }
    #[inline]
    pub fn dt(&self) -> f32 {
        1.0 / self.sr
    }
}

/// A sound source. Generators *add* into `out` (stereo frames, at most `BLOCK` long) and
/// return false once they have finished for good.
pub trait Gen: Send {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool;
}

/// One filter stage (`"filter"` on layers, `eq` in fx), retuned per block when it moves.
pub struct Filter {
    shape: Shape,
    freq: Num,
    q: Num,
    gain: Num,
    bq: [Biquad; 2],
}

/// A chain of filters on a stereo signal.
pub struct Filters(pub Vec<Filter>);

impl Filters {
    /// `["lp", 2000]`, `["bp", 800, 2]`, `["peak", 2500, 1.4, 6]`, a list of those, or
    /// `{"type": "lp", "freq": ..., "q": ..., "gain": ...}` objects. Frequencies may move.
    pub fn parse(v: &Value, rng: &mut Rng, sr: f32) -> Result<Filters> {
        let one = |v: &Value, rng: &mut Rng| -> Result<Filter> {
            let (shape, freq, q, gain) = match v {
                Value::Array(a) => {
                    let s = a.first().and_then(Value::as_str).ok_or_else(|| anyhow!("filter: first item is the type (lp, hp, bp, notch, peak, lowshelf, highshelf)"))?;
                    let n = |i: usize, d: f32, rng: &mut Rng| a.get(i).map_or(Ok(Num::Const(d)), |x| Num::parse(x, rng));
                    (s.to_string(), n(1, 1000.0, rng)?, n(2, 0.707, rng)?, n(3, 0.0, rng)?)
                }
                Value::Object(_) => {
                    let s = Spec::new(v, "filter")?;
                    let r = (s.str("type", "lp")?, s.num("freq", 1000.0, rng)?, s.num("q", 0.707, rng)?, s.num("gain", 0.0, rng)?);
                    s.finish()?;
                    r
                }
                _ => bail!("filter: expected [\"lp\", 2000] or an object"),
            };
            let shape = Shape::named(&shape).ok_or_else(|| anyhow!("filter type '{shape}' unknown (lp, hp, bp, notch, peak, lowshelf, highshelf, allpass)"))?;
            let mut bq = Biquad::default();
            bq.set(shape, freq.first(), q.first(), gain.first(), sr);
            Ok(Filter { shape, freq, q, gain, bq: [bq.clone(), bq] })
        };
        Ok(Filters(match v {
            Value::Array(a) if a.first().is_some_and(|x| x.is_array() || x.is_object()) => a.iter().map(|x| one(x, rng)).collect::<Result<_>>()?,
            _ => vec![one(v, rng)?],
        }))
    }

    pub fn run(&mut self, buf: &mut [[f32; 2]], t: f32, params: &Params, sr: f32) {
        for f in &mut self.0 {
            if !(f.freq.is_const() && f.q.is_const() && f.gain.is_const()) {
                let (fr, q, g) = (f.freq.at(t, params), f.q.at(t, params), f.gain.at(t, params));
                for bq in &mut f.bq {
                    bq.set(f.shape, fr, q, g, sr);
                }
            }
            for s in buf.iter_mut() {
                s[0] = f.bq[0].run(s[0]);
                s[1] = f.bq[1].run(s[1]);
            }
        }
    }
}

/// Amplitude envelope of a layer.
enum Env {
    None,
    /// Linear-amplitude points over time.
    Curve(Vec<[f32; 2]>),
    /// Attack (s, linear rise), hold (s), then an exponential decay reaching -60 dB after
    /// `decay` seconds.
    Ahd { attack: f32, hold: f32, decay: f32 },
}

impl Env {
    fn at(&self, t: f32) -> f32 {
        match self {
            Env::None => 1.0,
            Env::Curve(c) => interp(c, t),
            Env::Ahd { attack, hold, decay } => {
                if t < *attack {
                    t / attack.max(1e-5)
                } else if t < attack + hold || *decay <= 0.0 {
                    1.0
                } else {
                    db(-60.0 * (t - attack - hold) / decay)
                }
            }
        }
    }
    /// Time after which it is silent for good.
    fn end(&self) -> Option<f32> {
        match self {
            Env::None => None,
            Env::Curve(c) => c.last().filter(|p| p[1].abs() < 1e-4).map(|p| p[0]),
            Env::Ahd { attack, hold, decay } if *decay > 0.0 => Some(attack + hold + decay * 1.34),
            Env::Ahd { .. } => None,
        }
    }
}

/// A generator with the controls every layer has.
pub struct Layer {
    gen: Box<dyn Gen>,
    start: f32,
    t: f32,
    gain: Num,
    env: Env,
    pan: Num,
    width: Num,
    pitch: Num,
    filters: Filters,
    drive: Num,
    /// Cut after this long (with a short fade).
    dur: Option<f32>,
    fade: f32,
    done: bool,
    buf: Vec<[f32; 2]>,
    sr: f32,
}

/// The fields every layer reads besides its generator's own.
pub const LAYER_FIELDS: &str = "type, at, gain (dB), env ({attack, hold, decay} or curve), pan, width, pitch (semitones), filter, drive, dur, fade, chance, repeat {count, every, jitter, gain, pitch}, note";

impl Layer {
    /// Builds a layer object; `repeat` and `chance` can make it zero or several layers.
    pub fn build_all(v: &Value, b: &mut Build, what: &str) -> Result<Vec<Layer>> {
        let spec = Spec::new(v, what)?;
        let chance = spec.f("chance", 1.0, &mut b.rng)?;
        let mut out = Vec::new();
        let mut rep = (1usize, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
        if let Some(r) = spec.get("repeat") {
            let rs = Spec::new(r, format!("{what}: repeat"))?;
            rep = (
                rs.f("count", 1.0, &mut b.rng)?.round().max(1.0) as usize,
                rs.f("every", 0.1, &mut b.rng)?,
                rs.f("jitter", 0.0, &mut b.rng)?,
                rs.f("gain", 0.0, &mut b.rng)?,
                rs.f("pitch", 0.0, &mut b.rng)?,
            );
            rs.finish()?;
        }
        let skip = !b.rng.chance(chance);
        let mut t = 0.0;
        for i in 0..rep.0 {
            let layer = Layer::build_one(&spec, b, t, rep.3 * i as f32, rep.4 * i as f32)?;
            if !skip {
                out.push(layer);
            }
            t += (rep.1 + b.rng.bi() * rep.2).max(0.0);
        }
        spec.finish()?;
        Ok(out)
    }

    fn build_one(spec: &Spec, b: &mut Build, offset: f32, gain_step: f32, pitch_step: f32) -> Result<Layer> {
        let rng = &mut b.rng;
        let kind = spec.str("type", "")?;
        let start = spec.f("at", 0.0, rng)? + offset;
        let gain = spec.num("gain", 0.0, rng)?;
        let gain = gain.plus(gain_step);
        let env = match spec.get("env") {
            None => Env::None,
            Some(v @ Value::Array(_)) => Env::Curve(points(v)?),
            Some(v) => {
                let s = Spec::new(v, format!("{}: env", spec.what))?;
                let e = Env::Ahd { attack: s.f("attack", 0.0, rng)?, hold: s.f("hold", 0.0, rng)?, decay: s.f("decay", 0.0, rng)? };
                s.finish()?;
                e
            }
        };
        let pan = spec.num("pan", 0.0, rng)?;
        let width = spec.num("width", 1.0, rng)?;
        let pitch = spec.num("pitch", 0.0, rng)?;
        let pitch = pitch.plus(pitch_step);
        let filters = match spec.get("filter") {
            Some(v) => Filters::parse(v, rng, b.sr).with_context(|| spec.what.clone())?,
            None => Filters(Vec::new()),
        };
        let drive = spec.num("drive", 0.0, rng)?;
        let dur = spec.get("dur").map(|_| ()).map(|_| spec.f("dur", 0.0, rng)).transpose()?;
        let fade = spec.f("fade", 0.01, rng)?;
        if kind.is_empty() {
            bail!("{}: missing \"type\" (one of: {})", spec.what, super::gen::GENERATORS.iter().map(|g| g.0).collect::<Vec<_>>().join(", "));
        }
        let gen = super::gen::build(&kind, spec, b).with_context(|| format!("{} ({kind})", spec.what))?;
        Ok(Layer { gen, start, t: 0.0, gain, env, pan, width, pitch, filters, drive, dur, fade, done: false, buf: vec![[0.0; 2]; BLOCK], sr: b.sr })
    }

    /// Adds this layer's next block into `out`. `time` is the voice's time at the block
    /// start, `pitch` the voice's pitch ratio.
    pub fn render(&mut self, out: &mut [[f32; 2]], time: f32, params: &Params, pitch: f32) {
        if self.done {
            return;
        }
        let n = out.len();
        let dt = 1.0 / self.sr;
        let block_end = time + n as f32 * dt;
        if block_end <= self.start {
            return;
        }
        // Frames before the start in this block.
        let skip = if time < self.start { (((self.start - time) * self.sr) as usize).min(n) } else { 0 };
        let m = n - skip;
        let buf = &mut self.buf[..m];
        buf.fill([0.0; 2]);
        let t = self.t;
        let cx = Cx { sr: self.sr, t, params, pitch: pitch * dsp::semis(self.pitch.at(t, params)) };
        let alive = self.gen.render(buf, &cx);
        self.filters.run(buf, t, params, self.sr);
        // Gain, envelope, pan, width, drive (gain and envelope ramp linearly over the block).
        let g0 = db(self.gain.at(t, params)) * self.env.at(t);
        let t1 = t + m as f32 * dt;
        let g1 = db(self.gain.at(t1, params)) * self.env.at(t1);
        let pan = self.pan.at(t, params).clamp(-1.0, 1.0);
        let width = self.width.at(t, params);
        let drive = self.drive.at(t, params);
        // Balance: the centre keeps both sides at full level, a side fades the other out.
        let (pl, pr) = ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0));
        let fade_out = |tt: f32| -> f32 {
            match self.dur {
                Some(d) if tt > d - self.fade => ((d - tt) / self.fade.max(1e-4)).clamp(0.0, 1.0),
                _ => 1.0,
            }
        };
        for (i, s) in buf.iter_mut().enumerate() {
            let k = i as f32 / m as f32;
            let g = (g0 + (g1 - g0) * k) * fade_out(t + i as f32 * dt);
            let (mut l, mut r) = (s[0], s[1]);
            if width != 1.0 {
                let mid = (l + r) * 0.5;
                let side = (l - r) * 0.5 * width;
                l = mid + side;
                r = mid - side;
            }
            if drive > 0.0 {
                l = dsp::saturate(l, drive);
                r = dsp::saturate(r, drive);
            }
            out[skip + i][0] += l * g * pl;
            out[skip + i][1] += r * g * pr;
        }
        self.t = t1;
        let env_over = self.env.end().is_some_and(|e| self.t >= e);
        let dur_over = self.dur.is_some_and(|d| self.t >= d);
        if !alive || env_over || dur_over {
            self.done = true;
        }
    }

    pub fn done(&self) -> bool {
        self.done
    }
}

/// Spatial behaviour of a patch.
#[derive(Clone, Debug)]
pub struct Spatial {
    /// Full level up to this distance (m).
    pub near: f32,
    /// Silent beyond this distance (m).
    pub far: f32,
    /// 1 = natural inverse distance; lower fades slower.
    pub rolloff: f32,
}

/// A parsed `.sfx.json` file. Layers stay JSON and are built on every play.
#[derive(Clone, Debug)]
pub struct Patch {
    pub name: String,
    pub about: String,
    pub bus: String,
    pub gain: f32,
    pub pitch: f32,
    pub vary_pitch: f32,
    pub vary_gain: f32,
    pub looping: bool,
    pub length: Option<f32>,
    pub params: Vec<(String, f32)>,
    pub layers: Vec<Value>,
    pub fx: Vec<Value>,
    pub reverb: Option<f32>,
    pub spatial: Spatial,
    pub limit: usize,
    pub cooldown: f32,
    pub dir: PathBuf,
}

pub const PATCH_FIELDS: &str = "name, about, bus, gain, pitch, vary {pitch, gain}, loop, length, params, layers, fx, reverb, spatial {near, far, rolloff}, limit, cooldown, note";

impl Patch {
    pub fn parse(text: &str, name: &str, dir: PathBuf) -> Result<Patch> {
        let v: Value = serde_json::from_str(text).with_context(|| format!("{name}: not valid JSON"))?;
        Patch::from_value(&v, name, dir)
    }

    pub fn from_value(v: &Value, name: &str, dir: PathBuf) -> Result<Patch> {
        let s = Spec::new(v, name)?;
        let mut rng = Rng::new(1);
        let mut vary = (0.0, 0.0);
        if let Some(vv) = s.get("vary") {
            let vs = Spec::new(vv, format!("{name}: vary"))?;
            vary = (vs.f("pitch", 0.0, &mut rng)?, vs.f("gain", 0.0, &mut rng)?);
            vs.finish()?;
        }
        let mut spatial = Spatial { near: 1.5, far: 60.0, rolloff: 1.0 };
        if let Some(sv) = s.get("spatial") {
            let ss = Spec::new(sv, format!("{name}: spatial"))?;
            spatial = Spatial { near: ss.f("near", 1.5, &mut rng)?, far: ss.f("far", 60.0, &mut rng)?, rolloff: ss.f("rolloff", 1.0, &mut rng)? };
            ss.finish()?;
        }
        let params = match s.get("params") {
            None => Vec::new(),
            Some(Value::Object(m)) => m.iter().map(|(k, v)| Ok((k.clone(), v.as_f64().ok_or_else(|| anyhow!("{name}: params.{k} must be a number"))? as f32))).collect::<Result<_>>()?,
            Some(v) => bail!("{name}: params wants {{\"name\": default}}, got {v}"),
        };
        let list = |key: &str| -> Result<Vec<Value>> {
            match s.get(key) {
                None => Ok(Vec::new()),
                Some(Value::Array(a)) => Ok(a.clone()),
                Some(v) => bail!("{name}: '{key}' must be a list, got {v}"),
            }
        };
        let p = Patch {
            name: s.str("name", name)?,
            about: s.str("about", "")?,
            bus: s.str("bus", "sfx")?,
            gain: s.f("gain", 0.0, &mut rng)?,
            pitch: s.f("pitch", 0.0, &mut rng)?,
            vary_pitch: vary.0,
            vary_gain: vary.1,
            looping: s.bool("loop", false)?,
            length: s.get("length").map(|_| s.f("length", 0.0, &mut rng)).transpose()?,
            params,
            layers: list("layers")?,
            fx: list("fx")?,
            reverb: s.get("reverb").map(|_| s.f("reverb", 0.0, &mut rng)).transpose()?,
            spatial,
            limit: s.f("limit", 0.0, &mut rng)? as usize,
            cooldown: s.f("cooldown", 0.0, &mut rng)?,
            dir,
        };
        s.finish()?;
        if p.layers.is_empty() {
            bail!("{name}: no layers");
        }
        Ok(p)
    }

    /// Builds the layers for one play.
    pub fn build_layers(&self, b: &mut Build) -> Result<Vec<Layer>> {
        let mut out = Vec::new();
        for (i, l) in self.layers.iter().enumerate() {
            let what = format!("{}: layer {}", self.name, i + 1);
            out.extend(Layer::build_all(l, b, &what)?);
        }
        Ok(out)
    }
}

/// A shared, immutable handle (patches are swapped whole on hot reload).
pub type PatchRef = Arc<Patch>;
