#![cfg(test)]
#[cfg(test)]
pub(crate) mod tests {
    #[test]
    #[ignore = "daily"]
    fn resident_display_metadata_matches_the_loaded_fields() {
        use sunrise_gameplay::game::server_side::lan_particles::tests::test_hub;
        use sunrise_protocol::{
            entity_data::{Value, serializer},
            item::Stack,
        };

        fn resident_target_id(
            game: &sunrise_gameplay::game::ServerGame<'_>,
            lp: &sunrise_gameplay::game::server_side::ServerTurn,
            target: sunrise_gameplay_common::game::commands_common::Target,
        ) -> Option<u32> {
            use sunrise_gameplay_common::game::side_ops::world::SideOps as _;
            sunrise_gameplay::game::server_side::ServerState::side_resident_target_id(
                lp, game, target,
            )
        }

        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            let stairs = game
                .block_state_id("minecraft:oak_stairs[facing=east]")
                .unwrap();
            let glass = game.block_state_id("minecraft:glass").unwrap();
            let diamond = game.item_number("minecraft:diamond").unwrap() as i32;
            let apple = game.item_number("minecraft:apple").unwrap() as i32;
            let cases = [
                (
                    "minecraft:text_display",
                    r#"{text:{text:"Shop",color:"gold"},billboard:"center",line_width:120}"#,
                    (24_u8, serializer::INT, Value::Int(120)),
                    r#"{text:{text:"Sold out",bold:1b},billboard:"center",background:0}"#,
                    (25_u8, serializer::INT, Value::Int(0)),
                ),
                (
                    "minecraft:block_display",
                    r#"{block_state:{id:"minecraft:oak_stairs",properties:{facing:"east"}}}"#,
                    (23_u8, serializer::BLOCK_STATE, Value::Id(stairs.0 as i32)),
                    r#"{block_state:{id:"minecraft:glass"},brightness:{sky:15,block:3}}"#,
                    (23_u8, serializer::BLOCK_STATE, Value::Id(glass.0 as i32)),
                ),
                (
                    "minecraft:item_display",
                    r#"{item:{id:"minecraft:diamond",count:3},item_display:"gui"}"#,
                    (
                        23_u8,
                        serializer::ITEM_STACK,
                        Value::Item(Some(Stack::new(diamond, 3))),
                    ),
                    r#"{item:{id:"minecraft:apple",count:1},item_display:"head",glow_color_override:255}"#,
                    (
                        23_u8,
                        serializer::ITEM_STACK,
                        Value::Item(Some(Stack::new(apple, 1))),
                    ),
                ),
            ];
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let (hub, _, _) = test_hub("DisplayMetadata", Vec::new(), None);
                game.install_test_hub(lp, hub);
                for (kind, first, first_meta, second, second_meta) in cases {
                    for (nbt, (index, serializer_id, value)) in [
                        (first, &first_meta),
                        (second, &second_meta),
                        (first, &first_meta),
                    ] {
                        let target = game
                            .summon_with_nbt(lp, kind, [0.5, 64.0, 0.5], nbt)
                            .unwrap()
                            .unwrap();
                        let id = resident_target_id(game, lp, target).unwrap();
                        // Each new viewer gets the live fields, even when pairing is repeated.
                        for _ in 0..2 {
                            let row = sunrise_sim::lan::track::TrackKey::Entity(
                                sunrise_sim::lan::track::TrackTag { id },
                            );
                            let mut meta = Vec::new();
                            game.with_lan_live(lp, |live, keys| {
                                assert!(keys.contains(&row));
                                sunrise_sim::lan::entity::TrackSource::non_default(
                                    live, row, &mut meta,
                                );
                            })
                            .unwrap();
                            assert!(
                                meta.iter().any(|e| {
                                    e.index == *index
                                        && e.serializer == *serializer_id
                                        && e.value == *value
                                }),
                                "{kind}: {nbt}"
                            );
                        }
                    }
                }
            });
        });
    }
}
