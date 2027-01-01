use sunrise_gameplay_common::game::remote::hand_operated;

/// Every cauldron is hand-operated like doors and levers; an iron door (`BlockSetType.canOpenByHand` false) and water are not.
#[test]
#[ignore = "daily"]
fn every_cauldron_counts_as_hand_operated() {
    let root = crate::prepared_test_root::prepared_root(&[&["block-behaviours.json"]]);
    let registry = sunrise_world::level::data::load_registry(&root).unwrap();
    let behaviours = sunrise_world::level::Behaviours::load(&registry, &root).unwrap();
    let operated = |name: &str| hand_operated(&behaviours, registry.default_state(name).unwrap());
    for name in [
        "minecraft:cauldron",
        "minecraft:water_cauldron",
        "minecraft:lava_cauldron",
        "minecraft:powder_snow_cauldron",
        "minecraft:oak_door",
        "minecraft:lever",
    ] {
        assert!(operated(name), "{name}");
    }
    for name in [
        "minecraft:iron_door",
        "minecraft:iron_trapdoor",
        "minecraft:water",
    ] {
        assert!(!operated(name), "{name}");
    }
}
