//! Registered raw payload sends; compatibility and pressure are connection-owned.
#![allow(unused_variables)]
use crate::*;

/// Player-targeted sends, exposed naturally through [`PlayerRef::send_payload`].
// hidden: a handle's backend, reached through `BackendMut`; mods call the handle, never this trait
#[doc(hidden)]
#[sunrise_mod_api_macros::host_area]
pub trait PayloadsBackendMut {
    /// Side: server.
    /// Queue exact application bytes for this live player's connection. The channel
    /// must be declared locally and negotiated for the current phase and direction.
    /// Publication waits for root commit; abort publishes nothing. Queued is not a
    /// delivery acknowledgement. No generic registered-body or per-tick count cap applies.
    fn player_send_payload(
        &mut self,
        player: PlayerRef,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError>;
    /// Side: server.
    /// Queue `bundle` as one vanilla play bundle (`ClientboundBundlePacket`) for this live
    /// player's connection. Vanilla delivers the entries in order inside one bundle.
    ///
    /// Each entry receives the same checks as [`PlayerRef::send_payload`] (token, declaration,
    /// negotiation, direction, raw-channel size and whole-packet framing). Empty bundles are
    /// allowed and sent as an empty vanilla bundle. Bundles with more than
    /// [`PAYLOAD_BUNDLE_LIMIT`] entries return [`PayloadSendError::BundleTooLarge`]; sends
    /// outside play return [`PayloadSendError::WrongProtocol`]; `Droppable` channels return
    /// [`PayloadSendError::DroppableInBundle`]. A bundle is never sent in part. Publication
    /// waits for root commit; abort publishes nothing.
    fn player_send_bundled_payloads(
        &mut self,
        player: PlayerRef,
        bundle: &PayloadBundle,
    ) -> Result<PayloadAccepted, PayloadSendError>;
}

/// The group sends, methods of the server host: no one player is their receiver.
#[sunrise_mod_api_macros::host_area]
pub trait PayloadsServerHost {
    /// Side: server.
    /// Queue the same application bytes on each of `players`' connections: one crossing and one
    /// buffer for the whole group, where `player_send_payload` repeats both per player. Each
    /// send follows `player_send_payload`'s rules; a player whose send is refused (offline or
    /// stale, no channel, wrong phase, backpressure, framing) is skipped and not counted. Returns
    /// how many sends were accepted, which is 0 for an empty list; a player listed twice is sent
    /// to twice. Publication waits for root commit; abort publishes nothing.
    fn players_send_payload(
        &mut self,
        players: &[PlayerRef],
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> u32;
    /// Side: server.
    /// Queue `bundle` as one vanilla play bundle (`ClientboundBundlePacket`) on each of
    /// `players`' connections, following [`PlayerRef::send_bundled_payloads`]'s per-connection
    /// rules. Validates [`PAYLOAD_BUNDLE_LIMIT`], `Droppable` channel refusal, and all typed
    /// tokens once at the engine boundary before queuing to any player: a refusal returns `Err`
    /// without sending to anyone. Each player whose send fails any per-entry or per-connection
    /// check is skipped for the whole bundle and not counted. Returns how many players accepted
    /// the bundle, which is `Ok(0)` for an empty list after validation succeeds; a player listed
    /// twice is sent to twice. Publication waits for root commit; abort publishes nothing.
    fn send_bundled_payloads(
        &mut self,
        players: &[PlayerRef],
        bundle: &PayloadBundle,
    ) -> Result<u32, PayloadSendError>;
}

/// Client connection sends, available during configuration as well as play.
#[sunrise_mod_api_macros::host_area]
pub trait PayloadsClientHost {
    /// Side: client.
    /// Queue exact application bytes to the connected server, using the frozen
    /// declaration for its current protocol. Optional absent channels return
    /// UnsupportedPeer. Frame refusal and Backpressure write no application bytes.
    /// The root transaction owns publication and cancellation.
    fn send_payload_to_server(
        &mut self,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError>;
    /// Side: client.
    /// Whether the connected server has channel `id` for the connection's current phase
    /// (NeoForge's `ICommonPacketListener.hasChannel`): the test `send_payload_to_server`
    /// makes before it queues anything, so true means that send won't return
    /// `UnsupportedPeer` (it may still refuse the bytes, for their size or under backpressure).
    /// False with no connection, for a channel declared for the other phase or direction, and
    /// for an optional channel the server did not negotiate.
    fn has_channel(&self, id: &PayloadId) -> bool;
    /// Side: client.
    /// Whether the connected server completed Sunrise's `sunrise:payloads` negotiation
    /// (`ConnectionType::Sunrise`) or did not (`ConnectionType::Other`), mirroring NeoForge's
    /// `ICommonPacketListener.getConnectionType()`.
    ///
    /// `Sunrise` is returned only when Sunrise's negotiation ran and matched — never from the
    /// server's brand string alone. Returns `None` with no connection or before the first
    /// negotiation finishes. Kept across reconfiguration until a new negotiation completes,
    /// and kept for disconnect callbacks (`client_player_logging_out`).
    fn server_connection_type(&self) -> Option<ConnectionType>;
}
