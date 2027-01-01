"""A rocket boosting a server client's own player, run through the live methods.

Vanilla reference: FireworkRocketEntity.tick after the player's tick in ClientLevel.tickEntities;
Entity.getHandHoldingItemAngle.
"""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from tests.rust_items import rust_fn


@unittest.skipUnless(shutil.which("rustc"), "requires Rust")
class RemoteOwnRocketTests(unittest.TestCase):
    def test_the_spark_follows_the_moved_player_at_the_rocket_hand(self):
        methods = "\n".join([
            rust_fn("rocket_hand_angle", owner="sunrise-gameplay-common"),
            rust_fn("follow_own_player", owner="sunrise-gameplay-common"),
            rust_fn("rocket_spark", owner="sunrise-client-gameplay"),
            rust_fn("remote_player_id", owner="sunrise-client-gameplay"),
            rust_fn("begin_replica_tick", owner="sunrise-client-gameplay"),
            rust_fn("begin_ticks", owner="sunrise-client-gameplay"),
            rust_fn("commit_flights", owner="sunrise-client-gameplay"),
            rust_fn("tick_own_rockets", owner="sunrise-client-gameplay"),
        ])
        fixture = r'''
#![allow(dead_code)]
use std::collections::HashMap;
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Vec3 { x: f64, y: f64, z: f64 }
impl Vec3 {
    fn new(x: f64, y: f64, z: f64) -> Self { Self { x, y, z } }
    fn add_vector(self, o: Vec3) -> Self { Self::new(self.x + o.x, self.y + o.y, self.z + o.z) }
    fn components(self) -> [f64; 3] { [self.x, self.y, self.z] }
}
// Entity.calculateViewVector(pitch, yaw).
fn view_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    let (p, y) = (f64::from(pitch).to_radians(), f64::from(-yaw).to_radians());
    [y.sin() * p.cos(), -p.sin(), y.cos() * p.cos()]
}
mod sunrise_world {
    pub mod view_direction {
        pub fn view_vector(pitch: f32, yaw: f32) -> crate::Vec3 {
            let [x, y, z] = crate::view_vector(yaw, pitch);
            crate::Vec3::new(x, y, z)
        }
    }
}
struct ItemStack { item: String }
struct Remote { entity_id: i32 }
mod sunrise_core {
    pub mod random {
        // Gaussians in turn from a list.
        pub struct LevelRandom(pub Vec<f64>);
        impl LevelRandom {
            pub fn next_gaussian(&mut self) -> f64 { self.0.remove(0) }
        }
    }
}
struct RandomOwner(sunrise_core::random::LevelRandom);
impl RandomOwner { fn get_mut(&mut self) -> &mut sunrise_core::random::LevelRandom { &mut self.0 } }
struct World { random: RandomOwner }
enum ParticleType { Firework }
struct ParticleOptions;
impl ParticleOptions { fn simple(_: ParticleType) -> Self { Self } }
#[derive(Default)]
struct Particles { added: Vec<([f64; 3], [f64; 3])> }
impl Particles {
    fn add(&mut self, _: &ParticleOptions, at: [f64; 3], v: [f64; 3]) { self.added.push((at, v)); }
}
struct Clock { runs: bool }
impl Clock {
    fn runs_normally(&self) -> bool { self.runs }
    fn world_runs(&mut self) -> bool { panic!("TickRateManager.tick a second time in one client tick") }
}
struct Settings { main_hand_left: bool }
struct ClientState { remote: Option<Remote>, settings: Settings, particles: (Particles,), replicas: Replicas, replica_store: ReplicaStore }
mod game {
    pub use super::ClientTurn;
    pub struct Side;
    impl Side {
        pub fn main_hand_left(side: &crate::ClientState) -> bool { side.settings.main_hand_left }
    }
}
struct Player { position: Vec3, velocity: Vec3, fall_flying: bool }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct EntityKey(u32);
#[derive(Clone, Copy)]
struct EntityId(u32);
impl EntityId { fn get(self) -> u32 { self.0 } }
#[derive(Clone, Copy)]
struct ClientOccupant(EntityKey);
#[derive(Clone, Copy, Default)]
struct EntityBase { position: Vec3, velocity: Vec3, yaw: f32, pitch: f32, fire_ticks: i32 }
impl EntityBase { fn position(&self) -> Vec3 { self.position } }
#[derive(Clone, Copy, Default)]
struct LivePose { old_pos: Vec3, old_yaw: f32, old_pitch: f32 }
#[derive(Default)]
struct Replicas { wires: HashMap<EntityKey, u32>, poses: HashMap<EntityKey, LivePose> }
impl Replicas {
    fn wire_of_key(&self, key: EntityKey) -> Option<EntityId> { self.wires.get(&key).copied().map(EntityId) }
    fn live_pose_mut(&mut self, key: EntityKey) -> Option<&mut LivePose> { self.poses.get_mut(&key) }
    fn set_live_pose(&mut self, key: EntityKey, pose: LivePose) { self.poses.insert(key, pose); }
}
#[derive(Default)]
struct ReplicaStore { bases: HashMap<EntityKey, EntityBase> }
struct StoreView<'a>(&'a ReplicaStore);
impl<'a> StoreView<'a> { fn base(&self, key: EntityKey) -> Option<&'a EntityBase> { self.0.bases.get(&key) } }
struct StoreEdit<'a>(&'a mut ReplicaStore);
struct Actor<'a>(&'a mut EntityBase);
impl ReplicaStore {
    fn base(&self, key: EntityKey) -> Option<&EntityBase> { self.bases.get(&key) }
    fn view(&self) -> StoreView<'_> { StoreView(self) }
    fn edit(&mut self) -> StoreEdit<'_> { StoreEdit(self) }
}
impl StoreEdit<'_> {
    fn set_position(&mut self, at: ClientOccupant, to: Vec3) -> bool {
        self.0.bases.get_mut(&at.0).map(|b| b.position = to).is_some()
    }
    fn turn_view(&mut self, key: EntityKey) -> Option<(Actor<'_>, ())> { self.0.bases.get_mut(&key).map(|b| (Actor(b), ())) }
}
impl Actor<'_> {
    fn set_velocity(&mut self, v: Vec3) { self.0.velocity = v; }
    fn set_rotation(&mut self, yaw: f32, pitch: f32) { (self.0.yaw, self.0.pitch) = (yaw, pitch); }
    fn set_fire_ticks(&mut self, ticks: i32) { self.0.fire_ticks = ticks; }
}
#[derive(Clone, Copy)]
struct Pose { id: u32, at: Vec3, vel: Vec3 }
struct Flight { key: EntityKey, id: u32, at: Vec3, vel: Vec3, rotation: Option<[f32; 2]>, live: Option<LivePose>, fire_ticks: Option<i32> }
#[derive(Default)]
struct Rocket { attached_to: Option<u32> }
struct Rockets(Vec<(EntityKey, Rocket)>);
impl Rockets {
    fn iter(&self) -> impl Iterator<Item = (EntityKey, &Rocket)> { self.0.iter().map(|(k, r)| (*k, r)) }
}
struct Bodies { rockets: Rockets }
struct CommonLevel { bodies: Bodies, world: World }
struct CommonPlayer {
    player: Option<Player>,
    hotbar: Option<ItemStack>, offhand: Option<ItemStack>, selected: usize,
    yaw: f32, pitch: f32,
}
struct CommonGame { clock: Clock }
pub struct CommonTurn { pl: Box<CommonPlayer>, lv: Box<CommonLevel> }
pub struct ClientTurn { common: CommonTurn }
struct ClientGame {
    common: CommonGame,
    client: ClientState,
}
impl std::ops::Deref for ClientGame {
    type Target = CommonGame;
    fn deref(&self) -> &CommonGame { &self.common }
}
impl std::ops::DerefMut for ClientGame {
    fn deref_mut(&mut self) -> &mut CommonGame { &mut self.common }
}
impl ClientGame {
fn side_state(&self) -> &ClientState { &self.client }
fn stack_in<'a>(&self, common: &'a CommonTurn, slot: usize) -> Option<&'a ItemStack> { common.pl.hotbar.as_ref().filter(|_| slot == 3) }
// The pick-section index is not the subject of this physics fixture.
fn pick_section_move(&mut self, _: u32, _: [f64; 3]) {}
METHODS
}
fn rocket() -> Option<ItemStack> { Some(ItemStack { item: "minecraft:firework_rocket".into() }) }
fn game(runs: bool) -> (ClientGame, ClientTurn) {
    let lp = ClientTurn { common: CommonTurn {
            // Where the player's own tick has just moved it, facing west.
            pl: Box::new(CommonPlayer {
            player: Some(Player {
                position: Vec3::new(10.0, 70.0, 20.0),
                velocity: Vec3::new(0.0, -0.2, 1.0),
                fall_flying: true,
            }),
            hotbar: rocket(), offhand: None, selected: 3,
            yaw: 90.0, pitch: 0.0,
            }),
            lv: Box::new(CommonLevel { bodies: Bodies { rockets: Rockets(vec![
                (EntityKey(1), Rocket { attached_to: Some(7) }),
                (EntityKey(2), Rocket { attached_to: Some(8) }),
                (EntityKey(3), Rocket { attached_to: None }),
            ]) }, world: World { random: RandomOwner(sunrise_core::random::LevelRandom(vec![3.0, -2.0, 3.0, -2.0])) } }),
    } };
    (ClientGame {
        common: CommonGame { clock: Clock { runs } },
        client: ClientState {
            remote: Some(Remote { entity_id: 7 }),
            settings: Settings { main_hand_left: false },
            particles: (Particles::default(),),
            replicas: Replicas {
                wires: (1..=3).map(|k| (EntityKey(k), k)).collect(),
                poses: (1..=3).map(|k| (EntityKey(k), LivePose::default())).collect(),
            },
            replica_store: ReplicaStore { bases: HashMap::from([
                (EntityKey(1), EntityBase::default()),
                (EntityKey(2), EntityBase { position: Vec3::new(1.0, 2.0, 3.0), ..EntityBase::default() }),
                (EntityKey(3), EntityBase { position: Vec3::new(4.0, 5.0, 6.0), ..EntityBase::default() }),
            ]) },
        },
    }, lp)
}
fn near(a: [f64; 3], b: [f64; 3]) -> bool { a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4) }
fn at(v: Vec3) -> [f64; 3] { [v.x, v.y, v.z] }
// The rocket's spot after one tick with this hand setup.
fn hand(main_hand_left: bool, main: Option<ItemStack>, offhand: Option<ItemStack>) -> [f64; 3] {
    let (mut g, mut lp) = game(true);
    g.client.settings.main_hand_left = main_hand_left;
    lp.common.pl.hotbar = main;
    lp.common.pl.offhand = offhand;
    g.tick_own_rockets(&mut lp);
    at(g.client.replica_store.bases[&EntityKey(1)].position)
}
fn main() {
    let (mut g, mut lp) = game(true);
    g.tick_own_rockets(&mut lp);
    // Looking west (-x): movement + look * 0.1 + (look * 1.5 - movement) * 0.5.
    let boosted = [-0.85, -0.1, 0.5];
    assert!(near(at(lp.common.pl.player.as_ref().unwrap().velocity), boosted), "{:?}", lp.common.pl.player.as_ref().unwrap().velocity);
    assert_eq!(lp.common.pl.player.as_ref().unwrap().position, Vec3::new(10.0, 70.0, 20.0));
    // Facing west the right hand is north: half a block out at yaw + 80.
    let right = [10.0 - 0.0868, 70.0, 20.0 - 0.4924];
    assert!(near(at(g.client.replica_store.bases[&EntityKey(1)].position), right), "{:?}", g.client.replica_store.bases[&EntityKey(1)].position);
    assert!(near(at(g.client.replica_store.bases[&EntityKey(1)].velocity), boosted));
    // One firework spark at the rocket, drifting against the boosted motion
    // with a gaussian spread of 0.05 across it.
    let sparks = &g.client.particles.0.added;
    assert_eq!(sparks.len(), 1);
    assert!(near(sparks[0].0, right) && near(sparks[0].1, [0.15, 0.05, -0.1]), "{:?}", sparks);
    // Rockets of another entity, or free ones, tick with the other entities.
    assert_eq!(g.client.replica_store.bases[&EntityKey(2)].position, Vec3::new(1.0, 2.0, 3.0));
    assert_eq!(g.client.replica_store.bases[&EntityKey(3)].position, Vec3::new(4.0, 5.0, 6.0));

    // The other arm: a left main arm, or a rocket only in the offhand.
    let left = [10.0 - 0.0868, 70.0, 20.0 + 0.4924];
    assert!(near(hand(true, rocket(), None), left));
    assert!(near(hand(false, None, rocket()), left));
    assert!(near(hand(true, None, rocket()), right));
    assert!(near(hand(false, rocket(), rocket()), right));

    // Not gliding: it follows the player itself, without boosting it.
    let (mut g, mut lp) = game(true);
    lp.common.pl.player.as_mut().unwrap().fall_flying = false;
    g.tick_own_rockets(&mut lp);
    assert_eq!(lp.common.pl.player.as_ref().unwrap().velocity, Vec3::new(0.0, -0.2, 1.0));
    assert_eq!(g.client.replica_store.bases[&EntityKey(1)].position, Vec3::new(10.0, 70.0, 20.0));
    assert_eq!(g.client.particles.0.added.len(), 1);

    // A frozen level ticks no entities.
    let (mut g, mut lp) = game(false);
    g.tick_own_rockets(&mut lp);
    assert!(g.client.particles.0.added.is_empty());
    assert_eq!(lp.common.pl.player.as_ref().unwrap().velocity, Vec3::new(0.0, -0.2, 1.0));
}
'''.replace("METHODS", methods.replace("crate::game::Turn<Self::TurnSide>", "crate::game::ClientTurn"))
        with tempfile.TemporaryDirectory(prefix="remote-own-rockets-") as directory:
            path = Path(directory)
            (path / "main.rs").write_text(fixture)
            built = subprocess.run(
                ["rustc", "--edition=2024", str(path / "main.rs"), "-o", str(path / "probe")],
                capture_output=True,
                text=True,
            )
            self.assertEqual(built.returncode, 0, built.stderr)
            result = subprocess.run([str(path / "probe")], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
