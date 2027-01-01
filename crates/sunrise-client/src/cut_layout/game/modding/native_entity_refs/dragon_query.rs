#![cfg(test)]
use core::ops::ControlFlow;
use mod_api::DimensionKey;
use mod_api::LevelReadError;
use mod_api::LevelRef;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_living_body::NativeLivingBodyGameExt6 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::EntityId;
    use sunrise_core::geometry::Aabb;
    use sunrise_core::position::ChunkPos;
    use sunrise_gameplay::game::ServerGame;
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay::game::server_side::entity_io::admit_loaded_body;
    use sunrise_sim::entities::ItemFrame;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use sunrise_sim::store::cold::ColdBase;
    use {
        sunrise_gameplay::game::native_entity_refs::tests::collect_entities_in,
        sunrise_gameplay::game::native_entity_refs::tests::collect_game_all_entities,
        sunrise_gameplay::game::native_entity_refs::tests::collect_game_entities_in,
        sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood,
        sunrise_gameplay::game::native_entity_refs::tests::with_resident_game,
        sunrise_gameplay_common::game::dragon_common::Dragon,
    };

    fn admit_mob(game: &mut ServerGame<'_>, lp: &mut ServerTurn, id: u32, mob: Mob, at: Vec3) {
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
    }

    fn admit_item_frame(game: &mut ServerGame<'_>, lp: &mut ServerTurn, id: u32, frame: ItemFrame) {
        let (lo, hi) = frame.bounds();
        let at = Vec3::new(
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        );
        let bounds = Aabb::new(
            Vec3::new(lo[0], lo[1], lo[2]),
            Vec3::new(hi[0], hi[1], hi[2]),
        );
        let kind = mod_api::__private::entity_types::ITEM_FRAME;
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            bounds,
            sunrise_sim::store::entity_store::FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies, key| {
                bodies.item_frames.insert(key, frame);
            },
        )
        .unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn entity_uuid_lookup_includes_the_dragon_and_excludes_its_parts() {
        use mod_api::{EntityUuid, ServerHost};
        use sunrise_gameplay_common::game::creatures::SpawnSite;
        use sunrise_sim::lan::playerdata::{ints_uuid, uuid_ints};

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let id = game
                    .spawn_dragon_spawned(lp, [0.0, 80.0, 0.0], SpawnSite::Plain)
                    .unwrap();
                let dragon_words = game.uuid_for(lp, id);
                let dragon = game.entity(lp, id).unwrap();
                let part = game.entity(lp, id + 1).unwrap();
                let part_uuid = part
                    .uuid(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                    .expect("dragon parts have UUIDs");
                assert_eq!(
                    game.entity_uuid_in_level(lp, id + 1),
                    Some(uuid_ints(part_uuid))
                );

                let level = game.native_current_level(lp).unwrap();
                let host: &dyn ServerHost =
                    &sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                let dragon_uuid = EntityUuid(ints_uuid(dragon_words));
                let part_uuid = EntityUuid(part_uuid);
                assert_eq!(level.entity_by_uuid(host, dragon_uuid), Some(dragon));
                assert_eq!(level.entity_by_uuid(host, part_uuid), None);

                #[cfg(not(any(feature = "system-allocator", feature = "alloc-census")))]
                {
                    let (found, allocations) = sunrise_threads::allocation_count::measure(|| {
                        (
                            level.entity_by_uuid(host, dragon_uuid),
                            level.entity_by_uuid(host, part_uuid),
                        )
                    });
                    assert_eq!(found, (Some(dragon), None));
                    assert_eq!(allocations, 0);
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn all_entities_uses_lookup_order_without_bounds_or_parts() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert_eq!(
                    level.visit_all_entities(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut |_| panic!("empty level invoked the visitor")
                    ),
                    Ok(ControlFlow::Continue(()))
                );
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let distant_x = 1_000_000;
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(distant_x >> 4, 0));
                let distant_position = Vec3::new(f64::from(distant_x), 64.0, 0.0);
                admit_mob(game, lp, 90, Mob::new(kind.clone(), 0.0), distant_position);
                let mut dragon = Dragon::new(
                    Vec3::new(0.0, 80.0, 0.0),
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 20;
                game.replace_resident_dragon(lp, dragon);
                admit_mob(game, lp, 3, Mob::new(kind, 0.0), Vec3::ZERO);
                let ids: Vec<_> = collect_game_all_entities(game, lp, level)
                    .unwrap()
                    .into_iter()
                    .map(|e| e.id().get())
                    .filter(|id| [90, 20, 3].contains(id) || (21..=28).contains(id))
                    .collect();
                assert_eq!(ids, vec![90, 20, 3]);

                let mut visits = 0;
                let host: &dyn mod_api::Host =
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                assert_eq!(
                    level.visit_all_entities(host, &mut |entity| {
                        visits += 1;
                        assert_eq!(entity.id().get(), 90);
                        // This read consults residency again, which must not still be borrowed.
                        assert_eq!(
                            entity.position(host),
                            Some([f64::from(distant_x), 64.0, 0.0])
                        );
                        ControlFlow::Break(())
                    }),
                    Ok(ControlFlow::Break(()))
                );
                assert_eq!(visits, 1);

                assert_eq!(
                    collect_game_all_entities(
                        game,
                        lp,
                        LevelRef::new(
                            mod_api::WorldEpoch::new(level.epoch().get() + 1),
                            level.dimension()
                        )
                    ),
                    Err(LevelReadError::Stale)
                );
                assert_eq!(
                    collect_game_all_entities(
                        game,
                        lp,
                        LevelRef::new(level.epoch(), DimensionKey::NETHER)
                    ),
                    Err(LevelReadError::Unavailable)
                );
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                assert_eq!(
                    collect_game_all_entities(game, lp, level),
                    Err(LevelReadError::Unavailable)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn ordinary_entities_precede_dragon_parts() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                admit_mob(game, lp, 12, Mob::new(kind, 0.0), Vec3::ZERO);
                let mut dragon = Dragon::new(
                    Vec3::new(0.0, 80.0, 0.0),
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 20;
                game.replace_resident_dragon(lp, dragon);
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                // Parts start at the origin, away from the dragon's own body.
                let ids = collect_game_entities_in(
                    game,
                    lp,
                    level,
                    [-10.0, -1.0, -10.0],
                    [10.0, 10.0, 10.0],
                )
                .unwrap()
                .into_iter()
                .map(|e| e.id().get())
                .collect::<Vec<_>>();
                assert_eq!(ids.first(), Some(&12));
                // This test pins only the ordinary/parts boundary, not part order.
                let mut parts = ids[1..].to_vec();
                parts.sort_unstable();
                assert_eq!(parts, (21..=28).collect::<Vec<_>>());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn spatial_visit_stops_before_later_matches() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                admit_mob(game, lp, 12, Mob::new(kind, 0.0), Vec3::ZERO);
                admit_item_frame(
                    game,
                    lp,
                    13,
                    ItemFrame {
                        attachment_lifetime: Default::default(),
                        pos: [0, 0, 0],
                        facing: 3,
                        glow: false,
                        item: None,
                        rotation: 0,
                        drop_chance: 1.0,
                        fixed: false,
                        invisible: false,
                        custom_name: None,
                        check_interval: 0,
                        ticks: 0,
                    },
                );
                let mut dragon = Dragon::new(
                    Vec3::new(0.0, 80.0, 0.0),
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 20;
                game.replace_resident_dragon(lp, dragon);

                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let host: &dyn mod_api::Host =
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                let min = [-10.0; 3];
                let max = [10.0; 3];
                let mut calls = 0;
                assert_eq!(
                    level.visit_entities_in(host, min, max, &mut |entity| {
                        calls += 1;
                        assert_eq!(entity.id().get(), 12);
                        assert_eq!(entity.position(host), Some([0.0; 3]));
                        ControlFlow::Break(())
                    }),
                    Ok(ControlFlow::Break(()))
                );
                assert_eq!(calls, 1);
                let ids: Vec<_> = collect_entities_in(host, level, min, max)
                    .unwrap()
                    .into_iter()
                    .map(|entity| entity.id().get())
                    .collect();
                assert_eq!(ids, [12, 13, 25, 27, 28, 24, 26, 23, 22, 21]);
                assert_eq!(
                    level.visit_entities_in(host, [100.0; 3], [110.0; 3], &mut |_| {
                        panic!("empty box invoked the visitor")
                    }),
                    Ok(ControlFlow::Continue(()))
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn nearest_ray_rejects_closer_hits_and_keeps_first_tie() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                // Far first, then a closer rejected hit, then two accepted hits at the same distance.
                // The excluded pig is skipped before `accept`; the last pig encloses the ray's start,
                // so `accept` runs on its `EntityRef` before clipping finds no entry.
                for (id, x) in [
                    (90, 9.0),
                    (60, 3.0),
                    (40, 6.0),
                    (20, 6.0),
                    (10, 1.5),
                    (30, 0.0),
                ] {
                    admit_mob(
                        game,
                        lp,
                        id,
                        Mob::new(kind.clone(), 0.0),
                        Vec3::new(x, 64.0, 0.0),
                    );
                }
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let exclude = Some(game.entity(lp, 10).unwrap());
                let host: &dyn mod_api::Host =
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                let from = [0.0, 64.5, 0.0];
                let to = [12.0, 64.5, 0.0];
                let mut seen = Vec::new();
                let nearest = level
                    .ray_trace_nearest_entity(host, from, to, 0.25, exclude, &mut |entity| {
                        assert!(entity.position(host).is_some());
                        seen.push(entity.id().get());
                        entity.id().get() != 60
                    })
                    .unwrap();
                assert_eq!(seen, [90, 60, 40, 20, 30]);
                assert_eq!(nearest.map(|hit| hit.entity.id().get()), Some(40));

                let hits = level
                    .ray_trace_entities(host, from, to, 0.25, exclude)
                    .unwrap();
                let ordered: Vec<_> = hits.into_iter().map(|hit| hit.entity.id().get()).collect();
                assert_eq!(ordered, [60, 40, 20, 90]);

                assert_eq!(
                    level.ray_trace_nearest_entity(host, from, to, 0.25, exclude, &mut |_| false),
                    Ok(None),
                );
                // Negative margins deflate candidate boxes like vanilla's `AABB.inflate`.
                // A pig is 0.9 wide (z in [-0.45, 0.45]): grazing at z = 0.35 hits at 0.0 and
                // misses at -0.2; z = 0.5 misses at 0.0 and hits when -1.0 swaps inverted bounds.
                let grazing_from = [0.0, 64.5, 0.35];
                let grazing_to = [12.0, 64.5, 0.35];
                assert_eq!(
                    level
                        .ray_trace_nearest_entity(
                            host,
                            grazing_from,
                            grazing_to,
                            0.0,
                            exclude,
                            &mut |_| true,
                        )
                        .unwrap()
                        .map(|hit| hit.entity.id().get()),
                    Some(60),
                );
                assert_eq!(
                    level.ray_trace_nearest_entity(
                        host,
                        grazing_from,
                        grazing_to,
                        -0.2,
                        exclude,
                        &mut |_| true,
                    ),
                    Ok(None),
                );
                assert_eq!(
                    level.ray_trace_entities(host, grazing_from, grazing_to, -0.2, exclude),
                    Some(Vec::new()),
                );
                let over_from = [0.0, 64.5, 0.5];
                let over_to = [12.0, 64.5, 0.5];
                assert_eq!(
                    level.ray_trace_nearest_entity(
                        host,
                        over_from,
                        over_to,
                        0.0,
                        exclude,
                        &mut |_| { true },
                    ),
                    Ok(None),
                );
                assert_eq!(
                    level
                        .ray_trace_nearest_entity(
                            host,
                            over_from,
                            over_to,
                            -1.0,
                            exclude,
                            &mut |_| { true },
                        )
                        .unwrap()
                        .map(|hit| hit.entity.id().get()),
                    Some(60),
                );

                let empty_from = [0.0, 80.5, 0.0];
                let empty_to = [12.0, 80.5, 0.0];
                assert_eq!(
                    level.ray_trace_entities(host, empty_from, empty_to, 0.25, exclude),
                    Some(Vec::new()),
                );
                let stale = LevelRef::new(
                    mod_api::WorldEpoch::new(level.epoch().get() + 1),
                    level.dimension(),
                );
                for (level, margin, error) in [
                    (level, f64::NAN, LevelReadError::Unavailable),
                    (level, f64::NEG_INFINITY, LevelReadError::Unavailable),
                    (stale, 0.25, LevelReadError::Stale),
                ] {
                    assert_eq!(
                        level.ray_trace_entities(host, from, to, margin, exclude),
                        None
                    );
                    assert_eq!(
                        level.ray_trace_nearest_entity(
                            host,
                            from,
                            to,
                            margin,
                            exclude,
                            &mut |_| { panic!("a refused query must not invoke the predicate") }
                        ),
                        Err(error),
                    );
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entities_in_includes_dragon_and_separate_parts() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                admit_mob(game, lp, 12, Mob::new(kind, 0.0), Vec3::new(5.0, 64.0, 5.0));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let query = |game: &sunrise_gameplay::game::ServerGame<'_>,
                             lp: &sunrise_gameplay::game::server_side::ServerTurn,
                             lo,
                             hi| {
                    collect_game_entities_in(game, lp, level, lo, hi)
                        .unwrap()
                        .into_iter()
                        .map(|e| e.id().get())
                        .collect::<Vec<_>>()
                };
                assert_eq!(
                    query(game, lp, [-10.0, 60.0, -10.0], [10.0, 100.0, 10.0]),
                    vec![12]
                );
                let mut dragon = Dragon::new(
                    Vec3::new(0.0, 80.0, 0.0),
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 20;
                game.replace_resident_dragon(lp, dragon);
                assert_eq!(
                    query(game, lp, [-10.0, 60.0, -10.0], [10.0, 100.0, 10.0]),
                    vec![12, 20]
                );
                assert_eq!(
                    query(game, lp, [20.0, 60.0, 20.0], [30.0, 70.0, 30.0]),
                    Vec::<u32>::new()
                );
                assert_eq!(
                    query(game, lp, [4.0, 63.0, 4.0], [6.0, 66.0, 6.0]),
                    vec![12]
                );
                let entity = game.entity(lp, 20).unwrap();
                assert_eq!(
                    game.living_health(lp, game.living(lp, entity).unwrap()),
                    Some(200.0)
                );
                assert_eq!(
                    query(game, lp, [-100.0, -10.0, -100.0], [100.0, 200.0, 100.0]),
                    vec![12, 20, 25, 27, 28, 24, 26, 23, 22, 21]
                );
                // Vanilla parts begin at the origin until the first dragon tick.
                assert_eq!(
                    query(game, lp, [-10.0, -1.0, -10.0], [10.0, 10.0, 10.0]),
                    vec![25, 27, 28, 24, 26, 23, 22, 21]
                );
            });
        });
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_client_lists_the_dragon_and_its_parts_in_a_box() {
        if super::super::tests::run_fresh_cases(
            "cut_layout::game::server_side::native_entity_refs::dragon_query::tests::a_client_lists_the_dragon_and_its_parts_in_a_box",
            "SUNRISE_CLIENT_ENTITY_BOX_QUERY_CHILD",
            &["client"],
        ) {
            return;
        }
        use mod_api::Host;
        use sunrise_protocol::connection::Pipe;
        crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "EntitiesInTest").unwrap();
                let remote = game.client.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.entity_id = 7;
                remote.profile = 42;
                let mut local = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::ZERO);
                local.entity_id = 7;
                lp.common.pl.player.set_live(local);
                game.spawn_entity(lp, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);
                game.pick_section_sync_id(lp, 15);
                game.pick_section_sync_id(lp, 7);
                // The server tracks the dragon alone; the client places its parts around it.
                game.spawn_entity(lp, 20, "minecraft:ender_dragon", [0.0, 80.0, 0.0], [0.0; 3]);
                // The dragon's own box moves to y 200 (a move whose part placement has not run
                // yet), so a box near y 80 holds only parts.
                lp.common
                    .lv
                    .bodies
                    .dragons
                    .iter_mut()
                    .next()
                    .unwrap()
                    .1
                    .position = Vec3::new(0.0, 200.0, 0.0);
                game.pick_section_sync_id(lp, 20);
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let ids = |host: &dyn Host, min, max| {
                    collect_entities_in(host, level, min, max)
                        .map(|found| found.into_iter().map(|e| e.id().get()).collect::<Vec<_>>())
                };
                // Order: the pig and the local player in the same section, the dragon in
                // its higher section, then the eight parts in the parts table's order.
                let parts = [25, 27, 28, 24, 26, 23, 22, 21];
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        [-100.0, -10.0, -100.0],
                        [100.0, 300.0, 100.0]
                    ),
                    Ok([vec![15, 7, 20], parts.to_vec()].concat())
                );
                // Only the dragon's own 16x8 box: the dragon alone, with no part.
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        [-10.0, 199.0, -10.0],
                        [10.0, 210.0, 10.0]
                    ),
                    Ok(vec![20])
                );
                // Only parts: every part is listed and the dragon is not.
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        [-100.0, 40.0, -100.0],
                        [100.0, 120.0, 100.0]
                    ),
                    Ok(parts.to_vec())
                );
                // A spectating window leaves only its own player out.
                game.set_local_mode(lp, sunrise_command::args::GameMode::Spectator);
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        [-100.0, -10.0, -100.0],
                        [100.0, 300.0, 100.0]
                    ),
                    Ok([vec![15, 20], parts.to_vec()].concat())
                );
            });
        });
    }
}
