//! Vanilla 26.3 block entity NBT for every block entity type.
//!
//! [`canonical`] is `loadAdditional` followed by `saveWithFullMetadata` for each of
//! the 47 `BlockEntityType`s: it reads the fields the type reads (with vanilla's
//! defaults and clamps), drops everything else and writes the fields `saveAdditional`
//! writes (including its omit-when-empty rules). Nested codec values that Sunrise does
//! not simulate (spawner entity data, vibration listeners, trial spawner configuration,
//! vault data, sculk cursors, sign and banner components, profiles) are carried as
//! loaded. The common `BaseContainerBlockEntity` fields (`CustomName`, `lock`) and the
//! `RandomizableContainer` loot table fields are handled for every container type.
//! It reads a live save: a lectern's `Page` and a beacon's `Levels` stay as the tag has them.
//!
//! [`overlay`] merges a block entity Sunrise models (and re-encodes from its own,
//! partial state) with the NBT it was loaded from, so fields Sunrise does not model
//! survive and only what the game changed is replaced; it reads that NBT as vanilla loads it.
use sunrise_core::nbt::{Compound, Tag};

/// Whether a declared item-list path is the top-level `Items` (an empty path is).
pub fn default_items_path(path: &[String]) -> bool {
    matches!(path, [] | [_]) && path.first().is_none_or(|key| key == "Items")
}

fn put_path(map: &mut Compound, path: &[String], value: Tag) -> Result<(), Tag> {
    let Some((first, rest)) = path.split_first() else {
        return Err(value);
    };
    if rest.is_empty() {
        if map
            .get_str(first)
            .is_some_and(|existing| !matches!(existing, Tag::List(_)))
        {
            return Err(value);
        }
        map.insert(first.as_str().into(), value);
        return Ok(());
    }
    if map.get_str(first).is_none() {
        map.insert(first.as_str().into(), Tag::Compound(Compound::new()));
    }
    match map.get_str_mut(first) {
        Some(Tag::Compound(child)) => put_path(child, rest, value),
        _ => Err(value),
    }
}

fn take_path(map: &mut Compound, path: &[String]) -> Option<Tag> {
    let (first, rest) = path.split_first()?;
    if rest.is_empty() {
        return matches!(map.get_str(first), Some(Tag::List(_)))
            .then(|| map.remove_str(first))
            .flatten();
    }
    let Some(Tag::Compound(child)) = map.get_str_mut(first) else {
        return None;
    };
    let taken = take_path(child, rest);
    if taken.is_some() && child.is_empty() {
        map.remove_str(first);
    }
    taken
}

/// The keys leading to a container's list: the declared path, or the top-level `Items`.
fn items_keys(path: &[String]) -> std::borrow::Cow<'_, [String]> {
    match path {
        [] => vec!["Items".to_string()].into(),
        path => path.into(),
    }
}

/// Remove an empty list at a container's `path`, and the compounds that removal leaves empty.
pub fn drop_empty_items(map: &mut Compound, path: &[String]) {
    let keys = items_keys(path);
    let mut at = &*map;
    let Some((leaf, parents)) = keys.split_last() else {
        return;
    };
    for key in parents {
        let Some(Tag::Compound(child)) = at.get_str(key) else {
            return;
        };
        at = child;
    }
    if matches!(at.get_str(leaf), Some(Tag::List(list)) if list.is_empty()) {
        take_path(map, &keys);
    }
}

/// Put an empty list `from` holds at a container's `path` into `to` as well.
pub fn carry_empty_items(from: &Compound, to: &mut Compound, path: &[String]) {
    let keys = items_keys(path);
    let Some((leaf, parents)) = keys.split_last() else {
        return;
    };
    let mut at = from;
    for key in parents {
        let Some(Tag::Compound(child)) = at.get_str(key) else {
            return;
        };
        at = child;
    }
    if matches!(at.get_str(leaf), Some(Tag::List(list)) if list.is_empty()) {
        // A blocked path holds no list to carry.
        let _ = put_path(to, &keys, Tag::List(Vec::new()));
    }
}

/// Save form: move the engine's top-level `Items` list (any other tag is the mod's own) to the declared nested `path`, beside that
/// compound's other fields. A path blocked by a non-compound or a non-list leaf keeps the top-level list (nothing is
/// lost) and returns false.
pub fn nest_items(map: &mut Compound, path: &[String]) -> bool {
    if default_items_path(path) {
        return true;
    }
    if !matches!(map.get_str("Items"), Some(Tag::List(_))) {
        return true;
    }
    let Some(items) = map.remove_str("Items") else {
        return true;
    };
    match put_path(map, path, items) {
        Ok(()) => true,
        Err(items) => {
            map.insert("Items".into(), items);
            false
        }
    }
}

/// Load form: lift the list (never another tag) at the declared nested `path` to the top-level `Items`, replacing a
/// stale top-level list and dropping compounds it leaves empty. Without a nested list — or when
/// the nested list is empty beside a non-empty legacy top-level `Items` — the legacy list stays
/// and moves to `path` on the next save.
pub fn lift_items(map: &mut Compound, path: &[String]) {
    if default_items_path(path) {
        return;
    }
    if let Some(items) = take_path(map, path) {
        let keep_legacy = matches!(&items, Tag::List(list) if list.is_empty())
            && matches!(map.get_str("Items"), Some(Tag::List(legacy)) if !legacy.is_empty());
        if !keep_legacy {
            map.insert("Items".into(), items);
        }
    }
}

/// `keepPacked` as the source saved it: a packed record stays packed.
fn keep_packed(tag: &Tag) -> Tag {
    Tag::Byte(i8::from(flag(tag.get("keepPacked")).unwrap_or(false)))
}

/// The unsigned-byte slot addressed by a saved `Items` row, if it names one.
pub fn saved_item_slot(entry: &Tag) -> Option<usize> {
    crate::nbt_value::number(entry.get("Slot"))
        .filter(|slot| (-128..=255).contains(slot))
        .map(|slot| usize::from(slot as u8))
}

/// Encode an `Items` row's slot as vanilla's `ItemStackWithSlot.CODEC` does: an unsigned
/// byte, so `0..=255`; None for a larger index, which no container holds.
pub fn item_slot_tag(slot: usize) -> Option<Tag> {
    u8::try_from(slot).ok().map(|byte| Tag::Byte(byte as i8))
}

fn string(s: &str) -> Tag {
    Tag::String(s.into())
}
fn text(tag: Option<&Tag>) -> Option<String> {
    match tag {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    }
}
/// `CompoundTag.getIntOr`: any numeric tag (floats floor).
fn int(tag: Option<&Tag>) -> Option<i32> {
    Some(match tag? {
        Tag::Byte(v) => i32::from(*v),
        Tag::Short(v) => i32::from(*v),
        Tag::Int(v) => *v,
        Tag::Long(v) => *v as i32,
        Tag::Float(b) => f32::from_bits(*b).floor() as i32,
        Tag::Double(b) => f64::from_bits(*b).floor() as i32,
        _ => return None,
    })
}
/// `CompoundTag.getLongOr`: a float truncates and a double floors.
fn long(tag: Option<&Tag>) -> Option<i64> {
    Some(match tag? {
        Tag::Long(v) => *v,
        Tag::Float(b) => f32::from_bits(*b) as i64,
        Tag::Double(b) => f64::from_bits(*b).floor() as i64,
        other => i64::from(int(Some(other))?),
    })
}
fn float(tag: Option<&Tag>) -> Option<f32> {
    Some(match tag? {
        Tag::Float(b) => f32::from_bits(*b),
        Tag::Double(b) => f64::from_bits(*b) as f32,
        Tag::Long(v) => *v as f32,
        other => int(Some(other))? as f32,
    })
}
/// `TagValueInput.getBooleanOr`: a number is true when its byte value is not 0.
fn flag(tag: Option<&Tag>) -> Option<bool> {
    Some(int(tag)? as i8 != 0)
}
/// `Codec.BOOL` through `NbtOps.getBooleanValue`: a number is true when it
/// is not 0 as a whole (`doubleValue() != 0`), unlike `getBooleanOr`.
fn codec_flag(tag: Option<&Tag>) -> Option<bool> {
    Some(float(tag)? != 0.0)
}
fn boolean(v: bool) -> Tag {
    Tag::Byte(i8::from(v))
}
fn f32_tag(v: f32) -> Tag {
    Tag::Float(v.to_bits())
}

/// `TheEndGatewayBlockEntity.loadAdditional`: BlockPos.CODEC and Level.isInSpawnableBounds.
pub fn gateway_exit(tag: &Tag) -> Option<[i32; 3]> {
    let Tag::IntArray(v) = tag else { return None };
    let p: [i32; 3] = v.as_slice().try_into().ok()?;
    ((-30_000_000..30_000_000).contains(&p[0])
        && (-20_000_000..20_000_000).contains(&p[1])
        && (-30_000_000..30_000_000).contains(&p[2]))
    .then_some(p)
}

/// What a block entity reads and writes, in `saveAdditional` order.
struct Fields<'a> {
    input: &'a Tag,
    out: Compound,
    stack: &'a dyn Fn(&Tag) -> Option<Tag>,
}
impl<'a> Fields<'a> {
    /// Every key of `tag` but the metadata the tail of `canonical` writes.
    fn custom(&mut self, tag: &Tag) {
        if let Tag::Compound(c) = tag {
            for (k, v) in c {
                let key = k.to_string_lossy();
                if !matches!(
                    key.as_str(),
                    "id" | "x" | "y" | "z" | "keepPacked" | "components"
                ) {
                    self.out.insert(k.clone(), v.clone());
                }
            }
        }
    }
    fn put(&mut self, key: &str, value: Tag) {
        self.out.insert(key.into(), value);
    }
    fn int(&mut self, key: &str, default: i32) {
        let v = int(self.input.get(key)).unwrap_or(default);
        self.put(key, Tag::Int(v));
    }
    fn int_clamped(&mut self, key: &str, default: i32, min: i32, max: i32) {
        let v = int(self.input.get(key)).unwrap_or(default).clamp(min, max);
        self.put(key, Tag::Int(v));
    }
    fn short(&mut self, key: &str, default: i16) {
        let v = int(self.input.get(key)).map_or(default, |v| v as i16);
        self.put(key, Tag::Short(v));
    }
    fn long(&mut self, key: &str, default: i64) {
        let v = long(self.input.get(key)).unwrap_or(default);
        self.put(key, Tag::Long(v));
    }
    fn float(&mut self, key: &str, default: f32) {
        let v = float(self.input.get(key)).unwrap_or(default);
        self.put(key, f32_tag(v));
    }
    fn flag(&mut self, key: &str, default: bool) {
        let v = flag(self.input.get(key)).unwrap_or(default);
        self.put(key, boolean(v));
    }
    fn string(&mut self, key: &str, default: &str) {
        let v = text(self.input.get(key)).unwrap_or_else(|| default.to_owned());
        self.put(key, string(&v));
    }
    /// An optional value written as loaded, when it has the expected shape.
    fn keep(&mut self, key: &str, valid: impl Fn(&Tag) -> bool) {
        if let Some(t) = self.input.get(key).filter(|t| valid(t)) {
            self.put(key, t.clone());
        }
    }
    fn keep_compound(&mut self, key: &str) {
        self.keep(key, |t| matches!(t, Tag::Compound(_)));
    }
    /// A compound that is always written (`default` when absent).
    fn compound_or(&mut self, key: &str, default: Compound) {
        let v = match self.input.get(key) {
            Some(Tag::Compound(c)) => c.clone(),
            _ => default,
        };
        self.put(key, Tag::Compound(v));
    }
    /// An optional text component (`storeNullable("CustomName", ComponentSerialization.CODEC)`).
    fn component(&mut self, key: &str) {
        if let Some(c) = self.input.get(key).and_then(component) {
            self.put(key, c);
        }
    }
    /// `LockCode.addToTag`.
    fn lock(&mut self) {
        self.keep_compound("lock");
    }
    /// `BaseContainerBlockEntity`: the custom name and the lock.
    fn base_container(&mut self) {
        self.lock();
        self.component("CustomName");
    }
    /// `RandomizableContainer.tryLoadLootTable` / `trySaveLootTable`; true when the
    /// block entity has a loot table (and so saves no items).
    fn loot_table(&mut self) -> bool {
        let Some(table) =
            text(self.input.get("LootTable")).and_then(|id| crate::identifier::normalize_id(&id))
        else {
            return false;
        };
        self.put("LootTable", string(&table));
        let seed = long(self.input.get("LootTableSeed")).unwrap_or(0);
        if seed != 0 {
            self.put("LootTableSeed", Tag::Long(seed));
        }
        true
    }
    /// `ContainerHelper.loadAllItems` + `saveAllItems`.
    fn items(&mut self, size: usize, also_when_empty: bool) {
        let items = items(self.input.get("Items"), size, self.stack);
        if !items.is_empty() || also_when_empty {
            self.put("Items", Tag::List(items));
        }
    }
    /// A container: loot table or items.
    fn container(&mut self, size: usize, also_when_empty: bool) {
        if !self.loot_table() {
            self.items(size, also_when_empty);
        }
    }
    /// An optional `ItemStack` (`RecordItem`, `Book`, `item`).
    fn item(&mut self, key: &str) -> bool {
        match self.input.get(key).and_then(self.stack) {
            Some(item) => {
                self.put(key, item);
                true
            }
            None => false,
        }
    }
}

/// `ComponentSerialization.CODEC` on loaded NBT: a literal without style is a plain
/// string; anything else is kept as loaded.
pub fn component(tag: &Tag) -> Option<Tag> {
    match tag {
        Tag::String(_) | Tag::List(_) => Some(tag.clone()),
        Tag::Compound(c) => {
            if c.len() == 1
                && let Some(t @ Tag::String(_)) = c.get_str("text")
            {
                return Some(t.clone());
            }
            Some(tag.clone())
        }
        _ => None,
    }
}

/// `ItemStack.CODEC`: `id`, `count` (1..=99, default 1) and a non-empty `components`
/// patch kept as loaded. None for the empty stack and for invalid stacks.
pub fn stack(tag: &Tag) -> Option<Tag> {
    let id = text(tag.get("id"))?;
    if id.is_empty() || id == "minecraft:air" {
        return None;
    }
    let count = int(tag.get("count")).unwrap_or(1);
    if !(1..=99).contains(&count) {
        return None;
    }
    let mut out = vec![("id", string(&id)), ("count", Tag::Int(count))];
    if let Some(c @ Tag::Compound(map)) = tag.get("components")
        && !map.is_empty()
    {
        out.push(("components", c.clone()));
    }
    Some(Tag::compound(out))
}
/// `ItemStackTemplate.CODEC`: an item id or `{id, count?, components?}`.
/// Encoding uses the primary record form, including for a bare item id.
fn template(tag: &Tag) -> Option<Tag> {
    match tag {
        Tag::String(_) => Some(Tag::compound([("id", tag.clone())])),
        Tag::Compound(_) => {
            let mut out = vec![("id", string(&text(tag.get("id"))?))];
            if let Some(count) = int(tag.get("count")).filter(|c| *c != 1) {
                out.push(("count", Tag::Int(count)));
            }
            if let Some(c @ Tag::Compound(map)) = tag.get("components")
                && !map.is_empty()
            {
                out.push(("components", c.clone()));
            }
            Some(Tag::compound(out))
        }
        _ => None,
    }
}
/// `ItemStackWithSlot` entries of a container of `size` slots, by ascending slot.
fn items(tag: Option<&Tag>, size: usize, stack: &dyn Fn(&Tag) -> Option<Tag>) -> Vec<Tag> {
    let mut slots: Vec<Option<Tag>> = vec![None; size];
    if let Some(Tag::List(list)) = tag {
        for entry in list {
            let (Some(slot), Some(item)) = (int(entry.get("Slot")), stack(entry)) else {
                continue;
            };
            if (0..size as i32).contains(&slot) {
                slots[slot as usize] = Some(item);
            }
        }
    }
    slots
        .into_iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let Tag::Compound(mut c) = item? else {
                return None;
            };
            c.insert("Slot".into(), Tag::Byte(i as i8));
            Some(Tag::Compound(c))
        })
        .collect()
}
fn int_array(tag: Option<&Tag>) -> Option<&Vec<i32>> {
    match tag {
        Some(Tag::IntArray(v)) => Some(v),
        _ => None,
    }
}
/// A saved `BlockPos` (`[I; x, y, z]`).
fn is_pos(tag: &Tag) -> bool {
    matches!(tag, Tag::IntArray(v) if v.len() == 3)
}
/// The default `SignText`: four empty lines, black, not glowing.
fn empty_sign_side() -> Tag {
    Tag::compound([
        ("messages", Tag::List(vec![string(""); 4])),
        ("color", string("black")),
        ("has_glowing_text", boolean(false)),
    ])
}
/// The loaded `SignText` of one side, or the empty text.
pub fn sign_side(tag: Option<&Tag>) -> Tag {
    // `SignText.DIRECT_CODEC`: `messages` is a component list (an entry that
    // fails is dropped, `ListCodec`'s partial result) cut to 4 lines by
    // `Util.fixedSize`. Fewer than 4 valid lines fail the side, and
    // `SignBlockEntity.loadAdditional` then loads an empty one; more keep the
    // first 4 with the side's colour and glow.
    let lines: Option<Vec<Tag>> = match tag.and_then(|t| t.get("messages")) {
        Some(Tag::List(list)) => {
            let lines: Vec<Tag> = list.iter().filter_map(component).take(4).collect();
            (lines.len() == 4).then_some(lines)
        }
        _ => None,
    };
    let Some(messages) = lines else {
        return empty_sign_side();
    };
    let mut out = vec![
        ("messages", Tag::List(messages)),
        (
            "color",
            string(
                &tag.and_then(|t| text(t.get("color")))
                    .unwrap_or_else(|| "black".into()),
            ),
        ),
        (
            "has_glowing_text",
            boolean(
                tag.and_then(|t| codec_flag(t.get("has_glowing_text")))
                    .unwrap_or(false),
            ),
        ),
    ];
    if let Some(filtered @ Tag::List(list)) = tag.and_then(|t| t.get("filtered_messages"))
        && list.len() == 4
    {
        out.push(("filtered_messages", filtered.clone()));
    }
    Tag::compound(out)
}

/// The id of a block entity compound.
pub fn id(tag: &Tag) -> Option<String> {
    text(tag.get("id"))
}

/// Every `BlockEntityType` id this module knows.
pub const TYPES: [&str; 47] = [
    "minecraft:furnace",
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:ender_chest",
    "minecraft:jukebox",
    "minecraft:dispenser",
    "minecraft:dropper",
    "minecraft:sign",
    "minecraft:hanging_sign",
    "minecraft:mob_spawner",
    "minecraft:creaking_heart",
    "minecraft:piston",
    "minecraft:brewing_stand",
    "minecraft:enchanting_table",
    "minecraft:end_portal",
    "minecraft:beacon",
    "minecraft:skull",
    "minecraft:daylight_detector",
    "minecraft:hopper",
    "minecraft:comparator",
    "minecraft:banner",
    "minecraft:structure_block",
    "minecraft:end_gateway",
    "minecraft:command_block",
    "minecraft:shulker_box",
    "minecraft:conduit",
    "minecraft:barrel",
    "minecraft:smoker",
    "minecraft:blast_furnace",
    "minecraft:lectern",
    "minecraft:bell",
    "minecraft:jigsaw",
    "minecraft:campfire",
    "minecraft:beehive",
    "minecraft:sculk_sensor",
    "minecraft:calibrated_sculk_sensor",
    "minecraft:sculk_catalyst",
    "minecraft:sculk_shrieker",
    "minecraft:chiseled_bookshelf",
    "minecraft:shelf",
    "minecraft:brushable_block",
    "minecraft:decorated_pot",
    "minecraft:crafter",
    "minecraft:trial_spawner",
    "minecraft:vault",
    "minecraft:test_block",
    "minecraft:test_instance_block",
];
/// The two types added after the ones above in 26.3.
pub const NEWEST: [&str; 2] = ["minecraft:copper_golem_statue", "minecraft:potent_sulfur"];

/// Whether `id` is in the `minecraft:block_entity_type` registry: one of
/// vanilla's, or one a mod declared.
pub fn is_known_type(id: &str) -> bool {
    TYPES.iter().chain(&NEWEST).any(|k| *k == id) || crate::block_entity_types::declared(id)
}

/// `tag`, a live block entity's save with `id`, `x`, `y`, `z`, as vanilla writes it; else None.
pub fn canonical(tag: &Tag) -> Option<Tag> {
    canonical_with_stack(tag, &stack, None).map(Tag::Compound)
}

/// Canonical block entity fields with the caller's saved-stack codec.
/// Only actual stack fields use this codec; templates and opaque metadata stay intact.
/// A save snapshot may carry already-encoded live items alongside pending loot.
pub fn canonical_with_stack(
    tag: &Tag,
    stack: &dyn Fn(&Tag) -> Option<Tag>,
    live_items: Option<Tag>,
) -> Option<Compound> {
    saved_fields(tag, stack, live_items, Origin::Live)
}

/// Where the tag [`saved_fields`] reads comes from.
#[derive(Clone, Copy)]
enum Origin {
    /// A live block entity's save, whose `Page` and `Levels` are kept as they are.
    Live,
    /// Disk: vanilla loads it into a new block entity, which is then saved.
    Disk,
}

/// [`canonical_with_stack`] of a tag from `origin`.
fn saved_fields(
    tag: &Tag,
    stack: &dyn Fn(&Tag) -> Option<Tag>,
    live_items: Option<Tag>,
    origin: Origin,
) -> Option<Compound> {
    let id = id(tag)?;
    let (x, y, z) = (int(tag.get("x"))?, int(tag.get("y"))?, int(tag.get("z"))?);
    let mut f = Fields {
        input: tag,
        out: Compound::new(),
        stack,
    };
    // A mod's type: its own fields as loaded (`saveAdditional`), its component patch (empty
    // when it has none), the position and `keepPacked`, as a block entity is saved in a chunk.
    if crate::block_entity_types::declared(&id) {
        f.custom(tag);
        let mut out = f.out;
        out.insert(
            "components".into(),
            match tag.get("components") {
                Some(c @ Tag::Compound(_)) => c.clone(),
                _ => Tag::Compound(Compound::new()),
            },
        );
        write_metadata(&mut out, &id, [x, y, z]);
        out.insert("keepPacked".into(), keep_packed(tag));
        return Some(out);
    }
    match id.as_str() {
        "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => {
            f.base_container();
            f.int("cooking_time_spent", 0);
            f.int("cooking_total_time", 0);
            f.int("lit_time_remaining", 0);
            f.int("lit_total_time", 0);
            f.float("speed_multiplier", 1.0);
            f.items(3, true);
            let used: Compound = match tag.get("RecipesUsed") {
                Some(Tag::Compound(c)) => c
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), Tag::Int(int(Some(v))?))))
                    .collect(),
                _ => Compound::new(),
            };
            f.put("RecipesUsed", Tag::Compound(used));
        }
        "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:barrel" => {
            f.base_container();
            f.container(27, true);
        }
        "minecraft:dispenser" | "minecraft:dropper" => {
            f.base_container();
            f.container(9, true);
        }
        "minecraft:hopper" => {
            f.base_container();
            f.container(5, true);
            f.int("TransferCooldown", -1);
        }
        "minecraft:shulker_box" => {
            f.base_container();
            f.container(27, false);
        }
        "minecraft:crafter" => {
            f.base_container();
            f.int("crafting_ticks_remaining", 0);
            f.container(9, true);
            let disabled: Vec<i32> = int_array(tag.get("disabled_slots"))
                .map(|v| v.iter().copied().filter(|s| (0..9).contains(s)).collect())
                .unwrap_or_default();
            // `addDisabledSlots`: the slots whose container data is 1, ascending.
            let mut slots = disabled;
            slots.sort_unstable();
            slots.dedup();
            f.put("disabled_slots", Tag::IntArray(slots));
            f.put(
                "triggered",
                Tag::Int(int(tag.get("triggered")).unwrap_or(0)),
            );
        }
        "minecraft:ender_chest"
        | "minecraft:end_portal"
        | "minecraft:daylight_detector"
        | "minecraft:bell"
        | "minecraft:conduit"
        | "minecraft:copper_golem_statue" => {
            if id == "minecraft:conduit" {
                f.keep("Target", |t| matches!(t, Tag::IntArray(v) if v.len() == 4));
            }
        }
        "minecraft:end_gateway" => {
            f.long("Age", 0);
            f.keep("exit_portal", |t| gateway_exit(t).is_some());
            if flag(tag.get("ExactTeleport")) == Some(true) {
                f.put("ExactTeleport", boolean(true));
            }
        }
        "minecraft:jukebox" => {
            let has_song = f.item("RecordItem");
            if has_song
                && let Some(ticks) = tag
                    .get("ticks_since_song_started")
                    .and_then(|t| long(Some(t)))
                && let Some(Tag::Compound(c)) = f.out.get_str("RecordItem")
                && is_record(c)
            {
                f.put("ticks_since_song_started", Tag::Long(ticks));
            }
        }
        "minecraft:sign" | "minecraft:hanging_sign" => {
            if flag(tag.get("allow_op_features")) == Some(true) {
                f.put("allow_op_features", boolean(true));
            }
            f.put("front_text", sign_side(tag.get("front_text")));
            f.put("back_text", sign_side(tag.get("back_text")));
            f.flag("is_waxed", false);
        }
        "minecraft:mob_spawner" => {
            f.short("Delay", 20);
            f.short("MinSpawnDelay", 200);
            f.short("MaxSpawnDelay", 800);
            f.short("SpawnCount", 4);
            f.short("MaxNearbyEntities", 6);
            f.short("RequiredPlayerRange", 16);
            f.short("SpawnRange", 4);
            f.keep_compound("SpawnData");
            let potentials = match tag.get("SpawnPotentials") {
                Some(t @ Tag::List(_)) => t.clone(),
                _ => match f.out.get_str("SpawnData") {
                    Some(data) => Tag::List(vec![Tag::compound([
                        ("data", data.clone()),
                        ("weight", Tag::Int(1)),
                    ])]),
                    None => Tag::List(Vec::new()),
                },
            };
            f.put("SpawnPotentials", potentials);
        }
        "minecraft:creaking_heart" => {
            f.keep(
                "creaking",
                |t| matches!(t, Tag::IntArray(v) if v.len() == 4),
            );
        }
        "minecraft:piston" => {
            f.put(
                "blockState",
                match tag.get("blockState") {
                    Some(t @ (Tag::String(_) | Tag::Compound(_))) => t.clone(),
                    _ => string("minecraft:air"),
                },
            );
            // Direction.LEGACY_ID_CODEC: the 3D data value as a byte.
            f.put(
                "facing",
                Tag::Byte(int(tag.get("facing")).unwrap_or(0) as i8),
            );
            f.float("progress", 0.0);
            f.flag("extending", false);
            f.flag("source", false);
        }
        "minecraft:brewing_stand" => {
            f.base_container();
            f.int("BrewTime", 0);
            f.int("total_brew_time", 400);
            f.items(5, true);
            f.int("Fuel", 0);
            f.int("total_fuel", 20);
            f.float("speed_multiplier", 1.0);
        }
        "minecraft:enchanting_table" => f.component("CustomName"),
        "minecraft:beacon" => {
            for key in ["primary_effect", "secondary_effect"] {
                if let Some(effect) = text(tag.get(key)) {
                    f.put(key, string(&effect));
                }
            }
            // Never loaded: the next eligible 80-tick update with beam sections sets `Levels`.
            match origin {
                Origin::Live => f.int("Levels", 0),
                Origin::Disk => f.put("Levels", Tag::Int(0)),
            }
            f.component("CustomName");
            f.lock();
        }
        "minecraft:skull" => {
            f.keep("profile", |t| {
                matches!(t, Tag::Compound(_) | Tag::String(_))
            });
            if let Some(sound) = text(tag.get("note_block_sound")) {
                f.put("note_block_sound", string(&sound));
            }
            f.component("custom_name");
        }
        "minecraft:comparator" => f.int("OutputSignal", 0),
        "minecraft:banner" => {
            if let Some(patterns @ Tag::List(list)) = tag.get("patterns")
                && !list.is_empty()
            {
                f.put("patterns", patterns.clone());
            }
            f.component("CustomName");
        }
        "minecraft:structure_block" => {
            f.string("name", "");
            f.string("author", "");
            f.string("metadata", "");
            f.int_clamped("posX", 0, -48, 48);
            f.int_clamped("posY", 1, -48, 48);
            f.int_clamped("posZ", 0, -48, 48);
            f.int_clamped("sizeX", 0, 0, 48);
            f.int_clamped("sizeY", 0, 0, 48);
            f.int_clamped("sizeZ", 0, 0, 48);
            f.string("rotation", "NONE");
            f.string("mirror", "NONE");
            f.string("mode", "DATA");
            f.flag("ignoreEntities", true);
            f.flag("strict", false);
            f.flag("powered", false);
            f.flag("showair", false);
            f.flag("showboundingbox", true);
            f.float("integrity", 1.0);
            f.long("seed", 0);
        }
        "minecraft:command_block" => {
            f.string("Command", "");
            f.int("SuccessCount", 0);
            f.component("CustomName");
            let track = flag(tag.get("TrackOutput")).unwrap_or(true);
            f.put("TrackOutput", boolean(track));
            if track {
                f.component("LastOutput");
            }
            let update = flag(tag.get("UpdateLastExecution")).unwrap_or(true);
            f.put("UpdateLastExecution", boolean(update));
            if update && let Some(last) = long(tag.get("LastExecution")).filter(|l| *l != -1) {
                f.put("LastExecution", Tag::Long(last));
            }
            f.flag("powered", false);
            f.flag("conditionMet", false);
            f.flag("auto", false);
        }
        "minecraft:lectern" => {
            if f.item("Book") {
                match origin {
                    // `setBook` sets page 0 even for a book with no pages, and saves it.
                    Origin::Live => f.int("Page", 0),
                    Origin::Disk => {
                        // `loadAdditional`: `Mth.clamp(Page, 0, getPageCount(book) - 1)`.
                        let pages = f.out.get(&"Book".into()).map_or(0, book_pages);
                        let page = int(tag.get("Page")).unwrap_or(0).max(0).min(pages - 1);
                        f.put("Page", Tag::Int(page));
                    }
                }
            }
        }
        "minecraft:jigsaw" => {
            f.string("name", "minecraft:empty");
            f.string("target", "minecraft:empty");
            f.string("pool", "minecraft:empty");
            f.string("final_state", "minecraft:air");
            f.string("joint", "rollable");
            f.int("placement_priority", 0);
            f.int("selection_priority", 0);
        }
        "minecraft:campfire" => {
            f.items(4, true);
            for key in ["CookingTimes", "CookingTotalTimes"] {
                let mut times = [0; 4];
                if let Some(v) = int_array(tag.get(key)) {
                    for (slot, t) in times.iter_mut().zip(v) {
                        *slot = *t;
                    }
                }
                f.put(key, Tag::IntArray(times.to_vec()));
            }
        }
        "minecraft:beehive" => {
            let bees = match tag.get("bees") {
                Some(Tag::List(list)) => list
                    .iter()
                    .filter_map(|bee| {
                        let data = bee
                            .get("entity_data")
                            .filter(|d| matches!(d, Tag::Compound(_)))?;
                        Some(Tag::compound([
                            ("entity_data", data.clone()),
                            ("ticks_in_hive", Tag::Int(int(bee.get("ticks_in_hive"))?)),
                            (
                                "min_ticks_in_hive",
                                Tag::Int(int(bee.get("min_ticks_in_hive"))?),
                            ),
                        ]))
                    })
                    .collect(),
                _ => Vec::new(),
            };
            f.put("bees", Tag::List(bees));
            f.keep("flower_pos", is_pos);
        }
        "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
            f.int("last_vibration_frequency", 0);
            f.compound_or("listener", listener());
        }
        "minecraft:sculk_shrieker" => {
            f.int("warning_level", 0);
            f.compound_or("listener", listener());
        }
        "minecraft:sculk_catalyst" => {
            let cursors = match tag.get("cursors") {
                Some(t @ Tag::List(_)) => t.clone(),
                _ => Tag::List(Vec::new()),
            };
            f.put("cursors", cursors);
        }
        "minecraft:chiseled_bookshelf" => {
            f.items(6, true);
            f.int("last_interacted_slot", -1);
        }
        "minecraft:shelf" => {
            f.items(3, true);
            f.flag("align_items_to_bottom", false);
        }
        "minecraft:brushable_block" => {
            if !f.loot_table() {
                f.item("item");
            }
        }
        "minecraft:decorated_pot" => {
            if let Some(Tag::Compound(sherds)) = tag.get("sherds") {
                let kept: Compound = ["back", "left", "right", "front"]
                    .iter()
                    .filter_map(|side| {
                        Some(((*side).into(), template(sherds.get(&(*side).into())?)?))
                    })
                    .collect();
                if !kept.is_empty() {
                    f.put("sherds", Tag::Compound(kept));
                }
            }
            if !f.loot_table() {
                f.item("item");
            }
        }
        "minecraft:trial_spawner" => {
            // `TrialSpawnerStateData.Packed` and `FullConfig`: every key is optional
            // and defaulted by vanilla; they are kept as loaded. No `spawn_data` is
            // added: an absent one loads as Optional.empty and is not stored, and
            // an empty entity would keep the spawner from ever picking a mob.
            f.custom(tag);
        }
        "minecraft:vault" => {
            // `VaultConfig.DEFAULT` (when the config is absent): the trial key and the
            // default reward table, which is not saved.
            f.compound_or(
                "config",
                [(
                    "key_item".into(),
                    Tag::compound([
                        ("count", Tag::Int(1)),
                        ("id", string("minecraft:trial_key")),
                    ]),
                )]
                .into_iter()
                .collect(),
            );
            f.compound_or("shared_data", Compound::new());
            f.compound_or("server_data", Compound::new());
        }
        "minecraft:test_block" => {
            f.string("mode", "fail");
            f.string("message", "");
            f.flag("powered", false);
        }
        "minecraft:test_instance_block" => {
            f.compound_or(
                "data",
                [
                    ("ignore_entities".into(), boolean(false)),
                    ("rotation".into(), string("none")),
                    ("size".into(), Tag::IntArray(vec![0, 0, 0])),
                    ("status".into(), string("cleared")),
                ]
                .into_iter()
                .collect(),
            );
            if let Some(errors @ Tag::List(list)) = tag.get("errors")
                && !list.is_empty()
            {
                f.put("errors", errors.clone());
            }
        }
        "minecraft:potent_sulfur" => f.int("countdown", -1),
        _ => return None,
    }
    let mut out = f.out;
    if let Some(items) = live_items {
        out.insert("Items".into(), items);
    }
    out.insert(
        "components".into(),
        match tag.get("components") {
            Some(c @ Tag::Compound(_)) => c.clone(),
            _ => Tag::Compound(Compound::new()),
        },
    );
    write_metadata(&mut out, &id, [x, y, z]);
    out.insert("keepPacked".into(), keep_packed(tag));
    Some(out)
}

/// `BlockEntity.saveMetadata`, after the caller has written additional fields and components.
pub fn write_metadata(out: &mut Compound, id: &str, pos: [i32; 3]) {
    out.insert("id".into(), string(id));
    for (key, v) in ["x", "y", "z"].into_iter().zip(pos) {
        out.insert(key.into(), Tag::Int(v));
    }
}

/// `VibrationSystem.Data` for a sensor with no pending vibration.
fn listener() -> Compound {
    [
        ("event_delay".into(), Tag::Int(0)),
        ("selector".into(), Tag::compound([("tick", Tag::Long(-1))])),
    ]
    .into_iter()
    .collect()
}
/// `LecternBlockEntity.getPageCount`: written content's pages, else writable content's, else 0.
fn book_pages(book: &Tag) -> i32 {
    let components = book.get("components");
    let content = [
        "minecraft:written_book_content",
        "minecraft:writable_book_content",
    ]
    .into_iter()
    .find_map(|key| components?.get(key));
    match content.and_then(|content| content.get("pages")) {
        Some(Tag::List(pages)) => pages.len() as i32,
        _ => 0,
    }
}
/// Whether a stack plays a song (`JukeboxSong.fromStack`): a music disc or an item
/// with the `jukebox_playable` component.
fn is_record(item: &Compound) -> bool {
    let id = match item.get_str("id") {
        Some(Tag::String(s)) => s.to_string_lossy(),
        _ => return false,
    };
    id.starts_with("minecraft:music_disc_")
        || matches!(item.get_str("components"), Some(Tag::Compound(c)) if c.contains_key(&"minecraft:jukebox_playable".into()))
}

/// Three-way merge of a block entity: `original` is the NBT it was loaded from,
/// `loaded` what Sunrise encodes right after decoding it, and `current` what Sunrise
/// encodes now. Whatever the game left unchanged since loading keeps its original
/// form (including the detail Sunrise does not model, such as styled text), what it
/// changed takes the current value, and keys Sunrise never models stay. The outer
/// table follows the live writer; unchanged values keep their original tables.
/// A slotless mod's `Items` field is payload, not inventory: the current value
/// (or its absence) is authoritative, including the order of any list it holds.
/// An unchanged number field is saved as vanilla saves the loaded block entity
/// (`original` loaded as from disk): in its field's type, through vanilla's conversion.
pub fn overlay(original: &Tag, loaded: &Tag, current: &Tag, items_are_payload: bool) -> Tag {
    let saved = saved_fields(original, &stack, None, Origin::Disk);
    merge(original, loaded, current, items_are_payload, saved.as_ref())
}

/// [`overlay`] of one compound level; `saved` is vanilla's save of `original` at the top level.
fn merge(
    original: &Tag,
    loaded: &Tag,
    current: &Tag,
    items_are_payload: bool,
    saved: Option<&Compound>,
) -> Tag {
    match (original, loaded, current) {
        (Tag::Compound(o), Tag::Compound(l), Tag::Compound(c)) => {
            let payload_key = items_are_payload.then(|| "Items".into());
            let mut out = c.clone();
            out.for_each_mut(|key, value| {
                if payload_key.as_ref() != Some(key)
                    && let (Some(ov), Some(lv)) = (o.get(key), l.get(key))
                {
                    *value = overlay_value(ov, lv, value, saved.and_then(|s| s.get(key)));
                }
            });
            // Keys the game never models (or models only when present) survive;
            // keys it removed are gone.
            for (key, ov) in o {
                if payload_key.as_ref() != Some(key) && !c.contains_key(key) && !l.contains_key(key)
                {
                    out.insert(key.clone(), ov.clone());
                }
            }
            Tag::Compound(out)
        }
        _ => overlay_value(original, loaded, current, None),
    }
}

/// One value of [`merge`]; `saved` is vanilla's save of this field, when it saves one.
fn overlay_value(original: &Tag, loaded: &Tag, current: &Tag, saved: Option<&Tag>) -> Tag {
    if current == loaded {
        // `TransferCooldown:23s` saves as 23 and `is_waxed:2b` as 1b.
        if let Some(saved) = saved.filter(|s| is_number(s) && is_number(loaded)) {
            return saved.clone();
        }
        return original.clone();
    }
    match (original, loaded, current) {
        (Tag::Compound(_), Tag::Compound(_), Tag::Compound(_)) => {
            merge(original, loaded, current, false, None)
        }
        (Tag::List(o), Tag::List(l), Tag::List(c)) if keyed_by_slot(c) && keyed_by_slot(l) => {
            // A row's identity is its whole `Slot` tag, type and value: an `Int` row and a
            // `Byte` row that coerce to one number are different rows, and a row takes the
            // first earlier row of its own identity that no other row took.
            fn take<'a>(list: &'a [Tag], used: &mut [bool], slot: Option<&Tag>) -> Option<&'a Tag> {
                let at = (0..list.len()).find(|&i| !used[i] && list[i].get("Slot") == slot)?;
                used[at] = true;
                Some(&list[at])
            }
            let (mut taken_original, mut taken_loaded) =
                (vec![false; o.len()], vec![false; l.len()]);
            Tag::List(
                c.iter()
                    .map(|cv| {
                        let slot = cv.get("Slot");
                        match (
                            take(o, &mut taken_original, slot),
                            take(l, &mut taken_loaded, slot),
                        ) {
                            (Some(ov), Some(lv)) => overlay_value(ov, lv, cv, None),
                            _ => cv.clone(),
                        }
                    })
                    .collect(),
            )
        }
        _ => current.clone(),
    }
}
fn is_number(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::Byte(_) | Tag::Short(_) | Tag::Int(_) | Tag::Long(_) | Tag::Float(_) | Tag::Double(_)
    )
}
fn keyed_by_slot(list: &[Tag]) -> bool {
    list.iter().all(|t| t.get("Slot").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::nbt::parse_snbt;

    fn snbt(s: &str) -> Tag {
        parse_snbt(s).expect("snbt").0
    }
    fn canon(s: &str) -> Tag {
        canonical(&snbt(s)).expect("known type")
    }

    /// An opaque `Slot:-128` Int row before the modeled `Slot:-128b` row is a different row: the
    /// overlay keeps the modeled stack's own original form and leaves the opaque row as it was.
    #[test]
    fn rows_that_coerce_to_one_slot_stay_distinct_rows() {
        let original = snbt(
            r#"{Items:[{Slot:-128,id:"minecraft:bedrock",count:1},{Slot:-128b,id:"minecraft:stone",count:1,note:"kept"}]}"#,
        );
        let loaded = snbt(
            r#"{Items:[{Slot:-128,id:"minecraft:bedrock",count:1},{Slot:-128b,id:"minecraft:stone",count:1}]}"#,
        );
        let current = snbt(
            r#"{Items:[{Slot:-128,id:"minecraft:bedrock",count:1},{Slot:-128b,id:"minecraft:stone",count:1},{Slot:1b,id:"minecraft:dirt",count:1}]}"#,
        );
        let saved = overlay(&original, &loaded, &current, false);
        let Some(Tag::List(rows)) = saved.get("Items") else {
            panic!("Items list");
        };
        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows[0],
            snbt(r#"{Slot:-128,id:"minecraft:bedrock",count:1}"#)
        );
        assert_eq!(
            rows[1],
            snbt(r#"{Slot:-128b,id:"minecraft:stone",count:1,note:"kept"}"#),
            "the modeled row keeps its own original, not the opaque row's"
        );
    }

    #[test]
    fn a_trial_spawner_without_spawn_data_saves_none() {
        let fresh = canon(
            r#"{id:"minecraft:trial_spawner",x:1,y:2,z:3,normal_config:"minecraft:trial_chamber/ranged/skeleton/normal"}"#,
        );
        assert_eq!(fresh.get("spawn_data"), None);
        let picked = canon(
            r#"{id:"minecraft:trial_spawner",x:1,y:2,z:3,spawn_data:{entity:{id:"minecraft:skeleton"}}}"#,
        );
        assert_eq!(
            picked.get("spawn_data"),
            Some(&snbt(r#"{entity:{id:"minecraft:skeleton"}}"#))
        );
    }

    /// `getBooleanOr` tests a number's byte value: an int 256 is false and
    /// 257 true, for a sign's wax and a piston's flags alike.
    #[test]
    fn booleans_are_read_as_bytes() {
        let sign = |waxed: &str| {
            canon(&format!(
                "{{id:\"minecraft:sign\",x:1,y:2,z:3,is_waxed:{waxed}}}"
            ))
            .get("is_waxed")
            .cloned()
        };
        assert_eq!(sign("1b"), Some(Tag::Byte(1)));
        assert_eq!(sign("256"), Some(Tag::Byte(0)));
        assert_eq!(sign("257"), Some(Tag::Byte(1)));
        // `SignText` reads `has_glowing_text` through `Codec.BOOL`, which tests
        // the whole number: 256 is true there.
        let glowing = canon(
            r#"{id:"minecraft:sign",x:1,y:2,z:3,front_text:{messages:["","","",""],has_glowing_text:256}}"#,
        );
        let front = glowing.get("front_text").unwrap();
        assert_eq!(front.get("has_glowing_text"), Some(&Tag::Byte(1)));
        let piston = canon(r#"{id:"minecraft:piston",x:1,y:2,z:3,extending:256,source:513}"#);
        assert_eq!(piston.get("extending"), Some(&Tag::Byte(0)));
        assert_eq!(piston.get("source"), Some(&Tag::Byte(1)));
    }

    #[test]
    fn every_type_has_defaults() {
        for id in TYPES.iter().chain(NEWEST.iter()) {
            let tag = snbt(&format!("{{id:\"{id}\",x:1,y:2,z:3}}"));
            let out = canonical(&tag).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(out.get("id"), tag.get("id"));
            assert_eq!(out.get("keepPacked"), Some(&Tag::Byte(0)), "{id}");
            assert_eq!(
                out.get("components"),
                Some(&Tag::Compound(Compound::new())),
                "{id}"
            );
        }
        assert!(canonical(&snbt("{id:\"minecraft:nope\",x:1,y:2,z:3}")).is_none());
    }

    #[test]
    fn furnace_defaults_match_vanilla() {
        let out = canon("{id:\"minecraft:furnace\",x:1,y:2,z:3}");
        assert_eq!(out.get("cooking_total_time"), Some(&Tag::Int(0)));
        assert_eq!(out.get("speed_multiplier"), Some(&f32_tag(1.0)));
        assert_eq!(out.get("Items"), Some(&Tag::List(vec![])));
        assert_eq!(
            out.get("RecipesUsed"),
            Some(&Tag::Compound(Compound::new()))
        );
    }

    /// `PistonMovingBlockEntity.saveAdditional`: `facing` through
    /// `Direction.LEGACY_ID_CODEC` (a byte), `progress` a float.
    #[test]
    fn moving_piston_fields_match_vanilla() {
        let out = canon(
            "{id:\"minecraft:piston\",x:1,y:2,z:3,blockState:{Name:\"minecraft:stone\"},\
             facing:5,progress:0.5f,extending:1b,source:0b}",
        );
        assert_eq!(out.get("facing"), Some(&Tag::Byte(5)));
        assert_eq!(out.get("progress"), Some(&f32_tag(0.5)));
        assert_eq!(out.get("extending"), Some(&Tag::Byte(1)));
        assert_eq!(out.get("source"), Some(&Tag::Byte(0)));
        let fresh = canon("{id:\"minecraft:piston\",x:1,y:2,z:3}");
        assert_eq!(fresh.get("facing"), Some(&Tag::Byte(0)));
        assert_eq!(fresh.get("blockState"), Some(&string("minecraft:air")));
    }

    #[test]
    fn loot_table_replaces_items_and_zero_seed_is_omitted() {
        let out = canon(
            "{id:\"minecraft:chest\",x:1,y:2,z:3,LootTable:\"minecraft:chests/x\",LootTableSeed:0L,\
             Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}",
        );
        assert!(out.get("Items").is_none());
        assert!(out.get("LootTableSeed").is_none());
        assert_eq!(out.get("LootTable"), Some(&string("minecraft:chests/x")));
    }

    #[test]
    fn invalid_loot_table_leaves_items_intact() {
        let out = canon(
            "{id:\"minecraft:barrel\",x:1,y:2,z:3,LootTable:\"INVALID TABLE\",\
             Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}",
        );
        assert!(out.get("Items").is_some());
        assert!(out.get("LootTable").is_none());
    }

    #[test]
    fn items_are_validated_and_sorted_by_slot() {
        let out = canon(
            "{id:\"minecraft:hopper\",x:1,y:2,z:3,Items:[\
             {Slot:4b,id:\"minecraft:stone\",count:2},{Slot:5b,id:\"minecraft:stone\",count:1},\
             {Slot:0b,id:\"minecraft:air\",count:1},{Slot:1b,id:\"minecraft:dirt\"},\
             {Slot:2b,id:\"minecraft:dirt\",count:100}]}",
        );
        let Some(Tag::List(items)) = out.get("Items") else {
            panic!("items")
        };
        let slots: Vec<_> = items.iter().map(|i| i.get("Slot").cloned()).collect();
        assert_eq!(slots, vec![Some(Tag::Byte(1)), Some(Tag::Byte(4))]);
        assert_eq!(items[0].get("count"), Some(&Tag::Int(1)));
        assert_eq!(out.get("TransferCooldown"), Some(&Tag::Int(-1)));
    }

    #[test]
    fn plain_text_components_become_strings() {
        let out =
            canon("{id:\"minecraft:banner\",x:1,y:2,z:3,CustomName:{text:\"Flag\"},patterns:[]}");
        assert_eq!(out.get("CustomName"), Some(&string("Flag")));
        assert!(out.get("patterns").is_none());
        let styled =
            canon("{id:\"minecraft:banner\",x:1,y:2,z:3,CustomName:{text:\"F\",color:\"red\"}}");
        assert!(matches!(styled.get("CustomName"), Some(Tag::Compound(_))));
    }

    #[test]
    fn shulker_box_omits_empty_items_and_structure_block_clamps() {
        let shulker = canon("{id:\"minecraft:shulker_box\",x:1,y:2,z:3}");
        assert!(shulker.get("Items").is_none());
        let structure = canon("{id:\"minecraft:structure_block\",x:1,y:2,z:3,posX:99,sizeY:-4}");
        assert_eq!(structure.get("posX"), Some(&Tag::Int(48)));
        assert_eq!(structure.get("sizeY"), Some(&Tag::Int(0)));
        assert_eq!(structure.get("posY"), Some(&Tag::Int(1)));
        assert_eq!(structure.get("showboundingbox"), Some(&Tag::Byte(1)));
    }

    #[test]
    fn sign_side_needs_exactly_four_messages() {
        let ok = snbt("{messages:[\"a\",\"\",\"\",\"\"],color:\"red\",has_glowing_text:1b}");
        let side = sign_side(Some(&ok));
        assert_eq!(side.get("color"), Some(&string("red")));
        // A fifth line, or a bad entry among five, leaves the first 4 valid
        // lines with the colour (checked against the 26.3 codec).
        for kept in [
            "{messages:[\"a\",\"\",\"\",\"\",\"e\"],color:\"red\",has_glowing_text:1b}",
            "{messages:[\"a\",1,\"\",\"\",\"\"],color:\"red\",has_glowing_text:1b}",
        ] {
            let side = sign_side(Some(&snbt(kept)));
            assert_eq!(side.get("messages"), ok.get("messages"), "{kept}");
            assert_eq!(side.get("color"), Some(&string("red")), "{kept}");
        }
        for bad in [
            "{color:\"red\",has_glowing_text:1b}",
            "{messages:[\"a\",\"b\"],color:\"red\",has_glowing_text:1b}",
            "{messages:[\"a\",\"\",\"\",1],color:\"red\",has_glowing_text:1b}",
        ] {
            let side = sign_side(Some(&snbt(bad)));
            assert_eq!(side, sign_side(None), "{bad}");
            assert_eq!(side.get("color"), Some(&string("black")));
        }
    }

    #[test]
    fn canonical_is_idempotent() {
        for id in TYPES.iter().chain(NEWEST.iter()) {
            let once = canonical(&snbt(&format!("{{id:\"{id}\",x:1,y:2,z:3}}"))).expect("known");
            assert_eq!(canonical(&once).as_ref(), Some(&once), "{id}");
        }
    }

    #[test]
    fn overlay_keeps_unchanged_detail_and_takes_changes() {
        let original = snbt(
            "{id:\"minecraft:sign\",front_text:{messages:[{text:\"a\",color:\"red\"},\"\",\"\",\"\"]},\
             back_text:{messages:[\"x\",\"\",\"\",\"\"]},extra:1b}",
        );
        let loaded = snbt(
            "{id:\"minecraft:sign\",front_text:{messages:[\"a\",\"\",\"\",\"\"]},\
             back_text:{messages:[\"x\",\"\",\"\",\"\"]}}",
        );
        let current = snbt(
            "{id:\"minecraft:sign\",front_text:{messages:[\"a\",\"\",\"\",\"\"]},\
             back_text:{messages:[\"y\",\"\",\"\",\"\"]}}",
        );
        let merged = overlay(&original, &loaded, &current, false);
        assert_eq!(merged.get("front_text"), original.get("front_text"));
        assert_eq!(merged.get("back_text"), current.get("back_text"));
        assert_eq!(merged.get("extra"), original.get("extra"));
    }

    /// An unchanged number saves as vanilla's `get*Or` read it, whatever Sunrise's decoder made of it.
    #[test]
    fn an_unchanged_number_saves_as_vanilla_saves_it() {
        let saved = |id: &str, original: &str, loaded: &str, key: &str| {
            let tag =
                |field: &str| snbt(&format!(r#"{{id:"minecraft:{id}",x:1,y:2,z:3,{field}}}"#));
            let loaded = tag(loaded);
            overlay(&tag(original), &loaded, &loaded, false)
                .get(key)
                .cloned()
        };
        let cooldown = |original: &str, loaded: &str| {
            saved(
                "hopper",
                &format!("TransferCooldown:{original}"),
                &format!("TransferCooldown:{loaded}"),
                "TransferCooldown",
            )
        };
        assert_eq!(cooldown("23s", "23"), Some(Tag::Int(23)));
        assert_eq!(cooldown("-1.5f", "-2"), Some(Tag::Int(-2)));
        assert_eq!(
            cooldown(r#""wrong""#, "-1"),
            Some(Tag::Int(-1)),
            "a string reads as the default"
        );
        assert_eq!(
            saved(
                "shelf",
                "align_items_to_bottom:256",
                "align_items_to_bottom:1b",
                "align_items_to_bottom"
            ),
            Some(Tag::Byte(0)),
            "a flag is its number's byte"
        );
        assert_eq!(
            saved("mob_spawner", "Delay:10000000000d", "Delay:-7168s", "Delay"),
            Some(Tag::Short(-1)),
            "a double floors to an int before it is cut to a short"
        );
        let age =
            |original: &str| saved("end_gateway", &format!("Age:{original}"), "Age:-1L", "Age");
        assert_eq!(age("-1.5d"), Some(Tag::Long(-2)), "a double floors");
        assert_eq!(age("-1.5f"), Some(Tag::Long(-1)), "a float truncates");
        assert_eq!(
            saved("sign", "is_waxed:2b", "is_waxed:1b", "is_waxed"),
            Some(Tag::Byte(1))
        );
    }

    #[test]
    fn overlay_merges_container_slots() {
        let item = |slot: i8, count: i32, extra: &str| {
            snbt(&format!(
                "{{Slot:{slot}b,id:\"minecraft:stone\",count:{count}{extra}}}"
            ))
        };
        let original = Tag::compound([(
            "Items",
            Tag::List(vec![
                item(0, 1, ",components:{\"minecraft:lore\":[\"x\"]}"),
                item(1, 1, ""),
            ]),
        )]);
        let loaded = Tag::compound([("Items", Tag::List(vec![item(0, 1, ""), item(1, 1, "")]))]);
        let current = Tag::compound([("Items", Tag::List(vec![item(0, 1, ""), item(1, 5, "")]))]);
        let merged = overlay(&original, &loaded, &current, false);
        let Some(Tag::List(items)) = merged.get("Items") else {
            panic!("items")
        };
        assert!(
            items[0].get("components").is_some(),
            "slot 0 keeps its lore"
        );
        assert_eq!(items[1].get("count"), Some(&Tag::Int(5)));
    }

    #[test]
    fn item_slots_round_trip_as_unsigned_bytes() {
        for (slot, expected) in [
            (0usize, Tag::Byte(0)),
            (127, Tag::Byte(127)),
            (128, Tag::Byte(-128)),
            (255, Tag::Byte(-1)),
        ] {
            let encoded = item_slot_tag(slot).expect("representable slot");
            assert_eq!(encoded, expected, "slot {slot}");
            let row = Tag::compound([("Slot", encoded)]);
            assert_eq!(saved_item_slot(&row), Some(slot), "slot {slot}");
        }
        assert_eq!(item_slot_tag(256), None);
        assert_eq!(saved_item_slot(&snbt("{Slot:256}")), None);
        assert_eq!(saved_item_slot(&snbt("{raw:1}")), None);
    }

    #[test]
    fn items_nest_and_lift_round_trip_default_and_nested_paths() {
        let parse = |s: &str| parse_snbt(s).expect("valid input NBT").0;
        let path = |keys: &[&str]| keys.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        let row = parse(r#"{Slot:0b,id:"minecraft:stone",count:2}"#);
        let nested = path(&["Inventory", "Items"]);
        for default in [path(&[]), path(&["Items"])] {
            let mut map = Compound::new();
            map.insert("Items".into(), Tag::List(vec![row.clone()]));
            let before = map.clone();
            nest_items(&mut map, &default);
            assert_eq!(map, before);
            lift_items(&mut map, &default);
            assert_eq!(map, before);
        }
        // Filled: the list leaves the top level and keeps the nested compound's other fields.
        let mut map = Compound::new();
        map.insert("energy".into(), Tag::Int(5));
        map.insert("Inventory".into(), parse("{Extra:1b}"));
        map.insert("Items".into(), Tag::List(vec![row.clone()]));
        let saved_form = {
            let mut m = map.clone();
            nest_items(&mut m, &nested);
            m
        };
        assert!(saved_form.get_str("Items").is_none());
        assert_eq!(
            saved_form.get_str("Inventory"),
            Some(&parse(
                r#"{Extra:1b,Items:[{Slot:0b,id:"minecraft:stone",count:2}]}"#
            ))
        );
        let mut lifted = saved_form.clone();
        lift_items(&mut lifted, &nested);
        assert_eq!(lifted.get_str("Items"), Some(&Tag::List(vec![row.clone()])));
        assert_eq!(lifted.get_str("Inventory"), Some(&parse("{Extra:1b}")));
        // Empty: nothing to place leaves no stray top-level or nested field.
        let mut empty = Compound::new();
        nest_items(&mut empty, &nested);
        assert!(empty.is_empty());
        lift_items(&mut empty, &nested);
        assert!(empty.is_empty());
        // The list was the only field of its compound: lifting drops the compound, nesting remakes it.
        let mut only = Compound::new();
        only.insert("Items".into(), Tag::List(vec![row.clone()]));
        nest_items(&mut only, &nested);
        let mut back = only.clone();
        lift_items(&mut back, &nested);
        assert!(back.get_str("Inventory").is_none());
        nest_items(&mut back, &nested);
        assert_eq!(back, only);
        // A non-compound in the way keeps the list where it was.
        let mut blocked = Compound::new();
        blocked.insert("Inventory".into(), Tag::Int(1));
        blocked.insert("Items".into(), Tag::List(vec![row.clone()]));
        let before = blocked.clone();
        nest_items(&mut blocked, &nested);
        assert_eq!(blocked, before);
        // The nested list replaces a stale top-level one; a legacy top-level list stays until saved.
        let mut both = saved_form.clone();
        both.insert("Items".into(), Tag::List(Vec::new()));
        lift_items(&mut both, &nested);
        assert_eq!(both.get_str("Items"), Some(&Tag::List(vec![row.clone()])));
        // An empty nested list (from an empty container's save base) does not wipe a non-empty legacy list.
        let mut empty_nested_with_legacy = Compound::new();
        empty_nested_with_legacy.insert("Inventory".into(), parse("{Items:[]}"));
        empty_nested_with_legacy.insert("Items".into(), Tag::List(vec![row.clone()]));
        lift_items(&mut empty_nested_with_legacy, &nested);
        assert_eq!(
            empty_nested_with_legacy.get_str("Items"),
            Some(&Tag::List(vec![row.clone()]))
        );
        assert!(empty_nested_with_legacy.get_str("Inventory").is_none());
        let mut legacy = Compound::new();
        legacy.insert("Items".into(), Tag::List(vec![row.clone()]));
        let before = legacy.clone();
        lift_items(&mut legacy, &nested);
        assert_eq!(legacy, before);
        assert!(nest_items(&mut legacy, &nested));
        assert!(legacy.get_str("Items").is_none());
        assert!(!nest_items(&mut blocked, &nested));
        // A malformed leaf neither replaces a legacy list on load nor is overwritten on save.
        let mut scalar = Compound::new();
        scalar.insert("Items".into(), Tag::List(vec![row.clone()]));
        scalar.insert("Inventory".into(), parse("{Items:5}"));
        let before = scalar.clone();
        lift_items(&mut scalar, &nested);
        assert_eq!(scalar, before);
        assert!(!nest_items(&mut scalar, &nested));
        assert_eq!(scalar, before);
        // A slotless mod's scalar `Items` is its own field: it neither moves nor comes back changed.
        let mut own = Compound::new();
        own.insert("Items".into(), Tag::Int(5));
        let before = own.clone();
        assert!(nest_items(&mut own, &nested));
        assert_eq!(own, before);
        lift_items(&mut own, &nested);
        assert_eq!(own, before);
        // A packed record stays packed through canonicalization.
        let packed = canonical(&snbt(
            r#"{id:"minecraft:furnace",x:1,y:2,z:3,keepPacked:1b}"#,
        ))
        .expect("furnace");
        assert_eq!(packed.get("keepPacked"), Some(&Tag::Byte(1)));
    }
}

#[cfg(test)]
mod pot_template_tests {
    use super::*;
    use sunrise_core::nbt::parse_snbt;

    #[test]
    fn decorated_pot_string_template_load_save_uses_item_compound() {
        let parse = |s: &str| parse_snbt(s).expect("valid input NBT").0;
        let input = |front: &str| {
            let mut tag = parse(
                r#"{id:"minecraft:decorated_pot",x:4,y:200,z:4,sherds:{back:{id:"minecraft:brick"},right:{id:"minecraft:archer_pottery_sherd"}},item:{id:"minecraft:wheat",count:3,components:{"minecraft:custom_name":"H290 item"}}}"#,
            );
            let Tag::Compound(root) = &mut tag else {
                unreachable!()
            };
            let Some(Tag::Compound(sides)) = root.get_str_mut("sherds") else {
                unreachable!()
            };
            sides.insert("front".into(), parse(front));
            tag
        };
        let other_fields = |loaded: &Tag, saved: &Tag| {
            assert_eq!(saved.get("id"), loaded.get("id"));
            for key in ["x", "y", "z", "item"] {
                assert_eq!(saved.get(key), loaded.get(key), "{key}");
            }
            let loaded_sides = loaded.get("sherds").unwrap();
            let saved_sides = saved.get("sherds").unwrap();
            for side in ["back", "right"] {
                assert_eq!(saved_sides.get(side), loaded_sides.get(side), "{side}");
            }
            assert_eq!(saved_sides.get("left"), None);
        };
        let plain = r#"{id:"minecraft:angler_pottery_sherd"}"#;
        let defaults = r#"{id:"minecraft:angler_pottery_sherd",count:1,components:{}}"#;
        let rich = r#"{id:"minecraft:angler_pottery_sherd",count:3,components:{"minecraft:custom_data":{h290:1},"minecraft:custom_name":"H290 sherd"}}"#;
        // Actual canonical load/save entry, not the private template helper.
        for (front, expected) in [(plain, plain), (defaults, plain), (rich, rich)] {
            let loaded = input(front);
            let original = loaded.clone();
            let saved = canonical(&loaded).expect("actual decorated-pot codec");
            other_fields(&loaded, &saved);
            assert_eq!(
                saved.get("sherds").unwrap().get("front"),
                Some(&parse(expected))
            );
            assert_eq!(canonical(&saved).as_ref(), Some(&saved));
            assert_eq!(loaded, original, "read-only canonicalization");
        }
        println!(
            "H290 actual canonical compound/default/count/components, other sides/item/name and idempotency controls admitted"
        );
        let loaded = input(r#""minecraft:angler_pottery_sherd""#);
        let original = loaded.clone();
        let saved = canonical(&loaded).expect("actual decorated-pot codec");
        other_fields(&loaded, &saved);
        assert_eq!(loaded, original, "read-only canonicalization");
        assert_eq!(
            saved.get("sherds").unwrap().get("front"),
            Some(&parse(plain)),
            "string template must save the primary item compound",
        );
        assert_eq!(canonical(&saved).as_ref(), Some(&saved));
    }
}
