//! One accepted connection: handshake, status ping, login (offline, or online
//! with encryption and the session service's verdict) and the
//! configuration phase (ServerStatusPacketListenerImpl,
//! ServerLoginPacketListenerImpl, ServerConfigurationPacketListenerImpl). A
//! player that completes configuration continues in the play state on the
//! network threads ([`io_pool`]): they forward decoded packets to the game
//! thread, frame, compress and encrypt what the game queues, and keep the
//! keep-alive schedule on their own so a long tick never times a client out.
mod configuration_tasks;
mod payloads;
#[path = "transaction_packets.rs"]
pub mod transaction_packets;
use super::config_payloads::ConfigIo;
use super::{
    Body, Joined, NetEvent, Out, Shared,
    admission::{LoginAttempt, LoginWait, SHUTDOWN},
    data::{CORE_PACK, SyncData},
    io_pool::{self, Session as _},
    track::ConnIncarnation,
};
use crate::raw_payloads::{
    Side, Transport,
    ingress::{Refusal, Refused},
};
use mod_api::{PayloadFrameStage, PayloadId, PayloadSendError, VirtualHost};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    marker::PhantomData,
    net::TcpStream,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicI32, AtomicI64, AtomicU32, AtomicUsize, Ordering},
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};
use sunrise_protocol::{
    PROTOCOL_VERSION,
    connection::{ConnWriter, Connection, Counters},
    crypto::{offline_uuid, server_hash, uuid_string},
    packets::{
        Empty,
        configuration::{self as cfg, ClientInformation, KnownPack},
        handshake, login, play, status,
    },
    payload_negotiation::Phase,
    text::translatable,
};

/// ServerCommonPacketListenerImpl.keepConnectionAlive: a keep-alive every 15 s,
/// and a client that has not answered the last one by the next is dropped.
const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(15);
/// ReadTimeoutHandler(30) in ServerConnectionListener: a connection that sends
/// nothing for 30 s.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the handshake, a status request and the login may wait for the client's next packet,
/// where vanilla waits 30 s: a client answers these at once, and each connection holds a thread
/// and one of the places the server keeps for connections, which a crowd of silent or slow
/// sockets would otherwise take for 30 s each. Configuration and play keep [`READ_TIMEOUT`] (a
/// resource pack downloads in configuration).
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
/// Vanilla's server-side disconnect during login is a JSON component.
fn login_disconnect(c: &mut Connection, reason: &sunrise_core::nbt::Tag) {
    let json = component_json(reason);
    let _ =
        c.send(&login::Clientbound::Disconnect(login::Disconnect { reason_json: json }).encode());
}

/// A component as ComponentSerialization.CODEC writes it with JsonOps (and
/// Gson without HTML escaping): plain text collapses to a string, the
/// content fields come first, then `extra`, then the style.
pub fn component_json(tag: &sunrise_core::nbt::Tag) -> String {
    component_value(tag).compact()
}

/// A login disconnect's reason JSON for a component already in its JSON form, written as
/// [`component_json`] writes one, or None when `ClientboundLoginDisconnectPacket`'s codec
/// would refuse it.
pub fn login_disconnect_json(component: &serde_json::Value) -> Option<String> {
    let reason_json = json_component_value(component).compact();
    let packet = login::Clientbound::Disconnect(login::Disconnect { reason_json }).encode();
    // The packet id, 0, is one VarInt byte.
    match login::Clientbound::decode(i32::from(packet[0]), &packet[1..]) {
        Ok(login::Clientbound::Disconnect(login::Disconnect { reason_json })) => Some(reason_json),
        _ => None,
    }
}

/// [`component_value`] for a JSON component: its numbers keep their JSON form.
fn json_component_value(value: &serde_json::Value) -> crate::server::json::Json {
    use crate::server::json::Json;
    use serde_json::Value;
    match value {
        Value::Null => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Number(n) => Json::Number(n.to_string()),
        Value::String(s) => Json::String(s.clone()),
        Value::Array(items) => Json::Array(items.iter().map(json_component_value).collect()),
        Value::Object(map) => {
            if map.len() == 1
                && let Some(Value::String(t)) = map.get("text")
            {
                return Json::String(t.clone());
            }
            let mut members: Vec<(&String, &Value)> = map.iter().collect();
            members.sort_by_key(|(k, _)| component_key_rank(k));
            Json::Object(
                members
                    .into_iter()
                    .map(|(k, v)| (k.clone(), json_component_value(v)))
                    .collect(),
            )
        }
    }
}

/// Where ComponentSerialization.CODEC writes the field `key`: unknown fields last.
fn component_key_rank(key: &str) -> usize {
    const ORDER: &[&str] = &[
        "type",
        "text",
        "translate",
        "fallback",
        "with",
        "score",
        "selector",
        "separator",
        "keybind",
        "nbt",
        "interpret",
        "block",
        "entity",
        "storage",
        "source",
        "object",
        "sprite",
        "atlas",
        "player",
        "hat",
        "extra",
        "color",
        "shadow_color",
        "bold",
        "italic",
        "underlined",
        "strikethrough",
        "obfuscated",
        "click_event",
        "hover_event",
        "insertion",
        "font",
    ];
    ORDER.iter().position(|o| *o == key).unwrap_or(ORDER.len())
}

fn component_value(tag: &sunrise_core::nbt::Tag) -> crate::server::json::Json {
    use crate::server::json::Json;
    use sunrise_core::nbt::Tag;
    match tag {
        Tag::String(s) => Json::String(s.to_string_lossy()),
        Tag::List(items) => Json::Array(items.iter().map(component_value).collect()),
        Tag::Compound(map) => {
            if map.len() == 1
                && let Some(Tag::String(t)) = map.get(&sunrise_core::nbt::JavaString::from("text"))
            {
                return Json::String(t.to_string_lossy());
            }
            let mut keys: Vec<String> = map.keys().map(|k| k.to_string_lossy()).collect();
            keys.sort_by_key(|k| component_key_rank(k));
            Json::Object(
                keys.into_iter()
                    .map(|k| {
                        let v = &map[&sunrise_core::nbt::JavaString::from(k.as_str())];
                        let value = match v {
                            Tag::Byte(b) => Json::Bool(*b != 0),
                            Tag::Int(i) => Json::Number(i.to_string()),
                            other => component_value(other),
                        };
                        (k, value)
                    })
                    .collect(),
            )
        }
        Tag::Byte(b) => Json::Bool(*b != 0),
        Tag::Int(i) => Json::Number(i.to_string()),
        Tag::Long(i) => Json::Number(i.to_string()),
        _ => Json::Null,
    }
}

/// The inverse of [`component_value`]: a JSON component (a server.properties
/// prompt) as ComponentSerialization.CODEC writes it with NbtOps. An array is
/// its first component with the rest appended (`createFromList`); a list of
/// components mixing plain strings and objects has the strings as `{text}`.
pub fn component_tag(v: &crate::server::json::Json) -> sunrise_core::nbt::Tag {
    use crate::server::json::Json;
    use sunrise_core::nbt::{JavaString, Tag};
    fn list(items: &[Json]) -> Tag {
        same_kind(items.iter().map(component_tag).collect())
    }
    fn same_kind(mut tags: Vec<Tag>) -> Tag {
        if tags.iter().any(|t| matches!(t, Tag::Compound(_))) {
            for t in &mut tags {
                if let Tag::String(s) = t {
                    *t = Tag::compound([("text", Tag::String(s.clone()))]);
                }
            }
        }
        Tag::List(tags)
    }
    fn value(v: &Json) -> Tag {
        match v {
            Json::Bool(b) => Tag::Byte(i8::from(*b)),
            Json::Number(n) => n.parse().map_or_else(
                |_| Tag::Double(n.parse::<f64>().unwrap_or(0.0).to_bits()),
                Tag::Int,
            ),
            Json::String(s) => Tag::String(JavaString::from(s.as_str())),
            Json::Array(items) => list(items),
            Json::Object(members) => Tag::compound(
                members
                    .iter()
                    .map(|(k, v)| (k.as_str(), value(v)))
                    .collect::<Vec<_>>(),
            ),
            Json::Null => Tag::String(JavaString::from("")),
        }
    }
    match v {
        Json::Array(items) if !items.is_empty() => {
            let mut first = component_tag(&items[0]);
            if let Tag::String(s) = &first {
                first = Tag::compound([("text", Tag::String(s.clone()))]);
            }
            if let Tag::Compound(map) = &mut first {
                let mut extra = match map.remove(&JavaString::from("extra")) {
                    Some(Tag::List(e)) => e,
                    _ => Vec::new(),
                };
                extra.extend(items[1..].iter().map(component_tag));
                map.insert(JavaString::from("extra"), same_kind(extra));
            }
            first
        }
        Json::Object(members) => {
            if let [(key, Json::String(text))] = members.as_slice()
                && key == "text"
            {
                return Tag::String(JavaString::from(text.as_str()));
            }
            Tag::compound(
                members
                    .iter()
                    .map(|(k, v)| {
                        let tag = match k.as_str() {
                            "extra" | "with" => match v {
                                Json::Array(items) => list(items),
                                other => value(other),
                            },
                            _ => value(v),
                        };
                        (k.as_str(), tag)
                    })
                    .collect::<Vec<_>>(),
            )
        }
        Json::String(s) | Json::Number(s) => Tag::String(JavaString::from(s.as_str())),
        Json::Bool(b) => Tag::String(JavaString::from(b.to_string().as_str())),
        _ => Tag::String(JavaString::from("")),
    }
}

pub use crate::offline_name::valid_name;

#[derive(Default)]
struct Held {
    bodies: Vec<Body>,
    #[cfg(feature = "net-trace")]
    trace: Vec<Option<i64>>,
    bytes: usize,
    owner: Option<std::thread::ThreadId>,
}

#[derive(Default)]
struct HeldSlot {
    bytes: AtomicUsize,
    inner: Mutex<Held>,
}

struct HeldFor {
    held: Arc<HeldSlot>,
    to: To,
    incarnation: ConnIncarnation,
    pending: Arc<AtomicUsize>,
    owner: std::thread::ThreadId,
}

#[derive(Default)]
struct HoldRegistry {
    entries: Vec<HeldFor>,
}

impl Drop for HoldRegistry {
    fn drop(&mut self) {
        let _ = HOLD_DEPTH.try_with(|d| d.set(0));
        release_entries(&mut self.entries);
    }
}

thread_local! {
    static HOLD_DEPTH: Cell<u32> = const { Cell::new(0) };
    static HOLD_THREAD: Cell<Option<std::thread::ThreadId>> = const { Cell::new(None) };
    static HOLD_REGISTRY: RefCell<HoldRegistry> = RefCell::new(HoldRegistry::default());
}

fn holding_active() -> bool {
    HOLD_DEPTH.try_with(|d| d.get() > 0).unwrap_or(false)
}

fn current_hold_thread() -> Option<std::thread::ThreadId> {
    HOLD_THREAD
        .try_with(|cell| {
            cell.get().unwrap_or_else(|| {
                let tid = std::thread::current().id();
                cell.set(Some(tid));
                tid
            })
        })
        .ok()
}

fn shrink_held_if_oversized(held: &mut Held) {
    if held.bodies.capacity() > io_pool::HELD_KEEP {
        held.bodies = Vec::new();
    }
    #[cfg(feature = "net-trace")]
    if held.trace.capacity() > io_pool::HELD_KEEP {
        held.trace = Vec::new();
    }
}

fn publish_held_locked(
    held: &mut Held,
    held_bytes: &AtomicUsize,
    to: &To,
    incarnation: ConnIncarnation,
    pending: &AtomicUsize,
) {
    if held.bodies.is_empty() {
        #[cfg(feature = "net-trace")]
        held.trace.clear();
        held.bytes = 0;
        held_bytes.store(0, Ordering::Relaxed);
        shrink_held_if_oversized(held);
        return;
    }
    let bytes = std::mem::take(&mut held.bytes);
    held_bytes.store(0, Ordering::Relaxed);
    match to {
        To::Disabled => {
            held.bodies.clear();
            #[cfg(feature = "net-trace")]
            held.trace.clear();
            pending.fetch_sub(bytes, Ordering::Relaxed);
        }
        To::Channel(tx) => {
            let out = unshared_drain(&mut held.bodies);
            #[cfg(feature = "net-trace")]
            held.trace.clear();
            if tx.send(out).is_err() {
                pending.fetch_sub(bytes, Ordering::Relaxed);
            }
        }
        To::Pool(outbox, _) => {
            #[cfg(feature = "net-trace")]
            outbox.push_drain_traced_for(incarnation, &mut held.bodies, &mut held.trace, None);
            #[cfg(not(feature = "net-trace"))]
            outbox.push_drain_for(incarnation, &mut held.bodies, None);
        }
    }
    shrink_held_if_oversized(held);
}

fn release_entries(entries: &mut Vec<HeldFor>) {
    for entry in entries.drain(..) {
        let mut held = entry
            .held
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if held.owner == Some(entry.owner) {
            held.owner = None;
        }
        publish_held_locked(
            &mut held,
            &entry.held.bytes,
            &entry.to,
            entry.incarnation,
            &entry.pending,
        );
    }
}

fn release_held() {
    let mut entries = match HOLD_REGISTRY.try_with(|r| {
        r.try_borrow_mut()
            .map(|mut reg| std::mem::take(&mut reg.entries))
            .ok()
    }) {
        Ok(Some(taken)) => taken,
        _ => return,
    };
    release_entries(&mut entries);
    if entries.capacity() > io_pool::HELD_KEEP {
        entries = Vec::new();
    }
    let _ = HOLD_REGISTRY.try_with(|r| {
        if let Ok(mut reg) = r.try_borrow_mut() {
            if reg.entries.is_empty() {
                reg.entries = entries;
            } else {
                entries.append(&mut reg.entries);
                reg.entries = entries;
            }
        }
    });
}

#[doc = "Thread-affine guard that batches packets sent on this thread until the outermost guard drops.\n\n```compile_fail,E0277\nfn assert_send<T: Send>() {}\nassert_send::<sunrise_sim::lan::Holding>();\n```"]
pub struct Holding {
    entered: bool,
    _thread: PhantomData<*const ()>,
}
impl Holding {
    pub fn start() -> Self {
        let entered = HOLD_REGISTRY
            .try_with(|_| {
                let _ = current_hold_thread();
                HOLD_DEPTH.try_with(|d| d.set(d.get() + 1)).is_ok()
            })
            .unwrap_or(false);
        Self {
            entered,
            _thread: PhantomData,
        }
    }
}
impl Drop for Holding {
    fn drop(&mut self) {
        if !self.entered {
            return;
        }
        let release_now = HOLD_DEPTH
            .try_with(|d| {
                let next = d.get().saturating_sub(1);
                d.set(next);
                next == 0
            })
            .unwrap_or(false);
        if release_now {
            release_held();
        }
    }
}

/// The packets (and their bytes) a connection's network thread has handed the hub and the hub hasn't
/// taken from its channel yet. The hub's inbox caps apply only as it drains that channel, at the start
/// of a tick: while a tick runs long (an autosave, chunk generation) a client could otherwise queue
/// tiny packets without bound, each a boxed `Serverbound` many times its size on the wire.
#[derive(Debug, Default)]
pub struct Undrained {
    packets: AtomicUsize,
    bytes: AtomicUsize,
}
impl Undrained {
    /// Twice the hub's inbox caps: a client within them never comes near.
    pub const MAX_PACKETS: usize = 2 * super::hub::INBOX_LIMIT;
    pub const MAX_BYTES: usize = 2 * super::hub::INBOX_BYTES;
    /// Count a packet of `bytes` handed to the hub, or `false` (counting nothing) when that would
    /// pass a cap: the network thread disconnects the client then.
    pub fn handed(&self, bytes: usize) -> bool {
        let packets = self.packets.fetch_add(1, Ordering::AcqRel);
        let total = self.bytes.fetch_add(bytes, Ordering::AcqRel);
        if packets >= Self::MAX_PACKETS || total.saturating_add(bytes) > Self::MAX_BYTES {
            self.taken(bytes);
            return false;
        }
        true
    }
    /// The hub took a packet of `bytes` from its channel.
    pub fn taken(&self, bytes: usize) {
        self.packets.fetch_sub(1, Ordering::AcqRel);
        self.bytes.fetch_sub(bytes, Ordering::AcqRel);
    }
}

/// The sending half given to the game thread.
#[derive(Clone)]
pub struct PlayerSender {
    payload_transport: Arc<Transport>,
    virtual_host: Option<Arc<VirtualHost>>,
    /// What the player's network thread has handed the hub and the hub hasn't taken yet.
    pub undrained: Arc<Undrained>,
    /// The bytes of the bodies sent and not framed yet.
    pub pending: Arc<AtomicUsize>,
    cap: usize,
    held: Arc<HeldSlot>,
    framing: sunrise_protocol::connection::Framing,
    to: To,
    /// The connection incarnation every send addresses: its outbox's, or a fresh one with no outbox.
    incarnation: ConnIncarnation,
    /// The connection's bytes on the wire (after compression and encryption), counted by its
    /// network thread: `sunrise-report`'s network use per player. None for a test's channel.
    wire: Option<Arc<Counters>>,
    /// Registry negotiation belongs to this live connection, never a process-wide UUID cache.
    pub datapack_offer: Option<Arc<[u8]>>,
    /// Synced data maps the client advertised during configuration
    /// (`RegistryManager.ATTRIBUTE_KNOWN_DATA_MAPS`).
    pub known_data_maps: Option<Arc<crate::data_map_net::KnownDataMaps>>,
    /// The `SyncData::generation` whose tags were sent to this client during configuration,
    /// so `begin_player_join` resends current tags before play-phase data maps if a `/reload`
    /// committed between configuration and placement.
    pub config_sync_generation: u64,
    /// The plugin channels the client announced, in configuration and play.
    pub announced: Arc<super::announced_channels::AnnouncedChannels>,
    /// Its `sunrise:levels` answer: its revision and the levels besides its own it can view.
    pub viewed_levels: sunrise_protocol::viewed_levels::Answer,
    /// The `sunrise:menu_extra` revision the client answered in configuration,
    /// or 0 when the client did not answer (for example, a vanilla client).
    pub menu_extra_rev: u8,
}
#[derive(Clone)]
enum To {
    /// A connectionless actor: nothing is ever delivered.
    Disabled,
    /// A test's channel.
    Channel(Sender<Out>),
    /// A connection on the network threads, and its keep-alive clock.
    Pool(Arc<io_pool::Outbox>, Arc<KeepAliveWatch>),
}
impl PlayerSender {
    #[cfg(any(test, feature = "test-payload-probe"))]
    pub(crate) fn payload_diagnostic_observer(&self) -> Box<dyn Fn() -> String + Send + Sync> {
        let pending = Arc::downgrade(&self.pending);
        let held = Arc::downgrade(&self.held);
        let (outbox, kind) = match &self.to {
            To::Pool(outbox, _) => (Some(Arc::downgrade(outbox)), "pool"),
            To::Disabled => (None, "disabled"),
            To::Channel(_) => (None, "test channel"),
        };
        Box::new(move || {
            let pending = pending.upgrade().map(|p| p.load(Ordering::Acquire));
            let window = pending.map(|p| io_pool::PENDING_CAP.saturating_sub(p));
            let held = match held.upgrade() {
                Some(held) => match held.inner.try_lock() {
                    Ok(h) => format!(
                        "items={} bytes={}",
                        h.bodies.len(),
                        h.bodies.iter().map(|body| body.len()).sum::<usize>()
                    ),
                    Err(_) => "busy/poisoned".into(),
                },
                None => "owner dropped".into(),
            };
            let outbox = match &outbox {
                Some(outbox) => outbox
                    .upgrade()
                    .map(|o| o.diagnostics())
                    .unwrap_or_else(|| "outbox owner dropped".into()),
                None => kind.into(),
            };
            format!(
                "server window={window:?} capacity={} pending_charge={pending:?} (None=owner dropped) held={held} {outbox}",
                io_pool::PENDING_CAP
            )
        })
    }
    /// The immutable codec snapshot and live epochs for this connection.
    pub fn payload_transport(&self) -> &Arc<Transport> {
        &self.payload_transport
    }
    /// The client-supplied destination from this connection's login handshake.
    pub fn virtual_host(&self) -> Option<&VirtualHost> {
        self.virtual_host.as_deref()
    }
    /// Frozen physical framing, used to reject before copying a large raw body.
    pub(crate) fn payload_framing(&self) -> sunrise_protocol::connection::Framing {
        self.framing
    }
    pub(crate) fn payload_capacity(&self) -> usize {
        io_pool::MAX_PENDING
    }
    /// A sender whose packets go to `tx` (a test's).
    pub fn new(tx: Sender<Out>, pending: Arc<AtomicUsize>) -> Self {
        Self {
            undrained: Arc::default(),
            pending,
            cap: io_pool::PENDING_CAP,
            held: Arc::default(),
            framing: sunrise_protocol::connection::Framing::Network(None),
            incarnation: io_pool::mint_incarnation(),
            to: To::Channel(tx),
            wire: None,
            payload_transport: Transport::empty(),
            virtual_host: None,
            datapack_offer: None,
            known_data_maps: None,
            config_sync_generation: 0,
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
        }
    }
    #[cfg(test)]
    pub(crate) fn new_with_payload_transport(
        tx: Sender<Out>,
        pending: Arc<AtomicUsize>,
        transport: Arc<Transport>,
    ) -> Self {
        let mut sender = Self::new(tx, pending);
        sender.payload_transport = transport;
        sender
    }
    /// Real bounded output queue without socket adoption, for executor tests (and the
    /// game's, through `test-payload-probe`).
    #[cfg(any(test, feature = "test-payload-probe"))]
    pub fn payload_executor_test_sender(
        transport: Arc<Transport>,
    ) -> (Self, impl Fn() -> Vec<Vec<u8>>) {
        let pending = Arc::default();
        let outbox = io_pool::Outbox::new(Arc::clone(&pending), false).unwrap();
        let inspect = outbox.clone();
        let sender = Self {
            payload_transport: transport,
            virtual_host: None,
            undrained: Arc::default(),
            pending,
            cap: io_pool::PENDING_CAP,
            held: Arc::default(),
            framing: sunrise_protocol::connection::Framing::Memory,
            incarnation: outbox.incarnation(),
            to: To::Pool(
                outbox,
                Arc::new(KeepAliveWatch {
                    start: Instant::now(),
                    alive: Arc::new(AtomicI64::new(-1)),
                }),
            ),
            wire: None,
            datapack_offer: None,
            known_data_maps: None,
            config_sync_generation: 0,
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
        };
        (sender, move || inspect.queued_contents())
    }
    /// A pooled test sender whose client answered no keep-alive since joining, longer ago than
    /// the keep-alive timeout.
    #[cfg(test)]
    pub(crate) fn timed_out_test_sender() -> Self {
        let (mut sender, _) = Self::payload_executor_test_sender(Transport::empty());
        let To::Pool(outbox, _) = &sender.to else {
            unreachable!("the executor test sender is pooled");
        };
        let start = Instant::now()
            .checked_sub(2 * KEEP_ALIVE_EVERY + Duration::from_secs(1))
            .unwrap();
        sender.to = To::Pool(
            outbox.clone(),
            Arc::new(KeepAliveWatch {
                start,
                alive: Arc::new(AtomicI64::new(-1)),
            }),
        );
        sender
    }
    /// Override framing on a test sender (e.g. `Framing::Network(None)` for TCP frame limits).
    #[cfg(test)]
    pub fn with_framing(mut self, framing: sunrise_protocol::connection::Framing) -> Self {
        self.framing = framing;
        self
    }
    /// A connectionless actor has no writer, queue or packet delivery.
    pub fn disabled() -> Self {
        Self {
            undrained: Arc::default(),
            pending: Arc::default(),
            cap: io_pool::PENDING_CAP,
            held: Arc::default(),
            framing: sunrise_protocol::connection::Framing::Network(None),
            incarnation: io_pool::mint_incarnation(),
            to: To::Disabled,
            wire: None,
            payload_transport: Transport::empty(),
            virtual_host: None,
            datapack_offer: None,
            known_data_maps: None,
            config_sync_generation: 0,
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
        }
    }
    /// The bytes received from and sent to the client on the wire so far.
    pub fn wire_bytes(&self) -> Option<(u64, u64)> {
        self.wire.as_ref().map(|c| {
            (
                c.bytes_in.load(Ordering::Relaxed).max(0) as u64,
                c.bytes_out.load(Ordering::Relaxed).max(0) as u64,
            )
        })
    }
    /// Whether the client has answered no keep-alive for too long.
    pub fn timed_out(&self) -> bool {
        matches!(&self.to, To::Pool(_, watch) if watch.timed_out())
    }
    /// Whether the connection still accepts new packets.
    pub(super) fn is_live(&self) -> bool {
        match &self.to {
            To::Pool(outbox, _) => outbox.alive(),
            To::Channel(_) => true,
            To::Disabled => false,
        }
    }
    /// The connection incarnation this sender's packets are addressed to.
    pub fn incarnation(&self) -> ConnIncarnation {
        self.incarnation
    }
    pub fn close(&self) {
        self.payload_transport.close();
        if let To::Pool(outbox, _) = &self.to {
            let mut empty = Vec::new();
            outbox.push_drain_for(self.incarnation, &mut empty, Some(io_pool::End::Close));
        }
    }
    #[cfg(test)]
    pub(crate) fn retire_test_writer(&self) {
        if let To::Pool(outbox, _) = &self.to {
            let mut empty = Vec::new();
            outbox.push_drain_for(self.incarnation, &mut empty, Some(io_pool::End::Close));
        }
    }
    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
    pub fn held_is_empty(&self) -> bool {
        self.held().bodies.is_empty()
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_held_bodies(&self) -> Vec<Body> {
        self.held().bodies.clone()
    }
    fn flush_if_held(&self) -> bool {
        if !matches!(self.to, To::Pool(..)) {
            return false;
        }
        let mut held = self.held();
        if held.bodies.is_empty() {
            return false;
        }
        publish_held_locked(
            &mut held,
            &self.held.bytes,
            &self.to,
            self.incarnation,
            &self.pending,
        );
        true
    }
    fn reserve(&self, cost: usize) -> bool {
        self.pending
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
                n.checked_add(cost).filter(|n| *n <= self.cap)
            })
            .is_ok()
    }
    // Enforce self.cap (PENDING_CAP), flushing any held prefix once before retrying and refusing.
    pub(super) fn reserve_with_hold_flush(&self, cost: usize) -> bool {
        if self.reserve(cost) {
            return true;
        }
        if self.flush_if_held() {
            return self.reserve(cost);
        }
        false
    }
    fn reserve_queued_with_hold_flush(&self, cost: usize) -> bool {
        if matches!(self.framing, sunrise_protocol::connection::Framing::Memory) {
            self.pending.fetch_add(cost, Ordering::AcqRel);
            return true;
        }
        self.reserve_with_hold_flush(cost)
    }
    #[cfg(feature = "net-trace")]
    fn capture_tick(&self) -> Option<i64> {
        match &self.to {
            To::Pool(outbox, _) => outbox.capture_tick(),
            To::Disabled | To::Channel(_) => None,
        }
    }
    fn hold_push(&self, push: impl FnOnce(&mut Held)) -> bool {
        if !holding_active() {
            return false;
        }
        let Some(tid) = current_hold_thread() else {
            return false;
        };
        let mut held = self.held();
        match held.owner {
            None => {
                let registered = HOLD_REGISTRY
                    .try_with(|r| {
                        let Ok(mut reg) = r.try_borrow_mut() else {
                            return false;
                        };
                        reg.entries.push(HeldFor {
                            held: Arc::clone(&self.held),
                            to: self.to.clone(),
                            incarnation: self.incarnation,
                            pending: Arc::clone(&self.pending),
                            owner: tid,
                        });
                        true
                    })
                    .unwrap_or(false);
                if !registered {
                    return false;
                }
                held.owner = Some(tid);
            }
            Some(owner) if owner == tid => {}
            Some(_) => return false,
        }
        push(&mut held);
        if held.bytes > io_pool::HELD_FLUSH {
            publish_held_locked(
                &mut held,
                &self.held.bytes,
                &self.to,
                self.incarnation,
                &self.pending,
            );
        } else {
            self.held.bytes.store(held.bytes, Ordering::Relaxed);
        }
        true
    }
    fn hold_push_drain(&self, bodies: &mut Vec<Body>, bytes: usize) {
        if bodies.is_empty() {
            return;
        }
        #[cfg(feature = "net-trace")]
        let tick = self.capture_tick();
        if self.hold_push(|held| {
            #[cfg(feature = "net-trace")]
            {
                let new_len = held.trace.len() + bodies.len();
                held.trace.resize(new_len, tick);
            }
            held.bodies.append(bodies);
            held.bytes = held.bytes.saturating_add(bytes);
        }) {
            return;
        }
        self.publish_unheld_drain(bodies, bytes);
    }
    fn publish_unheld_one(&self, body: Body, cost: usize) -> bool {
        let mut held = self.held();
        publish_held_locked(
            &mut held,
            &self.held.bytes,
            &self.to,
            self.incarnation,
            &self.pending,
        );
        match &self.to {
            To::Disabled => {
                self.pending.fetch_sub(cost, Ordering::Relaxed);
                false
            }
            To::Channel(tx) => {
                if tx.send(Out::Packet(body.into_vec())).is_err() {
                    self.pending.fetch_sub(cost, Ordering::Relaxed);
                    return false;
                }
                true
            }
            To::Pool(outbox, _) => outbox.push_one_for(self.incarnation, body, None),
        }
    }
    fn publish_unheld_drain(&self, bodies: &mut Vec<Body>, bytes: usize) {
        let mut held = self.held();
        publish_held_locked(
            &mut held,
            &self.held.bytes,
            &self.to,
            self.incarnation,
            &self.pending,
        );
        match &self.to {
            To::Disabled => {
                bodies.clear();
                self.pending.fetch_sub(bytes, Ordering::Relaxed);
            }
            To::Channel(tx) => {
                let out = unshared_drain(bodies);
                if tx.send(out).is_err() {
                    self.pending.fetch_sub(bytes, Ordering::Relaxed);
                }
            }
            To::Pool(outbox, _) => {
                outbox.push_drain_for(self.incarnation, bodies, None);
            }
        }
    }
    /// Prepare a whole encoded packet without publishing it. The channel is diagnostic only;
    /// its wire identifier must already be included in `body`.
    pub fn prepare_payload(
        &self,
        body: Vec<u8>,
        id: &PayloadId,
    ) -> Result<PreparedPayload, PayloadSendError> {
        let To::Pool(outbox, _) = &self.to else {
            return Err(PayloadSendError::Disconnected);
        };
        if !outbox.alive() {
            return Err(PayloadSendError::Disconnected);
        }
        let bytes = self
            .framing
            .contents_owned(body)
            .map_err(|e| frame_payload_error(id, e))?;
        // Bookkeeping for PreparedPayload and the transaction's deferred journal record,
        // including geometric journal growth (records are at most 256 bytes). This is
        // retained-memory accounting, not a packet count or application-body cap.
        let cost = io_pool::charge(bytes.capacity()).saturating_add(512);
        if !self.reserve_with_hold_flush(cost) {
            return Err(PayloadSendError::Backpressure);
        }
        Ok(PreparedPayload {
            sender: self.clone(),
            bytes: Some(bytes),
            cost,
        })
    }
    /// Prepare a complete bundle (opening delimiter, `bodies`, closing delimiter) without
    /// publishing it. Dropping the result cancels its reserved credit.
    pub fn prepare_bundle(
        &self,
        delimiter: Vec<u8>,
        bodies: Vec<(&PayloadId, Vec<u8>)>,
    ) -> Result<PreparedBundle, PayloadSendError> {
        let To::Pool(outbox, _) = &self.to else {
            return Err(PayloadSendError::Disconnected);
        };
        if !outbox.alive() {
            return Err(PayloadSendError::Disconnected);
        }
        let open = self
            .framing
            .contents_owned(delimiter)
            .map_err(|e| PayloadSendError::EncodeFailed(e.to_string()))?;
        let close = open.clone();
        let mut packets = Vec::with_capacity(bodies.len() + 2);
        let open_cost = io_pool::charge(open.capacity())
            .checked_add(512)
            .ok_or(PayloadSendError::Backpressure)?;
        let mut total_cost = open_cost;
        packets.push((open, open_cost));
        for (id, body) in bodies {
            let bytes = self
                .framing
                .contents_owned(body)
                .map_err(|e| frame_payload_error(id, e))?;
            let cost = io_pool::charge(bytes.capacity());
            total_cost = total_cost
                .checked_add(cost)
                .ok_or(PayloadSendError::Backpressure)?;
            packets.push((bytes, cost));
        }
        let close_cost = io_pool::charge(close.capacity());
        total_cost = total_cost
            .checked_add(close_cost)
            .ok_or(PayloadSendError::Backpressure)?;
        packets.push((close, close_cost));
        if !self.reserve_with_hold_flush(total_cost) {
            return Err(PayloadSendError::Backpressure);
        }
        Ok(PreparedBundle {
            sender: self.clone(),
            packets: Some(packets),
            total_cost,
        })
    }
    pub fn send(&self, body: Vec<u8>) {
        self.send_body(body.into());
    }
    pub(super) fn send_body(&self, body: Body) {
        self.queue_body(body, true);
    }
    /// Admit a typed play ping in normal send order, without closing on backpressure.
    /// Admission to a held queue or transaction is not a promise of delivery.
    pub fn try_send_play_ping(&self, id: i32) -> bool {
        self.is_live()
            && play::Clientbound::Ping(cfg::Ping { id })
                .try_encode()
                .is_ok_and(|body| self.queue_body(body.into(), false))
    }
    #[cfg(feature = "test-support")]
    pub fn test_published_packets(&self) -> usize {
        let To::Pool(outbox, _) = &self.to else {
            panic!("receive watermark requires a live connection");
        };
        outbox.test_published()
    }

    #[cfg(feature = "test-support")]
    pub fn test_framed_through(&self, published: usize) -> Option<i64> {
        let To::Pool(outbox, _) = &self.to else {
            panic!("receive watermark requires a live connection");
        };
        outbox.test_framed_through(published)
    }

    fn queue_body(&self, body: Body, close_on_full: bool) -> bool {
        if matches!(self.to, To::Disabled) {
            return false;
        }
        let cost = io_pool::charge(body.retained());
        let body = match transaction_packets::capture(self, body, cost) {
            Ok(admitted) => return admitted,
            Err(body) => body,
        };
        if holding_active() {
            let held_bytes = self.held.bytes.load(Ordering::Relaxed);
            if held_bytes > 0 && held_bytes.saturating_add(cost) > io_pool::HELD_FLUSH {
                self.flush();
            }
        }
        if !self.reserve_queued_with_hold_flush(cost) {
            if close_on_full {
                self.close();
            }
            return false;
        }
        self.publish_reserved(body)
    }
    fn publish_reserved(&self, body: Body) -> bool {
        let cost = io_pool::body_charge(&body);
        if holding_active() {
            #[cfg(feature = "net-trace")]
            let tick = self.capture_tick();
            let mut slot = Some(body);
            if self.hold_push(|held| {
                held.bodies.push(slot.take().expect("single body"));
                #[cfg(feature = "net-trace")]
                held.trace.push(tick);
                held.bytes = held.bytes.saturating_add(cost);
            }) {
                return true;
            }
            let body = slot.expect("body kept on fallback");
            return self.publish_unheld_one(body, cost);
        }
        self.publish_unheld_one(body, cost)
    }
    pub fn queued(&self) -> (usize, usize) {
        if matches!(self.to, To::Disabled) {
            return (0, 0);
        }
        let waiting = match &self.to {
            To::Pool(outbox, _) => outbox.queued(),
            To::Channel(_) | To::Disabled => 0,
        };
        (
            waiting + self.held().bodies.len(),
            self.pending.load(Ordering::Relaxed),
        )
    }
    pub fn send_many<B: Into<Body>>(&self, bodies: impl IntoIterator<Item = B>) {
        if matches!(self.to, To::Disabled) {
            return;
        }
        for body in bodies {
            if !self.queue_body(body.into(), true) {
                return;
            }
        }
    }
    pub(super) fn send_batch<B: Into<Body>>(&self, bodies: impl IntoIterator<Item = B>) {
        if matches!(self.to, To::Disabled) {
            return;
        }
        let bodies = bodies.into_iter().map(Into::into).collect::<Vec<_>>();
        if bodies.is_empty() {
            return;
        }
        let cost = bodies
            .iter()
            .map(|body| io_pool::charge(body.retained()))
            .sum();
        let Err(bodies) = transaction_packets::capture(self, bodies, cost) else {
            return;
        };
        if holding_active() {
            let held_bytes = self.held.bytes.load(Ordering::Relaxed);
            if held_bytes > 0 && held_bytes.saturating_add(cost) > io_pool::HELD_FLUSH {
                self.flush();
            }
        }
        if !self.reserve_queued_with_hold_flush(cost) {
            self.close();
            return;
        }
        self.publish_reserved_many(bodies);
    }

    fn publish_reserved_many(&self, mut bodies: Vec<Body>) {
        if bodies.is_empty() {
            return;
        }
        let bytes: usize = bodies.iter().map(io_pool::body_charge).sum();
        if holding_active() {
            self.hold_push_drain(&mut bodies, bytes);
        } else {
            self.publish_unheld_drain(&mut bodies, bytes);
        }
    }

    pub(super) fn send_tracking_bodies(&self, bodies: &mut Vec<Body>) {
        if matches!(self.to, To::Disabled) {
            bodies.clear();
            return;
        }
        if bodies.is_empty() {
            return;
        }
        let prepared = bodies.iter().any(Body::is_prepared);
        let cost = bodies.iter().map(io_pool::body_charge).sum();
        if holding_active() && !prepared {
            let held_bytes = self.held.bytes.load(Ordering::Relaxed);
            if held_bytes > 0 && held_bytes.saturating_add(cost) > io_pool::HELD_FLUSH {
                self.flush();
            }
            if !self.reserve_queued_with_hold_flush(cost) {
                bodies.clear();
                self.close();
                return;
            }
            self.hold_push_drain(bodies, cost);
            return;
        }
        self.flush();
        let To::Pool(outbox, _) = &self.to else {
            if let To::Channel(tx) = &self.to {
                drop(tx.send(unshared_drain(bodies)));
            }
            bodies.clear();
            return;
        };
        if !self.reserve_queued_with_hold_flush(cost) {
            bodies.clear();
            self.close();
            return;
        }
        // Check the current epoch at publication, not only when attachment bytes were prepared.
        if prepared {
            if let Some(epoch) = self.payload_transport.epoch() {
                bodies.retain(|body| body.pairing_epoch().is_none_or(|e| Arc::ptr_eq(e, &epoch)));
                let published =
                    epoch.with_active(|| outbox.push_drain_for(self.incarnation, bodies, None));
                if published.is_some() {
                    return;
                }
            }
            // Expiring mod attachments never suppress vanilla pairing packets.
            bodies.retain(|body| !body.is_prepared());
        }
        outbox.push_drain_for(self.incarnation, bodies, None);
    }
    pub fn flush(&self) {
        let mut held = self.held();
        publish_held_locked(
            &mut held,
            &self.held.bytes,
            &self.to,
            self.incarnation,
            &self.pending,
        );
    }
    pub fn disconnect(&self, reason: sunrise_core::nbt::Tag) {
        self.payload_transport.close();
        self.flush();
        match &self.to {
            To::Disabled => {}
            To::Channel(tx) => drop(tx.send(Out::Disconnect(reason))),
            To::Pool(outbox, _) => {
                let body = play::Clientbound::Disconnect(cfg::Disconnect { reason }).encode();
                let body = Body::from(body);
                if !self.reserve_queued_with_hold_flush(io_pool::charge(body.retained())) {
                    self.close();
                    return;
                }
                outbox.push_one_for(self.incarnation, body, Some(io_pool::End::Disconnect));
            }
        }
    }
}

fn unshared_drain(held: &mut Vec<Body>) -> Out {
    Out::Packets(held.drain(..).map(Body::into_vec).collect())
}

fn frame_payload_error(id: &PayloadId, e: sunrise_protocol::Error) -> PayloadSendError {
    match e.frame_limit() {
        Some(d) => PayloadSendError::FrameTooLarge {
            id: id.clone(),
            stage: match d.stage {
                sunrise_protocol::frame::FrameSize::Encoded => PayloadFrameStage::Encoded,
                sunrise_protocol::frame::FrameSize::Uncompressed => PayloadFrameStage::Uncompressed,
            },
            size: d.size as u64,
            limit: d.limit as u64,
        },
        None => PayloadSendError::EncodeFailed(e.to_string()),
    }
}

/// A transaction-owned bundle of pre-encoded packets. Dropping it cancels its reservation.
pub struct PreparedBundle {
    sender: PlayerSender,
    packets: Option<Vec<(Vec<u8>, usize)>>,
    total_cost: usize,
}
impl PreparedBundle {
    /// Publish all packets of this bundle atomically after the transaction commits.
    pub fn publish(mut self) -> Result<(), PayloadSendError> {
        self.sender.flush();
        let packets = self.packets.take().expect("prepared bundle");
        let To::Pool(outbox, _) = &self.sender.to else {
            unreachable!()
        };
        if outbox.publish_many(packets) {
            Ok(())
        } else {
            Err(PayloadSendError::Disconnected)
        }
    }
}
impl crate::raw_payloads::PreparedSend for PreparedBundle {
    fn publish(self: Box<Self>) -> Result<(), PayloadSendError> {
        (*self).publish()
    }
}
impl Drop for PreparedBundle {
    fn drop(&mut self) {
        if self.packets.is_some() {
            self.sender
                .pending
                .fetch_sub(self.total_cost, Ordering::Relaxed);
        }
    }
}

/// A transaction-owned packet. Dropping it cancels its retained-byte reservation.
pub struct PreparedPayload {
    sender: PlayerSender,
    bytes: Option<Vec<u8>>,
    cost: usize,
}
impl PreparedPayload {
    /// Publish exactly the bytes prepared earlier, after the transaction commits.
    pub fn publish(mut self) -> Result<(), PayloadSendError> {
        self.sender.flush();
        let bytes = self.bytes.take().expect("prepared bytes");
        let To::Pool(outbox, _) = &self.sender.to else {
            unreachable!()
        };
        if outbox.publish(bytes, self.cost) {
            Ok(())
        } else {
            Err(PayloadSendError::Disconnected)
        }
    }
}
impl crate::raw_payloads::PreparedSend for PreparedPayload {
    fn publish(self: Box<Self>) -> Result<(), PayloadSendError> {
        (*self).publish()
    }
}
impl crate::raw_payloads::HostedPreparedSend for PreparedPayload {
    fn into_pairing(
        self: Box<Self>,
        epoch: Arc<crate::raw_payloads::connection::Epoch>,
    ) -> Arc<crate::raw_payloads::PairingPayload> {
        let mut this = *self;
        let bytes = this.bytes.take().expect("prepared bytes");
        Arc::new(crate::raw_payloads::PairingPayload {
            bytes,
            epoch,
            pending: this.sender.pending.clone(),
            cost: this.cost,
        })
    }
}
/// One captured player outbox: the reservation keeps its prepaid body credit.
struct SenderAdmission {
    sender: PlayerSender,
    framing: sunrise_protocol::connection::Framing,
    capacity: usize,
}
impl crate::raw_payloads::Admission for SenderAdmission {
    fn framing(&self) -> sunrise_protocol::connection::Framing {
        self.framing
    }
    fn capacity(&self) -> usize {
        self.capacity
    }
    fn accepts_packets(&self) -> bool {
        true
    }
    fn prepare(
        self: Box<Self>,
        body: Vec<u8>,
        id: &PayloadId,
    ) -> Result<Box<dyn crate::raw_payloads::PreparedSend>, PayloadSendError> {
        self.sender
            .prepare_payload(body, id)
            .map(|prepared| Box::new(prepared) as Box<dyn crate::raw_payloads::PreparedSend>)
    }
    fn prepare_bundle(
        self: Box<Self>,
        delimiter: Vec<u8>,
        bodies: Vec<(&PayloadId, Vec<u8>)>,
    ) -> Result<Box<dyn crate::raw_payloads::PreparedSend>, PayloadSendError> {
        self.sender
            .prepare_bundle(delimiter, bodies)
            .map(|prepared| Box::new(prepared) as Box<dyn crate::raw_payloads::PreparedSend>)
    }
}
impl crate::raw_payloads::HostedAdmission for SenderAdmission {
    fn prepare_hosted(
        self: Box<Self>,
        body: Vec<u8>,
        id: &PayloadId,
    ) -> Result<Box<dyn crate::raw_payloads::HostedPreparedSend>, PayloadSendError> {
        self.sender
            .prepare_payload(body, id)
            .map(|prepared| Box::new(prepared) as Box<dyn crate::raw_payloads::HostedPreparedSend>)
    }
}
impl crate::raw_payloads::HostedOutput for PlayerSender {
    fn admit_hosted(
        &self,
        _: sunrise_protocol::payload_negotiation::Phase,
        _: &PayloadId,
    ) -> Result<Box<dyn crate::raw_payloads::HostedAdmission>, PayloadSendError> {
        Ok(Box::new(SenderAdmission {
            sender: self.clone(),
            framing: self.payload_framing(),
            capacity: self.payload_capacity(),
        }))
    }
}
impl crate::raw_payloads::Output for PlayerSender {
    fn transport(&self) -> &Arc<Transport> {
        self.payload_transport()
    }
    fn side(&self) -> Side {
        Side::Server
    }
    fn admit(
        &self,
        _: sunrise_protocol::payload_negotiation::Phase,
        _: &PayloadId,
    ) -> Result<Box<dyn crate::raw_payloads::Admission>, PayloadSendError> {
        Ok(Box::new(SenderAdmission {
            sender: self.clone(),
            framing: self.payload_framing(),
            capacity: self.payload_capacity(),
        }))
    }
    fn disconnect(&self, reason: &crate::text::Text) {
        PlayerSender::disconnect(self, super::data::component_nbt(&reason.component()));
    }
    #[cfg(any(test, feature = "test-payload-probe"))]
    fn diagnostics(&self) -> Box<dyn Fn() -> String + Send + Sync> {
        self.payload_diagnostic_observer()
    }
}
impl Drop for PreparedPayload {
    fn drop(&mut self) {
        if self.bytes.is_some() {
            self.sender.pending.fetch_sub(self.cost, Ordering::Relaxed);
        }
    }
}

pub fn flush_all<'a>(senders: impl IntoIterator<Item = &'a PlayerSender>) {
    for s in senders {
        let mut held = s.held();
        publish_held_locked(&mut held, &s.held.bytes, &s.to, s.incarnation, &s.pending);
    }
}

/// LegacyQueryHandler: the pre-1.7 server list ping. What the first read
/// holds decides the reply (1.3 and older: no more bytes; 1.4 and 1.5: 0x01;
/// 1.6: 0x01 then the MC|PingHost payload); anything else gets no reply.
fn serve_legacy(mut stream: TcpStream, shared: &Shared) -> Result<(), String> {
    use std::io::{Read, Write};
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let mut data = Vec::new();
    let mut chunk = [0u8; 1024];
    // The bytes of the first read: what arrived together.
    if let Ok(n) = stream.read(&mut chunk) {
        data.extend_from_slice(&chunk[..n]);
    }
    let in_string = |d: &[u8], at: &mut usize| -> Option<String> {
        let len = usize::from(u16::from_be_bytes([*d.get(*at)?, *d.get(*at + 1)?]));
        let bytes = d.get(*at + 2..*at + 2 + len * 2)?;
        *at += 2 + len * 2;
        Some(String::from_utf16_lossy(
            &bytes
                .chunks(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        ))
    };
    let motd = shared.motd();
    let (online, max) = (shared.online(), shared.max_players());
    let body = if data.len() == 1 {
        format!("{motd}\u{a7}{online}\u{a7}{max}")
    } else {
        if data.get(1) != Some(&1) {
            return Ok(());
        }
        if data.len() > 2 {
            // readCustomPayloadPacket.
            let mut at = 3;
            let valid = data[2] == 0xFA
                && in_string(&data, &mut at).as_deref() == Some("MC|PingHost")
                && data
                    .get(at..at + 2)
                    .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
                    == Some(data.len().saturating_sub(at + 2))
                && {
                    at += 2;
                    data.get(at).is_some_and(|v| *v >= 73)
                }
                && {
                    at += 1;
                    in_string(&data, &mut at).is_some()
                }
                && data
                    .get(at..at + 4)
                    .is_some_and(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]) <= 65535);
            if !valid {
                return Ok(());
            }
        }
        format!(
            "\u{a7}1\0127\0{}\0{motd}\0{online}\0{max}",
            sunrise_core::VANILLA_VERSION
        )
    };
    let units: Vec<u16> = body.encode_utf16().collect();
    let mut out = vec![0xFF];
    out.extend_from_slice(&(units.len() as u16).to_be_bytes());
    for u in units {
        out.extend_from_slice(&u.to_be_bytes());
    }
    stream.write_all(&out).map_err(|e| e.to_string())?;
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Ok(())
}

/// Serve an accepted connection, which holds `counted`'s place among the
/// server's until it closes.
pub(super) fn serve(
    stream: TcpStream,
    address: std::net::SocketAddr,
    shared: Arc<Shared>,
    counted: super::Counted,
) -> Result<(), String> {
    let e = |e: sunrise_protocol::Error| e.to_string();
    // LegacyQueryHandler, ahead of the frame decoder while status is on.
    let mut first = [0u8; 1];
    if shared.enable_status() && stream.peek(&mut first).is_ok_and(|n| n == 1) && first[0] == 0xFE {
        return serve_legacy(stream, &shared);
    }
    // A peer that stops reading (a frozen game, a dropped network) would otherwise hold
    // its writer in a full send buffer for good, or until TCP gives up minutes later, and
    // its thread and its place among the server's connections with it.
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let c = Connection::from_stream(stream).map_err(e)?;
    serve_connection(c, address, shared, Some(counted))
}

/// How long one write may wait on a peer that reads nothing: as long as a read may wait.
const WRITE_TIMEOUT: Duration = READ_TIMEOUT;

/// The address a memory connection logs in from: no network peer has port 0.
pub const MEMORY_ADDRESS: std::net::SocketAddr = std::net::SocketAddr::V4(
    std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 0),
);

/// `ServerConnectionListener.startMemoryChannel`: an integrated server's
/// own player, over one end of an in-memory pipe.
pub fn serve_local(
    pipe: sunrise_protocol::connection::Pipe,
    shared: Arc<Shared>,
) -> Result<(), String> {
    serve_connection(Connection::local(pipe), MEMORY_ADDRESS, shared, None)
}

fn serve_connection(
    mut c: Connection,
    address: std::net::SocketAddr,
    shared: Arc<Shared>,
    counted: Option<super::Counted>,
) -> Result<(), String> {
    let e = |e: sunrise_protocol::Error| e.to_string();
    c.reader.set_read_timeout(Some(LOGIN_TIMEOUT)).map_err(e)?;
    let (id, payload) = c.recv().map_err(e)?;
    let intention = match handshake::Serverbound::decode(id, &payload).map_err(e)? {
        handshake::Serverbound::Intention(i) => i,
        _ => return Err("expected a handshake".into()),
    };
    match intention.intent {
        // ServerHandshakePacketListenerImpl: a server that does not reply
        // to status requests closes the connection.
        handshake::STATUS if !shared.enable_status() => Ok(()),
        handshake::STATUS => serve_status(&mut c, &shared),
        handshake::TRANSFER if !shared.accepts_transfers() => {
            login_disconnect(
                &mut c,
                &translatable("multiplayer.disconnect.transfers_disabled", &[]),
            );
            Ok(())
        }
        handshake::LOGIN | handshake::TRANSFER => {
            if intention.protocol != PROTOCOL_VERSION {
                let key = if intention.protocol < 754 {
                    "multiplayer.disconnect.outdated_client"
                } else {
                    "multiplayer.disconnect.incompatible"
                };
                let json = format!(
                    "{{\"translate\":\"{key}\",\"with\":[\"{}\"]}}",
                    sunrise_protocol::GAME_VERSION
                );
                let _ = c.send(
                    &login::Clientbound::Disconnect(login::Disconnect { reason_json: json })
                        .encode(),
                );
                return Ok(());
            }
            let handed_off = shared.handoffs.is_some() && shared.handshake_listeners.any();
            let intention = if handed_off {
                let id = counted.as_ref().map_or_else(
                    || shared.next_connection.fetch_add(1, Ordering::Relaxed),
                    |counted| counted.2,
                );
                let peer_ip = (!c.is_memory()).then_some(address.ip());
                let Some(decision) = shared.hand_off(id, intention, peer_ip) else {
                    return Ok(());
                };
                if shared.stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                match decision {
                    Ok(accepted) => accepted,
                    Err(reason_json) => {
                        let _ = c.send(
                            &login::Clientbound::Disconnect(login::Disconnect { reason_json })
                                .encode(),
                        );
                        return Ok(());
                    }
                }
            } else {
                intention
            };
            serve_login(c, intention, handed_off, address, &shared, counted)
        }
        other => Err(format!("unknown intent {other}")),
    }
}

/// Keep the destination of an accepted login or transfer, without proxy or loader data: the
/// host before its first NUL, empty or not, and the port, as the handshake sent them. A memory
/// connection's handshake names its address and port 0, as `Minecraft.doWorldLoad`'s does.
fn login_virtual_host(intention: handshake::Intention) -> VirtualHost {
    let handshake::Intention { host, port, .. } = intention;
    let host = match host.split_once('\0') {
        Some((prefix, _)) => prefix.to_owned(),
        None => host,
    };
    VirtualHost { host, port }
}

fn serve_status(c: &mut Connection, shared: &Shared) -> Result<(), String> {
    let e = |e: sunrise_protocol::Error| e.to_string();
    let mut requested = false;
    loop {
        let (id, payload) = c.recv().map_err(e)?;
        match status::Serverbound::decode(id, &payload).map_err(e)? {
            // ServerStatusPacketListenerImpl: a second request disconnects.
            status::Serverbound::StatusRequest(_) if requested => return Ok(()),
            status::Serverbound::StatusRequest(_) => {
                requested = true;
                let json = shared.status_json();
                c.send(
                    &status::Clientbound::StatusResponse(status::StatusResponse { json }).encode(),
                )
                .map_err(e)?;
            }
            status::Serverbound::PingRequest(p) => {
                c.send(&status::Clientbound::PongResponse(p).encode())
                    .map_err(e)?;
                return Ok(());
            }
            status::Serverbound::Unknown(..) => return Ok(()),
        }
    }
}

/// ServerLoginPacketListenerImpl.getUserName: the name and the address
/// (Connection.getLoggableAddress, `/ip:port` as InetSocketAddress prints it).
fn user_name(name: &str, address: std::net::SocketAddr, log: &super::NetLog) -> String {
    if log.log_ips {
        format!("{name} (/{address})")
    } else {
        format!("{name} (<ip address withheld>)")
    }
}

/// ServerLoginPacketListenerImpl.disconnect: log the reason's text and send
/// it. Returns the text, for the "lost connection" line that follows.
fn refuse(
    c: &mut Connection,
    shared: &Shared,
    thread: &str,
    user: &str,
    reason: &sunrise_core::nbt::Tag,
) -> String {
    let text = shared
        .config
        .log
        .as_ref()
        .map(|log| sunrise_protocol::text::plain(reason, &log.lang))
        .unwrap_or_default();
    if let Some(log) = &shared.config.log {
        (log.write)(thread, "INFO", &format!("Disconnecting {user}: {text}"));
    }
    login_disconnect(c, reason);
    text
}

/// ServerLoginPacketListenerImpl.onDisconnect, once the server thread sees
/// the connection closed: by a refusal, or by the client ("Disconnected").
fn lost(shared: &Shared, user: &str, text: &str) {
    if let Some(log) = &shared.config.log {
        (log.write)(
            "Server thread",
            "INFO",
            &format!("{user} lost connection: {text}"),
        );
    }
}

/// UNIQUE_THREAD_ID: the User Authenticator threads are numbered from 1.
static AUTHENTICATORS: AtomicU32 = AtomicU32::new(0);

/// ServerLoginPacketListenerImpl.handleKey and the User Authenticator
/// thread: check the client's answer to the encryption request, encrypt the
/// connection, and ask the session service whether the player joined with
/// this server's hash. The profile, or the text of the refusal.
fn authenticate(
    c: &mut Connection,
    shared: &Shared,
    online: &super::OnlineMode,
    name: &str,
    address: std::net::SocketAddr,
    user: &str,
) -> Result<Result<(u128, Vec<sunrise_core::profile::AccountProperty>), String>, String> {
    let e = |e: sunrise_protocol::Error| e.to_string();
    let mut challenge = [0u8; 4];
    sunrise_protocol::crypto::random_bytes(&mut challenge).map_err(e)?;
    c.send(
        &login::Clientbound::Hello(login::Hello {
            server_id: String::new(),
            public_key: online.public_der.clone(),
            challenge: challenge.to_vec(),
            should_authenticate: true,
        })
        .encode(),
    )
    .map_err(e)?;
    let (id, payload) = c.recv().map_err(e)?;
    let key = match login::Serverbound::decode(id, &payload).map_err(e)? {
        login::Serverbound::Key(k) => k,
        _ => return Err("Unexpected packet during login".into()),
    };
    // ServerboundKeyPacket.isChallengeValid and getSecretKey.
    let protocol_error = || "Protocol error".to_owned();
    if online.key.decrypt(&key.challenge).ok().as_deref() != Some(&challenge[..]) {
        return Err(protocol_error());
    }
    let secret: [u8; 16] = online
        .key
        .decrypt(&key.key)
        .ok()
        .and_then(|s| s.try_into().ok())
        .ok_or_else(protocol_error)?;
    let digest = server_hash("", &secret, &online.public_der);
    c.enable_encryption(&secret);
    let thread = format!(
        "User Authenticator #{}",
        AUTHENTICATORS.fetch_add(1, Ordering::Relaxed) + 1
    );
    let log = |level: &str, line: &str| {
        if let Some(log) = &shared.config.log {
            (log.write)(&thread, level, line);
        }
    };
    let ip = online.prevent_proxy.then(|| address.ip());
    match (online.verify)(name, &digest, ip) {
        Ok(Some(profile)) => {
            log(
                "INFO",
                &format!("UUID of player {name} is {}", uuid_string(profile.uuid)),
            );
            Ok(Ok((profile.uuid, profile.properties)))
        }
        Ok(None) => {
            let text = refuse(
                c,
                shared,
                &thread,
                user,
                &translatable("multiplayer.disconnect.unverified_username", &[]),
            );
            log(
                "ERROR",
                &format!("Username '{name}' tried to join with an invalid session"),
            );
            Ok(Err(text))
        }
        Err(_) => {
            let text = refuse(
                c,
                shared,
                &thread,
                user,
                &translatable("multiplayer.disconnect.authservers_down", &[]),
            );
            log(
                "ERROR",
                "Couldn't verify username because servers are unavailable",
            );
            Ok(Err(text))
        }
    }
}

fn serve_login(
    mut c: Connection,
    // The accepted intention, after any `player_handshake` rewrite, is the player's virtual host.
    intention: handshake::Intention,
    handed_off: bool,
    address: std::net::SocketAddr,
    shared: &Arc<Shared>,
    counted: Option<super::Counted>,
) -> Result<(), String> {
    let virtual_host = Some(login_virtual_host(intention));
    let e = |e: sunrise_protocol::Error| e.to_string();
    let (id, payload) = c.recv().map_err(e)?;
    let hello = match login::Serverbound::decode(id, &payload).map_err(e)? {
        login::Serverbound::Hello(h) => h,
        _ => return Err("expected a login hello".into()),
    };
    // A peer that left while the server tick decided its handshake may have left a whole
    // Hello behind: its connection is gone before authentication or admission sees it.
    if handed_off && c.reader.peer_closed() {
        return Ok(());
    }
    if !valid_name(&hello.name) {
        // handleHello's validState throws; Connection.exceptionCaught sends the
        // exception as the login disconnect.
        login_disconnect(
            &mut c,
            &translatable(
                "disconnect.genericReason",
                &[
                    "Internal Exception: java.lang.IllegalStateException: Invalid characters in username",
                ],
            ),
        );
        return Ok(());
    }
    let mut name = hello.name.clone();
    let user = shared
        .config
        .log
        .as_ref()
        .map(|log| user_name(&name, address, log))
        .unwrap_or_default();
    // handleHello: online mode authenticates first; offline mode, and the
    // integrated server's own player through memory, derive the profile
    // from the name.
    let online = shared.config.online.as_ref().filter(|_| !c.is_memory());
    // `ServerLoginPacketListenerImpl.handleHello`: the integrated server's own player
    // (the name matches `getSingleplayerProfile`) logs in as that profile — the account's
    // UUID — never as an offline profile made from the name. Other memory logins stay offline.
    // TCP does not get this shortcut; the integrated server reserves the owner's identity.
    let singleplayer = shared
        .config
        .singleplayer_profile
        .as_ref()
        .filter(|(owner_name, _)| c.is_memory() && hello.name.eq_ignore_ascii_case(owner_name))
        .map(|(owner_name, uuid)| (owner_name.clone(), *uuid));
    let (uuid, properties) = match online {
        Some(online) => match authenticate(&mut c, shared, online, &hello.name, address, &user) {
            Ok(Ok(profile)) => profile,
            Ok(Err(refused)) => {
                lost(shared, &user, &refused);
                return Ok(());
            }
            Err(err) => {
                lost(shared, &user, "Disconnected");
                return Err(err);
            }
        },
        None => match singleplayer {
            Some((owner_name, owner_uuid)) => {
                name = owner_name;
                let properties = shared
                    .config
                    .owner_profile
                    .as_ref()
                    .map(|profile| profile.properties().to_vec())
                    .unwrap_or_default();
                (owner_uuid, properties)
            }
            None => (offline_uuid(&hello.name), Vec::new()),
        },
    };
    let Some(conn) = shared.next_id() else {
        return Ok(());
    };
    let (attempt, victims) = match shared.verify_login(conn, address, uuid, &name) {
        Ok(verified) => verified,
        Err(reason) => {
            let text = refuse(&mut c, shared, "Server thread", &user, &reason);
            lost(shared, &user, &text);
            return Ok(());
        }
    };
    // Vanilla enables compression before waiting for the old player to leave.
    let threshold = shared.config.compression_threshold;
    if threshold >= 0 && !c.is_memory() {
        c.send(&login::Clientbound::Compression(login::Compression { threshold }).encode())
            .map_err(e)?;
        c.set_compression(threshold);
    }
    match attempt
        .wait_for_leave(uuid, victims, &c.reader)
        .map_err(|e| e.to_string())?
    {
        LoginWait::Ready => {}
        LoginWait::Gone => return Ok(()),
        LoginWait::Refused(reason) => {
            let text = refuse(&mut c, shared, "Server thread", &user, &reason);
            lost(shared, &user, &text);
            return Ok(());
        }
    }
    // Take the proxy expectation before configuration can outlast it.
    let expected = attempt.take_expectation(uuid);
    let result = login_and_configure(&mut c, shared, uuid, &name, &user, properties);
    match result {
        Ok(Some(parts)) => {
            play(
                c,
                shared,
                parts,
                address,
                counted,
                expected,
                virtual_host,
                attempt,
            );
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(err) => {
            // ServerConfigurationPacketListenerImpl.onDisconnect.
            let profile = format!("{name} ({})", uuid_string(uuid));
            lost(shared, &profile, "Disconnected");
            Err(err)
        }
    }
}

struct Parts {
    sync: Arc<SyncData>,
    payload_transport: Arc<Transport>,
    uuid: u128,
    name: String,
    properties: Vec<sunrise_core::profile::AccountProperty>,
    info: ClientInformation,
    brand: String,
    datapack_offer: Option<Vec<u8>>,
    configured: Option<super::configuration_tasks::Configured>,
    channels: super::config_payloads::EngineChannels,
}

fn login_and_configure(
    c: &mut Connection,
    shared: &Arc<Shared>,
    uuid: u128,
    name: &str,
    user: &str,
    properties: Vec<sunrise_core::profile::AccountProperty>,
) -> Result<Option<Parts>, String> {
    let e = |e: sunrise_protocol::Error| e.to_string();
    // `player_login_profile`: the login's properties, as a mod edits them, go to both login
    // success and the player list.
    let properties =
        super::login_profile::edited(shared.login_profiles.as_ref(), uuid, name, properties);
    c.send(
        &login::Clientbound::LoginFinished(login::LoginFinished {
            profile: login::GameProfile {
                uuid,
                name: name.to_owned(),
                properties: properties.clone(),
            },
            session: uuid,
        })
        .encode(),
    )
    .map_err(e)?;
    let (id, payload) = c.recv().map_err(e)?;
    match login::Serverbound::decode(id, &payload).map_err(e)? {
        login::Serverbound::LoginAcknowledged(_) => {}
        // handleCustomQueryPacket and handleCookieResponse: this server sends no query and no
        // cookie request here, so an answer is unexpected (DISCONNECT_UNEXPECTED_QUERY).
        login::Serverbound::CustomQueryAnswer(_) | login::Serverbound::CookieResponse(_) => {
            let reason = translatable("multiplayer.disconnect.unexpected_query_response", &[]);
            let text = refuse(c, shared, "Server thread", user, &reason);
            lost(shared, user, &text);
            return Ok(None);
        }
        _ => return Err("unexpected packet during login".into()),
    }
    c.reader.set_read_timeout(Some(READ_TIMEOUT)).map_err(e)?;
    // Configuration.
    let payload_transport = Transport::new(
        shared.payload_local.clone(),
        Side::Server,
        crate::lan::PAYLOAD_RECORD_OVERHEAD,
    );
    let mut config_io =
        ConfigIo::new(c, payload_transport.clone(), shared.events.clone()).map_err(e)?;
    let c = &mut config_io;
    let sync_data = shared.sync();
    let sync: &SyncData = &sync_data;
    let send = |c: &mut ConfigIo<'_>, p: cfg::Clientbound| {
        if let cfg::Clientbound::Disconnect(packet) = p {
            c.disconnect(packet.reason);
            return Ok(());
        }
        p.try_encode().and_then(|body| c.send(&body)).map_err(e)
    };
    send(
        c,
        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: {
                let mut w = ::sunrise_core::vanilla_bytes::Writer::new();
                // MinecraftServer.getServerModName: "vanilla" there; a modded
                // server names itself, and Sunrise's says "sunrise", as its client does.
                w.string("sunrise");
                w.data
            },
        }),
    )?;
    // ServerConfigurationPacketListenerImpl.startConfiguration: links, only
    // when there are any (MinecraftServer.serverLinks is empty elsewhere).
    if !shared.config.server_links.is_empty() {
        send(
            c,
            cfg::Clientbound::ServerLinks(cfg::ServerLinks {
                links: shared.config.server_links.clone(),
            }),
        )?;
    }
    send(
        c,
        cfg::Clientbound::UpdateEnabledFeatures(cfg::UpdateEnabledFeatures {
            features: sync.features.clone(),
        }),
    )?;
    let mut payload_negotiation = sunrise_protocol::payload_negotiation::Negotiation::new(
        payload_transport.local.manifest.clone(),
    );
    // Only a mod's declaration opens negotiation before the client is known: with the
    // engine's alone a vanilla client is sent nothing vanilla's server would not send it.
    // A Sunrise client is asked once it names itself, and answers before the barrier at its
    // known-packs reply.
    if payload_transport.local.has_mod_declarations()
        && let Some(control) = payload_negotiation.initial()
    {
        send_payload_control(c, control)?;
    }
    // Sunrise clients announce their list after recognizing our brand, before
    // answering known packs. That reply orders the announcement without a ping.
    let server_mods = sunrise_protocol::mod_list::local();
    let mut client_mods = Vec::new();
    let mut datapack_offer = None;
    let core = KnownPack {
        namespace: CORE_PACK.0.into(),
        id: CORE_PACK.1.into(),
        version: CORE_PACK.2.into(),
    };
    send(
        c,
        cfg::Clientbound::SelectKnownPacks(cfg::SelectKnownPacks {
            packs: vec![core.clone()],
        }),
    )?;
    // Vanilla `CommonListenerCookie` seeds `ClientInformation.createDefault()`, whose skin mask is 0.
    let mut info = ClientInformation {
        model_customisation: 0,
        ..ClientInformation::new(10)
    };
    let mut brand = String::from("vanilla");
    let known_pack = loop {
        let (id, payload) = c.recv().map_err(e)?;
        let Some(packet) = receive_configuration(
            c,
            id,
            &payload,
            &payload_transport,
            &mut payload_negotiation,
        )?
        else {
            continue;
        };
        match packet {
            cfg::Serverbound::ClientInformation(i) => info = i,
            cfg::Serverbound::CustomPayload(p) if p.channel == "minecraft:brand" => {
                brand = sunrise_protocol::buf::Reader::new(&p.data)
                    .string(32767)
                    .unwrap_or(brand);
                if brand == "sunrise" {
                    if let Some(control) = payload_negotiation.require_protocol() {
                        send_payload_control(c, control)?;
                    }
                    send(
                        c,
                        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                            channel: sunrise_protocol::mod_list::CHANNEL.into(),
                            data: sunrise_protocol::mod_list::encode(&server_mods),
                        }),
                    )?;
                }
            }
            cfg::Serverbound::CustomPayload(p)
                if p.channel == sunrise_protocol::mod_list::CHANNEL =>
            {
                match sunrise_protocol::mod_list::decode(&p.data) {
                    Ok(list) => client_mods = list,
                    Err(error) => {
                        let text = mod_list_unreadable(&error);
                        let reason = super::data::component_nbt(&text.component());
                        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
                        lost(
                            shared,
                            &format!("{name} ({})", uuid_string(uuid)),
                            &text.plain(),
                        );
                        return Ok(None);
                    }
                }
            }
            cfg::Serverbound::CustomPayload(p)
                if p.channel == crate::datapack_net::OFFER_CHANNEL =>
            {
                datapack_offer = Some(p.data);
            }
            cfg::Serverbound::SelectKnownPacks(p) => {
                // A Sunrise client's Offer answers this server's Query (sent on its
                // brand) or Offer (sent on its own Query), both after the known
                // packs, so its pack reply may come first: a ping orders the Offer
                // before the pong.
                if brand == "sunrise" && payload_negotiation.accepted().is_none() {
                    await_payload_answer(
                        c,
                        &payload_transport,
                        &mut payload_negotiation,
                        &mut info,
                    )?;
                }
                let admission = payload_negotiation
                    .finish_without_offer()
                    .map_err(|e| e.to_string())
                    .and_then(|()| {
                        if payload_transport.epoch().is_some() {
                            return Ok(());
                        }
                        let kind = if payload_negotiation.peer_negotiated() {
                            mod_api::ConnectionType::Sunrise
                        } else {
                            mod_api::ConnectionType::Other
                        };
                        payload_transport
                            .accept_peer(payload_negotiation.accepted().unwrap_or_default(), kind)
                    });
                if let Err(error) = admission {
                    return Err(payload_disconnect(c, error));
                }
                break p.packs == vec![core.clone()];
            }
            _ => {}
        }
    };
    // A Sunrise client hears that this server runs its mods' quiet commands
    // (sunrise_protocol::quiet); a vanilla one is told nothing.
    if brand == "sunrise" {
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: sunrise_protocol::quiet::CHANNEL.into(),
                data: Vec::new(),
            }),
        )?;
        // Advertise private custom-book sync to Sunrise clients only.
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: sunrise_protocol::custom_book::CHANNEL.into(),
                data: sunrise_protocol::custom_book::CAPABILITY.to_vec(),
            }),
        )?;
        c.ask_viewed_levels().map_err(e)?;
        c.ask_menu_extra_rev().map_err(e)?;
    }
    // And how far it samples far terrain for it (crate::lod_net).
    if brand == "sunrise" && shared.config.lod_distance > 0 {
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: crate::lod_net::CHANNEL.into(),
                data: crate::lod_net::Offer::new(shared.config.lod_distance).encode(),
            }),
        )?;
    }
    let difference = sunrise_protocol::mod_list::compare(&server_mods, &client_mods);
    if !difference.is_empty() {
        let text = mod_mismatch(&difference);
        let reason = super::data::component_nbt(&text.component());
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        lost(
            shared,
            &format!("{name} ({})", uuid_string(uuid)),
            &text.plain(),
        );
        return Ok(None);
    }
    // Custom component and statistic IDs need Sunrise's registry check.
    // Operators may require Sunrise clients without either extension.
    if brand != "sunrise"
        && (shared.config.sunrise_clients_only || crate::content_identity::requires_sunrise())
    {
        // The clients-only text is translatable, so a Sunrise client reads it in its own
        // language; its fallback is the readable English the console logs. The console resolves
        // it in the server's language, as vanilla's `Component.getString` does.
        let (reason, text) = if shared.config.sunrise_clients_only {
            let text = shared.config.clients_only_reason.text();
            let reason = super::data::component_nbt(&text.component());
            let text = match &shared.config.log {
                Some(log) => sunrise_protocol::text::plain(&reason, &log.lang),
                None => text.plain(),
            };
            (reason, text)
        } else {
            (
                sunrise_core::nbt::Tag::String(sunrise_core::nbt::JavaString::from(
                    crate::content_identity::MISMATCH,
                )),
                crate::content_identity::MISMATCH.to_owned(),
            )
        };
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        if let Some(log) = &shared.config.log {
            let line =
                format!("Disconnecting {name}: its client is \"{brand}\", not Sunrise ({text})");
            (log.write)("Server thread", "INFO", &line);
        }
        lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
        return Ok(None);
    }
    if brand == "sunrise"
        && let Some(hash) = sync.content_identity
    {
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: crate::content_identity::CHANNEL.into(),
                data: hash.to_vec(),
            }),
        )?;
        send(c, cfg::Clientbound::Ping(cfg::Ping { id: 0 }))?;
        let mut content_match = false;
        loop {
            let (id, payload) = c.recv().map_err(e)?;
            let Some(packet) = receive_configuration(
                c,
                id,
                &payload,
                &payload_transport,
                &mut payload_negotiation,
            )?
            else {
                continue;
            };
            match packet {
                cfg::Serverbound::CustomPayload(p)
                    if p.channel == crate::content_identity::CHANNEL =>
                {
                    content_match = crate::content_identity::decode_payload(&p.data)
                        .map_err(|error| error.to_string())?
                        == Some(hash);
                }
                cfg::Serverbound::Pong(p) if p.id == 0 => break,
                cfg::Serverbound::ClientInformation(i) => info = i,
                _ => {}
            }
        }
        if !content_match {
            let reason = sunrise_core::nbt::Tag::String(sunrise_core::nbt::JavaString::from(
                crate::content_identity::MISMATCH,
            ));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(
                shared,
                &format!("{name} ({})", uuid_string(uuid)),
                crate::content_identity::MISMATCH,
            );
            return Ok(None);
        }
    }
    // The mods' datapack registries this client has, or the reason it cannot play (#811).
    match crate::datapack_net::server_step(brand == "sunrise", datapack_offer.as_deref()) {
        crate::datapack_net::Step::Nothing => {}
        crate::datapack_net::Step::Send(data) => {
            for data in crate::datapack_net::chunks(&data)? {
                send(
                    c,
                    cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: crate::datapack_net::CHANNEL.into(),
                        data,
                    }),
                )?;
            }
        }
        crate::datapack_net::Step::Refuse(text) => {
            let reason =
                sunrise_core::nbt::Tag::String(sunrise_core::nbt::JavaString::from(text.as_str()));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
            return Ok(None);
        }
    }
    // Mod-declared sync(true) static custom registries (ConfigurationInitialization:38-41:
    // skipped on in-process single-player memory connections; LAN guests still sync).
    if let Some(data) = crate::custom_registry_net::server_payload(
        &shared.custom_registries,
        brand == "sunrise",
        c.is_memory(),
    )? {
        for data in crate::custom_registry_net::chunks(&data)? {
            send(
                c,
                cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: crate::custom_registry_net::CHANNEL.into(),
                    data,
                }),
            )?;
        }
    }
    // Synced registry data maps negotiation (`RegistryDataMapNegotiation.run:36-66`):
    // require both directions of the configuration exchange and the play sync channel to be
    // negotiated on the payload transport; otherwise refuse when mandatory maps exist or skip
    // on optional-only servers so a peer never negotiates a required map without play delivery.
    let has_data_map_negotiation = payload_transport.epoch().is_some_and(|epoch| {
        let config = sunrise_protocol::payload_negotiation::Phase::Configuration;
        let play = sunrise_protocol::payload_negotiation::Phase::Play;
        epoch
            .peer
            .engine_sends(config, crate::data_map_net::KNOWN_CHANNEL)
            && epoch
                .peer
                .engine_receives(config, crate::data_map_net::KNOWN_REPLY_CHANNEL)
            && epoch
                .peer
                .engine_sends(play, crate::data_map_net::SYNC_CHANNEL)
    });
    if !has_data_map_negotiation {
        if let Some(text) = crate::data_map_net::refuse_vanilla_reason(&shared.data_maps_known) {
            let reason =
                sunrise_core::nbt::Tag::String(sunrise_core::nbt::JavaString::from(text.as_str()));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
            return Ok(None);
        }
    } else {
        let data = crate::data_map_net::encode_known(shared.data_maps_known.entries())?;
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: crate::data_map_net::KNOWN_CHANNEL.into(),
                data,
            }),
        )?;
        if let Some(text) = await_data_maps_reply(
            c,
            &shared.data_maps_known,
            &mut info,
            &payload_transport,
            &mut payload_negotiation,
        )? {
            let reason =
                sunrise_core::nbt::Tag::String(sunrise_core::nbt::JavaString::from(text.as_str()));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
            return Ok(None);
        }
    }
    for packet in
        sync.registry_packets_for_peer(known_pack, &shared.config.levels, brand == "sunrise")
    {
        send(c, cfg::Clientbound::RegistryData(packet))?;
    }
    send(c, cfg::Clientbound::UpdateTags(sync.tags_for_brand(&brand)))?;
    // addOptionalTasks: the code of conduct task comes first.
    if let Some(text) =
        super::code_of_conduct::pick(&shared.config.code_of_conducts, &info.language)
    {
        accept_code_of_conduct(
            c,
            text,
            &mut info,
            &payload_transport,
            &mut payload_negotiation,
        )?;
    }
    if let Some(pack) = &shared.config.resource_pack
        && let Some(rejected) = offer_pack(
            c,
            pack,
            &mut info,
            &payload_transport,
            &mut payload_negotiation,
        )?
    {
        let (reason, text) = pack_rejected(shared, name, rejected);
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
        return Ok(None);
    }
    let configured = configuration_tasks::configure(
        c,
        shared,
        uuid,
        name,
        &mut info,
        &payload_transport,
        &mut payload_negotiation,
    )?;
    if let Some(epoch) = payload_transport.epoch()
        && !epoch.wait_main()
    {
        return Err("configuration payload epoch ended".into());
    }
    send(c, cfg::Clientbound::FinishConfiguration(Empty))?;
    loop {
        let (id, payload) = c.recv().map_err(e)?;
        let Some(packet) = receive_configuration(
            c,
            id,
            &payload,
            &payload_transport,
            &mut payload_negotiation,
        )?
        else {
            continue;
        };
        match packet {
            cfg::Serverbound::FinishConfiguration(_) => break,
            cfg::Serverbound::ClientInformation(i) => info = i,
            _ => {}
        }
    }
    payload_transport.finish_configuration()?;
    let channels = std::mem::take(&mut c.channels);
    c.finish()?;
    Ok(Some(Parts {
        sync: sync_data,
        channels,
        payload_transport,
        uuid,
        name: name.to_owned(),
        properties,
        info,
        brand,
        datapack_offer,
        configured,
    }))
}

fn payload_control_body(
    control: sunrise_protocol::payload_negotiation::Control,
) -> Result<Vec<u8>, String> {
    Ok(cfg::Clientbound::CustomPayload(cfg::CustomPayload {
        channel: sunrise_protocol::payload_negotiation::CHANNEL.into(),
        data: control.encode().map_err(|e| e.to_string())?,
    })
    .encode())
}

fn send_payload_control(
    c: &mut ConfigIo<'_>,
    control: sunrise_protocol::payload_negotiation::Control,
) -> Result<(), String> {
    c.send(&payload_control_body(control)?)
        .map_err(|e| e.to_string())
}

/// The configuration ping that orders a Sunrise client's payload Offer before
/// its pong (the content identity check pings with 0 later).
const PAYLOAD_ANSWER_PING: i32 = 1;

/// Read on until the client's Offer froze the negotiation, or its pong came: a client
/// reads in order, so an answer to what it was sent on `sunrise:payloads` comes before
/// the pong, and a pong without one is a client that does not negotiate. A pong after
/// the Offer is read later with the configuration's other packets.
fn await_payload_answer(
    c: &mut ConfigIo<'_>,
    transport: &Transport,
    negotiation: &mut sunrise_protocol::payload_negotiation::Negotiation,
    info: &mut ClientInformation,
) -> Result<(), String> {
    c.send(
        &cfg::Clientbound::Ping(cfg::Ping {
            id: PAYLOAD_ANSWER_PING,
        })
        .encode(),
    )
    .map_err(|e| e.to_string())?;
    while negotiation.accepted().is_none() {
        let (id, payload) = c.recv().map_err(|e| e.to_string())?;
        match receive_configuration(c, id, &payload, transport, negotiation)? {
            Some(cfg::Serverbound::Pong(p)) if p.id == PAYLOAD_ANSWER_PING => break,
            Some(cfg::Serverbound::ClientInformation(i)) => *info = i,
            _ => {}
        }
    }
    Ok(())
}
/// Wait for a channel-capable peer's negotiated `sunrise:data_map_known_reply`, then verify
/// the reply covers every server-mandatory map (`RegistryManager.handleKnownDataMapsReply`).
/// Only commits `c.channels.known_data_maps` once the reply decodes and passes validation.
fn await_data_maps_reply(
    c: &mut ConfigIo<'_>,
    server_known: &crate::data_map_net::LocalDataMaps,
    info: &mut ClientInformation,
    transport: &Transport,
    negotiation: &mut sunrise_protocol::payload_negotiation::Negotiation,
) -> Result<Option<String>, String> {
    loop {
        let (id, payload) = c.recv().map_err(|e| e.to_string())?;
        match receive_configuration(c, id, &payload, transport, negotiation)? {
            Some(cfg::Serverbound::FinishConfiguration(_)) => {
                return Err("Unexpected configuration task".to_owned());
            }
            Some(cfg::Serverbound::ClientInformation(i)) => *info = i,
            Some(cfg::Serverbound::CustomPayload(p))
                if p.channel == crate::data_map_net::KNOWN_REPLY_CHANNEL =>
            {
                let reply = match crate::data_map_net::decode_known_reply(&p.data) {
                    Ok(reply) => reply,
                    Err(error) => {
                        c.disconnect(sunrise_core::nbt::Tag::String(error.as_str().into()));
                        return Err(error);
                    }
                };
                if let Err(reason) =
                    crate::data_map_net::validate_client_reply(server_known, &reply)
                {
                    return Ok(Some(reason));
                }
                c.channels.known_data_maps = Some(reply);
                return Ok(None);
            }
            _ => {}
        }
    }
}
fn payload_disconnect(c: &mut ConfigIo<'_>, error: String) -> String {
    let reason = sunrise_core::nbt::Tag::String(error.as_str().into());
    c.disconnect(reason);
    error
}

/// Decode a packet and consume its transport metadata in every configuration receive loop,
/// replying through `reply`. None when the packet was that metadata.
fn negotiate_payloads(
    id: i32,
    bytes: &[u8],
    transport: &Transport,
    negotiation: &mut sunrise_protocol::payload_negotiation::Negotiation,
    reply: impl FnOnce(sunrise_protocol::payload_negotiation::Control) -> Result<(), String>,
) -> Result<Option<cfg::Serverbound>, String> {
    let packet = cfg::Serverbound::decode_with_payload_codecs(id, bytes, &transport.local.codecs)
        .map_err(|e| e.to_string())?;
    if let cfg::Serverbound::CustomPayload(payload) = &packet
        && payload.channel == sunrise_protocol::payload_negotiation::CHANNEL
    {
        let control = sunrise_protocol::payload_negotiation::Control::decode(&payload.data)
            .and_then(|control| negotiation.receive(control))
            .map_err(|e| e.to_string())?;
        if let Some(control) = control {
            reply(control)?;
        }
        if let Some(accepted) = negotiation.accepted() {
            transport.accept_peer(accepted, mod_api::ConnectionType::Sunrise)?;
        }
        return Ok(None);
    }
    Ok(Some(packet))
}

/// A custom payload goes to `application`, which gives it back unless it took it.
fn take_application(
    packet: Option<cfg::Serverbound>,
    application: impl FnOnce(cfg::CustomPayload) -> Result<Option<cfg::CustomPayload>, String>,
) -> Result<Option<cfg::Serverbound>, String> {
    match packet {
        Some(cfg::Serverbound::CustomPayload(payload)) => {
            application(payload).map(|payload| payload.map(cfg::Serverbound::CustomPayload))
        }
        packet => Ok(packet),
    }
}

fn receive_configuration(
    c: &mut ConfigIo<'_>,
    id: i32,
    bytes: &[u8],
    transport: &Transport,
    negotiation: &mut sunrise_protocol::payload_negotiation::Negotiation,
) -> Result<Option<cfg::Serverbound>, String> {
    // A reply the writer refused is not answered with a disconnect through that writer.
    let mut unsent = false;
    let packet = negotiate_payloads(id, bytes, transport, negotiation, |control| {
        send_payload_control(c, control).inspect_err(|_| unsent = true)
    })
    .map_err(|e| if unsent { e } else { payload_disconnect(c, e) })?;
    take_application(packet, |payload| c.application(payload))
}

/// Read packets from `next` until `answer` has a result.
fn answer_configuration<T>(
    mut next: impl FnMut() -> Result<Option<cfg::Serverbound>, String>,
    mut answer: impl FnMut(Result<cfg::Serverbound, String>) -> Option<Result<T, String>>,
) -> Result<T, String> {
    loop {
        let packet = match next() {
            Ok(Some(packet)) => Ok(packet),
            Ok(None) => continue,
            Err(e) => Err(e),
        };
        if let Some(result) = answer(packet) {
            return result;
        }
    }
}

/// ServerboundResourcePackPacket.Action.DECLINED.
const PACK_DECLINED: i32 = 1;

fn mod_mismatch(difference: &sunrise_protocol::mod_list::Difference) -> crate::text::Text {
    use crate::{lang::Language, text::Text};
    // Vanilla has no Sunrise keys. Keep English fallbacks on the wire, while a
    // Sunrise client resolves each component in its own selected language.
    let english = Language::load(&[], crate::lang::DEFAULT);
    let translated = |key: &str, args: &[Text]| {
        Text::translate_with_fallback(key, english.get(key).unwrap(), args)
    };
    let mut text = translated("sunrise.mods.mismatch", &[]);
    for (key, names) in [
        ("sunrise.mods.missing", &difference.missing),
        ("sunrise.mods.extra", &difference.extra),
    ] {
        if !names.is_empty() {
            text = text
                .append("\n")
                .append(translated(key, &[Text::literal(names.join("\n"))]));
        }
    }
    for id in &difference.runtime {
        text = text
            .append("\n")
            .append(translated("sunrise.mods.runtime", &[Text::literal(id)]));
    }
    for changed in &difference.changed {
        text = text.append("\n").append(translated(
            "sunrise.mods.version",
            &[
                Text::literal(&changed.id),
                Text::literal(&changed.server),
                Text::literal(&changed.client),
            ],
        ));
    }
    text
}

/// A mod list that breaks a cap is refused whole, never compared in part or
/// read as empty: like a mismatch, the reason reaches the client as a
/// configuration disconnect naming the decode error, and the join never
/// reaches play.
fn mod_list_unreadable(error: &sunrise_protocol::Error) -> crate::text::Text {
    use crate::{lang::Language, text::Text};
    let english = Language::load(&[], crate::lang::DEFAULT);
    Text::translate_with_fallback(
        "sunrise.mods.unreadable",
        english.get("sunrise.mods.unreadable").unwrap(),
        &[Text::literal(error.to_string())],
    )
}

/// ServerCommonPacketListenerImpl.handleResourcePackResponse: a player who
/// declined the required pack is disconnected. The reason and its text.
fn pack_rejected(shared: &Shared, name: &str, pack: u128) -> (sunrise_core::nbt::Tag, String) {
    let reason = translatable("multiplayer.requiredTexturePrompt.disconnect", &[]);
    let Some(log) = &shared.config.log else {
        return (reason, String::new());
    };
    let line = format!(
        "Disconnecting {name} due to resource pack {} rejection",
        uuid_string(pack)
    );
    (log.write)("Server thread", "INFO", &line);
    let text = sunrise_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

/// RateKickingConnection: a player whose packets a second passed rate-limit
/// is disconnected ("disconnect.exceeded_packet_rate") with a WARN, as
/// vanilla's kick logs it.
/// The kick for a client whose packets wait past [`Undrained`]'s caps: the same message as the
/// hub's own inbox check, and a line in the log.
fn undrained_exceeded(shared: &Shared, name: &str) -> (sunrise_core::nbt::Tag, String) {
    let reason = translatable("disconnect.exceeded_packet_rate", &[]);
    let Some(log) = &shared.config.log else {
        return (reason, String::new());
    };
    let line =
        format!("{name} sent more packets than the server handles before its tick took them");
    (log.write)("Server thread", "WARN", &line);
    let text = sunrise_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

fn rate_exceeded(shared: &Shared, average: f32) -> (sunrise_core::nbt::Tag, String) {
    let reason = translatable("disconnect.exceeded_packet_rate", &[]);
    let Some(log) = &shared.config.log else {
        return (reason, String::new());
    };
    let line = format!(
        "Player exceeded rate-limit (sent {} packets per second)",
        sunrise_core::java_number::float_to_string(average)
    );
    (log.write)("Server thread", "WARN", &line);
    let text = sunrise_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

/// ServerResourcePackConfigurationTask: offer the server's pack, then wait
/// for the client's final answer (`Action.isTerminal`: anything but
/// ACCEPTED or DOWNLOADED). The player may take a while to answer the
/// prompt, so the connection is kept alive meanwhile, as
/// ServerConfigurationPacketListenerImpl.tick does. The id of a required
/// pack the client declined, which disconnects it.
fn offer_pack(
    c: &mut ConfigIo<'_>,
    pack: &crate::server::properties::ResourcePackInfo,
    info: &mut ClientInformation,
    transport: &Transport,
    negotiation: &mut sunrise_protocol::payload_negotiation::Negotiation,
) -> Result<Option<u128>, String> {
    let e = |e: sunrise_protocol::Error| e.to_string();
    let push = cfg::ResourcePackPush {
        id: pack.id,
        url: pack.url.clone(),
        hash: pack.hash.clone(),
        required: pack.required,
        prompt: pack.prompt.as_ref().map(component_tag),
    };
    c.send(&cfg::Clientbound::ResourcePackPush(push).encode())
        .map_err(e)?;
    wait_alive(c, transport, negotiation, |packet| match packet {
        Ok(cfg::Serverbound::ResourcePack(r)) if !matches!(r.action, 3 | 4) => {
            let rejected = r.action == PACK_DECLINED && pack.required;
            Some(Ok(rejected.then_some(r.id)))
        }
        Ok(cfg::Serverbound::ClientInformation(i)) => {
            *info = i;
            None
        }
        Ok(_) => None,
        Err(err) => Some(Err(err)),
    })
}

/// ServerCodeOfConductConfigurationTask: send the text, then wait for
/// ServerboundAcceptCodeOfConductPacket (`handleAcceptCodeOfConduct`),
/// keeping the connection alive while the player reads. Finishing the
/// configuration first is `finishCurrentTask` of the wrong task type, an
/// error that drops the connection.
fn accept_code_of_conduct(
    c: &mut ConfigIo<'_>,
    text: &str,
    info: &mut ClientInformation,
    transport: &Transport,
    negotiation: &mut sunrise_protocol::payload_negotiation::Negotiation,
) -> Result<(), String> {
    let e = |e: sunrise_protocol::Error| e.to_string();
    c.send(&cfg::Clientbound::CodeOfConduct(cfg::CodeOfConduct { text: text.into() }).encode())
        .map_err(e)?;
    wait_alive(c, transport, negotiation, |packet| match packet {
        Ok(cfg::Serverbound::AcceptCodeOfConduct(_)) => Some(Ok(())),
        Ok(cfg::Serverbound::FinishConfiguration(_)) => {
            Some(Err("Unexpected configuration task".to_owned()))
        }
        Ok(cfg::Serverbound::ClientInformation(i)) => {
            *info = i;
            None
        }
        Ok(_) => None,
        Err(err) => Some(Err(err)),
    })
}

/// Read configuration packets until `answer` has a result, sending a
/// keep-alive every `KEEP_ALIVE_EVERY` meanwhile
/// (ServerConfigurationPacketListenerImpl.tick).
fn wait_alive<T>(
    c: &mut ConfigIo<'_>,
    transport: &Transport,
    negotiation: &mut sunrise_protocol::payload_negotiation::Negotiation,
    answer: impl FnMut(Result<cfg::Serverbound, String>) -> Option<Result<T, String>>,
) -> Result<T, String> {
    if let Some(sender) = c.sender.clone() {
        return std::thread::scope(|scope| {
            let (stop, stopped) = channel::<()>();
            scope.spawn(move || {
                let start = Instant::now();
                while stopped.recv_timeout(KEEP_ALIVE_EVERY) == Err(RecvTimeoutError::Timeout) {
                    let id = i64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                    if sender
                        .send_packet(&cfg::Clientbound::KeepAlive(cfg::KeepAlive { id }).encode())
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let result = answer_configuration(
                || {
                    let (id, payload) = c.recv().map_err(|e| e.to_string())?;
                    receive_configuration(c, id, &payload, transport, negotiation)
                },
                answer,
            );
            drop(stop);
            result
        });
    }
    // The engine's channels live on ConfigIo, which the wait below borrows as a plain connection.
    let mut channels = std::mem::take(&mut c.channels);
    let result = {
        let connection = &mut **c;
        let writer = Mutex::new(&mut connection.writer);
        std::thread::scope(|scope| {
            let (stop, stopped) = channel::<()>();
            let keep_writer = &writer;
            scope.spawn(move || {
                let start = Instant::now();
                while stopped.recv_timeout(KEEP_ALIVE_EVERY) == Err(RecvTimeoutError::Timeout) {
                    let id = i64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                    let keep_alive = cfg::Clientbound::KeepAlive(cfg::KeepAlive { id });
                    if keep_writer
                        .lock()
                        .unwrap()
                        .send(&keep_alive.encode())
                        .is_err()
                    {
                        break;
                    }
                }
            });
            // Every error ends the wait, and the disconnect follows once the keep-alive stopped.
            let result = answer_configuration(
                || {
                    let (id, payload) = connection.reader.recv().map_err(|e| e.to_string())?;
                    let packet =
                        negotiate_payloads(id, &payload, transport, negotiation, |control| {
                            writer
                                .lock()
                                .unwrap()
                                .send(&payload_control_body(control)?)
                                .map_err(|e| e.to_string())
                        })?;
                    take_application(packet, |payload| {
                        Ok((!channels.receive(&payload)?).then_some(payload))
                    })
                },
                answer,
            );
            drop(stop);
            result
        })
    };
    c.channels = channels;
    result.map_err(|error| payload_disconnect(c, error))
}

fn play(
    mut c: Connection,
    shared: &Arc<Shared>,
    parts: Parts,
    address: std::net::SocketAddr,
    counted: Option<super::Counted>,
    expected: bool,
    virtual_host: Option<VirtualHost>,
    attempt: LoginAttempt,
) {
    let conn = attempt.conn;
    #[cfg(feature = "net-trace")]
    let capture = match shared.open_capture(conn, &parts.name) {
        super::CaptureAdmission::Disabled => None,
        super::CaptureAdmission::Opened(clock, writer) => Some((clock, writer)),
        super::CaptureAdmission::Sealed => {
            return;
        }
    };
    shared.entered_play();
    let pending = Arc::new(AtomicUsize::new(0));
    let outbox = match io_pool::Outbox::new(pending.clone(), !c.is_memory()) {
        Ok(outbox) => outbox,
        Err(e) => {
            log::warn!("[lan] {e}");
            #[cfg(feature = "net-trace")]
            if let Some((_, capture)) = capture {
                capture.close(Some("outbox_failed"));
            }
            return;
        }
    };
    if let Some(queue) = parts
        .payload_transport
        .connection
        .as_ref()
        .and_then(|connection| connection.droppable())
    {
        outbox.attach_droppable(queue.clone());
    }
    #[cfg(feature = "net-trace")]
    if let Some((clock, capture)) = capture {
        outbox.attach_capture(clock, capture);
    }
    let latency = Arc::new(AtomicI32::new(0));
    let watch = Arc::new(KeepAliveWatch {
        start: Instant::now(),
        alive: Arc::new(AtomicI64::new(-1)),
    });
    let undrained = Arc::<Undrained>::default();
    let sender = PlayerSender {
        undrained: undrained.clone(),
        pending,
        cap: io_pool::PENDING_CAP,
        held: Arc::default(),
        framing: c.writer.framing(),
        incarnation: outbox.incarnation(),
        to: To::Pool(outbox.clone(), watch.clone()),
        wire: Some(c.reader.counters.clone()),
        payload_transport: parts.payload_transport.clone(),
        virtual_host: virtual_host.map(Arc::new),
        datapack_offer: parts.datapack_offer.map(Into::into),
        known_data_maps: parts.channels.known_data_maps.map(Arc::new),
        config_sync_generation: parts.sync.generation,
        announced: parts.channels.announced.clone().unwrap_or_default(),
        viewed_levels: parts.channels.viewed_levels.answer(),
        menu_extra_rev: parts.channels.menu_extra_rev.revision(),
    };
    let required_pack = shared
        .config
        .resource_pack
        .as_ref()
        .is_some_and(|p| p.required);
    // One output for this physical connection: every delivery clones the `Arc`.
    let payload_endpoint = crate::raw_payloads::Endpoint::shared_server(Arc::new(sender.clone()));
    let session = PlayConn {
        sync: parts.sync,
        payload_sender: sender.clone(),
        payload_endpoint,
        payload_transport: parts.payload_transport,
        conn,
        shared: shared.clone(),
        login_attempt: Some(attempt),
        name: parts.name.clone(),
        required_pack,
        rate: PacketRate::new(shared.config.rate_limit, Instant::now()),
        latency: latency.clone(),
        sent_at: None,
        next_keep_alive: watch.start + KEEP_ALIVE_EVERY,
        watch,
        counted,
        undrained,
        deferred: VecDeque::new(),
        deferred_bytes: 0,
        deferred_limit: MAX_DEFERRED_BYTES,
        ingress_closed: false,
    };
    let joined = Joined {
        conn,
        uuid: parts.uuid,
        name: parts.name,
        properties: parts.properties,
        info: parts.info,
        brand: parts.brand,
        sender,
        latency,
        address,
        expected,
    };
    let mut session = Box::new(session);
    let published = {
        let _admission = shared.admission.lock().unwrap();
        (!shared.is_stopping()).then(|| {
            shared
                .events
                .send(NetEvent::Joined(Box::new(joined), parts.configured))
        })
    };
    if !matches!(published, Some(Ok(()))) {
        let (reason, left) = match published {
            Some(Err(refused)) if refused.reason == Refusal::Pressure => {
                (Some("multiplayer.disconnect.generic"), refused.to_string())
            }
            None => (Some(SHUTDOWN), "server closed".to_owned()),
            _ => (None, "server closed".to_owned()),
        };
        if let Some(reason) = reason {
            let _ = c.send(
                &play::Clientbound::Disconnect(cfg::Disconnect {
                    reason: translatable(reason, &[]),
                })
                .encode(),
            );
        }
        session.left(left);
        #[cfg(feature = "net-trace")]
        if let Some(capture) = outbox.take_capture() {
            capture.close(None);
        }
        session.closed();
        return;
    }
    #[cfg(feature = "net-trace")]
    if shared.capture_sealed() {
        session.left("server closed".to_owned());
        if let Some(capture) = outbox.take_capture() {
            capture.close(None);
        }
        session.closed();
        return;
    }
    let (socket, reader, writer) = c.detach();
    io_pool::adopt(socket, (reader, writer), outbox, session, READ_TIMEOUT);
}

/// A player's play state on its network thread.
struct PlayConn {
    sync: Arc<SyncData>,
    payload_sender: PlayerSender,
    /// The one output this physical connection shares with its deliveries.
    payload_endpoint: crate::raw_payloads::Endpoint,
    payload_transport: Arc<Transport>,
    conn: u32,
    shared: Arc<Shared>,
    login_attempt: Option<LoginAttempt>,
    name: String,
    required_pack: bool,
    rate: Option<PacketRate>,
    watch: Arc<KeepAliveWatch>,
    /// Smoothed keep-alive round trip in milliseconds.
    latency: Arc<AtomicI32>,
    /// The keep-alive waiting for its answer, and when it was sent.
    sent_at: Option<(i64, Instant)>,
    next_keep_alive: Instant,
    /// The connection's place among the server's, given back once closed.
    counted: Option<super::Counted>,
    /// Shared with the player's [`PlayerSender`]: what the hub hasn't taken yet.
    undrained: Arc<Undrained>,
    /// What the hub's full incoming queue held back, in arrival order.
    deferred: VecDeque<Deferred>,
    deferred_bytes: usize,
    /// [`MAX_DEFERRED_BYTES`] outside tests.
    deferred_limit: usize,
    /// The hub's incoming queue is gone: the server is stopping.
    ingress_closed: bool,
}

/// The charged bytes one connection may hold back while the hub's incoming queue is full.
const MAX_DEFERRED_BYTES: usize = 8 << 20;

/// One thing a play connection holds back while the hub's incoming queue is full.
enum Deferred {
    /// A packet event and its charge.
    Event(NetEvent, usize),
    /// A payload, bounded by the connection's own ingress credit; a refused root keeps its turn.
    Payload(crate::raw_payloads::Incoming),
}

impl PlayConn {
    /// Publish held-back events in order until the queue refuses one; `false` once it is closed.
    fn flush_deferred(&mut self) -> bool {
        loop {
            // A packet waits for older payloads queued on the connection, which keeps their order.
            if matches!(self.deferred.front(), Some(Deferred::Event(..)))
                && !self.drain_pending_payloads()
            {
                return true;
            }
            let Some(next) = self.deferred.pop_front() else {
                return true;
            };
            match next {
                Deferred::Event(mut event, charge) => {
                    if !self.hold_turn_for_follower(&mut event) {
                        self.deferred.push_front(Deferred::Event(event, charge));
                        return true;
                    }
                    match self.shared.events.send(event) {
                        Ok(()) => self.deferred_bytes -= charge,
                        Err(Refused {
                            reason: Refusal::Pressure,
                            mut value,
                        }) => {
                            if let NetEvent::Packet(.., turn) = &mut value {
                                *turn = None;
                            }
                            self.deferred.push_front(Deferred::Event(value, charge));
                            return true;
                        }
                        Err(Refused {
                            reason: Refusal::Closed,
                            ..
                        }) => {
                            self.ingress_closed = true;
                            self.clear_deferred();
                            return false;
                        }
                    }
                }
                Deferred::Payload(incoming) => {
                    if let Some(held) = self.dispatch_payload(incoming) {
                        self.deferred.push_front(Deferred::Payload(held));
                        return true;
                    }
                }
            }
        }
    }
    /// Every flushed deferred packet holds its own gameplay barrier; `false` while older payloads wait.
    fn hold_turn_for_follower(&self, event: &mut NetEvent) -> bool {
        let NetEvent::Packet(.., turn) = event else {
            return true;
        };
        if turn.is_some() {
            return true;
        }
        let Some(connection) = self.payload_transport.connection.as_ref() else {
            return true;
        };
        *turn = connection.hold_turn();
        turn.is_some()
    }
    /// Hold back `event` behind the others, or `false` (dropping them all) past the limit.
    fn defer(&mut self, event: NetEvent) -> bool {
        let charge = self.shared.events.charge_of(&event);
        match self.deferred_bytes.checked_add(charge) {
            Some(total) if total <= self.deferred_limit => {
                self.deferred.push_back(Deferred::Event(event, charge));
                self.deferred_bytes = total;
                true
            }
            _ => {
                self.clear_deferred();
                false
            }
        }
    }
    fn clear_deferred(&mut self) {
        self.deferred.clear();
        self.deferred_bytes = 0;
    }
    fn payloads_pending(&self) -> bool {
        self.payload_transport
            .connection
            .as_ref()
            .is_some_and(|connection| connection.payloads_pending())
    }
    /// Dispatch the connection's queued payloads, older than all held back; `true` once none wait.
    fn drain_pending_payloads(&mut self) -> bool {
        if self.payloads_pending()
            && let Some(held) = crate::raw_payloads::dispatch_pending_server(
                &self.payload_endpoint,
                &self.payload_queue(),
            )
        {
            self.deferred.push_front(Deferred::Payload(held));
            return false;
        }
        !self.payloads_pending()
    }
    /// A received payload: behind held-back events it waits its turn with them.
    fn receive_payload(&mut self, incoming: crate::raw_payloads::Incoming) {
        let incoming = if self.deferred.is_empty() {
            match self.dispatch_payload(incoming) {
                Some(held) => held,
                None => return,
            }
        } else {
            incoming
        };
        self.deferred.push_back(Deferred::Payload(incoming));
    }
    /// Dispatch a payload now, or get back the main root the full queue refused.
    fn dispatch_payload(
        &self,
        incoming: crate::raw_payloads::Incoming,
    ) -> Option<crate::raw_payloads::Incoming> {
        crate::raw_payloads::dispatch_server(
            incoming,
            self.payload_endpoint.clone(),
            self.payload_queue(),
        )
    }
    fn payload_queue(&self) -> crate::raw_payloads::ServerQueue<NetEvent> {
        crate::raw_payloads::ServerQueue::new(
            self.shared.events.clone(),
            self.payload_endpoint.clone(),
            Some(self.conn),
        )
    }
}

impl io_pool::Session for PlayConn {
    /// Forward the player's packet, or say why it ends the connection: a
    /// required resource pack declined, a rate-limit excess, a cookie response
    /// nobody asked for, a malformed packet.
    fn packet(&mut self, id: i32, payload: Vec<u8>) -> io_pool::Verdict {
        use io_pool::Verdict;
        let kick = |(reason, text): (sunrise_core::nbt::Tag, String)| {
            let body = play::Clientbound::Disconnect(cfg::Disconnect { reason }).encode();
            Verdict::Kick(text, body)
        };
        if self.payload_transport.closed() {
            return Verdict::Go;
        }
        if self.ingress_closed {
            return Verdict::Close("server closed".to_owned());
        }
        let now = Instant::now();
        if let Some(average) = self.rate.as_mut().and_then(|r| r.received(now)) {
            return kick(rate_exceeded(&self.shared, average));
        }
        match play::Serverbound::decode_reader(
            id,
            sunrise_protocol::buf::Reader::with_payload_codecs(
                &payload,
                &self.payload_transport.local.codecs,
            )
            .with_names(&self.sync.dynamic),
        )
        .and_then(checked_play)
        {
            // ServerCommonPacketListenerImpl.handleKeepAlive: only the pending one counts.
            Ok(play::Serverbound::KeepAlive(k)) => {
                if let Some((sent, at)) = self.sent_at
                    && k.id == sent
                {
                    self.watch.alive.store(k.id, Ordering::Relaxed);
                    let ms = i32::try_from(at.elapsed().as_millis()).unwrap_or(i32::MAX);
                    let old = self.latency.load(Ordering::Relaxed);
                    self.latency.store((old * 3 + ms) / 4, Ordering::Relaxed);
                    self.sent_at = None;
                    Verdict::Go
                } else if self.shared.is_singleplayer_owner(&self.name) {
                    Verdict::Go
                } else {
                    kick((
                        translatable("disconnect.timeout", &[]),
                        "Timed out".to_owned(),
                    ))
                }
            }
            // handleUseItemOn and handleUseItem: `ackBlockChangesUpTo` throws on a negative sequence
            // before anything is done, and the server only logs it ("Failed to handle packet ...,
            // suppressing error"): such a packet does nothing, and no player is disconnected for it.
            Ok(
                play::Serverbound::UseItem(play::UseItem { sequence, .. })
                | play::Serverbound::UseItemOn(play::UseItemOn { sequence, .. }),
            ) if sequence < 0 => Verdict::Go,
            Ok(play::Serverbound::ResourcePack(r))
                if r.action == PACK_DECLINED && self.required_pack =>
            {
                kick(pack_rejected(&self.shared, &self.name, r.id))
            }
            // ServerCommonPacketListenerImpl.handleCookieResponse: the server asks for no cookie, so
            // a response is always unexpected, for the singleplayer owner too.
            Ok(play::Serverbound::CookieResponse(_)) => kick((
                translatable("multiplayer.disconnect.unexpected_query_response", &[]),
                "Unexpected custom data from client".to_owned(),
            )),
            Ok(p) => {
                if !self.flush_deferred() {
                    return Verdict::Close("server closed".to_owned());
                }
                let p = match p {
                    play::Serverbound::CustomPayload(payload) => {
                        match crate::raw_payloads::Incoming::classify(
                            &self.payload_transport,
                            Phase::Play,
                            payload,
                        ) {
                            Ok(crate::raw_payloads::Classified::Application(incoming)) => {
                                self.receive_payload(incoming);
                                return Verdict::Go;
                            }
                            Ok(crate::raw_payloads::Classified::Raw(deliveries)) => {
                                for incoming in deliveries {
                                    self.receive_payload(incoming);
                                }
                                return Verdict::Go;
                            }
                            Ok(crate::raw_payloads::Classified::Skipped) => return Verdict::Go,
                            Ok(crate::raw_payloads::Classified::Other(payload))
                                if self
                                    .payload_sender
                                    .announced
                                    .apply(&payload.channel, &payload.data) =>
                            {
                                return Verdict::Go;
                            }
                            Ok(crate::raw_payloads::Classified::Other(payload)) => {
                                play::Serverbound::CustomPayload(payload)
                            }
                            Err(error) => return Verdict::Close(error.to_string()),
                        }
                    }
                    packet => packet,
                };
                // Bounded here, where packets are made, not only where the hub drains them.
                if !self.undrained.handed(payload.len()) {
                    return kick(undrained_exceeded(&self.shared, &self.name));
                }
                let event = NetEvent::Packet(self.conn, Box::new(p), payload.len(), None);
                // Behind held-back events or queued payloads, a packet waits its turn.
                let refused = if self.deferred.is_empty() && self.drain_pending_payloads() {
                    match self.shared.events.send(event) {
                        Ok(()) => return Verdict::Go,
                        Err(Refused {
                            reason: Refusal::Closed,
                            ..
                        }) => {
                            self.ingress_closed = true;
                            return Verdict::Close("server closed".to_owned());
                        }
                        Err(Refused {
                            reason: Refusal::Pressure,
                            value,
                        }) => value,
                    }
                } else {
                    event
                };
                if self.defer(refused) {
                    Verdict::Go
                } else {
                    kick(undrained_exceeded(&self.shared, &self.name))
                }
            }
            // A malformed packet disconnects like vanilla's decoder exception.
            Err(e) => Verdict::Close(format!("Invalid packet {id}: {e}")),
        }
    }
    /// ServerCommonPacketListenerImpl.keepConnectionAlive: a keep-alive 15 s
    /// after the last was answered. The game thread times a client out
    /// ([`PlayerSender::timed_out`]).
    fn tick(&mut self, now: Instant) -> Option<Vec<u8>> {
        let keep_alive = self.payload_tick(now);
        self.flush_deferred();
        keep_alive
    }
    fn left(&mut self, reason: String) {
        self.clear_deferred();
        // A full gameplay queue must still receive the transport report.
        let _ = self
            .shared
            .events
            .send_terminal(NetEvent::Left(self.conn, reason));
        self.shared.closing.fetch_add(1, Ordering::AcqRel);
    }
    fn closed(&mut self) {
        self.clear_deferred();
        self.payload_transport.close();
        self.shared.closing.fetch_sub(1, Ordering::AcqRel);
        self.login_attempt = None;
        self.counted = None;
    }
}

/// RateKickingConnection: the packets a second a connection averages, as
/// Connection.tickSecond keeps it, against server.properties' rate-limit.
struct PacketRate {
    limit: f32,
    received: u32,
    average: f32,
    next: Instant,
}
impl PacketRate {
    /// The tracker of a connection, or none when the limit is off (0 or less).
    fn new(limit: i32, now: Instant) -> Option<Self> {
        (limit > 0).then(|| Self {
            limit: limit as f32,
            received: 0,
            average: 0.0,
            next: now + Duration::from_secs(1),
        })
    }
    /// A packet arrived. Every whole second the average updates
    /// (Mth.lerp(0.75F, received, average)): over the limit, Some of it.
    fn received(&mut self, now: Instant) -> Option<f32> {
        let exceeded = if now >= self.next {
            // One tick with the count, then a packetless tick's 0.75 decay
            // for each further whole second already gone.
            let first = self.received as f32 + 0.75 * (self.average - self.received as f32);
            self.average = first;
            self.received = 0;
            let elapsed = (now - self.next).as_secs() + 1;
            if elapsed > 1 {
                self.average *= 0.75f32.powi((elapsed - 1) as i32);
            }
            self.next += Duration::from_secs(elapsed);
            (first > self.limit).then_some(first)
        } else {
            None
        };
        self.received = self.received.saturating_add(1);
        exceeded
    }
}

const COMMAND_SUGGESTION: i32 = sunrise_protocol::ids::play::serverbound::COMMAND_SUGGESTION;

/// A play packet as vanilla's decoders read it.
fn checked_play(packet: play::Serverbound) -> sunrise_protocol::Result<play::Serverbound> {
    match &packet {
        // ServerboundCommandSuggestionPacket: a VarInt id, then the command, at most
        // 32500 chars. The game reads it later; its codec's limits apply here.
        play::Serverbound::Unknown(COMMAND_SUGGESTION, body) => {
            let mut r = sunrise_protocol::buf::Reader::new(body);
            r.varint()?;
            r.string(32500)?;
            Ok(packet)
        }
        _ => Ok(packet),
    }
}

/// Packet bodies at least this large are compressed once for every
/// connection: chunk columns, mostly, which every player near them receives.
const SHARED_FRAME_MIN: usize = 8 << 10;
/// The compressed frames kept, in bytes; the oldest go first.
const SHARED_FRAME_BYTES: usize = 32 << 20;

/// Compressed frame contents by the body they were made from: its length,
/// one 128-bit hash of it keyed by a random secret, and the threshold.
struct SharedFrames {
    /// XXH3's secret, random for each run, so that no body can be made to
    /// share its hash with another.
    secret: Box<[u8]>,
    frames: Mutex<FrameCache>,
    /// [`SHARED_FRAME_BYTES`].
    limit: usize,
}
type FrameKey = (usize, u128, usize);
/// A frame's contents, made once: whoever asks while another thread
/// compresses the same body waits for it rather than compressing it again.
type Frame = Arc<std::sync::OnceLock<Result<Arc<[u8]>, String>>>;
#[derive(Default)]
struct FrameCache {
    frames: crate::fast_hash::FxHashMap<FrameKey, Frame>, // LOOKUP
    order: std::collections::VecDeque<FrameKey>,
    /// The bytes of the frames made and still here.
    bytes: usize,
}
impl SharedFrames {
    fn get() -> &'static Self {
        static FRAMES: std::sync::OnceLock<SharedFrames> = std::sync::OnceLock::new();
        FRAMES.get_or_init(|| Self::new(SHARED_FRAME_BYTES))
    }
    fn new(limit: usize) -> Self {
        use std::hash::{BuildHasher, Hasher};
        // 192 bytes, as XXH3's default secret.
        let secret = (0..24)
            .flat_map(|i: usize| {
                let mut h = std::hash::RandomState::new().build_hasher();
                h.write_usize(i);
                h.finish().to_le_bytes()
            })
            .collect();
        Self {
            secret,
            frames: Mutex::default(),
            limit,
        }
    }
    fn cache(&self) -> std::sync::MutexGuard<'_, FrameCache> {
        self.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The frames kept and the bytes of their contents.
    fn census(&self) -> (usize, usize) {
        let cache = self.cache();
        (cache.frames.len(), cache.bytes)
    }
    /// `frame::contents(body, Some(threshold))`, compressed only when no
    /// connection has sent the same body lately or compresses it now.
    fn contents(&self, body: &[u8], threshold: usize) -> sunrise_protocol::Result<Arc<[u8]>> {
        let (key, frame) = self.frame_slot(body, threshold);
        self.fill_frame(key, &frame, body)
    }

    fn frame_slot(&self, body: &[u8], threshold: usize) -> (FrameKey, Frame) {
        let hash = xxhash_rust::xxh3::xxh3_128_with_secret(body, &self.secret);
        let key = (body.len(), hash, threshold);
        let mut cache = self.cache();
        if let Some(frame) = cache.frames.get(&key) {
            return (key, frame.clone());
        }
        let frame = Frame::default();
        cache.frames.insert(key, frame.clone());
        cache.order.push_back(key);
        (key, frame)
    }

    fn fill_frame(
        &self,
        key: FrameKey,
        frame: &Frame,
        body: &[u8],
    ) -> sunrise_protocol::Result<Arc<[u8]>> {
        let mut publication = None;
        let contents = frame.get_or_init(|| {
            let contents = sunrise_protocol::frame::contents(body, Some(key.2))
                .map(Arc::from)
                .map_err(|e| e.to_string());
            // Only the initializer takes this lock, after encoding. Hold it across
            // publication and accounting so eviction cannot see an uncharged result.
            publication = Some(self.cache());
            contents
        });
        if let Some(mut cache) = publication
            && cache
                .frames
                .get(&key)
                .is_some_and(|f| Arc::ptr_eq(f, frame))
        {
            match contents {
                Ok(contents) => cache.bytes += contents.len(),
                Err(_) => {
                    cache.frames.remove(&key);
                    cache.order.retain(|old| *old != key);
                }
            }
            while cache.bytes > self.limit
                && let Some(old) = cache.order.pop_front()
            {
                let made = cache.frames.remove(&old);
                cache.bytes -= made
                    .and_then(|f| f.get()?.as_ref().ok().map(|c| c.len()))
                    .unwrap_or(0);
            }
        }
        contents.clone().map_err(sunrise_protocol::Error::new)
    }
}

/// The compressed frames shared by every connection: how many and their bytes.
pub fn shared_frame_census() -> (usize, usize) {
    SharedFrames::get().census()
}

/// Frame one packet body into `out`: a large one compressed through
/// [`SharedFrames`], so a chunk column sent to fifty players is compressed
/// once, not fifty times. The bytes on the wire are the same.
pub(super) fn frame_body(
    writer: &mut ConnWriter,
    body: &[u8],
    out: &mut Vec<u8>,
) -> sunrise_protocol::Result<()> {
    match writer.framing() {
        sunrise_protocol::connection::Framing::Network(Some(t))
            if body.len() >= t.max(SHARED_FRAME_MIN) =>
        {
            writer.frame_into(&SharedFrames::get().contents(body, t)?, out);
        }
        _ => writer.frame_into(&writer.contents(body)?, out),
    }
    Ok(())
}

/// The keep-alive clock of a play connection, shared by its network thread
/// (which sends the keep-alives) and the game thread (which watches them).
struct KeepAliveWatch {
    /// What keep-alive ids count from: an id is its sending time in ms.
    start: Instant,
    /// The id of the last keep-alive the client answered (-1: none yet).
    alive: Arc<AtomicI64>,
}
impl KeepAliveWatch {
    /// keepConnectionAlive sends a keep-alive 15 s after the last and drops
    /// a client that has not answered it 15 s later: nothing answered of
    /// what was sent in the last 30 s.
    fn timed_out(&self) -> bool {
        let answered = u64::try_from(self.alive.load(Ordering::Relaxed)).unwrap_or(0);
        self.start.elapsed() > Duration::from_millis(answered) + 2 * KEEP_ALIVE_EVERY
    }
}

#[cfg(test)]
mod tests {
    include!("profession_join_tests.rs");

    #[test]
    fn login_virtual_host_uses_the_packet_destination() {
        for (intent, host, port, expected) in [
            (
                handshake::LOGIN,
                "Play.Example.test.\0proxy\0marker",
                25572,
                ("Play.Example.test.", 25572),
            ),
            (
                handshake::TRANSFER,
                "next.example.test",
                65535,
                ("next.example.test", 65535),
            ),
            // ClientIntentionPacket accepts an empty host name.
            (handshake::LOGIN, "", 25565, ("", 25565)),
            (handshake::LOGIN, "\0proxy", 25565, ("", 25565)),
        ] {
            let packet = handshake::Serverbound::Intention(handshake::Intention {
                protocol: PROTOCOL_VERSION,
                host: host.to_owned(),
                port,
                intent,
            })
            .encode();
            let handshake::Serverbound::Intention(intention) =
                handshake::Serverbound::decode(i32::from(packet[0]), &packet[1..]).unwrap()
            else {
                panic!("expected an intention packet");
            };
            let destination = login_virtual_host(intention);
            assert_eq!(
                (destination.host.as_str(), destination.port),
                expected,
                "intent {intent}, host {host:?}, port {port}",
            );
        }
    }

    /// Bodies shared between players reach each of them as the same bytes, in the order
    /// they were sent among the player's own.
    #[test]
    fn shared_bodies_reach_every_player_in_order() {
        let shared: Vec<Body> = [vec![1, 2, 3], vec![4]]
            .into_iter()
            .map(Body::shared)
            .collect();
        let players: Vec<_> = (0..2)
            .map(|_| {
                let (tx, rx) = std::sync::mpsc::channel();
                (PlayerSender::new(tx, Arc::default()), rx)
            })
            .collect();
        {
            let _holding = Holding::start();
            for (i, (sender, _)) in players.iter().enumerate() {
                sender.send(vec![9, i as u8]);
                sender.send_many(shared.iter().cloned());
                sender.send_many([vec![8]]);
            }
            flush_all(players.iter().map(|(sender, _)| sender));
        }
        for (i, (_, rx)) in players.iter().enumerate() {
            let Ok(Out::Packets(bodies)) = rx.try_recv() else {
                panic!("expected the held packets");
            };
            assert_eq!(bodies, [vec![9, i as u8], vec![1, 2, 3], vec![4], vec![8]]);
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn undrained_packets_stop_at_twice_the_inbox() {
        let u = Undrained::default();
        // Up to the cap, counted; one more is refused and counts nothing.
        for _ in 0..Undrained::MAX_PACKETS {
            assert!(u.handed(3));
        }
        assert!(!u.handed(3));
        // The hub taking one gives its place back.
        u.taken(3);
        assert!(u.handed(3));
        // Bytes too: a few large packets reach the byte cap long before the count.
        let big = Undrained::default();
        let size = Undrained::MAX_BYTES / 4;
        for _ in 0..4 {
            assert!(big.handed(size));
        }
        assert!(!big.handed(1));
        big.taken(size);
        assert!(big.handed(size));
    }
    use super::*;

    /// #3209: a client may announce its channels while the server waits on a configuration
    /// task (here the code of conduct). With no typed declaration the wait reads packets
    /// itself; the list must still be kept.
    #[test]
    fn channels_announced_during_a_configuration_wait_are_kept() {
        use sunrise_protocol::connection::Pipe;
        use sunrise_protocol::packets::custom_payload::CustomPayload;
        let (client, server) = Pipe::pair();
        let mut client = Connection::local(client);
        let mut server = Connection::local(server);
        for packet in [
            cfg::Serverbound::CustomPayload(CustomPayload {
                channel: "minecraft:register".into(),
                data: b"voicechat:secret\0bungeecord:main".to_vec(),
            }),
            cfg::Serverbound::CustomPayload(CustomPayload {
                channel: "minecraft:unregister".into(),
                data: b"bungeecord:main".to_vec(),
            }),
            cfg::Serverbound::AcceptCodeOfConduct(sunrise_protocol::packets::Empty),
        ] {
            client.send(&packet.encode()).unwrap();
        }
        let transport = Transport::empty();
        let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
        let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
        assert!(io.sender.is_none(), "the wait reads packets itself");
        let mut negotiation = sunrise_protocol::payload_negotiation::Negotiation::new(
            transport.local.manifest.clone(),
        );
        // Vanilla `CommonListenerCookie` seeds `ClientInformation.createDefault()`, whose skin mask is 0.
        let mut info = ClientInformation {
            model_customisation: 0,
            ..ClientInformation::new(10)
        };
        accept_code_of_conduct(&mut io, "Be kind.", &mut info, &transport, &mut negotiation)
            .unwrap();
        let announced = io.channels.announced.as_ref().map(|list| list.list());
        assert_eq!(announced.unwrap().as_ref(), ["voicechat:secret"]);
    }

    #[test]
    fn mod_refusal_translates_on_the_client_and_names_every_difference() {
        use sunrise_protocol::mod_list::{Difference, VersionDifference};
        let difference = Difference {
            missing: (0..9).map(|i| format!("missing_{i} 1.0")).collect(),
            extra: vec!["extra 2.0".into()],
            changed: vec![VersionDifference {
                id: "changed".into(),
                server: "3.0".into(),
                client: "2.9".into(),
            }],
            runtime: vec!["baked".into()],
        };
        let reason = crate::lan::data::component_nbt(&mod_mismatch(&difference).component());
        let french = crate::lang::Language::load(&[], "fr_fr");
        let text = sunrise_protocol::text::plain(&reason, french.map());
        assert!(text.starts_with("Vos mods ne correspondent"));
        assert!(text.contains("changed (serveur 3.0, votre version 2.9)"));
        assert!(text.contains("extra 2.0"));
        let vanilla = sunrise_protocol::text::plain(&reason, &Default::default());
        assert!(vanilla.starts_with("Your mods don't match"));
        assert!(vanilla.contains("baked") && vanilla.contains("runtime files"));
        for name in &difference.missing {
            assert!(text.contains(name));
            assert!(vanilla.contains(name));
        }
    }

    /// ServerHandshakePacketListenerImpl.beginLogin: a client of another protocol is told it is outdated
    /// (below 754) or incompatible, as vanilla tells it.
    #[test]
    fn clients_of_another_protocol_are_refused_as_vanilla_refuses_them() {
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "Other protocols".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        for (protocol, key) in [
            (753, "multiplayer.disconnect.outdated_client"),
            (764, "multiplayer.disconnect.incompatible"),
            (776, "multiplayer.disconnect.incompatible"),
        ] {
            let mut c = Connection::local(lan.connect_local().unwrap());
            c.send(
                &handshake::Serverbound::Intention(handshake::Intention {
                    protocol,
                    host: "127.0.0.1".into(),
                    port: 0,
                    intent: handshake::LOGIN,
                })
                .encode(),
            )
            .unwrap();
            // If this regresses to accepting an unsupported version, its hello produces a login
            // response instead of leaving the test waiting for one the server has not sent yet.
            let _ = c.send(
                &login::Serverbound::Hello(login::ServerHello {
                    name: "Old".into(),
                    uuid: offline_uuid("Old"),
                })
                .encode(),
            );
            let (id, payload) = c.recv().unwrap();
            let login::Clientbound::Disconnect(reason) =
                login::Clientbound::decode(id, &payload).unwrap()
            else {
                panic!("protocol {protocol} was let in")
            };
            assert!(
                reason.reason_json.contains(key),
                "protocol {protocol}: {}",
                reason.reason_json
            );
        }
    }

    /// Logs in through `c` and answers the `LoginFinished` profile.
    pub(super) fn login_profile(c: &mut Connection, name: &str) -> login::GameProfile {
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: sunrise_protocol::PROTOCOL_VERSION,
                host: "127.0.0.1".into(),
                port: 0,
                intent: handshake::LOGIN,
            })
            .encode(),
        )
        .unwrap();
        c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: name.into(),
                uuid: offline_uuid(name),
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match login::Clientbound::decode(id, &payload).unwrap() {
                login::Clientbound::Compression(p) => c.set_compression(p.threshold),
                login::Clientbound::LoginFinished(p) => return p.profile,
                other => panic!("unexpected login packet {other:?}"),
            }
        }
    }

    /// A login by transfer: `Ok` once the profile is told, the reason's JSON when it is turned away.
    fn transfer_login(mut c: Connection, name: &str) -> Result<(), String> {
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: sunrise_protocol::PROTOCOL_VERSION,
                host: "127.0.0.1".into(),
                port: 0,
                intent: handshake::TRANSFER,
            })
            .encode(),
        )
        .unwrap();
        // A server that does not accept transfers turns one away at the handshake and closes
        // (ServerHandshakePacketListenerImpl.handleIntention), so the hello may find the connection
        // gone: its disconnect is still there to read.
        let _ = c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: name.into(),
                uuid: offline_uuid(name),
            })
            .encode(),
        );
        loop {
            let (id, payload) = c.recv().unwrap();
            match login::Clientbound::decode(id, &payload).unwrap() {
                login::Clientbound::Compression(p) => c.set_compression(p.threshold),
                login::Clientbound::LoginFinished(_) => return Ok(()),
                login::Clientbound::Disconnect(d) => return Err(d.reason_json),
                other => panic!("unexpected login packet {other:?}"),
            }
        }
    }

    /// `serversettings/accept_transfers/set` changes what the next transfer finds, with no restart:
    /// a server that does not accept transfers turns one away, and takes it once it does.
    #[test]
    fn accepting_transfers_can_be_turned_on_and_off_live() {
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            accepts_transfers: false,
            ..crate::lan::NetConfig::loopback(0, "Transfers".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        let refused = transfer_login(Connection::local(lan.connect_local().unwrap()), "Alex")
            .expect_err("a transfer is turned away while transfers are off");
        assert!(
            refused.contains("multiplayer.disconnect.transfers_disabled"),
            "{refused}"
        );
        lan.shared.set_accepts_transfers(true);
        transfer_login(Connection::local(lan.connect_local().unwrap()), "Alex")
            .expect("a transfer is taken once transfers are on");
        lan.shared.set_accepts_transfers(false);
        // The player of the last login is still here: a second profile tries.
        let again = transfer_login(Connection::local(lan.connect_local().unwrap()), "Steve")
            .expect_err("and turned away again once they are off");
        assert!(
            again.contains("multiplayer.disconnect.transfers_disabled"),
            "{again}"
        );
    }

    #[test]
    fn an_empty_server_checks_a_sunrise_clients_extra_mods() {
        use sunrise_protocol::mod_list::{self, Entry, Side};
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::lan(0, "Owner - World".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let mut c = Connection::local(lan.connect_local().unwrap());
        c.reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        login_profile(&mut c, "Owner");
        c.send(&login::Serverbound::LoginAcknowledged(sunrise_protocol::packets::Empty).encode())
            .unwrap();
        let mut brand = ::sunrise_core::vanilla_bytes::Writer::new();
        brand.string("sunrise");
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "minecraft:brand".into(),
                data: brand.data,
            })
            .encode(),
        )
        .unwrap();
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: mod_list::CHANNEL.into(),
                data: mod_list::encode(&[Entry {
                    id: "shared_extra".into(),
                    version: "2.0".into(),
                    side: Side::Both,
                    runtime: None,
                }]),
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::CustomPayload(p)
                    if p.channel == sunrise_protocol::payload_negotiation::CHANNEL =>
                {
                    use sunrise_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
                    if Control::decode(&p.data).unwrap() == Control::Query {
                        c.send(
                            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                                channel: CHANNEL.into(),
                                data: Control::Offer(Manifest::default()).encode().unwrap(),
                            })
                            .encode(),
                        )
                        .unwrap();
                    }
                }
                cfg::Clientbound::SelectKnownPacks(p) => c
                    .send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                    .unwrap(),
                cfg::Clientbound::Disconnect(d) => {
                    assert!(
                        sunrise_protocol::text::plain(&d.reason, &Default::default())
                            .contains("shared_extra 2.0")
                    );
                    break;
                }
                cfg::Clientbound::FinishConfiguration(_) => panic!("extra mod was accepted"),
                _ => {}
            }
        }
    }

    #[test]
    fn sunrise_client_raw_protocol_admission_at_known_packs() {
        // 0: never answers on `sunrise:payloads` (it answers pings); 1: a wrong revision;
        // 2: answers the server's Query after its known-packs reply, as the Sunrise client
        // may; 3: holds its known-packs reply until it answered the Query, as sunrise-bots
        // does (its Offer is in before the barrier: no ping).
        for mode in [0, 1, 2, 3] {
            let wrong_version = mode == 1;
            let compatible = mode >= 2;
            let holds_packs = mode == 3;
            let config = crate::lan::NetConfig {
                announce: false,
                listen: false,
                ..crate::lan::NetConfig::lan(0, "test".into(), 8)
            };
            let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
            let mut c = Connection::local(lan.connect_local().unwrap());
            c.reader
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            login_profile(&mut c, "Owner");
            c.send(
                &login::Serverbound::LoginAcknowledged(sunrise_protocol::packets::Empty).encode(),
            )
            .unwrap();
            let mut brand = ::sunrise_core::vanilla_bytes::Writer::new();
            brand.string("sunrise");
            c.send(
                &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: "minecraft:brand".into(),
                    data: brand.data,
                })
                .encode(),
            )
            .unwrap();
            if wrong_version {
                c.send(
                    &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: sunrise_protocol::payload_negotiation::CHANNEL.into(),
                        data: vec![0, sunrise_protocol::payload_negotiation::RAW_PROTOCOL + 1],
                    })
                    .encode(),
                )
                .unwrap();
            }
            // The server asks once it reads the brand, after its known-packs request: mode 2
            // answers that request first, so its Offer comes after its pack reply, and only
            // the server's ping orders it before the barrier.
            let mut packs_asked = false;
            let mut held_packs = None;
            let mut pings = Vec::new();
            loop {
                let (id, payload) = c.recv().unwrap();
                match cfg::Clientbound::decode(id, &payload).unwrap() {
                    cfg::Clientbound::CustomPayload(p)
                        if compatible
                            && p.channel == sunrise_protocol::payload_negotiation::CHANNEL =>
                    {
                        use sunrise_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
                        if Control::decode(&p.data).unwrap() == Control::Query {
                            assert!(packs_asked, "the Query came before known packs");
                            c.send(
                                &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                                    channel: CHANNEL.into(),
                                    data: Control::Offer(Manifest::default()).encode().unwrap(),
                                })
                                .encode(),
                            )
                            .unwrap();
                            if let Some(packs) = held_packs.take() {
                                c.send(&cfg::Serverbound::SelectKnownPacks(packs).encode())
                                    .unwrap();
                            }
                        }
                    }
                    cfg::Clientbound::SelectKnownPacks(p) => {
                        packs_asked = true;
                        if holds_packs {
                            held_packs = Some(p);
                        } else {
                            let _ = c.send(&cfg::Serverbound::SelectKnownPacks(p).encode());
                        }
                    }
                    cfg::Clientbound::Ping(p) => {
                        pings.push(p.id);
                        let _ = c.send(&cfg::Serverbound::Pong(p).encode());
                    }
                    cfg::Clientbound::Disconnect(d) => {
                        assert!(!compatible, "compatible empty Sunrise peer refused");
                        assert_eq!(pings, if wrong_version { vec![] } else { vec![1] });
                        let text = sunrise_protocol::text::plain(&d.reason, &Default::default());
                        assert!(text.contains(if wrong_version {
                            "protocol version"
                        } else {
                            "missing response"
                        }));
                        break;
                    }
                    cfg::Clientbound::FinishConfiguration(_) => {
                        assert!(compatible, "old Sunrise client admitted");
                        assert!(held_packs.is_none(), "admitted before its pack reply");
                        assert_eq!(pings, if holds_packs { vec![] } else { vec![1] });
                        c.send(
                            &cfg::Serverbound::FinishConfiguration(
                                sunrise_protocol::packets::Empty,
                            )
                            .encode(),
                        )
                        .unwrap();
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn raw_payload_peer_admission_over_memory_configuration() {
        use sunrise_protocol::payload_negotiation::{
            CHANNEL, Control, Flow, Manifest, RegistrationPhase,
        };
        for optional in [true, false] {
            let config = crate::lan::NetConfig {
                announce: false,
                listen: false,
                ..crate::lan::NetConfig::lan(0, "test".into(), 8)
            };
            let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
            let mut c = Connection::local(lan.connect_local().unwrap());
            c.reader
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            login_profile(&mut c, "Owner");
            c.send(
                &login::Serverbound::LoginAcknowledged(sunrise_protocol::packets::Empty).encode(),
            )
            .unwrap();
            let mut builder = Manifest::builder();
            for n in 0..500 {
                builder
                    .register(
                        RegistrationPhase::Play,
                        &format!("example:payload_{n:04}_with_long_name"),
                        Flow::ToServer,
                        "version_long_enough_for_large_offer",
                        optional,
                    )
                    .unwrap();
            }
            let offer = Control::Offer(builder.finish().unwrap()).encode().unwrap();
            assert!(offer.len() > 32_767);
            // A query followed by an offer crosses the server's known-pack request.
            for data in [Control::Query.encode().unwrap(), offer] {
                c.send(
                    &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: CHANNEL.into(),
                        data,
                    })
                    .encode(),
                )
                .unwrap();
            }
            let mut saw_offer = false;
            loop {
                let (id, payload) = c.recv().unwrap();
                match cfg::Clientbound::decode_with_payload_codecs(
                    id,
                    &payload,
                    &lan.shared.payload_local.codecs,
                )
                .unwrap()
                {
                    cfg::Clientbound::CustomPayload(p) if p.channel == CHANNEL => {
                        if matches!(Control::decode(&p.data).unwrap(), Control::Offer(_)) {
                            saw_offer = true;
                        }
                    }
                    cfg::Clientbound::SelectKnownPacks(p) => {
                        // A required unmatched Offer is refused as soon as it is read.
                        // The disconnect can close the peer before this crossed ACK;
                        // still read and assert that named refusal below.
                        let sent = c.send(&cfg::Serverbound::SelectKnownPacks(p).encode());
                        if optional {
                            sent.unwrap();
                        }
                    }
                    cfg::Clientbound::Disconnect(d) => {
                        assert!(!optional);
                        assert!(
                            sunrise_protocol::text::plain(&d.reason, &Default::default())
                                .contains("example:payload_")
                        );
                        break;
                    }
                    cfg::Clientbound::FinishConfiguration(_) => {
                        assert!(optional && saw_offer);
                        c.send(
                            &cfg::Serverbound::FinishConfiguration(
                                sunrise_protocol::packets::Empty,
                            )
                            .encode(),
                        )
                        .unwrap();
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn no_book_offer_crosses_configuration_for_a_brand_that_is_not_sunrise() {
        use sunrise_protocol::custom_book::CHANNEL;

        for brand in ["vanilla", "other-client"] {
            let config = crate::lan::NetConfig {
                announce: false,
                listen: false,
                ..crate::lan::NetConfig::lan(0, "Owner - World".into(), 8)
            };
            let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
            let mut c = Connection::local(lan.connect_local().unwrap());
            let timeout = Duration::from_secs(10);
            c.reader.set_read_timeout(Some(timeout)).unwrap();
            login_profile(&mut c, "Owner");
            c.send(
                &login::Serverbound::LoginAcknowledged(sunrise_protocol::packets::Empty).encode(),
            )
            .unwrap();
            let mut data = ::sunrise_core::vanilla_bytes::Writer::new();
            data.string(brand);
            c.send(
                &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: "minecraft:brand".into(),
                    data: data.data,
                })
                .encode(),
            )
            .unwrap();
            // Neither brand is sent the book channel, a mod list or a protocol query.
            loop {
                let (id, payload) = c.recv().unwrap();
                match cfg::Clientbound::decode(id, &payload).unwrap() {
                    cfg::Clientbound::CustomPayload(p) => {
                        assert_ne!(p.channel, CHANNEL, "{brand} was sent the book channel");
                        assert_eq!(p.channel, "minecraft:brand");
                    }
                    cfg::Clientbound::Ping(_) => {
                        panic!("unexpected configuration ping for {brand}")
                    }
                    cfg::Clientbound::SelectKnownPacks(p) => {
                        c.send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                            .unwrap();
                    }
                    cfg::Clientbound::Disconnect(d) => panic!("unexpected refusal: {:?}", d.reason),
                    cfg::Clientbound::FinishConfiguration(_) => {
                        c.send(
                            &cfg::Serverbound::FinishConfiguration(
                                sunrise_protocol::packets::Empty,
                            )
                            .encode(),
                        )
                        .unwrap();
                        break;
                    }
                    _ => {}
                }
            }
            let (event, _credit) = lan.events.recv_timeout_owned(timeout).unwrap().into_parts();
            let NetEvent::Joined(joined, _) = event else {
                panic!("expected a play connection");
            };
            assert_eq!(joined.brand, brand);
        }
    }

    #[test]
    fn sunrise_brand_receives_book_offer_once_before_finish_configuration() {
        use sunrise_protocol::custom_book::{CAPABILITY, CHANNEL};

        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::lan(0, "Owner - World".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let mut c = Connection::local(lan.connect_local().unwrap());
        let timeout = Duration::from_secs(10);
        c.reader.set_read_timeout(Some(timeout)).unwrap();
        login_profile(&mut c, "Owner");
        c.send(&login::Serverbound::LoginAcknowledged(sunrise_protocol::packets::Empty).encode())
            .unwrap();
        let mut data = ::sunrise_core::vanilla_bytes::Writer::new();
        data.string("sunrise");
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "minecraft:brand".into(),
                data: data.data,
            })
            .encode(),
        )
        .unwrap();
        let mut book_offers = Vec::new();
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::CustomPayload(p) if p.channel == CHANNEL => {
                    book_offers.push(p.data);
                }
                cfg::Clientbound::CustomPayload(p)
                    if p.channel == sunrise_protocol::payload_negotiation::CHANNEL =>
                {
                    use sunrise_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
                    if Control::decode(&p.data).unwrap() == Control::Query {
                        c.send(
                            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                                channel: CHANNEL.into(),
                                data: Control::Offer(Manifest::default()).encode().unwrap(),
                            })
                            .encode(),
                        )
                        .unwrap();
                    }
                }
                cfg::Clientbound::Ping(p) => {
                    c.send(&cfg::Serverbound::Pong(p).encode()).unwrap();
                }
                cfg::Clientbound::SelectKnownPacks(p) => {
                    c.send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                        .unwrap();
                }
                cfg::Clientbound::Disconnect(d) => panic!("unexpected refusal: {:?}", d.reason),
                cfg::Clientbound::FinishConfiguration(_) => {
                    c.send(
                        &cfg::Serverbound::FinishConfiguration(sunrise_protocol::packets::Empty)
                            .encode(),
                    )
                    .unwrap();
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(book_offers, vec![CAPABILITY.to_vec()]);
        let (event, _credit) = lan.events.recv_timeout_owned(timeout).unwrap().into_parts();
        let NetEvent::Joined(joined, _) = event else {
            panic!("expected a play connection");
        };
        assert_eq!(joined.brand, "sunrise");
    }

    #[test]
    fn a_malformed_mod_list_gets_a_disconnect_reason() {
        use sunrise_protocol::mod_list;
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::lan(0, "Owner - World".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let mut c = Connection::local(lan.connect_local().unwrap());
        c.reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        login_profile(&mut c, "Owner");
        c.send(&login::Serverbound::LoginAcknowledged(sunrise_protocol::packets::Empty).encode())
            .unwrap();
        let mut brand = ::sunrise_core::vanilla_bytes::Writer::new();
        brand.string("sunrise");
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "minecraft:brand".into(),
                data: brand.data,
            })
            .encode(),
        )
        .unwrap();
        let mut malformed = mod_list::encode(&[]);
        // The extra byte encodes an empty runtime-digest section, which is refused.
        malformed.push(0);
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: mod_list::CHANNEL.into(),
                data: malformed,
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                // The server may refuse the list and close before these replies land, so a
                // failed reply send is not the test's concern: the Disconnect below is.
                cfg::Clientbound::SelectKnownPacks(p) => {
                    let _ = c.send(&cfg::Serverbound::SelectKnownPacks(p).encode());
                }
                cfg::Clientbound::Disconnect(d) => {
                    let text = sunrise_protocol::text::plain(&d.reason, &Default::default());
                    assert!(text.contains("couldn't be read"));
                    assert!(text.contains("runtime digests"));
                    break;
                }
                cfg::Clientbound::FinishConfiguration(_) => panic!("malformed list was accepted"),
                _ => {}
            }
        }
    }

    #[test]
    fn payloads_and_suggestions_past_vanillas_limits_are_malformed() {
        let payload = |len: usize| {
            play::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "a:b".into(),
                data: vec![0; len],
            })
        };
        let decode = |packet: play::Serverbound| {
            let encoded = packet.encode();
            play::Serverbound::decode(
                sunrise_protocol::ids::play::serverbound::CUSTOM_PAYLOAD,
                &encoded[1..],
            )
        };
        assert!(decode(payload(32_767)).is_ok());
        assert!(decode(payload(32_768)).is_err());
        let config = |len: usize| {
            cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "a:b".into(),
                data: vec![0; len],
            })
            .encode()
        };
        // The body after the packet's one-byte VarInt id.
        let id = sunrise_protocol::ids::configuration::serverbound::CUSTOM_PAYLOAD;
        assert!(cfg::Serverbound::decode(id, &config(32_767)[1..]).is_ok());
        assert!(cfg::Serverbound::decode(id, &config(32_768)[1..]).is_err());
        let suggestion = |len: usize| {
            let mut w = ::sunrise_core::vanilla_bytes::Writer::new();
            w.varint(7);
            w.string(&"a".repeat(len));
            play::Serverbound::Unknown(COMMAND_SUGGESTION, w.data)
        };
        assert!(checked_play(suggestion(32500)).is_ok());
        assert!(checked_play(suggestion(32501)).is_err());
    }

    #[test]
    fn prompts_become_the_components_vanilla_sends() {
        let tag = |json: &str| {
            let tag = component_tag(&crate::server::json::parse(json, true).unwrap());
            component_json(&tag)
        };
        assert_eq!(tag(r#"{"text":"Hi"}"#), r#""Hi""#);
        assert_eq!(tag(r#""Hi""#), r#""Hi""#);
        assert_eq!(
            tag(r#"["Hi ",{"text":"there","bold":true}]"#),
            r#"{"text":"Hi ","extra":[{"text":"there","bold":true}]}"#
        );
        assert_eq!(
            tag(r#"{"translate":"a","with":["b",{"text":"c","color":"red"}]}"#),
            r#"{"translate":"a","with":["b",{"text":"c","color":"red"}]}"#
        );
    }

    /// The owner's login never waits on the profile fetch, even one that
    /// never answers, and carries no properties.
    #[test]
    fn the_owners_login_never_waits_on_the_profile_fetch() {
        let (_hold, never) = channel::<()>();
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            owner_profile: Some(Arc::new(crate::lan::OwnerProfile::new(move || {
                let _ = never.recv();
                Vec::new()
            }))),
            ..crate::lan::NetConfig::loopback(0, "Owner - World".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        let start = Instant::now();
        let owner = login_profile(
            &mut Connection::local(lan.connect_local().unwrap()),
            "Owner",
        );
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(owner.uuid, offline_uuid("Owner"));
        assert!(owner.properties.is_empty());
    }

    /// `ServerLoginPacketListenerImpl.handleHello`: the integrated server's own player
    /// logs in as `getSingleplayerProfile`'s UUID, not the offline one its name makes;
    /// anyone else through memory keeps the offline profile.
    #[test]
    fn the_integrated_owners_login_is_the_singleplayer_profile() {
        let owner_uuid = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdefu128;
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            singleplayer_profile: Some(("Owner".into(), owner_uuid)),
            ..crate::lan::NetConfig::loopback(0, "Owner - World".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        let owner = login_profile(
            &mut Connection::local(lan.connect_local().unwrap()),
            "Owner",
        );
        assert_eq!(owner.uuid, owner_uuid);
        let guest = login_profile(&mut Connection::local(lan.connect_local().unwrap()), "Alex");
        assert_eq!(guest.uuid, offline_uuid("Alex"));
    }

    /// Logs "Alex" in over memory up to `LoginFinished`, sends `stray` if there is one, then
    /// `LoginAcknowledged` (so a server that lets the stray packet pass goes on to configuration
    /// instead of waiting for the next packet), and returns the server's next packet with the lines
    /// its log has written so far (en_us's text for the one key the refusal uses).
    fn login_with_stray_packet(
        stray: Option<login::Serverbound>,
    ) -> ((i32, Vec<u8>), Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let into = lines.clone();
        let mut lang = sunrise_protocol::text::Language::new();
        lang.insert(
            "multiplayer.disconnect.unexpected_query_response".into(),
            "Unexpected custom data from client".into(),
        );
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            log: Some(crate::lan::NetLog {
                write: Arc::new(move |_, _, line| into.lock().unwrap().push(line.to_owned())),
                lang: Arc::new(lang),
                log_ips: false,
            }),
            ..crate::lan::NetConfig::loopback(0, "Stray packets".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        let mut c = Connection::local(lan.connect_local().unwrap());
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: sunrise_protocol::PROTOCOL_VERSION,
                host: "127.0.0.1".into(),
                port: 0,
                intent: handshake::LOGIN,
            })
            .encode(),
        )
        .unwrap();
        c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: "Alex".into(),
                uuid: offline_uuid("Alex"),
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match login::Clientbound::decode(id, &payload).unwrap() {
                login::Clientbound::Compression(p) => c.set_compression(p.threshold),
                login::Clientbound::LoginFinished(_) => break,
                other => panic!("unexpected login packet {other:?}"),
            }
        }
        if let Some(stray) = stray {
            c.send(&stray.encode()).unwrap();
        }
        // A server that has already refused the login may have closed the connection.
        let _ = c.send(&login::Serverbound::LoginAcknowledged(Empty).encode());
        (c.recv().unwrap(), lines)
    }

    /// `ServerLoginPacketListenerImpl.handleCustomQueryPacket` and `handleCookieResponse`: this
    /// server sends no login query and no cookie request, so an answer to either is unexpected and
    /// ends the login with `ServerCommonPacketListenerImpl.DISCONNECT_UNEXPECTED_QUERY`, before
    /// configuration starts.
    fn assert_unexpected_query_refused(stray: login::Serverbound) {
        use sunrise_protocol::ids::login::clientbound::LOGIN_DISCONNECT;
        let ((id, payload), lines) = login_with_stray_packet(Some(stray));
        assert_eq!(
            id, LOGIN_DISCONNECT,
            "the login went on: the server sent packet {id}"
        );
        let login::Clientbound::Disconnect(reason) =
            login::Clientbound::decode(id, &payload).unwrap()
        else {
            panic!("not a login disconnect")
        };
        assert_eq!(
            reason.reason_json,
            r#"{"translate":"multiplayer.disconnect.unexpected_query_response"}"#
        );
        // The refusal is logged as vanilla's `disconnect` does, then the loss of the connection.
        let user = "Alex (<ip address withheld>)";
        let expected = [
            format!("Disconnecting {user}: Unexpected custom data from client"),
            format!("{user} lost connection: Unexpected custom data from client"),
        ];
        let until = Instant::now() + Duration::from_secs(10);
        while lines.lock().unwrap().len() < expected.len() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*lines.lock().unwrap(), expected);
    }

    #[test]
    fn a_login_query_answer_nobody_asked_for_disconnects_the_client() {
        assert_unexpected_query_refused(login::Serverbound::CustomQueryAnswer(
            login::CustomQueryAnswer {
                transaction: 1,
                payload: Some(vec![1, 2, 3]),
            },
        ));
    }

    #[test]
    fn a_login_cookie_response_nobody_asked_for_disconnects_the_client() {
        assert_unexpected_query_refused(login::Serverbound::CookieResponse(
            login::CookieResponse {
                key: "sunrise:test".into(),
                payload: None,
            },
        ));
    }

    /// The same login with nothing stray goes on to configuration: its first packet is the brand.
    #[test]
    fn a_login_with_nothing_stray_reaches_configuration() {
        use sunrise_protocol::ids::configuration::clientbound::CUSTOM_PAYLOAD;
        let ((id, _), _) = login_with_stray_packet(None);
        assert_eq!(id, CUSTOM_PAYLOAD);
    }

    fn unpack(out: Out) -> Vec<Vec<u8>> {
        match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => vec![b"disconnect".to_vec()],
        }
    }

    fn bodies(rx: &std::sync::mpsc::Receiver<Out>) -> Vec<Vec<Vec<u8>>> {
        rx.try_iter().map(unpack).collect()
    }

    #[test]
    fn packets_sent_after_a_posted_tick_follow_it() {
        let (tx, rx) = channel();
        let (tx2, rx2) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let other = PlayerSender::new(tx2, Arc::default());
        for round in 0..50u8 {
            let holding = Holding::start();
            sender.send(vec![round, 1]);
            sender.send(vec![round, 2]);
            other.send(vec![round]);
            drop(holding);
            flush_all([&sender, &other]);
            sender.send(vec![round, 3]);
            let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
            assert_eq!(next(), [vec![round, 1], vec![round, 2]]);
            assert_eq!(next(), [vec![round, 3]]);
            let got = unpack(rx2.recv_timeout(Duration::from_secs(10)).unwrap());
            assert_eq!(got, [vec![round]]);
        }
        let holding = Holding::start();
        sender.send(vec![9]);
        drop(holding);
        flush_all([&sender]);
        sender.disconnect(sunrise_core::nbt::Tag::Byte(0));
        let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(next(), [vec![9]]);
        assert_eq!(next(), [b"disconnect".to_vec()]);
        // Nothing sent twice.
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn shared_frames_are_the_frames_compressed_here() {
        use sunrise_protocol::frame;
        let frames = SharedFrames::new(usize::MAX);
        let a: Vec<u8> = (0..40_000u32).map(|i| (i * 7 % 13) as u8).collect();
        let mut b = a.clone();
        b[20_000] ^= 1;
        for (body, threshold) in [(&a, 256), (&b, 256), (&a, 256), (&a, 64), (&b, 256)] {
            let shared = frames.contents(body, threshold).unwrap();
            assert_eq!(*shared, *frame::contents(body, Some(threshold)).unwrap());
        }
        // One frame per body and threshold.
        assert_eq!(frames.frames.lock().unwrap().frames.len(), 3);
    }

    /// Senders asking for the same body at once share one compression: they
    /// all get the frame the first made.
    #[test]
    fn a_body_compressed_now_is_not_compressed_again() {
        let frames = SharedFrames::new(usize::MAX);
        let body: Vec<u8> = (0..400_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let start = std::sync::Barrier::new(8);
        let made: Vec<Arc<[u8]>> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        frames.contents(&body, 256).unwrap()
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(made.iter().all(|m| Arc::ptr_eq(m, &made[0])));
        let cache = frames.frames.lock().unwrap();
        assert_eq!(cache.frames.len(), 1);
        assert_eq!(cache.bytes, made[0].len());
    }

    #[test]
    fn shared_frames_keep_the_newest_within_their_limit() {
        let first = SharedFrames::new(0)
            .contents(&[1; 9000], 256)
            .unwrap()
            .len();
        let frames = SharedFrames::new(first * 2);
        for n in 0..5u8 {
            frames.contents(&[n; 9000], 256).unwrap();
        }
        let cache = frames.frames.lock().unwrap();
        assert!((1..=2).contains(&cache.frames.len()));
        assert_eq!(cache.order.len(), cache.frames.len());
        assert_eq!(
            cache.bytes,
            cache
                .frames
                .values()
                .map(|f| f.get().unwrap().as_ref().unwrap().len())
                .sum::<usize>()
        );
        assert!(cache.bytes <= first * 2);
    }

    #[test]
    fn shared_frames_charge_the_initializer_before_other_frames_can_evict() {
        // Below the compression threshold the contents add exactly one byte.
        let threshold = 16;
        let frames = SharedFrames::new(9);
        let oldest = [1; 4];
        // Pause the original caller just after it inserts the FIFO slot. A caller
        // on another thread initializes that slot and then forces eviction before
        // the original caller resumes. Joining fixes the order without a sleep.
        let (key, slot) = frames.frame_slot(&oldest, threshold);
        let (first, newest) = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let first = frames.contents(&oldest, threshold).unwrap(); // 5 bytes
                    frames.contents(&[2; 2], threshold).unwrap(); // 3 bytes
                    let newest = frames.contents(&[3; 8], threshold).unwrap(); // 9 bytes
                    (first, newest)
                })
                .join()
                .unwrap()
        });
        let resumed = frames.fill_frame(key, &slot, &oldest).unwrap();
        assert!(Arc::ptr_eq(&first, &resumed));
        // The old insertion-owner accounting charged only 3 + 9, then debited
        // the uncharged 5. It stopped at 7, leaving 12 bytes resident.
        assert_eq!(frames.census(), (1, newest.len()));
        assert!(Arc::ptr_eq(
            &newest,
            &frames.contents(&[3; 8], threshold).unwrap()
        ));
    }

    #[test]
    fn shared_frames_remove_failed_encodes_from_both_cache_and_fifo() {
        // The uncompressed marker would make the encoded contents one byte too big.
        let body = vec![0; sunrise_protocol::frame::MAX_FRAME];
        let frames = SharedFrames::new(usize::MAX);
        assert!(frames.contents(&body, body.len() + 1).is_err());
        assert_eq!(frames.census(), (0, 0));
        assert!(frames.cache().order.is_empty());
    }

    #[test]
    fn held_packets_go_together_and_in_order() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        sender.send(vec![1]);
        assert_eq!(bodies(&rx), [vec![vec![1]]]);
        let holding = Holding::start();
        sender.send(vec![2]);
        sender.send(vec![3]);
        assert!(bodies(&rx).is_empty());
        drop(holding);
        // A packet sent after the tick still follows the held ones.
        sender.send(vec![4]);
        assert_eq!(bodies(&rx), [vec![vec![2], vec![3]], vec![vec![4]]]);
        let holding = Holding::start();
        sender.send(vec![5]);
        sender.disconnect(sunrise_core::nbt::Tag::Byte(0));
        drop(holding);
        sender.flush();
        assert_eq!(bodies(&rx), [vec![vec![5]], vec![b"disconnect".to_vec()]]);
        assert_eq!(
            sender.pending.load(Ordering::Relaxed),
            5 + 10 * std::mem::size_of::<io_pool::Queued>()
        );
    }

    /// `handleUseItemOn` and `handleUseItem`: `ackBlockChangesUpTo(sequence)` throws on a negative
    /// sequence before the handler does anything, and the server only logs it, so such a packet
    /// does nothing and its sender stays. One with a sequence of 0 or more goes on to the hub.
    #[test]
    fn a_use_with_a_negative_sequence_is_dropped_before_the_hub() {
        use super::io_pool::Verdict;
        use sunrise_protocol::ids::play::serverbound::{USE_ITEM, USE_ITEM_ON};
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "Sequence".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let mut c = PlayConn {
            sync: Arc::new(SyncData::empty()),
            payload_sender: PlayerSender::disabled(),
            payload_endpoint: crate::raw_payloads::Endpoint::shared_server(Arc::new(
                PlayerSender::disabled(),
            )),
            payload_transport: Transport::empty(),
            conn: 1,
            shared: lan.shared.clone(),
            login_attempt: None,
            name: "p".to_owned(),
            required_pack: false,
            rate: None,
            watch: Arc::new(KeepAliveWatch {
                start: Instant::now(),
                alive: Arc::new(AtomicI64::new(-1)),
            }),
            latency: Arc::new(AtomicI32::new(0)),
            sent_at: None,
            next_keep_alive: Instant::now(),
            counted: None,
            undrained: Arc::default(),
            deferred: VecDeque::new(),
            deferred_bytes: 0,
            deferred_limit: MAX_DEFERRED_BYTES,
            ingress_closed: false,
        };
        // The bodies after the packets' one-byte VarInt ids.
        let packets = |sequence: i32| {
            [
                (
                    USE_ITEM,
                    play::Serverbound::UseItem(play::UseItem {
                        hand: 0,
                        sequence,
                        yaw: 0.0,
                        pitch: 0.0,
                    })
                    .encode(),
                ),
                (
                    USE_ITEM_ON,
                    play::Serverbound::UseItemOn(play::UseItemOn {
                        hand: 0,
                        pos: [0, 64, 0],
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border: false,
                        sequence,
                    })
                    .encode(),
                ),
            ]
        };
        let forwarded = |lan: &crate::lan::Lan| {
            let events = lan.poll();
            events
                .into_iter()
                .map(|receipt| receipt.into_parts().0)
                .filter(|e| matches!(e, crate::lan::NetEvent::Packet(..)))
                .count()
        };
        for sequence in [-1, i32::MIN] {
            for (id, packet) in packets(sequence) {
                assert!(matches!(c.packet(id, packet[1..].to_vec()), Verdict::Go));
            }
        }
        assert_eq!(forwarded(&lan), 0, "a negative sequence reached the hub");
        for sequence in [0, 7] {
            for (id, packet) in packets(sequence) {
                assert!(matches!(c.packet(id, packet[1..].to_vec()), Verdict::Go));
            }
        }
        assert_eq!(forwarded(&lan), 4);
    }

    /// A client that answers no keep-alive is timed out 30 s after the last
    /// one it answered was sent (or after joining).
    #[test]
    fn a_silent_client_times_out() {
        let ago = |s| Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
        let watch = |start, answered| KeepAliveWatch {
            start,
            alive: Arc::new(AtomicI64::new(answered)),
        };
        assert!(!watch(ago(29), -1).timed_out());
        assert!(watch(ago(31), -1).timed_out());
        // Answered the keep-alive sent 15 s in: fine until 45 s.
        assert!(!watch(ago(44), 15_000).timed_out());
        assert!(watch(ago(46), 15_000).timed_out());
    }

    #[test]
    fn a_rate_over_the_limit_kicks() {
        let t0 = Instant::now();
        let second = Duration::from_secs(1);
        // Off at 0 (and below).
        assert!(PacketRate::new(0, t0).is_none());
        assert!(PacketRate::new(-1, t0).is_none());
        let mut rate = PacketRate::new(10, t0).unwrap();
        // 15 packets inside the first second average 3.75 at the tick.
        for _ in 0..15 {
            assert_eq!(rate.received(t0), None);
        }
        assert_eq!(rate.received(t0 + second), None);
        // 50 a second averages 12.5: over a limit of 10 at the first tick.
        let mut rate = PacketRate::new(10, t0).unwrap();
        for _ in 0..50 {
            rate.received(t0);
        }
        assert_eq!(rate.received(t0 + second), Some(12.5));
    }

    #[test]
    fn an_idle_gap_decays_without_a_loop() {
        let t0 = Instant::now();
        let mut rate = PacketRate {
            limit: 100.0,
            received: 0,
            average: 40.0,
            next: t0,
        };
        // Ten seconds later: one tick (0 packets: 40 * 0.75 = 30), then ten
        // more packetless decays — ~1.69 — with `next` past now.
        assert_eq!(rate.received(t0 + Duration::from_secs(10)), None);
        assert!(rate.average > 1.5 && rate.average < 2.0, "{}", rate.average);
        assert!(rate.next > t0 + Duration::from_secs(10));
    }

    /// `ServerCommonPacketListenerImpl.handleKeepAlive`: an answer to the
    /// pending keep-alive with its id counts (and times the round trip); any
    /// other answer, or one with nothing pending, disconnects the player with
    /// `disconnect.timeout`, unless they are the singleplayer owner. A refused
    /// answer must not count as "alive" either.
    #[test]
    fn a_keep_alive_that_is_not_the_pending_one_disconnects_all_but_the_owner() {
        use super::io_pool::Verdict;
        use sunrise_protocol::ids::play::serverbound::KEEP_ALIVE;
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            singleplayer_profile: Some(("Owner".to_owned(), 1)),
            ..crate::lan::NetConfig::loopback(0, "KeepAlive".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let conn = |uuid: u128, pending: Option<i64>| PlayConn {
            sync: Arc::new(SyncData::empty()),
            payload_sender: PlayerSender::disabled(),
            payload_endpoint: crate::raw_payloads::Endpoint::shared_server(Arc::new(
                PlayerSender::disabled(),
            )),
            payload_transport: Transport::empty(),
            conn: 1,
            shared: lan.shared.clone(),
            login_attempt: None,
            name: if uuid == 1 { "Owner" } else { "p" }.to_owned(),
            required_pack: false,
            rate: None,
            watch: Arc::new(KeepAliveWatch {
                start: Instant::now(),
                alive: Arc::new(AtomicI64::new(-1)),
            }),
            latency: Arc::new(AtomicI32::new(0)),
            sent_at: pending.map(|id| (id, Instant::now())),
            next_keep_alive: Instant::now(),
            counted: None,
            undrained: Arc::default(),
            deferred: VecDeque::new(),
            deferred_bytes: 0,
            deferred_limit: MAX_DEFERRED_BYTES,
            ingress_closed: false,
        };
        let answer = |c: &mut PlayConn, id: i64| c.packet(KEEP_ALIVE, id.to_be_bytes().to_vec());
        // The pending one: accepted.
        let mut c = conn(2, Some(7));
        assert!(matches!(answer(&mut c, 7), Verdict::Go));
        assert!(c.sent_at.is_none());
        assert_eq!(c.watch.alive.load(Ordering::Relaxed), 7);
        // Another id while one is pending: kicked, and not counted as alive.
        let mut c = conn(2, Some(7));
        assert!(matches!(answer(&mut c, 8), Verdict::Kick(..)));
        assert_eq!(c.watch.alive.load(Ordering::Relaxed), -1);
        assert!(c.sent_at.is_some());
        // Nothing pending: kicked.
        let mut c = conn(2, None);
        assert!(matches!(answer(&mut c, 7), Verdict::Kick(..)));
        // The singleplayer owner is never disconnected for it, nor counted alive.
        let mut c = conn(1, Some(7));
        assert!(matches!(answer(&mut c, 8), Verdict::Go));
        assert_eq!(c.watch.alive.load(Ordering::Relaxed), -1);
    }

    /// `ServerCommonPacketListenerImpl.handleCookieResponse`: the server asks for no cookie, so a
    /// response is always unexpected and disconnects with `DISCONNECT_UNEXPECTED_QUERY`, for the
    /// singleplayer owner too (unlike a keep-alive).
    #[test]
    fn a_cookie_response_in_play_disconnects_the_player() {
        use super::io_pool::Verdict;
        use sunrise_protocol::ids::play::serverbound::{CLIENT_TICK_END, COOKIE_RESPONSE};
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            singleplayer_profile: Some(("Owner".to_owned(), 1)),
            ..crate::lan::NetConfig::loopback(0, "Cookie".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let conn = |uuid: u128| PlayConn {
            sync: Arc::new(SyncData::empty()),
            payload_sender: PlayerSender::disabled(),
            payload_endpoint: crate::raw_payloads::Endpoint::shared_server(Arc::new(
                PlayerSender::disabled(),
            )),
            payload_transport: Transport::empty(),
            conn: 1,
            shared: lan.shared.clone(),
            login_attempt: None,
            name: if uuid == 1 { "Owner" } else { "p" }.to_owned(),
            required_pack: false,
            rate: None,
            watch: Arc::new(KeepAliveWatch {
                start: Instant::now(),
                alive: Arc::new(AtomicI64::new(-1)),
            }),
            latency: Arc::new(AtomicI32::new(0)),
            sent_at: None,
            next_keep_alive: Instant::now(),
            counted: None,
            undrained: Arc::default(),
            deferred: VecDeque::new(),
            deferred_bytes: 0,
            deferred_limit: MAX_DEFERRED_BYTES,
            ingress_closed: false,
        };
        // The body after the packet's one-byte VarInt id.
        let response = play::Serverbound::CookieResponse(cfg::CookieResponse {
            key: "minecraft:test".into(),
            payload: None,
        })
        .encode();
        let expected = play::Clientbound::Disconnect(cfg::Disconnect {
            reason: translatable("multiplayer.disconnect.unexpected_query_response", &[]),
        })
        .encode();
        for uuid in [2, 1] {
            match conn(uuid).packet(COOKIE_RESPONSE, response[1..].to_vec()) {
                Verdict::Kick(text, body) => {
                    assert_eq!(text, "Unexpected custom data from client");
                    assert_eq!(body, expected);
                }
                _ => panic!("the cookie response of player {uuid} did not disconnect them"),
            }
        }
        // A packet the player may send still goes through.
        assert!(matches!(
            conn(2).packet(CLIENT_TICK_END, Vec::new()),
            Verdict::Go
        ));
    }

    fn pressure_lan(motd: &str) -> crate::lan::Lan {
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, motd.to_owned(), 8)
        };
        crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap()
    }

    fn pressure_conn(lan: &crate::lan::Lan, conn: u32) -> PlayConn {
        PlayConn {
            sync: Arc::new(SyncData::empty()),
            payload_sender: PlayerSender::disabled(),
            payload_endpoint: crate::raw_payloads::Endpoint::shared_server(Arc::new(
                PlayerSender::disabled(),
            )),
            payload_transport: Transport::empty(),
            conn,
            shared: lan.shared.clone(),
            login_attempt: None,
            name: format!("p{conn}"),
            required_pack: false,
            rate: None,
            watch: Arc::new(KeepAliveWatch {
                start: Instant::now(),
                alive: Arc::new(AtomicI64::new(-1)),
            }),
            latency: Arc::new(AtomicI32::new(0)),
            sent_at: None,
            next_keep_alive: Instant::now() + KEEP_ALIVE_EVERY,
            counted: None,
            undrained: Arc::default(),
            deferred: VecDeque::new(),
            deferred_bytes: 0,
            deferred_limit: MAX_DEFERRED_BYTES,
            ingress_closed: false,
        }
    }

    fn fill_ingress(lan: &crate::lan::Lan) -> sunrise_mod_runtime::byte_channel::Permit<NetEvent> {
        lan.shared.events.hold_test_credit_except(0)
    }

    fn rotation(yaw: f32) -> play::Serverbound {
        play::Serverbound::MovePlayerRot(play::MovePlayerRot {
            yaw,
            pitch: 0.0,
            flags: 0,
        })
    }

    fn turn(c: &mut PlayConn, yaw: f32) -> io_pool::Verdict {
        use sunrise_protocol::ids::play::serverbound::MOVE_PLAYER_ROT;
        c.packet(MOVE_PLAYER_ROT, rotation(yaw).encode()[1..].to_vec())
    }

    fn published_turns(lan: &crate::lan::Lan) -> Vec<(u32, f32)> {
        lan.poll()
            .into_iter()
            .filter_map(|receipt| match receipt.into_parts().0 {
                NetEvent::Packet(conn, packet, ..) => match *packet {
                    play::Serverbound::MovePlayerRot(r) => Some((conn, r.yaw)),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    /// A full queue is pressure: packets wait on the connection, then reach the hub in order.
    #[test]
    fn packets_refused_by_a_full_queue_wait_and_follow_in_order() {
        let lan = pressure_lan("Pressure");
        let mut c = pressure_conn(&lan, 1);
        let held = fill_ingress(&lan);
        for yaw in [1.0, 2.0, 3.0] {
            assert!(matches!(turn(&mut c, yaw), io_pool::Verdict::Go));
        }
        assert_eq!(c.deferred.len(), 3);
        assert!(published_turns(&lan).is_empty());
        drop(held);
        assert_eq!(c.tick(Instant::now()), None);
        assert!(c.deferred.is_empty());
        assert_eq!(c.deferred_bytes, 0);
        assert_eq!(published_turns(&lan), [(1, 1.0), (1, 2.0), (1, 3.0)]);
    }

    /// Only a queue whose hub is gone closes the connection as "server closed".
    #[test]
    fn a_closed_queue_closes_the_connection_as_server_closed() {
        let closed = |verdict: io_pool::Verdict| match verdict {
            io_pool::Verdict::Close(reason) => reason == "server closed",
            _ => false,
        };
        let lan = pressure_lan("Closed");
        let mut c = pressure_conn(&lan, 1);
        drop(lan);
        assert!(closed(turn(&mut c, 1.0)));
        assert!(c.ingress_closed);

        let lan = pressure_lan("ClosedWhileHeld");
        let mut c = pressure_conn(&lan, 2);
        let held = fill_ingress(&lan);
        assert!(matches!(turn(&mut c, 1.0), io_pool::Verdict::Go));
        drop(lan);
        drop(held);
        assert_eq!(c.tick(Instant::now()), None);
        assert!(c.ingress_closed);
        assert!(c.deferred.is_empty());
        assert_eq!(c.deferred_bytes, 0);
        assert!(closed(turn(&mut c, 2.0)));
    }

    /// Under pressure, only the connection holding back more than its share is kicked.
    #[test]
    fn a_connection_past_its_held_back_share_is_kicked_alone() {
        let lan = pressure_lan("Share");
        let mut flooding = pressure_conn(&lan, 1);
        let mut healthy = pressure_conn(&lan, 2);
        let charge =
            lan.shared
                .events
                .charge_of(&NetEvent::Packet(1, Box::new(rotation(0.0)), 0, None));
        flooding.deferred_limit = 2 * charge;
        let held = fill_ingress(&lan);
        for yaw in [1.0, 2.0] {
            assert!(matches!(turn(&mut flooding, yaw), io_pool::Verdict::Go));
        }
        for yaw in [4.0, 5.0] {
            assert!(matches!(turn(&mut healthy, yaw), io_pool::Verdict::Go));
        }
        let expected = play::Clientbound::Disconnect(cfg::Disconnect {
            reason: translatable("disconnect.exceeded_packet_rate", &[]),
        })
        .encode();
        match turn(&mut flooding, 3.0) {
            io_pool::Verdict::Kick(_, body) => assert_eq!(body, expected),
            _ => panic!("a connection past its held-back share was not kicked"),
        }
        assert!(flooding.deferred.is_empty());
        assert_eq!(flooding.deferred_bytes, 0);
        drop(held);
        assert_eq!(healthy.tick(Instant::now()), None);
        assert_eq!(published_turns(&lan), [(2, 4.0), (2, 5.0)]);
    }

    /// Keep-alives are still answered on the network thread while packets wait.
    #[test]
    fn a_keep_alive_is_answered_while_packets_wait() {
        use sunrise_protocol::ids::play::serverbound::KEEP_ALIVE;
        let lan = pressure_lan("KeepAlivePressure");
        let mut c = pressure_conn(&lan, 1);
        c.sent_at = Some((7, Instant::now()));
        let held = fill_ingress(&lan);
        assert!(matches!(turn(&mut c, 1.0), io_pool::Verdict::Go));
        assert!(matches!(
            c.packet(KEEP_ALIVE, 7i64.to_be_bytes().to_vec()),
            io_pool::Verdict::Go
        ));
        assert!(c.sent_at.is_none());
        assert_eq!(c.watch.alive.load(Ordering::Relaxed), 7);
        assert_eq!(c.deferred.len(), 1);
        drop(held);
        assert_eq!(c.tick(Instant::now()), None);
        assert_eq!(published_turns(&lan), [(1, 1.0)]);
    }

    fn payload_conn(
        lan: &crate::lan::Lan,
        transport: Arc<Transport>,
    ) -> (PlayConn, Box<dyn Fn() -> Vec<Vec<u8>>>) {
        let (sender, out) = PlayerSender::payload_executor_test_sender(transport.clone());
        let mut c = pressure_conn(lan, 1);
        c.payload_endpoint = crate::raw_payloads::Endpoint::shared_server(Arc::new(sender.clone()));
        c.payload_sender = sender;
        c.payload_transport = transport;
        (c, Box::new(out))
    }

    fn probe_payload(c: &mut PlayConn, byte: u8) -> io_pool::Verdict {
        channel_payload(c, crate::raw_payloads::test_support::CHANNEL, byte)
    }

    fn channel_payload(c: &mut PlayConn, channel: &str, byte: u8) -> io_pool::Verdict {
        use sunrise_protocol::ids::play::serverbound::CUSTOM_PAYLOAD;
        use sunrise_protocol::packets::custom_payload::CustomPayload;
        let body = play::Serverbound::CustomPayload(CustomPayload {
            channel: channel.into(),
            data: vec![byte],
        })
        .encode();
        c.packet(CUSTOM_PAYLOAD, body[1..].to_vec())
    }

    fn long_suggestion(c: &mut PlayConn) -> io_pool::Verdict {
        let mut w = ::sunrise_core::vanilla_bytes::Writer::new();
        w.varint(7);
        w.string(&"a".repeat(30_000));
        c.packet(COMMAND_SUGGESTION, w.data)
    }

    fn published_kinds(lan: &crate::lan::Lan) -> Vec<&'static str> {
        lan.poll()
            .into_iter()
            .map(|receipt| match receipt.into_parts().0 {
                NetEvent::Packet(_, packet, ..)
                    if matches!(*packet, play::Serverbound::Unknown(COMMAND_SUGGESTION, _)) =>
                {
                    "suggestion"
                }
                NetEvent::Packet(..) => "packet",
                NetEvent::RawPayload(_) => "payload",
                _ => "other",
            })
            .collect()
    }

    /// A small payload that would fit still waits behind the larger packet held before it.
    #[test]
    fn a_payload_never_overtakes_a_held_back_packet() {
        crate::raw_payloads::test_support::with_peer(|transport| {
            let lan = pressure_lan("PayloadOrder");
            let (mut c, out) = payload_conn(&lan, transport.clone());
            let held = fill_ingress(&lan);
            assert!(matches!(long_suggestion(&mut c), io_pool::Verdict::Go));
            drop(held);
            let Some(Deferred::Event(_, charge)) = c.deferred.front() else {
                panic!("the suggestion was not held back");
            };
            // Room for the payload's small delivery, never for the suggestion's own charge.
            let held = lan.shared.events.hold_test_credit_except(*charge);
            assert!(matches!(probe_payload(&mut c, 7), io_pool::Verdict::Go));
            assert_eq!(c.deferred.len(), 2);
            assert!(published_kinds(&lan).is_empty());
            drop(held);
            assert_eq!(c.tick(Instant::now()), None);
            assert!(c.deferred.is_empty());
            assert_eq!(published_kinds(&lan), ["suggestion", "payload"]);
            assert!(out().is_empty());
            assert!(!transport.closed());
        });
    }

    /// A main payload the full queue refuses on the maintenance turn waits, ahead of later packets.
    #[test]
    fn a_refused_main_payload_waits_instead_of_disconnecting() {
        crate::raw_payloads::test_support::with_peer(|transport| {
            let lan = pressure_lan("PayloadPressure");
            let (mut c, out) = payload_conn(&lan, transport.clone());
            assert!(matches!(probe_payload(&mut c, 1), io_pool::Verdict::Go));
            assert!(matches!(probe_payload(&mut c, 2), io_pool::Verdict::Go));
            let held = fill_ingress(&lan);
            assert!(matches!(turn(&mut c, 3.0), io_pool::Verdict::Go));
            assert_eq!(published_kinds(&lan), ["payload"]);
            let refilled = fill_ingress(&lan);
            assert_eq!(c.tick(Instant::now()), None);
            assert_eq!(c.deferred.len(), 2);
            assert!(matches!(c.deferred.front(), Some(Deferred::Payload(_))));
            assert!(out().is_empty());
            assert!(!transport.closed());
            drop((held, refilled));
            assert_eq!(c.tick(Instant::now()), None);
            assert!(c.deferred.is_empty());
            assert_eq!(published_kinds(&lan), ["payload", "packet"]);
        });
    }

    fn published_labels(lan: &crate::lan::Lan) -> Vec<String> {
        lan.poll()
            .into_iter()
            .map(|receipt| match receipt.into_parts().0 {
                NetEvent::Packet(_, packet, ..) => match *packet {
                    play::Serverbound::MovePlayerRot(r) => format!("turn {}", r.yaw),
                    _ => "packet".to_owned(),
                },
                NetEvent::RawPayload(delivery) => match &delivery.incoming.body {
                    crate::raw_payloads::Body::Payload(bytes) => format!("payload {}", bytes.0[0]),
                    crate::raw_payloads::Body::Work(_) => "work".to_owned(),
                },
                _ => "other".to_owned(),
            })
            .collect()
    }

    /// A packet held back behind a payload waiting for the previous one's turn stays behind it.
    #[test]
    fn a_packet_never_overtakes_a_payload_waiting_for_its_turn() {
        crate::raw_payloads::test_support::with_peer(|transport| {
            let lan = pressure_lan("PayloadTurns");
            let (mut c, out) = payload_conn(&lan, transport.clone());
            let held = fill_ingress(&lan);
            assert!(matches!(turn(&mut c, 1.0), io_pool::Verdict::Go));
            assert!(matches!(probe_payload(&mut c, 2), io_pool::Verdict::Go));
            assert!(matches!(probe_payload(&mut c, 3), io_pool::Verdict::Go));
            assert!(matches!(turn(&mut c, 4.0), io_pool::Verdict::Go));
            assert_eq!(c.deferred.len(), 4);
            assert!(published_labels(&lan).is_empty());
            drop(held);
            assert_eq!(c.tick(Instant::now()), None);
            assert_eq!(c.deferred.len(), 1);
            assert_eq!(published_labels(&lan), ["turn 1", "payload 2"]);
            assert_eq!(c.tick(Instant::now()), None);
            assert!(c.deferred.is_empty());
            assert_eq!(published_labels(&lan), ["payload 3", "turn 4"]);
            assert!(out().is_empty());
            assert!(!transport.closed());
        });
    }

    mod network_probe {
        use super::*;
        use mod_api::{
            HandlerThread, Hooks, IPayloadContext, IPayloadHandler, ModEntry, PayloadBytes,
            Registrar,
        };
        pub(super) const CHANNEL: &str = "network_turn_probe:message";
        pub(super) const MAIN_CHANNEL: &str = "network_turn_probe:main";
        /// A play payload run on the receiving thread that counts its calls and disconnects.
        struct Probe(Arc<AtomicUsize>);
        struct MainProbe;
        impl IPayloadHandler for MainProbe {
            fn handle(
                &self,
                _: PayloadBytes,
                _: &mut dyn IPayloadContext,
            ) -> Result<(), mod_api::PayloadHandleError> {
                Ok(())
            }
        }
        impl IPayloadHandler for Probe {
            fn handle(
                &self,
                _: PayloadBytes,
                ctx: &mut dyn IPayloadContext,
            ) -> Result<(), mod_api::PayloadHandleError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                ctx.disconnect(mod_api::Text::literal("network probe"));
                Ok(())
            }
        }
        #[mod_api::__subscriptions]
        impl Hooks for Probe {
            fn register(&self, registrar: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                registrar
                    .payload_handlers()
                    .registrar("1")
                    .executes_on(HandlerThread::Network)
                    .play_to_server(PayloadId(CHANNEL.into()), Arc::new(Probe(self.0.clone())));
                registrar
                    .payload_handlers()
                    .registrar("1")
                    .executes_on(HandlerThread::Main)
                    .play_to_server(PayloadId(MAIN_CHANNEL.into()), Arc::new(MainProbe));
            }
        }
        pub(super) fn with_peer<R>(
            calls: Arc<AtomicUsize>,
            run: impl FnOnce(Arc<Transport>) -> R,
        ) -> R {
            mod_platform::testing::with_mods(
                vec![ModEntry::new("network_turn_probe", Box::new(Probe(calls)))].into(),
                || {
                    mod_platform::__private::part_tests::install_parts_fixture(
                        mod_api::__private::mods(),
                    )
                    .unwrap();
                    let transport = Transport::capture(
                        crate::raw_payloads::Side::Server,
                        crate::raw_payloads::TEST_RECORD_OVERHEAD,
                    )
                    .unwrap();
                    assert!(transport.local.owns(CHANNEL));
                    transport
                        .accept(transport.local.manifest.entries())
                        .unwrap();
                    transport.finish_configuration().unwrap();
                    run(transport)
                },
            )
        }
    }

    /// A receiving-thread payload behind a held-back packet runs only once Game has run that packet.
    #[test]
    fn a_network_payload_waits_for_the_held_back_packet_before_it() {
        let calls = Arc::new(AtomicUsize::new(0));
        network_probe::with_peer(calls.clone(), |transport| {
            let lan = pressure_lan("NetworkTurn");
            let (mut c, _out) = payload_conn(&lan, transport.clone());
            let held = fill_ingress(&lan);
            assert!(matches!(turn(&mut c, 1.0), io_pool::Verdict::Go));
            assert!(matches!(
                channel_payload(&mut c, network_probe::CHANNEL, 2),
                io_pool::Verdict::Go
            ));
            assert_eq!(c.deferred.len(), 2);
            drop(held);
            assert_eq!(c.tick(Instant::now()), None);
            assert!(c.deferred.is_empty());
            let mut polled = lan.poll();
            assert_eq!(polled.len(), 1);
            let (running, credit) = polled.pop().unwrap().into_parts();
            assert!(matches!(&running, NetEvent::Packet(1, _, _, Some(_))));
            assert_eq!(c.tick(Instant::now()), None);
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            assert!(!transport.closed());
            drop((running, credit));
            assert_eq!(c.tick(Instant::now()), None);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(transport.closed());
        });
    }

    /// A receiving-thread payload arriving as pressure clears waits for the flushed deferred packet.
    #[test]
    fn a_network_payload_arriving_at_recovery_waits_for_the_flushed_packet() {
        for flush_before_arrival in [false, true] {
            let calls = Arc::new(AtomicUsize::new(0));
            network_probe::with_peer(calls.clone(), |transport| {
                let lan = pressure_lan("NetworkTurnRecovery");
                let (mut c, _out) = payload_conn(&lan, transport.clone());
                let held = fill_ingress(&lan);
                assert!(matches!(turn(&mut c, 1.0), io_pool::Verdict::Go));
                assert_eq!(c.deferred.len(), 1);
                drop(held);
                if flush_before_arrival {
                    assert_eq!(c.tick(Instant::now()), None);
                    assert!(c.deferred.is_empty());
                }
                assert!(matches!(
                    channel_payload(&mut c, network_probe::CHANNEL, 2),
                    io_pool::Verdict::Go
                ));
                assert!(c.deferred.is_empty());
                let mut polled = lan.poll();
                assert_eq!(polled.len(), 1);
                let (running, credit) = polled.pop().unwrap().into_parts();
                assert!(matches!(&running, NetEvent::Packet(1, _, _, Some(_))));
                assert_eq!(calls.load(Ordering::SeqCst), 0);
                assert!(!transport.closed());
                assert_eq!(c.tick(Instant::now()), None);
                assert_eq!(calls.load(Ordering::SeqCst), 0);
                assert!(!transport.closed());
                drop((running, credit));
                assert_eq!(c.tick(Instant::now()), None);
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                assert!(transport.closed());
            });
        }
    }

    /// Dropping or skipping an intervening main payload never releases a network follower before the packet's turn drops.
    #[test]
    fn a_network_payload_still_waits_if_an_intervening_main_payload_completes_first() {
        let calls = Arc::new(AtomicUsize::new(0));
        network_probe::with_peer(calls.clone(), |transport| {
            let lan = pressure_lan("NetworkTurnMainGap");
            let (mut c, _out) = payload_conn(&lan, transport.clone());
            let held = fill_ingress(&lan);
            assert!(matches!(turn(&mut c, 1.0), io_pool::Verdict::Go));
            assert!(matches!(
                channel_payload(&mut c, network_probe::MAIN_CHANNEL, 2),
                io_pool::Verdict::Go
            ));
            assert!(matches!(
                channel_payload(&mut c, network_probe::CHANNEL, 3),
                io_pool::Verdict::Go
            ));
            assert_eq!(c.deferred.len(), 3);
            drop(held);
            assert_eq!(c.tick(Instant::now()), None);
            assert!(c.deferred.is_empty());
            let mut polled = lan.poll();
            assert_eq!(polled.len(), 2);
            let main_delivery = polled.pop().unwrap();
            let (running, credit) = polled.pop().unwrap().into_parts();
            assert!(matches!(&running, NetEvent::Packet(1, _, _, Some(_))));
            drop(main_delivery);
            assert_eq!(c.tick(Instant::now()), None);
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            assert!(!transport.closed());
            drop((running, credit));
            assert_eq!(c.tick(Instant::now()), None);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(transport.closed());
        });
    }

    /// A frozen guest keeps its respawn and discards the rotation after it; the payload still waits for the respawn.
    #[test]
    fn a_network_payload_waits_for_a_retained_packet_when_a_later_one_is_discarded() {
        use sunrise_protocol::ids::play::serverbound::CLIENT_COMMAND;
        let calls = Arc::new(AtomicUsize::new(0));
        network_probe::with_peer(calls.clone(), |transport| {
            let lan = pressure_lan("NetworkTurnRetained");
            let (mut c, _out) = payload_conn(&lan, transport.clone());
            let held = fill_ingress(&lan);
            let respawn = play::Serverbound::ClientCommand(play::ClientCommand { action: 0 });
            assert!(matches!(
                c.packet(CLIENT_COMMAND, respawn.encode()[1..].to_vec()),
                io_pool::Verdict::Go
            ));
            assert!(matches!(turn(&mut c, 2.0), io_pool::Verdict::Go));
            assert!(matches!(
                channel_payload(&mut c, network_probe::CHANNEL, 3),
                io_pool::Verdict::Go
            ));
            assert_eq!(c.deferred.len(), 3);
            drop(held);
            assert_eq!(c.tick(Instant::now()), None);
            assert!(c.deferred.is_empty());
            let mut polled = lan.poll();
            assert_eq!(polled.len(), 2);
            let (rotation, rotation_credit) = polled.pop().unwrap().into_parts();
            let (retained, retained_credit) = polled.pop().unwrap().into_parts();
            assert!(matches!(
                &retained,
                NetEvent::Packet(1, packet, _, Some(_))
                    if matches!(**packet, play::Serverbound::ClientCommand(_))
            ));
            assert!(matches!(&rotation, NetEvent::Packet(1, _, _, Some(_))));
            drop((rotation, rotation_credit));
            assert_eq!(c.tick(Instant::now()), None);
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            assert!(!transport.closed());
            drop((retained, retained_credit));
            assert_eq!(c.tick(Instant::now()), None);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(transport.closed());
        });
    }

    #[cfg(feature = "net-trace")]
    fn finish_local_configuration(c: &mut Connection) {
        c.send(&login::Serverbound::LoginAcknowledged(sunrise_protocol::packets::Empty).encode())
            .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::SelectKnownPacks(p) => c
                    .send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                    .unwrap(),
                cfg::Clientbound::FinishConfiguration(_) => {
                    c.send(
                        &cfg::Serverbound::FinishConfiguration(sunrise_protocol::packets::Empty)
                            .encode(),
                    )
                    .unwrap();
                    break;
                }
                _ => {}
            }
        }
    }

    #[cfg(feature = "net-trace")]
    #[test]
    fn capture_seals_in_flight_login_drains_unpolled_join_and_refuses_nonempty_start() {
        let nonempty = tempfile::tempdir().unwrap();
        std::fs::write(nonempty.path().join("old.pkt"), b"stale\n").unwrap();
        let config = || crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "Capture".into(), 8)
        };
        let err = match crate::lan::Lan::start_in_capture_dir(
            Arc::new(crate::lan::data::SyncData::empty()),
            config(),
            nonempty.path(),
        ) {
            Ok(_) => panic!("nonempty capture directory must fail Lan startup"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);

        // A login verified before sealing must still pass the capture gate at play entry.
        let dir_sealed = tempfile::tempdir().unwrap();
        let lan = crate::lan::Lan::start_in_capture_dir(
            Arc::new(crate::lan::data::SyncData::empty()),
            config(),
            dir_sealed.path(),
        )
        .unwrap();
        let mut late = Connection::local(lan.connect_local().unwrap());
        late.reader
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        login_profile(&mut late, "LateGuest");
        lan.shared.seal_capture();
        finish_local_configuration(&mut late);
        let err = late
            .recv()
            .expect_err("sealed play gate must close late login");
        assert!(
            err.is_end_of_stream(),
            "expected EOF on sealed late login, got: {err}"
        );
        assert!(lan.poll().is_empty(), "sealed login must not emit Joined");
        drop(lan);
        let manifest = std::fs::read_to_string(dir_sealed.path().join("manifest.tsv")).unwrap();
        assert!(manifest.ends_with("# end\t0\tok\n"), "{manifest}");

        // A connection that reached play but was not yet polled by gameplay before Lan::drop
        // is closed cleanly and finalized in manifest.tsv instead of timing out as unclosed.
        let dir_unpolled = tempfile::tempdir().unwrap();
        let lan = crate::lan::Lan::start_in_capture_dir(
            Arc::new(crate::lan::data::SyncData::empty()),
            config(),
            dir_unpolled.path(),
        )
        .unwrap();
        let mut early = Connection::local(lan.connect_local().unwrap());
        early
            .reader
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        login_profile(&mut early, "EarlyGuest");
        finish_local_configuration(&mut early);
        let deadline = Instant::now() + Duration::from_secs(5);
        while lan.shared.events.stats().queued_items == 0 {
            assert!(Instant::now() < deadline, "Joined was not queued");
            std::thread::yield_now();
        }
        drop(lan);
        let err = early
            .recv()
            .expect_err("Lan::drop must close unpolled guest");
        assert!(
            err.is_end_of_stream(),
            "expected EOF on unpolled guest after Lan::drop, got: {err}"
        );
        let manifest = std::fs::read_to_string(dir_unpolled.path().join("manifest.tsv")).unwrap();
        assert!(manifest.contains("EarlyGuest-1.pkt\tok\t0"), "{manifest}");
        assert!(manifest.ends_with("# end\t1\tok\n"), "{manifest}");
        let pkt = std::fs::read_to_string(dir_unpolled.path().join("EarlyGuest-1.pkt")).unwrap();
        assert!(pkt.ends_with("# end\t0\tok\n"), "{pkt}");
    }
}

#[cfg(test)]
mod outgoing_budget_tests {
    use super::*;
    use sunrise_protocol::connection::Framing;
    fn sender(framing: Framing) -> PlayerSender {
        let pending = Arc::default();
        let outbox =
            io_pool::Outbox::new(Arc::clone(&pending), !matches!(framing, Framing::Memory))
                .unwrap();
        PlayerSender {
            payload_transport: Transport::empty(),
            virtual_host: None,
            undrained: Arc::default(),
            pending,
            cap: io_pool::PENDING_CAP,
            held: Arc::default(),
            framing,
            incarnation: outbox.incarnation(),
            to: To::Pool(
                outbox,
                Arc::new(KeepAliveWatch {
                    start: Instant::now(),
                    alive: Arc::new(AtomicI64::new(-1)),
                }),
            ),
            wire: None,
            datapack_offer: None,
            known_data_maps: None,
            config_sync_generation: 0,
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
        }
    }
    #[test]
    fn play_ping_reports_queue_admission() {
        let mut s = sender(Framing::Network(None));
        s.cap = 0;
        assert!(!s.try_send_play_ping(-1));
        assert!(s.is_live());
        let transaction = transaction_packets::Scope::begin();
        assert!(!s.try_send_play_ping(-1));
        assert!(transaction_packets::Scope::refused());
        drop(transaction);
        assert_eq!(s.queued(), (0, 0));
        assert!(s.is_live());

        s.cap = io_pool::PENDING_CAP;
        let transaction = transaction_packets::Scope::begin();
        assert!(s.try_send_play_ping(42));
        assert_eq!(s.queued().0, 0, "tentative packets cannot reach the outbox");
        drop(transaction);
        assert_eq!(s.queued(), (0, 0));
        assert!(
            s.try_send_play_ping(42),
            "admission does not require a worker wake"
        );
        assert_eq!(s.queued().0, 1);
        s.close();
        assert!(!s.try_send_play_ping(43));

        let (tx, rx) = std::sync::mpsc::channel();
        let channel = PlayerSender::new(tx, Arc::default());
        drop(rx);
        assert!(!channel.try_send_play_ping(44));
        assert_eq!(channel.queued(), (0, 0));
    }

    #[test]
    fn empty_prepared_journal_records_are_bounded_and_fully_refunded() {
        let s = sender(Framing::Memory);
        let id = PayloadId("test:raw".into());
        let cost = io_pool::charge(0) + 512;
        let mut permits = Vec::new();
        for _ in 0..io_pool::PENDING_CAP / cost {
            permits.push(s.prepare_payload(Vec::new(), &id).unwrap());
        }
        assert_eq!(s.pending.load(Ordering::Relaxed), permits.len() * cost);
        assert!(s.pending.load(Ordering::Relaxed) <= io_pool::PENDING_CAP);
        assert!(matches!(
            s.prepare_payload(Vec::new(), &id),
            Err(PayloadSendError::Backpressure)
        ));
        drop(permits.pop());
        assert_eq!(s.pending.load(Ordering::Relaxed), permits.len() * cost);
        let replacement = s.prepare_payload(Vec::new(), &id).unwrap();
        drop(replacement);
        drop(permits);
        assert_eq!(s.pending.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn prepared_reservations_refund_and_share_capacity() {
        let s = sender(Framing::Memory);
        let id = PayloadId("test:raw".into());
        let body = Vec::with_capacity(io_pool::PENDING_CAP - 4096);
        let p = s.prepare_payload(body, &id).unwrap();
        assert!(s.pending.load(Ordering::Relaxed) > io_pool::PENDING_CAP - 4096);
        assert!(matches!(
            s.prepare_payload(vec![0; 8192], &id),
            Err(PayloadSendError::Backpressure)
        ));
        drop(p);
        assert_eq!(s.pending.load(Ordering::Relaxed), 0);
        let p = s.prepare_payload(vec![0; 9 << 20], &id).unwrap();
        s.close();
        assert!(matches!(p.publish(), Err(PayloadSendError::Disconnected)));
        assert_eq!(s.pending.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn prepare_does_not_deliver_and_publish_reuses_compressed_contents() {
        let s = sender(Framing::Network(Some(32)));
        let id = PayloadId("test:raw".into());
        let body = vec![42; 10000];
        let expected = Framing::Network(Some(32)).contents(&body).unwrap();
        let p = s.prepare_payload(body, &id).unwrap();
        let To::Pool(outbox, _) = &s.to else {
            unreachable!()
        };
        assert!(outbox.queued_contents().is_empty());
        assert_eq!(p.bytes.as_ref().unwrap(), &expected);
        p.publish().unwrap();
        assert_eq!(outbox.queued_contents(), [expected]);
        let before = s.pending.load(Ordering::Relaxed);
        let hold = Holding::start();
        s.send(Vec::with_capacity(20000));
        assert_eq!(
            s.pending.load(Ordering::Relaxed),
            before + io_pool::charge(20000)
        );
        drop(hold);
        s.flush();
        let reserved = s.prepare_payload(vec![1; 400], &id).unwrap();
        assert!(s.pending.load(Ordering::Relaxed) > before + 20000);
        drop(reserved);
    }
    #[test]
    fn a_pairing_attachment_keeps_its_prepaid_credit_and_play_epoch() {
        for stale in [false, true] {
            let transport = Transport::capture(
                crate::raw_payloads::Side::Server,
                crate::lan::PAYLOAD_RECORD_OVERHEAD,
            )
            .unwrap();
            transport
                .accept(transport.local.manifest.entries())
                .unwrap();
            transport.finish_configuration().unwrap();
            let (sender, inspect) = PlayerSender::payload_executor_test_sender(transport.clone());
            let prepared = sender
                .prepare_payload(vec![2], &PayloadId("test:attachment".into()))
                .unwrap();
            let prepaid = sender.pending.load(Ordering::Relaxed);
            assert!(prepaid > 0);
            let pairing = crate::raw_payloads::HostedPreparedSend::into_pairing(
                Box::new(prepared),
                transport.epoch().unwrap(),
            );
            let mut out = vec![vec![0].into(), Body::Prepared(pairing), vec![0].into()];
            assert_eq!(sender.pending.load(Ordering::Relaxed), prepaid);
            if stale {
                transport.begin_configuration();
            }
            sender.send_tracking_bodies(&mut out);
            assert!(out.is_empty());
            let expected = if stale {
                vec![vec![0], vec![0]]
            } else {
                vec![vec![0], vec![2], vec![0]]
            };
            assert_eq!(inspect(), expected);
            let expected_charge = 2 * io_pool::charge(1) + if stale { 0 } else { prepaid };
            assert_eq!(sender.pending.load(Ordering::Relaxed), expected_charge);
        }
    }

    /// #3423: a join's first view can queue more than the limit in one burst; a memory
    /// connection (single player) outlasts it, a network client past it is closed.
    #[test]
    fn a_memory_connection_outlasts_a_burst_past_the_limit() {
        let queue = |framing| {
            let mut s = sender(framing);
            s.cap = 4096;
            for _ in 0..6 {
                s.send(vec![0; 1024]);
            }
            s
        };
        let To::Pool(outbox, _) = &queue(Framing::Memory).to else {
            unreachable!()
        };
        assert!(outbox.alive());
        let To::Pool(outbox, _) = &queue(Framing::Network(None)).to else {
            unreachable!()
        };
        assert!(!outbox.alive());
    }
    #[test]
    fn network_refuses_before_queueing_and_empty_messages_cost_space() {
        let s = sender(Framing::Network(None));
        assert!(matches!(
            s.prepare_payload(vec![0; 1 << 21], &PayloadId("test:raw".into())),
            Err(PayloadSendError::FrameTooLarge { .. })
        ));
        assert_eq!(s.pending.load(Ordering::Relaxed), 0);
        let _hold = Holding::start();
        for _ in 0..(io_pool::PENDING_CAP / io_pool::charge(0) + 10) {
            s.send(Vec::new());
        }
        assert!(s.pending.load(Ordering::Relaxed) <= io_pool::PENDING_CAP);
        assert!(s.held().bodies.len() < io_pool::PENDING_CAP / std::mem::size_of::<Vec<u8>>());
    }
}

#[cfg(test)]
mod hold_and_budget_tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use sunrise_protocol::connection::{Connection, Framing, Pipe};

    struct QuietSession {
        closed: Sender<()>,
    }
    impl io_pool::Session for QuietSession {
        fn packet(&mut self, _: i32, _: Vec<u8>) -> io_pool::Verdict {
            io_pool::Verdict::Go
        }
        fn tick(&mut self, _: Instant) -> Option<Vec<u8>> {
            None
        }
        fn left(&mut self, _: String) {}
        fn closed(&mut self) {
            let _ = self.closed.send(());
        }
    }

    fn served_sender(
        server: Connection,
        framing: Framing,
        capped: bool,
    ) -> (PlayerSender, std::sync::mpsc::Receiver<()>) {
        let pending = Arc::default();
        let outbox = io_pool::Outbox::new(Arc::clone(&pending), capped).unwrap();
        let (closed_tx, closed_rx) = channel();
        let (socket, reader, writer) = server.detach();
        io_pool::adopt(
            socket,
            (reader, writer),
            outbox.clone(),
            Box::new(QuietSession { closed: closed_tx }),
            Duration::from_secs(30),
        );
        let sender = PlayerSender {
            payload_transport: Transport::empty(),
            virtual_host: None,
            undrained: Arc::default(),
            pending,
            cap: io_pool::PENDING_CAP,
            held: Arc::default(),
            framing,
            incarnation: outbox.incarnation(),
            to: To::Pool(
                outbox,
                Arc::new(KeepAliveWatch {
                    start: Instant::now(),
                    alive: Arc::new(AtomicI64::new(-1)),
                }),
            ),
            wire: None,
            datapack_offer: None,
            known_data_maps: None,
            config_sync_generation: 0,
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
        };
        (sender, closed_rx)
    }

    fn pooled_unadopted(framing: Framing, capped: bool) -> (PlayerSender, Arc<io_pool::Outbox>) {
        let pending = Arc::default();
        let outbox = io_pool::Outbox::new(Arc::clone(&pending), capped).unwrap();
        let sender = PlayerSender {
            payload_transport: Transport::empty(),
            virtual_host: None,
            undrained: Arc::default(),
            pending,
            cap: io_pool::PENDING_CAP,
            held: Arc::default(),
            framing,
            incarnation: outbox.incarnation(),
            to: To::Pool(
                outbox.clone(),
                Arc::new(KeepAliveWatch {
                    start: Instant::now(),
                    alive: Arc::new(AtomicI64::new(-1)),
                }),
            ),
            wire: None,
            datapack_offer: None,
            known_data_maps: None,
            config_sync_generation: 0,
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
        };
        (sender, outbox)
    }

    #[test]
    fn nested_holds_release_once_at_outermost_drop() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let outer = Holding::start();
        sender.send(vec![1]);
        {
            let inner = Holding::start();
            sender.send(vec![2]);
            drop(inner);
            assert!(rx.try_recv().is_err());
        }
        sender.send(vec![3]);
        assert!(rx.try_recv().is_err());
        drop(outer);
        let Ok(Out::Packets(batch)) = rx.try_recv() else {
            panic!("expected one batched release");
        };
        assert_eq!(batch, [vec![1], vec![2], vec![3]]);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn flush_then_refill_under_one_hold_keeps_single_registry_entry_and_order() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let hold = Holding::start();
        sender.send(vec![1]);
        assert_eq!(HOLD_REGISTRY.with(|r| r.borrow().entries.len()), 1);
        sender.flush();
        let Ok(Out::Packets(first)) = rx.try_recv() else {
            panic!("expected flushed batch");
        };
        assert_eq!(first, [vec![1]]);
        sender.send(vec![2]);
        assert_eq!(HOLD_REGISTRY.with(|r| r.borrow().entries.len()), 1);
        drop(hold);
        let Ok(Out::Packets(second)) = rx.try_recv() else {
            panic!("expected released refill");
        };
        assert_eq!(second, [vec![2]]);
        assert!(sender.held().owner.is_none());
    }

    #[test]
    fn standalone_sender_releases_at_outermost_drop() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        {
            let _hold = Holding::start();
            sender.send(vec![42]);
            assert!(rx.try_recv().is_err());
        }
        let Ok(Out::Packets(batch)) = rx.try_recv() else {
            panic!("expected automatic release");
        };
        assert_eq!(batch, [vec![42]]);
    }

    #[test]
    fn send_many_panics_release_already_yielded_prefix_on_unwind() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let first_body = vec![1u8; 8];
        let first_cost = io_pool::charge(first_body.capacity());
        let item_cost = io_pool::charge(16);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _hold = Holding::start();
            sender.send(first_body);
            let iter = (0..3u8).map(|i| {
                if i == 2 {
                    panic!("iterator panic");
                }
                vec![10 + i; 16]
            });
            sender.send_many(iter);
        }));
        assert!(panicked.is_err());
        assert!(!holding_active());
        assert!(sender.held().owner.is_none());
        let Ok(Out::Packets(batch)) = rx.try_recv() else {
            panic!("expected prefix release on unwind");
        };
        assert_eq!(batch, [vec![1u8; 8], vec![10u8; 16], vec![11u8; 16]]);
        assert!(rx.try_recv().is_err());
        assert_eq!(
            sender.pending.load(Ordering::Relaxed),
            first_cost + 2 * item_cost
        );

        struct PanicInto(u8);
        impl From<PanicInto> for Body {
            fn from(value: PanicInto) -> Self {
                if value.0 == 2 {
                    panic!("into body panic");
                }
                Body::from(vec![value.0; 24])
            }
        }
        let (tx2, rx2) = channel();
        let sender2 = PlayerSender::new(tx2, Arc::default());
        let panicked2 = catch_unwind(AssertUnwindSafe(|| {
            let _hold = Holding::start();
            sender2.send_many([PanicInto(0), PanicInto(1), PanicInto(2)]);
        }));
        assert!(panicked2.is_err());
        assert!(sender2.held().owner.is_none());
        let Ok(Out::Packets(batch2)) = rx2.try_recv() else {
            panic!("expected converted prefix release on unwind");
        };
        assert_eq!(batch2, [vec![0u8; 24], vec![1u8; 24]]);
        assert!(rx2.try_recv().is_err());
        assert_eq!(
            sender2.pending.load(Ordering::Relaxed),
            2 * io_pool::charge(24)
        );
    }

    #[test]
    fn send_many_reentrant_iterator_preserves_order_and_nested_hold_threshold() {
        let (tx1, rx1) = channel();
        let (tx2, rx2) = channel();
        let s1 = PlayerSender::new(tx1, Arc::default());
        let s2 = PlayerSender::new(tx2, Arc::default());
        {
            let _hold = Holding::start();
            s1.send_many((0..3u8).map(|i| {
                s2.send_many([vec![100 + i]]);
                if i == 1 {
                    s1.send_many([vec![99]]);
                }
                vec![i]
            }));
        }
        let Ok(Out::Packets(b1)) = rx1.try_recv() else {
            panic!("expected s1 batch");
        };
        let Ok(Out::Packets(b2)) = rx2.try_recv() else {
            panic!("expected s2 batch");
        };
        assert_eq!(b1, [vec![0], vec![99], vec![1], vec![2]]);
        assert_eq!(b2, [vec![100], vec![101], vec![102]]);

        // Nested batches share Held's 1 MiB threshold immediately per item.
        let (pooled, outbox) = pooled_unadopted(Framing::Network(None), false);
        let mut saw_nested_flush = false;
        {
            let _hold = Holding::start();
            pooled.send_many((0..2u8).map(|i| {
                if i == 1 {
                    pooled.send_many([vec![2u8; 600 << 10]]);
                    saw_nested_flush =
                        outbox.queued() == 1 && pooled.held().bytes <= io_pool::HELD_FLUSH;
                }
                vec![if i == 0 { 1u8 } else { 3u8 }; 600 << 10]
            }));
            assert_eq!(outbox.queued(), 2);
            assert!(pooled.held().bytes <= io_pool::HELD_FLUSH);
        }
        assert!(saw_nested_flush);
        let contents = outbox.queued_contents();
        assert_eq!(contents.len(), 3);
        assert_eq!(
            [contents[0][0], contents[1][0], contents[2][0]],
            [1u8, 2u8, 3u8]
        );
    }

    #[test]
    fn send_many_dropping_outer_hold_publishes_directly_without_stranding() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let mut hold = Some(Holding::start());
        sender.send_many((0..3u8).map(|i| {
            if i == 1 {
                hold.take();
            }
            vec![i]
        }));
        assert!(hold.is_none());
        assert!(!holding_active());
        assert!(sender.held_is_empty());
        assert!(sender.held().owner.is_none());
        assert!(HOLD_REGISTRY.with(|r| r.borrow().entries.is_empty()));
        assert!(matches!(rx.try_recv().unwrap(), Out::Packets(b) if b == [vec![0]]));
        assert!(matches!(rx.try_recv().unwrap(), Out::Packet(b) if b == [1]));
        assert!(matches!(rx.try_recv().unwrap(), Out::Packet(b) if b == [2]));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn cross_thread_send_while_other_thread_holds_publishes_immediately() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let hold = Holding::start();
        sender.send(vec![1]);
        assert!(rx.try_recv().is_err());

        let other = sender.clone();
        std::thread::spawn(move || {
            let _other_hold = Holding::start();
            other.send(vec![2]);
        })
        .join()
        .unwrap();

        // Thread B's send must flush A's prefix and publish immediately without waiting for A.
        assert!(matches!(rx.try_recv().unwrap(), Out::Packets(b) if b == [vec![1]]));
        assert!(matches!(rx.try_recv().unwrap(), Out::Packet(b) if b == [2]));
        assert!(rx.try_recv().is_err());
        assert!(sender.held_is_empty());

        sender.send(vec![3]);
        assert!(rx.try_recv().is_err());
        drop(hold);
        assert!(matches!(rx.try_recv().unwrap(), Out::Packets(b) if b == [vec![3]]));
        assert!(sender.held().owner.is_none());

        let again = sender.clone();
        std::thread::spawn(move || {
            let _hold = Holding::start();
            again.send(vec![4]);
        })
        .join()
        .unwrap();
        assert!(matches!(rx.try_recv().unwrap(), Out::Packets(b) if b == [vec![4]]));
        assert!(sender.held().owner.is_none());
    }

    #[test]
    fn send_many_mid_batch_reserve_failure_closes_and_refunds_all() {
        // Channel sender stops on mid-batch refusal; already-admitted prefix releases on drop.
        let (tx, rx) = channel();
        let mut ch = PlayerSender::new(tx, Arc::default());
        let item_cost = io_pool::charge(16);
        ch.cap = 2 * item_cost;
        {
            let _hold = Holding::start();
            ch.send_many([vec![1; 16], vec![2; 16], vec![3; 16]]);
        }
        assert_eq!(ch.pending.load(Ordering::Relaxed), 2 * item_cost);
        assert!(
            matches!(rx.try_recv().unwrap(), Out::Packets(b) if b == [vec![1; 16], vec![2; 16]])
        );
        assert!(rx.try_recv().is_err());

        // Live served pooled sender closes and refunds all pending bytes once worker drains.
        let (a, b) = Pipe::pair();
        let client = Connection::local(a);
        let (mut pooled, closed_rx) =
            served_sender(Connection::local(b), Framing::Network(None), true);
        pooled.cap = 2 * item_cost;
        {
            let _hold = Holding::start();
            pooled.send_many([vec![1; 16], vec![2; 16], vec![3; 1024]]);
        }
        closed_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(pooled.pending.load(Ordering::Relaxed), 0);
        assert!(!pooled.is_live());
        drop(client);
    }

    #[test]
    fn send_many_flushes_incrementally_at_hold_threshold() {
        let (sender, outbox) = pooled_unadopted(Framing::Network(None), false);
        let mut saw_mid_batch_flush = false;
        let _hold = Holding::start();
        sender.send_many((0..16u8).map(|i| {
            if i == 8 && outbox.queued() > 0 {
                saw_mid_batch_flush = true;
            }
            vec![i; 256 << 10]
        }));
        assert!(saw_mid_batch_flush, "worker should see bytes mid-batch");
        assert!(sender.held().bytes <= io_pool::HELD_FLUSH);
    }

    #[test]
    fn transaction_commit_under_hold_registers_bodies_for_release() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let hold = Holding::start();
        let scope = transaction_packets::Scope::begin();
        sender.send(vec![10]);
        sender.send_batch([vec![11], vec![12]]);
        scope.finish().unwrap().publish();
        assert!(rx.try_recv().is_err());
        drop(hold);
        let Ok(Out::Packets(batch)) = rx.try_recv() else {
            panic!("expected committed batch at outermost release");
        };
        assert_eq!(batch, [vec![10], vec![11], vec![12]]);
    }

    #[test]
    fn release_on_unwind_hands_held_bodies_over() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _hold = Holding::start();
            sender.send(vec![7]);
            sender.send(vec![8]);
            panic!("tick panic");
        }));
        assert!(panicked.is_err());
        assert!(!holding_active());
        let Ok(Out::Packets(batch)) = rx.try_recv() else {
            panic!("expected release during unwind");
        };
        assert_eq!(batch, [vec![7], vec![8]]);
    }

    #[cfg(not(feature = "tracker-send-bench"))]
    #[test]
    fn second_hold_release_cycle_allocates_nothing() {
        let (_, probe_check) = sunrise_threads::allocation_probe::measure(|| Box::new([0u8; 32]));
        assert!(probe_check.calls > 0, "allocation probe must be active");
        let (sender, outbox) = pooled_unadopted(Framing::Network(None), false);
        let mut scratch = io_pool::ServeScratch::default();
        let shared = Body::shared(vec![5u8; 32]);
        // Warm held, registry, and both outbox/worker swap buffers.
        for _ in 0..2 {
            {
                let _hold = Holding::start();
                sender.send_many([shared.clone(), shared.clone()]);
            }
            outbox.test_recycle_take(&mut scratch);
        }
        let ((), counts) = sunrise_threads::allocation_probe::measure(|| {
            let _hold = Holding::start();
            sender.send_many([shared.clone(), shared.clone()]);
        });
        assert_eq!(counts.calls, 0, "steady-state cycle allocated: {counts:?}");
        assert_eq!(outbox.queued(), 2);
        outbox.test_recycle_take(&mut scratch);
        assert_eq!(sender.pending.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn high_water_hold_capacity_shrinks_after_release() {
        let (tx, _rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        {
            let _hold = Holding::start();
            for _ in 0..io_pool::HELD_KEEP + 64 {
                sender.send(Vec::new());
            }
        }
        assert_eq!(sender.held().bodies.capacity(), 0);
    }

    #[test]
    fn thread_exit_clears_owner_and_releases_held_bodies() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let worker_sender = sender.clone();
        std::thread::spawn(move || {
            let hold = Holding::start();
            worker_sender.send(vec![1]);
            std::mem::forget(hold);
        })
        .join()
        .unwrap();
        let Ok(Out::Packets(first)) = rx.try_recv() else {
            panic!("thread teardown should release held bodies");
        };
        assert_eq!(first, [vec![1]]);
        assert!(sender.held().owner.is_none());
        {
            let _hold = Holding::start();
            sender.send(vec![2]);
        }
        let Ok(Out::Packets(second)) = rx.try_recv() else {
            panic!("sender must register again after teardown");
        };
        assert_eq!(second, [vec![2]]);
    }

    #[test]
    fn reserve_near_cap_flushes_held_before_refusing() {
        let (sender, outbox) = pooled_unadopted(Framing::Network(None), true);
        let mut sender = sender;
        let chunk = vec![1u8; 256 << 10];
        let cost = io_pool::charge(chunk.capacity());
        sender.cap = cost + 1024;
        let _hold = Holding::start();
        sender.send(chunk);
        assert_eq!(outbox.queued(), 0);
        // Second send exceeds cap; reserve_with_hold_flush flushes the held prefix first.
        sender.send(vec![2u8; 256 << 10]);
        assert!(sender.held().bodies.is_empty());
        assert_eq!(outbox.queued(), 1);
        assert!(!sender.is_live());
    }

    #[test]
    fn near_cap_admission_under_paused_framing_follows_pending_cap_and_flushes_held() {
        let (sender, outbox) = pooled_unadopted(Framing::Network(None), true);
        let mut scratch = io_pool::ServeScratch::default();
        let hold = Holding::start();

        let first = vec![1u8; 900 << 10];
        let second = vec![2u8; 200 << 10];
        let third = vec![3u8; 900 << 10];
        let second_cost = io_pool::charge(second.capacity());
        let third_cost = io_pool::charge(third.capacity());
        assert!(second_cost + third_cost > io_pool::HELD_ALLOWANCE);

        sender.send(first);
        assert_eq!(outbox.queued(), 0);
        assert_eq!(sender.held().bodies.len(), 1);

        sender.send(second);
        assert_eq!(outbox.queued(), 1);
        assert_eq!(sender.held().bodies.len(), 1);

        // Worker drains first while second stays held.
        outbox.test_recycle_take(&mut scratch);
        assert_eq!(outbox.queued(), 0);
        assert_eq!(sender.pending.load(Ordering::Relaxed), second_cost);

        // Third flushes second to the outbox while the framing gate keeps it unframed.
        sender.send(third);
        assert_eq!(outbox.queued(), 1);
        assert_eq!(sender.held().bodies.len(), 1);
        let charged = sender.pending.load(Ordering::Relaxed);
        assert_eq!(charged, second_cost + third_cost);

        // Admission inside PENDING_CAP succeeds without flushing the held body.
        let exact_headroom = io_pool::PENDING_CAP - charged;
        assert!(sender.reserve_with_hold_flush(exact_headroom));
        assert_eq!(sender.pending.load(Ordering::Relaxed), io_pool::PENDING_CAP);
        assert_eq!(outbox.queued(), 1);
        assert_eq!(sender.held().bodies.len(), 1);
        assert!(sender.is_live());
        sender.pending.fetch_sub(exact_headroom, Ordering::Relaxed);

        // Past PENDING_CAP flushes the held prefix once before failing while framing stays paused.
        assert!(!sender.reserve_with_hold_flush(io_pool::MAX_PENDING));
        assert!(sender.held().bodies.is_empty());
        assert_eq!(outbox.queued(), 2);
        assert_eq!(sender.pending.load(Ordering::Relaxed), charged);
        assert!(sender.is_live());

        // With nothing held, exceeding PENDING_CAP rejects immediately.
        assert!(!sender.reserve_with_hold_flush(io_pool::MAX_PENDING));
        assert_eq!(outbox.queued(), 2);
        assert_eq!(sender.pending.load(Ordering::Relaxed), charged);

        // Once the worker drains both queued bodies, the same reservation fits PENDING_CAP.
        outbox.test_recycle_take(&mut scratch);
        assert_eq!(sender.pending.load(Ordering::Relaxed), 0);
        assert!(sender.reserve_with_hold_flush(io_pool::MAX_PENDING));
        sender
            .pending
            .fetch_sub(io_pool::MAX_PENDING, Ordering::Relaxed);

        // Sending a body past PENDING_CAP closes immediately.
        let fill = io_pool::PENDING_CAP - io_pool::charge(16);
        sender.pending.fetch_add(fill, Ordering::AcqRel);
        sender.send(vec![4u8; 32]);
        assert!(!sender.is_live());
        sender.pending.fetch_sub(fill, Ordering::Relaxed);
        drop(hold);
        assert_eq!(sender.pending.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn bounded_hold_draining_pipe_stays_alive_and_stalled_closes_at_pending_cap() {
        let (a, b) = Pipe::pair();
        let mut client = Connection::local(a);
        client
            .reader
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (sender, _closed_rx) =
            served_sender(Connection::local(b), Framing::Network(None), true);

        let chunk_len = 256 << 10;
        let chunks = 32usize;
        let (mid_hold_tx, mid_hold_rx) = channel();
        let reader = std::thread::spawn(move || {
            for seq in 0..chunks {
                let (id, payload) = client.recv().expect("client recv");
                assert_eq!(id, (seq % 127) as i32);
                assert_eq!(payload.len(), chunk_len - 1);
                assert_eq!(payload[0], (seq & 0xff) as u8);
                if seq == 3 {
                    let _ = mid_hold_tx.send(());
                }
            }
            client
        });
        let make_chunk = |seq: usize| {
            let mut v = vec![(seq & 0xff) as u8; chunk_len];
            v[0] = (seq % 127) as u8;
            v
        };
        {
            let hold = Holding::start();
            sender.send_many((0..chunks).map(make_chunk));
            assert!(sender.held().bytes <= io_pool::HELD_FLUSH);
            mid_hold_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            drop(hold);
        }
        let client = reader.join().unwrap();
        assert!(sender.is_live());
        let deadline = Instant::now() + Duration::from_secs(5);
        while sender.pending.load(Ordering::Relaxed) != 0 {
            assert!(Instant::now() < deadline, "pending did not drain to zero");
            std::thread::yield_now();
        }
        drop(client);

        // Stalled capped sender stays alive within PENDING_CAP and closes past it.
        let (stalled, _outbox) = pooled_unadopted(Framing::Network(None), true);
        let payload = vec![0u8; 1 << 20];
        let step = io_pool::charge(payload.capacity());
        let fits = io_pool::PENDING_CAP / step;
        {
            let _hold = Holding::start();
            for _ in 0..fits {
                stalled.send(vec![0u8; 1 << 20]);
                assert!(stalled.is_live(), "must stay alive within PENDING_CAP");
                assert!(stalled.held().bytes <= io_pool::HELD_FLUSH);
            }
            stalled.send(vec![0u8; 1 << 20]);
            assert!(!stalled.is_live(), "must close past PENDING_CAP");
        }
    }

    #[cfg(feature = "net-trace")]
    #[test]
    fn held_bodies_preserve_send_time_capture_ticks_across_clock_advance() {
        let (sender, outbox) = pooled_unadopted(Framing::Network(None), false);
        let clock = Arc::new(AtomicI64::new(100));
        outbox.test_attach_capture_clock(clock.clone());
        let hold = Holding::start();
        sender.send(vec![1]);
        clock.store(101, Ordering::Relaxed);
        sender.send_many([vec![2], vec![3]]);
        clock.store(102, Ordering::Relaxed);
        sender.send_batch([vec![4]]);
        clock.store(103, Ordering::Relaxed);
        drop(hold);
        assert_eq!(outbox.test_trace_ticks(), [100, 101, 101, 102]);
        assert_eq!(
            outbox.queued_contents(),
            [vec![1], vec![2], vec![3], vec![4]]
        );
    }
}

#[cfg(test)]
#[path = "datapack_offer_tests.rs"]
mod datapack_offer_tests;
