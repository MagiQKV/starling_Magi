//! Save visibility while authoritative rows are lent out.
use super::*;
use sunrise_level::world::{EntityLoadReason, EntityReadGen, LoadedEntityChunk};
use sunrise_sim::{
    save::{
        handoff::OccurrenceOwner,
        ownership::{OccPath, OccurrenceRef, RecordGen, RegionFolder, SaveFile},
        ownership_log::SharedOwnership,
    },
    store::codec::{Provenance, RecordOrigin, SectionLedger},
};

/// A load tree after feature-disabled branches have been removed.
pub struct StagedEntityTree(Tag);

impl StagedEntityTree {
    pub(in crate::game) fn tag(&self) -> &Tag {
        &self.0
    }
    /// The staged tag, for what a caller sets after staging (a spawner's yaw).
    pub(in crate::game) fn tag_mut(&mut self) -> &mut Tag {
        &mut self.0
    }
}

/// What adds a fresh tree, for the notifications that only it sends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::game) enum FreshTree {
    /// A command or a structure placement: `entities_load` with its one record, and a
    /// lightning bolt's `lightning_strike` with cause `command`.
    Command,
    /// A spawner's `tryAddFreshEntityWithPassengers`: neither, as no record was read from a save
    /// and no command struck.
    Spawner,
}

/// One loaded chunk's roots after the pure pre-pass, before any ownership lookup.
struct LoadedChunk {
    key: ChunkKey,
    chunk: ChunkPos,
    chunk_file: SaveFile,
    read_gen: EntityReadGen,
    owns_disk_section: bool,
    count: usize,
    skipped: usize,
    roots: Vec<Tag>,
    reasons: Vec<EntityLoadReason>,
    check_ranks: Vec<Option<usize>>,
}

impl LoadedChunk {
    /// Whether a root was read from the entity region at a generation the ownership log can judge.
    fn needs_ownership(&self) -> bool {
        !self.roots.is_empty()
            && self.read_gen != EntityReadGen::NonDisk
            && self.check_ranks.iter().any(Option::is_some)
    }

    fn unchecked(&self) -> ChunkLookup {
        ChunkLookup::Ready {
            revision: 0,
            stale_flags: vec![false; self.roots.len()],
        }
    }
}

/// How one loaded chunk's roots resolve against the ownership log.
#[derive(Debug, PartialEq)]
enum ChunkLookup {
    Ready {
        revision: u64,
        stale_flags: Vec<bool>,
    },
    /// The roots cannot be judged, so the chunk stays pending like a failed entity read.
    Failed(String),
}

/// One brief state lock for the whole pass; only a level without an ownership binding loads unchecked.
fn chunk_lookups(ownership: Option<&SharedOwnership>, chunks: &[LoadedChunk]) -> Vec<ChunkLookup> {
    let ownership = match ownership {
        Some(ownership) if chunks.iter().any(LoadedChunk::needs_ownership) => ownership,
        _ => return chunks.iter().map(LoadedChunk::unchecked).collect(),
    };
    let world = match entity_io::synced_state(ownership) {
        Ok(world) => world,
        Err(error) => {
            let reason = error.to_string();
            return chunks
                .iter()
                .map(|c| {
                    if c.needs_ownership() {
                        ChunkLookup::Failed(reason.clone())
                    } else {
                        c.unchecked()
                    }
                })
                .collect();
        }
    };
    let auth = world.authority();
    chunks
        .iter()
        .map(|c| {
            if !c.needs_ownership() {
                return c.unchecked();
            }
            resolve_chunk(
                c,
                auth.publications().last_decided_seq(&c.chunk_file),
                |occ| auth.owner_of_occurrence(occ),
            )
        })
        .collect()
}

/// Judges each checked root at the generation it was read at; a queued read a later decision superseded is judged there.
fn resolve_chunk(
    c: &LoadedChunk,
    last_decided: Option<u64>,
    owner: impl Fn(&OccurrenceRef) -> OccurrenceOwner,
) -> ChunkLookup {
    let (seq, superseding) = match c.read_gen {
        EntityReadGen::NonDisk => return c.unchecked(),
        EntityReadGen::Decided(seq) => (seq, None),
        EntityReadGen::Queued(seq) => (seq, last_decided.filter(|&decided| decided > seq)),
    };
    let mut stale_flags = Vec::with_capacity(c.roots.len());
    for (tag, check_rank) in c.roots.iter().zip(&c.check_ranks) {
        let Some(wide) = *check_rank else {
            stale_flags.push(false);
            continue;
        };
        let Ok(rank) = u16::try_from(wide) else {
            return ChunkLookup::Failed(format!("entity root rank {wide} exceeds u16::MAX"));
        };
        let Some(root_uuid) = entity_nbt::uuid(tag) else {
            stale_flags.push(false);
            continue;
        };
        let mut occ = OccurrenceRef {
            r#gen: RecordGen {
                file: c.chunk_file.clone(),
                seq,
            },
            path: OccPath::from_slice(&[rank]),
            root_uuid,
        };
        let stale = match owner_at(&owner, &occ, rank) {
            OccurrenceOwner::Stale => true,
            OccurrenceOwner::Unmanaged => superseding.is_some_and(|decided| {
                occ.r#gen.seq = decided;
                matches!(owner_at(&owner, &occ, rank), OccurrenceOwner::Stale)
            }),
            _ => false,
        };
        stale_flags.push(stale);
    }
    ChunkLookup::Ready {
        revision: superseding.unwrap_or(seq),
        stale_flags,
    }
}

/// The owner of `occ`; an unmanaged later rank is stale when its tree's rank 0 is.
fn owner_at(
    owner: &impl Fn(&OccurrenceRef) -> OccurrenceOwner,
    occ: &OccurrenceRef,
    rank: u16,
) -> OccurrenceOwner {
    match owner(occ) {
        OccurrenceOwner::Unmanaged
            if rank != 0
                && matches!(
                    owner(&OccurrenceRef {
                        path: OccPath::from_slice(&[0]),
                        ..occ.clone()
                    }),
                    OccurrenceOwner::Stale
                ) =>
        {
            OccurrenceOwner::Stale
        }
        found => found,
    }
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn stage_entity_tree(&self, mut tag: Tag) -> Option<StagedEntityTree> {
        self.retain_feature_eligible_entity_tree(&mut tag)
            .then_some(StagedEntityTree(tag))
    }

    /// Publish just this command, structure placement or spawner spawn (`origin`, which picks
    /// the notifications), not any completed chunk loads still waiting for
    /// `PersistentEntitySectionManager.processPendingLoads`.
    pub(in crate::game) fn spawn_fresh_entity_tree(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: ChunkKey,
        mut tree: StagedEntityTree,
        origin: FreshTree,
    ) {
        let _save_lease = sunrise_gameplay_common::game::transactions::SaveGateLease::enter();
        let mut waiting = std::mem::take(&mut lp.common.lv.world.loaded_entities);
        mark_fresh(&mut tree.0);
        let command = origin == FreshTree::Command;
        self.publish_entity_tree(
            lp,
            key,
            tree,
            sunrise_level::world::EntityLoadReason::Ordinary,
            command,
        );
        if command {
            self.native_entities_load(lp, lp.common.lv.dim().id(), [key.0, key.1], 1);
        }
        waiting.append(&mut lp.common.lv.world.loaded_entities);
        lp.common.lv.world.loaded_entities = waiting;
    }

    /// Spawn the entities of chunks that finished loading.
    pub fn spawn_loaded_entities(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let _save_lease = sunrise_gameplay_common::game::transactions::SaveGateLease::enter();
        let loaded = std::mem::take(&mut lp.common.lv.world.loaded_entities);
        let mut chunks = Vec::new();
        for LoadedEntityChunk {
            key,
            read_gen,
            entities: tags,
        } in loaded
        {
            let owns_disk_section = lp.common.lv.persist.hidden_entity_sections.contains(&key);
            let count = tags.len();
            let mut skipped = 0usize;
            let mut disk_rank = 0usize;
            let mut ordinary_rank = 0usize;
            let mut roots = Vec::with_capacity(tags.len());
            let mut reasons = Vec::with_capacity(tags.len());
            let mut check_ranks = Vec::with_capacity(tags.len());
            for pending in tags {
                let (tag, reason) = pending.into_parts();
                if reason == EntityLoadReason::DiskSection {
                    let rank = disk_rank;
                    disk_rank += 1;
                    // Skip worker snapshots once a save already admitted this disk section.
                    if owns_disk_section {
                        skipped += 1;
                        continue;
                    }
                    check_ranks.push(Some(rank));
                } else if reason == EntityLoadReason::Ordinary {
                    let rank = ordinary_rank;
                    ordinary_rank += 1;
                    let check = tag.get(FRESH_ADD).is_none()
                        && tag.get(SAME_LEVEL_MOVE).is_none()
                        && !entity_nbt::uuid(&tag)
                            .is_some_and(|u| lp.common.lv.persist.restored.contains(&u));
                    check_ranks.push(check.then_some(rank));
                } else {
                    check_ranks.push(None);
                }
                roots.push(tag);
                reasons.push(reason);
            }
            // Terrain roots beside a disk section were not read from the entity region at `read_gen`.
            if disk_rank > 0 {
                for (check, reason) in check_ranks.iter_mut().zip(&reasons) {
                    if *reason == EntityLoadReason::Ordinary {
                        *check = None;
                    }
                }
            }
            let chunk = ChunkPos::new(key.0, key.1);
            let chunk_file = SaveFile::Region {
                dimension: lp.common.lv.dim().id().into(),
                folder: RegionFolder::Entities,
                chunk_x: key.0,
                chunk_z: key.1,
            };
            chunks.push(LoadedChunk {
                key,
                chunk,
                chunk_file,
                read_gen,
                owns_disk_section,
                count,
                skipped,
                roots,
                reasons,
                check_ranks,
            });
        }
        let ownership = self
            .server
            .session
            .0
            .root()
            .ok()
            .and_then(|r| r.ownership());
        let lookups = chunk_lookups(ownership, &chunks);
        for (loaded_chunk, lookup) in chunks.into_iter().zip(lookups) {
            let LoadedChunk {
                key,
                chunk,
                owns_disk_section,
                count,
                skipped,
                roots,
                reasons,
                ..
            } = loaded_chunk;
            let (revision, stale_flags) = match lookup {
                ChunkLookup::Ready {
                    revision,
                    stale_flags,
                } => (revision, stale_flags),
                ChunkLookup::Failed(reason) => {
                    lp.lv.save.0.mark_entity_read_failed(key.0, key.1, &reason);
                    lp.common.lv.world.entities_pending.insert(key);
                    continue;
                }
            };
            let has_disk_section = reasons.contains(&EntityLoadReason::DiskSection);
            let source = Provenance {
                origin: if has_disk_section || owns_disk_section {
                    RecordOrigin::Region {
                        chunk,
                        rev: revision,
                    }
                } else {
                    RecordOrigin::Pending { rev: revision }
                },
                path: OccPath::new(),
            };
            let mut ledger = SectionLedger::<mod_api::EntityId>::new();
            let mut stale_dropped = 0usize;
            let _plan = entity_io::load_entity_tree(
                self,
                lp,
                chunk,
                source,
                revision,
                roots,
                &mut ledger,
                |game, lp, idx, tag| {
                    if stale_flags[idx] {
                        stale_dropped += 1;
                        return entity_io::RootLoad::Dropped;
                    }
                    // A legacy portal tree stays put while the legacy file still lists its landing, or a reopen could land it twice.
                    if game
                        .server
                        .portals
                        .holds_legacy_root(lp.common.lv.dim(), &tag)
                    {
                        return entity_io::RootLoad::Opaque(tag);
                    }
                    let Some(tree) = game.stage_entity_tree(tag) else {
                        return entity_io::RootLoad::Dropped;
                    };
                    game.publish_entity_tree_outcome(lp, key, tree, reasons[idx], true)
                },
            );
            let retained = ledger.drain_chunk(chunk);
            if !retained.is_empty() {
                let unknown = lp.common.lv.persist.unknown.entry(key).or_default();
                for branch in retained {
                    unknown.push(Tag::Compound(branch.tag));
                }
            }
            if skipped == 0 || skipped < count {
                self.native_entities_load(
                    lp,
                    lp.common.lv.dim().id(),
                    [key.0, key.1],
                    count - skipped - stale_dropped,
                );
            }
        }
    }

    /// Install one fixture record through the same metadata and join boundary.
    #[cfg(any(test, feature = "test-support"))]
    pub fn spawn_loaded_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: ChunkKey,
        tag: Tag,
    ) {
        self.spawn_loaded_entity_reason(
            lp,
            key,
            tag,
            sunrise_level::world::EntityLoadReason::Ordinary,
        );
    }

    pub fn spawn_loaded_entity_reason(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: ChunkKey,
        tag: Tag,
        reason: sunrise_level::world::EntityLoadReason,
    ) {
        if let Some(tree) = self.stage_entity_tree(tag) {
            self.publish_entity_tree(lp, key, tree, reason, true);
        }
    }

    fn publish_entity_tree(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: ChunkKey,
        tree: StagedEntityTree,
        reason: sunrise_level::world::EntityLoadReason,
        command: bool,
    ) {
        if let entity_io::RootLoad::Refused(tag) | entity_io::RootLoad::Opaque(tag) =
            self.publish_entity_tree_outcome(lp, key, tree, reason, command)
        {
            lp.common
                .lv
                .persist
                .unknown
                .entry(key)
                .or_default()
                .push(tag);
        }
    }

    fn publish_entity_tree_outcome(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: ChunkKey,
        StagedEntityTree(mut tag): StagedEntityTree,
        reason: sunrise_level::world::EntityLoadReason,
        command: bool,
    ) -> entity_io::RootLoad {
        let player_uuid = self.common.level.player_uuid;
        // Migrate legacy offline-profile owner UUIDs on load so the next chunk save keeps the account UUID.
        if let Some((old, new)) = self.server.owner_migration {
            entity_nbt::migrate_player_uuid(
                &mut tag,
                sunrise_sim::lan::playerdata::uuid_ints(old),
                sunrise_sim::lan::playerdata::uuid_ints(new),
            );
        }
        // PersistentEntitySectionManager.addEntity's `loaded`.
        let from_disk = !take_fresh(&mut tag);
        // An End gateway's traveller never left the level: nothing joins.
        let moved = take_moved(&mut tag);
        // Whatever was added since the last tick joins before this one.
        self.native_joins_flush(lp, false, 0);
        let kind = entity_nbt::kind(&tag).unwrap_or_default();
        let is_mob = self.common.res.mob_types().contains_key(kind.as_str());
        if from_disk
            && is_mob
            && entity_nbt::position(&tag).is_none()
            && !lp.common.lv.world.chunks.contains_key(&(0, 0))
        {
            // Keep non-duplicate origin-less disk mobs until chunk (0, 0) loads rather than admitting at zero.
            let duplicate = entity_nbt::uuid(&tag)
                .is_some_and(|uuid| self.target_with_uuid(lp, uuid).is_some());
            return if duplicate {
                entity_io::RootLoad::Dropped
            } else {
                entity_io::RootLoad::Refused(tag)
            };
        }
        if !sunrise_gameplay_common::game::general::quarantined_kind(&kind) {
            drop_unleashable_leash(&mut tag, &kind, is_mob);
        }
        let uuid = entity_nbt::uuid(&tag);
        if matches!(
            kind.as_str(),
            "minecraft:experience_orb"
                | "minecraft:arrow"
                | "minecraft:spectral_arrow"
                | "minecraft:llama_spit"
                | "minecraft:shulker_bullet"
                | "minecraft:fireball"
                | "minecraft:small_fireball"
                | "minecraft:dragon_fireball"
                | "minecraft:wind_charge"
                | "minecraft:breeze_wind_charge"
                | "minecraft:wither_skull"
                | "minecraft:falling_block"
                | "minecraft:firework_rocket"
                | "minecraft:trident"
                | "minecraft:end_crystal"
                | "minecraft:ender_dragon"
        ) && let Some(at) = entity_nbt::position(&tag)
        {
            let key = anon_key(&kind, at);
            let was = lp
                .common
                .lv
                .persist
                .anon
                .insert(key.clone(), (at, tag.clone()));
            self.common.journal_anon(&mut lp.common, (key, was));
        }
        let next_before = self.server.next_entity;
        let unknown_before = lp.common.lv.persist.unknown.get(&key).map_or(0, Vec::len);
        // Dispatch unlisted kinds first, then listed kinds, then any unclaimed compound.
        let unloaded = if kind == "minecraft:lightning_bolt" && !is_mob {
            let _ = self.load_bolt(lp, tag, !from_disk && command);
            Ok(())
        } else if kind == "minecraft:ender_dragon" && !is_mob {
            self.load_dragon_from_disk(lp, tag, uuid, from_disk);
            Ok(())
        } else if kind == "minecraft:tnt"
            && !is_mob
            && reason == sunrise_level::world::EntityLoadReason::TeleportedTnt
        {
            self.load_tnt_with_portal(lp, tag, uuid, true);
            Ok(())
        } else {
            self.load_unlisted(lp, key, &kind, uuid, tag)
                .or_else(|tag| self.load_listed(lp, &kind, uuid, player_uuid, tag))
        };
        let mut retained = None;
        if let Err(tag) = unloaded {
            if !kind.is_empty() && entity_nbt::position(&tag).is_some() {
                // Ask the missing-mod gate before keeping an unclaimed record on the unknown-kind path.
                let at = entity_nbt::position(&tag).unwrap();
                if self.general_quarantine_admits(lp, &tag, &kind, at) {
                    self.load_other(lp, tag, &kind);
                }
            } else if matches!(tag, Tag::Compound(_)) {
                retained = Some(entity_io::RootLoad::Opaque(tag));
            } else {
                lp.common
                    .lv
                    .persist
                    .unknown
                    .entry(key)
                    .or_default()
                    .push(tag);
            }
        }
        // Every newly joined kind notifies mods; a moved entity does not join again.
        if moved {
            self.native_joins_skip(lp);
        } else {
            self.native_joins_flush(lp, from_disk, 0);
        }
        self.lan_add_joined_since(lp, next_before);
        if let Some(outcome) = retained {
            return outcome;
        }
        if let Some(list) = lp.common.lv.persist.unknown.get_mut(&key)
            && list.len() > unknown_before
            && let Some(kept) = list.pop()
        {
            if matches!(kept, Tag::Compound(_)) {
                return entity_io::RootLoad::Refused(kept);
            }
            list.push(kept);
        }
        if self.server.next_entity != next_before
            && let Some(id) = mod_api::EntityId::new(candidate_entity_id(next_before))
            && lp.common.lv.store.by_id(id).is_some()
        {
            return entity_io::RootLoad::Accepted(id);
        }
        entity_io::RootLoad::Dropped
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use sunrise_sim::save::ownership_log::WorldOwnership;

    fn root(uuid: [i32; 4]) -> Tag {
        Tag::compound([("UUID", Tag::IntArray(uuid.to_vec()))])
    }

    fn disk_chunk(read_gen: EntityReadGen, roots: Vec<Tag>) -> LoadedChunk {
        LoadedChunk {
            key: (0, 0),
            chunk: ChunkPos::new(0, 0),
            chunk_file: SaveFile::Region {
                dimension: "minecraft:overworld".into(),
                folder: RegionFolder::Entities,
                chunk_x: 0,
                chunk_z: 0,
            },
            read_gen,
            owns_disk_section: false,
            count: roots.len(),
            skipped: 0,
            reasons: vec![EntityLoadReason::DiskSection; roots.len()],
            check_ranks: (0..roots.len()).map(Some).collect(),
            roots,
        }
    }

    fn stale_only_at(seq: u64) -> impl Fn(&OccurrenceRef) -> OccurrenceOwner {
        move |occ: &OccurrenceRef| {
            if occ.r#gen.seq == seq {
                OccurrenceOwner::Stale
            } else {
                OccurrenceOwner::Unmanaged
            }
        }
    }

    fn ready(revision: u64, stale_flags: Vec<bool>) -> ChunkLookup {
        ChunkLookup::Ready {
            revision,
            stale_flags,
        }
    }

    #[test]
    fn a_decided_read_is_judged_at_its_own_generation_after_a_newer_decision() {
        let chunk = disk_chunk(EntityReadGen::Decided(3), vec![root([1, 2, 3, 4])]);
        assert_eq!(
            resolve_chunk(&chunk, Some(7), stale_only_at(3)),
            ready(3, vec![true])
        );
        assert_eq!(
            resolve_chunk(&chunk, Some(7), stale_only_at(7)),
            ready(3, vec![false])
        );
    }

    #[test]
    fn an_undecided_queued_read_is_judged_only_at_its_own_generation() {
        let chunk = disk_chunk(EntityReadGen::Queued(8), vec![root([1, 2, 3, 4])]);
        let asked = RefCell::new(Vec::new());
        let lookup = resolve_chunk(&chunk, Some(7), |occ| {
            asked.borrow_mut().push(occ.r#gen.seq);
            stale_only_at(7)(occ)
        });
        assert_eq!(lookup, ready(8, vec![false]));
        assert!(asked.borrow().iter().all(|&seq| seq == 8));
        assert_eq!(
            resolve_chunk(&chunk, None, stale_only_at(8)),
            ready(8, vec![true])
        );
    }

    #[test]
    fn a_superseded_queued_read_resolves_at_the_decision_that_superseded_it() {
        let chunk = disk_chunk(EntityReadGen::Queued(8), vec![root([1, 2, 3, 4])]);
        assert_eq!(
            resolve_chunk(&chunk, Some(9), stale_only_at(9)),
            ready(9, vec![true])
        );
        let durable_at_read = |occ: &OccurrenceRef| match occ.r#gen.seq {
            8 => OccurrenceOwner::Durable,
            _ => OccurrenceOwner::Stale,
        };
        assert_eq!(
            resolve_chunk(&chunk, Some(9), durable_at_read),
            ready(9, vec![false])
        );
    }

    #[test]
    fn a_later_rank_is_stale_when_its_tree_root_rank_is() {
        let chunk = disk_chunk(
            EntityReadGen::Decided(4),
            vec![root([1, 1, 1, 1]), root([2, 2, 2, 2])],
        );
        let rank_zero_stale = |occ: &OccurrenceRef| match occ.path[..] {
            [0] if occ.root_uuid == [2, 2, 2, 2] => OccurrenceOwner::Stale,
            _ => OccurrenceOwner::Unmanaged,
        };
        assert_eq!(
            resolve_chunk(&chunk, Some(4), rank_zero_stale),
            ready(4, vec![false, true])
        );
    }

    #[test]
    fn a_root_rank_past_u16_fails_the_chunk_instead_of_loading_unchecked() {
        let mut chunk = disk_chunk(EntityReadGen::Decided(1), vec![root([1, 2, 3, 4])]);
        let wide = usize::from(u16::MAX) + 1;
        chunk.check_ranks = vec![Some(wide)];
        assert_eq!(
            resolve_chunk(&chunk, Some(1), |_| OccurrenceOwner::Unmanaged),
            ChunkLookup::Failed(format!("entity root rank {wide} exceeds u16::MAX"))
        );
    }

    #[test]
    fn a_poisoned_ownership_lock_fails_only_the_chunks_it_must_judge() {
        let dir = tempfile::tempdir().unwrap();
        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let held = ownership.clone();
        std::thread::spawn(move || {
            let _state = held.state().unwrap();
            panic!("poison the ownership state lock");
        })
        .join()
        .unwrap_err();
        let chunks = [
            disk_chunk(EntityReadGen::Decided(2), vec![root([1, 2, 3, 4])]),
            disk_chunk(EntityReadGen::NonDisk, vec![root([5, 6, 7, 8])]),
        ];

        let lookups = chunk_lookups(Some(&ownership), &chunks);
        assert!(matches!(lookups[0], ChunkLookup::Failed(_)));
        assert_eq!(lookups[1], ready(0, vec![false]));
        assert_eq!(
            chunk_lookups(None, &chunks),
            [ready(0, vec![false]), ready(0, vec![false])]
        );
    }
}
