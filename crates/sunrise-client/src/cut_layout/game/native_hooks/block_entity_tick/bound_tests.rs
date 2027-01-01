//! A mod's block entity tickers in `block_entities.tick`, which reads each slot and block entity
//! once per visit: they tick as vanilla's `LevelChunk.BoundTickingBlockEntity.tick` does, in the
//! ticker list's order, only in block-ticking chunks, never once removed, with the block state
//! checked on every visit, and not while their mod is off or after their tick panicked.
use super::tick_tests::{enable_block_ticks, with_mods_game};
use mod_api::{BlockEntityPart, BlockEntityTickEvent, BlockPart, Hooks, ModEntry, Registrar};
use std::sync::{Arc, Mutex};
use sunrise_gameplay::game::block_entity_ticks::{BlockEntityTick, BlockEntityTickSlot};
use sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases;
use sunrise_gameplay_common::game::published_loops::LoopFlow;
use sunrise_level::block_entities::Pos;
use sunrise_level::chunk::Chunk;
use sunrise_level::containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields};

const MACHINE: &str = "bound_tick:machine";
const KIND: &str = "bound_tick:ticker";
const A: Pos = (1, 64, 1);
const B: Pos = (3, 64, 1);
const C: Pos = (5, 64, 9);

/// The mod: its ticker notes the first data slot of each block entity it ticks.
#[derive(Clone, Default)]
struct Ticker {
    /// The first data slot of each block entity ticked, in order.
    seen: Arc<Mutex<Vec<i32>>>,
    /// The first data slot whose tick panics.
    panics_on: Arc<Mutex<Option<i32>>>,
    /// The sampler's entity type name on the thread during each tick (Linux, where it is kept).
    #[cfg(target_os = "linux")]
    names: Arc<Mutex<Vec<&'static str>>>,
}

#[mod_api::sunrise_part]
impl BlockPart for Ticker {}
#[mod_api::sunrise_part]
impl BlockEntityPart for Ticker {
    fn block_entity_tick(&self, event: &mut BlockEntityTickEvent<'_>) {
        let Some(id) = event.subject.with_view(|view| view.data_slots()[0]) else {
            return;
        };
        self.seen.lock().unwrap().push(id);
        #[cfg(target_os = "linux")]
        self.names.lock().unwrap().push(
            sunrise_threads::work::name(
                sunrise_threads::work::Space::Entity,
                sunrise_threads::sampler::context().entity_type,
            )
            .unwrap_or(""),
        );
        let panics = *self.panics_on.lock().unwrap() == Some(id);
        if panics {
            panic!("bound_tick: the tick of {id} panics");
        }
    }
}

#[mod_api::__subscriptions]
impl Hooks for Ticker {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let kind = r.block_entity_type("ticker").blocks(&[MACHINE]).build();
        r.block_entity_part(&kind, self.clone()).unwrap();
    }

    fn blocks(&self, _: &mod_api::RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
        event
            .register(mod_api::Block::new(MACHINE, "minecraft:furnace").with_item(false))
            .unwrap();
    }
}

/// Notes each block entity whose tick ran, after it.
#[derive(Default)]
struct After(Vec<Pos>);

impl BlockEntityTickSlot for After {
    fn after(&mut self, tick: &mut BlockEntityTick<'_, '_>) {
        self.0.push(tick.pos);
    }
}

/// Once, when the loop is about to tick the block entity at `at`, does `act` to the game.
struct Before {
    at: Pos,
    act: Option<
        fn(
            &mut sunrise_gameplay::game::ServerGame<'_>,
            &mut sunrise_gameplay::game::server_side::ServerTurn,
        ),
    >,
}

impl BlockEntityTickSlot for Before {
    fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
        if tick.pos == self.at
            && let Some(act) = self.act.take()
        {
            act(tick.game, tick.lp);
        }
        LoopFlow::Continue
    }
}

fn row(id: i32) -> BlockEntity {
    BlockEntity::Mod(Box::new(ModBlockEntity::new(
        KIND.into(),
        ModBlockEntityFields {
            data: vec![id],
            ..Default::default()
        },
    )))
}

/// The mod's block at `pos`, with its block entity whose first data slot is `id`.
fn place(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: Pos,
    id: i32,
) {
    let state = game.pack.assets.registry.default_state(MACHINE).unwrap();
    lp.common.lv.world.set(pos.0, pos.1, pos.2, state).unwrap();
    lp.common.lv.world.block_entities.insert(pos, row(id));
}

/// The mod installed, its block entity type's owner published (so a disabled mod's block
/// entities are known as its own), and a game on the prepared resources with a player over chunk
/// (0, 0), whose blocks tick.
fn with_bound(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Ticker)) {
    let ticker = Ticker::default();
    let entries = vec![ModEntry::new("bound_tick", Box::new(ticker.clone()))];
    let owners = || {
        mod_api::__private::install_content_owners(
            [(MACHINE, "bound_tick")],
            [],
            [(KIND, "bound_tick")],
            [],
        );
    };
    with_mods_game(entries, owners, |game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            enable_block_ticks(game, lp);
        });
        test(game, &ticker);
    });
}

fn seen(ticker: &Ticker) -> Vec<i32> {
    ticker.seen.lock().unwrap().clone()
}

fn glass(game: &sunrise_gameplay::game::ServerGame<'_>) -> sunrise_world::registry::BlockStateId {
    game.pack
        .assets
        .registry
        .default_state("minecraft:glass")
        .unwrap()
}

#[test]
#[ignore = "daily"]
fn mod_block_entities_tick_in_ticker_order_only_in_block_ticking_chunks() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::bound_tests::mod_block_entities_tick_in_ticker_order_only_in_block_ticking_chunks";
    if run_fresh_cases(NAME, "SUNRISE_BOUND_TICK_ORDER", &["run"]) {
        return;
    }
    with_bound(|game, ticker| {
        game.with_turn(|game, lp| {
            // Loaded, but far beyond the player's simulation distance.
            let far = (64 * 16 + 1, 64, 1);
            lp.common
                .lv
                .world
                .chunks
                .insert((64, 0), Arc::new(Chunk::empty(64, 0)));
            for (pos, id) in [(C, 3), (A, 1), (far, 4), (B, 2)] {
                place(game, lp, pos, id);
            }
            let ticking = game.block_ticking_area(lp);
            assert!(ticking(A.0, A.2) && !ticking(far.0, far.2));
            let mut after = After::default();
            game.tick_block_entities_with(lp, &mut after).unwrap();
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            assert_eq!(seen(ticker), [3, 1, 2, 3, 1, 2]);
            assert_eq!(after.0, [C, A, B]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_removed_or_replaced_mod_block_entity_ticks_no_more_as_the_old_one() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::bound_tests::a_removed_or_replaced_mod_block_entity_ticks_no_more_as_the_old_one";
    if run_fresh_cases(NAME, "SUNRISE_BOUND_TICK_REMOVAL", &["run"]) {
        return;
    }
    with_bound(|game, ticker| {
        game.with_turn(|game, lp| {
            for (pos, id) in [(A, 1), (B, 2), (C, 3)] {
                place(game, lp, pos, id);
            }
            // Removed by a slot while the pass visits A: B, later in the list, is passed over.
            let mut remove_b = Before {
                at: A,
                act: Some(|_, lp| {
                    lp.common.lv.world.block_entities.remove(&B);
                }),
            };
            game.tick_block_entities_with(lp, &mut remove_b).unwrap();
            assert_eq!(seen(ticker), [1, 3]);
            // Removed between passes, with the game's own loop.
            lp.common.lv.world.block_entities.remove(&C);
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            assert_eq!(seen(ticker), [1, 3, 1]);
            // Replaced in place by a new instance of the same type: the slot ticks the new one.
            lp.common.lv.world.block_entities.replace(A, row(10));
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            assert_eq!(seen(ticker), [1, 3, 1, 10]);
            // Replaced by the slot visiting it, just before its tick: the new instance ticks, as the
            // tick reads the generation afresh.
            let mut replace_a = Before {
                at: A,
                act: Some(|_, lp| {
                    lp.common.lv.world.block_entities.replace(A, row(20));
                }),
            };
            game.tick_block_entities_with(lp, &mut replace_a).unwrap();
            assert_eq!(seen(ticker), [1, 3, 1, 10, 20]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_bound_ticker_checks_its_block_state_on_every_visit() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::bound_tests::a_bound_ticker_checks_its_block_state_on_every_visit";
    if run_fresh_cases(NAME, "SUNRISE_BOUND_TICK_STATE", &["run"]) {
        return;
    }
    with_bound(|game, ticker| {
        game.with_turn(|game, lp| {
            place(game, lp, A, 1);
            let valid = lp.common.lv.world.block(A.0, A.1, A.2);
            let lit = sunrise_gameplay_common::game::native_hooks::with_property(
                game.pack.assets.registry,
                valid,
                "lit",
                "true",
            )
            .unwrap();
            let glass = glass(game);
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            // Raw writes keep the block entity and its ticker: each visit reads the state again.
            let mut ticks = vec![1];
            for (state, ticked) in [(glass, false), (lit, true), (glass, false), (valid, true)] {
                lp.common.lv.world.set(A.0, A.1, A.2, state).unwrap();
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                if ticked {
                    ticks.push(1);
                }
                assert_eq!(seen(ticker), ticks);
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_disabled_mods_ticker_stops_until_the_mod_is_on_again() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::bound_tests::a_disabled_mods_ticker_stops_until_the_mod_is_on_again";
    if run_fresh_cases(NAME, "SUNRISE_BOUND_TICK_DISABLED", &["run"]) {
        return;
    }
    with_bound(|game, ticker| {
        game.with_turn(|game, lp| {
            place(game, lp, A, 1);
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            assert!(mod_api::__private::set_mod_enabled("bound_tick", false));
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            let mut after = After::default();
            game.tick_block_entities_with(lp, &mut after).unwrap();
            assert_eq!(seen(ticker), [1]);
            assert!(after.0.is_empty());
            assert!(mod_api::__private::set_mod_enabled("bound_tick", true));
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            assert_eq!(seen(ticker), [1, 1]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mod_disabled_by_the_visiting_slot_does_not_tick_that_entry() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::bound_tests::a_mod_disabled_by_the_visiting_slot_does_not_tick_that_entry";
    if run_fresh_cases(NAME, "SUNRISE_BOUND_TICK_SLOT_DISABLES", &["run"]) {
        return;
    }
    with_bound(|game, ticker| {
        game.with_turn(|game, lp| {
            place(game, lp, A, 1);
            // The pass checked the owner before `before`; the slot then turns the mod off, so only
            // the check after the slot keeps the entry from its tick and its after-slot.
            let mut slots = (
                Before {
                    at: A,
                    act: Some(|_, _| {
                        assert!(mod_api::__private::set_mod_enabled("bound_tick", false));
                    }),
                },
                After::default(),
            );
            game.tick_block_entities_with(lp, &mut slots).unwrap();
            assert!(mod_api::__private::block_entity_owner_disabled(KIND));
            assert!(seen(ticker).is_empty());
            assert!(slots.1.0.is_empty());
            assert!(mod_api::__private::set_mod_enabled("bound_tick", true));
            game.tick_block_entities_with(lp, &mut slots.1).unwrap();
            assert_eq!(seen(ticker), [1]);
            assert_eq!(slots.1.0, [A]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_panicking_ticker_is_isolated_and_the_pass_goes_on() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::bound_tests::a_panicking_ticker_is_isolated_and_the_pass_goes_on";
    if run_fresh_cases(NAME, "SUNRISE_BOUND_TICK_PANIC", &["run"]) {
        return;
    }
    with_bound(|game, ticker| {
        game.with_turn(|game, lp| {
            for (pos, id) in [(A, 1), (B, 2), (C, 3)] {
                place(game, lp, pos, id);
            }
            *ticker.panics_on.lock().unwrap() = Some(2);
            let mut after = After::default();
            // The panic stays in the mod's call: the pass ends normally, and the mod's ticker is off
            // for the session from the one that panicked on. Whether a poisoned ticker's entry still
            // gets its after-slot is #7314, so only the entries up to the panic are pinned.
            game.tick_block_entities_with(lp, &mut after).unwrap();
            assert_eq!(seen(ticker), [1, 2]);
            assert_eq!(after.0[..2], [A, B]);
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            assert_eq!(seen(ticker), [1, 2]);
        });
    });
}

/// The sampler's entity label on a mod block entity's tick, between vanilla block entities of
/// other kinds in the ticker list: the label is named once per run of a kind, and each mod tick
/// still runs under its own.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "daily"]
fn each_mod_tick_runs_under_the_mod_block_entity_label() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::bound_tests::each_mod_tick_runs_under_the_mod_block_entity_label";
    if run_fresh_cases(NAME, "SUNRISE_BOUND_TICK_LABEL", &["run"]) {
        return;
    }
    with_bound(|game, ticker| {
        game.with_turn(|game, lp| {
            let (furnace, detector) = ((7, 64, 1), (9, 64, 1));
            let registry = &game.pack.assets.registry;
            let (furnace_state, detector_state) = (
                registry.default_state("minecraft:furnace").unwrap(),
                registry
                    .default_state("minecraft:daylight_detector")
                    .unwrap(),
            );
            lp.common
                .lv
                .world
                .set(furnace.0, furnace.1, furnace.2, furnace_state)
                .unwrap();
            lp.common.lv.world.block_entities.insert(
                furnace,
                BlockEntity::Furnace(sunrise_level::containers::Furnace {
                    kind: sunrise_level::containers::FurnaceKind::Furnace,
                    items: [None, None, None],
                    lit_remaining: 0,
                    lit_total: 0,
                    cooking_timer: 0,
                    cooking_total: 0,
                    speed: 1.0,
                    recipes_used: Default::default(),
                }),
            );
            place(game, lp, A, 1);
            lp.common
                .lv
                .world
                .set(detector.0, detector.1, detector.2, detector_state)
                .unwrap();
            lp.common
                .lv
                .world
                .block_entities
                .insert(detector, BlockEntity::DaylightDetector);
            place(game, lp, B, 2);
            // The first kind in the list is the furnace's: a label kept from it, or never renamed
            // for a later kind, would show on the mod ticks.
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            let order: Vec<Pos> = lp
                .common
                .lv
                .world
                .block_entities
                .ticker_slots()
                .iter()
                .map(|(pos, _)| *pos)
                .collect();
            assert_eq!(order, [furnace, A, detector, B]);
            assert_eq!(seen(ticker), [1, 2]);
            assert_eq!(
                *ticker.names.lock().unwrap(),
                ["mod_block_entity", "mod_block_entity"]
            );
        });
    });
}
