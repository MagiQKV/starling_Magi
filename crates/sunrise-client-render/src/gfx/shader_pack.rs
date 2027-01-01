use super::*;
#[path = "shader_pack/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

struct PackAtlases {
    color: Option<pack_atlas::PackAtlas>,
    materials: Option<[pack_atlas::PackAtlas; 2]>,
}

/// GPU-side prepared shader-pack atlases, built on the frame thread without pack properties I/O.
pub struct PreparedPackAtlases {
    atlases: Option<PackAtlases>,
    flat: bool,
    terrain_pages: bool,
}

impl PreparedPackAtlases {
    pub fn flat(&self) -> bool {
        self.flat
    }
    pub fn terrain_pages(&self) -> bool {
        self.terrain_pages
    }
}

/// Pure CPU snapshot of renderer GPU capabilities and macros for off-frame pack translation.
pub struct PackGpuSnapshot {
    flat: bool,
    terrain_pages: bool,
    atlas_geometry: Option<([u32; 2], u32, u32)>,
    gpu: pack_post::Gpu,
    limits: wgpu::Limits,
    interface_limits: naga::front::glsl::InterfaceLimits,
    mod_programs: Vec<sunrise_shaders::ModPackProgramRequest>,
    base_macros: sunrise_shaders::Macros,
}

const _: fn() = || {
    fn assert_send<T: Send + 'static>() {}
    assert_send::<PackGpuSnapshot>();
};

impl PackGpuSnapshot {
    pub fn flat(&self) -> bool {
        self.flat
    }
    pub fn terrain_pages(&self) -> bool {
        self.terrain_pages
    }
    pub fn base_macros(&self) -> &sunrise_shaders::Macros {
        &self.base_macros
    }
    pub fn mod_programs(&self) -> &[sunrise_shaders::ModPackProgramRequest] {
        &self.mod_programs
    }
    pub fn mod_program_names(&self) -> Vec<String> {
        self.mod_programs
            .iter()
            .flat_map(|r| r.programs.iter().cloned())
            .collect()
    }
    /// Computes terrain draw mode and `GameInputs` off-frame after `read_properties`.
    pub fn build_inputs(
        &self,
        separate_ao: bool,
        lava_layers: &[u16],
        terrain_bindings: pack_atlas::TerrainBindings,
        served: Option<sunrise_shaders::Tonemap>,
        macros: &mut sunrise_shaders::Macros,
    ) -> (pack_atlas::TerrainDraws, sunrise_shaders::GameInputs) {
        use pack_atlas::TerrainDraws;
        let draws = if self.flat {
            TerrainDraws::Flat
        } else if self.terrain_pages && terrain_bindings.pages_fit(&self.limits, self.gpu) {
            TerrainDraws::Pages
        } else if terrain_bindings.normals_fit(&self.limits, self.gpu) {
            TerrainDraws::Normals
        } else {
            TerrainDraws::Attributes
        };
        let terrain = self.atlas_geometry.map(|(size, columns, sprite)| {
            pack_atlas::PackAtlas::terrain_inputs_sized(size, columns, sprite, separate_ao, draws)
        });
        if let Some(tonemap) = served {
            macros.define_sunrise_hdr(tonemap);
        }
        let inputs = sunrise_shaders::GameInputs {
            interface_limits: self.interface_limits,
            mod_programs: self.mod_programs.clone(),
            hdr: served,
            ..pack_atlas::game_inputs(terrain, self.flat, lava_layers)
        };
        (draws, inputs)
    }
}

impl Renderer {
    /// Installs `pack` (`None`: no pack) synchronously for `dimension` with per-state `block_ids`.
    pub fn set_shader_pack(
        &mut self,
        dimension: i32,
        pack: Option<sunrise_shaders::Post>,
        block_ids: &[i32],
    ) -> std::result::Result<Option<(Vec<String>, Vec<String>)>, pack_post::Refused> {
        if pack.is_none() {
            self.forget_pack_atlas();
        }
        self.pack_served = pack.as_ref().and_then(|p| p.hdr);
        let draws = self.pack_terrain_draws();
        let buffers = pack_terrain_buffers();
        let buffers = &buffers[..terrain_buffer_count(draws)];
        let flat = self.pack_terrain_flat;
        let pages = draws.reads_pages();
        let sprite_rects = self
            .pack_atlas
            .as_ref()
            .map_or_else(Vec::new, |a| a.rects_table());
        let post = pack.map(|post| {
            let world = pack_post::World {
                atlas: self.pack_atlas.as_ref().map(|a| (a.view.clone(), a.size())),
                sprite_rects: &sprite_rects,
                material_maps: self
                    .pack_material_atlases
                    .as_ref()
                    .map(|a| [a[0].view.clone(), a[1].view.clone()]),
                lightmap: self.lightmap_view.clone(),
                gui_size: self
                    .hud
                    .atlas_texture
                    .as_ref()
                    .map_or([1, 1], |t| [t.width(), t.height()]),
                terrain: self.pack_atlas.as_ref().map(|_| pack_post::Geometry {
                    // Flat terrain programs pull their vertices (`pack_atlas::PULL_FLAT`).
                    buffers: if flat { &[] } else { buffers },
                    table: self.flat.as_ref().filter(|_| flat).map(|f| &f.draw_layout),
                    depth_write: true,
                    atlas: None,
                    material_maps: true,
                    ids: None,
                    cull: true,
                    prepass: false,
                    pages,
                }),
                block_ids,
                celestial: self
                    .hud
                    .atlas_texture
                    .as_ref()
                    .map(|t| t.create_view(&Default::default())),
                clouds: Some(&self.cloud_bindings),
                weather: true,
                hand: true,
            };
            let mod_runtime = crate::mod_pipelines::pack_runtime_specs();
            let mod_vertex_buffers = [Some(mod_pipelines::PipelineVertex::buffer_layout())];
            let mod_set1_layouts: Vec<Option<&wgpu::BindGroupLayout>> = self
                .world_primitives
                .as_ref()
                .map(|wp| wp.pipelines.set1_bind_group_layouts())
                .unwrap_or_default();
            let mod_vertex_stages = self
                .world_primitives
                .as_ref()
                .map(|wp| wp.pipelines.pack_vertex_stages())
                .unwrap_or_default();
            pack_post::PackPost::new_with_mods(
                (&self.device, &self.queue, &self.adapter),
                post,
                self.output.frame.format,
                world,
                mod_runtime
                    .as_runtime_with_layouts(&mod_vertex_buffers, &mod_set1_layouts)
                    .with_vertex_stages(&mod_vertex_stages),
                &std::sync::atomic::AtomicBool::new(false),
            )
        });
        self.pack_loading = None;
        self.install_shader_pack(dimension, post.transpose(), Arc::from(block_ids), None)
    }
    /// Runs the built pack (`None`: no pack) for `dimension`, publishing `block_ids` and mod pack state.
    fn install_shader_pack(
        &mut self,
        dimension: i32,
        post: std::result::Result<Option<pack_post::PackPost>, pack_post::Refused>,
        block_ids: Arc<[i32]>,
        mod_pack_state: Option<mod_pipelines::BuiltPackState>,
    ) -> std::result::Result<Option<(Vec<String>, Vec<String>)>, pack_post::Refused> {
        self.pack_changed();
        let runs = post.as_ref().is_ok_and(Option::is_some);
        if let Some(world_primitives) = self.world_primitives.as_mut() {
            if runs {
                (world_primitives.pipelines).select_pack(&self.device, mod_pack_state);
            } else {
                world_primitives.pipelines.deselect_pack();
            }
        }
        self.replace_pack_block_ids(if runs { block_ids } else { Arc::from([]) }, runs);
        let mut post = match post {
            Ok(post) => post,
            Err(e) => {
                self.pack_post = Some((dimension, None));
                if let Some(gpu) = &mut self.gpu_clouds {
                    gpu.release_pack_buffers();
                }
                self.forget_pack_atlas();
                return Err(e);
            }
        };
        if let Some(post) = post.as_mut() {
            post.set_paged_maps(
                (self.shared_material_maps.each_ref())
                    .map(|t| t.as_ref().map(|t| t.create_view(&Default::default()))),
            );
        }
        let report = post.as_ref().map(pack_post::PackPost::report);
        if post.is_some() {
            self.pack_builds += 1;
        }
        if !post.as_ref().is_some_and(|p| p.needs_cloud_geometry())
            && let Some(gpu) = &mut self.gpu_clouds
        {
            gpu.release_pack_buffers();
        }
        self.pack_post = Some((dimension, post));
        if self.pack_post.as_ref().is_some_and(|p| p.1.is_some()) {
            self.native = None;
        }
        Ok(report)
    }
    /// Updates the active or pending pack's block ids, clearing normal-stream sections once on change.
    fn replace_pack_block_ids(&mut self, block_ids: Arc<[i32]>, runs: bool) -> bool {
        let old = self
            .pack_block_ids
            .as_deref()
            .map_or(&[][..], |ids| &*ids.0);
        if &*block_ids == old {
            return false;
        }
        if runs && self.arena.has_normals() {
            self.sections_dropped |=
                self.sections.len() > 0 || !self.lods.is_empty() || self.lod_pending.is_some();
            self.clear_sections(self.layout);
        }
        self.pack_block_ids = (!block_ids.is_empty()).then(|| Box::new(PackBlockIds(block_ids)));
        true
    }
    /// Rewrites the pack's flat terrain table (`pack_post::block_ids`) with the active ids.
    fn write_pack_terrain_ids(&mut self) {
        let ids = self
            .pack_block_ids
            .as_deref()
            .map_or(&[][..], |ids| &*ids.0);
        let rects = self
            .pack_atlas
            .as_ref()
            .map_or_else(Vec::new, |a| a.rects_table());
        if let Some((_, Some(post))) = &self.pack_post
            && !post.write_block_ids(&self.queue, ids, &rects)
        {
            log::warn!("shader pack: the block ids no longer fit its terrain table");
        }
    }
    /// Replaces the running or pending pack's block ids when world tags change.
    pub fn set_pack_block_ids(&mut self, block_ids: Vec<i32>) {
        let block_ids: Arc<[i32]> = block_ids.into();
        if let Some(loading) = &mut self.pack_loading {
            loading.block_ids = Some(block_ids.clone());
            self.replace_pack_block_ids(block_ids, true);
            return;
        }
        if !matches!(self.pack_post, Some((_, Some(_)))) {
            return;
        }
        if self.replace_pack_block_ids(block_ids, true) {
            self.write_pack_terrain_ids();
        }
    }
    /// Sets the external shader pipeline world frames call (`external`), or none.
    pub fn set_external_pipeline(&mut self, pipeline: Option<Box<dyn external::ExternalPipeline>>) {
        self.external = pipeline;
    }
    /// Resets the history of the running shader pack, of either kind, so the next frame draws as freshly loaded.
    pub fn reset_shader_pack_history(&mut self) {
        self.land_frame();
        if let Some(pipeline) = &mut self.external {
            pipeline.reset_history();
        }
        if let Some((_, Some(post))) = &mut self.pack_post {
            post.reset_history(&self.device);
        }
        if let Some(native) = &mut self.native {
            native.frame.reset_history();
            if let Some(post) = &mut native.post {
                post.reset_history();
            }
        }
    }
    /// Counts a shader pack loaded, switched or turned off (`ShaderPackState::generation`).
    fn pack_changed(&mut self) {
        self.pack_generation = self.pack_generation.wrapping_add(1);
    }
    /// Last `ShaderPackState::generation` counted by this renderer.
    pub fn pack_generation(&self) -> u32 {
        self.pack_generation
    }
    /// Continues the previous renderer's `pack_generation` count across a renderer rebuild.
    pub fn continue_pack_generation(&mut self, previous: u32) {
        self.pack_generation = previous.wrapping_add(self.pack_generation);
    }
    /// Active pack state for mods this frame, or `None` on the title screen / without a pack.
    pub fn shader_pack_state(&self, frame: &Frame<'_>) -> Option<mod_api::ShaderPackState> {
        if frame.title {
            return None;
        }
        match &self.pack_post {
            Some((_, Some(post))) => Some(mod_api::ShaderPackState::new(
                post.has_clouds(),
                post.mod_shadow_state(frame).map(
                    |(resolution, distance, model_view, projection)| {
                        mod_api::ShaderPackShadowView::new(
                            resolution, distance, model_view, projection,
                        )
                    },
                ),
                self.pack_generation,
            )),
            _ => None,
        }
    }
    /// Mod pipeline slots bound by the running `shaders/` pack.
    pub fn pack_bound_mod_slots(&self) -> &[usize] {
        match &self.pack_post {
            Some((_, Some(post))) => post.bound_mod_slots(),
            _ => &[],
        }
    }
    /// Running pack's legacy dimension id and build number, or `None` while none runs.
    pub fn running_shader_pack(&self) -> Option<(i32, u64)> {
        match &self.pack_post {
            Some((dimension, Some(_))) => Some((*dimension, self.pack_builds)),
            _ => None,
        }
    }
    /// Running shader pack kind: `iris` (a `shaders/` pack) or `native` (one of Sunrise's own).
    pub fn shader_pack_kind(&self) -> Option<&'static str> {
        match (&self.pack_post, &self.native) {
            (Some((_, Some(_))), _) => Some("iris"),
            (_, Some(_)) => Some("native"),
            _ => None,
        }
    }
    /// Waits up to 30 s for the GPU frame and takes the center depth for `screenshot-sequence`.
    pub fn finish_sequence_frame(&mut self) -> Result<()> {
        super::in_flight::poll_live(
            &self.device,
            &self.device_lost,
            wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(30)),
            },
        )
        .map_err(|e| format!("the frame didn't finish on the GPU: {e}"))?;
        if let Some((_, Some(post))) = &mut self.pack_post {
            post.take_center_depth()?;
        }
        Ok(())
    }
    /// Builds `pack`'s GPU pipelines on a worker thread; `poll_shader_pack` installs them when done.
    pub fn load_shader_pack(
        &mut self,
        dimension: i32,
        pack: sunrise_shaders::Post,
        block_ids: Vec<i32>,
        label: String,
        started: std::time::Instant,
    ) {
        let served = pack.hdr;
        #[cfg(feature = "test-support")]
        let test_mode = self.test_hooks.shader_pack_build_test_mode.take();
        #[cfg(feature = "test-support")]
        if test_mode == Some(test_hooks::ShaderPackBuildTestMode::SpawnFailure) {
            let err = std::io::Error::other("forced GPU spawn failure");
            self.pack_thread_failed(dimension, &label, &err);
            self.pack_served = served;
            return;
        }
        let device = self.device.clone();
        let queue = self.queue.clone();
        let adapter = self.adapter.clone();
        let format = self.output.frame.format;
        let atlas = self.pack_atlas.as_ref().map(|a| (a.view.clone(), a.size()));
        let sprite_rects = self
            .pack_atlas
            .as_ref()
            .map_or_else(Vec::new, |a| a.rects_table());
        let material_maps = self
            .pack_material_atlases
            .as_ref()
            .map(|a| [a[0].view.clone(), a[1].view.clone()]);
        let lightmap = self.lightmap_view.clone();
        let gui_size = self
            .hud
            .atlas_texture
            .as_ref()
            .map_or([1, 1], |t| [t.width(), t.height()]);
        let celestial = self
            .hud
            .atlas_texture
            .as_ref()
            .map(|t| t.create_view(&Default::default()));
        let flat = self.pack_terrain_flat;
        let draws = self.pack_terrain_draws();
        let pages = draws.reads_pages();
        let table = (self.flat.as_ref())
            .filter(|_| flat)
            .map(|f| f.draw_layout.clone());
        let terrain = self.pack_atlas.is_some();
        let draws_sections = PackLoading::draws_of(&pack, terrain);
        #[cfg(feature = "test-support")]
        {
            self.test_hooks.pack_loads += 1;
        }
        let clouds = self.cloud_bindings.clone();
        let mod_runtime = crate::mod_pipelines::pack_runtime_specs();
        let mod_set1_owned: Vec<Option<wgpu::BindGroupLayout>> = self
            .world_primitives
            .as_ref()
            .map(|wp| {
                wp.pipelines
                    .set1_bind_group_layouts()
                    .into_iter()
                    .map(|l| l.cloned())
                    .collect()
            })
            .unwrap_or_default();
        let mod_vertex_stages = self
            .world_primitives
            .as_ref()
            .map(|wp| wp.pipelines.pack_vertex_stages())
            .unwrap_or_default();
        let mod_pack_state = self
            .world_primitives
            .as_ref()
            .map(|wp| wp.pipelines.pack_state_builder());
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled = cancel.clone();
        let block_ids: Arc<[i32]> = block_ids.into();
        let build_block_ids = block_ids.clone();
        let build_label = label.clone();
        let build = move || {
            let _span = crate::spans::guard("shader_pack_gpu_build");
            let build_started = std::time::Instant::now();
            let buffers = pack_terrain_buffers();
            let buffers = &buffers[..terrain_buffer_count(draws)];
            let mod_vertex_buffers = [Some(mod_pipelines::PipelineVertex::buffer_layout())];
            let mod_set1_refs: Vec<Option<&wgpu::BindGroupLayout>> =
                mod_set1_owned.iter().map(Option::as_ref).collect();
            let world = pack_post::World {
                atlas,
                sprite_rects: &sprite_rects,
                material_maps,
                lightmap,
                gui_size,
                terrain: terrain.then(|| pack_post::Geometry {
                    buffers: if flat { &[] } else { buffers },
                    table: table.as_ref(),
                    depth_write: true,
                    atlas: None,
                    material_maps: true,
                    ids: None,
                    cull: true,
                    prepass: false,
                    pages,
                }),
                block_ids: &build_block_ids,
                celestial,
                clouds: Some(&clouds),
                weather: true,
                hand: true,
            };
            let post = pack_post::PackPost::new_with_mods(
                (&device, &queue, &adapter),
                pack,
                format,
                world,
                mod_runtime
                    .as_runtime_with_layouts(&mod_vertex_buffers, &mod_set1_refs)
                    .with_vertex_stages(&mod_vertex_stages),
                &cancelled,
            );
            let mod_pack_state = (post.is_ok())
                .then_some(mod_pack_state)
                .flatten()
                .map(|builder| builder.build(&device));
            log::debug!(
                "shader pack {build_label}: GPU build in {} ms",
                build_started.elapsed().as_millis()
            );
            (post, build_block_ids, mod_pack_state)
        };
        #[cfg(feature = "test-support")]
        let (watch, running) = {
            let watch = self.retired_pack_builds.watch.clone();
            let running = watch.started();
            (watch, running)
        };
        let thread = std::thread::Builder::new()
            .name("Shader pack".into())
            // naga's GLSL front end recurses into a pack's longest expressions.
            .stack_size(sunrise_threads::GAME_THREAD_STACK_BYTES.max(16 << 20))
            .spawn(move || {
                #[cfg(feature = "test-support")]
                let _running = running;
                #[cfg(feature = "test-support")]
                watch.wait_gate();
                #[cfg(feature = "test-support")]
                if test_mode == Some(test_hooks::ShaderPackBuildTestMode::Refuse) {
                    let refused = pack_post::Refused {
                        reason: "forced GPU build refusal".into(),
                        notes: Vec::new(),
                    };
                    return Ok((Err(refused), Arc::<[i32]>::from([]), None));
                }
                crate::crash::contain(build)
            });
        match thread {
            Ok(thread) => {
                self.pack_changed();
                self.pack_post = None;
                if let Some(gpu) = &mut self.gpu_clouds {
                    gpu.release_pack_buffers();
                }
                if let Some(world_primitives) = self.world_primitives.as_mut() {
                    world_primitives.pipelines.deselect_pack();
                }
                self.pack_loading = Some(PackLoading {
                    dimension,
                    cancel,
                    thread: Some(thread),
                    #[cfg(feature = "test-support")]
                    ready: None,
                    retired: self.retired_pack_builds.clone(),
                    origin: self.pack_build_origin(),
                    label,
                    started,
                    draws: draws_sections,
                    served,
                    block_ids: None,
                });
                self.replace_pack_block_ids(block_ids, true);
                #[cfg(feature = "test-support")]
                if matches!(
                    test_mode,
                    Some(
                        test_hooks::ShaderPackBuildTestMode::Immediate
                            | test_hooks::ShaderPackBuildTestMode::Refuse
                    )
                ) {
                    self.wait_shader_pack_build_for_test();
                }
            }
            Err(e) => {
                self.pack_thread_failed(dimension, &label, &e);
                self.pack_served = served;
            }
        }
    }
    /// Whether the pack `load_shader_pack` builds is built, waiting for `poll_shader_pack`.
    pub fn shader_pack_built(&self) -> bool {
        self.pack_loading
            .as_ref()
            .is_some_and(PackLoading::is_finished)
    }
    /// Whether a GPU shader-pack build is currently pending.
    pub fn shader_pack_build_pending(&self) -> bool {
        self.pack_loading.is_some()
    }
    /// Whether a pending GPU shader-pack build has finished and is ready to poll.
    pub fn shader_pack_build_ready(&self) -> bool {
        self.pack_loading
            .as_ref()
            .is_some_and(PackLoading::is_finished)
    }
    /// Cancels and retires any pending GPU pack build, clearing pending block ids if no pack runs.
    pub fn cancel_shader_pack_build(&mut self) -> bool {
        if self.pack_loading.take().is_none() {
            return false;
        }
        self.pack_changed();
        if !matches!(self.pack_post, Some((_, Some(_)))) {
            self.pack_block_ids = None;
        }
        true
    }
    /// Renderer input layout snapshot that invalidates off-frame pack translation when changed.
    pub fn shader_pack_input_layout(&self) -> (bool, u32, Option<sunrise_shaders::Tonemap>) {
        (
            self.flat.is_some() && self.flat_on,
            self.mipmaps,
            self.pack_hdr,
        )
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn pack_block_id_for_test(&self, state: u32) -> Option<i32> {
        self.pack_block_ids
            .as_ref()?
            .0
            .get((state as usize).checked_mul(2)?)
            .copied()
    }
    /// `poll_shader_pack`, dropping the pack first if `stale`.
    pub fn poll_shader_pack_unless(&mut self, stale: bool) -> Option<PackPoll> {
        if stale {
            self.drop_shader_packs();
            return None;
        }
        self.poll_shader_pack()
    }
    /// Marks the pack refused for `dimension` when spawning its build thread fails.
    pub(crate) fn pack_thread_failed(
        &mut self,
        dimension: i32,
        label: &str,
        error: &std::io::Error,
    ) {
        log::error!("shader pack {label}: no thread to build it on: {error}");
        self.pack_loading = None;
        let refused = pack_post::Refused {
            reason: format!("no thread to build it on: {error}"),
            notes: Vec::new(),
        };
        let _ = self.install_shader_pack(dimension, Err(refused), Arc::<[i32]>::from([]), None);
    }
    /// Installs the pack built by `load_shader_pack` once its thread finishes.
    pub fn poll_shader_pack(&mut self) -> Option<PackPoll> {
        self.retired_pack_builds.reap();
        if !self.pack_loading.as_ref()?.is_finished() {
            return None;
        }
        let mut loading = self.pack_loading.take()?;
        let (built, block_ids, mod_pack_state) = match loading.join()? {
            Ok(Ok(built)) => built,
            Ok(Err(panic)) => (
                Err(pack_post::Refused {
                    reason: format!("building it panicked: {panic}"),
                    notes: Vec::new(),
                }),
                Arc::<[i32]>::from([]),
                None,
            ),
            Err(_) => (
                Err(pack_post::Refused {
                    reason: "its thread panicked".into(),
                    notes: Vec::new(),
                }),
                Arc::<[i32]>::from([]),
                None,
            ),
        };
        self.pack_served = loading.served;
        let given = loading
            .block_ids
            .take()
            .filter(|ids| built.is_ok() && *ids != block_ids);
        let rewrite = given.is_some();
        let block_ids = given.unwrap_or(block_ids);
        let report = self.install_shader_pack(
            loading.dimension,
            built.map(Some),
            block_ids,
            mod_pack_state,
        );
        if rewrite {
            self.write_pack_terrain_ids();
        }
        let label = std::mem::take(&mut loading.label);
        Some((loading.dimension, label, loading.started, report))
    }
    /// Drops a pending build whose served HDR answer differs from `served`.
    pub fn drop_superseded_pack_load(&mut self, served: Option<sunrise_shaders::Tonemap>) -> bool {
        if self
            .pack_loading
            .as_ref()
            .is_none_or(|l| l.served == served)
        {
            return false;
        }
        self.cancel_shader_pack_build()
    }
    /// What this renderer's pack builds run on (`BuildOrigin`).
    fn pack_build_origin(&self) -> BuildOrigin {
        BuildOrigin {
            device_lost: self.device_lost.clone(),
            #[cfg(feature = "test-support")]
            watch: self.retired_pack_builds.watch.clone(),
        }
    }
    /// Joins ended cancelled pack builds (used on frames that skip `poll_shader_pack`).
    pub fn reap_pack_builds(&self) {
        self.retired_pack_builds.reap();
    }
    /// Cancels any active build and transfers retired builds to the replacement renderer.
    pub fn take_pack_builds(&mut self) -> PackBuilds {
        self.pack_loading = None;
        PackBuilds(self.retired_pack_builds.take())
    }
    /// Adopts retired pack builds handed over from a previous renderer.
    pub fn adopt_pack_builds(&mut self, builds: PackBuilds) {
        for build in builds.0 {
            self.retired_pack_builds.retire(build);
        }
    }
    /// Drops the running shader pack, of either kind.
    pub fn drop_shader_packs(&mut self) {
        self.pack_loading = None;
        self.pack_changed();
        self.pack_post = None;
        self.native = None;
        if let Some(gpu) = &mut self.gpu_clouds {
            gpu.release_pack_buffers();
        }
        self.pack_served = None;
        if let Some(world_primitives) = self.world_primitives.as_mut() {
            world_primitives.pipelines.deselect_pack();
        }
        self.forget_pack_atlas();
        self.separate_ao = false;
        self.pack_block_ids = None;
    }
    /// Frees the pack's block atlas and material atlases (`prepare_pack_atlases` rebuilds them).
    fn forget_pack_atlas(&mut self) {
        self.pack_atlas = None;
        self.pack_material_atlases = None;
    }
    /// Sets whether shader pack terrain inputs pass vertex alpha to `hz_Color.a` (`separateAo=true`).
    pub fn set_separate_ao(&mut self, separate_ao: bool) {
        if self.separate_ao != separate_ao {
            self.separate_ao = separate_ao;
            if let Some(atlas) = &mut self.pack_atlas {
                atlas.separate_ao = separate_ao;
            }
        }
    }
    /// Lava's sprite layers (still and flowing), whose faces a pack's solid terrain draws.
    pub fn set_pack_lava_layers(&mut self, layers: Vec<u16>) {
        self.pack_lava_layers = layers;
    }
    /// Runs the sky, material and post stages of one of Sunrise's own shader packs from now
    /// on (`None`: no pack), with its options' values; replaces a `shaders/` pack. Returns the
    /// stages' labels; on an error the pack that ran keeps running.
    pub fn set_native_shader_pack(
        &mut self,
        pack: Option<(
            sunrise_shader_api::Report,
            Vec<(String, f64)>,
            Vec<(u32, u32)>,
            Vec<(u32, u32)>,
            block_light::LightTable,
        )>,
    ) -> std::result::Result<Vec<String>, String> {
        let linear = pack
            .as_ref()
            .is_some_and(|p| p.0.manifest.api == sunrise_shader_api::Api::V0_2);
        if (linear || self.output.frame.format == LINEAR_FRAME)
            && linear != (self.output.frame.format == LINEAR_FRAME)
            && !std::mem::replace(&mut self.frame_kept_logged, true)
        {
            log::info!(
                "Sunrise renderer: the {:?} frame stays until the renderer is made again; a shader pack picked or dropped since runs on it",
                self.output.frame.format
            );
        }
        let Some((report, constants, sprite_tags, sprite_materials, lights)) = pack else {
            self.native = None;
            return Ok(Vec::new());
        };
        // Hardware ray tracing needs a ray-query device: refuse the pack with its name
        // rather than failing its pipelines' TLAS binding.
        if report.manifest.ray_tracing.is_some() && !self.ray_tracing() {
            return Err(format!(
                "{} needs a ray-tracing GPU (Advanced graphics' Ray Tracing): \
                 this device offers no ray queries",
                report.manifest.name
            ));
        }
        // The TLAS the pack's bind groups share: created empty here, filled as sections
        // build BLASes. The object is stable, so the groups stay valid across rebuilds.
        let tlas = report
            .manifest
            .ray_tracing
            .as_ref()
            .map(|_| self.rt.ensure_tlas(&self.device).clone());
        let terrain = native_material::TerrainShape {
            globals: &self.terrain_layout,
            flat: self.flat.as_ref().map(|f| &f.draw_layout),
            sprites: self.terrain_sprites,
            format: self.output.frame.format,
            linear: self.output.frame.linear_light,
            sprite_tags: &sprite_tags,
            sprite_materials: &sprite_materials,
            entities: &self.entity_bindings,
            weather_groups: [&self.weather.entity_layout, &self.weather.time_layout],
            pbr: self.pbr_maps.as_ref().and_then(|arrays| arrays.first()),
        };
        let (pack, labels) = native_pack::NativePack::new(
            &self.device,
            &self.queue,
            &terrain,
            report,
            &constants,
            lights,
            tlas.as_ref(),
        )?;
        self.native = pack.draws().then_some(pack);
        if self.native.is_some() {
            self.pack_post = None;
            self.pack_loading = None;
            self.pack_atlas = None;
            self.pack_material_atlases = None;
        }
        Ok(labels)
    }
    /// Prepares GPU pack atlases and a `Send` CPU capability/macro snapshot without pack properties.
    pub fn prepare_pack_atlases(&self) -> (PreparedPackAtlases, PackGpuSnapshot) {
        let flat = self.flat.is_some() && self.flat_on;
        let atlases = self
            .pack_atlas
            .as_ref()
            .is_none_or(|atlas| !flat && atlas.is_stitched())
            .then(|| self.make_pack_atlases(flat));
        let atlas = match &atlases {
            Some(atlases) => atlases.color.as_ref(),
            None => self.pack_atlas.as_ref(),
        };
        let atlas_geometry = atlas.map(|atlas| (atlas.size(), atlas.columns, atlas.sprite));
        let gpu = pack_post::Gpu::of(&self.adapter, self.device.features());
        let limits = self.device.limits();
        let interface_limits = crate::core_shader::interface_limits(&limits);
        let mod_programs = crate::mod_pipelines::pack_program_requests();
        let mut base_macros = sunrise_shaders::Macros::standard();
        self.define_pack_macros(&mut base_macros);
        (
            PreparedPackAtlases {
                atlases,
                flat,
                terrain_pages: self.terrain_pages,
            },
            PackGpuSnapshot {
                flat,
                terrain_pages: self.terrain_pages,
                atlas_geometry,
                gpu,
                limits,
                interface_limits,
                mod_programs,
                base_macros,
            },
        )
    }
    /// Copies current animated sprite layers into staged atlases before async handoff.
    pub fn refresh_prepared_pack_atlases(&self, prepared: &PreparedPackAtlases) {
        let Some(PackAtlases {
            color: Some(color),
            materials,
        }) = &prepared.atlases
        else {
            return;
        };
        let layers: Vec<_> = self.animations.animated_layers().collect();
        if layers.is_empty() {
            return;
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        color.copy(
            &self.device,
            &mut encoder,
            &self.sprite_textures,
            layers.iter().copied(),
        );
        if let (Some(atlases), Some(arrays)) = (materials, &self.pbr_maps) {
            for (kind, atlas) in atlases.iter().enumerate() {
                let arrays: Vec<_> = arrays.iter().map(|pair| pair[kind].clone()).collect();
                atlas.copy(&self.device, &mut encoder, &arrays, layers.iter().copied());
            }
        }
        self.queue.submit([encoder.finish()]);
    }
    /// Commits staged atlases and worker-computed terrain draw state onto the renderer.
    pub fn apply_prepared_shader_pack(
        &mut self,
        atlases: PreparedPackAtlases,
        separate_ao: bool,
        lava_layers: Vec<u16>,
        terrain_bindings: pack_atlas::TerrainBindings,
        draws: pack_atlas::TerrainDraws,
    ) {
        if let Some(atlases) = atlases.atlases {
            self.pack_atlas = atlases.color;
            self.pack_material_atlases = atlases.materials;
        }
        self.separate_ao = separate_ao;
        if let Some(atlas) = &mut self.pack_atlas {
            atlas.separate_ao = separate_ao;
        }
        self.pack_lava_layers = lava_layers;
        self.pack_terrain_bindings = terrain_bindings;
        use pack_atlas::TerrainDraws;
        self.pack_terrain_flat = draws == TerrainDraws::Flat;
        self.pack_terrain_pages = draws == TerrainDraws::Pages;
        self.pack_terrain_normals = draws == TerrainDraws::Normals;
        if draws == TerrainDraws::Attributes {
            log::warn!(
                "shader pack terrain: {:?} fit the vertex stage's buffers with neither set 3 \
                 nor the normal stream; per-section draws give the constant normal and tangent, \
                 mc_Entity -1 and at_midBlock 0",
                self.pack_terrain_bindings
            );
        }
    }
    /// What a shader pack's gbuffers programs read from Sunrise's geometry.
    pub fn pack_inputs(&mut self) -> sunrise_shaders::GameInputs {
        let (atlases, snapshot) = self.prepare_pack_atlases();
        let mut macros = sunrise_shaders::Macros::default();
        let (draws, inputs) = snapshot.build_inputs(
            self.separate_ao,
            &self.pack_lava_layers,
            self.pack_terrain_bindings,
            None,
            &mut macros,
        );
        let separate_ao = self.separate_ao;
        let lava_layers = self.pack_lava_layers.clone();
        let terrain_bindings = self.pack_terrain_bindings;
        self.apply_prepared_shader_pack(atlases, separate_ao, lava_layers, terrain_bindings, draws);
        inputs
    }
    fn make_pack_atlases(&self, flat: bool) -> PackAtlases {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let layers = self
            .sprite_textures
            .iter()
            .map(|t| t.depth_or_array_layers())
            .sum();
        let sprite = self.sprite_textures[0].width();
        let anisotropy_bit = if self.texture_filtering == 2 {
            u32::from(self.max_anisotropy).trailing_zeros()
        } else {
            0
        };
        let stitched = flat
            .then(|| {
                pack_atlas::PackAtlas::stitched(
                    &self.device,
                    &mut encoder,
                    &self.sprite_textures,
                    self.sprite_split,
                    sprite,
                    &self.sprite_native,
                    self.mipmap_option,
                    anisotropy_bit,
                )
            })
            .flatten();
        if flat && stitched.is_none() {
            log::warn!(
                "shader pack block atlas: the sprites don't stitch on this device, a grid instead"
            );
        }
        let color = stitched.or_else(|| {
            pack_atlas::PackAtlas::new(
                &self.device,
                &mut encoder,
                &self.sprite_textures,
                self.sprite_split,
                layers,
                sprite,
            )
        });
        let materials = color.as_ref().and_then(|colour| {
            let maps = self.pbr_maps.as_ref()?;
            let make = |kind: usize, encoder: &mut wgpu::CommandEncoder| {
                let arrays: Vec<_> = maps.iter().map(|pair| pair[kind].clone()).collect();
                colour.material_for(&self.device, encoder, &arrays, layers)
            };
            Some([make(0, &mut encoder)?, make(1, &mut encoder)?])
        });
        self.queue.submit([encoder.finish()]);
        PackAtlases { color, materials }
    }
    /// How terrain draws feed the pack's terrain programs, as `apply_prepared_shader_pack` last set.
    pub(crate) fn pack_terrain_draws(&self) -> pack_atlas::TerrainDraws {
        match (
            self.pack_terrain_flat,
            self.pack_terrain_pages,
            self.pack_terrain_normals,
        ) {
            (true, ..) => pack_atlas::TerrainDraws::Flat,
            (false, true, _) => pack_atlas::TerrainDraws::Pages,
            (false, false, true) => pack_atlas::TerrainDraws::Normals,
            (false, false, false) => pack_atlas::TerrainDraws::Attributes,
        }
    }
    /// Sets the terrain vertex-stage bindings (`pack_atlas::TerrainBindings::of`) before `pack_inputs`.
    pub fn set_pack_terrain_bindings(&mut self, bindings: pack_atlas::TerrainBindings) {
        self.pack_terrain_bindings = bindings;
    }
    /// Defines renderer, device feature, subgroup, and mod macros for shader packs.
    pub fn define_pack_macros(&self, macros: &mut sunrise_shaders::Macros) {
        macros.define_renderer(self.mipmaps);
        define_device_features(macros, self.adapter.get_downlevel_capabilities().flags);
        if self.device.features().contains(wgpu::Features::SUBGROUP) {
            macros.define_subgroups();
        }
        for (name, value) in crate::mod_pipelines::pack_defines() {
            macros.define(name, value);
        }
    }
    /// How the active translated shader pack binds mod pipeline `slot`.
    pub fn pack_override_state(&self, slot: usize) -> mod_api::PackOverrideState {
        match &self.pack_post {
            Some((_, Some(post))) => {
                if post.is_mod_pipeline_bound(slot) {
                    mod_api::PackOverrideState::Bound
                } else {
                    mod_api::PackOverrideState::UnboundPack
                }
            }
            _ => mod_api::PackOverrideState::NoPack,
        }
    }
    /// Dimension and served HDR tonemap for the pending or running pack.
    pub fn shader_pack_loaded_for(&self) -> Option<(i32, Option<sunrise_shaders::Tonemap>)> {
        match &self.pack_loading {
            Some(loading) => Some((loading.dimension, loading.served)),
            None => self.pack_post.as_ref().map(|p| (p.0, self.pack_served)),
        }
    }
}

/// Dimension, label, start time, and install result returned by `Renderer::poll_shader_pack`.
pub type PackPoll = (
    i32,
    String,
    std::time::Instant,
    std::result::Result<Option<(Vec<String>, Vec<String>)>, pack_post::Refused>,
);

/// The section origins' vertex attribute (`section_instance`).
const INSTANCE_ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![5=>Float32x4];

/// Per-section terrain vertex buffers (arena vertices, section origins, optional normal stream).
fn pack_terrain_buffers() -> [Option<wgpu::VertexBufferLayout<'static>>; 3] {
    [
        Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<TerrainVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &TERRAIN_ATTRIBUTES,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: 16,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &INSTANCE_ATTRIBUTES,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: pack_atlas::NORMAL_BYTES,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &pack_atlas::NORMAL_ATTRIBUTES,
        }),
    ]
}

/// Number of `pack_terrain_buffers` bound for `draws` (3 with normal stream, 2 otherwise).
fn terrain_buffer_count(draws: pack_atlas::TerrainDraws) -> usize {
    if draws == pack_atlas::TerrainDraws::Normals {
        3
    } else {
        2
    }
}

/// Sets device-dependent feature flags (`PER_BUFFER_BLENDING`) on `macros`.
pub(crate) fn define_device_features(
    macros: &mut sunrise_shaders::Macros,
    flags: wgpu::DownlevelFlags,
) {
    macros.set_per_buffer_blending(flags.contains(wgpu::DownlevelFlags::INDEPENDENT_BLEND));
}
