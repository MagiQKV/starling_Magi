//! The wither's nether star: `WitherBoss.dropCustomDeathLoot` spawns it and
//! then calls `ItemEntity.setExtendedLifetime` (`age = -6000`), so the age
//! discard (`age >= 6000`) takes it at tick 12000 instead of 6000.
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::mobs::Species;
use sunrise_sim::motion::PlayerMotion;

/// The star the wither leaves starts at `age = -6000`, so it is still there at
/// tick 11999 and discarded at 12000, while an ordinary drop beside it is
/// discarded at 6000.
#[test]
#[ignore = "daily"]
fn a_withers_nether_star_lives_12000_ticks() {
    if std::env::var_os("SUNRISE_TEST_RESOURCES").is_none() {
        return; // CI has no prepared resources.
    }
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.build_registries();
        // The fixture stops before world entry, which loads the death loot snapshot.
        game.load_server_loot();
        game.set_allow_commands(true);
        let at = [4.25, 200.0, 4.75];
        // A chunk only ticks its entities once the 5x5 columns around it are in.
        for x in -2..=2 {
            for z in -2..=2 {
                game.world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, 199, z, stone).unwrap();
            }
        }
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 200.0, 8.5)));
        sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(game, 1, 1);
        game.update_chunk_tickets();
        assert!(game.entity_ticking_area()(4, 4), "the drops tick");
        let wither = game
            .summon_with_nbt("minecraft:wither", at, "{}")
            .unwrap()
            .expect("the wither is in the world");
        // An ordinary drop beside it, to read the plain 6000-tick lifetime.
        game.summon_with_nbt(
            "minecraft:item",
            [6.25, 200.0, 4.75],
            r#"{Item:{id:"minecraft:stone",count:1}}"#,
        )
        .unwrap();
        let wither_at = game
            .entities
            .mobs
            .iter()
            .find(|m| m.species() == Species::Wither)
            .map(|m| m.core.position)
            .expect("the wither mob");
        // `Entity.kill` through `/kill`: the hit runs LivingEntity.die now.
        game.kill_target(wither);
        let star = |game: &sunrise_gameplay::game::ServerGame<'_>| {
            game.entities
                .dropped
                .iter()
                .find(|i| &*i.stack.item == "minecraft:nether_star")
                .map(|i| (i.age, i.core.position))
        };
        let (age, position) = star(game).expect("the wither drops its nether star");
        assert_eq!(age, -6000, "ItemEntity.setExtendedLifetime");
        assert_eq!(
            [position.x, position.y, position.z],
            [wither_at.x, wither_at.y + 0.5, wither_at.z],
            "spawnAtLocation at the death drop's position"
        );
        let ordinary = |game: &sunrise_gameplay::game::ServerGame<'_>| {
            game.entities
                .dropped
                .iter()
                .any(|i| &*i.stack.item == "minecraft:stone")
        };
        assert!(ordinary(game), "the ordinary drop is in the world");
        // Both drops joined after the last tick's entity pass: they tick from now.
        game.server.ticked_entities_through = game.server.next_entity;
        let tick = |game: &mut sunrise_gameplay::game::ServerGame<'_>, n: u32| {
            for _ in 0..n {
                game.tick_items();
            }
        };
        // At 5999 ticks both are still there; the ordinary one is discarded on its 6000th.
        tick(game, 5999);
        assert_eq!(star(game).map(|s| s.0), Some(-1));
        assert!(ordinary(game));
        tick(game, 1);
        assert!(!ordinary(game), "an ordinary drop is discarded at 6000");
        assert_eq!(star(game).map(|s| s.0), Some(0), "the star is still there");
        tick(game, 5999);
        assert!(star(game).is_some(), "the star survives to tick 11999");
        tick(game, 1);
        assert!(star(game).is_none(), "the star is discarded at tick 12000");
    });
}

/// `ItemEntity.addAdditionalSaveData` saves `Age` as a short, so the star's
/// negative age is still there after a save and load.
#[test]
fn a_stars_negative_age_survives_item_nbt() {
    let mut star = ItemEntity::new(
        7,
        ItemStack::new("minecraft:nether_star", 1),
        Vec3::new(4.5, 200.0, 4.5),
        Vec3::ZERO,
        0.0,
    );
    star.age = -6000;
    let tag =
        sunrise_sim::entity_nbt::item_entity_to_nbt(&star, [1, 2, 3, 4], None, &Default::default());
    assert_eq!(tag.get("Age"), Some(&Tag::Short(-6000)));
    let loaded = sunrise_sim::entity_nbt::item_entity_from_nbt(&tag, 7, 0.0).unwrap();
    assert_eq!(loaded.age, -6000);
    assert_eq!(&*loaded.stack.item, "minecraft:nether_star");
}

/// Stack-only loot edits must not inherit a custom item entity's initial age.
#[test]
#[ignore = "daily"]
fn loot_stack_edits_leave_custom_drop_age_attached() {
    use std::sync::Mutex;
    use sunrise_gameplay_common::game::api_values::TryIntoApi;

    #[derive(Clone, Copy)]
    enum Edit {
        Replace,
        Remove,
        Reorder,
    }
    struct Probe {
        edit: Edit,
        captured: Arc<Mutex<Vec<(mod_api::ItemStack, i32)>>>,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Probe {
        fn loot_drops(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::LootDropsEvent<'_, '_>,
        ) {
            let star = ItemStack::new("minecraft:nether_star", 1)
                .try_into_api()
                .unwrap();
            assert!(
                !event.drops.iter().any(|stack| stack.item() == star.item()),
                "custom death loot is not a table modifier input"
            );
            let stone = ItemStack::new("minecraft:stone", 1).try_into_api().unwrap();
            let dirt = ItemStack::new("minecraft:dirt", 1).try_into_api().unwrap();
            match self.edit {
                Edit::Replace => {
                    event.drops.clear();
                    event.drops.push(stone).unwrap();
                }
                Edit::Remove => event.drops.clear(),
                Edit::Reorder => {
                    event.drops.push(stone).unwrap();
                    event.drops.push(dirt).unwrap();
                    let len = event.drops.len();
                    for i in 0..len / 2 {
                        assert!(event.drops.swap(i, len - 1 - i));
                    }
                }
            }
        }
        fn living_drops(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::LivingDropsEvent<'_>,
        ) -> mod_api::Flow {
            *self.captured.lock().unwrap() = event
                .drops
                .iter()
                .map(|drop| (drop.stack.clone(), drop.age))
                .collect();
            mod_api::Flow::Continue
        }
    }

    for (edit, table_items) in [
        (Edit::Replace, vec!["minecraft:stone"]),
        (Edit::Remove, vec![]),
        (Edit::Reorder, vec!["minecraft:dirt", "minecraft:stone"]),
    ] {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.build_registries();
            // The fixture stops before world entry, which loads the death loot snapshot.
            game.load_server_loot();
            let captured = Arc::new(Mutex::new(Vec::new()));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "custom-drop-age",
                Box::new(Probe {
                    edit,
                    captured: captured.clone(),
                }),
            )]
            .into();
            let wither = game
                .summon_with_nbt("minecraft:wither", [4.5, 200.0, 4.5], "{}")
                .unwrap()
                .expect("the wither is in the world");
            mod_platform::testing::with_mods(mods, || game.kill_target(wither));
            let mut expected: Vec<_> = table_items.into_iter().map(|item| (item, 0)).collect();
            expected.push(("minecraft:nether_star", -6000));
            let api_expected: Vec<_> = expected
                .iter()
                .map(|(item, age)| (ItemStack::new(item, 1).try_into_api().unwrap(), *age))
                .collect();
            assert_eq!(
                *captured.lock().unwrap(),
                api_expected,
                "LivingDrops sees complete records after table edits"
            );
            let spawned: Vec<_> = game
                .entities
                .dropped
                .iter()
                .map(|drop| (&*drop.stack.item, drop.age))
                .collect();
            assert_eq!(
                spawned, expected,
                "spawned records preserve their captured ages"
            );
        });
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
