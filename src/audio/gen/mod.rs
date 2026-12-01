//! Generators: the sound sources a patch layer can use (`"type"`).
//!
//! There are no plain oscillators here on purpose. Every generator models where a sound
//! comes from (a struck object's modes, grains colliding, stick-slip friction, turbulent
//! air, bubbles, firing cylinders, a dispersive wire, a recording) so the result has the
//! irregularity, noise and decay of real sounds.
//!
//! To add one: write `fn build(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>>` in a
//! file here, read its fields with `spec.num/f/str/choice` (unknown fields are errors), and
//! add a line to `GENERATORS` with a one-paragraph description of its fields: that text is
//! what `sfx gens` prints and what agents design sounds from.

use super::patch::{Build, Cx, Gen, Layer, Spec};
use anyhow::{bail, Result};
use serde_json::Value;

pub mod modal;
pub mod sample;
pub mod contact;
pub mod air;
pub mod water;
pub mod fire;
pub mod machine;
pub mod wire;
pub mod boom;

pub type Builder = fn(&Spec, &mut Build) -> Result<Box<dyn Gen>>;

/// (type name, builder, description of its fields).
pub const GENERATORS: &[(&str, Builder, &str)] = &[
    ("impact", modal::impact, modal::IMPACT_DOC),
    ("group", group, "A nested stack of layers with its own timing: {\"layers\": [...]}. Its at/gain/filter/pitch apply to all of them."),
    ("pick", pick, "Plays one of several layers, chosen per play: {\"options\": [layer, ...], \"weights\": [1, 2, ...]} (weights optional)."),
    ("first", first, "The first of several layers that can be built: {\"options\": [layer, ...]}. Use it to prefer recordings from the library and fall back to a generated version when they are not installed: [{\"type\": \"group\", \"layers\": [a sample + sweeteners]}, {\"type\": \"group\", \"layers\": [all generated]}]."),
    ("sample", sample::sample, sample::SAMPLE_DOC),
    ("grain", sample::grain, sample::GRAIN_DOC),
    ("scatter", contact::scatter, contact::SCATTER_DOC),
    ("friction", contact::friction, contact::FRICTION_DOC),
    ("roll", contact::roll, contact::ROLL_DOC),
    ("noise", air::noise, air::NOISE_DOC),
    ("wind", air::wind, air::WIND_DOC),
    ("bubbles", water::bubbles, water::BUBBLES_DOC),
    ("rain", water::rain, water::RAIN_DOC),
    ("fire", fire::fire, fire::FIRE_DOC),
    ("hum", machine::hum, machine::HUM_DOC),
    ("motor", machine::motor, machine::MOTOR_DOC),
    ("engine", machine::engine, machine::ENGINE_DOC),
    ("wire", wire::wire, wire::WIRE_DOC),
    ("tube", wire::tube, wire::TUBE_DOC),
    ("rumble", boom::rumble, boom::RUMBLE_DOC),
];

pub fn build(kind: &str, spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    match GENERATORS.iter().find(|g| g.0 == kind) {
        Some(g) => (g.1)(spec, b),
        None => bail!("unknown layer type '{kind}'; known: {}", GENERATORS.iter().map(|g| g.0).collect::<Vec<_>>().join(", ")),
    }
}

/// Sub-layers rendered together on the group's own clock.
pub struct Group {
    pub layers: Vec<Layer>,
    t: f32,
}

impl Gen for Group {
    fn render(&mut self, out: &mut [[f32; 2]], cx: &Cx) -> bool {
        for l in &mut self.layers {
            l.render(out, self.t, cx.params, cx.pitch);
        }
        self.t += out.len() as f32 / cx.sr;
        self.layers.iter().any(|l| !l.done())
    }
}

fn sub_layers(list: &[Value], b: &mut Build, what: &str) -> Result<Vec<Layer>> {
    if b.depth > 8 {
        bail!("{what}: groups nested too deep");
    }
    b.depth += 1;
    let mut out = Vec::new();
    for (i, l) in list.iter().enumerate() {
        out.extend(Layer::build_all(l, b, &format!("{what} > {}", i + 1))?);
    }
    b.depth -= 1;
    Ok(out)
}

fn group(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let Some(Value::Array(list)) = spec.get("layers") else { bail!("{}: group wants \"layers\": [...]", spec.what) };
    let layers = sub_layers(list, b, &spec.what)?;
    Ok(Box::new(Group { layers, t: 0.0 }))
}

fn first(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let Some(Value::Array(opts)) = spec.get("options") else { bail!("{}: first wants \"options\": [layer, ...]", spec.what) };
    let mut errors = Vec::new();
    for (i, o) in opts.iter().enumerate() {
        match sub_layers(std::slice::from_ref(o), b, &format!("{} option {}", spec.what, i + 1)) {
            Ok(layers) => return Ok(Box::new(Group { layers, t: 0.0 })),
            // Only missing recordings fall through; a mistake in an option is an error.
            Err(e) if format!("{e:#}").contains("no sound file matches") => errors.push(format!("{e:#}")),
            Err(e) => return Err(e),
        }
    }
    bail!("{}: no option could be built: {}", spec.what, errors.join(" | "))
}

fn pick(spec: &Spec, b: &mut Build) -> Result<Box<dyn Gen>> {
    let Some(Value::Array(opts)) = spec.get("options") else { bail!("{}: pick wants \"options\": [layer, ...]", spec.what) };
    if opts.is_empty() {
        bail!("{}: pick has no options", spec.what);
    }
    let weights: Vec<f32> = match spec.get("weights") {
        Some(Value::Array(w)) if w.len() == opts.len() => w.iter().map(|x| x.as_f64().unwrap_or(1.0) as f32).collect(),
        Some(_) => bail!("{}: weights must be a list as long as options", spec.what),
        None => vec![1.0; opts.len()],
    };
    let total: f32 = weights.iter().sum();
    let mut r = b.rng.f() * total;
    let mut chosen = opts.len() - 1;
    for (i, w) in weights.iter().enumerate() {
        if r < *w {
            chosen = i;
            break;
        }
        r -= w;
    }
    let layers = sub_layers(&opts[chosen..=chosen], b, &spec.what)?;
    Ok(Box::new(Group { layers, t: 0.0 }))
}
