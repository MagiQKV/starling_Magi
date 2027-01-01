#[test]
#[ignore = "daily"]
fn client_host_reads_playing_and_key_mappings() {
    use super::super::native_entity_refs::tests::with_client_game;
    use mod_api::prelude::ClientInputClientHost;
    use mod_api::{MappingError, Text};
    use sunrise_gameplay_common::game::Screen;
    use winit::keyboard::KeyCode;

    with_client_game(|game| {
        game.with_here(|game, lp| {
            game.client.screen = Screen::Playing;
            assert!(mod_api::prelude::ClientInputClientHost::playing(
                &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
            ));
            game.client.screen = Screen::Chat;
            assert!(!mod_api::prelude::ClientInputClientHost::playing(
                &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
            ));

            // Vanilla's default bindings: forward is W, attack the left mouse button.
            let forward = ClientInputClientHost::vanilla_key_mapping(
                &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.forward",
            )
            .unwrap();
            assert_eq!(
                forward.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Ok(false)
            );
            assert_eq!(
                forward.translated_key_message(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp }
                ),
                Ok(Text::literal("W"))
            );
            game.insert_device_key(KeyCode::KeyW);
            assert_eq!(
                forward.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Ok(true)
            );
            let attack = ClientInputClientHost::vanilla_key_mapping(
                &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.attack",
            )
            .unwrap();
            assert_eq!(
                attack.translated_key_message(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp }
                ),
                Ok(Text::translate("key.mouse.left", Vec::new()))
            );
            assert_eq!(
                ClientInputClientHost::vanilla_key_mapping(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    "key.mymod.boost"
                ),
                Err(MappingError::Unknown {
                    key: "key.mymod.boost".into(),
                }),
            );
        });
    });
}
