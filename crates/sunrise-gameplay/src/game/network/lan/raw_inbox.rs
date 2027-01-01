//! Reborrow live world state after a turn that ran outside the Hub.
use super::*;
use sunrise_gameplay_common::game::Dim;

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn resume_raw_inbox(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hub: &mut Hub,
        spawn: [f64; 3],
    ) -> Vec<HostEvent> {
        // Raw transactions finished above. Reborrow current world state only
        // now; no callback captures a TickCtx or an as_player world swap.
        let clock_rate = self.network_clock_rate();
        let mut ctx = TickCtx {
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
            spawn_dimension: sunrise_gameplay_common::game::Dim::of_world_spawn(&self.common.level)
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
        };
        hub.drain_packets(
            &mut ctx,
            &mut self.server.players,
            lp.common.lv.store.riding(),
        )
    }
}

impl crate::game::ServerGame<'_> {
    /// Runs raw turns until the hub pauses; the turn is at the level it started in when this returns.
    pub(in crate::game::server_side) fn drain_raw_turns(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        host: LanHost,
        events: Vec<HostEvent>,
        spawn: [f64; 3],
    ) -> Option<LanHost> {
        let source = lp.common.lv.dim();
        let (mut back, mut moved) = self.raw_turns_in_level(lp, host, Some(events), spawn, source);
        loop {
            let host = back?;
            let Some(next) = moved else {
                return Some(host);
            };
            if next == source {
                (back, moved) = self.raw_turns_in_level(lp, host, None, spawn, source);
                continue;
            }
            // The teleport has already opened its destination.
            let Some(id) = crate::game::server_side::levels::LevelId::loaded(lp, self, next) else {
                log::error!("could not reopen {}", next.id());
                self.server.lan = Some(host);
                return None;
            };
            // The hub waits in `server.lan` so a refused entry keeps it.
            self.server.lan = Some(host);
            let scoped = self.run_in_level(lp, id, |g, lp| {
                let host = g
                    .server
                    .lan
                    .take()
                    .expect("the hub was placed for the scope");
                let other_spawn = g.world_spawn_position();
                let (host, moved) = g.raw_turns_in_level(lp, host, None, other_spawn, source);
                g.server.lan = host;
                moved
            });
            match scoped {
                Ok(next_move) => {
                    back = self.server.lan.take();
                    moved = next_move;
                }
                Err(error) => {
                    log::error!("could not reopen {}: {error}", next.id());
                    return None;
                }
            }
        }
    }

    /// One level's raw turns: the hub back, and the level to resume in when the packets moved it.
    fn raw_turns_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut host: LanHost,
        mut events: Option<Vec<HostEvent>>,
        spawn: [f64; 3],
        source: Dim,
    ) -> (Option<LanHost>, Option<Dim>) {
        if events.is_none() {
            let mut solids = std::mem::take(&mut host.hub.move_solids);
            self.fill_move_solids(lp, &mut solids, !host.hub.guests.is_empty());
            host.hub.move_solids = solids;
        }
        loop {
            let events = match events.take() {
                Some(events) => events,
                None => {
                    if !host.hub.packets_paused() {
                        return (Some(host), None);
                    }
                    sunrise_level::spans::time("lan_drain", || {
                        self.resume_raw_inbox(lp, &mut host.hub, spawn)
                    })
                }
            };
            let back = sunrise_level::spans::time("lan_events", || {
                self.lan_process_events(lp, host, events, spawn)
            });
            let Some(back) = back else {
                return (None, None);
            };
            host = back;
            // Nothing a turn queued in this level may be flushed in another's scope.
            if self.has_pending_guest_effects() {
                self.server.lan = Some(host);
                self.flush_guest_connection_effects(lp);
                let Some(back) = self.server.lan.take() else {
                    return (None, None);
                };
                host = back;
            }
            let next = match host.hub.packet_resume_dimension() {
                None => source,
                Some(id) => match Dim::try_from_id(id) {
                    Some(next) => next,
                    None => {
                        log::error!("a packet resumes in {id}, which is not a level of this world");
                        return (Some(host), None);
                    }
                },
            };
            if next != lp.common.lv.dim() {
                return (Some(host), Some(next));
            }
        }
    }
}
