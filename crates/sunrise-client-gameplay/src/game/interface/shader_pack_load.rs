//! Unified off-frame shader pack loader state machine and frame-thread handoff.

#[path = "shader_pack_ids.rs"]
mod ids;

#[cfg(any(test, feature = "test-support"))]
pub use ids::ShaderPackLoadGate;
#[cfg(test)]
pub(super) use ids::test_capture_panic_inputs;

use self::ids::{
    LoadKey, LoadRevisions, LoadStage, LoadedPack, PackJob, PackLoadOutcome, PackLoadRequest,
    PackLoadWorker, ValidatePurpose, WorkerCommand, finalize_loaded_hdr, lava_layers_from_sprites,
    log_installed_pack, log_loaded_pack, snapshot_pack_tags,
};
use super::Dim;
use super::native_shaders::{
    PackValidation, RefusalSignature, linear_frame_switch, refused_entry, remember_outcome,
};
use super::shader_packs::{WorldTags, active_pack, dev_pack, served_hdr};
#[cfg(any(test, feature = "test-support"))]
use super::shader_packs::{is_native_name, picked_pack};
use std::sync::{Arc, atomic::Ordering};
use std::time::{Duration, Instant};
use sunrise_client::graphics::{AUTO_PROFILE, light_shader_pack, note_light_shader_pack};
use sunrise_client_render::gfx::{PreparedPackAtlases, Renderer};
use sunrise_shaders::Tonemap;

const MAX_STALE_RETRIES: u8 = 2;
const REVALIDATE_INTERVAL: Duration = Duration::from_secs(1);

enum SpawnFailure {
    Abort(String, i32, bool, std::io::Error),
    Refresh(String, std::io::Error),
}

fn job_expects_worker(stage: &LoadStage) -> bool {
    matches!(
        stage,
        LoadStage::Loading { request: None, .. } | LoadStage::Validating { pending: false, .. }
    )
}

fn restore_settled(validation: PackValidation, was_installed: bool) -> LoadStage {
    if was_installed {
        LoadStage::Installed { validation }
    } else {
        LoadStage::Finished {
            validation: Some(validation),
        }
    }
}

#[derive(Default)]
pub(in crate::game) struct ShaderPackLoader {
    active: Option<PackJob>,
    worker: Option<PackLoadWorker>,
    generation: u64,
    revisions: LoadRevisions,
    last_pick_hdr_revision: u64,
    remesh: bool,
    needs_metadata_clear: bool,
    needs_revalidation: bool,
    /// Starling: the revisions the WGSL pack that runs was last looked at under.
    native_seen: Option<LoadRevisions>,
    #[cfg(any(test, feature = "test-support"))]
    next_gate: Option<ids::WorkerGate>,
    #[cfg(any(test, feature = "test-support"))]
    fail_next_spawn: bool,
}

impl ShaderPackLoader {
    fn invalidate(&mut self, r: Option<&mut Renderer>, bump: impl FnOnce(&mut LoadRevisions)) {
        bump(&mut self.revisions);
        self.needs_revalidation = false;
        self.cancel_pending(r);
    }
    pub(in crate::game) fn renderer_replaced(&mut self, r: Option<&mut Renderer>) {
        self.revisions.renderer_epoch = self.revisions.renderer_epoch.wrapping_add(1);
        self.cancel_all(r);
        self.needs_metadata_clear = true;
    }
    pub(in crate::game) fn resources_changed(&mut self, r: Option<&mut Renderer>) {
        self.invalidate(r, |v| v.resource = v.resource.wrapping_add(1));
    }
    pub(in crate::game) fn world_changed(&mut self, r: Option<&mut Renderer>) {
        self.invalidate(r, |v| v.world = v.world.wrapping_add(1));
    }
    pub(in crate::game) fn pick_changed(&mut self, r: Option<&mut Renderer>) {
        self.invalidate(r, |v| v.pick = v.pick.wrapping_add(1));
    }
    pub(in crate::game) fn mods_changed(&mut self, r: Option<&mut Renderer>) {
        self.invalidate(r, |v| v.mods = v.mods.wrapping_add(1));
    }
    pub(in crate::game) fn options_changed(&mut self, r: Option<&mut Renderer>) {
        self.invalidate(r, |v| v.options = v.options.wrapping_add(1));
    }

    pub(in crate::game) fn pack_files_changed(&mut self, renderer: Option<&mut Renderer>) {
        let can_revalidate = self.active.as_ref().is_some_and(|job| {
            matches!(
                job.stage,
                LoadStage::Installed { .. }
                    | LoadStage::Finished {
                        validation: Some(_)
                    }
                    | LoadStage::Validating {
                        purpose: ValidatePurpose::Refresh { .. },
                        ..
                    }
            )
        });
        if can_revalidate {
            self.needs_revalidation = true;
            return;
        }
        self.invalidate(renderer, |r| r.pack_files = r.pack_files.wrapping_add(1));
    }

    fn sync_pick_hdr_revision(&mut self, rev: u64, renderer: Option<&mut Renderer>) {
        if rev != self.last_pick_hdr_revision {
            self.last_pick_hdr_revision = rev;
            self.pack_files_changed(renderer);
        }
    }

    pub(in crate::game) fn is_loading(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|job| matches!(job.stage, LoadStage::Loading { .. }))
            || self.has_staged_metadata()
    }

    fn has_staged_metadata(&self) -> bool {
        self.active.as_ref().is_some_and(|job| {
            matches!(
                job.stage,
                LoadStage::Building { .. }
                    | LoadStage::Validating {
                        purpose: ValidatePurpose::BeforeInstall { .. },
                        ..
                    }
            )
        })
    }

    pub(super) fn take_needs_metadata_clear(&mut self) -> bool {
        std::mem::take(&mut self.needs_metadata_clear)
    }
    pub(super) fn matches_active_key(&self, key: &LoadKey) -> bool {
        self.active.as_ref().is_some_and(|job| &job.key == key)
    }
    pub(super) fn mark_remesh(&mut self) {
        self.remesh = true;
    }
    pub(super) fn take_remesh(&mut self) -> bool {
        std::mem::take(&mut self.remesh)
    }

    pub(super) fn cancel_all(&mut self, renderer: Option<&mut Renderer>) {
        if self.has_staged_metadata() {
            self.needs_metadata_clear = true;
        }
        self.active = None;
        self.needs_revalidation = false;
        self.cancel_work(renderer);
    }

    fn cancel_pending(&mut self, renderer: Option<&mut Renderer>) {
        if self.has_staged_metadata() {
            self.needs_metadata_clear = true;
        }
        if self.is_loading() {
            self.active = None;
        }
        self.cancel_work(renderer);
    }

    fn cancel_work(&mut self, renderer: Option<&mut Renderer>) {
        if let Some(worker) = &self.worker {
            worker.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(renderer) = renderer {
            let _ = renderer.cancel_shader_pack_build();
        }
    }

    fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    fn try_begin_validation(&mut self, build_ready: bool) -> bool {
        let Some(job) = self.active.as_mut() else {
            return false;
        };
        let due = self.needs_revalidation || job.last_validated.elapsed() >= REVALIDATE_INTERVAL;
        let empty = LoadStage::Finished { validation: None };
        let (validation, purpose, clear_reval) = match std::mem::replace(&mut job.stage, empty) {
            LoadStage::Building {
                validation,
                signature,
            } if build_ready => (
                validation,
                ValidatePurpose::BeforeInstall { signature },
                false,
            ),
            LoadStage::Installed { validation } if due => (
                validation,
                ValidatePurpose::Refresh {
                    was_installed: true,
                },
                true,
            ),
            LoadStage::Finished {
                validation: Some(validation),
            } if due => (
                validation,
                ValidatePurpose::Refresh {
                    was_installed: false,
                },
                true,
            ),
            other => {
                job.stage = other;
                return false;
            }
        };
        if clear_reval {
            self.needs_revalidation = false;
        }
        let next_gen = self.next_generation();
        let job = self.active.as_mut().expect("active job");
        job.generation = next_gen;
        job.stage = LoadStage::Validating {
            validation,
            purpose,
            pending: true,
        };
        true
    }

    fn take_ready_worker(&mut self) -> Option<(PackLoadWorker, PackJob)> {
        let ready = self.active.as_ref().is_some_and(|job| {
            job_expects_worker(&job.stage)
                && self
                    .worker
                    .as_ref()
                    .is_some_and(|w| w.generation == job.generation && w.is_finished())
        });
        ready.then(|| (self.worker.take().unwrap(), self.active.take().unwrap()))
    }

    fn spawn_queued(&mut self) -> Result<(), SpawnFailure> {
        if self.worker.is_some() {
            return Ok(());
        }
        let Some(job) = self.active.as_mut() else {
            return Ok(());
        };
        let command = match &mut job.stage {
            LoadStage::Loading { request, .. } => WorkerCommand::Load(match request.take() {
                Some(request) => request,
                None => return Ok(()),
            }),
            LoadStage::Validating {
                validation,
                pending,
                ..
            } if *pending => {
                *pending = false;
                WorkerCommand::Validate {
                    generation: job.generation,
                    key: job.key.clone(),
                    validation: validation.clone(),
                }
            }
            _ => return Ok(()),
        };
        #[cfg(any(test, feature = "test-support"))]
        let is_load = matches!(&command, WorkerCommand::Load(_));
        #[cfg(any(test, feature = "test-support"))]
        let gate = is_load.then(|| self.next_gate.take()).flatten();
        #[cfg(any(test, feature = "test-support"))]
        let fail_spawn = is_load && std::mem::take(&mut self.fail_next_spawn);
        match PackLoadWorker::spawn(
            command,
            #[cfg(any(test, feature = "test-support"))]
            gate,
            #[cfg(any(test, feature = "test-support"))]
            fail_spawn,
        ) {
            Ok(worker) => {
                self.worker = Some(worker);
                Ok(())
            }
            Err(error) => {
                let (name, dim) = (job.key.selected.clone(), job.key.dimension);
                let empty = LoadStage::Finished { validation: None };
                match std::mem::replace(&mut job.stage, empty) {
                    LoadStage::Loading { .. } => Err(SpawnFailure::Abort(name, dim, false, error)),
                    LoadStage::Validating {
                        purpose: ValidatePurpose::BeforeInstall { .. },
                        ..
                    } => Err(SpawnFailure::Abort(name, dim, true, error)),
                    LoadStage::Validating {
                        validation,
                        purpose: ValidatePurpose::Refresh { was_installed },
                        ..
                    } => {
                        job.last_validated = Instant::now();
                        job.stage = restore_settled(validation, was_installed);
                        Err(SpawnFailure::Refresh(name, error))
                    }
                    other => {
                        job.stage = other;
                        Ok(())
                    }
                }
            }
        }
    }

    fn discard_obsolete_worker(&mut self) {
        if self.worker.as_ref().is_some_and(|w| {
            w.is_finished()
                && self.active.as_ref().is_none_or(|job| {
                    job.generation != w.generation || !job_expects_worker(&job.stage)
                })
        }) {
            self.worker = None;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn block_next(&mut self, before_validate: bool) -> ShaderPackLoadGate {
        let (worker_gate, gate) = ShaderPackLoadGate::pair(before_validate);
        self.next_gate = Some(worker_gate);
        gate
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn fail_next_spawn(&mut self) {
        self.fail_next_spawn = true;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn wait_for_load(&mut self) {
        if let Some(worker) = self.worker.as_mut() {
            worker.wait_ready();
        }
        self.discard_obsolete_worker();
        if self.worker.is_none()
            && self.spawn_queued().is_ok()
            && let Some(worker) = self.worker.as_mut()
        {
            worker.wait_ready();
        }
    }

    #[cfg(test)]
    pub(super) fn test_key_for_compat(
        path: std::path::PathBuf,
        selected: &str,
        iris_compat: sunrise_client_render::graphics::IrisCompat,
    ) -> LoadKey {
        LoadKey::test_compat(path, selected, iris_compat)
    }
    #[cfg(test)]
    pub(super) fn test_seed_stage(
        &mut self,
        key: LoadKey,
        validation: PackValidation,
        building: bool,
    ) {
        let generation = self.next_generation();
        let stage = if building {
            LoadStage::Building {
                validation,
                signature: RefusalSignature {
                    iris_compat: key.iris_compat,
                    dimension_id: key.dimension_id,
                    legacy_dimension: key.dimension,
                    served_hdr: key.served_hdr,
                    chosen_hash: 0,
                    mod_programs: Vec::new(),
                    renderer_layout: key.renderer_layout,
                    base_macros: sunrise_shaders::Macros::standard(),
                },
            }
        } else {
            LoadStage::Installed { validation }
        };
        let now = Instant::now();
        self.active = Some(PackJob {
            generation,
            key,
            started: now,
            last_validated: now,
            stale_retries: 0,
            stage,
        });
    }
    #[cfg(test)]
    pub(super) fn test_needs_revalidation(&self) -> bool {
        self.needs_revalidation
    }
    #[cfg(test)]
    pub(super) fn test_cancel_pending_without_renderer(&mut self) {
        self.cancel_pending(None);
    }
}

impl crate::game::ClientGame<'_> {
    fn pack_loader(&mut self) -> &mut ShaderPackLoader {
        &mut self.client.native_shaders.translation
    }

    fn served_hdr_for(&self, selected: &str) -> Option<Tonemap> {
        let renderer = self.client.renderer.0.as_deref()?;
        if !linear_frame_switch() || selected.is_empty() {
            return None;
        }
        let request = self.client.native_shaders.pick_hdr.borrow().kept(selected);
        served_hdr(
            true,
            (&renderer.pack_hdr_pick, renderer.pack_hdr),
            (selected, request),
        )
    }

    fn current_shader_load_key(
        &self,
        lp: &crate::game::ClientTurn,
        selected: &str,
        renderer: &Renderer,
    ) -> LoadKey {
        let dim = lp.common.lv.dim();
        let dimension = match dim {
            Dim::Overworld | Dim::Extra(_) => 0,
            Dim::Nether => -1,
            Dim::End => 1,
        };
        LoadKey {
            path: Self::shader_packs_dir().join(selected),
            selected: selected.to_owned(),
            profile: (self.client.shader_choice.as_ref())
                .map(|c| c.1.clone())
                .unwrap_or_default(),
            dimension_id: dim.id(),
            dimension,
            iris_compat: self.client.settings.sunrise.iris_compat_of(selected),
            served_hdr: self.served_hdr_for(selected),
            linear_frame_switch: linear_frame_switch(),
            revisions: self.client.native_shaders.translation.revisions.clone(),
            renderer_layout: renderer.shader_pack_input_layout(),
            registry: std::ptr::from_ref(self.common.pack.assets.registry) as usize,
            biomes: Arc::as_ptr(world_biomes!(self.common)) as usize,
            fluids_revision: sunrise_world::fluid::mod_fluid_revision(),
        }
    }

    fn clear_stale_metadata_if_needed(&mut self, lp: &mut crate::game::ClientTurn) {
        let no_pack = self
            .client
            .renderer
            .0
            .as_deref()
            .is_none_or(|r| r.shader_pack_kind().is_none());
        if self.pack_loader().take_needs_metadata_clear() && no_pack {
            self.drop_published_shader_pack(lp);
        }
    }

    fn retry_stale_load(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mut job: PackJob,
        phase: &str,
    ) {
        if job.stale_retries < MAX_STALE_RETRIES {
            log::info!(
                "shader pack {}: files changed {phase}, retrying ({}/{MAX_STALE_RETRIES})",
                job.key.selected,
                job.stale_retries + 1
            );
            self.queue_shader_pack_load(job.key, job.stale_retries + 1);
            return;
        }
        log::warn!(
            "shader pack {}: files kept changing {phase}; stopping",
            job.key.selected
        );
        self.shader_pack_without_pack(lp, job.key.dimension);
        job.stage = LoadStage::Finished { validation: None };
        self.pack_loader().active = Some(job);
    }

    fn record_refusal_stage(
        job: &mut PackJob,
        validation: Option<PackValidation>,
        signature: Option<RefusalSignature>,
    ) {
        let stored = validation.clone().unwrap_or_else(|| {
            PackValidation::from_inputs(
                job.key.path.clone(),
                None,
                std::path::PathBuf::new(),
                super::native_shaders::SidecarStamp::Missing,
            )
        });
        remember_outcome(&job.key.path, stored, signature, job.key.iris_compat, false);
        job.stage = LoadStage::Finished { validation };
    }

    /// Starling: takes the pack and profile picked, once the options are closed (each load takes
    /// seconds on a phone), with the world's resolution and post passes for them.
    fn follow_shader_choice(&mut self) {
        let choice = self
            .client
            .settings
            .sunrise
            .shader_choice()
            .filter(|(name, _)| !active_pack(name, &self.client.settings.mods).is_empty());
        if choice == self.client.shader_choice || self.client.screen == super::Screen::Options {
            return;
        }
        self.client.shader_choice = choice;
        let scale = self.world_scale();
        let sunrise = &self.client.settings.sunrise;
        let (antialias, taa, upscale) = (sunrise.fxaa, sunrise.taa, sunrise.upscaling.ratio());
        let sharpness = sunrise.upscaling_sharpness as f32 / 100.0;
        if let Some(renderer) = &mut self.client.renderer.0 {
            renderer.set_world_post(scale, antialias, taa, upscale, sharpness);
        }
    }

    /// Starling: where `selected` is when it is one of Sunrise's own packs.
    fn native_pick(&mut self, selected: &str) -> Option<std::path::PathBuf> {
        if selected.is_empty() {
            return None;
        }
        self.client.native_shaders.native_path(
            &Self::shader_packs_dir(),
            selected,
            dev_pack().is_some(),
        )
    }

    /// Starling: runs one of Sunrise's own packs (native_shaders/starling.rs) in place of the
    /// loader's, which is let go of.
    fn advance_native_shader_pack(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        selected: &str,
        path: &std::path::Path,
    ) {
        let revisions = self.pack_loader().revisions.clone();
        let picked = path.to_string_lossy();
        let shaders = &mut self.client.native_shaders;
        if !shaders.look.runs || shaders.picked != picked {
            let renderer = self.client.renderer.0.as_deref_mut();
            shaders.translation.cancel_all(renderer);
            let _ = shaders.translation.take_needs_metadata_clear();
            self.drop_published_shader_pack(lp);
            let shaders = &mut self.client.native_shaders;
            shaders.select(&picked);
            shaders.look.runs = true;
        }
        let loader = self.pack_loader();
        loader.discard_obsolete_worker();
        // A new renderer has no pack; new resources number their sprites anew.
        if loader.native_seen.as_ref() != Some(&revisions) {
            loader.native_seen = Some(revisions);
            self.client.native_shaders.look.again();
        }
        if let Some(r) = &self.client.renderer.0 {
            r.reap_pack_builds();
        }
        let mode = self.client.settings.sunrise.iris_compat_of(selected);
        self.tick_native_shader_pack(lp, path, mode);
    }

    pub(super) fn advance_shader_pack(&mut self, lp: &mut crate::game::ClientTurn) -> bool {
        let pick_hdr_rev = self.client.native_shaders.pick_hdr.borrow().revision();
        let r = self.client.renderer.0.as_deref_mut();
        self.client
            .native_shaders
            .translation
            .sync_pick_hdr_revision(pick_hdr_rev, r);
        self.clear_stale_metadata_if_needed(lp);
        self.follow_shader_choice();
        // Starling: the pack the options closed on (`follow_shader_choice`), not the one being
        // looked through.
        let selected = (self.client.shader_choice.as_ref())
            .map(|c| c.0.clone())
            .unwrap_or_default();
        if let Some(path) = self.native_pick(&selected) {
            self.advance_native_shader_pack(lp, &selected, &path);
            return true;
        }
        if std::mem::take(&mut self.client.native_shaders.look.runs) {
            self.drop_published_shader_pack(lp);
        }
        let path = Self::shader_packs_dir().join(&selected);
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let enabled =
            !selected.is_empty() && !active_pack(&file, &self.client.settings.mods).is_empty();
        let was_picked = !self.client.native_shaders.picked.is_empty();
        if enabled {
            path.to_string_lossy()
                .as_ref()
                .clone_into(&mut self.client.native_shaders.picked);
        } else {
            self.client.native_shaders.picked.clear();
        }
        let key = self
            .client
            .renderer
            .0
            .as_deref()
            .filter(|_| enabled)
            .map(|r| self.current_shader_load_key(lp, &selected, r));
        let loader = &mut self.client.native_shaders.translation;
        let still_selected = key.as_ref().is_some_and(|k| loader.matches_active_key(k));
        let had_active = loader.active.is_some();
        if !enabled {
            loader.cancel_all(self.client.renderer.0.as_deref_mut());
            let _ = loader.take_needs_metadata_clear();
            loader.discard_obsolete_worker();
            if was_picked
                || had_active
                || self.client.pack_ids.is_some()
                || !self.client.native_shaders.running.is_empty()
            {
                self.drop_published_shader_pack(lp);
            }
            if let Some(r) = &self.client.renderer.0 {
                r.reap_pack_builds();
            }
            return false;
        }
        if !still_selected {
            loader.needs_revalidation = false;
            loader.cancel_pending(self.client.renderer.0.as_deref_mut());
            self.clear_stale_metadata_if_needed(lp);
        }
        self.pack_loader().discard_obsolete_worker();
        if let Some(r) = &self.client.renderer.0 {
            r.reap_pack_builds();
        }
        if !sunrise_client::sprites::labpbr_maps() {
            sunrise_client::sprites::set_labpbr_maps(true);
            self.reload_packs(lp);
            return false;
        }
        if self.client.pack_reload.0.is_some() || key.is_none() {
            return true;
        }
        if still_selected {
            self.poll_active_shader_load(lp);
        } else {
            self.queue_shader_pack_load(key.unwrap(), 0);
        }
        match self.pack_loader().spawn_queued() {
            Ok(()) => {}
            Err(SpawnFailure::Abort(name, dim, cancel_gpu, error)) => {
                log::error!("shader pack {name}: no thread to load/validate it on: {error}");
                if cancel_gpu && let Some(r) = self.client.renderer.0.as_deref_mut() {
                    let _ = r.cancel_shader_pack_build();
                }
                self.shader_pack_without_pack(lp, dim);
            }
            Err(SpawnFailure::Refresh(name, error)) => {
                log::error!("shader pack {name}: no thread to validate refresh on: {error}");
            }
        }
        true
    }

    fn queue_shader_pack_load(&mut self, key: LoadKey, stale_retries: u8) {
        let Some(renderer) = self.client.renderer.0.as_deref() else {
            return;
        };
        let (atlases, gpu) = renderer.prepare_pack_atlases();
        let lava_layers = lava_layers_from_sprites(&self.client.client_pack.render.sprite_layers);
        let items = self
            .common
            .server_items
            .as_deref()
            .or_else(|| self.client.remote.as_ref()?.tags.as_ref())
            .unwrap_or_else(|| self.common.res.items());
        let (tags, bound) = snapshot_pack_tags(
            self.client.remote.as_ref(),
            self.common.server_items.as_ref(),
            items,
        );
        let generation = self.client.native_shaders.translation.next_generation();
        let request = PackLoadRequest {
            generation,
            key: key.clone(),
            shader_packs_dir: Self::shader_packs_dir(),
            known_refused: refused_entry(&key.path, key.iris_compat),
            gpu,
            lava_layers,
            biomes: world_biomes!(self.common)
                .list
                .iter()
                .map(|b| b.name.clone())
                .collect(),
            registry: self.common.pack.assets.registry,
            facts: self.common.res.shared_facts(),
            resources: self.common.pack.source.clone(),
            fluids: sunrise_world::fluid::mod_fluids(),
            tags,
        };
        let now = Instant::now();
        self.pack_loader().active = Some(PackJob {
            generation,
            key,
            started: now,
            last_validated: now,
            stale_retries,
            stage: LoadStage::Loading {
                request: Some(Box::new(request)),
                atlases: Some(atlases),
                bound: Some(bound),
            },
        });
    }

    fn poll_active_shader_load(&mut self, lp: &mut crate::game::ClientTurn) {
        let build_ready = self
            .client
            .renderer
            .0
            .as_deref()
            .is_some_and(Renderer::shader_pack_build_ready);
        if self.pack_loader().try_begin_validation(build_ready) {
            return;
        }
        let Some((worker, mut job)) = self.pack_loader().take_ready_worker() else {
            return;
        };
        let stage = std::mem::replace(&mut job.stage, LoadStage::Finished { validation: None });
        let reply = worker.finish();
        if reply
            .as_ref()
            .is_some_and(|r| r.generation != job.generation || r.key != job.key)
        {
            return;
        }
        let outcome = reply.map(|r| r.outcome);
        match stage {
            LoadStage::Loading { atlases, bound, .. } => self.finish_worker_load(
                lp,
                job,
                outcome,
                atlases.expect("staged atlases"),
                bound.expect("staged tag binding"),
            ),
            LoadStage::Validating {
                validation,
                purpose,
                ..
            } => self.finish_validation(lp, job, validation, purpose, outcome),
            _ => unreachable!("ready worker belongs to a loading or validating job"),
        }
    }

    fn finish_worker_load(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mut job: PackJob,
        outcome: Option<PackLoadOutcome>,
        atlases: PreparedPackAtlases,
        bound: WorldTags,
    ) {
        match outcome {
            Some(PackLoadOutcome::Loaded(loaded)) => {
                self.handoff_loaded_pack(lp, job, *loaded, atlases, bound);
                return;
            }
            // Starling: a WGSL pack put under the name since it was picked: it is looked for again.
            Some(PackLoadOutcome::Unsupported) => {
                self.client.native_shaders.look.resolved_at = None;
                self.client.native_shaders.look.native = true;
                self.shader_pack_without_pack(lp, job.key.dimension);
            }
            Some(PackLoadOutcome::RefusedCached { validation }) => {
                job.stage = LoadStage::Finished { validation };
                self.shader_pack_without_pack(lp, job.key.dimension);
            }
            Some(PackLoadOutcome::OpenFailed {
                error,
                validation,
                signature,
            }) => {
                log::warn!("shader pack {}: {error}", job.key.selected);
                Self::record_refusal_stage(&mut job, Some(validation), Some(signature));
                self.shader_pack_without_pack(lp, job.key.dimension);
            }
            Some(PackLoadOutcome::Panicked {
                error,
                validation,
                signature,
            }) => {
                Self::record_refusal_stage(&mut job, validation, signature);
                self.shader_pack_failed_recorded(lp, &job.key.selected, job.key.dimension, &error);
            }
            Some(PackLoadOutcome::StaleFiles) => {
                self.retry_stale_load(lp, job, "during load");
                return;
            }
            Some(PackLoadOutcome::Cancelled | PackLoadOutcome::Validated { .. }) => return,
            None => self.shader_pack_failed_recorded(
                lp,
                &job.key.selected,
                job.key.dimension,
                "loading thread ended without a reply",
            ),
        }
        job.last_validated = Instant::now();
        self.pack_loader().active = Some(job);
    }

    fn finish_validation(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mut job: PackJob,
        validation: PackValidation,
        purpose: ValidatePurpose,
        outcome: Option<PackLoadOutcome>,
    ) {
        let unchanged = match outcome {
            Some(PackLoadOutcome::Validated { unchanged }) => Some(unchanged),
            _ => None,
        };
        match (purpose, unchanged) {
            (ValidatePurpose::BeforeInstall { signature }, Some(true)) => {
                self.settle_gpu_build(lp, job, validation, signature);
            }
            (ValidatePurpose::BeforeInstall { .. }, other) => {
                if let Some(r) = self.client.renderer.0.as_deref_mut() {
                    let _ = r.cancel_shader_pack_build();
                }
                self.pack_loader().needs_metadata_clear = true;
                self.clear_stale_metadata_if_needed(lp);
                if other == Some(false) {
                    self.retry_stale_load(lp, job, "while building");
                }
            }
            (ValidatePurpose::Refresh { .. }, Some(false)) => {
                let loader = self.pack_loader();
                loader.needs_revalidation = false;
                loader.revisions.pack_files = loader.revisions.pack_files.wrapping_add(1);
                job.key.revisions.pack_files = loader.revisions.pack_files;
                self.queue_shader_pack_load(job.key, 0);
            }
            (ValidatePurpose::Refresh { was_installed }, other) => {
                if other == Some(true) {
                    job.last_validated = Instant::now();
                    self.client
                        .native_shaders
                        .pick_hdr
                        .get_mut()
                        .restore_unchanged(&job.key.selected, job.key.iris_compat);
                }
                job.stage = restore_settled(validation, was_installed);
                self.pack_loader().active = Some(job);
            }
        }
    }

    fn handoff_loaded_pack(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mut job: PackJob,
        mut loaded: LoadedPack,
        atlases: PreparedPackAtlases,
        bound: WorldTags,
    ) {
        let name = job.key.selected.clone();
        let ns = &mut self.client.native_shaders;
        ns.identity_build = Some((job.key.iris_compat, loaded.identity_used));
        ns.identity_seen = Some(loaded.identity_used);
        ns.identity_recheck = false;
        if let Some((hdr, notes)) = loaded.frame_hdr.take()
            && ns
                .pick_hdr
                .get_mut()
                .seed(&name, job.key.iris_compat, hdr, notes)
        {
            if self.reconcile_shader_pack_frame(lp) {
                let _ = self.pack_loader().take_needs_metadata_clear();
                self.drop_published_shader_pack(lp);
            }
            if self.pack_loader().revisions.renderer_epoch != job.key.revisions.renderer_epoch
                || self.served_hdr_for(&name) != job.key.served_hdr
            {
                return;
            }
        }
        finalize_loaded_hdr(
            self.client.native_shaders.pick_hdr.get_mut(),
            job.key.served_hdr,
            &mut loaded,
        );
        #[cfg(test)]
        if let Some(r) = &mut self.client.renderer.0 {
            r.test_hooks.loaded_log.clone_from(&loaded.properties_log);
        }
        // Starling: terrain draws its depth first on a phone whatever the profile: it pays for
        // itself even on a pack's highest settings.
        note_light_shader_pack(&name, loaded.light.as_deref());
        let prepass = (cfg!(target_os = "android") || job.key.profile == AUTO_PROFILE)
            && !light_shader_pack(&name);
        let table = loaded.ids.terrain_states.clone();
        log_loaded_pack(&name, &loaded, &table);
        let pack_ids = loaded.ids.into_pack_ids(&name, bound);
        let separate_ao = pack_ids.separate_ao;
        let Some(renderer) = self.client.renderer.0.as_mut() else {
            return;
        };
        renderer.set_pack_prepass(prepass);
        renderer.refresh_prepared_pack_atlases(&atlases);
        renderer.apply_prepared_shader_pack(
            atlases,
            separate_ao,
            loaded.lava_layers,
            loaded.terrain_bindings,
            loaded.terrain_draws,
        );
        self.client.native_shaders.running.clear();
        #[cfg(any(test, feature = "test-support"))]
        let sync_test_build = matches!(
            renderer.test_hooks.shader_pack_build_test_mode,
            Some(
                sunrise_client_render::gfx::ShaderPackBuildTestMode::Immediate
                    | sunrise_client_render::gfx::ShaderPackBuildTestMode::Refuse
            )
        );
        #[cfg(not(any(test, feature = "test-support")))]
        let sync_test_build = false;
        renderer.load_shader_pack(job.key.dimension, loaded.post, table, name, job.started);
        if !renderer.shader_pack_build_pending() {
            self.client.pack_ids = None;
            self.set_translucent_layers(lp, Vec::new());
            job.last_validated = Instant::now();
            job.stage = LoadStage::Finished {
                validation: Some(loaded.validation),
            };
            self.pack_loader().active = Some(job);
            return;
        }
        job.key.renderer_layout = renderer.shader_pack_input_layout();
        let build_ready = sync_test_build && renderer.shader_pack_build_ready();
        self.client.pack_ids = Some(pack_ids);
        self.sync_pack_ids();
        self.set_translucent_layers(lp, Vec::new());
        self.pack_loader().mark_remesh();
        if build_ready {
            // Immediate / synchronous test build runs right after end-of-load worker validation.
            self.settle_gpu_build(lp, job, loaded.validation, loaded.signature);
            return;
        }
        job.stage = LoadStage::Building {
            validation: loaded.validation,
            signature: loaded.signature,
        };
        self.pack_loader().active = Some(job);
    }

    fn settle_gpu_build(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mut job: PackJob,
        validation: PackValidation,
        signature: RefusalSignature,
    ) {
        job.stage = LoadStage::Finished { validation: None };
        let poll = self
            .client
            .renderer
            .0
            .as_mut()
            .and_then(|r| r.poll_shader_pack_unless(false));
        if let Some((dimension, name, started, report)) = poll {
            match report {
                // Starling: none of its programs made: the world would stay as it is with the
                // pack still "on".
                Ok(Some((programs, notes))) if programs.is_empty() => {
                    for note in notes {
                        log::warn!("shader pack {name}: {note}");
                    }
                    Self::record_refusal_stage(&mut job, Some(validation), Some(signature));
                    let why = "none of its programs loaded";
                    self.shader_pack_failed_recorded(lp, &name, dimension, why);
                }
                // On OpenGL ES without its terrain or final passes it doesn't run
                // (`starling::unfit_on_gl`), and stays picked.
                Ok(Some((_, notes))) if self.shader_pack_unfit(lp, &name, dimension, &notes) => {
                    job.stage = LoadStage::Finished {
                        validation: Some(validation),
                    };
                }
                Ok(Some((programs, notes))) => {
                    remember_outcome(
                        &job.key.path,
                        validation.clone(),
                        Some(signature),
                        job.key.iris_compat,
                        true,
                    );
                    self.client.native_shaders.running =
                        job.key.path.to_string_lossy().into_owned();
                    job.stage = LoadStage::Installed { validation };
                    let running = self
                        .client
                        .renderer
                        .0
                        .as_deref()
                        .and_then(Renderer::running_shader_pack);
                    log_installed_pack(&name, &programs, &notes, started, running);
                }
                Err(refused) if refused.is_cancelled() => {
                    self.shader_pack_without_pack(lp, dimension);
                }
                Ok(None) => {
                    Self::record_refusal_stage(&mut job, Some(validation), Some(signature));
                    self.shader_pack_without_pack(lp, dimension);
                }
                Err(refused) => {
                    for note in refused.notes {
                        log::warn!("shader pack {name}: {note}");
                    }
                    Self::record_refusal_stage(&mut job, Some(validation), Some(signature));
                    self.shader_pack_failed_recorded(lp, &name, dimension, &refused.reason);
                }
            }
        }
        job.last_validated = Instant::now();
        self.pack_loader().active = Some(job);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn requested_shader_pack_running(&self, lp: &crate::game::ClientTurn) -> bool {
        let selected = picked_pack(&self.client.settings);
        let path = Self::shader_packs_dir().join(selected);
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let Some(renderer) = self.client.renderer.0.as_deref() else {
            return false;
        };
        let loader = &self.client.native_shaders.translation;
        if selected.is_empty()
            || is_native_name(selected)
            || active_pack(&file, &self.client.settings.mods).is_empty()
            || loader.is_loading()
            || loader.needs_revalidation
            || renderer.shader_pack_build_pending()
            || renderer.shader_pack_kind() != Some("iris")
        {
            return false;
        }
        let expected = self.current_shader_load_key(lp, selected, renderer);
        loader.active.as_ref().is_some_and(|job| {
            matches!(job.stage, LoadStage::Installed { .. }) && job.key == expected
        }) && self.client.native_shaders.running == expected.path.to_string_lossy()
    }
}

#[cfg(test)]
mod refresh_recovery_tests {
    use super::*;

    #[test]
    fn explicit_refresh_retries_finished_failure_with_unknown_inputs() {
        let mut loader = ShaderPackLoader::default();
        let key = ShaderPackLoader::test_key_for_compat(
            std::path::PathBuf::from("pack"),
            "pack",
            sunrise_client_render::graphics::IrisCompat::Auto,
        );
        loader.active = Some(PackJob {
            generation: loader.next_generation(),
            key: key.clone(),
            started: Instant::now(),
            last_validated: Instant::now(),
            stale_retries: 0,
            stage: LoadStage::Finished { validation: None },
        });
        loader.pack_files_changed(None);
        assert!(!loader.needs_revalidation);
        assert_eq!(loader.revisions.pack_files, 1);
        assert!(loader.matches_active_key(&key));
    }
}
