#[cfg(test)]
pub(in crate::game) mod swing_echo_tests {
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    use sunrise_core::position::ChunkPos;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_items::items::ItemStack;
    use sunrise_level::chunk::Chunk;
    use sunrise_protocol::packets::{
        configuration::ClientInformation,
        play::{self, Clientbound, Serverbound},
    };
    use sunrise_sim::lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig};
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    /// A LAN host syncs the world's tags, so the tables must be staged first.
    fn load_world_tables(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) {
        let stack = game.reload_datapacks(lp, false, &[]).unwrap();
        let root = game.options.resources.clone();
        game.server.world_tables.0 = game
            .stage_world_tables(lp, &stack, false, &root)
            .unwrap()
            .tables;
        // Binds mod block parts and cauldron interactions, as opening a world does.
        sunrise_gameplay_common::game::tables::WorldTablesExt::resolve_parts(game, lp).unwrap();
    }

    /// handleUseItemOn swings the player's arm, but sends the swing to the
    /// player's own client only when the client did not predict it: a block
    /// placed (SUCCESS) is the client's own swing, a bed's use
    /// (SUCCESS_SERVER) is not (#9887).
    #[test]
    #[ignore = "daily"]
    fn only_a_server_only_use_swings_back_to_the_player() {
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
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
        options.game_dir = Some(
            std::env::temp_dir().join(format!("sunrise-swing-echo-unit-{}", std::process::id())),
        );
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
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            load_world_tables(game, lp);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .0;
            let mut chunk = Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 199, z, stone);
                }
            }
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "forceload add 0 0"));
            assert!(game.run_command(lp, "setblock 6 200 4 red_bed[facing=north,part=foot]"));
            assert!(game.run_command(lp, "setblock 6 200 3 red_bed[facing=north,part=head]"));
            game.lan_host(
                lp,
                sunrise_gameplay::game::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "swing-echo-test".into(), 2)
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
            let (tx, rx) = mpsc::channel();
            let player = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: 2,
                    uuid: 331,
                    entity_id: 2,
                    fake: false,
                    name: "SwingGuest".into(),
                },
            )
            .unwrap();
            let mut guest = Guest::new(
                player,
                Joined {
                    conn: 2,
                    uuid: 331,
                    name: "SwingGuest".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                2,
                [4.5, 200.0, 4.5],
                2,
            );
            guest.dimension = "minecraft:overworld".into();
            guest.placed = true;
            guest.loaded = true;
            {
                let record = game.server.players.get_mut(player).unwrap();
                record.common.inventory[0] = Some(ItemStack::new("minecraft:stone", 16));
                record.common.selected = 0;
                record.body_parts().seed([4.5, 200.0, 4.5]);
            }
            let mut host = game.server.lan.take().unwrap();
            host.hub.guests.push(guest, &mut game.server.players);
            let id = host.hub.guests[0].entity_id;
            let swings_back = || {
                let mut n = 0;
                for out in rx.try_iter() {
                    let bodies = match out {
                        Out::Packet(body) => vec![body],
                        Out::Packets(bodies) => bodies,
                        Out::Disconnect(_) => panic!("unexpected disconnect"),
                    };
                    for body in bodies {
                        let mut r = sunrise_protocol::buf::Reader::new(&body);
                        let packet_id = r.varint().unwrap();
                        if let Ok(Clientbound::SwingAnimation(p)) =
                            Clientbound::decode(packet_id, r.rest())
                            && p.id == id
                        {
                            n += 1;
                        }
                    }
                }
                n
            };
            let use_on = |pos: [i32; 3], cursor: [f32; 3], sequence: i32| {
                Serverbound::UseItemOn(play::UseItemOn {
                    hand: 0,
                    pos,
                    face: 1,
                    cursor,
                    inside: false,
                    world_border: false,
                    sequence,
                })
            };
            game.server.lan = Some(host);
            // BlockItem.place: SUCCESS, the client's own swing.
            game.lan_guest_packet(lp, 2, use_on([4, 199, 6], [0.5, 1.0, 0.5], 1));
            assert_eq!(
                lp.common.lv.world.block(4, 200, 6).0,
                stone,
                "the stone is placed"
            );
            assert_eq!(swings_back(), 0, "a placement is not swung back");
            // The swing ends before the next use can start one.
            for _ in 0..8 {
                game.lan_swings(lp);
            }
            game.server.players.get_mut(player).unwrap().common.selected = 1;
            // BedBlock.useWithoutItem: SUCCESS_SERVER, the server's swing only.
            game.lan_guest_packet(lp, 2, use_on([6, 200, 4], [0.5, 0.5625, 0.5], 2));
            assert_eq!(swings_back(), 1, "a bed's use is swung back");
        });
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    enum Route {
        #[default]
        ClickCanceled,
        ItemUseFirst,
        BlockUseItemOn,
        BlockUseWithoutItem,
        ItemUseOn,
        RightClickItem,
        ItemUse,
        EntityInteract,
        ModCauldron,
        VanillaCauldron,
        VanillaPumpkin,
    }

    /// The scripted answer, and how often the swing hook ran and whether it cancels.
    #[derive(Clone, Default)]
    struct Script(
        Arc<std::sync::Mutex<(Route, mod_api::InteractionResult)>>,
        Arc<std::sync::Mutex<(u32, bool)>>,
    );

    impl Script {
        fn answer(&self, route: Route) -> Option<mod_api::InteractionResult> {
            let (at, answer) = *self.0.lock().unwrap();
            (at == route).then_some(answer)
        }
    }

    #[mod_api::sunrise_part]
    impl mod_api::BlockPart for Script {
        fn use_item_on(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::UseItemOnEvent<'_>,
        ) -> Option<mod_api::InteractionResult> {
            self.answer(Route::BlockUseItemOn)
        }
        fn use_without_item(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::UseWithoutItemEvent<'_>,
        ) -> Option<mod_api::InteractionResult> {
            self.answer(Route::BlockUseWithoutItem)
        }
    }

    #[mod_api::sunrise_part]
    impl mod_api::ItemPart for Script {
        fn on_item_use_first(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::OnItemUseFirstEvent<'_>,
        ) -> Option<mod_api::InteractionResult> {
            self.answer(Route::ItemUseFirst)
        }
        fn use_on(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::UseOnEvent<'_>,
        ) -> Option<mod_api::InteractionResult> {
            self.answer(Route::ItemUseOn)
        }
        fn use_item(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::UseItemEvent<'_>,
        ) -> Option<mod_api::InteractionResult> {
            self.answer(Route::ItemUse)
        }
        fn on_entity_swing(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::OnEntitySwingEvent<'_>,
        ) -> mod_api::Flow {
            let mut probe = self.1.lock().unwrap();
            probe.0 += 1;
            if probe.1 {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }

    impl mod_api::Interaction for Script {
        fn interact(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mod_api::CauldronUse,
        ) -> mod_api::CauldronDecision {
            match self.answer(Route::ModCauldron) {
                Some(mod_api::InteractionResult::Consume) => mod_api::CauldronDecision::Consume,
                Some(mod_api::InteractionResult::Pass) => mod_api::CauldronDecision::Pass,
                _ => mod_api::CauldronDecision::Success,
            }
        }
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Script {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let lever = r.block_key("minecraft:lever");
            r.block_part(lever, self.clone());
            let stick = r.item_key("minecraft:stick");
            r.item_part(stick, self.clone());
            // The swing hook asks the parts of the item then in hand, vanilla routes' too.
            for held in [
                "minecraft:bone",
                "minecraft:water_bucket",
                "minecraft:bucket",
                "minecraft:shears",
            ] {
                let key = r.item_key(held);
                r.item_part(key, self.clone());
            }
        }
        fn register_cauldron_interaction(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::RegisterCauldronInteractionEvent<'_>,
        ) {
            let block = mod_api::__private::block_key("minecraft:cauldron").unwrap();
            let item = mod_api::__private::item_key("minecraft:bone").unwrap();
            event
                .interactions
                .register(block, item, Arc::new(self.clone()))
                .unwrap();
        }
        fn right_click_block(
            &self,
            _: mod_api::HostSide<'_>,
            event: &mut mod_api::RightClickBlockEvent<'_>,
        ) -> mod_api::Flow {
            match self.answer(Route::ClickCanceled) {
                Some(answer) => {
                    *event.cancellation_result = answer;
                    mod_api::Flow::Cancel
                }
                None => mod_api::Flow::Continue,
            }
        }
        fn right_click_item(
            &self,
            _: mod_api::HostSide<'_>,
            event: &mut mod_api::RightClickItemEvent<'_>,
        ) -> mod_api::Flow {
            match self.answer(Route::RightClickItem) {
                Some(answer) => {
                    *event.cancellation_result = answer;
                    mod_api::Flow::Cancel
                }
                None => mod_api::Flow::Continue,
            }
        }
        fn entity_interact(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::EntityInteractEvent<'_>,
        ) -> Option<mod_api::InteractionResult> {
            self.answer(Route::EntityInteract)
        }
    }

    /// `SwingSource` on the wire: `SUCCESS` reaches the others only, `SUCCESS_SERVER` the user too.
    #[test]
    #[ignore = "daily"]
    fn every_use_result_swings_back_by_its_swing_source() {
        if crate::game::server_side::native_entity_refs::tests::run_fresh_cases(
            "cut_layout::game::lan_actions::swing_echo_tests::every_use_result_swings_back_by_its_swing_source",
            "SUNRISE_SWING_SOURCE_CASE",
            &["run"],
        ) {
            return;
        }
        let script = Script::default();
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "swing_source",
            Box::new(script.clone()),
        )]
        .into();
        mod_platform::__private::install(mods.clone());
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root = sunrise_gameplay_common::game::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_path_buf();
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
        options.game_dir = Some(
            std::env::temp_dir().join(format!("sunrise-swing-source-unit-{}", std::process::id())),
        );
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
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            load_world_tables(game, lp);
            // A mod cauldron handler takes the open world's epoch.
            game.native_lifecycle
                .begin_open(Some(mod_api::Authority::IntegratedServer));
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap().0;
            let mut chunk = Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 199, z, stone);
                }
            }
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "forceload add 0 0"));
            assert!(game.run_command(lp, "summon minecraft:cow 6 200 6 {NoAI:1b}"));
            let cow = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .find_map(|(key, _)| lp.common.lv.store.base(key).map(|base| base.id.wire()))
                .unwrap();
            game.lan_host(
                lp,
                sunrise_gameplay::game::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "swing-source-test".into(), 3)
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
                    max_players: 3,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let mut inboxes = Vec::new();
            let mut players = Vec::new();
            for (conn, at) in [(2, [4.5, 200.0, 4.5]), (3, [2.5, 200.0, 2.5])] {
                let (tx, rx) = mpsc::channel();
                let player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn,
                        uuid: u128::from(conn) + 400,
                        entity_id: conn as i32,
                        fake: false,
                        name: format!("Swing{conn}").into(),
                    },
                )
                .unwrap();
                let mut guest = Guest::new(
                    player,
                    Joined {
                        conn,
                        uuid: u128::from(conn) + 400,
                        name: format!("Swing{conn}"),
                        properties: Vec::new(),
                        info: ClientInformation::new(2),
                        brand: "test".into(),
                        sender: PlayerSender::new(tx, Arc::default()),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:25565".parse().unwrap(),
                        expected: false,
                    },
                    conn as i32,
                    at,
                    2,
                );
                guest.dimension = "minecraft:overworld".into();
                guest.placed = true;
                guest.loaded = true;
                game.server
                    .players
                    .get_mut(player)
                    .unwrap()
                    .body_parts()
                    .seed(at);
                let mut host = game.server.lan.take().unwrap();
                host.hub.guests.push(guest, &mut game.server.players);
                game.server.lan = Some(host);
                inboxes.push(rx);
                players.push(player);
            }
            let id = game.server.lan.as_ref().unwrap().hub.guests[0].entity_id;
            // The hands of the actor's swing packets one inbox heard.
            let swings = |at: usize| {
                let mut hands = Vec::new();
                for out in inboxes[at].try_iter() {
                    let bodies = match out {
                        Out::Packet(body) => vec![body],
                        Out::Packets(bodies) => bodies,
                        Out::Disconnect(_) => panic!("unexpected disconnect"),
                    };
                    for body in bodies {
                        let mut r = sunrise_protocol::buf::Reader::new(&body);
                        let packet_id = r.varint().unwrap();
                        if let Ok(Clientbound::SwingAnimation(p)) =
                            Clientbound::decode(packet_id, r.rest())
                            && p.id == id
                        {
                            hands.push(p.hand);
                        }
                    }
                }
                hands
            };
            use Route::*;
            use mod_api::InteractionResult as Answer;
            let mut sequence = 0;
            // One use by the actor: (swings it hears, swings the observer hears, swing hook calls).
            let mut run =
                |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                 (route, answer, hand, canceled): (Route, Answer, i32, bool)| {
                    *script.0.lock().unwrap() = (route, answer);
                    *script.1.lock().unwrap() = (0, canceled);
                    let held = match route {
                        ModCauldron => "minecraft:bone",
                        VanillaCauldron => "minecraft:water_bucket",
                        VanillaPumpkin => "minecraft:shears",
                        _ => "minecraft:stick",
                    };
                    let stack = ItemStack::new(held, 1);
                    let record = game.server.players.get_mut(players[0]).unwrap();
                    record.common.selected = 0;
                    record.common.inventory[0] = (hand == 0).then(|| stack.clone());
                    record.common.offhand = (hand == 1).then_some(stack);
                    let target = match route {
                        BlockUseItemOn | BlockUseWithoutItem => "minecraft:lever[face=floor]",
                        ModCauldron | VanillaCauldron => "minecraft:cauldron",
                        VanillaPumpkin => "minecraft:pumpkin",
                        _ => "minecraft:air",
                    };
                    game.run_command(lp, &format!("setblock 6 200 4 {target}"));
                    let pos = if target == "minecraft:air" {
                        [6, 199, 4]
                    } else {
                        [6, 200, 4]
                    };
                    sequence += 1;
                    let packet = match route {
                        RightClickItem | ItemUse => Serverbound::UseItem(play::UseItem {
                            hand: hand as _,
                            sequence,
                            yaw: 0.0,
                            pitch: 0.0,
                        }),
                        EntityInteract => Serverbound::Interact(play::Interact {
                            id: cow,
                            hand: hand as _,
                            location: [0.0, 0.5, 0.0],
                            secondary: false,
                        }),
                        _ => Serverbound::UseItemOn(play::UseItemOn {
                            hand: hand as _,
                            pos,
                            face: 1,
                            cursor: [0.5, 0.5, 0.5],
                            inside: false,
                            world_border: false,
                            sequence,
                        }),
                    };
                    game.lan_guest_packet(lp, 2, packet);
                    let own = swings(0);
                    game.lan_swings(lp);
                    let others = swings(1);
                    // The swing ends before the next use can start one.
                    for _ in 0..8 {
                        game.lan_swings(lp);
                    }
                    swings(0);
                    swings(1);
                    let calls = script.1.lock().unwrap().0;
                    (own, others, calls)
                };
            let routes = [
                ClickCanceled,
                ItemUseFirst,
                BlockUseItemOn,
                BlockUseWithoutItem,
                ItemUseOn,
                RightClickItem,
                ItemUse,
                EntityInteract,
                ModCauldron,
                VanillaCauldron,
                VanillaPumpkin,
            ];
            let answers = |route: Route| -> &'static [Answer] {
                match route {
                    ModCauldron => &[Answer::Success, Answer::Consume, Answer::Pass],
                    VanillaCauldron | VanillaPumpkin => &[Answer::Success],
                    _ => &[
                        Answer::Success,
                        Answer::SuccessServer,
                        Answer::Consume,
                        Answer::Pass,
                        Answer::Fail,
                    ],
                }
            };
            let swinging = [Answer::Success, Answer::SuccessServer];
            // Every answer in either hand, then a swing a mod cancels, then a spectator.
            let mut plain = Vec::new();
            for hand in [0, 1] {
                for route in routes {
                    for &answer in answers(route) {
                        plain.push((route, answer, hand, false));
                    }
                }
            }
            let mut canceled = Vec::new();
            let mut spectator = Vec::new();
            for route in routes {
                for answer in swinging {
                    if answers(route).contains(&answer) {
                        canceled.push((route, answer, 0, true));
                        spectator.push((route, answer, 0, false));
                    }
                }
            }
            let mut got = Vec::new();
            let mut want = Vec::new();
            for (phase, cases) in [(0, plain), (1, canceled), (2, spectator)] {
                if phase == 2 {
                    assert!(game.run_command(lp, "gamemode spectator Swing2"));
                }
                for case in cases {
                    let (route, answer, hand, cancels) = case;
                    // SUCCESS reaches the others only, SUCCESS_SERVER the user too, and the
                    // answers that take no action swing nobody; a part's pass is its block's
                    // answer, and `useWithoutItem` is the main hand's turn only.
                    let (own, others) =
                        if phase == 2 || cancels || (route == BlockUseWithoutItem && hand == 1) {
                            (false, false)
                        } else {
                            match answer {
                                Answer::SuccessServer => (true, true),
                                Answer::Success if route == ModCauldron => (true, true),
                                Answer::Success => (false, true),
                                _ => (false, false),
                            }
                        };
                    let hands = |swung: bool| if swung { vec![hand] } else { Vec::new() };
                    // A canceled swing is asked once, whoever answered, and goes out to nobody.
                    let calls = u32::from(cancels);
                    let label = format!("{route:?} {answer:?} hand={hand} phase={phase}");
                    let (own_got, others_got, calls_got) = run(&mut *game, &mut *lp, case);
                    got.push((
                        label.clone(),
                        own_got,
                        others_got,
                        if cancels { calls_got } else { 0 },
                    ));
                    want.push((label, hands(own), hands(others), calls));
                }
            }
            assert_eq!(got, want);
        });
    }
}

#[cfg(test)]
pub(in crate::game) mod item_on_block_cooldown_tests {
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    use sunrise_core::position::ChunkPos;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_items::items::ItemStack;
    use sunrise_level::chunk::Chunk;
    use sunrise_protocol::packets::{
        configuration::ClientInformation,
        play::{self, Clientbound, Serverbound},
    };
    use sunrise_sim::lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig};
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    // Actual registered guest packet route, with real loaded block facts.
    fn placement_control(check_start: Option<bool>) {
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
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
        options.game_dir = Some(
            std::env::temp_dir().join(format!("sunrise-use-cooldown-unit-{}", std::process::id())),
        );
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
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap()
            .0;
        let mut chunk = Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 199, z, stone);
            }
        }
        lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
        lp.common.lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0"));
        game.lan_host(
            lp, sunrise_gameplay::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "use-cooldown-test".into(), 2)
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
        let (tx, rx) = mpsc::channel();
let player = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: 2,
                uuid: 331,
                entity_id: 2,
                fake: false,
                name: "SwingGuest".into(),
            },
        ).unwrap();
        let mut guest = Guest::new(
            player,
            Joined {
                conn: 2,
                uuid: 331,
                name: "SwingGuest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [4.5, 200.0, 4.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        {
            let record = game.server.players.get_mut(player).unwrap();
            record.common.inventory[0] = Some(ItemStack::new("minecraft:stone", 16));
            record.common.selected = 0;
            record.body_parts().seed([4.5, 200.0, 4.5]);
        }

        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(guest, &mut game.server.players);
        assert_eq!(game.server.lan.as_mut().unwrap().hub.guests[0].uuid, 331);
        assert!(
            game.server.lan.as_mut().unwrap().hub.guests[0].placed
                && game.server.lan.as_mut().unwrap().hub.guests[0].loaded
        );
        let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
        assert_eq!(
            game.server.players.get(key).unwrap().mode_view().mode,
            sunrise_core::game_mode::GameMode::Survival
        );
        let mut planks = ItemStack::new("minecraft:oak_planks", 5);
        planks.data_mut().set_other(
            "minecraft:use_cooldown",
            Some(sunrise_core::nbt::Tag::compound([
                ("seconds", sunrise_core::nbt::Tag::Float(30.0f32.to_bits())),
                (
                    "cooldown_group",
                    sunrise_core::nbt::Tag::String("probe:group".into()),
                ),
            ])),
        );
        game.server.players.get_mut(player).unwrap().common.inventory[0] = Some(planks);
        let use_on = |x, sequence| {
            Serverbound::UseItemOn(play::UseItemOn {
                hand: 0,
                pos: [x, 199, 6],
                face: 1,
                cursor: [0.5, 1.0, 0.5],
                inside: false,
                world_border: false,
                sequence,
            })
        };
        assert!(lp.common.lv.world.is_air(lp.common.lv.world.block(5, 200, 6)));
        if check_start.is_none() {
            let mut stick = game.server.players.get(player).unwrap().common.inventory[0]
                .as_ref()
                .unwrap()
                .clone();
            stick.item = "minecraft:stick".into();
            stick.count = 1;
            game.server.players.get_mut(player).unwrap().common.inventory[0] = Some(stick);
            game.lan_guest_packet(lp, 2, use_on(5, 1));
            assert!(
                lp.common.lv.world.is_air(lp.common.lv.world.block(5, 200, 6)),
                "failed stick use"
            );
            assert!(
                !game.server.players.by_conn(game.server.lan.as_ref().unwrap(), 2).unwrap()
                    .common
                    .cooldowns
                    .is_on_cooldown("probe:group")
            );
            let mut planks = game.server.players.get(player).unwrap().common.inventory[0]
                .as_ref()
                .unwrap()
                .clone();
            planks.item = "minecraft:oak_planks".into();
            planks.count = 5;
            game.server.players.get_mut(player).unwrap().common.inventory[0] = Some(planks);
        }
        game.lan_guest_packet(lp, 2, use_on(5, 2));
        let oak = game
            .pack
            .assets
            .registry
            .default_state("minecraft:oak_planks")
            .unwrap();
        assert_eq!(
            lp.common.lv.world.block(5, 200, 6),
            oak,
            "actual first placement"
        );
        assert_eq!(
            game.server.players.get(player).unwrap().common.inventory[0]
                .as_ref()
                .unwrap()
                .count,
            4
        );
        assert!(
            game
                .server
                .players
                .contains_conn(game.server.lan.as_ref().unwrap(), 2),
            "real acting guest context installed"
        );
        if check_start == Some(true) {
            assert!(
                game.server.players.by_conn(game.server.lan.as_ref().unwrap(), 2).unwrap()
                    .common
                    .cooldowns
                    .is_on_cooldown("probe:group"),
                "successful use starts the actual guest's group"
            );
            assert!(rx.try_iter().any(|out| {
                let bodies = match out { Out::Packet(body) => vec![body], Out::Packets(bodies) => bodies, Out::Disconnect(_) => panic!("disconnect") };
                bodies.iter().any(|body| {
                    let mut r = sunrise_protocol::buf::Reader::new(body);
                    matches!(Clientbound::decode(r.varint().unwrap(),r.rest()), Ok(Clientbound::Cooldown(p)) if p.group == "probe:group" && p.duration == 600)
                })
            }), "existing helper's actual cooldown packet");
        } else if check_start == Some(false) {
            game.lan_guest_packet(lp, 2, use_on(6, 2));
            assert!(
                lp.common.lv.world.is_air(lp.common.lv.world.block(6, 200, 6)),
                "same-group second placement is rejected"
            );
            assert_eq!(
                game.server.players.get(player).unwrap().common.inventory[0]
                    .as_ref()
                    .unwrap()
                    .count,
                4
            );
        }})
    }
    #[test]
    #[ignore = "daily"]
    fn failed_stick_use_keeps_group_available_for_placement() {
        placement_control(None);
    }
    #[test]
    #[ignore = "daily"]
    fn actual_guest_placement_starts_its_cooldown() {
        placement_control(Some(true));
    }
    #[test]
    #[ignore = "daily"]
    fn actual_guest_second_placement_is_rejected() {
        placement_control(Some(false));
    }
}

#[cfg(test)]
#[path = "tests/boat_holder_movement_tests.rs"]
pub(in crate::game) mod boat_holder_movement_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "tests/crack_feedback_tests.rs"]
pub(in crate::game) mod crack_feedback_tests;

#[cfg(test)]
#[path = "tests/projectile_lifecycle_tests.rs"]
pub(in crate::game) mod projectile_lifecycle_tests;

#[cfg(test)]
#[path = "tests/spawn_protection_tests.rs"]
pub(in crate::game) mod spawn_protection_tests;
