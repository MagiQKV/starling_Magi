//! `EntityRef::move_by` and the hanging entities `LevelRef::visit_entities_in` visits.

use super::native_entity_refs::tests::{collect_game_entities_in, with_game};
use mod_api::{EntityId, Incarnation, MoveCause};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay::game::server_side::entity_io::admit_loaded_body;
use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
use sunrise_sim::entities::{ArmorStand, ItemFrame, Painting};
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};

const STAND: u32 = 910;
const FRAME: u32 = 911;
const PAINTING: u32 = 912;
const PIG: u32 = 913;

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn stand_base(lp: &ServerTurn, id: u32) -> &EntityBase {
    lp.common
        .lv
        .store
        .base(entity_key(lp, id).unwrap())
        .unwrap()
}

fn stand_of_mut(lp: &mut ServerTurn, id: u32) -> &mut ArmorStand {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.armor_stands.get_mut(key).unwrap()
}

/// A server's game with an armor stand at 0.5, 64, 0.5, an item frame at 4, 70, 4 and a painting
/// at 4, 70, 6 (the frame's and painting's boxes are a block wide, thin in depth).
fn with_scene(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            let at = Vec3::new(0.5, 64.0, 0.5);
            let mut base = EntityBase::new(
                EntityId::new(STAND).unwrap(),
                mod_api::__private::entity_types::ARMOR_STAND,
                [0, 0, 0, STAND as i32],
                at,
                DEFAULT_MAX_AIR,
            );
            base.velocity = Vec3::new(0.3, 0.0, 0.1);
            game.admit_new_armor_stand(lp, base, ColdBase::new(), ArmorStand::new(at, 0.0));
            let frame = ItemFrame {
                attachment_lifetime: Default::default(),
                pos: [4, 70, 4],
                facing: 3,
                glow: false,
                item: None,
                rotation: 0,
                drop_chance: 1.0,
                fixed: false,
                invisible: false,
                custom_name: None,
                check_interval: 0,
                ticks: 0,
            };
            let (lo, hi) = frame.bounds();
            let kind = mod_api::__private::entity_types::ITEM_FRAME;
            admit_loaded_body(
                game,
                lp,
                EntityBase::new(
                    EntityId::new(FRAME).unwrap(),
                    kind,
                    [0, 0, 0, FRAME as i32],
                    Vec3::new(
                        (lo[0] + hi[0]) / 2.0,
                        (lo[1] + hi[1]) / 2.0,
                        (lo[2] + hi[2]) / 2.0,
                    ),
                    DEFAULT_MAX_AIR,
                ),
                ColdBase::new(),
                Aabb::new(
                    Vec3::new(lo[0], lo[1], lo[2]),
                    Vec3::new(hi[0], hi[1], hi[2]),
                ),
                FamilyBody::for_kind(kind),
                &[],
                true,
                move |bodies, key| {
                    bodies.item_frames.insert(key, frame);
                },
            )
            .unwrap();
            let painting = Painting {
                attachment_lifetime: Default::default(),
                pos: [4, 70, 6],
                facing: 0,
                variant: Some("minecraft:kebab".into()),
                asset: None,
                width: 1,
                height: 1,
                check_interval: 0,
                ticks: 0,
            };
            let (lo, hi) = painting.bounds();
            let kind = mod_api::__private::resolved_entity_type_key("minecraft:painting").unwrap();
            admit_loaded_body(
                game,
                lp,
                EntityBase::new(
                    EntityId::new(PAINTING).unwrap(),
                    kind,
                    [0, 0, 0, PAINTING as i32],
                    Vec3::new(
                        (lo[0] + hi[0]) / 2.0,
                        (lo[1] + hi[1]) / 2.0,
                        (lo[2] + hi[2]) / 2.0,
                    ),
                    DEFAULT_MAX_AIR,
                ),
                ColdBase::new(),
                Aabb::new(
                    Vec3::new(lo[0], lo[1], lo[2]),
                    Vec3::new(hi[0], hi[1], hi[2]),
                ),
                FamilyBody::for_kind(kind),
                &[],
                true,
                move |bodies, key| {
                    bodies.paintings.insert(key, painting);
                },
            )
            .unwrap();
            game.server.next_entity = game.server.next_entity.max(PIG);
        });
        test(game);
    });
}

#[test]
#[ignore = "daily"]
fn an_area_query_lists_the_frames_and_paintings_in_the_box() {
    with_scene(|game| {
        game.with_turn(|game, lp| {
            fixture_resident_column(&mut lp.common.lv.world, (0, 0));
            let level = game.level(lp, "minecraft:overworld").unwrap();
            let frame = game.entity(lp, FRAME).unwrap();
            let painting = game.entity(lp, PAINTING).unwrap();
            let around =
                |game: &sunrise_gameplay::game::ServerGame<'_>,
                 lp: &sunrise_gameplay::game::server_side::ServerTurn,
                 min,
                 max| { collect_game_entities_in(game, lp, level, min, max) };
            let both = around(game, lp, [3.0, 69.0, 3.0], [5.0, 71.0, 7.0]).unwrap();
            assert!(both.contains(&frame) && both.contains(&painting));
            let one = around(game, lp, [3.0, 69.0, 3.0], [5.0, 71.0, 5.0]).unwrap();
            assert!(one.contains(&frame) && !one.contains(&painting));
            let none = around(game, lp, [10.0, 69.0, 3.0], [12.0, 71.0, 7.0]).unwrap();
            assert!(!none.contains(&frame) && !none.contains(&painting));
        });
    });
}

#[test]
#[ignore = "daily"]
fn move_by_stops_at_a_wall_and_refuses_what_has_no_physics() {
    with_scene(|game| {
        game.with_turn(|game, lp| {
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            // A wall in the stand's column once it has moved north to z = 1.5.
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            for y in 63..67 {
                lp.common.lv.world.set(2, y, 1, stone).unwrap();
            }
            let stand = game.entity(lp, STAND).unwrap();
            // Open air: the whole way.
            assert_eq!(
                game.entity_move_by(lp, stand, [0.0, 0.0, 1.0], MoveCause::SelfMovement),
                Ok([0.0, 0.0, 1.0])
            );
            assert_eq!(stand_base(lp, STAND).position().z, 1.5);
            // Towards the wall at x = 2: the stand's half width (0.25) stops it at x = 1.75
            // (`2.0 - 0.25 = 1.75`, displacement `1.75 - 0.5 = 1.25`, both exact in IEEE-754 double).
            let moved = game
                .entity_move_by(lp, stand, [3.0, 0.0, 0.0], MoveCause::SelfMovement)
                .unwrap();
            assert_eq!(moved[0].to_bits(), 1.25_f64.to_bits());
            assert_eq!(moved[1].to_bits(), 0.0_f64.to_bits());
            assert_eq!(moved[2].to_bits(), 0.0_f64.to_bits());
            assert_eq!(
                stand_base(lp, STAND).position().x.to_bits(),
                1.75_f64.to_bits()
            );
            assert_eq!(
                stand_base(lp, STAND).velocity,
                Vec3::new(0.3, 0.0, 0.1),
                "a blocked move keeps the velocity"
            );
            // A marker stand has no physics: the whole delta, through the wall.
            stand_of_mut(lp, STAND).marker = true;
            let moved = game
                .entity_move_by(lp, stand, [1.0, 0.0, 0.0], MoveCause::SelfMovement)
                .unwrap();
            assert_eq!(moved, [1.0, 0.0, 0.0]);
            stand_of_mut(lp, STAND).marker = false;
            // A piston's cause applies its per-tick limit (`Mth.clamp(delta + 0.0, -0.51, 0.51) - 0.0 = 0.51`):
            // a second move in the same tick (a mob keeps its own budget) goes nowhere.
            // At x = 8.5, `(8.5 + 0.51) - 8.5 = 0.5099999999999998` in IEEE-754 double.
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let pig = Mob::new(kind, 0.0);
            let base = EntityBase::new(
                EntityId::new(PIG).unwrap(),
                pig.kind.type_key,
                [0, 0, 0, PIG as i32],
                Vec3::new(8.5, 80.0, 8.5),
                DEFAULT_MAX_AIR,
            );
            game.admit_new_mob(lp, base, ColdBase::new(), pig);
            let pig = game.entity(lp, PIG).unwrap();
            let first = game
                .entity_move_by(lp, pig, [1.0, 0.0, 0.0], MoveCause::Piston)
                .unwrap();
            assert_eq!(first[0].to_bits(), 0.5099999999999998_f64.to_bits());
            assert_eq!(first[1].to_bits(), 0.0_f64.to_bits());
            assert_eq!(first[2].to_bits(), 0.0_f64.to_bits());
            assert_eq!(
                game.entity_move_by(lp, pig, [1.0, 0.0, 0.0], MoveCause::Piston),
                Ok([0.0; 3])
            );
            // Large finite deltas are accepted (no artificial ±64 cap; piston still caps at 0.51).
            // At x = 2.75, `(2.75 + 0.51) - 2.75 = 0.5099999999999998` in IEEE-754 double.
            let big = game
                .entity_move_by(lp, stand, [65.0, 0.0, 0.0], MoveCause::Piston)
                .unwrap();
            assert_eq!(big[0].to_bits(), 0.5099999999999998_f64.to_bits());
            assert_eq!(big[1].to_bits(), 0.0_f64.to_bits());
            assert_eq!(big[2].to_bits(), 0.0_f64.to_bits());
            // Non-finite deltas, hanging entities and a stale handle.
            assert_eq!(
                game.entity_move_by(lp, stand, [f64::NAN; 3], MoveCause::Piston),
                Err(mod_api::MoveWriteError::NotFinite)
            );
            let frame = game.entity(lp, FRAME).unwrap();
            assert_eq!(
                game.entity_move_by(lp, frame, [1.0, 0.0, 0.0], MoveCause::SelfMovement),
                Err(mod_api::MoveWriteError::Unavailable)
            );
            let gone = mod_api::EntityRef::new(
                mod_api::WorldEpoch::new(stand.epoch().get() + 1),
                stand.id(),
                Incarnation::ENTITY,
            );
            assert_eq!(
                game.entity_move_by(lp, gone, [1.0, 0.0, 0.0], MoveCause::SelfMovement),
                Err(mod_api::MoveWriteError::Stale)
            );
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
