#![cfg(feature = "client")]
use mod_api::__private::entity_types as vt;
use mod_api::EntityId;
use mod_api::{
    BlockPart, BounceOnEvent, BounceRestitutionEvent, Flow, Hooks, LevelRandomHost, LevelSide,
    Registrar, RegistrationContext,
};
use std::sync::{Arc, Mutex};
use sunrise_client_gameplay::game::{ClientGame, ClientTurn};
use sunrise_gameplay::game::{ServerGame, server_side::ServerTurn};
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_gameplay_common::game::commands_common::entity_key_of;
use sunrise_gameplay_common::game::piston_push::{Aabb, Direction, Lid, Vec3};
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::play::{self, Clientbound};
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
    occupant::ClientOccupant,
};
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};
use {
    sunrise_gameplay_common::game::minecarts::CartKind,
    sunrise_gameplay_common::game::minecarts::Minecart,
};

#[derive(Clone, Default)]
struct PushBounce {
    pub restitution: Arc<Mutex<Vec<(bool, i32)>>>,
    landings: Arc<Mutex<Vec<(i32, f64)>>>,
}

#[mod_api::sunrise_part]
impl BlockPart for PushBounce {
    fn bounce_restitution(&self, side: LevelSide<'_>, event: &mut BounceRestitutionEvent<'_>) {
        self.restitution
            .lock()
            .unwrap()
            .push((matches!(side, LevelSide::Client(_)), event.entity));
        event.factor = 1.0;
    }

    fn bounce_on(&self, _: &mut dyn LevelRandomHost, event: &mut BounceOnEvent<'_>) {
        self.landings
            .lock()
            .unwrap()
            .push((event.entity, event.fall_distance));
    }
}

#[mod_api::__subscriptions]
impl Hooks for PushBounce {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let glass = r.block_key("minecraft:glass");
        r.block_part(glass, self.clone());
    }
}

struct RemoveLaterBoat;

#[mod_api::__subscriptions]
impl Hooks for RemoveLaterBoat {
    fn vanilla_game_event(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::VanillaGameEventEvent<'_>,
    ) -> Flow {
        if event.event == "minecraft:bounce" && event.cause == Some(71) {
            assert!(host.entity(72).unwrap().discard(host));
            assert!(host.entity(74).unwrap().discard(host));
        }
        Flow::Continue
    }
}

fn glass_under<'g, G: sunrise_gameplay_common::game::SideGame<'g>>(
    game: &mut G,
    lp: &mut sunrise_gameplay_common::game::CommonTurn,
    xs: &[i32],
) {
    lp.lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let glass = game
        .pack
        .assets
        .registry
        .default_state("minecraft:glass")
        .unwrap();
    for &x in xs {
        lp.lv.world.set(x, 63, 4, glass).unwrap();
    }
}

fn server_boat(game: &mut ServerGame<'_>, lp: &mut ServerTurn, id: u32, at: Vec3, fall: f64) {
    let mut boat = Boat::new("oak".into(), at, 0.0);
    boat.fall_distance = fall;
    let mut base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mod_api::__private::resolved_entity_type_key("minecraft:oak_boat").unwrap(),
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    base.velocity.y = -1.0;
    game.admit_new_boat(lp, base, ColdBase::new(), boat);
}

fn base_at(lp: &sunrise_gameplay_common::game::CommonTurn, id: u32) -> &EntityBase {
    let key = entity_key_of(&lp.lv.store, id).unwrap();
    lp.lv.store.base(key).unwrap()
}

const ME: i32 = 7;

fn join(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    game.init_remote_for_replay(lp).unwrap();
    game.handle_packet(
        lp,
        Clientbound::Login(play::Login {
            player_id: ME,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                seed: 1,
                game_type: 0,
                previous_game_type: None,
                debug: false,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            online_mode: false,
            enforces_secure_chat: false,
        }),
    )
    .unwrap();
}

fn client_boat(
    game: &mut ClientGame<'_>,
    lp: &mut ClientTurn,
    id: u32,
    at: Vec3,
    fall: f64,
) -> EntityKey {
    let boat = Boat::new("oak".into(), at, 0.0);
    let key = game.admit_object_replica(lp, id, boat.kind(), at, [0.0, 0.0], boat.bounds_at(at));
    lp.common.lv.bodies.boats.insert(key, boat);
    let mut edit = game.client.replica_store.edit();
    if let Some((mut live, _)) = edit.turn_view(key) {
        live.set_velocity(Vec3::new(0.0, -1.0, 0.0));
        live.set_fall_distance(fall);
    }
    edit.commit();
    key
}

fn replica_base(game: &ClientGame<'_>, key: EntityKey) -> EntityBase {
    *game.client.replica_store.view().base(key).unwrap()
}

fn place(game: &mut ClientGame<'_>, key: EntityKey, at: Vec3) {
    let mut edit = game.client.replica_store.edit();
    let _ = edit.set_position(ClientOccupant(key), at);
    edit.commit();
}

#[test]
#[ignore = "daily"]
fn a_bounce_listener_can_remove_a_later_lid_target() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::piston_push::restitution_tests::a_bounce_listener_can_remove_a_later_lid_target",
        || {
            let part = PushBounce::default();
            let mods: mod_api::Mods = vec![
                mod_api::ModEntry::new("bounce", Box::new(part.clone())),
                mod_api::ModEntry::new("discard", Box::new(RemoveLaterBoat)),
            ]
            .into();
            mod_platform::testing::with_mods(mods.clone(), || {
                sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
                sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        glass_under(game, &mut lp.common, &[4, 7, 10]);
                        server_boat(game, lp, 71, Vec3::new(4.5, 64.25, 4.5), 5.0);
                        server_boat(game, lp, 72, Vec3::new(8.875, 64.25, 4.5), 0.0);
                        server_boat(game, lp, 73, Vec3::new(10.5, 64.25, 4.5), 0.0);
                        let cart_at = Vec3::new(9.125, 64.25, 3.95);
                        let cart_base = EntityBase::new(
                            EntityId::new(74).unwrap(),
                            mod_api::__private::resolved_entity_type_key("minecraft:minecart")
                                .unwrap(),
                            [0, 0, 0, 74],
                            cart_at,
                            DEFAULT_MAX_AIR,
                        );
                        game.admit_new_cart(
                            lp,
                            cart_base,
                            ColdBase::new(),
                            Minecart::new(CartKind::Rideable, cart_at),
                        );
                        let area = Aabb::new(Vec3::new(3.0, 64.5, 4.5), Vec3::new(12.0, 65.0, 6.0));
                        sunrise_sim::block_contact::in_level(
                            game.tick,
                            Some(lp.common.lv.dim().id()),
                            || {
                                game.lid_push(lp, Lid::Box, area, Vec3::new(-0.5, -0.5, 0.0));
                            },
                        );
                        // Discard retires the handle synchronously; the tick sweep owns
                        // physical removal. The lid must not push that departed row.
                        assert!(game.entity(lp, 72).is_none());
                        assert!(game.entity(lp, 74).is_none());
                        assert_eq!(
                            base_at(&lp.common, 73).position().x,
                            10.0,
                            "neither discarded hull blocks the next boat"
                        );
                        for (key, _) in lp.common.lv.bodies.boats.iter() {
                            let base = lp.common.lv.store.base(key).unwrap();
                            if base.id.get() == 72 {
                                assert_eq!(base.position().y, 64.25);
                                assert_eq!(base.velocity.y, -1.0);
                            } else {
                                assert_eq!(base.position().y, 64.0);
                                assert!(base.velocity.y > 0.0);
                            }
                        }
                        assert_eq!(
                            *part.restitution.lock().unwrap(),
                            [(false, 71), (false, 73)]
                        );
                        assert_eq!(*part.landings.lock().unwrap(), [(71, 0.0), (73, 0.0)]);
                    });
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_downward_shulker_box_lid_bounces_only_the_locally_driven_boat() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::piston_push::restitution_tests::a_downward_shulker_box_lid_bounces_only_the_locally_driven_boat",
        || {
            let part = PushBounce::default();
            let mods: mod_api::Mods =
                vec![mod_api::ModEntry::new("bounce", Box::new(part.clone()))].into();
            mod_platform::testing::with_mods(mods.clone(), || {
                sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
                sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        join(game, lp);
                        glass_under(game, &mut lp.common, &[4, 7]);
                        let driven = client_boat(game, lp, 71, Vec3::new(4.5, 64.25, 4.5), 5.0);
                        let other = client_boat(game, lp, 72, Vec3::new(7.5, 64.25, 4.5), 5.0);
                        game.remote_set_passengers(lp, 71, vec![ME]);
                        let facing = Direction::ALL
                            .iter()
                            .position(|d| *d == Direction::Down)
                            .unwrap() as u8;
                        sunrise_sim::block_contact::in_level(
                            game.tick,
                            Some(lp.common.lv.dim().id()),
                            || {
                                game.push_shulker_local(
                                    lp,
                                    vec![([4, 65, 4], facing, [3.0, 64.5, 3.0, 9.0, 65.0, 6.0])],
                                );
                            },
                        );
                        let base = replica_base(game, driven);
                        assert_eq!(base.position().y, 64.0);
                        assert_eq!(base.fall_distance, 0.0);
                        assert!(base.velocity.y > 0.0);
                        let base = replica_base(game, other);
                        assert_eq!(base.position().y, 64.0);
                        assert!(
                            lp.common
                                .lv
                                .bodies
                                .boats
                                .get(other)
                                .unwrap()
                                .ground
                                .on_ground
                        );
                        assert_eq!(base.fall_distance, 5.0);
                        assert_eq!(base.velocity.y, -1.0);
                        assert_eq!(*part.restitution.lock().unwrap(), [(true, 71)]);
                        assert!(!game.client.replica_store.sync(driven).is_some_and(|bits| {
                            bits.contains(sunrise_sim::store::entity_store::SyncBits::POSITION)
                        }));
                    });
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_shulker_box_lid_stops_a_driven_boat_at_another_boat() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::piston_push::restitution_tests::a_shulker_box_lid_stops_a_driven_boat_at_another_boat",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    join(game, lp);
                    glass_under(game, &mut lp.common, &[4, 6]);
                    let first = client_boat(game, lp, 71, Vec3::new(4.5, 64.25, 4.5), 0.0);
                    let second = client_boat(game, lp, 72, Vec3::new(6.125, 64.25, 4.5), 0.0);
                    game.remote_set_passengers(lp, 71, vec![ME]);
                    let facing = Direction::ALL
                        .iter()
                        .position(|d| *d == Direction::East)
                        .unwrap() as u8;
                    let push =
                        || vec![([4, 64, 4], facing, [4.125, 64.25, 3.5, 4.625, 64.75, 5.5])];
                    game.push_shulker_local(lp, push());
                    // The 1.375-wide hulls are 1.625 blocks apart. The first boat
                    // moves 0.25 blocks before contact, not the lid's requested 0.51.
                    assert_eq!(replica_base(game, first).position().x, 4.75);
                    assert_eq!(replica_base(game, second).position().x, 6.125);

                    // The riding graph can nest vehicles. The same hull on a
                    // shared root is not a collider, even when it isn't a rider of 71.
                    let moved = replica_base(game, first).position();
                    place(game, first, Vec3::new(4.5, moved.y, moved.z));
                    let cart_at = Vec3::new(5.0, 67.0, 4.5);
                    let cart = Minecart::new(CartKind::Rideable, cart_at);
                    let cart_key = game.admit_object_replica(
                        lp,
                        75,
                        vt::MINECART,
                        cart_at,
                        [0.0, 0.0],
                        cart.bounds_at(cart_at),
                    );
                    lp.common.lv.bodies.carts.insert(cart_key, cart);
                    game.remote_set_passengers(lp, 75, vec![71, 72]);
                    game.push_shulker_local(lp, push());
                    assert_eq!(replica_base(game, first).position().x, 4.5 + 0.51);
                    assert_eq!(replica_base(game, second).position().x, 6.125);
                });
            })
        },
    );
}

#[test]
#[ignore = "daily"]
fn an_observing_boat_keeps_the_lid_push_through_its_last_lerp_step() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::piston_push::restitution_tests::an_observing_boat_keeps_the_lid_push_through_its_last_lerp_step",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    join(game, lp);
                    glass_under(game, &mut lp.common, &[4]);
                    let boat_key = client_boat(game, lp, 71, Vec3::new(4.5, 64.0, 4.5), 0.0);
                    game.handle_packet(
                        lp,
                        Clientbound::EntityPositionSync(play::EntityPositionSync {
                            id: 71,
                            path: play::PositionPath::Linear([4.5, 64.375, 4.5]),
                            yaw: 0.0,
                            pitch: 0.0,
                            on_ground: false,
                        }),
                    )
                    .unwrap();
                    game.tick_remote_entities(lp, true);
                    game.tick_remote_entities(lp, true);
                    assert_eq!(replica_base(game, boat_key).position().y, 64.25);

                    let kind = game
                        .res
                        .mob_types()
                        .get("minecraft:shulker")
                        .unwrap()
                        .clone();
                    let shell_at = Vec3::new(4.5, 63.25, 4.5);
                    let mut shell = Mob::new(kind, 0.0);
                    shell.extra.counter = 100; // Open the lid on the boat's final interpolation tick.
                    let shell_key = game.admit_object_replica(
                        lp,
                        72,
                        vt::SHULKER,
                        shell_at,
                        [0.0, 0.0],
                        shell.bounds_at(shell_at),
                    );
                    lp.common.lv.bodies.mobs.insert(shell_key, shell);
                    game.tick_remote_entities(lp, true);
                    let rise = game.client.replicas.live_pose(boat_key).unwrap().old_pos.y - 64.25;
                    assert!(
                        rise > 0.0,
                        "the shulker's lid moves the observer before interpolation"
                    );
                    assert_eq!(replica_base(game, boat_key).position().y, 64.375 + rise);
                });
            })
        },
    );
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
