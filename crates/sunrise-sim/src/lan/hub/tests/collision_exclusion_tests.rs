//! #3717: a mod's collision exclusions on both sides of a guest's moves. Its client walks through
//! a wall where the boxes are, and the server checks each of those moves through its own copy of
//! the same boxes: it accepts them, and refuses the move into the wall once the boxes are gone.
use super::*;
use crate::motion::{MotionWorld, PlayerMotion};
use crate::sprint::Keys;
use sunrise_core::geometry::Vec3;

/// The opening: the wall's block column at x 22, z 20, from the floor up two blocks.
const OPENING: [[f64; 6]; 1] = [[22.0, 5.0, 20.0, 23.0, 7.0, 21.0]];

/// A stone floor with its top at y 5, with a wall at x 22 three blocks high or none.
fn scene(fixture: &crate::test_fixtures::Vanilla, wall: bool) -> World {
    let assets = &fixture.assets;
    let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    let air = assets.registry.default_state("minecraft:air").unwrap();
    for x in 10..=30 {
        for z in 10..=30 {
            scene.set(x, 4, z, stone).unwrap();
            for y in 5..=12 {
                let block = if wall && x == 22 && y < 8 { stone } else { air };
                scene.set(x, y, z, block).unwrap();
            }
        }
    }
    scene
}

/// Where a client walking east from (20.5, 5, 20.5) is after each of 20 ticks, and whether it
/// stands on the floor.
fn walk(
    fixture: &crate::test_fixtures::Vanilla,
    scene: &mut World,
    exclusions: &[[f64; 6]],
) -> Vec<([f64; 3], bool)> {
    let resources = &fixture.motion;
    let mut client = PlayerMotion::new(resources, Vec3::new(20.5, 5.0, 20.5));
    client.client_side = true;
    client.yaw = -90.0;
    client.collision_exclusions.set(exclusions).unwrap();
    let forward = Keys {
        forward: true,
        ..Keys::default()
    };
    (0..20)
        .map(|_| {
            MotionWorld {
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                side: crate::motion::dry_side(),
                entities: &[],
                player: &mut client,
                scene: &mut *scene,
                assets: &fixture.assets,
                collision_binding: &fixture.collision,
                resources,
                health: &resources.health,
                tag_items: None,
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            }
            .controlled_simulation_tick(forward)
            .unwrap();
            let p = client.position;
            ([p.x, p.y, p.z], client.ground.on_ground)
        })
        .collect()
}

#[test]
#[ignore = "daily"]
fn the_server_checks_a_guests_moves_through_the_same_exclusions_as_its_client() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let mut walled = scene(fixture, true);
    // Without boxes the client stops at the wall, its east face at x 22.
    let stopped = walk(fixture, &mut walled, &[]);
    let end = stopped.last().unwrap().0[0];
    assert!((end - 21.7).abs() < 1e-6, "stopped at {end}");
    // With them it walks on as if there were no wall.
    let through = walk(fixture, &mut walled, &OPENING);
    let open = walk(fixture, &mut scene(fixture, false), &[]);
    assert_eq!(through, open);
    assert!(through.last().unwrap().0[0] > 23.3, "past the wall");

    let (mut hub, _rx, mut slab) = hub_with_a_guest();
    let level = hub.register_level(sunrise_core::level_key::LevelKey::OVERWORLD);
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    let ctx = TickCtx {
        level,
        game_time: 0,
        sea_level: 63,
        world: &mut walled,
        next_entity: &mut next_entity,
        spawn: [20.5, 5.0, 20.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: Some(&fixture.collision),
        border: &border,
        streaming: None,
        ticking: None,
    };
    let start = ([20.5, 5.0, 20.5], true);
    let place = |hub: &Hub, slab: &mut crate::lan::TestSlab, (at, on_ground): ([f64; 3], bool)| {
        let mut body = parts_of(hub, slab, 0).body;
        body.set_position(at);
        body.set_on_ground(on_ground);
    };
    parts_of(&hub, &mut slab, 0)
        .body
        .collision_exclusions_mut()
        .set(&OPENING)
        .unwrap();
    place(&hub, &mut slab, start);
    for &step in &through {
        let (wrongly, refused, _) = hub.collide(0, step.0, &ctx, &slab);
        assert_eq!(
            (wrongly, refused),
            (false, false),
            "accepted to {:?}",
            step.0
        );
        place(&hub, &mut slab, step);
    }
    // Without the boxes, the first move into the wall touches a block the body wasn't in.
    parts_of(&hub, &mut slab, 0)
        .body
        .collision_exclusions_mut()
        .clear();
    let into = through
        .iter()
        .position(|(at, _)| at[0] + 0.3 > 22.0)
        .unwrap();
    place(
        &hub,
        &mut slab,
        if into == 0 { start } else { through[into - 1] },
    );
    let (wrongly, refused, _) = hub.collide(0, through[into].0, &ctx, &slab);
    assert_eq!((wrongly, refused), (false, true));
}

#[test]
fn a_change_of_level_and_a_respawn_clear_a_guests_exclusions() {
    let (mut hub, _rx, mut slab) = hub_with_a_guest();
    let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    let level = hub.register_level(sunrise_core::level_key::LevelKey::OVERWORLD);
    let ctx = TickCtx {
        level,
        game_time: 0,
        sea_level: 63,
        world: &mut world,
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &border,
        streaming: None,
        ticking: None,
    };
    let boxes = |hub: &Hub, slab: &crate::lan::TestSlab| {
        view_of(hub, slab, 0)
            .body
            .collision_exclusions()
            .boxes()
            .len()
    };
    parts_of(&hub, &mut slab, 0)
        .body
        .collision_exclusions_mut()
        .set(&OPENING)
        .unwrap();
    assert_eq!(boxes(&hub, &slab), 1);
    let change = hub.begin_level_change(0, [100.5, 49.0, 0.5], 0.0, None, 0, &ctx, &mut slab);
    hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
    hub.finish_level_change(0, change, false, &ctx, &mut slab);
    assert_eq!(boxes(&hub, &slab), 0, "a change of level");
    parts_of(&hub, &mut slab, 0)
        .body
        .collision_exclusions_mut()
        .set(&OPENING)
        .unwrap();
    hub.remove_player_for_respawn(0, &mut slab);
    hub.begin_respawn(0, [0.5, 64.0, 0.5], None, false, &ctx, &mut slab);
    hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
    hub.finish_respawn(0, &mut slab);
    assert_eq!(boxes(&hub, &slab), 0, "a respawn");
}
