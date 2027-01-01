use super::{Dim, respawn_anchor::RespawnConfig};
use crate::game::server_side::PlayerRecord;
use crate::game::server_side::player_resolve::PlayerView;
use crate::game::server_side::players::{Home, Retire};
use mod_api::__private::game::*;
use mod_api::LevelRef;
use mod_api::{
    ActionOutcome, ActionRefused, EntityId, EntityRef, ExperienceOrbRef, ExperienceOrbWriteError,
    FakeEffect, GameMode, GlobalPos, Identifier, Incarnation, LevelReadError, PlayerAction,
    PlayerActionSetup, PlayerBodyRef, PlayerDataRefusal, PlayerRef, PlayerRespawnConfig,
    ScopedActionResult, Sidebar, TextFormError, VirtualHost,
};
use serde_json::json;
#[allow(unused_imports)]
use std::sync::{LazyLock, Mutex, atomic::Ordering};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use sunrise_command::{Arg, ArgType, Context};
use sunrise_core::position::BlockPos;
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_gameplay_common::game::native_entity_refs_common::server_occupant_incarnation;
use sunrise_gameplay_common::game::native_server::Acting;
use sunrise_gameplay_common::game::native_server::BaseTree;
use sunrise_gameplay_common::game::native_server::LevelTickListeners;
use sunrise_gameplay_common::game::native_server::PlayerRead;
use sunrise_gameplay_common::game::native_server::ScopedPlayerState;
use sunrise_gameplay_common::game::native_server::argument_kinds::command_arguments;
use sunrise_gameplay_common::game::native_server::argument_kinds::{
    custom_value, dimension_value, nbt_value, parsed_type, positional_value,
};
use sunrise_gameplay_common::game::native_server::command_tree_for;
use sunrise_gameplay_common::game::native_server::orb_meets;
use sunrise_gameplay_common::game::native_server::ordered_box;
use sunrise_gameplay_common::game::native_server::register_command_nodes;
use sunrise_gameplay_common::game::native_server::system_chat;
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_gameplay_common::game::{GameGameExt1 as _, GameGameExt3 as _};
use sunrise_items::items::ItemStack;
use sunrise_level::world::World;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::lan::{ActorIdentity, GuestRead, PlayerKey, PlayerPartsRef};
use sunrise_sim::store::{
    entity_store::EntityStore, key::EntityKey, occupant::ServerOccupant, owner::ServerTarget,
};
use sunrise_sim::{
    lan::{
        abilities::PlayerAbilities, data::component_nbt, guest::Guest, scoreboard::SidebarContents,
    },
    motion::PlayerMotion,
};

#[path = "native_server/registered_commands_server.rs"]
pub(in crate::game) mod registered_commands;

/// Helpers for server mods, kept as stable as the hook points.
// Native mods use these; nothing in Sunrise does.
#[allow(dead_code)]
/// The resident record a server write will borrow, without borrowing `Game` itself.
pub(in crate::game) enum PlayerTurn {
    Acting,
    Parked(u32),
}

impl PlayerTurn {
    pub(in crate::game) fn run<'a, R>(
        self,
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'a>,
        f: impl FnOnce(&mut crate::game::ServerGame<'a>, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        match self {
            Self::Acting => Some(f(game, lp)),
            Self::Parked(conn) => game.as_player(lp, conn, f),
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// The exact record handle of `key`; none without a world epoch or a live record.
    pub(in crate::game) fn server_player_ref(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<PlayerRef> {
        self.mint_player_ref(key)
    }

    /// `server_player_ref` for a caller with no turn in hand.
    pub(in crate::game) fn mint_player_ref(&self, key: PlayerKey) -> Option<PlayerRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        let identity = &self.server.players.header(key)?.identity;
        (identity.entity_id != 0).then_some(())?;
        let record = self.server.players.record_token(key)?;
        Some(player_ref(epoch, record, identity.uuid))
    }

    /// The guard serial of `key`'s exact current body; the acting body is read from the turn.
    fn server_player_current_guard(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<sunrise_sim::lan::player_record::BodyGuard> {
        if self.player_in_turn(key) {
            self.server_acting_body(lp)
                .filter(|body| body.key == key)
                .map(|body| body.guard)
        } else {
            self.server
                .players
                .player_body_of(key)
                .map(|body| body.guard)
        }
    }

    /// The wire id and incarnation of the exact current body of `key`; the acting body is the turn's.
    fn server_player_body_identity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<(EntityId, Incarnation)> {
        let guard = self.server_player_current_guard(lp, key)?;
        let id = EntityId::new(self.server.players.header(key)?.identity.entity_id as u32)?;
        Some((id, guard_incarnation(guard)?))
    }

    /// Live handle of the acting player's current body under `wire`, read from the turn's guard without a lease.
    pub(in crate::game) fn server_acting_body_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        wire: u32,
    ) -> Option<EntityRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        let id = EntityId::new(wire)?;
        let inc = guard_incarnation(self.server_acting_body(lp)?.guard)?;
        Some(entity_ref(epoch, id, inc))
    }

    /// The exact handle of whatever holds wire id `wire` now; minting only, never a resolve.
    pub(in crate::game) fn server_mint_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        wire: u32,
    ) -> Option<EntityRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        let id = EntityId::new(wire)?;
        let inc = match (crate::game::server_side::ServerAtRef { g: self, lp }).target(id) {
            Some(ServerTarget::Entity(entry)) => match entry.occupant {
                ServerOccupant::Entity(_) => server_occupant_incarnation(entry.occupant),
                ServerOccupant::Player(body) => self
                    .server_player_current_guard(lp, body.key)
                    .filter(|&guard| guard == body.guard)
                    .and_then(|_| server_occupant_incarnation(entry.occupant)),
            },
            Some(ServerTarget::Part(alias)) => server_occupant_incarnation(alias.dragon_occupant),
            None => None,
        }
        .or_else(|| {
            let conn = self
                .common
                .player_state
                .cloning_players
                .iter()
                .rev()
                .find(|player| player.entity == Some(wire))?
                .conn;
            let key = self.command_guest(conn)?.player;
            guard_incarnation(self.server_player_current_guard(lp, key)?)
        })?;
        Some(entity_ref(epoch, id, inc))
    }

    /// The exact key `entity` names in the acting level; none for another epoch or a replaced body.
    pub(in crate::game) fn server_entity_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<EntityKey> {
        (self.common.native_lifecycle.epoch()? == entity.epoch()
            && entity.incarnation() == Incarnation::ENTITY)
            .then_some(())?;
        lp.common.lv.store.by_id(entity.id())?.entity_key()
    }

    /// The exact handle of the live entity at `key` in the acting level.
    pub(in crate::game) fn server_entity_ref(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<EntityRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        let base = lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
        Some(entity_ref(epoch, base.id, Incarnation::ENTITY))
    }

    /// The exact current body handle of `key` (the acting body when `key` is in the turn).
    pub(in crate::game) fn server_player_body_ref(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<PlayerBodyRef> {
        let player = self.server_player_ref(lp, key)?;
        let (id, inc) = self.server_player_body_identity(lp, key)?;
        Some(player_body_ref(player, id, inc))
    }

    /// `player`'s record key: the epoch must match, then the exact record token, never the UUID.
    pub(in crate::game) fn server_player_key(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<PlayerKey> {
        (self.common.native_lifecycle.epoch()? == player.epoch()).then_some(())?;
        self.server.players.key_of_token(player.record())
    }

    /// `EntitiesBackend::player_body` on the server.
    pub(in crate::game) fn server_player_body(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<PlayerBodyRef> {
        let key = self.server_player_key(lp, player)?;
        let (id, inc) = self.server_player_body_identity(lp, key)?;
        Some(player_body_ref(player, id, inc))
    }

    /// Whether the acting player is in the level in place: a guest's own level is their hub
    /// record's, also when a hook of another level borrows them into its turn. A raw throw,
    /// equip sound or block break requires that level in place; `/give`'s effects replay in
    /// that level separately.
    pub(in crate::game) fn acting_in_level_in_place(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        let Some(conn) = self.server.players.actor_conn() else {
            return true;
        };
        self.server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .is_none_or(|g| g.dimension == lp.common.lv.dim().id())
    }
    /// Discard state belonging to an already removed connectionless guest.
    pub(in crate::game) fn cleanup_fake_player(
        &mut self,
        _host: &mut super::lan::LanHost,
        guest: &Guest,
    ) {
        debug_assert!(
            !self.server.players.in_player_action(),
            "a fake leaves between player actions"
        );
        match self.server.players.retire(guest.player) {
            Ok(()) | Err(Retire::Gone) => {}
            Err(Retire::Busy) => debug_assert!(false, "a fake's action is open at its cleanup"),
        }
    }
    pub(in crate::game) fn fake_action_actor(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
        action: PlayerAction,
    ) -> Result<(usize, u32), ActionRefused> {
        let Some(key) = self.server_player_key(lp, player) else {
            return Err(ActionRefused::Stale);
        };
        let found = match self.resolve_who(Who::Placed(key)) {
            Some(Resolved::Guest(guest, Some(index))) => Some((index, guest)),
            _ => None,
        };
        let (gi, conn) = match found {
            Some((gi, g)) if g.is_fake() => (gi, g.conn),
            Some(_) => return Err(ActionRefused::NotFake),
            // Not in the hub's list as itself: the acting player, or gone.
            None => {
                return Err(match self.player_is_fake(lp, player) {
                    Some(false) => ActionRefused::NotFake,
                    Some(true) => ActionRefused::Busy,
                    None => ActionRefused::Stale,
                });
            }
        };
        if self.server.players.in_player_action()
            || !(self.common.transactions.is_empty() || self.in_level_tick_boundary_alone())
            || self.server.fake_action.0.acting()
        {
            return Err(ActionRefused::Busy);
        }
        if let PlayerAction::InteractOn { location, .. } = action
            && !location.iter().all(|v| v.is_finite())
        {
            return Err(ActionRefused::InvalidSetup);
        }
        if let PlayerAction::Attack { target } | PlayerAction::InteractOn { target, .. } = action
            && (self.common.native_lifecycle.epoch() != Some(target.epoch())
                || self
                    .server_player_body(lp, player)
                    .is_some_and(|body| body.id() == target.id()))
        {
            return Err(ActionRefused::InvalidTarget);
        }
        Ok((gi, conn))
    }

    /// Whether the only open transaction is the one a server level tick's dispatch opens around
    /// each listener (#5750): a machine's fake player acts from its level tick.
    pub(in crate::game) fn in_level_tick_boundary_alone(&self) -> bool {
        LevelTickListeners::marked() && self.transactions.len() == 1
    }
    /// Whether `effect` must not start because the player acting is a fake one: true stops it,
    /// and, inside `perform_action`, records it for the action's answer. The one check every
    /// effect a fake can't take part in makes where it starts.
    pub fn fake_blocks(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
        effect: FakeEffect,
    ) -> bool {
        if !self.server.players.actor_fake() {
            return false;
        }
        self.server.fake_action.0.block(effect);
        true
    }
    /// Create or retrieve a connectionless player for the level currently in place.
    pub fn fake_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        uuid: u128,
        name: &str,
    ) -> Option<PlayerRef> {
        if self.handle_dim(lp, level) != Ok(lp.common.lv.dim())
            || self.server.players.in_player_action()
            || !sunrise_sim::offline_name::valid_name(name)
        {
            return None;
        }
        self.common.native_lifecycle.epoch()?;
        if self
            .common
            .level
            .player_uuid
            .map(sunrise_sim::lan::playerdata::ints_uuid)
            == Some(uuid)
        {
            return None;
        }
        let host = self.server.lan.as_ref()?;
        if host
            .hub
            .guests
            .iter()
            .any(|g| g.uuid == uuid && g.participates_online())
        {
            return None;
        }
        if let Some(g) = host
            .hub
            .guests
            .iter()
            .find(|g| g.uuid == uuid && g.dimension == level.dimension_id())
        {
            return if g.name == name {
                self.server_player_ref(lp, g.player)
            } else {
                None
            };
        }
        let id = self.server.next_entity.checked_add(1)?;
        // The guest record keeps the same 32 bits as its signed carrier, as `Hub::admit` does
        // for a joining player: IDs from 0x8000_0000 on are as good as any (#6374).
        let entity_id = id as i32;
        let motion = PlayerMotion::new(
            self.common.motion,
            sunrise_core::geometry::Vec3::new(0.0, 0.0, 0.0),
        );
        let host = self.server.lan.as_mut()?;
        let conn = host.hub.lan.shared.next_id()?;
        let identity = ActorIdentity {
            conn,
            uuid,
            entity_id,
            fake: true,
            name: name.into(),
        };
        let player = self
            .server
            .players
            .allocate_with(identity, PlayerRecord::for_guest())
            .ok()?;
        self.server
            .players
            .get_mut(player)
            .expect("a record just allocated is in its slot")
            .body_parts()
            .body
            .install(|_| Box::new(motion));
        let mut guest = Guest::connectionless(player, conn, uuid, name.into(), entity_id, [0.0; 3]);
        guest.dimension = level.dimension_id().to_owned();
        let incarnation = guest.incarnation();
        host.hub.guests.push(guest, &mut self.server.players);
        self.server.next_entity = id;
        let record = self
            .server
            .players
            .get_mut(player)
            .expect("a record just allocated is in its slot");
        record
            .body_parts()
            .body
            .settle(sunrise_sim::lan::HealthApply::IfChanged);
        let guard = record.body_view().body.current_guard();
        if let Some(guard) = guard {
            self.register_settled_guest_body(lp, player, guard, incarnation);
        }
        self.server_player_ref(lp, player)
    }
    /// The player whose action or command a hook hears, as their state is
    /// swapped in (command executors, `native_right_click_block`,
    /// `native_use_on`, `native_break_block`...): None outside such a
    /// hook.
    pub fn native_acting_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<PlayerRef> {
        lp.common.pl.player.as_ref()?;
        self.server.players.actor_name()?;
        self.server_player_ref(lp, self.server.players.actor()?)
    }
    /// Runs `f` with the player `uuid`'s state in place, against the level in place: theirs
    /// already when they are acting (a guest in their turn, or the `Game`'s own player where no
    /// guest holds them), else a guest's through `as_player`, including within another guest's
    /// turn. What `f` writes to the player's own state holds wherever they are; what would land
    /// in the world checks [`Self::acting_in_level_in_place`]. False when it didn't run: no such
    /// player here, or dead.
    pub(in crate::game) fn native_as_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        uuid: u128,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) -> bool {
        if self.server.players.actor_uuid() == Some(uuid) {
            return self.native_as_acting(lp, f);
        }
        // With no guest's turn running, `native_acting_id` is the world's owner: on a server
        // thread that owner is a guest too, whose state is theirs, not the `Game`'s own.
        let conn = self
            .native_player_holder(lp, uuid)
            .filter(|g| !self.parked_guest_read(g).body.death.dead)
            .map(|g| g.conn);
        match conn {
            Some(conn) => self.as_player(lp, conn, f).is_some(),
            None if uuid == self.native_acting_id(lp) => self.native_as_acting(lp, f),
            None => false,
        }
    }
    /// Runs `f` in the turn of the player a handle names, against the level in place. False
    /// when it didn't run: stale or dead.
    pub fn native_as_player_handle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) -> bool {
        self.player_handle_turn(lp, player, true)
            .and_then(|turn| turn.run(lp, self, f))
            .is_some()
    }

    /// Resolve a server setter's receiver. Dead players still have a writable record.
    pub(in crate::game) fn native_resident_player_turn(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<PlayerTurn, PlayerDataRefusal> {
        if !self.common.is_logical_server() {
            return Err(PlayerDataRefusal::Client);
        }
        self.player_handle_turn(lp, player, false)
            .ok_or(PlayerDataRefusal::Stale)
    }

    /// `native_resident_player_turn` for a living player only: a dead one is `Stale`.
    pub(in crate::game) fn native_living_player_turn(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<PlayerTurn, PlayerDataRefusal> {
        if !self.common.is_logical_server() {
            return Err(PlayerDataRefusal::Client);
        }
        self.player_handle_turn(lp, player, true)
            .ok_or(PlayerDataRefusal::Stale)
    }

    pub(in crate::game) fn native_as_resident_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) -> bool {
        self.native_resident_player_turn(lp, player)
            .ok()
            .and_then(|turn| turn.run(lp, self, f))
            .is_some()
    }

    pub(in crate::game) fn player_handle_turn(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
        require_living: bool,
    ) -> Option<PlayerTurn> {
        let view = self.player_handle_view(lp, player)?;
        if self.player_in_turn(view.key()) {
            if require_living {
                self.native_live_acting_body(lp)?;
            } else {
                view.body().body.motion()?;
            }
            return Some(PlayerTurn::Acting);
        }
        let conn = self.player_key_row(view.key())?.conn;
        if self.server.players.conn_suspended(conn) || (require_living && view.body().death.dead) {
            return None;
        }
        Some(PlayerTurn::Parked(conn))
    }
    /// Resolve the source once at the command boundary, retaining its output origin.
    pub fn native_command_origin(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        permission: u8,
    ) -> super::commands::R<mod_api::CommandSource> {
        use super::commands::err;
        use mod_api::CommandSource;
        let permission = mod_api::PermissionLevel::from_level(i32::from(permission));
        let source = self
            .server
            .command_source
            .clone()
            .unwrap_or_else(|| self.player_source(lp));
        use crate::game::state_seam::CommandOrigin;
        let origin = match CommandOrigin::read(lp, self, &source) {
            CommandOrigin::Function(id) => CommandSource::Function {
                id: mod_api::Identifier::parse(id).map_err(|_| err("command.failed", &[]))?,
                permission,
            },
            CommandOrigin::Block((x, y, z), dimension) => CommandSource::CommandBlock {
                position: [x, y, z],
                level: dimension.key(),
                permission,
            },
            CommandOrigin::Cart(id) => {
                let entity = self
                    .with_source(
                        lp,
                        super::commands::execute::Source {
                            level: source.origin,
                            ..source
                        },
                        |game, lp| game.entity(lp, id),
                    )
                    .map_err(|refused| refused.command_error())?
                    .ok_or_else(|| err("argument.entity.notfound.entity", &[]))?;
                CommandSource::CommandBlockMinecart { entity, permission }
            }
            CommandOrigin::Player(actor) => {
                #[cfg(test)]
                crate::game::state_seam::tests::record_command_actor(actor);
                let _ = actor;
                let player = self
                    .native_acting_player(lp)
                    .ok_or_else(|| err("argument.entity.notfound.player", &[]))?;
                CommandSource::Player { player, permission }
            }
            CommandOrigin::Console => CommandSource::Console { permission },
        };
        Ok(origin)
    }
    /// `CommandSourceStack.sendFailure` for a mod's executor: the red line to the originating
    /// source, using vanilla's silence and block/cart track-output rules. The command's result
    /// is whatever the executor returns.
    pub(in crate::game) fn native_failure(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        line: Text,
    ) {
        let source = self
            .server
            .command_source
            .clone()
            .unwrap_or_else(|| self.player_source(lp));
        let _ = self.with_source(
            lp,
            super::commands::execute::Source {
                level: source.origin,
                ..source
            },
            |game, lp| game.command_failure(lp, line),
        );
    }
    /// A command's success feedback: `CommandSourceStack.sendSuccess(line,
    /// broadcast_to_admins)` from the executor's source, the line to its
    /// originating source and, with `broadcast_to_admins`, the other operators
    /// and the log (`send_success`). The executing level is in place: the
    /// entity's name is read there, the origin block or minecart in its own.
    pub fn native_feedback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        line: Text,
        broadcast_to_admins: bool,
    ) {
        let source = self
            .server
            .command_source
            .clone()
            .unwrap_or_else(|| self.player_source(lp));
        let _ = self.with_source(lp, source, |game, lp| {
            game.send_success(lp, line, broadcast_to_admins)
        });
    }
    /// Asks the mods what root commands each player's tree keeps
    /// (`native_player_commands_sent`) and stores the answer in the hub,
    /// Commands.sendCommands: build this recipient's tree once, let the installed
    /// listeners select exclusions, then encode and send that same tree.
    pub fn send_player_command_tree(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(i) = host.hub.guests.connection_index(conn) else {
            return;
        };
        let guest = &host.hub.guests[i];
        if !guest.participates_online() {
            return;
        }
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let Some(mode) = sunrise_sim::lan::PlayerRecords::mode_view(&players, guest.player) else {
            return;
        };
        let permission = mode.permission;
        let graph = host.hub.command_graph(permission);
        let mut hidden = Vec::new();
        if mod_api::__private::listened(mod_api::HookId::PlayerCommandsSent)
            && let Some(player) = self.server_player_ref(lp, guest.player)
        {
            let mut dispatch = |game: &Self, lp: &crate::game::server_side::ServerTurn| {
                let roots = graph.roots();
                let send = Arc::new(());
                let name_at = |index: usize| roots.clone().nth(index).expect("indexed usable root");
                let mut answers = |answer: mod_api::Answered<mod_api::CommandTreeSelection>| {
                    if let Some(indexes) =
                        mod_api::__private::selected_command_roots(&send, answer.answer)
                    {
                        hidden.extend(indexes);
                    } else {
                        log::warn!(
                            "mod {}: player_commands_sent returned an exclusion from a different command tree",
                            answer.mod_id
                        );
                    }
                };
                game.native_player_commands_sent(
                    lp,
                    mod_api::__private::PlayerCommandsSentCall {
                        player,
                        tree: mod_api::__private::command_tree_filter(roots.len(), &name_at, &send),
                        answers: &mut answers,
                    },
                );
            };
            if !guest.placed && self.server.players.actor_conn() != Some(conn) {
                // The joining body exists but is not in the online player list yet.
                if let Err(error) = self.as_player_at(lp, i, conn, |game, lp| dispatch(game, lp)) {
                    log::error!(
                        "player_commands_sent: cannot lend the joining player for connection {conn}: {error:?}"
                    );
                }
            } else {
                dispatch(self, &*lp);
            }
        }
        // A joining turn may have moved hub rows while settling callbacks.
        if let Some(host) = self.server.lan.as_ref()
            && let Some(i) = host.hub.guests.connection_index(conn)
        {
            let packet = host.hub.encode_command_graph(graph, &hidden);
            host.hub.send_commands(i, packet);
        }
    }
    /// Resolve a UUID-based item place in the acting state or a parked guest's own record.
    /// Unlike a write, a read never initializes a body or the level owner's UUID.
    pub(in crate::game::server_side) fn native_item_place_player<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        uuid: u128,
    ) -> Option<PlayerRead<'a>> {
        if self.server.players.actor_uuid() != Some(uuid) {
            if let Some(guest) = self.native_player_holder(lp, uuid) {
                let read = self.parked_guest_read(guest);
                return (!read.body.death.dead
                    && self.server.players.actor_conn() != Some(guest.conn))
                .then_some(PlayerRead::Guest(read));
            }
            if self.server.players.actor_uuid().is_some()
                || self
                    .common
                    .level
                    .player_uuid
                    .map(sunrise_sim::lan::playerdata::ints_uuid)
                    != Some(uuid)
            {
                return None;
            }
        }
        Some(PlayerRead::Acting {
            mode: Some(self.common.mode_id(&lp.common)),
            body: Some(self.native_live_acting_body(lp)?),
            abilities: self
                .server
                .players
                .actor_conn()
                .is_some()
                .then_some(lp.common.pl.abilities),
            last_death: lp.pl.data.last_death.as_ref(),
        })
    }
    /// A mod changed the commands it registers (`native_register_commands`):
    /// at the start of the next server tick every mod is asked again, the
    /// commands players may run are rebuilt, and every player on the server is
    /// sent their tree again, after `native_player_commands_sent`. Nothing
    /// happens where no world is open to players, and nothing for a server
    /// whose mods never call it. API @API:refresh_commands@.
    pub(in crate::game) fn native_refresh_commands(&mut self) {
        self.server.native_commands.0.refresh = true;
    }
    /// The real players on this server, in join order, including an integrated
    /// server's own player even when the world is not open to LAN. Empty on a client.
    pub fn native_server_players(&self) -> Vec<PlayerRef> {
        let Some(host) = &self.server.lan else {
            return Vec::new();
        };
        // Construct from the online records, not the live-body resolver: outer
        // players remain connected while their bodies are suspended by a turn.
        host.hub
            .online_players()
            .filter_map(|g| self.mint_player_ref(g.player))
            .collect()
    }
    pub(in crate::game) fn perform_fake_action(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        conn: u32,
        action: PlayerAction,
    ) -> Result<ActionOutcome, ActionRefused> {
        let acting = Acting::start(&self.server.fake_action.0);
        let failed = std::mem::replace(&mut self.server.use_failed, false);
        let consumed = match action {
            PlayerAction::UseOn { hand, pos, hit } => {
                let hit = super::Hit {
                    pos,
                    face: hit.face,
                    point: hit.point,
                    inside: hit.inside,
                };
                self.guest_use_item_on(lp, conn, gi, hit, hand, None)
            }
            PlayerAction::UseItem { hand } => self.guest_use_item(lp, conn, gi, hand, None),
            PlayerAction::InteractOn {
                hand,
                target,
                location,
            } => self.guest_interact(lp, conn, gi, target.wire_id(), hand, location),
            PlayerAction::Attack { target } => self.guest_attack(lp, conn, gi, target.wire_id()),
            PlayerAction::BreakBlock { pos } => self.guest_break_block(lp, conn, gi, pos),
        };
        // FAIL ends the click, but is not a consuming InteractionResult.
        let consumed = consumed.map(|used| used && !self.server.use_failed);
        self.server.use_failed = failed;
        let consumed = consumed?;
        Ok(match acting.blocked() {
            Some(effect) => ActionOutcome::EffectBlocked(effect),
            None if consumed => ActionOutcome::Consumed,
            None => ActionOutcome::Passed,
        })
    }
    /// A guest's command for the mods, inside their swap (`run_guest_command`).
    /// `None` leaves dispatch to the caller; `Some(false)` is a handled failure.
    pub fn perform_native_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        permission: u8,
        line: &str,
        quiet: bool,
    ) -> Option<bool> {
        let host = self.server.lan.as_ref()?;
        if self.server.native_commands.0.level(line)? > permission {
            return None;
        }
        host.hub.guest(conn)?;
        let ok = self.with_source_permission(permission, |game| {
            if quiet {
                game.run_command_quietly(lp, line)
            } else {
                game.run_command(lp, line)
            }
        });
        Some(ok)
    }
    /// A console line for the mods: true when a mod registered its command
    /// (`native_register_commands`). The console is level 4, so a registered
    /// usage is always allowed; a command no mod takes answers as vanilla's
    /// unknown command.
    pub fn perform_native_console_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        line: &str,
    ) -> bool {
        if self.server.lan.is_none() || self.server.native_commands.0.level(line).is_none() {
            return false;
        }
        let ran = self.as_console_in_spawn_level(lp, |game, lp| {
            game.run_command(lp, line);
        });
        if let Err(why) = ran {
            log::warn!("console line refused: {why}");
        }
        true
    }
    pub(in crate::game) fn server_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: u128,
    ) -> Option<PlayerRef> {
        let key = self.player_lookup(lp, uuid)?;
        self.server_player_ref(lp, key)
    }
    pub(in crate::game) fn server_player_read_both<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<PlayerRead<'a>> {
        let view = self.player_handle_view(lp, player)?;
        if !self.player_in_turn(view.key())
            && let Some(guest) = self.player_key_row(view.key())
        {
            return Some(PlayerRead::Guest(self.parked_guest_read(guest)));
        }
        Some(PlayerRead::Acting {
            mode: Some(view.mode().game_mode()),
            body: view.body().body.motion(),
            abilities: Some(view.common().abilities),
            last_death: view.server().data.last_death.as_ref(),
        })
    }
    pub(in crate::game) fn server_player_client_brand(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&str> {
        if let Some(guest) = self.player_connection_record(lp, player) {
            return Some(&guest.brand);
        }
        (self.native_acting_player(lp) == Some(player)).then_some("")
    }
    pub(in crate::game) fn server_player_collision_flags(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<Option<mod_api::CollisionFlags>, mod_api::LevelReadError> {
        Ok(self.player_handle_view(lp, player).and_then(|view| {
            // A connected player's position reports do not retain collision
            // flags, even when its body is swapped in for a server guest turn.
            if !self.player_in_turn(view.key()) || self.server.players.actor_conn().is_some() {
                return None;
            }
            let flags = view.body().body.motion()?.collision;
            Some(mod_api::CollisionFlags::new(
                flags.horizontal,
                flags.minor,
                flags.vertical,
                flags.below,
            ))
        }))
    }
    /// Whether `SleepStatus.update` counts the player: not a spectator, not a
    /// fake, and not an ignored player who is out of bed (`sleep_counts`'s
    /// own rule). None for a stale or unavailable player.
    pub(in crate::game) fn player_counts_for_sleep(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<bool> {
        let ignored = |game: &Self| {
            game.server
                .lan
                .as_ref()
                .is_some_and(|host| host.sleep_ignored.contains(&player.uuid()))
        };
        let view = self.player_handle_view(lp, player)?;
        Some(match self.player_key_row(view.key()) {
            Some(guest) if !self.player_in_turn(view.key()) => {
                self.guest_counts_for_sleep(guest, view.mode())
            }
            // The player in place: the host's own, or a guest in their turn.
            _ => {
                let mode = view.mode();
                !(self.player_in_turn(view.key()) && self.server.players.actor_fake())
                    && !mode.spectator()
                    && (mode.is_sleeping() || !ignored(self))
            }
        })
    }
    /// Server arm for the dimension key of an online player (`ServerPlayer.level().dimension()`).
    pub(in crate::game) fn server_player_dimension_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<mod_api::DimensionKey> {
        if self.common.native_lifecycle.epoch()? != player.epoch() {
            return None;
        }
        if self.native_acting_player(lp) == Some(player) {
            let dim = match self.server.players.actor_conn() {
                Some(conn) => {
                    let g = self.command_guest(conn)?;
                    Dim::named(&g.dimension).key()
                }
                None => lp.common.lv.dim().key(),
            };
            return Some(dim);
        }
        if let Some(guest) = self.online_player_record(lp, player) {
            return Some(Dim::named(&guest.dimension).key());
        }
        if self.player_handle_key(lp, player) == Some(PlayerKey::CONSOLE) {
            return Some(lp.common.lv.dim().key());
        }
        None
    }
    /// Whether a live player handle names a connectionless actor.
    pub fn player_is_fake(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<bool> {
        let key = self.player_handle_key(lp, player)?;
        Some(self.server.players.identity(key)?.fake)
    }
    /// The stable name of a connected or acting player. None for a stale or
    /// unavailable player; displaced online players retain their identity.
    pub(in crate::game) fn player_name<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&'a str> {
        if self.native_acting_player(lp) == Some(player) {
            return self.server.players.actor_name();
        }
        Some(&self.online_player_record(lp, player)?.name)
    }
    /// A machine's one use on the persistent actor, with its private state put back even
    /// when the action refuses. Only the existing guest turn runs gameplay and its hooks.
    pub fn player_perform_action_scoped(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        action: PlayerAction,
        setup: PlayerActionSetup,
    ) -> Result<ScopedActionResult, ActionRefused> {
        let (gi, conn) = self.fake_action_actor(lp, player, action)?;
        self.beside_listener_journal(lp, |game, lp| {
            game.perform_scoped(lp, gi, conn, action, setup)
        })
    }

    /// Runs a fake player's action outside the level tick listener's own transaction.
    pub(in crate::game) fn beside_listener_journal<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        act: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> T,
    ) -> T {
        if self.common.transactions.is_empty() {
            return act(self, lp);
        }
        let has_saved_boards = self
            .common
            .transactions
            .open_frames()
            .any(|frame| frame.board.is_some());
        let frames = std::mem::take(&mut self.common.transactions.frames);
        let parked_score = self.common.score.suspend_frames(has_saved_boards);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _outside = LevelTickListeners::mark(false);
            act(self, lp)
        }));
        // Anything the action left open nests in the listener's transaction.
        let inner = std::mem::replace(&mut self.common.transactions.frames, frames);
        let committed_board = inner.iter().find_map(|frame| frame.board.as_ref());
        self.common.score.resume_frames_extending(
            parked_score,
            self.common
                .transactions
                .frames
                .iter_mut()
                .chain(self.common.transactions.suspended.iter_mut().flatten())
                .map(|frame| &mut frame.board),
            committed_board,
        );
        self.common.transactions.frames.extend(inner);
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    fn perform_scoped(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        conn: u32,
        action: PlayerAction,
        setup: PlayerActionSetup,
    ) -> Result<ScopedActionResult, ActionRefused> {
        if !setup.eye.iter().all(|v| v.is_finite())
            || !setup.yaw.is_finite()
            || !setup.pitch.is_finite()
        {
            return Err(ActionRefused::InvalidSetup);
        }
        let full_attack_charge = setup.full_attack_charge;
        let mut state = ScopedPlayerState::new(self.common.motion, self.items(), setup)?;
        let host = self.server.lan.as_mut().expect("validated fake's host");
        let player = host.hub.guests[gi].player;
        let mut play = std::mem::take(
            self.server
                .players
                .get_mut(player)
                .expect("a validated fake keeps its record"),
        );
        let (slot, attachments) = self
            .server
            .players
            .record_and_attachments_mut(player)
            .expect("a validated fake keeps its record");
        swap_kept(&mut play, slot);
        let (parts, body, progress, mode) = slot.all(attachments);
        state.enter(parts, body, progress, mode);
        // This body is created with the setup's equipment and never reaches a body tick.
        // Install its modifiers before the first action or calculation of attack charge.
        let acted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let initialized = self.as_player_at(lp, gi, conn, |game, lp| {
                game.put_equipment_modifiers(lp);
                if full_attack_charge {
                    game.charge_attack_fully(lp);
                }
            });
            if initialized.is_ok() {
                self.perform_fake_action(lp, gi, conn, action)
            } else {
                Err(ActionRefused::Busy)
            }
        }));
        let (slot, attachments) = self
            .server
            .players
            .record_and_attachments_mut(player)
            .expect("a validated fake keeps its record");
        let (parts, body, progress, mode) = slot.all(attachments);
        let held = parts
            .items
            .inventory
            .get_mut(*parts.selected)
            .and_then(Option::take)
            .filter(|s| s.count > 0);
        let other: Vec<sunrise_items::items::ItemStack> = parts
            .items
            .inventory
            .iter_mut()
            .chain([&mut *parts.items.offhand, &mut *parts.items.carried])
            .chain(parts.items.armor.iter_mut())
            .filter_map(Option::take)
            .filter(|s| s.count > 0)
            .collect();
        let position = body.body.view().position();
        state.exit(parts, body, progress, mode);
        let record = self
            .server
            .players
            .get_mut(player)
            .expect("a validated fake keeps its record");
        swap_kept(&mut play, record);
        *record = play;
        let outcome = acted.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        // A stack the API can't represent (a saved item this build doesn't have, #1364) is never
        // destroyed or replaced: it goes back into the world where the actor stood, with
        // vanilla's default pickup delay so a repeating action doesn't take it again next tick.
        // It joins as any drop does, so a join listener may keep it out; only the stacks that
        // joined are counted.
        let mut unrepresentable = 0;
        let mut represent = |stack: sunrise_items::items::ItemStack| match stack.try_into_api() {
            Ok(stack) => Some(stack),
            Err(_) => {
                // ItemEntity.setDefaultPickUpDelay.
                self.push_item_entity(lp, stack, position, None, 10, None);
                if self.join_item_entity(lp, self.server.next_entity, position) {
                    unrepresentable += 1;
                }
                None
            }
        };
        let held = held.and_then(&mut represent);
        let other = other.into_iter().filter_map(&mut represent).collect();
        outcome.map(|outcome| ScopedActionResult::new(outcome, held, other, unrepresentable))
    }
    /// Remove a fake without treating it as a disconnect or saving it.
    pub fn player_remove_fake(&mut self, player: PlayerRef) -> bool {
        if self.server.players.in_player_action() {
            return false;
        }
        if self.common.native_lifecycle.epoch() != Some(player.epoch()) {
            return false;
        }
        let Some(key) = self.server.players.key_of_token(player.record()) else {
            return false;
        };
        let Some(mut host) = self.server.lan.take() else {
            return false;
        };
        let index = host.hub.guests.iter().position(|g| {
            g.is_fake()
                && g.player == key
                && host
                    .hub
                    .holder_guest(g.uuid, &g.dimension)
                    .is_some_and(|owner| owner.conn == g.conn)
        });
        let removed = if let Some(index) = index {
            let guest = host.hub.guests.remove(index, &mut self.server.players);
            self.cleanup_fake_player(&mut host, &guest);
            true
        } else {
            false
        };
        self.server.lan = Some(host);
        removed
    }
    /// `ServerPlayer.getRespawnConfig`: the player's respawn point as the
    /// game keeps it (the guest's record, or the acting player's in place),
    /// `Some(None)` when they have none. None for a stale or unavailable
    /// player, or a dimension key the API can't name.
    pub(in crate::game) fn player_respawn_config(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<Option<PlayerRespawnConfig>> {
        let view = self.player_handle_view(lp, player)?;
        let saved = if self.player_in_turn(view.key()) {
            view.server().respawn.live().map(|c| c.saved())
        } else {
            view.mode().respawn_saved.cloned()
        };
        let Some((dimension, [x, y, z], yaw, _pitch, forced)) = saved else {
            return Some(None);
        };
        Some(Some(PlayerRespawnConfig {
            position: GlobalPos::new(Identifier::parse(&dimension).ok()?, BlockPos::new(x, y, z)),
            yaw,
            forced,
        }))
    }
    /// Stores a server player's `Abilities` and tells their client
    /// (`ServerPlayer.onUpdateAbilities`). They stay as written until the
    /// player's game mode changes (`GameType.updatePlayerAbilities`), and are
    /// saved with the player. Both speeds are stored as supplied. False for stale, unavailable or suspended players.
    pub fn player_set_abilities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        abilities: mod_api::PlayerAbilities,
    ) -> bool {
        let stored = PlayerAbilities {
            invulnerable: abilities.invulnerable,
            flying: abilities.flying,
            may_fly: abilities.may_fly,
            instabuild: abilities.instabuild,
            may_build: abilities.may_build,
            flying_speed: abilities.fly_speed,
            walking_speed: abilities.walk_speed,
        };
        if self.player_handle_view(lp, player).is_none() {
            return false;
        }
        let mut stored_here = false;
        self.native_as_player_handle(lp, player, |game, lp| {
            if game.server.players.actor_conn().is_none() {
                return;
            }
            lp.common.pl.abilities = stored;
            if let Some(body) = lp.common.pl.player.as_mut() {
                body.invulnerable = stored.invulnerable;
                body.may_fly = stored.may_fly;
                body.flying = stored.flying;
                body.flying_speed = stored.flying_speed;
            }
            stored_here = true;
        }) && stored_here
    }
    /// `Inventory.setSelectedSlot` for a server write: `slot` (0 to 8) becomes the hotbar slot the
    /// player holds and a guest's client is told (`SetHeldSlot`). A new slot ends a main-hand use,
    /// as `handleSetCarriedItem` does, without `player_switch_hotbar_slot_pre`, which is for the
    /// player's own input. False for a slot past 8 or an unavailable player.
    pub fn player_set_selected_slot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        slot: usize,
    ) -> bool {
        if slot >= 9 {
            return false;
        }
        if let Some((key, record)) = self.suspended_record_mut(lp, player) {
            let ends_use = record
                .common
                .using
                .is_some_and(|(held, _)| held != crate::game::shield::OFFHAND_SLOT);
            if ends_use && *record.parts().selected != slot {
                return false;
            }
            *record.parts().selected = slot;
            let conn = self
                .server
                .players
                .identity(key)
                .map(|identity| identity.conn)
                .filter(|_| key != PlayerKey::CONSOLE);
            if let (Some(conn), Some(host)) = (conn, self.server.lan.as_ref()) {
                host.hub.send_to(
                    conn,
                    &C::SetHeldSlot(play::SetHeldSlot { slot: slot as i32 }),
                );
            }
            return true;
        }
        // The guest turn stores the selected slot back but sends nothing. Tell the same
        // connection after the turn, whether the player was parked or already acting.
        let mut conn = None;
        if !self.native_as_resident_player(lp, player, |game, lp| {
            conn = game.server.players.actor_conn();
            if lp.common.pl.selected != slot
                && lp
                    .common
                    .pl
                    .using
                    .is_some_and(|(held, _)| held != crate::game::shield::OFFHAND_SLOT)
            {
                game.stop_active_item_use(lp);
            }
            lp.common.pl.selected = slot;
        }) {
            return false;
        }
        if let (Some(conn), Some(host)) = (conn, self.server.lan.as_ref()) {
            host.hub.send_to(
                conn,
                &C::SetHeldSlot(play::SetHeldSlot { slot: slot as i32 }),
            );
        }
        true
    }
    /// Drop the fake players belonging to a level as it closes.
    pub(in crate::game::server_side) fn remove_level_fake_players(&mut self, dimension: &str) {
        let Some(mut host) = self.server.lan.take() else {
            return;
        };
        let mut i = 0;
        while i < host.hub.guests.len() {
            let g = &host.hub.guests[i];
            if g.is_fake() && g.dimension == dimension {
                let guest = host.hub.guests.remove(i, &mut self.server.players);
                self.cleanup_fake_player(&mut host, &guest);
            } else {
                i += 1;
            }
        }
        self.server.lan = Some(host);
    }
    /// The level changes the level in place's tickets made since the last
    /// call (`ChunkTickets::take_changes`), told to the mods in order as
    /// `chunk_ticket_level_updated`, with no player's state swapped in. The
    /// tickets keep them only while a mod listens (`update_chunk_tickets`).
    pub(in crate::game::server_side) fn run_chunk_ticket_level_updates(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        use sunrise_sim::ticket_levels::UNLOADED;
        let changes = lp.lv.chunk_ticking.tickets.take_changes();
        if changes.is_empty() {
            return;
        }
        let Some(level) = self.level(lp, lp.common.lv.dim().id()) else {
            return;
        };
        let told = |level| match level {
            UNLOADED => mod_api::ChunkTicketLevel::Unloaded,
            level => mod_api::ChunkTicketLevel::Loaded(level),
        };
        for change in changes {
            let chunk = mod_api::ChunkRef::new(level, [change.chunk.0, change.chunk.1]);
            self.native_chunk_ticket_level_updated(lp, chunk, told(change.old), told(change.new));
        }
    }
    /// The chunks players started and stopped watching that the hub
    /// recorded (`lan::chunk_watch`), told to the mods in the hub's order,
    /// with no player's state swapped in, and a sent chunk's passages sent
    /// after it. The player handle is built from the record, so an unwatch
    /// after a disconnect still names them. Nothing while the log is empty.
    pub fn run_chunk_watches(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        use sunrise_sim::lan::chunk_watch::ChunkWatchKind;
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        if host.hub.chunk_watches.is_empty() {
            return;
        }
        let runs = host.hub.chunk_watches.take();
        for run in runs {
            // A level the server no longer holds: nothing to name.
            let Some(level) = self.level(lp, &run.dimension) else {
                continue;
            };
            for watch in run.watches {
                let Some(player) = self
                    .record_of_uuid(lp, watch.uuid)
                    .and_then(|key| self.server_player_ref(lp, key))
                else {
                    continue;
                };
                let chunk = mod_api::ChunkRef::new(level, watch.chunk);
                match watch.kind {
                    ChunkWatchKind::Watch => self.native_chunk_watch(lp, player, chunk),
                    ChunkWatchKind::Sent => {
                        self.native_chunk_sent(lp, player, chunk);
                        self.send_chunk_passages(level, watch.uuid, watch.chunk);
                    }
                    ChunkWatchKind::Unwatch => self.native_chunk_unwatch(lp, player, chunk),
                }
            }
        }
    }
    /// The shared command-node executor, also reached by functions and `execute`.
    pub fn run_native_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        context: Context,
    ) -> super::commands::R<i32> {
        use super::commands::err;
        use mod_api::__private::RetainedFailure;
        // Argument resolution uses node IDs from the parse. Never use them against a
        // replacement tree, even if the new tree has the same command at the same ID.
        let executor = context
            .executor
            .filter(|&key| self.common.ui.dispatcher.0.owns_executor(key))
            .and_then(|key| {
                self.server
                    .native_commands
                    .0
                    .registered
                    .as_ref()?
                    .executors
                    .get(key.slot())
            })
            .filter(|executor| executor.callback.enabled())
            .ok_or_else(|| err("command.unknown.command", &[]))?;
        let callback = executor.callback.clone();
        let call = Arc::clone(&executor.call);
        let command = self.resolve_native_command(lp, context)?;
        let origin = self.native_command_origin(lp, self.common.ui.registries.permission)?;
        // Isolate journaled writes when the caller already has a transaction. An ordinary
        // command is not implicitly transactional, and writes outside the journal stay put.
        let result = if self.has_open_transaction() {
            self.storage_transaction(lp, |game, lp, _| {
                callback.call(|| {
                    call(
                        &mut crate::game::server_side::ServerAt {
                            g: &mut *game,
                            lp: &mut *lp,
                        },
                        &origin,
                        &command,
                    )
                })
            })
        } else {
            callback.call(|| {
                call(
                    &mut crate::game::server_side::ServerAt {
                        g: &mut *self,
                        lp: &mut *lp,
                    },
                    &origin,
                    &command,
                )
            })
        };
        match result {
            Ok(Ok(value)) => Ok(value),
            // Failure text can reach a packet or a saved command block. An
            // invalid component still reports an ordinary failed command.
            Ok(Err(message)) => Err(sunrise_sim::api_text::to_serialized_engine(&message)
                .map_or_else(
                    |_| err("command.failed", &[]),
                    sunrise_command::CommandError::new,
                )),
            Err(RetainedFailure::Disabled) => Err(err("command.unknown.command", &[])),
            Err(RetainedFailure::Panicked) => Err(sunrise_command::CommandError::unexpected()),
        }
    }
    /// The open world's folder (`world/`, beside its `level.dat`): a server
    /// mod keeps its data in a folder of its own there, so the world's
    /// backups carry it. None when no world is open.
    pub(in crate::game) fn world_dir(&self) -> Option<PathBuf> {
        self.server.session.root().ok()?.mod_world_dir().ok()
    }

    pub fn player_perform_action(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        action: PlayerAction,
    ) -> Result<ActionOutcome, ActionRefused> {
        let (gi, conn) = self.fake_action_actor(lp, player, action)?;
        self.beside_listener_journal(lp, |game, lp| {
            game.perform_fake_action(lp, gi, conn, action)
        })
    }

    pub fn player_set_game_mode(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        mode: GameMode,
    ) -> bool {
        if self.player_handle_view(lp, player).is_none() {
            return false;
        }
        let mut changed = false;
        self.native_as_player_handle(lp, player, |game, lp| {
            changed = game.set_game_mode(lp, mode);
        }) && changed
    }

    pub fn player_drop_stack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        stack: ItemStack,
        thrown_by_player: bool,
    ) -> Option<ItemStack> {
        if self.entity_ids_exhausted() {
            return Some(stack);
        }
        if stack.count == 0 {
            return Some(stack);
        }
        let copy = stack.clone();
        let mut dropped = false;
        let ran = self.native_as_player_handle(lp, player, |game, lp| {
            if game.acting_in_level_in_place(lp) {
                dropped = game
                    .drop_stack_from_eyes(lp, stack, thrown_by_player)
                    .is_some();
            }
        });
        (!(ran && dropped)).then_some(copy)
    }

    pub(in crate::game) fn native_player_by_name(&self, name: &str) -> Option<PlayerRef> {
        let player = self
            .server
            .lan
            .as_ref()?
            .hub
            .online_players()
            .find(|player| player.name.eq_ignore_ascii_case(name))?;
        self.mint_player_ref(player.player)
    }

    fn player_connection_record(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&Guest> {
        let guest = self.player_key_row(self.server_player_key(lp, player)?)?;
        (guest.participates_online()
            && (guest.joined() || self.server.players.actor_conn() == Some(guest.conn)))
        .then_some(guest)
    }

    /// The online guest of `player` with its body, read through the turn when it acts.
    pub(in crate::game) fn online_player_read<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<GuestRead<'a>> {
        let conn = self.online_player_record(lp, player)?.conn;
        self.command_guest_read(lp, conn)
    }

    pub(in crate::game) fn online_player_record(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&Guest> {
        self.player_connection_record(lp, player)
            .filter(|guest| guest.joined())
    }

    pub(in crate::game) fn player_address(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&str> {
        if let Some(guest) = self.player_connection_record(lp, player) {
            return Some(guest.ip_address());
        }
        (self.native_acting_player(lp) == Some(player)).then_some("")
    }

    pub(in crate::game) fn player_virtual_host(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&VirtualHost> {
        if !self.common.is_logical_server() {
            return None;
        }
        self.online_player_record(lp, player)?.sender.virtual_host()
    }

    pub(in crate::game) fn player_announced_channels(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<Arc<[String]>> {
        static EMPTY: LazyLock<Arc<[String]>> = LazyLock::new(Arc::default);
        if let Some(guest) = self.player_connection_record(lp, player) {
            return Some(guest.sender.announced.list());
        }
        (self.native_acting_player(lp) == Some(player)).then(|| Arc::clone(&EMPTY))
    }

    pub(in crate::game) fn player_connection_type(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<mod_api::ConnectionType> {
        self.player_connection_record(lp, player)?
            .sender
            .payload_transport()
            .connection_type()
    }

    pub(in crate::game) fn message_player_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<u128> {
        (self.native_acting_player(lp) == Some(player)
            || self.online_player_record(lp, player).is_some())
        .then_some(player.uuid())
    }

    pub(in crate::game) fn player_tell(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        line: Text,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(lp, player) else {
            return false;
        };
        self.native_send(lp, uuid, system_chat(&line))
    }

    pub(in crate::game) fn player_action_bar(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        line: Text,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(lp, player) else {
            return false;
        };
        let packet = C::SystemChat(play::SystemChat {
            content: component_nbt(&line.component()),
            overlay: true,
        });
        self.native_send(lp, uuid, packet)
    }

    pub(in crate::game) fn native_send(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        uuid: u128,
        packet: C,
    ) -> bool {
        if self.server.players.actor_uuid() == Some(uuid) && !self.server.players.actor_fake() {
            lp.pl.out.packets.push(packet);
            return true;
        }
        let Some(host) = &self.server.lan else {
            return false;
        };
        let Some(g) = host.hub.online_players().find(|g| g.uuid == uuid) else {
            return false;
        };
        host.hub.send_to(g.conn, &packet);
        true
    }

    pub(in crate::game) fn player_set_sidebar(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        sidebar: Option<Sidebar>,
    ) -> Result<bool, TextFormError> {
        let Some(conn) = self
            .online_player_record(lp, player)
            .map(|guest| guest.conn)
        else {
            return Ok(false);
        };
        let contents = sidebar
            .map(|sidebar| {
                let items = self.common.res.item_defaults().entries();
                SidebarContents::prepare(sidebar, &|item| items.contains_key(item)).map(Box::new)
            })
            .transpose()?;
        self.after_commit(
            lp,
            sunrise_gameplay_common::game::transactions::After::PersonalSidebar(conn, contents),
        );
        Ok(true)
    }

    pub(in crate::game) fn player_tab_list(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        header: &Text,
        footer: &Text,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(lp, player) else {
            return false;
        };
        let packet = C::TabList(play::TabList {
            header: component_nbt(&header.component()),
            footer: component_nbt(&footer.component()),
        });
        self.native_send(lp, uuid, packet)
    }

    pub(in crate::game) fn player_set_sleep_ignored(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        ignored: bool,
    ) -> bool {
        let Some(uuid) = self.sleep_list_uuid(lp, player) else {
            return false;
        };
        let Some(host) = &mut self.server.lan else {
            return false;
        };
        if ignored {
            host.sleep_ignored.insert(uuid);
        } else {
            host.sleep_ignored.remove(&uuid);
        }
        true
    }

    pub(in crate::game) fn sleep_list_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<u128> {
        let uuid = self.message_player_uuid(lp, player)?;
        self.server
            .lan
            .as_ref()?
            .hub
            .online_players()
            .any(|g| g.uuid == uuid)
            .then_some(uuid)
    }

    pub(in crate::game) fn player_sleep_ignored(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<bool> {
        let uuid = self.sleep_list_uuid(lp, player)?;
        Some(self.server.lan.as_ref()?.sleep_ignored.contains(&uuid))
    }

    pub(in crate::game) fn player_sleep_timer(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<i32> {
        let key = self.player_handle_key(lp, player)?;
        Some(self.view_player(lp, key).ok()?.mode().sleep_timer)
    }

    pub(in crate::game) fn player_set_sleep_timer(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        ticks: i32,
    ) -> bool {
        if !self.common.is_logical_server() {
            return false;
        }
        let Some(key) = self.player_handle_key(lp, player) else {
            return false;
        };
        if self.player_in_turn(key) {
            lp.common.pl.sleep_timer = ticks;
            return true;
        }
        self.server
            .players
            .get_mut(key)
            .map(|record| record.common.sleep_timer = ticks)
            .is_some()
    }

    pub(in crate::game) fn player_text_filtering(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<bool> {
        if let Some(guest) = self.online_player_record(lp, player) {
            return Some(guest.info.text_filtering);
        }
        (self.native_acting_player(lp) == Some(player)).then_some(false)
    }

    pub(in crate::game) fn player_language(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&str> {
        if let Some(guest) = self.online_player_record(lp, player) {
            return Some(guest.info.language.as_str());
        }
        (self.native_acting_player(lp) == Some(player)).then_some("en_us")
    }

    pub fn player_set_respawn_config(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        config: Option<PlayerRespawnConfig>,
    ) -> bool {
        let stored = match config {
            Some(config) => {
                let dimension = config.position.dimension().to_string();
                let Some(dim) = Dim::try_from_id(&dimension).filter(|_| config.yaw.is_finite())
                else {
                    return false;
                };
                let at = config.position.pos();
                Some(RespawnConfig::wrapped(
                    dim,
                    [at.x, at.y, at.z],
                    config.yaw,
                    config.forced,
                ))
            }
            None => None,
        };
        let Some(view) = self.player_handle_view(lp, player) else {
            return false;
        };
        if self.player_in_turn(view.key()) {
            let mut set = false;
            return self.native_as_acting(lp, |game, lp| set = game.set_respawn_point(lp, stored))
                && set;
        }
        let dead = view.body().death.dead;
        let Some(guest) = self.player_key_row(view.key()) else {
            return false;
        };
        let conn = guest.conn;
        if dead
            && !self
                .cloning_guest(guest.uuid)
                .is_some_and(|original| original.conn == conn)
        {
            return false;
        }
        self.as_player(lp, conn, |game, lp| game.set_respawn_point(lp, stored)) == Some(true)
    }

    pub(in crate::game) fn player_latency(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<i32, mod_api::PlayerWorldRefusal> {
        use mod_api::PlayerWorldRefusal as Refusal;
        if !self.common.is_logical_server() {
            return Err(Refusal::Client);
        }
        if let Some(guest) = self.online_player_record(lp, player) {
            return Ok(guest.latency.load(Ordering::Relaxed));
        }
        (self.native_acting_player(lp) == Some(player)
            || self.player_handle_view(lp, player).is_some())
        .then_some(0)
        .ok_or(Refusal::Stale)
    }

    pub(in crate::game) fn player_send_ping(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        id: i32,
    ) -> Result<(), mod_api::PlayerPingRefusal> {
        use mod_api::PlayerPingRefusal as Refusal;
        let Some(guest) = self.online_player_record(lp, player) else {
            return Err(
                if self.native_acting_player(lp) == Some(player)
                    || self.player_handle_view(lp, player).is_some()
                {
                    Refusal::NoConnection
                } else {
                    Refusal::Stale
                },
            );
        };
        if !guest.play_connection_open() {
            return Err(Refusal::NoConnection);
        }
        guest
            .sender
            .try_send_play_ping(id)
            .then_some(())
            .ok_or(Refusal::SendFailed)
    }

    pub(in crate::game) fn player_hidden(
        &self,
        player: PlayerRef,
    ) -> Result<Option<u8>, mod_api::PlayerWorldRefusal> {
        use mod_api::PlayerWorldRefusal as Refusal;
        if !self.common.is_logical_server() {
            return Err(Refusal::Client);
        }
        let hub = &self.server.lan.as_ref().ok_or(Refusal::Stale)?.hub;
        if self.common.native_lifecycle.epoch() != Some(player.epoch()) {
            return Err(Refusal::Stale);
        }
        Ok(hub.hidden.get(&player.uuid()).copied())
    }

    pub(in crate::game) fn player_nickname(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<Option<&str>, mod_api::PlayerWorldRefusal> {
        use mod_api::PlayerWorldRefusal as Refusal;
        if !self.common.is_logical_server() {
            return Err(Refusal::Client);
        }
        let uuid = self.message_player_uuid(lp, player).ok_or(Refusal::Stale)?;
        let hub = &self.server.lan.as_ref().ok_or(Refusal::Stale)?.hub;
        if !hub.online_players().any(|g| g.uuid == uuid) {
            return Err(Refusal::Stale);
        }
        Ok(hub.nicknames.get(&uuid).map(String::as_str))
    }

    pub fn player_hide(&mut self, player: PlayerRef, level: Option<u8>) -> bool {
        if self.common.native_lifecycle.epoch() != Some(player.epoch()) {
            return false;
        }
        let uuid = player.uuid();
        let Some(host) = &mut self.server.lan else {
            return false;
        };
        match level {
            Some(level) => host.hub.hidden.insert(uuid, level),
            None => host.hub.hidden.remove(&uuid),
        };
        true
    }

    pub(in crate::game) fn player_set_nickname(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        nickname: Option<&str>,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(lp, player) else {
            return false;
        };
        let Some(host) = &mut self.server.lan else {
            return false;
        };
        if !host.hub.online_players().any(|g| g.uuid == uuid) {
            return false;
        }
        host.hub.set_nickname(uuid, nickname.map(str::to_owned));
        true
    }

    pub fn native_broadcast(&self, lp: &crate::game::server_side::ServerTurn, mut line: Text) {
        let mut cancel = false;
        self.native_broadcast_message(lp, &mut line, &mut cancel);
        if cancel {
            return;
        }
        let plain = line.plain();
        if self.common.is_dedicated_server() {
            super::dedicated::log("INFO", &plain);
        } else {
            log::info!("{plain}");
        }
        let Some(host) = &self.server.lan else {
            return;
        };
        let packet = system_chat(&line);
        for g in host.hub.guests.iter().filter(|g| g.placed) {
            host.hub.send_to(g.conn, &packet);
        }
    }

    pub fn native_server_event(&self, name: &str, uuid: u128, message: &str) -> bool {
        // java-string: mod announce emptiness check, not vanilla text
        if !self.common.is_dedicated_server() || message.trim().is_empty() {
            return false;
        }
        super::dedicated::events::record("announce", name, uuid, json!({ "message": message }));
        true
    }

    /// Resolves `entity` to a live experience orb in the active or any parked server level.
    pub(in crate::game) fn native_orb_ref<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Result<&'a sunrise_sim::entities::ExperienceOrb, LevelReadError> {
        if !self.common.is_logical_server() {
            return Err(LevelReadError::Unavailable);
        }
        let id = entity.id().get();
        if self.common.native_lifecycle.epoch() != Some(entity.epoch())
            || self.server.held_out.contains(&id)
        {
            return Err(LevelReadError::Stale);
        }
        let target = super::commands::Target::Orb(id);
        let lv = &lp.common.lv;
        if let Some(key) = orb_key(&lv.store, &lv.bodies, entity) {
            return match lv.bodies.orbs.get(key) {
                Some(orb) if self.resident_source_target_visible(lp, lv.dim().key(), target) => {
                    Ok(orb)
                }
                _ => Err(LevelReadError::Stale),
            };
        }
        for (dim, parked) in self.server.levels.0.iter_home() {
            let common = &parked.common;
            if let Some(key) = orb_key(&common.store, &common.bodies, entity) {
                return match common.bodies.orbs.get(key) {
                    Some(orb) if self.resident_source_target_visible(lp, dim.key(), target) => {
                        Ok(orb)
                    }
                    _ => Err(LevelReadError::Stale),
                };
            }
        }
        Err(LevelReadError::Stale)
    }

    /// Resolves `entity` to a mutable live experience orb in the active or any parked server level.
    pub(in crate::game) fn native_orb_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Result<&'a mut sunrise_sim::entities::ExperienceOrb, ExperienceOrbWriteError> {
        if !self.common.is_logical_server() {
            return Err(ExperienceOrbWriteError::Unavailable);
        }
        let id = entity.id().get();
        if self.common.native_lifecycle.epoch() != Some(entity.epoch())
            || self.server.held_out.contains(&id)
        {
            return Err(ExperienceOrbWriteError::Stale);
        }
        let target = super::commands::Target::Orb(id);
        if let Some(key) = orb_key(&lp.common.lv.store, &lp.common.lv.bodies, entity) {
            if !self.resident_source_target_visible(lp, lp.common.lv.dim().key(), target) {
                return Err(ExperienceOrbWriteError::Stale);
            }
            return lp
                .common
                .lv
                .bodies
                .orbs
                .get_mut(key)
                .ok_or(ExperienceOrbWriteError::Stale);
        }
        let Some((dim, key)) = self.server.levels.0.iter_home().find_map(|(dim, parked)| {
            orb_key(&parked.common.store, &parked.common.bodies, entity).map(|key| (dim, key))
        }) else {
            return Err(ExperienceOrbWriteError::Stale);
        };
        if !self.resident_source_target_visible(lp, dim.key(), target) {
            return Err(ExperienceOrbWriteError::Stale);
        }
        self.server
            .levels
            .0
            .home_mut(dim)
            .and_then(|parked| parked.common.bodies.orbs.get_mut(key))
            .ok_or(ExperienceOrbWriteError::Stale)
    }

    /// Narrows `entity` to an [`ExperienceOrbRef`] across active and parked server levels.
    pub fn experience_orb(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Result<Option<ExperienceOrbRef>, LevelReadError> {
        match self.native_orb_ref(lp, entity) {
            Ok(_) => Ok(Some(ExperienceOrbRef::new(entity))),
            Err(LevelReadError::Stale) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Visits experience orbs in `level` (active or parked) whose bounding box meets `min`..`max`
    /// in level order without allocating a list.
    pub(in crate::game) fn level_visit_experience_orbs(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        min: [f64; 3],
        max: [f64; 3],
        visit: &mut dyn FnMut(ExperienceOrbRef) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>, LevelReadError> {
        self.native_level_world_result(lp, level)?;
        let (min, max) = ordered_box(min, max).ok_or(LevelReadError::Unavailable)?;
        let epoch = level.epoch();
        let dimension = level.dimension();
        let (store, bodies) = if dimension == lp.common.lv.dim().key() {
            (&lp.common.lv.store, &lp.common.lv.bodies)
        } else {
            let common = &self
                .server
                .levels
                .0
                .home_of(level.dimension_id())
                .ok_or(LevelReadError::Stale)?
                .common;
            (&common.store, &common.bodies)
        };
        for (key, o) in bodies.orbs.iter() {
            let Some(base) = store.base(key).filter(|base| !base.is_removed()) else {
                continue;
            };
            let at = base.position();
            if o.count == 0
                || self.server.held_out.contains(&base.id.get())
                || !self.resident_source_target_visible(
                    lp,
                    dimension,
                    super::commands::Target::Orb(base.id.get()),
                )
                || !orb_meets([at.x, at.y, at.z], min, max)
            {
                continue;
            }
            let orb = EntityRef::new(epoch, base.id, Incarnation::ENTITY);
            if visit(ExperienceOrbRef::new(orb)).is_break() {
                return Ok(core::ops::ControlFlow::Break(()));
            }
        }
        Ok(core::ops::ControlFlow::Continue(()))
    }

    /// Reads `ExperienceOrb.getValue()` (`DATA_VALUE`, full `i32`).
    pub(in crate::game) fn experience_orb_value(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        orb: ExperienceOrbRef,
    ) -> Result<i32, LevelReadError> {
        self.native_orb_ref(lp, orb.entity()).map(|o| o.value)
    }

    /// Reads `ExperienceOrb.count`.
    pub(in crate::game) fn experience_orb_count(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        orb: ExperienceOrbRef,
    ) -> Result<u32, LevelReadError> {
        self.native_orb_ref(lp, orb.entity()).map(|o| o.count)
    }

    /// Reads `ExperienceOrb.age` (full signed `i32`).
    pub(in crate::game) fn experience_orb_age(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        orb: ExperienceOrbRef,
    ) -> Result<i32, LevelReadError> {
        self.native_orb_ref(lp, orb.entity()).map(|o| o.age)
    }

    /// Writes `ExperienceOrb.DATA_VALUE` (full `i32`; save truncates to `(short)`).
    pub(in crate::game) fn experience_orb_set_value(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        orb: ExperienceOrbRef,
        value: i32,
    ) -> Result<(), ExperienceOrbWriteError> {
        self.native_orb_mut(lp, orb.entity())?.value = value;
        Ok(())
    }

    /// Writes `ExperienceOrb.count`, rejecting `0` and values above `i32::MAX` (`ExtraCodecs.POSITIVE_INT`).
    pub(in crate::game) fn experience_orb_set_count(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        orb: ExperienceOrbRef,
        count: u32,
    ) -> Result<(), ExperienceOrbWriteError> {
        let orb = self.native_orb_mut(lp, orb.entity())?;
        if count == 0 || count > sunrise_sim::orb_limits::MAX_COUNT {
            return Err(ExperienceOrbWriteError::InvalidCount);
        }
        orb.count = count;
        Ok(())
    }

    /// Writes `ExperienceOrb.age` (full signed `i32`; save truncates to `(short)`).
    pub(in crate::game) fn experience_orb_set_age(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        orb: ExperienceOrbRef,
        age: i32,
    ) -> Result<(), ExperienceOrbWriteError> {
        self.native_orb_mut(lp, orb.entity())?.age = age;
        Ok(())
    }

    /// The items of a guest's record: in the turn when it acts, else in its slot.
    pub(in crate::game) fn guest_player_view<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        guest: &Guest,
    ) -> PlayerPartsRef<'a> {
        if self.server.players.actor() == Some(guest.player) {
            crate::game::server_side::players::turn_view(&lp.common.pl, &lp.pl)
        } else {
            self.server
                .players
                .get(guest.player)
                .expect("a guest that is not acting has its record in its slot")
                .view()
        }
    }

    /// A guest that is not acting, read with the items of its record.
    pub(in crate::game) fn parked_guest_read<'a>(&'a self, guest: &'a Guest) -> GuestRead<'a> {
        GuestRead::of(guest, &self.server.players)
            .expect("a guest that is not acting has its record in its slot")
    }

    pub(in crate::game) fn native_player_holder(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: u128,
    ) -> Option<&Guest> {
        self.cloning_guest(uuid).or_else(|| {
            self.server
                .lan
                .as_ref()?
                .hub
                .holder_guest(uuid, lp.common.lv.dim().id())
        })
    }

    pub fn native_live_acting_body<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> Option<&'a PlayerMotion> {
        let body = lp.common.pl.player.as_ref()?;
        if body.health.health() <= 0.0 {
            return None;
        }
        Some(body)
    }

    pub(in crate::game) fn native_as_acting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) -> bool {
        if self.native_live_acting_body(lp).is_none() {
            return false;
        }
        f(self, lp);
        true
    }

    pub fn resend_commands_filtered(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let mut players = crate::game::server_side::players::ServerPlayers::new(
            &mut self.server.players,
            &mut lp.common.pl,
            &mut lp.pl,
        );
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        host.hub.refresh_permissions(&mut players);
        self.send_placed_command_trees(lp, true);
    }

    /// `Commands.sendCommands` sends only display data; `PlayerList.sendPlayerPermissionLevel`
    /// also sends the permission event before that data.
    pub(in crate::game) fn send_placed_command_trees(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        send_permission: bool,
    ) {
        let Some(count) = self.server.lan.as_ref().map(|host| host.hub.guests.len()) else {
            return;
        };
        for i in 0..count {
            let Some(host) = self.server.lan.as_ref() else {
                return;
            };
            let guest = &host.hub.guests[i];
            if guest.placed && guest.participates_online() {
                let conn = guest.conn;
                if send_permission {
                    let players = crate::game::server_side::players::ServerPlayersRef::new(
                        &self.server.players,
                        &lp.common.pl,
                        &lp.pl,
                    );
                    host.hub.send_permission_level(i, &players);
                }
                self.send_player_command_tree(lp, conn);
            }
        }
    }

    pub(in crate::game) fn native_command_player_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: super::commands::Target,
    ) -> Option<PlayerRef> {
        use super::commands::Target;
        match target {
            Target::Player => self.native_acting_player(lp),
            Target::Guest(conn) if self.server.players.actor_conn() == Some(conn) => {
                self.native_acting_player(lp)
            }
            // The selected guest's own identity, a fake player's too (`execute on origin` of
            // its projectile). `player_handle_key` keeps the checks: a real guest must be
            // online, not displaced (or the one being cloned) and still that entity; a fake
            // must be placed and not displaced.
            Target::Guest(conn) => {
                let guest = self.command_guest(conn)?;
                let player = self.server_player_ref(lp, guest.player)?;
                self.player_handle_view(lp, player).map(|_| player)
            }
            _ => None,
        }
    }

    pub(in crate::game) fn native_command_entity_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: super::commands::Target,
    ) -> Option<mod_api::EntityRef> {
        if let Some(player) = self.native_command_player_target(lp, target) {
            return self
                .server_player_body(lp, player)
                .map(|body| body.entity());
        }
        let id = sunrise_gameplay_common::game::commands_common::target_id(target)?;
        self.in_target_level(lp, target, |game, lp| game.entity(lp, id))
            .flatten()
    }

    /// Resolve argument kinds shared by server and client native commands.
    fn resolve_client_safe_argument(
        &self,
        ty: Option<&ArgType>,
        value: Arg,
        coords_position: impl FnOnce(&sunrise_command::args::Coordinates) -> [f64; 3],
        rotation: [f32; 2],
    ) -> Result<mod_api::CommandArgumentValue, sunrise_command::CommandError> {
        use super::commands::err;
        use mod_api::CommandArgumentValue as Value;
        Ok(match value {
            Arg::Str(text) if matches!(ty, Some(ArgType::Nbt)) => nbt_value(&text)?,
            Arg::Str(value) => Value::String(value),
            Arg::Int(value) => Value::Integer(value),
            Arg::Long(value) => Value::Long(value),
            Arg::Double(value) => Value::Number(value),
            Arg::Bool(value) => Value::Boolean(value),
            Arg::Coords(coordinates) => {
                positional_value(ty, &coordinates, coords_position(&coordinates), rotation)
            }
            Arg::Item(input) => Value::Item(
                self.command_item_stack(&input, 1)?
                    .try_into_api()
                    .expect("command item validation resolves registered items"),
            ),
            // `ResourceOrTagKeyArgument.Result`: `#` names a tag, else a resource.
            Arg::Resource(id) if matches!(ty, Some(ArgType::ResOrTagKey(_))) => {
                let (tag, name) = id
                    .strip_prefix('#')
                    .map_or((false, &*id), |name| (true, name));
                Value::ResourceOrTag {
                    tag,
                    id: mod_api::Identifier::parse(name).map_err(|_| err("command.failed", &[]))?,
                }
            }
            Arg::Resource(id) => {
                Value::Id(mod_api::Identifier::parse(&id).map_err(|_| err("command.failed", &[]))?)
            }
            Arg::Custom { kind, value } => custom_value(&kind, value),
            _ => unreachable!("the native tree contains only registered native argument kinds"),
        })
    }

    pub(in crate::game) fn resolve_native_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        context: Context,
    ) -> Result<mod_api::CommandInvocation, sunrise_command::CommandError> {
        use super::commands::err;
        use mod_api::{CommandArgument, CommandArgumentValue as Value};
        let mut arguments = Vec::with_capacity(context.args.len());
        for argument in context.args {
            let ty = parsed_type(&self.common.ui.dispatcher.0, &context.nodes, argument.range);
            let value = match argument.value {
                value if matches!(ty, Some(ArgType::GameProfile)) => {
                    Value::GameProfiles(self.mod_game_profiles(lp, &value)?)
                }
                Arg::Entity(selector) => {
                    let (single, players) = context
                        .nodes
                        .iter()
                        .find_map(|(node, range)| {
                            if *range != argument.range {
                                return None;
                            }
                            match &self.common.ui.dispatcher.0.nodes[*node].kind {
                                sunrise_command::NodeKind::Argument {
                                    ty: ArgType::Entity { single, players },
                                    ..
                                } => Some((*single, *players)),
                                _ => None,
                            }
                        })
                        .expect("parsed entity argument has its dispatcher node");
                    let targets = self.resolve_entity_argument(lp, &selector, players)?;
                    if single && targets.len() > 1 {
                        return Err(err(
                            if players {
                                "argument.player.toomany"
                            } else {
                                "argument.entity.toomany"
                            },
                            &[],
                        ));
                    }
                    if players {
                        if single {
                            Value::Player(
                                self.native_command_player_target(lp, targets[0])
                                    .ok_or_else(|| err("argument.entity.notfound.player", &[]))?,
                            )
                        } else {
                            let selected = targets
                                .into_iter()
                                .map(|target| {
                                    self.native_command_player_target(lp, target)
                                        .ok_or_else(|| err("argument.entity.notfound.player", &[]))
                                })
                                .collect::<Result<Vec<_>, _>>()?;
                            Value::Players(selected)
                        }
                    } else if single {
                        Value::Entity(
                            self.native_command_entity_target(lp, targets[0])
                                .ok_or_else(|| err("argument.entity.notfound.entity", &[]))?,
                        )
                    } else {
                        let selected: Vec<_> = targets
                            .into_iter()
                            .filter_map(|target| self.native_command_entity_target(lp, target))
                            .collect();
                        if selected.is_empty() {
                            return Err(err("argument.entity.notfound.entity", &[]));
                        }
                        Value::Entities(selected)
                    }
                }
                Arg::Resource(id) if matches!(ty, Some(ArgType::Dimension)) => {
                    dimension_value(&id, |dimension| self.level(lp, dimension))?
                }
                other => self.resolve_client_safe_argument(
                    ty,
                    other,
                    |coordinates| self.resolve_coords(lp, coordinates),
                    self.source_rotation(lp),
                )?,
            };
            arguments.push(CommandArgument::new(argument.name, value));
        }
        Ok(self.native_invocation(lp, context.literals, arguments))
    }

    pub(in crate::game) fn server_crafting_remainder_hook(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        remainder: &mut Option<ItemStack>,
    ) {
        sunrise_gameplay_common::game::api_values::with_stack_view(Some(stack), |view| {
            if let Some(view) = view {
                self.native_crafting_remainder(lp, view, remainder);
            }
        });
    }

    pub(in crate::game) fn server_world_table_items(
        &self,
    ) -> Option<&Arc<sunrise_items::items::Items>> {
        self.server
            .world_tables
            .0
            .as_ref()
            .map(|tables| &tables.items)
    }

    pub(in crate::game) fn server_lid_openers<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> Option<&'a HashMap<(i32, i32, i32), i32>> {
        Some(&lp.lv.lid_openers)
    }

    pub(in crate::game) fn server_signal_capability_site(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: mod_api::BlockSide,
    ) -> Option<mod_api::BlockCapabilitySite> {
        let parts = self.handle_parts(lp, at.level).ok()?;
        let [x, y, z] = at.pos;
        let containers = sunrise_gameplay_common::game::machine_containers::Containers {
            world: &parts.common.world,
            behaviours: self.common.res.behaviours(),
            items: self.items(),
            registry: self.common.pack.assets.registry,
            brewing: Some(&self.stations().brewing),
            store: sunrise_gameplay_common::game::LevelEntities::Server(&parts.common.store),
            bodies: &parts.common.bodies,
        };
        containers.capability_site(at, parts.common.world.block(x, y, z), false)
    }

    pub(in crate::game) fn signal_level_view<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<(&'a EntityStore<ServerOccupant>, &'a LevelBodies)> {
        let live = self.live_level(lp, level).ok()?;
        if live.key() == sunrise_gameplay_common::game::transactions::LevelKey::of(&lp.common.lv) {
            Some((&lp.common.lv.store, &lp.common.lv.bodies))
        } else {
            self.server
                .levels
                .0
                .home(live.key().dim)
                .map(|l| (&l.common.store, &l.common.bodies))
        }
    }

    pub(in crate::game) fn server_signal_container_size(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        world: &World,
        at: mod_api::BlockSide,
    ) -> Option<usize> {
        let (store, bodies) = self.signal_level_view(lp, at.level)?;
        self.level_container_size(world, store, bodies, at)
    }

    pub(in crate::game) fn server_signal_lend_container_stack(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        world: &World,
        at: mod_api::BlockSide,
        slot: usize,
        read: &mut dyn for<'a> FnMut(mod_api::ItemStackView<'a>),
    ) {
        if let Some((store, bodies)) = self.signal_level_view(lp, at.level) {
            self.level_lend_container_stack(world, store, bodies, at, slot, read);
        }
    }

    pub(in crate::game) fn server_level_block_face_sturdy(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        face: mod_api::BlockFace,
        support: mod_api::SupportType,
    ) -> Option<bool> {
        self.level_block_face_sturdy(lp, level, pos, face, support)
    }

    pub(in crate::game) fn server_signal_block_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<mod_api::BlockEntityRef> {
        self.block_entity(lp, level, pos)
    }

    pub(in crate::game) fn server_signal_block_entity_data(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: mod_api::BlockEntityRef,
    ) -> Option<mod_api::Compound> {
        self.block_entity_data(lp, entity)
    }

    pub(in crate::game) fn server_level_is_raining_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        self.level_is_raining_at(lp, level, pos)
    }
}

/// What a player query asks `resolve_who` to find.
enum Who {
    Cloning(u128),
    Lookup { uuid: u128, owner: bool },
    Handle(PlayerKey),
    Placed(PlayerKey),
}

/// Where a queried player lives right now.
enum Resolved<'a> {
    Acting(PlayerKey),
    Guest(&'a Guest, Option<usize>),
    Owner,
}

impl Resolved<'_> {
    fn key(&self) -> PlayerKey {
        match self {
            Self::Acting(key) => *key,
            Self::Guest(guest, _) => guest.player,
            Self::Owner => PlayerKey::CONSOLE,
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// The one resolver behind the player queries: epoch, identity index, placed, clone phase and stack gates.
    fn resolve_who(&self, who: Who) -> Option<Resolved<'_>> {
        let players = &self.server.players;
        match who {
            Who::Cloning(uuid) => {
                let pending = self
                    .common
                    .player_state
                    .cloning_players
                    .iter()
                    .rev()
                    .find(|player| player.uuid == uuid)
                    .filter(|player| player.entity.is_some())?;
                let guest = self
                    .command_guest(pending.conn)
                    .filter(|_| players.actor_conn() != Some(pending.conn))?;
                Some(Resolved::Guest(guest, None))
            }
            Who::Lookup { uuid, owner } => {
                if players.actor_uuid() == Some(uuid) && !players.actor_fake() {
                    return Some(Resolved::Acting(
                        players.actor().unwrap_or(PlayerKey::CONSOLE),
                    ));
                }
                let guest = match self.resolve_who(Who::Cloning(uuid)) {
                    Some(Resolved::Guest(guest, _)) => Some(guest),
                    _ => self.server.lan.as_ref().and_then(|host| {
                        host.hub.guests.simulation_iter().find(|guest| {
                            host.hub.online(guest)
                                && guest.uuid == uuid
                                && players.actor_conn() != Some(guest.conn)
                        })
                    }),
                };
                if let Some(guest) = guest {
                    return Some(Resolved::Guest(guest, None));
                }
                if players.actor_uuid().is_none() && owner && self.console_is_owner(uuid) {
                    return Some(Resolved::Owner);
                }
                None
            }
            Who::Handle(key) => {
                if key == PlayerKey::CONSOLE {
                    let uuid = players.header(key)?.identity.uuid;
                    return self.console_is_owner(uuid).then_some(Resolved::Owner);
                }
                if players.actor() == Some(key) {
                    return Some(Resolved::Acting(key));
                }
                let guest = self.player_key_row(key)?;
                if players.actor_conn() == Some(guest.conn) {
                    return None;
                }
                let online = self
                    .server
                    .lan
                    .as_ref()
                    .is_some_and(|host| host.hub.online(guest));
                let cloning = matches!(
                    self.resolve_who(Who::Cloning(guest.uuid)),
                    Some(Resolved::Guest(clone, _)) if clone.conn == guest.conn
                );
                let placed_fake = guest.placed && guest.is_fake();
                (online || cloning || placed_fake).then_some(Resolved::Guest(guest, None))
            }
            Who::Placed(key) => {
                let guest = self.player_key_row(key)?;
                let index = self
                    .server
                    .lan
                    .as_ref()?
                    .hub
                    .guests
                    .connection_index(guest.conn)?;
                guest.placed.then_some(Resolved::Guest(guest, Some(index)))
            }
        }
    }

    pub(in crate::game) fn cloning_guest(&self, uuid: u128) -> Option<&Guest> {
        let Some(Resolved::Guest(guest, _)) = self.resolve_who(Who::Cloning(uuid)) else {
            return None;
        };
        Some(guest)
    }

    /// A read view over the record `player` names, wherever it lives; none for a stale handle.
    pub(in crate::game) fn player_handle_view<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<PlayerView<'a>> {
        let key = self.player_handle_key(lp, player)?;
        self.view_player(lp, key).ok()
    }

    /// Whether `key`'s boxes are the turn's: the acting player's, or the console's while it acts.
    pub(in crate::game) fn player_in_turn(&self, key: PlayerKey) -> bool {
        self.server.players.home(key) == Home::Turn
    }

    /// The connection row of `key`'s record; none for the console.
    pub(in crate::game) fn player_key_row(&self, key: PlayerKey) -> Option<&Guest> {
        let conn = (key != PlayerKey::CONSOLE)
            .then(|| self.server.players.identity(key))??
            .conn;
        self.server
            .lan
            .as_ref()?
            .hub
            .guest(conn)
            .filter(|row| row.player == key)
    }

    /// The record `player` names in any home: acting, parked, suspended, or the console at rest or bodyless.
    pub(in crate::game) fn player_handle_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<PlayerKey> {
        let key = self.server_player_key(lp, player)?;
        Some(self.resolve_who(Who::Handle(key))?.key())
    }

    /// Whether `uuid` is the open world's single-player owner, whose record is the console's.
    fn console_is_owner(&self, uuid: u128) -> bool {
        self.server.serving.is_some()
            && self
                .common
                .level
                .player_uuid
                .map(sunrise_sim::lan::playerdata::ints_uuid)
                == Some(uuid)
    }

    /// Whether `player` is suspended beneath an open action, so an action on it is `Nested`.
    pub(in crate::game) fn player_suspended(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> bool {
        self.player_handle_key(lp, player)
            .is_some_and(|key| self.server.players.is_suspended(key))
    }

    /// `player`'s key and record when it is suspended, for a write with no turn; none in every other home.
    pub(in crate::game) fn suspended_record_mut(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<(PlayerKey, &mut PlayerRecord)> {
        let key = self.player_handle_key(lp, player)?;
        if !self.server.players.is_suspended(key) {
            return None;
        }
        Some((key, self.server.players.get_mut(key)?))
    }

    /// The record key of the online player `uuid` names.
    pub(in crate::game) fn player_lookup(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: u128,
    ) -> Option<PlayerKey> {
        let owner = lp.common.pl.player.is_some();
        Some(self.resolve_who(Who::Lookup { uuid, owner })?.key())
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;

/// The incarnation a player body's guard serial names.
fn guard_incarnation(guard: sunrise_sim::lan::player_record::BodyGuard) -> Option<Incarnation> {
    Incarnation::new(guard.get())
}

/// The orb body `entity` names in one level's store: the exact id and incarnation, in the orb column.
fn orb_key(
    store: &EntityStore<ServerOccupant>,
    bodies: &LevelBodies,
    entity: EntityRef,
) -> Option<EntityKey> {
    (entity.incarnation() == Incarnation::ENTITY).then_some(())?;
    let key = store.by_id(entity.id())?.entity_key()?;
    bodies.orbs.contains(key).then_some(key)
}

/// What stays the fake's own while a scoped action runs on its temporary record: its body state, ender chest, presence, death, carry, known movement, experience, score, advancements, data, permission, sleep and respawn fields.
fn swap_kept(a: &mut PlayerRecord, b: &mut PlayerRecord) {
    std::mem::swap(&mut a.common.player, &mut b.common.player);
    std::mem::swap(&mut a.server.permission, &mut b.server.permission);
    std::mem::swap(&mut a.common.sleeping, &mut b.common.sleeping);
    std::mem::swap(&mut a.common.sleep_timer, &mut b.common.sleep_timer);
    std::mem::swap(&mut a.server.woke_from, &mut b.server.woke_from);
    std::mem::swap(&mut a.common.spawn, &mut b.common.spawn);
    std::mem::swap(&mut a.server.respawn, &mut b.server.respawn);
    std::mem::swap(&mut a.common.experience, &mut b.common.experience);
    std::mem::swap(&mut a.common.player_score, &mut b.common.player_score);
    std::mem::swap(&mut a.common.adv_progress, &mut b.common.adv_progress);
    std::mem::swap(&mut a.server.adv_changed, &mut b.server.adv_changed);
    std::mem::swap(&mut a.server.adv_unlocked, &mut b.server.adv_unlocked);
    std::mem::swap(&mut a.server.data, &mut b.server.data);
    std::mem::swap(&mut a.server.ender_items, &mut b.server.ender_items);
    std::mem::swap(&mut a.server.presence, &mut b.server.presence);
    std::mem::swap(&mut a.server.death, &mut b.server.death);
    std::mem::swap(&mut a.server.carry, &mut b.server.carry);
    std::mem::swap(&mut a.server.known_movement, &mut b.server.known_movement);
}

#[cfg(test)]
pub(in crate::game) mod fake_action_tests {
    use super::{ActionOutcome, PlayerAction};
    use crate::game::native_server::fake_action_tests::each_body;
    use crate::game::native_server::fake_action_tests::fake;
    use crate::game::native_server::fake_action_tests::health;
    use crate::game::native_server::fake_action_tests::zombie;
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::native_server::fake_action_tests::AttackWatcher;
    use sunrise_gameplay_common::game::native_server::fake_action_tests::ChargeWatcher;
    use sunrise_items::items::ItemStack;

    /// What a fake has on its record (death, carry, known movement) is the scoped action's own too, and comes back after it.
    #[test]
    fn a_scoped_fake_acts_with_its_own_presence_and_gets_it_back() {
        use crate::game::server_side::PlayerRecord;
        let mut fake = PlayerRecord::for_guest();
        fake.server.death.dead = true;
        fake.server.known_movement = sunrise_core::geometry::Vec3::new(1.0, 2.0, 3.0);
        fake.common.experience.level = 3;
        fake.server.data.xp_seed = 5;
        let mut play = std::mem::take(&mut fake);
        super::swap_kept(&mut play, &mut fake);
        assert_eq!(fake.common.experience.level, 3);
        assert_eq!(fake.server.data.xp_seed, 5);
        assert_eq!(play.common.experience.level, 0);
        assert!(fake.server.death.dead);
        assert_eq!(
            fake.server.known_movement,
            sunrise_core::geometry::Vec3::new(1.0, 2.0, 3.0)
        );
        assert!(!play.server.death.dead);
        super::swap_kept(&mut play, &mut fake);
        assert!(play.server.death.dead);
        assert!(!fake.server.death.dead);
    }

    /// The fake keeps its changed advancements and unlocked recipes; levitation, travel marks and enchant modifiers stay on each record.
    #[test]
    fn swap_kept_moves_server_progress() {
        use crate::game::server_side::PlayerRecord;
        let mut a = PlayerRecord::for_guest();
        let mut b = PlayerRecord::for_guest();
        a.server.adv_changed.insert(1);
        a.server.adv_unlocked.push("a".to_owned());
        a.server.adv_levitation = Some(([1.0; 3], 1));
        a.server.adv_marks.fall = Some([1.0; 3]);
        a.server
            .potion_enchant_modifiers
            .push(("x".into(), "y".into(), 1.0, "add".into()));
        b.server.adv_changed.insert(2);
        b.server.adv_unlocked.push("b".to_owned());
        b.server.adv_levitation = Some(([2.0; 3], 2));
        b.server.adv_marks.fall = Some([2.0; 3]);
        super::swap_kept(&mut a, &mut b);
        assert_eq!(
            a.server.adv_changed.iter().copied().collect::<Vec<_>>(),
            [2]
        );
        assert_eq!(
            b.server.adv_changed.iter().copied().collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(a.server.adv_unlocked, ["b"]);
        assert_eq!(b.server.adv_unlocked, ["a"]);
        assert_eq!(a.server.adv_levitation, Some(([1.0; 3], 1)));
        assert_eq!(b.server.adv_levitation, Some(([2.0; 3], 2)));
        assert_eq!(a.server.adv_marks.fall, Some([1.0; 3]));
        assert_eq!(b.server.adv_marks.fall, Some([2.0; 3]));
        assert_eq!(a.server.potion_enchant_modifiers.len(), 1);
        assert!(b.server.potion_enchant_modifiers.is_empty());
    }

    /// `swap_kept` moves `common.player` with the live slot so scoped actions keep the fake's body state, tags and collision exclusions.
    #[test]
    fn swap_kept_preserves_body_state_tags_and_collision_exclusions() {
        use crate::game::server_side::PlayerRecord;
        use sunrise_core::nbt::JavaString;
        let mut fake = PlayerRecord::for_guest();
        assert!(
            fake.body_parts()
                .body
                .tags_mut()
                .add(JavaString::from("kept_tag"))
        );
        fake.body_parts()
            .body
            .collision_exclusions_mut()
            .set(&[[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]])
            .unwrap();
        let expected_boxes = fake
            .body_view()
            .body
            .collision_exclusions()
            .boxes()
            .to_vec();
        let mut play = std::mem::take(&mut fake);
        super::swap_kept(&mut play, &mut fake);
        assert!(fake.body_view().body.tags().contains("kept_tag"));
        assert_eq!(
            fake.body_view().body.collision_exclusions().boxes(),
            expected_boxes.as_slice()
        );
        assert!(play.body_view().body.tags().is_empty());
        assert!(play.body_view().body.collision_exclusions().is_empty());
        super::swap_kept(&mut play, &mut fake);
        fake = play;
        assert!(fake.body_view().body.tags().contains("kept_tag"));
        assert_eq!(
            fake.body_view().body.collision_exclusions().boxes(),
            expected_boxes.as_slice()
        );
    }

    /// `attack_entity` runs at `Player.attack`'s start, before the blow and the
    /// swing's attack-strength reset (vanilla's `getAttackStrengthScale(0.5)`
    /// is read there too, and `onAttack` resets the ticker after it). The hook
    /// sees the target untouched, the blow uses the charge that was there when
    /// the hook ran, and a veto leaves both the target and the charge alone.
    /// The charge itself is read through the damage it deals: the read a mod
    /// gets in the hook is `PlayerRef::attack_strength_scale` (part of the same
    /// issue, landed separately).
    #[test]
    #[ignore = "daily"]
    fn attack_entity_runs_before_the_blow_resets_the_attack_charge() {
        use crate::game::native_entity_refs::tests::with_game;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };

        let seen = Arc::new(Mutex::new(Vec::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "attack-watcher",
            Box::new(AttackWatcher {
                seen: seen.clone(),
                cancel: cancel.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            // Half a fist's cooldown (delay 5 ticks): the charge is (2 + 0.5) / 5 = 0.5.
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let (player, fake_conn, _) = fake(game, lp, None, 0);
                    // A placed fake participates in actions, not online-player tracking.
                    // The packet attack gate must still reach the hook and damage below.
                    let host = game.server.lan.as_ref().unwrap();
                    let guest = host.hub.guest(fake_conn).unwrap();
                    assert!(guest.is_fake());
                    assert!(guest.placed);
                    assert_eq!(guest.dimension, lp.common.lv.dim().id());
                    assert!(!guest.participates_online());
                    each_body(game, |body| *body.yaw = -90.0);
                    let near = zombie(game, lp, 5000, [2.0, 64.0, 0.5]);
                    let full = health(game, lp, 5000);
                    game.as_player(lp, fake_conn, |_, lp| lp.pl.attack_ticks = 2)
                        .unwrap();
                    assert_eq!(
                        game.player_perform_action(
                            lp,
                            player,
                            PlayerAction::Attack { target: near }
                        ),
                        Ok(ActionOutcome::Consumed)
                    );
                    assert_eq!(
                        *seen.lock().unwrap(),
                        vec![full],
                        "the hook runs before the blow lands"
                    );
                    // The hit then uses the charge that was there for the hook: 0.5 scales a fist's
                    // 1 to 0.4, and a zombie's 2 armour takes `getDamageAfterAbsorb`'s share.
                    let dealt = 0.4f32 * (1.0 - (2.0 - 0.4 / 2.0) / 25.0);
                    assert!(
                        (full - health(game, lp, 5000) - dealt).abs() < 1e-4,
                        "the blow uses the pre-reset charge"
                    );
                    assert_eq!(
                        game.as_player(lp, fake_conn, |_, lp| lp.pl.attack_ticks)
                            .unwrap(),
                        0,
                        "the swing resets the charge after the hit"
                    );
                })
            });
            // A veto at the hook leaves the target unhurt and the charge where it was: neither
            // the hit nor the reset has run yet.
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let (player, fake_conn, _) = fake(game, lp, None, 0);
                    each_body(game, |body| *body.yaw = -90.0);
                    let near = zombie(game, lp, 5001, [2.0, 64.0, 0.5]);
                    let full = health(game, lp, 5001);
                    seen.lock().unwrap().clear();
                    cancel.store(true, Ordering::Relaxed);
                    game.as_player(lp, fake_conn, |_, lp| lp.pl.attack_ticks = 2)
                        .unwrap();
                    assert_eq!(
                        game.player_perform_action(
                            lp,
                            player,
                            PlayerAction::Attack { target: near }
                        ),
                        Ok(ActionOutcome::Passed)
                    );
                    assert_eq!(*seen.lock().unwrap(), vec![full]);
                    assert_eq!(health(game, lp, 5001), full, "a veto stops the blow");
                    assert_eq!(
                        game.as_player(lp, fake_conn, |_, lp| lp.pl.attack_ticks)
                            .unwrap(),
                        2,
                        "and the swing that would reset the charge never starts"
                    );
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn attack_strength_rejects_non_finite_partial_without_restricting_finite_ticks() {
        use crate::game::native_entity_refs::tests::with_game;
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, conn, _) = fake(game, lp, None, 0);
                game.as_player(lp, conn, |_, lp| lp.pl.attack_ticks = 2)
                    .unwrap();
                assert_eq!(
                    game.player_current_item_attack_strength_delay(lp, player),
                    Some(5.0)
                );
                for partial in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                    assert_eq!(game.player_attack_strength_scale(lp, player, partial), None);
                    game.as_player(lp, conn, |g, lp| {
                        assert_eq!(g.attack_strength_scale_at(lp, partial), None);
                        assert_eq!(g.player_attack_strength_scale(lp, player, partial), None);
                    })
                    .unwrap();
                }
                for (partial, expected) in [(-1.0, 0.2), (0.5, 0.5), (2.0, 0.8)] {
                    assert_eq!(
                        game.player_attack_strength_scale(lp, player, partial),
                        Some(expected)
                    );
                    game.as_player(lp, conn, |g, lp| {
                        assert_eq!(g.attack_strength_scale_at(lp, partial), Some(expected));
                        assert_eq!(
                            g.player_attack_strength_scale(lp, player, partial),
                            Some(expected)
                        );
                    })
                    .unwrap();
                }
            })
        });
    }

    /// `PlayerRef::attack_strength_scale` inside `attack_entity` reads the
    /// charge the blow uses: `Player.attack` reads `getAttackStrengthScale`
    /// itself at its start, and the hook runs before that read and before the
    /// swing resets the ticker. After the blow the same read sees 0. A
    /// resting player reads its saved ticker and body too.
    #[test]
    #[ignore = "daily"]
    fn attack_strength_scale_reads_the_charge_at_the_hook_and_not_after_the_swing() {
        use crate::game::native_entity_refs::tests::with_game;
        use std::sync::{Arc, Mutex};

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "charge-watcher",
            Box::new(ChargeWatcher(seen.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let (player, fake_conn, _) = fake(game, lp, None, 0);
                    each_body(game, |body| *body.yaw = -90.0);
                    let near = zombie(game, lp, 5000, [2.0, 64.0, 0.5]);
                    let full = health(game, lp, 5000);
                    // A fist's cooldown is 5 ticks: a full ticker reads 1.0, and half of one
                    // ((2 + 0.5) / 5) reads 0.5.
                    game.as_player(lp, fake_conn, |_, lp| lp.pl.attack_ticks = 5)
                        .unwrap();
                    assert_eq!(
                        player.attack_strength_scale(&game.at_ref(lp), 0.5),
                        Some(1.0),
                        "a full ticker is a fully charged blow"
                    );
                    game.as_player(lp, fake_conn, |_, lp| lp.pl.attack_ticks = 2)
                        .unwrap();
                    assert_eq!(
                        player.attack_strength_scale(&game.at_ref(lp), 0.5),
                        Some(0.5),
                        "a resting fake reads its saved ticker and body"
                    );
                    assert_eq!(
                        game.player_perform_action(
                            lp,
                            player,
                            PlayerAction::Attack { target: near }
                        ),
                        Ok(ActionOutcome::Consumed)
                    );
                    assert_eq!(*seen.lock().unwrap(), vec![Some(0.5)]);
                    // The blow uses the charge the hook read: 0.5 scales a fist's 1 to 0.4, and a
                    // zombie's 2 armour takes `getDamageAfterAbsorb`'s share.
                    let dealt = 0.4f32 * (1.0 - (2.0 - 0.4 / 2.0) / 25.0);
                    assert!((full - health(game, lp, 5000) - dealt).abs() < 1e-4);
                    assert_eq!(
                        player.attack_strength_scale(&game.at_ref(lp), 0.5),
                        Some(0.1),
                        "the swing reset the ticker to 0 after the blow: (0 + 0.5) / 5"
                    );
                })
            });
        });
    }

    /// A scoped attack with `full_attack_charge` deals the sword's full damage, one without it
    /// only the empty charge's share, and the fake's own ticker comes back after each.
    #[test]
    #[ignore = "daily"]
    fn scoped_fake_attack_with_full_charge_deals_the_weapons_full_damage() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use mod_api::PlayerActionSetup;
        if run_fresh_cases(
            "game::server_side::native_server_server::fake_action_tests::scoped_fake_attack_with_full_charge_deals_the_weapons_full_damage",
            "SUNRISE_SCOPED_ATTACK_CASE",
            &["attack"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, conn, _) = fake(game, lp, None, 0);
                game.as_player(lp, conn, |_, lp| lp.pl.attack_ticks = 3)
                    .unwrap();
                let charged = zombie(game, lp, 5000, [2.0, 64.0, 0.5]);
                // Out of a sweep's reach of the first.
                let uncharged = zombie(game, lp, 5001, [-1.5, 64.0, 0.5]);
                let mut attack = |target, full_attack_charge| {
                    let mut setup = PlayerActionSetup::new(
                        Some(sunrise_gameplay_common::game::api_values::test_snapshot(
                            &ItemStack::new("minecraft:diamond_sword", 1),
                        )),
                        [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                        0.0,
                        0.0,
                        false,
                    );
                    setup.full_attack_charge = full_attack_charge;
                    let result = player
                        .perform_action_scoped(
                            &mut game.at(lp),
                            PlayerAction::Attack { target },
                            setup,
                        )
                        .unwrap();
                    assert_eq!(result.outcome, ActionOutcome::Consumed);
                    assert_eq!(
                        game.as_player(lp, conn, |_, lp| lp.pl.attack_ticks)
                            .unwrap(),
                        3,
                        "the fake's own ticker comes back"
                    );
                };
                attack(charged, true);
                attack(uncharged, false);
                // Diamond sword: 7 damage and 4 + (-2.4f32) attack speed. Player.attack samples
                // the empty ticker at 0.5, then CombatRules applies the zombie's 2 armour.
                let delay = (1.0 / (4.0 + f64::from(-2.4f32)) * 20.0) as f32;
                let charge = 0.5f32 / delay;
                let after_hit = |damage: f32| {
                    let armor = (2.0 - damage / 2.0).max(2.0 * 0.2);
                    20.0 - damage * (1.0 - armor / 25.0)
                };
                assert_eq!(health(game, lp, 5000), after_hit(7.0));
                assert_eq!(
                    health(game, lp, 5001),
                    after_hit(7.0 * (0.2 + charge * charge * 0.8))
                );
            })
        });
    }

    /// Repeated `perform_scoped` calls issue strictly advancing guards from the fake's persistent `BodyState` and restore its original guard, tags and collision exclusions after normal exit and unwind.
    #[test]
    #[ignore = "daily"]
    fn scoped_fake_action_advances_body_guard_and_preserves_persistent_body_state() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::server_side::players::turn_body_parts;
        use crate::game::server_side::server_lifecycle::interrupted_turn_tests::{Cut, ProbeScope};
        use mod_api::PlayerActionSetup;
        use std::sync::{Arc, Mutex};
        use sunrise_core::nbt::JavaString;
        use sunrise_sim::lan::{BodyRef, HealthApply, player_record::BodyGuard};
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, conn, _) = fake(game, lp, None, 0);
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(conn)
                    .unwrap()
                    .player;
                let exclusion = [0.0, 64.0, 0.0, 2.0, 66.0, 2.0];
                {
                    let mut body = game
                        .server
                        .players
                        .get_mut(key)
                        .expect("fake record at rest")
                        .body_parts()
                        .body;
                    body.settle(HealthApply::Always);
                    assert!(body.tags_mut().add(JavaString::from("persistent_a")));
                    assert!(body.tags_mut().add(JavaString::from("persistent_b")));
                    body.collision_exclusions_mut().set(&[exclusion]).unwrap();
                }
                game.as_player(lp, conn, |_, lp| lp.pl.attack_ticks = 3)
                    .unwrap();
                let orig_guard = game
                    .server
                    .players
                    .get(key)
                    .unwrap()
                    .body_view()
                    .body
                    .current_guard()
                    .expect("settled fake has a persistent body guard");
                assert_eq!(orig_guard, BodyGuard::FIRST);
                let orig_tags: Vec<Vec<u16>> = game
                    .server
                    .players
                    .get(key)
                    .unwrap()
                    .body_view()
                    .body
                    .tags()
                    .iter_utf16()
                    .map(<[u16]>::to_vec)
                    .collect();
                assert_eq!(orig_tags.len(), 2);
                let orig_boxes = game
                    .server
                    .players
                    .get(key)
                    .unwrap()
                    .body_view()
                    .body
                    .collision_exclusions()
                    .boxes()
                    .to_vec();
                assert_eq!(orig_boxes.len(), 1);
                let targets = [
                    zombie(game, lp, 5000, [2.0, 64.0, 0.5]),
                    zombie(game, lp, 5001, [-1.5, 64.0, 0.5]),
                    zombie(game, lp, 5002, [0.5, 64.0, 2.0]),
                    zombie(game, lp, 5003, [0.5, 64.0, -1.5]),
                ];
                let make_setup = || {
                    PlayerActionSetup::new(
                        None,
                        [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                        0.0,
                        0.0,
                        false,
                    )
                };
                let seen_guards = Arc::new(Mutex::new(Vec::new()));
                let seen_boxes = Arc::new(Mutex::new(Vec::new()));
                let seen_tags_empty = Arc::new(Mutex::new(Vec::new()));
                let probes = ProbeScope::new();
                for (index, target) in targets.into_iter().enumerate() {
                    let guards = seen_guards.clone();
                    let boxes = seen_boxes.clone();
                    let tags_empty = seen_tags_empty.clone();
                    let should_panic = index == 2;
                    probes.arm(Cut::Entry, move |game, lp| {
                        assert_eq!(game.server.players.actor(), Some(key));
                        let view = BodyRef::new(&lp.common.pl.player);
                        guards.lock().unwrap().push(
                            view.current_guard()
                                .expect("scoped temporary body has a live guard"),
                        );
                        boxes
                            .lock()
                            .unwrap()
                            .push(view.collision_exclusions().boxes().to_vec());
                        tags_empty.lock().unwrap().push(view.tags().is_empty());
                        let mut body = turn_body_parts(&mut lp.common.pl, &mut lp.pl).body;
                        assert!(body.tags_mut().add(JavaString::from("scoped_temp_only")));
                        if should_panic {
                            panic!("scoped action unwind");
                        }
                    });
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        player.perform_action_scoped(
                            &mut game.at(lp),
                            PlayerAction::Attack { target },
                            make_setup(),
                        )
                    }));
                    if should_panic {
                        assert!(outcome.is_err(), "panic inside scoped action unwinds");
                    } else {
                        assert_eq!(outcome.unwrap().unwrap().outcome, ActionOutcome::Consumed);
                    }
                    let rest = game.server.players.get(key).unwrap().body_view().body;
                    assert_eq!(rest.current_guard(), Some(orig_guard));
                    let rest_tags: Vec<Vec<u16>> =
                        rest.tags().iter_utf16().map(<[u16]>::to_vec).collect();
                    assert_eq!(rest_tags, orig_tags);
                    assert!(rest.tags().contains("persistent_a"));
                    assert!(rest.tags().contains("persistent_b"));
                    assert!(!rest.tags().contains("scoped_temp_only"));
                    assert_eq!(rest.collision_exclusions().boxes(), orig_boxes.as_slice());
                    assert_eq!(
                        game.as_player(lp, conn, |_, lp| lp.pl.attack_ticks)
                            .unwrap(),
                        3
                    );
                }
                let guards = seen_guards.lock().unwrap().clone();
                assert_eq!(guards.len(), 4);
                assert!(guards.iter().all(|&guard| guard != BodyGuard::FIRST));
                assert!(guards.iter().all(|&guard| guard != orig_guard));
                assert!(orig_guard < guards[0]);
                for pair in guards.windows(2) {
                    assert!(
                        pair[0] < pair[1],
                        "guards must advance strictly: {guards:?}"
                    );
                }
                let boxes = seen_boxes.lock().unwrap();
                assert_eq!(boxes.len(), 4);
                assert!(boxes.iter().all(|seen| seen == &orig_boxes));
                let tags_empty = seen_tags_empty.lock().unwrap();
                assert_eq!(tags_empty.as_slice(), [true; 4]);
            })
        });
    }
}

#[cfg(test)]
#[path = "native_server/profile_tests.rs"]
mod profile_tests;
