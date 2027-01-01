//! `ThrownItemRenderer`: a thrown potion, experience bottle or content mod's thrown type drawn as
//! its item, facing the camera; or, for a thrown type a mod registered a renderer for
//! (`register_entity_renderers`), drawn by that renderer instead.
use crate::game::ClientGame;
use sunrise_assets::item_model::DisplayContext;
use sunrise_client::mesher::Vertex;
use sunrise_sim::projectiles::{Projectile, ProjectileKind};
use sunrise_sim::store::key::EntityKey;

impl ClientGame<'_> {
    /// Draws thrown item `a` (`key`) at `at` (`c` camera-relative), lit by `packed`; true when drawn.
    pub(in crate::game) fn thrown_item_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
        a: &Projectile,
        alpha: f64,
        at: [f64; 3],
        camera: glam::DVec3,
        c: glam::Vec3,
        packed: u32,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let store = self.client.replica_store.view();
        let (Some(base), Some(live), Some(wire)) = (
            store.base(key),
            self.client.replicas.live_pose(key),
            self.client.replicas.wire_of_key(key),
        ) else {
            return false;
        };
        let id = wire.get();
        let resolved = match &a.kind {
            ProjectileKind::Thrown(t) => super::native_entity_renderers::thrown_renderer(t),
            _ => None,
        };
        let entity_type = a.kind.id();
        if resolved.is_some()
            || super::native_render_state_modifiers::has_render_state_modifiers(entity_type)
        {
            let partial = alpha as f32;
            let [width, height, eye_height] = live
                .size_answer
                .filter(|s| s.vanilla == a.kind.dimensions())
                .and_then(|s| s.size)
                .unwrap_or_else(|| a.kind.dimensions());
            let pos = glam::DVec3::from_array(at);
            let mut entity = super::native_render_state_modifiers::basic_entity_render_state(
                id,
                partial,
                a.age as f32 + partial,
                live.old_yaw + partial * (base.yaw - live.old_yaw),
                live.old_pitch + partial * (base.pitch - live.old_pitch),
                at,
                [width, height],
                eye_height,
                camera,
            );
            self.apply_render_state_modifiers(lp, entity_type, None, Some(id), &mut entity);
            if let Some(resolved) = resolved {
                let block = at.map(|x| x.floor() as i32);
                if self.mod_entity_renderer_geometry_prepared(
                    lp,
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
        owner.entity_id = Some(id);
        let state = self.resolve_item(lp, &stack, DisplayContext::Ground, Some(&owner), 0);
        let pose =
            glam::Mat4::from_translation(c) * glam::Mat4::from_quat(self.camera_orientation(lp));
        self.submit_item_world(lp, &state, pose, packed, out);
        true
    }
}
