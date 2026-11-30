//! How things hold together, bend and break. All of it is `impl World`.
//!
//! - **Necks** (inside one static body): after a cut, a part still hanging on by a thin
//!   neck is checked against its weight. The neck's strength grows with its cross-section
//!   and material; the load is the part's weight and its leverage. Brittle and soft
//!   materials snap; wood and metal become a dynamic piece on a *plastic hinge* that holds
//!   rigid up to a yield torque and then gives way and stays bent (metal bends far before
//!   tearing, wood cracks after a little).
//! - **Support between bodies** (structural mode, `World::foundation_level`): a static body
//!   above the foundation level has to rest on, lean on or hang from other static bodies
//!   that lead down to a foundation. Cut the columns and the roof comes down; overload a
//!   shelf and it breaks off (or, if it is metal, bends down).
//! - **Dents**: metal hit by something too weak to break it is pushed in instead.
//! - **Impacts**: hard contacts between bodies (heavy debris landing, things thrown) carve
//!   both sides at the contact, in proportion to the impulse and the material strength.
//! - **Debris budget**: past `max_debris` dynamic bodies, the smallest resting ones crumble.

use crate::events::Event;
use crate::material::Behavior;
use crate::particles::Preset;
use crate::physics::JointHandle;
use crate::volume::{Piece, Volume};
use crate::world::{Body, BodyId, CarveResult, World};
use glam::{IVec3, Quat, Vec2, Vec3};
use std::collections::{HashMap, HashSet};

const DIRS: [IVec3; 6] = [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z];

/// What one square metre of contact carries per unit of material strength.
const COMPRESSION: f32 = 3.0e6; // N, pressing down
const TENSION: f32 = 3.0e5; // N, hanging or sideways
const TORQUE: f32 = 2.5e4; // N·m per voxel-face^1.5, resisting a bending lever (scaled to game size)
/// Share of the pull a contact between two separate bodies carries (they touch, not welded).
const BOND: f32 = 0.15;

/// Averages over a body's materials, cached on the body.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stats {
    pub density: f32,
    pub strength: f32,
    pub friction: f32,
    pub bounce: f32,
    pub kind: Behavior,
}

impl Default for Stats {
    fn default() -> Self {
        Self { density: 800.0, strength: 1.0, friction: 0.8, bounce: 0.05, kind: Behavior::Brittle }
    }
}

/// A dynamic piece held to another body by a plastic hinge.
pub(crate) struct Hinge {
    joint: JointHandle,
    piece: BodyId,
    anchor: BodyId,
    at: Vec3,
    rest: Quat,
    max_bend: f32,
    max_force: f32,
}

/// A part of a static body that hangs on by a thin neck.
pub(crate) struct Neck {
    pub piece: Piece,
    /// The neck's own voxels (they crack away if it snaps).
    pub crack: Vec<IVec3>,
    /// Middle of the neck, in voxel units.
    pub centre: Vec3,
    faces: u32,
    strength: f32,
    kind: Behavior,
}

pub(crate) enum NeckVerdict {
    Holds,
    Snaps,
    Bends { yield_torque: f32, max_bend: f32, max_force: f32 },
}

/// Faces two static bodies share, from the first one's side.
/// Contacts between pairs of static bodies, with the two bodies' revisions they were
/// counted at (kept across checks in `World::face_cache`).
pub(crate) type FaceCache = HashMap<(BodyId, BodyId), (u32, u32, Faces)>;

#[derive(Clone, Copy, Default)]
pub(crate) struct Faces {
    /// The first body rests on the second.
    below: u32,
    side: u32,
    /// The first body hangs under the second.
    above: u32,
    /// Sum of the contact positions (world), for the centroid.
    sum: Vec3,
    /// Horizontal extent (x, z) of the faces the first body rests on, when `below > 0`.
    foot_lo: Vec2,
    foot_hi: Vec2,
}

impl Faces {
    fn total(&self) -> u32 {
        self.below + self.side + self.above
    }

    fn centre(&self) -> Vec3 {
        self.sum / self.total().max(1) as f32
    }
}

/// How much more (or less) than its `strength` a material carries as a structure:
/// (pressing down, pulling or bending). Steel is strong both ways; stone and concrete hold
/// enormous weight on top but snap easily when bent; soft stuff holds almost nothing.
fn structural_factors(kind: Behavior) -> (f32, f32) {
    match kind {
        Behavior::Metal => (4.0, 4.0),
        Behavior::Wood => (1.0, 1.0),
        Behavior::Soft => (0.1, 0.05),
        _ => (1.5, 0.35),
    }
}

/// The narrowest cross-section of `shell` between `piece` and the rest of the solid: the
/// smallest set of shell voxels whose removal cuts the piece off (max-flow / min-cut with
/// one unit per voxel). Returns those voxels and every shell voxel on the piece's side
/// (which crack away if the neck snaps). `None` if the cut is wider than 64 voxels —
/// strong enough not to worry about.
fn neck_cut(vol: &Volume, shell: &HashSet<IVec3>, piece: &HashSet<IVec3>) -> Option<(Vec<IVec3>, Vec<IVec3>)> {
    let nodes: Vec<IVec3> = shell.iter().copied().collect();
    let index: HashMap<IVec3, usize> = nodes.iter().enumerate().map(|(i, p)| (*p, i)).collect();
    let n = nodes.len();
    let touches_piece: Vec<bool> = nodes.iter().map(|p| DIRS.iter().any(|d| piece.contains(&(*p + *d)))).collect();
    let touches_rest: Vec<bool> = nodes
        .iter()
        .map(|p| DIRS.iter().any(|d| { let q = *p + *d; vol.get(q) != 0 && !shell.contains(&q) && !piece.contains(&q) }))
        .collect();
    // Each voxel splits into in (2i) and out (2i+1) with capacity 1 between them; voxel
    // neighbours connect out -> in with unlimited capacity. Source feeds the piece side,
    // the sink drains the rest. Flow is stored per directed edge.
    let mut through = vec![false; n]; // in -> out used
    let mut flow: HashMap<(usize, usize), i32> = HashMap::new(); // out(i) -> in(j), net
    let mut from_source = vec![false; n];
    let mut to_sink = vec![false; n];
    let neighbours = |i: usize| -> Vec<usize> { DIRS.iter().filter_map(|d| index.get(&(nodes[i] + *d)).copied()).collect() };
    let mut total = 0;
    loop {
        // BFS over (node, side): side 0 = in, 1 = out. Parent links rebuild the path.
        let mut prev: HashMap<(usize, u8), (usize, u8)> = HashMap::new();
        let mut queue = std::collections::VecDeque::new();
        for i in 0..n {
            if touches_piece[i] && !from_source[i] {
                prev.insert((i, 0), (usize::MAX, 0));
                queue.push_back((i, 0u8));
            }
        }
        let mut end = None;
        while let Some((i, side)) = queue.pop_front() {
            if side == 1 && touches_rest[i] && !to_sink[i] {
                end = Some(i);
                break;
            }
            let mut push = |state: (usize, u8), from: (usize, u8), q: &mut std::collections::VecDeque<(usize, u8)>| {
                if let std::collections::hash_map::Entry::Vacant(e) = prev.entry(state) {
                    e.insert(from);
                    q.push_back(state);
                }
            };
            if side == 0 {
                if !through[i] {
                    push((i, 1), (i, 0), &mut queue);
                }
                // Undo flow that came into this voxel from a neighbour's out.
                for j in neighbours(i) {
                    if flow.get(&(j, i)).copied().unwrap_or(0) > 0 {
                        push((j, 1), (i, 0), &mut queue);
                    }
                }
            } else {
                if through[i] {
                    push((i, 0), (i, 1), &mut queue);
                }
                for j in neighbours(i) {
                    push((j, 0), (i, 1), &mut queue);
                }
            }
        }
        let Some(last) = end else { break };
        // Walk back and apply one unit along the path.
        to_sink[last] = true;
        let mut state = (last, 1u8);
        loop {
            let from = prev[&state];
            if from.0 == usize::MAX {
                from_source[state.0] = true;
                break;
            }
            match (from.1, state.1) {
                (0, 1) if from.0 == state.0 => through[state.0] = true,
                (1, 0) if from.0 == state.0 => through[state.0] = false,
                (1, 0) => *flow.entry((from.0, state.0)).or_insert(0) += 1,
                (0, 1) => *flow.entry((state.0, from.0)).or_insert(0) -= 1,
                _ => {}
            }
            state = from;
        }
        total += 1;
        if total > 64 {
            return None;
        }
    }
    // The cut: voxels whose in-side the source still reaches but whose out-side it does not.
    let mut reach: HashSet<(usize, u8)> = HashSet::new();
    let mut queue: Vec<(usize, u8)> = (0..n).filter(|&i| touches_piece[i] && !from_source[i]).map(|i| (i, 0u8)).collect();
    for &s in &queue {
        reach.insert(s);
    }
    while let Some((i, side)) = queue.pop() {
        let mut next = Vec::new();
        if side == 0 {
            if !through[i] {
                next.push((i, 1));
            }
            for j in neighbours(i) {
                if flow.get(&(j, i)).copied().unwrap_or(0) > 0 {
                    next.push((j, 1));
                }
            }
        } else {
            if through[i] {
                next.push((i, 0));
            }
            for j in neighbours(i) {
                next.push((j, 0));
            }
        }
        for s in next {
            if reach.insert(s) {
                queue.push(s);
            }
        }
    }
    // Voxels fed directly by the source with their capacity used count as reached on the in side.
    for i in 0..n {
        if touches_piece[i] {
            reach.insert((i, 0));
        }
    }
    let cut: Vec<IVec3> = (0..n).filter(|&i| reach.contains(&(i, 0)) && !reach.contains(&(i, 1))).map(|i| nodes[i]).collect();
    let crack: Vec<IVec3> = (0..n).filter(|&i| reach.contains(&(i, 0))).map(|i| nodes[i]).collect();
    Some((cut, crack))
}

fn plastic_limits(kind: Behavior, torque_cap: f32, tension_cap: f32) -> NeckVerdict {
    match kind {
        Behavior::Metal => NeckVerdict::Bends { yield_torque: torque_cap, max_bend: 1.35, max_force: tension_cap * 3.0 },
        Behavior::Wood => NeckVerdict::Bends { yield_torque: torque_cap * 0.7, max_bend: 0.3, max_force: tension_cap * 1.5 },
        _ => NeckVerdict::Snaps,
    }
}

impl World {
    /// True when structural mode is on (see `foundation_level`).
    pub fn structural(&self) -> bool {
        self.foundation_level > f32::NEG_INFINITY
    }

    /// Foundations hold themselves up by their bottom layer.
    pub(crate) fn is_foundation(&self, body: &Body) -> bool {
        if let Some(f) = body.foundation {
            return f || !self.structural();
        }
        !self.structural() || body.pos.y <= self.foundation_level + 1e-3 || body.rot.angle_between(Quat::IDENTITY) > 1e-4
    }

    /// Static bodies whose boxes touch `body`, with the grid offset from `body` to each.
    fn static_neighbors(&self, id: BodyId, body: &Body) -> Vec<(BodyId, IVec3)> {
        let vs = self.voxel_size();
        if body.rot.angle_between(Quat::IDENTITY) > 1e-4 {
            return Vec::new();
        }
        let (lo, hi) = self.world_box(body);
        let slack = Vec3::splat(vs * 1.01);
        self.bodies()
            .filter(|(oid, o)| *oid != id && !o.dynamic && o.phys.is_some() && o.rot.angle_between(Quat::IDENTITY) < 1e-4)
            .filter(|(_, o)| {
                let (olo, ohi) = self.world_box(o);
                (olo - slack).cmple(hi).all() && (ohi + slack).cmpge(lo).all()
            })
            .map(|(oid, o)| (oid, ((o.pos - body.pos) / vs).round().as_ivec3()))
            .collect()
    }

    /// Which voxels of `body` count as held up: its bottom layer for a foundation, voxels
    /// touching another static body otherwise.
    pub(crate) fn holds<'a>(&'a self, id: BodyId, body: &Body) -> Box<dyn Fn(IVec3) -> bool + 'a> {
        if self.is_foundation(body) {
            return Box::new(|p: IVec3| p.y == 0);
        }
        let others: Vec<(&'a Volume, IVec3)> = self.static_neighbors(id, body).into_iter().filter_map(|(oid, off)| self.body(oid).map(|o| (&o.volume, off))).collect();
        Box::new(move |p: IVec3| DIRS.iter().any(|d| others.iter().any(|(v, off)| v.get(p + *d - *off) != 0)))
    }

    /// Parts of `body` next to a fresh cut that hang on by a neck under ~2 voxels thick.
    pub(crate) fn weak_necks(&self, id: BodyId, body: &Body, removed: &[IVec3]) -> Vec<Neck> {
        let vol = &body.volume;
        // The cut's surface: removed voxels next to something still solid.
        let rim: Vec<IVec3> = removed.iter().copied().filter(|r| DIRS.iter().any(|d| vol.get(*r + *d) != 0)).collect();
        if rim.is_empty() || rim.len() > 20_000 {
            return Vec::new();
        }
        let mut shell: HashSet<IVec3> = HashSet::new();
        for r in &rim {
            for z in -2..=2 {
                for y in -2..=2 {
                    for x in -2..=2 {
                        let o = IVec3::new(x, y, z);
                        if o.length_squared() <= 5 && vol.get(*r + o) != 0 {
                            shell.insert(*r + o);
                        }
                    }
                }
            }
        }
        if shell.is_empty() {
            return Vec::new();
        }
        let held = self.holds(id, body);
        let seeds: Vec<IVec3> = shell.iter().copied().collect();
        let pieces = vol.loose_pieces_with(&seeds, 60_000, |p| held(p), |p| shell.contains(&p));
        if std::env::var_os("MOLOZ_STRUCT").is_some() {
            eprintln!("necks: rim {}, shell {}, candidate pieces {:?}", rim.len(), shell.len(), pieces.iter().map(|p| p.voxels.len()).collect::<Vec<_>>());
        }
        let mut out = Vec::new();
        for piece in pieces {
            let piece_set: HashSet<IVec3> = piece.voxels.iter().copied().collect();
            let Some((cut, crack)) = neck_cut(vol, &shell, &piece_set) else { continue };
            if cut.is_empty() {
                continue;
            }
            let centre = cut.iter().map(|c| c.as_vec3() + 0.5).sum::<Vec3>() / cut.len() as f32;
            let mut probe = Volume::new(glam::UVec3::new(cut.len() as u32, 1, 1));
            for (i, c) in cut.iter().enumerate() {
                probe.set(IVec3::new(i as i32, 0, 0), vol.get(*c));
            }
            let stats = self.stats_of(&probe);
            out.push(Neck { piece, crack, centre, faces: cut.len() as u32, strength: stats.strength, kind: stats.kind });
        }
        out
    }

    /// Does the neck carry its part? Weight against the neck's pull and bending strength.
    pub(crate) fn neck_verdict(&self, body: &Body, neck: &Neck) -> NeckVerdict {
        let vs = self.voxel_size();
        let face_area = vs * vs;
        let mut mass = 0.0;
        let mut com = Vec3::ZERO;
        for &p in &neck.piece.voxels {
            let density = self.palette.get(body.volume.get(p)).map_or(800.0, |m| m.density);
            let m = density * vs * vs * vs;
            mass += m;
            com += (p.as_vec3() + 0.5) * m;
        }
        com /= mass.max(1e-6);
        let weight = mass * 9.81;
        let lever = Vec3::new(com.x - neck.centre.x, 0.0, com.z - neck.centre.z).length() * vs;
        let (press, pull) = structural_factors(neck.kind);
        let k = neck.strength.max(0.05) * self.structural_strength;
        let area = neck.faces as f32 * face_area * k;
        let axial_cap = area * if com.y > neck.centre.y { COMPRESSION * press } else { TENSION * pull };
        // Bending strength grows faster than the cross-section (like a section modulus).
        let torque_cap = (neck.faces as f32).powf(1.5) * face_area * k * TORQUE * pull;
        if std::env::var_os("MOLOZ_STRUCT").is_some() {
            eprintln!(
                "neck: {} voxels hang on {} ({:?}, strength {:.1}): weight {:.0} N vs {:.0}, torque {:.0} N·m vs {:.0}",
                neck.piece.voxels.len(),
                neck.faces,
                neck.kind,
                neck.strength,
                weight,
                axial_cap,
                weight * lever,
                torque_cap
            );
        }
        if weight <= axial_cap && weight * lever <= torque_cap {
            return NeckVerdict::Holds;
        }
        plastic_limits(neck.kind, torque_cap, area * TENSION * pull)
    }

    /// Dust and chips where something cracked.
    pub(crate) fn crack_effects(&mut self, body: &Body, voxels: &[IVec3]) {
        let vs = self.voxel_size();
        for (i, &p) in voxels.iter().enumerate().step_by((voxels.len() / 6).max(1)) {
            let at = body.voxel_to_world(p.as_vec3() + 0.5, vs);
            let color = self.palette.get(body.volume.get(p)).map_or(Vec3::splat(0.5), |m| Vec3::from(crate::material::hex_to_linear(&m.color)));
            self.particles.chips(at, Vec3::Y, color, 3);
            if i % 2 == 0 {
                self.particles.emit(Preset::Dust, at, Vec3::Y, 2);
            }
        }
    }

    /// Ties dynamic `piece` to `anchor` with a plastic hinge at `at`.
    pub(crate) fn hinge(&mut self, piece: BodyId, anchor: BodyId, at: Vec3, yield_torque: f32, max_bend: f32, max_force: f32) {
        let (Some(p), Some(a)) = (self.body(piece), self.body(anchor)) else { return };
        let (Some(ph), Some(ah)) = (p.phys, a.phys) else { return };
        let rest = a.rot.inverse() * p.rot;
        let joint = self.physics.add_hinge(ph, ah, at, yield_torque.max(1.0));
        self.hinges.push(Hinge { joint, piece, anchor, at, rest, max_bend, max_force });
    }

    /// Breaks hinges that bent too far or were pulled too hard.
    pub(crate) fn update_hinges(&mut self, dt: f32) {
        let hinges = std::mem::take(&mut self.hinges);
        let mut keep = Vec::new();
        for h in hinges {
            let (Some(p), Some(a)) = (self.body(h.piece), self.body(h.anchor)) else {
                if self.physics.has_joint(h.joint) {
                    self.physics.remove_joint(h.joint);
                }
                continue;
            };
            if !self.physics.has_joint(h.joint) {
                continue;
            }
            let bend = ((a.rot.inverse() * p.rot) * h.rest.inverse()).angle_between(Quat::IDENTITY);
            let force = self.physics.joint_force(h.joint, dt);
            if std::env::var_os("MOLOZ_STRUCT").is_some() && self.steps % 15 == 0 {
                eprintln!("hinge {}: bend {:.1}° (max {:.0}°), force {:.0} N (max {:.0})", h.piece, bend.to_degrees(), h.max_bend.to_degrees(), force, h.max_force);
            }
            if bend > h.max_bend || force > h.max_force {
                let metal = p.stats.kind == Behavior::Metal;
                self.physics.remove_joint(h.joint);
                if metal {
                    self.particles.emit(Preset::Sparks, h.at, Vec3::Y, 18);
                } else {
                    self.particles.chips(h.at, Vec3::Y, Vec3::new(0.45, 0.32, 0.2), 14);
                    self.particles.emit(Preset::Dust, h.at, Vec3::Y, 4);
                }
                continue;
            }
            keep.push(h);
        }
        self.hinges = keep;
    }

    fn faces_between(&self, a: &Body, b: &Body, off: IVec3) -> Faces {
        let vs = self.voxel_size();
        let (sa, sb) = (a.volume.size().as_ivec3(), b.volume.size().as_ivec3());
        let lo = (off - 1).max(IVec3::ZERO);
        let hi = (off + sb).min(sa - 1);
        let mut f = Faces { foot_lo: Vec2::splat(f32::MAX), foot_hi: Vec2::splat(f32::MIN), ..Default::default() };
        if lo.cmpgt(hi).any() {
            return f;
        }
        let (da, db) = (a.volume.data(), b.volume.data());
        let ia = |p: IVec3| (p.x + sa.x * (p.y + sa.y * p.z)) as usize;
        let solid_b = |p: IVec3| {
            let q = p - off;
            q.cmpge(IVec3::ZERO).all() && q.cmplt(sb).all() && db[(q.x + sb.x * (q.y + sb.y * q.z)) as usize] != 0
        };
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                let row = ia(IVec3::new(0, y, z));
                for x in lo.x..=hi.x {
                    if da[row + x as usize] == 0 {
                        continue;
                    }
                    let p = IVec3::new(x, y, z);
                    for d in DIRS {
                        if !solid_b(p + d) {
                            continue;
                        }
                        let at = a.pos + (p.as_vec3() + 0.5 + d.as_vec3() * 0.5) * vs;
                        match d.y {
                            -1 => {
                                f.below += 1;
                                f.foot_lo = f.foot_lo.min(Vec2::new(at.x, at.z) - vs * 0.5);
                                f.foot_hi = f.foot_hi.max(Vec2::new(at.x, at.z) + vs * 0.5);
                            }
                            1 => f.above += 1,
                            _ => f.side += 1,
                        }
                        f.sum += at;
                    }
                }
            }
        }
        f
    }

    fn mass_of(&self, b: &Body) -> f32 {
        let vs = self.voxel_size();
        b.voxels as f32 * vs * vs * vs * b.stats.density
    }

    fn centre_of(&self, b: &Body) -> Vec3 {
        let (lo, hi) = self.world_box(b);
        (lo + hi) * 0.5
    }

    /// Centre of mass (uniform density) of a static body: the mean of its voxels, kept
    /// up to date incrementally (`Body::voxel_sum`).
    fn mass_centre(&self, b: &Body) -> Vec3 {
        if b.voxels == 0 {
            return self.centre_of(b);
        }
        let mean = (b.voxel_sum / b.voxels as f64).as_vec3();
        b.pos + b.rot * ((mean + 0.5) * self.voxel_size())
    }

    /// Structural check after static bodies changed: bodies with no path of contacts down to
    /// a foundation fall; bodies carrying more than their contacts allow break or bend.
    pub(crate) fn settle(&mut self) {
        if !self.structural() {
            self.unsettled.clear();
            return;
        }
        let mut queue: Vec<BodyId> = std::mem::take(&mut self.unsettled);
        let mut checked: HashSet<BodyId> = HashSet::new();
        let mut faces: FaceCache = std::mem::take(&mut self.face_cache);
        for _round in 0..32 {
            if queue.is_empty() {
                break;
            }
            // Everything static that touches a changed body may have lost support.
            let mut candidates: Vec<BodyId> = Vec::new();
            for &q in &queue {
                if let Some(b) = self.body(q) {
                    if !b.dynamic {
                        candidates.push(q);
                    }
                    candidates.extend(self.static_neighbors(q, b).into_iter().map(|(n, _)| n));
                } else {
                    // Removed: re-check everything near where it was is not possible without
                    // its box, but its neighbours were queued when it changed.
                }
            }
            candidates.sort_unstable();
            candidates.dedup();
            let mut falling: Vec<(BodyId, Option<(BodyId, Vec3, NeckVerdict)>)> = Vec::new();
            // Bodies next to something that just fell are checked again, even if seen before.
            checked.clear();
            for c in candidates {
                if checked.contains(&c) {
                    continue;
                }
                let Some(body) = self.body(c) else { continue };
                if body.dynamic || self.is_foundation(body) {
                    continue;
                }
                checked.insert(c);
                let debug = std::env::var_os("MOLOZ_STRUCT").is_some();
                if !self.reaches_foundation(c, &mut faces) {
                    if debug {
                        eprintln!("settle: {} #{c} has no path to a foundation", body.name);
                    }
                    falling.push((c, None));
                    continue;
                }
                if let Some(fail) = self.overloaded(c, &mut faces) {
                    if debug {
                        eprintln!("settle: {} #{c} is overloaded", body.name);
                    }
                    falling.push((c, Some(fail)));
                }
            }
            queue.clear();
            for (id, fail) in falling {
                match fail {
                    Some((anchor, at, NeckVerdict::Bends { yield_torque, max_bend, max_force })) => {
                        self.make_dynamic(id);
                        self.hinge(id, anchor, at, yield_torque, max_bend, max_force);
                        self.post(Event::Bent { body: id });
                    }
                    Some((_, at, _)) => {
                        self.make_dynamic(id);
                        self.particles.emit(Preset::Dust, at, Vec3::Y, 10);
                        self.post(Event::Collapsed { body: id });
                    }
                    None => {
                        self.make_dynamic(id);
                        self.post(Event::Collapsed { body: id });
                    }
                }
                queue.push(id);
            }
        }
        if faces.len() > 50_000 {
            faces.clear();
        }
        self.face_cache = faces;
    }

    fn pair_faces(&self, a: BodyId, b: BodyId, cache: &mut FaceCache) -> Faces {
        let (Some(ba), Some(bb)) = (self.body(a), self.body(b)) else { return Faces::default() };
        if let Some(&(ra, rb, f)) = cache.get(&(a, b)) {
            if ra == ba.revision && rb == bb.revision {
                return f;
            }
        }
        let off = ((bb.pos - ba.pos) / self.voxel_size()).round().as_ivec3();
        let f = self.faces_between(ba, bb, off);
        cache.insert((a, b), (ba.revision, bb.revision, f));
        f
    }

    /// Breadth-first over touching static bodies, looking for a foundation. Gives up (and
    /// says yes) after many bodies, so huge connected structures stay cheap.
    fn reaches_foundation(&self, start: BodyId, cache: &mut FaceCache) -> bool {
        let mut seen = HashSet::from([start]);
        let mut frontier = vec![start];
        while let Some(id) = frontier.pop() {
            let Some(body) = self.body(id) else { continue };
            for (n, _) in self.static_neighbors(id, body) {
                if seen.contains(&n) || self.pair_faces(id, n, cache).total() == 0 {
                    continue;
                }
                let Some(nb) = self.body(n) else { continue };
                if self.is_foundation(nb) || seen.len() > 48 {
                    return true;
                }
                seen.insert(n);
                frontier.push(n);
            }
        }
        false
    }

    /// Weight on a body (its own plus whatever rests directly on it) against what its lower
    /// contacts can carry. Returns the strongest support and what happens when it fails.
    fn overloaded(&self, id: BodyId, cache: &mut FaceCache) -> Option<(BodyId, Vec3, NeckVerdict)> {
        self.overloaded_with(id, None, cache)
    }

    /// True when every static body `n` touches is `id`: it rests or hangs on `id` alone,
    /// so it cannot count as holding `id` up.
    fn depends_on(&self, n: BodyId, id: BodyId, cache: &mut FaceCache) -> bool {
        let Some(nb) = self.body(n) else { return true };
        if self.is_foundation(nb) {
            return false;
        }
        self.static_neighbors(n, nb).into_iter().all(|(m, _)| m == id || self.pair_faces(n, m, cache).total() == 0)
    }

    /// `extra` = (kg, where it presses) from dynamic things resting on the body.
    fn overloaded_with(&self, id: BodyId, extra: Option<(f32, Vec3)>, cache: &mut FaceCache) -> Option<(BodyId, Vec3, NeckVerdict)> {
        let body = self.body(id)?;
        let vs = self.voxel_size();
        let centre = self.mass_centre(body);
        let own = self.mass_of(body);
        // Weight pressing from above (things resting on it) and pulling from below (things
        // hanging from it), with the points where they act.
        let (mut on_top, mut on_top_at) = (0.0, Vec3::ZERO);
        let (mut hanging, mut hanging_at) = (0.0, Vec3::ZERO);
        if let Some((kg, at)) = extra {
            on_top += kg;
            on_top_at += at * kg;
        }
        let (mut axial_cap, mut torque_cap, mut hang_cap) = (0.0, 0.0, 0.0);
        let (mut below, mut sideways, mut braced) = (0, 0, false);
        let (mut foot_lo, mut foot_hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        let mut best: Option<(BodyId, Faces)> = None;
        let mut hang_from: Option<(BodyId, Faces)> = None;
        let (press, pull) = structural_factors(body.stats.kind);
        for (n, _) in self.static_neighbors(id, body) {
            let Some(nb) = self.body(n) else { continue };
            let f = self.pair_faces(id, n, cache);
            if f.total() == 0 {
                continue;
            }
            let nc = self.centre_of(nb);
            let strength = body.stats.strength.min(nb.stats.strength).max(0.05) * self.structural_strength;
            let area = vs * vs * strength;
            if self.depends_on(n, id, cache) {
                // It rests or hangs on us only: a load, never a support.
                let back = self.pair_faces(n, id, cache);
                let m = self.mass_of(nb);
                if back.below > 0 {
                    on_top += m;
                    on_top_at += nc * m;
                } else {
                    hanging += m;
                    hanging_at += nc * m;
                }
                continue;
            }
            if !self.is_foundation(nb) && nc.y > centre.y {
                if f.above > 0 {
                    // Separate bodies touch, they are not welded: hanging from one holds a
                    // banner or a lamp, not a ton of stone.
                    hang_cap += area * f.above as f32 * TENSION * pull * BOND;
                    if hang_from.is_none_or(|(_, hf)| f.above > hf.above) {
                        hang_from = Some((n, f));
                    }
                }
                // Something above resting on us (and on others): we carry our share.
                let back = self.pair_faces(n, id, cache);
                if back.below > 0 {
                    let supports = self
                        .static_neighbors(n, nb)
                        .into_iter()
                        .filter(|(s, _)| self.pair_faces(n, *s, cache).below > 0)
                        .count()
                        .max(1);
                    let m = self.mass_of(nb) / supports as f32;
                    // Our share presses where it touches us; held up by others too, it also
                    // braces our top so we cannot tip over on our own.
                    let at = if supports > 1 { back.centre() } else { nc };
                    on_top += m;
                    on_top_at += at * m;
                    if supports > 1 {
                        braced = true;
                    }
                }
                continue;
            }
            axial_cap += area * (f.below as f32 * COMPRESSION * press + (f.side + f.above) as f32 * TENSION * pull);
            torque_cap += area * (f.total() as f32).powf(1.5) * TORQUE * pull;
            below += f.below;
            sideways += f.side + f.above;
            if f.below > 0 {
                foot_lo = foot_lo.min(f.foot_lo);
                foot_hi = foot_hi.max(f.foot_hi);
            }
            if best.is_none_or(|(_, bf)| f.total() > bf.total()) {
                best = Some((n, f));
            }
        }
        let Some((anchor, f)) = best else {
            // Nothing below or beside: it hangs, carrying itself and what hangs from it.
            let (from, hf) = hang_from?;
            if (own + hanging) * 9.81 <= hang_cap {
                return None;
            }
            return Some((from, hf.centre(), plastic_limits(body.stats.kind, hang_cap * 0.3, hang_cap)));
        };
        let load = own + on_top + hanging;
        let com = (centre * own + on_top_at + hanging_at) / load.max(1e-6);
        let weight = load * 9.81;
        // Only resting on things (nothing beside to lean on or be bolted to): it stays up only
        // while its centre of mass is over what it stands on. Otherwise it tips over.
        if below > 0 && sideways == 0 && !braced {
            let c = Vec2::new(com.x, com.z);
            if c.cmplt(foot_lo).any() || c.cmpgt(foot_hi).any() {
                return Some((anchor, f.centre(), NeckVerdict::Snaps));
            }
        }
        // Hanging off the side, leverage matters; resting on top, it does not.
        let lever = if below > 0 { 0.0 } else { Vec3::new(com.x - f.centre().x, 0.0, com.z - f.centre().z).length() };
        if weight <= axial_cap && weight * lever <= torque_cap {
            return None;
        }
        let verdict = if below > 0 { NeckVerdict::Snaps } else { plastic_limits(body.stats.kind, torque_cap, axial_cap) };
        Some((anchor, f.centre(), verdict))
    }

    /// Checks every static body once: anything unsupported falls, anything overloaded breaks
    /// or bends. Call after building a level in structural mode; later checks happen
    /// automatically around every change.
    pub fn settle_all(&mut self) {
        let ids: Vec<BodyId> = self.bodies().filter(|(_, b)| !b.dynamic && b.phys.is_some()).map(|(id, _)| id).collect();
        self.unsettled.extend(ids);
        self.settle();
    }

    /// Number of plastic hinges currently holding bent pieces.
    pub fn hinge_count(&self) -> usize {
        self.hinges.len()
    }

    /// Turns a static body into a dynamic one that physics moves.
    pub fn make_dynamic(&mut self, id: BodyId) {
        let Some(mut body) = self.bodies_remove(id) else { return };
        if body.dynamic || body.phys.is_none() {
            self.bodies_insert(id, body);
            return;
        }
        self.static_dirty_push(self.world_box(&body));
        let old = body.phys.take().expect("checked above");
        self.physics.remove(old);
        let vs = self.voxel_size();
        body.phys = Some(self.physics.add(&body.volume, vs, body.pos, body.rot, true, body.stats.density, Self::body_surface(&body, id)));
        body.dynamic = true;
        body.moved = true;
        body.born = self.time;
        self.bodies_insert(id, body);
    }

    /// Adds empty space around a body (so dented metal has room to bulge), keeping every
    /// voxel where it is in the world.
    /// Crops a dynamic body's grid to its solid voxels when it has become mostly empty (dents
    /// grow grids, carving empties them). Keeps GPU memory, physics and shadow updates in
    /// proportion to what is actually there. Bodies with joints keep their frame.
    pub(crate) fn shrink_to_fit(&mut self, id: BodyId) {
        let Some(b) = self.body(id) else { return };
        if !b.dynamic || b.phys.is_none() || b.voxels == 0 {
            return;
        }
        let size = b.volume.size();
        if b.voxels * 3 > size.x as usize * size.y as usize * size.z as usize {
            return;
        }
        if self.joints.values().any(|j| j.a == id || j.b == Some(id)) || self.hinges.iter().any(|h| h.piece == id || h.anchor == id) {
            return;
        }
        let Some((volume, min)) = b.volume.cropped() else { return };
        if volume.size() == size {
            return;
        }
        let mut body = self.bodies_remove(id).expect("checked above");
        let vs = self.voxel_size();
        body.voxel_sum -= min.as_dvec3() * body.voxels as f64;
        body.pos += body.rot * (min.as_vec3() * vs);
        body.volume = volume;
        body.revision += 1;
        body.dirty.clear();
        body.dirty.push((IVec3::ZERO, body.volume.size().as_ivec3() - 1));
        body.moved = true;
        if let Some(old) = body.phys.take() {
            let (lin, ang) = self.physics.velocity(old);
            self.physics.remove(old);
            let h = self.physics.add(&body.volume, vs, body.pos, body.rot, true, body.stats.density, Self::body_surface(&body, id));
            self.physics.set_velocity(h, lin, ang);
            body.phys = Some(h);
        }
        self.bodies_insert(id, body);
    }

    pub(crate) fn grow_body(&mut self, id: BodyId, lo: IVec3, hi: IVec3) {
        let Some(mut body) = self.bodies_remove(id) else { return };
        let max = IVec3::splat(crate::volume::Volume::MAX_DIM as i32);
        let hi = hi.min(max - body.volume.size().as_ivec3() - lo).max(IVec3::ZERO);
        if lo == IVec3::ZERO && hi == IVec3::ZERO {
            self.bodies_insert(id, body);
            return;
        }
        let vs = self.voxel_size();
        body.volume = body.volume.padded(lo, hi);
        body.voxel_sum += lo.as_dvec3() * body.voxels as f64;
        body.pos -= body.rot * (lo.as_vec3() * vs);
        body.revision += 1;
        body.dirty.clear();
        body.dirty.push((IVec3::ZERO, body.volume.size().as_ivec3() - 1));
        body.moved = true;
        if let Some(old) = body.phys.take() {
            let vel = if body.dynamic { Some(self.physics.velocity(old)) } else { None };
            self.physics.remove(old);
            let h = self.physics.add(&body.volume, vs, body.pos, body.rot, body.dynamic, body.stats.density, Self::body_surface(&body, id));
            if let Some((l, a)) = vel {
                self.physics.set_velocity(h, l, a);
            }
            body.phys = Some(h);
        }
        if !body.dynamic {
            self.static_dirty_push(self.world_box(&body));
        }
        self.bodies_insert(id, body);
    }

    /// Pushes metal voxels inside a sphere away: along `dir`, or outwards from the centre
    /// when `dir` is zero. `depth` is how far the middle moves, in metres. Other materials
    /// are left alone. Returns how many voxels moved.
    pub fn dent(&mut self, center: Vec3, dir: Vec3, radius: f32, depth: f32) -> usize {
        let vs = self.voxel_size();
        let r = radius / vs;
        let mut moved_total = 0;
        let ids: Vec<BodyId> = self.bodies().filter(|(_, b)| b.phys.is_some()).map(|(id, _)| id).collect();
        for id in ids {
            let Some(body) = self.body(id) else { continue };
            let c = body.world_to_voxel(center, vs);
            let size = body.volume.size().as_ivec3();
            let lo = (c - r).floor().as_ivec3().max(IVec3::ZERO);
            let hi = (c + r).ceil().as_ivec3().min(size - 1);
            if lo.cmpgt(hi).any() {
                continue;
            }
            // Make room first if the bulge would leave the body's grid: voxels move at most
            // `depth`, so grow around the metal that can move, not around the whole sphere.
            let (mut mlo, mut mhi) = (IVec3::MAX, IVec3::MIN);
            for z in lo.z..=hi.z {
                for y in lo.y..=hi.y {
                    for x in lo.x..=hi.x {
                        let p = IVec3::new(x, y, z);
                        let m = body.volume.get(p);
                        if m != 0 && (p.as_vec3() + 0.5).distance(c) < r * 1.8 && self.palette.get(m).is_some_and(|mat| mat.kind() == Behavior::Metal) {
                            mlo = mlo.min(p);
                            mhi = mhi.max(p);
                        }
                    }
                }
            }
            if mlo.cmpgt(mhi).any() {
                continue;
            }
            let push = (depth / vs).ceil() as i32 + 1;
            let need_lo = (-(mlo - push)).max(IVec3::ZERO);
            let need_hi = ((mhi + push) - (size - 1)).max(IVec3::ZERO);
            if need_lo != IVec3::ZERO || need_hi != IVec3::ZERO {
                self.grow_body(id, need_lo, need_hi);
            }
            let Some(body) = self.body(id) else { continue };
            let c = body.world_to_voxel(center, vs);
            let size = body.volume.size().as_ivec3();
            let lo = (c - r).floor().as_ivec3().max(IVec3::ZERO);
            let hi = (c + r).ceil().as_ivec3().min(size - 1);
            let local_dir = body.rot.inverse() * dir.normalize_or_zero();
            let mut cand: Vec<(IVec3, u8, IVec3, f32)> = Vec::new();
            for z in lo.z..=hi.z {
                for y in lo.y..=hi.y {
                    for x in lo.x..=hi.x {
                        let p = IVec3::new(x, y, z);
                        let m = body.volume.get(p);
                        if m == 0 || self.palette.get(m).is_none_or(|mat| mat.kind() != Behavior::Metal) {
                            continue;
                        }
                        let rel = p.as_vec3() + 0.5 - c;
                        // A directed push moves whole columns along it (a sheet dents as one);
                        // a radial push falls off with plain distance.
                        let d = if local_dir == Vec3::ZERO { rel.length() } else { (rel - local_dir * rel.dot(local_dir)).length() } / r;
                        if d >= 1.0 || rel.length() > r * 1.8 {
                            continue;
                        }
                        let push_dir = if local_dir == Vec3::ZERO { rel.normalize_or(Vec3::Y) } else { local_dir };
                        let shift = (push_dir * depth / vs * (1.0 - d * d)).round().as_ivec3();
                        if shift != IVec3::ZERO {
                            cand.push((p, m, shift, rel.dot(push_dir)));
                        }
                    }
                }
            }
            if cand.is_empty() {
                continue;
            }
            // Move the voxels furthest along the push first, so they make room for the rest.
            cand.sort_by(|a, b| b.3.total_cmp(&a.3));
            let mut body = self.bodies_remove(id).expect("listed above");
            let (mut removed, mut added) = (Vec::new(), Vec::new());
            for (p, m, shift, _) in cand {
                // Slide as far as there is room, up to the full shift.
                let steps = shift.abs().max_element();
                let mut to = p;
                for k in 1..=steps {
                    let next = p + (shift.as_vec3() * k as f32 / steps as f32).round().as_ivec3();
                    if next.cmplt(IVec3::ZERO).any() || next.cmpge(size).any() || body.volume.get(next) != 0 {
                        break;
                    }
                    to = next;
                }
                if to != p {
                    body.volume.set(p, 0);
                    body.volume.set(to, m);
                    removed.push(p);
                    added.push(to);
                }
            }
            if removed.is_empty() {
                self.bodies_insert(id, body);
                continue;
            }
            moved_total += removed.len();
            body.voxel_sum += crate::world::sum_of(&added) - crate::world::sum_of(&removed);
            let (mut blo, mut bhi) = (IVec3::MAX, IVec3::MIN);
            for p in removed.iter().chain(&added) {
                blo = blo.min(*p);
                bhi = bhi.max(*p);
            }
            body.dirty.push((blo, bhi));
            body.revision += 1;
            body.moved = true;
            let mut phys = body.phys.expect("only bodies with physics are listed");
            if body.dynamic {
                self.physics.rebuild(&mut phys, &body.volume, vs, body.stats.density, Self::body_surface(&body, id));
                body.phys = Some(phys);
            } else {
                self.physics.remove_voxels(phys, &removed);
                self.physics.add_voxels(phys, &added);
                // Only the cells the moved voxels touch, not the whole (possibly huge) body.
                let (a, c) = (body.voxel_to_world(blo.as_vec3(), vs), body.voxel_to_world((bhi + 1).as_vec3(), vs));
                self.static_dirty_push((a.min(c), a.max(c)));
            }
            let dynamic = body.dynamic;
            self.bodies_insert(id, body);
            if dynamic {
                self.shrink_to_fit(id);
            }
        }
        moved_total
    }

    /// A bullet-like hit: dents metal along `dir`, breaks what `power` can break.
    pub fn impact(&mut self, point: Vec3, dir: Vec3, radius: f32, power: f32) -> CarveResult {
        self.dent(point, dir, radius * 1.6, radius * 0.9 * (power / 3.0).min(1.5));
        let mut result = self.carve_sphere(point, radius, power);
        // Weak brittle things (glass, thin plaster) shatter well beyond the hole.
        let shatter = self.carve_sphere(point, radius * 2.6, power.min(0.6));
        result.removed += shatter.removed;
        result.new_bodies.extend(shatter.new_bodies);
        result
    }

    /// An explosion: breaks a sphere, dents metal outwards in a larger one, scorches, throws
    /// loose things, and spawns fire, smoke and sparks.
    pub fn blast(&mut self, center: Vec3, radius: f32, power: f32) -> CarveResult {
        let t0 = std::time::Instant::now();
        let result = self.carve_sphere(center, radius, power);
        crate::world::trace_ms("blast: carve", t0);
        self.post(Event::Explosion { at: center, radius });
        self.shake_at(center, (radius / 1.5).min(2.0));
        self.flash_light(crate::light::Light { volumetric: 1.0, ..crate::light::Light::point(center + Vec3::Y * 0.3, "#ffb469", 60.0 * radius, 8.0 + radius * 6.0) }, 0.12);
        // Explosions can start fires on flammable things around them.
        if self.blast_ignites {
            for k in 0..6 {
                let a = k as f32 * 1.047 + self.time;
                let p = center + Vec3::new(a.cos(), 0.3 * (k as f32 - 2.5) / 2.5, a.sin()) * radius * 1.1;
                self.ignite(p);
            }
        }
        self.dent(center, Vec3::ZERO, radius * 2.0, radius * 0.22);
        self.scorch(center, radius * 1.7);
        self.explode(center, radius * 4.5, 9.0);
        let s = radius / 1.5;
        if self.in_water(center) {
            self.particles.emit_scaled(Preset::Splash, center, Vec3::Y, 120, 2.0 * s);
            self.particles.emit_scaled(Preset::Steam, center, Vec3::Y, 25, 2.0 * s);
        } else {
            self.particles.emit_scaled(Preset::Fire, center, Vec3::Y, 80, 2.4 * s);
            self.particles.emit_scaled(Preset::Sparks, center, Vec3::Y, 70, 1.3);
            self.particles.emit_scaled(Preset::Smoke, center, Vec3::Y, 35, 1.8 * s);
            self.particles.emit_scaled(Preset::Dust, center, Vec3::Y, 35, 2.2 * s);
            self.particles.emit(Preset::Embers, center, Vec3::Y, 30);
        }
        result
    }

    /// Damage from hard hits during the last step. The contact events say where bodies
    /// touched; how hard is measured by how suddenly a body's velocity changed (resting
    /// weight changes nothing, a landing changes a lot): impulse = mass × Δv.
    pub(crate) fn impacts(&mut self, dt: f32) {
        let list = self.physics.take_impacts();
        // Weight that dynamic bodies put on static structures.
        self.loads.clear();
        for imp in &list {
            let (Some(a), Some(b)) = (self.body(imp.a), self.body(imp.b)) else { continue };
            let on = match (a.dynamic, b.dynamic) {
                (true, false) => imp.b,
                (false, true) => imp.a,
                _ => continue,
            };
            let force = imp.impulse / dt.max(1e-4);
            let e = self.loads.entry(on).or_insert((0.0, Vec3::ZERO));
            e.0 += force;
            e.1 += imp.point * force;
        }
        if !self.impact_resistance.is_finite() || list.is_empty() {
            return;
        }
        let gravity = self.physics.gravity;
        let jolt = |w: &World, id: u32| -> f32 {
            let Some(b) = w.body(id).filter(|b| b.dynamic) else { return 0.0 };
            let Some(h) = b.phys else { return 0.0 };
            let dv = (w.physics.velocity(h).0 - b.prev_vel - gravity * dt).length();
            if dv < 2.0 { 0.0 } else { w.physics.mass(h) * dv }
        };
        // One hit per pair: the strongest point.
        let mut hits: HashMap<(u32, u32), (f32, Vec3, Vec3)> = HashMap::new();
        for imp in list {
            let j = jolt(self, imp.a).max(jolt(self, imp.b));
            if j <= 0.0 {
                continue;
            }
            let key = (imp.a.min(imp.b), imp.a.max(imp.b));
            let normal = if imp.a <= imp.b { imp.normal } else { -imp.normal };
            let e = hits.entry(key).or_insert((0.0, imp.point, normal));
            if j > e.0 {
                *e = (j, imp.point, normal);
            }
        }
        let mut hits: Vec<((u32, u32), (f32, Vec3, Vec3))> = hits.into_iter().collect();
        hits.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0));
        hits.truncate(6);
        if std::env::var_os("MOLOZ_IMPACTS").is_some() {
            for ((a, b), (j, p, _)) in &hits {
                eprintln!("hit {j:.0} N·s between {} and {} at {p:.2?}", *a as i64, *b as i64);
            }
        }
        for ((a, b), (impulse, point, normal)) in hits {
            let fresh = [a, b].iter().all(|id| self.body(*id).is_none_or(|bd| self.time - bd.last_hit > 0.2));
            if !fresh {
                continue;
            }
            let now = self.time;
            for id in [a, b] {
                if let Some(bd) = self.bodies_get_mut(id) {
                    bd.last_hit = now;
                }
            }
            // A wide body spreads its hit over a large area: divide by its footprint, like a pressure.
            let vs = self.voxel_size();
            let footprint = [a, b]
                .iter()
                .filter_map(|id| self.body(*id).filter(|bd| bd.dynamic))
                .map(|bd| {
                    let mut e = bd.volume.size().as_vec3().to_array();
                    e.sort_by(f32::total_cmp);
                    e[0] * e[1] * vs * vs
                })
                .fold(0.0f32, f32::max);
            let power = impulse / self.impact_resistance / (footprint * 4.0).max(1.0);
            if power >= 0.1 {
                for id in [a, b] {
                    if self.body(id).is_some_and(|bd| bd.phys.is_some()) {
                        self.post(Event::Impact { body: id, at: point, power });
                    }
                }
            }
            for (id, sign) in [(a, -1.0), (b, 1.0)] {
                let Some(bd) = self.body(id) else { continue };
                if bd.stats.kind == Behavior::Metal && power > 0.4 {
                    let depth = (0.05 * power / bd.stats.strength.max(0.1)).min(0.35);
                    self.dent(point, normal * sign, 0.2 + depth, depth);
                }
            }
            if impulse > 300.0 {
                let n = ((impulse / 500.0) as u32).clamp(2, 12);
                self.particles.emit(Preset::Dust, point, Vec3::Y, n);
            }
            if power >= 0.3 {
                // Big heavy things punch big holes, under their whole footprint: centre the
                // damage below the hitting body, on the contact plane.
                let hitter_id = [a, b].into_iter().filter(|id| self.body(*id).is_some_and(|bd| bd.dynamic)).max_by_key(|id| self.body(*id).map_or(0, |bd| bd.voxels));
                let hitter = hitter_id.and_then(|id| self.body(id));
                let (size, centre) = hitter.map_or((0.0, point), |bd| {
                    let (lo, hi) = self.world_box(bd);
                    let c = (lo + hi) * 0.5;
                    let n = normal.normalize_or(Vec3::Y);
                    (bd.volume.size().as_vec3().min_element() * vs, c - n * (c - point).dot(n))
                });
                let reach = (power / 4.0).min(1.0);
                let radius = (0.06 + impulse / 60_000.0 + size * 0.6 * reach).min(1.2);
                // The hitter breaks only if it is the weaker of the two (a bottle on stone
                // shatters, a steel block on stone does not).
                let strength = |id: u32| self.body(id).map_or(f32::INFINITY, |bd| bd.stats.strength);
                let hitter = hitter_id;
                let other = if hitter == Some(a) { b } else { a };
                let spare = hitter.filter(|&h| strength(h) >= strength(other));
                self.carve_sphere_where(centre.lerp(point, 1.0 - reach), radius, power, |id| Some(id) != spare);
            }
        }
    }

    /// Static structures carrying dynamic things (crates on a shelf, debris on a roof) are
    /// checked against that extra weight.
    pub(crate) fn check_loads(&mut self) {
        if !self.structural() {
            return;
        }
        let loads: Vec<(BodyId, (f32, Vec3))> = self.loads.iter().map(|(k, v)| (*k, *v)).collect();
        let mut cache = std::mem::take(&mut self.face_cache);
        let mut failed = Vec::new();
        for (id, (force, weighted)) in loads {
            let Some(b) = self.body(id) else { continue };
            if b.dynamic || self.is_foundation(b) || force < 1.0 {
                continue;
            }
            let extra = (force / 9.81, weighted / force);
            if let Some(fail) = self.overloaded_with(id, Some(extra), &mut cache) {
                failed.push((id, fail));
            }
        }
        self.face_cache = cache;
        for (id, (anchor, at, verdict)) in failed {
            self.make_dynamic(id);
            match verdict {
                NeckVerdict::Bends { yield_torque, max_bend, max_force } => {
                    self.hinge(id, anchor, at, yield_torque, max_bend, max_force);
                    self.post(Event::Bent { body: id });
                }
                _ => {
                    self.particles.emit(Preset::Dust, at, Vec3::Y, 10);
                    self.post(Event::Collapsed { body: id });
                }
            }
            self.unsettled.push(id);
        }
    }

    /// Keeps the number of dynamic bodies under `max_debris` by crumbling the smallest
    /// resting ones.
    pub(crate) fn limit_debris(&mut self) {
        // Bent pieces, jointed bodies (doors, ropes) and anything tagged "keep" are not debris.
        let mut hinged: HashSet<BodyId> = self.hinges.iter().map(|h| h.piece).collect();
        for info in self.joints.values() {
            hinged.insert(info.a);
            hinged.extend(info.b);
        }
        let debris: Vec<(usize, BodyId)> = self
            .bodies()
            .filter(|(id, b)| b.dynamic && b.phys.is_some() && !hinged.contains(id) && !b.tags.contains_key("keep") && self.time - b.born > 3.0)
            .map(|(id, b)| (b.voxels, id))
            .collect();
        if debris.len() <= self.max_debris {
            return;
        }
        let mut debris = debris;
        debris.sort_unstable();
        let extra = debris.len() - self.max_debris;
        let vs = self.voxel_size();
        for &(_, id) in debris.iter().take(extra) {
            if let Some(b) = self.body(id) {
                let at = b.voxel_to_world(b.volume.size().as_vec3() * 0.5, vs);
                self.particles.emit(Preset::Dust, at, Vec3::Y, 3);
            }
            self.remove_body(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::material::{Behavior, Material};
    use crate::volume::Volume;
    use crate::world::{BodyId, World};
    use glam::{IVec3, Quat, UVec3, Vec3};

    /// A world in structural mode with a foundation floor (top at y = 0) and one material.
    fn world(mat: Material) -> (World, u8) {
        let mut w = World::new(0.1, Vec3::new(-4.0, -1.0, -4.0), UVec3::new(80, 80, 80));
        w.foundation_level = 0.05;
        let floor = w.palette.add(Material::new("floor", "#777777").strong(10.0).dense(2400.0));
        let m = w.palette.add(mat);
        add(&mut w, Vec3::new(-3.0, -0.2, -3.0), IVec3::new(60, 2, 60), |v| v.fill_box(IVec3::ZERO, IVec3::new(59, 1, 59), floor));
        (w, m)
    }

    fn add(w: &mut World, pos: Vec3, size: IVec3, f: impl FnOnce(&mut Volume)) -> BodyId {
        let mut v = Volume::new(size.as_uvec3());
        f(&mut v);
        w.add_body("part", v, pos, Quat::IDENTITY, false).expect("not empty")
    }

    fn dynamic(w: &World, id: BodyId) -> bool {
        w.body(id).is_some_and(|b| b.dynamic)
    }

    #[test]
    fn floating_body_falls() {
        let (mut w, m) = world(Material::new("stone", "#888888"));
        let block = add(&mut w, Vec3::new(0.0, 1.0, 0.0), IVec3::splat(4), |v| v.fill_box(IVec3::ZERO, IVec3::splat(3), m));
        w.settle_all();
        assert!(dynamic(&w, block));
    }

    #[test]
    fn standing_body_tips_only_when_off_balance() {
        let (mut w, m) = world(Material::new("stone", "#888888"));
        // A free-standing T stays up; an L with a long heavy arm topples. Both stand on the
        // floor without being part of it (bottom below foundation_level, so mark them).
        let t = add(&mut w, Vec3::new(-2.0, 0.0, 0.0), IVec3::new(9, 12, 3), |v| {
            v.fill_box(IVec3::new(3, 0, 0), IVec3::new(5, 11, 2), m);
            v.fill_box(IVec3::new(0, 9, 0), IVec3::new(8, 11, 2), m);
        });
        let l = add(&mut w, Vec3::new(1.0, 0.0, 0.0), IVec3::new(14, 12, 3), |v| {
            v.fill_box(IVec3::new(0, 0, 0), IVec3::new(1, 11, 2), m);
            v.fill_box(IVec3::new(0, 8, 0), IVec3::new(13, 11, 2), m);
        });
        w.set_foundation(t, false);
        w.set_foundation(l, false);
        w.settle_all();
        assert!(!dynamic(&w, t), "a balanced T stays up");
        assert!(dynamic(&w, l), "an L with its weight beside its foot tips over");
    }

    /// A shelf sticking out of a wall with a heavy block on its tip.
    fn loaded_shelf(mat: Material, thick: i32) -> (World, BodyId) {
        let (mut w, m) = world(mat);
        let concrete = w.palette.add(Material::new("concrete", "#aaaaaa").strong(2.0).dense(2400.0));
        add(&mut w, Vec3::new(-1.0, 0.0, -1.0), IVec3::new(20, 40, 6), |v| v.fill_box(IVec3::ZERO, IVec3::new(19, 39, 5), concrete));
        let shelf = add(&mut w, Vec3::new(-0.3, 2.2, -0.4), IVec3::new(6, thick, 30), |v| v.fill_box(IVec3::ZERO, IVec3::new(5, thick - 1, 29), m));
        add(&mut w, Vec3::new(-0.6, 2.2 + thick as f32 * 0.1, 1.4), IVec3::splat(12), |v| v.fill_box(IVec3::ZERO, IVec3::splat(11), concrete));
        w.settle_all();
        (w, shelf)
    }

    #[test]
    fn steel_bends_and_wood_snaps_under_load() {
        // Both give way; steel then hangs bent on its hinge, wood bends a little and breaks.
        let steel = Material::new("steel", "#8d959c").metal(1.0).strong(3.0).dense(7800.0);
        let wood = Material::new("wood", "#a9743f").strong(1.2).dense(600.0).behave(Behavior::Wood);
        for (mat, hinges_after) in [(steel, 1), (wood, 0)] {
            let name = mat.name.clone();
            let (mut w, shelf) = loaded_shelf(mat, 1);
            assert!(dynamic(&w, shelf), "the {name} shelf gives way");
            assert_eq!(w.hinge_count(), 1, "the {name} shelf starts bending");
            for _ in 0..240 {
                w.step(1.0 / 60.0);
            }
            assert_eq!(w.hinge_count(), hinges_after, "{name} after 4 s");
        }
    }
}
