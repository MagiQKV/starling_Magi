//! `BlockStates::block_class`: vanilla's class of a block, subclasses included, not a tag.
use mod_api::BlockClass::{
    self, Bonemealable, Entity, Fallable, Fence, IronBars, Slab, StainedGlassPane, Stair, TrapDoor,
    Wall,
};
use sunrise_gameplay_common::game::native_block_tables::BlockTables;

const ALL: [BlockClass; 10] = [
    Stair,
    Entity,
    IronBars,
    StainedGlassPane,
    TrapDoor,
    Bonemealable,
    Slab,
    Wall,
    Fence,
    Fallable,
];

#[test]
#[ignore = "daily"]
fn a_block_is_of_the_vanilla_classes_its_chain_names() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_block_class_tests::a_block_is_of_the_vanilla_classes_its_chain_names",
        || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                let tables = BlockTables::of(game);
                let registry = &game.pack.assets.registry;
                // Each block's classes, as Java's instanceof gives them: the classes it is, no others.
                for (block, classes) in [
                    ("minecraft:oak_stairs", &[Stair][..]),
                    // WeatheringCopperStairBlock extends StairBlock.
                    ("minecraft:waxed_cut_copper_stairs", &[Stair][..]),
                    ("minecraft:exposed_cut_copper_stairs", &[Stair][..]),
                    ("minecraft:iron_bars", &[IronBars][..]),
                    ("minecraft:glass_pane", &[IronBars][..]),
                    (
                        "minecraft:red_stained_glass_pane",
                        &[IronBars, StainedGlassPane][..],
                    ),
                    ("minecraft:oak_trapdoor", &[TrapDoor][..]),
                    ("minecraft:waxed_copper_trapdoor", &[TrapDoor][..]),
                    ("minecraft:chest", &[Entity][..]),
                    ("minecraft:furnace", &[Entity][..]),
                    // BonemealableBlock: the blocks that take bone meal, a valid target here or not.
                    ("minecraft:wheat", &[Bonemealable][..]),
                    ("minecraft:oak_sapling", &[Bonemealable][..]),
                    ("minecraft:grass_block", &[Bonemealable][..]),
                    ("minecraft:rooted_dirt", &[Bonemealable][..]),
                    ("minecraft:oak_slab", &[Slab][..]),
                    // WeatheringCopperSlabBlock extends SlabBlock.
                    ("minecraft:cut_copper_slab", &[Slab][..]),
                    ("minecraft:cobblestone_wall", &[Wall][..]),
                    ("minecraft:oak_fence", &[Fence][..]),
                    ("minecraft:nether_brick_fence", &[Fence][..]),
                    // FenceGateBlock is not a FenceBlock.
                    ("minecraft:oak_fence_gate", &[][..]),
                    // Fallable: FallingBlock and its subclasses, BrushableBlock, and the speleothems.
                    ("minecraft:sand", &[Fallable][..]),
                    ("minecraft:gravel", &[Fallable][..]),
                    ("minecraft:red_concrete_powder", &[Fallable][..]),
                    ("minecraft:anvil", &[Fallable][..]),
                    ("minecraft:dragon_egg", &[Fallable][..]),
                    // BrushableBlock is a BaseEntityBlock that implements Fallable.
                    ("minecraft:suspicious_sand", &[Entity, Fallable][..]),
                    ("minecraft:pointed_dripstone", &[Fallable][..]),
                    ("minecraft:sulfur_spike", &[Fallable][..]),
                    // Concrete does not fall; only its powder does.
                    ("minecraft:red_concrete", &[][..]),
                    ("minecraft:stone", &[][..]),
                    ("minecraft:oak_planks", &[][..]),
                ] {
                    let state = registry
                        .default_state(block)
                        .unwrap_or_else(|| panic!("missing default state for {block}"));
                    for class in ALL {
                        assert_eq!(
                            tables.block_state_class(state, class),
                            Ok(Some(classes.contains(&class))),
                            "{block} as {class:?}"
                        );
                    }
                }
                // A state no block has is unknown, not "not of the class".
                let unknown = sunrise_world::registry::BlockStateId(u32::MAX as _);
                assert_eq!(tables.block_state_class(unknown, Stair), Ok(None));
            });
        },
    );
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn is_fire_reads_the_fire_tag_and_rejects_a_bad_state() {
    use mod_api::{HostBlockStates, prelude::BlockStatesHost};
    use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_block_class_tests::is_fire_reads_the_fire_tag_and_rejects_a_bad_state",
        || {
            crate::cut_layout::game::native_item_places_test_support::with_client_game(|game| {
                game.with_here(|game, lp| {
                    assert!(game.native_tag_items().is_none());
                    let at = sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                    let fire = BlockStatesHost::block_state_id(&at, "minecraft:fire").unwrap();
                    let soul = BlockStatesHost::block_state_id(&at, "minecraft:soul_fire").unwrap();
                    let stone = BlockStatesHost::block_state_id(&at, "minecraft:stone").unwrap();
                    let invalid =
                        mod_api::__private::block_state_from_ordinal(fire.block(), u16::MAX);
                    let facts = at.block_states();
                    assert_eq!(facts.is_fire(fire), None);
                    assert_eq!(facts.is_fire(soul), None);
                    assert_eq!(facts.is_fire(stone), None);
                    assert_eq!(facts.is_fire(invalid), None);
                });
            });
            crate::cut_layout::game::native_item_places_test_support::with_game(|game| {
                game.with_turn(|game, lp| {
                    let dir = std::env::temp_dir().join(format!(
                        "sunrise-block-state-is-fire-{}",
                        std::process::id()
                    ));
                    game.server
                        .session
                        .0
                        .set_lock(sunrise_sim::save::SessionLock::acquire(&dir).unwrap());
                    assert!(game.native_tag_items().is_some());
                    let at = sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                    let fire = BlockStatesHost::block_state_id(&at, "minecraft:fire").unwrap();
                    let soul = BlockStatesHost::block_state_id(&at, "minecraft:soul_fire").unwrap();
                    let stone = BlockStatesHost::block_state_id(&at, "minecraft:stone").unwrap();
                    let facts = at.block_states();
                    assert_eq!(facts.is_fire(fire), Some(true));
                    assert_eq!(facts.is_fire(soul), Some(true));
                    assert_eq!(facts.is_fire(stone), Some(false));
                    let invalid =
                        mod_api::__private::block_state_from_ordinal(fire.block(), u16::MAX);
                    assert_eq!(facts.is_fire(invalid), None);
                    game.server.session.0.clear_lock();
                    let _ = std::fs::remove_dir_all(dir);
                });
            });
        },
    );
}
