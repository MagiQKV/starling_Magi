//! Block entities placed by world generation (structure chests, barrels and
//! template containers): turned into client containers, with loot tables
//! unpacked as `RandomizableContainer.unpackLootTable` would on first open.
use crate::{containers::BlockEntity, items::ItemStack};
use mod_api::ExplorationMap;
use std::sync::Arc;
use {
    sunrise_core::nbt::{Compound, JavaString, Tag},
    sunrise_world::{loot::LootData, worldgen::generator::ProtoChunk},
};

/// The `custom_data` key holding an exploration map's search until the game
/// runs it (vanilla runs `ExplorationMapFunction` when the chest is unpacked,
/// on first access; the search is deferred until the game can resolve it).
const PENDING_MAP: &str = "sunrise:exploration_map";
const CUSTOM_DATA: &str = "minecraft:custom_data";

/// Keep `map`'s search on `item` in `minecraft:custom_data` until the game can run it.
pub fn set_pending_map(item: &mut ItemStack, map: &ExplorationMap) {
    let search = Tag::compound([
        ("destination", Tag::String(map.destination.as_str().into())),
        ("decoration", Tag::String(map.decoration.as_str().into())),
        ("zoom", Tag::Byte(map.zoom as i8)),
        ("search_radius", Tag::Int(map.search_radius)),
        (
            "skip_existing_chunks",
            Tag::Byte(i8::from(map.skip_existing_chunks)),
        ),
    ]);
    let data = item.data_mut();
    let mut custom = match data.other(CUSTOM_DATA) {
        Some(Tag::Compound(custom)) => custom.clone(),
        _ => Compound::new(),
    };
    custom.insert(JavaString::from(PENDING_MAP), search);
    data.set_other(CUSTOM_DATA, Some(Tag::Compound(custom)));
}

/// The exploration map search an item still waits for, removed from it.
pub fn take_pending_map(item: &mut ItemStack) -> Option<ExplorationMap> {
    let data = item.extra.as_deref_mut()?;
    let Tag::Compound(mut custom) = data.other(CUSTOM_DATA)?.clone() else {
        return None;
    };
    let search = custom.remove(&JavaString::from(PENDING_MAP))?;
    data.set_other(
        CUSTOM_DATA,
        (!custom.is_empty()).then_some(Tag::Compound(custom)),
    );
    let text = |k: &str| match search.get(k) {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    };
    let int = |k: &str| match search.get(k) {
        Some(Tag::Int(v)) => Some(*v),
        Some(Tag::Byte(v)) => Some(i32::from(*v)),
        _ => None,
    };
    Some(ExplorationMap::new(
        text("destination")?,
        text("decoration")?,
        int("zoom").unwrap_or(2).clamp(0, 4) as u8,
        int("search_radius").unwrap_or(50),
        int("skip_existing_chunks").unwrap_or(1) != 0,
    ))
}

/// Whether an item still waits for its exploration map search.
pub fn has_pending_map(item: &ItemStack) -> bool {
    item.data()
        .and_then(|d| d.other(CUSTOM_DATA))
        .is_some_and(|custom| custom.get(PENDING_MAP).is_some())
}

/// A world's atomically replaceable loot snapshot, shared by gameplay loot readers.
#[derive(Clone, Default)]
pub struct LootSnapshot(Arc<std::sync::RwLock<Option<Arc<LootData>>>>);

impl LootSnapshot {
    /// Capture the snapshot once before doing work.
    pub fn get(&self) -> Option<Arc<LootData>> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Publish a server load or reload to all readers at once.
    pub fn set(&self, loot: Option<Arc<LootData>>) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = loot;
    }
}

fn text(nbt: &Compound, key: &str) -> Option<String> {
    match nbt.get(&JavaString::from(key)) {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    }
}

/// The client block entity for one of a chunk's generated block entities,
/// before a container's loot is unpacked: `StructureTemplate.placeInWorld`
/// hands the template's block entity NBT to `loadWithComponents`, which is
/// what a chunk load does with a saved one.
fn generated_block_entity(block: &str, nbt: &Compound) -> Option<BlockEntity> {
    let declared = crate::block_entity_types::type_for(block);
    // A mod sign has no vanilla block name; its saved entity id is still vanilla's.
    let fallback = BlockEntity::for_block(block).or_else(|| {
        let id = text(nbt, "id")?;
        if !block.starts_with("minecraft:")
            && matches!(id.as_str(), "minecraft:sign" | "minecraft:hanging_sign")
        {
            BlockEntity::for_block(&id)
        } else {
            None
        }
    });
    let id = declared.or_else(|| {
        fallback
            .as_ref()
            .map(|entity| crate::save::block_entity_id(entity, block))
    })?;
    // A mod container loads as a saved one does: its declared slots, its table before
    // its items.
    if declared.is_some() && crate::save::block_mod_item_slots(block) > 0 {
        let mut tag = nbt.clone();
        tag.insert("id".into(), Tag::String(id.into()));
        for axis in ["x", "y", "z"] {
            tag.insert(axis.into(), Tag::Int(0));
        }
        return crate::save::decode_block_entity_for_block(&Tag::Compound(tag), block)
            .map(|(_, entity)| entity)
            .or(fallback);
    }
    let mut tag = nbt.clone();
    // RandomizableContainer.tryLoadLootTable: with a table the items are not read.
    if declared.is_none()
        && fallback
            .as_ref()
            .is_some_and(|entity| crate::save::randomizable_container(entity, block))
        && text(&tag, "LootTable").is_some()
    {
        tag.remove(&JavaString::from("Items"));
    }
    // The placed block owns entity identity, overwriting any foreign processor `id`.
    tag.insert("id".into(), Tag::String(id.into()));
    for axis in ["x", "y", "z"] {
        tag.insert(axis.into(), Tag::Int(0));
    }
    let tag = Tag::Compound(tag);
    // Declared types load with the same storage shape as placed and saved mod entities.
    let decoded = if declared.is_some() {
        crate::save::decode_block_entity_for_block(&tag, block)
    } else {
        crate::save::decode_block_entity(&tag)
    };
    // A saved kind the client cannot decode keeps the block's own entity.
    decoded.map(|(_, entity)| entity).or(fallback)
}

/// Client block entities for the generated block entities of a chunk, and the
/// pending loot metadata of its containers.
pub fn block_entities(
    chunk: &ProtoChunk,
) -> (
    Vec<((i32, i32, i32), BlockEntity)>,
    std::collections::HashMap<(i32, i32, i32), crate::save::PendingContainerLoot>,
) {
    let promoted = promote(&chunk.block_entities, |[x, y, z]| chunk.block_name(x, y, z));
    (promoted.modelled, promoted.pending_loot)
}

/// A generated chunk's pending block-entity data, promoted as `LevelChunk` promotes its
/// `pendingBlockEntities` when it becomes a full chunk.
pub struct Promoted {
    /// The block entities the client models, by position.
    pub modelled: Vec<((i32, i32, i32), BlockEntity)>,
    /// The loot tables their containers wait with (`RandomizableContainer`).
    pub pending_loot: std::collections::HashMap<(i32, i32, i32), crate::save::PendingContainerLoot>,
    /// The data of a block entity the client does not model, with its `id`, `x`, `y` and `z`,
    /// kept as a loaded chunk keeps it.
    pub unmodelled: Vec<Tag>,
}

/// `LevelChunk.promotePendingBlockEntity` for each of `pending` (absolute positions, in
/// placement order), where `block_name` names the block at a position: the data becomes the
/// block entity of that block, or is dropped if the block has none.
pub fn promote<'b>(
    pending: &[([i32; 3], Compound)],
    block_name: impl Fn([i32; 3]) -> &'b str,
) -> Promoted {
    let mut promoted = Promoted {
        modelled: Vec::new(),
        pending_loot: std::collections::HashMap::new(),
        unmodelled: Vec::new(),
    };
    for (pos, nbt) in pending {
        let [x, y, z] = *pos;
        let block = block_name(*pos);
        if let Some((entity, loot)) = generated_container(block, nbt) {
            if let Some(loot) = loot {
                promoted.pending_loot.insert((x, y, z), loot);
            }
            promoted.modelled.push(((x, y, z), entity));
            continue;
        }
        // The block entities Sunrise does not model (decorated pots with their sherds and loot
        // table) stay as placed, as a loaded chunk's do.
        let Some(id) = crate::lan::chunks::block_entity_type(block) else {
            continue;
        };
        let mut nbt = nbt.clone();
        nbt.insert("id".into(), Tag::String(id.into()));
        for (key, v) in ["x", "y", "z"].into_iter().zip(pos) {
            nbt.insert(key.into(), Tag::Int(*v));
        }
        promoted.unmodelled.push(Tag::Compound(nbt));
    }
    promoted
}

/// One generated block entity at `block`, and the loot table its container waits with
/// (a chest's, or a mod container's: `RandomizableContainer`).
pub fn generated_container(
    block: &str,
    nbt: &Compound,
) -> Option<(BlockEntity, Option<crate::save::PendingContainerLoot>)> {
    let entity = generated_block_entity(block, nbt)?;
    let loot = crate::save::randomizable_container(&entity, block)
        .then(|| crate::save::PendingContainerLoot::from_tag(&Tag::Compound(nbt.clone())))
        .flatten();
    Some((entity, loot))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn declared_structure_entities_keep_template_payload_not_template_type() {
        const CHILD: &str = "SUNRISE_TEST_DECLARED_STRUCTURE_ENTITY";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--include-ignored",
                        "--exact",
                        "structure_blocks::tests::declared_structure_entities_keep_template_payload_not_template_type",
                    ])
                    .env(CHILD, "1")
                    .output()
                    .unwrap();
            let report = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            if !(output.status.success() && report.contains("test result: ok. 1 passed;")) {
                eprint!("{report}");
                panic!("fixture child process failed");
            }
            return;
        }
        use crate::block_entity_types::{self, BlockEntityTypes};
        block_entity_types::install(BlockEntityTypes::new(
            [
                ("test:ornate_banner".into(), "test:machine".into()),
                ("test:press".into(), "test:machine".into()),
            ]
            .into(),
            vec!["test:machine".into()],
            ["test:machine".into()],
        ))
        .unwrap();
        struct PressStorage;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for PressStorage {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                let press = r.block_key("test:press");
                r.block_container(
                    &press,
                    mod_api::ModContainer {
                        slots: 256,
                        ..Default::default()
                    },
                );
            }
        }
        let mods = vec![mod_api::ModEntry::new("test", Box::new(PressStorage))];
        mod_platform::testing::with_mods(mods.into(), || {
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            let Tag::Compound(nbt) = sunrise_core::nbt::parse_snbt(
                r#"{id:"minecraft:banner",energy:900L,LootTable:"test:loot",Items:[{Slot:0b,id:"minecraft:stone",count:3},{Slot:-1b,id:"minecraft:dirt",count:7}]}"#,
            ).unwrap().0 else {
                panic!("not a compound");
            };
            for block in ["test:ornate_banner", "test:press"] {
                let generated = generated_block_entity(block, &nbt).unwrap();
                let BlockEntity::Mod(entity) = &generated else {
                    panic!("declared type did not override {block}");
                };
                assert_eq!(entity.id(), "test:machine");
                assert_eq!(entity.nbt.get_str("energy"), Some(&Tag::Long(900)));
                if block == "test:ornate_banner" {
                    assert_eq!(
                        entity.nbt.get_str("LootTable"),
                        Some(&Tag::String("test:loot".into()))
                    );
                    assert!(entity.items.is_empty());
                    assert_eq!(entity.nbt.get_str("Items"), nbt.get_str("Items"));
                    continue;
                }
                // RandomizableContainer.tryLoadLootTable: a table leaves the payload and Items is not read.
                assert_eq!(entity.nbt.get_str("LootTable"), None);
                assert!(entity.items.iter().all(Option::is_none));
                let (_, loot) = generated_container(block, &nbt).unwrap();
                assert!(loot.is_some(), "the press's table waits beside it");
                let mut stocked = nbt.clone();
                stocked.remove(&JavaString::from("LootTable"));
                let generated = generated_block_entity(block, &stocked).unwrap();
                let BlockEntity::Mod(entity) = &generated else {
                    panic!("declared type did not override {block}");
                };
                assert_eq!(entity.items[0].as_ref().unwrap().count, 3);
                let expected = ItemStack::new("minecraft:dirt", 7);
                assert_eq!(
                    entity.items.get(255).and_then(Option::as_ref),
                    Some(&expected)
                );
                let saved = crate::save::block_entity_encode::encode(
                    (3, 64, 5),
                    &generated,
                    block,
                    &Default::default(),
                );
                let (pos, BlockEntity::Mod(reloaded)) =
                    crate::save::decode_block_entity_for_block(&saved, block).unwrap()
                else {
                    panic!("generated press did not reload as a mod block entity");
                };
                assert_eq!(pos, (3, 64, 5));
                assert_eq!(
                    reloaded.items.get(255).and_then(Option::as_ref),
                    Some(&expected)
                );
            }
        });
    }

    #[test]
    fn a_saved_mod_sign_uses_its_vanilla_entity_type() {
        for hanging in [false, true] {
            let mut sign = sunrise_level::signs_data::SignData {
                hanging,
                ..Default::default()
            };
            sign.front.lines[0] = "Front".into();
            sign.back.lines[0] = "Back".into();
            sign.front.color = 9;
            sign.back.glowing = true;
            sign.waxed = true;
            let mut nbt: Compound = sign
                .encode()
                .into_iter()
                .map(|(k, v)| (k.into(), v))
                .collect();
            nbt.insert("id".into(), Tag::String(sign.id().into()));
            let Some(BlockEntity::Sign(loaded)) = generated_block_entity("test:notice", &nbt)
            else {
                panic!("saved sign missing");
            };
            assert_eq!(loaded, sign);
            assert!(generated_block_entity("minecraft:stone", &nbt).is_none());
        }
        assert!(generated_block_entity("test:road_sign", &Compound::new()).is_none());
    }

    #[test]
    fn generated_end_gateway_keeps_its_exit() {
        let Tag::Compound(nbt) = Tag::compound([
            ("exit_portal", Tag::IntArray(vec![100, 50, 0])),
            ("ExactTeleport", Tag::Byte(1)),
        ]) else {
            unreachable!()
        };
        let Some(BlockEntity::EndGateway(g)) =
            generated_block_entity("minecraft:end_gateway", &nbt)
        else {
            panic!("gateway");
        };
        assert_eq!(g.exit_portal, Some([100, 50, 0]));
        assert!(g.exact_teleport);
    }

    /// Publishing a new world's pack snapshot does not change in-flight rolls.
    #[test]
    fn loot_snapshot_retains_in_flight_data_on_publication() {
        use sunrise_core::identifier::Identifier;
        use sunrise_world::loot::bind::{GenerationSources, LootRegistry};
        use sunrise_world::loot::{PackOverlay, kinds::RegistryKind};
        use sunrise_world::rows::{RegistryRows, RowRegistry};
        struct NoSources;
        impl RegistryRows for NoSources {
            fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
                None
            }
            fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
                false
            }
        }
        impl GenerationSources for NoSources {
            fn rows(&self) -> &dyn RegistryRows {
                self
            }
            fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
                false
            }
            fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
                false
            }
            fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
                false
            }
            fn has_param_set(&self, _: &Identifier) -> bool {
                false
            }
            fn registered(&self) -> Option<&dyn LootRegistry> {
                None
            }
        }
        let root =
            std::env::temp_dir().join(format!("sunrise-loot-snapshot-{}", std::process::id()));
        std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = sunrise_world::item_defaults::read(&root).unwrap();
        let first = Arc::new(
            LootData::load(&root, &PackOverlay::NONE, &defaults, |_| {}, &NoSources).unwrap(),
        );
        let files = [(
            "loot_table/chests/x".to_owned(),
            vec![br#"{"pools": []}"#.to_vec()],
        )];
        let packs = PackOverlay::new(&files);
        let other = Arc::new(LootData::load(&root, &packs, &defaults, |_| {}, &NoSources).unwrap());

        let snapshot = LootSnapshot::default();
        let worker = snapshot.clone();
        snapshot.set(Some(first.clone()));
        let in_flight = worker.get().unwrap();
        snapshot.set(Some(other.clone()));
        assert!(Arc::ptr_eq(&in_flight, &first));
        assert!(Arc::ptr_eq(&worker.get().unwrap(), &other));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn exploration_maps_wait_in_custom_data_until_searched() {
        let search = ExplorationMap::new(
            "minecraft:on_treasure_maps".into(),
            "minecraft:red_x".into(),
            1,
            50,
            false,
        );
        let map_item = |id: &str| {
            let mut item = ItemStack::new(id, 1);
            set_pending_map(&mut item, &search);
            item
        };
        let mut item = map_item("minecraft:buried_treasure_map");
        assert!(has_pending_map(&item));
        // The rest of custom_data stays.
        if let Some(Tag::Compound(mut custom)) = item.data().unwrap().other(CUSTOM_DATA).cloned() {
            custom.insert("note".into(), Tag::Int(7));
            item.data_mut()
                .set_other(CUSTOM_DATA, Some(Tag::Compound(custom)));
        }
        assert_eq!(take_pending_map(&mut item), Some(search.clone()));
        assert!(!has_pending_map(&item));
        assert!(take_pending_map(&mut item).is_none());
        let custom = item.data().unwrap().preserved_components();
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[0].1.get("note"), Some(&Tag::Int(7)));
        // Only the search: the component goes away with it.
        let mut item = map_item("minecraft:abandoned_camp_map");
        take_pending_map(&mut item).unwrap();
        assert!(item.data().unwrap().preserved_components().is_empty());
        // A plain item has nothing pending.
        assert!(!has_pending_map(&ItemStack::new("minecraft:map", 1)));
    }

    /// The End cities' tower tops save their banners' patterns in the
    /// template; the placed banner must keep them (`EndCityPieces`).
    #[test]
    fn a_generated_banner_keeps_its_template_patterns() {
        let patterns = Tag::List(vec![
            Tag::compound([
                ("color", Tag::String("black".into())),
                ("pattern", Tag::String("minecraft:triangle_top".into())),
            ]),
            Tag::compound([
                ("color", Tag::String("black".into())),
                ("pattern", Tag::String("minecraft:triangle_bottom".into())),
            ]),
        ]);
        let nbt = Tag::compound([
            ("id", Tag::String("minecraft:banner".into())),
            ("patterns", patterns),
        ]);
        let Tag::Compound(nbt) = nbt else {
            unreachable!()
        };
        let Some(BlockEntity::Banner(banner)) =
            generated_block_entity("minecraft:magenta_banner", &nbt)
        else {
            panic!("a banner block makes a banner block entity");
        };
        assert_eq!(banner.layers.len(), 2);
        assert_eq!(&*banner.layers[0].pattern, "minecraft:triangle_top");
        assert_eq!(&*banner.layers[1].pattern, "minecraft:triangle_bottom");
        assert_eq!(&*banner.layers[0].color, "black");
        // A banner the template saved without patterns stays bare.
        let Some(BlockEntity::Banner(bare)) =
            generated_block_entity("minecraft:white_banner", &Compound::new())
        else {
            panic!("a banner block makes a banner block entity");
        };
        assert!(bare.layers.is_empty());
    }

    /// Chunk promotion derives entity identity from the placed block state for both ID-less and foreign-ID NBT.
    #[test]
    fn promoted_block_entities_derive_identity_from_placed_block() {
        let Tag::Compound(idless_sand) = Tag::compound([(
            "LootTable",
            Tag::String("minecraft:archaeology/desert_well".into()),
        )]) else {
            unreachable!()
        };
        let Tag::Compound(foreign_sand) = Tag::compound([
            ("id", Tag::String("minecraft:chest".into())),
            (
                "LootTable",
                Tag::String("minecraft:archaeology/desert_well".into()),
            ),
            (
                "Items",
                Tag::List(vec![Tag::compound([
                    ("Slot", Tag::Byte(0)),
                    ("id", Tag::String("minecraft:stick".into())),
                    ("count", Tag::Int(1)),
                ])]),
            ),
        ]) else {
            unreachable!()
        };
        let Tag::Compound(foreign_stone) = Tag::compound([
            ("id", Tag::String("minecraft:chest".into())),
            (
                "LootTable",
                Tag::String("minecraft:chests/igloo_chest".into()),
            ),
        ]) else {
            unreachable!()
        };
        let Tag::Compound(foreign_container) = Tag::compound([
            ("id", Tag::String("minecraft:brushable_block".into())),
            (
                "LootTable",
                Tag::String("minecraft:chests/igloo_chest".into()),
            ),
        ]) else {
            unreachable!()
        };
        let Tag::Compound(foreign_pot) = Tag::compound([
            ("id", Tag::String("minecraft:chest".into())),
            (
                "LootTable",
                Tag::String("minecraft:pots/trial_chambers/corridor".into()),
            ),
        ]) else {
            unreachable!()
        };
        let pending = vec![
            ([1, 64, 1], idless_sand),
            ([2, 64, 1], foreign_sand),
            ([3, 64, 1], foreign_stone),
            ([4, 64, 1], foreign_container.clone()),
            ([5, 64, 1], foreign_container),
            ([6, 64, 1], foreign_pot),
        ];
        let promoted = promote(&pending, |pos| match pos[0] {
            1 | 2 => "minecraft:suspicious_sand",
            3 => "minecraft:stone",
            4 => "minecraft:copper_chest",
            5 => "minecraft:barrel",
            6 => "minecraft:decorated_pot",
            _ => "minecraft:air",
        });
        assert_eq!(promoted.modelled.len(), 4);
        for x in [1, 2] {
            let entity = promoted
                .modelled
                .iter()
                .find(|(pos, _)| *pos == (x, 64, 1))
                .map(|(_, entity)| entity)
                .unwrap_or_else(|| panic!("missing brushable at x={x}"));
            let BlockEntity::Brushable(brushable) = entity else {
                panic!("expected Brushable at x={x}, got {entity:?}");
            };
            assert_eq!(
                brushable.loot_table,
                Some(Tag::String("minecraft:archaeology/desert_well".into()))
            );
            assert!(!promoted.pending_loot.contains_key(&(x, 64, 1)));
        }
        assert!(
            !promoted.modelled.iter().any(|(pos, _)| *pos == (3, 64, 1)),
            "stone must drop foreign block entity NBT"
        );
        for x in [4, 5] {
            let entity = promoted
                .modelled
                .iter()
                .find(|(pos, _)| *pos == (x, 64, 1))
                .map(|(_, entity)| entity)
                .unwrap_or_else(|| panic!("missing chest container at x={x}"));
            assert!(matches!(entity, BlockEntity::Chest(slots) if slots.len() == 27));
            assert!(promoted.pending_loot.contains_key(&(x, 64, 1)));
        }
        assert_eq!(promoted.unmodelled.len(), 1);
        assert_eq!(
            promoted.unmodelled[0].get("id"),
            Some(&Tag::String("minecraft:decorated_pot".into()))
        );
    }
}
