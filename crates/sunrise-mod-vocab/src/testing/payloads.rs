//! The payload sends fake: token validation and recorded server-to-player sends.
use super::FakeHost;
use crate::prelude::{PayloadTokensHost, PayloadsBackendMut, PayloadsServerHost};
use crate::{
    PayloadAccepted, PayloadBundle, PayloadBytes, PayloadId, PayloadSendError, PayloadToken,
    PlayerRef,
};

// no wire: in-process testing harness state, not a mod boundary payload.
/// One queued server-to-player payload entry (player, channel id and exact body bytes), rolled back on abort.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct FakePayload {
    /// The player the bytes were queued to.
    pub player: PlayerRef,
    /// The registered channel they were queued on.
    pub id: PayloadId,
    /// The body, before any framing.
    pub bytes: Vec<u8>,
}

impl FakeHost {
    /// Append `entries` for `player`; returns `false` without recording if `player` is no longer online.
    fn record_payload_entries(
        &mut self,
        player: PlayerRef,
        entries: &[(&PayloadId, &[u8])],
    ) -> bool {
        if self.players.resolve(player).is_none() {
            return false;
        }
        self.payloads
            .extend(entries.iter().map(|&(id, bytes)| FakePayload {
                player,
                id: id.clone(),
                bytes: bytes.to_vec(),
            }));
        true
    }
}

impl PayloadTokensHost for FakeHost {
    /// Checks `token` against the installed load; absent payloads answer `StaleToken`.
    fn check_payload_token(&self, token: &PayloadToken) -> Result<(), PayloadSendError> {
        crate::parts::check_payload_token(token)
    }
}

impl PayloadsBackendMut for FakeHost {
    /// Records the payload and answers `Queued`, or `StaleEpoch` without recording if the player handle is stale.
    fn player_send_payload(
        &mut self,
        player: PlayerRef,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        if self.players.resolve(player).is_none() {
            return Err(PayloadSendError::StaleEpoch);
        }
        self.payloads.push(FakePayload {
            player,
            id: id.clone(),
            bytes: bytes.0,
        });
        Ok(PayloadAccepted::Queued)
    }
    fn player_send_bundled_payloads(
        &mut self,
        player: PlayerRef,
        bundle: &PayloadBundle,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        let entries = crate::parts::validate_payload_bundle(bundle)?;
        if !self.record_payload_entries(player, &entries) {
            return Err(PayloadSendError::StaleEpoch);
        }
        Ok(PayloadAccepted::Queued)
    }
}

impl PayloadsServerHost for FakeHost {
    /// The one-player write per player, skipping and not counting a refusal.
    fn players_send_payload(
        &mut self,
        players: &[PlayerRef],
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> u32 {
        players
            .iter()
            .filter(|player| {
                self.player_send_payload(**player, id, bytes.clone())
                    .is_ok()
            })
            .count() as u32
    }
    /// Validated once, then the one-player write per player, skipping and not counting a refusal.
    fn send_bundled_payloads(
        &mut self,
        players: &[PlayerRef],
        bundle: &PayloadBundle,
    ) -> Result<u32, PayloadSendError> {
        let entries = crate::parts::validate_payload_bundle(bundle)?;
        Ok(players
            .iter()
            .filter(|player| self.record_payload_entries(**player, &entries))
            .count() as u32)
    }
}

#[cfg(test)]
mod tests {
    use crate::prelude::PayloadTokensHost;
    use crate::{PayloadDirection, PayloadId, PayloadProtocol, PayloadToken};

    #[test]
    fn a_token_is_stale_when_this_load_has_no_payloads_installed() {
        struct Restore(Option<&'static crate::parts::Installed>);
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::parts::TEST_PARTS.set(self.0);
            }
        }
        let _restore = Restore(crate::parts::TEST_PARTS.replace(None));
        let token = PayloadToken::new(
            PayloadId("test:down".into()),
            0,
            1,
            PayloadProtocol::Play,
            PayloadDirection::ToClient,
            0,
        );
        assert_eq!(
            super::FakeHost::new().check_payload_token(&token),
            Err(crate::PayloadSendError::StaleToken(token.id.clone()))
        );
    }
}
