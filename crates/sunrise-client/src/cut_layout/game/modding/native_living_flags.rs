#![cfg(any(test, feature = "parity-fixtures"))]

pub(crate) mod tests {

    #[cfg(test)]
    use super::super::native_entity_refs::tests::{record_key, with_game};
    #[cfg(test)]
    use mod_api::{
        BlockPart, EntityId, EntityRef, Hooks, Incarnation, LivingRef, LoopContext,
        MakesOpenTrapdoorAboveClimbableEvent, Registrar, WorldEpoch,
    };
    #[cfg(test)]
    use sunrise_core::geometry::Vec3;
    #[cfg(test)]
    use sunrise_core::position::BlockPos;
    #[cfg(test)]
    use sunrise_gameplay_common::game::block_props::BlockPropsGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_living_body::NativeLivingBodyGameExt4;
    #[cfg(test)]
    use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
    #[cfg(test)]
    use sunrise_gameplay_common::game_side;
    #[cfg(test)]
    use sunrise_sim::entities::ArmorStand;
    #[cfg(test)]
    use sunrise_sim::mobs::{Mob, villager};
    #[cfg(test)]
    use sunrise_sim::motion::{MotionWorld, PlayerMotion};
    #[cfg(test)]
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    #[cfg(test)]
    /// A live cow `id` at `(5.5, 64, 5.5)`, with its handle.
    fn cow(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> LivingRef {
        fixture_resident_column(&mut lp.common.lv.world, (0, 0));
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mob = Mob::new(kind, 0.0);
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::new(5.5, 64.0, 5.5),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
        game.living(lp, game.entity(lp, id).unwrap()).unwrap()
    }

    #[cfg(test)]
    fn mob_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> sunrise_sim::store::key::EntityKey {
        lp.common
            .lv
            .store
            .by_id(EntityId::new(id).unwrap())
            .unwrap()
            .entity_key()
            .unwrap()
    }

    #[cfg(test)]
    fn mob_body(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &Mob {
        lp.common.lv.bodies.mobs.get(mob_key(lp, id)).unwrap()
    }

    #[cfg(test)]
    fn mob_body_mut(lp: &mut sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &mut Mob {
        let key = mob_key(lp, id);
        lp.common.lv.bodies.mobs.get_mut(key).unwrap()
    }

    #[cfg(test)]
    fn mob_base(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &EntityBase {
        lp.common.lv.store.base(mob_key(lp, id)).unwrap()
    }

    #[cfg(test)]
    fn mob_synced(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> sunrise_sim::mobs::MobSyncedRef<'_> {
        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, mob_key(lp, id)).unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn start_gliding_sets_the_live_flag_and_refuses_other_kinds() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let mob = cow(game, lp, 12);
                assert_eq!(game.living_is_gliding(lp, mob), Some(false));
                assert!(game.living_start_gliding(lp, mob));
                assert!(mob_synced(lp, 12).fall_flying());
                assert_eq!(game.living_is_gliding(lp, mob), Some(true));
                // An armor stand has no glide state, so the write changes nothing.
                game.admit_new_armor_stand(
                    lp,
                    EntityBase::new(
                        EntityId::new(13).unwrap(),
                        mod_api::__private::resolved_entity_type_key("minecraft:armor_stand")
                            .unwrap(),
                        [0, 0, 0, 13],
                        Vec3::ZERO,
                        DEFAULT_MAX_AIR,
                    ),
                    ColdBase::new(),
                    ArmorStand::new(Vec3::ZERO, 0.0),
                );
                let living = game.living(lp, game.entity(lp, 13).unwrap()).unwrap();
                assert!(!game.living_start_gliding(lp, living));
                // The player in place and a guest start their own body's flag.
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 20, 20,
                );
                let player = game.living(lp, game.entity(lp, 20).unwrap()).unwrap();
                assert!(game.living_start_gliding(lp, player));
                assert!(lp.common.pl.player.as_ref().unwrap().fall_flying);
                guest_server(game, lp, false, true);
                let (guest, _rx) = guest(game, lp, 21);
                assert!(game.living_start_gliding(lp, guest));
                assert!(
                    game.command_guest_read(lp, 21)
                        .unwrap()
                        .body
                        .body
                        .fall_flying()
                );
                assert!(game.living_stop_gliding(lp, guest));
                assert!(
                    !game
                        .command_guest_read(lp, 21)
                        .unwrap()
                        .body
                        .body
                        .fall_flying()
                );
            });
        })
    }

    #[test]
    #[ignore = "daily"]
    fn mob_flags_write_the_stored_state_and_survive_the_save() {
        with_game(|game| {
            // The mob flags: off, on, and what each write leaves behind.
            // They are MobRef's own methods (Mob.isNoAi and its kin).
            game.with_turn(|game, lp| {
                let mob = cow(game, lp, 12);
                let mob_ref = game.mob(lp, game.entity(lp, 12).unwrap()).unwrap();
                assert_eq!(game.mob_no_ai(lp, mob_ref), Some(false));
                assert!(game.mob_set_no_ai(lp, mob_ref, true));
                assert!(mob_synced(lp, 12).no_ai());
                assert_eq!(game.mob_no_ai(lp, mob_ref), Some(true));
                assert_eq!(game.mob_persistence_required(lp, mob_ref), Some(false));
                assert_eq!(
                    game.mob_requires_custom_persistence(lp, mob_ref),
                    Some(false)
                );
                assert!(game.mob_set_persistence_required(lp, mob_ref));
                assert!(mob_body(lp, 12).persistent);
                assert_eq!(game.mob_persistence_required(lp, mob_ref), Some(true));
                // The baby age: a full day of growing up, and grown on the spot.
                assert_eq!(game.living_baby(lp, mob), Some(false));
                assert!(game.mob_set_baby(lp, mob_ref, true));
                assert_eq!(mob_body(lp, 12).extra.age, -24000);
                assert_eq!(game.living_baby(lp, mob), Some(true));
                let _ = &mob_ref;
                // The glide flag clears the way the game's own glide end does.
                let key = mob_key(lp, 12);
                game.with_mob_synced(lp, key, |w| w.set_fall_flying(true))
                    .unwrap();
                mob_body_mut(lp, 12).extra.fall_fly_ticks = 9;
                assert_eq!(game.living_is_gliding(lp, mob), Some(true));
                assert_eq!(game.living_gliding_ticks(lp, mob), Some(9));
                assert!(game.living_stop_gliding(lp, mob));
                assert!(!mob_synced(lp, 12).fall_flying());
                // A villager's bed helpers answer for an awake cow.
                assert!(!villager::sleeping(mob_body(lp, 12)));
                assert_eq!(game.living_is_sleeping(lp, mob), Some(false));
                assert_eq!(game.living_sleeping_pos(lp, mob), None);
                assert!(!game.living_start_sleeping(lp, mob, [5, 64, 5]));
                assert!(!game.living_stop_sleeping(lp, mob));
                // NoAI, PersistenceRequired and Age are the save's own tags.
                let tag = sunrise_sim::entity_nbt::mob_to_nbt(
                    mob_body(lp, 12),
                    mob_base(lp, 12),
                    mob_synced(lp, 12),
                    None,
                    Some(game.pack.assets.registry),
                    |_| None,
                    &Default::default(),
                );
                let (_, restored, restored_synced) = sunrise_sim::entity_nbt::mob_from_nbt(
                    &tag,
                    game.res.mob_types(),
                    7,
                    Some(game.pack.assets.registry),
                )
                .unwrap();
                assert!(restored_synced.no_ai() && restored.persistent);
                assert_eq!(restored.extra.age, -24000);
                // A zombie keeps its flags through the same cycle (its age
                // never saves, as vanilla's zombie baby never grows).
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let zombie = Mob::new(kind, 0.0);
                let base = EntityBase::new(
                    EntityId::new(13).unwrap(),
                    zombie.kind.type_key,
                    [0, 0, 0, 13],
                    Vec3::new(5.5, 64.0, 5.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), zombie);
                let zombie_ref = game.mob(lp, game.entity(lp, 13).unwrap()).unwrap();
                assert!(game.mob_set_persistence_required(lp, zombie_ref));
                assert!(game.mob_set_no_ai(lp, zombie_ref, true));
                let tag = sunrise_sim::entity_nbt::mob_to_nbt(
                    mob_body(lp, 13),
                    mob_base(lp, 13),
                    mob_synced(lp, 13),
                    None,
                    Some(game.pack.assets.registry),
                    |_| None,
                    &Default::default(),
                );
                let (_, restored, restored_synced) = sunrise_sim::entity_nbt::mob_from_nbt(
                    &tag,
                    game.res.mob_types(),
                    8,
                    Some(game.pack.assets.registry),
                )
                .unwrap();
                assert!(restored.persistent && restored_synced.no_ai());
                // A grown-up cow reads back as one, too.
                assert!(game.mob_set_baby(lp, mob_ref, false));
                assert_eq!(mob_body(lp, 12).extra.age, 0);
                assert_eq!(game.living_baby(lp, mob), Some(false));
                // A stale handle reads None and writes false.
                let stale = LivingRef::new(EntityRef::new(
                    WorldEpoch::new(mob.entity().epoch().get() + 1),
                    EntityId::new(12).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert!(game.mob(lp, stale.entity()).is_none());
                assert_eq!(game.living_is_sleeping(lp, stale), None);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_summons_join_write_survives_the_spawn() {
        use mod_api::{EntityJoinLevelEvent, Flow, Hooks, ModEntry, ServerHost};
        struct Joiner;
        #[mod_api::__subscriptions]
        impl Hooks for Joiner {
            fn entity_join_level(
                &self,
                host: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                if event.kind == "minecraft:zombie"
                    && let Some(er) =
                        mod_api::prelude::EntitiesHost::entity(&*host, event.subject.id().into())
                    && let Some(m) = mod_api::prelude::MobsHost::mob(&*host, er)
                {
                    let _ = m.set_persistence_required(&mut *host);
                    let _ = m.set_no_ai(&mut *host, true);
                    let _ = m.set_baby(&mut *host, true);
                }
                Flow::Continue
            }
        }
        mod_platform::testing::with_mods(
            vec![ModEntry::new("join_persist", Box::new(Joiner))].into(),
            || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                        let id = game
                            .spawn_mob_spawned(
                                lp,
                                "zombie",
                                [5.0, 64.0, 5.0],
                                sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                                    sunrise_sim::mobs::spawn_rules::Reason::Command,
                                ),
                            )
                            .unwrap();
                        let m = mob_body(lp, id);
                        assert!(m.persistent, "the join hook's write survives");
                        assert!(mob_synced(lp, id).no_ai() && m.is_baby());
                    });
                });
            },
        );
        // Without a mod the summoned mob stays plain vanilla: not
        // persistent, as SummonCommand never calls setPersistenceRequired.
        with_game(|game| {
            game.with_turn(|game, lp| {
                let id = game
                    .spawn_mob_spawned(
                        lp,
                        "zombie",
                        [5.0, 64.0, 5.0],
                        sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                            sunrise_sim::mobs::spawn_rules::Reason::Command,
                        ),
                    )
                    .unwrap();
                assert!(!mob_body(lp, id).persistent, "a summon stays vanilla");
            });
        });
    }

    pub(crate) fn guest_server(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        dedicated: bool,
        owner: bool,
    ) {
        use sunrise_sim::lan::{NetConfig, hub::HubConfig};
        use {
            sunrise_gameplay::game::server_side::lan::LanSettings,
            sunrise_gameplay_common::game::execution_role::ExecutionRole,
        };
        game.options.execution_role = if dedicated {
            ExecutionRole::DedicatedServer
        } else {
            ExecutionRole::IntegratedServer
        };
        game.options.dedicated = dedicated.then(Vec::new);
        let settings = LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        let net = NetConfig {
            listen: false,
            announce: false,
            lod_distance: 0,
            ..NetConfig::lan(0, String::new(), 2)
        };
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            allow_flight: true,
            seed: 0,
            max_players: 2,
            integrated: !dedicated,
            levels: game.server.level_shapes.clone(),
            level_seeds: game.server.levels.0.runtime.seeds(),
        };
        game.lan_host(lp, settings, net, config).unwrap();
        game.server.lan.as_mut().unwrap().hub.singleplayer_owner = owner.then_some(12);
        lp.common.lv.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
        );
    }

    #[cfg(test)]
    pub(crate) fn guest(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        conn: u32,
    ) -> (LivingRef, std::sync::mpsc::Receiver<sunrise_sim::lan::Out>) {
        use std::sync::{
            Arc,
            atomic::{AtomicI32, AtomicUsize},
        };
        use sunrise_protocol::packets::configuration::ClientInformation;
        use sunrise_sim::lan::{Joined, PlayerSender, guest::Guest};
        let (tx, rx) = std::sync::mpsc::channel();
        let key = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn,
                uuid: u128::from(conn),
                entity_id: conn as i32,
                fake: false,
                name: format!("guest{conn}").into(),
            },
        )
        .unwrap();
        game.server
            .players
            .get_mut(key)
            .unwrap()
            .body_parts()
            .seed([3.0, 64.0, 5.0]);
        let mut g = Guest::new(
            key,
            Joined {
                conn,
                uuid: u128::from(conn),
                name: format!("guest{conn}"),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            conn as i32,
            [3.0, 64.0, 5.0],
            10,
        );
        g.placed = true;
        g.loaded = true;
        g.loading = false;
        g.load_timeout = 0;
        g.dimension = lp.common.lv.dim().id().to_owned();
        // The test client's initial column has already arrived, so the
        // real tracker can pair the other guest and publish dirty flags.
        g.sent_chunks.insert((0, 0));
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(g, &mut game.server.players);
        let living = game.living(lp, game.entity(lp, conn).unwrap()).unwrap();
        (living, rx)
    }

    #[cfg(test)]
    fn bed(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        name: &str,
        pos: [i32; 3],
    ) {
        let head = game
            .pack
            .assets
            .registry
            .resolve(&sunrise_world::chunk::BlockState {
                name: name.into(),
                properties: [("facing", "north"), ("occupied", "false"), ("part", "head")]
                    .into_iter()
                    .map(|(k, v)| (k.into(), v.into()))
                    .collect(),
            })
            .unwrap();
        lp.common
            .lv
            .world
            .set(pos[0], pos[1], pos[2], head)
            .unwrap();
        if name != "minecraft:straw_bed" {
            let mut foot = game.pack.assets.registry.state(head).unwrap().clone();
            foot.properties.insert("part".into(), "foot".into());
            let foot = game.pack.assets.registry.id(&foot).unwrap();
            lp.common
                .lv
                .world
                .set(pos[0], pos[1], pos[2] + 1, foot)
                .unwrap();
        }
    }

    #[cfg(test)]
    pub(crate) fn sync_guests(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) {
        use sunrise_sim::lan::hub::TickCtx;
        let mut ctx = TickCtx {
            level: lp.lv.hub_level(),
            world: &mut lp.common.lv.world,
            next_entity: &mut game.server.next_entity,
            game_time: game.common.level_data.game_time,
            spawn: [0.0, 64.0, 0.0],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            sea_level: 63,
            difficulty: 1,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: Some(game.common.collision),
            border: &lp.common.lv.border,
            streaming: None,
            ticking: None,
        };
        game.server.lan.as_mut().unwrap().hub.tick_level(
            &mut ctx,
            sunrise_sim::lan::entity::TrackPhase::Scheduled,
            None,
            &mut game.server.players,
        );
    }

    #[cfg(test)]
    pub(crate) fn packets(
        rx: &std::sync::mpsc::Receiver<sunrise_sim::lan::Out>,
    ) -> Vec<sunrise_protocol::packets::play::Clientbound> {
        use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
        use sunrise_sim::lan::Out;
        rx.try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                _ => Vec::new(),
            })
            .map(|body| {
                let mut r = Reader::new(&body);
                let id = r.varint().unwrap();
                Clientbound::decode(id, r.rest()).unwrap()
            })
            .collect()
    }

    #[cfg(test)]
    fn has_bed_packet(
        packets: &[sunrise_protocol::packets::play::Clientbound],
        bed: Option<[i32; 3]>,
    ) -> bool {
        use sunrise_protocol::{entity_data::Value, packets::play::Clientbound as C};
        packets.iter().any(|p| matches!(p, C::SetEntityData(p) if p.id == 12
            && p.values.iter().any(|(index, _, v)| *index == 6 && matches!(v, Value::Id(pose) if *pose == if bed.is_some() { 2 } else { 0 }))
            && p.values.iter().any(|(index, _, v)| *index == 14 && matches!(v, Value::OptPos(pos) if *pos == bed))))
    }

    #[test]
    #[ignore = "daily"]
    fn living_flags_normal_guest_sleep_writes_survive_turns_and_sync() {
        use sunrise_protocol::packets::play::Clientbound as C;
        use sunrise_sim::pose::Pose;
        // The integrated owner, a LAN guest, and a dedicated guest all act
        // through the real enter/leave path, not a standalone window body.
        for (dedicated, owner) in [(false, true), (false, false), (true, false)] {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    guest_server(game, lp, dedicated, owner);
                    let (living, rx) = guest(game, lp, 12);
                    // Outside the turn the client owns jump input. Only the
                    // active body exposes and accepts the controller's state.
                    assert_eq!(game.living_is_jumping(lp, living), Some(false));
                    assert!(!game.living_set_is_jumping(lp, living, true));
                    game.as_player(lp, 12, |game, lp| {
                        assert_eq!(game.living_is_jumping(lp, living), Some(false));
                        assert!(game.living_set_is_jumping(lp, living, true));
                        assert!(lp.common.pl.player.as_ref().unwrap().jumping);
                        assert_eq!(game.living_is_jumping(lp, living), Some(true));
                        assert!(game.living_set_is_jumping(lp, living, false));
                        assert!(!lp.common.pl.player.as_ref().unwrap().jumping);
                        assert_eq!(game.living_is_jumping(lp, living), Some(false));
                    })
                    .unwrap();
                    assert!(
                        !game
                            .command_guest_read(lp, 12)
                            .unwrap()
                            .body
                            .body
                            .motion()
                            .unwrap()
                            .jumping
                    );
                    assert!(!game.living_set_is_jumping(lp, living, false));
                    bed(game, lp, "minecraft:red_bed", [5, 64, 5]);
                    let at = game.sleeping_position(lp, [5, 64, 5]).unwrap();
                    assert!(game.living_start_sleeping(lp, living, [5, 64, 5]));
                    let g = game.command_guest_read(lp, 12).unwrap();
                    assert_eq!(g.position(), [at.x, at.y, at.z]);
                    assert_eq!(g.body.body.motion().unwrap().velocity, Vec3::ZERO);
                    assert_eq!(g.pose(), Pose::Sleeping);
                    assert_eq!(g.mode.sleep_timer, 0);
                    assert_eq!(game.living_sleeping_pos(lp, living), Some([5, 64, 5]));
                    assert_eq!(
                        game.pack
                            .assets
                            .registry
                            .state(lp.common.lv.world.block(5, 64, 5))
                            .unwrap()
                            .properties
                            .get("occupied")
                            .map(String::as_str),
                        Some("true")
                    );
                    sync_guests(game, lp);
                    let sent = packets(&rx);
                    assert!(has_bed_packet(&sent, Some([5, 64, 5])));
                    assert!(sent.iter().any(|p| matches!(p, C::PlayerPosition(_))));
                    game.as_player(lp, 12, |game, lp| {
                        assert_eq!(game.living_is_sleeping(lp, living), Some(true));
                        assert!(game.living_stop_sleeping(lp, living));
                        assert_eq!(game.living_sleeping_pos(lp, living), None);
                        assert!(!lp.common.pl.player.as_ref().unwrap().sleeping);
                    })
                    .unwrap();
                    let g = game.command_guest_read(lp, 12).unwrap();
                    assert!(!g.mode.is_sleeping() && g.mode.sleeping.is_none());
                    // Generic LivingEntity.stopSleeping uses stopSleepInBed(true, true).
                    assert_eq!(g.mode.sleep_timer, 0);
                    assert_eq!(g.pose(), Pose::Standing);
                    assert_ne!(g.position(), [at.x, at.y, at.z]);
                    sync_guests(game, lp);
                    let sent = packets(&rx);
                    assert!(has_bed_packet(&sent, None));
                    assert!(
                        sent.iter()
                            .any(|p| matches!(p, C::Animate(p) if p.id == 12 && p.action == 0))
                    );
                    assert!(sent.iter().any(|p| matches!(p, C::PlayerPosition(_))));
                    game.free_left_beds(lp);
                    assert_eq!(
                        game.pack
                            .assets
                            .registry
                            .state(lp.common.lv.world.block(5, 64, 5))
                            .unwrap()
                            .properties
                            .get("occupied")
                            .map(String::as_str),
                        Some("false")
                    );

                    let before = game.command_guest_read(lp, 12).unwrap().position();
                    // Raw set/clear change only the sleeping data/pose, not the
                    // position or occupancy. Exercise own-turn and outside writes.
                    game.as_player(lp, 12, |game, lp| {
                        assert!(game.living_set_sleeping_pos(lp, living, [6, 64, 6]));
                    })
                    .unwrap();
                    assert_eq!(game.command_guest_read(lp, 12).unwrap().position(), before);
                    assert_eq!(
                        game.command_guest_read(lp, 12).unwrap().pose(),
                        Pose::Sleeping
                    );
                    sync_guests(game, lp);
                    assert!(has_bed_packet(&packets(&rx), Some([6, 64, 6])));
                    assert!(game.living_clear_sleeping_pos(lp, living));
                    game.as_player(lp, 12, |game, lp| {
                        assert_eq!(game.living_is_sleeping(lp, living), Some(false));
                        assert!(!lp.common.pl.player.as_ref().unwrap().sleeping);
                    })
                    .unwrap();
                    assert_eq!(game.command_guest_read(lp, 12).unwrap().position(), before);
                    sync_guests(game, lp);
                    let sent = packets(&rx);
                    assert!(has_bed_packet(&sent, None));
                    assert!(!sent.iter().any(|p| matches!(p, C::Animate(_))));
                    // The inverse entry points must have the same writeback:
                    // start/clear in the own turn and stop/set from outside.
                    game.as_player(lp, 12, |game, lp| {
                        assert!(game.living_start_sleeping(lp, living, [5, 64, 5]));
                    })
                    .unwrap();
                    assert!(game.living_stop_sleeping(lp, living));
                    assert!(game.living_set_sleeping_pos(lp, living, [6, 64, 6]));
                    game.as_player(lp, 12, |game, lp| {
                        assert!(game.living_clear_sleeping_pos(lp, living));
                    })
                    .unwrap();
                    game.wake_woken_guests(lp);
                    assert_eq!(game.living_is_sleeping(lp, living), Some(false));
                    assert_eq!(
                        game.command_guest_read(lp, 12).unwrap().pose(),
                        Pose::Standing
                    );
                    game.free_left_beds(lp);
                    assert_eq!(
                        game.pack
                            .assets
                            .registry
                            .state(lp.common.lv.world.block(5, 64, 5))
                            .unwrap()
                            .properties
                            .get("occupied")
                            .map(String::as_str),
                        Some("false")
                    );
                });
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn living_flags_foreign_level_guest_sleep_writes_refuse_without_mutation() {
        for sleeping in [false, true] {
            for acting in [false, true] {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                    guest_server(game, lp, true, false);
                    let (outer, outer_rx) = guest(game, lp, 12);
                    let (foreign, foreign_rx) = guest(game, lp, 13);
                    bed(game, lp, "minecraft:red_bed", [5, 64, 5]);
                    bed(game, lp, "minecraft:blue_bed", [7, 64, 7]);
                    // Initialize a real body in its own turn before moving its
                    // hub record to another level. Its bed coordinates also
                    // name a real bed here, so a wrong-world write is visible.
                    game.as_player(lp, 13, |game, lp| {
                        if sleeping {
                            assert!(game.living_set_sleeping_pos(lp, foreign, [5, 64, 5]));
                        }
                        let p = lp.common.pl.player.as_mut().unwrap();
                        p.velocity = Vec3::new(0.25, 0.5, -0.25);
                        p.jumping = true;
                        lp.common.pl.sleep_timer = 37;
                    })
                    .unwrap();
                    // This world's bed is independent of the foreign sleeper;
                    // no player-bed cleanup is pending from the fixture setup.
                    game.set_bed_occupied(lp, [5, 64, 5], sleeping);
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(13, |guest| guest.dimension = "minecraft:the_nether".into())
                        .unwrap();
                    // Entity/living lookup intentionally still includes all
                    // server players; the sleep write must own the refusal.
                    assert_eq!(game.entity(lp, 13), Some(foreign.entity()));
                    let _ = packets(&outer_rx);
                    let _ = packets(&foreign_rx);
                    let refuse = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                        let foreign_before = SleepState::guest(game, lp, 13);
                        let outer_before = SleepState::acting(game, lp);
                        let outer_guest_before = SleepState::guest(game, lp, 12);
                        let foreign_bed = lp.common.lv.world.block(5, 64, 5);
                        let outer_bed = lp.common.lv.world.block(7, 64, 7);
                        let player_beds = game.server.player_beds.clone();
                        for mutation in 0..4 {
                            let changed = match mutation {
                                0 => game.living_start_sleeping(lp, foreign, [5, 64, 5]),
                                1 => game.living_stop_sleeping(lp, foreign),
                                2 => game.living_set_sleeping_pos(lp, foreign, [6, 64, 6]),
                                3 => game.living_clear_sleeping_pos(lp, foreign),
                                _ => unreachable!(),
                            };
                            assert!(
                                !changed,
                                "mutation {mutation}, sleeping {sleeping}, acting {acting}"
                            );
                            // No wake marker or bed cleanup may be queued for
                            // the current world by the refused foreign write.
                            assert_eq!(game.server.player_beds, player_beds);
                            assert_eq!(SleepState::guest(game, lp, 13), foreign_before);
                            assert_eq!(SleepState::acting(game, lp), outer_before);
                            assert_eq!(SleepState::guest(game, lp, 12), outer_guest_before);
                            assert_eq!(lp.common.lv.world.block(5, 64, 5), foreign_bed);
                            assert_eq!(lp.common.lv.world.block(7, 64, 7), outer_bed);
                            assert!(packets(&foreign_rx).is_empty());
                            assert!(packets(&outer_rx).is_empty());
                        }
                    };
                    if acting {
                        game.as_player(lp, 12, |game, lp| {
                            assert!(game.living_start_sleeping(lp, outer, [7, 64, 7]));
                            let _ = packets(&outer_rx);
                            let _ = packets(&foreign_rx);
                            refuse(game, lp);
                            assert_eq!(game.server.players.actor_conn(), Some(12));
                            assert!(!game.server.players.actor_fake());
                        })
                        .unwrap();
                    } else {
                        refuse(game, lp);
                    }
                    // Level cleanup runs after the actor's turn, not in it.
                    let foreign_before = SleepState::guest(game, lp, 13);
                    let foreign_bed = lp.common.lv.world.block(5, 64, 5);
                    let outer_bed = lp.common.lv.world.block(7, 64, 7);
                    game.wake_woken_guests(lp);
                    game.free_left_beds(lp);
                    assert_eq!(SleepState::guest(game, lp, 13), foreign_before);
                    assert_eq!(lp.common.lv.world.block(5, 64, 5), foreign_bed);
                    assert_eq!(lp.common.lv.world.block(7, 64, 7), outer_bed);
                    assert!(!game.server.players.in_player_action());
                    assert_eq!(lp.common.lv.dim(), sunrise_gameplay_common::game::Dim::Overworld);
                });
                });
            }
        }
    }

    #[cfg(test)]
    fn set_fall_flying(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        conn: u32,
        fall_flying: bool,
    ) {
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
            .get_mut(key)
            .unwrap()
            .body_parts()
            .body
            .set_fall_flying(fall_flying);
    }

    #[cfg(test)]
    fn fall_flying(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        conn: u32,
    ) -> bool {
        game.command_guest_read(lp, conn)
            .unwrap()
            .body
            .body
            .fall_flying()
    }

    /// Observable body, bed and pending wake/teleport state of a sleep write.
    #[cfg(test)]
    #[derive(Debug, PartialEq)]
    struct SleepState {
        position: Option<Vec3>,
        velocity: Option<Vec3>,
        sleeping: bool,
        jumping: Option<bool>,
        bed: Option<[i32; 3]>,
        timer: i32,
        spawn: Option<Vec3>,
        woke_from: Option<[i32; 3]>,
        awaiting_teleport: Option<(i32, [f64; 3])>,
        teleport_counter: i32,
    }

    #[cfg(test)]
    impl SleepState {
        fn acting(
            _game: &sunrise_gameplay::game::ServerGame<'_>,
            lp: &sunrise_gameplay::game::server_side::ServerTurn,
        ) -> Self {
            Self {
                position: lp.common.pl.player.as_ref().map(|p| p.position),
                velocity: lp.common.pl.player.as_ref().map(|p| p.velocity),
                sleeping: lp.common.pl.player.as_ref().is_some_and(|p| p.sleeping),
                jumping: lp.common.pl.player.as_ref().map(|p| p.jumping),
                bed: lp.common.pl.sleeping,
                timer: lp.common.pl.sleep_timer,
                spawn: lp.common.pl.spawn,
                woke_from: None,
                awaiting_teleport: None,
                teleport_counter: 0,
            }
        }

        fn guest(
            game: &sunrise_gameplay::game::ServerGame<'_>,
            lp: &sunrise_gameplay::game::server_side::ServerTurn,
            conn: u32,
        ) -> Self {
            let g = game.command_guest_read(lp, conn).unwrap();
            let [x, y, z] = g.position();
            Self {
                position: Some(Vec3::new(x, y, z)),
                velocity: g.body.body.motion().map(|p| p.velocity),
                sleeping: g.mode.is_sleeping(),
                jumping: g.body.body.motion().map(|p| p.jumping),
                bed: g.mode.sleeping,
                timer: g.mode.sleep_timer,
                spawn: g.mode.spawn,
                woke_from: g.mode.woke_from,
                awaiting_teleport: g.awaiting_teleport,
                teleport_counter: g.teleport_counter,
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn living_flags_guest_glide_stop_survives_own_turn_and_vines() {
        use sunrise_sim::pose::Pose;
        with_game(|game| {
            game.with_turn(|game, lp| {
            guest_server(game, lp, false, true);
            let (living, _rx) = guest(game, lp, 12);
            let (_observer, observer_rx) = guest(game, lp, 13);
            set_fall_flying(game, 12, true);
            let vine = game
                .pack
                .assets
                .registry
                .default_state("minecraft:vine")
                .unwrap();
            lp.common.lv.world.set(3, 64, 5, vine).unwrap();
            game.as_player(lp, 12, |game, lp| {
                lp.common.pl.player.as_mut().unwrap().fall_fly_ticks = 9;
                assert_eq!(game.living_is_climbing(lp, living), Some(false));
            })
            .unwrap();
            assert_eq!(game.living_gliding_ticks(lp, living), Some(9));
            assert_eq!(game.living_is_climbing(lp, living), Some(false));
            sync_guests(game, lp);
            let sent = packets(&observer_rx);
            assert!(sent.iter().any(|p| matches!(p,
                sunrise_protocol::packets::play::Clientbound::SetEntityData(p)
                if p.id == 12 && p.values.iter().any(|(i, _, v)| *i == 0
                    && matches!(v, sunrise_protocol::entity_data::Value::Byte(flags) if *flags & -128 != 0)))));
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(game.living_gliding_ticks(lp, living), Some(9));
                assert!(game.living_stop_gliding(lp, living));
                assert_eq!(game.living_is_climbing(lp, living), Some(true));
            })
            .unwrap();
            let g = game.command_guest_read(lp, 12).unwrap();
            assert!(!g.body.body.fall_flying());
            assert_ne!(g.pose(), Pose::FallFlying);
            assert_eq!(game.living_is_gliding(lp, living), Some(false));
            assert_eq!(game.living_is_climbing(lp, living), Some(true));
            sync_guests(game, lp);
            let sent = packets(&observer_rx);
            assert!(sent.iter().any(|p| matches!(p,
                sunrise_protocol::packets::play::Clientbound::SetEntityData(p)
                if p.id == 12 && p.values.iter().any(|(i, _, v)| *i == 0
                    && matches!(v, sunrise_protocol::entity_data::Value::Byte(flags) if *flags & -128 == 0)))));
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(game.living_is_gliding(lp, living), Some(false));
                assert_eq!(game.living_gliding_ticks(lp, living), Some(9));
            })
            .unwrap();
            game.tick_guests(lp);
            assert_eq!(game.living_gliding_ticks(lp, living), Some(0));
            // A mob uses the same adapter with its own, not the player's flag.
            let mob = cow(game, lp, 20);
            let mob_entity = game.entity(lp, 20).unwrap();
            game.entity_set_pos(lp, mob_entity, [3.0, 64.0, 5.0])
                .unwrap();
            assert_eq!(game.living_is_climbing(lp, mob), Some(true));
            let key = mob_key(lp, 20);
            game.with_mob_synced(lp, key, |w| w.set_fall_flying(true))
                .unwrap();
            assert_eq!(game.living_is_climbing(lp, mob), Some(false));
            let ladder = game
                .pack
                .assets
                .registry
                .default_state("minecraft:ladder")
                .unwrap();
            lp.common.lv.world.set(3, 64, 5, ladder).unwrap();
            assert_eq!(game.living_is_climbing(lp, mob), Some(true));
        });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn living_flags_nested_guest_flags_restore_outer_and_refuse_fake_sleep() {
        use sunrise_sim::{lan::guest::Guest, motion::PlayerMotion};
        with_game(|game| {
            game.with_turn(|game, lp| {
                guest_server(game, lp, false, true);
                let (outer, _rx) = guest(game, lp, 12);
                let (inner, _rx2) = guest(game, lp, 13);
                bed(game, lp, "minecraft:red_bed", [5, 64, 5]);
                let motion = PlayerMotion::new(game.motion, Vec3::ZERO);
                let key = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: 14,
                        uuid: 14,
                        entity_id: 14,
                        fake: true,
                        name: "fake14".into(),
                    },
                )
                .unwrap();
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .body_parts()
                    .body
                    .install(|_| Box::new(motion));
                let mut fake = Guest::connectionless(key, 14, 14, "fake14".into(), 14, [0.0; 3]);
                fake.dimension = lp.common.lv.dim().id().to_owned();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(fake, &mut game.server.players);
                let fake = game.living(lp, game.entity(lp, 14).unwrap()).unwrap();
                for conn in [12, 13, 14] {
                    set_fall_flying(game, conn, true);
                    game.as_player(lp, conn, |_game, lp| {
                        lp.common.pl.player.as_mut().unwrap().fall_fly_ticks = conn as i32
                    })
                    .unwrap();
                }
                assert!(!game.living_start_sleeping(lp, fake, [5, 64, 5]));
                assert!(!game.living_stop_sleeping(lp, fake));
                assert!(!game.living_set_sleeping_pos(lp, fake, [5, 64, 5]));
                assert!(!game.living_clear_sleeping_pos(lp, fake));
                game.as_player(lp, 12, |game, lp| {
                    let outer_pos = lp.common.pl.player.as_ref().unwrap().position;
                    assert!(game.living_set_sleeping_pos(lp, outer, [7, 64, 7]));
                    game.as_player(lp, 14, |game, lp| {
                        assert!(game.server.players.actor_fake());
                        assert_eq!(game.living_gliding_ticks(lp, outer), None);
                        assert!(!game.living_stop_gliding(lp, outer));
                        assert!(!game.living_clear_sleeping_pos(lp, outer));
                        assert!(!game.living_start_sleeping(lp, fake, [5, 64, 5]));
                        assert!(!game.living_set_sleeping_pos(lp, fake, [5, 64, 5]));
                        assert!(!game.living_clear_sleeping_pos(lp, fake));
                        assert!(!game.living_stop_sleeping(lp, fake));
                        game.as_player(lp, 13, |game, lp| {
                            assert!(!game.server.players.actor_fake());
                            assert!(game.living_stop_gliding(lp, inner));
                            assert!(game.living_start_sleeping(lp, inner, [5, 64, 5]));
                        })
                        .unwrap();
                        assert!(game.server.players.actor_fake());
                        assert_eq!(game.living_is_gliding(lp, fake), Some(true));
                        assert_eq!(game.living_gliding_ticks(lp, fake), Some(14));
                        assert!(game.living_stop_gliding(lp, fake));
                    })
                    .unwrap();
                    assert!(!game.server.players.actor_fake());
                    assert_eq!(game.living_is_gliding(lp, outer), Some(true));
                    assert_eq!(game.living_gliding_ticks(lp, outer), Some(12));
                    assert_eq!(game.living_sleeping_pos(lp, outer), Some([7, 64, 7]));
                    assert_eq!(lp.common.pl.player.as_ref().unwrap().position, outer_pos);
                })
                .unwrap();
                assert!(fall_flying(game, lp, 12));
                assert!(!fall_flying(game, lp, 13));
                assert!(!fall_flying(game, lp, 14));
                assert_eq!(game.living_sleeping_pos(lp, inner), Some([5, 64, 5]));
                assert_eq!(game.living_is_sleeping(lp, fake), Some(false));
                assert!(!game.server.players.in_player_action());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn living_flags_villager_sleep_rejects_invalid_beds_without_mutation() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                guest_server(game, lp, true, false);
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:villager")
                    .unwrap()
                    .clone();
                let villager = Mob::new(kind, 0.0);
                let base = EntityBase::new(
                    EntityId::new(20).unwrap(),
                    villager.kind.type_key,
                    [0, 0, 0, 20],
                    Vec3::new(3.0, 64.0, 5.0),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), villager);
                let living = game.living(lp, game.entity(lp, 20).unwrap()).unwrap();
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(4, 64, 4, stone).unwrap();
                bed(game, lp, "minecraft:straw_bed", [6, 64, 6]); // no foot -> no sleep shape
                for pos in [[5, 64, 5], [4, 64, 4], [1600, 64, 1600], [6, 64, 6]] {
                    let before = sunrise_sim::entity_nbt::mob_to_nbt(
                        mob_body(lp, 20),
                        mob_base(lp, 20),
                        mob_synced(lp, 20),
                        None,
                        Some(game.pack.assets.registry),
                        |_| None,
                        &Default::default(),
                    );
                    assert!(!game.living_start_sleeping(lp, living, pos), "{pos:?}");
                    assert_eq!(
                        sunrise_sim::entity_nbt::mob_to_nbt(
                            mob_body(lp, 20),
                            mob_base(lp, 20),
                            mob_synced(lp, 20),
                            None,
                            Some(game.pack.assets.registry),
                            |_| None,
                            &Default::default()
                        ),
                        before
                    );
                    assert_eq!(mob_base(lp, 20).position(), Vec3::new(3.0, 64.0, 5.0));
                    assert_eq!(game.living_sleeping_pos(lp, living), None);
                }
                bed(game, lp, "minecraft:red_bed", [5, 64, 5]);
                assert!(game.living_start_sleeping(lp, living, [5, 64, 5]));
                assert_eq!(game.living_sleeping_pos(lp, living), Some([5, 64, 5]));
                assert_eq!(mob_base(lp, 20).position(), Vec3::new(5.5, 64.6875, 5.5));
                assert_eq!(
                    game.pack
                        .assets
                        .registry
                        .state(lp.common.lv.world.block(5, 64, 5))
                        .unwrap()
                        .properties
                        .get("occupied")
                        .map(String::as_str),
                    Some("true")
                );
                assert!(game.living_stop_sleeping(lp, living));
                assert_eq!(game.living_sleeping_pos(lp, living), None);
                assert_eq!(
                    game.pack
                        .assets
                        .registry
                        .state(lp.common.lv.world.block(5, 64, 5))
                        .unwrap()
                        .properties
                        .get("occupied")
                        .map(String::as_str),
                    Some("false")
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn a_block_part_decides_what_a_living_entity_climbs() {
        // The fixture's parts: glass is a ladder to even entity ids, a vine to none.
        mod_platform::__private::part_tests::ladder_game_thread();
        // The client library asks the mods through the executable's callbacks.
        crate::entry::install_client_hooks();
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let registry = game.pack.assets.registry;
                let state = |name: &str| registry.default_state(name).unwrap();
                let (glass, vine, ladder, stone) = (
                    state("minecraft:glass"),
                    state("minecraft:vine"),
                    state("minecraft:ladder"),
                    state("minecraft:stone"),
                );
                let at = |game: &sunrise_gameplay::game::ServerGame<'_>,
                          lp: &sunrise_gameplay::game::server_side::ServerTurn,
                          id: u32| {
                    mob_body(lp, id).on_climbable(
                        mob_base(lp, id),
                        mob_synced(lp, id),
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp }
                            .mob_world_base(&[]),
                    )
                };
                let even = cow(game, lp, 20);
                let odd = cow(game, lp, 21);
                // The cows stand in air: no tag, no part, so neither climbs.
                for mob in [even, odd] {
                    assert_eq!(game.living_is_climbing(lp, mob), Some(false));
                }
                assert!(!at(game, lp, 20) && !at(game, lp, 21));

                // Allow: the part makes glass climbable for the even id only, as the flag a mod reads
                // and as the mob's own climbing decide.
                lp.common.lv.world.set(5, 64, 5, glass).unwrap();
                assert_eq!(game.living_is_climbing(lp, even), Some(true));
                assert_eq!(game.living_is_climbing(lp, odd), Some(false));
                assert!(at(game, lp, 20) && !at(game, lp, 21));

                // Deny: the vine is tagged `climbable`, and its part says no.
                lp.common.lv.world.set(5, 64, 5, vine).unwrap();
                for mob in [even, odd] {
                    assert_eq!(game.living_is_climbing(lp, mob), Some(false));
                }
                assert!(!at(game, lp, 20) && !at(game, lp, 21));

                // Default: a block with no part keeps vanilla's answer, either way.
                lp.common.lv.world.set(5, 64, 5, ladder).unwrap();
                for mob in [even, odd] {
                    assert_eq!(game.living_is_climbing(lp, mob), Some(true));
                }
                assert!(at(game, lp, 20) && at(game, lp, 21));
                lp.common.lv.world.set(5, 64, 5, stone).unwrap();
                for mob in [even, odd] {
                    assert_eq!(game.living_is_climbing(lp, mob), Some(false));
                }

                // The player's own motion asks the same parts, with the player's entity id.
                lp.common.lv.world.set(5, 64, 5, glass).unwrap();
                assert_eq!(
                    player_climbs(game, lp, 30),
                    (true, Some(BlockPos::new(5, 64, 5)))
                );
                assert_eq!(player_climbs(game, lp, 31), (false, None));
                lp.common.lv.world.set(5, 64, 5, vine).unwrap();
                assert_eq!(player_climbs(game, lp, 30), (false, None));
                lp.common.lv.world.set(5, 64, 5, ladder).unwrap();
                assert_eq!(
                    player_climbs(game, lp, 31),
                    (true, Some(BlockPos::new(5, 64, 5)))
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_block_part_decides_whether_a_block_is_scaffolding_to_a_sneaking_player() {
        // The fixture's parts: a ladder is scaffolding, and scaffolding is not.
        mod_platform::__private::part_tests::scaffolding_game_thread();
        crate::entry::install_client_hooks();
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let registry = game.pack.assets.registry;
                let state = |name: &str| registry.default_state(name).unwrap();
                let (ladder, vine, scaffolding) = (
                    state("minecraft:ladder"),
                    state("minecraft:vine"),
                    state("minecraft:scaffolding"),
                );
                // A sneaking player moving down at -0.3 in the block at (5, 64, 5): the climb
                // limits it to -0.15, and the slide stops (0.0) unless the block is scaffolding.
                // A ladder with the part keeps sliding, as in real scaffolding.
                lp.common.lv.world.set(5, 64, 5, ladder).unwrap();
                assert_eq!(sneaking_slide(game, lp), -0.15f32 as f64);
                // A vine with no part stops the slide as before.
                lp.common.lv.world.set(5, 64, 5, vine).unwrap();
                assert_eq!(sneaking_slide(game, lp), 0.0);
                // Scaffolding whose part answers false stops it too.
                lp.common.lv.world.set(5, 64, 5, scaffolding).unwrap();
                assert_eq!(sneaking_slide(game, lp), 0.0);
            });
        });
    }

    /// The vertical velocity left to a sneaking player at `(5.5, 64, 5.5)` falling at -0.3
    /// after `handle_on_climbable`.
    #[cfg(test)]
    fn sneaking_slide(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) -> f64 {
        let mut player = PlayerMotion::new(game.motion, Vec3::new(5.5, 64.0, 5.5));
        player.shift_key_down = true;
        use sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt as _;
        let meta = game.side_game_side_meta(&lp.common, &lp.pl);
        let side = game_side!(lp;
            game.common,
            meta,
            game.common.level.enabled_features.as_arc(),
            meta.session_lock.then(|| game.common.res.items())
        );
        let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
        let mut world = MotionWorld {
            side: &side,
            entities: &[],
            player: &mut player,
            scene: &mut lp.common.lv.world,
            assets: &game.common.pack.assets,
            collision_binding: game.common.collision,
            resources: game.common.motion,
            game_time: game.common.level_data.game_time,
            health_rules: game.common.level_data.health_rules,
            health: &game.common.health_resources,
            tag_items: Some(game.common.res.items()),
            damage_tags: &damage_tags,
            loop_context: &game.common.loop_context,
            damage_hooks: &game.common.damage_hooks,
            block_registries: Some(&game.common.ui.registries),
        };
        sunrise_world::living_air::handle_on_climbable(&mut world, Vec3::new(0.0, -0.3, 0.0))
            .unwrap()
            .y
    }

    /// Whether the player, as entity `id` at `(5.5, 64, 5.5)`, climbs by its own motion, and the
    /// block it then remembers climbing.
    #[cfg(test)]
    fn player_climbs(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: i32,
    ) -> (bool, Option<BlockPos>) {
        let mut player = PlayerMotion::new(game.motion, Vec3::new(5.5, 64.0, 5.5));
        player.entity_id = id;
        use sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt as _;
        let meta = game.side_game_side_meta(&lp.common, &lp.pl);
        let side = game_side!(lp;
            game.common,
            meta,
            game.common.level.enabled_features.as_arc(),
            meta.session_lock.then(|| game.common.res.items())
        );
        let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
        let mut world = MotionWorld {
            side: &side,
            entities: &[],
            player: &mut player,
            scene: &mut lp.common.lv.world,
            assets: &game.common.pack.assets,
            collision_binding: game.common.collision,
            resources: game.common.motion,
            game_time: game.common.level_data.game_time,
            health_rules: game.common.level_data.health_rules,
            health: &game.common.health_resources,
            tag_items: Some(game.common.res.items()),
            damage_tags: &damage_tags,
            loop_context: &game.common.loop_context,
            damage_hooks: &game.common.damage_hooks,
            block_registries: Some(&game.common.ui.registries),
        };
        let climbing = world.climbable().unwrap();
        (climbing, player.last_climbable)
    }

    #[cfg(test)]
    /// The spruce trapdoor's key, kept across the fixture's repeat registration.
    static SPRUCE_TRAPDOOR: std::sync::OnceLock<mod_api::BlockKey> = std::sync::OnceLock::new();

    #[cfg(test)]
    /// Makes an open trapdoor above oak planks climb.
    struct Planks;
    #[cfg(test)]
    #[mod_api::sunrise_part]
    impl BlockPart for Planks {
        fn makes_open_trapdoor_above_climbable(
            &self,
            _: &dyn LoopContext,
            event: &mut MakesOpenTrapdoorAboveClimbableEvent,
        ) {
            event.climbable = true;
        }
    }

    #[cfg(test)]
    /// Refuses a spruce trapdoor above a ladder, and leaves the others to vanilla.
    struct Ladder;
    #[cfg(test)]
    #[mod_api::sunrise_part]
    impl BlockPart for Ladder {
        fn makes_open_trapdoor_above_climbable(
            &self,
            _: &dyn LoopContext,
            event: &mut MakesOpenTrapdoorAboveClimbableEvent,
        ) {
            if SPRUCE_TRAPDOOR.get() == Some(&event.trapdoor.block()) {
                event.climbable = false;
            }
        }
    }

    #[cfg(test)]
    struct TrapdoorLadderMod;
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl Hooks for TrapdoorLadderMod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            record_key(&SPRUCE_TRAPDOOR, r.block_key("minecraft:spruce_trapdoor"));
            let planks = r.block_key("minecraft:oak_planks");
            r.block_part(planks, Planks);
            let ladder = r.block_key("minecraft:ladder");
            r.block_part(ladder, Ladder);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_block_part_decides_whether_an_open_trapdoor_above_it_climbs() {
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "trapdoor_ladder",
            Box::new(TrapdoorLadderMod),
        )]
        .into();
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        // The client library asks the mods through the executable's callbacks.
        crate::entry::install_client_hooks();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    lp.common.lv.world.chunks.insert(
                        (0, 0),
                        std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                    );
                    let registry = game.pack.assets.registry;
                    let state = |name: &str, properties: &[(&str, &str)]| {
                        registry
                            .resolve(&sunrise_world::chunk::BlockState {
                                name: name.into(),
                                properties: properties
                                    .iter()
                                    .map(|(key, value)| ((*key).into(), (*value).into()))
                                    .collect(),
                            })
                            .unwrap()
                    };
                    let open = |name: &str| state(name, &[("facing", "north"), ("open", "true")]);
                    let ladder = |facing: &str| state("minecraft:ladder", &[("facing", facing)]);
                    let living = cow(game, lp, 40);
                    for (trapdoor, below, climbs) in [
                        // Vanilla: a ladder facing the trapdoor's way, and the part leaves it.
                        (open("minecraft:oak_trapdoor"), ladder("north"), true),
                        (open("minecraft:oak_trapdoor"), ladder("south"), false),
                        // Allow: planks are no ladder, and their part says yes.
                        (
                            open("minecraft:oak_trapdoor"),
                            state("minecraft:oak_planks", &[]),
                            true,
                        ),
                        // Deny: the ladder's part refuses the spruce trapdoor.
                        (open("minecraft:spruce_trapdoor"), ladder("north"), false),
                    ] {
                        lp.common.lv.world.set(5, 63, 5, below).unwrap();
                        lp.common.lv.world.set(5, 64, 5, trapdoor).unwrap();
                        // The flag a mod reads, the cow's own climbing and the player's motion agree.
                        assert_eq!(game.living_is_climbing(lp, living), Some(climbs));
                        assert_eq!(
                            mob_body(lp, 40).on_climbable(
                                mob_base(lp, 40),
                                mob_synced(lp, 40),
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: &*game,
                                    lp: &*lp
                                }
                                .mob_world_base(&[])
                            ),
                            climbs
                        );
                        let remembered = climbs.then_some(BlockPos::new(5, 64, 5));
                        assert_eq!(player_climbs(game, lp, 41), (climbs, remembered));
                    }
                })
            })
        });
    }
}
