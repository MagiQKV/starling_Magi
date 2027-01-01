#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::Species;
use sunrise_sim::store::key::EntityKey;

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

#[cfg(test)]
pub(crate) mod tests {

    use super::*;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    use sunrise_level::sculk::Context;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    fn admit_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        mob: Mob,
        at: Vec3,
    ) {
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
    }

    /// The wardens that hear an event are those in the list when it is
    /// posted, however the list changed since the last one.
    #[test]
    #[ignore = "daily"]
    fn wardens_hear_events_however_the_list_changed_between_them() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.sculk_prepare(lp);
                let warden = game
                    .res
                    .mob_types()
                    .get("minecraft:warden")
                    .cloned()
                    .unwrap();
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .cloned()
                    .unwrap();
                let at = |x| sunrise_core::geometry::Vec3::new(x, 100.0, 0.0);
                let post =
                    |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                     lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                        game.post_game_event(
                            lp,
                            "minecraft:explode",
                            [0.5, 100.5, 0.5],
                            Context::default(),
                        );
                        let later = game.level_data.game_time + 1;
                        let heard = |m: &mut Mob| {
                            let warden = m.extra.warden.as_mut()?;
                            let heard = warden.vibration.selector.chosen_candidate(later);
                            warden.vibration = Default::default();
                            heard
                        };
                        let store = &lp.common.lv.store;
                        let mut ids: Vec<u32> = lp
                            .common
                            .lv
                            .bodies
                            .mobs
                            .iter_mut()
                            .filter_map(|(key, m)| {
                                heard(m).map(|_| store.base(key).unwrap().id.get())
                            })
                            .collect();
                        ids.sort_unstable();
                        ids
                    };
                assert_eq!(post(game, lp), [0u32; 0], "nobody to hear it");
                assert_eq!(post(game, lp), [0u32; 0]);

                admit_mob(game, lp, 1, Mob::new(zombie.clone(), 0.0), at(1.0));
                admit_mob(game, lp, 2, Mob::new(warden.clone(), 0.0), at(2.0));
                assert_eq!(post(game, lp), [2], "one that joined since");
                assert_eq!(post(game, lp), [2], "and again with nothing changed");

                admit_mob(game, lp, 3, Mob::new(warden.clone(), 0.0), at(3.0));
                assert_eq!(post(game, lp), [2, 3], "the slots moved");

                let third = game.entity(lp, 3).unwrap();
                assert!(game.entity_remove(lp, third, mod_api::RemovalReason::Discarded));
                game.native_removals_flush(lp);
                assert_eq!(post(game, lp), [2], "one that left");

                // A write that keeps every slot and makes the zombie's a listener.
                let first = entity_key(lp, 1).unwrap();
                *lp.common.lv.bodies.mobs.get_mut(first).unwrap() = Mob::new(warden, 0.0);
                assert_eq!(post(game, lp), [1, 2], "one replaced in its slot");

                game.with_mob_turn(lp, first, |t| {
                    t.mark_removed(sunrise_sim::store::base::RemovalReason::Discarded);
                    t.synced.set_health(0.0);
                })
                .unwrap();
                assert_eq!(post(game, lp), [2], "the dead hear nothing");
            });
        });
    }
}

#[cfg(test)]
pub(crate) mod command_damage_listener_tests {
    use super::*;
    use crate::game::{Settings, load_resources};
    use std::sync::Arc;
    use sunrise_core::position::ChunkPos;
    use sunrise_level::chunk::Chunk;
    use sunrise_level::sculk::Info;
    use {sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress};

    fn selected(
        _game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) -> Option<(Info, i64)> {
        let Some(BlockEntity::Sculk(sensor)) = lp.common.lv.world.block_entities.get(&key) else {
            panic!("actual command-created sensor must be registered");
        };
        sensor.vibration.selector.current
    }

    #[test]
    #[ignore = "daily"]
    fn command_damage_posts_before_teleport_and_deduplicates_the_scan() {
        let root = std::path::PathBuf::from(
            std::env::var_os("SUNRISE_TEST_RESOURCES").expect("prepared resources required"),
        );
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {game.build_registries();
        game.set_allow_commands(true);
        for x in 0..=2 {
            lp.common.lv
                .world
                .chunks
                .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
            lp.common.lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(x, 0))
                .unwrap();
        }
        assert!(game.run_command(lp, "forceload add 0 0 47 15"));
        assert!(game.run_command(lp, "fill 0 199 0 47 199 15 stone"));
        assert_eq!(
            lp.common.lv.world.block(4, 199, 4),
            game.pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
        );
        let origin = (7, 200, 4);
        let destination = (39, 200, 4);
        for (index, accepted) in [true, false].into_iter().enumerate() {
            if index != 0 {
                assert!(game.run_command(lp, "setblock 7 200 4 air strict"));
                assert!(game.run_command(lp, "setblock 39 200 4 air strict"));
            }
            let uuid = format!("00000071-0000-0000-0000-{:012x}", index + 1);
            assert!(game.run_command(lp, &format!(
                "summon pig 4.5 200 4.5 {{UUID:[I;113,0,0,{}],Health:10f,NoAI:1b,NoGravity:1b,Invulnerable:{}b,Motion:[0d,0d,0d]}}",
                index + 1, if accepted {0} else {1},
            )));
            let id = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
                .max()
                .expect("actual summon must create pig");
            assert_eq!(game.uuid_for(lp, id), [113, 0, 0, index as i32 + 1]);
            assert!(game.run_command(lp, "setblock 7 200 4 sculk_sensor strict"));
            assert!(game.run_command(lp, "setblock 39 200 4 sculk_sensor strict"));
            game.sculk_prepare(lp);
            game.sculk_sync_index(lp);
            // Establish the movement-emission snapshot before the teleport,
            // as the real server does on the mob's preceding tick.
            game.tick_mob_sculk_events(lp);
            assert!(selected(game, lp, origin).is_none());
            assert!(selected(game, lp, destination).is_none());
            let before = game.level_data.game_time;
            let key = entity_key(lp, id).unwrap();
            let mob = lp.common.lv.bodies.mobs.get(key).unwrap();
            let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap();
            assert_eq!(mob.species(), Species::Pig);
            assert_eq!(synced.health(), 10.0);
            assert!(synced.no_ai() && synced.no_gravity());
            assert_eq!(
                lp.common.lv.store.base(key).unwrap().position(),
                Vec3::new(4.5, 200.0, 4.5)
            );
            assert_eq!(
                game.run_command(lp, &format!("damage {uuid} 2 minecraft:cactus")),
                accepted
            );
            let mob = lp.common.lv.bodies.mobs.get(key).unwrap();
            assert_eq!(
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap().health(),
                if accepted { 8.0 } else { 10.0 }
            );
            if accepted {
                let (event, tick) =
                    selected(game, lp, origin).expect("accepted command hit must already be heard");
                assert_eq!(event.event, "minecraft:entity_damage");
                assert_eq!(event.pos, [4.5, 200.0, 4.5]);
                assert_eq!(
                    event.source,
                    Some(sunrise_game_data::who::EventSource::Mob(id))
                );
                assert_eq!(tick, before);
                assert_eq!(
                    lp.lv.sculk.damaged.get(&id).copied(),
                    mob.last_damage.map(|(_, tick)| tick)
                );
            } else {
                assert!(selected(game, lp, origin).is_none());
                assert!(!lp.lv.sculk.damaged.contains_key(&id));
            }
            assert!(game.run_command(lp, &format!("tp {uuid} 36.5 200 4.5")));
            assert_eq!(game.level_data.game_time, before);
            assert_eq!(
                lp.common.lv.store.base(key).unwrap().position(),
                Vec3::new(36.5, 200.0, 4.5)
            );
            assert!(selected(game, lp, destination).is_none());
            if accepted {
                assert_eq!(selected(game, lp, origin).unwrap().0.pos, [4.5, 200.0, 4.5]);
            }
            game.level_data.game_time += 1;
            game.tick_mob_sculk_events(lp);
            assert!(
                selected(game, lp, destination).is_none(),
                "end-of-tick scan must not post the old hit again at the moved victim"
            );
        }})
    }
}
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
