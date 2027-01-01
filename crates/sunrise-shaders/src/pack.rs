//! A pack is a folder or a `.zip` whose root holds a folder named `shaders`; everything else at
//! the root (licences, readmes, decoy folders) is ignored (spec 1.1). Every path a pack uses is
//! relative to that `shaders` folder, written with `/`.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
};

use zip::ZipArchive;

#[path = "pack_inputs.rs"]
mod inputs;

pub use inputs::PackInputs;
use inputs::{DirQuery, FileStamp};

/// The most bytes one file of a zipped pack unpacks to: far above any `.properties`, `.lang` or
/// GLSL file, with room for the largest textures packs carry.
pub const MAX_FILE: u64 = 64 << 20;

const ROOT: &str = "shaders";

pub struct Pack {
    name: String,
    files: Files,
    /// The values the player chose for the pack's options, applied to its sources as they are
    /// read (`options::apply`).
    chosen: BTreeMap<String, String>,
    /// The option values picked (`set_values`: a profile, `SUNRISE_SHADER_OPTIONS`), applied
    /// after `chosen`.
    values: crate::Values,
    cancel: Option<Arc<AtomicBool>>,
    tracker: Option<Mutex<PackInputs>>,
}

pub(crate) enum ReadCapped {
    Ok(Vec<u8>),
    Missing,
    TooLarge,
    ReadError(usize),
}

enum Files {
    Folder(PathBuf),
    Zip {
        archive: ZipArchive<Cursor<Arc<[u8]>>>,
        entries: BTreeMap<String, usize>,
        path: Option<PathBuf>,
        stamp: Option<FileStamp>,
        torn: bool,
    },
}

#[derive(Debug)]
pub enum PackError {
    Io(io::Error),
    Zip(String),
    /// A readable folder or archive with no `shaders` folder at its root.
    NoShadersFolder,
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Zip(e) => write!(f, "not a readable zip: {e}"),
            Self::NoShadersFolder => f.write_str("no shaders folder at the root of the pack"),
        }
    }
}

impl std::error::Error for PackError {}

impl From<io::Error> for PackError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl Pack {
    fn new(name: String, files: Files) -> Self {
        Self {
            name,
            files,
            chosen: BTreeMap::new(),
            values: crate::Values::default(),
            cancel: None,
            tracker: None,
        }
    }

    /// Opens a pack folder or a `.zip` archive.
    pub fn open(path: &Path) -> Result<Self, PackError> {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let files = if path.is_dir() {
            let root = path.join(ROOT);
            if !root.is_dir() {
                return Err(PackError::NoShadersFolder);
            }
            Files::Folder(root)
        } else {
            let before = fs::metadata(path)?;
            let before_stamp = FileStamp::from_meta(&before, true);
            let bytes = fs::read(path)?;
            let after_stamp = fs::metadata(path)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| FileStamp::from_meta(&m, true));
            let torn = after_stamp != Some(before_stamp) || bytes.len() as u64 != before.len();
            Self::zip_files(bytes, Some(path.to_path_buf()), Some(before_stamp), torn)?
        };
        Ok(Self::new(name, files))
    }

    /// An archive held in memory; `name` is what [`Pack::name`] returns.
    pub fn from_zip_bytes(name: &str, bytes: Vec<u8>) -> Result<Self, PackError> {
        Ok(Self::new(
            name.to_owned(),
            Self::zip_files(bytes, None, None, false)?,
        ))
    }

    fn zip_files(
        bytes: Vec<u8>,
        path: Option<PathBuf>,
        stamp: Option<FileStamp>,
        torn: bool,
    ) -> Result<Files, PackError> {
        let archive = ZipArchive::new(Cursor::new(Arc::from(bytes)))
            .map_err(|e| PackError::Zip(e.to_string()))?;
        let mut entries = BTreeMap::new();
        for i in 0..archive.len() {
            let Some(name) = archive.name_for_index(i) else {
                continue;
            };
            let name = name
                .map_err(|e| PackError::Zip(e.to_string()))?
                .replace('\\', "/");
            if let Some(inner) = name.strip_prefix(ROOT).and_then(|n| n.strip_prefix('/'))
                && !inner.is_empty()
                && !inner.ends_with('/')
            {
                entries.insert(inner.to_owned(), i);
            }
        }
        if entries.is_empty() {
            return Err(PackError::NoShadersFolder);
        }
        Ok(Files::Zip {
            archive,
            entries,
            path,
            stamp,
            torn,
        })
    }

    /// Enables opt-in tracking of disk inputs read through this pack.
    pub fn track_reads(mut self) -> Self {
        if self.tracker.is_none() {
            let inputs = match &self.files {
                Files::Folder(root) => PackInputs::folder(root.clone()),
                Files::Zip {
                    path, stamp, torn, ..
                } => PackInputs::zip(path.clone(), *stamp, *torn),
            };
            self.tracker = Some(Mutex::new(inputs));
        }
        self
    }

    fn lock_tracker(&self) -> Option<MutexGuard<'_, PackInputs>> {
        let tracker = self.tracker.as_ref()?;
        Some(match tracker.lock() {
            Ok(guard) => guard,
            Err(poison) => {
                let mut guard = poison.into_inner();
                guard.mark_torn();
                guard
            }
        })
    }

    /// Snapshot of disk inputs recorded since [`Pack::track_reads`], or `None` when untracked.
    pub fn tracked_inputs(&self) -> Option<PackInputs> {
        self.lock_tracker().map(|g| g.clone())
    }

    fn record_file(&self, path: String, stamp: FileStamp) {
        if let Some(mut g) = self.lock_tracker() {
            g.record_file(path, stamp);
        }
    }

    fn mark_torn(&self) {
        if let Some(mut g) = self.lock_tracker() {
            g.mark_torn();
        }
    }

    /// Installs a cancellation flag observed by subsequent pack reads and scans.
    pub fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = Some(cancel);
    }

    pub(crate) fn replace_cancel(
        &mut self,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Option<Arc<AtomicBool>> {
        std::mem::replace(&mut self.cancel, cancel)
    }

    /// Whether the installed cancellation flag has been raised.
    pub fn cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    /// The pack with options at the values in `chosen` (name to value, `true` or `false` for a
    /// switch) instead of their defaults. A value the option doesn't list (a file edited by
    /// hand) is left out.
    pub fn with_chosen(mut self, chosen: BTreeMap<String, String>) -> Self {
        let options = crate::options(&self);
        self.chosen = chosen
            .into_iter()
            .filter(|(name, value)| options.get(name).is_some_and(|o| o.values.contains(value)))
            .collect();
        self
    }

    /// The option values chosen in [`Pack::with_chosen`], by name.
    pub(crate) fn chosen(&self) -> &BTreeMap<String, String> {
        &self.chosen
    }

    /// The folder or file name the pack was opened from (`BSL.zip`).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Bytes of a file under `shaders/` (`None` if missing, escaping, or a zip entry > `MAX_FILE`).
    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        if self.cancelled() {
            return None;
        }
        let path = normalize(path)?;
        match &self.files {
            Files::Folder(root) => match self.read_folder_file(root, path, None) {
                ReadCapped::Ok(bytes) => Some(bytes),
                _ => None,
            },
            Files::Zip { .. } => self.read_capped(&path, MAX_FILE),
        }
    }

    /// Bounded read of up to `cap` bytes from a folder or zip entry without trusting declared size.
    fn read_capped(&self, path: &str, cap: u64) -> Option<Vec<u8>> {
        match self.read_capped_result(path, cap) {
            ReadCapped::Ok(bytes) => Some(bytes),
            _ => None,
        }
    }

    fn read_folder_file(&self, root: &Path, path: String, cap: Option<u64>) -> ReadCapped {
        let open = fs::File::open(root.join(&path))
            .ok()
            .and_then(|f| f.metadata().ok().filter(|m| m.is_file()).map(|m| (f, m)));
        let Some((mut file, meta)) = open else {
            if !self.cancelled() {
                self.record_file(path, FileStamp::Missing);
            }
            return ReadCapped::Missing;
        };
        let len = meta.len();
        if cap.is_some_and(|limit| len > limit) {
            if !self.cancelled() && self.tracker.is_some() {
                self.record_file(path, FileStamp::from_meta(&meta, false));
            }
            return ReadCapped::TooLarge;
        }
        let stamp = self
            .tracker
            .as_ref()
            .map(|_| FileStamp::from_meta(&meta, true));
        let mut out = Vec::new();
        let read_res = match cap {
            Some(limit) => file
                .by_ref()
                .take(limit.saturating_add(1))
                .read_to_end(&mut out),
            None => file.read_to_end(&mut out),
        };
        if read_res.is_err() {
            if !self.cancelled() {
                self.mark_torn();
            }
            return ReadCapped::ReadError(out.len());
        }
        if self.cancelled() {
            return ReadCapped::Missing;
        }
        if cap.is_some_and(|limit| out.len() as u64 > limit) {
            if self.tracker.is_some() {
                self.mark_torn();
                self.record_file(path, FileStamp::from_meta(&meta, false));
            }
            return ReadCapped::TooLarge;
        }
        if let Some(stamp) = stamp {
            let post = file
                .metadata()
                .ok()
                .filter(|m| m.is_file())
                .map(|m| FileStamp::from_meta(&m, true));
            if out.len() as u64 != len || post != Some(stamp) {
                self.mark_torn();
            }
            self.record_file(path, stamp);
        }
        ReadCapped::Ok(out)
    }

    pub(crate) fn read_capped_result(&self, path: &str, cap: u64) -> ReadCapped {
        if self.cancelled() {
            return ReadCapped::Missing;
        }
        let Some(path) = normalize(path) else {
            return ReadCapped::Missing;
        };
        match &self.files {
            Files::Folder(root) => self.read_folder_file(root, path, Some(cap)),
            Files::Zip {
                archive, entries, ..
            } => {
                // A clone shares the bytes and the central directory; reading needs `&mut`.
                let Some(&index) = entries.get(&path) else {
                    return ReadCapped::Missing;
                };
                let mut archive = archive.clone();
                let Ok(mut entry) = archive.by_index(index) else {
                    return ReadCapped::Missing;
                };
                if entry.size() > cap {
                    return ReadCapped::TooLarge;
                }
                let mut out = Vec::new();
                if (&mut entry)
                    .take(cap.saturating_add(1))
                    .read_to_end(&mut out)
                    .is_err()
                {
                    return ReadCapped::ReadError(out.len());
                }
                if self.cancelled() {
                    ReadCapped::Missing
                } else if out.len() as u64 > cap {
                    ReadCapped::TooLarge
                } else {
                    ReadCapped::Ok(out)
                }
            }
        }
    }

    /// Read a text file if it fits within `cap` bytes raw, decoded, and after chosen-option apply.
    pub(crate) fn read_text_capped(
        &self,
        path: &str,
        cap: usize,
        apply_chosen: bool,
    ) -> crate::options::OptionRead<(String, usize)> {
        if self.cancelled() {
            return crate::options::OptionRead::Missing;
        }
        let bytes = match self.read_capped_result(path, (cap as u64).min(MAX_FILE)) {
            ReadCapped::Ok(bytes) => bytes,
            ReadCapped::Missing => return crate::options::OptionRead::Missing,
            ReadCapped::TooLarge => return crate::options::OptionRead::OverBudget,
            ReadCapped::ReadError(n) => return crate::options::OptionRead::ReadError(n),
        };
        let raw_len = bytes.len();
        let text = String::from_utf8_lossy(&bytes);
        let stripped = text.strip_prefix('\u{feff}').unwrap_or(&text);
        if stripped.len() > cap {
            return crate::options::OptionRead::OverBudget;
        }
        let source = !path.ends_with(".properties") && !path.ends_with(".lang");
        let owned = if apply_chosen && source && !self.chosen.is_empty() {
            let Some(applied) = crate::options::apply_capped(stripped, &self.chosen, cap) else {
                return crate::options::OptionRead::OverBudget;
            };
            applied
        } else {
            stripped.to_owned()
        };
        if self.cancelled() {
            return crate::options::OptionRead::Missing;
        }
        let cost = raw_len.max(owned.len());
        if cost > cap {
            crate::options::OptionRead::OverBudget
        } else {
            crate::options::OptionRead::Ok((owned, cost))
        }
    }

    /// A text file, decoded as UTF-8 (invalid bytes replaced) without its byte-order mark, with
    /// the chosen option values (`with_chosen`, then `set_values`) in its sources.
    pub fn read_text(&self, path: &str) -> Option<String> {
        if self.cancelled() {
            return None;
        }
        let text = self.read_text_as_written(path)?;
        let source = !path.ends_with(".properties")
            && !path.ends_with(".lang")
            && !path.starts_with("lang/");
        let mut text = text;
        if source && !self.chosen.is_empty() {
            text = crate::options::apply(&text, &self.chosen);
        }
        if source && !self.values.is_empty() {
            text = self.values.apply(&text);
        }
        (!self.cancelled()).then_some(text)
    }

    /// The option values the player picked (spec 8.1, 8.3), from now on in every source read.
    pub fn set_values(&mut self, values: crate::Values) {
        self.values = values;
    }

    /// [`Pack::read_text`] without the chosen option values: the file as the pack wrote it.
    pub(crate) fn read_text_as_written(&self, path: &str) -> Option<String> {
        if self.cancelled() {
            return None;
        }
        let bytes = self.read(path)?;
        let text = String::from_utf8_lossy(&bytes);
        let out = text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned();
        (!self.cancelled()).then_some(out)
    }

    pub fn exists(&self, path: &str) -> bool {
        if self.cancelled() {
            return false;
        }
        let Some(path) = normalize(path) else {
            return false;
        };
        match &self.files {
            Files::Folder(root) if self.tracker.is_none() => root.join(path).is_file(),
            Files::Folder(root) => match fs::metadata(root.join(&path)) {
                Ok(meta) if meta.is_file() => {
                    if self.cancelled() {
                        return false;
                    }
                    self.record_file(path, FileStamp::from_meta(&meta, false));
                    true
                }
                _ => {
                    if !self.cancelled() {
                        self.record_file(path, FileStamp::Missing);
                    }
                    false
                }
            },
            Files::Zip { entries, .. } => entries.contains_key(&path),
        }
    }

    fn list_dir(&self, dir: &str, follow_symlinks: bool, exts: Option<&[&str]>) -> Vec<String> {
        if self.cancelled() {
            return Vec::new();
        }
        let Some(dir) = normalize(dir) else {
            return Vec::new();
        };
        let names = match &self.files {
            Files::Folder(root) => {
                let Some(names) =
                    read_dir_names(root, &dir, follow_symlinks, exts, &|| self.cancelled())
                else {
                    return Vec::new();
                };
                if !self.cancelled()
                    && let Some(mut g) = self.lock_tracker()
                {
                    let query = DirQuery {
                        dir,
                        follow_symlinks,
                        exts: exts.map(sorted_exts),
                    };
                    g.record_dir(query, names.clone());
                }
                names
            }
            Files::Zip { entries, .. } => zip_dir_names(entries, &dir, exts, &|| self.cancelled()),
        };
        if self.cancelled() { Vec::new() } else { names }
    }

    /// The names of the files directly inside a folder of the pack (`""` for `shaders` itself),
    /// sorted.
    pub fn list(&self, dir: &str) -> Vec<String> {
        self.list_dir(dir, false, None)
    }

    /// The names of the files directly inside a folder of the pack that [`Pack::exists`] finds,
    /// a link to a file among them, sorted, optionally restricted to extensions in `exts`.
    pub(crate) fn files_in(&self, dir: &str, exts: Option<&[&str]>) -> Vec<String> {
        self.list_dir(dir, true, exts)
    }

    fn walk_files(&self, exts: Option<&[&str]>) -> Vec<String> {
        if self.cancelled() {
            return Vec::new();
        }
        let names = match &self.files {
            Files::Folder(root) => {
                let Some(names) = walk_folder_files(root, exts, &|| self.cancelled()) else {
                    return Vec::new();
                };
                if !self.cancelled()
                    && let Some(mut g) = self.lock_tracker()
                {
                    g.record_walk(exts.map(sorted_exts), names.clone());
                }
                names
            }
            Files::Zip { entries, .. } => {
                let mut names = Vec::new();
                for key in entries.keys() {
                    if self.cancelled() {
                        return Vec::new();
                    }
                    if exts.is_none_or(|list| has_extension(key, list)) {
                        names.push(key.clone());
                    }
                }
                names
            }
        };
        if self.cancelled() { Vec::new() } else { names }
    }

    /// Every file of the pack under `shaders` whose extension is in `exts`, sorted.
    pub fn source_files(&self, exts: &[&str]) -> Vec<String> {
        self.walk_files(Some(exts))
    }

    /// Every file of the pack, by its path inside `shaders`, sorted.
    pub fn all_files(&self) -> Vec<String> {
        self.walk_files(None)
    }
}

fn sorted_exts(exts: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = exts.iter().map(|e| (*e).to_owned()).collect();
    out.sort();
    out.dedup();
    out
}

fn has_extension(path: &str, exts: &[&str]) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| exts.contains(&ext))
}

fn read_dir_names(
    root: &Path,
    dir: &str,
    follow_symlinks: bool,
    exts: Option<&[&str]>,
    cancelled: &impl Fn() -> bool,
) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for e in fs::read_dir(root.join(dir)).into_iter().flatten().flatten() {
        if cancelled() {
            return None;
        }
        let is_file = if follow_symlinks {
            e.path().is_file()
        } else {
            e.file_type().is_ok_and(|t| t.is_file())
        };
        let name = e.file_name().to_string_lossy().into_owned();
        if is_file && exts.is_none_or(|list| has_extension(&name, list)) {
            names.push(name);
        }
    }
    names.sort();
    Some(names)
}

fn zip_dir_names(
    entries: &BTreeMap<String, usize>,
    dir: &str,
    exts: Option<&[&str]>,
    cancelled: &impl Fn() -> bool,
) -> Vec<String> {
    let prefix = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    let mut names = Vec::new();
    for key in entries.keys() {
        if cancelled() {
            return Vec::new();
        }
        if let Some(rest) = key.strip_prefix(&prefix)
            && !rest.contains('/')
            && exts.is_none_or(|list| has_extension(rest, list))
        {
            names.push(rest.to_owned());
        }
    }
    names
}

fn walk_folder_files(
    root: &Path,
    exts: Option<&[&str]>,
    cancelled: &impl Fn() -> bool,
) -> Option<Vec<String>> {
    let mut names = Vec::new();
    let mut dirs = vec![String::new()];
    while let Some(dir) = dirs.pop() {
        if cancelled() {
            return None;
        }
        for e in fs::read_dir(root.join(&dir))
            .into_iter()
            .flatten()
            .flatten()
        {
            if cancelled() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let path = if dir.is_empty() {
                name
            } else {
                format!("{dir}/{name}")
            };
            match e.file_type() {
                Ok(t) if t.is_dir() => dirs.push(path),
                Ok(t) if t.is_file() && exts.is_none_or(|list| has_extension(&path, list)) => {
                    names.push(path);
                }
                _ => {}
            }
        }
    }
    names.sort();
    Some(names)
}

/// `a/./b/../c` → `a/c`; `None` for a path that climbs out of `shaders`.
pub(crate) fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    pub(crate) fn zip<C: AsRef<[u8]>>(files: &[(&str, C)]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (path, contents) in files {
            w.start_file(*path, options).unwrap();
            w.write_all(contents.as_ref()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sunrise-shaders-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(super) fn write_files(root: &Path, files: &[(&str, &str)]) {
        for (rel, body) in files {
            let full = root.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, body).unwrap();
        }
    }

    #[test]
    fn a_zipped_file_past_the_cap_reads_as_missing() {
        let bytes = zip(&[
            ("shaders/shaders.properties", vec![b' '; 64 << 10]),
            ("shaders/lib/common.glsl", b"void main() {}".to_vec()),
        ]);
        assert!(bytes.len() < 4 << 10);
        let pack = Pack::from_zip_bytes("P.zip", bytes).unwrap();
        assert_eq!(pack.read_capped("shaders.properties", 16 << 10), None);
        assert_eq!(
            pack.read_capped("shaders.properties", 64 << 10)
                .unwrap()
                .len(),
            64 << 10
        );
        assert_eq!(pack.read("lib/common.glsl").unwrap(), b"void main() {}");
    }

    #[test]
    fn zip_packs_read_only_the_shaders_folder() {
        let bytes = zip(&[
            ("License.txt", "x"),
            ("shaderFile_A.placebo/shaders.properties", "decoy"),
            ("shaders/shaders.properties", "sun=false"),
            ("shaders/lang/en_US.lang", "a=b"),
            ("shaders/lang/fr_FR.lang", "a=c"),
            ("shaders/lib/common.glsl", ""),
        ]);
        let pack = Pack::from_zip_bytes("P.zip", bytes).unwrap();
        assert_eq!(pack.read_text("shaders.properties").unwrap(), "sun=false");
        assert!(pack.exists("lib/common.glsl"));
        assert!(pack.exists("lib/../shaders.properties"));
        assert!(!pack.exists("../License.txt"));
        assert!(!pack.exists("License.txt"));
        assert_eq!(pack.list("lang"), ["en_US.lang", "fr_FR.lang"]);
        assert_eq!(pack.list(""), ["shaders.properties"]);
    }

    #[test]
    fn archives_without_a_shaders_folder_are_not_packs() {
        let bytes = zip(&[("Pack/shaders/final.fsh", ""), ("readme.txt", "")]);
        assert!(matches!(
            Pack::from_zip_bytes("P.zip", bytes),
            Err(PackError::NoShadersFolder)
        ));
        assert!(matches!(
            Pack::from_zip_bytes("P.zip", b"not a zip".to_vec()),
            Err(PackError::Zip(_))
        ));
    }

    #[test]
    fn folder_packs_read_the_same_way() {
        let dir = temp_dir("folder");
        write_files(
            &dir,
            &[
                ("shaders/lang/en_us.lang", "\u{feff}option.A=Alpha"),
                ("secret.txt", "outside"),
            ],
        );
        let pack = Pack::open(&dir).unwrap();
        assert_eq!(pack.read_text("lang/en_us.lang").unwrap(), "option.A=Alpha");
        assert_eq!(pack.list("lang"), ["en_us.lang"]);
        assert!(pack.read("../secret.txt").is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pack_remains_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Pack>();
        assert_send_sync::<PackInputs>();
    }
}
