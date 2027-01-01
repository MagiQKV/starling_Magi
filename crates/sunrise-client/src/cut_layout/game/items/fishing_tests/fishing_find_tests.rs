//! A cast bobber is an entity of its level (#6100): selectors and `entities_in` find it, and
//! `fishing_hook` narrows it to a `FishingHookRef`, as vanilla's `FishingHook` is found.
use std::sync::Arc;
use sunrise_command::{Reader, selector};
use sunrise_core::{
    geometry::Vec3,
    random::{EntityRandom, LegacyRandom},
};
use sunrise_gameplay::game::{
    native_entity_refs::tests::{bind_local_player, collect_game_entities_in, with_game},
    server_side::{
        entity_io::admit_loaded_body, levels::LevelScopeTestExt as _,
        native_guest_turn_tests::with_guests,
    },
};
use sunrise_gameplay_common::game::{
    Dim,
    chat_common::ChatCommonGameExt1 as _,
    commands_common::Target,
    fishing_common::{Hook, bounds},
    in_own_process,
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
};

/// The caster's bobber at (5.5, 66, 0.5) over air, after one tick.
#[test]
#[ignore = "daily"]
fn a_cast_bobber_is_found_by_selectors_and_entities_in() {
    mod_platform::testing::with_mods(Default::default(), || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
                lp.common.pl.inventory[lp.common.pl.selected] =
                    Some(ItemStack::new("minecraft:fishing_rod", 1));
                bind_local_player(game, lp, 20, 7);
                game.set_allow_commands(true);
                game.build_registries();
                let id = game.take_entity_id();
                let spot = Vec3::new(5.5, 66.0, 0.5);
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    mod_api::__private::entity_types::FISHING_BOBBER,
                    [0, 0, 0, id as i32],
                    spot,
                    DEFAULT_MAX_AIR,
                );
                let cold = ColdBase::with_random(EntityRandom::own(LegacyRandom::new(1)));
                let key = admit_loaded_body(
                    game,
                    lp,
                    base,
                    cold,
                    bounds(spot),
                    FamilyBody::for_kind(base.kind),
                    &[],
                    true,
                    |bodies, key| {
                        bodies.hooks.insert(key, Hook::remote(spot));
                    },
                )
                .expect("the bobber is admitted");
                game.tick_hook_body(lp, key).unwrap();
                let at = lp.common.lv.store.base(key).unwrap().position();
                assert!(
                    game.level_candidates(lp, false).contains(&Target::Hook(id)),
                    "a selector's candidates"
                );
                assert!(
                    game.run_command(lp, "execute if entity @e[type=minecraft:fishing_bobber]")
                );
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let found = collect_game_entities_in(
                    game,
                    lp,
                    level,
                    [at.x - 1.0, at.y - 1.0, at.z - 1.0],
                    [at.x + 1.0, at.y + 1.0, at.z + 1.0],
                )
                .unwrap();
                let hooks: Vec<_> = found
                    .into_iter()
                    .filter_map(|entity| game.fishing_hook(lp, entity))
                    .collect();
                assert_eq!(hooks.len(), 1, "entities_in finds the bobber");
                assert_eq!(hooks[0].entity().id().get(), id);
            });
        });
    });
}

/// While a guest acts, their cast bobber belongs to their own level even when a selector
/// puts another level in place. A global query across both levels finds it only once.
#[test]
#[ignore = "daily"]
fn a_bobber_is_a_candidate_of_its_casters_level_only() {
    in_own_process(
        "cut_layout::game::server_side::fishing::fishing_find_tests::a_bobber_is_a_candidate_of_its_casters_level_only",
        || {
            mod_platform::testing::with_mods(Default::default(), || {
                with_guests(|game| {
                    game.with_turn(|game, lp| {
                        assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                        game.build_registries();
                        let hook = game
                            .as_player(lp, 12, |game, lp| {
                                let rod = ItemStack::new("minecraft:fishing_rod", 1);
                                lp.common.pl.inventory[lp.common.pl.selected] = Some(rod.clone());
                                assert!(game.use_fishing_rod(lp, &rod));
                                let key = lp
                                    .common
                                    .lv
                                    .bodies
                                    .hooks
                                    .iter()
                                    .map(|(key, _)| key)
                                    .next()
                                    .expect("the bobber stays out");
                                let id = lp.common.lv.store.base(key).unwrap().id.get();
                                game.tick_hook_body(lp, key).unwrap();
                                Target::Hook(id)
                            })
                            .expect("the guest casts in the Overworld");

                        game.as_player(lp, 12, |game, lp| {
                            let parse = |text| {
                                selector::parse(&mut Reader::new(text), &game.ui.registries, true)
                                    .unwrap()
                            };
                            let global = parse("@e[type=minecraft:fishing_bobber]");
                            let bounded = parse("@e[type=minecraft:fishing_bobber,distance=..8]");
                            // Query at the same coordinates while the turn still owns the hook.
                            let wrong_level = game
                                .run_in_dim(lp, Dim::Nether, |game, lp| game.select(lp, &bounded))
                                .expect("the Nether opens");
                            assert!(
                                wrong_level.is_empty(),
                                "the Nether is not the caster's level"
                            );
                            assert_eq!(
                                game.select(lp, &bounded),
                                [hook],
                                "bounded in the Overworld"
                            );
                            assert_eq!(game.select(lp, &global), [hook], "once across both levels");
                        })
                        .expect("the caster takes another guest turn");
                    });
                });
            });
        },
    );
}
