//! A summoned drowned (`summon minecraft:drowned x y z`, no NBT, so
//! `Drowned.finalizeSpawn` runs) holds a nautilus shell in its offhand with a
//! 0.03 chance, as a guaranteed drop (`setGuaranteedDrop(OFFHAND)`). Over 400
//! drowned, the live offhand, the saved offhand and the saved chance agree,
//! and the count is in the original probe's wide range (1..30), not an exact
//! random result.
use mod_api::EntityId;
use sunrise_gameplay_common::game::Resources;
use sunrise_sim::store::key::EntityKey;

/// The live entity `id` names in this level.
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(EntityId::new(id)?)
        .and_then(|occupant| occupant.entity_key())
}

fn game(
    resources: &mut Option<std::sync::Arc<Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'_> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    fixture.game_mut().with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        // The fixture does not start streaming: make every forced column resident.
        for x in -1..=0 {
            for z in -1..=0 {
                lp.common.lv.world.chunks.insert(
                    (x, z),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(x, z)),
                );
            }
        }
        for command in [
            "difficulty easy",
            "gamerule spawn_mobs false",
            "forceload add -16 -16 15 15",
            "fill -16 99 -16 15 99 15 stone",
            "tick freeze",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
    });
    fixture
}

#[test]
#[ignore = "daily"]
fn summoned_drowned_hold_shells_as_guaranteed_drops() {
    let mut game_resources = None;
    let mut fixture = game(&mut game_resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        for index in 0..400 {
            let (x, z) = (f64::from(index % 20) - 9.5, f64::from(index / 20) - 9.5);
            assert!(game.run_command(lp, &format!("summon drowned {x} 100 {z}")));
        }
        let drowned: Vec<u32> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter(|(_, m)| m.species() == sunrise_sim::mobs::Species::Drowned)
            .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
            .collect();
        assert_eq!(drowned.len(), 400);
        let (mut live, mut saved, mut guaranteed, mut offhands) = (0, 0, 0, Vec::new());
        for id in drowned {
            let key = entity_key(lp, id).unwrap();
            let m = lp.common.lv.bodies.mobs.get(key).unwrap();
            offhands.push(m.extra.off_hand_id().map(str::to_owned));
            if m.extra.off_hand_id() == Some("minecraft:nautilus_shell") {
                live += 1;
                if sunrise_sim::mobs::drops::drop_chance(m, "offhand") == 2.0 {
                    guaranteed += 1;
                }
            }
            let tag = game
                .command_target_nbt(lp, sunrise_gameplay::game::commands::Target::Mob(id))
                .unwrap();
            let body = sunrise_game_data::snbt::pretty(&tag).plain();
            if body.contains("offhand: {count: 1, id: \"minecraft:nautilus_shell\"}") {
                saved += 1;
            }
        }
        let other: Vec<_> = offhands.iter().flatten().collect();
        eprintln!("live {live} saved {saved} guaranteed {guaranteed}; other offhands {other:?}");
        assert!((1..=30).contains(&live), "live shells {live}");
        assert_eq!(saved, live, "the saved offhand");
        assert_eq!(guaranteed, live, "every shell is a guaranteed drop");
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
