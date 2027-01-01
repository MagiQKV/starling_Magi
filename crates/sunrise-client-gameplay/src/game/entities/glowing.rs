//! Glowing entities (`EntityRenderer.extractRenderState`'s outlineColor): which entities
//! appear glowing, in which team colour, and their silhouettes for the renderer's entity
//! outline (`OutlineBufferSource`).
use super::Vertex;
use sunrise_game_data::scoreboard as sb;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::key::EntityKey;

/// `Entity.getTeamColor`: the team's colour, else white.
pub(in crate::game::client_side) fn team_color(team: Option<&sb::Team>) -> u32 {
    team.and_then(|t| t.color.as_deref())
        .and_then(sb::team_color_rgb)
        .unwrap_or(0xFF_FFFF)
}

impl crate::game::ClientGame<'_> {
    /// The render-only part of `Entity.isCurrentlyGlowing`: shared flag 6 as the server sent it.
    pub(in crate::game) fn tracked_entity_glowing(&self, id: u32) -> bool {
        self.remote_glowing(id).unwrap_or(false)
    }

    /// The outline an entity is drawn with: vanilla's (`Some` team colour when it glows),
    /// then what mods made of it (`native_entity_outline`).
    pub(in crate::game::client_side) fn entity_outline(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
        kind: &str,
        vanilla: Option<u32>,
    ) -> Option<u32> {
        let mut outline = vanilla;
        self.native_entity_outline(lp, id, kind, &mut outline);
        outline.map(|rgb| rgb & 0xFF_FFFF)
    }

    /// The outline of a dropped item or projectile: its `Glowing` flag, in its team's colour.
    pub(in crate::game::client_side) fn thing_outline(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
        kind: &str,
    ) -> Option<u32> {
        let vanilla = self
            .tracked_entity_glowing(id)
            .then(|| team_color(self.client_mob_team(lp, id)));
        self.entity_outline(lp, id, kind, vanilla)
    }

    /// `Minecraft.shouldEntityAppearGlowing` of a mob or another player, with its outline
    /// colour (`getTeamColor`; another player's team goes by name).
    pub(in crate::game::client_side) fn mob_outline(
        &self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
        m: &Mob,
    ) -> Option<u32> {
        let wire = self.client.replicas.wire_of_key(key)?.get();
        let vanilla = self.tracked_entity_glowing(wire).then(|| {
            if &*m.kind.id == "minecraft:player" {
                let names = self.remote_player_names();
                let name = names.into_iter().find(|(id, _)| *id == wire);
                let team = name.and_then(|(_, name)| self.common.score.board.players_team(&name));
                team_color(team)
            } else {
                self.with_client_mob_team(lp, wire, team_color)
            }
        });
        self.entity_outline(lp, wire, &m.kind.id, vanilla)
    }

    /// [`Self::mark_outline`] of `out[start..]`, a glowing entity's draw, leaving out the
    /// entities its renderer or layers nested in it (`BlockEntityDrawContext::entity`, recorded
    /// since `mark`): they take their own outline colour, none, as `LivingEntityRenderer.submit`
    /// submits each model with its own render state's `outlineColor` (`submitModel`), which
    /// `EntityRenderDispatcher.submit` passes on unchanged. Out of line: only a glowing entity
    /// reaches it, and the stock entity draws that call it keep their own code as small as before.
    #[inline(never)]
    pub(in crate::game::client_side) fn mark_entity_outline(
        &self,
        out: &[Vertex],
        start: usize,
        mark: usize,
        rgb: u32,
    ) {
        let end = out.len();
        let at = crate::game::native_block_entity_draw::with_nested_draws_since(mark, |nested| {
            let mut at = start.min(end);
            for &(from, to) in nested {
                let (from, to) = (from.clamp(at, end), to.min(end));
                if from > at {
                    self.mark_outline(&out[at..from], rgb);
                }
                at = at.max(to);
            }
            at
        });
        self.mark_outline(&out[at..], rgb);
    }

    /// Adds one glowing entity's geometry to the outline pass in `rgb`, the textures'
    /// alpha kept (`OutlineBufferSource`'s team-coloured copy of each draw).
    pub(in crate::game::client_side) fn mark_outline(&self, vertices: &[Vertex], rgb: u32) {
        let color = sunrise_client::mobs::render::abgr(rgb);
        self.client.glowing_vertices.borrow_mut().extend(
            vertices
                .iter()
                .filter(|v| {
                    v.layer & 0xffff != sunrise_client_render::gfx::ARMOR_GLINT_ONLY_OVERLAY
                        && v.layer & sunrise_client_render::gfx::ADDITIVE_PASS == 0
                })
                .map(|v| Vertex {
                    color,
                    normal: [0; 4],
                    ..*v
                }),
        );
    }
}
