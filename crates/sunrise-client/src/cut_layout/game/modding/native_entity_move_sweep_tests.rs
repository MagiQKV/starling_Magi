//! The `entity_move` causes of arrows, a drowning dolphin's goal and general rows (#2414).
use super::native_entity_refs::tests::with_game;
use mod_api::{EntityMoveEvent, Flow, Hooks, LoopContext, MoveCause};
use std::sync::{Arc, Mutex};

/// `kind -> (fires, causes)` heard during the round.
type Heard = Vec<(String, MoveCause)>;

struct Counter(Arc<Mutex<Heard>>);

#[mod_api::__subscriptions]
impl Hooks for Counter {
    fn entity_move(&self, _: &dyn LoopContext, event: &mut EntityMoveEvent<'_>) -> Flow {
        self.0
            .lock()
            .unwrap()
            .push((event.kind.to_owned(), event.cause));
        Flow::Continue
    }
}

/// Declares the general entity type the general-row tests load: part-free and unsaved.
struct DeclareGeneral;

#[mod_api::__subscriptions]
impl Hooks for DeclareGeneral {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.declare_general_entity(
            "robot",
            mod_api::GeneralEntityCategory::Misc,
            0.8,
            1.9,
            None,
            mod_api::GeneralSavePolicy::NoSave,
            false,
            false,
            false,
            None,
            8,
            3,
            1,
            &[],
        )
        .unwrap();
    }
}

/// Arrows in flight are vanilla `setPos` movers: their own tick fires
/// nothing; a piston push fires once with the piston cause (#2414 point 3).
#[test]
#[ignore = "daily"]
fn an_arrow_in_flight_fires_nothing_and_a_piston_push_fires_once() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "counter",
        Box::new(Counter(log.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                game.set_allow_commands(true);
                let registry = &game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
                for x in 0..16 {
                    for z in 0..16 {
                        chunk.set(x, 8, z, stone.0);
                        chunk.set(x, 20, z, stone.0);
                    }
                }
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(chunk));
                assert!(
                    game.run_command(lp, "summon arrow 5.5 15.5 5.5 {Motion:[1.0d,0.0d,0.0d]}")
                );
                log.lock().unwrap().clear();
                let _ = game.tick_projectiles(lp);
                let heard = std::mem::take(&mut *log.lock().unwrap());
                assert!(
                    heard.is_empty(),
                    "an arrow's own flight is setPos, not Entity.move: {heard:?}"
                );
            });
        });
    });
}

/// A mob goal's own `Entity.move` — `BreathAirGoal`'s drowning swim-up (#2414
/// «goals 1:1») — fires through the same gate `do_move` arms, with the self
/// cause: the goal's tick moves the dolphin by itself, beside travel's own
/// move, exactly the two `Entity.move` invocations vanilla makes.
#[test]
#[ignore = "daily"]
fn a_drowning_dolphins_goal_move_fires_too() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "counter",
        Box::new(Counter(log.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                game.set_allow_commands(true);
                let registry = &game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let water = registry.default_state("minecraft:water").unwrap();
                let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
                for x in 0..16 {
                    for z in 0..16 {
                        chunk.set(x, 8, z, stone.0);
                        // Water deep enough to drown in, open to the air above.
                        for y in 9..16 {
                            chunk.set(x, y, z, water.0);
                        }
                    }
                }
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(chunk));
                game.summon_with_nbt(lp, "minecraft:dolphin", [5.5, 10.5, 5.5], "{NoAI:0b}")
                    .unwrap_or_else(|e| panic!("summon dolphin: {e:?}"));
                // The air supply low enough that BreathAirGoal takes over.
                let dolphin = lp.common.lv.bodies.mobs.iter().next().unwrap().0;
                game.with_mob_synced(lp, dolphin, |w| w.set_air(0));
                log.lock().unwrap().clear();
                let _ = game.tick_creatures(lp);
                let heard: Vec<MoveCause> = std::mem::take(&mut *log.lock().unwrap())
                    .into_iter()
                    .filter(|(kind, _)| kind == "minecraft:dolphin")
                    .map(|(_, cause)| cause)
                    .collect();
                assert_eq!(
                    heard,
                    vec![MoveCause::SelfMovement, MoveCause::SelfMovement],
                    "the drowning dolphin's round: the goal's own move beside travel's, \
                 vanilla's two Entity.move invocations"
                );
            });
        });
    });
}

/// `Entity.move` ends the same way whatever moved the entity: a general row set down on a
/// floor by a self move, a piston push or either lid's push stands on it, has collided
/// vertically, loses only its vertical speed and forgets its fall; a row with `noPhysics`
/// passes through the floor and keeps every flag false.
#[test]
#[ignore = "daily"]
fn a_general_rows_collided_move_writes_its_flags_for_every_cause() {
    use sunrise_gameplay_common::game::general::{GeneralEntityRecord, GeneralTypeEnvelope};
    mod_platform::__private::initialize().unwrap();
    let _registration = mod_platform::__private::RegistrationGuard::open();
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("mymod", Box::new(DeclareGeneral))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.native_level_opened(lp, crate::game::Dim::Overworld);
                game.build_registries();
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
                for x in 0..16 {
                    for z in 0..16 {
                        chunk.set(x, 8, z, stone.0);
                    }
                }
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(chunk));
                let epoch = game.native_lifecycle.epoch().unwrap();
                // The floor's top is at y = 9: a row 0.3 above it, asked to drop 0.4, drops 0.3.
                let causes = [
                    (MoveCause::SelfMovement, false),
                    (MoveCause::Piston, false),
                    (MoveCause::ShulkerBox, false),
                    (MoveCause::Shulker, false),
                    (MoveCause::SelfMovement, true),
                ];
                for (i, (cause, no_physics)) in causes.into_iter().enumerate() {
                    let record = GeneralEntityRecord {
                        position: [2.5 + 2.0 * i as f64, 9.3, 5.5],
                        velocity: [0.3, -0.4, 0.0],
                        rotation: [0.0; 2],
                        owner: None,
                        custom_name: None,
                        custom_name_visible: false,
                        base: Default::default(),
                        on_ground: false,
                        fall_distance: 1.0,
                        uuid: [1, 2, 3, i as i32],
                        envelope: GeneralTypeEnvelope {
                            type_key: "mymod:robot".to_owned(),
                            payload_version: 3,
                            payload_bytes: Vec::new(),
                        },
                        passengers: Vec::new(),
                    };
                    game.load_listed(lp, "mymod:robot", None, None, record.to_tag())
                        .unwrap();
                    let (key, row) = lp.common.lv.bodies.general.iter_mut().last().unwrap();
                    row.no_physics = no_physics;
                    let id = lp.common.lv.store.base(key).unwrap().id.get();
                    let moved = game
                        .entity_move_by(lp, general_ref(epoch, id), [0.0, -0.4, 0.0], cause)
                        .unwrap();
                    let (row, base) = general_row_and_base(lp, id);
                    assert!(!row.horizontal_collision, "{cause:?}");
                    assert_eq!(base.velocity.x, 0.3, "{cause:?}");
                    if no_physics {
                        assert!((moved[1] + 0.4).abs() < 1.0e-9, "{cause:?}: {moved:?}");
                        assert!(!row.on_ground && !row.vertical_collision, "{cause:?}");
                        assert_eq!(base.velocity.y, -0.4, "{cause:?}");
                    } else {
                        assert!((moved[1] + 0.3).abs() < 1.0e-9, "{cause:?}: {moved:?}");
                        assert!(row.on_ground, "{cause:?}");
                        assert!(
                            row.vertical_collision && row.vertical_collision_below,
                            "{cause:?}"
                        );
                        assert_eq!(base.velocity.y, 0.0, "{cause:?}");
                        assert_eq!(row.fall_distance, 0.0, "{cause:?}");
                    }
                }
            })
        });
    });
}

/// A one-chunk level whose floor of `floor` has its top at y = 9, with `extra` blocks set above
/// it, and the general type declared. `test` gets the game and the level's epoch.
fn with_general_level(
    floor: &str,
    extra: &[(i32, i32, i32, &str)],
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, mod_api::WorldEpoch),
) {
    mod_platform::__private::initialize().unwrap();
    let _registration = mod_platform::__private::RegistrationGuard::open();
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("mymod", Box::new(DeclareGeneral))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let epoch = game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.native_level_opened(lp, crate::game::Dim::Overworld);
                game.build_registries();
                let registry = &game.pack.assets.registry;
                let floor = registry.default_state(floor).unwrap();
                let extra: Vec<_> = extra
                    .iter()
                    .map(|&(x, y, z, name)| (x, y, z, registry.default_state(name).unwrap()))
                    .collect();
                let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
                for x in 0..16 {
                    for z in 0..16 {
                        chunk.set(x, 8, z, floor.0);
                    }
                }
                for (x, y, z, state) in extra {
                    chunk.set(x, y, z, state.0);
                }
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(chunk));
                game.native_lifecycle.epoch().unwrap()
            });
            test(game, epoch);
        });
    });
}

/// Loads one general row at `at` with `velocity` and `fall_distance` and returns its id.
fn load_general_row(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    at: [f64; 3],
    velocity: [f64; 3],
    fall_distance: f64,
) -> u32 {
    let record = sunrise_gameplay_common::game::general::GeneralEntityRecord {
        position: at,
        velocity,
        rotation: [0.0; 2],
        owner: None,
        custom_name: None,
        custom_name_visible: false,
        base: Default::default(),
        on_ground: false,
        fall_distance,
        uuid: [4, 5, 6, lp.common.lv.bodies.general.iter().len() as i32],
        envelope: sunrise_gameplay_common::game::general::GeneralTypeEnvelope {
            type_key: "mymod:robot".to_owned(),
            payload_version: 3,
            payload_bytes: Vec::new(),
        },
        passengers: Vec::new(),
    };
    game.load_listed(lp, "mymod:robot", None, None, record.to_tag())
        .unwrap();
    let (key, _) = lp.common.lv.bodies.general.iter().last().unwrap();
    lp.common.lv.store.base(key).unwrap().id.get()
}

/// The reference to the general row `id` names, in the level at `epoch`.
fn general_ref(epoch: mod_api::WorldEpoch, id: u32) -> mod_api::EntityRef {
    mod_api::EntityRef::new(
        epoch,
        mod_api::EntityId::new(id).unwrap(),
        mod_api::Incarnation::ENTITY,
    )
}

/// The general row `id` names and its base, which holds its position, velocity and fall.
fn general_row_and_base(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> (
    &sunrise_gameplay_common::game::general::GeneralRow,
    &sunrise_sim::store::base::EntityBase,
) {
    let key = sunrise_gameplay_common::game::general::general_key(&lp.common.lv, id).unwrap();
    (
        lp.common.lv.bodies.general.get(key).unwrap(),
        lp.common.lv.store.base(key).unwrap(),
    )
}

/// `Entity.move`'s fall-reset ray: a general row that moves a block or more through a block of
/// `#minecraft:fall_damage_resetting` forgets its fall before the move's own fall check adds the
/// distance it went, while a move shorter than a block, or one through open air, keeps it.
#[test]
#[ignore = "daily"]
fn a_general_row_moving_through_a_fall_resetting_block_forgets_its_fall() {
    // A block of the tag with no collider, so the row passes through it.
    let web = "minecraft:cobweb";
    with_general_level(
        "minecraft:stone",
        &[(5, 15, 5, web), (5, 14, 5, web)],
        |game, epoch| {
            game.with_turn(|game, lp| {
                assert!(
                    game.res.motion().fall_reset.contains(web),
                    "{web} is in #minecraft:fall_damage_resetting"
                );
                // Two blocks down the column: the ray crosses the web, the fall restarts at the move.
                let id = load_general_row(game, lp, [5.5, 16.5, 5.5], [0.0; 3], 5.0);
                game.entity_move_by(
                    lp,
                    general_ref(epoch, id),
                    [0.0, -2.0, 0.0],
                    MoveCause::SelfMovement,
                )
                .unwrap();
                let (row, _) = general_row_and_base(lp, id);
                assert_eq!(row.fall_distance, 2.0, "reset, then the 2 blocks it went");
                // The same two blocks of open air beside the column keep the fall and add to it.
                let id = load_general_row(game, lp, [9.5, 16.5, 9.5], [0.0; 3], 5.0);
                game.entity_move_by(
                    lp,
                    general_ref(epoch, id),
                    [0.0, -2.0, 0.0],
                    MoveCause::SelfMovement,
                )
                .unwrap();
                let (row, _) = general_row_and_base(lp, id);
                assert_eq!(row.fall_distance, 7.0);
                // Less than a block never casts the ray: the web is crossed, the fall stays.
                let id = load_general_row(game, lp, [5.5, 15.9, 5.5], [0.0; 3], 5.0);
                game.entity_move_by(
                    lp,
                    general_ref(epoch, id),
                    [0.0, -0.9, 0.0],
                    MoveCause::SelfMovement,
                )
                .unwrap();
                let (row, _) = general_row_and_base(lp, id);
                assert!(
                    (row.fall_distance - 5.9).abs() < 1.0e-6,
                    "{}",
                    row.fall_distance
                );
            });
        },
    );
}

/// `restituteMovementAfterCollisions` for a non-living entity: a general row landing on slime
/// leaves it upward at `Block.getBounceRestitution() * 0.8F` of the speed it hit with (scaled by
/// the fraction of the move it completed), where on stone it just stops.
#[test]
#[ignore = "daily"]
fn a_general_row_landing_on_slime_bounces_and_on_stone_stops() {
    for (floor, bounces) in [("minecraft:slime_block", true), ("minecraft:stone", false)] {
        with_general_level(floor, &[], |game, epoch| {
            game.with_turn(|game, lp| {
                // 0.3 above the floor, asked to drop 0.4 at speed 0.4: it travels 3/4 of the move.
                let id = load_general_row(game, lp, [5.5, 9.3, 5.5], [0.0, -0.4, 0.0], 0.0);
                game.entity_move_by(
                    lp,
                    general_ref(epoch, id),
                    [0.0, -0.4, 0.0],
                    MoveCause::SelfMovement,
                )
                .unwrap();
                let (row, base) = general_row_and_base(lp, id);
                assert!(row.on_ground && row.vertical_collision_below);
                if bounces {
                    // (gravity - old.y) * drag * bounce, with no gravity, the fraction 0.75 of an
                    // air drag of 0.98F, and slime's 1.0F * 0.8F.
                    let drag = 1.0 + 0.75 * (f64::from(0.98_f32) - 1.0);
                    let expected = 0.4 * drag * f64::from(0.8_f32);
                    assert!(
                        (base.velocity.y - expected).abs() < 1.0e-9,
                        "bounced at {}, wanted {expected}",
                        base.velocity.y
                    );
                } else {
                    assert_eq!(base.velocity.y, 0.0);
                }
            })
        });
    }
}

/// `Entity.getBlockSpeedFactor` at the end of `Entity.move`: a general row moving over soul sand
/// keeps 0.4 of its horizontal velocity and all of its vertical one; over stone it keeps all.
#[test]
#[ignore = "daily"]
fn a_general_row_moving_over_soul_sand_is_slowed() {
    for (floor, factor) in [("minecraft:soul_sand", 0.4), ("minecraft:stone", 1.0)] {
        with_general_level(floor, &[], |game, epoch| {
            game.with_turn(|game, lp| {
                // Over the floor's top (8.875 for soul sand, 9 for stone) and moving within it.
                let id = load_general_row(game, lp, [5.5, 9.3, 5.5], [0.3, -0.05, 0.2], 0.0);
                game.entity_move_by(
                    lp,
                    general_ref(epoch, id),
                    [0.0, -0.01, 0.0],
                    MoveCause::SelfMovement,
                )
                .unwrap();
                let (_row, base) = general_row_and_base(lp, id);
                assert!(
                    (base.velocity.x - 0.3 * factor).abs() < 1.0e-6,
                    "{floor}: {:?}",
                    base.velocity
                );
                assert!(
                    (base.velocity.z - 0.2 * factor).abs() < 1.0e-6,
                    "{floor}: {:?}",
                    base.velocity
                );
                assert_eq!(base.velocity.y, -0.05, "{floor}");
            });
        });
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
