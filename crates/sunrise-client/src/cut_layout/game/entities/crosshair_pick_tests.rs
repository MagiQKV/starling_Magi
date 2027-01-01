//! Crosshair targeting parity tests (#32 TNT/falling blocks, #34 root-vehicle exclusion) against vanilla 26.3.
use mod_api::CrosshairTarget;
use serde_json::Value;
use std::sync::Arc;
use sunrise_client::level_loading::Reason;
use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt;
use sunrise_items::items::ItemStack;
use sunrise_level::camera_math::CameraType;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::{
    buf::pack_degrees,
    connection::{Connection, Pipe},
    entity_data::Value as EntityDataValue,
    packets::{
        configuration::{RegistryTags, TagEntry, UpdateTags},
        play::{self, Clientbound as C, SpawnInfo},
    },
};
use sunrise_sim::first_person_sim::Hand;
use sunrise_sim::{
    mobs::Mob,
    motion::PlayerMotion,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::FamilyBody,
        key::EntityKey,
        occupant::ClientOccupant,
    },
};
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_client_gameplay::game::client_side::native_client_session::tests::finish_login,
    sunrise_client_gameplay::game::client_side::remote_client::session_state::RemoteDimensionEntry,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
    sunrise_gameplay_common::game::FallingBlock, sunrise_gameplay_common::game::InteractTarget,
    sunrise_gameplay_common::game::commands_common::Target,
    sunrise_gameplay_common::game::in_own_process,
    sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycle,
    sunrise_gameplay_common::game::tnt_common::PrimedTnt,
};

fn crosshair_witness() -> Value {
    let path = std::env::var("SUNRISE_CROSSHAIR_PICK_WITNESS")
        .expect("run through tools/test_crosshair_pick_parity.py, which records the witness");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "failed to read SUNRISE_CROSSHAIR_PICK_WITNESS={path} (run through tools/test_crosshair_pick_parity.py): {err}"
        )
    });
    serde_json::from_str(&raw).expect("valid 26.3 crosshair pick witness")
}

fn hex_f32(v: &Value) -> u32 {
    u32::from_str_radix(v.as_str().unwrap(), 16).unwrap()
}

fn hex_f64(v: &Value) -> u64 {
    u64::from_str_radix(v.as_str().unwrap(), 16).unwrap()
}

fn vec3_from_bits(v: &Value) -> [f64; 3] {
    [
        f64::from_bits(hex_f64(&v[0])),
        f64::from_bits(hex_f64(&v[1])),
        f64::from_bits(hex_f64(&v[2])),
    ]
}

fn vec3_bits_expected(v: &Value) -> [u64; 3] {
    [hex_f64(&v[0]), hex_f64(&v[1]), hex_f64(&v[2])]
}

fn face_from_name(name: &str) -> [i32; 3] {
    match name {
        "DOWN" => [0, -1, 0],
        "UP" => [0, 1, 0],
        "NORTH" => [0, 0, -1],
        "SOUTH" => [0, 0, 1],
        "WEST" => [-1, 0, 0],
        "EAST" => [1, 0, 0],
        other => panic!("unexpected block face {other}"),
    }
}

fn entity_type_id(game: &sunrise_client_gameplay::game::ClientGame<'_>, kind: &str) -> i32 {
    game.client
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id(kind)
        .unwrap_or_else(|| panic!("missing entity type {kind}"))
}

#[must_use]
fn setup_remote_overworld(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    player_id: i32,
    player_pos: [f64; 3],
) -> Pipe {
    game.native_lifecycle = NativeLifecycle::default();
    let (client, server) = Pipe::pair();
    game.connect_local(lp, client, "CrosshairPickTest").unwrap();
    let spawn = SpawnInfo {
        dimension_type: 0,
        dimension: "minecraft:overworld".into(),
        seed: 0,
        game_type: 0,
        previous_game_type: None,
        debug: false,
        flat: true,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    };
    // handleLogin knows the player's id before ClientLevel.addEntity admits its replica.
    game.client.remote.as_mut().unwrap().entity_id = player_id;
    game.enter_remote_dimension(lp, &spawn, RemoteDimensionEntry::Login, Reason::Other);
    let remote = game.client.remote.as_mut().unwrap();
    remote.logged_in = true;
    remote.view_distance = 8;
    remote.level_load.finish();
    game.client.title.0 = None;
    let pos = Vec3::new(player_pos[0], player_pos[1], player_pos[2]);
    lp.common
        .pl
        .player
        .set_live(PlayerMotion::new(game.motion, pos));
    game.previous_position = pos;
    game.client.camera_type = CameraType::FirstPerson;
    game.client.settings.fov = 70.0;
    game.client.settings.render_distance = 8;
    server
}

fn fixture_entity_uuid(id: i32) -> u128 {
    // The wire ID can be negative; the independent fixture UUID only needs to be unique.
    u128::from(id.cast_unsigned()) + 1000
}

fn add_entity_with_data(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    id: i32,
    kind: &str,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    data: i32,
) {
    let uuid = fixture_entity_uuid(id);
    let kind_id = entity_type_id(game, kind);
    let y = pack_degrees(yaw);
    let p = pack_degrees(pitch);
    game.handle_packet(
        lp,
        C::AddEntity(play::AddEntity {
            id,
            uuid,
            kind: kind_id,
            position,
            velocity: [0.0; 3],
            pitch: p,
            yaw: y,
            head_yaw: y,
            data,
        }),
    )
    .unwrap();
}

fn sync_interaction_size(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    id: i32,
    width: f32,
    height: f32,
) {
    game.handle_packet(
        lp,
        C::SetEntityData(play::SetEntityData {
            id,
            values: vec![
                (8, 3, EntityDataValue::Float(width)),
                (9, 3, EntityDataValue::Float(height)),
            ],
        }),
    )
    .unwrap();
}

fn ensure_chunk(
    _game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    cx: i32,
    cz: i32,
) {
    if !lp.common.lv.world.chunks.contains_key(&(cx, cz)) {
        lp.common
            .lv
            .world
            .chunks
            .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
    }
}

fn pin_entity_pose(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    player_id: i32,
    id: i32,
    pos_arr: [f64; 3],
    yaw: f32,
    pitch: f32,
) {
    let pos = Vec3::new(pos_arr[0], pos_arr[1], pos_arr[2]);
    if id == player_id {
        if let Some(p) = lp.common.pl.player.as_mut() {
            p.position = pos;
        }
        game.previous_position = pos;
        return;
    }
    let uid = id as u32;
    if let Some(key) = game.client.replicas.key_by_wire_i32(id) {
        let mut edit = game.client.replica_store.edit();
        let _ = edit.set_position(ClientOccupant(key), pos);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_rotation(yaw, pitch);
        }
        edit.flush();
        if let Some(live) = game.client.replicas.live_pose_mut(key) {
            (live.old_pos, live.old_yaw, live.old_pitch) = (pos, yaw, pitch);
            (live.head_yaw, live.old_head_yaw) = (yaw, yaw);
        }
        let bodies = &mut lp.common.lv.bodies;
        if let Some(m) = bodies.mobs.get_mut(key) {
            m.head_yaw = yaw;
        }
        if let Some(a) = bodies.armor_stands.get_mut(key) {
            a.previous = pos;
            (a.previous_yaw, a.previous_pitch) = (yaw, pitch);
        }
        if let Some(b) = bodies.boats.get_mut(key) {
            (b.previous, b.yaw, b.previous_yaw, b.pitch) = (pos, yaw, yaw, pitch);
        }
        if let Some(c) = bodies.carts.get_mut(key) {
            c.previous = pos;
            (c.yaw, c.previous_yaw, c.pitch, c.previous_pitch) = (yaw, yaw, pitch, pitch);
        }
        if let Some(t) = bodies.tnts.get_mut(key) {
            (t.previous, t.rotation) = (pos, [yaw, pitch]);
        }
        if let Some(f) = bodies.falling.get_mut(key) {
            (f.previous, f.rotation) = (pos, [yaw, pitch]);
        }
        if let Some(p) = bodies.projectiles.get_mut(key) {
            (p.previous, p.yaw, p.pitch) = (pos, yaw, pitch);
        }
    }
    if let Some(inter) = game.client.interactions.get_mut(&id) {
        (inter.position, inter.previous) = (pos, pos);
        (
            inter.yaw,
            inter.previous_yaw,
            inter.pitch,
            inter.previous_pitch,
        ) = (yaw, yaw, pitch, pitch);
    }
    if let Some((_, d)) = lp
        .common
        .lv
        .bodies
        .dragons
        .iter_mut()
        .find(|(_, d)| d.id == uid)
    {
        (d.position, d.previous, d.yaw, d.previous_yaw) = (pos, pos, yaw, yaw);
    }
}

fn replay_witness_case(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    tc: &Value,
) -> Pipe {
    let player_id = tc["player_id"].as_i64().unwrap() as i32;
    let camera_id = tc["camera_id"].as_i64().unwrap() as i32;
    let entities = tc["entities"].as_array().unwrap();
    let player_entry = entities
        .iter()
        .find(|e| e["id"].as_i64().unwrap() as i32 == player_id)
        .unwrap();
    let player_pos = vec3_from_bits(&player_entry["pos_bits"]);

    let server = setup_remote_overworld(game, lp, player_id, player_pos);
    for (cx, cz) in [(0, 0), (-1, 0), (0, -1), (-1, -1)] {
        ensure_chunk(game, lp, cx, cz);
    }
    for b in tc["blocks"].as_array().unwrap() {
        let pos = b["pos"].as_array().unwrap();
        let x = pos[0].as_i64().unwrap() as i32;
        let y = pos[1].as_i64().unwrap() as i32;
        let z = pos[2].as_i64().unwrap() as i32;
        ensure_chunk(game, lp, x >> 4, z >> 4);
        let state = game
            .pack
            .assets
            .registry
            .default_state(b["block"].as_str().unwrap())
            .unwrap();
        lp.common.lv.world.set(x, y, z, state).unwrap();
    }

    for e in entities {
        let id = e["id"].as_i64().unwrap() as i32;
        if id == player_id {
            continue;
        }
        let kind = e["kind"].as_str().unwrap();
        let pos = vec3_from_bits(&e["pos_bits"]);
        let yaw = f32::from_bits(hex_f32(&e["yRot_bits"]));
        let pitch = f32::from_bits(hex_f32(&e["xRot_bits"]));
        let data = if kind == "minecraft:falling_block" {
            let block_name = e["block_state"].as_str().unwrap();
            game.pack
                .assets
                .registry
                .default_state(block_name)
                .unwrap()
                .0 as i32
        } else {
            e["data"].as_i64().unwrap() as i32
        };
        add_entity_with_data(game, lp, id, kind, pos, yaw, pitch, data);
        if kind == "minecraft:interaction" {
            sync_interaction_size(game, lp, id, 1.0, 1.0);
        }
    }

    for ride in tc["rides"].as_array().unwrap() {
        let vehicle = ride["vehicle"].as_i64().unwrap() as i32;
        let passengers: Vec<i32> = ride["passengers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_i64().unwrap() as i32)
            .collect();
        game.handle_packet(
            lp,
            C::SetPassengers(play::SetPassengers {
                vehicle,
                passengers,
            }),
        )
        .unwrap();
    }

    if camera_id != player_id {
        game.handle_packet(
            lp,
            C::GameEvent(play::GameEvent {
                event: 3,
                param: 3.0,
            }),
        )
        .unwrap();
        game.handle_packet(lp, C::SetCamera(play::SetCamera { camera_id }))
            .unwrap();
    }

    // Pin exact witness positions and unquantized float rotations after SetPassengers.
    for e in entities {
        let id = e["id"].as_i64().unwrap() as i32;
        let pos = vec3_from_bits(&e["pos_bits"]);
        let yaw = f32::from_bits(hex_f32(&e["yRot_bits"]));
        let pitch = f32::from_bits(hex_f32(&e["xRot_bits"]));
        pin_entity_pose(game, lp, player_id, id, pos, yaw, pitch);
        if id != player_id {
            game.entity_section_moved_id(lp, id as u32);
        }
    }

    if let Some(moves) = tc.get("moves").and_then(Value::as_array) {
        for mv in moves {
            let id = mv["id"].as_i64().unwrap() as i32;
            let pos = vec3_from_bits(&mv["pos_bits"]);
            pin_entity_pose(game, lp, player_id, id, pos, 0.0, 0.0);
            game.entity_section_moved_id(lp, id as u32);
        }
    }

    if let Some(modes) = tc.get("player_modes").and_then(Value::as_object) {
        for (id_str, mode_val) in modes {
            let id: i32 = id_str.parse().unwrap();
            let mode = mode_val.as_i64().unwrap() as i32;
            let uuid = fixture_entity_uuid(id);
            game.handle_packet(
                lp,
                C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                    actions: 1 | 4,
                    entries: vec![play::PlayerInfo {
                        uuid,
                        name: Some(format!("Remote{id}")),
                        game_mode: Some(mode),
                        ..Default::default()
                    }],
                }),
            )
            .unwrap();
        }
    }

    if let Some(healths) = tc.get("dragon_health").and_then(Value::as_object) {
        for (id_str, bits) in healths {
            let id: i32 = id_str.parse().unwrap();
            let health = f32::from_bits(hex_f32(bits));
            game.handle_packet(
                lp,
                C::SetEntityData(play::SetEntityData {
                    id,
                    values: vec![(9, 3, EntityDataValue::Float(health))],
                }),
            )
            .unwrap();
        }
    }

    if let Some(parts) = tc.get("dragon_parts").and_then(Value::as_array)
        && let Some((_, d)) = lp.common.lv.bodies.dragons.iter_mut().next()
    {
        for part in parts {
            let index = part["index"].as_u64().unwrap() as usize;
            let p = vec3_from_bits(&part["pos_bits"]);
            let v = Vec3::new(p[0], p[1], p[2]);
            d.parts[index].0 = v;
            d.parts[index].1 = v;
        }
    }

    if let Some(item_id) = tc.get("main_hand_item").and_then(Value::as_str) {
        lp.common.pl.inventory[0] = Some(ItemStack::new(item_id, 1));
        lp.common.pl.selected = 0;
    }

    let cam_pos = vec3_from_bits(&tc["camera_pos_bits"]);
    let cam_yaw = f32::from_bits(hex_f32(&tc["camera_yRot_bits"]));
    let cam_pitch = f32::from_bits(hex_f32(&tc["camera_xRot_bits"]));
    pin_entity_pose(game, lp, player_id, camera_id, cam_pos, cam_yaw, cam_pitch);
    if let Some(prev) = tc.get("camera_prev_pos_bits") {
        let prev = vec3_from_bits(prev);
        let prev_v = Vec3::new(prev[0], prev[1], prev[2]);
        if camera_id == player_id {
            game.previous_position = prev_v;
        } else {
            let uid = camera_id as u32;
            if let Some(key) = game.client.replicas.key_by_wire_i32(camera_id)
                && lp.common.lv.bodies.mobs.get(key).is_some()
                && let Some(live) = game.client.replicas.live_pose_mut(key)
            {
                live.old_pos = prev_v;
            }
            if let Some((_, d)) = lp
                .common
                .lv
                .bodies
                .dragons
                .iter_mut()
                .find(|(_, d)| d.id == uid)
            {
                d.previous = prev_v;
            }
        }
    }
    if camera_id == player_id {
        lp.common.pl.yaw = cam_yaw;
        lp.common.pl.pitch = cam_pitch;
    }

    let partial_tick = tc
        .get("partial_tick_bits")
        .map_or(1.0_f32, |v| f32::from_bits(hex_f32(v)));
    lp.common.pl.block_reach = f64::from_bits(hex_f64(&tc["block_reach_bits"]));
    lp.common.pl.entity_reach = f64::from_bits(hex_f64(&tc["entity_reach_bits"]));
    game.refresh_client_pick(lp, partial_tick);
    server
}

fn check_case_hit(
    game: &sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    tc: &Value,
    failures: &mut Vec<String>,
) {
    let name = tc["name"].as_str().unwrap();
    let hit = &tc["hit"];
    let want_type = hit["type"].as_str().unwrap();
    let want_loc_bits = vec3_bits_expected(&hit["location_bits"]);
    let target = game.crosshair_target(lp);

    match want_type {
        "ENTITY" => {
            let want_id = hit["entity_id"].as_i64().unwrap() as i32;
            match target {
                Some(CrosshairTarget::Entity { entity, point }) => {
                    if entity.wire_id() != want_id {
                        failures.push(format!(
                            "{name}: crosshair entity id {} != vanilla {want_id}",
                            entity.wire_id()
                        ));
                    }
                    let got_bits = point.map(f64::to_bits);
                    if got_bits != want_loc_bits {
                        failures.push(format!(
                            "{name}: entity hit location {:016x?} ({point:?}) != vanilla {:016x?} ({:?})",
                            got_bits,
                            want_loc_bits,
                            want_loc_bits.map(f64::from_bits)
                        ));
                    }
                }
                other => failures.push(format!(
                    "{name}: crosshair_target {other:?} != vanilla ENTITY {want_id}"
                )),
            }
            if game.crosshair_entity_id(lp) != Some(want_id) {
                failures.push(format!(
                    "{name}: crosshair_entity_id {:?} != Some({want_id})",
                    game.crosshair_entity_id(lp)
                ));
            }
            if !game.entity_targeted(lp) {
                failures.push(format!(
                    "{name}: entity_targeted() was false for ENTITY {want_id}"
                ));
            }
            if game.spectator_click_target(lp) != Some(want_id) {
                failures.push(format!(
                    "{name}: spectator_click_target {:?} != Some({want_id})",
                    game.spectator_click_target(lp)
                ));
            }
        }
        "BLOCK" => {
            let bp = hit["block_pos"].as_array().unwrap();
            let want_pos = [
                bp[0].as_i64().unwrap() as i32,
                bp[1].as_i64().unwrap() as i32,
                bp[2].as_i64().unwrap() as i32,
            ];
            let want_face = face_from_name(hit["block_face"].as_str().unwrap());
            let want_inside = hit["inside"].as_bool().unwrap();
            match target {
                Some(CrosshairTarget::Block { pos, hit: bh, .. }) => {
                    let got_pos = [pos.x, pos.y, pos.z];
                    if got_pos != want_pos || bh.face != want_face || bh.inside != want_inside {
                        failures.push(format!(
                            "{name}: block hit ({got_pos:?}, {:?}, {}) != vanilla ({want_pos:?}, {want_face:?}, {want_inside})",
                            bh.face, bh.inside
                        ));
                    }
                    let got_bits = bh.point.map(f64::to_bits);
                    if got_bits != want_loc_bits {
                        failures.push(format!(
                            "{name}: block hit location {:016x?} ({:?}) != vanilla {:016x?} ({:?})",
                            got_bits,
                            bh.point,
                            want_loc_bits,
                            want_loc_bits.map(f64::from_bits)
                        ));
                    }
                }
                other => failures.push(format!(
                    "{name}: crosshair_target {other:?} != vanilla BLOCK {want_pos:?}"
                )),
            }
            if game.crosshair_entity_id(lp).is_some() {
                failures.push(format!(
                    "{name}: crosshair_entity_id {:?} != None for BLOCK",
                    game.crosshair_entity_id(lp)
                ));
            }
            if game.entity_targeted(lp) {
                failures.push(format!("{name}: entity_targeted() was true for BLOCK"));
            }
            if game.spectator_click_target(lp).is_some() {
                failures.push(format!(
                    "{name}: spectator_click_target {:?} != None for BLOCK",
                    game.spectator_click_target(lp)
                ));
            }
        }
        "MISS" => {
            if target.is_some() {
                failures.push(format!(
                    "{name}: crosshair_target {target:?} != vanilla MISS"
                ));
            }
            if game.crosshair_entity_id(lp).is_some() {
                failures.push(format!(
                    "{name}: crosshair_entity_id {:?} != None for MISS",
                    game.crosshair_entity_id(lp)
                ));
            }
            if game.entity_targeted(lp) {
                failures.push(format!("{name}: entity_targeted() was true for MISS"));
            }
            if game.spectator_click_target(lp).is_some() {
                failures.push(format!(
                    "{name}: spectator_click_target {:?} != None for MISS",
                    game.spectator_click_target(lp)
                ));
            }
        }
        other => panic!("unexpected hit type {other}"),
    }
}

/// Parity #32: primed TNT and falling blocks are pickable by the crosshair with exact 26.3 geometry.
#[test]
#[ignore = "daily"]
fn primed_tnt_and_falling_blocks_match_26_3_witness() {
    run_primed_tnt_and_falling_blocks_match_26_3_witness();
}

pub(crate) fn run_primed_tnt_and_falling_blocks_match_26_3_witness() {
    in_own_process(
        "cut_layout::game::client_side::crosshair_pick_tests::primed_tnt_and_falling_blocks_match_26_3_witness",
        || {
            let witness = crosshair_witness();
            let traits = &witness["entity_traits"];
            for key in ["tnt", "falling_block"] {
                assert_eq!(traits[key]["is_pickable"].as_bool(), Some(true), "{key}");
                assert_eq!(
                    traits[key]["can_be_picked_from_inside"].as_bool(),
                    Some(true),
                    "{key}"
                );
                assert_eq!(
                    traits[key]["has_pick_result"].as_bool(),
                    Some(false),
                    "{key}"
                );
                assert_eq!(
                    traits[key]["interact_result"].as_str(),
                    Some("Pass"),
                    "{key}"
                );
                assert_eq!(hex_f32(&traits[key]["pick_radius_bits"]), 0, "{key}");
            }

            let cases = witness["tnt_and_falling"].as_array().unwrap();
            assert_eq!(cases.len(), 18);
            let mut failures = Vec::new();

            for tc in cases {
                let name = tc["name"].as_str().unwrap();
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                    let _server = replay_witness_case(game, lp, tc);
                    check_case_hit(game, lp, tc, &mut failures);

                    if tc["hit"]["type"].as_str() == Some("ENTITY") {
                        let hit_id = tc["hit"]["entity_id"].as_i64().unwrap() as i32;
                        let hit_kind = tc["entities"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|e| e["id"].as_i64().unwrap() as i32 == hit_id)
                            .unwrap()["kind"]
                            .as_str()
                            .unwrap();
                        if matches!(hit_kind, "minecraft:tnt" | "minecraft:falling_block") {
                            if game.pick_entity_hit(lp) != Some(None) {
                                failures.push(format!(
                                    "{name}: pick_entity_hit {:?} != Some(None) for {hit_kind}",
                                    game.pick_entity_hit(lp)
                                ));
                            }
                            if !game.within_entity_range(lp, hit_id) {
                                failures.push(format!(
                                    "{name}: within_entity_range({hit_id}) was false for {hit_kind}"
                                ));
                            }
                            let swings_before = lp.common.pl.swings_started;
                            let consumed = game.remote_use_entity(lp, Hand::Main);
                            if consumed || lp.common.pl.swings_started != swings_before {
                                failures.push(format!(
                                    "{name}: remote_use_entity must PASS without swinging for {hit_kind}"
                                ));
                            }
                        }
                    }
                })
                });
            }

            assert!(
                failures.is_empty(),
                "{} #32 TNT/falling-block crosshair mismatches against real 26.3:\n{}",
                failures.len(),
                failures.join("\n")
            );
        },
    );
}

/// Parity #34: same-root-vehicle exclusion follows the real vehicle chain across nested rides and all kinds.
#[test]
#[ignore = "daily"]
fn nested_ride_root_vehicle_exclusion_matches_26_3_witness() {
    run_nested_ride_root_vehicle_exclusion_matches_26_3_witness();
}

pub(crate) fn run_nested_ride_root_vehicle_exclusion_matches_26_3_witness() {
    in_own_process(
        "cut_layout::game::client_side::crosshair_pick_tests::nested_ride_root_vehicle_exclusion_matches_26_3_witness",
        || {
            let witness = crosshair_witness();
            let cases = witness["nested_rides"].as_array().unwrap();
            assert_eq!(cases.len(), 19);
            let mut failures = Vec::new();

            for tc in cases {
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let _server = replay_witness_case(game, lp, tc);
                        check_case_hit(game, lp, tc, &mut failures);
                    });
                });
            }

            assert!(
                failures.is_empty(),
                "{} #34 nested-ride crosshair mismatches against real 26.3:\n{}",
                failures.len(),
                failures.join("\n")
            );
        },
    );
}

/// Review parity: dragon wrapping IDs & tracking lifetime, spectator players, shulker bullet radius,
/// leash knots, section order, section moves, displaced camera, AttackRange, and strict reaches.
#[test]
#[ignore = "requires SUNRISE_CROSSHAIR_PICK_WITNESS"]
fn review_parity_cases_match_26_3_witness() {
    run_review_parity_cases_match_26_3_witness();
}

pub(crate) fn run_review_parity_cases_match_26_3_witness() {
    in_own_process(
        "cut_layout::game::client_side::crosshair_pick_tests::review_parity_cases_match_26_3_witness",
        || {
            let witness = crosshair_witness();
            let traits = &witness["entity_traits"];
            assert_eq!(
                traits["shulker_bullet"]["is_pickable"].as_bool(),
                Some(true)
            );
            assert_eq!(
                hex_f32(&traits["shulker_bullet"]["pick_radius_bits"]),
                1.0_f32.to_bits()
            );
            assert_eq!(traits["fireball"]["is_pickable"].as_bool(), Some(true));
            assert_eq!(
                hex_f32(&traits["fireball"]["pick_radius_bits"]),
                1.0_f32.to_bits()
            );
            assert_eq!(traits["arrow"]["is_pickable"].as_bool(), Some(false));
            assert_eq!(hex_f32(&traits["arrow"]["pick_radius_bits"]), 0);

            let cases = witness["review_parity"].as_array().unwrap();
            assert_eq!(cases.len(), 15);
            let mut failures = Vec::new();

            for tc in cases {
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let _server = replay_witness_case(game, lp, tc);
                        check_case_hit(game, lp, tc, &mut failures);
                    });
                });
            }

            assert!(
                failures.is_empty(),
                "{} review-parity crosshair mismatches against real 26.3:\n{}",
                failures.len(),
                failures.join("\n")
            );
        },
    );
}

/// Finding 14: middle-clicking TNT or a falling block sends PickItemFromEntity (never PickItemFromBlock),
/// separately from the server's Entity.getPickResult returning None.
#[test]
#[ignore = "daily"]
fn middle_click_sends_pick_item_from_entity_for_tnt_and_falling_block() {
    run_middle_click_sends_pick_item_from_entity_for_tnt_and_falling_block();
}

pub(crate) fn run_middle_click_sends_pick_item_from_entity_for_tnt_and_falling_block() {
    in_own_process(
        "cut_layout::game::client_side::crosshair_pick_tests::middle_click_sends_pick_item_from_entity_for_tnt_and_falling_block",
        || {
            for (id, kind) in [(10, "minecraft:tnt"), (20, "minecraft:falling_block")] {
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                    let server = setup_remote_overworld(game, lp, 1, [0.5, 64.0, 0.5]);
                    let mut conn = Connection::local(server);
                    conn.reader
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    finish_login(game, lp, &mut conn);
                    ensure_chunk(game, lp, 0, 0);
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    let sand = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:sand")
                        .unwrap();
                    lp.common.lv.world.set(0, 65, 4, stone).unwrap();
                    let data = if kind == "minecraft:falling_block" {
                        sand.0 as i32
                    } else {
                        0
                    };
                    add_entity_with_data(game, lp, id, kind, [0.5, 65.1, 2.5], 0.0, 0.0, data);
                    lp.common.pl.yaw = 0.0;
                    lp.common.pl.pitch = 0.0;
                    lp.common.pl.block_reach = 4.5;
                    lp.common.pl.entity_reach = 3.0;
                    game.refresh_client_pick(lp, 1.0);
                    assert_eq!(game.crosshair_entity_id(lp), Some(id));
                    assert!(
                        game.pick_result_of(lp, id).is_none(),
                        "{kind} has no server getPickResult"
                    );
                    game.test_remote_pick_click(lp);
                    game.send(lp, play::Serverbound::Punch(sunrise_protocol::packets::Empty));
                    let (pkt_id, body) = conn.recv().expect("PickItemFromEntity packet");
                    let decoded = play::Serverbound::decode(pkt_id, &body).unwrap();
                    assert!(
                        matches!(&decoded, play::Serverbound::PickItemFromEntity(p) if p.id == id),
                        "expected PickItemFromEntity({id}) for {kind}, got {decoded:?}"
                    );
                    let (pkt_id, body) = conn.recv().expect("play packet fence");
                    let decoded = play::Serverbound::decode(pkt_id, &body).unwrap();
                    assert!(
                        matches!(decoded, play::Serverbound::Punch(_)),
                        "expected the fence after the entity pick for {kind}, got {decoded:?}"
                    );
                });
                });
            }
        },
    );
}

/// Finding 4: synced `#minecraft:redirectable_projectile` tags make a flying arrow pickable with
/// 1.0 radius, and `AbstractArrow.isInGround` stops picking it once stuck.
#[test]
#[ignore = "daily"]
fn dynamic_redirectable_tag_controls_arrow_pick_and_in_ground_stops_it() {
    run_dynamic_redirectable_tag_controls_arrow_pick_and_in_ground_stops_it();
}

pub(crate) fn run_dynamic_redirectable_tag_controls_arrow_pick_and_in_ground_stops_it() {
    in_own_process(
        "cut_layout::game::client_side::crosshair_pick_tests::dynamic_redirectable_tag_controls_arrow_pick_and_in_ground_stops_it",
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                let _server = setup_remote_overworld(game, lp, 1, [0.5, 64.0, 0.5]);
                ensure_chunk(game, lp, 0, 0);
                // Place arrow 0.8 blocks off-axis so only 1.0 pick radius hits it.
                add_entity_with_data(game, lp, 40, "minecraft:arrow", [1.3, 65.5, 2.5], 0.0, 0.0, 0);
                lp.common.pl.yaw = 0.0;
                lp.common.pl.pitch = 0.0;
                lp.common.pl.block_reach = 4.5;
                lp.common.pl.entity_reach = 3.0;
                game.refresh_client_pick(lp, 1.0);
                assert_eq!(
                    game.crosshair_entity_id(lp),
                    None,
                    "default tags do not include arrow in #minecraft:redirectable_projectile"
                );
                let arrow_type = entity_type_id(game, "minecraft:arrow");
                // A real server syncs damage types in configuration; without them the tag update is refused.
                Arc::make_mut(&mut game.client.remote.as_mut().unwrap().registries).add(
                    sunrise_client_gameplay::game::client_side::remote_tags::built_in_damage_types(),
                );
                game.handle_packet(lp, C::UpdateTags(UpdateTags {
                    registries: vec![RegistryTags {
                        registry: "minecraft:entity_type".into(),
                        tags: vec![TagEntry {
                            name: "minecraft:redirectable_projectile".into(),
                            ids: vec![arrow_type],
                        }],
                    }],
                }))
                .unwrap();
                game.refresh_client_pick(lp, 1.0);
                assert_eq!(
                    game.crosshair_entity_id(lp),
                    Some(40),
                    "flying arrow in synced #minecraft:redirectable_projectile is picked with 1.0 radius"
                );
                game.handle_packet(lp, C::SetEntityData(play::SetEntityData {
                    id: 40,
                    values: vec![(10, 8, EntityDataValue::Bool(true))],
                }))
                .unwrap();
                game.refresh_client_pick(lp, 1.0);
                assert_eq!(
                    game.crosshair_entity_id(lp),
                    None,
                    "in-ground arrow is no longer pickable"
                );
            });
            });
        },
    );
}

type ServerGame<'a> = sunrise_gameplay::game::ServerGame<'a>;
type ServerTurn = sunrise_gameplay::game::server_side::ServerTurn;
type ClientGame<'a> = sunrise_client_gameplay::game::ClientGame<'a>;
type ClientTurn = sunrise_client_gameplay::game::ClientTurn;

fn server_scene(scene: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn)) {
    with_game(|game| {
        game.with_turn(|game, lp| {
            assert!(
                !game.side_uses_stored_pick(),
                "with_game exercises the unstored server pick path"
            );
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            lp.common.pl.block_reach = 4.5;
            lp.common.pl.entity_reach = 3.0;
            scene(game, lp);
        });
    });
}

fn place_server_player(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    pos: [f64; 3],
    yaw: f32,
    pitch: f32,
) {
    let v = Vec3::new(pos[0], pos[1], pos[2]);
    if let Some(p) = lp.common.pl.player.as_mut() {
        p.position = v;
    } else {
        let mut p = PlayerMotion::new(game.motion, v);
        p.entity_id = 1;
        game.hold_console_body(lp, Box::new(p));
    }
    game.previous_position = v;
    lp.common.pl.yaw = yaw;
    lp.common.pl.pitch = pitch;
}

fn server_base(id: u32, kind: mod_api::EntityTypeKey, at: Vec3) -> EntityBase {
    EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    )
}

fn admit_server_tnt(game: &mut ServerGame<'_>, lp: &mut ServerTurn, id: u32, at: Vec3) {
    let kind = mod_api::__private::entity_types::TNT;
    let tnt = PrimedTnt {
        size_answer: None,
        attachment_lifetime: Default::default(),
        rotation: [0.0, 0.0],
        no_gravity: false,
        previous: at,
        fuse: 80,
        ticks: 0,
        ground: Default::default(),
        fall_distance: 0.0,
        stuck: Vec3::ZERO,
        in_water: false,
        owner: None,
        guest: None,
        power: 4.0,
        used_portal: false,
        block_state: None,
    };
    let bounds = tnt.bounds_at(at);
    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        server_base(id, kind, at),
        ColdBase::new(),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.tnts.insert(key, tnt);
        },
    )
    .unwrap();
}

fn admit_server_falling(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    at: Vec3,
    start_pos: BlockPos,
) {
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    let body = FallingBlock {
        size_answer: None,
        attachment_lifetime: Default::default(),
        rotation: [0.0, 0.0],
        state,
        blocks_building: true,
        start_pos,
        previous: at,
        age: 0,
        no_gravity: false,
        portal: Default::default(),
        drop_item: false,
        fall_distance: 0.0,
        ground: Default::default(),
        fire_ticks: 0,
        stuck: Vec3::ZERO,
        damage: Default::default(),
        sync_delta: Default::default(),
        saved: None,
    };
    let base = server_base(id, mod_api::__private::entity_types::FALLING_BLOCK, at);
    game.admit_new_falling(lp, base, ColdBase::new(), body);
}

fn admit_server_mob(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    name: &str,
    at: Vec3,
) -> EntityKey {
    let kind = game.res.mob_types().get(name).unwrap().clone();
    let mob = Mob::new(kind, 0.0);
    let base = server_base(id, mob.kind.type_key, at);
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

fn seat_server_player(game: &mut ServerGame<'_>, lp: &mut ServerTurn, vehicle: u32) {
    assert!(game.start_riding_target(lp, Target::Player, Target::Mob(vehicle), true));
}

fn server_tnt_occludes_stone(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    place_server_player(game, lp, [0.5, 64.0, 0.5], 0.0, 0.0);
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(0, 65, 4, stone).unwrap();
    admit_server_tnt(game, lp, 10, Vec3::new(0.5, 65.1, 2.5));
    let hit = game
        .server_crosshair_entity_hit(lp)
        .expect("server TNT hit");
    assert_eq!(hit.id, 10, "singleplayer TNT crosshair_entity_id");
    assert!(!hit.pickable, "singleplayer TNT has no pick result");
    assert!(game.pick(lp).is_none(), "singleplayer TNT occludes stone");
    assert!(
        game.within_entity_range(lp, 10),
        "singleplayer TNT within_entity_range"
    );
}

fn server_falling_block_occludes_stone(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    place_server_player(game, lp, [0.5, 64.0, 0.5], 0.0, 0.0);
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(0, 65, 4, stone).unwrap();
    admit_server_falling(
        game,
        lp,
        20,
        Vec3::new(0.5, 65.1, 2.5),
        BlockPos::new(0, 65, 2),
    );
    let hit = game
        .server_crosshair_entity_hit(lp)
        .expect("server falling block hit");
    assert_eq!(hit.id, 20, "singleplayer falling block crosshair_entity_id");
    assert!(
        !hit.pickable,
        "singleplayer falling block has no pick result"
    );
    assert!(
        game.pick(lp).is_none(),
        "singleplayer falling block occludes stone"
    );
    assert!(
        game.within_entity_range(lp, 20),
        "singleplayer falling block within_entity_range"
    );
}

fn server_player_carrying_pig_excludes_it(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(0, 68, 0, stone).unwrap();
    place_server_player(game, lp, [0.5, 64.0, 0.5], 0.0, -90.0);
    admit_server_mob(game, lp, 150, "minecraft:pig", Vec3::new(0.5, 66.2, 0.5));
    let pig = game.entity(lp, 150).unwrap();
    let player = game.entity(lp, 1).unwrap();
    assert_eq!(game.entity_ride_player(lp, pig, player, true), Ok(()));
    assert!(
        game.server_crosshair_entity_hit(lp).is_none(),
        "pig riding unmounted player must be excluded"
    );
    assert_eq!(game.pick(lp).map(|h| h.pos), Some([0, 68, 0]));
}

fn server_rider_looks_through_co_passenger(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    admit_server_mob(game, lp, 130, "minecraft:camel", Vec3::new(0.5, 64.0, 0.5));
    admit_server_mob(game, lp, 131, "minecraft:husk", Vec3::new(0.5, 64.17, 1.0));
    assert!(game.try_mount_mob(lp, 131, 130));
    admit_server_tnt(game, lp, 201, Vec3::new(0.5, 65.3, 2.5));
    place_server_player(game, lp, [0.5, 64.17, 0.0], 0.0, 0.0);
    seat_server_player(game, lp, 130);
    place_server_player(game, lp, [0.5, 64.17, 0.0], 0.0, 0.0);
    assert_eq!(
        game.server_crosshair_entity_hit(lp).map(|h| h.id),
        Some(201),
        "unified unstored pick must pick TNT past camel co-passenger"
    );
}

fn server_horse_rider_picks_external_falling_block(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    admit_server_mob(game, lp, 110, "minecraft:horse", Vec3::new(0.5, 64.0, 0.5));
    admit_server_falling(
        game,
        lp,
        202,
        Vec3::new(0.5, 66.1, 2.9),
        BlockPos::new(0, 66, 2),
    );
    place_server_player(game, lp, [0.5, 65.0, 0.5], 0.0, 0.0);
    seat_server_player(game, lp, 110);
    place_server_player(game, lp, [0.5, 65.0, 0.5], 0.0, 0.0);
    assert_eq!(
        game.server_crosshair_entity_hit(lp).map(|h| h.id),
        Some(202),
        "horse rider must pick the external falling block"
    );
}

fn server_out_of_reach_tnt_occludes_chest(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    let chest = game
        .pack
        .assets
        .registry
        .default_state("minecraft:chest")
        .unwrap();
    place_server_player(game, lp, [0.5, 64.0, 0.5], 0.0, 0.0);
    lp.common.lv.world.set(0, 65, 4, chest).unwrap();
    admit_server_tnt(game, lp, 210, Vec3::new(0.5, 65.1, 4.19));
    assert!(game.server_crosshair_entity_hit(lp).is_none());
    assert!(
        game.pick(lp).is_none(),
        "out-of-reach TNT occluding chest must not fall back to chest on unstored pick()"
    );
}

fn server_block_at_exact_reach_fails(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    place_server_player(game, lp, [0.5, 64.0, 0.5], 0.0, 0.0);
    lp.common.lv.world.set(0, 65, 5, stone).unwrap();
    assert!(
        game.pick(lp).is_none(),
        "block at exact block_reach (4.5) must fail strict <"
    );
}

fn server_shield_keeps_zombie_health(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    what: &str,
    shield: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn),
) {
    place_server_player(game, lp, [0.5, 64.0, 0.5], 0.0, 0.0);
    let zombie = admit_server_mob(game, lp, 220, "minecraft:zombie", Vec3::new(0.5, 64.5, 2.8));
    let zombie_hp = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, zombie)
        .unwrap()
        .health();
    shield(game, lp);
    game.attack(lp);
    assert_eq!(
        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, zombie)
            .unwrap()
            .health(),
        zombie_hp,
        "{what} in front must shield zombie from melee attack"
    );
}

fn server_named_interaction_reaches_co_passenger(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    place_server_player(game, lp, [0.5, 64.0, 0.5], 0.0, 0.0);
    admit_server_mob(game, lp, 230, "minecraft:camel", Vec3::new(0.5, 64.0, 0.5));
    let villager = admit_server_mob(
        game,
        lp,
        231,
        "minecraft:villager",
        Vec3::new(0.5, 64.5, 1.0),
    );
    assert!(game.try_mount_mob(lp, 231, 230));
    seat_server_player(game, lp, 230);
    assert_eq!(
        game.mob_interaction_target(
            lp,
            Some(InteractTarget {
                id: 231,
                location: [0.0; 3],
            })
        ),
        Some(villager),
        "named interaction must reach a same-root co-passenger"
    );
}

fn client_scene(scene: impl FnOnce(&mut ClientGame<'_>, &mut ClientTurn)) {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let _server = setup_remote_overworld(game, lp, 1, [0.5, 64.0, 0.5]);
            ensure_chunk(game, lp, 0, 0);
            lp.common.pl.block_reach = 4.5;
            lp.common.pl.entity_reach = 3.0;
            scene(game, lp);
        });
    });
}

fn place_client_player(
    game: &mut ClientGame<'_>,
    lp: &mut ClientTurn,
    pos: [f64; 3],
    yaw: f32,
    pitch: f32,
) {
    pin_entity_pose(game, lp, 1, 1, pos, yaw, pitch);
    lp.common.pl.yaw = yaw;
    lp.common.pl.pitch = pitch;
}

fn place_client_entity(game: &mut ClientGame<'_>, lp: &mut ClientTurn, id: i32, pos: [f64; 3]) {
    pin_entity_pose(game, lp, 1, id, pos, 0.0, 0.0);
    game.entity_section_moved_id(lp, id as u32);
}

fn set_passengers(game: &mut ClientGame<'_>, lp: &mut ClientTurn, vehicle: i32, riders: &[i32]) {
    game.handle_packet(
        lp,
        C::SetPassengers(play::SetPassengers {
            vehicle,
            passengers: riders.to_vec(),
        }),
    )
    .unwrap();
}

fn add_client_falling(game: &mut ClientGame<'_>, lp: &mut ClientTurn, id: i32, at: [f64; 3]) {
    let sand = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    add_entity_with_data(
        game,
        lp,
        id,
        "minecraft:falling_block",
        at,
        0.0,
        0.0,
        sand.0 as i32,
    );
}

fn client_tnt_occludes_stone(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(0, 65, 4, stone).unwrap();
    add_entity_with_data(game, lp, 10, "minecraft:tnt", [0.5, 65.1, 2.5], 0.0, 0.0, 0);
    game.refresh_client_pick(lp, 1.0);
    assert_eq!(
        game.crosshair_entity_id(lp),
        Some(10),
        "client TNT crosshair_entity_id"
    );
    assert!(game.entity_targeted(lp), "client TNT entity_targeted");
    assert_eq!(
        game.spectator_click_target(lp),
        Some(10),
        "client TNT spectator_click_target"
    );
    assert_eq!(
        game.pick_entity_hit(lp),
        Some(None),
        "client TNT has no pick result"
    );
    assert!(
        game.within_entity_range(lp, 10),
        "client TNT within_entity_range"
    );
}

fn client_falling_block_occludes_stone(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(0, 65, 4, stone).unwrap();
    add_client_falling(game, lp, 20, [0.5, 65.1, 2.5]);
    game.refresh_client_pick(lp, 1.0);
    assert_eq!(
        game.crosshair_entity_id(lp),
        Some(20),
        "client falling block crosshair_entity_id"
    );
    assert!(
        game.entity_targeted(lp),
        "client falling block entity_targeted"
    );
    assert_eq!(
        game.spectator_click_target(lp),
        Some(20),
        "client falling block spectator_click_target"
    );
    assert_eq!(
        game.pick_entity_hit(lp),
        Some(None),
        "client falling block has no pick result"
    );
    assert!(
        game.within_entity_range(lp, 20),
        "client falling block within_entity_range"
    );
}

fn client_player_carrying_pig_excludes_it(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(0, 68, 0, stone).unwrap();
    add_entity_with_data(
        game,
        lp,
        150,
        "minecraft:pig",
        [0.5, 66.2, 0.5],
        0.0,
        0.0,
        0,
    );
    set_passengers(game, lp, 1, &[150]);
    place_client_player(game, lp, [0.5, 64.0, 0.5], 0.0, -90.0);
    place_client_entity(game, lp, 150, [0.5, 66.2, 0.5]);
    game.refresh_client_pick(lp, 1.0);
    assert_eq!(
        game.crosshair_entity_id(lp),
        None,
        "pig riding unmounted client player must be excluded"
    );
    assert!(
        !game.entity_targeted(lp),
        "pig riding unmounted client player must not be targeted"
    );
    assert_eq!(
        game.spectator_click_target(lp),
        None,
        "pig riding unmounted client player must not be spectator target"
    );
    assert_eq!(game.pick(lp).map(|h| h.pos), Some([0, 68, 0]));
}

fn client_rider_looks_through_co_passenger(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    add_entity_with_data(
        game,
        lp,
        130,
        "minecraft:camel",
        [0.5, 64.0, 0.5],
        0.0,
        0.0,
        0,
    );
    add_entity_with_data(
        game,
        lp,
        131,
        "minecraft:husk",
        [0.5, 64.17, 1.0],
        0.0,
        0.0,
        0,
    );
    add_entity_with_data(
        game,
        lp,
        201,
        "minecraft:tnt",
        [0.5, 65.3, 2.5],
        0.0,
        0.0,
        0,
    );
    set_passengers(game, lp, 130, &[1, 131]);
    place_client_entity(game, lp, 130, [0.5, 64.0, 0.5]);
    place_client_entity(game, lp, 131, [0.5, 64.17, 1.0]);
    place_client_entity(game, lp, 201, [0.5, 65.3, 2.5]);
    place_client_player(game, lp, [0.5, 64.17, 0.0], 0.0, 0.0);
    game.refresh_client_pick(lp, 1.0);
    assert_eq!(
        game.crosshair_entity_id(lp),
        Some(201),
        "client pick must pick TNT past camel co-passenger"
    );
    assert_eq!(
        game.spectator_click_target(lp),
        Some(201),
        "client spectator_click_target must pick TNT past camel co-passenger"
    );
    assert!(game.entity_targeted(lp));
}

fn client_horse_rider_skips_co_passenger_interaction(
    game: &mut ClientGame<'_>,
    lp: &mut ClientTurn,
) {
    add_entity_with_data(
        game,
        lp,
        110,
        "minecraft:horse",
        [0.5, 64.0, 0.5],
        0.0,
        0.0,
        0,
    );
    add_client_falling(game, lp, 202, [0.5, 66.1, 2.9]);
    add_entity_with_data(
        game,
        lp,
        113,
        "minecraft:interaction",
        [0.5, 66.1, 1.9],
        0.0,
        0.0,
        0,
    );
    sync_interaction_size(game, lp, 113, 1.0, 1.0);
    set_passengers(game, lp, 110, &[1, 113]);
    place_client_entity(game, lp, 110, [0.5, 64.0, 0.5]);
    place_client_entity(game, lp, 202, [0.5, 66.1, 2.9]);
    place_client_entity(game, lp, 113, [0.5, 66.1, 1.9]);
    place_client_player(game, lp, [0.5, 65.0, 0.5], 0.0, 0.0);
    game.refresh_client_pick(lp, 1.0);
    assert_eq!(
        game.crosshair_entity_id(lp),
        Some(202),
        "client horse co-passenger interaction must be excluded"
    );
    assert_eq!(
        game.spectator_click_target(lp),
        Some(202),
        "client spectator_click_target must skip co-passenger interaction"
    );
}

fn client_out_of_reach_tnt_occludes_chest(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    let chest = game
        .pack
        .assets
        .registry
        .default_state("minecraft:chest")
        .unwrap();
    lp.common.lv.world.set(0, 65, 4, chest).unwrap();
    add_entity_with_data(
        game,
        lp,
        210,
        "minecraft:tnt",
        [0.5, 65.1, 4.19],
        0.0,
        0.0,
        0,
    );
    game.refresh_client_pick(lp, 1.0);
    assert_eq!(game.crosshair_entity_id(lp), None);
    assert!(
        game.pick(lp).is_none(),
        "out-of-reach TNT occluding chest must not fall back to chest on client pick()"
    );
}

fn client_block_at_exact_reach_fails(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(0, 65, 5, stone).unwrap();
    game.refresh_client_pick(lp, 1.0);
    assert!(
        game.pick(lp).is_none(),
        "block at exact block_reach (4.5) must fail strict <"
    );
}

/// Parity #32 and #34: singleplayer/unstored pick paths share the unified pickable query and root exclusion.
#[test]
#[ignore = "daily"]
fn singleplayer_and_unstored_pick_share_unified_query_and_root_exclusion_26_3() {
    run_singleplayer_and_unstored_pick_share_unified_query_and_root_exclusion_26_3();
}

pub(crate) fn run_singleplayer_and_unstored_pick_share_unified_query_and_root_exclusion_26_3() {
    in_own_process(
        "cut_layout::game::client_side::crosshair_pick_tests::singleplayer_and_unstored_pick_share_unified_query_and_root_exclusion_26_3",
        || {
            server_scene(server_tnt_occludes_stone);
            server_scene(server_falling_block_occludes_stone);
            server_scene(server_player_carrying_pig_excludes_it);
            server_scene(server_rider_looks_through_co_passenger);
            server_scene(server_horse_rider_picks_external_falling_block);
            server_scene(server_out_of_reach_tnt_occludes_chest);
            server_scene(server_block_at_exact_reach_fails);
            server_scene(|game, lp| {
                server_shield_keeps_zombie_health(game, lp, "TNT", |game, lp| {
                    admit_server_tnt(game, lp, 221, Vec3::new(0.5, 65.1, 1.8));
                });
            });
            server_scene(|game, lp| {
                server_shield_keeps_zombie_health(game, lp, "falling block", |game, lp| {
                    admit_server_falling(
                        game,
                        lp,
                        222,
                        Vec3::new(0.5, 65.1, 1.8),
                        BlockPos::new(0, 65, 1),
                    );
                });
            });
            server_scene(server_named_interaction_reaches_co_passenger);

            client_scene(client_tnt_occludes_stone);
            client_scene(client_falling_block_occludes_stone);
            client_scene(client_player_carrying_pig_excludes_it);
            client_scene(client_rider_looks_through_co_passenger);
            client_scene(client_horse_rider_skips_co_passenger_interaction);
            client_scene(client_out_of_reach_tnt_occludes_chest);
            client_scene(client_block_at_exact_reach_fails);
        },
    );
}

const PICK_SHADOW: [f32; 2] = [271.5, -41.25];
const PICK_OWN: [f32; 2] = [123.5, 7.25];

fn pick_spawn(id: i32) -> [f64; 3] {
    [1.5 + f64::from(id % 8), 65.0, 1.5 + f64::from(id / 8 % 8)]
}

fn pick_ticked(id: i32) -> [f64; 3] {
    let [x, y, z] = pick_spawn(id);
    [x + 0.25, y + 0.5, z + 0.125]
}

fn pick_codec(id: i32) -> [f64; 3] {
    let [x, y, z] = pick_spawn(id);
    [x, y + 3.0, z]
}

fn pick_turn(id: i32) -> [f32; 2] {
    [10.0 + id as f32 * 0.5, -(id as f32) * 0.25]
}

/// Moves `id`'s ticked base away from its spawn, previous pose and codec base so each source is told apart.
fn diverge_pick_pose(game: &mut ClientGame<'_>, id: i32) -> EntityKey {
    let key = game
        .client
        .replicas
        .key_by_wire_i32(id)
        .unwrap_or_else(|| panic!("entity {id} has a replica"));
    let [x, y, z] = pick_ticked(id);
    let [yaw, pitch] = pick_turn(id);
    let mut edit = game.client.replica_store.edit();
    let _ = edit.set_position(ClientOccupant(key), Vec3::new(x, y, z));
    if let Some((mut actor, _)) = edit.turn_view(key) {
        actor.set_rotation(yaw, pitch);
    }
    edit.flush();
    let [cx, cy, cz] = pick_codec(id);
    let live = game
        .client
        .replicas
        .live_pose_mut(key)
        .unwrap_or_else(|| panic!("entity {id} has a live pose"));
    (live.old_pos, live.old_yaw, live.old_pitch) = (
        Vec3::new(x - 1.0, y, z - 1.0),
        PICK_SHADOW[0],
        PICK_SHADOW[1],
    );
    live.codec_base = Vec3::new(cx, cy, cz);
    key
}

/// Replaces `id`'s current bounds with `lo..lo + [0.75, 0.5, 0.25]` and returns their centre.
fn adjust_pick_bounds(game: &mut ClientGame<'_>, id: i32, lo: [f64; 3]) -> [f64; 3] {
    let key = game.client.replicas.key_by_wire_i32(id).unwrap();
    let hi = [lo[0] + 0.75, lo[1] + 0.5, lo[2] + 0.25];
    let mut edit = game.client.replica_store.edit();
    let _ = edit.set_bounds(
        ClientOccupant(key),
        0.75,
        0.5,
        0.25,
        sunrise_core::geometry::Aabb::new(
            Vec3::new(lo[0], lo[1], lo[2]),
            Vec3::new(hi[0], hi[1], hi[2]),
        ),
    );
    edit.flush();
    [lo[0] + 0.375, lo[1] + 0.25, lo[2] + 0.125]
}

fn assert_pick_pose(
    game: &ClientGame<'_>,
    lp: &ClientTurn,
    arm: &str,
    target: Target,
    position: Option<[f64; 3]>,
    rotation: [f32; 2],
) {
    let pose = game.client_pick_pose(lp, target);
    assert_eq!(
        (pose.position, pose.rotation),
        (position, rotation),
        "{arm}: {target:?}"
    );
}

/// W-31: every `Target` arm reads its pick pose from the ticked replica base or its arm's own source, never shadow, previous or rendered poses.
#[test]
#[ignore = "daily"]
fn pick_pose_matches_all_target_arms() {
    run_pick_pose_matches_all_target_arms();
}

pub(crate) fn run_pick_pose_matches_all_target_arms() {
    in_own_process(
        "cut_layout::game::client_side::crosshair_pick_tests::pick_pose_matches_all_target_arms",
        || client_scene(pick_pose_scene),
    );
}

#[allow(clippy::too_many_lines)]
fn pick_pose_scene(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    let base_turned: [(i32, &str, fn(u32) -> Target); 13] = [
        (20, "minecraft:pig", Target::Mob),
        (21, "minecraft:item", Target::Item),
        (22, "minecraft:experience_orb", Target::Orb),
        (23, "minecraft:arrow", Target::Projectile),
        (24, "minecraft:armor_stand", Target::Stand),
        (25, "minecraft:oak_boat", Target::Boat),
        (26, "minecraft:minecart", Target::Cart),
        (27, "minecraft:end_crystal", Target::Crystal),
        (28, "minecraft:ender_dragon", Target::Dragon),
        (37, "minecraft:lightning_bolt", Target::Bolt),
        (38, "minecraft:trident", Target::Trident),
        (39, "minecraft:eye_of_ender", Target::Eye),
        (59, "minecraft:fishing_bobber", Target::Hook),
    ];
    let saved_pitch: [(i32, &str, fn(u32) -> Target); 2] = [
        (52, "minecraft:evoker_fangs", Target::Fangs),
        (53, "minecraft:cushion", Target::Cushion),
    ];
    let own_turned: [(i32, &str, fn(u32) -> Target); 2] = [
        (55, "minecraft:tnt", Target::Tnt),
        (57, "minecraft:firework_rocket", Target::Rocket),
    ];
    for &(id, kind, _) in base_turned.iter().chain(&saved_pitch).chain(&own_turned) {
        let data = if kind == "minecraft:fishing_bobber" {
            1
        } else {
            0
        };
        add_entity_with_data(game, lp, id, kind, pick_spawn(id), 90.0, 30.0, data);
    }
    add_client_falling(game, lp, 56, pick_spawn(56));
    for (id, kind) in [
        (54, "minecraft:area_effect_cloud"),
        (58, "minecraft:ominous_item_spawner"),
        (60, "minecraft:leash_knot"),
        (61, "minecraft:interaction"),
    ] {
        add_entity_with_data(game, lp, id, kind, pick_spawn(id), 90.0, 30.0, 0);
    }
    for (offset, data) in (0..6).enumerate() {
        let id = 40 + offset as i32;
        add_entity_with_data(
            game,
            lp,
            id,
            "minecraft:item_frame",
            pick_spawn(id),
            0.0,
            0.0,
            data,
        );
    }
    for (offset, data) in [2, 3, 4, 5].into_iter().enumerate() {
        let id = 46 + offset as i32;
        add_entity_with_data(
            game,
            lp,
            id,
            "minecraft:painting",
            pick_spawn(id),
            0.0,
            0.0,
            data,
        );
    }

    let mut keys = std::collections::BTreeMap::new();
    for id in (20..=28).chain(37..=49).chain(52..=61) {
        keys.insert(id, diverge_pick_pose(game, id));
    }
    let bodies = &mut lp.common.lv.bodies;
    let far = Vec3::new(-300.0, 90.0, -300.0);
    let b = bodies.boats.get_mut(keys[&25]).expect("boat row");
    (b.yaw, b.pitch) = (PICK_SHADOW[0], PICK_SHADOW[1]);
    let c = bodies.carts.get_mut(keys[&26]).expect("cart row");
    (c.yaw, c.pitch) = (PICK_SHADOW[0], PICK_SHADOW[1]);
    let p = bodies.projectiles.get_mut(keys[&23]).expect("arrow row");
    (p.yaw, p.pitch) = (PICK_SHADOW[0], PICK_SHADOW[1]);
    let t = bodies.tridents.get_mut(keys[&38]).expect("trident row");
    (t.yaw, t.pitch) = (PICK_SHADOW[0], PICK_SHADOW[1]);
    let h = bodies.hooks.get_mut(keys[&59]).expect("hook row");
    (h.yaw, h.pitch) = (PICK_SHADOW[0], PICK_SHADOW[1]);
    let crystal = bodies.crystals.get_mut(keys[&27]).expect("crystal row");
    (crystal.position, crystal.rotation) = (far, PICK_SHADOW);
    let dragon = bodies.dragons.get_mut(keys[&28]).expect("dragon row");
    (dragon.position, dragon.yaw, dragon.pitch) = (far, PICK_SHADOW[0], PICK_SHADOW[1]);
    bodies.tnts.get_mut(keys[&55]).expect("tnt row").rotation = PICK_OWN;
    bodies
        .falling
        .get_mut(keys[&56])
        .expect("falling row")
        .rotation = PICK_OWN;
    bodies
        .rockets
        .get_mut(keys[&57])
        .expect("rocket row")
        .rotation = PICK_OWN;
    let frame_centres: Vec<[f64; 3]> = (0..6)
        .map(|k| adjust_pick_bounds(game, 40 + k, [2.0 + f64::from(k), 70.0, 9.0]))
        .collect();
    let painting_centres: Vec<[f64; 3]> = (0..4)
        .map(|k| adjust_pick_bounds(game, 46 + k, [2.0 + f64::from(k), 72.0, 11.0]))
        .collect();
    let interaction = game.client.interactions.get_mut(&61).expect("interaction");
    (interaction.position, interaction.yaw, interaction.pitch) =
        (Vec3::new(5.5, 66.0, 6.5), 45.0, 15.0);
    let player = lp.common.pl.player.as_mut().expect("local player");
    (player.position, player.yaw, player.pitch) = (Vec3::new(0.5, 64.0, 0.5), 200.0, 5.0);
    (lp.common.pl.yaw, lp.common.pl.pitch) = (37.5, -12.25);

    assert_pick_pose(
        game,
        lp,
        "local feet, turn rotation",
        Target::Player,
        Some([0.5, 64.0, 0.5]),
        [37.5, -12.25],
    );
    assert_pick_pose(game, lp, "guest", Target::Guest(0), None, [0.0; 2]);
    for &(id, _, target) in &base_turned {
        assert_pick_pose(
            game,
            lp,
            "ticked base and base rotation",
            target(id as u32),
            Some(pick_ticked(id)),
            pick_turn(id),
        );
    }
    for &(id, _, target) in &saved_pitch {
        assert_pick_pose(
            game,
            lp,
            "base yaw and missing saved pitch",
            target(id as u32),
            Some(pick_ticked(id)),
            [pick_turn(id)[0], 0.0],
        );
    }
    for &(id, _, target) in &own_turned {
        assert_pick_pose(
            game,
            lp,
            "base position and body rotation",
            target(id as u32),
            Some(pick_ticked(id)),
            PICK_OWN,
        );
    }
    assert_pick_pose(
        game,
        lp,
        "falling block body rotation",
        Target::Falling(56),
        Some(pick_ticked(56)),
        PICK_OWN,
    );
    assert_pick_pose(
        game,
        lp,
        "cloud missing saved rotation",
        Target::Cloud(54),
        Some(pick_ticked(54)),
        [0.0; 2],
    );
    assert_pick_pose(
        game,
        lp,
        "spawner missing raw",
        Target::Spawner(58),
        Some(pick_ticked(58)),
        [0.0; 2],
    );
    let frame_rotations = [
        [0.0, 90.0],
        [0.0, -90.0],
        [180.0, 0.0],
        [0.0, 0.0],
        [90.0, 0.0],
        [270.0, 0.0],
    ];
    for (k, rotation) in frame_rotations.into_iter().enumerate() {
        assert_pick_pose(
            game,
            lp,
            "frame adjusted bounds centre and facing",
            Target::Frame(40 + k as u32),
            Some(frame_centres[k]),
            rotation,
        );
    }
    for (k, yaw) in [180.0, 0.0, 90.0, 270.0].into_iter().enumerate() {
        assert_pick_pose(
            game,
            lp,
            "painting adjusted bounds centre and facing",
            Target::Painting(46 + k as u32),
            Some(painting_centres[k]),
            [yaw, 0.0],
        );
    }
    for (part, id) in [(0usize, 29u32), (7, 36)] {
        let p = lp.common.lv.bodies.dragons.get(keys[&28]).unwrap().parts[part].0;
        assert_pick_pose(
            game,
            lp,
            "live dragon part",
            Target::DragonPart(id),
            Some([p.x, p.y, p.z]),
            [0.0; 2],
        );
    }
    assert_pick_pose(
        game,
        lp,
        "dragon part index out of range",
        Target::DragonPart(37),
        None,
        [0.0; 2],
    );
    assert_pick_pose(
        game,
        lp,
        "knot tracked codec position",
        Target::Knot(60),
        Some(pick_codec(60)),
        [0.0; 2],
    );
    assert_pick_pose(
        game,
        lp,
        "interaction current pose",
        Target::Other(61),
        Some([5.5, 66.0, 6.5]),
        [45.0, 15.0],
    );
    assert_pick_pose(
        game,
        lp,
        "other tracked",
        Target::Other(20),
        Some(pick_codec(20)),
        pick_turn(20),
    );
    assert_pick_pose(
        game,
        lp,
        "hook tracked only",
        Target::Hook(20),
        Some(pick_codec(20)),
        pick_turn(20),
    );
    assert_pick_pose(
        game,
        lp,
        "local key excluded",
        Target::Other(1),
        None,
        [0.0; 2],
    );
    assert_pick_pose(
        game,
        lp,
        "row of another family",
        Target::Boat(20),
        None,
        [0.0; 2],
    );
    assert_pick_pose(game, lp, "missing body", Target::Item(999), None, [0.0; 2]);
    assert_pick_pose(
        game,
        lp,
        "missing general row",
        Target::General(999),
        None,
        [0.0; 2],
    );

    lp.common
        .lv
        .bodies
        .ominous_spawners
        .get_mut(keys[&58])
        .expect("spawner row")
        .raw = Some(Box::new(sunrise_core::nbt::Tag::compound([(
        "Rotation",
        sunrise_sim::save::floats(&[33.0, -12.0]),
    )])));
    assert_pick_pose(
        game,
        lp,
        "spawner raw rotation",
        Target::Spawner(58),
        Some(pick_ticked(58)),
        [33.0, -12.0],
    );

    game.handle_packet(
        lp,
        C::SetEntityData(play::SetEntityData {
            id: 28,
            values: vec![(9, 3, EntityDataValue::Float(0.0))],
        }),
    )
    .unwrap();
    assert_pick_pose(
        game,
        lp,
        "dying dragon has no parts",
        Target::DragonPart(29),
        None,
        [0.0; 2],
    );

    lp.common
        .lv
        .bodies
        .item_frames
        .get_mut(keys[&43])
        .expect("frame row")
        .facing = 4;
    lp.common
        .lv
        .bodies
        .paintings
        .get_mut(keys[&46])
        .expect("painting row")
        .facing = 3;
    assert_pick_pose(
        game,
        lp,
        "frame metadata-only facing change",
        Target::Frame(43),
        Some(frame_centres[3]),
        [90.0, 0.0],
    );
    assert_pick_pose(
        game,
        lp,
        "painting metadata-only facing change",
        Target::Painting(46),
        Some(painting_centres[0]),
        [270.0, 0.0],
    );

    game.handle_packet(
        lp,
        C::RemoveEntities(play::RemoveEntities { ids: vec![21] }),
    )
    .unwrap();
    assert_pick_pose(game, lp, "despawned item", Target::Item(21), None, [0.0; 2]);
    let rebound = [9.5, 66.0, 9.5];
    add_entity_with_data(game, lp, 21, "minecraft:tnt", rebound, 0.0, 0.0, 0);
    assert_pick_pose(
        game,
        lp,
        "id rebound to another family",
        Target::Item(21),
        None,
        [0.0; 2],
    );
    assert_pick_pose(
        game,
        lp,
        "rebound id reads its new row",
        Target::Tnt(21),
        Some(rebound),
        [0.0; 2],
    );

    let remote = game.client.remote.take();
    assert_pick_pose(
        game,
        lp,
        "knot without remote",
        Target::Knot(60),
        None,
        [0.0; 2],
    );
    assert_pick_pose(
        game,
        lp,
        "other without remote",
        Target::Other(20),
        None,
        [0.0; 2],
    );
    assert_pick_pose(
        game,
        lp,
        "tracked hook without remote",
        Target::Hook(20),
        None,
        [0.0; 2],
    );
    assert_pick_pose(
        game,
        lp,
        "placed hook without remote",
        Target::Hook(59),
        Some(pick_ticked(59)),
        [0.0; 2],
    );
    assert_pick_pose(
        game,
        lp,
        "mob without remote",
        Target::Mob(20),
        Some(pick_ticked(20)),
        pick_turn(20),
    );
    game.client.remote = remote;

    lp.common.pl.player.clear();
    assert_pick_pose(
        game,
        lp,
        "player turn without feet",
        Target::Player,
        None,
        [37.5, -12.25],
    );
}

const SAVED_TURN: [f32; 2] = [301.25, 17.5];
const REBIND_TURN: [f32; 2] = [123.5, 7.25];
const REBIND_AT: [f64; 3] = [9.5, 66.0, 9.5];

/// A body's saved rotation, not the live base turn, is its pick pose's rotation.
#[test]
#[ignore = "daily"]
fn pick_pose_uses_saved_rotation_over_live_turn() {
    in_own_process(
        "cut_layout::game::client_side::crosshair_pick_tests::pick_pose_uses_saved_rotation_over_live_turn",
        || client_scene(saved_rotation_scene),
    );
}

fn saved_rotation_scene(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    for (id, kind) in [
        (55, "minecraft:tnt"),
        (57, "minecraft:firework_rocket"),
        (58, "minecraft:ominous_item_spawner"),
    ] {
        add_entity_with_data(game, lp, id, kind, pick_spawn(id), 90.0, 30.0, 0);
    }
    add_client_falling(game, lp, 56, pick_spawn(56));
    let mut keys = std::collections::BTreeMap::new();
    for id in 55..=58 {
        keys.insert(id, diverge_pick_pose(game, id));
    }
    for id in 55..=58 {
        let live = game
            .client
            .replica_store
            .view()
            .base(keys[&id])
            .map(|b| [b.yaw, b.pitch]);
        assert_eq!(
            live,
            Some(pick_turn(id)),
            "live turn of {id} differs from the saved one"
        );
    }
    let bodies = &mut lp.common.lv.bodies;
    bodies.tnts.get_mut(keys[&55]).expect("tnt row").rotation = SAVED_TURN;
    bodies
        .falling
        .get_mut(keys[&56])
        .expect("falling row")
        .rotation = SAVED_TURN;
    bodies
        .rockets
        .get_mut(keys[&57])
        .expect("rocket row")
        .rotation = SAVED_TURN;
    bodies
        .ominous_spawners
        .get_mut(keys[&58])
        .expect("spawner row")
        .raw = Some(Box::new(sunrise_core::nbt::Tag::compound([(
        "Rotation",
        sunrise_sim::save::floats(&[33.0, -12.0]),
    )])));
    for (id, target, rotation) in [
        (55, Target::Tnt(55), SAVED_TURN),
        (56, Target::Falling(56), SAVED_TURN),
        (57, Target::Rocket(57), SAVED_TURN),
        (58, Target::Spawner(58), [33.0, -12.0]),
    ] {
        assert_pick_pose(
            game,
            lp,
            "saved rotation over live turn",
            target,
            Some(pick_ticked(id)),
            rotation,
        );
    }
    lp.common
        .lv
        .bodies
        .ominous_spawners
        .get_mut(keys[&58])
        .expect("spawner row")
        .raw = None;
    assert_pick_pose(
        game,
        lp,
        "spawner without a saved rotation",
        Target::Spawner(58),
        Some(pick_ticked(58)),
        [0.0; 2],
    );
}

/// A wire id reused by a new replica key resolves to the new row, never the stale one.
#[test]
#[ignore = "daily"]
fn pick_pose_follows_a_reused_wire_id_to_its_new_key() {
    in_own_process(
        "cut_layout::game::client_side::crosshair_pick_tests::pick_pose_follows_a_reused_wire_id_to_its_new_key",
        || client_scene(rebind_scene),
    );
}

fn rebind_scene(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    add_entity_with_data(game, lp, 20, "minecraft:pig", pick_spawn(20), 0.0, 0.0, 0);
    let stale = diverge_pick_pose(game, 20);
    assert_pick_pose(
        game,
        lp,
        "first pig",
        Target::Mob(20),
        Some(pick_ticked(20)),
        pick_turn(20),
    );
    game.handle_packet(
        lp,
        C::RemoveEntities(play::RemoveEntities { ids: vec![20] }),
    )
    .unwrap();
    assert_pick_pose(game, lp, "despawned pig", Target::Mob(20), None, [0.0; 2]);
    add_entity_with_data(game, lp, 20, "minecraft:pig", REBIND_AT, 0.0, 0.0, 0);
    let fresh = game
        .client
        .replicas
        .key_by_wire_i32(20)
        .expect("the reused id has a replica");
    assert_ne!(fresh, stale, "a reused wire id takes a new key");
    assert!(lp.common.lv.bodies.mobs.get(stale).is_none());
    pin_entity_pose(game, lp, 1, 20, REBIND_AT, REBIND_TURN[0], REBIND_TURN[1]);
    assert_pick_pose(
        game,
        lp,
        "reused id reads its new row",
        Target::Mob(20),
        Some(REBIND_AT),
        REBIND_TURN,
    );
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::pick_entity_common::PickEntityCommonGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
