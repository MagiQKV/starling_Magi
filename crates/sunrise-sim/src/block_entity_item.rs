//! Block entities carried by items, vanilla 26.3: Ctrl + Pick Block in creative
//! (`ServerGamePacketListenerImpl.addBlockDataToItem`) and placing such an item
//! (`BlockItem.updateCustomBlockEntityTag`, then
//! `BlockEntity.applyComponentsFromItemStack`). Both work on the block entity's
//! saved NBT (`block_entity_nbt::canonical`) and the item's component patch.
//!
//! What a type turns into item components (`removeComponentsFromTag`,
//! `collectImplicitComponents`) leaves its NBT; the rest goes to
//! `minecraft:block_entity_data`, tagged with the type's id.
use crate::block_entity_nbt::{self, canonical};
use sunrise_core::nbt::{Compound, JavaString, Tag};

pub const BLOCK_ENTITY_DATA: &str = "minecraft:block_entity_data";

/// `BlockEntityTypes.OP_ONLY_CUSTOM_DATA`: the types whose data only a player
/// who can use game master blocks places (`BlockEntityType.onlyOpCanSetNbt`).
pub const OP_ONLY: [&str; 6] = [
    "minecraft:command_block",
    "minecraft:lectern",
    "minecraft:sign",
    "minecraft:hanging_sign",
    "minecraft:mob_spawner",
    "minecraft:trial_spawner",
];

/// The `minecraft:block_entity_data` of `stack`: its type id and its data.
pub fn data(stack: &crate::items::ItemStack) -> Option<(String, &Tag)> {
    let data = stack.data()?.other(BLOCK_ENTITY_DATA)?;
    Some((block_entity_nbt::id(data)?, data))
}

/// `JukeboxBlock.setPlacedBy`: the item's `minecraft:block_entity_data`
/// carries a `RecordItem`, so the placed jukebox holds a record and its
/// `has_record` state has to say so. Vanilla reads the item's data, not the
/// block entity the placement just filled.
pub fn carries_record(stack: &crate::items::ItemStack) -> bool {
    stack
        .data()
        .and_then(|d| d.other(BLOCK_ENTITY_DATA))
        .is_some_and(|data| data.get("RecordItem").is_some())
}

/// `LecternBlock.getStateForPlacement`: the item's `minecraft:block_entity_data`
/// carries a `Book` (`TypedEntityData.contains` checks the key only), so the
/// placed lectern's `has_book` state says so. Vanilla reads the item's data,
/// not the block entity the placement just filled.
pub fn carries_book(stack: &crate::items::ItemStack) -> bool {
    stack
        .data()
        .and_then(|d| d.other(BLOCK_ENTITY_DATA))
        .is_some_and(|data| data.get("Book").is_some())
}

/// `BlockItem.shouldPrintOpWarning` for a player with game master permission:
/// the item carries data of an op-only type.
pub fn op_warning(stack: &crate::items::ItemStack) -> bool {
    data(stack).is_some_and(|(id, _)| OP_ONLY.contains(&id.as_str()))
}

/// `EntityTypes.OP_ONLY_CUSTOM_DATA`: the entity types whose data only a player
/// who can use game master blocks sets (`EntityType.onlyOpCanSetNbt`).
fn egg_op_only(id: &str) -> bool {
    matches!(
        id,
        "minecraft:falling_block"
            | "minecraft:command_block_minecart"
            | "minecraft:spawner_minecart"
    )
}

/// A stack's resolved `TypedEntityData`, shared by egg use and tooltips.
pub struct ItemEntityData<'a> {
    pub kind: String,
    pub compound: &'a Compound,
}

impl ItemEntityData<'_> {
    pub fn op_only(&self) -> bool {
        egg_op_only(&self.kind)
    }
}

/// `SpawnEggItem.getType` and `TypedEntityData.addToTooltip`: a set component
/// replaces the item's prototype, a removal hides it, and an unchanged stack
/// inherits it. An egg with no effective component has no spawn type.
pub fn item_entity_data<'a>(
    stack: &'a crate::items::ItemStack,
    items: &'a crate::items::Items,
) -> Option<ItemEntityData<'a>> {
    const ID: &str = "minecraft:entity_data";
    let patch = stack.data();
    let tag = match patch.and_then(|p| p.other(ID)) {
        Some(tag) => tag,
        None if patch.is_some_and(|p| p.other("!minecraft:entity_data").is_some()) => return None,
        None => items
            .component_defaults
            .get(stack.item.as_ref())?
            .get(&ID.into())?,
    };
    let Tag::Compound(compound) = tag else {
        return None;
    };
    Some(ItemEntityData {
        kind: crate::entity_nbt::kind(tag)?,
        compound,
    })
}

/// `EntityType.updateCustomEntityTag`: the `minecraft:entity_data` a spawn egg
/// puts on the mob it spawned — only when the data names the spawned type (data
/// without an `id` is the egg's own), and an op-only type's data only for an op.
pub fn spawn_egg_entity_data<'a>(
    stack: &'a crate::items::ItemStack,
    spawned: &str,
    op: bool,
) -> Option<&'a Tag> {
    let data = stack.data()?.other("minecraft:entity_data")?;
    if matches!(data.get("id"), Some(Tag::String(id)) if id.to_string_lossy() != spawned) {
        return None;
    }
    if egg_op_only(spawned) && !op {
        return None;
    }
    Some(data)
}

/// `EntityType.appendDefaultStackConfig` for a hanging entity or armor stand an
/// item places: `Entity.applyImplicitComponents` stores the item's
/// `minecraft:custom_name` as the entity's `CustomName` and its
/// `minecraft:custom_data` as its `data`, then `updateCustomEntityTag`
/// (`TypedEntityData.loadInto`) merges the item's `minecraft:entity_data` over
/// the entity's saved tag `own` when its type is `kind`.
pub fn stack_configured_entity(stack: &crate::items::ItemStack, kind: &str, own: &Tag) -> Tag {
    stack_configured_entity_by(stack, kind, own, false)
}

/// [`stack_configured_entity`], `op` saying whether the user may load the
/// data of an op-only entity type (`EntityType.onlyOpCanSetNbt`).
pub fn stack_configured_entity_by(
    stack: &crate::items::ItemStack,
    kind: &str,
    own: &Tag,
    op: bool,
) -> Tag {
    let mut tag = own.clone();
    if let Tag::Compound(map) = &mut tag {
        if let Some(name) = stack.data().and_then(|d| d.custom_name.clone()) {
            map.insert("CustomName".into(), name);
        }
        if let Some(custom) = stack.data().and_then(|d| d.other("minecraft:custom_data")) {
            map.insert("data".into(), custom.clone());
        }
    }
    match spawn_egg_entity_data(stack, kind, op) {
        Some(data) => crate::data_cmd::merged(&tag, data),
        None => tag,
    }
}

/// `Spawner.getSpawnEntityDisplayName` (`SpawnData.entity.id` of the item's
/// data, which `ItemStack.addDetailsToTooltip` reads for spawners and trial
/// spawners alike): the entity type a spawner item spawns.
pub fn spawner_entity(stack: &crate::items::ItemStack) -> Option<String> {
    let (_, data) = data(stack)?;
    match data.get("SpawnData")?.get("entity")?.get("id")? {
        Tag::String(id) => Some(id.to_string_lossy()),
        _ => None,
    }
}

/// A part of a block entity's NBT that its item holds as a component.
#[derive(Clone, Copy)]
enum Part<'a> {
    /// The NBT key and the component hold the same value.
    Same(&'a str, &'a str),
    /// `Items` as `minecraft:container`, in a container of this many slots.
    Items(usize),
    /// `LootTable` and `LootTableSeed` as `minecraft:container_loot`.
    Loot,
    /// `is_waxed` as `minecraft:waxed`.
    Waxed,
    /// A decorated pot's `item` as `minecraft:container`.
    PotItem,
    /// Left out of the item's data, with no component.
    Drop(&'a str),
}
const NAME: Part<'static> = Part::Same("CustomName", "minecraft:custom_name");
const LOCK: Part<'static> = Part::Same("lock", "minecraft:lock");
const CONTAINER: &str = "minecraft:container";

/// Each type's `removeComponentsFromTag`, `collectImplicitComponents` and
/// `applyImplicitComponents`.
fn parts(id: &str) -> &'static [Part<'static>] {
    match id {
        "minecraft:chest"
        | "minecraft:trapped_chest"
        | "minecraft:barrel"
        | "minecraft:shulker_box" => &[NAME, LOCK, Part::Items(27), Part::Loot],
        "minecraft:dispenser" | "minecraft:dropper" | "minecraft:crafter" => {
            &[NAME, LOCK, Part::Items(9), Part::Loot]
        }
        "minecraft:hopper" => &[NAME, LOCK, Part::Items(5), Part::Loot],
        "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => {
            &[NAME, LOCK, Part::Items(3)]
        }
        "minecraft:brewing_stand" => &[NAME, LOCK, Part::Items(5)],
        "minecraft:beacon" => &[NAME, LOCK],
        "minecraft:enchanting_table" => &[NAME],
        "minecraft:command_block" => &[NAME, Part::Drop("conditionMet"), Part::Drop("powered")],
        "minecraft:campfire" => &[Part::Items(4)],
        "minecraft:chiseled_bookshelf" => &[Part::Items(6)],
        "minecraft:shelf" => &[Part::Items(3)],
        "minecraft:beehive" => &[Part::Same("bees", "minecraft:bees")],
        "minecraft:banner" => &[Part::Same("patterns", "minecraft:banner_patterns"), NAME],
        "minecraft:decorated_pot" => &[
            Part::Same("sherds", "minecraft:pot_decorations"),
            Part::PotItem,
        ],
        "minecraft:sign" | "minecraft:hanging_sign" => &[
            Part::Same("front_text", "minecraft:sign_text_front"),
            Part::Same("back_text", "minecraft:sign_text_back"),
            Part::Waxed,
        ],
        "minecraft:skull" => &[
            Part::Same("profile", "minecraft:profile"),
            Part::Same("note_block_sound", "minecraft:note_block_sound"),
            Part::Same("custom_name", "minecraft:custom_name"),
        ],
        _ => &[],
    }
}

/// The implicit components a mod type declared (`BlockEntityTypeBuilder::implicit_component`):
/// the NBT key and component of each, which hold the same value. Vanilla types have none.
fn mod_mapping(id: &str) -> &'static [(String, String)] {
    if id.starts_with("minecraft:") {
        &[]
    } else {
        mod_api::__private::block_entity_implicit_components(id)
    }
}

/// A type's parts: its vanilla ones, then the ones a mod type declared as `mapped`.
fn part_list<'a>(
    id: &str,
    mapped: &'a [(String, String)],
) -> impl Iterator<Item = Part<'a>> + use<'a> {
    parts(id).iter().copied().chain(
        mapped
            .iter()
            .map(|(key, component)| Part::Same(key, component)),
    )
}

/// The value of `component` on the item a type's block entity is picked into or placed from: a
/// mod type uses its own prototype, since vanilla defaults only apply to the vanilla parts.
fn default_of(
    component: &str,
    mapped: &[(String, String)],
    defaults: Option<&Compound>,
) -> Option<Tag> {
    if mapped.iter().any(|(_, c)| c == component) {
        return defaults.and_then(|d| d.get_str(component)).cloned();
    }
    item_default(component)
}

/// The component a part reads, and what it holds for `tag` (None: unset).
fn collect<'a>(part: Part<'a>, tag: &Tag) -> Option<(&'a str, Option<Tag>)> {
    Some(match part {
        Part::Same(key, component) => (
            component,
            tag.get(key).cloned().or_else(|| unset(component)),
        ),
        Part::Items(_) => {
            let slots = match tag.get("Items") {
                Some(Tag::List(items)) => items.iter().filter_map(slot_entry).collect(),
                _ => Vec::new(),
            };
            (CONTAINER, Some(Tag::List(slots)))
        }
        Part::Loot => {
            let table = tag.get("LootTable").cloned();
            let loot = table.map(|t| {
                let mut entries = vec![("loot_table", t)];
                if let Some(seed) = tag.get("LootTableSeed") {
                    entries.push(("seed", seed.clone()));
                }
                Tag::compound(entries)
            });
            ("minecraft:container_loot", loot)
        }
        Part::Waxed => (
            "minecraft:waxed",
            crate::entity_nbt::flag(tag, "is_waxed").then(|| Tag::Compound(Compound::new())),
        ),
        Part::PotItem => {
            let slots = match tag.get("item") {
                Some(Tag::Compound(item)) => Some(container_slot(0, item.clone())),
                _ => None,
            };
            (CONTAINER, Some(Tag::List(slots.into_iter().collect())))
        }
        Part::Drop(_) => return None,
    })
}

/// What a type that always collects `component` gives when its NBT leaves the
/// value out (its empty value, which the NBT omits).
fn unset(component: &str) -> Option<Tag> {
    Some(match component {
        "minecraft:bees" | "minecraft:banner_patterns" => Tag::List(Vec::new()),
        "minecraft:pot_decorations" => Tag::Compound(Compound::new()),
        "minecraft:sign_text_front" | "minecraft:sign_text_back" => {
            block_entity_nbt::sign_side(None)
        }
        _ => return None,
    })
}

/// An `Items` entry as a `minecraft:container` slot.
fn slot_entry(entry: &Tag) -> Option<Tag> {
    let Tag::Compound(entry) = entry else {
        return None;
    };
    let mut item = entry.clone();
    let slot = match item.remove(&JavaString::from("Slot"))? {
        Tag::Byte(s) => i32::from(s),
        _ => return None,
    };
    Some(container_slot(slot, item))
}

/// An `ItemContainerContents` slot: `ItemStackTemplate` leaves out a count of 1.
fn container_slot(slot: i32, mut item: Compound) -> Tag {
    if item.get(&JavaString::from("count")) == Some(&Tag::Int(1)) {
        item.remove(&JavaString::from("count"));
    }
    Tag::compound([("slot", Tag::Int(slot)), ("item", Tag::Compound(item))])
}

/// The value of `component` on the clone item of a type that collects it: a
/// picked item leaves it out of its patch, and a placed item without it in its
/// patch gives it to the block entity.
fn item_default(component: &str) -> Option<Tag> {
    Some(match component {
        CONTAINER | "minecraft:bees" | "minecraft:banner_patterns" => Tag::List(Vec::new()),
        "minecraft:pot_decorations" => {
            let brick = || Tag::compound([("id", Tag::String("minecraft:brick".into()))]);
            Tag::compound([
                ("back", brick()),
                ("front", brick()),
                ("left", brick()),
                ("right", brick()),
            ])
        }
        "minecraft:sign_text_front" | "minecraft:sign_text_back" => {
            block_entity_nbt::sign_side(None)
        }
        _ => return None,
    })
}

const SIGN_TEXT: [&str; 2] = ["minecraft:sign_text_front", "minecraft:sign_text_back"];

const METADATA: [&str; 6] = ["id", "x", "y", "z", "keepPacked", "components"];

/// `saveCustomOnly`: the saved NBT without its id, position and components.
fn custom_only(saved: &Tag) -> Compound {
    match saved {
        Tag::Compound(c) => c
            .iter()
            .filter(|(k, _)| !METADATA.contains(&k.to_string_lossy().as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        _ => Compound::new(),
    }
}

/// `BlockEntity.collectComponents`: explicit components plus the type's implicit components.
/// Unlike Ctrl + Pick Block, this does not carry the remaining block entity NBT.
pub fn collected_components(saved: &Tag) -> Compound {
    collected_components_with_hooks(saved, None)
}

/// Collect components, applying callback output after the built-in mappings.
pub fn collected_components_with_hooks(
    saved: &Tag,
    output: Option<&mod_api::ImplicitComponentOutput>,
) -> Compound {
    let id = block_entity_nbt::id(saved).unwrap_or_default();
    let mut result = collected_with(saved, &id, mod_mapping(&id));
    merge_hook_output(&mut result, output);
    result
}

fn merge_hook_output(collected: &mut Compound, output: Option<&mod_api::ImplicitComponentOutput>) {
    if let Some(output) = output {
        for (key, value) in output.entries() {
            match value {
                Some(value) => {
                    collected.insert(key.as_str().into(), value.clone());
                }
                None => {
                    collected.remove(&JavaString::from(key.as_str()));
                }
            }
        }
    }
}

fn collected_with(saved: &Tag, id: &str, mapped: &[(String, String)]) -> Compound {
    let mut collected = match saved.get("components") {
        Some(Tag::Compound(c)) => c.clone(),
        _ => Compound::new(),
    };
    for part in part_list(id, mapped) {
        if let Some((component, value)) = collect(part, saved) {
            match value {
                Some(v) => collected.insert(component.into(), v),
                None => collected.remove(&JavaString::from(component)),
            };
        }
    }
    collected
}

/// [`pick`] for the block entity of `block`: a declared container's empty list is no data,
/// as `BaseContainerBlockEntity.removeComponentsFromTag` strips `Items`.
pub fn pick_block(saved: &Tag, block: &str) -> Compound {
    pick_block_with_hooks(saved, block, None, None)
}

/// [`pick_with_hooks`] for the block entity of `block`, dropping a declared container's
/// empty items list as `BaseContainerBlockEntity.removeComponentsFromTag` drops `Items`.
pub fn pick_block_with_hooks(
    saved: &Tag,
    block: &str,
    defaults: Option<&Compound>,
    output: Option<&mod_api::ImplicitComponentOutput>,
) -> Compound {
    let mut saved = saved.clone();
    if let Tag::Compound(map) = &mut saved
        && crate::save::block_mod_item_slots(block) > 0
    {
        let path = crate::save::block_entity_encode::mod_items_path(block);
        block_entity_nbt::drop_empty_items(map, path);
    }
    pick_with_hooks(&saved, defaults, output)
}

/// `addBlockDataToItem`: the component patch Ctrl + Pick Block gives the clone
/// item of the block entity saved as `saved` (a full, canonical compound).
pub fn pick(saved: &Tag) -> Compound {
    pick_with_defaults(saved, None)
}

/// [`pick`] for a clone item whose prototype holds `defaults` (its default components): a
/// mod type's declared component equal to the prototype's is no change to the patch.
pub fn pick_with_defaults(saved: &Tag, defaults: Option<&Compound>) -> Compound {
    pick_with_hooks(saved, defaults, None)
}

/// Build a picked-item patch using prototype defaults and callback output.
pub fn pick_with_hooks(
    saved: &Tag,
    defaults: Option<&Compound>,
    output: Option<&mod_api::ImplicitComponentOutput>,
) -> Compound {
    let id = block_entity_nbt::id(saved).unwrap_or_default();
    let hooks = mod_api::__private::block_entity_implicit_hooks(&id);
    // A failed collect (registered, no output) keeps its keys in the item's data.
    let remove_keys = hooks
        .filter(|h| h.hooks.collect.is_none() || output.is_some())
        .map(|h| h.hooks.remove_keys.as_slice())
        .unwrap_or_default();
    pick_with_inner(saved, &id, mod_mapping(&id), defaults, output, remove_keys)
}

fn pick_with_inner(
    saved: &Tag,
    id: &str,
    mapped: &[(String, String)],
    defaults: Option<&Compound>,
    output: Option<&mod_api::ImplicitComponentOutput>,
    remove_keys: &[String],
) -> Compound {
    let mut patch = Compound::new();
    // BlockItem.setBlockEntityData after removeComponentsFromTag.
    let mut data = custom_only(saved);
    for part in part_list(id, mapped) {
        let key = match part {
            Part::Same(key, _) | Part::Drop(key) => key,
            Part::Items(_) => "Items",
            Part::Loot => {
                data.remove(&JavaString::from("LootTableSeed"));
                "LootTable"
            }
            Part::Waxed => "is_waxed",
            Part::PotItem => "item",
        };
        data.remove(&JavaString::from(key));
    }
    for key in remove_keys {
        data.remove(&JavaString::from(key.as_str()));
    }
    if !data.is_empty() {
        data.insert("id".into(), Tag::String(id.into()));
        patch.insert(BLOCK_ENTITY_DATA.into(), Tag::Compound(data));
    }
    // ItemStack.applyComponents(collectComponents()): the block entity's own
    // components, then the implicit ones; a value equal to the item's own is
    // no change.
    let mut collected = collected_with(saved, id, mapped);
    merge_hook_output(&mut collected, output);
    for (component, value) in collected {
        if defaults
            .and_then(|d| d.get(&component))
            .cloned()
            .or_else(|| default_of(&component.to_string_lossy(), mapped, defaults))
            .as_ref()
            == Some(&value)
        {
            patch.remove(&component);
        } else {
            patch.insert(component, value);
        }
    }
    patch
}

/// The block entity saved as `saved` after an item with component patch
/// `components` is placed as it: `BlockItem.updateCustomBlockEntityTag` (the
/// item's data of the same type, op-only types only when `game_master`, the
/// player can use game master blocks), then `applyComponentsFromItemStack`.
pub fn place(saved: &Tag, components: &Compound, game_master: bool) -> Tag {
    place_with_load_result(saved, components, game_master, None).0
}

/// Returns the placed tag and whether the placement loaded custom data: `TypedEntityData.loadInto`
/// applied some, or a mod type's declared implicit component changed the block entity. `defaults`
/// are the item prototype's default components, which a mod type's declared component falls back to.
pub fn place_with_load_result(
    saved: &Tag,
    components: &Compound,
    game_master: bool,
    defaults: Option<&Compound>,
) -> (Tag, bool) {
    place_with_hooks(saved, components, game_master, defaults, None)
}

/// Applies mod-defined implicit components to custom block entity data.
pub type ApplyMod<'f> = dyn FnMut(&mut Compound, &mut mod_api::ImplicitComponentInput<'_>) + 'f;

/// Place an item and apply its implicit components through the supplied callback.
pub fn place_with_hooks(
    saved: &Tag,
    components: &Compound,
    game_master: bool,
    defaults: Option<&Compound>,
    apply: Option<&mut ApplyMod<'_>>,
) -> (Tag, bool) {
    let Some(id) = block_entity_nbt::id(saved) else {
        return (saved.clone(), false);
    };
    let mapped = mod_mapping(&id);
    place_with_inner(saved, &id, mapped, components, game_master, defaults, apply)
}

fn place_with_inner(
    saved: &Tag,
    id: &str,
    mapped: &[(String, String)],
    components: &Compound,
    game_master: bool,
    defaults: Option<&Compound>,
    apply: Option<&mut ApplyMod<'_>>,
) -> (Tag, bool) {
    let Tag::Compound(mut tag) = saved.clone() else {
        return (saved.clone(), false);
    };
    let mut custom_data_loaded = false;
    // TypedEntityData.loadInto: saveCustomOnly, merge, loadCustomOnly when changed.
    if let Some(Tag::Compound(data)) = components.get(&JavaString::from(BLOCK_ENTITY_DATA))
        && data
            .get(&JavaString::from("id"))
            .is_some_and(|t| matches!(t, Tag::String(s) if s.to_string_lossy() == id))
        && (game_master || !OP_ONLY.contains(&id))
    {
        let custom = custom_only(saved);
        let mut merged = custom.clone();
        let mut data = data.clone();
        data.remove(&JavaString::from("id"));
        crate::data_cmd::merge_compound(&mut merged, &data);
        if merged != custom {
            for key in METADATA {
                if let Some(v) = tag.get(&JavaString::from(key)) {
                    merged.insert(key.into(), v.clone());
                }
            }
            let merged = Tag::Compound(merged);
            // A native mod's live entity supplies its own canonical id and
            // schema. Keep the merged opaque payload for that type, while
            // retaining vanilla's load/save validation for minecraft types.
            let loaded =
                canonical(&merged).or_else(|| (!id.starts_with("minecraft:")).then_some(merged));
            if let Some(Tag::Compound(loaded)) = loaded {
                tag = loaded;
                custom_data_loaded = true;
            }
        }
    }
    // applyImplicitComponents, then the rest of the patch as the block
    // entity's own components.
    let mut read = vec![BLOCK_ENTITY_DATA, "minecraft:block_state"];
    // The item's components: its patch over its own defaults.
    let get = |c: &str| match components.get(&JavaString::from(c)) {
        Some(v) => Some(v.clone()),
        None if components.contains_key(&JavaString::from(format!("!{c}").as_str())) => None,
        None => default_of(c, mapped, defaults),
    };
    let mut mapped_changed = false;
    let mut set = |key: &str, value: Option<Tag>, declared: bool| {
        if declared {
            mapped_changed |= tag.get(&JavaString::from(key)) != value.as_ref();
        }
        match value {
            Some(v) => tag.insert(key.into(), v),
            None => tag.remove(&JavaString::from(key)),
        }
    };
    for part in part_list(id, mapped) {
        match part {
            Part::Same(key, component) => {
                let declared = mapped.iter().any(|(k, c)| k == key && c == component);
                read.push(component);
                // A sign item that carries no text leaves the block's own: a content
                // sign's declared colour and glow (`createDefaultSignText`).
                let keeps_text = !declared
                    && SIGN_TEXT.contains(&component)
                    && !components.contains_key(&JavaString::from(component))
                    && !components
                        .contains_key(&JavaString::from(format!("!{component}").as_str()));
                if !keeps_text {
                    set(key, get(component), declared);
                }
            }
            Part::Items(size) => {
                read.push(CONTAINER);
                let items = container_slots(get(CONTAINER).as_ref())
                    .filter(|(slot, _)| (*slot as usize) < size)
                    .map(|(slot, mut item)| {
                        item.insert("Slot".into(), Tag::Byte(slot as i8));
                        Tag::Compound(item)
                    })
                    .collect();
                set("Items", Some(Tag::List(items)), false);
            }
            Part::Loot => {
                read.push("minecraft:container_loot");
                if let Some(loot) = get("minecraft:container_loot") {
                    set("LootTable", loot.get("loot_table").cloned(), false);
                    set("LootTableSeed", loot.get("seed").cloned(), false);
                }
            }
            Part::Waxed => {
                read.push("minecraft:waxed");
                set(
                    "is_waxed",
                    Some(Tag::Byte(i8::from(get("minecraft:waxed").is_some()))),
                    false,
                );
            }
            Part::PotItem => {
                read.push(CONTAINER);
                let first = container_slots(get(CONTAINER).as_ref()).find(|(slot, _)| *slot == 0);
                set("item", first.map(|(_, item)| Tag::Compound(item)), false);
            }
            Part::Drop(_) => {}
        }
    }
    let mut consumed = Vec::new();
    if let Some(apply) = apply {
        let before = custom_only(&Tag::Compound(tag.clone()));
        let mut data = before.clone();
        let mut input = mod_api::ImplicitComponentInput::new(components, defaults);
        apply(&mut data, &mut input);
        consumed = input.into_consumed();
        for key in METADATA {
            data.remove(&JavaString::from(key));
        }
        mapped_changed |= data != before;
        for key in before.keys() {
            tag.remove(key);
        }
        tag.extend(data);
    }
    let own: Compound = components
        .iter()
        .filter(|(k, _)| {
            let k = k.to_string_lossy();
            !k.starts_with('!') && !read.contains(&k.as_str()) && !consumed.iter().any(|c| c == &k)
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    tag.insert("components".into(), Tag::Compound(own));
    let tag = Tag::Compound(tag);
    (
        canonical(&tag).unwrap_or(tag),
        custom_data_loaded || mapped_changed,
    )
}

#[cfg(test)]
fn pick_with(
    saved: &Tag,
    id: &str,
    mapped: &[(String, String)],
    defaults: Option<&Compound>,
) -> Compound {
    pick_with_inner(saved, id, mapped, defaults, None, &[])
}

#[cfg(test)]
fn place_with(
    saved: &Tag,
    id: &str,
    mapped: &[(String, String)],
    components: &Compound,
    game_master: bool,
    defaults: Option<&Compound>,
) -> (Tag, bool) {
    place_with_inner(saved, id, mapped, components, game_master, defaults, None)
}

/// The slots of a `minecraft:container` component.
fn container_slots(container: Option<&Tag>) -> impl Iterator<Item = (i32, Compound)> + '_ {
    let list = match container {
        Some(Tag::List(list)) => list.as_slice(),
        _ => &[],
    };
    list.iter().filter_map(|entry| {
        let slot = match entry.get("slot")? {
            Tag::Int(s) => *s,
            _ => return None,
        };
        match entry.get("item")? {
            Tag::Compound(item) => Some((slot, item.clone())),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn pick_strips_only_declared_keys() {
        let saved = snbt(r#"{id:"example:cell",secret:1,other:2}"#);
        let plain = pick_with_inner(&saved, "example:cell", &[], None, None, &[]);
        assert_eq!(
            plain.get_str(BLOCK_ENTITY_DATA).unwrap().get("secret"),
            Some(&Tag::Int(1))
        );
        let stripped = pick_with_inner(&saved, "example:cell", &[], None, None, &["secret".into()]);
        let data = stripped.get_str(BLOCK_ENTITY_DATA).unwrap();
        assert_eq!(data.get("secret"), None);
        assert_eq!(data.get("other"), Some(&Tag::Int(2)));
    }

    #[test]
    fn consumed_only_component_leaves_empty_components() {
        let saved = snbt(r#"{id:"example:cell"}"#);
        let components = patch(r#"{"example:used":1}"#);
        let mut apply = |_: &mut Compound, input: &mut mod_api::ImplicitComponentInput<'_>| {
            input.get("example:used");
        };
        let (placed, _) = place_with_hooks(&saved, &components, false, None, Some(&mut apply));
        assert_eq!(
            placed.get("components"),
            Some(&Tag::Compound(Compound::new()))
        );
    }

    #[test]
    fn last_collect_operation_wins_in_pick() {
        let saved = snbt(r#"{id:"example:cell"}"#);
        let defaults = patch(r#"{"example:value":1}"#);
        let mut output = mod_api::ImplicitComponentOutput::default();
        output.remove("example:value");
        output.set("example:value", Tag::Int(2));
        let picked = pick_with_hooks(&saved, Some(&defaults), Some(&output));
        assert_eq!(picked.get_str("example:value"), Some(&Tag::Int(2)));
        assert_eq!(picked.get_str("!example:value"), None);
    }

    #[test]
    fn hook_collect_overrides_and_removes_components() {
        let saved = snbt(r#"{id:"example:cell",components:{"example:a":1,"example:b":2}}"#);
        let mut output = mod_api::ImplicitComponentOutput::default();
        output.set("example:a", Tag::Int(3));
        output.remove("example:b");
        let result = collected_components_with_hooks(&saved, Some(&output));
        assert_eq!(result.get_str("example:a"), Some(&Tag::Int(3)));
        assert_eq!(result.get_str("example:b"), None);
        let defaults = patch(r#"{"example:a":3,"example:b":2}"#);
        let picked = pick_with_hooks(&saved, Some(&defaults), Some(&output));
        assert_eq!(picked.get_str("example:a"), None);
        assert!(picked.get_str("!example:b").is_none());
        assert_eq!(picked.get_str("example:b"), None);
    }

    #[test]
    fn hook_reads_defaults_and_empty_values() {
        let saved = snbt(r#"{id:"example:cell"}"#);
        let defaults = patch(r#"{"example:default":7}"#);
        let components = patch(r#"{"example:empty":{},"example:other":4}"#);
        let mut apply = |_: &mut Compound, input: &mut mod_api::ImplicitComponentInput<'_>| {
            assert_eq!(input.get("example:default"), Some(&Tag::Int(7)));
            assert_eq!(
                input.get("example:empty"),
                Some(&Tag::Compound(Compound::new()))
            );
        };
        let (placed, _) = place_with_hooks(
            &saved,
            &components,
            false,
            Some(&defaults),
            Some(&mut apply),
        );
        let own = placed.get("components").unwrap();
        assert_eq!(own.get("example:empty"), None);
        assert_eq!(own.get("example:other"), Some(&Tag::Int(4)));
    }

    #[test]
    fn hook_reads_after_merge_and_leaves_unconsumed_components() {
        let saved = snbt(r#"{id:"example:cell",x:1,charge:1}"#);
        let components = patch(
            r#"{"minecraft:block_entity_data":{id:"example:cell",charge:2},"example:used":3,"example:other":4}"#,
        );
        let mut apply = |data: &mut Compound, input: &mut mod_api::ImplicitComponentInput<'_>| {
            assert_eq!(data.get_str("charge"), Some(&Tag::Int(2)));
            assert_eq!(input.get("example:used"), Some(&Tag::Int(3)));
            data.insert("id".into(), Tag::String("bad:id".into()));
        };
        let (placed, _) = place_with_hooks(&saved, &components, false, None, Some(&mut apply));
        assert_eq!(placed.get("id"), saved.get("id"));
        assert_eq!(
            placed.get("components").and_then(|c| c.get("example:used")),
            None
        );
        assert_eq!(
            placed
                .get("components")
                .and_then(|c| c.get("example:other")),
            Some(&Tag::Int(4))
        );
    }

    use super::*;

    fn snbt(text: &str) -> Tag {
        sunrise_core::nbt::parse_snbt(text).expect("snbt").0
    }
    fn saved(text: &str) -> Tag {
        canonical(&snbt(text)).expect("known type")
    }
    fn canon(patch: &Compound) -> String {
        crate::item_data::canon_tag(&Tag::Compound(patch.clone()))
    }

    #[test]
    fn a_native_entity_item_merges_opaque_data_without_replacing_its_identity() {
        let fresh = snbt(
            "{id:\"example:heater\",x:4,y:65,z:8,fuel:1,\
             nested:{retained:17,changed:0},components:{}}",
        );
        let Tag::Compound(patch) = snbt(
            "{\"minecraft:block_entity_data\":{id:\"example:heater\",\
             x:99,y:99,z:99,fuel:923,nested:{changed:5},opaque:[B;1,-2,3]}}",
        ) else {
            unreachable!()
        };
        let placed = place(&fresh, &patch, false);
        assert_eq!(
            placed,
            snbt(
                "{id:\"example:heater\",x:4,y:65,z:8,fuel:923,\
                 nested:{retained:17,changed:5},opaque:[B;1,-2,3],components:{}}"
            )
        );
        let Tag::Compound(other_type) =
            snbt("{\"minecraft:block_entity_data\":{id:\"example:other\",fuel:888}}")
        else {
            unreachable!()
        };
        assert_eq!(place(&fresh, &other_type, false), fresh);
        assert_eq!(place(&fresh, &pick(&placed), false), placed);
    }

    #[test]
    fn a_filled_named_chest_gives_its_items_and_name_as_components() {
        let chest = saved(
            "{id:\"minecraft:chest\",x:1,y:2,z:3,CustomName:\"Loot\",\
             Items:[{Slot:4b,id:\"minecraft:stone\",count:5}]}",
        );
        let patch = pick(&chest);
        assert_eq!(
            canon(&patch),
            crate::item_data::canon_tag(&snbt(
                "{\"minecraft:container\":[{slot:4,item:{id:\"minecraft:stone\",count:5}}],\
                 \"minecraft:custom_name\":\"Loot\"}"
            ))
        );
        // Placing it back gives the same chest.
        let empty = saved("{id:\"minecraft:chest\",x:1,y:2,z:3}");
        assert_eq!(place(&empty, &patch, false), chest);
        // An empty chest has nothing to carry.
        assert!(pick(&empty).is_empty());
    }

    #[test]
    fn a_command_block_keeps_its_command_in_block_entity_data() {
        let block = saved(
            "{id:\"minecraft:command_block\",x:0,y:0,z:0,Command:\"say hi\",auto:1b,powered:1b}",
        );
        let patch = pick(&block);
        let data = patch
            .get(&JavaString::from(BLOCK_ENTITY_DATA))
            .expect("data");
        assert_eq!(data.get("Command"), Some(&Tag::String("say hi".into())));
        assert_eq!(data.get("powered"), None);
        assert_eq!(
            data.get("id"),
            Some(&Tag::String("minecraft:command_block".into()))
        );
        // Only a player who can use game master blocks places it.
        let fresh = saved("{id:\"minecraft:command_block\",x:0,y:0,z:0}");
        assert_eq!(place(&fresh, &patch, false), fresh);
        assert_eq!(
            place(&fresh, &patch, true).get("Command"),
            Some(&Tag::String("say hi".into()))
        );
        // Data of another type is ignored.
        let chest = saved("{id:\"minecraft:chest\",x:0,y:0,z:0}");
        assert_eq!(place(&chest, &patch, true), chest);
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_block_entity_rides_its_item() {
        // The declared types are frozen once per process: install them in a fresh one.
        const CHILD: &str = "SUNRISE_TEST_MOD_BLOCK_ENTITY_ITEM";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "block_entity_item::tests::a_mod_block_entity_rides_its_item",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "test=block_entity_item::tests::a_mod_block_entity_rides_its_item exit_code={:?} category=fixture-child-failed",
                output.status.code()
            );
            return;
        }
        use crate::block_entity_types::{self, BlockEntityTypes};
        block_entity_types::install(BlockEntityTypes::new(
            [
                ("example:crate".into(), "example:crate".into()),
                ("example:tank".into(), "example:tank".into()),
            ]
            .into(),
            vec!["example:crate".into(), "example:tank".into()],
            ["example:crate".into(), "example:tank".into()],
        ))
        .unwrap();
        // A named crate: its custom name is its own component patch.
        let tank = saved(
            "{id:\"example:crate\",x:3,y:4,z:5,Fluid:\"minecraft:water\",Amount:2000,\
             components:{\"minecraft:custom_name\":\"Box\"}}",
        );
        let patch = pick(&tank);
        let data = patch
            .get(&JavaString::from(BLOCK_ENTITY_DATA))
            .expect("data");
        assert_eq!(data.get("Amount"), Some(&Tag::Int(2000)));
        assert_eq!(data.get("id"), Some(&Tag::String("example:crate".into())));
        // `saveCustomOnly`: no position and no components in the data; the
        // patch goes to the item's own components (`collectComponents`).
        assert_eq!(data.get("x"), None);
        assert_eq!(data.get("components"), None);
        assert_eq!(
            patch.get(&JavaString::from("minecraft:custom_name")),
            Some(&Tag::String("Box".into()))
        );
        let fresh = saved("{id:\"example:crate\",x:9,y:9,z:9}");
        let placed = place(&fresh, &patch, false);
        assert_eq!(placed.get("Amount"), Some(&Tag::Int(2000)));
        assert_eq!(placed.get("x"), Some(&Tag::Int(9)));
        // The item's name becomes the block entity's own component again.
        assert_eq!(
            placed
                .get("components")
                .and_then(|c| c.get("minecraft:custom_name")),
            Some(&Tag::String("Box".into()))
        );
        // An item without a patch places an empty one, as a chunk saves it.
        let mut bare = patch.clone();
        bare.remove(&JavaString::from("minecraft:custom_name"));
        assert_eq!(
            place(&fresh, &bare, false).get("components"),
            Some(&Tag::Compound(Compound::new()))
        );
        // Another type's data is ignored.
        let other = saved("{id:\"example:tank\",x:9,y:9,z:9}");
        assert_eq!(place(&other, &patch, false).get("Amount"), None);
        // An undeclared type has no saved form.
        assert_eq!(canonical(&snbt("{id:\"example:nope\",x:0,y:0,z:0}")), None);
    }

    fn mapping() -> Vec<(String, String)> {
        vec![
            ("CustomName".into(), "minecraft:custom_name".into()),
            ("Energy".into(), "test:energy".into()),
        ]
    }
    fn patch(text: &str) -> Compound {
        let Tag::Compound(c) = snbt(text) else {
            unreachable!()
        };
        c
    }
    fn get(tag: &Tag, key: &str) -> Option<Tag> {
        tag.get(key).cloned()
    }

    #[test]
    fn a_mod_types_declared_components_leave_its_data_and_override_extras() {
        let mapped = mapping();
        let cell = snbt(
            "{id:\"example:cell\",x:1,y:2,z:3,CustomName:\"Box\",Energy:7,Mode:2,\
             components:{\"minecraft:custom_name\":\"Old\",\"example:extra\":1b}}",
        );
        let collected = collected_with(&cell, "example:cell", &mapped);
        assert_eq!(
            collected.get(&JavaString::from("minecraft:custom_name")),
            Some(&Tag::String("Box".into()))
        );
        assert_eq!(
            collected.get(&JavaString::from("test:energy")),
            Some(&Tag::Int(7))
        );
        assert_eq!(
            collected.get(&JavaString::from("example:extra")),
            Some(&Tag::Byte(1))
        );
        let picked = pick_with(&cell, "example:cell", &mapped, None);
        let data = picked
            .get(&JavaString::from(BLOCK_ENTITY_DATA))
            .expect("data");
        assert_eq!(data.get("Mode"), Some(&Tag::Int(2)));
        assert_eq!(data.get("Energy"), None);
        assert_eq!(data.get("CustomName"), None);
        // A key the block entity leaves unset removes the extra component of the same name.
        let unnamed = snbt(
            "{id:\"example:cell\",x:1,y:2,z:3,\
             components:{\"minecraft:custom_name\":\"Old\"}}",
        );
        let collected = collected_with(&unnamed, "example:cell", &mapped);
        assert_eq!(
            collected.get(&JavaString::from("minecraft:custom_name")),
            None
        );
    }

    #[test]
    fn a_placed_mod_item_gives_back_declared_components_and_says_so() {
        let mapped = mapping();
        let cell = snbt("{id:\"example:cell\",x:1,y:2,z:3,CustomName:\"Box\",Energy:7,Mode:2}");
        let picked = pick_with(&cell, "example:cell", &mapped, None);
        let fresh = snbt("{id:\"example:cell\",x:9,y:9,z:9}");
        let (placed, changed) = place_with(&fresh, "example:cell", &mapped, &picked, false, None);
        assert!(changed);
        assert_eq!(get(&placed, "Energy"), Some(Tag::Int(7)));
        assert_eq!(get(&placed, "CustomName"), Some(Tag::String("Box".into())));
        assert_eq!(get(&placed, "Mode"), Some(Tag::Int(2)));
        assert_eq!(get(&placed, "x"), Some(Tag::Int(9)));
        // The declared components never stay in the block entity's own component patch.
        for component in ["minecraft:custom_name", "test:energy"] {
            assert_eq!(
                placed.get("components").and_then(|c| c.get(component)),
                None
            );
        }
        // An item with nothing declared changes nothing.
        let (same, changed) = place_with(
            &fresh,
            "example:cell",
            &mapped,
            &Compound::new(),
            false,
            None,
        );
        assert!(!changed);
        assert_eq!(get(&same, "Energy"), None);
        // Other components stay the block entity's own.
        let extra = patch("{\"example:extra\":1b,\"test:energy\":3}");
        let (placed, changed) = place_with(&fresh, "example:cell", &mapped, &extra, false, None);
        assert!(changed);
        assert_eq!(get(&placed, "Energy"), Some(Tag::Int(3)));
        assert_eq!(
            placed
                .get("components")
                .and_then(|c| c.get("example:extra")),
            Some(&Tag::Byte(1))
        );
    }

    #[test]
    fn a_prototype_default_and_a_removal_decide_a_declared_component() {
        let mapped = mapping();
        let defaults = patch("{\"test:energy\":5}");
        let fresh = snbt("{id:\"example:cell\",x:9,y:9,z:9}");
        // An item that does not set it holds the prototype's value.
        let (placed, changed) = place_with(
            &fresh,
            "example:cell",
            &mapped,
            &Compound::new(),
            false,
            Some(&defaults),
        );
        assert!(changed);
        assert_eq!(get(&placed, "Energy"), Some(Tag::Int(5)));
        // An item that removes it holds none, whatever the prototype says.
        let removed = patch("{\"!test:energy\":{}}");
        let (placed, changed) = place_with(
            &fresh,
            "example:cell",
            &mapped,
            &removed,
            false,
            Some(&defaults),
        );
        assert!(!changed);
        assert_eq!(get(&placed, "Energy"), None);
        // Picking a value equal to the prototype's leaves the patch alone.
        let same = snbt("{id:\"example:cell\",x:1,y:2,z:3,Energy:5}");
        let picked = pick_with(&same, "example:cell", &mapped, Some(&defaults));
        assert!(picked.get(&JavaString::from("test:energy")).is_none());
        let other = snbt("{id:\"example:cell\",x:1,y:2,z:3,Energy:6}");
        let picked = pick_with(&other, "example:cell", &mapped, Some(&defaults));
        assert_eq!(
            picked.get(&JavaString::from("test:energy")),
            Some(&Tag::Int(6))
        );
        let none = pick_with(&same, "example:cell", &mapped, None);
        assert_eq!(
            none.get(&JavaString::from("test:energy")),
            Some(&Tag::Int(5))
        );
    }

    #[test]
    fn vanilla_types_ignore_a_declared_mapping() {
        assert!(mod_mapping("minecraft:chest").is_empty());
        let chest = saved("{id:\"minecraft:chest\",x:1,y:2,z:3,CustomName:\"Loot\"}");
        // The vanilla parts alone decide a vanilla type: its name is still its own component.
        assert_eq!(
            collected_with(&chest, "minecraft:chest", &[]),
            collected_components(&chest)
        );
        assert_eq!(
            pick_with(&chest, "minecraft:chest", &[], None),
            pick(&chest)
        );
        assert_eq!(
            pick_with(&chest, "minecraft:chest", &[], Some(&patch("{}"))),
            pick(&chest)
        );
    }

    #[test]
    fn a_spawn_egg_reads_its_effective_entity_data() {
        use crate::items::{ItemStack, Items};
        let id = "minecraft:zombie_spawn_egg";
        let mut items = Items::default();
        std::sync::Arc::make_mut(&mut items.component_defaults).insert(
            id.into(),
            Compound::from([(
                "minecraft:entity_data".into(),
                snbt("{id:\"minecraft:zombie\"}"),
            )]),
        );
        let mut stack = ItemStack::new(id, 1);
        assert_eq!(
            item_entity_data(&stack, &items).unwrap().kind,
            "minecraft:zombie"
        );

        let removed = snbt("{\"!minecraft:entity_data\":{}}");
        (stack.damage, stack.extra) = crate::item_data::decode_components(Some(&removed));
        assert!(item_entity_data(&stack, &items).is_none());

        let custom =
            snbt("{\"minecraft:entity_data\":{id:\"minecraft:skeleton\",CustomName:\"Guard\"}}");
        (stack.damage, stack.extra) = crate::item_data::decode_components(Some(&custom));
        let data = item_entity_data(&stack, &items).unwrap();
        assert_eq!(data.kind, "minecraft:skeleton");
        assert_eq!(
            data.compound.get(&JavaString::from("CustomName")),
            Some(&Tag::String("Guard".into()))
        );
    }

    #[test]
    fn a_placed_entity_takes_the_items_custom_data_and_matching_entity_data() {
        let item = |components: &str| {
            let components = snbt(components);
            let (damage, extra) = crate::item_data::decode_components(Some(&components));
            crate::items::ItemStack {
                damage,
                extra,
                ..crate::items::ItemStack::new("minecraft:armor_stand", 1)
            }
        };
        let own = snbt("{CustomName:\"Named\",ShowArms:0b}");
        let stack = item(
            "{\"minecraft:custom_data\":{k:1b},\"minecraft:entity_data\":{id:\"minecraft:armor_stand\",ShowArms:1b}}",
        );
        let tag = stack_configured_entity(&stack, "minecraft:armor_stand", &own);
        assert_eq!(tag.get("ShowArms"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("CustomName"), Some(&Tag::String("Named".into())));
        assert_eq!(
            tag.get("data").and_then(|d| d.get("k")),
            Some(&Tag::Byte(1))
        );
        // Data of another type is not loaded; the custom data still is.
        let tag = stack_configured_entity(&stack, "minecraft:item_frame", &own);
        assert_eq!(tag.get("ShowArms"), Some(&Tag::Byte(0)));
        assert!(tag.get("data").is_some());
    }

    #[test]
    fn a_spawn_egg_data_needs_its_own_type_and_an_op_for_an_op_only_one() {
        let egg = |entity_data: &str| {
            let components = snbt(&format!("{{\"minecraft:entity_data\":{entity_data}}}"));
            let (damage, extra) = crate::item_data::decode_components(Some(&components));
            crate::items::ItemStack {
                damage,
                extra,
                ..crate::items::ItemStack::new("minecraft:zombie_spawn_egg", 1)
            }
        };
        // `entity_data` without an id names the egg's own type: applied for anyone.
        let own = egg("{NoAI:1b}");
        assert_eq!(
            spawn_egg_entity_data(&own, "minecraft:zombie", false)
                .and_then(|data| data.get("NoAI")),
            Some(&Tag::Byte(1))
        );
        // `entity_data.id` names another type: the spawned type keeps no data.
        let other = egg("{id:\"minecraft:pig\",NoAI:1b}");
        assert_eq!(
            spawn_egg_entity_data(&other, "minecraft:zombie", false),
            None
        );
        // An op-only type's data needs an op.
        assert_eq!(
            spawn_egg_entity_data(&own, "minecraft:falling_block", false),
            None
        );
        assert!(spawn_egg_entity_data(&own, "minecraft:falling_block", true).is_some());
    }

    #[test]
    fn item_data_names_its_spawn_and_op_only_types() {
        let item = |text: &str| {
            let components = snbt(&format!("{{\"minecraft:block_entity_data\":{text}}}"));
            let (damage, extra) = crate::item_data::decode_components(Some(&components));
            crate::items::ItemStack {
                damage,
                extra,
                ..crate::items::ItemStack::new("minecraft:spawner", 1)
            }
        };
        let spawner =
            item("{id:\"minecraft:mob_spawner\",SpawnData:{entity:{id:\"minecraft:zombie\"}}}");
        assert_eq!(
            spawner_entity(&spawner).as_deref(),
            Some("minecraft:zombie")
        );
        assert!(op_warning(&spawner));
        let chest = item("{id:\"minecraft:chest\",LootTable:\"x\"}");
        assert_eq!(spawner_entity(&chest), None);
        assert!(!op_warning(&chest));
    }

    /// `JukeboxBlock.setPlacedBy` looks for a `RecordItem` in the placed
    /// item's block entity data, whatever the type it names: only that key
    /// turns the box's `has_record` on.
    #[test]
    fn a_jukebox_item_with_a_record_in_its_data_says_so() {
        let jukebox = |text: &str| {
            let components = snbt(&format!("{{\"minecraft:block_entity_data\":{text}}}"));
            let (damage, extra) = crate::item_data::decode_components(Some(&components));
            crate::items::ItemStack {
                damage,
                extra,
                ..crate::items::ItemStack::new("minecraft:jukebox", 1)
            }
        };
        // A plain jukebox, and one whose data is only the type id: no record.
        assert!(!carries_record(&crate::items::ItemStack::new(
            "minecraft:jukebox",
            1
        )));
        assert!(!carries_record(&jukebox("{id:\"minecraft:jukebox\"}")));
        assert!(!carries_record(&jukebox(
            "{id:\"minecraft:jukebox\",Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}"
        )));
        // Creative's Ctrl + Pick Block on a jukebox holding a disc.
        assert!(carries_record(&jukebox(
            "{id:\"minecraft:jukebox\",RecordItem:{id:\"minecraft:music_disc_cat\",count:1}}"
        )));
        // The key alone counts: `TypedEntityData.contains` never checks the
        // type, and the state it sets is the one the block is placed as.
        assert!(carries_record(&jukebox(
            "{id:\"minecraft:chest\",RecordItem:{id:\"minecraft:music_disc_cat\",count:1}}"
        )));
    }

    #[test]
    fn a_written_sign_gives_its_text_and_wax() {
        let sign = saved(
            "{id:\"minecraft:sign\",x:0,y:0,z:0,is_waxed:1b,\
             front_text:{messages:[\"a\",\"b\",\"\",\"\"]}}",
        );
        let patch = pick(&sign);
        let keys: Vec<String> = patch.keys().map(|k| k.to_string_lossy()).collect();
        assert_eq!(keys, ["minecraft:sign_text_front", "minecraft:waxed"]);
        let fresh = saved("{id:\"minecraft:sign\",x:0,y:0,z:0}");
        assert_eq!(place(&fresh, &patch, false), sign);
    }

    /// A content sign's block entity starts with its declared colour and glow. An item with
    /// no sign text leaves them; an item with sign text replaces them.
    #[test]
    fn a_placed_sign_keeps_the_declared_text_unless_the_item_carries_text() {
        let declared = saved(
            "{id:\"minecraft:sign\",x:0,y:0,z:0,\
             front_text:{messages:[\"\",\"\",\"\",\"\"],color:\"light_blue\",has_glowing_text:1b}}",
        );
        let bare = place(&declared, &Compound::new(), false);
        let color = |tag: &Tag| tag.get("front_text").and_then(|t| t.get("color")).cloned();
        assert_eq!(color(&bare), color(&declared));
        assert_eq!(color(&bare), Some(Tag::String("light_blue".into())));

        let written = saved(
            "{id:\"minecraft:sign\",x:0,y:0,z:0,\
             front_text:{messages:[\"a\",\"\",\"\",\"\"],color:\"red\"}}",
        );
        let placed = place(&declared, &pick(&written), false);
        assert_eq!(color(&placed), Some(Tag::String("red".into())));
    }
}
