use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::{read_dir_names, walk_folder_files};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileStamp {
    Missing,
    Present {
        len: u64,
        modified: Option<SystemTime>,
    },
    Read {
        len: u64,
        modified: Option<SystemTime>,
    },
}

impl FileStamp {
    pub(super) fn from_meta(meta: &fs::Metadata, read: bool) -> Self {
        let (len, modified) = (meta.len(), meta.modified().ok());
        if read {
            Self::Read { len, modified }
        } else {
            Self::Present { len, modified }
        }
    }

    fn meta(self) -> Option<(u64, Option<SystemTime>)> {
        match self {
            Self::Missing => None,
            Self::Present { len, modified } | Self::Read { len, modified } => Some((len, modified)),
        }
    }

    fn matches_disk(self, path: &Path) -> bool {
        let current = fs::metadata(path).ok().filter(|m| m.is_file());
        match (self.meta(), current) {
            (None, None) => true,
            (Some((len, modified)), Some(meta)) => {
                meta.len() == len && meta.modified().ok() == modified
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct DirQuery {
    pub(super) dir: String,
    pub(super) follow_symlinks: bool,
    pub(super) exts: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirEntryStamp {
    is_dir: bool,
    len: u64,
    modified: Option<SystemTime>,
}

impl DirEntryStamp {
    fn read(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            is_dir: meta.is_dir(),
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PackInputsKind {
    Folder {
        root: PathBuf,
        files: BTreeMap<String, FileStamp>,
        dirs: BTreeMap<DirQuery, Vec<String>>,
        walks: BTreeMap<Option<Vec<String>>, Vec<String>>,
    },
    OpenDir {
        root: PathBuf,
        shaders: Option<DirEntryStamp>,
    },
    Zip {
        path: Option<PathBuf>,
        stamp: Option<FileStamp>,
    },
}

/// Disk inputs observed while reading a [`super::Pack`], used to check whether the pack is unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackInputs {
    kind: PackInputsKind,
    torn: bool,
}

impl PackInputs {
    pub(super) fn folder(root: PathBuf) -> Self {
        Self {
            kind: PackInputsKind::Folder {
                root,
                files: BTreeMap::new(),
                dirs: BTreeMap::new(),
                walks: BTreeMap::new(),
            },
            torn: false,
        }
    }

    pub(super) fn zip(path: Option<PathBuf>, stamp: Option<FileStamp>, torn: bool) -> Self {
        Self {
            kind: PackInputsKind::Zip { path, stamp },
            torn,
        }
    }

    /// Minimal disk stamp for an open or panic failure without walking unread folder files.
    pub fn open_failure(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        if meta.is_dir() {
            Some(Self {
                kind: PackInputsKind::OpenDir {
                    root: path.to_path_buf(),
                    shaders: DirEntryStamp::read(&path.join("shaders")),
                },
                torn: false,
            })
        } else if meta.is_file() {
            Some(Self::zip(
                Some(path.to_path_buf()),
                Some(FileStamp::from_meta(&meta, true)),
                false,
            ))
        } else {
            None
        }
    }

    pub(super) fn mark_torn(&mut self) {
        self.torn = true;
    }

    pub(super) fn record_file(&mut self, path: String, next: FileStamp) {
        let PackInputsKind::Folder { files, .. } = &mut self.kind else {
            return;
        };
        match files.get_mut(&path) {
            None => _ = files.insert(path, next),
            Some(prev) => match (*prev, next) {
                (FileStamp::Missing, FileStamp::Missing) => {}
                (FileStamp::Present { .. }, _) if prev.meta() == next.meta() => *prev = next,
                (FileStamp::Read { .. }, _) if prev.meta() == next.meta() => {}
                _ => self.torn = true,
            },
        }
    }

    pub(super) fn record_dir(&mut self, query: DirQuery, names: Vec<String>) {
        if let PackInputsKind::Folder { dirs, .. } = &mut self.kind {
            match dirs.get(&query) {
                None => _ = dirs.insert(query, names),
                Some(prev) if prev != &names => self.torn = true,
                Some(_) => {}
            }
        }
    }

    pub(super) fn record_walk(&mut self, exts: Option<Vec<String>>, names: Vec<String>) {
        if let PackInputsKind::Folder { walks, .. } = &mut self.kind {
            match walks.get(&exts) {
                None => _ = walks.insert(exts, names),
                Some(prev) if prev != &names => self.torn = true,
                Some(_) => {}
            }
        }
    }

    /// Whether every recorded file, directory listing, and archive stamp still matches disk.
    pub fn unchanged_on_disk(&self) -> bool {
        if self.torn {
            return false;
        }
        match &self.kind {
            PackInputsKind::Zip { path, stamp } => path
                .as_ref()
                .zip(*stamp)
                .is_some_and(|(p, s)| s.matches_disk(p)),
            PackInputsKind::OpenDir { root, shaders } => {
                root.is_dir() && DirEntryStamp::read(&root.join("shaders")) == *shaders
            }
            PackInputsKind::Folder {
                root,
                files,
                dirs,
                walks,
            } => {
                if !root.is_dir()
                    || files
                        .iter()
                        .any(|(rel, stamp)| !stamp.matches_disk(&root.join(rel)))
                {
                    return false;
                }
                let never = || false;
                fn as_strs(list: &Option<Vec<String>>) -> Option<Vec<&str>> {
                    list.as_ref()
                        .map(|v| v.iter().map(String::as_str).collect())
                }
                dirs.iter().all(|(q, expected)| {
                    let ext_refs = as_strs(&q.exts);
                    read_dir_names(root, &q.dir, q.follow_symlinks, ext_refs.as_deref(), &never)
                        .as_ref()
                        == Some(expected)
                }) && walks.iter().all(|(exts, expected)| {
                    let ext_refs = as_strs(exts);
                    walk_folder_files(root, ext_refs.as_deref(), &never).as_ref() == Some(expected)
                })
            }
        }
    }

    /// Deterministic hash of the recorded stamps; `None` if torn or an in-memory zip.
    pub fn fingerprint(&self) -> Option<u64> {
        if self.torn {
            return None;
        }
        let mut h = Hasher64(0xcbf2_9ce4_8422_2325);
        match &self.kind {
            PackInputsKind::Zip { path, stamp } => {
                let (path, stamp) = path.as_ref().zip(*stamp)?;
                h.u8(1);
                h.str(&path.to_string_lossy());
                h.stamp(stamp);
            }
            PackInputsKind::OpenDir { root, shaders } => {
                h.u8(3);
                h.str(&root.to_string_lossy());
                match shaders {
                    None => h.u8(0),
                    Some(entry) => {
                        h.u8(1);
                        h.u8(u8::from(entry.is_dir));
                        h.stamp(FileStamp::Present {
                            len: entry.len,
                            modified: entry.modified,
                        });
                    }
                }
            }
            PackInputsKind::Folder {
                root,
                files,
                dirs,
                walks,
            } => {
                h.u8(2);
                h.str(&root.to_string_lossy());
                h.u64(files.len() as u64);
                for (path, stamp) in files {
                    h.str(path);
                    h.stamp(*stamp);
                }
                h.u64(dirs.len() as u64);
                for (q, entries) in dirs {
                    h.str(&q.dir);
                    h.u8(u8::from(q.follow_symlinks));
                    h.opt_strings(q.exts.as_deref());
                    h.strings(entries);
                }
                h.u64(walks.len() as u64);
                for (exts, entries) in walks {
                    h.opt_strings(exts.as_deref());
                    h.strings(entries);
                }
            }
        }
        Some(h.0)
    }

    /// Sorted normalized `shaders/`-relative paths recorded in `files`.
    pub fn read_files(&self) -> Vec<&str> {
        match &self.kind {
            PackInputsKind::Folder { files, .. } => files.keys().map(String::as_str).collect(),
            PackInputsKind::OpenDir { .. } | PackInputsKind::Zip { .. } => Vec::new(),
        }
    }
}

struct Hasher64(u64);

impl Hasher64 {
    fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.bytes(s.as_bytes());
    }
    fn strings(&mut self, list: &[String]) {
        self.u64(list.len() as u64);
        for item in list {
            self.str(item);
        }
    }
    fn opt_strings(&mut self, list: Option<&[String]>) {
        self.u8(u8::from(list.is_some()));
        if let Some(items) = list {
            self.strings(items);
        }
    }
    fn stamp(&mut self, stamp: FileStamp) {
        let (tag, meta) = match stamp {
            FileStamp::Missing => (0, None),
            FileStamp::Present { len, modified } => (1, Some((len, modified))),
            FileStamp::Read { len, modified } => (2, Some((len, modified))),
        };
        self.u8(tag);
        if let Some((len, modified)) = meta {
            self.u64(len);
            match modified {
                None => self.u8(0),
                Some(ts) => {
                    let (sign, dur) = match ts.duration_since(UNIX_EPOCH) {
                        Ok(d) => (1, d),
                        Err(e) => (2, e.duration()),
                    };
                    self.u8(sign);
                    self.u64(dur.as_secs());
                    self.u64(u64::from(dur.subsec_nanos()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::super::Pack;
    use super::super::tests::{temp_dir, write_files, zip};

    const MIN_VSH: &str = "#version 330\nvoid main() { gl_Position = vec4(0.0); }\n";
    const MIN_FSH: &str = "#version 330\nout vec4 c;\nvoid main() { c = vec4(1.0); }\n";

    #[test]
    fn unread_root_and_shaders_readme_do_not_invalidate_tracked_folder() {
        let dir = temp_dir("track-readme");
        write_files(
            &dir,
            &[
                ("README.md", "initial root readme\n"),
                ("shaders/final.vsh", MIN_VSH),
                ("shaders/final.fsh", MIN_FSH),
            ],
        );
        let mut pack = Pack::open(&dir).unwrap().track_reads();
        let mut macros = crate::Macros::standard();
        assert_eq!(crate::identity::asked_cancellable(&pack, &[]), Some(None));
        let (props, _) = crate::read_properties(&pack, &mut macros);
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(
            crate::load_post_cancellable(
                &mut pack,
                "",
                &props,
                &macros,
                &Default::default(),
                cancel
            )
            .is_some()
        );
        let inputs = pack.tracked_inputs().unwrap();
        assert!(inputs.unchanged_on_disk());
        assert!(inputs.fingerprint().is_some());
        assert!(!inputs.read_files().contains(&"README.md"));

        write_files(&dir, &[("README.md", "edited root readme longer\n")]);
        assert!(inputs.unchanged_on_disk());
        write_files(&dir, &[("shaders/README.md", "new unread readme\n")]);
        assert!(inputs.unchanged_on_disk());
        write_files(
            &dir,
            &[("shaders/README.md", "edited unread readme longer\n")],
        );
        assert!(inputs.unchanged_on_disk());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn editing_read_or_probed_or_source_files_invalidates_tracked_folder() {
        let fsh = "#version 330\n#include \"/lib/extra.cfg\"\nout vec4 c;\nvoid main() { c = vec4(1.0); }\n";
        let make = |name: &str| {
            let dir = temp_dir(name);
            write_files(
                &dir,
                &[
                    ("shaders/shaders.properties", "sun = true\n"),
                    ("shaders/lib/extra.cfg", "#define EXTRA_OPT\n"),
                    ("shaders/final.vsh", MIN_VSH),
                    ("shaders/final.fsh", fsh),
                ],
            );
            let pack = Pack::open(&dir).unwrap().track_reads();
            let mut macros = crate::Macros::standard();
            let (props, _) = crate::read_properties(&pack, &mut macros);
            let folder = crate::dimension_folder_named(&pack, "minecraft:overworld", 0);
            let _ = crate::load_post(&pack, &folder, &props, &macros, &Default::default());
            (dir, pack.tracked_inputs().unwrap())
        };
        for (tag, rel, body) in [
            (
                "fsh",
                "shaders/final.fsh",
                "#version 330\n#include \"/lib/extra.cfg\"\nout vec4 c;\nvoid main() { c = vec4(0.5); } // edit\n",
            ),
            (
                "inc",
                "shaders/lib/extra.cfg",
                "#define EXTRA_OPT\n// edited\n",
            ),
            (
                "props",
                "shaders/shaders.properties",
                "sun = false // changed\n",
            ),
            (
                "dim",
                "shaders/dimension.properties",
                "dimension.world0 = overworld\n",
            ),
            ("comp", "shaders/composite.fsh", "void main() {}\n"),
        ] {
            let (dir, inputs) = make(&format!("track-edit-{tag}"));
            assert!(inputs.unchanged_on_disk(), "{tag}");
            assert!(inputs.read_files().contains(&"lib/extra.cfg"));
            write_files(&dir, &[(rel, body)]);
            assert!(!inputs.unchanged_on_disk(), "{tag}");
            fs::remove_dir_all(&dir).unwrap();
        }
        let (dir, inputs) = make("track-add-glsl");
        write_files(&dir, &[("shaders/lib/added.glsl", "// added\n")]);
        assert!(!inputs.unchanged_on_disk());
        fs::remove_file(dir.join("shaders/lib/added.glsl")).unwrap();
        assert!(inputs.unchanged_on_disk());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mid_load_file_change_marks_pack_inputs_torn() {
        let dir = temp_dir("track-torn");
        write_files(&dir, &[("shaders/final.fsh", MIN_FSH)]);
        let pack = Pack::open(&dir).unwrap().track_reads();
        assert!(pack.read_text("final.fsh").is_some());
        assert!(pack.tracked_inputs().unwrap().unchanged_on_disk());
        write_files(&dir, &[("shaders/final.fsh", "// mutated\n")]);
        assert!(pack.read_text("final.fsh").is_some());
        let torn = pack.tracked_inputs().unwrap();
        assert!(!torn.unchanged_on_disk());
        assert_eq!(torn.fingerprint(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zip_archive_edit_invalidates_tracked_inputs() {
        let dir = temp_dir("track-zip");
        let zip_path = dir.join("pack.zip");
        fs::write(&zip_path, zip(&[("shaders/final.fsh", MIN_FSH)])).unwrap();
        let pack = Pack::open(&zip_path).unwrap().track_reads();
        let inputs = pack.tracked_inputs().unwrap();
        assert!(inputs.unchanged_on_disk());
        let before = inputs.fingerprint().unwrap();
        fs::write(
            &zip_path,
            zip(&[
                ("shaders/final.fsh", "// edited zip\n"),
                ("shaders/extra.glsl", "// extra\n"),
            ]),
        )
        .unwrap();
        assert!(!inputs.unchanged_on_disk());
        let reloaded = Pack::open(&zip_path).unwrap().track_reads();
        assert_ne!(
            reloaded.tracked_inputs().unwrap().fingerprint(),
            Some(before)
        );

        let mem = Pack::from_zip_bytes("mem.zip", zip(&[("shaders/final.fsh", "")]))
            .unwrap()
            .track_reads();
        let mem_inputs = mem.tracked_inputs().unwrap();
        assert!(!mem_inputs.unchanged_on_disk());
        assert_eq!(mem_inputs.fingerprint(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn load_post_cancellable_returns_none_and_restores_cancel_and_tracks_reads() {
        let dir = temp_dir("track-cancel-post");
        write_files(
            &dir,
            &[
                ("shaders/final.vsh", MIN_VSH),
                ("shaders/final.fsh", MIN_FSH),
            ],
        );
        let mut pack = Pack::open(&dir).unwrap().track_reads();
        let props = crate::Properties::default();
        let macros = crate::Macros::standard();
        let post = crate::load_post_cancellable(
            &mut pack,
            "",
            &props,
            &macros,
            &Default::default(),
            Arc::new(AtomicBool::new(true)),
        );
        assert!(post.is_none());
        assert!(!pack.cancelled());
        assert!(pack.tracked_inputs().unwrap().read_files().is_empty());

        let post = crate::load_post_cancellable(
            &mut pack,
            "",
            &props,
            &macros,
            &Default::default(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(post.is_some());
        assert!(
            pack.tracked_inputs()
                .unwrap()
                .read_files()
                .contains(&"final.fsh")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn open_failure_ignores_unread_root_files_and_tracks_shaders_or_archive() {
        let dir = temp_dir("open-failure-dir");
        write_files(&dir, &[("README.md", "before\n")]);
        let inputs = super::PackInputs::open_failure(&dir).unwrap();
        assert!(inputs.unchanged_on_disk());
        assert!(inputs.fingerprint().is_some());
        write_files(&dir, &[("README.md", "edited longer readme\n")]);
        assert!(inputs.unchanged_on_disk());
        fs::create_dir_all(dir.join("shaders")).unwrap();
        assert!(!inputs.unchanged_on_disk());
        fs::remove_dir_all(&dir).unwrap();
        assert!(!inputs.unchanged_on_disk());
        assert!(super::PackInputs::open_failure(&dir).is_none());

        let file_dir = temp_dir("open-failure-file");
        let bad_zip = file_dir.join("broken.zip");
        fs::write(&bad_zip, b"not a zip").unwrap();
        let file_inputs = super::PackInputs::open_failure(&bad_zip).unwrap();
        assert!(file_inputs.unchanged_on_disk());
        fs::write(&bad_zip, b"different broken zip bytes").unwrap();
        assert!(!file_inputs.unchanged_on_disk());
        fs::remove_dir_all(&file_dir).unwrap();
    }
}
