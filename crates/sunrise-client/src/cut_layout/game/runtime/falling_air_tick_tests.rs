use std::sync::Arc;
use sunrise_core::nbt::Tag;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use {crate::game::*, sunrise_gameplay_common::game::Vec3};

#[test]
#[ignore = "daily"]
fn loaded_air_is_discarded_on_first_actual_game_tick() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        game.load_ticking_neighbourhood(0, 0);
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.res.facts().is_air(game.world.block(4, 204, 4)));
        assert!(game.res.facts().is_air(game.world.block(8, 204, 4)));
        for (last, state, x) in [(1, "air", 4), (2, "sand", 8)] {
            assert!(game.run_command(&format!(
                "summon falling_block {x}.5 204 4.5 {{UUID:[I;97,0,0,{last}],BlockState:\"minecraft:{state}\",Time:0,NoGravity:1b,Motion:[0d,0d,0d]}}"
            )));
        }
        assert_eq!(
            game.entities.falling.len(),
            2,
            "both actual command loads must be admitted"
        );
        let keys = [(0, 0)].into_iter().collect();
        let ids: Vec<_> = game.entities.falling.iter().map(|f| f.core.id).collect();
        for (i, state) in ["minecraft:air", "minecraft:sand"].into_iter().enumerate() {
            let f = &game.entities.falling[i];
            assert_eq!(&*game.res.facts().get(f.state).name, state);
            assert_eq!(f.age, 0);
            assert!(f.no_gravity);
            assert_eq!(f.core.velocity, Vec3::ZERO);
            assert_eq!(
                f.core.position,
                Vec3::new(if i == 0 { 4.5 } else { 8.5 }, 204.0, 4.5)
            );
            assert_eq!(game.uuid_for(ids[i]), [97, 0, 0, i as i32 + 1]);
            let (_, saved) = game.save_falling(i, &keys).expect("actual saved state");
            assert_eq!(saved.get("BlockState"), Some(&Tag::String(state.into())));
            assert_eq!(saved.get("Time"), Some(&Tag::Int(0)));
        }
        assert!(!game.res.facts().is_air(game.world.block(4, 199, 4)));
        let clock = game.world.game_time;
        game.tick().unwrap();
        assert_eq!(game.world.game_time, clock + 1);
        let sand = game
            .entities
            .falling
            .iter()
            .find(|f| f.core.id == ids[1])
            .expect("nonair control survives");
        assert_eq!(&*game.res.facts().get(sand.state).name, "minecraft:sand");
        assert_eq!(sand.age, 1);
        assert!(sand.no_gravity);
        assert_eq!(sand.core.position, Vec3::new(8.5, 204.0, 4.5));
        assert_eq!(sand.core.velocity, Vec3::ZERO);
        assert!(
            !game.entities.falling.iter().any(|f| f.core.id == ids[0]),
            "admitted air must disappear on its first tick"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
