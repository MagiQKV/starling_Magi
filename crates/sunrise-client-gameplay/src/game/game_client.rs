use crate::game::client_side::entity_culling::living_render_edge;
use crate::game::client_side::key_codes::{glfw_button, glfw_modifiers};
use crate::game::client_side::minecarts_client::CART_EDGE;
use crate::game::client_side::replica_effects::{
    VisualState, avatar_offset, display_fire_animation, sampled_once, shadow_offset, shadow_style,
};
use crate::game::client_side::replicas::ReplicaColumn;
use crate::game::client_side::{FrameScratch, context_menu, input_trace};
use crate::game::client_side::{
    creative_shift::CREATIVE_SHIFT, hud_room, starling::MOBILE_PLATFORM,
};
use crate::game::event_loop::EventLoopCtl;
use crate::game::loading_window::{build_renderer, loading_frame};
use crate::game::motion_ids::motion_block_entity;
use crate::game::subtitles::{Subtitles, in_game_ui, subtitles};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use sunrise_client::held::Source;
use sunrise_client::{
    block_entity_render::{
        self, CacheOptions, Scene as BlockEntityScene, StaticCacheFrameStats, StaticSectionSnapshot,
    },
    gfx::{Frame, Renderer},
    graphics::EntityCullingMode,
    hud::HudBatch,
    hud_layout, hud_overlays,
    mesher::Vertex,
    title::Action,
};
use sunrise_client_gameplay::{frame_autotune, hud_gates::debug_crosshair_drawn};
use sunrise_client_render::block_entity_reach::Reach;
use sunrise_core::{geometry::Aabb, position::BlockPos};
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_game_data::Result;
use sunrise_items::blocks::Fluid;
use sunrise_level::spans::startup;
use sunrise_level::{containers::BlockEntity, spans};
use sunrise_sim::store::classes_generated::kind_spec;
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;
use sunrise_world::{level::LevelEvent, registry::BlockStateId};
use winit::{
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    keyboard::{KeyCode, PhysicalKey},
};
use {crate::game::*, sunrise_gameplay_common::game::*};

/// Window key parts used by IME and preset editor dispatch.
pub struct WindowKeyInput<'a> {
    pub physical: PhysicalKey,
    pub state: ElementState,
    pub repeat: bool,
    pub text: Option<&'a str>,
    pub shortcut: Option<sunrise_client::clipboard::EditShortcut>,
}

impl crate::game::ClientGame<'_> {
    /// Client-side water splash particles for a dropped item (`side_apply_item_splash`).
    pub(in crate::game) fn client_apply_item_splash(
        &mut self,
        splash: sunrise_sim::entities::ItemSplash,
    ) {
        use sunrise_sim::entities::ItemSplash;
        if let ItemSplash::Particle {
            bubble,
            at,
            velocity,
        } = splash
        {
            use sunrise_level::particle_options::{ParticleOptions, ParticleType};
            let kind = if bubble {
                ParticleType::Bubble
            } else {
                ParticleType::Splash
            };
            self.client
                .particles
                .0
                .add(&ParticleOptions::simple(kind), at, velocity);
        }
    }
    /// Client-side block entity NBT for adventure predicates (`side_block_entity_nbt`).
    pub(in crate::game) fn client_block_entity_nbt(
        &self,
        lp: &crate::game::ClientTurn,
        pos: [i32; 3],
    ) -> Option<sunrise_core::nbt::Tag> {
        if let Some(tag) = self.common.pot_data(&lp.common, pos) {
            return Some(tag);
        }
        let key = (pos[0], pos[1], pos[2]);
        let entity = lp.common.lv.world.block_entities.get(&key)?;
        let block = self.common.data_block_name(&lp.common, pos);
        Some(self.client_encode_live_block_entity(key, entity, &block))
    }
    /// Send a control-socket command through the client chat path (`side_send_chat_command`).
    pub(in crate::game) fn client_send_chat_command(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        command: &str,
    ) {
        self.send_signed_chat_input(lp, command);
    }
    /// Clear shared entity lists, client particles, remote mirrors, and render caches.
    pub(in crate::game) fn client_clear_entities(&mut self, lp: &mut crate::game::ClientTurn) {
        self.common.clear_shared_entities(&mut lp.common);
        self.clear_client_particles();
        self.clear_remote_objects(lp);
        self.clear_remote_projectiles(lp);
        self.client_clear_render_caches();
    }
    /// How far the block entity of a block state is drawn (its `BlockEntityRenderer`'s reach), and
    /// whether entity culling may hide it (the end portal and gateway never are), by state id,
    /// resolved once: every block entity draw and the frame's block entity selection ask.
    pub(in crate::game) fn block_entity_reach_entry(&self, state: u32) -> (Reach, bool) {
        let table = self.client.block_entity_reach.get_or_init(|| {
            self.common
                .res
                .facts()
                .states
                .iter()
                .map(|state| {
                    let unculled = matches!(
                        &*state.name,
                        "minecraft:end_gateway" | "minecraft:end_portal"
                    );
                    (Reach::of(&state.name), unculled)
                })
                .collect()
        });
        // A state the registry lacks has air's facts (`BlockFacts::get`).
        table
            .get(state as usize)
            .copied()
            .unwrap_or((Reach::Default, false))
    }
    /// `Camera.setRotation`: the camera's orientation, turned round in
    /// third-person front view.
    pub(crate) fn camera_orientation(&self, lp: &crate::game::ClientTurn) -> glam::Quat {
        use sunrise_level::camera_math::CameraType::FirstPerson;
        match self.client.posed_rotation {
            Some((yaw, pitch, roll)) => camera_rotation_rolled(FirstPerson, yaw, pitch, roll),
            None => camera_rotation(
                self.client.camera_type,
                lp.common.pl.yaw,
                lp.common.pl.pitch,
            ),
        }
    }
    /// `AbstractCandleBlock.extinguish`: the smoke from each wick, at the
    /// block's `getParticleOffsets` (sixteenths of a block), rising 0.1.
    pub(in crate::game) fn candle_smoke(&mut self, pos: [i32; 3], state: BlockStateId) {
        use sunrise_level::particle_options::{ParticleOptions, ParticleType};
        let candles = self
            .common
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("candles")?.parse::<usize>().ok());
        let offsets = sunrise_gameplay_common::game::CommonGame::candle_offsets(
            &self.common.res.facts().get(state).name,
            candles,
        );
        for o in offsets {
            self.client.particles.0.add(
                &ParticleOptions::simple(ParticleType::Smoke),
                [
                    f64::from(pos[0]) + f64::from(o[0]) / 16.0,
                    f64::from(pos[1]) + f64::from(o[1]) / 16.0,
                    f64::from(pos[2]) + f64::from(o[2]) / 16.0,
                ],
                // AbstractCandleBlock.extinguish: ySpeed 0.1F, widened.
                [0.0, f64::from(0.1_f32), 0.0],
            );
        }
    }
    #[inline(always)]
    pub(in crate::game) fn clear_entities_client_render_caches(&mut self) {
        self.client.entity_vertices.clear();
        self.client.see_through_vertices.clear();
        self.client.glowing_vertices.get_mut().clear();
        self.client.shadow_only_vertices.get_mut().clear();
        self.client.entity_spans.borrow_mut().clear();
        self.client.entity_motion.borrow_mut().clear();
        self.client.entity_motion_posed.borrow_mut().clear();
        self.client
            .skin_models
            .0
            .borrow_mut()
            .restart(&mut self.client.skin_frame.borrow_mut());
        self.client.skin_frame.borrow_mut().clear_draws();
    }
    #[inline(always)]
    pub(in crate::game) fn clear_entities_client_transient_blocks(&mut self) {
        self.client.transient_blocks.clear();
    }
    #[inline(always)]
    pub(in crate::game) fn client_clear_render_caches(&mut self) {
        self.clear_entities_client_transient_blocks();
        self.clear_entities_client_render_caches();
    }
    /// Reject obsolete mesh entries even if an old asynchronous upload arrives after a move.
    pub(in crate::game) fn live_block_entity_render(
        &self,
        lp: &crate::game::ClientTurn,
        pos: [i32; 3],
        state: u32,
    ) -> bool {
        lp.common.lv.world.block(pos[0], pos[1], pos[2]).0 == state
            && self.client_res().block_entity_render().renders(state)
    }
    /// Route a winit key event and its text independently (`KeyboardHandler.charTyped`).
    pub fn dispatch_window_keyboard(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        key: Option<KeyCode>,
        pressed: bool,
        repeat: bool,
        shortcut: Option<sunrise_client::clipboard::EditShortcut>,
        text: Option<&str>,
    ) -> Result<()> {
        if !self.context_menu_key_active() {
            self.dispatch_window_keyboard_as::<false>(
                lp, event_loop, key, pressed, repeat, shortcut, text,
            )
        } else {
            self.dispatch_window_keyboard_as::<true>(
                lp, event_loop, key, pressed, repeat, shortcut, text,
            )
        }
    }

    #[inline(always)]
    fn dispatch_window_keyboard_as<const MENU: bool>(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        key: Option<KeyCode>,
        pressed: bool,
        repeat: bool,
        shortcut: Option<sunrise_client::clipboard::EditShortcut>,
        text: Option<&str>,
    ) -> Result<()> {
        // A screenshot is a window shortcut: vanilla takes it before a screen or a

        // text box consumes the key (`Minecraft.handleGlobalKeyPress`), so check it

        // here, on the raw key, before the screen or any mapping sees it. This is

        // the funnel for window and injected keys alike; the agent path checks it

        // on its own entry point, and the mapped-key dispatcher must not check it

        // again, or a key bound to two mappings would queue two screenshots.
        if pressed && key.is_some_and(|k| self.screenshot_shortcut(k, repeat)) {
            return Ok(());
        }
        let has_screen = self.observed_screen_view(lp).is_some();
        let menu_blocking = MENU
            && (self.context_menu_open(lp)
                || key.is_some_and(|k| self.context_menu_owns_key(Source::Keyboard, k)));
        if let Some(key) = key
            && !self.dispatch_screen_key_as::<MENU>(
                lp,
                event_loop,
                key,
                pressed,
                repeat,
                shortcut,
                Source::Keyboard,
            )?
            && !self.key_press_canceled(lp, key, pressed, repeat)
        {
            self.native_panel_key_event(lp, key, pressed, repeat);
            self.mapped_key_event(lp, key, pressed, repeat)?;
        }
        // A key callback can open a menu before GLFW's character event.
        if pressed && has_screen && !menu_blocking && !self.context_menu_open(lp) {
            self.settle_title_mode(lp);
            self.screen_chars_typed(lp, text);
        }
        Ok(())
    }
    /// `FallingBlockRenderer` for the falling blocks of `run`, drawn with their baked model.
    pub(in crate::game) fn falling_geometry(
        &self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        setup: &FallingSetup<'_>,
        run: &[sunrise_sim::store::key::EntityKey],
        out: &mut Vec<Vertex>,
    ) {
        let FallingSetup {
            view: falling_view,
            forward: falling_forward,
        } = *setup;
        let tables = &self.client.client_pack.context.mesh.tables;
        for &key in run {
            let Some(base) = self.client.replica_store.base(key) else {
                continue;
            };
            let (id, position) = (base.id.get(), base.position());
            let Some(f) = lp.common.lv.bodies.falling.get(key) else {
                continue;
            };
            if self.hides_as_camera(lp, id) {
                continue;
            }
            let previous = self
                .client
                .replicas
                .live_pose(key)
                .map_or(position, |pose| pose.old_pos);
            let [dx, dy, dz] = tables
                .offset(
                    f.state,
                    position.x.floor() as i32,
                    position.z.floor() as i32,
                )
                .unwrap_or([0.0; 3]);
            let p = glam::DVec3::new(
                previous.x + (position.x - previous.x) * alpha - 0.5 + dx,
                previous.y + (position.y - previous.y) * alpha + dy,
                previous.z + (position.z - previous.z) * alpha - 0.5 + dz,
            ) - camera;
            let o = p.as_vec3();
            // Only rear-origin models pay for the envelope/depth check before full frustum culling.
            if falling_forward.dot(o) < 0.0
                && falling_view.is_some_and(|view| {
                    self.client
                        .client_pack
                        .render
                        .model_catalog
                        .render_bounds(f.state)
                        .is_some_and(|[lo, hi]| {
                            let lo = glam::Vec3::from_array(lo) + o;
                            let hi = glam::Vec3::from_array(hi) + o;
                            let magnitude = o
                                .abs()
                                .max_element()
                                .max(lo.abs().max_element())
                                .max(hi.abs().max_element());
                            let padding =
                                glam::Vec3::splat(1.0e-4 + magnitude * f32::EPSILON * 4.0);
                            !view.intersects_depth(lo - padding, hi + padding)
                        })
                })
            {
                continue;
            }
            // `FallingBlockEntity.blockPosition()`: the cell its feet are in.
            let (x, y, z) = (
                position.x.floor() as i32,
                position.y.floor() as i32,
                position.z.floor() as i32,
            );
            if !sunrise_gameplay_common::game::falling_block_visible(
                f.state,
                lp.common.lv.world.block(x, y, z),
            ) {
                continue;
            }
            let Some((_, tint)) = self.falling_block_face_sprite(f.state) else {
                continue;
            };
            let (age, rotation) = (f.age, f.rotation);
            self.run_stock_render_state_modifiers(lp, "minecraft:falling_block", id, || {
                let partial = alpha as f32;
                let at = [
                    previous.x + (position.x - previous.x) * alpha,
                    previous.y + (position.y - previous.y) * alpha,
                    previous.z + (position.z - previous.z) * alpha,
                ];
                super::client_side::native_render_state_modifiers::basic_entity_render_state(
                    id,
                    partial,
                    age as f32 + partial,
                    rotation[0],
                    rotation[1],
                    at,
                    [0.98, 0.98],
                    0.98 * 0.85,
                    camera,
                )
            });
            let Some(f) = lp.common.lv.bodies.falling.get(key) else {
                continue;
            };
            let light = lp.common.lv.world.light(x, y + 1, z);
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let start = out.len();
            self.mark_motion(
                start,
                sunrise_gameplay_common::game::MOTION_OBJECT | u64::from(id),
            );
            self.falling_model_vertices(f.state, f.start_pos, o, packed, out);
            let tint = sunrise_client::mobs::render::abgr(tint);
            for vertex in &mut out[start..] {
                vertex.color = sunrise_client::hud_layout::multiply(vertex.color, tint);
            }
        }
    }
    #[inline(always)]
    pub fn renderer_gui_frame(&self) -> Option<sunrise_client::window::GuiFrame> {
        let renderer = self.client.renderer.0.as_ref()?;
        Some(self.gui_frame_for([renderer.config.width, renderer.config.height]))
    }

    /// [`Self::renderer_gui_frame`] over the whole window.
    pub fn renderer_full_gui_frame(&self) -> Option<sunrise_client::window::GuiFrame> {
        let renderer = self.client.renderer.0.as_ref()?;
        Some(self.full_gui_frame_for([renderer.config.width, renderer.config.height]))
    }

    /// The window's own frame, what is drawn in; Starling: [`Self::gui_frame_for`] is the menus'
    /// within it.
    #[inline(always)]
    pub fn full_gui_frame_for(&self, framebuffer: [u32; 2]) -> sunrise_client::window::GuiFrame {
        if self.client.renderer.0.is_none()
            && let Some(frame) = self
                .client
                .render_snapshot
                .get()
                .and_then(|snapshot| snapshot.gui_frame)
                .filter(|frame| frame.target == framebuffer)
        {
            return frame;
        }
        let insets = self
            .client
            .gui_safe_area
            .filter(|(target, _)| *target == framebuffer)
            .map(|(_, insets)| insets);
        self.client
            .settings
            .gui_frame_with_insets(framebuffer, insets)
    }

    /// The frame the menus are laid out and hit-tested in. Starling: on a phone, their safe area
    /// (`interface_insets`), whose origin `interface_origin` holds; the window's elsewhere.
    #[inline(always)]
    pub fn gui_frame_for(&self, framebuffer: [u32; 2]) -> sunrise_client::window::GuiFrame {
        self.interface_frame(self.full_gui_frame_for(framebuffer))
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn sample_gui_safe_area(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let before = self.renderer_gui_frame().and_then(|frame| frame.geometry());
        self.client.gui_safe_area = self.client.renderer.0.as_ref().and_then(|renderer| {
            let target = [renderer.config.width, renderer.config.height];
            sunrise_hooks::engine::safe_area(target)
                .filter(|insets| insets.edges() != [0; 4])
                .map(|insets| (target, insets))
        });
        if before != self.renderer_gui_frame().and_then(|frame| frame.geometry()) {
            self.refresh_window_cursor();
            self.notify_window_resize(lp);
        }
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn pointer_in_gui_margin(&self) -> bool {
        self.client.gui_safe_area.is_some()
            && !self.client.captured
            && self.renderer_gui_frame().is_some_and(|frame| {
                self.project_window_cursor_in(frame)
                    .is_some_and(|pointer| !frame.contains(pointer.subpixel()))
            })
    }
    pub fn pointer_projection(
        &self,
        framebuffer: [u32; 2],
    ) -> sunrise_client::window::PointerProjection {
        use sunrise_client::window::PointerProjection;
        PointerProjection::new(
            self.full_gui_frame_for(framebuffer)
                .with_pointer_space(self.pointer_space(framebuffer)),
        )
    }
    pub(in crate::game) fn render_frame(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<bool> {
        self.render_with_hooks(lp, |renderer, frame, hooks| {
            sunrise_level::spans::time("renderer", || renderer.render(frame, hooks))
        })
    }
    /// Extract every particle group after the frame's entity, screen and hand callbacks.
    /// Item model callbacks can clear during extraction too: roll back only this tail of
    /// geometry (including GPU jobs and outlines), never the frame's ordinary entities.
    pub fn client_particle_geometry(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        fov_degrees: f32,
        providers: Option<(
            &sunrise_client::particles::ParticleCullView,
            &mut sunrise_client::particles::ParticleQuads,
        )>,
        out: &mut Vec<Vertex>,
    ) {
        self.apply_mod_particle_clear();
        // The packs' GPU particle records draw here too (a type without a shader the
        // renderer draws), and aren't in the native count.
        if self.client_particle_count() == 0 && self.client.particles.0.polytone_gpu_records() == 0
        {
            return;
        }
        let first = out.len();
        let skin = self.client.skin_frame.borrow().mark();
        let outline_jobs = self.client.skin_frame.borrow().outline_jobs.len();
        let outline_vertices = self.client.skin_frame.borrow().outline_vertices;
        let spans = self.client.entity_spans.borrow().len();
        let motion = self.client.entity_motion.borrow().len();
        let glowing = self.client.glowing_vertices.borrow().len();
        self.mark_motion(out.len(), 0);
        // Particles (ParticleEngine.extract): camera-facing quads.
        self.mark_stage(out.len(), "PARTICLES");
        let world = &lp.common.lv.world;
        let particle_mode = self.client.settings.sunrise.particle_culling;
        let mut providers = providers;
        if particle_mode == sunrise_client::graphics::ParticleCullingMode::Off {
            self.client.particles.0.render_world(
                camera,
                self.particle_rotation(),
                alpha as f32,
                providers
                    .as_mut()
                    .map(|(view, quads)| (*view, &mut **quads)),
                None,
                &|b| world.light(b[0], b[1], b[2]),
                out,
            );
        } else {
            let frustum = self.client.view_frustum;
            let pixel_focal_length = self.client.renderer.0.as_ref().map_or(0.0, |renderer| {
                let tangent = (f64::from(fov_degrees).to_radians() * 0.5).tan(); // java-math: renderer focal length, not a vanilla method
                if tangent.is_finite() && tangent > 0.0 {
                    (f64::from(renderer.config.height.max(1)) / (2.0 * tangent)) as f32
                } else {
                    0.0
                }
            });
            {
                let mut particle_culling = self.particle_occlusion_context(lp, camera);
                self.client.particles.0.render_world(
                    camera,
                    self.particle_rotation(),
                    alpha as f32,
                    providers
                        .as_mut()
                        .map(|(view, quads)| (*view, &mut **quads)),
                    Some(sunrise_client::particles::ParticleWorldCull {
                        pixel_focal_length,
                        frustum: frustum.as_ref(),
                        occluded: &mut |min, max| particle_culling.hidden(min, max),
                    }),
                    &|b| world.light(b[0], b[1], b[2]),
                    out,
                );
            }
            self.finish_async_particle_culling(lp);
        }
        self.mark_entity(out.len(), "minecraft:item");
        self.pickup_item_geometry(lp, camera, alpha, out);
        self.mark_motion(out.len(), 0);
        self.pickup_arrow_geometry(lp, camera, alpha, out);
        self.mark_entity(out.len(), "minecraft:trident");
        self.pickup_trident_geometry(lp, camera, alpha, out);
        self.mark_entity(out.len(), "minecraft:experience_orb");
        // ItemPickupParticle: the render state extracted at partial tick 1.
        let taken = self
            .client
            .pickups
            .0
            .live
            .iter()
            .filter_map(|p| match &p.taken {
                pickups::Taken::Orb(o) => Some((
                    &**o,
                    crate::game::client_side::world_ops_client::OrbPlace {
                        id: p.wire,
                        pos: p.pose.pos,
                        rotation: [p.pose.yaw, p.pose.pitch],
                    },
                    pickups::position(p, alpha),
                    1.0,
                )),
                _ => None,
            });
        let frame = self.orb_frame(lp);
        self.orb_geometry(lp, camera, &frame, taken, None, out);
        self.elder_apparition_geometry(lp, alpha, out);
        if self.client.mod_clear_particles.get() {
            self.apply_mod_particle_clear();
            out.truncate(first);
            if let Some((_, quads)) = providers {
                quads.clear();
            }
            {
                let mut frame = self.client.skin_frame.borrow_mut();
                frame.truncate(skin);
                frame.outline_jobs.truncate(outline_jobs);
                frame.outline_vertices = outline_vertices;
            }
            self.client.entity_spans.borrow_mut().truncate(spans);
            self.client.entity_motion.borrow_mut().truncate(motion);
            self.client.glowing_vertices.borrow_mut().truncate(glowing);
            return;
        }
        self.mark_motion(out.len(), 0);
        self.mark_stage(out.len(), "NONE");
    }
    pub fn close_container_client(&mut self, lp: &mut crate::game::ClientTurn) {
        self.clear_container_screen_state(lp);
        self.remote_close_container(lp);
    }

    pub(in crate::game) fn clear_container_screen_state(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        assert!(
            !self.is_logical_server(),
            "close_container_client called on Server role"
        );
        self.clear_screen_focus();
        self.mod_browser_closed();
        self.reset_inventory_clicks();
        self.close_station_client(lp);
        self.mount_closed();
        self.client.recipe_ui.0.reset_screen();
    }
    /// Shared window/socket ScreenEvent Pre → the captured screen → cancellable Post.
    /// A declined event is never offered to a replacement screen or its bindings.
    pub fn dispatch_screen_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        shortcut: Option<sunrise_client::clipboard::EditShortcut>,
        source: Source,
    ) -> Result<bool> {
        if !self.context_menu_key_active() {
            self.dispatch_screen_key_as::<false>(
                lp, event_loop, key, pressed, repeat, shortcut, source,
            )
        } else {
            self.dispatch_screen_key_as::<true>(
                lp, event_loop, key, pressed, repeat, shortcut, source,
            )
        }
    }

    #[inline(always)]
    fn dispatch_screen_key_as<const MENU: bool>(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        shortcut: Option<sunrise_client::clipboard::EditShortcut>,
        source: Source,
    ) -> Result<bool> {
        if MENU && self.context_menu_key_event(lp, source, key, pressed, repeat) {
            return Ok(true);
        }
        let instance = self.client.screen_state.0.screen_instance;
        let receiver = self.observed_input_screen(lp);
        let canceled = if pressed {
            self.screen_key_pressed_on(lp, receiver.as_ref(), key, repeat)
        } else {
            self.screen_key_released_on(lp, receiver.as_ref(), key)
        };
        if canceled {
            if !pressed && source == Source::Keyboard {
                // Cleanup a physical release without dispatching it to another screen.
                self.remove_device_key(&key);
                self.mapped_key_event(lp, key, false, false)?;
            }
            return Ok(true);
        }
        if self.client.screen_state.0.screen_instance == instance
            && self.screen_key_response(lp, event_loop, key, pressed, repeat, shortcut)?
        {
            return Ok(true);
        }
        let post_canceled = self.screen_key_post_on(lp, receiver.as_ref(), key, pressed, repeat);
        Ok(post_canceled
            || self.client.screen_state.0.screen_instance != instance
            || (pressed
                && ((receiver.is_some() && self.context_menu_open(lp))
                    || self.mounted_widget_captures_input()
                    || self.observed_overlay_now().is_some()
                    || self.title_input_active()
                    || matches!(
                        self.client.screen,
                        Screen::Chat
                            | Screen::Options
                            | Screen::Social
                            | Screen::WorldOptions
                            | Screen::CommandBlock
                            | Screen::BlockEditor
                            | Screen::DebugOptions
                            | Screen::DemoIntro
                            | Screen::Win
                    ))))
    }
    /// Dispatch a window key through IME, the window's shortcuts and overlays, then any bound
    /// preset editor. `true` means no further screen or gameplay handling is needed.
    pub fn dispatch_window_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        input: WindowKeyInput<'_>,
        before_screen: impl FnOnce(&mut Self, &mut crate::game::ClientTurn) -> bool,
    ) -> bool {
        let pressed = input.state == ElementState::Pressed;
        if let PhysicalKey::Code(key) = input.physical {
            if pressed {
                // Only a press that finds no field focused can open one.
                let text = input.text.filter(|_| {
                    self.preset_editor_title(lp).is_none() && !self.text_field_focused(lp)
                });
                self.client.held_key_text.pressed(key, text);
            } else {
                self.client.held_key_text.released(key);
            }
        }
        // The OS consumes composing keys before they can reach a screen or a shortcut.
        if (pressed && self.ime_suppresses_key(lp)) || before_screen(self, lp) {
            return true;
        }
        let key = match input.physical {
            PhysicalKey::Code(key) => Some(key),
            PhysicalKey::Unidentified(_) => None,
        };
        if let Err(error) = self.dispatch_window_keyboard(
            lp,
            event_loop,
            key,
            pressed,
            input.repeat,
            input.shortcut,
            input.text,
        ) {
            self.common.error = Some(error);
            event_loop.exit();
        }
        true
    }
    /// The local player's own body as one render observation; its previous rotation stays with its model, so the turn's is used.
    pub(in crate::game::client_side) fn own_visual_state(
        &self,
        lp: &crate::game::ClientTurn,
        p: &sunrise_sim::motion::PlayerMotion,
        alpha: f64,
    ) -> VisualState {
        let (yaw, pitch) = (lp.common.pl.yaw, lp.common.pl.pitch);
        let old = sunrise_sim::mobs::OldLiving {
            pos: self.common.previous_position,
            yaw,
            pitch,
            head_yaw: yaw,
            body_yaw: yaw,
        };
        let crouching = p.pose == sunrise_sim::pose::Pose::Crouching;
        let passenger = self
            .client
            .replicas
            .local()
            .map_or(Vec3::ZERO, |(key, _)| self.renderer_offset(key, alpha));
        VisualState {
            scale: p.scale,
            spectator: p.spectator,
            invisible: self.own_invisible(lp),
            fire_immune: p.mod_fire_immune,
            fire_ticks: p.fire_ticks,
            shared_on_fire: self.client.remote.as_ref().is_some_and(|r| r.own_on_fire),
            render_offset: avatar_offset(
                mod_api::__private::entity_types::PLAYER,
                p.scale,
                crouching,
            )
            .add_vector(passenger),
            ..VisualState::detached(p.position, old)
        }
    }
    /// `AbstractMinecartRenderer.getRenderOffset`: a new-render cart's sampled lerp position minus its interpolated one.
    pub(in crate::game::client_side) fn cart_render_offset(
        &self,
        key: EntityKey,
        alpha: f64,
    ) -> Option<Vec3> {
        let base = self.client.replica_store.base(key)?;
        if kind_spec(base.kind)?.family != Family::Cart {
            return None;
        }
        let old = self.client.replicas.old_living(key)?;
        let (p, _, _) = self.remote_minecart_lerp(base.id.get(), alpha as f32)?;
        let at = old.pos.lerp(base.position(), alpha);
        Some(Vec3::new(p[0] - at.x, p[1] - at.y, p[2] - at.z))
    }
    /// `EntityRenderer.getRenderOffset` plus the riding cart's `passengerOffset` of a mob this frame: sampled on first use, then shared by its model, layers, shadow and flames.
    pub(in crate::game) fn mob_render_offset(
        &self,
        m: &sunrise_sim::mobs::Mob,
        base: &sunrise_sim::store::base::EntityBase,
        alpha: f32,
    ) -> glam::DVec3 {
        let key = base.key();
        sampled_once(&mut self.client.mob_offsets.borrow_mut(), key, || {
            mob_offset_with_carts(
                m.species(),
                sunrise_client::mobs::render::sample_render_offset(m, base, alpha),
                || self.renderer_offset(key, f64::from(alpha)),
            )
        })
    }
    /// [`Self::mob_render_offset`] as a world vector, for the shadow and flame submissions.
    pub(in crate::game) fn mob_offset(
        &self,
        m: &sunrise_sim::mobs::Mob,
        base: &sunrise_sim::store::base::EntityBase,
        alpha: f64,
    ) -> Vec3 {
        let own = self.mob_render_offset(m, base, alpha as f32);
        Vec3::new(own.x, own.y, own.z)
    }
    /// `EntityRenderer.getRenderOffset` shared by every kind: a cart's own lerp offset plus the vehicle cart's for a passenger.
    pub(in crate::game::client_side) fn renderer_offset(&self, key: EntityKey, alpha: f64) -> Vec3 {
        let own = self.cart_render_offset(key, alpha);
        let vehicle = self
            .client
            .replica_store
            .view()
            .riding()
            .vehicle_of(ClientOccupant(key))
            .and_then(|vehicle| self.cart_render_offset(vehicle.key(), alpha));
        [own, vehicle]
            .into_iter()
            .flatten()
            .fold(Vec3::ZERO, Vec3::add_vector)
    }
    /// ItemEntityRenderer: items bob and spin; blocks render as small cubes.
    pub fn entity_geometry(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        billboard_frustum: Option<sunrise_client::gfx::JoinedFrusta>,
        out: Vec<Vertex>,
        additive: &mut Vec<Vertex>,
    ) -> (
        Vec<Vertex>,
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
    ) {
        self.client.mob_offsets.get_mut().clear();
        self.entity_geometry_into(
            lp,
            camera,
            alpha,
            billboard_frustum,
            out,
            additive,
            &mut FrameScratch::default(),
        )
    }
    /// [`Self::entity_geometry`] with the frame's reused shadow-caster and block-entity lists.
    pub(in crate::game::client_side) fn entity_geometry_into(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        billboard_frustum: Option<sunrise_client::gfx::JoinedFrusta>,
        mut out: Vec<Vertex>,
        additive: &mut Vec<Vertex>,
        scratch: &mut FrameScratch,
    ) -> (
        Vec<Vertex>,
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
    ) {
        scratch.block_entity_camera.clear();
        scratch.block_entity_cache.clear();
        // Its steps as spans (SUNRISE_SPIKES): each lap names the step that just ended.
        let mut laps = sunrise_level::spans::laps();
        let callbacks = self.has_mod_block_entity_renderers(lp)
            || super::native_entity_renderers::any_registered_renderers()
            || super::native_entity_layers::any_registered_layers()
            || [
                mod_api::HookId::RenderLivingPre,
                mod_api::HookId::RenderLivingPost,
                mod_api::HookId::RenderPlayerPre,
                mod_api::HookId::RenderPlayerPost,
                mod_api::HookId::RenderNameTagDoRender,
            ]
            .into_iter()
            .any(mod_api::__private::listened);
        let routed =
            callbacks.then(crate::game::native_block_entity_draw::AdditivePassRouted::enter);
        let mut static_block_entities = std::sync::Arc::from([]);
        let mut visible_static_block_entity_sections = Vec::new();
        let mut static_block_entity_stats = StaticCacheFrameStats::default();
        self.client.entity_spans.borrow_mut().clear();
        self.client.entity_motion.borrow_mut().clear();
        self.client.entity_motion_posed.borrow_mut().clear();
        // LevelExtractor.extract: the transient blocks queued since the last frame.
        self.drain_transient_block_queue();
        self.prepare_entity_culling(lp);
        self.prepare_occlusion_culling(lp, camera);
        self.prepare_trims(lp);
        self.begin_skinning();
        self.mark_entity(out.len(), "minecraft:entity_flame");
        // One scan for both passes that draw them (block entities below and the
        // overlay near the end of this function).
        let cracks = self.cracks(lp, camera);
        let fire_yaw = self
            .client
            .posed_rotation
            .map_or(self.client.view.y_rot, |(y, _, _)| y);
        // Packs may move vertices or draw from another camera. The guarded
        // billboard frustum covers TAA's jitter without changing model culling.
        let fire_view = billboard_frustum.as_ref().filter(|_| {
            self.client.pack_ids.is_none() && self.client.native_shaders.picked.is_empty()
        });
        // Entity.shouldRenderAtSqrDistance: a body its model would skip submits no flames or shadow either.
        let view_scale = self.view_scale();
        let fire_visible = |position, width, height| {
            fire_view.is_none_or(|view| {
                sunrise_client::fire_render::in_view(view, camera, position, width, height)
            })
        };
        laps.lap("eg_prep");
        let item_now = std::time::Instant::now();
        let item_range_sq = self.dropped_item_range_sq();
        for (key, item) in lp.common.lv.bodies.items.iter() {
            let (Some(base), Some(old)) = (
                self.client.replica_store.base(key),
                self.client.replicas.old_living(key),
            ) else {
                continue;
            };
            let id = base.id.get();
            if self.hides_as_camera(lp, id) {
                continue;
            }
            let state = VisualState::object(base, old, self.tracked_entity_on_fire(id));
            // Resolve the stack's fire resistance only for an item that would burn.
            if display_fire_animation(base.kind, &state)
                && display_fire_animation(
                    base.kind,
                    &VisualState {
                        stack_burns: sunrise_gameplay_common::game::entity_common::item_can_burn(
                            &*self, item,
                        ),
                        ..state
                    },
                )
            {
                let position = base.position();
                let at = state.at(alpha);
                let flame = at.add_vector(self.renderer_offset(key, alpha));
                if !self.dropped_item_visible(
                    lp,
                    position,
                    [at.x, at.y, at.z],
                    camera,
                    item_range_sq,
                    item_now,
                ) || !fire_visible([flame.x, flame.y, flame.z], 0.25, 0.25)
                {
                    continue;
                }
                sunrise_client::fire_render::flames(
                    [flame.x, flame.y, flame.z],
                    0.25,
                    0.25,
                    camera,
                    fire_yaw,
                    &self.client.gui.atlas.sprites,
                    self.dropped_item_eye_light(lp, [at.x, at.y, at.z]),
                    &mut out,
                );
            }
        }
        laps.lap("eg_fire_items");
        for (key, stand) in lp.common.lv.bodies.armor_stands.iter() {
            let (Some(base), Some(old)) = (
                self.client.replica_store.base(key),
                self.client.replicas.old_living(key),
            ) else {
                continue;
            };
            let id = base.id.get();
            if self.hides_as_camera(lp, id) {
                continue;
            }
            let state = VisualState {
                fire_immune: stand.mod_fire_immune,
                ..VisualState::object(base, old, self.tracked_entity_on_fire(id))
            };
            // A marker stand's box is empty, so its flames have no size.
            if display_fire_animation(base.kind, &state) && !stand.marker {
                let scale = if stand.small { 0.5 } else { 1.0 };
                let at = stand.render_position(base.position(), alpha);
                let flame = at.add_vector(self.renderer_offset(key, alpha));
                if !fire_visible([flame.x, flame.y, flame.z], 0.5 * scale, 1.975 * scale) {
                    continue;
                }
                sunrise_client::fire_render::flames(
                    [flame.x, flame.y, flame.z],
                    0.5 * scale,
                    1.975 * scale,
                    camera,
                    fire_yaw,
                    &self.client.gui.atlas.sprites,
                    lp.common.lv.world.light(
                        at.x.floor() as i32,
                        at.y.floor() as i32,
                        at.z.floor() as i32,
                    ),
                    &mut out,
                );
            }
        }
        laps.lap("eg_fire_stands");
        // `LevelRenderer.submitFeatures`: `submitEntities` walks the entities in the order they
        // joined the level (`EntityLookup.byId`, as `LevelExtractor.extractVisibleEntities`
        // lists them), whatever the family, before `submitBlockEntities`. Each run of one
        // family is drawn by that family's own geometry.
        let orb_view = billboard_frustum.as_ref().filter(|_| {
            self.client.pack_ids.is_none() && self.client.native_shaders.picked.is_empty()
        });
        // What a family sets up once a frame, not once per run: the first run of the family
        // builds it.
        let tnt_sprites = std::cell::OnceCell::new();
        let falling_setup = std::cell::OnceCell::new();
        let orb_frame = std::cell::OnceCell::new();
        let mut runs = std::mem::take(&mut self.client.entity_runs);
        let mut keys = std::mem::take(&mut self.client.entity_run_keys);
        let general_frame = self.begin_general_geometry(camera, alpha);
        let crystal_frame = self.begin_crystal_geometry(lp);
        self.ordered_draw_runs(
            lp,
            general_frame.is_some(),
            crystal_frame.is_some(),
            &mut keys,
            &mut runs,
        );
        // Sets the CEM frame even if there are no mobs; later passes also use it.
        let mob_frame = self.begin_mob_geometry(lp, camera, alpha);
        for run in &runs {
            use crate::game::client_side::entity_client::DrawFamily as F;
            let run_keys = &keys[run.range.clone()];
            match run.family {
                F::Mob => self.mob_run_geometry(lp, &mob_frame, run_keys, &mut out),
                F::LocalPlayer => self.local_player_geometry(lp, camera, &mut out),
                F::RemoteGeneral => {
                    if let Some(frame) = &general_frame {
                        self.general_run_geometry(lp, frame, run_keys, &mut out);
                    }
                }
                F::Dragon => {
                    // A dragon summoned outside the End draws at its join slot too.
                    for &key in run_keys {
                        let Some(dragon) = lp.common.lv.bodies.dragons.get(key) else {
                            continue;
                        };
                        if self
                            .client
                            .replicas
                            .wire_of_key(key)
                            .is_some_and(|wire| self.hides_as_camera(lp, wire.get()))
                        {
                            continue;
                        }
                        self.dragon_geometry(lp, key, dragon, camera, alpha, &mut out, additive);
                    }
                }
                F::Crystal => {
                    if let Some(frame) = &crystal_frame {
                        for &key in run_keys {
                            if let Some(crystal) = lp.common.lv.bodies.crystals.get(key) {
                                self.end_crystal_geometry(
                                    lp, key, crystal, frame, camera, &mut out,
                                );
                            }
                        }
                    }
                }
                F::Item => {
                    // `ItemEntityRenderer`.
                    self.mark_entity(out.len(), "minecraft:item");
                    self.dropped_item_geometry_at(lp, camera, alpha, item_now, &mut out, run_keys);
                }
                F::Orb => {
                    self.mark_entity(out.len(), "minecraft:experience_orb");
                    let live = run_keys.iter().filter_map(|&key| {
                        let o = lp.common.lv.bodies.orbs.get(key)?;
                        let base = self.client.replica_store.base(key)?;
                        let id = base.id.get();
                        if self.hides_as_camera(lp, id) {
                            return None;
                        }
                        let q = base.position();
                        let p = self
                            .client
                            .replicas
                            .live_pose(key)
                            .map_or(q, |pose| pose.old_pos);
                        let at = [
                            p.x + (q.x - p.x) * alpha,
                            p.y + (q.y - p.y) * alpha,
                            p.z + (q.z - p.z) * alpha,
                        ];
                        let place = crate::game::client_side::world_ops_client::OrbPlace {
                            id,
                            pos: q,
                            rotation: [base.yaw, base.pitch],
                        };
                        Some((o, place, at, alpha as f32))
                    });
                    let frame = orb_frame.get_or_init(|| self.orb_frame(lp));
                    self.orb_geometry(lp, camera, frame, live, orb_view, &mut out);
                }
                F::Falling => {
                    self.mark_entity(out.len(), "minecraft:falling_block");
                    let setup = falling_setup.get_or_init(|| self.falling_setup(lp));
                    self.falling_geometry(lp, camera, alpha, setup, run_keys, &mut out);
                }
                F::Tnt => {
                    self.mark_entity(out.len(), "minecraft:tnt");
                    let sprites = *tnt_sprites.get_or_init(|| self.tnt_face_sprites());
                    self.tnt_geometry(lp, camera, alpha, &mut out, run_keys, sprites);
                }
                F::ArmorStand => {
                    self.mark_entity(out.len(), "minecraft:armor_stand");
                    self.armor_stand_geometry(lp, camera, alpha, &mut out, run_keys);
                }
                F::Boat => {
                    self.mark_entity(out.len(), "minecraft:oak_boat");
                    self.boat_geometry(lp, camera, alpha, &mut out, run_keys);
                }
                F::Cart => {
                    self.mark_entity(out.len(), "minecraft:minecart");
                    self.cart_geometry(lp, camera, alpha, &mut out, run_keys);
                }
                F::Trident => {
                    self.mark_entity(out.len(), "minecraft:trident");
                    self.trident_geometry(lp, camera, alpha, &mut out, run_keys);
                }
                F::Rocket => {
                    self.mark_entity(out.len(), "minecraft:firework_rocket");
                    self.rocket_geometry(lp, camera, alpha, &mut out, run_keys);
                }
            }
            self.mark_motion(out.len(), 0);
        }
        self.client.entity_runs = runs;
        self.client.entity_run_keys = keys;
        laps.lap("eg_ordered_entities");
        // `VaultRenderer`.
        self.mark_entity(out.len(), "");
        self.vault_geometry(lp, camera, alpha, &mut out);
        // `CampfireRenderer`.
        self.mark_entity(out.len(), "");
        self.campfire_geometry(lp, camera, &mut out);
        self.brushable_geometry(lp, camera, &mut out);
        self.shelf_geometry(lp, camera, &mut out);
        self.mark_entity(out.len(), "minecraft:ominous_item_spawner");
        self.ominous_item_spawner_geometry(lp, camera, alpha, &mut out);
        laps.lap("eg_items_misc");
        // Spawners and projectiles still have their own pass.
        self.other_creature_geometry(lp, camera, alpha, &mut out);
        self.mark_motion(out.len(), 0);
        laps.lap("eg_other_creatures");
        // These billboards stay in their later pass, outside the ordered body runs.
        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            let store = &self.client.replica_store;
            let (Some(base), Some(old), Some(synced)) = (
                store.base(key),
                self.client.replicas.old_living(key),
                sunrise_sim::mobs::mob_synced_ref(store, key),
            ) else {
                continue;
            };
            let id = base.id.get();
            if self.hides_as_camera(lp, id) || self.client.replicas.is_local_key(key) {
                continue;
            }
            let state =
                VisualState::mob(base, old, m, synced, None, self.tracked_entity_on_fire(id));
            if display_fire_animation(base.kind, &state)
                && !base.is_removed()
                && self.within_render_distance(
                    id,
                    base.position(),
                    living_render_edge(m),
                    view_scale,
                    camera,
                )
            {
                let at = state.at(alpha);
                let flame = at
                    .add_vector(state.render_offset)
                    .add_vector(self.mob_offset(m, base, alpha));
                if !fire_visible([flame.x, flame.y, flame.z], m.width(), m.height()) {
                    continue;
                }
                self.mark_entity(out.len(), &m.kind.id);
                sunrise_client::fire_render::flames(
                    [flame.x, flame.y, flame.z],
                    m.width(),
                    m.height(),
                    camera,
                    fire_yaw,
                    &self.client.gui.atlas.sprites,
                    lp.common.lv.world.light(
                        at.x.floor() as i32,
                        at.y.floor() as i32,
                        at.z.floor() as i32,
                    ),
                    &mut out,
                );
            }
        }
        let own = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|_| self.own_body_in_view(lp))
            .map(|p| (p, self.own_visual_state(lp, p, alpha)));
        if let Some((p, state)) = own
            && display_fire_animation(mod_api::__private::entity_types::PLAYER, &state)
        {
            let feet = self
                .common
                .previous_position
                .lerp(p.position, self.common.clock.camera_fraction());
            let flame = feet.add_vector(state.render_offset);
            if fire_visible(
                [flame.x, flame.y, flame.z],
                p.dimensions.width,
                p.dimensions.height,
            ) {
                self.mark_player(out.len(), false);
                self.mark_motion(out.len(), Self::MOTION_OWN_PLAYER_FIRE);
                sunrise_client::fire_render::flames(
                    [flame.x, flame.y, flame.z],
                    p.dimensions.width,
                    p.dimensions.height,
                    camera,
                    fire_yaw,
                    &self.client.gui.atlas.sprites,
                    lp.common.lv.world.light(
                        feet.x.floor() as i32,
                        feet.y.floor() as i32,
                        feet.z.floor() as i32,
                    ),
                    &mut out,
                );
                self.mark_motion(out.len(), 0);
            }
        }
        // Bodies whose own geometry draws no flames, in the replica tick order.
        for occupant in self.client.replica_store.view().tick_list().iter_live() {
            let key = occupant.0;
            let Some(ReplicaColumn::Body(family)) = self.client.replicas.column_of(key) else {
                continue;
            };
            // EntityType sizes: the flames cover the entity's bounding box.
            let (width, height) = match family {
                Family::Boat => (1.375, 0.5625),
                Family::Cart => (0.98, 0.7),
                Family::Orb => (0.5, 0.5),
                Family::Fangs => (0.5, 0.8),
                Family::Rocket | Family::EyeOfEnder | Family::Hook | Family::OminousSpawner => {
                    (0.25, 0.25)
                }
                _ => continue,
            };
            let (Some(base), Some(old)) = (
                self.client.replica_store.base(key),
                self.client.replicas.old_living(key),
            ) else {
                continue;
            };
            let id = base.id.get();
            if self.hides_as_camera(lp, id) {
                continue;
            }
            let state = VisualState {
                cart_fire_ticks: lp
                    .common
                    .lv
                    .bodies
                    .carts
                    .get(key)
                    .map_or(0, |c| c.fire_ticks),
                ..VisualState::object(base, old, self.tracked_entity_on_fire(id))
            };
            if !display_fire_animation(base.kind, &state)
                || (family == Family::Cart
                    && !self.within_render_distance(
                        id,
                        base.position(),
                        CART_EDGE,
                        view_scale,
                        camera,
                    ))
            {
                continue;
            }
            let at = state.at(alpha);
            let flame = at.add_vector(self.renderer_offset(key, alpha));
            if !fire_visible([flame.x, flame.y, flame.z], width, height) {
                continue;
            }
            self.mark_entity(out.len(), "minecraft:entity_flame");
            sunrise_client::fire_render::flames(
                [flame.x, flame.y, flame.z],
                width,
                height,
                camera,
                fire_yaw,
                &self.client.gui.atlas.sprites,
                lp.common.lv.world.light(
                    at.x.floor() as i32,
                    at.y.floor() as i32,
                    at.z.floor() as i32,
                ),
                &mut out,
            );
        }
        laps.lap("eg_fire_living");
        self.mark_entity(out.len(), "minecraft:evoker_fangs");
        self.fangs_geometry(lp, camera, alpha, &mut out);
        self.block_item_display_geometry(lp, camera, alpha, &mut out);
        laps.lap("eg_displays");
        let mut see_through = std::mem::take(&mut self.client.see_through_vertices);
        see_through.clear();
        let mut st_collector = std::mem::take(&mut self.client.see_through_collector);
        st_collector.clear();
        self.name_tag_geometry(lp, camera, alpha, &mut out, &mut st_collector);
        self.test_instance_marker_geometry(lp, camera, &mut out, &mut st_collector);
        self.debug_renderer_geometry(lp, camera, &mut out);
        self.text_display_geometry(lp, camera, alpha, &mut out, &mut st_collector);
        st_collector.flush(&mut see_through);
        self.client.see_through_collector = st_collector;
        self.client.see_through_vertices = see_through;
        laps.lap("eg_name_tags");
        // Entity shadows (EntityRenderer.extractShadow), unless the Entity Shadows option is off; a
        // shader pack's sun shadows replace them, or a native pack's.
        self.mark_translucent_entity(out.len(), "minecraft:entity_shadow");
        let overworld_skybox = self.overworld_skybox(lp);
        let pack_shadows =
            self.client.renderer.0.as_ref().is_some_and(|r| {
                r.pack_entity_shadows() || (overworld_skybox && r.native_shadow())
            });
        let shadows = self.client.settings.entity_shadows
            && self.client.client_pack.polytone_colors.entity_shadows();
        let shadow_sprite = (shadows && !pack_shadows)
            .then(|| self.client.gui.atlas.sprites.get("misc/shadow").copied())
            .flatten();
        if let Some(sprite) = shadow_sprite {
            let ambient = self.dimension_type(lp).ambient_light;
            let darken = self.sky_darken(lp);
            // Packs may move vertices or draw from another view.
            let shadow_view = self.client.view_frustum.as_ref().filter(|_| {
                self.client.pack_ids.is_none() && self.client.native_shaders.picked.is_empty()
            });
            let collision = |state: BlockStateId| {
                self.common
                    .res
                    .collision()
                    .cached_shapes()
                    .cached_shape(state)
                    .ok()
                    .flatten()
                    .and_then(|shape| shape.bounds())
            };
            // Coverage under the unoffset frame position, quads moved by the shadow offset, fade from the ticked position.
            let mut cast = |pos: glam::DVec3,
                            dist_pos: glam::DVec3,
                            offset: Vec3,
                            (radius, strength): (f32, f32)| {
                let offset = glam::DVec3::new(offset.x, offset.y, offset.z);
                if let Some(view) = shadow_view
                    && !sunrise_client::shadows::in_view_from(
                        view,
                        camera,
                        pos + offset,
                        dist_pos,
                        radius,
                        strength,
                    )
                {
                    return;
                }
                sunrise_client::shadows::shadow_from(
                    &lp.common.lv.world,
                    self.common.res.facts(),
                    &collision,
                    sprite,
                    camera,
                    pos,
                    dist_pos,
                    offset,
                    radius,
                    strength,
                    ambient,
                    darken,
                    &mut out,
                );
            };
            let dvec = |v: Vec3| glam::DVec3::new(v.x, v.y, v.z);
            let models = self.client_res().client_mob_models();
            for (key, m) in lp.common.lv.bodies.mobs.iter() {
                let store = &self.client.replica_store;
                let (Some(base), Some(old), Some(synced)) = (
                    store.base(key),
                    self.client.replicas.old_living(key),
                    sunrise_sim::mobs::mob_synced_ref(store, key),
                ) else {
                    continue;
                };
                if self.hides_as_camera(lp, base.id.get()) || self.client.replicas.is_local_key(key)
                {
                    continue;
                }
                // A mob with no loaded visuals draws no model and so no shadow.
                let Some(visual) = models.get(&m.kind.id) else {
                    continue;
                };
                if !self.within_render_distance(
                    base.id.get(),
                    base.position(),
                    living_render_edge(m),
                    view_scale,
                    camera,
                ) {
                    continue;
                }
                let state = VisualState::mob(base, old, m, synced, visual.shadow, false);
                if let Some(style) = shadow_style(base.kind, &state) {
                    let state = VisualState {
                        render_offset: state
                            .render_offset
                            .add_vector(self.mob_offset(m, base, alpha)),
                        ..state
                    };
                    let offset = shadow_offset(base.kind, &state);
                    cast(dvec(state.at(alpha)), dvec(state.position), offset, style);
                }
            }
            for occupant in self.client.replica_store.view().tick_list().iter_live() {
                let key = occupant.0;
                let family = match self.client.replicas.column_of(key) {
                    Some(ReplicaColumn::Body(family)) if family != Family::Mob => family,
                    _ => continue,
                };
                let (Some(base), Some(old)) = (
                    self.client.replica_store.base(key),
                    self.client.replicas.old_living(key),
                ) else {
                    continue;
                };
                if self.hides_as_camera(lp, base.id.get()) {
                    continue;
                }
                if family == Family::Cart
                    && !self.within_render_distance(
                        base.id.get(),
                        base.position(),
                        CART_EDGE,
                        view_scale,
                        camera,
                    )
                {
                    continue;
                }
                let state = VisualState::object(base, old, false);
                if let Some(style) = shadow_style(base.kind, &state) {
                    let state = VisualState {
                        render_offset: self.renderer_offset(key, alpha),
                        ..state
                    };
                    let offset = shadow_offset(base.kind, &state);
                    cast(dvec(state.at(alpha)), dvec(state.position), offset, style);
                }
            }
            if self.own_body_in_view(lp)
                && let Some(p) = lp.common.pl.player.as_ref()
            {
                let player = mod_api::__private::entity_types::PLAYER;
                let state = self.own_visual_state(lp, p, alpha);
                if let Some(style) = shadow_style(player, &state) {
                    let feet = self
                        .common
                        .previous_position
                        .lerp(p.position, self.common.clock.camera_fraction());
                    let offset = shadow_offset(player, &state);
                    cast(dvec(feet), dvec(state.position), offset, style);
                }
            }
            // Displays: their own visibility gate and partial tick, faded from the current position.
            let display_scale = self.view_scale();
            let display_now = std::time::Instant::now();
            for d in self.displays() {
                let entity_partial = self.display_partial(lp, d.wire, alpha);
                if !self.display_visible(
                    lp,
                    d,
                    camera,
                    entity_partial as f32,
                    display_scale,
                    display_now,
                ) {
                    continue;
                }
                let Some((pos, radius, strength)) = d.shadow(entity_partial) else {
                    continue;
                };
                let state = VisualState {
                    display_shadow: Some((radius, strength)),
                    render_offset: self.renderer_offset(d.key, alpha),
                    ..VisualState::object(d.base, d.pose.old_living(), false)
                };
                if let Some(style) = shadow_style(d.base.kind, &state) {
                    let offset = shadow_offset(d.base.kind, &state);
                    cast(pos, d.position(), offset, style);
                }
            }
        }
        laps.lap("eg_shadows");
        // Block entities (BlockEntityRenderers): chests, shulker boxes, banners, skulls...
        if let Some(r) = &self.client.renderer.0 {
            // Block entities outside the view frustum are skipped (with a
            // block of margin for models larger than their block).
            let view = self.client.view_frustum;
            // Beams and structure outlines reach far outside their block
            // (BlockEntityRenderer.shouldRenderOffScreen): never culled.
            let off_screen = |state: u32| self.block_entity_reach(state).off_screen();
            // Sections past 64 blocks are kept for the End gateway's 256.
            let long_range = |state: u32| self.block_entity_reach(state) == Reach::EndGateway;
            let in_view = |p: &[i32; 3]| {
                view.is_none_or(|v| {
                    let o = (glam::DVec3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2]))
                        - camera)
                        .as_vec3();
                    v.intersects(o - glam::Vec3::ONE, o + glam::Vec3::splat(2.0))
                })
            };
            // One walk of the uploaded sections' block entities feeds both lists below
            // (`Renderer::block_entities_in_range` prunes by range alone): the camera's list,
            // and the sections the GPU cache warms.
            let camera_list = &mut scratch.block_entity_camera;
            let cache_candidates = &mut scratch.block_entity_cache;
            // A shader pack keeps the cache off (`render_with_cache_options_and_callbacks`),
            // so nothing warms it.
            let warm_cache = self.client.pack_ids.is_none();
            for entity in r.block_entities_in_range(
                self.client.settings.chunk_fade as f32,
                camera,
                view,
                self.effective_render_distance(),
                long_range,
                off_screen,
            ) {
                let (pos, state) = *entity.block;
                if !self.live_block_entity_render(lp, pos, state) {
                    continue;
                }
                if off_screen(state) || entity.section_inside || in_view(&pos) {
                    camera_list.push((pos, state));
                }
                if warm_cache && entity.near {
                    cache_candidates.push((pos, state));
                }
            }
            // A shader pack's shadow pass draws the block entities of every section it draws,
            // in the view or not (`Renderer::shadow_pass_block_entities`, #8464): those the
            // view leaves out go in hidden from the camera.
            let shadow_only: Vec<&([i32; 3], u32)> =
                if self.client.pack_ids.is_some() && self.client.occlusion.0.shadow_casters.0 {
                    let listed: sunrise_core::fast_hash::FxHashSet<[i32; 3]> = // LOOKUP
                        camera_list.iter().map(|b| b.0).collect();
                    r.shadow_pass_block_entities(camera)
                        .filter(|(pos, state)| {
                            !listed.contains(pos) && self.live_block_entity_render(lp, *pos, *state)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
            let shadow_only_at: sunrise_core::fast_hash::FxHashSet<[i32; 3]> = // LOOKUP
                shadow_only.iter().map(|b| b.0).collect();
            let dynamic_visible = |pos: [i32; 3], state: u32, lo: glam::DVec3, hi: glam::DVec3| {
                if off_screen(state) || shadow_only_at.contains(&pos) {
                    return true;
                }
                if let Some(view) = view
                    && !view.intersects(
                        (lo - camera - glam::DVec3::splat(0.5)).as_vec3(),
                        (hi - camera + glam::DVec3::splat(0.5)).as_vec3(),
                    )
                {
                    return false;
                }
                if self.client.settings.sunrise.entity_culling == EntityCullingMode::Off
                    || self.client.occlusion.0.shadow_casters.0
                    || self.block_entity_reach_entry(state).1
                    || hi.y - lo.y > 2.0
                {
                    return true;
                }
                // Culler::aabb_bounds adds 0.05 on each side. Keep its final
                // query just inside the conservative rendered-model envelope.
                let bounds = Aabb::new(
                    Vec3::new(lo.x + 0.06, lo.y + 0.06, lo.z + 0.06),
                    Vec3::new(hi.x - 0.06, hi.y - 0.06, hi.z - 0.06),
                );
                !self.block_entity_occluded(lp, bounds)
            };
            self.with_block_entity_scene(lp, camera, alpha as f32, &dynamic_visible, |scene| {
                let visible = camera_list.iter().chain(shadow_only.iter().copied());
                let block_entity_cache = CacheOptions {
                    shulker_boxes: self.client.settings.sunrise.cache_shulker_boxes,
                    signs: self.client.settings.sunrise.cache_signs,
                    decorated_pots: self.client.settings.sunrise.cache_decorated_pots,
                    bells: self.client.settings.sunrise.cache_bells,
                    chests: self.client.settings.sunrise.cache_chests,
                    banners: self.client.settings.sunrise.cache_banners,
                    copper_golem_statues: self.client.settings.sunrise.cache_copper_golem_statues,
                };
                // Entity occlusion is for ordinary entity meshes. Block entities
                // already have section and per-block frustum culling; routing them
                // through the per-vertex occlusion callback both repeats that work
                // and disables their per-section GPU cache. Shader packs still need
                // per-entity span marks, so they keep the callback path.
                if self.client.pack_ids.is_some() {
                    let section_revision = |pos| r.block_entity_section_revision(pos);
                    static_block_entity_stats = self
                        .client_res()
                        .block_entity_render()
                        .render_with_cache_options_and_callbacks(
                            scene,
                            visible,
                            block_entity_cache,
                            r.block_entity_revision(),
                            Some(&section_revision),
                            &mut out,
                            |pos, state, start| {
                                self.mark_block_entity(start, state);
                                self.mark_motion(start, motion_block_entity(pos));
                            },
                            |pos, _, start, out| {
                                if shadow_only_at.contains(&pos) {
                                    self.hide_spans_from(start, out.len());
                                    crate::game::native_block_entity_draw::hide_additive(
                                        &mut out[start..],
                                    );
                                }
                            },
                        );
                } else {
                    (
                        static_block_entities,
                        visible_static_block_entity_sections,
                        static_block_entity_stats,
                    ) = self
                        .client_res()
                        .block_entity_render()
                        .render_with_gpu_cache_options(
                            scene,
                            visible,
                            cache_candidates.iter(),
                            block_entity_cache,
                            r.block_entity_revision(),
                            |pos| r.block_entity_section_revision(pos),
                            &mut out,
                        );
                }
                // Mod block entities: their mods draw them (`native_block_entity_submit`),
                // culled by the eye-visible section filter (ordinary renderers) and the bounds
                // they give. Vanilla skips any block entity whose type has no registered
                // `BlockEntityRenderer` (`BlockEntityRenderDispatcher.getRenderer` returns null);
                // skip the whole pass when no mod block entity or renderer is present, and filter
                // per state so unrendered mod block entities do no visibility or geometry work.
                let mod_cracks = if !self.has_mod_block_entity_renderers(lp) {
                    Vec::new()
                } else if !lp.common.lv.world.block_entities.has_mods() {
                    // Nothing of a mod's to draw, but the geometry kept from earlier frames still
                    // ages out.
                    self.mod_block_entity_geometry(
                        lp,
                        std::iter::empty(),
                        camera,
                        alpha as f32,
                        &mut out,
                    )
                } else {
                    let radius = self.effective_render_distance();
                    let untemplated = self.untemplated_mod_block_entities(lp, camera);
                    let distances = self.view_distances(lp);
                    let mods = r
                        .visible_block_entities(
                            self.client.settings.chunk_fade as f32,
                            camera,
                            view,
                            radius,
                        )
                        .filter(|((_, state), _)| {
                            distances.renders(*state)
                                && !self.client_res().block_entity_render().renders(*state)
                        });
                    let untemplated_eye = untemplated.iter().map(|block| {
                        (
                            block,
                            r.block_entity_section_in_eye_view(
                                block.0,
                                camera,
                                view.as_ref(),
                                radius,
                            ),
                        )
                    });
                    self.mod_block_entity_geometry(
                        lp,
                        mods.chain(untemplated_eye),
                        camera,
                        alpha as f32,
                        &mut out,
                    )
                };
                self.mark_stage(out.len(), "DESTROY");
                out.extend(mod_cracks);
                for &(pos, stage) in &cracks {
                    let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                    self.client_res()
                        .block_entity_render()
                        .render_breaking(scene, pos, state.0, stage, &mut out);
                }
            });
        }
        laps.lap("eg_block_entities");
        self.mark_motion(out.len(), 0);
        self.mark_entity(out.len(), "");
        self.moving_piston_geometry(lp, camera, alpha, &mut out);
        // LevelRenderer.submitTransientBlocks.
        self.transient_block_geometry(lp, camera, &mut out);
        self.mark_entity(out.len(), "minecraft:painting");
        self.painting_geometry(lp, camera, alpha, &mut out);
        self.mark_motion(out.len(), 0);
        self.mark_entity(out.len(), "minecraft:item_frame");
        self.frame_geometry(lp, camera, alpha, &mut out);
        self.mark_motion(out.len(), 0);
        self.cushion_geometry(lp, camera, &mut out);
        // Beams: `gbuffers_beaconbeam`, not a block entity's program (5.4 has no stage for them).
        self.mark_stage(out.len(), "NONE");
        self.beacon_geometry(lp, camera, alpha, &mut out);
        self.mark_entity(out.len(), "minecraft:fishing_bobber");
        self.fishing_geometry(lp, camera, alpha, &mut out);
        self.mark_entity(out.len(), "minecraft:leash_knot");
        self.leash_geometry(lp, camera, alpha, &mut out);
        self.mark_entity(out.len(), "minecraft:splash_potion");
        self.thrown_potion_geometry(lp, camera, alpha, &mut out);
        laps.lap("eg_objects");
        // Breaking progress overlays (destroy_stage_0..9): ours and the other players'.
        self.mark_stage(out.len(), "DESTROY");
        for &(pos, stage) in &cracks {
            let o = (glam::DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]))
                - camera)
                .as_vec3();
            let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            if self.common.res.facts().get(state).render_shape
                == sunrise_items::blocks::RenderShape::Model
                && let Ok(models) = self
                    .client
                    .client_pack
                    .render
                    .model_catalog
                    .collect(state, BlockPos::new(pos[0], pos[1], pos[2]))
            {
                let offset = self
                    .client
                    .client_pack
                    .context
                    .mesh
                    .tables
                    .offset(state, pos[0], pos[2])
                    .unwrap_or([0.0; 3]);
                let origin = o + glam::DVec3::from(offset).as_vec3();
                let translucent = models
                    .iter()
                    .any(|(_, model)| model.faces.iter().any(|f| f.translucent));
                for (_, model) in models {
                    sunrise_client::breaking::geometry(model, origin, translucent, stage, &mut out);
                }
            }
        }
        laps.lap("eg_cracks");
        self.finish_async_occlusion_culling(lp);
        laps.lap("eg_culling_finish");
        drop(routed);
        if callbacks {
            crate::game::native_block_entity_draw::route_additive_pass(&mut out, additive);
        }
        (
            out,
            static_block_entities,
            visible_static_block_entity_sections,
            static_block_entity_stats,
        )
    }
    /// Aligns `locator_camera` with this frame's render camera before HUD extraction
    /// (`GameRenderer.renderLevel` sets `mainCamera` before `Gui.render`).
    pub fn extract_frame_hud(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        size: [u32; 2],
        reload_overlay: Option<(f32, sunrise_client::level_loading::OverlayFade)>,
        title: bool,
        camera: [f64; 3],
        view_yaw: f32,
        view_pitch: f32,
        fov_degrees: f32,
    ) -> HudBatch {
        let mut batch = HudBatch::scratch([1, 1]);
        self.extract_frame_hud_into(
            lp,
            size,
            reload_overlay,
            title,
            camera,
            view_yaw,
            view_pitch,
            fov_degrees,
            &mut batch,
        );
        batch
    }
    /// [`Self::extract_frame_hud`] into a reused batch, which it resets first.
    pub fn extract_frame_hud_into(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        size: [u32; 2],
        reload_overlay: Option<(f32, sunrise_client::level_loading::OverlayFade)>,
        title: bool,
        camera: [f64; 3],
        view_yaw: f32,
        view_pitch: f32,
        fov_degrees: f32,
        batch: &mut HudBatch,
    ) {
        self.client.locator_camera =
            (!title).then_some((camera, view_yaw, view_pitch, fov_degrees));
        self.hud_with_reload_into(lp, size, reload_overlay, batch);
    }
    pub(in crate::game::client_side) fn falling_setup(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> FallingSetup<'_> {
        FallingSetup {
            // Packs can move vertices or draw another view; otherwise only depth
            // planes are used, which TAA's X/Y projection jitter cannot change.
            view: self.client.view_frustum.as_ref().filter(|_| {
                self.client.pack_ids.is_none() && self.client.native_shaders.picked.is_empty()
            }),
            forward: self.camera_orientation(lp) * -glam::Vec3::Z,
        }
    }
    pub(in crate::game) fn finish_close_world(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<()> {
        self.client.ambience.clear(&mut self.client.audio.0);
        // updateLevelInEngines(null): every sound stops; the music manager
        // lets go of its track.
        self.client
            .music
            .stop_playing(None, &mut self.client.audio.0);
        self.client.audio.0.leave_level();
        self.client.jukebox_sounds.clear();
        if self.client.remote.is_some() {
            self.client.world_icon = None;
            crate::game::client_side::deepseek::forget_world();
            return self.leave_server(lp, None);
        }
        // The save screen has finished every write before releasing storage.
        self.common.ui.dispatcher = Default::default();
        self.reset_creative_contents();
        self.common.server_items = None;
        self.common.recipe_tables.clear_session();
        self.reset_client_recipe_book(lp);
        self.refresh_recipe_property_context();
        self.common.world_biomes = None;
        self.common.world_biomes_base = None;
        self.client.world_icon = None;
        crate::game::client_side::deepseek::forget_world();
        sunrise_level::crash::clear_detail("World");
        self.client.debug_charts.reset();
        self.reset_server_debug_lines();
        self.client.boss_overlay.reset();
        // GameRenderer.resetData (Minecraft.clearClientLevel).
        self.client.item_activation.reset();
        self.client.kept_block_entities.get_mut().clear();
        self.client.mod_view_distances.take();
        self.client.streaming.paused = true;
        self.client
            .native_shaders
            .translation
            .world_changed(self.client.renderer.0.as_deref_mut());
        self.abort_abandoned_transactions(lp, 0);
        self.client_clear_entities(lp);
        self.common.ui.clocks = sunrise_gameplay_common::game::clocks::WorldClocks::new(
            sunrise_gameplay_common::game::clocks::ClockLayout::builtin(),
        );
        let dim = lp.common.lv.dim();
        let default_clock = self.dimension_type(lp).default_clock.clone();
        let clock = self
            .common
            .ui
            .clocks
            .clock_for(default_clock.as_deref())
            .unwrap_or_else(|_| {
                log::error!("level {} follows unknown clock {default_clock:?}", dim.id());
                sunrise_gameplay_common::game::clocks::ClockId::NONE
            });
        let old = sunrise_gameplay_common::game::CommonLevel::replace_lifetime(
            &mut lp.common.lv,
            dim,
            clock,
            sunrise_gameplay_common::game::world_for_mods(self.common.res.facts().air, 0),
            &self.common.transactions,
        );
        drop(old);
        lp.common.pl.player.clear();
        // The last world's camera goes with it: frames without a level extract none.
        self.client.native_camera_frame = None;
        // `LocalPlayer`'s constructor: `KeyMapping.resetToggleKeys`, so a sneak or sprint toggled
        // in this world is not still on in the next one.
        self.reset_toggle_keys();
        lp.common.pl.sleeping = None;
        lp.common.pl.sleep_timer = 0;
        self.set_screen(lp, Screen::Playing);
        self.clear_lod();
        self.client.pending_uploads.0.clear();
        if let Some(r) = self.client.renderer.0.as_mut() {
            r.clear_sections(lp.common.lv.world.layout());
        }
        // Clear sync data (registries, dialog tags) so dialogs don't leak
        // between worlds.
        sunrise_gameplay_common::game::lan_common::sync::forget_sync_data();
        sunrise_gameplay_common::game::lan_common::sync::forget_server_sources();
        let mut title = self
            .new_title(std::env::current_dir().unwrap_or_default().join("saves"))
            .with_user(|| self.common.options.player_name());
        title.last_server = self.client.settings.file.string("lastServer");
        title.skip_multiplayer_warning = self.client.settings.file.bool("skipMultiplayerWarning");
        self.show_title(lp, title);
        self.capture(lp, false);
        Ok(())
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn handle_window_event_inner(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        event: WindowEvent,
        cursor_sample: Option<sunrise_client::window::PointerSample>,
        mouse_press_millis: Option<u64>,
    ) -> bool {
        self.handle_window_event_inner_as(
            lp,
            event_loop,
            event,
            cursor_sample,
            mouse_press_millis,
            input_trace::InputOrigin::User,
        )
    }

    /// One window event, in the order vanilla's `KeyboardHandler` and `MouseHandler` see it.
    ///
    /// A controller doesn't come through here in play: `pad_action` goes straight to the mappings
    /// (`mapped_key`, `mouse_mapping`). So a key handled below before `mapped_key_event` (a window
    /// shortcut, a special case) never reaches a controller. If a player could want it on one, give
    /// it a handler both can call and a `gamepad::Route` (screenshot and fullscreen do this). A
    /// screen's own raw keys, text and mods' key hooks stay raw on purpose.
    /// `mouse_press_millis` is the monotonic timestamp of a physical press, absent for synthetic
    /// inputs and all other events.
    /// Returns true when button routing already settled the title before its Post.
    pub(in crate::game::client_side) fn handle_window_event_inner_as(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        mut event: WindowEvent,
        cursor_sample: Option<sunrise_client::window::PointerSample>,
        mouse_press_millis: Option<u64>,
        origin: input_trace::InputOrigin,
    ) -> bool {
        // Starling: the phone's keypad and the held modifiers (starling.rs).
        if self.platform_keypad_event(lp, event_loop, &mut event) {
            return false;
        }
        self.platform_held_modifiers(&event);
        let before_screen = |game: &mut Self, lp: &mut crate::game::ClientTurn| {
            game.prepare_window_event(lp, event_loop, &event, cursor_sample)
        };
        let handled = match &event {
            WindowEvent::KeyboardInput { event: key, .. } => self.dispatch_window_key(
                lp,
                event_loop,
                WindowKeyInput {
                    physical: key.physical_key,
                    state: key.state,
                    repeat: key.repeat,
                    text: key.text.as_deref(),
                    shortcut: self.edit_shortcut(key),
                },
                before_screen,
            ),
            _ => before_screen(self, lp),
        };
        if handled {
            return false;
        }
        let initial_instance = self.client.screen_state.0.screen_instance;
        use crate::game::client_side::native_hooks_client::{
            ScreenMousePost, ScreenMousePostKind, ScreenMousePre,
        };
        let mut mouse_post: Option<ScreenMousePost> = None;
        let mut title_settled = false;
        let result: Result<()> = (|| {
            match event {
                WindowEvent::CloseRequested => {
                    if !self.client.settings.quit_shortcuts
                        && sunrise_client::input::is_quit_shortcut_down(
                            self.client.modifiers,
                            &self.client.physical_keys,
                        )
                    {
                        return Ok(());
                    }
                    self.agent_cancel(lp, "the game window was closed; the game saves and exits");
                    self.begin_closing_save(lp, true)?;
                }
                // Input method composition: the committed text types like a key's text.
                WindowEvent::Ime(winit::event::Ime::Commit(text)) => self.ime_commit(lp, &text),
                WindowEvent::Ime(winit::event::Ime::Preedit(text, cursor)) => {
                    self.ime_preedit(lp, &text, cursor)
                }
                WindowEvent::Ime(winit::event::Ime::Disabled) => {
                    sunrise_client::preedit::set_preedit(None)
                }
                WindowEvent::Resized(size) => {
                    if let Some(r) = &mut self.client.renderer.0 {
                        r.resize(size.width, size.height);
                    }
                    self.refresh_window_cursor();
                    self.observe_fullscreen(lp);
                }
                WindowEvent::Focused(focused) => {
                    self.client.focused = focused;
                    self.client.focus_lost = (!focused).then(Instant::now);
                    if focused {
                        self.regrab_on_refocus(lp);
                    } else {
                        // A held pointer goes with the focus, wherever the
                        // system keeps the grab: the window asks for it back
                        // when the focus returns (`regrab_on_refocus`).
                        let held = self.client.captured;
                        if self.common.control.is_none() {
                            self.client.keys.clear();
                            let options = self.toggle_options();
                            self.client
                                .vanilla_mappings
                                .set_keys_up_on_focus_loss(options);
                            // GLFW releases every held key and button when
                            // the window loses focus, so a mod's mappings go
                            // up as vanilla's do; their pending clicks stay.
                            self.client.mod_keys.set_all_up();
                            self.capture(lp, false);
                        } else if self.client.screen_grab {
                            self.capture(lp, false);
                        }
                        self.client.regrab_on_refocus = held;
                    }
                }
                WindowEvent::CursorMoved { .. } => {
                    if self.mod_screen_grabs_pointer() {
                        return Ok(());
                    }
                    if let (Some(r), Some(sample)) = (&self.client.renderer.0, cursor_sample) {
                        let size = [r.config.width, r.config.height];
                        let projection = self.pointer_projection(size);
                        let delta = self
                            .client
                            .window_cursor
                            .map_or([0.0; 2], |previous| projection.drag_delta(previous, sample));
                        self.set_window_cursor(sample, projection);
                        let [w, h] = projection.gui.size.map(|v| v as f32);
                        let margin = self.pointer_in_gui_margin();
                        if !margin && self.context_menu_hover(lp, [w, h]) {
                            return Ok(());
                        }
                        let overlay = self.observed_overlay_now();
                        let button = self
                            .client
                            .drag_button
                            .filter(|b| self.client.physical_buttons.contains(b))
                            .filter(|b| !self.client.gui_margin_buttons.contains(b));
                        if margin && button.is_none() {
                            return Ok(());
                        }
                        if !margin && self.screen_mouse_moved(lp, delta) {
                            return Ok(());
                        }
                        if self.client.screen_state.0.screen_instance != initial_instance {
                            return Ok(());
                        }
                        if !margin && self.observed_screen_view(lp).is_some() {
                            self.mounted_widget_mouse_moved(lp, self.cursor());
                            if self.client.screen_state.0.screen_instance != initial_instance {
                                return Ok(());
                            }
                        }
                        match self.screen_mouse_dragged(lp, delta) {
                            ScreenMousePre::Canceled => return Ok(()),
                            ScreenMousePre::Passed(post) => mouse_post = Some(post),
                            ScreenMousePre::NotFired => {}
                        }
                        if self.client.screen_state.0.screen_instance != initial_instance {
                            return Ok(());
                        }
                        if delta != [0.0; 2]
                            && let Some(button) = button
                        {
                            // A press on the item panel's list is the panel's until its
                            // release: no widget, menu or slot hears the drag.
                            let panel = self.mod_browser_drag_move();
                            let handled = panel
                                || (self.observed_screen_view(lp).is_some()
                                    && self.mounted_widget_mouse_dragged(
                                        lp,
                                        self.cursor(),
                                        glfw_button(button),
                                        delta,
                                        glfw_modifiers(self.client.modifiers),
                                    ));
                            let handled = handled
                                || (self.client.screen_state.0.screen_instance == initial_instance
                                    && self.screen_drag_response_with_overrides(
                                        lp,
                                        overlay,
                                        button,
                                        size,
                                        (w, h),
                                    )?);
                            // Starling: the title screen's player turns under the pointer.
                            self.drag_title_player();
                            if let Some(post) = mouse_post.as_mut() {
                                post.handled = handled;
                            }
                        }
                    }
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    let (raw_x, raw_y) = match delta {
                        MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y)),
                        MouseScrollDelta::PixelDelta(p) => (p.x / 30.0, p.y / 30.0),
                    };
                    // MouseHandler.onScroll: discrete scrolling and the wheel sensitivity. A
                    // phone's pixel scrolls are a finger's (touch.rs), which follow it instead.
                    let finger =
                        MOBILE_PLATFORM && matches!(delta, MouseScrollDelta::PixelDelta(_));
                    let discrete = self.client.settings.discrete_scroll && !finger;
                    let wheel_sensitivity = self.client.settings.mouse_wheel_sensitivity;
                    let scaled = |v: f64| {
                        (if discrete {
                            sunrise_client::mouse::java_signum(v)
                        } else {
                            v
                        }) * wheel_sensitivity
                    };
                    let d = scaled(raw_y) as f32;
                    if self.context_menu_wheel(lp, d) {
                        return Ok(());
                    }
                    // ScreenEvent.MouseScrolled.Pre: the open screen hears of
                    // the wheel before anything scrolls, and a cancelled turn
                    // scrolls nothing — no bundle, no list, slider or
                    // scrollbar. The hotbar below reads the wheel only while
                    // playing, which the gate excludes. A wheel the pad or the
                    // keyboard's focus made up is not the mouse: it fires
                    // nothing.
                    let scroll = [scaled(raw_x), scaled(raw_y)];
                    if !self.menu_focus_synthetic_pointer() && !self.client.synthetic_input.get() {
                        let modifiers = glfw_modifiers(self.client.modifiers);
                        if let Some(receiver) = self.observed_input_screen(lp) {
                            let mut canceled = false;
                            self.native_screen_mouse_scrolled_pre(
                                lp,
                                &receiver.view(),
                                scroll,
                                modifiers,
                                &mut canceled,
                            );
                            if canceled {
                                return Ok(());
                            }
                            mouse_post = Some(ScreenMousePost::new(
                                receiver,
                                modifiers,
                                ScreenMousePostKind::Scroll(scroll),
                            ));
                            if self.client.screen_state.0.screen_instance != initial_instance {
                                return Ok(());
                            }
                        }
                        if self.observed_screen_view(lp).is_some() {
                            if self.mounted_widget_mouse_scrolled(
                                lp,
                                self.cursor(),
                                scroll,
                                modifiers,
                            ) {
                                if let Some(post) = mouse_post.as_mut() {
                                    post.handled = true;
                                }
                                return Ok(());
                            }
                            if self.client.screen_state.0.screen_instance != initial_instance {
                                return Ok(());
                            }
                        }
                        if mouse_post.is_some() && self.container_wheel(lp, d) {
                            if let Some(post) = mouse_post.as_mut() {
                                post.handled = true;
                            }
                            return Ok(());
                        }
                        if self.client.screen_state.0.screen_instance != initial_instance {
                            return Ok(());
                        }
                    }
                    // Only the topmost overlay is the receiving screen.
                    if let Some(overlay) = self.observed_overlay_now() {
                        let handled = match overlay {
                            "code_of_conduct" => self.code_of_conduct_scroll(d),
                            "dialog" => self.dialog_scroll(d),
                            _ => false,
                        };
                        if let Some(post) = mouse_post.as_mut() {
                            post.handled = handled;
                        }
                        return Ok(());
                    }
                    // The item panel beside a container screen pages on the
                    // wheel over it, as JEI's cancelled MouseScrolled.Pre: the
                    // screen underneath (bundle, creative tabs' list, station)
                    // and the Post event hear nothing of that notch.
                    if d != 0.0 && self.mod_browser_wheel(lp, d) {
                        if let Some(post) = mouse_post.as_mut() {
                            post.handled = true;
                        }
                        return Ok(());
                    }
                    let mut screen_scrolled = false;
                    // Starling: the interface's size (its safe area on a phone), as the title
                    // drew in.
                    let gui = self.gui_size();
                    if self.client.screen == Screen::Playing
                        && let Some(title) = self.client.title.0.as_mut()
                    {
                        if finger {
                            // Starling: a finger's drag scrolls and never cycles a button.
                            title.finger_scroll(d, self.client.cursor, gui);
                        } else {
                            screen_scrolled = title.scroll_worlds(d, self.client.cursor, gui);
                        }
                    }
                    // MouseHandler.onScroll: the hotbar (or the spectator
                    // menu) takes the wheel only when no screen is open; a
                    // book, lectern, sign or prompt drawn over gameplay is one.
                    if self.hotbar_takes_wheel(lp) {
                        let scroll =
                            self.client
                                .mouse
                                .on_scroll(raw_x, raw_y, discrete, wheel_sensitivity);
                        let (horizontal_steps, vertical_steps) =
                            scroll.map_or((0, 0), |(_, steps)| steps);
                        if self.hotbar_scroll_canceled(
                            lp,
                            [scaled(raw_x), scaled(raw_y)],
                            [horizontal_steps, vertical_steps],
                        ) {
                            return Ok(());
                        }
                        let Some((wheel, _)) = scroll else {
                            return Ok(());
                        };
                        self.hotbar_wheel_step(lp, wheel, vertical_steps);
                    }
                    match self.client.screen {
                        // ChatScreen.mouseScrolled always takes the wheel.
                        Screen::Chat => {
                            self.chat_scroll(d);
                            screen_scrolled = true;
                        }
                        Screen::Social => screen_scrolled |= self.social_scroll(lp, d),
                        Screen::CommandBlock => screen_scrolled |= self.command_block_scroll(d),
                        Screen::Options => screen_scrolled |= self.options_scroll(lp, d, finger)?,
                        _ => {}
                    }
                    // AbstractContainerScreen.mouseScrolled: a bundle under the
                    // cursor takes the wheel before the screen's own scrolling.
                    let bundle = bundles::takes_bundle_wheel(self.client.screen)
                        && d != 0.0
                        && self.bundle_scroll(lp, scaled(raw_x), scaled(raw_y));
                    if bundle {
                        screen_scrolled = true;
                    }
                    if self.client.screen == Screen::Creative
                        && d != 0.0
                        && !bundle
                        && self
                            .client
                            .creative_screen
                            .0
                            .can_scroll(&self.common.pack.names)
                    {
                        self.client
                            .creative_screen
                            .0
                            .wheel(f64::from(d), &self.common.pack.names);
                        screen_scrolled = true;
                    }
                    if self.client.screen == Screen::Inventory
                        && d != 0.0
                        && !bundle
                        && self.station_scroll(lp, d)
                    {
                        screen_scrolled = true;
                    }
                    screen_scrolled |= match self.client.screen {
                        Screen::Stats if d != 0.0 => self.stats_scroll(lp, d),
                        Screen::WorldOptions if d != 0.0 => self.world_options_scroll(lp, d),
                        Screen::ServerLinks if d != 0.0 => self.server_links_scroll(d),
                        Screen::DebugOptions if d != 0.0 => self.debug_options_scroll(d),
                        Screen::Advancements => self.advancements_scroll(lp, scroll[0] as f32, d),
                        _ => false,
                    };
                    if let Some(post) = mouse_post.as_mut() {
                        post.handled = screen_scrolled;
                    }
                }
                WindowEvent::MouseInput { state, button, .. } => {
                    let pressed = state == ElementState::Pressed;
                    let code = glfw_button(button);
                    let modifiers = glfw_modifiers(self.client.modifiers);
                    let synthetic = self.menu_focus_synthetic_pointer();
                    let mouse_source = if synthetic {
                        context_menu::MouseSource::Game
                    } else {
                        origin.into()
                    };
                    if self.context_menu_mouse(lp, mouse_source, button, pressed) {
                        return Ok(());
                    }
                    // Vanilla `MouseHandler.onButton`: take mouse-bound screenshot before screens when no overlay is active.
                    if !synthetic
                        && pressed
                        && self.client.reload_overlay.is_none()
                        && sunrise_client::keybinds::mouse_name(button)
                            == self.client.settings.keys.get("key.screenshot")
                        && self.screenshot_action()
                    {
                        return Ok(());
                    }
                    let owned_release = std::mem::take(&mut self.client.container_owned_up);
                    let had_screen = self.mod_mappings_screen_open() || self.remote_loading(lp);
                    let receiver = (!synthetic)
                        .then(|| self.observed_input_screen(lp))
                        .flatten();
                    let title_mode = (self.client.screen == Screen::Playing
                        && !self.screen_over_playing())
                    .then(|| {
                        self.client
                            .title
                            .0
                            .as_ref()
                            .map(sunrise_client::title::Title::mode_activation)
                    })
                    .flatten();
                    let press_millis = mouse_press_millis.filter(|_| receiver.is_some());
                    let double_click = press_millis.is_some_and(|millis| {
                        self.client.screen_state.0.is_double_click(
                            millis,
                            initial_instance,
                            title_mode,
                            code,
                        )
                    });
                    if !synthetic {
                        self.track_drag_button(button, pressed);
                    }
                    if pressed {
                        self.mod_browser_other_press(button == MouseButton::Left);
                    }
                    if !self.client.synthetic_input.get()
                        && let Some(receiver) = &receiver
                    {
                        let mut canceled = false;
                        if pressed {
                            self.native_screen_mouse_button_pressed_pre(
                                lp,
                                &receiver.view(),
                                code,
                                modifiers,
                                double_click,
                                &mut canceled,
                            );
                        } else {
                            self.native_screen_mouse_button_released_pre(
                                lp,
                                &receiver.view(),
                                code,
                                modifiers,
                                &mut canceled,
                            );
                        }
                        if canceled {
                            // A vetoed release of a press on the item panel
                            // drops its item, sending nothing.
                            if !pressed && button == MouseButton::Left {
                                self.mod_browser_release_vetoed();
                            }
                            if self.client.screen_state.0.screen_instance == initial_instance
                                && let Some(millis) = press_millis
                            {
                                self.client.screen_state.0.record_click(
                                    millis,
                                    initial_instance,
                                    title_mode,
                                    code,
                                );
                            }
                            return Ok(());
                        }
                    }
                    // The left release of a press on the item panel's list is
                    // the panel's, even once its menu closed or was replaced:
                    // no screen, mounted widget or container hook hears it.
                    let panel_release =
                        !pressed && button == MouseButton::Left && self.mod_browser_release(lp);
                    let mut handled = owned_release || panel_release;
                    if !panel_release
                        && self.client.screen_state.0.screen_instance == initial_instance
                    {
                        let inventory_release = !pressed
                            && matches!(self.client.screen, Screen::Inventory | Screen::Creative)
                            && self.observed_overlay_now().is_none()
                            && !self.remote_loading(lp);
                        let native_child = pressed.then(|| self.native_pointer_child()).flatten();
                        if let Some(child) = native_child {
                            // A hit belongs to the first ordered child even if it declines.
                            // Only the child's own answer can change focus.
                            let accepted = self.route_screen_button_with_overrides(
                                lp,
                                button,
                                code,
                                true,
                                double_click,
                            )?;
                            if accepted
                                && button == MouseButton::Left
                                && self.client.screen_state.0.screen_instance == initial_instance
                            {
                                self.focus_native_pointer_child(child);
                            }
                            handled = true;
                        } else {
                            if !owned_release
                                && !inventory_release
                                && !self.key_focus_driving()
                                && self.observed_screen_view(lp).is_some()
                            {
                                let mouse = self.cursor();
                                handled = if pressed {
                                    self.mounted_widget_mouse_clicked(
                                        lp,
                                        mouse,
                                        code,
                                        modifiers,
                                        double_click,
                                    )
                                } else {
                                    self.mounted_widget_mouse_released(lp, mouse, code, modifiers)
                                };
                            }
                            if !handled
                                && self.client.screen_state.0.screen_instance == initial_instance
                            {
                                handled = receiver.is_some()
                                    && self.container_mouse(lp, button, pressed, false);
                            }
                            if !handled
                                && self.client.screen_state.0.screen_instance == initial_instance
                            {
                                handled = self.route_screen_button_with_overrides(
                                    lp,
                                    button,
                                    code,
                                    pressed,
                                    double_click,
                                )?;
                            }
                        }
                        if inventory_release
                            && !handled
                            && self.client.screen_state.0.screen_instance == initial_instance
                            && !self.key_focus_driving()
                            && self.observed_screen_view(lp).is_some()
                        {
                            handled = self.mounted_widget_mouse_released(
                                lp,
                                self.cursor(),
                                code,
                                modifiers,
                            );
                        }
                    }
                    if had_screen {
                        self.settle_title_mode(lp);
                        title_settled = true;
                    }
                    if let Some(receiver) = receiver {
                        handled = self.screen_button_post(
                            lp,
                            &receiver,
                            code,
                            pressed,
                            modifiers,
                            double_click,
                            handled,
                        );
                    }
                    if handled
                        && self.client.screen_state.0.screen_instance == initial_instance
                        && let Some(millis) = press_millis
                    {
                        self.client.screen_state.0.record_click(
                            millis,
                            initial_instance,
                            title_mode,
                            code,
                        );
                    }
                    // Only the unhandled edge, with no screen now open, reaches mappings.
                    if handled
                        || self.mod_mappings_screen_open()
                        || self.remote_loading(lp)
                        || self.client.reload_overlay.is_some()
                        || self.client.pending_entry.0.is_some()
                        || self.client.integrated_starting.is_some()
                        || self.client.pending_save.0.is_some()
                    {
                        return Ok(());
                    }
                    if pressed && !synthetic {
                        self.mod_mappings_button(button, true);
                    }
                    if pressed && !self.client.captured && !had_screen {
                        self.capture(lp, true);
                        return Ok(());
                    }
                    let input = sunrise_client::keybinds::mouse_name(button);
                    if self.key_mapping_canceled(lp, Some(input.as_str()), pressed) {
                        self.client.physical_buttons.remove(&button);
                        return Ok(());
                    }
                    if pressed && self.client.settings.keys.get("key.smoothCamera") == input {
                        self.smooth_camera_action();
                    }
                    self.mapped_mouse_event(lp, button, &input, pressed)?;
                }
                WindowEvent::RedrawRequested => {
                    let flight_spans = self
                        .client
                        .flight
                        .0
                        .as_ref()
                        .filter(|flight| flight.raw)
                        .map(|_| sunrise_level::spans::record_frame());
                    sunrise_level::spans::time("recover_device", || self.recover_device(lp))?;
                    self.observe_fullscreen(lp);
                    self.sync_ime(lp);
                    let now = Instant::now();
                    let cpu_at_redraw = if cfg!(windows) && !self.client.profile.perf.capturing() {
                        None
                    } else {
                        sunrise_level::spans::thread_cpu()
                    };
                    sunrise_threads::work::tick_start();
                    let previous = self.client.previous;
                    let elapsed = now.duration_since(previous);
                    self.client.frame_ticks = elapsed.as_secs_f32() * 20.0;
                    self.client.previous = now;
                    let booked = self.client.profile.unbooked.take();
                    let started = self
                        .client
                        .profile
                        .perf
                        .at(booked.as_ref().map_or(previous, |frame| frame.started));
                    if !self.client.profile.perf.includes_frame(started) {
                        sunrise_level::spans::take_raw();
                    }
                    if let Some(frame) = &booked {
                        let ended = self.client.profile.perf.at(now);
                        self.record_perf_frame(
                            lp,
                            started,
                            ended,
                            now.duration_since(frame.started).as_secs_f32() * 1000.0,
                            cpu_at_redraw.zip(frame.cpu_at_redraw).map(|(end, start)| {
                                end.saturating_sub(start).as_secs_f32() * 1000.0
                            }),
                            frame.gpu_ms,
                            &frame.spans,
                        );
                    }
                    self.client.upload_pace.frame(elapsed);
                    // Arrow-key camera controls belong to gameplay; chat and
                    // other screens use the same keys for their own navigation.
                    if self.client.screen == Screen::Playing
                        && self.client.title.0.is_none()
                        && self.client.sign_edit.is_none()
                        && self.client.book.is_none()
                        && !self.dialog_open()
                    {
                        let turn = |k| f32::from(u8::from(self.client.keys.raw(&k)));
                        let secs = elapsed.as_secs_f32().min(0.1);
                        let yaw = (turn(KeyCode::ArrowRight) - turn(KeyCode::ArrowLeft)) * 90.0;
                        let pitch = (turn(KeyCode::ArrowDown) - turn(KeyCode::ArrowUp)) * 90.0;
                        if yaw != 0.0 || pitch != 0.0 {
                            // 90 degrees a second, as `Entity.turn` degrees.
                            self.apply_player_turn(
                                lp,
                                f64::from(yaw * secs / 0.15),
                                f64::from(pitch * secs / 0.15),
                            );
                        }
                    }
                    if self.client.title.0.is_none() {
                        if !self.common.is_logical_server() && self.client.remote.is_none() {
                            return Err(
                                "client frame has neither title screen nor remote connection"
                                    .into(),
                            );
                        }
                        sunrise_level::spans::time("update_world", || self.client_update_world(lp));
                    } else if let Err(e) =
                        sunrise_level::spans::time("poll_remote", || self.poll_remote(lp))
                    {
                        log::warn!("Sunrise: {e}");
                    }
                    let updated = Instant::now();
                    self.track_toggle_screens();
                    self.heal_hold_latches();
                    sunrise_hooks::engine::published(self.is_published());
                    self.update_window_title(lp);
                    self.report_activity(lp);
                    let target = self.tick_target_millis(lp);
                    let steps = self.common.clock.advance(elapsed, target);
                    if steps > 0
                        && self.client.title.0.is_none()
                        && let Err(e) = self.poll_remote_before_tick(lp)
                    {
                        log::warn!("Sunrise: {e}");
                    }
                    self.client_tick_steps(lp, steps, Some(event_loop))?;
                    self.extras_frame(lp, elapsed);
                    self.follow_retry(lp)?;
                    self.apply_mouse_look(lp);
                    self.advance_flight(lp);
                    self.tick_world_icon();
                    let ticked = Instant::now();
                    let limit = self.framerate_limit(lp);
                    let rendered = limit != 0 && self.render_and_flip(lp, elapsed)?;
                    self.native_frame_end(lp)?;
                    // Drain once for both the raw flight and the slow-frame/capture route.
                    let frame_spans = if sunrise_level::spans::recording_here() {
                        sunrise_level::spans::take_raw()
                    } else {
                        Vec::new()
                    };
                    let block_entity_work = flight_spans.as_ref().map_or(
                        [0; 2],
                        sunrise_level::spans::FrameRecording::block_entity_work,
                    );
                    drop(flight_spans);
                    let mut own_work = None;
                    let mut diagnostic_sample = None;
                    // Starling: the frame for the performance test's averages (perf_lab.rs).
                    let mut lab_sample = None;
                    if let Some(r) = self.client.renderer.0.as_mut() {
                        let cpu = now.elapsed().saturating_sub(r.last_wait);
                        sunrise_threads::work::tick_end(cpu.as_nanos() as u64);
                        let ms = |d: Duration| d.as_secs_f32() * 1000.0;
                        let gpu = if rendered {
                            r.gpu_times.last().copied()
                        } else {
                            None
                        };
                        own_work = Some(gpu);
                        if rendered {
                            lab_sample = Some((ms(elapsed), ms(cpu), gpu));
                            let g = &self.client.settings.sunrise;
                            // The scale while Dynamic Resolution moves it on its own.
                            let dynamic_scale = g
                                .dynamic_resolution
                                .then(|| self.client.dynamic_resolution.scale(g.resolution_scale));
                            let times = sunrise_hooks::perf::FrameTimes::new(
                                ms(elapsed),
                                ms(cpu),
                                r.gpu_times.last().copied(),
                                dynamic_scale,
                            );
                            sunrise_hooks::engine::frame_timed(&times);
                            // Starling: whether the GPU timer times frames at all here (the
                            // overlay read 0 ms of GPU on a phone): once at the first timed
                            // frame, once if 600 frames went by untimed.
                            {
                                use std::sync::atomic::{AtomicU32, Ordering};
                                static UNTIMED: AtomicU32 = AtomicU32::new(0);
                                match r.gpu_times.last() {
                                    Some(gpu)
                                        if UNTIMED.swap(u32::MAX, Ordering::Relaxed)
                                            != u32::MAX =>
                                    {
                                        log::info!(
                                            "Starling: GPU timer: first timed frame {gpu:.2} ms ({} gpu times)",
                                            r.gpu_times.len()
                                        );
                                    }
                                    None if {
                                        let n = UNTIMED.load(Ordering::Relaxed);
                                        if n != u32::MAX {
                                            UNTIMED.store(n + 1, Ordering::Relaxed);
                                        }
                                        n == 600
                                    } =>
                                    {
                                        log::warn!(
                                            "Starling: GPU timer: 600 frames and none timed (timer {})",
                                            if r.gpu_timer_on() { "on" } else { "off" }
                                        );
                                    }
                                    _ => {}
                                }
                            }
                            if let Some(&gpu) = r.gpu_times.last() {
                                self.client.gpu_utilization =
                                    f64::from(gpu) * 100.0 / f64::from(ms(cpu).max(0.001));
                            }
                            let settled = self.client.screen == Screen::Playing
                                && !self.client.streaming.terrain_loading();
                            frame_autotune::observe(
                                &self.client.settings.sunrise,
                                settled,
                                (
                                    &mut self.client.gpu_culling_auto,
                                    &mut self.client.dynamic_resolution,
                                ),
                                r,
                                (ms(cpu), ms(elapsed)),
                            );
                            self.client.frame_stats.record_cpu(ms(cpu));
                            let render = r.last_encode;
                            self.client.frame_stats.record_phases([
                                ms(updated - now),
                                ms(ticked - updated),
                                ms(ticked.elapsed().saturating_sub(r.last_wait + render)),
                                ms(render),
                            ]);
                            let stats = r.static_block_entity_frame_stats();
                            self.client.frame_stats.record_block_entities(
                                sunrise_sim::perf_types::RenderCacheStats {
                                    snapshot_rebuilds: stats.snapshot_rebuilds,
                                    snapshot_bytes_built: stats.snapshot_bytes_built,
                                    static_bytes_uploaded: stats.static_bytes_uploaded,
                                    static_entities_drawn: stats.static_entities_drawn,
                                    dynamic_entities_drawn: stats.dynamic_entities_drawn,
                                },
                            );
                        }
                        self.client.frame_stats.record_gpu(&r.gpu_times);
                        if rendered && crate::performance::active() {
                            let ms = |d: Duration| d.as_secs_f32() * 1000.0;
                            crate::performance::slow_frame(ms(cpu), &frame_spans);
                            diagnostic_sample = crate::performance::record(
                                ms(elapsed),
                                ms(cpu),
                                &r.gpu_times,
                                [
                                    ms(updated - now),
                                    ms(ticked - updated),
                                    ms(ticked
                                        .elapsed()
                                        .saturating_sub(r.last_wait + r.last_encode)),
                                    ms(r.last_encode),
                                ],
                            );
                            if let Some(row) = diagnostic_sample.as_mut() {
                                row["gpu_passes"] = r.diagnostic_pass_times();
                            }
                        }
                        r.gpu_times.clear();
                        self.platform_frame_hint(lp, rendered, cpu);
                    }
                    if let Some(sample) = diagnostic_sample {
                        let context = self.diagnostic_context(lp);
                        crate::performance::submit(sample, context);
                    }
                    self.platform_diagnostic_heartbeat();
                    if let Some((frame, cpu, gpu)) = lab_sample {
                        self.stats_frame(frame, cpu, gpu);
                    }
                    self.perf_lab_frame(lp, lab_sample);
                    self.limit_frame(limit);
                    let paused = self.pauses_game();
                    if paused != self.common.pause {
                        let mut cancel = false;
                        self.native_client_pause_change_pre(lp, paused, &mut cancel);
                        if !cancel {
                            self.common.pause = paused;
                            self.native_client_pause_change_post(lp, paused);
                        }
                    }
                    if let Some(server) = &self.client.integrated {
                        server.set_paused(self.common.pause);
                        server.set_distances(
                            self.client.settings.render_distance,
                            self.client.settings.simulation_distance,
                            self.client.settings.entity_distance,
                        );
                    }
                    self.common.clock.end_frame(self.common.pause);
                    self.poll_screenshot_writes(lp);
                    let mut consumed = !self.client.chat_ui.screenshot_messages.is_empty();
                    let finished = self
                        .client
                        .renderer
                        .0
                        .as_mut()
                        .and_then(|r| r.screenshot_result.take())
                        .and_then(|result| match result {
                            Ok(pending) => self.save_screenshot(lp, pending),
                            Err(error) => {
                                let result = Err(error);
                                self.finish_screenshot(lp, &result, None);
                                Some(result)
                            }
                        });
                    if let Some(result) = &finished
                        && let Some(reply) = self.client.pending_screenshot.0.take()
                    {
                        let inline = self.client.inline_screenshot.take().map(|path| {
                            let png = std::fs::read(&path);
                            let _ = std::fs::remove_file(&path);
                            png
                        });
                        let _ = reply.send(
                            match (result, inline) {
                                (Ok([w, h]), None) => {
                                    serde_json::json!({ "ok": true, "width": w, "height": h })
                                }
                                (Ok([w, h]), Some(Ok(png))) => serde_json::json!({
                                    "ok": true,
                                    "width": w,
                                    "height": h,
                                    "png_base64": sunrise_client::control::base64(&png),
                                }),
                                (Ok(_), Some(Err(e))) => {
                                    serde_json::json!({ "error": e.to_string() })
                                }
                                (Err(e), _) => serde_json::json!({ "error": e }),
                            }
                            .to_string(),
                        );
                        consumed = true;
                    }
                    if let Some(result) = self
                        .client
                        .renderer
                        .0
                        .as_mut()
                        .and_then(|r| r.capture_result.take())
                        && let Some(reply) = self.client.pending_render_capture.0.take()
                    {
                        let value = result.unwrap_or_else(|e| serde_json::json!({ "error": e }));
                        let _ = reply.send(value.to_string());
                    }
                    // A result nobody asked for was the world icon's
                    // (`tick_world_icon`): a failure tries again a second
                    // later, as `tryTakeScreenshotIfNeeded` does.
                    if !consumed && let Some(Err(error)) = finished {
                        log::warn!("Sunrise: couldn't save the world icon: {error}");
                    }
                    self.record_streaming_work(lp, rendered, block_entity_work, &frame_spans);
                    if let Some(gpu_ms) = own_work {
                        self.client.profile.unbooked = Some(profile_capture::UnbookedFrame {
                            started: now,
                            cpu_at_redraw,
                            gpu_ms,
                            spans: frame_spans,
                        });
                    }
                    if rendered {
                        self.client
                            .frame_stats
                            .record(elapsed.as_secs_f32() * 1000.0);
                        if sunrise_threads::alloc_count::ON {
                            self.record_frame_allocs();
                        }
                        self.client
                            .debug_charts
                            .frame_times
                            .log(elapsed.as_nanos() as i64);
                        if self.client.frames == 0 {
                            // The launcher times Play to this line (https://github.com/sunrise-org/sunrise-launcher/blob/main/src/perf.rs).
                            log::info!(
                                "Sunrise: first frame after {} ms",
                                self.client.started.elapsed().as_millis()
                            );
                            // Runs that skip the loading screen show the window here.
                            self.platform_first_frame();
                        }
                        if self.client.title.0.is_some() {
                            self.client.perf.title_shown();
                        }
                        if self.client.title.0.is_none()
                            && self.client.screen == Screen::Playing
                            && lp.common.pl.player.is_some()
                        {
                            self.client.perf.frame(
                                elapsed.as_secs_f32() * 1000.0,
                                booked.as_ref().map_or(&[], |frame| frame.spans.as_slice()),
                            );
                            if startup::filling() {
                                let mut fill: Vec<(&'static str, usize)> =
                                    self.client.streaming.stages().to_vec();
                                fill.push(("resident", lp.common.lv.world.chunks.len()));
                                fill.push(("uploads", self.client.pending_uploads.0.len()));
                                fill.push(("backlog", self.remote_backlog()));
                                startup::counters("world.fill", &fill);
                            }
                            if startup::on() {
                                startup::view_filled(
                                    lp.common.lv.world.chunks.len(),
                                    self.client.streaming.pending()
                                        + self.client.pending_uploads.0.len()
                                        + self.remote_backlog(),
                                    self.client.streaming.radius.max(0) as u32,
                                );
                            }
                            self.client.world_frames += 1;
                        }
                        self.client.frames += 1;
                        self.client.fps_frames += 1;
                        sunrise_level::crash::debug_crash_tick();
                        sunrise_level::crash::relay_worker_panic();
                        if self.client.fps_at.elapsed() >= Duration::from_secs(1) {
                            self.client.fps = self.client.fps_frames as f32
                                / self.client.fps_at.elapsed().as_secs_f32();
                            self.client.fps_frames = 0;
                            self.client.fps_at = Instant::now();
                        }
                        if self
                            .common
                            .options
                            .frames
                            .is_some_and(|f| self.client.frames >= f)
                            || self
                                .common
                                .options
                                .world_frames
                                .is_some_and(|f| self.client.world_frames >= f)
                        {
                            event_loop.exit();
                        }
                    }
                }
                _ => {}
            }

            Ok(())
        })();
        if let Some(post) = mouse_post
            && result.is_ok()
        {
            self.screen_mouse_post(lp, post);
        }
        if let Err(e) = result {
            self.common.error = Some(e);
            event_loop.exit();
        }
        title_settled
    }
    #[allow(dead_code)]
    #[sunrise_mod_api_macros::replaceable]
    pub fn hud_layers(&mut self, lp: &mut crate::game::ClientTurn, size: [u32; 2]) -> HudBatch {
        self.hud_layers_for_frame(lp, self.full_gui_frame_for(size))
    }

    #[inline(always)]
    pub fn hud_layers_for_frame(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        frame: sunrise_client::window::GuiFrame,
    ) -> HudBatch {
        let mut batch = HudBatch::scratch([1, 1]);
        self.hud_layers_for_frame_into(lp, frame, &mut batch);
        batch
    }
    /// [`Self::hud_layers_for_frame`] into a reused batch, which it resets first.
    #[inline(always)]
    pub fn hud_layers_for_frame_into(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        frame: sunrise_client::window::GuiFrame,
        batch: &mut HudBatch,
    ) {
        let standalone = !sunrise_client::widgets::in_override_pass();
        let recycled = std::mem::replace(batch, HudBatch::scratch([1, 1]));
        *batch =
            self.with_screen_widget_overrides(|this| this.hud_layers_body(lp, frame, recycled));
        if standalone {
            self.draw_pending_widget_tooltip(lp, batch);
        }
    }
    #[sunrise_mod_api_macros::replaceable]
    fn hud_layers_body(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        frame: sunrise_client::window::GuiFrame,
        mut batch: HudBatch,
    ) -> HudBatch {
        use sunrise_client::gui_layers::VanillaGuiLayer;

        self.client.hud_status_heights = Default::default();
        self.client.hud_status_heights_set.set(None);
        self.client.subtitles.deferred.set(false);
        batch.reset_for_frame(&frame);
        // GlobalSettingsUniform's GameTime, for a resource pack's text shader.
        batch.game_time = ((self.level_data.game_time.rem_euclid(24000)) as f32
            + self.common.clock.fraction() as f32)
            / 24000.0;
        let menus = self.interface_area(&mut batch);
        let (w, h) = (batch.width, batch.height);
        // HDR calibration ends when its page does, whatever moved the screen
        // off Options (a death screen opened by a server, say).
        if self.client.screen != Screen::Options
            && self.client.chat_ui.options.calibration_window.is_some()
        {
            self.show_calibration((w, h));
        }
        if self.client.screen == Screen::Win {
            let drawn = self.draw_screen_with_pre_hook(lp, &mut batch);
            if drawn {
                self.advance_win_screen();
                self.draw_win_screen(lp, &mut batch);
            }
            // The early return skips the match below: the hooks still see the
            // screen, after its own drawing.
            self.publish_screen_regions(lp, &batch, None);
            self.draw_screen_with_post_hook(lp, &mut batch);
            menus.finish(&mut batch);
            return batch;
        }
        if self.client.screen == Screen::Options && self.client.title.0.is_some() {
            let drawn = self.draw_screen_with_pre_hook(lp, &mut batch);
            self.draw_options(lp, &mut batch, drawn);
            if drawn {
                self.show_calibration((w, h));
            }
            self.publish_screen_regions(lp, &batch, None);
            self.draw_screen_with_post_hook(lp, &mut batch);
            menus.finish(&mut batch);
            return batch;
        }
        if let Some(title) = &mut self.client.title.0
            && std::mem::take(&mut title.onboarding_finished)
        {
            // Options.onboardingAccessibilityFinished.
            self.client.settings.file.set(
                "onboardAccessibility",
                sunrise_client::options_file::V::Bool(false),
            );
            self.client
                .settings
                .save(&sunrise_gameplay_common::game::options_path());
        }
        if let Some(title) = &self.client.title.0 {
            for found in title.lan_found_narrations((w, h)) {
                self.say_system_queued(&found);
            }
        }
        if matches!(self.client.screen, Screen::DebugOptions | Screen::Mod)
            && self.client.title.0.is_some()
        {
            // DebugOptionsScreen or a mod's screen replaces the title; no level
            // HUD is behind it.
            let drawn = self.draw_screen_with_pre_hook(lp, &mut batch);
            if drawn && self.client.screen == Screen::DebugOptions {
                self.draw_debug_options(lp, &mut batch);
            } else if drawn {
                self.draw_mod_screen(lp, &mut batch);
            }
            self.publish_screen_regions(lp, &batch, None);
            self.draw_screen_with_post_hook(lp, &mut batch);
            menus.finish(&mut batch);
            return batch;
        }
        if self.client.title.0.is_some() {
            // TitleScreen.extractRenderState, then ToastManager over it: vanilla
            // draws the toast manager on every screen, so a pack download or a
            // resource-reload failure still shows on the title (#4428).
            // The buttons crates add show by what is installed now: the Mods
            // page's list changes while the title is open.
            let mods = self.client.settings.mods.title_count();
            if let Some(title) = &mut self.client.title.0 {
                title.mods = mods;
            }
            let drawn = self.draw_title_screen_with_pre_hook(lp, &mut batch);
            if drawn && let Some(title) = &self.client.title.0 {
                let tooltip_focus = sunrise_client::title::TooltipFocus {
                    nav: self.screen_focus_rect().and_then(|r| {
                        title.nav_focus_at(
                            batch.width.ceil(),
                            batch.height.ceil(),
                            (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5),
                        )
                    }),
                    keyboard_input: self.client.narration.input_type().is_keyboard(),
                };
                title.draw_with_items(
                    &self.client.gui.atlas,
                    Some(&self.client.client_pack.item_renderer),
                    &mut batch,
                    self.client.cursor,
                    self.client.settings.file.bool("hideSplashTexts"),
                    self.client.settings.file.bool("hideServerAddress"),
                    tooltip_focus,
                    &mut |phase, batch| self.draw_screen_phase(lp, batch, phase),
                );
                self.draw_preset_editor(lp, &mut batch);
            }
            self.draw_title_player(lp, &mut batch);
            // ScreenEvent.Render.Post over the title's own screens: a mod draws
            // over them here (a banner over Create New World, say), and the
            // toasts still come after, as over any screen.
            self.publish_screen_regions(lp, &batch, None);
            self.draw_title_screen_with_post_hook(lp, &mut batch);
            menus.finish(&mut batch);
            return batch;
        }
        // The ToastManager draws over every screen: a server's packs
        // download while the connection screen shows.
        if self.remote_overlay(lp, &mut batch) {
            self.publish_screen_regions(lp, &batch, None);
            menus.finish(&mut batch);
            return batch;
        }
        menus.finish(&mut batch);
        // Hud.extractRenderState: F1 (keyToggleGui) hides camera overlays, the
        // crosshair, hotbar, effects, bars, sidebar, action bar, titles and chat;
        // the sleep overlay, debug screen and open screens still draw.
        let spectator = self.common.spectator(&lp.common);
        let camera = self.camera_player(lp);
        let (full_w, full_h) = (batch.width, batch.height);
        let mut gui_canceled = false;
        self.native_render_gui_pre(lp, &mut gui_canceled);
        // F1 hides vanilla drawing; RenderGuiEvent.Pre instead cancels the layer walk.
        let hide_hud = self.client.chat_ui.hide_gui;
        let show_hud = !hide_hud && !gui_canceled;
        // A screen that keeps the in-game UI defers subtitles to its background,
        // even under F1. With no screen, Gui draws them after the debug overlay.
        let book_or_sign = self.client.book.is_some() || self.client.sign_edit.is_some();
        let subtitles = subtitles(
            show_hud,
            if self.client.server_packs.0.prompt.is_some() {
                Some(false)
            } else if self.client.screen != Screen::Playing || book_or_sign {
                Some(in_game_ui(self.client.screen, book_or_sign))
            } else {
                None
            },
        );
        let dispatch_hud = !gui_canceled;
        // Whether the player list's layer ran its vanilla body, which polls the world's skins.
        let mut tab_list_drawn = false;
        self.client.hud_layer_next = dispatch_hud.then_some(0);
        let (w, h) = (full_w, full_h);
        let (wi, hi) = (w as i32, h as i32);
        self.client.chat_ui.room = self.hud_room(w, h, show_hud);
        // Starling: the HUD keeps to the screen's safe area (`hud_safe_insets`), from the hotbar on;
        // what covers the view (the spyglass, the crosshair, the sleep overlay) takes all of it.
        let margins = self.hud_safe_insets(&batch);
        let mut area = None;
        if dispatch_hud {
            if show_hud {
                self.draw_spyglass(lp, &mut batch);
            }
            let indicator = if show_hud {
                sunrise_client::android_controls::attack_indicator(
                    self.client.settings.attack_indicator,
                    !self.touch_hides_crosshair(lp),
                )
            } else {
                0
            };
            let crosshair_attack = (indicator == 1).then(|| {
                let speed = self.main_hand_attack_speed(lp);
                (
                    self.client.hand_strength.scale(0.0, speed),
                    sunrise_sim::attack_strength::delay(speed),
                )
            });
            self.gui_layer(
                lp,
                VanillaGuiLayer::Crosshair,
                &mut batch,
                &mut |g, lp, batch| {
                    // F3's 3D crosshair takes the 2D one's place. A spectator only sees it over
                    // something to open (`Hud.extractCrosshair`). These guards only gate vanilla paint.
                    if show_hud
                        && g.client.camera_type.is_first_person()
                        && (!spectator || g.spectator_crosshair(lp))
                        && !g.debug_crosshair()
                        && !g.overlay_holds_view()
                        && !g.touch_hides_crosshair(lp)
                        && (g.client.screen != Screen::Creative || CREATIVE_SHIFT.get() == 0.0)
                    {
                        let full = crosshair_attack.is_some_and(|(strength, delay)| {
                            hud_layout::full_attack_indicator(
                                strength,
                                delay,
                                g.crosshair_living(lp),
                            )
                        });
                        let [_, _, width, height] = batch.target_rect();
                        let (crosshair_w, crosshair_h) = if batch.content_clip().is_some() {
                            (width.ceil() as i32, height.ceil() as i32)
                        } else {
                            (wi, hi)
                        };
                        let start = batch.vertices.len();
                        let draws = hud_layout::crosshair(
                            crosshair_w,
                            crosshair_h,
                            crosshair_attack.map(|(strength, _)| strength),
                            full,
                        );
                        hud_layout::paint(batch, &g.client.gui.atlas, &draws);
                        batch.shift_to_target_since(start, [0.0; 2]);
                    }
                },
            );
            area = Some(hud_room::HudArea::begin(&mut batch, margins));
            let (full_wi, full_hi) = (wi, hi);
            let (w, h) = (batch.width, batch.height);
            let (wi, hi) = (w as i32, h as i32);
            self.client.chat_ui.room = self.hud_room(w, h, show_hud);
            self.gui_layer(
                lp,
                VanillaGuiLayer::Hotbar,
                &mut batch,
                &mut |g, lp, batch| {
                    if !show_hud {
                        return;
                    }
                    if spectator {
                        g.draw_spectator_hotbar(batch, g.own_player_is_spectator(lp));
                    } else if let Some((inputs, source)) = g.camera_hotbar(lp, camera) {
                        g.draw_item_hotbar(lp, batch, [wi, hi], &inputs, source);
                        if indicator == 2 {
                            // Items and arm follow the camera; the charge belongs to the local player.
                            let mut progress = g
                                .client
                                .hand_strength
                                .scale(0.0, g.main_hand_attack_speed(lp));
                            g.native_hotbar_attack_indicator_progress(
                                lp,
                                crate::game::native_hooks::HotbarAttackIndicatorProgressCall {
                                    progress: &mut progress,
                                },
                            );
                            let mut draws = Vec::new();
                            // Starling: on a phone the indicator goes to the side the player chose.
                            hud_layout::hotbar_attack_indicator_on(
                                wi,
                                hi,
                                inputs.right_handed,
                                inputs.offhand,
                                MOBILE_PLATFORM
                                    .then_some(g.client.settings.touch.attack_indicator_left),
                                progress,
                                &mut draws,
                            );
                            hud_layout::paint(batch, &g.client.gui.atlas, &draws);
                        }
                    }
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::Effects,
                &mut batch,
                &mut |g, lp, batch| {
                    if show_hud {
                        g.draw_effect_icons(lp, batch);
                    }
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::BossOverlay,
                &mut batch,
                &mut |g, lp, batch| {
                    if show_hud {
                        g.draw_boss_bars(lp, batch);
                    }
                },
            );
            if show_hud {
                self.draw_extras(lp, &mut batch);
            }

            let mut status_rows = Vec::new();
            let mount = if !show_hud {
                None
            } else {
                self.camera_vehicle_health(lp, camera)
            };
            // NeoForge applies hudVisible and survivalVisible to the vanilla bodies only.
            let show_survival_status = show_hud && self.can_hurt_player(lp);
            self.gui_layer(
                lp,
                VanillaGuiLayer::PlayerHealth,
                &mut batch,
                &mut |g, lp, batch| {
                    if !show_survival_status {
                        return;
                    }
                    let Some((inputs, kind)) = g.camera_health_inputs(lp, camera) else {
                        return;
                    };
                    status_rows.clear();
                    g.client.health_hud.health_level(
                        &inputs,
                        kind,
                        wi,
                        hi,
                        &mut g.client.hud_status_heights,
                        &mut status_rows,
                    );
                    hud_layout::paint(batch, &g.client.gui.atlas, &status_rows);
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::ArmorLevel,
                &mut batch,
                &mut |g, lp, batch| {
                    if !show_survival_status {
                        return;
                    }
                    let Some(armor) = g.camera_armor(lp, camera) else {
                        return;
                    };
                    status_rows.clear();
                    hud_layout::armor_level(
                        armor,
                        wi,
                        hi,
                        &mut g.client.hud_status_heights,
                        &mut status_rows,
                    );
                    hud_layout::paint(batch, &g.client.gui.atlas, &status_rows);
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::FoodLevel,
                &mut batch,
                &mut |g, lp, batch| {
                    if !show_survival_status || mount.is_some_and(|(hearts, _)| hearts != 0) {
                        return;
                    }
                    let Some(inputs) = g.camera_food_inputs(lp, camera) else {
                        return;
                    };
                    status_rows.clear();
                    g.client.health_hud.food_level(
                        &inputs,
                        wi,
                        hi,
                        &mut g.client.hud_status_heights,
                        &mut status_rows,
                    );
                    hud_layout::paint(batch, &g.client.gui.atlas, &status_rows);
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::VehicleHealth,
                &mut batch,
                &mut |g, _lp, batch| {
                    let Some((hearts, health)) = mount else {
                        return;
                    };
                    status_rows.clear();
                    hud_layout::vehicle_health(
                        wi,
                        hi,
                        hearts,
                        health,
                        &mut g.client.hud_status_heights,
                        &mut status_rows,
                    );
                    hud_layout::paint(batch, &g.client.gui.atlas, &status_rows);
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::AirLevel,
                &mut batch,
                &mut |g, lp, batch| {
                    if !show_survival_status {
                        return;
                    }
                    let Some((inputs, sound_at)) = g.camera_air_inputs(lp, camera) else {
                        return;
                    };
                    status_rows.clear();
                    let pop_sound = g.client.health_hud.air_level(
                        &inputs,
                        wi,
                        hi,
                        &mut g.client.hud_status_heights,
                        &mut status_rows,
                    );
                    hud_layout::paint(batch, &g.client.gui.atlas, &status_rows);
                    // Hud.playAirBubblePoppedSound: Player.playSound (PLAYERS), heard by this
                    // client only, so another player's bubbles pop silently.
                    if let Some((volume, pitch)) = pop_sound
                        && let Some(at) = sound_at
                    {
                        let players = sunrise_level::sim_settings::SOUND_SOURCES
                            .iter()
                            .position(|s| *s == "player")
                            .unwrap_or(0);
                        let capture = g.client.audio.0.capture.take();
                        g.play_audio_on(lp, players, "ui.hud.bubble_pop", Some(at), volume, pitch);
                        g.client.audio.0.capture = capture;
                    }
                },
            );
            use sunrise_client::locator_bar::ContextualBar;
            // After the health rows (Hud.extractHotbarAndDecorations): jump, locator or XP bar.
            self.gui_layer(
                lp,
                VanillaGuiLayer::ContextualInfoBar,
                &mut batch,
                &mut |g, lp, batch| {
                    if !show_hud {
                        return;
                    }
                    let has_experience = g.can_hurt_player(lp);
                    let contextual = g.contextual_bar(lp);
                    if contextual == ContextualBar::JumpableVehicle {
                        g.draw_jump_bar(lp, batch, wi, hi);
                    }
                    if contextual == ContextualBar::Locator {
                        let (sprite, [x, y, w, h]) =
                            sunrise_client::locator_bar::background(wi, hi);
                        sunrise_client::ui::nine_slice(
                            batch,
                            &g.client.gui.atlas,
                            sprite,
                            x as f32,
                            y as f32,
                            w as f32,
                            h as f32,
                            u32::MAX,
                        );
                    }
                    if has_experience && lp.common.pl.player.is_some() {
                        let atlas = &g.client.gui.atlas;
                        let width = |s: &str| HudBatch::text_width(atlas, s) as i32;
                        let draws = hud_layout::experience_colored(
                            g.client.client_pack.polytone_colors.xp_bar,
                            wi,
                            hi,
                            lp.common.pl.experience.progress,
                            lp.common.pl.experience.level,
                            contextual == ContextualBar::Experience,
                            &width,
                        );
                        hud_layout::paint(batch, atlas, &draws);
                    }
                    if contextual == ContextualBar::Locator {
                        let draws = g.locator_bar_draws(lp, wi, hi);
                        hud_layout::paint(batch, &g.client.gui.atlas, &draws);
                    }
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::SelectedItemName,
                &mut batch,
                &mut |g, lp, batch| {
                    if show_hud && !spectator {
                        g.draw_selected_name(batch, g.can_hurt_player(lp));
                    }
                },
            );
            // Hud.extractSleepOverlay draws even under F1.
            self.gui_layer(
                lp,
                VanillaGuiLayer::SleepOverlay,
                &mut batch,
                &mut |g, lp, batch| {
                    let start = batch.vertices.len();
                    let mut draws =
                        hud_overlays::sleep_overlay(full_wi, full_hi, lp.common.pl.sleep_timer);
                    if !draws.is_empty() && margins != [0.0; 4] {
                        draws.insert(
                            0,
                            hud_layout::GuiDraw::Push(vec![hud_layout::PoseOp::Translate(
                                -margins[0],
                                -margins[1],
                            )]),
                        );
                        draws.push(hud_layout::GuiDraw::Pop);
                    }
                    hud_layout::paint(batch, &g.client.gui.atlas, &draws);
                    batch.shift_to_target_since(start, [0.0; 2]);
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::OverlayMessage,
                &mut batch,
                &mut |g, _lp, batch| {
                    if show_hud {
                        g.draw_overlay_message(batch);
                    }
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::Title,
                &mut batch,
                &mut |g, _lp, batch| {
                    if show_hud {
                        g.draw_title(batch);
                    }
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::ScoreboardSidebar,
                &mut batch,
                &mut |g, _lp, batch| {
                    if show_hud {
                        g.draw_scoreboard(batch);
                    }
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::SubtitleOverlay,
                &mut batch,
                &mut |g, _lp, batch| match subtitles {
                    Subtitles::Hidden => {}
                    Subtitles::Now => g.draw_subtitles(batch),
                    Subtitles::Deferred => g.client.subtitles.deferred.set(true),
                },
            );
            let atlas = &self.client.gui.atlas;
            if show_hud
                && let Some((text, at)) = &self.client.message
                && at.elapsed() < Duration::from_secs(3)
            {
                let tw = HudBatch::text_width(atlas, text);
                batch.text(atlas, text, (w - tw) / 2.0, h - 59.0, u32::MAX, true);
            }
            self.gui_layer(
                lp,
                VanillaGuiLayer::Chat,
                &mut batch,
                &mut |g, lp, batch| {
                    // The chat screen has its own paint site for focused chat.
                    if show_hud && g.client.screen != Screen::Chat && !g.overlay_holds_view() {
                        g.draw_chat(lp, batch);
                    }
                },
            );
            self.gui_layer(
                lp,
                VanillaGuiLayer::TabList,
                &mut batch,
                &mut |g, lp, batch| {
                    // Options polls world skins separately, even if the HUD is hidden.
                    if show_hud && !matches!(g.client.screen, Screen::Chat | Screen::Options) {
                        tab_list_drawn = true;
                        g.draw_tab_list(lp, batch);
                    }
                },
            );
            self.draw_mod_gui_layers(lp, None, &mut batch);
            self.client.hud_layer_next = None;
            self.client.hud_status_heights_set.set(None);
            self.native_render_gui_post(lp, &mut batch);
            self.client.hud_layer_bounds.clear();
        }
        if let Some(area) = area {
            area.finish(&mut batch);
        }
        if dispatch_hud && margins != [0.0; 4] {
            let mut room = sunrise_client::hud_kit::room::Room::new(full_w, full_h);
            for (keep, [x, y, w, h]) in self.client.chat_ui.room.keeps() {
                room.add(keep, [x + margins[0], y + margins[1], w, h]);
            }
            self.client.chat_ui.room = room;
        }
        // Screen.extractBlurredBackground blurs the world and HUD, while the
        // screen's background, widgets, toasts and debug overlay stay sharp.
        batch.blur_at = batch.vertices.len() as u32;
        // PackConfirmScreen takes the open screen's place (it comes back once
        // the prompt is answered): the screen under the prompt isn't drawn.
        let screen = if self.client.server_packs.0.prompt.is_some() || self.client.book.is_some() {
            Screen::Playing
        } else {
            self.client.screen
        };
        let menus = self.interface_area(&mut batch);
        if screen == Screen::Options {
            self.flush_skin_slots();
            self.update_remote_skins(lp);
        } else if !tab_list_drawn {
            // Starling: the world's skins are polled by the player list's layer, which a mod may

            // replace or cancel and F1 or the chat skip; without it the skins of a server's

            // players stayed unloaded until Options was opened.
            self.flush_skin_slots();
            self.update_remote_skins(lp);
            self.publish_tab_object_skins();
        }
        let drawn = self.draw_screen_with_pre_hook(lp, &mut batch);
        let mut region_screen = None;
        match screen {
            Screen::Options => {
                self.draw_options(lp, &mut batch, drawn);
                if drawn {
                    self.show_calibration((w, h));
                }
            }
            _ if !drawn => {}
            Screen::Paused if self.client.pause_menu => self.draw_pause_menu(lp, &mut batch),
            // PauseScreen(false): only its title, at the top.
            Screen::Paused => {
                self.draw_screen_phase(
                    lp,
                    &mut batch,
                    sunrise_client::screen_draw::RenderPhase::Background,
                );
                let title = self.translate_with_fallback("menu.paused", "Game Paused");
                sunrise_client::widgets::begin_screen(|| {
                    sunrise_client::widgets::ScreenInfo::new("paused", title.clone())
                });
                let tw = HudBatch::text_width(&self.client.gui.atlas, &title);
                batch.text(
                    &self.client.gui.atlas,
                    &title,
                    ((batch.width / 2.0).floor() - (tw / 2.0).floor()).floor(),
                    10.0,
                    u32::MAX,
                    true,
                );
                self.draw_screen_phase(
                    lp,
                    &mut batch,
                    sunrise_client::screen_draw::RenderPhase::Foreground,
                );
            }
            Screen::GameModeSwitcher => {
                self.update_gamemode_switcher_hover(w, h);
                self.draw_gamemode_switcher(lp, &mut batch);
            }
            Screen::Dead => self.draw_death_screen(lp, &mut batch),
            Screen::Stats => self.draw_stats(lp, &mut batch),
            Screen::Advancements => self.draw_advancements(lp, &mut batch),
            Screen::Mod => self.draw_mod_screen(lp, &mut batch),
            Screen::WorldOptions => self.draw_world_options(lp, &mut batch),
            Screen::Friends => self.draw_friends_screen(lp, &mut batch),
            Screen::Social => self.draw_social_screen(lp, &mut batch),
            Screen::ServerLinks => self.draw_server_links(lp, &mut batch),
            Screen::ConfirmLink => self.draw_confirm_link(lp, &mut batch),
            Screen::DemoIntro => self.draw_demo_intro(lp, &mut batch),
            Screen::DialogWarning => self.draw_dialog_warning(lp, &mut batch),
            Screen::CommandBlock => self.draw_command_block(lp, &mut batch),
            Screen::BlockEditor => self.draw_block_editor(lp, &mut batch),
            Screen::DebugOptions => self.draw_debug_options(lp, &mut batch),
            Screen::Inventory => {
                if self.draw_inventory(lp, &mut batch) {
                    region_screen = Some(Screen::Inventory);
                }
            }
            Screen::Creative => {
                if self.draw_creative(lp, &mut batch) {
                    region_screen = Some(Screen::Creative);
                }
            }
            Screen::Chat => self.draw_chat_screen(lp, &mut batch),
            Screen::Playing | Screen::Win => {}
        }
        // ScreenEvent.Render.Post: the open screen has drawn itself and its
        // tooltips, so a native mod draws over it here. Overlays drawn over
        // gameplay (books, sign editors, dialogs, prompts) draw after this
        // point and fire `draw_overlay_screen_with_post_hook` in `hud_with_reload`.
        self.publish_screen_regions(lp, &batch, region_screen);
        self.draw_screen_with_post_hook(lp, &mut batch);
        self.draw_saving_indicator(&mut batch);
        if self.client.server_packs.0.prompt.is_none() {
            self.remote_hud(&mut batch);
            self.draw_sign_editor(lp, &mut batch);
            self.draw_book(lp, &mut batch);
        }
        menus.finish(&mut batch);
        batch
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::game) fn hud_with_reload(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        size: [u32; 2],
        reload_overlay: Option<(f32, sunrise_client::level_loading::OverlayFade)>,
    ) -> HudBatch {
        let mut batch = HudBatch::scratch([1, 1]);
        self.hud_with_reload_into(lp, size, reload_overlay, &mut batch);
        batch
    }
    /// [`Self::hud_with_reload`] into a reused batch, which it resets first.
    pub(in crate::game) fn hud_with_reload_into(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        size: [u32; 2],
        reload_overlay: Option<(f32, sunrise_client::level_loading::OverlayFade)>,
        out: &mut HudBatch,
    ) {
        let recycled = std::mem::replace(out, HudBatch::scratch([1, 1]));
        // Gui.extractRenderState passes integer coordinates to the HUD and screen. Keep
        // the projected fractions for input, but draw and hit-test hover at the frame's pixel.
        // Starling: the window's own frame; the menus' safe area is taken out by `in_interface`
        // and `interface_area` (hud_room/starling.rs).
        let frame = self.full_gui_frame_for(size);
        let pointer = self.project_window_cursor_in(frame);
        let hover = pointer.map(|pointer| self.in_interface(frame.hover(pointer)));
        if let Some(hover) = hover {
            self.client.cursor = hover;
        }
        // Off a world (title, options, Win, a prompt before joining) the HUD shows nothing to
        // keep clear of; `hud_layers` fills it in once the world's HUD draws.
        self.sync_interface_cursor(lp, size);
        let (w, h) = frame.size();
        self.client.chat_ui.room = sunrise_client::hud_kit::room::Room::new(w, h);
        // The pack prompt replaces the connecting screen (setScreen), but
        // in game it opens over the world.
        self.settle_title_toasts(lp);
        let mut batch = self.with_screen_widget_overrides(|this| {
            let mut batch = recycled;
            if (this.client.server_packs.0.prompt.is_some()
                || this.client.code_of_conduct.is_some()
                || this.dialog_open())
                && lp.common.pl.player.is_none()
            {
                batch.reset_for_frame(&frame);
            } else {
                this.hud_layers_for_frame_into(lp, frame, &mut batch);
            }
            // Starling: the dialogs and prompts in the menus' safe area, the touch controls
            // between them and the chat bar (hud_room/starling.rs).
            this.draw_interface_overlays(lp, &mut batch);
            batch
        });
        self.draw_pending_widget_tooltip(lp, &mut batch);
        self.draw_overlay_screen_with_post_hook(lp, &mut batch);
        self.draw_context_menu(lp, &mut batch);
        if let Some((bar, fade)) = reload_overlay {
            self.draw_reload_overlay(&mut batch, bar, fade);
        }
        // Gui.extractRenderState draws toasts over the active screen or overlay,
        // after the saving indicator and before the debug overlay.
        self.draw_every_toast(lp, &mut batch);
        // Gui.extractRenderState: the debug overlay comes after the screen
        // and the toasts, so it is over everything, menus included.
        self.draw_debug_overlay(lp, &mut batch, size);
        self.draw_deferred_subtitles(&mut batch);
        // The layers crates registered to draw over everything (`sunrise_hooks::hud`).
        sunrise_client::extras_hud::draw_top_layers(
            sunrise_hooks::hud::engine::all(),
            &mut batch,
            &self.client.gui.atlas,
            self.client.title.0.is_some() || self.client.screen != Screen::Playing,
        );
        self.draw_performance_overlays(lp, &mut batch);
        self.draw_menu_focus(&mut batch);
        self.lift_over_keyboard(&mut batch);
        self.preview_display_safe_zone(&mut batch);
        self.draw_phone_offers(&mut batch);

        // Over the keyboard's lift: the note stays at the top.
        self.draw_imports(&mut batch);
        if let Some((pointer, hover)) = pointer.zip(hover) {
            debug_assert_eq!(
                self.client.cursor, hover,
                "drawing changed the input cursor"
            );
            self.client.cursor = self.in_interface(pointer.subpixel());
        }
        self.client.client_pack.item_renderer.end_gui_frame();
        *out = batch;
    }
    /// `LeverBlock.makeParticle` at full scale: a powered lever puffs one red
    /// dust on the clicking client (`LeverBlock.useWithoutItem`).
    pub(in crate::game::client_side) fn lever_puff(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
    ) {
        assert!(
            !self.is_logical_server(),
            "lever_puff called on Server role"
        );
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let Some(registry_state) = self.common.pack.assets.registry.state(state) else {
            return;
        };
        let prop = |key: &str| registry_state.properties.get(key).map(String::as_str);
        if prop("powered") != Some("true") {
            return;
        }
        // FACING is horizontal; getConnectedDirection is the face's direction.
        let facing = match prop("facing") {
            Some("north") => [0, 0, -1],
            Some("south") => [0, 0, 1],
            Some("west") => [-1, 0, 0],
            Some("east") => [1, 0, 0],
            _ => return,
        };
        let connected = match prop("face") {
            Some("ceiling") => [0, -1, 0],
            Some("floor") => [0, 1, 0],
            _ => facing,
        };
        let at = |base: i32, i: usize| {
            f64::from(base) + 0.5 + 0.1 * f64::from(-facing[i]) + 0.2 * f64::from(-connected[i])
        };
        let p = [at(pos[0], 0), at(pos[1], 1), at(pos[2], 2)];
        self.client.particles.0.add(
            &sunrise_level::particle_options::ParticleOptions::dust([1.0, 0.0, 0.0], 1.0),
            p,
            [0.0; 3],
        );
    }
    /// The entity whose geometry starts at vertex `start` (0: none), for frame
    /// generation to follow its own motion. Each run lasts until the next mark.
    pub(crate) fn mark_motion(&self, start: usize, id: u64) {
        self.client
            .entity_motion
            .borrow_mut()
            .push((start as u32, id));
        // Where its GPU-posed vertices start (`entity_skin`): a shader pack's `at_velocity`
        // follows those too.
        let posed = self.client.skin_frame.borrow().vertices;
        self.client.entity_motion_posed.borrow_mut().push(posed);
    }
    pub(in crate::game) fn pointer_space(
        &self,
        framebuffer: [u32; 2],
    ) -> sunrise_client::window::PointerSpace {
        use sunrise_client::window::PointerSpace;
        match self.client.window.0.as_deref() {
            Some(window) => *self
                .client
                .window_pointer_space
                .get_or_init(|| PointerSpace::from_window(window)),
            _ => PointerSpace::new(framebuffer, 1.0),
        }
    }
    /// Window bookkeeping, shortcuts and overlays before dispatching to the screen. Returns
    /// `true` when an early handler consumed the event.
    fn screen_mouse_moved(&mut self, lp: &mut crate::game::ClientTurn, delta: [f32; 2]) -> bool {
        if self.menu_focus_synthetic_pointer()
            || self.client.synthetic_input.get()
            || delta == [0.0; 2]
            || self.client.screen_grab
            || !mod_api::__private::listened(mod_api::HookId::ScreenMouseMovedPre)
        {
            return false;
        }
        let Some(receiver) = self.observed_input_screen(lp) else {
            return false;
        };
        let mut canceled = false;
        self.native_screen_mouse_moved_pre(
            lp,
            &receiver.view(),
            delta,
            glfw_modifiers(self.client.modifiers),
            &mut canceled,
        );
        canceled
    }
    /// The files of the last drop, fired as one list for the open screen (`Screen.onFilesDrop`):
    /// before the next window event, or when the event-loop pass ends. Nothing is built with no
    /// listener or no screen.
    pub(in crate::game) fn fire_dropped_files(&mut self, lp: &mut crate::game::ClientTurn) {
        if self.client.dropped_files.is_empty() {
            return;
        }
        let paths = std::mem::take(&mut self.client.dropped_files);
        if !mod_api::__private::listened(mod_api::HookId::ScreenFilesDropped) {
            return;
        }
        if let Some(receiver) = self.observed_input_screen(lp) {
            self.native_screen_files_dropped(lp, &receiver.view(), &paths);
        }
    }
    pub(in crate::game::client_side) fn prepare_window_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        event: &WindowEvent,
        cursor_sample: Option<sunrise_client::window::PointerSample>,
    ) -> bool {
        if matches!(
            event,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }
        ) {
            self.client.window_pointer_space.take();
        }
        if let WindowEvent::Focused(false) = event {
            self.client.modifiers = winit::keyboard::ModifiersState::empty();
            self.client.physical_keys.clear();
            self.client.physical_buttons.clear();
            self.client.gui_margin_buttons.clear();
            self.client.drag_button = None;
            self.client.container_buttons.clear();
            self.client.screen_state.0.context_menu_input.clear();
            self.mod_browser_focus_lost();
        }
        if let WindowEvent::ModifiersChanged(m) = event {
            self.update_modifiers(m.state());
        }
        if let WindowEvent::Focused(false) = event {
            self.update_modifiers(winit::keyboard::ModifiersState::empty());
            self.client.debug_keys.reset();
        }
        // Pack drops on the resource-pack and Create New World screens.
        if let WindowEvent::DroppedFile(path) = event {
            self.drop_pack_file(path);
            if mod_api::__private::listened(mod_api::HookId::ScreenFilesDropped) {
                self.client.dropped_files.push(path.clone());
            }
        }
        // Fullscreen is a window shortcut, before screens consume keyboard input.
        if let WindowEvent::KeyboardInput { event, .. } = event
            && event.state == ElementState::Pressed
            && let PhysicalKey::Code(key) = event.physical_key
            && sunrise_client::keybinds::key_name(key)
                == Some(self.client.settings.keys.get("key.fullscreen"))
            && !(self.client.screen == Screen::Options && self.options_waiting_for_key())
        {
            self.client.last_input = Instant::now();
            if !event.repeat {
                self.toggle_fullscreen(lp);
            }
            return true;
        }
        // KeyboardHandler.keyPress: the debug keys come before the game's.
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = event
            && let PhysicalKey::Code(key) = key_event.physical_key
        {
            use sunrise_client::debug_keys::KeyAction;
            let action = match (key_event.state, key_event.repeat) {
                (ElementState::Released, _) => KeyAction::Release,
                (_, false) => KeyAction::Press,
                (_, true) => KeyAction::Repeat,
            };
            if self.context_menu_key_active()
                && (self.context_menu_open(lp)
                    || (action != KeyAction::Press
                        && self.context_menu_owns_key(Source::Keyboard, key)))
            {
                if action == KeyAction::Release {
                    self.debug_key_release_cleanup(key);
                }
            } else if self.debug_key(lp, key, action) {
                return true;
            }
        }
        // KeyboardHandler.keyPress: the narrator hotkey, on every screen and
        // in game, before the screen takes the key.
        if let WindowEvent::KeyboardInput { event, .. } = event {
            self.narrator_hotkey(lp, event);
        }
        if matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::CursorMoved { .. }
        ) {
            self.client.last_input = Instant::now();
        }
        if matches!(
            event,
            WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }
        ) {
            if !self.menu_focus_synthetic_pointer() {
                self.reassert_pointer_capture();
            }
            // A click can arrive before the first redraw at a changed GUI size.
            self.refresh_window_cursor();
        }
        // The real mouse takes the pointer back from the keyboard's focus.
        self.key_focus_mouse(lp, event_loop, event, cursor_sample);
        // The screen's narration hears of the input before the screen takes
        // it; the pointer events the keyboard's focus sends aren't the mouse.
        if !self.key_focus_quiet() {
            narrator::narrate_input(&mut self.client.narration, event, self.client.cursor);
        }
        // FileFixerProgressScreen: Cancel is the only way out (`shouldCloseOnEsc`
        // is false), so it takes the pointer and Escape does nothing.
        if let Some(starting) = &self.client.integrated_starting
            && starting.handle.upgrade().is_file_fixing()
        {
            let upgrade = starting.handle.upgrade();
            match event {
                WindowEvent::CursorMoved { .. } => {
                    if let (Some(projection), Some(sample)) =
                        (self.renderer_pointer_projection(), cursor_sample)
                    {
                        self.set_window_cursor(sample, projection);
                    }
                }
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                } if !upgrade.is_canceled() => {
                    let (w, h) = self.gui_size();
                    let (x, y) = sunrise_client::level_loading::file_fixer_cancel(w, h);
                    if sunrise_client::ui::hovered(self.client.cursor, x, y, 200.0, 20.0) {
                        upgrade.set_canceled();
                        self.play_audio_button_click(lp);
                    }
                }
                _ => {}
            }
            if matches!(event, WindowEvent::KeyboardInput { .. }) {
                return true;
            }
        }
        if self.client.pending_entry.0.is_some()
            && matches!(event, WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape))
        {
            self.client.pending_entry.0 = None;
            self.client.perf.cancel_world_opening();
            return true;
        }
        if (self.client.pending_entry.0.is_some() || self.client.integrated_starting.is_some())
            && !matches!(
                event,
                WindowEvent::CloseRequested
                    | WindowEvent::Resized(_)
                    | WindowEvent::RedrawRequested
            )
        {
            return true;
        }
        // The pack reload's overlay takes no input until it has faded out
        // (`LoadingOverlay`): `spawn_pack_reload` released what was held.
        if self.client.reload_overlay.is_some()
            && !matches!(
                event,
                WindowEvent::CloseRequested
                    | WindowEvent::Focused(_)
                    | WindowEvent::Resized(_)
                    | WindowEvent::RedrawRequested
            )
        {
            return true;
        }
        if self.client.pending_save.0.is_some() {
            match event {
                WindowEvent::CloseRequested => {
                    if (self.client.settings.quit_shortcuts
                        || !sunrise_client::input::is_quit_shortcut_down(
                            self.client.modifiers,
                            &self.client.physical_keys,
                        ))
                        && let Err(error) = self.begin_closing_save(lp, true)
                    {
                        self.common.error = Some(error);
                        event_loop.exit();
                    }
                }
                WindowEvent::Focused(focused) => {
                    self.client.focused = *focused;
                    if !*focused {
                        self.capture(lp, false);
                    }
                }
                WindowEvent::Resized(size) => {
                    if let Some(r) = &mut self.client.renderer.0 {
                        r.resize(size.width, size.height);
                    }
                }
                WindowEvent::RedrawRequested => {
                    if let Err(error) = self.render_closing_save(lp) {
                        self.common.error = Some(error);
                        event_loop.exit();
                    }
                }
                _ => {}
            }
            return true;
        }
        false
    }
    pub fn client_process_level_events(&mut self, lp: &mut crate::game::ClientTurn) -> Result<()> {
        let events = std::mem::take(&mut lp.common.lv.level_events);
        for event in events {
            match event {
                LevelEvent::LevelEvent {
                    id: 2001,
                    pos,
                    data,
                    ..
                } => {
                    // LevelEventHandler plays the block's break sound before asking for debris.
                    let state = BlockStateId(data as u32);
                    let p = [pos.x, pos.y, pos.z];
                    self.play_break_sound(lp, p, state);
                    self.destroy_particles(lp, p, state);
                }
                LevelEvent::LevelEvent {
                    id: 3006,
                    pos,
                    data,
                    ..
                } => self.sculk_charge_event(lp, pos, data),
                LevelEvent::LevelEvent { id: 3007, pos, .. } => self.shriek_event(lp, pos),
                // LevelEventHandler 1010 and 1011: a jukebox's song starts
                // (`playJukeboxSong`) or stops, and the parrots nearby dance or stop.
                LevelEvent::LevelEvent {
                    id: 1010,
                    pos,
                    data,
                    ..
                } => self.jukebox_song_event(lp, [pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent { id: 1011, pos, .. } => {
                    self.jukebox_stop_event(lp, [pos.x, pos.y, pos.z])
                }
                // LevelEventHandler 2019 and 2020: the crack on a face of the
                // block being mined, with its hit sound for 2020.
                LevelEvent::LevelEvent {
                    id: id @ (2019 | 2020),
                    pos,
                    data,
                    ..
                } => {
                    let face = sunrise_core::geometry::Direction::ALL[data.clamp(0, 5) as usize];
                    self.breaking_block_effects(
                        lp,
                        [pos.x, pos.y, pos.z],
                        face.normal(),
                        id == 2020,
                    );
                }
                LevelEvent::LevelEvent {
                    id: 3008,
                    pos,
                    data,
                    ..
                } => self.brush_complete_event(lp, [pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent { id: 2004, pos, .. } => {
                    self.spawner_burst([pos.x, pos.y, pos.z])
                }
                // LevelEventHandler 1505: the growth particles, then the sound.
                LevelEvent::LevelEvent {
                    id: 1505,
                    pos,
                    data,
                    ..
                } => {
                    self.growth_particles(lp, pos, data);
                    let at = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
                    self.play_audio(lp, "minecraft:item.bone_meal.use", Some(at), 1.0, 1.0);
                }
                LevelEvent::LevelEvent {
                    id: 2015,
                    pos,
                    data,
                    ..
                } => self.dragon_egg_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent {
                    id: 2016,
                    pos,
                    data,
                    ..
                } => self.shulker_teleport_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent {
                    id: 2017,
                    pos,
                    data,
                    ..
                } => self.consume_teleport_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent {
                    id: 2018,
                    pos,
                    data,
                    ..
                } => self.enderman_teleport_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent { id: 2003, pos, .. } => {
                    self.eye_break_particles(lp, [pos.x, pos.y, pos.z]);
                }
                LevelEvent::LevelEvent {
                    id: 2013,
                    pos,
                    data,
                    ..
                } => self.smash_dust(lp, pos, data),
                // LevelEventHandler 2002 and 2007: a potion's splash.
                LevelEvent::LevelEvent {
                    id: 2002,
                    pos,
                    data,
                    ..
                } => self.potion_splash_particles(lp, pos, data, false),
                LevelEvent::LevelEvent {
                    id: 2007,
                    pos,
                    data,
                    ..
                } => self.potion_splash_particles(lp, pos, data, true),
                LevelEvent::LevelEvent {
                    id: id @ 3002..=3005,
                    pos,
                    data,
                    ..
                } => self.block_particle_event(id, pos, data),
                LevelEvent::LevelEvent {
                    id: 1500,
                    pos,
                    data,
                    ..
                } => self.composter_fill_event(lp, pos, data == 1),
                // LevelEventHandler 1504: the stalactite's drip particle.
                LevelEvent::LevelEvent { id: 1504, pos, .. } => {
                    self.dripstone_drip_particle(lp, pos)
                }
                // LevelEventHandler 2006: the dragon fireball's burst.
                LevelEvent::LevelEvent {
                    id: 2006,
                    pos,
                    data,
                    ..
                } => self.dragon_fireball_burst(lp, pos, data),
                // LevelEventHandler 2009: a wet sponge drying.
                LevelEvent::LevelEvent { id: 2009, pos, .. } => self
                    .puffs_above_block(pos, sunrise_level::particle_options::ParticleType::Cloud),
                // LevelEventHandler 2011 and 2012: a bee growing a crop, a
                // turtle egg laid.
                LevelEvent::LevelEvent {
                    id: 2011 | 2012,
                    pos,
                    data,
                    ..
                } => self.turtle_egg_particles(lp, pos, data),
                // LevelEventHandler 2014: a straw bed destroyed, with no sound.
                LevelEvent::LevelEvent {
                    id: 2014,
                    pos,
                    data,
                    ..
                } => self.destroy_particles(lp, [pos.x, pos.y, pos.z], BlockStateId(data as u32)),
                // EnderDragonFight.spawnNewGateway: an always-visible burst
                // and a sound at the gateway for every nearby player.
                LevelEvent::LevelEvent { id: 3000, pos, .. } => {
                    self.process_level_events_end_gateway_client(lp, pos);
                }
                // LevelEventHandler 3009: a sniffer egg cracking.
                LevelEvent::LevelEvent { id: 3009, pos, .. } => {
                    self.sniffer_egg_crack_particles(pos)
                }
                LevelEvent::LevelEvent {
                    id: id @ 3011..=3021,
                    pos,
                    data,
                    ..
                } => self.trial_level_event(lp, id, [pos.x, pos.y, pos.z], data),
                // LevelEvent.SOUND_PORTAL_TRAVEL: LevelEventHandler.levelEvent
                // plays SimpleSoundInstance.forLocalAmbience (ambient, no
                // position). EndPortalBlock.entityInside travels through
                // TeleportTransition.PLAY_PORTAL_SOUND, which sends 1032 to
                // the traveling player. The packet's position is BlockPos.ZERO,
                // so a positional play would not be heard; at None is the
                // relative sound, and it is not captured for other players.
                LevelEvent::LevelEvent { id: 1032, .. } => {
                    self.process_level_events_portal_travel_client(lp);
                }
                // LevelEventHandler dispenser/crafter sounds and directional smoke.
                LevelEvent::LevelEvent {
                    id: id @ (1000 | 1001 | 1002 | 1004 | 1018 | 1049 | 1050 | 1051 | 2000 | 2010),
                    pos,
                    data,
                    ..
                } => {
                    let c = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    match id {
                        1000 => self.play_audio(
                            lp,
                            "minecraft:block.dispenser.dispense",
                            Some(c),
                            1.0,
                            1.0,
                        ),
                        1001 => {
                            self.play_audio(lp, "minecraft:block.dispenser.fail", Some(c), 1.0, 1.2)
                        }
                        1002 => self.play_audio(
                            lp,
                            "minecraft:block.dispenser.launch",
                            Some(c),
                            1.0,
                            1.2,
                        ),
                        1004 => self.play_audio(
                            lp,
                            "minecraft:entity.firework_rocket.shoot",
                            Some(c),
                            1.0,
                            1.2,
                        ),
                        1018 => {
                            let r = self.client.particles.0.random();
                            let pitch = (r.next_float() - r.next_float()) * 0.2 + 1.0;
                            self.play_audio(
                                lp,
                                "minecraft:entity.blaze.shoot",
                                Some(c),
                                2.0,
                                pitch,
                            );
                        }
                        1051 => {
                            let pitch =
                                0.4 / (self.client.particles.0.random().next_float() * 0.4 + 0.8);
                            self.play_audio(
                                lp,
                                "minecraft:entity.wind_charge.throw",
                                Some(c),
                                0.5,
                                pitch,
                            );
                        }
                        1049 => {
                            self.play_audio(lp, "minecraft:block.crafter.craft", Some(c), 1.0, 1.0)
                        }
                        1050 => {
                            self.play_audio(lp, "minecraft:block.crafter.fail", Some(c), 1.0, 1.0)
                        }
                        2000 | 2010 => {
                            use sunrise_level::particle_options::{ParticleOptions, ParticleType};
                            let particle = if id == 2010 {
                                ParticleType::WhiteSmoke
                            } else {
                                ParticleType::Smoke
                            };
                            let s = match data {
                                0 => [0, -1, 0],
                                1 => [0, 1, 0],
                                2 => [0, 0, -1],
                                3 => [0, 0, 1],
                                4 => [-1, 0, 0],
                                _ => [1, 0, 0],
                            };
                            for _ in 0..10 {
                                let r = self.client.particles.0.random();
                                let pow = r.next_double() * 0.2 + 0.01;
                                let (sx, sy, sz) =
                                    (f64::from(s[0]), f64::from(s[1]), f64::from(s[2]));
                                let p = [
                                    f64::from(pos.x)
                                        + sx * 0.6
                                        + 0.5
                                        + sx * 0.01
                                        + (r.next_double() - 0.5) * sz * 0.5,
                                    f64::from(pos.y)
                                        + sy * 0.6
                                        + 0.5
                                        + sy * 0.01
                                        + (r.next_double() - 0.5) * sy * 0.5,
                                    f64::from(pos.z)
                                        + sz * 0.6
                                        + 0.5
                                        + sz * 0.01
                                        + (r.next_double() - 0.5) * sx * 0.5,
                                ];
                                let v = [
                                    sx * pow + r.next_gaussian() * 0.01,
                                    sy * pow + r.next_gaussian() * 0.01,
                                    sz * pow + r.next_gaussian() * 0.01,
                                ];
                                self.client.particles.0.add(
                                    &ParticleOptions::simple(particle),
                                    p,
                                    v,
                                );
                            }
                        }
                        _ => {}
                    }
                }
                LevelEvent::LevelEvent { id, pos, .. } => {
                    let c = Some([
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ]);
                    let sound = match id {
                        1503 => Some(("minecraft:block.end_portal_frame.fill", 1.0)),
                        1501 => Some(("minecraft:block.lava.extinguish", 0.5)),
                        1009 => Some(("minecraft:block.fire.extinguish", 0.5)),
                        1502 => Some(("minecraft:block.redstone_torch.burnout", 0.5)),
                        1033 => Some(("minecraft:block.chorus_flower.grow", 1.0)),
                        1034 => Some(("minecraft:block.chorus_flower.death", 1.0)),
                        1045 => Some(("minecraft:block.pointed_dripstone.land", 2.0)),
                        1052 => Some(("minecraft:block.sulfur_spike.land", 2.0)),
                        1046 => Some((
                            "minecraft:block.pointed_dripstone.drip_lava_into_cauldron",
                            2.0,
                        )),
                        1047 => Some((
                            "minecraft:block.pointed_dripstone.drip_water_into_cauldron",
                            2.0,
                        )),
                        // LevelEvent.SOUND_ZOMBIE_WOODEN_DOOR (attack, break).
                        1019 => Some(("minecraft:entity.zombie.attack_wooden_door", 2.0)),
                        1021 => Some(("minecraft:entity.zombie.break_wooden_door", 2.0)),
                        1026 => Some(("minecraft:entity.zombie.infect", 2.0)),
                        1027 => Some(("minecraft:entity.zombie_villager.converted", 2.0)),
                        1030 => Some(("minecraft:block.anvil.use", 1.0)),
                        1029 => Some(("minecraft:block.anvil.destroy", 1.0)),
                        1031 => Some(("minecraft:block.anvil.land", 0.3)),
                        1042 => Some(("minecraft:block.grindstone.use", 1.0)),
                        1044 => Some(("minecraft:block.smithing_table.use", 1.0)),
                        // LevelEvent.SOUND_PAGE_TURN (a lectern's page).
                        1043 => Some(("minecraft:item.book.page_turn", 1.0)),
                        // LevelEvent.SOUND_PHANTOM_BITE: a phantom's bite.
                        1039 => Some(("minecraft:entity.phantom.bite", 0.3)),
                        // LevelEvent.SOUND_SPLASH_POTION and its instant twin.
                        1053 | 1054 => Some(("minecraft:entity.splash_potion.break", 1.0)),
                        _ => None,
                    };
                    if let Some((name, volume)) = sound {
                        self.process_level_events_sound_client(lp, id, c, name, volume);
                    }
                    // LevelEventHandler draws smoke after the sound.
                    match id {
                        1501 => self.puffs_above_block(
                            pos,
                            sunrise_level::particle_options::ParticleType::LargeSmoke,
                        ),
                        1502 => self.torch_burnout_smoke(pos),
                        1503 => self.end_portal_frame_smoke(pos),
                        _ => {}
                    }
                }
                LevelEvent::BlockEntityEvent { pos, a, b, .. } => {
                    self.block_entity_event(lp, [pos.x, pos.y, pos.z], a, b)
                }
                // NoteBlock.triggerEvent: a NOTE particle above, coloured by
                // the note (`note / 24.0` in the x speed).
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "note_particle",
                } => {
                    use sunrise_level::particle_options::{ParticleOptions, ParticleType};
                    let note = self
                        .common
                        .pack
                        .assets
                        .registry
                        .state(state)
                        .and_then(|s| s.properties.get("note")?.parse::<f64>().ok())
                        .unwrap_or(0.0);
                    self.client.particles.0.add(
                        &ParticleOptions::simple(ParticleType::Note),
                        [
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y) + 1.2,
                            f64::from(pos.z) + 0.5,
                        ],
                        [note / 24.0, 0.0, 0.0],
                    );
                }
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "candle_smoke",
                } => self.candle_smoke([pos.x, pos.y, pos.z], state),
                // The block at `pos` has just replaced `state`: Block.pushEntitiesUp.
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "push_entities_up",
                } => {
                    self.client_push_entities_up(
                        lp,
                        pos,
                        state,
                        lp.common.lv.world.block(pos.x, pos.y, pos.z),
                    );
                }
                // Client piston replay emits notification-only GameEvents (block_destroy).
                LevelEvent::GameEvent { .. }
                | LevelEvent::ContextualGameEvent { .. }
                | LevelEvent::PushEntitiesUp { .. }
                | LevelEvent::Sound { .. }
                | LevelEvent::DropResources { .. }
                | LevelEvent::BlockEvent {
                    kind: "note_custom_sound",
                    ..
                } => {}
                LevelEvent::ContainerLootTable { .. }
                | LevelEvent::CreakingHeartRemoved { .. }
                | LevelEvent::SculkShriekerRemoved { .. }
                | LevelEvent::FallingBlock { .. }
                | LevelEvent::Player { .. }
                | LevelEvent::PrimeTnt { .. }
                | LevelEvent::BlockEvent {
                    kind:
                        "dispense" | "golem" | "command_block" | "structure_block" | "test_block"
                        | "test_block_tick" | "brushable" | "hatch" | "hatch_sniffer" | "hatch_turtles"
                        | "portal_spawn" | "spawn_ghastling" | "shrieker_respond",
                    ..
                }
                | LevelEvent::GrowTree { .. }
                | LevelEvent::PlaceFeature { .. }
                | LevelEvent::BlockEvent { .. } => {}
            }
        }
        Ok(())
    }
    /// Client-only `Block.pushEntitiesUp` for piston/block replay without server guest tracking.
    pub(in crate::game::client_side) fn client_push_entities_up(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: BlockPos,
        old: BlockStateId,
        new: BlockStateId,
    ) {
        use sunrise_core::geometry::{Axis, ShapeOp};
        use sunrise_level::collisions::SceneCollisions;

        let at = [pos.x, pos.y, pos.z];
        let shape = |state| {
            let mut scene = SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: None,
            };
            self.common
                .collision
                .collision_shape(&mut scene, state, at)
                .ok()
        };
        let (Some(old_shape), Some(new_shape)) = (shape(old), shape(new)) else {
            return;
        };
        let Ok(added) = old_shape.join_unoptimized(&new_shape, ShapeOp::ONLY_SECOND) else {
            return;
        };
        let added = added.moved(Vec3::new(
            f64::from(pos.x),
            f64::from(pos.y),
            f64::from(pos.z),
        ));
        let Some(bounds) = added.bounds() else {
            return;
        };
        let lift_dy =
            |body: Aabb| 1.0 + added.collide(Axis::Y, body.move_by(Vec3::new(0.0, 1.0, 0.0)), -1.0);
        if let Some(p) = lp.common.pl.player.as_mut().filter(|p| !p.spectator) {
            let body = p.bounds();
            if body.intersects(bounds) {
                p.position.y += lift_dy(body);
            }
        }
        let view = self.client.replica_store.view();
        let bodies = &lp.common.lv.bodies;
        let general_rows = self.client.remote.as_ref().map(|r| &r.general.rows);
        let lifts: Vec<_> = view
            .tick_list()
            .iter_live()
            .filter_map(|occupant| {
                let key = occupant.0;
                let base = view.base(key)?;
                use sunrise_sim::store::family::Family as F;
                let pushable = bodies.mobs.contains(key)
                    || bodies.projectiles.contains(key)
                    || general_rows.is_some_and(|rows| rows.contains_key(&(base.id.get() as i32)))
                    || matches!(
                        sunrise_sim::store::classes_generated::kind_spec(base.kind)
                            .map(|spec| spec.family),
                        Some(F::Item | F::Boat | F::Cart | F::ArmorStand)
                    );
                if base.is_removed() || !pushable {
                    return None;
                }
                let body = view.bounds(key)?;
                body.intersects(bounds).then(|| {
                    let mut to = base.position();
                    to.y += lift_dy(body);
                    (key, to)
                })
            })
            .collect();
        let mut edit = self.client.replica_store.edit();
        for (key, to) in lifts {
            let _ = edit.set_position(sunrise_sim::store::occupant::ClientOccupant(key), to);
        }
    }
    #[inline(always)]
    pub(in crate::game) fn process_level_events_end_gateway_client(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: BlockPos,
    ) {
        let at = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ];
        self.client.particles.0.add_with(
            None,
            &sunrise_level::particle_options::ParticleOptions::simple(
                sunrise_level::particle_options::ParticleType::ExplosionEmitter,
            ),
            at,
            [0.0; 3],
            true,
            true,
        );
        let random = self.client.particles.0.level_random();
        let pitch = (1.0 + (random.next_float() - random.next_float()) * 0.2) * 0.7;
        self.play_audio_unshared(
            lp,
            "minecraft:block.end_gateway.spawn",
            Some(at),
            10.0,
            pitch,
        );
    }
    #[inline(always)]
    pub(in crate::game) fn process_level_events_portal_travel_client(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let pitch = self.client.particles.0.level_random().next_float() * 0.4 + 0.8;
        self.play_audio_on(
            lp,
            sunrise_game_data::sound_source::AMBIENT,
            "minecraft:block.portal.travel",
            None,
            0.25,
            pitch,
        );
    }
    #[inline(always)]
    pub(in crate::game) fn process_level_events_sound_client(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        c: Option<[f64; 3]>,
        name: &str,
        volume: f32,
    ) {
        let pitch = match id {
            1009 => {
                2.6 + (lp.common.lv.world.random.get_mut().next_float()
                    - lp.common.lv.world.random.get_mut().next_float())
                    * 0.8
            }
            // LevelEventHandler draws these from the client
            // level's random, before 1501's and 1502's smoke.
            1501 | 1502 => {
                let r = self.client.particles.0.level_random();
                2.6 + (r.next_float() - r.next_float()) * 0.8
            }
            1039 | 1045 | 1046 | 1047 | 1052 | 1053 | 1054 => {
                // LevelEventHandler draws these from the client
                // level's random, not the server's.
                self.client.particles.0.level_random().next_float() * 0.1 + 0.9
            }
            1029 | 1030 | 1042 | 1043 | 1044 => {
                lp.common.lv.world.random.get_mut().next_float() * 0.1 + 0.9
            }
            1026 | 1027 => {
                let r = self.client.particles.0.level_random();
                (r.next_float() - r.next_float()) * 0.2 + 1.0
            }
            1019 | 1021 => {
                (lp.common.lv.world.random.get_mut().next_float()
                    - lp.common.lv.world.random.get_mut().next_float())
                    * 0.2
                    + 1.0
            }
            _ => 1.0,
        };
        if matches!(
            id,
            1019 | 1021
                | 1026
                | 1027
                | 1029
                | 1030
                | 1039
                | 1045
                | 1052
                | 1053
                | 1054
                | 1501
                | 1503
        ) {
            // Clients play these sounds from their level events;
            // capturing it also sends a duplicate sound packet.
            self.play_audio_unshared(lp, name, c, volume, pitch);
        } else {
            self.play_audio(lp, name, c, volume, pitch);
        }
    }
    #[allow(dead_code)]
    pub(in crate::game::client_side) fn project_window_cursor(
        &self,
        framebuffer: [u32; 2],
    ) -> Option<sunrise_client::window::GuiPointer> {
        self.project_window_cursor_in(self.full_gui_frame_for(framebuffer))
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn project_window_cursor_in(
        &self,
        frame: sunrise_client::window::GuiFrame,
    ) -> Option<sunrise_client::window::GuiPointer> {
        self.client.window_cursor.map(|position| {
            frame
                .with_pointer_space(self.pointer_space(frame.target))
                .pointer_to_gui(position)
        })
    }
    /// Rebuild GPU-owned state after the backend reports device loss.
    pub(in crate::game::client_side) fn recover_device(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<()> {
        if !self
            .client
            .renderer
            .0
            .as_deref()
            .is_some_and(Renderer::device_lost)
        {
            return Ok(());
        }
        let now = Instant::now();
        if self
            .client
            .last_device_recovery
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(60))
        {
            return Err("the graphics device was lost again after recovery".into());
        }
        self.client.last_device_recovery = Some(now);
        let window = self
            .client
            .window
            .0
            .clone()
            .ok_or("no window for graphics recovery")?;
        log::warn!("Sunrise: rebuilding the renderer after graphics device loss");
        self.shader_pack_lost_device(lp);
        // Drop the old surface and device before opening another on this window.
        let mut old = self
            .client
            .renderer
            .0
            .take()
            .ok_or("no renderer for graphics recovery")?;
        // A GPU-culled frame may be what lost it: the renderers after this one don't
        // offer GPU culling, until Sunrise restarts (`graphics::lose_gpu_culling`).
        if old.gpu_frame() {
            log::warn!(
                "Sunrise: GPU culling off until the next start: the graphics device was lost in one of its frames"
            );
            sunrise_client::graphics::lose_gpu_culling();
        }
        let (screenshot, screenshot_result) = (old.screenshot.take(), old.screenshot_result.take());
        let display = old.display_reading();
        // `set_renderer` finds no renderer to continue the count from: the new one takes it here.
        let pack_generation = old.pack_generation();
        self.client.mod_gpu = None;
        // Starling: a frame on the submit thread holds its surface texture, and the surface goes
        // first.
        old.queue.wait();
        drop(old);
        let device = pollster::block_on(sunrise_client::gfx::Opened::for_window(
            &window,
            self.common.options.offscreen,
            self.client.settings.sunrise.api,
            self.client.client_pack.render.texture_layers,
        ))?;
        if self.client.gui.stitch_for_device(
            &self.common.pack.source,
            &self.common.vanilla_root(),
            device.max_atlas_size(),
        )? {
            self.client.particles.0.reload(
                &self.common.pack.source,
                &self.client.gui.atlas.sprites,
                &self.client.gui.atlas.translucent,
            );
            self.client.standalone_geometry = native_block_entity_draw::StandaloneGeometry::new(
                &self.common.pack,
                &self.client.client_pack,
                &self.client.gui,
                Some(self.client_res().block_entity_render()),
            );
            sunrise_client::ui_theme::reset_atlas();
            self.native_texture_atlas_stitched(lp, mod_api::TextureAtlas::Gui);
        }
        let (mut renderer, clouds) = build_renderer(
            window,
            self.common.options.offscreen,
            &self.client.client_pack,
            &self.client.gui,
            sunrise_client::gfx::RendererDevice::Opened(Box::new(device)),
            None,
            self.client.settings.sunrise.api,
            self.client.settings.sunrise.translucent_batching,
            self.effective_vsync(),
            &self.client.settings.sunrise,
            self.picked_pack_shape(),
            display,
            self.client.settings.texture_atlas_settings(),
        )?;
        clouds?;
        (renderer.screenshot, renderer.screenshot_result) = (screenshot, screenshot_result);
        renderer.continue_pack_generation(pack_generation);
        self.adopt_renderer(lp, Box::new(renderer));
        log::info!("Sunrise: graphics device recovered; rebuilding world meshes");
        Ok(())
    }
    pub(in crate::game::client_side) fn refresh_window_cursor(&mut self) {
        if let Some(position) = self.client.window_cursor
            && let Some(projection) = self.renderer_pointer_projection()
        {
            self.client.cursor = self.in_interface(projection.project_pointer(position).subpixel());
        }
    }
    pub(in crate::game::client_side) fn render(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<bool> {
        if self.client.screenshot_sequence.0.is_some() {
            return self.render_sequence_frame(lp);
        }
        self.render_frame(lp)
    }
    /// Render the frame, then its two moments after that: `render_frame_post` whatever
    /// became of it, `flip_frame` once it was presented.
    pub fn render_and_flip(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        elapsed: Duration,
    ) -> Result<bool> {
        let rendered = match self.render(lp) {
            // The callback can fire during this frame; rebuild on
            // the next redraw rather than exiting on its error.
            Err(_)
                if self
                    .client
                    .renderer
                    .0
                    .as_deref()
                    .is_some_and(Renderer::device_lost) =>
            {
                false
            }
            result => result?,
        };
        self.finish_render_frame(lp, elapsed);
        if rendered {
            // The submit thread may still hold the frame: a listener hears it after the
            // present, and with none the next frame keeps overlapping it.
            if mod_api::__private::listened(mod_api::HookId::FlipFrame)
                && let Some(renderer) = &mut self.client.renderer.0
            {
                renderer.wait_submissions();
                if renderer.device_lost() {
                    return Ok(false);
                }
            }
            self.native_flip_frame(lp);
        }
        Ok(rendered)
    }
    /// Build the complete frame before handing its borrowed geometry and lighting to
    /// the consumer. Tests use the same boundary as GPU submission.
    pub fn render_with(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        consume: impl FnOnce(&mut Renderer, &Frame<'_>) -> Result<bool>,
    ) -> Result<bool> {
        self.render_with_hooks(lp, |renderer, frame, _| consume(renderer, frame))
    }

    fn render_with_hooks(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        consume: impl FnOnce(
            &mut Renderer,
            &Frame<'_>,
            Option<&mut dyn sunrise_client::gfx::world_primitives::FrameHooks>,
        ) -> Result<bool>,
    ) -> Result<bool> {
        self.begin_frame_draws();
        self.extract_arm_poses(lp);
        let prepare = spans::guard("prepare");
        let mut pr = spans::laps();
        // The window's GPU holds the atlas: its copy in memory is kept
        // compressed (a no-op once it is).
        if self.client.renderer.0.is_some() {
            self.client.gui.atlas.pack_pixels();
            self.client.client_pack.render.pixels.pack();
        }
        // Before any text of this frame: a full glyph region starts over.
        self.client.gui.atlas.font.begin_frame();
        if self.common.clock.still() {
            // Obfuscated text picks the same glyphs in a frame of the same world tick.
            self.client
                .gui
                .atlas
                .font
                .reseed(self.visual_ticks(lp) as i64);
        }
        self.client.glint_frame = self.capture_glint_frame(lp);
        if self
            .client
            .renderer
            .0
            .as_mut()
            .is_some_and(|r| r.display_changed())
        {
            self.apply_ui_settings(lp);
        }
        self.follow_frame(lp);
        self.sample_gui_safe_area(lp);
        self.observe_screen(lp);
        // `Gui.setScreen` clears the focus of the screen it leaves: a menu
        // that comes back starts with no widget highlighted.
        self.drop_left_screen_focus();
        let loading_gui = self.renderer_full_gui_frame();
        // Minecraft.doWorldLoad: the LevelLoadingScreen while single player's
        // server starts, with the server's chunk map and progress.
        if let Some(starting) = &self.client.integrated_starting {
            // WorldOpenFlows.upgradeAndOpenWorld: the server's file fixers run on
            // FileFixerProgressScreen, before the LevelLoadingScreen has progress.
            let upgrade = starting.handle.upgrade();
            if upgrade.is_file_fixing() {
                sunrise_client::widgets::begin_screen(|| {
                    sunrise_client::widgets::ScreenInfo::new(
                        "file_fixer",
                        screen_info::tr("upgradeWorld.title", &[]),
                    )
                });
                let frame = self.renderer_full_gui_frame();
                let cursor = frame.map_or(self.client.cursor, |frame| {
                    self.project_window_cursor_in(frame)
                        .map_or(self.client.cursor, |pointer| frame.hover(pointer))
                });
                if let (Some(frame), Some(renderer)) = (frame, &mut self.client.renderer.0) {
                    let hud = &mut self.client.hud_batch;
                    hud.reset_for_frame(&frame);
                    sunrise_client::level_loading::draw_file_fixer(
                        hud,
                        &self.client.gui.atlas,
                        upgrade,
                        cursor,
                    );
                    pr.lap("pr_loading");
                    drop(prepare);
                    return renderer.render(&loading_frame(hud), None);
                }
                return Ok(false);
            }
            // The server's progress once it has some (`hasProgress`).
            let progress = Some(starting.handle.load_view())
                .filter(|v| v.has_progress())
                .map(|v| v.server_progress());
            sunrise_client::widgets::begin_screen(|| {
                screen_info::level_loading(progress, &screen_info::tr)
            });
            if let (Some(renderer), Some(frame)) = (&mut self.client.renderer.0, loading_gui) {
                let hud = &mut self.client.hud_batch;
                hud.reset_for_frame(&frame);
                let (w, h) = (hud.width, hud.height);
                sunrise_client::ui::menu_background_full(hud, &self.client.gui.atlas, w, h, false);
                // The chunk map and progress are the server thread's.
                let view = self
                    .client
                    .integrated_starting
                    .as_ref()
                    .map(|s| s.handle.load_view().clone());
                let status = |x: i32, z: i32| view.as_ref().and_then(|v| v.status(x, z));
                let progress = view
                    .as_ref()
                    .is_some_and(|v| v.has_progress())
                    .then_some(self.client.loading_progress);
                sunrise_client::level_loading::draw(
                    hud,
                    &self.client.gui.atlas,
                    Some(&status),
                    progress,
                );
                pr.lap("pr_loading");
                drop(prepare);
                return renderer.render(&loading_frame(hud), None);
            }
            return Ok(false);
        }
        if self.client.pending_entry.0.is_some() {
            if let (Some(renderer), Some(loader), Some(frame)) = (
                &mut self.client.renderer.0,
                &self.common.rest_loader,
                loading_gui,
            ) {
                sunrise_client::widgets::begin_screen(|| {
                    screen_info::level_loading(Some(loader.progress.fraction()), &screen_info::tr)
                });
                let hud = &mut self.client.hud_batch;
                hud.reset_for_frame(&frame);
                sunrise_client::level_loading::draw_progress(
                    hud,
                    &self.client.gui.atlas,
                    &loader.progress.line(),
                    loader.progress.fraction(),
                );
                pr.lap("pr_loading");
                drop(prepare);
                return renderer.render(&loading_frame(hud), None);
            }
            return Ok(false);
        }
        let Some(size) = self
            .client
            .renderer
            .0
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return Ok(false);
        };
        // An opaque LoadingOverlay needs no world or screen behind it; the
        // ToastManager still draws in front of it.
        let reload_overlay = self.reload_overlay_frame();
        if let Some((bar, fade)) = reload_overlay.filter(|(_, fade)| fade.opaque()) {
            let mut hud = std::mem::replace(&mut self.client.hud_batch, HudBatch::scratch([1, 1]));
            hud.reset_for_frame(&self.full_gui_frame_for(size));
            self.draw_reload_overlay(&mut hud, bar, fade);
            self.draw_every_toast(lp, &mut hud);
            self.client.client_pack.item_renderer.end_gui_frame();
            pr.lap("pr_loading");
            drop(prepare);
            let result = self
                .client
                .renderer
                .0
                .as_mut()
                .expect("renderer sized above")
                .render(&loading_frame(&hud), None);
            self.client.hud_batch = hud;
            return result;
        }
        pr.lap("pr_setup");
        let alpha = self.frame_world_partial_tick();
        self.refresh_client_pick(lp, alpha as f32);
        // Camera.getCameraEntityPartialTicks: only players and their mounts stay unfrozen.
        let camera_alpha = self.camera_partial_tick(lp);
        let view = self.frame_camera(lp, camera_alpha as f32);
        self.check_screenshot_sequence_camera(view);
        self.client.posed_rotation = view.map(|(_, yaw, pitch, roll)| (yaw, pitch, roll));
        let eye = view.map(|_| {
            (
                glam::DVec3::from_array(self.client.view.eye),
                self.client.view.eye_rotation,
            )
        });
        let (camera, underwater, view_yaw, view_pitch, view_roll) = match view {
            Some((c, yaw, pitch, roll)) => {
                let s = lp.common.lv.world.block(
                    c.x.floor() as i32,
                    c.y.floor() as i32,
                    c.z.floor() as i32,
                );
                (
                    c,
                    self.common.res.facts().get(s).fluid == Fluid::Water,
                    yaw,
                    pitch,
                    roll,
                )
            }
            None => (
                glam::DVec3::new(0.5, 100.0, 0.5),
                false,
                lp.common.pl.yaw,
                lp.common.pl.pitch,
                0.0,
            ),
        };
        pr.lap("pr_camera");
        let (forward, up) = if view.is_some() {
            (self.client.view.forwards, self.client.view.up)
        } else {
            let q = sunrise_client::camera::rotation_with_roll(view_yaw, view_pitch, view_roll);
            (q.transform([0.0, 0.0, -1.0]), q.transform([0.0, 1.0, 0.0]))
        };
        self.client
            .audio
            .0
            .set_listener(camera.to_array(), forward, up);
        self.follow_audio_stream_entities(lp);
        pr.lap("pr_listener");
        let block = [
            sunrise_core::mth::floor(camera.x),
            sunrise_core::mth::floor(camera.y),
            sunrise_core::mth::floor(camera.z),
        ];
        // Camera.extractRenderState: only spectator inside a solidRender block disables smartCull.
        let cave_culling = self.client.settings.sunrise.cave_culling
            && !(self.common.spectator(&lp.common)
                && self
                    .common
                    .res
                    .facts()
                    .get(lp.common.lv.world.block(block[0], block[1], block[2]))
                    .solid_render);
        let (menu_blur_cache, kept_menu) = self.menu_blur_cache(lp);
        // The bounded section graph runs on its worker while the frame is prepared, even when
        // smart culling is off (`SectionOcclusionGraph.runUpdates`).
        let effective_render_distance = self.effective_render_distance();
        let effective_detail_distance = (effective_render_distance * 16) as f32;
        if self.client.title.0.is_none()
            && !kept_menu
            && let Some(renderer) = self.client.renderer.0.as_mut()
        {
            renderer.sync_loaded_columns(&lp.common.lv.world.chunks);
            sunrise_level::spans::time("occlusion", || {
                renderer.start_occlusion(camera, effective_detail_distance, cave_culling)
            });
        }
        pr.lap("pr_occlusion");
        let biome = lp
            .common
            .lv
            .world
            .chunks
            .get(&(block[0] >> 4, block[2] >> 4))
            .map(|c| c.biome(block[0], block[1], block[2]))
            .unwrap_or(0);
        // Asked before the environment's borrow: the renderer's pack shaders answer.
        let pack_expressions = self.reads_pack_expressions(lp);
        // What the packs' expressions read, taken for the frame and put back after the post
        // chains: its strings are rewritten in place, so it allocates nothing once they have
        // grown to the dimension's and biome's names.
        let mut frame = std::mem::take(&mut self.client.expression_frame);
        let environment = self.view_environment(lp);
        // EnvironmentAttributeProbe: the spatially interpolated biome colours,
        // Gaussian-weighted over the noise biomes around the camera (plains
        // where no chunk is loaded, as ClientLevel.getUncachedNoiseBiome).
        let biomes = world_biomes!(self);
        let weights = {
            let chunks = &lp.common.lv.world.chunks;
            let plains = biomes.id("minecraft:plains");
            sunrise_level::biome::gaussian_weights(camera.to_array(), |qx, qy, qz| {
                chunks
                    .get(&(qx >> 2, qz >> 2))
                    .map_or(plains, |c| c.biome(qx * 4, qy * 4, qz * 4))
            })
        };
        // visual/water_fog_color: no dimension sets it, its default is #050533.
        let water_fog = sunrise_level::biome::blend_rgb(&weights, |b| {
            sunrise_level::biome::rgb(biomes.get(b).water_fog)
        });
        // The attribute stack, with the camera's biome mix in the probe's order; the biome
        // maps as the packs left them.
        let attributes_of = |b: u16| {
            let info = biomes.get(b);
            environment.biome(&info.name).unwrap_or(&info.attributes)
        };
        let mut blend = sunrise_world::environment_system::BiomeBlend::default();
        for &(b, weight) in &weights {
            blend.accumulate(weight, attributes_of(b));
        }
        // The packs' biome post-process group, mixed the same way where they set one.
        let empty = sunrise_world::environment_attributes::AttributeMap::default();
        let post_of = |b: u16| {
            environment
                .biome_post(&biomes.get(b).name)
                .unwrap_or(&empty)
        };
        let mut post_blend = sunrise_world::environment_system::BiomeBlend::default();
        if environment.has_biome_post() {
            for &(b, weight) in &weights {
                post_blend.accumulate(weight, post_of(b));
            }
        }
        let (rain, thunder) = self.weather_levels(lp, alpha as f32);
        // What the packs' attribute expressions read (only a pack's stack has any).
        let mut polytone_frame = None;
        if self.client.client_pack.environments.is_some()
            || self.client.client_pack.polytone_particles.is_some()
            || self.client.client_pack.polytone_post.is_some()
            || pack_expressions
        {
            let light = lp.common.lv.world.light(block[0], block[1], block[2]);
            let info = biomes.get(biome);
            // Every field named, so a new one has to be written here too.
            let sunrise_level::environment::Frame {
                rain: frame_rain,
                thunder: frame_thunder,
                game_time,
                day_time,
                render_distance,
                sky_type,
                dimension,
                player,
                player_velocity,
                player_on_ground,
                in_water,
                camera: frame_camera,
                sky_light,
                block_light,
                biome: biome_name,
                temperature,
                downfall,
            } = &mut frame;
            dimension.clear();
            dimension.push_str(lp.common.lv.dim().id());
            biome_name.clone_from(&info.name);
            (*temperature, *downfall) = (info.temperature, info.downfall);
            (*frame_rain, *frame_thunder) = (rain, thunder);
            (*game_time, *day_time) = (
                self.level_data.game_time,
                self.common.day_time(&lp.common.lv),
            );
            *render_distance = effective_render_distance;
            *sky_type = match self.dimension_type(lp).skybox {
                sunrise_world::dimension_type::Skybox::Overworld => 1,
                sunrise_world::dimension_type::Skybox::End => 2,
                sunrise_world::dimension_type::Skybox::None => 0,
            };
            *player = lp.common.pl.player.as_ref().map_or(camera.to_array(), |p| {
                [p.position.x, p.position.y, p.position.z]
            });
            *player_velocity = lp
                .common
                .pl
                .player
                .as_ref()
                .map_or([0.0; 3], |p| [p.velocity.x, p.velocity.y, p.velocity.z]);
            *player_on_ground = lp
                .common
                .pl
                .player
                .as_ref()
                .is_some_and(|p| p.ground.on_ground);
            *in_water = underwater;
            *frame_camera = camera.to_array();
            (*sky_light, *block_light) = (i32::from(light >> 4), i32::from(light & 15));
            if let Some(particles) = &self.client.client_pack.polytone_particles
                && let Ok(mut f) = particles.frame.write()
            {
                f.clone_from(&frame);
            }
            environment.set_frame(&frame);
            polytone_frame = Some(&frame);
        }
        let sample_clock = |clock: &str| {
            self.client.remote.as_ref().map_or_else(
                || self.common.ui.clocks.total_by_name(clock).unwrap_or(0),
                |remote| remote.named_clock_time(clock),
            )
        };
        let mut sky = environment.sample_with_clock(
            &sunrise_level::environment::Sample {
                day_time: self.common.day_time(&lp.common.lv),
                rain,
                thunder,
                blend: Some(&blend),
                biome: Some(attributes_of(biome)),
                post_blend: Some(&post_blend),
                post_biome: Some(post_of(biome)),
            },
            &sample_clock,
        );
        self.end_flash_sky(lp, &mut sky, alpha);
        let lightning =
            self.common.flash > 0 && !self.client.settings.file.bool("hideLightningFlashes");
        if lightning {
            // ClientLevel's flash layer while skyFlashTime > 0: the sky colour
            // moves 22% of the way to (0.8, 0.8, 1.0).
            let flash = [0.8, 0.8, 1.0];
            sky.sky_color =
                std::array::from_fn(|i| sky.sky_color[i] + (flash[i] - sky.sky_color[i]) * 0.22);
            sky.sky_light_factor = 1.0;
        }
        pr.lap("pr_environment");
        // FishingHookRenderer's line, then DebugRenderer: chunk borders and
        // hitboxes (F3+G, F3+B).
        let mut lines = self.fishing_line(lp, alpha, size);
        let g = self.debug_gizmos(lp, alpha as f32, camera.to_array());
        lines.extend(g.lines);
        let on_top = g.on_top;
        pr.lap("pr_debug");
        let visuals = if self.client.title.0.is_none() {
            self.native_frame_visuals(lp, alpha, &mut lines)
        } else {
            native_visuals::FrameVisuals::default()
        };
        pr.lap("pr_native_visuals");
        let view = if view_roll == 0.0 {
            sunrise_client::camera::view_matrix(view_yaw, view_pitch)
        } else {
            glam::Mat4::from_quat(self.camera_orientation(lp).conjugate())
        };
        let at = camera.to_array();
        // GameRenderer.render3dHud: the debug crosshair, first person with the HUD shown.
        let mut crosshair = sunrise_client::gizmos::Gizmos::default();
        if debug_crosshair_drawn(
            self.debug_crosshair(),
            self.client.camera_type.is_first_person(),
            self.client.chat_ui.hide_gui,
            self.shows_panorama(lp),
            self.overlay_holds_view(),
        ) {
            let scale = self.gui_frame_for(size).scale();
            crosshair.debug_crosshair(at, view_pitch, view_yaw, scale);
        }
        let debug_lines = sunrise_client::gizmos::camera_relative(&lines, at, view);
        let debug_lines_on_top = sunrise_client::gizmos::camera_relative(&on_top, at, view);
        let debug_crosshair = sunrise_client::gizmos::camera_relative(&crosshair.on_top, at, view);
        // LevelExtractor.extractBlockOutline: model translucency controls draw order;
        // no outline when an entity is targeted (Minecraft.hitResult an EntityHitResult).
        let mut outline_after_terrain = false;
        // Taken after the last early return; the frame's end gives it back with the other storage.
        let mut scratch = std::mem::take(&mut self.client.frame_scratch);
        self.client.mob_offsets.get_mut().clear();
        let mut outline = std::mem::take(&mut scratch.outline);
        outline.clear();
        // GameRenderer.shouldRenderBlockOutline: not with the HUD hidden (F1), and only for a
        // player who may build. Adventure players only get one with a CAN_BREAK or
        // CAN_PLACE_ON item matching the block, and spectators with a menu block; Sunrise
        // does not open menus for spectators, so those never show it. An open
        // screen does not hide it: vanilla checks the HUD and the game mode, not the screen.
        let outline_hit = self
            .block_outline_hit(lp)
            // Starling: a touch that hides it.
            .filter(|_| !self.touch_hides_outline())
            .filter(|h| {
                let state = lp.common.lv.world.block(h.pos[0], h.pos[1], h.pos[2]);
                let mut canceled = false;
                self.native_block_highlight(lp, h.pos, state, alpha as f32, &mut canceled);
                !canceled
            });
        if let Some(h) = outline_hit {
            let state = lp.common.lv.world.block(h.pos[0], h.pos[1], h.pos[2]);
            outline_after_terrain = self
                .client
                .client_pack
                .render
                .model_catalog
                .collect(state, BlockPos::new(h.pos[0], h.pos[1], h.pos[2]))
                .is_ok_and(|models| {
                    models
                        .iter()
                        .any(|(_, model)| model.faces.iter().any(|f| f.translucent))
                });
            outline.extend(self.outline_edges_iter(lp, state, h.pos));
        }
        pr.lap("pr_outline");
        let title = self.shows_panorama(lp);
        let (yaw, pitch, roll) = if title {
            // PanoramaRenderer: the title cube spins at 0.1 degrees per tick, pitched 10 degrees.
            (
                self.client.panorama_rotation.update(
                    self.client.started.elapsed().as_secs_f32(),
                    self.client.settings.file.double("panoramaScrollSpeed") as f32,
                ),
                10.0,
                0.0,
            )
        } else {
            (view_yaw, view_pitch, view_roll)
        };
        let frame_view_matrix = if title {
            sunrise_client::camera::view_matrix(yaw, pitch)
        } else {
            view
        };
        let fov_degrees = if title {
            85.0
        } else {
            self.fov_degrees(lp, camera_alpha as f32, camera.to_array())
        };
        let cull_fov_degrees = if title {
            85.0
        } else {
            sunrise_client::gfx::cull_fov(fov_degrees, (self.client.settings.fov as i32) as f32)
        };
        let camera_effects = !title;
        let bob = if !camera_effects {
            glam::Mat4::IDENTITY
        } else {
            self.bob_matrix(lp, camera_alpha as f32)
        };
        let spin = if !camera_effects {
            glam::Mat4::IDENTITY
        } else {
            self.spinning_matrix(lp, alpha as f32)
        };
        let render_distance_chunks = self.effective_render_distance();
        let distance = (render_distance_chunks * 16) as f32;
        let depth_far = sunrise_client::camera::depth_far(
            render_distance_chunks,
            self.client.settings.cloud_range,
        );
        let mods_read_camera = !mod_api::__private::mods().is_empty();
        let view_transform = if camera_effects
            && lp.common.pl.player.is_some()
            && mod_api::__private::listened(mod_api::HookId::RenderViewTransform)
            && let Some(renderer) = &self.client.renderer.0
        {
            let usable = renderer.view_transform_validator(
                [yaw, pitch, roll],
                fov_degrees,
                depth_far,
                bob,
                spin,
            );
            mod_api::ViewTransform::with_frame(usable, |transform| {
                self.native_render_view_transform(lp, camera_alpha as f32, transform);
                glam::Mat4::from_cols_array(&transform.matrix())
            })
        } else {
            glam::Mat4::IDENTITY
        };
        let posed_bob = bob * view_transform;
        self.client.screen_blur_requested.set(false);
        self.client.native_camera_entity_eye =
            (!title && self.camera_subject(lp).is_some()).then_some(self.client.view.eye);
        let previous_camera = self.client.native_camera_frame.take();
        self.client.native_camera_frame = (mods_read_camera && !title).then(|| {
            let mut dimension =
                previous_camera.map_or_else(String::new, |snapshot| snapshot.dimension);
            dimension.clear();
            dimension.push_str(lp.common.lv.dim().id());
            let partial = camera_alpha as f32;
            mod_api::Camera {
                position: camera.to_array(),
                eye_height: self.client.view.eye_height_old
                    + (self.client.view.eye_height - self.client.view.eye_height_old) * partial,
                partial_tick: partial,
                yaw,
                pitch,
                roll,
                fov_degrees,
                near: 0.05,
                far: depth_far,
                view: (posed_bob * spin * frame_view_matrix).to_cols_array(),
                projection: glam::Mat4::perspective_rh(
                    fov_degrees * sunrise_core::geometry::trig::DEG_TO_RAD,
                    size[0] as f32 / size[1].max(1) as f32,
                    depth_far,
                    0.05,
                )
                .to_cols_array(),
                dimension,
            }
        });
        let _projection_frame = (!title).then(|| self.activate_projection_frame());
        pr.lap("pr_projection");
        let vanilla_skin = self.apply_player_skin_override(lp, title);

        // One frame for the maps the HUD and the world show: neither takes a slot the other

        // drew with in this frame.
        self.client.map_slots.next_frame();
        // GUI hooks project against this frame's camera, including its bob/spin and FOV.
        let mut hud = std::mem::replace(&mut self.client.hud_batch, HudBatch::scratch([1, 1]));
        sunrise_level::spans::time("hud", || {
            self.extract_frame_hud_into(
                lp,
                size,
                reload_overlay,
                title,
                camera.to_array(),
                view_yaw,
                view_pitch,
                fov_degrees,
                &mut hud,
            )
        });
        if reload_overlay.is_none() {
            self.flush_ime(lp, &mut hud);
        }
        self.resolve_inline_profiles(&hud.inline_profiles);
        pr.lap("pr_hud");
        // The packs' Polytone post chains, after vanilla's (#11486).
        let game_ticks = self.level_data.game_time as f64 + alpha;
        let delta_ticks = (game_ticks - self.client.polytone_post_ticks).clamp(0.0, 20.0) as f32;
        self.client.polytone_post_ticks = game_ticks;
        self.evaluate_pack_expressions(lp, polytone_frame);
        let (polytone_effects, polytone_extras) =
            match (&self.client.client_pack.polytone_post, polytone_frame) {
                (Some(post), Some(frame)) => {
                    let (effects, extras) = post.frame(frame);
                    (effects, Some(extras))
                }
                _ => (Vec::new(), None),
            };
        let mut requested_post_effects =
            std::mem::take(&mut self.client.requested_post_effects_buf);
        self.sync_requested_post_effects(
            lp,
            &mut requested_post_effects,
            polytone_effects.iter().map(String::as_str),
        );
        // Polytone's globals (wiki "Extra Shader Uniforms"), built only when something reads
        // them: here when an installed pack core shader does, and by the post effects when a
        // pass of theirs does (`Request::poly_globals`, called at most once a frame). The
        // renderer keeps the bytes in each reading core pipeline's blocks, which write them to
        // the GPU when that pipeline uploads its blocks for its draw; a post pass writes them
        // when it draws.
        let (sun_angle, day_time) = (sky.sun_angle, self.common.day_time(&lp.common.lv));
        let player = (lp.common.pl.player.as_ref()).map_or(camera.to_array(), |p| {
            [p.position.x, p.position.y, p.position.z]
        });
        let poly_globals = move || sunrise_client::polytone_post::PolyGlobals {
            // 26.3's reverse-Z projection, as the world's (and its depth) is.
            projection: glam::Mat4::perspective_rh(
                fov_degrees * sunrise_core::geometry::trig::DEG_TO_RAD,
                size[0] as f32 / size[1].max(1) as f32,
                depth_far,
                0.05,
            ),
            model_view: posed_bob * spin * frame_view_matrix,
            sun_angle: sun_angle * sunrise_core::geometry::trig::DEG_TO_RAD
                - std::f32::consts::FRAC_PI_2,
            day_time: day_time.rem_euclid(24000) as f32,
            delta_time: delta_ticks,
            player,
        };
        let post_globals = move || poly_globals().bytes();
        let core_globals = self.reads_poly_globals(lp).then(poly_globals);
        self.give_poly_globals(lp, core_globals.as_ref());
        self.client.expression_frame = frame;
        // Camera.createProjectionMatrixForCulling: max(fov, configuredFov), without bob or spin.
        self.client.view_frustum = self.world_view_frustum(
            camera,
            [cull_fov_degrees, yaw, pitch, roll],
            view_transform,
            depth_far,
        );
        let billboard_frustum = if self.client.settings.sunrise.taa {
            self.client.renderer.0.as_ref().map(|r| {
                r.camera_frustum_with_jitter(
                    cull_fov_degrees,
                    yaw,
                    pitch,
                    roll,
                    view_transform,
                    depth_far,
                )
            })
        } else {
            self.client.view_frustum
        };
        // Keep the buffer local while builders need mutable access to the game.
        let mut entities = std::mem::take(&mut self.client.entity_vertices);
        entities.clear();
        let mut static_block_entities = std::sync::Arc::from([]);
        let mut visible_static_block_entity_sections = Vec::new();
        let mut static_block_entity_stats = StaticCacheFrameStats::default();
        self.client.see_through_vertices.clear();
        self.client.glowing_vertices.get_mut().clear();
        self.client.shadow_only_vertices.get_mut().clear();
        pr.lap("pr_entity_setup");
        // The pack is chosen before entity geometry, so a pack that starts this frame
        // keeps block-entity models in the CPU stream instead of dropping them.
        let mut pack_inputs = if title {
            self.shader_pack_title_frame(lp);
            Default::default()
        } else {
            self.shader_pack_inputs(lp, camera, eye.map_or(camera, |e| e.0), alpha as f32, &sky)
        };
        self.check_screenshot_sequence_scene(lp);
        // Retain the existing additive particle stream; the ordered dragon emitter appends
        // the eyes and rays to it without changing their material routing.
        let mut additive = self.client.particles.0.take_additive();
        if !title && !kept_menu {
            self.client
                .frame_batch_reserved_quads
                .set(additive.len() / 4);
            let (built, static_sections, visible_static_sections, static_stats) =
                spans::time("entity_geometry", || {
                    self.entity_geometry_into(
                        lp,
                        camera,
                        alpha,
                        billboard_frustum,
                        entities,
                        &mut additive,
                        &mut scratch,
                    )
                });
            entities = built;
            static_block_entities = static_sections;
            visible_static_block_entity_sections = visible_static_sections;
            static_block_entity_stats = static_stats;
        } else {
            // No level behind the panorama, so no entity either: the GPU path's
            // draws are started by `begin_skinning`, which only `entity_geometry`
            // runs, and would otherwise stay those of the last world frame and
            // be drawn over the title (#8192). Its models stay stored.
            self.client.frame_batch_reserved_quads.set(0);
            self.client.skin_frame.get_mut().clear_draws();
        }
        pr.lap("pr_entities");
        let bolts = if title {
            Vec::new()
        } else {
            self.bolt_instances(lp, camera)
        };
        if !title {
            self.dragon_fireball_geometry(lp, camera, alpha, &mut entities);
        }
        pr.lap("pr_dragon_fireballs_bolts");
        let sky_effect_blocked = self.camera_subject(lp).is_some_and(|c| c.blocks_sky);
        let (celestial, celestial_bodies, stars) = if title {
            (Vec::new(), Vec::new(), None)
        } else if self.overworld_skybox(lp) && !sky_effect_blocked {
            // Camera.doesMobEffectBlockSky: no sun, moon or stars.
            self.celestial_geometry(lp, &sky, rain)
        } else if self.end_skybox(lp) && self.client.settings.sunrise.sky {
            let (flash, bodies) = self.end_flash_geometry();
            (flash, bodies, None)
        } else {
            (Vec::new(), Vec::new(), None)
        };
        self.custom_sky_frame(
            lp,
            [camera.x, camera.y, camera.z],
            &sky,
            (rain, thunder),
            lightning,
            title,
        );
        pr.lap("pr_celestial");
        let mut hand = std::mem::take(&mut scratch.hand);
        let mut hand_items = std::mem::take(&mut scratch.hand_items);
        if title || self.scoping(lp) {
            hand.clear();
            hand_items.clear();
        } else {
            self.client
                .frame_batch_reserved_quads
                .set((additive.len() / 4).saturating_add(entities.len() / 4));
            self.hand_geometry_into(lp, camera_alpha, &mut hand, &mut hand_items);
        }
        // GameRenderer.render3dHud: the screen effects after the hand, in
        // its pass (the hand pass draws with `bob * view`).
        if !title {
            let view = posed_bob * frame_view_matrix;
            let aspect = size[0] as f32 / size[1].max(1) as f32;
            self.item_activation_geometry(lp, camera_alpha as f32, view, aspect, &mut hand);
        }
        pr.lap("pr_hand");
        let hud_fov = self.hud_fov_degrees(lp, camera_alpha as f32, camera.to_array());
        let screen = if title {
            Vec::new()
        } else {
            let scale = lp
                .common
                .pl
                .player
                .as_mut()
                .and_then(|p| p.attribute("minecraft:scale").ok())
                .unwrap_or(1.0) as f32;
            let hand_projection = sunrise_client::camera::hand_projection(
                hud_fov,
                size[0] as f32,
                size[1].max(1) as f32,
                depth_far,
            );
            self.screen_quads(lp, alpha as f32, size, scale, hand_projection)
        };
        if !title {
            self.eye_geometry(lp, camera, &mut entities);
        }
        pr.lap("pr_screen_end");
        let mut weather = std::mem::take(&mut scratch.weather);
        if !title && self.can_have_weather(lp) && self.client.settings.sunrise.weather {
            sunrise_level::spans::time("weather", || {
                self.weather_geometry_into(lp, camera, alpha, &mut weather, &mut scratch.snow)
            });
        } else {
            weather.clear();
        }
        let border = (!title)
            .then(|| self.border_draw(lp, camera.to_array(), alpha as f32))
            .flatten();
        pr.lap("pr_weather_border");
        if title {
            self.client.dynamic_lights.clear();
        } else {
            self.gather_dynamic_lights(lp, camera, alpha);
        }
        pr.lap("pr_lights");
        pack_inputs.frame_timing = self
            .client
            .screenshot_sequence
            .0
            .as_ref()
            .map(screenshot_sequence::Sequence::timing);
        pr.lap("pr_shader_inputs");
        // Fog hooks may clear particles too. They must run before the final clear
        // boundary, not while constructing Frame after geometry has been extracted.
        let fog = self.frame_fog(lp, camera, &sky, biome, water_fog);
        let mut explicit_particle_quads = std::mem::take(&mut self.client.explicit_particle_quads);
        explicit_particle_quads.clear();
        if !title {
            // The renderer decides on the packs' GPU particle shaders before the quads are
            // built, and takes the records of the types it draws after.
            self.polytone_gpu_decide(lp, camera);
            let cull = self.client.particles.0.has_provider_particles().then(|| {
                sunrise_client::particles::ParticleCullView::new(
                    camera,
                    [yaw, pitch],
                    size,
                    self.client.settings.fov,
                    fov_degrees,
                    depth_far,
                )
            });
            self.client_particle_geometry(
                lp,
                camera,
                alpha,
                fov_degrees,
                cull.as_ref()
                    .map(|cull| (cull, &mut explicit_particle_quads)),
                &mut entities,
            );
            self.polytone_gpu_particles(lp, camera, alpha);
        }
        if !title {
            self.follow_debug_selection();
        }
        let mut world_geometry = self.client.world_geometry.take().expect("view storage");
        let white = self.client.gui.atlas.sprites["sunrise/white"];
        world_geometry.reset(
            camera.to_array(),
            view,
            [(white.u0 + white.u1) * 0.5, (white.v0 + white.v1) * 0.5],
        );
        world_geometry.set_model_cut(entities.len() as u32);
        world_geometry.set_time(
            ((self.level_data.game_time.rem_euclid(72_000) as f64 + alpha) / 20.0) as f32,
        );
        if let Some((skin, slim)) = vanilla_skin
            && let Some(avatar) = self.client.player_model.as_mut()
        {
            (avatar.skin, avatar.slim) = (skin, slim);
        }
        // After the mods' world geometry, whose labels add see-through copies.
        let see_through = std::mem::take(&mut self.client.see_through_vertices);
        let colored_lights = if self.client.title.0.is_none() {
            visuals.finish(self, camera)
        } else {
            Vec::new()
        };
        // Map textures and font glyphs changed while building this frame's
        // geometry (game/blocks/maps/mod.rs, world text) upload with this batch; draining
        // map_patches any earlier leaves them a frame behind.
        hud.patches.append(&mut self.client.map_patches);
        hud.map_tiles.append(&mut self.client.map_tiles);
        if title {
            // The title frame lets the map pages go (`MapPages::clear`): a map shown again
            // uploads again.
            self.client.map_slots.forget();
        }
        hud.patches.append(self.client.text_patches.get_mut());
        self.dynamic_texture_commands(&mut hud.dynamic_commands);
        let entity_spans = std::mem::take(self.client.entity_spans.get_mut());
        let entity_motion = std::mem::take(self.client.entity_motion.get_mut());
        let entity_motion_posed = std::mem::take(self.client.entity_motion_posed.get_mut());
        let glowing = std::mem::take(self.client.glowing_vertices.get_mut());
        let shadow_only = std::mem::take(self.client.shadow_only_vertices.get_mut());
        let skin = std::mem::take(self.client.skin_frame.get_mut());
        use sunrise_world::dimension_type::Skybox;
        let skybox = self.dimension_type(lp).skybox;
        let camera_fog = self.camera_fog_type(lp, camera.to_array());
        let boss_world_fog = self.client.boss_overlay.should_create_world_fog();
        let fast_clouds = self.effective_clouds() == "fast";
        let game_time = self.common.level_data.game_time;
        // Re-validate and arm screenshot capture before Frame borrows self.
        self.arm_screenshot_sequence_capture(lp);
        if self.client.screenshot_sequence.0.is_none() {
            pack_inputs.frame_timing = None;
        }
        let mut frame = Frame {
            weather: &weather,
            weather_time: sunrise_client::weather::Time::new(game_time, alpha as f32),
            nether_lighting: self.nether_lighting(lp),
            camera,
            yaw,
            pitch,
            roll,
            fov_degrees,
            cull_fov_degrees,
            eye: eye.filter(|_| !title).map_or(camera, |e| e.0),
            eye_rotation: eye.filter(|_| !title).map_or([yaw, pitch], |e| e.1),
            first_person: eye.is_none() || title || !self.client.view.detached,
            bob,
            view_transform,
            spin,
            sky,
            shadow_scene_revision: (
                lp.common.lv.world.revision,
                lp.common.lv.world.chunks.membership_revision(),
            ),
            shadow_cache: self.client.settings.sunrise.shadow_cache,
            distance,
            detail_distance: effective_detail_distance,
            shadow_distance: Some(effective_detail_distance),
            depth_far,
            underwater,
            water_plane: if title
                || underwater
                || !self
                    .client
                    .renderer
                    .0
                    .as_ref()
                    .is_some_and(|r| r.wants_water_plane())
            {
                None
            } else {
                self.water_plane(lp, camera)
            },
            title,
            sky_pass: !title
                && sunrise_client::fog::sky_pass_present(camera_fog, sky_effect_blocked, skybox),
            sky_blocked: sunrise_client::fog::sky_pass_skipped(
                camera_fog,
                sky_effect_blocked,
                boss_world_fog,
            ),
            skybox: skybox == Skybox::Overworld && self.client.settings.sunrise.sky,
            end_sky: skybox == Skybox::End && self.client.settings.sunrise.sky,
            end_sky_sprite: self
                .client
                .gui
                .atlas
                .sprites
                .get("environment/end_sky")
                .map(|r| [r.u0, r.v0, r.u1, r.v1]),
            boss_world_fog,
            environment_fog: (lp.common.lv.dim() == Dim::Nether)
                .then_some((sky.fog_start, sky.fog_end)),
            cave_culling,
            water_fog,
            fog: Some(fog),
            dark_disc: self.dark_disc(lp, camera),
            outline,
            outline_after_terrain,
            outline_high_contrast: self.client.settings.file.bool("highContrastBlockOutline"),
            debug_lines: &debug_lines,
            debug_lines_on_top: &debug_lines_on_top,
            debug_crosshair: &debug_crosshair,
            hud: &hud,
            glint_alpha: self.client.glint_frame.alpha,
            glint_ticks: self.client.glint_frame.scroll_ticks(),
            clouds: self
                .frame_cloud_uv(title, &sky)
                .map(|uv| sunrise_client::clouds::Input {
                    texture: &self.client.client_pack.clouds,
                    uv,
                    camera,
                    time: game_time,
                    partial_tick: alpha,
                    range: self.client.settings.cloud_range,
                    fast: fast_clouds,
                    color: sky.cloud_color,
                    height: sky.cloud_height,
                }),
            entities: &entities,
            explicit_particles: Some(&explicit_particle_quads),
            static_block_entities: &static_block_entities,
            visible_static_block_entity_sections: &visible_static_block_entity_sections,
            static_block_entity_stats,
            entity_motion: &entity_motion,
            entity_motion_posed: &entity_motion_posed,
            entity_spans: &entity_spans,
            skin: skin.pending().then_some(&skin),
            glowing: &glowing,
            dynamic_lights: &self.client.dynamic_lights,
            colored_lights: &colored_lights,
            emissive_layers: if self.client.title.0.is_none() {
                &self.client.client_pack.render.emissive_layers
            } else {
                &[]
            },
            lightning: sunrise_client::gfx::lightning::Input {
                bolts: &bolts,
                uv: sunrise_client::gfx::lightning::white_uv(&self.client.gui.atlas.font.white()),
            },
            additive: &additive,
            see_through: &see_through,
            world_primitives: Default::default(),
            shadow_only: &shadow_only,
            celestial: if self.client.settings.sunrise.sky || title {
                &celestial
            } else {
                &[]
            },
            // With `celestial` left empty, these have no quad to draw.
            celestial_bodies: &celestial_bodies,
            stars: stars.filter(|_| self.client.settings.sunrise.sky || title),
            hand: &hand,
            hand_items: &hand_items,
            hand_fov_degrees: hud_fov,
            screen: &screen,
            pack: pack_inputs,
            border,
            game_time: self.level_data.game_time as f32,
            shader_game_time: ((self.level_data.game_time % 24000) as f32 + alpha as f32) / 24000.0,
            crumbling_sprite: frame_geometry::crumbling_sprite(
                &self.client.gui.atlas.sprites,
                self.client.settings.improved_transparency,
            ),
            end_portal_sprites: ["environment/end_sky", "entity/end_portal/end_portal"].map(|n| {
                self.client
                    .gui
                    .atlas
                    .sprites
                    .get(n)
                    .map_or([0.0; 4], |r| [r.u0, r.v0, r.u1 - r.u0, r.v1 - r.v0])
            }),
            ticks: self.texture_clock(lp),
            darkness: self.darkness_lighting(lp, alpha as f32),
            night_vision: self.night_vision_intensity(lp, alpha as f32),
            block_flicker: self.client.fog.block_light_flicker,
            boss_darken: self
                .client
                .boss_overlay
                .darken_amount(self.common.clock.fraction() as f32),
            menu_blur: self.menu_blur(lp),
            menu_blur_cache,
            post_effects: sunrise_client::post_chain::Request {
                effects: &requested_post_effects,
                root: &self.common.pack.source,
                extras: polytone_extras.as_ref(),
                poly_globals: Some(&post_globals),
                menu_blur_radius: self.client.settings.menu_blur as f32,
                // GlobalSettingsUniform.update.
                globals: sunrise_client::post_chain::Globals {
                    camera_block_pos: [
                        camera.x.floor() as i32,
                        camera.y.floor() as i32,
                        camera.z.floor() as i32,
                    ],
                    camera_offset: [
                        (camera.x.floor() - camera.x) as f32,
                        (camera.y.floor() - camera.y) as f32,
                        (camera.z.floor() - camera.z) as f32,
                    ],
                    game_time: ((self.level_data.game_time % 24000) as f32 + alpha as f32)
                        / 24000.0,
                    ..Default::default()
                },
            },
            chunk_fade: self.client.settings.chunk_fade as f32,
        };
        pr.lap("pr_frame");
        // Renderer encoding and GPU waiting belong to render, not prepare.
        drop(prepare);
        let debug_passes = self.debug_lists_gpu_passes();
        let lightmap_chart = self.debug_shows_lightmap();
        let mut prepared_draws =
            std::mem::take(&mut *self.client.prepared_model_draws.borrow_mut());
        let gui_frame = self
            .renderer_gui_frame()
            .filter(|frame| frame.clip().is_some());
        let mut renderer_slot = self.client.renderer.0.take();
        let result = match renderer_slot.as_mut() {
            Some(renderer) => {
                use sunrise_client::client_perf::request::GpuSwitch;
                let capture_gpu = self.client.profile.gpu();
                let recording = capture_gpu != GpuSwitch::Off;
                renderer.set_pass_timing(
                    debug_passes
                        || self.client.gpu_passes
                        || recording
                        || crate::performance::gpu_profile(),
                );
                renderer.set_lightmap_readback(lightmap_chart);
                renderer.set_keep_timed_frames(recording);
                renderer.set_pass_detail(
                    self.client.gpu_pass_detail || capture_gpu == GpuSwitch::Detail,
                );
                // `gpu_passes` and a capture's `--gpu` are measurements: they take every sample they can.
                renderer.set_pass_timing_gap(if self.client.gpu_passes || recording {
                    Duration::ZERO
                } else {
                    sunrise_client::debug_overlay::GPU_TIMING_GAP
                });
                renderer.stage_prepared_draws(&prepared_draws);
                self.client.render_snapshot.set(Some(RenderSnapshot {
                    gui_frame,
                    framebuffer: [renderer.config.width, renderer.config.height],
                    prepared_generation: renderer.prepared_generation(),
                    staged_prepared_draws: prepared_draws.len() as u64,
                }));
                self.client
                    .pack_frame_state
                    .set(renderer.shader_pack_state(&frame));
                let mut slots = self.client.pack_frame_slots.borrow_mut();
                slots.clear();
                slots.extend_from_slice(renderer.pack_bound_mod_slots());
                drop(slots);
                let world_camera = self
                    .client
                    .native_camera_frame
                    .as_ref()
                    .filter(|_| self.has_world_render_hooks());
                let mut driver = world_camera.map(|camera| {
                    native_custom_geometry::GameWorldStageDriver::new(
                        lp,
                        self,
                        camera,
                        alpha,
                        &mut world_geometry,
                    )
                });
                let rendered = consume(
                    renderer,
                    &frame,
                    driver
                        .as_mut()
                        .map(|d| d as &mut dyn sunrise_client::gfx::world_primitives::FrameHooks),
                );
                drop(driver);
                self.client.render_snapshot.set(None);
                rendered
            }
            None => {
                self.client.pack_frame_state.set(None);
                self.client.pack_frame_slots.borrow_mut().clear();
                Err("renderer".into())
            }
        };
        scratch.outline = std::mem::take(&mut frame.outline);
        drop(frame);
        self.client.renderer.0 = renderer_slot;
        self.apply_pending_present_mode();
        self.client.requested_post_effects_buf = requested_post_effects;
        prepared_draws.clear();
        *self.client.prepared_model_draws.borrow_mut() = prepared_draws;
        if self
            .client
            .renderer
            .0
            .as_ref()
            .is_some_and(|renderer| renderer.map_page_allocation_failed())
            && sunrise_client::hud::fallback_to_shared_map_atlas()
        {
            log::warn!("Map pages: rebuilding the shared atlas after allocation failure");
            self.reload_packs(lp);
        }
        let _cleanup = spans::guard("pr_cleanup");
        // A frame the surface refused (occluded, lost, timed out) is `Ok(false)`.
        self.client.frame_drawn = matches!(result, Ok(true));
        // Restore storage even when rendering fails (for example, a lost surface).
        self.client.entity_vertices = entities;
        self.client.explicit_particle_quads = explicit_particle_quads;
        self.client.world_geometry = Some(world_geometry);
        *self.client.entity_spans.get_mut() = entity_spans;
        *self.client.entity_motion.get_mut() = entity_motion;
        *self.client.entity_motion_posed.get_mut() = entity_motion_posed;
        *self.client.glowing_vertices.get_mut() = glowing;
        *self.client.shadow_only_vertices.get_mut() = shadow_only;
        let mut skin = skin;
        // The renderer took the new models when its store grew by them; otherwise they stay
        // pending, or the stores restart (`SkinModels::begin`).
        if self
            .client
            .renderer
            .0
            .as_ref()
            .and_then(|r| r.skinned_models())
            .is_some_and(|stored| stored == skin.base + skin.new_model.len() as u32)
        {
            skin.handed();
        }
        *self.client.skin_frame.get_mut() = skin;
        self.client.see_through_vertices = see_through;
        self.client.hud_batch = hud;
        self.client.particles.0.return_additive(additive);
        (scratch.hand, scratch.hand_items, scratch.weather) = (hand, hand_items, weather);
        self.client.frame_scratch = scratch;
        result
    }
    pub(in crate::game::client_side) fn renderer_pointer_projection(
        &self,
    ) -> Option<sunrise_client::window::PointerProjection> {
        let r = self.client.renderer.0.as_ref()?;
        Some(self.pointer_projection([r.config.width, r.config.height]))
    }
    /// Dispatch the button to the top screen, not to the gameplay mappings underneath it.
    pub(in crate::game::client_side) fn route_screen_button(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        button: MouseButton,
        code: i32,
        pressed: bool,
        double_click: bool,
    ) -> Result<bool> {
        let left = button == MouseButton::Left;
        let left_press = pressed && left;
        if self.client.command_prompt.0.is_some() {
            return Ok(left_press && self.command_prompt_click(lp));
        }
        if self.client.link_prompt.is_some() {
            return Ok(left_press && self.link_prompt_click(lp));
        }
        if self.client.code_of_conduct.is_some() {
            return Ok(left_press && self.code_of_conduct_click(lp)?);
        }
        if self.client.server_packs.0.prompt.is_some() {
            return Ok(left_press && self.pack_prompt_click(lp)?);
        }
        if self.dialog_open() {
            return if !left {
                Ok(false)
            } else if pressed {
                self.dialog_click(lp)
            } else {
                Ok(self.dialog_release(lp))
            };
        }
        // ConnectScreen's Cancel, under the prompts and dialogs above.
        if self.remote_loading(lp) {
            return Ok(left_press && self.connect_screen_click(lp)?);
        }
        if self.client.screen == Screen::Win {
            return Ok(false);
        }
        if self.client.screen == Screen::Options {
            return if self.options_waiting_for_mouse() && pressed {
                self.options_bind_mouse(lp, button)?;
                Ok(true)
            } else if matches!(button, MouseButton::Left | MouseButton::Right) {
                self.options_mouse(lp, pressed, !left)
            } else {
                Ok(false)
            };
        }
        if self.title_input_active() {
            if !pressed {
                if left && self.client.screen != Screen::Options {
                    self.release_title_player();
                }
                return Ok(left
                    && self.client.title.0.as_mut().is_some_and(|title| {
                        let released = title.release();
                        title.release_field() || released
                    }));
            }
            if left && self.title_player_at(self.client.cursor) {
                self.press_title_player(lp);
                return Ok(true);
            }
            if !matches!(button, MouseButton::Left | MouseButton::Middle) {
                return Ok(self.preset_editor_mouse_clicked(lp, code, double_click));
            }
            let size = self
                .client
                .renderer
                .0
                .as_ref()
                .map_or([1, 1], |r| [r.config.width, r.config.height]);
            let gui = self.gui_frame_for(size).size();
            if button == MouseButton::Middle {
                // The world list takes any button; middle selects without joining.
                return Ok(self.preset_editor_mouse_clicked(lp, code, double_click)
                    || self.client.title.0.as_mut().is_some_and(|title| {
                        title.select_world_at(self.client.cursor.0, self.client.cursor.1, gui)
                    }));
            }
            let atlas = &self.client.gui.atlas;
            let shift = self.has_shift_down();
            let (action, sound, widget) =
                self.client
                    .title
                    .0
                    .as_mut()
                    .map_or((Action::None, false, false), |title| {
                        let (action, sound, widget) = title.click_with_outcome(
                            self.client.cursor.0,
                            self.client.cursor.1,
                            gui,
                        );
                        let field = title.press_field(atlas, self.client.cursor, gui, shift);
                        let (rule_sound, rules) =
                            title.press_rules_with_outcome(atlas, self.client.cursor, gui);
                        (action, sound || rule_sound, widget || field || rules)
                    });
            // Done/Cancel are the bound editor's normal widgets. They take the click even
            // when the actual mode change is deferred to `settle_title_mode`.
            let handled = widget || self.preset_editor_mouse_clicked(lp, code, double_click);
            self.save_title_options();
            if sound {
                self.play_audio_button_click(lp);
            }
            self.title_action(lp, action)?;
            self.reopen_data_packs(lp)?;
            return Ok(handled);
        }
        if self.client.book.is_some() || self.client.sign_edit.is_some() {
            if !left_press {
                return Ok(false);
            }
            let size = self
                .client
                .renderer
                .0
                .as_ref()
                .map_or([1, 1], |r| [r.config.width, r.config.height]);
            return Ok(if self.client.book.is_some() {
                self.book_click(lp, size)
            } else {
                self.sign_edit_click(lp, size)
            });
        }
        if !self.is_redirecting_engine_click()
            && matches!(self.client.screen, Screen::Inventory | Screen::Creative)
            && let Some(key) = self
                .client
                .settings
                .keys
                .container_mouse_key(button, lp.common.pl.creative)
        {
            if pressed && lp.common.pl.carried.is_none() {
                self.inventory_hotkey(lp, key);
            }
            // Neither edge of a bound button is an ordinary slot click.
            return Ok(true);
        }
        // AbstractContainerScreen.mouseClicked (also Creative's fallback) handles
        // every press, even when no widget or slot accepts it. Releases answer separately.
        Ok(match self.client.screen {
            Screen::Inventory | Screen::Creative
                if !matches!(button, MouseButton::Left | MouseButton::Right) =>
            {
                if self.client.settings.keys.get("key.pickItem")
                    != sunrise_client::keybinds::mouse_name(button)
                {
                    return Ok(pressed);
                }
                if pressed {
                    self.inventory_pick_press(lp);
                    true
                } else {
                    self.inventory_pick_release(lp)
                }
            }
            Screen::Inventory if pressed => {
                self.inventory_press(lp, !left) || !self.is_redirecting_engine_click()
            }
            Screen::Inventory => {
                self.inventory_mouse_release(lp, !left)
                    || (self.station_release(lp) | self.recipe_book_release())
            }
            Screen::Chat if left_press => self.chat_click(lp),
            Screen::Creative if pressed => {
                self.click_creative(lp, !left) || !self.is_redirecting_engine_click()
            }
            Screen::Creative => {
                let taken = self.inventory_mouse_release(lp, !left)
                    || (left && self.client.creative_screen.0.release());

                // Starling: Bedrock Inventory's window follows the pointer again.
                self.client.bedrock_held = false;
                taken
            }
            Screen::Paused if left_press && self.client.pause_menu => self.pause_click(lp)?,
            Screen::WorldOptions if left_press => self.world_options_click(lp),
            Screen::ServerLinks if left_press => self.server_links_click(lp)?,
            Screen::DebugOptions if left_press => self.debug_options_click(lp),
            Screen::DebugOptions if left => self.debug_options_release(),
            Screen::ConfirmLink if left_press => self.confirm_link_click(lp),
            Screen::DemoIntro if left_press => self.demo_intro_click(lp),
            Screen::DialogWarning if left_press => self.dialog_warning_click(lp)?,
            Screen::WorldOptions if left => self.world_options_release(),
            Screen::Friends if left_press => self.friends_screen_click(lp),
            Screen::Social if left_press => self.social_click(lp),
            Screen::CommandBlock if left_press => self.command_block_click(lp),
            Screen::BlockEditor if left_press => self.block_editor_click(lp),
            Screen::BlockEditor if left => self.block_editor_release(),
            Screen::Dead if left_press => self.death_click(lp)?,
            Screen::Advancements if left => {
                let size = self
                    .client
                    .renderer
                    .0
                    .as_ref()
                    .map_or([1, 1], |r| [r.config.width, r.config.height]);
                self.advancements_mouse(lp, pressed, size)
            }
            Screen::Stats if left_press => {
                let size = self
                    .client
                    .renderer
                    .0
                    .as_ref()
                    .map_or([1, 1], |r| [r.config.width, r.config.height]);
                self.stats_click(lp, size)
            }
            Screen::Stats if left => self.stats_release(),
            Screen::GameModeSwitcher if !pressed => self.switcher_release(lp, button),
            _ => false,
        })
    }
    /// Dispatch to the topmost screen only, taking the receiver's own result.
    pub(in crate::game::client_side) fn screen_drag_response(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        overlay: Option<&str>,
        button: MouseButton,
        framebuffer: [u32; 2],
        gui: (f32, f32),
    ) -> Result<bool> {
        let left = button == MouseButton::Left;
        if let Some(overlay) = overlay {
            return Ok(left && overlay == "dialog" && self.dialog_drag());
        }
        if !self.menu_focus_synthetic_pointer() && self.container_drag(lp) {
            return Ok(true);
        }
        if self.client.screen == Screen::Playing
            && let Some(title) = self.client.title.0.as_mut()
        {
            return Ok(left
                && (title.drag(self.client.cursor, gui)
                    || title.drag_field(&self.client.gui.atlas, self.client.cursor.0)));
        }
        Ok(match self.client.screen {
            Screen::BlockEditor if left => self.block_editor_drag(),
            Screen::Advancements if left => self.advancements_drag(lp),
            Screen::Stats if left => self.stats_drag(lp),
            Screen::DebugOptions if left => self.debug_options_drag(),
            Screen::WorldOptions if left => self.world_options_drag(),
            Screen::Options if left => self.options_drag(lp)?,
            Screen::Creative => {
                let frame = self.gui_frame_for(framebuffer);
                let (_, oy) = Self::creative_origin_in(frame.size());
                (left
                    && self
                        .client
                        .creative_screen
                        .0
                        .drag_scrollbar(self.client.cursor.1 - oy))
                    || self.inventory_drag_move(lp)
            }
            Screen::Inventory => {
                (left && (self.station_drag(lp) || self.recipe_book_drag(lp)))
                    || self.inventory_drag_move(lp)
            }
            _ => false,
        })
    }
    pub(in crate::game::client_side) fn screen_key_response(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        shortcut: Option<sunrise_client::clipboard::EditShortcut>,
    ) -> Result<bool> {
        let instance = self.client.screen_state.0.screen_instance;
        let modifiers = glfw_modifiers(self.client.modifiers);
        if !pressed {
            if self.mounted_widget_key_released(lp, key, modifiers) {
                return Ok(true);
            }
            if self.client.screen_state.0.screen_instance != instance
                || self.observed_overlay_now().is_some()
            {
                return Ok(false);
            }
            return match self.client.screen {
                Screen::Options => self.options_key_released(lp, key),
                Screen::Win => self.win_key(lp, key, false),
                _ => Ok(false),
            };
        }
        if !repeat && self.container_key(lp, key) {
            return Ok(true);
        }
        if self.client.screen_state.0.screen_instance != instance {
            return Ok(false);
        }
        // AdvancementsScreen.keyPressed consumes its own binding before its children.
        if self.client.screen == Screen::Advancements
            && self.observed_overlay_now().is_none()
            && sunrise_client::keybinds::key_name(key)
                == Some(self.client.settings.keys.get("key.advancements"))
        {
            self.close_advancements(lp);
            return Ok(true);
        }
        if key == KeyCode::Escape
            && self.client.screen == Screen::Mod
            && self.observed_overlay_now().is_none()
        {
            self.close_mod_screen(lp);
            return Ok(true);
        }
        if self.mounted_widget_key_pressed(lp, key, repeat, modifiers) {
            return Ok(true);
        }
        if self.client.screen_state.0.screen_instance != instance {
            return Ok(false);
        }
        let overlay = self.observed_overlay_now();
        let container =
            matches!(self.client.screen, Screen::Inventory | Screen::Creative) && overlay.is_none();
        if overlay == Some("dialog")
            && (!self.client.screen_state.0.widgets.has_focus() || key == KeyCode::Escape)
            && self.dialog_key(lp, key, shortcut)?
        {
            return Ok(true);
        }
        if self.preset_editor_key(lp, key) {
            return Ok(true);
        }
        let focus_handled = self.key_focus_key(lp, event_loop, key);
        if let Some(handled) = focus_handled
            && (handled || !container)
        {
            return Ok(handled);
        }
        if self.client.screen_state.0.screen_instance != instance {
            return Ok(false);
        }
        // The real focused child has already had the key. A custom child's declined key
        // is not translated into a mouse click or passed to a vanilla field behind it.
        if !container && self.client.screen_state.0.widgets.has_focus() && key != KeyCode::Escape {
            return Ok(false);
        }
        match self.observed_overlay_now() {
            Some("command_prompt") => return Ok(self.command_prompt_key(lp, key)),
            Some("link_prompt") => {
                if key == KeyCode::Escape {
                    self.answer_link_prompt(lp, false);
                    return Ok(true);
                }
                return Ok(false);
            }
            Some("server_pack_prompt") => {
                if key == KeyCode::Escape {
                    self.answer_pack_prompt(lp, false)?;
                    return Ok(true);
                }
                return Ok(false);
            }
            Some("code_of_conduct" | "dialog") => return Ok(false),
            _ => {}
        }
        if self.client.sign_edit.is_some() {
            return Ok(self.sign_edit_key(lp, key, shortcut));
        }
        if self.client.book.is_some() {
            return Ok(self.book_key(lp, key, shortcut));
        }
        if self.client.screen == Screen::Playing && self.client.title.0.is_some() {
            return self.title_screen_key(lp, key, shortcut);
        }
        match self.client.screen {
            Screen::Chat => return Ok(self.chat_key(lp, key, shortcut)),
            Screen::Social => return Ok(self.social_key(lp, key)),
            Screen::CommandBlock => return Ok(self.command_block_key_code(lp, key, shortcut, None)),
            Screen::BlockEditor => return Ok(self.block_editor_key_code(lp, key, shortcut, None)),
            Screen::DebugOptions => return Ok(self.debug_options_key(lp, key, shortcut)),
            Screen::Options => {
                if shortcut.is_some_and(|shortcut| self.options_shortcut(shortcut)) {
                    return Ok(true);
                }
                return self.options_key(lp, key, None);
            }
            Screen::WorldOptions if key != KeyCode::Escape => {
                return Ok(self.world_options_key(lp, key, shortcut));
            }
            Screen::Win => return self.win_key(lp, key, true),
            Screen::Paused if self.client.pause_menu && key != KeyCode::Escape => {
                return self.pause_key(lp, key);
            }
            Screen::Dead => return self.death_key(lp, key),
            Screen::Stats if key != KeyCode::Escape => return Ok(self.stats_key(lp, key)),
            _ => {}
        }
        if container {
            return self.container_screen_key(lp, key, shortcut);
        }
        if key == KeyCode::Escape && self.client.screen != Screen::Playing {
            self.key_pressed(lp, key, key)?;
            return Ok(true);
        }
        Ok(false)
    }
    #[allow(dead_code)]
    #[inline(always)]
    pub(in crate::game) fn set_client_message(&mut self, text: String) {
        self.client.message = Some((text, Instant::now()));
    }
    #[inline(always)]
    pub(in crate::game) fn client_award_stat(&mut self, _: &str, _: &str, _: i32) {}
    #[inline(always)]
    pub(in crate::game) fn client_award_custom_stat(&mut self, _: &str, _: i32) {}
    #[allow(dead_code)]
    #[inline(always)]
    pub(in crate::game) fn client_container_changed(&mut self, _: (i32, i32, i32)) {}
    pub fn set_window_cursor(
        &mut self,
        sample: sunrise_client::window::PointerSample,
        projection: sunrise_client::window::PointerProjection,
    ) {
        self.client.window_cursor = Some(sample);
        self.client.cursor = self.in_interface(projection.project_pointer(sample).subpixel());
    }

    /// Starling: a pointer in the interface's own space (`interface_origin`: the menus' safe area
    /// on a phone, nothing elsewhere).
    pub(in crate::game) fn in_interface(&self, (x, y): (f32, f32)) -> (f32, f32) {
        let [ox, oy] = self.interface_origin();
        (x - ox, y - oy)
    }
    /// The title remains the no-level sentinel while debug options or a mod's
    /// screen covers it. Only UI dispatch ignores it; world loading and
    /// simulation still see it.
    pub fn title_input_active(&self) -> bool {
        self.client.title.0.is_some()
            && !matches!(self.client.screen, Screen::DebugOptions | Screen::Mod)
    }
    pub(in crate::game::client_side) fn title_screen_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        shortcut: Option<sunrise_client::clipboard::EditShortcut>,
    ) -> Result<bool> {
        let field_focused = self.vanilla_text_field_focused(lp);
        if let Some(shortcut) = shortcut
            && field_focused
        {
            self.title_shortcut(shortcut);
            return Ok(true);
        }
        let ctrl = self.has_control_down_with_quirk();
        let shift = self.has_shift_down();
        if let Some(sound) = self
            .client
            .title
            .0
            .as_mut()
            .and_then(|t| t.tab_bar_key(key, ctrl, shift))
        {
            if sound {
                self.play_audio_button_click(lp);
            }
            return Ok(true);
        }
        let size = self.gui_size();
        let Some(title) = self.client.title.0.as_mut() else {
            return Ok(false);
        };
        match key {
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space
                if key != KeyCode::Space
                    || (!title.has_caret_field()
                        && (title.list_focused() || title.focused_button.is_some())) =>
            {
                let (action, sound) = self.with_screen_input_overrides(|game| {
                    game.client
                        .title
                        .0
                        .as_mut()
                        .map_or((Action::None, false), |title| title.confirm_key_size(size))
                });
                let handled = sound || !matches!(action, Action::None);
                self.save_title_options();
                if sound {
                    self.play_audio_button_click(lp);
                }
                self.title_action(lp, action)?;
                Ok(handled)
            }
            KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::ArrowLeft
            | KeyCode::ArrowRight
            | KeyCode::Home
            | KeyCode::End
                if title.has_caret_field() =>
            {
                Ok(title.field_key(key, ctrl, shift))
            }
            KeyCode::ArrowLeft | KeyCode::ArrowRight | KeyCode::ArrowUp | KeyCode::ArrowDown => {
                title.arrow_key(key, size, shift);
                Ok(false)
            }
            key if title.page_missing_mods(key, size) => Ok(true),
            KeyCode::Backspace if field_focused => {
                self.title_edit(None, true);
                Ok(true)
            }
            KeyCode::Tab => {
                title.tab_dir(shift, size);
                Ok(false)
            }
            KeyCode::Escape => {
                title.escape();
                self.reopen_data_packs(lp)?;
                self.save_title_options();
                Ok(true)
            }
            KeyCode::F5 if matches!(title.mode, sunrise_client::title::Mode::Multiplayer(_)) => {
                title.refresh_servers();
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    /// Sets up the same block-entity scene for both world draw paths.
    pub(in crate::game::client_side) fn with_block_entity_scene(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        partial: f32,
        dynamic_visible: &dyn Fn([i32; 3], u32, glam::DVec3, glam::DVec3) -> bool,
        draw: impl FnOnce(&BlockEntityScene<'_>),
    ) {
        let lid = |p: [i32; 3]| self.chest_lid(p, partial);
        let anim = |p: [i32; 3]| self.block_anim(lp, p, partial);
        let substitute =
            |text: &sunrise_game_data::text::Text| self.substitute_inline_images(lp, text);
        let inline_sprite =
            |atlas: &str, sprite: &str| self.client.gui.atlas.inline_sprite(atlas, sprite);
        use block_entity_render::SignOutline;
        let sign_outline = if lp.common.pl.player.is_some()
            && self.client.camera_type.is_first_person()
            && self.scoping(lp)
        {
            SignOutline::FirstPersonScope
        } else {
            self.camera_subject(lp)
                .map_or(SignOutline::None, |subject| {
                    SignOutline::CameraEntity(glam::DVec3::from_array(subject.camera.position))
                })
        };
        let scene = BlockEntityScene {
            camera,
            sign_outline,
            orientation: self.camera_orientation(lp),
            anim: &anim,
            texts: None,
            partial,
            game_time: self.level_data.game_time,
            max_y: lp.common.lv.world.shape.max_y() - 1,
            world: &lp.common.lv.world,
            sprites: &self.client.gui.atlas.sprites,
            emissive: &self.client.gui.atlas.emissive,
            translucent_sprites: &self.client.gui.atlas.translucent,
            atlas_revision: self.client.gui.atlas.revision,
            nether: self.nether_lighting(lp),
            lid: &lid,
            sign: &|p| match lp.common.lv.world.block_entities.get(&(p[0], p[1], p[2])) {
                Some(BlockEntity::Sign(sign)) => Some(sign),
                _ => None,
            },
            inline_images: self.inline_images_revision().map(|revision| {
                block_entity_render::SignInlineImages {
                    revision,
                    substitute: &substitute,
                    sprite: &inline_sprite,
                }
            }),
            banner: &|p| self.banner_layers_at(lp, p),
            skull: &|p| self.skull_skin_at(lp, p),
            glyph: &|c| self.client.gui.atlas.glyph_cell(c),
            glyphs: self.client.gui.atlas.font.epoch(),
            font: Some(&self.client.gui.atlas.font),
            dynamic_visible: Some(dynamic_visible),
        };
        draw(&scene);
    }
}

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::integrated_common::IntegratedCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::build_creative_mode_tab_contents::GameHooks as _;

/// `ShulkerRenderer.getRenderOffset` returns only its teleport offset; every other mob adds the riding cart's `passengerOffset`.
fn mob_offset_with_carts(
    species: sunrise_sim::mobs::Species,
    own: glam::DVec3,
    carts: impl FnOnce() -> Vec3,
) -> glam::DVec3 {
    if species == sunrise_sim::mobs::Species::Shulker {
        return own;
    }
    let carts = carts();
    own + glam::DVec3::new(carts.x, carts.y, carts.z)
}

#[cfg(test)]
mod mob_offset_tests {
    use super::mob_offset_with_carts;
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::mobs::Species;

    #[test]
    fn a_riding_shulker_keeps_only_its_teleport_offset() {
        let teleport = glam::DVec3::new(0.25, -1.5, 0.75);
        let offset = mob_offset_with_carts(Species::Shulker, teleport, || {
            panic!("a shulker never samples the cart passenger path")
        });
        assert_eq!(offset, teleport);
    }

    #[test]
    fn other_mobs_add_the_riding_cart_offset() {
        let own = glam::DVec3::new(0.25, 0.0, -0.5);
        let offset = mob_offset_with_carts(Species::Enderman, own, || Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(offset, glam::DVec3::new(1.25, 2.0, 2.5));
    }
}
