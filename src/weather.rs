//! Weather: volumetric clouds, rain, snow, wind, lightning, and surfaces that get wet or
//! snowed on where the sky reaches them.
//!
//! ```ignore
//! world.set_weather(Weather::storm(), 20.0);   // blend into a storm over 20 s
//! world.weather.wind = [6.0, 0.0, 2.0];        // or edit fields directly
//! if world.wetness() > 0.5 { /* slippery */ }
//! for ev in world.take_events() {
//!     if let Event::Lightning { distance, .. } = ev { thunder_after(distance / 343.0) }
//! }
//! ```
//!
//! `World::weather` is plain data (also a `weather` block in scene files). The engine calls
//! `update_weather` once per frame: it blends towards a target set by `set_weather`, lets
//! surfaces get wet or snowed on and dry again, strikes lightning (`Event::Lightning`),
//! drifts the clouds with the wind and throws little splashes around the camera.

use crate::events::Event;
use crate::particles::{Look, Particle};
use crate::world::World;
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Weather {
    /// Share of the sky covered by clouds: 0 = clear, 0.4 = fair, 1 = overcast.
    pub clouds: f32,
    /// How thick (and so how dark underneath) the clouds are: 0.3 = wispy, 1 = heavy.
    pub cloud_density: f32,
    /// Height of the cloud base above y = 0, in metres.
    pub cloud_altitude: f32,
    /// Thickness of the cloud layer in metres (thin = flat stratus, thick = towering cumulus).
    pub cloud_thickness: f32,
    /// Size of the cloud shapes: 1 = default, 2 = twice as big.
    pub cloud_scale: f32,
    /// Rain, 0 = none, 1 = downpour.
    pub rain: f32,
    /// Snowfall, 0 = none, 1 = blizzard.
    pub snow: f32,
    /// Wind in m/s. Drifts clouds, slants rain and snow, carries smoke (`particles.wind`).
    pub wind: [f32; 3],
    /// Lightning strikes per minute.
    pub lightning: f32,
    /// Extra distance haze per metre (rain and mist make the distance grey).
    pub haze: f32,
}

impl Default for Weather {
    fn default() -> Self {
        Self::clear()
    }
}

impl Weather {
    /// Blue sky, no clouds (what every scene had before weather existed).
    pub fn clear() -> Self {
        Self {
            clouds: 0.0,
            cloud_density: 0.6,
            cloud_altitude: 1400.0,
            cloud_thickness: 1600.0,
            cloud_scale: 1.0,
            rain: 0.0,
            snow: 0.0,
            wind: [0.0; 3],
            lightning: 0.0,
            haze: 0.0,
        }
    }

    /// A few fair-weather cumulus.
    pub fn fair() -> Self {
        Self { clouds: 0.38, cloud_density: 0.55, wind: [1.5, 0.0, 0.5], ..Self::clear() }
    }

    /// Big clouds with blue gaps.
    pub fn cloudy() -> Self {
        Self { clouds: 0.5, cloud_density: 0.75, wind: [3.0, 0.0, 1.0], ..Self::clear() }
    }

    /// A grey lid of low, flat cloud.
    pub fn overcast() -> Self {
        Self { clouds: 0.97, cloud_density: 0.8, cloud_altitude: 900.0, cloud_thickness: 900.0, wind: [3.0, 0.0, 1.5], haze: 0.004, ..Self::clear() }
    }

    pub fn rain() -> Self {
        Self { clouds: 0.95, cloud_density: 1.0, cloud_altitude: 800.0, cloud_thickness: 1200.0, rain: 0.6, wind: [3.0, 0.0, 1.0], haze: 0.012, ..Self::clear() }
    }

    /// Heavy rain, strong wind, lightning.
    pub fn storm() -> Self {
        Self {
            clouds: 1.0,
            cloud_density: 1.4,
            cloud_altitude: 700.0,
            cloud_thickness: 2200.0,
            rain: 1.0,
            wind: [9.0, 0.0, 3.0],
            lightning: 5.0,
            haze: 0.02,
            ..Self::clear()
        }
    }

    pub fn snow() -> Self {
        Self { clouds: 0.92, cloud_density: 0.8, cloud_altitude: 900.0, cloud_thickness: 1000.0, snow: 0.7, wind: [2.0, 0.0, 0.8], haze: 0.01, ..Self::clear() }
    }

    /// Low clouds and thick mist, no rain.
    pub fn fog() -> Self {
        Self { clouds: 0.85, cloud_density: 0.6, cloud_altitude: 600.0, cloud_thickness: 700.0, haze: 0.045, wind: [0.5, 0.0, 0.2], ..Self::clear() }
    }

    /// A preset by name: clear, fair, cloudy, overcast, rain, storm, snow, fog.
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "clear" => Self::clear(),
            "fair" => Self::fair(),
            "cloudy" => Self::cloudy(),
            "overcast" => Self::overcast(),
            "rain" => Self::rain(),
            "storm" => Self::storm(),
            "snow" => Self::snow(),
            "fog" => Self::fog(),
            _ => return None,
        })
    }

    pub const NAMES: &'static [&'static str] = &["clear", "fair", "cloudy", "overcast", "rain", "storm", "snow", "fog"];

    /// Every field moved `t` (0..1) of the way from `self` to `to`.
    pub fn lerp(&self, to: &Weather, t: f32) -> Weather {
        let l = |a: f32, b: f32| a + (b - a) * t;
        Weather {
            clouds: l(self.clouds, to.clouds),
            cloud_density: l(self.cloud_density, to.cloud_density),
            cloud_altitude: l(self.cloud_altitude, to.cloud_altitude),
            cloud_thickness: l(self.cloud_thickness, to.cloud_thickness),
            cloud_scale: l(self.cloud_scale, to.cloud_scale),
            rain: l(self.rain, to.rain),
            snow: l(self.snow, to.snow),
            wind: [l(self.wind[0], to.wind[0]), l(self.wind[1], to.wind[1]), l(self.wind[2], to.wind[2])],
            lightning: l(self.lightning, to.lightning),
            haze: l(self.haze, to.haze),
        }
    }
}

/// What the weather has done so far (not part of the scene description).
#[derive(Clone, Debug, Default)]
pub(crate) struct WeatherState {
    /// (from, to, seconds done, seconds total).
    blend: Option<(Weather, Weather, f32, f32)>,
    pub wetness: f32,
    pub snow_cover: f32,
    /// Brightness of the current lightning flash (0 = none).
    pub flash: f32,
    flash_left: f32,
    /// Where the latest strike lit the sky from (for the flash direction).
    pub flash_dir: Vec3,
    next_strike: f32,
    /// How far the clouds have drifted, metres.
    pub cloud_offset: Vec2,
    splash_carry: f32,
    rng: u64,
    /// Whether the weather has ever set `particles.wind` (so it can hand it back).
    owns_wind: bool,
}

impl WeatherState {
    fn rand(&mut self) -> f32 {
        if self.rng == 0 {
            self.rng = 0x2545_F491_4F6C_DD1D;
        }
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 40) as f32 / (1u64 << 24) as f32
    }
}

impl World {
    /// Blends from the current weather to `to` over `seconds` (0 = at once).
    pub fn set_weather(&mut self, to: Weather, seconds: f32) {
        if seconds <= 0.0 {
            self.weather = to;
            self.weather_state.blend = None;
        } else {
            self.weather_state.blend = Some((self.weather.clone(), to, 0.0, seconds));
        }
    }

    /// The weather being blended towards, if a change is under way.
    pub fn weather_target(&self) -> Option<&Weather> {
        self.weather_state.blend.as_ref().map(|b| &b.1)
    }

    /// How wet exposed surfaces are, 0..1. Rises while it rains, dries afterwards.
    pub fn wetness(&self) -> f32 {
        self.weather_state.wetness
    }

    /// How much snow lies on exposed upward faces, 0..1.
    pub fn snow_cover(&self) -> f32 {
        self.weather_state.snow_cover
    }

    pub fn set_wetness(&mut self, v: f32) {
        self.weather_state.wetness = v.clamp(0.0, 1.0);
    }

    pub fn set_snow_cover(&mut self, v: f32) {
        self.weather_state.snow_cover = v.clamp(0.0, 1.0);
    }

    /// Brightness of the lightning flash right now (0 = none). The renderer lights the sky,
    /// clouds and open ground with it.
    pub fn lightning_flash(&self) -> f32 {
        self.weather_state.flash
    }

    /// Strikes lightning now: a flash and `Event::Lightning`. `at` = where it hits.
    pub fn strike_lightning(&mut self, at: Vec3, from: Vec3) {
        let s = &mut self.weather_state;
        s.flash = 1.0;
        s.flash_left = 0.35 + s.rand() * 0.25;
        s.flash_dir = (at - from).normalize_or(Vec3::Y);
        s.flash_dir.y = s.flash_dir.y.abs().max(0.3);
        s.flash_dir = s.flash_dir.normalize();
        let distance = at.distance(from);
        self.post(Event::Lightning { at, distance });
    }

    /// The cloud layer's drift so far, metres (the renderer moves the clouds by it).
    pub fn cloud_offset(&self) -> Vec2 {
        self.weather_state.cloud_offset
    }

    /// Advances the weather by `dt` seconds. `focus` is where the player is (splashes and
    /// lightning happen around it). Called by the engine every frame.
    pub fn update_weather(&mut self, dt: f32, focus: Vec3) {
        if let Some((from, to, done, total)) = &mut self.weather_state.blend {
            *done += dt;
            let t = (*done / *total).clamp(0.0, 1.0);
            let t = t * t * (3.0 - 2.0 * t);
            self.weather = from.lerp(to, t);
            if *done >= *total {
                self.weather_state.blend = None;
            }
        }
        let w = self.weather.clone();
        let wind = Vec3::from(w.wind);
        let s = &mut self.weather_state;

        // Clouds drift with the wind (faster up there than down here).
        s.cloud_offset += Vec2::new(wind.x, wind.z) * dt * 4.0;
        if wind != Vec3::ZERO || s.owns_wind {
            self.particles.wind = wind;
            s.owns_wind = wind != Vec3::ZERO;
        }

        // Surfaces get wet in a minute of rain and dry over a few; snow settles and melts.
        let rain = w.rain.clamp(0.0, 1.0);
        if rain > 0.01 {
            s.wetness = (s.wetness + dt * rain / 25.0).min(1.0);
        } else {
            s.wetness = (s.wetness - dt / 150.0).max(0.0);
        }
        let snow = w.snow.clamp(0.0, 1.0);
        if snow > 0.01 {
            s.snow_cover = (s.snow_cover + dt * snow / 40.0).min(1.0);
        } else {
            let melt = if rain > 0.01 { 1.0 / 30.0 } else { 1.0 / 240.0 };
            s.snow_cover = (s.snow_cover - dt * melt).max(0.0);
        }

        // Lightning: a bright flash with a flicker or two, then darkness.
        if s.flash_left > 0.0 {
            s.flash_left -= dt;
            let flicker = (s.flash_left * 47.0).sin() * 0.5 + 0.5;
            s.flash = (s.flash_left / 0.4).clamp(0.0, 1.0) * (0.35 + 0.65 * flicker);
            if s.flash_left <= 0.0 {
                s.flash = 0.0;
            }
        }
        let mut strike = None;
        if w.lightning > 0.0 {
            s.next_strike -= dt;
            if s.next_strike <= 0.0 {
                // Exponential gaps: strikes bunch up and pause like real ones.
                let mean = 60.0 / w.lightning;
                s.next_strike = -mean * (1.0 - s.rand() * 0.98).ln();
                let angle = s.rand() * std::f32::consts::TAU;
                let dist = 300.0 + s.rand() * 2500.0;
                strike = Some(focus + Vec3::new(angle.cos() * dist, 0.0, angle.sin() * dist));
            }
        } else {
            s.next_strike = 2.0;
        }
        if let Some(at) = strike {
            self.strike_lightning(at, focus);
        }

        // Splashes where rain lands near the player.
        if rain > 0.01 {
            let s = &mut self.weather_state;
            s.splash_carry += dt * rain * 260.0;
            let count = s.splash_carry as u32;
            s.splash_carry -= count as f32;
            for _ in 0..count.min(40) {
                let s = &mut self.weather_state;
                let (a, r) = (s.rand() * std::f32::consts::TAU, 1.0 + s.rand().sqrt() * 13.0);
                let (jx, jz, ju) = (s.rand(), s.rand(), s.rand());
                let x = focus.x + a.cos() * r;
                let z = focus.z + a.sin() * r;
                let Some(y) = self.rain_lands_at(x, z, focus.y + 30.0) else { continue };
                let at = Vec3::new(x, y + 0.01, z);
                for k in 0..2 {
                    let dir = Vec3::new(jx - 0.5 + k as f32 * 0.3, 1.0, jz - 0.5 - k as f32 * 0.2);
                    self.particles.spawn(Particle {
                        pos: at,
                        vel: dir * (0.9 + ju * 0.8),
                        age: 0.0,
                        life: 0.22 + ju * 0.12,
                        size: 0.018,
                        grow: 0.6,
                        color: Vec3::new(0.75, 0.8, 0.85),
                        opacity: 0.55,
                        glow: 0.0,
                        gravity: 1.0,
                        drag: 0.5,
                        look: Look::Chip,
                        bounce: false,
                        seed: ju,
                    });
                }
            }
        }
    }

    /// Height where rain falling down the column (x, z) from `from_y` lands: the first solid
    /// cell of the occupancy grid, or the water surface. `None` outside the grid.
    pub fn rain_lands_at(&self, x: f32, z: f32, from_y: f32) -> Option<f32> {
        let ground = self.occupancy.top_below(x, z, from_y);
        let water = self.water.as_ref().filter(|w| w.covers(x, z)).map(|w| w.level);
        match (ground, water) {
            (Some(g), Some(w)) => Some(g.max(w)),
            (g, w) => g.or(w),
        }
    }
}
