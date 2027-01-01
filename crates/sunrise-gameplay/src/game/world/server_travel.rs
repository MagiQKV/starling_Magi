//! A server's players between dimensions.
//!
//! A server holds a level per dimension (game/world/levels.rs). A player who steps
//! into a Nether or End portal moves to the destination's level, which opens
//! if nobody was there: the portal plans and arrival search pick the exit,
//! and the player hears it as `ServerPlayer.teleport` into
//! another level: a Respawn packet keeping all data, then a teleport to the
//! exit once the destination has loaded around them.

use super::Dim;
use super::actors::ActorRef;
use super::admission::{LevelChoice, PortalKind, SavedDim, SavedLevelField, SavedUse};
use super::nether_portal::ArrivalMotion;
use super::nether_portal::Plan;
use super::respawn_anchor::RespawnConfig;
use super::respawn_position::Respawn;
use super::respawn_scope::{
    ActorLock, ArrivalRefused, RespawnStale, StaleWhich, Transit, TransitScope,
};
use super::transfer::{TransferCause, TransferIntent};
use crate::game::lan_crafting::NO_RECORD;
use crate::game::server_side::levels::{EnterFailure, LevelId};
use crate::game::server_side::players::{ServerPlayers, ServerPlayersRef};
use crate::game::state_seam::{ActorInLevel, PlayerId, active_views};
use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_gameplay_common::game::end_state::GatewayJob;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::lan::{PlayerBodies as _, PlayerProgress as _, PlayerRecords as _};
use sunrise_sim::nether_portal::PLAYER_DELAY;
use sunrise_sim::store::{
    classes_generated::kind_spec, family::Family, occupant::ServerOccupant, owner::ServerTarget,
};
use sunrise_sim::{lan::hub::TickCtx, world_spawn::PlayerSpawnFinder};

/// Why an entity changes level (`entity_travel_to_dimension`'s `cause`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TravelCause {
    NetherPortal,
    EndPortal,
    EndGateway,
    /// A teleport into another level (`/tp`, a spectator's teleport).
    Teleport,
}

impl TravelCause {
    /// The name a mod is told.
    pub(in crate::game::server_side) fn id(self) -> &'static str {
        match self {
            Self::NetherPortal => "nether_portal",
            Self::EndPortal => "end_portal",
            Self::EndGateway => "end_gateway",
            Self::Teleport => "teleport",
        }
    }

    /// The portal a plan goes through.
    pub(in crate::game::server_side) fn of_plan(plan: &Plan) -> Self {
        if plan.end {
            Self::EndPortal
        } else {
            Self::NetherPortal
        }
    }

    /// The cause a transfer raised without a portal's own note is told as.
    pub(in crate::game) fn of_transfer(cause: TransferCause) -> Self {
        match cause {
            TransferCause::Portal => Self::NetherPortal,
            TransferCause::End => Self::EndPortal,
            TransferCause::Command | TransferCause::Mod | TransferCause::Respawn => Self::Teleport,
        }
    }
}

/// A trip under way: the player is in the destination's level, whose
/// chunks are loading around `target`.
pub struct Trip {
    /// A spectator's End trip resumes through this body in the arrival level.
    spectator: Option<PlayerId>,
    /// The exact level the trip arrives in, captured at its ingress.
    arrival: LevelId,
    /// The exact level the trip left, which a vehicle it carries waits in.
    departure: LevelId,
    /// The player's record and body at the ingress; every step revalidates it.
    actor: ActorLock,
    pub conn: u32,
    pub dim: Dim,
    /// The level the player came from: the vehicle it rides waits there
    /// until the exit is found.
    pub source: Dim,
    pub target: Vec3,
    /// Through an End portal.
    end: bool,
    /// Into the End through its portal, building its platform
    /// (`EndPortalBlock.getPortalDestination` from another level); else an
    /// exit.
    entering: bool,
    /// The Nether portal plan, whose exit is found or built on arrival.
    plan: Option<Plan>,
    /// The vehicle the player rides, which travels with it
    /// (`Entity.teleportCrossDimension` carries the passengers).
    pub vehicle: Option<u32>,
    /// Through an End gateway, within the level: its exit, found or built
    /// on arrival.
    gateway: Option<GatewayJob>,
    /// A respawn at this point outside the Overworld, resolved through its
    /// block on arrival.
    pub respawn: Option<RespawnConfig>,
    /// A transition that resolves its spawn destination before moving the player.
    pub spawn_search: Option<SpawnTrip>,
    /// A respawn at the world spawn, moved onto a free column within the
    /// respawn radius once the chunks around it have loaded.
    pub world_spawn: bool,
    /// The respawn point whose bed or anchor was gone, for a world-spawn
    /// respawn that replaces it (`TeleportTransition.missingRespawnBlock`).
    missing: Option<RespawnConfig>,
    /// The search for that column while a candidate's chunk loads.
    pub finder: Option<PlayerSpawnFinder>,
    /// Sent by a command: the player is already where it goes.
    placed: bool,
    /// A command teleport to chunks not loaded yet: the client's moves are ignored until the
    /// destination is ready, whether placed by a level change or waiting for another position packet.
    hold: bool,
    /// The level the player left for another one: the mods are told they
    /// changed dimension when the trip ends (`tell_mods_changed_dimension`).
    pub(in crate::game) left: Option<Dim>,
}

#[derive(Clone, Copy)]
pub(in crate::game) enum SpawnAction {
    Replace { was_death: bool },
    EndExit,
}

pub struct SpawnTrip {
    action: SpawnAction,
    pub waiting_for: Option<(i32, i32)>,
    /// A saved personal column without a block respawn config. An End exit lands on
    /// its surface after it loads and retains the player's facing.
    legacy_personal_point: bool,
}

/// The hub's view of the server for packets sent outside its own tick.
macro_rules! server_ctx {
    ($lp:expr; $s:ident) => {{
        let spawn = $s.world_spawn_position();
        let clock_rate = $s.network_clock_rate();
        TickCtx {
            level: $lp.lv.hub_level(),
            world: &mut $lp.common.lv.world,
            next_entity: &mut $s.server.next_entity,
            game_time: $s.common.level_data.game_time,
            spawn,
            spawn_angle: $s.common.level.world_spawn_angle,
            spawn_dimension: sunrise_gameplay_common::game::Dim::of_world_spawn(&$s.common.level)
                .id(),
            sea_level: $lp
                .common
                .lv
                .end
                .locator()
                .map_or(63, |terrain| terrain.sea_level()),
            difficulty: i32::from($s.common.ui.difficulty),
            difficulty_locked: $s.common.level.difficulty_locked,
            clock_rate,
            tick_rate: $s.common.clock.rate(),
            tick_frozen: $s.common.clock.frozen(),
            tick_steps: $s.common.clock.step_state(),
            collision: Some($s.common.collision),
            border: &$lp.common.lv.border,
            streaming: Some(&$lp.lv.streaming),
            ticking: Some($lp.lv.chunk_ticking.tickets.levels()),
        }
    }};
}

/// `TeleportCommand` into another level for a server's player: where, and
/// the rotation it sets (none keeps the player's).
pub struct LevelTeleport {
    pub(in crate::game) actor: ActorLock,
    /// The player's home level when it was queued.
    pub(in crate::game) source: LevelId,
    /// The level it goes to, admitted or validated when it was queued.
    pub(in crate::game) dest: LevelId,
    pub at: [f64; 3],
    pub rotation: Option<[f32; 2]>,
    pub motion: crate::teleport_transition::TeleportMotion,
    /// `TeleportTransition.asPassenger`: the vehicle already moved with its tree.
    pub vehicle: Option<u32>,
}

/// How a level teleport ended: applied, or stale with nothing changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum TeleportOutcome {
    Applied,
    Stale(RespawnStale),
}

#[derive(Clone, Copy)]
enum LevelTeleportKind {
    Direct,
    EndExit { missing: bool },
}

/// A teleport a command made inside a level: told to the mods once it has
/// reached the hub (`native_player_teleported`).
pub(in crate::game) struct TeleportNote {
    pub conn: u32,
    pub uuid: u128,
    pub name: String,
    pub from: [f64; 3],
    pub to: [f64; 3],
    pub dimension: String,
}

/// A player's box: Player's standing dimensions.
const WIDTH: f64 = 0.6;
const HEIGHT: f64 = 1.8;

impl Trip {
    pub fn is(&self, conn: u32) -> bool {
        self.conn == conn
    }

    pub(in crate::game) fn actor(&self) -> &ActorLock {
        &self.actor
    }

    pub(in crate::game) fn departure(&self) -> LevelId {
        self.departure
    }

    pub(in crate::game) fn arrival(&self) -> LevelId {
        self.arrival
    }

    pub(in crate::game) fn missing(&self) -> Option<RespawnConfig> {
        self.missing
    }

    pub(in crate::game::server_side) fn spawn_destination_areas(
        &self,
        dim: Dim,
    ) -> impl Iterator<Item = ((i32, i32), i32)> {
        self.spawn_search
            .as_ref()
            .filter(|_| self.dim == dim)
            .into_iter()
            .flat_map(|search| {
                std::iter::once((crate::game::ServerGame::chunk_of(self.target), 2))
                    .chain(search.waiting_for.map(|chunk| (chunk, 0)))
            })
    }

    fn is_resolving_end_exit(&self) -> bool {
        self.spawn_search
            .as_ref()
            .is_some_and(|s| matches!(s.action, SpawnAction::EndExit))
    }

    /// Respawns and command arrivals hold their loading area; an unresolved End teleport
    /// must not change the source player's placement or movement before the travel veto.
    fn holds_movement(&self) -> bool {
        !self.is_resolving_end_exit() && (self.hold || self.respawn.is_some() || self.world_spawn)
    }
}

/// The refusal a trip reports when its guest's body cannot be homed where it would arrive.
fn home_refused(why: crate::game::server_side::players::HomeRefusal) -> EnterFailure {
    EnterFailure::Open(format!("the player cannot be homed there: {why:?}").into())
}

impl crate::game::ServerGame<'_> {
    /// The portal rule applied to the level in place, as a fresh choice for the trip's ingress.
    fn portal_choice(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        kind: PortalKind,
    ) -> Option<LevelChoice> {
        let here = self.server_native_current_level(lp)?;
        let source = self.live_level(lp, here).ok()?;
        LevelChoice::portal_link(&source, kind)
    }

    /// The saved respawn route's level, admitted at the spawn search's ingress.
    fn admit_respawn_route(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> Result<LevelId, EnterFailure> {
        let saved = SavedDim::decode(SavedLevelField::decoded(dim.id()))
            .ok_or_else(|| EnterFailure::Open(format!("{} is not a level", dim.id()).into()))?;
        self.admit_level(lp, LevelChoice::saved(saved, SavedUse::RespawnRoute))
    }

    /// A level teleport of the player on `conn` from the level it is in now into `dest`.
    pub(in crate::game) fn level_teleport(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
        dest: LevelId,
        at: [f64; 3],
        rotation: Option<[f32; 2]>,
        motion: crate::teleport_transition::TeleportMotion,
        vehicle: Option<u32>,
    ) -> Option<LevelTeleport> {
        let guest = self.server.lan.as_ref()?.hub.guest(conn)?;
        let source = LevelId::loaded(lp, self, Dim::try_from_id(&guest.dimension)?)?;
        Some(LevelTeleport {
            actor: self.lock_actor(conn)?,
            source,
            dest,
            at,
            rotation,
            motion,
            vehicle,
        })
    }

    pub(in crate::game::server_side) fn gateway_source_chunks(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<(i32, i32)> {
        self.server
            .server_trips
            .iter()
            .filter(|t| t.dim == lp.common.lv.dim())
            .filter_map(|t| t.gateway.and_then(GatewayJob::source_chunk))
            .collect()
    }
    /// A server player's `tp` inside their level, where the chunks round `target` have not loaded: vanilla loads
    /// them before the player arrives, so the player is held as a trip holds them (their body is left alone, their
    /// client's moves ignored) until the chunks are lit, then placed there again (#15727).
    pub fn hold_for_chunks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        target: Vec3,
    ) {
        // The arrival the player was waiting for elsewhere is abandoned.
        self.server.server_trips.retain(|t| !t.is(conn));
        let (cx, cz) = (
            (target.x.floor() as i32) >> 4,
            (target.z.floor() as i32) >> 4,
        );
        if (-2..=2).all(|dz| (-2..=2).all(|dx| lp.lv.streaming.is_lit(cx + dx, cz + dz))) {
            return;
        }
        let (Some(level), Some(actor)) = (
            LevelId::loaded(lp, self, lp.common.lv.dim()),
            self.lock_actor(conn),
        ) else {
            return;
        };
        self.server.server_trips.push(Trip {
            spectator: None,
            arrival: level,
            departure: level,
            actor,
            conn,
            dim: lp.common.lv.dim(),
            source: lp.common.lv.dim(),
            target,
            end: false,
            entering: false,
            plan: None,
            vehicle: None,
            gateway: None,
            respawn: None,
            spawn_search: None,
            world_spawn: false,
            finder: None,
            placed: false,
            hold: true,
            missing: None,
            left: None,
        });
    }
    /// A command hold follows the player where a mod sent them (`native_player_teleport` may
    /// cancel or redirect it). A respawn keeps its own destination and stand-up search.
    fn follow_command_arrivals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let level = lp.common.lv.dim().id();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let moved: Vec<(u32, Vec3)> = self
            .server
            .server_trips
            .iter()
            .filter(|t| t.hold && t.dim == lp.common.lv.dim())
            .filter_map(|t| {
                let g = host.hub.guests.iter().find(|g| g.conn == t.conn)?;
                let [x, y, z] = players.body_view(g.player)?.body.position();
                let at = Vec3::new(x, y, z);
                (g.dimension == level && at != t.target).then_some((t.conn, at))
            })
            .collect();
        for (conn, at) in moved {
            self.hold_for_chunks(lp, conn, at);
        }
    }

    /// Release movement after completed or replaced arrivals. A spawn search can requeue
    /// itself while a candidate chunk loads: that still owns the hold until it finishes.
    fn release_held_arrivals(&mut self) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        for i in 0..host.hub.guests.len() {
            let g = &host.hub.guests[i];
            if !g.tp_held {
                continue;
            }
            let conn = g.conn;
            if self
                .server
                .server_trips
                .iter()
                .any(|t| t.is(conn) && t.holds_movement())
            {
                continue;
            }
            let landing = self
                .server
                .server_trips
                .iter()
                .any(|t| t.is(conn) && (t.end || t.plan.is_some()));
            host.hub.guests.update(i, |g| {
                g.tp_held = false;
                if !landing {
                    g.landing = false;
                }
            });
        }
    }
    /// Whether the server leaves the player's body alone until arrival. A player whose
    /// End exit is still being resolved hasn't traveled yet and ticks in the source level.
    pub fn on_server_trip(&self, conn: u32) -> bool {
        self.server
            .server_trips
            .iter()
            .any(|t| t.is(conn) && !t.is_resolving_end_exit())
    }

    /// Portal processing does not start another trip while one is already being resolved.
    pub fn has_pending_travel(&self, conn: u32) -> bool {
        self.server.server_trips.iter().any(|t| t.is(conn))
    }

    /// Whether a vehicle waits in `dim` for its rider to arrive elsewhere:
    /// that level stays open until it has moved.
    pub fn vehicle_waits_in(&self, dim: Dim) -> bool {
        self.server
            .server_trips
            .iter()
            .any(|t| t.vehicle.is_some() && t.source == dim)
    }

    /// Per server tick in each level, after the guests' own: the arrivals of
    /// the trips into this level, then `Entity.handlePortal` for each player
    /// in it (Nether portals count up their transition time, End portals
    /// take them at once).
    pub fn tick_server_travel(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.server.lan.is_none() {
            return;
        }
        // Outside a server only the respawns at the world spawn wait for chunks.
        self.arrive_server_trips(lp);
        if self.common.options.dedicated.is_none() {
            return;
        }
        self.carry_riders_through_portals(lp);
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| {
                host.hub.here(lp.lv.hub_level(), g)
                    && g.loaded
                    && players.body_view(g.player).is_some_and(|b| !b.death.dead)
                    && players.mode_view(g.player).is_some_and(|m| !m.spectator())
            })
            .map(|g| g.conn)
            .collect();
        for conn in conns {
            if self.has_pending_travel(conn) {
                continue;
            }
            self.handle_server_portal(lp, conn);
        }
    }

    /// `Entity.portalProcess` and `portalCooldown` of the player on `conn`: its own, kept in
    /// its record, where its turns (`as_player`) and the mods called during its trip read them.
    #[doc(hidden)]
    pub fn guest_portal(
        &mut self,
        conn: u32,
    ) -> Option<&mut sunrise_sim::nether_portal::PortalState> {
        let host = self.server.lan.as_ref()?;
        Some(
            &mut self
                .server
                .players
                .by_conn_mut(host, conn)?
                .common
                .portal_player,
        )
    }

    /// The player's `portalCooldown`, 0 for one without a record.
    pub fn guest_portal_cooldown(&mut self, conn: u32) -> i32 {
        self.guest_portal(conn).map_or(0, |portal| portal.cooldown)
    }

    /// `Entity.setPortalCooldown`: `Player.getDimensionChangingDelay`.
    fn set_guest_portal_cooldown(&mut self, conn: u32) {
        if let Some(portal) = self.guest_portal(conn) {
            portal.cooldown = PLAYER_DELAY;
        }
    }

    /// `ServerPlayerGameMode.useItemOn` for a spectator: a `Portal` block
    /// (Nether portal, End portal, End gateway) takes the player to its
    /// destination (`getPortalDestination`, `Entity.teleportToPortalDestination`)
    /// after the camera goes back to the player, or says `spectator.cannot_teleport`
    /// when it has none. Returns whether the block was a portal (`CONSUME`).
    pub fn spectator_use_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        gi: usize,
        pos: [i32; 3],
    ) -> bool {
        let name = self.block_name(lp, pos);
        let name = name.trim_start_matches("minecraft:");
        if !matches!(name, "nether_portal" | "end_portal" | "end_gateway") {
            return false;
        }
        if self.has_pending_travel(conn) {
            return true;
        }
        let Some(g) = self.server.lan.as_ref().map(|host| &host.hub.guests[gi]) else {
            return false;
        };
        let records = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let [x, y, z] = records
            .body_view(g.player)
            .expect(NO_RECORD)
            .body
            .position();
        let at = Vec3::new(x, y, z);
        let seen_credits = records
            .progress_view(g.player)
            .expect(NO_RECORD)
            .data
            .seen_credits;
        let actor = if name == "end_portal" {
            LevelId::loaded(lp, self, lp.common.lv.dim()).map(|level| ActorInLevel {
                player: PlayerId::guest(g),
                level,
            })
        } else {
            None
        };
        // EndGatewayBlock.getPortalDestination: none without its block entity.
        let gateway_ok = name != "end_gateway"
            || lp
                .common
                .lv
                .world
                .block_entities
                .get(&(pos[0], pos[1], pos[2]))
                .is_some_and(|e| {
                    matches!(e, sunrise_level::containers::BlockEntity::EndGateway(_))
                });
        if !gateway_ok {
            self.as_player(lp, conn, |g, lp| {
                g.server_send_overlay_message(
                    lp,
                    sunrise_game_data::text::Text::translate("spectator.cannot_teleport", &[])
                        .with_color(sunrise_game_data::text::RED),
                );
            });
            return true;
        }
        if self.server.cmds.0.guest_cameras.contains_key(&conn) {
            self.guest_set_camera(lp, gi, None);
        }
        match name {
            "nether_portal" => {
                let plan = self.portal_plan(
                    lp,
                    BlockPos::new(pos[0], pos[1], pos[2]),
                    at,
                    WIDTH as f32,
                    HEIGHT as f32,
                    true,
                );
                // Entity.teleportToPortalDestination: isAllowedToEnterPortal.
                if self.may_enter(plan.dim) {
                    // NetherPortalBlock.getExitPortal: a spectator never
                    // builds an exit portal, it gets no transition without one.
                    if !self.spectator_exit_exists(lp, &plan) {
                        self.as_player(lp, conn, |g, lp| {
                            g.server_send_overlay_message(
                                lp,
                                sunrise_game_data::text::Text::translate(
                                    "spectator.cannot_teleport",
                                    &[],
                                )
                                .with_color(sunrise_game_data::text::RED),
                            );
                        });
                        return true;
                    }
                    if self.server_player_travel_allowed(
                        lp,
                        conn,
                        plan.dim,
                        TravelCause::NetherPortal,
                    ) {
                        self.start_server_trip(lp, conn, plan.dim, Some(plan));
                    }
                }
            }
            "end_portal" => {
                let from_end = lp.common.lv.dim() == Dim::End;
                // Entity.canTeleport: out of the End only after the credits.
                if from_end {
                    if seen_credits {
                        self.queue_spawn_trip(lp, conn, SpawnAction::EndExit);
                    }
                } else if self.server_player_travel_allowed(
                    lp,
                    conn,
                    Dim::End,
                    TravelCause::EndPortal,
                ) {
                    let conn = actor.map_or(conn, |actor| actor.resume_connection(lp, self, conn));
                    self.start_server_trip(lp, conn, Dim::End, None);
                }
            }
            _ => {
                if self.server_player_travel_allowed(
                    lp,
                    conn,
                    lp.common.lv.dim(),
                    TravelCause::EndGateway,
                ) {
                    self.start_gateway_trip(lp, conn, pos);
                }
            }
        }
        true
    }

    /// Whether an exit portal already stands in the plan's dimension
    /// (`PortalForcer.findClosestPortalPosition`), searched without building.
    fn spectator_exit_exists(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        plan: &Plan,
    ) -> bool {
        let Some(choice) = self.portal_choice(lp, PortalKind::NetherLink) else {
            return false;
        };
        let dest = match self.admit_level(lp, choice) {
            Ok(dest) => dest,
            Err(e) => {
                log::error!("could not admit {} for the exit search: {e}", plan.dim.id());
                return false;
            }
        };
        self.run_in_level(lp, dest, |g, lp| g.find_exit_portal(lp, plan).is_some())
            .unwrap_or(false)
    }

    /// Whether this guest's dimension change may start (`travel_veto`), asked of its exact current body.
    pub fn server_player_travel_allowed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        target: Dim,
        cause: TravelCause,
    ) -> bool {
        let Some(wire) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| g.entity_id as u32)
        else {
            return false;
        };
        if !self.travel_asked() {
            return true;
        }
        let Some(body) = self.guest_body_ref(lp, conn) else {
            return false;
        };
        self.ask_travel(lp, wire, body, target, cause)
    }

    /// The exact handle of the guest's current body, minted from its full 32-bit wire id.
    pub(in crate::game) fn guest_body_ref(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Option<mod_api::EntityRef> {
        let wire = self.server.lan.as_ref()?.hub.guest(conn)?.entity_id as u32;
        self.server_mint_entity(lp, wire)
    }

    /// Whether `EntityTravelToDimension` is asked at all: only a server asks, and only when a mod listens.
    fn travel_asked(&self) -> bool {
        self.native_authoritative()
            && mod_api::__private::listened(mod_api::HookId::EntityTravelToDimension)
    }

    /// `EntityTravelToDimensionEvent` for one entity: true when `id` (the network id its handle names) may travel to `to`; only a server asks, and only when a mod listens.
    pub(in crate::game) fn travel_veto(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        to: Dim,
        cause: TravelCause,
    ) -> bool {
        if !self.travel_asked() {
            return true;
        }
        let Some(epoch) = self.common.native_lifecycle.epoch() else {
            return true;
        };
        let Some(entity) = mod_api::EntityId::new(id) else {
            return true;
        };
        let entity = mod_api::EntityRef::new(epoch, entity, mod_api::Incarnation::ENTITY);
        self.ask_travel(lp, id, entity, to, cause)
    }

    /// Fires `EntityTravelToDimensionEvent` at the exact handle `entity` of wire id `id`: false when it is gone, cancelled or discarded.
    fn ask_travel(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        entity: mod_api::EntityRef,
        to: Dim,
        cause: TravelCause,
    ) -> bool {
        let held_out = self.server.held_out.contains(&id);
        if !held_out && self.native_entity_target(lp, entity).is_none() {
            return false;
        }
        let mut cancel = false;
        self.native_entity_travel_to_dimension(lp, entity, to.id(), cause.id(), &mut cancel);
        // A discard in the callback hides the handle at once: a discarded entity does not travel.
        !cancel && (held_out || self.native_entity_target(lp, entity).is_some())
    }

    /// `Entity.handlePortal` for one player, on its own portal state.
    pub fn handle_server_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(g) = host.hub.guest(conn) else {
            return;
        };
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let state = players.body_view(g.player).expect(NO_RECORD);
        let mode = players.mode_view(g.player).expect(NO_RECORD);
        let [x, y, z] = state.body.position();
        let (at, invulnerable, sleeping, riding, seen_credits) = (
            Vec3::new(x, y, z),
            mode.creative(),
            mode.is_sleeping(),
            self.server_player_vehicle_id(lp, g.player).is_some(),
            players
                .progress_view(g.player)
                .expect(NO_RECORD)
                .data
                .seen_credits,
        );
        // `LivingEntity.canUsePortal` (#943): alive, not a passenger — its vehicle
        // goes through and carries it (`carry_riders_through_portals`) — and
        // not asleep. `handlePortal` and `setAsInsidePortal` both ask it this tick.
        let usable = state
            .body
            .motion()
            .is_some_and(|p| self.common.can_use_portal_of(p, riding, sleeping));
        // Entity.checkInsideBlocks: the Nether portal blocks the box is in.
        let inside = usable.then(|| self.nether_portal_inside(lp, at)).flatten();
        let (end_portal, gateway) = self.inside_end_portals(lp, at, WIDTH, HEIGHT);
        if end_portal && !riding {
            // EndPortalBlock.entityInside: the first exit from the End shows the credits.
            if lp.common.lv.dim() == Dim::End && !seen_credits {
                self.remove_old_player_for_clone(lp, conn, false);
                let Some(host) = self.server.lan.as_ref() else {
                    return;
                };
                let Some(key) = host.hub.guest(conn).map(|g| g.player) else {
                    return;
                };
                let mut records =
                    ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
                let progress = records.progress_parts(key).expect(NO_RECORD);
                progress.data.seen_credits = true;
                progress.data.won_game = true;
                // ClientboundGameEventPacket.WIN_GAME.
                host.hub.send_to(
                    conn,
                    &C::GameEvent(play::GameEvent {
                        event: 4,
                        param: 0.0,
                    }),
                );
                return;
            }
            if self.guest_portal_cooldown(conn) == 0 {
                if lp.common.lv.dim() == Dim::End {
                    // Entity.handlePortal sets the cooldown before resolving its destination.
                    self.set_guest_portal_cooldown(conn);
                    self.queue_spawn_trip(lp, conn, SpawnAction::EndExit);
                } else {
                    if !self.server_player_travel_allowed(
                        lp,
                        conn,
                        Dim::End,
                        TravelCause::EndPortal,
                    ) {
                        return;
                    }
                    // Entity.handlePortal: setPortalCooldown before the teleport.
                    self.set_guest_portal_cooldown(conn);
                    self.start_server_trip(lp, conn, Dim::End, None);
                }
            }
            // Entity.setAsInsidePortal while cooling down restarts the cooldown.
            self.set_guest_portal_cooldown(conn);
            return;
        }
        // EndGatewayBlock.entityInside: a gateway that is not cooling down
        // takes the player at once (no transition time) and cools down
        // (triggerCooldown), even for a player still on its own cooldown.
        if !riding
            && let Some(g) = gateway
            && self.gateway_available(lp, g)
        {
            let ready = self.guest_portal_cooldown(conn) == 0;
            if ready {
                let Some(player) = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                else {
                    return;
                };
                let (id, name) = (player.uuid, player.name.clone());
                let mut cancel = false;
                self.native_player_teleport_end_gateway(lp, id, &name, g, &mut cancel);
                if cancel {
                    return;
                }
                if !self.server_player_travel_allowed(
                    lp,
                    conn,
                    lp.common.lv.dim(),
                    TravelCause::EndGateway,
                ) {
                    return;
                }
            }
            if self.gateway_enter(lp, g) {
                // setPortalCooldown: before the trip, or again while cooling down.
                self.set_guest_portal_cooldown(conn);
                if ready {
                    self.start_gateway_trip(lp, conn, g);
                }
                return;
            }
        }
        let rule = if invulnerable {
            sunrise_game_data::gamerules::vanilla::PLAYERS_NETHER_PORTAL_CREATIVE_DELAY
        } else {
            sunrise_game_data::gamerules::vanilla::PLAYERS_NETHER_PORTAL_DEFAULT_DELAY
        };
        let transition = self.common.ui.rules.int_at(rule).max(0);
        let Some(entry) = self
            .guest_portal(conn)
            .and_then(|portal| portal.tick_inside(inside, usable, transition, PLAYER_DELAY))
        else {
            return;
        };
        let plan = self.portal_plan(lp, entry, at, WIDTH as f32, HEIGHT as f32, true);
        if !self.may_enter(plan.dim) {
            return;
        }
        if !self.server_player_travel_allowed(lp, conn, plan.dim, TravelCause::NetherPortal) {
            // The processor already reached its threshold. Forget this attempt
            // so a canceled trip must complete a fresh portal wait before retrying.
            if let Some(portal) = self.guest_portal(conn) {
                portal.process = None;
            }
            return;
        }
        self.start_server_trip(lp, conn, plan.dim, Some(plan));
    }

    /// `Entity.handlePortal` of a vehicle server players ride, once through
    /// a portal (a vehicle's transition time is 0): the riders travel with
    /// it and ride it again on arrival (`Entity.teleportCrossDimension`), so
    /// a rider never waits for its own portal delay.
    pub fn carry_riders_through_portals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        for (vehicle, entry) in self.take_carrying(lp.common.lv.dim()) {
            let Some(plan) = self.vehicle_plan(lp, vehicle, entry) else {
                continue;
            };
            if !self.may_enter(plan.dim) {
                continue;
            }
            let Some(host) = self.server.lan.as_ref() else {
                return;
            };
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            let riders: Vec<u32> = host
                .hub
                .guests
                .iter()
                .filter(|g| {
                    self.server_player_vehicle_id(lp, g.player)
                        .is_some_and(|mount| self.vehicle_tree_contains_mount(lp, vehicle, mount))
                        && !self.has_pending_travel(g.conn)
                })
                .map(|g| g.conn)
                .collect();
            // Entity.canTeleport: out of the End, every rider has seen the
            // credits.
            if plan.end
                && lp.common.lv.dim() == Dim::End
                && riders.iter().any(|c| {
                    !host
                        .hub
                        .guest(*c)
                        .and_then(|g| players.progress_view(g.player))
                        .is_some_and(|progress| progress.data.seen_credits)
                })
            {
                continue;
            }
            // Refused passengers are detached and stay in the source level.
            let cause = TravelCause::of_plan(&plan);
            if !self.travel_veto(lp, vehicle, plan.dim, cause) {
                continue;
            }
            // An End portal's exit is found as a player's (its own respawn
            // point out of the End).
            let (target, plan) = (plan.dim, (!plan.end).then_some(plan));
            for conn in riders {
                if !self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|h| h.hub.guest(conn))
                    .is_some_and(|g| {
                        self.server_player_vehicle_id(lp, g.player)
                            .is_some_and(|mount| {
                                self.vehicle_tree_contains_mount(lp, vehicle, mount)
                            })
                    })
                {
                    continue;
                }
                self.start_server_trip(lp, conn, target, plan);
            }
        }
    }

    /// A Nether portal block a player's box is in.
    fn nether_portal_inside(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: Vec3,
    ) -> Option<BlockPos> {
        let w = WIDTH / 2.0 - 1.0e-5;
        let lo = [at.x - w, at.y + 1.0e-5, at.z - w];
        let hi = [at.x + w, at.y + HEIGHT - 1.0e-5, at.z + w];
        for x in lo[0].floor() as i32..=hi[0].floor() as i32 {
            for y in lo[1].floor() as i32..=hi[1].floor() as i32 {
                for z in lo[2].floor() as i32..=hi[2].floor() as i32 {
                    if &*self.block_name(lp, [x, y, z]) == "minecraft:nether_portal" {
                        return Some(BlockPos::new(x, y, z));
                    }
                }
            }
        }
        None
    }

    /// A guest leaving for another level ends its fishing hook here, so it never acts on the new level's blocks.
    fn drop_guest_hook(&mut self, lp: &mut crate::game::server_side::ServerTurn, conn: u32) {
        let Some(uuid) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| g.uuid)
        else {
            return;
        };
        let Some((key, _)) = self.common.own_hook(&lp.common, uuid) else {
            return;
        };
        let Some(id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return;
        };
        #[cfg(feature = "state-digest")]
        crate::game::record_departure!(
            lp.common.lv.dim(),
            id,
            "minecraft:fishing_bobber",
            Some("changed_dimension")
        );
        self.remove_fishing_hook(lp, id);
    }

    /// The player moves to `target`'s level at the approximate exit while its chunks load.
    pub fn start_server_trip(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        target: Dim,
        plan: Option<Plan>,
    ) {
        let (Some(departure), Some(actor)) = (
            LevelId::loaded(lp, self, lp.common.lv.dim()),
            self.lock_actor(conn),
        ) else {
            log::warn!("no trip for connection {conn}: its level or record is gone");
            return;
        };
        let kind = if plan.is_some() {
            PortalKind::NetherLink
        } else if lp.common.lv.dim() == Dim::End {
            PortalKind::EndExit
        } else {
            PortalKind::EndEntry
        };
        // A player changing level carries no mob a mod seated on it: it gets off here.
        if target != lp.common.lv.dim()
            && let Some(carrier) = self
                .server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .map(|g| g.entity_id as u32)
        {
            self.eject_player_riders(lp, Some(carrier));
        }
        if target != lp.common.lv.dim() {
            self.drop_guest_hook(lp, conn);
        }
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(g) = host.hub.guest(conn) else {
            return;
        };
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let state = players.body_view(g.player).expect(NO_RECORD);
        let [x, y, z] = state.body.position();
        let from = Vec3::new(x, y, z);
        let yaw = state.yaw;
        // The vehicle the player rides travels with it: the player is its
        // passenger, and the vehicle is recreated in the other dimension,
        // where they ride it again (`Entity.teleportCrossDimension`). It
        // keeps its entity id, so the ride is never broken.
        let direct_vehicle = self.server_player_vehicle_id(lp, g.player);
        let store = &lp.common.lv.store;
        let vehicle = direct_vehicle.filter(|&id| {
            let base = mod_api::EntityId::new(id)
                .and_then(|id| store.by_id(id))
                .and_then(|o| match o {
                    ServerOccupant::Entity(key) => store.base(key),
                    ServerOccupant::Player(_) => None,
                })
                .filter(|base| !base.is_removed());
            base.and_then(|base| kind_spec(base.kind))
                .is_some_and(|spec| {
                    matches!(spec.family, Family::Mob | Family::Boat | Family::Cart)
                })
        });
        let player = (target == Dim::End
            && plan.is_none()
            && players.mode_view(g.player).expect(NO_RECORD).spectator())
        .then(|| PlayerId::guest(g));
        let source = lp.common.lv.dim();
        let source_level = player.map(|_| departure);
        let end = plan.is_none();
        // Coordinates scale by the levels' coordinate scales (8 between the Overworld
        // and the Nether); an End portal has fixed destinations.
        let scale = if end {
            1.0
        } else {
            sunrise_world::dimension_type::DimensionFacts::teleportation_scale(
                self.common.dimension_type_of(source),
                self.common.dimension_type_of(target),
            )
        };
        self.server.end_portal_travel = end;
        // Out of the End when the trip starts there, wherever it leads (the world spawn
        // may be in the End too); the credits respawn is always a way out.
        let entering = end && source != Dim::End;
        // Leaving the End: the player's own respawn point.
        let own = if end {
            self.as_player(lp, conn, |g, lp| g.end_destination(lp, entering, target))
                .flatten()
        } else {
            None
        };
        let scaled = own
            .or_else(|| self.end_destination(lp, entering, target))
            .unwrap_or(Vec3::new(from.x * scale, from.y, from.z * scale));
        self.server.end_portal_travel = false;
        let (retired_window, mut menu_hold) = if source != target {
            let (window, hold) = self.guest_close_menus_for_travel(lp, conn);
            (window, Some(hold))
        } else {
            (None, None)
        };
        let arrival = match self.admit_trip_arrival(lp, kind, target) {
            Ok(arrival) => arrival,
            Err(e) => {
                self.travel_destination_refused(
                    lp,
                    conn,
                    target,
                    e,
                    retired_window,
                    &mut menu_hold,
                );
                return;
            }
        };
        let mut refused_home = None;
        let started = self.run_in_level(lp, arrival, |g, lp| {
            let Some(i) = g.guest_index(conn) else {
                if let Some(hold) = menu_hold.take() {
                    g.resume_menu_opens(lp, hold);
                }
                return;
            };
            // The hub moves the guest only where its body can be homed.
            refused_home = g
                .server
                .lan
                .as_ref()
                .and_then(|host| g.player_home_refusal(lp, host.hub.guests[i].player));
            if refused_home.is_some() {
                return;
            }
            let arrival_actor = player.map(|player| ActorInLevel {
                player,
                level: arrival,
            });
            let destination = match plan {
                Some(plan) => g.arrival_centre(lp, &plan),
                None => scaled,
            };
            let at = [destination.x, destination.y, destination.z];
            let ctx = server_ctx!(lp; g);
            // Through a portal: the client waits on its loading screen until
            // the exit is found (`arrive_server_trips`). The cooldown is the one
            // Entity.handlePortal set before the teleport.
            let Some(host) = g.server.lan.as_mut() else {
                if let Some(hold) = menu_hold.take() {
                    g.resume_menu_opens(lp, hold);
                }
                return;
            };
            let viewer = host.hub.guests[i].incarnation();
            let change = host.hub.begin_level_change(
                i,
                at,
                yaw,
                None,
                PLAYER_DELAY,
                &ctx,
                &mut ServerPlayers::new(&mut g.server.players, &mut lp.common.pl, &mut lp.pl),
            );
            g.send_player_command_tree(lp, conn);
            let i = arrival_actor.map_or(i, |actor| {
                actor.resume_transfer_slot(lp, g, source_level, i)
            });
            let ctx = server_ctx!(lp; g);
            if let Some(host) = g.server.lan.as_mut() {
                host.hub.finish_level_change(
                    i,
                    change,
                    true,
                    &ctx,
                    &mut ServerPlayers::new(&mut g.server.players, &mut lp.common.pl, &mut lp.pl),
                );
            }
            g.rehome_moved_guest(lp, conn);
            g.remove_viewer_from_levels_except_kept_views(lp, conn, viewer, source.id());
            g.bind_player_attachments(lp, conn, false);
            if let Some(hold) = menu_hold.take() {
                g.resume_menu_opens(lp, hold);
            }
            g.as_player(lp, conn, |g, lp| {
                g.trigger_dimension(lp, source, target, [from.x, from.y, from.z]);
                // ServerPlayer.teleport: stopUsingItem after the dimension change triggers.
                if source != target {
                    g.stop_active_item_use(lp);
                }
            });
            g.server.server_trips.push(Trip {
                spectator: player,
                arrival,
                departure,
                actor,
                conn,
                dim: target,
                source,
                target: destination,
                end,
                entering,
                plan,
                vehicle,
                gateway: None,
                respawn: None,
                spawn_search: None,
                world_spawn: false,
                missing: None,
                finder: None,
                placed: false,
                hold: false,
                left: Some(source),
            });
        });
        let refused = match (started, refused_home) {
            (Err(e), _) => Some(e.into()),
            (Ok(()), Some(why)) => Some(home_refused(why)),
            (Ok(()), None) => None,
        };
        if let Some(e) = refused {
            self.travel_destination_refused(lp, conn, target, e, retired_window, &mut menu_hold);
        }
    }

    /// Settles the guest's body, directory row and home in the turn's level, right where the hub committed its move there.
    fn rehome_moved_guest(&mut self, lp: &mut crate::game::server_side::ServerTurn, conn: u32) {
        let Some((key, incarnation)) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.player, g.incarnation()))
        else {
            return;
        };
        let Some(guard) = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
            .body_view(key)
            .and_then(|view| view.body.current_guard())
        else {
            return;
        };
        self.register_settled_guest_body(lp, key, guard, incarnation);
        let body = sunrise_sim::lan::player_record::PlayerBody { key, guard };
        let homed = self
            .server
            .levels
            .0
            .player_homes()
            .home(key)
            .is_some_and(|home| home.level == lp.common.lv.store.instance() && home.body == body);
        assert!(homed, "guest {key:?} moved past its checked home");
    }

    /// The trip's arrival level: the portal rule applied to the level in place; an End exit goes to the saved world spawn's level.
    fn admit_trip_arrival(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: PortalKind,
        target: Dim,
    ) -> Result<LevelId, EnterFailure> {
        match (
            self.portal_choice(lp, kind).filter(|c| c.dim() == target),
            kind,
        ) {
            (Some(choice), _) => self.admit_level(lp, choice),
            (None, PortalKind::EndExit) => self.admit_respawn_route(lp, target),
            (None, _) => Err(EnterFailure::Open(
                format!("{} is not the {kind:?} destination", target.id()).into(),
            )),
        }
    }

    /// Menu removal is silent on a successful trip: the respawn closes the
    /// old screen. On failure, close it explicitly unless a listener opened
    /// a replacement during removal.
    fn travel_destination_refused(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        dim: Dim,
        error: EnterFailure,
        retired_window: Option<i32>,
        menu_hold: &mut Option<super::lan_menus::MenuOpenHold>,
    ) {
        log::error!("could not open {}: {error}", dim.id());
        if let Some(hold) = menu_hold.take() {
            self.resume_menu_opens(lp, hold);
        }
        if let Some(container) = retired_window
            && let Some(host) = self.server.lan.as_mut()
            && super::native_menus::open_menu_of(host, &self.server.players, &lp.pl, conn).is_none()
        {
            host.hub
                .send_to(conn, &C::ContainerClose(play::ContainerClose { container }));
        }
    }

    /// Both PlayerList.respawn and an ordinary End exit use the same spawn search. Its
    /// chunks must load before either the replacement or the teleport moves the player.
    pub(in crate::game::server_side) fn queue_spawn_trip(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        action: SpawnAction,
    ) {
        if self.server.server_trips.iter().any(|t| {
            t.is(conn)
                && t.spawn_search
                    .as_ref()
                    .is_some_and(|search| matches!(search.action, SpawnAction::Replace { .. }))
        }) {
            return;
        }
        let Some(guest) = self.server.lan.as_ref().and_then(|h| h.hub.guest(conn)) else {
            return;
        };
        let Some(source) = Dim::try_from_id(&guest.dimension) else {
            log::error!("no spawn search: {} is not a level", guest.dimension);
            return;
        };
        let (Some(departure), Some(actor)) =
            (LevelId::loaded(lp, self, source), self.lock_actor(conn))
        else {
            log::warn!("no spawn search for connection {conn}: its level or record is gone");
            return;
        };
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let mode = players.mode_view(guest.player).expect(NO_RECORD);
        let config = if self.server.players.actor() == Some(guest.player) {
            lp.pl.respawn.live()
        } else {
            self.server
                .players
                .get(guest.player)
                .expect(NO_RECORD)
                .server
                .respawn
                .live()
        };
        let (dim, target, world_spawn, legacy_personal_point) = if let Some(c) = config {
            let [x, y, z] = c.pos.map(f64::from);
            (c.dim, Vec3::new(x + 0.5, y, z + 0.5), false, false)
        } else if let Some(spawn) = mode.spawn {
            (
                Dim::Overworld,
                spawn,
                false,
                matches!(action, SpawnAction::EndExit),
            )
        } else {
            let [x, y, z] = self.world_spawn_position();
            (
                self.world_spawn_level(),
                Vec3::new(x, y, z),
                self.common.level.world_spawn.is_some(),
                false,
            )
        };
        let arrival = match self.admit_respawn_route(lp, dim) {
            Ok(arrival) => arrival,
            Err(e) => {
                log::error!("could not open {} for player spawn search: {e}", dim.id());
                return;
            }
        };
        let searched = self.run_in_level(lp, arrival, |g, lp| {
            g.server.server_trips.retain(|t| !t.is(conn));
            let trip = Trip {
                spectator: None,
                arrival,
                departure,
                actor,
                conn,
                dim,
                source,
                target,
                end: false,
                entering: false,
                plan: None,
                vehicle: None,
                gateway: None,
                respawn: config,
                spawn_search: Some(SpawnTrip {
                    action,
                    waiting_for: None,
                    legacy_personal_point,
                }),
                world_spawn,
                missing: None,
                finder: None,
                placed: false,
                hold: false,
                left: None,
            };
            if (config.is_none() && !world_spawn && !legacy_personal_point)
                || g.trip_destination_ready(lp, &trip)
            {
                if let Some(pending) = g.resolve_spawn_trip(lp, trip, action) {
                    g.server.server_trips.push(pending);
                }
            } else {
                g.server.server_trips.push(trip);
            }
        });
        if let Err(e) = searched {
            log::error!(
                "could not enter {} for player spawn search: {e:?}",
                dim.id()
            );
        }
    }

    fn trip_destination_ready(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        trip: &Trip,
    ) -> bool {
        let (cx, cz) = Self::chunk_of(trip.target);
        (-2..=2).all(|dz| (-2..=2).all(|dx| lp.lv.streaming.is_lit(cx + dx, cz + dz)))
            && trip
                .spawn_search
                .as_ref()
                .and_then(|search| search.waiting_for)
                .is_none_or(|(x, z)| lp.lv.streaming.is_lit(x, z))
    }

    /// Resolves a spawn trip; the turn's level is `trip.dim` on entry and again on return.
    fn resolve_spawn_trip(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut trip: Trip,
        action: SpawnAction,
    ) -> Option<Trip> {
        let consume = matches!(action, SpawnAction::Replace { was_death: true });
        let legacy_personal_point = trip
            .spawn_search
            .as_ref()
            .is_some_and(|search| search.legacy_personal_point);
        let result = (|| -> sunrise_game_data::Result<Option<Trip>> {
            let mut missing_block = false;
            let own = if let Some(config) = trip.respawn {
                if let Some(found) = self.find_respawn_and_use(lp, config, consume)? {
                    Some(found)
                } else {
                    // TeleportTransition.missingRespawnBlock: search the world's spawn before
                    // placing the player, without an intermediate move into the config's level.
                    let [x, y, z] = self.world_spawn_position();
                    trip.dim = self.world_spawn_level();
                    trip.arrival = self.admit_respawn_route(lp, trip.dim)?;
                    trip.target = Vec3::new(x, y, z);
                    trip.respawn = None;
                    trip.missing = Some(config);
                    trip.world_spawn = self.common.level.world_spawn.is_some();
                    missing_block = true;
                    None
                }
            } else {
                None
            };
            let (at, yaw, pitch) = if let Some(found) = own {
                found
            } else {
                let landed = self
                    .run_in_level(lp, trip.arrival, |g, lp| {
                        if missing_block && trip.world_spawn && !g.trip_destination_ready(lp, &trip)
                        {
                            return None;
                        }
                        let landing = if legacy_personal_point {
                            g.end_exit_landing(lp, trip.target, &mut trip.finder)
                        } else if trip.world_spawn {
                            let suggestion = [trip.target.x, trip.target.y, trip.target.z]
                                .map(|v| v.floor() as i32);
                            g.search_spawn(lp, suggestion, &mut trip.finder)
                        } else {
                            Ok(trip.target)
                        };
                        match landing {
                            Ok(at) => {
                                let [yaw, pitch] = g.common.level.world_spawn_angle;
                                Some((at, yaw, pitch))
                            }
                            Err(chunk) => {
                                if let Some(search) = &mut trip.spawn_search {
                                    search.waiting_for = Some(chunk);
                                }
                                None
                            }
                        }
                    })
                    .map_err(EnterFailure::from)?;
                let Some(landed) = landed else {
                    return Ok(Some(trip));
                };
                landed
            };
            let found = Respawn {
                dim: trip.dim,
                at,
                yaw,
                pitch,
            };
            let outcome = self
                .run_in_level(lp, trip.departure, |g, lp| {
                    TransitScope::respawn(g, lp, &trip, action, found)
                })
                .map_err(EnterFailure::from)?;
            if let Err(RespawnStale { which }) = outcome {
                log::warn!("player spawn trip cancelled: its {which:?} changed");
            }
            Ok(None)
        })();
        match result {
            Ok(pending) => pending,
            Err(e) => {
                log::error!("could not resolve player spawn destination: {e}");
                None
            }
        }
    }

    /// `TheEndGatewayBlockEntity.getPortalPosition` and the teleport within
    /// the End (keeping the player's motion and look): straight to an exact
    /// exit, else once the destination has loaded around the player, who
    /// waits there (its exit is found among those blocks, or built).
    pub fn start_gateway_trip(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        gateway: [i32; 3],
    ) {
        let Some(i) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
        else {
            return;
        };
        let (Some(level), Some(actor)) = (
            LevelId::loaded(lp, self, lp.common.lv.dim()),
            self.lock_actor(conn),
        ) else {
            return;
        };
        let (job, destination) = self.gateway_job(lp, gateway);
        let at = [destination.x, destination.y, destination.z];
        // Relative.union(DELTA, ROTATION).
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.teleport_keeping_motion(
                i,
                at,
                &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
            );
        }
        if let GatewayJob::Known { exact: true, .. } = job {
            return;
        }
        self.server.server_trips.push(Trip {
            spectator: None,
            arrival: level,
            departure: level,
            actor,
            conn,
            dim: lp.common.lv.dim(),
            source: lp.common.lv.dim(),
            target: destination,
            end: false,
            entering: false,
            plan: None,
            vehicle: None,
            gateway: Some(job),
            respawn: None,
            spawn_search: None,
            world_spawn: false,
            missing: None,
            finder: None,
            placed: false,
            hold: false,
            left: None,
        });
    }

    /// The trips into the level in place whose destination has loaded
    /// around their target: the exit (the Nether portal found or built, the
    /// End platform, the Overworld's spawn column) and the teleport there.
    fn arrive_server_trips(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.follow_command_arrivals(lp);
        let mut k = 0;
        while k < self.server.server_trips.len() {
            let trip = &self.server.server_trips[k];
            let Some(host) = self.server.lan.as_ref() else {
                return;
            };
            let Some(i) = host.hub.guests.iter().position(|g| g.conn == trip.conn) else {
                // They left on the way.
                self.server.server_trips.remove(k);
                continue;
            };
            if self.resolve_lock(&trip.actor).is_none() {
                log::warn!(
                    "trip of connection {} cancelled: its actor changed",
                    trip.conn
                );
                self.server.server_trips.remove(k);
                continue;
            }
            if trip.holds_movement() {
                self.server.lan.as_mut().unwrap().hub.guests.update(i, |g| {
                    g.landing = true;
                    g.tp_held = true;
                });
            }
            if trip.dim != lp.common.lv.dim()
                || !self.trip_destination_ready(lp, trip)
                || trip
                    .gateway
                    .and_then(GatewayJob::source_chunk)
                    .is_some_and(|c| !lp.common.lv.world.chunks.contains_key(&c))
            {
                k += 1;
                continue;
            }
            let mut trip = self.server.server_trips.remove(k);
            if let Some(action) = trip.spawn_search.as_ref().map(|search| search.action) {
                if let Some(pending) = self.resolve_spawn_trip(lp, trip, action) {
                    self.server.server_trips.insert(k, pending);
                    k += 1;
                }
                continue;
            }
            if trip.placed {
                self.tell_mods_changed_dimension(lp, trip.conn, trip.left, trip.dim);
                continue;
            }
            // A portal's trip (`start_server_trip`): its client waits to land.
            let nether = trip.plan.is_some();
            let portal = trip.end || nether;
            self.resolve_arrivals(lp);
            let arrival_actor = trip.spectator.map(|player| ActorInLevel {
                player,
                level: trip.arrival,
            });
            let slot = arrival_actor.map_or(i, |actor| actor.resume_slot(lp, self, i));
            let Some((_, player)) =
                active_views(lp, self, arrival_actor.map(|actor| actor.level), slot)
            else {
                return;
            };
            let source_yaw = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
                .body_view(player.guest.player)
                .expect(NO_RECORD)
                .yaw;
            let (position, yaw) = if let Some(job) = trip.gateway {
                match self.resolve_gateway(lp, job, trip.target) {
                    Ok(at) => (at, source_yaw),
                    Err(e) => {
                        log::error!("End gateway exit: {e}");
                        (trip.target, source_yaw)
                    }
                }
            } else if trip.end {
                let entering = trip.entering;
                let guest_arrival = self.as_player(lp, trip.conn, |g, lp| {
                    g.end_arrival(lp, entering, trip.target, &mut trip.finder)
                });
                let arrival = match guest_arrival {
                    Some(arrival) => arrival,
                    None => self.end_arrival(lp, entering, trip.target, &mut trip.finder),
                };
                let slot = arrival_actor.map_or(i, |actor| actor.resume_slot(lp, self, i));
                match arrival {
                    Ok(Some((at, [turned, tilted]))) => {
                        // EndPortalBlock.getPortalDestination: PLACE_PORTAL_TICKET.
                        self.place_portal_ticket(lp, trip.arrival, Self::chunk_of(at));
                        if let Some(pitch) = tilted
                            && let Some(key) =
                                self.server.lan.as_ref().map(|h| h.hub.guests[slot].player)
                        {
                            let mut players = ServerPlayers::new(
                                &mut self.server.players,
                                &mut lp.common.pl,
                                &mut lp.pl,
                            );
                            *players.body_parts(key).expect(NO_RECORD).pitch = pitch;
                        }
                        (at, turned.unwrap_or(source_yaw))
                    }
                    Ok(None) => {
                        self.server.server_trips.insert(k, trip);
                        k += 1;
                        continue;
                    }
                    Err(e) => {
                        log::error!("End arrival: {e}");
                        (trip.target, source_yaw)
                    }
                }
            } else {
                let exit = trip
                    .plan
                    .as_ref()
                    .and_then(|plan| self.nether_exit_portal(lp, plan));
                match (trip.plan, exit) {
                    (Some(plan), Some(exit)) => {
                        let (at, rotation) = self.arrival(lp, &plan, exit);
                        (at, rotation)
                    }
                    _ if nether => (trip.target, 0.0),
                    _ => (trip.target, source_yaw),
                }
            };
            // The vehicle the player rode comes with it, and waits for it
            // where it arrives (`Entity.teleportCrossDimension` carries the
            // passengers).
            if let Some(vehicle) = trip.vehicle {
                let vehicle_yaw = if nether { source_yaw + yaw } else { yaw };
                let cause = if nether {
                    TravelCause::NetherPortal
                } else {
                    TravelCause::EndPortal
                };
                self.arrive_vehicle(
                    lp,
                    trip.departure,
                    trip.arrival,
                    vehicle,
                    position,
                    vehicle_yaw,
                    cause,
                    &[trip.conn],
                );
            }
            // Player.getDimensionChangingDelay.
            let slot = arrival_actor.map_or(i, |actor| actor.resume_slot(lp, self, i));
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            if !trip.hold
                && let Some(play) = self.server.players.by_conn_mut(host, trip.conn)
            {
                play.common.portal_player.cooldown = 10;
            }
            let at = position.components();
            if portal {
                use play::relative::{DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA, X_ROT, Y_ROT};
                let delta = DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA;
                let relatives = if nether {
                    delta | X_ROT | Y_ROT
                } else if trip.entering {
                    delta | X_ROT
                } else {
                    // The End exit uses the player's absolute respawn transition.
                    0
                };
                host.hub.land(
                    slot,
                    at,
                    yaw,
                    relatives,
                    &mut ServerPlayers::new(
                        &mut self.server.players,
                        &mut lp.common.pl,
                        &mut lp.pl,
                    ),
                );
            } else {
                let mut players =
                    ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
                let mut body = players
                    .body_parts(host.hub.guests[slot].player)
                    .expect(NO_RECORD);
                *body.yaw = yaw;
                if let Some(motion) = body.body.motion_mut() {
                    motion.yaw = yaw;
                    motion.position = position;
                }
                host.hub.teleport(slot, Some(at), &mut players);
            }
            self.tell_mods_changed_dimension(lp, trip.conn, trip.left, trip.dim);
        }
        self.release_held_arrivals();
    }

    /// Riders still on their way from `from` to `to` follow a vehicle whose transfer committed under the fresh wire id `new`, so a later drain boards them again.
    pub(in crate::game) fn follow_vehicle_transfer(
        &mut self,
        from: sunrise_sim::store::level_lifetime::LevelLifetime,
        to: sunrise_sim::store::level_lifetime::LevelLifetime,
        old: u32,
        new: u32,
    ) {
        let levels = &self.server.levels.0;
        for trip in &mut self.server.server_trips {
            if trip.vehicle == Some(old)
                && levels.lifetime_of_key(trip.departure.key) == Some(from)
                && levels.lifetime_of_key(trip.arrival.key) == Some(to)
            {
                trip.vehicle = Some(new);
            }
        }
    }

    /// The vehicle the player rode follows it to where it arrived, its riders boarding it again there (`Entity.teleportCrossDimension` carries the passengers); the mods were asked about it when the trips started.
    #[allow(clippy::too_many_arguments)]
    pub fn arrive_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        departure: LevelId,
        arrival: LevelId,
        id: u32,
        at: Vec3,
        yaw: f32,
        cause: TravelCause,
        riders: &[u32],
    ) {
        if arrival.residence(lp, self).is_none() {
            return;
        }
        let (Some(to), Some(vehicle)) = (
            self.server.levels.0.lifetime_of_key(arrival.key),
            mod_api::EntityId::new(id),
        ) else {
            return;
        };
        let Some(ServerTarget::Entity(entry)) = self.server_actors(lp).target(vehicle) else {
            return;
        };
        let root = ActorRef::Entity(vehicle);
        if entry.level == to.instance {
            // Another rider's trip already brought it: board it again here.
            let Some(epoch) = self.common.native_lifecycle.epoch() else {
                return;
            };
            for &conn in riders {
                let Some(rider) = self.guest_body_ref(lp, conn) else {
                    continue;
                };
                let vehicle = mod_api::EntityRef::new(epoch, vehicle, mod_api::Incarnation::ENTITY);
                if let Err(refusal) = self.entity_start_riding(lp, rider, vehicle, true) {
                    log::warn!("rider {conn} could not board its vehicle again: {refusal:?}");
                }
            }
            return;
        }
        if departure.residence(lp, self).is_none() {
            return;
        }
        let levels = &self.server.levels.0;
        let Some(from) = levels.lifetime_of_key(departure.key) else {
            return;
        };
        if entry.level != from.instance {
            return;
        }
        let ServerOccupant::Entity(key) = entry.occupant else {
            return;
        };
        let store = if lp.common.lv.store.lifetime() == from {
            &lp.common.lv.store
        } else {
            let Some(store) = levels
                .parked_stores()
                .find(|store| store.lifetime() == from)
            else {
                return;
            };
            store
        };
        let Some(base) = store.base(key).filter(|base| !base.is_removed()) else {
            return;
        };
        let pitch = base.pitch;
        let cart = kind_spec(base.kind).is_some_and(|spec| spec.family == Family::Cart);
        let carried = self.server.portals.carried_motion.remove(&id);
        // A boat or mob arrives still; a cart rolls on at the known motion it crossed with.
        let motion = ArrivalMotion::Set(if cart {
            crate::teleport_transition::cart_known_movement_with(
                carried.unwrap_or(Vec3::ZERO),
                self.minecart_improvements(),
            )
        } else {
            Vec3::ZERO
        });
        let effects = super::nether_portal::ArrivalEffects { motion };
        if !self
            .server
            .portals
            .note_asked(root, cause, Some(effects), riders)
        {
            return;
        }
        self.request_transfer(
            lp,
            TransferIntent {
                root,
                to,
                at: crate::teleport_transition::Transition::to_level(
                    at,
                    crate::teleport_transition::TeleportMotion::Stop,
                    Some([yaw, pitch]),
                ),
                cause: TransferCause::Portal,
            },
        );
    }

    /// Tells the mods of the teleports a command made inside a level, with
    /// each player's state swapped in: where the move has reached the hub.
    pub(in crate::game::server_side) fn flush_teleport_notes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        for note in std::mem::take(&mut self.server.teleport_notes) {
            let TeleportNote {
                conn,
                uuid,
                name,
                from,
                to,
                dimension,
            } = note;
            // In place when it is their turn already (as_player finds them swapped in).
            if self.server.players.actor_conn() == Some(conn) {
                self.native_player_teleported(lp, uuid, &name, from, to, &dimension);
            } else {
                self.as_player(lp, conn, |g, lp| {
                    g.native_player_teleported(lp, uuid, &name, from, to, &dimension);
                });
            }
        }
    }

    /// The players the command just run sends to another level
    /// (`ServerPlayer.teleport` from TeleportCommand): a Respawn packet
    /// keeping all data and the teleport, with no portal sound. The server
    /// leaves the body alone until the level has loaded around it.
    pub fn run_level_teleports(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.server.lan.is_none() {
            return;
        }
        for t in std::mem::take(&mut self.server.level_teleports) {
            self.apply_direct_level_teleport(lp, t);
        }
    }

    pub(in crate::game::server_side) fn apply_direct_level_teleport(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        teleport: LevelTeleport,
    ) -> TeleportOutcome {
        self.apply_level_teleport(lp, teleport, LevelTeleportKind::Direct)
    }

    fn apply_level_teleport(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: LevelTeleport,
        kind: LevelTeleportKind,
    ) -> TeleportOutcome {
        let transit = Transit {
            actor: t.actor,
            source: t.source,
            dest: t.dest,
        };
        let (source, dest_dim) = (t.source.key.dim, t.dest.key.dim);
        let applied = self.run_in_level(lp, t.source, |g, lp| {
            let mut scope = TransitScope::open(g, lp, transit)?;
            let conn = scope.conn();
            if let LevelTeleportKind::EndExit { missing } = kind {
                scope.call(|g, _| {
                    if let Some(host) = g.server.lan.as_mut() {
                        if missing {
                            host.hub.missing_respawn_block(conn);
                        }
                        if let Some(play) = g.server.players.by_conn_mut(host, conn) {
                            play.common.portal_player.cooldown = PLAYER_DELAY;
                        }
                    }
                });
                if source == dest_dim {
                    // ServerPlayer.teleport within a level applies the absolute destination
                    // and sends only the position packet (no Respawn or command notification).
                    let [x, y, z] = t.at;
                    scope.call(|g, lp| {
                        let _ = g.as_player(lp, conn, |g, lp| {
                            g.place_player_teleport_in_level(
                                lp,
                                Vec3::new(x, y, z),
                                t.rotation,
                                [false; 3],
                            )
                        });
                    });
                    return Ok(());
                }
                let ((), fresh) = scope.step(|g, lp, conn| {
                    let id = g
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .map(|guest| guest.entity_id as u32);
                    if id.is_some() {
                        g.eject_player_riders(lp, id);
                    }
                });
                fresh?;
            }
            let (retired_window, mut menu_hold) = if dest_dim != source {
                let ((window, hold), fresh) = scope.step(|g, lp, conn| {
                    let closed = g.guest_close_menus_for_travel(lp, conn);
                    g.drop_guest_hook(lp, conn);
                    closed
                });
                if let Err(stale) = fresh {
                    scope.call(|g, lp| g.resume_menu_opens(lp, hold));
                    return Err(stale);
                }
                (window, Some(hold))
            } else {
                (None, None)
            };
            let mut refused_home = None;
            let arrived = scope.arrive(|g, lp, conn, _| {
                let Some(i) = g.guest_index(conn) else {
                    if let Some(hold) = menu_hold.take() {
                        g.resume_menu_opens(lp, hold);
                    }
                    return;
                };
                // The hub moves the guest only where its body can be homed.
                refused_home = g
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| g.player_home_refusal(lp, host.hub.guests[i].player));
                if refused_home.is_some() {
                    return;
                }
                let ctx = server_ctx!(lp; g);
                let Some(host) = g.server.lan.as_mut() else {
                    if let Some(hold) = menu_hold.take() {
                        g.resume_menu_opens(lp, hold);
                    }
                    return;
                };
                let key = host.hub.guests[i].player;
                let viewer = host.hub.guests[i].incarnation();
                let (current_look, origin) = {
                    let players = ServerPlayersRef::new(&g.server.players, &lp.common.pl, &lp.pl);
                    let view = players.body_view(key).expect(NO_RECORD);
                    ([view.yaw, view.pitch], view.body.position())
                };
                let [yaw, pitch] = t.rotation.unwrap_or(current_look);
                let cooldown = g
                    .server
                    .players
                    .by_conn(host, conn)
                    .map_or(0, |p| p.common.portal_player.cooldown);
                let mut change = host.hub.begin_level_change(
                    i,
                    t.at,
                    yaw,
                    Some(pitch),
                    cooldown,
                    &ctx,
                    &mut ServerPlayers::new(&mut g.server.players, &mut lp.common.pl, &mut lp.pl),
                );
                change.keep_motion =
                    matches!(t.motion, crate::teleport_transition::TeleportMotion::Keep);
                // The destination Respawn packet is out: the hook's unwind waits until the server-side move commits.
                let heard = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    g.send_player_command_tree(lp, conn);
                }));
                let heard = match heard {
                    Err(payload) if g.resolve_lock(&t.actor) != Some(conn) => {
                        std::panic::resume_unwind(payload);
                    }
                    other => other,
                };
                let ctx = server_ctx!(lp; g);
                if let Some(host) = g.server.lan.as_mut() {
                    host.hub.finish_level_change(
                        i,
                        change,
                        false,
                        &ctx,
                        &mut ServerPlayers::new(
                            &mut g.server.players,
                            &mut lp.common.pl,
                            &mut lp.pl,
                        ),
                    );
                }
                g.rehome_moved_guest(lp, conn);
                g.remove_viewer_from_levels_except_kept_views(lp, conn, viewer, source.id());
                let seated = ServerPlayersRef::new(&g.server.players, &lp.common.pl, &lp.pl)
                    .current_player_body(key)
                    .zip(t.vehicle.and_then(mod_api::EntityId::new));
                if let Some((body, vehicle)) = seated {
                    let _ = g.start_riding_actor(
                        lp,
                        ActorRef::Player(body),
                        ActorRef::Entity(vehicle),
                        true,
                        super::ride_transitions::RideCause::Transfer,
                    );
                } else if t.vehicle.is_none() {
                    let _ = g.stop_player_riding(lp, key, true);
                }
                g.bind_player_attachments(lp, conn, false);
                if let Err(payload) = heard {
                    std::panic::resume_unwind(payload);
                }
                if let Some(hold) = menu_hold.take() {
                    g.resume_menu_opens(lp, hold);
                }
                match kind {
                    LevelTeleportKind::EndExit { .. } => {
                        g.as_player(lp, conn, |g, lp| {
                            g.trigger_dimension(lp, source, dest_dim, origin);
                            g.stop_active_item_use(lp);
                        });
                        g.tell_mods_changed_dimension(lp, conn, Some(source), dest_dim);
                    }
                    LevelTeleportKind::Direct => {
                        if let Some((uuid, name)) = g
                            .server
                            .lan
                            .as_ref()
                            .and_then(|host| host.hub.guest(conn))
                            .map(|player| (player.uuid, player.name.clone()))
                        {
                            g.as_player(lp, conn, |g, lp| {
                                g.trigger_dimension(lp, source, dest_dim, origin);
                                g.native_player_teleported(
                                    lp,
                                    uuid,
                                    &name,
                                    origin,
                                    t.at,
                                    dest_dim.id(),
                                );
                            });
                        }
                        // `ServerPlayer.teleport` has already placed the player in `dest_dim`;
                        // fire `player_changed_dimension` now (just like `EndExit` above) so
                        // consecutive direct cross-dimension teleports in one tick never lose
                        // the first transition when `self.server.server_trips.retain` replaces the trip.
                        g.tell_mods_changed_dimension(lp, conn, Some(source), dest_dim);
                        g.server.server_trips.retain(|trip| !trip.is(conn));
                        g.server.server_trips.push(Trip {
                            spectator: None,
                            arrival: t.dest,
                            departure: t.source,
                            actor: t.actor,
                            conn,
                            dim: dest_dim,
                            source,
                            target: Vec3::new(t.at[0], t.at[1], t.at[2]),
                            end: false,
                            entering: false,
                            plan: None,
                            // A command teleports the player alone: it is not a
                            // passenger any more (`ServerPlayer.teleport`).
                            vehicle: None,
                            gateway: None,
                            respawn: None,
                            spawn_search: None,
                            world_spawn: false,
                            missing: None,
                            finder: None,
                            placed: true,
                            // The body does not tick until arrival. Letting it leave the destination before
                            // its chunks load can strand this trip and freeze its damage cooldown indefinitely.
                            hold: true,
                            left: None,
                        });
                    }
                }
            });
            let refused = match arrived {
                Ok(()) => refused_home.map(home_refused),
                Err(ArrivalRefused::Entry(e)) => Some(e.into()),
                Err(ArrivalRefused::Stale(stale)) => {
                    if let Some(hold) = menu_hold.take() {
                        scope.call(|g, lp| g.resume_menu_opens(lp, hold));
                    }
                    return Err(stale);
                }
            };
            if let Some(e) = refused {
                scope.call(|g, lp| {
                    g.travel_destination_refused(
                        lp,
                        conn,
                        dest_dim,
                        e,
                        retired_window,
                        &mut menu_hold,
                    );
                });
            }
            Ok(())
        });
        match applied {
            Ok(Ok(())) => TeleportOutcome::Applied,
            Ok(Err(stale)) => {
                log::warn!("level teleport dropped: its {:?} changed", stale.which);
                TeleportOutcome::Stale(stale)
            }
            Err(e) => {
                log::error!("could not enter {}: {e:?}", source.id());
                TeleportOutcome::Stale(RespawnStale {
                    which: StaleWhich::Source,
                })
            }
        }
    }

    /// The End exit of a resolved spawn trip: the same teleport a command makes, with the End exit's own order.
    pub(in crate::game) fn apply_end_exit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        trip: &Trip,
        found: Respawn,
    ) {
        let Some(conn) = self.resolve_lock(trip.actor()) else {
            return;
        };
        let legacy_personal_point = trip
            .spawn_search
            .as_ref()
            .is_some_and(|search| search.legacy_personal_point);
        // EndPortalBlock returns DO_NOTHING; ServerPlayer.teleport sees only this
        // resolved transition, including when the saved block was missing.
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let here = self.server.lan.as_ref().is_some_and(|host| {
            host.hub.guest(conn).is_some_and(|guest| {
                host.hub.here(lp.lv.hub_level(), guest)
                    && players
                        .body_view(guest.player)
                        .is_some_and(|b| !b.death.dead)
            })
        });
        if !here || !self.server_player_travel_allowed(lp, conn, found.dim, TravelCause::EndPortal)
        {
            return;
        }
        let Some(teleport) = self.level_teleport(
            lp,
            conn,
            trip.arrival(),
            [found.at.x, found.at.y, found.at.z],
            (!legacy_personal_point).then_some([found.yaw, found.pitch]),
            crate::teleport_transition::TeleportMotion::Stop,
            None,
        ) else {
            log::warn!("End exit dropped: its player or level is gone");
            return;
        };
        self.apply_level_teleport(
            lp,
            teleport,
            LevelTeleportKind::EndExit {
                missing: trip.missing().is_some(),
            },
        );
    }

    /// `native_player_changed_dimension` for a guest who has ended a move
    /// from the level `left` to the one in place, `to`, with their state
    /// swapped in so that the helpers reach them. Nothing is heard when they
    /// did not leave a level, or ended where they started.
    pub(in crate::game::server_side) fn tell_mods_changed_dimension(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        left: Option<Dim>,
        to: Dim,
    ) {
        let Some(from) = left.filter(|from| *from != to) else {
            return;
        };
        let Some((uuid, name)) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        self.as_player(lp, conn, |g, lp| {
            g.native_player_changed_dimension(lp, uuid, &name, from.id(), to.id());
        });
    }

    /// The hub's view of the server for packets sent outside its own tick.
    #[cfg(any(test, feature = "test-support"))]
    pub fn server_ctx<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
    ) -> TickCtx<'a> {
        self.server_ctx_and_players(lp).0
    }

    /// Disjoint `TickCtx` and `Players` borrows for tests driving hub methods directly.
    #[cfg(any(test, feature = "test-support"))]
    pub fn server_ctx_and_players<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
    ) -> (TickCtx<'a>, &'a mut crate::game::server_side::Players) {
        let spawn = self.world_spawn_position();
        let clock_rate = self.network_clock_rate();
        (
            TickCtx {
                level: lp.lv.hub_level(),
                sea_level: lp
                    .common
                    .lv
                    .end
                    .locator()
                    .map_or(63, |terrain| terrain.sea_level()),
                world: &mut lp.common.lv.world,
                next_entity: &mut self.server.next_entity,
                game_time: self.common.level_data.game_time,
                spawn,
                spawn_angle: self.common.level.world_spawn_angle,
                spawn_dimension: sunrise_gameplay_common::game::Dim::of_world_spawn(
                    &self.common.level,
                )
                .id(),
                difficulty: i32::from(self.common.ui.difficulty),
                difficulty_locked: self.common.level.difficulty_locked,
                clock_rate,
                tick_rate: self.common.clock.rate(),
                tick_frozen: self.common.clock.frozen(),
                tick_steps: self.common.clock.step_state(),
                collision: Some(self.common.collision),
                border: &lp.common.lv.border,
                streaming: Some(&lp.lv.streaming),
                ticking: Some(lp.lv.chunk_ticking.tickets.levels()),
            },
            &mut self.server.players,
        )
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod credits_respawn_tests {
    use sunrise_gameplay_common::game::server_side::server_travel::credits_respawn_tests::ANCHOR;

    use sunrise_level::chunk::Chunk;
    use sunrise_world::registry::BlockStateId;

    pub fn light_spawn_chunks(
        _game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        for x in -2..=2 {
            for z in -2..=2 {
                lp.lv
                    .streaming
                    .insert_remote(&mut lp.common.lv.world, Chunk::empty(x, z));
            }
        }
    }

    pub fn charge_anchor(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> BlockStateId {
        let registry = game.pack.assets.registry;
        let id = registry.default_state("minecraft:respawn_anchor").unwrap();
        let mut value = registry.state(id).unwrap().clone();
        value.properties.insert("charges".into(), "1".into());
        let charged = registry.resolve(&value).unwrap();
        let [x, y, z] = ANCHOR;
        lp.common.lv.world.set(x, y, z, charged).unwrap();
        charged
    }
}

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

impl crate::game::ServerGame<'_> {
    /// Fixtures: build an exact `LevelTeleport` for `conn` to `dim` by locking the actor and admitting `dim`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_level_teleport(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        dim: Dim,
        at: [f64; 3],
        rotation: Option<[f32; 2]>,
        motion: crate::teleport_transition::TeleportMotion,
        vehicle: Option<u32>,
    ) -> LevelTeleport {
        let actor = self.lock_actor(conn).expect("fixture guest actor locked");
        let source_dim = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .and_then(|g| Dim::try_from_id(&g.dimension))
            .unwrap_or_else(|| lp.common.lv.dim());
        let source = LevelId::loaded(lp, self, source_dim).expect("fixture source level loaded");
        let dest = self.test_admit_dim(lp, dim);
        LevelTeleport {
            actor,
            source,
            dest,
            at,
            rotation,
            motion,
            vehicle,
        }
    }
}
use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;
