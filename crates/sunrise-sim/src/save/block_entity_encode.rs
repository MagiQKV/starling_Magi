use super::{block_entity_id, string, uuid_tag};
use crate::{
    beehive::BeehiveExt,
    containers::{BlockEntity, ModBlockEntity},
    mobs::{spawner::SpawnerExt, trial_spawner::TrialSpawnerExt},
};
use sunrise_core::nbt::{Compound, Tag};

/// Chunk storage adds `keepPacked` after `BlockEntity.saveWithFullMetadata`.
pub fn encode(
    p: (i32, i32, i32),
    e: &BlockEntity,
    block: &str,
    items: &crate::items::Items,
) -> Tag {
    encode_with(p, e, block, DataFields::default(), items, |_| None)
}

/// Encode a chunk block entity. If supplied, the edited mod payload already contains
/// its final `Items` field. The engine then adds shapes, identity and position.
pub fn encode_with(
    p: (i32, i32, i32),
    e: &BlockEntity,
    block: &str,
    extra: DataFields<'_>,
    items: &crate::items::Items,
    save_additional: impl FnOnce(&ModBlockEntity) -> Option<Compound>,
) -> Tag {
    let mut map = fields(
        e,
        block,
        extra,
        items,
        save_additional,
        mod_items_path(block),
    );
    crate::block_entity_nbt::write_metadata(&mut map, block_entity_id(e, block), [p.0, p.1, p.2]);
    map.insert("keepPacked".into(), Tag::Byte(0));
    Tag::Compound(map)
}

/// Live fields stored outside the block-entity value.
#[derive(Default)]
pub struct DataFields<'a> {
    pub lock: Option<&'a Tag>,
    pub custom_name: Option<&'a Tag>,
    pub pending: Option<&'a super::PendingContainerLoot>,
    pub hopper_cooldown: Option<i32>,
}

/// `BlockDataAccessor.getData`: write superclass/subclass fields before
/// `BlockEntity.saveWithoutMetadata`'s components and saveMetadata's id/position.
pub fn data(
    p: (i32, i32, i32),
    e: &BlockEntity,
    block: &str,
    extra: DataFields<'_>,
    items: &crate::items::Items,
) -> Tag {
    data_with(p, e, block, extra, items, |_| None)
}

/// The command view with the live mod payload; `keepPacked` is chunk-only.
pub fn data_with(
    p: (i32, i32, i32),
    e: &BlockEntity,
    block: &str,
    extra: DataFields<'_>,
    items: &crate::items::Items,
    save_additional: impl FnOnce(&ModBlockEntity) -> Option<Compound>,
) -> Tag {
    let mut map = fields(
        e,
        block,
        extra,
        items,
        save_additional,
        mod_items_path(block),
    );
    if matches!(e, BlockEntity::Mod(_)) {
        map.remove_str("keepPacked");
    }
    crate::block_entity_nbt::write_metadata(&mut map, block_entity_id(e, block), [p.0, p.1, p.2]);
    Tag::Compound(map)
}

/// The saved location of a mod block's item list: its container's `items_path`, empty for the
/// top-level `Items`. A block without engine-managed slots keeps `Items` as the mod's own field.
pub fn mod_items_path(block: &str) -> &'static [String] {
    #[cfg(test)]
    if let Some((slots, path)) = super::block_entity_decode::TEST_CONTAINER.get() {
        return if slots == 0 { &[] } else { path };
    }
    mod_api::__private::parts_installation::block_container(block)
        .filter(|container| container.slots > 0)
        .map_or(&[], |container| container.items_path.as_slice())
}

/// Merge modeled stacks with saved rows the engine did not take ownership of.
pub fn mod_items(m: &ModBlockEntity, items: &crate::items::Items) -> Option<Tag> {
    let mut entries: Vec<Tag> = m
        .items
        .iter()
        .enumerate()
        .filter_map(|(i, stack)| {
            let stack = stack.as_ref()?;
            let slot = crate::block_entity_nbt::item_slot_tag(i)?;
            let mut tag = sunrise_items::item_nbt::item_to_nbt(stack, items);
            if let Tag::Compound(fields) = &mut tag {
                fields.insert("Slot".into(), slot);
            }
            Some(tag)
        })
        .collect();
    match m.nbt.get_str("Items") {
        Some(Tag::List(raw)) => {
            entries.extend(raw.iter().cloned());
            Some(Tag::List(entries))
        }
        // A non-list is opaque; unoccupied modeled slots introduce no field.
        raw if entries.is_empty() => raw.cloned(),
        _ => Some(Tag::List(entries)),
    }
}

/// Restore the stored inventory, including any modeled slots, to a payload copy.
pub fn write_mod_items(out: &mut Compound, m: &ModBlockEntity, items: &crate::items::Items) {
    let key = "Items".into();
    if let Some(items) = mod_items(m, items) {
        out.insert(key, items);
    } else {
        out.remove(&key);
    }
}

fn fields(
    e: &crate::containers::BlockEntity,
    block: &str,
    DataFields {
        lock,
        custom_name,
        pending,
        hopper_cooldown,
    }: DataFields<'_>,
    items: &crate::items::Items,
    save_additional: impl FnOnce(&ModBlockEntity) -> Option<Compound>,
    items_path: &[String],
) -> Compound {
    if let BlockEntity::Mod(m) = e {
        let edited = save_additional(m);
        let write_items = edited.is_none() && !m.items.is_empty();
        let mut map = edited.unwrap_or_else(|| m.nbt.clone());
        if let Some((key, shapes)) = m.shapes_tag() {
            map.insert(key.into(), shapes);
        }
        if write_items {
            write_mod_items(&mut map, m, items);
        }
        // `RandomizableContainer.trySaveLootTable`: a pending table is saved in place of an
        // empty inventory.
        if let Some(pending) = pending {
            let items = map.get_str("Items").cloned();
            pending.write_tags(&mut map);
            if m.items.iter().any(Option::is_some) {
                map.extend(items.map(|items| ("Items".into(), items)));
            }
        } else if super::block_entity_decode::block_mod_item_slots(block) > 0 {
            // `ContainerHelper.saveAllItems` puts the list even when every slot is empty.
            map.entry("Items".into())
                .or_insert_with(|| Tag::List(Vec::new()));
        }
        if let Some(lock) = lock {
            map.insert("lock".into(), lock.clone());
        }
        if let Some(name) = custom_name {
            map.entry("CustomName".into())
                .or_insert_with(|| name.clone());
        }
        if !matches!(map.get_str("components"), Some(Tag::Compound(_))) {
            map.insert("components".into(), Tag::Compound(Compound::new()));
        }
        if !crate::block_entity_nbt::nest_items(&mut map, items_path) {
            // Nothing to keep from an empty list, so a blocked path gets none.
            if matches!(map.get_str("Items"), Some(Tag::List(list)) if list.is_empty()) {
                map.remove_str("Items");
            } else {
                log::error!(
                    "mod block entity {} at {block}: items path {items_path:?} is blocked by a non-compound field; its inventory stays in the top-level Items",
                    m.id()
                );
            }
        }
        return map;
    }
    let item_to_nbt =
        |stack: &crate::items::ItemStack| sunrise_items::item_nbt::item_to_nbt(stack, items);
    let encode_items = |slots: &[Option<crate::items::ItemStack>]| {
        Tag::List(sunrise_items::item_nbt::encode_items_using(
            slots,
            item_to_nbt,
        ))
    };
    let pending = if matches!(e, BlockEntity::Chest(_)) {
        pending
    } else {
        None
    };
    let components = match e {
        BlockEntity::Banner(b) => b.components.clone(),
        BlockEntity::CopperGolemStatue(components) => components.clone(),
        _ => Compound::new(),
    };
    let mut entries = Vec::new();
    match e {
        // EnderChestBlockEntity saves nothing of its own: the items are the player's.
        BlockEntity::Chest(_) if block == "minecraft:ender_chest" => {}
        BlockEntity::Chest(items) => {
            // Pending loot normally suppresses Items, but preserve a live
            // nonempty modeled inventory just as the raw inspection boundary does.
            if pending.is_none() || items.iter().any(Option::is_some) {
                let list = encode_items(items);
                // ShulkerBoxBlockEntity.saveAdditional omits its empty list.
                let empty = matches!(&list, Tag::List(l) if l.is_empty());
                if !(empty && block.ends_with("shulker_box")) {
                    entries.push(("Items", list));
                }
            }
        }
        // AbstractFurnaceBlockEntity.saveAdditional.
        BlockEntity::Furnace(f) => {
            entries.push(("cooking_time_spent", Tag::Int(f.cooking_timer)));
            entries.push(("cooking_total_time", Tag::Int(f.cooking_total)));
            entries.push(("lit_time_remaining", Tag::Int(f.lit_remaining)));
            entries.push(("lit_total_time", Tag::Int(f.lit_total)));
            entries.push(("speed_multiplier", Tag::Float(f.speed.to_bits())));
            entries.push(("Items", encode_items(&f.items)));
            let used: Compound = f
                .recipes_used
                .iter()
                .map(|(id, count)| (id.as_str().into(), Tag::Int(*count as i32)))
                .collect();
            entries.push(("RecipesUsed", Tag::Compound(used)));
        }
        // BrewingStandBlockEntity.saveAdditional.
        BlockEntity::Brewing(b) => {
            entries.push(("BrewTime", Tag::Int(b.brew_time)));
            entries.push(("total_brew_time", Tag::Int(b.total_brew_time)));
            entries.push(("Items", encode_items(&b.items)));
            entries.push(("Fuel", Tag::Int(b.fuel)));
            entries.push(("total_fuel", Tag::Int(b.total_fuel)));
            entries.push(("speed_multiplier", Tag::Float(b.speed.to_bits())));
        }
        BlockEntity::Sign(sign) => entries.extend(sign.encode()),
        BlockEntity::Jukebox(j) => {
            if let Some(record) = j.record() {
                entries.push(("RecordItem", item_to_nbt(record)));
            }
            if j.song_clock_present {
                entries.push(("ticks_since_song_started", Tag::Long(j.ticks)));
            }
        }
        BlockEntity::Beacon(b) => {
            if let Some(p) = &b.primary {
                entries.push(("primary_effect", string(p)));
            }
            if let Some(s) = &b.secondary {
                entries.push(("secondary_effect", string(s)));
            }
            entries.push(("Levels", Tag::Int(b.levels)));
        }
        BlockEntity::Lectern(l) => {
            if let Some(book) = &l.book {
                entries.push(("Book", item_to_nbt(book)));
                entries.push(("Page", Tag::Int(l.page)));
            }
        }
        BlockEntity::Sculk(s) => entries.extend(s.to_nbt()),
        BlockEntity::Shelf(shelf) => {
            entries.push(("Items", encode_items(&shelf.items)));
            entries.push((
                "align_items_to_bottom",
                Tag::Byte(i8::from(shelf.align_to_bottom)),
            ));
        }
        // ChiseledBookShelfBlockEntity.saveAdditional.
        BlockEntity::ChiseledBookshelf(b) => {
            entries.push(("Items", encode_items(&b.items)));
            entries.push(("last_interacted_slot", Tag::Int(b.last_slot)));
        }
        // CampfireBlockEntity.saveAdditional.
        BlockEntity::Campfire(c) => {
            entries.push(("Items", encode_items(&c.items)));
            entries.push(("CookingTimes", Tag::IntArray(c.progress.to_vec())));
            entries.push(("CookingTotalTimes", Tag::IntArray(c.total.to_vec())));
        }
        // CrafterBlockEntity.saveAdditional.
        BlockEntity::Crafter(c) => {
            entries.push(("crafting_ticks_remaining", Tag::Int(c.crafting_ticks)));
            entries.push(("Items", encode_items(&c.items)));
            entries.push((
                "disabled_slots",
                Tag::IntArray(
                    (0..9)
                        .filter(|&i| c.disabled[i])
                        .map(|i| i as i32)
                        .collect(),
                ),
            ));
            entries.push(("triggered", Tag::Int(c.triggered)));
        }
        BlockEntity::Banner(b) => {
            if !b.layers.is_empty() {
                entries.push(("patterns", crate::banner::layers_to_nbt(&b.layers)));
            }
            if let Some(name) = &b.name {
                entries.push(("CustomName", string(name)));
            }
        }
        BlockEntity::CreakingHeart(h) => {
            if let Some((_, uuid)) = h.creaking {
                entries.push(("creaking", uuid_tag(uuid)));
            }
        }
        BlockEntity::Skull(s) => {
            if let Some(profile) = &s.profile {
                entries.push(("profile", profile.clone()));
            }
            if let Some(sound) = &s.note_block_sound {
                entries.push(("note_block_sound", string(sound)));
            }
            if let Some(name) = &s.custom_name {
                entries.push(("custom_name", name.clone()));
            }
        }
        // TheEndGatewayBlockEntity.saveAdditional.
        BlockEntity::EndGateway(g) => {
            entries.push(("Age", Tag::Long(g.age)));
            if let Some(exit) = g.exit_portal {
                entries.push(("exit_portal", Tag::IntArray(exit.to_vec())));
            }
            if g.exact_teleport {
                entries.push(("ExactTeleport", Tag::Byte(1)));
            }
        }
        BlockEntity::Spawner(s) => entries.extend(s.save()),
        BlockEntity::TrialSpawner(s) => entries.extend(s.save()),
        BlockEntity::Vault(v) => entries.extend(v.save(items)),
        BlockEntity::Beehive(h) => entries.extend(h.to_nbt()),
        BlockEntity::CommandBlock(c) => entries.extend(c.save()),
        BlockEntity::StructureBlock(b) => entries.extend(b.save()),
        BlockEntity::JigsawBlock(b) => entries.extend(b.save()),
        BlockEntity::TestBlock(b) => entries.extend(b.save()),
        BlockEntity::TestInstanceBlock(b) => entries.extend(b.save()),
        BlockEntity::Brushable(b) => {
            if let Some(table) = &b.loot_table {
                entries.push(("LootTable", table.clone()));
                if let Some(seed) = &b.table_seed_tag {
                    entries.push(("LootTableSeed", seed.clone()));
                }
            } else if let Some(item) = &b.item {
                entries.push(("item", item_to_nbt(item)));
            }
        }
        // ConduitBlockEntity.saveAdditional: EntityReference.store.
        BlockEntity::Conduit(target) => {
            if let Some(uuid) = target {
                entries.push(("Target", Tag::IntArray(uuid.to_vec())));
            }
        }
        // An enchanting table's CustomName is the external block name.
        BlockEntity::DaylightDetector
        | BlockEntity::Bell
        | BlockEntity::EndPortal
        | BlockEntity::EnchantingTable
        | BlockEntity::CopperGolemStatue(_) => {}
        BlockEntity::Mod(_) => unreachable!("mod payload encoded above"),
        // PotentSulfurBlockEntity.saveAdditional.
        BlockEntity::PotentSulfur(sulfur) => {
            entries.push(("countdown", Tag::Int(sulfur.waiting_countdown)))
        }
    }
    let mut map = Compound::new();
    // BaseContainerBlockEntity.saveAdditional writes lock, then CustomName,
    // before the subclass's inventory and other fields.
    if !matches!(e, BlockEntity::Beacon(_)) {
        if let Some(lock) = lock {
            map.insert("lock".into(), lock.clone());
        }
        if let Some(name) = custom_name
            && !entries.iter().any(|(key, _)| *key == "CustomName")
        {
            map.entry("CustomName".into())
                .or_insert_with(|| name.clone());
        }
    }
    if let Some(pending) = pending {
        pending.write_tags(&mut map);
    }
    map.extend(entries.into_iter().map(|(key, value)| (key.into(), value)));
    if matches!(e, BlockEntity::Beacon(_)) {
        // BeaconBlockEntity.saveAdditional extends BlockEntity directly and writes
        // CustomName, then lock, after primary_effect, secondary_effect, and Levels.
        if let Some(name) = custom_name {
            map.entry("CustomName".into())
                .or_insert_with(|| name.clone());
        }
        if let Some(lock) = lock {
            map.insert("lock".into(), lock.clone());
        }
    }
    if let Some(cooldown) = hopper_cooldown {
        map.insert("TransferCooldown".into(), Tag::Int(cooldown));
    }
    map.insert("components".into(), Tag::Compound(components));
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conduit_data_uses_actual_save_history_before_metadata() {
        // Vanilla 26.3's observed conduit /data display: Target and components
        // collide, and saveAdditional writes Target before the common tail.
        let entity = BlockEntity::Conduit(Some([1, 2, 3, 4]));
        let tag = data(
            (4098, 300, 4098),
            &entity,
            "minecraft:conduit",
            DataFields::default(),
            &Default::default(),
        );
        assert_eq!(
            sunrise_game_data::snbt::pretty(&tag).plain(),
            r#"{Target: [I; 1, 2, 3, 4], components: {}, x: 4098, y: 300, z: 4098, id: "minecraft:conduit"}"#,
        );
        assert!(tag.get("keepPacked").is_none());
        assert_eq!(
            encode(
                (4098, 300, 4098),
                &entity,
                "minecraft:conduit",
                &Default::default()
            )
            .get("keepPacked"),
            Some(&Tag::Byte(0))
        );
    }

    #[test]
    fn furnace_brewing_crafter_and_beacon_data_match_java_save_order() {
        use crate::items::ItemStack;
        let parse = |s: &str| sunrise_core::nbt::parse_snbt(s).unwrap().0;
        let lock = parse(r#"{items:"minecraft:tripwire_hook"}"#);

        // Furnace / smoker / blast_furnace: cooking_total_time before Items in Java's HashMap bucket.
        for block in [
            "minecraft:furnace",
            "minecraft:smoker",
            "minecraft:blast_furnace",
        ] {
            let entity = BlockEntity::for_block(block).unwrap();
            let tag = data(
                (20, -60, 0),
                &entity,
                block,
                DataFields::default(),
                &Default::default(),
            );
            assert_eq!(
                sunrise_game_data::snbt::pretty(&tag).plain(),
                format!(
                    r#"{{lit_total_time: 0, components: {{}}, cooking_time_spent: 0, speed_multiplier: 1.0f, x: 20, y: -60, cooking_total_time: 0, Items: [], z: 0, id: "{block}", lit_time_remaining: 0, RecipesUsed: {{}}}}"#
                ),
            );
        }

        let mut named_furnace = BlockEntity::for_block("minecraft:furnace").unwrap();
        if let BlockEntity::Furnace(f) = &mut named_furnace {
            f.cooking_total = 200;
            f.items[0] = Some(ItemStack::new("minecraft:iron_ore", 3));
        }
        let furnace_name = Tag::String("\"Smelter\"".into());
        let tag = data(
            (23, -60, 0),
            &named_furnace,
            "minecraft:furnace",
            DataFields {
                lock: Some(&lock),
                custom_name: Some(&furnace_name),
                ..Default::default()
            },
            &Default::default(),
        );
        assert_eq!(
            sunrise_game_data::snbt::pretty(&tag).plain(),
            r#"{components: {}, lit_total_time: 0, CustomName: '"Smelter"', cooking_time_spent: 0, speed_multiplier: 1.0f, x: 23, lock: {items: "minecraft:tripwire_hook"}, y: -60, cooking_total_time: 200, Items: [{count: 3, Slot: 0b, id: "minecraft:iron_ore"}], z: 0, id: "minecraft:furnace", lit_time_remaining: 0, RecipesUsed: {}}"#,
        );

        // Brewing stand: BrewTime and total_brew_time before Items, Fuel, total_fuel, speed_multiplier.
        let brewing = BlockEntity::for_block("minecraft:brewing_stand").unwrap();
        let tag = data(
            (24, -60, 0),
            &brewing,
            "minecraft:brewing_stand",
            DataFields::default(),
            &Default::default(),
        );
        assert_eq!(
            sunrise_game_data::snbt::pretty(&tag).plain(),
            r#"{components: {}, Fuel: 0, speed_multiplier: 1.0f, x: 24, y: -60, Items: [], z: 0, id: "minecraft:brewing_stand", BrewTime: 0, total_brew_time: 0, total_fuel: 0}"#,
        );

        // Crafter: crafting_ticks_remaining before Items, disabled_slots, triggered.
        let crafter = BlockEntity::for_block("minecraft:crafter").unwrap();
        let tag = data(
            (26, -60, 0),
            &crafter,
            "minecraft:crafter",
            DataFields::default(),
            &Default::default(),
        );
        assert_eq!(
            sunrise_game_data::snbt::pretty(&tag).plain(),
            r#"{components: {}, crafting_ticks_remaining: 0, triggered: 0, x: 26, disabled_slots: [I;], y: -60, Items: [], z: 0, id: "minecraft:crafter"}"#,
        );

        // Beacon: Levels before CustomName and lock.
        let beacon_name = Tag::String("\"Beam\"".into());
        let beacon = BlockEntity::for_block("minecraft:beacon").unwrap();
        let tag = data(
            (29, -60, 0),
            &beacon,
            "minecraft:beacon",
            DataFields {
                lock: Some(&lock),
                custom_name: Some(&beacon_name),
                ..Default::default()
            },
            &Default::default(),
        );
        assert_eq!(
            sunrise_game_data::snbt::pretty(&tag).plain(),
            r#"{components: {}, CustomName: '"Beam"', x: 29, Levels: 0, lock: {items: "minecraft:tripwire_hook"}, y: -60, z: 0, id: "minecraft:beacon"}"#,
        );
    }

    #[test]
    fn a_nested_items_path_saves_and_loads_both_ways() {
        use crate::{containers::ModBlockEntityFields, items::ItemStack};
        let parse = |s: &str| sunrise_core::nbt::parse_snbt(s).unwrap().0;
        let path = ["Inventory".to_string(), "Items".to_string()];
        let save = |entity: ModBlockEntity| {
            let entity = BlockEntity::Mod(Box::new(entity));
            let mut map = fields(
                &entity,
                "test:vault",
                DataFields::default(),
                &Default::default(),
                |_| None,
                &path,
            );
            crate::block_entity_nbt::write_metadata(&mut map, "test:vault", [1, 2, 3]);
            Tag::Compound(map)
        };
        let nbt = parse("{Inventory:{Extra:1b}}");
        let Tag::Compound(nbt) = nbt else {
            unreachable!()
        };
        let filled = save(ModBlockEntity::new(
            "test:vault".into(),
            ModBlockEntityFields {
                nbt: nbt.clone(),
                items: vec![None, Some(ItemStack::new("minecraft:stone", 4))],
                ..Default::default()
            },
        ));
        assert!(filled.get("Items").is_none());
        assert_eq!(
            filled.get("Inventory"),
            Some(&parse(
                r#"{Extra:1b,Items:[{Slot:1b,id:"minecraft:stone",count:4}]}"#
            ))
        );
        let loaded = crate::save::block_entity_decode::decode_mod_block_entity(
            "test:vault".into(),
            &filled,
            9,
            &path,
        )
        .unwrap();
        assert_eq!(loaded.items[1], Some(ItemStack::new("minecraft:stone", 4)));
        assert_eq!(loaded.nbt, nbt);
        // Without declared slots: no list, and no compound the mod did not have.
        let empty = save(ModBlockEntity::new(
            "test:vault".into(),
            ModBlockEntityFields::default(),
        ));
        assert!(empty.get("Items").is_none() && empty.get("Inventory").is_none());
        // A Java world's nested list loads, then saves back where it was.
        let java = parse(
            r#"{id:"test:vault",x:1,y:2,z:3,Inventory:{Items:[{Slot:0b,id:"minecraft:dirt",count:2}]}}"#,
        );
        let loaded = crate::save::block_entity_decode::decode_mod_block_entity(
            "test:vault".into(),
            &java,
            9,
            &path,
        )
        .unwrap();
        assert_eq!(loaded.items[0], Some(ItemStack::new("minecraft:dirt", 2)));
        assert_eq!(save(loaded).get("Inventory"), java.get("Inventory"));
    }
}
