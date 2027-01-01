//! #792 stage 3: the general record's live load and save, through the game
//! fixture. The record codec's own tests (`general.rs`) cover the format;
//! these cover what the game does with it: publish a tree through the same
//! join boundary a fresh spawn takes, remember its identities, save one
//! record per root (never for `noSave`), and refuse a whole tree — codec
//! fault, structural fault or a UUID a live entity already owns — with zero
//! published rows.
use mod_api::EntityId;
use std::collections::HashSet;
use sunrise_game_data::text::Text;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay::game::server_side::persist::ChunkKey;
use sunrise_gameplay::game::server_side::{ServerAt, ServerTurn};
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::commands_common::entity_uuid_of;
use sunrise_gameplay_common::game::general::{
    GeneralEntityRecord, GeneralRow, GeneralTypeEnvelope, Tag, Target, Vec3, format, general_key,
    limits, nbt_size, record_from_compound,
};
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_gameplay_common::game::test_fixtures::{collect_entity_visit, fixture_resident_column};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
    occupant::ServerOccupant,
};

/// Declares saved, unsaved, fire-immune, and feature-gated general entity types.
struct Declare;

#[mod_api::__subscriptions]
impl mod_api::Hooks for Declare {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        for (path, save, features) in [
            ("robot", true, &[][..]),
            ("blaze", true, &[][..]),
            ("ghost", false, &[][..]),
            (
                "experimental",
                true,
                &[mod_api::FeatureFlag::RedstoneExperiments][..],
            ),
        ] {
            r.declare_general_entity(
                path,
                mod_api::GeneralEntityCategory::Misc,
                0.8,
                1.9,
                Some([1.0, 1.25, 0.0]),
                if save {
                    mod_api::GeneralSavePolicy::Save
                } else {
                    mod_api::GeneralSavePolicy::NoSave
                },
                true,
                false,
                path == "blaze",
                save.then_some(mod_api::PushReaction::IgnoreEntity),
                8,
                3,
                1,
                features,
            )
            .unwrap();
        }
    }
}

/// A fixture game whose frozen registry holds the two declared types. The
/// registration phase is scoped around the whole fixture: the game harness
/// re-runs the installed mods' `register`, and a general type is only
/// declared while that phase is current. The runtime initializes first: a
/// scope entered before the platform installs its instrumentation writes a
/// fallback nobody reads, and the declaration then refuses as frozen.
fn with_types(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    with_types_and(None, test);
}

fn with_types_and(
    observer: Option<mod_api::ModEntry>,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_platform::__private::RegistrationGuard::open();
    let mut mods = vec![mod_api::ModEntry::new("mymod", Box::new(Declare))];
    mods.extend(observer);
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| resident_origin(game, test))
    });
}

/// Run `test` with chunk (0, 0) loaded: a handle resolves only for an entity in an
/// accessible section (`LevelEntityGetter`), and these fixtures' entities stand in it.
fn resident_origin(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    game.with_turn(|_, lp| fixture_resident_column(&mut lp.common.lv.world, (0, 0)));
    test(game);
}

/// One record's save tag, the format `to_tag` writes.
fn record_tag(type_key: &str, uuid: [i32; 4], payload: &[u8], riders: Vec<Tag>) -> Tag {
    let mut tag = GeneralEntityRecord {
        position: [0.5, 64.0, 0.5],
        velocity: [0.0; 3],
        rotation: [0.0, 90.0],
        owner: None,
        custom_name: None,
        custom_name_visible: false,
        base: Default::default(),
        on_ground: false,
        fall_distance: 0.0,
        uuid,
        envelope: GeneralTypeEnvelope {
            type_key: type_key.to_owned(),
            payload_version: 3,
            payload_bytes: payload.to_vec(),
        },
        passengers: Vec::new(),
    }
    .to_tag();
    if let (Tag::Compound(map), false) = (&mut tag, riders.is_empty()) {
        map.insert(format::PASSENGERS.into(), Tag::List(riders));
    }
    tag
}

fn key_of(lp: &ServerTurn, id: u32) -> EntityKey {
    lp.common
        .lv
        .store
        .by_id(EntityId::new(id).unwrap())
        .and_then(ServerOccupant::entity_key)
        .expect("a live entity")
}

fn id_of(lp: &ServerTurn, key: EntityKey) -> u32 {
    lp.common.lv.store.base(key).expect("a live base").id.get()
}

fn pos_of(lp: &ServerTurn, id: u32) -> Vec3 {
    lp.common.lv.store.base(key_of(lp, id)).unwrap().position()
}

fn vel_of(lp: &ServerTurn, id: u32) -> Vec3 {
    lp.common.lv.store.base(key_of(lp, id)).unwrap().velocity
}

fn row_ids(lp: &ServerTurn) -> Vec<u32> {
    let rows = &lp.common.lv.bodies.general;
    rows.iter().map(|(key, _)| id_of(lp, key)).collect()
}

fn row_count(lp: &ServerTurn) -> usize {
    lp.common.lv.bodies.general.iter().len()
}

fn row_id_by_uuid(lp: &ServerTurn, uuid: [i32; 4]) -> u32 {
    let rows = &lp.common.lv.bodies.general;
    rows.iter()
        .find(|(_, row)| row.uuid == uuid)
        .map(|(key, _)| id_of(lp, key))
        .expect("a row with that uuid")
}

fn admit_nether(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn) {
    game.set_root_dim(lp, Dim::Nether).unwrap();
    game.set_root_dim(lp, Dim::Overworld).unwrap();
}

fn send_to_nether(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    at: [f64; 3],
    rotation: Option<[f32; 2]>,
) -> bool {
    let raised = game.as_console(lp, |g, lp| {
        g.teleport_to_level(lp, Target::General(id), Dim::Nether, at, rotation)
    });
    game.drain_raised_transfers(lp);
    raised
}

/// Makes chunk (0, 0) and its neighbours entity-ticking, as `ChunkMap` does for a forceloaded area.
fn tick_area(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn) {
    lp.common.lv.world.chunks.remove(&(0, 0));
    sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
        game,
        lp,
        sunrise_core::position::ChunkPos::new(0, 0),
    );
    assert!(game.as_console(lp, |g, turn| g.run_command(turn, "forceload add 0 0")));
    game.sync_tick_chunks(lp);
    assert!(game.entity_ticking_area(lp)(8, 8));
}

fn other_count(lp: &ServerTurn) -> usize {
    lp.common.lv.bodies.others.iter().len()
}

fn kept_count(lp: &ServerTurn) -> usize {
    lp.common.lv.persist.unknown.values().map(Vec::len).sum()
}

fn first_kept_kind(lp: &ServerTurn) -> String {
    let kept = lp.common.lv.persist.unknown.values().flatten().next();
    sunrise_sim::entity_nbt::kind(kept.expect("a kept record")).expect("a kept kind")
}

fn has_row(lp: &ServerTurn, id: u32) -> bool {
    general_key(&lp.common.lv, id).is_some()
}

fn row_of(lp: &ServerTurn, id: u32) -> &GeneralRow {
    let key = general_key(&lp.common.lv, id).expect("a live row");
    lp.common.lv.bodies.general.get(key).unwrap()
}

fn mount_of(lp: &ServerTurn, id: u32) -> Option<u32> {
    let store = &lp.common.lv.store;
    let rider = ServerOccupant::Entity(key_of(lp, id));
    let vehicle = store.riding().vehicle_of(rider)?.entity_key()?;
    store.base(vehicle).map(|base| base.id.get())
}

fn admit_base(id: u32, type_key: &str, at: Vec3) -> EntityBase {
    EntityBase::new(
        EntityId::new(id).unwrap(),
        mod_api::__private::resolved_entity_type_key(type_key).unwrap(),
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    )
}

fn set_velocity(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    velocity: [f64; 3],
) {
    game.entity(lp, id)
        .unwrap()
        .set_delta_movement(&mut ServerAt { g: game, lp }, velocity)
        .unwrap();
}

fn nudge(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn, id: u32, x: f64) {
    let at = pos_of(lp, id);
    game.entity(lp, id)
        .unwrap()
        .set_pos(&mut ServerAt { g: game, lp }, [x, at.y, at.z])
        .unwrap();
}

#[test]
#[ignore = "daily"]
fn bare_level_feature_enables_host_query_and_general_spawn() {
    use mod_api::{EntitySpawn, FeatureFlag, SpawnBody};
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::save::{Level, write_dat};

    with_types(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let at = [0.5, 64.0, 0.5];
            let spawn = EntitySpawn::new(SpawnBody::General);
            assert!(
                !level
                    .enabled_features(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
                    .contains_flag(FeatureFlag::RedstoneExperiments)
            );
            assert!(
                level
                    .spawn_entity(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "mymod:experimental",
                        at,
                        &spawn
                    )
                    .is_none()
            );

            let dir = tempfile::tempdir().unwrap();
            write_dat(
                &dir.path().join("level.dat"),
                Tag::compound([(
                    "Data",
                    Tag::compound([
                        ("DataVersion", Tag::Int(sunrise_core::version::DATA_VERSION)),
                        (
                            "enabled_features",
                            Tag::List(vec![Tag::String("redstone_experiments".into())]),
                        ),
                    ]),
                )]),
            )
            .unwrap();
            game.level.enabled_features = Level::read(dir.path()).unwrap().enabled_features;

            let flags = level
                .enabled_features(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp,
                })
                .unwrap();
            assert!(flags.contains_flag(FeatureFlag::RedstoneExperiments));
            assert!(
                !flags.contains_flag(FeatureFlag::Vanilla),
                "a present list is not the default set"
            );
            assert_eq!(
                flags.iter().collect::<Vec<_>>(),
                ["minecraft:redstone_experiments"]
            );
            let entity = level
                .spawn_entity(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "mymod:experimental",
                    at,
                    &spawn,
                )
                .unwrap();
            assert_eq!(
                entity.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(at)
            );
        });
    });
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn bare_pack_feature_enables_host_query_and_general_spawn_on_first_open() {
    use mod_api::{EntitySpawn, FeatureFlag, SpawnBody};
    use sunrise_client::{chunk::Chunk, title::WorldOptions};

    let pack_root = tempfile::tempdir().unwrap();
    let pack = pack_root.path().join("redstone_bare");
    std::fs::create_dir_all(&pack).unwrap();
    let format = sunrise_core::version::DATA_PACK_FORMAT;
    std::fs::write(
        pack.join("pack.mcmeta"),
        serde_json::json!({
            "pack": {
                "description": "Bare redstone feature pack",
                "pack_format": format.0,
                "min_format": [format.0, format.1],
                "max_format": [format.0, format.1],
            },
            "features": {
                "enabled": ["redstone_experiments"],
            },
        })
        .to_string(),
    )
    .unwrap();
    let save_root = tempfile::tempdir().unwrap();

    with_types(|game| {
        game.with_turn(|game, lp| {
            let create = WorldOptions {
                pack_dir: Some(pack_root.path().to_path_buf()),
                data_packs: vec!["vanilla".into(), "file/redstone_bare".into()],
                ..WorldOptions::default()
            };
            let mut request = sunrise_gameplay::game::world_loading::WorldRequest::new(
                "bare_pack_feature",
                Some("bare_pack_feature"),
                Some(1),
                true,
                Some(&create),
                game.level.rule_registry.clone(),
            )
            .unwrap();
            request.save_root = save_root.path().to_owned();
            game.load_world(lp, request).unwrap();
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));

            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let flags = level
                .enabled_features(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp,
                })
                .unwrap();
            assert!(flags.contains_flag(FeatureFlag::RedstoneExperiments));
            assert!(flags.contains_flag(FeatureFlag::Vanilla));
            assert_eq!(
                flags.iter().collect::<Vec<_>>(),
                ["minecraft:redstone_experiments", "minecraft:vanilla"]
            );

            let at = [0.5, 64.0, 0.5];
            let entity = level
                .spawn_entity(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    "mymod:experimental",
                    at,
                    &EntitySpawn::new(SpawnBody::General),
                )
                .unwrap();
            assert_eq!(
                entity.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(at)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn feature_disabled_saved_branches_do_not_enter_summon_uuid_admission() {
    use sunrise_world::snbt_text::to_snbt;

    with_types(|game| {
        game.with_turn(|game, lp| {
            let collision = [1, 2, 3, 4];
            game.spawn_loaded_entity(
                lp,
                (0, 0),
                record_tag("mymod:robot", collision, b"", vec![]),
            );
            assert!(game.uuid_admission_refused(lp, Some(collision)));
            let child = record_tag("mymod:robot", collision, b"", vec![]);
            let disabled = |uuid| record_tag("mymod:experimental", uuid, b"", vec![child.clone()]);

            // A disabled root excludes its entire branch on a disk load too.
            game.spawn_loaded_entity(lp, (0, 0), disabled([8, 0, 0, 1]));
            assert_eq!(row_count(lp), 1);

            for (index, kind) in ["mymod:robot", "minecraft:minecart"]
                .into_iter()
                .enumerate()
            {
                let root = record_tag(
                    kind,
                    [9, 0, 0, index as i32],
                    b"",
                    vec![disabled(collision), disabled([8, 0, 0, 2])],
                );
                let mount = game
                    .summon_with_nbt(lp, kind, [0.5, 64.0, 0.5], &to_snbt(&root))
                    .unwrap();
                let id = match mount {
                    Some(Target::General(id) | Target::Cart(id)) => id,
                    other => panic!("expected the eligible mount, got {other:?}"),
                };
                assert!(game.vehicle_passenger_ids(lp, id).is_empty());
            }
            assert_eq!(
                row_count(lp),
                2,
                "only the live control and general mount remain"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_piston_ignored_general_row_moves_for_a_shulker_lid() {
    use sunrise_core::{
        geometry::{Aabb, Direction},
        position::BlockPos,
    };
    use sunrise_gameplay_common::game::piston_push::Lid;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::entities::ArmorStand;
    use sunrise_world::level::pistons::MovingPiston;

    with_types(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
            let root = record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new());
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            let id = row_ids(lp)[0];
            let before = pos_of(lp, id);
            let stand = id + 1;
            let shulker = id + 2;
            game.admit_new_armor_stand(
                lp,
                admit_base(stand, "minecraft:armor_stand", before),
                ColdBase::new(),
                ArmorStand::new(before, 0.0),
            );
            admit_mob(
                game,
                lp,
                shulker,
                "minecraft:shulker",
                Vec3::new(8.0, 64.0, 8.0),
            );
            assert_eq!(
                game.entity(lp, id).unwrap().piston_push_reaction(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                ),
                Ok(Some(mod_api::PushReaction::IgnoreEntity))
            );

            game.push_piston_entities(
                lp,
                vec![(
                    BlockPos::new(0, 64, 0),
                    MovingPiston {
                        moved_state: game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap(),
                        direction: Direction::East,
                        extending: true,
                        source: false,
                        progress: 0.0,
                        progress_o: 0.0,
                        last_ticked: 0,
                        death_ticks: 0,
                        id: 1,
                    },
                    0.5,
                )],
            );
            assert_eq!(pos_of(lp, id), before);
            assert!(
                pos_of(lp, stand).x > before.x,
                "the piston reaches the control"
            );

            let sweep = Aabb::new(Vec3::new(0.0, 64.0, 0.0), Vec3::new(1.0, 65.0, 1.0));
            let movement = Vec3::new(0.0, 0.25, 0.0);
            game.lid_push(lp, Lid::Box, sweep, movement);
            assert_eq!(pos_of(lp, id), before);
            game.lid_push(lp, Lid::Shulker(shulker), sweep, movement);
            assert_eq!(pos_of(lp, id), before.add_vector(movement));
        });
    });
}

/// Admits a mob of `type_key` at `at` under wire id `id`, through the store.
fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    type_key: &str,
    at: Vec3,
) {
    let kind = game.res.mob_types().get(type_key).unwrap().clone();
    let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob);
}

/// The saved rows of one chunk, through the same walk the save uses.
fn saved_chunk(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    key: ChunkKey,
) -> Vec<Tag> {
    game.entity_chunks(lp, &HashSet::from([key]), false)
        .into_iter()
        .find_map(|(chunk, tags)| (chunk == key).then_some(tags))
        .unwrap_or_default()
}

/// A loaded tree publishes its rows through the same join boundary a fresh
/// spawn takes: the root and each rider are rows of one list, the riders
/// mounted, and every identity remembered. Saving the chunk writes one
/// record per root — the riders inside it — with the payload bytes it
/// loaded.
#[test]
#[ignore = "daily"]
fn general_tree_loads_joins_and_saves_one_record() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let rider = record_tag("mymod:robot", [9, 9, 9, 9], b"rider", Vec::new());
            let root = record_tag("mymod:robot", [1, 2, 3, 4], b"payload", vec![rider]);
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            assert_eq!(row_count(lp), 2);
            let root_id = row_id_by_uuid(lp, [1, 2, 3, 4]);
            let rider_id = row_id_by_uuid(lp, [9, 9, 9, 9]);
            assert_eq!(mount_of(lp, rider_id), Some(root_id));
            assert_eq!(
                game.target_position(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::General(root_id)
                ),
                Some([0.5, 64.0, 0.5])
            );
            assert_eq!(row_of(lp, root_id).payload_bytes, b"payload");
            assert_eq!(row_of(lp, root_id).payload_version, 3);
            assert_eq!(
                entity_uuid_of(&lp.common.lv.store, root_id),
                Some([1, 2, 3, 4])
            );
            assert_eq!(
                entity_uuid_of(&lp.common.lv.store, rider_id),
                Some([9, 9, 9, 9])
            );
            // One record per root, the rider inside it, the payload as loaded.
            let saved = saved_chunk(game, lp, (0, 0));
            assert_eq!(saved.len(), 1);
            let Tag::List(riders) = saved[0].get(format::PASSENGERS).unwrap() else {
                panic!("the rider saves inside its root");
            };
            assert_eq!(riders.len(), 1);
            assert_eq!(
                saved[0].get(format::PAYLOAD),
                Some(&Tag::ByteArray(b"payload".to_vec()))
            );
            assert_eq!(
                saved[0].get(format::UUID),
                Some(&Tag::IntArray(vec![1, 2, 3, 4]))
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn minecart_keeps_its_general_passenger_after_the_rider_tick() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            fixture_resident_column(&mut lp.common.lv.world, (0, 0));
            let cart_uuid = [1, 2, 3, 4];
            let rider_uuid = [2, 3, 4, 5];
            let cart = Tag::Compound(
                [
                    ("id".into(), Tag::String("minecraft:minecart".into())),
                    ("UUID".into(), Tag::IntArray(cart_uuid.to_vec())),
                    (
                        "Pos".into(),
                        Tag::List(
                            [0.5_f64, 64.0, 0.5]
                                .map(|n| Tag::Double(n.to_bits()))
                                .to_vec(),
                        ),
                    ),
                ]
                .into(),
            );
            game.load_listed(lp, "minecraft:minecart", Some(cart_uuid), None, cart)
                .unwrap();
            game.load_listed(
                lp,
                "mymod:robot",
                None,
                None,
                record_tag("mymod:robot", rider_uuid, b"rider", Vec::new()),
            )
            .unwrap();
            let cart_key = lp
                .common
                .lv
                .bodies
                .carts
                .iter()
                .next()
                .map(|(key, _)| key)
                .unwrap();
            let cart_id = id_of(lp, cart_key);
            let rider_id = row_ids(lp)[0];
            let cart = game.entity(lp, cart_id).unwrap();
            let rider = game.entity(lp, rider_id).unwrap();
            assert_eq!(game.entity_start_riding(lp, rider, cart, false), Ok(()));
            assert_eq!(
                collect_entity_visit(|visit| game.entity_visit_passengers(lp, cart, visit)),
                Ok(vec![rider])
            );

            // Keep the chunk loaded but outside simulation range so the pass refreshes
            // the adjacency without rider movement invalidating it again.
            use sunrise_sim::ticket_levels::{Sources, ViewedTicket};
            lp.lv.chunk_ticking.tickets.update(Some(Sources {
                viewed: vec![ViewedTicket {
                    center: (0, 0),
                    radius: 0,
                    ticking: false,
                }],
                ..Default::default()
            }));
            game.tick_world(lp, true).unwrap();
            assert_eq!(
                collect_entity_visit(|visit| game.entity_visit_passengers(lp, cart, visit)),
                Ok(vec![rider])
            );
            assert_eq!(game.entity_is_vehicle(lp, cart), Some(true));
            assert_eq!(
                lp.common
                    .lv
                    .store
                    .riding()
                    .passengers_of(ServerOccupant::Entity(cart_key))
                    .len(),
                1
            );
            let saved = saved_chunk(game, lp, (0, 0));
            assert_eq!(saved.len(), 1);
            let Some(Tag::List(passengers)) = saved[0].get("Passengers") else {
                panic!("minecart saved without its passenger");
            };
            assert_eq!(passengers.len(), 1);
            assert_eq!(
                sunrise_sim::entity_nbt::uuid(&passengers[0]),
                Some(rider_uuid)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn mixed_passengers_sit_and_unload_with_their_actual_root() {
    use mod_api::StartRidingRefusal;
    use sunrise_gameplay_common::game::commands_common::Target;
    with_types(|game| {
        game.with_turn(|game, lp| {
            let root_uuid = [1, 2, 3, 4];
            let pig_uuid = [2, 3, 4, 5];
            let leaf_uuid = [3, 4, 5, 6];
            let mut root = record_tag("mymod:robot", root_uuid, b"root", Vec::new());
            if let Tag::Compound(map) = &mut root {
                map.insert(
                    format::POSITION.into(),
                    Tag::List(
                        [2.5_f64, 64.0, 0.5]
                            .map(|part| Tag::Double(part.to_bits()))
                            .to_vec(),
                    ),
                );
                map.insert(
                    format::ROTATION.into(),
                    Tag::List(vec![Tag::Float(90_f32.to_bits()), Tag::Float(0)]),
                );
            }
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            game.load_listed(
                lp,
                "mymod:robot",
                None,
                None,
                record_tag("mymod:robot", leaf_uuid, b"leaf", Vec::new()),
            )
            .unwrap();
            let root = row_id_by_uuid(lp, root_uuid);
            let leaf = row_id_by_uuid(lp, leaf_uuid);
            let pig = game
                .load_mob(
                    lp,
                    Tag::Compound(
                        [
                            ("id".into(), Tag::String("minecraft:pig".into())),
                            ("UUID".into(), Tag::IntArray(pig_uuid.to_vec())),
                            (
                                "Pos".into(),
                                Tag::List(
                                    [0.5_f64, 64.0, 0.5]
                                        .map(|part| Tag::Double(part.to_bits()))
                                        .to_vec(),
                                ),
                            ),
                        ]
                        .into(),
                    ),
                    None,
                )
                .unwrap();
            let [root_ref, pig_ref, leaf_ref] =
                [root, pig, leaf].map(|id| game.entity(lp, id).unwrap());
            assert_eq!(
                game.entity_start_riding(lp, pig_ref, root_ref, false),
                Ok(())
            );
            assert_eq!(
                game.entity_start_riding(lp, leaf_ref, pig_ref, false),
                Ok(())
            );
            assert_eq!(
                game.entity_start_riding(lp, root_ref, leaf_ref, true),
                Err(StartRidingRefusal::Cycle)
            );
            tick_area(game, lp);
            game.tick_world(lp, true).unwrap();
            assert_eq!(
                pig_ref.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([2.5, 65.25, 1.5])
            );
            assert_eq!(
                leaf_ref.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([2.5, 65.25 + f64::from(0.86875_f32), 1.5])
            );
            assert_eq!(
                leaf_ref.root_vehicle(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(root_ref)
            );

            // The leaf's and the intermediate mob's chunks do not own the tree.
            nudge(game, lp, pig, 18.5);
            nudge(game, lp, leaf, 33.5);
            // Loaded, so the moved riders stay resolvable while their own chunks are asked.
            fixture_resident_column(&mut lp.common.lv.world, (1, 0));
            fixture_resident_column(&mut lp.common.lv.world, (2, 0));
            let own = game.entity_chunks(lp, &HashSet::from([(1, 0), (2, 0)]), true);
            assert!(own.iter().all(|(_, tags)| tags.is_empty()));
            assert!(game.entity(lp, pig).is_some() && game.entity(lp, leaf).is_some());
            let mut saved = game.entity_chunks(lp, &HashSet::from([(0, 0)]), true);
            assert_eq!(saved[0].1.len(), 1);
            let saved = saved[0].1.pop().unwrap();
            let Some(Tag::List(pigs)) = saved.get("Passengers") else {
                panic!("missing nested pig")
            };
            assert_eq!(pigs.len(), 1);
            assert_eq!(sunrise_sim::entity_nbt::uuid(&pigs[0]), Some(pig_uuid));
            let Some(Tag::List(leaves)) = pigs[0].get("Passengers") else {
                panic!("missing nested general row")
            };
            assert_eq!(leaves.len(), 1);
            assert_eq!(
                leaves[0].get(format::PAYLOAD),
                Some(&Tag::ByteArray(b"leaf".to_vec()))
            );
            for id in [root, pig, leaf] {
                assert!(game.entity(lp, id).is_none());
            }

            game.load_listed(lp, "mymod:robot", None, None, saved)
                .unwrap();
            let [root, pig, leaf] = [root_uuid, pig_uuid, leaf_uuid]
                .map(|uuid| game.vehicle_by_uuid(lp, uuid).unwrap());
            assert_eq!(game.native_vehicle_id(lp, Target::General(leaf)), Some(pig));
            assert_eq!(game.native_vehicle_id(lp, Target::Mob(pig)), Some(root));
        });
    });
}

/// `noSave`: instances load and live like any other, but produce zero
/// persisted records.
#[test]
#[ignore = "daily"]
fn no_save_type_writes_zero_records() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            game.load_listed(
                lp,
                "mymod:ghost",
                None,
                None,
                record_tag("mymod:ghost", [5, 6, 7, 8], b"", Vec::new()),
            )
            .unwrap();
            assert_eq!(row_count(lp), 1);
            assert!(saved_chunk(game, lp, (0, 0)).is_empty());
        });
    });
}

/// A UUID a live entity of the level already owns refuses the whole tree:
/// zero rows publish, rider included, and the refusing record names it.
#[test]
#[ignore = "daily"]
fn duplicate_uuid_with_a_live_entity_refuses_the_whole_tree() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            game.load_listed(
                lp,
                "mymod:robot",
                None,
                None,
                record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new()),
            )
            .unwrap();
            assert_eq!(row_count(lp), 1);
            // A different root whose rider carries the live row's UUID.
            let rider = record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new());
            let root = record_tag("mymod:robot", [8, 8, 8, 8], b"", vec![rider]);
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            assert_eq!(
                row_count(lp),
                1,
                "the whole tree refuses, not only the duplicate rider"
            );
            assert_eq!(row_of(lp, row_ids(lp)[0]).uuid, [1, 2, 3, 4]);
        });
    });
}

/// A codec refusal (an envelope field of the wrong shape) publishes zero
/// rows and leaves nothing behind: the next valid record loads cleanly.
#[test]
#[ignore = "daily"]
fn codec_refusal_publishes_nothing_and_poisons_nothing() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let mut broken = record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new());
            if let Tag::Compound(map) = &mut broken {
                map.insert(format::PAYLOAD.into(), Tag::Int(1));
            }
            game.load_listed(lp, "mymod:robot", None, None, broken)
                .unwrap();
            assert_eq!(row_count(lp), 0);
            // The next valid record through the same entry point stands.
            game.load_listed(
                lp,
                "mymod:robot",
                None,
                None,
                record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new()),
            )
            .unwrap();
            assert_eq!(row_count(lp), 1);
        });
    });
}

/// A structural refusal (a NaN coordinate) publishes zero rows of the tree.
#[test]
#[ignore = "daily"]
fn structural_refusal_publishes_nothing() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let mut nan = record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new());
            if let Tag::Compound(map) = &mut nan {
                map.insert(
                    format::POSITION.into(),
                    Tag::List(vec![
                        Tag::Double(f64::NAN.to_bits()),
                        Tag::Double(64.0f64.to_bits()),
                        Tag::Double(0.5f64.to_bits()),
                    ]),
                );
            }
            game.load_listed(lp, "mymod:robot", None, None, nan)
                .unwrap();
            assert_eq!(row_count(lp), 0);
        });
    });
}

/// A structurally sound tree with a type this load cannot resolve hands the
/// compound back (`Err`), keeping it for the missing mod's path instead of
/// publishing or dropping it.
#[test]
#[ignore = "daily"]
fn unknown_rider_type_hands_the_tree_back() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let rider = record_tag("gone:drone", [9, 9, 9, 9], b"", Vec::new());
            let root = record_tag("mymod:robot", [1, 2, 3, 4], b"", vec![rider]);
            let handed = root.clone();
            assert_eq!(
                game.load_listed(lp, "mymod:robot", None, None, root),
                Err(handed.clone())
            );
            assert!(game.general_quarantine_admits(
                lp,
                &handed,
                "mymod:robot",
                Vec3::new(0.0, 0.0, 0.0)
            ));
            assert_eq!(row_count(lp), 0);
        });
    });
}

/// The unload path: `unload_entities` (game.rs) runs `entity_chunks` with
/// `remove`, whose sweep (persist/unload_sweep.rs) first saves every row
/// through `save_lists!` and then removes them and forgets their ids. A
/// root and its rider leave together as one record; the resident table no
/// longer knows the old id (what an `EntityRef` resolves through), and the
/// record that comes back loads as exactly one tree of the same UUIDs,
/// under fresh ids from the never-decreasing counter.
#[test]
#[ignore = "daily"]
fn general_row_unloads_with_its_chunk_and_reloads_once() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let grandchild = record_tag("mymod:robot", [8, 8, 8, 8], b"grandchild", Vec::new());
            let rider = record_tag("mymod:robot", [9, 9, 9, 9], b"rider", vec![grandchild]);
            let root = record_tag("mymod:robot", [1, 2, 3, 4], b"root", vec![rider]);
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            let old_root = row_id_by_uuid(lp, [1, 2, 3, 4]);
            let old_rider = row_id_by_uuid(lp, [9, 9, 9, 9]);
            for known in [old_root, old_rider] {
                assert!(game.entity(lp, known).is_some());
            }
            // The chunk unloads: one record leaves (the rider inside its root),
            // and both rows are gone.
            let mut chunks = game.entity_chunks(lp, &HashSet::from([(0, 0)]), true);
            assert_eq!(chunks.len(), 1);
            let (_, mut records) = chunks.remove(0);
            assert_eq!(records.len(), 1);
            assert_eq!(row_count(lp), 0);
            // The old ids no longer resolve: a stale handle cannot reach either
            // row again, and the counter never hands their ids back out.
            for gone in [old_root, old_rider] {
                assert!(game.entity(lp, gone).is_none());
            }
            // The same record loads back as one tree of the same UUIDs.
            game.load_listed(lp, "mymod:robot", None, None, records.remove(0))
                .unwrap();
            assert_eq!(row_count(lp), 3);
            let new_root = row_id_by_uuid(lp, [1, 2, 3, 4]);
            let new_rider = row_id_by_uuid(lp, [9, 9, 9, 9]);
            let new_leaf = row_id_by_uuid(lp, [8, 8, 8, 8]);
            assert_eq!(mount_of(lp, new_leaf), Some(new_rider));
            assert_eq!(mount_of(lp, new_rider), Some(new_root));
            assert_ne!(new_root, old_root);
            assert_ne!(new_rider, old_rider);
        });
    });
}

/// Missing-mod quarantine: records of an unloaded namespace stay in `persist.unknown` and save back byte-for-byte.
#[test]
#[ignore = "daily"]
fn quarantine_preserves_a_missing_mods_record_byte_for_byte() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let mut tag = record_tag("gone:robot", [7, 7, 7, 7], b"opaque", Vec::new());
            if let Tag::Compound(fields) = &mut tag {
                // Vanilla fallback loading strips these fields; an opaque mod record must not.
                fields.insert("Team".into(), Tag::String("missing-mod-team".into()));
                fields.insert("leash".into(), Tag::Compound(Default::default()));
            }
            let loaded = tag.clone();
            game.spawn_loaded_entity(lp, (0, 0), tag);
            assert_eq!(other_count(lp), 0);
            assert_eq!(kept_count(lp), 1);
            assert_eq!(first_kept_kind(lp), "gone:robot");
            // What leaves the chunk is the very compound that arrived.
            let mut chunks = game.entity_chunks(lp, &HashSet::from([(0, 0)]), false);
            let (_, mut records) = chunks.remove(0);
            assert_eq!(records.len(), 1);
            assert_eq!(records.remove(0), loaded);
        });
    });
}

/// A loaded mod's namespace with an unknown type skips with a warning:
/// nothing is published, quarantined or kept for it.
#[test]
#[ignore = "daily"]
fn loaded_mods_unknown_type_skips() {
    // The package inventory is what owns a namespace: "mymod" is a loaded
    // package here, while no type of it was ever declared.
    mod_platform::__private::with_test_packages(&["mymod"], || {
        // No fixture declaration: the type is unknown precisely because no
        // loaded mod declared it.
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.spawn_loaded_entity(
                    lp,
                    (0, 0),
                    record_tag("mymod:mystery", [7, 7, 7, 7], b"", Vec::new()),
                );
                assert_eq!(kept_count(lp), 0);
                let chunks = game.entity_chunks(lp, &HashSet::from([(0, 0)]), false);
                assert!(chunks.iter().all(|(_, records)| records.is_empty()));
            });
        });
    });
}

/// An unknown `minecraft:` kind keeps its existing path unchanged —
/// preserved whatever its size, outside the quarantine bounds.
#[test]
#[ignore = "daily"]
fn unknown_minecraft_kind_keeps_its_existing_path() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let mut oversized = record_tag("minecraft:mystery", [7, 7, 7, 7], b"", Vec::new());
            if let Tag::Compound(map) = &mut oversized {
                map.insert(
                    "Extra".into(),
                    Tag::ByteArray(vec![0; limits::QUARANTINE_RECORD_LIMIT as usize + 1]),
                );
            }
            game.spawn_loaded_entity(lp, (0, 0), oversized);
            assert_eq!(kept_count(lp), 1);
            assert_eq!(first_kept_kind(lp), "minecraft:mystery");
        });
    });
}

/// The quarantine record bound: a missing-mod record one byte over
/// [`limits::QUARANTINE_RECORD_LIMIT`] skips; one inside it is kept.
#[test]
#[ignore = "daily"]
fn quarantine_record_limit_skips_one_byte_over() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let sized = |extra: u64| {
                let mut tag = record_tag("gone:robot", [7, 7, 7, 7], b"", Vec::new());
                if let Tag::Compound(map) = &mut tag {
                    map.insert("Extra".into(), Tag::ByteArray(vec![0; extra as usize]));
                }
                tag
            };
            // Size the record to exactly the bound, then one byte past it.
            let base = nbt_size(&sized(0));
            let fill = limits::QUARANTINE_RECORD_LIMIT - base;
            assert!(fill > 1, "the base record must sit below the bound");
            game.spawn_loaded_entity(lp, (0, 0), sized(fill));
            assert_eq!(kept_count(lp), 1, "a record at the bound is kept");
            game.spawn_loaded_entity(lp, (0, 0), sized(fill + 1));
            assert_eq!(kept_count(lp), 1, "one byte over skips");
        });
    });
}

/// The quarantine chunk bound: the
/// [`limits::QUARANTINE_CHUNK_LIMIT`]'th record of one chunk is kept, the
/// next skips.
#[test]
#[ignore = "daily"]
fn quarantine_chunk_limit_skips_past_256() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let at = |slot: usize| [slot as i32, 0, 0, 0];
            let tag = |slot: usize| record_tag("gone:robot", at(slot), b"", Vec::new());
            // Fill the chunk to one below the bound through the gate itself.
            for slot in 0..limits::QUARANTINE_CHUNK_LIMIT - 1 {
                game.spawn_loaded_entity(lp, (0, 0), tag(slot));
            }
            assert_eq!(kept_count(lp), limits::QUARANTINE_CHUNK_LIMIT - 1);
            game.spawn_loaded_entity(lp, (0, 0), tag(250));
            assert_eq!(
                kept_count(lp),
                limits::QUARANTINE_CHUNK_LIMIT,
                "the bound's own record is kept"
            );
            game.spawn_loaded_entity(lp, (0, 0), tag(251));
            assert_eq!(
                kept_count(lp),
                limits::QUARANTINE_CHUNK_LIMIT,
                "the next record skips"
            );
            // A record of another chunk still quarantines.
            let mut elsewhere = tag(252);
            if let Tag::Compound(map) = &mut elsewhere {
                map.insert(
                    format::POSITION.into(),
                    Tag::List(
                        [1024.5f64, 64.0, 0.5]
                            .map(|v| Tag::Double(v.to_bits()))
                            .to_vec(),
                    ),
                );
            }
            game.spawn_loaded_entity(lp, (64, 0), elsewhere);
            assert_eq!(kept_count(lp), limits::QUARANTINE_CHUNK_LIMIT + 1);
        });
    });
}

/// The transfer load path accepts a general
/// tree: what arrives with a transfer token is installed as the same
/// logical entity — its runtime state (attachments map) carried over to
/// the new id — instead of the old "refusing unsupported transferred
/// entity kind".
#[test]
#[ignore = "daily"]
fn transferred_general_tree_loads_as_the_same_logical_entity() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            game.load_listed(
                lp,
                "mymod:robot",
                None,
                None,
                record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new()),
            )
            .unwrap();
            let id = row_ids(lp)[0];
            admit_nether(game, lp);
            // The helper drains the transfer boundary once the console scope has finished.
            send_to_nether(game, lp, id, [8.5, 100.0, 8.5], None);
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert_eq!(row_count(lp), 1);
            let moved = row_ids(lp)[0];
            assert_eq!(row_of(lp, moved).uuid, [1, 2, 3, 4]);
            assert!(game.entity_attachments.contains_key(&moved));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_same_level_teleport_places_the_general_tree_and_unseats_a_separately_moved_rider() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let rider = record_tag("mymod:robot", [9, 9, 9, 9], b"", Vec::new());
            let root = record_tag("mymod:robot", [1, 2, 3, 4], b"", vec![rider]);
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            let ids = row_ids(lp);
            let (root, rider) = (
                game.entity(lp, ids[0]).unwrap(),
                game.entity(lp, ids[1]).unwrap(),
            );

            let to = [10.5, 64.0, 0.5];
            assert!(root.teleport_to(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                to,
                Some([90.0, 30.0])
            ));
            assert_eq!(
                root.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(to)
            );
            assert_eq!(
                rider.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(to)
            );
            assert_eq!(
                rider.rotation(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([90.0, 30.0])
            );

            let rider_to = [12.5, 64.0, 0.5];
            assert!(rider.teleport_to(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                rider_to,
                None
            ));
            assert_eq!(
                rider.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(rider_to)
            );
            assert_eq!(
                rider.vehicle(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                root.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(to)
            );
        });
    });
}

/// A chain of general rows, each riding the one before, placed before they are seated.
fn general_chain(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    poses: &[([f64; 3], [f32; 2])],
    word: i32,
) -> Vec<u32> {
    let mut ids = Vec::new();
    for (n, _) in poses.iter().enumerate() {
        let uuid = [word, n as i32, 0, 0];
        let tag = record_tag("mymod:robot", uuid, b"", Vec::new());
        game.load_listed(lp, "mymod:robot", None, None, tag)
            .unwrap();
        ids.push(row_id_by_uuid(lp, uuid));
    }
    for (n, (at, rotation)) in poses.iter().enumerate() {
        let handle = game.entity(lp, ids[n]).unwrap();
        handle.set_pos(&mut ServerAt { g: game, lp }, *at).unwrap();
        assert!(handle.set_rotation(&mut ServerAt { g: game, lp }, rotation[0], rotation[1]));
    }
    for n in 1..ids.len() {
        let seated = game.start_riding_target(
            lp,
            Target::General(ids[n]),
            Target::General(ids[n - 1]),
            true,
        );
        assert!(seated);
    }
    ids
}

#[test]
#[ignore = "daily"]
fn a_general_riders_motion_follows_the_commands_delta_flags() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let ids = general_chain(
                game,
                lp,
                &[
                    ([0.0, 64.0, 0.0], [0.0, 0.0]),
                    ([0.0, 65.0, 0.0], [0.0, 0.0]),
                ],
                3,
            );
            set_velocity(game, lp, ids[1], [0.25, -0.5, 0.75]);
            // An absolute /tp is a transition with no motion and no delta flags.
            game.teleport_to_in_level(
                lp,
                Target::General(ids[0]),
                [5.0, 64.0, 5.0],
                None,
                [false; 3],
                true,
            );
            assert_eq!(vel_of(lp, ids[1]), Vec3::ZERO);
            // `tp ~ 70 ~`: only the axes the command made relative keep their motion.
            set_velocity(game, lp, ids[1], [0.25, -0.5, 0.75]);
            game.teleport_to_in_level(
                lp,
                Target::General(ids[0]),
                [5.0, 70.0, 5.0],
                None,
                [true, false, true],
                true,
            );
            assert_eq!(vel_of(lp, ids[1]), Vec3::new(0.25, 0.0, 0.75));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_nested_general_tree_takes_each_riders_transition_from_its_vehicle() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let ids = general_chain(
                game,
                lp,
                &[
                    ([26.007, 8.53, 61.898], [-103.5, -10.6]),
                    ([75.6, 69.43, 30.548], [146.4, 1.8]),
                    ([29.73, 5.392, 17.554], [166.7, 13.0]),
                ],
                4,
            );
            game.teleport_to_in_level(
                lp,
                Target::General(ids[0]),
                [25.442, 20.88, 4.214],
                Some([82.4, -71.8]),
                [false; 3],
                true,
            );
            // Entity.calculatePassengerTransition: each edge adds the child's offset
            // from its immediate vehicle's old pose to that vehicle's transition.
            let mid_at = [
                25.442 + (75.6 - 26.007),
                20.88 + (69.43 - 8.53),
                4.214 + (30.548 - 61.898),
            ];
            let leaf_at = [
                mid_at[0] + (29.73 - 75.6),
                mid_at[1] + (5.392 - 69.43),
                mid_at[2] + (17.554 - 30.548),
            ];
            let mid = pos_of(lp, ids[1]);
            assert_eq!([mid.x, mid.y, mid.z], mid_at);
            let leaf = pos_of(lp, ids[2]);
            assert_eq!([leaf.x, leaf.y, leaf.z], leaf_at);
            let mid_turn = [
                82.4f32 + (146.4f32 - -103.5f32),
                -71.8f32 + (1.8f32 - -10.6f32),
            ];
            assert_eq!(row_of(lp, ids[1]).rotation, mid_turn);
            assert_eq!(
                row_of(lp, ids[2]).rotation,
                [
                    mid_turn[0] + (166.7f32 - 146.4f32),
                    mid_turn[1] + (13.0f32 - 1.8f32)
                ]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_guest_riding_a_teleported_general_vehicle_is_carried_with_its_turn() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            sunrise_gameplay::game::server_side::bossbars::audience_tests::add_real_and_fake(
                game, lp,
            );
            let ids = general_chain(game, lp, &[([0.0, 64.0, 0.0], [0.0, 0.0])], 6);
            let host = game.server.lan.as_mut().unwrap();
            let i = host.hub.guests.iter().position(|g| g.uuid == 1).unwrap();
            let key = host.hub.guests[i].player;
            let conn = host.hub.guests[i].conn;
            assert!(game.start_riding_target(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Guest(conn),
                sunrise_gameplay_common::game::commands_common::Target::General(ids[0]),
                true
            ));
            {
                let mut body = game.server.players.get_mut(key).unwrap().body_parts();
                body.body.set_position([0.5, 64.5, 0.25]);
                *body.yaw = 30.0;
            }
            game.teleport_to_in_level(
                lp,
                Target::General(ids[0]),
                [10.0, 70.0, -4.0],
                Some([90.0, 0.0]),
                [false; 3],
                true,
            );
            let guest = &game.server.lan.as_ref().unwrap().hub.guests[i];
            let body = game.server.players.get(guest.player).unwrap().body_view();
            assert_eq!(body.body.position(), [10.5, 70.5, -3.75]);
            assert_eq!(body.yaw, 120.0);
            assert_eq!(game.side_guest_vehicle(lp, guest.conn), Some(ids[0]));
        });
    });
}

/// `with_types` for a fixture that also hosts guests 12 and 13.
fn with_types_and_guests(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_platform::__private::RegistrationGuard::open();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mymod", Box::new(Declare))].into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            resident_origin(game, test)
        })
    });
}

/// A guest 13 seated on a general root turned to 30 degrees, its packets read through the receiver.
fn seat_guest_on_general_root(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> (u32, std::sync::mpsc::Receiver<sunrise_sim::lan::Out>) {
    let ids = general_chain(game, lp, &[([0.0, 64.0, 0.0], [0.0, 0.0])], 7);
    let (tx, rx) = std::sync::mpsc::channel();
    let hub = &mut game.server.lan.as_mut().unwrap().hub;
    hub.update_guest(13, |g| {
        g.sender = sunrise_sim::lan::PlayerSender::new(tx, Default::default());
    })
    .unwrap();
    let key = hub.guest(13).unwrap().player;
    assert!(game.start_riding_target(
        lp,
        sunrise_gameplay_common::game::commands_common::Target::Guest(13),
        sunrise_gameplay_common::game::commands_common::Target::General(ids[0]),
        true
    ));
    let body = game.server.players.get_mut(key).unwrap().body_parts();
    *body.yaw = 30.0;
    game.guest_boarded(lp, 13, None);
    (ids[0], rx)
}

/// The packets of one guest's teleport: its own position packets and the vehicle's teleport packets.
fn guest_teleport_packets(
    rx: &std::sync::mpsc::Receiver<sunrise_sim::lan::Out>,
) -> (
    Vec<sunrise_protocol::packets::play::PlayerPosition>,
    Vec<sunrise_protocol::packets::play::TeleportEntity>,
) {
    use sunrise_protocol::packets::play::Clientbound as C;
    let (mut own, mut vehicle) = (Vec::new(), Vec::new());
    for packet in sunrise_gameplay_common::game::server_side::native_sound_refs::tests::packets(rx)
    {
        match packet {
            C::PlayerPosition(p) => own.push(p),
            C::TeleportEntity(p) => vehicle.push(p),
            _ => {}
        }
    }
    (own, vehicle)
}

#[test]
#[ignore = "daily"]
fn a_seated_guest_hears_the_general_vehicles_real_pose_and_its_own_teleport_once() {
    with_types_and_guests(|game| {
        game.with_turn(|game, lp| {
            let (root, rx) = seat_guest_on_general_root(game, lp);
            let _ = guest_teleport_packets(&rx);
            let key = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .player;
            let before = game
                .server
                .players
                .get(key)
                .unwrap()
                .body_view()
                .body
                .position();
            game.teleport_to_in_level(
                lp,
                Target::General(root),
                [10.0, 70.0, -4.0],
                Some([90.0, 0.0]),
                [false; 3],
                true,
            );
            let (own, vehicle) = guest_teleport_packets(&rx);
            assert_eq!(vehicle.len(), 1);
            assert_eq!(vehicle[0].id, root as i32);
            assert_eq!(vehicle[0].position, [10.0, 70.0, -4.0]);
            assert_eq!([vehicle[0].yaw, vehicle[0].pitch], [90.0, 0.0]);
            assert_eq!(own.len(), 1);
            assert_eq!(
                own[0].position,
                [
                    10.0 + before[0],
                    70.0 + (before[1] - 64.0),
                    -4.0 + before[2]
                ]
            );
            assert_eq!([own[0].yaw, own[0].pitch], [120.0, 0.0]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_seated_guest_that_runs_the_teleport_is_published_once() {
    with_types_and_guests(|game| {
        game.with_turn(|game, lp| {
            let (root, rx) = seat_guest_on_general_root(game, lp);
            let _ = guest_teleport_packets(&rx);
            game.as_player(lp, 13, |game, lp| {
                game.teleport_to_in_level(
                    lp,
                    Target::General(root),
                    [10.0, 70.0, -4.0],
                    Some([90.0, 0.0]),
                    [false; 3],
                    true,
                );
            })
            .unwrap();
            let (own, vehicle) = guest_teleport_packets(&rx);
            assert_eq!(own.len(), 1);
            assert_eq!([own[0].yaw, own[0].pitch], [120.0, 0.0]);
            assert_eq!(vehicle.len(), 1);
            assert_eq!([vehicle[0].yaw, vehicle[0].pitch], [90.0, 0.0]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_deep_general_chain_teleports_without_a_stack_frame_per_rider() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let poses: Vec<_> = (0..1000)
                .map(|n| ([0.0, 64.0 + n as f64 * 0.5, 0.0], [0.0, 0.0]))
                .collect();
            let ids = general_chain(game, lp, &poses, 5);
            game.teleport_to_in_level(
                lp,
                Target::General(ids[0]),
                [8.0, 64.0, 8.0],
                None,
                [false; 3],
                true,
            );
            let last = pos_of(lp, ids[999]);
            assert_eq!(last, Vec3::new(8.0, 64.0 + 999.0 * 0.5, 8.0));
        });
    });
}

#[test]
#[ignore = "daily"]
fn killing_or_removing_a_general_row_keeps_its_passengers_in_the_level() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            for (word, by_command) in [(1, true), (2, false)] {
                let rider = record_tag("mymod:robot", [word, 1, 0, 0], b"", Vec::new());
                let root = record_tag("mymod:robot", [word, 0, 0, 0], b"", vec![rider]);
                game.load_listed(lp, "mymod:robot", None, None, root)
                    .unwrap();
                let (root, rider) = (
                    game.entity(lp, row_id_by_uuid(lp, [word, 0, 0, 0]))
                        .unwrap(),
                    game.entity(lp, row_id_by_uuid(lp, [word, 1, 0, 0]))
                        .unwrap(),
                );

                if by_command {
                    game.kill_target(lp, Target::General(root.id().get()));
                } else {
                    assert!(root.remove(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        mod_api::RemovalReason::Discarded
                    ));
                    assert_eq!(
                        rider.vehicle(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None
                    );
                    game.native_removals_flush(lp);
                }
                assert!(!has_row(lp, root.id().get()));
                assert_eq!(entity_uuid_of(&lp.common.lv.store, root.id().get()), None);
                assert_eq!(
                    root.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    rider.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some([0.5, 64.0, 0.5])
                );
                assert_eq!(
                    rider.vehicle(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
            }
        })
    });
}

struct ObserveDismounts(std::sync::Arc<std::sync::Mutex<Vec<(u32, String)>>>);

#[mod_api::__subscriptions]
impl mod_api::Hooks for ObserveDismounts {
    fn entity_mount(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting {
            self.0
                .lock()
                .unwrap()
                .push((event.entity, event.vehicle_kind.to_owned()));
        }
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn removing_a_vehicle_dismounts_general_and_mob_passengers_immediately_in_order() {
    use sunrise_gameplay::game::server_side::minecarts_server::CartHit;
    use {
        sunrise_gameplay_common::game::minecarts::CartKind,
        sunrise_gameplay_common::game::minecarts::Minecart,
    };

    let dismounts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observer =
        mod_api::ModEntry::new("dismounts", Box::new(ObserveDismounts(dismounts.clone())));
    with_types_and(Some(observer), |game| {
        game.with_turn(|game, lp| {
            let at = Vec3::new(0.5, 64.0, 0.5);
            game.options.dedicated = Some(Vec::new());
            game.build_registries();
            tick_area(game, lp);
            let mut outcomes = Vec::new();
            for (case, vehicle) in [
                "cart damage",
                "cart kill",
                "boat damage",
                "stand damage",
                "mob death",
                "mob death with only a mob rider",
            ]
            .into_iter()
            .zip(71..)
            {
                match case {
                    "boat damage" => {
                        game.admit_new_boat(
                            lp,
                            admit_base(vehicle, "minecraft:oak_boat", at),
                            ColdBase::new(),
                            sunrise_gameplay_common::game::boats_common::Boat::new(
                                "oak".into(),
                                at,
                                0.0,
                            ),
                        );
                    }
                    "stand damage" => {
                        game.admit_new_armor_stand(
                            lp,
                            admit_base(vehicle, "minecraft:armor_stand", at),
                            ColdBase::new(),
                            sunrise_sim::entities::ArmorStand::new(at, 0.0),
                        );
                    }
                    "mob death" | "mob death with only a mob rider" => {
                        admit_mob(game, lp, vehicle, "minecraft:pig", at);
                    }
                    _ => {
                        game.admit_new_cart(
                            lp,
                            admit_base(vehicle, "minecraft:minecart", at),
                            ColdBase::new(),
                            Minecart::new(CartKind::Rideable, at),
                        );
                    }
                }
                let rider_id = if case == "mob death with only a mob rider" {
                    // The occupancy check runs with both the vehicle and its only
                    // rider in the mob tick's lent list, not in Game::mobs.
                    admit_mob(game, lp, 91, "minecraft:pig", at);
                    91
                } else {
                    game.load_listed(
                        lp,
                        "mymod:robot",
                        None,
                        None,
                        record_tag("mymod:robot", [vehicle as i32, 0, 0, 0], b"", Vec::new()),
                    )
                    .unwrap();
                    row_id_by_uuid(lp, [vehicle as i32, 0, 0, 0])
                };
                let rider = game.entity(lp, rider_id).unwrap();
                let vehicle_ref = game.entity(lp, vehicle).unwrap();
                game.entity_start_riding(lp, rider, vehicle_ref, true)
                    .unwrap();
                let mut expected = vec![rider_id];
                if case == "boat damage" {
                    let pig = 90;
                    admit_mob(game, lp, pig, "minecraft:pig", at);
                    game.entity_start_riding(lp, game.entity(lp, pig).unwrap(), vehicle_ref, true)
                        .unwrap();
                    expected.push(pig);
                }
                // A previous general tick has made the passenger index current.
                // No tick is allowed between removal and checking the rider links.
                game.tick_world(lp, true).unwrap();
                match case {
                    "cart damage" => {
                        let key = key_of(lp, vehicle);
                        assert!(game.hurt_cart_result(
                            lp,
                            key,
                            5.0,
                            false,
                            false,
                            CartHit::default()
                        ))
                    }
                    "cart kill" => {
                        assert!(game.as_console(lp, |g, lp| {
                            g.run_command(lp, "kill @e[type=minecraft:minecart]")
                        }))
                    }
                    "boat damage" => {
                        let key = key_of(lp, vehicle);
                        assert!(game.hurt_boat(lp, key, 5.0, false))
                    }
                    "stand damage" => {
                        let key = key_of(lp, vehicle);
                        assert!(game.break_armor_stand_by_anything(lp, key, "minecraft:in_fire", 0))
                    }
                    "mob death" | "mob death with only a mob rider" => {
                        let key = key_of(lp, vehicle);
                        game.with_mob_turn(lp, key, |t| {
                            t.synced.set_health(0.0);
                            t.mob.death_time = 19;
                        })
                        .unwrap();
                        let vehicle_key =
                            sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
                                &lp.common.lv.store,
                                vehicle,
                            )
                            .unwrap();
                        lp.common.lv.bodies.ensure_living_mut(vehicle_key).died = true;
                        game.tick_creature_entities(lp).unwrap();
                    }
                    _ => unreachable!(),
                }
                assert!(
                    game.entity(lp, vehicle).is_none(),
                    "{case} removed the vehicle"
                );
                let still_riding: Vec<_> = expected
                    .iter()
                    .copied()
                    .filter(|&id| {
                        game.entity_is_passenger(lp, game.entity(lp, id).unwrap()) != Some(false)
                    })
                    .collect();
                let actual: Vec<_> = dismounts
                    .lock()
                    .unwrap()
                    .drain(..)
                    .map(|(id, _)| id)
                    .collect();
                outcomes.push((case, still_riding, actual, expected));
            }
            // Primed TNT is not a typed start_riding target, but the real NBT
            // loader admits its passengers. Fuse expiry must let them go too.
            assert!(game.ui.rules.set(
                "tnt_explodes",
                sunrise_game_data::gamerules::Value::Bool(false),
            ));
            game.load_tnt(
                lp,
                Tag::Compound(
                    [
                        ("id".into(), Tag::String("minecraft:tnt".into())),
                        (
                            "Pos".into(),
                            Tag::List(at.components().map(|n| Tag::Double(n.to_bits())).into()),
                        ),
                        ("fuse".into(), Tag::Short(1)),
                        (
                            "Passengers".into(),
                            Tag::List(vec![record_tag(
                                "mymod:robot",
                                [99, 0, 0, 0],
                                b"",
                                Vec::new(),
                            )]),
                        ),
                    ]
                    .into(),
                ),
                None,
            );
            let tnt_key = lp
                .common
                .lv
                .bodies
                .tnts
                .iter()
                .next()
                .map(|(key, _)| key)
                .unwrap();
            let tnt = id_of(lp, tnt_key);
            let rider = row_id_by_uuid(lp, [99, 0, 0, 0]);
            assert_eq!(mount_of(lp, rider), Some(tnt));
            game.tick_world(lp, true).unwrap();
            assert_eq!(lp.common.lv.bodies.tnts.iter().len(), 0);
            assert_eq!(mount_of(lp, rider), None);
            let actual = std::mem::take(&mut *dismounts.lock().unwrap());
            assert_eq!(actual, [(rider, "minecraft:tnt".into())]);
            for (case, still_riding, notifications, expected) in outcomes {
                assert_eq!(
                    (still_riding, notifications),
                    (Vec::new(), expected),
                    "{case}"
                );
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_general_entity_turns_in_place_without_dismounting() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let rider = record_tag("mymod:robot", [9, 9, 9, 9], b"", Vec::new());
            let root = record_tag("mymod:robot", [1, 2, 3, 4], b"", vec![rider]);
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            let (root, rider) = (
                game.entity(lp, row_id_by_uuid(lp, [1, 2, 3, 4])).unwrap(),
                game.entity(lp, row_id_by_uuid(lp, [9, 9, 9, 9])).unwrap(),
            );

            assert!(rider.set_rotation(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                90.0,
                30.0
            ));
            assert_eq!(
                rider.rotation(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([90.0, 30.0])
            );
            assert_eq!(
                rider.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([0.5, 64.0, 0.5])
            );
            assert_eq!(
                rider.vehicle(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(root)
            );
            assert!(!rider.set_rotation(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                f32::NAN,
                0.0
            ));
            assert_eq!(
                rider.rotation(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([90.0, 30.0])
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_general_row_has_its_declared_kind_and_is_selectable_by_type() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            for (key, uuid) in [("mymod:robot", [1, 2, 3, 4]), ("mymod:ghost", [4, 3, 2, 1])] {
                game.load_listed(lp, key, None, None, record_tag(key, uuid, b"", Vec::new()))
                    .unwrap();
            }
            let (robot, ghost) = (
                game.entity(lp, row_id_by_uuid(lp, [1, 2, 3, 4])).unwrap(),
                game.entity(lp, row_id_by_uuid(lp, [4, 3, 2, 1])).unwrap(),
            );
            game.build_registries();

            assert_eq!(
                robot
                    .kind(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .id(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .as_deref(),
                Some("mymod:robot")
            );
            assert_eq!(
                ghost
                    .kind(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .id(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .as_deref(),
                Some("mymod:ghost")
            );
            assert!(game.as_console(lp, |game, lp| {
                game.run_command(lp, "kill @e[type=mymod:robot]")
            }));
            assert_eq!(
                robot.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                ghost.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([0.5, 64.0, 0.5])
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_volume_selector_finds_a_general_rows_box_without_its_origin() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            game.load_listed(
                lp,
                "mymod:robot",
                None,
                None,
                record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new()),
            )
            .unwrap();
            let id = row_ids(lp)[0];
            game.build_registries();
            // The 0.8-wide row is centered at x=0.5. The selector starts at x=0.75,
            // so the edge of the box enters its volume but the position does not.
            assert!(game.as_console(lp, |game, lp| {
                game.run_command(
                    lp,
                    "kill @e[type=mymod:robot,x=0.75,y=64,z=0,dx=0,dy=0,dz=0]",
                )
            }));
            assert!(!has_row(lp, id));
        });
    });
}

/// A tree travels between dimensions with its riders: the source ends with
/// zero rows and stale ids, the destination holds the same tree — same
/// UUIDs, same mount links — with the root placed.
#[test]
#[ignore = "daily"]
fn general_tree_travels_to_another_dimension_with_its_riders() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let grandchild = record_tag("mymod:robot", [8, 8, 8, 8], b"", Vec::new());
            let rider = record_tag("mymod:robot", [9, 9, 9, 9], b"", vec![grandchild]);
            let sibling = record_tag("mymod:robot", [7, 7, 7, 7], b"", Vec::new());
            let root = record_tag("mymod:robot", [1, 2, 3, 4], b"", vec![rider, sibling]);
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            let old_root = row_id_by_uuid(lp, [1, 2, 3, 4]);
            let old_rider = row_id_by_uuid(lp, [9, 9, 9, 9]);
            {
                assert_eq!(
                    game.entity(lp, old_root).unwrap().set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        false
                    ),
                    Ok(true)
                );
            }
            admit_nether(game, lp);
            assert!(send_to_nether(game, lp, old_root, [8.5, 100.0, 8.5], None));
            // The source keeps nothing; its stale ids no longer resolve.
            assert_eq!(row_count(lp), 0);
            for gone in [old_root, old_rider] {
                assert!(game.entity(lp, gone).is_none());
            }
            // The destination holds the same tree, freshly admitted.
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert_eq!(row_count(lp), 4);
            let root = row_id_by_uuid(lp, [1, 2, 3, 4]);
            let rider = row_id_by_uuid(lp, [9, 9, 9, 9]);
            let grandchild = row_id_by_uuid(lp, [8, 8, 8, 8]);
            let sibling = row_id_by_uuid(lp, [7, 7, 7, 7]);
            assert_eq!(mount_of(lp, grandchild), Some(rider));
            assert_eq!(mount_of(lp, sibling), Some(root));
            assert_eq!(mount_of(lp, rider), Some(root));
            assert_eq!(pos_of(lp, root), Vec3::new(8.5, 100.0, 8.5));
            // Every row of the record stood at the same place: each rider arrives with its vehicle.
            for id in row_ids(lp) {
                assert_eq!(pos_of(lp, id), pos_of(lp, root));
            }
            assert!(
                saved_chunk(game, lp, (0, 0)).is_empty(),
                "the live tree remains transient in its destination"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_cross_level_general_tree_applies_each_riders_transition_on_arrival() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let ids = general_chain(
                game,
                lp,
                &[
                    ([0.0, 64.0, 0.0], [0.0, 0.0]),
                    ([1.5, 65.25, -0.5], [30.0, 10.0]),
                ],
                8,
            );
            admit_nether(game, lp);
            assert!(send_to_nether(
                game,
                lp,
                ids[0],
                [8.0, 100.0, 8.0],
                Some([90.0, 20.0])
            ));
            game.set_root_dim(lp, Dim::Nether).unwrap();
            let [root, rider] = [0, 1].map(|n| row_id_by_uuid(lp, [8, n, 0, 0]));
            assert_eq!(pos_of(lp, rider), Vec3::new(9.5, 101.25, 7.5));
            assert_eq!(row_of(lp, rider).rotation, [120.0, 30.0]);
            assert_eq!(mount_of(lp, rider), Some(root));
            assert_eq!(row_of(lp, root).rotation, [90.0, 20.0]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_general_rider_targeted_across_levels_leaves_its_vehicle_first() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let ids = general_chain(
                game,
                lp,
                &[
                    ([0.0, 64.0, 0.0], [0.0, 0.0]),
                    ([0.0, 65.0, 0.0], [0.0, 0.0]),
                ],
                9,
            );
            admit_nether(game, lp);
            assert!(send_to_nether(game, lp, ids[1], [8.0, 100.0, 8.0], None));
            assert_eq!(row_ids(lp), [ids[0]]);
            game.set_root_dim(lp, Dim::Nether).unwrap();
            let moved = row_id_by_uuid(lp, [9, 1, 0, 0]);
            assert_eq!(row_ids(lp), [moved]);
            assert_eq!(mount_of(lp, moved), None);
            assert_eq!(pos_of(lp, moved), Vec3::new(8.0, 100.0, 8.0));
        });
    });
}

/// A refused transfer returns the whole tree: a destination row of one of
/// the tree's UUIDs refuses before anything moves, and the source keeps
/// every row at its place.
#[test]
#[ignore = "daily"]
fn refused_dimension_transfer_returns_the_whole_tree() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            // Seed the destination with a row of the travelling UUID.
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                .unwrap();
            game.load_listed(
                lp,
                "mymod:robot",
                None,
                None,
                record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new()),
            )
            .unwrap();
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                .unwrap();
            let grandchild = record_tag("mymod:robot", [8, 8, 8, 8], b"", Vec::new());
            let rider = record_tag("mymod:robot", [9, 9, 9, 9], b"", vec![grandchild]);
            let sibling = record_tag("mymod:robot", [7, 7, 7, 7], b"", Vec::new());
            let root = record_tag("mymod:robot", [1, 2, 3, 4], b"", vec![rider, sibling]);
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            let snapshot = |lp: &ServerTurn| {
                let mut rows: Vec<_> = row_ids(lp)
                    .into_iter()
                    .map(|id| (id, row_of(lp, id).uuid, pos_of(lp, id)))
                    .collect();
                rows.sort_by_key(|row| row.1);
                rows
            };
            let before = snapshot(&*lp);
            let root_id = row_id_by_uuid(lp, [1, 2, 3, 4]);
            send_to_nether(game, lp, root_id, [8.5, 100.0, 8.5], None);
            let after = snapshot(&*lp);
            assert_eq!(before, after, "the tree returns exactly as it stood");
        });
    });
}

#[test]
#[ignore = "daily"]
fn no_save_rider_is_omitted_from_saved_tree() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let rider = record_tag("mymod:ghost", [9, 9, 9, 9], b"rider", Vec::new());
            let root = record_tag("mymod:robot", [1, 2, 3, 4], b"payload", vec![rider]);
            game.load_listed(lp, "mymod:robot", None, None, root)
                .unwrap();
            assert_eq!(row_count(lp), 2);
            let root_id = row_id_by_uuid(lp, [1, 2, 3, 4]);
            let rider_id = row_id_by_uuid(lp, [9, 9, 9, 9]);
            assert_eq!(mount_of(lp, rider_id), Some(root_id));
            assert_eq!(row_of(lp, root_id).payload_bytes, b"payload");
            assert_eq!(row_of(lp, root_id).payload_version, 3);
            assert_eq!(
                entity_uuid_of(&lp.common.lv.store, root_id),
                Some([1, 2, 3, 4])
            );
            assert_eq!(
                entity_uuid_of(&lp.common.lv.store, rider_id),
                Some([9, 9, 9, 9])
            );
            // One record per root, the rider inside it, the payload as loaded.
            let saved = saved_chunk(game, lp, (0, 0));
            assert_eq!(saved.len(), 1);
            assert!(saved[0].get(format::PASSENGERS).is_none());
            assert_eq!(
                saved[0].get(format::PAYLOAD),
                Some(&Tag::ByteArray(b"payload".to_vec()))
            );
            assert_eq!(
                saved[0].get(format::UUID),
                Some(&Tag::IntArray(vec![1, 2, 3, 4]))
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_general_rider_keeps_minecart_drag_and_pickup_occupied() {
    use {
        sunrise_gameplay_common::game::minecarts::CartKind,
        sunrise_gameplay_common::game::minecarts::Minecart,
    };
    with_types(|game| {
        game.with_turn(|game, lp| {
            let at = Vec3::new(8.5, 64.0, 8.5);
            let cart_id = 5000;
            let pig_id = 5001;
            tick_area(game, lp);
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let rail = registry.default_state("minecraft:powered_rail").unwrap();
            lp.common.lv.world.set(8, 63, 8, stone).unwrap();
            lp.common.lv.world.set(8, 64, 8, rail).unwrap();
            let mut base = admit_base(cart_id, "minecraft:minecart", at);
            base.velocity = Vec3::new(0.0, 0.0, 0.25);
            game.admit_new_cart(
                lp,
                base,
                ColdBase::new(),
                Minecart::new(CartKind::Rideable, at),
            );
            game.load_listed(
                lp,
                "mymod:robot",
                None,
                None,
                record_tag("mymod:robot", [2, 3, 4, 5], b"rider", Vec::new()),
            )
            .unwrap();
            let rider = game.entity(lp, row_ids(lp)[0]).unwrap();
            let cart = game.entity(lp, cart_id).unwrap();
            assert_eq!(game.entity_start_riding(lp, rider, cart, false), Ok(()));
            assert_eq!(
                cart.is_vehicle(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(true)
            );
            assert_eq!(
                collect_entity_visit(|visit| cart.visit_passengers(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    visit
                )),
                Ok(vec![rider])
            );
            // The pig touches the moving cart, but the coincident starting positions
            // mean it applies no initial push to the cart.
            admit_mob(game, lp, pig_id, "minecraft:pig", at);
            game.tick_cart_body(lp, key_of(lp, cart_id)).unwrap();
            // The unpowered rail halves the speed. The occupied cart moves at
            // three quarters of that speed, then uses 0.997 rather than 0.96 drag.
            assert_eq!(pos_of(lp, cart_id).z, at.z + 0.25 * 0.5 * 0.75);
            assert_eq!(vel_of(lp, cart_id).z, 0.25 * 0.5 * 0.997);
            assert_eq!(mount_of(lp, pig_id), None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_general_rider_fills_a_chest_boat_and_keeps_it_from_being_pushed() {
    use sunrise_gameplay_common::game::boats_common::Boat;

    with_types(|game| {
        game.with_turn(|game, lp| {
            let at = Vec3::new(8.5, 64.0, 8.5);
            fixture_resident_column(&mut lp.common.lv.world, (0, 0));
            fixture_resident_column(&mut lp.common.lv.world, (1, 0));
            let (full, empty, pig) = (5000, 5001, 5002);
            game.admit_new_boat(
                lp,
                admit_base(full, "minecraft:oak_chest_boat", at),
                ColdBase::new(),
                Boat::new("oak".into(), at, 0.0).with_chest(),
            );
            let beside = at.add_vector(Vec3::new(1.0, 0.0, 0.0));
            game.admit_new_boat(
                lp,
                admit_base(empty, "minecraft:oak_boat", beside),
                ColdBase::new(),
                Boat::new("oak".into(), beside, 0.0),
            );
            game.load_listed(
                lp,
                "mymod:robot",
                None,
                None,
                record_tag("mymod:robot", [2, 3, 4, 5], b"rider", Vec::new()),
            )
            .unwrap();
            let rider = game.entity(lp, row_ids(lp)[0]).unwrap();
            let boat = game.entity(lp, full).unwrap();
            game.entity_start_riding(lp, rider, boat, false).unwrap();
            game.tick_world(lp, true).unwrap();
            assert_eq!(
                boat.is_vehicle(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(true)
            );
            assert_eq!(
                collect_entity_visit(|visit| boat.visit_passengers(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    visit
                )),
                Ok(vec![rider])
            );

            admit_mob(
                game,
                lp,
                pig,
                "minecraft:pig",
                at.add_vector(Vec3::new(8.0, 0.0, 0.0)),
            );
            let pig = game.entity(lp, pig).unwrap();
            for force in [false, true] {
                assert_eq!(
                    game.entity_start_riding(lp, pig, boat, force),
                    Err(mod_api::StartRidingRefusal::Full),
                );
            }

            // Each boat sees the other. The empty one gets the impulse in both
            // directions of the contact; the boat with the general rider gets none.
            let pushed = Vec3::new(f64::from(0.05_f32), 0.0, 0.0);
            for id in [full, empty] {
                set_velocity(game, lp, empty, [0.0; 3]);
                let key = key_of(lp, id);
                game.boat_contacts(lp, key);
                assert_eq!(vel_of(lp, full), Vec3::ZERO);
                assert_eq!(vel_of(lp, empty), pushed);
            }
        })
    });
}

/// `Entity.saveWithoutId` and `Entity.load`: a general record's `CustomName` and
/// `CustomNameVisible` survive the save format, `CustomNameVisible` is written only when set,
/// and a record saved without either loads with no name and false.
#[test]
fn a_general_records_custom_name_survives_save_and_load() {
    let mut record = GeneralEntityRecord {
        position: [0.5, 64.0, 0.5],
        velocity: [0.0; 3],
        rotation: [0.0; 2],
        owner: None,
        custom_name: Some(Text::colored("Grumbles", 0xFF5555)),
        custom_name_visible: true,
        base: Default::default(),
        on_ground: false,
        fall_distance: 0.0,
        uuid: [1, 2, 3, 4],
        envelope: GeneralTypeEnvelope {
            type_key: "mymod:robot".to_owned(),
            payload_version: 3,
            payload_bytes: Vec::new(),
        },
        passengers: Vec::new(),
    };
    let tag = record.to_tag();
    assert_eq!(tag.get("CustomNameVisible"), Some(&Tag::Byte(1)));
    assert_eq!(record_from_compound(&tag).unwrap(), record);

    record.custom_name_visible = false;
    let tag = record.to_tag();
    assert_eq!(tag.get("CustomNameVisible"), None);
    assert_eq!(record_from_compound(&tag).unwrap(), record);

    // An old record never wrote either key.
    record.custom_name = None;
    let old = record.to_tag();
    assert_eq!(old.get("CustomName"), None);
    let loaded = record_from_compound(&old).unwrap();
    assert_eq!(loaded.custom_name, None);
    assert!(!loaded.custom_name_visible);
}

/// `Entity.saveWithoutId` and `Entity.load`: a general record's `NoGravity`, `OnGround` and
/// `fall_distance` survive the save format, `NoGravity` is written only when set, and a record
/// saved before they existed loads with false, false and no fall.
#[test]
fn a_general_records_no_gravity_ground_and_fall_survive_save_and_load() {
    let mut record = GeneralEntityRecord {
        position: [0.5, 64.0, 0.5],
        velocity: [0.0; 3],
        rotation: [0.0; 2],
        owner: None,
        custom_name: None,
        custom_name_visible: false,
        base: sunrise_gameplay_common::game::native_entity_base::NativeEntityBase {
            no_gravity: true,
            ..Default::default()
        },
        on_ground: true,
        fall_distance: 2.5,
        uuid: [1, 2, 3, 4],
        envelope: GeneralTypeEnvelope {
            type_key: "mymod:robot".to_owned(),
            payload_version: 3,
            payload_bytes: Vec::new(),
        },
        passengers: Vec::new(),
    };
    let tag = record.to_tag();
    assert_eq!(tag.get("NoGravity"), Some(&Tag::Byte(1)));
    assert_eq!(tag.get("OnGround"), Some(&Tag::Byte(1)));
    assert_eq!(
        tag.get("fall_distance"),
        Some(&Tag::Double(2.5f64.to_bits()))
    );
    assert_eq!(record_from_compound(&tag).unwrap(), record);

    record.base.no_gravity = false;
    record.on_ground = false;
    let tag = record.to_tag();
    assert_eq!(tag.get("NoGravity"), None);
    assert_eq!(tag.get("OnGround"), Some(&Tag::Byte(0)));
    assert_eq!(record_from_compound(&tag).unwrap(), record);

    // An old record never wrote any of the three keys.
    record.base.no_gravity = true;
    record.on_ground = true;
    let Tag::Compound(mut old) = record.to_tag() else {
        panic!("a record is a compound");
    };
    for key in ["NoGravity", "OnGround", "fall_distance"] {
        assert!(
            old.remove(&sunrise_core::nbt::JavaString::from(key))
                .is_some()
        );
    }
    let loaded = record_from_compound(&Tag::Compound(old)).unwrap();
    assert!(!loaded.base.no_gravity);
    assert!(!loaded.on_ground);
    assert_eq!(loaded.fall_distance, 0.0);
}

/// `Entity.load`'s `getDoubleOr("fall_distance", 0.0)` reads any number and takes the default for
/// another tag, where the record's own fields would refuse: a wrong-typed fall distance loads as zero.
#[test]
fn a_general_records_fall_distance_reads_any_number_and_defaults_otherwise() {
    let record = GeneralEntityRecord {
        position: [0.5, 64.0, 0.5],
        velocity: [0.0; 3],
        rotation: [0.0; 2],
        owner: None,
        custom_name: None,
        custom_name_visible: false,
        base: Default::default(),
        on_ground: false,
        fall_distance: 2.5,
        uuid: [1, 2, 3, 4],
        envelope: GeneralTypeEnvelope {
            type_key: "mymod:robot".to_owned(),
            payload_version: 3,
            payload_bytes: Vec::new(),
        },
        passengers: Vec::new(),
    };
    let with = |value: Tag| {
        let Tag::Compound(mut map) = record.to_tag() else {
            panic!("a record is a compound");
        };
        map.insert("fall_distance".into(), value);
        record_from_compound(&Tag::Compound(map))
            .unwrap()
            .fall_distance
    };
    assert_eq!(with(Tag::Int(3)), 3.0);
    assert_eq!(with(Tag::Float(1.5f32.to_bits())), 1.5);
    assert_eq!(with(Tag::String("far".into())), 0.0);
    assert_eq!(with(Tag::List(Vec::new())), 0.0);
}

/// A live general row's name and visibility: loaded from its save, read through its handle
/// (`EntityRef::name` and the styled `EntityRef::custom_name`), matched by `@e[name=...]` (an
/// unnamed row is not), changed by a mod and saved again.
#[test]
#[ignore = "daily"]
fn a_general_rows_custom_name_is_read_selected_and_saved() {
    use sunrise_gameplay_common::game::api_values::TryIntoApi;
    with_types(|game| {
        game.with_turn(|game, lp| {
            fixture_resident_column(&mut lp.common.lv.world, (0, 0));
            let mut named = record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new());
            if let Tag::Compound(map) = &mut named {
                map.insert("CustomName".into(), Tag::String("Grumbles".into()));
                map.insert("CustomNameVisible".into(), Tag::Byte(1));
            }
            game.load_listed(lp, "mymod:robot", None, None, named)
                .unwrap();
            let plain = record_tag("mymod:robot", [4, 3, 2, 1], b"", Vec::new());
            game.load_listed(lp, "mymod:robot", None, None, plain)
                .unwrap();
            let named_id = row_id_by_uuid(lp, [1, 2, 3, 4]);
            let plain_id = row_id_by_uuid(lp, [4, 3, 2, 1]);
            let (named, plain) = (
                game.entity(lp, named_id).unwrap(),
                game.entity(lp, plain_id).unwrap(),
            );
            game.build_registries();

            assert_eq!(
                named
                    .name(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .as_deref(),
                Some("Grumbles")
            );
            assert_eq!(
                named
                    .custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                Some(mod_api::Text::literal("Grumbles"))
            );
            assert_eq!(
                named.custom_name_visible(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(true)
            );
            assert_ne!(
                plain
                    .name(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .as_deref(),
                Some("Grumbles")
            );
            assert_eq!(
                plain
                    .custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                None
            );
            assert_eq!(
                plain.custom_name_visible(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(false)
            );

            // A mod names the unnamed row; the save and the selector follow.
            let name: mod_api::Text = Text::colored("Rumbles", 0x55FF55).try_into_api().unwrap();
            assert!(
                plain
                    .set_custom_name(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(name.clone())
                    )
                    .unwrap()
            );
            assert!(plain.set_custom_name_visible(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                true
            ));
            assert_eq!(
                plain
                    .name(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .as_deref(),
                Some("Rumbles")
            );
            assert_eq!(
                plain
                    .custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                Some(name)
            );
            let saved = game.general_tree_nbt(lp, plain_id, false).unwrap();
            let loaded = record_from_compound(&saved).unwrap();
            assert_eq!(loaded.custom_name, Some(Text::colored("Rumbles", 0x55FF55)));
            assert!(loaded.custom_name_visible);

            assert!(
                plain
                    .set_custom_name(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        None
                    )
                    .unwrap()
            );
            assert!(plain.set_custom_name_visible(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                false
            ));
            assert_eq!(
                plain
                    .custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                None
            );
            let saved = game.general_tree_nbt(lp, plain_id, false).unwrap();
            assert_eq!(saved.get("CustomName"), None);
            assert_eq!(saved.get("CustomNameVisible"), None);

            assert!(game.as_console(lp, |game, lp| {
                game.run_command(lp, "kill @e[name=Grumbles]")
            }));
            assert!(!has_row(lp, named_id));
            assert!(has_row(lp, plain_id));
        });
    });
}

/// The selectors every entity answers (`type=`, `distance=`, `@n`, a UUID) also reach a
/// general row.
#[test]
#[ignore = "daily"]
fn a_general_row_answers_distance_nearest_and_uuid_selectors() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            for chunk in [(0, 0), (2, 0), (5, 0)] {
                fixture_resident_column(&mut lp.common.lv.world, chunk);
            }
            for (at, uuid) in [
                (0.5, [1, 2, 3, 4]),
                (40.5, [5, 6, 7, 8]),
                (80.5, [9, 10, 11, 12]),
            ] {
                let mut tag = record_tag("mymod:robot", uuid, b"", Vec::new());
                if let Tag::Compound(map) = &mut tag {
                    map.insert(
                        format::POSITION.into(),
                        Tag::List(
                            [at, 64.0, 0.5]
                                .map(|p| Tag::Double(f64::to_bits(p)))
                                .to_vec(),
                        ),
                    );
                }
                game.load_listed(lp, "mymod:robot", None, None, tag)
                    .unwrap();
            }
            let near = row_id_by_uuid(lp, [1, 2, 3, 4]);
            let far = row_id_by_uuid(lp, [5, 6, 7, 8]);
            let last = row_id_by_uuid(lp, [9, 10, 11, 12]);
            game.build_registries();
            // `distance=..5` from the origin reaches only the near row.
            assert!(game.as_console(lp, |game, lp| {
                game.run_command(
                    lp,
                    "execute positioned 0.5 64 0.5 run kill @e[type=mymod:robot,distance=..5]",
                )
            }));
            assert!(!has_row(lp, near));
            assert!(has_row(lp, far));
            // `@n` from beside the far row picks it.
            assert!(game.as_console(lp, |game, lp| {
                game.run_command(
                    lp,
                    "execute positioned 41 64 0.5 run kill @n[type=mymod:robot]",
                )
            }));
            assert!(!has_row(lp, far));
            // A UUID names one row.
            assert!(game.as_console(lp, |game, lp| {
                game.run_command(lp, "kill 00000009-0000-000a-0000-000b0000000c")
            }));
            assert!(!has_row(lp, last));
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt2 as _;

use sunrise_gameplay_common::game::piston_push::PistonPushGameExt1 as _;

/// #5082: Base-state handle edits use vanilla NBT keys, and fire immunity suppresses burning.
#[test]
#[ignore = "daily"]
fn a_general_entitys_base_state_round_trips_through_its_handle_and_record() {
    with_types(|game| {
        game.with_turn(|game, lp| {
            let ids = general_chain(game, lp, &[([0.0, 64.0, 0.0], [0.0, 0.0])], 11);
            let handle = game.entity(lp, ids[0]).unwrap();
            assert_eq!(
                handle.fire_ticks(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0)
            );
            assert!(handle.set_remaining_fire_ticks(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                40
            ));
            assert!(handle.set_silent(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                true
            ));
            assert!(handle.set_glowing(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                true
            ));
            assert!(handle.set_no_gravity(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                true
            ));
            assert!(handle.set_invulnerable(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                true
            ));
            assert_eq!(
                handle.is_on_fire(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(true)
            );
            assert_eq!(
                handle.fire_immune(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(false)
            );
            let Tag::Compound(saved) = game.general_row_record(lp, ids[0], false).unwrap().to_tag()
            else {
                panic!("a record saves as a compound");
            };
            assert_eq!(
                saved.get(&mod_api::JavaString::from("Fire")),
                Some(&Tag::Short(40))
            );
            assert_eq!(
                saved.get(&mod_api::JavaString::from("Invulnerable")),
                Some(&Tag::Byte(1))
            );
            for key in ["Silent", "Glowing", "NoGravity"] {
                assert_eq!(
                    saved.get(&mod_api::JavaString::from(key)),
                    Some(&Tag::Byte(1)),
                    "{key}"
                );
            }
            assert!(
                handle
                    .clear_fire(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
            );
            assert_eq!(
                handle.fire_ticks(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0)
            );

            let tag = record_tag("mymod:blaze", [11, 12, 13, 14], b"", Vec::new());
            game.load_listed(lp, "mymod:blaze", None, None, tag)
                .unwrap();
            let blaze = game
                .entity(lp, row_id_by_uuid(lp, [11, 12, 13, 14]))
                .unwrap();
            assert!(blaze.set_remaining_fire_ticks(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                40
            ));
            assert_eq!(
                blaze.fire_immune(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(true)
            );
            assert_eq!(
                blaze.is_on_fire(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(false)
            );
        });
    });
}

/// A general row tracks silence and no-gravity as `Entity.DATA_SILENT` and `DATA_NO_GRAVITY`.
#[test]
#[ignore = "daily"]
fn a_general_rows_silent_and_no_gravity_are_tracked_to_clients() {
    use sunrise_gameplay::game::server_side::lan_particles::tests::test_hub;
    use sunrise_protocol::entity_data::{Value, serializer};
    use sunrise_sim::lan::entity::TrackSource as _;
    use sunrise_sim::lan::track::{TrackKey, TrackTag};
    with_types(|game| {
        game.with_turn(|game, lp| {
            fixture_resident_column(&mut lp.common.lv.world, (0, 0));
            let (hub, _, _) = test_hub("GeneralSync", Vec::new(), None);
            game.install_test_hub(lp, hub);
            let mut tag = record_tag("mymod:robot", [1, 2, 3, 4], b"", Vec::new());
            if let Tag::Compound(map) = &mut tag {
                map.insert("Silent".into(), Tag::Byte(1));
                map.insert("NoGravity".into(), Tag::Byte(1));
            }
            game.load_listed(lp, "mymod:robot", None, None, tag)
                .unwrap();
            let id = lp
                .common
                .lv
                .store
                .iter_live_bases()
                .map(|(_, base)| base.id.get())
                .collect::<Vec<_>>();
            let [id] = id.as_slice() else {
                panic!("one row tracked");
            };
            let row = TrackKey::Entity(TrackTag { id: *id });
            let dirty_meta = game
                .with_lan_live(lp, |live, _| {
                    live.drain_dirty(
                        row,
                        sunrise_sim::lan::entity::RowDirt {
                            data: true,
                            attributes: true,
                        },
                    )
                    .data
                })
                .expect("a hub at rest");
            for index in [4, 5] {
                assert!(
                    dirty_meta
                        .iter()
                        .any(|entry| entry.to_wire()
                            == (index, serializer::BOOLEAN, Value::Bool(true))),
                    "{index}: {:?}",
                    dirty_meta
                );
            }
        })
    });
}
