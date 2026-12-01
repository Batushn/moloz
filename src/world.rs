//! `World`: every body, the palette, the look, physics and the occupancy grid.
//!
//! This is the gameplay-facing API. Typical use:
//! ```ignore
//! let id = world.add_body("crate", volume, pos, Quat::IDENTITY, true);
//! if let Some(hit) = world.raycast(eye, dir, 50.0) {
//!     world.carve_sphere(hit.pos, 0.6, 1.0);
//! }
//! world.step(1.0 / 60.0);
//! ```

use crate::env::{Environment, Style, Water};
use crate::light::Light;
use crate::material::Palette;
use crate::particles::Particles;
use crate::occupancy::{CellBox, Occupancy};
use crate::material::Behavior;
use crate::physics::{PhysHandle, Physics, Surface};
use crate::structure::{Hinge, NeckVerdict, Stats};
use crate::volume::Volume;
use glam::{DVec3, IVec3, Quat, UVec3, Vec3};
use std::collections::BTreeMap;

pub type BodyId = u32;

/// A rigid piece of voxels. Local space is in metres: voxel (x,y,z) sits at
/// `(x,y,z) * voxel_size`, so `pos` is the world position of the volume's min corner.
pub struct Body {
    pub name: String,
    pub volume: Volume,
    pub pos: Vec3,
    pub rot: Quat,
    /// Dynamic bodies are moved by physics. Static ones never move.
    pub dynamic: bool,
    /// Bumped whenever voxels change, so the renderer re-uploads the volume.
    pub revision: u32,
    /// `None` for ghosts: bodies that are drawn but have no physics (see `World::add_ghost`).
    pub(crate) phys: Option<PhysHandle>,
    /// False = rays pass through (`World::raycast` ignores the body).
    pub hittable: bool,
    /// False = the body casts no shadow and gives no ambient occlusion.
    pub shadow: bool,
    /// False = the body is not drawn (it can still cast a shadow and stop rays).
    pub visible: bool,
    /// Drawing scale (1 = world voxel size). Only for ghosts that cast no shadow, e.g. a
    /// finely detailed weapon in a first-person view; physics and shadows ignore it.
    pub scale: f32,
    /// Cells this body was last stamped into (dynamic bodies only), and the pose it had then.
    last_stamp: Option<CellBox>,
    stamp_pose: Option<(Vec3, Quat, u32)>,
    pub(crate) moved: bool,
    /// Voxel boxes changed since the renderer last uploaded this body.
    pub(crate) dirty: Vec<(IVec3, IVec3)>,
    /// Number of solid voxels, kept up to date for buoyancy.
    pub(crate) voxels: usize,
    /// Was partly under water last step (to splash once when it falls in).
    wet: bool,
    /// Average density/strength and dominant behaviour of its materials.
    pub(crate) stats: Stats,
    /// Linear velocity before the last physics step (dynamic bodies), to measure hits.
    pub(crate) prev_vel: Vec3,
    /// Forces this static body to be (true) or not be (false) a foundation in structural
    /// mode, whatever its height. `None` = decide by `World::foundation_level`.
    pub foundation: Option<bool>,
    /// `World::time` when it was added, and when it last took impact damage.
    pub(crate) born: f32,
    pub(crate) last_hit: f32,
    /// Free-form labels with optional values (`World::set_tag`, `World::tagged`).
    pub tags: BTreeMap<String, String>,
    /// Solid voxels when it was added (see `World::damage`).
    pub(crate) original_voxels: usize,
    /// Collision layers (see `World::set_layers`).
    pub(crate) layers: u32,
    pub(crate) mask: u32,
    /// Sum of the local grid positions of all solid voxels, kept up to date with every edit,
    /// so the centre of mass of a huge static body costs nothing (`voxel_sum / voxels`).
    pub(crate) voxel_sum: DVec3,
}

/// True when `MOLOZ_SLOW` is set: slow operations print where their time went.
pub(crate) fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MOLOZ_SLOW").is_some())
}

/// Milliseconds above which a step counts as slow: `MOLOZ_SLOW=N` (default 8).
pub fn slow_ms() -> f32 {
    static MS: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *MS.get_or_init(|| std::env::var("MOLOZ_SLOW").ok().and_then(|v| v.parse().ok()).unwrap_or(8.0))
}

/// Prints `label: ms` when tracing and the time since `since` exceeds 1 ms.
pub(crate) fn trace_ms(label: &str, since: std::time::Instant) {
    if tracing() {
        let ms = since.elapsed().as_secs_f32() * 1000.0;
        if ms > 1.0 {
            eprintln!("  {label}: {ms:.2} ms");
        }
    }
}

/// Sum of the grid positions of a volume's solid voxels.
pub(crate) fn voxel_sum(volume: &Volume) -> DVec3 {
    let mut sum = DVec3::ZERO;
    volume.for_each_solid(|p, _| sum += p.as_dvec3());
    sum
}

pub(crate) fn sum_of(points: &[IVec3]) -> DVec3 {
    points.iter().fold(DVec3::ZERO, |a, p| a + p.as_dvec3())
}

impl Body {
    /// False for ghosts (bodies without physics).
    pub fn phys_handle(&self) -> Option<PhysHandle> {
        self.phys
    }

    /// World position of a point given in local voxel units.
    pub fn voxel_to_world(&self, voxel: Vec3, voxel_size: f32) -> Vec3 {
        self.pos + self.rot * (voxel * voxel_size)
    }

    /// Local voxel-unit coordinates of a world position.
    pub fn world_to_voxel(&self, world: Vec3, voxel_size: f32) -> Vec3 {
        self.rot.inverse() * (world - self.pos) / voxel_size
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RayHit {
    pub body: BodyId,
    /// Voxel that was hit, in the body's local grid.
    pub voxel: IVec3,
    pub pos: Vec3,
    /// World-space surface normal.
    pub normal: Vec3,
    pub distance: f32,
    pub material: u8,
}

#[derive(Default, Debug)]
pub struct CarveResult {
    /// Voxels destroyed.
    pub removed: usize,
    /// Bodies that broke off and became dynamic debris.
    pub new_bodies: Vec<BodyId>,
    /// Voxels destroyed, per material id (index = id). Empty when nothing was removed.
    pub by_material: Vec<u32>,
    /// Voxels inside the sphere that were too strong for the tool.
    pub resisted: usize,
}

pub struct World {
    voxel_size: f32,
    pub palette: Palette,
    pub env: Environment,
    pub style: Style,
    pub physics: Physics,
    pub occupancy: Occupancy,
    bodies: BTreeMap<BodyId, Body>,
    next_id: BodyId,
    /// World boxes whose static content changed and must be re-stamped.
    static_dirty: Vec<(Vec3, Vec3)>,
    /// Stamps left behind by dynamic bodies that no longer exist.
    ghost_stamps: Vec<CellBox>,
    /// Broken-off pieces with fewer voxels than this simply vanish.
    pub min_debris_voxels: usize,
    /// Dynamic bodies falling below this height are deleted.
    pub kill_y: f32,
    /// Point and spot lights. Edit freely; the renderer reads them every frame.
    pub lights: Vec<Light>,
    /// The water surface, if there is one.
    pub water: Option<Water>,
    /// Smoke, fire, sparks… simulated in `step`.
    pub particles: Particles,
    /// Clouds, rain, snow, wind, lightning (`weather.rs`). Change it directly or blend with `set_weather`.
    pub weather: crate::weather::Weather,
    /// Pixel-art sprites lit like voxels (`sprite.rs`).
    pub sprites: crate::sprite::Sprites,
    pub(crate) weather_state: crate::weather::WeatherState,
    /// Structural mode: static bodies whose bottom (`pos.y`) is above this height are not
    /// anchored by their own bottom layer but must rest on (or hang from) other static
    /// bodies, carry their weight through the contact, and fall or bend when they cannot.
    /// `f32::NEG_INFINITY` (default) turns it off: every static body holds itself up.
    pub foundation_level: f32,
    /// How hard a hit must be to break things: impulse (N·s) per unit of material strength.
    /// Lower = more fragile world. `f32::INFINITY` turns impact damage off.
    pub impact_resistance: f32,
    /// More dynamic debris bodies than this and the smallest resting ones crumble away.
    pub max_debris: usize,
    /// Multiplies how much weight and leverage structures carry (structural mode and necks).
    /// 1 = default game-scale strength; 3 = sturdy; 0.3 = rickety.
    pub structural_strength: f32,
    /// Seconds simulated so far.
    pub time: f32,
    pub(crate) hinges: Vec<Hinge>,
    /// Static bodies changed since the last structural check.
    pub(crate) unsettled: Vec<BodyId>,
    /// Weight dynamic bodies put on static ones in the last step: (newtons, force-weighted point).
    pub(crate) loads: std::collections::HashMap<BodyId, (f32, Vec3)>,
    pub(crate) steps: u64,
    pub(crate) events: Vec<crate::events::Event>,
    /// A copy of the event queue that only the audio system drains (the game's
    /// `take_events` does not empty it).
    pub(crate) sound_events: Vec<crate::events::Event>,
    pub(crate) joints: BTreeMap<crate::joints::JointId, crate::joints::JointInfo>,
    pub(crate) next_joint: crate::joints::JointId,
    pub(crate) ropes: BTreeMap<crate::joints::RopeId, crate::joints::Rope>,
    pub(crate) next_rope: crate::joints::RopeId,
    pub(crate) triggers: BTreeMap<crate::trigger::TriggerId, crate::trigger::Trigger>,
    pub(crate) next_trigger: crate::trigger::TriggerId,
    pub(crate) fires: crate::fire::Fires,
    /// At most this many voxels burn at once.
    pub max_fires: usize,
    /// How eagerly fire spreads (1 = default, 0 = never spreads).
    pub fire_spread: f32,
    /// `blast` sets flammable things nearby on fire.
    pub blast_ignites: bool,
    /// Short-lived lights (`flash_light`), with seconds left.
    pub(crate) flashes: Vec<(Light, f32)>,
    /// Camera shake requests (where, how strong) for the engine to apply.
    pub(crate) shakes: Vec<(Vec3, f32)>,
    /// Lines, labels and watched values drawn over the frame (see `debug.rs`).
    pub debug: crate::debug::DebugDraw,
    /// Contacts between static bodies from earlier structural checks.
    pub(crate) face_cache: crate::structure::FaceCache,
}

impl World {
    /// `voxel_size` is in metres (Teardown uses 0.1). The occupancy grid covers
    /// `occupancy_dims` voxels starting at `occupancy_origin`; nothing outside it casts shadows.
    /// A world whose occupancy grid (shadows, AO, GI) covers `size` metres from `origin` with
    /// cells `cell` metres wide, for big scenes of fine voxels (no full-resolution grid is
    /// ever allocated, unlike `new` followed by `set_occupancy_cell`).
    pub fn with_cells(voxel_size: f32, origin: Vec3, size: Vec3, cell: f32) -> Self {
        let mut w = Self::new(voxel_size, origin, UVec3::splat(16));
        w.occupancy = Occupancy::new(origin, cell, (size / cell).ceil().as_uvec3());
        w
    }

    pub fn new(voxel_size: f32, occupancy_origin: Vec3, occupancy_dims: UVec3) -> Self {
        Self {
            voxel_size,
            palette: Palette::default(),
            env: Environment::default(),
            style: Style::default(),
            physics: Physics::default(),
            occupancy: Occupancy::new(occupancy_origin, voxel_size, occupancy_dims),
            bodies: BTreeMap::new(),
            next_id: 1,
            static_dirty: Vec::new(),
            ghost_stamps: Vec::new(),
            min_debris_voxels: 6,
            kill_y: -40.0,
            lights: Vec::new(),
            water: None,
            particles: Particles::default(),
            weather: crate::weather::Weather::default(),
            sprites: Default::default(),
            weather_state: Default::default(),
            foundation_level: f32::NEG_INFINITY,
            impact_resistance: 900.0,
            max_debris: 300,
            structural_strength: 1.0,
            time: 0.0,
            hinges: Vec::new(),
            unsettled: Vec::new(),
            loads: std::collections::HashMap::new(),
            steps: 0,
            events: Vec::new(),
            sound_events: Vec::new(),
            joints: BTreeMap::new(),
            next_joint: 1,
            ropes: BTreeMap::new(),
            next_rope: 1,
            triggers: BTreeMap::new(),
            next_trigger: 1,
            fires: Default::default(),
            max_fires: 400,
            fire_spread: 1.0,
            blast_ignites: true,
            flashes: Vec::new(),
            shakes: Vec::new(),
            debug: Default::default(),
            face_cache: Default::default(),
        }
    }

    pub fn voxel_size(&self) -> f32 {
        self.voxel_size
    }

    pub fn body(&self, id: BodyId) -> Option<&Body> {
        self.bodies.get(&id)
    }

    pub fn bodies(&self) -> impl Iterator<Item = (BodyId, &Body)> {
        self.bodies.iter().map(|(&id, b)| (id, b))
    }

    pub(crate) fn bodies_remove(&mut self, id: BodyId) -> Option<Body> {
        self.bodies.remove(&id)
    }

    pub(crate) fn bodies_insert(&mut self, id: BodyId, body: Body) {
        self.bodies.insert(id, body);
    }

    pub(crate) fn bodies_get_mut(&mut self, id: BodyId) -> Option<&mut Body> {
        self.bodies.get_mut(&id)
    }

    pub(crate) fn static_dirty_push(&mut self, b: (Vec3, Vec3)) {
        self.static_dirty.push(b);
    }

    pub(crate) fn body_mut_internal(&mut self, id: BodyId) -> &mut Body {
        self.bodies.get_mut(&id).expect("body exists")
    }

    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    /// First body with this name.
    pub fn find(&self, name: &str) -> Option<BodyId> {
        self.bodies.iter().find(|(_, b)| b.name == name).map(|(&id, _)| id)
    }

    /// Averages over a volume's materials: density, strength, friction, bounce, and the
    /// behaviour most of its voxels have.
    pub(crate) fn stats_of(&self, volume: &Volume) -> Stats {
        let mut by_id = [0u32; 256];
        volume.for_each_solid(|_, m| by_id[m as usize] += 1);
        let (mut n, mut density, mut strength, mut friction, mut bounce) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut kinds = [0u32; 5];
        for (id, &count) in by_id.iter().enumerate().skip(1) {
            if count == 0 {
                continue;
            }
            let c = count as f64;
            let m = self.palette.get(id as u8);
            density += c * m.map_or(800.0, |m| m.density) as f64;
            strength += c * m.map_or(1.0, |m| m.strength) as f64;
            friction += c * m.map_or(0.8, |m| m.friction_value()) as f64;
            bounce += c * m.map_or(0.05, |m| m.bounce_value()) as f64;
            let k = m.map_or(Behavior::Brittle, |m| m.kind());
            kinds[k as usize] += count;
            n += c;
        }
        if n == 0.0 {
            return Stats::default();
        }
        let kind = [Behavior::Brittle, Behavior::Wood, Behavior::Metal, Behavior::Soft]
            .into_iter()
            .max_by_key(|k| kinds[*k as usize])
            .unwrap_or(Behavior::Brittle);
        Stats {
            density: (density / n) as f32,
            strength: (strength / n) as f32,
            friction: (friction / n) as f32,
            bounce: (bounce / n) as f32,
            kind,
        }
    }

    pub(crate) fn surface(stats: &Stats, id: BodyId) -> Surface {
        Surface { friction: stats.friction, bounce: stats.bounce, user: id, ..Surface::default() }
    }

    pub(crate) fn body_surface(body: &Body, id: BodyId) -> Surface {
        Surface { layers: body.layers, mask: body.mask, ..Self::surface(&body.stats, id) }
    }

    /// Adds a body. Returns `None` when the volume has no solid voxels.
    pub fn add_body(&mut self, name: &str, volume: Volume, pos: Vec3, rot: Quat, dynamic: bool) -> Option<BodyId> {
        if volume.is_empty() {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        let stats = self.stats_of(&volume);
        let phys = self.physics.add(&volume, self.voxel_size, pos, rot, dynamic, stats.density, Self::surface(&stats, id));
        let voxels = volume.count();
        let body = Body {
            dirty: Vec::new(),
            voxels,
            wet: false,
            stats,
            prev_vel: Vec3::ZERO,
            foundation: None,
            born: self.time,
            last_hit: -1.0,
            scale: 1.0,
            tags: BTreeMap::new(),
            original_voxels: voxels,
            layers: 1,
            mask: u32::MAX,
            voxel_sum: voxel_sum(&volume),
            name: name.into(),
            volume,
            pos,
            rot,
            dynamic,
            revision: 0,
            phys: Some(phys),
            hittable: true,
            shadow: true,
            visible: true,
            last_stamp: None,
            stamp_pose: None,
            moved: true,
        };
        if !dynamic {
            self.static_dirty.push(self.world_box(&body));
        }
        self.bodies.insert(id, body);
        Some(id)
    }

    /// Adds a ghost: a body that is drawn but has no physics and cannot be carved. You move
    /// it yourself with [`World::set_pose`]. Use it for characters' looks, held items, ropes.
    /// `hittable` decides whether rays stop at it; `shadow` whether it casts one.
    pub fn add_ghost(&mut self, name: &str, volume: Volume, pos: Vec3, rot: Quat, hittable: bool, shadow: bool) -> BodyId {
        let id = self.next_id;
        self.next_id += 1;
        let voxels = volume.count();
        let body = Body {
            name: name.into(),
            volume,
            pos,
            rot,
            dynamic: true,
            revision: 0,
            phys: None,
            hittable,
            shadow,
            visible: true,
            last_stamp: None,
            stamp_pose: None,
            moved: true,
            dirty: Vec::new(),
            voxels,
            wet: false,
            stats: Stats::default(),
            prev_vel: Vec3::ZERO,
            foundation: None,
            born: self.time,
            last_hit: -1.0,
            scale: 1.0,
            tags: BTreeMap::new(),
            original_voxels: voxels,
            layers: 1,
            mask: u32::MAX,
            voxel_sum: DVec3::ZERO,
        };
        self.bodies.insert(id, body);
        id
    }

    /// Forgets the occupancy stamp left by something that is gone.
    pub(crate) fn ghost_stamps_push(&mut self, cells: CellBox) {
        self.ghost_stamps.push(cells);
    }

    /// Keeps a dynamic body in its x-y plane (2.5D games): it moves only along x and y and
    /// turns only about z.
    pub fn lock_2d(&mut self, id: BodyId) {
        if let Some(h) = self.body(id).and_then(|b| b.phys_handle()) {
            self.physics.lock_2d(h);
        }
    }

    pub fn is_ghost(&self, id: BodyId) -> bool {
        self.bodies.get(&id).is_some_and(|b| b.phys.is_none())
    }

    /// Moves a ghost. Has no effect on bodies that physics controls.
    pub fn set_pose(&mut self, id: BodyId, pos: Vec3, rot: Quat) {
        if let Some(b) = self.bodies.get_mut(&id).filter(|b| b.phys.is_none()) {
            if b.pos != pos || b.rot != rot {
                b.pos = pos;
                b.rot = rot;
                b.moved = true;
            }
        }
    }

    /// Draws a ghost at a different voxel size (`scale` × the world's). See `Body::scale`.
    pub fn set_scale(&mut self, id: BodyId, scale: f32) {
        if let Some(b) = self.bodies.get_mut(&id).filter(|b| b.phys.is_none()) {
            b.scale = scale;
        }
    }

    /// Marks a static body as a foundation (holds itself up by its bottom layer) or as a
    /// structure that must be supported, overriding `foundation_level`.
    pub fn set_foundation(&mut self, id: BodyId, foundation: bool) {
        if let Some(b) = self.bodies.get_mut(&id) {
            b.foundation = Some(foundation);
        }
    }

    pub fn set_visible(&mut self, id: BodyId, visible: bool) {
        if let Some(b) = self.bodies.get_mut(&id) {
            b.visible = visible;
        }
    }

    /// Changes a ghost's voxels in place (the grid size stays the same).
    pub fn edit_ghost(&mut self, id: BodyId, edit: impl FnOnce(&mut Volume)) {
        if let Some(b) = self.bodies.get_mut(&id).filter(|b| b.phys.is_none()) {
            edit(&mut b.volume);
            b.revision += 1;
            b.dirty.push((IVec3::ZERO, b.volume.size().as_ivec3() - 1));
            b.moved = true;
        }
    }

    /// Mass of a body in kg (0 for ghosts and unknown ids).
    pub fn mass(&self, id: BodyId) -> f32 {
        self.bodies.get(&id).and_then(|b| b.phys).map_or(0.0, |h| self.physics.mass(h))
    }

    pub fn remove_body(&mut self, id: BodyId) {
        if let Some(body) = self.bodies.remove(&id) {
            if let Some(h) = body.phys {
                self.physics.remove(h);
            }
            if body.dynamic {
                // Leave a ghost entry so the next refresh erases its old stamp.
                if let Some(cells) = body.last_stamp {
                    self.ghost_stamps.push(cells);
                }
            } else {
                self.static_dirty.push(self.world_box(&body));
                self.unsettled.push(id);
            }
        }
    }

    /// Axis-aligned world box around a body.
    pub(crate) fn world_box(&self, body: &Body) -> (Vec3, Vec3) {
        let size = body.volume.size().as_vec3() * self.voxel_size;
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for i in 0..8 {
            let corner = Vec3::new((i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32) * size;
            let w = body.pos + body.rot * corner;
            lo = lo.min(w);
            hi = hi.max(w);
        }
        (lo, hi)
    }

    /// Nearest solid voxel along a ray. `dir` need not be normalised.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max_distance: f32) -> Option<RayHit> {
        self.raycast_ignoring(origin, dir, max_distance, &[])
    }

    /// Like [`World::raycast`] but passes through the listed bodies.
    pub fn raycast_ignoring(&self, origin: Vec3, dir: Vec3, max_distance: f32, ignore: &[BodyId]) -> Option<RayHit> {
        let dir = dir.normalize_or_zero();
        let mut best: Option<RayHit> = None;
        for (&id, body) in &self.bodies {
            if !body.hittable || ignore.contains(&id) {
                continue;
            }
            let limit = best.map_or(max_distance, |h| h.distance);
            let inv = body.rot.inverse();
            let o = inv * (origin - body.pos) / self.voxel_size;
            let d = inv * dir;
            // `d` stays unit length, so local t is in voxels.
            if let Some((voxel, t, n)) = body.volume.raycast(o, d, limit / self.voxel_size) {
                let distance = t * self.voxel_size;
                if distance < limit {
                    best = Some(RayHit {
                        body: id,
                        voxel,
                        pos: origin + dir * distance,
                        normal: body.rot * n.as_vec3(),
                        distance,
                        material: body.volume.get(voxel),
                    });
                }
            }
        }
        best
    }

    /// Destroys voxels inside a world-space sphere. A voxel breaks when
    /// `power >= material.strength`. Pieces that lose their support become dynamic bodies.
    pub fn carve_sphere(&mut self, center: Vec3, radius: f32, power: f32) -> CarveResult {
        self.carve_sphere_where(center, radius, power, |_| true)
    }

    /// `carve_sphere` limited to the bodies `which` accepts.
    pub fn carve_sphere_where(&mut self, center: Vec3, radius: f32, power: f32, which: impl Fn(BodyId) -> bool) -> CarveResult {
        let mut result = CarveResult::default();
        let vs = self.voxel_size;
        let ids: Vec<BodyId> = self.bodies.iter().filter(|(&id, b)| b.phys.is_some() && which(id)).map(|(&id, _)| id).collect();
        for id in ids {
            let removed = {
                let palette = &self.palette;
                let body = self.bodies.get_mut(&id).unwrap();
                let local = body.world_to_voxel(center, vs);
                let (by_material, resisted) = (&mut result.by_material, &mut result.resisted);
                body.volume.carve_sphere(local, radius / vs, |m| {
                    let breaks = palette.get(m).is_none_or(|mat| power >= mat.strength);
                    if breaks {
                        if by_material.is_empty() {
                            by_material.resize(256, 0);
                        }
                        by_material[m as usize] += 1;
                    } else {
                        *resisted += 1;
                    }
                    breaks
                })
            };
            if removed.is_empty() {
                continue;
            }
            result.removed += removed.len();
            let t0 = std::time::Instant::now();
            self.after_edit(id, &removed, &mut result.new_bodies);
            trace_ms(&format!("after_edit body {id} ({} voxels removed)", removed.len()), t0);
        }
        if result.removed > 0 {
            self.post(crate::events::Event::Carved { at: center, removed: result.removed });
        }
        result
    }

    /// Bookkeeping after voxels were removed from a body: split loose pieces off,
    /// update physics, and flag everything that needs re-uploading.
    pub(crate) fn after_edit(&mut self, id: BodyId, removed: &[IVec3], new_bodies: &mut Vec<BodyId>) {
        let vs = self.voxel_size;
        let mut body = self.bodies.remove(&id).unwrap();
        body.revision += 1;
        body.moved = true;
        let (pos, rot, dynamic) = (body.pos, body.rot, body.dynamic);
        let mut phys = body.phys.expect("ghosts are never carved");
        let velocity = if dynamic { self.physics.velocity(phys) } else { (Vec3::ZERO, Vec3::ZERO) };
        let mut gone: Vec<IVec3> = removed.to_vec();
        let mut pieces = Vec::new();
        let mut hinged = Vec::new();
        let mut split = Vec::new();
        if dynamic {
            // Dynamic bodies are small: label every piece and keep the biggest.
            let (mut comps, labels) = body.volume.components();
            comps.sort_by_key(|c| std::cmp::Reverse(c.count));
            for c in comps.iter().skip(1) {
                let piece = body.volume.extract(c, &labels);
                piece.for_each_solid(|p, _| gone.push(p + c.min));
                if c.count >= self.min_debris_voxels {
                    pieces.push((piece, c.min));
                }
            }
        } else {
            // Static bodies can be huge: only search around the hole for pieces that are no
            // longer held: by the bottom layer, or in structural mode by other static bodies.
            let foundation = self.is_foundation(&body);
            let t0 = std::time::Instant::now();
            let held = self.holds(id, &body);
            let mut loose = body.volume.loose_pieces_with(removed, 150_000, |p| held(p), |_| false);
            trace_ms(&format!("loose pieces of {} {}", body.name, body.volume.size()), t0);
            let left = body.voxels.saturating_sub(removed.len());
            if foundation && !loose.is_empty() && loose.iter().map(|p| p.voxels.len()).sum::<usize>() >= left {
                // Nothing reaches the bottom any more (or never did): the biggest piece stays.
                loose.sort_by_key(|p| std::cmp::Reverse(p.voxels.len()));
                loose.remove(0);
            }
            for piece in loose {
                let mut vol = Volume::new((piece.max - piece.min + 1).as_uvec3());
                for &p in &piece.voxels {
                    vol.set(p - piece.min, body.volume.get(p));
                    body.volume.set(p, 0);
                    gone.push(p);
                }
                if piece.voxels.len() >= self.min_debris_voxels {
                    pieces.push((vol, piece.min));
                }
            }
            drop(held);
            // A structure cut in two keeps both halves, but as separate bodies: whether each
            // half is still held up is then decided between bodies (`settle`), so two pieces
            // cannot hold each other up in mid-air.
            let t0 = std::time::Instant::now();
            if !foundation {
                let cells = body.volume.size();
                if (cells.x * cells.y * cells.z) < 3_000_000 {
                    let (mut comps, labels) = body.volume.components();
                    if comps.len() > 1 {
                        comps.sort_by_key(|c| std::cmp::Reverse(c.count));
                        for c in comps.iter().skip(1) {
                            let piece = body.volume.extract(c, &labels);
                            piece.for_each_solid(|p, _| gone.push(p + c.min));
                            split.push((piece, c.min));
                        }
                    }
                }
            }
            trace_ms(&format!("split components of {} {}", body.name, body.volume.size()), t0);
            // Pieces still attached, but only by a thin neck: heavy ones snap or bend.
            let t0 = std::time::Instant::now();
            let necks = self.weak_necks(id, &body, removed);
            trace_ms(&format!("necks of {} {}", body.name, body.volume.size()), t0);
            for neck in necks {
                match self.neck_verdict(&body, &neck) {
                    NeckVerdict::Holds => {}
                    NeckVerdict::Snaps => {
                        for &p in &neck.crack {
                            body.volume.set(p, 0);
                            gone.push(p);
                        }
                        self.crack_effects(&body, &neck.crack);
                        let mut vol = Volume::new((neck.piece.max - neck.piece.min + 1).as_uvec3());
                        for &p in &neck.piece.voxels {
                            vol.set(p - neck.piece.min, body.volume.get(p));
                            body.volume.set(p, 0);
                            gone.push(p);
                        }
                        if neck.piece.voxels.len() >= self.min_debris_voxels {
                            pieces.push((vol, neck.piece.min));
                        }
                    }
                    NeckVerdict::Bends { yield_torque, max_bend, max_force } => {
                        let mut vol = Volume::new((neck.piece.max - neck.piece.min + 1).as_uvec3());
                        for &p in &neck.piece.voxels {
                            vol.set(p - neck.piece.min, body.volume.get(p));
                            body.volume.set(p, 0);
                            gone.push(p);
                        }
                        let at = body.voxel_to_world(neck.centre, vs);
                        hinged.push((vol, neck.piece.min, at, yield_torque, max_bend, max_force));
                    }
                }
            }
        }

        let (mut lo, mut hi) = (IVec3::MAX, IVec3::MIN);
        for &p in &gone {
            lo = lo.min(p);
            hi = hi.max(p);
        }
        body.dirty.push((lo, hi));
        body.voxels = body.voxels.saturating_sub(gone.len());
        body.voxel_sum -= sum_of(&gone);
        if !dynamic {
            // Only the cells that actually lost voxels need re-stamping.
            let (mut wlo, mut whi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for i in 0..8 {
                let pick = IVec3::new(i & 1, (i >> 1) & 1, (i >> 2) & 1);
                let corner = IVec3::select(pick.cmpeq(IVec3::ONE), hi + 1, lo).as_vec3();
                let w = pos + rot * (corner * vs);
                wlo = wlo.min(w);
                whi = whi.max(w);
            }
            self.static_dirty.push((wlo, whi));
        }

        if body.voxels == 0 {
            self.physics.remove(phys);
            if let Some(cells) = body.last_stamp {
                self.ghost_stamps.push(cells);
            }
        } else {
            if dynamic {
                body.stats = self.stats_of(&body.volume);
                self.physics.rebuild(&mut phys, &body.volume, vs, body.stats.density, Self::body_surface(&body, id));
                body.phys = Some(phys);
            } else {
                self.physics.remove_voxels(phys, &gone);
                self.unsettled.push(id);
            }
            self.bodies.insert(id, body);
            if dynamic {
                self.shrink_to_fit(id);
            }
        }

        for (piece, min) in pieces {
            let piece_pos = pos + rot * (min.as_vec3() * vs);
            if let Some(new_id) = self.add_body("debris", piece, piece_pos, rot, true) {
                self.set_velocity(new_id, velocity.0, velocity.1);
                new_bodies.push(new_id);
            }
        }
        for (piece, min) in split {
            let piece_pos = pos + rot * (min.as_vec3() * vs);
            let name = self.bodies.get(&id).map_or("piece".to_string(), |b| b.name.clone());
            if let Some(new_id) = self.add_body(&name, piece, piece_pos, rot, false) {
                self.unsettled.push(new_id);
            }
        }
        for (piece, min, at, yield_torque, max_bend, max_force) in hinged {
            let piece_pos = pos + rot * (min.as_vec3() * vs);
            if let Some(new_id) = self.add_body("bent", piece, piece_pos, rot, true) {
                if self.bodies.contains_key(&id) {
                    self.hinge(new_id, id, at, yield_torque, max_bend, max_force);
                }
                new_bodies.push(new_id);
            }
        }
    }

    pub fn set_velocity(&mut self, id: BodyId, linear: Vec3, angular: Vec3) {
        if let Some(h) = self.bodies.get(&id).filter(|b| b.dynamic).and_then(|b| b.phys) {
            self.physics.set_velocity(h, linear, angular);
        }
    }

    /// Pushes a dynamic body at a world point. `impulse` is in kg·m/s.
    pub fn apply_impulse(&mut self, id: BodyId, impulse: Vec3, point: Vec3) {
        if let Some(h) = self.bodies.get(&id).filter(|b| b.dynamic).and_then(|b| b.phys) {
            self.physics.apply_impulse_at(h, impulse, point);
        }
    }

    /// Pushes every dynamic body near `center` outwards, like a blast wave.
    pub fn explode(&mut self, center: Vec3, radius: f32, strength: f32) {
        let vs = self.voxel_size;
        for body in self.bodies.values().filter(|b| b.dynamic) {
            let Some(phys) = body.phys else { continue };
            let mid = body.voxel_to_world(body.volume.size().as_vec3() * 0.5, vs);
            let offset = mid - center;
            let dist = offset.length();
            if dist < radius {
                let falloff = 1.0 - dist / radius;
                let impulse = offset.normalize_or(Vec3::Y) * strength * falloff * self.physics.mass(phys);
                self.physics.apply_impulse_at(phys, impulse, mid);
            }
        }
    }

    /// Blackens exposed surfaces around a point, as an explosion or a fire would.
    /// Breaks nothing. Each material gets a darker twin named `"<name>#burnt"`.
    pub fn scorch(&mut self, center: Vec3, radius: f32) {
        let vs = self.voxel_size;
        let r = radius / vs;
        let mut changes: Vec<(BodyId, Vec<(IVec3, u8)>)> = Vec::new();
        for (&id, body) in self.bodies.iter().filter(|(_, b)| b.phys.is_some()) {
            let c = body.world_to_voxel(center, vs);
            let size = body.volume.size().as_ivec3();
            let lo = (c - r).floor().as_ivec3().max(IVec3::ZERO);
            let hi = (c + r).ceil().as_ivec3().min(size - 1);
            if lo.cmpgt(hi).any() {
                continue;
            }
            let mut list = Vec::new();
            for z in lo.z..=hi.z {
                for y in lo.y..=hi.y {
                    for x in lo.x..=hi.x {
                        let p = IVec3::new(x, y, z);
                        let m = body.volume.get(p);
                        if m == 0 {
                            continue;
                        }
                        let d = (p.as_vec3() + 0.5).distance(c) / r;
                        let exposed = [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z].iter().any(|&n| body.volume.get(p + n) == 0);
                        if d < 1.0 && exposed && noise(p) < (1.0 - d) * 1.7 {
                            list.push((p, m));
                        }
                    }
                }
            }
            if !list.is_empty() {
                changes.push((id, list));
            }
        }
        let mut twins = std::collections::HashMap::new();
        for (id, list) in changes {
            let mapped: Vec<(IVec3, u8)> = list.into_iter().map(|(p, m)| (p, *twins.entry(m).or_insert_with(|| self.burnt(m)))).collect();
            let body = self.bodies.get_mut(&id).expect("listed above");
            let (mut lo, mut hi) = (IVec3::MAX, IVec3::MIN);
            for (p, m) in mapped {
                body.volume.set(p, m);
                lo = lo.min(p);
                hi = hi.max(p);
            }
            body.revision += 1;
            body.dirty.push((lo, hi));
        }
    }

    /// The darker twin of a material (created on first use).
    pub(crate) fn burnt(&mut self, id: u8) -> u8 {
        let Some(m) = self.palette.get(id).cloned() else { return id };
        if m.name.ends_with("#burnt") || m.emissive > 0.0 {
            return id;
        }
        let name = format!("{}#burnt", m.name);
        if let Some(found) = self.palette.find(&name) {
            return found;
        }
        if self.palette.materials().len() >= 255 {
            return id;
        }
        let [r, g, b] = m.rgb8();
        let dark = |v: u8, k: f32| ((v as f32 * k) as u8).max(8);
        let color = format!("#{:02x}{:02x}{:02x}", dark(r, 0.22), dark(g, 0.2), dark(b, 0.19));
        self.palette.add(crate::material::Material { name, color, roughness: 0.95, metallic: m.metallic * 0.4, ..m })
    }

    /// True if `p` is under the water surface.
    pub fn in_water(&self, p: Vec3) -> bool {
        self.water.as_ref().is_some_and(|w| p.y < w.level && w.covers(p.x, p.z))
    }

    /// Where a ray meets the water surface, if it does within `max_distance`.
    pub fn water_hit(&self, origin: Vec3, dir: Vec3, max_distance: f32) -> Option<Vec3> {
        let w = self.water.as_ref()?;
        let dir = dir.normalize_or_zero();
        if dir.y.abs() < 1e-5 {
            return None;
        }
        let t = (w.level - origin.y) / dir.y;
        let p = origin + dir * t;
        (t > 0.0 && t <= max_distance && w.covers(p.x, p.z)).then_some(p)
    }

    /// Lifts dynamic bodies that are under water, in proportion to how much of them is
    /// submerged, and slows them down. Bodies denser than water still sink, just slower.
    fn buoyancy(&mut self, dt: f32) {
        let Some(water) = self.water.clone() else { return };
        let vs = self.voxel_size;
        let mut pushes = Vec::new();
        let mut splashes = Vec::new();
        let boxes: Vec<(BodyId, Vec3, Vec3)> = self.bodies.iter().filter(|(_, b)| b.dynamic && b.phys.is_some()).map(|(&id, b)| {
            let (lo, hi) = self.world_box(b);
            (id, lo, hi)
        }).collect();
        for (id, lo, hi) in boxes {
            let body = self.bodies.get_mut(&id).expect("listed above");
            let Some(phys) = body.phys else { continue };
            let mid = (lo + hi) * 0.5;
            let wet = lo.y < water.level && water.covers(mid.x, mid.z);
            if wet && !body.wet {
                let fall = -self.physics.velocity(phys).0.y;
                if fall > 1.0 {
                    let size = (hi - lo).length();
                    splashes.push((Vec3::new(mid.x, water.level, mid.z), size, fall));
                }
            }
            body.wet = wet;
            if !wet {
                continue;
            }
            let submerged = ((water.level - lo.y) / (hi.y - lo.y).max(1e-3)).clamp(0.0, 1.0);
            let volume = body.voxels as f32 * vs * vs * vs;
            let lift = 1000.0 * 9.81 * volume * submerged * dt;
            // Push at the centre of the submerged part, so floating bodies right themselves.
            let centre = Vec3::new(mid.x, lo.y + (water.level - lo.y).min(hi.y - lo.y) * 0.5, mid.z);
            pushes.push((phys, lift, centre, submerged));
        }
        for (at, size, fall) in splashes {
            let count = (size * fall * 6.0).clamp(8.0, 120.0) as u32;
            self.particles.emit_scaled(crate::particles::Preset::Splash, at, Vec3::Y, count, (size * 0.6).clamp(0.5, 2.5));
        }
        for (phys, lift, centre, submerged) in pushes {
            self.physics.apply_impulse_at(phys, Vec3::Y * lift, centre);
            let (lin, ang) = self.physics.velocity(phys);
            let damp = (-dt * 1.8 * submerged).exp();
            self.physics.set_velocity(phys, Vec3::new(lin.x * damp, lin.y * (-dt * 2.5 * submerged).exp(), lin.z * damp), ang * damp);
        }
    }

    /// Advances physics by `dt` seconds and syncs body transforms.
    pub fn step(&mut self, dt: f32) {
        let trace = tracing();
        let mut marks: Vec<(&str, std::time::Instant)> = vec![("start", std::time::Instant::now())];
        let mut mark = |name: &'static str| {
            if trace {
                marks.push((name, std::time::Instant::now()));
            }
        };
        self.time += dt;
        self.settle();
        mark("settle");
        self.buoyancy(dt);
        {
            let (occ, water) = (&self.occupancy, &self.water);
            self.particles.update(
                dt,
                |p| occ.solid_at(p),
                |p| water.as_ref().is_some_and(|w| p.y < w.level && w.covers(p.x, p.z)),
            );
        }
        for body in self.bodies.values_mut().filter(|b| b.dynamic) {
            if let Some(h) = body.phys {
                body.prev_vel = self.physics.velocity(h).0;
            }
        }
        mark("before physics");
        self.physics.step(dt);
        mark("physics");
        let mut dead = Vec::new();
        for (&id, body) in self.bodies.iter_mut().filter(|(_, b)| b.dynamic) {
            let Some(phys) = body.phys else { continue };
            let (pos, rot, asleep) = self.physics.pose(phys);
            if !asleep && (pos != body.pos || rot != body.rot) {
                body.pos = pos;
                body.rot = rot;
                body.moved = true;
            }
            if pos.y < self.kill_y {
                dead.push(id);
            }
        }
        for id in dead {
            self.remove_body(id);
        }
        self.impacts(dt);
        mark("impacts");
        self.steps += 1;
        if self.steps % 20 == 0 {
            self.check_loads();
            mark("loads");
        }
        self.update_hinges(dt);
        self.update_joints();
        if self.steps % 6 == 0 {
            self.update_triggers();
        }
        mark("joints, triggers");
        self.update_fires(dt);
        mark("fire");
        for f in &mut self.flashes {
            f.1 -= dt;
        }
        self.flashes.retain(|f| f.1 > 0.0);
        self.limit_debris();
        mark("debris");
        if trace && marks.last().is_some_and(|m| m.1.duration_since(marks[0].1).as_secs_f32() * 1000.0 > slow_ms()) {
            let parts: Vec<String> = marks.windows(2).map(|w| format!("{} {:.1}", w[1].0, w[1].1.duration_since(w[0].1).as_secs_f32() * 1000.0)).collect();
            eprintln!("step {}: {} (ms)", self.steps, parts.join(", "));
        }
    }

    /// A light that lasts `seconds` (0 = until the next step), for muzzle flashes,
    /// explosions and sparks. Not stored in `lights`.
    pub fn flash_light(&mut self, light: Light, seconds: f32) {
        self.flashes.push((light, seconds.max(1e-4)));
    }

    /// `lights` plus the current flashes: what the renderer draws.
    pub fn all_lights(&self) -> impl Iterator<Item = &Light> {
        self.lights.iter().chain(self.flashes.iter().map(|f| &f.0))
    }

    /// Asks the engine to shake the camera: `strength` ~1 for a grenade next to the player,
    /// fading with the camera's distance from `at`.
    pub fn shake_at(&mut self, at: Vec3, strength: f32) {
        self.shakes.push((at, strength));
    }

    pub(crate) fn take_shakes(&mut self) -> Vec<(Vec3, f32)> {
        std::mem::take(&mut self.shakes)
    }

    /// Sets every cost-related knob for a quality level (render scale, GI, traced
    /// reflections, clouds, shadow rays, precipitation). Looks are left alone.
    pub fn set_quality(&mut self, q: crate::env::Quality) {
        use crate::env::Quality;
        self.style.set_quality(q);
        self.env.shadow_samples = match q {
            Quality::Low | Quality::Medium => 1,
            Quality::High => 2,
            Quality::Ultra => 4,
        };
    }

    /// Makes occupancy cells (shadows, AO, fog, paths, particle collisions) `cell` metres
    /// instead of one voxel. Twice the voxel size needs an eighth of the memory: use it for
    /// big worlds or fine voxels. Shadows get a little coarser. Call before the first frame
    /// (in `Game::init`), after `World::new`.
    pub fn set_occupancy_cell(&mut self, cell: f32) {
        let old = &self.occupancy;
        let extent = old.dims().as_vec3() * old.voxel_size;
        let dims = (extent / cell).ceil().as_uvec3();
        self.occupancy = Occupancy::new(old.origin, cell, dims);
        let boxes: Vec<(Vec3, Vec3)> = self.bodies.values().filter(|b| !b.dynamic).map(|b| self.world_box(b)).collect();
        self.static_dirty.extend(boxes);
        for b in self.bodies.values_mut() {
            b.last_stamp = None;
            b.stamp_pose = None;
            b.moved = true;
        }
    }

    /// One line of internal sizes, to spot anything that grows without bound in a long
    /// session (printed by `MOLOZ_TIMELINE`).
    pub fn diagnostics(&self) -> String {
        let (rb, col, joints, active) = self.physics.counts();
        let rss = std::fs::read_to_string("/proc/self/statm").ok().and_then(|s| s.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok())).map_or(0, |pages| pages * 4096 / 1_048_576);
        format!(
            "rss {rss} MB | rapier bodies {rb}, colliders {col}, joints {joints}, active {active} | hinges {}, our joints {}, face cache {}, events {}, unsettled {}, static dirty {}, flashes {}, lights {}, emitters {}",
            self.hinges.len(),
            self.joints.len(),
            self.face_cache.len(),
            self.events.len(),
            self.unsettled.len(),
            self.static_dirty.len(),
            self.flashes.len(),
            self.lights.len(),
            self.particles.emitters.len()
        )
    }

    /// Depth below the water surface at `p` (0 when not under water).
    pub fn water_depth(&self, p: Vec3) -> f32 {
        self.water.as_ref().filter(|w| p.y < w.level && w.covers(p.x, p.z)).map_or(0.0, |w| w.level - p.y)
    }

    /// Brings the occupancy grid up to date with every change since the last call.
    /// The renderer calls this once per frame; gameplay code does not need to.
    pub fn refresh_occupancy(&mut self) {
        let vs = self.voxel_size;
        let mut dirty: Vec<CellBox> = Vec::new();

        let t0 = std::time::Instant::now();
        // 1. Rebuild the static layer where static bodies changed.
        let changed: Vec<CellBox> = std::mem::take(&mut self.static_dirty).into_iter().filter_map(|(lo, hi)| self.occupancy.world_cells(lo, hi)).collect();
        let changed = merge_boxes(changed);
        let static_cells: i64 = changed.iter().map(|b| volume_of(*b)).sum();
        for cells in changed {
            self.occupancy.clear_static(cells);
            for body in self.bodies.values().filter(|b| !b.dynamic) {
                if let Some(bc) = self.occupancy.body_cells(&body.volume, body.pos, body.rot, vs) {
                    if let Some(clip) = intersect(bc, cells) {
                        self.occupancy.stamp_static(&body.volume, body.pos, body.rot, vs, clip);
                    }
                }
            }
            dirty.push(cells);
        }

        // 2. Collect where dynamic bodies were and where they are now.
        dirty.append(&mut self.ghost_stamps);
        for body in self.bodies.values_mut().filter(|b| b.dynamic && b.shadow && b.moved) {
            body.moved = false;
            // Ignore jitter and creeping (a sagging bent beam, a body settling): restamp only
            // once some part has moved by a third of a voxel since the last stamp.
            if let (Some((p, r, rev)), Some(_)) = (body.stamp_pose, body.last_stamp) {
                let reach = body.volume.size().as_vec3().length() * vs;
                if rev == body.revision && p.distance(body.pos) + r.angle_between(body.rot) * reach < vs * 0.33 {
                    continue;
                }
            }
            dirty.extend(body.last_stamp);
            body.last_stamp = self.occupancy.body_cells(&body.volume, body.pos, body.rot, vs);
            body.stamp_pose = Some((body.pos, body.rot, body.revision));
            dirty.extend(body.last_stamp);
        }
        // Sprites that cast shadows: a slab under their opaque pixels, re-made when they move
        // a cell, change frame or turn round.
        let cell = self.occupancy.voxel_size;
        let sprites = &mut self.sprites;
        let ids: Vec<crate::sprite::SpriteId> = sprites.iter().map(|(id, _)| id).collect();
        for id in ids {
            let s = sprites.get(id).expect("listed");
            let on = s.shadow && s.visible;
            let frame = sprites.frame(s);
            // Redrawn frames (puppets) re-stamp a few times a second, not every frame.
            let key = ((s.pos / cell).floor().as_ivec3(), frame, s.facing < 0.0, sprites.serial[s.sheet] / 6);
            if on && s.stamp_key == Some(key) {
                continue;
            }
            if !on && s.last_stamp.is_none() {
                continue;
            }
            dirty.extend(s.last_stamp);
            let (cells, bx) = if on { sprite_cells(sprites, s, frame, &self.occupancy) } else { (Vec::new(), None) };
            dirty.extend(bx);
            let sm = sprites.get_mut(id).expect("listed");
            sm.stamp_key = on.then_some(key);
            sm.last_stamp = bx;
            sm.stamp_cells = cells;
        }
        if dirty.is_empty() {
            return;
        }
        // Merge boxes only where that saves work (they overlap or nearly touch). Merging
        // everything into one box once cost hundreds of ms when debris was spread out.
        let dirty = merge_boxes(dirty);

        let t1 = std::time::Instant::now();
        // 3. Reset those regions to static-only, then stamp dynamic bodies back in.
        for &cells in &dirty {
            self.occupancy.restore_static(cells);
        }
        for body in self.bodies.values().filter(|b| b.dynamic && b.shadow) {
            let Some(bc) = body.last_stamp else { continue };
            for &cells in &dirty {
                if let Some(clip) = intersect(bc, cells) {
                    let (pos, rot) = body.stamp_pose.map_or((body.pos, body.rot), |(p, r, _)| (p, r));
                    self.occupancy.stamp_dynamic(&body.volume, body.voxels, pos, rot, vs, clip);
                }
            }
        }
        for (_, s) in self.sprites.iter() {
            let Some(bc) = s.last_stamp else { continue };
            for &cells in &dirty {
                if intersect(bc, cells).is_some() {
                    self.occupancy.set_cells(&s.stamp_cells, cells);
                }
            }
        }
        let t2 = std::time::Instant::now();
        let (boxes, cells): (usize, i64) = (dirty.len(), dirty.iter().map(|b| volume_of(*b)).sum());
        for cells in dirty {
            self.occupancy.finish(cells);
        }
        if tracing() && t0.elapsed().as_secs_f32() * 1000.0 > slow_ms() {
            for b in self.bodies.values().filter(|b| b.dynamic && b.last_stamp.is_some_and(|c| volume_of(c) > 500_000)) {
                eprintln!("  big stamp: {} size {} voxels {} pos {:.1?} box {}", b.name, b.volume.size(), b.voxels, b.pos, volume_of(b.last_stamp.unwrap()));
            }
            eprintln!(
                "occupancy: static {:.1} ms ({static_cells} cells), dynamic {:.1} ms, mips {:.1} ms; {boxes} boxes, {cells} cells",
                (t1 - t0).as_secs_f32() * 1000.0,
                (t2 - t1).as_secs_f32() * 1000.0,
                t2.elapsed().as_secs_f32() * 1000.0
            );
        }
    }
}

/// Occupancy cells under a sprite's opaque pixels (a slab `depth` thick around its plane)
/// and their bounding box.
fn sprite_cells(sprites: &crate::sprite::Sprites, s: &crate::sprite::Sprite, frame: usize, occ: &Occupancy) -> (Vec<(IVec3, u8)>, Option<CellBox>) {
    let sh = sprites.sheet(s.sheet);
    let f = &sh.frames[frame];
    let (corner, _) = sprites.card(s);
    let px = sh.pixel * s.scale;
    let cell = occ.voxel_size;
    let layers = ((sh.depth / cell).round() as i32).max(1);
    let z0 = ((s.pos.z - sh.depth * 0.5 - occ.origin.z) / cell).floor() as i32;
    let mut cells: Vec<(IVec3, u8)> = Vec::new();
    for y in 0..sh.height {
        for x in 0..sh.width {
            let m = f.mat[(y * sh.width + x) as usize];
            if m == 0 {
                continue;
            }
            let col = if s.facing < 0.0 { sh.width - 1 - x } else { x };
            let p = corner + Vec3::new((col as f32 + 0.5) * px, (sh.height as f32 - y as f32 - 0.5) * px, 0.0);
            let c = ((p - occ.origin) / cell).floor().as_ivec3();
            for k in 0..layers {
                cells.push((IVec3::new(c.x, c.y, z0 + k), m));
            }
        }
    }
    cells.sort_by_key(|(c, _)| (c.z, c.y, c.x));
    cells.dedup_by_key(|(c, _)| *c);
    let dims = occ.dims().as_ivec3();
    cells.retain(|(c, _)| c.cmpge(IVec3::ZERO).all() && c.cmplt(dims).all());
    if cells.is_empty() {
        return (cells, None);
    }
    let (mut lo, mut hi) = (IVec3::MAX, IVec3::MIN);
    for (c, _) in &cells {
        lo = lo.min(*c);
        hi = hi.max(*c);
    }
    (cells, Some((lo, hi)))
}

/// Cheap repeatable noise in 0..1 for a voxel position.
pub(crate) fn noise(p: IVec3) -> f32 {
    let mut h = (p.x as u32).wrapping_mul(0x8da6_b343) ^ (p.y as u32).wrapping_mul(0xd816_3841) ^ (p.z as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    (h & 0xffffff) as f32 / 0x1000000 as f32
}

fn volume_of(b: CellBox) -> i64 {
    let d = (b.1 - b.0 + 1).max(IVec3::ZERO).as_i64vec3();
    d.x * d.y * d.z
}

/// Greedily merges pairs of boxes whose union is barely bigger than the two apart.
fn merge_boxes(mut boxes: Vec<CellBox>) -> Vec<CellBox> {
    let mut merged = true;
    while merged {
        merged = false;
        let mut i = 0;
        while i < boxes.len() {
            let mut j = i + 1;
            while j < boxes.len() {
                let (a, b) = (boxes[i], boxes[j]);
                let u = (a.0.min(b.0), a.1.max(b.1));
                if volume_of(u) <= (volume_of(a) + volume_of(b)) * 5 / 4 + 512 {
                    boxes[i] = u;
                    boxes.swap_remove(j);
                    merged = true;
                    j = i + 1;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }
    boxes
}

fn intersect(a: CellBox, b: CellBox) -> Option<CellBox> {
    let lo = a.0.max(b.0);
    let hi = a.1.min(b.1);
    lo.cmple(hi).all().then_some((lo, hi))
}
