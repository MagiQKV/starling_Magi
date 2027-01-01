//! `LevelWriteHost::visit_entities_in`, `entity_teleport_to` and `entity_teleport_to_level` from a real block hook: a random-tick Part finds
//! the entities around it and moves them, and the server runs the moves once the hook has returned.
use core::ops::ControlFlow;
use mod_api::{
    BlockPart, EntityId, EntityRef, Flow, Hooks, LevelReadError, LevelWriteHost, RandomTickEvent,
    Registrar,
};
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::LevelDimension;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

/// What the Part saw and was answered: the visit's result, the handles it found, and each move's answer.
#[derive(Default)]
struct Seen {
    visit: Option<Result<ControlFlow<()>, LevelReadError>>,
    found: Vec<EntityRef>,
    moved: Vec<bool>,
}

/// A stone Part whose random tick finds the entities within one block of it and moves them: the first to a spot in the
/// level, the others to the same level by name.
#[derive(Clone, Default)]
struct Mover(Arc<Mutex<Seen>>);

#[mod_api::sunrise_part]
impl BlockPart for Mover {
    fn random_tick(&self, level: &mut dyn LevelWriteHost, event: &mut RandomTickEvent) -> Flow {
        let p = event.pos;
        let (x, y, z) = (f64::from(p.x), f64::from(p.y), f64::from(p.z));
        let mut found = Vec::new();
        let visit = level.visit_entities_in(
            [x - 1.0, y, z - 1.0],
            [x + 2.0, y + 3.0, z + 2.0],
            &mut |entity| {
                found.push(entity);
                ControlFlow::Continue(())
            },
        );
        found.sort_by_key(|entity| entity.id().get());
        let mut seen = self.0.lock().unwrap();
        for (i, entity) in found.iter().enumerate() {
            seen.moved.push(if i == 0 {
                level.entity_teleport_to(*entity, [12.5, 64.0, 12.5], None)
            } else {
                level.entity_teleport_to_level(
                    *entity,
                    "minecraft:overworld",
                    [8.5, 64.0, 8.5],
                    None,
                )
            });
        }
        seen.visit = Some(visit);
        seen.found = found;
        Flow::Continue
    }
}

struct MoverMod(Mover);

#[mod_api::__subscriptions]
impl Hooks for MoverMod {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        r.block_part(stone, self.0.clone());
    }
}

type Game<'g> = sunrise_gameplay::game::ServerGame<'g>;
type Turn = sunrise_gameplay::game::server_side::ServerTurn;

/// One random tick of the stone inside a transaction nested in another that `outer_commits`; `still` says whether the pigs are where they began.
fn tick_nested(
    game: &mut Game<'_>,
    lp: &mut Turn,
    stone: sunrise_world::registry::BlockStateId,
    outer_commits: bool,
    still: &dyn Fn(&Turn) -> bool,
) {
    game.as_player(lp, 12, |game, lp| {
        let outer: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
            let inner: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut handled = false;
                game.with_level(lp, |_, level, ticks| {
                    level.native_random_tick(
                        ticks,
                        LevelDimension::Overworld,
                        sunrise_core::position::BlockPos::new(4, 64, 4),
                        stone,
                        &mut handled,
                    );
                });
                Ok(())
            });
            assert_eq!(inner, Ok(()));
            assert!(still(lp), "nothing moves at the inner commit");
            if outer_commits { Ok(()) } else { Err(()) }
        });
        assert_eq!(outer.is_ok(), outer_commits);
    })
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn a_random_tick_part_finds_and_moves_the_entities_beside_it() {
    let mover = Mover::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "level-move-entities",
        Box::new(MoverMod(mover.clone())),
    )]
    .into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(4, 64, 4, stone).unwrap();
                // Two pigs beside the stone and one well out of its reach.
                for (id, at) in [
                    (42, [4.5, 64.0, 4.5]),
                    (43, [5.5, 64.0, 5.5]),
                    (44, [14.5, 64.0, 14.5]),
                ] {
                    let mob = Mob::new(
                        game.res.mob_types().get("minecraft:pig").unwrap().clone(),
                        0.0,
                    );
                    let base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::new(at[0], at[1], at[2]),
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mob);
                }
                let position = |lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32| {
                    let store = &lp.common.lv.store;
                    let key = store
                        .by_id(EntityId::new(id).unwrap())
                        .and_then(|occupant| occupant.entity_key())
                        .expect("the pig is in the store");
                    store.base(key).unwrap().position().components()
                };
                let mut handled = false;
                // A hook inside an aborted transaction moves nothing.
                game.as_player(lp, 12, |game, lp| {
                    let aborted: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                        let mut handled = false;
                        game.with_level(lp, |_, level, ticks| {
                            level.native_random_tick(
                                ticks,
                                LevelDimension::Overworld,
                                sunrise_core::position::BlockPos::new(4, 64, 4),
                                stone,
                                &mut handled,
                            );
                        });
                        Err(())
                    });
                    assert_eq!(aborted, Err(()));
                })
                .unwrap();
                assert_eq!(
                    std::mem::take(&mut *mover.0.lock().unwrap()).moved,
                    vec![true, true]
                );
                assert_eq!(position(lp, 42), [4.5, 64.0, 4.5]);
                assert_eq!(position(lp, 43), [5.5, 64.0, 5.5]);
                // A transaction nested in one that aborts moves nothing; in one that commits, the moves run at the outermost commit.
                let still = |lp: &Turn| {
                    position(lp, 42) == [4.5, 64.0, 4.5] && position(lp, 43) == [5.5, 64.0, 5.5]
                };
                tick_nested(game, lp, stone, false, &still);
                assert!(still(lp));
                tick_nested(game, lp, stone, true, &still);
                assert_eq!(position(lp, 42), [12.5, 64.0, 12.5]);
                assert_eq!(position(lp, 43), [8.5, 64.0, 8.5]);
                assert_eq!(
                    std::mem::take(&mut *mover.0.lock().unwrap()).moved,
                    vec![true, true, true, true]
                );
                for (id, at) in [(42, [4.5, 64.0, 4.5]), (43, [5.5, 64.0, 5.5])] {
                    let pig = game.entity(lp, id).unwrap();
                    assert!(game.entity_teleport_to(lp, pig, at, None));
                }
                game.as_player(lp, 12, |game, lp| {
                    game.with_level(lp, |_, level, ticks| {
                        level.native_random_tick(
                            ticks,
                            LevelDimension::Overworld,
                            sunrise_core::position::BlockPos::new(4, 64, 4),
                            stone,
                            &mut handled,
                        );
                    });
                })
                .unwrap();

                let seen = mover.0.lock().unwrap();
                assert_eq!(seen.visit, Some(Ok(ControlFlow::Continue(()))));
                let ids: Vec<u32> = seen.found.iter().map(|entity| entity.id().get()).collect();
                assert_eq!(ids, vec![42, 43], "the pig out of reach is not found");
                assert_eq!(seen.moved, vec![true, true]);
                // The moves ran when the hook returned: the first pig is where the hook put it by position, the second by level name.
                assert_eq!(position(lp, 42), [12.5, 64.0, 12.5]);
                assert_eq!(position(lp, 43), [8.5, 64.0, 8.5]);
                assert_eq!(
                    position(lp, 44),
                    [14.5, 64.0, 14.5],
                    "the pig out of reach stays"
                );
            });
        });
    });
}
