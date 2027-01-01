//! Player move collision (`Hub::settle_conn`).
use super::carried_check_tests::{Guestside, Rig};

const START: [f64; 3] = [20.5, 5.0, 12.0];

fn standing<'a>(
    fixture: &'a crate::test_fixtures::Vanilla,
    walls: &[(i32, i32)],
) -> (Rig, Guestside<'a>) {
    let rig = Rig::new(Vec::new());
    let mut side = Guestside::new(fixture, walls, 100);
    side.set_position(START);
    (rig, side)
}

fn plus(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// The collision a server-side player move runs through: a wall stops it, and the player ends this side.
#[test]
#[ignore = "daily"]
fn the_move_stops_at_a_wall() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let walls: Vec<(i32, i32)> = (0..=170).map(|z| (23, z)).collect();
    let (_, side) = standing(fixture, &walls);
    let conn = side.guest().conn;
    let border = crate::worldborder::WorldBorder::default();
    let to = plus(START, [10.0, 0.0, 0.0]);
    let reached = side
        .hub
        .settle_conn(
            conn,
            START,
            to,
            &side.world,
            &fixture.collision,
            border.geometry(),
            &[],
            &side.slab,
        )
        .expect("the level answers");
    // The block at x 23 is the wall: the player's box ends against it.
    assert!((reached[0] - 22.7).abs() < 1e-6, "{reached:?}");
    assert_eq!((reached[1], reached[2]), (START[1], START[2]));
    // Free air: all of it.
    let free = plus(START, [-5.0, 0.0, 0.0]);
    assert_eq!(
        side.hub.settle_conn(
            conn,
            START,
            free,
            &side.world,
            &fixture.collision,
            border.geometry(),
            &[],
            &side.slab,
        ),
        Some(free)
    );
}
