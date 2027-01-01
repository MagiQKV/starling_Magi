//! The server's run/stop boundary, shared by integrated and dedicated servers.

use super::levels::{RetainedLevel, RetainedShutdown, StopOutcome};
use crate::game::ServerGame;
use std::panic::{AssertUnwindSafe, catch_unwind};
use sunrise_game_data::Result;

#[cfg(test)]
pub(in crate::game) mod interrupted_turn_tests;

pub(in crate::game) use sunrise_gameplay::crash_save::CrashSave;

pub enum ServerRunOutcome {
    /// Startup succeeded and the run stopped normally.
    Orderly,
    /// The dedicated server failed to bind its listener.
    FailedInit(std::io::Error),
}

impl ServerGame<'_> {
    /// `MinecraftServer.runServer`'s finally: once startup begins, every exit
    /// stops and saves the server, including a failed init or tick.
    pub fn run_server_lifecycle(
        &mut self,
        dedicated: bool,
        run: impl FnOnce(&mut Self) -> Result<ServerRunOutcome>,
    ) -> Result<()> {
        let run = catch_unwind(AssertUnwindSafe(|| run(self)));
        let crashed = run.is_err();
        let (orderly, result) = match run {
            Ok(Ok(ServerRunOutcome::Orderly)) => (true, Ok(())),
            Ok(Ok(ServerRunOutcome::FailedInit(error))) => {
                let message = format!("Failed to initialize server: {error}");
                log::error!("{message}");
                (false, Err(message.into()))
            }
            Ok(Err(error)) => (false, Err(error)),
            Err(payload) => {
                let message = super::dedicated::panic_message(payload.as_ref());
                log::error!("The server thread panicked: {message}");
                if let Err(crash_payload) = catch_unwind(AssertUnwindSafe(|| {
                    self.with_turn(|g, lp| g.prepare_server_crash(lp));
                })) {
                    log::error!(
                        "Preparing server crash save panicked: {}",
                        super::dedicated::panic_message(crash_payload.as_ref())
                    );
                }
                (
                    false,
                    Err(format!("the server thread panicked: {message}").into()),
                )
            }
        };
        let shutdown = match catch_unwind(AssertUnwindSafe(|| {
            self.with_turn(|g, lp| g.shutdown_started_server(lp, dedicated, crashed, orderly))
        })) {
            Ok(shutdown) => shutdown,
            Err(payload) => {
                let message = shutdown_panic(payload.as_ref());
                log::error!("{message}");
                if let Some(mut parked) = self.server.levels.0.take_shutdown() {
                    parked.failure.get_or_insert_with(|| message.clone());
                    self.server.session.0.set_retained_shutdown(true);
                    self.server.levels.0.park_shutdown(parked);
                } else if self.server.world_adopted
                    || self.server.levels.0.has_loaded_levels()
                    || self.server.session.0.locked()
                {
                    self.stop_serving();
                    self.stop_network_transport();
                    self.native_lifecycle.begin_close();
                    self.server.session.0.set_retained_shutdown(true);
                    self.server.levels.0.park_shutdown(RetainedShutdown {
                        levels: Vec::new(),
                        dedicated,
                        failure: Some(message.clone()),
                    });
                }
                Err(message.into())
            }
        };
        let shutdown = self.settle_retained_shutdown(shutdown);
        result.and(shutdown)
    }

    /// Vanilla's nested `stopServer` finally: a listener panic still reaches
    /// cleanup, storage release and `server_stopped`, and the error is kept.
    fn shutdown_started_server(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dedicated: bool,
        crashed: bool,
        orderly: bool,
    ) -> Result<()> {
        // There will be no next server tick; do not keep logs for another world.
        sunrise_level::logging::stop_tap();
        let mut failure = None;
        self.exclude_interrupted_players(lp, crashed, |m| log::warn!("{m}"));
        self.native_lifecycle.begin_close();
        if orderly {
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
                self.native_server_stopping(lp, dedicated)
            })) {
                remember_shutdown(&mut failure, shutdown_panic(payload.as_ref()).into());
            }
            self.exclude_interrupted_players(lp, crashed, |m| log::warn!("{m}"));
        }
        match catch_unwind(AssertUnwindSafe(|| {
            if dedicated {
                self.stop_dedicated(lp, crashed)
            } else {
                self.stop_integrated(lp, crashed)
            }
        })) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                log::error!("Exception stopping the server: {error}");
                failure.get_or_insert(error);
            }
            Err(payload) => {
                remember_shutdown(&mut failure, shutdown_panic(payload.as_ref()).into());
            }
        }
        // A shutdown parked for open levels runs its final callbacks when it finishes.
        if !self.server.levels.0.has_parked_shutdown() {
            self.run_stopped_callbacks(lp, dedicated, &mut failure);
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// The crash entry's part of the decision: the interrupted players are excluded (see
    /// [`Self::exclude_interrupted_players`]); a lost hub also says players are not saved.
    fn prepare_server_crash(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.exclude_interrupted_players(lp, true, |message| log::warn!("{message}"));
    }

    /// The one decision of a crash save, shared by the dedicated server, single player's server
    /// thread and the stop path, which applies it again after each shutdown callback panic it
    /// catches, before players are saved (#2704).
    ///
    /// A player's turn counts as interrupted when it is recorded (`Players::mark_fault`: the turn
    /// helpers record the player on the way out of a panic, which also restores the outer
    /// player and clears the acting marker), when a swap that is still open displaces them, or
    /// when they are still swapped in as the acting player. Such a player is not saved: their
    /// last saved file, stats and advancements stay, for the half-done turn can hold an item
    /// taken but not yet placed. The player stays online (`placed`), so their logout still
    /// fires; only the saves read the exclusion. When that is the single-player owner, or the hub is lost
    /// (`crashed` and no hub, or an interrupted turn and no hub), `level.dat` is written without
    /// a new player file, keeping a legacy `Data.Player`.
    pub fn exclude_interrupted_players(
        &mut self,
        _lp: &mut crate::game::server_side::ServerTurn,
        crashed: bool,
        warn: impl Fn(&str),
    ) {
        let mut conns: Vec<u32> = self.server.players.faulted_conns().collect();
        conns.extend(self.server.players.stack_conns());
        conns.extend(self.server.players.actor_conn());
        conns.sort_unstable();
        conns.dedup();
        self.server
            .crash_save
            .note_acting(self.server.players.actor_conn().is_some());
        if self.server.players.console_faulted && !self.server.crash_save.keep_owner_file {
            self.server.crash_save.keep_owner_file = true;
            warn(
                "The panic interrupted the console player's action: that player keeps the last saved file",
            );
        }
        let Some(host) = self.server.lan.as_mut() else {
            if (crashed || !conns.is_empty()) && self.server.crash_save.lose_hub() {
                warn(
                    "The panic interrupted the network tick: players are not saved, only the world",
                );
            }
            return;
        };
        for conn in conns {
            let owner = host.owner.as_ref().map(|o| o.uuid);
            let Some((name, is_owner)) = host.hub.guests.update_connection(conn, |guest| {
                (
                    guest.placed.then(|| guest.name.clone()),
                    Some(guest.uuid) == owner,
                )
            }) else {
                continue;
            };
            if is_owner {
                self.server.crash_save.keep_owner_file = true;
            }
            if let Some(name) = name
                && self.server.crash_save.exclude(conn)
            {
                warn(&format!(
                    "The panic interrupted a player's turn ({name}): that player keeps the last saved file"
                ));
            }
        }
    }

    /// Complete teardown even if freeing beds or the final save fails. A failed
    /// open must never overwrite a world the server did not successfully adopt.
    /// The session lock is not that marker: it is installed before the prepared
    /// level, so tag reads work, and a save in that gap would write the placeholder.
    pub fn finish_server_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dedicated: bool,
        crashed: bool,
    ) -> Result<()> {
        let before = lp.lv.save.0.record_save_failures();
        // 1. Network admission and published-state teardown (`getConnection().stop()`).
        self.stop_serving();
        self.stop_network_transport();

        // 2. Player save & removal (`PlayerList.saveAll`, `PlayerList.removeAll`).
        let mut result: Result<()> = Ok(());
        if dedicated && self.server.lan.is_some() {
            crate::game::server_side::dedicated::log("INFO", "Saving players");
        }
        // An unwound action can leave frames open; settle each before any player or world save.
        let mut settlement_failed = false;
        while !self.common.transactions.is_empty() {
            let open = self.common.transactions.len();
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
                self.abort_abandoned_transactions(lp, open - 1);
            })) {
                settlement_failed = true;
                if result.is_ok() {
                    result = Err(shutdown_panic(payload.as_ref()).into());
                }
            }
            if self.common.transactions.len() >= open {
                break;
            }
        }
        let unsettled = settlement_failed
            || !self.common.transactions.is_empty()
            || !self.common.transactions.committing.is_empty();
        if unsettled {
            log::error!("Sunrise: a transaction did not settle at server stop; nothing is saved");
            if result.is_ok() {
                result = Err("a transaction did not settle at server stop".into());
            }
        }
        self.exclude_interrupted_players(lp, crashed, |m| log::warn!("{m}"));
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| self.native_players_leaving(lp)))
            && result.is_ok()
        {
            result = Err(shutdown_panic(payload.as_ref()).into());
        }
        self.exclude_interrupted_players(lp, crashed, |m| log::warn!("{m}"));
        if !crashed
            && !dedicated
            && let Err(payload) =
                catch_unwind(AssertUnwindSafe(|| self.award_leave_game_to_all(lp)))
            && result.is_ok()
        {
            result = Err(shutdown_panic(payload.as_ref()).into());
        }
        match catch_unwind(AssertUnwindSafe(|| {
            if crashed {
                Ok(())
            } else {
                self.free_player_beds(lp)
            }
        })) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                if result.is_ok() {
                    result = Err(error);
                }
            }
            Err(payload) => {
                if result.is_ok() {
                    result = Err(shutdown_panic(payload.as_ref()).into());
                }
            }
        }
        // `free_player_beds` can enter another level and trigger callbacks before
        // players are written.
        self.exclude_interrupted_players(lp, crashed, |m| log::warn!("{m}"));
        let save_started = if unsettled {
            Err("a transaction did not settle at server stop".into())
        } else if self.server.world_adopted
            && self.server.session.0.locked()
            && mod_api::__private::enabled_listened(mod_api::HookId::WorldSaveStart)
        {
            let started = match catch_unwind(AssertUnwindSafe(|| self.begin_world_save(lp, true))) {
                Ok(started) => started,
                Err(payload) => Err(shutdown_panic(payload.as_ref()).into()),
            };
            self.exclude_interrupted_players(lp, crashed, |m| log::warn!("{m}"));
            started
        } else {
            Ok(())
        };
        let owner_saved = match catch_unwind(AssertUnwindSafe(|| {
            !unsettled && self.save_leaving_guests(lp)
        })) {
            Ok(saved) => saved,
            Err(payload) => {
                if result.is_ok() {
                    result = Err(shutdown_panic(payload.as_ref()).into());
                }
                false
            }
        };
        self.exclude_interrupted_players(lp, crashed, |m| log::warn!("{m}"));
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| self.lan_disconnect(lp, false)))
            && result.is_ok()
        {
            result = Err(shutdown_panic(payload.as_ref()).into());
        }

        let save_world = self.server.world_adopted && self.server.session.0.locked();
        if dedicated && save_world && save_started.is_ok() {
            crate::game::server_side::dedicated::log("INFO", "Saving worlds");
        }
        let saved = match save_started {
            Err(error) => Err(error),
            Ok(()) => match catch_unwind(AssertUnwindSafe(|| {
                if save_world {
                    // PlayerList already saved the live owner; the shell is not a player.
                    self.save_world_after_players(lp, owner_saved)
                } else {
                    Ok(())
                }
            })) {
                Ok(result) => result,
                Err(payload) => Err(shutdown_panic(payload.as_ref()).into()),
            },
        };
        let save_ok = saved.is_ok();
        let failed = lp.lv.save.0.record_save_failures() - before;
        if crashed && failed != 0 {
            log::warn!(
                "Partial save during crash shutdown: {failed} chunk records could not be saved"
            );
        }
        if dedicated && save_world && save_ok {
            self.log_saved_levels(lp);
        }
        result = result.and(saved);

        // Every level reaches its terminal state whether or not the world save succeeded; each one is contained apart.
        let mut retained: Vec<super::levels::RetainedLevel> = Vec::new();
        if self.server.world_adopted || self.server.levels.0.has_loaded_levels() {
            self.server
                .leases
                .reconcile_leaks(&mut self.server.levels.0);
            let outcome = self.stop_all_levels(lp);
            let failure = if outcome.retained.is_empty() {
                outcome.failure()
            } else {
                outcome.panic.as_ref().map(|text| shutdown_text(text))
            };
            if let Some(failure) = failure
                && result.is_ok()
            {
                result = Err(failure.into());
            }
            retained = outcome.retained;
        }
        // The players' files finish with their callbacks while the world is still locked.
        if let Err(payload) =
            catch_unwind(AssertUnwindSafe(|| self.finish_player_autosaves(lp, true)))
            && result.is_ok()
        {
            result = Err(shutdown_panic(payload.as_ref()).into());
        }
        if !retained.is_empty() {
            return self.park_retained_shutdown(retained, dedicated, result);
        }
        self.finish_world_teardown(lp, result)
    }

    /// Stop over every level, contained: a panic is the outcome's, never the caller's.
    fn stop_all_levels(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> StopOutcome {
        match catch_unwind(AssertUnwindSafe(|| self.stop_levels(lp))) {
            Ok(outcome) => outcome,
            Err(payload) => StopOutcome {
                panic: Some(super::dedicated::panic_message(payload.as_ref())),
                retained: Vec::new(),
            },
        }
    }

    /// The world, its owner and its final callbacks stay as they are while levels hold work: the shutdown waits beside them for `resume_shutdown`.
    fn park_retained_shutdown(
        &mut self,
        retained: Vec<RetainedLevel>,
        dedicated: bool,
        result: Result<()>,
    ) -> Result<()> {
        let levels: Vec<String> = retained.iter().map(ToString::to_string).collect();
        let text = format!(
            "the world session stays open for levels that still hold work: {}",
            levels.join("; ")
        );
        log::error!("{text}");
        self.server.session.0.set_retained_shutdown(true);
        self.server.levels.0.park_shutdown(RetainedShutdown {
            levels: retained,
            dedicated,
            failure: result.err().map(|error| error.to_string()),
        });
        Err(Box::new(ShutdownRetained(text)))
    }

    pub fn has_retained_shutdown(&self) -> bool {
        self.server.levels.0.has_parked_shutdown()
    }

    fn drive_shutdown_blockers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        failure: &mut Option<String>,
    ) -> bool {
        let released = self
            .server
            .leases
            .reconcile_leaks(&mut self.server.levels.0);
        let mut settled_tx = 0usize;
        while !self.common.transactions.is_empty() {
            let open = self.common.transactions.len();
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
                self.abort_abandoned_transactions(lp, open - 1);
            })) {
                failure.get_or_insert_with(|| shutdown_panic(payload.as_ref()));
            }
            let after = self.common.transactions.len();
            if after >= open {
                break;
            }
            settled_tx += open - after;
        }
        if let Err(payload) =
            catch_unwind(AssertUnwindSafe(|| self.finish_player_autosaves(lp, true)))
        {
            failure.get_or_insert_with(|| shutdown_panic(payload.as_ref()));
        }
        released > 0 || settled_tx > 0
    }

    /// Runs the shutdown's stop again over the levels it left open; once none is left it finishes the world teardown and the final callbacks.
    pub fn resume_shutdown(&mut self) -> Resumed {
        let Some(parked) = self.server.levels.0.take_shutdown() else {
            return Resumed::Idle;
        };
        let mut parked = Some(parked);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            self.with_turn(|g, lp| {
                let mut failure = parked.as_ref().and_then(|saved| saved.failure.clone());
                let drove = g.drive_shutdown_blockers(lp, &mut failure);
                let outcome = g.stop_all_levels(lp);
                if let Some(text) = &outcome.panic {
                    failure.get_or_insert_with(|| shutdown_text(text));
                }
                if !outcome.retained.is_empty() {
                    let saved = parked.take().expect("parked shutdown is present");
                    let progressed = drove || outcome.retained != saved.levels;
                    g.server.session.0.set_retained_shutdown(true);
                    g.server.levels.0.park_shutdown(RetainedShutdown {
                        levels: outcome.retained,
                        failure,
                        ..saved
                    });
                    return Resumed::Open { progressed };
                }
                g.server.session.0.set_retained_shutdown(false);
                let dedicated = parked.as_ref().is_some_and(|saved| saved.dedicated);
                let result = failure.map_or(Ok(()), |text| Err(text.into()));
                let mut failure = g.finish_world_teardown(lp, result).err();
                g.run_stopped_callbacks(lp, dedicated, &mut failure);
                parked = None;
                Resumed::Done(failure.map_or(Ok(()), Err))
            })
        }));
        match outcome {
            Ok(resumed) => resumed,
            Err(payload) => {
                let message = shutdown_panic(payload.as_ref());
                log::error!("resuming retained shutdown panicked: {message}");
                if let Some(mut saved) = parked.or_else(|| self.server.levels.0.take_shutdown()) {
                    saved.failure.get_or_insert_with(|| message.clone());
                    self.server.session.0.set_retained_shutdown(true);
                    self.server.levels.0.park_shutdown(saved);
                }
                Resumed::Faulted(message)
            }
        }
    }

    /// Resumes the parked shutdown until it finishes or a pass settles nothing; the server stays here, owned, until then.
    pub(in crate::game) fn settle_retained_shutdown(&mut self, result: Result<()>) -> Result<()> {
        let retained_only = result
            .as_ref()
            .err()
            .is_some_and(|error| error.downcast_ref::<ShutdownRetained>().is_some());
        loop {
            match self.resume_shutdown() {
                Resumed::Idle => return result,
                Resumed::Done(done) if retained_only => return done,
                Resumed::Done(done) => return result.and(done),
                Resumed::Open { progressed: true } => {}
                Resumed::Open { progressed: false } => {
                    log::error!(
                        "the server shutdown cannot finish: no level settled in the last pass"
                    );
                    return result;
                }
                Resumed::Faulted(message) => {
                    log::error!("the server shutdown recovery faulted: {message}");
                    return if retained_only {
                        Err(message.into())
                    } else {
                        result
                    };
                }
            }
        }
    }

    /// The final world teardown: the world epoch and per-world state retire, publications clear and the session lock is let go.
    fn finish_world_teardown(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut result: Result<()>,
    ) -> Result<()> {
        let mut retained: Vec<super::levels::RetainedLevel> = Vec::new();
        // The session retires even when a save or close fails, unless a level still holds work it owes.
        match catch_unwind(AssertUnwindSafe(|| self.server_lifecycle_world_closed(lp))) {
            Ok(kept) => {
                for level in kept {
                    if !retained.iter().any(|seen| seen.dim == level.dim) {
                        retained.push(level);
                    }
                }
            }
            Err(payload) => {
                if result.is_ok() {
                    result = Err(shutdown_panic(payload.as_ref()).into());
                }
            }
        }
        self.server.players.clear_faults();
        self.server.crash_save = Default::default();
        // Clear world maps and publications even if startup failed after publishing them.
        if let Some(rest) = self.common.res.rest.get() {
            rest.behaviours.set_block_maps(None);
            rest.behaviours.monster_room_mobs().publish(None);
        }
        super::cauldron_interactions::clear();
        if retained.is_empty() {
            if let Err(error) = self.finish_close_world_server()
                && result.is_ok()
            {
                result = Err(error);
            }
        } else {
            self.server.session.0.set_retained_shutdown(true);
            if result.is_ok() {
                let levels: Vec<String> = retained.iter().map(ToString::to_string).collect();
                result = Err(format!(
                    "the world session stays open for levels that still hold work: {}",
                    levels.join("; ")
                )
                .into());
            }
        }
        result
    }

    /// `ServerStoppedEvent`, then the world's SYNCED configs unload, each contained apart; the first failure is kept.
    fn run_stopped_callbacks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dedicated: bool,
        failure: &mut Option<Box<dyn std::error::Error>>,
    ) {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
            self.native_server_stopped(lp, dedicated)
        })) {
            remember_shutdown(failure, shutdown_panic(payload.as_ref()).into());
        }
        // ServerLifecycleHooks.handleServerStopped posts the event before
        // unloading the world's SYNCED configs, even on a failed run.
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| self.native_configs_server_stop(lp)))
        {
            remember_shutdown(failure, shutdown_panic(payload.as_ref()).into());
        }
    }
}

/// How far a resumed shutdown got.
pub enum Resumed {
    /// No shutdown waits.
    Idle,
    /// Levels still hold work; `progressed` is whether this pass changed which.
    Open { progressed: bool },
    /// The recovery turn panicked; any parked shutdown stays retained on the server.
    Faulted(String),
    /// Teardown and the final callbacks ran.
    Done(Result<()>),
}

/// The error of a shutdown that parked itself for levels that still hold work.
#[derive(Debug)]
struct ShutdownRetained(String);

impl std::fmt::Display for ShutdownRetained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ShutdownRetained {}

fn shutdown_text(text: &str) -> String {
    format!("the server shutdown panicked: {text}")
}

fn shutdown_panic(payload: &(dyn std::any::Any + Send)) -> String {
    shutdown_text(&super::dedicated::panic_message(payload))
}

fn remember_shutdown(
    failure: &mut Option<Box<dyn std::error::Error>>,
    error: Box<dyn std::error::Error>,
) {
    log::error!("{error}");
    failure.get_or_insert(error);
}
