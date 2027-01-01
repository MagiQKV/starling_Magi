//! Entity save routes (K11): one traversal per `SavePurpose`, store admission of loaded bodies, and the retained-branch tree loader.
use std::collections::HashSet;

use mod_api::{EntityId, EntityTypeKey};
use smallvec::SmallVec;
use sunrise_core::{
    fast_hash::{FxHashMap, FxHashSet},
    geometry::{Aabb, Vec3},
    nbt::{Compound, Tag},
    position::{BlockPos, ChunkPos},
};
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_sim::{
    entity_nbt,
    lan::{PlayerKey, player_record::PlayerBody, playerdata::subtree_digest},
    save::{
        SaveDir,
        handoff::{OccurrenceOwner, RetargetRefusal},
        ownership::{
            AssignmentToken, HandoffGen, HandoffPhase, HandoffRecord, HeldOccurrence, Obligations,
            OccPath, OccurrenceRef, Receipt, RecordGen, RegionFolder, SaveFile, TreeState, Uuid,
        },
        ownership_log::{
            CoreGuard, FileObligations, IndexedOccurrence, OccurrenceIndex, PublicationCandidate,
            Publisher, SharedOwnership, TreeUpdate, WorldCore,
        },
    },
    store::{
        base::{BaseFlags, EntityBase, SHARED_FLAG_ON_FIRE},
        classes_generated::{EntityC, ExperienceOrbC},
        codec::{
            Anchor, BASE_KNOWN_KEYS, FamilyCodec as _, NESTED_TOP, NodeOutcome, Occurrence,
            PlanRoot, PlanState, Provenance, RecordPlan, RetainedBranch, SavePurpose,
            SectionLedger, TopEncode, UnknownNbtView, capture_unknown_top_level,
            merge_passenger_order, write_tags, write_unknown_overlay,
        },
        cold::ColdBase,
        entity_store::{EntityStore, FamilyBody},
        family::Family,
        key::EntityKey,
        occupant::ServerOccupant,
        query::{AnyKind, QueryControl, QueryHit, QueryRoute},
        synced::{family_slots::FamilySynced, write::SyncedMut},
    },
};

use crate::game::{
    ServerGame,
    deflect::with_flag,
    server_side::{ServerTurn, persist::ChunkKey},
};

/// One `StructureTemplate.fillEntityList` row: position relative to the box, block position, and the saved compound.
pub(in crate::game) struct StructureCapturedRow {
    pub pos: [f64; 3],
    pub block_pos: [i32; 3],
    pub nbt: Compound,
}

/// `ServerPlayer.saveParentVehicle`'s `RootVehicle`: the mount's UUID and the root's tree when the root saves.
pub(in crate::game) struct RootVehicleSave {
    pub attach_uuid: [i32; 4],
    pub entity: Option<Tag>,
}

/// Sets `Entity.noPhysics` on `base` for the kinds whose vanilla constructor sets it and nothing clears it.
pub(in crate::game) fn set_constructed_no_physics(base: &mut EntityBase) {
    use mod_api::__private::entity_types as vt;
    if matches!(
        base.kind,
        vt::ENDER_DRAGON
            | vt::AREA_EFFECT_CLOUD
            | vt::OMINOUS_ITEM_SPAWNER
            | vt::LIGHTNING_BOLT
            | vt::SHULKER_BULLET
    ) {
        base.flags
            .insert(sunrise_sim::store::base::BaseFlags::NO_PHYSICS);
    }
}

/// Spawns a loaded body into the level's store and files its family body under the minted key.
#[allow(clippy::too_many_arguments)]
pub fn admit_loaded_body(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    base: EntityBase,
    cold: ColdBase,
    bounds: Aabb,
    family_body: FamilyBody,
    part_ids: &[EntityId],
    ticking: bool,
    insert_body: impl FnOnce(&mut LevelBodies, EntityKey),
) -> Option<EntityKey> {
    admit_loaded_body_with_raw(
        game,
        lp,
        base,
        cold,
        bounds,
        family_body,
        part_ids,
        ticking,
        None,
        insert_body,
    )
}

/// Spawns a loaded body into the level's store with an optional raw NBT image committed atomically, then files its family body.
#[allow(clippy::too_many_arguments)]
pub fn admit_loaded_body_with_raw(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    mut base: EntityBase,
    cold: ColdBase,
    bounds: Aabb,
    family_body: FamilyBody,
    part_ids: &[EntityId],
    ticking: bool,
    raw: Option<Tag>,
    insert_body: impl FnOnce(&mut LevelBodies, EntityKey),
) -> Option<EntityKey> {
    set_constructed_no_physics(&mut base);
    game.ensure_host_store_scope(lp);
    let pin = game
        .server
        .levels
        .0
        .pin_lifetime(lp.common.lv.store.lifetime())
        .ok()?;
    let mut edit = lp
        .common
        .lv
        .store
        .edit_server(game.server.levels.0.directory_mut(), pin);
    let key =
        match edit.spawn_with_body_and_parts(base, cold, bounds, family_body, part_ids, ticking) {
            Ok(key) => key,
            Err(clash) => {
                log::warn!(
                    "Sunrise: skipped a loaded entity that clashes with a live one: {clash:?}"
                );
                edit.abort();
                return None;
            }
        };
    if let Some(raw) = raw {
        edit.replace_raw(key, Some(raw));
    }
    edit.commit()?;
    insert_body(&mut lp.common.lv.bodies, key);
    Some(key)
}

/// Returns the typed unknown-NBT view for `key`, choosing `Raw` whenever `RuntimeBits::RAW_PRESENT` holds a raw image.
pub(in crate::game) fn unknown_nbt_view(
    store: &EntityStore<ServerOccupant>,
    key: EntityKey,
) -> Option<UnknownNbtView<'_>> {
    if let Some(raw) = store.raw(key) {
        return Some(UnknownNbtView::Raw(raw));
    }
    store
        .cold(key)
        .map(|cold| UnknownNbtView::Filtered(&cold.unknown_nbt))
}

/// Top-level NBT keys owned by the family codec of `kind` beyond `BASE_KNOWN_KEYS`.
pub(in crate::game) fn family_known_keys(kind: EntityTypeKey) -> &'static [&'static str] {
    use mod_api::__private::entity_types as vt;
    use sunrise_gameplay_common::game::general::format as general_format;
    const GENERAL_KNOWN_KEYS: &[&str] = &[
        general_format::OWNER,
        general_format::PAYLOAD_VERSION,
        general_format::PAYLOAD,
    ];
    let Some(family) = store_family(kind) else {
        return &[];
    };
    match family {
        Family::Mob => entity_nbt::MobCodec::OWNS,
        Family::Item => entity_nbt::ItemEntityCodec::OWNS,
        Family::Orb => entity_nbt::ExperienceOrbCodec::OWNS,
        Family::Projectile => entity_nbt::PROJECTILE_OWNS,
        Family::Trident => entity_nbt::TridentCodec::OWNS,
        Family::Rocket => entity_nbt::FireworkRocketCodec::OWNS,
        Family::Tnt => entity_nbt::TntCodec::OWNS,
        Family::Falling => entity_nbt::FallingBlockCodec::OWNS,
        Family::Boat => entity_nbt::BoatCodec::OWNS,
        Family::Cart => entity_nbt::MinecartCodec::OWNS,
        Family::ArmorStand => entity_nbt::ArmorStandCodec::OWNS,
        Family::ItemFrame => entity_nbt::ItemFrameCodec::OWNS,
        Family::Painting => entity_nbt::PaintingCodec::OWNS,
        Family::Cushion => entity_nbt::CushionCodec::OWNS,
        Family::Knot => entity_nbt::LeashKnotCodec::OWNS,
        Family::EyeOfEnder => entity_nbt::EyeOfEnderCodec::OWNS,
        Family::Hook => entity_nbt::FishingHookCodec::OWNS,
        Family::Bolt => entity_nbt::LightningBoltCodec::OWNS,
        Family::Crystal => entity_nbt::EndCrystalCodec::OWNS,
        Family::Fangs => entity_nbt::EvokerFangsCodec::OWNS,
        Family::OminousSpawner => entity_nbt::OminousItemSpawnerCodec::OWNS,
        Family::Cloud => entity_nbt::AreaEffectCloudCodec::OWNS,
        Family::Dragon => entity_nbt::EnderDragonCodec::OWNS,
        Family::Other => match kind {
            vt::TEXT_DISPLAY => entity_nbt::TextDisplayCodec::OWNS,
            vt::BLOCK_DISPLAY => entity_nbt::BlockDisplayCodec::OWNS,
            vt::ITEM_DISPLAY => entity_nbt::ItemDisplayCodec::OWNS,
            vt::INTERACTION => entity_nbt::InteractionCodec::OWNS,
            _ => entity_nbt::OtherEntityCodec::OWNS,
        },
        Family::General => GENERAL_KNOWN_KEYS,
    }
}

/// OD-G3(a): keeps every top-level key neither the base nor the family codec owns, to write back verbatim.
pub(in crate::game) fn capture_unknown_on_load(
    tag: &Tag,
    known_keys: &[&str],
    cold: &mut ColdBase,
) {
    let Tag::Compound(fields) = tag else {
        return;
    };
    let mut unknown = capture_unknown_top_level(fields, known_keys);
    unknown.retain(|(key, _)| !BASE_KNOWN_KEYS.contains(&key.as_str()));
    cold.unknown_nbt = unknown;
}

/// Writes preserved unknown top-level keys from `unknown` after modelled keys without overwriting them.
pub(in crate::game) fn overlay_unknown_view_on_save(
    unknown: UnknownNbtView<'_>,
    family_known_keys: &[&str],
    tag: &mut Tag,
) {
    if let Tag::Compound(out) = tag {
        write_unknown_overlay(unknown, family_known_keys, out);
    }
}

/// Writes `key`'s preserved unknown top-level keys (raw or filtered) after modelled keys without overwriting them.
pub(in crate::game) fn overlay_unknown_on_save(
    store: &EntityStore<ServerOccupant>,
    key: EntityKey,
    family_known_keys: &[&str],
    tag: &mut Tag,
) {
    if let Some(unknown) = unknown_nbt_view(store, key) {
        overlay_unknown_view_on_save(unknown, family_known_keys, tag);
    }
}

/// `StructureTemplate.fillEntityList`: every non-player in the box, in query order; a refused row keeps an empty compound (BR-G-18).
pub(in crate::game) fn capture_structure_entities(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    min: [f64; 3],
    max: [f64; 3],
) -> Vec<StructureCapturedRow> {
    let route = SavePurpose::Structure.route();
    let bounds = Aabb::new(
        Vec3::new(min[0], min[1], min[2]),
        Vec3::new(max[0], max[1], max[2]),
    );
    let mut keys = Vec::new();
    lp.common.lv.store.visit(
        bounds,
        QueryRoute::Typed {
            test: &AnyKind,
            max: 0,
        },
        |hit| {
            if let QueryHit::Occupant(ServerOccupant::Entity(key)) = hit {
                keys.push(key);
            }
            QueryControl::Continue
        },
    );
    let corner = BlockPos::containing(Vec3::new(min[0], min[1], min[2]));
    let mut rows = Vec::with_capacity(keys.len());
    for key in keys {
        let Some(base) = lp.common.lv.store.base(key) else {
            continue;
        };
        let at = base.position();
        let pos = [at.x - min[0], at.y - min[1], at.z - min[2]];
        let block_pos = match lp.common.lv.bodies.paintings.get(key) {
            Some(painting) => [
                painting.pos[0] - corner.x,
                painting.pos[1] - corner.y,
                painting.pos[2] - corner.z,
            ],
            None => {
                let b = BlockPos::containing(Vec3::new(pos[0], pos[1], pos[2]));
                [b.x, b.y, b.z]
            }
        };
        let nbt = match encode_entity_with_children(game, lp, key, route.top, None) {
            Some(Tag::Compound(mut fields)) => {
                fields.remove(&"UUID".into());
                fields
            }
            _ => Compound::new(),
        };
        rows.push(StructureCapturedRow {
            pos,
            block_pos,
            nbt,
        });
    }
    rows
}

/// `Entity.saveWithoutId` for `/data get entity`, mounted or not; a hook or a general row has no inspectable compound.
pub(in crate::game) fn inspect_entity_nbt(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    key: EntityKey,
    with_id: bool,
) -> Option<Tag> {
    let family = family_of(lp, key)?;
    if matches!(family, Family::Hook | Family::General) {
        return None;
    }
    let route = SavePurpose::Inspect { with_id }.route();
    encode_entity_with_children(game, lp, key, route.top, None)
}

/// `Entity.saveWithoutId` of a live entity for a clone or a transfer.
pub(in crate::game) fn copy_entity_nbt(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    key: EntityKey,
) -> Option<Tag> {
    let route = SavePurpose::Clone.route();
    encode_entity_with_children(game, lp, key, route.top, None)
}

/// `ServerPlayer.saveParentVehicle` (BR-G-7/8); the K11.O handoff is opened by the caller that holds the source occurrence.
pub(in crate::game) fn save_root_vehicle_for_logout(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    player_body: sunrise_sim::lan::player_record::PlayerBody,
) -> Option<RootVehicleSave> {
    let me = ServerOccupant::Player(player_body);
    let riding = lp.common.lv.store.riding();
    let vehicle = riding.vehicle_of(me)?;
    let root = riding.root_of(me);
    if root == me || riding.count_player_passengers(root, |o| o.player().is_some()) != 1 {
        return None;
    }
    let attach_uuid = lp.common.lv.store.base(vehicle.entity_key()?)?.uuid;
    let root = root.entity_key()?;
    let route = SavePurpose::PlayerLogout.route();
    let entity = encode_entity_with_children(game, lp, root, route.top, None);
    Some(RootVehicleSave {
        attach_uuid,
        entity,
    })
}

/// Where a tree's root lives now: its level's save folder and the entity chunk that holds it.
#[derive(Clone, Copy)]
pub(in crate::game) struct ChunkSource<'a> {
    pub save: &'a SaveDir,
    pub chunk: ChunkKey,
}

/// Who holds a tree's persisted copy after its newest handoff.
enum TreeOwner {
    /// The chunk that holds the root saves it; no durable copy is managed.
    Chunk,
    Moving {
        handoff: HandoffGen,
        source: SaveFile,
        dest: SaveFile,
    },
    /// A player file holds the durable copy at this occurrence.
    PlayerFile(OccurrenceRef),
}

impl TreeOwner {
    fn of(handoff: HandoffGen, record: &HandoffRecord) -> Self {
        let source = &record.source.r#gen.file;
        match &record.phase {
            HandoffPhase::Open => Self::Moving {
                handoff,
                source: source.clone(),
                dest: record.dest.clone(),
            },
            HandoffPhase::Cancelled if is_player_file(source) => {
                Self::PlayerFile(record.source.clone())
            }
            HandoffPhase::Received(_) | HandoffPhase::Retired if is_player_file(&record.dest) => {
                record
                    .dest_occ
                    .clone()
                    .map_or(Self::Chunk, Self::PlayerFile)
            }
            HandoffPhase::Cancelled | HandoffPhase::Received(_) | HandoffPhase::Retired => {
                Self::Chunk
            }
        }
    }

    /// No chunk writes the live tree: a player file owns it, or an open handoff moves it to or from one.
    fn excludes_live_chunk_copy(&self) -> bool {
        match self {
            Self::Chunk => false,
            Self::Moving { source, dest, .. } => is_player_file(source) || is_player_file(dest),
            Self::PlayerFile(_) => true,
        }
    }
}

fn is_player_file(file: &SaveFile) -> bool {
    matches!(file, SaveFile::Player(_))
}

/// The entity chunk record `key` of `dimension`.
fn entity_chunk_file(dimension: &str, key: ChunkKey) -> SaveFile {
    SaveFile::Region {
        dimension: dimension.into(),
        folder: RegionFolder::Entities,
        chunk_x: key.0,
        chunk_z: key.1,
    }
}

/// Whether a handoff names a player file or an entity chunk of `dimension`.
fn handoff_in_scope(record: &HandoffRecord, dimension: &str) -> bool {
    let in_scope = |file: &SaveFile| match file {
        SaveFile::Player(_) => true,
        SaveFile::Region {
            dimension: named,
            folder: RegionFolder::Entities,
            ..
        } => &**named == dimension,
        SaveFile::Region { .. } | SaveFile::Data(_) => false,
    };
    in_scope(&record.source.r#gen.file) || in_scope(&record.dest)
}

/// The newest in-scope handoff of the tree rooted at `root_uuid`.
fn newest_handoff<'t>(
    trees: &'t TreeState,
    dimension: &str,
    root_uuid: Uuid,
) -> Option<(HandoffGen, &'t HandoffRecord)> {
    trees.handoffs().rev().find(|(_, record)| {
        record.source.root_uuid == root_uuid && handoff_in_scope(record, dimension)
    })
}

/// The newest in-scope handoff of every tree root, in one pass over the table.
fn newest_handoffs(trees: &TreeState, dimension: &str) -> FxHashMap<Uuid, HandoffGen> {
    trees
        .handoffs()
        .filter(|(_, record)| handoff_in_scope(record, dimension))
        .map(|(handoff, record)| (record.source.root_uuid, handoff))
        .collect()
}

/// How many times a new handoff re-reads its source record when a publication of it decides between the capture and the relock.
const SOURCE_CAPTURES: usize = 4;

/// The root's occurrence in the durable entity record of `chunk_source`: its rank in the saved bytes and the generation those bytes belong to, from one admission that never reads a queued write; `None` when that record does not hold the root.
fn durable_occurrence(
    chunk_source: ChunkSource<'_>,
    dimension: &str,
    root_uuid: Uuid,
) -> Option<OccurrenceRef> {
    let (x, z) = chunk_source.chunk;
    let (generation, stored) = match chunk_source.save.durable_entities(x, z) {
        Ok(captured) => captured,
        Err(error) => {
            log::warn!(
                "Sunrise: entity chunk [{x}, {z}] of vehicle {root_uuid:?} was not read; it keeps its owner: {error}"
            );
            return None;
        }
    };
    if generation.file != entity_chunk_file(dimension, chunk_source.chunk) {
        log::warn!(
            "Sunrise: entity chunk [{x}, {z}] of vehicle {root_uuid:?} is not a record of {dimension}; it keeps its owner"
        );
        return None;
    }
    let rank = stored
        .iter()
        .position(|tag| entity_nbt::uuid(tag) == Some(root_uuid))?;
    Some(OccurrenceRef {
        r#gen: generation,
        path: OccPath::from_slice(&[u16::try_from(rank).ok()?]),
        root_uuid,
    })
}

/// Whether `source`'s generation is still its record's decided one and no group commit holds that record.
fn source_still_decided(world: &WorldCore, source: &OccurrenceRef) -> bool {
    let file = &source.r#gen.file;
    !world.publishing(file)
        && world
            .authority()
            .publications()
            .last_decided_seq(file)
            .unwrap_or(0)
            == source.r#gen.seq
}

/// Appends one owner change to the log; a refusal or a failed append keeps the current owner and warns.
fn log_owner_change(
    world: &mut Publisher<'_>,
    root_uuid: Uuid,
    change: impl FnOnce(&mut TreeUpdate<'_>) -> Result<(HandoffGen, AssignmentToken), RetargetRefusal>,
) -> Option<(HandoffGen, AssignmentToken)> {
    match world.update(change) {
        Ok(Ok(moved)) => Some(moved),
        Ok(Err(refused)) => {
            log::warn!("Sunrise: owner change of vehicle {root_uuid:?} refused: {refused:?}");
            None
        }
        Err(error) => {
            log::warn!("Sunrise: owner change of vehicle {root_uuid:?} was not logged: {error}");
            None
        }
    }
}

/// K11.O §7.5: moves the persisted owner of the tree rooted at `root_uuid` toward `to`; the handoff now carrying it, `None` when nothing was appended.
pub(in crate::game) fn move_vehicle_owner(
    world: &SharedOwnership,
    dimension: &str,
    root_uuid: Uuid,
    nodes: SmallVec<[Uuid; 4]>,
    to: SaveFile,
    chunk_source: ChunkSource<'_>,
) -> Option<(HandoffGen, AssignmentToken)> {
    let mut captured: Option<OccurrenceRef> = None;
    let mut captures = 0;
    loop {
        let Ok(mut held) = world.lock() else {
            log::warn!("Sunrise: ownership log poisoned; vehicle {root_uuid:?} keeps its owner");
            return None;
        };
        if let Err(error) = held.ensure_synced() {
            log::warn!(
                "Sunrise: ownership log repair failed; vehicle {root_uuid:?} keeps its owner: {error}"
            );
            return None;
        }
        let owner = {
            let state = held.state();
            newest_handoff(state.authority().trees(), dimension, root_uuid)
                .map_or(TreeOwner::Chunk, |(handoff, record)| {
                    TreeOwner::of(handoff, record)
                })
        };
        let source = match owner {
            TreeOwner::Moving { dest, .. } if dest == to => return None,
            TreeOwner::Moving { handoff, .. } => {
                return log_owner_change(&mut held, root_uuid, |tree| {
                    tree.retarget(handoff, to)
                        .map(|(assign, _)| (handoff, assign))
                });
            }
            TreeOwner::PlayerFile(occurrence) if occurrence.r#gen.file == to => return None,
            TreeOwner::PlayerFile(occurrence) => occurrence,
            TreeOwner::Chunk if !is_player_file(&to) => return None,
            TreeOwner::Chunk => match captured.take() {
                Some(source) if source_still_decided(&held.state(), &source) => source,
                _ if captures == SOURCE_CAPTURES => {
                    log::warn!(
                        "Sunrise: the entity chunk of vehicle {root_uuid:?} kept publishing; it keeps its owner"
                    );
                    return None;
                }
                _ => {
                    // The admission locks the region before the world, so the world is released first.
                    drop(held);
                    captures += 1;
                    captured = Some(durable_occurrence(chunk_source, dimension, root_uuid)?);
                    continue;
                }
            },
        };
        return log_owner_change(&mut held, root_uuid, |tree| tree.begin(source, nodes, to));
    }
}

/// The player file a body's record saves to: the guest's UUID, or the level's player UUID for the owner.
fn player_file_uuid(game: &mut ServerGame<'_>, body: PlayerBody) -> Option<Uuid> {
    if body.key == PlayerKey::CONSOLE {
        return Some(game.common.level.ensure_player_uuid());
    }
    game.server
        .players
        .identity(body.key)
        .map(|identity| sunrise_sim::lan::playerdata::uuid_ints(identity.uuid))
}

/// §7.5 desired owner of the tree holding `occupant`: the sole rider's player file when `root != player && count_player_passengers(root) == 1`, else the root's chunk.
pub(in crate::game) fn settle_vehicle_owner(
    game: &mut ServerGame<'_>,
    lp: &ServerTurn,
    occupant: ServerOccupant,
) {
    if !lp.lv.save.0.is_ownership_bound() {
        return;
    }
    let store = &lp.common.lv.store;
    let riding = store.riding();
    let root = riding.root_of(occupant);
    let Some(base) = root.entity_key().and_then(|key| store.base(key)) else {
        return;
    };
    let root_uuid = base.uuid;
    let at = base.position();
    let chunk = ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4);
    let mut nodes: SmallVec<[Uuid; 4]> = SmallVec::new();
    nodes.push(root_uuid);
    let mut players = SmallVec::<[PlayerBody; 2]>::new();
    for rider in riding.all_passengers_preorder(root) {
        match rider {
            ServerOccupant::Player(body) => players.push(body),
            ServerOccupant::Entity(key) => nodes.extend(store.base(key).map(|b| b.uuid)),
        }
    }
    let dimension = lp.common.lv.dim().id();
    let to = match players.as_slice() {
        [sole] => match player_file_uuid(game, *sole) {
            Some(uuid) => SaveFile::Player(uuid),
            None => return,
        },
        _ => entity_chunk_file(dimension, chunk),
    };
    let Some(ownership) = game
        .server
        .session
        .0
        .root()
        .ok()
        .and_then(|root| root.ownership().cloned())
    else {
        return;
    };
    move_vehicle_owner(
        &ownership,
        dimension,
        root_uuid,
        nodes,
        to,
        ChunkSource {
            save: &lp.lv.save.0,
            chunk,
        },
    );
}

/// Steps 2-3 of every route: the top encode, unknown keys, tags, then passengers (live seats merged with retained branches) as `SaveAsPassenger`; `None` is a refusal.
pub(in crate::game) fn encode_entity_with_children(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    key: EntityKey,
    top: TopEncode,
    chunks: Option<&HashSet<ChunkKey>>,
) -> Option<Tag> {
    let base = lp.common.lv.store.base(key)?;
    let kind = base.kind;
    let me = ServerOccupant::Entity(key);
    if let Some(chunks) = chunks {
        let at = base.position();
        let chunk = ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4);
        if !chunks.contains(&chunk) {
            return None;
        }
    }
    if top.can_refuse() {
        let passenger =
            matches!(top, TopEncode::Save) && lp.common.lv.store.riding().is_passenger(me);
        if passenger || base.removal().is_some_and(|reason| !reason.should_save()) {
            return None;
        }
    }
    let with_id = !matches!(top, TopEncode::SaveWithoutId { with_id: false });
    let mut tag = game.own_entity_nbt(lp, key, with_id)?;
    let Tag::Compound(out) = &mut tag else {
        return None;
    };
    let held = match out.remove(&"Passengers".into()) {
        Some(Tag::List(rows)) => rows,
        _ => Vec::new(),
    };
    match top {
        TopEncode::SaveWithoutId { with_id: false } => {
            out.remove(&"id".into());
        }
        _ if !out.contains_key(&"id".into()) => return None,
        _ => {}
    }
    let cold = lp.common.lv.store.cold(key)?;
    out.remove(&"Tags".into());
    write_tags(cold, out);
    overlay_unknown_on_save(&lp.common.lv.store, key, family_known_keys(kind), &mut tag);
    let mut passengers = passenger_rows(game, lp, key);
    // Riders no loader took stay in the vehicle's kept compound until ColdBase can take them after spawn.
    passengers.extend(held);
    if !passengers.is_empty()
        && let Tag::Compound(out) = &mut tag
    {
        out.insert("Passengers".into(), Tag::List(passengers));
    }
    let id = lp.common.lv.store.base(key)?.id.get();
    game.write_entity_attachments(lp, &mut tag, id);
    Some(tag)
}

/// The passenger rows of `key` in the one merged order: live non-player seats and retained branches, each nested row saved as a passenger.
pub(in crate::game) fn passenger_rows(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    key: EntityKey,
) -> Vec<Tag> {
    let store = &lp.common.lv.store;
    let Some(cold) = store.cold(key) else {
        return Vec::new();
    };
    let live: Vec<EntityId> = store
        .riding()
        .passengers_of(ServerOccupant::Entity(key))
        .iter()
        .filter_map(|o| store.base(o.entity_key()?).map(|b| b.id))
        .collect();
    let order = merge_passenger_order(&live, &cold.retained);
    let mut rows = Vec::with_capacity(order.len());
    for occurrence in order {
        let row = match occurrence {
            Occurrence::Live(id) => lp
                .common
                .lv
                .store
                .by_id(id)
                .and_then(ServerOccupant::entity_key)
                .and_then(|rider| encode_entity_with_children(game, lp, rider, NESTED_TOP, None)),
            Occurrence::Retained(branch) => lp
                .common
                .lv
                .store
                .cold(key)
                .and_then(|cold| cold.retained.iter().find(|b| b.id == branch))
                .map(|b| Tag::Compound(b.tag.clone())),
        };
        rows.extend(row);
    }
    rows
}

/// Result of loading one root entity tag into the level: accepted, retained as refused/opaque, or dropped.
pub(in crate::game) enum RootLoad {
    Accepted(EntityId),
    Refused(Tag),
    Opaque(Tag),
    Dropped,
}

/// Roots of this level whose tree carries exactly one player passenger (`Entity.hasExactlyOnePlayerPassenger`): the player file saves them, not a chunk.
pub(in crate::game) fn player_ridden_roots(lp: &ServerTurn) -> FxHashSet<Uuid> {
    let store = &lp.common.lv.store;
    let riding = store.riding();
    store
        .iter_live_bases()
        .filter(|&(key, _)| {
            let me = ServerOccupant::Entity(key);
            riding.has_passengers(me)
                && !riding.is_passenger(me)
                && riding.count_player_passengers(me, |o| o.player().is_some()) == 1
        })
        .map(|(_, base)| base.uuid)
        .collect()
}

fn poisoned_ownership() -> std::io::Error {
    std::io::Error::other("the ownership lock is poisoned")
}

/// The state lock with every forced tree entry applied: a failed tree update is first settled under the publisher lock, taken only then.
pub(in crate::game) fn synced_state(ownership: &SharedOwnership) -> std::io::Result<CoreGuard<'_>> {
    if !ownership.has_pending_repair() {
        let state = ownership.state().map_err(|_| poisoned_ownership())?;
        if !ownership.has_pending_repair() {
            return Ok(state);
        }
    }
    let mut world = ownership.lock().map_err(|_| poisoned_ownership())?;
    world.ensure_synced()?;
    // Taken before the publisher lock drops, so no tree update can fail in between.
    ownership.state().map_err(|_| poisoned_ownership())
}

/// (d) of §7.5: each open handoff whose destination is another chunk, paired with the chunk whose snapshot holds its root now.
fn moved_roots(
    state: &WorldCore,
    dimension: &str,
    save: &SaveDir,
    chunks: &[(ChunkKey, Vec<Tag>)],
) -> Vec<(HandoffGen, SaveFile)> {
    let trees = state.authority().trees();
    let newest = newest_handoffs(trees, dimension);
    let mut moves: Vec<(HandoffGen, SaveFile)> = Vec::new();
    for (key, tags) in chunks {
        if save.is_entity_read_failed(key.0, key.1) {
            continue;
        }
        let here = entity_chunk_file(dimension, *key);
        for uuid in tags.iter().filter_map(entity_nbt::uuid) {
            let Some(&handoff) = newest.get(&uuid) else {
                continue;
            };
            let moved = trees.handoff(handoff).is_some_and(|record| {
                record.phase == HandoffPhase::Open
                    && matches!(record.dest, SaveFile::Region { .. })
                    && record.dest != here
            });
            if moved && !moves.iter().any(|(taken, _)| *taken == handoff) {
                moves.push((handoff, here.clone()));
            }
        }
    }
    moves
}

/// (d) of §7.5 under the publisher lock: an open handoff whose destination is another chunk follows its root to the chunk whose snapshot holds it now.
fn retarget_moved_roots(
    world: &mut Publisher<'_>,
    dimension: &str,
    save: &SaveDir,
    chunks: &[(ChunkKey, Vec<Tag>)],
) -> std::io::Result<()> {
    world.ensure_synced()?;
    let moves = moved_roots(&world.state(), dimension, save, chunks);
    if moves.is_empty() {
        return Ok(());
    }
    let refused = world.update(|tree| {
        moves
            .into_iter()
            .filter_map(|(handoff, to)| tree.retarget(handoff, to).err().map(|why| (handoff, why)))
            .collect::<Vec<_>>()
    });
    match refused {
        Ok(refused) => {
            for (handoff, why) in refused {
                log::warn!(
                    "Sunrise: moved vehicle handoff {handoff:?} kept its destination: {why:?}"
                );
            }
        }
        Err(error) => log::warn!("Sunrise: moved vehicle handoffs were not logged: {error}"),
    }
    Ok(())
}

/// The open handoff sources each chunk's snapshot writes as their durable copies.
fn open_sources(
    state: &WorldCore,
    dimension: &str,
    save: &SaveDir,
    chunks: &[(ChunkKey, Vec<Tag>)],
) -> Vec<(usize, ChunkKey, Vec<OccurrenceRef>)> {
    let mut open_sources = Vec::new();
    for (idx, (key, _)) in chunks.iter().enumerate() {
        if save.is_entity_read_failed(key.0, key.1) {
            continue;
        }
        let sources: Vec<OccurrenceRef> = state
            .file_obligations(&entity_chunk_file(dimension, *key))
            .source_holds
            .into_iter()
            .filter_map(|(_, _, source, is_open)| is_open.then_some(source))
            .collect();
        if !sources.is_empty() {
            open_sources.push((idx, *key, sources));
        }
    }
    open_sources
}

/// A save error that only reports entity chunks whose snapshot could not publish; their healthy siblings, the level and the world still saved (`EntityStorage.storeEntities` reports one chunk alone).
#[derive(Debug)]
pub(in crate::game) struct EntityPublicationRefused(String);

impl std::fmt::Display for EntityPublicationRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EntityPublicationRefused {}

/// Whether `err` (or an error it wraps) only reports refused entity chunk publications, which an automatic save logs and continues past.
pub(in crate::game) fn is_publication_refusal(err: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(err), |e| e.source()).any(|e| {
        e.is::<EntityPublicationRefused>()
            || e.downcast_ref::<std::io::Error>()
                .and_then(|io| io.get_ref())
                .is_some_and(|inner| inner.is::<EntityPublicationRefused>())
    })
}

/// An automatic save's result (`MinecraftServer.autoSave`, a pause, an idle eviction): refused entity chunks are logged and the caller continues; any other failure stays an error.
pub(in crate::game) fn continue_past_refusals(
    saved: sunrise_game_data::Result<()>,
    what: std::fmt::Arguments<'_>,
) -> sunrise_game_data::Result<()> {
    match saved {
        Err(error) if is_publication_refusal(error.as_ref()) => {
            log::error!("Sunrise: {what} refused entity chunks and continues: {error}");
            Ok(())
        }
        saved => saved,
    }
}

/// Logs why the snapshot of entity chunk `key` cannot publish and returns it as the save's error.
fn refuse_publication(key: ChunkKey, why: std::fmt::Arguments<'_>) -> std::io::Error {
    log::error!(
        "Sunrise: entity chunk [{}, {}] publication refused: {why}",
        key.0,
        key.1
    );
    std::io::Error::other(EntityPublicationRefused(format!(
        "entity chunk [{}, {}] publication refused: {why}",
        key.0, key.1
    )))
}

/// The occurrence path rank of root `index` in chunk `key`'s snapshot; a rank past `u16::MAX` has no path, so the snapshot is refused.
fn root_rank(key: ChunkKey, index: usize) -> std::io::Result<u16> {
    u16::try_from(index).map_err(|_| {
        refuse_publication(
            key,
            format_args!("root rank {index} exceeds the occurrence path limit"),
        )
    })
}

/// K11.O candidates for a batch of entity chunk snapshots: the chunks that publish, and each refused chunk with its error (`EntityStorage.storeEntities` fails one chunk alone).
pub(in crate::game) struct ChunkPublications {
    pub ready: Vec<(ChunkKey, PublicationCandidate)>,
    pub refused: Vec<(ChunkKey, std::io::Error)>,
}

impl ChunkPublications {
    /// The refused chunks as one save error, raised after the healthy chunks queued.
    pub(in crate::game) fn refusal(&self) -> Option<std::io::Error> {
        if self.refused.is_empty() {
            return None;
        }
        let why: Vec<String> = self
            .refused
            .iter()
            .map(|(_, error)| error.to_string())
            .collect();
        Some(std::io::Error::other(EntityPublicationRefused(
            why.join("; "),
        )))
    }
}

/// Puts the durable copy of each open handoff source of chunk `key` in its snapshot `tags`.
fn take_durable_sources(
    save: &SaveDir,
    key: ChunkKey,
    sources: Vec<OccurrenceRef>,
    tags: &mut Vec<Tag>,
) -> std::io::Result<()> {
    let stored = save.load_entities(key.0, key.1).map_err(|error| {
        refuse_publication(
            key,
            format_args!("its open handoff sources' durable copies are unreadable: {error}"),
        )
    })?;
    for source in sources {
        // The rank names the source's generation; a later snapshot may hold the root at another rank.
        let by_rank = source
            .path
            .first()
            .and_then(|&rank| stored.get(usize::from(rank)))
            .filter(|t| entity_nbt::uuid(t) == Some(source.root_uuid));
        let durable = by_rank
            .or_else(|| {
                stored
                    .iter()
                    .find(|t| entity_nbt::uuid(t) == Some(source.root_uuid))
            })
            .cloned()
            .ok_or_else(|| {
                refuse_publication(
                    key,
                    format_args!(
                        "it lacks the durable copy of open handoff source {:?}",
                        source.root_uuid
                    ),
                )
            })?;
        match tags
            .iter_mut()
            .find(|t| entity_nbt::uuid(t) == Some(source.root_uuid))
        {
            Some(live) => *live = durable,
            None => tags.push(durable),
        }
    }
    Ok(())
}

/// The `PublicationCandidate` of chunk `key`'s filtered snapshot `tags` at the reserved `target`.
fn chunk_candidate(
    key: ChunkKey,
    tags: &[Tag],
    target: RecordGen,
    obs: FileObligations,
) -> std::io::Result<PublicationCandidate> {
    // LOOKUP
    let mut seen = FxHashSet::default();
    let mut indexed_roots = Vec::with_capacity(tags.len());
    // LOOKUP
    let mut by_uuid: FxHashMap<Uuid, (OccPath, [u8; 16])> =
        FxHashMap::with_capacity_and_hasher(tags.len(), Default::default());
    for (i, tag) in tags.iter().enumerate() {
        let Some(uuid) = entity_nbt::uuid(tag) else {
            continue;
        };
        if !seen.insert(uuid) {
            continue;
        }
        let path = OccPath::from_slice(&[root_rank(key, i)?]);
        let subtree = subtree_digest(tag);
        by_uuid.insert(uuid, (path.clone(), subtree));
        indexed_roots.push((uuid, IndexedOccurrence { path, subtree }));
    }
    let occurrences = OccurrenceIndex::new(indexed_roots).map_err(|why| {
        refuse_publication(
            key,
            format_args!("its occurrence index was refused: {why:?}"),
        )
    })?;
    let mut obligations = Obligations::default();
    for (handoff, assign, source) in obs.source_retires {
        obligations.retires.push((handoff, assign, source));
    }
    for (handoff, assign, previous, _) in obs.source_holds {
        if let Some((path, _)) = by_uuid.get(&previous.root_uuid) {
            let root_uuid = previous.root_uuid;
            obligations.holds.push(HeldOccurrence {
                handoff,
                assign,
                previous,
                occurrence: OccurrenceRef {
                    r#gen: target.clone(),
                    path: path.clone(),
                    root_uuid,
                },
            });
        }
    }
    for (handoff, assign, previous) in obs.dest_holds {
        if let Some((path, _)) = by_uuid.get(&previous.root_uuid) {
            let root_uuid = previous.root_uuid;
            obligations.holds.push(HeldOccurrence {
                handoff,
                assign,
                previous,
                occurrence: OccurrenceRef {
                    r#gen: target.clone(),
                    path: path.clone(),
                    root_uuid,
                },
            });
        }
    }
    for (handoff, assign, root_uuid) in obs.dest_receives {
        if let Some((path, subtree)) = by_uuid.get(&root_uuid) {
            obligations.receives.push(Receipt {
                handoff,
                assign,
                dest_occurrence: OccurrenceRef {
                    r#gen: target.clone(),
                    path: path.clone(),
                    root_uuid,
                },
                subtree: *subtree,
            });
        }
    }
    PublicationCandidate::new(target, occurrences, obligations)
        .map_err(|why| refuse_publication(key, format_args!("its candidate was refused: {why:?}")))
}

/// K11.O for entity chunk snapshots: moved roots receipt where they are, an open handoff's source writes its durable copy, trees a player file owns or a sole player rides (`ridden`) stay out; then the `PublicationCandidate`s. The publisher lock is taken only for moved roots or a pending log repair, and no digest runs under either lock. A refused chunk is removed from `chunks` and reported alone; only unreadable ownership state fails the batch.
pub(in crate::game) fn prepare_chunk_publications(
    dimension: &str,
    save: &SaveDir,
    ownership: &SharedOwnership,
    // LOOKUP
    ridden: &FxHashSet<Uuid>,
    chunks: &mut Vec<(ChunkKey, Vec<Tag>)>,
) -> std::io::Result<ChunkPublications> {
    let open_sources = {
        let state = synced_state(ownership)?;
        if moved_roots(&state, dimension, save, chunks).is_empty() {
            open_sources(&state, dimension, save, chunks)
        } else {
            drop(state);
            let mut world = ownership.lock().map_err(|_| poisoned_ownership())?;
            retarget_moved_roots(&mut world, dimension, save, chunks)?;
            let state = world.state();
            open_sources(&state, dimension, save, chunks)
        }
    };
    let mut refused = Vec::new();
    for (idx, key, sources) in open_sources {
        if let Err(error) = take_durable_sources(save, key, sources, &mut chunks[idx].1) {
            refused.push((key, error));
        }
    }
    let mut reserved = Vec::with_capacity(chunks.len());
    {
        let mut state = synced_state(ownership)?;
        let newest = newest_handoffs(state.authority().trees(), dimension);
        for (idx, (key, tags)) in chunks.iter_mut().enumerate() {
            if save.is_entity_read_failed(key.0, key.1)
                || refused.iter().any(|(taken, _)| *taken == *key)
            {
                continue;
            }
            if let Err(error) = root_rank(*key, tags.len().saturating_sub(1)) {
                refused.push((*key, error));
                continue;
            }
            let file = entity_chunk_file(dimension, *key);
            let obs = state.file_obligations(&file);
            let authority = state.authority();
            let current_seq = authority
                .publications()
                .last_decided_seq(&file)
                .unwrap_or(0);
            // LOOKUP
            let kept_uuids: FxHashSet<Uuid> = obs
                .dest_receives
                .iter()
                .map(|(_, _, u)| *u)
                .chain(obs.source_holds.iter().map(|(_, _, occ, _)| occ.root_uuid))
                .chain(obs.dest_holds.iter().map(|(_, _, occ)| occ.root_uuid))
                .collect();
            // LOOKUP
            let retired_uuids: FxHashSet<Uuid> = obs
                .source_retires
                .iter()
                .map(|(_, _, occ)| occ.root_uuid)
                .collect();
            let mut rank = 0usize;
            tags.retain(|tag| {
                let cur_rank = rank;
                rank += 1;
                let Some(uuid) = entity_nbt::uuid(tag) else {
                    return true;
                };
                if kept_uuids.contains(&uuid) {
                    return true;
                }
                if retired_uuids.contains(&uuid) || ridden.contains(&uuid) {
                    return false;
                }
                let owned_elsewhere = newest.get(&uuid).is_some_and(|&handoff| {
                    authority.trees().handoff(handoff).is_some_and(|record| {
                        TreeOwner::of(handoff, record).excludes_live_chunk_copy()
                    })
                });
                if owned_elsewhere {
                    return false;
                }
                let occ = OccurrenceRef {
                    r#gen: RecordGen {
                        file: file.clone(),
                        seq: current_seq,
                    },
                    path: OccPath::from_slice(&[
                        u16::try_from(cur_rank).expect("root ranks were bounded before the retain")
                    ]),
                    root_uuid: uuid,
                };
                let owner = authority.owner_of_occurrence(&occ);
                let stale = matches!(owner, OccurrenceOwner::Stale)
                    || (cur_rank != 0
                        && matches!(owner, OccurrenceOwner::Unmanaged)
                        && matches!(
                            authority.owner_of_occurrence(&OccurrenceRef {
                                path: OccPath::from_slice(&[0]),
                                ..occ
                            }),
                            OccurrenceOwner::Stale
                        ));
                !stale
            });
            let target = state.reserve_target(&file);
            reserved.push((idx, target, obs));
        }
    }
    let mut ready = Vec::with_capacity(reserved.len());
    for (idx, target, obs) in reserved {
        let (key, tags) = &chunks[idx];
        match chunk_candidate(*key, tags, target, obs) {
            Ok(candidate) => ready.push((*key, candidate)),
            Err(error) => refused.push((*key, error)),
        }
    }
    chunks.retain(|(key, _)| !refused.iter().any(|(taken, _)| taken == key));
    Ok(ChunkPublications { ready, refused })
}

/// K11 root loader: accepted roots record their id, refused and opaque roots stay in the ledger at their rank, dropped roots are skipped.
#[allow(clippy::too_many_arguments)]
pub(in crate::game) fn load_entity_tree(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    chunk: ChunkPos,
    source: Provenance,
    revision: u64,
    roots: Vec<Tag>,
    ledger: &mut SectionLedger<EntityId>,
    mut load: impl FnMut(&mut ServerGame<'_>, &mut ServerTurn, usize, Tag) -> RootLoad,
) -> RecordPlan<EntityId> {
    let mut plan = Vec::with_capacity(roots.len());
    for (rank, tag) in roots.into_iter().enumerate() {
        // A root saved without a UUID is valid (`Entity.load` keeps its fresh one), so its plan names none.
        let uuid = entity_nbt::uuid(&tag).unwrap_or_default();
        let outcome = match load(game, lp, rank, tag) {
            RootLoad::Accepted(id) => NodeOutcome::Accepted(id),
            RootLoad::Refused(kept) => NodeOutcome::Refused {
                why: (),
                branch: retain_root(ledger, chunk, rank, &source, kept),
            },
            RootLoad::Opaque(opaque) => NodeOutcome::Opaque {
                branch: retain_root(ledger, chunk, rank, &source, opaque),
            },
            RootLoad::Dropped => continue,
        };
        plan.push(PlanRoot { uuid, outcome });
    }
    RecordPlan {
        source,
        revision,
        roots: plan,
        state: PlanState::Staged,
        target: None,
    }
}

fn retain_root(
    ledger: &mut SectionLedger<EntityId>,
    chunk: ChunkPos,
    rank: usize,
    source: &Provenance,
    tag: Tag,
) -> sunrise_sim::store::codec::BranchId {
    let id = ledger.next_branch_id();
    let rank = u32::try_from(rank).expect("an NBT list holds at most i32::MAX roots");
    ledger.insert_root(RetainedBranch {
        id,
        anchor: Anchor::Root { chunk, rank },
        after: None,
        ordinal: 0,
        tag: match tag {
            Tag::Compound(fields) => fields,
            // Vanilla reads a non-compound root as empty (`ListTag.getCompoundOrEmpty`).
            _ => Compound::new(),
        },
        intake: source.clone(),
    });
    id
}

fn family_of(lp: &ServerTurn, key: EntityKey) -> Option<Family> {
    let base = lp.common.lv.store.base(key)?;
    store_family(base.kind)
}

impl ServerGame<'_> {
    /// Publishes the synced slots the admitted entity `key`'s family body holds, as its constructor and `load` set them; every store admission runs it once.
    pub(in crate::game) fn sync_family_slots(&mut self, lp: &mut ServerTurn, key: EntityKey) {
        let Some(family) = family_of(lp, key) else {
            return;
        };
        match family {
            Family::Mob => self.sync_and_drain_mob(lp, key),
            Family::Item => self.sync_item_slots(lp, key, true),
            Family::Orb => {
                let on_fire = lp.common.lv.store.base(key).is_some_and(|b| {
                    b.fire_ticks > 0 || b.flags.contains(BaseFlags::HAS_VISUAL_FIRE)
                });
                let _ = self.with_synced(lp, key, |s, bodies| {
                    let Some(orb) = bodies.orbs.get(key) else {
                        return;
                    };
                    if let Some(mut view) = FamilySynced::<_, EntityC>::of(s) {
                        let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
                        let _ = view.set(
                            EntityC::DATA_SHARED_FLAGS_ID,
                            with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire),
                        );
                        let _ = view.set(EntityC::DATA_AIR_SUPPLY_ID, orb.air);
                        let _ = view.set(EntityC::DATA_NO_GRAVITY, orb.no_gravity);
                    }
                    if let Some(mut view) = FamilySynced::<_, ExperienceOrbC>::of(s) {
                        let _ = view.set(ExperienceOrbC::DATA_VALUE, orb.value);
                    }
                });
            }
            Family::Projectile => self.sync_projectile_slots(lp, key),
            Family::Trident => {
                let slots = lp
                    .common
                    .lv
                    .bodies
                    .tridents
                    .get(key)
                    .map(crate::game::server_side::trident::TridentSlots::of);
                if let Some(slots) = slots {
                    self.sync_trident_slots(lp, key, slots);
                }
            }
            Family::Rocket => self.sync_rocket_slots(lp, key),
            Family::Tnt => self.sync_tnt_slots(lp, key),
            Family::Falling => {
                let slots = lp.common.lv.bodies.falling.get(key).map(|f| {
                    let start = f.start_pos;
                    ([start.x, start.y, start.z], f.no_gravity)
                });
                if let Some((start, no_gravity)) = slots {
                    self.put_falling_synced(lp, key, start, no_gravity);
                }
            }
            Family::Boat => self.sync_boat_slots(lp, key),
            Family::Cart => self.sync_cart_slots(lp, key),
            Family::ArmorStand => self.sync_stand_slots(lp, key),
            Family::ItemFrame => self.sync_frame_slots(lp, key),
            Family::Painting => self.sync_painting_slots(lp, key),
            Family::Cushion => self.sync_cushion_slots(lp, key),
            Family::Knot => {
                self.edit_server_with_bodies(lp, |edit, bodies| {
                    if let Some(knot) = bodies.knots.get(key) {
                        knot.write_base_slots(edit, key);
                    }
                });
            }
            Family::EyeOfEnder => self.sync_eye_slots(lp, key),
            Family::Other => self.sync_other_slots(lp, key),
            Family::Crystal => self.sync_crystal_slots(lp, key),
            Family::Cloud => {
                self.sync_cloud_slots(lp, key);
                self.sync_cloud_particle(lp, key);
            }
            Family::Dragon => self.sync_dragon_pose(lp),
            // Hooks never load; bolts, fangs and general rows hold no slots beyond the base codec's, and OminousSpawner writes its slot on admission.
            Family::Hook
            | Family::Bolt
            | Family::Fangs
            | Family::General
            | Family::OminousSpawner => {}
        }
    }

    /// One short pinned edit for an out-of-turn synced write on `key`: runs `f`, then its on-set effects drain before commit; `None` when `key` is not live.
    pub(in crate::game) fn with_synced<R>(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        f: impl FnOnce(&mut SyncedMut<'_, ServerOccupant>, &mut LevelBodies) -> R,
    ) -> Option<R> {
        let at = ServerOccupant::Entity(key);
        self.edit_server_with_bodies(lp, |edit, bodies| {
            let out = f(&mut edit.synced(at)?, bodies);
            crate::game::server_side::creatures_server::borrowed_tick::drain_effect_latches(
                edit, bodies, at,
            );
            Some(out)
        })
        .flatten()
    }
}

#[cfg(test)]
mod family_slot_tests {
    use super::*;
    use crate::game::{commands::data::entity_key, native_entity_refs::tests::with_resident_game};
    use sunrise_protocol::entity_data::{PaintingHolder, Particle, ParticleData};
    use sunrise_sim::store::{
        classes_generated::{
            AreaEffectCloudC, ArmorStandC, ExperienceOrbC, EyeOfEnderC, FallingBlockEntityC,
            HangingEntityC, InteractionC, ItemEntityC, ItemFrameC, OminousItemSpawnerC, PaintingC,
            ThrowableItemProjectileC,
        },
        synced::types::{ENTITY_EFFECT_PARTICLE_ID, SlotDirection},
    };

    fn slots<R>(
        game: &mut ServerGame<'_>,
        lp: &mut ServerTurn,
        key: EntityKey,
        read: impl FnOnce(&mut SyncedMut<'_, ServerOccupant>) -> R,
    ) -> R {
        let mut edit = game.edit_server(lp);
        let mut synced = edit
            .synced(ServerOccupant::Entity(key))
            .expect("the entity was admitted");
        read(&mut synced)
    }

    fn pos(x: f64, y: f64, z: f64) -> (&'static str, Tag) {
        ("Pos", sunrise_sim::save::doubles(&[x, y, z]))
    }

    fn id(kind: &str) -> (&'static str, Tag) {
        ("id", Tag::String(kind.into()))
    }

    fn stack(item: &str, count: i32) -> Tag {
        Tag::compound([("id", Tag::String(item.into())), ("count", Tag::Int(count))])
    }

    fn last_key<T>(column: &sunrise_sim::store::column::SlotColumn<T>) -> EntityKey {
        column
            .iter()
            .map(|(key, _)| key)
            .last()
            .expect("one was admitted")
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_stand_frame_interaction_and_eye_publish_their_saved_slots() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let stand = Tag::compound([
                    id("minecraft:armor_stand"),
                    pos(0.5, 64.0, 0.5),
                    ("Small", Tag::Byte(1)),
                    ("ShowArms", Tag::Byte(1)),
                    ("NoBasePlate", Tag::Byte(1)),
                ]);
                game.load_armor_stand(lp, stand, None);
                let key = last_key(&lp.common.lv.bodies.armor_stands);
                // ArmorStand.CLIENT_FLAG_SMALL | SHOW_ARMS | NO_BASEPLATE.
                let flags = slots(game, lp, key, |s| {
                    s.view::<ArmorStandC>()
                        .unwrap()
                        .get(ArmorStandC::DATA_CLIENT_FLAGS)
                });
                assert_eq!(flags & 0x0D, 0x0D);

                let frame = Tag::compound([
                    id("minecraft:item_frame"),
                    pos(2.5, 64.5, 0.96875),
                    ("block_pos", Tag::IntArray(vec![2, 64, 0])),
                    ("Facing", Tag::Byte(3)),
                    ("ItemRotation", Tag::Byte(3)),
                    ("Item", stack("minecraft:stone", 1)),
                ]);
                game.load_item_frame(lp, frame, None);
                let key = last_key(&lp.common.lv.bodies.item_frames);
                let (rotation, empty) = slots(game, lp, key, |s| {
                    let view = s.view::<ItemFrameC>().unwrap();
                    (
                        view.get(ItemFrameC::DATA_ROTATION),
                        view.get_identified(ItemFrameC::DATA_ITEM)
                            .value()
                            .is_empty(),
                    )
                });
                assert_eq!((rotation, empty), (3, false));

                let interaction = Tag::compound([
                    id("minecraft:interaction"),
                    pos(4.5, 64.0, 0.5),
                    ("width", Tag::Float(2.5f32.to_bits())),
                    ("height", Tag::Float(3.0f32.to_bits())),
                    ("response", Tag::Byte(1)),
                ]);
                let other = game
                    .load_other(lp, interaction, "minecraft:interaction")
                    .unwrap();
                let key = entity_key(lp, other).unwrap();
                let dims = slots(game, lp, key, |s| {
                    let view = s.view::<InteractionC>().unwrap();
                    (
                        view.get(InteractionC::DATA_WIDTH_ID),
                        view.get(InteractionC::DATA_HEIGHT_ID),
                        view.get(InteractionC::DATA_RESPONSE_ID),
                    )
                });
                assert_eq!(dims, (2.5, 3.0, true));

                let eye = Tag::compound([
                    id("minecraft:eye_of_ender"),
                    pos(6.5, 64.0, 0.5),
                    ("Item", stack("minecraft:diamond", 1)),
                ]);
                let eye = game.load_eye(lp, eye).unwrap();
                let key = entity_key(lp, eye).unwrap();
                assert_eq!(
                    &*lp.common.lv.bodies.eyes.get(key).unwrap().item.item,
                    "minecraft:diamond"
                );
                // `EyeOfEnder.setItem` replaces the default ender eye the slot was defined with.
                let set = slots(game, lp, key, |s| {
                    let view = s.view::<EyeOfEnderC>().unwrap();
                    let item = view.get_identified(EyeOfEnderC::DATA_ITEM_STACK);
                    !item.value().is_empty() && item.identity() != item.initial()
                });
                assert!(set);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_painting_publishes_its_direction_and_variant() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let kebab = sunrise_gameplay_common::painting_variants::Variant::decode(
                    "minecraft:kebab",
                    &serde_json::json!({"asset_id": "minecraft:kebab", "width": 1, "height": 1}),
                )
                .unwrap();
                match game.server.world_tables.0.as_mut() {
                    Some(tables) => tables.painting_variants.all = vec![kebab],
                    None => game.common.painting_variants.all = vec![kebab],
                }
                let painting = Tag::compound([
                    id("minecraft:painting"),
                    pos(0.5, 64.5, 0.96875),
                    ("block_pos", Tag::IntArray(vec![0, 64, 0])),
                    ("facing", Tag::Byte(2)),
                    ("variant", Tag::String("minecraft:kebab".into())),
                ]);
                game.load_painting(lp, painting, None, (0, 0));
                let key = last_key(&lp.common.lv.bodies.paintings);
                let (direction, variant) = slots(game, lp, key, |s| {
                    let direction = s
                        .view::<HangingEntityC>()
                        .unwrap()
                        .get(HangingEntityC::DATA_DIRECTION);
                    let variant = s
                        .view::<PaintingC>()
                        .unwrap()
                        .get(PaintingC::DATA_PAINTING_VARIANT_ID);
                    (direction, variant)
                });
                // Painting facing 2 (north) is `Direction.NORTH`, 3D data value 2.
                assert_eq!(direction, SlotDirection(2));
                assert!(matches!(
                    variant.0,
                    PaintingHolder::Reference { ref name, .. } if name == "minecraft:kebab"
                ));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn ominous_spawner_publishes_its_item_on_spawn_and_load() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.add_ominous_item_spawner(
                    lp,
                    sunrise_items::items::ItemStack::new("minecraft:diamond", 2),
                    [0.5, 64.0, 0.5],
                    60,
                );
                assert_eq!(spawner_item_count(game, lp), 2);
                let saved = Tag::compound([
                    id("minecraft:ominous_item_spawner"),
                    pos(2.5, 64.0, 0.5),
                    ("item", stack("minecraft:arrow", 3)),
                    ("spawn_item_after_ticks", Tag::Long(60)),
                ]);
                game.load_ominous_item_spawner(lp, saved);
                assert_eq!(spawner_item_count(game, lp), 3);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn potion_clouds_publish_radius_and_potion_particle() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let saved = Tag::compound([
                    id("minecraft:area_effect_cloud"),
                    pos(0.5, 64.0, 0.5),
                    ("Radius", Tag::Float(5.0f32.to_bits())),
                    (
                        "potion_contents",
                        Tag::compound([("custom_color", Tag::Int(0x00FF_0000))]),
                    ),
                ]);
                let cloud = game.load_potion_cloud(lp, &saved).unwrap();
                let key = entity_key(lp, cloud).unwrap();
                let (radius, particle) = slots(game, lp, key, |s| {
                    let view = s.view::<AreaEffectCloudC>().unwrap();
                    (
                        view.get(AreaEffectCloudC::DATA_RADIUS),
                        view.get_identified(AreaEffectCloudC::DATA_PARTICLE)
                            .value()
                            .0
                            .clone(),
                    )
                });
                assert_eq!(radius, 5.0);
                // `ARGB.opaque` of the custom colour, as an entity effect.
                let red = Particle {
                    id: ENTITY_EFFECT_PARTICLE_ID,
                    data: Some(ParticleData::Color(0xFFFF_0000_u32 as i32)),
                };
                assert_eq!(particle, red);

                let before = lp.common.lv.bodies.clouds.iter().count();
                game.spawn_creeper_cloud(lp, [4.5, 64.0, 0.5], Vec::new());
                assert_eq!(lp.common.lv.bodies.clouds.iter().count(), before + 1);
                let key = last_key(&lp.common.lv.bodies.clouds);
                let radius = slots(game, lp, key, |s| {
                    s.view::<AreaEffectCloudC>()
                        .unwrap()
                        .get(AreaEffectCloudC::DATA_RADIUS)
                });
                // Creeper.spawnLingeringCloud: radius 2.5, not the 3.0 default.
                assert_eq!(radius, 2.5);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn thrown_item_publishes_on_spawn_and_load_but_never_on_its_tick() {
        use sunrise_sim::projectiles::{Projectile, ProjectileKind};
        // ThrowableItemProjectile.DATA_ITEM_STACK, after Entity's eight slots.
        const ITEM_SLOT: u8 = 8;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let mut snowball =
                    Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 200.0, 0.5), None);
                snowball.no_gravity = true;
                let (key, _) = game
                    .add_projectile(
                        lp,
                        snowball,
                        Vec3::ZERO,
                        sunrise_sim::save::Constructed::fresh(),
                    )
                    .unwrap();
                assert!(thrown_item_set(game, lp, key));

                let rest = lp.common.lv.store.level_at_rest().expect("no open edit");
                lp.common
                    .lv
                    .store
                    .clear_synced_dirty_at_rest(ServerOccupant::Entity(key), &rest);
                game.tick_projectile_body(lp, key).unwrap();
                assert!(lp.common.lv.bodies.projectiles.contains(key));
                let mut dirty = Vec::new();
                sunrise_sim::lan::track::pack_entity_dirty(&lp.common.lv.store, key, &mut dirty);
                let indices: Vec<u8> = dirty.iter().map(|e| e.index).collect();
                assert!(!indices.contains(&ITEM_SLOT), "{indices:?}");

                let saved = Tag::compound([
                    id("minecraft:snowball"),
                    pos(4.5, 200.0, 0.5),
                    ("Item", stack("minecraft:snowball", 1)),
                ]);
                game.load_throwable(lp, "minecraft:snowball", saved, None, None);
                let loaded = lp
                    .common
                    .lv
                    .bodies
                    .projectiles
                    .iter()
                    .map(|(key, _)| key)
                    .find(|&other| other != key)
                    .unwrap();
                assert!(thrown_item_set(game, lp, loaded));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn sync_family_slots_persists_item_orb_and_falling_slots() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let saved = Tag::compound([
                    id("minecraft:item"),
                    pos(0.5, 64.0, 0.5),
                    ("Item", stack("minecraft:stone", 1)),
                ]);
                game.load_item(lp, saved, None);
                let key = last_key(&lp.common.lv.bodies.items);
                lp.common.lv.bodies.items.get_mut(key).unwrap().stack =
                    sunrise_items::items::ItemStack::new("minecraft:diamond", 5);
                game.sync_family_slots(lp, key);
                let count = slots(game, lp, key, |s| {
                    s.view::<ItemEntityC>()
                        .unwrap()
                        .get_identified(ItemEntityC::DATA_ITEM)
                        .value()
                        .count()
                });
                assert_eq!(count, 5);

                let saved = Tag::compound([
                    id("minecraft:experience_orb"),
                    pos(2.5, 64.0, 0.5),
                    ("Value", Tag::Short(3)),
                ]);
                game.load_orb(lp, saved, None);
                let key = last_key(&lp.common.lv.bodies.orbs);
                lp.common.lv.bodies.orbs.get_mut(key).unwrap().value = 7;
                game.sync_family_slots(lp, key);
                let value = slots(game, lp, key, |s| {
                    s.view::<ExperienceOrbC>()
                        .unwrap()
                        .get(ExperienceOrbC::DATA_VALUE)
                });
                assert_eq!(value, 7);

                let saved = Tag::compound([
                    id("minecraft:falling_block"),
                    pos(4.5, 70.0, 0.5),
                    (
                        "BlockState",
                        Tag::compound([("Name", Tag::String("minecraft:sand".into()))]),
                    ),
                ]);
                game.load_falling(lp, saved, None);
                let key = last_key(&lp.common.lv.bodies.falling);
                lp.common.lv.bodies.falling.get_mut(key).unwrap().start_pos =
                    sunrise_core::position::BlockPos { x: 3, y: 70, z: -2 };
                game.sync_family_slots(lp, key);
                let start = slots(game, lp, key, |s| {
                    s.view::<FallingBlockEntityC>()
                        .unwrap()
                        .get(FallingBlockEntityC::DATA_START_POS)
                });
                assert_eq!(start, [3, 70, -2]);
            });
        });
    }

    fn spawner_item_count(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> i32 {
        let key = last_key(&lp.common.lv.bodies.ominous_spawners);
        slots(game, lp, key, |s| {
            s.view::<OminousItemSpawnerC>()
                .unwrap()
                .get_identified(OminousItemSpawnerC::DATA_ITEM)
                .value()
                .count()
        })
    }

    /// Whether `setItem` replaced the default stack the slot was defined with.
    fn thrown_item_set(game: &mut ServerGame<'_>, lp: &mut ServerTurn, key: EntityKey) -> bool {
        slots(game, lp, key, |s| {
            let view = s.view::<ThrowableItemProjectileC>().unwrap();
            let item = view.get_identified(ThrowableItemProjectileC::DATA_ITEM_STACK);
            !item.value().is_empty() && item.identity() != item.initial()
        })
    }
}

#[cfg(test)]
mod vehicle_owner_tests {
    use super::*;
    use sunrise_core::level_key::LevelKey;
    use sunrise_sim::save::{LevelShape, ownership_log::WorldOwnership, root::RootHandle};

    fn root(uuid: Uuid) -> Tag {
        Tag::compound([("UUID", Tag::IntArray(uuid.to_vec()))])
    }

    #[test]
    fn a_new_handoff_names_the_decided_generation_and_the_rank_saved_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let session = RootHandle::bound(dir.path().to_path_buf(), ownership.clone());
        let storage = session.level_storage(LevelKey::OVERWORLD).unwrap();
        let save = SaveDir::new_bound(&storage, LevelShape::OVERWORLD, None);
        let (boat, other) = ([1, 2, 3, 4], [5, 6, 7, 8]);
        save.save_entities(vec![((0, 0), vec![root(other), root(boat)])])
            .unwrap();
        save.save_entities(vec![((0, 0), vec![root(boat), root(other)])])
            .unwrap();
        let dimension = LevelKey::OVERWORLD.id();
        let file = entity_chunk_file(dimension, (0, 0));
        let decided = ownership
            .state()
            .unwrap()
            .authority()
            .publications()
            .last_decided_seq(&file)
            .expect("both saves were decided");

        let (handoff, _) = move_vehicle_owner(
            &ownership,
            dimension,
            boat,
            SmallVec::from_slice(&[boat]),
            SaveFile::Player([9, 9, 9, 9]),
            ChunkSource {
                save: &save,
                chunk: (0, 0),
            },
        )
        .expect("a handoff was begun");

        let state = ownership.state().unwrap();
        let record = state.authority().trees().handoff(handoff).unwrap();
        assert_eq!(
            record.source,
            OccurrenceRef {
                r#gen: RecordGen { file, seq: decided },
                path: OccPath::from_slice(&[0]),
                root_uuid: boat,
            }
        );
    }

    #[test]
    fn chunk_publications_without_moves_or_repair_never_wait_on_the_publisher_lock() {
        let dir = tempfile::tempdir().unwrap();
        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let session = RootHandle::bound(dir.path().to_path_buf(), ownership.clone());
        let storage = session.level_storage(LevelKey::OVERWORLD).unwrap();
        let save = SaveDir::new_bound(&storage, LevelShape::OVERWORLD, None);
        let boat = [1, 2, 3, 4];
        save.save_entities(vec![((0, 0), vec![root(boat)])])
            .unwrap();
        let dimension = LevelKey::OVERWORLD.id();
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = {
            let ownership = ownership.clone();
            std::thread::spawn(move || {
                let _fsync_in_flight = ownership.lock().unwrap();
                held_tx.send(()).unwrap();
                release_rx
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .is_ok()
            })
        };
        held_rx.recv().unwrap();

        let mut chunks = vec![((0, 0), vec![root(boat)])];
        let prepared = prepare_chunk_publications(
            dimension,
            &save,
            &ownership,
            &FxHashSet::default(),
            &mut chunks,
        )
        .expect("ownership was readable");
        release_tx.send(()).unwrap();

        assert!(
            holder.join().unwrap(),
            "preparing waited for the held publisher lock"
        );
        assert!(prepared.refused.is_empty());
        assert_eq!(prepared.ready.len(), 1);
        assert_eq!(
            prepared.ready[0].1.target().file,
            entity_chunk_file(dimension, (0, 0))
        );
    }

    #[test]
    fn a_snapshot_whose_root_ranks_overflow_is_refused_without_failing_the_batch() {
        let dir = tempfile::tempdir().unwrap();
        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let session = RootHandle::bound(dir.path().to_path_buf(), ownership.clone());
        let storage = session.level_storage(LevelKey::OVERWORLD).unwrap();
        let save = SaveDir::new_bound(&storage, LevelShape::OVERWORLD, None);
        let roots = vec![Tag::Compound(Compound::new()); usize::from(u16::MAX) + 2];
        let mut chunks = vec![((0, 0), roots)];

        let prepared = prepare_chunk_publications(
            LevelKey::OVERWORLD.id(),
            &save,
            &ownership,
            &FxHashSet::default(),
            &mut chunks,
        )
        .expect("ownership was readable");

        assert!(
            prepared.ready.is_empty(),
            "an overflowing rank was saturated"
        );
        assert_eq!(prepared.refused.len(), 1);
        assert_eq!(prepared.refused[0].0, (0, 0));
        assert!(chunks.is_empty(), "the refused snapshot stayed queued");
    }

    #[test]
    fn only_publication_refusals_are_recognised_through_a_wrapping_error() {
        #[derive(Debug)]
        struct Wrapped(std::io::Error);
        impl std::fmt::Display for Wrapped {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("saving the overworld")
            }
        }
        impl std::error::Error for Wrapped {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let refused = || ChunkPublications {
            ready: Vec::new(),
            refused: vec![(
                (0, 0),
                refuse_publication((0, 0), format_args!("a fixture refusal")),
            )],
        };

        let plain: Box<dyn std::error::Error> = refused().refusal().unwrap().into();
        let wrapped: Box<dyn std::error::Error> = Box::new(Wrapped(refused().refusal().unwrap()));
        let disk: Box<dyn std::error::Error> = std::io::Error::other("disk full").into();
        let wrapped_disk: Box<dyn std::error::Error> =
            Box::new(Wrapped(std::io::Error::other("disk full")));

        assert!(is_publication_refusal(plain.as_ref()));
        assert!(is_publication_refusal(wrapped.as_ref()));
        assert!(!is_publication_refusal(disk.as_ref()));
        assert!(!is_publication_refusal(wrapped_disk.as_ref()));
    }

    #[test]
    fn a_refused_chunk_leaves_its_healthy_sibling_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let session = RootHandle::bound(dir.path().to_path_buf(), ownership.clone());
        let storage = session.level_storage(LevelKey::OVERWORLD).unwrap();
        let save = SaveDir::new_bound(&storage, LevelShape::OVERWORLD, None);
        let dimension = LevelKey::OVERWORLD.id();
        let boat = [1, 2, 3, 4];
        let overflowing = vec![Tag::Compound(Compound::new()); usize::from(u16::MAX) + 2];
        let mut chunks = vec![((0, 0), overflowing), ((1, 0), vec![root(boat)])];

        let prepared = prepare_chunk_publications(
            dimension,
            &save,
            &ownership,
            &FxHashSet::default(),
            &mut chunks,
        )
        .expect("ownership was readable");
        let refused: Vec<ChunkKey> = prepared.refused.iter().map(|(key, _)| *key).collect();
        let ready: Vec<ChunkKey> = prepared.ready.iter().map(|(key, _)| *key).collect();
        assert_eq!(refused, [(0, 0)]);
        assert_eq!(ready, [(1, 0)]);
        save.save_entities_owned(chunks, prepared.ready).unwrap();

        let state = ownership.state().unwrap();
        let decided = state.authority().publications();
        assert!(
            decided
                .last_decided_seq(&entity_chunk_file(dimension, (0, 0)))
                .is_none(),
            "the refused chunk published a plain candidate"
        );
        assert!(
            decided
                .last_decided_seq(&entity_chunk_file(dimension, (1, 0)))
                .is_some()
        );
        drop(state);
        let saved = save.load_entities(1, 0).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(entity_nbt::uuid(&saved[0]), Some(boat));
    }
}

#[cfg(test)]
mod raw_nbt_tests {
    use super::*;
    use mod_api::__private::entity_types as vt;
    use sunrise_core::{level_key::LevelKey, nbt::JavaString};
    use sunrise_sim::store::{
        base::DEFAULT_MAX_AIR,
        level_lifetime::{LevelLives, LevelRegistryPin as _},
        owner::ServerDirectory,
    };

    #[test]
    fn unknown_nbt_view_and_overlay_distinguish_raw_from_filtered_rows() {
        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let mut store = EntityStore::<ServerOccupant>::new(lifetime);
        let mut dir = ServerDirectory::default();

        let mut filtered_cold = ColdBase::new();
        filtered_cold
            .unknown_nbt
            .push((String::new(), Tag::Int(11)));
        let base = EntityBase::new(
            EntityId::new(1).unwrap(),
            vt::ITEM_FRAME,
            [1, 2, 3, 4],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        let bounds = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0));
        let key = {
            let mut edit = store.edit_server_direct(&mut dir, lives.pin(lifetime).unwrap());
            edit.spawn(base, filtered_cold, bounds, true).unwrap()
        };

        let expected_filtered = [(String::new(), Tag::Int(11))];
        assert_eq!(
            unknown_nbt_view(&store, key),
            Some(UnknownNbtView::Filtered(&expected_filtered))
        );

        let non_utf8 = JavaString(vec![0xD800, u16::from(b'f')]);
        let mut raw_fields = Compound::new();
        raw_fields.insert("CustomName".into(), Tag::String("cleared".into()));
        raw_fields.insert("Item".into(), Tag::Int(7));
        raw_fields.insert("mod:existing".into(), Tag::Int(1));
        raw_fields.insert("mod:extra".into(), Tag::Int(2));
        raw_fields.insert(non_utf8.clone(), Tag::Int(3));
        {
            let mut edit = store.edit_server_direct(&mut dir, lives.pin(lifetime).unwrap());
            edit.replace_raw(key, Some(Tag::Compound(raw_fields)));
        }

        assert!(matches!(
            unknown_nbt_view(&store, key),
            Some(UnknownNbtView::Raw(Tag::Compound(_)))
        ));

        let mut out_fields = Compound::new();
        out_fields.insert("mod:existing".into(), Tag::Int(99));
        let mut tag = Tag::Compound(out_fields);
        overlay_unknown_on_save(&store, key, family_known_keys(vt::ITEM_FRAME), &mut tag);

        let Tag::Compound(saved) = &tag else {
            panic!("compound tag");
        };
        assert_eq!(saved.get_str(""), None);
        assert_eq!(saved.get_str("CustomName"), None);
        assert_eq!(saved.get_str("Item"), None);
        assert_eq!(saved.get_str("mod:existing"), Some(&Tag::Int(99)));
        assert_eq!(saved.get_str("mod:extra"), Some(&Tag::Int(2)));
        assert_eq!(saved.get(&non_utf8), Some(&Tag::Int(3)));

        assert!(family_known_keys(vt::TEXT_DISPLAY).contains(&"text"));
        assert!(family_known_keys(vt::BLOCK_DISPLAY).contains(&"block_state"));
        assert!(family_known_keys(vt::ITEM_DISPLAY).contains(&"item_display"));
        assert!(family_known_keys(vt::INTERACTION).contains(&"response"));
    }
}
