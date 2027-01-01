//! Dispatch each configuring connection on the server's ordinary tick.
use crate::game::server_side::{
    ServerTurn,
    admission::{LevelChoice, SavedDim, SavedLevelField, SavedUse},
    level_life::LevelLife,
    levels::{
        LevelId,
        level_parts::{LevelAt, PartsMiss},
    },
};
use mod_api::{
    __private::{
        ConfigurationTaskOutcome, ConfigurationTaskRegistration, configuration_task_context,
    },
    ConfigurationConnection, ConfigurationTaskError, PayloadBytes, PayloadId,
};
use std::{
    cell::RefCell,
    io,
    rc::{Rc, Weak},
    sync::Arc,
};
use sunrise_gameplay_common::game::{Dim, transactions::LevelKey};
use sunrise_sim::{
    lan::{
        Lan, NetConfig,
        configuration_tasks::{
            ConfigurationRequest, Configured, LevelInstance, PreparedSpawn, Session, SpawnLevel,
            SpawnTask,
        },
        data::SyncData,
        playerdata,
        track::ConnIncarnation,
    },
    ticket_levels::{PLAYER_SPAWN_RADIUS, SpawnLease, SpawnTicketKind},
};

pub(in crate::game::server_side) fn start(sync: Arc<SyncData>, net: NetConfig) -> io::Result<Lan> {
    Lan::start_with_spawn_preparation(sync, net)
}

thread_local! {
    static UNSETTLED: RefCell<Vec<(LevelKey, SpawnLease)>> = const { RefCell::new(Vec::new()) };
}

/// Why a hold is settled; `Placed` turns the lease into the row's regular placement timeout, and the others drop only this hold's lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum TicketSettlement {
    Placed,
    Disconnected,
    Retried,
    #[allow(dead_code)]
    RetiredWithLevel,
}

/// What settling a hold did to the level's ticket table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum TicketOutcome {
    NothingHeld,
    HandedOff,
    Released,
    RetiredWithLevel,
    Unreachable(PartsMiss),
}

/// A prepared join's own lease on a chunk ticket in one exact level. Settled exactly once; never dropped unsettled.
#[must_use]
pub(in crate::game) struct SpawnTicketHold {
    level: LevelKey,
    watch: Weak<LevelLife>,
    held: Option<SpawnLease>,
    settled: bool,
}

impl SpawnTicketHold {
    /// A hold on `level`'s lifetime that holds no ticket yet.
    pub(in crate::game) fn on(
        game: &crate::game::ServerGame<'_>,
        level: LevelKey,
    ) -> Result<Self, PartsMiss> {
        let life = game.server.levels.0.life(level).ok_or(PartsMiss::Retired)?;
        Ok(Self {
            level,
            watch: Rc::downgrade(life),
            held: None,
            settled: false,
        })
    }

    /// Adds or refreshes the ticket in the exact level under this hold's lease; an earlier row is left to expire.
    pub(in crate::game) fn hold(
        &mut self,
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        chunk: (i32, i32),
        kind: SpawnTicketKind,
    ) -> Result<(), PartsMiss> {
        let parts = game
            .server
            .levels
            .0
            .physical_parts_mut(lp, LevelAt::Watched(&self.watch))?;
        let lease = parts
            .server
            .chunk_ticking
            .tickets
            .hold_spawn(self.held, chunk, kind);
        self.held = Some(lease);
        Ok(())
    }

    /// Callback-free: a retired level takes its ticket table with it.
    pub(in crate::game) fn settle(
        mut self,
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        why: TicketSettlement,
    ) -> TicketOutcome {
        self.settled = true;
        let Some(lease) = self.held.take() else {
            return TicketOutcome::NothingHeld;
        };
        if why == TicketSettlement::RetiredWithLevel {
            return TicketOutcome::RetiredWithLevel;
        }
        match game
            .server
            .levels
            .0
            .physical_parts_mut(lp, LevelAt::Watched(&self.watch))
        {
            Ok(parts) => {
                let tickets = &mut parts.server.chunk_ticking.tickets;
                if why == TicketSettlement::Placed {
                    tickets.hand_off_spawn(lease);
                    TicketOutcome::HandedOff
                } else {
                    tickets.release_spawn(lease);
                    TicketOutcome::Released
                }
            }
            Err(PartsMiss::Retired) => TicketOutcome::RetiredWithLevel,
            Err(miss) => {
                log::error!(
                    "spawn ticket {:?} of {:?} cannot be settled: {miss:?}",
                    lease.chunk(),
                    self.level.dim
                );
                TicketOutcome::Unreachable(miss)
            }
        }
    }
}

impl Drop for SpawnTicketHold {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        log::error!(
            "a spawn ticket of {:?} was dropped unsettled; it is released at the next configuration tick",
            self.level.dim
        );
        if let Some(held) = self.held {
            UNSETTLED.with(|queue| queue.borrow_mut().push((self.level, held)));
        }
    }
}

/// A prepared join, keyed by its connection's incarnation; it owns the spawn ticket until it settles.
pub(in crate::game) struct JoinContinuation {
    pub(in crate::game) conn: ConnIncarnation,
    pub(in crate::game) player: u128,
    pub(in crate::game) level: SpawnLevel,
    pub(in crate::game) ticket: SpawnTicketHold,
}

/// The storage lifetime a prepared spawn names; `None` when its dimension is unknown.
pub(in crate::game) fn spawn_level_key(level: SpawnLevel) -> Option<LevelKey> {
    Dim::try_from_id(level.id).map(|dim| LevelKey {
        dim,
        instance: level.instance.get(),
    })
}

impl crate::game::ServerGame<'_> {
    fn configuration_callback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        session: &Arc<Session>,
        callback: impl FnOnce(
            &mut Self,
            &mut crate::game::server_side::ServerTurn,
        ) -> Result<Option<usize>, String>,
    ) -> bool {
        let (result, commit) = self.storage_scope(lp, |game, lp, _| {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(game, lp)))
                    .unwrap_or_else(|_| Err("Configuration task callback panicked".into()));
            let commit =
                result.is_ok() && !session.closed() && !matches!(session.result(), Some(Err(_)));
            ((result, commit), commit)
        });
        let ordinal = match result {
            Ok(ordinal) => ordinal,
            Err(reason) => {
                session.fail(reason);
                return false;
            }
        };
        if commit && let Some(ordinal) = ordinal {
            session.finish_current(ordinal);
        }
        commit
    }
    pub(in crate::game::server_side) fn tick_lan_configuration_tasks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        requests: Vec<ConfigurationRequest>,
    ) -> Option<()> {
        self.release_unsettled_tickets(lp);
        for request in requests {
            if request.session.closed() {
                continue;
            }
            self.server
                .lan
                .as_mut()?
                .hub
                .lan
                .configuration_tasks
                .insert(&request);
            let mut registration = ConfigurationTaskRegistration::default();
            if !mod_api::__private::listened(mod_api::HookId::RegisterConfigurationTasks)
                || self.configuration_callback(lp, &request.session, |game, lp| {
                    game.native_register_configuration_tasks(
                        lp,
                        request.connection,
                        request.player,
                        &request.name,
                        &mut registration,
                    );
                    registration
                        .failure()
                        .map_or(Ok(None), |error| Err(error.to_owned()))
                })
            {
                self.server
                    .lan
                    .as_mut()?
                    .hub
                    .lan
                    .configuration_tasks
                    .register(request.connection, registration.into_tasks());
            }
        }
        let mut after = None;
        while let Some((connection, session)) = self
            .server
            .lan
            .as_ref()?
            .hub
            .lan
            .configuration_tasks
            .next_session(after)
        {
            after = Some(connection);
            if session.closed() {
                let incarnation = self
                    .server
                    .lan
                    .as_ref()?
                    .hub
                    .lan
                    .configuration_tasks
                    .conn_incarnation(connection);
                let retired = self
                    .server
                    .lan
                    .as_mut()?
                    .hub
                    .lan
                    .configuration_tasks
                    .remove(connection);
                drop(retired);
                if let Some(conn) = incarnation {
                    self.settle_join(lp, conn, TicketSettlement::Disconnected);
                }
                continue;
            }
            loop {
                let (completed, turn) = session.turn();
                if let Some(ordinal) = completed {
                    let retired = self
                        .server
                        .lan
                        .as_mut()?
                        .hub
                        .lan
                        .configuration_tasks
                        .take_task(connection, ordinal);
                    drop(retired);
                }
                let Some(turn) = turn else { break };
                let Some(mut task) = self
                    .server
                    .lan
                    .as_mut()?
                    .hub
                    .lan
                    .configuration_tasks
                    .take_task(connection, turn.ordinal)
                else {
                    break;
                };
                // No map borrow or session lock survives extraction. The callback
                // can use the Host (including this session) and its transaction.
                let commit = self.configuration_callback(lp, &session, |game, lp| {
                    let call = if turn.start {
                        "ConfigurationTask::start"
                    } else {
                        "ConfigurationTask::tick"
                    };
                    if !task.owner.is_enabled() {
                        return Ok(Some(turn.ordinal));
                    }
                    let mut outcome = ConfigurationTaskOutcome::Pending;
                    let mut context = configuration_task_context(connection, &mut outcome);
                    task.call(call, |task| {
                        if turn.start {
                            task.start(
                                &mut crate::game::server_side::ServerAt {
                                    g: &mut *game,
                                    lp: &mut *lp,
                                },
                                &mut context,
                            );
                        } else {
                            task.tick(
                                &mut crate::game::server_side::ServerAt {
                                    g: &mut *game,
                                    lp: &mut *lp,
                                },
                                &mut context,
                            );
                        }
                    })?;
                    match outcome {
                        ConfigurationTaskOutcome::Pending => Ok(None),
                        ConfigurationTaskOutcome::Finish => Ok(Some(turn.ordinal)),
                        ConfigurationTaskOutcome::Fail(reason) => Err(reason),
                    }
                });
                let mut task = Some(task);
                if commit {
                    self.server
                        .lan
                        .as_mut()?
                        .hub
                        .lan
                        .configuration_tasks
                        .restore_task(connection, &session, turn.ordinal, &mut task);
                }
                drop(task);
                // Only a committed start can immediately open the next turn.
                if !turn.start || !commit || !session.finished() {
                    break;
                }
            }
            if let Some(task) = session.take_spawn() {
                let Some(conn) = session.conn() else {
                    session.fail("The configuration session has no connection incarnation");
                    continue;
                };
                match self.tick_prepare_spawn(lp, conn, task) {
                    Ok(task) => session.advance_spawn(task),
                    Err(error) => {
                        self.settle_join(lp, conn, TicketSettlement::Disconnected);
                        session.fail(error);
                    }
                }
            }
        }
        Some(())
    }

    /// Settles and forgets the join `conn` holds; nothing happens when it holds none.
    pub(in crate::game) fn settle_join(
        &mut self,
        lp: &mut ServerTurn,
        conn: ConnIncarnation,
        why: TicketSettlement,
    ) -> Option<TicketOutcome> {
        let continuation = self.server.pending_joins.remove(&conn)?;
        Some(continuation.ticket.settle(self, lp, why))
    }

    /// Releases the tickets of holds that were dropped without settling.
    fn release_unsettled_tickets(&mut self, lp: &mut ServerTurn) {
        let pending = UNSETTLED.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
        for (level, lease) in pending {
            let Some(watch) = self.server.levels.0.life(level).map(Rc::downgrade) else {
                continue;
            };
            if let Ok(parts) = self
                .server
                .levels
                .0
                .physical_parts_mut(lp, LevelAt::Watched(&watch))
            {
                parts.server.chunk_ticking.tickets.release_spawn(lease);
            }
        }
    }

    fn spawn_level_current(&self, lp: &ServerTurn, level: SpawnLevel) -> bool {
        spawn_level_key(level).is_some_and(|key| {
            self.server.levels.0.level_instance(&lp.common.lv, key.dim) == Some(key.instance)
        }) && self.server.levels.0.runtime.generation_of(level.id) == level.generation
    }

    /// The saved level, else the Overworld when the server cannot provide it (`PlayerList.placeNewPlayer`).
    fn admit_join_level(
        &mut self,
        lp: &mut ServerTurn,
        saved: Option<SavedDim>,
    ) -> Result<LevelId, String> {
        if let Some(saved) = saved {
            match self.admit_level(lp, LevelChoice::saved(saved, SavedUse::JoinConfig)) {
                Ok(id) => return Ok(id),
                Err(error) => {
                    log::warn!(
                        "Unknown respawn dimension ({error}), preparing spawn in the Overworld"
                    )
                }
            }
        }
        self.admit_level(lp, LevelChoice::join_fallback())
            .map_err(|e| e.to_string())
    }

    /// The fresh join decision: admits the level, stores the continuation under `conn`, and names the first task.
    fn join_decision(
        &mut self,
        lp: &mut ServerTurn,
        conn: ConnIncarnation,
        player: u128,
    ) -> Result<SpawnTask, String> {
        let host = self.server.lan.as_ref().ok_or("Server closed")?;
        let shapes = host.hub.config.levels.clone();
        let owner = host
            .owner
            .as_ref()
            .filter(|o| o.uuid == player)
            .and_then(|o| o.saved.as_deref());
        let root = self.server.session.0.root().map_err(|e| e.to_string())?;
        let saved =
            playerdata::saved_position_checked(root, player, owner).map_err(|e| e.to_string())?;
        let chosen = saved
            .dimension
            .as_deref()
            .into_iter()
            .chain(self.common.level.world_spawn_dimension.as_deref())
            .find(|id| shapes.has(id))
            .and_then(|id| SavedDim::decode(SavedLevelField::decoded(id)));
        let id = self.admit_join_level(lp, chosen)?;
        let key = id.key;
        let dimension = key.dim.id();
        let level = SpawnLevel {
            id: dimension,
            generation: self.server.levels.0.runtime.generation_of(dimension),
            instance: LevelInstance::new(key.instance)
                .ok_or("The admitted level has no instance")?,
        };
        let rotation = saved
            .rotation
            .unwrap_or(self.common.level.world_spawn_angle);
        let mut ticket = SpawnTicketHold::on(self, key).map_err(|miss| format!("{miss:?}"))?;
        let task = if let Some(position) = saved.position {
            let prepared = PreparedSpawn {
                level,
                position,
                rotation,
            };
            ticket
                .hold(self, lp, prepared.chunk(), SpawnTicketKind::Player)
                .map_err(|miss| format!("{} is not open: {miss:?}", key.dim.id()))?;
            SpawnTask::Load(prepared)
        } else {
            SpawnTask::Find {
                level,
                suggestion: self.world_spawn_position().map(|v| v.floor() as i32),
                rotation,
                finder: None,
            }
        };
        let replaced = self.server.pending_joins.insert(
            conn,
            JoinContinuation {
                conn,
                player,
                level,
                ticket,
            },
        );
        if let Some(old) = replaced {
            old.ticket.settle(self, lp, TicketSettlement::Retried);
        }
        Ok(task)
    }

    /// Settles the stale continuation and re-runs the join decision under the same incarnation.
    fn retry_join(
        &mut self,
        lp: &mut ServerTurn,
        conn: ConnIncarnation,
    ) -> Result<SpawnTask, String> {
        let old = self
            .server
            .pending_joins
            .remove(&conn)
            .ok_or("The join has no continuation")?;
        log::warn!(
            "Join level {} closed before placement, preparing a fresh spawn",
            old.level.id
        );
        debug_assert_eq!(
            old.conn, conn,
            "a continuation sits under its own incarnation"
        );
        let player = old.player;
        old.ticket.settle(self, lp, TicketSettlement::Retried);
        self.join_decision(lp, conn, player)
    }

    /// Revalidate on the game thread, even when the level was lost between
    /// sending FinishConfiguration and seeing its acknowledgement.
    pub(in crate::game::server_side) fn acknowledged_spawn(
        &mut self,
        lp: &mut ServerTurn,
        configured: &Configured,
    ) -> Option<Result<Option<PreparedSpawn>, String>> {
        let session = configured.session();
        if let Some(spawn) = session.prepared_spawn()
            && !self.spawn_level_current(lp, spawn.level)
        {
            let retried = match session.conn() {
                Some(conn) => self.retry_join(lp, conn),
                None => Err("The configuration session has no connection incarnation".into()),
            };
            match retried {
                Ok(task) => session.advance_spawn(task),
                Err(error) => session.fail(error),
            }
        }
        session
            .result()
            .map(|r| r.map(|()| session.prepared_spawn()))
    }

    /// `PrepareSpawnTask`: resolve the place before play, load its FULL square,
    /// then refresh the ticket while the client acknowledges configuration.
    fn tick_prepare_spawn(
        &mut self,
        lp: &mut ServerTurn,
        conn: ConnIncarnation,
        task: SpawnTask,
    ) -> Result<SpawnTask, String> {
        let task = match task {
            SpawnTask::Start(player) => match self.join_decision(lp, conn, player)? {
                loaded @ SpawnTask::Load(_) => return Ok(loaded),
                task => task,
            },
            task => task,
        };
        let level = match &task {
            SpawnTask::Find { level, .. } => *level,
            SpawnTask::Load(p) | SpawnTask::Ready(p) => p.level,
            SpawnTask::Start(_) => unreachable!(),
        };
        if !self.spawn_level_current(lp, level) {
            return self.retry_join(lp, conn);
        }
        let key = spawn_level_key(level).ok_or("The prepared level is unknown")?;
        let mut continuation = self
            .server
            .pending_joins
            .remove(&conn)
            .ok_or("The join has no continuation")?;
        let stepped = self.in_level_key(lp, key, |g, lp| -> Result<SpawnTask, String> {
            let ticket = &mut continuation.ticket;
            let missed = |miss: PartsMiss| format!("{} is not open: {miss:?}", key.dim.id());
            Ok(match task {
                SpawnTask::Find {
                    level,
                    suggestion,
                    rotation,
                    mut finder,
                } => match g.search_spawn(lp, suggestion, &mut finder) {
                    Ok(feet) => {
                        let prepared = PreparedSpawn {
                            level,
                            position: [feet.x, feet.y, feet.z],
                            rotation,
                        };
                        ticket
                            .hold(g, lp, prepared.chunk(), SpawnTicketKind::Player)
                            .map_err(missed)?;
                        SpawnTask::Load(prepared)
                    }
                    Err(chunk) => {
                        ticket
                            .hold(g, lp, chunk, SpawnTicketKind::Search)
                            .map_err(missed)?;
                        SpawnTask::Find {
                            level,
                            suggestion,
                            rotation,
                            finder,
                        }
                    }
                },
                SpawnTask::Load(prepared) => {
                    if spawn_area_full(&lp.common.lv.world, prepared.chunk(), PLAYER_SPAWN_RADIUS) {
                        // Hand off the pending load range to a fresh Ready ticket.
                        ticket
                            .hold(g, lp, prepared.chunk(), SpawnTicketKind::Player)
                            .map_err(missed)?;
                        SpawnTask::Ready(prepared)
                    } else {
                        SpawnTask::Load(prepared)
                    }
                }
                SpawnTask::Ready(prepared) => {
                    ticket
                        .hold(g, lp, prepared.chunk(), SpawnTicketKind::Player)
                        .map_err(missed)?;
                    SpawnTask::Ready(prepared)
                }
                SpawnTask::Start(_) => unreachable!(),
            })
        });
        match stepped {
            Ok(Ok(task)) => {
                self.server.pending_joins.insert(conn, continuation);
                Ok(task)
            }
            Ok(Err(error)) => {
                continuation
                    .ticket
                    .settle(self, lp, TicketSettlement::Disconnected);
                Err(error)
            }
            Err(error) => {
                continuation
                    .ticket
                    .settle(self, lp, TicketSettlement::Disconnected);
                Err(error.to_string())
            }
        }
    }

    pub(in crate::game::server_side) fn tick_spawn_tickets(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        running: bool,
        notify: bool,
    ) {
        if lp.lv.chunk_ticking.tickets.spawn_areas().next().is_some() {
            // ServerChunkCache.tick doesn't purge in a frozen level, nor
            // does pause-when-empty tick the cache (it only polls chunk work).
            if running {
                let streaming = &lp.lv.streaming;
                lp.lv
                    .chunk_ticking
                    .tickets
                    .tick_spawn(|center| streaming.chunk_ready_for_saving(center));
            }
            self.rebuild_chunk_tickets(lp, notify);
        }
    }

    pub(in crate::game) fn configuration_session(
        &self,
        connection: ConfigurationConnection,
    ) -> Option<&Arc<Session>> {
        self.server
            .lan
            .as_ref()?
            .hub
            .lan
            .configuration_tasks
            .get(connection)
    }
    pub(in crate::game) fn configuration_has_channel(
        &self,
        connection: ConfigurationConnection,
        channel: &PayloadId,
    ) -> bool {
        self.configuration_session(connection)
            .is_some_and(|session| session.has_channel(channel))
    }
    pub(in crate::game) fn configuration_send_payload(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        connection: ConfigurationConnection,
        channel: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<(), ConfigurationTaskError> {
        let (endpoint, epoch) = self
            .configuration_session(connection)
            .ok_or(ConfigurationTaskError::Disconnected)?
            .payload_target()?;
        self.queue_payload(lp, endpoint, epoch, channel, bytes)
            .map(|_| ())
            .map_err(ConfigurationTaskError::Payload)
    }
}

/// `ServerChunkCache.addTicketAndLoadWithRadius`: every chunk, including the corners, is FULL.
fn spawn_area_full(world: &sunrise_level::world::World, (cx, cz): (i32, i32), radius: i32) -> bool {
    (-radius..=radius).all(|z| {
        (-radius..=radius).all(|x| {
            world
                .chunks
                .get(&(cx + x, cz + z))
                .is_some_and(|chunk| chunk.lit)
        })
    })
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::payload_transport::PayloadTransportGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_level::{chunk::Chunk, world::World};
    use sunrise_world::registry::BlockStateId;

    #[test]
    fn spawn_is_not_ready_until_the_last_corner_is_full() {
        let mut world = World::new(BlockStateId(0), 0);
        let center = (8, -6);
        let corner = (5, -9);
        for z in -9..=-3 {
            for x in 5..=11 {
                if (x, z) != corner {
                    let mut column = Chunk::empty(x, z);
                    column.lit = true;
                    world.chunks.insert((x, z), Arc::new(column));
                }
            }
        }
        assert!(!spawn_area_full(&world, center, PLAYER_SPAWN_RADIUS));
        let mut column = Chunk::empty(corner.0, corner.1);
        column.lit = false;
        world.chunks.insert(corner, Arc::new(column));
        assert!(!spawn_area_full(&world, center, PLAYER_SPAWN_RADIUS));
        Arc::make_mut(world.chunks.get_mut(&corner).unwrap()).lit = true;
        assert!(spawn_area_full(&world, center, PLAYER_SPAWN_RADIUS));
    }
}
