//! Guests' saved state: `players/data/<uuid>.dat` in the vanilla player
//! compound, through the same code that saves the host.
use super::{
    BodyParts, BodyPartsRef, ENDER_SLOTS, ModeParts, ModePartsRef, PlayerData, PlayerParts,
    PlayerPartsRef, ProgressParts, ProgressPartsRef,
    guest::{Guest, SavedBody},
};
use crate::{
    items::ItemStack,
    save::{
        Level, back_up_unreadable_player,
        ownership::{
            HeldOccurrence, Obligations, OccPath, OccurrenceRef, Receipt, RecordGen, SaveFile,
            Uuid, WriteOutcome, WriterFailed,
        },
        ownership_log::{
            Canonical, IndexedOccurrence, OccurrenceIndex, PublicationCandidate, Published,
            Publisher, SharedOwnership,
        },
        put, read_dat, read_doubles,
        root::{RelPath, RootHandle, RootReadError, RootWriteError},
        uuid_from_tag, uuid_tag, write_dat,
    },
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use sunrise_core::{game_mode::GameMode, geometry::Vec3};
use sunrise_protocol::crypto::uuid_string;
use {
    sunrise_core::nbt::Tag,
    sunrise_mod_runtime::attachments::{
        ATTACHMENTS_KEY, CodecContext, Holder, attachment_compound,
    },
};

/// `PlayerDataStorage`'s player directory (`players/data`), created on first use
/// as its constructor does with `mkdirs`.
pub fn directory(world: &Path) -> PathBuf {
    let dir = directory_path(world);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("Sunrise: {} is not created: {e}", dir.display());
    }
    dir
}

fn directory_path(world: &Path) -> PathBuf {
    world.join("players").join("data")
}

pub fn path(world: &Path, uuid: u128) -> PathBuf {
    directory_path(world).join(format!("{}.dat", uuid_string(uuid)))
}

/// `UUIDUtil.uuidToIntArray`.
pub fn uuid_ints(uuid: u128) -> [i32; 4] {
    [
        (uuid >> 96) as i32,
        (uuid >> 64) as i32,
        (uuid >> 32) as i32,
        uuid as i32,
    ]
}
/// `UUIDUtil.uuidFromIntArray`.
pub fn ints_uuid(ints: [i32; 4]) -> u128 {
    ints.iter()
        .fold(0, |acc, &i| acc << 32 | u128::from(i as u32))
}

/// The player a `players/data` file name belongs to: `<uuid>.dat`, spelled exactly as [`path`] spells it.
pub fn uuid_of_file_name(name: &str) -> Option<u128> {
    let text = name.strip_suffix(".dat")?;
    let hex: String = text.chars().filter(|&c| c != '-').collect();
    if hex.len() != 32 {
        return None;
    }
    let uuid = u128::from_str_radix(&hex, 16).ok()?;
    (uuid_string(uuid) == text).then_some(uuid)
}

/// The player's file relative to the world, the key a bound root publishes it under.
pub fn player_rel(uuid: u128) -> RelPath {
    RelPath::new(&format!("players/data/{}.dat", uuid_string(uuid)))
        .expect("a player file name is a plain relative path")
}

/// Whether a saved file exists for this player.
pub fn exists(world: &Path, uuid: u128) -> bool {
    path(world, uuid).is_file()
}

/// The key `ServerPlayer.addAdditionalSaveData` stores the `WardenSpawnTracker` under.
pub const WARDEN_TRACKER_KEY: &str = "warden_spawn_tracker";

/// Put a player's `warden_spawn_tracker` into the compound `store` writes from
/// (`data.persistent`), so a save keeps it rather than the older one loaded with
/// the file (the LAN owner's tracker lives in `Game`, `save_warden_tracker`).
/// Other saved keys are left as they are; no tracker (not loaded yet) changes
/// nothing.
pub fn with_warden(data: &mut PlayerData, tracker: Option<Tag>) -> &mut PlayerData {
    let Some(tracker) = tracker else {
        return data;
    };
    let saved = data
        .persistent
        .get_or_insert_with(|| Tag::Compound(Default::default()));
    if let Tag::Compound(map) = saved {
        map.insert(WARDEN_TRACKER_KEY.into(), tracker);
    }
    data
}

/// The key `ServerPlayer.addAdditionalSaveData` stores `raidOmenPosition` under.
pub const RAID_OMEN_POSITION_KEY: &str = "raid_omen_position";

/// Put or clear a player's `raid_omen_position` in `data.persistent` so saves do not leave stale values.
pub fn with_raid_omen_position(data: &mut PlayerData, pos: Option<[i32; 3]>) -> &mut PlayerData {
    match pos {
        Some(pos) => {
            let saved = data
                .persistent
                .get_or_insert_with(|| Tag::Compound(Default::default()));
            if let Tag::Compound(map) = saved {
                map.insert(RAID_OMEN_POSITION_KEY.into(), Tag::IntArray(pos.to_vec()));
            }
        }
        None => {
            if let Some(Tag::Compound(map)) = data.persistent.as_mut() {
                map.remove(&RAID_OMEN_POSITION_KEY.into());
            }
        }
    }
    data
}

/// `PlayerDataStorage.load`: the player's file, else its `.dat_old` (what a
/// save cut off between its two renames leaves).
fn read_saved(world: &Path, uuid: u128) -> Option<Tag> {
    let file = path(world, uuid);
    let mut tag = read_dat(&file).or_else(|| read_dat(&file.with_extension("dat_old")))?;
    crate::save::adopt_horizon_player(&mut tag);
    Some(tag)
}

fn dat_name(file: &Path) -> &str {
    file.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("data.dat")
}

/// The prepared file of publication `id`, pinned as `<name>.dat.tmp.<id>` until its decision.
pub fn dat_tmp_path(file: &Path, id: u64) -> PathBuf {
    file.with_file_name(format!("{}.tmp.{id}", dat_name(file)))
}

/// The old file of publication `id`, pinned as `<name>.dat.prev.<id>` until its decision.
pub fn dat_prev_path(file: &Path, id: u64) -> PathBuf {
    file.with_file_name(format!("{}.prev.{id}", dat_name(file)))
}

/// The non-destructive `<name>.dat.install.<id>.<attempt>` link that is renamed onto the file.
pub fn dat_install_path(file: &Path, id: u64, attempt: u32) -> PathBuf {
    file.with_file_name(format!("{}.install.{id}.{attempt}", dat_name(file)))
}

/// The file-name prefix shared by every install attempt of publication `id`.
pub fn dat_install_prefix(file: &Path, id: u64) -> String {
    format!("{}.install.{id}.", dat_name(file))
}

/// Vanilla's backup name (`Util.safeReplaceFile`): `<stem>.dat_old`, else `<name>_old`.
pub fn dat_old_path(file: &Path) -> PathBuf {
    let name = dat_name(file);
    match name.strip_suffix(".dat") {
        Some(stem) => file.with_file_name(format!("{stem}.dat_old")),
        None => file.with_file_name(format!("{name}_old")),
    }
}

/// Whether a replaced file keeps vanilla's `_old` backup: the NBT `.dat` files `write_dat` replaces.
pub fn keeps_backup(file: &Path) -> bool {
    dat_name(file).ends_with(".dat")
}

/// Forces a file (through a writable handle on Windows for `FlushFileBuffers`) and its folder, so a backup found in place is on the disk before its input goes.
pub fn force_file(file: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    sunrise_world::region::sync_file(file)?;
    #[cfg(not(windows))]
    std::fs::File::open(file)?.sync_all()?;
    sunrise_world::region::sync_parent(file)
}

/// Rewrites the backup from the pinned previous file; only after the publication's `Decided`, never a recovery source.
pub fn rewrite_dat_old(file: &Path, previous: &Path) -> std::io::Result<()> {
    let old = dat_old_path(file);
    let staging = old.with_file_name(format!("{}.new", dat_name(&old)));
    let _ = std::fs::remove_file(&staging);
    let copied = std::fs::copy(previous, &staging).and_then(|_| {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&staging)?
            .sync_all()
    });
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&staging);
        return Err(e);
    }
    std::fs::rename(&staging, &old)?;
    sunrise_world::region::sync_parent(&old)
}

/// A player compound as the gzip NBT bytes `write_dat` stores.
pub fn encode_dat(tag: Tag) -> std::io::Result<Vec<u8>> {
    use sunrise_core::nbt::{DISK_WRITE_NESTING_GUARD, Limits, NamedTag, write_named};
    let limits = Limits {
        max_depth: DISK_WRITE_NESTING_GUARD.max(Limits::saved().max_depth),
        ..Limits::saved()
    };
    let bytes = write_named(
        &NamedTag {
            name: "".into(),
            tag,
        },
        limits,
    )
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    sunrise_world::compression::Compression::Gzip.encode(&bytes)
}

/// Publishes a player file through the ownership log: pinned `.tmp`/`.prev`, install, force, verify, `Decided`, then cleanup.
fn publish_player(
    ownership: &mut Publisher<'_>,
    uuid: u128,
    tag: Tag,
    candidate: Option<PublicationCandidate>,
) -> std::io::Result<Published> {
    let bytes = encode_dat(tag)?;
    Ok(ownership.publish_file(
        &SaveFile::Player(uuid_ints(uuid)),
        Some(bytes.as_slice()),
        candidate,
    ))
}

/// The one publication of a bound player file: [`root_vehicle_candidate`] and the publish under the caller's one world lock, so no handoff moves between them.
pub fn publish_player_record(
    world: &mut Publisher<'_>,
    uuid: u128,
    mut tag: Tag,
) -> std::io::Result<WriteOutcome> {
    let candidate = root_vehicle_candidate(world, uuid, &mut tag)?;
    let published = publish_player(world, uuid, tag, candidate)?;
    if !published.refused.is_empty() {
        log::warn!(
            "Sunrise: the ownership authority refused player {uuid:032x}'s tree obligations: {:?}",
            published.refused
        );
    }
    Ok(published.outcome)
}

/// Reserves the player file's next target and builds the snapshot's candidate from it: `build` names the tree roots the snapshot holds and the receipts, retirements and holds it carries.
fn player_candidate(
    ownership: &mut Publisher<'_>,
    uuid: u128,
    build: impl FnOnce(&RecordGen) -> (OccurrenceIndex, Obligations),
) -> std::io::Result<PublicationCandidate> {
    let target = ownership.reserve_target(&SaveFile::Player(uuid_ints(uuid)));
    let (occurrences, obligations) = build(&target);
    PublicationCandidate::new(target, occurrences, obligations).map_err(|refused| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{refused:?}"))
    })
}

/// Login reads a player file only after every publication for that player is decided.
pub fn settle_for_read(ownership: &mut Publisher<'_>, uuid: u128) -> std::io::Result<()> {
    ownership.settle_readers(&SaveFile::Player(uuid_ints(uuid)))
}

/// Reconnect: every publication of the player's file is decided, and so is every publication naming a handoff still open toward it.
pub fn settle_player_for_reconnect(
    ownership: &mut Publisher<'_>,
    uuid: u128,
) -> std::io::Result<()> {
    ownership.settle_handoffs_to(&SaveFile::Player(uuid_ints(uuid)))
}

/// `ServerPlayer.saveParentVehicle`'s `RootVehicle`: `Attach` always, `Entity` only when the route saved the root, so a refusal leaves just the attach UUID.
pub fn build_root_vehicle_tag(attach_uuid: [i32; 4], entity_tag: Option<Tag>) -> Tag {
    let mut vehicle = sunrise_core::nbt::Compound::new();
    vehicle.insert("Attach".into(), Tag::IntArray(attach_uuid.to_vec()));
    if let Some(entity) = entity_tag {
        vehicle.insert("Entity".into(), entity);
    }
    Tag::Compound(vehicle)
}

/// The K11.O `subtree` digest of one tree root: md5 of its network NBT.
pub fn subtree_digest(tag: &Tag) -> [u8; 16] {
    sunrise_core::nbt::write_network(tag, sunrise_core::nbt::Limits::saved())
        .map_or([0; 16], |bytes| sunrise_core::md5::md5(&bytes))
}

fn invalid_record(message: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

/// The root UUID and subtree digest of the tree a player compound's `RootVehicle.Entity` carries.
fn carried_tree(tag: &Tag) -> Option<(Uuid, [u8; 16])> {
    let entity = tag.get("RootVehicle")?.get("Entity")?;
    Some((crate::entity_nbt::uuid(entity)?, subtree_digest(entity)))
}

/// Puts the record's durable `RootVehicle` for `root` into `tag`, read from its canonical file (the caller holds the world lock).
fn keep_durable_tree(
    world: &Publisher<'_>,
    file: &SaveFile,
    root: Uuid,
    tag: &mut Tag,
) -> std::io::Result<[u8; 16]> {
    let Canonical::File { path } = world.layout().canonical(file)? else {
        return Err(invalid_record(format!("{file:?} is not a whole file")));
    };
    let durable = read_dat(&path).and_then(|saved| saved.get("RootVehicle").cloned());
    let subtree = durable
        .as_ref()
        .and_then(|vehicle| vehicle.get("Entity"))
        .filter(|entity| crate::entity_nbt::uuid(entity) == Some(root))
        .map(subtree_digest);
    let (Some(durable), Some(subtree)) = (durable, subtree) else {
        return Err(invalid_record(format!(
            "{} does not hold the tree {} its record owns",
            path.display(),
            uuid_string(ints_uuid(root))
        )));
    };
    let Tag::Compound(map) = tag else {
        return Err(invalid_record("a player record is not a compound".into()));
    };
    map.insert("RootVehicle".into(), durable);
    Ok(subtree)
}

/// A player file write's K11.O candidate, built under the world lock: one `RootVehicle` tree at `[0]`; `None` when the write holds no tree and retires nothing.
pub fn root_vehicle_candidate(
    world: &mut Publisher<'_>,
    uuid: u128,
    tag: &mut Tag,
) -> std::io::Result<Option<PublicationCandidate>> {
    let file = SaveFile::Player(uuid_ints(uuid));
    world.ensure_synced()?;
    world.settle_readers(&file)?;
    let owed = world.file_obligations(&file);
    let kept: Vec<_> = owed
        .source_holds
        .into_iter()
        .chain(
            owed.dest_holds
                .into_iter()
                .map(|(handoff, assign, previous)| (handoff, assign, previous, false)),
        )
        .collect();
    let live = carried_tree(tag);
    let mut receipt = None;
    let tree = match kept.first() {
        Some((_, _, first, _)) => {
            let root = first.root_uuid;
            if let Some((_, _, other, _)) =
                kept.iter().find(|(_, _, held, _)| held.root_uuid != root)
            {
                return Err(invalid_record(format!(
                    "player {}'s record holds trees {} and {} in its one RootVehicle slot",
                    uuid_string(uuid),
                    uuid_string(ints_uuid(root)),
                    uuid_string(ints_uuid(other.root_uuid))
                )));
            }
            let in_transit = kept.iter().any(|&(_, _, _, open)| open);
            match live {
                Some((rides, subtree)) if rides == root && !in_transit => Some((root, subtree)),
                _ => Some((root, keep_durable_tree(world, &file, root, tag)?)),
            }
        }
        None => {
            if let Some((rides, subtree)) = live {
                receipt = owed
                    .dest_receives
                    .iter()
                    .rev()
                    .find(|&&(_, _, root)| root == rides)
                    .map(|&(handoff, assign, _)| (handoff, assign, subtree));
            }
            live
        }
    };
    if tree.is_none() && owed.source_retires.is_empty() {
        return Ok(None);
    }
    let slot = OccPath::from_slice(&[0]);
    let index = OccurrenceIndex::new(tree.map(|(root, subtree)| {
        (
            root,
            IndexedOccurrence {
                path: slot.clone(),
                subtree,
            },
        )
    }))
    .map_err(|refused| invalid_record(format!("{refused:?}")))?;
    player_candidate(world, uuid, |target| {
        let at = |root_uuid| OccurrenceRef {
            r#gen: target.clone(),
            path: slot.clone(),
            root_uuid,
        };
        let mut obligations = Obligations::default();
        obligations.retires.extend(owed.source_retires);
        for (handoff, assign, previous, _) in kept {
            obligations.holds.push(HeldOccurrence {
                handoff,
                assign,
                occurrence: at(previous.root_uuid),
                previous,
            });
        }
        if let (Some((handoff, assign, subtree)), Some((root, _))) = (receipt, tree) {
            obligations.receives.push(Receipt {
                handoff,
                assign,
                dest_occurrence: at(root),
                subtree,
            });
        }
        (index, obligations)
    })
    .map(Some)
}

/// [`load`] behind the world's reader fence: every publication of the player's file is decided before it is read.
pub fn load_checked(
    root: &RootHandle,
    guest: &mut Guest,
    player: PlayerParts<'_>,
    body: &mut BodyParts<'_>,
    progress: &mut ProgressParts<'_>,
    mode: ModeParts<'_>,
) -> Result<bool, RootReadError> {
    let file = SaveFile::Player(uuid_ints(guest.uuid));
    root.with_settled(&file, |world| {
        load(guest, player, body, progress, mode, world)
    })
}

/// [`load_owner`] behind the world's reader fence.
pub fn load_owner_checked(
    root: &RootHandle,
    guest: &mut Guest,
    player: PlayerParts<'_>,
    body: &mut BodyParts<'_>,
    progress: &mut ProgressParts<'_>,
    mode: ModeParts<'_>,
    saved: Option<&Level>,
) -> Result<bool, RootReadError> {
    let file = SaveFile::Player(uuid_ints(guest.uuid));
    root.with_settled(&file, |world| {
        load_owner(guest, player, body, progress, mode, world, saved)
    })
}

/// [`saved_position`] behind the world's reader fence.
pub fn saved_position_checked(
    root: &RootHandle,
    uuid: u128,
    owner: Option<&Level>,
) -> Result<SavedPosition, RootReadError> {
    root.with_settled(&SaveFile::Player(uuid_ints(uuid)), |world| {
        saved_position(world, uuid, owner)
    })
}

/// The integrated owner's own file from `level`'s player fields; a bound world publishes it through [`publish_player_record`].
pub fn write_owner(
    root: &RootHandle,
    level: &mut Level,
    items: &crate::items::Items,
) -> Result<(), RootWriteError> {
    let uuid = ints_uuid(level.ensure_player_uuid());
    root.write_dat(&player_rel(uuid), level.player_tag(items))
}

/// [`save_with_context`] through the world's root: a bound world publishes the file through [`publish_player_record`].
pub fn save_checked_with_context(
    root: &RootHandle,
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    items: &crate::items::Items,
    encode_context: CodecContext<'_>,
) -> bool {
    let tag = player_tag_with_context(guest, player, body, progress, mode, items, encode_context);
    match root.write_dat(&player_rel(guest.uuid), tag) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("Sunrise: {} is not saved: {e}", guest.name);
            false
        }
    }
}

/// [`save_now_with_context`] through the world's root; a bound world's publication ([`publish_player_record`]) is always forced.
pub fn save_now_checked_with_context(
    root: &RootHandle,
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    items: &crate::items::Items,
    encode_context: CodecContext<'_>,
) -> Result<(), String> {
    let tag = player_tag_with_context(guest, player, body, progress, mode, items, encode_context);
    root.write_dat_durable(&player_rel(guest.uuid), tag)
        .map_err(|e| format!("{} is not saved: {e}", guest.name))
}

/// `ServerPlayer.SavedPosition`: each field can be absent independently.
#[derive(Default)]
pub struct SavedPosition {
    pub dimension: Option<String>,
    pub position: Option<[f64; 3]>,
    pub rotation: Option<[f32; 2]>,
}

/// `PrepareSpawnTask.start` reads only the saved position, dimension and rotation.
pub fn saved_position(world: &Path, uuid: u128, owner: Option<&Level>) -> SavedPosition {
    let loaded;
    let tag = if let Some(level) = owner.filter(|l| l.singleplayer_file) {
        level.player_extra.as_ref()
    } else {
        loaded = read_saved(world, uuid);
        loaded
            .as_ref()
            .or_else(|| owner.and_then(|l| l.player_extra.as_ref()))
    };
    let Some(tag) = tag else {
        return SavedPosition::default();
    };
    SavedPosition {
        dimension: match tag.get("Dimension") {
            Some(Tag::String(id)) => Some(id.to_string_lossy()),
            _ => None,
        },
        position: read_doubles(tag.get("Pos")),
        rotation: read_doubles::<2>(tag.get("Rotation")).map(|r| r.map(|v| v as f32)),
    }
}

pub fn load(
    guest: &mut Guest,
    player: PlayerParts<'_>,
    body: &mut BodyParts<'_>,
    progress: &mut ProgressParts<'_>,
    mode: ModeParts<'_>,
    world: &Path,
) -> bool {
    let Some(tag) = read_saved(world, guest.uuid) else {
        return false;
    };
    let mut level = Level::default();
    level.read_player(&tag);
    level.player_extra = Some(tag);
    apply_loaded(guest, player, body, progress, mode, &level);
    true
}

/// `PlayerList.loadPlayerData` for the world's single-player owner: the file
/// level.dat names (`singleplayer_uuid`), as the world opening read it into
/// `saved`, before the owner's own file. Builds that save the owner to the
/// named file alone (0.2.93) leave the own file behind, stale (#5351). The
/// own file is for a world whose named file is missing; then the player the
/// world opening found instead (the newest player file, the legacy
/// `Data.Player`, or nothing in a new world). Returns whether the player has
/// been in this world before.
pub fn load_owner(
    guest: &mut Guest,
    mut player: PlayerParts<'_>,
    body: &mut BodyParts<'_>,
    progress: &mut ProgressParts<'_>,
    mut mode: ModeParts<'_>,
    world: &Path,
    saved: Option<&Level>,
) -> bool {
    if let Some(level) = saved.filter(|l| l.singleplayer_file) {
        apply_loaded(guest, player, body, progress, mode, level);
        return level.position.is_some();
    }
    if load(
        guest,
        player.reborrow(),
        body,
        progress,
        mode.reborrow(),
        world,
    ) {
        return true;
    }
    saved.is_some_and(|level| {
        apply_loaded(guest, player, body, progress, mode, level);
        level.position.is_some()
    })
}

/// Save the world's single-player owner: its state into `level` (`store`),
/// then to its own file, which level.dat names and [`load_owner`] reads.
/// Returns whether the player file was replaced; world metadata is saved separately.
pub fn save_owner(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    level: &mut Level,
    world: &Path,
    items: &crate::items::Items,
) -> bool {
    save_owner_with_context(
        guest,
        player,
        body,
        progress,
        mode,
        level,
        world,
        items,
        CodecContext::empty(),
    )
}

/// [`save_owner`] supplying the server's read-only attachment encode context.
pub fn save_owner_with_context(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    level: &mut Level,
    world: &Path,
    items: &crate::items::Items,
    encode_context: CodecContext<'_>,
) -> bool {
    // `MinecraftServer.saveAllChunks`: `saveDataTag(worldData, getSingleplayerProfile().id())`
    // — the server's own profile on every save, never the stale `singleplayer_uuid` a
    // world arrived with (a Realms download, a server world). The player file written is
    // then the owner's own, not another player's the world happened to name.
    store_with_context(
        guest,
        player,
        body,
        progress,
        mode,
        level,
        None,
        encode_context,
    );
    level.player_uuid = Some(uuid_ints(guest.uuid));
    match level.write_player(world, items) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("Sunrise: the owner's playerdata is not saved: {e}");
            false
        }
    }
}

/// Move a world that older Sunrise builds named by the offline profile to the account's
/// (`IntegratedServer.setSingleplayerProfile`): `players/data/<offline uuid>.dat` becomes
/// `players/data/<account uuid>.dat` — the newer of the two when both exist — with its
/// `UUID` rewritten, and level.dat's `singleplayer_uuid` follows. Entity `Owner`
/// references are migrated as their chunks load (`entity_nbt::migrate_player_uuid`).
///
/// `old` is `offline_uuid(player name)`, `new` the account's UUID. False when the world
/// is not this owner's (another account's world, a world made under another name): its
/// files and level data are left alone.
pub fn migrate_owner(
    world: &Path,
    level: &mut Level,
    old: u128,
    new: u128,
    items: &crate::items::Items,
) -> bool {
    if old == new {
        return false;
    }
    let (old_ints, new_ints) = (uuid_ints(old), uuid_ints(new));
    let offline = OwnerFile::offline(world, old);
    if !owns_offline_world(level, old_ints, &offline) {
        return false;
    }
    let source = migration_source(offline, OwnerFile::account(world, new));
    if source.is_none() && level.player_extra.is_none() {
        return false;
    }
    if let Some(tag) = source {
        let tag = migrated_tag(tag, new_ints);
        let new_file = path(world, new);
        back_up_unreadable_player(&new_file);
        if let Err(e) = write_dat(&new_file, tag.clone()) {
            log::warn!(
                "Sunrise: cannot move the owner's playerdata to {}: {e}",
                new_file.display()
            );
            return false;
        }
        adopt_migrated(level, tag);
        set_aside_offline(world, old);
    }
    level.player_uuid = Some(new_ints);
    // `saveDataTag`: written before the account's first session saves, so an interrupted first open still finds the file.
    if let Err(e) = level.write(world, items) {
        log::warn!("Sunrise: cannot save the migrated owner: {e}");
        return false;
    }
    true
}

/// [`migrate_owner`] for the live session's bound world: both files are read behind its reader fence and every record publishes through `root`.
pub fn migrate_owner_bound(
    root: &RootHandle,
    level: &mut Level,
    old: u128,
    new: u128,
    items: &crate::items::Items,
) -> bool {
    if old == new {
        return false;
    }
    let (old_ints, new_ints) = (uuid_ints(old), uuid_ints(new));
    let offline = match root.with_settled(&SaveFile::Player(old_ints), |world| {
        OwnerFile::offline(world, old)
    }) {
        Ok(file) => file,
        Err(e) => {
            log::warn!("Sunrise: cannot read the offline owner's playerdata: {e}");
            return false;
        }
    };
    if !owns_offline_world(level, old_ints, &offline) {
        return false;
    }
    let account = match root.with_settled(&SaveFile::Player(new_ints), |world| {
        OwnerFile::account(world, new)
    }) {
        Ok(file) => file,
        Err(e) => {
            log::warn!("Sunrise: cannot read the account's playerdata: {e}");
            return false;
        }
    };
    let source = migration_source(offline, account);
    if source.is_none() && level.player_extra.is_none() {
        return false;
    }
    if let Some(tag) = source {
        let tag = migrated_tag(tag, new_ints);
        if let Err(e) = root.write_dat(&player_rel(new), tag.clone()) {
            log::warn!("Sunrise: cannot move the owner's playerdata: {e}");
            return false;
        }
        adopt_migrated(level, tag);
        if let Err(e) = root.with_settled(&SaveFile::Player(old_ints), |world| {
            set_aside_offline(world, old)
        }) {
            log::warn!("Sunrise: the offline owner's files stay in place: {e}");
        }
    }
    level.player_uuid = Some(new_ints);
    if let Err(e) = write_level_bound(root, level, items) {
        log::warn!("Sunrise: cannot save the migrated owner: {e}");
        return false;
    }
    true
}

/// [`Level::write`] for the live session's bound world: the owner's file through [`write_owner`], then `level.dat` naming it.
pub fn write_level_bound(
    root: &RootHandle,
    level: &mut Level,
    items: &crate::items::Items,
) -> crate::Result<()> {
    write_owner(root, level, items)?;
    level.write_without_player_bound(root)
}

/// One owner player file a migration weighs, with the modification time of its `.dat`.
struct OwnerFile {
    data: Option<Tag>,
    modified: Option<std::time::SystemTime>,
}

impl OwnerFile {
    /// `PlayerDataStorage.load`: the offline file, else its `.dat_old` (a save cut off between its two renames).
    fn offline(world: &Path, old: u128) -> Self {
        let file = path(world, old);
        Self {
            data: read_dat(&file).or_else(|| read_dat(&file.with_extension("dat_old"))),
            modified: modified(&file),
        }
    }

    fn account(world: &Path, new: u128) -> Self {
        let file = path(world, new);
        Self {
            data: read_dat(&file),
            modified: modified(&file),
        }
    }
}

fn modified(file: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(file).and_then(|m| m.modified()).ok()
}

/// Level.dat names the offline profile, or an ownerless world (server, Realms download) holds its file; another account's world is left alone.
fn owns_offline_world(level: &Level, old_ints: [i32; 4], offline: &OwnerFile) -> bool {
    level.player_uuid == Some(old_ints) || (level.player_uuid.is_none() && offline.data.is_some())
}

/// The newer file when both exist; when their times cannot be compared, the one level.dat names (the offline one).
fn migration_source(offline: OwnerFile, account: OwnerFile) -> Option<Tag> {
    let prefer_account = match (&offline.data, &account.data) {
        (Some(_), Some(_)) => matches!(
            (offline.modified, account.modified),
            (Some(old), Some(new)) if new > old
        ),
        (old, new) => old.is_none() && new.is_some(),
    };
    if prefer_account {
        account.data
    } else {
        offline.data
    }
}

/// The winning compound named after the account's `UUID` (`PlayerDataStorage.save`).
fn migrated_tag(mut tag: Tag, new_ints: [i32; 4]) -> Tag {
    crate::save::adopt_horizon_player(&mut tag);
    put(&mut tag, "UUID", uuid_tag(new_ints));
    tag
}

/// The account's player is the file that won, not the one `Level::read` loaded from `singleplayer_uuid`.
fn adopt_migrated(level: &mut Level, tag: Tag) {
    level.read_player(&tag);
    level.player_extra = Some(tag);
    level.singleplayer_file = true;
}

/// Keeps the offline files as `.dat_offline` / `.dat_old_offline` so a migration gone wrong never costs the inventory.
fn set_aside_offline(world: &Path, old: u128) {
    let file = path(world, old);
    let _ = std::fs::rename(&file, file.with_extension("dat_offline"));
    let _ = std::fs::rename(
        file.with_extension("dat_old"),
        file.with_extension("dat_old_offline"),
    );
}

/// A player new to the world faces the world spawn's angle (`PrepareSpawnTask`:
/// the saved rotation, else `respawnData.yaw/pitch`).
pub fn face_world_spawn(
    _guest: &Guest,
    body: &mut BodyParts<'_>,
    known: bool,
    [yaw, pitch]: [f32; 2],
) {
    if known {
        return;
    }
    *body.yaw = yaw;
    *body.pitch = pitch;
    body.presence.head_yaw = yaw;
}

fn saved_attachments(level: &Level) -> Option<&sunrise_core::nbt::Compound> {
    attachment_compound(
        level
            .player_extra
            .as_ref()
            .and_then(|tag| tag.get(ATTACHMENTS_KEY)),
    )
    .ok()
    .flatten()
}

/// `Entity.load` overlays entries from disk on the newly constructed player's attachments.
fn apply_loaded(
    guest: &mut Guest,
    player: PlayerParts<'_>,
    body: &mut BodyParts<'_>,
    progress: &mut ProgressParts<'_>,
    mode: ModeParts<'_>,
    level: &Level,
) {
    apply_player_fields(guest, player, body, progress, mode, level);
    if let Some(data) = saved_attachments(level) {
        progress.attachments.read_saved_over(data.clone());
    }
    if level.player_extra.is_some() {
        draw_loaded_enchantment_seed(body, progress);
    }
}

/// `Player.readAdditionalSaveData`: a saved `XpSeed` that is missing or 0 is drawn as the data
/// loads, from the player's own random, before anything can read the loaded player (#6705). A
/// player with no saved data (no `player_extra`, as `load_owner` applies a new world's level)
/// is never read and keeps 0. Without a body yet, the draw comes from
/// the stream the first body will own, which `BodyCarry::loaded_random` hands to it.
fn draw_loaded_enchantment_seed(body: &mut BodyParts<'_>, progress: &mut ProgressParts<'_>) {
    use sunrise_core::random::RandomSource as _;
    if progress.data.xp_seed != 0 {
        return;
    }
    if let Some(motion) = body.body.loading_motion_mut() {
        progress.data.xp_seed = motion.random.next_int();
        return;
    }
    let mut random = body
        .carry
        .loaded_random
        .take()
        .unwrap_or_else(sunrise_level::random_source::fresh_entity_random);
    progress.data.xp_seed = random.next_int();
    body.carry.loaded_random = Some(random);
}

/// Apply an imported player record, replacing the held player's attachment contents.
pub fn apply(
    guest: &mut Guest,
    player: PlayerParts<'_>,
    body: &mut BodyParts<'_>,
    progress: &mut ProgressParts<'_>,
    mode: ModeParts<'_>,
    level: &Level,
) {
    apply_player_fields(guest, player, body, progress, mode, level);
    let attachments = saved_attachments(level).map_or_else(Default::default, |data| {
        sunrise_mod_runtime::attachments::Attachments::from_nbt(data.clone())
    });
    progress.attachments.replace_contents(attachments);
}

fn apply_player_fields(
    guest: &mut Guest,
    player: PlayerParts<'_>,
    body: &mut BodyParts<'_>,
    progress: &mut ProgressParts<'_>,
    mut mode: ModeParts<'_>,
    level: &Level,
) {
    body.body.stage();
    if let Some(p) = level.position {
        guest.place(body, p);
    }
    *body.yaw = level.rotation[0];
    *body.pitch = level.rotation[1];
    body.presence.head_yaw = *body.yaw;
    body.body.set_on_ground(level.on_ground);
    // LivingEntity.readAdditionalSaveData: a saved FallFlying sets shared
    // flag 7, so a player saved mid-glide (#11193) lands gliding; its next
    // `updateFallFlying` ends the glide if it can't go on.
    body.body.set_fall_flying(level.fall_flying);
    body.body.set_impulse_grace(level.player_impulse_grace);
    body.body.set_fall_particles(level.player_fall_particles);
    body.body.set_health(level.health);
    body.carry.saved_absorption = Some(level.absorption);
    body.body.set_food(level.food, level.saturation);
    progress.experience.level = level.xp_level;
    progress.experience.progress = level.xp_progress;
    progress.experience.total = level.xp_total;
    *progress.score = level.player_score;
    progress.data.xp_seed = level.xp_seed;
    *progress.effects = crate::effects::PlayerEffects::from_saved(&level.active_effects);
    let loaded_mode = GameMode::from_id(level.mode()).unwrap_or(GameMode::Survival);
    mode.set_mode(loaded_mode);
    *mode.previous_mode = level.previous_game_mode.and_then(GameMode::from_id);
    // `Player.readAdditionalSaveData`, then `ServerPlayerGameMode.setGameModeForPlayer`
    // (`GameType.updatePlayerAbilities`) as the player is placed: the mode's flags
    // win, flying (creative) and the speeds stay as saved.
    *mode.abilities = level
        .abilities
        .unwrap_or_else(|| crate::lan::abilities::PlayerAbilities {
            flying: level.flying,
            flying_speed: level.fly_speed.filter(|s| s.is_finite()).unwrap_or(0.05),
            ..Default::default()
        });
    mode.abilities.update_for_mode(loaded_mode.id());
    *player.selected = (level.selected_slot.max(0) as usize).min(8);
    // A point that is the world spawn is none of the player's own: it
    // respawns wherever the world spawn is then (`setworldspawn`).
    *mode.spawn = level
        .spawn
        .filter(|s| Some(s.map(|v| v.floor() as i32)) != level.world_spawn)
        .map(|s| Vec3::new(s[0] + 0.5, s[1], s[2] + 0.5));
    *mode.respawn_saved = level.respawn_elsewhere.clone();
    progress.data.persistent = level.player_extra.clone();
    progress.data.seen_credits = level.seen_credits;
    progress.data.post_effects.clone_from(&level.post_effects);
    progress.data.last_death = level.last_death.clone();
    let extra = level.player_extra.as_ref();
    let short = |key: &str, default: i64| {
        extra
            .and_then(|t| crate::save::number(t.get(key)))
            .unwrap_or(default) as i32
    };
    // Entity.load: a component of Motion over 10 blocks a tick reads as 0.
    let motion = level.motion.map(|v| if v.abs() > 10.0 { 0.0 } else { v });
    body.carry.loaded_body = Some(SavedBody {
        // Entity.load: `getShortOr("Fire", 0)` narrows; Air and TicksFrozen are ints.
        fire_ticks: i32::from(short("Fire", 0) as i16),
        air: short("Air", 300),
        fall_distance: level.fall_distance,
        velocity: motion,
        food_exhaustion: level.food_exhaustion,
        food_tick_timer: level.food_tick_timer,
        ticks_frozen: short("TicksFrozen", 0),
        // The `Invulnerable` flag and its window, as the host's own load
        // reads them (#916).
        invulnerable: extra
            .and_then(|t| crate::save::number(t.get("Invulnerable")))
            .is_some_and(|v| v != 0),
        invulnerable_time: short("invulnerable_time", 0),
    });
    body.carry.saved_vehicle = level.root_vehicle;
    progress.data.recipe_book = level.recipe_book.clone();
    guest.dimension = level.dimension.clone();
    if level.ender_items.len() == ENDER_SLOTS {
        *player.ender = level.ender_items.clone();
    }
    for (slot, item, count, damage) in &level.inventory {
        let mut stack = ItemStack {
            item: Arc::from(item.as_str()),
            count: *count,
            damage: *damage,
            extra: level.inventory_components.get(slot).cloned(),
        };
        if stack.count == 0 {
            stack.count = 1;
        }
        match *slot {
            0..=35 => player.items.inventory[usize::from(*slot)] = Some(stack),
            100 => player.items.armor[3] = Some(stack),
            101 => player.items.armor[2] = Some(stack),
            102 => player.items.armor[1] = Some(stack),
            103 => player.items.armor[0] = Some(stack),
            150 => *player.items.offhand = Some(stack),
            _ => {
                if let Some(slot) = crate::save::equipment_slot(*slot) {
                    player.items.equipment.set(slot, Some(stack));
                }
            }
        }
    }
}

/// The shared player compound for logout and autosave snapshots, and for
/// `player-export`'s record (`arrivals::export_record`).
pub fn player_tag_with_context(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    items: &crate::items::Items,
    encode_context: CodecContext<'_>,
) -> Tag {
    player_tag_with_vehicle(
        guest,
        player,
        body,
        progress,
        mode,
        items,
        encode_context,
        None,
    )
}

/// [`player_tag_with_context`] carrying the ride's `RootVehicle` (`ServerPlayer.saveParentVehicle`).
fn player_tag_with_vehicle(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    items: &crate::items::Items,
    encode_context: CodecContext<'_>,
    vehicle: Option<Tag>,
) -> Tag {
    let mut level = Level {
        player_uuid: Some(uuid_ints(guest.uuid)),
        ..Level::default()
    };
    store_with_context(
        guest,
        player,
        body,
        progress,
        mode,
        &mut level,
        vehicle,
        encode_context,
    );
    level.player_tag(items)
}

/// The shared player compound for tests and callers without dynamic registry lookups.
pub fn player_tag(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    items: &crate::items::Items,
) -> Tag {
    player_tag_with_context(
        guest,
        player,
        body,
        progress,
        mode,
        items,
        CodecContext::empty(),
    )
}

/// Save a leaving guest, including its saved vehicle tree. Returns whether the file was replaced.
pub fn save(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    world: &Path,
    items: &crate::items::Items,
) -> bool {
    save_with_context(
        guest,
        player,
        body,
        progress,
        mode,
        world,
        items,
        CodecContext::empty(),
    )
}

/// [`save`] supplying the server's read-only attachment encode context.
pub fn save_with_context(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    world: &Path,
    items: &crate::items::Items,
    encode_context: CodecContext<'_>,
) -> bool {
    let file = path(world, guest.uuid);
    let tag = player_tag_with_context(guest, player, body, progress, mode, items, encode_context);
    back_up_unreadable_player(&file);
    match write_dat(&file, tag) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("Sunrise: {} is not saved: {e}", file.display());
            false
        }
    }
}

/// [`save`], synced to the disk and saying whether the file was written: a hand-over's commit
/// point (`player-confirm`) answers only once it is.
pub fn save_now(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    world: &Path,
    items: &crate::items::Items,
) -> Result<(), String> {
    save_now_with_context(
        guest,
        player,
        body,
        progress,
        mode,
        world,
        items,
        CodecContext::empty(),
    )
}

/// [`save_now`] supplying the server's read-only attachment encode context.
pub fn save_now_with_context(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    world: &Path,
    items: &crate::items::Items,
    encode_context: CodecContext<'_>,
) -> Result<(), String> {
    let file = path(world, guest.uuid);
    let tag = player_tag_with_context(guest, player, body, progress, mode, items, encode_context);
    back_up_unreadable_player(&file);
    crate::save::write_dat_durable(&file, tag)
        .map_err(|e| format!("{} is not saved: {e}", file.display()))
}

/// An immutable player snapshot. Compression and all filesystem work belong to
/// the writer; native callbacks are delivered by the server after completion.
struct Snapshot {
    uuid: u128,
    name: String,
    file: PathBuf,
    tag: Tag,
    ownership: Option<SharedOwnership>,
}

/// A player file the writer made durable; `outcome` is the ownership log's decision, none for an in-place write.
pub struct SavedPlayer {
    pub uuid: u128,
    pub name: String,
    pub outcome: Option<WriteOutcome>,
}

/// A player file that did not reach a durable decision; a rolled back or undecided publication keeps its outcome.
pub struct PlayerSaveFailure {
    pub uuid: u128,
    pub name: String,
    pub message: String,
    pub outcome: Option<WriteOutcome>,
}

type PlayerWrite = Result<SavedPlayer, Box<PlayerSaveFailure>>;

/// Publishes the snapshot through [`publish_player_record`] on the writer thread.
fn publish_snapshot(
    ownership: &SharedOwnership,
    uuid: u128,
    tag: Tag,
) -> Result<WriteOutcome, String> {
    let mut world = ownership
        .lock()
        .map_err(|_| "the ownership log is poisoned".to_string())?;
    publish_player_record(&mut world, uuid, tag).map_err(|e| e.to_string())
}

fn write_snapshot(snapshot: Snapshot) -> PlayerWrite {
    let Snapshot {
        uuid,
        name,
        file,
        tag,
        ownership,
    } = snapshot;
    back_up_unreadable_player(&file);
    let failure = |message: String, outcome: Option<WriteOutcome>| {
        Box::new(PlayerSaveFailure {
            uuid,
            name: name.clone(),
            message: format!("{} is not saved: {message}", file.display()),
            outcome,
        })
    };
    let outcome = match ownership {
        Some(ownership) => publish_snapshot(&ownership, uuid, tag).map_err(|e| failure(e, None))?,
        None => {
            write_dat(&file, tag).map_err(|e| failure(e.to_string(), None))?;
            return Ok(SavedPlayer {
                uuid,
                name,
                outcome: None,
            });
        }
    };
    match &outcome {
        WriteOutcome::Durable { .. } => Ok(SavedPlayer {
            uuid,
            name,
            outcome: Some(outcome),
        }),
        WriteOutcome::RolledBack { error, .. } => {
            Err(failure(format!("rolled back: {error}"), Some(outcome)))
        }
        WriteOutcome::Uncertain { commit, .. } => Err(failure(
            format!("publication {} is undecided", commit.0),
            Some(outcome),
        )),
    }
}

struct PlayerWriter {
    send: std::sync::mpsc::Sender<Snapshot>,
    done: std::sync::mpsc::Receiver<PlayerWrite>,
    thread: std::thread::JoinHandle<()>,
}

/// One FIFO writer for a server's player autosaves. Synchronous logout writes
/// must follow a barrier, so an older autosave can never replace them later.
#[derive(Default)]
pub struct Autosaves {
    writer: Option<PlayerWriter>,
    pending: usize,
    error: Option<String>,
    ready: Vec<SavedPlayer>,
    failed: Vec<PlayerSaveFailure>,
    ownership: Option<SharedOwnership>,
}

impl Autosaves {
    /// Later autosaves publish through this world's ownership log instead of writing in place.
    pub fn bind_ownership(&mut self, ownership: SharedOwnership) {
        self.ownership = Some(ownership);
    }

    pub fn enqueue(
        &mut self,
        guest: &Guest,
        player: PlayerPartsRef<'_>,
        body: BodyPartsRef<'_>,
        progress: ProgressPartsRef<'_>,
        mode: ModePartsRef<'_>,
        world: &Path,
        items: &crate::items::Items,
    ) {
        self.enqueue_with_context(
            guest,
            player,
            body,
            progress,
            mode,
            world,
            items,
            CodecContext::empty(),
        );
    }

    pub fn enqueue_with_context(
        &mut self,
        guest: &Guest,
        player: PlayerPartsRef<'_>,
        body: BodyPartsRef<'_>,
        progress: ProgressPartsRef<'_>,
        mode: ModePartsRef<'_>,
        world: &Path,
        items: &crate::items::Items,
        encode_context: CodecContext<'_>,
    ) {
        self.enqueue_with_vehicle(
            guest,
            player,
            body,
            progress,
            mode,
            world,
            items,
            encode_context,
            None,
        );
    }

    /// A guest autosave carrying the ride's `RootVehicle` (`ServerPlayer.saveParentVehicle`); a bound writer publishes it through [`publish_player_record`].
    pub fn enqueue_with_vehicle(
        &mut self,
        guest: &Guest,
        player: PlayerPartsRef<'_>,
        body: BodyPartsRef<'_>,
        progress: ProgressPartsRef<'_>,
        mode: ModePartsRef<'_>,
        world: &Path,
        items: &crate::items::Items,
        encode_context: CodecContext<'_>,
        vehicle: Option<Tag>,
    ) {
        let tag = player_tag_with_vehicle(
            guest,
            player,
            body,
            progress,
            mode,
            items,
            encode_context,
            vehicle,
        );
        let snapshot = self.snapshot(guest, world, tag);
        self.enqueue_snapshot(snapshot);
    }

    fn snapshot(&self, guest: &Guest, world: &Path, tag: Tag) -> Snapshot {
        Snapshot {
            uuid: guest.uuid,
            name: guest.name.clone(),
            file: path(world, guest.uuid),
            tag,
            ownership: self.ownership.clone(),
        }
    }

    fn enqueue_snapshot(&mut self, snapshot: Snapshot) {
        if self.writer.is_none() {
            let (send, receive) = std::sync::mpsc::channel::<Snapshot>();
            let (complete, done) = std::sync::mpsc::channel();
            match std::thread::Builder::new()
                .name("sunrise-player-writer".into())
                .spawn(move || {
                    for snapshot in receive {
                        let _ = complete.send(write_snapshot(snapshot));
                    }
                }) {
                Ok(thread) => self.writer = Some(PlayerWriter { send, done, thread }),
                Err(error) => {
                    log::warn!("Sunrise: cannot start player writer, saving inline: {error}")
                }
            }
        }
        let snapshot = if let Some(writer) = &self.writer {
            match writer.send.send(snapshot) {
                Ok(()) => {
                    self.pending += 1;
                    return;
                }
                Err(error) => {
                    let completed = self.completed(true);
                    self.ready.extend(completed);
                    self.retire_writer();
                    error.0
                }
            }
        } else {
            snapshot
        };
        self.settle(write_snapshot(snapshot));
    }

    fn settle(&mut self, write: PlayerWrite) {
        match write {
            Ok(player) => self.ready.push(player),
            Err(failure) => {
                log::warn!("Sunrise: {}", failure.message);
                self.error = Some(failure.message.clone());
                self.failed.push(*failure);
            }
        }
    }

    /// Players whose file reached no durable decision since the last call, each with the log's outcome when it made one.
    pub fn take_failures(&mut self) -> Vec<PlayerSaveFailure> {
        std::mem::take(&mut self.failed)
    }

    /// Drain completions on the tick thread; `wait` is the durability barrier
    /// for explicit saves, logout, and shutdown. Failures remain visible.
    pub fn completed(&mut self, wait: bool) -> Vec<SavedPlayer> {
        let mut saved = std::mem::take(&mut self.ready);
        while self.pending > 0 {
            let done = &self.writer.as_ref().unwrap().done;
            let result = if wait {
                done.recv()
                    .map_err(|_| std::sync::mpsc::TryRecvError::Disconnected)
            } else {
                done.try_recv()
            };
            match result {
                Ok(result) => {
                    self.pending -= 1;
                    match result {
                        Ok(player) => saved.push(player),
                        Err(failure) => self.settle(Err(failure)),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("the player writer stopped".into());
                    log::warn!("Sunrise: the player writer stopped");
                    self.pending = 0;
                    self.retire_writer();
                }
            }
        }
        saved
    }

    pub fn writes_finished(&mut self) -> crate::Result<bool> {
        match self.error.take() {
            Some(error) => Err(error.into()),
            None => Ok(self.pending == 0),
        }
    }
    fn retire_writer(&mut self) {
        if let Some(writer) = self.writer.take() {
            drop(writer.send);
            let _ = writer.thread.join();
        }
    }

    /// Wait until the writer has written everything queued; completions stay for `completed`.
    pub fn join_writer(&mut self) {
        if let Err(failed) = self.try_join_writer() {
            log::error!("Sunrise: the player writer failed: {:?}", failed.kind);
        }
    }

    /// `join_writer` reporting a gone or panicked writer (Core B6); the session closes the shared ownership log once every writer has joined.
    pub fn try_join_writer(&mut self) -> Result<(), WriterFailed> {
        let mut failed = None;
        if let Some(writer) = self.writer.take() {
            drop(writer.send);
            while self.pending > 0 {
                match writer.done.recv() {
                    Ok(write) => self.settle(write),
                    Err(_) => {
                        failed = Some(WriterFailed {
                            kind: std::io::ErrorKind::BrokenPipe,
                        });
                        break;
                    }
                }
                self.pending -= 1;
            }
            self.pending = 0;
            if writer.thread.join().is_err() {
                failed.get_or_insert(WriterFailed {
                    kind: std::io::ErrorKind::Other,
                });
            }
        }
        failed.map_or(Ok(()), Err)
    }
}

impl Drop for Autosaves {
    fn drop(&mut self) {
        self.retire_writer();
    }
}

/// Put a guest's state in `level`'s player fields; `vehicle` is the
/// RootVehicle compound of the ride (`ServerPlayer.saveParentVehicle`).
/// Failing attachment encoders are logged at `error` level and skipped without failing the save.
pub fn store_with_context(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    level: &mut Level,
    vehicle: Option<Tag>,
    encode_context: CodecContext<'_>,
) {
    let encoded_attachments = if attachment_compound(
        progress
            .data
            .persistent
            .as_ref()
            .and_then(|tag| tag.get(ATTACHMENTS_KEY)),
    )
    .is_ok()
    {
        Some(progress.attachments.to_nbt_for_save(
            encode_context,
            |owner, namespace, name, error| {
                mod_api::__private::report_attachment_save_error(
                    Holder::Player(guest.uuid),
                    owner,
                    namespace,
                    name,
                    error,
                );
            },
        ))
    } else {
        None
    };
    let motion = body.body.motion();
    level.player_impulse_grace = body.body.impulse_grace();
    level.player_fall_particles = body.body.fall_particles();
    level.position = Some(body.body.position());
    level.dimension = guest.dimension.clone();
    level.rotation = [body.yaw, body.pitch];
    level.health = body.body.health();
    level.absorption = motion.map_or(body.carry.saved_absorption.unwrap_or(0.0), |m| {
        m.health.absorption()
    });
    level.food = body.body.food();
    level.saturation = body.body.saturation();
    level.xp_level = progress.experience.level;
    level.xp_progress = progress.experience.progress;
    level.xp_total = progress.experience.total;
    level.player_score = progress.score;
    level.xp_seed = progress.data.xp_seed;
    level.active_effects = progress.effects.saved();
    level.game_mode = mode.game_mode();
    // ServerPlayer.addAdditionalSaveData: previousPlayerGameType, when there
    // is one (storeNullable).
    level.previous_game_mode = mode.previous_mode.map(GameMode::id);
    level.creative = mode.creative();
    level.flying = mode.abilities.flying;
    level.fly_speed = Some(mode.abilities.flying_speed);
    level.abilities = Some(mode.abilities);
    level.selected_slot = player.selected as i32;
    level.spawn = mode.spawn.map(|s| [s.x - 0.5, s.y, s.z - 0.5]);
    level.respawn_elsewhere = mode.respawn_saved.cloned();
    level.on_ground = body.body.on_ground();
    // LivingEntity.addAdditionalSaveData: FallFlying is isFallFlying().
    level.fall_flying = body.body.fall_flying();
    level.seen_credits = progress.data.seen_credits;
    level.post_effects.clone_from(&progress.data.post_effects);
    level.last_death = progress.data.last_death.clone();
    level.player_extra = progress.data.persistent.clone();
    let extra = level
        .player_extra
        .get_or_insert_with(|| Tag::Compound(Default::default()));
    if let Tag::Compound(map) = extra
        && let Some(data) = encoded_attachments
    {
        if data.is_empty() {
            map.remove(&ATTACHMENTS_KEY.into());
        } else {
            map.insert(ATTACHMENTS_KEY.into(), Tag::Compound(data));
        }
    }
    // The vehicle the player rides (`ServerPlayer.saveParentVehicle`), or
    // the one its file names that has not come back yet (kept in `saved`).
    level.root_vehicle = body.carry.saved_vehicle;
    if let Some(vehicle) = vehicle {
        level.root_vehicle = uuid_from_tag(vehicle.get("Attach"));
        let extra = level
            .player_extra
            .get_or_insert_with(|| Tag::Compound(Default::default()));
        put(extra, "RootVehicle", vehicle);
    }
    // The live body's fire, air, fall distance and motion
    // (Entity.saveWithoutId), or what the file had while the player has no
    // body yet.
    let saved_body = motion.map(SavedBody::of).or(body.carry.loaded_body);
    if let Some(saved_body) = saved_body {
        level.fall_distance = saved_body.fall_distance;
        level.motion = saved_body.velocity;
        // FoodData.addAdditionalSaveData: the exhaustion and the timer that
        // regenerates or starves the player go with the food level.
        level.food_exhaustion = saved_body.food_exhaustion;
        level.food_tick_timer = saved_body.food_tick_timer;
        let extra = level
            .player_extra
            .get_or_insert_with(|| sunrise_core::nbt::Tag::Compound(Default::default()));
        if let sunrise_core::nbt::Tag::Compound(map) = extra {
            let short = |v: i32| sunrise_core::nbt::Tag::Short(v.clamp(-32768, 32767) as i16);
            map.insert("Fire".into(), Tag::Short(saved_body.fire_ticks as i16));
            map.insert("Air".into(), short(saved_body.air));
            // Entity.saveWithoutId writes TicksFrozen only above 0, so a
            // count from the file the player thawed since does not come back.
            if saved_body.ticks_frozen > 0 {
                map.insert(
                    "TicksFrozen".into(),
                    sunrise_core::nbt::Tag::Int(saved_body.ticks_frozen),
                );
            } else {
                map.remove(&"TicksFrozen".into());
            }
            // The `Invulnerable` flag always, its `invulnerable_time` window
            // only while open, as the host's own save keeps them (#916).
            map.insert(
                "Invulnerable".into(),
                sunrise_core::nbt::Tag::Byte(i8::from(saved_body.invulnerable)),
            );
            if saved_body.invulnerable_time > 0 {
                map.insert(
                    "invulnerable_time".into(),
                    sunrise_core::nbt::Tag::Int(saved_body.invulnerable_time),
                );
            } else {
                map.remove(&"invulnerable_time".into());
            }
        }
    }
    // LivingEntity.addAdditionalSaveData: the live body's AttributeMap.pack,
    // or the list the file had while the player has no body yet.
    // A player between two bodies (a respawn, a change of level) saves what
    // the next one takes over.
    let attributes = motion
        .map(crate::motion::PlayerMotion::saved_attributes)
        .or_else(|| body.carry.carried_attributes.clone());
    if let Some(attributes) = attributes {
        let extra = level
            .player_extra
            .get_or_insert_with(|| sunrise_core::nbt::Tag::Compound(Default::default()));
        if let sunrise_core::nbt::Tag::Compound(map) = extra {
            map.insert("attributes".into(), attributes);
        }
    }
    level.recipe_book = progress.data.recipe_book.clone();
    level.ender_items = player.ender.to_vec();
    level.inventory.clear();
    level.inventory_components.clear();
    let mut put = |slot: u8, stack: &Option<ItemStack>| {
        if let Some(s) = stack {
            level
                .inventory
                .push((slot, s.item.to_string(), s.count, s.damage));
            if let Some(extra) = &s.extra {
                level.inventory_components.insert(slot, extra.clone());
            }
        }
    };
    for (i, s) in player.items.inventory.iter().enumerate() {
        put(i as u8, s);
    }
    put(103, &player.items.armor[0]);
    put(102, &player.items.armor[1]);
    put(101, &player.items.armor[2]);
    put(100, &player.items.armor[3]);
    put(150, player.items.offhand);
    for slot in [
        sunrise_items::equipment::BODY,
        sunrise_items::equipment::SADDLE,
    ] {
        if let Some(saved) = crate::save::saved_slot(slot) {
            put(saved, &player.items.equipment[slot]);
        }
    }
}

/// Put a guest's state in `level`'s player fields without dynamic registry lookups.
pub fn store(
    guest: &Guest,
    player: PlayerPartsRef<'_>,
    body: BodyPartsRef<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
    level: &mut Level,
    vehicle: Option<Tag>,
) {
    store_with_context(
        guest,
        player,
        body,
        progress,
        mode,
        level,
        vehicle,
        CodecContext::empty(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::{Joined, PlayerSender, TestRecord, ThreadSlab};
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    use sunrise_protocol::packets::configuration::ClientInformation;

    #[test]
    fn force_file_syncs_an_existing_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("world_clocks.dat_old");
        std::fs::write(&file, b"backup").unwrap();
        force_file(&file).unwrap();
        assert_eq!(
            force_file(&dir.path().join("missing.dat"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
    }

    #[cfg(unix)]
    #[test]
    fn force_file_syncs_a_read_only_file_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("world_clocks.dat_old");
        std::fs::write(&file, b"backup").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        force_file(&file).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    mod departure_order_tests {
        use super::*;
        use std::{
            sync::atomic::{AtomicBool, Ordering},
            time::Duration,
        };

        #[test]
        fn autosaves_closes_writer_before_joining() {
            let (send, receive) = mpsc::channel();
            let (_complete, done) = mpsc::channel();
            let closed = Arc::new(AtomicBool::new(false));
            let observed = closed.clone();
            let mut saves = Autosaves::default();
            saves.writer = Some(PlayerWriter {
                send,
                done,
                thread: std::thread::spawn(move || {
                    observed.store(
                        matches!(
                            receive.recv_timeout(Duration::from_secs(5)),
                            Err(mpsc::RecvTimeoutError::Disconnected)
                        ),
                        Ordering::Release,
                    );
                }),
            });
            drop(saves);
            assert!(closed.load(Ordering::Acquire));
        }
    }

    /// A guest with the record that holds its items.
    struct Held {
        guest: Guest,
        record: TestRecord,
    }

    impl std::ops::Deref for Held {
        type Target = Guest;

        fn deref(&self) -> &Guest {
            &self.guest
        }
    }

    impl std::ops::DerefMut for Held {
        fn deref_mut(&mut self) -> &mut Guest {
            &mut self.guest
        }
    }

    impl Held {
        fn save_to(&self, world: &Path) -> bool {
            save(
                &self.guest,
                self.record.view(),
                self.record.body_view(),
                self.record.progress_view(),
                self.record.mode_view(),
                world,
                &Default::default(),
            )
        }

        fn save_owner_to(&self, level: &mut Level, world: &Path) -> bool {
            save_owner(
                &self.guest,
                self.record.view(),
                self.record.body_view(),
                self.record.progress_view(),
                self.record.mode_view(),
                level,
                world,
                &Default::default(),
            )
        }

        fn enqueue_to(&self, saves: &mut Autosaves, world: &Path) {
            saves.enqueue(
                &self.guest,
                self.record.view(),
                self.record.body_view(),
                self.record.progress_view(),
                self.record.mode_view(),
                world,
                &Default::default(),
            );
        }

        fn store_in(&self, level: &mut Level, vehicle: Option<Tag>) {
            store(
                &self.guest,
                self.record.view(),
                self.record.body_view(),
                self.record.progress_view(),
                self.record.mode_view(),
                level,
                vehicle,
            );
        }

        fn load_from(&mut self, world: &Path) -> bool {
            let (player, mut body, mut progress, mode) = self.record.all();
            load(
                &mut self.guest,
                player,
                &mut body,
                &mut progress,
                mode,
                world,
            )
        }

        fn load_owner_from(&mut self, world: &Path, saved: Option<&Level>) -> bool {
            let (player, mut body, mut progress, mode) = self.record.all();
            load_owner(
                &mut self.guest,
                player,
                &mut body,
                &mut progress,
                mode,
                world,
                saved,
            )
        }

        fn apply_level(&mut self, level: &Level) {
            let (player, mut body, mut progress, mode) = self.record.all();
            apply(
                &mut self.guest,
                player,
                &mut body,
                &mut progress,
                mode,
                level,
            );
        }

        fn apply_loaded_level(&mut self, level: &Level) {
            let (player, mut body, mut progress, mode) = self.record.all();
            apply_loaded(
                &mut self.guest,
                player,
                &mut body,
                &mut progress,
                mode,
                level,
            );
        }
    }

    fn guest() -> Held {
        let (tx, _rx) = mpsc::channel();
        let guest = Guest::new(
            ThreadSlab::alloc(),
            Joined {
                conn: 2,
                uuid: 2,
                name: "Alex".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [0.0, 64.0, 0.0],
            8,
        );
        let mut record = TestRecord::new();
        record.body_parts().seed([0.0, 64.0, 0.0]);
        Held { guest, record }
    }

    /// The saved player record `tag`, read as a load from the player's file reads it.
    fn loaded(tag: Tag) -> Held {
        let mut g = guest();
        let mut level = Level::default();
        level.read_player(&tag);
        level.player_extra = Some(tag);
        g.apply_loaded_level(&level);
        g
    }

    /// `loaded`, with the seeds the load itself allocated.
    fn loaded_recorded(tag: Tag) -> (Held, Arc<sunrise_level::random_source::SeedReplay>) {
        let mut g = guest();
        let mut level = Level::default();
        level.read_player(&tag);
        level.player_extra = Some(tag);
        let ((), tape) =
            sunrise_level::random_source::record_seeds(|| g.apply_loaded_level(&level));
        (g, tape)
    }

    /// `EnchantmentHelper.getEnchantmentCost` for the three rows from `seed`, with no bookcases,
    /// worked out from vanilla's formula, not through the station code: what the table offers.
    fn vanilla_costs(seed: i32) -> [i32; 3] {
        let mut random = sunrise_core::random::LegacyRandom::new(i64::from(seed));
        std::array::from_fn(|slot| {
            use sunrise_core::random::RandomSource as _;
            let selected =
                random.next_int_bound(8).unwrap() + 1 + random.next_int_bound(1).unwrap();
            let cost = match slot {
                0 => (selected / 3).max(1),
                1 => selected * 2 / 3 + 1,
                _ => selected,
            };
            if cost < slot as i32 + 1 { 0 } else { cost }
        })
    }

    /// #6705: `Player.readAdditionalSaveData` draws a missing or zero `XpSeed` from the player's
    /// own random as the data loads, before anything reads the loaded player, and keeps a saved
    /// one; the table then offers what that seed gives. The first body continues the stream the
    /// draw came from. An import is no load: it draws nothing.
    #[test]
    fn a_loaded_player_draws_a_missing_enchanting_seed_from_its_own_random() {
        use sunrise_core::random::RandomSource as _;
        let pos = || {
            Tag::List(vec![
                Tag::Double(0.5f64.to_bits()),
                Tag::Double(64.0f64.to_bits()),
                Tag::Double(0.5f64.to_bits()),
            ])
        };
        for saved in [
            Tag::compound([("Pos", pos()), ("XpSeed", Tag::Int(0))]),
            Tag::compound([("Pos", pos()), ("XpLevel", Tag::Int(3))]),
        ] {
            let (mut g, tape) = loaded_recorded(saved);
            let mut stream = sunrise_level::random_source::replay_seeds(
                Arc::clone(&tape),
                sunrise_level::random_source::fresh_entity_random,
            );
            assert!(tape.complete(), "the load took exactly one fresh seed");
            assert_eq!(
                g.record.data.xp_seed,
                stream.next_int(),
                "drawn as the data loads"
            );
            let mut handed = g
                .record
                .carry
                .loaded_random
                .take()
                .expect("the first body's stream");
            assert_eq!(
                handed.next_int(),
                stream.next_int(),
                "the stream moved on by one"
            );
        }
        let kept = loaded(Tag::compound([
            ("Pos", pos()),
            ("XpSeed", Tag::Int(-123_456_789)),
        ]));
        assert_eq!(kept.record.data.xp_seed, -123_456_789);
        assert!(
            kept.record.carry.loaded_random.is_none(),
            "a saved seed draws nothing"
        );

        // The table's three rows are vanilla's for the loaded seed.
        let (e, items) = (
            crate::enchant::tests::sample(),
            crate::enchant::tests::sample_items(),
        );
        let sword = crate::items::ItemStack::new("minecraft:diamond_sword", 1);
        let drawn = loaded(Tag::compound([("Pos", pos())])).record.data.xp_seed;
        for seed in [kept.record.data.xp_seed, drawn] {
            let offers = crate::stations::enchant_offers(&e, &items, seed, 0, Some(&sword));
            assert_eq!(offers.costs, vanilla_costs(seed), "seed {seed}");
        }

        // A level without a player record (a new world's owner) is applied but loads nothing.
        let mut fresh = guest();
        fresh.apply_loaded_level(&Level::default());
        assert_eq!(
            (
                fresh.record.data.xp_seed,
                fresh.record.carry.loaded_random.is_none()
            ),
            (0, true)
        );

        // An import (an inventory or experience restore) applies a record but loads nothing.
        let mut imported = guest();
        let mut level = Level::default();
        level.read_player(&Tag::compound([("XpSeed", Tag::Int(0))]));
        imported.apply_level(&level);
        assert_eq!(
            (
                imported.record.data.xp_seed,
                imported.record.carry.loaded_random.is_none()
            ),
            (0, true)
        );
    }

    /// #9965: the owner's warden warning level and cooldown reach the file on
    /// a save, instead of the ones the file was loaded with.
    #[test]
    fn a_stored_warden_tracker_replaces_the_loaded_one() {
        let mut g = guest();
        g.record.data.persistent = Some(Tag::compound(vec![
            (
                "warden_spawn_tracker",
                Tag::compound(vec![
                    ("warning_level", Tag::Int(2)),
                    ("cooldown_ticks", Tag::Int(77)),
                    ("ticks_since_last_warning", Tag::Int(5)),
                ]),
            ),
            ("unrelated_key", Tag::Int(9)),
        ]));
        let tracker = crate::sculk::WardenSpawnTracker {
            ticks_since_last_warning: 0,
            warning_level: 3,
            cooldown_ticks: 200,
        };
        with_warden(&mut g.record.data, Some(tracker.to_nbt()));
        let (tag, _) = round_trip(&g);
        let mut back = guest();
        let mut level = Level::default();
        level.read_player(&tag);
        level.player_extra = Some(tag);
        back.apply_level(&level);
        let saved = back.record.data.persistent.as_ref().unwrap();
        let read =
            crate::sculk::WardenSpawnTracker::from_nbt(saved.get("warden_spawn_tracker").unwrap());
        assert_eq!((read.warning_level, read.cooldown_ticks), (3, 200));
        assert_eq!(read.ticks_since_last_warning, 0);
        assert!(matches!(saved.get("unrelated_key"), Some(Tag::Int(9))));
    }

    #[test]
    fn a_new_player_faces_the_world_spawn_angle() {
        let mut g = guest();
        face_world_spawn(&g.guest, &mut g.record.body_parts(), false, [90.0, -15.0]);
        let body = g.record.body_view();
        assert_eq!(
            (body.yaw, body.pitch, body.presence.head_yaw),
            (90.0, -15.0, 90.0)
        );
    }

    #[test]
    fn a_saved_rotation_beats_the_world_spawn_angle() {
        let mut g = guest();
        let level = Level {
            rotation: [-135.0, 30.0],
            ..Level::default()
        };
        g.apply_level(&level);
        face_world_spawn(&g.guest, &mut g.record.body_parts(), true, [90.0, -15.0]);
        let body = g.record.body_view();
        assert_eq!(
            (body.yaw, body.pitch, body.presence.head_yaw),
            (-135.0, 30.0, -135.0)
        );
    }

    #[test]
    fn body_and_saddle_survive_a_save_in_vanillas_equipment_compound() {
        let dir = world("body-saddle");
        let mut g = holding(7, "minecraft:diamond", 1);
        let mut saddle = ItemStack::new("minecraft:saddle", 1);
        saddle.damage = 3;
        g.record.equipment.set(
            sunrise_items::equipment::BODY,
            Some(ItemStack::new("minecraft:leather_horse_armor", 1)),
        );
        g.record
            .equipment
            .set(sunrise_items::equipment::SADDLE, Some(saddle));
        g.record.armor[0] = Some(ItemStack::new("minecraft:iron_helmet", 1));
        g.save_to(&dir);
        let tag = read_dat(&path(&dir, 7)).unwrap();
        let equipment = tag.get("equipment").unwrap();
        for key in ["body", "saddle", "head"] {
            assert!(equipment.get(key).is_some(), "{key} is in equipment");
        }
        assert!(tag.get("Inventory").is_some());
        let mut loaded = guest();
        loaded.uuid = 7;
        assert!(loaded.load_from(&dir));
        assert_eq!(loaded.record.equipment, g.record.equipment);
        assert_eq!(loaded.record.armor, g.record.armor);
        // A vanilla file with only a saddle keeps it and has no body.
        let mut level = Level::default();
        level.read_player(&Tag::compound([(
            "equipment",
            Tag::compound([(
                "saddle",
                crate::save::item_to_nbt(
                    &ItemStack::new("minecraft:saddle", 1),
                    &Default::default(),
                ),
            )]),
        )]));
        let mut vanilla = guest();
        vanilla.apply_level(&level);
        assert_eq!(
            vanilla.record.equipment[sunrise_items::equipment::BODY],
            None
        );
        assert_eq!(
            vanilla.record.equipment[sunrise_items::equipment::SADDLE]
                .as_ref()
                .map(|s| &*s.item),
            Some("minecraft:saddle")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn holding(uuid: u128, item: &str, count: u32) -> Held {
        let mut g = guest();
        g.uuid = uuid;
        g.record.body_parts().seed([10.5, 70.0, -3.5]);
        g.record.inventory[0] = Some(ItemStack {
            item: Arc::from(item),
            count,
            damage: 0,
            extra: None,
        });
        g
    }

    fn world(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sunrise-owner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn autosaves_keep_snapshots_and_order_before_logout() {
        let dir = world("async-batch");
        let mut saves = Autosaves::default();
        for uuid in 1..=150 {
            let mut g = holding(uuid, "minecraft:diamond", 5);
            g.enqueue_to(&mut saves, &dir);
            // Subsequent live changes cannot alter the queued snapshot.
            g.record.inventory[0] = None;
        }
        let completed = saves.completed(true);
        assert!(saves.writes_finished().unwrap());
        assert!(completed.iter().map(|p| p.uuid).eq(1..=150));
        for uuid in 1..=150 {
            let mut loaded = guest();
            loaded.uuid = uuid;
            assert!(loaded.load_from(&dir));
            assert_eq!(first_item(&loaded), Some(("minecraft:diamond", 5)));
        }
        holding(1, "minecraft:gold_ingot", 7).enqueue_to(&mut saves, &dir);
        holding(1, "minecraft:emerald", 9).enqueue_to(&mut saves, &dir);
        assert_eq!(saves.completed(true).len(), 2);
        assert!(saves.writes_finished().unwrap());
        let mut loaded = guest();
        loaded.uuid = 1;
        assert!(loaded.load_from(&dir));
        assert_eq!(first_item(&loaded), Some(("minecraft:emerald", 9)));
        // The barrier protects the synchronous, newer logout snapshot.
        for uuid in 1..=150 {
            holding(uuid, "minecraft:diamond", 5).enqueue_to(&mut saves, &dir);
        }
        assert_eq!(saves.completed(true).len(), 150);
        assert!(holding(1, "minecraft:iron_ingot", 11).save_to(&dir));
        drop(saves);
        assert!(loaded.load_from(&dir));
        assert_eq!(first_item(&loaded), Some(("minecraft:iron_ingot", 11)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn autosave_failures_recover_and_drop_drains_writes() {
        let dir = world("async-error");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("players"), b"not a directory").unwrap();
        let mut saves = Autosaves::default();
        holding(1, "minecraft:diamond", 5).enqueue_to(&mut saves, &dir);
        assert!(saves.completed(true).is_empty());
        assert!(saves.writes_finished().is_err());
        assert!(saves.completed(false).is_empty());
        assert!(saves.writes_finished().unwrap());
        drop(saves);
        std::fs::remove_file(dir.join("players")).unwrap();
        let mut saves = Autosaves::default();
        holding(1, "minecraft:diamond", 5).enqueue_to(&mut saves, &dir);
        for uuid in 2..=150 {
            holding(uuid, "minecraft:diamond", 5).enqueue_to(&mut saves, &dir);
        }
        drop(saves);
        for uuid in 1..=150 {
            let mut g = guest();
            g.uuid = uuid;
            assert!(g.load_from(&dir));
            assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
        }
        let mut loaded = guest();
        loaded.uuid = 1;
        assert!(loaded.load_from(&dir));
        assert_eq!(first_item(&loaded), Some(("minecraft:diamond", 5)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mixed_autosaves_keep_successes_and_match_logout_files() {
        let bad = world("mixed-bad");
        let good = world("mixed-good");
        let reference = world("mixed-reference");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("players"), b"not a directory").unwrap();
        let mut saves = Autosaves::default();
        let g = holding(2, "minecraft:emerald", 9);
        holding(1, "minecraft:diamond", 5).enqueue_to(&mut saves, &bad);
        g.enqueue_to(&mut saves, &good);
        holding(3, "minecraft:diamond", 5).enqueue_to(&mut saves, &bad);
        let saved = saves.completed(true);
        assert_eq!(saved.iter().map(|p| p.uuid).collect::<Vec<_>>(), vec![2]);
        assert!(saves.writes_finished().is_err());
        assert!(saves.writes_finished().unwrap());
        g.save_to(&reference);
        assert_eq!(
            read_dat(&path(&good, 2)).unwrap(),
            read_dat(&path(&reference, 2)).unwrap()
        );
        std::fs::remove_file(bad.join("players")).unwrap();
        g.enqueue_to(&mut saves, &bad);
        assert_eq!(saves.completed(true).len(), 1);
        assert!(saves.writes_finished().unwrap());
        for dir in [bad, good, reference] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_disconnected_writer_is_restarted() {
        let dir = world("restart");
        let (send, receive) = std::sync::mpsc::channel();
        drop(receive);
        let (complete, done) = std::sync::mpsc::channel();
        drop(complete);
        let mut saves = Autosaves::default();
        saves.writer = Some(PlayerWriter {
            send,
            done,
            thread: std::thread::spawn(|| {}),
        });
        saves.pending = 1;
        holding(1, "minecraft:diamond", 5).enqueue_to(&mut saves, &dir);
        assert_eq!(saves.completed(true).len(), 1);
        assert!(saves.writes_finished().is_err());
        holding(2, "minecraft:emerald", 9).enqueue_to(&mut saves, &dir);
        assert!(saves.writer.is_some());
        assert_eq!(saves.completed(true).len(), 1);
        assert!(saves.writes_finished().unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn first_item(g: &Held) -> Option<(&str, u32)> {
        g.record.inventory[0].as_ref().map(|s| (&*s.item, s.count))
    }

    #[test]
    fn the_owner_loads_the_file_level_dat_names_over_an_older_own_file() {
        // #5351: a newer build saved the owner to both files, then 0.2.93 saved
        // it again to the file level.dat names alone. The owner's own file is
        // older; vanilla's loadPlayerData reads the named one for the owner.
        let owner = sunrise_protocol::crypto::offline_uuid("Player46606");
        let dir = world("named");
        holding(owner, "minecraft:diamond", 5).save_to(&dir);
        let mut level = Level::default();
        holding(owner, "minecraft:gold_ingot", 7).store_in(&mut level, None);
        level.write(&dir, &Default::default()).unwrap();
        let named = ints_uuid(level.player_uuid.unwrap());
        assert_ne!(
            named, owner,
            "level.dat names offline `Player`, not the owner"
        );
        let saved = Level::read(&dir).unwrap();
        let mut g = guest();
        g.uuid = owner;
        assert!(g.load_owner_from(&dir, Some(&saved)));
        assert_eq!(first_item(&g), Some(("minecraft:gold_ingot", 7)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_owner_loads_its_own_file_when_the_named_one_is_missing() {
        let owner = sunrise_protocol::crypto::offline_uuid("Player46606");
        let dir = world("own");
        let mut level = Level::default();
        level.write_without_player(&dir).unwrap();
        holding(owner, "minecraft:diamond", 5).save_to(&dir);
        let saved = Level::read(&dir).unwrap();
        let mut g = guest();
        g.uuid = owner;
        assert!(g.load_owner_from(&dir, Some(&saved)));
        assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn player_attachments_survive_playerdata_and_respawn() {
        use sunrise_mod_runtime::attachments::{AttachmentCodec, AttachmentError, AttachmentType};
        let keep = AttachmentType {
            namespace: "test",
            name: "keep",
            default: || 0,
            codec: Some(AttachmentCodec {
                encode: |n: &i32, _| Ok(Some([("count".into(), Tag::Int(*n))].into())),
                decode: |c, _| match c.get_str("count") {
                    Some(Tag::Int(n)) => Ok(*n),
                    _ => Err(AttachmentError::Decode),
                },
            }),
            copy_on_death: true,
            sync_codec: None,
        };
        let dir = world("attachments");
        let mut original = guest();
        keep.set(
            &mut original.record.attachments,
            sunrise_mod_runtime::attachments::Holder::Level,
            31,
        )
        .unwrap();
        original.save_to(&dir);
        let mut loaded = guest();
        loaded.uuid = original.uuid;
        let index = std::sync::Arc::new(std::sync::Mutex::new(
            sunrise_mod_runtime::attachments::index::AttachmentIndex::default(),
        ));
        let uuid = loaded.uuid;
        let binding = loaded.record.attachments.bind_index(&index, uuid);
        assert!(loaded.load_from(&dir));
        let copy = loaded.record.attachments.copy_on_death(
            CodecContext::empty(),
            |_, _| None,
            |_, _, _, _| {},
        );
        loaded.record.attachments.replace_contents(copy);
        assert_eq!(
            keep.get(
                &mut loaded.record.attachments,
                sunrise_mod_runtime::attachments::Holder::Level
            ),
            Ok(31)
        );
        let rows = index
            .lock()
            .unwrap()
            .snapshot(&("test".into(), "keep".into()));
        assert_eq!(rows[0].entry.read(&keep), Ok(&31));
        assert!(binding.unregister(), "load and respawn preserve authority");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unreadable_deep_guest_save_falls_back_and_is_backed_up() {
        let dir = world("deep-guest");
        let uuid = sunrise_protocol::crypto::offline_uuid("DeepGuest");
        let good = holding(uuid, "minecraft:diamond", 5);
        assert!(good.save_to(&dir));
        let mut deep = holding(uuid, "minecraft:gold_ingot", 7);
        deep.record.data.persistent = Some(Tag::compound([(
            "deep",
            (0..600).fold(Tag::Int(0), |n, _| Tag::List(vec![n])),
        )]));
        assert!(deep.save_to(&dir));
        let mut loaded = guest();
        loaded.uuid = uuid;
        assert!(loaded.load_from(&dir));
        assert_eq!(first_item(&loaded), Some(("minecraft:diamond", 5)));
        assert!(loaded.save_to(&dir));
        let prefix = format!("{}_corrupted_", uuid_string(uuid));
        let backups = std::fs::read_dir(directory_path(&dir))
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                let name = name.to_string_lossy();
                name.starts_with(&prefix) && name.ends_with(".dat")
            })
            .count();
        assert_eq!(backups, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_save_cut_off_between_its_renames_loads_the_dat_old() {
        // PlayerDataStorage.load: a file `write_dat` moved to `.dat_old` and
        // did not replace (the game stopped between the two renames) is read
        // instead, for the owner's named file and for anyone's own file.
        let owner = sunrise_protocol::crypto::offline_uuid("Player46606");
        let dir = world("dat-old");
        let mut level = Level::default();
        for (item, count) in [("minecraft:diamond", 5), ("minecraft:gold_ingot", 7)] {
            holding(owner, item, count).store_in(&mut level, None);
            level.write(&dir, &Default::default()).unwrap();
            holding(owner, item, count).save_to(&dir);
        }
        let named = path(&dir, ints_uuid(level.player_uuid.unwrap()));
        for file in [&named, &path(&dir, owner)] {
            std::fs::remove_file(file).unwrap();
            assert!(file.with_extension("dat_old").is_file());
        }
        let saved = Level::read(&dir).unwrap();
        assert!(saved.singleplayer_file, "the named file's .dat_old counts");
        let mut g = guest();
        g.uuid = owner;
        assert!(g.load_owner_from(&dir, Some(&saved)));
        assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
        let mut g = guest();
        g.uuid = owner;
        assert!(g.load_from(&dir), "a guest's own file falls back too");
        assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_owner_leaving_saves_the_file_it_loads() {
        // The last autosave wrote both files with a diamond; the owner leaves
        // with gold and the game stops before the world's own save. The file
        // the owner loads holds the gold, as its own file does.
        let owner = sunrise_protocol::crypto::offline_uuid("Player46606");
        let dir = world("leave");
        let mut level = Level {
            player_uuid: Some(uuid_ints(owner)),
            ..Level::default()
        };
        holding(owner, "minecraft:diamond", 5).store_in(&mut level, None);
        level.write(&dir, &Default::default()).unwrap();
        holding(owner, "minecraft:diamond", 5).save_to(&dir);
        holding(owner, "minecraft:gold_ingot", 7).save_owner_to(&mut level, &dir);
        let saved = Level::read(&dir).unwrap();
        let mut g = guest();
        g.uuid = owner;
        assert!(g.load_owner_from(&dir, Some(&saved)));
        assert_eq!(first_item(&g), Some(("minecraft:gold_ingot", 7)));
        let mut g = guest();
        g.uuid = owner;
        assert!(g.load_from(&dir));
        assert_eq!(first_item(&g), Some(("minecraft:gold_ingot", 7)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opening_under_the_account_moves_an_offline_owners_files() {
        // A world older builds made names its player by the offline UUID: level.dat's
        // `singleplayer_uuid` and `players/data/<offline>.dat`. The first open under
        // the account moves the file, its `UUID` and level.dat's name.
        let old = sunrise_protocol::crypto::offline_uuid("Player46606");
        let new = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
        let dir = world("migrate");
        let mut level = Level {
            player_uuid: Some(uuid_ints(old)),
            ..Level::default()
        };
        holding(old, "minecraft:diamond", 5).store_in(&mut level, None);
        level.write(&dir, &Default::default()).unwrap();

        let mut read = Level::read(&dir).unwrap();
        assert!(migrate_owner(
            &dir,
            &mut read,
            old,
            new,
            &Default::default()
        ));
        let moved = read_dat(&path(&dir, new)).expect("the account's player file");
        assert_eq!(
            uuid_from_tag(moved.get("UUID")),
            Some(uuid_ints(new)),
            "the file is named after its UUID"
        );
        assert!(!path(&dir, old).exists(), "the offline file is gone");
        assert!(
            path(&dir, old).with_extension("dat_offline").exists(),
            "the offline file is kept as a backup"
        );
        let named = read_dat(&dir.join("level.dat")).unwrap();
        assert_eq!(
            uuid_from_tag(named.get("Data").and_then(|d| d.get("singleplayer_uuid"))),
            Some(uuid_ints(new))
        );
        // The owner finds the data as its own; the world opening's copy has it too.
        let saved = Level::read(&dir).unwrap();
        assert!(saved.singleplayer_file);
        let mut g = guest();
        g.uuid = new;
        assert!(g.load_owner_from(&dir, Some(&saved)));
        assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_migration_keeps_the_newer_of_the_two_player_files() {
        // The account already played this world (its own file is newer than the
        // offline one level.dat still names): the newer file is the player's data.
        let old = sunrise_protocol::crypto::offline_uuid("Player46606");
        let new = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
        let dir = world("migrate-newer");
        let mut level = Level {
            player_uuid: Some(uuid_ints(old)),
            ..Level::default()
        };
        holding(old, "minecraft:diamond", 5).store_in(&mut level, None);
        level.write(&dir, &Default::default()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        holding(new, "minecraft:emerald", 9).save_to(&dir);

        let mut read = Level::read(&dir).unwrap();
        assert!(migrate_owner(
            &dir,
            &mut read,
            old,
            new,
            &Default::default()
        ));
        let moved = read_dat(&path(&dir, new)).unwrap();
        assert_eq!(uuid_from_tag(moved.get("UUID")), Some(uuid_ints(new)));
        assert!(!path(&dir, old).exists());
        let mut g = guest();
        g.uuid = new;
        assert!(g.load_owner_from(&dir, Some(&read)));
        assert_eq!(first_item(&g), Some(("minecraft:emerald", 9)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_world_without_an_owner_still_moves_the_offline_file() {
        // A server world or a Realms download has no `singleplayer_uuid`; its owner's
        // player file is still named by the offline UUID and is the owner's.
        let old = sunrise_protocol::crypto::offline_uuid("Player46606");
        let new = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
        let dir = world("migrate-ownerless");
        let mut level = Level {
            player_uuid: Some(uuid_ints(old)),
            ..Level::default()
        };
        holding(old, "minecraft:diamond", 5).store_in(&mut level, None);
        level.write(&dir, &Default::default()).unwrap();
        let mut root = read_dat(&dir.join("level.dat")).unwrap();
        if let Tag::Compound(root) = &mut root
            && let Some(Tag::Compound(data)) = root.get_str_mut("Data")
        {
            data.remove(&"singleplayer_uuid".into());
        }
        write_dat(&dir.join("level.dat"), root).unwrap();

        let mut read = Level::read(&dir).unwrap();
        assert_eq!(read.player_uuid, None);
        assert!(migrate_owner(
            &dir,
            &mut read,
            old,
            new,
            &Default::default()
        ));
        assert!(path(&dir, new).is_file());
        assert!(!path(&dir, old).exists());
        assert_eq!(read.player_uuid, Some(uuid_ints(new)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_migration_leaves_another_accounts_world_alone() {
        let other = sunrise_protocol::crypto::offline_uuid("Player46606");
        let old = sunrise_protocol::crypto::offline_uuid("Alex");
        let new = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
        let dir = world("migrate-foreign");
        let mut level = Level {
            player_uuid: Some(uuid_ints(other)),
            ..Level::default()
        };
        holding(other, "minecraft:diamond", 5).store_in(&mut level, None);
        level.write(&dir, &Default::default()).unwrap();
        let before = read_dat(&dir.join("level.dat")).unwrap();

        let mut read = Level::read(&dir).unwrap();
        assert!(!migrate_owner(
            &dir,
            &mut read,
            old,
            new,
            &Default::default()
        ));
        assert_eq!(read_dat(&dir.join("level.dat")).unwrap(), before);
        assert!(!path(&dir, new).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_burn_and_fall_come_back() {
        // A player saved burning in mid-fall (#1323, #1327): Entity.saveWithoutId's
        // Fire, Air and fall_distance, read back for the next body.
        let mut g = guest();
        g.record.carry.loaded_body = Some(SavedBody {
            fire_ticks: 96,
            air: 250,
            fall_distance: 9.5,
            velocity: [0.0; 3],
            food_exhaustion: 0.0,
            food_tick_timer: 0,
            ticks_frozen: 0,
            invulnerable: false,
            invulnerable_time: 0,
        });
        let mut level = Level::default();
        g.store_in(&mut level, None);
        let tag = level.player_tag(&Default::default());
        let mut read = Level::default();
        read.read_player(&tag);
        read.player_extra = Some(tag);
        let mut back = guest();
        back.apply_level(&read);
        assert_eq!(back.record.carry.loaded_body, g.record.carry.loaded_body);
    }

    /// #916, coderabbit: a guest's `Invulnerable` flag and its window ride
    /// the file as the host's own do — saved with the body, read back for
    /// the next one; a window closed since goes.
    #[test]
    fn a_saved_flag_and_window_come_back() {
        let mut g = guest();
        g.record.carry.loaded_body = Some(SavedBody {
            fire_ticks: -20,
            air: 300,
            fall_distance: 0.0,
            velocity: [0.0; 3],
            food_exhaustion: 0.0,
            food_tick_timer: 0,
            ticks_frozen: 0,
            invulnerable: true,
            invulnerable_time: 41,
        });
        let (tag, back) = round_trip(&g);
        assert_eq!(tag.get("Invulnerable"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("invulnerable_time"), Some(&Tag::Int(41)));
        assert_eq!(back.record.carry.loaded_body, g.record.carry.loaded_body);
        // Closed since the file was written: the window's key goes, the
        // flag stays.
        let mut g = back;
        g.record
            .carry
            .loaded_body
            .as_mut()
            .unwrap()
            .invulnerable_time = 0;
        let (tag, back) = round_trip(&g);
        assert_eq!(tag.get("invulnerable_time"), None);
        assert_eq!(tag.get("Invulnerable"), Some(&Tag::Byte(1)));
        assert_eq!(back.record.carry.loaded_body, g.record.carry.loaded_body);
    }

    /// Store, write, read and apply a guest's file, as a server does between a
    /// leave and the next join.
    fn round_trip(g: &Held) -> (Tag, Held) {
        let mut level = Level::default();
        g.store_in(&mut level, None);
        let tag = level.player_tag(&Default::default());
        let mut read = Level::default();
        read.read_player(&tag);
        read.player_extra = Some(tag.clone());
        let mut back = guest();
        back.apply_level(&read);
        (tag, back)
    }

    /// #11193: a player who saved while gliding comes back gliding, as
    /// LivingEntity.addAdditionalSaveData's FallFlying and the flag
    /// readAdditionalSaveData sets from it have it.
    #[test]
    fn a_saved_glide_comes_back() {
        let mut g = guest();
        g.record.body_parts().body.set_fall_flying(true);
        let (tag, back) = round_trip(&g);
        assert_eq!(tag.get("FallFlying"), Some(&Tag::Byte(1)));
        assert!(back.record.body_view().body.fall_flying());
        let (tag, back) = round_trip(&guest());
        assert_eq!(tag.get("FallFlying"), Some(&Tag::Byte(0)));
        assert!(!back.record.body_view().body.fall_flying());
    }

    /// `getBooleanOr` takes any numeric tag: an int `FallFlying` from
    /// another writer still starts the glide.
    #[test]
    fn a_numeric_fall_flying_reads_as_a_glide() {
        let mut level = Level::default();
        guest().store_in(&mut level, None);
        let mut tag = level.player_tag(&Default::default());
        put(&mut tag, "FallFlying", Tag::Int(1));
        let mut read = Level::default();
        read.read_player(&tag);
        assert!(read.fall_flying);
    }

    #[test]
    fn a_saved_motion_comes_back() {
        // Entity.saveWithoutId writes Motion, the delta movement, as it is;
        // Entity.load reads each component back, as 0 when it is over 10.
        let mut g = guest();
        g.record.carry.loaded_body = Some(SavedBody {
            fire_ticks: -20,
            air: 300,
            fall_distance: 0.0,
            velocity: [0.25, -0.0784, 12.5],
            food_exhaustion: 0.0,
            food_tick_timer: 0,
            ticks_frozen: 0,
            invulnerable: false,
            invulnerable_time: 0,
        });
        let (tag, back) = round_trip(&g);
        let mut read = Level::default();
        read.read_player(&tag);
        assert_eq!(read.motion, [0.25, -0.0784, 12.5]);
        assert_eq!(
            back.record.carry.loaded_body.expect("a body").velocity,
            [0.25, -0.0784, 0.0]
        );
    }

    /// `Entity.load` reads a player's `Fire` with `getShortOr` too: an int
    /// 40000 in the player file is -25536, not half an hour of burning.
    #[test]
    fn a_players_saved_fire_defaults_to_zero_and_is_narrowed_to_a_short() {
        for (saved, expected) in [
            (None, 0),
            (Some(Tag::Int(40000)), -25536),
            (Some(Tag::Short(60)), 60),
        ] {
            let level = Level {
                player_extra: saved.map(|fire| Tag::compound([("Fire", fire)])),
                ..Level::default()
            };
            let mut g = guest();
            g.apply_level(&level);
            assert_eq!(
                g.record.carry.loaded_body.expect("a body").fire_ticks,
                expected
            );
        }
    }

    #[test]
    fn a_saved_exhaustion_and_food_timer_come_back() {
        // FoodData.addAdditionalSaveData writes foodExhaustionLevel (a float)
        // and foodTickTimer (an int) with the food level and saturation.
        let mut g = guest();
        g.record.carry.loaded_body = Some(SavedBody {
            fire_ticks: -20,
            air: 300,
            fall_distance: 0.0,
            velocity: [0.0; 3],
            food_exhaustion: 2.75,
            food_tick_timer: 37,
            ticks_frozen: 0,
            invulnerable: false,
            invulnerable_time: 0,
        });
        let (tag, back) = round_trip(&g);
        assert_eq!(
            tag.get("foodExhaustionLevel"),
            Some(&Tag::Float(2.75f32.to_bits()))
        );
        assert_eq!(tag.get("foodTickTimer"), Some(&Tag::Int(37)));
        let body = back.record.carry.loaded_body.expect("a body");
        assert_eq!((body.food_exhaustion, body.food_tick_timer), (2.75, 37));
    }

    fn modes(g: &Held) -> (i32, Option<i32>) {
        let mode = g.record.mode_view();
        (mode.game_mode(), mode.previous_mode.map(GameMode::id))
    }

    #[test]
    fn player_fire_vanilla_guest_save_round_trips_the_low_short() {
        let mut player = guest();
        player.apply_level(&Level::default());
        for (ticks, expected) in [
            (32_768, -32_768_i16),
            (-32_769, 32_767),
            (160, 160),
            (0, 0),
            (-20, -20),
            (32_767, 32_767),
            (-32_768, -32_768),
            (i32::MAX, -1),
            (i32::MIN, 0),
        ] {
            player.record.carry.loaded_body.as_mut().unwrap().fire_ticks = ticks;
            let (saved, loaded) = round_trip(&player);
            assert_eq!(saved.get("Fire"), Some(&Tag::Short(expected)), "{ticks}");
            let bytes = sunrise_core::nbt::write_named(
                &sunrise_core::nbt::NamedTag {
                    name: "".into(),
                    tag: saved,
                },
                sunrise_core::nbt::Limits::saved(),
            )
            .unwrap();
            let [hi, lo] = expected.to_be_bytes();
            let field = [2, 0, 4, b'F', b'i', b'r', b'e', hi, lo];
            assert!(
                bytes.windows(field.len()).any(|part| part == field),
                "{ticks}"
            );
            assert_eq!(
                loaded.record.carry.loaded_body.unwrap().fire_ticks,
                i32::from(expected),
                "{ticks}"
            );
        }
    }

    #[test]
    fn the_previous_game_mode_is_kept_and_saved() {
        // ServerPlayerGameMode.changeGameModeForPlayer: the mode left becomes
        // the previous one, and the mode in use changes nothing.
        // ServerPlayer.addAdditionalSaveData writes previousPlayerGameType (an
        // int) only when there is one.
        let mut g = guest();
        assert_eq!(g.record.previous_mode, None);
        let (tag, _) = round_trip(&g);
        assert_eq!(tag.get("previousPlayerGameType"), None);
        g.record.mode_parts().change_game_mode(GameMode::Creative);
        assert_eq!(modes(&g), (1, Some(0)));
        g.record.mode_parts().change_game_mode(GameMode::Creative);
        assert_eq!(modes(&g), (1, Some(0)));
        g.record.mode_parts().change_game_mode(GameMode::Spectator);
        assert_eq!(modes(&g), (3, Some(1)));
        let (tag, back) = round_trip(&g);
        assert_eq!(tag.get("previousPlayerGameType"), Some(&Tag::Int(1)));
        assert_eq!(modes(&back), (3, Some(1)));
    }

    #[test]
    fn a_saved_freeze_comes_back_and_a_thaw_clears_it() {
        // Entity.saveWithoutId writes TicksFrozen (an int) only when it is
        // above 0; Entity.load reads it with 0 for a missing key.
        let frozen = |ticks| SavedBody {
            fire_ticks: -20,
            air: 300,
            fall_distance: 0.0,
            velocity: [0.0; 3],
            food_exhaustion: 0.0,
            food_tick_timer: 0,
            ticks_frozen: ticks,
            invulnerable: false,
            invulnerable_time: 0,
        };
        let mut g = guest();
        g.record.carry.loaded_body = Some(frozen(120));
        let (tag, back) = round_trip(&g);
        assert_eq!(tag.get("TicksFrozen"), Some(&Tag::Int(120)));
        assert_eq!(
            back.record.carry.loaded_body.expect("a body").ticks_frozen,
            120
        );
        // Thawed since: the file the guest came from still says 120, and the
        // key goes.
        let mut g = back;
        g.record.carry.loaded_body = Some(frozen(0));
        let (tag, back) = round_trip(&g);
        assert_eq!(tag.get("TicksFrozen"), None);
        assert_eq!(
            back.record.carry.loaded_body.expect("a body").ticks_frozen,
            0
        );
    }

    #[test]
    fn post_effects_are_saved_with_the_player() {
        // ServerPlayer.addAdditionalSaveData's `post_effects`, in order; none
        // is an empty list, and a cleared list does not come back from an
        // older file's copy.
        let mut g = guest();
        g.record.data.post_effects = vec!["minecraft:invert".into(), "pack:glow".into()];
        let mut level = Level::default();
        g.store_in(&mut level, None);
        let tag = level.player_tag(&Default::default());
        let mut read = Level::default();
        read.read_player(&tag);
        read.player_extra = Some(tag);
        let mut back = guest();
        back.apply_level(&read);
        assert_eq!(back.record.data.post_effects, g.record.data.post_effects);
        // The cleared list is written over the loaded file.
        g.record.data.post_effects.clear();
        g.store_in(&mut read, None);
        let tag = read.player_tag(&Default::default());
        assert!(matches!(
            tag.get("post_effects"),
            Some(sunrise_core::nbt::Tag::List(l)) if l.is_empty()
        ));
    }

    /// The resources the prepared game data holds, for a body to breathe with.
    fn resources() -> Option<(crate::assets::Assets, crate::motion::MotionResources)> {
        let root = std::env::var_os("SUNRISE_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/sunrise-client")
                    .join(sunrise_core::VANILLA_VERSION)
            });
        if !root.join("movement-properties.nbt").exists() {
            return None;
        }
        let assets = crate::assets::Assets::load(&root).ok()?;
        let resources = crate::motion::MotionResources::load(&root, &assets).ok()?;
        Some((assets, resources))
    }

    /// A body at scale 0.1 with a permanent +0.4 on its step height, such as
    /// a command or a datapack gives.
    fn small_body(resources: &crate::motion::MotionResources) -> crate::motion::PlayerMotion {
        use sunrise_world::attributes::{Modifier, Operation};
        let mut m = crate::motion::PlayerMotion::new(resources, sunrise_core::geometry::Vec3::ZERO);
        let key = m.attributes.key("minecraft:scale").unwrap();
        let handle = m.attributes.get_instance(Some(key)).unwrap().unwrap();
        m.attributes
            .edit(&handle, |a, o| a.set_base_value(0.1, o))
            .unwrap();
        let key = m.attributes.key("minecraft:step_height").unwrap();
        let handle = m.attributes.get_instance(Some(key)).unwrap().unwrap();
        let step = Modifier::new("test:step", 0.4, Operation::AddValue).unwrap();
        m.attributes
            .edit(&handle, |a, o| a.add_permanent(step, o))
            .unwrap();
        m
    }

    #[test]
    fn a_new_body_takes_the_scale_of_the_old_one() {
        // #3684: ServerPlayer.restoreFrom copies the base values to the body
        // that follows a death (assignBaseValues) and, for the same player in
        // another level, the permanent modifiers too (assignPermanentModifiers).
        // The body Sunrise made on a respawn or a level change started from
        // the defaults: a player at /attribute scale 0.1 was 1.0 again.
        let Some((_assets, resources)) = resources() else {
            eprintln!("skipped: prepared resources unavailable");
            return;
        };
        let next = |g: &Held| {
            let mut m =
                crate::motion::PlayerMotion::new(&resources, sunrise_core::geometry::Vec3::ZERO);
            m.apply_saved_attributes(g.record.carry.carried_attributes.as_ref());
            m
        };
        for (restore_all, step) in [(false, 0.6), (true, 1.0)] {
            let mut g = guest();
            g.record.body.set_live(small_body(&resources));
            g.record.body_parts().take_body(restore_all);
            assert!(g.record.body.is_none());
            let mut m = next(&g);
            assert_eq!(m.attribute("minecraft:scale").unwrap(), 0.1);
            assert!((m.attribute("minecraft:step_height").unwrap() - step).abs() < 1e-9);
            // The tick that follows rebuilds the box at that scale.
            m.refresh_attributes().unwrap();
            assert_eq!(m.dimensions.width, 0.6 * 0.1);
            assert_eq!(m.dimensions.height, 1.8 * 0.1);
        }
        // No body before: nothing to hand over.
        let mut g = guest();
        g.record.body_parts().take_body(true);
        assert!(g.record.carry.carried_attributes.is_none());
    }

    #[test]
    fn a_player_between_two_bodies_saves_the_attributes_the_next_one_takes() {
        // #3684: logging out after a respawn, before the new body has ticked,
        // must not write the file's older list over the scale.
        let Some((_assets, resources)) = resources() else {
            eprintln!("skipped: prepared resources unavailable");
            return;
        };
        let mut g = guest();
        g.record.body.set_live(small_body(&resources));
        g.record.body_parts().take_body(false);
        let mut level = Level::default();
        g.store_in(&mut level, None);
        let tag = level.player_tag(&Default::default());
        let mut read = Level::default();
        read.read_player(&tag);
        read.player_extra = Some(tag);
        let mut back =
            crate::motion::PlayerMotion::new(&resources, sunrise_core::geometry::Vec3::ZERO);
        back.apply_saved_attributes(read.player_extra.as_ref().and_then(|t| t.get("attributes")));
        assert_eq!(back.attribute("minecraft:scale").unwrap(), 0.1);
    }

    #[test]
    fn a_saved_air_comes_back() {
        // A player saved underwater (#1321): the file keeps the remaining air
        // (Entity.saveWithoutId's Air), and the body that comes back breathes
        // on it instead of starting with a full supply.
        let Some((_assets, resources)) = resources() else {
            eprintln!("skipped the air round trip: prepared resources unavailable");
            return;
        };
        let mut g = guest();
        let mut motion =
            crate::motion::PlayerMotion::new(&resources, sunrise_core::geometry::Vec3::ZERO);
        motion.air = 99;
        g.record.body.set_live(motion);
        let mut level = Level::default();
        g.store_in(&mut level, None);
        let tag = level.player_tag(&Default::default());
        let mut read = Level::default();
        read.read_player(&tag);
        read.player_extra = Some(tag);
        let mut back = guest();
        back.apply_level(&read);
        assert_eq!(back.record.carry.loaded_body.expect("a body").air, 99);
    }

    #[test]
    fn a_saved_root_vehicle_comes_back() {
        // A player saved riding a horse (#1474): the file holds the vehicle
        // (ServerPlayer.saveParentVehicle's RootVehicle {Attach, Entity}),
        // and the next login spawns it and rides it again.
        let vehicle = [1, 2, 3, 4];
        let horse = Tag::compound([
            ("id", Tag::String("minecraft:horse".into())),
            ("UUID", Tag::IntArray(vehicle.to_vec())),
        ]);
        let root = Tag::compound([
            ("Attach", Tag::IntArray(vehicle.to_vec())),
            ("Entity", horse),
        ]);
        let g = guest();
        let mut level = Level::default();
        g.store_in(&mut level, Some(root.clone()));
        let tag = level.player_tag(&Default::default());
        assert_eq!(tag.get("RootVehicle"), Some(&root));
        let mut read = Level::default();
        read.read_player(&tag);
        read.player_extra = Some(tag);
        let mut back = guest();
        back.apply_level(&read);
        assert_eq!(back.record.carry.saved_vehicle, Some(vehicle));
        // Saved again before the horse is back, the file keeps it whole.
        let mut again = Level::default();
        back.store_in(&mut again, None);
        assert_eq!(
            again.player_tag(&Default::default()).get("RootVehicle"),
            Some(&root)
        );
    }

    #[test]
    fn a_root_vehicle_tag_keeps_the_entity_only_when_the_route_saved_it() {
        let horse = Tag::compound([("id", Tag::String("minecraft:horse".into()))]);
        let attach = || Tag::IntArray(vec![1, 2, 3, 4]);
        assert_eq!(
            build_root_vehicle_tag([1, 2, 3, 4], Some(horse.clone())),
            Tag::compound([("Attach", attach()), ("Entity", horse)])
        );
        assert_eq!(
            build_root_vehicle_tag([1, 2, 3, 4], None),
            Tag::compound([("Attach", attach())])
        );
    }

    fn abilities(g: &Held) -> (i8, f32) {
        match g.record.mode_view().abilities_packet() {
            sunrise_protocol::packets::play::Clientbound::PlayerAbilities(p) => {
                (p.flags, p.flying_speed)
            }
            other => panic!("not the abilities: {other:?}"),
        }
    }

    /// The stored abilities go out in every abilities packet (a game mode
    /// change's, a respawn's), are saved as vanilla's `abilities` and come back
    /// when the player does; the mode's flags are set again as they are placed,
    /// the speeds and creative flight are kept; a file without them is vanilla's.
    #[test]
    fn the_stored_abilities_are_sent_kept_and_saved() {
        let dir = world("fly-speed");
        let mut g = guest();
        assert_eq!(abilities(&g).1, 0.05);
        g.record.abilities.flying_speed = 2.5;
        g.record.abilities.walking_speed = 0.3;
        g.record.mode_parts().set_mode(GameMode::Creative);
        g.record.abilities.update_for_mode(1);
        g.record.abilities.flying = true;
        assert_eq!(abilities(&g), (1 | 2 | 4 | 8, 2.5));
        g.record.mode_parts().set_mode(GameMode::Survival);
        g.record.abilities.update_for_mode(0);
        assert_eq!(abilities(&g), (0, 2.5));
        g.record.abilities.may_build = false;
        g.record.abilities.instabuild = true;
        g.save_to(&dir);
        let tag = read_dat(&path(&dir, g.uuid)).unwrap();
        let saved = |key: &str| tag.get("abilities").and_then(|a| a.get(key)).cloned();
        assert_eq!(saved("flySpeed"), Some(Tag::Float(2.5f32.to_bits())));
        assert_eq!(saved("walkSpeed"), Some(Tag::Float(0.3f32.to_bits())));
        assert_eq!(saved("mayBuild"), Some(Tag::Byte(0)));
        assert_eq!(saved("instabuild"), Some(Tag::Byte(1)));
        let mut back = guest();
        assert!(back.load_from(&dir));
        assert_eq!(
            (
                back.record.abilities.flying_speed,
                back.record.abilities.walking_speed
            ),
            (2.5, 0.3)
        );
        // Placed in survival: the mode's flags win over the file's.
        assert!(back.record.abilities.may_build && !back.record.abilities.instabuild);
        // A vanilla file's own speed is read, and one without is 0.05.
        let mut level = Level::default();
        level.read_player(&Tag::compound([(
            "abilities",
            Tag::compound([("flySpeed", Tag::Float(0.1f32.to_bits()))]),
        )]));
        let mut other = guest();
        other.apply_level(&level);
        assert_eq!(other.record.abilities.flying_speed, 0.1);
        level.read_player(&Tag::compound([(
            "abilities",
            Tag::Compound(Default::default()),
        )]));
        other.apply_level(&level);
        assert_eq!(other.record.abilities.flying_speed, 0.05);
        assert_eq!(other.record.abilities.walking_speed, 0.1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Speeds a mod stored as supplied, infinity and NaN included, come back as stored.
    #[test]
    fn non_finite_ability_speeds_round_trip() {
        let dir = world("non-finite-speeds");
        let mut g = guest();
        g.record.abilities.flying_speed = f32::INFINITY;
        g.record.abilities.walking_speed = f32::NAN;
        g.save_to(&dir);
        let mut back = guest();
        assert!(back.load_from(&dir));
        assert_eq!(back.record.abilities.flying_speed, f32::INFINITY);
        assert!(back.record.abilities.walking_speed.is_nan());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_world_without_singleplayer_uuid_gives_the_owner_a_new_player_not_anothers() {
        // A world from a vanilla server: no `singleplayer_uuid`, and the players' files are other
        // people's. The owner has none: vanilla starts them new (PlayerList.loadPlayerData).
        let owner = sunrise_protocol::crypto::offline_uuid("Owner");
        let friend = sunrise_protocol::crypto::offline_uuid("Friend");
        let dir = world("server-world");
        holding(friend, "minecraft:netherite_ingot", 9).save_to(&dir);
        let mut level = Level::default();
        level.write(&dir, &Default::default()).unwrap();
        let _ = std::fs::remove_file(dir.join("level.dat_old"));
        let mut tag = read_dat(&dir.join("level.dat")).unwrap();
        if let Some(Tag::Compound(data)) = tag.get_mut("Data") {
            data.remove(&"singleplayer_uuid".into());
        }
        write_dat(&dir.join("level.dat"), tag).unwrap();
        let read = Level::read(&dir).unwrap();
        let mut g = holding(owner, "minecraft:dirt", 1);
        g.record.inventory[0] = None;
        let known = g.load_owner_from(&dir, Some(&read));
        assert!(!known, "the owner has not been here before");
        assert_eq!(first_item(&g), None, "no inventory of the friend's");
        // The owner's save names the owner, and leaves the friend's file alone.
        let before = std::fs::read(path(&dir, friend)).unwrap();
        let mut level = read;
        g.save_owner_to(&mut level, &dir);
        assert_eq!(level.player_uuid, Some(uuid_ints(owner)));
        assert_eq!(std::fs::read(path(&dir, friend)).unwrap(), before);
        assert!(exists(&dir, owner));
    }

    #[test]
    fn a_downloaded_realms_world_finds_the_accounts_player_file() {
        // `FileDownload.untarGzipArchive` drops `singleplayer_uuid`; the Realm's player
        // file is named by the account's UUID (the Realm authenticated them). The owner
        // loads it instead of starting a new player.
        let account = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
        let dir = world("download");
        holding(account, "minecraft:diamond", 5).save_to(&dir);
        let mut level = Level::default();
        level.write_without_player(&dir).unwrap();
        let mut tag = read_dat(&dir.join("level.dat")).unwrap();
        if let Some(Tag::Compound(data)) = tag.get_mut("Data") {
            data.remove(&"singleplayer_uuid".into());
        }
        write_dat(&dir.join("level.dat"), tag).unwrap();
        let read = Level::read(&dir).unwrap();
        assert_eq!(read.player_uuid, None);
        let mut g = guest();
        g.uuid = account;
        assert!(g.load_owner_from(&dir, Some(&read)));
        assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
