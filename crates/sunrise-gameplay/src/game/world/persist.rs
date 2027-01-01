//! Saving and loading the game state that lives outside chunk blocks:
//! entities (`entities/*.mca`, per chunk like vanilla's `EntityStorage`) and
//! scheduled block/fluid ticks (chunk `block_ticks`/`fluid_ticks`).
use crate::game::server_side::lan_entities::{
    advance_entity_id_counter, candidate_entity_id, commit_decoded_entity_id, commit_next_entity_id,
};
#[path = "persist/display.rs"]
pub mod display;
#[path = "persist/loaded_pass.rs"]
mod loaded_pass;
pub(in crate::game) use loaded_pass::{FreshTree, StagedEntityTree};
#[path = "persist/object_memory.rs"]
mod object_memory;
#[path = "persist/spawn_tree.rs"]
mod spawn_tree;
pub(in crate::game) use spawn_tree::SpawnTree;
#[path = "persist/hurt_by_refs.rs"]
mod hurt_by_refs;
#[path = "persist/unload_sweep.rs"]
mod unload_sweep;

use super::FallingBlock;
use {
    sunrise_gameplay_common::game::end_state::EyeOfEnder,
    sunrise_gameplay_common::game::entity_memory::EntityMemory,
    sunrise_gameplay_common::game::interactions_common::InteractionState,
    sunrise_gameplay_common::game::interactions_common::is_interaction,
    sunrise_gameplay_common::game::piston_nbt::block_entity_pos,
    sunrise_gameplay_common::game::potions_common::area_effect_cloud_to_nbt,
    sunrise_gameplay_common::game::resident_memory,
};

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use sunrise_core::{
    fast_hash::{FxHashMap, FxHashSet},
    geometry::{Direction, Vec3},
    position::{BlockPos, ChunkPos},
    random::RandomSource,
    ticks::ChunkTicks,
};
use sunrise_game_data::{Result, scoreboard::Scoreboard};
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_level::{chunk::Chunk, random_source};
use sunrise_mod_runtime::attachments::{ATTACHMENTS_KEY, attachment_compound};
pub use sunrise_sim::entity_nbt::add_passengers;
use sunrise_sim::{
    entity_nbt,
    mobs::{Mob, Who},
    save::{ChunkExtras, text, uuid_from_text, uuid_text},
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        classes_generated::kind_spec,
        codec::{BaseCodec, Decoded, EntityBaseCodec, FamilyCodec, TopEncode},
        cold::ColdBase,
        column::SlotColumn,
        entity_store::{FamilyBody, RuntimeBits},
        family::Family,
        key::EntityKey,
        occupant::ServerOccupant,
    },
};
use {
    super::entity_io,
    sunrise_core::{geometry::Aabb, nbt::Tag},
    sunrise_gameplay_common::game::resident_state::LevelBodies,
    sunrise_world::{level::MovingPiston, registry::BlockStateId},
};

/// The UUID an entity loads with: the saved one, else the one its constructor made.
/// `Entity.<init>` always draws it from the entity's own random, so the draw is taken
/// whether or not the tag has a UUID (as `load_item` and `load_mob` do).
fn with_constructor_uuid(saved: Option<[i32; 4]>) -> Option<[i32; 4]> {
    let made = sunrise_sim::save::insecure_uuid(&mut random_source::entity());
    Some(saved.unwrap_or(made))
}

/// Constructor random and UUID for `Entity.<init>`: one seed supplies both the cold random and fallback UUID.
fn with_constructor_random_and_uuid(
    saved: Option<[i32; 4]>,
) -> (sunrise_core::random::EntityRandom, Option<[i32; 4]>) {
    let own = sunrise_sim::save::Constructed::fresh();
    (own.random, Some(saved.unwrap_or(own.uuid)))
}
/// `Entity.saveWithoutId`: materialize the mandatory fields of an entity
/// whose simulation state is still represented by its loaded compound.
pub(in crate::game::server_side) fn write_static_entity_fields(tag: &mut Tag) {
    use sunrise_game_data::nbt_path::int_value;
    use sunrise_sim::save::float;

    let int = |key, default| tag.get(key).and_then(int_value).unwrap_or(default);
    let motion = entity_nbt::loaded_motion(tag);
    let fall_distance = float(tag.get("fall_distance")).unwrap_or(0.0);
    let values = [
        (
            "Motion",
            sunrise_sim::save::doubles(&[motion.x, motion.y, motion.z]),
        ),
        (
            "fall_distance",
            Tag::Double(if fall_distance == 0.0 {
                0
            } else {
                fall_distance.to_bits()
            }),
        ),
        ("Fire", Tag::Short(int("Fire", 0) as i16)),
        ("Air", Tag::Short(int("Air", 300) as i16)),
        (
            "OnGround",
            Tag::Byte(i8::from(entity_nbt::flag(tag, "OnGround"))),
        ),
        (
            "Invulnerable",
            Tag::Byte(i8::from(entity_nbt::flag(tag, "Invulnerable"))),
        ),
        ("PortalCooldown", Tag::Int(int("PortalCooldown", 0))),
    ];
    if let Tag::Compound(fields) = tag {
        for (key, value) in values {
            fields.insert(key.into(), value);
        }
    }
}

/// Why the engine is collecting entity tags. Structure capture is not a world save.
#[derive(Clone, Copy)]
pub enum EntitySnapshot {
    Save,
    /// One chunk's record written beside a legacy portal landing, as it stands: a mob seated on a player stays seated and out of it.
    Landing,
    Unload,
    Structure,
}

/// The key that marks a compound queued with the chunk loads as a fresh add
/// (`PersistentEntitySectionManager.addNewEntity`: `/summon`, a portal
/// arrival), not an entity loaded from disk. Taken off before the compound
/// is kept or saved.
const FRESH_ADD: &str = "sunrise:fresh_add";

/// Queue `tag` with the chunk loads as a fresh add.
pub fn mark_fresh(tag: &mut Tag) {
    if let Tag::Compound(c) = tag {
        c.insert(FRESH_ADD.into(), Tag::Byte(1));
    }
}

/// The key that marks a compound queued with the chunk loads as an entity
/// moving within its level (an End gateway: `Entity.teleport` takes
/// `teleportSameDimension`, which moves the entity without removing it), so
/// it doesn't join the level again. Taken off like [`FRESH_ADD`].
const SAME_LEVEL_MOVE: &str = "sunrise:same_level_move";

/// `PrimedTnt.readAdditionalSaveData`: `getShortOr("fuse", 80)` accepts any
/// numeric tag; floating values floor to int before the short narrowing.
pub(in crate::game::server_side) fn tnt_fuse(tag: &Tag) -> i32 {
    i32::from(match tag.get("fuse") {
        Some(Tag::Float(v)) => f32::from_bits(*v).floor() as i32 as i16,
        Some(Tag::Double(v)) => f64::from_bits(*v).floor() as i32 as i16,
        other => sunrise_sim::save::number(other).unwrap_or(80) as i16,
    })
}

/// Whether `tag` was queued as a move within its level; the mark comes off.
fn take_moved(tag: &mut Tag) -> bool {
    match tag {
        Tag::Compound(c) => c.remove(&SAME_LEVEL_MOVE.into()).is_some(),
        _ => false,
    }
}

/// Whether `tag` was queued as a fresh add; the mark comes off.
pub fn take_fresh(tag: &mut Tag) -> bool {
    match tag {
        Tag::Compound(c) => c.remove(&FRESH_ADD.into()).is_some(),
        _ => false,
    }
}

fn anon_key(kind: &str, p: Vec3) -> (String, [u64; 3]) {
    (
        kind.to_owned(),
        [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()],
    )
}
/// The loaded compound underneath the fields Sunrise models: what the entity was
/// loaded with, with every key of `modelled` replacing its loaded value.
pub(in crate::game::server_side) fn with_raw(modelled: Tag, raw: Option<&Tag>) -> Tag {
    with_raw_over(modelled, raw, &[])
}
/// The orb saves ticked Fire, stored Air, and live NoGravity over the loaded compound.
pub const ORB_LIVE: &[&str] = &["Fire", "Air", "NoGravity"];
/// [`with_raw`] for a writer that simulates some of the fields Sunrise
/// otherwise invents: the keys in `live` keep the writer's value.
pub fn with_raw_over(mut modelled: Tag, raw: Option<&Tag>, live: &[&str]) -> Tag {
    if let (Some(Tag::Compound(raw)), Tag::Compound(fields)) = (raw, &modelled) {
        let mut out = raw.clone();
        for (key, value) in fields {
            // Defaults Sunrise invents for fields it does not simulate give way to the save.
            let key_text = key.to_string_lossy();
            let invented = matches!(
                key_text.as_ref(),
                "Fire" | "Air" | "Invulnerable" | "PortalCooldown" | "HasBeenShot"
            ) && !live.contains(&key_text.as_ref());
            if !(invented && out.contains_key(key)) {
                out.insert(key.clone(), value.clone());
            }
        }
        if live.contains(&"NoGravity") && fields.get_str("NoGravity").is_none() {
            out.remove_str("NoGravity");
        }
        modelled = Tag::Compound(out);
    }
    // The overlay may restore raw bytes for fields whose false value the
    // live writer omitted. Entity.saveWithoutId always writes booleans.
    let on_ground = entity_nbt::flag(&modelled, "OnGround");
    let no_gravity = entity_nbt::flag(&modelled, "NoGravity");
    entity_nbt::write_saved_flags(&mut modelled, on_ground, no_gravity);
    modelled
}

pub fn read_attachments(
    tag: &Tag,
    id: u32,
    maps: &mut HashMap<
        u32,
        sunrise_mod_runtime::attachments::Attachments,
        impl std::hash::BuildHasher,
    >,
    live: bool,
) {
    if let Ok(Some(data)) = attachment_compound(tag.get(ATTACHMENTS_KEY)) {
        match maps.get_mut(&id) {
            // Made by `entity_constructing` listeners just now: saved values win.
            Some(map) if !live => map.read_saved_over(data.clone()),
            Some(_) => {}
            None => {
                maps.insert(
                    id,
                    sunrise_mod_runtime::attachments::Attachments::from_nbt(data.clone()),
                );
            }
        }
    }
}

/// Overlay one modeled object's contents. Raw passengers retain their own payload.
pub fn write_attachments(
    tag: &mut Tag,
    id: u32,
    maps: &sunrise_gameplay_common::game::native_collider_state::EntityMaps,
    encode_context: sunrise_mod_runtime::attachments::CodecContext<'_>,
) {
    if let Tag::Compound(root) = tag {
        maps.write_collider(root, id);
        if let Some(map) = maps.get(&id)
            && attachment_compound(root.get(&ATTACHMENTS_KEY.into())).is_ok()
        {
            let holder = sunrise_mod_runtime::attachments::Holder::Entity(id);
            let data = map.to_nbt_for_save(encode_context, |owner, namespace, name, error| {
                mod_api::__private::report_attachment_save_error(
                    holder, owner, namespace, name, error,
                );
            });
            if data.is_empty() {
                root.remove(&ATTACHMENTS_KEY.into());
            } else {
                root.insert(ATTACHMENTS_KEY.into(), Tag::Compound(data));
            }
        }
    }
}

fn painting_center(p: &sunrise_sim::entities::Painting) -> Vec3 {
    let (lo, hi) = p.bounds();
    Vec3::new(
        (lo[0] + hi[0]) / 2.0,
        (lo[1] + hi[1]) / 2.0,
        (lo[2] + hi[2]) / 2.0,
    )
}
#[inline(always)]
fn sort_structure_entity_columns(chunks: &mut [(ChunkKey, Vec<Tag>)]) {
    // `EntitySectionStorage.forEachAccessibleNonEmptySection` walks signed X, then packed Z and Y.
    chunks.sort_unstable_by_key(|&((x, z), _)| (x, (z as u32) & 0x3F_FFFF, z));
}

#[cfg(test)]
mod structure_entity_order_tests {
    use super::*;

    #[test]
    fn section_order_sorts_fixed_columns_with_packed_z_aliases() {
        let columns = [(1, 0), (0, -1), (0, 1 << 22), (0, 1), (0, 0), (-1, 0)];
        let mut chunks = columns.map(|key| (key, Vec::new()));
        sort_structure_entity_columns(&mut chunks);
        assert_eq!(
            chunks.map(|(key, _)| key),
            [(-1, 0), (0, 0), (0, 1 << 22), (0, 1), (0, -1), (1, 0)]
        );
    }
}

fn chunk_of(p: Vec3) -> (i32, i32) {
    ((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4)
}

/// The storage family of a saved `id`, when the kind is known.
fn family_of_kind(kind: &str) -> Option<Family> {
    sunrise_sim::lan::track::settings::kind_by_name(kind)
        .and_then(kind_spec)
        .map(|spec| spec.family)
}

/// The rider-less families `load_unlisted` loads, before `load_listed` sees them; it also loads eyes of ender, which keep their riders.
fn is_unlisted(kind: &str) -> bool {
    matches!(
        family_of_kind(kind),
        Some(
            Family::Cloud
                | Family::Fangs
                | Family::OminousSpawner
                | Family::Dragon
                | Family::Crystal
                | Family::ItemFrame
                | Family::Cushion
                | Family::Painting
                | Family::Bolt
        )
    )
}

/// `EntityDimensions.makeBoundingBox` at `at`.
fn box_at(at: Vec3, width: f64, height: f64) -> Aabb {
    let half = width / 2.0;
    Aabb::new(
        Vec3::new(at.x - half, at.y, at.z - half),
        Vec3::new(at.x + half, at.y + height, at.z + half),
    )
}

/// `seats::saves_with_chunk` for a saved kind name; a kind with no registered type saves.
fn kind_saves_with_chunk(kind: &str) -> bool {
    mod_api::__private::resolved_entity_type_key(kind).is_none_or(super::seats::saves_with_chunk)
}

fn pair_box((lo, hi): ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    )
}

fn sanitize_remembered_raw(mut tag: Tag) -> Tag {
    if let Tag::Compound(c) = &mut tag {
        c.remove(&"Team".into());
    }
    entity_nbt::sanitize_custom_name(&mut tag);
    tag
}

fn remembered_tags_raw(tag: &Tag, family_known_keys: &[&str]) -> Option<Tag> {
    let mut map = sunrise_core::nbt::Compound::new();
    if let Some(tags @ Tag::List(_)) = tag.get("Tags") {
        map.insert("Tags".into(), tags.clone());
    }
    if let Some(item @ Tag::Compound(_)) = tag.get("Item") {
        map.insert("Item".into(), item.clone());
    }
    for key in [
        "Silent",
        "Glowing",
        "HasVisualFire",
        "Invulnerable",
        "CustomName",
        "CustomNameVisible",
    ] {
        if let Some(v) = tag.get(key)
            && (key != "CustomName" || entity_nbt::valid_custom_name_tag(v))
        {
            map.insert(key.into(), v.clone());
        }
    }
    // Genuine unknowns keep their Java keys here; the String-keyed fallback would drop unpaired surrogates.
    sunrise_sim::store::codec::write_unknown_from_raw(tag, family_known_keys, &mut map);
    (!map.is_empty()).then_some(Tag::Compound(map))
}

/// Whether `kind` is a content mod's thrown projectile, which has no generated spec.
fn is_thrown_projectile(kind: mod_api::EntityTypeKey) -> bool {
    sunrise_sim::projectiles::thrown_types()
        .iter()
        .any(|thrown| thrown.key == kind)
}

/// `EyeOfEnder.readAdditionalSaveData`'s `setItem`: one of the saved `Item`, else `getDefaultItem` (an ender eye) when it is missing, invalid or empty.
pub(in crate::game) fn loaded_eye_item(tag: &Tag) -> sunrise_items::items::ItemStack {
    match tag
        .get("Item")
        .and_then(sunrise_items::item_nbt::item_from_nbt)
    {
        Some(mut stack) if !stack.is_empty() => {
            stack.count = 1;
            stack
        }
        _ => sunrise_items::items::ItemStack::new("minecraft:ender_eye", 1),
    }
}

/// Forgets what `level` kept of entity `id`, which left it.
pub(in crate::game) fn forget_entity_in_level(
    level: &mut sunrise_gameplay_common::game::CommonLevel,
    id: u32,
) {
    if let Some(key) = resident_memory::resolve_entity_key(&level.store, id) {
        level.bodies.remove_piston_movement(key);
        level.bodies.take_living(key);
    }
    let persist = &mut level.persist;
    persist.untrack_scored(id);
    persist
        .released_score_destroyed
        .retain(|&(_, entry_id)| entry_id != id);
    persist.consume_released_death_by_id(id);
}

impl crate::game::ServerGame<'_> {
    /// Saved ticks and the save time for a chunk about to be written.
    pub fn attach_save_data(&self, lp: &crate::game::server_side::ServerTurn, chunk: &mut Chunk) {
        let pos = ChunkPos::new(chunk.x, chunk.z);
        let time = self.level_data.game_time;
        let mut extras: ChunkExtras = chunk.saved.as_deref().cloned().unwrap_or_default();
        extras.block_entity_attachments = lp
            .common
            .lv
            .world
            .block_entities
            .chunk_attachments(chunk.x, chunk.z);
        // ComparatorBlockEntity.saveAdditional: the output belongs to the
        // circuit, not the inventory map. Overlay only that field on the raw
        // compound so components and other saved data survive.
        for (p, output) in &lp.common.lv.block_ticks.comparator_outputs {
            if (p.x >> 4, p.z >> 4) != (chunk.x, chunk.z)
                || self
                    .common
                    .res
                    .facts()
                    .get(chunk.block(p.x & 15, p.y, p.z & 15))
                    .name
                    .as_ref()
                    != "minecraft:comparator"
            {
                continue;
            }
            let at = [p.x, p.y, p.z];
            let index = extras
                .block_entities
                .iter()
                .position(|t| block_entity_pos(t) == at);
            let tag = match index {
                Some(i) => &mut extras.block_entities[i],
                None => {
                    extras.block_entities.push(Tag::compound([
                        ("id", Tag::String("minecraft:comparator".into())),
                        ("x", Tag::Int(p.x)),
                        ("y", Tag::Int(p.y)),
                        ("z", Tag::Int(p.z)),
                    ]));
                    extras.block_entities.last_mut().unwrap()
                }
            };
            if text(tag.get("id")).as_deref() != Some("minecraft:comparator") {
                *tag = Tag::compound([
                    ("id", Tag::String("minecraft:comparator".into())),
                    ("x", Tag::Int(p.x)),
                    ("y", Tag::Int(p.y)),
                    ("z", Tag::Int(p.z)),
                ]);
            }
            if let Tag::Compound(c) = tag {
                c.insert("OutputSignal".into(), Tag::Int(*output));
            }
        }
        // HopperBlockEntity.saveAdditional: its inventory is modelled, but its
        // transfer phase lives in Game. The snapshot's source overlay preserves
        // the remaining NBT without changing the live source compound.
        for (p, state) in &lp.lv.hoppers {
            if (p.0 >> 4, p.2 >> 4) != (chunk.x, chunk.z)
                || self
                    .common
                    .res
                    .facts()
                    .get(chunk.block(p.0 & 15, p.1, p.2 & 15))
                    .name
                    .as_ref()
                    != "minecraft:hopper"
            {
                continue;
            }
            let index = extras.block_entity_sources.iter().position(|(q, _)| q == p);
            let tag = match index {
                Some(i) => &mut extras.block_entity_sources[i].1,
                None => {
                    extras.block_entity_sources.push((
                        *p,
                        Tag::compound([
                            ("id", Tag::String("minecraft:hopper".into())),
                            ("x", Tag::Int(p.0)),
                            ("y", Tag::Int(p.1)),
                            ("z", Tag::Int(p.2)),
                        ]),
                    ));
                    &mut extras.block_entity_sources.last_mut().unwrap().1
                }
            };
            if text(tag.get("id")).as_deref() != Some("minecraft:hopper") {
                *tag = Tag::compound([
                    ("id", Tag::String("minecraft:hopper".into())),
                    ("x", Tag::Int(p.0)),
                    ("y", Tag::Int(p.1)),
                    ("z", Tag::Int(p.2)),
                ]);
            }
            if let Tag::Compound(c) = tag {
                c.insert("TransferCooldown".into(), Tag::Int(state.cooldown));
            }
        }
        // A chunk the scheduler hasn't registered yet (one loaded and
        // unloaded again before the next tick) still holds its saved ticks:
        // `register_chunk_ticks` empties that list once it takes them.
        if let Some(t) = lp.common.lv.block_ticks.blocks.chunk(pos) {
            extras.block_ticks = t.pack(time);
        }
        if let Some(t) = lp.common.lv.block_ticks.fluids.chunk(pos) {
            extras.fluid_ticks = t.pack(time);
        }
        extras.last_update = time;
        // PistonMovingBlockEntity.saveAdditional: a block caught mid-move is
        // saved with its chunk (#3310).
        let encode_context = self.attachment_codec_context(lp);
        for (p, piston) in &lp.common.lv.block_ticks.moving_pistons {
            if (p.x >> 4, p.z >> 4) != (chunk.x, chunk.z) {
                continue;
            }
            extras
                .block_entities
                .retain(|tag| block_entity_pos(tag) != [p.x, p.y, p.z]);
            extras.block_entities.push(self.common.saved_moving_piston(
                &lp.common,
                *p,
                piston,
                encode_context.as_ref(),
            ));
        }
        // TheEndGatewayBlockEntity saves its Age (the server copy's).
        for tag in &mut extras.block_entities {
            let pos = [tag.get("x"), tag.get("y"), tag.get("z")]
                .map(|v| sunrise_sim::save::number(v).unwrap_or(0) as i32);
            if let Some(g) = lp.lv.anims.gateway_servers.get(&pos)
                && let Some(age) = tag.get_mut("Age")
            {
                *age = sunrise_core::nbt::Tag::Long(g.age);
            }
        }
        if let Some(t) = lp.common.lv.world.inhabited.get(&(chunk.x, chunk.z)) {
            extras
                .root
                .insert("InhabitedTime".into(), sunrise_core::nbt::Tag::Long(*t));
        }
        chunk.saved = Some(Arc::new(extras));
    }
    /// Register a newly resident chunk with the tick scheduler, with the
    /// block and fluid ticks it was saved with (`LevelChunk.registerTickContainerInLevel`
    /// at FULL). They are unpacked when the chunk starts ticking
    /// (`start_ticking_chunks`).
    pub fn register_chunk_ticks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32),
    ) {
        let pos = ChunkPos::new(key.0, key.1);
        let saved = lp
            .common
            .lv
            .world
            .chunks
            .get(&key)
            .and_then(|c| c.saved.clone());
        // Load before the first block-entity tick, including while ticks are
        // frozen. The scheduler's maps are authoritative from this point on.
        if let Some(saved) = saved.as_deref() {
            for tag in &saved.block_entities {
                let p = block_entity_pos(tag);
                if text(tag.get("id")).as_deref() == Some("minecraft:comparator")
                    && self.common.data_block_name(&lp.common, p) == "minecraft:comparator"
                    && let Some(tag) = sunrise_game_data::block_entity_nbt::canonical(tag)
                    && let Some(Tag::Int(output)) = tag.get("OutputSignal")
                {
                    lp.common
                        .lv
                        .block_ticks
                        .comparator_outputs
                        .insert(BlockPos::new(p[0], p[1], p[2]), *output);
                }
            }
            for (p, tag) in &saved.block_entity_sources {
                if text(tag.get("id")).as_deref() == Some("minecraft:hopper")
                    && self.common.data_block_name(&lp.common, [p.0, p.1, p.2])
                        == "minecraft:hopper"
                {
                    lp.lv
                        .hoppers
                        .insert(*p, super::machines::HopperState::load(tag));
                }
            }
        }
        // ChunkAccess.inhabitedTime as saved.
        if let Some(Tag::Long(t)) = saved
            .as_deref()
            .and_then(|s| s.root.get_str("InhabitedTime"))
        {
            lp.common.lv.world.inhabited.insert(key, *t);
        }
        let (blocks, fluids) = saved.as_deref().map_or((Vec::new(), Vec::new()), |s| {
            (s.block_ticks.clone(), s.fluid_ticks.clone())
        });
        let loaded = !blocks.is_empty() || !fluids.is_empty();
        if lp
            .common
            .lv
            .block_ticks
            .add_chunk(
                pos,
                ChunkTicks::from_saved(blocks),
                ChunkTicks::from_saved(fluids),
            )
            .is_ok()
            && loaded
        {
            lp.lv.tick_chunks.wait(key);
        }
        // The saved list is consumed: later saves take the scheduler's ticks.
        if loaded && let Some(c) = lp.common.lv.world.chunks.get_mut(&key) {
            let c = Arc::make_mut(c);
            if let Some(s) = c.saved.as_mut() {
                let s = Arc::make_mut(s);
                s.block_ticks.clear();
                s.fluid_ticks.clear();
            }
        }
        // PistonMovingBlockEntity.loadAdditional: blocks saved mid-move carry
        // on moving; later saves take them from the level (#3310).
        let pistons: Vec<_> = saved.as_deref().map_or_else(Vec::new, |s| {
            s.block_entities
                .iter()
                .filter_map(|tag| self.moving_piston_from_nbt(lp, tag))
                .collect()
        });
        if pistons.is_empty() {
            return;
        }
        for &(pos, piston) in &pistons {
            self.common
                .restore_moving_piston(&mut lp.common, pos, piston, saved.as_deref());
        }
        if let Some(c) = lp.common.lv.world.chunks.get_mut(&key) {
            let c = Arc::make_mut(c);
            if let Some(s) = c.saved.as_mut() {
                Arc::make_mut(s).block_entities.retain(|tag| {
                    let at = block_entity_pos(tag);
                    !pistons.iter().any(|(p, _)| [p.x, p.y, p.z] == at)
                });
            }
        }
    }
    /// `PistonMovingBlockEntity.loadAdditional`, for a `minecraft:piston`
    /// entity whose block is still a moving piston.
    fn moving_piston_from_nbt(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        tag: &Tag,
    ) -> Option<(BlockPos, MovingPiston)> {
        use sunrise_sim::save::{float, number, text};
        if text(tag.get("id")).as_deref() != Some("minecraft:piston") {
            return None;
        }
        let [x, y, z] = block_entity_pos(tag);
        let here = lp.common.lv.world.block(x, y, z);
        if &*self.common.res.facts().get(here).name != "minecraft:moving_piston" {
            return None;
        }
        let moved_state = tag
            .get("blockState")
            .and_then(|t| self.state_from_nbt(t))
            .or_else(|| {
                self.common
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:air")
            })?;
        let direction = usize::try_from(number(tag.get("facing")).unwrap_or(0))
            .ok()
            .and_then(|i| Direction::ALL.get(i).copied())
            .unwrap_or(Direction::Down);
        let progress = float(tag.get("progress")).unwrap_or(0.0) as f32;
        let flag = |k: &str| number(tag.get(k)).unwrap_or(0) != 0;
        Some((
            BlockPos::new(x, y, z),
            MovingPiston {
                moved_state,
                direction,
                extending: flag("extending"),
                source: flag("source"),
                progress,
                progress_o: progress,
                last_ticked: 0,
                death_ticks: 0,
                id: 0,
            },
        ))
    }
    /// The families `load_listed` does not hold: `Err` hands the compound back when `kind` is not one of them.
    pub fn load_unlisted(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: ChunkKey,
        kind: &str,
        uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> std::result::Result<(), Tag> {
        match family_of_kind(kind) {
            Some(Family::Cloud) => {
                if let Some(id) = self.load_potion_cloud_with_uuid(lp, &tag, uuid) {
                    self.remember(lp, id, uuid, tag);
                }
            }
            Some(Family::Fangs) => self.load_fangs(lp, uuid, tag),
            Some(Family::OminousSpawner) => self.load_ominous_item_spawner(lp, tag),
            Some(Family::Dragon) => self.load_dragon(lp, tag, uuid),
            Some(Family::Crystal) => self.load_crystal(lp, tag, uuid),
            Some(Family::ItemFrame) => self.load_item_frame(lp, tag, uuid),
            Some(Family::Cushion) => self.load_cushion(lp, tag, uuid),
            Some(Family::Painting) => self.load_painting(lp, tag, uuid, key),
            Some(Family::Bolt) => {
                let _ = self.load_bolt(lp, tag, false);
            }
            Some(Family::EyeOfEnder) => {
                let _ = self.load_eye(lp, tag);
            }
            _ => return Err(tag),
        }
        Ok(())
    }

    fn with_server_edit<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut sunrise_sim::store::entity_store::ServerEdit<'_>, &mut EntityMemory) -> R,
    ) -> Option<R> {
        self.ensure_host_store_scope(lp);
        let pin = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .ok()?;
        let lv = &mut lp.common.lv;
        let mut edit = lv
            .store
            .edit_server_direct(self.server.levels.0.directory_mut(), pin);
        Some(f(&mut edit, &mut lv.persist))
    }

    fn decode_loaded_base(
        tag: &Tag,
        known_keys: Option<&[&str]>,
        id: u32,
        kind: &str,
        uuid: Option<[i32; 4]>,
        random: Option<sunrise_core::random::EntityRandom>,
    ) -> Option<(EntityBase, ColdBase)> {
        let Tag::Compound(fields) = tag else {
            return None;
        };
        let kind = sunrise_sim::lan::track::settings::kind_by_name(kind)?;
        let position = entity_nbt::position(tag)?;
        let base = EntityBase::new(
            mod_api::EntityId::new(id)?,
            kind,
            uuid.unwrap_or_default(),
            position,
            DEFAULT_MAX_AIR,
        );
        let cold = random.map_or_else(ColdBase::new, ColdBase::with_random);
        let mut loaded = (base, cold);
        EntityBaseCodec.read_base(fields, &mut loaded).ok()?;
        let (mut base, mut cold) = loaded;
        if let Some(uuid) = uuid {
            base.uuid = uuid;
        }
        if let Some(known_keys) = known_keys {
            entity_io::capture_unknown_on_load(tag, known_keys, &mut cold);
        }
        Some((base, cold))
    }

    #[allow(clippy::too_many_arguments)]
    fn admit_loaded_parts<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        (base, cold): (EntityBase, ColdBase),
        bounds: Aabb,
        part_ids: &[mod_api::EntityId],
        raw: Option<Tag>,
        column: fn(&mut LevelBodies) -> &mut SlotColumn<T>,
        body: T,
    ) -> Option<EntityKey> {
        let kind = base.kind;
        let key = entity_io::admit_loaded_body_with_raw(
            self,
            lp,
            base,
            cold,
            bounds,
            FamilyBody::for_entity(kind, false, is_thrown_projectile(kind)),
            part_ids,
            true,
            raw,
            move |bodies, key| {
                column(bodies).insert(key, body);
            },
        )?;
        self.sync_family_slots(lp, key);
        Some(key)
    }

    #[allow(clippy::too_many_arguments)]
    fn admit_loaded_raw<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        raw: Tag,
        id: u32,
        kind: &str,
        uuid: Option<[i32; 4]>,
        random: Option<sunrise_core::random::EntityRandom>,
        bounds: Aabb,
        part_ids: &[mod_api::EntityId],
        column: fn(&mut LevelBodies) -> &mut SlotColumn<T>,
        body: T,
    ) -> Option<EntityKey> {
        let parts = Self::decode_loaded_base(&raw, None, id, kind, uuid, random)?;
        self.admit_loaded_parts(lp, parts, bounds, part_ids, Some(raw), column, body)
    }

    /// `Entity.load` into the store: base fields and tags from `tag`, unknown top-level keys kept (OD-G3(a)), then the family body.
    #[allow(clippy::too_many_arguments)]
    fn admit_loaded<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: &Tag,
        known_keys: &[&str],
        id: u32,
        kind: &str,
        uuid: Option<[i32; 4]>,
        random: Option<sunrise_core::random::EntityRandom>,
        bounds: Aabb,
        part_ids: &[mod_api::EntityId],
        raw: Option<Tag>,
        column: fn(&mut LevelBodies) -> &mut SlotColumn<T>,
        body: T,
    ) -> Option<EntityKey> {
        let parts = Self::decode_loaded_base(
            tag,
            raw.is_none().then_some(known_keys),
            id,
            kind,
            uuid,
            random,
        )?;
        self.admit_loaded_parts(lp, parts, bounds, part_ids, raw, column, body)
    }

    /// A saved evoker fangs.
    fn load_fangs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        uuid: Option<[i32; 4]>,
        tag: Tag,
    ) {
        let Some(at) = entity_nbt::position(&tag) else {
            return;
        };
        let id = commit_next_entity_id(&mut self.server.next_entity);
        let delay = sunrise_sim::save::number(tag.get("Warmup")).unwrap_or(0) as i32;
        let owner = self.loaded_fangs_owner(lp, &tag);
        let (random, uuid) = with_constructor_random_and_uuid(uuid);
        // `EvokerFangs`' 0.5 x 0.8 box; the base codec reads `Fire` and `HasVisualFire`.
        let bounds = box_at(at, 0.5, f64::from(0.8_f32));
        let raw = sanitize_remembered_raw(tag.clone());
        if self
            .admit_loaded_raw(
                lp,
                raw,
                id,
                "minecraft:evoker_fangs",
                uuid,
                Some(random),
                bounds,
                &[],
                |b| &mut b.fangs,
                sunrise_gameplay_common::game::fangs_common::Fangs::new(delay, owner),
            )
            .is_some()
        {
            self.remember_sidecars(lp, id, uuid, &tag);
        }
    }

    /// `ShulkerBullet.readAdditionalSaveData`'s `Target`, resolved over the UUID
    /// bridge: the `Who` of the loaded player or mob that UUID names, or `None`
    /// for one that is not here. Vanilla keeps the UUID and re-resolves it every
    /// tick; a `Who` can only name an entity in the level, so a target that is
    /// away leaves the bullet with none and it falls (`ShulkerBullet.tick`).
    fn bullet_target(&self, lp: &crate::game::server_side::ServerTurn, tag: &Tag) -> Option<Who> {
        self.resolve_who_by_uuid(lp, entity_nbt::bullet_target(tag)?)
    }

    /// A saved armor stand.
    pub fn load_armor_stand(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        advance_entity_id_counter(&mut self.server.next_entity);
        let Some((mut a, at, ..)) = entity_nbt::armor_stand_from_nbt(&tag) else {
            return;
        };
        let mut tag = tag;
        let riders = self.take_passengers(lp, &mut tag);
        a.live
            .retain_supplier(self.common.motion.attributes(), "minecraft:armor_stand");
        // Entity.<init>: its own random's first draws, saved UUID or not.
        let (mut random, uuid) = with_constructor_random_and_uuid(uuid);
        // LivingEntity initial yaw draw.
        random.next_float();
        let (id, bounds) = (self.server.next_entity, a.bounds_at(at));
        let raw = self.prepare_remembered_before_bound_install(
            lp,
            id,
            uuid,
            tag,
            &mut a.attachment_lifetime,
        );
        let admitted = self.admit_loaded_raw(
            lp,
            raw,
            id,
            "minecraft:armor_stand",
            uuid,
            Some(random),
            bounds,
            &[],
            |b| &mut b.armor_stands,
            a,
        );
        if admitted.is_some() {
            self.load_passengers(lp, id, riders);
        }
    }

    /// The saved ender dragon.
    pub fn load_dragon(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        self.load_dragon_from_disk(lp, tag, uuid, true);
    }

    /// The ender dragon from `tag`; only a disk load takes back its `DragonDeathCanceled` mark.
    pub(in crate::game::server_side) fn load_dragon_from_disk(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        from_disk: bool,
    ) {
        // The loaded dragon's own random (`Entity.random`): loading draws nothing from the level's.
        if lp.common.lv.bodies.dragons.iter().next().is_some() {
            return;
        }
        let Some(mut d) = sunrise_gameplay_common::game::dragon_common::Dragon::from_nbt(
            &tag,
            random_source::fresh_entity_random(),
        ) else {
            return;
        };
        // EnderDragon's constructor takes its id and its parts' from the entity counter.
        d.live
            .retain_supplier(self.common.motion.attributes(), "minecraft:ender_dragon");
        let Some((id, parts)) =
            super::dragon::try_reserve_dragon_and_part_ids(&mut self.server.next_entity)
        else {
            return;
        };
        d.id = id;
        let (random, uuid) = with_constructor_random_and_uuid(uuid);
        if from_disk && let Some(saved_uuid) = uuid.or_else(|| entity_nbt::uuid(&tag)) {
            if lp.common.lv.persist.dragon_death_canceled.is_none() {
                let (set, on_disk) = lp.lv.save.0.load_dragon_death_canceled();
                lp.common.lv.persist.dragon_death_canceled = Some(set);
                lp.common.lv.persist.entity_metadata_on_disk = on_disk;
            }
            if lp
                .common
                .lv
                .persist
                .dragon_death_canceled
                .as_mut()
                .is_some_and(|set| set.remove(&saved_uuid))
            {
                d.death_canceled = true;
            }
        }
        let raw = remembered_tags_raw(&tag, entity_nbt::EnderDragonCodec::OWNS);
        self.remember_uuid(lp, id, uuid, &tag);
        // EntityType.ENDER_DRAGON: sized 16 by 8.
        let bounds = box_at(d.position, 16.0, 8.0);
        self.admit_loaded(
            lp,
            &tag,
            entity_nbt::EnderDragonCodec::OWNS,
            id,
            "minecraft:ender_dragon",
            uuid,
            Some(random),
            bounds,
            &parts,
            raw,
            |b| &mut b.dragons,
            d,
        );
    }

    /// A saved end crystal.
    pub(in crate::game::server_side) fn load_crystal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        // The constructor's draws; the saved UUID replaces the one it drew.
        let (drawn, made) = sunrise_gameplay_common::game::dragon_common::Crystal::own_draws();
        let uuid = Some(uuid.unwrap_or(made));
        let Some(mut c) =
            sunrise_gameplay_common::game::dragon_common::Crystal::from_nbt(&tag, drawn)
        else {
            return;
        };
        c.time = sunrise_gameplay_common::game::dragon_common::Crystal::start_time(
            c.position,
            drawn,
            self.common.clock.still(),
        );
        // EndCrystal's constructor takes an id from the entity counter.
        advance_entity_id_counter(&mut self.server.next_entity);
        c.id = self.server.next_entity;
        let (id, bounds) = (c.id, c.bounds());
        let raw = self.prepare_remembered(lp, id, uuid, tag);
        self.admit_loaded_raw(
            lp,
            raw,
            id,
            "minecraft:end_crystal",
            uuid,
            None,
            bounds,
            &[],
            |b| &mut b.crystals,
            c,
        );
    }

    /// A saved item frame.
    pub fn load_item_frame(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        advance_entity_id_counter(&mut self.server.next_entity);
        let Some(mut f) = entity_nbt::item_frame_from_nbt(&tag) else {
            return;
        };
        let Some(kind) = entity_nbt::kind(&tag) else {
            return;
        };
        let item = f.item.take();
        f.set_item(item);
        let (random, uuid) = with_constructor_random_and_uuid(uuid);
        let (id, bounds) = (self.server.next_entity, pair_box(f.bounds()));
        let raw = self.prepare_remembered_before_bound_install(
            lp,
            id,
            uuid,
            tag,
            &mut f.attachment_lifetime,
        );
        self.admit_loaded_raw(
            lp,
            raw,
            id,
            &kind,
            uuid,
            Some(random),
            bounds,
            &[],
            |b| &mut b.item_frames,
            f,
        );
    }

    /// A saved cushion.
    pub fn load_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        advance_entity_id_counter(&mut self.server.next_entity);
        let (Some(c), Some(at)) = (
            entity_nbt::cushion_from_nbt(&tag),
            entity_nbt::position(&tag),
        ) else {
            return;
        };
        let (random, uuid) = with_constructor_random_and_uuid(uuid);
        let (id, bounds) = (self.server.next_entity, pair_box(c.bounds_at(at)));
        let raw = self.prepare_remembered(lp, id, uuid, tag);
        self.admit_loaded_raw(
            lp,
            raw,
            id,
            "minecraft:cushion",
            uuid,
            Some(random),
            bounds,
            &[],
            |b| &mut b.cushions,
            c,
        );
    }

    /// A saved painting, or its compound when its block position is unreadable.
    pub fn load_painting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        key: ChunkKey,
    ) {
        // Painting.readAdditionalSaveData: a `variant` that does not resolve
        // leaves Painting.defineSynchedData's VariantUtils.getAny in place.
        let Some((pos, facing, variant)) = entity_nbt::painting_from_nbt(&tag) else {
            lp.common
                .lv
                .persist
                .unknown
                .entry(key)
                .or_default()
                .push(tag);
            return;
        };
        let Some(v) = world_paintings!(self).saved_or_default(variant.as_deref()) else {
            lp.common
                .lv
                .persist
                .unknown
                .entry(key)
                .or_default()
                .push(tag);
            return;
        };
        let id = commit_next_entity_id(&mut self.server.next_entity);
        let (random, uuid) = with_constructor_random_and_uuid(uuid);
        let mut painting = sunrise_sim::entities::Painting {
            attachment_lifetime: Default::default(),
            pos,
            facing,
            variant: Some(v.id),
            asset: None,
            width: v.width,
            height: v.height,
            check_interval: 0,
            ticks: 0,
        };
        let raw = self.prepare_remembered_before_bound_install(
            lp,
            id,
            uuid,
            tag,
            &mut painting.attachment_lifetime,
        );
        let bounds = pair_box(painting.bounds());
        self.admit_loaded_raw(
            lp,
            raw,
            id,
            "minecraft:painting",
            uuid,
            Some(random),
            bounds,
            &[],
            |b| &mut b.paintings,
            painting,
        );
    }

    /// `Entity.load`: adopt the bounded TAG_LIST_CODEC input as a set.
    /// Keep that adopted Mob state in the retained compound for commands and saves.
    pub(in crate::game::server_side) fn normalize_loaded_mob_tags(tag: &mut Tag) {
        let Tag::Compound(raw) = tag else {
            return;
        };
        let Some(Tag::List(mut tags)) = raw.remove(&"Tags".into()) else {
            return;
        };
        tags.retain(|tag| matches!(tag, Tag::String(_)));
        tags.truncate(1024);
        // LOOKUP
        let mut seen = FxHashSet::default();
        tags.retain(|tag| seen.insert(tag.clone()));
        if !tags.is_empty() {
            raw.insert("Tags".into(), Tag::List(tags));
        }
    }

    /// A passenger that uses the canonical mob NBT loader.
    pub(in crate::game::server_side) fn loads_as_mob_passenger(&self, passenger: &Tag) -> bool {
        entity_nbt::kind(passenger).is_some_and(|k| self.common.res.mob_types().contains_key(&k))
    }

    fn loads_as_passenger(&self, kind: &str) -> bool {
        self.common.res.mob_types().contains_key(kind)
            || super::general::general_type_catalog().slot(kind).is_some()
            || kind == "minecraft:lightning_bolt"
    }

    /// Install each supported passenger in list order. Raw records for an unavailable
    /// general type stay with the vehicle rather than becoming independent entities.
    fn load_passengers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
        riders: Vec<Tag>,
    ) {
        let mut unknown = Vec::new();
        let mut after = None;
        for (ordinal, rider) in riders.into_iter().enumerate() {
            if self.loads_as_mob_passenger(&rider) {
                after = self
                    .load_mob_passenger(lp, vehicle, rider, ordinal, after)
                    .or(after);
            } else if entity_nbt::kind(&rider).as_deref() == Some("minecraft:lightning_bolt") {
                if let Some(key) = self.load_bolt(lp, rider, false)
                    && let Some(bolt) = lp.common.lv.store.base(key).map(|base| base.id)
                    && let Some(mount) = mod_api::EntityId::new(vehicle)
                {
                    after = Some(sunrise_sim::store::codec::SiblingMark::Live(bolt));
                    let _ = self.start_riding_actor(
                        lp,
                        super::actors::ActorRef::Entity(bolt),
                        super::actors::ActorRef::Entity(mount),
                        true,
                        super::ride_transitions::RideCause::Load,
                    );
                }
            } else {
                match self.load_general_passenger(lp, &rider, Some(vehicle)) {
                    Ok(id) => {
                        after = id
                            .and_then(mod_api::EntityId::new)
                            .map(sunrise_sim::store::codec::SiblingMark::Live)
                            .or(after);
                    }
                    Err(()) => {
                        if let Some(kind) = entity_nbt::kind(&rider)
                            && entity_nbt::position(&rider).is_some_and(|at| {
                                self.general_quarantine_admits(lp, &rider, &kind, at)
                            })
                        {
                            unknown.push(rider);
                        }
                    }
                }
            }
        }
        if !unknown.is_empty()
            && let Some(key) = object_memory::key_of_id(lp, vehicle)
        {
            let mut unknown = Some(unknown);
            self.with_server_edit(lp, |edit, _| {
                edit.mutate_raw(key, |slot| {
                    if let (Some(raw), Some(riders)) = (slot.as_mut(), unknown.take()) {
                        add_passengers(raw, riders);
                    }
                });
            });
        }
    }

    /// Whether admission would refuse `uuid` as held in this level by an entity or player in its store.
    fn level_holds_uuid(&self, lp: &crate::game::server_side::ServerTurn, uuid: [i32; 4]) -> bool {
        lp.common
            .lv
            .store
            .by_uuid(sunrise_sim::store::base::uuid_to_u128(uuid))
            .is_some()
    }

    /// One mob passenger record onto `vehicle`; a record refused for a UUID the level holds, whether a mob or a player, stays unchanged, riders included, as a retained branch its vehicle saves in record order.
    fn load_mob_passenger(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
        rider: Tag,
        ordinal: usize,
        after: Option<sunrise_sim::store::codec::SiblingMark<mod_api::EntityId>>,
    ) -> Option<sunrise_sim::store::codec::SiblingMark<mod_api::EntityId>> {
        use sunrise_sim::store::codec::{
            Anchor, BranchId, Provenance, RecordOrigin, RetainedBranch, SiblingMark,
        };
        let refused = entity_nbt::uuid(&rider).is_some_and(|uuid| self.level_holds_uuid(lp, uuid));
        let kept = refused.then(|| rider.clone());
        if let Some(id) = self.load_mob_tree(lp, rider, Some(vehicle)) {
            return mod_api::EntityId::new(id).map(SiblingMark::Live);
        }
        let Some(Tag::Compound(tag)) = kept else {
            return None;
        };
        let anchor = mod_api::EntityId::new(vehicle)?;
        let key = object_memory::key_of_id(lp, vehicle)?;
        let retained = lp.common.lv.store.retained_mut(key)?;
        let id = BranchId(
            retained
                .iter()
                .map(|b| b.id.0)
                .max()
                .map_or(1, |top| top + 1),
        );
        retained.push(RetainedBranch {
            id,
            anchor: Anchor::Live(anchor),
            after,
            ordinal: u16::try_from(ordinal).unwrap_or(u16::MAX),
            tag,
            intake: Provenance {
                origin: RecordOrigin::Generated,
                path: sunrise_sim::save::ownership::OccPath::new(),
            },
        });
        Some(SiblingMark::Branch(id))
    }
    /// The UUIDs `spawn_entity_from_nbt` would add for `tag`, in
    /// `Entity.getSelfAndPassengers` order: the root's, then those of the
    /// riders its loader takes, read as the loaders read them (a malformed
    /// UUID is none). Passengers the loaders keep unloaded or that cannot
    /// attach to a non-serializable vehicle have none here.
    pub(in crate::game::server_side) fn summon_tree_uuids(&self, tag: &Tag) -> Vec<[i32; 4]> {
        let mut uuids: Vec<[i32; 4]> = entity_nbt::entity_uuid(tag).into_iter().collect();
        let kind = entity_nbt::kind(tag).unwrap_or_default();
        let unlisted = is_unlisted(&kind);
        let takes_riders = ((!unlisted && self.listed_kind_takes_riders(&kind))
            || kind == "minecraft:armor_stand"
            || super::general::general_type_catalog().slot(&kind).is_some()
            || (!unlisted
                && !self.listed_kind_takes_riders(&kind)
                && Self::other_takes_passengers(&kind)))
            && sunrise_gameplay_common::game::seats_common::could_accept_passenger(&kind)
            && kind_saves_with_chunk(&kind);
        if takes_riders {
            self.rider_uuids(tag, &mut uuids);
        }
        uuids
    }
    fn rider_uuids(&self, tag: &Tag, uuids: &mut Vec<[i32; 4]>) {
        if let Some(Tag::List(list)) = tag.get("Passengers") {
            for p in list
                .iter()
                .filter(|p| entity_nbt::kind(p).is_some_and(|kind| self.loads_as_passenger(&kind)))
            {
                uuids.extend(entity_nbt::entity_uuid(p));
                let p_kind = entity_nbt::kind(p).unwrap_or_default();
                if sunrise_gameplay_common::game::seats_common::could_accept_passenger(&p_kind)
                    && kind_saves_with_chunk(&p_kind)
                {
                    self.rider_uuids(p, uuids);
                }
            }
        }
    }

    /// The passengers of `id` under `tag`'s `Passengers`, each saved as a passenger with its own riders.
    pub(in crate::game::server_side) fn put_passengers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: &mut Tag,
        id: u32,
    ) {
        let Some(key) = object_memory::key_of_id(lp, id) else {
            return;
        };
        let rows = entity_io::passenger_rows(self, lp, key);
        if !rows.is_empty() {
            add_passengers(tag, rows);
        }
    }

    /// Non-player passengers of `vehicle` in `getPassengers` order.
    pub fn vehicle_passenger_ids(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> Vec<u32> {
        let Some(key) = object_memory::key_of_id(lp, vehicle) else {
            return Vec::new();
        };
        let store = &lp.common.lv.store;
        store
            .riding()
            .passengers_of(ServerOccupant::Entity(key))
            .iter()
            .filter_map(|o| store.base(o.entity_key()?))
            .map(|base| base.id.get())
            .collect()
    }

    /// `Entity.getSelfAndPassengers` of `root`: the root, then its riders in preorder.
    pub(in crate::game::server_side) fn vehicle_tree_ids(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        root: u32,
    ) -> Vec<u32> {
        let mut tree = vec![root];
        let Some(key) = object_memory::key_of_id(lp, root) else {
            return tree;
        };
        let store = &lp.common.lv.store;
        tree.extend(
            store
                .riding()
                .all_passengers_preorder(ServerOccupant::Entity(key))
                .into_iter()
                .filter_map(|o| store.base(o.entity_key()?))
                .map(|base| base.id.get()),
        );
        tree
    }

    /// Read an unsimulated entity without assigning it a new identity.
    pub fn other_from_nbt(
        &self,
        tag: &Tag,
        id: u32,
        kind: &str,
    ) -> Option<sunrise_gameplay_common::game::commands_common::OtherEntity> {
        let mut position = entity_nbt::position(tag)?;
        let knot_check = (kind == "minecraft:leash_knot").then_some(0);
        if knot_check.is_some() {
            // BlockAttachedEntity.setPos -> LeashFenceKnotEntity.recalculateBoundingBox.
            let block = BlockPos::containing(position);
            position = sunrise_sim::mobs::leash::knot_state([block.x, block.y, block.z]).position;
        }
        let interaction = is_interaction(kind).then(|| InteractionState::from_tag(tag));
        let rotation = entity_nbt::rotation(tag);
        Some(
            sunrise_gameplay_common::game::commands_common::OtherEntity {
                size_answer: None,
                attachment_lifetime: Default::default(),
                id,
                kind: kind.to_owned(),
                position,
                yaw: rotation[0],
                pitch: rotation[1],
                interaction,
                knot_check,
            },
        )
    }

    /// An entity of a registered type Sunrise does not simulate; a kind the registry lacks keeps its compound untouched for the chunk's next save and returns `None`.
    pub fn load_other(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut tag: Tag,
        kind: &str,
    ) -> Option<u32> {
        if sunrise_sim::lan::track::settings::kind_by_name(kind).is_none() {
            let at = entity_nbt::position(&tag)?;
            lp.common
                .lv
                .persist
                .unknown
                .entry(chunk_of(at))
                .or_default()
                .push(tag);
            return None;
        }
        strip_finalize(&mut tag);
        let id = candidate_entity_id(self.server.next_entity);
        let other = self.other_from_nbt(&tag, id, kind)?;
        let display = self.read_display_nbt(kind, &tag);
        if let Some(display) = &display {
            display::strip_display_nbt(display, &mut tag);
        }
        let riders = if Self::other_takes_passengers(kind) {
            self.take_passengers(lp, &mut tag)
        } else {
            Vec::new()
        };
        commit_decoded_entity_id(&mut self.server.next_entity, id);
        let (random, uuid) = with_constructor_random_and_uuid(entity_nbt::uuid(&tag));
        let position = other.position;
        let raw = self.prepare_remembered(lp, id, uuid, tag);
        let key = self.admit_loaded_raw(
            lp,
            raw,
            id,
            kind,
            uuid,
            Some(random),
            Aabb::new(position, position),
            &[],
            |b| &mut b.others,
            other,
        )?;
        if let Some(display) = &display {
            self.apply_display_nbt(lp, key, display);
        }
        self.load_passengers(lp, id, riders);
        Some(id)
    }

    /// `EyeOfEnder` from its NBT (`/summon`, a saved chunk): `Entity.load` and `setItem`; it has no target and does not survive (`signalTo` never ran).
    pub fn load_eye(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut tag: Tag,
    ) -> Option<u32> {
        const KIND: &str = "minecraft:eye_of_ender";
        strip_finalize(&mut tag);
        let id = candidate_entity_id(self.server.next_entity);
        let position = entity_nbt::position(&tag)?;
        let item = loaded_eye_item(&tag);
        let riders = if Self::other_takes_passengers(KIND) {
            self.take_passengers(lp, &mut tag)
        } else {
            Vec::new()
        };
        commit_decoded_entity_id(&mut self.server.next_entity, id);
        let (random, uuid) = with_constructor_random_and_uuid(entity_nbt::uuid(&tag));
        let raw = self.prepare_remembered(lp, id, uuid, tag);
        let eye = EyeOfEnder {
            attachment_lifetime: Default::default(),
            target: None,
            life: 0,
            survive: false,
            item: Arc::new(item),
        };
        // `EntityTypes.EYE_OF_ENDER` is 0.25 by 0.25.
        let bounds = box_at(position, 0.25, 0.25);
        self.admit_loaded_raw(
            lp,
            raw,
            id,
            KIND,
            uuid,
            Some(random),
            bounds,
            &[],
            |b| &mut b.eyes,
            eye,
        )?;
        self.load_passengers(lp, id, riders);
        Some(id)
    }

    /// Syncs the eye's `DATA_ITEM_STACK` slot from the body's item.
    pub(in crate::game) fn sync_eye_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        use sunrise_sim::store::classes_generated::EyeOfEnderC;
        let Some(eye) = lp.common.lv.bodies.eyes.get(key) else {
            return;
        };
        let assign = self.display_item_assign(&Some((*eye.item).clone()));
        let at = ServerOccupant::Entity(key);
        self.edit_server_with_bodies(lp, |edit, _| {
            if let Some(mut synced) = edit.synced(at)
                && let Some(mut view) = synced.view::<EyeOfEnderC>()
            {
                let _ = view.assign(EyeOfEnderC::DATA_ITEM_STACK, assign);
            }
        });
    }

    /// `EyeOfEnder.saveWithoutId` from the store: `Entity`'s fields, then `addAdditionalSaveData`'s `Item`.
    pub fn eye_to_nbt(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        include_id: bool,
    ) -> Option<Tag> {
        use entity_nbt::{EyeOfEnderCodec, EyeOfEnderFields};
        let store = &lp.common.lv.store;
        let (base, held) = (store.base(key)?, store.cold(key)?);
        let eye = lp.common.lv.bodies.eyes.get(key)?;
        let unknown = entity_io::unknown_nbt_view(store, key)?;
        let mut out = sunrise_core::nbt::Compound::new();
        if include_id {
            out.insert("id".into(), Tag::String("minecraft:eye_of_ender".into()));
        }
        EntityBaseCodec.write_base_with_unknown(
            base,
            held,
            unknown,
            entity_io::family_known_keys(base.kind),
            &mut out,
        );
        // A non-living entity never counts `invulnerable_time` down, so it saves as loaded; a thrown eye was never loaded and keeps the constructor's 0.
        let mut fields = match store.raw(key) {
            Some(Tag::Compound(raw)) => match EyeOfEnderCodec::read_fields(raw) {
                Decoded::Known(fields) => fields,
                _ => EyeOfEnderFields::default(),
            },
            _ => EyeOfEnderFields::default(),
        };
        fields.item = Some(sunrise_items::item_nbt::item_to_nbt(
            &eye.item,
            self.common.res.items(),
        ));
        EyeOfEnderCodec::write_fields(&fields, &mut out);
        Some(Tag::Compound(out))
    }

    /// Writes a kept entity's own slots: an interaction's width, height and response.
    pub(in crate::game) fn sync_other_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        use sunrise_sim::store::classes_generated::InteractionC;
        let Some((width, height, response)) = lp
            .common
            .lv
            .bodies
            .others
            .get(key)
            .and_then(|o| o.interaction.as_ref())
            .map(|i| (i.width, i.height, i.response))
        else {
            return;
        };
        let at = ServerOccupant::Entity(key);
        self.edit_server_with_bodies(lp, |edit, _| {
            if let Some(mut synced) = edit.synced(at)
                && let Some(mut view) = synced.view::<InteractionC>()
            {
                let _ = view.set(InteractionC::DATA_WIDTH_ID, width);
                let _ = view.set(InteractionC::DATA_HEIGHT_ID, height);
                let _ = view.set(InteractionC::DATA_RESPONSE_ID, response);
            }
        });
    }

    /// A kept entity carries passengers in its save when it accepts and saves (a quarantined record is kept whole, never a live entity).
    pub(in crate::game::server_side) fn other_takes_passengers(kind: &str) -> bool {
        sunrise_gameplay_common::game::seats_common::could_accept_passenger(kind)
            && kind_saves_with_chunk(kind)
            && !super::general::quarantined_kind(kind)
    }

    /// The compound of an entity Sunrise does not simulate, with its current
    /// position, rotation and UUID.
    pub fn other_to_nbt(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        o: &sunrise_gameplay_common::game::commands_common::OtherEntity,
        uuid: [i32; 4],
    ) -> Tag {
        self.other_tag(lp, o, uuid, true)
    }

    pub(in crate::game::server_side) fn other_tag(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        o: &sunrise_gameplay_common::game::commands_common::OtherEntity,
        uuid: [i32; 4],
        include_id: bool,
    ) -> Tag {
        let key = object_memory::key_of_id(lp, o.id);
        let mut tag = key
            .and_then(|key| lp.common.lv.store.raw(key))
            .cloned()
            .unwrap_or_else(|| Tag::Compound(Default::default()));
        let marker = matches!(o.kind.as_str(), "minecraft:marker" | "marker");
        if marker || o.interaction.is_some() {
            if !marker {
                write_static_entity_fields(&mut tag);
            }
            let base = entity_nbt::Base {
                id: &o.kind,
                uuid,
                position: o.position,
                motion: entity_nbt::motion(&tag),
                rotation: [o.yaw, o.pitch],
                on_ground: entity_nbt::flag(&tag, "OnGround"),
                fall_distance: sunrise_sim::save::float(tag.get("fall_distance")).unwrap_or(0.0),
            };
            let mut out = entity_nbt::EntityTagWriter::from_saved(tag);
            base.write(&mut out, include_id);
            // Marker.addAdditionalSaveData is empty.
            if let Some(state) = &o.interaction {
                state.write(&mut out);
            }
            return out.finish();
        }
        if let Tag::Compound(c) = &mut tag {
            if include_id {
                c.insert("id".into(), Tag::String(o.kind.as_str().into()));
            } else {
                c.remove(&"id".into());
            }
            c.insert(
                "Pos".into(),
                sunrise_sim::save::doubles(&[o.position.x, o.position.y, o.position.z]),
            );
            c.insert(
                "Rotation".into(),
                sunrise_sim::save::floats(&[o.yaw, o.pitch]),
            );
            c.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
        }
        let display = key
            .and_then(|key| lp.common.lv.store.body(key))
            .and_then(|body| body.display_body());
        if display.is_some() || is_interaction(&o.kind) {
            write_static_entity_fields(&mut tag);
        }
        if let Some(display) = display {
            display::write_display_nbt(
                display,
                self.common.pack.assets.registry,
                self.common.res.items(),
                &mut tag,
            );
        }
        // LeashFenceKnotEntity still writes the common fields of Entity.saveWithoutId, which its own save leaves out.
        if o.kind == "minecraft:leash_knot" {
            entity_nbt::fill_common_defaults(&mut tag);
        }
        with_raw(tag, None) // Entity.saveWithoutId's flags, as booleans.
    }
    /// `Entity.getVehicle` of entity `id`, when the vehicle is an entity.
    fn vehicle_of(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<u32> {
        let store = &lp.common.lv.store;
        let vehicle = store
            .riding()
            .vehicle_of(ServerOccupant::Entity(object_memory::key_of_id(lp, id)?))?;
        Some(store.base(vehicle.entity_key()?)?.id.get())
    }
    fn riding_root(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<u32> {
        let mut root = id;
        for _ in 0..=self.riding_link_limit(lp) {
            match self.vehicle_of(lp, root) {
                Some(parent) => root = parent,
                None => return Some(root),
            }
        }
        None
    }

    pub(in crate::game) fn write_entity_attachments(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: &mut Tag,
        id: u32,
    ) {
        let encode_context = self.attachment_codec_context(lp);
        write_attachments(
            tag,
            id,
            &self.common.entity_attachments,
            encode_context.as_ref(),
        );
    }

    /// The root vehicle `root` with its passengers (`Entity.save`).
    pub fn vehicle_tree_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        root: u32,
    ) -> Option<Tag> {
        let key = object_memory::key_of_id(lp, root)?;
        entity_io::encode_entity_with_children(self, lp, key, TopEncode::Save, None)
    }
    /// Live entity tree encoded via `SavePurpose::Clone` (`Entity.saveWithoutId`, mounted or not).
    pub fn entity_nbt_for_clone(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<Tag> {
        let key = object_memory::key_of_id(lp, id)?;
        entity_io::copy_entity_nbt(self, lp, key)
    }
    /// `ServerPlayer.saveParentVehicle`: a player riding `vehicle` saves
    /// RootVehicle {Attach: that mount's UUID, Entity: the root vehicle with
    /// its passengers}, only while it is the root's one player passenger
    /// (`Entity.hasExactlyOnePlayerPassenger`); `others` are the vehicles the
    /// other players in the level ride. With the root and the mount's UUID.
    pub(in crate::game::server_side) fn parent_vehicle_tag(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: Option<u32>,
        others: &[u32],
    ) -> Option<(Tag, u32, [i32; 4])> {
        let vehicle = vehicle?;
        let root = parent_vehicle_root(vehicle, others, |id| self.vehicle_of(lp, id))?;
        if resident_memory::is_transient_id(&lp.common.lv.store, root) {
            return None;
        }
        let entity = self.vehicle_tree_nbt(lp, root)?;
        let attach = lp
            .common
            .lv
            .store
            .base(object_memory::key_of_id(lp, vehicle)?)?
            .uuid;
        Some((root_vehicle_tag(attach, entity), root, attach))
    }

    /// On logout the sole player's tree leaves even if its root opts out of saving.
    pub fn snapshot_parent_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
        others: &[u32],
        remove: bool,
    ) -> Option<(Tag, [i32; 4])> {
        let saved = self.parent_vehicle_tag(lp, Some(vehicle), others);
        if remove {
            let root = saved.as_ref().map(|(_, root, _)| *root).or_else(|| {
                parent_vehicle_root(vehicle, others, |id| self.vehicle_of(lp, id))
                    .filter(|&root| resident_memory::is_transient_id(&lp.common.lv.store, root))
            });
            if let Some(root) = root {
                self.remove_vehicle_tree(lp, root);
            }
        }
        saved.map(|(tag, _, attach)| (tag, attach))
    }
    /// `PlayerList.remove`: the root vehicle and its passengers leave the
    /// world with the player (`setRemoved(UNLOADED_WITH_PLAYER)`).
    pub fn remove_vehicle_tree(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        root: u32,
    ) {
        let gone = self.vehicle_tree_ids(lp, root);
        #[cfg(feature = "state-digest")]
        crate::game::state_transcript::record_vehicle_tree_departures(
            self,
            lp,
            &gone,
            Some("unloaded_with_player"),
        );
        self.remove_vehicle_rows(
            lp,
            &gone,
            sunrise_sim::store::base::RemovalReason::UnloadedWithPlayer,
        );
        for id in gone {
            self.forget_entity(lp, id);
        }
    }

    #[inline(always)]
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn extract_vehicle_rows_for_reconstruction(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ids: Vec<u32>,
    ) {
        self.remove_vehicle_rows(
            lp,
            &ids,
            sunrise_sim::store::base::RemovalReason::ChangedDimension,
        );
        for id in ids {
            self.detach_entity(lp, id);
        }
    }

    /// Drop objects after the caller captured the tree, before forgetting or transferring its state.
    pub(in crate::game::server_side) fn remove_vehicle_rows(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gone: &[u32],
        reason: sunrise_sim::store::base::RemovalReason,
    ) {
        use crate::game::natural_spawning::NaturalAdmission;
        if let Some(NaturalAdmission::Placed { level, id, .. }) = &self.server.natural_admission
            && *level == lp.common.lv.dim()
            && gone.contains(&id.get())
            && let Some(key) = object_memory::key_of_id(lp, id.get())
        {
            self.detach_natural_candidate(lp, *id, key);
        }
        for &id in gone {
            self.common.release_vehicle_container(&mut lp.common, id);
        }
        let keys: Vec<(EntityKey, Family, u32)> = gone
            .iter()
            .filter_map(|&id| {
                let key = object_memory::key_of_id(lp, id)?;
                let family = store_family(lp.common.lv.store.base(key)?.kind)?;
                Some((key, family, id))
            })
            .collect();
        if keys.is_empty() {
            return;
        }
        for &(key, _, id) in &keys {
            self.release_living_departure(lp, key, id);
            resident_memory::release_score_destroyed(
                &lp.common.lv.store,
                &mut lp.common.lv.persist,
                key,
                id,
            );
        }
        self.ensure_host_store_scope(lp);
        let Ok(pin) = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
        else {
            return;
        };
        if !self.common.transactions.is_empty() {
            self.ensure_host_store_scope(lp);
        }
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server(self.server.levels.0.directory_mut(), pin);
        for &(key, _, _) in &keys {
            edit.remove(key, reason);
        }
        edit.commit();
        for (key, family, _) in keys {
            if family == Family::Boat && !self.common.transactions.is_empty() {
                if let Some(boat) = lp.common.lv.bodies.boats.remove(key) {
                    self.journal_removed_boat(lp, key, boat);
                }
            } else if family == Family::Knot && !self.common.transactions.is_empty() {
                if let Some(knot) = lp.common.lv.bodies.knots.remove(key) {
                    self.journal_removed_knot(lp, key, knot);
                }
            } else {
                lp.common.lv.bodies.remove(family, key);
            }
        }
    }
    /// The vehicle with this UUID, among the ones in the world.
    pub fn vehicle_by_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: [i32; 4],
    ) -> Option<u32> {
        let store = &lp.common.lv.store;
        let key = store
            .by_uuid(sunrise_sim::lan::playerdata::ints_uuid(uuid))?
            .entity_key()?;
        let base = store.base(key).filter(|base| !base.is_removed())?;
        let id = base.id.get();
        use sunrise_gameplay_common::game::{GameGameExt3 as _, commands_common::Target};
        let dim = lp.common.lv.dim().key();
        let vehicle = match store_family(base.kind)? {
            Family::Mob => true,
            Family::Boat => self.resident_source_target_visible(lp, dim, Target::Boat(id)),
            Family::Cart => self.resident_source_target_visible(lp, dim, Target::Cart(id)),
            _ => false,
        };
        (vehicle || self.seat(lp, id).is_some()).then_some(id)
    }
    /// A vehicle already in the world that was restored from the player's file
    /// during this load (not any entity whose UUID is remembered).
    pub fn restored_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: [i32; 4],
    ) -> Option<u32> {
        if !lp.common.lv.persist.restored.contains(&uuid) {
            return None;
        }
        self.vehicle_by_uuid(lp, uuid)
    }
    /// Vanilla stores the root entity in the player's file, outside chunk entities.
    /// Keep the raw wrapper until attachment succeeds, including unsupported trees.
    pub fn restore_saved_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        uuid: [i32; 4],
        raw: Option<&Tag>,
    ) -> Option<u32> {
        if let Some(id) = self.vehicle_by_uuid(lp, uuid) {
            return Some(id);
        }
        let tag = raw?.get("RootVehicle")?.get("Entity")?.clone();
        let root_uuid = entity_nbt::uuid(&tag)?;
        let kind = entity_nbt::kind(&tag)?;
        if !self.common.res.mob_types().contains_key(&kind)
            && sunrise_gameplay_common::game::boats_common::any_boat_wood(&kind).is_none()
            && super::minecarts::CartKind::from_id(&kind).is_none()
            && super::general::general_type_catalog().slot(&kind).is_none()
            && kind != "minecraft:armor_stand"
            && !(Self::other_takes_passengers(&kind) && self.entity_type_exists(&kind))
        {
            return None;
        }
        if self.vehicle_by_uuid(lp, root_uuid).is_none() {
            let at = entity_nbt::position(&tag)?;
            let key = (
                (at.x.floor() as i32).div_euclid(16),
                (at.z.floor() as i32).div_euclid(16),
            );
            lp.common.lv.persist.restored.insert(root_uuid);
            lp.common.lv.world.queue_entity_nbt(key, vec![tag]);
            self.spawn_loaded_entities(lp);
        }
        lp.common.lv.persist.restored.insert(uuid);
        self.vehicle_by_uuid(lp, uuid)
    }
    /// The UUID of the tree root a player compound's `RootVehicle.Entity` carries.
    fn saved_root_uuid(raw: Option<&Tag>) -> Option<[i32; 4]> {
        entity_nbt::uuid(raw?.get("RootVehicle")?.get("Entity")?)
    }
    /// K11.O: the `RootVehicle` at `[0]` of `player`'s file is `Stale`, so its tree lives elsewhere and must not be remounted.
    pub(in crate::game::server_side) fn saved_vehicle_stale(
        &self,
        player: [i32; 4],
        raw: Option<&Tag>,
    ) -> bool {
        let Some(root_uuid) = Self::saved_root_uuid(raw) else {
            return false;
        };
        let Some(ownership) = self
            .server
            .session
            .0
            .root()
            .ok()
            .and_then(|root| root.ownership())
        else {
            return false;
        };
        let Ok(mut world) = ownership.lock() else {
            log::warn!("Sunrise: ownership log poisoned; vehicle {root_uuid:?} restores unchecked");
            return false;
        };
        let file = sunrise_sim::save::ownership::SaveFile::Player(player);
        if let Err(error) = world.settle_readers(&file) {
            log::warn!("Sunrise: {file:?} stays undecided before vehicle restore: {error}");
        }
        let Some(seq) = world
            .state()
            .authority()
            .publications()
            .last_decided_seq(&file)
        else {
            return false;
        };
        let slot = sunrise_sim::save::ownership::OccurrenceRef {
            r#gen: sunrise_sim::save::ownership::RecordGen { file, seq },
            path: sunrise_sim::save::ownership::OccPath::from_slice(&[0]),
            root_uuid,
        };
        let state = world.state();
        let owner = state.authority().owner_of_occurrence(&slot);
        owner == sunrise_sim::save::handoff::OccurrenceOwner::Stale
    }
    /// K11.O §7.5: after a restore attempt the saved tree's persisted owner follows who rides it now.
    pub(in crate::game::server_side) fn settle_saved_vehicle_owner(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        raw: Option<&Tag>,
    ) {
        let Some(root) = Self::saved_root_uuid(raw).and_then(|uuid| {
            lp.common
                .lv
                .store
                .by_uuid(sunrise_sim::lan::playerdata::ints_uuid(uuid))
        }) else {
            return;
        };
        entity_io::settle_vehicle_owner(self, lp, root);
    }
    /// `ServerPlayer.loadAndSpawnParentVehicle`: the ride the player's file
    /// names, once the vehicle is in the world.
    pub(in crate::game::server_side) fn restore_root_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if self.server.serving.is_some()
            || self.common.options.dedicated.is_some()
            || self.server_acting_vehicle_id(lp).is_some()
            || lp.common.pl.player.is_none()
        {
            return;
        }
        let Some(uuid) = self.server.pending_vehicle else {
            return;
        };
        let raw = lp.pl.data.persistent.clone();
        let player = self.common.level.ensure_player_uuid();
        let stale = self.saved_vehicle_stale(player, raw.as_ref());
        let restored = if stale {
            None
        } else {
            self.restore_saved_vehicle(lp, uuid, raw.as_ref())
        };
        if stale || restored.is_some() {
            if let Some(Tag::Compound(p)) = &mut lp.pl.data.persistent {
                p.remove(&"RootVehicle".into());
            }
            self.server.pending_vehicle = None;
        }
        if stale {
            return;
        }
        // `PlayerList.placeNewPlayer` boards the saved vehicle through `startRiding`, so `addPassenger` places it.
        if let Some(id) = restored
            && let Some(rider) = self.acting_player_actor(lp)
            && let Some(vehicle) = mod_api::EntityId::new(id)
        {
            let _ = self.start_riding_actor(
                lp,
                rider,
                super::actors::ActorRef::Entity(vehicle),
                true,
                super::ride_transitions::RideCause::Load,
            );
        }
        self.settle_saved_vehicle_owner(lp, raw.as_ref());
    }
    /// A mob's entity tag with the mobs riding it under `Passengers`.
    pub fn mob_tree_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Tag {
        self.mob_object_tree_nbt(lp, key)
    }

    pub(in crate::game::server_side) fn mob_tree_tag_without_id(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<Tag> {
        entity_io::inspect_entity_nbt(self, lp, key, false)
    }
    /// A hive stores just its entering bee, not its riding tree.
    pub(in crate::game::server_side) fn mob_own_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Tag {
        self.mob_object_nbt(lp, key)
    }
    /// Forget the records of an entity that left the world.
    pub fn forget_entity(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        if let Some(key) = object_memory::key_of_id(lp, id) {
            self.with_server_edit(lp, |edit, _| {
                resident_memory::set_transient(edit, key, false);
                edit.clear_life_bits(key, RuntimeBits::SCORE_DESTROYED);
                edit.replace_raw(key, None);
            });
        }
        forget_entity_in_level(&mut lp.common.lv, id);
        self.forget_entity_initialization(lp, mod_api::Holder::Entity(id));
        self.common.entity_attachments.remove(&id);
        self.common.entity_attachments.remove_collider(id);
    }
    /// What a discarded entity leaves in the game's own tables, once its level's are forgotten.
    pub(in crate::game) fn forget_entity_globals(&mut self, id: u32) {
        self.common
            .entity_initialization
            .initialized
            .remove(&mod_api::Holder::Entity(id));
        self.common.entity_attachments.remove(&id);
        self.common.entity_attachments.remove_collider(id);
    }
    /// Detach a travelling entity without discarding its in-memory attachments.
    pub fn detach_entity(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        if let Some(key) = object_memory::key_of_id(lp, id) {
            lp.common.lv.bodies.remove_piston_movement(key);
            self.with_server_edit(lp, |edit, persist| {
                resident_memory::clear_score_destroyed(edit, persist, id);
                edit.replace_raw(key, None);
            });
        } else {
            lp.common
                .lv
                .persist
                .released_score_destroyed
                .retain(|&(_, entry_id)| entry_id != id);
        }
        lp.common.lv.persist.untrack_scored(id);
    }
    /// The compound a crystal or the dragon was loaded with, found again by type
    /// and position.
    pub(in crate::game::server_side) fn persist_anon<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        kind: &str,
        p: Vec3,
    ) -> Option<&'a Tag> {
        lp.common
            .lv
            .persist
            .anon
            .get(&anon_key(kind, p))
            .map(|(_, raw)| raw)
    }
    /// `Entity.applyEffectsFromBlocks` on a fire-immune entity that is not
    /// burning (`EndCrystal.tick`): the loaded `Fire` is reset to
    /// `-getFireImmuneTicks()`, which is 0.
    pub fn clear_crystal_fire(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        for (_, crystal) in lp.common.lv.bodies.crystals.iter_mut() {
            crystal.fire = 0;
        }
    }

    pub fn crystal_nbt(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        crystal: &sunrise_gameplay_common::game::dragon_common::Crystal,
    ) -> Tag {
        let uuid = sunrise_gameplay_common::game::commands_common::entity_uuid_of(
            &lp.common.lv.store,
            crystal.id,
        )
        .unwrap_or_default();
        let raw = object_memory::key_of_id(lp, crystal.id)
            .and_then(|key| lp.common.lv.store.raw(key))
            .or_else(|| self.persist_anon(lp, "minecraft:end_crystal", crystal.position));
        crystal.to_nbt(uuid, raw)
    }

    /// Replace the store's raw NBT of the entity with id `id`, for fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn replace_persist_raw(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        raw: Option<Tag>,
    ) -> Option<Tag> {
        let key = object_memory::key_of_id(lp, id)?;
        self.with_server_edit(lp, |edit, _| edit.replace_raw(key, raw))
            .flatten()
    }

    /// `Entity.isSilent`: the store's synced base holds it for every entity in the level.
    pub(in crate::game) fn entity_silent(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        object_memory::key_of_id(lp, id)
            .and_then(|key| lp.common.lv.store.base(key))
            .is_some_and(|base| base.synced().silent())
    }
    fn remember_sidecars(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: Option<[i32; 4]>,
        tag: &Tag,
    ) {
        self.restore_portal_cooldown(lp, id, tag);
        self.remember_uuid(lp, id, uuid, tag);
    }
    fn prepare_remembered(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Tag {
        self.remember_sidecars(lp, id, uuid, &tag);
        sanitize_remembered_raw(tag)
    }
    pub(in crate::game::server_side) fn remember(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: Option<[i32; 4]>,
        tag: Tag,
    ) {
        let raw = self.prepare_remembered(lp, id, uuid, tag);
        if let Some(key) = object_memory::key_of_id(lp, id) {
            self.with_server_edit(lp, |edit, _| {
                edit.replace_raw(key, Some(raw));
            });
        }
    }
    #[inline(always)]
    fn prepare_remembered_before_bound_install(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: Option<[i32; 4]>,
        tag: Tag,
        lifetime: &mut sunrise_mod_runtime::attachments::AttachmentLifetime,
    ) -> Tag {
        let raw = self.prepare_remembered(lp, id, uuid, tag);
        self.bind_saved_entity_attachments(lp, id, lifetime);
        raw
    }

    /// The UUID entity `id` was loaded with, and the attachments `tag` saved under it.
    pub fn remember_uuid(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: Option<[i32; 4]>,
        tag: &Tag,
    ) {
        // `EntityType.create` then `Entity.load`: the constructing listeners set their
        // values first and the saved attachments are read over them. An entity whose map
        // is already live (told before) keeps it, as before.
        let live = self.common.entity_attachments.contains_key(&id);
        if let Some(kind) = text(tag.get("id")) {
            self.initialize_entity(lp, mod_api::Holder::Entity(id), &kind);
        }
        read_attachments(tag, id, &mut self.common.entity_attachments, live);
        self.load_saved_collider(lp, id, tag);
        self.join_saved_team_with_uuid(lp, id, uuid, tag);
    }
    pub(in crate::game::server_side) fn join_saved_team(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        tag: &Tag,
    ) {
        self.join_saved_team_with_uuid(lp, id, None, tag);
    }
    fn join_saved_team_with_uuid(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: Option<[i32; 4]>,
        tag: &Tag,
    ) {
        if tag.get("Team").is_none() {
            return;
        }
        let Some(uuid) = uuid.or_else(|| self.entity_uuid_in_level(lp, id)) else {
            return;
        };
        if join_saved_team(&mut self.common.score.board, &uuid_text(uuid), tag) {
            lp.common.lv.persist.track_scored(id, uuid);
        }
    }
    /// The player or the level's mob a saved UUID names; `None` for nothing loaded here, never a stand-in.
    pub(in crate::game) fn resolve_who_by_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: [i32; 4],
    ) -> Option<Who> {
        let raw = sunrise_sim::lan::playerdata::ints_uuid(uuid);
        if self.select_player_by_uuid(lp, raw).is_some() {
            return Some(Who::Player);
        }
        let store = &lp.common.lv.store;
        let key = store.by_uuid(raw)?.entity_key()?;
        if !lp.common.lv.bodies.mobs.contains(key) {
            return None;
        }
        Some(Who::Mob(store.base(key)?.id.get()))
    }
    /// The mob in the level with a UUID.
    pub fn mob_by_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: [i32; 4],
    ) -> Option<u32> {
        match self.resolve_who_by_uuid(lp, uuid) {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        }
    }
    /// The UUID of the live entity, player or dragon part `id` names in the level, read without minting one.
    pub fn entity_uuid_in_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<[i32; 4]> {
        match mod_api::EntityId::new(id).and_then(|eid| lp.common.lv.store.by_id(eid)) {
            Some(ServerOccupant::Entity(key)) => lp
                .common
                .lv
                .store
                .base(key)
                .filter(|base| !base.is_removed())
                .map(|base| base.uuid),
            Some(ServerOccupant::Player(body)) => self
                .server
                .players
                .identity(body.key)
                .map(|identity| sunrise_sim::lan::playerdata::uuid_ints(identity.uuid)),
            None => self
                .resident_dragon_part_source(lp, id)
                .map(|(dragon, part)| dragon.parts[part].3),
        }
    }
    /// A live mob's UUID; the zero UUID when `id` names nothing in the level.
    pub fn mob_uuid(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> [i32; 4] {
        self.entity_uuid_in_level(lp, id).unwrap_or_default()
    }
    pub fn uuid_for(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> [i32; 4] {
        self.entity_uuid_in_level(lp, id).unwrap_or_default()
    }

    pub(in crate::game) fn entity_set_persistent(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: mod_api::EntityRef,
        persistent: bool,
    ) -> std::result::Result<bool, mod_api::LevelWriteError> {
        use sunrise_gameplay_common::game::commands_common::Target;
        let id = entity.id().get();
        match self.native_entity_target(lp, entity) {
            None | Some(Target::Player | Target::Guest(_) | Target::DragonPart(_)) => {
                return Ok(false);
            }
            Some(Target::Spawner(_)) => {
                if object_memory::key_of_id(lp, id)
                    .and_then(|key| lp.common.lv.bodies.ominous_spawners.get(key))
                    .is_none()
                {
                    return Ok(false);
                }
            }
            Some(_) => {}
        }
        let Some(key) = object_memory::key_of_id(lp, id) else {
            return Ok(false);
        };
        let _ = self.with_server_edit(lp, |edit, _| {
            resident_memory::set_transient(edit, key, !persistent);
        });
        Ok(true)
    }

    /// `BlockState.CODEC`: a block name, or `{id, properties}` with each property read alone.
    pub fn state_from_nbt(&self, tag: &Tag) -> Option<BlockStateId> {
        entity_nbt::state_from_nbt(self.common.pack.assets.registry, tag)
    }
    /// `PersistentEntitySectionManager.storeChunkSections`: save each column by section and then by entry order.
    pub fn entity_chunks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &HashSet<(i32, i32)>,
        remove: bool,
    ) -> Vec<((i32, i32), Vec<Tag>)> {
        let purpose = if remove {
            EntitySnapshot::Unload
        } else {
            EntitySnapshot::Save
        };
        self.snapshot_entity_chunks(lp, keys, purpose).0
    }

    /// The entity NBT in `keys` plus the unknown records kept for them; a mob seated on a player gets off first, except beside a legacy landing.
    pub fn snapshot_entity_chunks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &HashSet<ChunkKey>,
        purpose: EntitySnapshot,
    ) -> (Vec<(ChunkKey, Vec<Tag>)>, HashSet<ChunkKey>) {
        if !matches!(purpose, EntitySnapshot::Landing) {
            self.eject_player_riders(lp, None);
        }
        let structure = matches!(purpose, EntitySnapshot::Structure);
        // LOOKUP: a native discard takes effect before the physical removal sweep.
        let mut removed_keys = FxHashSet::default();
        // LOOKUP: keyless deferred removals match by wire id until physical sweep.
        let mut removed_ids = FxHashSet::default();
        for &(target, entry_key) in &lp.common.lv.persist.removals {
            if let Some(key) = entry_key {
                removed_keys.insert(key);
            } else if let Some(id) =
                sunrise_gameplay_common::game::commands_common::target_id(target)
            {
                removed_ids.insert(id);
            }
        }
        let mut roots: Vec<(ChunkKey, (u64, u32), EntityKey)> = {
            let store = &lp.common.lv.store;
            store
                .iter_live_bases()
                .filter_map(|(key, base)| {
                    let chunk = chunk_of(base.position());
                    let id = base.id.get();
                    let me = ServerOccupant::Entity(key);
                    let pending_removal =
                        resident_memory::has_life_bit(store, key, RuntimeBits::REMOVAL_PENDING)
                            || removed_keys.contains(&key)
                            || removed_ids.contains(&id);
                    let root = keys.contains(&chunk)
                        && !pending_removal
                        && (structure || !resident_memory::is_transient(store, key))
                        && !store.riding().is_passenger(me);
                    // `EntitySectionStorage.getExistingSectionsInChunk`: packed section Y, then entry order.
                    let order = store.section_of(me).map_or((u64::MAX, u32::MAX), |seat| {
                        (seat.section & 0xF_FFFF, seat.at)
                    });
                    root.then_some((chunk, order, key))
                })
                .collect()
        };
        roots.sort_unstable_by_key(|&(_, order, _)| order);
        // LOOKUP
        let mut out: FxHashMap<ChunkKey, Vec<Tag>> =
            keys.iter().map(|k| (*k, Vec::new())).collect();
        for (chunk, _, key) in roots {
            if let Some(tag) =
                entity_io::encode_entity_with_children(self, lp, key, TopEncode::Save, None)
                && let Some(dest) = out.get_mut(&chunk)
            {
                dest.push(tag);
            }
        }
        for key in keys {
            if let Some(dest) = out.get_mut(key)
                && let Some(list) = lp.common.lv.persist.unknown.get(key)
            {
                dest.extend(list.iter().cloned());
            }
        }
        if matches!(purpose, EntitySnapshot::Unload) {
            self.remove_unloading_entities(lp, keys);
        }
        // ORDER-FREE: each column is its own record; structure captures are sorted below.
        let mut chunks: Vec<_> = out.into_iter().collect();
        if structure {
            sort_structure_entity_columns(&mut chunks);
        }
        (chunks, Default::default())
    }

    /// `Entity.saveWithoutId` of one live entity without its passengers, by family; `None` for a kind that never saves.
    pub(in crate::game) fn own_entity_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        with_id: bool,
    ) -> Option<Tag> {
        let base = lp.common.lv.store.base(key)?;
        let (id, uuid, at, velocity) = (base.id.get(), base.uuid, base.position(), base.velocity);
        let family = store_family(base.kind)?;
        let bodies = &lp.common.lv.bodies;
        let raw = lp.common.lv.store.raw(key);
        let tag = match family {
            Family::Mob => {
                bodies.mobs.contains(key).then_some(())?;
                self.mob_object_tag(lp, key, with_id)
            }
            Family::Item => {
                let mut tag =
                    entity_nbt::item_entity_to_nbt(bodies.items.get(key)?, base, raw, self.items());
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Family::Orb => {
                let anon = anon_raw(&lp.common.lv.persist, "minecraft:experience_orb", at);
                // Entity.saveWithoutId: the live fire, air and portal cooldown.
                let mut tag = with_raw_over(
                    with_raw_over(
                        entity_nbt::orb_to_nbt(bodies.orbs.get(key)?, base),
                        anon.as_ref(),
                        ORB_LIVE,
                    ),
                    raw,
                    ORB_LIVE,
                );
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Family::Projectile => self.projectile_nbt(lp, key, id, at)?,
            Family::Trident => bodies.tridents.get(key)?.to_nbt(
                uuid,
                (at, velocity),
                self.common.pack.assets.registry,
                raw,
                self.common.res.items(),
            ),
            Family::Rocket => {
                let r = bodies.rockets.get(key)?;
                let owner_uuid = match r.guest {
                    Some(conn) => self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| {
                            host.hub
                                .guests
                                .iter()
                                .find(|g| g.conn == conn)
                                .map(|g| sunrise_sim::lan::playerdata::uuid_ints(g.uuid))
                        })
                        .or_else(|| {
                            r.owner_ref
                                .map(|o| sunrise_sim::store::base::u128_to_uuid(o.uuid()))
                        }),
                    None => self.common.level.player_uuid,
                };
                r.to_nbt(
                    uuid,
                    (at, velocity),
                    owner_uuid,
                    raw,
                    self.common.res.items(),
                )
            }
            Family::Tnt => self.tnt_nbt(lp, key),
            Family::Falling => {
                let f = bodies.falling.get(key)?;
                let no_gravity = f.no_gravity || base.synced().no_gravity();
                let saved = match &f.saved {
                    Some(saved) => Some(saved.1.clone()),
                    None => anon_raw(&lp.common.lv.persist, "minecraft:falling_block", at),
                };
                let tag = entity_nbt::falling_block_to_nbt_with_no_gravity(
                    self.state_to_nbt(f.state),
                    at,
                    velocity,
                    f.age,
                    f.drop_item,
                    f.damage,
                    f.fall_distance,
                    f.ground.on_ground,
                    f.rotation,
                    uuid,
                    no_gravity,
                );
                let mut tag = with_raw(tag, saved.as_ref());
                entity_nbt::set_no_gravity_tag(&mut tag, no_gravity);
                if let Tag::Compound(fields) = &mut tag {
                    fields.insert("PortalCooldown".into(), Tag::Int(f.portal.cooldown));
                    // Its simulated fire, not a saved copy's (`with_raw` keeps those).
                    fields.insert("Fire".into(), Tag::Short(f.fire_ticks as i16));
                }
                tag
            }
            Family::Boat => {
                let mut tag = bodies
                    .boats
                    .get(key)?
                    .to_nbt(base, raw, self.common.res.items());
                // AbstractBoat.addAdditionalSaveData: the lead's holder.
                self.write_boat_leash(lp, &mut tag, key);
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Family::Cart => {
                let mut tag = bodies.carts.get(key)?.to_nbt(
                    (at, velocity),
                    uuid,
                    raw,
                    self.common.res.items(),
                );
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Family::ArmorStand => {
                let mut tag = entity_nbt::armor_stand_tag(
                    bodies.armor_stands.get(key)?,
                    base,
                    raw,
                    self.common.res.items(),
                    with_id,
                );
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Family::ItemFrame => entity_nbt::item_frame_to_nbt(
                bodies.item_frames.get(key)?,
                uuid,
                raw,
                self.common.res.items(),
            ),
            Family::Painting => entity_nbt::painting_to_nbt(bodies.paintings.get(key)?, uuid, raw),
            Family::Cushion => entity_nbt::cushion_to_nbt(bodies.cushions.get(key)?, base, raw),
            Family::Crystal => self.crystal_nbt(lp, bodies.crystals.get(key)?),
            Family::Fangs => self.fangs_to_nbt(lp, key, uuid)?,
            Family::OminousSpawner => {
                let s = bodies.ominous_spawners.get(key)?;
                entity_nbt::ominous_item_spawner_to_nbt(
                    &s.item,
                    at,
                    s.spawn_item_after,
                    base.fire_ticks,
                    uuid,
                    s.raw.as_deref(),
                    self.common.res.items(),
                )
            }
            // A dragon's own breath carries no potion and is not written.
            Family::Cloud => {
                let cloud = bodies.clouds.get(key).filter(|c| c.potion.is_some())?;
                area_effect_cloud_to_nbt(cloud, uuid, raw)
            }
            Family::Dragon => {
                let anon = anon_raw(&lp.common.lv.persist, "minecraft:ender_dragon", at);
                with_raw(
                    bodies
                        .dragons
                        .get(key)?
                        .to_nbt(uuid, anon.as_ref(), self.common.res.items()),
                    raw,
                )
            }
            Family::Other => self.other_tag(lp, bodies.others.get(key)?, uuid, with_id),
            Family::EyeOfEnder => self.eye_to_nbt(lp, key, with_id)?,
            Family::General => return self.general_own_nbt(lp, id, false),
            // EntityType.noSave, or a family whose save codec has not landed on its store body.
            Family::Knot | Family::Hook | Family::Bolt => return None,
        };
        Some(tag)
    }

    /// Every chunk that currently holds an in-memory savable entity or kept
    /// unknown record (`PersistentEntitySectionManager.getAllChunksToSave`).
    fn occupied_entity_chunks(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> HashSet<ChunkKey> {
        let store = &lp.common.lv.store;
        let mut keys: HashSet<ChunkKey> = store
            .iter_live_bases()
            .filter(|&(key, base)| !base.is_removed() && !resident_memory::is_transient(store, key))
            .map(|(_, base)| base.position())
            .filter(|at| at.x.is_finite() && at.z.is_finite())
            .map(chunk_of)
            .collect();
        keys.extend(lp.common.lv.persist.unknown.keys().copied());
        keys
    }

    /// `PersistentEntitySectionManager.getAllChunksToSave` / `storeChunkSections`:
    /// a fresh section with entities must read and admit the old records first.
    /// Its later saves replace only from the live section, even once empty.
    pub(in crate::game) fn prepare_entity_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> HashSet<ChunkKey> {
        self.spawn_loaded_entities(lp);
        let mut keys: HashSet<_> = lp.common.lv.world.chunks.keys().copied().collect();
        keys.extend(lp.common.lv.persist.hidden_entity_sections.iter().copied());
        // LOOKUP
        let mut failed = FxHashSet::default();
        loop {
            let mut queued = false;
            for key in self.occupied_entity_chunks(lp) {
                // Skip columns already known-pending from an earlier failed read:
                // keep them out of `keys` (never write) and out of `failed` (only
                // fresh admission failures make `entity_save_complete` error).
                if keys.contains(&key)
                    || failed.contains(&key)
                    || lp.lv.save.0.is_entity_read_failed(key.0, key.1)
                {
                    continue;
                }
                let Ok((read_gen, tags)) = lp.lv.save.0.load_entities_with_gen(key.0, key.1) else {
                    failed.insert(key);
                    continue;
                };
                lp.common.lv.persist.hidden_entity_sections.insert(key);
                keys.insert(key);
                if !tags.is_empty() {
                    // Ownership is already set: queue ordinary admission judged at `read_gen`, not an ignored worker snapshot.
                    lp.common.lv.world.loaded_entities.push(
                        sunrise_level::world::LoadedEntityChunk {
                            key,
                            read_gen,
                            entities: tags
                                .into_iter()
                                .map(sunrise_level::world::PendingEntity::from)
                                .collect(),
                        },
                    );
                    queued = true;
                }
            }
            if !queued {
                lp.common.lv.persist.unreadable_entity_sections = failed.len();
                return keys;
            }
            // Loading entities can itself add or move them to another column.
            self.spawn_loaded_entities(lp);
        }
    }

    /// Save a generated full chunk that finished outside the kept terrain. If the
    /// level already owns its entity section, file the new generation records
    /// there rather than letting the terrain writer replace that section.
    pub(in crate::game) fn save_late_full_chunk(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut chunk: Chunk,
    ) {
        let key = (chunk.x, chunk.z);
        let additions = if lp.common.lv.persist.hidden_entity_sections.contains(&key) {
            std::mem::take(&mut chunk.entities)
        } else {
            Vec::new()
        };
        lp.lv.streaming.save_finished(chunk);
        if !additions.is_empty() {
            lp.common.lv.world.queue_entity_nbt(key, additions);
            if let Err(e) = self.save_entities(lp, false) {
                log::warn!("Sunrise: failed to save entities: {e}");
            }
        }
    }
    #[inline(always)]
    pub(in crate::game) fn save_entity_metadata(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        let dragon = lp
            .common
            .lv
            .bodies
            .dragons
            .iter()
            .next()
            .and_then(|(key, d)| Some((lp.common.lv.store.base(key)?.uuid, d.death_canceled)));
        if let Some((uuid, death_canceled)) = dragon {
            if death_canceled {
                if lp.common.lv.persist.dragon_death_canceled.is_none() {
                    let (set, on_disk) = lp.lv.save.0.load_dragon_death_canceled();
                    lp.common.lv.persist.dragon_death_canceled = Some(set);
                    lp.common.lv.persist.entity_metadata_on_disk = on_disk;
                }
                lp.common
                    .lv
                    .persist
                    .dragon_death_canceled
                    .get_or_insert_with(Default::default)
                    .insert(uuid);
            } else if let Some(set) = lp.common.lv.persist.dragon_death_canceled.as_mut() {
                set.remove(&uuid);
            }
        }
        if !lp.common.lv.persist.entity_metadata_on_disk
            && lp
                .common
                .lv
                .persist
                .dragon_death_canceled
                .as_ref()
                .is_none_or(|set| set.is_empty())
        {
            return Ok(());
        }
        let empty = Default::default();
        let set = lp
            .common
            .lv
            .persist
            .dragon_death_canceled
            .as_ref()
            .unwrap_or(&empty);
        lp.lv.save.0.save_dragon_death_canceled(set)?;
        lp.common.lv.persist.entity_metadata_on_disk = !set.is_empty();
        Ok(())
    }

    /// Write the entities of every resident chunk (an autosave or quit).
    /// Without `wait` (the autosave) they are written on the region writer
    /// meanwhile: `PersistentEntitySectionManager.autoSave` stores them
    /// without `saveAll`'s flush.
    pub fn save_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wait: bool,
    ) -> Result<()> {
        let keys = self.prepare_entity_save(lp);
        let mut chunks = self.entity_chunks(lp, &keys, false);
        self.save_entity_metadata(lp)?;
        self.prune_entity_memory(lp);
        let publications = self.entity_chunk_publications(lp, &mut chunks)?;
        let refusal = publications.refusal();
        if wait {
            lp.lv
                .save
                .0
                .save_entities_owned(chunks, publications.ready)?;
        } else {
            lp.lv
                .save
                .0
                .save_entities_later_owned(chunks, publications.ready)?;
        }
        self.entity_save_complete(lp)?;
        match refusal {
            Some(refusal) => Err(refusal.into()),
            None => Ok(()),
        }
    }
    pub(in crate::game) fn entity_save_complete(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        match lp.common.lv.persist.unreadable_entity_sections {
            0 => Ok(()),
            n => Err(format!("the old entity records of {n} column(s) could not be read").into()),
        }
    }

    /// Complete a removed vehicle's scoreboard callback at logical removal,
    /// even when physical removal waits for the native-removal sweep.
    pub(in crate::game::server_side) fn score_destroyed_vehicle_once(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        self.score_destroyed_vehicle_with_uuid(lp, id, None);
    }
    pub(in crate::game::server_side) fn score_destroyed_vehicle_with_uuid(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: Option<[i32; 4]>,
    ) {
        let marked = self
            .with_server_edit(lp, |edit, persist| {
                resident_memory::mark_score_destroyed(edit, persist, id)
            })
            .unwrap_or(false);
        if !marked {
            return;
        }
        let uuid = uuid
            .or_else(|| self.entity_uuid_in_level(lp, id))
            .or_else(|| {
                lp.common
                    .lv
                    .persist
                    .scored_entities
                    .iter()
                    .find(|&&(e, _)| e == id)
                    .map(|&(_, uuid)| uuid)
            });
        lp.common.lv.persist.untrack_scored(id);
        if let Some(uuid) = uuid {
            self.common.score.board.entity_removed(&uuid_text(uuid));
        }
    }
    /// `ServerLevel.EntityCallbacks.onDestroyed` → `Scoreboard.entityRemoved`
    /// for a non-player entity removed immediately (such as `Entity.kill`),
    /// using its captured UUID so paths that call `forget_entity` still clear
    /// its scores and team.
    pub(in crate::game::server_side) fn score_destroyed_entity_once(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: [i32; 4],
    ) {
        lp.common.lv.persist.untrack_scored(id);
        let marked = self
            .with_server_edit(lp, |edit, persist| {
                resident_memory::mark_score_destroyed(edit, persist, id)
            })
            .unwrap_or(false);
        if marked {
            self.common.score.board.entity_removed(&uuid_text(uuid));
        }
    }

    /// `ServerLevel.EntityCallbacks.onDestroyed` → `Scoreboard.entityRemoved`
    /// for every kind of entity: a mob's body once it is removed, an item
    /// picked up or killed, an expired cloud, a discarded projectile leaves
    /// the board and its team. Unloaded and
    /// travelling entities leave `persist.scored_entities` first (`forget_entity`,
    /// `detach_entity`), so they keep their scores, as vanilla's do. Once a
    /// tick, so a command in the same tick still sees them; nothing to do
    /// while no entity holds a score or a team.
    pub fn score_destroyed_entities(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let board = &self.common.score.board;
        // LOOKUP
        let held: FxHashSet<[i32; 4]> = board
            .scores
            .keys()
            .map(String::as_str)
            .chain(board.team_members())
            .filter(|holder| holder.len() == 36)
            .filter_map(uuid_from_text)
            .collect();
        if held.is_empty() {
            lp.common.lv.persist.scored_entities.clear();
            return;
        }
        let alive = self.live_entity_ids(lp);
        let mut gone = Vec::new();
        {
            let lv = &mut lp.common.lv;
            let store = &lv.store;
            let persist = &mut lv.persist;
            let mut kept = Vec::with_capacity(persist.scored_entities.len());
            for &(id, uuid) in &persist.scored_entities {
                if alive.contains(&id) {
                    kept.push((id, uuid));
                    continue;
                }
                if !resident_memory::is_score_destroyed(store, persist, id) && held.contains(&uuid)
                {
                    gone.push(uuid);
                }
            }
            persist.scored_entities = kept;
        }
        for uuid in gone {
            self.common.score.board.entity_removed(&uuid_text(uuid));
        }
        let lv = &mut lp.common.lv;
        for (key, base) in lv.store.iter_live_bases() {
            let id = base.id.get();
            if held.contains(&base.uuid)
                && !resident_memory::has_life_bit(&lv.store, key, RuntimeBits::SCORE_DESTROYED)
                && !lv
                    .persist
                    .released_score_destroyed
                    .iter()
                    .any(|&(entry_key, entry_id)| entry_key == key && entry_id == id)
            {
                lv.persist.track_scored(id, base.uuid);
            }
        }
    }
    pub fn prune_entity_memory(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        // Forget entities that no longer exist.
        let alive = self.live_entity_ids(lp);
        self.prune_entity_attachments(lp);
        self.prune_entity_initializations(lp, &alive);
        lp.common
            .lv
            .persist
            .scored_entities
            .retain(|&(id, _)| alive.contains(&id));
    }

    /// A loaded projectile's `Owner`: living hit credit and vehicle collision identity.
    pub(in crate::game::server_side) fn claim_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        p: &mut sunrise_sim::projectiles::Projectile,
    ) {
        let Some(uuid) = p
            .owner_ref
            .map(|owner| sunrise_sim::store::base::u128_to_uuid(owner.uuid()))
        else {
            return;
        };
        let guest = self.server.lan.as_ref().and_then(|host| {
            let ints = sunrise_sim::lan::playerdata::uuid_ints;
            host.hub
                .guests
                .iter()
                .find(|g| ints(g.uuid) == uuid)
                .map(|g| g.conn)
        });
        if guest.is_some() {
            (p.owner, p.guest) = (Some(Who::Player), guest);
        } else if p.owner.is_none() {
            p.owner = self.mob_by_uuid(lp, uuid).map(Who::Mob);
        }
        use sunrise_gameplay_common::game::commands_common::Target;
        p.owner_vehicle =
            match self.target_by_uuid(lp, sunrise_sim::lan::playerdata::ints_uuid(uuid)) {
                Some(Target::Boat(id) | Target::Cart(id)) => Some(id),
                _ => None,
            };
    }

    /// Capture the entity records before committing a chunk unload
    /// (`PersistentEntitySectionManager.processChunkUnload`), with the chunks
    /// whose record was refused: those stay loaded with their entities.
    pub fn unloading_entity_snapshots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &HashSet<ChunkKey>,
    ) -> (Vec<(ChunkKey, Vec<Tag>)>, HashSet<ChunkKey>) {
        self.spawn_loaded_entities(lp);
        if keys.is_empty() {
            return (Vec::new(), HashSet::new());
        }
        if lp.common.lv.bodies.dragons.iter().any(|(key, d)| {
            d.death_canceled
                && lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .is_some_and(|base| keys.contains(&chunk_of(base.position())))
        }) {
            let _ = self.save_entity_metadata(lp);
        }
        self.snapshot_entity_chunks(lp, keys, EntitySnapshot::Save)
    }
    /// Remove the entities and kept unknown records for `keys` (the chunks
    /// actually queued by `SaveDir::save_entities_later` / `save_eviction`,
    /// minus any refused or kept columns).
    pub fn remove_unloading_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &HashSet<ChunkKey>,
    ) {
        self.evict_entity_sections(lp, keys);
    }

    #[inline(always)]
    fn evict_entity_sections(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &HashSet<ChunkKey>,
    ) {
        if keys.is_empty() {
            return;
        }
        for key in keys {
            lp.common.lv.persist.unknown.remove(key);
        }
        self.unload_removed_entities(lp, keys);
    }
}

impl crate::game::ServerGame<'_> {
    /// `Entity::save_nbt` for a non-transient chunk root in `keys` (`Entity.save`), passengers inside it.
    fn save_chunk_root(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        let base = lp.common.lv.store.base(key)?;
        let chunk = chunk_of(base.position());
        if resident_memory::is_transient(&lp.common.lv.store, key) {
            return None;
        }
        let tag =
            entity_io::encode_entity_with_children(self, lp, key, TopEncode::Save, Some(keys))?;
        Some((chunk, tag))
    }
    pub fn save_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn save_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn save_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    pub fn save_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    /// A projectile's own row; one that `saved_with_chunk` refuses writes none.
    fn projectile_nbt(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
        at: Vec3,
    ) -> Option<Tag> {
        let p = lp.common.lv.bodies.projectiles.get(key)?;
        let base = lp.common.lv.store.base(key)?;
        if !entity_nbt::saved_with_chunk(p) {
            return None;
        }
        // `ShulkerBullet`'s target, over the UUID bridge: a mob the level has
        // no UUID for writes no `Target` rather than a made-up one.
        let target = match &p.kind {
            sunrise_sim::projectiles::ProjectileKind::ShulkerBullet {
                target: Some(who), ..
            } => self.save_who_uuid(lp, *who),
            _ => None,
        };
        let owner = p
            .owner_ref
            .map(|owner| sunrise_sim::store::base::u128_to_uuid(owner.uuid()));
        let mod_arrow = p.arrow_type.is_some();
        // Throwables and registered mod arrows keep id-keyed memory.
        let raw = if p.kind.is_throwable_item() || mod_arrow {
            lp.common.lv.store.raw(key).cloned()
        } else {
            anon_raw(&lp.common.lv.persist, p.entity_type(), at)
        };
        let in_block = p
            .arrow
            .as_ref()
            .and_then(|a| a.last_state)
            .map(|s| self.common.state_to_nbt(s));
        let tag = entity_nbt::arrow_to_nbt(
            p,
            base,
            owner,
            in_block,
            raw.as_ref(),
            self.common.res.items(),
        )
        .or_else(|| {
            entity_nbt::fireball_to_nbt(p, base, owner, raw.as_ref(), self.common.res.items())
        })
        .or_else(|| {
            entity_nbt::throwable_to_nbt(p, base, owner, raw.as_ref(), self.common.res.items())
        })
        .or_else(|| entity_nbt::spit_or_bullet_to_nbt(p, base, owner, target, raw.as_ref()))?;
        // HasBeenShot and Fire are modeled for these projectiles. The generic raw
        // overlay also serves entity types whose fields are still opaque.
        let shot = tag.get("HasBeenShot").cloned();
        let fire = tag.get("Fire").cloned();
        let overlay = (!mod_arrow).then(|| lp.common.lv.store.raw(key)).flatten();
        let mut tag = with_raw(tag, overlay);
        entity_nbt::set_no_gravity_tag(&mut tag, p.no_gravity || base.synced().no_gravity());
        if let Tag::Compound(map) = &mut tag {
            if let Some(shot) = shot {
                map.insert("HasBeenShot".into(), shot);
            }
            if let Some(fire) = fire {
                map.insert("Fire".into(), fire);
            }
        }
        self.save_projectile_portal_cooldown(lp, id, p, &mut tag);
        Some(tag)
    }
    /// The UUID a save writes for `who` via `who_uuid` over the store; absent mobs write nothing.
    pub(in crate::game) fn save_who_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        who: Who,
    ) -> Option<[i32; 4]> {
        entity_nbt::who_uuid(who, &mut |id| {
            sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, id)
        })
    }
    pub fn save_falling(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn save_rocket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn save_trident(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn save_tnt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn save_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    pub fn save_cart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn save_armor_stand(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        self.save_chunk_root(lp, key, keys)
    }
}

/// A chunk's key, as `chunk_of` gives it.
pub type ChunkKey = (i32, i32);

/// The raw compound kept for an entity loaded at `at`, found by kind and position.
fn anon_raw(persist: &EntityMemory, kind: &str, at: Vec3) -> Option<Tag> {
    persist
        .anon
        .get(&anon_key(kind, at))
        .map(|(_, raw)| raw.clone())
}
/// Only a mob is finalized; another entity drops the request.
fn strip_finalize(tag: &mut Tag) {
    if let Tag::Compound(c) = tag {
        c.remove(&"sunrise:finalize".into());
    }
}
/// `Entity.getRootVehicle`: up the vehicles `vehicle_of` gives, from `id`.
fn root_vehicle(id: u32, vehicle_of: impl Fn(u32) -> Option<u32>) -> u32 {
    let mut root = id;
    // A bound against a loop of mounts.
    for _ in 0..16 {
        match vehicle_of(root) {
            Some(v) if v != root => root = v,
            _ => break,
        }
    }
    root
}
/// `ServerPlayer.saveParentVehicle`'s root: that of `vehicle`, while no
/// other player rides its tree (`Entity.hasExactlyOnePlayerPassenger`);
/// `others` are the vehicles the other players ride.
pub fn parent_vehicle_root(
    vehicle: u32,
    others: &[u32],
    vehicle_of: impl Fn(u32) -> Option<u32>,
) -> Option<u32> {
    let root = root_vehicle(vehicle, &vehicle_of);
    let shared = others.iter().any(|&o| root_vehicle(o, &vehicle_of) == root);
    (!shared).then_some(root)
}
/// RootVehicle {Attach: the mount's UUID, Entity: the root's tree}.
pub fn root_vehicle_tag(attach: [i32; 4], entity: Tag) -> Tag {
    Tag::compound([
        ("Attach", Tag::IntArray(attach.to_vec())),
        ("Entity", entity),
    ])
}
/// `Entity.getPassengersAndSelf` of `root`, from each rider's mount.
pub fn vehicle_tree(root: u32, mounts: &[(u32, Option<u32>)]) -> Vec<u32> {
    let mut tree = vec![root];
    let mut k = 0;
    while k < tree.len() {
        let v = tree[k];
        let riders: Vec<u32> = mounts
            .iter()
            .filter(|(id, m)| *m == Some(v) && !tree.contains(id))
            .map(|(id, _)| *id)
            .collect();
        tree.extend(riders);
        k += 1;
    }
    tree
}

/// Only a Mob or an AbstractBoat is Leashable: any other kind never reads
/// `leash`, so a summoned or loaded tag must not be kept and saved.
pub fn drop_unleashable_leash(tag: &mut Tag, kind: &str, is_mob: bool) {
    if !is_mob
        && sunrise_gameplay_common::game::boats_common::any_boat_wood(kind).is_none()
        && let Tag::Compound(c) = tag
    {
        c.remove(&"leash".into());
    }
}
/// `Entity.load`: a string `Team` adds the entity (`name`, its UUID) to that
/// team when the scoreboard has it; else vanilla only logs a warning.
pub fn join_saved_team(board: &mut Scoreboard, name: &str, tag: &Tag) -> bool {
    let Some(team) = text(tag.get("Team")) else {
        return false;
    };
    if board.team(&team).is_none() {
        log::warn!("Unable to add mob to team \"{team}\" (that team probably doesn't exist)");
        return false;
    }
    board.add_to_team(name, &team);
    true
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::entity_initialization_common::EntityInitializationCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

#[cfg(test)]
mod departure_order_tests {
    use super::*;
    use crate::game::{
        native_entity_refs::tests::with_resident_game, natural_spawning::NaturalAdmission,
    };
    use sunrise_sim::mobs::Mob;

    fn spawn_pig(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> EntityKey {
        let mob_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let kind = sunrise_sim::lan::track::settings::kind_by_name("minecraft:pig").unwrap();
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, 1],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            box_at(Vec3::ZERO, 0.9, 0.9),
            FamilyBody::for_kind(kind),
            &[],
            true,
            |bodies, key| {
                bodies.mobs.insert(key, Mob::new(mob_type, 0.0));
            },
        )
        .unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn reconstruction_captures_natural_candidate_before_detaching_saved_tags() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let id = game.take_entity_id();
                let key = spawn_pig(game, lp, id);
                game.server.natural_admission = Some(NaturalAdmission::Placed {
                    level: lp.common.lv.dim(),
                    id: mod_api::EntityId::new(id).unwrap(),
                    key,
                });
                assert!(game.set_entity_tags(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::Mob(id),
                    &["travelling".to_owned()],
                ));
                game.with_server_edit(lp, |edit, _| {
                    edit.replace_raw(
                        key,
                        Some(Tag::compound([(
                            "Tags",
                            Tag::List(vec![Tag::String("travelling".into())]),
                        )])),
                    );
                    resident_memory::set_transient(edit, key, true);
                });
                assert!(lp.common.lv.store.raw(key).is_some());
                assert!(resident_memory::is_transient(&lp.common.lv.store, key));

                game.extract_vehicle_rows_for_reconstruction(lp, vec![id]);

                let Some(NaturalAdmission::Detached(candidate)) = &game.server.natural_admission
                else {
                    panic!("natural candidate should survive as a detached owner");
                };
                assert_eq!(candidate.mob().extra.spawn_tags, ["travelling"]);
                assert!(lp.common.lv.bodies.mobs.iter().next().is_none());
                assert!(lp.common.lv.store.raw(key).is_none());
                assert!(!resident_memory::is_transient(&lp.common.lv.store, key));

                game.server.natural_admission = None;
                let key = spawn_pig(game, lp, id);
                game.with_server_edit(lp, |edit, _| {
                    resident_memory::set_transient(edit, key, true);
                });
                assert!(resident_memory::is_transient(&lp.common.lv.store, key));
                game.remove_vehicle_tree(lp, id);
                assert!(!resident_memory::is_transient(&lp.common.lv.store, key));
                assert!(!resident_memory::is_transient_id(&lp.common.lv.store, id));
            });
        });
    }
}

#[cfg(test)]
mod raw_image_tests {
    use super::*;
    use sunrise_core::nbt::{Compound, JavaString};

    fn with_lone_surrogate_key(entries: &[(&str, Tag)]) -> (Tag, JavaString) {
        let key = JavaString(vec![u16::from(b'k'), 0xD800]);
        let mut map = Compound::new();
        for (name, value) in entries {
            map.insert((*name).into(), value.clone());
        }
        map.insert(key.clone(), Tag::Int(42));
        (Tag::Compound(map), key)
    }

    fn surrogate_entry<'a>(tag: &'a Tag, key: &JavaString) -> Option<&'a Tag> {
        match tag {
            Tag::Compound(map) => map.get(key),
            _ => None,
        }
    }

    #[test]
    fn an_arrow_whose_sole_extra_key_is_a_lone_surrogate_keeps_it_on_save() {
        let (loaded, key) = with_lone_surrogate_key(&[
            ("id", Tag::String("minecraft:arrow".into())),
            ("life", Tag::Short(3)),
        ]);
        let raw = remembered_tags_raw(&loaded, entity_nbt::PROJECTILE_OWNS)
            .expect("an unknown key keeps the raw image");
        let saved = with_raw(Tag::compound([("life", Tag::Short(4))]), Some(&raw));
        assert_eq!(surrogate_entry(&saved, &key), Some(&Tag::Int(42)));
        assert_eq!(saved.get("life"), Some(&Tag::Short(4)));
    }

    #[test]
    fn an_orb_whose_sole_extra_key_is_a_lone_surrogate_keeps_it_on_save() {
        let (loaded, key) = with_lone_surrogate_key(&[("Value", Tag::Short(7))]);
        let raw = remembered_tags_raw(&loaded, entity_nbt::ExperienceOrbCodec::OWNS)
            .expect("an unknown key keeps the raw image");
        let saved = with_raw_over(
            Tag::compound([("Value", Tag::Short(7))]),
            Some(&raw),
            ORB_LIVE,
        );
        assert_eq!(surrogate_entry(&saved, &key), Some(&Tag::Int(42)));
    }
}
