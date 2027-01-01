//! Open resource layers, shared by asset packs and passive mod data.
//! Archive layers retain one reader and never materialize their entries.
//! Diverges from upstream: asset and passive jar-data layers share this source.
use crate::zip::Zip;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use sunrise_core::prepared_files::server_resource;

/// File identity/change stamps for resource-cache keys, following symlinks.
pub(crate) fn metadata_fingerprint(metadata: &fs::Metadata) -> io::Result<u64> {
    let mut hash = DefaultHasher::new();
    metadata.len().hash(&mut hash);
    metadata.modified()?.hash(&mut hash);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
            .hash(&mut hash);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.creation_time().hash(&mut hash);
    }
    Ok(hash.finish())
}

fn copy_resource_bytes(
    bytes: &[u8],
    out: &mut impl io::Write,
    budget: &std::sync::atomic::AtomicU64,
) -> io::Result<()> {
    use std::sync::atomic::Ordering;
    let mut left = budget.load(Ordering::Relaxed);
    loop {
        let next = left.checked_sub(bytes.len() as u64).ok_or_else(|| {
            io::Error::new(io::ErrorKind::FileTooLarge, "pack exceeds unpack budget")
        })?;
        match budget.compare_exchange_weak(left, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(current) => left = current,
        }
    }
    out.write_all(bytes)
}

type ReadFixed = dyn Fn(&str, Option<u64>) -> io::Result<Vec<u8>> + Send + Sync;
#[path = "resource_source/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
type FingerprintFixed = dyn Fn(&str) -> Option<u64> + Send + Sync;

enum Storage {
    Directory(PathBuf),
    ServerProfile(ResourceSource),
    Archive(Zip),
    Prefix {
        source: ResourceSource,
        prefix: String,
    },
    Fixed {
        names: Arc<[String]>,
        read: Box<ReadFixed>,
        fingerprint: Box<FingerprintFixed>,
    },
    /// Winning files, file stacks, named sources (lowest first), and the
    /// original pack view when rendering has substituted or hidden files.
    Index(
        BTreeMap<String, Resource>,
        BTreeMap<String, Vec<Resource>>,
        Arc<[(String, ResourceSource)]>,
        Option<ResourceSource>,
    ),
    /// Sparse overlay over `base` holding overrides, hidden names, and stacked layers without walking `base`.
    Overlay {
        base: ResourceSource,
        overrides: BTreeMap<String, Resource>,
        hidden: BTreeSet<String>,
        layers: BTreeMap<String, Vec<Resource>>,
        raw: Option<ResourceSource>,
        list_cache: std::sync::Mutex<HashMap<String, Vec<String>>>,
    },
    /// Lazy view restricting `source` to resource names starting with `prefix` (preserving `prefix`).
    FilterPrefix {
        source: ResourceSource,
        prefix: String,
    },
}

fn check_server_resource(name: &str) -> io::Result<()> {
    if server_resource(name) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "the server tried to read {name}, which a server's game files don't include.\n  \
         This is a Sunrise bug: please include this line when reporting it."
        ),
    ))
}

/// A winning resource keeps its source alive; merged resources keep only their
/// derived bytes. Reading an archive entry remains lazy after pack resolution.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Resource(ResourceStorage);
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ResourceStorage {
    File {
        source: ResourceSource,
        name: String,
    },
    Bytes(Arc<[u8]>),
}
impl Resource {
    pub fn file(source: ResourceSource, name: String) -> Self {
        Self(ResourceStorage::File { source, name })
    }
    pub fn bytes(bytes: Vec<u8>) -> Self {
        Self(ResourceStorage::Bytes(bytes.into()))
    }
    pub fn read(&self) -> io::Result<Vec<u8>> {
        match &self.0 {
            ResourceStorage::File { source, name } => source.read(name),
            ResourceStorage::Bytes(bytes) => Ok(bytes.to_vec()),
        }
    }
    /// [`Resource::read`], only when the complete resource fits `max` bytes.
    pub fn read_limited(&self, max: u64) -> io::Result<Vec<u8>> {
        match &self.0 {
            ResourceStorage::File { source, name } => source.read_limited(name, max),
            ResourceStorage::Bytes(bytes) if bytes.len() as u64 <= max => Ok(bytes.to_vec()),
            ResourceStorage::Bytes(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "resource exceeds the size limit",
            )),
        }
    }
}

/// A folder or an open zip/jar, with the same relative-name lookup and listing.
/// Clones share the open archive; construct a new source for a resource reload.
/// Equality and hashing identify that generation, rather than comparing file contents.
#[derive(Clone)]
pub struct ResourceSource(Arc<Storage>, Arc<Memo>);
/// What one resource generation computed for its readers, by the type of the value.
type Memo = std::sync::Mutex<HashMap<std::any::TypeId, Arc<dyn std::any::Any + Send + Sync>>>;
impl PartialEq for ResourceSource {
    fn eq(&self, other: &Self) -> bool {
        self.same_generation(other)
    }
}
impl Eq for ResourceSource {}
impl Hash for ResourceSource {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}
impl std::fmt::Debug for ResourceSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.0.as_ref() {
            Storage::Directory(_) => "Directory",
            Storage::ServerProfile(_) => "ServerProfile",
            Storage::Archive(_) => "Archive",
            Storage::Prefix { .. } => "Prefix",
            Storage::Index(..) => "Index",
            Storage::Overlay { .. } => "Overlay",
            Storage::FilterPrefix { .. } => "FilterPrefix",
            Storage::Fixed { .. } => "Fixed",
        };
        f.debug_tuple("ResourceSource").field(&kind).finish()
    }
}

/// Prepared registry tables, resource reads and disposable loader caches have
/// separate locations. Archive resources never acquire a filesystem pathname.
#[derive(Clone, Debug)]
pub struct ResourceRoot(Arc<Root>);
#[derive(Clone, Debug)]
struct Root {
    prepared: PathBuf,
    cache: PathBuf,
    source: ResourceSource,
    data: ResourceSource,
    data_changes: ResourceSource,
    mod_layers: Arc<[ResourceSource]>,
}
impl ResourceRoot {
    pub fn directory(path: PathBuf) -> Self {
        Self::new(path.clone(), path.clone(), ResourceSource::directory(path))
    }
    pub fn new(prepared: PathBuf, cache: PathBuf, source: ResourceSource) -> Self {
        let data = ResourceSource::directory(prepared.clone());
        Self(Arc::new(Root {
            prepared,
            cache,
            source,
            data,
            data_changes: ResourceSource::default(),
            mod_layers: Arc::from([]),
        }))
    }
    /// Guard the resolved generation's prepared reads, including reads through overlays.
    /// Call after composing the packs so a missing path cannot be hidden by an index.
    pub fn with_server_profile(mut self) -> Self {
        let root = Arc::make_mut(&mut self.0);
        root.source = root.source.clone().restricted_to_server();
        root.data = root.data.clone().restricted_to_server();
        self
    }
    /// Passive server data is independent of the client's selected asset packs.
    pub fn with_data(mut self, data: ResourceSource, data_changes: ResourceSource) -> Self {
        let root = Arc::make_mut(&mut self.0);
        root.data = data;
        root.data_changes = data_changes;
        self
    }
    /// Original mod packs in priority order, before flattening their assets or data.
    pub fn with_mod_layers(mut self, layers: Arc<[ResourceSource]>) -> Self {
        Arc::make_mut(&mut self.0).mod_layers = layers;
        self
    }
    pub fn mod_layers(&self) -> &Arc<[ResourceSource]> {
        &self.0.mod_layers
    }
    /// Add generated client textures as the highest asset layer, keeping the
    /// prepared tables and passive server data on their original sources.
    pub fn with_runtime_textures(mut self, textures: BTreeMap<String, Resource>) -> Self {
        if textures.is_empty() {
            return self;
        }
        let root = Arc::make_mut(&mut self.0);
        root.source = root.source.extended(textures);
        self
    }
    pub fn data_changes(&self) -> &ResourceSource {
        &self.0.data_changes
    }
    pub fn data(&self) -> &ResourceSource {
        &self.0.data
    }
    pub fn prepared(&self) -> &Path {
        &self.0.prepared
    }
    pub fn cache(&self) -> &Path {
        &self.0.cache
    }
    pub fn source(&self) -> &ResourceSource {
        &self.0.source
    }
}
impl Default for ResourceSource {
    fn default() -> Self {
        Self::indexed(BTreeMap::new())
    }
}

/// A resource path relative to a pack root. Validate it once before walking
/// multiple layers of a resource manager.
#[derive(Clone, Copy)]
pub struct ResourcePath<'a>(&'a str);

impl<'a> ResourcePath<'a> {
    pub fn new(name: &'a str) -> Option<Self> {
        stays_inside(name).then_some(Self(name))
    }
}

/// A resource name cannot escape its layer. ZIP names already have separators
/// normalized by `Zip`; reject drive/stream names and NULs on every platform.
/// Whether a relative resource name cannot escape its source root.
pub fn stays_inside(name: &str) -> bool {
    !name.contains([':', '\0', '\\'])
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn prefix_inside(prefix: &str) -> bool {
    prefix.is_empty() || stays_inside(prefix.trim_end_matches('/'))
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>, active: &mut BTreeSet<PathBuf>) {
    let Ok(canonical) = fs::canonicalize(dir) else {
        return;
    };
    if !active.insert(canonical.clone()) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        active.remove(&canonical);
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let directory = match entry.file_type() {
            Ok(kind) if !kind.is_symlink() => kind.is_dir(),
            _ => path.is_dir(),
        };
        if directory {
            walk(root, &path, out, active);
        } else if let Ok(relative) = path.strip_prefix(root) {
            let name = relative.to_string_lossy().replace('\\', "/");
            if stays_inside(&name) {
                out.push(name);
            }
        }
    }
    active.remove(&canonical);
}

fn dir_has_file(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() || (path.is_dir() && dir_has_file(&path)) {
            return true;
        }
    }
    false
}

impl ResourceSource {
    /// Observe whether any reader still owns this resource generation, without retaining it.
    pub fn liveness(&self) -> impl Fn() -> bool + Send + Sync + use<> {
        let weak = Arc::downgrade(&self.0);
        move || weak.strong_count() != 0
    }

    /// Whether both readers belong to the same opened resource generation.
    pub fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Namespace folders beneath a resource top level, in name order.
    pub fn namespaces(&self, top: &str) -> Vec<String> {
        if !stays_inside(top) {
            return Vec::new();
        }
        if let Storage::Directory(root) = self.0.as_ref() {
            let mut names: Vec<_> = fs::read_dir(root.join(top))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            return names;
        }
        fn collect<'a>(names: impl Iterator<Item = &'a str>, top: &str) -> Vec<String> {
            names
                .filter_map(|name| {
                    name.strip_prefix(top)?
                        .strip_prefix('/')?
                        .split_once('/')
                        .map(|(namespace, _)| namespace)
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(str::to_owned)
                .collect()
        }
        match self.0.as_ref() {
            Storage::Archive(archive) => {
                collect(archive.names().filter(|name| stays_inside(name)), top)
            }
            Storage::Index(files, ..) => collect(files.keys().map(String::as_str), top),
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } if hidden.is_empty() => {
                let mut names: BTreeSet<String> = match base.0.as_ref() {
                    Storage::Directory(root) => base
                        .namespaces(top)
                        .into_iter()
                        .filter(|ns| dir_has_file(&root.join(top).join(ns)))
                        .collect(),
                    _ => base.namespaces(top).into_iter().collect(),
                };
                names.extend(collect(overrides.keys().map(String::as_str), top));
                names.into_iter().collect()
            }
            Storage::FilterPrefix { source, prefix } => {
                if prefix.as_str() == format!("{top}/") {
                    source.namespaces(top)
                } else {
                    Vec::new()
                }
            }
            _ => collect(
                self.list(&format!("{top}/")).iter().map(String::as_str),
                top,
            ),
        }
    }
    fn from(storage: Storage) -> Self {
        Self(Arc::new(storage), Arc::default())
    }
    /// A fixed, sorted list with lazy reads from an already opened source.
    /// The reader receives a listed name and either no limit or a maximum prefix length.
    /// The fingerprint identifies that file's current version for derived resource caches.
    pub fn fixed(
        names: Arc<[String]>,
        read: impl Fn(&str, Option<u64>) -> io::Result<Vec<u8>> + Send + Sync + 'static,
        fingerprint: impl Fn(&str) -> Option<u64> + Send + Sync + 'static,
    ) -> Self {
        Self::from(Storage::Fixed {
            names,
            read: Box::new(read),
            fingerprint: Box::new(fingerprint),
        })
    }

    pub fn indexed(files: BTreeMap<String, Resource>) -> Self {
        Self::from(Storage::Index(files, BTreeMap::new(), Arc::from([]), None))
    }
    /// An index with the file stacks for [`ResourceSource::stack`] and, if the
    /// index includes rendering overrides, the unmodified pack view.
    pub fn indexed_with_layers(
        files: BTreeMap<String, Resource>,
        layers: BTreeMap<String, Vec<Resource>>,
        raw: Option<Self>,
    ) -> Self {
        Self::from(Storage::Index(files, layers, Arc::from([]), raw))
    }
    /// Sparse overlay over `base` holding overrides, hidden names, and layers without walking `base`.
    pub fn overlay_with_layers(
        base: Self,
        overrides: BTreeMap<String, Resource>,
        hidden: BTreeSet<String>,
        layers: BTreeMap<String, Vec<Resource>>,
        raw: Option<Self>,
    ) -> Self {
        Self::from(Storage::Overlay {
            base,
            overrides,
            hidden,
            layers,
            raw,
            list_cache: std::sync::Mutex::new(HashMap::new()),
        })
    }
    /// The original pack winners, before rendering merges and runtime textures.
    pub fn raw_pack_files(&self) -> &Self {
        match self.0.as_ref() {
            Storage::Index(.., Some(raw)) | Storage::Overlay { raw: Some(raw), .. } => raw,
            _ => self,
        }
    }
    /// Retain the named sources below the flattened index, lowest layer first.
    pub fn indexed_with_sources(
        files: BTreeMap<String, Resource>,
        sources: Arc<[(String, ResourceSource)]>,
    ) -> Self {
        Self::from(Storage::Index(files, BTreeMap::new(), sources, None))
    }
    /// The original named sources, when this index represents a composed pack.
    pub fn named_sources(&self) -> &[(String, ResourceSource)] {
        match self.0.as_ref() {
            Storage::Index(_, _, sources, _) => sources,
            Storage::Overlay { base, .. } => base.named_sources(),
            _ => &[],
        }
    }
    /// Every layer's file of `name`, lowest first, the winning one last: where the source was
    /// made from layers ([`ResourceSource::indexed_with_layers`]) their files, else the one
    /// file. Empty where there is none.
    pub fn stack(&self, name: &str) -> Vec<Resource> {
        match self.0.as_ref() {
            Storage::ServerProfile(source) if server_resource(name) => source.stack(name),
            Storage::FilterPrefix { source, prefix } if name.starts_with(prefix.as_str()) => {
                source.stack(name)
            }
            Storage::FilterPrefix { .. } => Vec::new(),
            Storage::Index(files, layers, ..) => match layers.get(name) {
                Some(layers) => layers.clone(),
                None => files.get(name).cloned().into_iter().collect(),
            },
            Storage::Overlay {
                base,
                overrides,
                hidden,
                layers,
                ..
            } => match layers.get(name) {
                Some(layers) => layers.clone(),
                None => match overrides.get(name) {
                    Some(file) => vec![file.clone()],
                    None if hidden.contains(name) => Vec::new(),
                    None => base.stack(name),
                },
            },
            _ if self.contains(name) => vec![Resource::file(self.clone(), name.to_owned())],
            _ => Vec::new(),
        }
    }
    /// The layers of the names an index keeps them for ([`ResourceSource::indexed_with_layers`]).
    pub fn layers(&self) -> Option<&BTreeMap<String, Vec<Resource>>> {
        match self.0.as_ref() {
            Storage::Index(_, layers, ..) | Storage::Overlay { layers, .. } => Some(layers),
            _ => None,
        }
    }
    /// Add rendering files over this source, keeping the original pack view and file stacks.
    /// Start with a snapshot of what [`ResourceSource::cached`] already holds. Later
    /// additions to the returned source's cache are local to that source.
    pub fn extended(&self, files: BTreeMap<String, Resource>) -> Self {
        if let Storage::ServerProfile(source) = self.0.as_ref() {
            return Self(
                Arc::new(Storage::ServerProfile(source.extended(files))),
                self.1.clone(),
            );
        }
        let layers = self.layers().cloned().unwrap_or_default();
        let memo = self.1.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Self(
            Arc::new(Storage::Overlay {
                base: self.clone(),
                overrides: files,
                hidden: BTreeSet::new(),
                layers,
                raw: Some(self.raw_pack_files().clone()),
                list_cache: std::sync::Mutex::new(HashMap::new()),
            }),
            Arc::new(std::sync::Mutex::new(memo)),
        )
    }
    /// A value computed once for this generation and shared by every clone of the source and
    /// every source `extended` from it after the value was stored: the first caller makes it,
    /// the rest wait for it and take the same one. `make` must not call `cached` on this source.
    pub fn cached<T: Send + Sync + 'static>(&self, make: impl FnOnce() -> T) -> Arc<T> {
        let mut memo = self.1.lock().unwrap_or_else(|e| e.into_inner());
        let value = memo
            .entry(std::any::TypeId::of::<T>())
            .or_insert_with(|| Arc::new(make()));
        Arc::clone(value)
            .downcast()
            .expect("a value is kept under its own type")
    }
    /// Read a value already stored by [`ResourceSource::cached`] on this generation, without
    /// inserting one when absent.
    pub fn cached_get<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        let memo = self.1.lock().unwrap_or_else(|e| e.into_inner());
        let value = memo.get(&std::any::TypeId::of::<T>())?;
        Arc::clone(value).downcast().ok()
    }
    pub fn directory(root: PathBuf) -> Self {
        Self::from(Storage::Directory(root))
    }
    pub fn as_directory(&self) -> Option<&Path> {
        match self.0.as_ref() {
            Storage::Directory(root) => Some(root.as_path()),
            _ => None,
        }
    }
    pub fn is_empty(&self) -> bool {
        match self.0.as_ref() {
            Storage::Index(files, ..) => files.is_empty(),
            _ => false,
        }
    }
    pub fn restricted_to_server(self) -> Self {
        Self::from(Storage::ServerProfile(self))
    }
    /// Lazily restrict this source to resource names starting with `prefix`, retaining `prefix`.
    pub fn restricted_to_prefix(self, prefix: impl Into<String>) -> Self {
        Self::from(Storage::FilterPrefix {
            source: self,
            prefix: prefix.into(),
        })
    }
    pub fn archive(path: &Path) -> io::Result<Self> {
        Ok(Self::opened_archive(Zip::open(path)?))
    }
    /// Share an archive that was already opened while discovering its metadata.
    pub fn opened_archive(archive: Zip) -> Self {
        Self::from(Storage::Archive(archive))
    }
    /// Select an overlay root. Folder paths are trusted repository inputs;
    /// archive prefixes must remain inside that archive.
    pub fn subdirectory(&self, directory: &str) -> io::Result<Self> {
        if directory.is_empty() {
            return Ok(self.clone());
        }
        if let Storage::Directory(root) = self.0.as_ref() {
            return Ok(Self::directory(root.join(directory)));
        }
        if !stays_inside(directory) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe archive prefix",
            ));
        }
        Ok(Self::from(Storage::Prefix {
            source: self.clone(),
            prefix: format!("{directory}/"),
        }))
    }
    pub fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        if !stays_inside(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe resource name",
            ));
        }
        match self.0.as_ref() {
            Storage::Directory(root) => sunrise_core::prepared_files::read(&root.join(name)),
            Storage::ServerProfile(source) => {
                check_server_resource(name)?;
                source.read(name)
            }
            Storage::Archive(archive) => archive.read(name),
            Storage::Prefix { source, prefix } => source.read(&format!("{prefix}{name}")),
            Storage::FilterPrefix { source, prefix } => {
                if name.starts_with(prefix.as_str()) {
                    source.read(name)
                } else {
                    Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
                }
            }
            Storage::Fixed { names, read, .. } => read_fixed(names, read.as_ref(), name, None),
            Storage::Index(files, ..) => files
                .get(name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                .read(),
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } => {
                if let Some(file) = overrides.get(name) {
                    file.read()
                } else if hidden.contains(name) {
                    Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
                } else {
                    base.read(name)
                }
            }
        }
    }
    /// Open a relative resource path. Directory and archive backends stream it;
    /// fixed sources provide owned bytes. A missing resource is distinct from an I/O error.
    pub fn open_resource(
        &self,
        ResourcePath(name): ResourcePath<'_>,
    ) -> io::Result<Option<Box<dyn io::Read + '_>>> {
        match self.0.as_ref() {
            Storage::Directory(root) => {
                sunrise_core::prepared_files::open_resource(&root.join(name))
            }
            Storage::ServerProfile(source) => {
                if server_resource(name) {
                    source.open_resource(ResourcePath(name))
                } else {
                    Ok(None)
                }
            }
            Storage::Archive(archive) => archive.open_entry(name),
            Storage::Prefix { source, prefix } => {
                source.open_resource(ResourcePath(&format!("{prefix}{name}")))
            }
            Storage::Fixed { names, read, .. } => {
                if names
                    .binary_search_by(|listed| listed.as_str().cmp(name))
                    .is_err()
                {
                    return Ok(None);
                }
                Ok(Some(Box::new(io::Cursor::new(read(name, None)?))))
            }
            Storage::Index(files, ..) => match files.get(name).map(|file| &file.0) {
                Some(ResourceStorage::Bytes(bytes)) => Ok(Some(Box::new(bytes.as_ref()))),
                Some(ResourceStorage::File { source, name }) => {
                    let path = ResourcePath::new(name).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "unsafe indexed resource name")
                    })?;
                    // The index already chose this source; a deleted file is an I/O
                    // error, not an absent entry that would reveal a lower layer.
                    let reader = source
                        .open_resource(path)?
                        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?;
                    Ok(Some(reader))
                }
                None => Ok(None),
            },
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } => match overrides.get(name).map(|file| &file.0) {
                Some(ResourceStorage::Bytes(bytes)) => Ok(Some(Box::new(bytes.as_ref()))),
                Some(ResourceStorage::File { source, name }) => {
                    let path = ResourcePath::new(name).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "unsafe indexed resource name")
                    })?;
                    let reader = source
                        .open_resource(path)?
                        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?;
                    Ok(Some(reader))
                }
                None if hidden.contains(name) => Ok(None),
                None => base.open_resource(ResourcePath(name)),
            },
            Storage::FilterPrefix { source, prefix } => {
                if name.starts_with(prefix.as_str()) {
                    source.open_resource(ResourcePath(name))
                } else {
                    Ok(None)
                }
            }
        }
    }
    /// The folder that supplies `name`, following an index to the layer its
    /// winning file comes from. None for an archive, merged bytes, or no file.
    pub fn folder_of(&self, name: &str) -> Option<PathBuf> {
        if !stays_inside(name) {
            return None;
        }
        match self.0.as_ref() {
            Storage::Directory(root) => root.join(name).is_file().then(|| root.clone()),
            Storage::ServerProfile(source) => server_resource(name)
                .then(|| source.folder_of(name))
                .flatten(),
            Storage::Archive(_) | Storage::Fixed { .. } => None,
            Storage::Prefix { source, prefix } => source.folder_of(&format!("{prefix}{name}")),
            Storage::FilterPrefix { source, prefix } => name
                .starts_with(prefix.as_str())
                .then(|| source.folder_of(name))
                .flatten(),
            Storage::Index(files, ..) => match &files.get(name)?.0 {
                ResourceStorage::File { source, name } => source.folder_of(name),
                ResourceStorage::Bytes(_) => None,
            },
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } => match overrides.get(name) {
                Some(Resource(ResourceStorage::File { source, name })) => source.folder_of(name),
                Some(Resource(ResourceStorage::Bytes(_))) => None,
                None if hidden.contains(name) => None,
                None => base.folder_of(name),
            },
        }
    }
    /// Copy a resource under a shared output budget, streaming archive entries.
    pub fn copy_to(
        &self,
        name: &str,
        out: &mut impl io::Write,
        budget: &std::sync::atomic::AtomicU64,
    ) -> io::Result<()> {
        if !stays_inside(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe resource name",
            ));
        }
        match self.0.as_ref() {
            Storage::ServerProfile(source) => {
                check_server_resource(name)?;
                source.copy_to(name, out, budget)
            }
            Storage::Archive(archive) => archive.copy_to(name, out, budget).map(|_| ()),
            Storage::Prefix { source, prefix } => {
                source.copy_to(&format!("{prefix}{name}"), out, budget)
            }
            Storage::FilterPrefix { source, prefix } => {
                if name.starts_with(prefix.as_str()) {
                    source.copy_to(name, out, budget)
                } else {
                    Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
                }
            }
            Storage::Index(files, ..) => match &files
                .get(name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                .0
            {
                ResourceStorage::File { source, name } => source.copy_to(name, out, budget),
                ResourceStorage::Bytes(bytes) => copy_resource_bytes(bytes, out, budget),
            },
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } => match overrides.get(name) {
                Some(Resource(ResourceStorage::File { source, name })) => {
                    source.copy_to(name, out, budget)
                }
                Some(Resource(ResourceStorage::Bytes(bytes))) => {
                    copy_resource_bytes(bytes, out, budget)
                }
                None if hidden.contains(name) => {
                    Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
                }
                None => base.copy_to(name, out, budget),
            },
            Storage::Fixed { names, read, .. } => {
                copy_resource_bytes(&read_fixed(names, read.as_ref(), name, None)?, out, budget)
            }
            Storage::Directory(root) => copy_resource_bytes(
                &sunrise_core::prepared_files::read(&root.join(name))?,
                out,
                budget,
            ),
        }
    }
    pub fn read_to_string(&self, name: &str) -> io::Result<String> {
        String::from_utf8(self.read(name)?)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
    /// At most the first `max` bytes, for image headers and other bounded probes.
    pub fn read_head(&self, name: &str, max: u64) -> io::Result<Vec<u8>> {
        if !stays_inside(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe resource name",
            ));
        }
        match self.0.as_ref() {
            Storage::Directory(root) => {
                sunrise_core::prepared_files::read_head(&root.join(name), max)
            }
            Storage::ServerProfile(source) => {
                check_server_resource(name)?;
                source.read_head(name, max)
            }
            Storage::Archive(archive) => archive.read_head(name, max),
            Storage::Prefix { source, prefix } => source.read_head(&format!("{prefix}{name}"), max),
            Storage::FilterPrefix { source, prefix } => {
                if name.starts_with(prefix.as_str()) {
                    source.read_head(name, max)
                } else {
                    Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
                }
            }
            Storage::Fixed { names, read, .. } => read_fixed(names, read.as_ref(), name, Some(max)),
            Storage::Index(files, ..) => match &files
                .get(name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                .0
            {
                ResourceStorage::File { source, name } => source.read_head(name, max),
                ResourceStorage::Bytes(bytes) => Ok(bytes
                    [..bytes.len().min(usize::try_from(max).unwrap_or(usize::MAX))]
                    .to_vec()),
            },
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } => match overrides.get(name) {
                Some(Resource(ResourceStorage::File { source, name })) => {
                    source.read_head(name, max)
                }
                Some(Resource(ResourceStorage::Bytes(bytes))) => Ok(bytes
                    [..bytes.len().min(usize::try_from(max).unwrap_or(usize::MAX))]
                    .to_vec()),
                None if hidden.contains(name) => {
                    Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
                }
                None => base.read_head(name, max),
            },
        }
    }
    /// Whether a resource exists, without inflating an archive entry.
    pub fn contains(&self, name: &str) -> bool {
        if !stays_inside(name) {
            return false;
        }
        match self.0.as_ref() {
            Storage::Directory(root) => {
                let path = root.join(name);
                if sunrise_core::prepared_files::find(&path).is_some() {
                    sunrise_core::prepared_files::read_head(&path, 0).is_ok()
                } else {
                    path.is_file()
                }
            }
            Storage::ServerProfile(source) => server_resource(name) && source.contains(name),
            Storage::Archive(archive) => archive.contains(name),
            Storage::Prefix { source, prefix } => source.contains(&format!("{prefix}{name}")),
            Storage::FilterPrefix { source, prefix } => {
                name.starts_with(prefix.as_str()) && source.contains(name)
            }
            Storage::Index(files, ..) => files.contains_key(name),
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } => overrides.contains_key(name) || (!hidden.contains(name) && base.contains(name)),
            Storage::Fixed { names, .. } => {
                names.binary_search_by(|n| n.as_str().cmp(name)).is_ok()
            }
        }
    }
    /// Read only when the complete resource fits the limit. Bounds actual bytes
    /// read, including deflate output and folder files changed during the read.
    pub fn read_limited(&self, name: &str, max: u64) -> io::Result<Vec<u8>> {
        if !stays_inside(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe resource name",
            ));
        }
        let bytes = match self.0.as_ref() {
            Storage::Directory(root) => {
                sunrise_core::prepared_files::read_head(&root.join(name), max.saturating_add(1))?
            }
            Storage::ServerProfile(source) => {
                check_server_resource(name)?;
                return source.read_limited(name, max);
            }
            Storage::Archive(archive) => return archive.read_limited(name, max),
            Storage::Prefix { source, prefix } => {
                return source.read_limited(&format!("{prefix}{name}"), max);
            }
            Storage::FilterPrefix { source, prefix } => {
                if name.starts_with(prefix.as_str()) {
                    return source.read_limited(name, max);
                }
                return Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned()));
            }
            Storage::Fixed { names, read, .. } => {
                read_fixed(names, read.as_ref(), name, Some(max.saturating_add(1)))?
            }
            Storage::Index(files, ..) => {
                return files
                    .get(name)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?
                    .read_limited(max);
            }
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } => {
                if let Some(file) = overrides.get(name) {
                    return file.read_limited(max);
                }
                if hidden.contains(name) {
                    return Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned()));
                }
                return base.read_limited(name, max);
            }
        };
        if bytes.len() as u64 > max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "resource exceeds the size limit",
            ));
        }
        Ok(bytes)
    }
    /// File names from the layer root, in name order. A directory prefix ends
    /// with `/`; partial file-name prefixes are supported for archives too.
    pub fn list(&self, prefix: &str) -> Vec<String> {
        if !prefix_inside(prefix) {
            return Vec::new();
        }
        match self.0.as_ref() {
            Storage::Directory(root) => {
                let mut out = Vec::new();
                let directory = if prefix.ends_with('/') || prefix.is_empty() {
                    prefix
                } else {
                    prefix.rsplit_once('/').map_or("", |(parent, _)| parent)
                };
                walk(root, &root.join(directory), &mut out, &mut BTreeSet::new());
                out.retain(|name| name.starts_with(prefix));
                out.sort();
                out
            }
            Storage::ServerProfile(source) => source
                .list(prefix)
                .into_iter()
                .filter(|name| server_resource(name))
                .collect(),
            Storage::Archive(archive) => archive
                .names()
                .filter(|name| name.starts_with(prefix) && stays_inside(name))
                .map(str::to_owned)
                .collect(),
            Storage::Prefix {
                source,
                prefix: base,
            } => source
                .list(&format!("{base}{prefix}"))
                .into_iter()
                .filter_map(|name| name.strip_prefix(base).map(str::to_owned))
                .collect(),
            Storage::FilterPrefix {
                source,
                prefix: filter,
            } => {
                if prefix.starts_with(filter.as_str()) {
                    source.list(prefix)
                } else if filter.starts_with(prefix) {
                    source.list(filter)
                } else {
                    Vec::new()
                }
            }
            Storage::Fixed { names, .. } => names[names.partition_point(|n| n.as_str() < prefix)..]
                .iter()
                .take_while(|name| name.starts_with(prefix))
                .cloned()
                .collect(),
            Storage::Index(files, ..) => files
                .range(prefix.to_owned()..)
                .map_while(|(name, _)| name.starts_with(prefix).then(|| name.clone()))
                .collect(),
            Storage::Overlay {
                base,
                overrides,
                hidden,
                list_cache,
                ..
            } => {
                if let Some(hit) = list_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(prefix)
                {
                    return hit.clone();
                }
                let mut out: BTreeSet<String> = base
                    .list(prefix)
                    .into_iter()
                    .filter(|name| !hidden.contains(name))
                    .collect();
                for (name, _) in overrides.range(prefix.to_owned()..) {
                    if !name.starts_with(prefix) {
                        break;
                    }
                    out.insert(name.clone());
                }
                let result: Vec<String> = out.into_iter().collect();
                list_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(prefix.to_owned(), result.clone());
                result
            }
        }
    }
    /// Namespace/kind listing. Folder layers visit only the requested kinds;
    /// archive layers filter their already indexed names without inflating files.
    pub fn list_under(&self, top: &str, kinds: &[&str]) -> Vec<String> {
        debug_assert!(kinds.is_sorted(), "kinds in walk order");
        if !stays_inside(top) || kinds.iter().any(|kind| !stays_inside(kind)) {
            return Vec::new();
        }
        let matches_kind = |name: &str| {
            name.strip_prefix(top)
                .and_then(|rest| rest.strip_prefix('/'))
                .and_then(|rest| rest.split_once('/'))
                .is_some_and(|(_, rest)| {
                    kinds.iter().any(|kind| {
                        rest.strip_prefix(kind)
                            .is_some_and(|tail| tail.starts_with('/'))
                    })
                })
        };
        match self.0.as_ref() {
            Storage::Directory(root) => {
                let Ok(entries) = fs::read_dir(root.join(top)) else {
                    return Vec::new();
                };
                let mut namespaces: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
                namespaces.sort();
                let mut out = Vec::new();
                for namespace in namespaces {
                    for kind in kinds {
                        walk(root, &namespace.join(kind), &mut out, &mut BTreeSet::new());
                    }
                }
                out.sort();
                out
            }
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } => {
                let mut out: BTreeSet<String> = base
                    .list_under(top, kinds)
                    .into_iter()
                    .filter(|name| !hidden.contains(name))
                    .collect();
                let prefix = format!("{top}/");
                for (name, _) in overrides.range(prefix.clone()..) {
                    if !name.starts_with(&prefix) {
                        break;
                    }
                    if matches_kind(name) {
                        out.insert(name.clone());
                    }
                }
                out.into_iter().collect()
            }
            Storage::FilterPrefix { source, prefix } => {
                if prefix.as_str() == format!("{top}/") {
                    source.list_under(top, kinds)
                } else {
                    Vec::new()
                }
            }
            _ => self
                .list(&format!("{top}/"))
                .into_iter()
                .filter(|name| matches_kind(name))
                .collect(),
        }
    }

    /// Fingerprint selected resource kinds for a derived cache. Memoization is
    /// local to one operation: a later reload observes folder edits even when
    /// a source is shared, while archive identities follow their open readers.
    pub fn fingerprint_under(&self, top: &str, kinds: &[&str]) -> Option<u64> {
        if let Storage::Directory(root) = self.0.as_ref()
            && !root.join(top).is_dir()
        {
            return None;
        }
        let mut archives = HashMap::new();
        let mut hash = DefaultHasher::new();
        for name in self.list_under(top, kinds) {
            name.hash(&mut hash);
            self.file_fingerprint(&name, &mut archives)?.hash(&mut hash);
        }
        Some(hash.finish())
    }
    fn file_fingerprint(&self, name: &str, archives: &mut HashMap<usize, u64>) -> Option<u64> {
        match self.0.as_ref() {
            Storage::Directory(root) => {
                metadata_fingerprint(&fs::metadata(root.join(name)).ok()?).ok()
            }
            Storage::ServerProfile(source) => server_resource(name)
                .then(|| source.file_fingerprint(name, archives))
                .flatten(),
            Storage::Archive(archive) => {
                let key = Arc::as_ptr(&self.0) as usize;
                let fingerprint = match archives.get(&key) {
                    Some(fingerprint) => *fingerprint,
                    None => {
                        let fingerprint = archive.fingerprint().ok()?;
                        archives.insert(key, fingerprint);
                        fingerprint
                    }
                };
                let mut hash = DefaultHasher::new();
                fingerprint.hash(&mut hash);
                name.hash(&mut hash);
                Some(hash.finish())
            }
            Storage::Prefix { source, prefix } => {
                source.file_fingerprint(&format!("{prefix}{name}"), archives)
            }
            Storage::FilterPrefix { source, prefix } => name
                .starts_with(prefix.as_str())
                .then(|| source.file_fingerprint(name, archives))
                .flatten(),
            Storage::Fixed { fingerprint, .. } => fingerprint(name),
            Storage::Index(files, ..) => match &files.get(name)?.0 {
                ResourceStorage::File { source, name } => source.file_fingerprint(name, archives),
                ResourceStorage::Bytes(bytes) => {
                    let mut hash = DefaultHasher::new();
                    bytes.hash(&mut hash);
                    Some(hash.finish())
                }
            },
            Storage::Overlay {
                base,
                overrides,
                hidden,
                ..
            } => match overrides.get(name) {
                Some(Resource(ResourceStorage::File { source, name })) => {
                    source.file_fingerprint(name, archives)
                }
                Some(Resource(ResourceStorage::Bytes(bytes))) => {
                    let mut hash = DefaultHasher::new();
                    bytes.hash(&mut hash);
                    Some(hash.finish())
                }
                None if hidden.contains(name) => None,
                None => base.file_fingerprint(name, archives),
            },
        }
    }
}

fn read_fixed(
    names: &[String],
    read: &ReadFixed,
    name: &str,
    limit: Option<u64>,
) -> io::Result<Vec<u8>> {
    names
        .binary_search_by(|listed| listed.as_str().cmp(name))
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))?;
    read(name, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Seek, SeekFrom, Write},
        sync::atomic::{AtomicU64, Ordering},
    };

    #[test]
    fn server_profile_refuses_an_asset_even_when_it_exists() {
        const CLIENT: &str = "assets/minecraft/textures/block/stone.png";
        const LANGUAGE: &str = "assets/minecraft/lang/en_us.json";
        let source = ResourceSource::indexed(BTreeMap::from([
            (CLIENT.into(), Resource::bytes(vec![1, 2, 3])),
            (LANGUAGE.into(), Resource::bytes(b"{}".to_vec())),
        ]));
        assert!(source.read(CLIENT).is_ok());
        let server = source.restricted_to_server();
        assert_eq!(server.list("assets/"), [LANGUAGE]);
        assert_eq!(server.read(LANGUAGE).unwrap(), b"{}");
        let path = server.subdirectory("assets/minecraft").unwrap();
        for refusal in [
            server.read(CLIENT),
            server.read_head(CLIENT, 1),
            path.read_limited("textures/block/stone.png", 8),
        ] {
            let error = refusal.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains(CLIENT));
        }
        assert_eq!(
            server.read("facts.json").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    struct Fixture(PathBuf);

    #[test]
    fn fixed_open_distinguishes_unlisted_entries_from_read_errors() {
        let source = ResourceSource::fixed(
            ["gone".to_owned(), "present".to_owned()].into(),
            |name, _| match name {
                "present" => Ok(b"content".to_vec()),
                "gone" => Err(io::ErrorKind::NotFound.into()),
                _ => panic!("attempted to read an unlisted path"),
            },
            |_| None,
        );
        let open = |name| source.open_resource(ResourcePath::new(name).unwrap());
        let mut bytes = Vec::new();
        open("present")
            .unwrap()
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, b"content");
        assert!(open("unlisted").unwrap().is_none());
        assert!(matches!(open("gone"), Err(error) if error.kind() == io::ErrorKind::NotFound));
    }

    #[test]
    fn runtime_textures_join_the_asset_generation_without_changing_data() {
        let source = ResourceSource::indexed(BTreeMap::from([(
            "assets/demo/textures/block/original.png".into(),
            Resource::bytes(vec![1]),
        )]));
        let data = ResourceSource::default();
        let root = ResourceRoot::new("prepared".into(), "cache".into(), source.clone())
            .with_data(data.clone(), ResourceSource::default());
        let name = "assets/demo/textures/block/generated.png";
        let texture = |byte| BTreeMap::from([(name.into(), Resource::bytes(vec![byte]))]);
        let first = root.clone().with_runtime_textures(texture(2));
        let second = root.with_runtime_textures(texture(3));
        assert_eq!(first.source().list("assets/").len(), 2);
        assert_eq!(first.source().read(name).unwrap(), [2]);
        assert!(!source.contains(name));
        assert!(first.data().same_generation(&data));
        assert_ne!(
            first.source().fingerprint_under("assets", &["textures"]),
            second.source().fingerprint_under("assets", &["textures"]),
        );
    }
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "sunrise-resource-source-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn archive(&self, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
            let path = self.0.join(name);
            let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            for (name, bytes) in files {
                writer
                    .start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
            path
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[cfg(unix)]
    #[test]
    fn generation_identity_is_shared_only_by_clones() {
        let first = ResourceSource::directory(PathBuf::from("same-prepared-root"));
        assert!(first.same_generation(&first.clone()));
        let reload = ResourceSource::directory(PathBuf::from("same-prepared-root"));
        assert!(!first.same_generation(&reload));
    }

    #[cfg(unix)]
    #[test]
    fn directory_aliases_are_listed_but_cycles_are_not_followed() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.0.join("assets/demo/textures")).unwrap();
        fs::write(fixture.0.join("assets/demo/textures/one.png"), b"one").unwrap();
        std::os::unix::fs::symlink(
            fixture.0.join("assets"),
            fixture.0.join("assets/demo/textures/loop"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            fixture.0.join("assets/demo"),
            fixture.0.join("assets/alias"),
        )
        .unwrap();
        let source = ResourceSource::directory(fixture.0.clone());
        assert_eq!(
            source.list("assets/"),
            [
                "assets/alias/textures/one.png",
                "assets/demo/textures/one.png"
            ]
        );
        let first = source.fingerprint_under("assets", &["textures"]).unwrap();
        fs::write(fixture.0.join("assets/demo/textures/one.png"), b"changed").unwrap();
        assert_ne!(
            source.fingerprint_under("assets", &["textures"]),
            Some(first)
        );
    }

    #[test]
    fn folder_and_archive_have_identical_lookup_and_listing() {
        let fixture = Fixture::new();
        let files: &[(&str, &[u8])] = &[
            ("assets/demo/a/file.json", b"nested"),
            ("assets/demo/a.json", b"flat"),
            ("data/demo/tags/item/test.json", b"tag"),
            ("data/demo/recipe/test.json", b"recipe"),
        ];
        let directory = fixture.0.join("folder");
        for (name, bytes) in files {
            let path = directory.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let folder = ResourceSource::directory(directory);
        let archive = ResourceSource::archive(&fixture.archive("pack.jar", files)).unwrap();
        for (name, bytes) in files {
            assert_eq!(folder.read(name).unwrap(), *bytes);
            assert_eq!(archive.read(name).unwrap(), *bytes);
            for source in [&folder, &archive] {
                assert!(source.contains(name));
                assert_eq!(
                    source.read_limited(name, bytes.len() as u64).unwrap(),
                    *bytes
                );
                assert_eq!(
                    source
                        .read_limited(name, bytes.len() as u64 - 1)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::InvalidData
                );
            }
        }
        assert_eq!(folder.namespaces("assets"), ["demo"]);
        assert_eq!(archive.namespaces("assets"), ["demo"]);
        for source in [&folder, &archive] {
            assert!(!source.contains("missing"));
            assert!(!source.contains("../escape"));
            assert!(source.namespaces("../assets").is_empty());
        }
        for prefix in ["", "assets/", "assets/demo/a", "missing/"] {
            assert_eq!(folder.list(prefix), archive.list(prefix));
        }
        assert_eq!(
            folder.list_under("data", &["tags"]),
            archive.list_under("data", &["tags"])
        );
        assert_eq!(
            archive.list_under("data", &["tags"]),
            ["data/demo/tags/item/test.json"]
        );
        assert_eq!(
            archive.read("missing").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn archive_safety_is_enforced_without_extracting_files() {
        let fixture = Fixture::new();
        let path = fixture.archive(
            "pack.zip",
            &[
                ("assets/demo/good.txt", b"good"),
                ("assets\\demo\\normalized.txt", b"normalized"),
                ("../escape", b"bad"),
                ("assets/demo/../escape", b"bad"),
                ("assets//bad", b"bad"),
                ("C:/escape", b"bad"),
            ],
        );
        let source = ResourceSource::archive(&path).unwrap();
        assert_eq!(
            source.list(""),
            ["assets/demo/good.txt", "assets/demo/normalized.txt"]
        );
        assert_eq!(source.read("assets/demo/good.txt").unwrap(), b"good");
        assert_eq!(
            source.read("assets/demo/normalized.txt").unwrap(),
            b"normalized"
        );
        for name in [
            "../escape",
            "assets/demo/../escape",
            "/escape",
            "C:/escape",
            "assets//bad",
        ] {
            assert_eq!(
                source.read(name).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert!(!fixture.0.join("assets").exists());
        assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 1);
    }

    #[test]
    fn bounded_indexed_and_scoped_reads_keep_source_limits() {
        let fixture = Fixture::new();
        let archive =
            ResourceSource::archive(&fixture.archive("pack.jar", &[("layer/file", b"abcd")]))
                .unwrap();
        let scoped = archive.subdirectory("layer").unwrap();
        let indexed = ResourceSource::indexed(BTreeMap::from([
            ("file".into(), Resource::file(scoped.clone(), "file".into())),
            ("derived".into(), Resource::bytes(b"abcd".to_vec())),
        ]));
        for (source, name) in [(&scoped, "file"), (&indexed, "file"), (&indexed, "derived")] {
            assert!(source.contains(name));
            assert_eq!(source.read_head(name, 2).unwrap(), b"ab");
            assert_eq!(source.read_head(name, 0).unwrap(), b"");
            assert_eq!(source.read_head(name, 8).unwrap(), b"abcd");
            assert_eq!(source.read_limited(name, 4).unwrap(), b"abcd");
            assert_eq!(
                source.read_limited(name, 3).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(
                source.read_limited("missing", 4).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        }
    }

    #[test]
    fn prepared_resource_presence_uses_the_same_bytes_as_reads_and_keeps_disk_sounds() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("sunrise-resources.json"), b"{}").unwrap();
        let image = "assets/demo/textures/image.png";
        let sound = "assets/demo/sounds/sound.ogg";
        for (name, bytes) in [(image, b"image".as_slice()), (sound, b"sound")] {
            let path = fixture.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        sunrise_core::prepared_files::write(&fixture.0).unwrap();
        fs::write(
            fixture.0.join("assets/demo/textures/added.png"),
            b"not prepared",
        )
        .unwrap();
        let source = ResourceSource::directory(fixture.0.clone());
        assert!(source.contains(image));
        assert!(source.contains(sound));
        assert_eq!(source.read_limited(image, 5).unwrap(), b"image");
        assert_eq!(source.read_limited(sound, 5).unwrap(), b"sound");
        fs::write(fixture.0.join(image), b"not in the prepared generation").unwrap();
        let mut bytes = Vec::new();
        source
            .open_resource(ResourcePath::new(image).unwrap())
            .unwrap()
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, b"image");
        assert!(!source.contains("assets/demo/textures/added.png"));
        assert!(!source.contains("assets/demo/textures"));
        assert!(
            source
                .list("assets/demo/sounds/")
                .contains(&sound.to_owned())
        );
    }

    #[test]
    fn indexed_resource_distinguishes_an_absent_name_from_an_unreadable_file() {
        let fixture = Fixture::new();
        let winner = "data/demo/config.json";
        let pack = ResourceSource::indexed(BTreeMap::from([(
            winner.to_owned(),
            Resource::file(ResourceSource::directory(fixture.0.clone()), winner.into()),
        )]));
        let missing = ResourcePath::new("data/demo/missing.json").unwrap();
        assert!(pack.open_resource(missing).unwrap().is_none());
        assert!(matches!(
            pack.open_resource(ResourcePath::new(winner).unwrap()),
            Err(error) if error.kind() == io::ErrorKind::NotFound
        ));
        assert!(ResourcePath::new("../data/demo/config.json").is_none());
    }

    #[test]
    fn resource_reader_streams_past_the_old_limit() {
        let fixture = Fixture::new();
        let name = "data/demo/large.bin";
        let path = fixture.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let old_limit = 64 * 1024 * 1024;
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(b"start").unwrap();
        file.seek(SeekFrom::Start(old_limit)).unwrap();
        file.write_all(b"end").unwrap();
        drop(file);
        let source = ResourceSource::directory(fixture.0.clone());

        let mut reader = source
            .open_resource(ResourcePath::new(name).unwrap())
            .unwrap()
            .unwrap();
        let mut marker = [0; 5];
        reader.read_exact(&mut marker).unwrap();
        assert_eq!(&marker, b"start");
        assert_eq!(
            io::copy(&mut reader.by_ref().take(old_limit - 5), &mut io::sink()).unwrap(),
            old_limit - 5
        );
        let mut tail = Vec::new();
        reader.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, b"end");
    }

    #[test]
    fn reload_opens_new_bytes_and_existing_readers_keep_their_snapshot() {
        let fixture = Fixture::new();
        let name = "assets/demo/value.txt";
        let path = fixture.archive("pack.jar", &[(name, b"before")]);
        let before = ResourceSource::archive(&path).unwrap();
        let shared = before.clone();
        let resource = ResourcePath::new(name).unwrap();
        let mut reader = before.open_resource(resource).unwrap().unwrap();
        let replacement = fixture.archive(
            "new.jar",
            &[(name, b"after"), ("data/demo/new.json", b"new")],
        );
        fs::rename(&path, fixture.0.join("old.jar")).unwrap();
        fs::rename(replacement, &path).unwrap();
        let after = ResourceSource::archive(&path).unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"before");
        assert_eq!(shared.read(name).unwrap(), b"before");
        bytes.clear();
        after
            .open_resource(resource)
            .unwrap()
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, b"after");
        assert!(before.list("data/").is_empty());
        assert_eq!(after.list("data/"), ["data/demo/new.json"]);
        assert!(!fixture.0.join("assets").exists());
    }

    #[test]
    fn overlay_with_layers_matches_indexed_with_layers_across_reads_and_listings() {
        let fixture = Fixture::new();
        let base_dir = fixture.0.join("base");
        let layer1_dir = fixture.0.join("layer1");
        let layer2_dir = fixture.0.join("layer2");
        let write = |root: &Path, rel: &str, bytes: &[u8]| {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        };
        // Base files: one untouched, one overridden by layer 1, one hidden.
        write(&base_dir, "assets/minecraft/lang/en_us.json", b"base-lang");
        write(
            &base_dir,
            "assets/minecraft/textures/gui/base.png",
            b"base-tex",
        );
        write(&base_dir, "assets/minecraft/hidden.txt", b"secret");
        write(&base_dir, "data/minecraft/tags/block/base.json", b"tag");

        // Layer 1 overrides a base file and adds its own file.
        write(
            &layer1_dir,
            "assets/minecraft/lang/en_us.json",
            b"layer1-lang",
        );
        write(&layer1_dir, "assets/mod_a/lang/en_us.json", b"mod-a-lang");

        // Layer 2 overrides layer 1's file and adds a second namespace.
        write(
            &layer2_dir,
            "assets/minecraft/lang/en_us.json",
            b"layer2-lang",
        );
        write(&layer2_dir, "assets/mod_b/textures/icon.png", b"mod-b-icon");

        let base = ResourceSource::directory(base_dir);
        let l1 = ResourceSource::directory(layer1_dir);
        let l2 = ResourceSource::directory(layer2_dir);

        let overrides = BTreeMap::from([
            (
                "assets/minecraft/lang/en_us.json".to_owned(),
                Resource::file(l2.clone(), "assets/minecraft/lang/en_us.json".to_owned()),
            ),
            (
                "assets/mod_a/lang/en_us.json".to_owned(),
                Resource::file(l1.clone(), "assets/mod_a/lang/en_us.json".to_owned()),
            ),
            (
                "assets/mod_b/textures/icon.png".to_owned(),
                Resource::file(l2.clone(), "assets/mod_b/textures/icon.png".to_owned()),
            ),
        ]);
        let hidden = BTreeSet::from(["assets/minecraft/hidden.txt".to_owned()]);
        let stacks = BTreeMap::from([(
            "assets/minecraft/lang/en_us.json".to_owned(),
            vec![
                Resource::file(base.clone(), "assets/minecraft/lang/en_us.json".to_owned()),
                Resource::file(l1.clone(), "assets/minecraft/lang/en_us.json".to_owned()),
                Resource::file(l2.clone(), "assets/minecraft/lang/en_us.json".to_owned()),
            ],
        )]);

        // Equivalent eager indexed source (the old path).
        let mut flat: BTreeMap<String, Resource> = base
            .list("")
            .into_iter()
            .filter(|name| !hidden.contains(name))
            .map(|name| (name.clone(), Resource::file(base.clone(), name)))
            .collect();
        flat.extend(overrides.clone());
        let indexed = ResourceSource::indexed_with_layers(flat, stacks.clone(), None);
        let overlay = ResourceSource::overlay_with_layers(base, overrides, hidden, stacks, None);

        for prefix in [
            "",
            "assets/",
            "assets/minecraft/",
            "assets/mod_a/",
            "assets/mod_b/",
            "data/",
            "missing/",
        ] {
            assert_eq!(
                overlay.list(prefix),
                indexed.list(prefix),
                "list({prefix:?})"
            );
        }
        assert_eq!(
            overlay.list_under("assets", &["lang", "textures"]),
            indexed.list_under("assets", &["lang", "textures"])
        );
        assert_eq!(
            overlay.list_under("data", &["tags"]),
            indexed.list_under("data", &["tags"])
        );
        assert_eq!(overlay.namespaces("assets"), indexed.namespaces("assets"));
        let empty_dir = fixture.0.join("base/assets/empty_ns");
        fs::create_dir_all(&empty_dir).unwrap();
        let overlay_no_hidden = ResourceSource::overlay_with_layers(
            ResourceSource::directory(fixture.0.join("base")),
            BTreeMap::from([(
                "assets/mod_a/lang/en_us.json".to_owned(),
                Resource::file(l1.clone(), "assets/mod_a/lang/en_us.json".to_owned()),
            )]),
            BTreeSet::new(),
            BTreeMap::new(),
            None,
        );
        assert_eq!(
            overlay_no_hidden.namespaces("assets"),
            ["minecraft", "mod_a"]
        );
        assert!(
            overlay_no_hidden
                .list("assets/")
                .iter()
                .all(|name| !name.contains("empty_ns")),
            "list() must not emit empty directories"
        );
        fs::write(
            fixture.0.join("base/pack.mcmeta"),
            r#"{"pack":{"pack_format":61}}"#,
        )
        .unwrap();
        let data_only =
            ResourceSource::directory(fixture.0.join("base")).restricted_to_prefix("data/");
        assert!(!data_only.contains("pack.mcmeta"));
        assert!(!data_only.contains("assets/minecraft/lang/en_us.json"));
        assert!(data_only.contains("data/minecraft/tags/block/base.json"));
        assert!(data_only.read("pack.mcmeta").is_err());
        assert!(data_only.read("assets/minecraft/lang/en_us.json").is_err());
        assert!(data_only.namespaces("assets").is_empty());
        assert_eq!(data_only.namespaces("data"), ["minecraft"]);
        assert_eq!(data_only.list(""), ["data/minecraft/tags/block/base.json"]);
        let data_overlay = ResourceSource::overlay_with_layers(
            data_only,
            BTreeMap::from([(
                "data/mod_a/tags/block/extra.json".to_owned(),
                Resource::bytes(b"{}".to_vec()),
            )]),
            BTreeSet::new(),
            BTreeMap::new(),
            None,
        );
        assert!(!data_overlay.contains("pack.mcmeta"));
        assert!(!data_overlay.contains("assets/minecraft/lang/en_us.json"));
        assert_eq!(
            data_overlay.list(""),
            [
                "data/minecraft/tags/block/base.json",
                "data/mod_a/tags/block/extra.json",
            ]
        );
        for name in [
            "assets/minecraft/lang/en_us.json",
            "assets/minecraft/textures/gui/base.png",
            "assets/mod_a/lang/en_us.json",
            "assets/mod_b/textures/icon.png",
            "data/minecraft/tags/block/base.json",
        ] {
            assert!(overlay.contains(name));
            assert_eq!(overlay.read(name).unwrap(), indexed.read(name).unwrap());
            assert_eq!(
                overlay.read_head(name, 4).unwrap(),
                indexed.read_head(name, 4).unwrap(),
                "read_head({name})"
            );
            assert_eq!(
                overlay.folder_of(name),
                indexed.folder_of(name),
                "folder_of({name})"
            );
            let mut o_bytes = Vec::new();
            let mut i_bytes = Vec::new();
            overlay
                .open_resource(ResourcePath::new(name).unwrap())
                .unwrap()
                .unwrap()
                .read_to_end(&mut o_bytes)
                .unwrap();
            indexed
                .open_resource(ResourcePath::new(name).unwrap())
                .unwrap()
                .unwrap()
                .read_to_end(&mut i_bytes)
                .unwrap();
            assert_eq!(o_bytes, i_bytes, "open_resource({name})");
            let (mut o_arch, mut i_arch) = (HashMap::new(), HashMap::new());
            assert_eq!(
                overlay.file_fingerprint(name, &mut o_arch),
                indexed.file_fingerprint(name, &mut i_arch),
                "file_fingerprint({name})"
            );
        }
        assert!(!overlay.contains("assets/minecraft/hidden.txt"));
        assert!(!indexed.contains("assets/minecraft/hidden.txt"));
        assert_eq!(
            overlay
                .read("assets/minecraft/hidden.txt")
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            overlay
                .read_head("assets/minecraft/hidden.txt", 4)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert!(
            overlay
                .open_resource(ResourcePath::new("assets/minecraft/hidden.txt").unwrap())
                .unwrap()
                .is_none()
        );
        assert_eq!(overlay.folder_of("assets/minecraft/hidden.txt"), None);
        assert_eq!(
            overlay.file_fingerprint("assets/minecraft/hidden.txt", &mut HashMap::new()),
            None
        );
        let overlay_stack: Vec<_> = overlay
            .stack("assets/minecraft/lang/en_us.json")
            .into_iter()
            .map(|r| r.read().unwrap())
            .collect();
        let indexed_stack: Vec<_> = indexed
            .stack("assets/minecraft/lang/en_us.json")
            .into_iter()
            .map(|r| r.read().unwrap())
            .collect();
        assert_eq!(overlay_stack, indexed_stack);
        assert_eq!(
            overlay_stack,
            vec![
                b"base-lang".to_vec(),
                b"layer1-lang".to_vec(),
                b"layer2-lang".to_vec(),
            ]
        );
    }

    #[test]
    fn extended_overlay_does_not_inherit_stale_list_cache() {
        let base = ResourceSource::indexed(BTreeMap::from([(
            "assets/minecraft/textures/a.png".to_owned(),
            Resource::bytes(b"a".to_vec()),
        )]));
        let overlay = ResourceSource::overlay_with_layers(
            base,
            BTreeMap::from([(
                "assets/minecraft/textures/b.png".to_owned(),
                Resource::bytes(b"b".to_vec()),
            )]),
            BTreeSet::new(),
            BTreeMap::new(),
            None,
        );
        // Warm the overlay's per-prefix list cache before extending it.
        assert_eq!(
            overlay.list("assets/minecraft/textures/"),
            [
                "assets/minecraft/textures/a.png",
                "assets/minecraft/textures/b.png",
            ]
        );
        let extended = overlay.extended(BTreeMap::from([(
            "assets/minecraft/textures/runtime.png".to_owned(),
            Resource::bytes(b"rt".to_vec()),
        )]));
        assert_eq!(
            extended.list("assets/minecraft/textures/"),
            [
                "assets/minecraft/textures/a.png",
                "assets/minecraft/textures/b.png",
                "assets/minecraft/textures/runtime.png",
            ]
        );
        // The extended listing must not leak back into the base overlay.
        assert_eq!(
            overlay.list("assets/minecraft/textures/"),
            [
                "assets/minecraft/textures/a.png",
                "assets/minecraft/textures/b.png",
            ]
        );
    }
}
