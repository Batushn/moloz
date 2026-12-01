//! The application loop: owns the window, the `Engine` state and the renderer, and calls
//! into your `Game`. Also implements headless mode and the scripted `--do` commands that
//! let a game be driven and screenshotted without a human at the keyboard.

use crate::camera::Camera;
use crate::input::Input;
use crate::render::{open_gpu, Renderer};
use crate::scene::SceneFile;
use crate::ui::Ui;
use crate::world::World;
use anyhow::{anyhow, bail, Context, Result};
use glam::{UVec3, Vec2, Vec3};
use std::sync::Arc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

/// Physics always advances in steps of this many seconds.
pub const FIXED_STEP: f32 = 1.0 / 60.0;

/// Everything a game can read and change.
pub struct Engine {
    pub world: World,
    pub camera: Camera,
    pub input: Input,
    /// Draw your interface into this every frame. See `ui.rs`.
    pub ui: Ui,
    /// Window (or screenshot) size in real pixels.
    pub screen: Vec2,
    /// True (default): the first click grabs and hides the cursor, for first-person games.
    /// Set to false for games played with a visible cursor.
    pub capture_cursor: bool,
    /// Seconds since start.
    pub time: f32,
    /// Number of completed frames.
    pub frame: u64,
    /// Set to true to close the game.
    pub quit: bool,
    /// True when running without a window (`--shot`).
    pub headless: bool,
    /// Pictures asked for with the `snap PATH` command (saved after the frame is drawn).
    pub snaps: Vec<String>,
    /// Sound: patches, playing, mixing, acoustics (`audio/mod.rs`, `docs/audio.md`).
    pub audio: crate::audio::Audio,
    /// Short text shown in the window title; use it as a makeshift HUD.
    pub status: String,
    /// Command-line arguments the engine did not consume.
    pub args: Vec<String>,
    /// GPU milliseconds per render pass from the last frames (empty if the GPU cannot measure).
    pub gpu_timings: Vec<(&'static str, f32)>,
    /// GPU milliseconds for the whole last frame (smoothed; 0 if unknown).
    pub gpu_frame_ms: f32,
    /// Seconds the last frame took, smoothed (CPU wall clock, includes waiting for vsync).
    pub frame_time: f32,
    /// Draw the performance overlay (toggle with F3).
    pub show_stats: bool,
    /// Game speed: 1 = normal, 0.2 = slow motion, 0 = paused physics. The frame rate and
    /// `time` are unaffected.
    pub time_scale: f32,
    /// Camera shake left (0 = still). Add with `shake`; fades by itself.
    pub trauma: f32,
    shake_view: (Vec3, f32, f32),
    script: Vec<(u64, String)>,
    accumulator: f32,
    release_click: bool,
}

/// Your game. `init` runs once before the first frame, `update` once per frame.
pub trait Game {
    fn init(&mut self, engine: &mut Engine) -> Result<()>;
    fn update(&mut self, engine: &mut Engine, dt: f32);
    /// Handles a `--do` command the engine does not know. Return `None` if it is not yours.
    fn command(&mut self, _engine: &mut Engine, _line: &str) -> Option<Result<String>> {
        None
    }
}

struct Options {
    shot: Option<String>,
    frames: u64,
    bench: u32,
    size: (u32, u32),
    vsync: bool,
    live: bool,
    audio: Option<String>,
    mute: bool,
}

impl Engine {
    fn new(args: Vec<String>, script: Vec<(u64, String)>, headless: bool, size: (u32, u32)) -> Self {
        Self {
            world: World::new(0.1, Vec3::new(-12.8, -1.6, -12.8), UVec3::new(256, 64, 256)),
            camera: Camera::default(),
            input: Input::default(),
            ui: Ui::new(),
            screen: Vec2::new(size.0 as f32, size.1 as f32),
            capture_cursor: true,
            release_click: false,
            time: 0.0,
            frame: 0,
            quit: false,
            headless,
            snaps: Vec::new(),
            audio: crate::audio::Audio::null(),
            status: String::new(),
            args,
            gpu_timings: Vec::new(),
            gpu_frame_ms: 0.0,
            frame_time: 1.0 / 60.0,
            show_stats: false,
            time_scale: 1.0,
            trauma: 0.0,
            shake_view: (Vec3::ZERO, 0.0, 0.0),
            script,
            accumulator: 0.0,
        }
    }

    /// Replaces the world and camera with the contents of a scene file.
    pub fn load_scene(&mut self, path: &str) -> Result<()> {
        let (world, camera) = SceneFile::load(path)?.build()?;
        self.world = world;
        self.camera = camera;
        Ok(())
    }

    /// Shakes the camera: 0.3 a thud, 1 a grenade at your feet. Builds up and fades.
    pub fn shake(&mut self, strength: f32) {
        self.trauma = (self.trauma + strength).min(1.5);
    }

    /// The camera as drawn: `camera` plus the current shake.
    pub fn view_camera(&self) -> Camera {
        let mut c = self.camera.clone();
        c.pos += self.shake_view.0;
        c.yaw += self.shake_view.1;
        c.pitch += self.shake_view.2;
        c
    }

    fn update_shake(&mut self, dt: f32) {
        for (at, strength) in self.world.take_shakes() {
            let d = at.distance(self.camera.pos);
            self.shake(strength * (1.0 - d / 60.0).max(0.0) / (1.0 + d * 0.12));
        }
        self.trauma = (self.trauma - dt * 1.4).max(0.0);
        let k = self.trauma * self.trauma;
        let t = self.time * 31.0;
        let wobble = |f: f32, o: f32| (t * f + o).sin() * 0.6 + (t * f * 2.3 + o * 1.7).sin() * 0.4;
        self.shake_view = (
            Vec3::new(wobble(1.0, 0.3), wobble(1.1, 1.9), wobble(0.9, 4.1)) * 0.06 * k,
            wobble(0.8, 2.6) * 2.5 * k,
            wobble(1.2, 5.3) * 2.5 * k,
        );
    }

    /// Seconds of real time that physics has not simulated yet. Add `velocity * physics_lag()`
    /// to a position read from physics to draw it without stutter at high frame rates.
    pub fn physics_lag(&self) -> f32 {
        self.accumulator
    }

    /// Runs one text command. These are the same commands `--do` accepts:
    ///
    /// - `cam X Y Z YAW PITCH` — move the camera
    /// - `look X Y Z` — aim the camera at a point
    /// - `carve X Y Z RADIUS [POWER]` — destroy a sphere of voxels
    /// - `shoot RADIUS [POWER]` — carve where the camera is looking
    /// - `blast X Y Z RADIUS [STRENGTH]` — an explosion: carves, scorches, pushes, dents
    /// - `explode X Y Z RADIUS STRENGTH` — push dynamic bodies away from a point
    /// - `style KEY VALUE` / `env KEY VALUE` — change one numeric field of `world.style` / `world.env`
    /// - `click X Y` — move the cursor to a pixel and press the left mouse button for one frame
    /// - `info` — print body and voxel counts
    /// - `fallen` — list dynamic bodies that are not debris
    /// - `timescale S`, `shake S` — slow motion, camera shake
    /// - `ignite X Y Z`, `extinguish X Y Z R`, `fires` — fire
    /// - `hole X Y Z SOFT MEDIUM HARD` — `World::make_hole`
    /// - `paint X Y Z R #RRGGBB [ALPHA] [CHANCE]` — spray paint
    /// - `rope X1 Y1 Z1 X2 Y2 Z2 [SLACK]` — a rope between two points (tied to whatever is there)
    /// - `path X1 Y1 Z1 X2 Y2 Z2` — find a walking path and draw it
    /// - `events` — print (and clear) the event queue
    /// - `debug` — show or hide debug drawing
    /// - `weather NAME [SECONDS]` — clear, fair, cloudy, overcast, rain, storm, snow, fog
    ///   (blends over SECONDS); `weather KEY VALUE` sets one field; `weather` prints it
    /// - `wind X Y Z`, `wet V`, `snowcover V`, `strike` (lightning near the camera)
    /// - `quality low|medium|high|ultra`
    pub fn command(&mut self, line: &str) -> Result<String> {
        if let Some(r) = self.audio.command(line) {
            return r;
        }
        let mut words = line.split_whitespace();
        let name = words.next().unwrap_or("");
        if name == "paint" {
            let rest: Vec<&str> = words.collect();
            let num = |i: usize| rest.get(i).and_then(|w| w.parse::<f32>().ok());
            let (Some(x), Some(y), Some(z), Some(r), Some(color)) = (num(0), num(1), num(2), num(3), rest.get(4)) else { bail!("usage: paint X Y Z R #RRGGBB [ALPHA] [CHANCE]") };
            let n = self.world.paint(Vec3::new(x, y, z), r, color, num(5).unwrap_or(1.0), num(6).unwrap_or(1.0));
            return Ok(format!("painted {n} voxels"));
        }
        if name == "snap" {
            let Some(path) = words.next() else { bail!("usage: snap PATH.png (headless with --live: saves this frame)") };
            self.snaps.push(path.to_string());
            return Ok(format!("snap {path}"));
        }
        if name == "events" {
            let list = self.world.take_events();
            let text: Vec<String> = list.iter().map(|e| format!("{e:?}")).collect();
            return Ok(format!("{} events: {}", list.len(), text.join("; ")));
        }
        if name == "weather" {
            let (a, b) = (words.next(), words.next());
            return match (a, b) {
                (None, _) => Ok(format!("{:?} wetness {:.2} snow cover {:.2}", self.world.weather, self.world.wetness(), self.world.snow_cover())),
                (Some(n), secs) if crate::weather::Weather::named(n).is_some() => {
                    let secs: f32 = secs.map(|v| v.parse()).transpose().context("seconds")?.unwrap_or(0.0);
                    self.world.set_weather(crate::weather::Weather::named(n).expect("checked"), secs);
                    Ok(String::new())
                }
                (Some(key), Some(v)) => {
                    let v: f32 = v.parse().with_context(|| format!("'{v}' is not a number"))?;
                    self.world.weather = set_field(&self.world.weather, key, v)?;
                    Ok(String::new())
                }
                (Some(n), None) => bail!("unknown weather '{n}'; presets: {}", crate::weather::Weather::NAMES.join(", ")),
            };
        }
        if name == "quality" {
            let q = words.next().and_then(crate::env::Quality::named).ok_or_else(|| anyhow!("usage: quality low|medium|high|ultra"))?;
            self.world.set_quality(q);
            return Ok(String::new());
        }
        if name == "style" || name == "env" {
            let (Some(key), Some(value)) = (words.next(), words.next()) else { bail!("usage: {name} KEY VALUE") };
            let value: f32 = value.parse().with_context(|| format!("'{value}' is not a number"))?;
            if name == "style" {
                self.world.style = set_field(&self.world.style, key, value)?;
            } else {
                self.world.env = set_field(&self.world.env, key, value)?;
            }
            return Ok(String::new());
        }
        let nums: Vec<f32> = words.map(|w| w.parse::<f32>().with_context(|| format!("'{w}' is not a number"))).collect::<Result<_>>()?;
        let need = |n: usize| if nums.len() < n { Err(anyhow!("'{name}' needs {n} numbers, got {}", nums.len())) } else { Ok(()) };
        match name {
            "wind" => {
                need(3)?;
                self.world.weather.wind = [nums[0], nums[1], nums[2]];
                Ok(String::new())
            }
            "wet" => {
                need(1)?;
                self.world.set_wetness(nums[0]);
                Ok(String::new())
            }
            "snowcover" => {
                need(1)?;
                self.world.set_snow_cover(nums[0]);
                Ok(String::new())
            }
            "strike" => {
                let f = self.camera.forward();
                let at = self.camera.pos + Vec3::new(f.x, 0.0, f.z).normalize_or(Vec3::NEG_Z) * 600.0;
                self.world.strike_lightning(at, self.camera.pos);
                Ok(String::new())
            }
            "cam" => {
                need(5)?;
                self.camera.pos = Vec3::new(nums[0], nums[1], nums[2]);
                self.camera.yaw = nums[3];
                self.camera.pitch = nums[4];
                Ok(String::new())
            }
            "look" => {
                need(3)?;
                self.camera.look_at(Vec3::new(nums[0], nums[1], nums[2]));
                Ok(format!("yaw {:.1} pitch {:.1}", self.camera.yaw, self.camera.pitch))
            }
            "carve" => {
                need(4)?;
                let r = self.world.carve_sphere(Vec3::new(nums[0], nums[1], nums[2]), nums[3], nums.get(4).copied().unwrap_or(1.0));
                Ok(format!("removed {} voxels, {} new bodies", r.removed, r.new_bodies.len()))
            }
            "shoot" => {
                need(1)?;
                match self.world.raycast(self.camera.pos, self.camera.forward(), 200.0) {
                    Some(hit) => {
                        let r = self.world.carve_sphere(hit.pos, nums[0], nums.get(1).copied().unwrap_or(1.0));
                        Ok(format!("hit {:.2?}: removed {} voxels, {} new bodies", hit.pos, r.removed, r.new_bodies.len()))
                    }
                    None => Ok("hit nothing".into()),
                }
            }
            "blast" => {
                need(4)?;
                self.world.blast(Vec3::new(nums[0], nums[1], nums[2]), nums[3], nums.get(4).copied().unwrap_or(4.0));
                Ok(String::new())
            }
            "explode" => {
                need(5)?;
                self.world.explode(Vec3::new(nums[0], nums[1], nums[2]), nums[3], nums[4]);
                Ok(String::new())
            }
            "click" => {
                need(2)?;
                self.input.cursor = Vec2::new(nums[0], nums[1]);
                self.input.set_mouse(0, true);
                self.release_click = true;
                Ok(String::new())
            }
            "fallen" => {
                // Every dynamic body that is not plain debris: what fell or bent.
                let list: Vec<String> = self
                    .world
                    .bodies()
                    .filter(|(_, b)| b.dynamic && b.name != "debris" && b.phys_handle().is_some())
                    .map(|(id, b)| format!("{}#{id}@{:.1},{:.1},{:.1}", b.name, b.pos.x, b.pos.y, b.pos.z))
                    .collect();
                Ok(format!("{} bodies: {}", list.len(), list.join(" ")))
            }
            "info" => {
                let (mut voxels, mut dynamic) = (0, 0);
                for (_, b) in self.world.bodies() {
                    voxels += b.volume.count();
                    dynamic += b.dynamic as usize;
                }
                Ok(format!("{} bodies ({dynamic} dynamic), {voxels} voxels", self.world.body_count()))
            }
            "timescale" => {
                need(1)?;
                self.time_scale = nums[0].max(0.0);
                Ok(String::new())
            }
            "shake" => {
                need(1)?;
                self.shake(nums[0]);
                Ok(String::new())
            }
            "ignite" => {
                need(3)?;
                let ok = self.world.ignite(Vec3::new(nums[0], nums[1], nums[2]));
                Ok(if ok { "burning".into() } else { "nothing flammable there".into() })
            }
            "extinguish" => {
                need(4)?;
                let c = Vec3::new(nums[0], nums[1], nums[2]);
                Ok(format!("put out {}", self.world.extinguish(c - nums[3], c + nums[3])))
            }
            "fires" => Ok(format!("{} burning voxels", self.world.fire_count())),
            "hole" => {
                need(6)?;
                let r = self.world.make_hole(Vec3::new(nums[0], nums[1], nums[2]), nums[3], nums[4], nums[5]);
                Ok(format!("removed {} voxels, {} new bodies", r.removed, r.new_bodies.len()))
            }
            "rope" => {
                need(6)?;
                let (a, b) = (Vec3::new(nums[0], nums[1], nums[2]), Vec3::new(nums[3], nums[4], nums[5]));
                let mat = match self.world.palette.find("rope") {
                    Some(m) => m,
                    None => self.world.palette.add(crate::material::Material::new("rope", "#8a6a43").dense(1200.0).rough(0.9).behave(crate::material::Behavior::Wood)),
                };
                let at = |w: &World, p: Vec3| w.material_at(p).map(|(id, _)| id);
                let (ba, bb) = (at(&self.world, a), at(&self.world, b));
                let spec = crate::joints::RopeSpec::new(mat).slack(nums.get(6).copied().unwrap_or(0.1));
                match self.world.add_rope(ba, a, bb, b, spec) {
                    Some(r) => Ok(format!("rope {r}: {:?} -> {:?}", ba, bb)),
                    None => bail!("could not make the rope"),
                }
            }
            "path" => {
                need(6)?;
                let (a, b) = (Vec3::new(nums[0], nums[1], nums[2]), Vec3::new(nums[3], nums[4], nums[5]));
                self.world.refresh_occupancy();
                match self.world.find_path(a, b, &crate::nav::PathOptions::walker()) {
                    Some(p) => {
                        self.world.debug.path_for(&p.points, if p.reached { "#40ff70" } else { "#ffb040" }, 30.0);
                        Ok(format!("{} points, {:.1} m, reached {}", p.points.len(), p.length, p.reached))
                    }
                    None => Ok("cannot stand at the start".into()),
                }
            }
            "debug" => {
                self.world.debug.hidden = !self.world.debug.hidden;
                Ok(String::new())
            }
            other => bail!("unknown command '{other}'. known: cam, look, carve, shoot, explode, style, env, click, info, fallen, timescale, shake, ignite, extinguish, fires, hole, paint, rope, path, events, debug"),
        }
    }

    /// Performance overlay: frame rate, and GPU time per render pass.
    fn draw_stats(&mut self) {
        let ui = &mut self.ui;
        let rows = self.gpu_timings.len() as f32 + 3.0;
        let (x, y, w) = (ui.width() - 250.0, 12.0, 238.0);
        ui.rect(x, y, w, 16.0 + rows * 19.0, 10.0, Ui::color("#0b0e14", 0.78));
        let ink = Ui::color("#e8eef5", 1.0);
        let dim = Ui::color("#93a1b3", 1.0);
        let fps = 1.0 / self.frame_time.max(1e-4);
        ui.text(x + 12.0, y + 8.0, 18.0, ink, &format!("{fps:.0} fps  {:.2} ms", self.frame_time * 1000.0));
        let total: f32 = self.gpu_timings.iter().map(|t| t.1).sum();
        let mut row = y + 32.0;
        ui.text(x + 12.0, row, 15.0, dim, &format!("GPU {:.2} ms   {} bodies", self.gpu_frame_ms, self.world.body_count()));
        row += 21.0;
        for (name, ms) in &self.gpu_timings {
            ui.text(x + 12.0, row, 14.0, dim, name);
            let bar = (ms / total.max(0.01) * 90.0).max(1.0);
            ui.rect(x + 100.0, row + 4.0, bar, 9.0, 3.0, Ui::color("#5fb3ff", 0.9));
            let t = format!("{ms:.2}");
            let tw = ui.text_width(14.0, &t);
            ui.text(x + w - 12.0 - tw, row, 14.0, ink, &t);
            row += 19.0;
        }
        ui.text(x + 12.0, row, 13.0, dim, &format!("{} particles  {} lights", self.world.particles.list.len(), self.world.lights.len()));
    }

    fn tick(&mut self, game: &mut dyn Game, dt: f32) {
        let due: Vec<String> = self.script.iter().filter(|(f, _)| *f == self.frame).map(|(_, c)| c.clone()).collect();
        for cmd in due {
            let result = game.command(self, &cmd).unwrap_or_else(|| self.command(&cmd));
            match result {
                Ok(out) if !out.is_empty() => println!("[frame {}] {cmd}: {out}", self.frame),
                Ok(_) => {}
                Err(e) => eprintln!("[frame {}] {cmd}: error: {e:#}", self.frame),
            }
        }
        self.ui.begin(self.screen, self.input.cursor, self.input.mouse_pressed(0));
        self.frame_time = self.frame_time * 0.95 + dt * 0.05;
        if self.input.key_pressed(KeyCode::F3) {
            self.show_stats = !self.show_stats;
        }
        game.update(self, dt);
        self.update_shake(dt);
        let focus = self.camera.pos;
        self.world.update_weather(dt, focus);
        self.world.sprites.update(dt * self.time_scale.max(0.0));
        let view = self.view_camera();
        self.world.debug.draw(&mut self.ui, &view, self.screen, dt);
        if self.show_stats {
            self.draw_stats();
        }
        self.accumulator = (self.accumulator + dt * self.time_scale.max(0.0)).min(FIXED_STEP * 4.0);
        while self.accumulator >= FIXED_STEP * 0.999 {
            let t = Instant::now();
            self.world.step(FIXED_STEP);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            if ms > crate::world::slow_ms() && crate::world::tracing() {
                eprintln!("[frame {}] slow physics step: {ms:.1} ms, {} bodies", self.frame, self.world.body_count());
            }
            self.accumulator -= FIXED_STEP;
        }
        let cam = self.view_camera();
        self.audio.update(&mut self.world, &cam, dt);
        self.input.end_frame();
        if std::mem::take(&mut self.release_click) {
            self.input.set_mouse(0, false);
        }
        self.time += dt;
        self.frame += 1;
    }
}

/// Returns a copy of a settings struct with one numeric field replaced.
fn set_field<T: serde::Serialize + serde::de::DeserializeOwned>(settings: &T, key: &str, value: f32) -> Result<T> {
    let mut json = serde_json::to_value(settings)?;
    let map = json.as_object_mut().ok_or_else(|| anyhow!("settings are not an object"))?;
    match map.get(key) {
        Some(v) if v.is_number() => map.insert(key.into(), value.into()),
        Some(_) => bail!("'{key}' is not a number"),
        None => bail!("no field '{key}'. fields: {:?}", map.keys().collect::<Vec<_>>()),
    };
    Ok(serde_json::from_value(json)?)
}

const USAGE: &str = "engine options:
  --shot FILE.png   render without a window, save a screenshot, exit
  --frames N        with --shot: simulate N frames first (default 1)
  --bench N         with --shot: also time N simulated and rendered frames
  --size WxH        window or screenshot size (default 1280x720)
  --do \"F: CMD\"     run a command at frame F (repeatable); see Engine::command
  --novsync         window: draw as fast as possible (for measuring frame rate)
  --live            with --shot: draw every simulated frame (shows TAA in motion; slower);
                    then --do \"N: snap PATH.png\" saves frame N too (motion strips)
  --audio FILE.wav  with --shot: mix the game's sound offline and save it (+ FILE.spectrum.png)
  --mute            window: no sound output
any other argument is passed to the game";

fn parse_args() -> Result<(Options, Vec<String>, Vec<(u64, String)>)> {
    let mut opts = Options { shot: None, frames: 1, bench: 0, size: (1280, 720), vsync: true, live: false, audio: None, mute: false };
    let (mut rest, mut script) = (Vec::new(), Vec::new());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| anyhow!("{name} needs a value\n{USAGE}"));
        match a.as_str() {
            "--shot" => opts.shot = Some(value("--shot")?),
            "--frames" => opts.frames = value("--frames")?.parse().context("--frames")?,
            "--bench" => opts.bench = value("--bench")?.parse().context("--bench")?,
            "--size" => {
                let v = value("--size")?;
                let (w, h) = v.split_once('x').ok_or_else(|| anyhow!("--size wants WxH, got '{v}'"))?;
                opts.size = (w.parse().context("--size width")?, h.parse().context("--size height")?);
            }
            "--do" => {
                let v = value("--do")?;
                match v.split_once(':') {
                    Some((f, cmd)) if f.trim().parse::<u64>().is_ok() => script.push((f.trim().parse().unwrap(), cmd.trim().to_string())),
                    _ => script.push((0, v.trim().to_string())),
                }
            }
            "--novsync" => opts.vsync = false,
            "--live" => opts.live = true,
            "--audio" => opts.audio = Some(value("--audio")?),
            "--mute" => opts.mute = true,
            "--help" | "-h" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            _ => rest.push(a),
        }
    }
    Ok((opts, rest, script))
}

/// Starts the game. Returns when the window closes (or, with `--shot`, once the image is saved).
pub fn run(title: &str, mut game: impl Game) -> Result<()> {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,moloz=info,symphonia_metadata=error,symphonia_core=error")).try_init();
    let (opts, args, script) = parse_args()?;
    let mut engine = Engine::new(args, script, opts.shot.is_some(), opts.size);
    engine.audio = match (&opts.shot, &opts.audio) {
        (Some(_), Some(_)) => crate::audio::Audio::offline(48000.0, true),
        (Some(_), None) => crate::audio::Audio::null(),
        (None, _) if opts.mute => crate::audio::Audio::null(),
        (None, _) => crate::audio::Audio::device(),
    };
    game.init(&mut engine)?;

    if let Some(path) = &opts.shot {
        return run_headless(&mut engine, &mut game, &opts, path);
    }
    let event_loop = EventLoop::new()?;
    let mut app = App { title: title.into(), engine, game: &mut game, size: opts.size, vsync: opts.vsync, trace: std::env::var_os("MOLOZ_TRACE").is_some(), trace_acc: [0.0; 6], gfx: None, last: Instant::now(), fps: (0, 0.0), error: None };
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

fn run_headless(engine: &mut Engine, game: &mut dyn Game, opts: &Options, path: &str) -> Result<()> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let (_, device, queue) = pollster::block_on(open_gpu(&instance, None))?;
    let mut renderer = None;
    let mut live_target = None;
    for _ in 0..opts.frames.max(1) {
        engine.tick(game, FIXED_STEP);
        if opts.live {
            // Draw every simulated frame, as a window would, so TAA sees real motion.
            let r = renderer.get_or_insert_with(|| {
                Renderer::new(device.clone(), queue.clone(), wgpu::TextureFormat::Rgba8UnormSrgb, opts.size, &engine.world, &engine.ui)
            });
            let view = live_target.get_or_insert_with(|| {
                r.device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("live"),
                        size: wgpu::Extent3d { width: opts.size.0, height: opts.size.1, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8UnormSrgb,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            });
            let cam = engine.view_camera();
            r.render(&mut engine.world, &cam, &engine.ui, engine.time, view);
            for snap in std::mem::take(&mut engine.snaps) {
                let pixels = r.render_to_pixels(&mut engine.world, &cam, &engine.ui, engine.time, 0);
                save_png(&snap, opts.size, &pixels)?;
            }
        }
    }
    let mut renderer = renderer.unwrap_or_else(|| Renderer::new(device, queue, wgpu::TextureFormat::Rgba8UnormSrgb, opts.size, &engine.world, &engine.ui));
    let warmup = if opts.live { 0 } else { 24 };
    let cam = engine.view_camera();
    let pixels = renderer.render_to_pixels(&mut engine.world, &cam, &engine.ui, engine.time, warmup);
    if opts.bench > 0 {
        let target = renderer.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("bench"),
            size: wgpu::Extent3d { width: opts.size.0, height: opts.size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        renderer.reset_timings();
        let (mut sim, mut draw) = (0.0, 0.0);
        let mut frames = Vec::with_capacity(opts.bench as usize);
        let (mut worst_update, mut worst_gpu) = ((0.0f64, 0u64), (0.0f32, 0u64));
        // MOLOZ_TIMELINE=N: a line every N frames, to see whether anything degrades over time.
        let timeline: u32 = std::env::var("MOLOZ_TIMELINE").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut seg = (0.0f64, 0.0f64, 0.0f64, 0.0f32, 0u32);
        let mut laps = ([0.0f32; 5], [0.0f32; 5]);
        for i in 0..opts.bench {
            let t = Instant::now();
            let frame = engine.frame;
            engine.tick(game, FIXED_STEP);
            let u = t.elapsed().as_secs_f64();
            sim += u;
            if u > worst_update.0 {
                worst_update = (u, frame);
            }
            let t = Instant::now();
            let cam = engine.view_camera();
            renderer.render(&mut engine.world, &cam, &engine.ui, engine.time, &view);
            renderer.finish();
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            draw += ms;
            frames.push(ms);
            if renderer.gpu_last_frame_ms() > worst_gpu.0 {
                worst_gpu = (renderer.gpu_last_frame_ms(), frame);
            }
            if timeline > 0 {
                seg = (seg.0 + u, seg.1 + ms, seg.2.max(u * 1000.0 + ms), seg.3 + renderer.gpu_last_frame_ms(), seg.4 + 1);
                for k in 0..5 {
                    laps.0[k] += renderer.cpu_last[k];
                    laps.1[k] = laps.1[k].max(renderer.cpu_last[k]);
                }
                if (i + 1) % timeline == 0 {
                    let n = seg.4 as f64;
                    let w = &engine.world;
                    println!(
                        "t {:>6}: update {:.2} ms, render {:.2} ms, worst frame {:.1} ms, gpu {:.2} ms | bodies {} ({} dynamic), particles {}, palette {}, fires {}, gpu bodies {}",
                        engine.frame,
                        seg.0 / n * 1000.0,
                        seg.1 / n,
                        seg.2,
                        seg.3 / seg.4 as f32,
                        w.body_count(),
                        w.bodies().filter(|(_, b)| b.dynamic).count(),
                        w.particles.list.len(),
                        w.palette.materials().len(),
                        w.fire_count(),
                        renderer.body_count()
                    );
                    let names = ["occupancy", "bodies", "particles", "encode", "wait"];
                    let parts: Vec<String> = (0..5).map(|k| format!("{} {:.2}/{:.1}", names[k], laps.0[k] / seg.4 as f32, laps.1[k])).collect();
                    println!("         render cpu avg/worst ms: {}", parts.join(", "));
                    println!("         {}", engine.world.diagnostics());
                    seg = (0.0, 0.0, 0.0, 0.0, 0);
                    laps = ([0.0; 5], [0.0; 5]);
                }
            }
        }
        println!(
            "worst update {:.2} ms (frame {}), worst gpu frame {:.2} ms (frame {})",
            worst_update.0 * 1000.0,
            worst_update.1,
            worst_gpu.0,
            worst_gpu.1
        );
        let n = opts.bench as f64;
        frames.sort_by(|a, b| b.total_cmp(a));
        let worst = frames[..(frames.len() / 100).max(1)].iter().sum::<f64>() / (frames.len() / 100).max(1) as f64;
        println!(
            "bench over {} frames at {}x{}: update {:.2} ms, render {:.2} ms per frame (1% worst {:.2} ms) -> {:.0} fps",
            opts.bench,
            opts.size.0,
            opts.size.1,
            sim / n * 1000.0,
            draw / n,
            worst,
            1000.0 / (sim / n * 1000.0 + draw / n)
        );
        let (reserved, used, tables) = renderer.voxel_memory();
        let dense: u64 = engine.world.bodies().filter(|(_, b)| b.visible).map(|(_, b)| {
            let s = b.volume.size().as_u64vec3();
            s.x * s.y * s.z + s.x.div_ceil(8) * s.y.div_ceil(8) * s.z.div_ceil(8) * 4
        }).sum();
        println!(
            "voxel gpu memory: {:.1} MB in bricks ({:.1} MB reserved) + {:.1} MB tables; dense textures would need {:.1} MB",
            used as f64 / 1048576.0,
            reserved as f64 / 1048576.0,
            tables as f64 / 1048576.0,
            dense as f64 / 1048576.0
        );
        let c = renderer.cpu_ms;
        println!("cpu ms in render: occupancy {:.2}, bodies {:.2}, particles {:.2}, encode+submit {:.2}", c[0], c[1], c[2], c[3]);
        let timings = renderer.timings();
        if !timings.is_empty() {
            let parts: Vec<String> = timings.iter().filter(|t| t.1 > 0.005).map(|(k, v)| format!("{k} {v:.2}")).collect();
            println!("gpu ms per pass: {}  (passes {:.2}, whole frame {:.2})", parts.join(", "), timings.iter().map(|t| t.1).sum::<f32>(), renderer.gpu_frame_ms());
        }
    }
    save_png(path, opts.size, &pixels)?;
    if let Some(wav) = &opts.audio {
        engine.audio.save_recording(std::path::Path::new(wav))?;
        let rec = engine.audio.recording().unwrap_or(&[]);
        let png = std::path::Path::new(wav).with_extension("spectrum.png");
        crate::audio::analysis::picture(&png, rec, engine.audio.sr, wav)?;
        println!("audio: {wav} ({:.1} s) + {}", rec.len() as f32 / engine.audio.sr, png.display());
        for e in engine.audio.errors() {
            eprintln!("audio error: {e}");
        }
    }
    let info = engine.command("info")?;
    println!("saved {path} after {} frames; {info}", engine.frame);
    Ok(())
}

fn save_png(path: &str, size: (u32, u32), pixels: &[u8]) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("cannot create '{path}'"))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(pixels)?;
    Ok(())
}

struct Gfx {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    view_format: wgpu::TextureFormat,
    renderer: Renderer,
}

struct App<'a> {
    title: String,
    engine: Engine,
    game: &'a mut dyn Game,
    size: (u32, u32),
    vsync: bool,
    trace: bool,
    trace_acc: [f32; 6],
    gfx: Option<Gfx>,
    last: Instant,
    fps: (u32, f32),
    error: Option<anyhow::Error>,
}

impl App<'_> {
    fn open(&mut self, event_loop: &ActiveEventLoop) -> Result<Gfx> {
        let attrs = Window::default_attributes()
            .with_title(&self.title)
            .with_inner_size(winit::dpi::PhysicalSize::new(self.size.0, self.size.1));
        let window = Arc::new(event_loop.create_window(attrs)?);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(Box::new(event_loop.owned_display_handle())));
        let surface = instance.create_surface(window.clone())?;
        let (adapter, device, queue) = pollster::block_on(open_gpu(&instance, Some(&surface)))?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or_else(|| anyhow!("the GPU cannot draw to this window"))?;
        let view_format = config.format.add_srgb_suffix();
        config.view_formats = vec![view_format];
        config.present_mode = if self.vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
        log::info!("present modes: {:?}, using {:?}", surface.get_capabilities(&adapter).present_modes, config.present_mode);
        surface.configure(&device, &config);
        let renderer = Renderer::new(device, queue, view_format, (config.width, config.height), &self.engine.world, &self.engine.ui);
        self.engine.screen = Vec2::new(config.width as f32, config.height as f32);
        Ok(Gfx { window, surface, config, view_format, renderer })
    }

    fn capture(&mut self, on: bool) {
        let Some(gfx) = &self.gfx else { return };
        if on {
            let grabbed = gfx.window.set_cursor_grab(CursorGrabMode::Locked).or_else(|_| gfx.window.set_cursor_grab(CursorGrabMode::Confined));
            if grabbed.is_err() {
                return;
            }
        } else {
            let _ = gfx.window.set_cursor_grab(CursorGrabMode::None);
        }
        gfx.window.set_cursor_visible(!on);
        self.engine.input.captured = on;
    }

    fn frame(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.1);
        self.last = now;
        self.engine.tick(self.game, dt);
        let after_tick = Instant::now();

        let Some(gfx) = &mut self.gfx else { return };
        self.fps.0 += 1;
        self.fps.1 += dt;
        if self.fps.1 >= 0.5 {
            let fps = self.fps.0 as f32 / self.fps.1;
            gfx.window.set_title(&format!("{} — {} — {fps:.0} fps", self.title, self.engine.status));
            self.fps = (0, 0.0);
        }
        use wgpu::CurrentSurfaceTexture as T;
        let frame = match gfx.surface.get_current_texture() {
            T::Success(t) | T::Suboptimal(t) => t,
            T::Outdated | T::Lost => {
                gfx.surface.configure(&gfx.renderer.device, &gfx.config);
                return;
            }
            _ => return,
        };
        let acquired = Instant::now();
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor { format: Some(gfx.view_format), ..Default::default() });
        let cam = self.engine.view_camera();
        gfx.renderer.render(&mut self.engine.world, &cam, &self.engine.ui, self.engine.time, &view);
        let rendered = Instant::now();
        gfx.window.pre_present_notify();
        gfx.renderer.queue.present(frame);
        if self.trace {
            // MOLOZ_TRACE=1: where each frame's time goes, printed every 2 seconds.
            let t = &mut self.trace_acc;
            t[0] += (after_tick - now).as_secs_f32();
            t[1] += (acquired - after_tick).as_secs_f32();
            t[2] += (rendered - acquired).as_secs_f32();
            t[3] += rendered.elapsed().as_secs_f32();
            t[4] += dt;
            t[5] += 1.0;
            if t[4] > 2.0 {
                let n = t[5] * 0.001;
                eprintln!(
                    "frame {:.2} ms: tick {:.2}, acquire {:.2}, render {:.2}, present {:.2} | gpu {:.2} | {:?}",
                    t[4] / n, t[0] / n, t[1] / n, t[2] / n, t[3] / n, gfx.renderer.gpu_frame_ms(), gfx.config.present_mode
                );
                *t = [0.0; 6];
            }
        }
        self.engine.gpu_timings = gfx.renderer.timings();
        self.engine.gpu_frame_ms = gfx.renderer.gpu_frame_ms();
    }
}

impl ApplicationHandler for App<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_none() {
            match self.open(event_loop) {
                Ok(gfx) => {
                    gfx.window.request_redraw();
                    self.gfx = Some(gfx);
                    self.last = Instant::now();
                }
                Err(e) => {
                    self.error = Some(e);
                    event_loop.exit();
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gfx) = &mut self.gfx {
                    gfx.config.width = size.width.max(1);
                    gfx.config.height = size.height.max(1);
                    gfx.surface.configure(&gfx.renderer.device, &gfx.config);
                    gfx.renderer.resize(gfx.config.width, gfx.config.height);
                    self.engine.screen = Vec2::new(gfx.config.width as f32, gfx.config.height as f32);
                }
            }
            WindowEvent::Focused(false) => self.capture(false),
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let down = event.state == ElementState::Pressed;
                    if code == KeyCode::Escape && down && self.engine.input.captured {
                        self.capture(false);
                    }
                    self.engine.input.set_key(code, down);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let down = state == ElementState::Pressed;
                if down && !self.engine.input.captured && self.engine.capture_cursor {
                    // The first click only grabs the cursor; the game does not see it.
                    self.capture(true);
                    return;
                }
                let index = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    _ => return,
                };
                self.engine.input.set_mouse(index, down);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let now = Vec2::new(position.x as f32, position.y as f32);
                if !self.engine.input.captured {
                    self.engine.input.mouse_delta += now - self.engine.input.cursor;
                }
                self.engine.input.cursor = now;
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.engine.input.scroll += match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
            }
            WindowEvent::RedrawRequested => {
                self.frame();
                if self.engine.quit {
                    event_loop.exit();
                } else if let Some(gfx) = &self.gfx {
                    gfx.window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: winit::event::DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event {
            if self.engine.input.captured {
                self.engine.input.mouse_delta += Vec2::new(delta.0 as f32, delta.1 as f32);
            }
        }
    }
}
