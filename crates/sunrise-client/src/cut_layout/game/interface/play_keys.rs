#![cfg(test)]
#[cfg(test)]
pub(crate) mod pause_close_tests {
    use sunrise_protocol::packets::play::Serverbound as S;
    use winit::keyboard::KeyCode;
    use {
        crate::game::server_side::native_entity_refs::tests::with_client_game,
        sunrise_gameplay_common::game::Screen,
    };

    /// On a server, Escape out of the inventory closes its menu with a
    /// ServerboundContainerClosePacket; Escape out of the pause menu sends
    /// nothing (PauseScreen.onClose only swaps the screen).
    #[test]
    #[ignore = "daily"]
    fn escape_out_of_the_pause_menu_closes_no_container() {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (mut peer, _writer) = crate::game::remote::tests::connect_menu_test(game, lp);
                peer.set_read_timeout(Some(std::time::Duration::from_millis(50)))
                    .unwrap();
                while peer.recv().is_ok() {}
                for (screen, closes) in [(Screen::Paused, 0), (Screen::Inventory, 1)] {
                    game.set_screen(lp, screen);
                    game.key_pressed(lp, KeyCode::Escape, KeyCode::Escape)
                        .unwrap();
                    assert_eq!(game.client.screen, Screen::Playing);
                    let mut sent = 0;
                    while let Ok((id, bytes)) = peer.recv() {
                        if matches!(S::decode(id, &bytes), Ok(S::ContainerClose(_))) {
                            sent += 1;
                        }
                    }
                    assert_eq!(sent, closes, "Escape out of {screen:?}");
                }
            })
        });
    }
}

#[cfg(test)]
pub(crate) mod creative_close_tests {
    use mod_api::{ClientHost, Hooks, ModEntry, ScreenOpening, ScreenOpeningEvent};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use sunrise_protocol::packets::play::Serverbound as S;
    use winit::keyboard::KeyCode;
    use {
        crate::game::server_side::native_entity_refs::tests::with_client_game,
        sunrise_gameplay_common::game::Screen,
    };

    /// Keeps the open screen while `veto` is set.
    struct Veto(Arc<AtomicBool>);
    #[mod_api::__subscriptions]
    impl Hooks for Veto {
        fn screen_opening(
            &self,
            _host: &dyn ClientHost,
            _event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            self.0
                .load(Ordering::SeqCst)
                .then_some(ScreenOpening::Cancel)
        }
    }

    /// On a server, leaving the creative inventory closes its menu, window 0, with one
    /// ServerboundContainerClosePacket (LocalPlayer.closeContainer), by Escape and by the
    /// inventory key; a close a mod vetoes keeps the screen and tells the server nothing.
    #[test]
    #[ignore = "daily"]
    fn leaving_the_creative_inventory_tells_the_server() {
        let veto = Arc::new(AtomicBool::new(true));
        let mods: mod_api::Mods = vec![ModEntry::new("veto", Box::new(Veto(veto.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (mut peer, _writer) =
                        crate::game::remote::tests::connect_menu_test(game, lp);
                    peer.set_read_timeout(Some(std::time::Duration::from_millis(50)))
                        .unwrap();
                    let closes = |peer: &mut sunrise_protocol::connection::ConnReader| {
                        let mut closed = Vec::new();
                        while let Ok((id, bytes)) = peer.recv() {
                            if let Ok(S::ContainerClose(p)) = S::decode(id, &bytes) {
                                closed.push(p.container);
                            }
                        }
                        closed
                    };
                    veto.store(false, Ordering::SeqCst);
                    game.set_screen(lp, Screen::Creative);
                    closes(&mut peer);
                    veto.store(true, Ordering::SeqCst);
                    game.key_pressed(lp, KeyCode::Escape, KeyCode::Escape)
                        .unwrap();
                    assert_eq!(
                        game.client.screen,
                        Screen::Creative,
                        "a vetoed close keeps the screen"
                    );
                    assert!(closes(&mut peer).is_empty());
                    veto.store(false, Ordering::SeqCst);
                    for key in [KeyCode::Escape, KeyCode::KeyE] {
                        game.set_screen(lp, Screen::Creative);
                        closes(&mut peer);
                        game.key_pressed(lp, key, key).unwrap();
                        assert_eq!(game.client.screen, Screen::Playing, "{key:?}");
                        assert_eq!(closes(&mut peer), [0], "{key:?}");
                    }
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn creative_screen_draws_high_res_pack_at_logical_gui_sizes() {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let unit = |u0, w, h| sunrise_client::hud::Rect {
                    u0,
                    v0: 0.0,
                    u1: u0 + 0.1,
                    v1: 1.0,
                    w,
                    h,
                };
                game.client.gui.atlas.gui.insert(
                    "container/creative_inventory/tab_top_unselected_1".into(),
                    sunrise_client::hud::GuiSprite::Present {
                        rect: unit(0.1, 104, 128),
                        scaling: None,
                    },
                );
                game.client.gui.atlas.gui.insert(
                    "container/creative_inventory/tab_bottom_selected_6".into(),
                    sunrise_client::hud::GuiSprite::Present {
                        rect: unit(0.2, 104, 128),
                        scaling: None,
                    },
                );
                game.client.gui.atlas.sprites.insert(
                    "gui/container/creative_inventory/tab_inventory".into(),
                    unit(0.3, 1024, 1024),
                );
                for (i, icon) in ["helmet", "chestplate", "leggings", "boots", "shield"]
                    .into_iter()
                    .enumerate()
                {
                    game.client.gui.atlas.gui.insert(
                        format!("container/slot/{icon}"),
                        sunrise_client::hud::GuiSprite::Present {
                            rect: unit(0.4 + i as f32 * 0.1, 64, 64),
                            scaling: None,
                        },
                    );
                }
                game.client.creative_screen.0.tabs = vec![
                    sunrise_client::creative::Tab {
                        id: "minecraft:building_blocks".into(),
                        title: "Building Blocks".into(),
                        icon: "minecraft:bricks".into(),
                        items: Vec::new(),
                        top: true,
                        column: 0,
                        search: false,
                        inventory: false,
                        hotbar: false,
                        page: 0,
                        name: None,
                    },
                    sunrise_client::creative::Tab {
                        id: "minecraft:inventory".into(),
                        title: "Survival Inventory".into(),
                        icon: "minecraft:chest".into(),
                        items: Vec::new(),
                        top: false,
                        column: 5,
                        search: false,
                        inventory: true,
                        hotbar: false,
                        page: 0,
                        name: None,
                    },
                ];
                game.client.creative_screen.0.select(1);
                game.client.screen = Screen::Creative;

                let batch = game.hud_layers(lp, [400, 300]);
                let quads: Vec<_> = batch
                    .vertices
                    .as_chunks::<6>()
                    .0
                    .iter()
                    .filter(|q| q[0].text == 0)
                    .collect();
                let quad_size = |u0: f32| {
                    let q = quads
                        .iter()
                        .find(|q| (q[0].uv[0] - u0).abs() < 1e-5)
                        .unwrap_or_else(|| panic!("missing quad for u0={u0}"));
                    (
                        q[2].pos[0] - q[0].pos[0],
                        q[2].pos[1] - q[0].pos[1],
                        q[2].uv[0] - q[0].uv[0],
                        q[2].uv[1] - q[0].uv[1],
                    )
                };
                let (tw, th, _, _) = quad_size(0.1);
                assert_eq!((tw, th), (26.0, 32.0));
                let (sw, sh, _, _) = quad_size(0.2);
                assert_eq!((sw, sh), (26.0, 32.0));
                let (bw, bh, du, dv) = quad_size(0.3);
                assert_eq!((bw, bh), (195.0, 136.0));
                assert!((du - 0.1 * (195.0 / 256.0)).abs() < 1e-5);
                assert!((dv - 136.0 / 256.0).abs() < 1e-5);
                for i in 0..5 {
                    let (iw, ih, _, _) = quad_size(0.4 + i as f32 * 0.1);
                    assert_eq!((iw, ih), (16.0, 16.0));
                }
            });
        });
    }
}
