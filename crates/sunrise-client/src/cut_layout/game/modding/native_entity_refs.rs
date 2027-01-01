#[cfg(test)]
#[path = "native_entity_refs/level_uuid_tests.rs"]
pub(crate) mod level_uuid_tests;
#[cfg(test)]
#[path = "native_entity_refs/parked_entities_tests.rs"]
pub(crate) mod parked_entities_tests;
#[cfg(test)]
#[path = "native_entity_refs/roll_loot_tests.rs"]
pub(crate) mod roll_loot_tests;

#[cfg(test)]
pub(crate) mod general_handle_tests {
    use super::tests::with_game;
    use mod_api::{EntityRef, WorldEpoch};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_gameplay_common::game::general::GeneralRow;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5;

    fn admit_row(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        uuid: [i32; 4],
        fall: f64,
    ) -> sunrise_sim::store::key::EntityKey {
        use sunrise_sim::store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
            entity_store::FamilyBody,
        };
        let kind = mod_api::__private::entity_types::MARKER;
        let at = Vec3::new(0.5, 64.0, 0.5);
        let row = row(uuid, fall);
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            uuid,
            at,
            DEFAULT_MAX_AIR,
        );
        base.fall_distance = fall;
        game.server.next_entity = game.server.next_entity.max(id);
        game.remember_uuid(
            lp,
            id,
            Some(uuid),
            &sunrise_core::nbt::Tag::Compound(Default::default()),
        );
        let bounds = row.bounds_at(at);
        sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies, key| {
                bodies.general.insert(key, row);
            },
        )
        .expect("the fixture row's id and UUID are free")
    }

    fn row(uuid: [i32; 4], fall: f64) -> GeneralRow {
        GeneralRow {
            uuid,
            type_slot: 0,
            previous: Vec3::new(0.5, 64.0, 0.5),
            rotation: [0.0, 0.0],
            previous_rotation: [0.0, 0.0],
            owner: None,
            fall_distance: fall,
            custom_name: None,
            custom_name_visible: false,
            base: Default::default(),
            on_ground: false,
            tick_count: 0,
            no_physics: false,
            horizontal_collision: false,
            vertical_collision: false,
            vertical_collision_below: false,
            fluids: Default::default(),
            under_water: false,
            payload_version: 1,
            payload_bytes: Vec::new(),
            boarding_cooldown: 0,
            attachment_lifetime: Default::default(),
        }
    }

    /// #792's stale-handle row, as the id counter really behaves: a removed
    /// row's handle refuses, and the next row never reuses the id — ids come
    /// from the game's one monotonic counter (`take_entity_id`,
    /// game/network/lan_entities.rs:25: `next_entity += 1`, never decreased,
    /// and `EntityRef`'s contract says ids are never reused while the world
    /// is open), so the old handle has nothing to latch onto. Red without
    /// the resident lookup refusing a gone id: the old handle would resolve.
    #[test]
    #[ignore = "daily"]
    fn removed_general_row_refuses_its_handle_and_the_next_row_takes_a_new_id() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_client::chunk::Chunk::empty(0, 0)),
                );
                let uuid = [21, 22, 23, 24];
                admit_row(game, lp, 42, uuid, 7.0);
                let handle = game.entity(lp, 42).expect("the row became a handle");
                assert_eq!(handle.id().get(), 42);
                assert!(game.native_entity_target(lp, handle).is_some());

                // The row leaves; the handle refuses.
                assert!(game.entity_remove(lp, handle, mod_api::RemovalReason::Discarded));
                assert!(game.entity(lp, 42).is_none());
                assert!(game.native_entity_target(lp, handle).is_none());

                // The next row is id 43 — the counter moved on, the same UUID
                // notwithstanding — and the old handle still refuses.
                let next_key = admit_row(game, lp, 43, uuid, 7.0);
                let fresh = game.entity(lp, 43).expect("the next row became a handle");
                assert_ne!(fresh.id(), handle.id());
                assert!(
                    game.native_entity_target(lp, handle).is_none(),
                    "the old handle resolved the next row"
                );
                let target = game
                    .native_entity_target(lp, fresh)
                    .expect("the next row's handle resolves");
                assert!(matches!(target, Target::General(43)));
                let next = lp
                    .common
                    .lv
                    .bodies
                    .general
                    .get(next_key)
                    .expect("the next row is in its list");
                assert_eq!(next.fall_distance, 7.0);
            });
        });
    }

    /// A handle from an earlier epoch of the world — what a reload's restore
    /// of the same UUID leaves in a mod's hands — refuses by the epoch check
    /// alone, before any row is consulted.
    #[test]
    #[ignore = "daily"]
    fn general_handle_of_an_earlier_epoch_refuses_by_the_epoch_check() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_client::chunk::Chunk::empty(0, 0)),
                );
                admit_row(game, lp, 42, [21, 22, 23, 24], 7.0);
                let handle = game.entity(lp, 42).expect("the row became a handle");
                assert!(game.native_entity_target(lp, handle).is_some());
                // A reload opens a new epoch; a handle minted against the old one
                // refuses even though a row of the same UUID and id is resident.
                let stale = EntityRef::new(
                    WorldEpoch::new(handle.epoch().get() + 1),
                    handle.id(),
                    mod_api::Incarnation::ENTITY,
                );
                assert!(game.native_entity_target(lp, stale).is_none());
            });
        });
    }
}

#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod tests {
    pub use sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood;

    /// Allocate `guest`'s player record in the game's players and list the guest.
    #[cfg(test)]
    pub(crate) fn push_guest(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        mut guest: sunrise_sim::lan::guest::Guest,
    ) {
        guest.player = game
            .server
            .players
            .allocate_with(
                sunrise_sim::lan::ActorIdentity {
                    conn: guest.conn,
                    uuid: guest.uuid,
                    entity_id: guest.entity_id,
                    fake: guest.is_fake(),
                    name: guest.name.as_str().into(),
                },
                sunrise_gameplay::game::server_side::PlayerRecord::for_guest(),
            )
            .unwrap();
        let hub = &mut game.server.lan.as_mut().unwrap().hub;
        hub.guests.push(guest, &mut game.server.players);
    }
    #[cfg(test)]
    pub use sunrise_gameplay::game::native_entity_refs::tests::{
        bind_local_player, collect_all_entities, collect_entities_in, collect_game_entities_in,
        lever_on, piston_pulls_above,
    };
    #[cfg(not(feature = "client"))]
    pub use sunrise_gameplay::game::native_entity_refs::tests::{
        with_game, with_game_at, with_game_role, with_resident_game,
    };
    #[cfg(test)]
    use sunrise_gameplay_common::game::GameGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::SideGame as _;
    #[cfg(test)]
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_level_refs_common::NativeLevelRefsCommonGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycleCommonGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_player_food::NativePlayerFoodGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt1;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt3;
    #[cfg(test)]
    pub use sunrise_gameplay_common::game::test_fixtures::{
        fixture_root, record_key, run_fresh_cases,
    };
    #[cfg(test)]
    use sunrise_gameplay_common::{game_side, world_biomes};

    #[cfg(test)]
    #[allow(unused_imports)]
    use core::ops::ControlFlow;
    #[cfg(test)]
    #[allow(unused_imports)]
    use mod_api::__private::game::*;
    #[cfg(test)]
    #[allow(unused_imports)]
    use mod_api::{EntityRef, LevelReadError, LevelRef};
    #[cfg(test)]
    #[allow(unused_imports)]
    use sunrise_gameplay_common::game::api_values::TryIntoApi;

    // Keep the handle and direct Game routes separate when collecting for assertions.
    /// A child run with a name no test has fails the parent instead of passing vacuously.
    #[test]
    #[ignore = "daily"]
    #[should_panic(expected = "matched no test of that name")]
    fn a_fresh_case_whose_name_matches_no_test_fails() {
        run_fresh_cases(
            "game::server_side::native_entity_refs::tests::no_test_has_this_name",
            "SUNRISE_NO_MATCH_CHILD",
            &["missing"],
        );
    }

    /// The parent runs and checks an isolated child; the child loads the Part fixtures' types.
    #[cfg(test)]
    pub(crate) fn declared_part_root(name: &str) -> Option<std::path::PathBuf> {
        if run_fresh_cases(name, "SUNRISE_DECLARED_PART_GAME_CHILD", &["valid"]) {
            return None;
        }
        let _mods = mod_platform::__private::part_tests::game_thread();
        let base = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let root = sunrise_gameplay_common::game::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_path_buf();
        // game_thread installs a small synthetic key table for API-only tests.
        // This fixture loads a real resource graph: resolve its complete keys first.
        let (registry, _) = sunrise_world::level::data::load_registry_with_flags(&root).unwrap();
        let ids: std::collections::HashSet<_> = (0..registry.len())
            .map(|i| {
                registry
                    .state(sunrise_world::registry::BlockStateId(i as u32))
                    .unwrap()
                    .name
                    .clone()
            })
            .collect();
        crate::game::api_values::register_game_keys(ids);
        Some(root)
    }

    #[cfg(feature = "client")]
    pub(crate) use super::super::super::native_item_places_test_support::{
        with_client_game, with_game,
    };
    #[cfg(all(test, feature = "client"))]
    pub(crate) use super::super::super::native_item_places_test_support::{
        with_game_at, with_game_role, with_game_role_client, with_resident_game,
        with_uncached_client_game,
    };

    /// The live entity `id` names in this level.
    #[cfg(test)]
    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<sunrise_sim::store::key::EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    /// Admits `mob` at the origin under a freshly minted id, returning that id and its key.
    #[cfg(test)]
    fn admit_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        mob: sunrise_sim::mobs::Mob,
    ) -> (u32, sunrise_sim::store::key::EntityKey) {
        use sunrise_sim::store::{base::DEFAULT_MAX_AIR, base::EntityBase, cold::ColdBase};
        let id = game.take_entity_id();
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            sunrise_core::geometry::Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        (id, game.admit_new_mob(lp, base, ColdBase::new(), mob))
    }

    #[test]
    #[ignore = "daily"]
    fn typed_uuid_and_nbt_reads_follow_the_entity_level() {
        with_game(|game| {
            game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            // with_game prepares lifecycle, not world-open command registries.
            // execute in and summon must resolve real dimension and entity keys.
            game.build_registries();
            let words = [7, 0, 0, 3];
            let uuid = (7u128 << 96) | 3;
            // Harness commands use the console boundary; setting dedicated
            // options alone does not grant the command parser operator rights.
            assert!(game.as_console(lp, |game, lp| game.run_command(lp,
                "execute in minecraft:the_nether run summon cow 8.5 70 8.5 {UUID:[I;7,0,0,3],NoAI:1b}"
            )));
            let original = lp.common.lv.dim();
            (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                && !game.common.options.execution_role.is_client())
            .then_some(lp.common.lv.dim())
            .filter(|_| game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether).is_ok())
            .expect("entered Nether");
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_client::chunk::Chunk::empty(0, 0)),
            );
            let id = lp.common.lv.store.iter_live_bases().find(|(_, b)| b.uuid == words).map(|(_, b)| b.id.get()).unwrap();
            let entity = game.entity(lp, id).unwrap();
            assert_eq!(game.entity_uuid(lp, entity), Some(uuid));
            let nbt = game.entity_nbt(lp, entity).unwrap();
            assert_eq!(
                nbt.get_str("NoAI"),
                Some(&sunrise_core::nbt::Tag::Byte(1))
            );
            assert!(!nbt.contains_key(&"id".into()));
            (lp.common.lv.dim() != original && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, original).is_ok())
                .expect("entered original");
            assert_eq!(game.entity_nbt(lp, entity), None);
            (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                && !game.common.options.execution_role.is_client())
            .then_some(lp.common.lv.dim())
            .filter(|_| game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether).is_ok())
            .expect("entered Nether");
            assert_eq!(game.entity_uuid(lp, entity), Some(uuid));
            assert_eq!(game.entity_nbt(lp, entity), Some(nbt));
            (lp.common.lv.dim() != original && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, original).is_ok())
                .expect("entered original");
            assert_eq!(lp.common.lv.dim(), original);
        });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_part_allows_weak_power_in_real_game_level() {
        use std::sync::Arc;
        use sunrise_core::position::BlockPos;
        use sunrise_level::chunk::Chunk;

        mod_platform::__private::part_tests::weak_power_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let glass = registry.default_state("minecraft:glass").unwrap();
                let source = registry
                    .resolve(&sunrise_world::chunk::BlockState {
                        name: "minecraft:lever".into(),
                        properties: [("face", "wall"), ("facing", "east"), ("powered", "true")]
                            .into_iter()
                            .map(|(key, value)| (key.into(), value.into()))
                            .collect(),
                    })
                    .unwrap();
                let pos = BlockPos::new(5, 64, 5);
                lp.common.lv.world.set(5, 64, 5, glass).unwrap();
                lp.common.lv.world.set(6, 64, 5, source).unwrap();
                let signal = game.with_level(lp, |b, level, ticks| {
                    b.best_neighbor_signal(level, ticks, BlockPos::new(pos.x - 1, pos.y, pos.z))
                });
                assert_eq!(signal, 15);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_placement_view_reads_redstone_and_collision_shapes() {
        use mod_api::{Direction, LevelHost};
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;

        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let glass = registry.default_state("minecraft:glass").unwrap();
                let stone = registry.default_state("minecraft:stone").unwrap();
                let lever = registry
                    .resolve(&sunrise_world::chunk::BlockState {
                        name: "minecraft:lever".into(),
                        properties: [("face", "wall"), ("facing", "east"), ("powered", "true")]
                            .into_iter()
                            .map(|(key, value)| (key.into(), value.into()))
                            .collect(),
                    })
                    .unwrap();
                lp.common.lv.world.set(5, 64, 5, glass).unwrap();
                lp.common.lv.world.set(6, 64, 5, lever).unwrap();
                lp.common.lv.world.set(9, 64, 5, stone).unwrap();
                game.with_level(lp, |_, level, ticks| {
                    let view = level.view(ticks);
                    // The glass has a powered lever on its east side; the stone nothing.
                    assert_eq!(view.has_neighbor_signal([5, 64, 5]), Some(true));
                    assert_eq!(view.best_neighbor_signal([5, 64, 5]), Some(15));
                    assert_eq!(view.signal([5, 64, 5], Direction::East), Some(0));
                    assert_eq!(view.direct_signal_to([5, 64, 5]), Some(15));
                    assert_eq!(view.has_neighbor_signal([9, 64, 5]), Some(false));
                    // The same reads from the level itself have no ticks to ask.
                    assert_eq!(LevelHost::has_neighbor_signal(&*level, [5, 64, 5]), None);
                    // A full block's collision box, none for air, nothing for an unloaded position.
                    for host in [&view as &dyn LevelHost, &*level] {
                        assert_eq!(
                            host.collision_shape([9, 64, 5])
                                .map(|shape| shape.boxes().collect::<Vec<_>>()),
                            Some(vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
                        );
                        assert!(host.collision_shape([9, 70, 5]).unwrap().is_empty());
                        assert!(host.collision_shape([160, 64, 5]).is_none());
                    }
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_soil_part_answers_for_the_plants_above_it_in_a_real_game_level() {
        use std::sync::Arc;
        use sunrise_core::position::BlockPos;
        use sunrise_level::chunk::Chunk;

        // The fixture's parts: glass sustains any plant, grass sustains none.
        mod_platform::__private::part_tests::sustain_plant_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let state = |name: &str| registry.default_state(name).unwrap();
                let dandelion = state("minecraft:dandelion");
                let survives = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                                lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                                soil: &str| {
                    lp.common.lv.world.set(5, 64, 5, state(soil)).unwrap();
                    game.with_level(lp, |b, level, ticks| {
                        b.can_survive(level, ticks, BlockPos::new(5, 65, 5), dandelion)
                    })
                };
                // Allow: vanilla refuses a dandelion on glass; the soil's part lets it stand.
                assert!(survives(game, lp, "minecraft:glass"));
                // Deny: vanilla lets a dandelion stand on grass; the soil's part refuses it.
                assert!(!survives(game, lp, "minecraft:grass_block"));
                // Default: soils with no part answer as vanilla's plant rule does.
                assert!(survives(game, lp, "minecraft:dirt"));
                assert!(!survives(game, lp, "minecraft:stone"));
                // A non-authoritative copy of the level asks the part too (the client side itself is
                // covered by `client_placement_prediction_asks_placement_and_survival_parts`).
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                game.options.dedicated = None;
                assert!(survives(game, lp, "minecraft:glass"));
                assert!(!survives(game, lp, "minecraft:grass_block"));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_block_part_decides_whether_the_tool_harvests() {
        use std::sync::Arc;
        use sunrise_core::{geometry::Vec3, position::ChunkPos};
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::motion::PlayerMotion;

        // The fixture's parts: stone is harvested by any tool, dirt by none.
        mod_platform::__private::part_tests::harvest_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                let scratch = std::env::temp_dir().join(format!(
                    "sunrise-harvest-part-{}-{:?}",
                    std::process::id(),
                    std::thread::current().id()
                ));
                std::fs::create_dir_all(&scratch).unwrap();
                game.server.session.install_fixture_root(scratch.clone());
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(4.5, 62.0, 4.5)));
                lp.common.pl.player.as_mut().unwrap().ground.on_ground = true;
                lp.common.pl.creative = false;
                game.build_registries();
                game.set_allow_commands(true);
                assert!(game.run_command(lp, "gamemode survival"));
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(0, 0))
                    .unwrap();
                let registry = game.pack.assets.registry;
                let pos = [5, 63, 4];
                // The dig's progress and the drops of a break by bare hand: (block, its hardness, what
                // vanilla drops by hand, and what the drop is). Vanilla's own rule: a block that
                // requires a tool drops nothing by hand, and the dig is 3.33 times slower for it.
                for (block, hardness, part, by_hand, drop) in [
                    // Stone needs a pickaxe; the part harvests it anyway.
                    (
                        "minecraft:stone",
                        1.5_f32,
                        Some(true),
                        false,
                        "minecraft:cobblestone",
                    ),
                    // Dirt needs none; the part refuses it.
                    ("minecraft:dirt", 0.5, Some(false), true, "minecraft:dirt"),
                    // No part: vanilla's rule alone, both ways.
                    (
                        "minecraft:cobblestone",
                        2.0,
                        None,
                        false,
                        "minecraft:cobblestone",
                    ),
                    ("minecraft:grass_block", 0.6, None, true, "minecraft:dirt"),
                ] {
                    let state = registry.default_state(block).unwrap();
                    let harvest = !part.unwrap_or(by_hand);
                    lp.common
                        .lv
                        .world
                        .set(pos[0], pos[1], pos[2], state)
                        .unwrap();
                    let divisor = if harvest { 30.0 } else { 100.0 };
                    assert_eq!(
                        game.destroy_progress(lp, pos),
                        1.0 / hardness / divisor,
                        "{block}"
                    );
                    lp.common.lv.bodies.items = Default::default();
                    game.break_block(lp, pos).unwrap();
                    let dropped = lp
                        .common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .map(|(_, item)| item)
                        .any(|item| &*item.stack.item == drop);
                    assert_eq!(dropped, harvest, "{block}: drops {drop}");
                }
                std::fs::remove_dir_all(scratch).unwrap();
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_handle_reads_redstone_as_signal_getter_does() {
        use sunrise_core::geometry::Direction::{East, North, West};

        with_game(|game| {
            game.with_turn(|game, lp| {
                lever_on(game, lp, "minecraft:stone");
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let (stone, lever, beside, far) = ([5, 64, 5], [6, 64, 5], [4, 64, 5], [5, 64, 9]);
                // A powered lever: weak 15 every way, strong 15 only into the block it hangs on,
                // which lies the way it faces from that block (LeverBlock.getDirectSignal).
                assert_eq!(
                    level.signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        lever,
                        North
                    ),
                    Some(15)
                );
                assert_eq!(
                    level.direct_signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        lever,
                        East
                    ),
                    Some(15)
                );
                assert_eq!(
                    level.direct_signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        lever,
                        North
                    ),
                    Some(0)
                );
                // Stone conducts the strong power to the block west of it.
                assert_eq!(
                    level.direct_signal_to(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        stone
                    ),
                    Some(15)
                );
                assert_eq!(
                    level.signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        stone,
                        West
                    ),
                    Some(15)
                );
                assert_eq!(
                    level.best_neighbor_signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        beside
                    ),
                    Some(15)
                );
                assert!(level.has_neighbor_signal(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    beside
                ));
                // Nothing gives strong power into `beside`, and nothing reaches `far`.
                assert_eq!(
                    level.direct_signal_to(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        beside
                    ),
                    Some(0)
                );
                assert_eq!(
                    level.best_neighbor_signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        far
                    ),
                    Some(0)
                );
                assert!(!level.has_neighbor_signal(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    far
                ));
            });
        });
        // Glass is no conductor: the lever's power stops at it.
        with_game(|game| {
            game.with_turn(|game, lp| {
                lever_on(game, lp, "minecraft:glass");
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert_eq!(
                    level.best_neighbor_signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [4, 64, 5]
                    ),
                    Some(0)
                );
                assert_eq!(
                    level.signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [5, 64, 5],
                        West
                    ),
                    Some(0)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_bone_meals_a_block_and_sets_a_biome_cell() {
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let farmland = registry.default_state("minecraft:farmland").unwrap();
                let wheat = registry.default_state("minecraft:wheat").unwrap();
                let stone = registry.default_state("minecraft:stone").unwrap();
                lp.common.lv.world.set(0, 63, 0, farmland).unwrap();
                lp.common.lv.world.set(0, 64, 0, wheat).unwrap();
                lp.common.lv.world.set(5, 64, 5, stone).unwrap();
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert!(game.level_bone_meal(lp, level, [0, 64, 0]));
                assert_ne!(lp.common.lv.world.block(0, 64, 0), wheat, "the crop grew");
                assert!(!game.level_bone_meal(lp, level, [5, 64, 5]), "stone");
                assert!(
                    !game.level_bone_meal(lp, level, [100_000, 64, 0]),
                    "unloaded"
                );

                let current = usize::from(lp.common.lv.world.chunks[&(0, 0)].biome(0, 64, 0));
                let target = usize::from(current == 0);
                let name = world_biomes!(game).list[target].name.clone();
                assert!(game.level_set_biome(lp, level, [0, 64, 0], &name));
                assert_eq!(
                    usize::from(lp.common.lv.world.chunks[&(0, 0)].biome(3, 67, 3)),
                    target,
                    "the whole 4x4x4 cell changed"
                );
                assert!(lp.common.lv.world.modified.contains(&(0, 0)));
                assert!(
                    !game.level_set_biome(lp, level, [0, 64, 0], &name),
                    "already set"
                );
                assert!(!game.level_set_biome(lp, level, [0, 64, 0], "minecraft:nope"));
                assert!(!game.level_set_biome(lp, level, [100_000, 64, 0], &name));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_handle_updates_neighbours_as_vanillas_writes_do() {
        use mod_api::NeighbourUpdate::{Neighbours, NeighboursExcept, OutputSignal};
        use sunrise_core::geometry::Direction::East;

        let lit = |game: &sunrise_gameplay::game::ServerGame<'_>,
                   lp: &sunrise_gameplay::game::server_side::ServerTurn,
                   [x, y, z]: [i32; 3]| {
            let state = lp.common.lv.world.block(x, y, z);
            game.pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get("lit"))
                .map(String::as_str)
                == Some("true")
        };
        let set = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                   lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                   [x, y, z]: [i32; 3],
                   name: &str| {
            let state = game.pack.assets.registry.default_state(name).unwrap();
            lp.common.lv.world.set(x, y, z, state).unwrap();
        };
        // The powered lever at (6, 64, 5) on stone; unlit lamps beside it, east and above,
        // placed without updates, so they don't know it powers them yet.
        let (lever, east, above) = ([6, 64, 5], [7, 64, 5], [6, 65, 5]);
        with_game(|game| {
            game.with_turn(|game, lp| {
                lever_on(game, lp, "minecraft:stone");
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let state = lp.common.lv.world.block(6, 64, 5);
                set(game, lp, east, "minecraft:redstone_lamp");
                set(game, lp, above, "minecraft:redstone_lamp");
                // `updateNeighborsAtExceptFromFacing(lever, East)`: every neighbour but the east one.
                assert_eq!(
                    level.update_neighbors(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        lever,
                        state.try_into_api().unwrap(),
                        NeighboursExcept(East)
                    ),
                    Ok(true)
                );
                assert!(lit(game, lp, above) && !lit(game, lp, east));
                // `updateNeighborsAt(lever)`: the east lamp hears it too.
                assert_eq!(
                    level.update_neighbors(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        lever,
                        state.try_into_api().unwrap(),
                        Neighbours
                    ),
                    Ok(true)
                );
                assert!(lit(game, lp, east));
            });
        });
        // `Level.neighborChanged(east, lever)`: only that lamp hears.
        with_game(|game| {
            game.with_turn(|game, lp| {
                lever_on(game, lp, "minecraft:stone");
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let state = lp.common.lv.world.block(6, 64, 5);
                set(game, lp, east, "minecraft:redstone_lamp");
                set(game, lp, above, "minecraft:redstone_lamp");
                assert_eq!(
                    level.neighbor_changed(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        east,
                        state.try_into_api().unwrap()
                    ),
                    Ok(true)
                );
                assert!(lit(game, lp, east) && !lit(game, lp, above));
            });
        });
        // A repeater in front of the lever, reading it, schedules its own tick when told (a
        // diode's `checkTickOnNeighbor`), through the level's queue; told again while that tick
        // is pending, it schedules no second one (`willTickThisTick` / `hasScheduledTick`).
        // Hooks that run inside the update get level hosts, not a `ServerHost`, so a mod
        // can't call `update_neighbors` from within one: re-entry goes through the queue.
        with_game(|game| {
            game.with_turn(|game, lp| {
                lever_on(game, lp, "minecraft:stone");
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                set(game, lp, [7, 63, 5], "minecraft:stone");
                let repeater = game
                    .pack
                    .assets
                    .registry
                    .resolve(&sunrise_world::chunk::BlockState {
                        name: "minecraft:repeater".into(),
                        properties: [
                            ("facing", "west"),
                            ("delay", "1"),
                            ("locked", "false"),
                            ("powered", "false"),
                        ]
                        .into_iter()
                        .map(|(key, value)| (key.into(), value.into()))
                        .collect(),
                    })
                    .unwrap();
                lp.common.lv.world.set(7, 64, 5, repeater).unwrap();
                let block = game.res.behaviours().block(repeater);
                let at = sunrise_core::position::BlockPos::new(7, 64, 5);
                let state = lp.common.lv.world.block(6, 64, 5);
                assert!(!lp.common.lv.block_ticks.has_block_tick(at, block));
                assert_eq!(
                    level.update_neighbors(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        lever,
                        state.try_into_api().unwrap(),
                        Neighbours
                    ),
                    Ok(true)
                );
                assert!(lp.common.lv.block_ticks.has_block_tick(at, block));
                assert_eq!(
                    level.update_neighbors(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        lever,
                        state.try_into_api().unwrap(),
                        Neighbours
                    ),
                    Ok(true)
                );
                assert!(lp.common.lv.block_ticks.has_block_tick(at, block));
                assert_eq!(
                    lp.common.lv.world.block(7, 64, 5),
                    repeater,
                    "unpowered until its tick runs"
                );
            });
        });
        // `updateNeighbourForOutputSignal(cake)`: the comparator reading the cake, which
        // outputs 14 when whole while the comparator still reads 0, schedules its tick.
        with_game(|game| {
            game.with_turn(|game, lp| {
                lever_on(game, lp, "minecraft:stone");
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                // Both stand on stone, as they must to survive a neighbour update.
                set(game, lp, [10, 63, 5], "minecraft:stone");
                set(game, lp, [11, 63, 5], "minecraft:stone");
                set(game, lp, [10, 64, 5], "minecraft:cake");
                let comparator = game
                    .pack
                    .assets
                    .registry
                    .resolve(&sunrise_world::chunk::BlockState {
                        name: "minecraft:comparator".into(),
                        properties: [
                            ("facing", "west"),
                            ("mode", "compare"),
                            ("powered", "false"),
                        ]
                        .into_iter()
                        .map(|(key, value)| (key.into(), value.into()))
                        .collect(),
                    })
                    .unwrap();
                lp.common.lv.world.set(11, 64, 5, comparator).unwrap();
                let block = game.res.behaviours().block(comparator);
                let at = sunrise_core::position::BlockPos::new(11, 64, 5);
                assert!(!lp.common.lv.block_ticks.has_block_tick(at, block));
                let cake = lp.common.lv.world.block(10, 64, 5);
                assert_eq!(
                    level.update_neighbors(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [10, 64, 5],
                        cake.try_into_api().unwrap(),
                        OutputSignal
                    ),
                    Ok(true)
                );
                assert!(lp.common.lv.block_ticks.has_block_tick(at, block));
                // Off the level in place: refused, nothing done.
                assert_eq!(
                    level.update_neighbors(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [10, 64, 500_000],
                        cake.try_into_api().unwrap(),
                        OutputSignal
                    ),
                    Ok(false)
                );
                // A source that is no block state: refused, not a panic.
                let known: mod_api::BlockState = cake.try_into_api().unwrap();
                let unknown: mod_api::BlockState =
                    mod_api::__private::block_state_from_ordinal(known.block(), u16::MAX);
                assert_eq!(
                    level.update_neighbors(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [10, 64, 5],
                        unknown,
                        Neighbours
                    ),
                    Err(mod_api::LevelWriteError::InvalidState(
                        mod_api::BlockStateError::UnknownState
                    ))
                );
                assert_eq!(
                    level.neighbor_changed(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [11, 64, 5],
                        unknown
                    ),
                    Err(mod_api::LevelWriteError::InvalidState(
                        mod_api::BlockStateError::UnknownState
                    ))
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn neighbor_changed_reads_its_inputs_and_its_tick_fires_at_its_delay() {
        use mod_platform::__private::part_tests::{
            SignalRead, signal_reader_game_thread, signal_reads,
        };

        // The fixture's part on glass reads its inputs in `neighbor_changed` and schedules
        // its own tick 2 ticks later, as a diode does.
        signal_reader_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let registry = game.pack.assets.registry;
                let glass = registry.default_state("minecraft:glass").unwrap();
                let lever = |powered: &str| {
                    registry
                        .resolve(&sunrise_world::chunk::BlockState {
                            name: "minecraft:lever".into(),
                            properties: [
                                ("face", "wall"),
                                ("facing", "east"),
                                ("powered", powered),
                            ]
                            .into_iter()
                            .map(|(key, value)| (key.into(), value.into()))
                            .collect(),
                        })
                        .unwrap()
                };
                // A block-ticking chunk: lit, its neighbours loaded, with its tick list, as
                // loading gives one.
                for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
                    let mut chunk = sunrise_level::chunk::Chunk::empty(x, z);
                    chunk.lit = true;
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((x, z), std::sync::Arc::new(chunk));
                }
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                // A lever on the east face of stone, and glass north of the lever: the lever's
                // weak power reaches it from the south.
                let stone = registry.default_state("minecraft:stone").unwrap();
                lp.common.lv.world.set(5, 64, 5, stone).unwrap();
                lp.common.lv.world.set(6, 64, 4, glass).unwrap();
                lp.common.lv.world.set(6, 64, 5, lever("false")).unwrap();
                let dimension = lp.common.lv.dim().id().to_owned();
                let start = game.level_data.game_time;
                assert!(signal_reads().is_empty());

                // Pulling the lever updates its neighbours (`Block.UPDATE_ALL`), the glass among them.
                assert!(game.native_set_block(lp, &dimension, [6, 64, 5], lever("true"), 3));
                assert_eq!(
                    signal_reads(),
                    [SignalRead::Changed([6, 64, 4], true, 15, true)]
                );
                // The tick it scheduled runs through the level's own queue, 2 ticks later, and
                // reads the lever south of it from `tick_block` (`LevelWriteHost: LevelTicksHost`).
                for (elapsed, reads) in [(1, vec![]), (2, vec![SignalRead::Ticked([6, 64, 4], 15)])]
                {
                    game.level_data.game_time = start + elapsed;
                    game.tick_scheduled(lp).unwrap();
                    assert_eq!(signal_reads(), reads, "after {elapsed} ticks");
                }
            })
        });
    }

    /// `RedstoneLampBlock.neighborChanged` sets its own block in the call
    /// (`level.setBlock(pos, state.cycle(LIT), 2)`): a part's write in `neighbor_changed`
    /// lands within the lever's update, and its own neighbour updates run next, depth first,
    /// before the lever's next neighbour hears (`CollectingNeighborUpdater`).
    #[test]
    #[ignore = "daily"]
    fn neighbor_changed_writes_the_level_and_its_updates_run_next() {
        use mod_platform::__private::part_tests::{neighbor_writer_game_thread, neighbor_writes};

        // The fixture installs its mod for the process: run it in a child of its own.
        if run_fresh_cases(
            "cut_layout::game::server_side::native_entity_refs::tests::neighbor_changed_writes_the_level_and_its_updates_run_next",
            "SUNRISE_NEIGHBOR_WRITER_CHILD",
            &["lever"],
        ) {
            return;
        }
        neighbor_writer_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let registry = game.pack.assets.registry;
                let glass = registry.default_state("minecraft:glass").unwrap();
                let lit = registry
                    .default_state("minecraft:white_stained_glass")
                    .unwrap();
                let lever = |powered: &str| {
                    registry
                        .resolve(&sunrise_world::chunk::BlockState {
                            name: "minecraft:lever".into(),
                            properties: [
                                ("face", "wall"),
                                ("facing", "east"),
                                ("powered", powered),
                            ]
                            .into_iter()
                            .map(|(key, value)| (key.into(), value.into()))
                            .collect(),
                        })
                        .unwrap()
                };
                for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
                    let mut chunk = sunrise_level::chunk::Chunk::empty(x, z);
                    chunk.lit = true;
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((x, z), std::sync::Arc::new(chunk));
                }
                // A lever on the east face of stone. `NeighborUpdater.UPDATE_ORDER` is west, east,
                // down, up, north, south: glass `a` east of the lever hears second (west is the
                // stone), glass `b` above it fourth. Glass `c` east of `a` hears only `a`'s write.
                let (a, b, c) = ([7, 64, 5], [6, 65, 5], [8, 64, 5]);
                lp.common
                    .lv
                    .world
                    .set(5, 64, 5, registry.default_state("minecraft:stone").unwrap())
                    .unwrap();
                lp.common.lv.world.set(6, 64, 5, lever("false")).unwrap();
                for [x, y, z] in [a, b, c] {
                    lp.common.lv.world.set(x, y, z, glass).unwrap();
                }
                let dimension = lp.common.lv.dim().id().to_owned();
                let key = |state: sunrise_world::registry::BlockStateId| {
                    use sunrise_gameplay_common::game::api_values::TryIntoApi;
                    let state: mod_api::BlockState = state.try_into_api().unwrap();
                    state.block()
                };
                assert!(neighbor_writes().is_empty());

                assert!(game.native_set_block(lp, &dimension, [6, 64, 5], lever("true"), 3));
                assert_eq!(
                    neighbor_writes(),
                    [
                        (a, key(lever("true"))),
                        // `Level.setBlock` names the old block as the source (`oldState.getBlock()`).
                        (c, key(glass)),
                        (b, key(lever("true"))),
                    ]
                );
                // Both glasses the lever reached changed in the same call, with no tick run.
                for [x, y, z] in [a, b] {
                    assert_eq!(lp.common.lv.world.block(x, y, z), lit);
                }
                assert_eq!(lp.common.lv.world.block(c[0], c[1], c[2]), glass);
            });
        });
    }

    /// A part's `LevelWriteHost::game_event` from `neighbor_changed`, the in-line writer a block
    /// hook is lent, reaches the level's listeners like `Level.gameEvent`: each glass the
    /// lever's update reaches posts at its own centre, in update order, once the write is done,
    /// and an event the game doesn't know is refused.
    #[test]
    #[ignore = "daily"]
    fn a_part_emits_a_game_event_from_neighbor_changed() {
        use mod_platform::__private::part_tests::{
            game_event_answers, game_event_writer_game_thread, game_events_heard,
        };

        // The fixture installs its mod for the process: run it in a child of its own.
        if run_fresh_cases(
            "cut_layout::game::server_side::native_entity_refs::tests::a_part_emits_a_game_event_from_neighbor_changed",
            "SUNRISE_GAME_EVENT_WRITER_CHILD",
            &["lever"],
        ) {
            return;
        }
        game_event_writer_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let registry = game.pack.assets.registry;
                let glass = registry.default_state("minecraft:glass").unwrap();
                let lever = |powered: &str| {
                    registry
                        .resolve(&sunrise_world::chunk::BlockState {
                            name: "minecraft:lever".into(),
                            properties: [
                                ("face", "wall"),
                                ("facing", "east"),
                                ("powered", powered),
                            ]
                            .into_iter()
                            .map(|(key, value)| (key.into(), value.into()))
                            .collect(),
                        })
                        .unwrap()
                };
                for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
                    let mut chunk = sunrise_level::chunk::Chunk::empty(x, z);
                    chunk.lit = true;
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((x, z), std::sync::Arc::new(chunk));
                }
                // The lever hears east then up in `NeighborUpdater.UPDATE_ORDER`: glass `a` east
                // of it, glass `b` above it.
                let (a, b) = ([7, 64, 5], [6, 65, 5]);
                lp.common
                    .lv
                    .world
                    .set(5, 64, 5, registry.default_state("minecraft:stone").unwrap())
                    .unwrap();
                lp.common.lv.world.set(6, 64, 5, lever("false")).unwrap();
                for [x, y, z] in [a, b] {
                    lp.common.lv.world.set(x, y, z, glass).unwrap();
                }
                let dimension = lp.common.lv.dim().id().to_owned();
                let center = |[x, y, z]: [i32; 3]| {
                    [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5]
                };
                assert!(game_event_answers().is_empty());

                assert!(game.native_set_block(lp, &dimension, [6, 64, 5], lever("true"), 3));
                assert_eq!(game_event_answers(), [[true, false], [true, false]]);
                let heard: Vec<_> = game_events_heard()
                    .into_iter()
                    .filter(|(_, event)| event == "minecraft:block_change")
                    .filter(|(at, _)| [center(a), center(b)].contains(at))
                    .collect();
                assert_eq!(
                    heard,
                    [
                        (center(a), "minecraft:block_change".to_owned()),
                        (center(b), "minecraft:block_change".to_owned()),
                    ]
                );
            });
        });
    }

    /// `DiodeBlock.checkTickOnNeighbor` schedules from `neighborChanged` at `HIGH` through
    /// `level.scheduleTick(pos, block, delay, priority)` (#6354): a part's
    /// `schedule_block_tick_with_priority` from the in-line level writer, heard while a vanilla
    /// repeater's scheduled tick powers it, joins the queue `LevelRef::schedule_block_tick`
    /// writes. It does not run in the tick that scheduled it, and on the tick it is due it runs
    /// before a `NORMAL` tick due then that was scheduled earlier (`LevelTicks`'s
    /// trigger tick, priority, then sub-tick order). Its `schedule_fluid_tick_with_priority`
    /// queues a water tick at `VERY_HIGH` in the fluid queue.
    #[test]
    #[ignore = "daily"]
    fn a_part_schedules_a_high_priority_tick_from_neighbor_changed_that_runs_first_next_tick() {
        use mod_platform::__private::part_tests::{
            PriorityTick, priority_tick_game_thread, priority_ticks,
        };
        use sunrise_core::{position::BlockPos, ticks::TickPriority};

        // The fixture installs its mod for the process: run it in a child of its own.
        if run_fresh_cases(
            "cut_layout::game::server_side::native_entity_refs::tests::a_part_schedules_a_high_priority_tick_from_neighbor_changed_that_runs_first_next_tick",
            "SUNRISE_PRIORITY_TICK_CHILD",
            &["repeater"],
        ) {
            return;
        }
        priority_tick_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let registry = game.pack.assets.registry;
                let glass = registry.default_state("minecraft:glass").unwrap();
                let state = |name: &str, properties: &[(&str, &str)]| {
                    registry
                        .resolve(&sunrise_world::chunk::BlockState {
                            name: name.into(),
                            properties: properties
                                .iter()
                                .map(|&(key, value)| (key.into(), value.into()))
                                .collect(),
                        })
                        .unwrap()
                };
                let repeater = |powered: &str| {
                    state(
                        "minecraft:repeater",
                        &[
                            ("facing", "west"),
                            ("delay", "1"),
                            ("locked", "false"),
                            ("powered", powered),
                        ],
                    )
                };
                for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
                    let mut chunk = sunrise_level::chunk::Chunk::empty(x, z);
                    chunk.lit = true;
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((x, z), std::sync::Arc::new(chunk));
                }
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                // A repeater on stone reading a redstone block west of it, its output glass `a`
                // east of it; glass `b` far from both.
                let (a, b) = ([8, 64, 5], [8, 64, 12]);
                let stone = registry.default_state("minecraft:stone").unwrap();
                lp.common.lv.world.set(7, 63, 5, stone).unwrap();
                lp.common
                    .lv
                    .world
                    .set(6, 64, 5, state("minecraft:redstone_block", &[]))
                    .unwrap();
                lp.common.lv.world.set(7, 64, 5, repeater("false")).unwrap();
                for [x, y, z] in [a, b] {
                    lp.common.lv.world.set(x, y, z, glass).unwrap();
                }
                let start = game.level_data.game_time;
                let glass_block = game.res.behaviours().block(glass);
                let repeater_block = game.res.behaviours().block(repeater("false"));
                // `b`'s NORMAL tick, due next tick, is queued first; then the repeater's, due now.
                lp.common.lv.block_ticks.schedule_block(
                    start,
                    BlockPos::new(b[0], b[1], b[2]),
                    glass_block,
                    1,
                    TickPriority::Normal,
                );
                lp.common.lv.block_ticks.schedule_block(
                    start,
                    BlockPos::new(7, 64, 5),
                    repeater_block,
                    0,
                    TickPriority::Normal,
                );
                assert!(priority_ticks().is_empty());

                // The repeater's tick powers it (`DiodeBlock.tick`), and its `onPlace` updates `a`
                // (`updateNeighborsInFront`): `a` schedules its HIGH tick, which waits, and a
                // VERY_HIGH water tick, which the in-line writer queues at that priority.
                game.tick_scheduled(lp).unwrap();
                assert_eq!(lp.common.lv.world.block(7, 64, 5), repeater("true"));
                assert_eq!(
                    priority_ticks(),
                    [
                        PriorityTick::Scheduled(a, true),
                        PriorityTick::ScheduledFluid(a, true)
                    ]
                );
                let water = sunrise_core::ticks::TickTypeId(
                    sunrise_world::fluid::FluidKind::Water.tick_id(),
                );
                let fluid_ticks: Vec<_> = lp
                    .common
                    .lv
                    .block_ticks
                    .fluids
                    .all_queued()
                    .filter(|tick| {
                        tick.pos == BlockPos::new(a[0], a[1], a[2]) && tick.kind == water
                    })
                    .map(|tick| (tick.trigger_tick, tick.priority))
                    .collect();
                assert_eq!(fluid_ticks, [(start + 5, TickPriority::VeryHigh)]);

                // Both due now: `a`'s HIGH tick runs before `b`'s NORMAL one, queued before it.
                game.level_data.game_time = start + 1;
                game.tick_scheduled(lp).unwrap();
                assert_eq!(
                    priority_ticks(),
                    [PriorityTick::Ticked(a), PriorityTick::Ticked(b)]
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_handle_reads_redstone_through_should_check_weak_power() {
        use sunrise_core::geometry::Direction::West;

        // The fixture's part lets glass conduct (`should_check_weak_power`).
        mod_platform::__private::part_tests::weak_power_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                lever_on(game, lp, "minecraft:glass");
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert_eq!(
                    level.signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [5, 64, 5],
                        West
                    ),
                    Some(15)
                );
                assert_eq!(
                    level.best_neighbor_signal(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [4, 64, 5]
                    ),
                    Some(15)
                );
                // Strong power into the glass is its own; the part changes only what it conducts.
                assert_eq!(
                    level.direct_signal_to(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [5, 64, 5]
                    ),
                    Some(15)
                );
                assert_eq!(
                    level.direct_signal_to(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [4, 64, 5]
                    ),
                    Some(0)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_part_answers_is_pathfindable_once_per_state_and_type() {
        use mod_api::entity::mobs::PathComputationType::{self, Air, Land, Water};

        // Before any part: every state answers as the vanilla export says.
        with_game(|game| {
            let data = &game.res.rest().mob_data;
            for (i, vanilla) in data.states.iter().enumerate() {
                for (kind, bit) in [(Land, 1), (Water, 2), (Air, 4)] {
                    let state = sunrise_world::registry::BlockStateId(i as u32);
                    assert_eq!(data.pathfindable(state, kind), vanilla.flags & bit != 0);
                }
            }
        });
        mod_platform::__private::part_tests::pathfindable_game_thread();
        with_game(|game| {
            let registry = game.pack.assets.registry;
            let asks = |name: &str, kind: PathComputationType| {
                let state = registry.default_state(name).unwrap();
                game.res.rest().mob_data.pathfindable(state, kind)
            };
            // Glass: land and air answered, water left to the block (vanilla: none of them).
            assert!(asks("minecraft:glass", Land));
            assert!(asks("minecraft:glass", Air));
            assert!(!asks("minecraft:glass", Water));
            // Air: land refused, water allowed, air left to the block.
            assert!(!asks("minecraft:air", Land));
            assert!(asks("minecraft:air", Water));
            assert!(asks("minecraft:air", Air));
            // A block with no part answers as before.
            assert!(!asks("minecraft:stone", Land));
            // A reload without the mod's answers takes them back.
            game.res.mob_data().resolve_parts(
                game.res.facts(),
                &sunrise_sim::mobs::data::PartAnswers::default(),
            );
            assert!(!asks("minecraft:glass", Land));
            assert!(asks("minecraft:air", Land));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_part_asks_neighbours_to_update_when_its_block_is_removed() {
        use std::sync::Arc;
        use sunrise_core::position::BlockPos;
        use sunrise_level::chunk::Chunk;

        mod_platform::__private::part_tests::removal_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let glass = registry.default_state("minecraft:glass").unwrap();
                let stone = registry.default_state("minecraft:stone").unwrap();
                let lamp_state = |lit: &str| {
                    registry
                        .resolve(&sunrise_world::chunk::BlockState {
                            name: "minecraft:redstone_lamp".into(),
                            properties: [("lit".into(), lit.into())].into_iter().collect(),
                        })
                        .unwrap()
                };
                let power = registry.default_state("minecraft:redstone_block").unwrap();
                // An unlit lamp beside a redstone block lights when told a neighbour changed, and
                // set into the world it hears nothing: the proof the update reached it. Moved by a
                // piston, a removal tells no neighbour itself, so only the part's request can.
                let lamp = BlockPos::new(6, 64, 5);
                for (state, heard) in [(stone, false), (glass, true)] {
                    lp.common.lv.world.set(5, 64, 5, state).unwrap();
                    lp.common
                        .lv
                        .world
                        .set(6, 64, 5, lamp_state("false"))
                        .unwrap();
                    lp.common.lv.world.set(7, 64, 5, power).unwrap();
                    let lit = game.with_level(lp, |b, level, ticks| {
                        // Flags 82: how a piston pushes a block out (`PistonBaseBlock.moveBlocks`).
                        use sunrise_world::level::flags;
                        let flags = flags::UPDATE_MOVE_BY_PISTON
                            | flags::UPDATE_KNOWN_SHAPE
                            | flags::UPDATE_CLIENTS;
                        b.set_block(
                            level,
                            ticks,
                            BlockPos::new(5, 64, 5),
                            registry.default_state("minecraft:air").unwrap(),
                            flags,
                        );
                        sunrise_world::level::LevelAccess::block_state(level, lamp)
                            == lamp_state("true")
                    });
                    assert_eq!(lit, heard);
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_parts_decide_what_a_piston_pulls_along() {
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;

        mod_platform::__private::part_tests::sticky_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                // The block below, the block on top of it, and whether the top one moves.
                for ((block, above, pulled), y) in [
                    // No part: vanilla's slime and honey, and nothing else sticks.
                    ("minecraft:slime_block", "minecraft:stone", true),
                    ("minecraft:honey_block", "minecraft:stone", true),
                    ("minecraft:slime_block", "minecraft:honey_block", false),
                    ("minecraft:stone", "minecraft:stone", false),
                    // A sticky part pulls whatever its `can_stick_to` allows: diamond all of it,
                    // gold only gold.
                    ("minecraft:diamond_block", "minecraft:stone", true),
                    ("minecraft:diamond_block", "minecraft:honey_block", true),
                    ("minecraft:gold_block", "minecraft:gold_block", true),
                    ("minecraft:gold_block", "minecraft:stone", false),
                    ("minecraft:gold_block", "minecraft:honey_block", false),
                    // Either side may refuse: honey is held back by gold's rule though it is sticky.
                    ("minecraft:honey_block", "minecraft:gold_block", false),
                    // A slime part is kept apart from honey as slime is.
                    ("minecraft:emerald_block", "minecraft:honey_block", false),
                    ("minecraft:emerald_block", "minecraft:stone", true),
                ]
                .into_iter()
                .zip((8..).step_by(4))
                {
                    assert_eq!(
                        piston_pulls_above(game, lp, y, block, above),
                        pulled,
                        "{above} on {block}"
                    );
                }
            })
        });
    }

    /// The restitution an entity landing on a block reads is asked of the block's parts in the
    /// entity's level, on the side that ticks it, with the entity and the block's position; a
    /// block without a part is not asked, and a non-finite answer is ignored.
    #[test]
    #[ignore = "daily"]
    fn a_block_part_changes_the_bounce_restitution_an_entity_reads() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::native_entity_refs::tests::a_block_part_changes_the_bounce_restitution_an_entity_reads",
            block_part_bounce_restitution_in_own_process,
        );
    }

    #[cfg(test)]
    pub(crate) fn block_part_bounce_restitution_in_own_process() {
        use sunrise_core::position::BlockPos;
        use sunrise_sim::block_contact::{Contact, bounce_restitution};

        let heard = mod_platform::__private::part_tests::restitution_game_thread();
        sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
        with_game(|game| {
            game.with_turn(|game, lp2| {
                lp2.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let registry = game.pack.assets.registry;
                let state = |name: &str| registry.default_state(name).unwrap();
                let (glass, stone, slime) = (
                    state("minecraft:glass"),
                    state("minecraft:stone"),
                    state("minecraft:slime_block"),
                );
                let pos = BlockPos::new(3, 64, 5);
                let mut read = |block, own, client_side| {
                    lp2.common.lv.world.set(pos.x, pos.y, pos.z, block).unwrap();
                    let contact = Contact {
                        entity: 7,
                        kind: "minecraft:pig",
                        state: block,
                        position: pos,
                    };
                    use sunrise_world::native_load_context::{
                        DataLoadOrigin, LoadContext, LoadInputs, LoopSide,
                    };
                    let context = LoadContext::new(
                        DataLoadOrigin::ServerDataLoad,
                        std::sync::Arc::new(LoadInputs::new(
                            Default::default(),
                            Default::default(),
                        )),
                        [],
                    )
                    .captured_loop_context(if client_side {
                        LoopSide::Client
                    } else {
                        LoopSide::Server
                    });
                    let meta = sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt::side_game_side_meta(&*game, &lp2.common, &lp2.pl);
                    let side = game_side!(lp2;
                        game.common,
                        meta,
                        sunrise_gameplay_common::game::side_ops::tables::SideOps::side_level_features(
                            &game.server,
                            game.common.level.enabled_features.as_arc(),
                        ),
                        sunrise_gameplay_common::game::side_ops::tables::SideOps::side_game_tag_items(
                            &game.server,
                            &game.common.res,
                        )
                    );
                    bounce_restitution(
                        sunrise_sim::motion::FrictionLevel {
                            world: &lp2.common.lv.world,
                            registry,
                            context: &context,
                            side: &side,
                            coefficient: &|id| {
                                game.res
                                    .facts()
                                    .states
                                    .get(id.0 as usize)
                                    .map(|p| p.friction)
                            },
                        },
                        contact,
                        own,
                    )
                };
                // Glass's part answers whatever the block's own value: 0.5 on a server, 0.25 on a
                // client predicting its own bounce.
                assert_eq!(read(glass, 0.0, false), 0.5);
                assert_eq!(read(glass, 1.0, true), 0.25);
                // A block with no part keeps its own: slime bounces fully.
                assert_eq!(read(slime, 1.0, false), 1.0);
                // Stone's part answers not a number, which is ignored.
                assert_eq!(read(stone, 0.0, false), 0.0);
                let pig = |client| (client, 7, "minecraft:pig".to_owned(), pos, true);
                assert_eq!(*heard.lock().unwrap(), [pig(false), pig(true)]);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_part_connects_wire_in_a_real_game_level() {
        use std::sync::Arc;
        use sunrise_core::{geometry::Direction, position::BlockPos};
        use sunrise_level::chunk::Chunk;

        mod_platform::__private::part_tests::redstone_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let wire = registry.default_state("minecraft:redstone_wire").unwrap();
                let glass = registry.default_state("minecraft:glass").unwrap();
                let stone = registry.default_state("minecraft:stone").unwrap();
                let pos = BlockPos::new(5, 64, 5);
                let neighbour = BlockPos::new(6, 64, 5);
                lp.common.lv.world.set(5, 63, 5, stone).unwrap();
                lp.common.lv.world.set(6, 64, 5, glass).unwrap();
                let connected = game.with_level(lp, |b, level, ticks| {
                    b.update_shape(level, ticks, wire, pos, Direction::East, neighbour, glass)
                });
                assert_eq!(
                    registry.state(connected).unwrap().properties["east"],
                    "side"
                );
                lp.common.lv.world.set(6, 64, 5, stone).unwrap();
                let vanilla = game.with_level(lp, |b, level, ticks| {
                    b.update_shape(level, ticks, wire, pos, Direction::East, neighbour, stone)
                });
                assert_eq!(registry.state(vanilla).unwrap().properties["east"], "none");
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_part_flips_fence_wall_and_pane_connections_in_a_real_game_level() {
        use std::sync::Arc;
        use sunrise_core::{geometry::Direction, position::BlockPos};
        use sunrise_level::chunk::Chunk;

        mod_platform::__private::part_tests::connection_game_thread();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let state = |name: &str| registry.default_state(name).unwrap();
                let stone = state("minecraft:stone");
                let torch = state("minecraft:torch");
                let pos = BlockPos::new(5, 64, 5);
                let neighbour = BlockPos::new(6, 64, 5);
                let side = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                            lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                            block,
                            beside| {
                    lp.common.lv.world.set(6, 64, 5, beside).unwrap();
                    let shaped = game.with_level(lp, |b, level, ticks| {
                        b.update_shape(level, ticks, block, pos, Direction::East, neighbour, beside)
                    });
                    registry.state(shaped).unwrap().properties["east"].clone()
                };
                lp.common.lv.world.set(5, 63, 5, stone).unwrap();
                // Vanilla joins each to a sturdy face and not to a torch. The part on
                // the oak fence, cobblestone wall and glass pane flips both answers;
                // the spruce fence, brick wall and iron bars have none.
                for (block, with_part, yes, no) in [
                    ("oak_fence", true, "true", "false"),
                    ("spruce_fence", false, "true", "false"),
                    ("cobblestone_wall", true, "low", "none"),
                    ("brick_wall", false, "low", "none"),
                    ("glass_pane", true, "true", "false"),
                    ("iron_bars", false, "true", "false"),
                ] {
                    let block_state = state(&format!("minecraft:{block}"));
                    let (sturdy, not) = if with_part { (no, yes) } else { (yes, no) };
                    assert_eq!(
                        side(game, lp, block_state, stone),
                        sturdy,
                        "{block} by stone"
                    );
                    assert_eq!(
                        side(game, lp, block_state, torch),
                        not,
                        "{block} by a torch"
                    );
                }
            })
        });
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn side_guards_agree_across_integrated_dedicated_and_client() {
        use std::sync::Arc;
        use sunrise_gameplay_common::game::execution_role::ExecutionRole;
        use sunrise_level::chunk::Chunk;
        let mut server_level = None;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((-2, 3), Arc::new(Chunk::empty(-2, 3)));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                server_level = Some(level);
                // Server-only write guards do not exist on ClientGame.
                for (role, dedicated) in [
                    (ExecutionRole::IntegratedServer, true),
                    (ExecutionRole::DedicatedServer, true),
                ] {
                    game.options.execution_role = role;
                    game.options.dedicated = dedicated.then(Vec::new);
                    assert!(game.native_simulates());
                    assert!(game.level(lp, lp.common.lv.dim().id()).is_some());
                    assert!(game.native_level_world_result(lp, level).is_ok());
                    assert!(game.native_level_write_allowed(lp, level, [-32, 64, 48]));
                }
            })
        });
        let level = server_level.unwrap();
        with_client_game(|client| {
            client.with_here(|client, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((-2, 3), Arc::new(Chunk::empty(-2, 3)));
                assert!(!client.is_logical_server());
                assert!(client.level(lp, lp.common.lv.dim().id()).is_none());
                assert!(client.native_level_world_result(lp, level).is_err());
                assert!(client.native_current_level(lp).is_none());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn chunk_handles_resolve_loaded_parked_and_stale_levels() {
        use mod_api::{Authority, ChunkStatus};
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;
        with_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((-2, 3), Arc::new(Chunk::empty(-2, 3)));
                let chunk = game.chunk(lp, level, [-2, 3]).unwrap();
                assert_eq!(chunk.pos(), [-2, 3]);
                assert_eq!(chunk.level(), level);
                assert!(
                    chunk.loaded(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                );
                assert_eq!(
                    chunk.status(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ChunkStatus::Full)
                );
                assert!(game.chunk(lp, level, [99, 99]).is_none());
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok())
                    .is_some()
                );
                assert_eq!(
                    chunk.status(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ChunkStatus::Full)
                );
                assert_eq!(game.chunk(lp, level, [-2, 3]), Some(chunk));
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok())
                    .is_some()
                );
                lp.common.lv.world.chunks.remove(&(-2, 3));
                assert!(
                    !chunk.loaded(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                );
                assert_eq!(
                    chunk.status(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((-2, 3), Arc::new(Chunk::empty(-2, 3)));
                game.native_lifecycle
                    .begin_open(Some(Authority::IntegratedServer));
                assert!(game.chunk(lp, level, [-2, 3]).is_none());
                assert!(
                    !chunk.loaded(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                );
                assert_eq!(
                    chunk.status(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn level_reads_and_writes_use_dimension_build_height() {
        use mod_api::BlockUpdateFlags;
        use std::sync::Arc;
        use sunrise_level::chunk::{Chunk, LevelShape};
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.shape = LevelShape::new(0, 128, 128, true, false).unwrap();
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(0, 127, 0, stone).unwrap();
                lp.common.lv.world.set(0, 128, 0, stone).unwrap();
                assert!(game.level_is_loaded(lp, level, [0, 127, 0]));
                assert_eq!(game.level_block_state(lp, level, [0, 127, 0]), Some(stone));
                assert_eq!(
                    game.level_block(lp, level, [0, 127, 0])
                        .and_then(mod_api::__private::block_key_id),
                    Some("minecraft:stone")
                );
                assert!(game.native_level_write_allowed(lp, level, [0, 127, 0]));
                assert!(!game.level_is_loaded(lp, level, [0, 128, 0]));
                assert_eq!(game.level_block_state(lp, level, [0, 128, 0]), None);
                assert_eq!(game.level_block(lp, level, [0, 128, 0]), None);
                assert!(!game.level_is_loaded(lp, level, [0, -1, 0]));
                assert_eq!(game.level_block_state(lp, level, [0, -1, 0]), None);
                assert_eq!(
                    game.level_set_block(
                        lp,
                        level,
                        [0, 128, 0],
                        stone,
                        BlockUpdateFlags::NEIGHBORS
                    ),
                    Ok(false)
                );
                assert!(
                    game.level_destroy_block(lp, level, [0, 128, 0], false, None, None, false)
                        .is_none()
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn equipping_mobs_by_hand_keeps_one_complete_stack() {
        use sunrise_items::items::ItemStack;
        use sunrise_sim::mobs::Mob;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.pl.creative = false;
                for (id, kind, item) in [
                    (12, "minecraft:horse", "minecraft:iron_horse_armor"),
                    (13, "minecraft:llama", "minecraft:red_carpet"),
                    (14, "minecraft:happy_ghast", "minecraft:red_harness"),
                    (15, "minecraft:nautilus", "minecraft:iron_nautilus_armor"),
                ] {
                    let kind = game.res.mob_types().get(kind).unwrap().clone();
                    let mut mob = Mob::new(kind, 0.0);
                    mob.extra.tame = true;
                    let mut held = ItemStack::new(item, 3);
                    held.damage = 7;
                    held.data_mut().custom_name =
                        Some(sunrise_core::nbt::Tag::String("kept".into()));
                    lp.common.pl.inventory[lp.common.pl.selected] = Some(held.clone());
                    let (_, key) = admit_mob(game, lp, mob);
                    let used = match id {
                        12 => game.interact_mount(lp, key, item),
                        13 => game.interact_llama(lp, key, item),
                        14 => game.interact_happy_ghast(lp, key, item),
                        _ => game.interact_nautilus(lp, key, item),
                    };
                    assert!(used, "{item}");
                    assert_eq!(
                        lp.common.pl.inventory[lp.common.pl.selected]
                            .as_ref()
                            .unwrap()
                            .count,
                        2
                    );
                    held.count = 1;
                    assert_eq!(
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get(key)
                            .unwrap()
                            .equipment_stacks()[6],
                        Some(held),
                        "{item}"
                    );
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn sulfur_cube_absorbs_one_complete_stack_by_hand_and_pickup() {
        use sunrise_items::items::ItemStack;
        use sunrise_sim::mobs::Mob;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.pl.creative = false;
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:sulfur_cube")
                    .unwrap()
                    .clone();
                let item = kind.tempt.first().expect("a swallowable item").to_string();
                let mut held = ItemStack::new(&item, 3);
                held.data_mut().custom_name = Some(sunrise_core::nbt::Tag::String("kept".into()));
                lp.common.pl.inventory[lp.common.pl.selected] = Some(held.clone());
                let (_, cube) = admit_mob(game, lp, Mob::new(kind.clone(), 0.0));
                assert!(game.interact_sulfur_cube(lp, cube, &item));
                assert_eq!(
                    lp.common.pl.inventory[lp.common.pl.selected]
                        .as_ref()
                        .unwrap()
                        .count,
                    2
                );
                held.count = 1;
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(cube)
                        .unwrap()
                        .equipment_stacks()[6],
                    Some(held.clone())
                );
                lp.common.lv.bodies.mobs = Default::default();
                let (_second_id, second) = admit_mob(game, lp, Mob::new(kind, 0.0));
                lp.common.lv.bodies.mark_ticked(second, lp.lv.tick_pass);
                game.spawn_item(
                    lp,
                    ItemStack {
                        count: 3,
                        ..held.clone()
                    },
                    [0.0, 0.0, 0.0],
                    [0.0; 3],
                    0,
                );
                game.sulfur_cube_pickups(lp);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(second)
                        .unwrap()
                        .equipment_stacks()[6],
                    Some(held)
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .next()
                        .unwrap()
                        .1
                        .stack
                        .count,
                    2
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn shearing_llama_and_happy_ghast_returns_full_body_stacks() {
        use sunrise_items::items::ItemStack;
        use sunrise_sim::mobs::Mob;
        with_game(|game| {
            game.with_turn(|game, lp| {
                for (_id, kind, item) in [
                    (12, "minecraft:llama", "minecraft:red_carpet"),
                    (13, "minecraft:happy_ghast", "minecraft:red_harness"),
                ] {
                    let kind = game.res.mob_types().get(kind).unwrap().clone();
                    let mut mob = Mob::new(kind, 0.0);
                    mob.extra.tame = true;
                    let mut stack = ItemStack::new(item, 3);
                    stack.damage = 7;
                    stack.data_mut().custom_name =
                        Some(sunrise_core::nbt::Tag::String("kept".into()));
                    mob.extra.set_body_stack(Some(stack.clone()));
                    let (_, key) = admit_mob(game, lp, mob);
                    lp.common.pl.inventory[lp.common.pl.selected] =
                        Some(ItemStack::new("minecraft:shears", 1));
                    let used = if item.ends_with("carpet") {
                        game.interact_llama(lp, key, "minecraft:shears")
                    } else {
                        game.interact_happy_ghast(lp, key, "minecraft:shears")
                    };
                    assert!(used);
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .items
                            .iter()
                            .map(|(_, item)| item)
                            .any(|drop| drop.stack == stack)
                    );
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get(key)
                            .unwrap()
                            .extra
                            .body_id()
                            .is_none()
                    );
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn acting_guest_handles_resolve_during_guest_turns() {
        use mod_api::{EquipmentSlot, GameMode};
        use std::sync::{
            Arc,
            atomic::{AtomicI32, AtomicUsize},
        };
        use sunrise_gameplay::game::server_side::lan::LanSettings;
        use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
        use sunrise_items::items::ItemStack;
        use sunrise_protocol::packets::configuration::ClientInformation;
        use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};

        with_game(|game| {
            game.with_turn(|game, lp| {
                let settings = LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                };
                let net = NetConfig {
                    listen: false,
                    announce: false,
                    lod_distance: 0,
                    ..NetConfig::lan(0, String::new(), 2)
                };
                let config = HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    allow_flight: true,
                    seed: 0,
                    max_players: 2,
                    integrated: true,
                    levels: game.server.level_shapes.clone(),
                    level_seeds: game.server.levels.0.runtime.seeds(),
                };
                game.lan_host(lp, settings, net, config).unwrap();
                let host = game.server.lan.as_mut().unwrap();
                for id in [12, 13] {
                    let (tx, _rx) = std::sync::mpsc::channel();
                    let key = game
                        .server
                        .players
                        .allocate_with(
                            sunrise_sim::lan::ActorIdentity {
                                conn: id,
                                uuid: id as u128,
                                entity_id: id as i32,
                                fake: false,
                                name: format!("guest{id}").into(),
                            },
                            sunrise_gameplay::game::server_side::PlayerRecord::for_guest(),
                        )
                        .unwrap();
                    let mut guest = Guest::new(
                        key,
                        Joined {
                            conn: id,
                            uuid: id as u128,
                            name: format!("guest{id}"),
                            properties: Vec::new(),
                            info: ClientInformation::new(8),
                            brand: String::new(),
                            sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                            latency: Arc::new(AtomicI32::new(0)),
                            address: "127.0.0.1:1".parse().unwrap(),
                            expected: false,
                        },
                        id as i32,
                        [3.0, 64.0, 5.0],
                        10,
                    );
                    guest.placed = true;
                    if id == 12 {
                        // A player loaded from a file saved with a walking speed.
                        game.server
                            .players
                            .get_mut(key)
                            .unwrap()
                            .mode_parts()
                            .abilities
                            .walking_speed = 0.25;
                    }
                    let mut parts = game.server.players.get_mut(key).unwrap().body_parts();
                    parts.seed([3.0, 64.0, 5.0]);
                    if id == 12 {
                        parts.carry.loaded_body = Some(sunrise_sim::lan::guest::SavedBody {
                            fire_ticks: 0,
                            air: 300,
                            fall_distance: 0.0,
                            velocity: [0.0; 3],
                            food_exhaustion: 0.0,
                            food_tick_timer: 0,
                            ticks_frozen: 0,
                            invulnerable: false,
                            invulnerable_time: 0,
                        });
                    }
                    game.server.players.get_mut(key).unwrap().common.inventory[0] =
                        Some(ItemStack::new("minecraft:stone", 1));
                    host.hub.guests.push(guest, &mut game.server.players);
                }
                let motion = sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    sunrise_core::geometry::Vec3::new(3.0, 64.0, 5.0),
                );
                let key12 = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .player;
                game.server
                    .players
                    .get_mut(key12)
                    .unwrap()
                    .body_parts()
                    .body
                    .install(|_| Box::new(motion));
                let player = game.player(lp, 12).unwrap();
                player
                    .with_inventory(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |view| {
                            let mut slots = view.iter();
                            let (slot, stack) = slots.next().unwrap();
                            let stone = mod_api::__private::item_key("minecraft:stone").unwrap();
                            assert_eq!((slot, stack.item(), stack.count()), (0, stone, 1));
                            assert!(slots.next().is_none());
                        },
                    )
                    .unwrap();
                let guest_entity = player.body(&game.at_ref(lp)).unwrap().entity();
                let guest_living = game.living(lp, guest_entity).unwrap();
                let host: &dyn mod_api::Host =
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                assert_eq!(
                    guest_living.attribute_base(host, "minecraft:max_health"),
                    Some(20.0)
                );
                assert_eq!(
                    guest_living.attribute_value(host, "minecraft:max_health"),
                    Some(20.0)
                );
                assert_eq!(guest_living.max_health(host), Some(20.0));
                game.server
                    .players
                    .get_mut(key12)
                    .unwrap()
                    .body_parts()
                    .body
                    .take();
                // Body and saddle are stored on a guest like on a mob.
                let guest_entity = player.body(&game.at_ref(lp)).unwrap().entity();
                let living = game.living(lp, guest_entity).unwrap();
                let saddle = ItemStack::new("minecraft:saddle", 1);
                assert!(game.living_set_equipment(
                    lp,
                    living,
                    EquipmentSlot::Saddle,
                    Some(saddle.clone())
                ));
                assert!(game.living_set_equipment(
                    lp,
                    living,
                    EquipmentSlot::Body,
                    Some(ItemStack::new("minecraft:iron_horse_armor", 1))
                ));
                assert_eq!(
                    game.living_equipment_stack(lp, living, EquipmentSlot::Saddle)
                        .map(|stack| stack.project())
                        .as_deref(),
                    Some(&saddle)
                );
                let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                assert_eq!(
                    game.server
                        .players
                        .get(key)
                        .unwrap()
                        .common
                        .equipment
                        .get(sunrise_items::equipment::BODY)
                        .map(|s| &*s.item),
                    Some("minecraft:iron_horse_armor")
                );
                assert!(game.living_set_equipment(lp, living, EquipmentSlot::Saddle, None));
                assert!(
                    game.living_equipment_stack(lp, living, EquipmentSlot::Saddle)
                        .is_none()
                );
                // The host's own previous mode, which no guest's change may touch.
                lp.common.pl.previous_mode = Some(sunrise_command::args::GameMode::Adventure);
                assert_eq!(game.player_previous_game_mode(lp, player), Some(None));
                assert!(!game.player_set_game_mode(lp, player, GameMode::Survival));
                assert_eq!(game.player_previous_game_mode(lp, player), Some(None));
                assert!(game.player_set_game_mode(lp, player, GameMode::Creative));
                assert_eq!(game.player_game_mode(lp, player), Some(GameMode::Creative));
                assert_eq!(
                    game.player_previous_game_mode(lp, player),
                    Some(Some(GameMode::Survival))
                );
                let abilities = game.player_abilities(lp, player).unwrap();
                assert!(abilities.invulnerable && abilities.may_fly && abilities.instabuild);
                assert!(game.player_set_game_mode(lp, player, GameMode::Survival));
                assert_eq!(game.player_game_mode(lp, player), Some(GameMode::Survival));
                let abilities = game.player_abilities(lp, player).unwrap();
                assert!(!abilities.invulnerable && !abilities.may_fly && !abilities.instabuild);
                // A mode change updates the flags while preserving both supplied speeds.
                let mut written = abilities;
                written.may_build = false;
                written.walk_speed = 0.2;
                written.fly_speed = 0.1;
                assert!(game.player_set_abilities(lp, player, written));
                assert_eq!(game.player_abilities(lp, player), Some(written));
                assert_eq!(game.player_may_build(lp, player), Some(false));
                written.walk_speed = f32::NAN;
                written.fly_speed = f32::INFINITY;
                assert!(game.player_set_abilities(lp, player, written));
                let stored = game.player_abilities(lp, player).unwrap();
                assert!(stored.walk_speed.is_nan());
                assert_eq!(stored.fly_speed, f32::INFINITY);
                assert!(game.player_set_game_mode(lp, player, GameMode::Creative));
                let abilities = game.player_abilities(lp, player).unwrap();
                assert!(abilities.may_build && abilities.instabuild && abilities.may_fly);
                assert!(abilities.walk_speed.is_nan());
                assert_eq!(abilities.fly_speed, f32::INFINITY);
                assert!(game.player_set_game_mode(lp, player, GameMode::Survival));
                let stale = mod_api::__private::game::player_ref(
                    mod_api::WorldEpoch::new(0),
                    player.record(),
                    player.uuid(),
                );
                assert!(!game.player_set_game_mode(lp, stale, GameMode::Creative));
                let other = game
                    .native_lifecycle
                    .epoch()
                    .map(|epoch| {
                        mod_api::EntityRef::new(
                            epoch,
                            mod_api::EntityId::new(13).unwrap(),
                            mod_api::Incarnation::ENTITY,
                        )
                    })
                    .unwrap();
                game.as_player(lp, 12, |game, lp| {
                    let player = game.player(lp, 12).unwrap();
                    let entity = game.entity(lp, 12).unwrap();
                    assert_eq!(player.body(&game.at_ref(lp)).unwrap().entity(), entity);
                    assert_eq!(
                        entity.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some([3.0, 64.0, 5.0])
                    );
                    assert_eq!(
                        entity.uuid(&mut sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        }),
                        Some(12)
                    );
                    let living = game.living(lp, entity).unwrap();
                    let at = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                    assert_eq!(
                        living
                            .with_equipment(&at, EquipmentSlot::MainHand, |stack| {
                                stack.item().id(&at)
                            })
                            .unwrap(),
                        Some("minecraft:stone")
                    );
                    assert_eq!(lp.common.pl.player.as_ref().unwrap().health.health(), 20.0);
                    // The loaded walking speed is the movement speed's base.
                    assert_eq!(
                        lp.common
                            .pl
                            .player
                            .as_mut()
                            .unwrap()
                            .attribute("minecraft:movement_speed")
                            .unwrap(),
                        f64::from(0.25f32)
                    );
                    // In the player's own turn the write reaches the body as well.
                    let mut a = game.player_abilities(lp, player).unwrap();
                    a.may_fly = true;
                    a.walk_speed = 0.3;
                    assert!(game.player_set_abilities(lp, player, a));
                    assert_eq!(game.player_abilities(lp, player), Some(a));
                    assert!(lp.common.pl.player.as_ref().unwrap().may_fly);
                    assert_eq!(
                        other.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some([3.0, 64.0, 5.0])
                    );
                    assert!(game.living(lp, other).is_some());
                })
                .unwrap();
                // A mode change in a turn, then a write in the same turn: the write wins.
                game.as_player(lp, 12, |game, lp| {
                    let player = game.player(lp, 12).unwrap();
                    // The guest's own previous mode is swapped in for the turn.
                    assert_eq!(
                        game.player_previous_game_mode(lp, player),
                        Some(Some(GameMode::Creative))
                    );
                    assert_eq!(game.player_is_secondary_use_active(lp, player), Some(false));
                    lp.common.pl.player.as_mut().unwrap().shift_key_down = true;
                    assert_eq!(game.player_is_secondary_use_active(lp, player), Some(true));
                    lp.common.pl.player.as_mut().unwrap().shift_key_down = false;
                    assert!(game.player_set_game_mode(lp, player, GameMode::Creative));
                    assert_eq!(
                        game.player_previous_game_mode(lp, player),
                        Some(Some(GameMode::Survival))
                    );
                    let mut a = game.player_abilities(lp, player).unwrap();
                    assert!(a.instabuild && a.may_fly);
                    a.fly_speed = 0.4;
                    a.walk_speed = 0.3;
                    assert!(game.player_set_abilities(lp, player, a));
                })
                .unwrap();
                let kept = game.server.players.get(key12).unwrap().mode_view();
                assert_eq!(kept.game_mode(), 1);
                assert_eq!(
                    kept.previous_mode
                        .map(sunrise_core::game_mode::GameMode::id),
                    Some(0)
                );
                assert_eq!(
                    lp.common.pl.previous_mode,
                    Some(sunrise_command::args::GameMode::Adventure)
                );
                assert!(kept.abilities.instabuild);
                assert_eq!(kept.abilities.flying_speed, 0.4);
                assert_eq!(kept.abilities.walking_speed, 0.3);
                // The turn's write is stored in the guest's record.
                let stored = game
                    .server
                    .players
                    .get(key12)
                    .unwrap()
                    .mode_view()
                    .abilities;
                assert!(stored.may_fly && stored.walking_speed == 0.3);
                game.with_player_swap(lp, 12, lp.common.lv.dim(), |game, lp| {
                    assert!(game.entity(lp, 12).is_some());
                    let other = game.entity(lp, 13).unwrap();
                    assert_eq!(
                        other.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some([3.0, 64.0, 5.0])
                    );
                    assert_eq!(
                        other.uuid(&mut sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        }),
                        Some(13)
                    );
                    assert_eq!(
                        other
                            .kind(&sunrise_gameplay::game::server_side::ServerAtRef {
                                g: game,
                                lp: &*lp
                            })
                            .and_then(|kind| kind.id(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                }
                            ))
                            .as_deref(),
                        Some("minecraft:player")
                    );
                    let living = game.living(lp, other).unwrap();
                    let at = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                    assert_eq!(
                        living
                            .with_equipment(&at, EquipmentSlot::MainHand, |stack| {
                                stack.item().id(&at)
                            })
                            .unwrap(),
                        Some("minecraft:stone")
                    );
                    let player = game.player(lp, 13).unwrap();
                    assert_eq!(player.body(&game.at_ref(lp)).unwrap().entity(), other);
                    assert_eq!(
                        player.game_mode(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(GameMode::Survival)
                    );
                    assert!(game.player_set_game_mode(lp, player, GameMode::Creative));
                    assert_eq!(
                        player.game_mode(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(GameMode::Creative)
                    );
                    assert_eq!(game.server.players.actor_conn(), Some(12));
                    let acting = game.player(lp, 12).unwrap();
                    assert!(game.player_set_game_mode(lp, acting, GameMode::Adventure));
                    assert_eq!(game.player_game_mode(lp, acting), Some(GameMode::Adventure));
                    game.with_player_swap(lp, 13, lp.common.lv.dim(), |game, lp| {
                        assert!(
                            game.with_player_swap(lp, 12, lp.common.lv.dim(), |_, _lp| panic!(
                                "active guest re-entered"
                            ))
                            .is_none()
                        );
                        assert_eq!(game.server.players.actor_conn(), Some(13));
                        assert!(game.entity(lp, 12).is_none());
                        assert!(game.player(lp, 12).is_none());
                        assert!(
                            game.living(
                                lp,
                                mod_api::EntityRef::new(
                                    other.epoch(),
                                    mod_api::EntityId::new(12).unwrap(),
                                    mod_api::Incarnation::ENTITY,
                                ),
                            )
                            .is_none()
                        );
                        assert!(game.entity(lp, 13).is_some());
                    })
                    .unwrap();
                    assert_eq!(game.server.players.actor_conn(), Some(12));
                })
                .unwrap();
                assert!(!game.server.players.in_player_action());
                // A player saved in creative (game mode 1, mayfly and instabuild)
                // joins again: without force they stay creative; forced into the
                // default mode (survival) they get its abilities.
                let root =
                    std::env::temp_dir().join(format!("abilities-force-{}", std::process::id()));
                game.server.session.install_fixture_root(root.clone());
                let key13 = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(13)
                    .unwrap()
                    .player;
                {
                    let mut mode = game.server.players.get_mut(key13).unwrap().mode_parts();
                    mode.set_mode(sunrise_core::game_mode::GameMode::Creative);
                    mode.abilities.update_for_mode(1);
                    assert!(mode.abilities.may_fly && mode.abilities.instabuild);
                }
                let (record, attachments) =
                    game.server.players.record_and_attachments(key13).unwrap();
                sunrise_sim::lan::playerdata::save(
                    game.server.lan.as_ref().unwrap().hub.guest(13).unwrap(),
                    record.view(),
                    record.body_view(),
                    record.progress_view(attachments),
                    record.mode_view(),
                    &root,
                    &Default::default(),
                );
                let joined = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                              lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                              force| {
                    let host = game.server.lan.as_mut().unwrap();
                    host.hub.config.default_game_mode = 0;
                    host.hub.config.force_game_mode = force;
                    let key = host.hub.guest(13).unwrap().player;
                    {
                        let mut mode = game.server.players.get_mut(key).unwrap().mode_parts();
                        mode.set_mode(sunrise_core::game_mode::GameMode::Survival);
                        *mode.abilities = Default::default();
                    }
                    game.lan_guest_joined(lp, 13, [0.0, 64.0, 0.0], None);
                    let key = game
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(13)
                        .unwrap()
                        .player;
                    let mode = game.server.players.get(key).unwrap().mode_view();
                    (
                        mode.game_mode(),
                        mode.abilities.may_fly,
                        mode.abilities.instabuild,
                        mode.abilities.may_build,
                    )
                };
                assert_eq!(joined(game, lp, false), (1, true, true, true));
                assert_eq!(joined(game, lp, true), (0, false, false, true));
                // A remote guest can mount through the same handle path as the acting player.
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
                let base = sunrise_sim::store::base::EntityBase::new(
                    mod_api::EntityId::new(21).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 21],
                    sunrise_core::geometry::Vec3::ZERO,
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
                let guest = game.entity(lp, 12).unwrap();
                let vehicle = game.entity(lp, 21).unwrap();
                assert!(game.entity_start_riding(lp, guest, vehicle, true).is_ok());
                assert_eq!(game.side_guest_vehicle(lp, 12), Some(21));
                assert!(game.entity_stop_riding(lp, guest));
                assert_eq!(game.side_guest_vehicle(lp, 12), None);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| guest.dimension = "minecraft:the_nether".into())
                    .unwrap();
                assert!(game.entity_start_riding(lp, guest, vehicle, true).is_err());
                assert!(game.entity_start_riding(lp, vehicle, guest, true).is_err());
                let _ = std::fs::remove_dir_all(root);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entities_in_returns_readable_handles_and_intersects_boxes() {
        use mod_api::{LevelRef, WorldEpoch};
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::entities::ArmorStand;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert!(game.entity(lp, 0).is_none());
                let pos = Vec3::new(1.0, 0.0, 0.0);
                let base = sunrise_sim::store::base::EntityBase::new(
                    mod_api::EntityId::new(12).unwrap(),
                    mod_api::__private::entity_types::ARMOR_STAND,
                    [0, 0, 0, 12],
                    pos,
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                game.admit_new_armor_stand(
                    lp,
                    base,
                    sunrise_sim::store::cold::ColdBase::new(),
                    ArmorStand::new(pos, 0.0),
                );
                let found =
                    collect_game_entities_in(game, lp, level, [0.0, 0.0, -1.0], [0.8, 1.0, 1.0])
                        .unwrap();
                assert_eq!(found.len(), 1);
                assert_eq!(game.entity_position(lp, found[0]), Some([1.0, 0.0, 0.0]));
                assert_eq!(
                    game.entity_kind(lp, found[0])
                        .and_then(|kind| kind.id(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ))
                        .as_deref(),
                    Some("minecraft:armor_stand")
                );
                assert!(
                    collect_game_entities_in(game, lp, level, [0.0, 0.0, -1.0], [0.75, 1.0, 1.0])
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(
                    collect_game_entities_in(
                        game,
                        lp,
                        LevelRef::new(WorldEpoch::new(0), lp.common.lv.dim().key()),
                        [0.0; 3],
                        [2.0; 3]
                    ),
                    Err(LevelReadError::Stale)
                );
            });
        });
    }

    /// A fake player takes the next ID from the shared counter whatever its top bit (#6374):
    /// one created just past `i32::MAX` holds the full ID and its UUID, is found again by the
    /// same call, and is not listed as an online player.
    #[test]
    #[ignore = "daily"]
    fn a_fake_player_takes_an_id_past_the_signed_boundary() {
        use sunrise_sim::lan::{NetConfig, hub::HubConfig};
        with_game(|game| {
            game.with_turn(|game, lp| {
                let config = HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 10,
                    simulation_distance: 10,
                    allow_flight: false,
                    seed: 0,
                    max_players: 20,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                };
                game.lan_host(
                    lp,
                    sunrise_gameplay::game::server_side::lan::LanSettings {
                        port: 0,
                        guest_commands: false,
                        force_game_mode: false,
                    },
                    NetConfig {
                        announce: false,
                        ..NetConfig::lan(0, "boundary".into(), 2)
                    },
                    config,
                )
                .unwrap();
                game.server.next_entity = 0x7FFF_FFFF;
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let made = game.fake_player(lp, level, 4321, "boundary").unwrap();
                assert_eq!(made.body(&game.at_ref(lp)).unwrap().id().get(), 0x8000_0000);
                assert_eq!(made.uuid(), 4321);
                assert_eq!(game.server.next_entity, 0x8000_0000);
                // The same call finds the same fake again.
                assert_eq!(game.fake_player(lp, level, 4321, "boundary"), Some(made));
                assert_eq!(game.server.next_entity, 0x8000_0000);
                let guest = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .find(|g| g.uuid == 4321)
                    .unwrap();
                assert_eq!(guest.entity_id as u32, 0x8000_0000);
                assert!(!guest.participates_online());
                assert_eq!(game.player_is_fake(lp, made), Some(true));
                assert!(
                    game.player(lp, 4321).is_none(),
                    "a fake is not an online player"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn connectionless_guest_has_no_transport() {
        use mod_api::HostTransaction;
        use std::sync::{Arc, atomic::Ordering};
        use sunrise_core::geometry::Vec3;
        use sunrise_protocol::packets::{
            configuration::ClientInformation,
            play::{Clientbound, Distance},
        };
        use sunrise_sim::{
            lan::{
                Joined, Lan, NetConfig, PlayerSender,
                chunks::ChunkEncoder,
                conn::{Holding, flush_all},
                data::SyncData,
                guest::Guest,
                hub::{Hub, HubConfig},
            },
            motion::PlayerMotion,
        };
        with_game(|game| {
            game.with_turn(|game, lp| {
                let mut sync = SyncData::empty();
                sync.dynamic.registries.insert(
                    "minecraft:dimension_type".into(),
                    [
                        "minecraft:overworld",
                        "minecraft:the_nether",
                        "minecraft:the_end",
                    ]
                    .map(|name| (name.to_owned(), None))
                    .to_vec(),
                );
                let sync = Arc::new(sync);
                let net = NetConfig {
                    announce: false,
                    ..NetConfig::lan(0, "test".into(), 2)
                };
                let lan = Lan::start_with(sync.clone(), net).unwrap();
                let real_id = lan.shared.next_id().unwrap();
                let fake_id = lan.shared.next_id().unwrap();
                assert_ne!(real_id, fake_id);
                let encoder = ChunkEncoder::new(
                    [] as [(Arc<str>, bool); 0],
                    &sunrise_protocol::registry::Builtin::default(),
                    &[],
                    &[],
                    Default::default(),
                );
                let config = HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 10,
                    simulation_distance: 10,
                    allow_flight: false,
                    seed: 0,
                    max_players: 20,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                };
                let mut hub = Hub::new(
                    lan,
                    sync,
                    encoder,
                    config.clone(),
                    std::sync::Arc::new(
                        sunrise_gameplay_common::game::test_server_load()
                            .loop_context(sunrise_world::native_load_context::LoopSide::Server, []),
                    ),
                );
                let motion = PlayerMotion::new(game.motion, Vec3::ZERO);
                let fake_key = game
                    .server
                    .players
                    .allocate_with(
                        sunrise_sim::lan::ActorIdentity {
                            conn: fake_id,
                            uuid: 2,
                            entity_id: 2,
                            fake: true,
                            name: "fake".into(),
                        },
                        sunrise_gameplay::game::server_side::PlayerRecord::for_guest(),
                    )
                    .unwrap();
                let fake = Guest::connectionless(fake_key, fake_id, 2, "fake".into(), 2, [0.0; 3]);
                let fake_mode = {
                    let mode = game.server.players.get(fake_key).unwrap().mode_view();
                    (mode.game_mode(), mode.permission, mode.sleeping)
                };
                let mut fake_body = game.server.players.get_mut(fake_key).unwrap().body_parts();
                fake_body.body.install(|_| Box::new(motion));
                let fake_view = fake_body.view();
                assert!(fake.placed && fake_view.body.motion().is_some());
                assert!(fake.loaded && fake.client_loaded(fake_view));
                assert!(!fake.participates_online() && !fake.participates_in_player_simulation());
                assert_eq!((fake_mode.0, fake_mode.1, fake.input), (0, 0, 0));
                assert!(fake_mode.2.is_none() && fake.menu.is_none());
                let (tx, rx) = std::sync::mpsc::channel();
                let real_key = game
                    .server
                    .players
                    .allocate_with(
                        sunrise_sim::lan::ActorIdentity {
                            conn: real_id,
                            uuid: 1,
                            entity_id: 1,
                            fake: false,
                            name: "real".into(),
                        },
                        sunrise_gameplay::game::server_side::PlayerRecord::for_guest(),
                    )
                    .unwrap();
                let mut real = Guest::new(
                    real_key,
                    Joined {
                        conn: real_id,
                        uuid: 1,
                        name: "real".into(),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx, Arc::default()),
                        latency: Arc::default(),
                        address: ([127, 0, 0, 1], 1).into(),
                        expected: false,
                    },
                    1,
                    [0.0; 3],
                    10,
                );
                real.placed = true;
                hub.guests.push(real, &mut game.server.players);
                hub.guests.push(fake, &mut game.server.players);
                let level = hub.register_level(sunrise_core::level_key::LevelKey::OVERWORLD);
                assert!(hub.here(level, &hub.guests[0]));
                assert!(!hub.here(level, &hub.guests[1]));
                let packet = Clientbound::SetSimulationDistance(Distance { distance: 8 });
                let hold = Holding::start();
                hub.send_to(fake_id, &packet);
                hub.broadcast(&packet);
                hub.guests[1].sender.send_many([vec![1, 2, 3]]);
                flush_all(hub.guests.iter().map(|g| &g.sender));
                drop(hold);
                assert_eq!(hub.guests[1].sender.pending.load(Ordering::Relaxed), 0);
                assert!(rx.recv_timeout(std::time::Duration::from_secs(2)).is_ok());
                game.lan_host(
                    lp,
                    sunrise_gameplay::game::server_side::lan::LanSettings {
                        port: 0,
                        guest_commands: false,
                        force_game_mode: false,
                    },
                    NetConfig {
                        announce: false,
                        ..NetConfig::lan(0, "swap".into(), 2)
                    },
                    config,
                )
                .unwrap();
                let host = game.server.lan.as_mut().unwrap();
                host.hub.guests = std::mem::take(&mut hub.guests);
                game.server
                    .players
                    .get_mut(fake_key)
                    .unwrap()
                    .body_parts()
                    .body
                    .set_position([1600.0, 64.0, 0.0]);
                game.lan_update_streaming(lp);
                assert!(
                    lp.lv
                        .streaming
                        .extra
                        .iter()
                        .any(|(chunk, _)| *chunk == (0, 0))
                );
                assert!(
                    !lp.lv
                        .streaming
                        .extra
                        .iter()
                        .any(|(chunk, _)| *chunk == (100, 0))
                );
                game.server.next_entity = 100;
                game.server.lan.as_ref().unwrap().hub.lan.shared.next_id();
                game.server.lan.as_ref().unwrap().hub.lan.shared.next_id();
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let role = game.options.execution_role;
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                assert!(game.fake_player(lp, level, 1234, "machine").is_none());
                game.options.execution_role = role;
                let made = game.fake_player(lp, level, 1234, "machine").unwrap();
                assert_eq!(game.fake_player(lp, level, 1234, "machine"), Some(made));
                assert!(game.fake_player(lp, level, 1234, "other").is_none());
                assert!(game.fake_player(lp, level, 1, "real").is_none());
                assert_eq!(game.player_is_fake(lp, made), Some(true));
                assert!(game.player(lp, 1234).is_none());
                let mut abilities = game.player_abilities(lp, made).unwrap();
                abilities.may_fly = true;
                assert!(game.player_set_abilities(lp, made, abilities));
                assert!(game.player_abilities(lp, made).unwrap().may_fly);
                assert!(game.player_set_food_level(lp, made, 10));
                assert!(game.player_feed(lp, made, 3, 0.0));
                assert_eq!(game.player_food(lp, made).unwrap().level, 13);
                assert!(game.player_set_experience_levels(lp, made, 7));
                assert_eq!(game.player_experience(lp, made).unwrap().level, 7);
                assert!(game.player_set_item_cooldown(lp, made, "minecraft:stone", 20));
                assert_eq!(
                    game.player_has_item_cooldown(lp, made, "minecraft:stone"),
                    Some(true)
                );
                assert!(game.player_remove_fake(made));
                assert!(!game.player_remove_fake(made));
                assert_eq!(game.player_is_fake(lp, made), None);
                let replacement = game.fake_player(lp, level, 1234, "machine").unwrap();
                assert_ne!(made, replacement);
                let saved_root = game.server.session.fixture_root_path().clone();
                let scratch = std::env::current_dir()
                    .unwrap()
                    .join("target/fake-player-save-test");
                let _ = std::fs::remove_dir_all(&scratch);
                game.server.session.install_fixture_root(scratch.clone());
                let host = game.server.lan.as_mut().unwrap();
                let i = host.hub.guests.iter().position(|g| g.uuid == 1234).unwrap();
                let mut actor = host.hub.guests.remove(i, &mut game.server.players);
                game.save_guest(lp, &mut actor);
                game.server.lan.as_mut().unwrap().hub.guests.insert(
                    i,
                    actor,
                    &mut game.server.players,
                );
                assert!(!scratch.exists());
                game.server.session.install_fixture_root(saved_root);
                let conn = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .find(|g| g.uuid == 1234)
                    .unwrap()
                    .conn;
                game.as_player(lp, conn, |game, lp| {
                    assert_eq!(game.player_permission_level(lp, replacement), Some(0));
                    assert!(!game.player_remove_fake(replacement));
                    assert!(game.fake_player(lp, level, 4321, "other").is_none());
                })
                .unwrap();
                assert!(game.player_remove_fake(replacement));
                let overworld_actor = game.fake_player(lp, level, 2345, "parked").unwrap();
                let attachment = sunrise_mod_runtime::attachments::AttachmentType {
                    namespace: "test",
                    name: "identity",
                    default: || 0i32,
                    codec: None,
                    copy_on_death: false,
                    sync_codec: None,
                };
                let holder = sunrise_mod_runtime::attachments::Holder::Player(2345);
                game.options.dedicated = Some(Vec::new());
                let real_holder = sunrise_mod_runtime::attachments::Holder::Player(1);
                attachment
                    .set(
                        game.attachment_map_quiet(
                            lp,
                            real_holder,
                            mod_api::AttachmentAccess::Existing,
                        )
                        .unwrap(),
                        sunrise_mod_runtime::attachments::Holder::Level,
                        17,
                    )
                    .unwrap();
                attachment
                    .set(
                        game.attachment_map_quiet(lp, holder, mod_api::AttachmentAccess::Existing)
                            .unwrap(),
                        sunrise_mod_runtime::attachments::Holder::Level,
                        3,
                    )
                    .unwrap();
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok())
                    .is_some()
                );
                let nether = game.level(lp, "minecraft:the_nether").unwrap();
                assert!(game.fake_player(lp, level, 3456, "other").is_none());
                let nether_actor = game.fake_player(lp, nether, 2345, "parked").unwrap();
                attachment
                    .set(
                        game.attachment_map_quiet(lp, holder, mod_api::AttachmentAccess::Existing)
                            .unwrap(),
                        sunrise_mod_runtime::attachments::Holder::Level,
                        8,
                    )
                    .unwrap();
                assert_eq!(
                    attachment
                        .get(
                            game.attachment_map_quiet(
                                lp,
                                holder,
                                mod_api::AttachmentAccess::Existing
                            )
                            .unwrap(),
                            sunrise_mod_runtime::attachments::Holder::Level
                        )
                        .unwrap(),
                    8
                );
                assert_ne!(overworld_actor, nether_actor);
                let host: &mut dyn mod_api::ServerHost =
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                let aborted: Result<(), mod_api::TransactionError<()>> =
                    host.transaction(|host, _| {
                        attachment.set(host, holder, 99).unwrap();
                        Err(())
                    });
                assert!(aborted.is_err());
                assert_eq!(
                    attachment
                        .get(
                            game.attachment_map_quiet(
                                lp,
                                holder,
                                mod_api::AttachmentAccess::Existing
                            )
                            .unwrap(),
                            sunrise_mod_runtime::attachments::Holder::Level
                        )
                        .unwrap(),
                    8
                );
                let place = mod_api::ItemPlace::PlayerSlot {
                    player: 2345,
                    slot: 0,
                };
                let sticks = mod_api::ItemResource::of(
                    &sunrise_gameplay_common::game::api_values::test_snapshot(
                        &sunrise_items::items::ItemStack::new("minecraft:stick", 1),
                    ),
                );
                let host: &mut dyn mod_api::ServerHost =
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                let rolled_back: Result<(), mod_api::TransactionError<()>> =
                    host.transaction(|host, tx| {
                        assert_eq!(place.insert(host, tx, &sticks, 1), Ok(1));
                        Err(())
                    });
                assert!(rolled_back.is_err());
                assert!(
                    place
                        .with_stack(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            |_| ()
                        )
                        .is_none()
                );
                let actor_id = overworld_actor.body(&game.at_ref(lp)).unwrap().id().get();
                let actor_key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .find(|g| g.entity_id as u32 == actor_id)
                    .unwrap()
                    .player;
                assert_eq!(
                    game.server.players.get(actor_key).unwrap().common.inventory[0],
                    None
                );
                let host: &mut dyn mod_api::ServerHost =
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                assert_eq!(
                    host.transaction(|host, tx| place.insert(host, tx, &sticks, 1)),
                    Ok(1)
                );
                assert_eq!(
                    place
                        .with_stack(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            |stack| stack.count()
                        )
                        .unwrap(),
                    1
                );
                assert_eq!(
                    game.fake_player(lp, nether, 2345, "parked"),
                    Some(nether_actor)
                );
                assert!(game.player_set_experience_levels(lp, nether_actor, 8));
                assert!(game.player_set_experience_levels(lp, overworld_actor, 3));
                assert_eq!(game.player_experience(lp, nether_actor).unwrap().level, 8);
                assert_eq!(
                    game.player_experience(lp, overworld_actor).unwrap().level,
                    3
                );
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok())
                    .is_some()
                );
                assert_eq!(
                    attachment
                        .get(
                            game.attachment_map_quiet(
                                lp,
                                holder,
                                mod_api::AttachmentAccess::Existing
                            )
                            .unwrap(),
                            sunrise_mod_runtime::attachments::Holder::Level
                        )
                        .unwrap(),
                    3
                );
                assert!(game.player_remove_fake(overworld_actor));
                assert_eq!(
                    attachment
                        .get(
                            game.attachment_map_quiet(
                                lp,
                                real_holder,
                                mod_api::AttachmentAccess::Existing
                            )
                            .unwrap(),
                            sunrise_mod_runtime::attachments::Holder::Level
                        )
                        .unwrap(),
                    17
                );
                (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| {
                    game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok()
                })
                .expect("entered Nether");
                assert_eq!(
                    attachment
                        .get(
                            game.attachment_map_quiet(
                                lp,
                                holder,
                                mod_api::AttachmentAccess::Existing
                            )
                            .unwrap(),
                            sunrise_mod_runtime::attachments::Holder::Level
                        )
                        .unwrap(),
                    8
                );
                assert!(game.player_remove_fake(nether_actor));
                (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| {
                    game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok()
                })
                .expect("entered Overworld");
                game.options.dedicated = None;
                let players = game.native_server_players();
                assert_eq!(players.len(), 1);
                assert_eq!(players[0].uuid(), 1);
                // A fake record in the Nether does not keep that level ticking.
                {
                    let value = "minecraft:the_nether".into();
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(1, |guest| guest.dimension = value);
                }
                let ticking = game.levels_to_tick(lp);
                assert!(!ticking.contains(&sunrise_gameplay_common::game::Dim::Nether));
                {
                    let value = "minecraft:the_nether".into();
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.dimension = value);
                }
                assert!(
                    game.levels_to_tick(lp)
                        .contains(&sunrise_gameplay_common::game::Dim::Nether)
                );
                {
                    let value = "minecraft:overworld".into();
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.dimension = value);
                }
                game.server.players.forged_actor().conn = Some(real_id);
                let selector = sunrise_command::args::Selector {
                    kind: 'a',
                    limit: usize::MAX,
                    ..Default::default()
                };
                assert_eq!(game.select(lp, &selector).len(), 1);
                let named = sunrise_command::args::Selector {
                    player_name: Some("fake".into()),
                    ..Default::default()
                };
                assert!(game.select(lp, &named).is_empty());
                assert!(game.run_command_quietly(lp, "list"));
                assert!(!game.run_command_quietly(lp, "tp fake 0 64 0"));
                game.server.players.forged_actor().conn = None;
                for (conn, learns) in [(fake_id, false), (real_id, true)] {
                    game.as_player(lp, conn, |game, lp| {
                        let mut book =
                            sunrise_items::items::ItemStack::new("minecraft:knowledge_book", 1);
                        book.data_mut().set_other(
                            "minecraft:recipes",
                            Some(sunrise_core::nbt::Tag::List(vec![
                                sunrise_core::nbt::Tag::String("minecraft:stick".into()),
                            ])),
                        );
                        let slot = game.held_slot(&lp.common);
                        *game.stack_in_mut(&mut lp.common, slot) = Some(book.clone());
                        assert!(game.use_knowledge_book(lp, &book));
                        assert!(game.stack_in(&lp.common, slot).is_none());
                        assert_eq!(lp.pl.data.recipe_book.knows("minecraft:stick"), learns);
                    })
                    .unwrap();
                }
                lp.pl
                    .out
                    .packets
                    .push(Clientbound::SetSimulationDistance(Distance { distance: 4 }));
                game.as_player(lp, fake_id, |game, lp| {
                    assert!(game.server.players.actor_fake());
                    assert!(
                        lp.common
                            .pl
                            .player
                            .as_ref()
                            .is_some_and(|p| p.client_loaded)
                    );
                    assert!(game.player_view(lp).is_none());
                    let mut visited = 0;
                    game.for_each_player(lp, |_, _lp| visited += 1);
                    assert_eq!(visited, 0);
                    let before = lp.common.pl.stats.get("custom", "minecraft:jump");
                    game.award_stat(lp, "custom", "minecraft:jump", 1);
                    assert_eq!(lp.common.pl.stats.get("custom", "minecraft:jump"), before);
                    game.trigger(lp, "minecraft:tick", |_, _| {
                        panic!("fake criterion evaluated")
                    });
                    assert_eq!(game.award_recipes(lp, &["minecraft:test".into()]), 0);
                    let source = sunrise_command::args::Selector {
                        kind: 's',
                        limit: 1,
                        ..Default::default()
                    };
                    assert_eq!(
                        game.select(lp, &source),
                        vec![sunrise_gameplay_common::game::commands_common::Target::Player]
                    );
                    let named = sunrise_command::args::Selector {
                        player_name: Some("fake".into()),
                        ..Default::default()
                    };
                    assert!(game.select(lp, &named).is_empty());
                    let uuid = sunrise_command::args::Selector {
                        uuid: Some(2),
                        ..Default::default()
                    };
                    assert!(game.select(lp, &uuid).is_empty());
                    lp.pl
                        .out
                        .packets
                        .push(Clientbound::SetSimulationDistance(Distance {
                            distance: 12,
                        }));
                    lp.pl.out.entity_events.push(3);
                    lp.pl.out.cooldowns.push(("minecraft:test".into(), 20));
                })
                .unwrap();
                assert_eq!(lp.pl.out.packets.len(), 1);
                assert!(lp.pl.out.entity_events.is_empty() && lp.pl.out.cooldowns.is_empty());
                assert_eq!(
                    game.server.lan.as_ref().unwrap().hub.guests[1]
                        .sender
                        .pending
                        .load(Ordering::Relaxed),
                    0
                );
                assert!(rx.try_recv().is_err());
                game.with_player_swap(lp, real_id, lp.common.lv.dim(), |game, lp| {
                    assert!(!game.server.players.actor_fake());
                    lp.pl.out.cooldowns.push(("minecraft:real".into(), 7));
                    lp.pl
                        .out
                        .player_sounds
                        .push(("outer".into(), [0.0; 3], 1.0, 1.0));
                    game.as_player(lp, fake_id, |game, lp| {
                        assert!(game.server.players.actor_fake());
                        lp.pl.out.cooldowns.push(("minecraft:fake".into(), 20));
                    })
                    .unwrap();
                    assert!(!game.server.players.actor_fake());
                    assert_eq!(lp.pl.out.cooldowns.len(), 1);
                    assert_eq!(&*lp.pl.out.cooldowns[0].0, "minecraft:real");
                    assert_eq!(lp.pl.out.player_sounds[0].0, "outer");
                    lp.pl.out.player_sounds.clear();
                })
                .unwrap();
                let out = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
                let sunrise_sim::lan::Out::Packet(body) = out else {
                    panic!("expected cooldown packet")
                };
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                let id = reader.varint().unwrap();
                let packet = Clientbound::decode(id, reader.rest()).unwrap();
                let Clientbound::Cooldown(cooldown) = packet else {
                    panic!("expected cooldown")
                };
                assert_eq!(cooldown.group, "minecraft:real");
                assert_eq!(cooldown.duration, 7);
                assert!(rx.try_recv().is_err());

                // A real turn nested in a fake must not receive the fake's cooldown.
                game.with_player_swap(lp, fake_id, lp.common.lv.dim(), |game, lp| {
                    assert!(game.server.players.actor_fake());
                    lp.pl.out.cooldowns.push(("minecraft:fake_outer".into(), 8));
                    lp.pl
                        .out
                        .player_sounds
                        .push(("fake_outer".into(), [0.0; 3], 1.0, 1.0));
                    game.as_player(lp, real_id, |game, lp| {
                        assert!(!game.server.players.actor_fake());
                        let before = lp.common.pl.stats.get("custom", "minecraft:jump");
                        game.award_stat(lp, "custom", "minecraft:jump", 1);
                        assert_eq!(
                            lp.common.pl.stats.get("custom", "minecraft:jump"),
                            before + 1
                        );
                        lp.pl.out.cooldowns.push(("minecraft:real_inner".into(), 9));
                    })
                    .unwrap();
                    assert!(game.server.players.actor_fake());
                    assert_eq!(&*lp.pl.out.cooldowns[0].0, "minecraft:fake_outer");
                    assert_eq!(lp.pl.out.player_sounds[0].0, "fake_outer");
                    lp.pl.out.player_sounds.clear();
                })
                .unwrap();
                let sunrise_sim::lan::Out::Packet(body) =
                    rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()
                else {
                    panic!("expected cooldown")
                };
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                let id = reader.varint().unwrap();
                let Clientbound::Cooldown(cooldown) =
                    Clientbound::decode(id, reader.rest()).unwrap()
                else {
                    panic!("expected cooldown")
                };
                assert_eq!(cooldown.group, "minecraft:real_inner");
                assert!(rx.try_recv().is_err());

                // Two real nested turns deliver each queue to its own connection.
                let (tx2, rx2) = std::sync::mpsc::channel();
                let second_key = game
                    .server
                    .players
                    .allocate_with(
                        sunrise_sim::lan::ActorIdentity {
                            conn: 3,
                            uuid: 3,
                            entity_id: 3,
                            fake: false,
                            name: "second".into(),
                        },
                        sunrise_gameplay::game::server_side::PlayerRecord::for_guest(),
                    )
                    .unwrap();
                let mut second = Guest::new(
                    second_key,
                    Joined {
                        conn: 3,
                        uuid: 3,
                        name: "second".into(),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx2, Arc::default()),
                        latency: Arc::default(),
                        address: ([127, 0, 0, 1], 3).into(),
                        expected: false,
                    },
                    3,
                    [0.0; 3],
                    10,
                );
                second.placed = true;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(second, &mut game.server.players);
                game.with_player_swap(lp, real_id, lp.common.lv.dim(), |game, lp| {
                    lp.pl
                        .out
                        .cooldowns
                        .push(("minecraft:real_outer".into(), 10));
                    lp.pl
                        .out
                        .player_sounds
                        .push(("real_outer".into(), [0.0; 3], 1.0, 1.0));
                    game.as_player(lp, 3, |game, lp| {
                        assert_eq!(game.server.players.actor_conn(), Some(3));
                        assert!(
                            game.as_player(lp, real_id, |_, _lp| panic!("active guest re-entered"))
                                .is_none()
                        );
                        assert_eq!(game.server.players.actor_conn(), Some(3));
                        lp.pl
                            .out
                            .cooldowns
                            .push(("minecraft:real_second".into(), 11))
                    })
                    .unwrap();
                    assert_eq!(&*lp.pl.out.cooldowns[0].0, "minecraft:real_outer");
                    assert_eq!(lp.pl.out.player_sounds[0].0, "real_outer");
                    lp.pl.out.player_sounds.clear();
                })
                .unwrap();
                for (receiver, expected) in [
                    (&rx, "minecraft:real_outer"),
                    (&rx2, "minecraft:real_second"),
                ] {
                    let sunrise_sim::lan::Out::Packet(body) = receiver
                        .recv_timeout(std::time::Duration::from_secs(2))
                        .unwrap()
                    else {
                        panic!("expected cooldown")
                    };
                    let mut reader = sunrise_protocol::buf::Reader::new(&body);
                    let id = reader.varint().unwrap();
                    let Clientbound::Cooldown(cooldown) =
                        Clientbound::decode(id, reader.rest()).unwrap()
                    else {
                        panic!("expected cooldown")
                    };
                    assert_eq!(cooldown.group, expected);
                    assert!(receiver.try_recv().is_err());
                }
                let fake = game.fake_player(lp, level, 5678, "joiner").unwrap();
                (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| {
                    game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok()
                })
                .expect("entered Nether");
                let nether = game.level(lp, "minecraft:the_nether").unwrap();
                let other_fake = game.fake_player(lp, nether, 5678, "joiner").unwrap();
                (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| {
                    game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok()
                })
                .expect("entered Overworld");
                let saved_root = game.server.session.fixture_root_path().clone();
                let scratch = std::env::current_dir()
                    .unwrap()
                    .join("target/fake-login-save-test");
                let _ = std::fs::remove_dir_all(&scratch);
                game.server.session.install_fixture_root(scratch.clone());
                let shared = &game.server.lan.as_ref().unwrap().hub.lan.shared;
                let conn = shared.next_id().unwrap();
                let (tx, _rx) = std::sync::mpsc::channel();
                shared
                    .events
                    .send(sunrise_sim::lan::NetEvent::Joined(
                        Box::new(Joined {
                            conn,
                            uuid: 5678,
                            name: "joiner".into(),
                            properties: Vec::new(),
                            info: ClientInformation::new(8),
                            brand: String::new(),
                            sender: PlayerSender::new(tx, Arc::default()),
                            latency: Arc::default(),
                            address: ([127, 0, 0, 1], 1).into(),
                            expected: false,
                        }),
                        None,
                    ))
                    .unwrap();
                use mod_api;
                struct Logout(std::sync::Arc<std::sync::atomic::AtomicUsize>);
                #[mod_api::__subscriptions]
                impl mod_api::Hooks for Logout {
                    fn player_logged_out(
                        &self,
                        _: &mut dyn mod_api::ServerHost,
                        _: &mut mod_api::PlayerLoggedOutEvent<'_>,
                    ) {
                        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                let logouts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "logout-test",
                    Box::new(Logout(logouts.clone())),
                )]
                .into();
                mod_platform::testing::with_mods(mods, || {
                    game.native_player_logged_out(lp, 0, "control");
                    assert_eq!(logouts.swap(0, std::sync::atomic::Ordering::Relaxed), 1);
                    game.tick_lan_ingress(lp);
                    assert_eq!(logouts.load(std::sync::atomic::Ordering::Relaxed), 0);
                });
                assert_eq!(game.player_is_fake(lp, fake), None);
                assert_eq!(game.player_is_fake(lp, other_fake), None);
                assert!(
                    !sunrise_sim::lan::playerdata::path(&scratch, 5678).exists(),
                    "fake login replacement saved player data"
                );
                game.server.session.install_fixture_root(saved_root);
                let matching: Vec<_> = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .filter(|g| g.uuid == 5678)
                    .collect();
                assert_eq!(matching.len(), 1);
                assert!(matching[0].participates_online());
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "logout-shutdown-test",
                    Box::new(Logout(logouts.clone())),
                )]
                .into();
                let real_count = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .filter(|g| g.placed && g.participates_online())
                    .count();
                mod_platform::testing::with_mods(mods, || game.native_players_leaving(lp));
                assert_eq!(logouts.load(Ordering::Relaxed), real_count);
                game.award_leave_game_to_all(lp);
                let host = game.server.lan.as_mut().unwrap();
                assert!(
                    !game
                        .server
                        .players
                        .by_conn(host, fake_id)
                        .unwrap()
                        .server
                        .left_game
                );
                assert!(
                    game.server
                        .players
                        .by_conn(host, real_id)
                        .unwrap()
                        .server
                        .left_game
                );
                host.hub.ticks = 2401;
                assert_eq!(game.ban_ip_target("fake"), None);
                assert_eq!(game.ban_ip_target("real").as_deref(), Some("127.0.0.1"));
                game.kick_idle(1);
                let host = game.server.lan.as_ref().unwrap();
                assert!(host.hub.guest(fake_id).unwrap().left_reason.is_empty());
                assert!(!host.hub.guest(real_id).unwrap().left_reason.is_empty());
                let old = game.fake_player(lp, level, 6789, "reopen").unwrap();
                game.native_lifecycle_world_closed(lp);
                game.native_lifecycle_open_started(lp);
                let reopened = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert_ne!(level.epoch(), reopened.epoch());
                assert_eq!(game.player_is_fake(lp, old), None);
                let fresh = game.fake_player(lp, reopened, 6789, "reopen").unwrap();
                assert_ne!(fresh, old);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn level_reads_whether_a_block_conducts_redstone() {
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                for (name, conducts) in [
                    ("minecraft:stone", true),
                    ("minecraft:glass", false),
                    ("minecraft:stone_slab", false),
                ] {
                    let state = game.pack.assets.registry.default_state(name).unwrap();
                    lp.common.lv.world.set(0, 64, 0, state).unwrap();
                    assert_eq!(
                        level.is_redstone_conductor(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            [0, 64, 0]
                        ),
                        Some(conducts),
                        "{name}"
                    );
                }
                // An unloaded position is unknown, not a guess.
                assert_eq!(
                    level.is_redstone_conductor(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [160, 64, 0]
                    ),
                    None
                );
            });
        });
    }

    /// `BlockState.isSuffocating(level, pos)` of a state that need not be placed: the cell's
    /// shulker box block entity decides a shulker box (`Blocks.shulkerBox`), absent counting as
    /// closed, while stone and glass ignore the level.
    #[test]
    #[ignore = "daily"]
    fn level_reads_whether_a_supplied_state_suffocates_at_a_position() {
        use std::sync::Arc;
        use sunrise_client::chunk::Chunk;
        use sunrise_level::shulker_box::{Shulker, ShulkerStatus};
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let [stone, glass, shulker] = [
                    "minecraft:stone",
                    "minecraft:glass",
                    "minecraft:shulker_box",
                ]
                .map(|name| {
                    mod_api::prelude::BlockStatesHost::block_state_id(
                        &sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp,
                        },
                        name,
                    )
                    .unwrap()
                });
                // The cell holds air: each state answers as if it stood there.
                assert_eq!(
                    level.state_is_suffocating(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        stone,
                        [0, 64, 0]
                    ),
                    Some(true)
                );
                assert_eq!(
                    level.state_is_suffocating(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        glass,
                        [0, 64, 0]
                    ),
                    Some(false)
                );
                assert_eq!(
                    level.state_is_suffocating(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        shulker,
                        [0, 64, 0]
                    ),
                    Some(true)
                );
                // The state alone cannot say; the position can.
                {
                    use mod_api::HostBlockStates;
                    assert_eq!(
                        sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                            .block_states()
                            .is_suffocating(shulker),
                        None
                    );
                }
                let placed = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:shulker_box")
                    .unwrap();
                lp.common.lv.world.set(0, 64, 0, placed).unwrap();
                for status in [
                    ShulkerStatus::Closed,
                    ShulkerStatus::Opening,
                    ShulkerStatus::Opened,
                    ShulkerStatus::Closing,
                ] {
                    lp.common.lv.world.shulkers.insert(
                        [0, 64, 0],
                        Shulker {
                            status,
                            ..Default::default()
                        },
                    );
                    assert_eq!(
                        level.state_is_suffocating(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            shulker,
                            [0, 64, 0]
                        ),
                        Some(status == ShulkerStatus::Closed),
                        "{status:?}"
                    );
                    assert_eq!(
                        level.state_is_suffocating(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            stone,
                            [0, 64, 0]
                        ),
                        Some(true),
                        "{status:?}"
                    );
                }
                // One cell over there is no box: the same state suffocates there.
                assert_eq!(
                    level.state_is_suffocating(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        shulker,
                        [1, 64, 0]
                    ),
                    Some(true)
                );
                // A parked level answers from its own block entities.
                lp.common.lv.world.shulkers.insert(
                    [0, 64, 0],
                    Shulker {
                        status: ShulkerStatus::Opened,
                        ..Default::default()
                    },
                );
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok())
                    .is_some()
                );
                assert_eq!(
                    level.state_is_suffocating(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        shulker,
                        [0, 64, 0]
                    ),
                    Some(false)
                );
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok())
                    .is_some()
                );
                lp.common.lv.world.shulkers.remove(&[0, 64, 0]);
                // Unloaded and out-of-height positions are unknown, not a guess.
                assert_eq!(
                    level.state_is_suffocating(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        stone,
                        [160, 64, 0]
                    ),
                    None
                );
                assert_eq!(
                    level.state_is_suffocating(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        stone,
                        [0, 10000, 0]
                    ),
                    None
                );
            });
        });
    }

    /// A world's data pack that replaces `#minecraft:causes_suffocation` and
    /// `#minecraft:mineable/pickaxe` changes the server's reads of those tables: both
    /// suffocation reads, the state alone and at a position, and the correct-tool read follow the
    /// world's tables, which the server's state owns, through its host and inside a block
    /// callback's level. The side a motion tick lends a friction part keeps the game's own
    /// tables, and so does the client's host, whose state holds no world's packs yet.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_world_pack_decides_the_hosts_table_reads_on_its_side() {
        use mod_api::HostBlockStates;
        use std::sync::Arc;
        use sunrise_client::chunk::Chunk;
        let pickaxe = || {
            mod_api::ItemStack::of(mod_api::__private::item_key("minecraft:iron_pickaxe").unwrap())
        };
        with_client_game(|client| {
            client.with_here(|client, lp2| {
                with_game(|game| {
                    game.with_turn(|game, lp3| {
                        let root = std::env::temp_dir()
                            .join(format!("sunrise-side-tables-pack-{}", std::process::id()));
                        let _ = std::fs::remove_dir_all(&root);
                        game.options.game_dir = Some(root.join("game"));
                        game.build_registries();
                        lp3.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                        let [stone, dirt] = ["minecraft:stone", "minecraft:dirt"].map(|name| {
                            mod_api::prelude::BlockStatesHost::block_state_id(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: &*game,
                                    lp: &*lp3,
                                },
                                name,
                            )
                            .unwrap()
                        });
                        // The game's own tables: stone suffocates and is a pickaxe's, dirt a shovel's.
                        let level = game.level(lp3, lp3.common.lv.dim().id()).unwrap();
                        assert_eq!(
                            sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp3 }
                                .block_states()
                                .is_suffocating(stone),
                            Some(true)
                        );
                        assert_eq!(
                            level.state_is_suffocating(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp3
                                },
                                stone,
                                [0, 64, 0]
                            ),
                            Some(true)
                        );
                        assert_eq!(
                            sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp3 }
                                .block_states()
                                .is_correct_tool_for_drops(&pickaxe(), stone),
                            Some(true)
                        );
                        assert_eq!(
                            sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp3 }
                                .block_states()
                                .is_correct_tool_for_drops(&pickaxe(), dirt),
                            Some(false)
                        );
                        // The same answers from the level views a part reads in a callback: the level
                        // a block callback gets, and the side a motion tick lends a friction part.
                        let read = |states: mod_api::BlockStates<'_>| {
                            [
                                states.is_suffocating(stone),
                                states.is_suffocating(dirt),
                                states.is_correct_tool_for_drops(&pickaxe(), stone),
                                states.is_correct_tool_for_drops(&pickaxe(), dirt),
                            ]
                        };
                        let views = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                                     lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                            let level = game.with_level(lp, |_, level, _| {
                                read(mod_api::LevelHost::block_states(&*level))
                            });
                            let meta = sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt::side_game_side_meta(&*game, &lp.common, &lp.pl);
                            let side = game_side!(lp;
                                game.common,
                                meta,
                                sunrise_gameplay_common::game::side_ops::tables::SideOps::side_level_features(
                                    &game.server,
                                    game.common.level.enabled_features.as_arc(),
                                ),
                                sunrise_gameplay_common::game::side_ops::tables::SideOps::side_game_tag_items(
                                    &game.server,
                                    &game.common.res,
                                )
                            );
                            let side =
                                read(sunrise_sim::motion::SideLevel::block_states(&side).unwrap());
                            [level, side]
                        };
                        let own = [Some(true), Some(true), Some(true), Some(false)];
                        assert_eq!(views(game, &mut *lp3), [own, own]);
                        game.server.session.install_fixture_root(root.join("world"));
                        let pack = game.server.session.fixture_root_path().join("datapacks/side_tables");
                        let tags = pack.join("data/minecraft/tags/block");
                        std::fs::create_dir_all(tags.join("mineable")).unwrap();
                        std::fs::write(
                            pack.join("pack.mcmeta"),
                            r#"{"pack":{"description":"side tables fixture"}}"#,
                        )
                        .unwrap();
                        let only_dirt = r#"{"replace":true,"values":["minecraft:dirt"]}"#;
                        std::fs::write(tags.join("causes_suffocation.json"), only_dirt).unwrap();
                        std::fs::write(tags.join("mineable/pickaxe.json"), only_dirt).unwrap();
                        std::fs::write(
                            game.server.session.fixture_root_path().join("datapacks.json"),
                            r#"{"enabled":["vanilla","file/side_tables"],"disabled":[]}"#,
                        )
                        .unwrap();
                        // Stage the pack stack's world tables into this game alone: no datapack reload,
                        // which would publish registry snapshots and the process-wide sync cache.
                        let resources = game.options.resources.clone();
                        let stack = sunrise_gameplay::game::functions::pack_stack(
                            &game.server.session.fixture_root_path(),
                            &resources,
                            &sunrise_assets::resource_source::ResourceSource::directory(
                                resources.clone(),
                            ),
                            &Default::default(),
                            false,
                            &[],
                            &[],
                        );
                        let own_items = game.common.server_items.take();
                        game.server.world_tables.0 = game
                            .stage_world_tables(lp3, &stack, false, &resources)
                            .unwrap()
                            .tables;
                        assert!(game.server.world_tables.0.is_some());
                        // The world's tables: dirt is the only member of both tags.
                        let level = game.level(lp3, lp3.common.lv.dim().id()).unwrap();
                        assert_eq!(
                            sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp3 }
                                .block_states()
                                .is_suffocating(stone),
                            Some(false)
                        );
                        assert_eq!(
                            level.state_is_suffocating(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp3
                                },
                                stone,
                                [0, 64, 0]
                            ),
                            Some(false)
                        );
                        assert_eq!(
                            sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp3 }
                                .block_states()
                                .is_suffocating(dirt),
                            Some(true)
                        );
                        assert_eq!(
                            level.state_is_suffocating(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp3
                                },
                                dirt,
                                [0, 64, 0]
                            ),
                            Some(true)
                        );
                        assert_eq!(
                            sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp3 }
                                .block_states()
                                .is_correct_tool_for_drops(&pickaxe(), stone),
                            Some(false)
                        );
                        assert_eq!(
                            sunrise_gameplay::game::server_side::ServerAt { g: game, lp: lp3 }
                                .block_states()
                                .is_correct_tool_for_drops(&pickaxe(), dirt),
                            Some(true)
                        );
                        let world = [Some(false), Some(true), Some(false), Some(true)];
                        // A block callback's level follows the pack; the side a motion tick lends a
                        // friction part keeps the game's own tables (#6626).
                        assert_eq!(views(game, lp3), [world, own]);
                        // The client's host keeps the client's own tables.
                        assert_eq!(
                            sunrise_client_gameplay::game::client_side::ClientAt {
                                g: client,
                                lp: lp2
                            }
                            .block_states()
                            .is_suffocating(stone),
                            Some(true)
                        );
                        assert_eq!(
                            sunrise_client_gameplay::game::client_side::ClientAt {
                                g: client,
                                lp: lp2
                            }
                            .block_states()
                            .is_correct_tool_for_drops(&pickaxe(), stone),
                            Some(true)
                        );
                        game.server.world_tables.0 = None;
                        game.common.server_items = own_items;
                        let _ = std::fs::remove_dir_all(&root);
                    });
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn level_sturdy_uses_gameplay_support() {
        use mod_api::SupportType as Support;
        use mod_api::{BlockFace as Face, LevelRef, WorldEpoch};
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let slab = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone_slab")
                    .unwrap();
                lp.common.lv.world.set(0, 64, 0, slab).unwrap();
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::Down,
                        Support::Full
                    ),
                    Some(true)
                );
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::North,
                        Support::Full
                    ),
                    Some(false)
                );
                let wall = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:cobblestone_wall")
                    .unwrap();
                lp.common.lv.world.set(0, 64, 0, wall).unwrap();
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::Up,
                        Support::Center
                    ),
                    Some(true)
                );
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [16, 64, 0],
                        Face::Down,
                        Support::Full
                    ),
                    None
                );
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 10000, 0],
                        Face::Down,
                        Support::Full
                    ),
                    None
                );
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok())
                    .is_some()
                );
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::Up,
                        Support::Center
                    ),
                    Some(true)
                );
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok())
                    .is_some()
                );
                let shulker = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:shulker_box")
                    .unwrap();
                lp.common.lv.world.set(0, 64, 0, shulker).unwrap();
                use sunrise_level::shulker_box::{Shulker, ShulkerStatus};
                // The early guest packet pass changes opener status before entity
                // hooks run, and before tick_block_entities synchronizes animations.
                // Exercise that producer with both an absent and a closed snapshot.
                for had_snapshot in [false, true] {
                    lp.lv.anims.shulkers.remove(&[0, 64, 0]);
                    lp.common.lv.world.shulkers.remove(&[0, 64, 0]);
                    if had_snapshot {
                        lp.common
                            .lv
                            .world
                            .shulkers
                            .insert([0, 64, 0], Shulker::default());
                    }
                    for support in [Support::Full, Support::Center, Support::Rigid] {
                        assert_eq!(
                            level.block_face_sturdy(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                },
                                [0, 64, 0],
                                Face::Up,
                                support
                            ),
                            Some(true),
                        );
                    }
                    assert!(game.container_openers_changed(lp, (0, 64, 0), true));
                    assert_eq!(
                        lp.lv.anims.shulkers[&[0, 64, 0]].status,
                        ShulkerStatus::Opening
                    );
                    for parked in [false, true] {
                        if parked {
                            assert!(
                                (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                                    && !game.common.options.execution_role.is_client())
                                .then_some(lp.common.lv.dim())
                                .filter(|_| game
                                    .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                                    .is_ok())
                                .is_some()
                            );
                        }
                        for support in [Support::Full, Support::Center, Support::Rigid] {
                            assert_eq!(
                                level.block_face_sturdy(
                                    &sunrise_gameplay::game::server_side::ServerAtRef {
                                        g: game,
                                        lp: &*lp
                                    },
                                    [0, 64, 0],
                                    Face::Up,
                                    support
                                ),
                                Some(false),
                            );
                            assert_eq!(
                                level.block_face_sturdy(
                                    &sunrise_gameplay::game::server_side::ServerAtRef {
                                        g: game,
                                        lp: &*lp
                                    },
                                    [0, 64, 0],
                                    Face::Down,
                                    support
                                ),
                                Some(true),
                            );
                        }
                    }
                    assert!(
                        (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                            && !game.common.options.execution_role.is_client())
                        .then_some(lp.common.lv.dim())
                        .filter(|_| game
                            .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                            .is_ok())
                        .is_some()
                    );
                    assert!(game.container_openers_changed(lp, (0, 64, 0), false));
                    assert_eq!(
                        lp.common.lv.world.shulkers[&[0, 64, 0]].status,
                        ShulkerStatus::Closing
                    );
                    for support in [Support::Full, Support::Center, Support::Rigid] {
                        assert_eq!(
                            level.block_face_sturdy(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                },
                                [0, 64, 0],
                                Face::Up,
                                support
                            ),
                            Some(false),
                        );
                    }
                }
                lp.lv.anims.shulkers.remove(&[0, 64, 0]);
                for status in [
                    ShulkerStatus::Closed,
                    ShulkerStatus::Opening,
                    ShulkerStatus::Opened,
                    ShulkerStatus::Closing,
                ] {
                    lp.common.lv.world.shulkers.insert(
                        [0, 64, 0],
                        Shulker {
                            status,
                            ..Default::default()
                        },
                    );
                    for support in [Support::Full, Support::Center, Support::Rigid] {
                        assert_eq!(
                            level.block_face_sturdy(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                },
                                [0, 64, 0],
                                Face::Up,
                                support
                            ),
                            Some(status == ShulkerStatus::Closed),
                        );
                        assert_eq!(
                            level.block_face_sturdy(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                },
                                [0, 64, 0],
                                Face::Down,
                                support
                            ),
                            Some(true),
                        );
                    }
                }
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok())
                    .is_some()
                );
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::Up,
                        Support::Full
                    ),
                    Some(false),
                );
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok())
                    .is_some()
                );
                lp.common.lv.world.shulkers.remove(&[0, 64, 0]);
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::Up,
                        Support::Full
                    ),
                    Some(true),
                );
                let moving = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:moving_piston")
                    .unwrap();
                lp.common.lv.world.set(0, 64, 0, moving).unwrap();
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::Up,
                        Support::Full
                    ),
                    Some(false),
                );
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.moving_pistons.push((
                    [0, 64, 0],
                    sunrise_world::piston_shape::MovingPistonState {
                        moved_state: stone,
                        direction: sunrise_core::geometry::Direction::East,
                        extending: true,
                        source: false,
                        progress: 1.0,
                        previous_progress: 1.0,
                    },
                ));
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::Up,
                        Support::Full
                    ),
                    Some(true),
                );
                lp.common.lv.world.moving_pistons[0].1.progress = 0.5;
                lp.common.lv.world.moving_pistons[0].1.previous_progress = 0.5;
                assert_eq!(
                    level.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::Up,
                        Support::Full
                    ),
                    Some(false),
                );
                let stale =
                    LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
                assert_eq!(
                    stale.block_face_sturdy(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0, 64, 0],
                        Face::Down,
                        Support::Full
                    ),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_property_write_changes_only_the_addressed_level() {
        use mod_api::BlockUpdateFlags;
        use std::sync::Arc;
        use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
        use sunrise_level::chunk::Chunk;
        use sunrise_world::chunk::BlockState;

        if run_fresh_cases(
            "cut_layout::game::server_side::native_entity_refs::tests::block_property_write_changes_only_the_addressed_level",
            "SUNRISE_BLOCK_PROPERTY_ROUTE_CHILD",
            &["parked"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let registry = game.pack.assets.registry;
                let lamp = |lit: &str| {
                    registry
                        .resolve(&BlockState {
                            name: "minecraft:redstone_lamp".into(),
                            properties: [("lit".into(), lit.into())].into(),
                        })
                        .unwrap()
                };
                let unlit = lamp("false");
                let lit = lamp("true");
                let [x, y, z] = [2, 65, 3];
                let pos = [x, y, z];
                let flags = BlockUpdateFlags::CLIENTS | BlockUpdateFlags::KNOWN_SHAPE;
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common.lv.world.set(x, y, z, unlit).unwrap();
                let level = game.level(lp, "minecraft:overworld").unwrap();
                assert_eq!(
                    level.set_block_property(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        pos,
                        "lit",
                        "false",
                        flags
                    ),
                    Ok(false)
                );

                let nether = sunrise_gameplay_common::game::Dim::Nether;
                (lp.common.lv.dim() != nether && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game.set_root_dim(lp, nether).is_ok())
                    .expect("entered nether");
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common.lv.world.set(x, y, z, unlit).unwrap();

                game.storage_scope(lp, |game, lp, _| {
                    assert_eq!(
                        level.set_block_property(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            pos,
                            "lit",
                            "true",
                            flags
                        ),
                        Ok(true)
                    );
                    ((), false)
                });
                assert_eq!(
                    game.native_level_world(lp, level).unwrap().block(x, y, z),
                    unlit
                );

                assert_eq!(
                    level.set_block_property(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        pos,
                        "lit",
                        "true",
                        flags
                    ),
                    Ok(true)
                );
                assert_eq!(lp.common.lv.dim(), nether);
                assert_eq!(lp.common.lv.world.block(x, y, z), unlit);
                assert_eq!(
                    game.native_level_world(lp, level).unwrap().block(x, y, z),
                    lit
                );
                assert_eq!(
                    level.set_block_property(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        pos,
                        "lit",
                        "true",
                        flags
                    ),
                    Ok(false)
                );
                assert_eq!(lp.common.lv.dim(), nether);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mobs_equipment_drop_chance_reads_its_recorded_chance_per_slot() {
        use mod_api::{EntityRef, EquipmentSlot, LivingRef};
        use sunrise_level::chunk::Chunk;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
                let id = game
                    .spawn_mob(
                        lp,
                        "minecraft:zombie",
                        [2.5, 64.0, 2.5],
                        true,
                        sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                            sunrise_sim::mobs::spawn_rules::Reason::Command,
                        ),
                    )
                    .unwrap();
                let mob = game.living(lp, game.entity(lp, id).unwrap()).unwrap();
                let zombie_key = entity_key(lp, id).unwrap();
                let zombie = lp.common.lv.bodies.mobs.get_mut(zombie_key).unwrap();
                zombie.extra.drop_chances = None;
                assert_eq!(
                    mob.equipment_drop_chance(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        EquipmentSlot::Head
                    ),
                    Some(0.085)
                );
                assert_eq!(
                    mob.equipment_drop_chance(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        EquipmentSlot::Saddle
                    ),
                    Some(2.0)
                );
                // `EQUIPMENT_SLOTS` order: mainhand, offhand, feet, legs, chest, head, body, saddle.
                let zombie_key = entity_key(lp, id).unwrap();
                let zombie = lp.common.lv.bodies.mobs.get_mut(zombie_key).unwrap();
                zombie.extra.drop_chances =
                    Some(Box::new([0.1, 0.2, 0.3, 0.4, 0.5, 2.0, 0.7, 0.0]));
                for (slot, chance) in [
                    (EquipmentSlot::MainHand, 0.1),
                    (EquipmentSlot::OffHand, 0.2),
                    (EquipmentSlot::Feet, 0.3),
                    (EquipmentSlot::Legs, 0.4),
                    (EquipmentSlot::Chest, 0.5),
                    (EquipmentSlot::Head, 2.0),
                    (EquipmentSlot::Body, 0.7),
                    (EquipmentSlot::Saddle, 0.0),
                ] {
                    assert_eq!(
                        mob.equipment_drop_chance(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            slot
                        ),
                        Some(chance),
                        "{slot:?}"
                    );
                }
                let gone = LivingRef::new(EntityRef::new(
                    mob.entity().epoch(),
                    mod_api::EntityId::new(999).unwrap(),
                    mod_api::Incarnation::ENTITY,
                ));
                assert_eq!(
                    gone.equipment_drop_chance(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        EquipmentSlot::Head
                    ),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn level_writer_destroys_blocks_with_optional_drops() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::native_entity_refs::tests::level_writer_destroys_blocks_with_optional_drops",
            || {
                use mod_api::{BlockUpdateFlags, LevelWriteHost};
                use sunrise_gameplay::game::server_side::journal_level_write::JournalLevelWrite;
                use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
                use sunrise_level::chunk::Chunk;

                with_game(|game| {
                    game.with_turn(|game, lp| {
                        game.options.dedicated = Some(Vec::new());
                        lp.lv
                            .streaming
                            .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                        let registry = game.pack.assets.registry;
                        let planks = registry.default_state("minecraft:oak_planks").unwrap();
                        let air = registry.default_state("minecraft:air").unwrap();
                        let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
                        for (x, drop) in [(0, false), (1, true)] {
                            let pos = [x, 64, 0];
                            assert_eq!(
                                game.level_set_block(lp, level, pos, planks, flags),
                                Ok(true)
                            );
                            let result: Result<(), ()> =
                                game.storage_transaction(lp, |game, lp, _| {
                                    let mut journal =
                                        JournalLevelWrite::new(lp, game, level).unwrap();
                                    let writer: &mut dyn LevelWriteHost = &mut journal;
                                    assert!(writer.destroy_block(pos, drop));
                                    assert!(!writer.destroy_block(pos, drop));
                                    Ok(())
                                });
                            assert_eq!(result, Ok(()));
                            assert_eq!(lp.common.lv.world.block(x, 64, 0), air);
                            assert_eq!(
                                lp.common.lv.bodies.items.iter().any(|(_, item)| item
                                    .stack
                                    .item
                                    .as_ref()
                                    == "minecraft:oak_planks"),
                                drop
                            );
                        }
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn level_writer_visits_and_teleports_entities() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::native_entity_refs::tests::level_writer_visits_and_teleports_entities",
            || {
                use core::ops::ControlFlow;
                use mod_api::LevelWriteHost;
                use sunrise_core::geometry::Vec3;
                use sunrise_gameplay::game::server_side::journal_level_write::JournalLevelWrite;
                use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
                use sunrise_level::chunk::Chunk;
                use sunrise_sim::mobs::Mob;

                with_game(|game| {
                    game.with_turn(|game, lp| {
                        game.options.dedicated = Some(Vec::new());
                        lp.lv
                            .streaming
                            .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                        let pig = Mob::new(kind, 0.0);
                        let base = sunrise_sim::store::base::EntityBase::new(
                            mod_api::EntityId::new(42).unwrap(),
                            pig.kind.type_key,
                            [0, 0, 0, 42],
                            Vec3::new(2.5, 64.0, 2.5),
                            sunrise_sim::store::base::DEFAULT_MAX_AIR,
                        );
                        game.admit_new_mob(
                            lp,
                            base,
                            sunrise_sim::store::cold::ColdBase::new(),
                            pig,
                        );
                        let pig = game.entity(lp, 42).unwrap();

                        let position = |lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                            let key = lp
                                .common
                                .lv
                                .store
                                .by_id(mod_api::EntityId::new(42).unwrap())
                                .and_then(|occupant| occupant.entity_key())
                                .unwrap();
                            lp.common
                                .lv
                                .store
                                .base(key)
                                .unwrap()
                                .position()
                                .components()
                        };
                        let mut find_pig = |entity| {
                            if entity == pig {
                                ControlFlow::Break(())
                            } else {
                                ControlFlow::Continue(())
                            }
                        };
                        let (min, max) = ([2.0, 63.0, 2.0], [3.0, 66.0, 3.0]);
                        // The first round aborts and the second commits.
                        for commit in [false, true] {
                            let result = game.storage_transaction(lp, |game, lp, _| {
                                let mut journal = JournalLevelWrite::new(lp, game, level).unwrap();
                                let writer: &mut dyn LevelWriteHost = &mut journal;
                                assert_eq!(
                                    writer.visit_entities_in(min, max, &mut find_pig),
                                    Ok(ControlFlow::Break(()))
                                );
                                assert_eq!(
                                    writer.visit_entities_in(
                                        [-1e300; 3],
                                        [1e300; 3],
                                        &mut find_pig
                                    ),
                                    Ok(ControlFlow::Break(()))
                                );
                                assert!(writer.entity_teleport_to(pig, [10.5, 64.0, 10.5], None));
                                // Nothing has moved before the commit.
                                assert_eq!(
                                    writer.visit_entities_in(min, max, &mut find_pig),
                                    Ok(ControlFlow::Break(()))
                                );
                                if commit { Ok(()) } else { Err(()) }
                            });
                            assert_eq!(result.is_ok(), commit);
                            let expected = if commit {
                                [10.5, 64.0, 10.5]
                            } else {
                                [2.5, 64.0, 2.5]
                            };
                            assert_eq!(position(lp), expected);
                        }
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn destroy_block_passes_breaker_to_loot_and_game_event() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::native_entity_refs::tests::destroy_block_passes_breaker_to_loot_and_game_event",
            || {
                use mod_api::{BlockUpdateFlags, EntityRef, Flow, Hooks, ModEntry, ServerHost};
                use std::sync::{Arc, Mutex};
                use sunrise_core::geometry::Vec3;
                use sunrise_game_data::who::EventSource;
                use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
                use sunrise_level::chunk::Chunk;
                use sunrise_sim::mobs::Mob;

                struct Observer {
                    drop_breakers: Arc<Mutex<Vec<Option<EntityRef>>>>,
                    destroy_causes: Arc<Mutex<Vec<Option<u32>>>>,
                }
                #[mod_api::__subscriptions]
                impl Hooks for Observer {
                    fn block_drops(
                        &self,
                        _: &dyn mod_api::LevelHost,
                        event: &mut mod_api::BlockDropsEvent<'_>,
                    ) -> Flow {
                        self.drop_breakers
                            .lock()
                            .unwrap()
                            .push(event.breaker_entity);
                        Flow::Continue
                    }
                    fn vanilla_game_event(
                        &self,
                        _: &mut dyn ServerHost,
                        event: &mut mod_api::VanillaGameEventEvent<'_>,
                    ) -> Flow {
                        if event.event == "minecraft:block_destroy" {
                            self.destroy_causes.lock().unwrap().push(event.cause);
                        }
                        Flow::Continue
                    }
                }

                let drop_breakers = Arc::new(Mutex::new(Vec::new()));
                let destroy_causes = Arc::new(Mutex::new(Vec::new()));
                mod_platform::testing::with_mods(
                    vec![ModEntry::new(
                        "destroy_breaker_observer",
                        Box::new(Observer {
                            drop_breakers: drop_breakers.clone(),
                            destroy_causes: destroy_causes.clone(),
                        }),
                    )]
                    .into(),
                    || {
                        with_game(|game| {
                            game.with_turn(|game, lp| {
                            game.options.dedicated = Some(Vec::new());
                            game.sculk_prepare(lp);
                            lp.lv
                                .streaming
                                .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                            let reg = game.pack.assets.registry;
                            let [chorus_flower, sensor, air] = [
                                "minecraft:chorus_flower",
                                "minecraft:sculk_sensor",
                                "minecraft:air",
                            ]
                            .map(|name| reg.default_state(name).unwrap());
                            let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
                            let pig_kind =
                                game.res.mob_types().get("minecraft:pig").unwrap().clone();
                            let pig_mob = Mob::new(pig_kind, 0.0);
                            let pig_base = sunrise_sim::store::base::EntityBase::new(
                                mod_api::EntityId::new(42).unwrap(),
                                pig_mob.kind.type_key,
                                [0, 0, 0, 42],
                                Vec3::new(0.5, 64.0, 2.5),
                                sunrise_sim::store::base::DEFAULT_MAX_AIR,
                            );
                            game.admit_new_mob(
                                lp,
                                pig_base,
                                sunrise_sim::store::cold::ColdBase::new(),
                                pig_mob,
                            );
                            let pig = game.entity(lp, 42).unwrap();
                            assert_eq!(
                                game.level_set_block(lp, level, [2, 64, 0], sensor, flags),
                                Ok(true)
                            );
                            game.sculk_sync_index(lp);

                            let sensor_vibration =
                                |_game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                                    let Some(sunrise_level::containers::BlockEntity::Sculk(sculk)) =
                                        lp.common.lv.world.block_entities.get_mut(&(2, 64, 0))
                                    else {
                                        panic!("sculk sensor missing");
                                    };
                                    sculk
                                        .vibration
                                        .selector
                                        .current
                                        .take()
                                        .map(|(info, _)| info)
                                };

                            // Without a breaker, chorus flower loot has no `this` entity and sculk has no source.
                            assert_eq!(
                                game.level_set_block(lp, level, [0, 64, 0], chorus_flower, flags),
                                Ok(true)
                            );
                            let _ = sensor_vibration(game, lp);
                            assert_eq!(
                                game.level_destroy_block(
                                    lp, level,
                                    [0, 64, 0],
                                    true,
                                    None,
                                    None,
                                    false
                                ),
                                Some(Vec::new())
                            );
                            assert!(lp.common.lv.bodies.items.iter().next().is_none());
                            let info = sensor_vibration(game, lp).expect("sculk sensor heard break");
                            assert_eq!(info.source, None);

                            // Stale breaker refuses before breaking the block.
                            assert_eq!(
                                game.level_set_block(lp, level, [0, 64, 0], chorus_flower, flags),
                                Ok(true)
                            );
                            let stale = EntityRef::new(
                                mod_api::WorldEpoch::new(pig.epoch().get() + 1),
                                pig.id(),
                                mod_api::Incarnation::ENTITY,
                            );
                            assert!(
                                game.level_destroy_block(
                                    lp, level,
                                    [0, 64, 0],
                                    true,
                                    None,
                                    Some(stale),
                                    false
                                )
                                .is_none()
                            );
                            assert_eq!(lp.common.lv.world.block(0, 64, 0), chorus_flower);

                            // With a breaker outside a transaction: chorus_flower drops, hooks & sculk see pig.
                            let _ = sensor_vibration(game, lp);
                            assert_eq!(
                                game.level_destroy_block(
                                    lp, level,
                                    [0, 64, 0],
                                    true,
                                    None,
                                    Some(pig),
                                    false
                                ),
                                Some(Vec::new())
                            );
                            assert_eq!(lp.common.lv.world.block(0, 64, 0), air);
                            assert!(
                                lp.common.lv.bodies.items.iter().any(|(_, item)| item
                                    .stack
                                    .item
                                    .as_ref()
                                    == "minecraft:chorus_flower")
                            );
                            let info = sensor_vibration(game, lp).expect("sculk sensor heard break");
                            assert_eq!(info.source, Some(EventSource::Mob(42)));

                            // Same with a breaker inside a committed transaction.
                            lp.common.lv.bodies.items = Default::default();
                            assert_eq!(
                                game.level_set_block(lp, level, [0, 64, 0], chorus_flower, flags),
                                Ok(true)
                            );
                            let _ = sensor_vibration(game, lp);
                            let ok: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                                assert_eq!(
                                    game.level_destroy_block(
                                        lp,
                                        level,
                                        [0, 64, 0],
                                        true,
                                        None,
                                        Some(pig),
                                        false
                                    ),
                                    Some(Vec::new())
                                );
                                assert!(lp.common.lv.bodies.items.iter().next().is_none());
                                Ok(())
                            });
                            assert!(ok.is_ok());
                            assert_eq!(lp.common.lv.world.block(0, 64, 0), air);
                            assert!(
                                lp.common.lv.bodies.items.iter().any(|(_, item)| item
                                    .stack
                                    .item
                                    .as_ref()
                                    == "minecraft:chorus_flower")
                            );
                            let info = sensor_vibration(game, lp).expect("sculk sensor heard break");
                            assert_eq!(info.source, Some(EventSource::Mob(42)));

                            assert_eq!(
                                *drop_breakers.lock().unwrap(),
                                vec![None, Some(pig), Some(pig)]
                            );
                            assert_eq!(
                                *destroy_causes.lock().unwrap(),
                                vec![None, Some(42), Some(42)]
                            );
                        });
                        });
                    },
                );
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn level_clip_fluid_modes_shapes_and_solid_on_tie() {
        use mod_api::{
            BlockFace as Face, ClipBlock as Block, ClipFluid as Fluid, CollisionContext as Context,
        };
        use std::sync::Arc;
        use sunrise_gameplay_common::game::tables::GameItems as _;
        use sunrise_level::chunk::Chunk;
        with_game(|game| {
            game.with_turn(|game, lp| {
                // Fluid clips read the tag tables once the world has built them (`native_tag_items`).
                let root = tempfile::tempdir().unwrap();
                game.server
                    .session
                    .0
                    .set_lock(sunrise_sim::save::SessionLock::acquire(root.path()).unwrap());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, -1), Arc::new(Chunk::empty(0, -1)));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let stone = game.block_state_id("minecraft:stone").unwrap();
                let water_src = game.block_state_id("minecraft:water[level=0]").unwrap();
                let water_flow3 = game.block_state_id("minecraft:water[level=5]").unwrap();
                let water_flow4 = game.block_state_id("minecraft:water[level=4]").unwrap();
                let lava_src = game.block_state_id("minecraft:lava[level=0]").unwrap();
                let lava_flow6 = game.block_state_id("minecraft:lava[level=2]").unwrap();
                let slab_bot = game
                    .block_state_id("minecraft:oak_slab[type=bottom,waterlogged=true]")
                    .unwrap();
                let slab_top = game
                    .block_state_id("minecraft:oak_slab[type=top,waterlogged=true]")
                    .unwrap();
                let h8 = f64::from(8.0_f32 / 9.0);
                let h6 = f64::from(6.0_f32 / 9.0);
                let h3 = f64::from(3.0_f32 / 9.0);

                // Matrix over water/lava (source vs flowing) and waterlogged slab with stone below.
                let cells = [
                    (0, water_src, h8, [false, true, true, true]),
                    (1, water_flow3, h3, [false, false, true, true]),
                    (2, lava_src, h8, [false, true, true, false]),
                    (3, lava_flow6, h6, [false, false, true, false]),
                    (4, slab_bot, h8, [false, true, true, true]),
                ];
                for &(x, state, _, _) in &cells {
                    lp.common.lv.world.set(x, 63, 0, stone).unwrap();
                    lp.common.lv.world.set(x, 64, 0, state).unwrap();
                }
                // Flowing water under same fluid lifts its shape height to 1.0.
                lp.common.lv.world.set(5, 64, 0, water_flow4).unwrap();
                lp.common.lv.world.set(5, 65, 0, water_src).unwrap();
                // Solid-on-tie comparison: plain water vs waterlogged top slab.
                lp.common.lv.world.set(6, 64, 0, water_src).unwrap();
                lp.common.lv.world.set(7, 64, 0, slab_top).unwrap();

                let modes = [Fluid::None, Fluid::SourceOnly, Fluid::Any, Fluid::Water];
                for &(x, state, height, stops) in &cells {
                    let cx = f64::from(x) + 0.5;
                    for (mode, expect_fluid) in modes.into_iter().zip(stops) {
                        let hit = hit_of(level.clip(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            [cx, 65.5, 0.5],
                            [cx, 62.5, 0.5],
                            Block::Outline,
                            mode,
                            Context::Empty,
                        ));
                        assert!(!hit.miss, "x={x} mode={mode:?}");
                        if expect_fluid {
                            assert_eq!(hit.block, [x, 64, 0]);
                            assert_eq!(hit.face, Face::Up);
                            assert_eq!(hit.location[1], 64.0 + height);
                        } else if state == slab_bot {
                            assert_eq!(hit.block, [x, 64, 0]);
                            assert_eq!(hit.location[1], 64.5);
                        } else {
                            assert_eq!(hit.block, [x, 63, 0]);
                            assert_eq!(hit.location[1], 64.0);
                        }
                    }
                }

                let deep = hit_of(level.clip(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    [5.5, 64.95, -0.5],
                    [5.5, 64.95, 0.5],
                    Block::Outline,
                    Fluid::Any,
                    Context::Empty,
                ));
                assert!(!deep.miss);
                assert_eq!((deep.block, deep.face), ([5, 64, 0], Face::North));

                let plain = hit_of(level.clip(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    [6.5, 64.0 + h8 + 0.5, -0.5],
                    [6.5, 64.0 + h8 - 0.5, 0.5],
                    Block::Outline,
                    Fluid::Any,
                    Context::Empty,
                ));
                assert_eq!((plain.block, plain.face), ([6, 64, 0], Face::Up));
                let tied = hit_of(level.clip(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    [7.5, 64.0 + h8 + 0.5, -0.5],
                    [7.5, 64.0 + h8 - 0.5, 0.5],
                    Block::Outline,
                    Fluid::Any,
                    Context::Empty,
                ));
                assert_eq!((tied.block, tied.face), ([7, 64, 0], Face::North));

                // Tagging a non-water-named fluid into minecraft:water makes ClipFluid::Water hit it.
                let mut tagged = game.items().clone();
                tagged
                    .fluid_tags
                    .entry("minecraft:water".into())
                    .or_default()
                    .insert("minecraft:lava".into());
                game.common.server_items = Some(Arc::new(tagged));
                let tagged_hit = hit_of(level.clip(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    [2.5, 65.5, 0.5],
                    [2.5, 62.5, 0.5],
                    Block::Outline,
                    Fluid::Water,
                    Context::Empty,
                ));
                assert_eq!((tagged_hit.block, tagged_hit.face), ([2, 64, 0], Face::Up));
                assert_eq!(tagged_hit.location[1], 64.0 + h8);
                game.common.server_items = None;
                assert_eq!(lp.common.lv.world.chunks.len(), 2, "clip loads no chunks");
                game.server.session.0.clear_lock();
            });
        });
    }

    /// The hit of a ray that found one; any other outcome fails the test.
    #[cfg(test)]
    fn hit_of(outcome: Result<mod_api::ClipOutcome, mod_api::ClipError>) -> mod_api::ClipHit {
        match outcome {
            Ok(mod_api::ClipOutcome::Hit(hit)) => hit,
            other => panic!("expected a hit, got {other:?}"),
        }
    }

    /// `CollisionContext.empty()` against `CollisionContext.of(entity)`: scaffolding is solid to
    /// a ray with no entity and to one an entity above it asks for, and open to one an entity
    /// below it asks for (`ScaffoldingBlock.getCollisionShape` with `isAbove`).
    #[test]
    #[ignore = "daily"]
    fn level_clip_answers_shapes_for_the_entity_in_its_context() {
        use mod_api::{
            ClipBlock as Block, ClipFluid as Fluid, ClipOutcome, CollisionContext as Context,
        };
        use std::sync::Arc;
        use sunrise_core::geometry::Vec3;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::mobs::Mob;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let scaffolding = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:scaffolding")
                    .unwrap();
                lp.common.lv.world.set(1, 64, 0, scaffolding).unwrap();
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                for (id, at, kind) in [
                    (12, Vec3::new(1.5, 60.0, 0.5), zombie.clone()),
                    (13, Vec3::new(1.5, 70.0, 0.5), zombie),
                ] {
                    let mob = Mob::new(kind, 0.0);
                    let base = sunrise_sim::store::base::EntityBase::new(
                        mod_api::EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        at,
                        sunrise_sim::store::base::DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
                }
                let (below, above) = (game.entity(lp, 12).unwrap(), game.entity(lp, 13).unwrap());
                let (from, to) = ([1.5, 66.0, 0.5], [1.5, 64.5, 0.5]);
                let clip = |game: &sunrise_gameplay::game::ServerGame<'_>,
                            lp: &sunrise_gameplay::game::server_side::ServerTurn,
                            context| {
                    level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp },
                        from,
                        to,
                        Block::Collider,
                        Fluid::None,
                        context,
                    )
                };
                let empty = hit_of(clip(game, lp, Context::Empty));
                assert_eq!(empty.block, [1, 64, 0]);
                assert_eq!(empty.location, [1.5, 65.0, 0.5]);
                let from_above = hit_of(clip(game, lp, Context::Entity(above)));
                assert_eq!(from_above.location, empty.location);
                assert_eq!(
                    clip(game, lp, Context::Entity(below)),
                    Ok(ClipOutcome::Miss)
                );
                let gone = mod_api::EntityRef::new(
                    mod_api::WorldEpoch::new(level.epoch().get() + 1),
                    above.id(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    clip(game, lp, Context::Entity(gone)),
                    Err(mod_api::ClipError::StaleLevel)
                );
            });
        });
    }

    /// `ClipContext.Block.VISUAL` (`BlockState.getVisualShape`): a ray passes glass, iron
    /// bars and powder snow, which a collider ray stops on (powder snow has no empty-context
    /// collision either), and stops on soul sand, mud, a snow layer and a fence at their
    /// visual top, not their collision top.
    #[test]
    #[ignore = "daily"]
    fn level_clip_visual_passes_see_through_blocks_and_stops_on_visual_shapes() {
        use mod_api::{
            BlockFace as Face, ClipBlock as Block, ClipFluid as Fluid, ClipOutcome,
            CollisionContext as Context,
        };
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;
        with_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let place = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                             lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                             block: &str| {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    let state = game.pack.assets.registry.default_state(block).unwrap();
                    lp.common.lv.world.set(1, 64, 0, state).unwrap();
                };
                let (from, to) = ([0.5, 64.5, 0.5], [2.5, 64.5, 0.5]);
                for (block, collider) in [
                    ("minecraft:glass", Some([1.0, 64.5, 0.5])),
                    ("minecraft:iron_bars", Some([1.4375, 64.5, 0.5])),
                    ("minecraft:powder_snow", None),
                ] {
                    place(game, lp, block);
                    assert_eq!(
                        level.clip(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            from,
                            to,
                            Block::Visual,
                            Fluid::None,
                            Context::Empty
                        ),
                        Ok(ClipOutcome::Miss),
                        "{block}"
                    );
                    let hit = level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        from,
                        to,
                        Block::Collider,
                        Fluid::None,
                        Context::Empty,
                    );
                    let location = match hit {
                        Ok(ClipOutcome::Hit(hit)) => Some(hit.location),
                        Ok(ClipOutcome::Miss) => None,
                        other => panic!("{block}: {other:?}"),
                    };
                    assert_eq!(location, collider, "{block}");
                }
                let (from, to) = ([1.5, 66.0, 0.5], [1.5, 63.5, 0.5]);
                for (block, visual, collider) in [
                    ("minecraft:soul_sand", 65.0, Some(64.875)),
                    ("minecraft:mud", 65.0, Some(64.875)),
                    ("minecraft:snow", 64.125, None),
                    ("minecraft:oak_fence", 65.0, Some(65.5)),
                ] {
                    place(game, lp, block);
                    let hit = hit_of(level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        from,
                        to,
                        Block::Visual,
                        Fluid::None,
                        Context::Empty,
                    ));
                    assert!(!hit.miss, "{block}");
                    assert_eq!(hit.block, [1, 64, 0], "{block}");
                    assert_eq!(hit.face, Face::Up, "{block}");
                    assert_eq!(hit.location, [1.5, visual, 0.5], "{block}");
                    assert!(!hit.inside && !hit.world_border, "{block}");
                    let hit = level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        from,
                        to,
                        Block::Collider,
                        Fluid::None,
                        Context::Empty,
                    );
                    let top = match hit {
                        Ok(ClipOutcome::Hit(hit)) => Some(hit.location[1]),
                        Ok(ClipOutcome::Miss) => None,
                        other => panic!("{block}: {other:?}"),
                    };
                    assert_eq!(top, collider, "{block}");
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn level_clip_reads_parked_world_and_stops_at_unloaded_columns() {
        use mod_api::{
            BlockFace as Face, ClipBlock as Block, ClipError, ClipFluid as Fluid, ClipOutcome,
            CollisionContext as Context,
        };
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(1, 64, 0, stone).unwrap();
                let from = [0.5, 64.5, 0.5];
                let to = [2.5, 64.5, 0.5];
                for mode in [Block::Collider, Block::Outline] {
                    let hit = hit_of(level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        from,
                        to,
                        mode,
                        Fluid::None,
                        Context::Empty,
                    ));
                    assert!(!hit.miss);
                    assert_eq!(hit.block, [1, 64, 0]);
                    assert_eq!(hit.face, Face::West);
                    assert_eq!(hit.location, [1.0, 64.5, 0.5]);
                    assert!(!hit.inside && !hit.world_border);
                }
                let chunks_before_gap = lp.common.lv.world.chunks.len();
                // Crossing into a missing column stops at its first cell: neither a miss nor air,
                // and nothing is loaded.
                assert_eq!(
                    level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [15.5, 64.5, 0.5],
                        [17.5, 64.5, 0.5],
                        Block::Collider,
                        Fluid::None,
                        Context::Empty,
                    ),
                    Ok(ClipOutcome::Unloaded { at: [16, 64, 0] })
                );
                // A ray that starts inside a missing column stops at its first cell too.
                assert_eq!(
                    level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [17.5, 64.5, 0.5],
                        [15.5, 64.5, 0.5],
                        Block::Outline,
                        Fluid::None,
                        Context::Empty,
                    ),
                    Ok(ClipOutcome::Unloaded { at: [17, 64, 0] })
                );
                assert_eq!(
                    level.line_of_sight(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [15.5, 64.5, 0.5],
                        [17.5, 64.5, 0.5]
                    ),
                    None,
                    "an unloaded column answers neither way"
                );
                // Cells out of build height are air whatever the column below holds, so a ray there
                // is a miss, even across a missing column.
                for (from, to, mode) in [
                    ([0.5, 325.5, 0.5], [2.5, 325.5, 0.5], Block::Collider),
                    ([15.5, 325.5, 0.5], [17.5, 325.5, 0.5], Block::Collider),
                    ([0.5, -70.5, 0.5], [0.5, -66.5, 0.5], Block::Outline),
                    ([15.5, -70.5, 0.5], [17.5, -70.5, 0.5], Block::Outline),
                ] {
                    assert_eq!(
                        level.clip(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            from,
                            to,
                            mode,
                            Fluid::None,
                            Context::Empty
                        ),
                        Ok(ClipOutcome::Miss),
                        "{from:?} to {to:?}"
                    );
                }
                assert!(!lp.common.lv.world.chunks.contains_key(&(1, 0)));
                assert_eq!(lp.common.lv.world.chunks.len(), chunks_before_gap);
                // A straight ray through 300 loaded columns has no length cap: it hits a block more
                // than 4096 cells away, and misses the row above it.
                for cx in 1..=300 {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((cx, 0), Arc::new(Chunk::empty(cx, 0)));
                }
                lp.common.lv.world.set(4805, 64, 0, stone).unwrap();
                let chunks_with_far = lp.common.lv.world.chunks.len();
                for mode in [Block::Collider, Block::Outline] {
                    let far_hit = hit_of(level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [15.5, 64.5, 0.5],
                        [4810.5, 64.5, 0.5],
                        mode,
                        Fluid::None,
                        Context::Empty,
                    ));
                    assert!(!far_hit.miss);
                    assert_eq!(far_hit.block, [4805, 64, 0]);
                    assert_eq!(far_hit.face, Face::West);
                    assert_eq!(far_hit.location, [4805.0, 64.5, 0.5]);
                    assert!(!far_hit.inside && !far_hit.world_border);
                }
                // Independent opposite hit face and a miss beyond 4096.
                let east_hit = hit_of(level.clip(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    [4810.5, 64.5, 0.5],
                    [4800.5, 64.5, 0.5],
                    Block::Collider,
                    Fluid::None,
                    Context::Empty,
                ));
                assert_eq!(east_hit.block, [4805, 64, 0]);
                assert_eq!(east_hit.face, Face::East);
                assert_eq!(east_hit.location, [4806.0, 64.5, 0.5]);
                assert_eq!(
                    level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [15.5, 65.5, 0.5],
                        [4810.5, 65.5, 0.5],
                        Block::Collider,
                        Fluid::None,
                        Context::Empty,
                    ),
                    Ok(ClipOutcome::Miss)
                );
                // `line_of_sight` delegates to the same segment clip with no 128-block entity cap.
                assert_eq!(
                    level.line_of_sight(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [15.5, 64.5, 0.5],
                        [4810.5, 64.5, 0.5]
                    ),
                    Some(false)
                );
                assert_eq!(
                    level.line_of_sight(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [15.5, 65.5, 0.5],
                        [4810.5, 65.5, 0.5]
                    ),
                    Some(true)
                );
                assert_eq!(lp.common.lv.world.chunks.len(), chunks_with_far);
                assert_eq!(
                    level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [0.5, 67.5, 0.5],
                        [2.5, 67.5, 0.5],
                        Block::Collider,
                        Fluid::None,
                        Context::Empty,
                    ),
                    Ok(ClipOutcome::Miss)
                );
                let inside = hit_of(level.clip(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    [1.5, 64.5, 0.5],
                    [2.5, 64.5, 0.5],
                    Block::Collider,
                    Fluid::None,
                    Context::Empty,
                ));
                assert!(inside.inside && !inside.miss);
                for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                    for (from, to) in [
                        ([bad, 64.0, 0.0], to),
                        (from, [0.0, bad, 0.0]),
                        ([0.0, 64.0, bad], [bad, bad, bad]),
                    ] {
                        assert_eq!(
                            level.clip(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                },
                                from,
                                to,
                                Block::Collider,
                                Fluid::None,
                                Context::Empty
                            ),
                            Err(ClipError::NonFiniteRay)
                        );
                    }
                }
                let stale = mod_api::LevelRef::new(
                    mod_api::WorldEpoch::new(level.epoch().get() + 1),
                    level.dimension(),
                );
                assert_eq!(
                    stale.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        from,
                        to,
                        Block::Collider,
                        Fluid::None,
                        Context::Empty
                    ),
                    Err(ClipError::StaleLevel)
                );
                use sunrise_world::world_ray::RayWorld;
                let mut ordinary = sunrise_gameplay_common::game::collider_rays::ColliderRays {
                    scene: sunrise_level::collisions::SceneCollisions {
                        world: &lp.common.lv.world,
                        binding: game.collision,
                        subject: None,
                    },
                    context: sunrise_world::collision_context::CollisionContext::empty(false),
                    clip_data: None,
                    report_unloaded: false,
                };
                assert!(
                    ordinary
                        .interaction_shape(
                            sunrise_world::registry::BlockStateId(u32::MAX),
                            sunrise_core::position::BlockPos::new(0, 0, 0)
                        )
                        .unwrap()
                        .is_empty()
                );
                // Dynamic collision shapes (bamboo) work on the collider branch; outline reports
                // an actual unsupported error instead of fabricating a miss.
                let bamboo = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:bamboo")
                    .unwrap();
                lp.common.lv.world.set(1, 64, 2, bamboo).unwrap();
                let bx = 1.3833333402872086;
                let bz = 2.3166666701436043;
                let bamboo_hit = hit_of(level.clip(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    [bx, 66.0, bz],
                    [bx, 62.0, bz],
                    Block::Collider,
                    Fluid::None,
                    Context::Empty,
                ));
                assert!(!bamboo_hit.miss);
                assert_eq!(bamboo_hit.block, [1, 64, 2]);
                assert_eq!(bamboo_hit.face, Face::Up);
                assert_eq!(bamboo_hit.location, [bx, 65.0, bz]);
                assert_eq!(
                    level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [bx, 66.0, bz],
                        [bx, 62.0, bz],
                        Block::Outline,
                        Fluid::None,
                        Context::Empty,
                    ),
                    Err(ClipError::StaleLevel)
                );
                let plant = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:dandelion")
                    .unwrap();
                lp.common.lv.world.set(4, 64, 4, plant).unwrap();
                let facts = game.res.facts().get(plant);
                assert!(facts.outline_offset);
                let offset = sunrise_gameplay_common::game::native_state_shapes::outline_offset(
                    game.res.facts(),
                    plant,
                    4,
                    4,
                    facts.outline_offset,
                );
                assert_ne!(offset[0], 0.0);
                let b = facts.outline[0];
                let y = 64.0 + offset[1] + (b[1] + b[4]) / 2.0;
                let z = 4.0 + offset[2] + (b[2] + b[5]) / 2.0;
                let plant_hit = hit_of(level.clip(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    [3.0, y, z],
                    [5.0, y, z],
                    Block::Outline,
                    Fluid::None,
                    Context::Empty,
                ));
                assert_eq!(plant_hit.block, [4, 64, 4]);
                assert!((plant_hit.location[0] - (4.0 + offset[0] + b[0])).abs() < 1e-9);
                let cauldron = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:cauldron")
                    .unwrap();
                lp.common.lv.world.set(0, 64, 2, cauldron).unwrap();
                let bowl = hit_of(level.clip(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    [0.5, 65.27, 0.5],
                    [0.5, 64.85, 3.5],
                    Block::Outline,
                    Fluid::None,
                    Context::Empty,
                ));
                assert!(!bowl.miss);
                assert_eq!(bowl.block, [0, 64, 2]);
                assert_eq!(bowl.face, Face::Up);
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok())
                    .is_some()
                );
                assert_eq!(
                    hit_of(level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        from,
                        to,
                        Block::Collider,
                        Fluid::None,
                        Context::Empty
                    ))
                    .block,
                    [1, 64, 0]
                );
                assert_eq!(
                    hit_of(level.clip(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [15.5, 64.5, 0.5],
                        [4810.5, 64.5, 0.5],
                        Block::Collider,
                        Fluid::None,
                        Context::Empty,
                    ))
                    .block,
                    [4805, 64, 0]
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn living_attributes_answer_for_mobs_stands_and_the_dragon() {
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::{entities::ArmorStand, mobs::Mob};
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_client::chunk::Chunk::empty(0, 0)),
                );
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mob = Mob::new(zombie, 0.0);
                let base = sunrise_sim::store::base::EntityBase::new(
                    mod_api::EntityId::new(12).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 12],
                    Vec3::ZERO,
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
                let base = sunrise_sim::store::base::EntityBase::new(
                    mod_api::EntityId::new(13).unwrap(),
                    mod_api::__private::entity_types::ARMOR_STAND,
                    [0, 0, 0, 13],
                    Vec3::ZERO,
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                game.admit_new_armor_stand(
                    lp,
                    base,
                    sunrise_sim::store::cold::ColdBase::new(),
                    ArmorStand::new(Vec3::ZERO, 0.0),
                );
                let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 14;
                game.admit_dragon(lp, dragon, None).unwrap();
                for (id, max) in [(12, 20.0), (13, 20.0), (14, 200.0)] {
                    let living = game.living(lp, game.entity(lp, id).unwrap()).unwrap();
                    assert_eq!(
                        living.attribute_base(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            "minecraft:max_health"
                        ),
                        Some(max)
                    );
                    assert_eq!(
                        living.attribute_value(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            "minecraft:max_health"
                        ),
                        Some(max)
                    );
                    assert_eq!(
                        living.attribute_value(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            "missing:attribute"
                        ),
                        None
                    );
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn level_shapes_use_empty_context() {
        use crate::game::load_resources;
        use crate::settings::Settings;
        use mod_api::{Authority, BlockShapeKind};
        use std::{sync::Arc, time::Instant};
        use sunrise_gameplay_common::game::{Dim, Options, Progress};
        use sunrise_level::chunk::Chunk;

        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        let saves = tempfile::tempdir().unwrap();
        options.game_dir = Some(saves.path().to_path_buf());
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            game.server.session.install_fixture_root(saves.path());
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            {
                let host: &dyn mod_api::ServerHost =
                    &sunrise_gameplay::game::server_side::ServerAt {
                        g: &mut *game,
                        lp: &mut *lp,
                    };
                assert_eq!(
                    host.levels()
                        .visit_levels(&mut |_| panic!("level before world open")),
                    Ok(ControlFlow::Continue(()))
                );
            }
            game.native_lifecycle
                .begin_open(Some(Authority::IntegratedServer));
            game.native_level_opened(lp, Dim::Overworld);

            let level = game.level(lp, "minecraft:overworld").unwrap();
            assert!(
                (lp.common.lv.dim() != Dim::Nether
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, Dim::Nether).is_ok())
                .is_some()
            );
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common.lv.world.set(0, 64, 0, stone).unwrap();
            let nether = game.level(lp, "minecraft:the_nether").unwrap();
            let host: &dyn mod_api::ServerHost = &sunrise_gameplay::game::server_side::ServerAt {
                g: &mut *game,
                lp: &mut *lp,
            };
            let levels = host.levels();
            let mut visited = Vec::new();
            assert_eq!(
                levels.visit_levels(&mut |level| {
                    visited.push(level);
                    ControlFlow::Continue(())
                }),
                Ok(ControlFlow::Continue(()))
            );
            // The parked Overworld precedes the active Nether.
            assert_eq!(visited, [level, nether]);
            visited.clear();
            assert_eq!(
                levels.visit_levels(&mut |level| {
                    visited.push(level);
                    ControlFlow::Break(())
                }),
                Ok(ControlFlow::Break(()))
            );
            assert_eq!(visited, [level]);
            assert!(
                (lp.common.lv.dim() != Dim::Overworld
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, Dim::Overworld).is_ok())
                .is_some()
            );
            let cube = vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
            assert_eq!(
                game.collect_level_block_shape(
                    lp,
                    nether,
                    stone,
                    [0, 64, 0],
                    BlockShapeKind::Outline
                ),
                Some(cube.clone())
            );
            assert_eq!(
                game.collect_level_block_shape(
                    lp,
                    nether,
                    stone,
                    [0, 64, 0],
                    BlockShapeKind::Collision
                ),
                Some(cube)
            );
            let shape = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                         lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                         name: &str,
                         kind| {
                let state = game.pack.assets.registry.default_state(name).unwrap();
                lp.common.lv.world.set(0, 64, 0, state).unwrap();
                game.collect_level_block_shape(lp, level, state, [0, 64, 0], kind)
                    .unwrap()
            };
            lp.common.pl.inventory[lp.common.pl.selected] = Some(sunrise_items::items::ItemStack {
                item: "minecraft:light".into(),
                count: 1,
                damage: 0,
                extra: None,
            });
            assert!(shape(game, lp, "minecraft:light", BlockShapeKind::Outline).is_empty());
            assert_eq!(
                game.outline_boxes(lp, [0, 64, 0]),
                vec![[0.0, 64.0, 0.0, 1.0, 65.0, 1.0]]
            );
            lp.common.pl.inventory[lp.common.pl.selected]
                .as_mut()
                .unwrap()
                .item = "minecraft:scaffolding".into();
            let scaffolding = shape(game, lp, "minecraft:scaffolding", BlockShapeKind::Outline);
            assert!(!scaffolding.is_empty());
            assert_ne!(scaffolding, vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);
            assert_eq!(
                game.outline_boxes(lp, [0, 64, 0]),
                vec![[0.0, 64.0, 0.0, 1.0, 65.0, 1.0]]
            );
            assert_eq!(
                shape(game, lp, "minecraft:stone_slab", BlockShapeKind::Outline),
                vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]
            );
            assert_eq!(
                shape(game, lp, "minecraft:stone_slab", BlockShapeKind::Collision),
                vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]
            );
            let contains = |boxes: &[[f64; 6]], p: [f64; 3]| {
                boxes
                    .iter()
                    .any(|b| (0..3).all(|i| b[i] < p[i] && p[i] < b[i + 3]))
            };
            let stair = shape(game, lp, "minecraft:oak_stairs", BlockShapeKind::Outline);
            assert!(contains(&stair, [0.25, 0.25, 0.25]));
            let upper = [
                [0.25, 0.75, 0.25],
                [0.75, 0.75, 0.25],
                [0.25, 0.75, 0.75],
                [0.75, 0.75, 0.75],
            ];
            assert_eq!(
                upper.into_iter().filter(|p| contains(&stair, *p)).count(),
                2
            );
            let fence = shape(game, lp, "minecraft:oak_fence", BlockShapeKind::Outline);
            assert!(contains(&fence, [0.5, 0.5, 0.5]));
            assert!(!contains(&fence, [0.1, 0.5, 0.1]));
            let lectern = shape(game, lp, "minecraft:lectern", BlockShapeKind::Collision);
            assert!(contains(&lectern, [0.5, 0.5, 0.5]));
            assert!(!contains(&lectern, [0.1, 0.5, 0.1]));
        });
    }

    #[test]
    fn uuid_words_are_most_significant_first() {
        let words = [0x0102_0304, -1, 0, 0x7fff_ffff];
        assert_eq!(
            sunrise_gameplay::game::native_entity_refs::uuid_from_words(words),
            0x0102_0304_ffff_ffff_0000_0000_7fff_ffff
        );
    }

    /// `LevelRef::drop_resources` (#5526) drops what `destroy_block` drops, without breaking
    /// the block: a stone gives its cobblestone and stays, a chest gives itself and keeps its
    /// contents, nothing drops under `doTileDrops` false, and air drops nothing. In a transaction the spawns wait for commit.
    #[test]
    #[ignore = "daily"]
    fn drop_resources_drops_without_breaking() {
        use crate::game::load_resources;
        use crate::settings::Settings;
        use mod_api::{Authority, BlockUpdateFlags, HostTransaction};
        use std::{sync::Arc, time::Instant};
        use sunrise_gameplay_common::game::{Options, Progress};
        use sunrise_items::items::ItemStack;
        use sunrise_level::{chunk::Chunk, containers::BlockEntity};

        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        options.dedicated = Some(Vec::new());
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.native_lifecycle
                .begin_open(Some(Authority::IntegratedServer));

            let level = game.level(lp, "minecraft:overworld").unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let chest = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            let air = game
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();
            let flags = BlockUpdateFlags::NEIGHBORS;
            let count = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                         lp: &sunrise_gameplay::game::server_side::ServerTurn,
                         item: &str| {
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(_, item)| item)
                    .filter(|dropped| dropped.stack.item.as_ref() == item)
                    .map(|dropped| dropped.stack.count)
                    .sum::<u32>()
            };
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], stone, flags),
                Ok(true)
            );
            let collected = game
                .level_drop_resources(lp, level, [0, 64, 0], None, None, true)
                .unwrap();
            assert!(
                collected
                    .iter()
                    .any(|stack| stack.item.as_ref() == "minecraft:cobblestone")
            );
            assert!(
                lp.common.lv.bodies.items.iter().next().is_none(),
                "collected, not spawned"
            );
            assert_eq!(lp.common.lv.world.block(0, 64, 0), stone, "the block stays");
            assert_eq!(
                game.level_drop_resources(lp, level, [0, 64, 0], None, None, false),
                Some(Vec::new())
            );
            assert_eq!(count(game, lp, "minecraft:cobblestone"), 1);
            assert_eq!(lp.common.lv.world.block(0, 64, 0), stone);
            lp.common.lv.bodies.items = Default::default();

            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], chest, flags),
                Ok(true)
            );
            let Some(BlockEntity::Chest(items)) =
                lp.common.lv.world.block_entities.get_mut(&(0, 64, 0))
            else {
                panic!("chest block entity missing")
            };
            items[0] = Some(ItemStack {
                item: "minecraft:diamond".into(),
                count: 3,
                damage: 0,
                extra: None,
            });
            assert!(
                game.level_drop_resources(lp, level, [0, 64, 0], None, None, false)
                    .is_some()
            );
            // The chest's own loot only: its contents spill when the block is removed
            // (`Containers.dropContents`), which this doesn't do.
            assert_eq!(count(game, lp, "minecraft:chest"), 1);
            assert_eq!(count(game, lp, "minecraft:diamond"), 0);
            assert_eq!(lp.common.lv.world.block(0, 64, 0), chest);
            let Some(BlockEntity::Chest(items)) =
                lp.common.lv.world.block_entities.get(&(0, 64, 0))
            else {
                panic!("chest block entity missing")
            };
            assert_eq!(items[0].as_ref().map(|stack| stack.count), Some(3));
            lp.common.lv.bodies.items = Default::default();

            // Inside a transaction: rolled now, spawned at commit.
            let host: &mut dyn mod_api::ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            host.transaction(|host, _| {
                assert!(
                    level
                        .drop_resources(host, [0, 64, 0], None, None, false)
                        .unwrap()
                        .is_some()
                );
                Ok::<_, ()>(())
            })
            .unwrap();
            assert_eq!(count(game, lp, "minecraft:chest"), 1);
            assert_eq!(lp.common.lv.world.block(0, 64, 0), chest);
            lp.common.lv.bodies.items = Default::default();

            assert!(game.ui.rules.set(
                "block_drops",
                sunrise_game_data::gamerules::Value::Bool(false)
            ));
            assert_eq!(
                game.level_drop_resources(lp, level, [0, 64, 0], None, None, true),
                Some(Vec::new())
            );
            assert!(lp.common.lv.bodies.items.iter().next().is_none());

            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], air, flags),
                Ok(true)
            );
            assert_eq!(
                game.level_drop_resources(lp, level, [0, 64, 0], None, None, true),
                None
            );
        });
    }
    #[test]
    #[ignore = "daily"]
    fn level_block_writes_validate_and_change_world() {
        use crate::game::load_resources;
        use crate::settings::Settings;
        use mod_api::{Authority, BlockUpdateFlags, HostTransaction};
        use std::{sync::Arc, time::Instant};
        use sunrise_gameplay_common::game::{Options, Progress};
        use sunrise_items::items::ItemStack;
        use sunrise_level::chunk::Chunk;

        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        options.dedicated = Some(Vec::new());
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.native_lifecycle
                .begin_open(Some(Authority::IntegratedServer));

            let level = game.level(lp, "minecraft:overworld").unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let chest = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            let air = game
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();
            // Exercise the generated typed boundary, not only the native engine-input helpers.
            use sunrise_gameplay_common::game::api_values::TryIntoApi;
            let api_stone: mod_api::BlockState = stone.try_into_api().unwrap();
            let invalid: mod_api::BlockState =
                mod_api::__private::block_state_from_ordinal(api_stone.block(), u16::MAX);
            assert_eq!(
                level.set_block(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [0, 64, 0],
                    invalid,
                    BlockUpdateFlags::NONE
                ),
                Err(mod_api::LevelWriteError::InvalidState(
                    mod_api::BlockStateError::UnknownState
                ))
            );
            assert_eq!(lp.common.lv.world.block(0, 64, 0), air);
            lp.common.lv.world.block_log = Some(Vec::new());
            assert_eq!(
                level.update_neighbors(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [0, 64, 0],
                    invalid,
                    mod_api::NeighbourUpdate::Neighbours
                ),
                Err(mod_api::LevelWriteError::InvalidState(
                    mod_api::BlockStateError::UnknownState
                ))
            );
            assert_eq!(
                level.neighbor_changed(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [0, 64, 0],
                    invalid
                ),
                Err(mod_api::LevelWriteError::InvalidState(
                    mod_api::BlockStateError::UnknownState
                ))
            );
            assert_eq!(lp.common.lv.world.block(0, 64, 0), air);
            assert!(lp.common.lv.world.block_log.as_ref().unwrap().is_empty());
            // Flag-aware writes log only client updates; ordinary World::set still logs by default.
            assert_eq!(
                game.level_set_block(lp, level, [2, 64, 0], stone, BlockUpdateFlags::NONE),
                Ok(true)
            );
            assert!(lp.common.lv.world.block_log.as_ref().unwrap().is_empty());
            assert_eq!(
                game.level_set_block(lp, level, [3, 64, 0], stone, BlockUpdateFlags::CLIENTS),
                Ok(true)
            );
            assert_eq!(
                lp.common.lv.world.block_log.as_ref().unwrap(),
                &vec![(3, 64, 0)]
            );
            assert_eq!(
                game.level_set_block(
                    lp,
                    level,
                    [4, 64, 0],
                    stone,
                    BlockUpdateFlags::CLIENTS | BlockUpdateFlags::INVISIBLE
                ),
                Ok(true)
            );
            assert_eq!(
                lp.common.lv.world.block_log.as_ref().unwrap(),
                &vec![(3, 64, 0), (4, 64, 0)]
            );
            // `sendBlockUpdated` queues the block again without writing; out of height it queues nothing.
            lp.common.lv.world.modified.clear();
            let dirty_before = lp.common.lv.world.modified.clone();
            let block_before = lp.common.lv.world.block(5, 64, 0);
            assert!(game.level_send_block_updated(lp, level, [5, 64, 0]));
            assert!(game.level_send_block_updated(lp, level, [5, 64, 0]));
            assert_eq!(lp.common.lv.world.modified.clone(), dirty_before);
            assert_eq!(lp.common.lv.world.block(5, 64, 0), block_before);
            let host: &mut dyn mod_api::ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            let aborted: Result<(), mod_api::TransactionError<()>> = host.transaction(|host, _| {
                assert!(level.send_block_updated(host, [6, 64, 0]));
                Err(())
            });
            assert!(aborted.is_err());
            assert!(
                lp.common
                    .lv
                    .world
                    .block_log
                    .as_ref()
                    .unwrap()
                    .contains(&(6, 64, 0))
            );
            assert!(!game.level_send_block_updated(lp, level, [5, 10_000, 0]));
            assert_eq!(
                lp.common.lv.world.block_log.as_ref().unwrap(),
                &vec![(3, 64, 0), (4, 64, 0), (5, 64, 0), (6, 64, 0)]
            );
            // A bare hand mines at the base speed; an unloaded position has none.
            assert_eq!(
                game.level_block_break_speed(lp, level, [3, 64, 0], None),
                Some(1.0)
            );
            assert_eq!(
                game.level_block_break_speed(lp, level, [3, 10_000, 0], None),
                None
            );
            let mut pickaxe = ItemStack::new("minecraft:iron_pickaxe", 1);
            assert_eq!(
                game.level_block_break_speed(lp, level, [3, 64, 0], Some(&pickaxe)),
                Some(6.0)
            );
            pickaxe.enchant("minecraft:efficiency", 5);
            assert_eq!(
                game.level_block_break_speed(lp, level, [3, 64, 0], Some(&pickaxe)),
                Some(6.0)
            );
            let mut custom_tool = ItemStack::new("minecraft:stick", 1);
            let components = sunrise_items::item_data::command_components(
                r#"[tool={rules:[{blocks:"stone",speed:7.0f}],default_mining_speed:2.0f}]"#,
            )
            .unwrap();
            (custom_tool.damage, custom_tool.extra) =
                sunrise_items::item_data::decode_components(Some(&components));
            assert_eq!(
                game.level_block_break_speed(lp, level, [3, 64, 0], Some(&custom_tool)),
                Some(7.0)
            );
            assert_eq!(
                game.level_block_break_speed(lp, level, [5, 64, 0], Some(&custom_tool)),
                Some(2.0)
            );
            // Server-side game: the client-only crack is refused at compile time.
            lp.common.lv.world.block_log = None;
            let waterlogged = game
                .pack
                .assets
                .registry
                .resolve(&sunrise_world::chunk::BlockState {
                    name: "minecraft:oak_slab".into(),
                    properties: [
                        ("type".into(), "bottom".into()),
                        ("waterlogged".into(), "true".into()),
                    ]
                    .into_iter()
                    .collect(),
                })
                .unwrap();
            let water = game
                .pack
                .assets
                .registry
                .default_state("minecraft:water")
                .unwrap();
            for moved in [false, true] {
                lp.common.lv.world.set(5, 64, 0, waterlogged).unwrap();
                assert!(game.level_remove_block(lp, level, [5, 64, 0], moved));
                assert_eq!(lp.common.lv.world.block(5, 64, 0), water);
                lp.common.lv.world.set(5, 64, 0, waterlogged).unwrap();
                let removed = game.with_level(lp, |_, level, ticks| {
                    let mut host =
                        sunrise_gameplay_common::game::mod_api_host::LevelTicks::new(level, ticks);
                    mod_api::LevelWriteHost::remove_block(&mut host, [5, 64, 0], moved)
                });
                assert!(removed);
                assert_eq!(lp.common.lv.world.block(5, 64, 0), water);
            }
            let flags = BlockUpdateFlags::NEIGHBORS;
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], stone, flags),
                Ok(true)
            );
            assert_eq!(lp.common.lv.world.block(0, 64, 0), stone);
            assert_eq!(
                game.level_set_block(lp, level, [16, 64, 0], stone, flags),
                Ok(false)
            );
            assert_eq!(
                game.level_set_block(lp, level, [0, 10000, 0], stone, flags),
                Ok(false)
            );
            let stale = mod_api::LevelRef::new(
                mod_api::WorldEpoch::new(level.epoch().get() + 1),
                level.dimension(),
            );
            assert_eq!(
                game.level_set_block(lp, stale, [0, 64, 0], stone, flags),
                Err(mod_api::LevelWriteError::Stale)
            );
            assert!(
                game.level_destroy_block(lp, stale, [0, 64, 0], true, None, None, false)
                    .is_none()
            );
            let fill_chest =
                |_game: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    let Some(sunrise_level::containers::BlockEntity::Chest(items)) =
                        lp.common.lv.world.block_entities.get_mut(&(0, 64, 0))
                    else {
                        panic!("chest block entity missing")
                    };
                    items[0] = Some(sunrise_items::items::ItemStack {
                        item: "minecraft:diamond".into(),
                        count: 3,
                        damage: 0,
                        extra: None,
                    });
                };
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], chest, flags),
                Ok(true)
            );
            fill_chest(game, lp);
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], air, flags),
                Ok(true)
            );
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(_, item)| item)
                    .filter(|item| item.stack.item.as_ref() == "minecraft:diamond")
                    .map(|item| item.stack.count)
                    .sum::<u32>(),
                3
            );
            lp.common.lv.bodies.items = Default::default();
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], chest, flags),
                Ok(true)
            );
            fill_chest(game, lp);
            assert_eq!(
                game.level_set_block(
                    lp,
                    level,
                    [0, 64, 0],
                    air,
                    BlockUpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS
                ),
                Ok(true)
            );
            assert!(!lp.common.lv.world.block_entities.contains_key(&(0, 64, 0)));
            assert!(lp.common.lv.bodies.items.iter().next().is_none());
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], stone, flags),
                Ok(true)
            );
            assert!(
                game.level_destroy_block(lp, level, [0, 64, 0], false, None, None, false)
                    .is_some()
            );
            assert!(lp.common.lv.bodies.items.iter().next().is_none());
            assert_eq!(lp.common.lv.world.block(0, 64, 0), air);
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], stone, flags),
                Ok(true)
            );
            assert!(
                game.level_destroy_block(lp, level, [0, 64, 0], true, None, None, false)
                    .is_some()
            );
            assert!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(_, item)| item)
                    .any(|item| item.stack.item.as_ref() == "minecraft:cobblestone")
            );
            assert!(
                game.level_destroy_block(lp, level, [0, 64, 0], true, None, None, false)
                    .is_none()
            );
            lp.common.lv.bodies.items = Default::default();
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], chest, flags),
                Ok(true)
            );
            fill_chest(game, lp);
            let host: &mut dyn mod_api::ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            let rolled_back: Result<(), mod_api::TransactionError<()>> =
                host.transaction(|host, _| {
                    assert!(
                        level
                            .destroy_block(host, [0, 64, 0], true, None, None, false)
                            .unwrap()
                            .is_some()
                    );
                    assert_eq!(
                        level.block_state(host, [0, 64, 0]),
                        Some(air.try_into_api().unwrap())
                    );
                    Err(())
                });
            assert_eq!(rolled_back, Err(mod_api::TransactionError::Aborted(())));
            assert_eq!(lp.common.lv.world.block(0, 64, 0), chest);
            assert!(lp.common.lv.bodies.items.iter().next().is_none());
            let Some(sunrise_level::containers::BlockEntity::Chest(restored)) =
                lp.common.lv.world.block_entities.get(&(0, 64, 0))
            else {
                panic!("transaction did not restore the chest");
            };
            assert_eq!(restored[0].as_ref().unwrap().count, 3);
            let host: &mut dyn mod_api::ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            host.transaction(|host, _| {
                assert!(
                    level
                        .destroy_block(host, [0, 64, 0], true, None, None, false)
                        .unwrap()
                        .is_some()
                );
                Ok::<_, ()>(())
            })
            .unwrap();
            assert_eq!(lp.common.lv.world.block(0, 64, 0), air);
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(_, item)| item)
                    .filter(|item| item.stack.item.as_ref() == "minecraft:chest")
                    .map(|item| item.stack.count)
                    .sum::<u32>(),
                1
            );
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(_, item)| item)
                    .filter(|item| item.stack.item.as_ref() == "minecraft:diamond")
                    .map(|item| item.stack.count)
                    .sum::<u32>(),
                3
            );
            lp.common.lv.bodies.items = Default::default();
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], stone, flags),
                Ok(true)
            );
            let host: &mut dyn mod_api::ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            let collected = host
                .transaction(|host, _| {
                    Ok::<_, ()>(
                        level
                            .destroy_block(host, [0, 64, 0], true, None, None, true)
                            .unwrap()
                            .unwrap(),
                    )
                })
                .unwrap();
            assert_eq!(collected.len(), 1);
            assert!(lp.common.lv.bodies.items.iter().next().is_none());
            assert_eq!(lp.common.lv.world.block(0, 64, 0), air);
            let copper = game
                .pack
                .assets
                .registry
                .default_state("minecraft:copper_chest")
                .unwrap();
            let exposed = game
                .pack
                .assets
                .registry
                .default_state("minecraft:exposed_copper_chest")
                .unwrap();
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], copper, flags),
                Ok(true)
            );
            fill_chest(game, lp);
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], exposed, flags),
                Ok(true)
            );
            let Some(sunrise_level::containers::BlockEntity::Chest(items)) =
                lp.common.lv.world.block_entities.get(&(0, 64, 0))
            else {
                panic!("copper chest entity missing")
            };
            assert_eq!(items[0].as_ref().unwrap().count, 3);
            assert!(lp.common.lv.bodies.items.iter().next().is_none());
            let sensor = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_sensor")
                .unwrap();
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], sensor, flags),
                Ok(true)
            );
            assert!(matches!(
                lp.common.lv.world.block_entities.get(&(0, 64, 0)),
                Some(sunrise_level::containers::BlockEntity::Sculk(_))
            ));
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], chest, flags),
                Ok(true)
            );
            assert!(matches!(
                lp.common.lv.world.block_entities.get(&(0, 64, 0)),
                Some(sunrise_level::containers::BlockEntity::Chest(_))
            ));
            assert!(
                (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game
                    .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                    .is_ok())
                .is_some()
            );
            assert_eq!(
                game.level_set_block(lp, level, [0, 64, 0], stone, flags),
                Ok(true)
            );
            assert_eq!(game.level_block_state(lp, level, [0, 64, 0]), Some(stone));
            assert!(
                game.level_destroy_block(lp, level, [0, 64, 0], true, None, None, false)
                    .is_some()
            );
            assert_eq!(game.level_block_state(lp, level, [0, 64, 0]), Some(air));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn direct_block_and_biome_writes_reach_the_level_a_handle_names() {
        use mod_api::BlockUpdateFlags;
        use std::sync::Arc;
        use sunrise_gameplay_common::game::Dim;
        use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
        use sunrise_level::chunk::Chunk;

        fn biome_of(
            game: &sunrise_gameplay::game::ServerGame<'_>,
            lp: &sunrise_gameplay::game::server_side::ServerTurn,
            level: mod_api::LevelRef,
        ) -> impl PartialEq + std::fmt::Debug + Copy + use<> {
            game.native_level_world(lp, level)
                .unwrap()
                .chunks
                .get(&(0, 0))
                .map(|chunk| chunk.biome(1, 64, 1))
        }

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let overworld = game.level(lp, "minecraft:overworld").unwrap();
                let [stone, dirt, air] = ["minecraft:stone", "minecraft:dirt", "minecraft:air"]
                    .map(|name| game.pack.assets.registry.default_state(name).unwrap());
                assert!(game.set_root_dim(lp, Dim::Nether).is_ok());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let nether = game.level(lp, "minecraft:the_nether").unwrap();
                let flags = BlockUpdateFlags::NONE;
                let pos = [1, 64, 1];
                let base = biome_of(game, lp, overworld);
                assert_eq!(base, biome_of(game, lp, nether));

                // The nether is installed and the overworld parked: each write lands in its own level.
                assert_eq!(
                    game.level_set_block(lp, overworld, pos, stone, flags),
                    Ok(true)
                );
                assert_eq!(game.level_set_block(lp, nether, pos, dirt, flags), Ok(true));
                assert_eq!(game.level_block_state(lp, overworld, pos), Some(stone));
                assert_eq!(game.level_block_state(lp, nether, pos), Some(dirt));

                let aborted = game.storage_transaction::<(), ()>(lp, |game, lp, _| {
                    assert_eq!(
                        game.level_set_block(lp, overworld, pos, air, flags),
                        Ok(true)
                    );
                    assert_eq!(game.level_set_block(lp, nether, pos, air, flags), Ok(true));
                    assert!(game.level_set_biome(lp, overworld, pos, "minecraft:desert"));
                    assert!(game.level_set_biome(lp, nether, pos, "minecraft:soul_sand_valley"));
                    Err(())
                });
                assert!(aborted.is_err());
                assert_eq!(game.level_block_state(lp, overworld, pos), Some(stone));
                assert_eq!(game.level_block_state(lp, nether, pos), Some(dirt));
                assert_eq!(biome_of(game, lp, overworld), base);
                assert_eq!(biome_of(game, lp, nether), base);

                let committed = game.storage_transaction::<(), ()>(lp, |game, lp, _| {
                    assert_eq!(
                        game.level_set_block(lp, overworld, pos, air, flags),
                        Ok(true)
                    );
                    assert_eq!(
                        game.level_set_block(lp, nether, pos, stone, flags),
                        Ok(true)
                    );
                    assert!(game.level_set_biome(lp, overworld, pos, "minecraft:desert"));
                    assert!(game.level_set_biome(lp, nether, pos, "minecraft:soul_sand_valley"));
                    Ok(())
                });
                assert!(committed.is_ok());
                assert_eq!(game.level_block_state(lp, overworld, pos), Some(air));
                assert_eq!(game.level_block_state(lp, nether, pos), Some(stone));
                assert_ne!(biome_of(game, lp, overworld), base);
                assert_ne!(biome_of(game, lp, nether), base);
                assert_ne!(biome_of(game, lp, overworld), biome_of(game, lp, nether));
            });
        });
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_client_finds_the_entities_it_tracks_and_its_own_player_in_a_box() {
        if run_fresh_cases(
            "cut_layout::game::server_side::native_entity_refs::tests::a_client_finds_the_entities_it_tracks_and_its_own_player_in_a_box",
            "SUNRISE_CLIENT_ENTITY_BOX_QUERY_CHILD",
            &["client"],
        ) {
            return;
        }
        use mod_api::{Host, LevelRef, WorldEpoch};
        use sunrise_core::geometry::Vec3;
        use sunrise_protocol::connection::Pipe;
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "EntitiesInTest").unwrap();
                let remote = game.client.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.entity_id = 7;
                remote.profile = 42;
                let mut local = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::ZERO);
                local.entity_id = 7;
                lp.common.pl.player.set_live(local);
                game.spawn_entity(lp, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);
                game.pick_section_sync_id(lp, 15);
                game.spawn_entity(lp, 16, "minecraft:pig", [40.0, 0.0, 0.0], [0.0; 3]);
                game.pick_section_sync_id(lp, 16);
                game.pick_section_sync_id(lp, 7);
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let ids = |host: &dyn Host, level: LevelRef, min, max| {
                    collect_entities_in(host, level, min, max)
                        .map(|found| found.into_iter().map(|e| e.id().get()).collect::<Vec<_>>())
                };
                // The tracked pig, then the window's own player; the other pig is far away.
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [-1.0, -1.0, -1.0],
                        [3.0, 2.0, 1.0]
                    ),
                    Ok(vec![15, 7])
                );
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [39.0, -1.0, -1.0],
                        [41.0, 2.0, 1.0]
                    ),
                    Ok(vec![16])
                );
                // The pig's box ends at x 2.45.
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [2.5, 0.0, -1.0],
                        [4.0, 1.0, 1.0]
                    ),
                    Ok(vec![])
                );
                game.set_local_mode(lp, sunrise_command::args::GameMode::Spectator);
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [-1.0, -1.0, -1.0],
                        [3.0, 2.0, 1.0]
                    ),
                    Ok(vec![15])
                );
                let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        nether,
                        [-1.0; 3],
                        [3.0; 3]
                    ),
                    Err(LevelReadError::Unavailable)
                );
                let stale =
                    LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        stale,
                        [-1.0; 3],
                        [3.0; 3]
                    ),
                    Err(LevelReadError::Stale)
                );
                game.client.remote.as_mut().unwrap().logged_in = false;
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [-1.0; 3],
                        [3.0; 3]
                    ),
                    Err(LevelReadError::Unavailable)
                );
            });
        });
    }

    /// A client's `visit_entities_in` visits another player standing in the box (added through the
    /// real `AddEntity` packet), after the entities the server tracks and before the window's
    /// own player; a player outside the box, and one the server removed, are not listed.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_client_lists_another_player_in_the_box_after_the_tracked_entities() {
        if run_fresh_cases(
            "cut_layout::game::server_side::native_entity_refs::tests::a_client_lists_another_player_in_the_box_after_the_tracked_entities",
            "SUNRISE_CLIENT_ENTITY_BOX_QUERY_CHILD",
            &["client"],
        ) {
            return;
        }
        use mod_api::{Host, LevelRef};
        use sunrise_core::geometry::Vec3;
        use sunrise_protocol::{
            connection::Pipe,
            packets::play::{
                AddEntity, Clientbound as C, PlayerInfo, PlayerInfoUpdate, RemoveEntities,
            },
        };
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "EntitiesInTest").unwrap();
                let remote = game.client.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.entity_id = 7;
                remote.profile = 42;
                let player = remote
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:player")
                    .unwrap();
                let mut local = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::ZERO);
                local.entity_id = 7;
                lp.common.pl.player.set_live(local);
                game.spawn_entity(lp, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);
                game.pick_section_sync_id(lp, 15);
                let add_player = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                                  lp: &mut sunrise_client_gameplay::game::ClientTurn,
                                  id,
                                  uuid,
                                  x| {
                    game.handle_packet(
                        lp,
                        C::PlayerInfoUpdate(PlayerInfoUpdate {
                            actions: 1,
                            entries: vec![PlayerInfo {
                                uuid,
                                name: Some(format!("Player{id}")),
                                ..Default::default()
                            }],
                        }),
                    )
                    .unwrap();
                    game.handle_packet(
                        lp,
                        C::AddEntity(AddEntity {
                            id,
                            uuid,
                            kind: player,
                            position: [x, 0.0, 0.0],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        }),
                    )
                    .unwrap();
                };
                // 18 stands in the box, 19 far outside it, 20 in it until the server removes it.
                add_player(game, lp, 18, 9, 1.0);
                add_player(game, lp, 19, 10, 40.0);
                add_player(game, lp, 20, 11, 0.5);
                game.pick_section_sync_id(lp, 7);
                assert!(
                    [18, 19, 20].iter().all(|id| game
                        .client
                        .replicas
                        .key_by_wire_i32(*id)
                        .is_some())
                );
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let ids = |host: &dyn Host, level: LevelRef, min, max| {
                    collect_entities_in(host, level, min, max)
                        .map(|found| found.into_iter().map(|e| e.id().get()).collect::<Vec<_>>())
                };
                // Section entry order: the pig, then the other players, then the window's own.
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [-1.0, -1.0, -1.0],
                        [3.0, 2.0, 1.0]
                    ),
                    Ok(vec![15, 18, 20, 7])
                );
                // A box around only the far player finds it, and the near box did not.
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [39.0, -1.0, -1.0],
                        [41.0, 2.0, 1.0]
                    ),
                    Ok(vec![19])
                );
                game.handle_packet(lp, C::RemoveEntities(RemoveEntities { ids: vec![20] }))
                    .unwrap();
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [-1.0, -1.0, -1.0],
                        [3.0, 2.0, 1.0]
                    ),
                    Ok(vec![15, 18, 7])
                );
            });
        });
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_client_refuses_a_box_with_a_bound_that_is_not_finite_and_swaps_an_inverted_one() {
        if run_fresh_cases(
            "cut_layout::game::server_side::native_entity_refs::tests::a_client_refuses_a_box_with_a_bound_that_is_not_finite_and_swaps_an_inverted_one",
            "SUNRISE_CLIENT_ENTITY_BOX_QUERY_CHILD",
            &["client"],
        ) {
            return;
        }
        use mod_api::{Host, LevelRef};
        use sunrise_core::geometry::Vec3;
        use sunrise_protocol::connection::Pipe;
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "EntitiesInTest").unwrap();
                let remote = game.client.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.entity_id = 7;
                remote.profile = 42;
                let mut local = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::ZERO);
                local.entity_id = 7;
                lp.common.pl.player.set_live(local);
                game.spawn_entity(lp, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);
                game.pick_section_sync_id(lp, 15);
                game.pick_section_sync_id(lp, 7);
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let ids = |host: &dyn Host, level: LevelRef, min, max| {
                    collect_entities_in(host, level, min, max)
                        .map(|found| found.into_iter().map(|e| e.id().get()).collect::<Vec<_>>())
                };
                // Mod code chooses the bounds: one that is not finite is refused, never panics,
                // and nothing is walked by the box's size.
                for (min, max) in [
                    ([f64::NAN, -1.0, -1.0], [3.0, 2.0, 1.0]),
                    ([-1.0, -1.0, -1.0], [3.0, f64::NAN, 1.0]),
                    ([f64::NEG_INFINITY, -1.0, -1.0], [3.0, 2.0, 1.0]),
                    ([-1.0, -1.0, -1.0], [3.0, 2.0, f64::INFINITY]),
                    ([f64::NEG_INFINITY; 3], [f64::INFINITY; 3]),
                ] {
                    assert_eq!(
                        ids(
                            &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: game,
                                lp: &*lp
                            },
                            level,
                            min,
                            max
                        ),
                        Err(LevelReadError::Unavailable),
                        "{min:?} {max:?}"
                    );
                }
                // A minimum above its maximum on one axis is the same box swapped (vanilla's
                // AABB): the tracked pig, then the window's own player.
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [3.0, -1.0, -1.0],
                        [-1.0, 2.0, 1.0]
                    ),
                    Ok(vec![15, 7])
                );
                assert_eq!(
                    ids(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        level,
                        [3.0, 2.0, 1.0],
                        [-1.0, -1.0, -1.0]
                    ),
                    Ok(vec![15, 7])
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn server_box_queries_use_live_display_positions_and_section_order() {
        use mod_api::Host;
        use std::sync::Arc;
        use sunrise_core::nbt::Compound;
        use sunrise_level::chunk::Chunk;

        const LO: [f64; 3] = [13.0, 65.0, 2.0];
        const HI: [f64; 3] = [19.0, 66.0, 4.0];
        const ADMISSIONS: [(i32, &str, [f64; 3]); 4] = [
            (31, "minecraft:item_display", [17.0, 65.5, 3.0]),
            (92, "minecraft:block_display", [15.5, 65.5, 3.0]),
            (55, "minecraft:pig", [14.5, 65.5, 3.0]),
            (11, "minecraft:text_display", [13.5, 65.5, 3.0]),
        ];
        let ids = |host: &dyn Host, level, min, max| {
            collect_entities_in(host, level, min, max)
                .unwrap()
                .into_iter()
                .map(|e| e.id().get())
                .collect::<Vec<_>>()
        };
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                for x in 0..=2 {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
                }
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let [item, block, pig, text] = ADMISSIONS.map(|(_, kind, at)| {
                    game.level_summon(lp, level, kind, at, Compound::new())
                        .unwrap()
                        .unwrap()
                        .id()
                        .get()
                });
                assert_eq!(
                    ids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        level,
                        LO,
                        HI
                    ),
                    [block, pig, text, item]
                );
                for (id, (_, _, at)) in [item, block, pig, text].into_iter().zip(ADMISSIONS) {
                    if id != pig {
                        let display = game.entity(lp, id).unwrap();
                        assert_eq!(
                            display.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                                g: game,
                                lp: &*lp
                            }),
                            Some(at)
                        );
                        assert_eq!(
                            display.bounding_box(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                }
                            ),
                            Some([at; 2])
                        );
                    }
                }
                let at = [16.5, 65.5, 3.0];
                assert_eq!(
                    game.place_teleport_filed(
                        lp,
                        sunrise_gameplay_common::game::commands_common::Target::Other(block),
                        at,
                        None,
                        [false; 3],
                        false
                    ),
                    Some(ADMISSIONS[1].2)
                );
                assert_eq!(
                    ids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        level,
                        LO,
                        HI
                    ),
                    [pig, text, item, block]
                );
                assert_eq!(
                    game.entity(lp, block).unwrap().bounding_box(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some([at; 2])
                );
                let far_lo = [39.5, 65.0, 2.0];
                let far_hi = [41.5, 66.0, 4.0];
                assert!(
                    ids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        level,
                        far_lo,
                        far_hi
                    )
                    .is_empty()
                );
                let target = sunrise_gameplay_common::game::commands_common::Target::Other(block);
                let mut tag = game.command_target_nbt(lp, target).unwrap();
                let pos = sunrise_core::nbt::Tag::List(
                    [40.5, 65.5, 3.0]
                        .map(|v: f64| sunrise_core::nbt::Tag::Double(v.to_bits()))
                        .to_vec(),
                );
                if let sunrise_core::nbt::Tag::Compound(c) = &mut tag {
                    c.insert("Pos".into(), pos);
                }
                game.apply_entity_nbt(lp, target, tag).unwrap();
                assert_eq!(
                    ids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        level,
                        LO,
                        HI
                    ),
                    [pig, text, item]
                );
                assert_eq!(
                    ids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        level,
                        far_lo,
                        far_hi
                    ),
                    [block]
                );
            });
        });
    }
}

#[cfg(test)]
#[path = "native_entity_refs/restitution_replay_tests.rs"]
pub(crate) mod restitution_replay_tests;

#[path = "native_entity_refs/dragon_query.rs"]
pub(crate) mod dragon_query;
