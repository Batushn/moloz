//! Behaviour of the sound system, rendered offline.

use super::dsp::to_db;
use super::{Audio, Play};
use glam::Vec3;

const KNOCK: &str = r#"{"layers": [{"type": "impact", "material": "wood", "size": 0.4, "force": "$power"}], "params": {"power": 1}}"#;

fn rms(x: &[[f32; 2]], ch: usize) -> f32 {
    to_db((x.iter().map(|s| s[ch] * s[ch]).sum::<f32>() / x.len().max(1) as f32).sqrt())
}

fn render(a: &mut Audio, secs: f32) -> Vec<[f32; 2]> {
    let start = a.recording().map_or(0, |r| r.len());
    let mut t = 0.0;
    while t < secs {
        a.pump(0.01);
        t += 0.01;
    }
    a.recording().unwrap()[start..].to_vec()
}

#[test]
fn a_knock_sounds_and_ends() {
    let mut a = Audio::offline(48000.0, true);
    let id = a.load_str("knock", KNOCK).unwrap();
    let v = a.play(id);
    assert!(v != 0);
    let out = render(&mut a, 1.5);
    let peak = out.iter().map(|s| s[0].abs().max(s[1].abs())).fold(0.0, f32::max);
    assert!(to_db(peak) > -24.0, "peak {}", to_db(peak));
    assert!(!a.playing(v), "a knock should end by itself");
}

#[test]
fn distance_makes_it_quieter() {
    let level = |d: f32| {
        let mut a = Audio::offline(48000.0, true);
        a.set_listener(Vec3::ZERO, Vec3::X, Vec3::NEG_Z);
        let id = a.load_str("knock", KNOCK).unwrap();
        a.play_with(id, Play::at(Vec3::new(0.0, 0.0, -d)).seed(3));
        let out = render(&mut a, 0.5);
        rms(&out, 0)
    };
    let (near, far) = (level(2.0), level(20.0));
    assert!(near - far > 12.0, "near {near} far {far}");
}

#[test]
fn a_sound_on_the_right_is_louder_on_the_right() {
    let mut a = Audio::offline(48000.0, true);
    a.set_listener(Vec3::ZERO, Vec3::X, Vec3::NEG_Z);
    let id = a.load_str("knock", KNOCK).unwrap();
    a.play_with(id, Play::at(Vec3::new(5.0, 0.0, 0.0)).seed(3));
    let out = render(&mut a, 0.5);
    assert!(rms(&out, 1) > rms(&out, 0) + 4.0, "L {} R {}", rms(&out, 0), rms(&out, 1));
}

#[test]
fn typos_are_errors() {
    let mut a = Audio::offline(48000.0, true);
    let e = a.load_str("bad", r#"{"layers": [{"type": "impact", "materail": "wood"}]}"#).unwrap_err();
    assert!(format!("{e:#}").contains("unknown field"), "{e:#}");
    let e = a.load_str("bad2", r#"{"layers": [{"type": "nope"}]}"#).unwrap_err();
    assert!(format!("{e:#}").contains("unknown layer type"), "{e:#}");
}

#[test]
fn parameters_drive_the_sound() {
    let level = |p: f32| {
        let mut a = Audio::offline(48000.0, true);
        let id = a.load_str("knock", KNOCK).unwrap();
        a.play_with(id, Play::default().param("power", p).seed(9));
        rms(&render(&mut a, 0.4), 0)
    };
    assert!(level(1.0) - level(0.1) > 15.0);
}

#[test]
fn loops_play_again_and_limits_hold() {
    let mut a = Audio::offline(48000.0, true);
    let looped = a.load_str("tick", r#"{"loop": true, "limit": 1, "layers": [{"type": "impact", "material": "metal", "size": 0.05, "ring": 0.05}]}"#).unwrap();
    let v = a.play(looped);
    render(&mut a, 1.0);
    assert!(a.playing(v), "a loop keeps playing");
    let v2 = a.play(looped);
    render(&mut a, 0.2);
    assert!(!a.playing(v) && a.playing(v2), "limit 1 stops the older one");
    a.stop(v2, 0.05);
    render(&mut a, 0.6);
    assert!(!a.playing(v2));
}

#[test]
fn every_play_is_different() {
    let mut a = Audio::offline(48000.0, true);
    let id = a.load_str("knock", r#"{"layers": [{"type": "impact", "material": "wood", "size": {"rand": [0.2, 0.6]}}]}"#).unwrap();
    a.play(id);
    let x = render(&mut a, 0.3);
    a.play(id);
    let y = render(&mut a, 0.3);
    let diff: f32 = x.iter().zip(&y).map(|(p, q)| (p[0] - q[0]).abs()).sum();
    assert!(diff > 1.0);
}

#[test]
fn set_gain_is_relative_to_the_patch() {
    let level = |patch_gain: f32, set: Option<f32>| {
        let mut a = Audio::offline(48000.0, true);
        let json = format!(r#"{{"gain": {patch_gain}, "loop": true, "layers": [{{"type": "noise"}}]}}"#);
        let id = a.load_str("n", &json).unwrap();
        let v = a.play_with(id, Play::default().seed(1));
        if let Some(g) = set {
            a.set_gain(v, g);
        }
        render(&mut a, 0.3);
        rms(&render(&mut a, 0.5), 0)
    };
    let base = level(-20.0, None);
    assert!((level(-20.0, Some(0.0)) - base).abs() < 0.5, "set_gain(0) keeps the patch gain");
    assert!((level(-20.0, Some(-6.0)) - (base - 6.0)).abs() < 1.0);
}
