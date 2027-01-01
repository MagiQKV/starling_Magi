//! `ClientboundSetCameraPacket` (`ClientPacketListener.handleSetCamera`) and
//! `Camera.alignWithEntity`: a server's camera follows any entity the level
//! holds, not only mobs and armor stands.
#[cfg(test)]
use mod_api::__private::entity_types as vt;
#[cfg(test)]
use sunrise_core::geometry::Aabb;
use sunrise_core::geometry::Vec3;
#[cfg(test)]
use sunrise_gameplay_common::game::boats_common::Boat;
#[cfg(test)]
use sunrise_gameplay_common::game::tnt_common::PrimedTnt;
#[cfg(test)]
use sunrise_level::camera_math::CameraEntity;
#[cfg(test)]
use sunrise_sim::entities::ItemFrame;

#[cfg(test)]
fn boat() -> Boat {
    Boat::new("oak".into(), Vec3::new(10.5, 64.0, -3.5), 90.0)
}

#[cfg(test)]
fn frame(pos: [i32; 3], facing: u8) -> ItemFrame {
    ItemFrame {
        attachment_lifetime: Default::default(),
        pos,
        facing,
        glow: false,
        item: None,
        rotation: 0,
        drop_chance: 1.0,
        fixed: false,
        invisible: false,
        check_interval: 0,
        ticks: 0,
        custom_name: None,
    }
}

#[cfg(test)]
fn tnt() -> PrimedTnt {
    PrimedTnt {
        size_answer: None,
        rotation: [135.0, 0.0],
        attachment_lifetime: Default::default(),
        used_portal: false,
        previous: Vec3::new(4.5, 64.0, 7.5),
        fuse: 80,
        ticks: 0,
        ground: Default::default(),
        fall_distance: 0.0,
        stuck: Vec3::ZERO,
        in_water: false,
        owner: None,
        guest: None,
        no_gravity: false,
        power: 4.0,
        block_state: None,
    }
}

/// Runs `test` on a client logged in to a memory server, with its turn.
#[cfg(test)]
fn with_camera_game(
    test: impl FnOnce(&mut crate::game::ClientGame<'_>, &mut crate::game::ClientTurn),
) {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let _server =
                crate::game::client_side::native_client_session::tests::logged_client(game, lp);
            test(game, lp);
        });
    });
}

/// Admits the replica of `frame` under `wire` with its body, as the packet path does.
#[cfg(test)]
fn admit_frame(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    wire: u32,
    frame: ItemFrame,
) {
    let (lo, hi) = frame.bounds();
    let at = Vec3::new(
        (lo[0] + hi[0]) / 2.0,
        (lo[1] + hi[1]) / 2.0,
        (lo[2] + hi[2]) / 2.0,
    );
    let bounds = Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    );
    let key = game.admit_object_replica(lp, wire, vt::ITEM_FRAME, at, [0.0, 0.0], bounds);
    lp.common.lv.bodies.item_frames.insert(key, frame);
}

/// `ClientboundSetCameraPacket` for `wire`, then the view the camera entity gives.
#[cfg(test)]
fn camera_view(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    wire: i32,
) -> CameraEntity {
    game.remote_set_camera(lp, wire);
    assert_eq!(
        game.remote_camera_id(),
        Some(wire as u32),
        "the camera took {wire}"
    );
    game.camera_subject(lp).expect("a camera subject").camera
}

/// `ClientboundSetCameraPacket.getEntity` (`Level.getEntity`): the level holds
/// the id whatever kind of entity it names, and `Camera.alignWithEntity` reads
/// that entity — a boat's interpolated position, view rotation and
/// `EntityType.BOAT`'s eyes at 0.5625, with no living entity's scale; a
/// frame's position and zero eyes; primed TNT's 0.15.
#[test]
#[ignore = "daily"]
fn a_server_camera_takes_any_entity_the_level_holds() {
    with_camera_game(|game, lp| {
        let boat = boat();
        let boat_at = Vec3::new(10.5, 64.0, -3.5);
        let boat_key = game.admit_object_replica(
            lp,
            9,
            boat.kind(),
            boat_at,
            [90.0, 0.0],
            boat.bounds_at(boat_at),
        );
        lp.common.lv.bodies.boats.insert(boat_key, boat);
        let pose = game.client.replicas.live_pose_mut(boat_key).unwrap();
        pose.old_pos = Vec3::new(10.0, 64.0, -3.5);
        pose.old_yaw = 45.0;

        admit_frame(game, lp, 11, frame([2, 64, -5], 3));

        let tnt = tnt();
        let tnt_at = Vec3::new(4.5, 64.0, 7.5);
        let tnt_key =
            game.admit_object_replica(lp, 13, vt::TNT, tnt_at, [135.0, 0.0], tnt.bounds_at(tnt_at));
        lp.common.lv.bodies.tnts.insert(tnt_key, tnt);

        let mut interaction =
            sunrise_gameplay_common::game::interactions_common::RemoteInteraction::new([
                0.5, 300.0, 0.5,
            ]);
        interaction.width = 0.1;
        interaction.height = 1.9059;
        interaction.dimensions_refreshed = true;
        game.admit_object_replica(
            lp,
            15,
            vt::INTERACTION,
            Vec3::new(0.5, 300.0, 0.5),
            [0.0, 0.0],
            interaction.bounds(),
        );
        game.client.interactions.insert(15, interaction);

        let view = camera_view(game, lp, 9);
        assert_eq!(view.position, [10.5, 64.0, -3.5]);
        assert_eq!(view.previous, [10.0, 64.0, -3.5]);
        assert_eq!((view.y_rot_o, view.y_rot), (45.0, 90.0));
        assert_eq!(view.eye_height, 0.5625);
        assert!(view.living.is_none(), "a boat has no camera distance");

        let view = camera_view(game, lp, 11);
        // `ItemFrame.createBoundingBox`: block centre pulled 0.46875 off its wall (south: z - 0.46875).
        assert_eq!(view.position, [2.5, 64.5, -4.96875]);
        assert_eq!((view.eye_height, view.y_rot), (0.0, 0.0));

        let view = camera_view(game, lp, 13);
        assert_eq!(view.position, [4.5, 64.0, 7.5]);
        assert_eq!((view.eye_height, view.y_rot), (0.15, 135.0));

        let view = camera_view(game, lp, 15);
        assert_eq!(view.position, [0.5, 300.0, 0.5]);
        assert_eq!(view.eye_height.to_bits(), (1.9059_f32 * 0.85_f32).to_bits());
        assert!(view.living.is_none());

        // An id the level does not hold changes nothing.
        game.remote_set_camera(lp, 10);
        assert_eq!(game.remote_camera_id(), Some(15));
    });
}

/// `HangingEntity.setDirection`: a frame turns `get2DDataValue() * 90` in yaw
/// (west 90, north 180, east 270), and on the ceiling or the floor
/// `-90 * getAxisDirection().getStep()` in pitch with no yaw.
#[test]
#[ignore = "daily"]
fn a_frame_camera_turns_with_its_facing() {
    with_camera_game(|game, lp| {
        let mut view = |facing: u8| {
            let wire = 20 + u32::from(facing);
            admit_frame(game, lp, wire, frame([0; 3], facing));
            let view = camera_view(game, lp, wire as i32);
            (view.y_rot, view.x_rot)
        };
        assert_eq!(view(4), (90.0, 0.0));
        assert_eq!(view(2), (180.0, 0.0));
        assert_eq!(view(5), (270.0, 0.0));
        assert_eq!(view(1), (0.0, -90.0));
        assert_eq!(view(0), (0.0, 90.0));
    });
}

/// Minecraft 26.3: the real `Camera.alignWithEntity` (first person) on a real
/// sleeping `Villager` and `RemotePlayer` at each bed facing, recorded into
/// `.local` by `tools/test_camera_parity.py`: the view turns to the bed
/// (`toYRot() - 180`, pitch 0) and drops 0.15.
#[test]
#[ignore = "run by tools/test_camera_parity.py"]
fn a_spectated_sleeping_villager_shows_the_bed_view() {
    run_a_spectated_sleeping_villager_shows_the_bed_view();
}

pub(in crate::game::client_side) fn run_a_spectated_sleeping_villager_shows_the_bed_view() {
    use super::mob_camera_entity;
    use crate::game::client_side::replicas::LivePose;
    use mod_api::EntityId;
    use sunrise_client::camera::Camera;
    use sunrise_level::camera_math::CameraType;
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase, u128_to_uuid};

    let dir = std::path::PathBuf::from(
        std::env::var("SUNRISE_REMOTE_CAMERA_SLEEPING_DIR")
            .expect("run through tools/test_camera_parity.py, which records the witness"),
    );
    let cases = std::fs::read_to_string(dir.join("cases.jsonl")).unwrap_or_else(|err| {
        panic!(
            "failed to read {} (run through tools/test_camera_parity.py): {err}",
            dir.join("cases.jsonl").display()
        )
    });
    let vanilla = std::fs::read_to_string(dir.join("vanilla.txt")).unwrap_or_else(|err| {
        panic!(
            "failed to read {} (run through tools/test_camera_parity.py): {err}",
            dir.join("vanilla.txt").display()
        )
    });
    let frames: Vec<&str> = vanilla
        .lines()
        .filter(|l| l.starts_with("frame "))
        .collect();
    let root = std::env::var_os("SUNRISE_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/sunrise-client")
                .join(sunrise_core::VANILLA_VERSION)
        });
    let types = sunrise_sim::mobs::MobTypes::load(&root).unwrap();
    let player_kind = crate::game::perspective::player_type(&root).expect("player mob type");
    let bits = |v: &serde_json::Value| u64::from_str_radix(v.as_str().unwrap(), 16).unwrap();
    let mut checked = 0;
    for (case, frame) in cases.lines().zip(&frames) {
        let case: serde_json::Value = serde_json::from_str(case).unwrap();
        let ops = case["ops"].as_array().unwrap();
        let s = &ops[0][1];
        let f = |v: &serde_json::Value| f32::from_bits(bits(v) as u32);
        let d = |v: &serde_json::Value| f64::from_bits(bits(v));
        let v3 = |v: &serde_json::Value| Vec3::new(d(&v[0]), d(&v[1]), d(&v[2]));
        let is_player = s["kind"] == "remote_player";
        let (id, kind) = if is_player {
            ("minecraft:player", player_kind.clone())
        } else {
            (
                "minecraft:villager",
                std::sync::Arc::new(types.types["minecraft:villager"].clone()),
            )
        };
        let mut base = EntityBase::new(
            EntityId::new(1).unwrap(),
            kind.type_key,
            u128_to_uuid(1),
            v3(&s["pos"]),
            DEFAULT_MAX_AIR,
        );
        base.pitch = f(&s["xr"]);
        let mut pose = LivePose::new(v3(&s["pos"]), 0.0, 0.0);
        pose.old_pos = v3(&s["prev"]);
        pose.old_pitch = f(&s["xro"]);
        pose.head_yaw = f(&s["yr"]);
        pose.old_head_yaw = f(&s["yro"]);
        let mut mob = sunrise_sim::mobs::Mob::remote(kind, 0.0);
        if is_player {
            mob.extra.avatar_pose = sunrise_sim::pose::Pose::Sleeping;
        }
        // Convert the witness's bed facing (`Direction.get2DDataValue`) to the mob's stored facing.
        mob.extra.ints[1] = [2, 3, 1, 4][case["bed"][3].as_u64().unwrap() as usize];
        let synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&mob, None);
        let entity = mob_camera_entity(&mob, &base, synced.read(), &pose, (1.0, 4.0));
        let mut camera = Camera::default();
        camera.tick(Some(entity.eye_height), 1.0);
        camera.align_with_entity(&entity, f(&ops[2][1]), CameraType::FirstPerson, |_, _| None);
        let q = camera.rotation;
        let got = format!(
            "frame {:016x} {:016x} {:016x} {:08x} {:08x} {:08x} {:08x} {:08x} {:08x}",
            camera.position[0].to_bits(),
            camera.position[1].to_bits(),
            camera.position[2].to_bits(),
            camera.x_rot.to_bits(),
            camera.y_rot.to_bits(),
            q.x.to_bits(),
            q.y.to_bits(),
            q.z.to_bits(),
            q.w.to_bits(),
        );
        let want: Vec<&str> = frame.split(' ').take(10).collect();
        assert_eq!(
            got,
            want.join(" "),
            "{id} bed {} case {checked}",
            case["bed"][3]
        );
        checked += 1;
    }
    assert_eq!(checked, 40);
}

#[test]
#[ignore = "daily"]
fn a_server_camera_follows_a_tracked_display() {
    use crate::game::text_displays::Shows;
    with_camera_game(|game, lp| {
        let at = Vec3::new(3.0, 70.0, -4.0);
        let key = game.admit_object_replica(
            lp,
            42,
            vt::TEXT_DISPLAY,
            at,
            [90.0, 15.0],
            Aabb::new(at, at),
        );
        game.admit_display(key, Shows::Text);
        let view = camera_view(game, lp, 42);
        assert_eq!(view.position, [3.0, 70.0, -4.0]);
        assert_eq!(view.previous, [3.0, 70.0, -4.0]);
        assert_eq!((view.y_rot_o, view.y_rot), (90.0, 90.0));
        assert_eq!((view.x_rot_o, view.x_rot), (15.0, 15.0));
        assert_eq!(view.eye_height, 0.0);
        assert!(view.living.is_none());
    });
}
