"""Run the real orb merge code (spawn and tick) with a fake mod."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from tests.rust_items import rust_fn

FIXTURE = r"""
#[derive(Clone, Copy)] struct Vec3 { x: f64, y: f64, z: f64 }
impl Vec3 {
    fn new(x: f64, y: f64, z: f64) -> Self { Vec3 { x, y, z } }
    fn subtract(self, o: Vec3) -> Vec3 { Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z) }
    fn add_vector(self, o: Vec3) -> Vec3 { Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z) }
}
mod game {
    pub mod server_side {
        pub struct ServerTurn { pub common: crate::CommonTurn }
    }
}
use game::server_side::ServerTurn;
mod sunrise_sim {
    pub mod orb_limits { pub const MAX_COUNT: u32 = i32::MAX as u32; }
}
mod mod_api { pub mod __private {
    pub struct ExperienceOrbMergeCall<'a> {
        pub dimension: &'a str, pub into: u32, pub from: u32, pub into_value: i32,
        pub into_count: u32, pub from_value: i32, pub from_count: u32, pub canceled: &'a mut bool,
    }
} }
use std::marker::PhantomData;
struct ServerOccupant;
struct SyncedMut<'a, O>(PhantomData<&'a O>);
struct ExperienceOrbC;
impl ExperienceOrbC { const DATA_VALUE: i32 = 0; }
struct FamilySynced<'a, O, C>(PhantomData<(&'a O, C)>);
impl<'a, O, C> FamilySynced<'a, O, C> {
    fn of(_: &'a mut SyncedMut<'_, O>) -> Option<Self> { Some(FamilySynced(PhantomData)) }
    fn set(&mut self, _: i32, _: i32) {}
}
#[derive(Clone, Copy)] struct Aabb { lo: Vec3, hi: Vec3 }
impl Aabb {
    fn new(lo: Vec3, hi: Vec3) -> Self { Aabb { lo, hi } }
    fn inflate(self, d: Vec3) -> Aabb { Aabb::new(self.lo.subtract(d), self.hi.add_vector(d)) }
    fn intersects(self, o: Aabb) -> bool {
        self.lo.x < o.hi.x && self.hi.x > o.lo.x && self.lo.y < o.hi.y && self.hi.y > o.lo.y
            && self.lo.z < o.hi.z && self.hi.z > o.lo.z
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct EntityKey(u32);
struct Id(u32);
impl Id { fn get(&self) -> u32 { self.0 } }
struct EntityBase { key: EntityKey, id: Id, tick_count: u32, pos: Vec3, removed: bool }
impl EntityBase {
    fn position(&self) -> Vec3 { self.pos }
    fn is_removed(&self) -> bool { self.removed }
}
struct ExperienceOrb { id: u32, x: f64, value: i32, count: u32, age: i32, ticks: u32 }
impl ExperienceOrb {
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        Aabb::new(Vec3::new(pos.x - 0.25, 0.0, -0.25), Vec3::new(pos.x + 0.25, 0.5, 0.25))
    }
    fn can_merge(&self, self_id: u32, id: u32, value: i32) -> bool {
        self.value == value && (self_id as i32).wrapping_sub(id as i32) % 40 == 0
    }
}
struct Store { bases: Vec<EntityBase> }
impl Store {
    fn base(&self, key: EntityKey) -> Option<&EntityBase> { self.bases.iter().find(|b| b.key == key) }
}
struct OrbBodies { list: Vec<ExperienceOrb> }
impl OrbBodies {
    fn get(&self, key: EntityKey) -> Option<&ExperienceOrb> { self.list.iter().find(|o| o.id == key.0) }
    fn get_mut(&mut self, key: EntityKey) -> Option<&mut ExperienceOrb> { self.list.iter_mut().find(|o| o.id == key.0) }
    fn remove(&mut self, key: EntityKey) -> Option<ExperienceOrb> {
        let at = self.list.iter().position(|o| o.id == key.0)?;
        Some(self.list.remove(at))
    }
    fn iter_mut(&mut self) -> std::slice::IterMut<'_, ExperienceOrb> { self.list.iter_mut() }
}
struct Bodies { orbs: OrbBodies }
#[derive(Clone, Copy)]
struct Dim;
impl Dim { fn id(&self) -> &'static str { "minecraft:overworld" } }
struct CommonLevel { store: Store, bodies: Bodies, dim: Dim }
impl CommonLevel { fn dim(&self) -> Dim { self.dim } }
struct CommonTurn { lv: Box<CommonLevel> }
struct CommonGame { remote: Option<()> }
impl CommonGame {
    fn is_logical_server(&self) -> bool { self.remote.is_none() }
}
BODY_LIVE
fn orbs_in(lp: &ServerTurn, area: Aabb) -> Vec<EntityKey> {
    let lv = &lp.common.lv;
    lv.bodies.orbs.list.iter().map(|o| EntityKey(o.id))
        .filter(|&key| lv.store.base(key).is_some_and(|b| !b.is_removed() && lv.bodies.orbs.get(key).unwrap().bounds_at(b.position()).intersects(area)))
        .collect()
}
struct ServerGame { common: CommonGame, added: Vec<u32>,
                    flip: bool, cancel: bool, asked: Vec<(u32, u32, i32, i32)>, merged: Vec<(u32, u32)>,
                    // What a mod's merge hook writes with set_experience_orb: into's value and count,
                    // and a change to the source's value that makes the decision stale.
                    write: Option<(i32, u32)>, stale: bool, seen: Vec<(i32, u32, i32, u32)> }
impl ServerGame {
    fn native_experience_orb_can_merge(&mut self, _lp: &mut ServerTurn, _: &str, into: u32, from: u32, iv: i32, fv: i32,
                                       can_merge: &mut bool) {
        self.asked.push((into, from, iv, fv));
        if self.flip { *can_merge = !*can_merge; }
    }
    fn native_experience_orb_merge(&mut self, lp: &mut ServerTurn, call: mod_api::__private::ExperienceOrbMergeCall<'_>) {
        let _ = call.dimension;
        self.merged.push((call.into, call.from));
        self.seen.push((call.into_value, call.into_count, call.from_value, call.from_count));
        *call.canceled = self.cancel;
        if let Some((value, count)) = self.write {
            let o = lp.common.lv.bodies.orbs.iter_mut().find(|o| o.id == call.into).unwrap();
            (o.value, o.count) = (value, count);
        }
        if self.stale {
            lp.common.lv.bodies.orbs.iter_mut().find(|o| o.id == call.from).unwrap().value += 1;
        }
    }
    fn add_orb(&mut self, _lp: &mut ServerTurn, _: [f64; 3], value: u32) { self.added.push(value); }
    // This isolated hook fixture has no open transaction.
    fn journal_orb_merge(&mut self, _lp: &mut ServerTurn, _: EntityKey, _: (i32, u32, i32)) {}
    fn with_synced<R>(&mut self, _lp: &mut ServerTurn, _: EntityKey,
                      f: impl FnOnce(&mut SyncedMut<'_, ServerOccupant>, &mut ()) -> R) -> Option<R> {
        Some(f(&mut SyncedMut(PhantomData), &mut ()))
    }
    fn discard_orb_body(&mut self, lp: &mut ServerTurn, key: EntityKey, _: &'static str) -> Option<ExperienceOrb> {
        lp.common.lv.store.bases.iter_mut().find(|b| b.key == key).unwrap().removed = true;
        lp.common.lv.bodies.orbs.remove(key)
    }
    RESTORE_ORB
    ORB_MERGES
    AWARD_ORB
    MERGE_NEW_ORB
    MERGE_ORB
}
fn orb(id: u32, x: f64, value: i32, ticks: u32) -> ExperienceOrb {
    ExperienceOrb { id, x, value, count: 1, age: 10, ticks }
}
fn game(orbs: Vec<ExperienceOrb>, flip: bool, cancel: bool) -> (ServerGame, ServerTurn) {
    // The store counts a tick before the scan, so an orb's scan tick is ticks + 1.
    let bases = orbs.iter().map(|o| EntityBase { key: EntityKey(o.id), id: Id(o.id), tick_count: o.ticks + 1, pos: Vec3::new(o.x, 0.0, 0.0), removed: false }).collect();
    let lp = ServerTurn { common: CommonTurn { lv: Box::new(CommonLevel { store: Store { bases }, bodies: Bodies { orbs: OrbBodies { list: orbs } }, dim: Dim }) } };
    (ServerGame { common: CommonGame { remote: None }, added: vec![], flip, cancel, asked: vec![], merged: vec![],
                  write: None, stale: false, seen: vec![] }, lp)
}
fn counted(id: u32, x: f64, value: i32, count: u32) -> ExperienceOrb {
    ExperienceOrb { count, ..orb(id, x, value, 0) }
}
#[test]
fn a_merge_hook_write_is_the_merged_orb() {
    // 3 points x2 takes 5 points x1: the mod writes the exact total, 11 x1.
    let (mut g, mut lp) = game(vec![counted(1, 0.0, 3, 2), counted(41, 0.2, 5, 1)], true, false);
    g.write = Some((11, 1));
    g.merge_orb(&mut lp, EntityKey(1));
    assert_eq!(g.seen, [(3, 2, 5, 1)]);
    assert_eq!((lp.common.lv.bodies.orbs.list.len(), lp.common.lv.bodies.orbs.list[0].value, lp.common.lv.bodies.orbs.list[0].count), (1, 11, 1));
    // A spawning 5 into 3 x2: from is 0 and counts as 1; the write is not counted again.
    let (mut g, mut lp) = game(vec![counted(41, 0.0, 3, 2)], true, false);
    g.write = Some((11, 1));
    g.award_orb(&mut lp, [0.0, 0.0, 0.0], 5, 1);
    assert_eq!((g.merged.clone(), g.seen.clone()), (vec![(41, 0)], vec![(3, 2, 5, 1)]));
    assert_eq!((lp.common.lv.bodies.orbs.list[0].value, lp.common.lv.bodies.orbs.list[0].count, lp.common.lv.bodies.orbs.list[0].age, g.added.len()), (11, 1, 0, 0));
    // A canceled merge keeps both orbs as they were, whatever the mod wrote to into.
    let (mut g, mut lp) = game(vec![counted(1, 0.0, 3, 2), counted(41, 0.2, 5, 1)], true, true);
    g.write = Some((11, 1));
    g.merge_orb(&mut lp, EntityKey(1));
    let left: Vec<_> = lp.common.lv.bodies.orbs.list.iter().map(|o| (o.value, o.count)).collect();
    assert_eq!(left, [(3, 2), (5, 1)]);
    // The same for a spawning orb: the write is put back and a fresh orb spawns.
    let (mut g, mut lp) = game(vec![counted(41, 0.0, 3, 2)], true, true);
    g.write = Some((11, 1));
    g.award_orb(&mut lp, [0.0, 0.0, 0.0], 5, 1);
    assert_eq!((lp.common.lv.bodies.orbs.list[0].value, lp.common.lv.bodies.orbs.list[0].count, lp.common.lv.bodies.orbs.list[0].age), (3, 2, 10));
    assert_eq!((lp.common.lv.bodies.orbs.list.len(), g.added.clone()), (1, vec![5]));
}
#[test]
fn a_spawning_merge_tells_the_hook_the_signed_value() {
    // A destination of -7 x2 is reported as it is, not clamped to the 0 points it pays.
    let (mut g, mut lp) = game(vec![counted(41, 0.0, -7, 2)], true, false);
    g.award_orb(&mut lp, [0.0, 0.0, 0.0], 5, 1);
    assert_eq!(g.seen, [(-7, 2, 5, 1)]);
}
#[test]
fn a_stale_or_overflowing_merge_leaves_both_orbs() {
    // The source changed during the hook: the write to into is put back.
    let (mut g, mut lp) = game(vec![counted(1, 0.0, 3, 2), counted(41, 0.2, 5, 1)], true, false);
    g.write = Some((11, 1));
    g.stale = true;
    g.merge_orb(&mut lp, EntityKey(1));
    let left: Vec<_> = lp.common.lv.bodies.orbs.list.iter().map(|o| (o.value, o.count)).collect();
    assert_eq!(left, [(3, 2), (6, 1)]);
    // A count past what a save holds refuses rather than saturating.
    let (mut g, mut lp) = game(vec![counted(1, 0.0, 3, i32::MAX as u32), counted(41, 0.2, 3, 1)], false, false);
    g.merge_orb(&mut lp, EntityKey(1));
    let left: Vec<_> = lp.common.lv.bodies.orbs.list.iter().map(|o| o.count).collect();
    assert_eq!(left, [i32::MAX as u32, 1]);
    let (mut g, mut lp) = game(vec![counted(41, 0.0, 3, i32::MAX as u32)], false, false);
    g.award_orb(&mut lp, [0.0, 0.0, 0.0], 3, 1);
    assert_eq!((lp.common.lv.bodies.orbs.list[0].count, g.added.clone()), (i32::MAX as u32, vec![3]));
}
#[test]
fn spawn_merge_is_vanilla_unless_a_mod_decides() {
    // vanilla: same value, ids 40 apart -> merges
    let (mut g, mut lp) = game(vec![orb(41, 0.0, 3, 0)], false, false);
    g.award_orb(&mut lp, [0.0, 0.0, 0.0], 3, 1);
    assert_eq!((lp.common.lv.bodies.orbs.list[0].count, lp.common.lv.bodies.orbs.list[0].age, g.added.len()), (2, 0, 0));
    assert_eq!(g.asked, [(41, 0, 3, 3)]);
    // different value: vanilla refuses, a mod flips it
    let (mut g, mut lp) = game(vec![orb(41, 0.0, 3, 0)], true, false);
    g.award_orb(&mut lp, [0.0, 0.0, 0.0], 7, 1);
    assert_eq!(lp.common.lv.bodies.orbs.list[0].count, 2);
    // vanilla yes, a mod flips to no -> fresh orb
    let (mut g, mut lp) = game(vec![orb(41, 0.0, 3, 0)], true, false);
    g.award_orb(&mut lp, [0.0, 0.0, 0.0], 3, 1);
    assert_eq!((lp.common.lv.bodies.orbs.list[0].count, g.added.clone()), (1, vec![3]));
    // canceled -> fresh orb; out of reach is not asked
    let (mut g, mut lp) = game(vec![orb(41, 0.0, 3, 0), orb(81, 5.0, 3, 0)], false, true);
    g.award_orb(&mut lp, [0.0, 0.0, 0.0], 3, 1);
    assert_eq!((lp.common.lv.bodies.orbs.list[0].count, g.added.clone(), g.merged.clone()), (1, vec![3], vec![(41, 0)]));
    // a client of a server never merges or asks
    let (mut g, mut lp) = game(vec![orb(41, 0.0, 3, 0)], false, false);
    g.common.remote = Some(());
    g.award_orb(&mut lp, [0.0, 0.0, 0.0], 3, 1);
    assert_eq!((lp.common.lv.bodies.orbs.list[0].count, g.added.clone(), g.asked.len()), (1, vec![3], 0));
}
#[test]
fn tick_merge_is_vanilla_unless_a_mod_decides() {
    let two = |a, b| vec![orb(1, 0.0, 3, a), orb(41, 0.2, 3, b)];
    let (mut g, mut lp) = game(two(0, 0), false, false);
    g.merge_orb(&mut lp, EntityKey(1));
    assert_eq!((lp.common.lv.bodies.orbs.list.len(), lp.common.lv.bodies.orbs.list[0].count, lp.common.lv.bodies.orbs.list[0].age), (1, 2, 10));
    assert_eq!(g.asked, [(1, 41, 3, 3)]);
    // Hooks see the signed value, including values which yield no pickup points.
    for value in [-7, 0] {
        let (mut g, mut lp) = game(vec![orb(1, 0.0, value, 0), orb(41, 0.2, value, 0)], false, false);
        g.merge_orb(&mut lp, EntityKey(1));
        assert_eq!(g.asked, [(1, 41, value, value)]);
        assert_eq!((lp.common.lv.bodies.orbs.list.len(), lp.common.lv.bodies.orbs.list[0].count), (1, 2));
    }
    // only an orb on its scan tick asks: tickCount 20 is not the cadence
    let (mut g, mut lp) = game(two(19, 0), false, false);
    g.merge_orb(&mut lp, EntityKey(1));
    assert_eq!((lp.common.lv.bodies.orbs.list.len(), g.asked.len()), (2, 0));
    // vanilla yes, mod no
    let (mut g, mut lp) = game(two(0, 0), true, false);
    g.merge_orb(&mut lp, EntityKey(1));
    assert_eq!(lp.common.lv.bodies.orbs.list.len(), 2);
    // different ids: vanilla no, mod yes
    let (mut g, mut lp) = game(vec![orb(1, 0.0, 3, 0), orb(2, 0.2, 3, 5)], true, false);
    g.merge_orb(&mut lp, EntityKey(1));
    assert_eq!((lp.common.lv.bodies.orbs.list.len(), lp.common.lv.bodies.orbs.list[0].count), (1, 2));
    // canceled merge keeps both
    let (mut g, mut lp) = game(two(0, 0), false, true);
    g.merge_orb(&mut lp, EntityKey(1));
    assert_eq!((lp.common.lv.bodies.orbs.list.len(), g.merged.clone()), (2, vec![(1, 41)]));
    // every eligible orb in reach is absorbed in the one scan
    let (mut g, mut lp) = game(vec![orb(1, 0.0, 3, 0), orb(41, 0.2, 3, 0), orb(81, 0.4, 3, 5)], false, false);
    g.merge_orb(&mut lp, EntityKey(1));
    assert_eq!((lp.common.lv.bodies.orbs.list.len(), lp.common.lv.bodies.orbs.list[0].count), (1, 3));
}
"""


class ExperienceOrbMergeTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_spawn_and_tick_merge_hooks(self):
        fixture = (FIXTURE.replace("BODY_LIVE", rust_fn("body_live", owner="sunrise-gameplay"))
                   .replace("RESTORE_ORB", rust_fn("restore_orb", owner="sunrise-gameplay"))
                   .replace("ORB_MERGES", rust_fn("orb_merges", owner="sunrise-gameplay"))
                   .replace("AWARD_ORB", rust_fn("award_orb", owner="sunrise-gameplay"))
                   .replace("MERGE_NEW_ORB", rust_fn("merge_new_orb", owner="sunrise-gameplay"))
                   .replace("MERGE_ORB", rust_fn("merge_orb", owner="sunrise-gameplay")))
        with tempfile.TemporaryDirectory() as folder:
            src, exe = Path(folder) / "orb.rs", Path(folder) / "orb.exe"
            src.write_text(fixture, encoding="utf-8")
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
