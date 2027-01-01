use std::sync::Arc;
use sunrise_core::nbt::Tag;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use sunrise_sim::store::key::EntityKey;
use {crate::game::*, sunrise_gameplay_common::game::Vec3};

#[test]
#[ignore = "daily"]
fn loaded_air_is_discarded_on_first_actual_game_tick() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common.lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common.lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        lp.common.load_ticking_neighbourhood(0, 0);
        assert!(game.run_command(lp, "forceload add 0 0"));
        assert!(game.run_command(lp, "fill 0 199 0 15 199 15 stone"));
        assert!(game.res.facts().is_air(lp.common.lv.world.block(4, 204, 4)));
        assert!(game.res.facts().is_air(lp.common.lv.world.block(8, 204, 4)));
        for (last, state, x) in [(1, "air", 4), (2, "sand", 8)] {
            assert!(game.run_command(lp, &format!(
                "summon falling_block {x}.5 204 4.5 {{UUID:[I;97,0,0,{last}],BlockState:\"minecraft:{state}\",Time:0,NoGravity:1b,Motion:[0d,0d,0d]}}"
            )));
        }
        assert_eq!(
            lp.common.lv.bodies.falling.iter().len(),
            2,
            "both actual command loads must be admitted"
        );
        let keys = [(0, 0)].into_iter().collect();
        let falling_keys: Vec<EntityKey> = lp.common.lv.bodies.falling.iter().map(|(key, _)| key).collect();
        let ids: Vec<u32> = falling_keys
            .iter()
            .map(|&key| lp.common.lv.store.base(key).unwrap().id.get())
            .collect();
        for (i, state) in ["minecraft:air", "minecraft:sand"].into_iter().enumerate() {
            let key = falling_keys[i];
            let f = lp.common.lv.bodies.falling.get(key).unwrap();
            let base = lp.common.lv.store.base(key).unwrap();
            assert_eq!(&*game.res.facts().get(f.state).name, state);
            assert_eq!(f.age, 0);
            assert!(f.no_gravity);
            assert_eq!(base.velocity, Vec3::ZERO);
            assert_eq!(
                base.position(),
                Vec3::new(if i == 0 { 4.5 } else { 8.5 }, 204.0, 4.5)
            );
            assert_eq!(game.uuid_for(lp, ids[i]), [97, 0, 0, i as i32 + 1]);
            let (_, saved) = game.save_falling(lp, key, &keys).expect("actual saved state");
            assert_eq!(saved.get("BlockState"), Some(&Tag::String(state.into())));
            assert_eq!(saved.get("Time"), Some(&Tag::Int(0)));
        }
        assert!(!game.res.facts().is_air(lp.common.lv.world.block(4, 199, 4)));
        let clock = game.level_data.game_time;
        game.tick(lp).unwrap();
        assert_eq!(game.level_data.game_time, clock + 1);
        let sand_key = entity_key(lp, ids[1]).expect("nonair control survives");
        let sand = lp.common.lv.bodies.falling.get(sand_key).unwrap();
        let sand_base = lp.common.lv.store.base(sand_key).unwrap();
        assert_eq!(&*game.res.facts().get(sand.state).name, "minecraft:sand");
        assert_eq!(sand.age, 1);
        assert!(sand.no_gravity);
        assert_eq!(sand_base.position(), Vec3::new(8.5, 204.0, 4.5));
        assert_eq!(sand_base.velocity, Vec3::ZERO);
        assert!(
            !lp.common.lv.bodies.falling.contains(falling_keys[0]),
            "admitted air must disappear on its first tick"
        );
    });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}
