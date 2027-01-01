use super::Target;
use sunrise_protocol::packets::play::Clientbound as C;

impl crate::game::ServerGame<'_> {
    /// TitleCommand's `connection.send` for each player: a guest is sent the
    /// packet, the acting player queues it on its outbox.
    pub(in crate::game::server_side) fn titles_or_packet(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        players: &[Target],
        packet: C,
    ) {
        assert!(
            self.is_logical_server(),
            "titles_or_packet called on Client role"
        );
        for &t in players {
            match t {
                Target::Player
                    if self.server.players.actor_conn().is_some() || self.server.lan.is_none() =>
                {
                    lp.pl.out.packets.push(packet.clone());
                }
                Target::Player => {}
                Target::Guest(conn) => {
                    if let Some(host) = self.server.lan.as_ref() {
                        host.hub.send_to(conn, &packet);
                    }
                }
                _ => {}
            }
        }
    }
}
