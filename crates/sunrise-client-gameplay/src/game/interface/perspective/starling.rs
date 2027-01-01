//! Starling's part of perspective.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

/// The id of a player drawn outside any world: ids are above 0, and the game hands them out from 1
/// up, so no entity has this one. Checked as the game builds: the title screen draws it at once.
const NOBODY: mod_api::EntityId = match mod_api::EntityId::from_wire(i32::MAX) {
    Some(id) => id,
    None => panic!("not an entity id"),
};

/// The entity `mob_preview` draws its model as: the player's own replica, or one made for the
/// title screen's player, which has no world to be in.
pub(in crate::game::client_side) struct PreviewBody<'a> {
    pub wire: u32,
    pub pose: OwnedPose,
    pub base: EntityBase,
    pub synced: MobSyncedRef<'a>,
    pub yaw: f32,
}

impl<'a> PreviewBody<'a> {
    /// The body of a player drawn outside any world (the title screen's, the wardrobe's): `m`
    /// standing at the origin, with `synced` made for it (`MobSyncedWork::for_mob`).
    pub(in crate::game::client_side) fn standing(m: &Mob, synced: MobSyncedRef<'a>) -> Self {
        let kind = m.kind.type_key;
        let base = EntityBase::new(
            NOBODY,
            kind,
            [0; 4],
            Vec3::ZERO,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        let pose = OwnedPose {
            pos: Vec3::ZERO,
            old_pos: Vec3::ZERO,
            yaw: 0.0,
            old_yaw: 0.0,
            pitch: 0.0,
            old_pitch: 0.0,
            head_yaw: 0.0,
            old_head_yaw: 0.0,
            eye_height: 1.62,
            kind,
        };
        Self {
            wire: NOBODY.get(),
            pose,
            base,
            synced,
            yaw: 0.0,
        }
    }
}

impl crate::game::ClientGame<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn player_preview(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        rect: [f32; 4],
        size: f32,
        offset_y: f32,
        cursor: (f32, f32),
        spin: f32,
    ) {
        let Some(m) = self.client.player_model.as_ref() else {
            return;
        };
        let (Some((wire, pose, base)), Some(synced), Some(old)) = (
            self.own_model_pose(m),
            self.own_model_synced(),
            self.client.player_model_old,
        ) else {
            return;
        };
        let body = PreviewBody {
            wire,
            pose,
            base,
            synced,
            yaw: old.yaw,
        };
        // In the world `mob_preview` draws from the game's own tables.
        self.mob_preview(lp, m, body, None, batch, rect, size, offset_y, cursor, spin);
    }
    /// `player_ears_geometry` with the data source the model's animations come from: the title
    /// screen's player has its own (`mob_preview`), before the world's mob data.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn player_ears_geometry_from(
        &self,
        m: &Mob,
        base: &EntityBase,
        old: OldLiving,
        synced: MobSyncedRef<'_>,
        name: &str,
        camera: glam::DVec3,
        partial: f32,
        (data, light): (&dyn sunrise_client::mobs::render::RenderDataSource, u32),
        out: &mut Vec<sunrise_client_render::render_geometry::Vertex>,
    ) {
        if name != "deadmau5" {
            return;
        }
        let sprites = &self.client.gui.atlas.sprites;
        // The body's own fallback: a skin with no sprite draws the default.
        // The default texture from the same tables as the model (the title's own before the
        // world's), as `player_ears_geometry` takes it from the world's.
        let Some(rect) = m.skin.as_deref().and_then(|s| sprites.get(s)).or_else(|| {
            data.mob_tables()
                .models
                .texture(&m.kind.id)
                .and_then(|t| sprites.get(t))
        }) else {
            return;
        };
        sunrise_client::mobs::render::ears(
            m,
            base,
            old,
            synced,
            partial,
            sunrise_client::mobs::render::base_transform(
                m,
                base,
                old,
                synced,
                self.mob_riding(base.id.get()),
                partial,
                camera,
                self.mob_render_offset(m, base, partial),
            ),
            [rect.u0, rect.v0, rect.u1, rect.v1],
            light,
            data,
            out,
        );
    }
}
