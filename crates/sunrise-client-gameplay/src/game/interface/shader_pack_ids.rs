//! Off-frame shader pack load worker pipeline, message types, test gate, and ID resolution.

use super::super::native_shaders::{
    PackValidation, RefusalEntry, RefusalSignature, SidecarStamp, read_chosen_sidecar,
};
use super::super::pack_layers::PackLayers;
use super::super::shader_packs::{
    IdFiles, NamedIds, PackIds, WorldTags, block_item_ids_with, hdr_request, pack_load_line,
    picked_values, read_id_files, terrain_state_ids_with,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use sunrise_client::gfx::pack_atlas::{TerrainBindings, TerrainDraws};
use sunrise_client_render::gfx::{PackGpuSnapshot, PreparedPackAtlases};
use sunrise_client_render::graphics::IrisCompat;
use sunrise_items::blocks::BlockFacts;
use sunrise_items::items::{EntityTypeTags, Items};
use sunrise_level::fast_hash::FxHashMap;
use sunrise_shaders::{
    BlockIds, BlockLayers, Macros, Pack, Properties, TagMembers, Tonemap, dimension_folder_named,
    load_post_cancellable,
};
use sunrise_world::fluid::{ModFluid, ModFluidType};
use sunrise_world::registry::BlockRegistry;

const WORKER_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct LoadRevisions {
    pub(super) options: u64,
    pub(super) pick: u64,
    pub(super) pack_files: u64,
    pub(super) mods: u64,
    pub(super) renderer_epoch: u64,
    pub(super) resource: u64,
    pub(super) world: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::game::client_side) struct LoadKey {
    pub(super) path: PathBuf,
    pub(super) selected: String,
    /// Starling: the profile picked with it (`Graphics::shader_choice`).
    pub(super) profile: String,
    pub(super) dimension_id: &'static str,
    pub(super) dimension: i32,
    pub(super) iris_compat: IrisCompat,
    pub(super) served_hdr: Option<Tonemap>,
    pub(super) linear_frame_switch: bool,
    pub(super) revisions: LoadRevisions,
    pub(super) renderer_layout: (bool, u32, Option<Tonemap>),
    pub(super) registry: usize,
    pub(super) biomes: usize,
    pub(super) fluids_revision: u64,
}

#[cfg(test)]
impl LoadKey {
    pub(super) fn test_compat(path: PathBuf, selected: &str, iris_compat: IrisCompat) -> Self {
        Self {
            path,
            selected: selected.to_owned(),
            profile: String::new(),
            dimension_id: "minecraft:overworld",
            dimension: 0,
            iris_compat,
            served_hdr: None,
            linear_frame_switch: false,
            revisions: LoadRevisions::default(),
            renderer_layout: (false, 0, None),
            registry: 0,
            biomes: 0,
            fluids_revision: 0,
        }
    }
}

pub(super) struct OwnedPackTags {
    pub(super) blocks: TagMembers,
    pub(super) items: TagMembers,
    pub(super) entities: Arc<TagMembers>,
}

pub(super) fn snapshot_pack_tags(
    remote: Option<&crate::game::client_side::remote_client::Remote>,
    sent: Option<&Arc<Items>>,
    items: &Items,
) -> (OwnedPackTags, WorldTags) {
    if let (Some(remote), Some(sent)) = (remote, sent) {
        let bound = WorldTags::Sent(sent.clone());
        let names = |registry: &str| -> TagMembers {
            let Some(ids) = remote.builtin.get(registry) else {
                return TagMembers::new();
            };
            let tags = remote.registries.tags.get(registry).into_iter().flatten();
            tags.map(|(tag, members)| {
                let members = members.iter().filter_map(|&id| ids.name(id));
                (tag.clone(), members.map(str::to_owned).collect())
            })
            .collect()
        };
        let tags = OwnedPackTags {
            blocks: names("minecraft:block"),
            items: names("minecraft:item"),
            entities: Arc::new(names(EntityTypeTags::REGISTRY)),
        };
        return (tags, bound);
    }
    let bound = WorldTags::tables(items);
    let tags = OwnedPackTags {
        blocks: items.block_tags.clone(),
        items: items.item_tags.clone(),
        entities: items.entity_type_tags.members().clone(),
    };
    (tags, bound)
}

pub(super) struct PackLoadRequest {
    pub(super) generation: u64,
    pub(super) key: LoadKey,
    pub(super) shader_packs_dir: PathBuf,
    pub(super) known_refused: Option<RefusalEntry>,
    pub(super) gpu: PackGpuSnapshot,
    pub(super) lava_layers: Vec<u16>,
    pub(super) biomes: Vec<String>,
    pub(super) registry: &'static BlockRegistry,
    pub(super) facts: Arc<BlockFacts>,
    pub(super) resources: sunrise_assets::resource_source::ResourceSource,
    pub(super) fluids: Vec<(ModFluid, &'static ModFluidType)>,
    pub(super) tags: OwnedPackTags,
}

pub(super) struct BuiltPackIds {
    pub(super) blocks: BlockIds,
    pub(super) layers: BlockLayers,
    pub(super) named: NamedIds,
    pub(super) item_rules: Option<BlockIds>,
    pub(super) entity_rules: Option<BlockIds>,
    pub(super) block_rules: Option<FxHashMap<String, Vec<usize>>>, // LOOKUP
    pub(super) terrain_states: Vec<i32>,
    pub(super) block_items: FxHashMap<String, i32>, // LOOKUP
    pub(super) missing_block: i32,
    pub(super) old_hand_light: bool,
    pub(super) vignette: bool,
    pub(super) old_lighting: bool,
    pub(super) separate_ao: bool,
    pub(super) ids_millis: u128,
}

impl BuiltPackIds {
    pub(super) fn into_pack_ids(self, name: &str, bound: WorldTags) -> PackIds {
        let names_tags =
            self.blocks.names_tags() || self.item_rules.is_some() || self.entity_rules.is_some();
        PackIds {
            named: self.named,
            blocks: self.blocks,
            item_rules: self.item_rules,
            entity_rules: self.entity_rules,
            tags: names_tags.then_some(bound),
            block_rules: self.block_rules,
            layers: PackLayers::new(name, self.layers),
            terrain_states: self.terrain_states,
            block_states: RefCell::default(),
            missing_block: self.missing_block,
            block_items: self.block_items,
            old_hand_light: self.old_hand_light,
            vignette: self.vignette,
            old_lighting: self.old_lighting,
            separate_ao: self.separate_ao,
        }
    }
}

pub(super) struct LoadedPack {
    pub(super) post: sunrise_shaders::Post,
    pub(super) folder: String,
    pub(super) identity_used: bool,
    pub(super) identity_reason: Option<String>,
    pub(super) frame_hdr: Option<(Option<Tonemap>, Vec<String>)>,
    pub(super) loaded_hdr: Option<(Option<Tonemap>, Vec<String>)>,
    pub(super) properties_log: Vec<String>,
    pub(super) resource_notes: Vec<String>,
    pub(super) lava_layers: Vec<u16>,
    pub(super) terrain_bindings: TerrainBindings,
    pub(super) terrain_draws: TerrainDraws,
    pub(super) ids: BuiltPackIds,
    pub(super) validation: PackValidation,
    pub(super) signature: RefusalSignature,
    /// Starling: what the pack says of its cost (`starling.light`).
    pub(super) light: Option<String>,
}

pub(super) enum PackLoadOutcome {
    Unsupported,
    RefusedCached {
        validation: Option<PackValidation>,
    },
    Cancelled,
    StaleFiles,
    OpenFailed {
        error: String,
        validation: PackValidation,
        signature: RefusalSignature,
    },
    Panicked {
        error: String,
        validation: Option<PackValidation>,
        signature: Option<RefusalSignature>,
    },
    Loaded(Box<LoadedPack>),
    Validated {
        unchanged: bool,
    },
}

pub(super) enum WorkerCommand {
    Load(Box<PackLoadRequest>),
    Validate {
        generation: u64,
        key: LoadKey,
        validation: PackValidation,
    },
}

pub(super) struct PackLoadReply {
    pub(super) generation: u64,
    pub(super) key: LoadKey,
    pub(super) outcome: PackLoadOutcome,
}

const _: fn() = || {
    fn assert_owned<T: Send + 'static>() {}
    assert_owned::<WorkerCommand>();
    assert_owned::<PackLoadRequest>();
    assert_owned::<PackLoadReply>();
};

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoadTestAction {
    Complete,
    Fail,
    Panic,
}

#[cfg(any(test, feature = "test-support"))]
pub(super) struct WorkerGate {
    pub(super) entered: std::sync::mpsc::Sender<()>,
    pub(super) release: std::sync::mpsc::Receiver<LoadTestAction>,
    pub(super) before_validate: bool,
}

#[cfg(any(test, feature = "test-support"))]
pub struct ShaderPackLoadGate {
    entered: std::sync::mpsc::Receiver<()>,
    release: Option<std::sync::mpsc::Sender<LoadTestAction>>,
}

#[cfg(any(test, feature = "test-support"))]
impl ShaderPackLoadGate {
    pub(super) fn pair(before_validate: bool) -> (WorkerGate, Self) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        (
            WorkerGate {
                entered: entered_tx,
                release: release_rx,
                before_validate,
            },
            Self {
                entered: entered_rx,
                release: Some(release_tx),
            },
        )
    }

    pub fn wait_entered(&self) {
        match self.entered.recv_timeout(WORKER_WAIT_TIMEOUT) {
            Ok(()) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                panic!("timed out waiting for shader pack worker to enter gate");
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                panic!("shader pack worker exited before entering gate");
            }
        }
    }

    pub fn release(mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(LoadTestAction::Complete);
        }
    }

    pub fn fail(mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(LoadTestAction::Fail);
        }
    }

    pub fn panic(mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(LoadTestAction::Panic);
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ShaderPackLoadGate {
    fn drop(&mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(LoadTestAction::Complete);
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
fn wait_gate(gate: &WorkerGate, cancel: &AtomicBool) -> Option<LoadTestAction> {
    let _ = gate.entered.send(());
    let deadline = Instant::now() + WORKER_WAIT_TIMEOUT;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for shader pack load gate release"
        );
        match gate.release.recv_timeout(Duration::from_millis(5)) {
            Ok(action) => return Some(action),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

pub(super) enum ValidatePurpose {
    BeforeInstall { signature: RefusalSignature },
    Refresh { was_installed: bool },
}

pub(super) enum LoadStage {
    Loading {
        request: Option<Box<PackLoadRequest>>,
        atlases: Option<PreparedPackAtlases>,
        bound: Option<WorldTags>,
    },
    Building {
        validation: PackValidation,
        signature: RefusalSignature,
    },
    Validating {
        validation: PackValidation,
        purpose: ValidatePurpose,
        pending: bool,
    },
    Installed {
        validation: PackValidation,
    },
    Finished {
        validation: Option<PackValidation>,
    },
}

pub(super) struct PackJob {
    pub(super) generation: u64,
    pub(super) key: LoadKey,
    pub(super) started: Instant,
    pub(super) last_validated: Instant,
    pub(super) stale_retries: u8,
    pub(super) stage: LoadStage,
}

struct DoneGuard(Arc<AtomicBool>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(super) struct PackLoadWorker {
    pub(super) generation: u64,
    pub(super) cancel: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    rx: std::sync::mpsc::Receiver<PackLoadReply>,
    thread: Option<std::thread::JoinHandle<()>>,
    ready: Option<Option<PackLoadReply>>,
}

impl Drop for PackLoadWorker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl PackLoadWorker {
    pub(super) fn spawn(
        command: WorkerCommand,
        #[cfg(any(test, feature = "test-support"))] gate: Option<WorkerGate>,
        #[cfg(any(test, feature = "test-support"))] fail_spawn: bool,
    ) -> std::io::Result<Self> {
        #[cfg(any(test, feature = "test-support"))]
        if fail_spawn {
            return Err(std::io::Error::other("forced pack load spawn failure"));
        }
        let generation = match &command {
            WorkerCommand::Load(req) => req.generation,
            WorkerCommand::Validate { generation, .. } => *generation,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let done = Arc::new(AtomicBool::new(false));
        let worker_done = done.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("shader-pack-load".into())
            // Starling: naga's GLSL front end recurses into a pack's longest expressions.
            .stack_size(sunrise_threads::GAME_THREAD_STACK_BYTES.max(16 << 20))
            .spawn(move || {
                // Guard drops after `tx` so `done` is only observed once the reply channel settles.
                let _done = DoneGuard(worker_done);
                let tx = tx;
                let reply = match command {
                    WorkerCommand::Load(request) => {
                        let generation = request.generation;
                        let key = request.key.clone();
                        let outcome = run_pack_load(
                            *request,
                            worker_cancel,
                            #[cfg(any(test, feature = "test-support"))]
                            gate,
                        );
                        PackLoadReply {
                            generation,
                            key,
                            outcome,
                        }
                    }
                    WorkerCommand::Validate {
                        generation,
                        key,
                        validation,
                    } => {
                        let outcome = if worker_cancel.load(Ordering::Relaxed) {
                            PackLoadOutcome::Cancelled
                        } else {
                            PackLoadOutcome::Validated {
                                unchanged: validation.unchanged_on_disk(),
                            }
                        };
                        PackLoadReply {
                            generation,
                            key,
                            outcome,
                        }
                    }
                };
                let _ = tx.send(reply);
            })?;
        Ok(Self {
            generation,
            cancel,
            done,
            rx,
            thread: Some(thread),
            ready: None,
        })
    }

    pub(super) fn is_finished(&self) -> bool {
        self.ready.is_some() || self.done.load(Ordering::Acquire)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn wait_ready(&mut self) {
        if self.ready.is_some() {
            return;
        }
        match self.rx.recv_timeout(WORKER_WAIT_TIMEOUT) {
            Ok(reply) => self.ready = Some(Some(reply)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => self.ready = Some(None),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                panic!("timed out waiting for shader pack worker reply");
            }
        }
    }

    pub(super) fn finish(mut self) -> Option<PackLoadReply> {
        let reply = if let Some(ready) = self.ready.take() {
            ready
        } else {
            match self.rx.recv_timeout(WORKER_WAIT_TIMEOUT) {
                Ok(reply) => Some(reply),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("timed out waiting for shader pack worker reply");
                }
            }
        };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        reply
    }
}

struct PanicPackGuard<'a> {
    pack: Pack,
    out: &'a std::sync::Mutex<Option<sunrise_shaders::PackInputs>>,
}

impl std::ops::Deref for PanicPackGuard<'_> {
    type Target = Pack;

    fn deref(&self) -> &Pack {
        &self.pack
    }
}

impl std::ops::DerefMut for PanicPackGuard<'_> {
    fn deref_mut(&mut self) -> &mut Pack {
        &mut self.pack
    }
}

impl Drop for PanicPackGuard<'_> {
    fn drop(&mut self) {
        if std::thread::panicking()
            && let Some(inputs) = self.pack.tracked_inputs()
            && let Ok(mut slot) = self.out.lock()
        {
            *slot = Some(inputs);
        }
    }
}

fn run_pack_load(
    req: PackLoadRequest,
    cancel: Arc<AtomicBool>,
    #[cfg(any(test, feature = "test-support"))] mut gate: Option<WorkerGate>,
) -> PackLoadOutcome {
    let _span = sunrise_level::spans::guard("shader_pack_load");
    let path = req.key.path.clone();
    let chosen_path = req
        .shader_packs_dir
        .join(sunrise_shaders::chosen_file(&req.key.selected));
    #[cfg(any(test, feature = "test-support"))]
    let mut force_panic = false;
    #[cfg(any(test, feature = "test-support"))]
    if let Some(entry_gate) = gate.take_if(|g| !g.before_validate) {
        match wait_gate(&entry_gate, &cancel) {
            Some(LoadTestAction::Complete) => {}
            Some(LoadTestAction::Fail) => {
                return PackLoadOutcome::Panicked {
                    error: "forced pack load failure".into(),
                    validation: None,
                    signature: None,
                };
            }
            Some(LoadTestAction::Panic) => force_panic = true,
            None => return PackLoadOutcome::Cancelled,
        }
    }
    let panic_chosen_path = chosen_path.clone();
    let observed_inputs = std::sync::Mutex::new(None::<sunrise_shaders::PackInputs>);
    sunrise_level::crash::contain(|| {
        #[cfg(any(test, feature = "test-support"))]
        assert!(!force_panic, "forced pack load panic");
        run_pack_load_steps(
            req,
            chosen_path,
            cancel,
            &observed_inputs,
            #[cfg(any(test, feature = "test-support"))]
            gate,
        )
    })
    .unwrap_or_else(|why| {
        let tracked = observed_inputs.into_inner().ok().flatten();
        let validation = tracked.map(|inputs| {
            let chosen_stamp = SidecarStamp::of_disk(&panic_chosen_path);
            PackValidation::from_inputs(path.clone(), Some(inputs), panic_chosen_path, chosen_stamp)
        });
        PackLoadOutcome::Panicked {
            error: format!("loading it panicked: {why}"),
            validation,
            signature: None,
        }
    })
}

fn run_pack_load_steps(
    req: PackLoadRequest,
    chosen_path: PathBuf,
    cancel: Arc<AtomicBool>,
    observed_inputs: &std::sync::Mutex<Option<sunrise_shaders::PackInputs>>,
    #[cfg(any(test, feature = "test-support"))] validate_gate: Option<WorkerGate>,
) -> PackLoadOutcome {
    if cancel.load(Ordering::Relaxed) {
        return PackLoadOutcome::Cancelled;
    }
    if req.key.path.join("sunrise-shaders.toml").is_file() {
        return PackLoadOutcome::Unsupported;
    }
    if cancel.load(Ordering::Relaxed) {
        return PackLoadOutcome::Cancelled;
    }
    // Read chosen options before refusal cache lookup so option edits invalidate cached refusals.
    let Some((chosen, chosen_stamp, chosen_hash)) = read_chosen_sidecar(&chosen_path) else {
        return PackLoadOutcome::StaleFiles;
    };
    // Starling: a pack refused under one profile is tried under another.
    let chosen_hash = if req.key.profile.is_empty() {
        chosen_hash
    } else {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        (chosen_hash, &req.key.profile).hash(&mut hasher);
        hasher.finish()
    };
    let mut mod_programs = req.gpu.mod_program_names();
    mod_programs.sort();
    let signature = RefusalSignature {
        iris_compat: req.key.iris_compat,
        dimension_id: req.key.dimension_id,
        legacy_dimension: req.key.dimension,
        served_hdr: req.key.served_hdr,
        chosen_hash,
        mod_programs,
        renderer_layout: req.key.renderer_layout,
        base_macros: req.gpu.base_macros().clone(),
    };
    if req.key.linear_frame_switch
        && let Some(entry) = req.known_refused.as_ref()
        && entry.matches(&req.key.path, &chosen_path, chosen_stamp, &signature)
    {
        return PackLoadOutcome::RefusedCached {
            validation: Some(entry.to_validation(req.key.path.clone(), chosen_path, chosen_stamp)),
        };
    }
    if cancel.load(Ordering::Relaxed) {
        return PackLoadOutcome::Cancelled;
    }
    let mut pack = match Pack::open(&req.key.path) {
        Ok(pack) => pack.track_reads(),
        Err(error) => {
            if cancel.load(Ordering::Relaxed) {
                return PackLoadOutcome::Cancelled;
            }
            return PackLoadOutcome::OpenFailed {
                error: error.to_string(),
                validation: PackValidation::for_open_failure(
                    &req.key.path,
                    chosen_path,
                    chosen_stamp,
                ),
                signature,
            };
        }
    };
    pack.set_cancel(cancel.clone());
    let mut pack = PanicPackGuard {
        pack: pack.with_chosen(chosen.clone()),
        out: observed_inputs,
    };
    if pack.cancelled() {
        return PackLoadOutcome::Cancelled;
    }
    let identity_reason: Option<String> = match req.key.iris_compat {
        IrisCompat::Off => None,
        IrisCompat::On => Some("turned on in Sunrise Settings".into()),
        IrisCompat::Auto => {
            let Some(asked) =
                sunrise_shaders::asks_for_identity_cancellable(&pack, &signature.mod_programs)
            else {
                return PackLoadOutcome::Cancelled;
            };
            asked.map(|at| format!("its programs test them ({at})"))
        }
    };
    let identity_used = identity_reason.is_some();
    if pack.cancelled() {
        return PackLoadOutcome::Cancelled;
    }
    // 5. Properties before GPU inputs (+ HDR request).
    let frame_hdr = if req.key.linear_frame_switch {
        let mut std_macros = Macros::standard();
        std_macros.set_identity(identity_used);
        let (std_props, _) = sunrise_shaders::read_properties(&pack, &mut std_macros);
        if pack.cancelled() {
            return PackLoadOutcome::Cancelled;
        }
        Some(hdr_request(&std_props))
    } else {
        None
    };
    let mut macros = req.gpu.base_macros().clone();
    macros.set_identity(identity_used);
    let (mut properties, mut properties_log) = sunrise_shaders::read_properties(&pack, &mut macros);
    // Starling: the profile's values (`picked_values`) under the player's.
    let values = picked_values(
        &properties,
        &sunrise_shaders::options(&pack),
        &req.key.selected,
        &req.key.profile,
        &chosen,
    );
    if !values.is_empty() {
        pack.set_values(values);
        // A profile can switch on what shaders.properties tests (`image.*`, `program.*.enabled`,
        // features): read it again with the values in, or the stage files and the properties
        // disagree about the options.
        macros = req.gpu.base_macros().clone();
        macros.set_identity(identity_used);
        (properties, properties_log) = sunrise_shaders::read_properties(&pack, &mut macros);
    }
    // Starling: a pack can say it is made to be cheap (`starling.light`).
    let light = properties.get("starling.light").map(str::to_owned);
    if pack.cancelled() {
        return PackLoadOutcome::Cancelled;
    }
    properties_log.extend(
        properties
            .notes
            .iter()
            .map(|n| format!("shaders.properties:{}: {}", n.line, n.message)),
    );
    let loaded_hdr = req
        .key
        .linear_frame_switch
        .then(|| hdr_request(&properties));
    // 6. Build GPU inputs on worker.
    let separate_ao = properties.separate_ao();
    let terrain_bindings = TerrainBindings::of(&properties);
    let (terrain_draws, inputs) = req.gpu.build_inputs(
        separate_ao,
        &req.lava_layers,
        terrain_bindings,
        req.key.served_hdr,
        &mut macros,
    );
    if pack.cancelled() {
        return PackLoadOutcome::Cancelled;
    }
    // 7. Translate dimension folder programs.
    let folder = dimension_folder_named(&pack, req.key.dimension_id, req.key.dimension);
    if pack.cancelled() {
        return PackLoadOutcome::Cancelled;
    }
    let Some(mut post) = load_post_cancellable(
        &mut pack,
        &folder,
        &properties,
        &macros,
        &inputs,
        cancel.clone(),
    ) else {
        return PackLoadOutcome::Cancelled;
    };
    // 8. Resolve resource textures and set biomes.
    let resources = &req.resources;
    let read_res =
        |namespace: &str, path: &str| resources.read(&format!("assets/{namespace}/{path}")).ok();
    let Some(resource_notes) =
        sunrise_shaders::resolve_resources_cancellable(&mut post.textures, &read_res, &cancel)
    else {
        return PackLoadOutcome::Cancelled;
    };
    let biome_refs: Vec<&str> = req.biomes.iter().map(String::as_str).collect();
    post.custom.set_biomes(&biome_refs);
    // 9. Read ID files and resolve state/item/entity IDs.
    let ids_ctx = PackIdsContext {
        registry: req.registry,
        facts: &req.facts,
        fluids: &req.fluids,
        tags: &req.tags,
    };
    let Some(built_ids) =
        build_pack_ids(&pack, &macros, &properties, separate_ao, &ids_ctx, &cancel)
    else {
        return PackLoadOutcome::Cancelled;
    };
    #[cfg(any(test, feature = "test-support"))]
    if let Some(gate) = validate_gate {
        match wait_gate(&gate, &cancel) {
            Some(LoadTestAction::Complete) => {}
            Some(LoadTestAction::Fail) => {
                let validation = pack.tracked_inputs().map(|inputs| {
                    PackValidation::from_inputs(
                        req.key.path.clone(),
                        Some(inputs),
                        chosen_path,
                        chosen_stamp,
                    )
                });
                return PackLoadOutcome::Panicked {
                    error: "forced pack load failure".into(),
                    validation,
                    signature: None,
                };
            }
            Some(LoadTestAction::Panic) => panic!("forced pack load panic"),
            None => return PackLoadOutcome::Cancelled,
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return PackLoadOutcome::Cancelled;
    }
    let validation = PackValidation::from_inputs(
        req.key.path.clone(),
        pack.tracked_inputs(),
        chosen_path,
        chosen_stamp,
    );
    if !validation.unchanged_on_disk() {
        return PackLoadOutcome::StaleFiles;
    }
    PackLoadOutcome::Loaded(Box::new(LoadedPack {
        post,
        folder,
        identity_used,
        identity_reason,
        frame_hdr,
        loaded_hdr,
        properties_log,
        resource_notes,
        lava_layers: req.lava_layers,
        terrain_bindings,
        terrain_draws,
        ids: built_ids,
        validation,
        signature,
        light,
    }))
}

pub(super) fn lava_layers_from_sprites(
    sprite_layers: &std::collections::BTreeMap<String, u32>, // LOOKUP
) -> Vec<u16> {
    ["lava_still", "lava_flow"]
        .iter()
        .filter_map(|f| {
            let name = format!("minecraft:block/{f}");
            sprite_layers.get(&name).map(|&l| l as u16)
        })
        .collect()
}

pub(super) fn finalize_loaded_hdr(
    pick_hdr: &mut super::super::shader_packs::PickHdr,
    served: Option<Tonemap>,
    loaded: &mut LoadedPack,
) {
    if let Some((loaded_hdr, notes)) = loaded.loaded_hdr.take() {
        loaded.properties_log.extend(pick_hdr.unreported(notes));
        if loaded_hdr != served {
            loaded.properties_log.push(format!(
                "shaders.properties asks for Sunrise's HDR as {loaded_hdr:?} with the \
                 renderer's macros, but it is served {served:?}: the served answer counts"
            ));
        }
    }
}

pub(super) fn log_loaded_pack(name: &str, loaded: &LoadedPack, table: &[i32]) {
    if let Some(why) = &loaded.identity_reason {
        log::info!(
            "shader pack {name}: runs with Iris compatibility (IS_IRIS, IRIS_VERSION {}): {why}",
            sunrise_shaders::IRIS_VERSION
        );
    }
    for line in &loaded.properties_log {
        log::warn!("shader pack {name}: {line}");
    }
    if !loaded.post.skipped.is_empty() {
        let fell: Vec<&str> = (loaded.post.skipped.iter())
            .map(|s| s.name.as_str())
            .collect();
        let uses = |p: &Option<sunrise_shaders::PostProgram>| {
            p.as_ref().map_or("none", |p| p.name.as_str()).to_owned()
        };
        log::warn!(
            "shader pack {name}: {} programs did not load ({}); terrain draws with {}, water with \
             {}, entities with {}, a composite pass that fell is skipped",
            fell.len(),
            fell.join(" "),
            uses(&loaded.post.terrain),
            uses(&loaded.post.water),
            uses(&loaded.post.entities),
        );
    }
    for note in &loaded.resource_notes {
        log::warn!("shader pack {name}: {note}");
    }
    for note in loaded
        .ids
        .blocks
        .notes
        .iter()
        .chain(&loaded.ids.layers.notes)
    {
        log::warn!("shader pack {name}: block.properties: {note}");
    }
    log::info!(
        "shader pack {name}: mc_Entity for {} of {} block states in {} ms",
        table.chunks(2).filter(|p| p[0] != -1).count(),
        table.len() / 2,
        loaded.ids.ids_millis,
    );
    log::info!(
        "shader pack {name}: folder `{}`, building its pipelines",
        loaded.folder
    );
}

pub(super) fn log_installed_pack(
    name: &str,
    programs: &[String],
    notes: &[String],
    started: Instant,
    running: Option<(i32, u64)>,
) {
    for note in notes {
        log::warn!("shader pack {name}: {note}");
    }
    log::info!(
        "{}",
        pack_load_line(name, programs, started.elapsed().as_millis(), running)
    );
}

struct PackIdsContext<'a> {
    registry: &'static BlockRegistry,
    facts: &'a BlockFacts,
    fluids: &'a [(ModFluid, &'static ModFluidType)],
    tags: &'a OwnedPackTags,
}

fn build_pack_ids(
    pack: &Pack,
    macros: &Macros,
    properties: &Properties,
    separate_ao: bool,
    ctx: &PackIdsContext<'_>,
    cancel: &AtomicBool,
) -> Option<BuiltPackIds> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let IdFiles {
        blocks,
        layers,
        mut named,
        item_rules,
        entity_rules,
    } = read_id_files(pack, macros);
    if pack.cancelled() || cancel.load(Ordering::Relaxed) {
        return None;
    }
    let started = Instant::now();
    let mod_fluid = |name: &str| {
        ctx.fluids
            .iter()
            .find(|(_, fluid)| fluid.block_id == name)
            .map(|(id, _)| *id)
    };
    let terrain_states =
        terrain_state_ids_with(ctx.registry, &blocks, &ctx.tags.blocks, mod_fluid, cancel)?;
    let block_items =
        block_item_ids_with(ctx.facts, ctx.registry, &blocks, &ctx.tags.blocks, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let block_rules = blocks.names_tags().then(|| {
        blocks
            .by_name(&ctx.tags.blocks)
            .into_iter() // ORDER-FREE: collected into FxHashMap keyed by block name
            .map(|(name, rules)| (name.to_owned(), rules))
            .collect()
    });
    if item_rules.names_tags() {
        named.items = item_rules.plain(&ctx.tags.items);
    }
    if entity_rules.names_tags() {
        named.entities = entity_rules.plain(&ctx.tags.entities);
    }
    let missing_block = if blocks.is_empty() { 0 } else { 65535 };
    Some(BuiltPackIds {
        blocks,
        layers,
        named,
        item_rules: item_rules.names_tags().then_some(item_rules),
        entity_rules: entity_rules.names_tags().then_some(entity_rules),
        block_rules,
        terrain_states,
        block_items,
        missing_block,
        old_hand_light: properties
            .get("oldHandLight")
            .is_none_or(|v| v.trim() != "false"), // java-string: pack .properties text (Iris format)
        vignette: properties
            .get("vignette")
            .is_none_or(|v| v.trim() != "false"), // java-string: pack .properties text (Iris format)
        old_lighting: properties
            .get("oldLighting")
            .is_some_and(|v| v.trim() == "true"), // java-string: pack .properties text (Iris format)
        separate_ao,
        ids_millis: started.elapsed().as_millis(),
    })
}

#[cfg(test)]
pub(in crate::game::client_side) fn test_capture_panic_inputs(
    dir: &std::path::Path,
) -> Option<sunrise_shaders::PackInputs> {
    let observed = std::sync::Mutex::new(None);
    let _ = sunrise_level::crash::contain(|| {
        let guard = PanicPackGuard {
            pack: Pack::open(dir).unwrap().track_reads(),
            out: &observed,
        };
        assert!(guard.read_text("final.fsh").is_some());
        panic!("simulated translation panic");
    });
    observed.into_inner().unwrap()
}
