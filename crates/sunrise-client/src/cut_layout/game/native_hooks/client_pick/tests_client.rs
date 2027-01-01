use crate::game::native_hooks::client_pick::tests::First;
use crate::game::native_hooks::client_pick::tests::Last;
use crate::game::native_hooks::client_pick::tests::Policy;
use crate::game::native_hooks::client_pick::tests::RegisterRiderPart;
use crate::game::native_hooks::client_pick::tests::finish_login;
use crate::game::native_hooks::client_pick::tests::ranged_stack;
use mod_api::CrosshairTarget;
use std::sync::{Arc, Mutex};
use sunrise_gameplay_common::game::GameGameExt1;

#[test]
#[ignore = "daily"]
fn frame_pick_is_shared_ordered_and_refuses_stale_or_invalid_output() {
    use sunrise_core::geometry::Vec3;
    use sunrise_level::chunk::Chunk;
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    use sunrise_sim::motion::PlayerMotion;
    use {
        crate::game::server_side::native_entity_refs::tests::with_client_game,
        sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client,
    };
    let policy = Arc::new(Mutex::new(Policy::default()));
    let mods = vec![
        mod_api::ModEntry::new("a_pick", Box::new(First)),
        mod_api::ModEntry::new("b_pick", Box::new(Last(policy.clone()))),
    ]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let mut server =
                    sunrise_protocol::connection::Connection::local(logged_client(game, lp));
                server
                    .reader
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                finish_login(game, lp, &mut server);
                game.native_lifecycle.begin_open(None);
                game.client.title.0 = None;
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 1.0, 0.5)));
                lp.common.pl.yaw = -90.0;
                lp.common.pl.pitch = 0.0;
                lp.common.pl.block_reach = 4.5;
                lp.common.pl.entity_reach = 3.0;
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let kind = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:pig")
                    .unwrap();
                game.handle_packet(
                    lp,
                    C::AddEntity(play::AddEntity {
                        id: 31,
                        uuid: 31,
                        kind,
                        position: [1.5, 2.0, 0.5],
                        velocity: [0.0; 3],
                        pitch: 0,
                        yaw: 0,
                        head_yaw: 0,
                        data: 0,
                    }),
                )
                .unwrap();
                let entity = game.entity(lp, 31).unwrap();
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(2, 2, 0, stone).unwrap();
                game.refresh_client_pick(lp, 1.0);
                let block = game.crosshair_target(lp).unwrap();
                assert!(matches!(block, CrosshairTarget::Block { .. }));
                assert_eq!(
                    game.pick(lp).unwrap().pos,
                    [2, 2, 0],
                    "outline and interaction share this read"
                );
                assert!(!game.entity_targeted(lp));
                assert!(
                    game.mob_hit(lp).is_none(),
                    "the entity cannot steal the block interaction"
                );
                game.pick_tick_targets(lp);
                assert_eq!(game.crosshair_target(lp), Some(block));
                game.release_tick_targets();
                assert_eq!(
                    policy.lock().unwrap().calls,
                    1,
                    "input never refires the hook"
                );

                policy.lock().unwrap().override_result = Some(None);
                game.refresh_client_pick(lp, 1.0);
                assert!(game.crosshair_target(lp).is_none());
                assert!(game.pick(lp).is_none());
                assert!(
                    game.bucket_hit(lp).is_some(),
                    "the item-specific ray ignores the pick miss"
                );
                policy.lock().unwrap().override_result = Some(Some(block));
                game.refresh_client_pick(lp, 1.0);
                let air = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:air")
                    .unwrap();
                lp.common.lv.world.set(2, 2, 0, air).unwrap();
                assert_eq!(
                    game.pick(lp).unwrap().pos,
                    [2, 2, 0],
                    "consumption keeps the tick hit after a block changes"
                );
                game.refresh_client_pick(lp, 1.0);
                assert!(
                    game.crosshair_target(lp).is_none(),
                    "stale output refuses at writeback too"
                );
                lp.common.lv.world.set(2, 2, 0, stone).unwrap();
                for point in [[f64::NAN, 2.0, 0.5], [f64::INFINITY; 3], [100.0; 3]] {
                    policy.lock().unwrap().override_result =
                        Some(Some(CrosshairTarget::Entity { entity, point }));
                    game.refresh_client_pick(lp, 1.0);
                    assert!(game.crosshair_target(lp).is_none());
                }
                let entity_hit = CrosshairTarget::Entity {
                    entity,
                    point: [1.5, 2.6, 0.5],
                };
                policy.lock().unwrap().override_result = Some(Some(entity_hit));
                game.refresh_client_pick(lp, 1.0);
                assert_eq!(game.crosshair_target(lp), Some(entity_hit));
                assert!(game.entity_targeted(lp));
                assert_eq!(
                    game.mob_hit(lp).map(|(key, _, _)| {
                        game.client.replicas.wire_of_key(key).unwrap().get()
                    }),
                    Some(31)
                );
                game.native_lifecycle.begin_open(None);
                game.refresh_client_pick(lp, 1.0);
                assert!(
                    game.crosshair_target(lp).is_none(),
                    "old level entity is rejected while its id is still present"
                );
                let entity = game.entity(lp, 31).unwrap();
                policy.lock().unwrap().override_result = Some(Some(CrosshairTarget::Entity {
                    entity,
                    point: [1.5, 2.6, 0.5],
                }));
                game.refresh_client_pick(lp, 1.0);
                assert!(game.entity_targeted(lp));
                game.handle_packet(
                    lp,
                    C::RemoveEntities(play::RemoveEntities { ids: vec![31] }),
                )
                .unwrap();
                assert!(
                    matches!(
                        game.crosshair_target(lp),
                        Some(CrosshairTarget::Entity { .. })
                    ),
                    "consumption retains the hit until the next pick"
                );
                game.refresh_client_pick(lp, 1.0);
                assert!(
                    game.crosshair_target(lp).is_none(),
                    "removed entity output is refused at writeback"
                );
            });
        })
    });
}

#[test]
#[ignore = "daily"]
fn frame_pick_without_listeners_keeps_the_vanilla_result() {
    use sunrise_core::geometry::Vec3;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::motion::PlayerMotion;
    use {
        crate::game::server_side::native_entity_refs::tests::with_client_game,
        sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client,
    };
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let mut server =
                    sunrise_protocol::connection::Connection::local(logged_client(game, lp));
                finish_login(game, lp, &mut server);
                game.native_lifecycle.begin_open(None);
                game.client.title.0 = None;
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 1.0, 0.5)));
                lp.common.pl.yaw = -90.0;
                lp.common.pl.pitch = 0.0;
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
                lp.common.lv.world.set(2, 2, 0, stone).unwrap();
                game.refresh_client_pick(lp, 1.0);
                assert_eq!(game.pick(lp).unwrap().pos, [2, 2, 0]);
                lp.common.pl.yaw = 90.0;
                assert_eq!(
                    game.pick(lp).unwrap().pos,
                    [2, 2, 0],
                    "look changes wait for the next frame"
                );
                game.refresh_client_pick(lp, 1.0);
                assert!(game.pick(lp).is_none());
            });
        })
    });
}

#[test]
#[ignore = "daily"]
fn rider_pick_rejects_shared_passengers_unless_their_part_allows_them() {
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    for subscribed in [false, true] {
        let calls = Arc::new(Mutex::new(0));
        let mods = if subscribed {
            vec![mod_api::ModEntry::new(
                "rider",
                Box::new(RegisterRiderPart(calls.clone(), false)),
            )]
        } else {
            Vec::new()
        };
        mod_platform::testing::with_mods(mods.into(), || {
            with_pick_game("minecraft:pig", 1.5, |game, _| {
                game.with_here(|game, lp| {
                    let kind = game
                        .client
                        .remote
                        .as_ref()
                        .unwrap()
                        .builtin
                        .get("minecraft:entity_type")
                        .unwrap()
                        .id("minecraft:oak_boat")
                        .unwrap();
                    game.handle_packet(
                        lp,
                        C::AddEntity(play::AddEntity {
                            id: 32,
                            uuid: 32,
                            kind,
                            position: [0.5, 1.0, 0.5],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        }),
                    )
                    .unwrap();
                    game.remote_set_passengers(lp, 32, vec![7, 31]);
                    game.refresh_client_pick(lp, 1.0);
                    assert_eq!(
                        matches!(game.crosshair_target(lp),
                    Some(CrosshairTarget::Entity { entity, .. }) if entity.id().get() == 31),
                        subscribed
                    );
                    assert_eq!(*calls.lock().unwrap(), usize::from(subscribed));
                    // The brush uses the margin-overload ray, not the mounted
                    // crosshair's root-vehicle exclusion or rider part.
                    let (mob, _, _) = game.mob_hit_within(lp, lp.common.pl.block_reach).unwrap();
                    assert_eq!(game.client.replicas.wire_of_key(mob).unwrap().get(), 31);
                    assert_eq!(*calls.lock().unwrap(), usize::from(subscribed));
                    if !subscribed {
                        assert_eq!(game.client.client_pick.rider_candidates.capacity(), 0);
                    }
                    let capacity = game.client.client_pick.rider_candidates.capacity();
                    game.refresh_client_pick(lp, 1.0);
                    assert_eq!(
                        game.client.client_pick.rider_candidates.capacity(),
                        capacity
                    );

                    game.remote_set_passengers(lp, 32, vec![]);
                    game.refresh_client_pick(lp, 1.0);
                    assert!(matches!(game.crosshair_target(lp),
                    Some(CrosshairTarget::Entity { entity, .. }) if entity.id().get() == 31));
                    assert_eq!(*calls.lock().unwrap(), 2 * usize::from(subscribed));
                    game.remote_set_passengers(lp, 32, vec![7, 31]);

                    // AttackRange uses its own geometry, with no root-vehicle filter.
                    let selected = lp.common.pl.selected;
                    lp.common.pl.inventory[selected] = Some(ranged_stack());
                    game.refresh_client_pick(lp, 1.0);
                    assert!(matches!(game.crosshair_target(lp),
                    Some(CrosshairTarget::Entity { entity, .. }) if entity.id().get() == 31));
                    assert_eq!(*calls.lock().unwrap(), 2 * usize::from(subscribed));
                    let selected = lp.common.pl.selected;
                    lp.common.pl.inventory[selected] = None;

                    // Put the root vehicle's box around the camera. Inside hits are
                    // pickable without asking any part; remove the later passenger.
                    game.remove_entity(lp, 31);
                    let boat = game.client.replicas.key_by_wire_i32(32).unwrap();
                    let mut edit = game.client.replica_store.edit();
                    let _ = edit.set_position(
                        sunrise_sim::store::occupant::ClientOccupant(boat),
                        sunrise_core::geometry::Vec3::new(0.5, 2.5, 0.5),
                    );
                    edit.commit();
                    game.refresh_client_pick(lp, 1.0);
                    assert!(matches!(game.crosshair_target(lp),
                    Some(CrosshairTarget::Entity { entity, .. }) if entity.id().get() == 32));
                    assert_eq!(*calls.lock().unwrap(), 2 * usize::from(subscribed));
                });
            });
        });
    }
}

pub(crate) fn with_pick_game(
    kind: &str,
    x: f64,
    run: impl FnOnce(
        &mut sunrise_client_gameplay::game::ClientGame<'_>,
        &mut sunrise_protocol::connection::Connection,
    ),
) {
    use sunrise_core::geometry::Vec3;
    use sunrise_level::chunk::Chunk;
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    use sunrise_sim::motion::PlayerMotion;
    use {
        crate::game::server_side::native_entity_refs::tests::with_client_game,
        sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client,
    };
    with_client_game(|game| {
        let mut server = game.with_here(|game, lp| {
            let mut server =
                sunrise_protocol::connection::Connection::local(logged_client(game, lp));
            server
                .reader
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            finish_login(game, lp, &mut server);
            game.native_lifecycle.begin_open(None);
            game.client.title.0 = None;
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 1.0, 0.5)));
            game.previous_position = Vec3::new(0.5, 1.0, 0.5);
            lp.common.pl.yaw = -90.0;
            lp.common.pl.pitch = 0.0;
            lp.common.pl.entity_reach = 3.0;
            lp.common.pl.block_reach = 4.5;
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let kind = game
                .client
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id(kind)
                .unwrap();
            game.handle_packet(
                lp,
                C::AddEntity(play::AddEntity {
                    id: 31,
                    uuid: 31,
                    kind,
                    position: [x, 2.0, 0.5],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }),
            )
            .unwrap();
            server
        });
        run(game, &mut server);
    });
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
