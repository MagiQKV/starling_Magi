use super::lan::LanHost;
use crate::game::server_side::lan_actions_server::turns::InstalledActor;
use crate::game::server_side::transfer::PlayerRecordHome;
use crate::game::server_side::{ServerPlayer, ServerTurn};
use mod_api::EntityId;
use std::{
    marker::PhantomData,
    num::{NonZeroU32, NonZeroU64},
};
use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
use sunrise_gameplay_common::game::player_equip::PlayerEquipGameExt2 as _;
use sunrise_gameplay_common::game::resident_state::ResidentStateGameExt1 as _;
use sunrise_gameplay_common::game::transactions::{After, BodyGuard, DeferredEffect, LevelKey};
use sunrise_gameplay_common::game::{CommonPlayer, Dim};
use sunrise_items::{equipment::Equipment, items::ItemStack};
use sunrise_mod_runtime::attachments::ResidentAttachments;
pub use sunrise_sim::lan::PlayerKey;
use sunrise_sim::lan::player_record::{PlayerBody, PlayerRecordMint};
use sunrise_sim::lan::track::ConnIncarnation;
use sunrise_sim::lan::{
    ActorIdentity, BodyCell, BodyParts, BodyPartsRef, BodyRef, ENDER_SLOTS, GuestLink,
    INVENTORY_SLOTS, ItemsMut, ItemsRef, ModeParts, ModePartsRef, PlayerBodies, PlayerParts,
    PlayerPartsRef, PlayerProgress, PlayerRecords, PlayerSlab, ProgressParts, ProgressPartsRef,
    SlabFull,
};
use sunrise_sim::store::{
    level_lifetime::LevelInstance, occupant::ServerOccupant, owner::DirectoryRow,
    owner::ServerTarget,
};
use sunrise_sim::turn_changes::{CheckedRevision, RevisionStamp};

/// A player's two boxes: in its slot between actions, in the turn while it acts.
#[derive(Default)]
pub struct PlayerRecord {
    pub common: Box<CommonPlayer>,
    pub server: Box<ServerPlayer>,
}

impl PlayerRecord {
    /// A joining guest's record: INVENTORY_SLOTS inventory, ENDER_SLOTS ender chest.
    pub fn for_guest() -> Self {
        let mut record = Self::default();
        record.common.inventory.resize(INVENTORY_SLOTS, None);
        record.server.ender_items.resize(ENDER_SLOTS, None);
        record.server.food_heard = (20, 5.0);
        record
    }

    pub fn parts(&mut self) -> PlayerParts<'_> {
        turn_parts(&mut self.common, &mut self.server)
    }

    pub fn view(&self) -> PlayerPartsRef<'_> {
        turn_view(&self.common, &self.server)
    }

    pub fn body_parts(&mut self) -> BodyParts<'_> {
        turn_body_parts(&mut self.common, &mut self.server)
    }

    pub fn body_view(&self) -> BodyPartsRef<'_> {
        turn_body_view(&self.common, &self.server)
    }

    pub fn both(&mut self) -> (PlayerParts<'_>, BodyParts<'_>) {
        turn_both(&mut self.common, &mut self.server)
    }

    /// `attachments` is the record header's map, which stays in the slab.
    pub fn progress_parts<'a>(
        &'a mut self,
        attachments: &'a mut ResidentAttachments,
    ) -> ProgressParts<'a> {
        turn_progress_parts(&mut self.common, &mut self.server, attachments)
    }

    pub fn progress_view<'a>(
        &'a self,
        attachments: &'a ResidentAttachments,
    ) -> ProgressPartsRef<'a> {
        turn_progress_view(&self.common, &self.server, attachments)
    }

    pub fn mode_parts(&mut self) -> ModeParts<'_> {
        turn_mode_parts(&mut self.common, &mut self.server)
    }

    pub fn mode_view(&self) -> ModePartsRef<'_> {
        turn_mode_view(&self.common, &self.server)
    }

    pub fn all<'a>(
        &'a mut self,
        attachments: &'a mut ResidentAttachments,
    ) -> (
        PlayerParts<'a>,
        BodyParts<'a>,
        ProgressParts<'a>,
        ModeParts<'a>,
    ) {
        turn_all(&mut self.common, &mut self.server, attachments)
    }

    pub fn all_view<'a>(
        &'a self,
        attachments: &'a ResidentAttachments,
    ) -> (
        PlayerPartsRef<'a>,
        BodyPartsRef<'a>,
        ProgressPartsRef<'a>,
        ModePartsRef<'a>,
    ) {
        turn_all_view(&self.common, &self.server, attachments)
    }
}

/// A player's mode, abilities, permission, sleep and respawn fields out of its two boxes, wherever they are.
pub fn turn_mode_parts<'a>(
    common: &'a mut CommonPlayer,
    server: &'a mut ServerPlayer,
) -> ModeParts<'a> {
    ModeParts::new(
        &mut common.mode,
        &mut common.creative,
        &mut common.previous_mode,
        &mut common.abilities,
        &mut server.permission,
        &mut common.sleeping,
        &mut common.sleep_timer,
        &mut server.woke_from,
        &mut common.spawn,
        &mut server.respawn.saved,
    )
}

pub fn turn_mode_view<'a>(common: &'a CommonPlayer, server: &'a ServerPlayer) -> ModePartsRef<'a> {
    ModePartsRef {
        mode: common.mode,
        previous_mode: common.previous_mode,
        abilities: common.abilities,
        permission: server.permission,
        sleeping: common.sleeping,
        sleep_timer: common.sleep_timer,
        woke_from: server.woke_from,
        spawn: common.spawn,
        respawn_saved: server.respawn.saved.as_ref(),
    }
}

/// A player's progression out of its two boxes, wherever they are, with its header's attachments.
pub fn turn_progress_parts<'a>(
    common: &'a mut CommonPlayer,
    server: &'a mut ServerPlayer,
    attachments: &'a mut ResidentAttachments,
) -> ProgressParts<'a> {
    ProgressParts {
        experience: &mut common.experience,
        score: &mut common.player_score,
        effects: &mut common.potion_effects,
        advancements: &mut common.adv_progress,
        advancements_changed: &mut server.adv_changed,
        recipes_unlocked: &mut server.adv_unlocked,
        data: &mut server.data,
        attachments,
    }
}

pub fn turn_progress_view<'a>(
    common: &'a CommonPlayer,
    server: &'a ServerPlayer,
    attachments: &'a ResidentAttachments,
) -> ProgressPartsRef<'a> {
    ProgressPartsRef {
        experience: common.experience,
        score: common.player_score,
        effects: &common.potion_effects,
        advancements: &common.adv_progress,
        advancements_changed: &server.adv_changed,
        recipes_unlocked: &server.adv_unlocked,
        data: &server.data,
        attachments,
    }
}

/// A player's item, body and progression state at once, from disjoint fields of its two boxes.
pub fn turn_all<'a>(
    common: &'a mut CommonPlayer,
    server: &'a mut ServerPlayer,
    attachments: &'a mut ResidentAttachments,
) -> (
    PlayerParts<'a>,
    BodyParts<'a>,
    ProgressParts<'a>,
    ModeParts<'a>,
) {
    let items = PlayerParts {
        items: ItemsMut {
            inventory: &mut common.inventory,
            armor: &mut common.armor,
            offhand: &mut common.offhand,
            equipment: &mut common.equipment,
            carried: &mut common.carried,
        },
        selected: &mut common.selected,
        craft2: &mut server.craft2,
        craft2_result: &mut server.craft2_result,
        inactive_inventory_carried: &mut server.inactive_inventory_carried,
        ender: &mut server.ender_items,
    };
    let body = BodyParts {
        body: BodyCell::new(&mut common.player, &mut server.food_heard),
        yaw: &mut common.yaw,
        pitch: &mut common.pitch,
        known_movement: &mut server.known_movement,
        presence: &mut server.presence,
        carry: &mut server.carry,
        death: &mut server.death,
    };
    let progress = ProgressParts {
        experience: &mut common.experience,
        score: &mut common.player_score,
        effects: &mut common.potion_effects,
        advancements: &mut common.adv_progress,
        advancements_changed: &mut server.adv_changed,
        recipes_unlocked: &mut server.adv_unlocked,
        data: &mut server.data,
        attachments,
    };
    let mode = ModeParts::new(
        &mut common.mode,
        &mut common.creative,
        &mut common.previous_mode,
        &mut common.abilities,
        &mut server.permission,
        &mut common.sleeping,
        &mut common.sleep_timer,
        &mut server.woke_from,
        &mut common.spawn,
        &mut server.respawn.saved,
    );
    (items, body, progress, mode)
}

pub fn turn_all_view<'a>(
    common: &'a CommonPlayer,
    server: &'a ServerPlayer,
    attachments: &'a ResidentAttachments,
) -> (
    PlayerPartsRef<'a>,
    BodyPartsRef<'a>,
    ProgressPartsRef<'a>,
    ModePartsRef<'a>,
) {
    (
        turn_view(common, server),
        turn_body_view(common, server),
        turn_progress_view(common, server, attachments),
        turn_mode_view(common, server),
    )
}

/// A player's body state out of its two boxes, wherever they are.
pub fn turn_body_parts<'a>(
    common: &'a mut CommonPlayer,
    server: &'a mut ServerPlayer,
) -> BodyParts<'a> {
    BodyParts {
        body: BodyCell::new(&mut common.player, &mut server.food_heard),
        yaw: &mut common.yaw,
        pitch: &mut common.pitch,
        known_movement: &mut server.known_movement,
        presence: &mut server.presence,
        carry: &mut server.carry,
        death: &mut server.death,
    }
}

pub fn turn_body_view<'a>(common: &'a CommonPlayer, server: &'a ServerPlayer) -> BodyPartsRef<'a> {
    BodyPartsRef {
        body: BodyRef::new(&common.player),
        yaw: common.yaw,
        pitch: common.pitch,
        known_movement: server.known_movement,
        presence: &server.presence,
        carry: &server.carry,
        death: server.death,
    }
}

/// A player's item and body state at once, from disjoint fields of its two boxes.
pub fn turn_both<'a>(
    common: &'a mut CommonPlayer,
    server: &'a mut ServerPlayer,
) -> (PlayerParts<'a>, BodyParts<'a>) {
    let items = PlayerParts {
        items: ItemsMut {
            inventory: &mut common.inventory,
            armor: &mut common.armor,
            offhand: &mut common.offhand,
            equipment: &mut common.equipment,
            carried: &mut common.carried,
        },
        selected: &mut common.selected,
        craft2: &mut server.craft2,
        craft2_result: &mut server.craft2_result,
        inactive_inventory_carried: &mut server.inactive_inventory_carried,
        ender: &mut server.ender_items,
    };
    let body = BodyParts {
        body: BodyCell::new(&mut common.player, &mut server.food_heard),
        yaw: &mut common.yaw,
        pitch: &mut common.pitch,
        known_movement: &mut server.known_movement,
        presence: &mut server.presence,
        carry: &mut server.carry,
        death: &mut server.death,
    };
    (items, body)
}

/// A player's item state out of its two boxes, wherever they are.
pub fn turn_parts<'a>(
    common: &'a mut CommonPlayer,
    server: &'a mut ServerPlayer,
) -> PlayerParts<'a> {
    PlayerParts {
        items: ItemsMut {
            inventory: &mut common.inventory,
            armor: &mut common.armor,
            offhand: &mut common.offhand,
            equipment: &mut common.equipment,
            carried: &mut common.carried,
        },
        selected: &mut common.selected,
        craft2: &mut server.craft2,
        craft2_result: &mut server.craft2_result,
        inactive_inventory_carried: &mut server.inactive_inventory_carried,
        ender: &mut server.ender_items,
    }
}

pub fn turn_view<'a>(common: &'a CommonPlayer, server: &'a ServerPlayer) -> PlayerPartsRef<'a> {
    PlayerPartsRef {
        items: ItemsRef {
            inventory: &common.inventory,
            armor: &common.armor,
            offhand: &common.offhand,
            equipment: &common.equipment,
            carried: &common.carried,
        },
        selected: common.selected,
        craft2: &server.craft2,
        craft2_result: &server.craft2_result,
        inactive_inventory_carried: &server.inactive_inventory_carried,
        ender: &server.ender_items,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    /// The record is in the turn: the player is acting.
    Turn,
    /// The record is in its slot, at rest or suspended under a nested action.
    Slot,
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retire {
    /// The player's action is open.
    Busy,
    Gone,
}

/// Proof of one `enter`, consumed by the `exit` that undoes it.
#[must_use]
pub struct ExitTicket {
    key: PlayerKey,
    depth: u32,
    serial: u32,
    _no_send: PhantomData<*const ()>,
}

/// Why the players were not at rest when a turn ended: collected as data, raised once the operands are back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum PlayerRestFault {
    ActionOpen,
    ConsoleAway,
    #[cfg(any(test, feature = "test-support"))]
    Forged,
    Installed,
    FrameOpen,
    ConsoleBody,
    LeaseOpen(u32),
    #[cfg(debug_assertions)]
    Slab(&'static str),
    #[cfg(debug_assertions)]
    Links(&'static str),
}

impl std::fmt::Display for PlayerRestFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ActionOpen => f.write_str("a player action is open"),
            Self::ConsoleAway => f.write_str("the console's record is not in the turn"),
            #[cfg(any(test, feature = "test-support"))]
            Self::Forged => f.write_str("a forged actor is left at rest"),
            Self::Installed => f.write_str("an installed actor is left at rest"),
            Self::FrameOpen => f.write_str("an actor frame outlived its scope"),
            Self::ConsoleBody => f.write_str("the console holds a body outside a lease"),
            Self::LeaseOpen(depth) => write!(f, "a console body is still leased ({depth} deep)"),
            #[cfg(debug_assertions)]
            Self::Slab(why) | Self::Links(why) => f.write_str(why),
        }
    }
}

/// A member of the open action stack other than the actor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Member {
    Console,
    Player(PlayerKey),
}

/// One suspended stack member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Suspension {
    pub member: Member,
    /// The level its body was in when it was suspended.
    pub level: Dim,
    /// The player whose action suspended it, and that player's connection.
    pub by: PlayerKey,
    pub by_conn: u32,
}

/// Suspended members, innermost first; walks `Outer` links, allocates nothing.
pub struct Suspensions<'a> {
    players: &'a Players,
    by: Option<PlayerKey>,
}

impl Iterator for Suspensions<'_> {
    type Item = Suspension;

    fn next(&mut self) -> Option<Self::Item> {
        let by = self.by?;
        let slot = self.players.live(by)?;
        let outer = match &slot.state {
            State::Acting { outer, .. } | State::Suspended { outer, .. } => *outer,
            State::Home(_) => {
                self.by = None;
                return None;
            }
        };
        let by_conn = slot.header.identity.conn;
        match outer {
            Outer::Console => {
                self.by = None;
                let ConsoleSlot::Suspended { level, .. } = &self.players.console else {
                    return None;
                };
                Some(Suspension {
                    member: Member::Console,
                    level: *level,
                    by,
                    by_conn,
                })
            }
            Outer::Player(key) => {
                self.by = Some(key);
                let Some(PlayerSlot {
                    state: State::Suspended { level, .. },
                    ..
                }) = self.players.live(key)
                else {
                    self.by = None;
                    return None;
                };
                Some(Suspension {
                    member: Member::Player(key),
                    level: *level,
                    by,
                    by_conn,
                })
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForgedActor {
    pub conn: Option<u32>,
    pub uuid: Option<u128>,
    pub entity: Option<u32>,
    pub name: Option<String>,
    pub fake: bool,
}

/// One attachment registration claim; a retained original keeps its own, a replacement gets a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::game) struct RegistrationId(NonZeroU64);

/// The claim a header's attachment map is registered under: its record, the body and the claim itself.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct AttachmentRegistration {
    pub key: PlayerKey,
    pub body: BodyGuard,
    pub claim: RegistrationId,
}

/// A removed original's attachment map and claim, kept apart from the replacement's header until it is placed.
#[allow(dead_code)]
pub(in crate::game) struct RetainedAttachments {
    pub claim: AttachmentRegistration,
    pub map: ResidentAttachments,
}

/// A record's stationary part: it stays in the slab while the boxes move into a turn.
#[allow(dead_code)]
pub struct PlayerHeader {
    pub(in crate::game) attachments: ResidentAttachments,
    pub(in crate::game) registration: Option<AttachmentRegistration>,
    pub(in crate::game) identity: ActorIdentity,
    pub(in crate::game) in_stack: bool,
}

impl PlayerHeader {
    fn new(identity: ActorIdentity) -> Self {
        Self {
            attachments: ResidentAttachments::default(),
            registration: None,
            identity,
            in_stack: false,
        }
    }
}

#[derive(Clone, Copy)]
enum Outer {
    Console,
    Player(PlayerKey),
}

enum State {
    Home(PlayerRecord),
    Acting {
        outer: Outer,
        serial: u32,
    },
    Suspended {
        record: PlayerRecord,
        outer: Outer,
        serial: u32,
        level: Dim,
        by: PlayerKey,
    },
}

/// One live record's slab slot: the stationary header, where its boxes are, and the slab's own bookkeeping.
struct PlayerSlot {
    header: PlayerHeader,
    state: State,
    link: GuestLink,
    fault_epoch: u32,
}

enum Slot {
    Vacant {
        generation: NonZeroU32,
        next_free: Option<u32>,
    },
    /// Its generation ran out: the slot is never reused, so no key ever repeats.
    Retired,
    Live {
        generation: NonZeroU32,
        slot: PlayerSlot,
    },
}

enum ConsoleSlot {
    Home(PlayerRecord),
    InTurn,
    Suspended {
        record: PlayerRecord,
        level: Dim,
        by: PlayerKey,
    },
}

/// Every server player's record by key; the acting one's boxes are in the turn.
pub struct Players {
    slots: Vec<Slot>,
    free: Option<u32>,
    console: ConsoleSlot,
    console_header: PlayerHeader,
    /// The console's crash save is skipped after a fault inside its lease.
    pub(in crate::game) console_faulted: bool,
    #[cfg(any(test, feature = "test-support"))]
    console_held: bool,
    claims: u64,
    actor: Option<PlayerKey>,
    installed: Option<InstalledActor>,
    depth: u32,
    serial: u32,
    live_in_stack: u32,
    fault_epoch: u32,
    departing: Vec<PlayerKey>,
    /// Moves on a join, a leave, an identity change or a body homed; an action entering or leaving moves only boxes.
    actor_revision: CheckedRevision,
    /// Moves when a record's guest link, connection, departure or connection incarnation changes.
    connection_revision: CheckedRevision,
    #[cfg(any(test, feature = "test-support"))]
    forged: ForgedActor,
}

impl Default for Players {
    fn default() -> Self {
        Self::new()
    }
}

impl Players {
    /// The console's record is not here yet: `put_console` rests it.
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: None,
            console: ConsoleSlot::InTurn,
            console_header: PlayerHeader::new(ActorIdentity {
                conn: u32::MAX,
                uuid: 0,
                entity_id: 0,
                fake: false,
                name: Box::default(),
            }),
            console_faulted: false,
            #[cfg(any(test, feature = "test-support"))]
            console_held: false,
            claims: 0,
            actor: None,
            installed: None,
            depth: 0,
            serial: 0,
            live_in_stack: 0,
            fault_epoch: 1,
            departing: Vec::new(),
            actor_revision: CheckedRevision::new(),
            connection_revision: CheckedRevision::new(),
            #[cfg(any(test, feature = "test-support"))]
            forged: ForgedActor::default(),
        }
    }

    #[allow(dead_code)]
    pub(in crate::game) fn actor_revision(&self) -> RevisionStamp {
        self.actor_revision.stamp()
    }

    #[allow(dead_code)]
    pub(in crate::game) fn connection_revision(&self) -> RevisionStamp {
        self.connection_revision.stamp()
    }

    /// Records a player state change made outside the slab.
    pub(in crate::game) fn stamp_actor(&mut self) -> RevisionStamp {
        self.actor_revision.bump()
    }

    /// Records a connection change made outside the slab.
    pub(in crate::game) fn stamp_connection(&mut self) -> RevisionStamp {
        self.connection_revision.bump()
    }

    /// Records a record home settled from `prev` to `next`: a new level or body moves the actor revision, a new connection the connection revision.
    pub(in crate::game) fn note_home_settled(
        &mut self,
        prev: Option<PlayerRecordHome>,
        next: PlayerRecordHome,
    ) {
        if prev.is_none_or(|home| (home.level, home.body) != (next.level, next.body)) {
            self.stamp_actor();
        }
        if prev.is_none_or(|home| home.conn != next.conn) {
            self.stamp_connection();
        }
    }

    fn live(&self, key: PlayerKey) -> Option<&PlayerSlot> {
        match self.slots.get(key.index() as usize)? {
            Slot::Live { generation, slot } if *generation == key.generation() => Some(slot),
            _ => None,
        }
    }

    fn live_mut(&mut self, key: PlayerKey) -> Option<&mut PlayerSlot> {
        match self.slots.get_mut(key.index() as usize)? {
            Slot::Live { generation, slot } if *generation == key.generation() => Some(slot),
            _ => None,
        }
    }

    fn state_mut(&mut self, key: PlayerKey) -> &mut State {
        match self.live_mut(key) {
            Some(slot) => &mut slot.state,
            None => unreachable!("a player in the stack stays allocated"),
        }
    }

    /// The identity a record was allocated with.
    pub fn identity(&self, key: PlayerKey) -> Option<&ActorIdentity> {
        self.live(key).map(|slot| &slot.header.identity)
    }

    /// The stationary header of a live record, the console's included.
    pub(in crate::game) fn header(&self, key: PlayerKey) -> Option<&PlayerHeader> {
        if key == PlayerKey::CONSOLE {
            return Some(&self.console_header);
        }
        self.live(key).map(|slot| &slot.header)
    }

    pub(in crate::game) fn header_mut(&mut self, key: PlayerKey) -> Option<&mut PlayerHeader> {
        if key == PlayerKey::CONSOLE {
            return Some(&mut self.console_header);
        }
        self.live_mut(key).map(|slot| &mut slot.header)
    }

    /// A live record's attachment map, which stays in its header while the record acts.
    pub fn attachments(&self, key: PlayerKey) -> Option<&ResidentAttachments> {
        self.header(key).map(|header| &header.attachments)
    }

    pub fn attachments_mut(&mut self, key: PlayerKey) -> Option<&mut ResidentAttachments> {
        self.header_mut(key).map(|header| &mut header.attachments)
    }

    /// A record at rest or suspended with its header's attachment map; none for the acting player.
    pub fn record_and_attachments(
        &self,
        key: PlayerKey,
    ) -> Option<(&PlayerRecord, &ResidentAttachments)> {
        if key == PlayerKey::CONSOLE {
            return self
                .console()
                .map(|record| (record, &self.console_header.attachments));
        }
        let slot = self.live(key)?;
        match &slot.state {
            State::Home(record) | State::Suspended { record, .. } => {
                Some((record, &slot.header.attachments))
            }
            State::Acting { .. } => None,
        }
    }

    pub fn record_and_attachments_mut(
        &mut self,
        key: PlayerKey,
    ) -> Option<(&mut PlayerRecord, &mut ResidentAttachments)> {
        if key == PlayerKey::CONSOLE {
            return match &mut self.console {
                ConsoleSlot::Home(record) | ConsoleSlot::Suspended { record, .. } => {
                    Some((record, &mut self.console_header.attachments))
                }
                ConsoleSlot::InTurn => None,
            };
        }
        let PlayerSlot { header, state, .. } = self.live_mut(key)?;
        match state {
            State::Home(record) | State::Suspended { record, .. } => {
                Some((record, &mut header.attachments))
            }
            State::Acting { .. } => None,
        }
    }

    /// The installed actor's header: the acting player's, else the console's while its boxes are in the turn.
    pub(in crate::game) fn installed_header(&self) -> Option<&PlayerHeader> {
        match self.actor {
            Some(key) => self.header(key),
            None => matches!(self.console, ConsoleSlot::InTurn).then_some(&self.console_header),
        }
    }

    pub(in crate::game) fn installed_header_mut(&mut self) -> Option<&mut PlayerHeader> {
        match self.actor {
            Some(key) => self.header_mut(key),
            None => matches!(self.console, ConsoleSlot::InTurn).then_some(&mut self.console_header),
        }
    }

    /// The header of `conn`'s listed row.
    pub(in crate::game) fn guest_header_mut(
        &mut self,
        host: &LanHost,
        conn: u32,
    ) -> Option<&mut PlayerHeader> {
        self.header_mut(Self::key_of(host, conn)?)
    }

    /// The mod-facing record token of a live key.
    pub(in crate::game) fn record_token(&self, key: PlayerKey) -> Option<mod_api::PlayerRecord> {
        self.header(key).map(|_| PlayerRecordMint::mint(key))
    }

    /// The live key a token names; a retired record's token finds nothing.
    pub(in crate::game) fn key_of_token(&self, record: mod_api::PlayerRecord) -> Option<PlayerKey> {
        let key = PlayerRecordMint::key_of(record)?;
        self.header(key).map(|_| key)
    }

    /// The exact body of a record at rest or suspended; the acting body is read from the turn.
    pub(in crate::game) fn player_body_of(&self, key: PlayerKey) -> Option<PlayerBody> {
        self.current_player_body(key)
    }

    /// Gives `key`'s header a fresh claim for `body`; the caller retains the claim it replaces first.
    #[allow(dead_code)]
    pub(in crate::game) fn claim_attachments(
        &mut self,
        key: PlayerKey,
        body: BodyGuard,
    ) -> Option<AttachmentRegistration> {
        self.header(key)?;
        self.claims += 1;
        let claim = RegistrationId(NonZeroU64::new(self.claims).expect("claims start at 1"));
        let registration = AttachmentRegistration { key, body, claim };
        self.header_mut(key)?.registration = Some(registration);
        self.stamp_actor();
        Some(registration)
    }

    /// Allocates a record for `identity`. The key's slot is `Detached` until a row lists it.
    pub fn allocate_with(
        &mut self,
        identity: ActorIdentity,
        record: PlayerRecord,
    ) -> Result<PlayerKey, SlabFull> {
        let key = self.allocate_slot(PlayerSlot {
            header: PlayerHeader::new(identity),
            state: State::Home(record),
            link: GuestLink::Detached,
            fault_epoch: 0,
        })?;
        self.stamp_actor();
        Ok(key)
    }

    fn allocate_slot(&mut self, slot: PlayerSlot) -> Result<PlayerKey, SlabFull> {
        if let Some(index) = self.free {
            let Slot::Vacant {
                generation,
                next_free,
            } = self.slots[index as usize]
            else {
                unreachable!("the free list holds vacant slots");
            };
            self.free = next_free;
            self.slots[index as usize] = Slot::Live { generation, slot };
            return Ok(PlayerKey::from_parts(index, generation));
        }
        let index = u32::try_from(self.slots.len())
            .ok()
            .filter(|&index| index != u32::MAX)
            .ok_or(SlabFull)?;
        let generation = NonZeroU32::MIN;
        self.slots.push(Slot::Live { generation, slot });
        Ok(PlayerKey::from_parts(index, generation))
    }

    /// Frees the slot of a live `key`, whatever its state: callers check `Busy` first.
    fn free_slot(&mut self, key: PlayerKey) -> State {
        let index = key.index();
        let slot = &mut self.slots[index as usize];
        let Slot::Live { generation, .. } = *slot else {
            unreachable!("checked live above");
        };
        let next = match generation.checked_add(1) {
            Some(generation) => Slot::Vacant {
                generation,
                next_free: self.free,
            },
            None => Slot::Retired,
        };
        let Slot::Live { slot: freed, .. } = std::mem::replace(slot, next) else {
            unreachable!("checked live above");
        };
        if !matches!(slot, Slot::Retired) {
            self.free = Some(index);
        }
        self.stamp_actor();
        self.stamp_connection();
        freed.state
    }

    pub fn home(&self, key: PlayerKey) -> Home {
        if key == PlayerKey::CONSOLE {
            return match self.console {
                ConsoleSlot::InTurn => Home::Turn,
                ConsoleSlot::Home(_) | ConsoleSlot::Suspended { .. } => Home::Slot,
            };
        }
        match self.live(key) {
            None => Home::Gone,
            Some(_) if self.actor == Some(key) => Home::Turn,
            Some(_) => Home::Slot,
        }
    }

    pub fn actor(&self) -> Option<PlayerKey> {
        self.actor
    }

    /// The actor an `ActorScope` installed: none while the console acts at rest.
    pub(in crate::game) fn installed(&self) -> Option<InstalledActor> {
        self.installed
    }

    /// Written only by `ActorScope` at entry and exit and by a same-level rebody.
    pub(in crate::game) fn install(&mut self, actor: Option<InstalledActor>) {
        self.installed = actor;
    }

    /// Whether `key`'s action is open, acting or suspended; read from its header.
    pub fn is_busy(&self, key: PlayerKey) -> bool {
        self.live(key).is_some_and(|slot| slot.header.in_stack)
    }

    /// Whether a test fixture holds a console body for the rest of its life.
    pub(in crate::game) fn console_held(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.console_held
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            false
        }
    }

    /// Marks the fixture's console lease as held; true when this call took it.
    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::game) fn hold_console(&mut self) -> bool {
        !std::mem::replace(&mut self.console_held, true)
    }

    /// The acting player's slab identity, or `None` while the console acts.
    pub fn actor_identity(&self) -> Option<&ActorIdentity> {
        self.actor.and_then(|key| self.identity(key))
    }

    pub fn actor_conn(&self) -> Option<u32> {
        if let Some(id) = self.actor_identity() {
            return Some(id.conn);
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.forged.conn
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            None
        }
    }

    pub fn actor_uuid(&self) -> Option<u128> {
        if let Some(id) = self.actor_identity() {
            return Some(id.uuid);
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.forged.uuid
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            None
        }
    }

    pub fn actor_entity(&self) -> Option<u32> {
        if let Some(id) = self.actor_identity() {
            return Some(id.entity_id as u32);
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.forged.entity
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            None
        }
    }

    pub fn actor_name(&self) -> Option<&str> {
        if let Some(id) = self.actor_identity() {
            return Some(&id.name);
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.forged.name.as_deref()
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            None
        }
    }

    pub fn actor_fake(&self) -> bool {
        if let Some(id) = self.actor_identity() {
            return id.fake;
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.forged.fake
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            false
        }
    }

    /// Whether `conn` is acting or suspended in an open action stack.
    pub fn conn_in_action(&self, conn: u32) -> bool {
        self.stack_conns().any(|c| c == conn)
    }

    /// Whether `conn` is suspended beneath an inner player action.
    pub fn conn_suspended(&self, conn: u32) -> bool {
        self.suspension_of_conn(conn).is_some()
    }

    /// Suspended stack members, innermost first, without allocating.
    pub fn suspensions(&self) -> Suspensions<'_> {
        Suspensions {
            players: self,
            by: self.actor,
        }
    }

    /// Suspension metadata for `member` if it is currently suspended.
    pub fn suspension(&self, member: Member) -> Option<Suspension> {
        let (level, by) = match member {
            Member::Console => match &self.console {
                ConsoleSlot::Suspended { level, by, .. } => (*level, *by),
                ConsoleSlot::Home(_) | ConsoleSlot::InTurn => return None,
            },
            Member::Player(key) => match &self.live(key)?.state {
                State::Suspended { level, by, .. } => (*level, *by),
                State::Home(_) | State::Acting { .. } => return None,
            },
        };
        let by_conn = self.identity(by)?.conn;
        Some(Suspension {
            member,
            level,
            by,
            by_conn,
        })
    }

    /// Suspension metadata for a suspended player matching `conn`.
    pub fn suspension_of_conn(&self, conn: u32) -> Option<Suspension> {
        self.suspensions().find(|s| match s.member {
            Member::Console => false,
            Member::Player(key) => self.identity(key).is_some_and(|id| id.conn == conn),
        })
    }

    /// Resting or suspended record for `member`.
    pub fn record(&self, member: Member) -> Option<&PlayerRecord> {
        match member {
            Member::Console => self.console(),
            Member::Player(key) => self.get(key),
        }
    }

    /// Mutable resting or suspended record for `member`.
    pub fn record_mut(&mut self, member: Member) -> Option<&mut PlayerRecord> {
        match member {
            Member::Console => self.console_mut(),
            Member::Player(key) => self.get_mut(key),
        }
    }

    /// Refreshes slab identity from the guest row; clones `name` only when it differs.
    pub fn sync_identity(
        &mut self,
        key: PlayerKey,
        conn: u32,
        uuid: u128,
        entity_id: i32,
        fake: bool,
        name: &str,
    ) {
        self.sync_identity_inner(key, conn, uuid, entity_id, fake, name, true);
    }

    /// Updates the console header's identity for a temporary lease without stamping committed revisions.
    pub(in crate::game) fn sync_console_lease_identity(
        &mut self,
        uuid: u128,
        entity_id: i32,
        fake: bool,
        name: &str,
    ) {
        self.sync_identity_inner(
            PlayerKey::CONSOLE,
            u32::MAX,
            uuid,
            entity_id,
            fake,
            name,
            false,
        );
    }

    fn sync_identity_inner(
        &mut self,
        key: PlayerKey,
        conn: u32,
        uuid: u128,
        entity_id: i32,
        fake: bool,
        name: &str,
        stamp: bool,
    ) {
        let Some(header) = self.header_mut(key) else {
            return;
        };
        let identity = &mut header.identity;
        let conn_changed = identity.conn != conn;
        let actor_changed = (identity.uuid, identity.entity_id, identity.fake)
            != (uuid, entity_id, fake)
            || identity.name.as_ref() != name;
        identity.conn = conn;
        identity.uuid = uuid;
        identity.entity_id = entity_id;
        identity.fake = fake;
        if identity.name.as_ref() != name {
            identity.name = Box::from(name);
        }
        if stamp {
            if conn_changed {
                self.stamp_connection();
            }
            if actor_changed {
                self.stamp_actor();
            }
        }
    }

    /// Test-only identity the actor accessors report while no player acts.
    #[cfg(any(test, feature = "test-support"))]
    pub fn forged_actor(&mut self) -> &mut ForgedActor {
        &mut self.forged
    }

    /// Whether a player's action is open, however deep.
    pub fn in_player_action(&self) -> bool {
        self.actor.is_some() || self.depth > 0
    }

    pub(in crate::game) fn depth(&self) -> u32 {
        self.depth
    }

    pub fn is_suspended(&self, key: PlayerKey) -> bool {
        if key == PlayerKey::CONSOLE {
            return matches!(self.console, ConsoleSlot::Suspended { .. });
        }
        matches!(
            self.live(key),
            Some(PlayerSlot {
                state: State::Suspended { .. },
                ..
            })
        )
    }

    /// The record at rest or suspended; none for the acting player, whose record is in the turn.
    pub fn get(&self, key: PlayerKey) -> Option<&PlayerRecord> {
        if key == PlayerKey::CONSOLE {
            return self.console();
        }
        match &self.live(key)?.state {
            State::Home(record) | State::Suspended { record, .. } => Some(record),
            State::Acting { .. } => None,
        }
    }

    pub fn get_mut(&mut self, key: PlayerKey) -> Option<&mut PlayerRecord> {
        if key == PlayerKey::CONSOLE {
            return self.console_mut();
        }
        match &mut self.live_mut(key)?.state {
            State::Home(record) | State::Suspended { record, .. } => Some(record),
            State::Acting { .. } => None,
        }
    }

    /// Distinct keys' records at once; `None` if any key is stale, acting, or repeated.
    pub fn get_disjoint_mut<const N: usize>(
        &mut self,
        keys: [PlayerKey; N],
    ) -> Option<[&mut PlayerRecord; N]> {
        for (at, key) in keys.iter().enumerate() {
            if *key == PlayerKey::CONSOLE {
                return None;
            }
            self.get(*key)?;
            if keys[..at].contains(key) {
                return None;
            }
        }
        let slots = self
            .slots
            .get_disjoint_mut(keys.map(|key| key.index() as usize))
            .ok()?;
        Some(slots.map(|slot| match slot {
            Slot::Live {
                slot:
                    PlayerSlot {
                        state: State::Home(record) | State::Suspended { record, .. },
                        ..
                    },
                ..
            } => record,
            _ => unreachable!("checked present above"),
        }))
    }

    /// Live records in slot order, those whose player is not acting.
    pub fn iter(&self) -> impl Iterator<Item = (PlayerKey, &PlayerRecord)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| match slot {
                Slot::Live {
                    generation,
                    slot:
                        PlayerSlot {
                            state: State::Home(record) | State::Suspended { record, .. },
                            ..
                        },
                } => Some((PlayerKey::from_parts(index as u32, *generation), record)),
                _ => None,
            })
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (PlayerKey, &mut PlayerRecord)> {
        self.slots
            .iter_mut()
            .enumerate()
            .filter_map(|(index, slot)| match slot {
                Slot::Live {
                    generation,
                    slot:
                        PlayerSlot {
                            state: State::Home(record) | State::Suspended { record, .. },
                            ..
                        },
                } => Some((PlayerKey::from_parts(index as u32, *generation), record)),
                _ => None,
            })
    }

    /// The key of the listed row for `conn`.
    pub fn key_of(host: &LanHost, conn: u32) -> Option<PlayerKey> {
        let guests = &host.hub.guests;
        guests.connection_index(conn).map(|i| guests[i].player)
    }

    /// A row's key, or the key of a departing player whose row has already left the list.
    pub(in crate::game) fn locate(&self, host: &LanHost, conn: u32) -> Option<PlayerKey> {
        Self::key_of(host, conn)
            .filter(|key| self.live(*key).is_some())
            .or_else(|| {
                self.departing
                    .iter()
                    .copied()
                    .find(|key| self.identity(*key).is_some_and(|id| id.conn == conn))
            })
    }

    pub fn by_conn(&self, host: &LanHost, conn: u32) -> Option<&PlayerRecord> {
        self.get(self.locate(host, conn)?)
    }

    pub fn by_conn_mut(&mut self, host: &LanHost, conn: u32) -> Option<&mut PlayerRecord> {
        let key = self.locate(host, conn)?;
        self.get_mut(key)
    }

    pub fn contains_conn(&self, host: &LanHost, conn: u32) -> bool {
        self.by_conn(host, conn).is_some()
    }

    pub fn console_at_home(&self) -> bool {
        matches!(self.console, ConsoleSlot::Home(_))
    }

    /// The console's record, out of its slot for a turn; none when it is not at rest.
    pub fn take_console(&mut self) -> Option<PlayerRecord> {
        match std::mem::replace(&mut self.console, ConsoleSlot::InTurn) {
            ConsoleSlot::Home(record) => Some(record),
            other => {
                self.console = other;
                None
            }
        }
    }

    pub fn put_console(&mut self, record: PlayerRecord) {
        debug_assert!(
            matches!(self.console, ConsoleSlot::InTurn),
            "the console's record was already at rest"
        );
        self.console = ConsoleSlot::Home(record);
    }

    /// The console's record while a player acts in its turn, if it is at rest or suspended.
    pub fn console(&self) -> Option<&PlayerRecord> {
        match &self.console {
            ConsoleSlot::Home(record) | ConsoleSlot::Suspended { record, .. } => Some(record),
            ConsoleSlot::InTurn => None,
        }
    }

    /// The console's record while a player acts in its turn, if it is at rest or suspended.
    pub fn console_mut(&mut self) -> Option<&mut PlayerRecord> {
        match &mut self.console {
            ConsoleSlot::Home(record) | ConsoleSlot::Suspended { record, .. } => Some(record),
            ConsoleSlot::InTurn => None,
        }
    }

    /// Swaps `key`'s boxes with the turn's; refuses an acting, suspended or gone player and changes nothing.
    #[allow(clippy::result_unit_err)]
    pub fn enter(
        &mut self,
        key: PlayerKey,
        lp: &mut ServerTurn,
        outer_level: Dim,
    ) -> Result<ExitTicket, ()> {
        self.enter_boxes(key, &mut lp.common.pl, &mut lp.pl, outer_level)
    }

    fn enter_boxes(
        &mut self,
        key: PlayerKey,
        common: &mut Box<CommonPlayer>,
        server: &mut Box<ServerPlayer>,
        outer_level: Dim,
    ) -> Result<ExitTicket, ()> {
        if !matches!(
            self.live(key),
            Some(PlayerSlot {
                state: State::Home(_),
                ..
            })
        ) {
            return Err(());
        }
        let outer = match self.actor {
            Some(actor) => Outer::Player(actor),
            None if matches!(self.console, ConsoleSlot::InTurn) => Outer::Console,
            None => return Err(()),
        };
        let serial = self.serial.wrapping_add(1);
        let State::Home(mut record) =
            std::mem::replace(self.state_mut(key), State::Acting { outer, serial })
        else {
            unreachable!("checked at home above");
        };
        std::mem::swap(&mut record.common, common);
        std::mem::swap(&mut record.server, server);
        match outer {
            Outer::Console => {
                self.console = ConsoleSlot::Suspended {
                    record,
                    level: outer_level,
                    by: key,
                };
            }
            Outer::Player(previous) => {
                let state = self.state_mut(previous);
                let State::Acting {
                    outer: before,
                    serial: before_serial,
                } = *state
                else {
                    unreachable!("the actor's slot is acting");
                };
                *state = State::Suspended {
                    record,
                    outer: before,
                    serial: before_serial,
                    level: outer_level,
                    by: key,
                };
            }
        }
        self.serial = serial;
        self.actor = Some(key);
        self.depth += 1;
        self.live_in_stack += 1;
        self.header_mut(key)
            .expect("an entered player stays allocated")
            .in_stack = true;
        Ok(ExitTicket {
            key,
            depth: self.depth,
            serial,
            _no_send: PhantomData,
        })
    }

    /// Undoes the `enter` that made `ticket`; a ticket that is not the stack's top comes back unused, with nothing changed.
    pub fn exit(&mut self, ticket: ExitTicket, lp: &mut ServerTurn) -> Result<(), ExitTicket> {
        self.exit_boxes(ticket, &mut lp.common.pl, &mut lp.pl)
    }

    fn exit_boxes(
        &mut self,
        ticket: ExitTicket,
        common: &mut Box<CommonPlayer>,
        server: &mut Box<ServerPlayer>,
    ) -> Result<(), ExitTicket> {
        let top = match self.live(ticket.key) {
            Some(PlayerSlot {
                state: State::Acting { serial, .. },
                ..
            }) => Some(*serial),
            _ => None,
        };
        if self.actor != Some(ticket.key)
            || self.depth != ticket.depth
            || top != Some(ticket.serial)
        {
            return Err(ticket);
        }
        self.unwind_one(common, server);
        Ok(())
    }

    /// Pops the acting player: its boxes go home and the outer actor's come back into the turn.
    fn unwind_one(&mut self, common: &mut Box<CommonPlayer>, server: &mut Box<ServerPlayer>) {
        let key = self.actor.expect("a player is acting");
        let State::Acting { outer, .. } = *self.state_mut(key) else {
            unreachable!("the actor's slot is acting");
        };
        let mut record = match outer {
            Outer::Console => match std::mem::replace(&mut self.console, ConsoleSlot::InTurn) {
                ConsoleSlot::Suspended { record, .. } => record,
                _ => unreachable!("the console is suspended under a player"),
            },
            Outer::Player(previous) => {
                let state = self.state_mut(previous);
                let State::Suspended {
                    outer: before,
                    serial,
                    ..
                } = *state
                else {
                    unreachable!("the outer actor is suspended");
                };
                let State::Suspended { record, .. } = std::mem::replace(
                    state,
                    State::Acting {
                        outer: before,
                        serial,
                    },
                ) else {
                    unreachable!("checked suspended above");
                };
                record
            }
        };
        std::mem::swap(&mut record.common, common);
        std::mem::swap(&mut record.server, server);
        let slot = self
            .live_mut(key)
            .expect("a player in the stack stays allocated");
        slot.state = State::Home(record);
        slot.header.in_stack = false;
        self.actor = match outer {
            Outer::Console => None,
            Outer::Player(previous) => Some(previous),
        };
        self.depth -= 1;
        self.live_in_stack -= 1;
    }

    /// No player action is open, no actor is installed and the console's record is in the turn; panic-free.
    pub(in crate::game) fn check_at_rest(&self) -> Result<(), PlayerRestFault> {
        if self.actor.is_some() || self.depth != 0 || self.live_in_stack != 0 {
            return Err(PlayerRestFault::ActionOpen);
        }
        if !matches!(self.console, ConsoleSlot::InTurn) {
            return Err(PlayerRestFault::ConsoleAway);
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.forged.conn.is_some() {
            return Err(PlayerRestFault::Forged);
        }
        if self.installed.is_some() {
            return Err(PlayerRestFault::Installed);
        }
        #[cfg(debug_assertions)]
        self.check_slab()?;
        Ok(())
    }

    /// After an unwound turn: every `ActorScope` restored its frame on the way out; this only verifies it.
    pub(in crate::game) fn check_no_frames(&self) -> Result<(), PlayerRestFault> {
        if self.actor.is_some()
            || self.depth != 0
            || self.live_in_stack != 0
            || self.installed.is_some()
        {
            return Err(PlayerRestFault::FrameOpen);
        }
        Ok(())
    }

    /// The free list names exactly the vacant slots and every live record is at home, out of the stack.
    #[cfg(debug_assertions)]
    fn check_slab(&self) -> Result<(), PlayerRestFault> {
        let mut free = vec![false; self.slots.len()];
        let mut next = self.free;
        while let Some(index) = next {
            let Some(Slot::Vacant { next_free, .. }) = self.slots.get(index as usize) else {
                return Err(PlayerRestFault::Slab(
                    "the free list names a slot that is not vacant",
                ));
            };
            match free.get_mut(index as usize) {
                Some(seen) if !*seen => *seen = true,
                _ => return Err(PlayerRestFault::Slab("the free list loops")),
            }
            next = *next_free;
        }
        for (slot, listed) in self.slots.iter().zip(&free) {
            if matches!(slot, Slot::Vacant { .. }) != *listed {
                return Err(PlayerRestFault::Slab(
                    "a vacant slot is missing from the free list",
                ));
            }
            if let Slot::Live { slot, .. } = slot
                && (!matches!(slot.state, State::Home(_)) || slot.header.in_stack)
            {
                return Err(PlayerRestFault::Slab("a record is away from home at rest"));
            }
        }
        Ok(())
    }

    /// `listed`, the keys the guest rows carry, are exactly the live records linked as listed, each once.
    #[cfg(debug_assertions)]
    pub(in crate::game) fn check_links(
        &self,
        listed: impl IntoIterator<Item = PlayerKey>,
    ) -> Result<(), PlayerRestFault> {
        let mut seen = vec![false; self.slots.len()];
        for key in listed {
            if !matches!(self.link(key), Some(GuestLink::Listed)) {
                return Err(PlayerRestFault::Links(
                    "a guest row carries a key that is not live and listed",
                ));
            }
            match seen.get_mut(key.index() as usize) {
                Some(once) if !*once => *once = true,
                _ => return Err(PlayerRestFault::Links("two guest rows carry one key")),
            }
        }
        for (slot, listed) in self.slots.iter().zip(&seen) {
            if let Slot::Live { slot, .. } = slot
                && matches!(slot.link, GuestLink::Listed) != *listed
            {
                return Err(PlayerRestFault::Links(
                    "a record is linked as listed without a guest row, or the reverse",
                ));
            }
        }
        Ok(())
    }

    /// Marks the player so the tick's crash save leaves its file alone.
    pub fn mark_fault(&mut self, key: PlayerKey) {
        let epoch = self.fault_epoch;
        if let Some(slot) = self.live_mut(key) {
            slot.fault_epoch = epoch;
        }
    }

    /// Marks the acting player and everyone suspended under it.
    pub fn mark_open_turns_faulted(&mut self) {
        let mut next = self.actor;
        while let Some(key) = next {
            self.mark_fault(key);
            next = match self.live(key).map(|slot| &slot.state) {
                Some(State::Acting { outer, .. } | State::Suspended { outer, .. }) => match outer {
                    Outer::Console => None,
                    Outer::Player(outer) => Some(*outer),
                },
                _ => None,
            };
        }
    }

    /// Whether a fault was marked since the last `clear_faults`.
    pub fn is_faulted(&self, key: PlayerKey) -> bool {
        self.live(key)
            .is_some_and(|slot| slot.fault_epoch == self.fault_epoch)
    }

    /// Forgets every mark: the marks of an earlier epoch no longer match.
    pub fn clear_faults(&mut self) {
        self.console_faulted = false;
        match self.fault_epoch.checked_add(1) {
            Some(epoch) => self.fault_epoch = epoch,
            None => {
                for slot in &mut self.slots {
                    if let Slot::Live { slot, .. } = slot {
                        slot.fault_epoch = 0;
                    }
                }
                self.fault_epoch = 1;
            }
        }
    }

    /// The connections of the players with a fault marked this epoch.
    pub fn faulted_conns(&self) -> impl Iterator<Item = u32> + '_ {
        self.slots.iter().filter_map(|slot| match slot {
            Slot::Live { slot, .. } if slot.fault_epoch == self.fault_epoch => {
                Some(slot.header.identity.conn)
            }
            _ => None,
        })
    }

    /// The connections of the players whose action is open, the acting one first.
    pub fn stack_conns(&self) -> impl Iterator<Item = u32> + '_ {
        let mut next = self.actor;
        std::iter::from_fn(move || {
            let key = next?;
            let slot = self.live(key)?;
            next = match &slot.state {
                State::Acting { outer, .. } | State::Suspended { outer, .. } => match outer {
                    Outer::Console => None,
                    Outer::Player(outer) => Some(*outer),
                },
                State::Home(_) => None,
            };
            Some(slot.header.identity.conn)
        })
    }

    /// Marks the player as leaving: its record stays reachable by connection until `retire_departed`.
    pub fn depart(&mut self, key: PlayerKey) {
        if self.live(key).is_some() && !self.departing.contains(&key) {
            self.departing.push(key);
            self.stamp_connection();
        }
    }

    /// Frees one record. Refuses while the player's action is open, leaving the record intact.
    pub fn retire(&mut self, key: PlayerKey) -> Result<(), Retire> {
        if self.live(key).is_none() {
            return Err(Retire::Gone);
        }
        if self.is_busy(key) {
            return Err(Retire::Busy);
        }
        self.departing.retain(|departing| *departing != key);
        drop(self.free_slot(key));
        Ok(())
    }

    /// Frees a departing record once it is home with its row detached; true when nothing is left to retire.
    fn settle_departure(&mut self, key: PlayerKey) -> bool {
        let Some(slot) = self.live(key) else {
            return true;
        };
        if !matches!(slot.state, State::Home(_)) || matches!(slot.link, GuestLink::Listed) {
            return false;
        }
        drop(self.free_slot(key));
        true
    }

    /// Retires one departing player, or keeps it pending while its action is open or its row is listed.
    pub fn retire_departing(&mut self, key: PlayerKey) {
        if self.settle_departure(key) {
            self.departing.retain(|departing| *departing != key);
        }
    }

    /// Retires every departing player it can. Runs no callback: the boxes own only plain data.
    pub fn retire_departed(&mut self) {
        let pending = std::mem::take(&mut self.departing);
        self.departing = pending
            .into_iter()
            .filter(|key| !self.settle_departure(*key))
            .collect();
    }

    /// The world closed: frees every record, so keys held across the session find nothing; the console's stays.
    pub fn close_session(&mut self) {
        assert!(
            self.actor.is_none() && self.live_in_stack == 0,
            "a world closed inside a player action"
        );
        assert_eq!(self.depth, 0, "a world closed inside a player action");
        self.departing.clear();
        for key in self.live_keys() {
            drop(self.free_slot(key));
        }
    }

    fn live_keys(&self) -> Vec<PlayerKey> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| match slot {
                Slot::Live { generation, .. } => {
                    Some(PlayerKey::from_parts(index as u32, *generation))
                }
                _ => None,
            })
            .collect()
    }

    /// Whether `key` is leaving: its record stays reachable by connection until it retires.
    pub fn is_departing(&self, key: PlayerKey) -> bool {
        self.departing.contains(&key)
    }

    pub fn live_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| matches!(slot, Slot::Live { .. }))
            .count()
    }
}

/// What a thrown stack is: a player's drop, or what did not fit of a `/give`.
#[derive(Clone, Copy)]
enum Throw {
    Drop,
    Rest(Option<[i32; 4]>),
}

/// Why a player body could not be homed: no home was published and the previous directory row stays bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum HomeRefusal {
    NoRecord,
    NoWireId,
    LevelGone,
    DirectoryClash,
}

/// A record's home level and directory row, read before the record leaves.
#[allow(dead_code)]
type HomeRow = (LevelInstance, DirectoryRow);

impl crate::game::ServerGame<'_> {
    /// Why player `key` could not be homed in the turn's level now, read before anything moves it there: the level must be editable and its wire id and UUID free or already this exact body's; an unsettled body is not homed at all.
    pub(in crate::game) fn player_home_refusal(
        &self,
        lp: &ServerTurn,
        key: sunrise_sim::lan::PlayerKey,
    ) -> Option<HomeRefusal> {
        let body = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
            .current_player_body(key)?;
        self.player_home_refusal_in(lp, key, lp.common.lv.store.instance(), Some(body))
    }

    /// Why a replacement respawn for `key` into `dest` could not be homed, read before the old body is removed.
    pub(in crate::game) fn player_respawn_home_refusal(
        &self,
        lp: &ServerTurn,
        key: sunrise_sim::lan::PlayerKey,
        dest: LevelInstance,
    ) -> Option<HomeRefusal> {
        let old_body = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
            .current_player_body(key);
        self.player_home_refusal_in(lp, key, dest, old_body)
    }

    fn player_home_refusal_in(
        &self,
        lp: &ServerTurn,
        key: sunrise_sim::lan::PlayerKey,
        dest: LevelInstance,
        allowed: Option<PlayerBody>,
    ) -> Option<HomeRefusal> {
        let Some(identity) = self.server.players.identity(key) else {
            return Some(HomeRefusal::NoRecord);
        };
        let Some(id) = EntityId::from_wire(identity.entity_id) else {
            return Some(HomeRefusal::NoWireId);
        };
        if self.pin_level(dest).is_none() {
            return Some(HomeRefusal::LevelGone);
        }
        let dest_store = if dest == lp.common.lv.store.instance() {
            &lp.common.lv.store
        } else {
            let Some((common, _)) = self.server.levels.0.parked_level_by_instance(dest) else {
                return Some(HomeRefusal::LevelGone);
            };
            &common.store
        };
        let ours = |at: Option<ServerOccupant>| {
            at.is_none_or(|at| allowed.is_some_and(|body| at == ServerOccupant::Player(body)))
        };
        let ours_target = |target: Option<ServerTarget>| match target {
            None => true,
            Some(ServerTarget::Entity(entry)) => ours(Some(entry.occupant)),
            Some(ServerTarget::Part(_)) => false,
        };
        let levels = &self.server.levels.0;
        let home = levels.player_homes().home(key).map(|home| home.level);
        let route_free = match levels.directory().route(id) {
            None => ours_target(dest_store.resolve_reserved_in(dest, id)),
            Some(level) if Some(level) == home => {
                level != dest || ours_target(dest_store.resolve_reserved_in(dest, id))
            }
            Some(level) => level == dest && ours_target(dest_store.resolve_reserved_in(dest, id)),
        };
        (!route_free || !ours(dest_store.by_uuid(identity.uuid)))
            .then_some(HomeRefusal::DirectoryClash)
    }

    /// Homes a settled `body` in `level` over `conn`: its directory row moves there, the body leaves the store of a previous home in another level, then its record home settles; a refused bind publishes nothing.
    pub(in crate::game) fn register_player_home(
        &mut self,
        lp: &mut ServerTurn,
        body: PlayerBody,
        level: LevelInstance,
        conn: ConnIncarnation,
    ) -> Result<(), HomeRefusal> {
        let identity = self
            .server
            .players
            .identity(body.key)
            .ok_or(HomeRefusal::NoRecord)?;
        let uuid = identity.uuid;
        let id = EntityId::from_wire(identity.entity_id).ok_or(HomeRefusal::NoWireId)?;
        let row = DirectoryRow {
            id,
            uuid,
            at: ServerOccupant::Player(body),
        };
        let prev = self.server.levels.0.player_homes().home(body.key);
        if self.player_directory_row_in(lp, level, body) != Some(row) {
            if let Some(prev) = prev {
                self.unbind_player_row(lp, prev.level, prev.body, id, prev.uuid);
            }
            match self.bind_player_row(lp, level, body, id, uuid) {
                Some(Ok(())) => {}
                refused => {
                    log::warn!("player {:?} not homed in {level:?}: {refused:?}", body.key);
                    if let Some(prev) = prev
                        && let Some(Err(clash)) =
                            self.bind_player_row(lp, prev.level, prev.body, id, prev.uuid)
                    {
                        log::error!("player {:?} lost its previous row: {clash:?}", body.key);
                    }
                    return Err(match refused {
                        None => HomeRefusal::LevelGone,
                        Some(_) => HomeRefusal::DirectoryClash,
                    });
                }
            }
        }
        if let Some(prev) = prev
            && prev.level != level
        {
            let installed = lp.common.lv.store.instance();
            if prev.level == installed {
                if lp.common.lv.store.player_body(prev.body).is_some()
                    && self.pin_level(installed).is_some()
                {
                    crate::game::server_side::levels::retire_player_body(
                        &mut self.edit_server(lp),
                        prev.body,
                    );
                }
            } else {
                self.server
                    .levels
                    .0
                    .unregister_parked_player_body(prev.level, prev.body);
            }
        }
        let home = PlayerRecordHome {
            level,
            body,
            uuid,
            conn,
        };
        self.server.levels.0.player_homes_mut().register(home);
        self.server.players.note_home_settled(prev, home);
        Ok(())
    }

    /// The directory row `body` holds in `level`'s store, installed or parked.
    fn player_directory_row_in(
        &self,
        lp: &ServerTurn,
        level: LevelInstance,
        body: PlayerBody,
    ) -> Option<DirectoryRow> {
        if level == lp.common.lv.store.instance() {
            lp.common.lv.store.player_directory_row(body)
        } else {
            let (common, _) = self.server.levels.0.parked_level_by_instance(level)?;
            common.store.player_directory_row(body)
        }
    }

    /// Binds `body`'s directory row in `level`'s store, installed or parked; none when the level cannot be edited.
    fn bind_player_row(
        &mut self,
        lp: &mut ServerTurn,
        level: LevelInstance,
        body: PlayerBody,
        id: EntityId,
        uuid: u128,
    ) -> Option<Result<(), sunrise_sim::store::owner::ServerClash>> {
        if level == lp.common.lv.store.instance() {
            self.pin_level(level)
                .map(|_| self.edit_server(lp).bind_player_directory(body, id, uuid))
        } else {
            self.server
                .levels
                .0
                .bind_parked_player_directory(level, body, id, uuid)
        }
    }

    /// Unbinds `body`'s exact directory row from `level`'s store, installed or parked.
    fn unbind_player_row(
        &mut self,
        lp: &mut ServerTurn,
        level: LevelInstance,
        body: PlayerBody,
        id: EntityId,
        uuid: u128,
    ) {
        if level == lp.common.lv.store.instance() {
            if self.pin_level(level).is_some() {
                self.edit_server(lp).unbind_player_directory(body, id, uuid);
            }
        } else {
            self.server
                .levels
                .0
                .unbind_parked_player_directory(level, body, id, uuid);
        }
    }

    #[allow(dead_code)]
    fn player_home_row(&self, key: PlayerKey) -> Option<HomeRow> {
        let home = self.server.levels.0.player_homes().home(key)?;
        let id = EntityId::from_wire(self.server.players.identity(key)?.entity_id)?;
        let row = DirectoryRow {
            id,
            uuid: home.uuid,
            at: ServerOccupant::Player(home.body),
        };
        Some((home.level, row))
    }

    #[allow(dead_code)]
    fn forget_player_home(&mut self, key: PlayerKey, row: Option<HomeRow>) {
        let levels = &mut self.server.levels.0;
        levels.player_homes_mut().remove(key);
        if let Some((level, row)) = row
            && let ServerOccupant::Player(body) = row.at
        {
            levels.unbind_parked_player_directory(level, body, row.id, row.uuid);
        }
    }

    /// `Players::retire`, and the record's home and directory row go with it.
    #[allow(dead_code)]
    pub(in crate::game) fn retire_player(&mut self, key: PlayerKey) -> Result<(), Retire> {
        let row = self.player_home_row(key);
        self.server.players.retire(key)?;
        self.forget_player_home(key, row);
        Ok(())
    }

    /// `Players::retire_departing`, and a record it freed loses its home, its body and its directory row, so the player's wire id and UUID are free for the next join.
    pub(in crate::game) fn retire_departing_player(&mut self, lp: &mut ServerTurn, key: PlayerKey) {
        let home = self.server.levels.0.player_homes().home(key);
        self.server.players.retire_departing(key);
        if self.server.players.live(key).is_some() {
            return;
        }
        self.server.levels.0.player_homes_mut().remove(key);
        let Some(home) = home else {
            return;
        };
        let installed = lp.common.lv.store.instance();
        if home.level != installed {
            self.server
                .levels
                .0
                .unregister_parked_player_body(home.level, home.body);
        } else if lp.common.lv.store.player_body(home.body).is_some()
            && self.pin_level(installed).is_some()
        {
            crate::game::server_side::levels::retire_player_body(
                &mut self.edit_server(lp),
                home.body,
            );
        }
    }

    /// `Players::retire_departed`, and each record it freed loses its home and directory row.
    #[allow(dead_code)]
    pub(in crate::game) fn retire_departed_players(&mut self) {
        let pending: Vec<_> = self
            .server
            .players
            .departing
            .iter()
            .map(|key| (*key, self.player_home_row(*key)))
            .collect();
        self.server.players.retire_departed();
        for (key, row) in pending {
            if self.server.players.live(key).is_none() {
                self.forget_player_home(key, row);
            }
        }
    }

    /// `Players::close_session`, and every record's home and directory row go with it.
    #[allow(dead_code)]
    pub(in crate::game) fn close_player_session(&mut self) {
        let rows: Vec<_> = self
            .server
            .players
            .live_keys()
            .into_iter()
            .map(|key| (key, self.player_home_row(key)))
            .collect();
        self.server.players.close_session();
        for (key, row) in rows {
            self.forget_player_home(key, row);
        }
    }

    /// Runs a committed player effect for `key` in its home.
    pub(in crate::game) fn run_as_record(
        &mut self,
        lp: &mut ServerTurn,
        key: PlayerKey,
        after: After,
    ) {
        let home = self.server.players.home(key);
        match after {
            After::PlayerDrop {
                level, eye, stack, ..
            } => self.throw_for(lp, key, Throw::Drop, stack, level, eye),
            After::GiveRest {
                rest,
                owner,
                level,
                eye,
                ..
            } => self.throw_for(lp, key, Throw::Rest(owner), rest, level, eye),
            _ if home == Home::Gone => {}
            after if home == Home::Turn => self.run_in_turn(lp, after),
            after => self.run_parked(lp, key, after),
        }
    }

    /// Runs the effects queued on the acting record while it was suspended, in enqueue order.
    pub(in crate::game) fn run_deferred(&mut self, lp: &mut ServerTurn) {
        for after in std::mem::take(&mut lp.pl.deferred) {
            self.run_in_turn(lp, after);
        }
    }

    /// A player effect of a record at rest or suspended: queued while suspended, else in its own turn.
    fn run_parked(&mut self, lp: &mut ServerTurn, key: PlayerKey, after: After) {
        if self.server.players.is_suspended(key) {
            if let Some(record) = self.server.players.get_mut(key) {
                record.server.deferred.push(after);
            }
            return;
        }
        if matches!(after, After::PlayerRespawn { .. }) {
            return self.run_in_turn(lp, after);
        }
        let Some(conn) = self.server.players.identity(key).map(|id| id.conn) else {
            return;
        };
        if self.parked_body_dead(conn) {
            return;
        }
        let _ = self.as_player(lp, conn, |game, lp| game.run_in_turn(lp, after));
    }

    fn parked_body_dead(&self, conn: u32) -> bool {
        let Some(guest) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
        else {
            return true;
        };
        sunrise_sim::lan::GuestRead::of(guest, &self.server.players)
            .is_none_or(|read| read.body.death.dead)
    }

    /// A player effect with the record's boxes in the turn.
    fn run_in_turn(&mut self, lp: &mut ServerTurn, after: After) {
        match after {
            After::InventoryTrigger(_) => {
                self.native_as_acting(lp, |game, lp| game.check_inventory_trigger(lp));
            }
            After::PlayerEquip {
                body, slot, stack, ..
            } => {
                if self
                    .acting_record(lp)
                    .is_some_and(|(_, acting)| acting == body)
                {
                    self.native_as_acting(lp, |game, lp| {
                        game.player_equipped(lp, &slot, stack.as_ref());
                        game.apply_equipment(lp);
                    });
                }
            }
            After::GivePickup {
                body,
                level,
                prototype,
                ..
            } => {
                if self
                    .acting_record(lp)
                    .is_some_and(|(_, acting)| acting == body)
                    && self.native_live_acting_body(lp).is_some()
                {
                    let ran = self.in_level_key(lp, level, move |game, lp| {
                        game.give_pickup(lp, prototype);
                    });
                    if ran.is_err() {
                        log::warn!("Sunrise: a pickup effect found its level gone");
                    }
                }
            }
            After::PlayerRespawn { player, body } => {
                if self.record_body(player) == Some(body)
                    && let Some(conn) = self.server.players.identity(player).map(|id| id.conn)
                {
                    self.commit_player_respawn(lp, conn);
                }
            }
            After::TriggerPlayer { body, trigger, .. } => {
                if self
                    .acting_record(lp)
                    .is_some_and(|(_, acting)| acting == body)
                {
                    self.trigger_player(lp, trigger);
                }
            }
            After::Effect(effect) => self.run_effect_in_turn(lp, effect),
            _ => unreachable!("only player effects that need a turn reach here"),
        }
    }

    fn run_effect_in_turn(&mut self, lp: &mut ServerTurn, effect: DeferredEffect) {
        match effect {
            DeferredEffect::CustomStat { key, amount, .. } => {
                self.native_as_acting(lp, |game, lp| game.award_custom_stat(lp, key, amount));
            }
            DeferredEffect::ItemStat {
                stat, item, amount, ..
            } => {
                self.native_as_acting(lp, |game, lp| game.award_stat(lp, stat, &item, amount));
            }
            DeferredEffect::RestoreStatistics(_, values) => {
                if let Some(player) = self.acting_player_ref(lp) {
                    self.restore_player_statistics(lp, player, *values);
                }
            }
            DeferredEffect::ChangeAdvancement {
                id,
                criterion,
                grant,
                ..
            } => {
                if let Some(player) = self.acting_player_ref(lp) {
                    self.apply_deferred_advancement_change(
                        lp,
                        player,
                        &id,
                        criterion.as_deref(),
                        grant,
                    );
                }
            }
            DeferredEffect::Sound { .. } => unreachable!("a sound has no player"),
        }
    }

    /// The handle of the player whose boxes are in the turn.
    fn acting_player_ref(&self, lp: &ServerTurn) -> Option<mod_api::PlayerRef> {
        self.native_acting_player(lp)
    }

    /// A drop or `/give` remainder: thrown by the player where it can be, else lying at `eye`.
    fn throw_for(
        &mut self,
        lp: &mut ServerTurn,
        key: PlayerKey,
        throw: Throw,
        stack: ItemStack,
        level: LevelKey,
        eye: [f64; 3],
    ) {
        let conn = self.server.players.identity(key).map(|id| id.conn);
        let mut stack = Some(stack);
        match (self.server.players.home(key), conn) {
            (Home::Turn, _) => {
                let held = self.native_live_acting_body(lp).is_some();
                let stack = stack.take().expect("not yet thrown");
                self.throw_in_level(lp, held, throw, stack, level, eye);
            }
            (Home::Slot, Some(conn))
                if !self.server.players.is_suspended(key) && !self.parked_body_dead(conn) =>
            {
                let _ = self.as_player(lp, conn, |game, lp| {
                    let stack = stack.take().expect("not yet thrown");
                    game.throw_in_level(lp, true, throw, stack, level, eye);
                });
            }
            _ => {}
        }
        if let Some(stack) = stack {
            self.throw_in_level(lp, false, throw, stack, level, eye);
        }
    }

    fn throw_in_level(
        &mut self,
        lp: &mut ServerTurn,
        held: bool,
        throw: Throw,
        stack: ItemStack,
        level: LevelKey,
        eye: [f64; 3],
    ) {
        let (count, item) = (stack.count, stack.item.clone());
        let ran = self.in_level_key(lp, level, move |game, lp| match (held, throw) {
            (true, Throw::Drop) => {
                game.drop_plain(lp, stack);
            }
            (true, Throw::Rest(owner)) => game.give_remainder(lp, stack, owner),
            (false, Throw::Drop) => game.give_remainder_unheld(lp, stack, None, eye),
            (false, Throw::Rest(owner)) => game.give_remainder_unheld(lp, stack, owner, eye),
        });
        if ran.is_err() {
            log::warn!(
                "discarding {count} x {item}: {} cannot be entered",
                level.dim.id()
            );
        }
    }
}

impl PlayerSlab for Players {
    fn allocate(&mut self, identity: ActorIdentity) -> Result<PlayerKey, SlabFull> {
        self.allocate_with(identity, PlayerRecord::for_guest())
    }

    fn is_live(&self, key: PlayerKey) -> bool {
        self.live(key).is_some()
    }

    fn set_link(&mut self, key: PlayerKey, link: GuestLink) {
        if let Some(slot) = self.live_mut(key)
            && std::mem::replace(&mut slot.link, link) != link
        {
            self.stamp_connection();
        }
    }

    fn link(&self, key: PlayerKey) -> Option<GuestLink> {
        self.live(key).map(|slot| slot.link)
    }
}

/// Home and suspended records; an acting record is in the turn boxes, so these give none for it.
impl PlayerRecords for Players {
    fn parts(&mut self, key: PlayerKey) -> Option<PlayerParts<'_>> {
        self.get_mut(key).map(PlayerRecord::parts)
    }

    fn view(&self, key: PlayerKey) -> Option<PlayerPartsRef<'_>> {
        self.get(key).map(PlayerRecord::view)
    }

    fn mode_parts(&mut self, key: PlayerKey) -> Option<ModeParts<'_>> {
        self.get_mut(key).map(PlayerRecord::mode_parts)
    }

    fn mode_view(&self, key: PlayerKey) -> Option<ModePartsRef<'_>> {
        self.get(key).map(PlayerRecord::mode_view)
    }

    fn attachments(&self, key: PlayerKey) -> Option<&ResidentAttachments> {
        Players::attachments(self, key)
    }
}

impl PlayerBodies for Players {
    fn body_parts(&mut self, key: PlayerKey) -> Option<BodyParts<'_>> {
        self.get_mut(key).map(PlayerRecord::body_parts)
    }

    fn body_view(&self, key: PlayerKey) -> Option<BodyPartsRef<'_>> {
        self.get(key).map(PlayerRecord::body_view)
    }

    fn both(&mut self, key: PlayerKey) -> Option<(PlayerParts<'_>, BodyParts<'_>)> {
        self.get_mut(key).map(PlayerRecord::both)
    }
}

impl PlayerProgress for Players {
    fn progress_parts(&mut self, key: PlayerKey) -> Option<ProgressParts<'_>> {
        self.record_and_attachments_mut(key)
            .map(|(record, attachments)| record.progress_parts(attachments))
    }

    fn progress_view(&self, key: PlayerKey) -> Option<ProgressPartsRef<'_>> {
        self.record_and_attachments(key)
            .map(|(record, attachments)| record.progress_view(attachments))
    }

    fn all(
        &mut self,
        key: PlayerKey,
    ) -> Option<(
        PlayerParts<'_>,
        BodyParts<'_>,
        ProgressParts<'_>,
        ModeParts<'_>,
    )> {
        self.record_and_attachments_mut(key)
            .map(|(record, attachments)| record.all(attachments))
    }

    fn all_view(
        &self,
        key: PlayerKey,
    ) -> Option<(
        PlayerPartsRef<'_>,
        BodyPartsRef<'_>,
        ProgressPartsRef<'_>,
        ModePartsRef<'_>,
    )> {
        self.record_and_attachments(key)
            .map(|(record, attachments)| record.all_view(attachments))
    }
}

/// Every record, the acting one through the turn boxes.
pub struct ServerPlayers<'a> {
    players: &'a mut Players,
    actor: Option<(PlayerKey, &'a mut CommonPlayer, &'a mut ServerPlayer)>,
}

impl<'a> ServerPlayers<'a> {
    /// `common` and `server` are the turn's boxes; they hold the record of `players.actor()`.
    pub fn new(
        players: &'a mut Players,
        common: &'a mut CommonPlayer,
        server: &'a mut ServerPlayer,
    ) -> Self {
        let actor = players.actor().map(|key| (key, common, server));
        Self { players, actor }
    }

    /// The record's menu owners, the acting player's from the turn box.
    pub(in crate::game) fn menus(
        &self,
        key: PlayerKey,
    ) -> Option<&crate::game::server_side::lan_menus::GuestMenus> {
        match &self.actor {
            Some((actor, _, server)) if *actor == key => Some(&server.menus),
            _ => self.players.get(key).map(|record| &record.server.menus),
        }
    }

    pub(in crate::game) fn menus_mut(
        &mut self,
        key: PlayerKey,
    ) -> Option<&mut crate::game::server_side::lan_menus::GuestMenus> {
        match &mut self.actor {
            Some((actor, _, server)) if *actor == key => Some(&mut server.menus),
            _ => self
                .players
                .get_mut(key)
                .map(|record| &mut record.server.menus),
        }
    }

    /// The record header's attachment map, the acting player's included.
    pub fn attachments_mut(&mut self, key: PlayerKey) -> Option<&mut ResidentAttachments> {
        self.players.attachments_mut(key)
    }

    /// Outside any player action: `players.actor()` is none.
    pub fn at_rest(players: &'a mut Players) -> Self {
        debug_assert!(players.actor().is_none(), "a player is acting");
        Self {
            players,
            actor: None,
        }
    }
}

impl PlayerSlab for ServerPlayers<'_> {
    fn allocate(&mut self, identity: ActorIdentity) -> Result<PlayerKey, SlabFull> {
        self.players.allocate(identity)
    }

    fn is_live(&self, key: PlayerKey) -> bool {
        self.players.is_live(key)
    }

    fn set_link(&mut self, key: PlayerKey, link: GuestLink) {
        self.players.set_link(key, link);
    }

    fn link(&self, key: PlayerKey) -> Option<GuestLink> {
        self.players.link(key)
    }
}

impl PlayerRecords for ServerPlayers<'_> {
    fn parts(&mut self, key: PlayerKey) -> Option<PlayerParts<'_>> {
        match &mut self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_parts(common, server)),
            _ => self.players.parts(key),
        }
    }

    fn view(&self, key: PlayerKey) -> Option<PlayerPartsRef<'_>> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_view(common, server)),
            _ => self.players.view(key),
        }
    }

    fn mode_parts(&mut self, key: PlayerKey) -> Option<ModeParts<'_>> {
        match &mut self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_mode_parts(common, server)),
            _ => self.players.mode_parts(key),
        }
    }

    fn mode_view(&self, key: PlayerKey) -> Option<ModePartsRef<'_>> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_mode_view(common, server)),
            _ => self.players.mode_view(key),
        }
    }

    fn attachments(&self, key: PlayerKey) -> Option<&ResidentAttachments> {
        self.players.attachments(key)
    }
}

impl PlayerBodies for ServerPlayers<'_> {
    fn body_parts(&mut self, key: PlayerKey) -> Option<BodyParts<'_>> {
        match &mut self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_body_parts(common, server)),
            _ => self.players.body_parts(key),
        }
    }

    fn body_view(&self, key: PlayerKey) -> Option<BodyPartsRef<'_>> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_body_view(common, server)),
            _ => self.players.body_view(key),
        }
    }

    fn both(&mut self, key: PlayerKey) -> Option<(PlayerParts<'_>, BodyParts<'_>)> {
        match &mut self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_both(common, server)),
            _ => self.players.both(key),
        }
    }
}

impl PlayerProgress for ServerPlayers<'_> {
    fn progress_parts(&mut self, key: PlayerKey) -> Option<ProgressParts<'_>> {
        match &mut self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_progress_parts(
                common,
                server,
                &mut self.players.header_mut(key)?.attachments,
            )),
            _ => self.players.progress_parts(key),
        }
    }

    fn progress_view(&self, key: PlayerKey) -> Option<ProgressPartsRef<'_>> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_progress_view(
                common,
                server,
                &self.players.header(key)?.attachments,
            )),
            _ => self.players.progress_view(key),
        }
    }

    fn all(
        &mut self,
        key: PlayerKey,
    ) -> Option<(
        PlayerParts<'_>,
        BodyParts<'_>,
        ProgressParts<'_>,
        ModeParts<'_>,
    )> {
        match &mut self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_all(
                common,
                server,
                &mut self.players.header_mut(key)?.attachments,
            )),
            _ => self.players.all(key),
        }
    }

    fn all_view(
        &self,
        key: PlayerKey,
    ) -> Option<(
        PlayerPartsRef<'_>,
        BodyPartsRef<'_>,
        ProgressPartsRef<'_>,
        ModePartsRef<'_>,
    )> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_all_view(
                common,
                server,
                &self.players.header(key)?.attachments,
            )),
            _ => self.players.all_view(key),
        }
    }
}

/// Every record for reading, the acting one through the turn boxes; it lends no mutable parts.
pub struct ServerPlayersRef<'a> {
    players: &'a Players,
    actor: Option<(PlayerKey, &'a CommonPlayer, &'a ServerPlayer)>,
}

impl<'a> ServerPlayersRef<'a> {
    /// `common` and `server` are the turn's boxes; they hold the record of `players.actor()`.
    pub fn new(players: &'a Players, common: &'a CommonPlayer, server: &'a ServerPlayer) -> Self {
        let actor = players.actor().map(|key| (key, common, server));
        Self { players, actor }
    }

    /// The record's menu owners, the acting player's from the turn box.
    pub(in crate::game) fn menus(
        &self,
        key: PlayerKey,
    ) -> Option<&crate::game::server_side::lan_menus::GuestMenus> {
        match &self.actor {
            Some((actor, _, server)) if *actor == key => Some(&server.menus),
            _ => self.players.get(key).map(|record| &record.server.menus),
        }
    }

    /// The identity the record was allocated with.
    pub(in crate::game) fn identity(&self, key: PlayerKey) -> Option<&ActorIdentity> {
        self.players.identity(key)
    }

    /// The record's respawn point: the acting player's from the turn boxes.
    pub fn respawn(&self, key: PlayerKey) -> Option<&crate::game::respawn_anchor::RespawnState> {
        match &self.actor {
            Some((actor, _, server)) if *actor == key => Some(&server.respawn),
            _ => self.players.get(key).map(|record| &record.server.respawn),
        }
    }
}

impl PlayerRecords for ServerPlayersRef<'_> {
    fn parts(&mut self, _key: PlayerKey) -> Option<PlayerParts<'_>> {
        None
    }

    fn view(&self, key: PlayerKey) -> Option<PlayerPartsRef<'_>> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_view(common, server)),
            _ => self.players.view(key),
        }
    }

    fn mode_parts(&mut self, _key: PlayerKey) -> Option<ModeParts<'_>> {
        None
    }

    fn mode_view(&self, key: PlayerKey) -> Option<ModePartsRef<'_>> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_mode_view(common, server)),
            _ => self.players.mode_view(key),
        }
    }

    fn attachments(&self, key: PlayerKey) -> Option<&ResidentAttachments> {
        self.players.attachments(key)
    }
}

impl PlayerBodies for ServerPlayersRef<'_> {
    fn body_parts(&mut self, _key: PlayerKey) -> Option<BodyParts<'_>> {
        None
    }

    fn body_view(&self, key: PlayerKey) -> Option<BodyPartsRef<'_>> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_body_view(common, server)),
            _ => self.players.body_view(key),
        }
    }

    fn both(&mut self, _key: PlayerKey) -> Option<(PlayerParts<'_>, BodyParts<'_>)> {
        None
    }
}

impl PlayerProgress for ServerPlayersRef<'_> {
    fn progress_parts(&mut self, _key: PlayerKey) -> Option<ProgressParts<'_>> {
        None
    }

    fn progress_view(&self, key: PlayerKey) -> Option<ProgressPartsRef<'_>> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_progress_view(
                common,
                server,
                &self.players.header(key)?.attachments,
            )),
            _ => self.players.progress_view(key),
        }
    }

    fn all(
        &mut self,
        _key: PlayerKey,
    ) -> Option<(
        PlayerParts<'_>,
        BodyParts<'_>,
        ProgressParts<'_>,
        ModeParts<'_>,
    )> {
        None
    }

    fn all_view(
        &self,
        key: PlayerKey,
    ) -> Option<(
        PlayerPartsRef<'_>,
        BodyPartsRef<'_>,
        ProgressPartsRef<'_>,
        ModePartsRef<'_>,
    )> {
        match &self.actor {
            Some((actor, common, server)) if *actor == key => Some(turn_all_view(
                common,
                server,
                &self.players.header(key)?.attachments,
            )),
            _ => self.players.all_view(key),
        }
    }
}

/// One record's item state copied out during a click and written back by `land`.
pub struct ClickRecord {
    key: PlayerKey,
    inventory: Vec<Option<ItemStack>>,
    armor: [Option<ItemStack>; 4],
    offhand: Option<ItemStack>,
    equipment: Equipment,
    carried: Option<ItemStack>,
    selected: usize,
    craft2: [Option<ItemStack>; 4],
    craft2_result: Option<ItemStack>,
    inactive_inventory_carried: Option<ItemStack>,
    ender: Vec<Option<ItemStack>>,
    lands_ender: bool,
}

impl ClickRecord {
    /// `lands_ender`: the click's container is the ender chest, so `land` writes it back.
    pub fn copy_of(key: PlayerKey, record: PlayerPartsRef<'_>, lands_ender: bool) -> Self {
        Self {
            key,
            inventory: record.items.inventory.to_vec(),
            armor: record.items.armor.clone(),
            offhand: record.items.offhand.clone(),
            equipment: record.items.equipment.clone(),
            carried: record.items.carried.clone(),
            selected: record.selected,
            craft2: record.craft2.clone(),
            craft2_result: record.craft2_result.clone(),
            inactive_inventory_carried: record.inactive_inventory_carried.clone(),
            ender: record.ender.to_vec(),
            lands_ender,
        }
    }

    /// Writes back what a click moves: the ender items only when the click is on that chest.
    pub fn land(self, record: &mut PlayerParts<'_>) {
        *record.items.inventory = self.inventory;
        *record.items.armor = self.armor;
        *record.items.offhand = self.offhand;
        *record.items.carried = self.carried;
        *record.craft2 = self.craft2;
        *record.craft2_result = self.craft2_result;
        *record.inactive_inventory_carried = self.inactive_inventory_carried;
        if self.lands_ender {
            *record.ender = self.ender;
        }
    }
}

impl PlayerRecords for ClickRecord {
    fn parts(&mut self, key: PlayerKey) -> Option<PlayerParts<'_>> {
        (key == self.key).then_some(PlayerParts {
            items: ItemsMut {
                inventory: &mut self.inventory,
                armor: &mut self.armor,
                offhand: &mut self.offhand,
                equipment: &mut self.equipment,
                carried: &mut self.carried,
            },
            selected: &mut self.selected,
            craft2: &mut self.craft2,
            craft2_result: &mut self.craft2_result,
            inactive_inventory_carried: &mut self.inactive_inventory_carried,
            ender: &mut self.ender,
        })
    }

    fn view(&self, key: PlayerKey) -> Option<PlayerPartsRef<'_>> {
        (key == self.key).then_some(PlayerPartsRef {
            items: ItemsRef {
                inventory: &self.inventory,
                armor: &self.armor,
                offhand: &self.offhand,
                equipment: &self.equipment,
                carried: &self.carried,
            },
            selected: self.selected,
            craft2: &self.craft2,
            craft2_result: &self.craft2_result,
            inactive_inventory_carried: &self.inactive_inventory_carried,
            ender: &self.ender,
        })
    }

    fn mode_parts(&mut self, _key: PlayerKey) -> Option<ModeParts<'_>> {
        None
    }

    fn mode_view(&self, _key: PlayerKey) -> Option<ModePartsRef<'_>> {
        None
    }

    fn attachments(&self, _key: PlayerKey) -> Option<&ResidentAttachments> {
        None
    }
}

/// Faults the restoration tests raise at named points of a turn or a departure.
#[cfg(test)]
pub(in crate::game) mod failpoint {
    use std::cell::Cell;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(in crate::game) enum At {
        PostExit,
        Leave,
        ItemToss,
        ContainerClose,
    }

    #[derive(Clone, Copy)]
    enum Kind {
        Static(&'static str),
        PanicOnDrop(&'static str),
    }

    struct DroppingPanic(&'static str);

    impl Drop for DroppingPanic {
        fn drop(&mut self) {
            panic!("drop panic: {}", self.0);
        }
    }

    thread_local! {
        static ARMED: Cell<Option<(At, Kind)>> = const { Cell::new(None) };
    }

    pub(in crate::game) fn arm(at: At, payload: &'static str) {
        ARMED.set(Some((at, Kind::Static(payload))));
    }

    pub(in crate::game) fn arm_panic_on_drop(at: At, payload: &'static str) {
        ARMED.set(Some((at, Kind::PanicOnDrop(payload))));
    }

    pub(in crate::game) fn armed() -> bool {
        ARMED.get().is_some()
    }

    pub(in crate::game) fn hit(at: At) {
        if let Some((armed, kind)) = ARMED.get()
            && armed == at
        {
            ARMED.set(None);
            match kind {
                Kind::Static(payload) => std::panic::panic_any(payload),
                Kind::PanicOnDrop(payload) => std::panic::panic_any(DroppingPanic(payload)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands in for the turn's two boxes.
    struct Seat {
        common: Box<CommonPlayer>,
        server: Box<ServerPlayer>,
    }

    fn tagged(tag: usize) -> PlayerRecord {
        let mut record = PlayerRecord::default();
        record.common.selected = tag;
        record
    }

    fn identity(conn: u32) -> ActorIdentity {
        ActorIdentity {
            conn,
            uuid: u128::from(conn),
            entity_id: conn as i32,
            fake: false,
            name: format!("p{conn}").into(),
        }
    }

    fn rested() -> (Players, Seat) {
        let mut players = Players::new();
        players.put_console(tagged(0));
        let console = players.take_console().expect("the console rests");
        (
            players,
            Seat {
                common: console.common,
                server: console.server,
            },
        )
    }

    fn add(players: &mut Players, conn: u32) -> PlayerKey {
        players
            .allocate_with(identity(conn), tagged(conn as usize))
            .unwrap()
    }

    fn enter(players: &mut Players, key: PlayerKey, seat: &mut Seat) -> Result<ExitTicket, ()> {
        players.enter_boxes(key, &mut seat.common, &mut seat.server, Dim::Overworld)
    }

    fn exit(players: &mut Players, ticket: ExitTicket, seat: &mut Seat) {
        assert!(
            players
                .exit_boxes(ticket, &mut seat.common, &mut seat.server)
                .is_ok(),
            "a turn ended out of order"
        );
    }

    fn tag_of(players: &Players, key: PlayerKey) -> Option<usize> {
        players.get(key).map(|record| record.common.selected)
    }

    #[test]
    fn a_player_acts_in_the_turn_and_goes_home_at_exit() {
        let (mut players, mut seat) = rested();
        let a = add(&mut players, 1);
        let ticket = enter(&mut players, a, &mut seat).unwrap();
        assert_eq!(seat.common.selected, 1);
        assert_eq!(
            (players.home(a), players.actor(), players.depth()),
            (Home::Turn, Some(a), 1)
        );
        assert!(players.get(a).is_none() && players.in_player_action());
        assert_eq!(
            players.record_mut(Member::Console).unwrap().common.selected,
            0
        );
        assert_eq!(
            players.suspension(Member::Console),
            Some(Suspension {
                member: Member::Console,
                level: Dim::Overworld,
                by: a,
                by_conn: 1,
            })
        );
        assert_eq!(players.actor_conn(), Some(1));
        assert_eq!(players.actor_uuid(), Some(1));
        assert_eq!(players.actor_entity(), Some(1));
        assert_eq!(players.actor_name(), Some("p1"));
        assert!(!players.actor_fake());
        assert!(players.conn_in_action(1) && !players.conn_suspended(1));
        exit(&mut players, ticket, &mut seat);
        assert_eq!(seat.common.selected, 0);
        assert_eq!(tag_of(&players, a), Some(1));
        assert_eq!(
            (players.home(a), players.actor(), players.depth()),
            (Home::Slot, None, 0)
        );
        assert!(!players.in_player_action());
        assert_eq!(players.actor_conn(), None);
        assert!(!players.conn_in_action(1));
    }

    #[test]
    fn revisions_move_on_slab_changes_and_not_on_an_action() {
        let (mut players, mut seat) = rested();
        let (actor, conn) = (players.actor_revision(), players.connection_revision());
        let a = add(&mut players, 1);
        assert!(players.actor_revision() > actor);
        assert_eq!(players.connection_revision(), conn);
        players.set_link(a, GuestLink::Listed);
        let listed = players.connection_revision();
        assert!(listed > conn);
        players.set_link(a, GuestLink::Listed);
        assert_eq!(players.connection_revision(), listed);
        let (actor, conn) = (players.actor_revision(), players.connection_revision());
        let ticket = enter(&mut players, a, &mut seat).unwrap();
        exit(&mut players, ticket, &mut seat);
        players.sync_identity(a, 1, 1, 1, false, "p1");
        assert_eq!(
            (players.actor_revision(), players.connection_revision()),
            (actor, conn)
        );
        players.sync_identity(a, 2, 1, 1, false, "p1");
        assert_eq!(players.actor_revision(), actor);
        assert!(players.connection_revision() > conn);
        let (actor, conn) = (players.actor_revision(), players.connection_revision());
        players.retire(a).unwrap();
        assert!(players.actor_revision() > actor);
        assert!(players.connection_revision() > conn);
    }

    #[test]
    fn a_settled_home_moves_only_the_revisions_it_changed() {
        use sunrise_sim::lan::player_record::BodyGuard;
        use sunrise_sim::store::level_lifetime::LevelLives;
        let mut lives = LevelLives::default();
        let overworld = lives.open(sunrise_core::LevelKey::OVERWORLD).instance;
        let nether = lives.open(sunrise_core::LevelKey::NETHER).instance;
        let mut players = Players::new();
        let key = add(&mut players, 1);
        let home = PlayerRecordHome {
            level: overworld,
            body: PlayerBody {
                key,
                guard: BodyGuard::FIRST,
            },
            uuid: 1,
            conn: ConnIncarnation::from_u64(1).unwrap(),
        };
        let revisions =
            |players: &Players| (players.actor_revision(), players.connection_revision());
        let (actor, conn) = revisions(&players);
        players.note_home_settled(None, home);
        assert!(players.actor_revision() > actor);
        assert!(players.connection_revision() > conn);
        let settled = revisions(&players);
        players.note_home_settled(Some(home), home);
        assert_eq!(revisions(&players), settled);
        let respawned = PlayerRecordHome {
            body: PlayerBody {
                key,
                guard: BodyGuard::FIRST.next().unwrap(),
            },
            ..home
        };
        players.note_home_settled(Some(home), respawned);
        assert!(players.actor_revision() > settled.0);
        assert_eq!(players.connection_revision(), settled.1);
        let (actor, conn) = revisions(&players);
        let travelled = PlayerRecordHome {
            level: nether,
            ..respawned
        };
        players.note_home_settled(Some(respawned), travelled);
        assert!(players.actor_revision() > actor);
        assert_eq!(players.connection_revision(), conn);
        let (actor, conn) = revisions(&players);
        let rejoined = PlayerRecordHome {
            conn: ConnIncarnation::from_u64(2).unwrap(),
            ..travelled
        };
        players.note_home_settled(Some(travelled), rejoined);
        assert_eq!(players.actor_revision(), actor);
        assert!(players.connection_revision() > conn);
    }

    #[test]
    fn nested_actions_keep_every_record_whole_and_unwind_in_order() {
        let (mut players, mut seat) = rested();
        let (a, b, c) = (
            add(&mut players, 1),
            add(&mut players, 2),
            add(&mut players, 3),
        );
        let ta = enter(&mut players, a, &mut seat).unwrap();
        let tb = enter(&mut players, b, &mut seat).unwrap();
        assert_eq!(seat.common.selected, 2);
        assert!(players.is_suspended(a) && !players.is_suspended(b));
        assert_eq!(tag_of(&players, a), Some(1));
        players.get_mut(a).unwrap().common.selected = 11;
        let tc = enter(&mut players, c, &mut seat).unwrap();
        assert_eq!((players.depth(), seat.common.selected), (3, 3));
        assert_eq!(tag_of(&players, b), Some(2));
        exit(&mut players, tc, &mut seat);
        assert_eq!(seat.common.selected, 2);
        exit(&mut players, tb, &mut seat);
        assert_eq!(seat.common.selected, 11);
        assert!(!players.is_suspended(a));
        exit(&mut players, ta, &mut seat);
        assert_eq!(seat.common.selected, 0);
        assert_eq!(
            [a, b, c].map(|key| (players.home(key), tag_of(&players, key))),
            [
                (Home::Slot, Some(11)),
                (Home::Slot, Some(2)),
                (Home::Slot, Some(3))
            ]
        );
        assert_eq!((players.depth(), players.live_in_stack), (0, 0));
    }

    #[test]
    fn entering_an_acting_suspended_or_gone_player_changes_nothing() {
        let (mut players, mut seat) = rested();
        let (a, b) = (add(&mut players, 1), add(&mut players, 2));
        let gone = add(&mut players, 3);
        players.retire(gone).unwrap();
        let _ta = enter(&mut players, a, &mut seat).unwrap();
        let _tb = enter(&mut players, b, &mut seat).unwrap();
        for key in [a, b, gone] {
            assert!(enter(&mut players, key, &mut seat).is_err());
        }
        assert_eq!(
            (players.depth(), players.actor(), seat.common.selected),
            (2, Some(b), 2)
        );
        assert_eq!(tag_of(&players, a), Some(1));
    }

    #[test]
    fn an_out_of_order_ticket_comes_back_before_it_changes_anything() {
        let (mut players, mut seat) = rested();
        let (a, b) = (add(&mut players, 1), add(&mut players, 2));
        let ta = enter(&mut players, a, &mut seat).unwrap();
        let tb = enter(&mut players, b, &mut seat).unwrap();
        let ta = players
            .exit_boxes(ta, &mut seat.common, &mut seat.server)
            .expect_err("the outer ticket is not the stack's top");
        assert_eq!(
            (players.actor(), players.depth(), seat.common.selected),
            (Some(b), 2, 2)
        );
        assert!(players.is_suspended(a) && players.is_busy(a) && players.is_busy(b));
        exit(&mut players, tb, &mut seat);
        exit(&mut players, ta, &mut seat);
        assert!(!players.is_busy(a) && !players.is_busy(b));
    }

    #[test]
    fn open_frames_fail_the_rest_checks_without_being_recovered() {
        let (mut players, mut seat) = rested();
        let keys = [1, 2, 3].map(|conn| add(&mut players, conn));
        let mut tickets = Vec::new();
        for key in keys {
            tickets.push(enter(&mut players, key, &mut seat).unwrap());
        }
        assert_eq!(players.check_no_frames(), Err(PlayerRestFault::FrameOpen));
        assert_eq!(players.check_at_rest(), Err(PlayerRestFault::ActionOpen));
        assert_eq!((players.depth(), seat.common.selected), (3, 3));
        assert!(keys.iter().all(|key| !players.is_faulted(*key)));
        while let Some(ticket) = tickets.pop() {
            exit(&mut players, ticket, &mut seat);
        }
        assert_eq!(players.check_no_frames(), Ok(()));
        assert_eq!(players.check_at_rest(), Ok(()));
        players.put_console(PlayerRecord {
            common: seat.common,
            server: seat.server,
        });
        assert_eq!(players.check_at_rest(), Err(PlayerRestFault::ConsoleAway));
    }

    #[test]
    fn a_player_in_the_stack_cannot_be_retired() {
        let (mut players, mut seat) = rested();
        let (a, b) = (add(&mut players, 1), add(&mut players, 2));
        let ta = enter(&mut players, a, &mut seat).unwrap();
        let tb = enter(&mut players, b, &mut seat).unwrap();
        assert_eq!(players.retire(a), Err(Retire::Busy));
        assert_eq!(players.retire(b), Err(Retire::Busy));
        assert_eq!(tag_of(&players, a), Some(1));
        exit(&mut players, tb, &mut seat);
        exit(&mut players, ta, &mut seat);
        assert_eq!(players.retire(a), Ok(()));
        assert_eq!(players.retire(a), Err(Retire::Gone));
        assert_eq!(tag_of(&players, b), Some(2));
    }

    #[test]
    fn a_retired_key_stays_refused_after_its_slot_is_reused() {
        let (mut players, _seat) = rested();
        let old = add(&mut players, 1);
        players.retire(old).unwrap();
        let new = add(&mut players, 2);
        assert_eq!(new.index(), old.index());
        assert_ne!(new, old);
        assert_eq!(
            (
                players.home(old),
                tag_of(&players, old),
                tag_of(&players, new)
            ),
            (Home::Gone, None, Some(2))
        );
        assert!(players.get_mut(old).is_none() && !players.is_live(old));
    }

    #[test]
    fn a_slot_at_the_last_generation_retires_for_good() {
        let (mut players, _seat) = rested();
        let key = add(&mut players, 1);
        if let Slot::Live { generation, .. } = &mut players.slots[0] {
            *generation = NonZeroU32::MAX;
        }
        let last = PlayerKey::from_parts(key.index(), NonZeroU32::MAX);
        assert_eq!(players.retire(last), Ok(()));
        assert!(matches!(players.slots[0], Slot::Retired));
        assert_eq!(add(&mut players, 2).index(), 1);
        assert_eq!(players.home(last), Home::Gone);
    }

    #[test]
    fn disjoint_borrows_refuse_repeats_stale_keys_and_the_acting_player() {
        let (mut players, mut seat) = rested();
        let (a, b) = (add(&mut players, 1), add(&mut players, 2));
        let [x, y] = players.get_disjoint_mut([a, b]).unwrap();
        std::mem::swap(&mut x.common.selected, &mut y.common.selected);
        assert_eq!(
            (tag_of(&players, a), tag_of(&players, b)),
            (Some(2), Some(1))
        );
        assert!(players.get_disjoint_mut([a, a]).is_none());
        let _ticket = enter(&mut players, a, &mut seat).unwrap();
        assert!(players.get_disjoint_mut([a, b]).is_none());
    }

    #[test]
    fn closing_the_session_frees_every_record_and_keeps_the_console() {
        let (mut players, seat) = rested();
        players.put_console(PlayerRecord {
            common: seat.common,
            server: seat.server,
        });
        let keys = [1, 2].map(|conn| add(&mut players, conn));
        players.close_session();
        assert_eq!(players.live_count(), 0);
        assert!(keys.iter().all(|key| players.home(*key) == Home::Gone));
        let again = add(&mut players, 3);
        assert!(keys.iter().all(|key| *key != again));
        assert!(players.console_at_home());
    }

    #[test]
    fn a_fault_lasts_until_the_next_clear_and_a_clean_turn_keeps_it() {
        let (mut players, mut seat) = rested();
        let (a, b) = (add(&mut players, 1), add(&mut players, 2));
        players.mark_fault(a);
        let ticket = enter(&mut players, a, &mut seat).unwrap();
        exit(&mut players, ticket, &mut seat);
        assert_eq!(
            (players.is_faulted(a), players.is_faulted(b)),
            (true, false)
        );
        assert_eq!(players.faulted_conns().collect::<Vec<_>>(), [1]);
        players.clear_faults();
        assert!(!players.is_faulted(a));
        players.mark_fault(b);
        assert_eq!(
            (players.is_faulted(a), players.is_faulted(b)),
            (false, true)
        );
    }

    #[test]
    fn open_turns_are_marked_and_listed_acting_player_first() {
        let (mut players, mut seat) = rested();
        let (a, b, c) = (
            add(&mut players, 1),
            add(&mut players, 2),
            add(&mut players, 3),
        );
        let _ta = enter(&mut players, a, &mut seat).unwrap();
        let _tb = enter(&mut players, b, &mut seat).unwrap();
        players.mark_open_turns_faulted();
        assert_eq!(
            [a, b, c].map(|key| players.is_faulted(key)),
            [true, true, false]
        );
        assert_eq!(players.stack_conns().collect::<Vec<_>>(), [2, 1]);
    }

    #[test]
    fn a_departing_record_stays_reachable_until_it_is_retired_once() {
        let (mut players, _seat) = rested();
        let (a, b) = (add(&mut players, 1), add(&mut players, 2));
        players.depart(a);
        players.depart(a);
        assert_eq!(players.get(a).map(|r| r.common.selected), Some(1));
        players.retire_departed();
        assert_eq!(
            (players.home(a), players.home(b), players.live_count()),
            (Home::Gone, Home::Slot, 1)
        );
        players.depart(b);
        players.retire_departed();
        assert_eq!(players.live_count(), 0);
        players.retire_departed();
    }

    #[test]
    fn a_listed_departing_record_stays_pending_until_its_row_is_detached() {
        let (mut players, _seat) = rested();
        let key = add(&mut players, 1);
        players.set_link(key, GuestLink::Listed);
        players.depart(key);
        players.retire_departing(key);
        players.retire_departed();
        assert_eq!(players.home(key), Home::Slot);
        players.set_link(key, GuestLink::Detached);
        players.retire_departed();
        assert_eq!(players.home(key), Home::Gone);
    }

    #[test]
    fn a_busy_departing_record_stays_pending_until_its_action_has_ended() {
        let (mut players, mut seat) = rested();
        let (a, b) = (add(&mut players, 1), add(&mut players, 2));
        players.depart(a);
        let ticket = enter(&mut players, a, &mut seat).unwrap();
        players.retire_departing(a);
        players.retire_departed();
        assert_eq!(players.home(a), Home::Turn);
        exit(&mut players, ticket, &mut seat);
        assert_eq!(players.home(a), Home::Slot);
        players.retire_departed();
        assert_eq!((players.home(a), players.home(b)), (Home::Gone, Home::Slot));
    }

    #[test]
    fn retiring_one_departing_key_leaves_the_others_reachable() {
        let (mut players, _seat) = rested();
        let (a, b) = (add(&mut players, 1), add(&mut players, 2));
        players.depart(a);
        players.depart(b);
        players.retire_departing(a);
        assert_eq!((players.home(a), players.home(b)), (Home::Gone, Home::Slot));
        assert_eq!(players.get(b).map(|r| r.common.selected), Some(2));
        players.close_session();
        assert_eq!(players.live_count(), 0);
    }

    #[test]
    #[should_panic(expected = "a world closed inside a player action")]
    fn a_world_cannot_close_inside_a_player_action() {
        let (mut players, mut seat) = rested();
        let a = add(&mut players, 1);
        let _ticket = enter(&mut players, a, &mut seat).unwrap();
        players.close_session();
    }

    #[test]
    fn the_console_record_leaves_and_returns_once() {
        let mut players = Players::new();
        assert!(players.take_console().is_none());
        players.put_console(tagged(7));
        assert!(players.console_at_home());
        assert_eq!(players.take_console().unwrap().common.selected, 7);
        assert!(players.take_console().is_none() && !players.console_at_home());
    }

    #[test]
    fn the_slab_trait_allocates_and_tracks_the_row_link() {
        let mut players = Players::new();
        let key = PlayerSlab::allocate(&mut players, identity(5)).unwrap();
        assert!(players.is_live(key));
        assert!(matches!(players.link(key), Some(GuestLink::Detached)));
        players.set_link(key, GuestLink::Listed);
        assert!(matches!(players.link(key), Some(GuestLink::Listed)));
        assert_eq!(players.identity(key).map(|id| id.conn), Some(5));
        assert!(players.retire(key).is_ok());
        assert!(!players.is_live(key) && players.link(key).is_none());
    }

    #[test]
    fn suspensions_walk_innermost_first_and_forged_actor_only_applies_at_rest() {
        let (mut players, mut seat) = rested();
        let (a, b) = (add(&mut players, 1), add(&mut players, 2));
        players.forged_actor().conn = Some(99);
        players.forged_actor().name = Some("forged".into());
        assert_eq!(players.actor_conn(), Some(99));
        assert_eq!(players.actor_name(), Some("forged"));
        assert!(!players.conn_in_action(99));
        players.sync_identity(a, 1, 10, 100, true, "alpha");
        let ta = players
            .enter_boxes(a, &mut seat.common, &mut seat.server, Dim::Overworld)
            .unwrap();
        assert_eq!(players.actor_conn(), Some(1));
        assert_eq!(players.actor_uuid(), Some(10));
        assert_eq!(players.actor_entity(), Some(100));
        assert_eq!(players.actor_name(), Some("alpha"));
        assert!(players.actor_fake());
        let tb = players
            .enter_boxes(b, &mut seat.common, &mut seat.server, Dim::Nether)
            .unwrap();
        assert!(players.conn_in_action(1) && players.conn_suspended(1));
        assert!(players.conn_in_action(2) && !players.conn_suspended(2));
        assert_eq!(
            players.suspensions().collect::<Vec<_>>(),
            [
                Suspension {
                    member: Member::Player(a),
                    level: Dim::Nether,
                    by: b,
                    by_conn: 2,
                },
                Suspension {
                    member: Member::Console,
                    level: Dim::Overworld,
                    by: a,
                    by_conn: 1,
                },
            ]
        );
        assert_eq!(
            players.suspension_of_conn(1),
            players.suspension(Member::Player(a))
        );
        assert_eq!(players.suspension_of_conn(2), None);
        exit(&mut players, tb, &mut seat);
        exit(&mut players, ta, &mut seat);
        assert_eq!(players.actor_conn(), Some(99));
        assert!(players.suspensions().next().is_none());
    }

    #[test]
    fn console_lease_identity_sync_updates_header_without_stamping_revisions() {
        let mut players = Players::new();
        players.sync_identity(PlayerKey::CONSOLE, 9, 1, 2, false, "settled");
        let (actor, conn) = (players.actor_revision(), players.connection_revision());
        players.sync_console_lease_identity(42, 7, false, "leased");
        let id = &players.header(PlayerKey::CONSOLE).unwrap().identity;
        assert_eq!(id.conn, u32::MAX);
        assert_eq!(id.uuid, 42);
        assert_eq!(id.entity_id, 7);
        assert!(!id.fake);
        assert_eq!(id.name.as_ref(), "leased");
        assert_eq!(
            (players.actor_revision(), players.connection_revision()),
            (actor, conn)
        );
        players.sync_identity(PlayerKey::CONSOLE, u32::MAX, 43, 8, false, "durable");
        assert!(players.actor_revision() > actor);
        assert_eq!(players.connection_revision(), conn);
    }
}
