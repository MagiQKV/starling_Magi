type Boxes = Vec<([f64; 3], [f64; 3])>;
use sunrise_gameplay_common::game::Dim;

/// The other players' boxes in the Builder's turn: what blocks its placing.
pub fn seen_by_builder(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) -> Boxes {
    let seen = game.as_player(lp, 3, |game, _| {
        game.building_boxes(Dim::Overworld)
            .map(|b| (b.min_position().components(), b.max_position().components()))
            .collect::<Vec<_>>()
    });

    seen.unwrap()
}
