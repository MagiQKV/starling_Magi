use super::writes::{Captured, Snapshot};
use super::*;
use sunrise_level::world::EntityReadGen;

/// An entity chunk record's `Entities` roots, moved out of the decoded record.
pub(super) fn entity_roots(root: NamedTag) -> Vec<Tag> {
    match root.tag {
        Tag::Compound(mut fields) => match fields.remove_str("Entities") {
            Some(Tag::List(list)) => list,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Encodes a captured queued record or decodes the captured saved bytes; it runs after every lock is released.
fn decode_snapshot(
    snapshot: Snapshot,
    read_pending: fn(&Record) -> Option<Arc<NamedTag>>,
) -> Result<Option<NamedTag>> {
    match snapshot {
        Snapshot::Queued(record) => {
            let tag = compression_pool::catch_encoding_panic(|| Ok(read_pending(&record)))?;
            Ok(tag.map(|tag| (*tag).clone()))
        }
        Snapshot::Saved(stored) => Ok(match stored {
            Some(record) => Some(record.nbt(Limits::saved())?),
            None => None,
        }),
    }
}

/// One dimension folder (`dimensions/minecraft/<name>`). Region files are
/// read lazily by worker threads.
pub struct SaveDir {
    pub root: PathBuf,
    pub(super) save_reporting: writes::SaveReporting,
    /// The loaded catalog for stack encoding; absent for metadata-only readers.
    items: Option<Arc<crate::items::Items>>,
    pub(super) regions: Arc<RegionCache>,
    pub(super) entity_regions: Arc<RegionCache>,
    /// `PersistentEntitySectionManager` leaves a failed read pending for the life of the level.
    pub(super) failed_entity_reads: Mutex<HashSet<(i32, i32)>>,
    pub(super) poi_regions: Arc<RegionCache>,
    pub(super) pending: Arc<PendingWrites>,
    pub(super) sequence: AtomicU64,
    pub(super) disk: OnceLock<Arc<chunk_disk::DiskRuntime>>,
    pub(super) writer: Mutex<Option<Writer>>,
    pub(super) outstanding: Arc<Outstanding>,
    /// Admits writes while open; `retire` closes it for good.
    pub(super) lifecycle: Lifecycle,
    /// Set by `Persistent` before the first load.
    pub tables: OnceLock<Arc<SaveTables>>,
    pub(super) professions:
        std::sync::RwLock<Option<Arc<crate::mobs::villager::ResolvedProfessions>>>,
    pub(super) codec_context:
        std::sync::RwLock<sunrise_mod_runtime::attachments::SharedCodecContext>,
    /// A server-owned world save, not a remote cache: chunk-disk hooks need its worker context.
    pub(super) server_owned: bool,
    /// The dimension's skylight and height, from its folder name.
    pub shape: LevelShape,
    /// The region file headers kept for far readers (`far_record`).
    pub(super) far_regions: far_regions::FarRegions,
    /// Saved chunks decoded for far terrain, shared by its sampling threads
    /// (`lod_surfaces_shared`), oldest first.
    lod_decoded: Mutex<LodDecoded>,
    /// What older chunks are upgraded with, found on the first one read.
    datafix_context: OnceLock<Option<DatafixContext>>,
    /// The Overworld's old-world blending cache, read when a save is requested
    /// (installed where `SavedOldWorld` is made for this same folder).
    blending_lookup: OnceLock<BlendingLookup>,
}

/// A chunk save's region and POI records, past their snapshot callbacks and codecs.
struct ChunkSaves {
    region: Captured,
    poi: Captured,
}

impl SaveDir {
    /// This dimension's server-owned mod attachments: `data/sunrise/attachments.dat`, Sunrise's
    /// own namespace. A file that doesn't read is moved aside to `attachments.dat.corrupt`, with
    /// a warning, and the level opens without them (as vanilla's `SavedDataStorage` starts a
    /// saved data over when its file is broken), so the next save can't overwrite it.
    pub fn load_attachments(&self) -> sunrise_mod_runtime::attachments::Attachments {
        let mut path = self.attachments_path();
        let mut read = match self.read_level_dat_settled(&path) {
            Ok(read) => read,
            Err(why) => {
                log::warn!(
                    "{}: not read, a publication is undecided: {why}",
                    path.display()
                );
                return Default::default();
            }
        };
        if matches!(read, Err(DatIssue::Missing)) {
            // A dimension Horizon saved: its file, written under Sunrise's name at the next save.
            path = horizon_names::horizon_attachments_path(&self.root);
            let horizon = match self.read_level_dat_settled(&path) {
                Ok(read) => read,
                Err(why) => {
                    log::warn!(
                        "{}: not read, a publication is undecided: {why}",
                        path.display()
                    );
                    return Default::default();
                }
            };
            read = horizon;
        }
        let data = match read {
            Err(DatIssue::Missing) => return Default::default(),
            Ok(root) => match root.get("data") {
                Some(Tag::Compound(data)) => Ok(data.clone()),
                _ => Err("no data compound".to_owned()),
            },
            Err(DatIssue::Unreadable(why)) => Err(why),
        };
        data.map(sunrise_mod_runtime::attachments::Attachments::from_nbt)
            .unwrap_or_else(|why| {
                let aside = path.with_extension("dat.corrupt");
                log::warn!(
                    "{}: {why}; mod attachments start over, the file is kept as {}",
                    path.display(),
                    aside.display()
                );
                self.set_level_dat_aside(&path, &aside);
                Default::default()
            })
    }

    /// A level data file read once its publications are decided when bound; `Err` while one stays undecided.
    fn read_level_dat_settled(&self, path: &Path) -> Result<std::result::Result<Tag, DatIssue>> {
        let Some(binding) = self.outstanding.binding() else {
            return Ok(try_read_dat(path));
        };
        binding.settled_data(path, || try_read_dat(path))
    }

    /// `read_dat` through the world's reader fence, for read-only loads.
    fn read_level_dat_ok(&self, path: &Path) -> Option<Tag> {
        match self.read_level_dat_settled(path) {
            Ok(read) => read.ok(),
            Err(why) => {
                log::warn!(
                    "{}: not read, a publication is undecided: {why}",
                    path.display()
                );
                None
            }
        }
    }

    /// Settles `path`, builds replacement NBT from the settled generation, and writes or publishes it.
    fn update_level_dat(
        &self,
        path: &Path,
        build: impl FnOnce(std::result::Result<Tag, DatIssue>) -> Result<Option<Tag>>,
    ) -> Result<()> {
        match self.outstanding.binding() {
            Some(binding) => binding.update_data(path, build),
            None => match build(try_read_dat(path))? {
                Some(tag) => write_dat(path, tag),
                None => Ok(()),
            },
        }
    }

    /// `read_saved_data` through the world's reader fence.
    fn read_saved_level_data(&self, name: &str) -> Option<Tag> {
        self.read_level_dat_ok(&saved_data_path(&self.root, name))?
            .get("data")
            .cloned()
    }

    /// Moves an unreadable level data file aside, as a published removal when this level is bound.
    fn set_level_dat_aside(&self, path: &Path, aside: &Path) {
        let Ok(_ticket) = self.admit() else {
            return;
        };
        let moved = match self.outstanding.binding() {
            Some(binding) => binding
                .set_data_aside(path, aside)
                .map_err(|why| why.to_string()),
            None => fs::rename(path, aside).map_err(|why| why.to_string()),
        };
        if let Err(why) = moved {
            log::warn!("{}: not moved aside: {why}", path.display());
        }
    }

    /// Install the server's read-only attachment codec context for save-time
    /// snapshot encoding and chunk-disk callbacks.
    pub fn install_codec_context(
        &self,
        codec: sunrise_mod_runtime::attachments::SharedCodecContext,
    ) {
        *self
            .codec_context
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = codec;
    }

    pub(super) fn codec_context(&self) -> sunrise_mod_runtime::attachments::SharedCodecContext {
        self.codec_context
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Save this dimension's server-owned mod attachments; nothing while it has none and never had.
    pub fn save_attachments(
        &self,
        attachments: &sunrise_mod_runtime::attachments::Attachments,
    ) -> Result<()> {
        let path = self.attachments_path();
        let codec_ctx = self.codec_context();
        let data =
            attachments.to_nbt_for_save(codec_ctx.as_ref(), |owner, namespace, name, error| {
                mod_api::__private::report_attachment_save_error(
                    sunrise_mod_runtime::attachments::Holder::Level,
                    owner,
                    namespace,
                    name,
                    error,
                );
            });
        let _ticket = self.admit()?;
        // Emptied after a Horizon file was read: an empty file under Sunrise's name keeps it unread.
        if data.is_empty()
            && !path.exists()
            && !horizon_names::horizon_attachments_path(&self.root).exists()
        {
            return Ok(());
        }
        self.write_level_dat(
            &path,
            Tag::compound([
                ("data", Tag::Compound(data)),
                ("DataVersion", Tag::Int(DATA_VERSION)),
            ]),
        )
    }

    /// Writes a level data file: published through the world's log when this level is bound, as vanilla writes it when no session owns it.
    fn write_level_dat(&self, path: &Path, tag: Tag) -> Result<()> {
        match self.outstanding.binding() {
            Some(binding) => {
                let bytes = crate::lan::playerdata::encode_dat(tag)?;
                binding.publish_data(path, Some(bytes.as_slice()))
            }
            None => write_dat(path, tag),
        }
    }

    /// Removes a level data file; an absent one is not an error.
    fn remove_level_dat(&self, path: &Path) -> Result<()> {
        if !path.try_exists()? {
            return Ok(());
        }
        match self.outstanding.binding() {
            Some(binding) => binding.publish_data(path, None),
            None => match fs::remove_file(path) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
                _ => Ok(()),
            },
        }
    }

    fn attachments_path(&self) -> PathBuf {
        self.root
            .join("data")
            .join("sunrise")
            .join("attachments.dat")
    }

    fn entity_metadata_path(&self) -> PathBuf {
        self.root
            .join("data")
            .join("sunrise")
            .join("entity_metadata.dat")
    }

    /// Versioned, engine-owned entity metadata (`data/sunrise/entity_metadata.dat`):
    /// returns the dragon UUIDs whose `living_death` was vetoed and whether the file
    /// exists on disk. Never reads arbitrary raw entity NBT fields.
    pub fn load_dragon_death_canceled(&self) -> (HashSet<[i32; 4]>, bool) {
        const VERSION: i32 = 1;
        let path = self.entity_metadata_path();
        let read = match self.read_level_dat_settled(&path) {
            Ok(read) => read,
            Err(why) => {
                log::warn!(
                    "{}: not read, a publication is undecided: {why}",
                    path.display()
                );
                return (HashSet::new(), true);
            }
        };
        match read {
            Err(DatIssue::Missing) => (HashSet::new(), false),
            Ok(root) => {
                if root.get("version") != Some(&Tag::Int(VERSION)) {
                    log::warn!(
                        "{}: unsupported entity metadata version; ignoring persisted dragon vetoes",
                        path.display()
                    );
                    return (HashSet::new(), true);
                }
                let mut out = HashSet::new();
                if let Some(Tag::List(entries)) = root.get("dragon_death_canceled") {
                    for entry in entries {
                        if let Tag::IntArray(words) = entry
                            && words.len() == 4
                        {
                            out.insert([words[0], words[1], words[2], words[3]]);
                        }
                    }
                }
                (out, true)
            }
            Err(DatIssue::Unreadable(why)) => {
                let aside = path.with_extension("dat.corrupt");
                log::warn!(
                    "{}: {why}; engine entity metadata starts over, the file is kept as {}",
                    path.display(),
                    aside.display()
                );
                self.set_level_dat_aside(&path, &aside);
                (HashSet::new(), false)
            }
        }
    }

    /// Persist versioned, engine-owned dragon death-veto metadata; removes the file
    /// when empty and writes nothing when already absent.
    pub fn save_dragon_death_canceled(&self, uuids: &HashSet<[i32; 4]>) -> Result<()> {
        const VERSION: i32 = 1;
        let path = self.entity_metadata_path();
        let _ticket = self.admit()?;
        if uuids.is_empty() {
            return self.remove_level_dat(&path);
        }
        let mut sorted: Vec<[i32; 4]> = uuids.iter().copied().collect();
        sorted.sort_unstable();
        let list = sorted
            .into_iter()
            .map(|u| Tag::IntArray(u.to_vec()))
            .collect();
        self.write_level_dat(
            &path,
            Tag::compound([
                ("DataVersion", Tag::Int(DATA_VERSION)),
                ("version", Tag::Int(VERSION)),
                ("dragon_death_canceled", Tag::List(list)),
            ]),
        )
    }

    /// The saves of a level of `shape` at `root` (its dimension folder).
    pub fn new(root: PathBuf, shape: LevelShape, items: Option<Arc<crate::items::Items>>) -> Self {
        Self {
            save_reporting: writes::SaveReporting::new(
                root.clone(),
                "minecraft:overworld",
                Arc::default(),
                crate::chunk_io::PROCESS_REPORTS.clone(),
            ),
            root,
            items,
            regions: Default::default(),
            entity_regions: Default::default(),
            failed_entity_reads: Default::default(),
            poi_regions: Default::default(),
            pending: Default::default(),
            sequence: AtomicU64::new(0),
            disk: OnceLock::new(),
            writer: Mutex::new(None),
            outstanding: Default::default(),
            lifecycle: Default::default(),
            tables: OnceLock::new(),
            professions: Default::default(),
            codec_context: Default::default(),
            server_owned: false,
            shape,
            far_regions: Default::default(),
            lod_decoded: Default::default(),
            datafix_context: OnceLock::new(),
            blending_lookup: OnceLock::new(),
        }
    }
    /// The saves of level `storage`, bound at construction to its world's publication and reader fence.
    pub fn new_bound(
        storage: &root::LevelStorage,
        shape: LevelShape,
        items: Option<Arc<crate::items::Items>>,
    ) -> Self {
        let save = Self::new(storage.dir().to_owned(), shape, items);
        save.attach_ownership(storage)
            .expect("a level's own folder binds to its storage");
        save
    }

    /// Share the world's record diagnostic sink across its levels, before any writes.
    pub fn set_save_reporting(
        &mut self,
        world_root: PathBuf,
        dimension: &'static str,
        reporter: Arc<crate::chunk_io::SaveFailureReporter>,
        inbox: Arc<crate::chunk_io::Reports>,
    ) {
        self.save_reporting = writes::SaveReporting::new(world_root, dimension, reporter, inbox);
    }

    pub fn chunk_reports(&self) -> &Arc<crate::chunk_io::Reports> {
        &self.save_reporting.inbox
    }

    pub fn save_failure_reporter(&self) -> &Arc<crate::chunk_io::SaveFailureReporter> {
        &self.save_reporting.reporter
    }

    pub(super) fn region_storage(&self, folder: Folder) -> RegionStorage<'_> {
        RegionStorage {
            root: &self.root,
            folder,
            cache: match folder {
                Folder::Region => &self.regions,
                Folder::Entities => &self.entity_regions,
                Folder::Poi => &self.poi_regions,
            },
            reporting: &self.save_reporting,
        }
    }

    pub(super) fn items_for_save(&self) -> Result<&Arc<crate::items::Items>> {
        self.items
            .as_ref()
            .ok_or_else(|| "cannot save chunks without a loaded item catalog".into())
    }
    /// Mark this as a server-owned world save, not a remote cache.
    pub fn mark_server_owned(&mut self) {
        self.server_owned = true;
    }
    /// Lets saves of this folder take an old chunk's calculated blending data
    /// (`lookup` must not calculate). Set once, before the folder saves.
    pub fn set_blending_lookup(&self, lookup: BlendingLookup) {
        let _ = self.blending_lookup.set(lookup);
    }
    /// The calculated blending data of the old chunk at `x, z`, if this folder
    /// has a lookup and its cache holds one.
    pub fn calculated_blending(&self, x: i32, z: i32) -> Option<Arc<BlendingData>> {
        self.blending_lookup.get().and_then(|lookup| lookup(x, z))
    }
    /// 26.3's TicketStorage: persistent tickets live in each dimension's
    /// data/minecraft/chunk_tickets.dat, with ChunkPos.CODEC's [x, z] int array.
    pub fn load_forced_chunks(&self) -> HashSet<(i32, i32)> {
        let Some(data) = self.read_saved_level_data("chunk_tickets") else {
            return HashSet::new();
        };
        let Some(Tag::List(tickets)) = data.get("tickets") else {
            return HashSet::new();
        };
        tickets
            .iter()
            .filter(|t| is_forced_ticket(t))
            .filter_map(|t| match t.get("chunk_pos")? {
                Tag::IntArray(pos) if pos.len() == 2 => Some((pos[0], pos[1])),
                _ => None,
            })
            .collect()
    }
    /// The saved `PORTAL` tickets, for `TicketStorage.activateAllDeactivatedTickets`
    /// (`Ticket.CODEC`: a non-negative level, `ticks_left` 0 when missing).
    pub fn load_portal_tickets(&self) -> Vec<crate::ticket_levels::PortalTicket> {
        let Some(Tag::List(tickets)) = self
            .read_saved_level_data("chunk_tickets")
            .and_then(|d| d.get("tickets").cloned())
        else {
            return Vec::new();
        };
        tickets
            .iter()
            .filter(|t| is_portal_ticket(t))
            .filter_map(|t| {
                let chunk = match t.get("chunk_pos")? {
                    Tag::IntArray(pos) if pos.len() == 2 => (pos[0], pos[1]),
                    _ => return None,
                };
                let level = match t.get("level")? {
                    &Tag::Int(level) if level >= 0 => level,
                    _ => return None,
                };
                let ticks_left = match t.get("ticks_left") {
                    None => 0,
                    Some(&Tag::Long(n)) => n,
                    Some(&Tag::Int(n)) => n.into(),
                    Some(&Tag::Short(n)) => n.into(),
                    Some(&Tag::Byte(n)) => n.into(),
                    Some(_) => return None,
                };
                Some(crate::ticket_levels::PortalTicket {
                    chunk,
                    level,
                    ticks_left,
                })
            })
            .collect()
    }
    /// `TicketStorage.packTickets`: the forced chunks and the `PORTAL` tickets
    /// the level holds now, in place of the ones saved before.
    pub fn save_chunk_tickets(
        &self,
        forced: &HashSet<(i32, i32)>,
        portal: &[crate::ticket_levels::PortalTicket],
    ) -> Result<()> {
        let _ticket = self.admit()?;
        let path = saved_data_path(&self.root, "chunk_tickets");
        self.update_level_dat(&path, |settled| {
            if forced.is_empty() && portal.is_empty() && matches!(settled, Err(DatIssue::Missing)) {
                return Ok(None);
            }
            let existing = settled.ok().and_then(|root| root.get("data").cloned());
            let mut data = compound_or_empty(existing);
            // Preserve persistent tickets Sunrise does not simulate.
            let mut tickets = match data.get("tickets") {
                Some(Tag::List(tickets)) => tickets
                    .iter()
                    .filter(|t| !is_forced_ticket(t) && !is_portal_ticket(t))
                    .cloned()
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            let mut chunks: Vec<_> = forced.iter().copied().collect();
            chunks.sort_unstable();
            tickets.extend(chunks.into_iter().map(|(x, z)| {
                Tag::compound([
                    ("type", Tag::String("minecraft:forced".into())),
                    ("level", Tag::Int(31)),
                    ("chunk_pos", Tag::IntArray(vec![x, z])),
                ])
            }));
            tickets.extend(portal.iter().map(|t| {
                let mut ticket = Tag::compound([
                    ("type", Tag::String("minecraft:portal".into())),
                    ("level", Tag::Int(t.level)),
                    ("chunk_pos", Tag::IntArray(vec![t.chunk.0, t.chunk.1])),
                ]);
                // `optionalFieldOf("ticks_left", 0L)` leaves out its default.
                if t.ticks_left != 0 {
                    put(&mut ticket, "ticks_left", Tag::Long(t.ticks_left));
                }
                ticket
            }));
            put(&mut data, "tickets", Tag::List(tickets));
            Ok(Some(Tag::compound([
                ("data", data),
                ("DataVersion", Tag::Int(DATA_VERSION)),
            ])))
        })
    }
    /// The chunk tickets of mods (`data/sunrise/mod_chunk_tickets.dat`), kept
    /// out of vanilla's `chunk_tickets.dat` because vanilla decodes its ticket
    /// types through a registry. Each is saved under its controller's id;
    /// `slot_of` gives the slot of an id a loaded mod registered. A ticket of
    /// any other id (a mod that is gone, or a file from before controllers) is
    /// dropped with a warning, and one that doesn't read is skipped.
    pub fn load_mod_tickets(&self, slot_of: impl Fn(&str) -> Option<u32>) -> Vec<ModTicket> {
        let Some(root) = self.read_level_dat_ok(&self.mod_tickets_path()) else {
            return Vec::new();
        };
        let Some(Tag::List(tickets)) = root.get("data").and_then(|data| data.get("tickets")) else {
            return Vec::new();
        };
        let mut dropped = std::collections::BTreeSet::new(); // LOOKUP
        let loaded = tickets
            .iter()
            .filter_map(|tag| {
                let Some((controller, ticket)) = mod_ticket_from_nbt(tag) else {
                    log::warn!("Dropping a saved mod chunk ticket that has no readable controller");
                    return None;
                };
                let Some(slot) = slot_of(&controller) else {
                    dropped.insert(controller);
                    return None;
                };
                Some(ModTicket {
                    controller: slot,
                    ..ticket
                })
            })
            .collect();
        // ORDER-FREE: sorted keys
        for controller in dropped {
            log::warn!(
                "Dropping the saved chunk tickets of ticket controller {controller}: no loaded mod registers it"
            );
        }
        loaded
    }
    /// Save the tickets of mods under their controllers' ids (`id_of` gives the id of a slot);
    /// nothing while there are none and never were.
    pub fn save_mod_tickets(
        &self,
        tickets: &ModTickets,
        id_of: impl Fn(u32) -> Option<&'static str>,
    ) -> Result<()> {
        let path = self.mod_tickets_path();
        let list: Vec<Tag> = tickets
            .to_save()
            .filter_map(|t| Some(mod_ticket_to_nbt(t, id_of(t.controller)?)))
            .collect();
        let _ticket = self.admit()?;
        if list.is_empty() && !path.exists() {
            return Ok(());
        }
        self.write_level_dat(
            &path,
            Tag::compound([
                ("data", Tag::compound([("tickets", Tag::List(list))])),
                ("DataVersion", Tag::Int(DATA_VERSION)),
            ]),
        )
    }
    fn mod_tickets_path(&self) -> PathBuf {
        self.root
            .join("data")
            .join("sunrise")
            .join("mod_chunk_tickets.dat")
    }
    pub(super) fn region_path(&self, folder: &str, rx: i32, rz: i32) -> PathBuf {
        region_path(&self.root, folder, rx, rz)
    }
    /// The chunks of a region file that an older version generated, as
    /// `IOWorker.createOldDataForRegion` finds them (bit `x + z * 32`): saved
    /// before DataVersion 4997, or with `blending_data`.
    pub fn old_chunk_bits(&self, rx: i32, rz: i32) -> [u64; 16] {
        let mut bits = [0u64; 16];
        let Ok(region) = RegionFile::open(self.region_path("region", rx, rz)) else {
            return bits;
        };
        let present: Vec<ChunkPos> = region.chunks().map(|(pos, _)| pos).collect();
        drop(region);
        for pos in present {
            // `IOWorker` reads the record as saved, before any upgrade.
            let Some(root) = self.read_record_raw("region", pos.x, pos.z) else {
                continue;
            };
            if record_is_old(&root) {
                let index = ((pos.x & 31) + (pos.z & 31) * 32) as usize;
                bits[index / 64] |= 1 << (index % 64);
            }
        }
        bits
    }
    /// Whether the saved chunk at `x, z` is old ([`Self::old_chunk_bits`]'s test), from its
    /// record alone: false for a chunk not saved.
    pub fn is_old_chunk(&self, x: i32, z: i32) -> bool {
        self.read_record_raw("region", x, z)
            .is_some_and(|root| record_is_old(&root))
    }
    /// A saved chunk brought to the current version, for the readers of its
    /// fields that `load` does not decode (`blending_data`).
    pub fn raw_chunk(&self, x: i32, z: i32) -> Option<NamedTag> {
        self.read_record("region", x, z)
    }
    /// The references a saved chunk keeps for its structure start `name`
    /// (`StructureStart.getReferences`, saved as `references`): 0 for a chunk
    /// not saved yet, a start it does not have or one without the field.
    pub fn start_references(&self, x: i32, z: i32, name: &str) -> i32 {
        let Some(root) = self.read_record("region", x, z) else {
            return 0;
        };
        match root
            .tag
            .get("structures")
            .and_then(|s| s.get("starts"))
            .and_then(|s| s.get(name))
            .and_then(|s| s.get("references"))
        {
            Some(Tag::Int(n)) => *n,
            _ => 0,
        }
    }
    /// A record as saved: the pending write first, then the region file.
    pub(super) fn read_record_raw(&self, folder: &str, x: i32, z: i32) -> Option<NamedTag> {
        self.try_read_record_raw(folder, x, z, Record::tag_for_metadata)
            .inspect_err(|e| {
                self.chunk_reports()
                    .report_load_failure(&self.root, x, z, e)
            })
            .ok()
            .flatten()
    }
    /// `read_record_raw`, telling a record that isn't there (`Ok(None)`) from a read that failed.
    fn try_read_record_raw(
        &self,
        folder: &str,
        x: i32,
        z: i32,
        read_pending: fn(&Record) -> Option<Arc<NamedTag>>,
    ) -> Result<Option<NamedTag>> {
        self.read_current(Folder::of(folder), x, z, true, read_pending)
    }
    /// `read_current` without the generation.
    fn read_current(
        &self,
        kind: Folder,
        x: i32,
        z: i32,
        open: bool,
        read_pending: fn(&Record) -> Option<Arc<NamedTag>>,
    ) -> Result<Option<NamedTag>> {
        self.read_current_with_gen(kind, x, z, open, read_pending)
            .map(|(_, record)| record)
    }
    /// A record's current snapshot, the queued write else the saved one, and its generation: a bound folder captures both under one admission (fence settled, region admitted) and the record is decoded after it; an unbound folder has no generation.
    fn read_current_with_gen(
        &self,
        kind: Folder,
        x: i32,
        z: i32,
        open: bool,
        read_pending: fn(&Record) -> Option<Arc<NamedTag>>,
    ) -> Result<(EntityReadGen, Option<NamedTag>)> {
        let storage = self.region_storage(kind);
        let Some(binding) = self.outstanding.binding() else {
            let queued = self
                .pending
                .lock()
                .map_err(|_| "pending writes poisoned")?
                .get(&(kind, x, z))
                .map(|(_, record)| record.clone());
            let record = match queued {
                Some(record) => decode_snapshot(Snapshot::Queued(record), read_pending),
                None if open => region::read_region_record_bound(storage, None, x, z),
                None => region::read_region_record_readonly(storage, None, x, z),
            }?;
            return Ok((EntityReadGen::NonDisk, record));
        };
        let (read_gen, snapshot) =
            binding.admitted_snapshot(storage, &self.pending, &self.outstanding, (x, z), open)?;
        Ok((read_gen, decode_snapshot(snapshot, read_pending)?))
    }
    /// A record brought to the current version (`upgrade_record`); `Err` when that failed.
    fn try_read_record(
        &self,
        folder: &str,
        x: i32,
        z: i32,
        read_pending: fn(&Record) -> Option<Arc<NamedTag>>,
    ) -> Result<Option<NamedTag>> {
        self.try_read_record_with_gen(folder, x, z, read_pending)
            .map(|(_, record)| record)
    }
    /// `try_read_record` with the generation `read_current_with_gen` captured.
    fn try_read_record_with_gen(
        &self,
        folder: &str,
        x: i32,
        z: i32,
        read_pending: fn(&Record) -> Option<Arc<NamedTag>>,
    ) -> Result<(EntityReadGen, Option<NamedTag>)> {
        let (read_gen, record) =
            self.read_current_with_gen(Folder::of(folder), x, z, true, read_pending)?;
        let Some(mut record) = record else {
            return Ok((read_gen, None));
        };
        self.upgrade_record(Folder::of(folder), &mut record)?;
        Ok((read_gen, Some(record)))
    }
    /// A record brought to the current version (`upgrade_record`).
    pub(super) fn read_record(&self, folder: &str, x: i32, z: i32) -> Option<NamedTag> {
        self.try_read_record(folder, x, z, Record::tag_for_metadata)
            .inspect_err(|e| {
                self.chunk_reports()
                    .report_load_failure(&self.root, x, z, e)
            })
            .ok()
            .flatten()
    }
    pub(super) fn upgrade_record(&self, folder: Folder, record: &mut NamedTag) -> Result<()> {
        upgrade_record(folder, record, || {
            self.datafix_context
                .get_or_init(|| DatafixContext::of(&self.root))
                .as_ref()
        })
    }
    /// `ChunkMap.handleChunkLoadFailure`: once this chunk's read failure has been reported,
    /// let generation replace it, as `ChunkMap.createEmptyChunk` does.
    pub fn load(&self, x: i32, z: i32, registry: &BlockRegistry, biomes: &Biomes) -> Option<Chunk> {
        let mut chunk = self.try_load(x, z, registry, biomes).ok().flatten()?;
        self.load_disk_attachments(&mut chunk, mod_api::ChunkDiskKind::Full);
        Some(chunk)
    }
    /// `load`, telling a chunk that isn't saved as a full chunk (`Ok(None)`) from a read that
    /// failed (`Err`): a later read may succeed.
    pub(super) fn try_load(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> std::result::Result<Option<Chunk>, ()> {
        let Some(root) = self
            .try_read_record("region", x, z, Record::tag)
            .map_err(|e| {
                self.chunk_reports()
                    .report_load_failure(&self.root, x, z, &e)
            })?
        else {
            return Ok(None);
        };
        let tables = self.tables.get().map(|t| &**t);
        let Some(mut chunk) = decode_with(&root, registry, biomes, tables, self.shape.column())
        else {
            return Ok(None);
        };
        load_light(&root.tag, &mut chunk, self.shape.sky_light);
        chunk.entities = sunrise_world::chunk::legacy_entities(&root.tag);
        Ok(Some(chunk))
    }
    /// Read the last saved state of full chunk `(x, z)` from pending writes or its `.mca` file
    /// directly read-only, without touching gameplay `RegionCache`, loading entities, or firing
    /// mod hooks. Safe to call concurrently from background worker threads.
    pub fn read_saved_chunk_readonly(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Result<Option<Chunk>> {
        let Some(mut root) =
            self.read_current(Folder::Region, x, z, false, Record::tag_for_metadata)?
        else {
            return Ok(None);
        };
        self.upgrade_record(Folder::Region, &mut root)?;
        let Some(mut chunk) = decode_readonly_full(&root, (x, z), registry, biomes, self.shape)?
        else {
            return Ok(None);
        };
        load_light(&root.tag, &mut chunk, self.shape.sky_light);
        Ok(Some(chunk))
    }
    /// List chunk coordinates present in region `(rx, rz)`'s 8 KiB sector header unioned with
    /// pending unflushed writes (excluding pending deletes), without decompressing chunk payloads.
    pub fn saved_region_chunks(&self, rx: i32, rz: i32) -> Result<Vec<[i32; 2]>> {
        // Snapshot pending writes BEFORE reading the region header so a chunk flushed between the
        // two steps cannot be missed (`writes.rs` removes from `pending` only after writing disk).
        let mut pending_added = Vec::new();
        let mut pending_deleted = Vec::new();
        {
            let pending = self.pending.lock().map_err(|_| "pending writes poisoned")?;
            for (&(folder, x, z), (_, record)) in pending.iter() {
                if folder == Folder::Region && (x >> 5) == rx && (z >> 5) == rz {
                    if matches!(record.source(), Record::Delete) {
                        pending_deleted.push([x, z]);
                    } else {
                        pending_added.push([x, z]);
                    }
                }
            }
        }
        let storage = self.region_storage(Folder::Region);
        let binding = self.outstanding.binding();
        let mut chunks = region::list_region_chunks_readonly(storage, binding.as_ref(), rx, rz)?;
        if !pending_deleted.is_empty() {
            chunks.retain(|pos| !pending_deleted.contains(pos));
        }
        chunks.extend(pending_added);
        chunks.sort_unstable();
        chunks.dedup();
        Ok(chunks)
    }
    /// A proto chunk saved before it became final (`decode_proto`).
    pub fn load_proto(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<SavedProto> {
        let mut proto = self.decode_saved_proto(x, z, registry, biomes)?;
        self.load_disk_attachments(&mut proto.column, mod_api::ChunkDiskKind::Proto);
        Some(proto)
    }

    pub(super) fn decode_saved_proto(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<SavedProto> {
        let root = self.read_record("region", x, z)?;
        let tables = self.tables.get().map(|t| &**t);
        decode_proto(&root, registry, biomes, tables, self.shape.column())
    }
    /// Queue proto chunks for the writer thread; loads see them meanwhile.
    pub fn save_protos(
        &self,
        protos: Vec<SavedProto>,
        registry: &'static BlockRegistry,
        biomes: &Arc<Biomes>,
    ) -> Result<()> {
        biomes.ensure_saveable()?;
        let encoding = Arc::new(Encoding {
            items: self.items_for_save()?.clone(),
            registry,
            biomes: biomes.clone(),
            tables: self.tables.get().cloned(),
            shape: self.shape,
        });
        let records = protos
            .into_iter()
            .map(|p| {
                (
                    (p.column.x, p.column.z),
                    Record::Proto(Arc::new(p), encoding.clone()),
                )
            })
            .collect();
        self.queue(Folder::Region, records, false)
    }
    /// Whether an earlier entity read for `(x, z)` failed, leaving the entity chunk pending.
    pub fn is_entity_read_failed(&self, x: i32, z: i32) -> bool {
        self.failed_entity_reads.lock().unwrap().contains(&(x, z))
    }
    /// Leaves entity chunk `(x, z)` pending until the level closes and reports why its read failed.
    pub fn mark_entity_read_failed(&self, x: i32, z: i32, error: &str) {
        self.failed_entity_reads.lock().unwrap().insert((x, z));
        log::error!("Failed to load entity chunk {x},{z}: {error}");
        self.chunk_reports()
            .report_load_failure(&self.root, x, z, &error);
    }
    /// `EntityStorage.loadEntities`: read `entities/` separately from the terrain.
    /// An absent record is empty; a failed read leaves the entity chunk pending until the level closes.
    pub fn load_entities(&self, x: i32, z: i32) -> Result<Vec<Tag>> {
        self.load_entities_with_gen(x, z).map(|(_, tags)| tags)
    }
    /// `load_entities` with the generation of the snapshot it read: the queued write's reserved target, the decided generation of the saved record, or `NonDisk` for a folder no ownership log binds.
    pub fn load_entities_with_gen(&self, x: i32, z: i32) -> Result<(EntityReadGen, Vec<Tag>)> {
        if self.is_entity_read_failed(x, z) {
            return Err("an earlier entity chunk read failed".into());
        }
        let (read_gen, record) = self
            .try_read_record_with_gen("entities", x, z, Record::tag_for_metadata)
            .inspect_err(|e| self.mark_entity_read_failed(x, z, &e.to_string()))?;
        Ok((read_gen, record.map_or_else(Vec::new, entity_roots)))
    }
    /// Write `chunks` into their region files and wait until they are on disk.
    pub fn save(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Result<usize> {
        biomes.ensure_saveable()?;
        let items = self.items_for_save()?;
        if let Some(result) = self.save_disk_sync(chunks, registry, biomes, items) {
            return result;
        }
        let tables = self.tables.get().map(|t| &**t);
        let codec_ctx = self.codec_context();
        let records = chunks
            .iter()
            .filter_map(|c| {
                let key = (c.x, c.z);
                match compression_pool::catch_encoding_panic(|| {
                    let blending = self.calculated_blending(c.x, c.z);
                    Ok(encode_saved(
                        c,
                        registry,
                        biomes,
                        tables,
                        self.shape,
                        blending.as_deref(),
                        items,
                        codec_ctx.as_ref(),
                    ))
                }) {
                    Ok(tag) => Some((key, Some(tag))),
                    Err(error) => {
                        self.report_record_failure(Folder::Region, key, &error);
                        None
                    }
                }
            })
            .collect();
        let ticket = self.admit()?;
        self.write_records_with(&ticket, "region", records, true)?;
        self.save_poi(&ticket, chunks, true)?;
        Ok(chunks.len())
    }
    pub(super) fn save_poi(
        &self,
        ticket: &WriteTicket<'_>,
        chunks: &[Arc<Chunk>],
        wait: bool,
    ) -> Result<()> {
        if self.tables.get().is_none() {
            return Ok(());
        }
        let records = self.capture_records(Folder::Poi, self.poi_records(chunks));
        self.queue_with(ticket, Folder::Poi, records, wait)
    }

    fn poi_records(&self, chunks: &[Arc<Chunk>]) -> Vec<((i32, i32), Record)> {
        let Some(tables) = self.tables.get() else {
            return Vec::new();
        };
        let professions = self
            .professions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        chunks
            .iter()
            .map(|c| {
                (
                    (c.x, c.z),
                    Record::Poi(c.clone(), tables.clone(), professions.clone()),
                )
            })
            .collect()
    }

    /// `save` on the writer thread: returns before the files are written;
    /// loads see the chunks meanwhile.
    pub fn save_later(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &'static BlockRegistry,
        biomes: &Arc<Biomes>,
    ) -> Result<usize> {
        let saves = self.capture_chunk_saves(chunks, registry, biomes)?;
        self.enqueue_chunk_saves(&self.admit()?, saves, None)?;
        Ok(chunks.len())
    }

    /// Run the chunks' snapshot callbacks and codecs; the caller admits the write afterwards.
    fn capture_chunk_saves(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &'static BlockRegistry,
        biomes: &Arc<Biomes>,
    ) -> Result<ChunkSaves> {
        let encoding = self.encoding_for_save_later(chunks, registry, biomes)?;
        let records = chunks
            .iter()
            .map(|c| {
                let blending = self.calculated_blending(c.x, c.z);
                (
                    (c.x, c.z),
                    Record::Chunk(c.clone(), encoding.clone(), blending),
                )
            })
            .collect();
        Ok(ChunkSaves {
            region: self.capture_records(Folder::Region, records),
            poi: self.capture_records(Folder::Poi, self.poi_records(chunks)),
        })
    }

    fn enqueue_chunk_saves(
        &self,
        ticket: &WriteTicket<'_>,
        saves: ChunkSaves,
        eviction: Option<&EvictionWrites>,
    ) -> Result<()> {
        self.enqueue_records(ticket, Folder::Region, saves.region, eviction)?;
        self.enqueue_records(ticket, Folder::Poi, saves.poi, eviction)
    }

    /// Save the records required by an idle column eviction and wait for queued
    /// writes to finish without forcing every cached region (`sync_all`).
    /// Returns the columns whose own records were refused or skipped; if the
    /// writer failed, eviction cannot assume any column was written.
    pub fn save_eviction(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &'static BlockRegistry,
        biomes: &Arc<Biomes>,
        entities: Vec<((i32, i32), Vec<Tag>)>,
        owned: Vec<((i32, i32), ownership_log::PublicationCandidate)>,
    ) -> Result<HashSet<(i32, i32)>> {
        let eviction = EvictionWrites::default();
        let saves = if chunks.is_empty() {
            None
        } else {
            Some(self.capture_chunk_saves(chunks, registry, biomes)?)
        };
        let records = self.entity_records(entities, Some(&eviction));
        let queued: HashSet<(i32, i32)> = records.iter().map(|(key, _)| *key).collect();
        let owned = owned
            .into_iter()
            .filter(|(key, _)| queued.contains(key))
            .collect();
        let records = self.capture_records(Folder::Entities, records);
        let ticket = self.admit()?;
        if let Some(saves) = saves {
            self.enqueue_chunk_saves(&ticket, saves, Some(&eviction))?;
        }
        self.enqueue_owned(&ticket, Folder::Entities, records, Some(&eviction), owned)?;
        self.wait_for_writes(&ticket)?;
        Ok(eviction.refused())
    }

    /// Whether this dimension folder publishes through a bound world ownership log.
    pub fn is_ownership_bound(&self) -> bool {
        self.outstanding.binding().is_some()
    }

    /// Write the entity chunks (`EntityStorage`): an empty list deletes it.
    pub fn save_entities(&self, chunks: Vec<((i32, i32), Vec<Tag>)>) -> Result<()> {
        self.queue(Folder::Entities, self.entity_records(chunks, None), true)
    }
    /// Write entity chunks with K11.O publication candidates and wait until they are on disk.
    pub fn save_entities_owned(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        owned: Vec<((i32, i32), ownership_log::PublicationCandidate)>,
    ) -> Result<()> {
        let records = self.entity_records(chunks, None);
        let queued: HashSet<(i32, i32)> = records.iter().map(|(key, _)| *key).collect();
        let owned = owned
            .into_iter()
            .filter(|(key, _)| queued.contains(key))
            .collect();
        self.queue_owned(Folder::Entities, records, owned, true)
    }
    /// `save_entities` on the writer thread. Returns the entity chunk keys
    /// actually queued (excluding any whose earlier read failed).
    pub fn save_entities_later(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
    ) -> Result<HashSet<(i32, i32)>> {
        let records = self.entity_records(chunks, None);
        let queued = records.iter().map(|(key, _)| *key).collect();
        self.queue(Folder::Entities, records, false)?;
        Ok(queued)
    }
    /// `save_entities_later` with K11.O publication candidates attached to their records.
    pub fn save_entities_later_owned(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        owned: Vec<((i32, i32), ownership_log::PublicationCandidate)>,
    ) -> Result<HashSet<(i32, i32)>> {
        let records = self.entity_records(chunks, None);
        let queued: HashSet<(i32, i32)> = records.iter().map(|(key, _)| *key).collect();
        let owned = owned
            .into_iter()
            .filter(|(key, _)| queued.contains(key))
            .collect();
        self.queue_owned(Folder::Entities, records, owned, false)?;
        Ok(queued)
    }
    /// `PersistentEntitySectionManager.storeChunkSections`: never store a pending entity chunk.
    fn entity_records(
        &self,
        mut chunks: Vec<((i32, i32), Vec<Tag>)>,
        eviction: Option<&EvictionWrites>,
    ) -> Vec<((i32, i32), Record)> {
        {
            let failed = self.failed_entity_reads.lock().unwrap();
            if !failed.is_empty() {
                chunks.retain(|(key, _)| {
                    if failed.contains(key) {
                        if let Some(eviction) = eviction {
                            eviction.refuse(*key);
                        }
                        false
                    } else {
                        true
                    }
                });
            }
        }
        chunks
            .into_iter()
            .map(|((x, z), entities)| {
                let record = if entities.is_empty() {
                    Record::Delete
                } else {
                    Record::Tag(Arc::new(NamedTag {
                        name: "".into(),
                        tag: Tag::compound([
                            ("DataVersion", Tag::Int(DATA_VERSION)),
                            ("Position", Tag::IntArray(vec![x, z])),
                            ("Entities", Tag::List(entities)),
                        ]),
                    }))
                };
                ((x, z), record)
            })
            .collect()
    }
}

impl SaveDir {
    /// `lod_surfaces`, decoded once for all far sampling threads: each saved
    /// chunk lies under far tiles of several levels, sampled on any thread.
    pub(super) fn lod_surfaces_shared(
        &self,
        x: i32,
        z: i32,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> Option<LodSurfaces> {
        if let Some((at, columns)) = self.lod_decoded.lock().unwrap().chunks.get(&(x, z))
            && at.elapsed() < LOD_DECODED_TTL
        {
            return Some(columns.clone());
        }
        let columns = self.lod_surfaces(x, z, assets, biomes)?;
        let mut decoded = self.lod_decoded.lock().unwrap();
        let fresh = (std::time::Instant::now(), columns.clone());
        if decoded.chunks.insert((x, z), fresh).is_none() {
            decoded.order.push_back((x, z));
            while decoded.order.len() > LOD_DECODED {
                if let Some(old) = decoded.order.pop_front() {
                    decoded.chunks.remove(&old);
                }
            }
        }
        Some(columns)
    }
    pub(super) fn lod_surfaces(
        &self,
        x: i32,
        z: i32,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> Option<LodSurfaces> {
        let root = self.far_record(x, z)?;
        // Proto saves may still be missing decoration from their neighbors.
        if text(root.tag.get("Status"))
            .is_some_and(|status| status != "minecraft:full" && status != "full")
        {
            return None;
        }
        decode_lod_surfaces(
            &root,
            assets,
            biomes,
            self.shape.column(),
            self.shape.sky_light,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::ownership::{
        CommitId, Generation, Location, LogEntry, PreservedPath, PublishIntent, RecordGen,
    };
    use crate::save::ownership_log::{OwnershipLog, WorldLayout, WorldOwnership};
    use smallvec::SmallVec;

    #[test]
    fn save_chunk_tickets_refuses_undecided_and_preserves_retained_on_settle() {
        let dir = tempfile::tempdir().unwrap();
        let initial_ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let initial_root = root::RootHandle::bound(dir.path().to_path_buf(), initial_ownership);
        let initial_storage = initial_root
            .level_storage(sunrise_core::level_key::LevelKey::OVERWORLD)
            .unwrap();
        let initial_save = SaveDir::new_bound(&initial_storage, LevelShape::OVERWORLD, None);
        let path = saved_data_path(&initial_save.root, "chunk_tickets");
        let start_ticket = Tag::compound([
            ("type", Tag::String("minecraft:start".into())),
            ("level", Tag::Int(22)),
            ("chunk_pos", Tag::IntArray(vec![3, 4])),
        ]);
        let forced_ticket = Tag::compound([
            ("type", Tag::String("minecraft:forced".into())),
            ("level", Tag::Int(31)),
            ("chunk_pos", Tag::IntArray(vec![1, 1])),
        ]);
        initial_save
            .write_level_dat(
                &path,
                Tag::compound([
                    (
                        "data",
                        Tag::compound([("tickets", Tag::List(vec![start_ticket, forced_ticket]))]),
                    ),
                    ("DataVersion", Tag::Int(DATA_VERSION)),
                ]),
            )
            .unwrap();
        let saved_bytes = fs::read(&path).unwrap();
        let old_digest = sunrise_core::md5::md5(&saved_bytes);
        drop(initial_save);
        drop(initial_storage);
        drop(initial_root);

        let layout = WorldLayout::new(dir.path());
        let data_file = layout.data_file(&path).unwrap();
        let prev_path = path.with_file_name("chunk_tickets.dat.prev.99");
        let tmp_path = path.with_file_name("chunk_tickets.dat.tmp.99");
        let (mut log, _) = OwnershipLog::open(&layout.log_path()).unwrap();
        log.append(&[LogEntry::Intent(PublishIntent {
            id: CommitId(99),
            target: RecordGen {
                file: data_file,
                seq: 2,
            },
            old: Generation {
                at: Location::File {
                    path: PreservedPath(prev_path.clone()),
                },
                digest: old_digest,
                len: saved_bytes.len() as u32,
            },
            prepared: Generation {
                at: Location::File {
                    path: PreservedPath(tmp_path),
                },
                digest: [0xaa; 16],
                len: 4,
            },
            receives: SmallVec::new(),
            retires: SmallVec::new(),
            holds: SmallVec::new(),
        })])
        .unwrap();
        drop(log);
        fs::write(&path, b"corrupt").unwrap();

        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let root = root::RootHandle::bound(dir.path().to_path_buf(), ownership);
        let storage = root
            .level_storage(sunrise_core::level_key::LevelKey::OVERWORLD)
            .unwrap();
        let save = SaveDir::new_bound(&storage, LevelShape::OVERWORLD, None);
        let next_forced = HashSet::from([(7, 8)]);
        assert!(save.save_chunk_tickets(&next_forced, &[]).is_err());

        fs::write(&prev_path, &saved_bytes).unwrap();
        save.save_chunk_tickets(&next_forced, &[]).unwrap();

        let settled = save.read_saved_level_data("chunk_tickets").unwrap();
        let Some(Tag::List(tickets)) = settled.get("tickets") else {
            panic!("expected tickets list after settled save");
        };
        assert!(tickets.iter().any(|t| {
            t.get("type") == Some(&Tag::String("minecraft:start".into()))
                && t.get("chunk_pos") == Some(&Tag::IntArray(vec![3, 4]))
        }));
        assert!(tickets.iter().any(|t| {
            t.get("type") == Some(&Tag::String("minecraft:forced".into()))
                && t.get("chunk_pos") == Some(&Tag::IntArray(vec![7, 8]))
        }));
    }
}
