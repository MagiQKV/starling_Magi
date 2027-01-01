#![cfg(any(test, feature = "parity-fixtures"))]
#[cfg(test)]
use sunrise_core::geometry::Vec3;
#[cfg(test)]
use sunrise_core::position::{BlockPos, ChunkPos};
#[cfg(test)]
use sunrise_gameplay_common::game::Dim;
#[cfg(test)]
#[path = "tests/portal_spawn_tests.rs"]
pub(crate) mod portal_spawn_tests;

#[cfg(test)]
pub(crate) mod tests {

    use sunrise_gameplay::game::server_side::nether_portal::tests::portal_cooldown_keeps_the_process;
    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;

    use sunrise_gameplay::game::server_side::server_travel::TravelCause;

    use super::*;
    use sunrise_gameplay::game::native_entity_refs::tests::{
        prepare_entity_ticking_neighborhood, with_resident_game,
    };
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay::game::server_side::actors::ActorRef;
    use sunrise_gameplay::game::server_side::nether_portal::Plan;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_sim::nether_portal::ENTITY_DELAY;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
        occupant::ServerOccupant,
    };

    fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }
    fn ids_of(lp: &ServerTurn, keys: impl Iterator<Item = EntityKey>) -> Vec<u32> {
        keys.map(|key| lp.common.lv.store.base(key).unwrap().id.get())
            .collect()
    }
    fn mob_ids(lp: &ServerTurn) -> Vec<u32> {
        ids_of(lp, lp.common.lv.bodies.mobs.iter().map(|(key, _)| key))
    }
    fn item_ids(lp: &ServerTurn) -> Vec<u32> {
        ids_of(lp, lp.common.lv.bodies.items.iter().map(|(key, _)| key))
    }
    fn tnt_ids(lp: &ServerTurn) -> Vec<u32> {
        ids_of(lp, lp.common.lv.bodies.tnts.iter().map(|(key, _)| key))
    }
    fn seat(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        rider: u32,
        vehicle: u32,
    ) {
        assert!(game.try_mount_mob(lp, rider, vehicle));
    }
    fn resident_target_id(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &ServerTurn,
        target: sunrise_gameplay_common::game::commands_common::Target,
    ) -> Option<u32> {
        use sunrise_gameplay_common::game::side_ops::world::SideOps as _;
        sunrise_gameplay::game::server_side::ServerState::side_resident_target_id(lp, game, target)
    }
    /// Enters `dim`, lights the areas the waiting crossings land in, lands them and drains the transfers they raise.
    fn open_arrivals(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        dim: Dim,
    ) {
        game.set_root_dim(lp, dim).unwrap();
        let areas: Vec<BlockPos> = game
            .server
            .portals
            .pending
            .iter()
            .map(|pending| pending.plan.approximate)
            .collect();
        for target in areas {
            for z in (target.z >> 4) - 1..=(target.z >> 4) + 1 {
                for x in (target.x >> 4) - 1..=(target.x >> 4) + 1 {
                    lp.lv.streaming.insert_remote(
                        &mut lp.common.lv.world,
                        sunrise_level::chunk::Chunk::empty(x, z),
                    );
                }
            }
        }
        game.resolve_arrivals(lp);
        game.tick_entities_walk(lp, true).unwrap();
    }
    fn admit_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        id: u32,
        at: Vec3,
        mob: sunrise_sim::mobs::Mob,
    ) -> EntityKey {
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob)
    }

    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    };

    #[test]
    #[ignore = "daily"]
    fn portal_capture_preserves_rejected_objects_and_reverses_admission() {
        with_gate(|game, _, _| {
            game.with_turn(|game, lp| {
            game.options.execution_role =
                sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
            game.options.game_dir = Some(
                std::path::PathBuf::from(std::env::var_os("SUNRISE_HOME").unwrap())
                    .join("portal-tree"),
            );
            game.build_registries();
            game.set_allow_commands(true);
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            assert!(game.run_command(lp, r#"summon minecraft:pig 0 64 0 {UUID:[I;0,0,0,175],Tags:["portal_root"],Passengers:[{id:"minecraft:pig",UUID:[I;0,0,0,175],Passengers:[{id:"minecraft:pig",UUID:[I;0,0,0,176]}]}]}"#));
            let root = mob_ids(lp)
                .into_iter()
                .find(|&id| {
                    game.persist_raw(&lp.common, id)
                        .is_some_and(|t| sunrise_sim::entity_nbt::uuid(t) == Some([0, 0, 0, 175]))
                })
                .unwrap();
            let child = game.mob_passenger_ids(lp, root)[0];
            let leaf = game.mob_passenger_ids(lp, child)[0];
            assert!(mob_ids(lp).contains(&child));
            lp.lv.chunk_ticking.tickets.add_portal((0, 0));
            game.update_chunk_tickets(lp);
            assert!(game.entity_ticking_area(lp)(0, 0));
            game.set_portal_cooldown(lp, leaf);
            let cooldown = lp.lv.portal_states.entities[&leaf].cooldown;
            game.handle_entity_portals(lp);
            assert_eq!(
                lp.lv.portal_states.entities[&leaf].cooldown,
                cooldown
            );
            game.send_through_portal(lp, root, BlockPos::new(0, 64, 0));
            assert_eq!(game.server.portals.pending.len(), 1);
            assert_eq!(mob_ids(lp).len(), 3);
            // Land the queued crossing through the real arrival transform and transfer path.
            game.server.portals.pending[0].plan = Plan::end_portal(
                Dim::Overworld,
                Dim::Overworld,
                BlockPos::new(0, 64, 0),
                0.9,
                0.9,
            );
            assert_eq!(lp.common.lv.dim(), Dim::Overworld);
            game.set_root_dim(lp, Dim::End).unwrap();
            assert_eq!(lp.common.lv.dim(), Dim::End);
            let target = game.server.portals.pending[0].plan.approximate;
            for z in (target.z >> 4) - 1..=(target.z >> 4) + 1 {
                for x in (target.x >> 4) - 1..=(target.x >> 4) + 1 {
                    lp.lv.streaming.insert_remote(
                        &mut lp.common.lv.world,
                        sunrise_level::chunk::Chunk::empty(x, z),
                    );
                }
            }
            game.resolve_arrivals(lp);
            game.tick_entities_walk(lp, true).unwrap();
            assert!(game.server.portals.pending.is_empty());
            let new_root = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .map(|(key, _)| key)
                .find(|&key| {
                    lp.common
                        .lv
                        .store
                        .riding()
                        .vehicle_of(ServerOccupant::Entity(key))
                        .is_none()
                })
                .map(|key| lp.common.lv.store.base(key).unwrap().id.get())
                .unwrap();
            let new_child = game.mob_passenger_ids(lp, new_root)[0];
            let new_leaf = game.mob_passenger_ids(lp, new_child)[0];
            assert_eq!(mob_ids(lp).len(), 3);
            assert!(mob_ids(lp).contains(&new_root));
            assert!(mob_ids(lp).contains(&new_child));
            assert!(mob_ids(lp).contains(&new_leaf));
            assert_eq!(
                lp.lv.portal_states.entities[&new_root].cooldown,
                ENTITY_DELAY
            );
            assert!(
                game.persist_raw(&lp.common, new_root)
                    .unwrap()
                    .get("sunrise:fresh_add")
                    .is_none()
            );
        });
        });
    }
    #[cfg(test)]
    /// Cancels the travel of the entity whose id `spare` holds, and logs each
    /// (entity, dimension, cause) it is asked.
    struct Gate {
        spare: Arc<AtomicU32>,
        heard: Arc<Mutex<Vec<(u32, String, String)>>>,
        discard: bool,
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Gate {
        fn entity_travel_to_dimension(
            &self,
            host: &mut dyn mod_api::ServerHost,
            e: &mut mod_api::EntityTravelToDimensionEvent,
        ) -> mod_api::Flow {
            self.heard.lock().unwrap().push((
                e.entity.id().get(),
                e.dimension.to_string(),
                e.cause.to_string(),
            ));
            let attack = self.spare.load(Ordering::Relaxed);
            if attack == 1002 && e.entity.id().get() == 102 {
                let sibling = mod_api::EntityRef::new(
                    e.entity.epoch(),
                    mod_api::EntityId::new(103).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );
                assert!(sibling.discard(host));
            }
            if self.discard {
                assert!(e.entity.discard(host));
                return mod_api::Flow::Continue;
            }
            if e.entity.id().get() == self.spare.load(Ordering::Relaxed) {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }

    /// Runs `test` with a `Gate` installed, on a server with guests 12 and 13.
    fn with_gate(
        test: impl FnOnce(
            &mut sunrise_gameplay::game::ServerGame<'_>,
            &AtomicU32,
            &Mutex<Vec<(u32, String, String)>>,
        ),
    ) {
        with_gate_mode(false, test);
    }
    fn with_gate_mode(
        discard: bool,
        test: impl FnOnce(
            &mut sunrise_gameplay::game::ServerGame<'_>,
            &AtomicU32,
            &Mutex<Vec<(u32, String, String)>>,
        ),
    ) {
        let spare = Arc::new(AtomicU32::new(0));
        let heard = Arc::default();
        let mods = vec![mod_api::ModEntry::new(
            "gate",
            Box::new(Gate {
                spare: Arc::clone(&spare),
                heard: Arc::clone(&heard),
                discard,
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
                game.options.dedicated = Some(Vec::new());
                test(game, &spare, &heard);
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_follows_the_class_then_the_first_passenger() {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                let boat = sunrise_gameplay_common::game::boats_common::Boat::new(
                    Arc::from("oak"),
                    Vec3::ZERO,
                    0.0,
                );
                let boat_base = EntityBase::new(
                    mod_api::EntityId::new(101).unwrap(),
                    boat.kind(),
                    [0, 0, 0, 101],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_boat(lp, boat_base, ColdBase::new(), boat);
                let cart_base = EntityBase::new(
                    mod_api::EntityId::new(103).unwrap(),
                    sunrise_gameplay_common::game::minecarts::cart_key(
                        sunrise_gameplay_common::game::minecarts::CartKind::Rideable,
                    ),
                    [0, 0, 0, 103],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let cart = sunrise_gameplay_common::game::minecarts::Minecart::new(
                    sunrise_gameplay_common::game::minecarts::CartKind::Rideable,
                    Vec3::ZERO,
                );
                game.admit_new_cart(lp, cart_base, ColdBase::new(), cart);
                let cow_kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                admit_mob(
                    game,
                    lp,
                    102,
                    Vec3::ZERO,
                    sunrise_sim::mobs::Mob::new(cow_kind, 0.0),
                );
                admit_mob(
                    game,
                    lp,
                    104,
                    Vec3::ZERO,
                    sunrise_sim::mobs::Mob::new(pig_kind, 0.0),
                );
                assert_eq!(game.dimension_changing_delay(lp, 12), 10);
                let projectile = sunrise_sim::projectiles::Projectile::new(
                    sunrise_sim::projectiles::ProjectileKind::Snowball,
                    Vec3::ZERO,
                    None,
                );
                let (_, projectile_id) = game
                    .add_projectile(
                        lp,
                        projectile,
                        Vec3::ZERO,
                        sunrise_sim::save::Constructed::from_random(
                            sunrise_core::random::EntityRandom::own(
                                sunrise_core::random::LegacyRandom::new(0),
                            ),
                        ),
                    )
                    .unwrap();
                assert_eq!(game.dimension_changing_delay(lp, projectile_id), 2);
                let entry = BlockPos::new(0, 64, 0);
                // Boats and minecarts (`VehicleEntity`) are 10 whoever rides them; a mob vehicle follows its first passenger (the mob seats first, a player boards ahead of it).
                let cow_id = mod_api::EntityId::new(102).unwrap();
                for (vehicle, by_class) in [(101, true), (103, true), (104, false)] {
                    let target = match vehicle {
                        101 => Target::Boat(vehicle),
                        103 => Target::Cart(vehicle),
                        _ => Target::Mob(vehicle),
                    };
                    for (player, mob, by_rider) in [
                        (false, false, 300),
                        (false, true, 300),
                        (true, false, 10),
                        (true, true, 10),
                    ] {
                        // A minecart seats one passenger, so a player and a mob together cannot be reached.
                        if vehicle == 103 && player && mob {
                            continue;
                        }
                        let expected = if by_class { 10 } else { by_rider };
                        game.for_player(lp, Target::Guest(12), |game, lp| game.stop_riding(lp))
                            .unwrap();
                        game.stop_riding_actor(lp, ActorRef::Entity(cow_id), true)
                            .unwrap();
                        if mob {
                            assert!(game.start_riding_target(lp, Target::Mob(102), target, true));
                        }
                        if player {
                            assert!(game.start_riding_target(lp, Target::Guest(12), target, true));
                        }
                        assert_eq!(
                            game.dimension_changing_delay(lp, vehicle),
                            expected,
                            "vehicle {vehicle}, player {player}, mob {mob}"
                        );
                        portal_cooldown_keeps_the_process(game, lp, vehicle, entry, expected);
                    }
                }
            })
        });
    }
    /// `EntityTravelToDimensionEvent` for server players: both are asked with
    /// their own id, the target level and the cause; the spared one stays, the
    /// other may go.
    #[test]
    #[ignore = "daily"]
    fn a_mod_cancels_one_players_travel_and_allows_the_other() {
        with_gate(|game, spare, heard| {
            game.with_turn(|game, lp| {
                // Guests 12 and 13 are entities 12 and 13.
                spare.store(12, Ordering::Relaxed);
                assert!(!game.server_player_travel_allowed(
                    lp,
                    12,
                    Dim::Nether,
                    TravelCause::NetherPortal
                ));
                assert!(game.server_player_travel_allowed(
                    lp,
                    13,
                    Dim::End,
                    TravelCause::EndPortal
                ));
                assert_eq!(
                    *heard.lock().unwrap(),
                    [
                        (
                            12,
                            "minecraft:the_nether".to_owned(),
                            "nether_portal".to_owned()
                        ),
                        (13, "minecraft:the_end".to_owned(), "end_portal".to_owned()),
                    ]
                );
            });
        });
    }
    /// The same for two dropped items at a Nether portal: the spared one is
    /// still in the level and waits for no arrival, the other has left it for
    /// one.
    #[test]
    #[ignore = "daily"]
    fn a_mod_cancels_one_items_portal_trip_and_allows_the_other() {
        with_gate(|game, spare, heard| {
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let stone = || sunrise_items::items::ItemStack::new("minecraft:stone", 1);
                game.spawn_item(lp, stone(), [0.5, 64.0, 0.5], [0.0; 3], 0);
                game.spawn_item(lp, stone(), [2.5, 64.0, 0.5], [0.0; 3], 0);
                let ids = item_ids(lp);
                assert_eq!(ids.len(), 2);
                spare.store(ids[0], Ordering::Relaxed);
                for id in &ids {
                    game.send_through_portal(lp, *id, BlockPos::new(0, 64, 0));
                }
                assert_eq!(game.server.portals.pending.len(), 2);
                assert!(
                    game.server
                        .portals
                        .pending
                        .iter()
                        .all(|pending| pending.plan.dim == Dim::Nether)
                );
                open_arrivals(game, lp, Dim::Nether);
                assert!(game.server.portals.pending.is_empty());
                let arrived = item_ids(lp);
                assert_eq!(arrived.len(), 1);
                assert_eq!(
                    lp.lv
                        .portal_states
                        .entities
                        .get(&arrived[0])
                        .map(|state| state.cooldown),
                    Some(300)
                );
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                assert_eq!(item_ids(lp), [ids[0]]);
                let nether = || "minecraft:the_nether".to_owned();
                let cause = || "nether_portal".to_owned();
                assert_eq!(
                    *heard.lock().unwrap(),
                    [(ids[0], nether(), cause()), (ids[1], nether(), cause())]
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn discarded_item_does_not_travel() {
        with_gate_mode(true, |game, _, heard| {
            game.with_turn(|game, lp| {
                game.spawn_item(
                    lp,
                    sunrise_items::items::ItemStack::new("minecraft:stone", 1),
                    [0.5, 64.0, 0.5],
                    [0.0; 3],
                    0,
                );
                let id = item_ids(lp)[0];
                game.send_through_portal(lp, id, BlockPos::new(0, 64, 0));
                open_arrivals(game, lp, Dim::Nether);
                assert!(game.server.portals.pending.is_empty());
                assert_eq!(heard.lock().unwrap().len(), 1);
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                assert!(game.level_entity(lp, id as i32).is_none());
                assert_eq!(lp.common.lv.persist.removals.len(), 1);
                game.native_removals_flush(lp);
                assert_eq!(lp.common.lv.bodies.items.iter().len(), 0);
                assert!(lp.common.lv.persist.removals.is_empty());
                game.native_removals_flush(lp);
                assert_eq!(lp.common.lv.bodies.items.iter().len(), 0);
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn discarded_mob_and_tnt_do_not_travel() {
        with_gate_mode(true, |game, _, heard| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                admit_mob(
                    game,
                    lp,
                    101,
                    Vec3::new(0.5, 64.0, 0.5),
                    sunrise_sim::mobs::Mob::new(kind, 0.0),
                );
                game.spawn_primed_tnt(lp, BlockPos::new(2, 64, 0), false, None, None);
                let tnt = *tnt_ids(lp).last().unwrap();
                for id in [101, tnt] {
                    game.send_through_portal(lp, id, BlockPos::new(0, 64, 0));
                }
                open_arrivals(game, lp, Dim::Nether);
                assert!(game.server.portals.pending.is_empty());
                assert_eq!(heard.lock().unwrap().len(), 2);
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                for id in [101, tnt] {
                    assert!(game.level_entity(lp, id as i32).is_none());
                }
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn refused_mob_passenger_stays_behind() {
        with_gate(|game, spare, heard| {
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                for id in [101, 102, 103] {
                    let mob = sunrise_sim::mobs::Mob::new(kind.clone(), 0.0);
                    admit_mob(game, lp, id, Vec3::new(0.5, 64.0, 0.5), mob);
                }
                seat(game, lp, 102, 101);
                seat(game, lp, 103, 101);
                spare.store(102, Ordering::Relaxed);
                game.send_through_portal(lp, 101, BlockPos::new(0, 64, 0));
                assert_eq!(game.server.portals.pending.len(), 1);
                open_arrivals(game, lp, Dim::Nether);
                assert!(game.server.portals.pending.is_empty());
                assert_eq!(mob_ids(lp).len(), 2);
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                assert_eq!(mob_ids(lp), [102]);
                let survivor = entity_key(lp, 102).unwrap();
                assert!(
                    lp.common
                        .lv
                        .store
                        .riding()
                        .vehicle_of(ServerOccupant::Entity(survivor))
                        .is_none()
                );
                assert_eq!(
                    heard
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|e| e.0)
                        .collect::<Vec<_>>(),
                    [101, 102, 103]
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn passenger_callbacks_cannot_revisit_ancestors_or_discarded_siblings() {
        with_gate(|game, spare, heard| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let kind = game.res.mob_types().get("minecraft:camel").unwrap().clone();
                for id in [101, 102, 103] {
                    let mob = sunrise_sim::mobs::Mob::new(kind.clone(), 0.0);
                    admit_mob(game, lp, id, Vec3::new(0.5, 64.0, 0.5), mob);
                }
                seat(game, lp, 102, 101);
                seat(game, lp, 103, 101);
                spare.store(1002, Ordering::Relaxed);
                let root = game.entity(lp, 101).unwrap();
                assert!(game.entity_teleport_to_level(
                    lp,
                    root,
                    "minecraft:the_nether",
                    [0.5, 64.0, 0.5],
                    None
                ));
                game.tick_entities_walk(lp, true).unwrap();
                let ids: Vec<_> = heard.lock().unwrap().iter().map(|e| e.0).collect();
                assert_eq!(ids, vec![101, 102]);
                game.set_root_dim(lp, Dim::Nether).unwrap();
                let riding = lp.common.lv.store.riding();
                for (key, _) in lp.common.lv.bodies.mobs.iter() {
                    let at = ServerOccupant::Entity(key);
                    assert_ne!(
                        riding
                            .vehicle_of(at)
                            .and_then(|vehicle| riding.vehicle_of(vehicle)),
                        Some(at)
                    );
                }
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn portal_arrivals_keep_the_live_opt_out_without_writing_a_waiting_entity() {
        mod_platform::testing::with_mods(Default::default(), || {
            with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    let chunk = (0, 0);
                    let at = BlockPos::new(4, 64, 4);
                    let spawn = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                                 nbt| {
                        let target = game
                            .summon_with_nbt(lp, "minecraft:text_display", [4.0, 64.0, 4.0], nbt)
                            .unwrap()
                            .unwrap();
                        let id = resident_target_id(game, lp, target).unwrap();
                        game.entity(lp, id).unwrap()
                    };
                    let transient = spawn(game, lp, "{UUID:[I;0,0,0,583]}");
                    let persistent = spawn(game, lp, "{UUID:[I;0,0,0,584]}");
                    assert_eq!(
                        transient.set_persistent(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            false
                        ),
                        Ok(true)
                    );
                    game.send_through_portal(lp, transient.id().get(), at);
                    game.send_through_portal(lp, persistent.id().get(), at);
                    assert_eq!(game.server.portals.pending.len(), 2);
                    let level = game.native_current_level(lp).unwrap();
                    assert!(
                        game.level_entity_by_uuid(lp, level, mod_api::EntityUuid(583))
                            .is_some()
                    );
                    let records =
                        game.entity_chunks(lp, &std::collections::HashSet::from([chunk]), false);
                    assert_eq!(records[0].1.len(), 1);
                    assert_eq!(
                        sunrise_sim::entity_nbt::uuid(&records[0].1[0]),
                        Some([0, 0, 0, 584])
                    );
                });
            });
        });
    }
}

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "tests/portal_cooldown_tests.rs"]
pub(crate) mod cooldown_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "nether_portal/arrival_effects_tests.rs"]
pub(crate) mod arrival_effects_tests;

#[cfg(test)]
#[path = "tests/nether_portal_stand_tests.rs"]
pub(crate) mod stand_tests;
