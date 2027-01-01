//! The view pass (#3716): a level that only viewed `Loaded` areas name is not ticked, but its
//! chunks are loaded, generated and sent to the players whose clients view it.
//!
//! After the ticked levels, `tick_server` runs a pass for each such level: it enters the level,
//! rebuilds `Streaming.extra` (`lan_update_streaming`, where the areas are added: no `tick_lan`
//! runs here to call it), collects the finished columns (`update_world`), postprocesses them as
//! vanilla does before a chunk is sent (`postprocess_chunks`: what it schedules waits for a tick),
//! then runs only the hub's viewed-level sending, with the level's entities as they stand for its
//! viewers to track. Nothing ticks there: no block, fluid, scheduled or random ticks, no
//! entities, no weather cycle, no level tick hooks and no player work. Its time is the server's,
//! as in 26.3, where no level but the Overworld runs a clock of its own: the exact entry gives it
//! the clocks as they are, and its viewers get its game time every 20 ticks. A level whose last
//! area was withdrawn keeps its passes, with no ticket, until its chunks were forgotten and it was
//! closed on the clients.
use super::Dim;
use crate::game::server_side::lan_entities::LiveWorld;
use crate::game::server_side::players::ServerPlayers;
use sunrise_game_data::Result;
use sunrise_sim::lan::entity::TrackPhase;
use sunrise_sim::lan::hub::{StorePass, TickCtx};

impl crate::game::ServerGame<'_> {
    /// What the players' viewed areas ask of level `dim`: None for nothing, else whether one of
    /// them ticks.
    pub fn viewed_level(&self, dim: Dim) -> Option<bool> {
        self.server.lan.as_ref()?.hub.viewed_level(dim.id())
    }

    /// Whether level `dim` needs a view pass when it is not ticked: areas name it, or a client
    /// still holds chunks of it whose linger, forgets and `close` are not done.
    pub fn needs_view_pass(&self, dim: Dim) -> bool {
        self.viewed_level(dim).is_some()
            || self
                .server
                .lan
                .as_ref()
                .is_some_and(|h| h.hub.viewed_open(dim.id()))
    }

    /// A chunk pass for each idle level held by a view or a spawn preparation ticket.
    pub(in crate::game::server_side) fn run_view_passes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ticked: &[Dim],
        running: bool,
    ) -> Result<()> {
        let viewed: Vec<Dim> = Dim::all()
            .into_iter()
            .filter(|d| {
                !ticked.contains(d)
                    && (self.needs_view_pass(*d)
                        || self.has_spawn_tickets(lp, *d)
                        || self.has_async_chunk_requests(*d))
            })
            .collect();
        for dim in viewed {
            let Some(level) = crate::game::server_side::levels::LevelId::loaded(lp, self, dim)
            else {
                continue;
            };
            let _span = sunrise_level::spans::guard("view_pass");
            self.run_in_level(lp, level, |g, lp| -> Result<()> {
                g.share_spawn_conditions(lp);
                g.update_dedicated_streaming(lp);
                g.lan_update_streaming(lp);
                // This is not a level tick: rebuilding its loading levels tells no listeners.
                g.tick_spawn_tickets(lp, running, false);
                g.server_update_world(lp);
                // `LevelChunk.postProcessGeneration` runs before a chunk is sent, ticked or not.
                g.postprocess_chunks(lp)?;
                // Incremental changes broadcast before block entity loads; whole columns wait for `view_pass_send` (#6142).
                if g.needs_view_pass(dim)
                    && let Some(host) = g.server.lan.as_mut()
                {
                    host.hub
                        .viewed_broadcast_incremental(lp.lv.hub_level(), &mut lp.common.lv.world);
                }
                // Attaching a loaded block entity publishes it even when this level has no entity ticks.
                g.fire_pending_block_entity_loads(lp);
                if g.needs_view_pass(dim) {
                    g.view_pass_send(lp);
                }
                Ok(())
            })
            .map_err(|e| format!("view pass of {} not entered: {e:?}", dim.id()))??;
        }
        Ok(())
    }

    /// The hub's viewed-level sending for the level in place, without its tick: its arrivals admitted (`addEntity`, see `lan/mod.rs`), then a visibility-only pass, as no `tick` (see `lan/entity/source.rs`) sends its entities' changes.
    fn view_pass_send(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.lan_flush_tracking(lp);
        let viewed = self.view_pass_viewed(lp);
        let phase = TrackPhase::VisibilityOnly;
        let spawn = self.world_spawn_position();
        let clock_rate = self.network_clock_rate();
        let sea_level = lp
            .common
            .lv
            .end
            .locator()
            .map_or(63, |terrain| terrain.sea_level());
        let Some(rest) = lp.common.lv.store.level_at_rest() else {
            return;
        };
        let inputs = if viewed {
            self.lan_live_inputs(lp)
        } else {
            None
        };
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let mut ctx = TickCtx {
            level: lp.lv.hub_level(),
            sea_level,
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
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let live = match inputs {
            Some(inputs) => {
                let (order, stream, io) = lp.common.lv.store.split_for_k9_pass(&rest);
                let mut live = LiveWorld::new(io, &mut lp.common.lv.bodies, inputs);
                let pass = StorePass {
                    order,
                    stream,
                    rest: &rest,
                    world: &mut live,
                };
                host.hub
                    .viewed_pass_in_store(&mut ctx, Some(pass), phase, &mut players);
                Some(live)
            }
            None => {
                host.hub
                    .viewed_pass_in_store(&mut ctx, None, phase, &mut players);
                None
            }
        };
        if let Some(live) = live {
            self.lan_finish_live(live);
        }
    }

    /// Whether some client views the level in place, with the host's own rider noted for the pass.
    fn view_pass_viewed(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> bool {
        if !self
            .server
            .lan
            .as_ref()
            .is_some_and(|h| h.hub.viewed_here(lp.lv.hub_level()))
        {
            return false;
        }
        let console_rider = self.console_rider_body(lp);
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        host.hub.console_rider = console_rider;
        true
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use sunrise_gameplay_common::game::server_side::view_pass::tests::sent;

    use super::*;
    use sunrise_protocol::packets::play::Clientbound as C;

    /// Opens the world to the network with one player in the Overworld whose client, of revision
    /// 3, views 2 levels; its packets.
    pub fn host_a_viewer(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> std::sync::mpsc::Receiver<sunrise_sim::lan::Out> {
        host_with_viewer(game, lp, || {
            let (tx, rx) = std::sync::mpsc::channel();
            (
                sunrise_sim::lan::PlayerSender::new(tx, std::sync::Arc::default()),
                rx,
            )
        })
    }

    pub fn host_with_viewer<T>(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        make_sender: impl FnOnce() -> (sunrise_sim::lan::PlayerSender, T),
    ) -> T {
        use sunrise_sim::lan::{Joined, NetConfig, guest::Guest, hub::HubConfig};
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "view-pass-test".into(), 2)
        };
        let settings = crate::game::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        };
        let hub = HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            allow_flight: false,
            seed: 0,
            max_players: 2,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        game.lan_host(lp, settings, net, hub).unwrap();
        let (mut sender, receive) = make_sender();
        // Revision 3, still served, names a viewed level by its Login index: the Overworld 0, the
        // Nether 2.
        sender.viewed_levels = sunrise_protocol::viewed_levels::Answer {
            revision: sunrise_protocol::viewed_levels::REVISION_3,
            max_levels: 2,
        };
        let joined = Joined {
            conn: 2,
            uuid: 2,
            name: "Viewer".into(),
            properties: Vec::new(),
            info: sunrise_protocol::packets::configuration::ClientInformation::new(2),
            brand: "sunrise".into(),
            sender,
            latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        };
        game.server.next_entity += 1;
        let mut guest = Guest::new(
            sunrise_sim::lan::TestSlab::new().alloc(),
            joined,
            game.server.next_entity as i32,
            [0.5, 80.0, 0.5],
            0,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.dimension = Dim::Overworld.id().into();
        guest.max_unacknowledged = 1000;
        guest.player = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: guest.conn,
                uuid: guest.uuid,
                entity_id: guest.entity_id,
                fake: guest.is_fake(),
                name: guest.name.as_str().into(),
            },
        )
        .unwrap();
        game.server
            .players
            .get_mut(guest.player)
            .unwrap()
            .body_parts()
            .seed([0.5, 80.0, 0.5]);
        let hub = &mut game.server.lan.as_mut().unwrap().hub;
        // Its client was told at Login the levels the server has now.
        guest.viewed.logged_in_with(hub.level_keys());
        hub.guests.push(guest, &mut game.server.players);
        receive
    }

    /// Summons `entity` in the Nether, at chunk (40, 40) above its bedrock roof, and gives its id.
    pub fn summon_in_the_nether(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: &str,
    ) -> i32 {
        game.set_root_dim(lp, Dim::Nether).unwrap();
        game.set_allow_commands(true);
        assert!(game.run_command(lp, &format!("summon {entity} 648.5 130 648.5")));
        let (key, _) = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.kind.id == entity)
            .unwrap();
        lp.common.lv.store.base(key).unwrap().id.get() as i32
    }

    /// The viewer, a server player.
    pub fn viewer<'h>(game: &'h crate::game::ServerGame<'_>) -> &'h sunrise_sim::lan::guest::Guest {
        let hub = &game.server.lan.as_ref().unwrap().hub;
        hub.guests.iter().find(|g| g.uuid == 2).unwrap()
    }

    /// Sends the viewer (connection 2) into level `dim` at `at`, as `/tp` into another level
    /// does (`ServerPlayer.teleport(TeleportTransition)`).
    pub fn travel(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
        at: [f64; 3],
    ) {
        let dest = game
            .admit_level(
                lp,
                crate::game::server_side::admission::LevelChoice::fixture(dim),
            )
            .expect("fixture level");
        let teleport = game
            .level_teleport(
                lp,
                2,
                dest,
                at,
                None,
                crate::teleport_transition::TeleportMotion::Stop,
                None,
            )
            .expect("the viewer is placed");
        game.server.level_teleports.push(teleport);
        game.run_level_teleports(lp);
    }

    /// Runs `command` in the Overworld, where the player is, then a tick: what the viewer's Nether
    /// was told of its clocks meanwhile, each update's clocks as their totals and rates.
    pub fn clocks_after(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        rx: &std::sync::mpsc::Receiver<sunrise_sim::lan::Out>,
        command: &str,
    ) -> Vec<Vec<(i64, f32)>> {
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        assert!(game.run_command(lp, command), "{command}");
        game.tick_server(lp, false).unwrap();
        (sent(rx).others.into_iter())
            .filter_map(|p| match p {
                C::SetTime(t) => Some(t.clocks.iter().map(|c| (c.total_ticks, c.rate)).collect()),
                _ => None,
            })
            .collect()
    }
}

use sunrise_gameplay_common::game::native_hooks::block_entity_on_load::BlockEntityOnLoadGameExt1 as _;
