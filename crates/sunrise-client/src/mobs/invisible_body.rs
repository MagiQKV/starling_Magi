//! `LivingEntityRenderer.submit` for an invisible body its viewer still sees.
use super::{
    Atlas, FrameDraw, Mob, MobSyncedRef, RenderDataSource, Species, WornLayer, base_transform,
    body_color, render_visible, render_with_frame,
};
use crate::mesher::Vertex;
use sunrise_sim::mobs::OldLiving;
use sunrise_sim::store::base::EntityBase;

/// `Entity.isInvisibleTo` is false for a spectator, and for a teammate of a
/// team that sees friendly invisibles, so the body it cannot show as visible
/// draws `forceTransparent`: `RenderTypes.entityTranslucentCull` at `baseColor`
/// 654311423, `ARGB.multiply`ed with `getModelTint` (`body_color`), and its
/// layers draw as they would for a visible body. Exception: an invisible
/// illusioner (`IllusionerRenderer.isBodyVisible` is always true) draws its
/// four mirror images in the normal opaque render type via [`render_with_frame`].
#[allow(clippy::too_many_arguments)]
pub fn render_seen_invisible(
    m: &Mob,
    base: &EntityBase,
    old: OldLiving,
    synced: MobSyncedRef<'_>,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &dyn RenderDataSource,
    extra: &[WornLayer<'_>],
    frame: &mut FrameDraw<'_>,
    out: &mut Vec<Vertex>,
) {
    // `IllusionerRenderer.isBodyVisible` is true always: an invisible illusioner
    // draws its mirrors in the normal render type, not a translucent body.
    if m.species() == Species::Illusioner {
        render_with_frame(
            m, base, old, synced, alpha, camera, atlas, light, data, extra, frame, out,
        );
        return;
    }
    let tint = (body_color(m, alpha) & 0x00FF_FFFF) | 0x2600_0000;
    render_visible(
        m,
        base,
        old,
        synced,
        alpha,
        Some(camera),
        [base_transform(
            m,
            base,
            old,
            synced,
            data.riding(base.id.get()),
            alpha,
            camera,
            data.render_offset(m, base, alpha),
        )],
        atlas,
        light,
        data,
        extra,
        Some(tint),
        frame,
        out,
        None,
    );
}
