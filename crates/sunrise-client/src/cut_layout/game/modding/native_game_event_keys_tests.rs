#![cfg(feature = "client")]
#![cfg(test)]
use mod_api::{DataMap, DataMapError, Tag};
struct Frequencies;
impl DataMap for Frequencies {
    type Entry = mod_api::GameEventKey;
    type Value = Tag;
    fn id(&self) -> &str {
        "neoforge:vibration_frequencies"
    }
    fn decode(&self, value: &Tag) -> Option<Tag> {
        Some(value.clone())
    }
}
#[test]
#[ignore = "daily"]
fn game_event_key_registry_data_reload_and_unavailable_sides() {
    mod_platform::testing::with_mods(Default::default(), || {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
            let root = tempfile::tempdir().unwrap();
            game.server.session.install_fixture_root(root.path());
            game.options.dedicated = Some(Vec::new());
            let step = game.game_event_key("minecraft:step").unwrap();
            assert_eq!(step.id(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }).as_deref(), Ok("minecraft:step"));
            assert_eq!(game.game_event_key("test:nope"), None);
            assert_eq!(
                step.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &Frequencies),
                Err(DataMapError::Unavailable)
            );
            let pack = root.path().join("datapacks/events");
            let file = pack.join("data/neoforge/data_maps/game_event/vibration_frequencies.json");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"Game event fixture"}}"#,
            )
            .unwrap();
            std::fs::write(
                root.path().join("datapacks.json"),
                r#"{"enabled":["file/events"],"disabled":[]}"#,
            )
            .unwrap();
            for frequency in [7, 12] {
                std::fs::write(&file, format!(r#"{{"replace":true,"values":{{"minecraft:step":{{"frequency":{frequency}}}}}}}"#)).unwrap();
                let packs = game.reload_datapacks(lp, false, &[]).unwrap();
                let resources = game.options.resources.clone();
                game.server.world_tables.0 = game
                    .stage_world_tables(lp, &packs, frequency == 12, &resources)
                    .unwrap()
                    .tables;
                assert_eq!(game.game_event_key("minecraft:step"), Some(step));
                assert_eq!(
                    step.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &Frequencies),
                    Ok(Some(Tag::Compound(sunrise_core::nbt::Compound::from([(
                        "frequency".into(),
                        Tag::Int(frequency)
                    )]))))
                );
                assert_eq!(
                    game.game_event_key("minecraft:swim")
                        .unwrap()
                        .data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &Frequencies),
                    Ok(None)
                );
            }
            game.server.world_tables.0 = None;
            assert_eq!(
                step.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &Frequencies),
                Err(DataMapError::Unavailable)
            );
        });
        });
        super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let step = game.game_event_key("minecraft:step").unwrap();
                assert_eq!(
                    step.data(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        &Frequencies
                    ),
                    Err(DataMapError::Unavailable)
                );
            });
        });
    });
}
