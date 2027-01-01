//! Sniffer digging effects: the `entity_action` a dig posts every ten ticks
//! (`Sniffer.emitDiggingParticles`), the local sounds silence does not mute
//! (`playSearchingSound`, the block's hit sound) and the egg's own-random push
//! (`Sniffer.spawnChildFromBreeding`'s `new ItemEntity(..)`).
use crate::game::server_side::kill_die_vibration_tests::game as sculk_game;
use mod_api::EntityId;
use sunrise_client_gameplay::game::{ClientGame, ClientTurn};
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_gameplay::game::{ServerGame, server_side::ServerTurn};
use sunrise_gameplay_common::game::PlayerMotion;
use sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS;
use sunrise_sim::mobs::Who;
use sunrise_sim::mobs::{Mob, MobSyncedWork, sniffer};
use sunrise_sim::store::occupant::ClientOccupant;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    sculk_game(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(8.5, 100.0, 8.5)));
            lp.common.lv.bodies.mobs = Default::default();
        });
        test(game);
    });
}

const SNIFFER_AT: Vec3 = Vec3::new(8.5, 100.0, 8.5);

/// A digging sniffer at `(8.5, 100, 8.5)`, facing +z, its head above the stone.
fn digging_sniffer(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> (u32, [i32; 3]) {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:sniffer")
        .unwrap()
        .clone();
    let mut m = Mob::new(kind, 0.0);
    sniffer::set_state(&mut m, sniffer::DIGGING);
    let base = EntityBase::new(
        EntityId::new(42).unwrap(),
        m.kind.type_key,
        [0, 0, 0, 42],
        SNIFFER_AT,
        DEFAULT_MAX_AIR,
    );
    let key = game.admit_new_mob(lp, base, ColdBase::new(), m);
    let lv = &lp.common.lv;
    let head = sniffer::head_block(
        lv.bodies.mobs.get(key).unwrap(),
        lv.store.base(key).unwrap(),
    );
    (42, head)
}

/// The same sniffer as a client replica under wire id 42.
fn digging_sniffer_replica(game: &mut ClientGame<'_>, lp: &mut ClientTurn) -> EntityKey {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:sniffer")
        .unwrap()
        .clone();
    let mut m = Mob::new(kind, 0.0);
    sniffer::set_state(&mut m, sniffer::DIGGING);
    let key = game.admit_object_replica(
        lp,
        42,
        m.kind.type_key,
        SNIFFER_AT,
        [0.0, 0.0],
        m.bounds_at(SNIFFER_AT),
    );
    lp.common.lv.bodies.mobs.insert(key, m);
    key
}

fn silence_replica(game: &mut ClientGame<'_>, lp: &ClientTurn, key: EntityKey) {
    let store = &game.client.replica_store;
    let mut work = MobSyncedWork::lend(
        store.base(key).unwrap(),
        store.cold(key).unwrap(),
        store.body(key).unwrap(),
    )
    .unwrap();
    work.set_silent(true);
    let m = lp.common.lv.bodies.mobs.get(key).unwrap();
    let base = *game.client.replica_store.base(key).unwrap();
    let mut edit = game.client.replica_store.edit();
    if let Some(mut synced) = edit.synced(ClientOccupant(key)) {
        work.write_back(m, &base, &mut synced);
    }
    edit.commit();
}

fn set_replica_age(game: &mut ClientGame<'_>, key: EntityKey, age: u32) {
    let mut edit = game.client.replica_store.edit();
    if let Some((mut live, _)) = edit.turn_view(key) {
        *live.tick_count_mut() = age;
    }
    edit.commit();
}

fn posted() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    TEST_POSTED_EVENTS.with(|events| events.borrow().clone().unwrap_or_default())
}

#[test]
#[ignore = "daily"]
fn digging_posts_entity_action_every_ten_ticks_outside_the_dust_window() {
    game(|game| {
        game.with_turn(|game, lp| {
            let (id, head) = digging_sniffer(game, lp);
            let at = [
                head[0] as f64 + 0.5,
                head[1] as f64 + 0.5,
                head[2] as f64 + 0.5,
            ];
            // 0 is the first dig tick, 20 is before the window, 40 inside it and 130
            // after it; 25 is not a tenth tick.
            for age in [0_u32, 20, 40, 130, 25] {
                let key = entity_key(lp, id).unwrap();
                game.with_mob_turn(lp, key, |t| {
                    t.base.tick_count = age;
                    t.mob.anim.states[3].start(0.0);
                });
                TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
                game.tick_sniffer_server(lp);
                let events = posted();
                let action = events
                    .iter()
                    .filter(|(event, ..)| *event == "minecraft:entity_action")
                    .collect::<Vec<_>>();
                if age.is_multiple_of(10) {
                    assert_eq!(
                        action,
                        vec![&("minecraft:entity_action", at, Some(Who::Mob(id)))],
                        "age {age}"
                    );
                } else {
                    assert!(action.is_empty(), "age {age} posted {events:?}");
                }
            }
            TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_silent_sniffer_still_plays_the_local_searching_and_hit_sounds() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            for x in 6..=10 {
                for z in 6..=12 {
                    lp.common.lv.world.set(x, 99, z, stone).unwrap();
                }
            }
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(8.5, 100.0, 8.5)));
            lp.common.lv.bodies.mobs = Default::default();
            let key = digging_sniffer_replica(game, lp);
            silence_replica(game, lp, key);
            set_replica_age(game, key, 20);
            let m = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
            sniffer::set_state(m, sniffer::SEARCHING);
            game.client.audio.0.heard.clear();
            game.tick_sniffer_client(lp);
            assert_eq!(
                game.client
                    .audio
                    .0
                    .heard
                    .get("minecraft:entity.sniffer.searching"),
                Some(&1)
            );
            set_replica_age(game, key, 40);
            let m = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
            sniffer::set_state(m, sniffer::DIGGING);
            m.anim.states[3].start(0.0);
            game.client.audio.0.heard.clear();
            game.tick_sniffer_client(lp);
            assert_eq!(
                game.client.audio.0.heard.get("minecraft:block.stone.hit"),
                Some(&1)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn the_egg_push_comes_from_the_items_own_random() {
    game(|game| {
        game.with_turn(|game, lp| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:sniffer")
                .unwrap()
                .clone();
            let base = EntityBase::new(
                EntityId::new(43).unwrap(),
                kind.type_key,
                [0, 0, 0, 43],
                Vec3::new(8.5, 100.0, 8.5),
                DEFAULT_MAX_AIR,
            );
            let parent = Mob::new(kind, 0.0);
            let mut level = lp.common.lv.world.random.get().clone();
            game.lay_sniffer_egg(lp, &parent, &base);
            let (_, egg) = lp.common.lv.bodies.items.iter().last().unwrap();
            assert_eq!(&*egg.stack.item, "minecraft:sniffer_egg");
            assert_eq!(egg.pickup_delay, 10);
            // `new ItemEntity(level, x, y, z, stack)` draws its motion from the item's
            // random: the level's stream does not move.
            assert_eq!(
                lp.common.lv.world.random.get_mut().next_double(),
                level.next_double()
            );
        });
    });
}
