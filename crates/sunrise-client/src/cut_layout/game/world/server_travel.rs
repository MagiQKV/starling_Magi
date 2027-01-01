#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::Dim;
#[cfg(test)]
pub(crate) mod tests {

    use super::*;
    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;

    use mod_api::ServerHost;
    use sunrise_gameplay::game::native_entity_refs::tests::fixture_resident_column;

    use std::sync::Arc;
    use sunrise_gameplay::game::server_side::ServerTurn;
    use sunrise_gameplay::game::server_side::server_travel::TravelCause;
    use sunrise_gameplay_common::game::commands_common::{Target, entity_uuid_of};
    use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
    use sunrise_sim::nether_portal::PLAYER_DELAY;
    use sunrise_sim::store::key::EntityKey;
    use sunrise_sim::store::occupant::ServerOccupant;

    fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    fn mount_of(lp: &ServerTurn, id: u32) -> Option<u32> {
        let vehicle = lp
            .common
            .lv
            .store
            .riding()
            .vehicle_of(ServerOccupant::Entity(entity_key(lp, id)?))?;
        match vehicle {
            ServerOccupant::Entity(key) => lp.common.lv.store.view().base(key).map(|b| b.id.get()),
            ServerOccupant::Player(_) => panic!("test vehicles are entities"),
        }
    }

    fn position_of(lp: &ServerTurn, id: u32) -> Vec3 {
        lp.common
            .lv
            .store
            .base(entity_key(lp, id).unwrap())
            .unwrap()
            .position()
    }

    fn in_own_process(name: &str, case: &str) -> bool {
        !sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(
            &format!("cut_layout::game::server_side::server_travel::tests::{name}"),
            "SUNRISE_TEST_SERVER_PORTAL_CASE",
            &[case],
        )
    }

    /// Stands guest `conn` at `at` with `body` (none leaves it body-less) and `health`.
    fn stand(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        conn: u32,
        at: [f64; 3],
        body: Option<sunrise_sim::motion::PlayerMotion>,
        health: f32,
    ) {
        let host = game.server.lan.as_ref().unwrap();
        let mut parts = game
            .server
            .players
            .by_conn_mut(host, conn)
            .unwrap()
            .body_parts();
        parts.body.take();
        parts.body.set_health(health);
        parts.body.set_position(at);
        if let Some(body) = body {
            parts.body.install(|_| Box::new(body));
            parts.body.settle(sunrise_sim::lan::HealthApply::Always);
        }
    }

    /// Admits a boat `id` at `at` for a guest to ride.
    fn admit_boat(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        id: u32,
        at: Vec3,
    ) {
        let boat = sunrise_gameplay_common::game::boats_common::Boat::new("oak".into(), at, 0.0);
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            sunrise_sim::lan::track::settings::kind_by_name("minecraft:oak_boat").unwrap(),
            [0, 0, 0, id as i32],
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        game.admit_new_boat(lp, base, sunrise_sim::store::cold::ColdBase::new(), boat);
    }

    fn seat_guest(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        conn: u32,
        boat: u32,
    ) {
        assert!(game.start_riding_target(lp, Target::Guest(conn), Target::Boat(boat), true));
    }

    fn unseat_guest(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        conn: u32,
    ) {
        game.as_player(lp, conn, |game, lp| game.stop_riding(lp))
            .unwrap();
        assert_eq!(game.side_guest_vehicle(lp, conn), None);
    }

    struct CooldownWitness(Arc<std::sync::Mutex<Vec<Option<i32>>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for CooldownWitness {
        fn entity_travel_to_dimension(
            &self,
            host: &mut dyn ServerHost,
            e: &mut mod_api::EntityTravelToDimensionEvent,
        ) -> mod_api::Flow {
            let host: &dyn mod_api::Host = host;
            self.0.lock().unwrap().push(e.entity.portal_cooldown(host));
            mod_api::Flow::Cancel
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_joining_player_keeps_its_saved_portal_cooldown() {
        if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(
            "cut_layout::game::server_side::server_travel::tests::a_joining_player_keeps_its_saved_portal_cooldown",
            "SUNRISE_TEST_SERVER_PORTAL_CASE",
            &["join"],
        ) {
            return;
        }
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                // A player whose file was saved 7 ticks into its cooldown, before its first body.
                let body =
                    sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5));
                stand(game, 12, [3.0, 64.0, 5.0], None, 20.0);
                let host = game.server.lan.as_ref().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, 12)
                    .unwrap()
                    .body_parts()
                    .carry
                    .loaded_body = Some(sunrise_sim::lan::guest::SavedBody::of(&body));
                let host = game.server.lan.as_ref().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, 12)
                    .unwrap()
                    .server
                    .data
                    .persistent = Some(sunrise_core::nbt::Tag::compound([(
                    "PortalCooldown",
                    sunrise_core::nbt::Tag::Int(7),
                )]));
                let tag = game
                    .as_player(lp, 12, |g, lp| g.player_nbt(lp))
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    tag.get("PortalCooldown"),
                    Some(&sunrise_core::nbt::Tag::Int(7))
                );
                // The countdown goes on in the player's record between its turns.
                assert_eq!(
                    game.server
                        .players
                        .by_conn(game.server.lan.as_ref().unwrap(), 12)
                        .unwrap()
                        .common
                        .portal_player
                        .cooldown,
                    7
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_portal_entry_uses_body_sleep_and_vehicle() {
        if !in_own_process("guest_portal_entry_uses_body_sleep_and_vehicle", "entry") {
            return;
        }
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
                chunk.lit = true;
                lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
                let portal = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:nether_portal")
                    .unwrap();
                lp.common.lv.world.set(3, 64, 5, portal).unwrap();
                admit_boat(game, lp, 99, Vec3::new(3.5, 64.0, 5.5));
                let mut seated = false;
                // handlePortal decays the wait first; only a player that may use
                // the portal is then marked inside it, for the next tick.
                for (body, dead, sleeping, riding, expected) in [
                    (true, false, false, false, true),
                    (true, false, true, false, false),
                    (true, false, false, true, false),
                    (true, true, false, false, false),
                    (false, false, false, false, false),
                ] {
                    if std::mem::take(&mut seated) {
                        unseat_guest(game, lp, 12);
                    }
                    let key = game
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(12)
                        .unwrap()
                        .player;
                    *game
                        .server
                        .players
                        .get_mut(key)
                        .unwrap()
                        .mode_parts()
                        .sleeping = sleeping.then_some([3, 64, 5]);
                    let motion = body.then(|| {
                        sunrise_sim::motion::PlayerMotion::new(
                            game.common.motion,
                            Vec3::new(3.5, 64.0, 5.5),
                        )
                    });
                    let health = if dead { 0.0 } else { 20.0 };
                    stand(game, 12, [3.5, 64.0, 5.5], motion, health);
                    if riding {
                        seat_guest(game, lp, 12, 99);
                        seated = true;
                    }
                    game.guest_portal(12).unwrap().process =
                        Some(sunrise_sim::nether_portal::Process {
                            entry: BlockPos::new(3, 64, 5),
                            time: 8,
                            inside: false,
                        });
                    game.handle_server_portal(lp, 12);
                    let process = game.guest_portal(12).unwrap().process.unwrap();
                    assert_eq!(
                        (process.time, process.inside),
                        (4, expected),
                        "body={body} dead={dead} sleeping={sleeping} riding={riding}"
                    );
                }
                // Marked inside last tick with the wait at its threshold, then mounted: handlePortal
                // asks canUsePortal again, so the player stays and the wait does not grow.
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .player;
                *game
                    .server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .mode_parts()
                    .sleeping = None;
                let motion = sunrise_sim::motion::PlayerMotion::new(
                    game.common.motion,
                    Vec3::new(3.5, 64.0, 5.5),
                );
                stand(game, 12, [3.5, 64.0, 5.5], Some(motion), 20.0);
                seat_guest(game, lp, 12, 99);
                let threshold = game.ui.rules.int_at(
                    sunrise_game_data::gamerules::vanilla::PLAYERS_NETHER_PORTAL_DEFAULT_DELAY,
                );
                game.guest_portal(12).unwrap().process =
                    Some(sunrise_sim::nether_portal::Process {
                        entry: BlockPos::new(3, 64, 5),
                        time: threshold,
                        inside: true,
                    });
                game.handle_server_portal(lp, 12);
                assert!(!game.has_pending_travel(12));
                assert_eq!(game.guest_portal_cooldown(12), 0);
                let process = game.guest_portal(12).unwrap().process.unwrap();
                assert_eq!((process.time, process.inside), (threshold, false));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_travel_listener_reads_the_cooldown_the_portal_just_set() {
        if !in_own_process(
            "a_travel_listener_reads_the_cooldown_the_portal_just_set",
            "listener",
        ) {
            return;
        }
        let heard = Arc::default();
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "cooldown-witness",
            Box::new(CooldownWitness(Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.with_turn(|game, lp| {
                    game.common.options.dedicated = Some(Vec::new());
                    let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
                    chunk.lit = true;
                    lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
                    let portal = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:nether_portal")
                        .unwrap();
                    lp.common.lv.world.set(3, 64, 5, portal).unwrap();
                    let motion = sunrise_sim::motion::PlayerMotion::new(
                        game.common.motion,
                        Vec3::new(3.5, 64.0, 5.5),
                    );
                    stand(game, 12, [3.5, 64.0, 5.5], Some(motion), 20.0);
                    // A survival player whose wait reaches the portal's transition time this tick.
                    let threshold = game.ui.rules.int_at(
                        sunrise_game_data::gamerules::vanilla::PLAYERS_NETHER_PORTAL_DEFAULT_DELAY,
                    );
                    game.guest_portal(12).unwrap().process =
                        Some(sunrise_sim::nether_portal::Process {
                            entry: BlockPos::new(3, 64, 5),
                            time: threshold,
                            inside: true,
                        });
                    game.handle_server_portal(lp, 12);
                    // Entity.handlePortal: setPortalCooldown comes before the travel is asked.
                    assert_eq!(*heard.lock().unwrap(), [Some(PLAYER_DELAY)]);
                    // The listener canceled the trip; a fresh wait must come first.
                    assert!(!game.has_pending_travel(12));
                    assert!(game.guest_portal(12).unwrap().process.is_none());
                });
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn natural_carrier_moves_full_objects_and_readmits_the_tree_in_order() {
        use mod_api::{
            AttachmentDescriptor, AttachmentKey, EntityConstructingEvent, Holder, Hooks, HostSide,
        };
        use std::sync::Mutex;
        struct Constructed(
            Arc<Mutex<Vec<Holder>>>,
            Arc<Mutex<Option<AttachmentKey<i32>>>>,
        );
        #[mod_api::__subscriptions]
        impl Hooks for Constructed {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                let state = r
                    .register_attachment_type(AttachmentDescriptor::new(
                        "natural_tree:state",
                        || 0i32,
                    ))
                    .unwrap();
                *self.1.lock().unwrap() = Some(state);
            }
            fn entity_constructing(&self, host: HostSide<'_>, event: &mut EntityConstructingEvent) {
                self.0.lock().unwrap().push(event.holder);
                if let HostSide::Server(host) = host {
                    let state = self
                        .1
                        .lock()
                        .unwrap()
                        .clone()
                        .expect("Constructed registered");
                    state.set(host, event.holder, 41).unwrap();
                }
            }
        }
        for conflict in [false, true] {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let state_slot = Arc::new(Mutex::new(None));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "natural_tree",
                Box::new(Constructed(calls.clone(), state_slot.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                    let state = state_slot
                        .lock()
                        .unwrap()
                        .clone()
                        .expect("Constructed registered");
                    game.options.dedicated = Some(Vec::new());
                    let tag = sunrise_core::nbt::parse_snbt(r#"{
                    id:"minecraft:pig",UUID:[I;703,0,0,1],Pos:[1.0d,80.0d,2.0d],NoAI:1b,
                    Passengers:[
                        {id:"minecraft:cow",UUID:[I;703,0,0,1],Pos:[1.0d,81.0d,2.0d],NoAI:1b,
                         Passengers:[{id:"minecraft:chicken",UUID:[I;703,0,0,2],Pos:[1.0d,82.0d,2.0d],NoAI:1b}]},
                        {id:"minecraft:sheep",UUID:[I;703,0,0,2],Pos:[1.0d,81.0d,2.0d],NoAI:1b}
                    ]
                }"#).unwrap().0;
                    let root = game.load_mob(lp, tag, None).unwrap();
                    let children = game.mob_passenger_ids(lp, root);
                    let (held, sibling) = (children[0], children[1]);
                    let leaf = game.mob_passenger_ids(lp, held)[0];
                    let ids = [root, held, leaf, sibling];
                    state.set(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, Holder::Entity(leaf), 77).unwrap();
                    lp.lv
                        .portal_states
                        .entities
                        .entry(leaf)
                        .or_default()
                        .cooldown = 19;
                    let source = lp.common.lv.dim();
                    game.set_root_dim(lp, Dim::Nether).unwrap();
                    fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                    fixture_resident_column(&mut lp.common.lv.world, (2, 3));
                    let owner = conflict.then(|| {
                    let tag = sunrise_core::nbt::parse_snbt(r#"{id:"minecraft:zombie",UUID:[I;703,0,0,1],Pos:[0.0d,70.0d,0.0d],NoAI:1b}"#).unwrap().0;
                    game.load_mob(lp, tag, None).unwrap()
                });
                    let before = calls.lock().unwrap().clone();
                    // A player's direct mount may be nested below a retained object;
                    // arrival must still carry the actual source root and every sibling.
                    let destination = Vec3::new(32.0, 90.0, 48.0);
                    let departure =
                        sunrise_gameplay::game::server_side::levels::LevelId::loaded(lp, game, source)
                            .unwrap();
                    let arrival = sunrise_gameplay::game::server_side::levels::LevelId::loaded(
                        lp,
                        game,
                        lp.common.lv.dim(),
                    )
                    .unwrap();
                    game.arrive_vehicle(
                        lp,
                        departure,
                        arrival,
                        leaf,
                        destination,
                        90.0,
                        TravelCause::NetherPortal,
                        &[],
                    );
                    assert!(ids.iter().all(|id| game.mob_object(lp, *id).is_some()));
                    assert!(game.entity(lp, root).is_none());
                    assert!(game.entity(lp, sibling).is_none());
                    assert!(game.entity(lp, leaf).is_some());
                    assert_eq!(game.entity(lp, held).is_some(), !conflict);
                    if let Some(owner) = owner {
                        assert!(game.entity(lp, owner).is_some());
                    }
                    assert_eq!(mount_of(lp, held), Some(root));
                    assert_eq!(mount_of(lp, leaf), Some(held));
                    assert_eq!(mount_of(lp, sibling), Some(root));
                    assert_eq!(position_of(lp, root), destination);
                    assert_eq!(position_of(lp, held), Vec3::new(32.0, 91.0, 48.0));
                    assert_eq!(position_of(lp, leaf), Vec3::new(32.0, 92.0, 48.0));
                    assert_eq!(position_of(lp, sibling), Vec3::new(32.0, 91.0, 48.0));
                    assert_eq!(lp.lv.portal_states.entities[&leaf].cooldown, 19);
                    assert_eq!(state.get(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, Holder::Entity(leaf), Clone::clone), Ok(77));
                    if !conflict {
                        assert_eq!(state.get(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, Holder::Entity(held), Clone::clone), Ok(41));
                    }
                    game.native_joins_flush(lp, false, 0);
                    assert_eq!(
                        *calls.lock().unwrap(),
                        before,
                        "arrival must not construct again"
                    );
                    // Another player from the same stack arrives without duplicating it.
                    let departure =
                        sunrise_gameplay::game::server_side::levels::LevelId::loaded(lp, game, source)
                            .unwrap();
                    let arrival = sunrise_gameplay::game::server_side::levels::LevelId::loaded(
                        lp,
                        game,
                        lp.common.lv.dim(),
                    )
                    .unwrap();
                    game.arrive_vehicle(
                        lp,
                        departure,
                        arrival,
                        leaf,
                        destination,
                        90.0,
                        TravelCause::NetherPortal,
                        &[],
                    );
                    assert_eq!(
                        ids.iter()
                            .filter(|id| game.mob_object(lp, **id).is_some())
                            .count(),
                        4
                    );
                    game.set_root_dim(lp, source).unwrap();
                    for id in ids {
                        assert!(game.mob_object(lp, id).is_none());
                        assert!(entity_uuid_of(&lp.common.lv.store, id).is_none());
                        assert!(game.common.persist_raw(&lp.common, id).is_none());
                    }
                    game.set_root_dim(lp, Dim::Nether).unwrap();
                    assert_eq!(state.get(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, Holder::Entity(leaf), Clone::clone), Ok(77));
                    game.native_joins_flush(lp, false, 0);
                    assert_eq!(*calls.lock().unwrap(), before);
                });
                })
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn natural_portal_schedules_a_player_on_a_retained_indirect_vehicle() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                let source = lp.common.lv.dim();
                let tag = sunrise_core::nbt::parse_snbt(
                    r#"{
                id:"minecraft:pig",UUID:[I;704,0,0,1],Pos:[1.0d,80.0d,2.0d],NoAI:1b,
                Passengers:[{id:"minecraft:cow",UUID:[I;704,0,0,1],Pos:[1.0d,81.0d,2.0d],NoAI:1b}]
            }"#,
                )
                .unwrap()
                .0;
                let root = game.load_mob(lp, tag, None).unwrap();
                let held = game.mob_passenger_ids(lp, root)[0];
                let conn = game.server.lan.as_ref().unwrap().hub.guests[0].conn;
                assert!(game.start_riding_target(lp, Target::Guest(conn), Target::Mob(held), true));
                super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                lp.lv.chunk_ticking.tickets.add_portal((0, 0));
                game.update_chunk_tickets(lp);
                assert!(game.entity_ticking_area(lp)(1, 2));
                // Supply the block's real inside notification, then exercise the actual
                // entity portal processor, carrier routing and server trip scheduler.
                let delay = sunrise_sim::nether_portal::ENTITY_DELAY;
                lp.lv
                    .portal_states
                    .entities
                    .entry(root)
                    .or_default()
                    .set_inside(BlockPos::new(1, 80, 2), delay);
                game.handle_entity_portals(lp);
                assert!(
                    game.mob_object(lp, root).is_some(),
                    "route through the player carrier path"
                );
                game.carry_riders_through_portals(lp);
                assert_eq!(game.server.server_trips.len(), 1);
                let trip = &game.server.server_trips[0];
                assert_eq!(trip.source, source);
                assert_eq!(trip.dim, Dim::Nether);
                assert_eq!(
                    trip.vehicle,
                    Some(held),
                    "keep the direct mount in the ticket"
                );
                assert_eq!(lp.common.lv.dim(), source);
                game.set_root_dim(lp, Dim::Nether).unwrap();
                let departure =
                    sunrise_gameplay::game::server_side::levels::LevelId::loaded(lp, game, source)
                        .unwrap();
                let arrival = sunrise_gameplay::game::server_side::levels::LevelId::loaded(
                    lp,
                    game,
                    lp.common.lv.dim(),
                )
                .unwrap();
                game.arrive_vehicle(
                    lp,
                    departure,
                    arrival,
                    held,
                    Vec3::new(32.0, 90.0, 48.0),
                    0.0,
                    TravelCause::NetherPortal,
                    &[],
                );
                assert!(game.mob_object(lp, root).is_some());
                assert!(game.mob_object(lp, held).is_some());
                assert_eq!(mount_of(lp, held), Some(root));
                assert_eq!(game.side_guest_vehicle(lp, conn), Some(held));
            });
        });
    }
}

#[cfg(test)]
pub(crate) mod transfer_lifetime_tests {

    use sunrise_gameplay::game::server_side::server_travel::TravelCause;
    use sunrise_gameplay_common::game::commands_common::entity_uuid_of;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::server_side::server_travel::transfer_lifetime_tests::VALUE;

    use super::*;

    use sunrise_mod_runtime::attachments::{AttachmentLifetime, Attachments, Holder};

    #[test]
    #[ignore = "daily"]
    fn transfer_arrival_rebinds_only_bound_owners_with_the_same_id() {
        for kind in ["minecraft:minecart", "minecraft:oak_boat", "minecraft:pig"] {
            for bound in [true, false] {
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                    sunrise_gameplay::game::native_entity_refs::tests::fixture_resident_column(
                        &mut lp.common.lv.world,
                        (0, 0),
                    );
                    let target = game
                        .summon_with_nbt(lp, kind, [0.5, 70.0, 0.5], "{}")
                        .unwrap()
                        .unwrap();
                    let id = match target {
                        sunrise_gameplay_common::game::commands_common::Target::Cart(id)
                        | sunrise_gameplay_common::game::commands_common::Target::Boat(id)
                        | sunrise_gameplay_common::game::commands_common::Target::Mob(id) => id,
                        _ => panic!("unexpected vehicle target"),
                    };
                    let uuid = game.uuid_for(lp, id);
                    let source = lp.common.lv.dim();
                    let source_ref = game.entity(lp, id).unwrap();
                    let source_index = game.attachment_indexes.entry(source).or_default().clone();
                    let mut map = Attachments::default();
                    VALUE.set(&mut map, Holder::Entity(id), 17).unwrap();
                    let old = if bound {
                        Some(map.bind_index(
                            &source_index,
                            mod_api::AttachmentHolder::Entity(source_ref),
                        ))
                    } else {
                        None
                    };
                    macro_rules! slot {
                        ($list:ident) => {{
                            let body_key = lp.common.lv.store.by_id(mod_api::EntityId::new(id).unwrap()).unwrap().entity_key().unwrap();
                            if let Some(old) = &old {
                                lp.common.lv.bodies.$list.get_mut(body_key).unwrap().attachment_lifetime =
                                    AttachmentLifetime::new(old.clone());
                            }
                        }};
                    }
                    match kind {
                        "minecraft:minecart" => slot!(carts),
                        "minecraft:oak_boat" => slot!(boats),
                        _ => slot!(mobs),
                    }
                    let key = ("test".into(), "transfer".into());
                    let retained = source_index.lock().unwrap().snapshot(&key);
                    let mut stale_map = map.clone();
                    game.entity_attachments.insert(id, map);
                    game.set_root_dim(lp, Dim::Nether).unwrap();
                    sunrise_gameplay::game::native_entity_refs::tests::fixture_resident_column(
                        &mut lp.common.lv.world,
                        (0, 0),
                    );
                    let destination_ref = mod_api::EntityRef::new(
                        game.level(lp, lp.common.lv.dim().id()).unwrap().epoch(),
                        mod_api::EntityId::new(id).unwrap(),
                        mod_api::Incarnation::ENTITY,
                    );
                    assert_eq!(source_ref, destination_ref);
                    let departure =
                        sunrise_gameplay::game::server_side::levels::LevelId::loaded(lp, game, source)
                            .unwrap();
                    let arrival = sunrise_gameplay::game::server_side::levels::LevelId::loaded(
                        lp,
                        game,
                        lp.common.lv.dim(),
                    )
                    .unwrap();
                    game.arrive_vehicle(
                        lp,
                        departure,
                        arrival,
                        id,
                        Vec3::ZERO,
                        0.0,
                        TravelCause::NetherPortal,
                        &[],
                    );
                    macro_rules! transferred {
                        ($list:ident) => {{
                            let parked = game.server.levels.0.home_mut(source).unwrap();
                            assert!(!parked.common.bodies.$list.iter().any(|(key, _)| {
                                parked.common.store.base(key).unwrap().id.get() == id
                            }));
                            assert!(lp.common.lv.bodies.$list.iter().any(|(key, _)| {
                                lp.common.lv.store.base(key).unwrap().id.get() == id
                            }));
                        }};
                    }
                    match kind {
                        "minecraft:minecart" => transferred!(carts),
                        "minecraft:oak_boat" => transferred!(boats),
                        _ => transferred!(mobs),
                    }
                    assert!(source_index.lock().unwrap().snapshot(&key).is_empty());
                    let dim = lp.common.lv.dim();
                    let destination_index = game.attachment_indexes.entry(dim).or_default().clone();
                    let rows = destination_index.lock().unwrap().snapshot(&key);
                    assert_eq!(rows.len(), usize::from(bound));
                    if let Some(old) = old {
                        let body_key = lp.common.lv.store.by_id(mod_api::EntityId::new(id).unwrap()).unwrap().entity_key().unwrap();
                        let current = match kind {
                            "minecraft:minecart" => lp.common.lv.bodies.carts.get(body_key).unwrap().attachment_lifetime.registration().unwrap(),
                            "minecraft:oak_boat" => lp.common.lv.bodies.boats.get(body_key).unwrap().attachment_lifetime.registration().unwrap(),
                            _ => lp.common.lv.bodies.mobs.get(body_key).unwrap().attachment_lifetime.registration().unwrap(),
                        };
                        assert!(!old.same_registration(&current));
                        assert_eq!(
                            rows[0].holder,
                            mod_api::AttachmentHolder::Entity(destination_ref)
                        );
                        assert_eq!(rows[0].entry.read(&VALUE), Ok(&17));
                        assert!(!old.unregister());
                        drop(AttachmentLifetime::new(old));
                        VALUE.set(&mut stale_map, Holder::Entity(id), 99).unwrap();
                        assert_eq!(
                            destination_index.lock().unwrap().snapshot(&key)[0]
                                .entry
                                .read(&VALUE),
                            Ok(&17)
                        );
                        assert_eq!(retained[0].entry.read(&VALUE), Ok(&17));
                        for index in [&source_index, &destination_index] {
                            assert_eq!(index.lock().unwrap().validate_row(&retained[0]),
                                Err(sunrise_mod_runtime::attachments::AttachmentRowError::StaleHolder));
                        }
                        assert_eq!(
                            destination_index.lock().unwrap().validate_row(&rows[0]),
                            Ok(())
                        );
                    }
                    assert_eq!(entity_uuid_of(&lp.common.lv.store, id), Some(uuid));
                });
                });
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod credits_respawn_tests {

    /// Puts `point` in the record as a load does.
    pub(crate) fn set_respawn_point(
        record: &mut sunrise_gameplay::game::server_side::PlayerRecord,
        point: Option<sunrise_sim::lan::SavedRespawn>,
    ) {
        record.server.respawn.saved = point;
    }

    /// The point play left in the record, in its saved form.
    pub(crate) fn respawn_point(
        record: &sunrise_gameplay::game::server_side::PlayerRecord,
    ) -> Option<sunrise_sim::lan::SavedRespawn> {
        let c = record.server.respawn.live()?;
        Some((c.dim.id().to_owned(), c.pos, c.yaw, c.pitch, c.forced))
    }

    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2;
    use sunrise_gameplay_common::game::server_side::server_travel::credits_respawn_tests::ANCHOR;

    use sunrise_gameplay_common::game::server_side::server_travel::credits_respawn_tests::placed_guest;

    use sunrise_gameplay_common::game::server_side::server_travel::credits_respawn_tests::received_packets;

    use sunrise_gameplay::game::server_side::server_travel::credits_respawn_tests::charge_anchor;

    use sunrise_gameplay::game::server_side::server_travel::credits_respawn_tests::light_spawn_chunks;

    use sunrise_gameplay_common::game::Dim;

    use std::sync::{Arc, mpsc};

    use sunrise_level::chunk::Chunk;

    use sunrise_protocol::packets::play::{self, Clientbound as C, Serverbound as S};

    use sunrise_sim::lan::{NetConfig, Out, guest::InboxItem, hub::HubConfig};

    /// `ServerGamePacketListenerImpl.handleClientCommand(PERFORM_RESPAWN)` for a
    /// player who won the game: `restartClientLoadTimerAfterRespawn`, so the
    /// respawned player is not loaded (its actions wait, `isInvulnerableTo`
    /// spares it) until the client says so or 60 ticks pass.
    #[test]
    #[ignore = "daily"]
    fn the_credits_respawn_waits_for_the_client_to_load() {
        let mut resources = None;
        let (_scratch, mut fixture, rx) = server_with_a_nether_anchor(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
        let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
        let record = game.server.players.get_mut(key).unwrap();
        set_respawn_point(record, None);
        let mode = record.mode_parts();
        *mode.spawn = Some(sunrise_core::geometry::Vec3::new(0.5, 100.0, 0.5));
        game.server.players.get_mut(key).unwrap().server.data.persistent =
            Some(sunrise_core::nbt::Tag::compound([(
                "NeoForgeData",
                sunrise_core::nbt::Tag::compound([
                    ("outside", sunrise_core::nbt::Tag::Int(1)),
                    (
                        "PlayerPersisted",
                        sunrise_core::nbt::Tag::compound([(
                            "inside",
                            sunrise_core::nbt::Tag::Int(2),
                        )]),
                    ),
                ]),
            )]));
        let host = game.server.lan.as_mut().unwrap();
        let mut body = game.server.players.by_conn_mut(host, 2).unwrap().body_parts();
        body.body.set_health(13.0);
        body.body.set_food(9, 2.0);
        host.hub.sync_guest_after_tick(lp.lv.hub_level(), 2, &mut game.server.players);
        assert!(host.hub.guests[0].sent_health.is_some());
        let read = sunrise_sim::lan::GuestRead::of(&host.hub.guests[0], &game.server.players);
        assert!(read.unwrap().client_loaded());
        rx.try_iter().for_each(drop);

        game.remove_old_player_for_clone(lp, 2, false);
        let host = game.server.lan.as_mut().unwrap();
        host.hub.guests.update(0, |g| {
            g.inbox.push_back(InboxItem::Packet(
                S::ClientCommand(play::ClientCommand { action: 0 }),
                None,
            ));
        });
        let key = host.hub.guests[0].player;
        game.server.players.get_mut(key).unwrap().server.data.won_game = true;
        game.tick_lan_ingress(lp);
        let host = game.server.lan.as_mut().unwrap();
        host.hub.sync_guest_after_tick(lp.lv.hub_level(), 2, &mut game.server.players);
        let delivered: Vec<_> = received_packets(&rx).collect();
        assert!(delivered.iter().any(|packet| matches!(packet,
            C::SetHealth(health) if (health.health, health.food, health.saturation) == (13.0, 9, 2.0)
        )));
        assert!(
            delivered
                .iter()
                .any(|packet| matches!(packet, C::SetEntityData(data) if data.id == 2))
        );
        let guest = &host.hub.guests[0];
        let record = game.server.players.get(guest.player).unwrap();
        assert!(!record.server.data.won_game, "the credits are over");
        assert_eq!(guest.load_timeout, 60);
        assert!(guest.loading);
        assert!(!sunrise_sim::lan::GuestRead::of(guest, &game.server.players).unwrap().client_loaded());
        assert_eq!(
            record
                .server
                .data
                .persistent
                .as_ref()
                .and_then(|tag| tag.get("NeoForgeData")),
            Some(&sunrise_core::nbt::Tag::compound([(
                "PlayerPersisted",
                sunrise_core::nbt::Tag::compound([("inside", sunrise_core::nbt::Tag::Int(2))]),
            )])),
            "the real first-End-exit path drops only data outside PlayerPersisted"
        );});
    }
    /// A scratch server whose Overworld guest has a Nether respawn point.
    pub(super) fn server_with_a_nether_anchor<'a>(
        resources: &'a mut Option<Arc<sunrise_gameplay_common::game::Resources>>,
    ) -> (
        tempfile::TempDir,
        sunrise_gameplay::game::game_tests::tests::TestServerGame<'a>,
        mpsc::Receiver<Out>,
    ) {
        let scratch = tempfile::tempdir().unwrap();
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
        let game = fixture.game_mut();
        let rx = game.with_turn(|game, lp| {
            game.server.session.install_fixture_root(scratch.path());
            // The world spawn a player without a point of its own comes back to.
            game.level.world_spawn = Some([0, 100, 0]);
            game.lan_host(
                lp,
                sunrise_gameplay::game::server_side::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    listen: false,
                    announce: false,
                    ..NetConfig::loopback(0, "credits-anchor-test".into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: true,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let player = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: 2,
                    uuid: 332,
                    entity_id: 2,
                    fake: false,
                    name: "Guest2".into(),
                },
            )
            .unwrap();
            let (mut guest, rx) = placed_guest(2, Dim::Overworld, [0.5, 100.0, 0.5]);
            guest.player = player;
            game.server
                .players
                .get_mut(player)
                .unwrap()
                .body_parts()
                .seed([0.5, 100.0, 0.5]);
            set_respawn_point(
                game.server.players.get_mut(player).unwrap(),
                Some((Dim::Nether.id().into(), ANCHOR, 0.0, 0.0, false)),
            );
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(guest, &mut game.server.players);
            rx
        });
        (scratch, fixture, rx)
    }
    /// A player whose own point is a charged Nether anchor and who has seen the
    /// credits comes back at that anchor, in the Nether, and the anchor keeps
    /// its charge: `PlayerList.respawn(keepAllPlayerData = true)` resolves the
    /// point in the config's own level and does not use the block up
    /// (`ServerPlayer.findRespawnPositionAndUseSpawnBlock(false, ..)`).
    #[test]
    #[ignore = "daily"]
    fn the_credits_respawn_returns_to_a_nether_anchor_and_keeps_its_charge() {
        let mut resources = None;
        let (_scratch, mut fixture, _rx) = server_with_a_nether_anchor(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.remove_old_player_for_clone(lp, 2, false);
            let key = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(2)
                .unwrap()
                .player;
            game.server
                .players
                .get_mut(key)
                .unwrap()
                .server
                .data
                .won_game = true;
            game.guest_respawn(lp, 2);
            assert_eq!(
                game.server.lan.as_ref().unwrap().hub.guests[0].dimension,
                "minecraft:overworld",
                "the credits respawn doesn't place a replacement before checking the anchor"
            );

            // The Nether loads around the anchor, which holds one charge.
            game.set_root_dim(lp, Dim::Nether).unwrap();
            light_spawn_chunks(game, lp);
            let charged = charge_anchor(game, lp);
            game.tick_server_travel(lp);

            // RespawnAnchorBlock.findStandUpPosition: the block's top is the only
            // spot with a floor under it here (`DismountHelper.findSafeDismountLocation`).
            let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
            let at = game
                .server
                .players
                .get(guest.player)
                .unwrap()
                .body_view()
                .body
                .position();
            assert_eq!(at, [10.5, 101.0, 10.5], "the player stands on its anchor");
            assert_eq!(guest.dimension, "minecraft:the_nether");
            // PlayerList.respawn copies the point when its block resolved.
            assert_eq!(
                respawn_point(game.server.players.get(guest.player).unwrap()).map(|r| r.1),
                Some(ANCHOR),
                "the point stays the player's own"
            );
            assert_eq!(
                lp.common.lv.world.block(ANCHOR[0], ANCHOR[1], ANCHOR[2]),
                charged,
                "the anchor keeps its charge"
            );
            assert!(!game.on_server_trip(2), "the trip has arrived");
        });
    }
    /// A spectator that right-clicks the exit portal in the End leaves for the
    /// level of its own point, not the Overworld: a spectator is a
    /// `ServerPlayer`, so `EndPortalBlock.getPortalDestination` resolves its
    /// point too (`findRespawnPositionAndUseSpawnBlock(false, ..)`).
    #[test]
    #[ignore = "daily"]
    fn a_spectator_leaves_the_end_for_its_nether_point() {
        let mut resources = None;
        let (_scratch, mut fixture, _rx) = server_with_a_nether_anchor(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.dimension = "minecraft:the_end".into();
            });
            let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
            game.server
                .players
                .get_mut(key)
                .unwrap()
                .mode_parts()
                .set_mode(sunrise_core::game_mode::GameMode::Spectator);
            game.server
                .players
                .get_mut(key)
                .unwrap()
                .server
                .data
                .seen_credits = true;
            game.set_root_dim(lp, Dim::End).unwrap();
            lp.lv
                .streaming
                .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
            let portal = [0, 100, 0];
            assert!(
                game.set_state_named(lp, portal, "minecraft:end_portal", &[])
                    .unwrap()
            );
            assert!(game.spectator_use_portal(lp, 2, 0, portal));
            assert!(
                game.has_pending_travel(2),
                "still searching the saved point"
            );
            assert!(
                !game.on_server_trip(2),
                "the spectator stays active in the End"
            );
            assert_eq!(game.command_guest(2).unwrap().dimension, Dim::End.id());
            game.set_root_dim(lp, Dim::Nether).unwrap();
            light_spawn_chunks(game, lp);
            charge_anchor(game, lp);
            game.tick_server_travel(lp);
            assert_eq!(
                game.command_guest(2).unwrap().dimension,
                Dim::Nether.id(),
                "a spectator's exit from the End goes to its resolved point's level"
            );
            assert!(!game.has_pending_travel(2));
        });
    }
}

#[cfg(test)]
#[path = "server_travel/hold_tests.rs"]
mod hold_tests;

#[cfg(test)]
#[path = "server_travel/changed_dimension_tests.rs"]
mod changed_dimension_tests;

#[cfg(test)]
#[path = "server_travel/respawn_tests.rs"]
mod respawn_tests;

#[cfg(test)]
#[path = "server_travel/respawn_target_tests.rs"]
mod respawn_target_tests;
