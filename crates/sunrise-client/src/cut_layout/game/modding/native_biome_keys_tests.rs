#![cfg(feature = "client")]
#![cfg(test)]
use mod_api::{BiomeKey, BiomeKeyError, DataMap, DataMapError, Tag};

struct VillagerTypes;
impl DataMap for VillagerTypes {
    type Entry = BiomeKey;
    type Value = Tag;
    fn id(&self) -> &str {
        "neoforge:villager_types"
    }
    fn decode(&self, value: &Tag) -> Option<Tag> {
        Some(value.clone())
    }
}

#[test]
#[ignore = "daily"]
fn biome_key_world_install_reload_and_unavailable_sides() {
    mod_platform::testing::with_mods(Default::default(), || {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
            let root = tempfile::tempdir().unwrap();
            game.server.session.install_fixture_root(root.path());
            game.options.dedicated = Some(Vec::new());

            let plains = BiomeKey::parse("minecraft:plains").unwrap();
            let desert = BiomeKey::parse("minecraft:desert").unwrap();
            let marsh = BiomeKey::parse("test:marsh").unwrap();
            let unknown = BiomeKey::parse("test:nope").unwrap();
            game.common.world_biomes = Some(std::sync::Arc::new(
                game.common
                    .res
                    .biomes()
                    .with_packs([("test:marsh", &serde_json::json!({}))])
                    .unwrap(),
            ));

            assert_eq!(
                game.biome("minecraft:plains"),
                Err(BiomeKeyError::Unavailable)
            );
            assert_eq!(plains.view(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }), Err(BiomeKeyError::Unavailable));
            assert_eq!(
                plains.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &VillagerTypes),
                Err(DataMapError::Unavailable)
            );

            let pack = root.path().join("datapacks/biomes");
            let file = pack.join("data/neoforge/data_maps/worldgen/biome/villager_types.json");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"Biome fixture"}}"#,
            )
            .unwrap();
            let definition = pack.join("data/test/worldgen/biome/marsh.json");
            std::fs::create_dir_all(definition.parent().unwrap()).unwrap();
            let plains_file = game
                .common
                .res
                .biomes()
                .builtin_file("minecraft:plains")
                .unwrap();
            std::fs::write(definition, plains_file.to_string()).unwrap();
            std::fs::write(
                root.path().join("datapacks.json"),
                r#"{"enabled":["file/biomes"],"disabled":[]}"#,
            )
            .unwrap();

            let foreign_keys = mod_api::__private::BiomeKeys::new(u64::MAX, [plains.clone()]);
            let foreign_view = foreign_keys.view("minecraft:plains").unwrap();

            for (index, value) in ["minecraft:plains", "minecraft:savanna"]
                .into_iter()
                .enumerate()
            {
                std::fs::write(
                    &file,
                    format!(
                        r#"{{"replace":true,"values":{{"test:marsh":{{"villager_type":"{value}"}}}}}}"#
                    ),
                )
                .unwrap();
                let packs = game.reload_datapacks(lp, false, &[]).unwrap();
                let resources = game.options.resources.clone();
                game.server.world_tables.0 = game
                    .stage_world_tables(lp, &packs, index > 0, &resources)
                    .unwrap()
                    .tables;

                let view = game.biome("minecraft:plains").unwrap();
                assert_eq!(view.id(), "minecraft:plains");
                assert_eq!(view.key(), &plains);
                assert!(view.is(&plains));
                assert_eq!(plains.view(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }), Ok(view));
                assert_eq!(game.biome("test:nope"), Err(BiomeKeyError::UnknownBiome));
                assert_eq!(
                    game.biome("Bad Name"),
                    Err(BiomeKeyError::InvalidIdentifier)
                );
                assert_eq!(unknown.view(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }), Err(BiomeKeyError::UnknownBiome));

                let expected = Ok(Some(Tag::Compound(sunrise_core::nbt::Compound::from([(
                    "villager_type".into(),
                    Tag::String(value.into()),
                )]))));
                let marsh_view = game.biome("test:marsh").unwrap();
                assert_eq!(marsh_view.key(), &marsh);
                assert_eq!(marsh_view.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &VillagerTypes), expected);
                assert_eq!(marsh.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &VillagerTypes), expected);
                let reload: &dyn mod_api::ReloadContext = &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                assert_eq!(reload.biome_key_id(&marsh), Ok("test:marsh"));
                assert_eq!(reload.data_map(&marsh, &VillagerTypes), expected);
                assert_eq!(desert.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &VillagerTypes), Ok(None));
                assert_eq!(
                    unknown.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &VillagerTypes),
                    Err(DataMapError::InvalidKey)
                );
                assert_eq!(
                    game.biome_view_id(foreign_view),
                    Err(BiomeKeyError::WrongGeneration)
                );
                assert_eq!(
                    foreign_view.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &VillagerTypes),
                    Err(DataMapError::InvalidKey)
                );
            }

            super::native_entity_refs::tests::with_client_game(|game| {
                assert_eq!(
                    game.biome("minecraft:plains"),
                    Err(BiomeKeyError::Unavailable)
                );
                game.with_here(|game, lp| {
                assert_eq!(plains.view(&sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp }), Err(BiomeKeyError::Unavailable));
                assert_eq!(
                    plains.data(&sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp }, &VillagerTypes),
                    Err(DataMapError::Unavailable)
                );

                // Once the client receives its synchronized biome registry and synced data maps,
                // typed BiomeKey, BiomeView and ReloadContext::data_map reads resolve the same
                // synced rows while keeping unknown and stale-generation checks.
                game.init_remote_for_replay(lp).unwrap();
                let synced_value = Tag::Compound(sunrise_core::nbt::Compound::from([(
                    "villager_type".into(),
                    Tag::String("minecraft:savanna".into()),
                )]));
                let payload = sunrise_sim::data_map_net::encode_sync_payload(
                    "minecraft:worldgen/biome",
                    &[(
                        "neoforge:villager_types".to_owned(),
                        vec![("test:marsh".to_owned(), synced_value.clone())],
                    )],
                )
                .unwrap();
                {
                    let remote = game.client.remote.as_mut().unwrap();
                    remote.biome_keys =
                        Some(std::sync::Arc::new(mod_api::__private::BiomeKeys::new(
                            sunrise_gameplay_common::game::world_entry::next_biome_keys_session(),
                            [plains.clone(), marsh.clone()],
                        )));
                }
                game.apply_packet(lp, sunrise_protocol::packets::play::Clientbound::CustomPayload(
                    sunrise_protocol::packets::configuration::CustomPayload {
                        channel: sunrise_sim::data_map_net::SYNC_CHANNEL.into(),
                        data: payload,
                    },
                ))
                .unwrap();

                let client_marsh = game.biome("test:marsh").unwrap();
                assert_eq!(client_marsh.key(), &marsh);
                let at = sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp };
                assert_eq!(
                    client_marsh.data(&at, &VillagerTypes),
                    Ok(Some(synced_value.clone()))
                );
                assert_eq!(
                    marsh.data(&at, &VillagerTypes),
                    Ok(Some(synced_value.clone()))
                );
                let reload: &dyn mod_api::ReloadContext = &at;
                assert_eq!(reload.biome_key_id(&marsh), Ok("test:marsh"));
                assert_eq!(
                    reload.data_map(&marsh, &VillagerTypes),
                    Ok(Some(synced_value))
                );
                assert_eq!(plains.data(&at, &VillagerTypes), Ok(None));
                assert_eq!(
                    unknown.data(&at, &VillagerTypes),
                    Err(DataMapError::InvalidKey)
                );
                assert_eq!(
                    foreign_view.data(&at, &VillagerTypes),
                    Err(DataMapError::InvalidKey)
                );
                });
            });

            game.server.world_tables.0 = None;
            assert_eq!(
                game.biome("minecraft:plains"),
                Err(BiomeKeyError::Unavailable)
            );
            assert_eq!(
                plains.data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }, &VillagerTypes),
                Err(DataMapError::Unavailable)
            );
        });
        });
    });
}

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;
