//! #2704: a crash save never writes the half-done turn of a player a panic interrupted.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use {
    crate::game::native_guest_turn_tests::with_guests,
    sunrise_gameplay_common::game::execution_role::ExecutionRole,
};

/// The connections whose turns were interrupted this tick, in roster order.
fn interrupted(game: &crate::game::ServerGame<'_>) -> Vec<u32> {
    let host = game.server.lan.as_ref().unwrap();
    host.hub
        .guests
        .iter()
        .filter(|g| game.server.players.is_faulted(g.player))
        .map(|g| g.conn)
        .collect()
}

/// Records who each `player_logged_out` listener call is for.
struct Logouts(std::sync::Arc<Mutex<Vec<u128>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Logouts {
    fn player_logged_out(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        self.0.lock().unwrap().push(event.player);
    }
}

struct PanicsInShutdown;
#[mod_api::__subscriptions]
impl mod_api::Hooks for PanicsInShutdown {
    fn player_logged_out(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        if event.player == 13 {
            host.player(13)
                .expect("guest 13 was online")
                .set_game_mode(host, mod_api::GameMode::Creative);
        }
    }
    fn player_game_mode_changed(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::PlayerGameModeChangedEvent<'_>,
    ) -> mod_api::Flow {
        panic!("mod panic in a new turn");
    }
}

fn player_file(root: &Path, uuid: u128) -> PathBuf {
    sunrise_sim::lan::playerdata::path(root, uuid)
}

fn advancements_file(root: &Path, uuid: u128) -> PathBuf {
    root.join("players").join("advancements").join(format!(
        "{}.json",
        sunrise_protocol::crypto::uuid_string(uuid)
    ))
}

/// A half-done turn: the engine panics after the player's inventory changes.
fn taking_turn(_: &mut crate::game::ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) {
    lp.common.pl.inventory[0] = Some(sunrise_items::items::ItemStack {
        item: "minecraft:diamond".into(),
        count: 3,
        damage: 0,
        extra: None,
    });
    panic!("engine panic in a turn");
}

enum Interruption {
    Single,
    Nested,
    AfterFirstCheckpoint,
    ModePanic,
}

/// Run the real shutdown for each scenario, including a turn interrupted after the first save exclusion.
fn scenario(interruption: Interruption) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let boat = 700;
    let read = |uuid: u128| {
        (
            std::fs::read(player_file(&root, uuid)).unwrap(),
            std::fs::read(advancements_file(&root, uuid)).unwrap(),
        )
    };
    with_guests(|game| {
        let (before_12, before_13) = game.with_turn(|game, lp| {
            game.options.execution_role = ExecutionRole::DedicatedServer;
            game.server.session.install_fixture_root(&root);
            lp.lv.save.0 = std::sync::Arc::new(sunrise_sim::save::SaveDir::new(
                root.clone(),
                sunrise_sim::save::LevelShape::OVERWORLD,
                Some(Default::default()),
            ));
            game.level.name = "interrupted turn".into();
            game.server.world_adopted = true;
            assert!(
                !game.advancement_tree().list.is_empty(),
                "the advancement tree is loaded, so a save would write advancement files"
            );
            for conn in [12, 13] {
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(conn, |guest| {
                        guest.loaded = true;
                        guest.load_timeout = 0;
                    })
                    .unwrap();
                for file in [
                    player_file(&root, conn.into()),
                    advancements_file(&root, conn.into()),
                ] {
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, format!("last saved of {conn}")).unwrap();
                }
            }
            let (before_12, before_13) = (read(12), read(13));
            // Guest 12 rides a boat alone; a save would move it into the player file.
            let boat_base = sunrise_sim::store::base::EntityBase::new(
                mod_api::EntityId::new(boat).unwrap(),
                mod_api::__private::resolved_entity_type_key("minecraft:oak_boat").unwrap(),
                [0, 0, 0, boat as i32],
                sunrise_core::geometry::Vec3::ZERO,
                sunrise_sim::store::base::DEFAULT_MAX_AIR,
            );
            game.admit_new_boat(
                lp,
                boat_base,
                sunrise_sim::store::cold::ColdBase::new(),
                sunrise_gameplay_common::game::boats_common::Boat::new(
                    "oak".into(),
                    sunrise_core::geometry::Vec3::ZERO,
                    0.0,
                ),
            );
            let conn = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .conn;
            assert!(game.start_riding_target(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Guest(conn),
                sunrise_gameplay_common::game::commands_common::Target::Boat(boat),
                true,
            ));

            let panic = catch_unwind(AssertUnwindSafe(|| {
                if matches!(interruption, Interruption::Nested) {
                    game.as_player(lp, 12, |outer, lp| outer.as_player(lp, 13, taking_turn));
                } else {
                    game.as_player(lp, 12, taking_turn);
                }
            }))
            .expect_err("the panic still propagates out of the turn helpers");
            assert_eq!(
                crate::game::dedicated::panic_message(panic.as_ref()),
                "engine panic in a turn"
            );
            assert!(!game.server.players.in_player_action());

            let initially_interrupted: &[u32] = match interruption {
                Interruption::Nested => &[12, 13],
                _ => &[12],
            };
            assert_eq!(interrupted(game), initially_interrupted);
            (before_12, before_13)
        });

        let after = |lp: &crate::game::server_side::ServerTurn| {
            assert_eq!(
                read(12),
                before_12,
                "the interrupted player keeps the last saved files"
            );
            assert!(
                lp.common.lv.bodies.boats.iter().any(|(key, _)| lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .is_some_and(|b| b.id.get() == boat)),
                "the interrupted player's boat stays in the world, not in a file nobody writes"
            );
            if matches!(
                interruption,
                Interruption::Nested | Interruption::AfterFirstCheckpoint
            ) {
                assert_eq!(
                    read(13),
                    before_13,
                    "so does the player interrupted by the nested or later turn"
                );
            } else {
                assert_ne!(
                    read(13).0,
                    before_13.0,
                    "a player whose turn was not interrupted is saved as ever"
                );
            }
        };

        let mode_panic = matches!(interruption, Interruption::ModePanic);
        if matches!(interruption, Interruption::AfterFirstCheckpoint) {
            game.with_turn(|game, lp| {
                game.exclude_interrupted_players(lp, false, |_| {});
                assert!(game.server.crash_save.excludes(12));
                assert!(!game.server.crash_save.excludes(13));
                let panic = catch_unwind(AssertUnwindSafe(|| game.as_player(lp, 13, taking_turn)))
                    .expect_err("the later turn must also unwind");
                let message = crate::game::dedicated::panic_message(panic.as_ref());
                assert_eq!(message, "engine panic in a turn");
                assert!(!game.server.players.in_player_action());
                assert_eq!(interrupted(game), [12, 13]);
                game.finish_server_save(lp, true, false).unwrap();
                after(lp);
            });
        } else {
            let logouts = std::sync::Arc::new(Mutex::new(Vec::new()));
            let entry = if mode_panic {
                mod_api::ModEntry::new("panics", Box::new(PanicsInShutdown))
            } else {
                mod_api::ModEntry::new("logouts", Box::new(Logouts(logouts.clone())))
            };
            mod_platform::testing::with_mods(vec![entry].into(), || {
                game.run_server_lifecycle(true, |_| Ok(super::ServerRunOutcome::Orderly))
                    .unwrap();
                let panics = mod_api::__private::take_hook_panics();
                if mode_panic {
                    assert_eq!(
                        panics,
                        [mod_api::__private::HookPanicReport {
                            mod_id: "panics",
                            hook: "player_game_mode_changed",
                        }]
                    );
                } else {
                    assert!(panics.is_empty());
                }
            });
            if !mode_panic {
                let mut left = logouts.lock().unwrap();
                left.sort_unstable();
                assert_eq!(*left, [12, 13]);
            }
            game.with_turn(|_, lp| after(lp));
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_crash_save_keeps_the_files_of_players_whose_turn_a_panic_interrupted() {
    scenario(Interruption::Single);
    scenario(Interruption::Nested);
    scenario(Interruption::AfterFirstCheckpoint);
    scenario(Interruption::ModePanic);
}

mod exit_contract {
    use super::{advancements_file, player_file, with_guests};
    use crate::game::{
        ServerGame,
        native_guest_turn_tests::{place_host, with_guest_body},
        server_side::{PlayerRecord, ServerTurn, players::PlayerKey, server_travel::TeleportNote},
    };
    use std::{
        cell::{Cell, RefCell},
        panic::{AssertUnwindSafe, catch_unwind},
        path::Path,
        rc::Rc,
        sync::{
            Mutex,
            mpsc::{Receiver, channel},
        },
    };
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::{
        game::{
            Dim,
            chat_common::ChatCommonGameExt1 as _,
            execution_role::ExecutionRole,
            lan_actions::{GuestCommand, TurnRefused},
            server_side::server_travel::credits_respawn_tests::placed_guest,
            test_fixtures::run_with_game_stack,
        },
        stats::{Stats, player_json},
    };
    use sunrise_items::items::ItemStack;
    use sunrise_level::{chunk::Chunk, containers::BlockEntity};
    use sunrise_protocol::{
        buf::Reader,
        packets::play::{self, Clientbound as C},
    };
    use sunrise_sim::lan::{Out, PlayerSender, guest::Guest, menu::Slots, playerdata};

    const A: u32 = 12;
    const B: u32 = 13;
    const BODY: &str = "guest body fault";
    const EARLY: &str = "guest food callback fault";
    const LATE: &str = "guest stat callback fault";
    const STAT: &str = "minecraft:jump";

    #[derive(Clone, Copy)]
    pub(in crate::game) enum Cut {
        Entry,
        Early,
        BeforeBodyReturn,
        IndexedReturn,
        BeforePop,
        AfterPop,
        Stats,
        Command,
    }

    impl Cut {
        fn partial_fault(self) -> &'static str {
            match self {
                Self::Entry => "actor 12 entry fault",
                Self::BeforeBodyReturn => "actor 12 fault before body return",
                Self::IndexedReturn => "actor 12 indexed return fault",
                Self::BeforePop => "actor 12 fault before loan pop",
                Self::AfterPop => "actor 12 fault after loan pop",
                _ => unreachable!(),
            }
        }
    }

    type Probe = Box<dyn FnOnce(&mut ServerGame<'_>, &mut ServerTurn)>;
    type Probes = [Option<Probe>; 8];
    type LandingProbe =
        Box<dyn FnMut(&ServerGame<'_>, &ServerTurn, sunrise_core::position::BlockPos)>;

    thread_local! {
        static PROBES: RefCell<Probes> = RefCell::new(Default::default());
        static LANDING_PROBE: RefCell<Option<LandingProbe>> = const { RefCell::new(None) };
        static INDEXED_FAULT: Cell<bool> = const { Cell::new(false) };
    }

    pub(in crate::game) fn probe(game: &mut ServerGame<'_>, lp: &mut ServerTurn, cut: Cut) {
        if let Some(probe) = PROBES.with_borrow_mut(|probes| probes[cut as usize].take()) {
            probe(game, lp);
        }
    }

    pub(in crate::game) fn indexed_return_probe() {
        if INDEXED_FAULT.replace(false) {
            std::panic::panic_any(Cut::IndexedReturn.partial_fault());
        }
    }

    pub(in crate::game) fn landing_probe(
        game: &ServerGame<'_>,
        lp: &ServerTurn,
        pos: sunrise_core::position::BlockPos,
    ) {
        if let Some(mut visit) = LANDING_PROBE.with_borrow_mut(Option::take) {
            visit(game, lp, pos);
            LANDING_PROBE.replace(Some(visit));
        }
    }

    pub(in crate::game) struct ProbeScope(Probes, bool, Option<LandingProbe>);

    impl ProbeScope {
        pub(in crate::game) fn new() -> Self {
            Self(
                PROBES.replace(Default::default()),
                INDEXED_FAULT.replace(false),
                LANDING_PROBE.replace(None),
            )
        }

        pub(in crate::game) fn arm(
            &self,
            cut: Cut,
            probe: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn) + 'static,
        ) {
            PROBES.with_borrow_mut(|probes| {
                assert!(probes[cut as usize].replace(Box::new(probe)).is_none());
            });
        }

        pub(in crate::game) fn arm_landing(
            &self,
            visit: impl FnMut(&ServerGame<'_>, &ServerTurn, sunrise_core::position::BlockPos) + 'static,
        ) {
            assert!(LANDING_PROBE.replace(Some(Box::new(visit))).is_none());
        }
    }

    impl Drop for ProbeScope {
        fn drop(&mut self) {
            PROBES.replace(std::mem::take(&mut self.0));
            INDEXED_FAULT.set(self.1);
            LANDING_PROBE.replace(self.2.take());
        }
    }

    fn ready(game: &mut ServerGame<'_>) -> [Receiver<Out>; 2] {
        [A, B].map(|conn| {
            let (tx, rx) = channel();
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, |g| {
                    g.sender = PlayerSender::new(tx, Default::default());
                    g.loaded = true;
                    g.load_timeout = 0;
                })
                .unwrap();
            with_guest_body(game, conn, |parts| parts.body.set_food(18, 5.0));
            rx
        })
    }

    fn packets(rx: &Receiver<Out>) -> Vec<C> {
        rx.try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => panic!("unexpected disconnect before shutdown"),
            })
            .map(|body| {
                let mut reader = Reader::new(&body);
                C::decode(reader.varint().unwrap(), reader.rest()).unwrap()
            })
            .collect()
    }

    fn guest<'g>(game: &'g ServerGame<'_>, conn: u32) -> &'g Guest {
        game.server.lan.as_ref().unwrap().hub.guest(conn).unwrap()
    }

    fn record<'g>(game: &'g ServerGame<'_>, conn: u32) -> &'g PlayerRecord {
        let host = game.server.lan.as_ref().unwrap();
        game.server.players.by_conn(host, conn).unwrap()
    }

    fn with_record<R>(
        game: &mut ServerGame<'_>,
        conn: u32,
        edit: impl FnOnce(&mut PlayerRecord) -> R,
    ) -> R {
        let host = game.server.lan.as_ref().unwrap();
        edit(game.server.players.by_conn_mut(host, conn).unwrap())
    }

    fn diamond(count: u32) -> Option<ItemStack> {
        Some(ItemStack::new("minecraft:diamond", count))
    }

    fn edit(lp: &mut ServerTurn, count: u32) {
        lp.common.pl.inventory[0] = diamond(count);
        lp.pl.ender_items[0] = diamond(count + 10);
        lp.common.pl.stats.reset("custom", STAT);
        lp.common.pl.stats.add("custom", STAT, count as i32);
        lp.common
            .pl
            .adv_progress
            .revoke("sunrise:exit_fixture", "mark");
        lp.common
            .pl
            .adv_progress
            .grant("sunrise:exit_fixture", "mark", &advancement_date(count));
    }

    fn advancement_date(count: u32) -> String {
        format!("2026-11-30 13:00:{count:02} +0000")
    }

    fn checkpoint(game: &mut ServerGame<'_>, lp: &mut ServerTurn, root: &Path) {
        game.options.execution_role = ExecutionRole::DedicatedServer;
        game.server.session.install_fixture_root(root);
        assert!(!game.advancement_tree().list.is_empty());
        game.as_player(lp, A, |_, lp| edit(lp, 2)).unwrap();
        game.as_player(lp, B, |_, lp| edit(lp, 3)).unwrap();
        game.save_leaving_guests(lp);
        for (conn, count) in [(A, 2), (B, 3)] {
            assert_saved(root, conn, count);
        }

        place_host(game, lp);
        edit(lp, 1);
        lp.common.pl.selected = 8;
        lp.common.pl.eye = 1.25;
        lp.common.pl.yaw = 21.0;
        lp.common.pl.pitch = -6.0;
        lp.common.pl.entity_reach = 7.0;
        lp.common.pl.block_reach = 9.0;
        lp.pl.known_movement = Vec3::new(1.0, 2.0, 3.0);
        lp.pl.out.packets.push(held_slot(8));
        lp.pl.out.entity_events.push(27);
        lp.pl.out.equipment_breaks.push(48);
        lp.pl.out.cooldowns.push(("sunrise:outer".into(), 19));
        lp.pl
            .out
            .player_sounds
            .push(("sunrise:outer_player".into(), [0.0; 3], 0.5, 0.8));
        lp.pl
            .out
            .block_sounds
            .push(("sunrise:outer_block".into(), [1.0; 3], 0.75, 0.9));
        game.server.audio_capture_active = true;
        game.server.pending_sounds.push(shared_sound());
    }

    fn stat_file(root: &Path, conn: u32) -> std::path::PathBuf {
        player_json(root, "stats", [0, 0, 0, conn as i32])
    }

    fn saved_files(root: &Path, conn: u32) -> [Vec<u8>; 3] {
        [
            player_file(root, conn.into()),
            advancements_file(root, conn.into()),
            stat_file(root, conn),
        ]
        .map(|file| std::fs::read(file).unwrap())
    }

    fn assert_saved(root: &Path, conn: u32, count: u32) {
        let (mut reopened, _rx) = placed_guest(conn, Dim::Overworld, [0.0, 0.0, 0.0]);
        reopened.uuid = u128::from(conn);
        let mut saved = PlayerRecord::for_guest();
        let mut attachments = sunrise_mod_runtime::attachments::ResidentAttachments::default();
        let (player, mut body, mut progress, mode) = saved.all(&mut attachments);
        assert!(playerdata::load(
            &mut reopened,
            player,
            &mut body,
            &mut progress,
            mode,
            root
        ));
        assert_eq!(saved.common.inventory[0], diamond(count));
        assert_eq!(saved.server.ender_items[0], diamond(count + 10));
        let progress = sunrise_sim::advancements::Progress::from_json(
            &serde_json::from_slice(&std::fs::read(advancements_file(root, conn.into())).unwrap())
                .unwrap(),
        );
        assert_eq!(
            progress.criteria["sunrise:exit_fixture"]["mark"],
            advancement_date(count)
        );
        assert_eq!(
            Stats::read(&stat_file(root, conn)).get("custom", STAT),
            count as i32
        );
    }

    fn held_slot(slot: i32) -> C {
        C::SetHeldSlot(play::SetHeldSlot { slot })
    }

    fn act(game: &mut ServerGame<'_>, lp: &mut ServerTurn, conn: u32, count: u32) {
        assert_eq!(game.server.players.actor_conn(), Some(conn));
        assert_eq!(lp.common.pl.player.as_ref().unwrap().entity_id, conn as i32);
        assert!(game.server.audio_capture_active);
        assert_eq!(game.server.pending_sounds, [shared_sound()]);
        edit(lp, count);
        lp.common.pl.player.as_mut().unwrap().health.food.food = 12;
        lp.common.pl.selected = count as usize;
        lp.pl.out.packets.push(held_slot(count as i32));
        lp.pl.out.entity_events.push(9);
        lp.pl.out.equipment_breaks.push(47);
        lp.pl
            .out
            .cooldowns
            .push(("sunrise:exit_fixture".into(), count as i32));
        lp.pl.out.player_sounds.push((
            format!("sunrise:fixture_{conn}"),
            [3.0, 64.0, 5.0],
            1.0,
            1.0,
        ));
    }

    fn assert_returned(game: &ServerGame<'_>, conn: u32, count: u32) {
        let row = record(game, conn);
        assert_eq!(row.common.inventory[0], diamond(count));
        assert_eq!(row.server.ender_items[0], diamond(count + 10));
        assert_eq!(row.common.selected, count as usize);
        let body = row.body_view().body;
        assert_eq!(body.food(), 12);
        assert_eq!(body.motion().unwrap().entity_id, conn as i32);
        assert_eq!(row.common.stats.get("custom", STAT), count as i32);
    }

    fn shared_sound() -> sunrise_game_data::sound_source::ServerSound {
        sunrise_game_data::sound_source::ServerSound::new(
            "sunrise:shared",
            [1.0, 2.0, 3.0],
            0.5,
            0.75,
        )
    }

    fn assert_local(game: &ServerGame<'_>, lp: &ServerTurn) {
        assert_eq!(game.server.players.check_at_rest(), Ok(()));
        assert!(game.server.players.stack_conns().next().is_none());
        assert_eq!(game.server.players.actor_conn(), None);
        assert_eq!(lp.common.pl.player.as_ref().unwrap().entity_id, 99);
        assert_eq!(lp.common.pl.inventory[0], diamond(1));
        assert_eq!(lp.pl.ender_items[0], diamond(11));
        assert_eq!(lp.common.pl.stats.get("custom", STAT), 1);
        assert_eq!(lp.common.pl.selected, 8);
        assert_eq!((lp.common.pl.yaw, lp.common.pl.pitch), (21.0, -6.0));
        assert_eq!(
            (
                lp.common.pl.eye,
                lp.common.pl.entity_reach,
                lp.common.pl.block_reach
            ),
            (1.25, 7.0, 9.0)
        );
        assert_eq!(lp.pl.known_movement, Vec3::new(1.0, 2.0, 3.0));
        assert!(matches!(&lp.pl.out.packets[..], [C::SetHeldSlot(p)] if p.slot == 8));
        assert_eq!(lp.pl.out.entity_events, [27]);
        assert_eq!(lp.pl.out.equipment_breaks, [48]);
        assert!(matches!(&lp.pl.out.cooldowns[..], [(group, 19)] if &**group == "sunrise:outer"));
        assert_eq!(
            lp.pl.out.player_sounds,
            [("sunrise:outer_player".to_owned(), [0.0; 3], 0.5, 0.8)]
        );
        assert_eq!(
            lp.pl.out.block_sounds,
            [("sunrise:outer_block".to_owned(), [1.0; 3], 0.75, 0.9)]
        );
        assert!(game.server.audio_capture_active);
        assert_eq!(game.server.pending_sounds, [shared_sound()]);
    }

    fn assert_own_packets(stream: &[C], conn: u32, count: i32) {
        let [
            C::SetHeldSlot(slot),
            C::EntityEvent(event),
            C::EntityEvent(breakage),
            C::Cooldown(cooldown),
        ] = stream
        else {
            panic!("expected slot, own event, equipment break and cooldown, got {stream:?}");
        };
        assert_eq!(slot.slot, count);
        assert_eq!((event.id, event.event), (conn as i32, 9));
        assert_eq!((breakage.id, breakage.event), (conn as i32, 47));
        assert_eq!(
            (cooldown.group.as_str(), cooldown.duration),
            ("sunrise:exit_fixture", count)
        );
    }

    fn assert_sound(packet: &C, name: &str) {
        let C::Sound(sound) = packet else {
            panic!("expected sound {name}, got {packet:?}");
        };
        assert_eq!(sound.sound, (-1, Some((name.to_owned(), None))));
        assert_eq!((sound.source, sound.x, sound.y, sound.z), (7, 24, 512, 40));
    }

    fn early_state_is_intact(game: &ServerGame<'_>, lp: &ServerTurn) -> bool {
        game.server.players.actor_conn() == Some(A)
            && game.server.players.stack_conns().eq([A])
            && lp.common.pl.inventory[0] == diamond(5)
            && lp.pl.food_heard.0 == 18
    }

    fn assert_fault(payload: Box<dyn std::any::Any + Send>, expected: &str) {
        assert_eq!(
            crate::game::dedicated::panic_message(payload.as_ref()),
            expected
        );
    }

    fn assert_shutdown(
        game: &mut ServerGame<'_>,
        lp: &mut ServerTurn,
        root: &Path,
        before: [[Vec<u8>; 3]; 2],
        interrupted: &[u32],
    ) {
        game.finish_server_save(lp, true, !interrupted.is_empty())
            .unwrap();
        for (i, (conn, new, old)) in [(A, 5, 2), (B, 7, 3)].into_iter().enumerate() {
            let after = saved_files(root, conn);
            let excluded = interrupted.contains(&conn);
            if excluded {
                assert_eq!(after, before[i], "last saved files for connection {conn}");
            } else {
                for (new_file, old_file) in after.iter().zip(&before[i]) {
                    assert_ne!(new_file, old_file, "connection {conn} was saved");
                }
            }
            assert_saved(root, conn, if excluded { old } else { new });
        }
    }

    fn fault_case(body: bool, early: bool, late: bool, expected: &'static str) {
        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                game.with_turn(|game, lp| {
                    checkpoint(game, lp, root);
                    let before = [saved_files(root, A), saved_files(root, B)];
                    game.as_player(lp, B, |_, lp| edit(lp, 7)).unwrap();
                    assert!(packets(&a).is_empty());
                    assert!(packets(&b).is_empty());

                    let probes = ProbeScope::new();
                    let early_state = Rc::new(Cell::new(None));
                    if early {
                        let seen = early_state.clone();
                        probes.arm(Cut::Early, move |game, lp| {
                            seen.set(Some(early_state_is_intact(game, lp)));
                            panic!("{EARLY}");
                        });
                    }
                    if late {
                        probes.arm(Cut::Stats, |game, lp| {
                            assert_local(game, lp);
                            assert_returned(game, A, 5);
                            panic!("{LATE}");
                        });
                    }
                    let body_fault_reached = Cell::new(false);
                    game.server.teleport_notes.push(TeleportNote {
                        conn: B,
                        uuid: u128::from(B),
                        name: "guest13".into(),
                        from: [3.0, 64.0, 4.0],
                        to: [3.0, 64.0, 5.0],
                        dimension: Dim::Overworld.id().into(),
                    });
                    let fault = catch_unwind(AssertUnwindSafe(|| {
                        game.as_player(lp, A, |game, lp| {
                            act(game, lp, A, 5);
                            if body {
                                body_fault_reached.set(true);
                                panic!("{BODY}");
                            }
                        })
                    }))
                    .expect_err("turn returned after a fault");
                    assert_eq!(early_state.get(), early.then_some(true));
                    assert_eq!(body_fault_reached.get(), body);
                    assert_fault(fault, expected);
                    assert_local(game, lp);
                    assert_returned(game, A, 5);
                    assert_eq!(super::interrupted(game), [A]);
                    assert_eq!(game.server.teleport_notes.len(), if late { 1 } else { 0 });
                    assert_own_packets(&packets(&a), A, 5);
                    let stream = packets(&b);
                    if early {
                        assert!(
                            stream.is_empty(),
                            "sound after a failed food callback: {stream:?}"
                        );
                    } else {
                        assert_eq!(stream.len(), 1);
                        assert_sound(&stream[0], "sunrise:fixture_12");
                    }
                    assert_shutdown(game, lp, root, before, &[A]);
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_body_fault() {
        fault_case(true, false, false, BODY);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_early_callback_fault() {
        fault_case(false, true, false, EARLY);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_body_fault_wins_over_early_callback_fault() {
        fault_case(true, true, false, BODY);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_late_callback_fault() {
        fault_case(false, false, true, LATE);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_late_callback_fault_supersedes_body_fault() {
        // BP4-3: the earliest fault wins (body, then early callback, then late delivery).
        fault_case(true, false, true, BODY);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_late_callback_fault_supersedes_early_callback_fault() {
        // BP4-3: the earliest fault wins (body, then early callback, then late delivery).
        fault_case(false, true, true, EARLY);
    }

    fn nested_case(inner_fault: bool) {
        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                game.with_turn(|game, lp| {
                    checkpoint(game, lp, root);
                    let before = [saved_files(root, A), saved_files(root, B)];
                    game.as_player(lp, A, |game, lp| {
                        act(game, lp, A, 5);
                        assert!(packets(&a).is_empty());
                        assert!(packets(&b).is_empty());
                        let result = catch_unwind(AssertUnwindSafe(|| {
                            game.as_player(lp, B, |game, lp| {
                                act(game, lp, B, 7);
                                if inner_fault {
                                    panic!("{BODY}");
                                }
                            })
                        }));
                        if inner_fault {
                            assert_fault(result.unwrap_err(), BODY);
                            assert_eq!(super::interrupted(game), [A, B]);
                        } else {
                            assert_eq!(result.unwrap(), Some(()));
                            assert!(super::interrupted(game).is_empty());
                        }

                        assert_eq!(game.server.players.stack_conns().collect::<Vec<_>>(), [A]);
                        assert_eq!(game.server.players.actor_conn(), Some(A));
                        assert_eq!(lp.common.pl.player.as_ref().unwrap().entity_id, 12);
                        assert_eq!(lp.common.pl.inventory[0], diamond(5));
                        assert_eq!(lp.pl.ender_items[0], diamond(15));
                        assert_eq!(lp.common.pl.stats.get("custom", STAT), 5);
                        assert!(
                            matches!(&lp.pl.out.packets[..], [C::SetHeldSlot(p)] if p.slot == 5)
                        );
                        assert_returned(game, B, 7);

                        let stream = packets(&a);
                        assert_eq!(stream.len(), 1);
                        assert_sound(&stream[0], "sunrise:fixture_13");
                        assert_own_packets(&packets(&b), B, 7);
                    })
                    .unwrap();
                    assert_local(game, lp);
                    assert_returned(game, A, 5);
                    assert_returned(game, B, 7);
                    assert_own_packets(&packets(&a), A, 5);
                    let stream = packets(&b);
                    assert_eq!(stream.len(), 1);
                    assert_sound(&stream[0], "sunrise:fixture_12");
                    let interrupted: &[u32] = if inner_fault { &[A, B] } else { &[] };
                    assert_eq!(super::interrupted(game), interrupted);
                    assert_shutdown(game, lp, root, before, interrupted);
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_keeps_outer_interruption_when_the_body_catches_inner_fault() {
        nested_case(true);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_nested_success_restores_then_saves_distinct_player_records() {
        nested_case(false);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_bare_body_fault_restores_the_loan_and_marks_the_player() {
        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                game.with_turn(|game, lp| {
                    checkpoint(game, lp, root);
                    let before = [saved_files(root, A), saved_files(root, B)];
                    game.as_player(lp, B, |_, lp| edit(lp, 7)).unwrap();
                    let fault = catch_unwind(AssertUnwindSafe(|| {
                        game.with_player_swap(lp, A, Dim::Overworld, |game, lp| {
                            act(game, lp, A, 5);
                            panic!("{BODY}");
                        })
                    }))
                    .expect_err("bare turn swallowed the body fault");
                    assert_fault(fault, BODY);
                    assert_local(game, lp);
                    assert_returned(game, A, 5);
                    assert_eq!(super::interrupted(game), [A]);
                    let i = game.guest_index(A).unwrap();
                    assert!(game.as_player_at(lp, i, A, |_, _| ()).is_ok());
                    assert_own_packets(&packets(&a), A, 5);
                    assert!(packets(&b).is_empty());
                    assert_shutdown(game, lp, root, before, &[A]);
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_nested_turn_leaves_the_outer_rotation_flag() {
        use sunrise_gameplay_common::game::commands_common::Target;

        run_with_game_stack(move || {
            with_guests(|game| {
                let [a, b] = ready(game);
                with_guest_body(game, A, |parts| *parts.yaw = 37.0);
                with_guest_body(game, B, |parts| *parts.yaw = -24.0);
                game.with_turn(|game, lp| {
                    game.as_player(lp, A, |game, lp| {
                        assert_eq!(lp.common.pl.yaw, 37.0);
                        game.set_rotation(lp, Target::Player, [42.0, -8.0]);
                        assert!(lp.pl.out.rotation_forced);
                        game.as_player(lp, B, |_, lp| {
                            assert_eq!(lp.common.pl.yaw, -24.0);
                            // BP4-1: a forced rotation belongs to the action that set it.
                            assert!(!lp.pl.out.rotation_forced);
                        })
                        .unwrap();
                        assert!(packets(&b).is_empty());
                        assert!(packets(&a).is_empty());
                        assert_eq!(game.server.players.actor_conn(), Some(A));
                        assert_eq!((lp.common.pl.yaw, lp.common.pl.pitch), (42.0, -8.0));
                        assert!(lp.pl.out.rotation_forced);
                    })
                    .unwrap();

                    let stream = packets(&a);
                    assert!(
                        matches!(&stream[..], [C::PlayerRotation(p)]
                        if p.yaw == 42.0 && p.pitch == -8.0 && !p.relative_yaw && !p.relative_pitch),
                        "outer rotation stream: {stream:?}"
                    );
                    assert!(packets(&b).is_empty());
                    game.as_player(lp, A, |_, _| ()).unwrap();
                    assert!(packets(&a).is_empty() && packets(&b).is_empty());
                    assert!(super::interrupted(game).is_empty());
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_refuses_wrong_and_missing_rows_without_lending_state() {
        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let [a, b] = ready(game);
                game.with_turn(|game, lp| {
                    checkpoint(game, lp, root.path());
                    for index in [1, usize::MAX] {
                        assert_eq!(
                            game.as_player_at(lp, index, A, |_, _| panic!("refused turn ran")),
                            Err::<(), _>(TurnRefused::Gone)
                        );
                        assert_local(game, lp);
                        assert_eq!(record(game, A).common.inventory[0], diamond(2));
                        assert_eq!(record(game, B).common.inventory[0], diamond(3));
                        assert!(super::interrupted(game).is_empty());
                    }
                    assert!(packets(&a).is_empty() && packets(&b).is_empty());
                });
            })
        });
    }

    fn fault_at_cut(cut: Cut) {
        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                game.with_turn(|game, lp| {
                    checkpoint(game, lp, root);
                    let before = [saved_files(root, A), saved_files(root, B)];
                    game.as_player(lp, B, |_, lp| edit(lp, 7)).unwrap();
                    let index = std::sync::Arc::new(Mutex::new(
                        sunrise_mod_runtime::attachments::index::AttachmentIndex::<u32>::default(),
                    ));
                    let local_attachment = game
                        .server
                        .players
                        .header_mut(PlayerKey::CONSOLE)
                        .unwrap()
                        .attachments
                        .bind_index(&index, 99);
                    let a_key = guest(game, A).player;
                    let guest_attachment = game
                        .server
                        .players
                        .header_mut(a_key)
                        .unwrap()
                        .attachments
                        .bind_index(&index, A);
                    let probes = ProbeScope::new();
                    if matches!(cut, Cut::IndexedReturn) {
                        INDEXED_FAULT.set(true);
                    } else {
                        probes.arm(cut, move |_, _| std::panic::panic_any(cut.partial_fault()));
                    }
                    let ran = Cell::new(false);
                    let error = catch_unwind(AssertUnwindSafe(|| {
                        game.as_player(lp, A, |game, lp| {
                            ran.set(true);
                            act(game, lp, A, 5);
                        })
                    }))
                    .unwrap_err();
                    assert_fault(error, cut.partial_fault());
                    let entry = matches!(cut, Cut::Entry);
                    assert_eq!(ran.get(), !entry);
                    // The scope restored its frame on the way out: nothing is left open to recover.
                    assert_eq!(game.server.players.actor_conn(), None);
                    assert_eq!(game.server.players.stack_conns().count(), 0);
                    assert_eq!(game.server.players.check_no_frames(), Ok(()));
                    assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                    // The headers never move: each keeps its own registration whatever the cut.
                    let registration = |game: &crate::game::ServerGame<'_>, key| {
                        game.server
                            .players
                            .header(key)
                            .unwrap()
                            .attachments
                            .registration()
                            .unwrap()
                    };
                    assert!(
                        registration(game, PlayerKey::CONSOLE).same_registration(&local_attachment)
                    );
                    assert!(registration(game, a_key).same_registration(&guest_attachment));
                    assert_local(game, lp);
                    assert_eq!(
                        record(game, A).common.inventory[0],
                        diamond(if entry { 2 } else { 5 })
                    );
                    assert!(record(game, A).body_view().body.motion().is_some());
                    assert_eq!(super::interrupted(game), [A]);
                    let a = packets(&a);
                    let b = packets(&b);
                    if entry {
                        assert!(a.is_empty() && b.is_empty());
                    } else {
                        assert_own_packets(&a, A, 5);
                        assert_eq!(b.len(), 1);
                        assert_sound(&b[0], "sunrise:fixture_12");
                    }
                    assert_shutdown(game, lp, root, before, &[A]);
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_entry_fault_undoes_the_setup() {
        fault_at_cut(Cut::Entry);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_pre_body_return_fault_leaves_loan_after_own_sends() {
        fault_at_cut(Cut::BeforeBodyReturn);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_indexed_return_fault_leaves_the_turn_open_after_body_return() {
        fault_at_cut(Cut::IndexedReturn);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_pre_pop_fault_leaves_the_turn_open_with_returned_body() {
        fault_at_cut(Cut::BeforePop);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_post_pop_fault_keeps_recorded_interruption() {
        fault_at_cut(Cut::AfterPop);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_real_quiet_command_fault_retains_capture_and_source() {
        use sunrise_game_data::text::Text;

        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                game.with_turn(|game, lp| {
                    checkpoint(game, lp, root);
                    let before = [saved_files(root, A), saved_files(root, B)];
                    game.as_player(lp, B, |_, lp| edit(lp, 7)).unwrap();
                    game.ui.registries.permission = 1;
                    game.server.chat_capture = Some(vec![Text::literal("outer capture")]);
                    let probes = ProbeScope::new();
                    probes.arm(Cut::Command, |game, lp| {
                        assert_eq!(game.server.players.actor_conn(), Some(A));
                        assert_eq!(game.ui.registries.permission, 4);
                        assert!(game.server.command_source.as_ref().unwrap().silent);
                        let capture = game.server.chat_capture.as_mut().unwrap();
                        assert!(capture.is_empty());
                        capture.push(Text::literal("bare command capture"));
                        act(game, lp, A, 5);
                        panic!("{BODY}");
                    });
                    let error = catch_unwind(AssertUnwindSafe(|| {
                        game.run_guest_command_told(
                            lp,
                            GuestCommand {
                                conn: A,
                                command: "list".into(),
                                permission: 4,
                                integrated: false,
                                quiet: true,
                            },
                        )
                    }))
                    .unwrap_err();
                    assert_fault(error, BODY);
                    assert_eq!(game.server.players.actor_conn(), None);
                    assert!(game.server.players.stack_conns().next().is_none());
                    // BP4-4: the unwind restores the outer permission instead of leaking the command's.
                    assert_eq!(game.ui.registries.permission, 1);
                    let source = game.server.command_source.as_ref().unwrap();
                    assert!(source.silent);
                    assert_eq!(source.pos, [3.0, 64.0, 5.0]);
                    assert_eq!(
                        game.server
                            .chat_capture
                            .as_ref()
                            .unwrap()
                            .iter()
                            .map(|line| line.plain())
                            .collect::<Vec<_>>(),
                        ["bare command capture"]
                    );
                    assert_own_packets(&packets(&a), A, 5);
                    assert!(packets(&b).is_empty());
                    assert_shutdown(game, lp, root, before, &[A]);
                });
            })
        });
    }

    fn message_fault(late: bool) {
        use sunrise_game_data::text::Text;

        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                game.with_turn(|game, lp| {
                    checkpoint(game, lp, root);
                    let before = [saved_files(root, A), saved_files(root, B)];
                    game.as_player(lp, B, |_, lp| edit(lp, 7)).unwrap();
                    game.server.chat_capture = Some(vec![Text::literal("outer capture")]);
                    let probes = ProbeScope::new();
                    if late {
                        probes.arm(Cut::Stats, |_, _| panic!("{LATE}"));
                    }
                    let raised_body = Cell::new(false);
                    let error = catch_unwind(AssertUnwindSafe(|| {
                        game.as_player_messaged(lp, A, |game, lp| {
                            act(game, lp, A, 5);
                            game.server
                                .chat_capture
                                .as_mut()
                                .unwrap()
                                .push(Text::literal("guest capture"));
                            raised_body.set(true);
                            panic!("{BODY}");
                        })
                    }))
                    .unwrap_err();
                    assert!(raised_body.get());
                    // BP4-3: first fault wins even when a late exit callback also panics.
                    assert_fault(error, BODY);
                    assert_local(game, lp);
                    assert_returned(game, A, 5);
                    assert_eq!(super::interrupted(game), [A]);
                    assert_eq!(
                        game.server
                            .chat_capture
                            .as_ref()
                            .unwrap()
                            .iter()
                            .map(|line| line.plain())
                            .collect::<Vec<_>>(),
                        ["outer capture"]
                    );
                    let mut stream = packets(&a);
                    let expected = Text::literal("guest capture");
                    assert_eq!(
                        stream.pop(),
                        Some(C::SystemChat(play::SystemChat {
                            content: sunrise_sim::lan::data::component_nbt(&expected.component()),
                            overlay: false,
                        }))
                    );
                    assert_own_packets(&stream, A, 5);
                    let stream = packets(&b);
                    assert_eq!(stream.len(), 1);
                    assert_sound(&stream[0], "sunrise:fixture_12");
                    assert_shutdown(game, lp, root, before, &[A]);
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_messaged_body_fault_restores_capture_and_sends_chat() {
        message_fault(false);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_messaged_late_fault_suppresses_body_chat() {
        message_fault(true);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_own_packets_are_held_before_body_return_and_flush_in_order() {
        use sunrise_sim::lan::Holding;

        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let [a, b] = ready(game);
                game.with_turn(|game, lp| {
                    checkpoint(game, lp, root.path());
                    let probes = ProbeScope::new();
                    let seen = Rc::new(Cell::new(false));
                    let observed = seen.clone();
                    probes.arm(Cut::BeforeBodyReturn, move |game, lp| {
                        observed.set(
                            game.server.players.actor_conn() == Some(A)
                                && game.server.players.stack_conns().eq([A])
                                && lp.common.pl.player.is_some()
                                && guest(game, A).sender.queued().0 == 5
                                && guest(game, B).sender.queued().0 == 2,
                        );
                    });
                    let hold = Holding::start();
                    guest(game, A).send(&held_slot(2));
                    game.as_player(lp, A, |game, lp| {
                        act(game, lp, A, 5);
                        lp.pl.out.block_sounds.push((
                            "sunrise:fixture_block".into(),
                            [3.0, 64.0, 5.0],
                            1.0,
                            1.0,
                        ));
                    })
                    .unwrap();
                    guest(game, A).send(&held_slot(3));
                    assert!(seen.get());
                    assert!(a.try_recv().is_err() && b.try_recv().is_err());
                    drop(hold);
                    guest(game, A).sender.flush();
                    guest(game, B).sender.flush();
                    let decode_batch = |rx: &Receiver<Out>| {
                        let Out::Packets(bodies) = rx.try_recv().unwrap() else {
                            panic!("expected a held batch");
                        };
                        assert!(rx.try_recv().is_err());
                        bodies
                            .iter()
                            .map(|body| {
                                let mut input = Reader::new(body);
                                C::decode(input.varint().unwrap(), input.rest()).unwrap()
                            })
                            .collect::<Vec<_>>()
                    };
                    let stream = decode_batch(&a);
                    assert_eq!(stream.len(), 6);
                    assert_eq!(stream[0], held_slot(2));
                    assert_own_packets(&stream[1..5], A, 5);
                    assert_eq!(stream[5], held_slot(3));
                    let stream = decode_batch(&b);
                    assert_eq!(stream.len(), 2);
                    assert_sound(&stream[0], "sunrise:fixture_12");
                    assert!(matches!(&stream[1], C::Sound(p) if p.source == 4
                        && p.sound.1.as_ref().is_some_and(|(name, _)| name == "sunrise:fixture_block")));
                    guest(game, A).send(&held_slot(4));
                    assert!(matches!(a.try_recv().unwrap(), Out::Packet(_)));
                    assert_local(game, lp);
                });
            })
        });
    }

    fn set_scratch(lp: &mut ServerTurn, n: i32) {
        lp.common.pl.mining = Some(sunrise_gameplay_common::game::Mining {
            pos: [n, 64, 5],
            progress: 0.25,
            per_tick: 0.125,
            ticks: n as u32,
        });
        lp.common.pl.use_start = sunrise_gameplay_common::game::item_use_common::UseStart {
            item: diamond(n as u32),
            ticks_set: true,
        };
        lp.common.pl.swing.ticks = n + 20;
        lp.common.pl.mount.jump_ticks = n + 21;
        lp.common.pl.spawn = Some(Vec3::new(f64::from(n), 64.0, 5.0));
        lp.common.pl.sleep_timer = n + 22;
        lp.common.pl.armor[0] = diamond(n as u32 + 23);
        lp.pl.location_armor[1] = diamond(n as u32 + 24);
        lp.pl.applied_modifiers = vec![(String::from("slot"), n.to_string())];
        lp.pl.combat.0.last_damage = i64::from(n) + 25;
        lp.pl.sculk_last_health = Some(n as f32 + 0.5);
        lp.pl.destroy_delay = n as u32;
        lp.common.pl.using = Some((n as usize, 40 + n as u32));
        lp.common.pl.use_duration = n + 1;
        lp.common.pl.use_delay = n as u32 + 2;
        lp.pl.shield_cooldown = n as u32 + 3;
        lp.pl.xp_delay = n as u32 + 4;
        lp.pl.attack_ticks = n + 5;
        lp.pl.attack_item = Some(format!("sunrise:attack_{n}").into());
        lp.common.pl.portal_player.cooldown = n + 6;
        lp.common.pl.experience = sunrise_sim::entities::Experience {
            level: n + 7,
            progress: 0.25,
            total: n + 8,
        };
        lp.common.pl.player_score = n + 9;
        lp.common.pl.death_cause = Some(format!("sunrise:reason_{n}"));
        lp.common.pl.craft_grid[0] = diamond(n as u32);
        lp.common.pl.offhand = diamond(n as u32 + 10);
        lp.common.pl.carried = diamond(n as u32 + 11);
        lp.common.pl.potion_effects.tick_count = n + 10;
        lp.common.pl.potion_effects.list = vec![sunrise_level::effects::EffectInstance::new(
            "speed",
            n + 20,
            0,
        )];
        lp.common.pl.adv_last_inventory = n as u64 + 11;
        lp.pl.adv_levitation = Some(([f64::from(n), 64.0, 5.0], n as u64));
    }

    fn assert_scratch(lp: &ServerTurn, n: i32) {
        let mining = lp.common.pl.mining.as_ref().unwrap();
        assert_eq!(
            (mining.pos, mining.progress, mining.per_tick, mining.ticks),
            ([n, 64, 5], 0.25, 0.125, n as u32)
        );
        assert!(lp.common.pl.use_start.ticks_set);
        assert_eq!(lp.common.pl.use_start.item, diamond(n as u32));
        assert_eq!(
            (
                lp.common.pl.swing.ticks,
                lp.common.pl.mount.jump_ticks,
                lp.common.pl.sleep_timer
            ),
            (n + 20, n + 21, n + 22)
        );
        assert_eq!(lp.common.pl.spawn, Some(Vec3::new(f64::from(n), 64.0, 5.0)));
        assert_eq!(lp.common.pl.armor[0], diamond(n as u32 + 23));
        assert_eq!(lp.pl.location_armor[1], diamond(n as u32 + 24));
        assert_eq!(
            lp.pl.applied_modifiers,
            [(String::from("slot"), n.to_string())]
        );
        assert_eq!(lp.pl.combat.0.last_damage, i64::from(n) + 25);
        assert_eq!(lp.pl.sculk_last_health, Some(n as f32 + 0.5));
        assert_eq!(lp.pl.destroy_delay, n as u32);
        assert_eq!(lp.common.pl.using, Some((n as usize, 40 + n as u32)));
        assert_eq!(lp.common.pl.use_duration, n + 1);
        assert_eq!(lp.common.pl.use_delay, n as u32 + 2);
        assert_eq!(lp.pl.shield_cooldown, n as u32 + 3);
        assert_eq!(lp.pl.xp_delay, n as u32 + 4);
        assert_eq!(lp.pl.attack_ticks, n + 5);
        assert_eq!(
            lp.pl.attack_item.as_deref(),
            Some(format!("sunrise:attack_{n}").as_str())
        );
        assert_eq!(lp.common.pl.portal_player.cooldown, n + 6);
        assert_eq!(
            (
                lp.common.pl.experience.level,
                lp.common.pl.experience.progress,
                lp.common.pl.experience.total
            ),
            (n + 7, 0.25, n + 8)
        );
        assert_eq!(lp.common.pl.player_score, n + 9);
        assert_eq!(
            lp.common.pl.death_cause,
            Some(format!("sunrise:reason_{n}"))
        );
        assert_eq!(lp.common.pl.offhand, diamond(n as u32 + 10));
        assert_eq!(lp.common.pl.carried, diamond(n as u32 + 11));
        assert_eq!(lp.common.pl.potion_effects.tick_count, n + 10);
        assert!(matches!(&lp.common.pl.potion_effects.list[..], [effect]
            if effect.id == "speed" && effect.duration == n + 20));
        assert_eq!(lp.common.pl.adv_last_inventory, n as u64 + 11);
        assert_eq!(
            lp.pl.adv_levitation,
            Some(([f64::from(n), 64.0, 5.0], n as u64))
        );
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_nested_scratch_returns_to_each_actor() {
        use crate::game::server_side::acting_state::{PendingSignEditor, ServerPendingGuestUi};
        run_with_game_stack(move || {
            with_guests(|game| {
                let [_a, _b] = ready(game);
                with_record(game, A, |row| {
                    row.server.known_movement = Vec3::new(2.0, 0.0, 0.0);
                    row.server.permission = 2;
                });
                with_record(game, B, |row| row.server.permission = 3);
                game.with_turn(|game, lp| {
                    set_scratch(lp, 1);
                    game.ui.registries.permission = 4;
                    let outer_ui = ServerPendingGuestUi {
                        sign_editor: Some(PendingSignEditor {
                            pos: (1, 64, 5),
                            front: true,
                        }),
                        lectern: Some((2, 64, 5)),
                        command_block: Some((3, 64, 5)),
                        mount: Some(99),
                        block_open: None,
                    };
                    lp.pl.out.pending_ui = outer_ui.clone();
                    lp.common.pl.swings_started = 40;
                    lp.common.pl.craft_size = 3;
                    lp.pl.craft_table = Some([1, 64, 5]);
                    lp.pl.respawn.legacy = Some(Vec3::new(1.0, 64.0, 5.0));
                    lp.pl.known_movement = Vec3::new(1.0, 0.0, 0.0);
                    game.as_player(lp, A, |_, lp| set_scratch(lp, 2)).unwrap();
                    game.as_player(lp, B, |_, lp| set_scratch(lp, 3)).unwrap();

                    game.as_player(lp, A, |game, lp| {
                        assert_scratch(lp, 2);
                        assert!(lp.pl.action.input.use_item);
                        assert_eq!(game.ui.registries.permission, 2);
                        assert_eq!(lp.pl.out.pending_ui, ServerPendingGuestUi::default());
                        let guest_ui = ServerPendingGuestUi {
                            sign_editor: Some(PendingSignEditor {
                                pos: (6, 64, 5),
                                front: false,
                            }),
                            lectern: Some((7, 64, 5)),
                            command_block: Some((8, 64, 5)),
                            mount: Some(12),
                            block_open: None,
                        };
                        lp.pl.out.pending_ui = guest_ui.clone();
                        assert_eq!(lp.pl.known_movement, Vec3::new(2.0, 0.0, 0.0));
                        assert!(lp.common.pl.craft_grid.iter().all(Option::is_none));
                        assert_eq!(lp.common.pl.craft_size, 2);
                        assert!(lp.pl.craft_table.is_none());
                        lp.common.pl.craft_grid[0] = diamond(12);
                        lp.pl.respawn.legacy = Some(Vec3::new(8.0, 64.0, 5.0));
                        lp.pl.known_movement = Vec3::new(8.0, 0.0, 0.0);
                        lp.common.pl.swings_started += 2;
                        game.as_player(lp, B, |game, lp| {
                            assert_scratch(lp, 3);
                            assert_eq!(game.ui.registries.permission, 3);
                            assert_eq!(lp.pl.out.pending_ui, ServerPendingGuestUi::default());
                            assert!(lp.common.pl.craft_grid.iter().all(Option::is_none));
                            lp.pl.respawn.legacy = Some(Vec3::new(9.0, 64.0, 5.0));
                            assert_eq!(lp.common.pl.swings_started, 42);
                            lp.common.pl.swings_started += 5;
                            set_scratch(lp, 4);
                        })
                        .unwrap();
                        assert_scratch(lp, 2);
                        assert_eq!(lp.common.pl.swings_started, 42);
                        assert_eq!(game.ui.registries.permission, 2);
                        assert_eq!(lp.pl.out.pending_ui, guest_ui);
                        lp.pl.out.pending_ui = ServerPendingGuestUi::default();
                        assert_eq!(lp.common.pl.craft_grid[0], diamond(12));
                        assert_eq!(lp.pl.respawn.legacy, Some(Vec3::new(8.0, 64.0, 5.0)));
                        assert_eq!(lp.pl.known_movement, Vec3::new(8.0, 0.0, 0.0));
                        set_scratch(lp, 5);
                    })
                    .unwrap();
                    assert_scratch(lp, 1);
                    assert_eq!(lp.common.pl.swings_started, 40);
                    assert_eq!(game.ui.registries.permission, 4);
                    assert_eq!(lp.pl.out.pending_ui, outer_ui);
                    assert_eq!(lp.common.pl.craft_grid[0], diamond(1));
                    assert_eq!(lp.common.pl.craft_size, 3);
                    assert_eq!(lp.pl.craft_table, Some([1, 64, 5]));
                    assert_eq!(lp.pl.respawn.legacy, Some(Vec3::new(1.0, 64.0, 5.0)));
                    assert_eq!(lp.pl.known_movement, Vec3::new(1.0, 0.0, 0.0));
                    assert_eq!(
                        record(game, A).server.known_movement,
                        Vec3::new(8.0, 0.0, 0.0)
                    );
                    assert_eq!(
                        (record(game, A).server.swings, record(game, B).server.swings),
                        (2, 5)
                    );
                    assert_eq!(record(game, A).common.craft_grid[0], diamond(5));
                    assert_eq!(record(game, B).common.craft_grid[0], diamond(4));
                    game.as_player(lp, A, |_, lp| assert_scratch(lp, 5))
                        .unwrap();
                    game.as_player(lp, B, |_, lp| assert_scratch(lp, 4))
                        .unwrap();
                    assert_scratch(lp, 1);
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_reads_other_guests_live_for_building() {
        let center = |game: &ServerGame<'_>, x: f64| {
            game.building_boxes(Dim::Overworld)
                .any(|bounds| (bounds.min_position().x + bounds.max_position().x) / 2.0 == x)
        };
        run_with_game_stack(move || {
            with_guests(|game| {
                let [_a, _b] = ready(game);
                game.with_turn(|game, lp| {
                    game.as_player(lp, B, |_, _| ()).unwrap();
                    game.as_player(lp, A, |game, _| {
                        assert!(center(game, 3.0));
                        with_guest_body(game, B, |parts| {
                            parts.body.set_position([11.0, 64.0, 5.0])
                        });
                        // BP4-2: obstacle bounds are read live, with no snapshot to refresh.
                        assert!(!center(game, 3.0));
                        assert!(center(game, 11.0));
                    })
                    .unwrap();
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_nested_attachment_registrations() {
        use std::sync::{Arc, Mutex};
        use sunrise_mod_runtime::attachments::index::AttachmentIndex;

        run_with_game_stack(move || {
            with_guests(|game| {
                let [_a, _b] = ready(game);
                game.with_turn(|game, lp| {
                    game.as_player(lp, A, |_, _| ()).unwrap();
                    game.as_player(lp, B, |_, _| ()).unwrap();
                    let index = Arc::new(Mutex::new(AttachmentIndex::<u32>::default()));
                    let keys = [A, B].map(|conn| guest(game, conn).player);
                    let bind = |game: &mut ServerGame<'_>, key, id| {
                        game.server
                            .players
                            .header_mut(key)
                            .unwrap()
                            .attachments
                            .bind_index(&index, id)
                    };
                    let local = bind(game, PlayerKey::CONSOLE, 99);
                    let attached = [bind(game, keys[0], A), bind(game, keys[1], B)];
                    // The headers never move: the installed actor's is its own, every other keeps its claim, at every depth.
                    let check = |game: &ServerGame<'_>, installed: Option<usize>| {
                        let registration = |key| {
                            game.server
                                .players
                                .header(key)
                                .unwrap()
                                .attachments
                                .registration()
                                .unwrap()
                        };
                        assert!(registration(PlayerKey::CONSOLE).same_registration(&local));
                        for (key, claim) in keys.iter().zip(&attached) {
                            assert!(registration(*key).same_registration(claim));
                        }
                        let header = game.server.players.installed_header().unwrap();
                        let expected = installed.map_or(&local, |at| &attached[at]);
                        assert!(
                            header
                                .attachments
                                .registration()
                                .unwrap()
                                .same_registration(expected)
                        );
                    };
                    game.as_player(lp, A, |game, lp| {
                        check(game, Some(0));
                        game.as_player(lp, B, |game, _| check(game, Some(1)))
                            .unwrap();
                        check(game, Some(0));
                    })
                    .unwrap();
                    check(game, None);
                });
            })
        });
    }

    #[derive(Clone, Debug, PartialEq)]
    enum TailEvent {
        Menu(u128, Option<u128>, [Option<i32>; 2]),
        Teleport(u128, Option<u128>),
    }

    struct TailLog(std::sync::Arc<Mutex<Vec<TailEvent>>>);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for TailLog {
        fn container_opened(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::ContainerOpenedEvent<'_>,
        ) -> mod_api::Flow {
            let scores = host.objective("jumps").map_or([None; 2], |objective| {
                ["guest12", "guest13"]
                    .map(|name| objective.score(host, mod_api::ScoreHolder::Name(name.into())))
            });
            self.0.lock().unwrap().push(TailEvent::Menu(
                event.player,
                host.players().acting_player().map(|player| player.uuid()),
                scores,
            ));
            mod_api::Flow::Continue
        }

        fn player_teleported(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::PlayerTeleportedEvent<'_>,
        ) {
            self.0.lock().unwrap().push(TailEvent::Teleport(
                event.player,
                host.players().acting_player().map(|player| player.uuid()),
            ));
        }
    }

    fn menu_tail(body_and_late_fault: bool) {
        use sunrise_game_data::scoreboard::{RenderType, literal};

        run_with_game_stack(move || {
            let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
            let entry = mod_api::ModEntry::new("turn_tail", Box::new(TailLog(seen.clone())));
            mod_platform::testing::with_mods(vec![entry].into(), || {
                with_guests(|game| {
                    let [a, b] = ready(game);
                    game.with_turn(|game, lp| {
                        let key = (3, 64, 6);
                        put_chest(game, lp, key, None);
                        game.load_scoreboard();
                        let board = &mut game.score.board;
                        assert!(board.add_objective(
                            "jumps",
                            "minecraft.custom:minecraft.jump",
                            literal("Jumps"),
                            RenderType::Integer,
                            false,
                            None
                        ));
                        board.score_mut("guest12", "jumps").value = 40;
                        board.score_mut("guest13", "jumps").value = 90;
                        let probes = ProbeScope::new();
                        if body_and_late_fault {
                            probes.arm(Cut::Stats, |game, _| {
                                assert_eq!(game.server.players.actor_conn(), None);
                                assert_eq!(game.server.teleport_notes.len(), 1);
                                panic!("{LATE}");
                            });
                        }
                        let queued = Cell::new(false);
                        let turn = catch_unwind(AssertUnwindSafe(|| {
                            game.as_player(lp, A, |game, lp| {
                                lp.common.pl.stats.add("custom", STAT, 7);
                                game.open_ender_chest(lp, key);
                                game.server.teleport_notes.push(TeleportNote {
                                    conn: B,
                                    uuid: u128::from(B),
                                    name: "guest13".into(),
                                    from: [3.0, 64.0, 4.0],
                                    to: [3.0, 64.0, 5.0],
                                    dimension: "minecraft:overworld".into(),
                                });
                                queued.set(true);
                                if body_and_late_fault {
                                    panic!("{BODY}");
                                }
                            })
                        }));
                        assert!(queued.get());
                        if body_and_late_fault {
                            // BP4-3: the body's fault outranks the late delivery's.
                            assert_fault(turn.unwrap_err(), BODY);
                            assert!(seen.lock().unwrap().is_empty());
                            assert!(packets(&a).is_empty() && packets(&b).is_empty());
                            assert!(guest(game, A).menu.is_none());
                            assert_eq!(game.server.teleport_notes.len(), 1);
                            assert_eq!(super::interrupted(game), [A]);
                            assert_eq!(
                                game.score.board.score("guest12", "jumps").unwrap().value,
                                40
                            );
                        } else {
                            assert_eq!(turn.unwrap(), Some(()));
                            assert_eq!(
                                *seen.lock().unwrap(),
                                [
                                    TailEvent::Menu(12, Some(12), [Some(47), Some(90)]),
                                    TailEvent::Teleport(13, Some(13)),
                                ]
                            );
                            assert!(matches!(
                                &packets(&a)[..],
                                [C::OpenScreen(_), C::ContainerSetContent(_)]
                            ));
                            assert!(packets(&b).is_empty());
                            assert!(game.server.teleport_notes.is_empty());
                            assert!(super::interrupted(game).is_empty());
                        }
                    });
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_stats_precede_menu_and_cross_guest_teleport_notification() {
        menu_tail(false);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_body_and_late_fault_suppress_pending_menu() {
        menu_tail(true);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_interrupted_integrated_owner_preserves_file_and_legacy_player() {
        use crate::game::server_side::lan::Owner;
        use std::sync::Arc;
        use sunrise_core::nbt::parse_snbt;
        use sunrise_sim::save::{LevelShape, SaveDir, read_dat, write_dat};

        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [_a, _b] = ready(game);
                game.with_turn(|game, lp| {
                    checkpoint(game, lp, root);
                    let before = saved_files(root, A);
                    game.options.execution_role = ExecutionRole::IntegratedServer;
                    game.server.lan.as_mut().unwrap().owner = Some(Owner {
                        uuid: A.into(),
                        saved: None,
                    });
                    game.level.player_uuid = Some([0, 0, 0, A as i32]);
                    lp.lv.save.0 = Arc::new(SaveDir::new(
                        root.to_path_buf(),
                        LevelShape::OVERWORLD,
                        Some(Default::default()),
                    ));
                    game.server.world_adopted = true;
                    game.server.session.0.publish_tables();
                    game.level.name = "guest turn checkpoint".into();

                    let (seed, _) = parse_snbt("{Data:{Player:{XpLevel:17}}}").unwrap();
                    let level_file = root.join("level.dat");
                    write_dat(&level_file, seed).unwrap();
                    let fault = catch_unwind(AssertUnwindSafe(|| {
                        game.as_player(lp, A, |game, lp| {
                            act(game, lp, A, 5);
                            panic!("{BODY}");
                        })
                    }))
                    .unwrap_err();
                    assert_fault(fault, BODY);
                    assert!(!game.server.crash_save.keep_owner_file);
                    game.finish_server_save(lp, false, true).unwrap();

                    assert_eq!(saved_files(root, A), before);
                    assert_saved(root, A, 2);
                    let (expected, _) = parse_snbt("{XpLevel:17}").unwrap();
                    let level = read_dat(&level_file).unwrap();
                    assert_eq!(level.get("Data").unwrap().get("Player"), Some(&expected));
                    assert_ne!(
                        std::fs::read(level_file).unwrap(),
                        std::fs::read(root.join("level.dat_old")).unwrap()
                    );
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_commits_body_mirrors_and_consumes_damage_and_teleport_flags() {
        run_with_game_stack(move || {
            with_guests(|game| {
                let [a, b] = ready(game);
                with_guest_body(game, A, |parts| parts.body.set_sprinting(true));
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(A, |g| g.vehicle_good = Some([1.0, 2.0, 3.0]))
                    .unwrap();
                game.with_turn(|game, lp| {
                    game.as_player(lp, A, |_, lp| {
                        let body = lp.common.pl.player.as_mut().unwrap();
                        assert!(body.sprinting);
                        body.sprinting = false;
                        body.fall_flying = true;
                        body.set_loaded_health(11.0);
                        body.health.food.food = 12;
                        body.health.food.saturation = 3.5;
                        body.health.indicated_dir = Some(17.0);
                        body.position = Vec3::new(4.5, 65.0, 6.0);
                        body.teleported = true;
                        body.teleported_delta = [true, false, true];
                    })
                    .unwrap();
                    let view = record(game, A).body_view().body;
                    assert!(!view.sprinting() && view.fall_flying());
                    assert_eq!(
                        (view.health(), view.food(), view.saturation()),
                        (11.0, 12, 3.5)
                    );
                    assert!(guest(game, A).vehicle_good.is_none());
                    assert_eq!(view.position(), [4.5, 65.0, 6.0]);
                    let body = view.motion().unwrap();
                    assert!(!body.sprinting && !body.teleported);
                    assert_eq!(body.teleported_delta, [false; 3]);
                    assert!(body.health.indicated_dir.is_none());
                    let stream = packets(&a);
                    assert!(
                        matches!(&stream[..], [C::HurtAnimation(h), C::PlayerPosition(p)]
                    if h.id == 12 && h.yaw == 17.0 && p.position == [4.5, 65.0, 6.0]
                        && p.relatives == (play::relative::DELTA_X | play::relative::DELTA_Z))
                    );
                    assert!(packets(&b).is_empty());
                });
            })
        });
    }

    fn put_chest(
        game: &mut ServerGame<'_>,
        lp: &mut ServerTurn,
        key: (i32, i32, i32),
        item: Option<ItemStack>,
    ) {
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:ender_chest")
            .unwrap();
        let world = &mut lp.common.lv.world;
        if !world.chunks.contains_key(&(0, 0)) {
            world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
        }
        world.set(key.0, key.1, key.2, chest).unwrap();
        let mut slots = vec![None; 27];
        slots[0] = item;
        world.block_entities.insert(key, BlockEntity::Chest(slots));
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_ender_menu_opens_on_the_chest_of_the_turns_level() {
        run_with_game_stack(move || {
            with_guests(|game| {
                let scratch = tempfile::tempdir().unwrap();
                let [a, b] = ready(game);
                game.with_turn(|game, lp| {
                    game.server.session.install_fixture_root(scratch.path());
                    game.ensure_datapacks(lp);
                    game.build_registries();
                    const KEY: (i32, i32, i32) = (3, 64, 6);
                    const OUTER_CHEST: (i32, i32, i32) = (4, 64, 6);
                    assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                    put_chest(game, lp, KEY, None);
                    put_chest(game, lp, OUTER_CHEST, None);
                    let source_identity = lp.common.lv.world.block_entities.generation(&KEY).unwrap();
                    let nether = game.test_admit(
                        lp,
                        crate::game::server_side::admission::LevelChoice::fixture(Dim::Nether),
                    );
                    game.run_in_level(lp, nether, |game, lp| {
                        put_chest(game, lp, KEY, diamond(23));
                    })
                    .unwrap();

                    lp.pl.ender_items[0] = diamond(11);
                    game.open_ender_chest(lp, OUTER_CHEST);
                    with_record(game, A, |row| row.server.ender_items[0] = diamond(15));
                    game.as_player(lp, A, |game, lp| {
                        game.open_ender_chest(lp, KEY);
                        lp.pl.ender_items[0] = diamond(16);
                    })
                    .unwrap();

                    assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                    assert!(game.server.players.stack_conns().next().is_none());
                    assert!(super::interrupted(game).is_empty());
                    assert_eq!(lp.common.pl.container, Some(OUTER_CHEST));
                    assert_eq!(lp.pl.ender_open.map(|open| open.pos), Some(OUTER_CHEST));
                    assert_eq!(lp.pl.ender_items[0], diamond(11));
                    assert_eq!(record(game, A).server.ender_items[0], diamond(16));
                    let row = guest(game, A);
                    assert_eq!(row.dimension, "minecraft:overworld");
                    let menu = row.menu.as_ref().unwrap();
                    assert_eq!(menu.slots, Slots::Ender);
                    assert_eq!(menu.pos, Some(KEY));
                    assert_eq!(
                        lp.common.lv.world.block_entities.generation(&KEY),
                        Some(source_identity)
                    );
                    assert_eq!(menu.active_chest, Some(source_identity));
                    assert_eq!(&*menu.registry_id, "minecraft:generic_9x3");
                    let host = game.server.lan.as_ref().unwrap();
                    let diamond_id = host
                        .hub
                        .registry_id("minecraft:item", "minecraft:diamond")
                        .unwrap();
                    let menu_id = host
                        .hub
                        .registry_id("minecraft:menu", "minecraft:generic_9x3")
                        .unwrap();
                    let stream = packets(&a);
                    assert!(
                        matches!(&stream[..], [C::OpenScreen(open), C::ContainerSetContent(content)]
                    if open.container == 1 && content.container == 1 && open.menu == menu_id
                                && content.items.first().and_then(Option::as_ref)
                                    .is_some_and(|slot| slot.count == 16 && slot.item == diamond_id)),
                        "ender chest open stream: {stream:?}"
                    );
                    assert!(packets(&b).is_empty());

                    let nether_chest = game
                        .run_in_level(lp, nether, |_, lp| {
                            match lp.common.lv.world.block_entities.get(&KEY) {
                                Some(BlockEntity::Chest(items)) => items[0].clone(),
                                _ => panic!("nether chest disappeared"),
                            }
                        })
                        .unwrap();
                    assert_eq!(nether_chest, diamond(23));
                });
            })
        });
    }
}

#[test]
#[ignore = "daily"]
fn stalled_shutdown_holds_world_session_until_pin_releases_and_resume_completes() {
    with_guests(|game| {
        let root = tempfile::tempdir().unwrap();
        let pin = game.with_turn(|game, lp| {
            game.server
                .session
                .0
                .set_lock(sunrise_sim::save::SessionLock::acquire(root.path()).unwrap());
            game.server.world_adopted = true;
            let id = game.test_admit_dim(lp, sunrise_gameplay_common::game::Dim::Overworld);
            game.server.levels.0.pin(lp, id).unwrap()
        });

        let err = game
            .run_server_lifecycle(false, |_| Ok(super::ServerRunOutcome::Orderly))
            .unwrap_err();
        assert!(
            err.to_string().contains("world session stays open"),
            "unexpected shutdown error: {err}"
        );
        assert!(game.has_retained_shutdown());
        assert!(game.server.session.0.has_retained_shutdown());
        assert!(game.server.session.0.locked());
        assert!(game.server.session.0.release().is_err());
        assert!(sunrise_sim::save::SessionLock::acquire(root.path()).is_err());

        drop(pin);

        match game.resume_shutdown() {
            super::Resumed::Done(res) => res.unwrap(),
            super::Resumed::Idle => panic!("expected parked shutdown to resume"),
            super::Resumed::Open { .. } => panic!("expected shutdown to complete after pin drop"),
            super::Resumed::Faulted(msg) => panic!("unexpected recovery fault: {msg}"),
        }
        assert!(!game.has_retained_shutdown());
        assert!(!game.server.session.0.has_retained_shutdown());
        assert!(!game.server.session.0.locked());
        assert!(sunrise_sim::save::SessionLock::acquire(root.path()).is_ok());
    });
}

#[test]
#[ignore = "daily"]
fn resume_shutdown_panic_retains_server_and_continuation_until_recovery() {
    use sunrise_gameplay_common::game::integrated_link::RetainedShutdownReply;

    with_guests(|game| {
        let root = tempfile::tempdir().unwrap();
        let pin = game.with_turn(|game, lp| {
            game.server
                .session
                .0
                .set_lock(sunrise_sim::save::SessionLock::acquire(root.path()).unwrap());
            game.server.world_adopted = true;
            let id = game.test_admit_dim(lp, sunrise_gameplay_common::game::Dim::Overworld);
            game.server.levels.0.pin(lp, id).unwrap()
        });

        let err = game
            .run_server_lifecycle(false, |_| Ok(super::ServerRunOutcome::Orderly))
            .unwrap_err();
        assert!(err.to_string().contains("world session stays open"));
        assert!(game.has_retained_shutdown());

        let reply = game.with_turn(|game, _lp| {
            crate::game::server_side::integrated::drive_retained_shutdown_pass(game)
        });
        assert!(matches!(reply, RetainedShutdownReply::Failed(_)));
        assert!(game.has_retained_shutdown());
        assert!(game.server.session.0.has_retained_shutdown());
        assert!(game.server.session.0.locked());
        assert!(sunrise_sim::save::SessionLock::acquire(root.path()).is_err());

        drop(pin);

        let completed = crate::game::server_side::integrated::drive_retained_shutdown_pass(game);
        assert_eq!(completed, RetainedShutdownReply::Completed);
        assert!(!game.has_retained_shutdown());
        assert!(!game.server.session.0.has_retained_shutdown());
        assert!(!game.server.session.0.locked());
        assert!(sunrise_sim::save::SessionLock::acquire(root.path()).is_ok());
    });
}

#[test]
#[ignore = "daily"]
fn initial_shutdown_turn_rest_fault_retains_server_until_recovery() {
    use sunrise_gameplay_common::game::integrated_link::RetainedShutdownReply;

    with_guests(|game| {
        let root = tempfile::tempdir().unwrap();
        let pin = game.with_turn(|game, lp| {
            game.server
                .session
                .0
                .set_lock(sunrise_sim::save::SessionLock::acquire(root.path()).unwrap());
            game.server.world_adopted = true;
            let id = game.test_admit_dim(lp, sunrise_gameplay_common::game::Dim::Overworld);
            game.server.levels.0.pin(lp, id).unwrap()
        });

        let err = game
            .run_server_lifecycle(false, |game| {
                game.server.console_lease_depth = 1;
                Ok(super::ServerRunOutcome::Orderly)
            })
            .unwrap_err();
        assert!(
            err.to_string().contains("the server shutdown panicked")
                && err.to_string().contains("console body is still leased"),
            "unexpected shutdown error: {err}"
        );
        assert!(game.has_retained_shutdown());
        assert!(game.server.session.0.has_retained_shutdown());
        assert!(game.server.session.0.locked());
        assert!(game.server.session.0.release().is_err());
        assert!(sunrise_sim::save::SessionLock::acquire(root.path()).is_err());

        let faulted = crate::game::server_side::integrated::drive_retained_shutdown_pass(game);
        assert!(matches!(faulted, RetainedShutdownReply::Failed(_)));
        assert!(game.has_retained_shutdown());
        assert!(game.server.session.0.has_retained_shutdown());
        assert!(game.server.session.0.locked());

        game.server.console_lease_depth = 0;

        let still_held = crate::game::server_side::integrated::drive_retained_shutdown_pass(game);
        assert_eq!(still_held, RetainedShutdownReply::Retained);
        assert!(game.has_retained_shutdown());
        assert!(game.server.session.0.has_retained_shutdown());
        assert!(game.server.session.0.locked());

        drop(pin);

        let completed = crate::game::server_side::integrated::drive_retained_shutdown_pass(game);
        assert_eq!(completed, RetainedShutdownReply::Completed);
        assert!(!game.has_retained_shutdown());
        assert!(!game.server.session.0.has_retained_shutdown());
        assert!(!game.server.session.0.locked());
        assert!(sunrise_sim::save::SessionLock::acquire(root.path()).is_ok());
    });
}

#[test]
#[ignore = "daily"]
fn initial_shutdown_turn_entry_refusal_retains_server_until_recovery() {
    use sunrise_gameplay_common::game::integrated_link::RetainedShutdownReply;

    with_guests(|game| {
        let root = tempfile::tempdir().unwrap();
        let err = game.with_turn(|game, lp| {
            game.server
                .session
                .0
                .set_lock(sunrise_sim::save::SessionLock::acquire(root.path()).unwrap());
            game.server.world_adopted = true;
            let _ = game.test_admit_dim(lp, sunrise_gameplay_common::game::Dim::Overworld);
            game.run_server_lifecycle(false, |_| Ok(super::ServerRunOutcome::Orderly))
                .unwrap_err()
        });
        assert!(
            err.to_string().contains("already inside a turn"),
            "unexpected shutdown error: {err}"
        );
        assert!(game.has_retained_shutdown());
        assert!(game.server.session.0.has_retained_shutdown());
        assert!(game.server.session.0.locked());
        assert!(game.server.session.0.release().is_err());
        assert!(sunrise_sim::save::SessionLock::acquire(root.path()).is_err());

        let completed = crate::game::server_side::integrated::drive_retained_shutdown_pass(game);
        assert_eq!(completed, RetainedShutdownReply::Completed);
        assert!(!game.has_retained_shutdown());
        assert!(!game.server.session.0.has_retained_shutdown());
        assert!(!game.server.session.0.locked());
        assert!(sunrise_sim::save::SessionLock::acquire(root.path()).is_ok());
    });
}

#[test]
#[ignore = "daily"]
fn integrated_handoff_catches_unwind_and_recovers_retained_shutdown() {
    use std::sync::{Arc, atomic::Ordering, mpsc::channel};
    use std::time::Duration;
    use sunrise_gameplay_common::game::integrated_link::{
        Flags, RetainedShutdownReply, has_retained_integrated_server,
        resume_retained_integrated_server,
    };

    with_guests(|game| {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().to_path_buf();
        let flags = Arc::new(Flags::default());
        let driver_flags = flags.clone();
        let (ready_tx, ready_rx) = channel();

        let driver = std::thread::spawn(move || {
            let ready_err: String = match ready_rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Err(msg)) => msg,
                Ok(Ok(_)) => panic!("retained handoff must not report ready"),
                Err(error) => panic!("handoff did not notify ready: {error}"),
            };
            let finished = driver_flags.finished.load(Ordering::Acquire);
            let retained = driver_flags.retained_shutdown.load(Ordering::Acquire);
            let id = driver_flags.retained_id.load(Ordering::Acquire);
            let registered_before = has_retained_integrated_server(id);
            let failure_msg = driver_flags.failure.lock().unwrap().clone();
            let lock_held_before = sunrise_sim::save::SessionLock::acquire(&root_path).is_err();
            let reply = resume_retained_integrated_server(id);
            let registered_after = has_retained_integrated_server(id);

            assert!(
                ready_err.contains("post-lifecycle unwind"),
                "unexpected ready error: {ready_err}"
            );
            assert!(finished);
            assert!(retained);
            assert_ne!(id, 0);
            assert!(registered_before);
            assert!(
                failure_msg
                    .as_deref()
                    .is_some_and(|msg| msg.contains("post-lifecycle unwind")),
                "unexpected flags.failure: {failure_msg:?}"
            );
            assert!(lock_held_before);
            assert_eq!(reply, Some(RetainedShutdownReply::Completed));
            assert!(!registered_after);
        });

        let err = crate::game::server_side::integrated::run_integrated_with_retained_handoff(
            game,
            &flags,
            &ready_tx,
            |game| {
                game.with_turn(|game, lp| {
                    game.server
                        .session
                        .0
                        .set_lock(sunrise_sim::save::SessionLock::acquire(root.path()).unwrap());
                    game.server.world_adopted = true;
                    let _ = game.test_admit_dim(lp, sunrise_gameplay_common::game::Dim::Overworld);
                    assert!(
                        game.run_server_lifecycle(false, |_| Ok(super::ServerRunOutcome::Orderly))
                            .is_err()
                    );
                });
                panic!("post-lifecycle unwind");
            },
        )
        .unwrap_err();

        driver.join().unwrap();
        assert!(
            err.to_string().contains("post-lifecycle unwind"),
            "unexpected handoff error: {err}"
        );
        assert!(!game.has_retained_shutdown());
        assert!(!game.server.session.0.has_retained_shutdown());
        assert!(!game.server.session.0.locked());
        assert!(sunrise_sim::save::SessionLock::acquire(root.path()).is_ok());
    });
}

pub(in crate::game) use exit_contract::{
    Cut, ProbeScope, indexed_return_probe, landing_probe, probe,
};
