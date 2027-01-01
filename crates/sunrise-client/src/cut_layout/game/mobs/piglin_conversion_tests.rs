//! A piglin converting on the tick its held item's admiration runs out, ticked for real by the
//! game (#4824). `Piglin.customServerAiStep` runs `Brain.tick` first, where
//! `StopHoldingItemIfNoLongerAdmiring` puts away the item (`PiglinAi.stopHoldingOffHandItem`),
//! then `AbstractPiglin.customServerAiStep` converts: `Piglin.finishConversion` drops the whole
//! inventory and `Mob.convertTo` takes the piglin's place, all before `travel` moves it.
use super::native_entity_refs::tests::{prepare_entity_ticking_neighborhood, with_game};
use super::piglins::piglin_key;
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay::game::server_side::ServerAt;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{Species, finalize};

#[test]
#[ignore = "daily"]
fn a_piglin_converting_as_its_admiring_ends_drops_its_stash_and_is_replaced_before_travel() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.build_registries();
                game.load_server_loot();
                game.set_allow_commands(true);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(0, 0))
                    .unwrap();
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                for command in [
                    "tick freeze",
                    "forceload add -32 -32 31 31",
                    "fill -31 99 -31 31 99 31 stone",
                    "summon minecraft:piglin 0.5 100 0.5 {PersistenceRequired:1b}",
                ] {
                    assert!(game.run_command(lp, command), "{command}");
                }
                lp.common.pl.creative = false;
                let key = piglin_key(lp).unwrap();
                let id = lp.common.lv.store.base(key).unwrap().id;
                let m = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                // A golden sword it won't swap for a gold block, three nuggets put away, and a gold
                // block admired in the off hand whose `ADMIRING_ITEM` runs out this tick.
                m.extra.set_main_hand(Some("minecraft:golden_sword".into()));
                m.extra.inventory = vec![ItemStack::new("minecraft:gold_nugget", 3)];
                finalize::set_item_stack(
                    m,
                    finalize::OFFHAND,
                    ItemStack::new("minecraft:gold_block", 1),
                );
                m.extra.using_item = 1;
                // One tick from converting, and walking.
                m.extra.counter2 = 300;
                let mut base = *lp.common.lv.store.base(key).unwrap();
                base.flags
                    .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
                game.commit_base(lp, key, &base);
                game.entity(lp, id.get())
                    .unwrap()
                    .set_delta_movement(&mut ServerAt { g: game, lp }, [0.3, -0.08, 0.0])
                    .unwrap();
                let before = lp.common.lv.store.base(key).unwrap().position();
                lp.common.lv.bodies.items = Default::default();

                assert!(game.run_command(lp, "tick step 1"));
                game.tick_server(lp, false).unwrap();

                assert!(
                    !lp.common.lv.bodies.mobs.iter().any(|(key, _)| {
                        lp.common
                            .lv
                            .store
                            .base(key)
                            .is_some_and(|b| b.id == id && !b.is_removed())
                    }),
                    "the piglin converted"
                );
                let (zombified_key, zombified) = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .find(|(_, m)| m.species() == Species::ZombifiedPiglin)
                    .expect("a zombified piglin took its place");
                assert_eq!(
                    lp.common.lv.store.base(zombified_key).unwrap().position(),
                    before,
                    "the zombified piglin stands where the piglin converted, before travel"
                );
                assert_eq!(
                    finalize::item_stack(zombified, finalize::OFFHAND),
                    None,
                    "the zombified piglin doesn't carry the admired block"
                );
                assert_eq!(
                    zombified.extra.main_hand_id(),
                    Some("minecraft:golden_sword")
                );
                let dropped: Vec<(String, u32)> = lp
                    .common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(_, d)| (d.stack.item.to_string(), d.stack.count))
                    .collect();
                for expected in [("minecraft:gold_block", 1), ("minecraft:gold_nugget", 3)] {
                    assert!(
                        dropped
                            .iter()
                            .any(|(item, count)| item == expected.0 && *count == expected.1),
                        "{expected:?} dropped: {dropped:?}"
                    );
                }
            })
        })
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
