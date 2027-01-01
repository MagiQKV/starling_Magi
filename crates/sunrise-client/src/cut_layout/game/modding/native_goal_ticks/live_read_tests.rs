use mod_api::{
    ActiveEffect, AttributeOperation, EntityId, EntityReadError, EntityRef, Incarnation, LivingRef,
    MobRef,
};
use std::ops::ControlFlow;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::{fixture_resident_column, with_game};
use sunrise_gameplay::game::native_goal_ticks::GoalCx;
use sunrise_sim::mobs;
use sunrise_sim::mobs::{Mob, MobRead, MobSyncedWork, MobType};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

struct OneMob<'a>(MobRead<'a>);
impl mobs::LiveMobs for OneMob<'_> {
    fn find(&self, id: u32) -> Option<MobRead<'_>> {
        (self.0.base.id.get() == id).then_some(self.0)
    }

    fn for_each(&self, visitor: &mut dyn FnMut(MobRead<'_>)) {
        visitor(self.0);
    }
}

/// A mob and its base, built for admission or for a loose read outside the store.
fn loose_mob(kind: Arc<MobType>, id: u32, pos: Vec3, yaw: f32) -> (Mob, EntityBase) {
    let mob = Mob::new(kind, yaw);
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        pos,
        DEFAULT_MAX_AIR,
    );
    (mob, base)
}

/// The live entity `id` names in this level.
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(EntityId::new(id)?)
        .and_then(|occupant| occupant.entity_key())
}

/// Run the public target getter with the actor and the other mob outside `Game`.
pub(crate) fn read_borrowed_target(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    warden: MobRef,
    other: u32,
    tick_conn: u32,
) -> Option<LivingRef> {
    let (_, view) = game
        .lan_guest_views(lp)
        .into_iter()
        .find(|(conn, _)| *conn == tick_conn)
        .unwrap();
    let identity = game.guest_identity(tick_conn).unwrap();
    let actor_key = entity_key(lp, warden.entity().id().get()).unwrap();
    let other_key = entity_key(lp, other).unwrap();
    let mut actor_base = *lp.common.lv.store.base(actor_key).unwrap();
    let mut actor = lp.common.lv.bodies.mobs.remove(actor_key).unwrap();
    let result = {
        let live = OneMob(
            mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, other_key).unwrap(),
        );
        let at = sunrise_gameplay::game::server_side::ServerAtRef {
            g: &*game,
            lp: &*lp,
        };
        let mut world = at.mob_world_base(&[]);
        world.goal_host = Some(&at);
        world.live_mobs = Some(&live);
        world.player = Some(view);
        world.player_identity = Some(identity);
        warden.target(&GoalCx {
            m: &mut actor,
            base: &mut actor_base,
            synced: mobs::mob_synced_ref(&lp.common.lv.store, actor_key).unwrap(),
            w: &world,
            host: &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
        })
    };
    lp.common.lv.bodies.mobs.insert(actor_key, actor);
    result
}

#[test]
#[ignore = "daily"]
fn scoped_host_reads_live_other_mob_before_stale_snapshot() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let (mut actor, mut actor_base) = loose_mob(kind.clone(), 9001, Vec3::ZERO, 0.0);
            let actor_synced = MobSyncedWork::for_mob(&actor, None);
            let (mut other, mut other_base) = loose_mob(kind.clone(), 9002, Vec3::ZERO, 0.0);
            let mut other_synced = MobSyncedWork::for_mob(&other, None);
            let (stale, stale_base) = loose_mob(kind, 9003, Vec3::ZERO, 0.0);
            let stale_synced = MobSyncedWork::for_mob(&stale, None);
            let snapshot = [
                sunrise_gameplay_common::game::creatures::seen(
                    &other,
                    &other_base,
                    other_synced.read(),
                    &sunrise_sim::mobs::EmptyRides,
                    game.level.player_uuid,
                    game.items(),
                ),
                sunrise_gameplay_common::game::creatures::seen(
                    &stale,
                    &stale_base,
                    stale_synced.read(),
                    &sunrise_sim::mobs::EmptyRides,
                    game.level.player_uuid,
                    game.items(),
                ),
            ];
            other_base.yaw = 37.0;
            other_base.pitch = -12.0;
            other.attrs.max_health = 73.0;
            other.add_effect(&mut other_synced, "minecraft:night_vision", 80, 1);
            sunrise_sim::mobs::finalize::add_modifier(
                &mut other,
                sunrise_sim::mobs::finalize::Attr::MovementSpeed,
                "test:loaned_speed",
                0.25,
                sunrise_sim::mobs::finalize::Op::AddMultipliedTotal,
            );
            let live = OneMob(MobRead {
                mob: &other,
                base: &other_base,
                synced: other_synced.read(),
            });
            let at = sunrise_gameplay::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let mut world = at.mob_world_base(&snapshot);
            world.goal_host = Some(&at);
            world.live_mobs = Some(&live);
            let epoch = game.native_lifecycle.epoch().unwrap();
            let entity = EntityRef::new(epoch, other_base.id, Incarnation::ENTITY);
            let own = LivingRef::new(EntityRef::new(epoch, actor_base.id, Incarnation::ENTITY));
            let context = GoalCx {
                m: &mut actor,
                base: &mut actor_base,
                synced: actor_synced.read(),
                w: &world,
                host: &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
            };
            assert_eq!(entity.rotation(&context), Some([37.0, -12.0]));
            let living = LivingRef::new(entity);
            assert_eq!(living.max_health(&context), Some(73.0));
            assert_eq!(
                own.visit_effects(&context, &mut |_| panic!("ticking mob has no effects")),
                Ok(ControlFlow::Continue(()))
            );
            let mut effects = Vec::new();
            assert_eq!(
                living.visit_effects(&context, &mut |effect| {
                    effects.push(effect);
                    ControlFlow::Continue(())
                }),
                Ok(ControlFlow::Continue(()))
            );
            let night_vision =
                mod_platform::__private::part_tests::effect_key("minecraft:night_vision");
            assert_eq!(
                effects,
                [ActiveEffect::new(night_vision, 80, 1, false, true, true)]
            );
            let speed = "minecraft:movement_speed";
            assert_eq!(
                own.visit_attributes(&context, &mut |id| {
                    if id == speed {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                }),
                Ok(ControlFlow::Break(()))
            );
            let mut modifiers = Vec::new();
            assert_eq!(
                living.visit_attribute_modifiers(&context, speed, &mut |m| {
                    modifiers.push((m.id.to_owned(), m.amount, m.operation));
                    ControlFlow::Break(())
                }),
                Ok(ControlFlow::Break(()))
            );
            assert_eq!(
                modifiers,
                [(
                    "test:loaned_speed".to_owned(),
                    0.25,
                    AttributeOperation::AddMultipliedTotal
                )]
            );
            let stale_living =
                LivingRef::new(EntityRef::new(epoch, stale_base.id, Incarnation::ENTITY));
            assert_eq!(
                stale_living.visit_effects(&context, &mut |_| panic!("unloaned effects visited")),
                Err(EntityReadError::Stale)
            );
            assert!(context.lookup_entity(other_base.id.get()).is_some());
            assert!(context.lookup_entity(stale_base.id.get()).is_none());
            assert!(context.lookup_entity(9999).is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn scoped_host_resolves_other_real_players_from_the_game() {
    use std::sync::{
        Arc,
        atomic::{AtomicI32, AtomicUsize},
    };
    use sunrise_gameplay_common::game::test_fixtures::collect_entity_visit;
    use sunrise_protocol::packets::configuration::ClientInformation;
    use sunrise_sim::lan::{Joined, PlayerSender, guest::Guest};

    with_game(|game| {
        game.with_turn(|game, lp| {
            sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan(game, lp);
            for id in [12, 13] {
                let (tx, _rx) = std::sync::mpsc::channel();
                let key = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: id,
                        uuid: u128::from(id),
                        entity_id: id as i32,
                        fake: false,
                        name: format!("guest{id}").into(),
                    },
                )
                .unwrap();
                let mut guest = Guest::new(
                    key,
                    Joined {
                        conn: id,
                        uuid: u128::from(id),
                        name: format!("guest{id}"),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:1".parse().unwrap(),
                        expected: false,
                    },
                    id as i32,
                    [f64::from(id), 64.0, 5.0],
                    10,
                );
                guest.placed = true;
                let body = (id == 13).then(|| {
                    let mut body = sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(f64::from(id), 64.0, 5.0),
                    );
                    body.entity_id = id as i32;
                    body.set_modifier(
                        "minecraft:max_health",
                        "test:guest_health",
                        2.0,
                        "add_value",
                        true,
                    )
                    .unwrap();
                    body
                });
                let server = &mut game.server;
                let mut parts = server.players.get_mut(key).unwrap().body_parts();
                parts.seed([f64::from(id), 64.0, 5.0]);
                if let Some(body) = body {
                    parts.body.install(|_| Box::new(body));
                }
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(guest, &mut server.players);
            }
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let (mut actor, mut actor_base) = loose_mob(kind.clone(), 9001, Vec3::ZERO, 0.0);
            let actor_synced = MobSyncedWork::for_mob(&actor, None);
            let (vehicle, vehicle_base) = loose_mob(kind.clone(), 9002, Vec3::ZERO, 0.0);
            let vehicle_synced = MobSyncedWork::for_mob(&vehicle, None);
            let live = OneMob(MobRead {
                mob: &vehicle,
                base: &vehicle_base,
                synced: vehicle_synced.read(),
            });
            // The player's child remains in Game, so backtracking must cross from Game
            // to the player and then the loaned vehicle before visiting the actor.
            fixture_resident_column(&mut lp.common.lv.world, (0, 0));
            for id in [9001, 9002, 9003] {
                let (mob, base) = loose_mob(kind.clone(), id, Vec3::ZERO, 0.0);
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
            }
            let target = sunrise_gameplay_common::game::commands_common::Target::Mob;
            assert!(game.start_riding_target(lp, target(9001), target(9002), true));
            assert!(game.start_riding_target(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Guest(13),
                target(9002),
                true
            ));
            let (carried_ref, vehicle_player) = {
                let host = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                (
                    game.entity(lp, 9003).unwrap(),
                    game.player(lp, 13).unwrap().body(&host).unwrap().entity(),
                )
            };
            assert_eq!(
                game.entity_ride_player(lp, carried_ref, vehicle_player, true),
                Ok(())
            );
            let at = sunrise_gameplay::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let mut world = at.mob_world_base(&[]);
            world.goal_host = Some(&at);
            world.live_mobs = Some(&live);
            // Deliberately select only one guest: the other remains a real live
            // player and must resolve through the underlying game host.
            world.player_identity = Some(([0, 0, 0, 12], 12));
            let context = GoalCx {
                m: &mut actor,
                base: &mut actor_base,
                synced: actor_synced.read(),
                w: &world,
                host: &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
            };
            let player = context.lookup_player(13).expect("other guest is online");
            let player_entity = player
                .body(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                .unwrap()
                .entity();
            assert_eq!(player_entity.id().get(), 13);
            assert_eq!(context.lookup_entity(13), Some(player_entity));
            let living = context.lookup_living(player_entity).unwrap();
            let mut modifiers = Vec::new();
            assert_eq!(
                living.visit_attribute_modifiers(&context, "minecraft:max_health", &mut |m| {
                    modifiers.push((m.id.to_owned(), m.amount, m.operation));
                    ControlFlow::Continue(())
                }),
                Ok(ControlFlow::Continue(()))
            );
            assert_eq!(
                modifiers,
                [(
                    "test:guest_health".to_owned(),
                    2.0,
                    AttributeOperation::AddValue
                )]
            );
            assert_eq!(
                player_entity.position(&context),
                player_entity.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                })
            );
            assert!(context.lookup_player(999).is_none());

            let vehicle = EntityRef::new(
                player_entity.epoch(),
                EntityId::new(9002).unwrap(),
                Incarnation::ENTITY,
            );
            let active = EntityRef::new(
                vehicle.epoch(),
                EntityId::new(9001).unwrap(),
                Incarnation::ENTITY,
            );
            let carried = EntityRef::new(
                vehicle.epoch(),
                EntityId::new(9003).unwrap(),
                Incarnation::ENTITY,
            );
            assert_eq!(
                collect_entity_visit(|visit| vehicle.visit_passengers(&context, visit)),
                Ok(vec![player_entity, active]),
                "player seats precede loaned mobs at equal boarding places"
            );
            assert_eq!(
                collect_entity_visit(|visit| vehicle.visit_indirect_passengers(&context, visit)),
                Ok(vec![player_entity, carried, active]),
                "a player lends Game's riders before the loaned vehicle's next seat"
            );

            // A temporarily hidden player still owns its seat and the link back to the root.
            game.server.held_out.push(player_entity.id().get());
            let at = sunrise_gameplay::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let mut world = at.mob_world_base(&[]);
            world.goal_host = Some(&at);
            world.live_mobs = Some(&live);
            let context = GoalCx {
                m: &mut actor,
                base: &mut actor_base,
                synced: actor_synced.read(),
                w: &world,
                host: &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
            };
            assert_eq!(
                collect_entity_visit(|visit| vehicle.visit_indirect_passengers(&context, visit)),
                Ok(vec![carried, active])
            );
            assert_eq!(game.server.held_out.pop(), Some(player_entity.id().get()));
        });
    });
}

/// Authoritative living body yaw, including subclass overrides and the scoped goal read.
#[test]
#[ignore = "daily"]
fn body_yaw_targets_live_living_owners_and_respects_overrides() {
    use sunrise_gameplay::game::{
        native_entity_refs::tests::run_fresh_cases, native_guest_turn_tests::with_guests,
    };
    if run_fresh_cases(
        "cut_layout::game::server_side::native_goal_ticks::live_read_tests::body_yaw_targets_live_living_owners_and_respects_overrides",
        "SUNRISE_SERVER_BODY_YAW_CASE",
        &["owners"],
    ) {
        return;
    }

    with_guests(|game| {
        game.with_turn(|game, lp| {
            fixture_resident_column(&mut lp.common.lv.world, (0, 0));
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let (mut mob, base) = loose_mob(kind.clone(), 40, Vec3::ZERO, 5.0);
            mob.head_yaw = 45.0;
            game.admit_new_mob(lp, base, ColdBase::new(), mob);
            let entity = game.entity(lp, 40).expect("the mob's handle");
            assert_eq!(
                entity.set_body_yaw(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    -725.5
                ),
                Ok(true)
            );
            assert_eq!(
                entity.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(-725.5)
            );
            assert_eq!(
                entity.head_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(45.0)
            );
            assert_eq!(
                entity.rotation(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([5.0, 0.0])
            );
            let body = lp
                .common
                .lv
                .bodies
                .mobs
                .get(entity_key(lp, 40).unwrap())
                .unwrap();
            assert_eq!(body.server_old().body_yaw, 5.0);
            assert!(
                !lp.common
                    .lv
                    .store
                    .sync(entity_key(lp, 40).unwrap())
                    .unwrap()
                    .contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
            );

            for (id, name) in [(48, "minecraft:silverfish"), (49, "minecraft:endermite")] {
                let kind = game.res.mob_types().get(name).unwrap().clone();
                let (mob, base) = loose_mob(kind, id, Vec3::ZERO, 5.0);
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let insect = game.entity(lp, id).unwrap();
                assert_eq!(
                    insect.set_body_yaw(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        405.5
                    ),
                    Ok(true)
                );
                assert_eq!(
                    insect.rotation(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some([405.5, 0.0])
                );
                assert_eq!(
                    insect.head_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(5.0)
                );
                assert_eq!(
                    insect.set_body_yaw(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        f32::NAN
                    ),
                    Ok(true)
                );
                assert!(
                    insect
                        .body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                        .is_nan()
                );
                assert_eq!(
                    insect.rotation(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some([405.5, 0.0])
                );
            }
            use sunrise_sim::entity_nbt::{armor_stand_from_nbt, armor_stand_to_nbt};
            let stand = sunrise_sim::entities::ArmorStand::new(Vec3::ZERO, 12.0);
            let mut base = EntityBase::new(
                mod_api::EntityId::new(50).unwrap(),
                mod_api::__private::entity_types::ARMOR_STAND,
                [0, 0, 0, 50],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            base.yaw = 12.0;
            let saved = armor_stand_to_nbt(&stand, &base, None, game.items());
            game.admit_new_armor_stand(
                lp,
                base,
                ColdBase::new(),
                armor_stand_from_nbt(&saved).unwrap().0,
            );
            let stand = game.entity(lp, 50).unwrap();
            assert_eq!(
                stand.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0.0)
            );
            assert_eq!(
                stand.head_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(12.0)
            );
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .armor_stands
                    .get(entity_key(lp, 50).unwrap())
                    .unwrap()
                    .previous_yaw,
                12.0
            );
            assert_eq!(
                stand.set_body_yaw(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    -405.5
                ),
                Ok(true)
            );
            assert_eq!(
                stand.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0.0)
            );
            assert_eq!(
                stand.rotation(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([12.0, 0.0])
            );
            assert_eq!(
                stand.head_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(-405.5)
            );
            let stand_body = lp
                .common
                .lv
                .bodies
                .armor_stands
                .get(entity_key(lp, 50).unwrap())
                .unwrap();
            assert_eq!(stand_body.previous_yaw, -405.5);
            assert_eq!(stand_body.previous_body_yaw, -405.5);
            assert_eq!(stand_body.previous_head_yaw, -405.5);
            // EntityDataAccessor reloads the existing body rather than resetting it.
            let stand_key = entity_key(lp, 50).unwrap();
            lp.common
                .lv
                .bodies
                .armor_stands
                .get_mut(stand_key)
                .unwrap()
                .body_yaw = 50.0;
            game.apply_entity_nbt(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Stand(50),
                saved,
            )
            .unwrap();
            assert_eq!(
                stand.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(50.0)
            );
            assert_eq!(
                stand.head_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(12.0)
            );

            let stale = EntityRef::new(
                mod_api::WorldEpoch::new(entity.epoch().get() + 1),
                entity.id(),
                Incarnation::ENTITY,
            );
            assert_eq!(
                stale.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                stale.set_body_yaw(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    10.0
                ),
                Ok(false)
            );

            let [guest, other_guest] = [12, 13].map(|conn| {
                let host = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                game.player(lp, conn).unwrap().body(&host).unwrap().entity()
            });
            assert_eq!(
                guest.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    guest.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0.0)
                );
                assert_eq!(
                    guest.set_body_yaw(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        85.0
                    ),
                    Ok(true)
                );
                assert_eq!(
                    other_guest.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
            })
            .unwrap();
            assert_eq!(
                guest.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(85.0)
            );
            game.as_player(lp, 13, |game, lp| {
                assert_eq!(
                    other_guest.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0.0)
                );
                assert_eq!(
                    guest.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(85.0)
                );
            })
            .unwrap();
            game.guest_server_tick(lp, 12, true);
            assert_eq!(
                guest.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(50.0)
            );
            let (boat, boat_base) = (
                sunrise_gameplay_common::game::boats_common::Boat::new(
                    "oak".into(),
                    Vec3::ZERO,
                    385.0,
                ),
                EntityBase::new(
                    EntityId::new(51).unwrap(),
                    sunrise_sim::lan::track::settings::kind_by_name("minecraft:oak_boat").unwrap(),
                    [0, 0, 0, 51],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                ),
            );
            game.admit_new_boat(lp, boat_base, ColdBase::new(), boat);
            assert!(game.start_riding_target(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Guest(12),
                sunrise_gameplay_common::game::commands_common::Target::Boat(51),
                true
            ));
            game.guest_vehicle_tick(lp, 12);
            assert_eq!(
                guest.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(385.0)
            );

            let marker_type =
                mod_api::__private::resolved_entity_type_key("minecraft:marker").unwrap();
            let marker_row = sunrise_gameplay_common::game::commands_common::OtherEntity {
                size_answer: None,
                attachment_lifetime: Default::default(),
                knot_check: None,
                interaction: None,
                id: 41,
                kind: "minecraft:marker".into(),
                position: Vec3::ZERO,
                yaw: 30.0,
                pitch: 0.0,
            };
            sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
                game,
                lp,
                EntityBase::new(
                    EntityId::new(41).unwrap(),
                    marker_type,
                    [0, 0, 0, 41],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                ),
                ColdBase::new(),
                sunrise_core::geometry::Aabb::new(Vec3::ZERO, Vec3::ZERO),
                sunrise_sim::store::entity_store::FamilyBody::for_kind(marker_type),
                &[],
                true,
                move |bodies, key| {
                    bodies.others.insert(key, marker_row);
                },
            )
            .unwrap();
            let marker = game.entity(lp, 41).expect("the marker's handle");
            assert_eq!(
                marker.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                marker.set_body_yaw(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    15.0
                ),
                Ok(false)
            );

            let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                Vec3::ZERO,
                540.75,
                sunrise_level::random_source::fresh_entity_random(),
            );
            dragon.id = 100;
            game.admit_dragon(lp, dragon, None);
            let dragon = game.entity(lp, 100).expect("the dragon's handle");
            assert!(game.mob(lp, dragon).is_some());
            assert_eq!(
                dragon.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(540.75)
            );
            assert_eq!(
                dragon.set_body_yaw(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    71.0
                ),
                Ok(true)
            );
            let dragon_key = entity_key(lp, 100).unwrap();
            assert_eq!(
                lp.common.lv.bodies.dragons.get(dragon_key).unwrap().yaw,
                540.75
            );
            let stale_dragon = EntityRef::new(stale.epoch(), dragon.id(), Incarnation::ENTITY);
            assert_eq!(
                stale_dragon.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            let part = game.entity(lp, 101).expect("the dragon head's handle");
            assert_eq!(
                part.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );

            let other_key = entity_key(lp, 40).expect("the mob row");
            let other = lp
                .common
                .lv
                .bodies
                .mobs
                .get(other_key)
                .expect("the mob row");
            let other_base = lp.common.lv.store.base(other_key).unwrap();
            let other_synced = mobs::mob_synced_ref(&lp.common.lv.store, other_key).unwrap();
            let rides = sunrise_gameplay::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let snapshot = [sunrise_gameplay_common::game::creatures::seen(
                other,
                other_base,
                other_synced,
                &rides,
                game.level.player_uuid,
                game.items(),
            )];
            let live = OneMob(MobRead {
                mob: other,
                base: other_base,
                synced: other_synced,
            });
            let (mut actor, mut actor_base) = loose_mob(kind, 9001, Vec3::ZERO, 0.0);
            actor.body_yaw = 815.25;
            let mut actor_synced = MobSyncedWork::for_mob(&actor, None);
            let own = EntityRef::new(entity.epoch(), actor_base.id, Incarnation::ENTITY);
            let at = sunrise_gameplay::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let mut world = at.mob_world_base(&snapshot);
            world.goal_host = Some(&at);
            world.live_mobs = Some(&live);
            let context = GoalCx {
                m: &mut actor,
                base: &mut actor_base,
                synced: actor_synced.read(),
                w: &world,
                host: &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
            };
            assert_eq!(own.body_yaw(&context), Some(815.25));
            assert_eq!(entity.body_yaw(&context), Some(-725.5));
            assert_eq!(dragon.body_yaw(&context), Some(71.0));
            assert_eq!(stale_dragon.body_yaw(&context), None);
            assert_eq!(part.body_yaw(&context), None);
            assert_eq!(stale.body_yaw(&context), None);
            assert_eq!(guest.body_yaw(&context), Some(385.0));
            assert_eq!(other_guest.body_yaw(&context), Some(0.0));
            assert_eq!(marker.body_yaw(&context), None);
            actor_synced.mark_removed(sunrise_sim::store::base::RemovalReason::Discarded);
            let context = GoalCx {
                m: &mut actor,
                base: &mut actor_base,
                synced: actor_synced.read(),
                w: &world,
                host: &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
            };
            assert_eq!(own.body_yaw(&context), None);

            let role = game.options.execution_role;
            game.options.execution_role =
                sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
            assert_eq!(
                entity.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                dragon.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            game.options.execution_role = role;

            game.remove_mob_now(lp, 40, false);
            assert_eq!(
                entity.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            lp.common.lv.bodies.dragons.remove(dragon_key);
            assert_eq!(
                dragon.body_yaw(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
        });
    });
}

/// A player's `getLastHurtMob` read in a goal tick of the very mob it names: the game alone
/// cannot see the mob while it is lent to its tick, and the tick's view resolves it.
#[test]
#[ignore = "daily"]
fn a_players_last_hurt_mob_resolves_the_mob_lent_to_its_tick() {
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::motion::PlayerMotion;
    use {
        sunrise_gameplay::game::native_entity_refs::tests::bind_local_player,
        sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    };

    // Loading resources replaces process-wide tables: the case runs in its own process.
    if run_fresh_cases(
        "cut_layout::game::server_side::native_goal_ticks::live_read_tests::a_players_last_hurt_mob_resolves_the_mob_lent_to_its_tick",
        "SUNRISE_GOAL_LAST_HURT_MOB_CASE",
        &["lent"],
    ) {
        return;
    }
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                .unwrap();
            game.options.dedicated = Some(Vec::new());
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 80.0, 0.5)));
            bind_local_player(game, lp, 20, 123);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let (zombie_mob, zombie_base) = loose_mob(kind, 72, Vec3::new(3.0, 80.0, 0.5), 0.0);
            game.admit_new_mob(lp, zombie_base, ColdBase::new(), zombie_mob);
            lp.common.pl.player.as_mut().unwrap().health.last_hurt_mob = Some((72, 39));
            let player = game.living(lp, game.entity(lp, 20).unwrap()).unwrap();
            let zombie = game.entity(lp, 72).unwrap();
            assert_eq!(
                player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some((zombie, 39))
            );

            let zombie_key = entity_key(lp, 72).unwrap();
            let mut actor_base = *lp.common.lv.store.base(zombie_key).unwrap();
            let mut actor = lp.common.lv.bodies.mobs.remove(zombie_key).unwrap();
            let reads = {
                let at = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let mut world = at.mob_world_base(&[]);
                world.goal_host = Some(&at);
                let context = GoalCx {
                    m: &mut actor,
                    base: &mut actor_base,
                    synced: mobs::mob_synced_ref(&lp.common.lv.store, zombie_key).unwrap(),
                    w: &world,
                    host: &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                };
                (
                    player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp,
                    }),
                    player.last_hurt_mob(&context),
                )
            };
            lp.common.lv.bodies.mobs.insert(zombie_key, actor);
            assert_eq!(reads, (None, Some((zombie, 39))));
        });
    });
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
