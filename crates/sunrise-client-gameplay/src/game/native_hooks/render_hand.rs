use crate::game::BlockEntityDraw;
use sunrise_client::mesher::Vertex;
use sunrise_gameplay_common::game::Dim;

/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// Before one first-person hand of this window's player is drawn
    /// (`RenderHandEvent`, client): a hand that holds an item or a map, the
    /// empty main hand's arm, and the empty off hand, where vanilla draws
    /// nothing. Adjust `render`'s pose, draw in the hand with `draw`, or
    /// cancel the default geometry; what the mods drew stays. Equip progress
    /// includes the item's swap scale. `draw`'s pose stack starts in the
    /// hands' view space, in blocks, +x right, +y up, -z into the screen,
    /// under the hand sway and before vanilla's per-item transforms; both
    /// hands share it, and `render.hand` says which one is asked. It is lit
    /// with the light at the eyes. Use `draw.render_arm` to submit either
    /// physical arm with the local avatar's skin, without firing `render_arm`. It
    /// joins the hand's own vertices, ahead of vanilla's: the hand's field of
    /// view, the view bob, a shader pack's hand pass and `native_hand_drawn`
    /// see it as they see vanilla's hand. Unlike NeoForge, the pose stack is
    /// `draw`'s own: turning it moves what you draw, `render`'s pose moves
    /// the default geometry, and player render state is not exposed.
    pub(in crate::game) fn native_render_hand(
        &self,
        lp: &crate::game::ClientTurn,
        render: &mut mod_api::HandRender<'_>,
        draw: &mut dyn mod_api::HandDrawContext,
        canceled: &mut bool,
    ) {
        self.fire_render_hand(lp, render, draw, canceled);
    }
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// Asks the mods about one first-person hand (`native_render_hand`) and
    /// says whether they left its default geometry out. They draw in the
    /// hands' view space `to_world`; what they drew is appended to the hand's
    /// vertices `out`, cancelled or not, in a run of its own with no rendered
    /// item id, as the arm's.
    pub(in crate::game) fn render_hand_cancelled(
        &self,
        lp: &crate::game::ClientTurn,
        render: &mut mod_api::HandRender<'_>,
        to_world: glam::Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
        runs: &mut Vec<(u32, i32)>,
    ) -> bool {
        let start = out.len();
        let eye = self.common.eye_position(&lp.common).unwrap_or_default();
        let camera = self.client.native_camera_frame.as_ref().map_or_else(
            || glam::DVec3::from_array(eye),
            |c| glam::DVec3::from(c.position),
        );
        let mut canceled = false;
        self.with_world_view(lp, camera, render.partial, None, |view| {
            let mut draw = BlockEntityDraw::posed_with_view(
                view,
                light,
                eye.map(|c| c.floor() as i32),
                to_world,
                sunrise_client::block_entity_render::diffuse_lights(
                    lp.common.lv.dim() == Dim::Nether,
                ),
                std::mem::take(out),
            )
            .track_normal_pose()
            .in_first_person()
            .with_quad_budget(
                self.entity_quad_capacity(),
                self.entity_batch_reserved_quads(),
            );
            self.native_render_hand(
                lp,
                render,
                &mut crate::game::host::draw::GameBlockEntityDrawContext::new(lp, self, &mut draw),
                &mut canceled,
            );
            *out = draw.into_vertices();
        });
        if out.len() > start {
            runs.push((start as u32, 0));
        }
        canceled
    }
}
