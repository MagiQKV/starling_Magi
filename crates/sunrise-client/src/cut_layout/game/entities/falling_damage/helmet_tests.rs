use mod_api::EntityId;
use sunrise_core::{geometry::Vec3, position::BlockPos, random::RandomSource};
use sunrise_items::items::ItemStack;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};
use sunrise_sim::{falling_block::bounds, motion::PlayerMotion};
use {
    crate::game::load_resources, crate::settings::Settings,
    sunrise_gameplay_common::game::FallingBlock, sunrise_gameplay_common::game::Options,
    sunrise_gameplay_common::game::Progress,
};

#[test]
#[ignore = "daily"]
fn falling_impacts_wear_the_helmet_before_normal_armor_and_reduction() {
    run_falling_impacts_wear_the_helmet_before_normal_armor_and_reduction();
}

pub(crate) fn run_falling_impacts_wear_the_helmet_before_normal_armor_and_reduction() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    let scratch = std::env::temp_dir().join(format!("sunrise-helmet-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    game.with_turn(|game, lp| {
        game.server.session.install_fixture_root(scratch.clone());
        lp.common.pl.creative = false;
        // Equipment breaks are server notifications, with no local visual RNG.
        game.server.players.forged_actor().conn = Some(1);
        let position = Vec3::new(4.5, 100.0, 4.5);
        let entity = 71;
        let state = game
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:anvil")
            .unwrap();
        let base = EntityBase::new(
            EntityId::new(entity).unwrap(),
            mod_api::__private::entity_types::FALLING_BLOCK,
            [0, 0, 0, entity as i32],
            position,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_falling(
            lp,
            base,
            ColdBase::new(),
            FallingBlock {
                size_answer: None,
                state,
                blocks_building: true,
                start_pos: BlockPos::new(4, 100, 4),
                previous: position,
                ground: Default::default(),
                fire_ticks: 0,
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: false,
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                damage: Default::default(),
                sync_delta: Default::default(),
                saved: None,
            },
        );
        let cases: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/helmet_damage.json"
        )))
        .unwrap();
        for (case_index, case) in cases.as_array().unwrap().iter().enumerate() {
            // The `mob_attack` cases are ordinary sources (outside
            // `damages_helmet`): the piece that breaks on the hit must not reduce
            // that same hit, while one that survives still does (#11696).
            for path in 0..2 {
                let index = case_index * 2 + path;
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, position));
                lp.common.pl.armor = [None, None, None, None];
                if let Some(item) = case["head"].as_str() {
                    let mut stack = ItemStack::new(&format!("minecraft:{item}"), 1);
                    stack.damage = case["head_damage"].as_u64().unwrap() as u32;
                    if case["unbreaking"].as_u64().unwrap() > 0 {
                        stack.enchant(
                            "minecraft:unbreaking",
                            case["unbreaking"].as_u64().unwrap() as u32,
                        );
                    }
                    if case["unbreakable"].as_bool().unwrap_or(false) {
                        stack.data_mut().set_other(
                            "minecraft:unbreakable",
                            Some(sunrise_core::nbt::Tag::Compound(Default::default())),
                        );
                    }
                    lp.common.pl.armor[0] = Some(stack);
                }
                if let Some(damage) = case["boots_damage"].as_u64() {
                    let mut stack = ItemStack::new("minecraft:iron_boots", 1);
                    stack.damage = damage as u32;
                    if case["unbreaking"].as_u64().unwrap() > 0 {
                        stack.enchant(
                            "minecraft:unbreaking",
                            case["unbreaking"].as_u64().unwrap() as u32,
                        );
                    }
                    lp.common.pl.armor[3] = Some(stack);
                }
                game.apply_equipment(lp);
                game.apply_effect_status(lp);
                lp.common
                    .lv
                    .world
                    .random
                    .get_mut()
                    .set_seed(case["seed"].as_i64().unwrap());
                let source = format!("minecraft:{}", case["source"].as_str().unwrap());
                if path == 0 {
                    game.falling_hurt_player(lp, entity, position, bounds(position), 8.0, &source);
                } else {
                    // This is the authoritative player path used by /damage. A
                    // position avoids unrelated random-direction knockback draws.
                    game.hurt_player_from(
                        lp,
                        8.0,
                        Some([5.5, 100.0, 4.5]),
                        &source,
                        sunrise_gameplay_common::game::creatures::KnownCause::None,
                        false,
                    );
                }
                // Flush the same equipment events as the server-player tick. This
                // also makes the baseline regression observe completed legacy wear.
                let events = std::mem::take(&mut lp.common.pl.player.as_mut().unwrap().events);
                game.wear_armor(lp, &events);
                let head = lp.common.pl.armor[0]
                    .as_ref()
                    .map_or(-1, |s| i64::from(s.damage));
                let boots = lp.common.pl.armor[3]
                    .as_ref()
                    .map_or(-1, |s| i64::from(s.damage));
                let health = lp.common.pl.player.as_ref().unwrap().health.health();
                let next = lp.common.lv.world.random.get().clone().next_long();
                println!(
                    "HELMET {index} {head} {boots} {:08x} {next}",
                    health.to_bits()
                );
                if let Some(expected) = case["expected_head"].as_i64() {
                    assert_eq!(head, expected, "case={index}");
                }
                if let Some(expected) = case["expected_health"].as_f64() {
                    assert_eq!(health, expected as f32, "case={index}");
                }
                let events = std::mem::take(&mut lp.common.pl.player.as_mut().unwrap().events);
                game.wear_armor(lp, &events);
                assert_eq!(
                    lp.common.pl.armor[0]
                        .as_ref()
                        .map_or(-1, |s| i64::from(s.damage)),
                    head,
                    "equipment must not wear twice when events drain"
                );
                assert_eq!(lp.common.lv.world.random.get().clone().next_long(), next);
            }
        }
        // LivingEntity.hurtServer wears the helmet even when the cooldown then
        // rejects an equal hit: the second hit has no ordinary armor wear.
        for (initial, expected) in [(0, Some(5)), (160, None)] {
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, position));
            let mut helmet = ItemStack::new("minecraft:iron_helmet", 1);
            helmet.damage = initial;
            lp.common.pl.armor = [Some(helmet), None, None, None];
            game.apply_equipment(lp);
            game.apply_effect_status(lp);
            game.falling_hurt_player(
                lp,
                entity,
                position,
                bounds(position),
                8.0,
                "minecraft:falling_anvil",
            );
            game.falling_hurt_player(
                lp,
                entity,
                position,
                bounds(position),
                8.0,
                "minecraft:falling_anvil",
            );
            assert_eq!(lp.common.pl.armor[0].as_ref().map(|s| s.damage), expected);
            assert_eq!(
                lp.common.pl.player.as_ref().unwrap().health.health(),
                20.0_f32 - 5.9040003_f32
            );
            if expected.is_none() {
                // The hit that breaks the helmet still gets its 0.75 reduction;
                // only the next hit compares an unprotected 8 against lastHurt=6.
                game.falling_hurt_player(
                    lp,
                    entity,
                    position,
                    bounds(position),
                    8.0,
                    "minecraft:falling_anvil",
                );
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.health(),
                    12.096_f32
                );
            }
        }
        // Refreshing equipment protection during a hit must preserve absorption
        // that the damage pipeline has not consumed yet.
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, position));
        lp.common.pl.armor = [
            Some(ItemStack::new("minecraft:iron_helmet", 1)),
            None,
            None,
            None,
        ];
        game.apply_equipment(lp);
        let player = lp.common.pl.player.as_mut().unwrap();
        player
            .set_modifier_unclamped(
                "minecraft:max_absorption",
                "sunrise:helmet_test",
                4.0,
                "add_value",
                true,
            )
            .unwrap();
        player.set_health(4.0, true).unwrap();
        game.falling_hurt_player(
            lp,
            entity,
            position,
            bounds(position),
            8.0,
            "minecraft:falling_anvil",
        );
        assert_eq!(
            lp.common.pl.player.as_ref().unwrap().health.health(),
            18.096_f32
        );
        assert_eq!(
            lp.common.pl.player.as_ref().unwrap().health.absorption(),
            0.0
        );
        std::fs::remove_dir_all(scratch).unwrap();
    });
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
