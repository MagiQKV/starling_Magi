#![cfg(any(test, feature = "parity-fixtures"))]
#[cfg(test)]
use sunrise_core::geometry::Vec3;
#[cfg(test)]
use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
#[cfg(test)]
use sunrise_gameplay_common::game::tables::GameItems as _;
#[cfg(test)]
use sunrise_sim::mobs::Mob;
#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "tests/villager_witness_tests.rs"]
pub(crate) mod witness_tests;

#[cfg(test)]
pub(crate) mod birth_tests {
    use super::*;
    use mod_api::{
        BabyEntitySpawnEvent, EntityJoinLevelEvent, FinalizeSpawnEvent, Flow, Hooks, Host,
        ServerHost,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use sunrise_sim::mobs::MobEvent;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    const BED: [i32; 3] = [3, 64, 1];

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    fn admit_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        uuid: [i32; 4],
        at: Vec3,
        mob: Mob,
    ) -> EntityKey {
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            uuid,
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob)
    }

    fn parents(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) -> (u32, u32) {
        lp.common.lv.bodies.mobs = Default::default();
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
        let bed = game
            .pack
            .assets
            .registry
            .resolve(&sunrise_world::chunk::BlockState {
                name: "minecraft:red_bed".into(),
                properties: [
                    ("facing".into(), "east".into()),
                    ("occupied".into(), "false".into()),
                    ("part".into(), "head".into()),
                ]
                .into_iter()
                .collect(),
            })
            .unwrap();
        lp.common.lv.world.set(BED[0], BED[1], BED[2], bed).unwrap();
        let kind = game
            .res
            .mob_types()
            .get("minecraft:villager")
            .unwrap()
            .clone();
        let parent = game.server.next_entity + 1;
        let partner = parent + 1;
        game.server.next_entity = partner;
        let mut keys = Vec::new();
        for id in [parent, partner] {
            let mob = Mob::with_random(
                kind.clone(),
                0.0,
                sunrise_core::random::LegacyRandom::new(i64::from(id)),
            );
            keys.push(admit_mob(
                game,
                lp,
                id,
                [0, 0, 0, id as i32],
                Vec3::new(1.5, 64.0, 1.5),
                mob,
            ));
        }
        // The brain has already eaten, selected BED and aged the initiating
        // parent before emitting VillagerBirth; the Game owns the other half.
        lp.common.lv.bodies.mobs.get_mut(keys[0]).unwrap().extra.age = 6000;
        game.native_joins_skip(lp);
        game.start_audio_capture();
        lp.lv.lan_queues.entity_events.clear();
        (parent, partner)
    }

    fn birth(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        parent: u32,
        partner: u32,
    ) {
        game.handle_mob_events(
            lp,
            vec![MobEvent::VillagerBirth {
                parent,
                partner,
                child: Some((BED, Some(2))),
            }],
        )
        .unwrap();
        for id in [parent, partner] {
            let key = entity_key(lp, id).unwrap();
            assert_eq!(lp.common.lv.bodies.mobs.get(key).unwrap().extra.age, 6000);
        }
    }

    fn bed_owners(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
    ) -> Vec<u32> {
        // The same Seen.bed projection supplies the POI ticket searches and
        // take_bed_for_child; no independent reservation exists in the Game.
        lp.common
            .lv
            .bodies
            .mobs
            .iter()
            .filter(|(key, m)| {
                m.seen(
                    lp.common.lv.store.base(*key).unwrap(),
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, *key).unwrap(),
                    &sunrise_sim::mobs::EmptyRides,
                    None,
                    game.items(),
                )
                .bed == Some(BED)
            })
            .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
            .collect()
    }

    struct RejectJoin(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl Hooks for RejectJoin {
        fn entity_join_level(
            &self,
            _: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            assert_eq!(event.kind, "minecraft:villager");
            self.0.fetch_add(1, Ordering::SeqCst);
            Flow::Cancel
        }
    }

    #[test]
    #[ignore = "daily"]
    fn rejected_birth_leaves_bed_free_and_parents_resting() {
        let joins = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "reject-villager-birth",
            Box::new(RejectJoin(joins.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    let (parent, partner) = parents(game, lp);
                    assert!(bed_owners(game, lp).is_empty());
                    birth(game, lp, parent, partner);
                    assert_eq!(joins.load(Ordering::SeqCst), 1);
                    assert_eq!(lp.common.lv.bodies.mobs.iter().len(), 2);
                    assert!(bed_owners(game, lp).is_empty());
                    assert!(lp.lv.lan_queues.entity_events.is_empty());
                });
            });
        });
    }

    fn assert_baby(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        parent: u32,
        partner: u32,
    ) {
        assert_eq!(lp.common.lv.bodies.mobs.iter().len(), 3);
        let (baby_key, baby) = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(key, _)| {
                let id = lp.common.lv.store.base(*key).unwrap().id.get();
                id != parent && id != partner
            })
            .unwrap();
        let baby_id = lp.common.lv.store.base(baby_key).unwrap().id.get();
        assert_eq!(baby.extra.age, -24000);
        assert_eq!(baby.extra.variant, 2);
        assert_eq!(baby.extra.bed, Some(BED));
        assert_eq!(bed_owners(game, lp), vec![baby_id]);
        assert_eq!(lp.lv.lan_queues.entity_events, vec![(baby_id as i32, 12)]);
    }

    #[test]
    #[ignore = "daily"]
    fn untouched_birth_claims_one_bed_and_announces_one_baby() {
        mod_platform::testing::with_mods(Vec::<mod_api::ModEntry>::new().into(), || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    let (parent, partner) = parents(game, lp);
                    assert!(bed_owners(game, lp).is_empty());
                    birth(game, lp, parent, partner);
                    assert_baby(game, lp, parent, partner);
                });
            });
        });
    }

    struct RejectOtherBirthPaths(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl Hooks for RejectOtherBirthPaths {
        fn finalize_spawn(&self, _: &dyn Host, event: &mut FinalizeSpawnEvent<'_>) -> Flow {
            self.0.fetch_add(1, Ordering::SeqCst);
            event.spawn_cancelled = true;
            Flow::Continue
        }

        fn baby_entity_spawn(
            &self,
            _: &mut dyn ServerHost,
            _: &mut BabyEntitySpawnEvent<'_>,
        ) -> Flow {
            self.0.fetch_add(1, Ordering::SeqCst);
            Flow::Cancel
        }
    }

    #[test]
    #[ignore = "daily"]
    fn villager_birth_is_raw_and_does_not_post_the_animal_hook() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "reject-non-villager-birth-paths",
            Box::new(RejectOtherBirthPaths(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    let (parent, partner) = parents(game, lp);
                    birth(game, lp, parent, partner);
                    assert_baby(game, lp, parent, partner);
                    assert_eq!(calls.load(Ordering::SeqCst), 0);
                });
            });
        });
    }
}
