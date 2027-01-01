use crate::game::remote::tests::client_close_tests::chest;
use crate::game::remote::tests::client_close_tests::close;
use crate::game::remote::tests::client_close_tests::deliver;
use crate::game::remote::tests::client_close_tests::isolated;
use {
    crate::game::client_side::native_hotbar_slot::hotbar_slot_tests::logged_in,
    crate::game::client_side::native_hotbar_slot::hotbar_slot_tests::sent,
    crate::game::server_side::native_entity_refs::tests::with_client_game,
};
use {
    sunrise_core::nbt::Tag, sunrise_gameplay_common::game::Screen, sunrise_items::items::ItemStack,
    sunrise_protocol::packets::play, sunrise_protocol::packets::play::Clientbound as C,
    sunrise_protocol::packets::play::Serverbound as S,
};

#[test]
#[ignore = "daily"]
fn server_close_keeps_shown_native_screen_alive_for_closing_and_veto() {
    isolated(
        "cut_layout::game::client_side::remote_client::tests::client_close_tests::server_close_keeps_shown_native_screen_alive_for_closing_and_veto",
        || {
            use mod_api::{
                ClientHost, Hooks, MenuScreen, MenuScreenFactory, MenuScreenLayout, MenuScreenOpen,
                ModEntry, Registrar, RegistrationContext, ScreenClosingEvent, ScreenOpening,
                ScreenOpeningEvent, ScreenSlot,
            };
            use std::sync::{Arc, Mutex};
            use sunrise_client::hud::HudBatch;
            use sunrise_protocol::{
                menu_extra::{self, CHANNEL, Message},
                packets::configuration::CustomPayload,
                registry::Ids,
            };
            use sunrise_sim::menu::Input;

            const MENU: &str = "test:close_native";
            const POS: [i32; 3] = [11, 64, 19];
            const SLOT_POS: [f32; 2] = [12.0, 24.0];

            #[derive(Default)]
            struct Probe {
                cancel_dead: bool,
                closing: Vec<(Option<String>, Option<[i32; 3]>, Option<[f32; 2]>)>,
                draws: Vec<Vec<i32>>,
            }
            type Shared = Arc<Mutex<Probe>>;

            struct Factory(Shared);
            impl MenuScreenFactory for Factory {
                fn create(&self, _: &dyn ClientHost, _: MenuScreenOpen<'_>) -> Option<MenuScreen> {
                    let draws = self.0.clone();
                    Some(
                        MenuScreen::new(MenuScreenLayout {
                            width: 176.0,
                            height: 166.0,
                            inventory_x: 8.0,
                            inventory_y: 84.0,
                            slots: vec![
                                Some(ScreenSlot {
                                    position: SLOT_POS,
                                    ..Default::default()
                                }),
                                None,
                            ],
                            own_labels: true,
                            own_background: true,
                            ..Default::default()
                        })
                        .with_draw(move |_, frame, _| {
                            draws.lock().unwrap().draws.push(frame.data.to_vec());
                        }),
                    )
                }
            }

            struct Listener(Shared);
            #[mod_api::__subscriptions]
            impl Hooks for Listener {
                fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                    r.register_menu_screen(MENU, Arc::new(Factory(self.0.clone())))
                        .unwrap();
                }
                fn screen_opening(
                    &self,
                    _: &dyn ClientHost,
                    event: &mut ScreenOpeningEvent<'_>,
                ) -> Option<ScreenOpening> {
                    (event.new.id == "dead" && self.0.lock().unwrap().cancel_dead)
                        .then_some(ScreenOpening::Cancel)
                }
                fn screen_closing(
                    &self,
                    host: &dyn ClientHost,
                    event: &mut ScreenClosingEvent<'_>,
                ) {
                    self.0.lock().unwrap().closing.push((
                        event.screen.menu.map(str::to_owned),
                        host.screen_pos(),
                        host.screen_slot(MENU, 0),
                    ));
                }
            }

            let probe = Shared::default();
            let mods: mod_api::Mods = vec![ModEntry::new(
                "close_native_probe",
                Box::new(Listener(probe.clone())),
            )]
            .into();
            sunrise_level::containers::with_mod_menu_types(
                [(
                    MENU.into(),
                    "close_native_probe".into(),
                    2,
                    2,
                    Vec::new(),
                    Vec::new(),
                    None,
                    None,
                    false,
                    None,
                )],
                || {
                    mod_platform::testing::with_mods(mods.clone(), || {
                        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
                        with_client_game(|game| {
                            game.with_here(|game, lp| {
                                let mut reader = logged_in(game, lp);
                                Arc::make_mut(&mut game.client.remote.as_mut().unwrap().builtin)
                                    .registries
                                    .insert(
                                        "minecraft:menu".into(),
                                        Ids::from_names(vec![MENU.to_owned()]),
                                    );

                                let open_native =
                                    |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                                     lp: &mut sunrise_client_gameplay::game::ClientTurn,
                                     window: i32| {
                                        deliver(
                                            game,
                                            lp,
                                            C::CustomPayload(CustomPayload {
                                                channel: CHANNEL.into(),
                                                data: menu_extra::encode(
                                                    &Message {
                                                        window,
                                                        pos: Some(POS),
                                                        data: Vec::new(),
                                                        opening: None,
                                                    },
                                                    1,
                                                )
                                                .unwrap(),
                                            }),
                                        );
                                        deliver(
                                            game,
                                            lp,
                                            C::OpenScreen(play::OpenScreen {
                                                container: window,
                                                menu: 0,
                                                title: Tag::String("Native".into()),
                                            }),
                                        );
                                    };

                                // 1. Decoded server ContainerClose keeps live reads valid during Closing.
                                open_native(game, lp, 14);
                                assert_eq!(game.client.screen, Screen::Inventory);
                                deliver(
                                    game,
                                    lp,
                                    C::ContainerSetData(play::ContainerSetData {
                                        container: 14,
                                        id: 0,
                                        value: 42,
                                    }),
                                );
                                let mut batch = HudBatch::scratch([320, 240]);
                                assert!(game.draw_native_screen(lp, &mut batch, 0.0, 0.0));
                                assert_eq!(probe.lock().unwrap().draws, [vec![42]]);

                                deliver(
                                    game,
                                    lp,
                                    C::ContainerClose(play::ContainerClose { container: 14 }),
                                );
                                assert_eq!(game.client.screen, Screen::Playing);
                                assert_eq!(game.remote_menu().0, 0);
                                assert_eq!(
                                    probe.lock().unwrap().closing,
                                    [(Some(MENU.to_owned()), Some(POS), Some(SLOT_POS))]
                                );
                                assert!(!game.draw_native_screen(lp, &mut batch, 0.0, 0.0));
                                assert_eq!(game.screen_pos(lp), None);
                                assert_eq!(game.screen_slot(lp, MENU, 0), None);

                                // 2. Vetoing a real destination (DeathScreen) keeps the shown screen
                                //    drawing and readable while rejecting stale window protocol ops.
                                probe.lock().unwrap().closing.clear();
                                probe.lock().unwrap().draws.clear();
                                probe.lock().unwrap().cancel_dead = true;
                                open_native(game, lp, 15);
                                deliver(
                                    game,
                                    lp,
                                    C::ContainerSetData(play::ContainerSetData {
                                        container: 15,
                                        id: 0,
                                        value: 7,
                                    }),
                                );
                                lp.common
                                    .pl
                                    .player
                                    .as_mut()
                                    .unwrap()
                                    .set_health(0.0, false)
                                    .unwrap();
                                game.client.remote.as_mut().unwrap().show_death_screen = true;
                                let _ = sent(&mut reader);
                                deliver(
                                    game,
                                    lp,
                                    C::ContainerClose(play::ContainerClose { container: 15 }),
                                );

                                assert_eq!(game.client.screen, Screen::Inventory);
                                assert_eq!(game.remote_menu().0, 0);
                                assert!(probe.lock().unwrap().closing.is_empty());
                                assert_eq!(game.screen_pos(lp), Some(POS));
                                assert_eq!(game.screen_slot(lp, MENU, 0), Some(SLOT_POS));
                                // Stale protocol/menu ops for the closed window are rejected.
                                deliver(
                                    game,
                                    lp,
                                    C::ContainerSetData(play::ContainerSetData {
                                        container: 15,
                                        id: 0,
                                        value: 99,
                                    }),
                                );
                                assert!(!game.remote_button_click(lp, 1));
                                assert!(!game.remote_menu_ops(lp, &[(Some(0), 0, Input::Pickup)]));
                                assert!(!sent(&mut reader).iter().any(|p| matches!(
                                    p,
                                    S::ContainerClick(_) | S::ContainerButtonClick(_)
                                )));
                                // The displayed native screen still draws with its pre-close data.
                                assert!(game.draw_native_screen(lp, &mut batch, 0.0, 0.0));
                                assert_eq!(probe.lock().unwrap().draws, [vec![7]]);

                                // Leaving the vetoed screen later closes it with live reads and no echo.
                                probe.lock().unwrap().cancel_dead = false;
                                game.set_screen(lp, Screen::Playing);
                                assert_eq!(game.client.screen, Screen::Playing);
                                assert_eq!(
                                    probe.lock().unwrap().closing,
                                    [(Some(MENU.to_owned()), Some(POS), Some(SLOT_POS))]
                                );
                                assert!(!game.draw_native_screen(lp, &mut batch, 0.0, 0.0));
                                assert!(
                                    !sent(&mut reader)
                                        .iter()
                                        .any(|p| matches!(p, S::ContainerClose(_)))
                                );
                            });
                        });
                    });
                },
            );
        },
    );
}

#[test]
#[ignore = "daily"]
fn server_close_notifies_the_outgoing_receiver_and_only_opens_real_screens() {
    isolated(
        "cut_layout::game::client_side::remote_client::tests::client_close_tests::server_close_notifies_the_outgoing_receiver_and_only_opens_real_screens",
        || {
            use mod_api::{
                ClientHost, Hooks, ModEntry, ScreenClosingEvent, ScreenOpening, ScreenOpeningEvent,
            };
            use std::sync::{Arc, Mutex};

            #[derive(Debug, PartialEq)]
            enum Event {
                Open(&'static str),
                Close {
                    id: &'static str,
                    menu: Option<String>,
                    title: Option<mod_api::Text>,
                    slots: usize,
                },
            }
            struct Observe(Arc<Mutex<Vec<Event>>>);
            #[mod_api::__subscriptions]
            impl Hooks for Observe {
                fn screen_opening(
                    &self,
                    _: &dyn ClientHost,
                    event: &mut ScreenOpeningEvent<'_>,
                ) -> Option<ScreenOpening> {
                    self.0.lock().unwrap().push(Event::Open(event.new.id));
                    // A spurious gameplay Opening would keep an already-deactivated menu.
                    (event.new.id == "playing").then_some(ScreenOpening::Cancel)
                }
                fn screen_closing(&self, _: &dyn ClientHost, event: &mut ScreenClosingEvent<'_>) {
                    self.0.lock().unwrap().push(Event::Close {
                        id: event.screen.id,
                        menu: event.screen.menu.map(str::to_owned),
                        title: event.screen.title.cloned(),
                        slots: event.screen.slots,
                    });
                }
            }
            let events = Arc::new(Mutex::new(Vec::new()));
            let take = || std::mem::take(&mut *events.lock().unwrap());
            let mods = vec![ModEntry::new(
                "screen_probe",
                Box::new(Observe(events.clone())),
            )];
            mod_platform::testing::with_mods(mods.into(), || {
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let mut reader = logged_in(game, lp);
                        let open = chest(game);
                        deliver(game, lp, open.clone());
                        let slots = game.slot_count(lp);
                        assert!(slots > 36);
                        let title = game.test_observed_title(lp).unwrap().as_ref().clone();
                        take();
                        close(game, lp);
                        assert_eq!(game.client.screen, Screen::Playing);
                        assert_eq!(
                            take(),
                            [Event::Close {
                                id: "inventory",
                                menu: Some("minecraft:generic_9x3".into()),
                                title: Some(title),
                                slots,
                            }]
                        );

                        deliver(game, lp, open);
                        game.open_sign_editor(lp, (1, 65, 2), true);
                        assert_eq!(game.client.screen, Screen::Inventory);
                        take();
                        close(game, lp);
                        assert_eq!(game.client.screen, Screen::Playing);
                        assert_eq!(
                            take(),
                            [Event::Close {
                                id: "sign_editor",
                                menu: None,
                                title: None,
                                slots: 0
                            }]
                        );

                        game.set_screen(lp, Screen::Paused);
                        lp.common
                            .pl
                            .player
                            .as_mut()
                            .unwrap()
                            .set_health(0.0, false)
                            .unwrap();
                        game.client.remote.as_mut().unwrap().show_death_screen = true;
                        let paused = Event::Close {
                            id: "paused",
                            menu: None,
                            title: None,
                            slots: game.slot_count(lp),
                        };
                        take();
                        close(game, lp);
                        assert_eq!(game.client.screen, Screen::Dead);
                        assert_eq!(take(), [Event::Open("dead"), paused]);

                        game.client.remote.as_mut().unwrap().show_death_screen = false;
                        let dead = Event::Close {
                            id: "dead",
                            menu: None,
                            title: None,
                            slots: game.slot_count(lp),
                        };
                        let _ = sent(&mut reader);
                        close(game, lp);
                        assert_eq!(game.client.screen, Screen::Playing);
                        assert_eq!(take(), [dead]);
                        assert!(sent(&mut reader).iter().any(
                            |p| matches!(p, S::ClientCommand(command) if command.action == 0)
                        ));

                        game.set_screen(lp, Screen::Paused);
                        game.client.remote.as_mut().unwrap().logged_in = false;
                        let paused = Event::Close {
                            id: "paused",
                            menu: None,
                            title: None,
                            slots: game.slot_count(lp),
                        };
                        take();
                        close(game, lp);
                        assert_eq!(game.client.title.0.as_ref().unwrap().mode.id(), "title");
                        assert_eq!(take(), [Event::Open("title"), paused]);
                    });
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn server_close_restores_inventory_under_chat_without_echo() {
    isolated(
        "cut_layout::game::client_side::remote_client::tests::client_close_tests::server_close_restores_inventory_under_chat_without_echo",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let mut reader = logged_in(game, lp);
                    let open_chest = chest(game);
                    let inventory_carry = ItemStack::new("minecraft:stone", 2);
                    for container in [12, 37] {
                        lp.common.pl.carried = Some(inventory_carry.clone());
                        deliver(game, lp, open_chest.clone());
                        assert_eq!(game.client.screen, Screen::Inventory);
                        lp.common.pl.carried = Some(ItemStack::new("minecraft:dirt", 3));
                        game.begin_chat_screen(lp, "draft from a container", false);
                        assert_eq!(game.client.screen, Screen::Chat);
                        assert_eq!(game.remote_menu().0, 12);
                        game.client.inv_drag = Some((0, vec![1]));
                        deliver(
                            game,
                            lp,
                            C::ContainerClose(play::ContainerClose { container }),
                        );
                        assert_eq!(game.remote_menu().0, 0, "packet id {container}");
                        assert!(
                            lp.common
                                .pl
                                .carried
                                .as_ref()
                                .is_some_and(|stack| stack.item == inventory_carry.item
                                    && stack.count == inventory_carry.count)
                        );
                        assert_eq!(game.client.screen, Screen::Playing);
                        assert!(game.client.chat_ui.chat_screen.is_none());
                        assert!(game.client.inv_drag.is_none());
                        game.open_chat_method(lp, "");
                        assert_eq!(
                            game.client.chat_ui.chat_screen.as_ref().unwrap().value(),
                            "draft from a container"
                        );
                        game.test_close_chat_intentionally(lp);
                        assert!(
                            !sent(&mut reader)
                                .iter()
                                .any(|packet| matches!(packet, S::ContainerClose(_)))
                        );
                    }

                    game.set_screen(lp, Screen::Paused);
                    deliver(
                        game,
                        lp,
                        C::ContainerClose(play::ContainerClose { container: 0 }),
                    );
                    assert_eq!(game.client.screen, Screen::Playing);
                    assert!(
                        !sent(&mut reader)
                            .iter()
                            .any(|p| matches!(p, S::ContainerClose(_)))
                    );

                    deliver(game, lp, open_chest);
                    game.close_container_client(lp);
                    let closes: Vec<_> = sent(&mut reader)
                        .into_iter()
                        .filter_map(|packet| match packet {
                            S::ContainerClose(close) => Some(close.container),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(closes, [12]);
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn server_close_runs_sign_and_inventory_removal_without_echo() {
    isolated(
        "cut_layout::game::client_side::remote_client::tests::client_close_tests::server_close_runs_sign_and_inventory_removal_without_echo",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    use sunrise_level::containers::BlockEntity;
                    use sunrise_level::signs_data::SignData;

                    let mut reader = logged_in(game, lp);
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .insert((1, 65, 2), BlockEntity::Sign(SignData::default()));
                    deliver(
                        game,
                        lp,
                        C::OpenSignEditor(play::OpenSignEditor {
                            pos: [1, 65, 2],
                            front: false,
                        }),
                    );
                    assert!(game.client.sign_edit.is_some());
                    game.sign_input(lp, None, Some("unsent"));
                    game.sign_input(lp, Some(winit::keyboard::KeyCode::Enter), None);
                    game.sign_input(lp, None, Some("next line"));
                    close(game, lp);
                    assert!(game.client.sign_edit.is_none());
                    let packets = sent(&mut reader);
                    let mut updates = packets.iter().filter_map(|packet| match packet {
                        S::SignUpdate(update) => Some(update),
                        _ => None,
                    });
                    let sign = updates.next().unwrap();
                    assert_eq!(sign.pos, [1, 65, 2]);
                    assert!(!sign.front);
                    assert_eq!(sign.lines, ["unsent", "next line", "", ""]);
                    assert!(updates.next().is_none());
                    assert!(!packets.iter().any(|p| matches!(p, S::ContainerClose(_))));

                    game.open_player_inventory(lp);
                    assert_eq!(game.client.screen, Screen::Inventory);
                    assert_eq!(game.remote_menu().0, 0);
                    game.client.remote.as_mut().unwrap().craft_result =
                        Some(ItemStack::new("minecraft:stick", 4));
                    lp.common.pl.craft_grid[0] = Some(ItemStack::new("minecraft:oak_planks", 2));
                    close(game, lp);
                    assert_eq!(game.client.screen, Screen::Playing);
                    assert!(game.client.remote.as_ref().unwrap().craft_result.is_none());
                    let ingredient = lp.common.pl.craft_grid[0].as_ref().unwrap();
                    assert_eq!(ingredient.count, 2);
                    assert!(
                        !sent(&mut reader)
                            .iter()
                            .any(|p| matches!(p, S::ContainerClose(_)))
                    );
                });
            });
        },
    );
}

/// #6603: the death screen replacing a stock chest, with chat over the chest or not.
/// `handlePlayerCombatKill` opens it, and `Gui.setScreen` runs the chest screen's `removed()`,
/// which sends nothing, so death sends no `ServerboundContainerClose`. `handleRespawn` then calls
/// `oldPlayer.closeContainer()` for the chest still open: one close for its window, and the new
/// player has no chest.
#[test]
#[ignore = "daily"]
fn death_over_a_stock_chest_sends_no_close_and_respawn_closes_it() {
    isolated(
        "cut_layout::game::client_side::remote_client::tests::client_close_tests::death_over_a_stock_chest_sends_no_close_and_respawn_closes_it",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let mut reader = logged_in(game, lp);
                    let open_chest = chest(game);
                    for chat_over_it in [false, true] {
                        deliver(game, lp, open_chest.clone());
                        assert_eq!(game.client.screen, Screen::Inventory);
                        assert_eq!(game.remote_menu().0, 12);
                        if chat_over_it {
                            game.begin_chat_screen(lp, "", false);
                            assert_eq!(game.client.screen, Screen::Chat);
                        }
                        deliver(
                            game,
                            lp,
                            C::PlayerCombatKill(play::PlayerCombatKill {
                                id: 7,
                                message: Tag::String("died".into()),
                            }),
                        );
                        assert_eq!(
                            game.client.screen,
                            Screen::Dead,
                            "chat over it: {chat_over_it}"
                        );
                        assert!(
                            !sent(&mut reader)
                                .iter()
                                .any(|packet| matches!(packet, S::ContainerClose(_))),
                            "death sends no close, chat over it: {chat_over_it}"
                        );
                        deliver(
                            game,
                            lp,
                            C::Respawn(play::Respawn {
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
                                keep: 0,
                            }),
                        );
                        deliver(
                            game,
                            lp,
                            C::PlayerPosition(play::PlayerPosition {
                                teleport: 2,
                                position: [0.5, 65.0, 0.5],
                                delta: [0.0; 3],
                                yaw: 0.0,
                                pitch: 0.0,
                                relatives: 0,
                            }),
                        );
                        assert_eq!(
                            game.remote_menu().0,
                            0,
                            "the new player has no chest, chat over it: {chat_over_it}"
                        );
                        assert_ne!(game.client.screen, Screen::Inventory);
                        let closes: Vec<_> = sent(&mut reader)
                            .into_iter()
                            .filter_map(|packet| match packet {
                                S::ContainerClose(close) => Some(close.container),
                                _ => None,
                            })
                            .collect();
                        assert_eq!(
                            closes,
                            [12],
                            "respawn closes the chest once, chat over it: {chat_over_it}"
                        );
                    }
                })
            });
        },
    );
}
