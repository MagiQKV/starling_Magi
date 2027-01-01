"""Exercise Entity motion delivery through the live multiplayer handler."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from tests.rust_items import rust_fn
from tools.ci import rust_tests

ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless(shutil.which("rustc"), "requires Rust")
class RemoteMotionTests(unittest.TestCase):
    def test_mob_velocity_reaches_squid_animation(self):
        source = (ROOT / "crates/sunrise-client-gameplay/src/game/network/remote/motion_client.rs").read_text(encoding="utf-8")
        code = rust_tests.blank(source)
        start = code.index("fn remote_motion(")
        opening = code.index("{", start)
        method_source = source[start:rust_tests.matching_brace(code, opening)]
        motion_start = code.index("struct Motion {")
        motion_struct = "#[derive(Default)]\n" + source[motion_start:rust_tests.matching_brace(code, code.index("{", motion_start))]
        family_source = (ROOT / "crates/sunrise-sim/src/store/family.rs").read_text(encoding="utf-8")
        family_code = rust_tests.blank(family_source)
        family_start = family_code.index("pub enum Family {")
        family_enum = "#[derive(Clone, Copy, PartialEq)]\n" + family_source[family_start:rust_tests.matching_brace(family_code, family_code.index("{", family_start))]
        column_source = (ROOT / "crates/sunrise-client-gameplay/src/game/network/replicas.rs").read_text(encoding="utf-8")
        column_code = rust_tests.blank(column_source)
        column_start = column_code.index("pub enum ReplicaColumn {")
        column_enum = "#[derive(Clone, Copy)]\n" + column_source[column_start:rust_tests.matching_brace(column_code, column_code.index("{", column_start))]
        fixture = r'''
#![allow(dead_code)]
use std::collections::HashMap;
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Vec3(f64, f64, f64);
impl Vec3 {
    fn new(x: f64, y: f64, z: f64) -> Self { Self(x,y,z) }
    fn length_squared(self) -> f64 { self.0 * self.0 + self.1 * self.1 + self.2 * self.2 }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct EntityKey(u32);
#[derive(Default)]
struct ArrowState { in_ground: bool, life: i32 }
#[derive(Default)]
struct Plain;
#[derive(Default)]
struct Projectile { arrow: Option<ArrowState>, stuck: bool }
#[derive(Default)]
struct Trident { in_ground: bool, life: i32 }
struct Store<T>(Vec<(EntityKey, T)>);
impl<T> Default for Store<T> { fn default() -> Self { Self(Vec::new()) } }
impl<T> Store<T> {
    fn insert(&mut self, key: EntityKey, body: T) { self.0.push((key, body)); }
    fn contains(&self, key: EntityKey) -> bool { self.0.iter().any(|(k, _)| *k == key) }
    fn get(&self, key: EntityKey) -> Option<&T> { self.0.iter().find(|(k, _)| *k == key).map(|(_, b)| b) }
    fn get_mut(&mut self, key: EntityKey) -> Option<&mut T> { self.0.iter_mut().find(|(k, _)| *k == key).map(|(_, b)| b) }
}
#[derive(Default)]
struct Bodies {
    mobs: Store<Plain>, items: Store<Plain>, falling: Store<Plain>, tnts: Store<Plain>, orbs: Store<Plain>,
    projectiles: Store<Projectile>, tridents: Store<Trident>, rockets: Store<Plain>, carts: Store<Plain>, boats: Store<Plain>,
    eyes: Store<Plain>,
}
#[derive(Default)]
struct End;
impl End { fn remote_eye_motion(&mut self, _id: u32, _v: [f64; 3]) {} }
#[derive(Default)]
struct CommonLevel { bodies: Bodies }
#[derive(Default)]
pub struct CommonTurn { lv: Box<CommonLevel> }
#[derive(Default)]
pub struct ClientTurn { common: CommonTurn }
mod game { pub use super::ClientTurn; }
#[derive(Default)]
struct CommonGame { end: End }
// Every wire id names a replica whose key is the id itself; 999 has a key but no body.
FAMILY_ENUM
COLUMN_ENUM
#[derive(Default)]
struct Replicas;
impl Replicas {
    fn key_by_wire_i32(&self, wire: i32) -> Option<EntityKey> { (wire != 0).then_some(EntityKey(wire as u32)) }
    fn column_of(&self, key: EntityKey) -> Option<ReplicaColumn> {
        let family = match key.0 {
            42 => Family::Mob,
            43 => Family::Item,
            44 => Family::Cart,
            45 => Family::Trident,
            46 => Family::Projectile,
            47 => Family::Boat,
            _ => return None,
        };
        Some(ReplicaColumn::Body(family))
    }
}
#[derive(Clone, Copy)]
struct ClientOccupant(EntityKey);
#[derive(Default)]
struct ReplicaStore { velocities: HashMap<EntityKey, Vec3> }
struct Edit<'a>(&'a mut ReplicaStore);
struct Live<'a>(&'a mut ReplicaStore, EntityKey);
impl ReplicaStore { fn edit(&mut self) -> Edit<'_> { Edit(self) } }
impl<'a> Edit<'a> {
    fn set_position(&mut self, _: ClientOccupant, _: Vec3) { unreachable!("motion alone moves nothing") }
    fn turn_view(&mut self, key: EntityKey) -> Option<(Live<'_>, ())> { Some((Live(self.0, key), ())) }
    fn commit(self) {}
}
impl Live<'_> {
    fn set_rotation(&mut self, _: f32, _: f32) { unreachable!("motion alone turns nothing") }
    fn set_velocity(&mut self, v: Vec3) { self.0.velocities.insert(self.1, v); }
    fn set_on_ground(&mut self, _: bool) { unreachable!("motion alone grounds nothing") }
}
#[derive(Default)]
struct ClientState { replicas: Replicas, replica_store: ReplicaStore }
#[derive(Default)]
struct ClientGame { common: CommonGame, client: ClientState }
MOTION_STRUCT
impl ClientGame {
WRITE_MOTION
fn remote_dragon_motion(&mut self, _lp: &mut ClientTurn, _id: i32, _velocity: [f64; 3]) {}
fn remote_hook_motion(&mut self, _lp: &mut ClientTurn, _id: u32, _v: Vec3) -> bool { false }
METHOD
fn velocity(&self, id: u32) -> Vec3 { self.client.replica_store.velocities.get(&EntityKey(id)).copied().unwrap_or_default() }
}
fn main() {
    let mut game = ClientGame::default();
    let mut lp = ClientTurn::default();
    let bodies = &mut lp.common.lv.bodies;
    bodies.mobs.insert(EntityKey(42), Plain);
    bodies.items.insert(EntityKey(43), Plain);
    // AddEntity initial motion and subsequent SetEntityMotion share this handler.
    for motion in [[0.12, -0.04, 0.08], [-0.05, 0.03, 0.2], [0.0; 3]] {
        game.remote_motion(&mut lp, 42, motion);
        assert_eq!(game.velocity(42), Vec3::new(motion[0], motion[1], motion[2]));
        assert_eq!(game.velocity(43), Vec3::default());
    }
    game.remote_motion(&mut lp, 43, [0.1, 0.2, 0.3]);
    assert_eq!(game.velocity(43), Vec3::new(0.1, 0.2, 0.3));
    lp.common.lv.bodies.carts.insert(EntityKey(44), Plain);
    game.remote_motion(&mut lp, 44, [-0.7, 0.25, 1.5]);
    assert_eq!(game.velocity(44), Vec3::new(-0.7, 0.25, 1.5));
    // Entity.lerpMotion on a boat, the one its own player drives included.
    lp.common.lv.bodies.boats.insert(EntityKey(47), Plain);
    game.remote_motion(&mut lp, 47, [0.0; 3]);
    game.remote_motion(&mut lp, 47, [0.3, -0.1, 0.2]);
    assert_eq!(game.velocity(47), Vec3::new(0.3, -0.1, 0.2));
    game.remote_motion(&mut lp, 999, [1.0; 3]); // Untracked entity is harmless.
    assert_eq!(game.velocity(999), Vec3::default());
    // AbstractArrow.lerpMotion: life restarts on any motion; only a non-zero
    // motion takes a stuck arrow or trident out of its block.
    lp.common.lv.bodies.projectiles.insert(EntityKey(46), Projectile {
        stuck: true, arrow: Some(ArrowState { in_ground: true, life: 600 }),
    });
    game.remote_motion(&mut lp, 46, [0.0; 3]);
    let a = lp.common.lv.bodies.projectiles.get(EntityKey(46)).unwrap();
    assert!(a.stuck && a.arrow.as_ref().unwrap().in_ground);
    assert_eq!(a.arrow.as_ref().unwrap().life, 0);
    lp.common.lv.bodies.projectiles.get_mut(EntityKey(46)).unwrap().arrow.as_mut().unwrap().life = 600;
    game.remote_motion(&mut lp, 46, [0.0, 0.5, 0.0]);
    let a = lp.common.lv.bodies.projectiles.get(EntityKey(46)).unwrap();
    assert!(!a.stuck && !a.arrow.as_ref().unwrap().in_ground);
    assert_eq!(a.arrow.as_ref().unwrap().life, 0);
    lp.common.lv.bodies.tridents.insert(EntityKey(45), Trident { in_ground: true, life: 30 });
    game.remote_motion(&mut lp, 45, [0.0; 3]);
    let t = lp.common.lv.bodies.tridents.get(EntityKey(45)).unwrap();
    assert!(t.in_ground);
    assert_eq!(t.life, 0);
    lp.common.lv.bodies.tridents.get_mut(EntityKey(45)).unwrap().life = 30;
    game.remote_motion(&mut lp, 45, [0.1, 0.0, 0.0]);
    let t = lp.common.lv.bodies.tridents.get(EntityKey(45)).unwrap();
    assert!(!t.in_ground);
    assert_eq!(t.life, 0);
}
'''.replace("METHOD", method_source).replace("MOTION_STRUCT", motion_struct).replace("FAMILY_ENUM", family_enum).replace("COLUMN_ENUM", column_enum).replace("WRITE_MOTION", rust_fn("write_replica_motion", owner="sunrise-client-gameplay"))
        with tempfile.TemporaryDirectory(prefix="remote-motion-") as directory:
            path = Path(directory)
            (path / "main.rs").write_text(fixture)
            compile_result = subprocess.run(
                ["rustc", "--edition=2024", str(path / "main.rs"), "-o", str(path / "probe")],
                capture_output=True, text=True)
            self.assertEqual(compile_result.returncode, 0, compile_result.stderr)
            result = subprocess.run([str(path / "probe")], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
