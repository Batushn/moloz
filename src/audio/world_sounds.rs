//! Sounds the engine makes by itself from what happens in the world (`audio.world_sounds`,
//! on by default): impacts by the material that was hit, debris, collapses, explosions and
//! thunder (delayed by the distance of the strike). Also surface classification for
//! footsteps: `Audio::surface_at` + `Audio::footstep`.
//!
//! Patches used (missing ones fall back or are skipped, logged once):
//! `moloz:impact/<wood|metal|glass|stone|concrete|plastic|dirt|flesh|cardboard>` (param
//! `power` 0..1), `moloz:impact/debris` (param `amount` 0..1), `moloz:impact/collapse`
//! (param `size` m), `moloz:boom/explosion` (param `size` = blast radius m),
//! `moloz:boom/thunder` (param `distance` m), `moloz:step/<surface>` (param `weight`).

use super::{Audio, Play};
use crate::events::Event;
use crate::material::{Behavior, Material};
use crate::world::World;
use glam::Vec3;

/// Impact classes (`moloz:impact/<class>`).
pub const IMPACT_CLASSES: [&str; 9] = ["wood", "metal", "glass", "stone", "concrete", "plastic", "dirt", "flesh", "cardboard"];
/// Footstep surfaces (`moloz:step/<surface>`).
pub const SURFACES: [&str; 12] = ["concrete", "wood", "metal", "grate", "gravel", "dirt", "grass", "sand", "snow", "tile", "water", "carpet"];

fn has(name: &str, words: &[&str]) -> bool {
    words.iter().any(|w| name.contains(w))
}

/// The impact class of a material, from its name, then its behaviour.
pub fn impact_class(m: &Material) -> &'static str {
    let n = m.name.to_lowercase();
    if has(&n, &["glass", "window", "ice", "crystal", "bottle"]) {
        "glass"
    } else if has(&n, &["metal", "steel", "iron", "tin", "copper", "brass", "rust", "pipe", "grate", "alumin", "chrome"]) {
        "metal"
    } else if has(&n, &["wood", "plank", "log", "bark", "oak", "pine", "crate", "timber", "board", "branch", "trunk"]) {
        "wood"
    } else if has(&n, &["concrete", "cement", "asphalt", "plaster"]) {
        "concrete"
    } else if has(&n, &["stone", "rock", "brick", "cobble", "marble", "granite", "slate", "basalt", "tile", "ceramic", "gravel", "pebble"]) {
        "stone"
    } else if has(&n, &["plastic", "rubber", "vinyl", "foam"]) {
        "plastic"
    } else if has(&n, &["paper", "cardboard", "carton", "cloth", "fabric", "carpet", "rug", "cushion", "mattress"]) {
        "cardboard"
    } else if has(&n, &["flesh", "meat", "body", "skin", "creature"]) {
        "flesh"
    } else if has(&n, &["dirt", "mud", "soil", "earth", "clay", "sand", "snow", "grass", "moss", "leaf", "leaves", "foliage", "hay"]) {
        "dirt"
    } else if m.metallic > 0.5 {
        "metal"
    } else {
        match m.behavior {
            Behavior::Metal => "metal",
            Behavior::Wood => "wood",
            Behavior::Soft => "dirt",
            Behavior::Brittle | Behavior::Auto => "concrete",
        }
    }
}

/// The footstep surface of a material.
pub fn surface_class(m: &Material) -> &'static str {
    let n = m.name.to_lowercase();
    if has(&n, &["grate", "grating", "mesh", "grill", "catwalk"]) {
        "grate"
    } else if has(&n, &["carpet", "rug", "cloth", "fabric", "mattress", "cushion"]) {
        "carpet"
    } else if has(&n, &["tile", "ceramic", "marble", "porcelain", "linoleum", "vinyl", "ice"]) {
        "tile"
    } else if has(&n, &["gravel", "pebble", "rubble", "debris"]) {
        "gravel"
    } else if has(&n, &["snow"]) {
        "snow"
    } else if has(&n, &["sand"]) {
        "sand"
    } else if has(&n, &["grass", "moss", "leaf", "leaves", "foliage", "hay", "fern"]) {
        "grass"
    } else if has(&n, &["water", "puddle"]) {
        "water"
    } else if has(&n, &["dirt", "mud", "soil", "earth", "clay", "ground"]) {
        "dirt"
    } else {
        match impact_class(m) {
            "metal" => "metal",
            "wood" => "wood",
            "dirt" => "dirt",
            "plastic" | "glass" => "tile",
            "cardboard" | "flesh" => "carpet",
            _ => "concrete",
        }
    }
}

/// State of the automatic world sounds.
pub struct WorldSounds {
    /// Delayed plays (time, sound, play): thunder.
    pending: Vec<(f32, String, Play)>,
    /// Last play per kind (impact, debris, collapse, explosion, thunder), for rate limits.
    last: [f32; 5],
    recent_impacts: Vec<f32>,
}

impl Default for WorldSounds {
    fn default() -> Self {
        WorldSounds { pending: Vec::new(), last: [-1e9; 5], recent_impacts: Vec::new() }
    }
}

impl Audio {
    /// The footstep surface under a point (feet): one of `SURFACES`.
    pub fn surface_at(world: &World, pos: Vec3) -> &'static str {
        if world.in_water(pos + Vec3::Y * 0.05) {
            return "water";
        }
        for d in [0.03, 0.12, 0.3] {
            let p = pos - Vec3::Y * d;
            let id = world.occupancy.material_at(p);
            let id = if id != 0 { id } else { world.material_at(p).map_or(0, |(_, m)| m) };
            if let Some(m) = world.palette.get(id) {
                return surface_class(m);
            }
        }
        "concrete"
    }

    /// The impact class of what is at a point (`IMPACT_CLASSES`), if anything solid is there.
    pub fn impact_class_at(world: &World, pos: Vec3, towards: Option<Vec3>) -> Option<&'static str> {
        let mut pts = vec![pos];
        if let Some(c) = towards {
            let d = (c - pos).normalize_or_zero();
            let vs = world.voxel_size();
            pts.extend([pos + d * vs * 0.5, pos + d * vs * 1.5]);
        }
        for p in pts {
            let id = world.material_at(p).map(|(_, m)| m).unwrap_or_else(|| world.occupancy.material_at(p));
            if let Some(m) = world.palette.get(id) {
                return Some(impact_class(m));
            }
        }
        None
    }

    /// A footstep on a surface (`moloz:step/<surface>`, falling back to concrete).
    /// `weight` 0..1: sneaking .. landing from a jump.
    pub fn footstep(&mut self, pos: Vec3, surface: &str, weight: f32) -> super::VoiceId {
        self.footstep_with(pos, surface, weight, false)
    }

    /// `footstep` for bare feet (`bare` param of the step patches).
    pub fn footstep_with(&mut self, pos: Vec3, surface: &str, weight: f32, bare: bool) -> super::VoiceId {
        let play = Play::at(pos).param("weight", weight).param("bare", if bare { 1.0 } else { 0.0 });
        self.play_first(&[&format!("moloz:step/{surface}"), "moloz:step/concrete"], play)
    }

    /// Plays the first of several sound names that exists (missing ones are remembered,
    /// not looked up again).
    pub fn play_first(&mut self, names: &[&str], play: Play) -> super::VoiceId {
        for n in names {
            if self.missing.contains(*n) {
                continue;
            }
            match self.load(n) {
                Ok(id) => return self.play_with(id, play),
                Err(e) => {
                    self.missing.insert(n.to_string());
                    log::debug!("{e:#}");
                }
            }
        }
        if let Some(n) = names.first() {
            self.error(format!("no sound for {n} (tried {names:?})"));
        }
        0
    }

    /// Turns the world's events of the last frame into sounds.
    pub(crate) fn world_events(&mut self, world: &mut World) {
        let events = world.take_sound_events();
        let now = self.time;
        // Delayed sounds.
        let mut due = Vec::new();
        self.world_state.pending.retain(|(t, n, p)| {
            if *t <= now {
                due.push((n.clone(), p.clone()));
                false
            } else {
                true
            }
        });
        for (n, p) in due {
            self.play_first(&[&n], p);
        }
        if !self.world_sounds || self.is_null() {
            return;
        }
        self.world_state.recent_impacts.retain(|t| now - *t < 0.25);
        for ev in events {
            match ev {
                Event::Impact { body, at, power } => {
                    if self.world_state.recent_impacts.len() >= 6 || now - self.world_state.last[0] < 0.02 {
                        continue;
                    }
                    self.world_state.last[0] = now;
                    self.world_state.recent_impacts.push(now);
                    let centre = world.bounds(body).map(|(a, b)| (a + b) * 0.5);
                    let class = Self::impact_class_at(world, at, centre).unwrap_or("concrete");
                    let p = Play::at(at).param("power", power.clamp(0.0, 1.0));
                    self.play_first(&[&format!("moloz:impact/{class}"), "moloz:impact/wood"], p);
                }
                Event::Carved { at, removed } => {
                    if now - self.world_state.last[1] < 0.08 || removed < 3 {
                        continue;
                    }
                    self.world_state.last[1] = now;
                    let amount = (removed as f32 / 400.0).clamp(0.05, 1.0);
                    self.play_first(&["moloz:impact/debris"], Play::at(at).param("amount", amount));
                }
                Event::Collapsed { body } => {
                    if now - self.world_state.last[2] < 0.3 {
                        continue;
                    }
                    self.world_state.last[2] = now;
                    if let Some((a, b)) = world.bounds(body) {
                        let size = (b - a).length();
                        self.play_first(&["moloz:impact/collapse"], Play::at((a + b) * 0.5).param("size", size));
                    }
                }
                Event::Explosion { at, radius } => {
                    if now - self.world_state.last[3] < 0.05 {
                        continue;
                    }
                    self.world_state.last[3] = now;
                    self.play_first(&["moloz:boom/explosion"], Play::at(at).param("size", radius));
                }
                Event::Lightning { at, distance } => {
                    self.world_state.last[4] = now;
                    let p = Play::at(at).param("distance", distance);
                    self.world_state.pending.push((now + distance / 343.0, "moloz:boom/thunder".into(), p));
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mat(name: &str, behavior: Behavior) -> Material {
        let json = format!(r##"{{"name": "{name}", "color": "#808080"}}"##);
        let mut m: Material = serde_json::from_str(&json).unwrap();
        m.behavior = behavior;
        m
    }

    #[test]
    fn world_events_make_sounds() {
        let mut world = World::new(0.1, Vec3::splat(-3.2), glam::UVec3::splat(64));
        let mut a = Audio::offline(48000.0, true);
        world.post(Event::Impact { body: 99, at: Vec3::new(1.0, 0.0, -2.0), power: 0.7 });
        world.post_event("door", "open");
        world.post(Event::Lightning { at: Vec3::new(0.0, 50.0, -300.0), distance: 343.0 });
        assert_eq!(world.events().len(), 3);
        a.world_events(&mut world);
        assert_eq!(world.events().len(), 3, "the game's queue is untouched");
        assert!(world.take_sound_events().is_empty());
        for _ in 0..60 {
            a.pump(0.01);
        }
        let peak = a.recording().unwrap().iter().map(|f| f[0].abs()).fold(0.0, f32::max);
        assert!(peak > 0.001, "impact fell back to moloz:impact/wood and played");
        // Thunder waits distance / 343 s.
        assert_eq!(a.world_state.pending.len(), 1);
    }

    #[test]
    fn classifies_materials() {
        assert_eq!(impact_class(&mat("oak_plank", Behavior::Auto)), "wood");
        assert_eq!(impact_class(&mat("rusty_steel", Behavior::Auto)), "metal");
        assert_eq!(impact_class(&mat("thing", Behavior::Metal)), "metal");
        assert_eq!(impact_class(&mat("bunker_wall", Behavior::Brittle)), "concrete");
        assert_eq!(surface_class(&mat("floor_grate", Behavior::Metal)), "grate");
        assert_eq!(surface_class(&mat("wet_grass", Behavior::Soft)), "grass");
        assert_eq!(surface_class(&mat("ward_tile", Behavior::Brittle)), "tile");
        assert_eq!(surface_class(&mat("crate", Behavior::Auto)), "wood");
    }
}
