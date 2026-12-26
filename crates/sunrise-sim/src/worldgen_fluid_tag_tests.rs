//! World generation's fluid tags name a mod's registered world fluid.
use crate::assets::Assets;
use sunrise_core::prepared_test_support::WORLDGEN_INPUTS;
use sunrise_world::{
    fluid::{ModFluidRules, ModFluidType, register_mod_fluid},
    worldgen::{generator::GeneratorData, overrides::WorldgenOverrides},
};

/// The mod's world fluid is registered (as `register_world_fluids` does when a content root is
/// built, before the block registry is read), then the real worldgen bundle loads with pack
/// fluid tags naming it. Registering writes the process-wide fluid table, so this runs in a
/// process of its own.
#[test]
#[ignore = "daily"]
fn a_registered_mod_world_fluid_resolves_in_the_worldgen_fluid_tags_a_world_loads() {
    if !crate::fresh_process::in_fresh_test_process(
        "worldgen_fluid_tag_tests::a_registered_mod_world_fluid_resolves_in_the_worldgen_fluid_tags_a_world_loads",
    ) {
        return;
    }
    register_mod_fluid(ModFluidType {
        id: "mymod:creosote".into(),
        flowing_id: "mymod:flowing_creosote".into(),
        block_id: "mymod:creosote".into(),
        bucket: None,
        rules: ModFluidRules {
            tick_delay: 5,
            drop_off: 1,
            slope_find_distance: 4,
            converts_to_source: false,
        },
    })
    .unwrap();
    let mut overrides = WorldgenOverrides::default();
    for (tag, json) in [
        (
            "c:creosote",
            r#"{"values":["mymod:creosote","mymod:flowing_creosote"]}"#,
        ),
        (
            "minecraft:water",
            r#"{"values":["mymod:creosote","mymod:flowing_creosote"]}"#,
        ),
        // The control: the loader saw the pack tags and refuses a fluid nobody registered.
        ("c:unregistered", r#"{"values":["mymod:unregistered"]}"#),
    ] {
        overrides.add_tag("fluid_tags", tag, "pack", json.to_owned());
    }

    let root = crate::prepared_test_root::prepared_root(&[WORLDGEN_INPUTS]);
    let assets = Assets::load(&root).unwrap();
    let data =
        GeneratorData::load_with(&root.join("worldgen"), assets.registry, &overrides).unwrap();

    let fluid_tag_warnings: Vec<_> = data
        .warnings()
        .iter()
        .filter(|warning| warning.starts_with("fluid_tags:"))
        .collect();
    assert_eq!(
        fluid_tag_warnings,
        [
            r#"fluid_tags: tag c:unregistered names what is missing: TagEntry { id: "mymod:unregistered", tag: false, required: true } (pack)"#
        ]
    );
}
