//! Frozen raw-payload declarations and per-connection dispatch tables.
//! Application packets retain their declared vanilla custom-payload channel.
pub mod connection;
pub mod droppable;
mod encode;
mod engine;
pub mod queued_writer;
pub use engine::{is_engine, negotiated};
#[cfg(test)]
mod droppable_wire_tests;
#[cfg(test)]
mod engine_tests;
pub use encode::{encode, encoded_len};
mod incoming;
pub use incoming::{Body, Classified, Failure, Incoming};
mod endpoint;
pub use endpoint::{
    Admission, ConfigurationTask, Endpoint, HostedAdmission, HostedEndpoint, HostedOutput,
    HostedPreparedSend, Output, Prepared, PreparedSend, ValidatedBundle,
};
mod pairing;
pub use pairing::PairingPayload;
mod executor;
pub mod ingress;
#[cfg(any(test, feature = "test-payload-probe"))]
pub mod staging_probe;
#[cfg(test)]
mod typed_schema_tests;
pub use executor::{
    dispatch_bundle, dispatch_client, dispatch_pending_client, dispatch_pending_server,
    dispatch_server, mod_of,
};
mod main_queue;
pub use main_queue::{ClientEvent, ClientQueue, HostedEvent, ServerQueue};
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
pub(crate) mod vanilla_peer_support;
/// Physical server ingress identity, moved unchanged from I/O through Hub to main.
/// Boxed only on mod-bearing paths so ordinary event unions do not grow.
pub struct Delivery {
    /// Exact physical play connection for inbox ordering, never a UUID rebind.
    /// Configuration has no admitted guest and uses None.
    pub conn: Option<u32>,
    pub endpoint: Endpoint,
    pub incoming: Incoming,
}
mod transport;
use crate::fast_hash::FxHashMap;
use mod_api::__private::game::{PayloadReceiver, Payloads, installed_payloads};
use mod_api::{PayloadDirection, PayloadId, PayloadProtocol, PayloadSendError};
use std::sync::{Arc, OnceLock};
use sunrise_protocol::{
    packets::custom_payload::{PayloadCodecs, PayloadFlow, PayloadProtocol as CodecProtocol},
    payload_negotiation::{self as negotiation, Flow, Manifest, Phase, RegistrationPhase},
};
#[cfg(test)]
pub(crate) const TEST_RECORD_OVERHEAD: usize = connection::record_overhead(&[]);
pub use transport::{PlayTransition, Transport};

/// Logical receiving side, never inferred from application bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Client,
    Server,
}
impl Side {
    pub fn incoming(self) -> PayloadDirection {
        match self {
            Self::Client => PayloadDirection::ToClient,
            Self::Server => PayloadDirection::ToServer,
        }
    }
    fn outgoing(self) -> Flow {
        match self {
            Self::Client => Flow::ToServer,
            Self::Server => Flow::ToClient,
        }
    }
}

/// One installation's immutable declaration snapshot, shared by its connections.
pub struct Local {
    pub manifest: Manifest,
    pub codecs: PayloadCodecs,
    registry: Option<Arc<Payloads>>,
    declarations: [FxHashMap<String, Flow>; 2], // LOOKUP
    /// Raw play channels (server side only), frozen at capture: each id's
    /// receiving mods in load order, empty for a send-only declaration.
    raw: FxHashMap<String, Vec<PayloadReceiver>>, // LOOKUP
    // Shared by a server installation's connections: abandoned epochs must not
    // accumulate uncharged tables while the main executor is stalled.
    /// The `Droppable` channels, with their drop counters; empty when no mod declared one.
    droppable: FxHashMap<String, Arc<mod_api::__private::game::DropCounters>>, // LOOKUP
    budgets: droppable::Budgets,
    /// Server side: each bound player's connection, for a group send from a network thread.
    roster:
        std::sync::RwLock<FxHashMap<mod_api::PlayerRef, std::sync::Weak<connection::Connection>>>, // LOOKUP
    snapshot_budget: Option<(
        sunrise_mod_runtime::byte_channel::Sender<()>,
        sunrise_mod_runtime::byte_channel::Receiver<()>,
    )>,
}
impl Local {
    /// Capture only enabled declarations, then the engine's own (`engine`), which every
    /// installation offers. Client setup refuses missing client callbacks; dedicated servers
    /// do not require callbacks that they cannot receive.
    pub fn capture(side: Side) -> Result<Arc<Self>, String> {
        let registry = installed_payloads();
        if side == Side::Client
            && let Some(registry) = &registry
        {
            registry
                .validate_client_handlers()
                .map_err(|errors| errors.join("; "))?;
        }
        let mut manifest = Manifest::builder();
        // ORDER-FREE: registry method, not the LOOKUP field
        for declaration in registry.iter().flat_map(|registry| registry.declarations()) {
            if sunrise_protocol::packets::custom_payload::is_reserved_channel(&declaration.id.0) {
                return Err(format!(
                    "payload {} is reserved for an engine service or transport control",
                    declaration.id.0
                ));
            }
            let phase = match declaration.protocol {
                PayloadProtocol::Configuration => RegistrationPhase::Configuration,
                PayloadProtocol::Play => RegistrationPhase::Play,
                PayloadProtocol::Common => RegistrationPhase::Common,
            };
            let flow = match declaration.direction {
                PayloadDirection::ToClient => Flow::ToClient,
                PayloadDirection::ToServer => Flow::ToServer,
                PayloadDirection::Bidirectional => Flow::Bidirectional,
            };
            manifest
                .register(
                    phase,
                    &declaration.id.0,
                    flow,
                    &declaration.version,
                    declaration.optional,
                )
                .map_err(|error| error.to_string())?;
        }
        engine::register(&mut manifest).map_err(|error| error.to_string())?;
        let manifest = manifest.finish().map_err(|error| error.to_string())?;
        // LOOKUP: raw channels are a server's plugin-channel policy; a client sends none.
        let raw: FxHashMap<_, _> = match (side, &registry) {
            (Side::Server, Some(registry)) => registry
                .raw_channels()
                .map(|id| (id.to_owned(), registry.raw_receivers(id)))
                .collect(),
            _ => FxHashMap::default(),
        };
        let mut local = Self::new(manifest, registry);
        local.raw = raw;
        local.droppable = local
            .registry
            .iter()
            .flat_map(|registry| registry.declarations())
            .filter(|d| d.delivery == mod_api::PayloadDelivery::Droppable)
            .filter_map(|d| {
                let counters = local.registry.as_ref()?.drop_counters(&d.id.0)?;
                Some((d.id.0.clone(), counters.clone()))
            })
            .collect();
        local.budgets = droppable::Budgets::from_env();
        Ok(Arc::new(local))
    }
    pub fn empty() -> Arc<Self> {
        static EMPTY: OnceLock<Arc<Local>> = OnceLock::new();
        EMPTY
            .get_or_init(|| Arc::new(Self::new(Manifest::default(), None)))
            .clone()
    }
    pub(crate) fn new(manifest: Manifest, registry: Option<Arc<Payloads>>) -> Self {
        // The metadata channel must also be accepted by an otherwise unmodded endpoint:
        // an optional peer's offer can exceed the unknown serverbound discard limit.
        let mut channels = vec![
            (
                negotiation::CHANNEL.to_owned(),
                CodecProtocol::Configuration,
                PayloadFlow::ToClient,
            ),
            (
                negotiation::CHANNEL.to_owned(),
                CodecProtocol::Configuration,
                PayloadFlow::ToServer,
            ),
        ];
        let mut declarations = [FxHashMap::default(), FxHashMap::default()]; // LOOKUP
        for entry in manifest.entries() {
            let protocol = match entry.phase() {
                Phase::Configuration => CodecProtocol::Configuration,
                Phase::Play => CodecProtocol::Play,
            };
            declarations[index(entry.phase())].insert(entry.id().to_owned(), entry.flow());
            for flow in [PayloadFlow::ToClient, PayloadFlow::ToServer] {
                if entry.flow() == Flow::Bidirectional
                    || matches!(
                        (entry.flow(), flow),
                        (Flow::ToClient, PayloadFlow::ToClient)
                            | (Flow::ToServer, PayloadFlow::ToServer)
                    )
                {
                    channels.push((entry.id().to_owned(), protocol, flow));
                }
            }
        }
        let snapshot_budget = (!manifest.entries().is_empty()).then(|| {
            sunrise_mod_runtime::byte_channel::channel(512 << 20).expect("positive snapshot budget")
        });
        Self {
            snapshot_budget,
            manifest,
            codecs: PayloadCodecs::from_channels(channels),
            registry,
            declarations,
            raw: FxHashMap::default(),
            droppable: FxHashMap::default(),
            budgets: droppable::Budgets {
                clientbound: droppable::CLIENTBOUND_BUDGET,
                serverbound: droppable::SERVERBOUND_BUDGET,
            },
            roster: Default::default(),
        }
    }
    /// Whether a connection needs per-connection state: a negotiated declaration,
    /// or a raw channel, which a vanilla peer also uses.
    pub fn has_declarations(&self) -> bool {
        !self.manifest.entries().is_empty() || !self.raw.is_empty()
    }
    /// Whether a mod declared a negotiated payload, beside the engine's own declarations.
    /// Only then does a client open negotiation itself: otherwise it answers the server's
    /// query, so a vanilla server is sent nothing it was not sent before.
    pub fn has_mod_declarations(&self) -> bool {
        self.manifest
            .entries()
            .iter()
            .any(|entry| !engine::is_engine(entry.phase(), entry.id()))
    }
    /// The drop counters of `id` when it is a `Droppable` channel.
    pub fn droppable(&self, id: &str) -> Option<&Arc<mod_api::__private::game::DropCounters>> {
        self.droppable.get(id)
    }
    /// Whether any `Droppable` channel is declared: only then do connections own a queue.
    pub fn has_droppable(&self) -> bool {
        !self.droppable.is_empty()
    }
    /// Group send of a `Droppable` channel from any thread, to the players a mod snapshot names:
    /// each queued on its connection's own queue, so a network handler fans a frame out without
    /// waiting for the main tick. A player who left, is not in play or whose peer lacks the
    /// channel is skipped. Server side only; the caller checked the side.
    pub fn send_to(
        &self,
        players: &[mod_api::PlayerRef],
        id: &PayloadId,
        bytes: mod_api::PayloadBytes,
    ) -> Result<u32, PayloadSendError> {
        let Some(counters) = self.droppable.get(&id.0) else {
            return Err(if self.owns(&id.0) {
                PayloadSendError::NotDroppable(id.clone())
            } else {
                PayloadSendError::UnknownPayload(id.clone())
            });
        };
        if self.declarations[1]
            .get(&id.0)
            .is_some_and(|flow| *flow == Flow::ToServer)
        {
            return Err(PayloadSendError::WrongDirection(id.clone()));
        }
        let len = encoded_len(Phase::Play, Side::Server, id, bytes.0.len());
        let limit =
            sunrise_protocol::frame::MAX_FRAME.min(sunrise_protocol::frame::MAX_UNCOMPRESSED);
        if len > limit {
            return Err(PayloadSendError::FrameTooLarge {
                id: id.clone(),
                stage: mod_api::PayloadFrameStage::Encoded,
                size: len as u64,
                limit: limit as u64,
            });
        }
        let body = encode(Phase::Play, Side::Server, id, bytes);
        let now = std::time::Instant::now();
        let roster = self.roster.read().unwrap_or_else(|e| e.into_inner());
        let mut queued = 0;
        for player in players {
            let Some(connection) = roster.get(player).and_then(std::sync::Weak::upgrade) else {
                continue;
            };
            let (Some(epoch), Some(queue)) = (connection.epoch(), connection.droppable()) else {
                continue;
            };
            if epoch.phase != Phase::Play || epoch.peer.can_send(Phase::Play, id).is_err() {
                continue;
            }
            // Published under the epoch gate, so a send never outlives its phase.
            if epoch
                .with_active(|| queue.push(now, counters, body.clone()))
                .is_some()
            {
                queued += 1;
            }
        }
        Ok(queued)
    }
    /// Whether `id` is a raw play channel a mod declared on this server.
    pub fn is_raw(&self, id: &str) -> bool {
        self.raw.contains_key(id)
    }
    /// The mods receiving raw channel `id`, in load order; empty when undeclared.
    pub fn raw_receivers(&self, id: &str) -> &[PayloadReceiver] {
        self.raw.get(id).map_or(&[], Vec::as_slice)
    }
    /// Whether a channel belongs to this transport, including wrong-phase declarations.
    pub fn owns(&self, id: &str) -> bool {
        // ORDER-FREE: any() boolean
        id == negotiation::CHANNEL || self.declarations.iter().any(|phase| phase.contains_key(id))
    }
    /// Freeze sole-owner callbacks once, outside packet dispatch.
    pub fn freeze(
        self: &Arc<Self>,
        accepted: &[negotiation::Entry],
        side: Side,
    ) -> Result<Peer, String> {
        self.freeze_peer(accepted, side, mod_api::ConnectionType::Sunrise)
    }
    /// Freeze sole-owner callbacks with the connection's negotiated peer kind.
    pub fn freeze_peer(
        self: &Arc<Self>,
        accepted: &[negotiation::Entry],
        side: Side,
        connection_type: mod_api::ConnectionType,
    ) -> Result<Peer, String> {
        let mut phases = [FxHashMap::default(), FxHashMap::default()]; // LOOKUP
        for entry in accepted {
            let receives = entry.flow() == Flow::Bidirectional
                || matches!(
                    (entry.flow(), side),
                    (Flow::ToClient, Side::Client) | (Flow::ToServer, Side::Server)
                );
            // An engine declaration is received by the engine's own decoder.
            let receiver = if receives && !engine::is_engine(entry.phase(), entry.id()) {
                let protocol = match entry.phase() {
                    Phase::Configuration => PayloadProtocol::Configuration,
                    Phase::Play => PayloadProtocol::Play,
                };
                Some(
                    self.registry
                        .as_ref()
                        .and_then(|registry| {
                            registry.handler(entry.id(), protocol, side.incoming())
                        })
                        .ok_or_else(|| {
                            format!(
                                "payload {} ({:?}) has no enabled receiving handler",
                                entry.id(),
                                entry.phase()
                            )
                        })?,
                )
            } else {
                None
            };
            phases[index(entry.phase())].insert(entry.id().to_owned(), receiver);
        }
        Ok(Peer {
            local: self.clone(),
            side,
            connection_type,
            phases,
            credit: None,
        })
    }
}

/// Accepted channel table for one connection epoch. No registration scan on dispatch.
pub struct Peer {
    pub local: Arc<Local>,
    side: Side,
    connection_type: mod_api::ConnectionType,
    phases: [FxHashMap<String, Option<PayloadReceiver>>; 2], // LOOKUP
    // Declared last so owned table storage is released before its credits.
    credit: Option<(
        connection::IngressLease,
        Option<sunrise_mod_runtime::byte_channel::Permit<()>>,
    )>,
}
impl Peer {
    /// Whether this connection completed Sunrise's `sunrise:payloads` negotiation.
    pub fn connection_type(&self) -> mod_api::ConnectionType {
        self.connection_type
    }
    fn owned_snapshot_bytes(&self) -> usize {
        // These immutable maps are constructed only by insertion in freeze: no
        // erasure/tombstones. Reuse the audited conservative fresh table model.
        // Callback objects and Local are shared installation state, not owned here.
        let mut bytes = std::mem::size_of::<Self>() + 2 * std::mem::size_of::<usize>();
        // ORDER-FREE: byte sum
        for map in &self.phases {
            bytes = bytes.saturating_add(sunrise_protocol::retained::fresh_hash_table_bytes::<(
                String,
                Option<PayloadReceiver>,
            )>(map.capacity()));
            for key in map.keys() {
                bytes = bytes.saturating_add(key.capacity());
            }
        }
        bytes
    }
    /// One lookup for an active receiving packet. An absent callback is a protocol refusal,
    /// never a silent skip. Callers separately distinguish unrelated engine/plugin channels.
    pub fn receiver(&self, phase: Phase, id: &str) -> Result<&PayloadReceiver, PayloadSendError> {
        match self.phases[index(phase)].get(id) {
            Some(Some(receiver)) if receiver.owner_enabled() => Ok(receiver),
            Some(Some(_)) => Err(PayloadSendError::Disconnected),
            Some(None) => Err(PayloadSendError::WrongDirection(PayloadId(id.to_owned()))),
            None => Err(self.missing(phase, id)),
        }
    }
    /// Whether `id` is an engine declaration this side receives and the peer offered: its
    /// message goes to the engine's decoder as an ordinary custom payload.
    pub fn engine_receives(&self, phase: Phase, id: &str) -> bool {
        engine::is_engine(phase, id)
            && self.phases[index(phase)].contains_key(id)
            && self.local.declarations[index(phase)]
                .get(id)
                .is_some_and(|flow| *flow == Flow::Bidirectional || *flow != self.side.outgoing())
    }
    /// Whether `id` is an engine declaration this side sends and the peer offered. Unlike
    /// [`Self::can_send`] it builds no id, for a check made per player and holder.
    pub fn engine_sends(&self, phase: Phase, id: &str) -> bool {
        engine::is_engine(phase, id)
            && self.phases[index(phase)].contains_key(id)
            && self.local.declarations[index(phase)]
                .get(id)
                .is_some_and(|flow| *flow == Flow::Bidirectional || *flow == self.side.outgoing())
    }
    /// Resolve local authority, phase, direction and peer support before preparing bytes.
    pub fn can_send(&self, phase: Phase, id: &PayloadId) -> Result<(), PayloadSendError> {
        match self.send_refusal(phase, &id.0) {
            None => Ok(()),
            Some(refusal) => Err(refusal.error(&id.0)),
        }
    }
    /// The decision behind [`Self::can_send`], without building the owned error: `None` when
    /// `id` may be sent in `phase`. It allocates nothing, so a refusal is cheap to ask for.
    pub fn send_refusal(&self, phase: Phase, id: &str) -> Option<SendRefusal> {
        // A raw channel needs no peer declaration: it goes to any client in play.
        if self.local.is_raw(id) {
            return match (phase, self.side) {
                (Phase::Play, Side::Server) => None,
                (Phase::Configuration, _) => Some(SendRefusal::WrongProtocol),
                (_, Side::Client) => Some(SendRefusal::WrongDirection),
            };
        }
        let Some(flow) = self.local.declarations[index(phase)].get(id) else {
            return Some(self.missing_refusal(phase, id));
        };
        if *flow != Flow::Bidirectional && *flow != self.side.outgoing() {
            return Some(SendRefusal::WrongDirection);
        }
        if !self.phases[index(phase)].contains_key(id) {
            return Some(SendRefusal::UnsupportedPeer);
        }
        None
    }
    fn missing(&self, phase: Phase, id: &str) -> PayloadSendError {
        self.missing_refusal(phase, id).error(id)
    }
    fn missing_refusal(&self, phase: Phase, id: &str) -> SendRefusal {
        if self.local.declarations[index(phase)].contains_key(id) {
            SendRefusal::UnsupportedPeer
        } else if self.local.owns(id) {
            SendRefusal::WrongProtocol
        } else {
            SendRefusal::UnknownPayload
        }
    }
}
/// Why a channel cannot be sent on, before the owned [`PayloadSendError`] names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendRefusal {
    UnknownPayload,
    WrongProtocol,
    WrongDirection,
    UnsupportedPeer,
}
impl SendRefusal {
    /// The send path's error for channel `id`.
    pub fn error(self, id: &str) -> PayloadSendError {
        let id = PayloadId(id.to_owned());
        match self {
            Self::UnknownPayload => PayloadSendError::UnknownPayload(id),
            Self::WrongProtocol => PayloadSendError::WrongProtocol(id),
            Self::WrongDirection => PayloadSendError::WrongDirection(id),
            Self::UnsupportedPeer => PayloadSendError::UnsupportedPeer(id),
        }
    }
}
fn index(phase: Phase) -> usize {
    match phase {
        Phase::Configuration => 0,
        Phase::Play => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn installation(flow: Flow) -> Arc<Local> {
        let mut builder = Manifest::builder();
        builder
            .register(RegistrationPhase::Play, "test:raw", flow, "1", true)
            .unwrap();
        Arc::new(Local::new(builder.finish().unwrap(), None))
    }
    #[test]
    fn send_authority_requires_local_phase_direction_and_peer_intersection() {
        let local = installation(Flow::ToServer);
        let id = PayloadId("test:raw".into());
        let absent = local.freeze(&[], Side::Client).unwrap();
        assert_eq!(
            absent.can_send(Phase::Play, &id),
            Err(PayloadSendError::UnsupportedPeer(id.clone()))
        );
        let peer = local
            .freeze(local.manifest.entries(), Side::Client)
            .unwrap();
        assert_eq!(peer.can_send(Phase::Play, &id), Ok(()));
        assert_eq!(
            peer.can_send(Phase::Configuration, &id),
            Err(PayloadSendError::WrongProtocol(id.clone()))
        );
        let foreign = PayloadId("other:raw".into());
        assert_eq!(
            peer.can_send(Phase::Play, &foreign),
            Err(PayloadSendError::UnknownPayload(foreign))
        );
        let wrong = installation(Flow::ToClient)
            .freeze(&[], Side::Client)
            .unwrap();
        assert_eq!(
            wrong.can_send(Phase::Play, &id),
            Err(PayloadSendError::WrongDirection(id))
        );
    }
    #[test]
    fn accepted_incoming_channel_without_receiver_refuses_before_dispatch() {
        let local = installation(Flow::ToServer);
        assert!(
            local
                .freeze(local.manifest.entries(), Side::Server)
                .is_err()
        );
    }
}
