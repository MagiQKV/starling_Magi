//! `/kill` on a mob: `LivingEntity.kill` hurts it with `genericKill`, so
//! `LivingEntity.die` runs before the command returns and posts
//! `gameEvent(ENTITY_DIE)` at the mob (tools/test_kill_die_vibration_parity.py
//! measures the same on vanilla 26.3: the sensor's listener holds the event
//! before any world tick).
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
#[cfg(test)]
use sunrise_sim::mobs::Who;

#[cfg(test)]
pub(crate) const PIG: &str = "00000251-0000-0000-0000-000000000001";

pub(crate) fn game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.load_server_loot();
            game.set_allow_commands(true);
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "fill 0 99 0 15 99 15 stone"));
            // The sensor joins the listeners through the level's own index.
            game.sculk_prepare(lp);
            assert!(game.run_command(lp, "setblock 8 100 8 sculk_sensor"));
            game.sculk_sync_index(lp);
            assert!(game.run_command(
                lp,
                "summon pig 5.5 100 8.5 {NoAI:1b,NoGravity:1b,PersistenceRequired:1b,UUID:[I;593,0,0,1]}"
            ));
        });
        test(game);
    });
}

/// The live entity `id` names in this level.
#[cfg(test)]
fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

/// Runs `command`: whether it succeeded and what it said.
#[cfg(test)]
pub(crate) fn run(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) -> (bool, Vec<String>) {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, command);
    let said = game.server.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter()
            .map(sunrise_game_data::text::Text::plain)
            .collect(),
    )
}

/// The `entity_die` events posted while `f` runs.
#[cfg(test)]
pub(crate) fn deaths(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    f: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) -> Vec<([f64; 3], Option<Who>)> {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|events| *events.borrow_mut() = Some(Vec::new()));
    f(game);
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS.with(|events| {
        events
            .borrow_mut()
            .take()
            .unwrap()
            .into_iter()
            .filter(|e| e.0 == "minecraft:entity_die")
            .map(|e| (e.1, e.2))
            .collect()
    })
}

#[test]
#[ignore = "daily"]
fn a_killed_stand_keeps_its_source_in_the_sensor() {
    game(|game| {
        game.with_turn(|game, lp| {
            assert!(game.run_command(
                lp,
                "summon armor_stand 6.5 100 8.5 {NoGravity:1b,UUID:[I;593,0,0,2]}"
            ));
            let stand = lp
                .common
                .lv
                .bodies
                .armor_stands
                .iter()
                .map(|(key, _)| key)
                .last()
                .and_then(|key| lp.common.lv.store.base(key))
                .unwrap()
                .id
                .get();
            assert!(game.run_command(lp, "kill 00000251-0000-0000-0000-000000000002"));
            assert!(!lp.common.lv.bodies.armor_stands.iter().any(|(key, _)| {
                lp.common
                    .lv
                    .store
                    .base(key)
                    .is_some_and(|base| base.id.get() == stand)
            }));
            let Some(sunrise_level::containers::BlockEntity::Sculk(sensor)) =
                lp.common.lv.world.block_entities.get(&(8, 100, 8))
            else {
                panic!("sensor missing");
            };
            let (event, _) = sensor.vibration.selector.current().unwrap();
            assert_eq!(
                event.source,
                Some(sunrise_game_data::who::EventSource::Entity(stand))
            );
            assert_eq!(event.source_uuid, Some([593, 0, 0, 2]));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_killed_mob_posts_its_death_before_the_command_returns() {
    game(|game| {
        game.with_turn(|game, lp| {
            let pig = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .find(|(_, m)| m.species() == sunrise_sim::mobs::Species::Pig)
                .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
                .unwrap();
            let time = game.level_data.game_time;
            let (_, said) = run(game, lp, "data get block 8 100 8 listener");
            assert!(
                said.concat().contains("{tick: -1L}"),
                "nothing selected yet: {said:?}"
            );
            // A kill that finds no one posts nothing.
            let none = deaths(game, |g| {
                assert!(!run(g, lp, "kill @e[type=pig,tag=h251_none]").0);
            });
            assert_eq!(none, []);
            let posted = deaths(game, |g| {
                assert_eq!(
                    run(g, lp, &format!("kill {PIG}")),
                    (true, vec!["Killed Pig".to_owned()])
                );
            });
            assert_eq!(game.level_data.game_time, time, "no world tick ran");
            assert_eq!(
                posted,
                [([5.5, 100.0, 8.5], Some(Who::Mob(pig)))],
                "one death, by the pig"
            );
            assert_eq!(
                sunrise_sim::mobs::mob_synced_ref(
                    &lp.common.lv.store,
                    entity_key(lp, pig).unwrap()
                )
                .unwrap()
                .health(),
                0.0
            );
            // The sensor's listener holds it at the pig, before any tick.
            let (_, said) = run(game, lp, "data get block 8 100 8 listener.selector.event");
            let said = said.concat();
            assert!(said.contains("minecraft:entity_die"), "{said}");
            assert!(said.contains("[5.5d, 100.0d, 8.5d]"), "{said}");
            // Killed again: no second hit, no second event.
            let again = deaths(game, |g| assert!(run(g, lp, &format!("kill {PIG}")).0));
            assert_eq!(again, []);
            // The next tick's death phase posts no second event; the body stays.
            let later = deaths(game, |g| g.tick_creature_entities(lp).unwrap());
            assert_eq!(later, [], "no next-tick duplicate");
            assert!(
                entity_key(lp, pig)
                    .and_then(|key| lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(key)
                        .and(lp.common.lv.store.base(key)))
                    .is_some_and(|base| !base.is_removed()),
                "the body stays"
            );
            // The rest of the death still runs once: the pig's loot is on the ground.
            let porkchops =
                |_g: &sunrise_gameplay::game::ServerGame<'_>,
                 lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                    lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .filter(|(_, i)| &*i.stack.item == "minecraft:porkchop")
                        .count()
                };
            assert_eq!(porkchops(game, lp), 1, "its loot dropped");
            let _ = deaths(game, |g| g.tick_creature_entities(lp).unwrap());
            assert_eq!(porkchops(game, lp), 1, "and only once");
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
