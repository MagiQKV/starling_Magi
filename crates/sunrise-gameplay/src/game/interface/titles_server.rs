use crate::game::ServerGame;
use sunrise_game_data::text::Text;

impl ServerGame<'_> {
    /// `ServerPlayer.sendOverlayMessage`: queue an action-bar `SystemChat` packet.
    pub(in crate::game) fn server_send_overlay_message(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        message: Text,
    ) {
        assert!(
            self.is_logical_server(),
            "server_send_overlay_message called on Client role"
        );
        lp.pl
            .out
            .packets
            .push(sunrise_protocol::packets::play::Clientbound::SystemChat(
                sunrise_protocol::packets::play::SystemChat {
                    content: sunrise_sim::lan::data::component_nbt(&message.component()),
                    overlay: true,
                },
            ));
    }
}
