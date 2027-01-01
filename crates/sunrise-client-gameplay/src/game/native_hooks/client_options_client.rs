use super::*;
use mod_api::{
    ClientAudioOptions, ClientChatOptions, ClientGraphicsOptions, ClientGuiOptions,
    ClientInputOptions, ShaderPackState,
};

/// Helpers for native mods, kept as stable as the hook points.
// Native mods use these; nothing in Sunrise does.
impl crate::game::ClientGame<'_> {
    /// The GUI scale in effect (`Window.getGuiScale`): the scale the window
    /// applies from the GUI Scale option and its size, at least 1; none on a
    /// server or when no window exists. `gui_options().gui_scale` is only the
    /// option, where 0 means automatic.
    pub(in crate::game) fn gui_scale(&self) -> Option<u32> {
        // The size the renderer applies, as the drawing code reads it: it keeps its previous
        // configuration when the window reports a size it cannot draw at.
        let framebuffer = self
            .client
            .window
            .0
            .as_ref()
            .and_then(|_| self.renderer_framebuffer());
        if let Some(frame) = framebuffer.map(|target| self.gui_frame_for(target))
            && frame.geometry().is_some()
        {
            return Some(frame.gui.scale);
        }
        resolved_gui_scale(
            framebuffer,
            self.client.settings.gui_scale,
            self.client.settings.force_unicode,
        )
    }
    /// `Window.getWidth` and `getHeight`: the window's framebuffer pixels, the size
    /// `window_resize` reports; none on a server or when no window exists.
    pub(in crate::game) fn window_size(&self) -> Option<[u32; 2]> {
        let size = self.client.window.0.as_ref()?.inner_size();
        Some([size.width, size.height])
    }
    /// A snapshot of the current graphics preferences.
    pub(in crate::game) fn graphics_options(&self) -> ClientGraphicsOptions {
        let s = &self.client.settings;
        ClientGraphicsOptions {
            fov: s.fov,
            render_distance: s.render_distance,
            simulation_distance: s.simulation_distance,
            brightness: s.gamma as f32,
            max_fps: s.max_fps,
            vsync: self.effective_vsync(),
            fullscreen: s.fullscreen,
            view_bobbing: self.effective_view_bobbing(),
            smooth_lighting: s.smooth_lighting,
            particles: s.particles,
            entity_distance: s.entity_distance as f32,
            biome_blend: s.biome_blend,
        }
    }

    /// VSync in effect: the session's (`set_session_vsync`), else the player's option.
    pub(in crate::game) fn effective_vsync(&self) -> bool {
        self.client
            .session_video
            .vsync
            .unwrap_or(self.client.settings.vsync)
    }

    /// The Clouds option in effect, as `options.txt` names it (`false`, `fast`, `true`).
    pub(in crate::game) fn effective_clouds(&self) -> &str {
        self.client
            .session_video
            .clouds
            .unwrap_or(self.client.settings.clouds.as_str())
    }

    /// `Options.enableVsync` for this session only, and the surface reconfigured at once, or,
    /// from a frame callback while `Renderer::render` has the renderer out, as soon as it is
    /// back ([`Self::apply_pending_present_mode`]).
    pub(in crate::game) fn set_session_vsync(&mut self, vsync: Option<bool>) {
        self.client.session_video.vsync = vsync;
        let vsync = self.effective_vsync();
        if let Some(renderer) = &mut self.client.renderer.0 {
            renderer.set_present_mode(vsync, self.client.settings.sunrise.present_mode);
        } else if self.client.render_snapshot.get().is_some() {
            self.client.present_mode_pending = true;
        }
    }

    /// Reconfigures the surface for a VSync change made while `Renderer::render` had the
    /// renderer out; `Game::render` calls it once the renderer is back.
    pub(in crate::game) fn apply_pending_present_mode(&mut self) {
        if !std::mem::take(&mut self.client.present_mode_pending) {
            return;
        }
        let vsync = self.effective_vsync();
        if let Some(renderer) = &mut self.client.renderer.0 {
            renderer.set_present_mode(vsync, self.client.settings.sunrise.present_mode);
        }
    }

    /// `Options.cloudStatus` for this session only.
    pub(in crate::game) fn set_session_clouds(&mut self, clouds: Option<mod_api::CloudStatus>) {
        self.client.session_video.clouds = clouds.map(|clouds| match clouds {
            mod_api::CloudStatus::Off => "false",
            mod_api::CloudStatus::Fast => "fast",
            mod_api::CloudStatus::Fancy => "true",
        });
    }

    /// View bobbing in effect: the session's (`set_session_view_bobbing`), else the player's
    /// option (`Options.bobView`).
    pub(in crate::game) fn effective_view_bobbing(&self) -> bool {
        self.client
            .session_video
            .view_bobbing
            .unwrap_or(self.client.settings.view_bobbing)
    }

    /// `Options.bobView` for this session only; the next frame's camera reads it.
    pub(in crate::game) fn set_session_view_bobbing(&mut self, view_bobbing: Option<bool>) {
        self.client.session_video.view_bobbing = view_bobbing;
    }

    /// The clouds in effect (`Options.getCloudsType`).
    pub(in crate::game) fn cloud_status(&self) -> mod_api::CloudStatus {
        match self.effective_clouds() {
            "false" => mod_api::CloudStatus::Off,
            "fast" => mod_api::CloudStatus::Fast,
            _ => mod_api::CloudStatus::Fancy,
        }
    }
    /// A snapshot of the current GUI and accessibility preferences.
    pub(in crate::game) fn gui_options(&self) -> ClientGuiOptions {
        gui_options_snapshot(&self.client.settings)
    }
    /// A snapshot of the current chat preferences.
    pub(in crate::game) fn chat_options(&self) -> ClientChatOptions {
        let s = &self.client.settings;
        ClientChatOptions {
            visibility: s.chat_visibility,
            colors: s.chat_colors,
            links: s.chat_links,
            opacity: s.chat_opacity as f32,
            scale: s.chat_scale as f32,
            width: s.chat_width as f32,
            height_focused: s.chat_height_focused as f32,
            height_unfocused: s.chat_height_unfocused as f32,
            line_spacing: s.chat_line_spacing as f32,
            delay: s.chat_delay,
        }
    }
    /// A snapshot of the current audio preferences.
    pub(in crate::game) fn audio_options(&self) -> ClientAudioOptions {
        ClientAudioOptions {
            master_volume: self.client.settings.master_volume as f32,
        }
    }
    /// A snapshot of the current input preferences.
    pub(in crate::game) fn input_options(&self) -> ClientInputOptions {
        let settings = &self.client.settings;
        ClientInputOptions {
            sensitivity: settings.sensitivity as f32,
            invert_x: settings.invert_x,
            invert_y: settings.invert_y,
            mouse_wheel_sensitivity: settings.mouse_wheel_sensitivity as f32,
            discrete_scroll: settings.discrete_scroll,
            toggle_crouch: settings.toggle_crouch,
            toggle_sprint: settings.toggle_sprint,
            auto_jump: settings.auto_jump,
            smooth_camera: self.client.smooth_camera,
        }
    }
    /// Whether a shader pack is currently loaded and active (`IrisApi.isShaderPackInUse()`).
    /// Returns `false` while the panorama shows (the title screen, waiting on a server, or a
    /// screen that asks for it) even if a loaded pack remains cached, matching the renderer,
    /// which suppresses the pack whenever `frame.title` is set.
    pub(in crate::game) fn shader_pack_active(&self, lp: &crate::game::ClientTurn) -> bool {
        match self.client.renderer.0.as_ref() {
            Some(renderer) => {
                shader_pack_in_use(self.shows_panorama(lp), renderer.shader_pack_kind())
            }
            // While `Renderer::render` has the renderer out, the frame's own state says it.
            None => self.shader_pack_state(lp).is_some(),
        }
    }
    /// The active shader pack's cloud and shadow-pass state, as the latest frame's render
    /// callbacks read it; `None` while the panorama shows even when a pack remains loaded.
    pub(in crate::game) fn shader_pack_state(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<ShaderPackState> {
        pack_state_in_view(self.shows_panorama(lp), self.client.pack_frame_state.get())
    }
    /// Whether the active shader pack bound the mod pipeline in `slot` to one of its programs.
    pub(in crate::game) fn pack_slot_bound(
        &self,
        lp: &crate::game::ClientTurn,
        slot: usize,
    ) -> bool {
        self.shader_pack_state(lp).is_some()
            && self.client.pack_frame_slots.borrow().contains(&slot)
    }
    /// How the active translated shader pack binds mod pipeline `slot`: the renderer's own answer,
    /// or while `Renderer::render` has it out, the frame snapshot's.
    pub(in crate::game) fn pack_override_state(&self, slot: usize) -> mod_api::PackOverrideState {
        if let Some(renderer) = self.client.renderer.0.as_ref() {
            return renderer.pack_override_state(slot);
        }
        if !self
            .mod_gpu()
            .is_some_and(sunrise_client_render::gfx::ModGpuResources::pack_iris)
        {
            mod_api::PackOverrideState::NoPack
        } else if self.client.pack_frame_slots.borrow().contains(&slot) {
            mod_api::PackOverrideState::Bound
        } else {
            mod_api::PackOverrideState::UnboundPack
        }
    }

    /// Read-only snapshot of the current effective user-adjustable renderer controls.
    pub(in crate::game) fn render_controls(&self) -> mod_api::RenderControlsState {
        use mod_api::{
            AntiAliasingMode, EntityCullingOption, FrameGenerationMode, FramePacingOption,
            GpuCullingOption, HdrOutputOption, LeafCullingOption, ParticleCullingOption,
            PresentModeOption, RenderControlsState, UpscalingMode,
        };
        use sunrise_client::graphics as g;

        let s = &self.client.settings.sunrise;
        let antialiasing = if s.taa {
            AntiAliasingMode::Taa
        } else if s.fxaa {
            AntiAliasingMode::Fxaa
        } else {
            AntiAliasingMode::Off
        };
        let mut out = RenderControlsState::default();
        out.sky = s.sky;
        out.fog = s.fog;
        out.weather = s.weather;
        out.animated_textures = s.animated_textures;
        out.dither_cutout_mips = s.dither_cutout_mips;
        out.resolution_scale = s.resolution_scale.clamp(50, 200) as u16;
        out.dynamic_resolution = s.dynamic_resolution;
        out.target_fps = s.target_fps.clamp(30, 240) as u16;
        out.antialiasing = antialiasing;
        out.upscaling = match s.upscaling {
            g::Upscaling::Native => UpscalingMode::Native,
            g::Upscaling::Quality => UpscalingMode::Quality,
            g::Upscaling::Balanced => UpscalingMode::Balanced,
            g::Upscaling::Performance => UpscalingMode::Performance,
            g::Upscaling::UltraPerformance => UpscalingMode::UltraPerformance,
        };
        out.upscaling_sharpness = s.upscaling_sharpness.clamp(0, 100) as u8;
        out.screenshot_quality = s.screenshot_quality.clamp(1, 8) as u8;
        out.frame_generation = match s.frame_generation {
            g::FrameGeneration::Off => FrameGenerationMode::Off,
            g::FrameGeneration::Fsr31 => FrameGenerationMode::Fsr31,
        };
        out.chunk_updates = s.chunk_updates as u16;
        out.upload_budget_kib = s.upload_budget_kib;
        out.workers = s.workers as u16;
        out.cave_culling = s.cave_culling;
        out.gpu_culling = match s.gpu_culling {
            g::GpuCullingMode::Off => GpuCullingOption::Off,
            g::GpuCullingMode::On => GpuCullingOption::On,
            g::GpuCullingMode::Auto => GpuCullingOption::Auto,
        };
        out.entity_culling = match s.entity_culling {
            g::EntityCullingMode::Off => EntityCullingOption::Off,
            g::EntityCullingMode::Synchronous => EntityCullingOption::Synchronous,
            g::EntityCullingMode::Asynchronous => EntityCullingOption::Asynchronous,
        };
        out.entity_culling_precheck = s.entity_culling_precheck as u16;
        out.particle_culling = match s.particle_culling {
            g::ParticleCullingMode::Off => ParticleCullingOption::Off,
            g::ParticleCullingMode::Synchronous => ParticleCullingOption::Synchronous,
            g::ParticleCullingMode::Asynchronous => ParticleCullingOption::Asynchronous,
        };
        out.leaf_culling = match s.leaf_culling {
            g::LeafCullingMode::Off => LeafCullingOption::Off,
            g::LeafCullingMode::Hidden => LeafCullingOption::Hidden,
            g::LeafCullingMode::Solid => LeafCullingOption::Solid,
            g::LeafCullingMode::SolidAggressive => LeafCullingOption::SolidAggressive,
            g::LeafCullingMode::Hollow => LeafCullingOption::Hollow,
        };
        out.opaque_ice = s.opaque_ice;
        out.cache_shulker_boxes = s.cache_shulker_boxes;
        out.cache_signs = s.cache_signs;
        out.cache_decorated_pots = s.cache_decorated_pots;
        out.cache_bells = s.cache_bells;
        out.cache_chests = s.cache_chests;
        out.cache_banners = s.cache_banners;
        out.cache_copper_golem_statues = s.cache_copper_golem_statues;
        out.battery_mode = s.battery;
        out.present_mode = match s.present_mode {
            g::PresentMode::Auto => PresentModeOption::Auto,
            g::PresentMode::Fifo => PresentModeOption::Fifo,
            g::PresentMode::Mailbox => PresentModeOption::Mailbox,
            g::PresentMode::Immediate => PresentModeOption::Immediate,
        };
        out.pacing = match s.pacing {
            g::Pacing::Efficient => FramePacingOption::Efficient,
            g::Pacing::Precise => FramePacingOption::Precise,
        };
        out.translucent_batching = s.translucent_batching;
        out.hdr = match s.hdr {
            g::HdrMode::Off => HdrOutputOption::Off,
            g::HdrMode::On => HdrOutputOption::On,
            g::HdrMode::Auto => HdrOutputOption::Auto,
        };
        out.hdr_smooth_gradients = s.hdr_smooth_gradients;
        out.hdr_black_level = s.hdr_black_level;
        out.hdr_peak = s.hdr_peak;
        out.hdr_paper_white = s.hdr_paper_white;
        out.hdr_ui_nits = s.hdr_ui_nits;
        out.hdr_lighting = s.hdr_lighting;
        out.dynamic_lights = self.client.settings.extras.dynamic_lights;
        out.hide_block_particles = self.client.settings.extras.hide_block_particles;
        out
    }

    /// Read-only snapshot of the active graphics device and display capabilities.
    pub(in crate::game) fn render_control_capabilities(
        &self,
    ) -> mod_api::RenderControlCapabilities {
        use mod_api::{GpuCullingSupport, RenderControlCapabilities};
        use sunrise_client::graphics as g;

        let output = self.client.chat_ui.options.effective_output();
        let mut caps = RenderControlCapabilities::default();
        caps.gpu_culling = match g::gpu_culling_offer() {
            g::GpuCullingOffer::Unsupported => GpuCullingSupport::Unsupported,
            g::GpuCullingOffer::Software => GpuCullingSupport::Software,
            g::GpuCullingOffer::OutOfMemory => GpuCullingSupport::OutOfMemory,
            g::GpuCullingOffer::Dx12 => GpuCullingSupport::Dx12,
            g::GpuCullingOffer::DeviceLost => GpuCullingSupport::DeviceLost,
            g::GpuCullingOffer::Offered => GpuCullingSupport::Offered,
        };
        caps.translucent_batching_offered = g::translucent_batching_offered();
        caps.hdr_offered = output.hdr_offered();
        caps.hdr_active = output.hdr_on();
        caps.wide_frame_supported = output.wide_frame_supported();
        caps.hdr_held = output.hdr_held();
        caps.hdr_pack_lights = output.pack_lights();
        caps
    }

    /// Apply a sparse update to user-adjustable renderer controls, persisting to
    /// `sunrise-graphics.txt` and applying live effects without overwriting `None` fields.
    pub(in crate::game) fn apply_render_controls(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        change: &mod_api::RenderControlsChange,
    ) {
        if !sunrise_client::options_ui::sunrise_extras() {
            return;
        }
        use mod_api::{
            AntiAliasingMode, EntityCullingOption, FrameGenerationMode, FramePacingOption,
            GpuCullingOption, HdrOutputOption, LeafCullingOption, ParticleCullingOption,
            PresentModeOption, UpscalingMode,
        };
        use sunrise_client::graphics as g;

        let mut dither_changed = false;
        let s = &mut self.client.settings.sunrise;
        if let Some(v) = change.sky {
            s.sky = v;
        }
        if let Some(v) = change.fog {
            s.fog = v;
        }
        if let Some(v) = change.weather {
            s.weather = v;
        }
        if let Some(v) = change.animated_textures {
            s.animated_textures = v;
        }
        if let Some(v) = change.dither_cutout_mips
            && s.dither_cutout_mips != v
        {
            s.dither_cutout_mips = v;
            dither_changed = true;
        }
        if let Some(v) = change.resolution_scale {
            s.resolution_scale = u32::from(v);
        }
        if let Some(v) = change.dynamic_resolution {
            s.dynamic_resolution = v;
        }
        if let Some(v) = change.target_fps {
            s.target_fps = u32::from(v);
        }
        if let Some(aa) = change.antialiasing {
            match aa {
                AntiAliasingMode::Off => {
                    s.fxaa = false;
                    s.taa = false;
                }
                AntiAliasingMode::Fxaa => {
                    s.fxaa = true;
                    s.taa = false;
                }
                AntiAliasingMode::Taa => {
                    s.fxaa = false;
                    s.taa = true;
                }
            }
        }
        if let Some(v) = change.upscaling {
            s.upscaling = match v {
                UpscalingMode::Native => g::Upscaling::Native,
                UpscalingMode::Quality => g::Upscaling::Quality,
                UpscalingMode::Balanced => g::Upscaling::Balanced,
                UpscalingMode::Performance => g::Upscaling::Performance,
                UpscalingMode::UltraPerformance => g::Upscaling::UltraPerformance,
            };
        }
        if let Some(v) = change.upscaling_sharpness {
            s.upscaling_sharpness = u32::from(v);
        }
        if let Some(v) = change.screenshot_quality {
            s.screenshot_quality = u32::from(v);
        }
        if let Some(v) = change.frame_generation {
            s.frame_generation = match v {
                FrameGenerationMode::Off => g::FrameGeneration::Off,
                FrameGenerationMode::Fsr31 => g::FrameGeneration::Fsr31,
            };
        }
        if let Some(v) = change.chunk_updates {
            s.chunk_updates = u32::from(v);
        }
        if let Some(v) = change.upload_budget_kib {
            s.upload_budget_kib = v;
        }
        if let Some(v) = change.workers {
            s.workers = u32::from(v);
        }
        if let Some(v) = change.cave_culling {
            s.cave_culling = v;
        }
        if let Some(v) = change.gpu_culling {
            s.gpu_culling = match v {
                GpuCullingOption::Off => g::GpuCullingMode::Off,
                GpuCullingOption::On => g::GpuCullingMode::On,
                GpuCullingOption::Auto => g::GpuCullingMode::Auto,
            };
        }
        if let Some(v) = change.entity_culling {
            s.entity_culling = match v {
                EntityCullingOption::Off => g::EntityCullingMode::Off,
                EntityCullingOption::Synchronous => g::EntityCullingMode::Synchronous,
                EntityCullingOption::Asynchronous => g::EntityCullingMode::Asynchronous,
            };
        }
        if let Some(v) = change.entity_culling_precheck {
            s.entity_culling_precheck = u32::from(v);
        }
        if let Some(v) = change.particle_culling {
            s.particle_culling = match v {
                ParticleCullingOption::Off => g::ParticleCullingMode::Off,
                ParticleCullingOption::Synchronous => g::ParticleCullingMode::Synchronous,
                ParticleCullingOption::Asynchronous => g::ParticleCullingMode::Asynchronous,
            };
        }
        if let Some(v) = change.leaf_culling {
            s.leaf_culling = match v {
                LeafCullingOption::Off => g::LeafCullingMode::Off,
                LeafCullingOption::Hidden => g::LeafCullingMode::Hidden,
                LeafCullingOption::Solid => g::LeafCullingMode::Solid,
                LeafCullingOption::SolidAggressive => g::LeafCullingMode::SolidAggressive,
                LeafCullingOption::Hollow => g::LeafCullingMode::Hollow,
            };
        }
        if let Some(v) = change.opaque_ice {
            s.opaque_ice = v;
        }
        if let Some(v) = change.cache_shulker_boxes {
            s.cache_shulker_boxes = v;
        }
        if let Some(v) = change.cache_signs {
            s.cache_signs = v;
        }
        if let Some(v) = change.cache_decorated_pots {
            s.cache_decorated_pots = v;
        }
        if let Some(v) = change.cache_bells {
            s.cache_bells = v;
        }
        if let Some(v) = change.cache_chests {
            s.cache_chests = v;
        }
        if let Some(v) = change.cache_banners {
            s.cache_banners = v;
        }
        if let Some(v) = change.cache_copper_golem_statues {
            s.cache_copper_golem_statues = v;
        }
        if let Some(v) = change.battery_mode {
            s.battery = v;
        }
        if let Some(v) = change.present_mode {
            s.present_mode = match v {
                PresentModeOption::Auto => g::PresentMode::Auto,
                PresentModeOption::Fifo => g::PresentMode::Fifo,
                PresentModeOption::Mailbox => g::PresentMode::Mailbox,
                PresentModeOption::Immediate => g::PresentMode::Immediate,
            };
        }
        if let Some(v) = change.pacing {
            s.pacing = match v {
                FramePacingOption::Efficient => g::Pacing::Efficient,
                FramePacingOption::Precise => g::Pacing::Precise,
            };
        }
        if let Some(v) = change.translucent_batching {
            s.translucent_batching = v;
        }
        if let Some(v) = change.hdr {
            s.hdr = match v {
                HdrOutputOption::Off => g::HdrMode::Off,
                HdrOutputOption::On => g::HdrMode::On,
                HdrOutputOption::Auto => g::HdrMode::Auto,
            };
        }
        if let Some(v) = change.hdr_smooth_gradients {
            s.hdr_smooth_gradients = v;
        }
        if let Some(v) = change.hdr_black_level {
            s.hdr_black_level = v;
        }
        if let Some(v) = change.hdr_peak {
            s.hdr_peak = v;
        }
        if let Some(v) = change.hdr_paper_white {
            s.hdr_paper_white = v;
        }
        if let Some(v) = change.hdr_ui_nits {
            s.hdr_ui_nits = v;
        }
        if let Some(v) = change.hdr_lighting {
            s.hdr_lighting = v;
        }
        s.normalize();

        if let Some(v) = change.dynamic_lights {
            self.client.settings.extras.dynamic_lights = v;
        }
        if let Some(v) = change.hide_block_particles {
            self.client.settings.extras.hide_block_particles = v;
        }

        if dither_changed {
            sunrise_client::mipmap::set_dither_cutouts(
                self.client.settings.sunrise.dither_cutout_mips,
            );
        }
        if self.client.screen == Screen::Mod {
            // Vanilla `OptionsSubScreen.removed` saves when the screen closes rather than on
            // every slider drag step.
            self.client.mod_settings_dirty = true;
        } else {
            self.client
                .settings
                .save(&sunrise_gameplay_common::game::options_path());
        }
        self.apply_settings(lp);
        if dither_changed {
            self.reload_packs(lp);
        }
    }

    /// Apply a sparse update to persistent vanilla video options through vanilla validation,
    /// live effects, and `options.txt` persistence without touching `None` fields.
    pub(in crate::game) fn apply_vanilla_video_options(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        change: &mod_api::VanillaVideoOptionsChange,
    ) {
        // The graphics screen's own range: Starling keeps it built in.
        let max_rd = sunrise_client::options_file::MAX_RENDER_DISTANCE;
        if let Some(rd) = change.render_distance {
            self.client
                .settings
                .set_render_distance(i32::from(rd).clamp(2, max_rd));
        }
        if self.client.screen == Screen::Mod {
            self.client.mod_settings_dirty = true;
        } else {
            self.client
                .settings
                .save(&sunrise_gameplay_common::game::options_path());
        }
        self.apply_settings(lp);
    }
}

/// Pure lifecycle rule for [`ClientGame::shader_pack_state`]: the same as `shader_pack_in_use`'s.
pub(in crate::game) fn pack_state_in_view(
    on_title_screen: bool,
    state: Option<ShaderPackState>,
) -> Option<ShaderPackState> {
    state.filter(|_| !on_title_screen)
}

/// Pure lifecycle rule for [`ClientGame::shader_pack_active`]: a loaded pack is inactive while the
/// panorama shows (the renderer suppresses it via `!frame.title` rather than dropping it when
/// leaving a world).
pub(in crate::game) fn shader_pack_in_use(
    on_title_screen: bool,
    loaded_pack: Option<&str>,
) -> bool {
    !on_title_screen && loaded_pack.is_some()
}

/// Convert live client settings into the API-owned GUI snapshot.
pub(in crate::game) fn gui_options_snapshot(
    s: &sunrise_client::settings::Settings,
) -> ClientGuiOptions {
    ClientGuiOptions {
        gui_scale: s.gui_scale,
        attack_indicator: s.attack_indicator,
        main_hand_left: s.main_hand_left,
        reduced_debug_info: s.reduced_debug_info,
        advanced_item_tooltips: s.file.bool("advancedItemTooltips"),
        high_contrast: s.high_contrast,
        show_subtitles: s.show_subtitles,
        notification_display_time: s.notification_display_time as f32,
        text_background_opacity: s.text_background_opacity as f32,
        background_for_chat_only: s.file.bool("backgroundForChatOnly"),
        menu_blur: s.menu_blur,
        screen_effect_scale: s.file.double("screenEffectScale") as f32,
        // The factor the engine's own hurt tilt reads (`fov.rs`, `bob_hurt`).
        damage_tilt_strength: s.file.double("damageTiltStrength"),
    }
}

/// `Window.getGuiScale` for a framebuffer (`None` without a window): the
/// window's own GUI scale resolution, the same one it draws with.
pub(in crate::game) fn resolved_gui_scale(
    framebuffer: Option<[u32; 2]>,
    gui_scale: u32,
    unicode: bool,
) -> Option<u32> {
    framebuffer.map(|size| {
        sunrise_client::window::GuiFrame::new(size, gui_scale, unicode)
            .gui
            .scale
    })
}
