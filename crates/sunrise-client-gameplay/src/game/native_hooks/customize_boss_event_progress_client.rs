#[cfg(all(test, feature = "client"))]
mod customize_boss_event_progress_tests {
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_role_client};
    use mod_api::{
        BossBarColor, ClientHost, CustomizeBossEventProgressEvent, Flow, Hooks, ModEntry,
        text::TextFormError,
    };
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};
    use sunrise_client::hud_layout::GuiDraw;
    use sunrise_core::nbt::Tag;
    use sunrise_gameplay_common::game::execution_role::ExecutionRole;
    use sunrise_protocol::packets::play::{BossAction, BossEvent};

    type Seen = Arc<Mutex<Vec<(u128, BossBarColor, i32, i32, i32)>>>;

    /// Spaces pink by 30px, hides blue, shifts red right by 10px, and records each callback.
    struct Rearrange(Seen);
    #[mod_api::__subscriptions]
    impl Hooks for Rearrange {
        fn customize_boss_event_progress(
            &self,
            _: &dyn ClientHost,
            event: &mut CustomizeBossEventProgressEvent<'_>,
        ) -> Flow {
            let bar = event.bar;
            self.0
                .lock()
                .unwrap()
                .push((bar.uuid, bar.color, event.x, event.y, event.increment));
            match bar.color {
                BossBarColor::Pink => event.increment = 30,
                BossBarColor::Blue => return Flow::Cancel,
                _ => event.x += 10,
            }
            Flow::Continue
        }
    }

    /// Pink, blue and red bars, in that order.
    fn add_bars(game: &mut crate::game::ClientGame<'_>) {
        for (id, color) in [(1, 0), (2, 1), (3, 2)] {
            let packet = BossEvent {
                id,
                action: BossAction::Add {
                    name: Tag::String(format!("bar {id}").as_str().into()),
                    progress: 1.0,
                    color,
                    overlay: 0,
                    darken: false,
                    music: false,
                    fog: false,
                },
            };
            game.client.boss_overlay.apply(&packet, 0);
        }
    }

    /// Each bar background's sprite and top-left corner.
    fn backgrounds(draws: &[GuiDraw]) -> Vec<(String, i32, i32)> {
        draws
            .iter()
            .filter_map(|draw| match draw {
                GuiDraw::Sprite { sprite, x, y, .. } if sprite.ends_with("_background") => {
                    Some((sprite.to_string(), *x, *y))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    #[ignore = "daily"]
    fn an_unconvertible_boss_bar_keeps_vanilla_draws_without_dispatch() {
        if run_fresh_cases(
            "game::native_hooks::customize_boss_event_progress::customize_boss_event_progress_tests::an_unconvertible_boss_bar_keeps_vanilla_draws_without_dispatch",
            "SUNRISE_BOSS_BAR_CONVERSION_CHILD",
            &["malformed-profile"],
        ) {
            return;
        }
        with_game_role_client(
            crate::prepared_test_root::prepared_root(&[]),
            ExecutionRole::Client,
            |game| {
                game.with_here(|game, lp| {
                    // Inject a malformed 3-word UUID past packet decoding so conversion fails cleanly.
                    let name = Tag::compound([
                        ("object", Tag::String("player".into())),
                        (
                            "player",
                            Tag::compound([
                                ("name", Tag::String("Steve".into())),
                                ("id", Tag::IntArray(vec![1, 2, 3])),
                            ]),
                        ),
                    ]);
                    game.client.boss_overlay.apply(
                        &BossEvent {
                            id: 1,
                            action: BossAction::Add {
                                name,
                                progress: 1.0,
                                color: 0,
                                overlay: 0,
                                darken: false,
                                music: false,
                                fog: false,
                            },
                        },
                        0,
                    );
                    assert!(matches!(
                        crate::game::client_side::api_values_client::mod_bar_value(
                            &game.client.boss_overlay.mod_bar(0, 0).unwrap()
                        ),
                        Err(TextFormError::Malformed)
                    ));
                    let vanilla = game.boss_bar_draws(lp, 480, 270);
                    assert!(!backgrounds(&vanilla).is_empty());
                    let seen = Seen::default();
                    let mods = vec![ModEntry::new(
                        "rearrange",
                        Box::new(Rearrange(Arc::clone(&seen))),
                    )]
                    .into();
                    with_mods(mods, || {
                        assert_eq!(game.boss_bar_draws(lp, 480, 270), vanilla);
                        assert!(seen.lock().unwrap().is_empty());
                    });
                });
            },
        );
    }

    /// Verifies `CustomizeGuiOverlayEvent.BossEventProgress` vanilla bar spacing and mod hide/offset/spacing overrides.
    #[test]
    #[ignore = "daily"]
    fn a_client_mod_hides_and_spaces_boss_bars() {
        let (w, h) = (480, 270);
        let left = w / 2 - 91;
        with_game_role_client(
            crate::prepared_test_root::prepared_root(&[]),
            ExecutionRole::Client,
            |game| {
                game.with_here(|game, lp| {
                    add_bars(game);
                    assert_eq!(
                        backgrounds(&game.boss_bar_draws(lp, w, h)),
                        [
                            ("boss_bar/pink_background".to_owned(), left, 12),
                            ("boss_bar/blue_background".to_owned(), left, 31),
                            ("boss_bar/red_background".to_owned(), left, 50),
                        ]
                    );
                });
            },
        );
        let seen = Seen::default();
        let mods: mod_api::Mods = vec![ModEntry::new(
            "rearrange",
            Box::new(Rearrange(Arc::clone(&seen))),
        )]
        .into();
        with_mods(mods, || {
            with_game_role_client(
                crate::prepared_test_root::prepared_root(&[]),
                ExecutionRole::Client,
                |game| {
                    game.with_here(|game, lp| {
                        add_bars(game);
                        assert_eq!(
                            backgrounds(&game.boss_bar_draws(lp, w, h)),
                            [
                                ("boss_bar/pink_background".to_owned(), left, 12),
                                (
                                    "boss_bar/red_background".to_owned(),
                                    left + 10,
                                    12 + 30 + 19
                                ),
                            ]
                        );
                        assert_eq!(
                            *seen.lock().unwrap(),
                            [
                                (1, BossBarColor::Pink, left, 12, 19),
                                (2, BossBarColor::Blue, left, 42, 19),
                                (3, BossBarColor::Red, left, 61, 19),
                            ]
                        );
                    });
                },
            );
        });
    }
}
