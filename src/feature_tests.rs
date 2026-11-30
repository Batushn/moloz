//! Behaviour tests for the gameplay APIs: queries, joints, ropes, triggers, fire, holes,
//! paint, voxel editing and path finding. CPU only (no GPU needed).

use crate::events::Event;
use crate::joints::RopeSpec;
use crate::material::{Behavior, Material};
use crate::nav::PathOptions;
use crate::physics::{JointKind, JointSpec};
use crate::query::Query;
use crate::trigger::Trigger;
use crate::volume::Volume;
use crate::world::{BodyId, World};
use glam::{IVec3, Quat, UVec3, Vec3};

struct Mats {
    stone: u8,
    wood: u8,
    steel: u8,
}

/// A 6 m square stone floor (top at y = 0) in a world with a 12 m occupancy grid.
fn world() -> (World, Mats) {
    let mut w = World::new(0.1, Vec3::new(-6.0, -1.0, -6.0), UVec3::new(120, 60, 120));
    let stone = w.palette.add(Material::new("stone", "#888888").strong(2.0).dense(2400.0));
    let wood = w.palette.add(Material::new("wood", "#a0703a").strong(1.0).dense(600.0).behave(Behavior::Wood));
    let steel = w.palette.add(Material::new("steel", "#a0a4a8").metal(1.0).strong(4.0).dense(7800.0));
    add(&mut w, Vec3::new(-3.0, -0.2, -3.0), IVec3::new(60, 2, 60), false, |v| v.fill_box(IVec3::ZERO, IVec3::new(59, 1, 59), stone));
    (w, Mats { stone, wood, steel })
}

fn add(w: &mut World, pos: Vec3, size: IVec3, dynamic: bool, f: impl FnOnce(&mut Volume)) -> BodyId {
    let mut v = Volume::new(size.as_uvec3());
    f(&mut v);
    w.add_body("part", v, pos, Quat::IDENTITY, dynamic).expect("not empty")
}

fn cube(w: &mut World, pos: Vec3, n: i32, m: u8, dynamic: bool) -> BodyId {
    add(w, pos, IVec3::splat(n), dynamic, |v| v.fill_box(IVec3::ZERO, IVec3::splat(n - 1), m))
}

fn run(w: &mut World, seconds: f32) {
    for _ in 0..(seconds * 60.0) as usize {
        w.step(1.0 / 60.0);
    }
}

#[test]
fn tags_and_filtered_queries() {
    let (mut w, m) = world();
    let a = cube(&mut w, Vec3::new(0.0, 0.0, -1.0), 4, m.wood, true);
    let b = cube(&mut w, Vec3::new(0.0, 0.0, -2.0), 4, m.steel, true);
    w.set_tag(b, "target", "30");
    assert_eq!(w.tagged("target"), vec![b]);
    assert_eq!(w.tag(b, "target"), Some("30"));
    let eye = Vec3::new(0.2, 0.2, 2.0);
    // The first thing along -Z is `a`; requiring the tag skips it, rejecting `b` too finds nothing behind.
    assert_eq!(w.raycast_with(eye, Vec3::NEG_Z, 10.0, &Query::new().only_dynamic()).map(|h| h.body), Some(a));
    assert_eq!(w.raycast_with(eye, Vec3::NEG_Z, 10.0, &Query::new().require("target")).map(|h| h.body), Some(b));
    assert!(w.raycast_with(eye, Vec3::NEG_Z, 10.0, &Query::new().only_dynamic().reject(a).reject(b)).is_none());
    w.step(1.0 / 60.0); // physics queries see bodies after a step
    let near = w.bodies_in_sphere(Vec3::new(0.2, 0.2, -0.8), 0.5, &Query::new().only_dynamic());
    assert_eq!(near, vec![a]);
    let hit = w.spherecast(eye, Vec3::NEG_Z, 10.0, 0.1, &Query::new().only_dynamic()).expect("hits a");
    assert_eq!(hit.body, a);
    assert!((hit.distance - 2.4).abs() < 0.15, "travelled {}", hit.distance);
    let (id, p) = w.closest_point(Vec3::new(0.2, 1.5, -0.8), 2.0, &Query::new().only_dynamic()).expect("near a");
    assert_eq!(id, a);
    assert!((p.y - 0.4).abs() < 0.05);
    assert_eq!(w.material_at(Vec3::new(0.15, 0.15, -1.85)).map(|x| x.1), Some(m.steel));
}

#[test]
fn hinge_respects_limits_and_motor() {
    let (mut w, m) = world();
    let post = add(&mut w, Vec3::new(0.0, 0.0, 0.0), IVec3::new(2, 20, 2), false, |v| v.fill_box(IVec3::ZERO, IVec3::new(1, 19, 1), m.stone));
    let door = add(&mut w, Vec3::new(0.2, 0.2, 0.0), IVec3::new(10, 16, 1), true, |v| v.fill_box(IVec3::ZERO, IVec3::new(9, 15, 0), m.wood));
    let j = w.add_joint(door, Some(post), JointSpec::new(JointKind::Hinge, Vec3::new(0.2, 1.0, 0.05)).axis(Vec3::Y).limits(0.0, 1.2)).expect("joint");
    w.set_joint_motor(j, 2.0, 500.0);
    run(&mut w, 2.0);
    let a = w.joint_movement(j);
    assert!((a - 1.2).abs() < 0.1, "door opened to its limit, got {a}");
    w.set_joint_motor(j, -2.0, 500.0);
    run(&mut w, 2.0);
    assert!(w.joint_movement(j).abs() < 0.1, "door closed again, got {}", w.joint_movement(j));
    assert!(w.body(door).unwrap().pos.y > 0.15, "the door hangs on its hinge");
}

#[test]
fn joint_breaks_under_load_and_rope_holds() {
    let (mut w, m) = world();
    // A 4 t steel block on a weak joint to the world: breaks and falls.
    let heavy = cube(&mut w, Vec3::new(-1.0, 2.0, 0.0), 8, m.steel, true);
    let j = w.add_joint(heavy, None, JointSpec::new(JointKind::Ball, Vec3::new(-0.6, 2.8, 0.4))).unwrap();
    w.set_joint_break_force(j, 1000.0);
    // A small block on a rope from a fixed point.
    let rope_mat = w.palette.add(Material::new("rope", "#806040").dense(1200.0));
    let lamp = cube(&mut w, Vec3::new(1.4, 1.0, 0.0), 2, m.stone, true);
    let r = w.add_rope(None, Vec3::new(1.5, 2.5, 0.1), Some(lamp), Vec3::new(1.5, 1.2, 0.1), RopeSpec::new(rope_mat)).unwrap();
    run(&mut w, 3.0);
    assert!(!w.joint_exists(j), "the weak joint broke");
    assert!(w.take_events().iter().any(|e| *e == Event::JointBroke { joint: j }));
    assert!(w.body(heavy).unwrap().pos.y < 0.5, "the heavy block fell");
    let y = w.body(lamp).unwrap().pos.y;
    assert!(y > 0.6, "the lamp still hangs on its rope (y {y})");
    assert!(w.rope_intact(r));
    assert!(w.rope_points(r).len() >= 3);
    // Cut it: the lamp falls.
    let mid = w.rope_points(r)[2];
    w.break_rope(r, mid);
    run(&mut w, 2.0);
    assert!(w.body(lamp).unwrap().pos.y < 0.1, "cut rope drops the lamp");
}

#[test]
fn trigger_reports_enter() {
    let (mut w, m) = world();
    let t = w.add_trigger(Trigger::boxed("pit", Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 0.6, 0.5)));
    let rock = cube(&mut w, Vec3::new(-0.15, 2.0, -0.15), 3, m.stone, true);
    assert!(!w.body_in_trigger(t, rock));
    run(&mut w, 2.0);
    assert!(w.body_in_trigger(t, rock));
    assert!(!w.trigger_empty(t));
    assert!(w.take_events().iter().any(|e| *e == Event::TriggerEnter { trigger: t, body: rock }));
    assert!(w.point_in_trigger(t, Vec3::new(0.0, 0.3, 0.0)));
    assert!(w.trigger(t).unwrap().distance(Vec3::new(0.0, 2.0, 0.0)) > 1.3);
}

#[test]
fn fire_spreads_on_wood_not_stone() {
    let (mut w, m) = world();
    let plank = add(&mut w, Vec3::new(-1.0, 0.0, 0.0), IVec3::new(20, 2, 4), false, |v| v.fill_box(IVec3::ZERO, IVec3::new(19, 1, 3), m.wood));
    let slab = cube(&mut w, Vec3::new(1.5, 0.0, 0.0), 4, m.stone, false);
    assert!(!w.ignite(Vec3::new(1.7, 0.4, 0.2)), "stone does not burn");
    assert!(w.ignite(Vec3::new(-0.95, 0.2, 0.2)));
    let before = w.voxel_count(plank);
    run(&mut w, 12.0);
    assert!(w.fire_count() > 3, "fire spread: {} burning", w.fire_count());
    run(&mut w, 25.0);
    assert!(w.voxel_count(plank) < before, "wood burnt away");
    assert_eq!(w.damage(slab), 0.0);
    let n = w.fire_count();
    assert_eq!(w.extinguish(Vec3::splat(-5.0), Vec3::splat(5.0)), n);
    assert_eq!(w.fire_count(), 0);
}

#[test]
fn holes_reach_by_hardness_and_paint_recolours() {
    let (mut w, m) = world();
    let wall = add(&mut w, Vec3::new(-1.0, 0.0, 0.0), IVec3::new(30, 10, 3), false, |v| {
        v.fill_box(IVec3::ZERO, IVec3::new(9, 9, 2), m.wood);
        v.fill_box(IVec3::new(10, 0, 0), IVec3::new(19, 9, 2), m.stone);
        v.fill_box(IVec3::new(20, 0, 0), IVec3::new(29, 9, 2), m.steel);
    });
    let count = |w: &World, x0: i32| {
        let b = w.body(wall).unwrap();
        (x0..x0 + 10).flat_map(|x| (0..10).flat_map(move |y| (0..3).map(move |z| IVec3::new(x, y, z)))).filter(|p| b.volume.get(*p) != 0).count()
    };
    for x in [-0.5, 0.5, 1.5] {
        w.make_hole(Vec3::new(x, 0.5, 0.15), 0.35, 0.2, 0.0);
    }
    let (wood, stone, steel) = (300 - count(&w, 0), 300 - count(&w, 10), 300 - count(&w, 20));
    assert!(wood > stone && stone > 0 && steel == 0, "removed wood {wood}, stone {stone}, steel {steel}");
    let n = w.paint(Vec3::new(1.5, 0.5, 0.0), 0.3, "#ff0000", 1.0, 1.0);
    assert!(n > 5);
    let b = w.body(wall).unwrap();
    let painted = w.palette.get(b.volume.get(IVec3::new(25, 2, 0))).unwrap();
    assert_eq!(painted.rgb8(), [0xff, 0x00, 0x00]);
    assert_eq!(painted.strength, 4.0, "paint keeps the material");
}

#[test]
fn set_voxels_builds_with_collision() {
    let (mut w, m) = world();
    let shelf = add(&mut w, Vec3::new(0.0, 1.0, 0.0), IVec3::new(4, 1, 4), false, |v| v.set(IVec3::ZERO, m.stone));
    let list: Vec<(IVec3, u8)> = (0..6).flat_map(|x| (0..6).map(move |z| (IVec3::new(x, 0, z), m.stone))).collect();
    w.set_voxels(shelf, &list);
    assert_eq!(w.voxel_count(shelf), 36);
    assert_eq!(w.body(shelf).unwrap().volume.size(), UVec3::new(6, 1, 6), "grew to fit");
    let ball = cube(&mut w, Vec3::new(0.2, 1.6, 0.2), 2, m.stone, true);
    run(&mut w, 1.5);
    assert!(w.body(ball).unwrap().pos.y > 1.05, "rests on the new voxels");
}

#[test]
fn paths_go_around_walls() {
    let (mut w, m) = world();
    // A wall across x = 0 from z = -3 to z = 2, leaving a gap at z 2..3.
    add(&mut w, Vec3::new(-0.1, 0.0, -3.0), IVec3::new(2, 25, 50), false, |v| v.fill_box(IVec3::ZERO, IVec3::new(1, 24, 49), m.stone));
    w.refresh_occupancy();
    let path = w.find_path(Vec3::new(-2.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0), &PathOptions::walker()).expect("can stand");
    assert!(path.reached, "found a way round: {:?} len {}", path.points, path.points.len());
    assert!(path.points.iter().any(|p| p.z > 2.0), "through the gap: {:?}", path.points);
    // Shortest way: to the gap at z ≈ 2.3 and back, 2 × √(2² + 2.3²) ≈ 6.1 m.
    assert!(path.length > 5.9 && path.length < 8.0, "length {}", path.length);
    // Close the gap: no way through.
    add(&mut w, Vec3::new(-0.1, 0.0, 2.0), IVec3::new(2, 25, 10), false, |v| v.fill_box(IVec3::ZERO, IVec3::new(1, 24, 9), m.stone));
    w.refresh_occupancy();
    let blocked = w.find_path(Vec3::new(-2.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0), &PathOptions { max_nodes: 5000, ..PathOptions::walker() }).unwrap();
    assert!(!blocked.reached);
}

#[test]
fn voxel_sum_stays_exact_through_edits() {
    let (mut w, m) = world();
    let wall = add(&mut w, Vec3::new(-1.0, 0.0, 0.0), IVec3::new(30, 20, 3), false, |v| {
        v.fill_box(IVec3::ZERO, IVec3::new(29, 19, 2), m.stone);
        v.fill_box(IVec3::new(10, 0, 0), IVec3::new(19, 19, 2), m.steel);
    });
    w.carve_sphere(Vec3::new(-0.5, 1.0, 0.1), 0.4, 10.0);
    w.dent(Vec3::new(0.5, 1.0, 0.0), Vec3::Z, 0.3, 0.2);
    w.set_voxels(wall, &[(IVec3::new(-2, 0, 0), m.stone), (IVec3::new(5, 5, 1), 0)]);
    w.make_hole(Vec3::new(1.5, 0.5, 0.1), 0.3, 0.3, 0.0);
    let b = w.body(wall).unwrap();
    assert_eq!(b.voxels, b.volume.count());
    let exact = crate::world::voxel_sum(&b.volume);
    assert!((b.voxel_sum - exact).length() < 1e-6, "{} vs {}", b.voxel_sum, exact);
}


#[test]
fn occupancy_keeps_materials_and_finds_roofs() {
    let (mut w, m) = world();
    // A roof 2 m up over x, z in [0, 1).
    add(&mut w, Vec3::new(0.0, 2.0, 0.0), IVec3::new(10, 1, 10), false, |v| v.fill_box(IVec3::ZERO, IVec3::new(9, 0, 9), m.wood));
    w.refresh_occupancy();
    assert_eq!(w.occupancy.material_at(Vec3::new(0.5, 2.05, 0.5)), m.wood);
    assert_eq!(w.occupancy.material_at(Vec3::new(2.0, -0.1, 2.0)), m.stone);
    let under_roof = w.occupancy.top_below(0.5, 0.5, 5.0).unwrap();
    assert!((under_roof - 2.1).abs() < 1e-3, "roof top {under_roof}");
    let open = w.rain_lands_at(2.0, 2.0, 5.0).unwrap();
    assert!(open.abs() < 1e-3, "floor top {open}");
    assert!(w.occupancy.top_below(0.5, 0.5, 1.0).unwrap().abs() < 1e-3, "below the roof: the floor");
}

#[test]
fn weather_blends_wets_and_strikes() {
    use crate::weather::Weather;
    let (mut w, _) = world();
    w.set_weather(Weather::storm(), 10.0);
    for _ in 0..300 {
        w.update_weather(1.0 / 60.0, Vec3::ZERO);
    }
    assert!(w.weather.rain > 0.3 && w.weather.rain < 0.8, "half way: {}", w.weather.rain);
    for _ in 0..(60 * 60) {
        w.update_weather(1.0 / 60.0, Vec3::ZERO);
    }
    assert_eq!(w.weather, Weather::storm());
    assert!(w.weather_target().is_none());
    assert!(w.wetness() > 0.9, "wet after a minute of storm: {}", w.wetness());
    assert_eq!(w.particles.wind, Vec3::from(Weather::storm().wind));
    assert!(w.cloud_offset().length() > 100.0, "clouds drift");
    assert!(w.take_events().iter().any(|e| matches!(e, Event::Lightning { distance, .. } if *distance >= 300.0)), "lightning in a minute of storm");
    // Clear skies: things dry, the wind is handed back.
    w.set_weather(Weather::clear(), 0.0);
    for _ in 0..(60 * 60) {
        w.update_weather(1.0 / 60.0, Vec3::ZERO);
    }
    assert!(w.wetness() < 0.7, "drying: {}", w.wetness());
    assert_eq!(w.particles.wind, Vec3::ZERO);
}
