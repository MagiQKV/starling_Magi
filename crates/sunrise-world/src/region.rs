//! Anvil region reading, export to a new region, and in-place chunk writes
//! as vanilla's `RegionFile` makes them (a file opened with `open_writable`).
//! Exports never overwrite a file: use a separate directory for offline
//! edits and copied .mcc data.
use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};
use sunrise_core::position::ChunkPos;
#[path = "region/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

/// A record exceeded the region format's compressed size admission limit.
#[derive(Debug)]
pub struct CompressedChunkLimit;

impl std::fmt::Display for CompressedChunkLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("compressed chunk limit exceeded")
    }
}

impl std::error::Error for CompressedChunkLimit {}
use {
    crate::compression::{Compression, invalid},
    sunrise_core::{
        nbt,
        nbt::{Limits, NamedTag},
    },
};

const SECTOR: usize = 4096;
const HEADER: usize = SECTOR * 2;
const MAX_COMPRESSED: usize = 64 * 1024 * 1024;

thread_local! {
    /// Decompression storage retained by each region-reading worker.
    static NBT_DECODE_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Debug)]
pub struct ChunkRecord {
    pub compression: Compression,
    pub compressed: Vec<u8>,
    pub timestamp: u32,
}
impl ChunkRecord {
    pub fn from_nbt(
        root: &NamedTag,
        compression: Compression,
        timestamp: u32,
        limits: Limits,
    ) -> io::Result<Self> {
        // `RegionFileStorage.write` is `NbtIo.write`, which has no nesting limit: a tree deeper
        // than the read limit is written, and its read fails (see `nbt`).
        let write = Limits {
            max_depth: nbt::DISK_WRITE_NESTING_GUARD.max(limits.max_depth),
            ..limits
        };
        let bytes = nbt::write_named(root, write).map_err(|e| invalid(e.to_string()))?;
        Ok(Self {
            compression,
            compressed: compression.encode(&bytes)?,
            timestamp,
        })
    }
    /// The compression byte then the compressed bytes, the payload a publication digests.
    pub fn payload(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.compressed.len() + 1);
        bytes.push(self.compression as u8);
        bytes.extend_from_slice(&self.compressed);
        bytes
    }
    /// Check the compressed payload's region-file limit before entering the write lock.
    pub fn check_compressed_size(&self) -> io::Result<()> {
        if self.compressed.len() > MAX_COMPRESSED {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                CompressedChunkLimit,
            ));
        }
        Ok(())
    }
    /// `RegionFileStorage.read`: the root read straight off the decompressing
    /// stream, so bytes after it, and a damaged stream past it, are never read.
    pub fn nbt(&self, limits: Limits) -> io::Result<NamedTag> {
        NBT_DECODE_BUFFER.with_borrow_mut(|bytes| {
            bytes.clear();
            let decoded = self
                .compression
                .decode_into(&self.compressed, limits.max_bytes, bytes);
            match nbt::read_named(bytes, limits) {
                Ok((root, _)) => Ok(root),
                Err(e) => Err(decoded.err().unwrap_or_else(|| invalid(e.to_string()))),
            }
        })
    }
}

pub struct RegionFile {
    file: File,
    writable: bool,
    path: PathBuf,
    position: ChunkPos,
    offsets: [u32; 1024],
    timestamps: [u32; 1024],
    /// The sectors in use (`RegionBitmap`): the header's two and every
    /// chunk's.
    used: Vec<bool>,
    /// The first free sector (`RegionBitmap`'s low watermark): allocation
    /// starts its first-fit search here instead of at sector 0.
    first_free: usize,
    /// The publication boundary epoch this header was last admitted at; `None` until first admitted.
    admitted: Option<u64>,
    /// Sector entries undecided or unretired publications keep allocated, carried across reopens.
    pins: Vec<u32>,
}

pub fn position_from_path(path: &Path) -> io::Result<ChunkPos> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("invalid region filename"))?;
    let parts: Vec<_> = name.split('.').collect();
    if parts.len() != 4 || parts[0] != "r" || parts[3] != "mca" {
        return Err(invalid("expected r.<x>.<z>.mca"));
    }
    let x: i32 = parts[1]
        .parse()
        .map_err(|_| invalid("invalid region x coordinate"))?;
    let z: i32 = parts[2]
        .parse()
        .map_err(|_| invalid("invalid region z coordinate"))?;
    // Regions outside this range cannot be addressed with signed chunk coordinates.
    if !(-67_108_864..=67_108_863).contains(&x) || !(-67_108_864..=67_108_863).contains(&z) {
        return Err(invalid("region coordinate outside chunk coordinate range"));
    }
    Ok(ChunkPos::new(x, z))
}

fn slot(region: ChunkPos, chunk: ChunkPos) -> io::Result<usize> {
    if chunk.region() != region {
        return Err(invalid("chunk does not belong to this region"));
    }
    let (x, z) = chunk.region_local();
    Ok(usize::from(x) + usize::from(z) * 32)
}
fn position(region: ChunkPos, index: usize) -> ChunkPos {
    ChunkPos::new(
        region.x * 32 + (index % 32) as i32,
        region.z * 32 + (index / 32) as i32,
    )
}
fn external_path(directory: &Path, chunk: ChunkPos) -> PathBuf {
    directory.join(format!("c.{}.{}.mcc", chunk.x, chunk.z))
}
/// The header of a region file, from its start: each chunk's place (sector
/// and sector count) and timestamp.
fn read_header(file: &mut File) -> io::Result<([u32; 1024], [u32; 1024])> {
    let len = file.metadata()?.len();
    // RegionFile's constructor: a short header (an empty or truncated file)
    // reads as far as it goes, the rest stays zero (no chunks).
    let mut header = [0; HEADER];
    let mut read = 0;
    while read < HEADER {
        match file.read(&mut header[read..])? {
            0 => break,
            n => read += n,
        }
    }
    let mut offsets = [0; 1024];
    let mut timestamps = [0; 1024];
    for i in 0..1024 {
        offsets[i] = u32::from_be_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());
        timestamps[i] = u32::from_be_bytes(
            header[SECTOR + i * 4..SECTOR + i * 4 + 4]
                .try_into()
                .unwrap(),
        );
        if offsets[i] == 0 {
            continue;
        }
        let start = offsets[i] >> 8;
        let count = offsets[i] & 255;
        // Vanilla drops entries that overlap the header, are empty or start past
        // the end of the file (logged as invalid sectors).
        if start < 2 || count == 0 || u64::from(start) * SECTOR as u64 > len {
            offsets[i] = 0;
        }
    }
    Ok((offsets, timestamps))
}
/// `RegionFile.getChunkDataInputStream` for the chunk the header puts at
/// `offset`: a chunk the file cannot deliver is absent (`null`), not an
/// error, so a reader skips it the way vanilla does instead of giving up on
/// the whole region.
fn read_record(
    file: &mut File,
    directory: &Path,
    chunk: ChunkPos,
    offset: u32,
    timestamp: u32,
) -> io::Result<Option<ChunkRecord>> {
    if offset == 0 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(u64::from(offset >> 8) * SECTOR as u64))?;
    let mut header = [0; 5];
    if file.read(&mut header)? < header.len() {
        return Ok(None); // "Chunk header is truncated"
    }
    let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
    if len == 0 {
        return Ok(None); // "Chunk is allocated, but stream is missing"
    }
    if len as u64 + 4 > (u64::from(offset & 255) * SECTOR as u64) {
        return Ok(None); // "Chunk stream is truncated"
    }
    let compression = Compression::try_from(header[4] & 127)?;
    let compressed = if header[4] & 128 != 0 {
        // `createExternalChunkInputStream`: the stub's length says nothing
        // about the stream in the `.mcc`, so a stub that also claims inline
        // data only warns; and a stub whose file is gone is a chunk that is
        // not there (`null`), not a damaged one.
        let path = external_path(directory, chunk);
        if !path.is_file() {
            return Ok(None);
        }
        let file = File::open(path)?;
        let mut data = Vec::new();
        file.take((MAX_COMPRESSED + 1) as u64)
            .read_to_end(&mut data)?;
        if data.len() > MAX_COMPRESSED {
            return Err(invalid("external chunk compressed limit exceeded"));
        }
        data
    } else {
        let mut data = vec![0; len - 1];
        match file.read_exact(&mut data) {
            Ok(()) => data,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
    };
    Ok(Some(ChunkRecord {
        compression,
        compressed,
        timestamp,
    }))
}
fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// One header slot exactly as its two sectors hold it on disk, never `read_header`'s normalized result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawSlot {
    pub entry: u32,
    pub timestamp: u32,
}

/// A chunk written into fresh sectors (and a pinned `.next` payload when oversized) that no header names yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedChunk {
    pub chunk: ChunkPos,
    pub entry: u32,
    pub timestamp: u32,
    pub pinned_next: Option<PathBuf>,
}

/// What a header slot publishes: the compression byte then the compressed bytes, and whether they live in a `.mcc`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedPayload {
    pub bytes: Vec<u8>,
    pub external: bool,
}

/// A region file's header slot count.
const SLOTS: usize = 1024;

/// Reads as far as the file goes and zero-fills the rest, as vanilla reads a short header.
fn read_zero_filled(file: &mut File, start: u64, buf: &mut [u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(start))?;
    let mut read = 0;
    while read < buf.len() {
        match file.read(&mut buf[read..])? {
            0 => break,
            n => read += n,
        }
    }
    buf[read..].fill(0);
    Ok(())
}

fn check_slot(slot: usize) -> io::Result<()> {
    if slot >= SLOTS {
        return Err(invalid("region header slot out of range"));
    }
    Ok(())
}

fn read_raw_slot(file: &mut File, slot: usize) -> io::Result<RawSlot> {
    check_slot(slot)?;
    let (mut entry, mut timestamp) = ([0; 4], [0; 4]);
    read_zero_filled(file, (slot * 4) as u64, &mut entry)?;
    read_zero_filled(file, (SECTOR + slot * 4) as u64, &mut timestamp)?;
    Ok(RawSlot {
        entry: u32::from_be_bytes(entry),
        timestamp: u32::from_be_bytes(timestamp),
    })
}

/// Both header sectors with every slot's bytes verbatim, then one slot replaced; no other slot is normalized or zeroed.
fn write_raw_slot(file: &mut File, slot: usize, raw: RawSlot) -> io::Result<()> {
    check_slot(slot)?;
    let mut header = vec![0; HEADER];
    read_zero_filled(file, 0, &mut header)?;
    header[slot * 4..slot * 4 + 4].copy_from_slice(&raw.entry.to_be_bytes());
    header[SECTOR + slot * 4..SECTOR + slot * 4 + 4].copy_from_slice(&raw.timestamp.to_be_bytes());
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&header)
}

/// `read_header`'s rule for an entry that overlaps the header, is empty or starts past the end of the file.
fn normalized_entry(entry: u32, len: u64) -> u32 {
    if entry == 0 {
        return 0;
    }
    let (start, count) = (entry >> 8, entry & 255);
    if start < 2 || count == 0 || u64::from(start) * SECTOR as u64 > len {
        0
    } else {
        entry
    }
}

/// A fresh read of one raw header slot; a missing file reads as an empty header.
pub fn read_raw_header_entry(path: &Path, slot: usize) -> io::Result<RawSlot> {
    check_slot(slot)?;
    match File::open(path) {
        Ok(mut file) => read_raw_slot(&mut file, slot),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(RawSlot::default()),
        Err(e) => Err(e),
    }
}

/// Rewrites one header slot in place while every other slot keeps its raw on-disk bytes; the caller forces.
pub fn write_raw_header_entry(path: &Path, slot: usize, raw: RawSlot) -> io::Result<()> {
    check_slot(slot)?;
    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(mut file) => write_raw_slot(&mut file, slot, raw),
        Err(e) if e.kind() == io::ErrorKind::NotFound && raw == RawSlot::default() => Ok(()),
        Err(e) => Err(e),
    }
}

/// A fresh read of the payload a header slot publishes; `None` where vanilla's reader delivers no chunk.
pub fn read_published_payload(path: &Path, slot: usize) -> io::Result<Option<PublishedPayload>> {
    check_slot(slot)?;
    let region = position_from_path(path)?;
    let chunk = position(region, slot);
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let raw = read_raw_slot(&mut file, slot)?;
    let len = file.metadata()?.len();
    if normalized_entry(raw.entry, len) == 0 {
        return Ok(None);
    }
    let mut stub = [0; 5];
    read_zero_filled(
        &mut file,
        u64::from(raw.entry >> 8) * SECTOR as u64,
        &mut stub,
    )?;
    let directory = path.parent().unwrap_or(Path::new("."));
    Ok(
        read_record(&mut file, directory, chunk, raw.entry, raw.timestamp)?.map(|record| {
            PublishedPayload {
                bytes: record.payload(),
                external: stub[4] & 128 != 0,
            }
        }),
    )
}

/// A chunk's canonical external payload file next to its region.
pub fn external_payload_path(directory: &Path, chunk: ChunkPos) -> PathBuf {
    external_path(directory, chunk)
}

/// Which pinned copy of an external payload a publication keeps until its decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinnedExternal {
    Next,
    Prev,
}

pub fn pinned_external_path(
    directory: &Path,
    chunk: ChunkPos,
    pin: PinnedExternal,
    id: u64,
) -> PathBuf {
    let kind = match pin {
        PinnedExternal::Next => "next",
        PinnedExternal::Prev => "prev",
    };
    directory.join(format!(".c.{}.{}.mcc.{kind}.{id}", chunk.x, chunk.z))
}

pub fn install_external_path(directory: &Path, chunk: ChunkPos, id: u64, attempt: u32) -> PathBuf {
    directory.join(format!(
        ".c.{}.{}.mcc.install.{id}.{attempt}",
        chunk.x, chunk.z
    ))
}

/// The file-name prefix shared by every install attempt of one publication.
pub fn external_install_prefix(chunk: ChunkPos, id: u64) -> String {
    format!(".c.{}.{}.mcc.install.{id}.", chunk.x, chunk.z)
}

/// The folder synced, so a create, link or rename inside it is on the disk (POSIX; NTFS journals renames).
pub fn sync_dir(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

pub fn sync_parent(path: &Path) -> io::Result<()> {
    sync_dir(
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )
}

/// A new file written and synced; it never replaces an existing one.
pub fn write_new_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// A hard link, or a synced copy where the file system cannot link; an existing `to` is an error.
pub fn link_or_copy(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::AlreadyExists
            ) =>
        {
            Err(e)
        }
        Err(_) => {
            let copied = fs::copy(from, to)
                .and_then(|_| OpenOptions::new().write(true).open(to)?.sync_all());
            if copied.is_err() {
                let _ = fs::remove_file(to);
            }
            copied
        }
    }
}

/// Materializes a fresh `install` link-or-copy of the pinned source and renames it over `canonical`; the pinned source stays.
pub fn install_from_pinned(pinned: &Path, install: &Path, canonical: &Path) -> io::Result<()> {
    remove_if_exists(install)?;
    link_or_copy(pinned, install)?;
    OpenOptions::new().write(true).open(install)?.sync_all()?;
    sync_parent(install)?;
    fs::rename(install, canonical)?;
    sync_parent(canonical)
}

/// Removes a file; a missing one is already removed.
pub fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    remove_if_exists(path)
}

/// Removes every file in `directory` whose name starts with `prefix`.
pub fn remove_prefixed(directory: &Path, prefix: &str) -> io::Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(prefix))
        {
            remove_if_exists(&entry.path())?;
        }
    }
    Ok(())
}

/// Forces one file's data and metadata through a fresh writable handle.
pub fn sync_file(path: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(path)?.sync_all()
}

/// Pins an oversized chunk's payload as `.c.X.Z.mcc.next.<id>` where no reader looks; unless `durable`, the caller forces it and its folder before any intent names it.
fn pin_next_external(
    directory: &Path,
    chunk: ChunkPos,
    id: u64,
    compressed: &[u8],
    durable: bool,
) -> io::Result<PathBuf> {
    let path = pinned_external_path(directory, chunk, PinnedExternal::Next, id);
    remove_if_exists(&path)?;
    let written = if durable {
        write_new_synced(&path, compressed).and_then(|_| sync_dir(directory))
    } else {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| file.write_all(compressed))
    };
    if let Err(e) = written {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

/// Pins the current external payload as `.c.X.Z.mcc.prev.<id>`; `None` when the chunk has none.
pub fn pin_prev_external(
    directory: &Path,
    chunk: ChunkPos,
    id: u64,
) -> io::Result<Option<PathBuf>> {
    let pinned = pin_prev_external_unsynced(directory, chunk, id)?;
    if pinned.is_some() {
        sync_dir(directory)?;
    }
    Ok(pinned)
}

/// `pin_prev_external` whose folder the caller syncs before the publication's intent.
pub fn pin_prev_external_unsynced(
    directory: &Path,
    chunk: ChunkPos,
    id: u64,
) -> io::Result<Option<PathBuf>> {
    let path = pinned_external_path(directory, chunk, PinnedExternal::Prev, id);
    match link_or_copy(&external_path(directory, chunk), &path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    Ok(Some(path))
}

/// Forces the region file and its folder through a fresh handle, so an earlier failed fsync leaves no cached evidence.
pub fn force_path(path: &Path) -> io::Result<()> {
    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file.sync_all()?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    sync_parent(path)
}

impl RegionFile {
    pub fn position(&self) -> ChunkPos {
        self.position
    }
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_owned();
        let file = File::open(&path)?;
        Self::from_file(path, file, false)
    }

    /// Open for reading and in-place writes (`write`, `clear`), creating an
    /// empty region with `create`.
    pub fn open_writable(path: impl AsRef<Path>, create: bool) -> io::Result<Self> {
        let path = path.as_ref().to_owned();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(&path)?;
        Self::from_file(path, file, true)
    }

    fn from_file(path: PathBuf, mut file: File, writable: bool) -> io::Result<Self> {
        let position = position_from_path(&path)?;
        let (offsets, timestamps) = read_header(&mut file)?;
        let mut region = Self {
            file,
            writable,
            path,
            position,
            offsets,
            timestamps,
            used: Vec::new(),
            first_free: 0,
            admitted: None,
            pins: Vec::new(),
        };
        if writable {
            region.force(0, 2);
            for offset in offsets.into_iter().filter(|&o| o != 0) {
                region.force((offset >> 8) as usize, (offset & 255) as usize);
            }
            region.first_free = region
                .used
                .iter()
                .position(|&u| !u)
                .unwrap_or(region.used.len());
        }
        Ok(region)
    }

    /// `RegionBitmap.force`.
    fn force(&mut self, start: usize, count: usize) {
        if self.used.len() < start + count {
            self.used.resize(start + count, false);
        }
        self.used[start..start + count].fill(true);
        if self.first_free >= start && self.first_free < start + count {
            self.first_free = self.used[start + count..]
                .iter()
                .position(|&u| !u)
                .map_or(self.used.len(), |i| start + count + i);
        }
    }
    /// `RegionBitmap.free`.
    fn free(&mut self, start: usize, count: usize) {
        let end = (start + count).min(self.used.len());
        if start < end {
            self.used[start..end].fill(false);
            self.first_free = self.first_free.min(start);
        }
    }
    /// `RegionBitmap.allocate`: the first run of free sectors long enough
    /// (the end of the file is free).
    fn allocate(&mut self, count: usize) -> usize {
        let mut current = self.first_free;
        loop {
            let start = (current..self.used.len())
                .find(|&s| !self.used[s])
                .unwrap_or(self.used.len());
            let end = (start..self.used.len()).find(|&s| self.used[s]);
            if end.is_none_or(|end| end - start >= count) {
                self.force(start, count);
                return start;
            }
            current = end.unwrap_or(start);
        }
    }

    /// `RegionFile.write`: the chunk goes to the first free run of sectors
    /// that holds it (an oversized one, 256 sectors or more, to its external
    /// `c.X.Z.mcc` file with a one-sector stub), the header points to it,
    /// and only then are its old sectors freed. The other chunks stay where
    /// they are. A chunk's last sector is padded with zeros.
    pub fn write(&mut self, chunk: ChunkPos, record: &ChunkRecord) -> io::Result<()> {
        let i = slot(self.position, chunk)?;
        record.check_compressed_size()?;
        let required = (record.compressed.len() + 5).div_ceil(SECTOR);
        let external = required >= 256;
        let sectors = if external { 1 } else { required };
        let start = self.allocate(sectors);
        if start + sectors > 0x100_0000 {
            self.free(start, sectors);
            return Err(invalid("region sector address limit exceeded"));
        }
        let directory = self.path.parent().unwrap_or(Path::new(".")).to_owned();
        let external_file = external_path(&directory, chunk);
        let mut data = Vec::with_capacity(sectors * SECTOR);
        if external {
            let temporary = directory.join(format!(".c.{}.{}.mcc.tmp", chunk.x, chunk.z));
            let written = File::create(&temporary)
                .and_then(|mut f| {
                    f.write_all(&record.compressed)?;
                    // The region's sync only covers the stub, not this external payload.
                    f.sync_all()
                })
                .and_then(|_| fs::rename(&temporary, &external_file));
            if let Err(e) = written {
                let _ = fs::remove_file(&temporary);
                self.free(start, sectors);
                return Err(e);
            }
            data.extend_from_slice(&1u32.to_be_bytes());
            data.push(record.compression as u8 | 128);
        } else {
            data.extend_from_slice(&(record.compressed.len() as u32 + 1).to_be_bytes());
            data.push(record.compression as u8);
            data.extend_from_slice(&record.compressed);
        }
        data.resize(sectors * SECTOR, 0);
        let written = self
            .file
            .seek(SeekFrom::Start((start * SECTOR) as u64))
            .and_then(|_| self.file.write_all(&data));
        if let Err(e) = written {
            self.free(start, sectors);
            return Err(e);
        }
        let old = self.offsets[i];
        if !external
            && old != 0
            && crate::crash_fixture::selected()
                == Some(crate::crash_fixture::CrashFixture::SaveRegion(chunk))
            && directory.ends_with("region")
        {
            // Kill with the new payload written, but the header still pointing to the old one.
            crate::crash_fixture::await_save_kill("region");
        }
        self.offsets[i] = (start as u32) << 8 | sectors as u32;
        self.timestamps[i] = record.timestamp;
        self.write_header()?;
        if !external {
            remove_if_exists(&external_file)?;
        }
        if old != 0 {
            self.free((old >> 8) as usize, (old & 255) as usize);
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A fresh read of the chunk's raw header slot through the held handle.
    pub fn raw_slot(&mut self, chunk: ChunkPos) -> io::Result<RawSlot> {
        let i = slot(self.position, chunk)?;
        read_raw_slot(&mut self.file, i)
    }

    /// The physical region's publication boundary: rereads the header when slots were installed through other handles since this one was admitted, then rebuilds the allocator from the header and every pinned entry.
    pub fn admit(&mut self, epoch: u64, pins: &[u32]) -> io::Result<()> {
        let stale = self.admitted != Some(epoch);
        if stale {
            self.file.seek(SeekFrom::Start(0))?;
            let (offsets, timestamps) = read_header(&mut self.file)?;
            self.offsets = offsets;
            self.timestamps = timestamps;
        }
        if stale || self.pins != pins {
            self.pins = pins.to_vec();
            self.rebuild_allocator()?;
        }
        self.admitted = Some(epoch);
        Ok(())
    }

    /// `RegionBitmap` rebuilt as the constructor builds it, plus the pinned entries no header names.
    fn rebuild_allocator(&mut self) -> io::Result<()> {
        if !self.writable {
            return Ok(());
        }
        let len = self.file.metadata()?.len();
        self.used.clear();
        self.first_free = 0;
        self.force(0, 2);
        let named: Vec<u32> = self
            .offsets
            .iter()
            .copied()
            .chain(self.pins.iter().map(|&entry| normalized_entry(entry, len)))
            .filter(|&entry| entry != 0)
            .collect();
        for entry in named {
            self.force((entry >> 8) as usize, (entry & 255) as usize);
        }
        self.first_free = self
            .used
            .iter()
            .position(|&u| !u)
            .unwrap_or(self.used.len());
        Ok(())
    }

    /// Publication step 1: `record` forced into fresh sectors or pinned `.next.<id>`, header and old sectors untouched.
    pub fn stage(
        &mut self,
        chunk: ChunkPos,
        record: &ChunkRecord,
        id: u64,
    ) -> io::Result<StagedChunk> {
        self.stage_with(chunk, record, id, true)
    }

    /// `stage` for a group commit: written but not forced; the caller forces this file, `pinned_next` and the folder before any intent names it.
    pub fn stage_unsynced(
        &mut self,
        chunk: ChunkPos,
        record: &ChunkRecord,
        id: u64,
    ) -> io::Result<StagedChunk> {
        self.stage_with(chunk, record, id, false)
    }

    fn stage_with(
        &mut self,
        chunk: ChunkPos,
        record: &ChunkRecord,
        id: u64,
        durable: bool,
    ) -> io::Result<StagedChunk> {
        slot(self.position, chunk)?;
        if self.admitted.is_none() {
            return Err(invalid(
                "a region allocates only after its publication boundary admits it",
            ));
        }
        record.check_compressed_size()?;
        let required = (record.compressed.len() + 5).div_ceil(SECTOR);
        let external = required >= 256;
        let sectors = if external { 1 } else { required };
        let start = self.allocate(sectors);
        if start + sectors > 0x100_0000 {
            self.free(start, sectors);
            return Err(invalid("region sector address limit exceeded"));
        }
        let directory = self.path.parent().unwrap_or(Path::new(".")).to_owned();
        let mut data = Vec::with_capacity(sectors * SECTOR);
        let mut pinned_next = None;
        if external {
            match pin_next_external(&directory, chunk, id, &record.compressed, durable) {
                Ok(path) => pinned_next = Some(path),
                Err(e) => {
                    self.free(start, sectors);
                    return Err(e);
                }
            }
            data.extend_from_slice(&1u32.to_be_bytes());
            data.push(record.compression as u8 | 128);
        } else {
            data.extend_from_slice(&(record.compressed.len() as u32 + 1).to_be_bytes());
            data.push(record.compression as u8);
            data.extend_from_slice(&record.compressed);
        }
        data.resize(sectors * SECTOR, 0);
        let written = self
            .file
            .seek(SeekFrom::Start((start * SECTOR) as u64))
            .and_then(|_| self.file.write_all(&data))
            .and_then(|_| {
                if durable {
                    self.file.sync_all()?;
                    sync_dir(&directory)?;
                }
                Ok(())
            });
        if let Err(e) = written {
            self.free(start, sectors);
            if let Some(path) = &pinned_next {
                let _ = fs::remove_file(path);
            }
            return Err(e);
        }
        let entry = (start as u32) << 8 | sectors as u32;
        // Held like a pin until the boundary next admits, so that admission frees what the decision dropped.
        self.pins.push(entry);
        Ok(StagedChunk {
            chunk,
            entry,
            timestamp: record.timestamp,
            pinned_next,
        })
    }

    /// Publication step 4's header write: one slot changes, neighbours keep their raw bytes; the caller forces.
    pub fn install_raw_slot(&mut self, chunk: ChunkPos, raw: RawSlot) -> io::Result<()> {
        let i = slot(self.position, chunk)?;
        let directory = self.path.parent().unwrap_or(Path::new("."));
        if self.offsets[i] != 0
            && raw.entry != 0
            && crate::crash_fixture::selected()
                == Some(crate::crash_fixture::CrashFixture::SaveRegion(chunk))
            && directory.ends_with("region")
        {
            // Kill with the new payload written, but the header still pointing to the old one.
            crate::crash_fixture::await_save_kill("region");
        }
        write_raw_slot(&mut self.file, i, raw)?;
        if self.offsets[i] != 0 {
            // Held like a pin until the boundary next admits, which frees it once no publication names it.
            self.pins.push(self.offsets[i]);
        }
        let normalized = normalized_entry(raw.entry, self.file.metadata()?.len());
        self.offsets[i] = normalized;
        self.timestamps[i] = raw.timestamp;
        if normalized != 0 {
            self.force((normalized >> 8) as usize, (normalized & 255) as usize);
        }
        Ok(())
    }

    /// Frees the sectors of a staged entry no intent or header ever named.
    fn release_entry(&mut self, entry: u32) {
        if entry != 0 {
            self.free((entry >> 8) as usize, (entry & 255) as usize);
        }
    }

    /// Drops a staged chunk nothing published.
    pub fn abandon(&mut self, staged: &StagedChunk) {
        self.release_entry(staged.entry);
        if let Some(path) = &staged.pinned_next {
            let _ = fs::remove_file(path);
        }
    }

    /// Publication step 5: file and folder forced through the held handle.
    pub fn force_with_directory(&self) -> io::Result<()> {
        self.sync_all()?;
        sync_parent(&self.path)
    }

    /// `RegionFile.clear`: the chunk is gone; `timestamp` marks when.
    /// Returns whether the region held it.
    pub fn clear(&mut self, chunk: ChunkPos, timestamp: u32) -> io::Result<bool> {
        let i = slot(self.position, chunk)?;
        let old = self.offsets[i];
        if old == 0 {
            return Ok(false);
        }
        self.offsets[i] = 0;
        self.timestamps[i] = timestamp;
        self.write_header()?;
        let directory = self.path.parent().unwrap_or(Path::new("."));
        remove_if_exists(&external_path(directory, chunk))?;
        self.free((old >> 8) as usize, (old & 255) as usize);
        Ok(true)
    }

    /// Flush the writes to the disk.
    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    /// `RegionFile.flush`: force file data and metadata. The read-only fallback
    /// has no writes to force (and some systems require a writable handle).
    pub fn sync_all(&self) -> io::Result<()> {
        if self.writable {
            self.file.sync_all()?;
        }
        Ok(())
    }

    /// `RegionFile.close`: pad the last sector, force data and metadata even if
    /// padding fails, then close the file on either outcome.
    pub fn close(self) -> io::Result<()> {
        self.finish()
    }

    /// `close` for a file a reader still holds: the same padding and forcing, the handle stays open.
    pub fn finish(&self) -> io::Result<()> {
        if !self.writable {
            return Ok(());
        }
        let padding = self.file.metadata().and_then(|metadata| {
            let len = metadata.len();
            let padded = len.next_multiple_of(SECTOR as u64);
            if padded == len {
                Ok(())
            } else {
                self.file.set_len(padded)
            }
        });
        self.file.sync_all().and(padding)
    }

    /// Clone the file handle so a caller can flush after releasing the region lock.
    pub fn sync_handle(&self) -> io::Result<File> {
        self.file.try_clone()
    }

    /// `RegionFile.writeHeader`: both header sectors from memory, so the
    /// entries dropped as invalid when the file was opened are zero on disk too.
    fn write_header(&mut self) -> io::Result<()> {
        let mut header = [0; HEADER];
        for i in 0..1024 {
            header[i * 4..i * 4 + 4].copy_from_slice(&self.offsets[i].to_be_bytes());
            header[SECTOR + i * 4..SECTOR + i * 4 + 4]
                .copy_from_slice(&self.timestamps[i].to_be_bytes());
        }
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header)
    }

    pub fn chunks(&self) -> impl Iterator<Item = (ChunkPos, u32)> + '_ {
        self.offsets
            .iter()
            .enumerate()
            .filter(|(_, value)| **value != 0)
            .map(|(i, _)| (position(self.position, i), self.timestamps[i]))
    }

    /// The chunk's record, `None` for a chunk the file does not hold or cannot
    /// deliver (`read_record`).
    pub fn read(&mut self, chunk: ChunkPos) -> io::Result<Option<ChunkRecord>> {
        let i = slot(self.position, chunk)?;
        let directory = self.path.parent().unwrap_or(Path::new("."));
        read_record(
            &mut self.file,
            directory,
            chunk,
            self.offsets[i],
            self.timestamps[i],
        )
    }

    /// Export all chunks, preserving untouched compressed bytes and timestamps.
    /// Overrides are keyed by chunk position; None deletes a chunk in the export.
    pub fn export(
        &mut self,
        destination: impl AsRef<Path>,
        changes: &[(ChunkPos, Option<ChunkRecord>)],
    ) -> io::Result<()> {
        let destination = destination.as_ref();
        if position_from_path(destination)? != self.position {
            return Err(invalid("export region coordinates differ"));
        }
        let mut replacements = BTreeChanges::new();
        for (chunk, record) in changes {
            let i = slot(self.position, *chunk)?;
            if replacements.insert(i, record.as_ref()).is_some() {
                return Err(invalid("duplicate chunk override"));
            }
        }
        let mut writer = RegionWriter::create(destination)?;
        for i in 0..1024 {
            let chunk = position(self.position, i);
            if let Some(record) = replacements.get(&i) {
                if let Some(record) = record {
                    writer.write(chunk, record)?;
                }
            } else if let Some(record) = self.read(chunk)? {
                writer.write(chunk, &record)?;
            }
        }
        writer.finish()
    }
}
type BTreeChanges<'a> = std::collections::BTreeMap<usize, Option<&'a ChunkRecord>>;

/// A region file's header kept without the file open: which chunks the file
/// holds and where, as of when it was read. For a reader of many chunks that
/// must not keep every file open (far terrain: a region file for each 32
/// chunks of the view), so that the header is read once and not once a chunk.
///
/// It goes stale when the file is written: `RegionFile::write` moves the
/// chunk, and frees its old sectors for the next chunk written. Whoever keeps
/// a header must know when that happens.
pub struct RegionHeader {
    path: PathBuf,
    position: ChunkPos,
    offsets: [u32; 1024],
    timestamps: [u32; 1024],
}
impl RegionHeader {
    pub fn read(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_owned();
        let position = position_from_path(&path)?;
        let (offsets, timestamps) = read_header(&mut File::open(&path)?)?;
        Ok(Self {
            path,
            position,
            offsets,
            timestamps,
        })
    }
    /// `RegionFile::read` at the place this header gives the chunk, with the
    /// file opened for this one record.
    pub fn read_chunk(&self, chunk: ChunkPos) -> io::Result<Option<ChunkRecord>> {
        let i = slot(self.position, chunk)?;
        if self.offsets[i] == 0 {
            return Ok(None);
        }
        let directory = self.path.parent().unwrap_or(Path::new("."));
        read_record(
            &mut File::open(&self.path)?,
            directory,
            chunk,
            self.offsets[i],
            self.timestamps[i],
        )
    }
}

static NEXT_TEMP: AtomicU32 = AtomicU32::new(0);

/// Writes a complete new region to a temporary sibling, then publishes it with
/// an atomic, non-overwriting hard link. Drop rolls back unpublished files.
pub struct RegionWriter {
    file: File,
    temporary: PathBuf,
    destination: PathBuf,
    position: ChunkPos,
    offsets: [u32; 1024],
    timestamps: [u32; 1024],
    next_sector: u32,
    externals: Vec<PathBuf>,
    committed: bool,
    failed: bool,
}
impl RegionWriter {
    pub fn create(destination: impl AsRef<Path>) -> io::Result<Self> {
        let destination = destination.as_ref().to_owned();
        let position = position_from_path(&destination)?;
        if destination.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination region already exists",
            ));
        }
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let (temporary, file) = loop {
            let path = parent.join(format!(
                ".sunrise-{}-{}.tmp",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => break (path, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let mut writer = Self {
            file,
            temporary,
            destination,
            position,
            offsets: [0; 1024],
            timestamps: [0; 1024],
            next_sector: 2,
            externals: Vec::new(),
            committed: false,
            failed: false,
        };
        writer.file.write_all(&[0; HEADER])?;
        Ok(writer)
    }

    pub fn write(&mut self, chunk: ChunkPos, record: &ChunkRecord) -> io::Result<()> {
        if self.failed {
            return Err(invalid("region writer failed previously"));
        }
        let result = self.write_record(chunk, record);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn write_record(&mut self, chunk: ChunkPos, record: &ChunkRecord) -> io::Result<()> {
        let i = slot(self.position, chunk)?;
        if self.offsets[i] != 0 {
            return Err(invalid("chunk already written"));
        }
        record.check_compressed_size()?;
        let required = (record.compressed.len() + 5).div_ceil(SECTOR);
        let external = required >= 256;
        let sectors = if external { 1 } else { required as u32 };
        if self.next_sector + sectors > 0x100_0000 {
            return Err(invalid("region sector address limit exceeded"));
        }
        if external {
            let path = external_path(self.destination.parent().unwrap_or(Path::new(".")), chunk);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            self.externals.push(path);
            file.write_all(&record.compressed)?;
            file.sync_all()?;
        }
        self.file
            .seek(SeekFrom::Start(u64::from(self.next_sector) * SECTOR as u64))?;
        let len = if external {
            1
        } else {
            record.compressed.len() as u32 + 1
        };
        self.file.write_all(&len.to_be_bytes())?;
        self.file
            .write_all(&[record.compression as u8 | if external { 128 } else { 0 }])?;
        if !external {
            self.file.write_all(&record.compressed)?;
        }
        self.offsets[i] = self.next_sector << 8 | sectors;
        self.timestamps[i] = record.timestamp;
        self.next_sector += sectors;
        Ok(())
    }

    /// The `c.X.Z.mcc` files of the oversized chunks written so far, next to
    /// the destination.
    pub(crate) fn externals(&self) -> &[PathBuf] {
        &self.externals
    }

    pub fn finish(self) -> io::Result<()> {
        // Hard-link publication fails atomically if another writer won the name.
        self.finish_with(|temporary, destination| fs::hard_link(temporary, destination))
    }

    fn finish_with(
        mut self,
        publish: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.failed {
            return Err(invalid("cannot publish a failed region writer"));
        }
        self.file
            .set_len(u64::from(self.next_sector) * SECTOR as u64)?;
        self.file.seek(SeekFrom::Start(0))?;
        for value in self.offsets {
            self.file.write_all(&value.to_be_bytes())?;
        }
        for value in self.timestamps {
            self.file.write_all(&value.to_be_bytes())?;
        }
        self.file.sync_all()?;
        publish(&self.temporary, &self.destination)?;
        self.committed = true;
        Ok(())
    }
}
impl Drop for RegionWriter {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temporary);
        if !self.committed {
            for path in &self.externals {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pre-hint allocator: first fit from sector 0. The hint must keep
    /// producing exactly its placements.
    fn naive_first_fit(used: &[bool], count: usize) -> usize {
        let mut current = 0;
        loop {
            let start = (current..used.len())
                .find(|&s| !used[s])
                .unwrap_or(used.len());
            let end = (start..used.len()).find(|&s| used[s]);
            if end.is_none_or(|end| end - start >= count) {
                return start;
            }
            current = end.unwrap_or(start);
        }
    }

    #[test]
    fn allocation_matches_first_fit_from_zero() {
        let dir =
            std::env::temp_dir().join(format!("sunrise-region-first-free-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("r.0.0.mca");
        let mut region = RegionFile::open_writable(&path, true).unwrap();

        let mut seed = 0x1234_5678u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        for op in 0..120 {
            let slot = next() % 1024;
            let size = match next() % 4 {
                0 => 1, // external: one stub sector
                _ => 2,
            };
            let pos = position(region.position, slot);
            if next() % 5 == 0 {
                assert!(region.clear(pos, op as u32).is_ok());
            } else {
                let record = ChunkRecord {
                    compression: Compression::None,
                    compressed: vec![0; size * SECTOR - 5],
                    timestamp: op as u32,
                };
                assert!(region.write(pos, &record).is_ok());
            }
            // The naive bitmap from what the region placed, under the old rule.
            let mut naive = vec![false; region.used.len()];
            naive[0..2].fill(true);
            for i in 0..1024 {
                let o = region.offsets[i];
                if o != 0 {
                    let s = (o >> 8) as usize;
                    let c = (o & 255) as usize;
                    if naive.len() < s + c {
                        naive.resize(s + c, false);
                    }
                    naive[s..s + c].fill(true);
                }
            }
            assert_eq!(region.used, naive);
            assert_eq!(region.first_free, naive_first_fit(&naive, 1));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_kept_header_reads_the_chunks_of_its_file() {
        let dir =
            std::env::temp_dir().join(format!("sunrise-region-header-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("r.-1.2.mca");
        let record = |fill: u8, len: usize| ChunkRecord {
            compression: Compression::None,
            compressed: vec![fill; len],
            timestamp: u32::from(fill),
        };
        let (first, last) = (ChunkPos::new(-32, 64), ChunkPos::new(-1, 95));
        let missing = ChunkPos::new(-31, 64);
        let mut region = RegionFile::open_writable(&path, true).unwrap();
        region.write(first, &record(7, 100)).unwrap();
        // Two sectors, after the first chunk's one.
        region.write(last, &record(9, 5000)).unwrap();

        let header = RegionHeader::read(&path).unwrap();
        for (chunk, fill, len) in [(first, 7, 100), (last, 9, 5000)] {
            let read = header.read_chunk(chunk).unwrap().unwrap();
            assert_eq!(read.compressed, vec![fill; len]);
            assert_eq!(read.timestamp, u32::from(fill));
        }
        assert!(header.read_chunk(missing).unwrap().is_none());
        // The next region's chunk.
        assert!(header.read_chunk(ChunkPos::new(0, 64)).is_err());
        assert!(RegionHeader::read(dir.join("r.5.5.mca")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cloned_sync_handle_flushes_region_writes() {
        let dir =
            std::env::temp_dir().join(format!("sunrise-region-sync-handle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("r.0.0.mca");
        let chunk = ChunkPos::new(3, 5);
        let record = ChunkRecord {
            compression: Compression::None,
            compressed: vec![7; 100],
            timestamp: 7,
        };
        let mut region = RegionFile::open_writable(&path, true).unwrap();
        region.write(chunk, &record).unwrap();
        let handle = region.sync_handle().unwrap();
        drop(region);
        handle.sync_data().unwrap();

        let mut reopened = RegionFile::open(&path).unwrap();
        let saved = reopened.read(chunk).unwrap().unwrap();
        assert_eq!(saved.compressed, record.compressed);
        assert_eq!(saved.timestamp, record.timestamp);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `NbtIo.write` has no nesting limit, so a chunk tree deeper than the read limit is
    /// written whole; the read then fails with the depth error and the bytes stay on disk.
    #[test]
    fn a_tree_deeper_than_the_read_limit_is_written_and_fails_to_read() {
        use sunrise_core::nbt::Tag;
        let mut tag = Tag::compound([("leaf", Tag::Byte(1))]);
        for _ in 0..600 {
            tag = Tag::compound([("next", tag)]);
        }
        let root = NamedTag {
            name: Default::default(),
            tag,
        };
        let record = ChunkRecord::from_nbt(&root, Compression::None, 1, Limits::saved()).unwrap();
        let error = record.nbt(Limits::saved()).unwrap_err();
        assert!(error.to_string().contains("depth"), "{error}");
    }
}
