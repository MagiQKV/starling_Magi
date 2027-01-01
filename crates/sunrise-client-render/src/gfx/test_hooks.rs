//! What tests of the game's shader pack loader and frames read from, or set on, a real renderer
//! (behind the `test-support` feature, which `sunrise-client`'s and `sunrise-client-lib`'s tests
//! and `sunrise-parity-fixtures` enable): one struct on the renderer ([`TestHooks`],
//! `Renderer::test_hooks`), and the read-only views of the renderer and a screenshot they need.

use super::{PackBuildWatch, PendingScreenshot, Renderer};
use std::sync::Arc;
use winit::window::Window;

/// Fault-injection modes for `Renderer::load_shader_pack` in tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderPackBuildTestMode {
    Immediate,
    Refuse,
    SpawnFailure,
}

/// The renderer's test seams, kept apart from its own state.
#[derive(Debug, Default)]
pub struct TestHooks {
    /// Whether the last real frame ran Sunrise's tone curve (`sunrise_tone_curve`).
    pub tone_curve_ran: bool,
    /// How many shader pack builds `load_shader_pack` started.
    pub pack_loads: u64,
    /// Every scaled world target fails, as one out of video memory does, so the world draws at
    /// the window's size without a shader pack's passes (`world_post::Post::prepare`'s
    /// fallback).
    pub fail_scaled_targets: bool,
    /// What the game's last load of the pick logged about its `shaders.properties`.
    pub loaded_log: Vec<String>,
    /// One-shot fault or sync override for the next `load_shader_pack` call.
    pub shader_pack_build_test_mode: Option<ShaderPackBuildTestMode>,
}

impl TestHooks {
    /// Whether this frame's world has no scaled target ([`TestHooks::fail_scaled_targets`]),
    /// checked before `world_post::Post::prepare` would make one: `post`'s target is then
    /// dropped as `prepare`'s out-of-memory fallback drops it, and `prepare` isn't called.
    pub(super) fn fail_scaled_target(&self, post: &mut super::world_post::Post) -> bool {
        if self.fail_scaled_targets {
            post.drop_target();
        }
        self.fail_scaled_targets
    }
}

impl Renderer {
    /// Whether a pack `load_shader_pack` started is still building (`poll_shader_pack` has
    /// nothing to run yet).
    pub fn shader_pack_building(&self) -> bool {
        self.pack_loading.as_ref().is_some_and(|l| !l.is_finished())
    }
    pub fn set_shader_pack_build_test_mode(&mut self, mode: ShaderPackBuildTestMode) {
        self.test_hooks.shader_pack_build_test_mode = Some(mode);
    }
    pub fn shader_pack_inputs_for_test(
        &self,
    ) -> (
        bool,
        Option<bool>,
        Vec<u16>,
        super::pack_atlas::TerrainBindings,
        super::pack_atlas::TerrainDraws,
    ) {
        (
            self.separate_ao,
            self.pack_atlas.as_ref().map(|atlas| atlas.separate_ao),
            self.pack_lava_layers.clone(),
            self.pack_terrain_bindings,
            self.pack_terrain_draws(),
        )
    }
    pub fn wait_shader_pack_build_for_test(&mut self) {
        let loading = self.pack_loading.as_mut().expect("a pending GPU build");
        if let Some(thread) = loading.thread.take() {
            loading.ready = Some(Box::new(thread.join()));
        }
    }
    /// This renderer's pack builds as they run and end, and the gate that holds them
    /// (`PackBuildWatch`); it keeps counting once the renderer is gone.
    pub fn pack_build_watch(&self) -> PackBuildWatch {
        self.retired_pack_builds.watch.clone()
    }
    /// The window this renderer draws to.
    pub fn window(&self) -> &Arc<Window> {
        &self.window
    }
    /// The device reads as lost from now on, as after the backend reports it.
    pub fn lose_device(&self) {
        self.device_lost
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl PendingScreenshot {
    /// The HDR10 copy's size and pixels (16-bit RGB, big-endian PQ codes), when the frame had
    /// one.
    pub fn hdr_pixels(&self) -> Option<([u32; 2], &[u8])> {
        self.hdr.as_ref().map(|h| (h.size, h.pixels.as_slice()))
    }
}
