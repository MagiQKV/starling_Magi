#[cfg(test)]
use mod_api::ProjectileImpactEvent;
use mod_api::{Flow, Hooks, ServerHost};
use std::sync::Mutex;
#[cfg(test)]
use std::sync::atomic::Ordering;
#[cfg(test)]
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_gameplay_common::game::creatures::{Arc, Vec3};
#[cfg(test)]
use sunrise_gameplay_common::game::creatures::{Projectile, ProjectileKind};
#[cfg(test)]
use sunrise_level::chunk::Chunk;
#[cfg(test)]
use sunrise_mod_runtime::attachments::{
    AttachmentType, Attachments, HasAttachmentLifetime, Holder, index::AttachmentIndex,
};
#[cfg(test)]
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
#[cfg(test)]
use {
    crate::game::server_side::native_projectiles::impact_probe::{Action, with_probe},
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
};
#[cfg(test)]
pub(crate) static VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "projectile_lifetime",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync_codec: None,
};

#[cfg(test)]
fn spawn_random() -> sunrise_core::random::EntityRandom {
    sunrise_core::random::EntityRandom::own(sunrise_core::random::LegacyRandom::new(0))
}

#[cfg(test)]
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

#[cfg(any(test, feature = "parity-fixtures"))]
fn wire_id(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    key: sunrise_sim::store::key::EntityKey,
) -> u32 {
    lp.common.lv.store.base(key).unwrap().id.get()
}

#[cfg(test)]
fn key_at_x(lp: &sunrise_gameplay::game::server_side::ServerTurn, x: f64) -> EntityKey {
    lp.common
        .lv
        .bodies
        .projectiles
        .iter()
        .map(|(key, _)| key)
        .find(|key| lp.common.lv.store.base(*key).unwrap().position().x == x)
        .unwrap()
}

#[cfg(test)]
pub(crate) struct BoundProjectiles {
    pub(crate) _values: [Attachments; 2],
    pub(crate) index: Arc<Mutex<AttachmentIndex<mod_api::EntityRef>>>,
    pub(crate) registrations: [sunrise_mod_runtime::attachments::AttachmentRegistration; 2],
}

#[cfg(test)]
impl BoundProjectiles {
    pub(crate) fn bind_two(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        keys: [EntityKey; 2],
    ) -> Self {
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let mut values = [Attachments::default(), Attachments::default()];
        let registrations = std::array::from_fn(|i| {
            let id = lp.common.lv.store.base(keys[i]).unwrap().id;
            let holder = mod_api::EntityRef::new(
                game.native_lifecycle.epoch().unwrap(),
                id,
                mod_api::Incarnation::ENTITY,
            );
            VALUE
                .set(&mut values[i], Holder::Entity(id.get()), 10 + i as i32)
                .unwrap();
            let p = lp.common.lv.bodies.projectiles.get_mut(keys[i]).unwrap();
            p.attachment_lifetime().bind(&mut values[i], &index, holder);
            p.attachment_lifetime().registration().unwrap()
        });
        Self {
            _values: values,
            index,
            registrations,
        }
    }
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct Observed {
    pub(in crate::game) impacts: Vec<u32>,
    pub(in crate::game) spawned: bool,
    pub(in crate::game) buffered: bool,
    pub(in crate::game) remove: Option<u32>,
}

#[cfg(test)]
pub(crate) struct CancelImpacts(pub(crate) Arc<Mutex<Observed>>);

#[cfg(test)]
#[mod_api::__subscriptions]
impl Hooks for CancelImpacts {
    fn vanilla_game_event(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::VanillaGameEventEvent<'_>,
    ) -> Flow {
        if event.event == "minecraft:projectile_shoot" {
            let mut observed = self.0.lock().unwrap();
            if !observed.buffered {
                // Shoot events fire after settlement while the tick batch is taken.
                if let Some(level) = host.level(event.dimension) {
                    let _ = level.summon(
                        host,
                        "minecraft:snowball",
                        [9.5, 70.0, 0.5],
                        Default::default(),
                    );
                }
                observed.buffered = true;
            }
        }
        Flow::Continue
    }

    fn projectile_impact(
        &self,
        host: &mut dyn ServerHost,
        event: &mut ProjectileImpactEvent<'_>,
    ) -> Flow {
        let mut observed = self.0.lock().unwrap();
        observed.impacts.push(event.projectile);
        if !observed.spawned {
            // The projectile is installed even though summon has no projectile return target.
            if let Some(level) = host.level(event.dimension) {
                let _ = level.summon(
                    host,
                    "minecraft:snowball",
                    [8.5, 70.0, 0.5],
                    Default::default(),
                );
            }
            observed.spawned = true;
        }
        if observed.remove == Some(event.projectile) {
            let entity = host.entity(event.projectile).unwrap();
            assert!(entity.discard(host));
        }
        Flow::Cancel
    }
}

#[cfg(test)]
pub(crate) fn with_batch(
    remove: bool,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, [u32; 3], u32, u32),
) {
    let observed = Arc::new(Mutex::new(Observed::default()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "cancel-projectile-batch",
        Box::new(CancelImpacts(observed.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            let key = ("test".into(), "projectile_lifetime".into());
            let (ids, bound, before, spawned, buffered) = game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(2, 64, 0, stone).unwrap();
                // Snowballs leave on impact; arrows stay in their slot, stuck in the wall.
                // The third projectile misses, so its survivor order must be preserved.
                let added = [
                    ProjectileKind::Snowball,
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    ProjectileKind::Snowball,
                ]
                .into_iter()
                .enumerate()
                .map(|(i, kind)| {
                    let x = if i == 2 { 5.5 } else { 0.5 };
                    let p = Projectile::new(kind, Vec3::new(x, 64.5, 0.5), None);
                    game.add_projectile(
                        lp,
                        p,
                        Vec3::new(3.0, 0.0, 0.0),
                        sunrise_sim::save::Constructed::from_random(spawn_random()),
                    )
                    .unwrap()
                })
                .collect::<Vec<_>>();
                let ids: [u32; 3] = std::array::from_fn(|i| added[i].1);
                let bound = BoundProjectiles::bind_two(game, lp, [added[0].0, added[1].0]);
                let index = &bound.index;
                let before = index.lock().unwrap().snapshot(&key);
                assert_eq!(before.len(), 2);
                observed.lock().unwrap().remove = remove.then_some(ids[1]);
                game.start_audio_capture();
                game.tick_projectiles(lp).unwrap();
                assert!(
                    game.server
                        .pending_sounds
                        .iter()
                        .all(|sound| { sound.event != "minecraft:entity.arrow.hit" })
                );
                game.stop_audio_capture();
                assert_eq!(index.lock().unwrap().snapshot(&key).len(), 2);
                for (id, original) in ids[..2].iter().zip(&bound.registrations) {
                    let key = entity_key(lp, *id).unwrap();
                    let current = lp
                        .common
                        .lv
                        .bodies
                        .projectiles
                        .get_mut(key)
                        .unwrap()
                        .attachment_lifetime()
                        .registration()
                        .unwrap();
                    assert!(original.same_registration(&current));
                }
                let observed = observed.lock().unwrap().clone();
                assert_eq!(observed.impacts, [ids[0], ids[1]]);
                assert!(observed.spawned && observed.buffered);
                let spawned = wire_id(lp, key_at_x(lp, 8.5));
                let buffered_key = key_at_x(lp, 9.5);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get(buffered_key)
                        .unwrap()
                        .age,
                    0
                );
                let buffered = wire_id(lp, buffered_key);
                (ids, bound, before, spawned, buffered)
            });
            test(game, ids, spawned, buffered);
            let index = &bound.index;
            game.with_turn(|_, lp| {
                assert_eq!(
                    index.lock().unwrap().snapshot(&key).len(),
                    if remove { 1 } else { 2 }
                );
                lp.common.lv.bodies.projectiles = Default::default();
                assert!(index.lock().unwrap().snapshot(&key).is_empty());
                assert!(
                    before
                        .iter()
                        .all(|row| matches!(row.entry.read(&VALUE), Ok(10 | 11)))
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn no_impact_expiration_retires_only_the_expired_owner() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let ids = [(5999, 0.5), (0, 5.5)].map(|(age, x)| {
                let mut p =
                    Projectile::new(ProjectileKind::Snowball, Vec3::new(x, 70.0, 0.5), None);
                p.age = age;
                game.add_projectile(
                    lp,
                    p,
                    Vec3::new(0.25, 0.0, 0.0),
                    sunrise_sim::save::Constructed::from_random(spawn_random()),
                )
                .unwrap()
                .1
            });
            let keys = ids.map(|id| entity_key(lp, id).unwrap());
            let bound = BoundProjectiles::bind_two(game, lp, keys);
            let key = ("test".into(), "projectile_lifetime".into());
            let before = bound.index.lock().unwrap().snapshot(&key);
            assert_eq!(before.len(), 2);
            game.tick_projectiles(lp).unwrap();
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .projectiles
                    .iter()
                    .map(|(key, _)| wire_id(lp, key))
                    .collect::<Vec<_>>(),
                [ids[1]]
            );
            assert_eq!(lp.common.lv.bodies.projectiles.get(keys[1]).unwrap().age, 1);
            let current = lp
                .common
                .lv
                .bodies
                .projectiles
                .get_mut(keys[1])
                .unwrap()
                .attachment_lifetime()
                .registration()
                .unwrap();
            assert!(bound.registrations[1].same_registration(&current));
            let after = bound.index.lock().unwrap().snapshot(&key);
            assert_eq!(after.len(), 1);
            assert_eq!(after[0].entry.read(&VALUE), Ok(&11));
            lp.common.lv.bodies.projectiles = Default::default();
            assert!(bound.index.lock().unwrap().snapshot(&key).is_empty());
            assert!(
                before
                    .iter()
                    .all(|row| matches!(row.entry.read(&VALUE), Ok(10 | 11)))
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn canceled_impacts_keep_projectile_batch_joins_and_survivor_order() {
    if run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::canceled_impacts_keep_projectile_batch_joins_and_survivor_order",
        "SUNRISE_PROJECTILE_BATCH_CASE",
        &["cancel"],
    ) {
        return;
    }
    with_batch(false, |game, ids, spawned, buffered| {
        game.with_turn(|_game, lp| {
            // The replayed snowball is appended; the arrow keeps its original slot.
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .projectiles
                    .iter()
                    .map(|(key, _)| wire_id(lp, key))
                    .collect::<Vec<_>>(),
                [buffered, ids[1], ids[2], spawned, ids[0]]
            );
            for id in ids {
                let key = entity_key(lp, id).unwrap();
                let p = lp.common.lv.bodies.projectiles.get(key).unwrap();
                assert_eq!(p.age, 1);
                assert!(lp.common.lv.store.base(key).unwrap().position().x > 2.0);
                assert!(!p.stuck);
            }
            let snowball = entity_key(lp, ids[0]).unwrap();
            let p = lp.common.lv.bodies.projectiles.get_mut(snowball).unwrap();
            assert!(p.has_been_shot);
            assert!(p.take_shoot_event().is_none());
            let fresh = entity_key(lp, spawned).unwrap();
            assert_eq!(lp.common.lv.bodies.projectiles.get(fresh).unwrap().age, 0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_projectile_removed_in_its_impact_hook_stays_removed_after_replay() {
    if run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::a_projectile_removed_in_its_impact_hook_stays_removed_after_replay",
        "SUNRISE_PROJECTILE_BATCH_CASE",
        &["discard"],
    ) {
        return;
    }
    with_batch(true, |game, ids, spawned, buffered| {
        game.with_turn(|game, lp| {
            assert!(game.entity(lp, ids[1]).is_none());
            let discarded = entity_key(lp, ids[1]).unwrap();
            assert_eq!(
                lp.common.lv.store.base(discarded).unwrap().position().x,
                2.0,
                "discard must not replay the flight"
            );
            game.native_removals_flush(lp);
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .projectiles
                    .iter()
                    .map(|(key, _)| wire_id(lp, key))
                    .collect::<Vec<_>>(),
                [buffered, ids[2], spawned, ids[0]]
            );
            game.tick_projectiles(lp).unwrap();
            assert!(entity_key(lp, ids[1]).is_none());
        });
    });
}

#[cfg(test)]
pub(crate) fn terminal_egg(action: Action, abort: bool) {
    use sunrise_core::random::{LegacyRandom, LevelRandom};

    with_probe(action, true, |game, observed| {
        game.with_turn(|game, lp| {
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common.lv.world.set(2, 64, 0, stone).unwrap();
            let egg = Projectile::new(ProjectileKind::Egg, Vec3::new(0.5, 64.5, 0.5), None);
            let (egg_key, egg_id) = game
                .add_projectile(
                    lp,
                    egg,
                    Vec3::new(3.0, 0.0, 0.0),
                    sunrise_sim::save::Constructed::from_random(spawn_random()),
                )
                .unwrap();
            let handle = game.entity(lp, egg_id).unwrap();
            game.native_joins_skip(lp);
            game.start_audio_capture();
            *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(4135));
            let random = lp.common.lv.world.random.get().state();
            game.tick_projectiles(lp).unwrap();
            game.native_leaves_flush(lp);
            {
                let hits = observed.hits.lock().unwrap();
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].projectile, egg_id);
                assert_eq!(hits[0].kind, "minecraft:egg");
                assert_eq!(hits[0].block, [2, 64, 0]);
            }
            assert_eq!(observed.lands.load(Ordering::Relaxed), 0);
            assert_eq!(observed.deaths.load(Ordering::Relaxed), 0);
            assert!(lp.lv.lan_queues.entity_events.is_empty());
            assert!(game.server.pending_sounds.is_empty());
            game.stop_audio_capture();
            assert_eq!(lp.common.lv.world.random.get().state(), random);
            assert_eq!(lp.common.lv.bodies.mobs.iter().len(), 0);
            if abort {
                assert!(observed.leaves.lock().unwrap().is_empty());
                assert_eq!(game.entity(lp, egg_id), Some(handle));
                let egg = lp.common.lv.bodies.projectiles.get(egg_key).unwrap();
                assert_eq!(egg.age, 1);
                assert!(
                    lp.common.lv.store.base(egg_key).unwrap().position().x > 2.0,
                    "cancel alone flies through the block"
                );
            } else {
                assert!(game.entity_position(lp, handle).is_none());
                assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), 0);
                game.tick_projectiles(lp).unwrap();
                game.native_leaves_flush(lp);
                assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), 0);
                assert_eq!(*observed.leaves.lock().unwrap(), [egg_id]);
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn discarding_an_egg_during_impact_skips_the_hit_and_replay() {
    if !run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::discarding_an_egg_during_impact_skips_the_hit_and_replay",
        "SUNRISE_PROJECTILE_BATCH_CASE",
        &["egg-discard"],
    ) {
        terminal_egg(Action::DiscardAndCancel, false);
    }
}

#[test]
#[ignore = "daily"]
fn aborting_an_impact_discard_keeps_the_same_egg_in_flight() {
    if !run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::aborting_an_impact_discard_keeps_the_same_egg_in_flight",
        "SUNRISE_PROJECTILE_BATCH_CASE",
        &["egg-abort"],
    ) {
        terminal_egg(Action::AbortDiscard, true);
    }
}

#[test]
#[ignore = "daily"]
fn two_discarded_eggs_leave_once_without_dying() {
    if run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::two_discarded_eggs_leave_once_without_dying",
        "SUNRISE_PROJECTILE_BATCH_CASE",
        &["two-discards"],
    ) {
        return;
    }
    with_probe(Action::Discard, true, |game, observed| {
        game.with_turn(|game, lp| {
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common.lv.world.set(2, 64, 0, stone).unwrap();
            let added = [(); 2].map(|()| {
                let egg = Projectile::new(ProjectileKind::Egg, Vec3::new(0.5, 64.5, 0.5), None);
                game.add_projectile(
                    lp,
                    egg,
                    Vec3::new(3.0, 0.0, 0.0),
                    sunrise_sim::save::Constructed::from_random(spawn_random()),
                )
                .unwrap()
            });
            let handles = added.map(|(_, id)| game.entity(lp, id).unwrap());
            game.native_joins_skip(lp);
            game.tick_projectiles(lp).unwrap();
            assert!(
                handles
                    .into_iter()
                    .all(|egg| game.entity_position(lp, egg).is_none())
            );
            assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), 2);
            game.native_leaves_flush(lp);
            assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), 0);
            assert_eq!(*observed.leaves.lock().unwrap(), [added[0].1, added[1].1]);
            assert_eq!(observed.deaths.load(Ordering::Relaxed), 0);
            assert_eq!(observed.lands.load(Ordering::Relaxed), 0);
        });
    });
}

#[cfg(test)]
pub(crate) fn shoot_arrow_at_wall(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    wall_x: i32,
    start_x: f64,
) -> u32 {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(wall_x, 64, 0, stone).unwrap();
    let arrow = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::new(start_x, 64.5, 0.5),
        None,
    );
    let (_, id) = game
        .add_projectile(
            lp,
            arrow,
            Vec3::new(3.0, 0.0, 0.0),
            sunrise_sim::save::Constructed::from_random(spawn_random()),
        )
        .unwrap();
    game.native_joins_skip(lp);
    game.tick_projectiles(lp).unwrap();
    id
}

#[test]
#[ignore = "daily"]
fn an_arrow_lands_before_its_first_shot_event_at_the_backed_off_position() {
    const CASE: &str = "SUNRISE_PROJECTILE_BATCH_CASE";
    if run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::an_arrow_lands_before_its_first_shot_event_at_the_backed_off_position",
        CASE,
        &["allow", "no-impacts"],
    ) {
        return;
    }
    let hears = std::env::var(CASE).as_deref() == Ok("allow");
    with_probe(Action::Allow, hears, |game, observed| {
        game.with_turn(|game, lp| {
            shoot_arrow_at_wall(game, lp, 2, 0.5);
            assert_eq!(observed.hits.lock().unwrap().len(), usize::from(hears));
            assert_eq!(
                *observed.game_events.lock().unwrap(),
                [
                    ("land", [2.5, 64.5, 0.5]),
                    ("shoot", [2.0 - f64::from(0.05_f32), 64.5, 0.5])
                ],
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_arrow_files_both_section_crossings_at_a_section_edge_wall() {
    if run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::an_arrow_files_both_section_crossings_at_a_section_edge_wall",
        "SUNRISE_PROJECTILE_BATCH_CASE",
        &["wall-at-section-edge"],
    ) {
        return;
    }
    with_probe(Action::Allow, true, |game, observed| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((1, 0), Arc::new(Chunk::empty(1, 0)));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(sunrise_core::position::ChunkPos::new(1, 0))
                .unwrap();
            let id = shoot_arrow_at_wall(game, lp, 16, 14.5);
            assert_eq!(observed.hits.lock().unwrap()[0].at, [16.0, 64.5, 0.5]);
            assert_eq!(
                *observed.sections.lock().unwrap(),
                [(id, [0, 4, 0], [1, 4, 0]), (id, [1, 4, 0], [0, 4, 0])],
            );
            assert_eq!(
                lp.common
                    .lv
                    .store
                    .base(entity_key(lp, id).unwrap())
                    .unwrap()
                    .position()
                    .x,
                16.0 - f64::from(0.05_f32)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn wind_charges_retrace_only_after_gameplay_breaks_a_vehicle() {
    const CASE: &str = "SUNRISE_PROJECTILE_BATCH_CASE";
    if run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::wind_charges_retrace_only_after_gameplay_breaks_a_vehicle",
        CASE,
        &[
            "allow",
            "no-impacts",
            "cancel-second",
            "miss",
            "discard-target",
        ],
    ) {
        return;
    }
    let case = std::env::var(CASE).unwrap();
    let action = match case.as_str() {
        "discard-target" => Action::DiscardTarget(71),
        "cancel-second" => Action::CancelTarget(72),
        _ => Action::Allow,
    };
    let (charges, boats, drops, survivors, bursts, targets): (_, _, _, _, _, &[u32]) =
        match case.as_str() {
            "miss" => (6, 0, 1, 1, 5, &[71; 5]),
            "discard-target" => (2, 1, 0, 2, 0, &[71]),
            "cancel-second" => (10, 1, 1, 5, 5, &[71, 71, 71, 71, 71, 72, 72, 72, 72, 72]),
            "no-impacts" => (10, 0, 2, 0, 10, &[]),
            _ => (10, 0, 2, 0, 10, &[71, 71, 71, 71, 71, 72, 72, 72, 72, 72]),
        };
    with_probe(action, case != "no-impacts", |game, observed| {
        game.with_turn(|game, lp| {
            // Five hits break a boat, as in the vehicle parity harness. Stagger the pair so
            // the reflight must update both the target and the contact coordinates.
            for (id, y) in [(71, 64.0), (72, 63.875)]
                .into_iter()
                .take(if case == "miss" { 1 } else { 2 })
            {
                let at = Vec3::new(8.5, y, 0.5);
                let boat = sunrise_gameplay_common::game::boats_common::Boat::new(
                    Arc::from("oak"),
                    at,
                    0.0,
                );
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    boat.kind(),
                    [0, 0, 0, id as i32],
                    at,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_boat(lp, base, ColdBase::new(), boat);
            }
            let mut charge_ids = Vec::new();
            for _ in 0..charges {
                let mut p = Projectile::new(
                    ProjectileKind::BreezeWindCharge,
                    Vec3::new(8.5, 64.8, 0.5),
                    None,
                );
                p.acceleration = 0.0;
                let (_, id) = game
                    .add_projectile(
                        lp,
                        p,
                        Vec3::new(0.0, -0.5, 0.0),
                        sunrise_sim::save::Constructed::from_random(spawn_random()),
                    )
                    .unwrap();
                charge_ids.push(id);
            }
            game.native_joins_skip(lp);
            game.tick_projectiles(lp).unwrap();
            game.native_removals_flush(lp);
            let hits = observed.hits.lock().unwrap();
            assert_eq!(hits.len(), targets.len());
            for (i, (hit, target)) in hits.iter().zip(targets).enumerate() {
                assert_eq!(hit.projectile, charge_ids[i]);
                assert_eq!(hit.entity, Some(*target));
                assert_eq!(hit.entity_kind, "minecraft:oak_boat");
                assert_eq!(hit.projectile_pos, hit.at);
            }
            if hits.len() == 10 {
                assert!(hits[5].at[1] < hits[0].at[1], "the second boat is lower");
            }
            assert_eq!(observed.bursts.load(Ordering::Relaxed), bursts);
            assert_eq!(lp.common.lv.bodies.boats.iter().len(), boats);
            if boats == 1 {
                let (boat_key, boat) = lp.common.lv.bodies.boats.iter().next().unwrap();
                assert_eq!(wire_id(lp, boat_key), 72);
                assert_eq!(boat.damage, 0.0);
            }
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .filter(|(_, drop)| &*drop.stack.item == "minecraft:oak_boat")
                    .map(|(_, drop)| drop.stack.count)
                    .sum::<u32>(),
                drops
            );
            assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), survivors);
            let at = if case == "discard-target" {
                hits[0].at
            } else {
                [8.5, 64.8 - 0.5, 0.5]
            };
            for (key, charge) in lp.common.lv.bodies.projectiles.iter() {
                assert_eq!(charge.age, 1);
                assert_eq!(
                    lp.common
                        .lv
                        .store
                        .base(key)
                        .unwrap()
                        .position()
                        .components(),
                    at
                );
            }
        })
    });
}

/// A subscriber that was off when the tick began and is turned on by a section callback during
/// it hears the flights that follow: the live loop asks `native_hears_impacts` at each flight,
/// not once for the family.
#[test]
#[ignore = "daily"]
fn a_subscriber_enabled_by_a_section_callback_hears_the_flights_after_it() {
    struct Counter(Arc<Mutex<Vec<u32>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Counter {
        fn projectile_impact(
            &self,
            _: &mut dyn ServerHost,
            event: &mut ProjectileImpactEvent<'_>,
        ) -> Flow {
            self.0.lock().unwrap().push(event.projectile);
            Flow::Continue
        }
    }
    struct Trigger(Arc<std::sync::atomic::AtomicUsize>);
    #[mod_api::__subscriptions]
    impl Hooks for Trigger {
        fn entity_entering_section(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::EntityEnteringSectionEvent,
        ) {
            self.0.fetch_add(1, Ordering::SeqCst);
            mod_api::__private::set_mod_enabled("reenabled-counter", true);
        }
    }
    if run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::a_subscriber_enabled_by_a_section_callback_hears_the_flights_after_it",
        "SUNRISE_PROJECTILE_REENABLE_CASE",
        &["off"],
    ) {
        return;
    }
    let crossings = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let heard: Arc<Mutex<Vec<u32>>> = Arc::default();
    let mut arrow_ids = [0u32; 2];
    let mods: mod_api::Mods = vec![
        mod_api::ModEntry::new("reenabled-counter", Box::new(Counter(heard.clone()))),
        mod_api::ModEntry::new("section-trigger", Box::new(Trigger(crossings.clone()))),
    ]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                for chunk in [(0, 0), (1, 0)] {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert(chunk, Arc::new(Chunk::empty(chunk.0, chunk.1)));
                    lp.common
                        .lv
                        .block_ticks
                        .add_empty_chunk(sunrise_core::position::ChunkPos::new(chunk.0, chunk.1))
                        .unwrap();
                }
                game.build_registries();
                game.set_allow_commands(true);
                assert!(game.run_command(lp, "forceload add 0 0"));
                assert!(game.run_command(lp, "forceload add 16 0"));
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_client::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(0.5, 64.0, 8.5),
                    ));
                crate::game::native_entity_refs::tests::bind_local_player(game, lp, 7, 7);
                game.server.next_entity = 100;
                assert!(mod_api::__private::set_mod_enabled(
                    "reenabled-counter",
                    false
                ));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                // Arrow 1 crosses into the next section; arrow 2 lands on a wall in the first.
                lp.common.lv.world.set(2, 64, 0, stone).unwrap();
                for (slot, start) in [14.5, 0.5].into_iter().enumerate() {
                    let arrow = Projectile::new(
                        ProjectileKind::Arrow {
                            base_damage: 2.0,
                            critical: false,
                            effect: None,
                        },
                        Vec3::new(start, 64.5, 0.5),
                        None,
                    );
                    arrow_ids[slot] = game
                        .add_projectile(
                            lp,
                            arrow,
                            Vec3::new(3.0, 0.0, 0.0),
                            sunrise_sim::save::Constructed::from_random(spawn_random()),
                        )
                        .unwrap()
                        .1;
                }
                game.native_joins_skip(lp);
                game.tick_projectiles(lp).unwrap();
            });
        });
    });
    assert!(
        crossings.load(Ordering::SeqCst) > 0,
        "a section callback ran"
    );
    // The counter was off when the tick began and the callback switched it on: it hears the
    // flight after the callback, and only that one.
    assert_eq!(*heard.lock().unwrap(), [arrow_ids[1]]);
}

#[derive(Default)]
pub(crate) struct WindContinuationObserved {
    pub(in crate::game) launches: Mutex<Vec<u32>>,
    pub(in crate::game) alone_ticks: Mutex<Vec<u32>>,
    pub(in crate::game) buffered: Mutex<bool>,
}

pub(crate) struct WindContinuationObserver {
    pub(crate) spawn_on_shoot: bool,
    pub(crate) observed: Arc<WindContinuationObserved>,
}

#[mod_api::__subscriptions]
impl Hooks for WindContinuationObserver {
    fn entity_tick_post(
        &self,
        _: mod_api::HostSide<'_>,
        event: &mut mod_api::EntityTickPostEvent<'_>,
    ) {
        self.observed.alone_ticks.lock().unwrap().push(event.entity);
    }

    fn entity_join_level(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityJoinLevelEvent<'_>,
    ) -> Flow {
        if host.projectile(event.subject).is_some() {
            self.observed
                .launches
                .lock()
                .unwrap()
                .push(event.subject.id().get());
        }
        Flow::Continue
    }

    fn vanilla_game_event(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::VanillaGameEventEvent<'_>,
    ) -> Flow {
        if self.spawn_on_shoot && event.event == "minecraft:projectile_shoot" {
            let mut buffered = self.observed.buffered.lock().unwrap();
            if !*buffered {
                // Spawns mid-walk: the tick list appends it after the survivors.
                if let Some(level) = host.level(event.dimension) {
                    let _ = level.summon(
                        host,
                        "minecraft:snowball",
                        [12.5, -55.0, 8.5],
                        Default::default(),
                    );
                }
                *buffered = true;
            }
        }
        Flow::Continue
    }
}

pub(crate) fn load_wind_continuation_witness_26_3() -> String {
    let raw = std::env::var_os("SUNRISE_WIND_CONTINUATION_WITNESS").unwrap_or_else(|| {
        panic!(
            "SUNRISE_WIND_CONTINUATION_WITNESS is unset; run tools/test_bounced_projectile_tick_order_parity.py"
        )
    });
    let path = std::path::PathBuf::from(raw);
    let path = if path.is_dir() {
        path.join("wind_charge_continuation_tick_order.txt")
    } else {
        path
    };
    std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "failed to read witness {} (run tools/test_bounced_projectile_tick_order_parity.py): {e}",
            path.display()
        )
    })
}

pub(crate) fn wind_continuation_witness_row_26_3<'a>(
    witness: &'a str,
    tick: usize,
    tag: &str,
) -> &'a str {
    let prefix = format!("tick {tick} {tag} ");
    let line = witness
        .lines()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("missing 26.3 witness row for {prefix}"));
    &line[prefix.len()..]
}

pub(crate) fn wind_continuation_witness_26_3(
    witness: &str,
    tick: usize,
    tag: &str,
) -> Option<([f64; 3], [f64; 3])> {
    let rest = wind_continuation_witness_row_26_3(witness, tick, tag);
    if rest == "gone" {
        return None;
    }
    let rest = rest.strip_prefix("pos ").expect("pos prefix");
    let (pos_str, mot_str) = rest.split_once(" motion ").expect("motion separator");
    let parse3 = |s: &str| {
        let mut it = s
            .split_whitespace()
            .map(|n| n.parse::<f64>().expect("witness float"));
        [it.next().unwrap(), it.next().unwrap(), it.next().unwrap()]
    };
    Some((parse3(pos_str), parse3(mot_str)))
}

pub(crate) fn wind_continuation_boat_witness_26_3(
    witness: &str,
    tick: usize,
    tag: &str,
) -> Option<f32> {
    let rest = wind_continuation_witness_row_26_3(witness, tick, tag);
    if rest == "gone" {
        return None;
    }
    let damage = rest
        .strip_prefix("alive damage ")
        .expect("alive damage prefix")
        .parse::<f32>()
        .expect("witness boat damage float");
    Some(damage)
}

pub(crate) fn assert_boat_matches_witness(
    witness: &str,
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    tick: usize,
    tag: &str,
) {
    let actual = lp
        .common
        .lv
        .bodies
        .boats
        .iter()
        .find(|(key, _)| wire_id(lp, *key) == 71)
        .map(|(_, b)| b.damage);
    let expected = wind_continuation_boat_witness_26_3(witness, tick, tag);
    assert_eq!(
        actual.map(f32::to_bits),
        expected.map(f32::to_bits),
        "tick {tick} {tag}: boat state got {actual:?} expected {expected:?}"
    );
    assert_eq!(
        lp.common.lv.bodies.boats.iter().len(),
        usize::from(expected.is_some()),
        "tick {tick} {tag}: boat count mismatch"
    );
}

pub(crate) fn assert_vec3_bits(actual: Vec3, expected: [f64; 3], label: &str) {
    for (axis, (got, want)) in actual.components().into_iter().zip(expected).enumerate() {
        assert_eq!(
            got.to_bits(),
            want.to_bits(),
            "{label} axis {axis}: got {got} expected {want}"
        );
    }
}

#[test]
#[ignore = "run by tools/test_bounced_projectile_tick_order_parity.py"]
fn continuing_wind_charge_keeps_tick_order_and_skips_relaunch_in_batched_pass() {
    run_continuing_wind_charge_keeps_tick_order_and_skips_relaunch_in_batched_pass();
}

pub(crate) use crate::game::server_side::creatures_server::projectile_batch_tests::run_continuing_wind_charge_keeps_tick_order_and_skips_relaunch_in_batched_pass;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
