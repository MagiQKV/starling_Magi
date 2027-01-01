//! `entity_size` on a client's copies of server entities, with packets by their wire form.
use crate::game::client_side::{
    entity_sizes_client::tests::white_outline,
    native_client_session::tests::{finish_login, logged_client},
    native_entity_refs::tests::{run_fresh_cases, with_game_role_client},
};
use mod_api::{EntityId, EntitySizeEvent, Hooks, Host, Pose};
use std::sync::{Arc, Mutex};
use sunrise_gameplay_common::game::{
    execution_role::ExecutionRole, native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
};
use sunrise_sim::store::key::EntityKey;

/// Runs each test in a fresh child process because resource loading mutates process-wide tables.
fn in_fresh_process(test: &str) -> bool {
    run_fresh_cases(
        &format!("{}::{test}", module_path!().split_once("::").unwrap().1),
        "SUNRISE_TEST_CLIENT_COPY_SIZE",
        &[test],
    )
}

/// Recorded `(entity, pose, old_size, new_size)` calls and size/constructing event order.
#[derive(Default)]
struct Seen {
    sizes: Vec<(u32, Pose, [f32; 3], [f32; 3])>,
    order: Vec<String>,
}

/// Records every call, and doubles the width and height.
struct Log(Arc<Mutex<Seen>>);

#[mod_api::__subscriptions]
impl Hooks for Log {
    fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
        let mut seen = self.0.lock().unwrap();
        let id = event.entity.id().get();
        seen.sizes
            .push((id, event.pose, event.old_size, *event.size));
        seen.order.push(format!("size {id}"));
        event.size[0] *= 2.0;
        event.size[1] *= 2.0;
    }
    fn entity_constructing(
        &self,
        _: mod_api::HostSide<'_>,
        event: &mut mod_api::EntityConstructingEvent,
    ) {
        let kind = event.kind.to_string();
        self.0
            .lock()
            .unwrap()
            .order
            .push(format!("constructing {kind}"));
    }
}

/// Runs a loopback client with `Log` listening and an empty origin chunk loaded.
fn with_loopback_client(
    test: impl FnOnce(&mut crate::game::ClientGame<'_>, &mut crate::game::ClientTurn, &Mutex<Seen>),
) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mods = vec![mod_api::ModEntry::new("log", Box::new(Log(seen.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        let root = crate::prepared_test_root::prepared_root(&[]);
        with_game_role_client(root, ExecutionRole::Client, |game| {
            game.with_here(|game, lp| {
                let mut server =
                    sunrise_protocol::connection::Connection::local(logged_client(game, lp));
                server
                    .reader
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                finish_login(game, lp, &mut server);
                game.common.native_lifecycle.begin_open(None);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                test(game, lp, &seen);
            });
        });
    });
}

fn deliver(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    packet: sunrise_protocol::packets::play::Clientbound,
) {
    use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
    let body = packet.encode();
    let mut reader = Reader::new(&body);
    let id = reader.varint().unwrap();
    game.handle_packet(lp, Clientbound::decode(id, reader.rest()).unwrap())
        .unwrap();
}

fn add_entity(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    id: i32,
    kind: &str,
    position: [f64; 3],
) {
    use sunrise_protocol::packets::play::{AddEntity, Clientbound};
    let kind = game
        .client
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id(kind)
        .unwrap();
    deliver(
        game,
        lp,
        Clientbound::AddEntity(AddEntity {
            id,
            uuid: id as u128,
            kind,
            position,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }),
    );
}

fn entity_data(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    id: i32,
    values: Vec<(u8, i32, sunrise_protocol::entity_data::Value)>,
) {
    use sunrise_protocol::packets::play::{Clientbound, SetEntityData};
    deliver(
        game,
        lp,
        Clientbound::SetEntityData(SetEntityData { id, values }),
    );
}

fn scale(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    id: i32,
    base: f64,
) {
    use sunrise_protocol::packets::play::{AttributeSnapshot, Clientbound, UpdateAttributes};
    let attribute = game
        .motion
        .attributes()
        .id("minecraft:scale")
        .unwrap()
        .registry_id();
    deliver(
        game,
        lp,
        Clientbound::UpdateAttributes(UpdateAttributes {
            id,
            values: vec![AttributeSnapshot {
                attribute,
                base,
                modifiers: Vec::new(),
            }],
        }),
    );
}

/// The replica key of the client copy `id`, which the test has added.
fn copy_key(game: &crate::game::ClientGame<'_>, id: i32) -> EntityKey {
    game.client
        .replicas
        .key_by_wire(EntityId::new(id as u32).unwrap())
        .unwrap()
}

/// The listener's answer for `size`: width and height doubled.
fn doubled([width, height, eye]: [f32; 3]) -> [f32; 3] {
    [width * 2.0, height * 2.0, eye]
}

/// NeoForge fires `EntityEvent.Size` before `EntityConstructing` on new client copies.
#[test]
#[ignore = "daily"]
fn a_client_copy_is_sized_before_entity_constructing() {
    if in_fresh_process("a_client_copy_is_sized_before_entity_constructing") {
        return;
    }
    with_loopback_client(|game, lp, seen| {
        add_entity(game, lp, 31, "minecraft:cow", [8.5, 70.0, 8.5]);
        add_entity(game, lp, 32, "minecraft:minecart", [4.5, 70.0, 4.5]);
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.order,
            [
                "size 31",
                "constructing minecraft:cow",
                "size 32",
                "constructing minecraft:minecart",
            ]
        );
        // EntityType.COW: 0.9 by 1.4, its eyes at 1.3; MINECART: 0.98 by 0.7, eyes 0.595.
        let (cow, cart) = ([0.9, 1.4, 1.3], [0.98, 0.7, 0.595]);
        assert_eq!(
            seen.sizes,
            [
                (31, Pose::Standing, cow, cow),
                (32, Pose::Standing, cart, cart),
            ]
        );
    });
}

/// `DATA_POSE` sizes a client villager regardless of bed packet order and deduplicates repeats.
#[test]
#[ignore = "daily"]
fn a_client_copy_is_sized_by_its_synched_pose_not_its_bed() {
    use sunrise_protocol::entity_data::{Value, serializer};
    if in_fresh_process("a_client_copy_is_sized_by_its_synched_pose_not_its_bed") {
        return;
    }
    // EntityType.VILLAGER (0.6x1.95, eye 1.62) and LivingEntity.SLEEPING_DIMENSIONS (0.2 cube).
    let (standing, sleeping) = ([0.6, 1.95, 1.62], [0.2_f32; 3]);
    let pose = |id| (6, serializer::POSE, Value::Id(id));
    let bed = |at: Option<[i32; 3]>| (14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(at));
    with_loopback_client(|game, lp, seen| {
        for (id, bed_first) in [(66, true), (67, false)] {
            add_entity(game, lp, id, "minecraft:villager", [8.5, 70.0, 8.5]);
            let calls = |seen: &Mutex<Seen>| {
                let seen = seen.lock().unwrap();
                let calls = seen.sizes.iter().filter(|call| call.0 == id as u32);
                calls.copied().collect::<Vec<_>>()
            };
            let mut expected = vec![(id as u32, Pose::Standing, standing, standing)];
            if bed_first {
                entity_data(game, lp, id, vec![bed(Some([8, 70, 8]))]);
                // The bed moves it but doesn't size it.
                assert_eq!(calls(seen), expected, "bed first");
                entity_data(game, lp, id, vec![pose(2)]);
            } else {
                entity_data(game, lp, id, vec![pose(2)]);
                entity_data(game, lp, id, vec![bed(Some([8, 70, 8]))]);
            }
            expected.push((id as u32, Pose::Sleeping, doubled(standing), sleeping));
            assert_eq!(calls(seen), expected, "asleep, bed first {bed_first}");
            // The same pose again: no new size, no new call.
            entity_data(game, lp, id, vec![pose(2)]);
            assert_eq!(calls(seen), expected, "asleep, same pose again");
            let m = lp.common.lv.bodies.mobs.get(copy_key(game, id)).unwrap();
            assert_eq!((m.width(), m.height()), (0.4, 0.4));
            // Waking: the pose stands it up, before or after the bed is cleared.
            if bed_first {
                entity_data(game, lp, id, vec![bed(None)]);
                assert_eq!(calls(seen), expected, "bed cleared first");
                entity_data(game, lp, id, vec![pose(0)]);
            } else {
                entity_data(game, lp, id, vec![pose(0)]);
                entity_data(game, lp, id, vec![bed(None)]);
            }
            expected.push((id as u32, Pose::Standing, doubled(sleeping), standing));
            assert_eq!(calls(seen), expected, "awake, bed first {bed_first}");
        }
    });
}

/// Dirty `minecraft:scale` updates coalesce until the entity's client tick and resize box + outline.
#[test]
#[ignore = "daily"]
fn a_client_copy_takes_a_new_scale_at_its_tick() {
    if in_fresh_process("a_client_copy_takes_a_new_scale_at_its_tick") {
        return;
    }
    with_loopback_client(|game, lp, seen| {
        let at = [8.5, 70.0, 8.5];
        add_entity(game, lp, 31, "minecraft:cow", at);
        let cow = [0.9, 1.4, 1.3];
        scale(game, lp, 31, 1.5);
        scale(game, lp, 31, 2.0);
        assert_eq!(
            seen.lock().unwrap().sizes.len(),
            1,
            "no call before the tick"
        );
        game.tick_remote_entities(lp, true);
        let scaled = [0.9_f32 * 2.0, 1.4_f32 * 2.0, 1.3_f32 * 2.0];
        assert_eq!(
            seen.lock().unwrap().sizes,
            [
                (31, Pose::Standing, cow, cow),
                (31, Pose::Standing, doubled(cow), scaled),
            ]
        );
        game.tick_remote_entities(lp, true);
        assert_eq!(seen.lock().unwrap().sizes.len(), 2, "the answer holds");
        let [width, height, _] = doubled(scaled);
        let key = copy_key(game, 31);
        let p = game.client.replica_store.base(key).unwrap().position();
        let half = f64::from(width) / 2.0;
        let min = [p.x - half, p.y, p.z - half];
        let max = [p.x + half, p.y + f64::from(height), p.z + half];
        let b = game.client.replica_store.bounds(key).unwrap();
        let (lo, hi) = (b.min_position(), b.max_position());
        assert_eq!(([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]), (min, max));
        assert_eq!(white_outline(game, lp), (min, max));
    });
}

/// `Shulker.onPeekAmountChange` refreshes dimensions on every lid step on the client.
#[test]
#[ignore = "daily"]
fn a_floor_shulkers_client_copy_asks_as_its_lid_moves() {
    use sunrise_protocol::entity_data::{Value, serializer};
    if in_fresh_process("a_floor_shulkers_client_copy_asks_as_its_lid_moves") {
        return;
    }
    with_loopback_client(|game, lp, seen| {
        add_entity(game, lp, 51, "minecraft:shulker", [8.5, 70.0, 8.5]);
        // Shulker.DATA_ATTACH_FACE_ID down, then DATA_PEEK_ID wide open.
        entity_data(
            game,
            lp,
            51,
            vec![
                (16, serializer::DIRECTION, Value::Id(0)),
                (17, serializer::BYTE, Value::Byte(100)),
            ],
        );
        let mut heights = Vec::new();
        for _ in 0..4 {
            let before = seen.lock().unwrap().sizes.len();
            game.tick_remote_entities(lp, true);
            let seen = seen.lock().unwrap();
            assert_eq!(seen.sizes.len(), before + 1, "one call per lid move");
            let (_, pose, _, vanilla) = *seen.sizes.last().unwrap();
            assert_eq!(pose, Pose::Standing);
            let m = lp.common.lv.bodies.mobs.get(copy_key(game, 51)).unwrap();
            assert_eq!(m.vanilla_dims(), vanilla);
            assert_eq!(m.height(), vanilla[1] * 2.0, "the lid's answer is applied");
            heights.push(vanilla[1]);
        }
        // Shulker.getDefaultDimensions: 1 + the lid's opening, rising.
        assert!(heights.windows(2).all(|h| h[0] < h[1]), "{heights:?}");
    });
}

/// Non-mob client copies (minecart, armor stand, display) apply `entity_size` to box, outline, and pick.
#[test]
#[ignore = "daily"]
fn client_copies_of_other_kinds_ask_and_take_the_answer() {
    use sunrise_protocol::entity_data::{Value, serializer};
    if in_fresh_process("client_copies_of_other_kinds_ask_and_take_the_answer") {
        return;
    }
    with_loopback_client(|game, lp, seen| {
        let at = [8.5, 70.0, 8.5];
        add_entity(game, lp, 32, "minecraft:minecart", at);
        add_entity(game, lp, 41, "minecraft:armor_stand", [2.5, 70.0, 2.5]);
        add_entity(game, lp, 61, "minecraft:block_display", [4.5, 70.0, 4.5]);
        // MINECART (0.98x0.7, eye 0.595), ARMOR_STAND (0.5x1.975, eye 1.7775), BLOCK_DISPLAY (0).
        let (cart, stand) = ([0.98, 0.7, 0.595], [0.5, 1.975, 1.7775]);
        // ArmorStand small flag halves dimensions to BABY_DIMENSIONS (eye 0.9875).
        entity_data(game, lp, 41, vec![(15, serializer::BYTE, Value::Byte(1))]);
        assert_eq!(
            seen.lock().unwrap().sizes,
            [
                (32, Pose::Standing, cart, cart),
                (41, Pose::Standing, stand, stand),
                (61, Pose::Standing, [0.0; 3], [0.0; 3]),
                (41, Pose::Standing, doubled(stand), [0.25, 0.9875, 0.9875]),
            ]
        );
        let [width, height, _] = doubled(cart);
        let half = f64::from(width / 2.0);
        let min = [at[0] - half, at[1], at[2] - half];
        let max = [at[0] + half, at[1] + f64::from(height), at[2] + half];
        let entity = game.entity(lp, 32).unwrap();
        assert_eq!(game.entity_bounding_box(lp, entity), Some([min, max]));
        // Only the cart and the armor stand show an outline: keep the cart's.
        let stands: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .armor_stands
            .iter()
            .map(|(k, _)| k)
            .collect();
        for key in stands {
            lp.common.lv.bodies.armor_stands.remove(key);
        }
        assert_eq!(white_outline(game, lp), (min, max));
        // Aimed above vanilla cart height (70.7) into the doubled box so crosshair hits it.
        game.client.title.0 = None;
        lp.common
            .pl
            .player
            .set_live(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                sunrise_core::geometry::Vec3::new(5.5, 69.5, 8.5),
            ));
        (
            lp.common.pl.yaw,
            lp.common.pl.pitch,
            lp.common.pl.entity_reach,
        ) = (-90.0, 0.0, 3.0);
        game.refresh_client_pick(lp, 1.0);
        assert!(matches!(
            game.crosshair_target(lp),
            Some(mod_api::CrosshairTarget::Entity { entity: hit, .. }) if hit == entity
        ));
    });
}
