use super::*;
use crate::motion::{MotionWorld, PlayerMotion};
use crate::pose::{Pose, PoseFlags, desired_pose};
use sunrise_core::geometry::Vec3;

/// The poses `Player.getDesiredPose` reads: each flag alone, a spin and a glide while
/// swimming (swimming comes first), a crouch while flying (none) and in bed.
const CASES: [PoseFlags; 8] = [
    PoseFlags {
        sleeping: false,
        swimming: false,
        fall_flying: false,
        auto_spin_attack: false,
        shift_key_down: false,
        flying: false,
    },
    PoseFlags {
        sleeping: true,
        swimming: false,
        fall_flying: false,
        auto_spin_attack: false,
        shift_key_down: true,
        flying: false,
    },
    PoseFlags {
        sleeping: false,
        swimming: true,
        fall_flying: true,
        auto_spin_attack: true,
        shift_key_down: false,
        flying: false,
    },
    PoseFlags {
        sleeping: false,
        swimming: false,
        fall_flying: true,
        auto_spin_attack: true,
        shift_key_down: false,
        flying: false,
    },
    PoseFlags {
        sleeping: false,
        swimming: false,
        fall_flying: false,
        auto_spin_attack: true,
        shift_key_down: true,
        flying: false,
    },
    PoseFlags {
        sleeping: false,
        swimming: false,
        fall_flying: false,
        auto_spin_attack: false,
        shift_key_down: true,
        flying: false,
    },
    PoseFlags {
        sleeping: false,
        swimming: false,
        fall_flying: false,
        auto_spin_attack: false,
        shift_key_down: true,
        flying: true,
    },
    PoseFlags {
        sleeping: false,
        swimming: false,
        fall_flying: false,
        auto_spin_attack: false,
        shift_key_down: false,
        flying: true,
    },
];

/// The pose `updatePlayerPose` leaves `player` in for `flags`, under an open sky where every
/// pose fits: in the client's prediction (`update_player_pose`) or in the server's copy of a
/// player (`server_player_pose_tick`).
fn updated_pose(
    v: &crate::test_fixtures::Vanilla,
    scene: &mut crate::world::World,
    player: i32,
    flags: PoseFlags,
    server: bool,
) -> Pose {
    updated_body(v, scene, player, flags, server, Pose::Standing, None).pose
}

/// [`updated_pose`]'s body, after the update, for a player that was in `start` and whose pose a
/// mod holds as `held`.
fn updated_body(
    v: &crate::test_fixtures::Vanilla,
    scene: &mut crate::world::World,
    player: i32,
    flags: PoseFlags,
    server: bool,
    start: Pose,
    held: Option<Pose>,
) -> PlayerMotion {
    let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
    let mut body = PlayerMotion::new(resources, Vec3::new(20.5, 10.0, 20.5));
    body.entity_id = player;
    body.sleeping = flags.sleeping;
    body.swimming = flags.swimming;
    body.fall_flying = flags.fall_flying;
    body.auto_spin_attack_ticks = if flags.auto_spin_attack { 2 } else { 0 };
    body.shift_key_down = flags.shift_key_down;
    body.flying = flags.flying;
    body.set_pose(start).unwrap();
    body.held_pose = held;
    let mut w = MotionWorld {
        game_time: 0,
        health_rules: crate::world::HealthRules::default(),
        side: crate::motion::dry_side(),
        tag_items: None,
        block_registries: None,
        loop_context: crate::test_resources::server_loop_context(),
        damage_hooks: &crate::health::DamageHooks::NONE,
        damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
        entities: &[],
        player: &mut body,
        scene,
        assets,
        collision_binding: binding,
        resources,
        health: &resources.health,
    };
    if server {
        w.server_player_pose_tick().unwrap();
    } else {
        w.update_player_pose().unwrap();
    }
    body
}

/// `Player.getDesiredPose` is answered in one place,
/// [`desired_pose`](crate::pose::desired_pose): `updatePlayerPose` takes its answer in the
/// client's prediction and in the server's copy of a player: a crouch while flying is no crouch.
#[test]
#[ignore = "daily"]
fn update_player_pose_takes_the_desired_pose() {
    let v = crate::test_fixtures::prepared_vanilla();
    let mut scene = crate::world::World::test_scene_with_placements(&v.assets, &[], 2).unwrap();
    let (hub, _rx, _slab) = hub_with_a_guest();
    let entity = hub.guests[0].entity_id;
    let mut seen = Vec::new();
    for flags in CASES {
        let desired = desired_pose(entity, flags);
        seen.push(desired);
        for server in [false, true] {
            let pose = updated_pose(v, &mut scene, entity, flags, server);
            assert_eq!(pose, desired, "{flags:?}, on the server: {server}");
        }
    }
    assert_eq!(
        seen,
        [
            Pose::Standing,
            Pose::Sleeping,
            Pose::Swimming,
            Pose::FallFlying,
            Pose::SpinAttack,
            Pose::Crouching,
            Pose::Standing,
            Pose::Standing,
        ]
    );
}

/// A mod's row that changes `getDesiredPose`'s answer changes the pose everywhere it is
/// taken: with the answer replaced on this thread (`rule_replacements::DESIRED_POSE`) by
/// swimming, a standing player crawls under an open sky in the client's prediction and on the
/// server.
#[test]
#[ignore = "daily"]
fn a_replaced_desired_pose_reaches_every_pose_update() {
    use crate::rule_replacements::{DESIRED_POSE, replaced};
    let v = crate::test_fixtures::vanilla().expect("prepared resources required");
    let mut scene = crate::world::World::test_scene_with_placements(&v.assets, &[], 2).unwrap();
    let (hub, _rx, _slab) = hub_with_a_guest();
    let entity = hub.guests[0].entity_id;
    let standing = PoseFlags::default();
    let poses = replaced(
        &DESIRED_POSE,
        |_, _| Pose::Swimming,
        || {
            [
                updated_pose(v, &mut scene, entity, standing, false),
                updated_pose(v, &mut scene, entity, standing, true),
            ]
        },
    );
    assert_eq!(poses, [Pose::Swimming; 2]);
    assert_eq!(
        updated_pose(v, &mut scene, entity, standing, false),
        Pose::Standing
    );
}

/// A pose a mod holds (`EntityRef::set_pose` with `hold`) is the one `updatePlayerPose` leaves
/// in the client's prediction and in the server's copy of a player, whatever
/// `Player.getDesiredPose` says and whether it would fit; its box is that pose's
/// (`Avatar.POSES`). Without the hold the update takes the desired pose, as vanilla does.
#[test]
#[ignore = "daily"]
fn a_held_pose_survives_update_player_pose() {
    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::SERVER_INPUTS,
        &["movement-properties.nbt"],
    ]);
    let assets = crate::assets::Assets::load(&root).unwrap();
    let facts = crate::blocks::BlockFacts::load(&root, assets.registry).unwrap();
    let collision = crate::collisions::load(&root, assets.registry).unwrap();
    let motion = crate::motion::MotionResources::load(&root, &assets).unwrap();
    let v = &crate::test_fixtures::Vanilla {
        root,
        assets,
        facts,
        collision,
        motion,
    };
    let mut scene = crate::world::World::test_scene_with_placements(&v.assets, &[], 2).unwrap();
    let (hub, _rx, _slab) = hub_with_a_guest();
    let entity = hub.guests[0].entity_id;
    // Standing flags want the standing pose.
    let standing = CASES[0];
    for server in [false, true] {
        for held in [Pose::Swimming, Pose::Sleeping, Pose::Crouching] {
            let body = updated_body(v, &mut scene, entity, standing, server, held, Some(held));
            assert_eq!(body.pose, held, "held {held:?}, on the server: {server}");
            // Avatar.POSES heights: crawling 0.6, crouching 1.5, in bed 0.2.
            let height = match held {
                Pose::Swimming => 0.6_f32,
                Pose::Crouching => 1.5,
                _ => 0.2,
            };
            assert_eq!(body.dimensions.height, height, "held {held:?}");
            let released = updated_body(v, &mut scene, entity, standing, server, held, None);
            assert_eq!(
                released.pose,
                Pose::Standing,
                "no hold, on the server: {server}"
            );
            assert_eq!(released.dimensions.height, 1.8);
        }
    }
}
