use crate::prepared_test_root::prepared_root;
use mod_api::EntityId;
use sunrise_core::geometry::Vec3;
use sunrise_core::prepared_test_support::STREAMING_INPUTS;
use sunrise_sim::mobs::{
    LiveMobs, Mob, MobEvent, MobRead, MobRows, MobSyncedWork, MobTurn, WeaponAttack, WeaponHit,
    Who, ai, riders,
    sensor_scan_tests::kind,
    spear_use::{main_hand_kinetic, start_using_item},
    world::with_resource_test_world,
};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    key::EntityKey,
};

/// What a mob world reads beyond the streaming tables (`MobTypes::load`, `MobData::load`,
/// `MotionResources::load`, `collisions::load`, `Items::load`).
const MOB_WORLD_INPUTS: &[&str] = &[
    "entity-types.json",
    "attributes.json",
    "mob-data.json",
    "movement-properties.nbt",
    "cached-collision.nbt",
    "gameplay-facts.json",
    "items.json",
];

/// The working base of `m` as the level would hold it, standing at `at`.
fn base_of(m: &Mob, id: u32, at: Vec3) -> EntityBase {
    let id = EntityId::new(id).expect("a test mob's id is not zero");
    let mut base = EntityBase::new(id, m.kind.type_key, [0; 4], at, DEFAULT_MAX_AIR);
    base.yaw = m.server_old().yaw;
    base
}

fn spear_zombie() -> Mob {
    let mut m = Mob::new(kind(), 0.0);
    m.extra.set_slot_id(
        sunrise_items::equipment::MAINHAND,
        Some("minecraft:iron_spear".into()),
    );
    m
}

struct Rows(Vec<(Mob, EntityBase, MobSyncedWork)>);

struct Others<'a>(Vec<MobRead<'a>>);

impl LiveMobs for Others<'_> {
    fn find(&self, id: u32) -> Option<MobRead<'_>> {
        self.0.iter().copied().find(|r| r.base.id.get() == id)
    }

    fn for_each(&self, visitor: &mut dyn FnMut(MobRead<'_>)) {
        self.0.iter().for_each(|&r| visitor(r));
    }
}

impl MobRows for Rows {
    fn key_of(&self, id: u32) -> Option<EntityKey> {
        let slot = self.0.iter().position(|(_, base, _)| base.id.get() == id)?;
        Some(EntityKey::from_parts(slot as u32, 0))
    }

    fn row(&self, key: EntityKey) -> Option<MobRead<'_>> {
        self.0
            .get(key.slot() as usize)
            .map(|(mob, base, synced)| MobRead {
                mob,
                base,
                synced: synced.read(),
            })
    }

    fn row_mut(&mut self, key: EntityKey) -> Option<MobTurn<'_>> {
        self.0
            .get_mut(key.slot() as usize)
            .map(|(mob, base, synced)| MobTurn { mob, base, synced })
    }

    fn pair_mut(&mut self, a: EntityKey, b: EntityKey) -> Option<(MobTurn<'_>, MobTurn<'_>)> {
        let [x, y] = self
            .0
            .get_disjoint_mut([a.slot() as usize, b.slot() as usize])
            .ok()?;
        Some((
            MobTurn {
                mob: &mut x.0,
                base: &mut x.1,
                synced: &mut x.2,
            },
            MobTurn {
                mob: &mut y.0,
                base: &mut y.1,
                synced: &mut y.2,
            },
        ))
    }

    fn for_each(&self, visitor: &mut dyn FnMut(MobRead<'_>)) {
        self.0.iter().for_each(|(mob, base, synced)| {
            visitor(MobRead {
                mob,
                base,
                synced: synced.read(),
            })
        });
    }

    fn with_rest<R>(
        &mut self,
        a: EntityKey,
        b: Option<EntityKey>,
        f: impl FnOnce(&mut MobTurn<'_>, Option<&mut MobTurn<'_>>, &dyn LiveMobs) -> R,
    ) -> Option<R> {
        let (mut first, mut second, mut rest) = (None, None, Vec::new());
        for (slot, (mob, base, synced)) in self.0.iter_mut().enumerate() {
            if slot == a.slot() as usize {
                first = Some(MobTurn { mob, base, synced });
            } else if b.is_some_and(|b| slot == b.slot() as usize) {
                second = Some(MobTurn { mob, base, synced });
            } else {
                rest.push(MobRead {
                    mob: &*mob,
                    base: &*base,
                    synced: synced.read(),
                });
            }
        }
        let mut first = first?;
        if b.is_some() && second.is_none() {
            return None;
        }
        Some(f(&mut first, second.as_mut(), &Others(rest)))
    }
}

/// `LivingEntity.tick` stabs in `updatingUsingItem`, before `aiStep` moves the attacker: a
/// tick that stabs stops there unmoved (`Pause::Stab`), counting only the item use's events
/// (not the base tick's before them), and its resume moves it; a resume after settling the
/// stab removed the attacker runs none of the rest; a hostless tick runs through with the
/// stab in its events, and a tick without one does not stop.
#[test]
#[ignore = "daily"]
fn a_mob_tick_stops_at_its_stabs_before_the_mob_moves() {
    let root = prepared_root(&[STREAMING_INPUTS, MOB_WORLD_INPUTS]);
    let target = Mob::new(kind(), 0.0);
    let target_base = base_of(&target, 2, Vec3::new(0.0, 80.0, 1.6));
    let target_synced = MobSyncedWork::for_mob(&target, None);
    let others = [target.seen(
        &target_base,
        target_synced.read(),
        &sunrise_sim::mobs::EmptyRides,
        None,
        &sunrise_sim::items::Items::empty(),
    )];
    let charging = || {
        let mut m = spear_zombie();
        let mut synced = MobSyncedWork::for_mob(&m, None);
        assert!(start_using_item(&mut m, &mut synced, false));
        m.extra.using_item = main_hand_kinetic(&m).expect("an iron spear").delay_ticks + 1;
        let mut base = base_of(&m, 1, Vec3::new(0.0, 80.0, 0.0));
        // Last tick it ran 0.1 blocks toward the target (`Entity.lastKnownSpeed`).
        m.set_server_old_pos(Vec3::new(0.0, 80.0, -0.1));
        base.velocity = Vec3::new(0.0, 0.0, 0.1);
        (m, base, synced)
    };
    let stabs = |events: &[MobEvent]| {
        events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    MobEvent::WeaponAttack(WeaponHit {
                        target: Who::Mob(2),
                        attack: WeaponAttack::Stab { .. },
                        ..
                    })
                )
            })
            .count()
    };
    assert!(with_resource_test_world(
        &root,
        &others,
        true,
        true,
        |_, _| {},
        |w, _| {
            let start = Vec3::new(0.0, 80.0, 0.0);

            let (mut m, mut base, mut synced) = charging();
            // A sound the base tick delivers (`Entity.baseTick`), before the item use.
            let earlier = MobEvent::Sound("minecraft:entity.zombie.hurt", [0.0; 3], 1.0, 1.0);
            m.outbox.push(earlier.clone());
            let mut level = sunrise_sim::health::TestLevel::new(0);
            let mut events = Vec::new();
            // The stab, its memory and event 2: the base tick's sound is not one of them.
            let old_pos = m.server_old().pos;
            assert_eq!(
                ai::tick_until_stab(
                    &mut MobTurn {
                        mob: &mut m,
                        base: &mut base,
                        synced: &mut synced,
                    },
                    old_pos,
                    w,
                    &mut level.level(),
                    &mut events
                ),
                ai::UntilStab::Stabbed { events: 3 }
            );
            assert_eq!(events.len(), 4);
            assert!(
                matches!(&events[0], MobEvent::Sound(id, ..) if *id == "minecraft:entity.zombie.hurt")
            );
            assert_eq!(stabs(&events[1..]), 1);
            assert!(matches!(
                events[1..],
                [
                    MobEvent::WeaponAttack(_),
                    MobEvent::StabMemory { attacker: 1, .. },
                    MobEvent::EntityEvent {
                        mob: 1,
                        event: 2,
                        ..
                    }
                ]
            ));
            assert_eq!(
                (base.position(), base.velocity),
                (start, Vec3::new(0.0, 0.0, 0.1))
            );
            let paused = (m.clone(), base, synced.clone());
            assert!(ai::resume_hostless_after_stab(
                &mut MobTurn {
                    mob: &mut m,
                    base: &mut base,
                    synced: &mut synced,
                },
                w,
                &mut level.level(),
                &mut events
            ));
            assert_eq!(stabs(&events), 1);
            assert_ne!(base.position(), start);

            // Settling the stab discarded the attacker (an `EntityMount` callback of a target
            // it dismounted can): its tick ends without moving, alone or with a vehicle loan.
            let (mut m, mut base, mut synced) = paused.clone();
            synced.mark_removed(sunrise_sim::store::base::RemovalReason::Discarded);
            let mut events = Vec::new();
            assert!(!ai::resume_hostless_after_stab(
                &mut MobTurn {
                    mob: &mut m,
                    base: &mut base,
                    synced: &mut synced,
                },
                w,
                &mut level.level(),
                &mut events
            ));
            assert_eq!(
                (base.position(), base.velocity),
                (start, Vec3::new(0.0, 0.0, 0.1))
            );
            assert!(events.is_empty());
            let mut rows = Rows(vec![(m, base, synced)]);
            let mut movement = None;
            assert!(matches!(
                riders::resume_after_stab(
                    &mut rows,
                    EntityKey::from_parts(0, 0),
                    w,
                    &mut level.level(),
                    &mut events,
                    &mut movement,
                ),
                ai::TickProgress::Complete(false)
            ));
            assert_eq!(rows.0[0].1.position(), start);
            assert!(events.is_empty());

            let (mut m, mut base, mut synced) = charging();
            let mut events = Vec::new();
            let old_pos = m.server_old().pos;
            assert!(ai::tick(
                &mut MobTurn {
                    mob: &mut m,
                    base: &mut base,
                    synced: &mut synced,
                },
                old_pos,
                w,
                &mut level.level(),
                &mut events
            ));
            assert_eq!(stabs(&events), 1);
            assert_ne!(base.position(), start);

            // Not yet past the spear's delay: nothing to stab.
            let (mut m, mut base, mut synced) = charging();
            m.extra.using_item = 1;
            let mut events = Vec::new();
            let old_pos = m.server_old().pos;
            assert_eq!(
                ai::tick_until_stab(
                    &mut MobTurn {
                        mob: &mut m,
                        base: &mut base,
                        synced: &mut synced,
                    },
                    old_pos,
                    w,
                    &mut level.level(),
                    &mut events
                ),
                ai::UntilStab::Complete(true)
            );
            assert_eq!(stabs(&events), 0);
            assert_ne!(base.position(), start);
        },
    ));
}

/// A client-driven tick (`Mob::drive_tick`) takes `Entity.computeSpeed` from the prior position it is given, so a mount whose prior position is intact stabs and one whose prior position was overwritten does not; its history and walk animation start from the given pre-motion pose, not from the moved body.
#[test]
#[ignore = "daily"]
fn a_driven_tick_reads_its_given_prior_position_and_pre_motion_pose() {
    use sunrise_sim::mobs::OldLiving;
    let root = prepared_root(&[STREAMING_INPUTS, MOB_WORLD_INPUTS]);
    let target = Mob::new(kind(), 0.0);
    let target_base = base_of(&target, 2, Vec3::new(0.0, 80.0, 1.6));
    let target_synced = MobSyncedWork::for_mob(&target, None);
    let others = [target.seen(
        &target_base,
        target_synced.read(),
        &sunrise_sim::mobs::EmptyRides,
        None,
        &sunrise_sim::items::Items::empty(),
    )];
    let at = Vec3::new(0.0, 80.0, 0.0);
    let charging = || {
        let mut m = spear_zombie();
        let mut synced = MobSyncedWork::for_mob(&m, None);
        assert!(start_using_item(&mut m, &mut synced, false));
        m.extra.using_item = main_hand_kinetic(&m).expect("an iron spear").delay_ticks + 1;
        let mut base = base_of(&m, 1, at);
        base.velocity = Vec3::new(0.0, 0.0, 0.1);
        (m, base, synced)
    };
    let stabbed = |events: &[MobEvent]| {
        events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    MobEvent::WeaponAttack(WeaponHit {
                        target: Who::Mob(2),
                        ..
                    })
                )
            })
            .count()
    };
    assert!(with_resource_test_world(
        &root,
        &others,
        true,
        true,
        |_, _| {},
        |w, _| {
            let mut level = sunrise_sim::health::TestLevel::new(0);
            let drive =
                |old_pos: Vec3, start_x: f64, level: &mut sunrise_sim::health::TestLevel| {
                    let (mut m, mut base, mut synced) = charging();
                    let start = OldLiving {
                        pos: Vec3::new(start_x, at.y, at.z),
                        yaw: base.yaw,
                        pitch: base.pitch,
                        head_yaw: m.head_yaw,
                        body_yaw: m.body_yaw,
                    };
                    let before = m.server_old();
                    let mut events = Vec::new();
                    assert!(m.drive_tick(
                        old_pos,
                        start,
                        &mut base,
                        &mut synced,
                        w,
                        &mut level.level(),
                        &mut events
                    ));
                    (m, before, stabbed(&events))
                };
            // Last tick it ran 0.1 blocks toward the target: the stab's known speed.
            let (_, _, hits) = drive(Vec3::new(0.0, 80.0, -0.1), at.x, &mut level);
            assert_eq!(hits, 1);
            // A prior position already replaced by the current one leaves it standing still.
            let (_, _, hits) = drive(at, at.x, &mut level);
            assert_eq!(hits, 0);
            // Its pre-motion pose half a block behind: the server history stays untouched and the legs swing as for a full stride.
            let (m, before, _) = drive(Vec3::new(0.0, 80.0, -0.1), -0.5, &mut level);
            assert_eq!(m.server_old(), before);
            assert_eq!(m.limb_speed, 0.4);
        },
    ));
}
