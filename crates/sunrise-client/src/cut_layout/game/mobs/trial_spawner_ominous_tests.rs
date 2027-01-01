//! The ominous item's target among the tracked players, in a running game (#7020).
use crate::cut_layout::game::server_side::native_living_flags::tests::guest_server;
use std::sync::Arc;
use sunrise_core::{
    nbt::parse_snbt,
    random::{LegacyRandom, LevelRandom},
};
use sunrise_gameplay::game::native_entity_refs::tests::with_game_at;
use sunrise_gameplay_common::game::server_side::native_sound_refs::tests::guest;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::trial_spawner::{TrialSpawner, TrialSpawnerExt, TrialState};

#[test]
#[ignore = "daily"]
fn ominous_item_target_uses_the_reloaded_player_table() {
    let root = crate::prepared_test_root::prepared_root(&[]);
    with_game_at(root, |game| {
        game.with_turn(|game, lp| {
            guest_server(game, lp, false, false);
            lp.common
                .lv
                .world
                .chunks
                .insert((-1, 0), Arc::new(Chunk::empty(-1, 0)));
            game.load_server_loot();
            game.level.seed = 0;
            game.common.level_data.game_time = 1;
            let (mut left, _left_rx) = guest(16, 16, [-1.5, 0.0, 0.5]);
            let (mut right, _right_rx) = guest(1, 1, [2.5, 0.0, 0.5]);
            for (player, at) in [
                (&mut left, [-1.5, 0.0, 0.5]),
                (&mut right, [2.5, 0.0, 0.5]),
            ] {
                player.loaded = true;
                player.dimension = lp.common.lv.dim().id().to_owned();
                player.player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: player.conn,
                        uuid: player.uuid,
                        entity_id: player.entity_id,
                        fake: player.is_fake(),
                        name: player.name.as_str().into(),
                    },
                )
                .unwrap();
                game.server
                    .players
                    .get_mut(player.player)
                    .unwrap()
                    .body_parts()
                    .body
                    .set_position(at);
            }
            let slab = &mut game.server.players;
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .extend([left, right], slab);

            let ids = (32..45)
                .map(|id| format!("[I;0,0,0,{id}]"))
                .collect::<Vec<_>>();
            let warmup = parse_snbt(&format!("{{registered_players:[{}]}}", ids.join(",")))
                .unwrap()
                .0;
            let previous = TrialSpawner::load(&warmup, None);
            let data = parse_snbt(
                r#"{registered_players:[[I;0,0,0,1],[I;0,0,0,16]],spawn_data:{entity:{id:"minecraft:zombie"}},next_mob_spawns_at:100L}"#,
            )
            .unwrap()
            .0;
            // Vanilla's fresh and grown-table positions for seed 13 (trial_spawner parity).
            for (previous, expected) in
                [(None, [-1.5, 2.5, 0.5]), (Some(&previous), [2.5, 2.5, 0.5])]
            {
                let mut spawner = TrialSpawner::load(&data, previous);
                let count = lp.common.lv.bodies.ominous_spawners.iter().len();
                *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(13));
                game.server_tick_trial_spawner(
                    lp,
                    (0, 0, 0),
                    &mut spawner,
                    TrialState::Active,
                    true,
                )
                .unwrap();
                assert_eq!(lp.common.lv.bodies.ominous_spawners.iter().len(), count + 1);
                let (key, _) = lp.common.lv.bodies.ominous_spawners.iter().last().unwrap();
                assert_eq!(
                    lp.common.lv.store.base(key).unwrap().position().components(),
                    expected
                );
            }
        });
    });
}
