use std::sync::Arc;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::{MotionWorld, WATER};

/// Sample the player's fluid state as a tick would, without advancing their fire timer.
pub(in crate::game) fn sample_eye_in_water(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
) -> bool {
    // The fluid scan requires the chunks around the interaction box to be loaded too.
    let layout = lp.common.lv.world.layout();
    for (x, z) in [(-1, -1), (-1, 0), (0, -1)] {
        if !lp.common.lv.world.chunks.contains_key(&(x, z)) {
            lp.common
                .lv
                .world
                .chunks
                .insert((x, z), Arc::new(Chunk::with_layout(x, z, layout)));
        }
    }
    let damage_tags = sunrise_game_data::tags::TagGeneration::bind_with_rows(
        std::iter::empty(),
        &sunrise_game_data::tags::TagSources::default(),
    );
    let side = client_game_side!(lp; game, game.client_side_meta(&lp.common, &lp.pl));
    let mut motion = MotionWorld {
        side: &side,
        entities: &[],
        player: lp.common.pl.player.as_mut().unwrap(),
        scene: &mut lp.common.lv.world,
        assets: &game.common.pack.assets,
        collision_binding: game.common.collision,
        resources: game.common.motion,
        game_time: game.common.level_data.game_time,
        health_rules: game.common.level_data.health_rules,
        health: &game.common.health_resources,
        loop_context: &game.common.loop_context,
        damage_hooks: &game.common.damage_hooks,
        tag_items: None,
        damage_tags: &damage_tags,
        block_registries: None,
    };
    motion.update_fluids().unwrap();
    motion.player.is_eye_in_fluid(WATER)
}
