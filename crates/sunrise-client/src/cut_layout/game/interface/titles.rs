#![cfg(test)]
#[cfg(test)]
pub(crate) mod tests {

    use mod_api::{ClientHost, Text, TextFormError};

    /// What the action bar holds: its plain line, ticks left and whether its colour cycles.
    fn shown(game: &sunrise_client_gameplay::game::ClientGame<'_>) -> Option<(String, i32, bool)> {
        let titles = &game.client.titles;
        let line = titles.overlay.as_ref()?.plain();
        Some((line, titles.overlay_time, titles.overlay_animated))
    }

    /// What the title slot holds: its plain title and subtitle, ticks left and fade times.
    fn title_shown(
        game: &sunrise_client_gameplay::game::ClientGame<'_>,
    ) -> (Option<String>, Option<String>, i32, (i32, i32, i32)) {
        let titles = &game.client.titles;
        (
            titles.title.as_ref().map(|title| title.plain()),
            titles.subtitle.as_ref().map(|subtitle| subtitle.plain()),
            titles.time,
            (titles.fade_in, titles.stay, titles.fade_out),
        )
    }

    #[test]
    #[ignore = "daily"]
    fn a_mods_overlay_line_replaces_the_action_bar_and_restarts_its_timer() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::client_side::titles::tests::a_mods_overlay_line_replaces_the_action_bar_and_restarts_its_timer",
            || {
                crate::game::native_entity_refs::tests::with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let chat = game.client.chat_ui.chat.recent_lines(usize::MAX);
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(
                            host.set_overlay_message(Text::literal("Now Playing"), true),
                            Ok(())
                        );
                        assert_eq!(shown(game), Some(("Now Playing".into(), 60, true)));
                        for _ in 0..25 {
                            game.client.titles.tick();
                        }
                        assert_eq!(shown(game), Some(("Now Playing".into(), 35, true)));

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(
                            host.set_overlay_message(Text::literal("Saved"), false),
                            Ok(())
                        );
                        assert_eq!(shown(game), Some(("Saved".into(), 60, false)));
                        game.client.titles.tick();

                        let mut refused = Text::literal("lost");
                        refused.metadata = sunrise_core::nbt::Tag::Int(7);
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(
                            host.set_overlay_message(refused, true),
                            Err(TextFormError::Malformed)
                        );
                        assert_eq!(shown(game), Some(("Saved".into(), 59, false)));

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_overlay_message(Text::literal(""), false), Ok(()));
                        assert_eq!(shown(game), Some((String::new(), 60, false)));
                        assert_eq!(game.client.chat_ui.chat.recent_lines(usize::MAX), chat);
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_mods_title_replaces_the_title_and_restarts_its_timer() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::client_side::titles::tests::a_mods_title_replaces_the_title_and_restarts_its_timer",
            || {
                crate::game::native_entity_refs::tests::with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let chat = game.client.chat_ui.chat.recent_lines(usize::MAX);
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_title(Text::literal("Low")), Ok(()));
                        assert_eq!(
                            title_shown(game),
                            (Some("Low".into()), None, 100, (10, 70, 20))
                        );
                        for _ in 0..25 {
                            game.client.titles.tick();
                        }
                        assert_eq!(
                            title_shown(game),
                            (Some("Low".into()), None, 75, (10, 70, 20))
                        );

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_title(Text::literal("Lower")), Ok(()));
                        assert_eq!(
                            title_shown(game),
                            (Some("Lower".into()), None, 100, (10, 70, 20))
                        );

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_title(Text::literal("")), Ok(()));
                        assert_eq!(
                            title_shown(game),
                            (Some(String::new()), None, 100, (10, 70, 20))
                        );
                        assert_eq!(game.client.chat_ui.chat.recent_lines(usize::MAX), chat);
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_mods_subtitle_does_not_restart_the_title_timer() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::client_side::titles::tests::a_mods_subtitle_does_not_restart_the_title_timer",
            || {
                crate::game::native_entity_refs::tests::with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_title(Text::literal("Low")), Ok(()));
                        for _ in 0..25 {
                            game.client.titles.tick();
                        }
                        assert_eq!(
                            title_shown(game),
                            (Some("Low".into()), None, 75, (10, 70, 20))
                        );

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_subtitle(Text::literal("Repair it")), Ok(()));
                        assert_eq!(
                            title_shown(game),
                            (
                                Some("Low".into()),
                                Some("Repair it".into()),
                                75,
                                (10, 70, 20)
                            )
                        );

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        host.clear_titles();
                        assert_eq!(title_shown(game), (None, None, 0, (10, 70, 20)));
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_subtitle(Text::literal("Alone")), Ok(()));
                        assert_eq!(
                            title_shown(game),
                            (None, Some("Alone".into()), 0, (10, 70, 20))
                        );
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_mods_title_times_apply_to_the_showing_and_next_titles() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::client_side::titles::tests::a_mods_title_times_apply_to_the_showing_and_next_titles",
            || {
                crate::game::native_entity_refs::tests::with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_title(Text::literal("Low")), Ok(()));
                        assert_eq!(
                            title_shown(game),
                            (Some("Low".into()), None, 100, (10, 70, 20))
                        );

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        host.set_title_times(5, 50, 5);
                        assert_eq!(
                            title_shown(game),
                            (Some("Low".into()), None, 60, (5, 50, 5))
                        );

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        host.set_title_times(-1, 40, -1);
                        assert_eq!(
                            title_shown(game),
                            (Some("Low".into()), None, 50, (5, 40, 5))
                        );

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_title(Text::literal("Lower")), Ok(()));
                        assert_eq!(
                            title_shown(game),
                            (Some("Lower".into()), None, 50, (5, 40, 5))
                        );
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn clear_titles_removes_the_title_and_subtitle_at_once() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::client_side::titles::tests::clear_titles_removes_the_title_and_subtitle_at_once",
            || {
                crate::game::native_entity_refs::tests::with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_title(Text::literal("Low")), Ok(()));
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_subtitle(Text::literal("Repair it")), Ok(()));
                        assert_eq!(
                            title_shown(game),
                            (
                                Some("Low".into()),
                                Some("Repair it".into()),
                                100,
                                (10, 70, 20)
                            )
                        );

                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        host.clear_titles();
                        assert_eq!(title_shown(game), (None, None, 0, (10, 70, 20)));
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn refused_title_text_keeps_the_previous_title_and_subtitle() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::client_side::titles::tests::refused_title_text_keeps_the_previous_title_and_subtitle",
            || {
                crate::game::native_entity_refs::tests::with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_title(Text::literal("Low")), Ok(()));
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_subtitle(Text::literal("Repair it")), Ok(()));
                        assert_eq!(
                            title_shown(game),
                            (
                                Some("Low".into()),
                                Some("Repair it".into()),
                                100,
                                (10, 70, 20)
                            )
                        );

                        let mut refused = Text::literal("lost");
                        refused.metadata = sunrise_core::nbt::Tag::Int(7);
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_title(refused), Err(TextFormError::Malformed));
                        assert_eq!(
                            title_shown(game),
                            (
                                Some("Low".into()),
                                Some("Repair it".into()),
                                100,
                                (10, 70, 20)
                            )
                        );

                        let mut refused = Text::literal("lost");
                        refused.metadata = sunrise_core::nbt::Tag::Int(7);
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(host.set_subtitle(refused), Err(TextFormError::Malformed));
                        assert_eq!(
                            title_shown(game),
                            (
                                Some("Low".into()),
                                Some("Repair it".into()),
                                100,
                                (10, 70, 20)
                            )
                        );
                    });
                });
            },
        );
    }

    #[test]
    fn unavailable_host_refuses_titles_and_ignores_times_and_clear() {
        let mut host =
            sunrise_gameplay_common::game::entity_sections::LiveSectionHost::new(None, true);
        let host: &mut dyn ClientHost = &mut host;
        assert_eq!(
            host.set_title(Text::literal("Hi")),
            Err(TextFormError::Unavailable)
        );
        assert_eq!(
            host.set_subtitle(Text::literal("Sub")),
            Err(TextFormError::Unavailable)
        );
        host.set_title_times(5, 10, 5);
        host.clear_titles();
    }
}
