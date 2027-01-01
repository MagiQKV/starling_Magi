//! `LevelWriteHost::is_valid_bonemeal_target` and `perform_bonemeal`: direct growth, reentrancy, outcomes and transactions.
use mod_api::{
    BlockPart, BlockUpdateFlags, Flow, Hooks, IsBonemealSuccessEvent, IsValidBonemealTargetEvent,
    LevelHost, LevelRandomHost, LevelSide, LevelWriteHost, OnPlaceEvent, PerformBonemealEvent,
    RandomTickEvent, Registrar,
};
use std::sync::{Arc, Mutex};
use sunrise_core::position::BlockPos;
use sunrise_gameplay::game::ServerGame;
use sunrise_gameplay::game::journal_level_write::JournalLevelWrite;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::LevelDimension;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
use sunrise_world::registry::BlockStateId;

type Log<T> = Arc<Mutex<Vec<T>>>;

/// A random tick that asks and then bonemeals each target, recording `(is_valid_bonemeal_target, perform_bonemeal)`.
#[derive(Clone, Default)]
struct Gardener {
    targets: Vec<[i32; 3]>,
    answers: Log<([i32; 3], (bool, bool))>,
}

#[mod_api::sunrise_part]
impl BlockPart for Gardener {
    fn random_tick(&self, level: &mut dyn LevelWriteHost, _: &mut RandomTickEvent) -> Flow {
        for &at in &self.targets {
            let valid = level.is_valid_bonemeal_target(at);
            let performed = level.perform_bonemeal(at);
            self.answers.lock().unwrap().push((at, (valid, performed)));
        }
        Flow::Continue
    }
}

/// A plant of the mod's own on a block nothing in Sunrise bonemeals: it grows by putting dirt on top of itself.
#[derive(Clone, Default)]
struct ModPlant {
    asks: Log<BlockPos>,
    rolls: Log<BlockPos>,
    grown: Log<BlockPos>,
}

#[mod_api::sunrise_part]
impl BlockPart for ModPlant {
    fn is_valid_bonemeal_target(
        &self,
        _: LevelSide<'_>,
        event: &mut IsValidBonemealTargetEvent,
    ) -> Option<bool> {
        self.asks.lock().unwrap().push(event.pos);
        Some(true)
    }
    fn is_bonemeal_success(&self, _: &mut dyn LevelRandomHost, event: &mut IsBonemealSuccessEvent) {
        self.rolls.lock().unwrap().push(event.pos);
    }
    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, event: &mut PerformBonemealEvent) {
        let p = event.pos;
        self.grown.lock().unwrap().push(p);
        let dirt = level.block_state_id("minecraft:dirt").expect("dirt");
        let flags = BlockUpdateFlags::CLIENTS | BlockUpdateFlags::KNOWN_SHAPE;
        level.set_block([p.x, p.y + 1, p.z], dirt, flags);
    }
}

/// A plant whose growth bonemeals the positions listed for its own, recording each nested answer.
#[derive(Clone, Default)]
struct Chain {
    links: Arc<Vec<([i32; 3], Vec<[i32; 3]>)>>,
    grown: Log<[i32; 3]>,
    nested: Log<([i32; 3], [i32; 3], bool)>,
}

#[mod_api::sunrise_part]
impl BlockPart for Chain {
    fn is_valid_bonemeal_target(
        &self,
        _: LevelSide<'_>,
        _: &mut IsValidBonemealTargetEvent,
    ) -> Option<bool> {
        Some(true)
    }
    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, event: &mut PerformBonemealEvent) {
        let from = [event.pos.x, event.pos.y, event.pos.z];
        self.grown.lock().unwrap().push(from);
        for (_, targets) in self.links.iter().filter(|(at, _)| *at == from) {
            for &to in targets {
                let performed = level.perform_bonemeal(to);
                self.nested.lock().unwrap().push((from, to, performed));
            }
        }
    }
}

/// A block that claims bone meal but has nothing to grow it.
struct ValidityOnly;

#[mod_api::sunrise_part]
impl BlockPart for ValidityOnly {
    fn is_valid_bonemeal_target(
        &self,
        _: LevelSide<'_>,
        _: &mut IsValidBonemealTargetEvent,
    ) -> Option<bool> {
        Some(true)
    }
}

/// A grower that panics, so its mod's `perform_bonemeal` is quarantined.
struct Faulty;

#[mod_api::sunrise_part]
impl BlockPart for Faulty {
    fn is_valid_bonemeal_target(
        &self,
        _: LevelSide<'_>,
        _: &mut IsValidBonemealTargetEvent,
    ) -> Option<bool> {
        Some(true)
    }
    fn perform_bonemeal(&self, _: &mut dyn LevelWriteHost, _: &mut PerformBonemealEvent) {
        panic!("faulty grower");
    }
}

/// Bonemeals its eastern neighbour as it is placed, on the live level host of the commit.
#[derive(Clone, Default)]
struct Placer(Log<bool>);

#[mod_api::sunrise_part]
impl BlockPart for Placer {
    fn on_place(&self, level: &mut dyn LevelWriteHost, event: &mut OnPlaceEvent) {
        let p = event.pos;
        let performed = level.perform_bonemeal([p.x + 1, p.y, p.z]);
        self.0.lock().unwrap().push(performed);
    }
}

#[derive(Clone)]
struct Garden {
    gardener: Gardener,
    plant: ModPlant,
    placer: Placer,
}

#[mod_api::__subscriptions]
impl Hooks for Garden {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        r.block_part(stone, self.gardener.clone());
        let dead_bush = r.block_key("minecraft:dead_bush");
        r.block_part(dead_bush, self.plant.clone());
        let cobblestone = r.block_key("minecraft:cobblestone");
        r.block_part(cobblestone, self.placer.clone());
    }
}

struct Cycles {
    gardener: Gardener,
    chain: Chain,
}

#[mod_api::__subscriptions]
impl Hooks for Cycles {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        r.block_part(stone, self.gardener.clone());
        let dead_bush = r.block_key("minecraft:dead_bush");
        r.block_part(dead_bush, self.chain.clone());
        let dirt = r.block_key("minecraft:dirt");
        r.block_part(dirt, ValidityOnly);
    }
}

struct Broken;

#[mod_api::__subscriptions]
impl Hooks for Broken {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let wheat = r.block_key("minecraft:wheat");
        r.block_part(wheat, Faulty);
    }
}

fn state(game: &ServerGame<'_>, name: &str) -> BlockStateId {
    game.pack.assets.registry.default_state(name).unwrap()
}

fn age(game: &ServerGame<'_>, lp: &ServerTurn, [x, y, z]: [i32; 3]) -> u8 {
    game.pack
        .assets
        .registry
        .state(lp.common.lv.world.block(x, y, z))
        .and_then(|state| state.properties.get("age")?.parse().ok())
        .expect("a crop")
}

fn put(lp: &mut ServerTurn, [x, y, z]: [i32; 3], state: BlockStateId) {
    lp.common.lv.world.set(x, y, z, state).unwrap();
}

/// Runs `test` in a game with `entries` and an empty chunk at the origin.
fn in_garden(
    entries: Vec<mod_api::ModEntry>,
    test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn),
) {
    let mods: mod_api::Mods = entries.into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
                chunk.lit = true;
                lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                test(game, lp);
            });
        });
    });
}

/// The random tick of the stone at `at`; true when the level queued the growth effect.
fn random_tick(game: &mut ServerGame<'_>, lp: &mut ServerTurn, at: [i32; 3]) -> bool {
    let stone = state(game, "minecraft:stone");
    put(lp, at, stone);
    let mut handled = false;
    let mut growth_effect = false;
    game.as_player(lp, 12, |game, lp| {
        game.with_level(lp, |_, level, ticks| {
            level.native_random_tick(
                ticks,
                LevelDimension::Overworld,
                BlockPos::new(at[0], at[1], at[2]),
                stone,
                &mut handled,
            );
            growth_effect = level.events.iter().any(|event| {
                matches!(
                    event,
                    sunrise_world::level::LevelEvent::LevelEvent { id: 1505, .. }
                )
            });
        });
    })
    .unwrap();
    growth_effect
        || lp.common.lv.level_events.iter().any(|event| {
            matches!(
                event,
                sunrise_world::level::LevelEvent::LevelEvent { id: 1505, .. }
            )
        })
}

#[test]
#[ignore = "daily"]
fn a_random_tick_part_grows_the_plants_beside_it_without_the_roll_or_the_growth_effect() {
    let targets = [[4, 65, 4], [5, 64, 4], [3, 64, 4], [4, 64, 5]];
    let gardener = Gardener {
        targets: targets.to_vec(),
        ..Gardener::default()
    };
    let plant = ModPlant::default();
    let garden = Garden {
        gardener: gardener.clone(),
        plant: plant.clone(),
        placer: Placer::default(),
    };
    in_garden(
        vec![mod_api::ModEntry::new("level-bonemeal", Box::new(garden))],
        |game, lp| {
            put(lp, targets[0], state(game, "minecraft:wheat"));
            put(lp, targets[1], state(game, "minecraft:dead_bush"));
            put(lp, targets[2], state(game, "minecraft:dirt"));
            assert!(!random_tick(game, lp, [4, 64, 4]), "no level event 1505");
            assert_eq!(
                *gardener.answers.lock().unwrap(),
                vec![
                    (targets[0], (true, true)),
                    (targets[1], (true, true)),
                    (targets[2], (false, false)),
                    (targets[3], (false, false)),
                ]
            );
            assert!(age(game, lp, targets[0]) > 0, "the wheat grew from age 0");
            assert_eq!(
                lp.common.lv.world.block(5, 65, 4),
                state(game, "minecraft:dirt"),
                "the mod plant changed the world"
            );
            let at = BlockPos::new(5, 64, 4);
            assert_eq!(*plant.grown.lock().unwrap(), vec![at]);
            assert_eq!(*plant.asks.lock().unwrap(), vec![at], "validity once");
            assert!(plant.rolls.lock().unwrap().is_empty(), "no roll");
        },
    );
}

#[test]
#[ignore = "daily"]
fn perform_bonemeal_refuses_cycles_and_reports_whether_a_grower_ran() {
    let (own, left, right, outer, inner) =
        ([2, 64, 2], [4, 64, 2], [5, 64, 2], [2, 64, 6], [4, 64, 6]);
    let (dirt, wheat) = ([8, 64, 8], [10, 64, 8]);
    let gardener = Gardener {
        targets: vec![own, left, outer, dirt, wheat, wheat],
        ..Gardener::default()
    };
    let chain = Chain {
        links: Arc::new(vec![
            (own, vec![own]),
            (left, vec![right]),
            (right, vec![left]),
            (outer, vec![inner]),
        ]),
        ..Chain::default()
    };
    let cycles = Cycles {
        gardener: gardener.clone(),
        chain: chain.clone(),
    };
    in_garden(
        vec![
            mod_api::ModEntry::new("level-bonemeal", Box::new(cycles)),
            mod_api::ModEntry::new("level-bonemeal-broken", Box::new(Broken)),
        ],
        |game, lp| {
            for at in [own, left, right, outer, inner] {
                put(lp, at, state(game, "minecraft:dead_bush"));
            }
            put(lp, dirt, state(game, "minecraft:dirt"));
            put(lp, wheat, state(game, "minecraft:wheat"));
            random_tick(game, lp, [0, 64, 0]);
            assert_eq!(
                *chain.grown.lock().unwrap(),
                vec![own, left, right, outer, inner]
            );
            assert_eq!(
                *chain.nested.lock().unwrap(),
                vec![
                    (own, own, false),
                    (right, left, false),
                    (left, right, true),
                    (outer, inner, true),
                ]
            );
            assert_eq!(
                *gardener.answers.lock().unwrap(),
                vec![
                    (own, (true, true)),
                    (left, (true, true)),
                    (outer, (true, true)),
                    (dirt, (true, false)),
                    (wheat, (true, false)),
                    (wheat, (true, false)),
                ]
            );
            assert_eq!(age(game, lp, wheat), 0, "no template growth instead");
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_transaction_reads_its_own_writes_refuses_growth_and_grows_on_the_commit_replay() {
    let plant = ModPlant::default();
    let placer = Placer::default();
    let garden = Garden {
        gardener: Gardener::default(),
        plant: plant.clone(),
        placer: placer.clone(),
    };
    in_garden(
        vec![mod_api::ModEntry::new("level-bonemeal", Box::new(garden))],
        |game, lp| {
            let (crop, bush, placed) = ([2, 64, 2], [4, 64, 4], [7, 64, 7]);
            let neighbour = [8, 64, 7];
            let farmland = state(game, "minecraft:farmland");
            put(lp, [crop[0], 63, crop[2]], farmland);
            put(lp, [neighbour[0], 63, neighbour[2]], farmland);
            put(lp, neighbour, state(game, "minecraft:wheat"));
            let level = game.level(lp, "minecraft:overworld").unwrap();
            let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
            for commit in [false, true] {
                let draws = lp.common.lv.world.random.get().state();
                game.storage_scope(lp, |game, lp, _| {
                    let mut writer = JournalLevelWrite::new(lp, game, level).unwrap();
                    assert!(!writer.is_valid_bonemeal_target(crop), "air");
                    for (at, name) in [(crop, "minecraft:wheat"), (bush, "minecraft:dead_bush")] {
                        let block = writer.block_state_id(name).unwrap();
                        assert!(writer.set_block(at, block, flags), "{name}");
                        assert!(writer.is_valid_bonemeal_target(at), "{name} is visible");
                        assert!(!writer.perform_bonemeal(at), "{name}");
                    }
                    let block = writer.block_state_id("minecraft:cobblestone").unwrap();
                    assert!(writer.set_block(placed, block, flags));
                    assert_eq!(age(game, lp, crop), 0);
                    assert!(plant.grown.lock().unwrap().is_empty());
                    assert!(placer.0.lock().unwrap().is_empty(), "not yet placed");
                    assert_eq!(lp.common.lv.world.random.get().state(), draws);
                    ((), commit)
                });
                if !commit {
                    for [x, y, z] in [crop, bush, placed] {
                        assert_eq!(
                            lp.common.lv.world.block(x, y, z),
                            state(game, "minecraft:air")
                        );
                    }
                    assert!(placer.0.lock().unwrap().is_empty(), "rolled back");
                    assert_eq!(age(game, lp, neighbour), 0);
                }
            }
            assert_eq!(age(game, lp, crop), 0, "nothing replays the refused growth");
            assert!(plant.grown.lock().unwrap().is_empty());
            assert_eq!(*placer.0.lock().unwrap(), vec![true]);
            assert!(age(game, lp, neighbour) > 0, "the replayed hook grew it");
        },
    );
}
