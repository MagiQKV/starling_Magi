use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::InteractTarget;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::key::EntityKey;

/// Added after baseline: an item-unconstrained interaction still dispatches
/// on detach. This prevents suppressing the whole trigger to pass the lead test.
#[test]
#[ignore = "daily"]
fn holder_detach_still_dispatches_the_actual_interaction_criterion() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {game.options.dedicated = None;
    lp.common.pl.player.set_live(PlayerMotion::new(
        game.motion,
        Vec3::new(4.5, 100.0, 4.5),
    ));
    game.level.player_uuid = Some([413, 0, 0, 2]);
    game.level.health = 20.0;
    lp.common.pl.creative = false;
    // A world of its own under the temporary folder, never the cwd.
    game.server.session.install_fixture_root(std::env::temp_dir().join(format!(
        "sunrise-leash-context-control-world-{}",
        std::process::id()
    )));
    let _ = std::fs::remove_dir_all(game.server.session.fixture_root_path());
    let pack = game.server.session.fixture_root_path().join("datapacks/leash_context");
    let dir = pack.join("data/leash_context/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    let f = sunrise_core::version::DATA_PACK_FORMAT;
    std::fs::write(
        pack.join("pack.mcmeta"),
        serde_json::json!({"pack": {
            "description":"Postbaseline actual interaction context control", "pack_format":f.0,
            "min_format":[f.0,f.1],"max_format":[f.0,f.1]}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join("interaction.json"),
        serde_json::json!({"criteria": {
            "used":{"trigger":"minecraft:player_interacted_with_entity"}}})
        .to_string(),
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command(lp, "reload"));
    assert!(game.adv.tree.get("leash_context:interaction").is_some());
    lp.common.lv
        .block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command(lp, "forceload add 0 0"));
    assert!(game.run_command(lp, "fill 0 99 0 15 99 15 stone"));
    assert!(lp.common.lv.world.loaded(4, 6));
    assert!(game.run_command(
        lp, "summon frog 4.5 100 6.5 {UUID:[I;9,9,9,8],NoAI:1b,variant:\"minecraft:temperate\"}"
    ));
    let id = game.mob_by_uuid(lp, [9, 9, 9, 8]).unwrap();
    let key = entity_key(lp, id).unwrap();
    assert!(game.run_command(lp, "item replace entity @s hotbar.0 with lead 4"));
    game.replace_persist_raw(lp, id, None);
    let target = || {
        Some(InteractTarget {
            id: id as i32,
            location: [0.0; 3],
        })
    };
    let clock = game.level_data.game_time;
    assert!(game.interact_mob(lp, target()).unwrap());
    assert!(
        lp.common.pl
            .adv_progress
            .has("leash_context:interaction", "used")
    );
    assert!(lp.common.pl.adv_progress.has(
        "minecraft:husbandry/leash_all_frog_variants",
        "minecraft:temperate"
    ));
    assert_eq!(
        lp.common.lv.bodies.mobs.get(key).unwrap().extra.leash_player,
        Some([413, 0, 0, 2])
    );
    assert!(game.run_command(lp, "advancement revoke @s only leash_context:interaction used"));
    assert!(game.run_command(
        lp, "advancement revoke @s only minecraft:husbandry/leash_all_frog_variants minecraft:temperate"
    ));
    assert!(game.interact_mob(lp, target()).unwrap());
    assert!(
        lp.common.pl
            .adv_progress
            .has("leash_context:interaction", "used"),
        "without-item success still dispatches the actual trigger"
    );
    assert!(!lp.common.pl.adv_progress.has(
        "minecraft:husbandry/leash_all_frog_variants",
        "minecraft:temperate"
    ));
    assert!(lp.common.lv.bodies.mobs.get(key).unwrap().extra.leash.is_none());
    assert_eq!(game.held(&lp.common).unwrap().count, 3);
    assert_eq!(game.level.player_uuid, Some([413, 0, 0, 2]));
    assert_eq!(game.level_data.game_time, clock);
    let _ = std::fs::remove_dir_all(game.server.session.fixture_root_path());});
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
