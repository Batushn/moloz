//! Forest Island: a procedurally generated island with biomes (ancient forest with giant
//! oaks, flower meadow, snowy pine mountains, red canyons, beaches, lakes), day and night,
//! weather and fireflies, to walk and fly around in — the example of a whole game on Moloz.
//!
//!   cargo run --release --example forest [-- SEED] [--occupancy 2]
//!
//! WASD/Shift/Space/Ctrl move, V fly, LMB dig, RMB blast, 1–4 time of day, K weather,
//! F3 performance. The world is built in `island.rs` (columns of height and biome, then
//! chunked terrain), plants grow in `trees.rs`, materials are in `palette.rs`.

mod island;
mod palette;
mod trees;

use island::{Biome, Island, ORIGIN, VS, WATER};
use moloz::prelude::*;
use palette::Mats;

struct Forest {
    seed: u32,
    me: Option<FirstPerson>,
    island: Option<Island>,
    mats: Option<Mats>,
    /// Fixed camera for screenshots (`view` command); the player is frozen meanwhile.
    view: Option<(Vec3, f32, f32)>,
    time_of_day: usize,
    /// Index into `WEATHER` (K cycles it).
    weather: usize,
    /// Firefly emitters, only on at night.
    fireflies: Vec<usize>,
    /// Lights next to glowing mushrooms, only on at night.
    glow_lights: Vec<usize>,
    cooldown: f32,
    /// Draw the biome panel and hints (`hud off` for clean captures).
    hud: bool,
    build_ms: f32,
    plants: usize,
}

/// Weather presets K cycles through, with their names on screen.
const WEATHER: [(&str, &str); 7] = [("fair", "fair"), ("cloudy", "cloudy"), ("overcast", "overcast"), ("rain", "rain"), ("storm", "storm"), ("snow", "snow"), ("clear", "clear")];

fn time_of_day(w: &mut World, which: usize) {
    let env = &mut w.env;
    let (sun_dir, sun, intensity, zenith, horizon, ground, ambient, fog, fog_color): ([f32; 3], &str, f32, &str, &str, &str, f32, f32, &str) = match which {
        0 => ([-0.75, -0.35, -0.55], "#ffcf9a", 3.8, "#5d8cc8", "#f0d2b4", "#6a6050", 0.8, 0.02, "#ffe6cc"),
        1 => ([-0.3, -0.9, -0.3], "#fff3e0", 5.0, "#3b74c9", "#bcd6ee", "#66604f", 0.95, 0.006, "#ffffff"),
        2 => ([0.7, -0.28, 0.65], "#ffb470", 4.0, "#4b6ca6", "#f0b28a", "#5a4a3c", 0.65, 0.016, "#ffd2ad"),
        _ => ([-0.35, -0.7, 0.6], "#9db4ff", 0.5, "#03060e", "#0a1120", "#06070a", 0.25, 0.02, "#9fb4ff"),
    };
    env.sun_dir = sun_dir;
    env.sun_color = sun.into();
    env.sun_intensity = intensity;
    env.sky_zenith = zenith.into();
    env.sky_horizon = horizon.into();
    env.ground = ground.into();
    env.ambient_intensity = ambient;
    env.volumetric = fog;
    env.volumetric_color = fog_color.into();
}

impl Game for Forest {
    fn init(&mut self, e: &mut Engine) -> Result<()> {
        if let Some(s) = e.args.first().and_then(|a| a.parse().ok()) {
            self.seed = s;
        }
        let started = std::time::Instant::now();
        e.world = World::new(VS, ORIGIN, UVec3::new(island::SIZE as u32, island::HEIGHT as u32, island::SIZE as u32));
        // `--occupancy N`: shadow/AO cells N voxels wide (less memory, coarser shadows).
        if let Some(n) = e.args.iter().position(|a| a == "--occupancy").and_then(|i| e.args.get(i + 1)).and_then(|v| v.parse::<f32>().ok()) {
            e.world.set_occupancy_cell(VS * n);
        }
        let m = Mats::register(&mut e.world);
        let isl = Island::new(self.seed);
        self.plants = island::build(&mut e.world, &m, &isl);

        e.world.water = Some(Water { level: WATER, area: None, color: "#0b3442".into(), shallow: "#3a9f97".into(), clarity: 5.0, waves: 0.06, wave_length: 6.0 });
        e.world.env = Environment {
            sun_softness: 0.02,
            shadow_samples: 2,
            ao_strength: 0.95,
            fog_density: 0.003,
            volumetric_height: 12.0,
            volumetric_anisotropy: 0.6,
            volumetric_noise: 0.5,
            ..Environment::default()
        };
        e.world.style = Style {
            vignette: 0.3,
            voxel_jitter: 0.06,
            grid: 0.0,
            auto_exposure: 0.6,
            bloom: 0.35,
            anamorphic: 0.15,
            lens_flare: 0.15,
            chromatic: 0.15,
            grain: 0.08,
            sharpen: 0.3,
            saturation: 1.1,
            contrast: 1.05,
            crosshair: 2.0,
            ..Style::default()
        };
        e.world.min_debris_voxels = 3;
        // Trees stand on the terrain: dig them out and they topple.
        e.world.foundation_level = ORIGIN.y + 3.0;
        e.world.settle_all();
        e.world.kill_y = -20.0;
        self.time_of_day = 0;
        time_of_day(&mut e.world, 0);
        e.world.weather = Weather::fair();

        // Night life: fireflies over the forest and meadows, light from glowing mushrooms.
        let mut rng = moloz::procgen::Rng::new(self.seed as u64);
        for _ in 0..400 {
            let (x, z) = (rng.range(-45.0, 45.0), rng.range(-45.0, 45.0));
            let (b, h) = isl.at(x, z);
            if matches!(b, Biome::Forest | Biome::Meadow) && self.fireflies.len() < 40 {
                let em = Emitter::new(Preset::Fireflies, Vec3::new(x, h + 1.2, z), 1.5).disabled();
                self.fireflies.push(e.world.particles.add_emitter(em));
            }
        }
        for spot in isl.glow_spots(&m).into_iter().take(24) {
            self.glow_lights.push(e.world.lights.len());
            e.world.lights.push(Light { intensity: 0.0, volumetric: 0.6, ..Light::point(spot + Vec3::Y * 0.3, "#62f5e2", 1.2, 4.0) });
        }

        let spawn = isl.spawn();
        let mut me = FirstPerson::spawn(&mut e.world, spawn + Vec3::Y * 0.5);
        // Face the middle of the island.
        me.yaw = (spawn.x).atan2(spawn.z).to_degrees();
        self.me = Some(me);
        self.island = Some(isl);
        self.mats = Some(m);
        e.camera.fov = 75.0;
        e.camera.near = 0.03;
        e.camera.far = 900.0;
        self.build_ms = started.elapsed().as_secs_f32() * 1000.0;
        log::info!("island {} built in {:.0} ms: {} bodies, {} plants", self.seed, self.build_ms, e.world.body_count(), self.plants);
        // Sound: forest acoustics and a weather soundscape (rain and wind follow the weather).
        e.audio.set_acoustics(moloz::audio::Acoustics::named("forest").expect("preset"));
        if let Err(err) = e.audio.set_ambience(Some("moloz:scape/outdoor_storm"), 3.0) {
            log::warn!("ambience: {err:#}");
        }
        Ok(())
    }

    fn update(&mut self, e: &mut Engine, dt: f32) {
        for (k, key) in [Key::Digit1, Key::Digit2, Key::Digit3, Key::Digit4].into_iter().enumerate() {
            if e.input.key_pressed(key) {
                self.set_time(e, k);
            }
        }
        if e.input.key_pressed(Key::KeyK) {
            self.weather = (self.weather + 1) % WEATHER.len();
            e.world.set_weather(Weather::named(WEATHER[self.weather].0).expect("preset"), 8.0);
        }
        for ev in e.world.take_events() {
            if let Event::Lightning { distance, .. } = ev {
                log::info!("lightning {distance:.0} m away: thunder in {:.1} s", distance / 343.0);
            }
        }
        let me = self.me.as_mut().expect("spawned in init");
        me.enabled = self.view.is_none() && (e.input.captured || e.headless);
        me.update(e, dt);
        // Footsteps by the ground under the feet, a thud on landing.
        if !me.flying && (me.stepped || me.landed > 2.0) {
            let feet = me.feet(&e.world);
            let surface = moloz::audio::Audio::surface_at(&e.world, feet);
            let weight = if me.landed > 2.0 { 1.0 } else { 0.55 };
            e.audio.footstep(feet, surface, weight);
        }
        if let Some((pos, yaw, pitch)) = self.view {
            e.camera.pos = pos;
            e.camera.yaw = yaw;
            e.camera.pitch = pitch;
        }

        // Dig and blast.
        self.cooldown -= dt;
        let aim = e.camera.forward();
        if e.input.captured && e.input.mouse(MOUSE_LEFT) && self.cooldown <= 0.0 {
            self.cooldown = 0.12;
            if let Some(hit) = e.world.raycast(e.camera.pos, aim, 60.0) {
                let color = e.world.palette.get(hit.material).map_or(Vec3::splat(0.5), |m| Vec3::from(hex_to_linear(&m.color)));
                e.world.carve_sphere(hit.pos - hit.normal * 0.1, 0.45, 1.5);
                e.world.particles.chips(hit.pos, hit.normal, color, 12);
                e.world.particles.emit(Preset::Dust, hit.pos, hit.normal, 5);
            }
        }
        if e.input.captured && e.input.mouse_pressed(MOUSE_RIGHT) {
            if let Some(hit) = e.world.raycast(e.camera.pos, aim, 80.0) {
                blast(e, hit.pos);
            }
        }
        self.hud(e);
    }

    fn command(&mut self, e: &mut Engine, line: &str) -> Option<Result<String>> {
        let w: Vec<&str> = line.split_whitespace().collect();
        let n = |i: usize| w.get(i).and_then(|v| v.parse::<f32>().ok());
        Some(Ok(match w.first().copied()? {
            // view X Y Z YAW PITCH: fixed camera; "view off" hands it back to the player.
            "view" => {
                self.view = match (n(1), n(2), n(3)) {
                    (Some(x), Some(y), Some(z)) => Some((Vec3::new(x, y, z), n(4).unwrap_or(0.0), n(5).unwrap_or(0.0))),
                    _ => None,
                };
                String::new()
            }
            // hud off: no panel, hints or crosshair (clean captures).
            "hud" => {
                self.hud = w.get(1).is_none_or(|v| *v != "off");
                e.world.style.crosshair = if self.hud { 1.0 } else { 0.0 };
                String::new()
            }
            // overview: high above the island, looking down at it.
            "overview" => {
                self.view = Some((Vec3::new(0.0, 48.0, 62.0), 0.0, -38.0));
                String::new()
            }
            "tp" => {
                let (Some(x), Some(z)) = (n(1), n(2)) else { return Some(Err(anyhow!("usage: tp X Z [YAW PITCH]"))) };
                let h = self.island.as_ref()?.at(x, z).1;
                let me = self.me.as_mut()?;
                me.teleport(&mut e.world, Vec3::new(x, h.max(WATER) + 0.6, z));
                me.yaw = n(3).unwrap_or(me.yaw);
                me.pitch = n(4).unwrap_or(me.pitch);
                String::new()
            }
            "time" => {
                self.set_time(e, n(1).unwrap_or(0.0) as usize);
                String::new()
            }
            "blast" => {
                let (Some(x), Some(y), Some(z)) = (n(1), n(2), n(3)) else { return Some(Err(anyhow!("usage: blast X Y Z"))) };
                blast(e, Vec3::new(x, y, z));
                String::new()
            }
            "biome" => {
                let (Some(x), Some(z)) = (n(1), n(2)) else { return Some(Err(anyhow!("usage: biome X Z"))) };
                let (b, h) = self.island.as_ref()?.at(x, z);
                format!("{} at height {h:.1} m", b.name())
            }
            "status" => {
                let me = self.me.as_ref()?;
                let feet = me.feet(&e.world);
                let (b, h) = self.island.as_ref()?.at(feet.x, feet.z);
                format!(
                    "seed {} built in {:.0} ms | {} bodies, {} plants | feet {feet:.1?} on {} (ground {h:.1}) grounded {} swimming {}",
                    self.seed,
                    self.build_ms,
                    e.world.body_count(),
                    self.plants,
                    b.name(),
                    me.grounded,
                    me.swimming
                )
            }
            _ => return None,
        }))
    }
}

impl Forest {
    fn set_time(&mut self, e: &mut Engine, k: usize) {
        self.time_of_day = k.min(3);
        time_of_day(&mut e.world, self.time_of_day);
        let night = self.time_of_day == 3;
        for &i in &self.fireflies {
            e.world.particles.emitters[i].enabled = night;
        }
        for &i in &self.glow_lights {
            e.world.lights[i].intensity = if night { 1.2 } else { 0.0 };
        }
    }

    fn hud(&self, e: &mut Engine) {
        if !self.hud {
            return;
        }
        let Some(me) = &self.me else { return };
        let Some(isl) = &self.island else { return };
        let feet = if self.view.is_some() { e.camera.pos } else { me.feet(&e.world) };
        let (biome, _) = isl.at(feet.x, feet.z);
        let ui = &mut e.ui;
        let ink = Ui::color("#f3f5f8", 0.95);
        let dim = Ui::color("#f3f5f8", 0.6);
        let title = biome.name();
        let w = ui.text_width(20.0, title) + 28.0;
        ui.rect(16.0, 16.0, w.max(150.0), 52.0, 12.0, Ui::color("#0b0e14", 0.45));
        ui.text(30.0, 22.0, 20.0, ink, title);
        let sky = WEATHER[self.weather].1;
        let sub = if me.flying { format!("flying  •  {sky}") } else { format!("{:.0}, {:.0}  •  {sky}", feet.x, feet.z) };
        ui.text(30.0, 46.0, 13.0, dim, &sub);
        if self.view.is_none() {
            let h = ui.height();
            ui.text(16.0, h - 28.0, 13.0, dim, "WASD/Shift/Space  •  V fly  •  LMB dig  •  RMB blast  •  1-4 time of day  •  K weather  •  F3 performance");
        }
    }
}

fn blast(e: &mut Engine, at: Vec3) {
    e.world.blast(at, 1.6, 3.0);
}

fn main() -> Result<()> {
    run(
        "Forest Island",
        Forest {
            seed: 7,
            me: None,
            island: None,
            mats: None,
            view: None,
            time_of_day: 0,
            weather: 0,
            fireflies: Vec::new(),
            glow_lights: Vec::new(),
            cooldown: 0.0,
            hud: true,
            build_ms: 0.0,
            plants: 0,
        },
    )
}
