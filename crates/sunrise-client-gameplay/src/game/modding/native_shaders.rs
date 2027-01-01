//! The pick in `shaderpacks/` as the game tracks it (`game/interface/shader_packs.rs`), and what
//! became of each pack the loader was given. Sunrise no longer runs its own WGSL packs (a folder
//! with `sunrise-shaders.toml`, or a `.sshader`); Starling still does (native_shaders/starling.rs).

use std::{
    collections::BTreeMap,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::SystemTime,
};

use sunrise_client_render::graphics::IrisCompat;
// Starling: Sunrise's own WGSL packs still run (native_shaders/starling.rs).
#[path = "native_shaders/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub(in crate::game) use self::starling::*;
use sunrise_shaders::Tonemap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum SidecarStamp {
    Missing,
    Present {
        len: u64,
        modified: Option<SystemTime>,
    },
}

impl SidecarStamp {
    pub(in crate::game) fn of_disk(path: &Path) -> Self {
        match std::fs::metadata(path).ok().filter(|m| m.is_file()) {
            None => Self::Missing,
            Some(meta) => Self::Present {
                len: meta.len(),
                modified: meta.modified().ok(),
            },
        }
    }

    pub(in crate::game) fn matches_disk(self, path: &Path) -> bool {
        Self::of_disk(path) == self
    }
}

const fn hash_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        h = (h ^ (bytes[i] as u64)).wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    h
}

const EMPTY_CHOSEN_HASH: u64 = hash_bytes(0xcbf2_9ce4_8422_2325, &0u64.to_le_bytes());

pub(in crate::game) fn hash_chosen(chosen: &BTreeMap<String, String>) -> u64 {
    let mut h = hash_bytes(0xcbf2_9ce4_8422_2325, &(chosen.len() as u64).to_le_bytes());
    for (k, v) in chosen {
        h = hash_bytes(h, &(k.len() as u64).to_le_bytes());
        h = hash_bytes(h, k.as_bytes());
        h = hash_bytes(h, &(v.len() as u64).to_le_bytes());
        h = hash_bytes(h, v.as_bytes());
    }
    h
}

fn hash_unreadable_sidecar(stamp: &SidecarStamp) -> u64 {
    let mut h = hash_bytes(0xcbf2_9ce4_8422_2325, b"unreadable:");
    match stamp {
        SidecarStamp::Missing => hash_bytes(h, &[0]),
        SidecarStamp::Present { len, modified } => {
            h = hash_bytes(h, &[1]);
            h = hash_bytes(h, &len.to_le_bytes());
            if let Some(time) = modified {
                let (sign, d) = match time.duration_since(std::time::UNIX_EPOCH) {
                    Ok(d) => (1u8, d),
                    Err(e) => (2u8, e.duration()),
                };
                h = hash_bytes(h, &[sign]);
                h = hash_bytes(h, &d.as_secs().to_le_bytes());
                h = hash_bytes(h, &d.subsec_nanos().to_le_bytes());
            }
            h
        }
    }
}

pub(in crate::game) fn read_chosen_sidecar(
    path: &Path,
) -> Option<(BTreeMap<String, String>, SidecarStamp, u64)> {
    let before = SidecarStamp::of_disk(path);
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let after = SidecarStamp::of_disk(path);
            if before != after {
                return None;
            }
            let chosen = sunrise_shaders::parse_chosen(&text);
            let hash = hash_chosen(&chosen);
            Some((chosen, after, hash))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let after = SidecarStamp::of_disk(path);
            if before != after || after != SidecarStamp::Missing {
                return None;
            }
            Some((BTreeMap::new(), SidecarStamp::Missing, EMPTY_CHOSEN_HASH))
        }
        Err(_) => {
            let after = SidecarStamp::of_disk(path);
            if before != after {
                return None;
            }
            Some((BTreeMap::new(), after, hash_unreadable_sidecar(&after)))
        }
    }
}

/// How a previously refused pack is re-checked off-frame before retrying it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::game) enum RefusedCheck {
    Inputs(sunrise_shaders::PackInputs),
    OpenMissing,
    Hash(Option<u64>),
}

impl RefusedCheck {
    pub(in crate::game) fn matches_disk(&self, path: &Path) -> bool {
        match self {
            Self::Inputs(inputs) => inputs.unchanged_on_disk(),
            Self::OpenMissing => sunrise_shaders::PackInputs::open_failure(path).is_none(),
            Self::Hash(saved) => fingerprint(path) == *saved,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::game) struct PackValidation {
    pub path: PathBuf,
    pub check: RefusedCheck,
    pub chosen_path: PathBuf,
    pub chosen_stamp: SidecarStamp,
}

impl PackValidation {
    pub(in crate::game) fn from_inputs(
        path: PathBuf,
        inputs: Option<sunrise_shaders::PackInputs>,
        chosen_path: PathBuf,
        chosen_stamp: SidecarStamp,
    ) -> Self {
        let check = match inputs {
            Some(inputs) => RefusedCheck::Inputs(inputs),
            None => RefusedCheck::Hash(None),
        };
        Self {
            path,
            check,
            chosen_path,
            chosen_stamp,
        }
    }

    pub(in crate::game) fn for_open_failure(
        path: &Path,
        chosen_path: PathBuf,
        chosen_stamp: SidecarStamp,
    ) -> Self {
        let check = match sunrise_shaders::PackInputs::open_failure(path) {
            Some(inputs) => RefusedCheck::Inputs(inputs),
            None => RefusedCheck::OpenMissing,
        };
        Self {
            path: path.to_path_buf(),
            check,
            chosen_path,
            chosen_stamp,
        }
    }

    pub(in crate::game) fn unchanged_on_disk(&self) -> bool {
        self.check.matches_disk(&self.path) && self.chosen_stamp.matches_disk(&self.chosen_path)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) struct RefusalSignature {
    pub iris_compat: IrisCompat,
    pub dimension_id: &'static str,
    pub legacy_dimension: i32,
    pub served_hdr: Option<Tonemap>,
    /// The chosen options' hash; Starling: with the profile's.
    pub chosen_hash: u64,
    pub mod_programs: Vec<String>,
    pub renderer_layout: (bool, u32, Option<Tonemap>),
    pub base_macros: sunrise_shaders::Macros,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) struct RefusalEntry {
    pub check: RefusedCheck,
    pub chosen_path: PathBuf,
    pub chosen_stamp: SidecarStamp,
    pub signature: Option<RefusalSignature>,
}

impl RefusalEntry {
    pub(in crate::game) fn matches(
        &self,
        path: &Path,
        chosen_path: &Path,
        chosen_stamp: SidecarStamp,
        signature: &RefusalSignature,
    ) -> bool {
        let Some(saved) = &self.signature else {
            return false;
        };
        saved == signature
            && self.chosen_path == chosen_path
            && self.chosen_stamp == chosen_stamp
            && self.chosen_stamp.matches_disk(chosen_path)
            && self.check.matches_disk(path)
    }

    pub(in crate::game) fn to_validation(
        &self,
        path: PathBuf,
        chosen_path: PathBuf,
        chosen_stamp: SidecarStamp,
    ) -> PackValidation {
        let (chosen_path, chosen_stamp) = if self.signature.is_some() {
            (self.chosen_path.clone(), self.chosen_stamp)
        } else {
            (chosen_path, chosen_stamp)
        };
        PackValidation {
            path,
            check: self.check.clone(),
            chosen_path,
            chosen_stamp,
        }
    }
}

struct StoredOutcome {
    entry: RefusalEntry,
    mode: IrisCompat,
    accepted: bool,
}

thread_local! {
    // Loader outcomes survive renderer replacement; rejected files must not cause a rebuild loop.
    static OUTCOMES: std::cell::RefCell<sunrise_core::fast_hash::FxHashMap<PathBuf, StoredOutcome>> = // LOOKUP
        std::cell::RefCell::default();
    // The device (`Renderer::device_id`) of the renderer installed last; `None` before one was.
    static DEVICE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// A renderer on the device `device` (`Renderer::device_id`) is installed (`ClientGame::set_renderer`).
pub(in crate::game) fn follow_device(device: u64) {
    if DEVICE.replace(Some(device)) != Some(device) {
        OUTCOMES.with_borrow_mut(|packs| packs.retain(|_, stored| stored.accepted));
    }
}

/// Whether the loader accepted the pack at `path` with the Iris compatibility switch `mode`.
pub(in crate::game) fn outcome(path: &Path, mode: IrisCompat) -> Option<bool> {
    OUTCOMES.with_borrow(|packs| {
        let stored = packs.get(path)?;
        (stored.mode == mode).then_some(stored.accepted)
    })
}

pub(in crate::game) fn remember(path: &Path, stamp: Option<u64>, mode: IrisCompat, accepted: bool) {
    let entry = RefusalEntry {
        check: RefusedCheck::Hash(stamp),
        chosen_path: PathBuf::new(),
        chosen_stamp: SidecarStamp::Missing,
        signature: None,
    };
    OUTCOMES.with_borrow_mut(|packs| {
        packs.insert(
            path.to_owned(),
            StoredOutcome {
                entry,
                mode,
                accepted,
            },
        )
    });
}

/// Records an outcome keyed by exact disk inputs, sidecar stamp, and build signature (zero frame I/O).
pub(in crate::game) fn remember_outcome(
    path: &Path,
    validation: PackValidation,
    signature: Option<RefusalSignature>,
    mode: IrisCompat,
    accepted: bool,
) {
    let entry = RefusalEntry {
        check: validation.check,
        chosen_path: validation.chosen_path,
        chosen_stamp: validation.chosen_stamp,
        signature,
    };
    OUTCOMES.with_borrow_mut(|packs| {
        packs.insert(
            path.to_owned(),
            StoredOutcome {
                entry,
                mode,
                accepted,
            },
        )
    });
}

/// Returns the saved refusal entry for `path` and `mode` without touching disk.
pub(in crate::game) fn refused_entry(path: &Path, mode: IrisCompat) -> Option<RefusalEntry> {
    OUTCOMES.with_borrow(|packs| {
        let stored = packs.get(path)?;
        (!stored.accepted && stored.mode == mode).then(|| stored.entry.clone())
    })
}

/// Whether the loader refused the pack at `path` as it is now (`stamp`), with the switch `mode`.
pub(in crate::game) fn refused(path: &Path, stamp: Option<u64>, mode: IrisCompat) -> bool {
    OUTCOMES.with_borrow(|packs| match packs.get(path) {
        Some(StoredOutcome {
            entry: RefusalEntry { check, .. },
            mode: was,
            accepted: false,
        }) if *was == mode => match check {
            RefusedCheck::Hash(saved) => *saved == stamp,
            RefusedCheck::Inputs(inputs) => inputs.fingerprint() == stamp,
            RefusedCheck::OpenMissing => stamp.is_none(),
        },
        _ => false,
    })
}

#[derive(Default)]
pub(in crate::game) struct NativeShaders {
    /// The path of the picked pack (`game/interface/shader_packs.rs`); empty: none.
    pub picked: String,
    /// The path of the pack currently drawn by the renderer; empty when no pack is running.
    pub running: String,
    /// Unified off-frame shader pack loader and worker state.
    pub translation: super::shader_pack_load::ShaderPackLoader,
    /// Set once a renderer has been installed so device recovery never scans disk on redraw.
    pub has_had_renderer: bool,
    /// The pick of a pack in the removed WGSL format that already got its note in the chat.
    // Starling: WGSL packs still play here, so no pick gets that note.
    #[allow(dead_code)]
    pub noted: String,
    /// The pick's `sunrise.hdr` request as last read (`ClientGame::picked_pack_shape`).
    pub pick_hdr: std::cell::RefCell<super::shader_packs::PickHdr>,
    /// The Iris compatibility switch the pack in the renderer was loaded with, and identity answer.
    pub identity_build: Option<(IrisCompat, bool)>,
    /// The pick's identity answer as last read.
    pub identity_seen: Option<bool>,
    /// Whether the pack list requested another identity check.
    pub identity_recheck: bool,
    /// Starling: where the pick of one of Sunrise's own packs was found (native_shaders/starling.rs).
    pub(in crate::game) look: starling::Look,
}

/// `SUNRISE_HDR_FRAME=float`: the frame is float where the renderer is made with no pack picked,
/// one refused, or one asking for Sunrise's HDR, as HDR without a pack is
/// (`PickedPack::hdr_float`).
pub(in crate::game) fn linear_frame_switch() -> bool {
    sunrise_client_render::options_ui::extras_env("SUNRISE_HDR_FRAME").is_some_and(|v| v == "float")
}

/// A hash of the names, sizes and modification times of the pack's files (`None` when the pack
/// is unreadable).
pub(in crate::game) fn fingerprint(path: &Path) -> Option<u64> {
    fn walk(path: &Path, hasher: &mut std::hash::DefaultHasher) -> Option<()> {
        let meta = std::fs::metadata(path).ok()?;
        path.hash(hasher);
        if meta.is_dir() {
            let mut entries: Vec<_> = std::fs::read_dir(path)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .collect();
            entries.sort();
            for entry in entries {
                walk(&entry, hasher)?;
            }
        } else {
            meta.len().hash(hasher);
            meta.modified().ok()?.hash(hasher);
        }
        Some(())
    }
    let mut hasher = std::hash::DefaultHasher::new();
    walk(path, &mut hasher)?;
    // Starling: the player's option values of one of Sunrise's own packs.
    starling::hash_values(path, &mut hasher);
    Some(hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::{IrisCompat, fingerprint, follow_device, outcome, refused, remember};

    /// `SUNRISE_HDR_FRAME` and `SUNRISE_SHADER_PACK` are read only with `sunrise-extras` (in a child process).
    #[test]
    #[ignore = "daily"]
    fn the_frame_and_pack_switches_are_read_only_with_extras() {
        const CHILD: &str = "SUNRISE_TEST_FRAME_AND_PACK_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let name = concat!(
                module_path!(),
                "::the_frame_and_pack_switches_are_read_only_with_extras"
            );
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    name.split_once("::").unwrap().1,
                    "--test-threads",
                    "1",
                ])
                .env(CHILD, "1")
                .env("SUNRISE_HDR_FRAME", "float")
                .env("SUNRISE_SHADER_PACK", "pack.zip")
                .status()
                .unwrap();
            assert!(status.success(), "the child with both switches set failed");
            return;
        }
        let on = sunrise_client::options_ui::sunrise_extras();
        assert_eq!(super::linear_frame_switch(), on);
        let pack = crate::game::client_side::shader_packs::dev_pack();
        assert_eq!(pack, on.then_some("pack.zip"));
    }
    const ON: IrisCompat = IrisCompat::On;

    #[test]
    fn outcomes_and_refusals_survive_renderer_resets() {
        let root = std::env::temp_dir().join(format!("sunrise-acceptance-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("post.fsh");
        std::fs::write(&file, "first files").unwrap();
        let stamp = fingerprint(&root);
        assert_eq!(outcome(&root, ON), None);
        remember(&root, stamp, ON, true);
        assert_eq!(outcome(&root, ON), Some(true));
        // Policy, SDK and GPU refusals all reach this same outcome before any resource reload.
        remember(&root, stamp, ON, false);
        assert_eq!(outcome(&root, ON), Some(false));
        assert!(refused(&root, fingerprint(&root), ON));
        // The same files with another Iris compatibility switch are tried again.
        assert_eq!(outcome(&root, IrisCompat::Off), None);
        assert!(!refused(&root, fingerprint(&root), IrisCompat::Off));
        assert!(!refused(&root, fingerprint(&root), IrisCompat::Auto));
        std::fs::write(&file, "repaired files with a different size").unwrap();
        assert!(!refused(&root, fingerprint(&root), ON));
        remember(&root, fingerprint(&root), ON, true);
        assert_eq!(outcome(&root, ON), Some(true));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A refusal is forgotten when a renderer on another device is installed, whatever that
    /// device answers, and kept when a renderer is made again on the same device; an acceptance
    /// is kept either way.
    #[test]
    fn a_refusal_is_tried_again_on_another_device() {
        let root = std::env::temp_dir().join(format!("sunrise-device-{}", std::process::id()));
        let (refused_pack, accepted_pack) = (root.join("refused"), root.join("accepted"));
        for pack in [&refused_pack, &accepted_pack] {
            std::fs::create_dir_all(pack).unwrap();
            std::fs::write(pack.join("post.fsh"), "files").unwrap();
        }
        follow_device(7);
        remember(&refused_pack, fingerprint(&refused_pack), ON, false);
        remember(&accepted_pack, fingerprint(&accepted_pack), ON, true);
        // A renderer made again on the same device: nothing to try again.
        follow_device(7);
        assert!(refused(&refused_pack, fingerprint(&refused_pack), ON));
        // Another device: the refusal is tried again, the acceptance stays.
        follow_device(8);
        assert!(!refused(&refused_pack, fingerprint(&refused_pack), ON));
        assert_eq!(outcome(&refused_pack, ON), None);
        assert_eq!(outcome(&accepted_pack, ON), Some(true));
        // Refused on that device too: kept while it stays.
        remember(&refused_pack, fingerprint(&refused_pack), ON, false);
        follow_device(8);
        assert!(refused(&refused_pack, fingerprint(&refused_pack), ON));
        // Back to the first device's number: still another device than the last.
        follow_device(7);
        assert!(!refused(&refused_pack, fingerprint(&refused_pack), ON));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refused_inputs_ignore_unread_files_and_invalidate_on_read_or_signature_changes() {
        let root = tempfile::tempdir().unwrap();
        let pack_dir = root.path().join("scoped");
        let shaders = pack_dir.join("shaders");
        let chosen_path = root.path().join("scoped.txt");
        std::fs::create_dir_all(&shaders).unwrap();
        std::fs::write(pack_dir.join("README.md"), "before").unwrap();
        std::fs::write(shaders.join("README.md"), "before").unwrap();
        std::fs::write(shaders.join("final.fsh"), "void main() {}\n").unwrap();
        let pack = sunrise_shaders::Pack::open(&pack_dir)
            .unwrap()
            .track_reads();
        assert!(pack.read_text("final.fsh").is_some());
        let (_, stamp, chosen_hash) = super::read_chosen_sidecar(&chosen_path).unwrap();
        let validation = super::PackValidation::from_inputs(
            pack_dir.clone(),
            pack.tracked_inputs(),
            chosen_path.clone(),
            stamp,
        );
        let sig = super::RefusalSignature {
            iris_compat: ON,
            dimension_id: "minecraft:overworld",
            legacy_dimension: 0,
            served_hdr: None,
            chosen_hash,
            mod_programs: Vec::new(),
            renderer_layout: (false, 0, None),
            base_macros: sunrise_shaders::Macros::standard(),
        };
        super::remember_outcome(&pack_dir, validation, Some(sig.clone()), ON, false);
        let entry = super::refused_entry(&pack_dir, ON).expect("saved refusal");
        assert!(entry.matches(&pack_dir, &chosen_path, stamp, &sig));
        assert_eq!(super::refused_entry(&pack_dir, IrisCompat::Off), None);
        let mut nether_sig = sig.clone();
        nether_sig.dimension_id = "minecraft:the_nether";
        nether_sig.legacy_dimension = -1;
        assert!(!entry.matches(&pack_dir, &chosen_path, stamp, &nether_sig));
        std::fs::write(pack_dir.join("README.md"), "edited unread root readme").unwrap();
        std::fs::write(shaders.join("README.md"), "edited unread shaders readme").unwrap();
        assert!(entry.matches(&pack_dir, &chosen_path, stamp, &sig));
        std::fs::write(&chosen_path, "TEST_AO=false\n").unwrap();
        let (_, next_stamp, next_hash) = super::read_chosen_sidecar(&chosen_path).unwrap();
        let mut next_sig = sig.clone();
        next_sig.chosen_hash = next_hash;
        assert!(!entry.matches(&pack_dir, &chosen_path, next_stamp, &next_sig));
        std::fs::remove_file(&chosen_path).unwrap();
        assert!(entry.matches(&pack_dir, &chosen_path, stamp, &sig));
        std::fs::write(
            shaders.join("final.fsh"),
            "void main() { float x = 1.0; }\n",
        )
        .unwrap();
        assert!(!entry.matches(&pack_dir, &chosen_path, stamp, &sig));
    }

    #[test]
    fn refusal_entry_invalidates_on_renderer_inputs_and_never_reuses_unknown_signature() {
        let root = tempfile::tempdir().unwrap();
        let pack_dir = root.path().join("renderer-sig");
        let shaders = pack_dir.join("shaders");
        let chosen_path = root.path().join("renderer-sig.txt");
        std::fs::create_dir_all(&shaders).unwrap();
        std::fs::write(shaders.join("final.fsh"), "void main() {}\n").unwrap();
        let pack = sunrise_shaders::Pack::open(&pack_dir)
            .unwrap()
            .track_reads();
        assert!(pack.read_text("final.fsh").is_some());
        let (_, stamp, chosen_hash) = super::read_chosen_sidecar(&chosen_path).unwrap();
        let mut base_macros = sunrise_shaders::Macros::standard();
        base_macros.define_renderer(0);
        let sig = super::RefusalSignature {
            iris_compat: ON,
            dimension_id: "minecraft:overworld",
            legacy_dimension: 0,
            served_hdr: None,
            chosen_hash,
            mod_programs: Vec::new(),
            renderer_layout: (false, 0, None),
            base_macros,
        };
        let validation = super::PackValidation::from_inputs(
            pack_dir.clone(),
            pack.tracked_inputs(),
            chosen_path.clone(),
            stamp,
        );
        let entry = super::RefusalEntry {
            check: validation.check.clone(),
            chosen_path: chosen_path.clone(),
            chosen_stamp: stamp,
            signature: Some(sig.clone()),
        };
        assert!(entry.matches(&pack_dir, &chosen_path, stamp, &sig));
        let mut mip_sig = sig.clone();
        mip_sig.base_macros.define_renderer(4);
        assert!(!entry.matches(&pack_dir, &chosen_path, stamp, &mip_sig));
        let mut layout_sig = sig.clone();
        layout_sig.renderer_layout = (true, 0, None);
        assert!(!entry.matches(&pack_dir, &chosen_path, stamp, &layout_sig));
        let unknown = super::RefusalEntry {
            check: validation.check,
            chosen_path: chosen_path.clone(),
            chosen_stamp: stamp,
            signature: None,
        };
        assert!(!unknown.matches(&pack_dir, &chosen_path, stamp, &sig));
    }

    #[test]
    fn stable_non_utf8_sidecar_falls_back_and_invalidates_when_repaired() {
        let root = tempfile::tempdir().unwrap();
        let chosen_path = root.path().join("broken.txt");
        std::fs::write(&chosen_path, [0xff, 0xfe, 0xfd]).unwrap();
        let (chosen, stamp, hash) =
            super::read_chosen_sidecar(&chosen_path).expect("stable malformed sidecar falls back");
        assert!(chosen.is_empty());
        assert!(matches!(stamp, super::SidecarStamp::Present { len: 3, .. }));
        assert_ne!(hash, super::EMPTY_CHOSEN_HASH);
        assert!(stamp.matches_disk(&chosen_path));
        std::fs::write(&chosen_path, "TEST_AO=false\n").unwrap();
        assert!(!stamp.matches_disk(&chosen_path));
        let (repaired, next_stamp, next_hash) =
            super::read_chosen_sidecar(&chosen_path).expect("repaired sidecar parses");
        assert_eq!(repaired.get("TEST_AO").map(String::as_str), Some("false"));
        assert_ne!(next_stamp, stamp);
        assert_ne!(next_hash, hash);
    }
}
