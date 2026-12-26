//! Honeycomb (the player's and the dispenser's, both through `honeycomb_waxed`) and the axe's
//! generated scrape and wax-off transforms (`DataMapHooks.onDataMapsUpdated`), with and without
//! the world's NeoForge block maps.
use std::sync::Arc;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_sim::block_transform::{Around, Transformers};
use sunrise_world::chunk::BlockState;
use sunrise_world::level::{BlockMapValue, BlockMaps};
use sunrise_world::registry::BlockStateId;

#[test]
#[ignore = "daily"]
fn honeycomb_and_the_axe_read_the_block_maps_before_vanillas_tables() {
    with_game(|game| {
        let registry = game.pack.assets.registry;
        let state = |name: &str, props: &[(&str, &str)]| -> BlockStateId {
            let mut state = registry
                .state(registry.default_state(name).unwrap())
                .unwrap()
                .clone();
            for (key, value) in props {
                state
                    .properties
                    .insert((*key).to_owned(), (*value).to_owned());
            }
            registry.resolve(&state).unwrap()
        };
        let stair = [("facing", "east"), ("half", "top")];
        let copper_stairs = state("minecraft:cut_copper_stairs", &stair);
        let waxed_copper_stairs = state("minecraft:waxed_cut_copper_stairs", &stair);
        let stairs = state("minecraft:stone_brick_stairs", &stair);
        let mossy = state("minecraft:mossy_stone_brick_stairs", &stair);
        let slab = [("type", "top")];
        let oxidized = state("minecraft:oxidized_cut_copper_slab", &slab);

        // No maps: vanilla's `WAXABLES`, read from the axe's wax-off transforms (the dispenser's
        // fallback since it stopped building `waxed_` names), properties kept.
        assert_eq!(
            game.honeycomb_waxed(copper_stairs),
            Some(waxed_copper_stairs)
        );
        assert_eq!(
            game.honeycomb_waxed(state("minecraft:lightning_rod", &[])),
            Some(state("minecraft:waxed_lightning_rod", &[]))
        );
        assert_eq!(game.honeycomb_waxed(waxed_copper_stairs), None);
        assert_eq!(game.honeycomb_waxed(stairs), None);

        let table = &game.res.behaviours().table;
        let rank = |name: &str| {
            table
                .block_by_name(name)
                .map_or(u32::MAX, |id| u32::from(id.0))
        };
        let block_maps = Arc::new(BlockMaps::from_values(
            [
                (
                    "minecraft:exposed_cut_copper_slab",
                    BlockMapValue::Oxidizable {
                        next_oxidation_stage: "minecraft:oxidized_cut_copper_slab".into(),
                        generate_block_transform: true,
                    },
                ),
                (
                    "minecraft:stone_brick_stairs",
                    BlockMapValue::Waxable {
                        waxed: "minecraft:mossy_stone_brick_stairs".into(),
                        generate_block_transform: true,
                    },
                ),
            ],
            rank,
        ));
        game.res
            .behaviours()
            .set_block_maps(Some(block_maps.clone()));
        assert_eq!(game.honeycomb_waxed(stairs), Some(mossy));
        // A block the maps leave out keeps vanilla's twin.
        assert_eq!(
            game.honeycomb_waxed(copper_stairs),
            Some(waxed_copper_stairs)
        );

        let (ox, wax) = block_maps.generated_axe_transforms();
        let bindings = sunrise_sim::block_transform::provider_bindings(registry, None).unwrap();
        let extra =
            sunrise_sim::block_transform::assemble_extra_transformers([], ox, wax, [], &bindings);
        let transformers = Transformers::default().with_extra(extra, None);
        struct One(BlockState);
        impl Around for One {
            fn state(&self, _: [i32; 3]) -> BlockState {
                self.0.clone()
            }
        }
        let items = game.res.items();
        let (_, t, result) = transformers
            .apply(
                items,
                registry,
                "minecraft:axe",
                "up",
                &One(registry.state(mossy).unwrap().clone()),
            )
            .expect("generated wax-off rule applies");
        assert_eq!(result.name, "minecraft:stone_brick_stairs");
        assert_eq!(t.particle, "wax_off");
        assert_eq!(t.damage, 1);

        let (_, t, result) = transformers
            .apply(
                items,
                registry,
                "minecraft:axe",
                "up",
                &One(registry.state(oxidized).unwrap().clone()),
            )
            .expect("generated scrape rule applies");
        assert_eq!(result.name, "minecraft:exposed_cut_copper_slab");
        assert_eq!(t.particle, "scrape");
        assert_eq!(t.damage, 1);

        assert!(
            transformers
                .apply(
                    items,
                    registry,
                    "minecraft:hoe",
                    "up",
                    &One(registry.state(mossy).unwrap().clone()),
                )
                .is_none()
        );

        // A reload with no maps installs none: vanilla's answers again.
        game.res.behaviours().set_block_maps(None);
        assert_eq!(game.honeycomb_waxed(stairs), None);
    });
}
