//! A mod's general entity rows on the window, drawn by the renderer registered for their type.
use super::entity_culling;
use super::native_entity_renderers::EntityRendererTable;
use glam::DVec3;
use std::{sync::Arc, time::Instant};
use sunrise_client::mesher::Vertex;
use sunrise_sim::store::key::EntityKey;

/// A row's look as a frame draws it: age, yaw and pitch now and at the last tick, attachments.
struct RowRender {
    age: f32,
    rotation: [f32; 2],
    previous_rotation: [f32; 2],
    attachments: mod_api::EntityRenderAttachments,
}

/// `EntityRenderState` for a general row at the frame's `partial` tick, interpolated as `Entity.getYRot(partial)`.
fn render_state(
    id: u32,
    look: &RowRender,
    partial: f32,
    at: DVec3,
    camera: DVec3,
    dimensions: (f64, f64),
) -> mod_api::EntityRenderState {
    let lerp = |from: f32, to: f32| from + partial * (to - from);
    let (width, height) = dimensions;
    mod_api::__private::built::EntityRenderState {
        id,
        partial,
        age: look.age + partial,
        yaw: lerp(look.previous_rotation[0], look.rotation[0]),
        pitch: lerp(look.previous_rotation[1], look.rotation[1]),
        position: at.to_array(),
        size: [width as f32, height as f32],
        eye_height: (height * 0.85) as f32,
        distance_to_camera_sq: (at - camera).length_squared(),
        living: None,
        tnt_fuse: None,
        orb_value: None,
        painting: None,
        item_frame: None,
        attachments: Some(look.attachments.clone()),
        equipment: None,
    }
    .into()
}

pub(in crate::game) struct GeneralDrawFrame {
    renderers: Arc<EntityRendererTable>,
    camera: DVec3,
    alpha: f64,
    view_scale: f64,
    now: Instant,
}

impl crate::game::ClientGame<'_> {
    pub(in crate::game::client_side) fn begin_general_geometry(
        &self,
        camera: DVec3,
        alpha: f64,
    ) -> Option<GeneralDrawFrame> {
        Some(GeneralDrawFrame {
            renderers: super::native_entity_renderers::general_renderers()?,
            camera,
            alpha,
            view_scale: self.view_scale(),
            now: Instant::now(),
        })
    }

    pub(in crate::game::client_side) fn general_run_geometry(
        &self,
        lp: &mut crate::game::ClientTurn,
        frame: &GeneralDrawFrame,
        run: &[EntityKey],
        out: &mut Vec<Vertex>,
    ) {
        for &key in run {
            let Some(id) = self.client.replicas.wire_of_key(key) else {
                continue;
            };
            if self.hides_as_camera(lp, id.get()) {
                continue;
            }
            self.general_entity_geometry(lp, frame, key, id.get(), out);
        }
    }

    /// Submits one shown row, lit at its interpolated eye (`EntityRenderer.getPackedLightCoords`).
    fn general_entity_geometry(
        &self,
        lp: &mut crate::game::ClientTurn,
        frame: &GeneralDrawFrame,
        key: EntityKey,
        id: u32,
        out: &mut Vec<Vertex>,
    ) {
        let Some(remote_row) = self
            .client
            .remote
            .as_ref()
            .and_then(|r| r.general.rows.get(&(id as i32)))
        else {
            return;
        };
        let Some(pose) = self.client.replicas.live_pose(key) else {
            return;
        };
        let view = self.client.replica_store.view();
        let (Some(base), Some(bounds)) = (view.base(key), view.bounds(key)) else {
            return;
        };
        let type_slot = remote_row.type_slot;
        let Some(resolved) = frame.renderers.general(type_slot) else {
            return;
        };
        if !resolved.is_enabled() {
            return;
        }
        let attachments = remote_row.render_attachments.clone();
        let position = DVec3::from_array(base.position().components());
        let previous = DVec3::from_array(pose.old_pos.components());
        let at = previous + (position - previous) * frame.alpha;
        let range =
            entity_culling::default_range(entity_culling::at(bounds.size()), frame.view_scale);
        let offset = at - position;
        if !self.entity_in_view(
            frame.camera,
            position,
            range,
            entity_culling::at(bounds.min_position()) + offset,
            entity_culling::at(bounds.max_position()) + offset,
        ) {
            return;
        }
        let section_block = position.floor().as_ivec3().to_array();
        if lp.common.lv.world.shape.contains_y(section_block[1])
            && !self.client.renderer.0.as_ref().is_some_and(|renderer| {
                renderer.entity_section_visible(
                    section_block,
                    self.client.settings.chunk_fade as f32,
                    frame.now,
                )
            })
        {
            return;
        }
        let block = at.floor().as_ivec3().to_array();
        let catalog = sunrise_gameplay_common::game::general::general_type_catalog();
        let dimensions = catalog.dimensions(type_slot);
        let (_, height) = dimensions;
        let look = RowRender {
            age: pose.tick_count as f32,
            rotation: [base.yaw, base.pitch],
            previous_rotation: [pose.old_yaw, pose.old_pitch],
            attachments,
        };
        let entity = render_state(id, &look, frame.alpha as f32, at, frame.camera, dimensions);
        let eye = (at.y + height * 0.85).floor() as i32;
        let light = lp.common.lv.world.light(block[0], eye, block[2]);
        let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
        let name = catalog.key(type_slot);
        let start = out.len();
        self.mark_entity(start, name);
        self.mark_motion(start, 0);
        self.mod_entity_renderer_geometry(
            lp,
            resolved,
            &entity,
            name,
            at - frame.camera,
            Some(at),
            block,
            packed,
            out,
        );
        #[cfg(any(test, feature = "test-support"))]
        super::native_render_pair_tests::witness_body(id, start, out.len());
    }
}

#[cfg(test)]
mod tests {
    use super::{RowRender, render_state};

    /// A quarter of the way between two ticks, in age, yaw and pitch alike.
    #[test]
    fn a_rows_state_is_interpolated_to_the_frame() {
        let look = RowRender {
            age: 40.0,
            rotation: [90.0, 20.0],
            previous_rotation: [0.0, -20.0],
            attachments: mod_api::EntityRenderAttachments::default(),
        };
        let state = render_state(
            9,
            &look,
            0.25,
            glam::DVec3::new(1.0, 2.0, 3.0),
            glam::DVec3::new(4.0, 6.0, 3.0),
            (0.6, 1.2),
        );
        assert_eq!(state.id, 9);
        assert_eq!(state.age, 40.25);
        assert_eq!((state.yaw, state.pitch), (22.5, -10.0));
        assert_eq!(state.position, [1.0, 2.0, 3.0]);
        assert_eq!(state.size, [0.6, 1.2]);
        assert!((state.eye_height - 1.02).abs() < 1e-6);
        assert_eq!(state.distance_to_camera_sq, 25.0);
        assert!(state.living.is_none() && state.tnt_fuse.is_none() && state.painting.is_none());
    }
}
