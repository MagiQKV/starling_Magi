//! Far terrain for a server's Sunrise clients (`sunrise_client::lod_net`): a
//! `sunrise:lod` request is checked against the player's limits and position,
//! then sampled from the level the player is in on the far terrain thread.
//! The replies come back here and leave with the tick's other packets. A
//! refused request is answered at once, so the client knows to ask again.
use super::Dim;
use std::sync::atomic::Ordering;
use sunrise_protocol::{
    packets::{configuration::CustomPayload, play},
    text::translatable,
};
use sunrise_sim::{
    lan::conn::PlayerSender,
    lod_net::{CHANNEL, Delivery, Job, Verdict},
};

/// Bytes a player's connection may have waiting before far terrain holds its
/// replies back: a client that reads slowly gets the game's packets first.
const BACKLOG: usize = 1 << 20;

fn send(sender: &PlayerSender, data: Vec<u8>) {
    let packet = play::Clientbound::CustomPayload(CustomPayload {
        channel: CHANNEL.into(),
        data,
    });
    match packet.try_encode() {
        Ok(body) => sender.send(body),
        Err(error) => eprintln!("[lan] far terrain send refused: {error}"),
    }
}

impl crate::game::ServerGame<'_> {
    /// A `sunrise:lod` payload from `conn`.
    pub(in crate::game::server_side) fn guest_far_terrain(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
        data: &[u8],
    ) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let Some(far) = host.far.as_mut() else {
            return;
        };
        // Only the clients that heard the offer (lan::conn) may ask.
        let Some(guest) = host.hub.guest(conn).filter(|g| g.brand == "sunrise") else {
            return;
        };
        // Players who left are forgotten once they could matter.
        if far.players() > host.hub.online_count() + 8 {
            let guests = &host.hub.guests;
            far.retain(|c| guests.iter().any(|g| g.conn == c));
        }
        let level = guest.dimension.clone();
        // On its way between levels: it asks again once it is there.
        let records = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let Some(read) = host.hub.guest_read(conn, &records) else {
            return;
        };
        let position = read.body.body.position();
        let source = Dim::try_from_id(&level).and_then(|dim| self.lod_source_in(lp, dim));
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let Some(far) = host.far.as_mut() else {
            return;
        };
        let Some(guest) = host.hub.guest(conn) else {
            return;
        };
        let now = std::time::Instant::now();
        match far.request(conn, data, position, source.is_some(), now) {
            Verdict::Serve(request) => far.push(Job {
                conn,
                level,
                source: source.expect("served when open"),
                request,
            }),
            Verdict::Refuse(reply) => send(&guest.sender, reply),
            Verdict::Ignore => {}
            Verdict::Kick => host.hub.kick(
                conn,
                translatable("multiplayer.disconnect.invalid_packet", &[]),
            ),
        }
    }

    /// The tiles the far terrain thread finished go to their players, once
    /// their connections have room.
    pub(in crate::game) fn flush_far_terrain(&mut self) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let Some(far) = host.far.as_mut() else {
            return;
        };
        let guests = &host.hub.guests;
        far.deliver(|conn, data| match guests.iter().find(|g| g.conn == conn) {
            None => Delivery::Gone,
            Some(g) if g.sender.pending.load(Ordering::Relaxed) > BACKLOG => Delivery::Busy,
            Some(g) => {
                send(&g.sender, std::mem::take(data));
                Delivery::Sent
            }
        });
    }
}
