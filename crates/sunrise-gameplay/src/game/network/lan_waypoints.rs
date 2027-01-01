//! The locator bar of the players on a served world (lan/waypoints.rs): what
//! each player looks like to their level's waypoint manager this tick.
use super::Dim;
use super::commands::Target;
use super::lan_crafting::NO_RECORD;
use crate::game::server_side::players::ServerPlayersRef;
use sunrise_level::fast_hash::{FxHashMap, FxHashSet};
use sunrise_protocol::packets::play::Clientbound;
use sunrise_sim::lan::waypoints::{self, PLAYER_RANGE};
use sunrise_sim::lan::{PlayerBodies as _, PlayerRecords as _};
use sunrise_sim::motion::MotionEvent;

/// Reusable per-tick buffers for [`crate::game::ServerGame::lan_update_waypoints`].
#[derive(Default)]
pub(in crate::game) struct WaypointScratch {
    players: Vec<(mod_api::DimensionKey, bool, waypoints::Player)>,
    n_players: usize,
    respawned: Vec<u128>,
    levels: Vec<mod_api::DimensionKey>,
    here: Vec<waypoints::Player>,
    n_here: usize,
    away: Vec<(u128, u32)>,
    out: Vec<(u32, Clientbound)>,
    sim: waypoints::TickScratch,
}

fn tick_waypoint_levels(
    waypoints: &mut FxHashMap<mod_api::DimensionKey, waypoints::Waypoints>, // LOOKUP
    waypoint_dead: &mut FxHashSet<u128>,                                    // LOOKUP
    scratch: &mut WaypointScratch,
    locator_bar: bool,
) {
    let players = &scratch.players[..scratch.n_players];
    scratch.respawned.clear();
    for (_, dead, p) in players {
        // PlayerList.respawn makes a new ServerPlayer.
        if *dead {
            waypoint_dead.insert(p.uuid);
        } else if waypoint_dead.remove(&p.uuid) {
            scratch.respawned.push(p.uuid);
        }
    }
    // ORDER-FREE: pure membership pruning.
    waypoint_dead.retain(|uuid| players.iter().any(|(_, _, p)| p.uuid == *uuid));
    scratch.levels.clear();
    // ORDER-FREE: sorted by canonical dimension name right below.
    scratch.levels.extend(waypoints.keys().copied());
    for i in 0..scratch.n_players {
        let level = scratch.players[i].0;
        if !scratch.levels.contains(&level) {
            scratch.levels.push(level);
        }
    }
    scratch
        .levels
        .sort_unstable_by_key(|level| Dim::from_key(*level).id());
    scratch.out.clear();
    for li in 0..scratch.levels.len() {
        let level = scratch.levels[li];
        scratch.n_here = 0;
        scratch.away.clear();
        for i in 0..scratch.n_players {
            let (p_level, _, ref p) = scratch.players[i];
            if p_level == level {
                if scratch.n_here < scratch.here.len() {
                    scratch.here[scratch.n_here].copy_from(p);
                } else {
                    scratch.here.push(p.clone());
                }
                scratch.n_here += 1;
            } else if let Some(conn) = p.conn {
                scratch.away.push((p.uuid, conn));
            }
        }
        let manager = waypoints.entry(level).or_default();
        manager.tick_level_into(
            &scratch.here[..scratch.n_here],
            &scratch.away,
            &scratch.respawned,
            locator_bar,
            &mut scratch.sim,
            &mut scratch.out,
        );
        // Nobody left in the level: nothing to remember there.
        if scratch.n_here == 0 {
            waypoints.remove(&level);
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// `ServerLevel.EntityCallbacks.onTrackingStart`: register from the loaded
    /// attributes. Saved equipment contributes modifiers on the first living tick.
    pub fn lan_register_player_waypoint(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        self.as_player(lp, conn, |game, lp| {
            game.update_waypoint_transmitter(lp, Target::Guest(conn));
        });
    }

    /// `LivingEntity.onAttributeUpdated` runs both at a player tick and on
    /// effect updates/removals. Dispatch its transmit requests where it runs.
    pub(in crate::game) fn apply_player_waypoint_updates(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(player) = lp.common.pl.player.as_mut() else {
            return;
        };
        let updates: Vec<_> = player
            .events
            .extract_if(.., |event| {
                matches!(
                    event,
                    MotionEvent::Waypoint {
                        receiver: false,
                        ..
                    }
                )
            })
            .collect();
        let target = self.waypoint_target(lp, Target::Player);
        for event in updates {
            if let MotionEvent::Waypoint { enabled, .. } = event {
                self.set_waypoint_transmitter(lp, target, enabled);
            }
        }
    }

    fn fill_waypoint_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        g: &sunrise_sim::lan::guest::Guest,
        out: &mut waypoints::Player,
    ) {
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let state = players.body_view(g.player).expect(NO_RECORD);
        let body = state.body.motion();
        out.uuid = g.uuid;
        out.conn = Some(g.conn);
        out.position = body.map_or(state.body.position(), |p| p.position.components());
        out.spectator = players.mode_view(g.player).expect(NO_RECORD).spectator();
        out.transmit_range = body.map_or(PLAYER_RANGE, |p| {
            p.attributes
                .computed_value_of("minecraft:waypoint_transmit_range")
                .unwrap_or_default()
        });
        out.transmitting = self
            .server
            .cmds
            .0
            .waypoints
            .as_ref()
            .is_some_and(|tracked| tracked.contains(&Target::Guest(g.conn)));
        out.receive_range = PLAYER_RANGE;
        out.first_tick = g.ticks == 0;
        out.view_distance = g.view_distance;
        match (&mut out.team, self.common.score.board.players_team(&g.name)) {
            (Some((dst_name, dst_color)), Some(team)) => {
                dst_name.clone_from(&team.name);
                *dst_color = team.color.as_deref().and_then(waypoints::team_rgb);
            }
            (dst, Some(team)) => {
                *dst = Some((
                    team.name.clone(),
                    team.color.as_deref().and_then(waypoints::team_rgb),
                ));
            }
            (dst, None) => *dst = None,
        }
        if let Some(icon) = self
            .server
            .cmds
            .0
            .waypoint_icons
            .get(&Target::Guest(g.conn))
        {
            out.icon.style = icon.style.clone();
            out.icon.color = icon.color;
        } else {
            out.icon.style = waypoints::Icon::default_style();
            out.icon.color = None;
        }
    }

    fn waypoint_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        g: &sunrise_sim::lan::guest::Guest,
    ) -> waypoints::Player {
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let state = players.body_view(g.player).expect(NO_RECORD);
        let body = state.body.motion();
        waypoints::Player {
            uuid: g.uuid,
            conn: Some(g.conn),
            position: body.map_or(state.body.position(), |p| p.position.components()),
            spectator: players.mode_view(g.player).expect(NO_RECORD).spectator(),
            transmit_range: body.map_or(PLAYER_RANGE, |p| {
                p.attributes
                    .computed_value_of("minecraft:waypoint_transmit_range")
                    .unwrap_or_default()
            }),
            transmitting: self
                .server
                .cmds
                .0
                .waypoints
                .as_ref()
                .is_some_and(|tracked| tracked.contains(&Target::Guest(g.conn))),
            receive_range: PLAYER_RANGE,
            first_tick: g.ticks == 0,
            view_distance: g.view_distance,
            team: self.common.score.board.players_team(&g.name).map(|team| {
                (
                    team.name.clone(),
                    team.color.as_deref().and_then(waypoints::team_rgb),
                )
            }),
            icon: self
                .server
                .cmds
                .0
                .waypoint_icons
                .get(&Target::Guest(g.conn))
                .cloned()
                .unwrap_or_default(),
        }
    }

    pub(in crate::game::server_side) fn lan_set_waypoint_transmitting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        enabled: bool,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(guest) = host.hub.guest(conn) else {
            return;
        };
        let level = Dim::named(&guest.dimension).key();
        if !host.waypoints.contains_key(&level) {
            return;
        }
        let uuid = guest.uuid;
        let players: Vec<_> = host
            .hub
            .online_players()
            .filter(|g| Dim::named(&g.dimension).key() == level)
            .map(|g| self.waypoint_player(lp, g))
            .collect();
        let locator_bar = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::LOCATOR_BAR);
        if let Some(host) = self.server.lan.as_mut()
            && let Some(manager) = host.waypoints.get_mut(&level)
        {
            for (conn, packet) in manager.set_transmitting(&players, uuid, enabled, locator_bar) {
                if let Some(g) = host.hub.guest(conn) {
                    g.send(&packet);
                }
            }
        }
    }

    /// Each level's `ServerWaypointManager` ticked with the players in that
    /// level: a player who changes level leaves the old one's manager
    /// (`ServerLevel.removePlayerImmediately`: untracked for everyone there)
    /// and joins the new one's (`addDuringTeleport`).
    pub fn lan_update_waypoints(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let mut scratch = {
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            std::mem::take(&mut host.waypoint_scratch)
        };
        scratch.n_players = 0;
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let players_ref = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        for g in host.hub.online_players() {
            let dead = players_ref.body_view(g.player).expect(NO_RECORD).death.dead;
            let level = Dim::named(&g.dimension).key();
            if scratch.n_players < scratch.players.len() {
                let slot = &mut scratch.players[scratch.n_players];
                slot.0 = level;
                slot.1 = dead;
                self.fill_waypoint_player(lp, g, &mut slot.2);
            } else {
                scratch
                    .players
                    .push((level, dead, self.waypoint_player(lp, g)));
            }
            scratch.n_players += 1;
        }
        let locator_bar = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::LOCATOR_BAR);
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        tick_waypoint_levels(
            &mut host.waypoints,
            &mut host.waypoint_dead,
            &mut scratch,
            locator_bar,
        );
        for (conn, packet) in scratch.out.drain(..) {
            if let Some(g) = host.hub.guest(conn) {
                g.send(&packet);
            }
        }
        host.waypoint_scratch = scratch;
    }
}

#[cfg(test)]
mod tests {
    use super::{Dim, Target, WaypointScratch, tick_waypoint_levels};
    use sunrise_level::fast_hash::{FxHashMap, FxHashSet};
    use sunrise_protocol::packets::play::{
        Clientbound, TrackedWaypoint, WaypointId, WaypointTarget, waypoint_operation,
    };
    use sunrise_sim::lan::waypoints::{self, Icon, PLAYER_RANGE};

    fn make_player(uuid: u128, conn: u32, position: [f64; 3]) -> waypoints::Player {
        waypoints::Player {
            uuid,
            conn: Some(conn),
            position,
            spectator: false,
            transmit_range: PLAYER_RANGE,
            transmitting: true,
            receive_range: PLAYER_RANGE,
            first_tick: false,
            view_distance: 4,
            team: None,
            icon: Icon::default(),
        }
    }

    fn encode(out: &[(u32, Clientbound)]) -> Vec<(u32, Vec<u8>)> {
        out.iter().map(|(c, p)| (*c, p.encode())).collect()
    }

    fn expected_packet(
        conn: u32,
        source: u128,
        operation: i32,
        target: WaypointTarget,
    ) -> (u32, Vec<u8>) {
        (
            conn,
            Clientbound::TrackedWaypoint(TrackedWaypoint {
                operation,
                id: WaypointId::Uuid(source),
                style: sunrise_core::identifier::Identifier::parse("minecraft:default").unwrap(),
                color: None,
                target,
            })
            .encode(),
        )
    }

    fn load_scratch(scratch: &mut WaypointScratch, entries: &[(&str, bool, &waypoints::Player)]) {
        scratch.n_players = 0;
        for &(dim, dead, p) in entries {
            let level = Dim::named(dim).key();
            if scratch.n_players < scratch.players.len() {
                let slot = &mut scratch.players[scratch.n_players];
                slot.0 = level;
                slot.1 = dead;
                slot.2.copy_from(p);
            } else {
                scratch.players.push((level, dead, p.clone()));
            }
            scratch.n_players += 1;
        }
    }

    fn assert_player_eq(actual: &waypoints::Player, expected: &waypoints::Player) {
        assert_eq!(actual.uuid, expected.uuid);
        assert_eq!(actual.conn, expected.conn);
        assert_eq!(actual.position, expected.position);
        assert_eq!(actual.spectator, expected.spectator);
        assert_eq!(actual.transmit_range, expected.transmit_range);
        assert_eq!(actual.transmitting, expected.transmitting);
        assert_eq!(actual.receive_range, expected.receive_range);
        assert_eq!(actual.first_tick, expected.first_tick);
        assert_eq!(actual.view_distance, expected.view_distance);
        assert_eq!(actual.team, expected.team);
        assert_eq!(actual.icon, expected.icon);
    }

    #[test]
    fn waypoint_levels_preserve_packets_order_teardown_and_zero_steady_allocs() {
        let mut map: FxHashMap<mod_api::DimensionKey, waypoints::Waypoints> = FxHashMap::default();
        let mut dead: FxHashSet<u128> = FxHashSet::default();
        let mut scratch = WaypointScratch::default();

        let a = make_player(1, 10, [0.5, 64.0, 0.5]);
        let mut b = make_player(2, 20, [4.5, 64.0, 0.5]);
        let c = make_player(3, 30, [8.5, 64.0, 0.5]);
        let d = make_player(4, 40, [12.5, 64.0, 0.5]);

        fn run_step(
            map: &mut FxHashMap<mod_api::DimensionKey, waypoints::Waypoints>,
            dead: &mut FxHashSet<u128>,
            scratch: &mut WaypointScratch,
            entries: &[(&str, bool, &waypoints::Player)],
            expected: Vec<(u32, Vec<u8>)>,
        ) {
            load_scratch(scratch, entries);
            tick_waypoint_levels(map, dead, scratch, true);
            assert_eq!(encode(&scratch.out), expected);
        }
        macro_rules! step {
            ($entries:expr, $expected:expr $(,)?) => {
                run_step(&mut map, &mut dead, &mut scratch, $entries, $expected)
            };
        }

        // Join A and B in overworld.
        step!(
            &[
                ("minecraft:overworld", false, &a),
                ("minecraft:overworld", false, &b),
            ],
            vec![
                expected_packet(
                    20,
                    1,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([0, 64, 0]),
                ),
                expected_packet(
                    10,
                    2,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([4, 64, 0]),
                ),
            ],
        );

        // Multi-level frame outputs overworld before the_nether in lexical order despite reversed input order.
        b.position = [5.5, 64.0, 0.5];
        step!(
            &[
                ("minecraft:the_nether", false, &c),
                ("minecraft:the_nether", false, &d),
                ("minecraft:overworld", false, &a),
                ("minecraft:overworld", false, &b),
            ],
            vec![
                expected_packet(
                    10,
                    2,
                    waypoint_operation::UPDATE,
                    WaypointTarget::Block([5, 64, 0]),
                ),
                expected_packet(
                    40,
                    3,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([8, 64, 0]),
                ),
                expected_packet(
                    30,
                    4,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([12, 64, 0]),
                ),
            ],
        );

        // Dimension switch: B leaves overworld (untracked via away) and joins the_nether.
        step!(
            &[
                ("minecraft:overworld", false, &a),
                ("minecraft:the_nether", false, &b),
                ("minecraft:the_nether", false, &c),
                ("minecraft:the_nether", false, &d),
            ],
            vec![
                expected_packet(20, 1, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(10, 2, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(
                    20,
                    3,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([8, 64, 0]),
                ),
                expected_packet(
                    20,
                    4,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([12, 64, 0]),
                ),
                expected_packet(
                    30,
                    2,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([5, 64, 0]),
                ),
                expected_packet(
                    40,
                    2,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([5, 64, 0]),
                ),
            ],
        );

        // Empty-level teardown: the_end emits lexically before the_nether tears down and is removed.
        step!(
            &[
                ("minecraft:overworld", false, &a),
                ("minecraft:the_end", false, &b),
                ("minecraft:the_end", false, &c),
                ("minecraft:the_end", false, &d),
            ],
            vec![
                expected_packet(
                    30,
                    2,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([5, 64, 0]),
                ),
                expected_packet(
                    20,
                    3,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([8, 64, 0]),
                ),
                expected_packet(
                    40,
                    2,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([5, 64, 0]),
                ),
                expected_packet(
                    40,
                    3,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([8, 64, 0]),
                ),
                expected_packet(
                    20,
                    4,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([12, 64, 0]),
                ),
                expected_packet(
                    30,
                    4,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([12, 64, 0]),
                ),
                expected_packet(30, 4, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(30, 2, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(40, 3, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(20, 3, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(40, 2, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(20, 4, waypoint_operation::UNTRACK, WaypointTarget::Empty),
            ],
        );
        assert!(!map.contains_key(&mod_api::DimensionKey::NETHER));
        assert_eq!(map.len(), 2);

        // Death records B in waypoint_dead; respawn untracks B everywhere and re-tracks C and D for B.
        step!(
            &[
                ("minecraft:overworld", false, &a),
                ("minecraft:the_end", true, &b),
                ("minecraft:the_end", false, &c),
                ("minecraft:the_end", false, &d),
            ],
            vec![],
        );
        assert_eq!(dead, FxHashSet::from_iter([2]));
        step!(
            &[
                ("minecraft:overworld", false, &a),
                ("minecraft:the_end", false, &b),
                ("minecraft:the_end", false, &c),
                ("minecraft:the_end", false, &d),
            ],
            vec![
                expected_packet(20, 3, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(20, 4, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(30, 2, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(40, 2, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(
                    20,
                    3,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([8, 64, 0]),
                ),
                expected_packet(
                    20,
                    4,
                    waypoint_operation::TRACK,
                    WaypointTarget::Block([12, 64, 0]),
                ),
            ],
        );
        assert!(dead.is_empty());

        // Complete leave of D untracks D for C and B without sending to D.
        step!(
            &[
                ("minecraft:overworld", false, &a),
                ("minecraft:the_end", false, &b),
                ("minecraft:the_end", false, &c),
            ],
            vec![
                expected_packet(30, 4, waypoint_operation::UNTRACK, WaypointTarget::Empty),
                expected_packet(20, 4, waypoint_operation::UNTRACK, WaypointTarget::Empty),
            ],
        );

        // First move after respawn re-establishes C's connection to B.
        b.position = [6.5, 64.0, 0.5];
        step!(
            &[
                ("minecraft:overworld", false, &a),
                ("minecraft:the_end", false, &b),
                ("minecraft:the_end", false, &c),
            ],
            vec![expected_packet(
                30,
                2,
                waypoint_operation::TRACK,
                WaypointTarget::Block([6, 64, 0]),
            )],
        );

        // Duplicate UUID preserves last-entry-wins semantics (first entry would emit TRACK [11,64,0]).
        let mut b_first = b.clone();
        b_first.position = [11.5, 64.0, 0.5];
        let mut b_last = b.clone();
        b_last.position = [7.5, 64.0, 0.5];
        step!(
            &[
                ("minecraft:overworld", false, &a),
                ("minecraft:the_end", false, &b_first),
                ("minecraft:the_end", false, &b_last),
                ("minecraft:the_end", false, &c),
            ],
            vec![expected_packet(
                30,
                2,
                waypoint_operation::UPDATE,
                WaypointTarget::Block([7, 64, 0]),
            )],
        );
        b = b_last;

        // Warm steady-state multi-level tick allocates zero and emits exact ordered packets.
        b.position = [8.5, 64.0, 0.5];
        step!(
            &[
                ("minecraft:overworld", false, &a),
                ("minecraft:the_end", false, &b),
                ("minecraft:the_end", false, &c),
            ],
            vec![expected_packet(
                30,
                2,
                waypoint_operation::UPDATE,
                WaypointTarget::Block([8, 64, 0]),
            )],
        );

        b.position = [9.5, 64.0, 0.5];
        let entries = [
            ("minecraft:overworld", false, &a),
            ("minecraft:the_end", false, &b),
            ("minecraft:the_end", false, &c),
        ];
        let ((), allocs) = sunrise_threads::allocation_count::measure(|| {
            load_scratch(&mut scratch, &entries);
            tick_waypoint_levels(&mut map, &mut dead, &mut scratch, true);
        });
        assert_eq!(
            encode(&scratch.out),
            vec![expected_packet(
                30,
                2,
                waypoint_operation::UPDATE,
                WaypointTarget::Block([9, 64, 0]),
            )]
        );
        assert_eq!(allocs, 0);
    }

    #[test]
    #[ignore = "daily"]
    fn fill_waypoint_player_matches_fresh_projection_and_allocates_nothing_steady_state() {
        use crate::game::server_side::native_guest_turn_tests::with_guests;

        with_guests(|game| {
            game.with_turn(|game, lp| {
                let mut slot = make_player(0, 0, [0.0, 0.0, 0.0]);
                // Initial guest state: no team, default icon, first tick, not transmitting.
                {
                    let guest = game.server.lan.as_ref().unwrap().hub.guest(12).unwrap();
                    let expected = game.waypoint_player(lp, guest);
                    game.fill_waypoint_player(lp, guest, &mut slot);
                    assert_player_eq(&slot, &expected);
                    assert!(slot.first_tick);
                    assert!(!slot.transmitting);
                    assert!(slot.team.is_none());
                }

                // Assign team, custom icon, transmitting flag, and advance ticks.
                let red = game.common.score.board.add_team("red");
                red.color = Some("red".to_owned());
                game.common.score.board.add_to_team("guest12", "red");
                let flag = sunrise_core::identifier::Identifier::parse("example:flag").unwrap();
                game.server.cmds.0.waypoint_icons.insert(
                    Target::Guest(12),
                    Icon {
                        style: flag.clone(),
                        color: Some(0x12_34AB),
                    },
                );
                game.server.cmds.0.waypoints = Some(vec![Target::Guest(12)]);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        g.ticks = 5;
                        g.view_distance = 6;
                    })
                    .unwrap();
                {
                    let guest = game.server.lan.as_ref().unwrap().hub.guest(12).unwrap();
                    let expected = game.waypoint_player(lp, guest);
                    game.fill_waypoint_player(lp, guest, &mut slot);
                    assert_player_eq(&slot, &expected);
                    assert_eq!(slot.team, Some(("red".to_owned(), Some(0xFF5555))));
                    assert_eq!(slot.icon.style, flag);
                    assert_eq!(slot.icon.color, Some(0x12_34AB));
                    assert!(slot.transmitting);
                    assert!(!slot.first_tick);
                    assert_eq!(slot.view_distance, 6);
                }

                // Switching teams reuses the team-name buffer; steady-state fill allocates zero.
                let blue = game.common.score.board.add_team("blue");
                blue.color = Some("blue".to_owned());
                game.common.score.board.add_to_team("guest12", "blue");
                {
                    let guest = game.server.lan.as_ref().unwrap().hub.guest(12).unwrap();
                    let expected = game.waypoint_player(lp, guest);
                    game.fill_waypoint_player(lp, guest, &mut slot);
                    assert_player_eq(&slot, &expected);
                    let ((), allocs) = sunrise_threads::allocation_count::measure(|| {
                        game.fill_waypoint_player(lp, guest, &mut slot);
                    });
                    assert_eq!(allocs, 0);
                }

                // Clearing team and custom icon restores None team and default style with zero steady-state allocs.
                game.common.score.board.remove_from_team("guest12");
                game.server.cmds.0.waypoint_icons.remove(&Target::Guest(12));
                {
                    let guest = game.server.lan.as_ref().unwrap().hub.guest(12).unwrap();
                    let expected = game.waypoint_player(lp, guest);
                    game.fill_waypoint_player(lp, guest, &mut slot);
                    assert_player_eq(&slot, &expected);
                    assert!(slot.team.is_none());
                    assert_eq!(slot.icon, Icon::default());
                    let ((), allocs) = sunrise_threads::allocation_count::measure(|| {
                        game.fill_waypoint_player(lp, guest, &mut slot);
                    });
                    assert_eq!(allocs, 0);
                }

                // Exercise lan_update_waypoints twice so the second pass projects live guests via fill_waypoint_player.
                game.lan_update_waypoints(lp);
                game.lan_update_waypoints(lp);
                let host = game.server.lan.as_ref().unwrap();
                assert_eq!(host.waypoint_scratch.n_players, 2);
                assert!(
                    host.waypoints
                        .contains_key(&mod_api::DimensionKey::OVERWORLD)
                );
            });
        });
    }
}
