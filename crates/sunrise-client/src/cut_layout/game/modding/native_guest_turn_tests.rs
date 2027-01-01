//! Real-game regressions for native handles used during a guest's turn.

#![cfg(test)]

use mod_api::{
    __private::{HookPanicReport, take_hook_panics},
    EntityMoveEvent, Flow, Hooks, LoopContext, MoveCause,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_core::identifier::Identifier;
use sunrise_gameplay_common::game::execution_role::ExecutionRole;
use sunrise_sim::{
    lan::{PlayerRecords as _, PlayerSender},
    mobs::Mob,
};
use sunrise_world::{
    loot::{
        bind::{GenerationSources, LootRegistry},
        kinds::RegistryKind,
    },
    rows::{RegistryRows, RowRegistry},
};

fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    kind: std::sync::Arc<sunrise_sim::mobs::MobType>,
    at: Vec3,
) {
    let mob = Mob::new(kind, 0.0);
    let base = sunrise_sim::store::base::EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        at,
        sunrise_sim::store::base::DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
}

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

fn resting_body<'a>(
    game: &'a sunrise_gameplay::game::ServerGame<'_>,
    conn: u32,
) -> sunrise_sim::lan::BodyPartsRef<'a> {
    let key = game
        .server
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guest(conn)
        .unwrap()
        .player;
    game.server.players.get(key).unwrap().body_view()
}

fn player_entity(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    player: mod_api::PlayerRef,
) -> mod_api::EntityRef {
    NativeEntityRefsCommonGameExt1::player_body(game, lp, player)
        .unwrap()
        .entity()
}

struct NoSources;

impl RegistryRows for NoSources {
    fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
        None
    }
    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

impl GenerationSources for NoSources {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }
    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
        false
    }
    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

pub use sunrise_gameplay::game::native_guest_turn_tests::{
    expire_guest_damage_cooldown, level_uuids, place_host, register_test_menu, summon_stand,
    told_since, with_command_guests, with_guests, with_resident_guests,
};

#[test]
#[ignore = "daily"]
fn player_dimensions_validate_identity_on_both_server_roles() {
    let previous_extra = sunrise_gameplay_common::game::EXTRA_DIMS
        .read()
        .unwrap()
        .clone();
    with_guests(|game| {
        game.with_turn(|game, lp| {
            sunrise_gameplay_common::game::Dim::add_extra("test:pocket");
            for role in [
                ExecutionRole::DedicatedServer,
                ExecutionRole::IntegratedServer,
            ] {
                game.options.execution_role = role;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| {
                        guest.dimension = "minecraft:overworld".to_owned();
                    })
                    .unwrap();
                let player = NativeServerGameExt1::player(game, lp, 12).unwrap();
                let other = NativeServerGameExt1::player(game, lp, 13).unwrap();
                let epoch = player.epoch();
                let unknown = mod_api::__private::game::player_ref(
                    epoch,
                    mod_api::PlayerRecord::new(12).unwrap(),
                    999,
                );
                let stale = mod_api::__private::game::player_ref(
                    mod_api::WorldEpoch::new(epoch.get() + 1),
                    mod_api::PlayerRecord::new(12).unwrap(),
                    player.uuid(),
                );
                let replaced = mod_api::__private::game::player_ref(
                    other.epoch(),
                    mod_api::PlayerRecord::new(13).unwrap(),
                    player.uuid(),
                );
                for invalid in [unknown, stale, replaced] {
                    assert_eq!(
                        NativeServerGameExt1::player_level(game, lp, invalid),
                        None,
                        "{role:?}"
                    );
                    assert_eq!(
                        NativeServerGameExt1::player_dimension(game, lp, invalid),
                        None,
                        "{role:?}"
                    );
                }
                assert_eq!(
                    NativeServerGameExt1::player_level(game, lp, player)
                        .unwrap()
                        .dimension_id(),
                    "minecraft:overworld"
                );
                game.as_player(lp, 12, |game, lp| {
                    assert_eq!(
                        NativeServerGameExt1::player_dimension(game, lp, player)
                            .unwrap()
                            .to_string(),
                        "minecraft:overworld"
                    );
                    game.as_player(lp, 13, |game, lp| {
                        assert_eq!(
                            NativeServerGameExt1::player_level(game, lp, player)
                                .unwrap()
                                .dimension_id(),
                            "minecraft:overworld"
                        );
                    })
                    .unwrap();
                })
                .unwrap();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| {
                        guest.dimension = "minecraft:the_nether".to_owned();
                    })
                    .unwrap();
                assert_eq!(
                    NativeServerGameExt1::player_dimension(game, lp, player)
                        .unwrap()
                        .to_string(),
                    "minecraft:the_nether"
                );
                assert_eq!(
                    NativeServerGameExt1::player_level(game, lp, player)
                        .unwrap()
                        .dimension_id(),
                    "minecraft:the_nether"
                );
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| {
                        guest.dimension = "test:pocket".to_owned();
                    })
                    .unwrap();
                assert_eq!(
                    NativeServerGameExt1::player_dimension(game, lp, player)
                        .unwrap()
                        .to_string(),
                    "test:pocket"
                );
                assert_eq!(
                    NativeServerGameExt1::player_level(game, lp, player)
                        .unwrap()
                        .dimension_id(),
                    "test:pocket"
                );
            }
        })
    });
    *sunrise_gameplay_common::game::EXTRA_DIMS.write().unwrap() = previous_extra;
}

#[test]
#[ignore = "daily"]
fn refused_wire_reload_preserves_hub_and_engine_generation() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let before = game.server.lan.as_ref().unwrap().hub.lan.shared.sync();
            let old_tables = game
                .server
                .world_tables
                .0
                .as_ref()
                .map(|tables| tables as *const _);
            let old_context = game.loop_context.clone();
            let root = std::env::temp_dir().join(format!("reload-wire-{}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            // Table staging now reads the resource root before the wire reload.
            // Supply its ordinary inputs, but deliberately omit the registry report
            // so it is still the wire preparation that refuses this candidate.
            let mut folders = vec![(game.options.resources.clone(), root.clone())];
            while let Some((source, destination)) = folders.pop() {
                std::fs::create_dir_all(&destination).unwrap();
                for entry in std::fs::read_dir(&source).unwrap() {
                    let entry = entry.unwrap();
                    let name = entry.file_name();
                    let path = entry.path();
                    if entry.file_type().unwrap().is_dir() {
                        if source != game.options.resources || name == "data" {
                            folders.push((path, destination.join(name)));
                        }
                    } else if name != "registries.json" {
                        std::fs::copy(path, destination.join(name)).unwrap();
                    }
                }
            }
            let stack = sunrise_gameplay::game::server_side::functions::pack_stack(
                &game.server.session.fixture_root_path(),
                &root,
                &game.pack.data_source,
                &game.pack.data_changes,
                false,
                &[],
                &[],
            );
            let error = game
                .prepare_world_reload(lp, &stack, &root)
                .err()
                .unwrap()
                .to_string();
            assert!(
                error.contains("wire reload") && error.contains("registries.json"),
                "{error}"
            );
            assert!(Arc::ptr_eq(
                &before,
                &game.server.lan.as_ref().unwrap().hub.lan.shared.sync()
            ));
            assert!(Arc::ptr_eq(&old_context, &game.loop_context));
            assert_eq!(
                old_tables,
                game.server
                    .world_tables
                    .0
                    .as_ref()
                    .map(|tables| tables as *const _)
            );
            let good = game.options.resources.clone();
            let stack = sunrise_gameplay::game::server_side::functions::pack_stack(
                &game.server.session.fixture_root_path(),
                &good,
                &game.pack.data_source,
                &game.pack.data_changes,
                false,
                &[],
                &[],
            );
            let prepared = game.prepare_world_reload(lp, &stack, &good).unwrap();
            game.install_world_tables(lp, prepared);
            game.run_native_advancement_grants(lp);
            assert!(!Arc::ptr_eq(
                &before,
                &game.server.lan.as_ref().unwrap().hub.lan.shared.sync()
            ));
            std::fs::remove_dir_all(root).unwrap();
        });
    });
}

/// Before #228, the host was absent during a guest turn and B and the
/// online list were invisible to native handles.
#[test]
#[ignore = "daily"]
fn another_guest_and_online_players_are_visible_during_a_turn() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let rider = NativeEntityRefsCommonGameExt1::entity(game, lp, 13).unwrap();
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    rider.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some([3.0, 64.0, 5.0])
                );
                let online = game.native_server_players();
                assert_eq!(
                    online.iter().map(|p| p.uuid()).collect::<Vec<_>>(),
                    [12, 13]
                );
                assert_eq!(
                    player_entity(game, lp, online[1])
                        .position(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap(),
                    [3.0, 64.0, 5.0]
                );
            })
            .unwrap();
        });
    });
}

/// Each player's two boxes rest in the host between turns and are the same allocations every
/// turn: a nested turn puts the guest's boxes in the game's place and leaves them in their slot
/// afterwards, with the outer player's boxes and values back.
#[test]
#[ignore = "daily"]
fn nested_guest_turns_keep_the_player_boxes_and_restore_the_outer_values() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            for (conn, selected) in [(12, 2), (13, 6)] {
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(conn)
                    .unwrap()
                    .player;
                game.server.players.get_mut(key).unwrap().common.selected = selected;
                game.as_player(lp, conn, |_, _lp| {}).unwrap();
            }
            lp.common.pl.selected = 4;
            lp.common.pl.yaw = 33.0;
            lp.pl.shield_cooldown = 7;
            lp.common.pl.adv_last_inventory = 77;
            lp.common.pl.death_cause = Some("host".into());
            lp.common.pl.potion_effects.changes = 5;
            let in_game =
                |_game: &sunrise_gameplay::game::ServerGame<'_>,
                 lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                    (
                        &*lp.common.pl as *const sunrise_gameplay_common::game::CommonPlayer,
                        &*lp.pl as *const sunrise_gameplay::game::server_side::ServerPlayer,
                    )
                };
            let resting = |game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32| {
                let play = &game
                    .server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), conn)
                    .unwrap();
                (
                    &*play.common as *const sunrise_gameplay_common::game::CommonPlayer,
                    &*play.server as *const sunrise_gameplay::game::server_side::ServerPlayer,
                )
            };
            let outer = in_game(game, lp);
            let (slot12, slot13) = (resting(game, 12), resting(game, 13));
            assert_ne!(slot12, slot13);
            assert_ne!(slot12, outer);
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(in_game(game, lp), slot12);
                assert_eq!(lp.common.pl.selected, 2);
                assert_eq!(game.server.players.actor_conn(), Some(12));
                assert_ne!(lp.pl.shield_cooldown, 7);
                assert_ne!(lp.common.pl.adv_last_inventory, 77);
                assert_ne!(lp.common.pl.death_cause.as_deref(), Some("host"));
                assert_ne!(lp.common.pl.potion_effects.changes, 5);
                game.as_player(lp, 13, |game, lp| {
                    assert_eq!(in_game(game, lp), slot13);
                    assert_eq!(lp.common.pl.selected, 6);
                    assert_eq!(game.server.players.actor_conn(), Some(13));
                    assert_eq!(resting(game, 12), slot12, "12 rests in its own slot");
                })
                .unwrap();
                assert_eq!(in_game(game, lp), slot12);
                assert_eq!(lp.common.pl.selected, 2);
                assert_eq!(game.server.players.actor_conn(), Some(12));
            })
            .unwrap();
            assert_eq!(in_game(game, lp), outer);
            assert_eq!(resting(game, 12), slot12);
            assert_eq!(resting(game, 13), slot13);
            assert_eq!(lp.common.pl.selected, 4);
            assert_eq!(lp.common.pl.yaw, 33.0);
            assert_eq!(lp.pl.shield_cooldown, 7);
            assert_eq!(lp.common.pl.adv_last_inventory, 77);
            assert_eq!(lp.common.pl.death_cause.as_deref(), Some("host"));
            assert_eq!(lp.common.pl.potion_effects.changes, 5);
            assert_eq!(game.server.players.actor_conn(), None);
        });
    });
}

/// `entity_move_by` moves a guest the server holds in place (acting or not) through its own
/// body and the hub's copy together without sending a teleport packet, and refuses non-finite
/// deltas or moves the collision query cannot answer without changing anything.
#[test]
#[ignore = "daily"]
fn move_by_moves_a_player_and_refuses_what_it_cannot() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            // A guest has a body once it has had a turn.
            for conn in [12, 13] {
                game.as_player(lp, conn, |_, _lp| {}).unwrap();
            }
            let a = NativeServerGameExt1::player(game, lp, 12).unwrap();
            let b = NativeServerGameExt1::player(game, lp, 13).unwrap();
            let b_entity = player_entity(game, lp, b);
            let before = b_entity
                .position(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                .unwrap();
            let by = game
                .entity_move_by(lp, b_entity, [0.5, 0.0, 0.25], MoveCause::SelfMovement)
                .unwrap();
            assert_eq!(by, [0.5, 0.0, 0.25]);
            let now = [before[0] + 0.5, before[1], before[2] + 0.25];
            assert_eq!(
                b_entity.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(now)
            );
            let hub = &game.server.lan.as_ref().unwrap().hub;
            let guest = hub.guest(13).unwrap();
            let held_body = game.server.players.get(guest.player).unwrap().body_view();
            assert_eq!(
                held_body.body.position(),
                now,
                "the hub's copy follows the body"
            );
            assert!(
                guest.awaiting_teleport.is_none(),
                "in-place move_by sends no teleport packet"
            );
            // The acting player is moved in its turn, and another during it.
            game.as_player(lp, 12, |game, lp| {
                let own = player_entity(game, lp, a)
                    .position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp,
                    })
                    .unwrap();
                let a_entity = player_entity(game, lp, a);
                assert_eq!(
                    game.entity_move_by(lp, a_entity, [0.0, 0.0, -2.0], MoveCause::SelfMovement),
                    Ok([0.0, 0.0, -2.0])
                );
                assert_eq!(
                    player_entity(game, lp, a).position(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some([own[0], own[1], own[2] - 2.0])
                );
                let b_entity = player_entity(game, lp, b);
                assert!(
                    game.entity_move_by(lp, b_entity, [1.0, 0.0, 0.0], MoveCause::SelfMovement)
                        .is_ok()
                );
            })
            .unwrap();
            assert!(
                game.server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .awaiting_teleport
                    .is_none(),
                "ending the turn after an in-place move sends no teleport packet"
            );
            // Nothing moves for a non-finite delta or a sweep exceeding vanilla `Cursor3D`'s
            // 32-bit int cell count (`BlockCollisions` walks `aabb.expandTowards(movement)` before
            // `VoxelShape` collision against the border).
            let b_entity = player_entity(game, lp, b);
            let held = b_entity
                .position(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                .unwrap();
            for (delta, expected) in [
                ([f64::NAN, 0.0, 0.0], mod_api::MoveWriteError::NotFinite),
                (
                    [0.0, f64::INFINITY, 0.0],
                    mod_api::MoveWriteError::NotFinite,
                ),
                ([1.0e9, 0.0, 0.0], mod_api::MoveWriteError::Unavailable),
            ] {
                assert_eq!(
                    game.entity_move_by(lp, b_entity, delta, MoveCause::SelfMovement),
                    Err(expected),
                    "{delta:?}"
                );
            }
            assert_eq!(
                b_entity.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(held)
            );
            // Vanilla `Entity.collectAllColliders` adds `WorldBorder.getCollisionShape()` when
            // `isInsideCloseToBorder` holds: moving across the default border (+29_999_984) stops
            // at `29_999_984.0 - f64::from(0.6_f32) / 2.0`.
            let border_stop = 29_999_984.0 - f64::from(0.6_f32) / 2.0;
            let moved = game
                .entity_move_by(lp, b_entity, [4.0e7, 0.0, 0.0], MoveCause::SelfMovement)
                .unwrap();
            assert_eq!(moved[0].to_bits(), (border_stop - held[0]).to_bits());
            assert_eq!(moved[1].to_bits(), 0.0_f64.to_bits());
            assert_eq!(moved[2].to_bits(), 0.0_f64.to_bits());
            let stopped = b_entity
                .position(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                .unwrap();
            assert_eq!(stopped[0].to_bits(), border_stop.to_bits());
            assert_eq!(stopped[1].to_bits(), held[1].to_bits());
            assert_eq!(stopped[2].to_bits(), held[2].to_bits());
        });
    });
}

/// A player's `entity_move_by` fires `entity_move` once, for the player and with the caller's
/// cause; a listener that cancels it leaves the player where it was and the client untold.
#[test]
#[ignore = "daily"]
fn a_players_move_by_is_heard_once_and_a_cancel_moves_nothing() {
    struct Cancel(Arc<Mutex<Vec<(u32, MoveCause)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Cancel {
        fn entity_move(&self, _: &dyn LoopContext, event: &mut EntityMoveEvent<'_>) -> Flow {
            self.0.lock().unwrap().push((event.entity, event.cause));
            Flow::Cancel
        }
    }
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "refuser",
        Box::new(Cancel(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                game.as_player(lp, 13, |_, _lp| {}).unwrap();
                let b = NativeServerGameExt1::player(game, lp, 13).unwrap();
                let before = player_entity(game, lp, b).position(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                );
                let b_entity = player_entity(game, lp, b);
                let moved = game.entity_move_by(lp, b_entity, [1.0, 0.0, 0.0], MoveCause::Piston);
                assert_eq!(moved, Ok([0.0; 3]));
                assert_eq!(
                    b_entity.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    before
                );
                assert!(
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(13)
                        .unwrap()
                        .awaiting_teleport
                        .is_none()
                );
                assert_eq!(
                    *heard.lock().unwrap(),
                    [(b_entity.id().get(), MoveCause::Piston)]
                );
            });
        });
    });
}

/// A boat in the way stops a player's `entity_move_by`, as it stops a player walking: the move
/// ends against the boat's side, not at the target.
#[test]
#[ignore = "daily"]
fn a_players_move_by_stops_at_a_boat() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.as_player(lp, 13, |_, _lp| {}).unwrap();
            let b = NativeServerGameExt1::player(game, lp, 13).unwrap();
            let b_entity = player_entity(game, lp, b);
            let [x, y, z] = b_entity
                .position(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                .unwrap();
            let free = game
                .entity_move_by(lp, b_entity, [4.0, 0.0, 0.0], MoveCause::SelfMovement)
                .unwrap();
            assert_eq!(free, [4.0, 0.0, 0.0], "nothing in the way");
            // Back to where it was, then a boat 2 blocks along, its box across the line of travel.
            game.entity_move_by(lp, b_entity, [-4.0, 0.0, 0.0], MoveCause::SelfMovement)
                .unwrap();
            game.server.next_entity += 1;
            let id = game.server.next_entity;
            let boat_at = Vec3::new(x + 2.0, y, z);
            let boat =
                sunrise_gameplay_common::game::boats_common::Boat::new("oak".into(), boat_at, 0.0);
            let boat_base = sunrise_sim::store::base::EntityBase::new(
                mod_api::EntityId::new(id).unwrap(),
                boat.kind(),
                [0, 0, 0, id as i32],
                boat_at,
                sunrise_sim::store::base::DEFAULT_MAX_AIR,
            );
            game.admit_new_boat(
                lp,
                boat_base,
                sunrise_sim::store::cold::ColdBase::new(),
                boat,
            );
            let by = game
                .entity_move_by(lp, b_entity, [4.0, 0.0, 0.0], MoveCause::SelfMovement)
                .unwrap();
            assert!(
                by[0] > 0.5 && by[0] < 1.6,
                "stopped against the boat's side, moved {by:?}"
            );
        });
    });
}

/// `entity_move_by` names the player as the mover of its move, so a moving collider whose
/// vehicle stack holds the player does not stop it, and one that does not hold it does.
#[test]
#[ignore = "daily"]
fn a_players_move_by_is_the_mover_a_colliders_stack_exempts() {
    use sunrise_core::geometry::{
        Aabb,
        oriented::{ColliderBoxes, Frame, OrientedCollider},
    };
    use sunrise_world::moving_colliders::{Placed, Prepared, Scope};
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.as_player(lp, 13, |_, _lp| {}).unwrap();
            let b = NativeServerGameExt1::player(game, lp, 13).unwrap();
            let b_entity = player_entity(game, lp, b);
            let [x, y, z] = b_entity
                .position(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                .unwrap();
            let player = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .entity_id as u32;
            let block = |id: u32, at: f64, exempt: Vec<u32>| Placed {
                id,
                collider: OrientedCollider::new(
                    Frame::translation(Vec3::new(at, y, z - 0.5)),
                    std::sync::Arc::new(ColliderBoxes::new(vec![Aabb::new(
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(1.0, 1.0, 1.0),
                    )])),
                ),
                exempt,
            };
            // One collider 1 block along whose stack holds the player, another 3 blocks along
            // whose stack does not.
            let placed = Prepared::new(vec![
                block(900, x + 1.0, vec![900, player]),
                block(901, x + 3.0, vec![901]),
            ]);
            let _scope = Scope::enter_level(game.collider_level(lp), placed);
            let by = game
                .entity_move_by(lp, b_entity, [4.0, 0.0, 0.0], MoveCause::SelfMovement)
                .unwrap();
            assert!(
                by[0] > 1.5 && by[0] < 2.8,
                "passed the collider it rides with and stopped at the other, moved {by:?}"
            );
        });
    });
}

/// The server has no predictive landing on a happy ghast: a player over a ghast that is not held
/// still falls through it (`HappyGhast.canBeCollidedWith`, `isClientSide` branch), so a mod's
/// move down is not stopped at its top the way the client's own walk is.
#[test]
#[ignore = "daily"]
fn a_players_move_by_falls_through_a_happy_ghast_that_is_not_held_still() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.as_player(lp, 13, |_, _lp| {}).unwrap();
            let b = NativeServerGameExt1::player(game, lp, 13).unwrap();
            let b_entity = player_entity(game, lp, b);
            let [x, y, z] = b_entity
                .position(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                .unwrap();
            game.server.next_entity += 1;
            let id = game.server.next_entity;
            let kind = game
                .res
                .mob_types()
                .get("minecraft:happy_ghast")
                .unwrap()
                .clone();
            admit_mob(game, lp, id, kind, Vec3::new(x, y, z));
            let up = game
                .entity_move_by(lp, b_entity, [0.0, 6.0, 0.0], MoveCause::SelfMovement)
                .unwrap();
            assert_eq!(up, [0.0, 6.0, 0.0], "room to rise past the ghast's top");
            let down = game
                .entity_move_by(lp, b_entity, [0.0, -6.0, 0.0], MoveCause::SelfMovement)
                .unwrap();
            assert_eq!(down, [0.0, -6.0, 0.0], "not stopped on a ghast's top");
        });
    });
}

/// B's live menu and motion stay available while A acts, and A's own menu reads the swapped-in
/// state, but displaced menus and an outer turn's motion must not use the swapped-out records.
#[test]
#[ignore = "daily"]
fn another_guests_menu_and_push_work_during_a_turn() {
    use sunrise_items::items::ItemStack;

    with_guests(|game| {
        game.with_turn(|game, lp| {
            for conn in [12, 13] {
                game.as_player(lp, conn, |_game, lp| {
                    lp.common.pl.player.as_mut().unwrap().velocity = Vec3::ZERO;
                })
                .unwrap();
            }
            let a = NativeServerGameExt1::player(game, lp, 12).unwrap();
            let b = NativeServerGameExt1::player(game, lp, 13).unwrap();
            let a_menu = NativeMenuRefsCommonGameExt1::player_container_menu(game, lp, a).unwrap();
            let b_menu = NativeMenuRefsCommonGameExt1::player_container_menu(game, lp, b).unwrap();
            let stone = ItemStack::new("minecraft:stone", 4);
            let key13 = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .player;
            game.server.players.get_mut(key13).unwrap().common.inventory[0] = Some(stone.clone());
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    NativeMenuRefsCommonGameExt1::player_container_menu(game, lp, a),
                    Some(a_menu)
                );
                assert_eq!(
                    a_menu.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(46)
                );
                assert_eq!(
                    NativeMenuRefsCommonGameExt1::player_container_menu(game, lp, b),
                    Some(b_menu)
                );
                assert_eq!(
                    b_menu.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(46)
                );
                assert_eq!(
                    b_menu.slot(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        36
                    ),
                    Some(Some(
                        sunrise_gameplay_common::game::api_values::test_snapshot(&stone)
                    ))
                );
                let b_entity = player_entity(game, lp, b);
                let a_entity = player_entity(game, lp, a);
                assert!(
                    mod_api::prelude::EntityPositionBackendMut::entity_set_rotation(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        b_entity,
                        90.0,
                        10.0
                    )
                );
                assert!(game.entity_set_head_yaw(lp, b_entity, 45.0));
                assert_eq!(
                    mod_api::prelude::EntityPositionBackend::entity_head_yaw(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        b_entity
                    ),
                    Some(45.0)
                );
                assert_eq!(game.entity_push(lp, b_entity, [0.25, 0.5, -0.25]), Ok(()));
                assert_eq!(game.entity_push(lp, a_entity, [0.5, 0.0, 0.0]), Ok(()));
                game.as_player(lp, 13, |game, lp| {
                    assert_eq!(
                        lp.common.pl.player.as_ref().unwrap().velocity,
                        Vec3::new(0.25, 0.5, -0.25)
                    );
                    assert!(
                        NativeMenuRefsCommonGameExt1::player_container_menu(game, lp, a).is_none()
                    );
                    assert_eq!(
                        NativeMenuRefsCommonGameExt1::player_container_menu(game, lp, b),
                        Some(b_menu)
                    );
                    assert_eq!(
                        b_menu.slot_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(46)
                    );
                    let a_entity = player_entity(game, lp, a);
                    assert_eq!(
                        game.entity_push(lp, a_entity, [1.0, 0.0, 0.0]),
                        Err(mod_api::MoveWriteError::Stale)
                    );
                })
                .unwrap();
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().velocity,
                    Vec3::new(0.5, 0.0, 0.0)
                );
            })
            .unwrap();
            assert_eq!(
                b_menu.slot(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    36
                ),
                Some(Some(
                    sunrise_gameplay_common::game::api_values::test_snapshot(&stone)
                ))
            );
            assert_eq!(
                resting_body(game, 13).body.motion().unwrap().velocity,
                Vec3::new(0.25, 0.5, -0.25)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn velocity_writes_send_only_the_owning_player_the_replacement_motion() {
    use std::sync::mpsc;
    use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
    use sunrise_sim::lan::Out;

    if super::native_entity_refs::tests::run_fresh_cases(
        "cut_layout::game::server_side::native_guest_turn_tests::velocity_writes_send_only_the_owning_player_the_replacement_motion",
        "SUNRISE_PLAYER_VELOCITY_CHILD",
        &["players"],
    ) {
        return;
    }
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let [a_packets, b_packets] = [12, 13].map(|conn| {
                let (tx, rx) = mpsc::channel();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(conn, |guest| {
                        guest.sender = PlayerSender::new(tx, Arc::default());
                    })
                    .unwrap();
                game.as_player(lp, conn, |_game, lp| {
                    let body = lp.common.pl.player.as_mut().unwrap();
                    body.velocity = Vec3::new(4.0, 8.0, 16.0);
                    body.ground.on_ground = false;
                })
                .unwrap();
                rx
            });
            let take_motion = |rx: &mpsc::Receiver<Out>| -> Vec<_> {
                rx.try_iter()
                    .flat_map(|out| match out {
                        Out::Packet(body) => vec![body],
                        Out::Packets(bodies) => bodies,
                        Out::Disconnect(_) => Vec::new(),
                    })
                    .filter_map(|body| {
                        let mut reader = Reader::new(&body);
                        let id = reader.varint().unwrap();
                        match Clientbound::decode(id, reader.rest()).unwrap() {
                            Clientbound::SetEntityMotion(packet) => {
                                Some((packet.id, packet.velocity))
                            }
                            _ => None,
                        }
                    })
                    .collect()
            };
            let a = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 12).unwrap(),
            );
            let b = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 13).unwrap(),
            );
            let stale = mod_api::EntityRef::new(
                mod_api::WorldEpoch::new(a.epoch().get() + 1),
                a.id(),
                mod_api::Incarnation::ENTITY,
            );
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    a.set_delta_movement(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [0.0, f64::INFINITY, 0.0]
                    ),
                    Err(mod_api::MoveWriteError::NotFinite)
                );
                assert_eq!(
                    stale.set_delta_movement(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [0.0; 3]
                    ),
                    Err(mod_api::MoveWriteError::Stale)
                );
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().velocity,
                    Vec3::new(4.0, 8.0, 16.0)
                );
                assert_eq!(
                    a.set_delta_movement(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [1.0, 0.0, -1.0]
                    ),
                    Ok(())
                );
                assert_eq!(
                    a.push(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [0.0, 1.0, 0.0]
                    ),
                    Ok(())
                );
                assert_eq!(
                    b.set_delta_movement(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [-2.0, 0.0, 2.0]
                    ),
                    Ok(())
                );
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().velocity,
                    Vec3::new(1.0, 1.0, -1.0)
                );
                game.as_player(lp, 13, |game, lp| {
                    assert_eq!(
                        lp.common.pl.player.as_ref().unwrap().velocity,
                        Vec3::new(-2.0, 0.0, 2.0)
                    );
                    assert_eq!(
                        a.set_delta_movement(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            [0.0; 3]
                        ),
                        Err(mod_api::MoveWriteError::Stale)
                    );
                })
                .unwrap();
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().velocity,
                    Vec3::new(1.0, 1.0, -1.0)
                );
            })
            .unwrap();
            // `set_delta_movement` and `push` send nothing directly to the owning player;
            // `push` sets `needs_sync` on the guest row for trackers only.
            assert!(take_motion(&a_packets).is_empty());
            assert!(take_motion(&b_packets).is_empty());
            assert!(
                resting_body(game, 12)
                    .body
                    .motion()
                    .unwrap()
                    .sync_bits()
                    .contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
            );
            assert!(
                !resting_body(game, 12)
                    .body
                    .motion()
                    .unwrap()
                    .sync_bits()
                    .contains(sunrise_sim::store::entity_store::SyncBits::VELOCITY)
            );
            assert!(
                !resting_body(game, 13)
                    .body
                    .motion()
                    .unwrap()
                    .sync_bits()
                    .contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
            );
            // The player's own level can be parked while the mod runs in another one.
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                .unwrap();
            let living = NativeEntityRefsCommonGameExt1::living(game, lp, b).unwrap();
            assert!(living.knockback(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                1.0,
                [0.0, 1.0]
            ));
            let b_body = resting_body(game, 13).body.motion().unwrap();
            assert_eq!(b_body.velocity, Vec3::new(-1.0, 0.0, 0.0));
            assert_eq!(
                lp.common.lv.dim(),
                sunrise_gameplay_common::game::Dim::Nether
            );
            // A direction too short to normalise is retried from the player's own random
            // (`Entity.random`), never the level's.
            use sunrise_core::random::RandomSource;
            let mut own = b_body.random.clone();
            let mut level = game
                .server
                .levels
                .0
                .home_mut(sunrise_gameplay_common::game::Dim::Overworld)
                .unwrap()
                .common
                .world
                .random
                .get()
                .clone();
            let (x, z) = loop {
                let x = (own.next_double() - own.next_double()) * 0.01;
                let z = (own.next_double() - own.next_double()) * 0.01;
                if x * x + z * z >= f64::from(1.0e-5_f32) {
                    break (x, z);
                }
            };
            assert!(living.knockback(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                1.0,
                [0.0, 0.0]
            ));
            let b_body = resting_body(game, 13).body.motion().unwrap();
            let length = (x * x + z * z).sqrt();
            assert_eq!(
                b_body.velocity,
                Vec3::new(-1.0 / 2.0 - x / length, 0.0, 0.0 / 2.0 - z / length)
            );
            assert_eq!(b_body.random.clone().next_long(), own.next_long());
            assert_eq!(
                game.server
                    .levels
                    .0
                    .home_mut(sunrise_gameplay_common::game::Dim::Overworld)
                    .unwrap()
                    .common
                    .world
                    .random
                    .get()
                    .clone()
                    .next_long(),
                level.next_long()
            );

            assert!(take_motion(&a_packets).is_empty());
            // Only living.knockback sends B motion directly (twice: directional and zero-direction).
            let b_motion = take_motion(&b_packets);
            assert_eq!(b_motion.len(), 2);
            assert_eq!(b_motion[0], (13, [-1.0, 0.0, 0.0]));
            assert_eq!(b_motion[1].0, 13);
        });
    });
}

/// Native services can reach B during A's turn without exposing displaced
/// inventories or changing ordinary command resolution during nested turns.
#[test]
#[ignore = "daily"]
fn another_guests_services_work_during_a_turn() {
    use mod_api::{CriterionContext, CriterionTest, CriterionTestError, TriggerCriterionError};
    use sunrise_command::args::Selector;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_items::items::ItemStack;
    use sunrise_sim::advancements as adv;

    struct Accept;
    impl CriterionTest for Accept {
        fn test(&mut self, criterion: &dyn CriterionContext) -> Result<bool, CriterionTestError> {
            assert!(criterion.conditions().is_null());
            Ok(true)
        }
    }
    let trigger = mod_api::Identifier::parse("turns:probe").unwrap();
    let vanilla_trigger = mod_api::Identifier::parse("minecraft:tick").unwrap();

    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.level.player_uuid = Some([0, 0, 0, 12]);
            let mut tree = adv::Tree::default();
            tree.list.push(adv::Advancement {
                id: "turns:probe".into(),
                parent: None,
                display: None,
                criteria: vec![adv::Criterion {
                    name: "seen".into(),
                    trigger: "turns:probe".into(),
                    conditions: serde_json::Value::Null.into(),
                    player: None,
                }],
                requirements: vec![vec!["seen".into()]],
                rewards: Default::default(),
            });
            tree.by_id.insert("turns:probe".into(), 0);
            tree.by_trigger.insert("turns:probe".into(), vec![(0, 0)]);
            game.adv.tree = Arc::new(tree);
            let keys: Vec<_> = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .map(|guest| guest.player)
                .collect();
            for key in keys {
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .server
                    .data
                    .disk_loaded = true;
            }
            let stone = ItemStack::new("minecraft:stone", 4);
            let stone_stack = sunrise_gameplay_common::game::api_values::test_snapshot(&stone);
            let a = NativeServerGameExt1::player(game, lp, 12).unwrap();
            let b = NativeServerGameExt1::player(game, lp, 13).unwrap();
            b.set_inventory_slot(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                0,
                Some(stone_stack.clone()),
            )
            .unwrap();
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(game.native_entity_target(lp, player_entity(game, lp, a)), Some(Target::Player));
                assert_eq!(
                    game.select(lp, &Selector {
                        player_name: Some("guest12".into()),
                        ..Default::default()
                    }),
                    [Target::Player]
                );
                let read_slot =
                    |view: mod_api::InventoryView<'_>| view.get(0).and_then(|s| s.project());
                assert_eq!(
                    b.with_inventory(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, read_slot),
                    Some(Some(stone_stack.clone()))
                );
                b.set_ender_chest_slot(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, 0, Some(stone_stack)).unwrap();
                b.set_inventory_slot(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, 0, None).unwrap();
                assert_eq!(b.with_inventory(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, read_slot), Some(None));
                assert!(b.with_ender_chest(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, read_slot).flatten().is_some());
                assert_eq!(
                    a.trigger_criterion(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &vanilla_trigger, &mut Accept),
                    Err(TriggerCriterionError::BuiltinTrigger)
                );
                assert_eq!(b.trigger_criterion(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &trigger, &mut Accept), Ok(()));
                assert_eq!(a.trigger_criterion(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &trigger, &mut Accept), Ok(()));
                assert!(game.native_run_command(lp, "give guest13 minecraft:diamond 2"));
                assert!(game.native_run_command(lp, "give @a[name=guest13] minecraft:diamond 1"));
                assert!(game.native_run_command(
                lp, "execute as 00000000-0000-0000-0000-00000000000d run give @s minecraft:diamond 1"
            ));
                assert!(game.native_run_command(lp, "give guest12 minecraft:apple 1"));
                assert_eq!(
                    lp.common.pl.inventory[0],
                    Some(ItemStack::new("minecraft:apple", 1))
                );
                game.as_player(lp, 13, |game, lp| {
                    assert_eq!(a.with_inventory(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, read_slot), None);
                    assert_eq!(
                        a.trigger_criterion(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &trigger, &mut Accept),
                        Err(TriggerCriterionError::PlayerUnavailable)
                    );
                    assert!(!game.native_run_command(lp, "give guest12 minecraft:dirt 1"));
                    assert!(!game.native_run_command(lp, "give @a[name=guest12] minecraft:dirt 1"));
                    let inventory = lp.common.pl.inventory.clone();
                    // An empty execute fork succeeds, but must not touch acting B.
                    assert!(game.native_run_command(
                    lp, "execute as 00000000-0000-0000-0000-00000000000c run give @s minecraft:dirt 1"
                ));
                    assert_eq!(lp.common.pl.inventory, inventory);
                    // The native-only filter is restored, including after failure:
                    // ordinary names, UUIDs and selectors still see the outer guest.
                    for selector in [
                        Selector {
                            player_name: Some("guest12".into()),
                            ..Default::default()
                        },
                        Selector {
                            uuid: Some(12),
                            ..Default::default()
                        },
                        Selector {
                            kind: 'a',
                            names: vec![("guest12".into(), false)],
                            ..Default::default()
                        },
                    ] {
                        assert_eq!(game.select(lp, &selector), [Target::Guest(12)]);
                    }
                    assert_eq!(
                        game.select(lp, &Selector {
                            player_name: Some("guest13".into()),
                            ..Default::default()
                        }),
                        [Target::Player]
                    );
                })
                .unwrap();
            })
            .unwrap();
            let host = game.server.lan.as_ref().unwrap();
            let a = host.hub.guest(12).unwrap();
            assert!(
                game.server
                    .players
                    .get(a.player)
                    .unwrap()
                    .common
                    .adv_progress
                    .has("turns:probe", "seen")
            );
            let b = host.hub.guest(13).unwrap();
            let record = game.server.players.get(b.player).unwrap();
            assert!(record.common.adv_progress.has("turns:probe", "seen"));
            assert_eq!(record.server.ender_items[0], Some(stone));
            assert_eq!(
                record.common.inventory[0],
                Some(ItemStack::new("minecraft:diamond", 4))
            );
        });
    });
}

/// The body/saddle store and existing armor/offhand move with nested turns.
#[test]
#[ignore = "daily"]
fn nested_guest_turns_restore_each_equipment_store() {
    use sunrise_items::equipment::{BODY, SADDLE};
    use sunrise_items::items::ItemStack;

    with_guests(|game| {
        game.with_turn(|game, lp| {
            let stack = |id| Some(ItemStack::new(id, 1));
            lp.common.pl.armor[0] = stack("minecraft:iron_helmet");
            lp.common.pl.offhand = stack("minecraft:torch");
            lp.common.pl.equipment[BODY] = stack("minecraft:iron_horse_armor");
            for (conn, body, saddle) in [
                (12, "minecraft:golden_horse_armor", "minecraft:saddle"),
                (
                    13,
                    "minecraft:diamond_horse_armor",
                    "minecraft:leather_horse_armor",
                ),
            ] {
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(conn)
                    .unwrap()
                    .player;
                let common = &mut game.server.players.get_mut(key).unwrap().common;
                common.equipment[BODY] = stack(body);
                common.equipment[SADDLE] = stack(saddle);
            }
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    lp.common.pl.equipment[BODY],
                    stack("minecraft:golden_horse_armor")
                );
                game.as_player(lp, 13, |_game, lp| {
                    assert_eq!(
                        lp.common.pl.equipment[BODY],
                        stack("minecraft:diamond_horse_armor")
                    );
                    lp.common.pl.equipment[SADDLE] = stack("minecraft:saddle");
                })
                .unwrap();
                assert_eq!(
                    lp.common.pl.equipment[BODY],
                    stack("minecraft:golden_horse_armor")
                );
                assert_eq!(lp.common.pl.equipment[SADDLE], stack("minecraft:saddle"));
            })
            .unwrap();
            assert_eq!(lp.common.pl.armor[0], stack("minecraft:iron_helmet"));
            assert_eq!(lp.common.pl.offhand, stack("minecraft:torch"));
            assert_eq!(
                lp.common.pl.equipment[BODY],
                stack("minecraft:iron_horse_armor")
            );
            let key13 = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .player;
            assert_eq!(
                game.server.players.get(key13).unwrap().common.equipment[SADDLE],
                stack("minecraft:saddle")
            );
        });
    });
}

/// `with_lan_records` exposes a guest's ender chest in their own turn and in a nested one.
#[test]
#[ignore = "daily"]
fn with_lan_records_swaps_ender_items_across_nested_turns() {
    use sunrise_items::items::ItemStack;

    with_guests(|game| {
        game.with_turn(|game, lp| {
            let host_item = Some(ItemStack::new("minecraft:dirt", 1));
            let outer_item = Some(ItemStack::new("minecraft:diamond", 2));
            let inner_item = Some(ItemStack::new("minecraft:emerald", 3));
            let added_item = Some(ItemStack::new("minecraft:gold_ingot", 4));

            lp.pl.ender_items[0] = host_item.clone();
            for (conn, item) in [(12, outer_item.clone()), (13, inner_item.clone())] {
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(conn)
                    .unwrap()
                    .player;
                game.server.players.get_mut(key).unwrap().server.ender_items[0] = item;
            }

            game.as_player(lp, 12, |game, lp| {
                let gi12 = game.guest_index(12).unwrap();
                let active = game.with_lan_records(lp, |host, players, _, _| {
                    let key = host.hub.guests[gi12].player;
                    Some(players.view(key).unwrap().ender[0].clone())
                });
                assert_eq!(active, Some(outer_item.clone()));

                game.as_player(lp, 13, |game, lp| {
                    let gi12 = game.guest_index(12).unwrap();
                    let gi13 = game.guest_index(13).unwrap();
                    let suspended = game.with_lan_records(lp, |host, players, _, _| {
                        let key = host.hub.guests[gi12].player;
                        let seen = players.view(key).unwrap().ender[0].clone();
                        players.parts(key).unwrap().ender[1] = added_item.clone();
                        Some(seen)
                    });
                    assert_eq!(suspended, Some(outer_item.clone()));

                    let inner = game.with_lan_records(lp, |host, players, _, _| {
                        let key = host.hub.guests[gi13].player;
                        Some(players.view(key).unwrap().ender[0].clone())
                    });
                    assert_eq!(inner, Some(inner_item.clone()));
                })
                .unwrap();

                assert_eq!(lp.pl.ender_items[0], outer_item);
                assert_eq!(lp.pl.ender_items[1], added_item);
            })
            .unwrap();

            assert_eq!(lp.pl.ender_items[0], host_item);
            assert_eq!(lp.pl.ender_items[1], None);
            let host = game.server.lan.as_ref().unwrap();
            let ender = |conn: u32| {
                let key = host.hub.guest(conn).unwrap().player;
                &game.server.players.get(key).unwrap().server.ender_items
            };
            assert_eq!(ender(12)[0], outer_item);
            assert_eq!(ender(12)[1], added_item);
            assert_eq!(ender(13)[0], inner_item);
            assert_eq!(ender(13)[1], None);
        });
    });
}

/// A merchant's live session belongs to B even while A is acting.
#[test]
#[ignore = "daily"]
fn another_guests_live_merchant_session_is_visible_during_a_turn() {
    use sunrise_sim::merchant::{Session, Trader};
    use {
        sunrise_gameplay::game::server_side::native_merchant_refs::tests::spawn,
        sunrise_gameplay_common::game::server_side::native_merchant_refs::tests::offer,
        sunrise_gameplay_common::game::trading_common::MerchantState,
    };

    with_guests(|game| {
        game.with_turn(|game, lp| {
            let villager = spawn(game, lp, 40, "minecraft:villager");
            let old = offer("minecraft:wheat", "minecraft:emerald");
            let mut live = offer("minecraft:coal", "minecraft:diamond");
            // Opening the screen recomputes the special price for this guest.
            live.special_price_diff = 0;
            let trader_key = entity_key(lp, 40).unwrap();
            let trader_mob = lp.common.lv.bodies.mobs.get_mut(trader_key).unwrap();
            trader_mob.extra.trade = Some(Box::new(Trader {
                offers: vec![old],
                ..Trader::default()
            }));
            trader_mob.extra.flag2 = true;
            let mut session = Session::new(vec![live.clone()], true);
            session.xp = 17;
            session.level = 2;
            game.lan_open_merchant(
                lp,
                13,
                MerchantState {
                    session: Box::new(session),
                    scroll: 0,
                    dragging: false,
                    focused: None,
                    mob: Some(40),
                    name: None,
                },
            );
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    villager.offers(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(vec![
                        sunrise_gameplay_common::game::api_values::test_snapshot(&live)
                    ])
                );
                assert_eq!(
                    villager.xp(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(17)
                );
                assert_eq!(
                    villager.level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(2)
                );
                assert_eq!(
                    villager
                        .trading_player(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .map(|p| p.uuid()),
                    Some(13)
                );
            })
            .unwrap();
        });
    });
}

/// The passenger walk (horizon-rust/horizon#8383) keeps #228's host visibility.
#[test]
#[ignore = "daily"]
fn another_guest_follows_a_vehicle_teleported_during_a_turn() {
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
    with_resident_guests(|game| {
        game.with_turn(|game, lp| {
            let horse = game.res.mob_types().get("minecraft:horse").unwrap().clone();
            admit_mob(game, lp, 42, horse, Vec3::new(3.0, 64.0, 5.0));
            assert!(game.start_riding_target(lp, Target::Guest(13), Target::Mob(42), true));
            // Boarding publishes the seat back to the hub after positioning the body.
            game.guest_boarded(lp, 13, None);
            let vehicle = NativeEntityRefsCommonGameExt1::entity(game, lp, 42).unwrap();
            let rider = NativeEntityRefsCommonGameExt1::entity(game, lp, 13).unwrap();
            // EntityTypes stores the horse's passenger attachment as a float.
            let before = [3.0, 64.0 + (f64::from(1.44375_f32) - 0.6), 5.0];
            let after = [10.0, 70.0 + (f64::from(1.44375_f32) - 0.6), -4.0];
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    rider.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(before)
                );
                assert!(vehicle.teleport_to(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [10.0, 70.0, -4.0],
                    None
                ));
                assert_eq!(
                    vehicle.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some([10.0, 70.0, -4.0])
                );
                assert_eq!(
                    rider.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(after)
                );
                assert_eq!(game.side_guest_vehicle(lp, 13), Some(42));
            })
            .unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mounted_guests_turn_publishes_its_teleport_without_dismounting() {
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_gameplay_common::game::server_side::native_sound_refs::tests::packets;
    use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
    use sunrise_protocol::packets::play::{Clientbound as C, relative};

    with_guests(|game| {
        game.with_turn(|game, lp| {
            let horse = game.res.mob_types().get("minecraft:horse").unwrap().clone();
            admit_mob(game, lp, 42, horse, Vec3::new(3.0, 64.0, 5.0));
            // Ordinary seating sends no teleport. A passenger transition does,
            // even to the same position; both carry the transition's relative axes.
            for (vehicle, teleported, destination) in [
                (Some(42), false, [10.0, 70.0, -4.0]),
                (Some(42), true, [10.0, 70.0, -4.0]),
                (Some(42), true, [3.0, 64.84375, 5.0]),
                (None, true, [10.0, 70.0, -4.0]),
            ] {
                if game.side_guest_vehicle(lp, 13) != vehicle {
                    match vehicle {
                        Some(id) => assert!(game.start_riding_target(
                            lp,
                            Target::Guest(13),
                            Target::Mob(id),
                            true
                        )),
                        None => game
                            .as_player(lp, 13, |game, lp| game.stop_riding(lp))
                            .unwrap(),
                    }
                }
                if vehicle.is_some() {
                    game.guest_boarded(lp, 13, None);
                }
                let (tx, rx) = std::sync::mpsc::channel();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |guest| {
                        guest.sender = PlayerSender::new(tx, Arc::default())
                    })
                    .unwrap();
                game.as_player(lp, 13, |_game, lp| {
                    // The body left by a passenger transition, before the guest
                    // turn publishes it back to the hub and the connection.
                    let body = lp.common.pl.player.as_mut().unwrap();
                    body.position = Vec3::new(destination[0], destination[1], destination[2]);
                    body.teleported = teleported;
                    body.teleported_delta = [true, false, true];
                    lp.common.pl.yaw = 120.0;
                    lp.common.pl.pitch = -15.0;
                })
                .unwrap();
                let guest = game.server.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert_eq!(game.side_guest_vehicle(lp, 13), vehicle);
                let mut positions = Vec::new();
                for packet in packets(&rx) {
                    match packet {
                        C::PlayerPosition(packet) => positions.push(packet),
                        C::SetPassengers(_) => panic!("a passenger transition must not dismount"),
                        _ => {}
                    }
                }
                assert_eq!(positions.len(), usize::from(teleported), "{vehicle:?}");
                if teleported {
                    let packet = &positions[0];
                    assert_eq!(packet.position, destination);
                    assert_eq!(packet.delta, [0.0; 3]);
                    assert_eq!([packet.yaw, packet.pitch], [120.0, -15.0]);
                    assert_eq!(packet.relatives, relative::DELTA_X | relative::DELTA_Z);
                    assert_eq!(resting_body(game, 13).body.position(), destination);
                    assert_eq!(
                        guest.awaiting_teleport,
                        Some((packet.teleport, destination))
                    );
                }
            }
        })
    });
}

/// The split services retain connected identities even while another player's
/// body is swapped in, and still queue acting-player messages after the hook.
#[test]
#[ignore = "daily"]
fn server_services_preserve_identity_and_message_delivery() {
    // Local test binaries live outside `deps`, where the initializer does not run.
    mod_platform::__private::test_platform::install();
    use mod_api::Text;
    use sunrise_gameplay::game::server_side::{ServerAt, ServerAtRef};
    use sunrise_protocol::packets::play::Clientbound as C;
    use sunrise_sim::lan::announced_channels::REGISTER;
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let guests = &mut game.server.lan.as_mut().unwrap().hub.guests;
            let keys = [guests[0].player, guests[1].player];
            guests.update(0, |g| {
                g.set_address("192.0.2.12:25565".parse().unwrap());
                g.brand = "test client".into();
                assert!(
                    g.sender
                        .announced
                        .apply(REGISTER, b"test:first\0test:second")
                );
            });
            guests.update(1, |g| {
                g.set_address("[2001:db8::13]:25566".parse().unwrap());
            });
            let record = game.server.players.get_mut(keys[0]).unwrap();
            record.server.permission = 3;
            record
                .mode_parts()
                .set_mode(sunrise_core::game_mode::GameMode::Creative);
            record.common.abilities.update_for_mode(1);
            game.server
                .players
                .get_mut(keys[1])
                .unwrap()
                .server
                .permission = 1;
            let players = mod_api::Players::server_players(&ServerAtRef { g: game, lp: &*lp });
            assert_eq!(
                players.iter().map(|p| p.uuid()).collect::<Vec<_>>(),
                [12, 13]
            );
            let a = players[0];
            let b = players[1];
            let at = ServerAtRef { g: game, lp: &*lp };
            assert_eq!(mod_api::Players::player_by_name(&at, "GUEST12"), Some(a));
            assert_eq!(mod_api::Players::player_by_name(&at, "missing"), None);
            assert!(mod_api::Players::acting_player(&at).is_none());
            assert_eq!(a.name(&ServerAtRef { g: game, lp: &*lp }), Some("guest12"));
            assert_eq!(
                a.permission_level(&ServerAtRef { g: game, lp: &*lp }),
                Some(3)
            );
            assert_eq!(
                b.permission_level(&ServerAtRef { g: game, lp: &*lp }),
                Some(1)
            );
            assert_eq!(
                a.can_use_game_master_blocks(&ServerAtRef { g: game, lp: &*lp }),
                Some(true)
            );
            assert_eq!(
                a.address(&ServerAtRef { g: game, lp: &*lp }),
                Some("192.0.2.12")
            );
            assert_eq!(
                b.address(&ServerAtRef { g: game, lp: &*lp }),
                Some("2001:db8::13")
            );
            assert_eq!(
                a.client_brand(&ServerAtRef { g: game, lp: &*lp }),
                Some("test client")
            );
            assert_eq!(b.client_brand(&ServerAtRef { g: game, lp: &*lp }), Some(""));
            let channels = a
                .announced_channels(&ServerAtRef { g: game, lp: &*lp })
                .unwrap();
            assert_eq!(channels.as_ref(), ["test:first", "test:second"]);
            let stale = mod_api::__private::game::player_ref(
                mod_api::WorldEpoch::new(player_entity(game, lp, a).epoch().get() + 1),
                mod_api::PlayerRecord::new(12).unwrap(),
                a.uuid(),
            );
            let wrong_entity = mod_api::__private::game::player_ref(
                player_entity(game, lp, b).epoch(),
                mod_api::PlayerRecord::new(13).unwrap(),
                a.uuid(),
            );
            let wrong_uuid = mod_api::__private::game::player_ref(
                player_entity(game, lp, a).epoch(),
                mod_api::PlayerRecord::new(12).unwrap(),
                99,
            );
            for invalid in [stale, wrong_entity, wrong_uuid] {
                assert_eq!(invalid.address(&ServerAtRef { g: game, lp: &*lp }), None);
                assert_eq!(
                    invalid.permission_level(&ServerAtRef { g: game, lp: &*lp }),
                    None
                );
            }
            assert!(mod_api::Commands::run_command(
                &mut ServerAt { g: game, lp },
                "list"
            ));
            game.server.chat_capture = Some(Vec::new());
            mod_api::Commands::feedback(
                &mut ServerAt { g: game, lp },
                Text::literal("command answer"),
                false,
            )
            .unwrap();
            assert_eq!(
                game.server.chat_capture.take().unwrap()[0].plain(),
                "command answer"
            );
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    mod_api::Players::acting_player(&ServerAtRef { g: game, lp: &*lp }),
                    Some(a)
                );
                assert_eq!(
                    mod_api::Players::server_players(&ServerAtRef { g: game, lp: &*lp }),
                    players
                );
                assert_eq!(
                    a.address(&ServerAtRef { g: game, lp: &*lp }),
                    Some("192.0.2.12")
                );
                assert_eq!(
                    b.address(&ServerAtRef { g: game, lp: &*lp }),
                    Some("2001:db8::13")
                );
                assert_eq!(
                    a.permission_level(&ServerAtRef { g: game, lp: &*lp }),
                    Some(3)
                );
                assert_eq!(
                    b.permission_level(&ServerAtRef { g: game, lp: &*lp }),
                    Some(1)
                );
                assert_eq!(
                    a.can_use_game_master_blocks(&ServerAtRef { g: game, lp: &*lp }),
                    Some(true)
                );
                // The command source keeps its snapshot while the live permission changes.
                for (permission, can_use) in [(1, false), (3, true)] {
                    lp.pl.permission = permission;
                    assert_eq!(
                        a.permission_level(&ServerAtRef { g: game, lp: &*lp }),
                        Some(permission)
                    );
                    assert_eq!(
                        a.can_use_game_master_blocks(&ServerAtRef { g: game, lp: &*lp }),
                        Some(can_use)
                    );
                }
                assert!(
                    a.tell(&mut ServerAt { g: game, lp }, Text::literal("chat"))
                        .unwrap()
                );
                assert!(
                    a.action_bar(&mut ServerAt { g: game, lp }, Text::literal("overlay"))
                        .unwrap()
                );
                assert!(
                    a.tab_list(
                        &mut ServerAt { g: game, lp },
                        &Text::literal("header"),
                        &Text::literal("footer")
                    )
                    .unwrap()
                );
                let packets = &lp.pl.out.packets;
                assert!(matches!(&packets[packets.len() - 3], C::SystemChat(p) if !p.overlay));
                assert!(matches!(&packets[packets.len() - 2], C::SystemChat(p) if p.overlay));
                assert!(matches!(&packets[packets.len() - 1], C::TabList(_)));
                assert!(
                    b.tell(&mut ServerAt { g: game, lp }, Text::literal("other player"))
                        .unwrap()
                );
                assert!(b.set_nickname(&mut ServerAt { g: game, lp }, Some("B")));
                assert!(b.set_sleep_ignored(&mut ServerAt { g: game, lp }, true));
                game.as_player(lp, 13, |game, lp| {
                    assert_eq!(
                        mod_api::Players::acting_player(&ServerAtRef { g: game, lp: &*lp }),
                        Some(b)
                    );
                    assert_eq!(
                        mod_api::Players::server_players(&ServerAtRef { g: game, lp: &*lp }),
                        players
                    );
                    assert_eq!(a.name(&ServerAtRef { g: game, lp: &*lp }), Some("guest12"));
                    assert_eq!(
                        a.permission_level(&ServerAtRef { g: game, lp: &*lp }),
                        Some(3)
                    );
                    assert_eq!(
                        b.permission_level(&ServerAtRef { g: game, lp: &*lp }),
                        Some(1)
                    );
                    assert_eq!(
                        a.address(&ServerAtRef { g: game, lp: &*lp }),
                        Some("192.0.2.12")
                    );
                    assert_eq!(
                        b.address(&ServerAtRef { g: game, lp: &*lp }),
                        Some("2001:db8::13")
                    );
                    assert_eq!(
                        a.client_brand(&ServerAtRef { g: game, lp: &*lp }),
                        Some("test client")
                    );
                    assert!(Arc::ptr_eq(
                        &channels,
                        &a.announced_channels(&ServerAtRef { g: game, lp: &*lp })
                            .unwrap()
                    ));
                    assert_eq!(
                        a.game_mode(&ServerAtRef { g: game, lp: &*lp }),
                        None,
                        "body remains displaced"
                    );
                    assert_eq!(
                        a.can_use_game_master_blocks(&ServerAtRef { g: game, lp: &*lp }),
                        None
                    );
                    for invalid in [stale, wrong_entity, wrong_uuid] {
                        assert_eq!(invalid.address(&ServerAtRef { g: game, lp: &*lp }), None);
                        assert_eq!(
                            invalid.permission_level(&ServerAtRef { g: game, lp: &*lp }),
                            None
                        );
                    }
                    assert!(
                        a.tell(
                            &mut ServerAt { g: game, lp },
                            Text::literal("displaced but connected")
                        )
                        .unwrap()
                    );
                })
                .unwrap();
            })
            .unwrap();
            // Vanish is UUID-persistent, not a live-body operation.
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .remove_where(&mut game.server.players, |_| false);
            assert!(a.hide(&mut ServerAt { g: game, lp }, Some(2)));
            assert_eq!(
                game.server.lan.as_ref().unwrap().hub.hidden.get(&12),
                Some(&2)
            );
            assert!(
                !a.tell(&mut ServerAt { g: game, lp }, Text::literal("offline"))
                    .unwrap()
            );
            assert!(!a.set_nickname(&mut ServerAt { g: game, lp }, Some("offline")));
            assert!(!a.set_sleep_ignored(&mut ServerAt { g: game, lp }, true));
            assert_eq!(a.address(&ServerAtRef { g: game, lp: &*lp }), None);
            assert_eq!(a.client_brand(&ServerAtRef { g: game, lp: &*lp }), None);
            assert!(
                a.announced_channels(&ServerAtRef { g: game, lp: &*lp })
                    .is_none()
            );
            assert_eq!(channels.as_ref(), ["test:first", "test:second"]);
            assert_eq!(a.permission_level(&ServerAtRef { g: game, lp: &*lp }), None);
            assert!(!stale.hide(&mut ServerAt { g: game, lp }, None));
            assert_eq!(stale.name(&ServerAtRef { g: game, lp: &*lp }), None);
        });
    });
}

/// Permission reads keep the existing owner and fake-player contracts, not
/// just the connected-player list that the services enumerate.
#[test]
#[ignore = "daily"]
fn canonical_permissions_preserve_owner_and_fake_player_reads() {
    use mod_api::GameMode;
    use sunrise_sim::motion::PlayerMotion;

    with_guests(|game| {
        game.with_turn(|game, lp| {
            let _serving = sunrise_gameplay::game::server_side::integrated::tests::install_serving(
                game, false,
            );
            game.level.player_uuid = Some([0, 0, 0, 99]);
            let mut body = PlayerMotion::new(game.motion, Vec3::new(0.0, 64.0, 0.0));
            body.entity_id = 99;
            lp.common.pl.player.set_live(body);
            game.set_mode(lp, sunrise_command::args::GameMode::Creative);
            let owner = NativeServerGameExt1::player(game, lp, 99).unwrap();
            for (allow, permission) in [(false, 0), (true, 4)] {
                game.set_allow_commands(allow);
                assert_eq!(
                    owner.permission_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(permission)
                );
                assert_eq!(
                    owner.can_use_game_master_blocks(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(allow)
                );
            }
            game.set_mode(lp, sunrise_command::args::GameMode::Survival);
            assert_eq!(
                owner.permission_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(4)
            );
            assert_eq!(
                owner.can_use_game_master_blocks(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                ),
                Some(false)
            );

            game.server.next_entity = 100;
            let level =
                NativeEntityRefsCommonGameExt1::level(game, lp, lp.common.lv.dim().id()).unwrap();
            let fake = game.fake_player(lp, level, 1234, "machine").unwrap();
            let at = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
            assert!(!mod_api::Players::server_players(&at).contains(&fake));
            assert_eq!(mod_api::Players::player_by_name(&at, "machine"), None);
            assert_eq!(
                fake.permission_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0)
            );
            assert_eq!(
                fake.address(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None,
                "no connection outside an acting turn"
            );
            assert_eq!(
                fake.can_use_game_master_blocks(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                ),
                Some(false)
            );
            assert!(fake.set_game_mode(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                GameMode::Creative
            ));
            assert_eq!(
                fake.permission_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0)
            );
            assert_eq!(
                fake.can_use_game_master_blocks(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                ),
                Some(false)
            );
            let conn = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.uuid == fake.uuid())
                .unwrap()
                .conn;
            game.as_player(lp, conn, |game, lp| {
                assert_eq!(
                    fake.permission_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                assert_eq!(
                    fake.address(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(""),
                    "unknown acting address"
                );
                assert_eq!(
                    fake.client_brand(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some("")
                );
                let empty = fake
                    .announced_channels(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp,
                    })
                    .unwrap();
                assert!(empty.is_empty());
                assert!(Arc::ptr_eq(
                    &empty,
                    &fake
                        .announced_channels(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                ));
                assert_eq!(
                    fake.can_use_game_master_blocks(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(false)
                );
            })
            .unwrap();
            assert!(game.player_remove_fake(fake));
            assert_eq!(
                fake.permission_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                fake.address(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
        });
    });
}

/// A turn lists the acting player once, under their own UUID and with their
/// live body. The host's body is displaced for the turn, so it is not listed.
#[test]
#[ignore = "daily"]
fn level_players_name_each_body_once_during_turns() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            place_host(game, lp);
            assert_eq!(level_uuids(game, lp), [99, 12, 13]);
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(level_uuids(game, lp), [12, 13]);
                assert_eq!(game.player_view(lp).unwrap().uuid, [0, 0, 0, 12]);
                lp.common.pl.player.as_mut().unwrap().position.x = 40.0;
                assert_eq!(game.level_players_iter(lp).next().unwrap().position.x, 40.0);
                game.as_player(lp, 13, |game, lp| {
                    assert_eq!(level_uuids(game, lp), [13, 12]);
                    assert!(game.as_player(lp, 12, |_, _lp| ()).is_none());
                })
                .unwrap();
                assert_eq!(level_uuids(game, lp), [12, 13]);
            })
            .unwrap();
            assert_eq!(level_uuids(game, lp), [99, 12, 13]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn level_players_exclude_guests_in_other_levels() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            place_host(game, lp);
            let host = game.server.lan.as_mut().unwrap();
            let elsewhere = host.hub.guests.connection_index(13).unwrap();
            host.hub.guests.update(elsewhere, |guest| {
                guest.dimension = "minecraft:the_nether".to_owned();
            });
            assert_eq!(level_uuids(game, lp), [99, 12]);
            game.as_player(lp, 12, |game, lp| assert_eq!(level_uuids(game, lp), [12]))
                .unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn level_players_exclude_fake_players() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let _serving = sunrise_gameplay::game::server_side::integrated::tests::install_serving(
                game, false,
            );
            place_host(game, lp);
            game.server.next_entity = 100;
            let level =
                NativeEntityRefsCommonGameExt1::level(game, lp, lp.common.lv.dim().id()).unwrap();
            let fake = game.fake_player(lp, level, 1234, "machine").unwrap();
            let conn = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.uuid == fake.uuid())
                .unwrap()
                .conn;
            assert_eq!(level_uuids(game, lp), [99, 12, 13]);
            game.as_player(lp, conn, |game, lp| {
                assert_eq!(level_uuids(game, lp), [12, 13]);
                game.as_player(lp, 12, |game, lp| {
                    assert_eq!(level_uuids(game, lp), [12, 13])
                })
                .unwrap();
            })
            .unwrap();
            assert_eq!(level_uuids(game, lp), [99, 12, 13]);
        });
    });
}

/// A listener sees the newly granted criterion before its recipe reward on
/// both a player's first tick and a resource reload.
#[test]
#[ignore = "daily"]
fn tick_advancement_notice_precedes_recipe_reward() {
    use mod_api::{Hooks, ModEntry, Mods, PlayerAdvancementProgressEvent, ServerHost};
    use std::sync::Mutex;
    use sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases;

    if run_fresh_cases(
        "cut_layout::game::server_side::native_guest_turn_tests::tick_advancement_notice_precedes_recipe_reward",
        "SUNRISE_ADVANCEMENT_ORDER_CHILD",
        &["first", "reload"],
    ) {
        return;
    }
    #[derive(Clone)]
    struct Observer(Arc<Mutex<Vec<Option<bool>>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Observer {
        fn player_advancement_progress(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerAdvancementProgressEvent<'_>,
        ) {
            if event.advancement == "testmod:tick" {
                self.0.lock().unwrap().push(
                    host.player(event.player)
                        .and_then(|p| p.has_discovered_recipe(host, "testmod:reward")),
                );
            }
        }
    }
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "observer",
        Box::new(Observer(observed.clone())),
    )]
    .into();
    mod_platform::__private::install(mods);
    let scratch =
        std::env::temp_dir().join(format!("sunrise-tick-advancement-{}", std::process::id()));
    let dir = scratch.join("data/testmod/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tick.json"), r#"{"criteria":{"seen":{"trigger":"minecraft:tick"}},"rewards":{"recipes":["testmod:reward"]}}"#).unwrap();
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let mut sync = sunrise_sim::lan::data::SyncData::empty();
            sync.advancements = sunrise_sim::lan::ServerAdvancements::load(
                &scratch,
                &sunrise_world::loot::PackOverlay::NONE,
                // Rewards must name a recipe registered in the server's index.
                sunrise_sim::lan::recipes::BookProjections::single_shapeless("testmod:reward"),
                sunrise_world::loot::default_generation(),
                &NoSources,
            );
            let reload =
                std::env::var("SUNRISE_ADVANCEMENT_ORDER_CHILD").as_deref() == Ok("reload");
            let keys: Vec<_> = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .map(|guest| guest.player)
                .collect();
            for key in keys {
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .server
                    .data
                    .disk_loaded = reload;
            }
            game.server.lan.as_mut().unwrap().hub.mods_loaded = reload;
            game.with_advancement_hub(lp, |hub, owners| {
                hub.reload_resources(Arc::new(sync), owners)
            });
            if reload {
                game.run_native_advancement_grants(lp);
            } else {
                game.tick_lan(lp, false);
            }
            let host = game.server.lan.as_ref().unwrap();
            assert!(
                game.server
                    .players
                    .get(host.hub.guest(12).unwrap().player)
                    .unwrap()
                    .server
                    .data
                    .recipe_book
                    .knows("testmod:reward")
            );
            assert_eq!(*observed.lock().unwrap(), vec![Some(false), Some(false)]);
        });
    });
    std::fs::remove_dir_all(scratch).unwrap();
}

/// `PlayerRef::set_selected_slot` from inside the guest's own turn: their state is in place, so
/// the slot is written there, and their client is still told (the put-back at the end of `guest_turn` sends nothing).
#[test]
#[ignore = "daily"]
fn set_selected_slot_tells_an_acting_guests_client() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let (tx, rx) = std::sync::mpsc::channel();
            let host = game.server.lan.as_mut().unwrap();
            let index = host.hub.guests.iter().position(|g| g.conn == 13).unwrap();
            host.hub.guests.update(index, |guest| {
                guest.sender = PlayerSender::new(tx, Arc::default())
            });
            game.as_player(lp, 13, |game, lp| {
                let player = NativeServerGameExt1::player(game, lp, 13).unwrap();
                while rx.try_recv().is_ok() {}
                assert!(player.set_selected_slot(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    8
                ));
                assert!(
                    rx.try_recv().is_ok(),
                    "SetHeldSlot reaches the acting guest's client"
                );
                assert!(!player.set_selected_slot(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    9
                ));
            })
            .unwrap();
            let key = game.server.lan.as_ref().unwrap().hub.guests[index].player;
            assert_eq!(game.server.players.get(key).unwrap().common.selected, 8);
            // Parked again: the write goes to the guest record and is sent the same way.
            let player = NativeServerGameExt1::player(game, lp, 13).unwrap();
            while rx.try_recv().is_ok() {}
            assert!(player.set_selected_slot(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                0
            ));
            assert!(
                rx.try_recv().is_ok(),
                "SetHeldSlot reaches a parked guest's client"
            );
            assert_eq!(game.server.players.get(key).unwrap().common.selected, 0);
        });
    });
}

/// `PlayerRef::drop_stack` hands a refused stack back: an empty one, and one a mod's `item_toss`
/// vetoes, which the game itself would discard.
#[test]
#[ignore = "daily"]
fn a_vetoed_drop_gives_the_stack_back() {
    use mod_api::{Flow, Hooks, ItemTossEvent, ModEntry, ServerHost};
    use mod_platform::testing::with_mods;
    use sunrise_gameplay_common::game::api_values::TryIntoApi;
    use sunrise_items::items::ItemStack;

    struct Veto;
    #[mod_api::__subscriptions]
    impl Hooks for Veto {
        fn item_toss(&self, _: &mut dyn ServerHost, _: &mut ItemTossEvent) -> Flow {
            Flow::Cancel
        }
    }
    let mods = vec![ModEntry::new("veto", Box::new(Veto))];
    with_mods(mods.into(), || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                let player = NativeServerGameExt1::player(game, lp, 13).unwrap();
                let stone = ItemStack::new("minecraft:stone", 3);
                let before = lp.common.lv.bodies.items.iter().len();
                assert_eq!(
                    player.drop_stack(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        stone.try_into_api().unwrap(),
                        true
                    ),
                    Ok(Some(stone.try_into_api().unwrap())),
                    "a vetoed toss comes back whole"
                );
                assert_eq!(
                    lp.common.lv.bodies.items.iter().len(),
                    before,
                    "and makes no item entity"
                );
                let empty = ItemStack::new("minecraft:stone", 0);
                assert_eq!(
                    game.player_drop_stack(lp, player, empty.clone(), false),
                    Some(empty)
                );
            });
        });
    });
}

pub(crate) struct PanicOnDamage(pub(crate) Arc<AtomicUsize>);

#[mod_api::__subscriptions]
impl mod_api::Hooks for PanicOnDamage {
    fn living_incoming_damage(
        &self,
        _: &mut dyn mod_api::HitHost,
        _: &mut mod_api::LivingIncomingDamageEvent<'_>,
    ) -> mod_api::Flow {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("damage listener panic");
    }
}

#[test]
#[ignore = "daily"]
fn guest_damage_unwind_restores_and_next_same_connection_hit_lands() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "panic_once",
        Box::new(PanicOnDamage(calls.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |guest| {
                        guest.loaded = true;
                        guest.load_timeout = 0;
                    })
                    .unwrap();
                game.as_player(lp, 13, |g, lp| {
                    use sunrise_command::args::GameMode;
                    g.set_game_mode(lp, GameMode::Creative);
                    g.set_game_mode(lp, GameMode::Survival);
                })
                .unwrap();
                let outer = game.server.players.actor_conn();
                let position = lp.common.pl.player.as_ref().map(|p| p.position);
                let health = |game: &sunrise_gameplay::game::ServerGame<'_>| {
                    resting_body(game, 13)
                        .body
                        .motion()
                        .unwrap()
                        .health
                        .health()
                };
                let before = health(game);
                let hit =
                    |g: &mut sunrise_gameplay::game::ServerGame<'_>,
                     lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                        g.pvp_land(
                            lp,
                            sunrise_gameplay::game::server_side::lan_pvp::Victim::Guest(13),
                            &sunrise_gameplay::game::server_side::lan_pvp::Strike::test_blow(12),
                        )
                        .is_some()
                    };
                assert!(hit(game, lp));
                assert_eq!(health(game), before - 1.0);
                assert_eq!(
                    take_hook_panics(),
                    [HookPanicReport {
                        mod_id: "panic_once",
                        hook: "living_incoming_damage",
                    }],
                );
                assert!(!game.server.players.in_player_action());
                assert!(
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guests
                        .iter()
                        .all(|g| !game.server.players.is_faulted(g.player))
                );
                assert_eq!(game.server.players.actor_conn(), outer);
                assert_eq!(lp.common.pl.player.as_ref().map(|p| p.position), position);

                expire_guest_damage_cooldown(game, lp, 13);
                assert!(hit(game, lp));
                assert_eq!(health(game), before - 2.0);
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                assert!(take_hook_panics().is_empty());
                assert!(!game.server.players.in_player_action());
                assert_eq!(game.server.players.actor_conn(), outer);
                assert_eq!(lp.common.pl.player.as_ref().map(|p| p.position), position);
                assert_eq!(
                    game.as_player(lp, 13, |g, lp| {
                        assert!(g.as_player(lp, 13, |_, _lp| ()).is_none());
                        42
                    }),
                    Some(42)
                );
                assert_eq!(game.as_player(lp, u32::MAX, |_, _lp| 0), None);
            });
        })
    });
}

#[test]
#[ignore = "daily"]
/// A contained listener panic and an unwinding engine panic both leave the outer capture in
/// place. The same connection's next messaged turn still runs (#2244).
fn guest_message_capture_is_restored_after_a_real_native_panic() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "capture_repro",
        Box::new(PanicOnDamage(calls.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                for conn in [12, 13] {
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(conn, |guest| {
                            guest.loaded = true;
                            guest.load_timeout = 0;
                        })
                        .unwrap();
                    game.as_player(lp, conn, |g, lp| {
                        use sunrise_command::args::GameMode;
                        g.set_game_mode(lp, GameMode::Creative);
                        g.set_game_mode(lp, GameMode::Survival);
                    })
                    .unwrap();
                }
                let outer = game.server.players.actor_conn();
                let feedback = || vec![sunrise_game_data::text::Text::literal("outer feedback")];
                game.server.chat_capture = Some(feedback());
                let hit =
                    |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                     lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                        assert_eq!(game.server.chat_capture, Some(Vec::new()));
                        game.pvp_land(
                            lp,
                            sunrise_gameplay::game::server_side::lan_pvp::Victim::Guest(12),
                            &sunrise_gameplay::game::server_side::lan_pvp::Strike::test_blow(13),
                        )
                        .is_some()
                    };
                assert_eq!(game.as_player_messaged(lp, 13, hit), Some(true));
                assert_eq!(
                    take_hook_panics(),
                    [HookPanicReport {
                        mod_id: "capture_repro",
                        hook: "living_incoming_damage",
                    }],
                );
                assert_eq!(game.server.chat_capture, Some(feedback()));
                assert!(!game.server.players.in_player_action());
                assert!(
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guests
                        .iter()
                        .all(|g| !game.server.players.is_faulted(g.player))
                );
                assert_eq!(game.server.players.actor_conn(), outer);

                let panic = catch_unwind(AssertUnwindSafe(|| {
                    game.as_player_messaged(lp, 13, |game, _lp| {
                        game.server
                            .chat_capture
                            .as_mut()
                            .unwrap()
                            .push(sunrise_game_data::text::Text::literal("guest feedback"));
                        panic!("engine panic during a messaged turn");
                    })
                }))
                .unwrap_err();
                assert_eq!(
                    panic.downcast_ref::<&str>(),
                    Some(&"engine panic during a messaged turn"),
                );
                assert_eq!(game.server.chat_capture, Some(feedback()));
                assert!(!game.server.players.in_player_action());
                assert_eq!(game.server.players.actor_conn(), outer);

                expire_guest_damage_cooldown(game, lp, 12);
                assert_eq!(game.as_player_messaged(lp, 13, hit), Some(true));
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                assert!(take_hook_panics().is_empty());
                assert_eq!(game.server.chat_capture, Some(feedback()));
                assert!(!game.server.players.in_player_action());
                assert_eq!(game.server.players.actor_conn(), outer);
            });
        });
    });
}

pub(crate) struct PanicOnFood(pub(crate) Arc<AtomicUsize>);

#[mod_api::__subscriptions]
impl mod_api::Hooks for PanicOnFood {
    fn food_level_changed(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::FoodLevelChangedEvent<'_>,
    ) -> mod_api::Flow {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("food listener panic");
    }
}

/// A contained food-listener panic at turn end does not block write-back (#2240).
/// A later engine panic still unwinds after the guest is restored.
#[test]
#[ignore = "daily"]
fn a_panic_in_a_turn_end_callback_still_restores_the_guest() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "turn_end_panic",
        Box::new(PanicOnFood(calls.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |guest| {
                        guest.loaded = true;
                        guest.load_timeout = 0;
                    })
                    .unwrap();
                let food = |game: &sunrise_gameplay::game::ServerGame<'_>| {
                    resting_body(game, 13).body.food()
                };
                let before = food(game);
                let outer = game.server.players.actor_conn();
                assert_eq!(
                    game.as_player(lp, 13, |_g, lp| lp
                        .common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .health
                        .food
                        .food -= 3),
                    Some(()),
                );
                assert_eq!(
                    take_hook_panics(),
                    [HookPanicReport {
                        mod_id: "turn_end_panic",
                        hook: "food_level_changed",
                    }],
                );
                assert!(!game.server.players.in_player_action());
                assert!(
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guests
                        .iter()
                        .all(|g| !game.server.players.is_faulted(g.player))
                );
                assert_eq!(game.server.players.actor_conn(), outer);
                assert_eq!(food(game), before - 3);

                let panic = catch_unwind(AssertUnwindSafe(|| {
                    game.as_player(lp, 13, |_g, lp| {
                        lp.common.pl.player.as_mut().unwrap().health.food.food -= 1;
                        panic!("engine panic during a guest turn");
                    })
                }))
                .unwrap_err();
                assert_eq!(
                    panic.downcast_ref::<&str>(),
                    Some(&"engine panic during a guest turn"),
                );
                assert!(!game.server.players.in_player_action());
                assert_eq!(game.server.players.actor_conn(), outer);
                assert_eq!(food(game), before - 4);

                assert_eq!(
                    game.as_player(lp, 13, |_g, lp| {
                        lp.common.pl.player.as_mut().unwrap().health.food.food -= 1;
                        7
                    }),
                    Some(7),
                    "the same connection's next turn runs",
                );
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                assert!(take_hook_panics().is_empty());
                assert_eq!(food(game), before - 5);
                assert!(!game.server.players.in_player_action());
                assert_eq!(game.server.players.actor_conn(), outer);
            });
        });
    });
}

/// `withPermission(level)`: the line is checked at the level the mod gives, whatever the
/// entity's own (a guest's is 0 here), with no ceiling. `TickCommand` needs admins (3), so game
/// masters (2) are refused it and admins run it; `GiveCommand` needs game masters.
#[test]
#[ignore = "daily"]
fn run_command_checks_the_line_at_the_level_given() {
    use mod_api::PermissionLevel::{Admins, All, Gamemasters, Owners};

    with_command_guests("run_command_checks_the_line_at_the_level_given", |game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            let a = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 12).unwrap(),
            );
            assert!(!a.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "give @s minecraft:diamond 1",
                All,
                false
            ));
            assert!(a.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "give @s minecraft:diamond 1",
                Gamemasters,
                false
            ));
            assert!(!a.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "tick query",
                Gamemasters,
                false
            ));
            assert!(a.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "tick query",
                Admins,
                false
            ));
            assert!(a.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "tick query",
                Owners,
                false
            ));
            let stand = summon_stand(game, lp);
            assert!(!stand.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "tick query",
                Gamemasters,
                false
            ));
            assert!(stand.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "tick query",
                Admins,
                false
            ));
        });
    });
}

/// The entity is the executor, from its own position in its level: `@s` is it and `~` its
/// position, not the server spawn's (from there the stand would end at (2, 64, -1)). A player
/// out of a turn, the acting player and another player during that turn are each `@s`.
#[test]
#[ignore = "daily"]
fn run_command_runs_as_the_entity_from_where_it_is() {
    use mod_api::PermissionLevel::Gamemasters;
    use sunrise_items::items::ItemStack;

    with_command_guests("run_command_runs_as_the_entity_from_where_it_is", |game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            let a = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 12).unwrap(),
            );
            let b = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 13).unwrap(),
            );
            let holds = |game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32, item: &str| {
                let stack = ItemStack::new(item, 1);
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(conn)
                    .unwrap()
                    .player;
                game.server
                    .players
                    .get(key)
                    .unwrap()
                    .common
                    .inventory
                    .iter()
                    .flatten()
                    .any(|s| *s == stack)
            };
            let stand = summon_stand(game, lp);
            let guest = |game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32| {
                resting_body(game, conn).body.position()
            };

            assert!(stand.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "/tp @s ~2 ~ ~-1",
                Gamemasters,
                false
            ));
            assert_eq!(
                stand.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([3.5, 70.0, 0.5])
            );
            assert_eq!(guest(game, 12), [3.0, 64.0, 5.0]);
            assert_eq!(guest(game, 13), [3.0, 64.0, 5.0]);

            assert!(a.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "give @s minecraft:diamond 1",
                Gamemasters,
                false
            ));
            game.as_player(lp, 12, |game, lp| {
                assert!(a.run_command(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "give @s minecraft:apple 1",
                    Gamemasters,
                    false
                ));
                assert!(b.run_command(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "give @s minecraft:stick 1",
                    Gamemasters,
                    false
                ));
            })
            .unwrap();
            assert!(holds(game, 12, "minecraft:diamond"));
            assert!(holds(game, 12, "minecraft:apple"));
            assert!(holds(game, 13, "minecraft:stick"));
            assert!(!holds(game, 13, "minecraft:diamond"));
            assert!(!holds(game, 12, "minecraft:stick"));
        });
    });
}

/// A player's source answers them as their own command does, feedback and failure both
/// (`ServerPlayer.commandSource`); another entity's says nothing to anyone, not even the
/// player whose turn it runs in (`CommandSource.NULL`).
#[test]
#[ignore = "daily"]
fn run_command_answers_a_player_and_no_one_for_another_entity() {
    use mod_api::PermissionLevel::Admins;

    let name = "run_command_answers_a_player_and_no_one_for_another_entity";
    with_command_guests(name, |game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            let a = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 12).unwrap(),
            );
            let stand = summon_stand(game, lp);
            game.as_player(lp, 12, |game, lp| {
                for (line, ran) in [("tick query", true), ("kill @e[type=minecraft:pig]", false)] {
                    let before = lp.pl.out.packets.len();
                    assert_eq!(
                        a.run_command(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            line,
                            Admins,
                            false
                        ),
                        ran,
                        "{line}"
                    );
                    assert!(told_since(lp, before), "the player is told: {line}");
                    let before = lp.pl.out.packets.len();
                    assert_eq!(
                        stand.run_command(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            line,
                            Admins,
                            false
                        ),
                        ran,
                        "{line}"
                    );
                    assert!(!told_since(lp, before), "no one is told: {line}");
                }
            })
            .unwrap();
        });
    });
}

/// A line that doesn't parse, or parses and fails, answers false without a panic, and so does a
/// handle of an earlier open or of an entity that is gone.
#[test]
#[ignore = "daily"]
fn run_command_answers_false_for_a_bad_line_or_a_stale_handle() {
    use mod_api::PermissionLevel::Owners;

    let name = "run_command_answers_false_for_a_bad_line_or_a_stale_handle";
    with_command_guests(name, |game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            let a = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 12).unwrap(),
            );
            let stand = summon_stand(game, lp);
            for entity in [a, stand] {
                for line in [
                    "",
                    "/",
                    "no_such_command",
                    "give @s minecraft:diamond many",
                    "tp @s ~ ~ ~ ~ ~ ~ ~",
                    "kill @e[type=minecraft:pig]",
                ] {
                    assert!(
                        !entity.run_command(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            line,
                            Owners,
                            false
                        ),
                        "{line:?}"
                    );
                }
            }
            let stale = mod_api::EntityRef::new(
                mod_api::WorldEpoch::new(a.epoch().get() + 1),
                a.id(),
                mod_api::Incarnation::ENTITY,
            );
            assert!(!stale.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "tick query",
                Owners,
                false
            ));
            assert!(stand.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "kill @s",
                Owners,
                false
            ));
            assert!(!stand.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "tick query",
                Owners,
                false
            ));
        });
    });
}

/// A live player in another dimension is outside the level in place: that level is parked
/// while the hook runs, so the call answers false and nothing runs, neither the part about
/// the player (`give @s`) nor the part about the server (`gamerule`). Back in the level in
/// place, the same player and line run.
#[test]
#[ignore = "daily"]
fn run_command_refuses_a_player_whose_level_is_parked() {
    use mod_api::PermissionLevel::Owners;
    use sunrise_game_data::gamerules::vanilla::SEND_COMMAND_FEEDBACK;
    use sunrise_items::items::ItemStack;

    let name = "run_command_refuses_a_player_whose_level_is_parked";
    with_command_guests(name, |game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            let b = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 13).unwrap(),
            );
            let move_to = |game: &mut sunrise_gameplay::game::ServerGame<'_>, dimension: &str| {
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |guest| guest.dimension = dimension.to_owned())
                    .unwrap();
            };
            let has_stick = |game: &sunrise_gameplay::game::ServerGame<'_>| {
                let stick = ItemStack::new("minecraft:stick", 1);
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(13)
                    .unwrap()
                    .player;
                game.server
                    .players
                    .get(key)
                    .unwrap()
                    .common
                    .inventory
                    .iter()
                    .flatten()
                    .any(|s| *s == stick)
            };
            assert!(game.ui.rules.bool_at(SEND_COMMAND_FEEDBACK));

            move_to(game, "minecraft:the_nether");
            assert!(!b.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "give @s minecraft:stick 1",
                Owners,
                false
            ));
            assert!(!b.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "gamerule send_command_feedback false",
                Owners,
                false
            ));
            assert!(game.ui.rules.bool_at(SEND_COMMAND_FEEDBACK));

            move_to(game, "minecraft:overworld");
            assert!(!has_stick(game));
            assert!(b.run_command(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                "give @s minecraft:stick 1",
                Owners,
                false
            ));
            assert!(has_stick(game));
        });
    });
}

/// `ServerPlayer.createCommandSourceStack`: a player's source is their own position and
/// rotation, also when the mod calls from inside an outer command run from elsewhere
/// (`execute positioned 50 80 50 rotated 90 30 run <a mod's command>`), for a player entered
/// for it and for the acting player in their own turn. From the outer source, `~1 ~ ~ ~10 ~`
/// would put them at (51, 80, 50) facing yaw 100, pitch 30.
#[test]
#[ignore = "daily"]
fn run_command_runs_from_the_players_own_place_inside_an_outer_command() {
    use mod_api::PermissionLevel::Gamemasters;
    use sunrise_gameplay::game::server_side::commands::execute::Source;

    let name = "run_command_runs_from_the_players_own_place_inside_an_outer_command";
    with_command_guests(name, |game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            let a = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 12).unwrap(),
            );
            let b = player_entity(
                game,
                lp,
                NativeServerGameExt1::player(game, lp, 13).unwrap(),
            );
            let place = |game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32| {
                let body = resting_body(game, conn);
                (body.body.position(), [body.yaw, body.pitch])
            };
            let (start, [yaw, pitch]) = place(game, 12);
            assert_eq!(place(game, 13), (start, [yaw, pitch]));
            let outer = Source {
                pos: [50.0, 80.0, 50.0],
                rot: [90.0, 30.0],
                ..game.server_source(lp)
            };
            game.with_source(lp, outer, |game, lp| {
                assert!(b.run_command(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "tp @s ~1 ~ ~ ~10 ~",
                    Gamemasters,
                    false
                ));
                game.as_player(lp, 12, |game, lp| {
                    assert!(a.run_command(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "tp @s ~1 ~ ~ ~10 ~",
                        Gamemasters,
                        false
                    ));
                })
                .unwrap();
            })
            .unwrap();
            for conn in [12, 13] {
                assert_eq!(
                    place(game, conn),
                    ([start[0] + 1.0, start[1], start[2]], [yaw + 10.0, pitch]),
                    "guest {conn}"
                );
            }
        })
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_menu_refs_common::NativeMenuRefsCommonGameExt1;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1;

/// What a guest hears about the riders left on a vehicle it gets out of, in a turn of its own and
/// in a turn nested in another guest's: the same list wherever the other riders are parked.
#[test]
#[ignore = "daily"]
fn a_guest_leaving_a_vehicle_hears_who_still_rides_it() {
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_protocol::packets::play::Clientbound as C;
    use sunrise_sim::lan::Out;
    fn heard(rx: &std::sync::mpsc::Receiver<Out>, boat: u32) -> Vec<Vec<i32>> {
        rx.try_iter()
            .flat_map(|packet| match packet {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => Vec::new(),
            })
            .filter_map(|body| {
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                let id = reader.varint().ok()?;
                match C::decode(id, reader.rest()).ok()? {
                    C::SetPassengers(p) if p.vehicle == boat as i32 => Some(p.passengers),
                    _ => None,
                }
            })
            .collect()
    }
    with_guests(|game| {
        game.with_turn(|game, lp| {
            place_host(game, lp);
            let boat = summon_stand(game, lp).id().get();
            let (tx12, rx12) = std::sync::mpsc::channel();
            let (tx13, rx13) = std::sync::mpsc::channel();
            for (conn, tx) in [(12, tx12), (13, tx13)] {
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(conn, |g| g.sender = PlayerSender::new(tx, Arc::default()))
                    .unwrap();
                game.as_player(lp, conn, |_, _lp| {}).unwrap();
            }
            // Seat order is the order of riding: the host, then guest 12, then guest 13.
            assert!(game.start_riding_target(lp, Target::Player, Target::Stand(boat), true));
            for conn in [12, 13] {
                assert!(game.start_riding_target(
                    lp,
                    Target::Guest(conn),
                    Target::Stand(boat),
                    true
                ));
            }
            let _ = (heard(&rx12, boat), heard(&rx13, boat));
            // The host stays aboard while guest 12 gets out in its own turn.
            game.as_player(lp, 12, |game, lp| game.stop_riding(lp))
                .unwrap();
            let alone = heard(&rx12, boat);
            // Both guests aboard, 12 acting and 13 getting out in its turn nested in 12's.
            assert!(game.start_riding_target(lp, Target::Guest(12), Target::Stand(boat), true));
            let _ = heard(&rx13, boat);
            game.as_player(lp, 12, |game, lp| {
                game.as_player(lp, 13, |game, lp| game.stop_riding(lp))
                    .unwrap();
            })
            .unwrap();
            let nested = heard(&rx13, boat);
            assert_eq!(alone, [[99, 13]]);
            assert_eq!(nested, [[99, 12]]);
        });
    });
}

/// A warm quiet guest turn allocates zero times.
#[test]
#[ignore = "daily"]
fn quiet_warm_guest_turn_does_not_allocate() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            // Warm up body init, crafting grid and advancement tree.
            for pass in 0..2 {
                assert_eq!(game.as_player(lp, 12, |_, _| pass), Some(pass));
            }
            #[cfg(not(any(feature = "system-allocator", feature = "alloc-census")))]
            {
                let (_, control) = sunrise_threads::allocation_count::measure(|| {
                    std::hint::black_box(vec![0u8; 128]);
                });
                assert!(
                    control > 0,
                    "allocation counter did not observe its control"
                );
            }
            let (ran, allocations) =
                sunrise_threads::allocation_count::measure(|| game.as_player(lp, 12, |_, _| 2));
            assert_eq!(ran, Some(2));
            assert_eq!(allocations, 0, "a quiet warm guest turn allocated");
        });
    });
}
