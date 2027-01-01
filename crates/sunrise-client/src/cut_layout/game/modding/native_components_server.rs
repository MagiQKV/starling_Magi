#![cfg(any(test, feature = "parity-fixtures"))]

#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod item_resource_property_tests {
    use crate::game::native_components::item_resource_property_tests::engine;
    use crate::game::native_components::item_resource_property_tests::*;
    use serde_json::Value;
    use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1;
    use sunrise_gameplay_common::game::tables::GameItems;

    pub(crate) fn run_effective_resource_properties_match_vanilla() {
        let inputs = std::env::var("SUNRISE_ITEM_PROPERTIES_CASES")
            .map(|path| std::fs::read_to_string(path).unwrap())
            .unwrap_or_else(|_| {
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../tests/fixtures/item_resource_properties.jsonl"
                ))
                .into()
            });
        let expected = std::env::var("SUNRISE_ITEM_PROPERTIES_EXPECTED")
            .map(|path| std::fs::read_to_string(path).unwrap())
            .unwrap_or_else(|_| {
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../tests/fixtures/item_resource_properties_expected.jsonl"
                ))
                .into()
            });
        let rows = |text: &str| {
            text.lines()
                .filter(|line| !line.trim().is_empty()) // java-string: test NDJSON fixture, not vanilla text
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let (inputs, expected) = (rows(&inputs), rows(&expected));
        assert!(inputs.len() >= 41);
        assert_eq!(inputs.len(), expected.len());
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                // Authoritative tag reads are available only while a world is owned.
                game.server
                    .session
                    .0
                    .set_lock(sunrise_sim::save::SessionLock::acquire(&lp.lv.save.0.root).unwrap());
                for (input, expected) in inputs.iter().zip(&expected) {
                    assert_eq!(input["name"], expected["name"]);
                    let support::Outcome {
                        item,
                        material,
                        values,
                    } = support::evaluate(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        input,
                    );
                    assert_eq!(&values, expected, "{}", input["name"]);
                    let stack = engine(&item, 1);
                    let definitions = &game.items().enchantments;
                    let props = definitions.props(&stack.item);
                    let glint = props.and_then(|value| value.glint);
                    let rarity = sunrise_sim::stations::rarity(
                        &stack,
                        props.map_or("common", |value| value.rarity.as_str()),
                    )
                    .to_owned();
                    let repairable_by_definition = sunrise_sim::stations::is_valid_repair_item(
                        definitions,
                        game.items(),
                        &stack,
                        &engine(&material, 1),
                    );
                    assert_eq!(
                        game.use_duration(lp, &stack),
                        expected["use_duration"].as_i64().unwrap() as i32
                    );
                    assert_eq!(
                        sunrise_sim::stations::is_damageable(game.items(), &stack),
                        item.damageable(&sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        })
                    );
                    assert_eq!(
                        stack.has_foil(glint),
                        item.foil(&sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                    );
                    assert_eq!(
                        rarity,
                        item.rarity(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .as_str()
                    );
                    assert_eq!(
                        repairable_by_definition,
                        item.repairable(
                            &sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &material
                        )
                    );
                }
                game.server.session.0.clear_lock();
            });
        });
    }
}
