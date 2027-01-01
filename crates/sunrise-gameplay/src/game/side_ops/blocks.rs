#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_encode_live_block_entity(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        key: (i32, i32, i32),
        entity: &BlockEntity,
        block: &str,
    ) -> Tag {
        game.server_encode_live_block_entity(lp, key, entity, block)
    }
    fn side_station_changed(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        game.server_station_changed(lp)
    }
    fn side_combiner_take_effects(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        kind: stations_common::Kind,
        pos: [i32; 3],
        level_change: i32,
    ) -> bool {
        game.server_combiner_take_effects(lp, kind, pos, level_change)
    }
    fn side_move_local_player(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        mover: MoverType,
        movement: Vec3,
        auto_jump: bool,
    ) -> Result<Option<Vec3>> {
        game.server_move_local_player(lp, mover, movement, auto_jump)
    }
    fn side_push_piston_entities(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        pushes: Vec<piston_push::Push>,
    ) {
        game.server_push_piston_entities(lp, pushes)
    }
    fn side_carry_pass(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        start: &Prepared,
    ) {
        game.server_carry_pass(lp, start)
    }
}
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::piston_push;
use sunrise_gameplay_common::game::side_ops::blocks::SideOps;
use sunrise_gameplay_common::game::stations_common;
use sunrise_level::containers::BlockEntity;
use sunrise_world::entity_move::MoverType;
use sunrise_world::moving_colliders::Prepared;
