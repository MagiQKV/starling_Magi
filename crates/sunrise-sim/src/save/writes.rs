//! The writer thread: what a folder queues to be written, and waiting for it to be on disk.
use super::*;
use super::{
    ownership::{PhysicalSaveFile, RecordGen, RegionFolder, SaveFile, WriteOutcome, WriterFailed},
    ownership_log::{
        GroupInput, GroupPublication, PublicationCandidate, Published, Publisher, RegionChange,
        SharedOwnership,
    },
    region::RegionWriteOutcome,
    root::LevelStorage,
};
use sunrise_level::world::EntityReadGen;
use sunrise_world::region::ChunkRecord;
mod saved_portals;

/// The background thread that encodes chunks and writes them into the region files, grouped
/// by folder within each drained pass. Submission order is preserved within each folder.
pub(super) struct Writer {
    send: mpsc::Sender<WriteRequest>,
    thread: std::thread::JoinHandle<()>,
}

impl Writer {
    /// Close its input and wait until it has written everything queued; `WriterFailed` if it panicked.
    pub(super) fn join(self) -> std::result::Result<(), WriterFailed> {
        drop(self.send);
        self.thread.join().map_err(|_| WriterFailed {
            kind: std::io::ErrorKind::Other,
        })
    }

    /// `join` for callers that only need to know whether the writer survived.
    pub(super) fn finish(self) -> bool {
        self.join().is_ok()
    }
}

/// The world's ownership log and the level this folder's records belong to.
#[derive(Clone)]
pub(super) struct OwnershipBinding {
    world: SharedOwnership,
    dimension: Box<str>,
}

type OwnedKey = (Folder, i32, i32, u64);

/// What an admitted read of one record captured.
pub(super) enum Snapshot {
    Queued(Record),
    Saved(Option<ChunkRecord>),
}

/// The record's saved bytes through a fresh read-only handle, for a region no cache holds.
fn saved_fresh(storage: RegionStorage<'_>, x: i32, z: i32) -> Result<Option<ChunkRecord>> {
    let path = region::region_path(storage.root, storage.folder.name(), x >> 5, z >> 5);
    let mut region = match RegionFile::open(&path) {
        Ok(region) => region,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(region.read(ChunkPos::new(x, z))?)
}

fn poisoned() -> std::io::Error {
    std::io::Error::other("the ownership log is poisoned")
}

fn region_folder(folder: Folder) -> RegionFolder {
    match folder {
        Folder::Region => RegionFolder::Terrain,
        Folder::Entities => RegionFolder::Entities,
        Folder::Poi => RegionFolder::Poi,
    }
}

impl OwnershipBinding {
    fn record(&self, folder: Folder, (x, z): (i32, i32)) -> SaveFile {
        SaveFile::Region {
            dimension: self.dimension.clone(),
            folder: region_folder(folder),
            chunk_x: x,
            chunk_z: z,
        }
    }

    /// The cached handle of a region, without opening one.
    fn cached(
        storage: RegionStorage<'_>,
        region: (i32, i32),
    ) -> Result<Option<Arc<Mutex<RegionFile>>>> {
        let cache = storage.cache.lock().map_err(|_| "region cache poisoned")?;
        Ok(cache
            .regions
            .get(&region)
            .and_then(|(file, _)| file.clone()))
    }

    /// The one reader admission: the region handle (cached, or opened when `open`) and the world's publisher are held while `settle` decides the fence, the cached header is admitted and `capture` takes the bytes; callers decode after it returns. While a group commit decides a record of the region with the publisher released, the admission waits for it with no region held.
    fn admitted<R>(
        &self,
        storage: RegionStorage<'_>,
        region: (i32, i32),
        open: bool,
        physical: &PhysicalSaveFile,
        settle: impl FnOnce(&mut Publisher<'_>) -> std::io::Result<()>,
        capture: impl FnOnce(Option<&mut RegionFile>) -> Result<R>,
    ) -> Result<R> {
        loop {
            let handle = if open {
                storage.open_cached(region, false)?
            } else {
                Self::cached(storage, region)?
            };
            let mut held = match &handle {
                Some(handle) => Some(handle.lock().map_err(|_| "region file poisoned")?),
                None => None,
            };
            let mut world = self.world.lock().map_err(|_| poisoned())?;
            if world.publishing_physical(physical) {
                drop(held);
                drop(world);
                drop(
                    self.world
                        .wait_while_publishing_physical(physical)
                        .map_err(|_| poisoned())?,
                );
                continue;
            }
            settle(&mut world)?;
            if let Some(cached) = held.as_deref_mut() {
                world.admit_region(physical, cached)?;
            }
            return capture(held.as_deref_mut());
        }
    }

    /// One record's bytes, captured in the admission that settles its undecided publications and refreshes its region.
    pub(super) fn admitted_record<R>(
        &self,
        storage: RegionStorage<'_>,
        x: i32,
        z: i32,
        open: bool,
        capture: impl FnOnce(Option<&mut RegionFile>) -> Result<R>,
    ) -> Result<R> {
        let file = self.record(storage.folder, (x, z));
        let physical = file.physical_file();
        self.admitted(
            storage,
            (x >> 5, z >> 5),
            open,
            &physical,
            |world| world.settle_readers(&file),
            capture,
        )
    }

    /// One record's current snapshot, the queued write else the saved bytes, and the generation it belongs to, captured in a single admission; callers encode and decode after it returns.
    pub(super) fn admitted_snapshot(
        &self,
        storage: RegionStorage<'_>,
        pending: &PendingWrites,
        outstanding: &Outstanding,
        (x, z): (i32, i32),
        open: bool,
    ) -> Result<(EntityReadGen, Snapshot)> {
        let file = self.record(storage.folder, (x, z));
        let physical = file.physical_file();
        let mut decided = 0;
        let (queued_seq, snapshot) = self.admitted(
            storage,
            (x >> 5, z >> 5),
            open,
            &physical,
            |world| {
                world.settle_readers(&file)?;
                decided = world
                    .state()
                    .authority()
                    .publications()
                    .last_decided_seq(&file)
                    .unwrap_or(0);
                Ok(())
            },
            |held| {
                let pending = pending.lock().map_err(|_| "pending writes poisoned")?;
                if let Some((seq, record)) = pending.get(&(storage.folder, x, z)) {
                    // Without a candidate the writer has already decided this write, or it never lands.
                    let queued_seq = outstanding
                        .candidates
                        .lock()
                        .map_err(|_| "writer poisoned")?
                        .get(&(storage.folder, x, z, *seq))
                        .map(|candidate| candidate.target().seq);
                    return Ok((queued_seq, Snapshot::Queued(record.clone())));
                }
                drop(pending);
                let saved = match held {
                    Some(region) => region.read(ChunkPos::new(x, z))?,
                    None => saved_fresh(storage, x, z)?,
                };
                Ok((None, Snapshot::Saved(saved)))
            },
        )?;
        let read_gen = queued_seq.map_or(EntityReadGen::Decided(decided), EntityReadGen::Queued);
        Ok((read_gen, snapshot))
    }

    /// One record's saved bytes and the generation last decided for it, captured in a single admission that never reads a queued write.
    pub(super) fn admitted_durable(
        &self,
        storage: RegionStorage<'_>,
        x: i32,
        z: i32,
    ) -> Result<(RecordGen, Option<ChunkRecord>)> {
        let file = self.record(storage.folder, (x, z));
        let physical = file.physical_file();
        let mut seq = 0;
        let stored = self.admitted(
            storage,
            (x >> 5, z >> 5),
            false,
            &physical,
            |world| {
                world.settle_readers(&file)?;
                seq = world
                    .state()
                    .authority()
                    .publications()
                    .last_decided_seq(&file)
                    .unwrap_or(0);
                Ok(())
            },
            |held| match held {
                Some(region) => Ok(region.read(ChunkPos::new(x, z))?),
                None => saved_fresh(storage, x, z),
            },
        )?;
        Ok((RecordGen { file, seq }, stored))
    }

    /// The header of region `(rx, rz)`, captured in the admission that settles every record of it.
    pub(super) fn admitted_header<R>(
        &self,
        storage: RegionStorage<'_>,
        rx: i32,
        rz: i32,
        capture: impl FnOnce(Option<&mut RegionFile>) -> Result<R>,
    ) -> Result<R> {
        let physical = self
            .record(storage.folder, (rx << 5, rz << 5))
            .physical_file();
        self.admitted(
            storage,
            (rx, rz),
            false,
            &physical,
            |world| world.settle_physical(&physical),
            capture,
        )
    }

    /// The logical fence of one record, decided before any queued snapshot of it is exposed.
    pub(super) fn settle_record(&self, folder: Folder, x: i32, z: i32) -> Result<()> {
        let file = self.record(folder, (x, z));
        loop {
            drop(
                self.world
                    .wait_while_publishing(&file)
                    .map_err(|_| poisoned())?,
            );
            let mut world = self.world.lock().map_err(|_| poisoned())?;
            // A group may fence the record between the wait and the lock.
            if world.publishing(&file) {
                continue;
            }
            world.settle_readers(&file)?;
            return Ok(());
        }
    }

    /// Publishes a level's data file (`None` deletes it) through the world's log; only a durable decision succeeds.
    pub(super) fn publish_data(&self, path: &Path, bytes: Option<&[u8]>) -> Result<()> {
        let mut world = self
            .world
            .lock()
            .map_err(|_| "the ownership log is poisoned")?;
        let file = world.layout().data_file(path)?;
        durable_only(world.publish_file(&file, bytes, None).outcome)
    }

    /// Runs `f` on a level data file once its undecided publications are settled, holding the world so no successor interleaves.
    pub(super) fn settled_data<T>(&self, path: &Path, f: impl FnOnce() -> T) -> Result<T> {
        let mut world = self
            .world
            .lock()
            .map_err(|_| "the ownership log is poisoned")?;
        let file = world.layout().data_file(path)?;
        world.settle_readers(&file)?;
        Ok(f())
    }

    /// Settles `path`, builds replacement NBT from the settled generation, and publishes it under one world lock.
    pub(super) fn update_data(
        &self,
        path: &Path,
        build: impl FnOnce(std::result::Result<Tag, DatIssue>) -> Result<Option<Tag>>,
    ) -> Result<()> {
        let mut world = self
            .world
            .lock()
            .map_err(|_| "the ownership log is poisoned")?;
        let file = world.layout().data_file(path)?;
        world.settle_readers(&file)?;
        let Some(tag) = build(try_read_dat(path))? else {
            return Ok(());
        };
        let bytes = crate::lan::playerdata::encode_dat(tag)?;
        durable_only(
            world
                .publish_file(&file, Some(bytes.as_slice()), None)
                .outcome,
        )
    }

    /// Moves an unreadable level data file aside: its bytes are kept at `aside`, then its removal is published.
    pub(super) fn set_data_aside(&self, path: &Path, aside: &Path) -> Result<()> {
        let mut world = self
            .world
            .lock()
            .map_err(|_| "the ownership log is poisoned")?;
        let file = world.layout().data_file(path)?;
        world.settle_readers(&file)?;
        fs::copy(path, aside)?;
        durable_only(world.publish_file(&file, None, None).outcome)
    }
}

/// Only a durable decision succeeds.
fn durable_only(outcome: WriteOutcome) -> Result<()> {
    match outcome {
        WriteOutcome::Durable { .. } => Ok(()),
        WriteOutcome::RolledBack { error, .. } => Err(std::io::Error::from(error).into()),
        WriteOutcome::Uncertain { commit, .. } => {
            Err(format!("publication {} is undecided", commit.0).into())
        }
    }
}

/// Coalescing of a superseded job: true when its candidate is absorbed by the replacement's own index and the job may be cancelled; false when it must be published itself, after which the authority refuses a replacement that omits the occurrences it made durable.
fn forward_superseded(
    outstanding: &Outstanding,
    folder: Folder,
    key: (i32, i32),
    seq: u64,
    pending: &PendingWrites,
) -> bool {
    let Some(binding) = outstanding.binding() else {
        return true;
    };
    let newest = pending
        .lock()
        .ok()
        .and_then(|p| p.get(&(folder, key.0, key.1)).map(|entry| entry.0));
    let Ok(world) = binding.world.state() else {
        outstanding.fail("the ownership log is poisoned".into());
        return false;
    };
    let mut candidates = outstanding
        .candidates
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let superseded_key = (folder, key.0, key.1, seq);
    let Some(superseded) = candidates.remove(&superseded_key) else {
        return true;
    };
    if superseded.obligations().is_empty() {
        return true;
    }
    let replacement = newest.and_then(|newest| candidates.get_mut(&(folder, key.0, key.1, newest)));
    let Some(replacement) = replacement else {
        candidates.insert(superseded_key, superseded);
        return false;
    };
    match replacement.absorb(superseded, world.authority()) {
        Ok(()) => true,
        Err((why, superseded)) => {
            log::warn!(
                "Sunrise: {} record [{}, {}] is published first and its replacement waits for a replan: {why:?}",
                folder.name(),
                key.0,
                key.1
            );
            candidates.insert(superseded_key, superseded);
            false
        }
    }
}

/// Counts a publication on a region like `mark_written`: odd while it runs, so unlocked readers fall back to the locked path.
struct PublishStamp<'a>(&'a RegionCache, (i32, i32));

impl<'a> PublishStamp<'a> {
    fn new(cache: &'a RegionCache, region: (i32, i32)) -> Self {
        Self::bump(cache, region);
        Self(cache, region)
    }

    fn bump(cache: &RegionCache, region: (i32, i32)) {
        if let Ok(mut cache) = cache.lock() {
            *cache.written.entry(region).or_default() += 1;
        }
    }
}

impl Drop for PublishStamp<'_> {
    fn drop(&mut self) {
        Self::bump(self.0, self.1);
    }
}

/// Where a batch's records of one region publish: a locked handle, no file to clear from, or why it could not open.
enum RegionSlot {
    Locked(usize),
    Absent,
    Failed(std::io::ErrorKind, String),
}

/// Ends a group commit's reader fence even when the writer unwinds before the group is decided.
struct GroupFence<'a> {
    world: &'a SharedOwnership,
    files: Vec<SaveFile>,
}

impl Drop for GroupFence<'_> {
    fn drop(&mut self) {
        if !self.files.is_empty() {
            self.world
                .state()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .end_publishing(&self.files);
        }
    }
}

fn change_of(write: Option<&CompressedWrite>, timestamp: u32) -> RegionChange<'_> {
    match write {
        Some(write) => RegionChange::Put(&write.record),
        None => RegionChange::Clear { timestamp },
    }
}

/// The batch written through the ownership log. Consecutive plain records of distinct files group-commit: one force per region file and folder before their intents, one log force for the intents, one per region file and folder after their headers, and one for their decisions, with the world unlocked across every region force; a record with tree obligations publishes alone where it stands.
fn publish_region_batch(
    storage: RegionStorage<'_>,
    binding: &OwnershipBinding,
    outstanding: &Outstanding,
    folder: Folder,
    resolved: &[(&QueuedWrite, Record)],
) -> RegionWriteOutcome {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32);
    let records: Vec<((i32, i32), &Record)> = resolved
        .iter()
        .map(|(job, record)| (job.key, record))
        .collect();
    let compressed = compress_records(&records, timestamp);
    let mut outcome = RegionWriteOutcome::default();
    let mut writes = Vec::with_capacity(resolved.len());
    let mut candidates: Vec<Option<PublicationCandidate>> =
        (0..resolved.len()).map(|_| None).collect();
    let mut live = Vec::with_capacity(resolved.len());
    let mut creates = BTreeMap::<(i32, i32), bool>::new(); // LOOKUP
    for ((job, _), prepared) in resolved.iter().zip(compressed) {
        match prepared {
            Ok(write) => {
                let create = write.is_some()
                    || outstanding
                        .candidates
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(&(folder, job.key.0, job.key.1, job.seq))
                        .is_some_and(|c| !c.obligations().is_empty());
                *creates.entry((job.key.0 >> 5, job.key.1 >> 5)).or_default() |= create;
                writes.push(write);
                live.push(true);
            }
            Err(error) => {
                outcome.failed_records.insert(job.key, error);
                writes.push(None);
                live.push(false);
            }
        }
    }
    let mut opened = Vec::new();
    let mut slots = BTreeMap::<(i32, i32), RegionSlot>::new(); // LOOKUP
    // ORDER-FREE: sorted keys
    for (&region_key, &create) in &creates {
        match storage.open_cached(region_key, create) {
            Ok(Some(region)) => opened.push((region_key, region)),
            Ok(None) => {
                slots.insert(region_key, RegionSlot::Absent);
            }
            Err(error) => {
                slots.insert(
                    region_key,
                    RegionSlot::Failed(error.kind(), error.to_string()),
                );
            }
        }
    }
    let stamps: Vec<PublishStamp<'_>> = opened
        .iter()
        .map(|(region_key, _)| PublishStamp::new(storage.cache, *region_key))
        .collect();
    let mut guards = Vec::with_capacity(opened.len());
    for (region_key, region) in &opened {
        let slot = match region.lock() {
            Ok(guard) => {
                guards.push(guard);
                RegionSlot::Locked(guards.len() - 1)
            }
            Err(_) => RegionSlot::Failed(std::io::ErrorKind::Other, "region file poisoned".into()),
        };
        slots.insert(*region_key, slot);
    }
    let mut regions: Vec<&mut RegionFile> = guards.iter_mut().map(|guard| &mut **guard).collect();
    let mut results: Vec<Option<std::io::Result<Published>>> =
        (0..resolved.len()).map(|_| None).collect();
    let mut next = 0;
    while next < resolved.len() {
        // Declared before the publisher, so an unwind releases it before the fence takes the state.
        let mut fence = GroupFence {
            world: &binding.world,
            files: Vec::new(),
        };
        let Ok(mut world) = binding.world.lock() else {
            for (at, result) in results.iter_mut().enumerate().skip(next) {
                if live[at] {
                    *result = Some(Err(poisoned()));
                }
            }
            break;
        };
        let mut round: Vec<(usize, SaveFile, usize)> = Vec::new();
        let mut round_files = std::collections::BTreeSet::new(); // LOOKUP
        while next < resolved.len() {
            let at = next;
            let key = resolved[at].0.key;
            if !live[at] {
                next += 1;
                continue;
            }
            let region = match &slots[&(key.0 >> 5, key.1 >> 5)] {
                RegionSlot::Locked(region) => *region,
                RegionSlot::Absent => {
                    next += 1;
                    continue;
                }
                RegionSlot::Failed(kind, message) => {
                    results[at] = Some(Err(std::io::Error::new(*kind, message.clone())));
                    next += 1;
                    continue;
                }
            };
            let file = binding.record(folder, key);
            if round_files.contains(&file) {
                break;
            }
            // Readers capture under this publisher: a candidate leaves the map only in the hold that publishes or fences it.
            let seq = resolved[at].0.seq;
            let candidate = outstanding.take_candidate(folder, key, seq);
            if !world.groups(&file, candidate.as_ref()) {
                if !round.is_empty() {
                    outstanding.restore_candidate(folder, key, seq, candidate);
                    break;
                }
                let change = change_of(writes[at].as_ref(), timestamp);
                let published =
                    world.publish_region(&file, &mut *regions[region], change, candidate);
                results[at] = Some(Ok(published));
                next += 1;
                continue;
            }
            candidates[at] = candidate;
            round_files.insert(file.clone());
            round.push((at, file, region));
            next += 1;
        }
        if round.is_empty() {
            continue;
        }
        fence.files = round.iter().map(|(_, file, _)| file.clone()).collect();
        let inputs = round
            .iter()
            .map(|(at, file, region)| GroupInput {
                file: file.clone(),
                region: *region,
                change: change_of(writes[*at].as_ref(), timestamp),
                candidate: candidates[*at].take(),
            })
            .collect();
        let mut group = world.stage_group(inputs, &mut regions);
        drop(world);
        GroupPublication::force_staged(&mut group, &regions);
        let Ok(mut world) = binding.world.lock() else {
            for (at, ..) in &round {
                results[*at] = Some(Err(poisoned()));
            }
            continue;
        };
        world.submit_group(&mut group, &mut regions);
        drop(world);
        GroupPublication::install_and_force(&mut group, &mut regions);
        let Ok(mut world) = binding.world.lock() else {
            for (at, ..) in &round {
                results[*at] = Some(Err(poisoned()));
            }
            continue;
        };
        world.decide_group(&mut group, &mut regions);
        drop(world);
        fence.files.clear();
        for ((at, ..), publication) in round.iter().zip(group) {
            results[*at] = Some(Ok(publication.published()));
        }
    }
    drop(regions);
    drop(guards);
    drop(stamps);
    for (job, _) in resolved {
        let _ = outstanding.take_candidate(folder, job.key, job.seq);
    }
    for (at, result) in results.into_iter().enumerate() {
        let Some(published) = result else {
            continue;
        };
        let (job, source) = &resolved[at];
        let key = job.key;
        let region_key = (key.0 >> 5, key.1 >> 5);
        let write = &writes[at];
        let failure = match published {
            Ok(published) => {
                if !published.refused.is_empty() {
                    log::warn!(
                        "Sunrise: the ownership authority refused {} record [{}, {}]'s tree obligations: {:?}",
                        folder.name(),
                        key.0,
                        key.1,
                        published.refused
                    );
                }
                match published.outcome {
                    WriteOutcome::Durable { .. } => {
                        if write.as_ref().is_some_and(|write| write.primary) {
                            source.accept_block_entity_edits();
                        }
                        None
                    }
                    WriteOutcome::RolledBack { error, .. } => Some(std::io::Error::from(error)),
                    WriteOutcome::Uncertain { commit, .. } => Some(std::io::Error::other(format!(
                        "publication {} is undecided",
                        commit.0
                    ))),
                }
            }
            Err(error) => Some(error),
        };
        if let Some(error) = failure {
            outcome.failed_records.insert(key, error);
            // A reconciliation reads and rewrites through fresh handles, so the cached one is stale.
            if let Ok(mut cache) = storage.cache.lock() {
                cache.regions.remove(&region_key);
            }
        }
    }
    if let Ok(mut world) = binding.world.lock() {
        world.drain();
    }
    outcome
}

enum WriteRequest {
    Batch(WriteBatch),
    Flush(mpsc::Sender<std::io::Result<()>>),
}

struct WriteBatch {
    folder: Folder,
    jobs: Vec<QueuedWrite>,
    completion: BatchCompletion,
}

#[derive(Default)]
struct WriteGroup {
    jobs: Vec<QueuedWrite>,
    completion: Option<BatchCompletion>,
}

/// Owns a submission's contribution to both writer counts from send to completion.
/// On unwind, this accounts for the current group, unprocessed groups and queued messages.
struct BatchCompletion {
    outstanding: Arc<Outstanding>,
    chunks: usize,
    batches: usize,
}

impl BatchCompletion {
    fn merge(&mut self, mut other: Self) {
        self.chunks += other.chunks;
        self.batches += std::mem::take(&mut other.batches);
    }
}

impl Drop for BatchCompletion {
    fn drop(&mut self) {
        if self.batches == 0 {
            return;
        }
        let outstanding = &self.outstanding;
        if std::thread::panicking() {
            outstanding
                .error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_or_insert_with(|| "the region writer panicked".into());
        }
        let mut count = outstanding
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        outstanding.chunks.fetch_sub(self.chunks, Ordering::Relaxed);
        *count -= self.batches;
        outstanding.done.notify_all();
    }
}

/// The sole owner of completion for a queued record. Pending readers borrow
/// only the record; dropping this job releases them even on cancellation,
/// coalescing, or an unwind before the record reaches the writer.
pub(super) struct QueuedWrite {
    pub(super) key: (i32, i32),
    pub(super) record: Record,
    seq: u64,
    eviction: Option<EvictionWrites>,
}

/// Records skipped or refused in one idle eviction, independent of other saves.
#[derive(Clone, Default)]
pub(super) struct EvictionWrites(Arc<Mutex<std::collections::HashSet<(i32, i32)>>>);

impl EvictionWrites {
    pub(super) fn refuse(&self, key: (i32, i32)) {
        self.0.lock().unwrap().insert(key);
    }

    pub(super) fn refused(&self) -> std::collections::HashSet<(i32, i32)> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl QueuedWrite {
    pub(super) fn new(key: (i32, i32), record: Record, seq: u64) -> Self {
        Self {
            key,
            record: record.track_block_entity_edits(),
            seq,
            eviction: None,
        }
    }

    fn refuse_eviction(&self) {
        if let Some(eviction) = &self.eviction {
            eviction.refuse(self.key);
        }
    }
}

impl Drop for QueuedWrite {
    fn drop(&mut self) {
        if let Some(disk) = self.record.disk_job() {
            disk.cancel();
        }
        self.record.resolve_block_entity_edits(false);
    }
}

/// Records whose snapshot callbacks and codecs have run, ready to enqueue under a write ticket.
pub(super) struct Captured(Vec<((i32, i32), Record)>);

/// Writes still queued or running, with a condition to wait for none.
#[derive(Default)]
pub(super) struct Outstanding {
    count: Mutex<usize>,
    chunks: AtomicUsize,
    pub(super) error: Mutex<Option<String>>,
    // A storage sync failure is consumed by the barrier that reports it.
    sync_error: Mutex<Option<std::io::Error>>,
    done: Condvar,
    /// What the folder's writes make stale: the portal blocks a search read from saved chunks.
    portals: saved_portals::SavedPortals,
    // Set when `retire` starts: only records still queued then fail it; barriers never read these.
    draining: std::sync::atomic::AtomicBool,
    record_failures: Mutex<RecordFailures>,
    // Set by `attach_ownership`: only a folder no world session owns writes in place.
    binding: Mutex<Option<OwnershipBinding>>,
    // Queued jobs' publication candidates; locked after the ownership log and after the pending map.
    candidates: Mutex<HashMap<OwnedKey, PublicationCandidate>>,
}

/// The per-record failures of the writes `retire` drained, the first few spelled out.
#[derive(Default)]
struct RecordFailures {
    count: usize,
    first: Vec<String>,
}

impl Outstanding {
    const SPELLED_OUT: usize = 8;

    pub(super) fn begin_drain(&self) {
        self.draining.store(true, Ordering::Release);
    }

    pub(super) fn binding(&self) -> Option<OwnershipBinding> {
        self.binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn take_candidate(
        &self,
        folder: Folder,
        key: (i32, i32),
        seq: u64,
    ) -> Option<PublicationCandidate> {
        self.candidates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(folder, key.0, key.1, seq))
    }

    fn restore_candidate(
        &self,
        folder: Folder,
        key: (i32, i32),
        seq: u64,
        candidate: Option<PublicationCandidate>,
    ) {
        if let Some(candidate) = candidate {
            self.candidates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert((folder, key.0, key.1, seq), candidate);
        }
    }

    fn fail(&self, message: String) {
        self.error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert(message);
    }

    #[cfg(test)]
    pub(super) fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    fn record_failure(&self, folder: Folder, key: (i32, i32), error: &std::io::Error) {
        if !self.draining.load(Ordering::Acquire) {
            return;
        }
        let mut failures = self
            .record_failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        failures.count += 1;
        if failures.first.len() < Self::SPELLED_OUT {
            failures.first.push(format!(
                "writing {} record [{}, {}]: {error}",
                folder.name(),
                key.0,
                key.1
            ));
        }
    }

    pub(super) fn take_record_failures(&self) -> Vec<String> {
        let failures = std::mem::take(
            &mut *self
                .record_failures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let mut out = failures.first;
        if failures.count > out.len() {
            out.push(format!(
                "{} more queued records failed to write",
                failures.count - out.len()
            ));
        }
        out
    }
}

#[derive(Clone)]
pub(super) struct SaveReporting {
    world_root: PathBuf,
    dimension: &'static str,
    pub(super) reporter: Arc<crate::chunk_io::SaveFailureReporter>,
    pub(super) inbox: Arc<crate::chunk_io::Reports>,
}

impl SaveReporting {
    pub(super) fn new(
        world_root: PathBuf,
        dimension: &'static str,
        reporter: Arc<crate::chunk_io::SaveFailureReporter>,
        inbox: Arc<crate::chunk_io::Reports>,
    ) -> Self {
        Self {
            world_root,
            dimension,
            reporter,
            inbox,
        }
    }

    pub(super) fn report(&self, folder: Folder, key: (i32, i32), error: &std::io::Error) {
        let label = match folder {
            Folder::Region => "chunk",
            Folder::Entities => "entities",
            Folder::Poi => "poi",
        };
        self.inbox.report_save_failure(
            &self.reporter,
            &self.world_root,
            self.dimension,
            label,
            key,
            error,
        );
    }
}

impl SaveDir {
    pub(super) fn report_record_failure(
        &self,
        folder: Folder,
        key: (i32, i32),
        error: &std::io::Error,
    ) {
        self.save_reporting.report(folder, key, error);
    }

    pub fn report_entity_record_failure(&self, key: (i32, i32), error: &std::io::Error) {
        self.save_reporting.report(Folder::Entities, key, error);
    }

    /// `load_entities` of the saved record alone: entity chunk `(x, z)`'s durable roots and the generation they belong to, from one admission that never reads a queued write.
    pub fn durable_entities(&self, x: i32, z: i32) -> Result<(RecordGen, Vec<Tag>)> {
        if self.is_entity_read_failed(x, z) {
            return Err("an earlier entity chunk read failed".into());
        }
        let binding = self
            .outstanding
            .binding()
            .ok_or("this folder publishes through no ownership log")?;
        let (generation, stored) =
            binding.admitted_durable(self.region_storage(Folder::Entities), x, z)?;
        let Some(stored) = stored else {
            return Ok((generation, Vec::new()));
        };
        let mut root = stored.nbt(Limits::saved())?;
        self.upgrade_record(Folder::Entities, &mut root)?;
        Ok((generation, super::dir::entity_roots(root)))
    }

    /// Queue `records` for the writer thread. With `wait`, wait for these and all earlier
    /// write attempts. Individual failures are reported; a failed sync fails the wait.
    #[cfg(test)]
    pub(super) fn write_records(
        &self,
        folder: &str,
        records: Vec<((i32, i32), Option<NamedTag>)>,
        wait: bool,
    ) -> Result<()> {
        self.write_records_with(&self.admit()?, folder, records, wait)
    }
    pub(super) fn write_records_with(
        &self,
        ticket: &WriteTicket<'_>,
        folder: &str,
        records: Vec<((i32, i32), Option<NamedTag>)>,
        wait: bool,
    ) -> Result<()> {
        let records = records
            .into_iter()
            .map(|(k, t)| (k, t.map_or(Record::Delete, |t| Record::Tag(Arc::new(t)))))
            .collect();
        self.queue_with(
            ticket,
            Folder::of(folder),
            self.capture_records(Folder::of(folder), records),
            wait,
        )
    }
    pub(super) fn queue(
        &self,
        folder: Folder,
        records: Vec<((i32, i32), Record)>,
        wait: bool,
    ) -> Result<()> {
        let records = self.capture_records(folder, records);
        self.queue_with(&self.admit()?, folder, records, wait)
    }
    /// `queue` carrying per-record K11.O publication candidates under one write admission.
    pub(super) fn queue_owned(
        &self,
        folder: Folder,
        records: Vec<((i32, i32), Record)>,
        owned: Vec<((i32, i32), PublicationCandidate)>,
        wait: bool,
    ) -> Result<()> {
        let records = self.capture_records(folder, records);
        let ticket = self.admit()?;
        self.enqueue_owned(&ticket, folder, records, None, owned)?;
        if wait {
            self.flush_with_ticket(&ticket)?;
        }
        Ok(())
    }
    /// Run snapshot callbacks and persistence codecs on the caller, before any write admission.
    pub(super) fn capture_records(
        &self,
        folder: Folder,
        records: Vec<((i32, i32), Record)>,
    ) -> Captured {
        Captured(if folder == Folder::Region {
            records
                .into_iter()
                .map(|(key, record)| (key, self.capture_disk_record(record)))
                .collect()
        } else {
            records
        })
    }
    /// One admission covers the enqueue and the flush that follows it.
    pub(super) fn queue_with(
        &self,
        ticket: &WriteTicket<'_>,
        folder: Folder,
        records: Captured,
        wait: bool,
    ) -> Result<()> {
        self.enqueue_records(ticket, folder, records, None)?;
        if wait {
            self.flush_with_ticket(ticket)?;
        }
        Ok(())
    }

    /// Binds this folder to level `storage`'s publication and reader fence; a folder that is not that level's, or one bound to another world or level, is refused. The log is shared with sibling writers, so its owner closes it once every writer has joined, never this folder's writer.
    pub fn attach_ownership(&self, storage: &LevelStorage) -> Result<()> {
        if storage.dir() != self.root {
            return Err(format!(
                "{} is not the folder of level {}",
                self.root.display(),
                storage.key().id()
            )
            .into());
        }
        let mut binding = self
            .outstanding
            .binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &*binding {
            Some(bound)
                if Arc::ptr_eq(&bound.world, storage.ownership())
                    && *bound.dimension == *storage.key().id() =>
            {
                Ok(())
            }
            Some(_) => Err(format!("{} is bound to another world", self.root.display()).into()),
            None => {
                *binding = Some(OwnershipBinding {
                    world: storage.ownership().clone(),
                    dimension: storage.key().id().into(),
                });
                Ok(())
            }
        }
    }

    /// Waits for the writer thread; `WriterFailed` when it panicked (Core B6).
    pub fn join_writer(&self) -> std::result::Result<(), WriterFailed> {
        let writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        writer.map_or(Ok(()), Writer::join)
    }

    pub(super) fn enqueue_records(
        &self,
        ticket: &WriteTicket<'_>,
        folder: Folder,
        records: Captured,
        eviction: Option<&EvictionWrites>,
    ) -> Result<()> {
        self.enqueue_owned(ticket, folder, records, eviction, Vec::new())
    }

    /// `enqueue_records` where each listed record carries its snapshot's publication candidate.
    pub(super) fn enqueue_owned(
        &self,
        _ticket: &WriteTicket<'_>,
        folder: Folder,
        Captured(records): Captured,
        eviction: Option<&EvictionWrites>,
        mut owned: Vec<((i32, i32), PublicationCandidate)>,
    ) -> Result<()> {
        if !records.is_empty() {
            let mut writer = self.writer.lock().map_err(|_| "writer poisoned")?;
            let writer = writer.get_or_insert_with(|| {
                self.start_writer(fs::File::sync_data, RegionFile::sync_all)
            });
            let binding = self.outstanding.binding();
            if folder == Folder::Entities
                && let Some(binding) = &binding
            {
                let missing: Vec<(i32, i32)> = records
                    .iter()
                    .map(|(key, _)| *key)
                    .filter(|key| !owned.iter().any(|(owned_key, _)| owned_key == key))
                    .collect();
                if !missing.is_empty()
                    && let Ok(mut world) = binding.world.state()
                {
                    for key in missing {
                        let file = binding.record(folder, key);
                        let target = world.reserve_target(&file);
                        owned.push((key, PublicationCandidate::plain(target)));
                    }
                }
            }
            let mut batch = Vec::with_capacity(records.len());
            {
                let mut pending = self.pending.lock().map_err(|_| "pending writes poisoned")?;
                for (key, record) in records {
                    let mut job = QueuedWrite::new(
                        key,
                        record,
                        self.sequence.fetch_add(1, Ordering::Relaxed),
                    );
                    job.eviction = eviction.cloned();
                    pending.insert((folder, key.0, key.1), (job.seq, job.record.clone()));
                    if binding.is_some()
                        && let Some(at) = owned.iter().position(|(owned_key, _)| *owned_key == key)
                    {
                        let (_, candidate) = owned.swap_remove(at);
                        self.outstanding
                            .candidates
                            .lock()
                            .map_err(|_| "writer poisoned")?
                            .insert((folder, key.0, key.1, job.seq), candidate);
                    }
                    batch.push(job);
                }
            }
            // After the pending writes: a search reads the new chunks from here on.
            self.outstanding
                .portals
                .written(folder, batch.iter().map(|job| job.key));
            *self
                .outstanding
                .count
                .lock()
                .map_err(|_| "writer poisoned")? += 1;
            let chunks = if folder == Folder::Region {
                batch.len()
            } else {
                0
            };
            self.outstanding.chunks.fetch_add(chunks, Ordering::Relaxed);
            let owned_keys: Vec<OwnedKey> = batch
                .iter()
                .map(|job| (folder, job.key.0, job.key.1, job.seq))
                .collect();
            if let Err(unsent) = writer.send.send(WriteRequest::Batch(WriteBatch {
                folder,
                jobs: batch,
                completion: BatchCompletion {
                    outstanding: self.outstanding.clone(),
                    chunks,
                    batches: 1,
                },
            })) {
                self.outstanding
                    .error
                    .lock()
                    .map_err(|_| "writer poisoned")?
                    .get_or_insert_with(|| "the region writer stopped".into());
                drop(unsent);
                let mut candidates = self
                    .outstanding
                    .candidates
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for key in &owned_keys {
                    candidates.remove(key);
                }
                return Err("the region writer stopped".into());
            }
        }
        Ok(())
    }
    /// Queue a durable barrier behind all earlier writes. The window only polls
    /// its receiver; draining writes and forcing regions stay off the event loop.
    pub fn flush_later(&self) -> Result<mpsc::Receiver<std::io::Result<()>>> {
        let _ticket = self.admit()?;
        let mut writer = self.writer.lock().map_err(|_| "writer poisoned")?;
        let writer = writer
            .get_or_insert_with(|| self.start_writer(fs::File::sync_data, RegionFile::sync_all));
        let (send, receive) = mpsc::channel();
        writer
            .send
            .send(WriteRequest::Flush(send))
            .map_err(|_| "the region writer stopped")?;
        Ok(receive)
    }

    pub(super) fn start_writer(
        &self,
        sync_data: impl Fn(&fs::File) -> std::io::Result<()> + Send + 'static,
        mut force: impl FnMut(&RegionFile) -> std::io::Result<()> + Send + 'static,
    ) -> Writer {
        let (send, receive) = mpsc::channel::<WriteRequest>();
        let root = self.root.clone();
        let reporting = self.save_reporting.clone();
        let (regions, entity_regions, poi_regions) = (
            self.regions.clone(),
            self.entity_regions.clone(),
            self.poi_regions.clone(),
        );
        let pending = self.pending.clone();
        let outstanding = self.outstanding.clone();
        #[cfg(test)]
        self.lifecycle.note_writer_started();
        // Callbacks have run before handoff; the writer owns region I/O and completion.
        let thread = std::thread::Builder::new()
            .stack_size(sunrise_threads::GAME_THREAD_STACK_BYTES)
            .name("sunrise-region-writer".into())
            .spawn(move || {
                const MAX_PASS_CHUNKS: usize = 512;
                const KINDS: [Folder; 3] = [Folder::Region, Folder::Entities, Folder::Poi];
                let slot = |kind: Folder| match kind {
                    Folder::Region => 0,
                    Folder::Entities => 1,
                    Folder::Poi => 2,
                };
                while let Ok(first) = receive.recv() {
                    let mut groups: [WriteGroup; 3] = Default::default();
                    let mut total = 0;
                    let mut next = Some(first);
                    let mut flush = None;
                    while let Some(request) = next.take() {
                        let WriteBatch {
                            folder,
                            jobs,
                            completion,
                        } = match request {
                            WriteRequest::Batch(batch) => batch,
                            WriteRequest::Flush(reply) => {
                                flush = Some(reply);
                                break;
                            }
                        };
                        total += jobs.len();
                        let group = &mut groups[slot(folder)];
                        group.jobs.extend(jobs);
                        if let Some(group) = &mut group.completion {
                            group.merge(completion);
                        } else {
                            group.completion = Some(completion);
                        }
                        if total >= MAX_PASS_CHUNKS {
                            break;
                        }
                        next = receive.try_recv().ok();
                    }
                    for (i, group) in groups.into_iter().enumerate() {
                        let batch = &group.jobs;
                        if batch.is_empty() {
                            continue;
                        }
                        let kind = KINDS[i];
                        let cache = match kind {
                            Folder::Region => &regions,
                            Folder::Entities => &entity_regions,
                            Folder::Poi => &poi_regions,
                        };
                        let storage = RegionStorage {
                            root: &root,
                            folder: kind,
                            cache,
                            reporting: &reporting,
                        };
                        let newest = |k: &(i32, i32), seq: u64| {
                            pending.lock().map_or(true, |p| {
                                p.get(&(kind, k.0, k.1)).is_none_or(|p| p.0 <= seq)
                            })
                        };
                        let resolved: Vec<_> = batch
                            .iter()
                            .filter_map(|job| {
                                let newest = newest(&job.key, job.seq);
                                // The owner already ran the callback for every capture, even
                                // when a newer write replaces this snapshot.
                                if !newest
                                    && forward_superseded(
                                        &outstanding,
                                        kind,
                                        job.key,
                                        job.seq,
                                        &pending,
                                    )
                                {
                                    if let Some(capture) = job.record.disk_job() {
                                        capture.cancel();
                                    }
                                    job.refuse_eviction();
                                    return None;
                                }
                                let binding = outstanding.binding();
                                let fenced = match (&job.record, &binding) {
                                    (Record::Poi(..), Some(binding)) => binding
                                        .settle_record(kind, job.key.0, job.key.1)
                                        .map_err(|e| std::io::Error::other(e.to_string())),
                                    _ => Ok(()),
                                };
                                match compression_pool::catch_encoding_panic(|| {
                                    fenced?;
                                    Ok(resolve_poi(storage, binding.as_ref(), job.key, &job.record))
                                }) {
                                    Ok(record) => record.map(|record| (job, record)),
                                    Err(error) => {
                                        let _ = outstanding.take_candidate(kind, job.key, job.seq);
                                        job.refuse_eviction();
                                        outstanding.record_failure(kind, job.key, &error);
                                        reporting.report(kind, job.key, &error);
                                        None
                                    }
                                }
                            })
                            .collect();
                        let records: Vec<_> =
                            resolved.iter().map(|(job, r)| (job.key, r)).collect();
                        let outcome = match outstanding.binding() {
                            Some(binding) => publish_region_batch(
                                storage,
                                &binding,
                                &outstanding,
                                kind,
                                &resolved,
                            ),
                            None => write_region_records(storage, &records, &sync_data),
                        };
                        if !outcome.failed_records.is_empty() {
                            for (job, _) in &resolved {
                                if outcome.failed_records.contains_key(&job.key) {
                                    job.refuse_eviction();
                                }
                            }
                        }
                        for (key, error) in outcome.failed_records {
                            outstanding.record_failure(kind, key, &error);
                            reporting.report(kind, key, &error);
                        }
                        if let Some(error) = outcome.sync_error {
                            outstanding
                                .sync_error
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .get_or_insert(error);
                        }
                        if let Ok(mut pending) = pending.lock() {
                            for job in batch {
                                let key = (kind, job.key.0, job.key.1);
                                if pending.get(&key).is_some_and(|p| p.0 == job.seq) {
                                    // Like IOWorker, retire both successful and failed stores. A
                                    // reader that already borrowed the snapshot still owns it.
                                    pending.remove(&key);
                                }
                            }
                        }
                    }
                    if let Some(reply) = flush {
                        let result = force_cached_regions(
                            [&regions, &entity_regions, &poi_regions],
                            &mut force,
                            outstanding.write_result(true),
                        );
                        let _ = reply.send(result);
                    }
                }
            })
            .expect("spawn region writer");
        Writer { send, thread }
    }
    /// Number of failed records reported for this world. Checkpoints use a before/after
    /// difference for diagnostics; this count does not change their save result.
    pub fn record_save_failures(&self) -> u64 {
        self.save_failure_reporter().reported_failures()
    }

    /// Drain queued writes and force every cached writable region. Individual record failures
    /// are reported by the writer; a storage sync failure fails the barrier that reports it.
    pub fn flush(&self) -> Result<()> {
        self.flush_with_ticket(&self.admit()?)
    }

    pub(super) fn flush_with_ticket(&self, _ticket: &WriteTicket<'_>) -> Result<()> {
        self.flush_with(RegionFile::sync_all)
    }

    #[doc(hidden)]
    pub fn inject_sync_error_for_test(&self, error: std::io::Error) {
        self.outstanding
            .sync_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert(error);
    }

    /// Wait for every queued write batch to finish on the writer thread without
    /// calling `sync_all` across all cached regions (used by idle chunk eviction;
    /// full durability barriers use [`Self::flush`]).
    pub(super) fn wait_for_writes(&self, _ticket: &WriteTicket<'_>) -> Result<()> {
        let mut count = self
            .outstanding
            .count
            .lock()
            .map_err(|_| "writer poisoned")?;
        while *count > 0 {
            count = self
                .outstanding
                .done
                .wait(count)
                .map_err(|_| "writer poisoned")?;
        }
        self.outstanding.write_result(true)?;
        Ok(())
    }

    fn flush_with(&self, mut force: impl FnMut(&RegionFile) -> std::io::Result<()>) -> Result<()> {
        let mut count = self
            .outstanding
            .count
            .lock()
            .map_err(|_| "writer poisoned")?;
        while *count > 0 {
            count = self
                .outstanding
                .done
                .wait(count)
                .map_err(|_| "writer poisoned")?;
        }
        let result = self.outstanding.write_result(true);
        // A completion poll must not block behind this explicit flush's disk I/O.
        drop(count);
        force_cached_regions(
            [&self.regions, &self.entity_regions, &self.poi_regions],
            &mut force,
            result,
        )?;
        Ok(())
    }
    /// Wait until at most `low` chunk records are still queued, without waiting
    /// for all of them; a save pass resuming at half the cap keeps the writer fed
    /// without stalling for records it did not have to.
    ///
    /// The predicate is `chunks`, not `count`: `count` holds queued batches and
    /// one batch can carry many records, so waiting on it would let the record
    /// cap (`MAX_ASYNC_CHUNK_WRITES`) drift with how the caller batches.
    pub(super) fn wait_for_chunk_writes_below(&self, low: usize) -> Result<()> {
        let mut count = self
            .outstanding
            .count
            .lock()
            .map_err(|_| "writer poisoned")?;
        // The writer lowers `chunks` before it takes this same mutex to notify,
        // so a wakeup cannot fall between the check and the wait.
        while self.outstanding.chunks.load(Ordering::Relaxed) > low {
            count = self
                .outstanding
                .done
                .wait(count)
                .map_err(|_| "writer poisoned")?;
        }
        // Backpressure is not a durability barrier; continue submitting independent work.
        self.outstanding.write_result(false)?;
        Ok(())
    }
    /// `ChunkMap.activeChunkWrites`: chunk records, excluding entity/POI IO.
    pub fn active_chunk_writes(&self) -> usize {
        self.outstanding.chunks.load(Ordering::Relaxed)
    }
    /// Poll completion of queued write attempts without blocking. This does not force cached
    /// regions; callers that need a durable barrier use `flush` or `flush_later`.
    pub fn writes_finished(&self) -> Result<bool> {
        let count = self
            .outstanding
            .count
            .lock()
            .map_err(|_| "writer poisoned")?;
        self.outstanding.write_result(*count == 0)?;
        Ok(*count == 0)
    }
}

impl Outstanding {
    pub(super) fn write_result(&self, drained: bool) -> std::io::Result<()> {
        if let Some(error) = &*self
            .error
            .lock()
            .map_err(|_| std::io::Error::other("writer poisoned"))?
        {
            return Err(std::io::Error::other(error.clone()));
        }
        if drained
            && let Some(error) = self
                .sync_error
                .lock()
                .map_err(|_| std::io::Error::other("writer poisoned"))?
                .take()
        {
            return Err(error);
        }
        Ok(())
    }
}

fn force_cached_regions(
    caches: [&RegionCache; 3],
    force: &mut impl FnMut(&RegionFile) -> std::io::Result<()>,
    mut result: std::io::Result<()>,
) -> std::io::Result<()> {
    // Force every cache even after an error, as RegionFileStorage.close does.
    for (folder, cache) in [Folder::Region, Folder::Entities, Folder::Poi]
        .into_iter()
        .zip(caches)
    {
        let Ok(cache) = cache.lock() else {
            if result.is_ok() {
                result = Err(std::io::Error::other("region cache poisoned"));
            }
            continue;
        };
        let regions: Vec<_> = cache
            .regions
            .iter()
            .filter_map(|(&key, (file, _))| Some((key, file.as_ref()?.clone())))
            .collect();
        drop(cache);
        for ((rx, rz), region) in regions {
            let synced = region
                .lock()
                .map_err(|_| std::io::Error::other("region file poisoned"))
                .and_then(|region| force(&region));
            if let Err(error) = synced {
                log::warn!(
                    "Failed to synchronize {} region [{rx}, {rz}]: {error}",
                    folder.name()
                );
                if result.is_ok() {
                    result = Err(error);
                }
            }
        }
    }
    result
}

impl Drop for SaveDir {
    /// Finish queued writes before the world is let go; a failure is already logged.
    fn drop(&mut self) {
        let _ = self.retire();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::handoff::{HandoffTransition, OccurrenceOwner};
    use crate::save::ownership::{
        AssignmentToken, CommitId, HandoffGen, HandoffPhase, LogEntry, OccurrenceRef,
        OwnershipAuthority, Uuid,
    };
    use crate::save::ownership_log::{GatePoint, IoGate, WorldOwnership, scan_raw_entries};
    use std::time::Duration;

    const BOUND: Duration = Duration::from_secs(10);

    /// Releases a paused gate on every exit, so a failed assertion never leaves its writer parked.
    struct GateRelease(Arc<IoGate>);

    impl Drop for GateRelease {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    fn gated(dir: &Path, gate: &Arc<IoGate>) -> SharedOwnership {
        let mut world = WorldOwnership::open(dir).unwrap();
        world.gate_io(Arc::clone(gate));
        world.shared()
    }

    fn terrain(x: i32) -> SaveFile {
        SaveFile::Region {
            dimension: "minecraft:overworld".into(),
            folder: RegionFolder::Terrain,
            chunk_x: x,
            chunk_z: 0,
        }
    }

    fn chunk_record(marker: i32) -> ChunkRecord {
        let tag = NamedTag {
            name: "".into(),
            tag: Tag::compound([("marker", Tag::Int(marker))]),
        };
        let record = Record::Tag(Arc::new(tag));
        compress_records(&[((0, 0), &record)], 1)
            .into_iter()
            .next()
            .unwrap()
            .unwrap()
            .unwrap()
            .record
    }

    fn region_of(ownership: &SharedOwnership, file: &SaveFile) -> RegionFile {
        let Ok(crate::save::ownership_log::Canonical::Region { path, .. }) =
            ownership.lock().unwrap().layout().canonical(file)
        else {
            panic!("a terrain record maps to a region file");
        };
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        RegionFile::open_writable(&path, true).unwrap()
    }

    /// One fresh record, published alone or as a one-record group commit.
    fn publish_one(ownership: &SharedOwnership, file: &SaveFile, grouped: bool) -> WriteOutcome {
        let mut region = region_of(ownership, file);
        let record = chunk_record(1);
        if !grouped {
            return ownership
                .lock()
                .unwrap()
                .publish_region(file, &mut region, RegionChange::Put(&record), None)
                .outcome;
        }
        let mut regions = [&mut region];
        let inputs = vec![GroupInput {
            file: file.clone(),
            region: 0,
            change: RegionChange::Put(&record),
            candidate: None,
        }];
        let mut group = ownership.lock().unwrap().stage_group(inputs, &mut regions);
        GroupPublication::force_staged(&mut group, &regions);
        ownership
            .lock()
            .unwrap()
            .submit_group(&mut group, &mut regions);
        GroupPublication::install_and_force(&mut group, &mut regions);
        ownership
            .lock()
            .unwrap()
            .decide_group(&mut group, &mut regions);
        group.into_iter().next().unwrap().published().outcome
    }

    /// `read` on another thread, so a state read that waits on the publisher fails the test instead of hanging it.
    fn read_bounded<T: Send + 'static>(
        ownership: &SharedOwnership,
        read: impl FnOnce(&SharedOwnership) -> T + Send + 'static,
    ) -> std::result::Result<T, mpsc::RecvTimeoutError> {
        let (send, receive) = mpsc::channel();
        let ownership = Arc::clone(ownership);
        std::thread::spawn(move || {
            let _ = send.send(read(&ownership));
        });
        receive.recv_timeout(BOUND)
    }

    fn entity_occurrence(x: i32, root: Uuid) -> OccurrenceRef {
        OccurrenceRef {
            r#gen: RecordGen {
                file: SaveFile::Region {
                    dimension: "minecraft:overworld".into(),
                    folder: RegionFolder::Entities,
                    chunk_x: x,
                    chunk_z: 0,
                },
                seq: 0,
            },
            path: smallvec::smallvec![0],
            root_uuid: root,
        }
    }

    /// Opens one handoff per source toward its root's player file, durably, through a world dropped afterwards.
    fn opened(dir: &Path, sources: &[OccurrenceRef]) -> Vec<HandoffGen> {
        let ownership = WorldOwnership::open(dir).unwrap().shared();
        let opened: std::io::Result<Vec<HandoffGen>> = ownership.lock().unwrap().update(|t| {
            sources
                .iter()
                .map(|source| {
                    let to = SaveFile::Player(source.root_uuid);
                    t.begin(source.clone(), smallvec::smallvec![source.root_uuid], to)
                        .unwrap()
                        .0
                })
                .collect()
        });
        opened.unwrap()
    }

    /// Retargets every handoff back to its source in one update: one `Cancelled` frame each.
    fn cancel_all(
        ownership: &SharedOwnership,
        back: &[(HandoffGen, SaveFile)],
    ) -> std::io::Result<()> {
        ownership.lock().unwrap().update(|t| {
            for (handoff, source) in back {
                let (_, transition) = t.retarget(*handoff, source.clone()).unwrap();
                assert_eq!(transition, HandoffTransition::CancelledToSource);
            }
        })
    }

    type HandoffView = (
        HandoffGen,
        HandoffPhase,
        AssignmentToken,
        SaveFile,
        OccurrenceOwner,
    );

    fn tree_view(authority: &OwnershipAuthority) -> Vec<HandoffView> {
        authority
            .trees()
            .handoffs()
            .map(|(handoff, record)| {
                (
                    handoff,
                    record.phase.clone(),
                    record.active,
                    record.dest.clone(),
                    authority.owner_of_occurrence(&record.source),
                )
            })
            .collect()
    }

    fn phase_of(ownership: &SharedOwnership, handoff: HandoffGen) -> Option<HandoffPhase> {
        let core = ownership.state().unwrap();
        core.authority()
            .trees()
            .handoff(handoff)
            .map(|record| record.phase.clone())
    }

    fn replayed_view(dir: &Path) -> Vec<HandoffView> {
        let reopened = WorldOwnership::open(dir).unwrap();
        let core = reopened.state().unwrap();
        tree_view(core.authority())
    }

    #[test]
    fn a_state_read_does_not_wait_for_an_ownership_sync() {
        let cases = [
            ("record force", GatePoint::RecordForce, 1, false),
            ("decision append", GatePoint::LogSync, 2, false),
            ("group intents", GatePoint::LogSync, 1, true),
        ];
        for (case, point, nth, grouped) in cases {
            let dir = tempfile::tempdir().unwrap();
            let gate = IoGate::pause(point, nth);
            let release = GateRelease(Arc::clone(&gate));
            let ownership = gated(dir.path(), &gate);
            let file = terrain(0);
            let writer = {
                let ownership = Arc::clone(&ownership);
                let file = file.clone();
                std::thread::spawn(move || publish_one(&ownership, &file, grouped))
            };
            assert!(
                gate.wait_entered(BOUND),
                "{case}: the gate was never reached"
            );
            let read = {
                let file = file.clone();
                read_bounded(&ownership, move |ownership| {
                    let core = ownership.state().unwrap();
                    (
                        core.authority().publications().last_decided_seq(&file),
                        core.blocks_readers(&file),
                    )
                })
            };
            drop(release);
            assert_eq!(read, Ok((None, true)), "{case}");
            let outcome = writer.join().unwrap();
            assert!(
                matches!(outcome, WriteOutcome::Durable { .. }),
                "{case}: {outcome:?}"
            );
            let core = ownership.state().unwrap();
            let decided = core.authority().publications().last_decided_seq(&file);
            assert!(decided.is_some(), "{case}");
        }
    }

    #[test]
    fn a_failed_log_sync_with_the_state_released_decides_once() {
        let dir = tempfile::tempdir().unwrap();
        let gate = IoGate::fail(GatePoint::LogSync, 2, std::io::ErrorKind::Other);
        let ownership = gated(dir.path(), &gate);
        let file = terrain(0);
        let outcome = publish_one(&ownership, &file, false);
        assert_eq!(gate.injected(), 1);
        assert!(
            matches!(outcome, WriteOutcome::Durable { .. }),
            "{outcome:?}"
        );
        let log_path = ownership.lock().unwrap().layout().log_path();
        let entries = scan_raw_entries(&fs::read(&log_path).unwrap()).unwrap();
        let commits: Vec<CommitId> = entries
            .iter()
            .filter_map(|entry| match entry {
                LogEntry::Intent(intent) if intent.target.file == file => Some(intent.id),
                _ => None,
            })
            .collect();
        assert_eq!(commits.len(), 1);
        let decided = entries
            .iter()
            .filter(|entry| matches!(entry, LogEntry::Decided { id, .. } if *id == commits[0]))
            .count();
        assert_eq!(decided, 1);
        drop(ownership);
        assert!(
            WorldOwnership::open(dir.path())
                .unwrap()
                .reconcile_open()
                .is_empty()
        );
    }

    #[test]
    fn a_failed_or_in_flight_handoff_update_matches_replay() {
        let source = entity_occurrence(0, [1, 2, 3, 4]);
        let back_of =
            |handoff: HandoffGen, source: &OccurrenceRef| (handoff, source.r#gen.file.clone());

        // In flight: the state keeps the open handoff until the cancellation is durable.
        let dir = tempfile::tempdir().unwrap();
        let handoff = opened(dir.path(), std::slice::from_ref(&source))[0];
        let gate = IoGate::pause(GatePoint::LogSync, 1);
        let release = GateRelease(Arc::clone(&gate));
        let ownership = gated(dir.path(), &gate);
        let writer = {
            let ownership = Arc::clone(&ownership);
            let back = [back_of(handoff, &source)];
            std::thread::spawn(move || cancel_all(&ownership, &back))
        };
        assert!(gate.wait_entered(BOUND), "the cancellation never synced");
        let read = {
            let source = source.clone();
            read_bounded(&ownership, move |ownership| {
                let core = ownership.state().unwrap();
                let phase = core
                    .authority()
                    .trees()
                    .handoff(handoff)
                    .map(|record| record.phase.clone());
                (phase, core.authority().owner_of_occurrence(&source))
            })
        };
        drop(release);
        assert_eq!(
            read,
            Ok((Some(HandoffPhase::Open), OccurrenceOwner::Durable))
        );
        writer.join().unwrap().unwrap();
        assert_eq!(phase_of(&ownership, handoff), Some(HandoffPhase::Cancelled));
        assert_eq!(
            ownership
                .state()
                .unwrap()
                .authority()
                .owner_of_occurrence(&source),
            OccurrenceOwner::Unmanaged
        );

        // Failed sync, frame on disk: the update fails unapplied and a resync forces its entries again and applies them.
        let dir = tempfile::tempdir().unwrap();
        let handoff = opened(dir.path(), std::slice::from_ref(&source))[0];
        let gate = IoGate::fail(GatePoint::LogSync, 1, std::io::ErrorKind::Other);
        let ownership = gated(dir.path(), &gate);
        assert!(cancel_all(&ownership, &[back_of(handoff, &source)]).is_err());
        assert_eq!(gate.injected(), 1);
        assert_eq!(phase_of(&ownership, handoff), Some(HandoffPhase::Open));
        ownership.lock().unwrap().ensure_synced().unwrap();
        let live = tree_view(ownership.state().unwrap().authority());
        assert_eq!(live, replayed_view(dir.path()));
        assert_eq!(live[0].1, HandoffPhase::Cancelled);

        // Failed sync, second frame torn: the resync truncates the torn tail and forces both cancellations again, live and on replay.
        let dir = tempfile::tempdir().unwrap();
        let sources = [source.clone(), entity_occurrence(1, [5, 6, 7, 8])];
        let handoffs = opened(dir.path(), &sources);
        let gate = IoGate::fail(GatePoint::LogSync, 1, std::io::ErrorKind::Other);
        let ownership = gated(dir.path(), &gate);
        let log_path = ownership.lock().unwrap().layout().log_path();
        let cancelled = || -> Vec<HandoffGen> {
            scan_raw_entries(&fs::read(&log_path).unwrap())
                .unwrap()
                .into_iter()
                .filter_map(|entry| match entry {
                    LogEntry::Cancelled { r#gen, .. } => Some(r#gen),
                    _ => None,
                })
                .collect()
        };
        let back: Vec<_> = handoffs
            .iter()
            .zip(&sources)
            .map(|(handoff, source)| back_of(*handoff, source))
            .collect();
        assert!(cancel_all(&ownership, &back).is_err());
        assert_eq!(gate.injected(), 1);
        assert_eq!(cancelled(), handoffs);
        let written = fs::metadata(&log_path).unwrap().len();
        fs::OpenOptions::new()
            .write(true)
            .open(&log_path)
            .unwrap()
            .set_len(written - 4)
            .unwrap();
        assert_eq!(cancelled(), [handoffs[0]]);
        ownership.lock().unwrap().ensure_synced().unwrap();
        assert_eq!(cancelled(), handoffs);
        let live = tree_view(ownership.state().unwrap().authority());
        assert_eq!(live, replayed_view(dir.path()));
        let phases: Vec<HandoffPhase> = live.iter().map(|view| view.1.clone()).collect();
        assert_eq!(phases, [HandoffPhase::Cancelled, HandoffPhase::Cancelled]);
    }

    #[test]
    fn dropping_save_directory_closes_writer_input_before_joining() {
        use std::sync::atomic::AtomicBool;

        let dir = tempfile::tempdir().unwrap();
        let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD, None);
        let (send, receive) = mpsc::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let observed = closed.clone();
        *save.writer.lock().unwrap() = Some(Writer {
            send,
            thread: std::thread::spawn(move || {
                observed.store(
                    matches!(
                        receive.recv_timeout(std::time::Duration::from_secs(5)),
                        Err(mpsc::RecvTimeoutError::Disconnected)
                    ),
                    Ordering::Release,
                );
            }),
        });
        drop(save);
        assert!(closed.load(Ordering::Acquire));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_poi_resolution_panic_refuses_only_that_record() {
        let dir = tempfile::tempdir().unwrap();
        let open = || SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD, None);
        let tables = Arc::new(SaveTables {
            block_names: Vec::new(),
            block_ids: FxHashMap::default(),
            default_state: Vec::new(),
            block_entity: Vec::new(),
            heightmaps: crate::assets::Properties::for_tests(&[]),
            air: 0,
            poi: vec![Some(("minecraft:home", 1))],
        });
        // Resolving a POI for this synthetic out-of-world chunk overflows its block position.
        let key = (i32::MAX, 0);
        let invalid = Record::Poi(Arc::new(Chunk::empty(key.0, key.1)), tables, None);
        let good = Arc::new(NamedTag {
            name: "".into(),
            tag: Tag::compound([("marker", Tag::Int(3))]),
        });
        let save = open();
        save.queue(
            Folder::Poi,
            vec![(key, invalid), ((0, 0), Record::Tag(good.clone()))],
            true,
        )
        .unwrap();
        assert_eq!(save.record_save_failures(), 1);
        let disk = open();
        assert_eq!(
            disk.read_record_raw("poi", 0, 0).as_ref(),
            Some(good.as_ref())
        );
        assert!(disk.read_record_raw("poi", key.0, key.1).is_none());
    }

    #[test]
    fn a_region_sync_failure_fails_the_barrier_but_siblings_still_sync() {
        let dir = tempfile::tempdir().unwrap();
        let open = || SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD, None);
        let save = open();
        let sync_attempts = Arc::new(AtomicUsize::new(0));
        let attempts = sync_attempts.clone();
        let kind = std::io::ErrorKind::PermissionDenied;
        *save.writer.lock().unwrap() = Some(save.start_writer(
            move |file| {
                if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                    return Err(kind.into());
                }
                file.sync_data()
            },
            RegionFile::sync_all,
        ));
        let record = || NamedTag {
            name: "".into(),
            tag: Tag::compound([("marker", Tag::Int(3))]),
        };
        let error = save
            .write_records(
                "region",
                vec![((0, 0), Some(record())), ((32, 0), Some(record()))],
                true,
            )
            .unwrap_err();
        assert_eq!(error.downcast_ref::<std::io::Error>().unwrap().kind(), kind);
        assert_eq!(save.record_save_failures(), 0);
        assert_eq!(sync_attempts.load(Ordering::Relaxed), 2);

        // Nothing new was queued: the next flush must still force both regions, including
        // whichever one failed above. It must not carry the old error into this barrier.
        let mut forced = Vec::new();
        save.flush_with(|region| {
            forced.push(region.position().x);
            region.sync_all()
        })
        .unwrap();
        forced.sort_unstable();
        assert_eq!(forced, [0, 1]);
        assert_eq!(sync_attempts.load(Ordering::Relaxed), 2);
        assert!(save.writes_finished().unwrap());
        drop(save);
        let disk = open();
        assert_eq!(disk.read_record_raw("region", 0, 0), Some(record()));
        assert_eq!(disk.read_record_raw("region", 32, 0), Some(record()));
    }

    #[test]
    fn eviction_closes_a_region_after_its_force_failed() {
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD, None);
        let path = save.region_path("region", 0, 0);
        let storage = save.region_storage(Folder::Region);
        storage.open_cached((0, 0), true).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&[1])
            .unwrap();
        let failure = std::io::ErrorKind::PermissionDenied;
        let error = save.flush_with(|_| Err(failure.into())).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            failure
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), 1);

        for x in 1..=MAX_OPEN_REGIONS as i32 {
            assert!(storage.open_cached((x, 0), false).unwrap().is_none());
        }
        assert!(!save.regions.lock().unwrap().regions.contains_key(&(0, 0)));
        // The production eviction path pads the file before forcing and closing it.
        assert_eq!(fs::metadata(&path).unwrap().len(), 4096);
        save.flush().unwrap();
    }

    #[test]
    fn a_failed_eviction_does_not_regenerate_the_requested_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let open = || SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD, None);
        let key = (32, 0);
        let saved = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(DATA_VERSION)),
                ("Status", string("minecraft:full")),
                ("xPos", Tag::Int(key.0)),
                ("zPos", Tag::Int(key.1)),
                ("sections", Tag::List(Vec::new())),
                ("marker", Tag::Int(42)),
            ]),
        };
        open()
            .write_records("region", vec![(key, Some(saved))], true)
            .unwrap();
        let save = open();
        let storage = save.region_storage(Folder::Region);
        for x in (0..=MAX_OPEN_REGIONS as i32).filter(|&x| x != 1) {
            storage.open_cached((x, 0), x == 0).unwrap();
        }
        save.regions.lock().unwrap().close_on_evict = Some(|region| {
            assert_eq!(region.position(), ChunkPos::new(0, 0));
            Err(std::io::Error::other("injected close failure"))
        });
        let (registry, biomes) = super::super::loot_tests::fixture();
        let loaded = save
            .load(key.0, key.1, &registry, &biomes)
            .expect("load B, not generation");
        assert_eq!(
            loaded.saved.as_ref().unwrap().root.get_str("marker"),
            Some(&Tag::Int(42))
        );
        assert_eq!(save.record_save_failures(), 1);
        assert!(
            save.save_failure_reporter()
                .suppressed_summary()
                .contains("Failed to close region [0, 0] in region: injected close failure")
        );
        assert!(!save.regions.lock().unwrap().regions.contains_key(&(0, 0)));
        save.flush().unwrap();
    }

    #[test]
    fn a_second_staged_barrier_forces_the_failed_region_without_replaying_writes() {
        let dir = tempfile::tempdir().unwrap();
        let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD, None);
        let writes = Arc::new(AtomicUsize::new(0));
        let writes_on_worker = writes.clone();
        let (forced, attempts) = mpsc::channel();
        let failure = std::io::ErrorKind::PermissionDenied;
        let mut failed = false;
        *save.writer.lock().unwrap() = Some(save.start_writer(
            move |file| {
                writes_on_worker.fetch_add(1, Ordering::Relaxed);
                file.sync_data()
            },
            move |region| {
                let x = region.position().x;
                forced.send(x).unwrap();
                if x == 0 && !failed {
                    failed = true;
                    return Err(failure.into());
                }
                region.sync_all()
            },
        ));
        let record = || NamedTag {
            name: "".into(),
            tag: Tag::compound([("marker", Tag::Int(3))]),
        };
        save.write_records(
            "region",
            vec![((0, 0), Some(record())), ((32, 0), Some(record()))],
            false,
        )
        .unwrap();
        let barrier = || {
            let result = save
                .flush_later()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            let mut forced: Vec<_> = attempts.try_iter().collect();
            forced.sort_unstable();
            assert_eq!(forced, [0, 1]);
            assert_eq!(writes.load(Ordering::Relaxed), 2);
            result
        };
        let error = barrier().unwrap_err();
        assert_eq!(error.kind(), failure);
        barrier().unwrap();
    }

    #[test]
    fn a_failed_send_leaves_the_pending_disk_snapshot_readable() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, biomes) = super::super::loot_tests::fixture();
        let registry = Box::leak(Box::new(registry));
        let biomes = Arc::new(biomes);
        super::super::chunk_disk_tests::with_listener(|saves, _| {
            let save = SaveDir::new(
                dir.path().to_path_buf(),
                LevelShape::OVERWORLD,
                Some(Default::default()),
            );
            super::super::chunk_disk_tests::context(&save);
            let (send, receive) = mpsc::channel();
            drop(receive);
            *save.writer.lock().unwrap() = Some(Writer {
                send,
                thread: std::thread::spawn(|| {}),
            });

            let key = (2, -3);
            let mut chunk = Chunk::empty(key.0, key.1);
            let mut extras = ChunkExtras::default();
            extras.root.insert("test:marker".into(), Tag::Int(42));
            chunk.saved = Some(Arc::new(extras));
            assert!(
                save.save_later(&[Arc::new(chunk)], registry, &biomes)
                    .is_err()
            );
            assert!(
                save.pending.lock().unwrap()[&(Folder::Region, key.0, key.1)]
                    .1
                    .disk_job()
                    .is_some()
            );

            let (send, receive) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                send.send(save.raw_chunk(key.0, key.1)).unwrap();
            });
            let snapshot = receive
                .recv_timeout(std::time::Duration::from_secs(1))
                .expect("pending reader waited for a disconnected writer")
                .unwrap();
            reader.join().unwrap();
            assert_eq!(snapshot.tag.get("test:marker"), Some(&Tag::Int(42)));
            assert_eq!(saves.load(Ordering::Relaxed), 1);
        });
    }

    #[test]
    fn an_unexpected_writer_panic_releases_both_waits() {
        let dir = tempfile::tempdir().unwrap();
        let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD, None);
        let outstanding = save.outstanding.clone();
        *outstanding.count.lock().unwrap() = 1;
        outstanding.chunks.store(1, Ordering::Relaxed);
        let writer = std::thread::spawn(move || {
            let _completion = BatchCompletion {
                outstanding,
                chunks: 1,
                batches: 1,
            };
            panic!("injected unexpected writer panic");
        });
        let (send, receive) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            assert!(save.flush().is_err());
            assert_eq!(save.active_chunk_writes(), 0);
            assert!(save.wait_for_chunk_writes_below(0).is_err());
            send.send(()).unwrap();
        });
        assert!(writer.join().is_err());
        receive
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        waiter.join().unwrap();
    }

    #[test]
    fn save_eviction_drains_writes_without_syncing_all_cached_regions() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, biomes) = super::super::loot_tests::fixture();
        let registry = Box::leak(Box::new(registry));
        let biomes = Arc::new(biomes);
        let save = SaveDir::new(
            dir.path().to_path_buf(),
            LevelShape::OVERWORLD,
            Some(Default::default()),
        );
        super::super::chunk_disk_tests::context(&save);
        let sync_data_calls = Arc::new(AtomicUsize::new(0));
        let force_calls = Arc::new(AtomicUsize::new(0));
        let sd = sync_data_calls.clone();
        let fc = force_calls.clone();
        *save.writer.lock().unwrap() = Some(save.start_writer(
            move |file| {
                sd.fetch_add(1, Ordering::Relaxed);
                file.sync_data()
            },
            move |region| {
                fc.fetch_add(1, Ordering::Relaxed);
                region.sync_all()
            },
        ));
        let record = NamedTag {
            name: "".into(),
            tag: Tag::compound([("marker", Tag::Int(7))]),
        };
        // Seed two unrelated cached regions.
        save.write_records(
            "region",
            vec![((0, 0), Some(record.clone())), ((32, 0), Some(record))],
            false,
        )
        .unwrap();
        save.wait_for_writes(&save.admit().unwrap()).unwrap();
        let before_sync_data = sync_data_calls.load(Ordering::Relaxed);
        let before_force = force_calls.load(Ordering::Relaxed);

        let chunk = Arc::new(Chunk::empty(64, 0));
        let refused = save
            .save_eviction(&[chunk], registry, &biomes, Vec::new(), Vec::new())
            .unwrap();
        assert!(refused.is_empty());
        assert_eq!(
            force_calls.load(Ordering::Relaxed),
            before_force,
            "save_eviction must not call RegionFile::sync_all across cached regions"
        );
        // Only the evicted column's own region (not the two unrelated cached regions) synced.
        assert_eq!(
            sync_data_calls.load(Ordering::Relaxed) - before_sync_data,
            1
        );
    }

    #[test]
    fn first_region_write_does_not_disappear_from_admitted_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let root = root::RootHandle::bound(dir.path().to_path_buf(), ownership);
        let level_storage = root
            .level_storage(sunrise_core::level_key::LevelKey::OVERWORLD)
            .unwrap();
        let save = Arc::new(SaveDir::new_bound(
            &level_storage,
            LevelShape::OVERWORLD,
            None,
        ));
        let binding = save.outstanding.binding().expect("bound save");
        let file = binding.record(Folder::Region, (0, 0));
        let tag = NamedTag {
            name: "".into(),
            tag: Tag::compound([("marker", Tag::Int(99))]),
        };
        let record = Record::Tag(Arc::new(tag));
        let prepared = compress_records(&[((0, 0), &record)], 1)
            .into_iter()
            .next()
            .unwrap()
            .unwrap()
            .unwrap();
        let path = region::region_path(&save.root, Folder::Region.name(), 0, 0);

        let mut world_guard = binding.world.lock().unwrap();
        let reader_save = Arc::clone(&save);
        let reader_binding = binding.clone();
        let reader = std::thread::spawn(move || {
            let storage = reader_save.region_storage(Folder::Region);
            reader_binding
                .admitted_snapshot(
                    storage,
                    &reader_save.pending,
                    &reader_save.outstanding,
                    (0, 0),
                    true,
                )
                .map_err(|e| e.to_string())
        });
        while !save.regions.lock().unwrap().regions.contains_key(&(0, 0)) {
            std::thread::yield_now();
        }
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut region = RegionFile::open_writable(&path, true).unwrap();
        let published = world_guard.publish_region(
            &file,
            &mut region,
            RegionChange::Put(&prepared.record),
            None,
        );
        assert!(matches!(published.outcome, WriteOutcome::Durable { .. }));
        drop(region);
        drop(world_guard);

        let (read_gen, snapshot) = reader.join().unwrap().unwrap();
        let Snapshot::Saved(Some(stored)) = snapshot else {
            panic!("first region write disappeared from admitted snapshot");
        };
        let decided = binding
            .world
            .state()
            .unwrap()
            .authority()
            .publications()
            .last_decided_seq(&file)
            .expect("the first write was decided");
        assert_eq!(read_gen, EntityReadGen::Decided(decided));
        let decoded = stored.nbt(Limits::saved()).unwrap();
        assert_eq!(decoded.tag.get("marker"), Some(&Tag::Int(99)));
        let storage = save.region_storage(Folder::Region);
        assert!(storage.open_cached((0, 0), false).unwrap().is_some());
    }

    #[test]
    fn durable_entities_reads_the_decided_generation_past_a_queued_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let root = root::RootHandle::bound(dir.path().to_path_buf(), ownership.clone());
        let level_storage = root
            .level_storage(sunrise_core::level_key::LevelKey::OVERWORLD)
            .unwrap();
        let save = SaveDir::new_bound(&level_storage, LevelShape::OVERWORLD, None);
        let entity = |n: i32| Tag::compound([("UUID", Tag::IntArray(vec![n, 0, 0, 0]))]);
        save.save_entities(vec![((0, 0), vec![entity(1), entity(2)])])
            .unwrap();
        let file = save
            .outstanding
            .binding()
            .unwrap()
            .record(Folder::Entities, (0, 0));
        let decided = ownership
            .state()
            .unwrap()
            .authority()
            .publications()
            .last_decided_seq(&file)
            .expect("the first save was decided");
        let (send, receive) = mpsc::channel();
        drop(receive);
        *save.writer.lock().unwrap() = Some(Writer {
            send,
            thread: std::thread::spawn(|| {}),
        });
        assert!(
            save.save_entities_later(vec![((0, 0), vec![entity(2), entity(1)])])
                .is_err()
        );
        assert_eq!(
            save.load_entities(0, 0).unwrap(),
            vec![entity(2), entity(1)]
        );

        let (generation, roots) = save.durable_entities(0, 0).unwrap();
        assert_eq!(generation, RecordGen { file, seq: decided });
        assert_eq!(roots, vec![entity(1), entity(2)]);
    }

    #[test]
    fn load_entities_with_gen_names_the_generation_of_the_snapshot_it_read() {
        let entity = |n: i32| Tag::compound([("UUID", Tag::IntArray(vec![n, 0, 0, 0]))]);
        let unbound_dir = tempfile::tempdir().unwrap();
        let unbound = SaveDir::new(
            unbound_dir.path().to_path_buf(),
            LevelShape::OVERWORLD,
            None,
        );
        unbound
            .save_entities(vec![((0, 0), vec![entity(1)])])
            .unwrap();
        assert_eq!(
            unbound.load_entities_with_gen(0, 0).unwrap(),
            (EntityReadGen::NonDisk, vec![entity(1)])
        );

        let dir = tempfile::tempdir().unwrap();
        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let root = root::RootHandle::bound(dir.path().to_path_buf(), ownership.clone());
        let level_storage = root
            .level_storage(sunrise_core::level_key::LevelKey::OVERWORLD)
            .unwrap();
        let save = SaveDir::new_bound(&level_storage, LevelShape::OVERWORLD, None);
        save.save_entities(vec![((0, 0), vec![entity(1), entity(2)])])
            .unwrap();
        let file = save
            .outstanding
            .binding()
            .unwrap()
            .record(Folder::Entities, (0, 0));
        let decided = ownership
            .state()
            .unwrap()
            .authority()
            .publications()
            .last_decided_seq(&file)
            .expect("the first save was decided");
        assert_eq!(
            save.load_entities_with_gen(0, 0).unwrap(),
            (EntityReadGen::Decided(decided), vec![entity(1), entity(2)])
        );

        let (send, receive) = mpsc::channel();
        *save.writer.lock().unwrap() = Some(Writer {
            send,
            thread: std::thread::spawn(|| {}),
        });
        save.save_entities_later(vec![((0, 0), vec![entity(2)])])
            .unwrap();
        assert_eq!(
            save.load_entities_with_gen(0, 0).unwrap(),
            (EntityReadGen::Queued(decided + 1), vec![entity(2)])
        );
        drop(receive);
    }

    #[test]
    fn a_sibling_save_retiring_leaves_an_in_flight_group_to_decide() {
        let dir = tempfile::tempdir().unwrap();
        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let root = root::RootHandle::bound(dir.path().to_path_buf(), ownership.clone());
        let bound = |key| {
            SaveDir::new_bound(
                &root.level_storage(key).unwrap(),
                LevelShape::OVERWORLD,
                None,
            )
        };
        let a = bound(sunrise_core::level_key::LevelKey::OVERWORLD);
        let b = bound(sunrise_core::level_key::LevelKey::NETHER);
        let tag = |marker: i32| NamedTag {
            name: "".into(),
            tag: Tag::compound([("marker", Tag::Int(marker))]),
        };
        a.write_records("region", vec![((0, 0), Some(tag(1)))], true)
            .unwrap();
        let record = Record::Tag(Arc::new(tag(2)));
        let prepared = compress_records(&[((0, 0), &record)], 1)
            .into_iter()
            .next()
            .unwrap()
            .unwrap()
            .unwrap();
        let file = b
            .outstanding
            .binding()
            .expect("bound save")
            .record(Folder::Region, (0, 0));
        let path = region::region_path(&b.root, Folder::Region.name(), 0, 0);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut region = RegionFile::open_writable(&path, true).unwrap();
        let mut regions = [&mut region];
        let inputs = vec![GroupInput {
            file,
            region: 0,
            change: RegionChange::Put(&prepared.record),
            candidate: None,
        }];
        let mut group = ownership.lock().unwrap().stage_group(inputs, &mut regions);
        GroupPublication::force_staged(&mut group, &regions);
        ownership
            .lock()
            .unwrap()
            .submit_group(&mut group, &mut regions);

        a.retire()
            .expect("a sibling's in-flight group does not fail this save's retirement");

        GroupPublication::install_and_force(&mut group, &mut regions);
        ownership
            .lock()
            .unwrap()
            .decide_group(&mut group, &mut regions);
        let published = group.into_iter().next().unwrap().published();
        assert!(matches!(published.outcome, WriteOutcome::Durable { .. }));
        drop(region);
        b.write_records("region", vec![((64, 0), Some(tag(3)))], true)
            .unwrap();
        b.retire().unwrap();
        assert!(ownership.lock().unwrap().close().is_empty());
    }

    #[test]
    fn a_group_commit_killed_before_its_decisions_keeps_exactly_the_installed_headers() {
        let chunk = |marker: i32| {
            let tag = NamedTag {
                name: "".into(),
                tag: Tag::compound([("marker", Tag::Int(marker))]),
            };
            let record = Record::Tag(Arc::new(tag));
            compress_records(&[((0, 0), &record)], 1)
                .into_iter()
                .next()
                .unwrap()
                .unwrap()
                .unwrap()
                .record
        };
        let file = |x: i32| SaveFile::Region {
            dimension: "minecraft:overworld".into(),
            folder: RegionFolder::Terrain,
            chunk_x: x,
            chunk_z: 0,
        };
        for installed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut world = WorldOwnership::open(dir.path()).unwrap();
            let Ok(crate::save::ownership_log::Canonical::Region { path, .. }) =
                world.layout().canonical(&file(0))
            else {
                panic!("a terrain record maps to a region file");
            };
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut region = RegionFile::open_writable(&path, true).unwrap();
            let old = [chunk(1), chunk(2)];
            for (x, record) in (0..).zip(&old) {
                let published =
                    world.publish_region(&file(x), &mut region, RegionChange::Put(record), None);
                assert!(matches!(published.outcome, WriteOutcome::Durable { .. }));
            }
            let new = [chunk(10), chunk(20)];
            let mut regions = [&mut region];
            let inputs = (0..)
                .zip(&new)
                .map(|(x, record)| GroupInput {
                    file: file(x),
                    region: 0,
                    change: RegionChange::Put(record),
                    candidate: None,
                })
                .collect();
            let mut group = world.stage_group(inputs, &mut regions);
            GroupPublication::force_staged(&mut group, &regions);
            world.submit_group(&mut group, &mut regions);
            if installed {
                GroupPublication::install_and_force(&mut group, &mut regions);
            }
            // The kill: every intent is forced and no decision is.
            drop(group);
            drop(region);
            drop(world);

            let mut reopened = WorldOwnership::open(dir.path()).unwrap();
            for (id, result) in reopened.reconcile_open() {
                assert!(result.is_ok(), "commit {} stays undecided", id.0);
            }
            assert!(reopened.drain().is_empty());
            let mut region = RegionFile::open(&path).unwrap();
            let want = if installed { [10, 20] } else { [1, 2] };
            for (x, marker) in (0..).zip(want) {
                let stored = region.read(ChunkPos::new(x, 0)).unwrap().unwrap();
                let decoded = stored.nbt(Limits::saved()).unwrap();
                assert_eq!(decoded.tag.get("marker"), Some(&Tag::Int(marker)));
            }
        }
    }
}
