//! Falling blocks on a running client, and through the storage lifecycle both games share.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use sunrise_client_gameplay::game::{ClientGame, ClientTurn};
use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_gameplay::game::{ServerGame, server_side::ServerTurn};
use sunrise_gameplay_common::game::{Dim, FallingBlock, commands_common::Target};
use sunrise_mod_runtime::attachments::{
    AttachmentRegistration, AttachmentType, Attachments, HasAttachmentLifetime, Holder,
    index::AttachmentIndex,
};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

static VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "falling_lifetime",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync_codec: None,
};

fn falling_body(state: sunrise_world::registry::BlockStateId, at: [f64; 3]) -> FallingBlock {
    let pos = Vec3::new(at[0], at[1], at[2]);
    FallingBlock {
        size_answer: None,
        ground: Default::default(),
        fire_ticks: 0,
        sync_delta: sunrise_sim::store::entity_store::SyncBits::EMPTY,
        attachment_lifetime: Default::default(),
        rotation: [0.0; 2],
        state,
        blocks_building: true,
        start_pos: BlockPos::new(
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        ),
        previous: pos,
        age: 0,
        no_gravity: false,
        portal: Default::default(),
        drop_item: false,
        fall_distance: 0.0,
        stuck: Vec3::ZERO,
        damage: Default::default(),
        saved: None,
    }
}

fn seed(game: &mut ServerGame<'_>, lp: &mut ServerTurn, entries: &[(u32, [f64; 3])]) {
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    for &(id, at) in entries {
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mod_api::__private::entity_types::FALLING_BLOCK,
            [0, 0, 0, id as i32],
            Vec3::new(at[0], at[1], at[2]),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_falling(lp, base, ColdBase::new(), falling_body(state, at));
    }
}

fn seed_replica(
    game: &mut ClientGame<'_>,
    lp: &mut ClientTurn,
    entries: &[(u32, [f64; 3])],
) -> Vec<EntityKey> {
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    entries
        .iter()
        .map(|&(id, at)| {
            let body = falling_body(state, at);
            let pos = Vec3::new(at[0], at[1], at[2]);
            let key = game.admit_object_replica(
                lp,
                id,
                mod_api::__private::entity_types::FALLING_BLOCK,
                pos,
                [0.0, 0.0],
                body.bounds_at(pos),
            );
            lp.common.lv.bodies.falling.insert(key, body);
            key
        })
        .collect()
}

fn seed_remote(game: &mut ClientGame<'_>, entries: &[(u32, [f64; 3])]) {
    game.with_here(|game, lp| {
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        for &(id, at) in entries {
            assert!(game.spawn_remote_projectile(
                lp,
                "minecraft:falling_block",
                &sunrise_protocol::packets::play::AddEntity {
                    id: id as i32,
                    uuid: u128::from(id),
                    kind: 0,
                    position: at,
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: state.0 as i32,
                },
                (0.0, 0.0),
            ));
        }
    })
}

fn ids(lp: &ServerTurn) -> Vec<u32> {
    let lv = &lp.common.lv;
    let mut ids: Vec<u32> = lv
        .bodies
        .falling
        .iter()
        .map(|(key, _)| lv.store.base(key).unwrap().id.get())
        .collect();
    ids.sort_unstable();
    ids
}

fn replica_ids(game: &ClientGame<'_>, lp: &ClientTurn) -> Vec<u32> {
    let mut ids: Vec<u32> = lp
        .common
        .lv
        .bodies
        .falling
        .iter()
        .map(|(key, _)| game.client.replica_store.view().base(key).unwrap().id.get())
        .collect();
    ids.sort_unstable();
    ids
}

fn replica_base(game: &ClientGame<'_>, key: EntityKey) -> EntityBase {
    *game.client.replica_store.view().base(key).unwrap()
}

#[derive(Default)]
struct Registrations {
    values: Attachments,
    index: Arc<Mutex<AttachmentIndex<mod_api::EntityRef>>>,
    known: HashMap<u32, AttachmentRegistration>,
}

impl Registrations {
    fn observe(&mut self, epoch: mod_api::WorldEpoch, lp: &mut ServerTurn) {
        let lv = &mut *lp.common.lv;
        for (key, owner) in lv.bodies.falling.iter_mut() {
            let id = lv.store.base(key).unwrap().id.get();
            match self.known.get(&id) {
                Some(original) => {
                    let current = owner
                        .attachment_lifetime()
                        .registration()
                        .expect("known owner lost its registration");
                    assert!(
                        original.same_registration(&current),
                        "owner {id} changed registration"
                    );
                }
                None => {
                    VALUE
                        .set(&mut self.values, Holder::Entity(id), id as i32)
                        .unwrap();
                    owner.attachment_lifetime().bind(
                        &mut self.values,
                        &self.index,
                        mod_api::EntityRef::new(
                            epoch,
                            mod_api::EntityId::new(id).unwrap(),
                            mod_api::Incarnation::ENTITY,
                        ),
                    );
                    self.known
                        .insert(id, owner.attachment_lifetime().registration().unwrap());
                }
            }
        }
    }
}

#[test]
#[ignore = "daily"]
fn falling_client_tick_commits_state_without_detaching_its_owner() {
    sunrise_client_gameplay::game::native_entity_refs::tests::with_game_role_client(
        crate::prepared_test_root::prepared_root(&[]),
        sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
        |game| {
            game.with_here(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                let falling_key = seed_replica(game, lp, &[(71, [0.5, 70.0, 0.5])])[0];
                let holder = mod_api::EntityRef::new(
                    game.native_lifecycle.epoch().unwrap(),
                    mod_api::EntityId::new(71).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );
                let index = Arc::new(Mutex::new(AttachmentIndex::default()));
                let mut values = Attachments::default();
                VALUE.set(&mut values, Holder::Entity(71), 10).unwrap();
                let original = {
                    let f = lp.common.lv.bodies.falling.get_mut(falling_key).unwrap();
                    f.attachment_lifetime().bind(&mut values, &index, holder);
                    f.attachment_lifetime().registration().unwrap()
                };
                let key = ("test".into(), "falling_lifetime".into());
                let before = index.lock().unwrap().snapshot(&key);
                assert_eq!(before.len(), 1);

                game.remote_projectile_data(
                    lp,
                    71,
                    &[(
                        8,
                        10,
                        sunrise_protocol::entity_data::Value::Pos([8, 90, -4]),
                    )],
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .falling
                        .get(falling_key)
                        .unwrap()
                        .start_pos,
                    BlockPos::new(8, 90, -4)
                );
                for age in 1..=3 {
                    let previous = replica_base(game, falling_key).position();
                    game.tick_remote_projectiles(lp, |_, at| at);
                    assert_eq!(
                        lp.common.lv.bodies.falling.get(falling_key).unwrap().age,
                        age
                    );
                    assert_eq!(
                        lp.common
                            .lv
                            .bodies
                            .falling
                            .get(falling_key)
                            .unwrap()
                            .previous,
                        previous
                    );
                    assert!(replica_base(game, falling_key).position().y < previous.y);
                    assert!(replica_base(game, falling_key).velocity.y < 0.0);
                }

                let current = lp
                    .common
                    .lv
                    .bodies
                    .falling
                    .get_mut(falling_key)
                    .unwrap()
                    .attachment_lifetime()
                    .registration()
                    .unwrap();
                assert!(original.same_registration(&current));
                assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
                assert_eq!(VALUE.get(&mut values, Holder::Entity(71)), Ok(10));
                // Exercise the production clear before any fixture cleanup can mask it.
                game.clear_remote_projectiles(lp);
                assert!(lp.common.lv.bodies.falling.iter().len() == 0);
                assert!(index.lock().unwrap().snapshot(&key).is_empty());
                assert_eq!(before[0].entry.read(&VALUE), Ok(&10));
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn falling_lifecycle_commands_unload_park_and_remote() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game_at(
        crate::prepared_test_root::prepared_root(&[]),
        |game| {
            game.with_turn(|game, lp| {
                let mut registrations = Registrations::default();
                let root = tempfile::tempdir().unwrap();
                game.server.session.install_fixture_root(root.path());
                let mut observed = |game: &mut ServerGame<'_>, lp: &mut ServerTurn| {
                    registrations.observe(game.native_lifecycle.epoch().unwrap(), lp);
                    ids(lp)
                };
                seed(
                    game,
                    lp,
                    &[
                        (101, [1.0, 80.0, 1.0]),
                        (102, [17.0, 80.0, 1.0]),
                        (103, [33.0, 80.0, 1.0]),
                        (104, [2.0, 80.0, 1.0]),
                    ],
                );
                assert_eq!(observed(game, lp), [101, 102, 103, 104]);
                game.kill_target(lp, Target::Falling(102));
                assert_eq!(observed(game, lp), [101, 103, 104], "command removal");
                game.entity_chunks(lp, &[(0, 0)].into_iter().collect(), true);
                assert_eq!(
                    observed(game, lp),
                    [103],
                    "selected versus unselected chunk unload"
                );
                game.set_root_dim(lp, Dim::Nether).unwrap();
                assert!(
                    observed(game, lp).is_empty(),
                    "new dimension inherited the active owners"
                );
                seed(
                    game,
                    lp,
                    &[(201, [1.0, 80.0, 1.0]), (202, [33.0, 80.0, 1.0])],
                );
                assert_eq!(observed(game, lp), [201, 202]);
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                assert_eq!(observed(game, lp), [103], "active owner restore");
                game.set_root_dim(lp, Dim::Nether).unwrap();
                assert_eq!(observed(game, lp), [201, 202], "parked owner restore");
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                assert_eq!(observed(game, lp), [103], "second active restore");
            })
        },
    );
    sunrise_client_gameplay::game::native_entity_refs::tests::with_game_role_client(
        crate::prepared_test_root::prepared_root(&[]),
        sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
        |game| {
            game.with_here(|game, lp| game.clear_remote_projectiles(lp));
            seed_remote(
                game,
                &[
                    (301, [1.0, 80.0, 1.0]),
                    (302, [17.0, 80.0, 1.0]),
                    (303, [33.0, 80.0, 1.0]),
                ],
            );
            let remote =
                |game: &mut ClientGame<'_>| game.with_here(|game, lp| replica_ids(game, lp));
            assert_eq!(remote(game), [301, 302, 303], "remote owner install");
            game.with_here(|game, lp| game.remove_remote_projectile(lp, 302));
            assert_eq!(remote(game), [301, 303], "remote update and removal");
        },
    );
}
