//! A mod container's loot table and seed (`RandomizableContainer.setLootTable`,
//! `unpackLootTable`, `LootTable.fill`), rolled by its first access. The fixture installs the
//! process's block-entity type table, so each test runs in a fresh process.
use super::quiet_write_tests::{KEY, POS, SLOTS, with_crate};
use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::{ServerGame, commands::data::DataRef};
use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;

const TABLE: &str = "minecraft:chests/simple_dungeon";

/// Vanilla 26.3's `LootTable.fill` of `TABLE` with seed 42 into an empty 27-slot container:
/// the non-empty slots `VanillaLootFillOracle` prints from the server jar
/// (`mods/sunrise/src/test/java/dev/sunriselab/parity/VanillaLootFillOracle.java`, arguments
/// `out.txt minecraft:chests/simple_dungeon 42`).
const VANILLA_42: &[(usize, &str, u32)] = &[
    (2, "minecraft:leather", 1),
    (3, "minecraft:gunpowder", 1),
    (6, "minecraft:string", 1),
    (7, "minecraft:leather", 1),
    (8, "minecraft:leather", 1),
    (9, "minecraft:gunpowder", 1),
    (10, "minecraft:rotten_flesh", 2),
    (11, "minecraft:coal", 2),
    (12, "minecraft:gunpowder", 1),
    (13, "minecraft:coal", 2),
    (14, "minecraft:leather", 1),
    (15, "minecraft:wheat", 1),
    (16, "minecraft:leather", 2),
    (19, "minecraft:string", 3),
    (22, "minecraft:name_tag", 1),
    (24, "minecraft:wheat", 1),
    (25, "minecraft:wheat", 1),
    (26, "minecraft:rotten_flesh", 1),
];

/// The same fill into the 27 slots with a stone already in slots 0 and 13: the same oracle
/// with those two stacks set before `getAvailableSlots`, which lists and shuffles only the
/// empty slots.
const VANILLA_42_AROUND_STONE: &[(usize, &str, u32)] = &[
    (0, "minecraft:stone", 1),
    (1, "minecraft:leather", 1),
    (2, "minecraft:name_tag", 1),
    (5, "minecraft:coal", 1),
    (6, "minecraft:rotten_flesh", 1),
    (7, "minecraft:wheat", 1),
    (8, "minecraft:gunpowder", 2),
    (11, "minecraft:leather", 1),
    (12, "minecraft:wheat", 1),
    (13, "minecraft:stone", 1),
    (15, "minecraft:string", 2),
    (16, "minecraft:coal", 1),
    (17, "minecraft:rotten_flesh", 2),
    (18, "minecraft:leather", 2),
    (19, "minecraft:wheat", 1),
    (21, "minecraft:coal", 2),
    (22, "minecraft:string", 2),
    (23, "minecraft:leather", 1),
    (25, "minecraft:leather", 1),
    (26, "minecraft:gunpowder", 1),
];

fn expected(rows: &[(usize, &str, u32)]) -> Vec<Option<(String, u32)>> {
    let mut slots = vec![None; SLOTS];
    for (slot, item, count) in rows {
        slots[*slot] = Some(((*item).to_owned(), *count));
    }
    slots
}

fn summary(slots: &[Option<ItemStack>]) -> Vec<Option<(String, u32)>> {
    slots
        .iter()
        .map(|slot| slot.as_ref().map(|s| (s.item.to_string(), s.count)))
        .collect()
}

fn slots(
    _game: &ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<Option<(String, u32)>> {
    summary(lp.common.lv.world.block_entities[&KEY].slots())
}

fn saved(
    game: &mut ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> Tag {
    game.data_of(lp, &DataRef::Block(POS)).unwrap()
}

#[test]
#[ignore = "daily"]
fn a_mod_containers_loot_table_rolls_once_with_fills_placement() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_mod_containers_loot_table_rolls_once_with_fills_placement"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_CONTAINER_LOOT_TABLE_CHILD",
        &["loot"],
    ) {
        return;
    }
    loot_case();
}

/// The table and seed wait beside the container, saved as vanilla's keys; the first look
/// into it rolls them into its slots as vanilla's `LootTable.fill` does, and only once.
/// Setting the table again with its unqualified name or the same seed changes nothing.
fn loot_case() {
    with_crate(|game, handle| {
        game.with_turn(|game, lp| {
            let empty = vec![None; SLOTS];
            assert_eq!(
                handle.set_loot_table(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    TABLE,
                    42
                ),
                Ok(true)
            );
            assert_eq!(
                handle.set_loot_table(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    TABLE,
                    42
                ),
                Ok(false)
            );
            assert_eq!(
                handle.set_loot_table(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "chests/simple_dungeon",
                    42
                ),
                Ok(false),
                "the table it already waits with"
            );
            assert_eq!(
                handle.set_loot_table(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "Not An Id",
                    42
                ),
                Ok(false)
            );
            let saved_data = saved(game, lp);
            assert_eq!(
                saved_data.get("LootTable"),
                Some(&Tag::String(TABLE.into()))
            );
            assert_eq!(saved_data.get("LootTableSeed"), Some(&Tag::Long(42)));
            assert_eq!(saved_data.get("Items"), None);
            assert_eq!(slots(game, lp), empty, "nothing rolls before an access");

            game.loot_inventory_item(lp, KEY, 0);
            assert_eq!(slots(game, lp), expected(VANILLA_42));
            assert_eq!(
                saved(game, lp).get("LootTable"),
                None,
                "the table is consumed"
            );
            game.loot_inventory_item(lp, KEY, 0);
            assert_eq!(
                slots(game, lp),
                expected(VANILLA_42),
                "a second access rolls nothing"
            );

            // A seed of 0 is saved as no seed; asking for it again is no change either.
            if let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get_mut(&KEY)
            {
                entity.items = vec![None; SLOTS];
            }
            assert_eq!(
                handle.set_loot_table(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    TABLE,
                    0
                ),
                Ok(true)
            );
            assert_eq!(saved(game, lp).get("LootTableSeed"), None);
            assert_eq!(
                handle.set_loot_table(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "chests/simple_dungeon",
                    0
                ),
                Ok(false)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_filled_mod_container_keeps_its_stacks_and_fills_the_empty_slots() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_filled_mod_container_keeps_its_stacks_and_fills_the_empty_slots"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_CONTAINER_LOOT_FILLED_CHILD",
        &["filled"],
    ) {
        return;
    }
    // `setLootTable` on a container with stacks, then `unpackLootTable` through the public
    // handle: `LootTable.fill` fills the empty slots around them.
    with_crate(|game, handle| {
        game.with_turn(|game, lp| {
            if let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get_mut(&KEY)
            {
                for slot in [0, 13] {
                    entity.items[slot] = Some(ItemStack::new("minecraft:stone", 1));
                }
            }
            assert_eq!(
                handle.set_loot_table(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    TABLE,
                    42
                ),
                Ok(true)
            );
            assert_eq!(
                handle.unpack_loot_table(&mut sunrise_gameplay::game::server_side::ServerAt {
                    g: game,
                    lp
                }),
                Ok(true)
            );
            assert_eq!(slots(game, lp), expected(VANILLA_42_AROUND_STONE));
            assert_eq!(
                handle.unpack_loot_table(&mut sunrise_gameplay::game::server_side::ServerAt {
                    g: game,
                    lp
                }),
                Ok(false),
                "rolled once"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_data_merge_keeps_a_mod_containers_waiting_table() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_data_merge_keeps_a_mod_containers_waiting_table"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_CONTAINER_LOOT_MERGE_CHILD",
        &["merge"],
    ) {
        return;
    }
    // `BlockDataAccessor.setData` loads the merged data, its `LootTable` with it: the table
    // still waits after a merge of another field, and the first access rolls it.
    with_crate(|game, handle| {
        game.with_turn(|game, lp| {
            assert_eq!(
                handle.set_loot_table(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    TABLE,
                    42
                ),
                Ok(true)
            );
            assert!(game.as_console(lp, |g, lp| {
                g.run_command(lp, "data merge block 2 64 2 {fuel:5}")
            }));
            let saved_data = saved(game, lp);
            assert_eq!(saved_data.get("fuel"), Some(&Tag::Int(5)));
            assert_eq!(
                saved_data.get("LootTable"),
                Some(&Tag::String(TABLE.into()))
            );
            let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get(&KEY) else {
                panic!("the crate's block entity")
            };
            assert_eq!(
                entity.nbt.get_str("LootTable"),
                None,
                "the table waits beside it"
            );
            game.loot_inventory_item(lp, KEY, 0);
            assert_eq!(slots(game, lp), expected(VANILLA_42));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_saved_mod_container_loads_its_table_before_its_items() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_saved_mod_container_loads_its_table_before_its_items"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_CONTAINER_LOOT_LOAD_CHILD",
        &["load"],
    ) {
        return;
    }
    // ChestBlockEntity.loadAdditional skips saved items when there is a loot table.
    with_crate(|game, handle| {
        game.with_turn(|game, lp| {
        if let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get_mut(&KEY) {
            entity.items[0] = Some(ItemStack::new("minecraft:stone", 1));
        }
        assert_eq!(handle.set_loot_table(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, TABLE, 42), Ok(true));
        let registry = game.pack.assets.registry;
        let mut batch = sunrise_sim::save::chunks_with_block_entities(
            lp.common.lv.world.chunks.values(),
            &lp.common.lv.world.block_entities,
            &lp.common.lv.world.block_names,
        );
        game.attach_save_data(lp, &mut batch[0]);
        let encoded =
            sunrise_sim::save::encode(&batch[0], registry, game.res.biomes(), &Default::default());
        let loaded = sunrise_sim::save::decode(&encoded, registry, game.res.biomes()).unwrap();
        let pending = loaded
            .saved
            .as_ref()
            .unwrap()
            .pending_loot
            .get(&KEY)
            .cloned();
        assert_eq!(pending.map(|p| p.table_id()), Some(TABLE.to_owned()));
        let (_, entity) = loaded
            .block_entities
            .iter()
            .find(|(p, _)| *p == KEY)
            .unwrap();
        assert_eq!(
            sunrise_sim::save::block_mod_item_slots("fixture:crate"),
            SLOTS
        );
        assert_eq!(entity.slots(), vec![None; SLOTS].as_slice(), "from a chunk");
        let BlockEntity::Mod(loaded_entity) = entity else {
            panic!("the crate's block entity")
        };
        assert_eq!(loaded_entity.nbt.get_str("LootTable"), None);

        let structure = sunrise_core::nbt::parse_snbt(
            r#"{fuel:4,Items:[{Slot:0b,id:"minecraft:stone",count:1}],LootTable:"minecraft:chests/simple_dungeon",LootTableSeed:42L}"#,
        )
        .unwrap()
        .0;
        let Tag::Compound(structure) = structure else {
            unreachable!()
        };
        let (entity, pending) =
            sunrise_sim::structure_blocks::generated_container("fixture:crate", &structure)
                .unwrap();
        assert_eq!(pending.map(|p| p.table_id()), Some(TABLE.to_owned()));
        assert_eq!(
            entity.slots(),
            vec![None; SLOTS].as_slice(),
            "from a structure"
        );
    });
    });
}

#[test]
#[ignore = "daily"]
fn a_slotless_mod_block_entitys_loot_fields_stay_in_a_captured_structure() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_slotless_mod_block_entitys_loot_fields_stay_in_a_captured_structure"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_CONTAINER_LOOT_SLOTLESS_CHILD",
        &["slotless"],
    ) {
        return;
    }
    // A mod block entity at a block with no container slots owns its `LootTable` and
    // `LootTableSeed` fields: the structure capture writes them as they are.
    with_crate(|game, _| {
        game.with_turn(|_game, lp| {
            let at = (3, 64, 2);
            let saved = sunrise_core::nbt::parse_snbt(
            r#"{id:"fixture:crate_entity",x:3,y:64,z:2,LootTable:"fixture:own",LootTableSeed:5L}"#,
        )
        .unwrap()
        .0;
            let (_, entity) = sunrise_sim::save::decode_block_entity(&saved).unwrap();
            lp.common.lv.world.block_entities.insert(at, entity);
            let mut tag = saved.clone();
            ServerGame::write_pending_loot(&lp.common.lv.world, at, "minecraft:stone", &mut tag);
            assert_eq!(tag, saved);
        });
    });
}

/// A backing list longer than the declared inventory (a slot-change listener
/// may grow it) does not widen the loot fill: `LootTable.fill` sees the 27
/// declared slots only, and the extra saved row stays where it was.
#[test]
#[ignore = "daily"]
fn a_longer_backing_list_does_not_widen_the_loot_fill() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_longer_backing_list_does_not_widen_the_loot_fill"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_CONTAINER_LOOT_LONG_BACKING_CHILD",
        &["loot"],
    ) {
        return;
    }
    with_crate(|game, handle| {
        game.with_turn(|game, lp| {
            let BlockEntity::Mod(entity) = lp
                .common
                .lv
                .world
                .block_entities
                .get_mut(&KEY)
                .expect("the crate's block entity")
            else {
                panic!("the crate's block entity")
            };
            entity.items.resize(SLOTS + 5, None);
            entity.items[SLOTS + 2] = Some(ItemStack::new("minecraft:diamond", 1));
            assert_eq!(
                handle.set_loot_table(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    TABLE,
                    42
                ),
                Ok(true)
            );
            assert_eq!(
                handle.unpack_loot_table(&mut sunrise_gameplay::game::server_side::ServerAt {
                    g: game,
                    lp
                }),
                Ok(true)
            );
            let all = slots(game, lp);
            assert_eq!(all.len(), SLOTS + 5, "the extra saved row survives");
            assert_eq!(all[..SLOTS], expected(VANILLA_42)[..]);
            assert_eq!(all[SLOTS + 2], Some(("minecraft:diamond".to_owned(), 1)));
        });
    });
}

/// A sparse saved `Items` list loads as the container's declared 27 slots,
/// not as the last occupied slot's length; a saved row past that size stays
/// in the raw NBT and survives a save/load round trip.
#[test]
#[ignore = "daily"]
fn a_saved_sparse_mod_container_pads_to_its_declared_size() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_saved_sparse_mod_container_pads_to_its_declared_size"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_CONTAINER_LOOT_SPARSE_CHILD",
        &["load"],
    ) {
        return;
    }
    with_crate(|game, _| {
        game.with_turn(|game, lp| {
            let stone = ItemStack::new("minecraft:stone", 1);
            let diamond = ItemStack::new("minecraft:diamond", 1);
            let BlockEntity::Mod(entity) = lp
                .common
                .lv
                .world
                .block_entities
                .get_mut(&KEY)
                .expect("the crate's block entity")
            else {
                panic!("the crate's block entity")
            };
            entity.items = vec![None; SLOTS + 3];
            entity.items[4] = Some(stone.clone());
            entity.items[SLOTS + 2] = Some(diamond.clone());
            let registry = game.pack.assets.registry;
            let mut batch = sunrise_sim::save::chunks_with_block_entities(
                lp.common.lv.world.chunks.values(),
                &lp.common.lv.world.block_entities,
                &lp.common.lv.world.block_names,
            );
            game.attach_save_data(lp, &mut batch[0]);
            let encoded = sunrise_sim::save::encode(
                &batch[0],
                registry,
                game.res.biomes(),
                &Default::default(),
            );
            let loaded = sunrise_sim::save::decode(&encoded, registry, game.res.biomes()).unwrap();
            let (_, entity) = loaded
                .block_entities
                .iter()
                .find(|(p, _)| *p == KEY)
                .unwrap();
            assert_eq!(entity.slots().len(), SLOTS, "the declared shape");
            assert_eq!(entity.slots()[4].as_ref(), Some(&stone));
            let BlockEntity::Mod(loaded_entity) = entity else {
                panic!("the crate's block entity")
            };
            let Tag::List(rows) = loaded_entity.nbt.get_str("Items").unwrap_or_else(|| {
                panic!("the out-of-range row stays raw: {:?}", loaded_entity.nbt)
            }) else {
                panic!("the out-of-range row stays raw: {:?}", loaded_entity.nbt)
            };
            assert!(
                rows.iter()
                    .any(|row| row.get("Slot") == Some(&Tag::Byte(29))),
                "the saved row at 29 stays on disk: {rows:?}"
            );
            // Save that decoded container again: the raw row is still there.
            let entities: std::collections::HashMap<_, _> =
                loaded.block_entities.iter().cloned().collect();
            let again = sunrise_sim::save::chunks_with_block_entities(
                lp.common.lv.world.chunks.values(),
                &entities,
                &lp.common.lv.world.block_names,
            );
            let two = sunrise_sim::save::encode(
                &again[0],
                registry,
                game.res.biomes(),
                &Default::default(),
            );
            let twice = sunrise_sim::save::decode(&two, registry, game.res.biomes()).unwrap();
            let (_, entity) = twice
                .block_entities
                .iter()
                .find(|(p, _)| *p == KEY)
                .unwrap();
            assert_eq!(entity.slots()[4].as_ref(), Some(&stone));
            assert_eq!(entity.slots().len(), SLOTS);
        });
    });
}
