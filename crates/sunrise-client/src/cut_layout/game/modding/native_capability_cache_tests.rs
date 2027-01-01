//! `BlockCapabilityCache` in a real game: kept while nothing it depends on changes, looked up
//! again for each way the answer can change, and a move through kept handlers that aborts
//! loses nothing.
use mod_api::{
    BlockCapabilityCache, CapabilityKey, Hooks, HostTransaction, ITEMS, ItemResource, Registrar,
    ResourceHandler, ServerHost, TransactionContext,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use sunrise_gameplay_common::game::Dim;
use sunrise_items::items::ItemStack;
use sunrise_level::{
    chunk::Chunk,
    containers::{BlockEntity, ModBlockEntity},
};

/// A capability only the test mod answers, counting each time its provider is asked.
const COUNTED: CapabilityKey<dyn ResourceHandler<ItemResource>> =
    CapabilityKey::new("cache_bench:counted");
static ASKED: AtomicUsize = AtomicUsize::new(0);
/// How many slots the provider's next handler has: a provider whose answer changes with nothing
/// the cache sees.
static SLOTS: AtomicUsize = AtomicUsize::new(0);

/// A handler with nothing in it, of the size the provider was set to when it answered.
struct Empty(usize);
impl ResourceHandler<ItemResource> for Empty {
    fn size(&self, _: &mut dyn ServerHost) -> usize {
        self.0
    }
    fn resource(&self, _: &mut dyn ServerHost, _: usize) -> Option<ItemResource> {
        None
    }
    fn amount(&self, _: &mut dyn ServerHost, _: usize) -> u32 {
        0
    }
    fn capacity(&self, _: &mut dyn ServerHost, _: usize, _: Option<&ItemResource>) -> u32 {
        0
    }
    fn insert_at(
        &self,
        _: &mut dyn ServerHost,
        _: &TransactionContext,
        _: usize,
        _: &ItemResource,
        _: u32,
    ) -> Result<u32, mod_api::TransactionError<mod_api::Overanswered>> {
        Ok(0)
    }
    fn extract_at(
        &self,
        _: &mut dyn ServerHost,
        _: &TransactionContext,
        _: usize,
        _: &ItemResource,
        _: u32,
    ) -> Result<u32, mod_api::TransactionError<mod_api::Overanswered>> {
        Ok(0)
    }
}

struct CacheBench;
#[mod_api::__subscriptions]
impl Hooks for CacheBench {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let kind = r.block_entity_type("holder").blocks(&[]).build();
        r.block_entity_capability(&COUNTED, &kind, |_, _, _, _, offer| {
            ASKED.fetch_add(1, Ordering::Relaxed);
            offer.offer(|| Box::new(Empty(SLOTS.load(Ordering::Relaxed))));
        });
        // A block with no block entity, whose provider counts in the same way.
        let lodestone = r.block_key("minecraft:lodestone");
        r.block_capability(&COUNTED, &lodestone, |_, _, _, entity, offer| {
            ASKED.fetch_add(1, Ordering::Relaxed);
            if entity.is_none() {
                offer.offer(|| Box::new(Empty(SLOTS.load(Ordering::Relaxed))));
            }
        });
    }
}

const POS: (i32, i32, i32) = (1, 64, 1);

fn with_cache_mod(
    name: &str,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, mod_api::LevelRef),
) {
    if sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases(
        name,
        "SUNRISE_CAPABILITY_CACHE_CHILD",
        &["valid"],
    ) {
        return;
    }
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("cache_bench", Box::new(CacheBench))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_api::__private::mark_game_thread();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root = sunrise_gameplay_common::game::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_owned();
        sunrise_gameplay::game::native_entity_refs::tests::with_game_at(root, |game| {
            let level = game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                place_holder(game, lp, "minecraft:stone");
                game.level(lp, "minecraft:overworld").unwrap()
            });
            test(game, level);
        });
    });
}

/// The test mod's block entity at `POS`, on `block`.
fn place_holder(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    block: &str,
) {
    let state = game.pack.assets.registry.default_state(block).unwrap();
    lp.common.lv.world.set(POS.0, POS.1, POS.2, state).unwrap();
    let holder = ModBlockEntity::new("cache_bench:holder".into(), Default::default());
    lp.common
        .lv
        .world
        .block_entities
        .insert(POS, BlockEntity::Mod(Box::new(holder)));
}

fn cache(level: mod_api::LevelRef) -> BlockCapabilityCache<dyn ResourceHandler<ItemResource>> {
    BlockCapabilityCache::new(&COUNTED, level, [POS.0, POS.1, POS.2], None)
}

/// Whether the cache answers, and how many lookups reached the provider so far.
fn ask(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    cache: &mut BlockCapabilityCache<dyn ResourceHandler<ItemResource>>,
) -> (bool, usize) {
    let found = cache
        .get(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
        .is_some();
    (found, ASKED.load(Ordering::Relaxed))
}

/// The size of the handler the cache lends, if it lends one.
fn slots(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    cache: &mut BlockCapabilityCache<dyn ResourceHandler<ItemResource>>,
) -> Option<usize> {
    let handler = cache.get(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })?;
    Some(handler.size(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }))
}

#[test]
#[ignore = "daily"]
fn a_cache_asks_once_while_nothing_changes_and_again_when_invalidated() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_asks_once_while_nothing_changes_and_again_when_invalidated",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                let start = ASKED.load(Ordering::Relaxed);
                SLOTS.store(1, Ordering::Relaxed);
                for _ in 0..100 {
                    assert_eq!(
                        ask(game, lp, &mut cache),
                        (true, start + 1),
                        "kept: asked once"
                    );
                }
                // The provider would answer differently now, but nothing the cache sees changed.
                SLOTS.store(2, Ordering::Relaxed);
                assert_eq!(slots(game, lp, &mut cache), Some(1), "the kept answer");
                cache.invalidate();
                assert_eq!(
                    slots(game, lp, &mut cache),
                    Some(2),
                    "the provider's own invalidate"
                );
                assert_eq!(ask(game, lp, &mut cache), (true, start + 2));
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_cache_survives_a_level_switch_and_a_write_to_its_parked_level_invalidates_it() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_survives_a_level_switch_and_a_write_to_its_parked_level_invalidates_it",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                let start = ask(game, lp, &mut cache).1;
                game.set_root_dim(lp, Dim::Nether).unwrap();
                assert_eq!(lp.common.lv.dim(), Dim::Nether, "the overworld is parked");
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start),
                    "parked: still a hit, no host call"
                );
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start),
                    "in place again: the same kept answer"
                );
                game.set_root_dim(lp, Dim::Nether).unwrap();
                let granite = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:granite")
                    .unwrap();
                game.server
                    .levels
                    .0
                    .parts_mut(lp, Dim::Overworld)
                    .expect("the overworld is parked, not closed")
                    .common
                    .world
                    .set(POS.0, POS.1, POS.2, granite)
                    .unwrap();
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 1),
                    "a write to the parked level asked again, and a parked level answers"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_cache_first_asked_while_its_level_is_parked_asks_again_once_in_place() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_first_asked_while_its_level_is_parked_asks_again_once_in_place",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                let start = ASKED.load(Ordering::Relaxed);
                game.set_root_dim(lp, Dim::Nether).unwrap();
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 1),
                    "parked: the provider is asked"
                );
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 1),
                    "the same entity and state, now in place: kept"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_cache_asks_again_when_the_block_state_changes() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_asks_again_when_the_block_state_changes",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                let start = ask(game, lp, &mut cache).1;
                let granite = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:granite")
                    .unwrap();
                lp.common
                    .lv
                    .world
                    .set(POS.0, POS.1, POS.2, granite)
                    .unwrap();
                assert!(
                    lp.common.lv.world.block_entities.get(&POS).is_some(),
                    "the block entity stays"
                );
                assert_eq!(ask(game, lp, &mut cache), (true, start + 1));
                assert_eq!(ask(game, lp, &mut cache), (true, start + 1));
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_cache_follows_its_block_entity_removed_and_replaced() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_follows_its_block_entity_removed_and_replaced",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                let start = ask(game, lp, &mut cache).1;
                lp.common.lv.world.block_entities.remove(&POS);
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (false, start),
                    "removed: nothing there"
                );
                place_holder(game, lp, "minecraft:stone");
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 1),
                    "a new block entity: asked again"
                );
                // Replaced by another holder of the same type: a new block entity, a new answer.
                lp.common.lv.world.block_entities.remove(&POS);
                place_holder(game, lp, "minecraft:stone");
                assert_eq!(ask(game, lp, &mut cache), (true, start + 2));
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_cache_finds_nothing_while_its_chunk_is_unloaded() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_finds_nothing_while_its_chunk_is_unloaded",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                let start = ask(game, lp, &mut cache).1;
                lp.common.lv.world.chunks.remove(&(0, 0));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .unload(|pos| (pos.0 >> 4, pos.2 >> 4) == (0, 0));
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (false, start),
                    "unloaded: nothing there"
                );
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                place_holder(game, lp, "minecraft:stone");
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 1),
                    "reloaded: asked again"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_cache_finds_nothing_once_its_level_closes() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_finds_nothing_once_its_level_closes",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                assert!(ask(game, lp, &mut cache).0);
                game.native_lifecycle
                    .begin_open(Some(mod_api::Authority::IntegratedServer));
                assert!(
                    !ask(game, lp, &mut cache).0,
                    "a closed level's handles are stale"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_cache_hit_is_invalidated_when_its_level_is_closed_while_installed() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_hit_is_invalidated_when_its_level_is_closed_while_installed",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                let start = ask(game, lp, &mut cache).1;
                assert!(ask(game, lp, &mut cache).0, "armed: a hit");
                game.close_loaded_levels_for_stop(lp);
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (false, start),
                    "closed: the armed flags flipped, the lookup finds nothing"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_cache_without_a_listener_finds_nothing_once_its_level_is_closed() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_without_a_listener_finds_nothing_once_its_level_is_closed",
        |game, level| {
            game.with_turn(|game, lp| {
                // Its chunk is not loaded, so no listener is armed and every ask is a fresh lookup.
                let at = [40, 64, 40];
                let mut cache = BlockCapabilityCache::new(&COUNTED, level, at, None);
                assert!(!ask(game, lp, &mut cache).0);
                let state = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((2, 2), Arc::new(Chunk::empty(2, 2)));
                lp.common.lv.world.set(at[0], at[1], at[2], state).unwrap();
                let holder = ModBlockEntity::new("cache_bench:holder".into(), Default::default());
                lp.common.lv.world.block_entities.insert(
                    (at[0], at[1], at[2]),
                    BlockEntity::Mod(Box::new(holder)),
                );
                // A second cache arms itself, proving the position answers while the level is open.
                let mut control = BlockCapabilityCache::new(&COUNTED, level, at, None);
                assert!(ask(game, lp, &mut control).0, "open: the holder answers");
                let start = ASKED.load(Ordering::Relaxed);
                game.close_loaded_levels_for_stop(lp);
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (false, start),
                    "closed: the holder is still there, but the unarmed cache finds nothing and no provider is asked"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_cache_asks_again_when_a_mod_is_switched_off_or_on() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_cache_asks_again_when_a_mod_is_switched_off_or_on",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                let start = ask(game, lp, &mut cache).1;
                assert!(mod_api::__private::set_mod_enabled("cache_bench", false));
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (false, start),
                    "its provider is off"
                );
                assert!(mod_api::__private::set_mod_enabled("cache_bench", true));
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 1),
                    "back on: asked again"
                );
                assert!(mod_api::__private::set_mod_enabled("cache_bench", true));
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 1),
                    "on again changes nothing"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn moves_through_kept_handlers_conserve_every_item_when_some_abort() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::moves_through_kept_handlers_conserve_every_item_when_some_abort",
        |game, level| {
            game.with_turn(|game, lp| {
                let chest = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:chest")
                    .unwrap();
                for (x, full) in [(3, true), (5, false)] {
                    lp.common.lv.world.set(x, 64, 1, chest).unwrap();
                    let mut entity = BlockEntity::for_block("minecraft:chest").unwrap();
                    if full {
                        for (slot, stack) in entity.slots_mut().iter_mut().enumerate() {
                            *stack = Some(ItemStack::new(
                                ["minecraft:stone", "minecraft:dirt"][slot % 2],
                                64,
                            ));
                        }
                    }
                    lp.common.lv.world.block_entities.insert((x, 64, 1), entity);
                }
                let mut from = BlockCapabilityCache::new(&ITEMS, level, [3, 64, 1], None);
                let mut to = BlockCapabilityCache::new(&ITEMS, level, [5, 64, 1], None);
                let count =
                    |_game: &sunrise_gameplay::game::ServerGame<'_>,
                     lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                        [(3, 64, 1), (5, 64, 1)]
                            .iter()
                            .flat_map(|pos| {
                                lp.common
                                    .lv
                                    .world
                                    .block_entities
                                    .get(pos)
                                    .unwrap()
                                    .slots()
                                    .to_vec()
                            })
                            .flatten()
                            .map(|stack| u64::from(stack.count))
                            .sum::<u64>()
                    };
                let before = count(game, lp);
                // Where each cache's kept handler lives: an aborted move must not make it look again.
                let kept =
                    |cache: &mut BlockCapabilityCache<dyn ResourceHandler<ItemResource>>,
                     game: &mut sunrise_gameplay::game::ServerGame<'_>,
                     lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                        cache
                            .get(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                            .map(|handler| {
                                &**handler as *const dyn ResourceHandler<ItemResource> as *const ()
                            })
                    };
                let kept_before = (kept(&mut from, game, lp), kept(&mut to, game, lp));
                let entities =
                    |game: &sunrise_gameplay::game::ServerGame<'_>,
                     lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                        [[3, 64, 1], [5, 64, 1]].map(|pos| game.block_entity(lp, level, pos))
                    };
                let entities_before = entities(game, lp);
                let (mut moved, mut aborted) = (0, 0);
                for round in 0..300u32 {
                    // Each cache lends its own handler; the game is free for the move.
                    let source = from
                        .get(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                        .expect("the source chest answers");
                    let sink = to
                        .get(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                        .expect("the sink chest answers");
                    let abort = round.is_multiple_of(3);
                    let result =
                        (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                            as &mut dyn ServerHost)
                            .transaction(|host, tx| {
                                let n = mod_api::resource_util::move_resources(
                                    host,
                                    source,
                                    sink,
                                    |_, _| true,
                                    7,
                                    Some(tx),
                                )
                                .map_err(|_| 0u32)?;
                                if abort && n > 0 { Err(n) } else { Ok(n) }
                            });
                    match result {
                        Ok(n) => moved += n,
                        Err(mod_api::TransactionError::Aborted(n)) if n > 0 => aborted += 1,
                        Err(_) => {}
                    }
                    assert_eq!(count(game, lp), before, "round {round}");
                    assert_eq!(
                        entities(game, lp),
                        entities_before,
                        "round {round}: the same block entities"
                    );
                    assert_eq!(
                        (kept(&mut from, game, lp), kept(&mut to, game, lp)),
                        kept_before,
                        "round {round}: kept, not looked up again"
                    );
                }
                assert!(moved > 0 && aborted > 0);
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_providers_invalidation_counts_once_after_its_commit_and_not_when_aborted() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_providers_invalidation_counts_once_after_its_commit_and_not_when_aborted",
        |game, level| {
            game.with_turn(|game, lp| {
                let pos = [POS.0, POS.1, POS.2];
                let mut cache = cache(level);
                SLOTS.store(1, Ordering::Relaxed);
                let start = ask(game, lp, &mut cache).1;
                SLOTS.store(2, Ordering::Relaxed);
                let aborted = (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, _| {
                        assert!(level.invalidate_capabilities(host, pos));
                        assert_eq!(
                            cache.get(host).map(|h| h.size(host)),
                            Some(2),
                            "invalidation flips the cache at once"
                        );
                        Err::<(), ()>(())
                    });
                assert!(aborted.is_err());
                SLOTS.store(1, Ordering::Relaxed);
                assert_eq!(
                    slots(game, lp, &mut cache),
                    Some(1),
                    "a cache armed in an aborted transaction refreshes against settled state"
                );
                let after_abort = ask(game, lp, &mut cache);
                assert_eq!(after_abort, (true, start + 2));
                SLOTS.store(2, Ordering::Relaxed);
                let committed = (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, _| {
                        assert!(level.invalidate_capabilities(host, pos));
                        assert!(level.invalidate_capabilities(host, pos));
                        assert_eq!(
                            cache.get(host).map(|h| h.size(host)),
                            Some(2),
                            "the provider's new answer"
                        );
                        Ok::<(), ()>(())
                    });
                assert!(committed.is_ok());
                assert_eq!(
                    slots(game, lp, &mut cache),
                    Some(2),
                    "the committed refresh stays armed"
                );
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 3),
                    "asked once for both invalidations"
                );
                assert_eq!(ask(game, lp, &mut cache), (true, start + 3));
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_block_invalidated_before_its_chunk_unloads_is_asked_again_after_it_reloads() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_block_invalidated_before_its_chunk_unloads_is_asked_again_after_it_reloads",
        |game, level| {
            game.with_turn(|game, lp| {
                let pos = [8, 64, 8];
                let lodestone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:lodestone")
                    .unwrap();
                lp.common
                    .lv
                    .world
                    .set(pos[0], pos[1], pos[2], lodestone)
                    .unwrap();
                let mut cache = BlockCapabilityCache::new(&COUNTED, level, pos, None);
                let start = ASKED.load(Ordering::Relaxed);
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 1),
                    "a block-only answer"
                );
                assert!(level.invalidate_capabilities(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    pos
                ));
                // The chunk leaves before the cache is asked again, taking the invalidation with it.
                lp.common.lv.world.unload_chunk((0, 0));
                assert!(
                    !level.invalidate_capabilities(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        pos
                    ),
                    "an unloaded position refuses"
                );
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .world
                    .set(pos[0], pos[1], pos[2], lodestone)
                    .unwrap();
                assert!(
                    game.block_entity(lp, level, pos).is_none(),
                    "nothing but the block to compare"
                );
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 2),
                    "asked again, not a stale hit"
                );
                assert_eq!(ask(game, lp, &mut cache), (true, start + 2));
            });
        },
    );
}

/// A second cell of the level, which an outer transaction edits so its journal is open without touching `POS`.
const EDITED: [i32; 3] = [5, 64, 5];

fn edit_edited_cell(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    level: mod_api::LevelRef,
) {
    let host: &mut dyn ServerHost =
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
    let granite = host.block_state_id("minecraft:granite").unwrap();
    assert!(
        level
            .set_block(host, EDITED, granite, mod_api::BlockUpdateFlags::CLIENTS)
            .unwrap()
    );
}

#[test]
#[ignore = "daily"]
fn a_hook_under_suspension_still_meets_the_outer_edit_and_its_cache_expires_with_the_original_abort()
 {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_hook_under_suspension_still_meets_the_outer_edit_and_its_cache_expires_with_the_original_abort",
        |game, level| {
            game.with_turn(|game, lp| {
                let mut cache = cache(level);
                SLOTS.store(1, Ordering::Relaxed);
                let start = ASKED.load(Ordering::Relaxed);
                game.storage_scope(lp, |game, lp, _| {
                    edit_edited_cell(game, lp, level);
                    game.while_suspended(lp, |game, lp| {
                        assert!(game.common.transactions.is_empty(), "a fresh stack");
                        assert!(
                            game.common.transactions.overlaps(Dim::Overworld),
                            "the parked edit still counts"
                        );
                        assert!(
                            !game
                                .common
                                .transactions
                                .releases(lp.common.lv.instance_id())
                        );
                        assert!(
                            !level.block_tick(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                                EDITED
                            ),
                            "a second irrevocable call into the edited level is refused"
                        );
                        assert_eq!(ask(game, lp, &mut cache), (true, start + 1));
                    });
                    ((), false)
                });
                assert_eq!(
                    ask(game, lp, &mut cache),
                    (true, start + 2),
                    "a cache refreshed under the suspension expired when the original root aborted"
                );
            });
        },
    );
}

/// A store whose restore panics, to make an abandoned frame's abort fail.
struct PanicsOnRevert;
impl SnapshotJournal for PanicsOnRevert {
    type Snapshot = ();
    fn create_snapshot(&self) {}
    fn revert_to_snapshot(&self, (): ()) {
        panic!("revert");
    }
}

#[test]
#[ignore = "daily"]
fn a_panic_in_a_suspended_operation_returns_the_outer_stack() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::a_panic_in_a_suspended_operation_returns_the_outer_stack",
        |game, level| {
            game.with_turn(|game, lp| {
                game.storage_scope(lp, |game, lp, _| {
                    edit_edited_cell(game, lp, level);
                    let depth = game.common.transactions.len();
                    let caught = catch_unwind(AssertUnwindSafe(|| {
                        game.while_suspended(lp, |_, _| {
                            panic!("operation");
                        })
                    }));
                    assert!(caught.is_err());
                    assert_eq!(game.common.transactions.len(), depth);
                    assert!(game.common.transactions.suspended.is_empty());
                    assert!(game.common.transactions.overlaps(Dim::Overworld));
                    ((), false)
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn an_abandoned_frame_whose_abort_panics_still_returns_the_outer_stack() {
    with_cache_mod(
        "cut_layout::game::native_capability_cache_tests::an_abandoned_frame_whose_abort_panics_still_returns_the_outer_stack",
        |game, level| {
            game.with_turn(|game, lp| {
                game.storage_scope(lp, |game, lp, _| {
                    edit_edited_cell(game, lp, level);
                    let depth = game.common.transactions.len();
                    let caught = catch_unwind(AssertUnwindSafe(|| {
                        game.while_suspended(lp, |game, lp| {
                            let _ = game.open_storage_transaction(lp);
                            let journal = Arc::new(PanicsOnRevert);
                            let host: &mut dyn ServerHost =
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                            host.with_current_transaction_scope(&mut |host, tx| {
                                journal.update_snapshots(host, tx).unwrap();
                            })
                            .unwrap();
                        })
                    }));
                    assert!(caught.is_err(), "the cleanup panic is raised afterwards");
                    assert_eq!(game.common.transactions.len(), depth);
                    assert!(game.common.transactions.suspended.is_empty());
                    assert!(game.common.transactions.overlaps(Dim::Overworld));
                    ((), false)
                });
            });
        },
    );
}

use mod_api::SnapshotJournal;
use std::panic::{AssertUnwindSafe, catch_unwind};
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
