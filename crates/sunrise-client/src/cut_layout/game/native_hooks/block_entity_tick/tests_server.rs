use super::tick_tests::*;
use mod_api::BlockEntityScope;
use mod_api::BlockUpdateFlags;
use std::sync::Arc;
use sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::TryIntoApi;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_level::containers::ModContainer;

#[test]
#[ignore = "daily"]
fn replacement_and_item_stack_journals_close_in_their_own_dimensions() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tests::replacement_and_item_stack_journals_close_in_their_own_dimensions";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_DIMENSION_JOURNALS", &["run"]) {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    with_ticker(|game, _| {
        game.with_turn(|game, lp| {
            game.server.session.install_fixture_root(scratch.path());
            let overworld = place_subject(game, lp, KIND);
            game.set_root_dim(lp, Dim::Nether).unwrap();
            let nether = place_subject(game, lp, KIND);
            let original = lp.common.lv.world.block(POS.0, POS.1, POS.2);
            let replacement = game
                .pack
                .assets
                .registry
                .default_state("minecraft:glass")
                .unwrap();
            let state = replacement.try_into_api().unwrap();
            // Keep distinct edited rows and stacks at exactly the same coordinates.
            for dim in [Dim::Nether, Dim::Overworld] {
                game.set_root_dim(lp, dim).unwrap();
                lp.common.lv.world.block_entities.set_mod_containers(
                    [(
                        original.0,
                        Arc::new(ModContainer {
                            slots: 2,
                            ..Default::default()
                        }),
                    )]
                    .into_iter()
                    .collect(),
                );
                let BlockEntity::Mod(row) =
                    lp.common.lv.world.block_entities.get_mut(&POS).unwrap()
                else {
                    panic!("expected a mod container");
                };
                let item = if dim == Dim::Nether {
                    "minecraft:gold_ingot"
                } else {
                    "minecraft:iron_ingot"
                };
                row.items = vec![
                    Some(ItemStack::new("minecraft:diamond", 1)),
                    Some(ItemStack::new(item, 1)),
                ];
                game.spawn_item(lp, ItemStack::new(item, 8), [1.0, 64.0, 1.0], [0.0; 3], 0);
            }
            let replace = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                           lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                           subject| {
                let key = lp.common.lv.bodies.items.iter().next().unwrap().0;
                let id = lp.common.lv.store.base(key).unwrap().id.get();
                let entity = game.entity(lp, id).unwrap();
                let item = game.item_entity(lp, entity).unwrap();
                let mut access = access(game, lp, subject);
                let mut tick = BlockEntityScope::new(&mut access);
                let (level, pos) = tick
                    .with_view(|mut view| {
                        assert_eq!(view.set_item_slot(0, None), Ok(true));
                        (view.level(), view.position())
                    })
                    .unwrap();
                let host = tick.host();
                let stack = item
                    .with_stack(host, |s| s.project())
                    .flatten()
                    .unwrap()
                    .shrink(1);
                assert_eq!(item.set_stack(host, stack), Ok(true));
                assert_eq!(
                    level.set_block(host, pos, state, BlockUpdateFlags::KNOWN_SHAPE),
                    Ok(true)
                );
            };
            game.storage_scope(lp, |game, lp, _| {
                replace(game, lp, overworld);
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.storage_scope(lp, |game, lp, _| {
                    replace(game, lp, nether);
                    ((), false)
                });
                let level = game.level(lp, "minecraft:the_nether").unwrap();
                assert_eq!(game.block_entity(lp, level, AT), Some(nether));
                assert_eq!(lp.common.lv.world.block(POS.0, POS.1, POS.2), original);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .next()
                        .unwrap()
                        .1
                        .stack
                        .count,
                    8
                );
                assert_eq!(lp.common.lv.bodies.items.len(), 1);
                game.storage_scope(lp, |game, lp, _| {
                    replace(game, lp, nether);
                    ((), true)
                });
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                ((), false)
            });
            let level = game.level(lp, "minecraft:overworld").unwrap();
            assert_eq!(game.block_entity(lp, level, AT), Some(overworld));
            assert_eq!(lp.common.lv.world.block(POS.0, POS.1, POS.2), original);
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .next()
                    .unwrap()
                    .1
                    .stack
                    .count,
                8
            );
            assert_eq!(lp.common.lv.bodies.items.len(), 1);
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert_eq!(lp.common.lv.world.block(POS.0, POS.1, POS.2), replacement);
            assert_eq!(
                game.block_entity(lp, game.level(lp, "minecraft:the_nether").unwrap(), AT),
                None
            );
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .next()
                    .unwrap()
                    .1
                    .stack
                    .count,
                7
            );
            assert_eq!(
                lp.common.lv.bodies.items.iter().nth(1).unwrap().1.stack,
                ItemStack::new("minecraft:gold_ingot", 1)
            );
            assert_eq!(lp.common.lv.bodies.items.len(), 2);
            game.set_root_dim(lp, Dim::Overworld).unwrap();
        });
    });
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_item_entity_refs::NativeItemEntityRefsGameExt1 as _;
