//! Hub inputs the game binds at host start.
use super::*;

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn bind_payload_epoch(&self, hub: &mut Hub) {
        hub.payload_player_epoch = self.common.native_lifecycle.epoch();
    }
}
