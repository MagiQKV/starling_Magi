//! The open world's directory: every read and write is admitted while it is open, and no raw path leaves it.
use super::level_dat::{DatIssue, try_read_dat};
use super::lifecycle::{Lifecycle, WriteTicket};
pub use super::lifecycle::{RetireFailed, Retirement, SaveClosed};
use super::ownership::{SaveFile, WriteOutcome};
use super::ownership_log::SharedOwnership;
use crate::lan::playerdata;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use sunrise_core::level_key::LevelKey;
use sunrise_core::nbt::Tag;

/// A world directory and the admission every access passes.
pub struct WorldRoot {
    path: PathBuf,
    lifecycle: Lifecycle,
    // Set for the live session's world: every record is published and read through its log.
    ownership: Option<SharedOwnership>,
}

/// The capability to open one level's records: its authoritative key, its folder and the world's ownership log.
#[derive(Clone)]
pub struct LevelStorage {
    key: LevelKey,
    dir: PathBuf,
    ownership: SharedOwnership,
}

impl LevelStorage {
    pub fn key(&self) -> LevelKey {
        self.key
    }

    /// The level's folder, `dimensions/<namespace>/<path>` under the world.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn ownership(&self) -> &SharedOwnership {
        &self.ownership
    }
}

/// A shared handle on one world directory; after `retire` every access is refused.
#[derive(Clone)]
pub struct RootHandle(Arc<WorldRoot>);

/// A relative path checked at construction: no `..`, no absolute prefix, no root component.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RelPath(Box<str>);

/// Why a relative path was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelPathRefused(pub Box<str>);

/// One entry name of a listed directory.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DirEntryName(Box<str>);

#[derive(Debug)]
pub enum RootWriteError {
    Closed(SaveClosed),
    Io { rel: RelPath, error: String },
}

/// How a bound saved-data read handles a settled but unreadable NBT payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SavedDataReadPolicy {
    Strict,
    OptionalCorruptAsMissing,
}

#[derive(Debug)]
pub enum RootReadError {
    Closed(SaveClosed),
    Io {
        rel: RelPath,
        error: String,
    },
    Unreadable {
        rel: RelPath,
        error: String,
    },
    /// A publication of the record stays undecided, so the read is refused.
    Undecided {
        record: String,
        error: String,
    },
}

/// The writes of one admitted scope: the directory stays open until it ends.
pub struct RootWrite<'a> {
    root: &'a WorldRoot,
    _ticket: WriteTicket<'a>,
}

impl RelPath {
    pub fn new(rel: &str) -> Result<Self, RelPathRefused> {
        let path = Path::new(rel);
        let plain = !rel.is_empty()
            && path
                .components()
                .all(|component| matches!(component, Component::Normal(_)));
        if plain {
            Ok(Self(rel.into()))
        } else {
            Err(RelPathRefused(rel.into()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `self/name`, checked as a whole.
    pub fn join(&self, name: &str) -> Result<Self, RelPathRefused> {
        Self::new(&format!("{}/{name}", self.0))
    }

    /// The world's `data/minecraft/<name>.dat` saved-data path.
    pub fn saved_data(name: &str) -> Result<Self, RelPathRefused> {
        Self::new(&format!("data/minecraft/{name}.dat"))
    }
}

impl std::fmt::Display for RelPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::fmt::Display for RelPathRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not a plain relative path: {}", self.0)
    }
}

impl std::error::Error for RelPathRefused {}

impl DirEntryName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for RootWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed(closed) => closed.fmt(f),
            Self::Io { rel, error } => write!(f, "{rel}: {error}"),
        }
    }
}

impl std::error::Error for RootWriteError {}

impl std::fmt::Display for RootReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed(closed) => closed.fmt(f),
            Self::Io { rel, error } | Self::Unreadable { rel, error } => {
                write!(f, "{rel}: {error}")
            }
            Self::Undecided { record, error } => write!(f, "{record}: {error}"),
        }
    }
}

impl std::error::Error for RootReadError {}

impl WorldRoot {
    fn at(&self, rel: &RelPath) -> PathBuf {
        self.path.join(rel.as_str())
    }

    fn admit(&self) -> Result<WriteTicket<'_>, SaveClosed> {
        self.lifecycle.admit(&self.path)
    }

    /// Publishes `bytes` (`None` deletes) as the record `rel` is, through the bound log; a player file publishes only from its compound.
    fn publish(
        &self,
        ownership: &SharedOwnership,
        rel: &RelPath,
        bytes: Option<&[u8]>,
    ) -> Result<(), RootWriteError> {
        let key = data_key(rel);
        if matches!(key, SaveFile::Player(_)) {
            return Err(io_error(
                rel,
                "a player file publishes only from its compound",
            ));
        }
        let mut world = ownership
            .lock()
            .map_err(|_| io_error(rel, "the ownership log is poisoned"))?;
        decided(rel, world.publish_file(&key, bytes, None).outcome)
    }

    /// Publishes player `uuid`'s compound through [`playerdata::publish_player_record`], its K11.O candidate built under the same lock.
    fn publish_player(
        &self,
        ownership: &SharedOwnership,
        rel: &RelPath,
        uuid: [i32; 4],
        tag: Tag,
    ) -> Result<(), RootWriteError> {
        self.back_up_player(rel);
        let mut world = ownership
            .lock()
            .map_err(|_| io_error(rel, "the ownership log is poisoned"))?;
        let outcome =
            playerdata::publish_player_record(&mut world, playerdata::ints_uuid(uuid), tag)
                .map_err(|error| io_error(rel, error))?;
        decided(rel, outcome)
    }

    /// `PlayerDataStorage.backup` before a player file is replaced.
    fn back_up_player(&self, rel: &RelPath) {
        if matches!(data_key(rel), SaveFile::Player(_)) {
            super::back_up_unreadable_player(&self.at(rel));
        }
    }

    /// Runs `f` with every undecided publication of `file` settled and successors held off until it returns.
    fn settled<T>(&self, file: &SaveFile, f: impl FnOnce() -> T) -> Result<T, RootReadError> {
        let Some(ownership) = &self.ownership else {
            return Ok(f());
        };
        let undecided = |error: String| RootReadError::Undecided {
            record: format!("{file:?}"),
            error,
        };
        let mut world = ownership
            .lock()
            .map_err(|_| undecided("the ownership log is poisoned".into()))?;
        world
            .settle_readers(file)
            .map_err(|e| undecided(e.to_string()))?;
        Ok(f())
    }
}

/// The record a world-relative file is: a player's `players/data/<uuid>.dat` keys by its UUID, any other file by its path.
pub fn data_key(rel: &RelPath) -> SaveFile {
    if let Some(name) = rel.as_str().strip_prefix("players/data/")
        && let Some(uuid) = playerdata::uuid_of_file_name(name)
    {
        return SaveFile::Player(playerdata::uuid_ints(uuid));
    }
    SaveFile::Data(rel.as_str().into())
}

fn io_error(rel: &RelPath, error: impl std::fmt::Display) -> RootWriteError {
    RootWriteError::Io {
        rel: rel.clone(),
        error: error.to_string(),
    }
}

/// Only a durable decision succeeds.
fn decided(rel: &RelPath, outcome: WriteOutcome) -> Result<(), RootWriteError> {
    match outcome {
        WriteOutcome::Durable { .. } => Ok(()),
        WriteOutcome::RolledBack { error, .. } => Err(io_error(rel, std::io::Error::from(error))),
        WriteOutcome::Uncertain { commit, .. } => Err(io_error(
            rel,
            format!("publication {} is undecided", commit.0),
        )),
    }
}

impl RootWrite<'_> {
    /// A bound world publishes the record (`.dat_old` kept after its decision); an unbound one writes it as vanilla does.
    pub fn write_dat(&self, rel: &RelPath, tag: Tag) -> Result<(), RootWriteError> {
        match &self.root.ownership {
            Some(ownership) => match data_key(rel) {
                SaveFile::Player(uuid) => self.root.publish_player(ownership, rel, uuid, tag),
                _ => {
                    let bytes =
                        playerdata::encode_dat(tag).map_err(|error| io_error(rel, error))?;
                    self.root.publish(ownership, rel, Some(&bytes))
                }
            },
            None => {
                self.root.back_up_player(rel);
                super::write_dat(&self.root.at(rel), tag).map_err(|error| io_error(rel, error))
            }
        }
    }

    /// `write_dat` forced to the disk; a publication of a bound world always is.
    pub fn write_dat_durable(&self, rel: &RelPath, tag: Tag) -> Result<(), RootWriteError> {
        match &self.root.ownership {
            Some(_) => self.write_dat(rel, tag),
            None => {
                self.root.back_up_player(rel);
                super::write_dat_durable(&self.root.at(rel), tag)
                    .map_err(|error| io_error(rel, error))
            }
        }
    }

    /// `bytes` through `<name>_new` and a rename: never a half-written file in place.
    pub fn write_bytes_atomic(&self, rel: &RelPath, bytes: &[u8]) -> Result<(), RootWriteError> {
        if let Some(ownership) = &self.root.ownership {
            return self.root.publish(ownership, rel, Some(bytes));
        }
        let path = self.root.at(rel);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|error| io_error(rel, error))?;
        }
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
        let temporary = path.with_file_name(format!("{file}_new"));
        fs::write(&temporary, bytes).map_err(|error| io_error(rel, error))?;
        fs::rename(&temporary, &path).map_err(|error| io_error(rel, error))
    }

    pub fn create_dir_all(&self, rel: &RelPath) -> Result<(), RootWriteError> {
        fs::create_dir_all(self.root.at(rel)).map_err(|error| io_error(rel, error))
    }

    /// Removes a file (a published deletion in a bound world) or a whole directory; an absent entry is not an error.
    pub fn remove(&self, rel: &RelPath) -> Result<(), RootWriteError> {
        let path = self.root.at(rel);
        let removed = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&path),
            Ok(_) => match &self.root.ownership {
                Some(ownership) => return self.root.publish(ownership, rel, None),
                None => fs::remove_file(&path),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
        removed.map_err(|error| io_error(rel, error))
    }
}

impl RootHandle {
    /// A world no session owns (world lists, offline tools): records are written as vanilla writes them.
    pub fn new(path: PathBuf) -> Self {
        Self(Arc::new(WorldRoot {
            path,
            lifecycle: Lifecycle::default(),
            ownership: None,
        }))
    }

    /// The live session's world: every record write publishes through `ownership` and every record read waits on its fence.
    pub fn bound(path: PathBuf, ownership: SharedOwnership) -> Self {
        Self(Arc::new(WorldRoot {
            path,
            lifecycle: Lifecycle::default(),
            ownership: Some(ownership),
        }))
    }

    /// The ownership log this world publishes through; `None` for an unbound world.
    pub fn ownership(&self) -> Option<&SharedOwnership> {
        self.0.ownership.as_ref()
    }

    /// Mints the storage capability of level `key` from its authoritative id; an unbound world has no session to grant one.
    pub fn level_storage(&self, key: LevelKey) -> Result<LevelStorage, SaveClosed> {
        let _ticket = self.0.admit()?;
        let Some(ownership) = &self.0.ownership else {
            return Err(SaveClosed);
        };
        Ok(LevelStorage {
            key,
            dir: super::dimension_dir(&self.0.path, key.id()),
            ownership: ownership.clone(),
        })
    }

    /// Runs `f` on the world directory under one admission with every undecided publication of `file` settled first; a bound world holds successors off until `f` returns.
    pub fn with_settled<T>(
        &self,
        file: &SaveFile,
        f: impl FnOnce(&Path) -> T,
    ) -> Result<T, RootReadError> {
        let _ticket = self.0.admit().map_err(RootReadError::Closed)?;
        self.0.settled(file, || f(&self.0.path))
    }

    pub fn with_write<T>(&self, f: impl FnOnce(&RootWrite<'_>) -> T) -> Result<T, SaveClosed> {
        let write = RootWrite {
            root: &self.0,
            _ticket: self.0.admit()?,
        };
        Ok(f(&write))
    }

    fn write<T>(
        &self,
        f: impl FnOnce(&RootWrite<'_>) -> Result<T, RootWriteError>,
    ) -> Result<T, RootWriteError> {
        self.with_write(f).map_err(RootWriteError::Closed)?
    }

    pub fn write_dat(&self, rel: &RelPath, tag: Tag) -> Result<(), RootWriteError> {
        self.write(|w| w.write_dat(rel, tag))
    }

    /// Publishes `data/minecraft/<name>.dat` wrapped with `data` and `DataVersion`.
    pub fn write_saved_data(&self, rel: &RelPath, data: Tag) -> Result<(), RootWriteError> {
        let wrapped = Tag::compound([
            ("data", data),
            ("DataVersion", Tag::Int(super::DATA_VERSION)),
        ]);
        self.write_dat(rel, wrapped)
    }

    pub fn write_dat_durable(&self, rel: &RelPath, tag: Tag) -> Result<(), RootWriteError> {
        self.write(|w| w.write_dat_durable(rel, tag))
    }

    pub fn write_bytes_atomic(&self, rel: &RelPath, bytes: &[u8]) -> Result<(), RootWriteError> {
        self.write(|w| w.write_bytes_atomic(rel, bytes))
    }

    pub fn create_dir_all(&self, rel: &RelPath) -> Result<(), RootWriteError> {
        self.write(|w| w.create_dir_all(rel))
    }

    pub fn remove(&self, rel: &RelPath) -> Result<(), RootWriteError> {
        self.write(|w| w.remove(rel))
    }

    /// The gzip or plain NBT file at `rel`; `None` when it does not exist.
    pub fn read_dat(&self, rel: &RelPath) -> Result<Option<Tag>, RootReadError> {
        let _ticket = self.0.admit().map_err(RootReadError::Closed)?;
        let read = self
            .0
            .settled(&data_key(rel), || try_read_dat(&self.0.at(rel)))?;
        match read {
            Ok(tag) => Ok(Some(tag)),
            Err(DatIssue::Missing) => Ok(None),
            Err(DatIssue::Unreadable(error)) => Err(RootReadError::Unreadable {
                rel: rel.clone(),
                error,
            }),
        }
    }

    /// The `data` compound of a saved-data `.dat` file under `policy`; closed roots and undecided publications still fail.
    pub fn read_saved_data_with_policy(
        &self,
        rel: &RelPath,
        policy: SavedDataReadPolicy,
    ) -> Result<Option<Tag>, RootReadError> {
        match self.read_dat(rel) {
            Ok(root) => Ok(root.and_then(|tag| tag.get("data").cloned())),
            Err(RootReadError::Unreadable { .. })
                if matches!(policy, SavedDataReadPolicy::OptionalCorruptAsMissing) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// The `data` compound of a saved-data `.dat` file; `None` when absent or missing `data`.
    pub fn read_saved_data(&self, rel: &RelPath) -> Result<Option<Tag>, RootReadError> {
        self.read_saved_data_with_policy(rel, SavedDataReadPolicy::Strict)
    }

    pub fn read_bytes(&self, rel: &RelPath) -> Result<Option<Vec<u8>>, RootReadError> {
        let _ticket = self.0.admit().map_err(RootReadError::Closed)?;
        let read = self
            .0
            .settled(&data_key(rel), || fs::read(self.0.at(rel)))?;
        match read {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(RootReadError::Io {
                rel: rel.clone(),
                error: error.to_string(),
            }),
        }
    }

    /// The entry names under `rel`, sorted; an absent directory lists nothing.
    pub fn list_dir(&self, rel: &RelPath) -> Result<Vec<DirEntryName>, RootReadError> {
        let _ticket = self.0.admit().map_err(RootReadError::Closed)?;
        let read_error = |error: std::io::Error| RootReadError::Io {
            rel: rel.clone(),
            error: error.to_string(),
        };
        let entries = match fs::read_dir(self.0.at(rel)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(read_error(error)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(read_error)?;
            if let Some(name) = entry.file_name().to_str() {
                names.push(DirEntryName(name.into()));
            }
        }
        names.sort();
        Ok(names)
    }

    /// Whether `rel` exists in an open world; a closed world has nothing.
    pub fn exists(&self, rel: &RelPath) -> bool {
        self.0.admit().is_ok_and(|_ticket| self.0.at(rel).exists())
    }

    /// The world directory handed to mods and to the owner window, read-only by contract: nothing may write through it while the world is open.
    pub fn mod_world_dir(&self) -> Result<PathBuf, SaveClosed> {
        let _ticket = self.0.admit()?;
        Ok(self.0.path.clone())
    }

    /// Runs `f` on the world directory under one admission, for a sim helper that still takes a directory; `retire` waits for it.
    pub fn with_dir<T>(&self, f: impl FnOnce(&Path) -> T) -> Result<T, SaveClosed> {
        let _ticket = self.0.admit()?;
        Ok(f(&self.0.path))
    }

    /// Stops admitting and waits for admitted accesses; every later access is refused.
    pub fn retire(&self) -> Result<(), RetireFailed> {
        self.0.lifecycle.retire(Vec::new)
    }
}
