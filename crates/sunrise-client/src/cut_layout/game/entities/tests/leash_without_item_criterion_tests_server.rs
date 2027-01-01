use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::InteractTarget;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::key::EntityKey;

#[test]
#[ignore = "daily"]
fn actual_holder_detach_does_not_reaward_the_held_lead_criterion() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {game.options.dedicated = None;
    lp.common.pl.player.set_live(PlayerMotion::new(
        game.motion,
        Vec3::new(4.5, 100.0, 4.5),
    ));
    sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
        game,
        lp, 1,
        (413u128 << 96) | 1,
    );
    game.level.health = 20.0;
    lp.common.pl.creative = false;
    // A world of its own under the temporary folder, never the cwd.
    game.server.session.install_fixture_root(std::env::temp_dir().join(format!(
        "sunrise-leash-criterion-world-{}",
        std::process::id()
    )));
    let _ = std::fs::remove_dir_all(game.server.session.fixture_root_path());
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command(lp, "reload"));
    const ADV: &str = "minecraft:husbandry/leash_all_frog_variants";
    const CRITERION: &str = "minecraft:temperate";
    let advancement = game
        .adv
        .tree
        .get(ADV)
        .expect("actual built-in advancement loaded");
    assert!(advancement.criteria.iter().any(|c| c.name == CRITERION));
    lp.common.lv
        .block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command(lp, "forceload add 0 0"));
    assert!(game.run_command(lp, "fill 0 99 0 15 99 15 stone"));
    assert!(lp.common.lv.world.loaded(4, 6));
    assert_eq!(
        &*game.res.facts().get(lp.common.lv.world.block(4, 99, 6)).name,
        "minecraft:stone"
    );
    assert!(game.run_command(lp, "execute if entity @s[type=player,nbt={UUID:[I;413,0,0,1],Health:20f,playerGameType:0,Pos:[4.5d,100d,4.5d]}]"));
    assert!(game.run_command(
        lp, "summon frog 4.5 100 6.5 {UUID:[I;9,9,9,9],NoAI:1b,variant:\"minecraft:temperate\"}"
    ));
    assert!(game.run_command(lp, "execute if entity @e[type=frog,nbt={UUID:[I;9,9,9,9],Health:10f,NoAI:1b,variant:\"minecraft:temperate\",Pos:[4.5d,100d,6.5d]}]"));
    let id = game.mob_by_uuid(lp, [9, 9, 9, 9]).unwrap();
    let key = entity_key(lp, id).unwrap();
    assert!(game.run_command(lp, "item replace entity @s hotbar.0 with lead 4"));
    assert!(!lp.common.pl.adv_progress.has(ADV, CRITERION));
    // Actual modeled frog and player are authoritative; no replayed source tag.
    game.replace_persist_raw(lp, id, None);
    let clock = game.level_data.game_time;
    let target = || {
        Some(InteractTarget {
            id: id as i32,
            location: [0.0; 3],
        })
    };
    assert!(game.interact_mob(lp, target()).unwrap());
    assert_eq!(
        lp.common.lv.bodies.mobs.get(key).unwrap().extra.leash,
        Some(sunrise_sim::mobs::leash::Holder::Player)
    );
    assert_eq!(
        lp.common.lv.bodies.mobs.get(key).unwrap().extra.leash_player,
        Some([413, 0, 0, 1])
    );
    assert_eq!(game.held(&lp.common).unwrap().count, 3);
    assert!(
        lp.common.pl.adv_progress.has(ADV, CRITERION),
        "positive attach reaches the actual player criterion"
    );
    assert!(game.run_command(lp, &format!("advancement revoke @s only {ADV} {CRITERION}")));
    assert!(!lp.common.pl.adv_progress.has(ADV, CRITERION));
    assert!(game.interact_mob(lp, target()).unwrap());
    assert!(lp.common.lv.bodies.mobs.get(key).unwrap().extra.leash.is_none());
    assert_eq!(game.held(&lp.common).unwrap().item.as_ref(), "minecraft:lead");
    assert_eq!(game.held(&lp.common).unwrap().count, 3);
    assert_eq!(game.level.player_uuid, Some([413, 0, 0, 1]));
    assert_eq!(game.level_data.game_time, clock);
    assert!(game.common.persist_raw(&lp.common, id).is_none());
    assert!(
        !lp.common.pl.adv_progress.has(ADV, CRITERION),
        "holder detach is a without-item success, not a second held-lead use"
    );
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
