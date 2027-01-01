use super::Dim;
use crate::game::server_side::players::{AttachmentRegistration, Players, RetainedAttachments};
use mod_api::AttachmentHolder;
use sunrise_mod_runtime::attachments::ResidentAttachments;

/// A write addressed a claim that is neither its header's current one nor a live retained one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct StaleClaim;

impl Players {
    /// The map `claim` addresses: its header's while the claim is current, else a live retained original's.
    #[allow(dead_code)]
    pub(in crate::game) fn claimed_attachments<'a>(
        &'a mut self,
        claim: AttachmentRegistration,
        retained: impl IntoIterator<Item = &'a mut RetainedAttachments>,
    ) -> Result<&'a mut ResidentAttachments, StaleClaim> {
        if self
            .header(claim.key)
            .is_some_and(|header| header.registration == Some(claim))
        {
            let header = self.header_mut(claim.key).ok_or(StaleClaim)?;
            return Ok(&mut header.attachments);
        }
        retained
            .into_iter()
            .find(|kept| kept.claim == claim)
            .map(|kept| &mut kept.map)
            .ok_or(StaleClaim)
    }
}

impl crate::game::ServerGame<'_> {
    /// Publish a placed player's saved map, or bind before its first store.
    /// Scope changes always replace the registration, even for an emptied map.
    pub fn bind_player_attachments(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        first_store: bool,
    ) {
        if !self.native_authoritative() {
            return;
        }
        let Some(guest) = self.server.lan.as_ref().and_then(|host| {
            host.hub
                .guests
                .connection_index(conn)
                .map(|i| &host.hub.guests[i])
        }) else {
            return;
        };
        if !guest.placed || !guest.participates_online() {
            return;
        }
        let Some(dim) = Dim::try_from_id(&guest.dimension) else {
            return;
        };
        let key = guest.player;
        let Some(player) = self.server_player_ref(lp, key) else {
            return;
        };
        let holder = AttachmentHolder::Player(player);
        let Some(unclaimed) = self
            .server
            .players
            .header(key)
            .map(|header| header.registration.is_none())
        else {
            return;
        };
        if unclaimed {
            let Some((_, body)) = self.record_of_conn(conn) else {
                return;
            };
            self.server.players.claim_attachments(key, body);
        }
        let Some(header) = self.server.players.header_mut(key) else {
            return;
        };
        let map = &mut header.attachments;
        if first_store && map.has_index_binding() {
            return;
        }
        if first_store || map.has_index_entries() || map.has_index_binding() {
            map.bind_index(
                self.common.attachment_indexes.entry(dim).or_default(),
                holder,
            );
        }
    }
}
