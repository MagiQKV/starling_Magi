//! Production gameplay triggers, with one isolated game process per group of scenarios.
use mod_api::EntityId;
#[cfg(feature = "client")]
use mod_api::LevelRandomHost as _;
use std::sync::{Arc, Mutex};
use sunrise_core::{
    geometry::Vec3,
    nbt::Tag,
    position::BlockPos,
    random::{LegacyRandom, LevelRandom, RandomSource},
};
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::container_loot_level::{
    FillRoll, LootTarget, place_fill, roll_fill,
};
use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, cart_key};
use sunrise_gameplay_common::game::tables::GameItems;
use sunrise_items::items::ItemStack;
use sunrise_sim::save::PendingContainerLoot;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

const POS: (i32, i32, i32) = (8, 64, 8);
const TABLE: &str = "test:first_access";

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn level_container_reads_preserve_snapshot_and_unpack_comparator_once() {
    if in_child("level_container_reads_preserve_snapshot_and_unpack_comparator_once") {
        return;
    }
    mod_platform::testing::with_mods(Default::default(), || {
        let mut snapshot = None;
        with_game(|game| {
            game.with_turn(|game, lp| {
                use mod_api::LevelRandomHost;
                place(game, lp, POS, TABLE, 37);
                let handle = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let at = mod_api::BlockSide {
                    level: handle,
                    pos: [8, 64, 8],
                    side: None,
                };
                let entity = game.block_entity(lp, handle, at.pos).unwrap();
                game.with_level(lp, |_, level, _| {
                    let read: &dyn mod_api::LevelHost = level;
                    assert_eq!(read.block_entity(at.pos), Some(entity));
                    assert_eq!(read.container_size(at), Some(27));
                    for slot in 0..27 {
                        assert!(read.with_container_stack(at, slot, |_| ()).is_none());
                    }
                    assert!(read.block_entity([32, 64, 8]).is_none());
                    let unloaded = mod_api::BlockSide {
                        pos: [32, 64, 8],
                        ..at
                    };
                    assert_eq!(read.container_size(unloaded), None);
                    assert!(read.with_container_stack(unloaded, 0, |_| ()).is_none());
                    assert_eq!(level.container_signal(unloaded.pos), None);
                });
                pending_seed(game, lp, POS, &[37]);
                game.with_level(lp, |_, level, ticks| {
                    let mut host =
                        sunrise_gameplay_common::game::mod_api_host::LevelTicks::new(level, ticks);
                    assert_eq!(host.container_signal(at.pos), Some(1));
                    assert_eq!(host.container_signal([32, 64, 8]), None);
                });
                consumed(game, lp, POS);
                assert_eq!(count(game, lp, POS, "minecraft:diamond"), 1);
                lp.common
                    .lv
                    .world
                    .block_entities
                    .get_mut(&POS)
                    .unwrap()
                    .slots_mut()
                    .fill(None);
                game.with_level(lp, |_, level, _| {
                    assert_eq!(level.container_signal(at.pos), Some(0))
                });
                assert_eq!(
                    count(game, lp, POS, "minecraft:diamond"),
                    0,
                    "no second loot roll"
                );
                let chunk = lp.common.lv.world.chunks[&(0, 0)].clone();
                let chest = lp.common.lv.world.block_entities.remove(&POS).unwrap();
                snapshot = Some((chunk, chest));
            });
        });
        crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let (chunk, chest) = snapshot.take().unwrap();
                let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, client, "ContainerReadTest").unwrap();
                game.client.remote.as_mut().unwrap().logged_in = true;
                lp.common.lv.world.chunks.insert((0, 0), chunk);
                lp.common.lv.world.block_entities.insert(POS, chest);
                let client_level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let at = mod_api::BlockSide {
                    level: client_level,
                    pos: [8, 64, 8],
                    side: None,
                };
                let local_entity = game.block_entity(lp, client_level, at.pos).unwrap();
                game.with_level(lp, |_, level, _| {
                    let read: &dyn mod_api::LevelHost = level;
                    assert_eq!(read.block_entity(at.pos), Some(local_entity));
                    assert_eq!(read.container_size(at), None);
                    assert!(read.with_container_stack(at, 0, |_| ()).is_none());
                    assert_eq!(level.container_signal(at.pos), None);
                });
                assert!(!lp.common.lv.world.loaded(32, 8));
            });
        });
    });
}

/// Runs the group in one child process, so the game resources load once per group and the
/// memory returns to the system when the child exits. Returns true in the parent, once the
/// child passed; false inside the child, which then runs the group's scenarios itself.
fn in_child(group: &str) -> bool {
    if std::env::var("SUNRISE_CONTAINER_LOOT_TEST").as_deref() == Ok(group) {
        std::fs::write(
            std::env::var_os("SUNRISE_CONTAINER_LOOT_MARKER").unwrap(),
            group,
        )
        .unwrap();
        return false;
    }
    // Game fixtures use process-global native registration. Also bound fixture
    // memory while retaining the ordinary test runner's default parallelism.
    static FIXTURES: Mutex<()> = Mutex::new(());
    let _lock = FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("container-loot-{}-{group}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("cut_layout::game::server_side::container_loot::tests::{group}"),
            "--include-ignored",
            "--nocapture",
        ])
        .env("SUNRISE_CONTAINER_LOOT_TEST", group)
        .env("SUNRISE_CONTAINER_LOOT_MARKER", root.join("executed"))
        .env("SUNRISE_HOME", root.join("home"))
        .env("SUNRISE_LAUNCHER_HOME", root.join("launcher"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("SUNRISE_NO_AUDIO", "1")
        .current_dir(&root)
        .output()
        .unwrap();
    let executed = root.join("executed").exists();
    std::fs::remove_dir_all(root).unwrap();
    assert!(
        result.status.success() && executed,
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    true
}

/// Runs each scenario in turn, naming it first so a failure shows which one it was.
fn run_group(scenarios: &[(&str, fn())]) {
    for (name, scenario) in scenarios {
        println!("scenario {name}");
        scenario();
    }
}

fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
        let scratch = tempfile::tempdir().unwrap();
        game.with_turn(|game, lp| {
            game.options.game_dir = Some(scratch.path().join("game"));
            game.build_registries();
            game.set_allow_commands(true);
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
            let table = |item: &str, count: i32, bonus: i32| serde_json::json!({"pools":[{"rolls":1,"bonus_rolls":bonus,"entries":[{"type":"minecraft:item","name":item,"modifier":{"type":"minecraft:set_count","count":count}}]}]});
            let tables = [
                ("test:sequence_position", serde_json::json!({"random_sequence":"test:seq","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]})),
                ("test:first_access", table("minecraft:diamond", 1, 1)),
                ("test:left", table("minecraft:diamond", 1, 0)),
                ("test:right", table("minecraft:emerald", 2, 0)),
                ("test:entity", serde_json::json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald","condition":{"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"minecraft:player"}}}]}]})),
            ];
            let world_dir = scratch.path().join("world");
            game.server.session.install_fixture_root(&world_dir);
            let pack = world_dir.join("datapacks/context");
            std::fs::create_dir_all(&pack).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"container loot fixture"}}"#,
            )
            .unwrap();
            for (id, json) in tables {
                let (namespace, path) = id.split_once(':').unwrap();
                let file = pack.join(format!("data/{namespace}/loot_table/{path}.json"));
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, serde_json::to_vec(&json).unwrap()).unwrap();
            }
            std::fs::write(
                world_dir.join("datapacks.json"),
                r#"{"enabled":["vanilla","file/context"],"disabled":[]}"#,
            )
            .unwrap();
            let stack = game.reload_datapacks(lp, false, &[]).unwrap();
            let tables = game
                .stage_world_tables(lp, &stack, false, &game.options.resources.clone())
                .unwrap()
                .tables
                .unwrap();
            assert!(tables.loot.has_table(TABLE));
            game.server.server_loot.0.set(Some(tables.loot.clone()));
            game.server.world_tables.0 = Some(tables);
            game.ensure_datapacks(lp);
        });
        test(game);
    });
}

fn place(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
    table: &str,
    seed: i64,
) {
    assert!(game.run_command(
        lp,
        &format!(
            "setblock {} {} {} minecraft:chest{{LootTable:\"{table}\",LootTableSeed:{seed}L}}",
            pos.0, pos.1, pos.2
        )
    ));
    pending_seed(game, lp, pos, &[seed]);
}
fn pending(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
) {
    pending_seed(game, lp, pos, &[37, 91]);
}
fn pending_seed(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
    seeds: &[i64],
) {
    let pending = lp.common.lv.world.chunks[&(pos.0 >> 4, pos.2 >> 4)]
        .saved
        .as_ref()
        .unwrap()
        .pending_loot
        .get(&pos)
        .unwrap();
    assert!(
        matches!(pending.seed, Some(Tag::Long(seed)) if seeds.contains(&seed)),
        "{:?}",
        pending.seed
    );
    assert!(
        lp.common
            .lv
            .world
            .block_entities
            .get(&pos)
            .unwrap()
            .slots()
            .iter()
            .all(Option::is_none)
    );
}
fn consumed(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
) {
    assert!(
        !lp.common.lv.world.chunks[&(pos.0 >> 4, pos.2 >> 4)]
            .saved
            .as_ref()
            .unwrap()
            .pending_loot
            .contains_key(&pos)
    );
}
fn count(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
    item: &str,
) -> u32 {
    lp.common.lv.world.block_entities.get(&pos).map_or(0, |e| {
        e.slots()
            .iter()
            .flatten()
            .filter(|s| &*s.item == item)
            .map(|s| s.count)
            .sum()
    })
}
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}
fn dropped(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    item: &str,
) -> u32 {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .filter(|(_, d)| &*d.stack.item == item)
        .map(|(_, d)| d.stack.count)
        .sum()
}
fn clear_items(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    let ids: Vec<u32> = lp
        .common
        .lv
        .bodies
        .items
        .iter()
        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
        .collect();
    for id in ids {
        let item = game.entity(lp, id).unwrap();
        assert!(game.entity_remove(lp, item, mod_api::RemovalReason::Discarded));
    }
    game.native_removals_flush(lp);
}
fn open(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
    luck: f64,
) {
    game.as_player(lp, 12, |g, lp| {
        let p = lp.common.pl.player.as_mut().unwrap();
        let key = p.attributes.key("minecraft:luck").unwrap();
        let h = p.attributes.get_instance(Some(key)).unwrap().unwrap();
        p.attributes
            .edit(&h, |a, o| a.set_base_value(luck, o))
            .unwrap();
        assert!(
            g.native_acting_player(lp).is_some(),
            "the opener must be admitted"
        );
        g.open_block_effect_menu(lp, [pos.0, pos.1, pos.2]);
    })
    .unwrap();
}

fn player_open_uses_admitted_guest_luck_and_entity() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            for (pos, luck, want) in [(POS, 2.0, 3), ((10, 64, 8), 0.0, 1)] {
                place(g, lp, pos, TABLE, 37);
                open(g, lp, pos, luck);
                consumed(g, lp, pos);
                assert_eq!(count(g, lp, pos, "minecraft:diamond"), want);
                open(g, lp, pos, luck);
                assert_eq!(count(g, lp, pos, "minecraft:diamond"), want);
            }
            let pos = (12, 64, 8);
            place(g, lp, pos, "test:entity", 37);
            open(g, lp, pos, 0.0);
            consumed(g, lp, pos);
            assert_eq!(count(g, lp, pos, "minecraft:emerald"), 1);
        });
    });
}

/// Asks `container_opened`, counts the asks and cancels while `cancel` is set. `lock`
/// locks every container through `block_lock_check`; `meddle` takes the asked block away
/// and lets the open through.
#[derive(Clone, Default)]
struct OpenGate {
    cancel: Arc<std::sync::atomic::AtomicBool>,
    asked: Arc<std::sync::atomic::AtomicUsize>,
    lock: Arc<std::sync::atomic::AtomicBool>,
    lock_checks: Arc<std::sync::atomic::AtomicUsize>,
    unlock: Arc<std::sync::atomic::AtomicBool>,
    lock_meddle: Arc<std::sync::atomic::AtomicBool>,
    meddle: Arc<std::sync::atomic::AtomicBool>,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for OpenGate {
    #[listener(receive_cancelled)]
    fn block_lock_check(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::BlockLockCheckEvent<'_>,
    ) -> mod_api::Flow {
        use std::sync::atomic::Ordering::Relaxed;
        self.lock_checks.fetch_add(1, Relaxed);
        if self.lock_meddle.load(Relaxed) {
            take_block(host, event.pos);
            event.cancelled = false;
        }
        if self.unlock.load(Relaxed) {
            event.cancelled = false;
        }
        if self.lock.load(Relaxed) {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }

    fn container_opened(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::ContainerOpenedEvent<'_>,
    ) -> mod_api::Flow {
        use std::sync::atomic::Ordering::Relaxed;
        self.asked.fetch_add(1, Relaxed);
        if self.meddle.load(Relaxed) {
            take_block(host, event.pos.unwrap());
        }
        if self.cancel.load(Relaxed) {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
}

fn take_block(host: &mut dyn mod_api::ServerHost, pos: [i32; 3]) {
    use mod_api::HostBlockStates as _;
    let level = host.level("minecraft:overworld").unwrap();
    let air = mod_api::BlockState::of(
        &host.block_states(),
        mod_api::__private::block_key("minecraft:air").unwrap(),
        &[],
    )
    .unwrap();
    assert_eq!(
        level.set_block(host, pos, air, mod_api::BlockUpdateFlags::NEIGHBORS),
        Ok(true)
    );
}

/// A vanilla lock reads the opener's own hand and a mod may lift it, in the use and in a
/// direct menu install; a lock listener that takes the block away opens nothing.
fn block_lock_reads_the_openers_hand_and_a_mod_may_lift_it() {
    use std::sync::atomic::Ordering::Relaxed;
    let gate = OpenGate::default();
    let (unlock, lock_meddle) = (gate.unlock.clone(), gate.lock_meddle.clone());
    with_game(|g| {
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("gate", Box::new(gate))].into(),
            || {
                g.with_turn(|g, lp| {
                let menu_open = |g: &sunrise_gameplay::game::ServerGame<'_>| {
                    g.server.lan.as_ref().unwrap().hub.guests[0].menu.is_some()
                };
                let opened = |g: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    g.as_player(lp, 12, |_, lp| lp.common.pl.stats.get("custom", "minecraft:open_chest"))
                        .unwrap()
                };
                let keyed = |g: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn, x: i32| {
                    assert!(g.run_command(lp, &format!(
                        "setblock {x} 64 8 minecraft:chest{{lock:{{items:\"minecraft:diamond\"}},                         LootTable:\"{TABLE}\",LootTableSeed:37L}}"
                    )));
                    (x, 64, 8)
                };
                let hold = |g: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn, key: bool| {
                    g.as_player(lp, 12, |_, lp| {
                        let at = lp.common.pl.selected;
                        lp.common.pl.inventory[at] = key.then(|| ItemStack::new("minecraft:diamond", 1));
                    })
                    .unwrap();
                };

                hold(g, lp, true);
                let pos = keyed(g, lp, 6);
                open(g, lp, pos, 0.0);
                consumed(g, lp, pos);
                assert!(menu_open(g), "the key in hand opens the lock");
                g.guest_close_all(lp, 12);
                assert_eq!(
                    g.open_block_menu(lp, 12, pos),
                    sunrise_gameplay_common::game::lan_actions::MenuOpen::Opened
                );
                g.guest_close_all(lp, 12);

                hold(g, lp, false);
                unlock.store(true, Relaxed);
                let pos = keyed(g, lp, 10);
                open(g, lp, pos, 0.0);
                consumed(g, lp, pos);
                assert!(menu_open(g), "a mod lifted the vanilla lock");
                g.guest_close_all(lp, 12);
                unlock.store(false, Relaxed);

                let before = opened(g, lp);
                let pos = keyed(g, lp, 12);
                lock_meddle.store(true, Relaxed);
                open(g, lp, pos, 0.0);
                assert_eq!(opened(g, lp), before);
                assert!(!menu_open(g), "the asked chest is gone");
            })
            },
        );
    });
}

/// `container_opened` is asked in the block's use, before `unpackLootTable`: a cancelled open
/// leaves the table waiting and the chest empty, and an allowed one rolls it, asking once.
fn cancelled_block_open_rolls_nothing_and_asks_once() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
    let cancel = Arc::new(AtomicBool::new(true));
    let asked = Arc::new(AtomicUsize::new(0));
    let gate = OpenGate {
        cancel: cancel.clone(),
        asked: asked.clone(),
        ..Default::default()
    };
    with_game(|g| {
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("gate", Box::new(gate))].into(),
            || {
                g.with_turn(|g, lp| {
                    place(g, lp, POS, TABLE, 37);
                    let menu_open = |g: &sunrise_gameplay::game::ServerGame<'_>| {
                        g.server.lan.as_ref().unwrap().hub.guests[0].menu.is_some()
                    };
                    open(g, lp, POS, 0.0);
                    assert_eq!(asked.load(Relaxed), 1, "the use asks the mods");
                    pending(g, lp, POS);
                    assert!(!menu_open(g), "a cancelled use opens no menu");
                    open(g, lp, POS, 0.0);
                    assert_eq!(asked.load(Relaxed), 2);
                    pending(g, lp, POS);

                    // An open the handoff would refuse (a guest not simulated) is not asked or rolled.
                    cancel.store(false, Relaxed);
                    let set_kind = |g: &mut sunrise_gameplay::game::ServerGame<'_>, kind| {
                        g.server
                            .lan
                            .as_mut()
                            .unwrap()
                            .hub
                            .guests
                            .update(0, |guest| {
                                guest.kind = kind;
                            });
                    };
                    set_kind(g, sunrise_sim::lan::guest::GuestKind::Fake);
                    assert!(
                        g.as_player(lp, 12, |g, lp| g
                            .open_block_effect_menu(lp, [POS.0, POS.1, POS.2]))
                            .is_some()
                    );
                    set_kind(g, sunrise_sim::lan::guest::GuestKind::Network);
                    assert_eq!(asked.load(Relaxed), 2, "a refused open is not asked");
                    pending(g, lp, POS);

                    open(g, lp, POS, 0.0);
                    assert_eq!(asked.load(Relaxed), 3);
                    consumed(g, lp, POS);
                    assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
                    // The handoff that ends the use installs the menu without asking again.
                    assert!(menu_open(g), "an allowed use opens the menu");
                    assert_eq!(asked.load(Relaxed), 3, "one ask for one open");
                })
            },
        );
    });
}

/// One gate for every block container's open: a lock refuses before `container_opened` is
/// asked; a cancel leaves no statistic, loot or menu on a barrel, a shulker box and an
/// ender chest; an ender chest with no block entity opens as it does unmodded; and a
/// listener that takes the block away and answers `Continue` opens nothing.
fn block_open_gate_orders_locks_covers_containers_and_rechecks() {
    use std::sync::atomic::Ordering::Relaxed;
    let gate = OpenGate::default();
    let (cancel, asked, lock, lock_checks, meddle) = (
        gate.cancel.clone(),
        gate.asked.clone(),
        gate.lock.clone(),
        gate.lock_checks.clone(),
        gate.meddle.clone(),
    );
    with_game(|g| {
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("gate", Box::new(gate))].into(),
            || {
                g.with_turn(|g, lp| {
                let stat = |g: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn, name: &str| {
                    g.as_player(lp, 12, |_, lp| lp.common.pl.stats.get("custom", name)).unwrap()
                };
                let menu_open = |g: &sunrise_gameplay::game::ServerGame<'_>| {
                    g.server.lan.as_ref().unwrap().hub.guests[0].menu.is_some()
                };

                lock.store(true, Relaxed);
                place(g, lp, POS, TABLE, 37);
                open(g, lp, POS, 0.0);
                assert_eq!(asked.load(Relaxed), 0, "a locked chest is not asked");
                assert_eq!(lock_checks.load(Relaxed), 1, "one refusal, one notice");
                pending(g, lp, POS);
                // `ChestBlock.useWithoutItem` counts the use although the lock kept the menu.
                assert_eq!(stat(g, lp, "minecraft:open_chest"), 1);
                assert!(!menu_open(g));
                lock.store(false, Relaxed);

                let keyed = (6, 64, 8);
                assert!(g.run_command(lp, &format!(
                    "setblock 6 64 8 minecraft:chest{{lock:{{items:\"minecraft:diamond\"}},                     LootTable:\"{TABLE}\",LootTableSeed:37L}}"
                )));
                open(g, lp, keyed, 0.0);
                pending_seed(g, lp, keyed, &[37]);
                assert_eq!(
                    stat(g, lp, "minecraft:open_chest"),
                    2,
                    "a vanilla lock counts too"
                );
                assert!(!menu_open(g));

                for (pos, block, counted) in [
                    ((10, 64, 8), "minecraft:barrel", "minecraft:open_barrel"),
                    (
                        (12, 64, 8),
                        "minecraft:shulker_box",
                        "minecraft:open_shulker_box",
                    ),
                ] {
                    assert!(g.run_command(lp, &format!(
                        "setblock {} {} {} {block}{{LootTable:\"{TABLE}\",LootTableSeed:37L}}",
                        pos.0, pos.1, pos.2
                    )));
                    cancel.store(true, Relaxed);
                    open(g, lp, pos, 0.0);
                    pending_seed(g, lp, pos, &[37]);
                    assert_eq!(stat(g, lp, counted), 0, "{block}");
                    assert!(!menu_open(g), "{block}");
                    cancel.store(false, Relaxed);
                    open(g, lp, pos, 0.0);
                    consumed(g, lp, pos);
                    assert_eq!(stat(g, lp, counted), 1, "{block}");
                    assert!(menu_open(g), "{block}");
                    g.guest_close_all(lp, 12);
                }

                let ender = (14, 64, 8);
                assert!(g.run_command(lp, "setblock 14 64 8 minecraft:ender_chest"));
                lp.common.lv.world.block_entities.remove(&ender);
                cancel.store(true, Relaxed);
                open(g, lp, ender, 0.0);
                assert_eq!(stat(g, lp, "minecraft:open_enderchest"), 0);
                assert!(!menu_open(g));
                cancel.store(false, Relaxed);
                let before = asked.load(Relaxed);
                open(g, lp, ender, 0.0);
                assert_eq!(asked.load(Relaxed), before + 1);
                assert_eq!(stat(g, lp, "minecraft:open_enderchest"), 1);
                assert!(menu_open(g));
                g.guest_close_all(lp, 12);

                let taken = (8, 64, 12);
                place(g, lp, taken, TABLE, 37);
                meddle.store(true, Relaxed);
                open(g, lp, taken, 0.0);
                assert_eq!(stat(g, lp, "minecraft:open_chest"), 2, "no third use counted");
                assert!(!menu_open(g), "the asked chest is gone");
                meddle.store(false, Relaxed);

                // A carrier fence holds the cell: a guest's open is refused before the ask.
                let fenced = (4, 64, 8);
                place(g, lp, fenced, TABLE, 37);
                lp.common.lv.world.carrier_fences.lock_cell([fenced.0, fenced.1, fenced.2]);
                let before = asked.load(Relaxed);
                open(g, lp, fenced, 0.0);
                assert_eq!(asked.load(Relaxed), before, "a fenced chest is not asked");
                pending_seed(g, lp, fenced, &[37]);
                assert_eq!(stat(g, lp, "minecraft:open_chest"), 2, "a fenced open counts nothing");
                assert!(!menu_open(g), "a fenced chest opens no menu");
                lp.common.lv.world.carrier_fences.unlock_cell([fenced.0, fenced.1, fenced.2]);

                // The host's own use of a vanilla-locked chest counts as the guest's does.
                let host_stat = |lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                    lp.common.pl.stats.get("custom", "minecraft:open_chest")
                };
                let selected = lp.common.pl.selected;
                lp.common.pl.inventory[selected] = None;
                let host_chest = (6, 64, 12);
                assert!(g.run_command(lp, &format!(
                    "setblock 6 64 12 minecraft:chest{{lock:{{items:\"minecraft:diamond\"}},LootTable:\"{TABLE}\",LootTableSeed:37L}}"
                )));
                let host_before = host_stat(lp);
                let asked_before = asked.load(Relaxed);
                g.open_block_effect_menu(lp, [host_chest.0, host_chest.1, host_chest.2]);
                assert_eq!(asked.load(Relaxed), asked_before, "a locked chest is not asked");
                assert_eq!(host_stat(lp), host_before + 1, "the host's locked use counts");
                pending_seed(g, lp, host_chest, &[37]);
                lp.common.lv.world.carrier_fences.lock_cell([host_chest.0, host_chest.1, host_chest.2]);
                g.open_block_effect_menu(lp, [host_chest.0, host_chest.1, host_chest.2]);
                assert_eq!(host_stat(lp), host_before + 1, "a fenced host open counts nothing");
                lp.common.lv.world.carrier_fences.unlock_cell([host_chest.0, host_chest.1, host_chest.2]);
            })
            },
        );
    });
}

fn hopper_pull_unpacks_source_once() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            assert!(g.run_command(lp, "setblock 8 63 8 minecraft:hopper"));
            place(g, lp, POS, TABLE, 37);
            g.hopper_try_move_items(lp, (8, 63, 8));
            consumed(g, lp, POS);
            assert_eq!(count(g, lp, (8, 63, 8), "minecraft:diamond"), 1);
            lp.lv.hoppers.insert(
                (8, 63, 8),
                sunrise_gameplay_common::hoppers::HopperState::with_cooldown(0),
            );
            g.hopper_try_move_items(lp, (8, 63, 8));
            assert_eq!(
                count(g, lp, (8, 63, 8), "minecraft:diamond")
                    + count(g, lp, POS, "minecraft:diamond"),
                1
            );
        });
    });
}

fn hopper_push_unpacks_destination_once() {
    with_game(|g| {
        g.with_turn(|g, lp| {
        assert!(g.run_command(lp, "setblock 7 64 8 minecraft:hopper[facing=east]{Items:[{Slot:0b,id:\"minecraft:cobblestone\",count:1}]}"));
        place(g, lp, POS, TABLE, 37);
        g.hopper_try_move_items(lp, (7, 64, 8));
        consumed(g, lp, POS);
        assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
        assert_eq!(count(g, lp, POS, "minecraft:cobblestone"), 1);
        assert!(g.run_command(lp, "item replace block 7 64 8 container.0 with minecraft:cobblestone"));
        lp.lv.hoppers.insert(
            (7, 64, 8),
            sunrise_gameplay_common::hoppers::HopperState::with_cooldown(0),
        );
        g.hopper_try_move_items(lp, (7, 64, 8));
        assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
    });
    });
}

fn comparator_first_read_unpacks_and_measures() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            place(g, lp, POS, TABLE, 37);
            assert!(g.run_command(lp, "setblock 9 64 8 minecraft:comparator[facing=west]"));
            let tick =
                |g: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    g.with_level(lp, |b, l, t| {
                        b.scheduled_block_tick(l, t, BlockPos::new(9, 64, 8))
                    });
                };
            tick(g, lp);
            consumed(g, lp, POS);
            assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
            assert!(
                lp.common
                    .lv
                    .block_ticks
                    .comparator_outputs
                    .get(&BlockPos::new(9, 64, 8))
                    .copied()
                    .unwrap_or(0)
                    > 0
            );
            tick(g, lp);
            assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
        });
    });
}

fn block_break_unpacks_before_contents_drop() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            place(g, lp, POS, TABLE, 37);
            g.as_player(lp, 12, |g, lp| {
                lp.common.pl.creative = false;
                g.break_block(lp, [8, 64, 8]).unwrap();
            })
            .unwrap();
            consumed(g, lp, POS);
            assert_eq!(dropped(g, lp, "minecraft:diamond"), 1);
            g.as_player(lp, 12, |g, lp| g.break_block(lp, [8, 64, 8]).unwrap())
                .unwrap();
            assert_eq!(dropped(g, lp, "minecraft:diamond"), 1);
        });
    });
}

fn explosion_unpacks_before_contents_drop() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            place(g, lp, POS, TABLE, 37);
            let explode =
                |g: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    g.server_explode(
                        lp,
                        [8.5, 64.5, 8.5],
                        4.0,
                        sunrise_gameplay::game::server_side::explosion::BlockInteraction::Destroy,
                        false,
                    )
                    .unwrap()
                };
            explode(g, lp);
            consumed(g, lp, POS);
            assert_eq!(dropped(g, lp, "minecraft:diamond"), 1);
            clear_items(g, lp);
            explode(g, lp);
            assert_eq!(dropped(g, lp, "minecraft:diamond"), 0);
        });
    });
}

fn item_replace_unpacks_before_writing() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            place(g, lp, POS, TABLE, 37);
            assert!(g.run_command(
                lp,
                "item replace block 8 64 8 container.0 with minecraft:stone"
            ));
            consumed(g, lp, POS);
            assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
            assert_eq!(
                lp.common.lv.world.block_entities.get(&POS).unwrap().slots()[0]
                    .as_ref()
                    .unwrap()
                    .item
                    .as_ref(),
                "minecraft:stone"
            );
            assert!(g.run_command(
                lp,
                "item replace block 8 64 8 container.0 with minecraft:stone"
            ));
            assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
        });
    });
}

fn double_chest_rolls_each_half_once() {
    with_game(|g| {
        g.with_turn(|g, lp| {
        assert!(g.run_command(lp, "setblock 8 64 8 minecraft:chest[facing=north,type=left]{LootTable:\"test:left\",LootTableSeed:37L}"));
        assert!(g.run_command(lp, "setblock 9 64 8 minecraft:chest[facing=north,type=right]{LootTable:\"test:right\",LootTableSeed:91L}"));
        pending(g, lp, POS);
        pending(g, lp, (9, 64, 8));
        open(g, lp, POS, 2.0);
        consumed(g, lp, POS);
        consumed(g, lp, (9, 64, 8));
        assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
        assert_eq!(count(g, lp, (9, 64, 8), "minecraft:emerald"), 2);
        open(g, lp, POS, 2.0);
        assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
        assert_eq!(count(g, lp, (9, 64, 8), "minecraft:emerald"), 2);
    });
    });
}

fn cart(
    g: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> u32 {
    g.server.next_entity += 1;
    let id = g.server.next_entity;
    let at = Vec3::new(8.5, 64.0, 8.5);
    let mut c = Minecart::new(CartKind::Chest, at);
    c.loot = Some(PendingContainerLoot {
        table: Tag::String(TABLE.into()),
        seed: Some(Tag::Long(37)),
    });
    assert!(c.items.iter().all(Option::is_none));
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        cart_key(CartKind::Chest),
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    g.admit_new_cart(lp, base, ColdBase::new(), c);
    id
}
fn chest_minecart_open_uses_opener_once() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            let id = cart(g, lp);
            g.as_player(lp, 12, |g, lp| {
                let p = lp.common.pl.player.as_mut().unwrap();
                let k = p.attributes.key("minecraft:luck").unwrap();
                let h = p.attributes.get_instance(Some(k)).unwrap().unwrap();
                p.attributes
                    .edit(&h, |a, o| a.set_base_value(2.0, o))
                    .unwrap();
                let key = entity_key(lp, id).unwrap();
                g.open_cart_container(lp, key);
                g.open_cart_container(lp, key);
            })
            .unwrap();
            let c = lp
                .common
                .lv
                .bodies
                .carts
                .get(entity_key(lp, id).unwrap())
                .unwrap();
            assert!(c.loot.is_none());
            assert_eq!(
                c.items
                    .iter()
                    .flatten()
                    .filter(|s| &*s.item == "minecraft:diamond")
                    .map(|s| s.count)
                    .sum::<u32>(),
                3
            );
        });
    });
}
fn chest_minecart_break_unpacks_before_drop() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            let id = cart(g, lp);
            for _ in 0..2 {
                if let Some(key) = entity_key(lp, id) {
                    g.hurt_cart(
                        lp,
                        key,
                        100.0,
                        false,
                        false,
                        sunrise_gameplay::game::server_side::minecarts_server::CartHit::default(),
                    );
                }
            }
            assert!(entity_key(lp, id).is_none());
            assert_eq!(dropped(g, lp, "minecraft:diamond"), 1);
        });
    });
}

fn hopper_minecart_pull_unpacks_source_once() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            place(g, lp, POS, TABLE, 37);
            g.server.next_entity += 1;
            let id = g.server.next_entity;
            let at = Vec3::new(8.5, 62.5, 8.5);
            let base = EntityBase::new(
                EntityId::new(id).unwrap(),
                cart_key(CartKind::Hopper),
                [0, 0, 0, id as i32],
                at,
                DEFAULT_MAX_AIR,
            );
            let key = g.admit_new_cart(
                lp,
                base,
                ColdBase::new(),
                Minecart::new(CartKind::Hopper, at),
            );
            let mut hopper = lp.common.lv.bodies.carts.get(key).unwrap().clone();
            g.hopper_cart_suck(lp, key, &mut hopper);
            consumed(g, lp, POS);
            assert_eq!(
                hopper
                    .items
                    .iter()
                    .flatten()
                    .filter(|s| &*s.item == "minecraft:diamond")
                    .map(|s| s.count)
                    .sum::<u32>(),
                1
            );
            g.hopper_cart_suck(lp, key, &mut hopper);
            assert_eq!(
                hopper
                    .items
                    .iter()
                    .flatten()
                    .filter(|s| &*s.item == "minecraft:diamond")
                    .map(|s| s.count)
                    .sum::<u32>(),
                1
            );
        });
    });
}

fn dropper_push_unpacks_destination_once() {
    with_game(|g| {
        g.with_turn(|g, lp| {
        assert!(g.run_command(lp, "setblock 7 64 8 minecraft:dropper[facing=east]{Items:[{Slot:0b,id:\"minecraft:cobblestone\",count:1}]}"));
        place(g, lp, POS, TABLE, 37);
        let state = lp.common.lv.world.block(7, 64, 8);
        g.dispense_from(lp, BlockPos::new(7, 64, 8), state).unwrap();
        consumed(g, lp, POS);
        assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
        assert_eq!(count(g, lp, POS, "minecraft:cobblestone"), 1);
        assert!(g.run_command(lp, "item replace block 7 64 8 container.0 with minecraft:cobblestone"));
        g.dispense_from(lp, BlockPos::new(7, 64, 8), state).unwrap();
        assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
    });
    });
}

fn dispenser_selection_unpacks_source_once() {
    with_game(|g| {
        g.with_turn(|g, lp| {
        assert!(g.run_command(
            lp, "setblock 8 64 8 minecraft:dispenser{LootTable:\"test:first_access\",LootTableSeed:37L}"
        ));
        pending(g, lp, POS);
        let state = lp.common.lv.world.block(8, 64, 8);
        g.dispense_from(lp, BlockPos::new(8, 64, 8), state).unwrap();
        consumed(g, lp, POS);
        assert_eq!(dropped(g, lp, "minecraft:diamond"), 1);
        g.dispense_from(lp, BlockPos::new(8, 64, 8), state).unwrap();
        assert_eq!(dropped(g, lp, "minecraft:diamond"), 1);
    });
    });
}

fn execute_if_items_unpacks_before_reading() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            place(g, lp, POS, TABLE, 37);
            for _ in 0..2 {
                assert!(g.run_command(
                    lp,
                    "execute if items block 8 64 8 container.* minecraft:diamond run say found"
                ));
                consumed(g, lp, POS);
                assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
            }
        })
    });
}

fn loot_insert_unpacks_before_inserting() {
    with_game(|g| {
        g.with_turn(|g, lp| {
        place(g, lp, POS, TABLE, 37);
        for _ in 0..2 {
            assert!(g.run_command(lp, "loot insert 8 64 8 loot {pools:[{rolls:1,entries:[{type:\"minecraft:item\",name:\"minecraft:stone\"}]}]}"));
            consumed(g, lp, POS);
            assert_eq!(count(g, lp, POS, "minecraft:diamond"), 1);
        }
        assert_eq!(count(g, lp, POS, "minecraft:stone"), 2);
    });
    });
}

fn detector_rail_comparator_unpacks_cart_once() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            assert!(g.run_command(lp, "fill 7 63 7 10 63 9 minecraft:stone"));
            let id = cart(g, lp);
            assert!(g.run_command(lp, "setblock 8 64 8 minecraft:detector_rail[powered=true]"));
            let key = entity_key(lp, id).unwrap();
            assert!(lp.common.lv.bodies.carts.get(key).unwrap().loot.is_some());
            assert!(g.run_command(lp, "setblock 9 64 8 minecraft:comparator[facing=west]"));
            for _ in 0..2 {
                g.with_level(lp, |b, l, t| {
                    b.scheduled_block_tick(l, t, BlockPos::new(9, 64, 8))
                });
                let c = lp.common.lv.bodies.carts.get(key).unwrap();
                assert!(c.loot.is_none());
                assert_eq!(
                    c.items
                        .iter()
                        .flatten()
                        .filter(|s| &*s.item == "minecraft:diamond")
                        .map(|s| s.count)
                        .sum::<u32>(),
                    1
                );
                assert!(
                    lp.common
                        .lv
                        .block_ticks
                        .comparator_outputs
                        .get(&BlockPos::new(9, 64, 8))
                        .copied()
                        .unwrap_or(0)
                        > 0
                );
            }
        })
    });
}

fn double(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    assert!(game.run_command(lp, "setblock 8 64 8 minecraft:chest[facing=north,type=left]{LootTable:\"test:left\",LootTableSeed:37L}"));
    assert!(game.run_command(lp, "setblock 9 64 8 minecraft:chest[facing=north,type=right]{LootTable:\"test:right\",LootTableSeed:91L}"));
    pending(game, lp, POS);
    pending(game, lp, (9, 64, 8));
}
fn double_chest_hopper_pull_reads_only_needed_half() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            assert!(g.run_command(lp, "setblock 8 63 8 minecraft:hopper"));
            double(g, lp);
            // Vanilla's compound visits RIGHT (x=9) before LEFT (x=8), even
            // when the hopper is under the left block. RIGHT holds two emeralds.
            g.hopper_try_move_items(lp, (8, 63, 8));
            consumed(g, lp, (9, 64, 8));
            pending(g, lp, POS);
            assert_eq!(count(g, lp, (8, 63, 8), "minecraft:emerald"), 1);
            lp.lv.hoppers.insert(
                (8, 63, 8),
                sunrise_gameplay_common::hoppers::HopperState::with_cooldown(0),
            );
            g.hopper_try_move_items(lp, (8, 63, 8));
            pending(g, lp, POS);
            assert_eq!(count(g, lp, (8, 63, 8), "minecraft:emerald"), 2);
            for _ in 0..2 {
                lp.lv.hoppers.insert(
                    (8, 63, 8),
                    sunrise_gameplay_common::hoppers::HopperState::with_cooldown(0),
                );
                g.hopper_try_move_items(lp, (8, 63, 8));
            }
            consumed(g, lp, POS);
            assert_eq!(count(g, lp, (8, 63, 8), "minecraft:diamond"), 1);
            assert_eq!(count(g, lp, (8, 63, 8), "minecraft:emerald"), 2);
        });
    });
}

fn double_chest_hopper_push_keeps_other_half_pending() {
    with_game(|g| {
        g.with_turn(|g, lp| {
        assert!(g.run_command(lp, "setblock 7 64 8 minecraft:hopper[facing=east]{Items:[{Slot:0b,id:\"minecraft:cobblestone\",count:1}]}"));
        double(g, lp);
        g.hopper_try_move_items(lp, (7, 64, 8));
        consumed(g, lp, (9, 64, 8));
        pending(g, lp, POS);
        assert_eq!(count(g, lp, (9, 64, 8), "minecraft:emerald"), 2);
        assert_eq!(count(g, lp, (9, 64, 8), "minecraft:cobblestone"), 1);
        assert!(g.run_command(lp, "item replace block 7 64 8 container.0 with minecraft:cobblestone"));
        lp.lv.hoppers.insert(
            (7, 64, 8),
            sunrise_gameplay_common::hoppers::HopperState::with_cooldown(0),
        );
        g.hopper_try_move_items(lp, (7, 64, 8));
        pending(g, lp, POS);
        assert_eq!(count(g, lp, (9, 64, 8), "minecraft:emerald"), 2);
    });
    });
}

fn pending_bytes(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
) -> Vec<u8> {
    pending(game, lp, pos);
    let pending = lp
        .common
        .lv
        .world
        .block_entity_extras(pos)
        .pending_loot
        .unwrap();
    let mut fields = sunrise_core::nbt::Compound::new();
    pending.write_tags(&mut fields);
    sunrise_core::nbt::write_named(
        &sunrise_core::nbt::NamedTag {
            name: "".into(),
            tag: Tag::Compound(fields),
        },
        sunrise_core::nbt::Limits::default(),
    )
    .unwrap()
}
fn clone_copy_preserves_pending_loot_independently() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            place(g, lp, POS, TABLE, 37);
            let original = pending_bytes(g, lp, POS);
            // An overwritten destination's different table must not survive.
            place(g, lp, (12, 64, 8), "test:right", 91);
            assert!(g.run_command(lp, "clone 8 64 8 8 64 8 12 64 8"));
            assert_eq!(pending_bytes(g, lp, POS), original);
            assert_eq!(pending_bytes(g, lp, (12, 64, 8)), original);
            open(g, lp, (12, 64, 8), 0.0);
            consumed(g, lp, (12, 64, 8));
            assert_eq!(count(g, lp, (12, 64, 8), "minecraft:diamond"), 1);
            assert_eq!(count(g, lp, (12, 64, 8), "minecraft:emerald"), 0);
            assert_eq!(pending_bytes(g, lp, POS), original);
            open(g, lp, (12, 64, 8), 0.0);
            assert_eq!(count(g, lp, (12, 64, 8), "minecraft:diamond"), 1);
        });
    });
}
fn clone_move_transfers_pending_loot() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            place(g, lp, POS, TABLE, 37);
            let original = pending_bytes(g, lp, POS);
            place(g, lp, (12, 64, 8), "test:right", 91);
            assert!(g.run_command(lp, "clone 8 64 8 8 64 8 12 64 8 replace move"));
            consumed(g, lp, POS);
            assert!(lp.common.lv.world.block_entities.get(&POS).is_none());
            assert_eq!(pending_bytes(g, lp, (12, 64, 8)), original);
            assert_eq!(dropped(g, lp, "minecraft:diamond"), 0);
            assert_eq!(dropped(g, lp, "minecraft:emerald"), 0);
            open(g, lp, (12, 64, 8), 0.0);
            consumed(g, lp, (12, 64, 8));
            assert_eq!(count(g, lp, (12, 64, 8), "minecraft:diamond"), 1);
        });
    });
}
fn structure_capture_disk_round_trip_keeps_pending_loot() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            sunrise_gameplay_common::game::growth_features::install_live_features(
                &g.res,
                &g.pack,
                &g.options,
                &Default::default(),
            );
            place(g, lp, POS, TABLE, 37);
            let original = pending_bytes(g, lp, POS);
            // fresh() supplies a unique scratch working directory for this world.
            g.server
                .session
                .install_fixture_root(std::env::current_dir().unwrap().join("world"));
            assert!(g.save_structure_area(
                lp,
                "test:pending",
                [8, 64, 8],
                [1, 1, 1],
                true,
                "fixture",
                true,
                false
            ));
            let captured = g.template_entry("test:pending").unwrap();
            let Tag::List(blocks) = captured.tag.get("blocks").unwrap() else {
                panic!("captured blocks")
            };
            let nbt = blocks[0].get("nbt").expect("captured block entity");
            assert_eq!(nbt.get("LootTable"), Some(&Tag::String(TABLE.into())));
            assert_eq!(nbt.get("LootTableSeed"), Some(&Tag::Long(37)));
            g.server.structure_templates.clear();
            let entry = g
                .template_entry("test:pending")
                .expect("read saved structure from disk");
            assert_eq!(entry.tag, captured.tag);
            lp.common
                .lv
                .world
                .chunks
                .insert((1, 0), Arc::new(sunrise_level::chunk::Chunk::empty(1, 0)));
            assert!(g.place_template_entry(
                lp,
                &entry,
                BlockPos::new(20, 64, 8),
                sunrise_gameplay_common::structure_blocks::load_settings(
                    sunrise_world::worldgen::structure::Mirror::None,
                    sunrise_world::worldgen::structure::Rotation::None,
                    1.0,
                    37,
                    false
                ),
                sunrise_world::worldgen::structure::Mirror::None,
                sunrise_world::worldgen::structure::Rotation::None
            ));
            let placed = lp
                .common
                .lv
                .world
                .block_entity_extras((20, 64, 8))
                .pending_loot
                .unwrap();
            assert_eq!(placed.table, Tag::String(TABLE.into()));
            assert!(matches!(placed.seed, Some(Tag::Long(_))));
            assert!(
                lp.common
                    .lv
                    .world
                    .block_entities
                    .get(&(20, 64, 8))
                    .unwrap()
                    .slots()
                    .iter()
                    .all(Option::is_none)
            );
            assert_eq!(pending_bytes(g, lp, POS), original);
            open(g, lp, (20, 64, 8), 0.0);
            consumed(g, lp, (20, 64, 8));
            assert_eq!(count(g, lp, (20, 64, 8), "minecraft:diamond"), 1);
            assert_eq!(pending_bytes(g, lp, POS), original);
            open(g, lp, (20, 64, 8), 0.0);
            assert_eq!(count(g, lp, (20, 64, 8), "minecraft:diamond"), 1);
        });
    });
}

fn clone_selection_modes_match_pending_payloads() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            place(g, lp, POS, TABLE, 37);
            let original = pending_bytes(g, lp, POS);
            place(g, lp, (13, 64, 8), "test:right", 91);
            let skipped = pending_bytes(g, lp, (13, 64, 8));
            for mode in ["masked", "filtered minecraft:chest", "replace"] {
                place(g, lp, (12, 64, 8), "test:right", 91);
                assert!(g.run_command(lp, &format!("clone 8 64 8 9 64 8 12 64 8 {mode}")));
                assert_eq!(pending_bytes(g, lp, (12, 64, 8)), original);
                assert_eq!(pending_bytes(g, lp, POS), original);
                if mode == "replace" {
                    consumed(g, lp, (13, 64, 8));
                    assert!(
                        lp.common
                            .lv
                            .world
                            .block_entities
                            .get(&(13, 64, 8))
                            .is_none()
                    );
                } else {
                    assert_eq!(pending_bytes(g, lp, (13, 64, 8)), skipped);
                }
                assert_eq!(dropped(g, lp, "minecraft:emerald"), 0);
            }
            let before = pending_bytes(g, lp, (12, 64, 8));
            assert!(!g.run_command(lp, "clone 8 64 8 8 64 8 12 64 8 filtered minecraft:stone"));
            assert_eq!(pending_bytes(g, lp, (12, 64, 8)), before);
        });
    });
}

#[test]
#[ignore = "daily"]
fn random_selection_streams() {
    use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
    use sunrise_items::loot_caps::{ItemCaps, ItemRegistries};
    use sunrise_items::random_sequences::RandomSequences;
    use sunrise_world::loot::access::{ClockLayout, ClockValues, LootFacts, LootOps, ParamSet};
    use sunrise_world::loot::bind::{GenerationSources, LootRegistry};
    use sunrise_world::loot::{LootData, PackOverlay, kinds::RegistryKind};
    use sunrise_world::proof::k_p1::{ProofEffects, ProofReads};
    use sunrise_world::rows::{RegistryRows, RowRegistry};
    struct DiamondRows(TagGeneration);
    impl GenerationSources for DiamondRows {
        fn rows(&self) -> &dyn RegistryRows {
            &self.0
        }
        fn has_entry(&self, _: RegistryKind, _: &sunrise_core::identifier::Identifier) -> bool {
            false
        }
        fn has_tag(&self, _: RegistryKind, _: &sunrise_core::identifier::Identifier) -> bool {
            false
        }
        fn has_row_tag(&self, _: RowRegistry, _: &sunrise_core::identifier::Identifier) -> bool {
            false
        }
        fn has_param_set(&self, _: &sunrise_core::identifier::Identifier) -> bool {
            false
        }
        fn registered(&self) -> Option<&dyn LootRegistry> {
            None
        }
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let table = serde_json::json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
    let mut sequence_table = table.clone();
    sequence_table["random_sequence"] = "test:seq".into();
    let files = [
        (
            "loot_table/test:plain".into(),
            vec![serde_json::to_vec(&table).unwrap()],
        ),
        (
            "loot_table/test:sequence".into(),
            vec![serde_json::to_vec(&sequence_table).unwrap()],
        ),
    ];
    let tag_sources = TagSources {
        item: RegistrySource {
            ids: vec![sunrise_core::identifier::Identifier::parse("minecraft:diamond").unwrap()],
            tags: Vec::new(),
        },
        ..Default::default()
    };
    let rows = DiamondRows(TagGeneration::bind_with_rows(
        [(RowRegistry::ITEM, "minecraft:diamond", 0)],
        &tag_sources,
    ));
    let defaults = sunrise_world::item_defaults::read(root).unwrap();
    let loot = LootData::load(
        root,
        &PackOverlay {
            files: &files,
            ..PackOverlay::default()
        },
        &defaults,
        |_| {},
        &rows,
    )
    .unwrap();
    let catalog = sunrise_items::items::Items::for_tests(std::collections::HashMap::new());
    let registries = ItemRegistries::bind(&rows.0);
    let caps = ItemCaps::new(&catalog, &registries);
    let layout = ClockLayout::builtin();
    let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
    let reads = ProofReads::new(ClockValues::new(layout, totals).unwrap());
    let facts = LootFacts {
        set: ParamSet::default(),
        origin: None,
        this: None,
        interacting: None,
        target: None,
        attacker: None,
        direct_attacker: None,
        last_damage_player: None,
        damage: None,
        tool: None,
        tool_extra: None,
        explosion_radius: None,
        block: None,
        enchantment_level: None,
        enchantment_active: None,
        container: None,
        luck: 0.0,
    };
    let roll = |table: &str, seed, random: &mut LevelRandom, sequences: &mut RandomSequences| {
        let pending = PendingContainerLoot {
            table: Tag::String(table.into()),
            seed,
        };
        let mut slots = vec![None; 27];
        let mut effects = ProofEffects::default();
        let ops = LootOps {
            facts: &facts,
            reads: &reads,
            items: &caps,
            dynamic: None,
            effects: &mut effects,
        };
        if let Some(FillRoll {
            stacks,
            random: drawn,
        }) = roll_fill(loot.generation(), &pending, ops, random, sequences, 123).unwrap()
        {
            drawn
                .with_stream(random, sequences, 123, |stream| {
                    place_fill(stacks, &mut slots, stream)
                })
                .unwrap();
        }
        slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|s| (i, s.item.to_string(), s.count)))
            .collect::<Vec<_>>()
    };
    let plain = |seed| {
        roll(
            "test:plain",
            None,
            &mut LevelRandom::for_level(LegacyRandom::new(seed)),
            &mut RandomSequences::default(),
        )
    };
    let first = plain(1);
    assert_eq!(first, vec![(24, "minecraft:diamond".to_owned(), 1)]);
    assert_eq!(first, plain(1));
    assert_ne!(first, plain(2));
    let mut level = LevelRandom::for_level(LegacyRandom::new(1));
    let mut unchanged = LegacyRandom::new(1);
    let mut sequences = RandomSequences::default();
    let before = sequences.get("test:seq", 123).state_words();
    let result = roll("test:sequence", None, &mut level, &mut sequences);
    assert_ne!(before, sequences.get("test:seq", 123).state_words());
    assert_eq!(level.next_int(), unchanged.next_int());
    assert_eq!(
        result,
        roll(
            "test:sequence",
            Some(Tag::Long(0)),
            &mut LevelRandom::for_level(LegacyRandom::new(2)),
            &mut RandomSequences::default()
        )
    );
    assert_eq!(
        roll(
            "test:sequence",
            Some(Tag::Long(37)),
            &mut LevelRandom::for_level(LegacyRandom::new(1)),
            &mut sequences
        ),
        roll(
            "test:sequence",
            Some(Tag::Long(37)),
            &mut LevelRandom::for_level(LegacyRandom::new(2)),
            &mut RandomSequences::default()
        )
    );
}

fn explicit_seed_is_position_independent() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            let other = (100, 70, -5);
            lp.common
                .lv
                .world
                .chunks
                .insert((6, -1), Arc::new(sunrise_level::chunk::Chunk::empty(6, -1)));
            let snapshot =
                |_g: &sunrise_gameplay::game::ServerGame<'_>,
                 lp: &sunrise_gameplay::game::server_side::ServerTurn,
                 pos| { lp.common.lv.world.block_entities[&pos].slots().to_vec() };
            let mut level_results = Vec::new();
            for seed in [1, 2, 1] {
                g.run_command(lp, "setblock 8 64 8 minecraft:air");
                assert!(g.run_command(
                    lp,
                    "setblock 8 64 8 minecraft:chest{LootTable:\"test:left\"}"
                ));
                *lp.common.lv.world.random.get_mut() =
                    LevelRandom::for_level(LegacyRandom::new(seed));
                g.unpack_loot(lp, LootTarget::Block(POS), None);
                level_results.push(snapshot(g, lp, POS));
            }
            assert_eq!(
                level_results[0]
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.as_ref().map(|s| (i, s.item.to_string(), s.count)))
                    .collect::<Vec<_>>(),
                vec![(24, "minecraft:diamond".to_owned(), 1)]
            );
            assert_eq!(level_results[0], level_results[2]);
            assert_ne!(level_results[0], level_results[1]);
            for pos in [POS, other] {
                g.run_command(
                    lp,
                    &format!("setblock {} {} {} minecraft:air", pos.0, pos.1, pos.2),
                );
                assert!(g.run_command(
                    lp,
                    &format!(
                        "setblock {} {} {} minecraft:chest{{LootTable:\"test:sequence_position\"}}",
                        pos.0, pos.1, pos.2
                    )
                ));
                g.server.rand_sequences = Default::default();
                g.unpack_loot(lp, LootTarget::Block(pos), None);
            }
            assert_eq!(snapshot(g, lp, POS), snapshot(g, lp, other));
            place(g, lp, POS, TABLE, 37);
            *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(1));
            g.unpack_loot(lp, LootTarget::Block(POS), None);
            let contents = lp.common.lv.world.block_entities[&POS].slots().to_vec();
            place(g, lp, other, TABLE, 37);
            *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(2));
            g.unpack_loot(lp, LootTarget::Block(other), None);
            assert_eq!(contents, lp.common.lv.world.block_entities[&other].slots());
        });
    });
}

struct FillListener {
    mode: u32,
    seen: Arc<Mutex<Vec<(String, Option<u128>, [f64; 3], Vec<(String, u32)>)>>>,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for FillListener {
    fn container_loot_filled(
        &self,
        _: &dyn mod_api::LevelHost,
        event: &mut mod_api::ContainerLootFilledEvent<'_, '_>,
    ) {
        self.seen.lock().unwrap().push((
            event.context.table.into(),
            event.context.opener,
            event.context.origin,
            event
                .drops
                .iter()
                .map(|s| {
                    (
                        mod_api::__private::item_key_id(s.item())
                            .unwrap()
                            .to_string(),
                        s.count(),
                    )
                })
                .collect(),
        ));
        if self.mode == 3 {
            event.drops.clear();
            let key = mod_api::__private::item_key("minecraft:diamond").unwrap();
            let stack = mod_api::ItemStack::new(key, 1).unwrap();
            for _ in 0..30 {
                event.drops.push(stack.clone()).unwrap();
            }
        } else if self.mode != 0 {
            event.drops.clear();
            let id = if self.mode == 1 {
                "minecraft:emerald"
            } else {
                "minecraft:diamond"
            };
            let key = mod_api::__private::item_key(id).unwrap();
            let stack = mod_api::ItemStack::new(key, if self.mode == 1 { 3 } else { 100 }).unwrap();
            event.drops.push(stack).unwrap();
        }
    }
}

fn container_fill_listener_contract() {
    with_game(|g| {
        g.with_turn(|g, lp| {
        g.options.dedicated = Some(Vec::new());
        place(g, lp, POS, TABLE, 37);
        let initial_random = lp.common.lv.world.random.get().clone();
        open(g, lp, POS, 0.0);
        let baseline = lp.common.lv.world.block_entities[&POS].slots().to_vec();
        let baseline_random = lp.common.lv.world.random.get().state();

        // ServerPlayer.openMenu closes the old menu before constructing its replacement.
        // ChestBlockEntity.playSound draws a pitch for the last close and the first open.
        place(g, lp, POS, TABLE, 37);
        let mut reopened_random = lp.common.lv.world.random.get().clone();
        reopened_random.next_float();
        reopened_random.next_float();
        open(g, lp, POS, 0.0);
        assert_eq!(lp.common.lv.world.random.get().state(), reopened_random.state());
        g.guest_close_all(lp, 12);

        place(g, lp, POS, TABLE, 37);
        *lp.common.lv.world.random.get_mut() = initial_random;
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("empty", Box::new(EmptyFillMod))].into(),
            || {
                open(g, lp, POS, 0.0);
                assert_eq!(lp.common.lv.world.block_entities[&POS].slots(), baseline);
                assert_eq!(lp.common.lv.world.random.get().state(), baseline_random);
            },
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = |mode| {
            vec![mod_api::ModEntry::new(
                "fill",
                Box::new(FillListener {
                    mode,
                    seen: seen.clone(),
                }),
            )]
            .into()
        };
        // Compare the seedless roll from the same closed menu and RNG state too.
        g.guest_close_all(lp, 12);
        place(g, lp, POS, TABLE, 0);
        *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(123));
        open(g, lp, POS, 0.0);
        let seedless_slots = lp.common.lv.world.block_entities[&POS].slots().to_vec();
        let seedless_random = lp.common.lv.world.random.get().state();
        g.guest_close_all(lp, 12);
        place(g, lp, POS, TABLE, 0);
        *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(123));
        mod_platform::testing::with_mods(mods(0), || {
            open(g, lp, POS, 0.0);
            assert_eq!(lp.common.lv.world.block_entities[&POS].slots(), seedless_slots);
            assert_eq!(lp.common.lv.world.random.get().state(), seedless_random);
        });
        seen.lock().unwrap().clear();
        mod_platform::testing::with_mods(mods(3), || {
            place(g, lp, POS, TABLE, 37);
            open(g, lp, POS, 0.0);
            let slots = lp.common.lv.world.block_entities[&POS].slots();
            assert_eq!(slots.len(), 27);
            for slot in slots {
                let stack = slot.as_ref().unwrap();
                assert_eq!(&*stack.item, "minecraft:diamond");
                assert_eq!(stack.count, 1);
            }
            assert_eq!(30 - count(g, lp, POS, "minecraft:diamond"), 3);
        });
        seen.lock().unwrap().clear();
        mod_platform::testing::with_mods(mods(1), || {
            place(g, lp, POS, TABLE, 37);
            open(g, lp, POS, 0.0);
            assert_eq!(count(g, lp, POS, "minecraft:emerald"), 3);
            assert_eq!(
                lp.common.lv.world.block_entities[&POS]
                    .slots()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.as_ref().map(|s| (i, s.count)))
                    .collect::<Vec<_>>(),
                vec![(5, 1), (17, 1), (25, 1)]
            );
            assert_eq!(count(g, lp, POS, "minecraft:diamond"), 0);
            open(g, lp, POS, 0.0);
            assert_eq!(seen.lock().unwrap().len(), 1);
            assert!(g.run_command(lp, "setblock 12 64 8 minecraft:stone"));
            assert!(g.run_command(lp, "setblock 12 64 8 minecraft:air destroy"));
            assert_eq!(seen.lock().unwrap().len(), 1);
        });
        let first = seen.lock().unwrap().remove(0);
        assert_eq!(first.0, TABLE);
        assert_eq!(first.1, Some(12));
        assert_eq!(first.2, [8.5, 64.5, 8.5]);
        assert_eq!(first.3, vec![("minecraft:diamond".into(), 1)]);
        mod_platform::testing::with_mods(mods(0), || {
            assert!(g.run_command(lp, "setblock 8 63 8 minecraft:hopper"));
            place(g, lp, POS, TABLE, 37);
            g.hopper_try_move_items(lp, (8, 63, 8));
            assert_eq!(seen.lock().unwrap()[0].1, None);
        });
        seen.lock().unwrap().clear();
        mod_platform::testing::with_mods(mods(0), || {
            assert!(g.run_command(lp, "setblock 8 64 8 minecraft:chest[facing=north,type=left]{LootTable:\"test:left\",LootTableSeed:37L}"));
            assert!(g.run_command(lp, "setblock 9 64 8 minecraft:chest[facing=north,type=right]{LootTable:\"test:right\",LootTableSeed:91L}"));
            open(g, lp, POS, 0.0);
            let reads = seen.lock().unwrap();
            assert_eq!(reads.len(), 2);
            assert_eq!(reads[0].0, "test:left");
            assert_eq!(reads[0].3, vec![("minecraft:diamond".into(), 1)]);
            assert_eq!(reads[1].0, "test:right");
            assert_eq!(reads[1].3, vec![("minecraft:emerald".into(), 2)]);
        });
        seen.lock().unwrap().clear();
        mod_platform::testing::with_mods(mods(2), || {
            place(g, lp, POS, TABLE, 37);
            open(g, lp, POS, 0.0);
            assert_eq!(count(g, lp, POS, "minecraft:diamond"), 64);
            assert_eq!(
                lp.common.lv.world.block_entities[&POS]
                    .slots()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.as_ref().map(|s| (i, s.count)))
                    .collect::<Vec<_>>(),
                vec![(5, 1), (6, 1), (10, 4), (16, 27), (17, 12), (25, 19)]
            );
        });
    });
    });
}

fn vehicle_slot_read_fills_without_opener_while_acting() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            let cart_id = cart(game, lp);
            let cart = entity_key(lp, cart_id).unwrap();
            let resident = ItemStack::new("minecraft:stick", 4);
            lp.common.lv.bodies.carts.get_mut(cart).unwrap().items[0] = Some(resident.clone());
            let (tag, _) = sunrise_core::nbt::parse_snbt(&format!(
                r#"{{Pos:[8.5d,64d,8.5d],LootTable:"{TABLE}",LootTableSeed:37L}}"#
            ))
            .unwrap();
            let boat_id = game
                .load_boat(lp, tag, None, "minecraft:oak_chest_boat")
                .unwrap();
            let boat = entity_key(lp, boat_id).unwrap();
            assert!(
                game.common
                    .persist_raw(&lp.common, boat_id)
                    .unwrap()
                    .get("LootTable")
                    .is_some()
            );
            assert_eq!(
                game.common
                    .persist_raw(&lp.common, boat_id)
                    .unwrap()
                    .get("LootTableSeed"),
                Some(&Tag::Long(37))
            );
            lp.common.lv.bodies.boats.get_mut(boat).unwrap().items[0] = Some(resident.clone());

            let seen = Arc::new(Mutex::new(Vec::new()));
            mod_platform::testing::with_mods(
                vec![mod_api::ModEntry::new(
                    "fill",
                    Box::new(FillListener {
                        mode: 0,
                        seen: seen.clone(),
                    }),
                )]
                .into(),
                || {
                    game.as_player(lp, 12, |game, lp| {
                        assert!(game.native_acting_player(lp).is_some());
                        for entity in [cart_id, boat_id] {
                            seen.lock().unwrap().clear();
                            let slot = mod_api::ItemPlace::EntitySlot { entity, slot: 0 };
                            assert_eq!(
                                slot.with_stack(
                                    &mut sunrise_gameplay::game::server_side::ServerAt {
                                        g: game,
                                        lp
                                    },
                                    |stack| stack.count()
                                ),
                                Some(4)
                            );
                            let items = if entity == cart_id {
                                assert!(
                                    lp.common.lv.bodies.carts.get(cart).unwrap().loot.is_none()
                                );
                                &lp.common.lv.bodies.carts.get(cart).unwrap().items
                            } else {
                                assert!(
                                    game.common
                                        .persist_raw(&lp.common, boat_id)
                                        .unwrap()
                                        .get("LootTable")
                                        .is_none()
                                );
                                assert!(
                                    game.common
                                        .persist_raw(&lp.common, boat_id)
                                        .unwrap()
                                        .get("LootTableSeed")
                                        .is_none()
                                );
                                &lp.common.lv.bodies.boats.get(boat).unwrap().items
                            };
                            assert_eq!(items[0].as_ref(), Some(&resident));
                            let filled = items[1..].iter().flatten().collect::<Vec<_>>();
                            assert_eq!(filled, vec![&ItemStack::new("minecraft:diamond", 1)]);
                            assert_eq!(
                                seen.lock().unwrap().as_slice(),
                                &[(
                                    TABLE.to_owned(),
                                    None,
                                    [8.5, 64.0, 8.5],
                                    vec![("minecraft:diamond".to_owned(), 1)]
                                )],
                            );
                            assert_eq!(
                                slot.with_stack(
                                    &mut sunrise_gameplay::game::server_side::ServerAt {
                                        g: game,
                                        lp
                                    },
                                    |stack| stack.count()
                                ),
                                Some(4)
                            );
                            assert_eq!(seen.lock().unwrap().len(), 1);
                        }
                    })
                    .unwrap();
                },
            );
        });
    });
}

struct EmptyFillMod;
#[mod_api::__subscriptions]
impl mod_api::Hooks for EmptyFillMod {}

fn saved_carts_keep_a_loot_table_only_when_they_hold_a_container() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let keys: std::collections::HashSet<_> = [(0, 0)].into();
            let cases = [
                (
                    "minecraft:minecart",
                    "minecraft:chests/simple_dungeon",
                    None,
                ),
                (
                    "minecraft:tnt_minecart",
                    "minecraft:chests/simple_dungeon",
                    None,
                ),
                (
                    "minecraft:chest_minecart",
                    "minecraft:chests/simple_dungeon",
                    Some("minecraft:chests/simple_dungeon"),
                ),
                ("minecraft:hopper_minecart", "", Some("minecraft:")),
                // readChestVehicleSaveData: a table that is not an identifier reads as none, so
                // neither it nor the seed is saved.
                ("minecraft:chest_minecart", "Bad Name!", None),
            ];
            for (i, (kind, table, kept)) in cases.into_iter().enumerate() {
                let source =
                    format!(r#"{{Pos:[8.5d,64d,8.5d],LootTable:"{table}",LootTableSeed:73L}}"#);
                let (tag, _) = sunrise_core::nbt::parse_snbt(&source).unwrap();
                let id = game
                    .load_cart(lp, tag, Some([61, 0, 0, i as i32 + 1]), kind)
                    .unwrap();
                let key = entity_key(lp, id).unwrap();
                // The entity chunk's own writer, as a save writes it to disk.
                let (_, saved) = game.save_cart(lp, key, &keys).unwrap();
                assert_eq!(
                    (
                        saved.get("LootTable").cloned(),
                        saved.get("LootTableSeed").cloned()
                    ),
                    (
                        kept.map(|table| Tag::String(table.into())),
                        kept.map(|_| Tag::Long(73))
                    ),
                    "{kind}"
                );
            }
        })
    });
}

struct DurableStickListener(u32);
#[mod_api::__subscriptions]
impl mod_api::Hooks for DurableStickListener {
    fn container_loot_filled(
        &self,
        _: &dyn mod_api::LevelHost,
        event: &mut mod_api::ContainerLootFilledEvent<'_, '_>,
    ) {
        let key = mod_api::__private::item_key("minecraft:stick").unwrap();
        let mut stick = mod_api::ItemStack::new(key, 1).unwrap();
        stick
            .set_components(
                [
                    ("minecraft:max_stack_size".into(), Tag::Int(1)),
                    ("minecraft:max_damage".into(), Tag::Int(10)),
                ]
                .into(),
            )
            .unwrap();
        stick.set_damage(self.0);
        event.drops.clear();
        event.drops.push(stick).unwrap();
    }
}

fn container_fill_preserves_valid_damage_overrides() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            for damage in [0, 11] {
                mod_platform::testing::with_mods(
                    vec![mod_api::ModEntry::new(
                        "durable_stick",
                        Box::new(DurableStickListener(damage)),
                    )]
                    .into(),
                    || {
                        place(game, lp, POS, TABLE, 37);
                        open(game, lp, POS, 0.0);
                        let stacks: Vec<_> = lp.common.lv.world.block_entities[&POS]
                            .slots()
                            .iter()
                            .flatten()
                            .collect();
                        let [stick] = stacks.as_slice() else {
                            panic!("expected one replacement drop, got {stacks:?}");
                        };
                        assert_eq!(&*stick.item, "minecraft:stick");
                        assert_eq!(stick.count, 1);
                        assert_eq!(stick.damage, damage);
                        assert_eq!(game.items().stack_max_damage(stick), 10);
                    },
                );
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn transfers_between_containers() {
    if in_child("transfers_between_containers") {
        return;
    }
    run_group(&[
        (
            "hopper_pull_unpacks_source_once",
            hopper_pull_unpacks_source_once as fn(),
        ),
        (
            "hopper_push_unpacks_destination_once",
            hopper_push_unpacks_destination_once as fn(),
        ),
        (
            "hopper_minecart_pull_unpacks_source_once",
            hopper_minecart_pull_unpacks_source_once as fn(),
        ),
        (
            "dropper_push_unpacks_destination_once",
            dropper_push_unpacks_destination_once as fn(),
        ),
        (
            "dispenser_selection_unpacks_source_once",
            dispenser_selection_unpacks_source_once as fn(),
        ),
        (
            "double_chest_hopper_pull_reads_only_needed_half",
            double_chest_hopper_pull_reads_only_needed_half as fn(),
        ),
        (
            "double_chest_hopper_push_keeps_other_half_pending",
            double_chest_hopper_push_keeps_other_half_pending as fn(),
        ),
    ]);
}

#[test]
#[ignore = "daily"]
fn player_and_world_triggers() {
    if in_child("player_and_world_triggers") {
        return;
    }
    run_group(&[
        (
            "player_open_uses_admitted_guest_luck_and_entity",
            player_open_uses_admitted_guest_luck_and_entity as fn(),
        ),
        (
            "cancelled_block_open_rolls_nothing_and_asks_once",
            cancelled_block_open_rolls_nothing_and_asks_once as fn(),
        ),
        (
            "block_open_gate_orders_locks_covers_containers_and_rechecks",
            block_open_gate_orders_locks_covers_containers_and_rechecks as fn(),
        ),
        (
            "block_lock_reads_the_openers_hand_and_a_mod_may_lift_it",
            block_lock_reads_the_openers_hand_and_a_mod_may_lift_it as fn(),
        ),
        (
            "comparator_first_read_unpacks_and_measures",
            comparator_first_read_unpacks_and_measures as fn(),
        ),
        (
            "block_break_unpacks_before_contents_drop",
            block_break_unpacks_before_contents_drop as fn(),
        ),
        (
            "explosion_unpacks_before_contents_drop",
            explosion_unpacks_before_contents_drop as fn(),
        ),
        (
            "double_chest_rolls_each_half_once",
            double_chest_rolls_each_half_once as fn(),
        ),
        (
            "chest_minecart_open_uses_opener_once",
            chest_minecart_open_uses_opener_once as fn(),
        ),
        (
            "chest_minecart_break_unpacks_before_drop",
            chest_minecart_break_unpacks_before_drop as fn(),
        ),
        (
            "detector_rail_comparator_unpacks_cart_once",
            detector_rail_comparator_unpacks_cart_once as fn(),
        ),
    ]);
}

#[test]
#[ignore = "daily"]
fn commands_clone_and_structures() {
    if in_child("commands_clone_and_structures") {
        return;
    }
    run_group(&[
        (
            "item_replace_unpacks_before_writing",
            item_replace_unpacks_before_writing as fn(),
        ),
        (
            "execute_if_items_unpacks_before_reading",
            execute_if_items_unpacks_before_reading as fn(),
        ),
        (
            "loot_insert_unpacks_before_inserting",
            loot_insert_unpacks_before_inserting as fn(),
        ),
        (
            "clone_copy_preserves_pending_loot_independently",
            clone_copy_preserves_pending_loot_independently as fn(),
        ),
        (
            "clone_move_transfers_pending_loot",
            clone_move_transfers_pending_loot as fn(),
        ),
        (
            "clone_selection_modes_match_pending_payloads",
            clone_selection_modes_match_pending_payloads as fn(),
        ),
        (
            "structure_capture_disk_round_trip_keeps_pending_loot",
            structure_capture_disk_round_trip_keeps_pending_loot as fn(),
        ),
        (
            "saved_carts_keep_a_loot_table_only_when_they_hold_a_container",
            saved_carts_keep_a_loot_table_only_when_they_hold_a_container as fn(),
        ),
    ]);
}

#[test]
#[ignore = "daily"]
fn seeds_and_fill_listeners() {
    if in_child("seeds_and_fill_listeners") {
        return;
    }
    run_group(&[
        (
            "explicit_seed_is_position_independent",
            explicit_seed_is_position_independent as fn(),
        ),
        (
            "container_fill_listener_contract",
            container_fill_listener_contract as fn(),
        ),
        (
            "vehicle_slot_read_fills_without_opener_while_acting",
            vehicle_slot_read_fills_without_opener_while_acting as fn(),
        ),
        (
            "container_fill_preserves_valid_damage_overrides",
            container_fill_preserves_valid_damage_overrides as fn(),
        ),
    ]);
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

#[cfg(feature = "client")]
use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;

#[cfg(feature = "client")]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
