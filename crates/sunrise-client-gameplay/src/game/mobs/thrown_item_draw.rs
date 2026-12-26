//! `ThrownItemRenderer`: a thrown potion, experience bottle or content mod's thrown type drawn as
//! its item, facing the camera; or, for a thrown type a mod registered a renderer for
//! (`register_entity_renderers`), drawn by that renderer instead.
use crate::game::ClientGame;
use sunrise_assets::item_model::DisplayContext;
use sunrise_client::mesher::Vertex;
use sunrise_sim::projectiles::{Projectile, ProjectileKind};

impl ClientGame<'_> {
    /// Draws the thrown item projectile `a` at `at` (the frame's position; `c` the same relative
    /// to the camera), lit by `packed` as the entity pass packs it: true when it was one and is
    /// drawn.
    pub(in crate::game) fn thrown_item_geometry(
        &self,
        a: &Projectile,
        alpha: f64,
        at: [f64; 3],
        camera: glam::DVec3,
        c: glam::Vec3,
        packed: u32,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let resolved = match &a.kind {
            ProjectileKind::Thrown(t) => super::native_entity_renderers::thrown_renderer(t),
            _ => None,
        };
        let entity_type = a.kind.id();
        if resolved.is_some()
            || super::native_render_state_modifiers::has_render_state_modifiers(entity_type)
        {
            let partial = alpha as f32;
            let [width, height, eye_height] = a
                .size_answer
                .filter(|s| s.vanilla == a.kind.dimensions())
                .and_then(|s| s.size)
                .unwrap_or_else(|| a.kind.dimensions());
            let pos = glam::DVec3::from_array(at);
            let mut entity = super::native_render_state_modifiers::basic_entity_render_state(
                a.core.id,
                partial,
                a.age as f32 + partial,
                a.previous_yaw + partial * (a.yaw - a.previous_yaw),
                a.previous_pitch + partial * (a.pitch - a.previous_pitch),
                at,
                [width, height],
                eye_height,
                camera,
            );
            self.apply_render_state_modifiers(
                entity_type,
                None,
                (a.core.id != 0).then_some(a.core.id),
                &mut entity,
            );
            if let Some(resolved) = resolved {
                let block = at.map(|x| x.floor() as i32);
                if self.mod_entity_renderer_geometry_prepared(
                    &resolved,
                    &entity,
                    entity_type,
                    pos - camera,
                    Some(pos),
                    camera,
                    None,
                    block,
                    packed,
                    out,
                ) {
                    return true;
                }
            }
        }
        let Some(stack) = a.drawn_item() else {
            return false;
        };
        let mut owner = super::item_draw::owner_at(at, 0.0, a.kind.id());
        owner.entity_id = Some(a.core.id);
        let state = self.resolve_item(&stack, DisplayContext::Ground, Some(&owner), 0);
        let pose =
            glam::Mat4::from_translation(c) * glam::Mat4::from_quat(self.camera_orientation());
        self.submit_item_world(&state, pose, packed, out);
        true
    }
}
