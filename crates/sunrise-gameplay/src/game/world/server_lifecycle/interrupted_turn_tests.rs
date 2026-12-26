//! #2704: a crash save never writes the half-done turn of a player a panic interrupted.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use {
    crate::game::native_guest_turn_tests::with_guests,
    sunrise_gameplay_common::game::execution_role::ExecutionRole,
};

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
fn taking_turn(game: &mut crate::game::ServerGame<'_>) {
    game.inventory[0] = Some(sunrise_items::items::ItemStack {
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
    with_guests(|game| {
        game.options.execution_role = ExecutionRole::DedicatedServer;
        let root = tempfile::tempdir().unwrap();
        let root = root.path().to_path_buf();
        game.server.world_root = root.clone();
        game.server.save.0 = std::sync::Arc::new(sunrise_sim::save::SaveDir::new(
            root.clone(),
            sunrise_sim::save::LevelShape::OVERWORLD,
            Some(Default::default()),
        ));
        game.level.name = "interrupted turn".into();
        game.server.session_lock.0 = Some(sunrise_sim::save::SessionLock::acquire(&root).unwrap());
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
        let read = |uuid: u128| {
            (
                std::fs::read(player_file(&root, uuid)).unwrap(),
                std::fs::read(advancements_file(&root, uuid)).unwrap(),
            )
        };
        let (before_12, before_13) = (read(12), read(13));
        // Guest 12 rides a boat alone; a save would move it into the player file.
        let boat = 700;
        game.entities
            .boats
            .push(sunrise_gameplay_common::game::boats_common::Boat::new(
                boat,
                "oak".into(),
                sunrise_core::geometry::Vec3::ZERO,
                0.0,
            ));
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| guest.vehicle = Some(boat))
            .unwrap();

        let panic = catch_unwind(AssertUnwindSafe(|| {
            if matches!(interruption, Interruption::Nested) {
                game.as_guest(12, |outer| outer.as_guest(13, taking_turn));
            } else {
                game.as_guest(12, taking_turn);
            }
        }))
        .expect_err("the panic still propagates out of the turn helpers");
        assert_eq!(
            crate::game::dedicated::panic_message(panic.as_ref()),
            "engine panic in a turn"
        );
        assert!(game.server.lan_guest_swaps.is_empty() && game.server.lan_acting.is_none());

        let initially_interrupted: &[u32] = match interruption {
            Interruption::Nested => &[12, 13],
            _ => &[12],
        };
        assert_eq!(game.server.interrupted_turns, initially_interrupted);

        let mode_panic = matches!(interruption, Interruption::ModePanic);
        if matches!(interruption, Interruption::AfterFirstCheckpoint) {
            game.exclude_interrupted_players(false, |_| {});
            assert!(game.server.crash_save.excludes(12));
            assert!(!game.server.crash_save.excludes(13));
            let panic = catch_unwind(AssertUnwindSafe(|| game.as_guest(13, taking_turn)))
                .expect_err("the later turn must also unwind");
            let message = crate::game::dedicated::panic_message(panic.as_ref());
            assert_eq!(message, "engine panic in a turn");
            assert!(game.server.lan_guest_swaps.is_empty() && game.server.lan_acting.is_none());
            assert_eq!(game.server.interrupted_turns, [12, 13]);
            game.finish_server_save(true, false).unwrap();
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
        }

        assert_eq!(
            read(12),
            before_12,
            "the interrupted player keeps the last saved files"
        );
        assert!(
            game.entities.boats.iter().any(|b| b.core.id == boat),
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
        ServerGame, native_guest_turn_tests::place_host, server_side::server_travel::TeleportNote,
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

    type Probe = Box<dyn FnOnce(&mut ServerGame<'_>)>;
    type Probes = [Option<Probe>; 8];
    type LandingProbe = Box<dyn FnMut(&ServerGame<'_>, sunrise_core::position::BlockPos)>;

    thread_local! {
        static PROBES: RefCell<Probes> = RefCell::new(Default::default());
        static LANDING_PROBE: RefCell<Option<LandingProbe>> = const { RefCell::new(None) };
        static INDEXED_FAULT: Cell<bool> = const { Cell::new(false) };
    }

    pub(in crate::game) fn probe(game: &mut ServerGame<'_>, cut: Cut) {
        if let Some(probe) = PROBES.with_borrow_mut(|probes| probes[cut as usize].take()) {
            probe(game);
        }
    }

    pub(in crate::game) fn indexed_return_probe() {
        if INDEXED_FAULT.replace(false) {
            std::panic::panic_any(Cut::IndexedReturn.partial_fault());
        }
    }

    pub(in crate::game) fn landing_probe(
        game: &ServerGame<'_>,
        pos: sunrise_core::position::BlockPos,
    ) {
        if let Some(mut visit) = LANDING_PROBE.with_borrow_mut(Option::take) {
            visit(game, pos);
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
            probe: impl FnOnce(&mut ServerGame<'_>) + 'static,
        ) {
            PROBES.with_borrow_mut(|probes| {
                assert!(probes[cut as usize].replace(Box::new(probe)).is_none());
            });
        }

        pub(in crate::game) fn arm_landing(
            &self,
            visit: impl FnMut(&ServerGame<'_>, sunrise_core::position::BlockPos) + 'static,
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
                    g.food = 18;
                })
                .unwrap();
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

    fn diamond(count: u32) -> Option<ItemStack> {
        Some(ItemStack::new("minecraft:diamond", count))
    }

    fn edit(game: &mut ServerGame<'_>, count: u32) {
        game.inventory[0] = diamond(count);
        game.server.ender_items[0] = diamond(count + 10);
        game.stats.reset("custom", STAT);
        game.stats.add("custom", STAT, count as i32);
        game.adv.progress.revoke("sunrise:exit_fixture", "mark");
        game.adv
            .progress
            .grant("sunrise:exit_fixture", "mark", &advancement_date(count));
    }

    fn advancement_date(count: u32) -> String {
        format!("2026-11-30 13:00:{count:02} +0000")
    }

    fn checkpoint(game: &mut ServerGame<'_>, root: &Path) {
        game.options.execution_role = ExecutionRole::DedicatedServer;
        game.server.world_root = root.to_path_buf();
        assert!(!game.advancement_tree().list.is_empty());
        game.as_guest(A, |game| edit(game, 2)).unwrap();
        game.as_guest(B, |game| edit(game, 3)).unwrap();
        game.save_leaving_guests();
        for (conn, count) in [(A, 2), (B, 3)] {
            assert_saved(root, conn, count);
        }

        place_host(game);
        edit(game, 1);
        game.selected = 8;
        game.eye = 1.25;
        game.yaw = 21.0;
        game.pitch = -6.0;
        game.entity_reach = 7.0;
        game.block_reach = 9.0;
        game.server.known_movement = Vec3::new(1.0, 2.0, 3.0);
        game.server.guest_packets.push(held_slot(8));
        game.server.guest_entity_events.push(27);
        game.server.guest_equipment_breaks.push(48);
        game.server
            .guest_cooldowns
            .push(("sunrise:outer".into(), 19));
        game.server
            .guest_player_sounds
            .push(("sunrise:outer_player".into(), [0.0; 3], 0.5, 0.8));
        game.server
            .guest_block_sounds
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
        assert!(playerdata::load(&mut reopened, root));
        assert_eq!(reopened.inventory[0], diamond(count));
        assert_eq!(reopened.ender_items[0], diamond(count + 10));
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

    fn act(game: &mut ServerGame<'_>, conn: u32, count: u32) {
        assert_eq!(game.server.lan_acting, Some(conn));
        assert_eq!(game.player.as_ref().unwrap().entity_id, conn as i32);
        assert!(game.server.audio_capture_active);
        assert_eq!(game.server.pending_sounds, [shared_sound()]);
        edit(game, count);
        game.player.as_mut().unwrap().health.food.food = 12;
        game.selected = count as usize;
        game.server.guest_packets.push(held_slot(count as i32));
        game.server.guest_entity_events.push(9);
        game.server.guest_equipment_breaks.push(47);
        game.server
            .guest_cooldowns
            .push(("sunrise:exit_fixture".into(), count as i32));
        game.server.guest_player_sounds.push((
            format!("sunrise:fixture_{conn}"),
            [3.0, 64.0, 5.0],
            1.0,
            1.0,
        ));
    }

    fn assert_returned(game: &ServerGame<'_>, conn: u32, count: u32) {
        let row = guest(game, conn);
        assert_eq!(row.inventory[0], diamond(count));
        assert_eq!(row.ender_items[0], diamond(count + 10));
        assert_eq!(row.selected, count as usize);
        assert_eq!(row.food, 12);
        assert_eq!(row.motion.as_ref().unwrap().entity_id, conn as i32);
        let play = &game.server.lan.as_ref().unwrap().play[&conn];
        assert_eq!(play.stats.get("custom", STAT), count as i32);
    }

    fn shared_sound() -> sunrise_game_data::sound_source::ServerSound {
        sunrise_game_data::sound_source::ServerSound::new(
            "sunrise:shared",
            [1.0, 2.0, 3.0],
            0.5,
            0.75,
        )
    }

    fn assert_local(game: &ServerGame<'_>) {
        assert!(game.server.lan_guest_swaps.is_empty());
        assert!(game.server.lan_displaced_players.0.is_empty());
        assert_eq!(game.server.lan_acting, None);
        assert_eq!(game.player.as_ref().unwrap().entity_id, 99);
        assert_eq!(game.inventory[0], diamond(1));
        assert_eq!(game.server.ender_items[0], diamond(11));
        assert_eq!(game.stats.get("custom", STAT), 1);
        assert_eq!(game.selected, 8);
        assert_eq!((game.yaw, game.pitch), (21.0, -6.0));
        assert_eq!(
            (game.eye, game.entity_reach, game.block_reach),
            (1.25, 7.0, 9.0)
        );
        assert_eq!(game.server.known_movement, Vec3::new(1.0, 2.0, 3.0));
        assert!(matches!(&game.server.guest_packets[..], [C::SetHeldSlot(p)] if p.slot == 8));
        assert_eq!(game.server.guest_entity_events, [27]);
        assert_eq!(game.server.guest_equipment_breaks, [48]);
        assert!(
            matches!(&game.server.guest_cooldowns[..], [(group, 19)] if &**group == "sunrise:outer")
        );
        assert_eq!(
            game.server.guest_player_sounds,
            [("sunrise:outer_player".to_owned(), [0.0; 3], 0.5, 0.8)]
        );
        assert_eq!(
            game.server.guest_block_sounds,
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

    fn early_state_is_intact(game: &ServerGame<'_>) -> bool {
        game.server.lan_acting == Some(A)
            && game.server.lan_guest_swaps == [A]
            && game.server.interrupted_turns == [A]
            && game.inventory[0] == diamond(5)
            && game.server.lan.as_ref().is_some_and(|host| {
                !host.play.contains_key(&A)
                    && host
                        .hub
                        .guest(A)
                        .is_some_and(|g| g.motion.is_none() && g.food == 18)
            })
    }

    fn assert_fault(payload: Box<dyn std::any::Any + Send>, expected: &str) {
        assert_eq!(
            crate::game::dedicated::panic_message(payload.as_ref()),
            expected
        );
    }

    fn assert_shutdown(
        game: &mut ServerGame<'_>,
        root: &Path,
        before: [[Vec<u8>; 3]; 2],
        interrupted: &[u32],
    ) {
        game.finish_server_save(true, !interrupted.is_empty())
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
                checkpoint(game, root);
                let before = [saved_files(root, A), saved_files(root, B)];
                game.as_guest(B, |game| edit(game, 7)).unwrap();
                assert!(packets(&a).is_empty());
                assert!(packets(&b).is_empty());

                let probes = ProbeScope::new();
                let early_state = Rc::new(Cell::new(None));
                if early {
                    let seen = early_state.clone();
                    probes.arm(Cut::Early, move |game| {
                        seen.set(Some(early_state_is_intact(game)));
                        panic!("{EARLY}");
                    });
                }
                if late {
                    probes.arm(Cut::Stats, |game| {
                        assert_local(game);
                        assert_returned(game, A, 5);
                        assert_eq!(game.server.interrupted_turns, [A]);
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
                    game.as_guest(A, |game| {
                        act(game, A, 5);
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
                assert_local(game);
                assert_returned(game, A, 5);
                assert_eq!(game.server.interrupted_turns, [A]);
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
                assert_shutdown(game, root, before, &[A]);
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
        fault_case(true, false, true, LATE);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_late_callback_fault_supersedes_early_callback_fault() {
        fault_case(false, true, true, LATE);
    }

    fn nested_case(inner_fault: bool) {
        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                checkpoint(game, root);
                let before = [saved_files(root, A), saved_files(root, B)];
                game.as_guest(A, |game| {
                    act(game, A, 5);
                    assert!(packets(&a).is_empty());
                    assert!(packets(&b).is_empty());
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        game.as_guest(B, |game| {
                            act(game, B, 7);
                            if inner_fault {
                                panic!("{BODY}");
                            }
                        })
                    }));
                    if inner_fault {
                        assert_fault(result.unwrap_err(), BODY);
                        assert_eq!(game.server.interrupted_turns, [A, B]);
                    } else {
                        assert_eq!(result.unwrap(), Some(()));
                        assert!(game.server.interrupted_turns.is_empty());
                    }

                    assert_eq!(game.server.lan_guest_swaps, [A]);
                    assert_eq!(game.server.lan_acting, Some(A));
                    assert_eq!(game.player.as_ref().unwrap().entity_id, 12);
                    assert_eq!(game.inventory[0], diamond(5));
                    assert_eq!(game.server.ender_items[0], diamond(15));
                    assert_eq!(game.stats.get("custom", STAT), 5);
                    assert!(
                        matches!(&game.server.guest_packets[..], [C::SetHeldSlot(p)] if p.slot == 5)
                    );
                    assert!(guest(game, A).motion.is_none());
                    assert!(!game.server.lan.as_ref().unwrap().play.contains_key(&A));
                    assert_returned(game, B, 7);

                    let stream = packets(&a);
                    assert_eq!(stream.len(), 1);
                    assert_sound(&stream[0], "sunrise:fixture_13");
                    assert_own_packets(&packets(&b), B, 7);
                })
                .unwrap();
                assert_local(game);
                assert_returned(game, A, 5);
                assert_returned(game, B, 7);
                assert_own_packets(&packets(&a), A, 5);
                let stream = packets(&b);
                assert_eq!(stream.len(), 1);
                assert_sound(&stream[0], "sunrise:fixture_12");
                let interrupted: &[u32] = if inner_fault { &[A, B] } else { &[] };
                assert_eq!(game.server.interrupted_turns, interrupted);
                assert_shutdown(game, root, before, interrupted);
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
    fn guest_turn_exit_bare_body_fault_leaves_the_loan_open() {
        run_with_game_stack(|| {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                checkpoint(game, root);
                let before = [saved_files(root, A), saved_files(root, B)];
                game.as_guest(B, |game| edit(game, 7)).unwrap();
                let fault = catch_unwind(AssertUnwindSafe(|| {
                    game.with_guest_swap(A, Dim::Overworld, |game| {
                        act(game, A, 5);
                        panic!("{BODY}");
                    })
                }))
                .expect_err("bare turn swallowed the body fault");
                assert_fault(fault, BODY);
                assert_eq!(game.server.lan_acting, Some(A));
                assert_eq!(game.server.lan_guest_swaps, [A]);
                assert_eq!(game.server.lan_displaced_players.0.len(), 1);
                assert_eq!(game.player.as_ref().unwrap().entity_id, 12);
                assert_eq!(game.inventory[0], diamond(5));
                assert_eq!(guest(game, A).inventory[0], diamond(1));
                assert!(guest(game, A).motion.is_none());
                assert!(!game.server.lan.as_ref().unwrap().play.contains_key(&A));
                assert!(game.server.interrupted_turns.is_empty());
                assert!(
                    matches!(&game.server.guest_packets[..], [C::SetHeldSlot(p)] if p.slot == 5)
                );
                let i = game.guest_index(A).unwrap();
                assert_eq!(game.as_guest_at(i, A, |_| ()), Err(TurnRefused::Nested));
                assert!(packets(&a).is_empty());
                assert!(packets(&b).is_empty());
                assert_shutdown(game, root, before, &[A]);
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_nested_turn_consumes_the_outer_rotation_flag() {
        run_with_game_stack(|| {
            with_guests(|game| {
                let [a, b] = ready(game);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(A, |g| g.yaw = 37.0)
                    .unwrap();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(B, |g| g.yaw = -24.0)
                    .unwrap();
                game.as_guest(A, |game| {
                    assert_eq!(game.yaw, 37.0);
                    game.set_rotation(
                        sunrise_gameplay_common::game::commands_common::Target::Player,
                        [42.0, -8.0],
                    );
                    assert!(game.server.rotation_forced);
                    game.as_guest(B, |game| {
                        assert_eq!(game.yaw, -24.0);
                        assert!(game.server.rotation_forced);
                    })
                    .unwrap();
                    let stream = packets(&b);
                    assert!(
                        matches!(&stream[..], [C::PlayerRotation(p)]
                if p.yaw == -24.0 && p.pitch == 0.0 && !p.relative_yaw && !p.relative_pitch),
                        "inner rotation stream: {stream:?}"
                    );
                    assert!(packets(&a).is_empty());
                    assert_eq!(game.server.lan_acting, Some(A));
                    assert_eq!((game.yaw, game.pitch), (42.0, -8.0));
                    assert!(!game.server.rotation_forced);
                })
                .unwrap();

                let stream = packets(&a);
                assert!(
                    matches!(&stream[..], [C::PlayerPosition(p)]
                    if p.yaw == 42.0 && p.pitch == -8.0 && p.position == [3.0, 64.0, 5.0]
                        && p.relatives == 0),
                    "outer rotation stream: {stream:?}"
                );
                assert!(packets(&b).is_empty());
                game.as_guest(A, |_| ()).unwrap();
                assert!(packets(&a).is_empty() && packets(&b).is_empty());
                assert!(game.server.interrupted_turns.is_empty());
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_refuses_wrong_and_missing_rows_without_lending_state() {
        run_with_game_stack(|| {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let [a, b] = ready(game);
                checkpoint(game, root.path());
                let addresses = [A, B].map(|conn| guest(game, conn).residency.membership_address());
                for index in [1, usize::MAX] {
                    assert_eq!(
                        game.as_guest_at(index, A, |_| panic!("refused turn ran")),
                        Err::<(), _>(TurnRefused::Gone)
                    );
                    assert_local(game);
                    assert_eq!(guest(game, A).inventory[0], diamond(2));
                    assert_eq!(guest(game, B).inventory[0], diamond(3));
                    assert_eq!(
                        [A, B].map(|conn| guest(game, conn).residency.membership_address()),
                        addresses
                    );
                    assert!(game.server.interrupted_turns.is_empty());
                }
                assert!(packets(&a).is_empty() && packets(&b).is_empty());
            })
        });
    }

    fn fault_at_cut(cut: Cut) {
        run_with_game_stack(move || {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                checkpoint(game, root);
                let before = [saved_files(root, A), saved_files(root, B)];
                game.as_guest(B, |game| edit(game, 7)).unwrap();
                let index = std::sync::Arc::new(Mutex::new(
                    sunrise_mod_runtime::attachments::index::AttachmentIndex::<u32>::default(),
                ));
                let local_attachment = game.player_state.attachments.bind_index(&index, 99);
                let guest_attachment = game
                    .server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .attachments_mut(A)
                    .unwrap()
                    .bind_index(&index, A);
                let probes = ProbeScope::new();
                if matches!(cut, Cut::IndexedReturn) {
                    INDEXED_FAULT.set(true);
                } else {
                    probes.arm(cut, move |_| std::panic::panic_any(cut.partial_fault()));
                }
                let journal = game
                    .common
                    .resident_entities
                    .table
                    .borrow()
                    .producer()
                    .observe_structural_events();
                let ran = Cell::new(false);
                let error = catch_unwind(AssertUnwindSafe(|| {
                    game.as_guest(A, |game| {
                        ran.set(true);
                        act(game, A, 5);
                    })
                }))
                .unwrap_err();
                assert_fault(error, cut.partial_fault());
                let entry = matches!(cut, Cut::Entry);
                let body_returned =
                    matches!(cut, Cut::IndexedReturn | Cut::BeforePop | Cut::AfterPop);
                let popped = matches!(cut, Cut::AfterPop);
                assert_eq!(ran.get(), !entry);
                assert_eq!(game.dim, Dim::Overworld);
                let displaced = &game.server.lan_displaced_players.0;
                if body_returned {
                    assert!(displaced.is_empty());
                    assert!(
                        game.player_state
                            .attachments
                            .registration()
                            .unwrap()
                            .same_registration(&local_attachment)
                    );
                    assert!(
                        guest(game, A)
                            .attachments
                            .registration()
                            .unwrap()
                            .same_registration(&guest_attachment)
                    );
                } else {
                    assert_eq!(displaced.len(), 1);
                    assert_eq!(displaced[0].body.as_ref().unwrap().entity_id, 99);
                    assert_eq!(displaced[0].dimension, Dim::Overworld);
                    assert!(
                        game.player_state
                            .attachments
                            .registration()
                            .unwrap()
                            .same_registration(&guest_attachment)
                    );
                    assert!(guest(game, A).attachments.registration().is_none());
                }
                assert_eq!(game.server.lan_acting, (!body_returned).then_some(A));
                assert_eq!(
                    game.server.lan_guest_swaps.as_slice(),
                    if popped { &[][..] } else { &[A][..] }
                );
                assert_eq!(
                    game.player.as_ref().unwrap().entity_id,
                    if body_returned { 99 } else { 12 }
                );
                assert_eq!(
                    guest(game, A).inventory[0],
                    diamond(if body_returned { 5 } else { 1 })
                );
                assert_eq!(guest(game, A).motion.is_some(), body_returned);
                assert_eq!(
                    game.server.lan.as_ref().unwrap().play.contains_key(&A),
                    matches!(cut, Cut::BeforePop | Cut::AfterPop)
                );
                assert_eq!(
                    game.server.interrupted_turns.as_slice(),
                    if entry { &[][..] } else { &[A][..] }
                );
                let a = packets(&a);
                let b = packets(&b);
                if entry {
                    assert!(a.is_empty() && b.is_empty());
                } else {
                    assert_own_packets(&a, A, 5);
                    assert_eq!(b.len(), 1);
                    assert_sound(&b[0], "sunrise:fixture_12");
                }
                let events = player_journal(&journal);
                let expected = match cut {
                    Cut::Entry | Cut::BeforeBodyReturn => &[(A, false), (A, true)][..],
                    Cut::IndexedReturn | Cut::BeforePop => &[(A, false), (A, true), (A, false)][..],
                    Cut::AfterPop => &[(A, false), (A, true), (A, false), (A, true)][..],
                    _ => unreachable!(),
                };
                assert_eq!(events, expected);
                assert_shutdown(game, root, before, &[A]);
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_entry_fault_leaves_partially_installed_actor() {
        fault_at_cut(Cut::Entry);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_pre_body_return_fault_leaves_loan_after_own_sends() {
        fault_at_cut(Cut::BeforeBodyReturn);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_indexed_return_fault_leaves_play_out_after_body_return() {
        fault_at_cut(Cut::IndexedReturn);
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_pre_pop_fault_leaves_marker_with_returned_body() {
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

        run_with_game_stack(|| {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [a, b] = ready(game);
                checkpoint(game, root);
                let before = [saved_files(root, A), saved_files(root, B)];
                game.as_guest(B, |game| edit(game, 7)).unwrap();
                game.ui.registries.permission = 1;
                game.server.chat_capture = Some(vec![Text::literal("outer capture")]);
                let probes = ProbeScope::new();
                probes.arm(Cut::Command, |game| {
                    assert_eq!(game.server.lan_acting, Some(A));
                    assert_eq!(game.ui.registries.permission, 4);
                    assert!(game.server.command_source.as_ref().unwrap().silent);
                    let capture = game.server.chat_capture.as_mut().unwrap();
                    assert!(capture.is_empty());
                    capture.push(Text::literal("bare command capture"));
                    act(game, A, 5);
                    panic!("{BODY}");
                });
                let error = catch_unwind(AssertUnwindSafe(|| {
                    game.run_guest_command_told(GuestCommand {
                        conn: A,
                        command: "list".into(),
                        permission: 4,
                        integrated: false,
                        quiet: true,
                    })
                }))
                .unwrap_err();
                assert_fault(error, BODY);
                assert_eq!(game.server.lan_acting, Some(A));
                assert_eq!(game.server.lan_guest_swaps, [A]);
                assert_eq!(game.ui.registries.permission, 4);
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
                assert!(packets(&a).is_empty() && packets(&b).is_empty());
                assert_shutdown(game, root, before, &[A]);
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
                checkpoint(game, root);
                let before = [saved_files(root, A), saved_files(root, B)];
                game.as_guest(B, |game| edit(game, 7)).unwrap();
                game.server.chat_capture = Some(vec![Text::literal("outer capture")]);
                let probes = ProbeScope::new();
                if late {
                    probes.arm(Cut::Stats, |_| panic!("{LATE}"));
                }
                let raised_body = Cell::new(false);
                let error = catch_unwind(AssertUnwindSafe(|| {
                    game.as_guest_messaged(A, |game| {
                        act(game, A, 5);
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
                assert_fault(error, if late { LATE } else { BODY });
                assert_local(game);
                assert_returned(game, A, 5);
                assert_eq!(game.server.interrupted_turns, [A]);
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
                if !late {
                    let expected = Text::literal("guest capture");
                    assert_eq!(
                        stream.pop(),
                        Some(C::SystemChat(play::SystemChat {
                            content: sunrise_sim::lan::data::component_nbt(&expected.component()),
                            overlay: false,
                        }))
                    );
                }
                assert_own_packets(&stream, A, 5);
                let stream = packets(&b);
                assert_eq!(stream.len(), 1);
                assert_sound(&stream[0], "sunrise:fixture_12");
                assert_shutdown(game, root, before, &[A]);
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

        run_with_game_stack(|| {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let [a, b] = ready(game);
                checkpoint(game, root.path());
                let probes = ProbeScope::new();
                let seen = Rc::new(Cell::new(false));
                let observed = seen.clone();
                probes.arm(Cut::BeforeBodyReturn, move |game| {
                    observed.set(
                        game.server.lan_acting == Some(A)
                            && guest(game, A).motion.is_none()
                            && guest(game, A).sender.queued().0 == 5
                            && guest(game, B).sender.queued().0 == 2,
                    );
                });
                let hold = Holding::start();
                guest(game, A).send(&held_slot(2));
                game.as_guest(A, |game| {
                    act(game, A, 5);
                    game.server.guest_block_sounds.push((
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
                assert_local(game);
            })
        });
    }

    fn set_scratch(game: &mut ServerGame<'_>, n: i32) {
        game.mining = Some(sunrise_gameplay_common::game::Mining {
            pos: [n, 64, 5],
            progress: 0.25,
            per_tick: 0.125,
            ticks: n as u32,
        });
        game.use_start = sunrise_gameplay_common::game::item_use_common::UseStart {
            item: diamond(n as u32),
            ticks_set: true,
        };
        game.swing.ticks = n + 20;
        game.mount.jump_ticks = n + 21;
        game.spawn = Some(Vec3::new(f64::from(n), 64.0, 5.0));
        game.sleep_timer = n + 22;
        game.armor[0] = diamond(n as u32 + 23);
        game.server.location_armor[1] = diamond(n as u32 + 24);
        game.server.applied_modifiers = vec![(String::from("slot"), n.to_string())];
        game.server.combat.0.last_damage = i64::from(n) + 25;
        game.server.sculk.last_health = Some(n as f32 + 0.5);
        game.server.destroy_delay = n as u32;
        game.using = Some((n as usize, 40 + n as u32));
        game.use_duration = n + 1;
        game.use_delay = n as u32 + 2;
        game.server.shield_cooldown = n as u32 + 3;
        game.server.xp_delay = n as u32 + 4;
        game.server.attack_ticks = n + 5;
        game.server.attack_item = Some(format!("sunrise:attack_{n}").into());
        game.portal_player.cooldown = n + 6;
        game.experience = sunrise_sim::entities::Experience {
            level: n + 7,
            progress: 0.25,
            total: n + 8,
        };
        game.player_score = n + 9;
        game.ui.death_cause = Some(format!("sunrise:reason_{n}"));
        game.craft_grid[0] = diamond(n as u32);
        game.offhand = diamond(n as u32 + 10);
        game.carried = diamond(n as u32 + 11);
        game.potions.effects.tick_count = n + 10;
        game.potions.effects.list = vec![sunrise_level::effects::EffectInstance::new(
            "speed",
            n + 20,
            0,
        )];
        game.potions.protection_for = Some((n as u64, vec![diamond(n as u32)]));
        game.adv.last_inventory = n as u64 + 11;
        game.adv.levitation = Some(([f64::from(n), 64.0, 5.0], n as u64));
    }

    fn assert_scratch(game: &ServerGame<'_>, n: i32) {
        let mining = game.mining.as_ref().unwrap();
        assert_eq!(
            (mining.pos, mining.progress, mining.per_tick, mining.ticks),
            ([n, 64, 5], 0.25, 0.125, n as u32)
        );
        assert!(game.use_start.ticks_set);
        assert_eq!(game.use_start.item, diamond(n as u32));
        assert_eq!(
            (game.swing.ticks, game.mount.jump_ticks, game.sleep_timer),
            (n + 20, n + 21, n + 22)
        );
        assert_eq!(game.spawn, Some(Vec3::new(f64::from(n), 64.0, 5.0)));
        assert_eq!(game.armor[0], diamond(n as u32 + 23));
        assert_eq!(game.server.location_armor[1], diamond(n as u32 + 24));
        assert_eq!(
            game.server.applied_modifiers,
            [(String::from("slot"), n.to_string())]
        );
        assert_eq!(game.server.combat.0.last_damage, i64::from(n) + 25);
        assert_eq!(game.server.sculk.last_health, Some(n as f32 + 0.5));
        assert_eq!(game.server.destroy_delay, n as u32);
        assert_eq!(game.using, Some((n as usize, 40 + n as u32)));
        assert_eq!(game.use_duration, n + 1);
        assert_eq!(game.use_delay, n as u32 + 2);
        assert_eq!(game.server.shield_cooldown, n as u32 + 3);
        assert_eq!(game.server.xp_delay, n as u32 + 4);
        assert_eq!(game.server.attack_ticks, n + 5);
        assert_eq!(
            game.server.attack_item.as_deref(),
            Some(format!("sunrise:attack_{n}").as_str())
        );
        assert_eq!(game.portal_player.cooldown, n + 6);
        assert_eq!(
            (
                game.experience.level,
                game.experience.progress,
                game.experience.total
            ),
            (n + 7, 0.25, n + 8)
        );
        assert_eq!(game.player_score, n + 9);
        assert_eq!(game.ui.death_cause, Some(format!("sunrise:reason_{n}")));
        assert_eq!(game.offhand, diamond(n as u32 + 10));
        assert_eq!(game.carried, diamond(n as u32 + 11));
        assert_eq!(game.potions.effects.tick_count, n + 10);
        assert!(matches!(&game.potions.effects.list[..], [effect]
            if effect.id == "speed" && effect.duration == n + 20));
        assert_eq!(
            game.potions.protection_for,
            Some((n as u64, vec![diamond(n as u32)]))
        );
        assert_eq!(game.adv.last_inventory, n as u64 + 11);
        assert_eq!(
            game.adv.levitation,
            Some(([f64::from(n), 64.0, 5.0], n as u64))
        );
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_nested_scratch_returns_to_each_actor() {
        use crate::game::server_side::acting_state::{PendingSignEditor, ServerPendingGuestUi};
        run_with_game_stack(|| {
            with_guests(|game| {
                let [_a, _b] = ready(game);
                set_scratch(game, 1);
                game.ui.registries.permission = 4;
                let outer_ui = ServerPendingGuestUi {
                    sign_editor: Some(PendingSignEditor {
                        pos: (1, 64, 5),
                        front: true,
                    }),
                    lectern: Some((2, 64, 5)),
                    command_block: Some((3, 64, 5)),
                    mount: Some(99),
                };
                game.server.pending_guest_ui = outer_ui.clone();
                game.swings_started = 40;
                game.craft_size = 3;
                game.server.craft_table = Some([1, 64, 5]);
                game.level.spawn = Some([1.0, 64.0, 5.0]);
                game.server.known_movement = Vec3::new(1.0, 0.0, 0.0);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(A, |g| {
                        g.known_movement = [2.0, 0.0, 0.0];
                        g.permission = 2;
                    })
                    .unwrap();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(B, |g| g.permission = 3)
                    .unwrap();
                game.as_guest(A, |game| set_scratch(game, 2)).unwrap();
                game.as_guest(B, |game| set_scratch(game, 3)).unwrap();

                game.as_guest(A, |game| {
                    assert_scratch(game, 2);
                    assert!(game.server.acting_input.use_item);
                    assert_eq!(game.ui.registries.permission, 2);
                    assert_eq!(
                        game.server.pending_guest_ui,
                        ServerPendingGuestUi::default()
                    );
                    let guest_ui = ServerPendingGuestUi {
                        sign_editor: Some(PendingSignEditor {
                            pos: (6, 64, 5),
                            front: false,
                        }),
                        lectern: Some((7, 64, 5)),
                        command_block: Some((8, 64, 5)),
                        mount: Some(12),
                    };
                    game.server.pending_guest_ui = guest_ui.clone();
                    assert_eq!(game.server.known_movement, Vec3::new(2.0, 0.0, 0.0));
                    assert!(game.craft_grid.iter().all(Option::is_none));
                    assert_eq!(game.craft_size, 2);
                    assert!(game.server.craft_table.is_none());
                    game.craft_grid[0] = diamond(12);
                    game.level.spawn = Some([8.0, 64.0, 5.0]);
                    game.server.known_movement = Vec3::new(8.0, 0.0, 0.0);
                    game.swings_started += 2;
                    game.as_guest(B, |game| {
                        assert_scratch(game, 3);
                        assert_eq!(game.ui.registries.permission, 3);
                        assert_eq!(
                            game.server.pending_guest_ui,
                            ServerPendingGuestUi::default()
                        );
                        assert!(game.craft_grid.iter().all(Option::is_none));
                        game.level.spawn = Some([9.0, 64.0, 5.0]);
                        assert_eq!(game.swings_started, 42);
                        game.swings_started += 5;
                        set_scratch(game, 4);
                    })
                    .unwrap();
                    assert_scratch(game, 2);
                    assert_eq!(game.swings_started, 42);
                    assert_eq!(game.ui.registries.permission, 2);
                    assert_eq!(game.server.pending_guest_ui, guest_ui);
                    game.server.pending_guest_ui = ServerPendingGuestUi::default();
                    assert_eq!(game.craft_grid[0], diamond(12));
                    assert_eq!(game.level.spawn, Some([8.0, 64.0, 5.0]));
                    assert_eq!(game.server.known_movement, Vec3::new(8.0, 0.0, 0.0));
                    set_scratch(game, 5);
                })
                .unwrap();
                assert_scratch(game, 1);
                assert_eq!(game.swings_started, 40);
                assert_eq!(game.ui.registries.permission, 4);
                assert_eq!(game.server.pending_guest_ui, outer_ui);
                assert_eq!(game.craft_grid[0], diamond(1));
                assert_eq!(game.craft_size, 3);
                assert_eq!(game.server.craft_table, Some([1, 64, 5]));
                assert_eq!(game.level.spawn, Some([1.0, 64.0, 5.0]));
                assert_eq!(game.server.known_movement, Vec3::new(1.0, 0.0, 0.0));
                assert_eq!(guest(game, A).known_movement, [2.0, 0.0, 0.0]);
                let host = game.server.lan.as_ref().unwrap();
                assert_eq!((host.play[&A].swings, host.play[&B].swings), (2, 5));
                assert_eq!(host.play[&A].craft_grid[0], diamond(5));
                assert_eq!(host.play[&B].craft_grid[0], diamond(4));
                game.as_guest(A, |game| assert_scratch(game, 5)).unwrap();
                game.as_guest(B, |game| assert_scratch(game, 4)).unwrap();
                assert_scratch(game, 1);
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_refreshes_other_guests_in_the_existing_building_cache() {
        use crate::game::server_side::lan_actions_server::{building_cache, building_players};

        run_with_game_stack(|| {
            with_guests(|game| {
                let [_a, _b] = ready(game);
                let host = game.server.lan.as_ref().unwrap();
                building_cache(Some(host));
                struct ClearCache;
                impl Drop for ClearCache {
                    fn drop(&mut self) {
                        building_cache(None);
                    }
                }
                let _cache = ClearCache;
                let bodies = building_players(host);
                assert_eq!(bodies[1].get().conn, Some(B));
                assert!(bodies[1].get().bounds.is_some());
                game.as_guest(A, |game| {
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(B, |g| {
                            g.position = [11.0, 64.0, 5.0];
                        })
                        .unwrap();
                    let stale = bodies[1].get().bounds.unwrap();
                    assert_eq!((stale.min_position().x + stale.max_position().x) / 2.0, 3.0);
                })
                .unwrap();
                let moved = bodies[1].get().bounds.unwrap();
                assert_eq!(
                    (moved.min_position().x + moved.max_position().x) / 2.0,
                    11.0
                );
                game.as_guest(A, |game| {
                    assert!(
                        game.server
                            .lan_building_boxes
                            .0
                            .iter(Dim::Overworld)
                            .any(|bounds| (bounds.min_position().x + bounds.max_position().x)
                                / 2.0
                                == 11.0)
                    );
                })
                .unwrap();
            })
        });
    }

    fn player_journal(journal: &sunrise_sim::join_seq::residency::Journal) -> Vec<(u32, bool)> {
        use sunrise_sim::join_seq::residency::Change;
        let mut events = Vec::new();
        journal.drain_into(&mut events);
        events
            .into_iter()
            .filter_map(|event| {
                let (id, returning) = match event.change {
                    Change::Extract(identity) => (identity.id.get(), false),
                    Change::PutBack(identity) => (identity.id.get(), true),
                    _ => return None,
                };
                matches!(id, A | B).then_some((id, returning))
            })
            .collect()
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_nested_residency_journal_and_attachment_registrations() {
        use std::sync::{Arc, Mutex};
        use sunrise_mod_runtime::attachments::index::AttachmentIndex;

        run_with_game_stack(|| {
            with_guests(|game| {
                let [_a, _b] = ready(game);
                game.as_guest(A, |_| ()).unwrap();
                game.as_guest(B, |_| ()).unwrap();
                let index = Arc::new(Mutex::new(AttachmentIndex::<u32>::default()));
                let local = game.player_state.attachments.bind_index(&index, 99);
                let [attached_a, attached_b] = [A, B].map(|conn| {
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .attachments_mut(conn)
                        .unwrap()
                        .bind_index(&index, conn)
                });
                let journal = game
                    .common
                    .resident_entities
                    .table
                    .borrow()
                    .producer()
                    .observe_structural_events();
                game.as_guest(A, |game| {
                    let registration = game.player_state.attachments.registration().unwrap();
                    assert!(registration.same_registration(&attached_a));
                    game.as_guest(B, |game| {
                        let registration = game.player_state.attachments.registration().unwrap();
                        assert!(registration.same_registration(&attached_b));
                        assert!(guest(game, A).attachments.registration().is_none());
                    })
                    .unwrap();
                    let registration = game.player_state.attachments.registration().unwrap();
                    assert!(registration.same_registration(&attached_a));
                    assert!(
                        guest(game, B)
                            .attachments
                            .registration()
                            .unwrap()
                            .same_registration(&attached_b)
                    );
                })
                .unwrap();
                assert!(
                    game.player_state
                        .attachments
                        .registration()
                        .unwrap()
                        .same_registration(&local)
                );
                assert!(
                    guest(game, A)
                        .attachments
                        .registration()
                        .unwrap()
                        .same_registration(&attached_a)
                );
                assert!(
                    guest(game, B)
                        .attachments
                        .registration()
                        .unwrap()
                        .same_registration(&attached_b)
                );

                let changes = player_journal(&journal);
                assert_eq!(
                    changes,
                    [
                        (A, false),
                        (A, true),
                        (B, false),
                        (A, false),
                        (B, true),
                        (B, false),
                        (B, true),
                        (A, true),
                        (A, false),
                        (A, true),
                    ]
                );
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
                    let key = (3, 64, 6);
                    put_chest(game, key, None);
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
                        probes.arm(Cut::Stats, |game| {
                            assert_eq!(game.server.lan_acting, None);
                            assert_eq!(game.server.teleport_notes.len(), 1);
                            panic!("{LATE}");
                        });
                    }
                    let queued = Cell::new(false);
                    let turn = catch_unwind(AssertUnwindSafe(|| {
                        game.as_guest(A, |game| {
                            game.stats.add("custom", STAT, 7);
                            game.open_ender_chest(key);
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
                        assert_fault(turn.unwrap_err(), LATE);
                        assert!(seen.lock().unwrap().is_empty());
                        assert!(packets(&a).is_empty() && packets(&b).is_empty());
                        assert!(guest(game, A).menu.is_none());
                        assert_eq!(game.server.teleport_notes.len(), 1);
                        assert_eq!(game.server.interrupted_turns, [A]);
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
                        assert!(game.server.interrupted_turns.is_empty());
                    }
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
        use sunrise_sim::save::{LevelShape, SaveDir, SessionLock, read_dat, write_dat};

        run_with_game_stack(|| {
            with_guests(|game| {
                let root = tempfile::tempdir().unwrap();
                let root = root.path();
                let [_a, _b] = ready(game);
                checkpoint(game, root);
                let before = saved_files(root, A);
                game.options.execution_role = ExecutionRole::IntegratedServer;
                game.server.lan.as_mut().unwrap().owner = Some(Owner {
                    uuid: A.into(),
                    saved: None,
                });
                game.level.player_uuid = Some([0, 0, 0, A as i32]);
                game.server.save.0 = Arc::new(SaveDir::new(
                    root.to_path_buf(),
                    LevelShape::OVERWORLD,
                    Some(Default::default()),
                ));
                game.server.session_lock.0 = Some(SessionLock::acquire(root).unwrap());
                game.server.world_adopted = true;
                game.level.name = "guest turn checkpoint".into();

                let (seed, _) = parse_snbt("{Data:{Player:{XpLevel:17}}}").unwrap();
                let level_file = root.join("level.dat");
                write_dat(&level_file, seed).unwrap();
                let fault = catch_unwind(AssertUnwindSafe(|| {
                    game.as_guest(A, |game| {
                        act(game, A, 5);
                        panic!("{BODY}");
                    })
                }))
                .unwrap_err();
                assert_fault(fault, BODY);
                assert!(!game.server.crash_save.keep_owner_file);
                game.finish_server_save(false, true).unwrap();

                assert_eq!(saved_files(root, A), before);
                assert_saved(root, A, 2);
                let (expected, _) = parse_snbt("{XpLevel:17}").unwrap();
                let level = read_dat(&level_file).unwrap();
                assert_eq!(level.get("Data").unwrap().get("Player"), Some(&expected));
                assert_ne!(
                    std::fs::read(level_file).unwrap(),
                    std::fs::read(root.join("level.dat_old")).unwrap()
                );
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_commits_body_mirrors_and_consumes_damage_and_teleport_flags() {
        run_with_game_stack(|| {
            with_guests(|game| {
                let [a, b] = ready(game);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(A, |g| {
                        g.sprinting = true;
                        g.vehicle_good = Some([1.0, 2.0, 3.0]);
                    })
                    .unwrap();
                game.as_guest(A, |game| {
                    let body = game.player.as_mut().unwrap();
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
                let row = guest(game, A);
                assert!(!row.sprinting && row.fall_flying);
                assert_eq!((row.health, row.food, row.saturation), (11.0, 12, 3.5));
                assert!(row.vehicle_good.is_none());
                assert_eq!(row.position, [4.5, 65.0, 6.0]);
                let body = row.motion.as_ref().unwrap();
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
            })
        });
    }

    fn put_chest(game: &mut ServerGame<'_>, key: (i32, i32, i32), item: Option<ItemStack>) {
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:ender_chest")
            .unwrap();
        if !game.world.chunks.contains_key(&(0, 0)) {
            game.world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
        }
        game.world.set(key.0, key.1, key.2, chest).unwrap();
        let mut slots = vec![None; 27];
        slots[0] = item;
        game.world
            .block_entities
            .insert(key, BlockEntity::Chest(slots));
    }

    fn chest_items<'g>(game: &'g ServerGame<'_>, key: (i32, i32, i32)) -> &'g [Option<ItemStack>] {
        let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&key) else {
            panic!("missing ender chest at {key:?}");
        };
        items
    }

    #[test]
    #[ignore = "daily"]
    fn guest_turn_exit_ender_menu_closes_in_the_level_that_is_active_at_put_back() {
        run_with_game_stack(|| {
            with_guests(|game| {
                let scratch = tempfile::tempdir().unwrap();
                game.server.world_root = scratch.path().to_path_buf();
                game.ensure_datapacks();
                game.build_registries();
                const KEY: (i32, i32, i32) = (3, 64, 6);
                const OUTER_CHEST: (i32, i32, i32) = (4, 64, 6);
                assert_eq!(game.dim, Dim::Overworld);
                put_chest(game, KEY, None);
                put_chest(game, OUTER_CHEST, None);
                let source_identity = game.world.block_entities.generation(&KEY).unwrap();
                game.enter_level(Dim::Nether).unwrap();
                put_chest(game, KEY, diamond(23));
                let destination_identity = game.world.block_entities.generation(&KEY).unwrap();
                game.enter_level(Dim::Overworld).unwrap();
                let [a, b] = ready(game);

                game.server.ender_items[0] = diamond(11);
                game.open_ender_chest(OUTER_CHEST);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(A, |g| {
                        g.ender_items[0] = diamond(15);
                    })
                    .unwrap();
                game.as_guest(A, |game| {
                    assert!(chest_items(game, OUTER_CHEST).iter().all(Option::is_none));
                    game.open_ender_chest(KEY);
                    assert_eq!(chest_items(game, KEY)[0], diamond(15));
                    if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&KEY)
                    {
                        items[0] = diamond(16);
                    } else {
                        panic!("source chest disappeared");
                    }
                    game.enter_level(Dim::Nether).unwrap();
                    assert_eq!(chest_items(game, KEY)[0], diamond(23));
                })
                .unwrap();

                assert_eq!(game.dim, Dim::Nether);
                assert!(game.server.lan_guest_swaps.is_empty());
                assert!(game.server.interrupted_turns.is_empty());
                assert_eq!(game.container, Some(OUTER_CHEST));
                assert_eq!(game.server.ender_open, Some(OUTER_CHEST));
                assert_eq!(chest_items(game, OUTER_CHEST)[0], diamond(11));
                assert!(chest_items(game, KEY).iter().all(Option::is_none));
                let row = guest(game, A);
                assert_eq!(row.dimension, "minecraft:overworld");
                assert_eq!(row.ender_items[0], diamond(23));
                let menu = row.menu.as_ref().unwrap();
                assert_eq!(menu.slots, Slots::Ender);
                assert_eq!(menu.pos, Some(KEY));
                assert_eq!(
                    game.world.block_entities.generation(&KEY),
                    Some(destination_identity)
                );
                assert_eq!(menu.active_chest, Some(destination_identity));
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
                                .is_some_and(|slot| slot.count == 23 && slot.item == diamond_id)),
                    "ender chest open stream: {stream:?}"
                );
                assert!(packets(&b).is_empty());

                game.enter_level(Dim::Overworld).unwrap();
                assert_eq!(
                    game.world.block_entities.generation(&KEY),
                    Some(source_identity)
                );
                assert_eq!(chest_items(game, KEY)[0], diamond(16));
                assert!(chest_items(game, OUTER_CHEST).iter().all(Option::is_none));
            })
        });
    }
}

pub(in crate::game) use exit_contract::{
    Cut, ProbeScope, indexed_return_probe, landing_probe, probe,
};
