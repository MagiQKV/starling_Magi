//! A player's collision exclusions for mods (#3717): the server keeps them on the player's body, a client on the body it moves, and a mod sets both.
use super::commands::Target;
use mod_api::{CollisionExclusionsError, EntityRef};
use sunrise_gameplay_common::game::native_collision_exclusions::refused;
use sunrise_sim::lan::PlayerBodies;

impl crate::game::ServerGame<'_> {
    /// For a server mod: the body's collision exclusions, in place of the last ones; refused (the set stays) for a stale handle, a non-player or refused boxes.
    pub(in crate::game) fn entity_set_collision_exclusions(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        boxes: &[[f64; 6]],
    ) -> Result<(), CollisionExclusionsError> {
        let conn = match self
            .native_entity_target(lp, entity)
            .ok_or(CollisionExclusionsError::Stale)?
        {
            Target::Guest(conn) => conn,
            Target::Player => self
                .server
                .players
                .actor_conn()
                .ok_or(CollisionExclusionsError::Stale)?,
            _ => return Err(CollisionExclusionsError::NotAPlayer),
        };
        let key = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .ok_or(CollisionExclusionsError::Stale)?
            .player;
        // During the guest's own turn its body is the game's player, and the record lends it.
        let mut players = crate::game::server_side::players::ServerPlayers::new(
            &mut self.server.players,
            &mut lp.common.pl,
            &mut lp.pl,
        );
        let mut parts = players
            .body_parts(key)
            .ok_or(CollisionExclusionsError::Stale)?;
        parts
            .body
            .collision_exclusions_mut()
            .set(boxes)
            .map_err(refused)
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
