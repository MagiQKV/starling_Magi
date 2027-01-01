//! `/ride` (`RideCommand.mount`): where a rider sits on its mount
//! (`Entity.getPassengerRidingPosition`, the vehicle type's own
//! `passengerAttachments`), a mob as a minecart's passenger, and the entity
//! vanilla lets nobody ride.
use crate::game::server_side::mounts::tests::server_game;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_gameplay::game::server_side::entity_io::admit_loaded_body;
use sunrise_gameplay_common::game::commands_common::{OtherEntity, Target};
use sunrise_gameplay_common::game::server_side::tnt::tests::on_big_stack;
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
    occupant::ServerOccupant,
};
use {
    mod_api::EntityId, sunrise_gameplay_common::game::minecarts::CartKind,
    sunrise_gameplay_common::game::minecarts::Minecart,
};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

/// `EntityTypes`' `passengerAttachments` of 26.3: the rider's attachment point
/// above the vehicle's feet, and how far forward it sits. A type that lists
/// heights (`passengerAttachments(2.0125F)`) stores the float widened; one
/// that lists points (`new Vec3(0.0, 1.37, -0.3)`) stores those doubles.
const SEATS: [(&str, f64, f64); 8] = [
    ("minecraft:zombie", 2.0125_f32 as f64, 0.0),
    ("minecraft:spider", 0.765_f32 as f64, 0.0),
    ("minecraft:chicken", 0.7, -0.1),
    ("minecraft:ravager", 2.2625, -0.0625),
    ("minecraft:pig", 0.86875_f32 as f64, 0.0),
    ("minecraft:horse", 1.44375_f32 as f64, 0.0),
    ("minecraft:llama", 1.37, -0.3),
    ("minecraft:cow", 1.36875_f32 as f64, 0.0),
];

/// A mob of `kind` with id `id` standing at `at` facing south, alone in `game`.
fn mob_at(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    id: u32,
    at: [f64; 3],
) {
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        kind.type_key,
        [0, 0, 0, id as i32],
        Vec3::new(at[0], at[1], at[2]),
        DEFAULT_MAX_AIR,
    );
    sunrise_gameplay::game::server_side::creatures_server::projectile_targets_tests::clear_entities(
        game, lp,
    );
    game.admit_new_mob(
        lp,
        base,
        ColdBase::new(),
        sunrise_sim::mobs::Mob::new(kind, 0.0),
    );
}

/// A rideable minecart with id `id` at `at`.
fn cart_at(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    at: [f64; 3],
) {
    let position = Vec3::new(at[0], at[1], at[2]);
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mod_api::__private::entity_types::MINECART,
        [0, 0, 0, id as i32],
        position,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_cart(
        lp,
        base,
        ColdBase::new(),
        Minecart::new(CartKind::Rideable, position),
    );
}

/// `Entity.positionRider`: the player sits at the vehicle type's own passenger
/// attachment, turned with the vehicle and less the player's own 0.6 vehicle
/// attachment (`Avatar.DEFAULT_VEHICLE_ATTACHMENT`). A zombie's point is
/// 2.0125 above its feet, a spider's 0.765, a chicken's (0, 0.7, -0.1).
#[test]
fn a_rider_sits_at_the_vehicle_types_own_passenger_attachment() {
    on_big_stack(|| {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        let at = [1.5, 64.0, -2.5];
        game.with_turn(|game, lp| {
            game.hold_console_body(
                lp,
                Box::new(PlayerMotion::new(
                    game.motion,
                    Vec3::new(at[0], at[1], at[2]),
                )),
            );
            for (kind, y, z) in SEATS {
                mob_at(game, lp, kind, 1, at);
                game.start_riding(lp, 1);
                game.position_rider(lp);
                let p = lp.common.pl.player.as_ref().expect("a player").position;
                let (want_y, want_z) = (at[1] + y - 0.6, at[2] + z);
                assert_eq!(
                    p.y, want_y,
                    "{kind}: sits at {} but the type's attachment puts it at {want_y}",
                    p.y
                );
                assert_eq!(
                    p.z, want_z,
                    "{kind}: sits at z {} but the type's attachment puts it at {want_z}",
                    p.z
                );
            }
        })
    });
}

/// `/ride <mob> mount <minecart>`: `startRiding(vehicle, true, true)` forces
/// any mob onto a cart, which carries it on its 0.1875 passenger point less the
/// mob's own riding offset (a zombie hangs 0.7 below).
#[test]
fn a_mob_rides_a_minecart() {
    on_big_stack(|| {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        let at = [0.5, 64.0625, 0.5];
        game.with_turn(|game, lp| {
            mob_at(game, lp, "minecraft:zombie", 1, [0.5, 64.0, 0.5]);
            cart_at(game, lp, 7, at);
            game.ride_mount(lp, Target::Mob(1), Target::Cart(7))
                .expect("a minecart takes a mob as its passenger");
            let zombie = entity_key(lp, 1).unwrap();
            assert_eq!(
                lp.common
                    .lv
                    .store
                    .riding()
                    .vehicle_of(ServerOccupant::Entity(zombie))
                    .and_then(|v| v.entity_key()),
                entity_key(lp, 7),
                "the zombie rides the cart"
            );
            game.seat_mob(lp, 1);
            let p = lp.common.lv.store.base(zombie).unwrap().position();
            let want = at[1] + 0.1875 - f64::from(0.7_f32);
            assert_eq!(
                p.y, want,
                "the zombie sits at {} but the cart's seat is {want}",
                p.y
            );
            assert_eq!(
                (p.x, p.z),
                (at[0], at[2]),
                "the cart's attachment has no x or z"
            );
        });
    });
}

/// `Marker.couldAcceptPassenger` is false, so `/ride`'s forced
/// `startRiding(vehicle, true, true)` fails there with the generic mount
/// failure; a display, which vanilla's `Entity` does let ride, still takes the
/// player on its zero-height passenger point.
#[test]
fn a_marker_takes_no_rider() {
    on_big_stack(|| {
        let mut resources = None;
        let Some(mut game) = server_game(&mut resources) else {
            return;
        };
        game.with_turn(|game, lp| {
            for (id, kind) in [(9, "minecraft:marker"), (10, "minecraft:item_display")] {
                let at = Vec3::new(0.5, 64.0, 0.5);
                let type_key = mod_api::__private::resolved_entity_type_key(kind).unwrap();
                let base = EntityBase::new(
                    EntityId::new(id).unwrap(),
                    type_key,
                    [0, 0, 0, id as i32],
                    at,
                    DEFAULT_MAX_AIR,
                );
                let other = OtherEntity {
                    size_answer: None,
                    id,
                    kind: kind.into(),
                    position: at,
                    yaw: 0.0,
                    pitch: 0.0,
                    interaction: None,
                    knot_check: None,
                    attachment_lifetime: Default::default(),
                };
                admit_loaded_body(
                    game,
                    lp,
                    base,
                    ColdBase::new(),
                    Aabb::new(at, at),
                    FamilyBody::for_kind(type_key),
                    &[],
                    true,
                    move |bodies, key| {
                        bodies.others.insert(key, other);
                    },
                )
                .unwrap();
            }
            let failed = game
                .ride_mount(lp, Target::Player, Target::Other(9))
                .expect_err("a marker takes no rider");
            assert_eq!(
                failed.key, "commands.ride.mount.failure.generic",
                "vanilla's `ERROR_MOUNT_FAILED`"
            );
            assert_eq!(
                game.side_player_vehicle(lp),
                None,
                "the player stays off the marker"
            );
            game.hold_console_body(
                lp,
                Box::new(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5))),
            );
            game.ride_mount(lp, Target::Player, Target::Other(10))
                .expect("a display takes a rider");
            assert_eq!(game.side_player_vehicle(lp), Some(10));
            let p = lp.common.pl.player.as_ref().expect("a player").position;
            assert_eq!(
                p.y, 63.4,
                "the display's seat is 0.6 below its feet: {}",
                p.y
            );
        });
    });
}
