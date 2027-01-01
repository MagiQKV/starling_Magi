//! Falling blocks for native server mods (docs/modding/src/how-to/world/spawning.md,
//! "Spawning from a level"): `LevelRef::spawn_falling_block` and the canonical
//! `FallingBlockEntity` construction and admission shared with `LevelEvent::FallingBlock`.
#[cfg(test)]
use super::FallingBlock;
use crate::game::server_side::levels::LevelId;
use sunrise_core::geometry::Vec3;
#[cfg(test)]
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::{
    Dim, native_level_refs_common::NativeLevelRefsCommonGameExt1 as _,
};
use sunrise_world::registry::BlockStateId;

impl crate::game::ServerGame<'_> {
    /// `LevelRef::spawn_falling_block`: spawn in the named open server level,
    /// leaving its block at `pos` alone. Admission does not require a loaded
    /// chunk: `ServerLevel.addFreshEntity` does not use `/summon`'s placement checks.
    pub fn level_spawn_falling_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: mod_api::LevelRef,
        state: BlockStateId,
        pos: [f64; 3],
        velocity: [f64; 3],
        falling: mod_api::Falling,
    ) -> Result<Option<mod_api::EntityRef>, mod_api::LevelWriteError> {
        self.native_level_world_result(lp, level)?;
        if !pos.iter().chain(&velocity).all(|v| v.is_finite()) {
            return Ok(None);
        }
        let dim = Dim::from_key(level.dimension());
        let Some(level_id) = LevelId::loaded(lp, self, dim) else {
            return Err(mod_api::LevelWriteError::Stale);
        };
        let spawned = self.run_in_level(lp, level_id, |game, lp| {
            let mut damage = sunrise_sim::falling_block::Damage::falling(
                &game.common.res.facts().get(state).name,
            );
            if falling.hurts {
                damage.hurt_entities = true;
                damage.per_distance = 2.0;
                damage.max = 40;
            }
            game.spawn_falling_block_entity(
                lp,
                state,
                Vec3::new(pos[0], pos[1], pos[2]),
                Vec3::new(velocity[0], velocity[1], velocity[2]),
                falling.drop_item,
                damage,
            )
            .and_then(|id| {
                Some(mod_api::EntityRef::new(
                    level.epoch(),
                    mod_api::EntityId::new(id)?,
                    mod_api::Incarnation::ENTITY,
                ))
            })
        });
        spawned.map_err(|_| mod_api::LevelWriteError::Stale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::commands::entity_key_of;
    use mod_api::EntityId;
    use std::sync::{Arc, Mutex};
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_mod_runtime::attachments::{
        AttachmentType, Attachments, HasAttachmentLifetime, Holder, index::AttachmentIndex,
    };
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
        cold::ColdBase,
        family::Family,
        key::EntityKey,
    };

    fn falling_count(lp: &crate::game::server_side::ServerTurn) -> usize {
        lp.common.lv.bodies.falling.iter().len()
    }

    fn falling_ids(lp: &crate::game::server_side::ServerTurn) -> Vec<(EntityKey, u32)> {
        let lv = &lp.common.lv;
        let keyed = lv.bodies.falling.iter();
        keyed
            .map(|(key, _)| (key, lv.store.base(key).unwrap().id.get()))
            .collect()
    }

    fn falling_nth(
        lp: &crate::game::server_side::ServerTurn,
        n: usize,
    ) -> (EntityKey, &FallingBlock, &EntityBase) {
        let lv = &lp.common.lv;
        let (key, body) = lv.bodies.falling.iter().nth(n).unwrap();
        (key, body, lv.store.base(key).unwrap())
    }

    fn falling_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
        let lv = &lp.common.lv;
        entity_key_of(&lv.store, id).filter(|&key| lv.bodies.falling.contains(key))
    }

    fn falling_row(
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<(&FallingBlock, &EntityBase)> {
        let lv = &lp.common.lv;
        let key = falling_key(lp, id)?;
        Some((lv.bodies.falling.get(key)?, lv.store.base(key)?))
    }

    fn clear_falling(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let keys: Vec<_> = falling_ids(lp).into_iter().map(|(key, _)| key).collect();
        game.ensure_host_store_scope(lp);
        let pin = game
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .unwrap();
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server(game.server.levels.0.directory_mut(), pin);
        for &key in &keys {
            edit.remove(key, RemovalReason::Discarded);
        }
        edit.commit();
        for key in keys {
            lp.common.lv.bodies.remove(Family::Falling, key);
        }
    }

    fn admit_falling(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: Vec3,
        velocity: Vec3,
        body: FallingBlock,
    ) -> EntityKey {
        let mut base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mod_api::__private::entity_types::FALLING_BLOCK,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        base.velocity = velocity;
        game.admit_new_falling(lp, base, ColdBase::new(), body)
    }

    static VALUE: AttachmentType<i32> = AttachmentType {
        namespace: "test",
        name: "falling_lifetime",
        default: || 0,
        codec: None,
        copy_on_death: false,
        sync_codec: None,
    };

    #[test]
    #[ignore = "daily"]
    fn falling_tick_preserves_its_owner_on_success_and_collision_error() {
        bound_falling_server(|game, lp, _| {
            let at = Vec3::new(4.5, 70.0, 0.5);
            let (first, body, velocity) = {
                let (key, body, base) = falling_nth(lp, 0);
                (key, body.clone(), base.velocity)
            };
            let second_body = FallingBlock {
                attachment_lifetime: Default::default(),
                start_pos: BlockPos::new(4, 70, 0),
                previous: at,
                ..body
            };
            let second = admit_falling(game, lp, 72, at, velocity, second_body);
            let expected = falling_ids(lp);
            game.tick_falling_body(lp, first).unwrap();
            assert_eq!(falling_ids(lp), expected);
            assert_eq!(falling_nth(lp, 0).1.age, 1);
            assert!(falling_nth(lp, 0).2.position().y < 70.0);
            game.tick_falling_body(lp, second).unwrap();
            assert_eq!(falling_ids(lp), expected);
            assert_eq!([falling_nth(lp, 0).1.age, falling_nth(lp, 1).1.age], [1, 1]);
            // A corrupt resident palette makes the real collision lookup fail.
            Arc::make_mut(lp.common.lv.world.chunks.get_mut(&(0, 0)).unwrap())
                .set(0, 69, 0, 65_535);
            let position = falling_nth(lp, 0).2.position();
            assert!(game.tick_falling_body(lp, first).is_err());
            assert_eq!(falling_ids(lp), expected);
            assert_eq!(falling_nth(lp, 0).2.position(), position);
            assert_eq!(falling_nth(lp, 0).1.age, 1);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn falling_parked_swap_preserves_state_and_owner_until_discard() {
        bound_falling_server(|game, lp, index| {
            let home = lp.common.lv.dim();
            let key = falling_nth(lp, 0).0;
            game.tick_falling_body(lp, key).unwrap();
            let position = falling_nth(lp, 0).2.position();
            game.set_root_dim(lp, super::super::Dim::Nether).unwrap();
            assert_eq!(falling_count(lp), 0);
            assert_eq!(
                index
                    .lock()
                    .unwrap()
                    .snapshot(&("test".into(), "falling_lifetime".into()))
                    .len(),
                1
            );
            game.set_root_dim(lp, home).unwrap();
            assert_eq!(falling_count(lp), 1);
            assert_eq!(falling_nth(lp, 0).2.id.get(), 71);
            assert_eq!(falling_nth(lp, 0).1.age, 1);
            assert_eq!(falling_nth(lp, 0).2.position(), position);
        });
    }

    fn run_bound_falling(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        exercise: impl FnOnce(
            &mut crate::game::ServerGame<'_>,
            &mut crate::game::server_side::ServerTurn,
            &Arc<Mutex<AttachmentIndex<mod_api::EntityRef>>>,
        ),
        clear: impl FnOnce(&mut crate::game::ServerGame<'_>, &mut crate::game::server_side::ServerTurn),
    ) {
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        let at = Vec3::new(0.5, 70.0, 0.5);
        let key_of = admit_falling(
            game,
            lp,
            71,
            at,
            Vec3::ZERO,
            FallingBlock {
                size_answer: None,
                ground: Default::default(),
                fire_ticks: 0,
                sync_delta: Default::default(),
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                state,
                blocks_building: true,
                start_pos: BlockPos::new(0, 70, 0),
                previous: at,
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: false,
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                damage: Default::default(),
                saved: None,
            },
        );
        let id = falling_nth(lp, 0).2.id.get();
        let holder = mod_api::EntityRef::new(
            game.native_lifecycle.epoch().unwrap(),
            mod_api::EntityId::new(id).unwrap(),
            mod_api::Incarnation::ENTITY,
        );
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let mut values = Attachments::default();
        VALUE.set(&mut values, Holder::Entity(id), 10).unwrap();
        let original = {
            let f = lp.common.lv.bodies.falling.get_mut(key_of).unwrap();
            f.attachment_lifetime().bind(&mut values, &index, holder);
            f.attachment_lifetime().registration().unwrap()
        };
        let key = ("test".into(), "falling_lifetime".into());
        let before = index.lock().unwrap().snapshot(&key);
        assert_eq!(before.len(), 1);
        exercise(game, lp, &index);
        let current = lp
            .common
            .lv
            .bodies
            .falling
            .get_mut(key_of)
            .unwrap()
            .attachment_lifetime()
            .registration()
            .unwrap();
        assert!(original.same_registration(&current));
        assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
        assert_eq!(VALUE.get(&mut values, Holder::Entity(id)), Ok(10));
        // Exercise the production clear before any fixture cleanup can mask it.
        clear(game, lp);
        assert_eq!(falling_count(lp), 0);
        assert!(index.lock().unwrap().snapshot(&key).is_empty());
        assert_eq!(before[0].entry.read(&VALUE), Ok(&10));
    }

    fn bound_falling_server(
        exercise: impl FnOnce(
            &mut crate::game::ServerGame<'_>,
            &mut crate::game::server_side::ServerTurn,
            &Arc<Mutex<AttachmentIndex<mod_api::EntityRef>>>,
        ),
    ) {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                run_bound_falling(game, lp, exercise, clear_falling);
            });
        });
    }

    use sunrise_gameplay_common::game::{
        native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
        transactions::TransactionsGameExt as _,
    };

    #[test]
    #[ignore = "daily"]
    fn level_spawn_falling_block_preserves_state_flags_and_exact_velocity() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::level_spawn_falling_block_preserves_state_flags_and_exact_velocity",
            || {
                use mod_api::{
                    BlockState, BlockStateError, Falling, LevelRef, LevelWriteError, WorldEpoch,
                };
                use sunrise_gameplay_common::game::api_values::TryIntoApi;

                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                        let sand = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:sand")
                            .unwrap();
                        let anvil = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:anvil")
                            .unwrap();
                        let air = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:air")
                            .unwrap();
                        let api_sand: BlockState = sand.try_into_api().unwrap();
                        let api_anvil: BlockState = anvil.try_into_api().unwrap();
                        let api_air: BlockState = air.try_into_api().unwrap();
                        let invalid: BlockState = mod_api::__private::block_state_from_ordinal(
                            api_sand.block(),
                            u16::MAX,
                        );

                        // The typed handle boundary rejects unknown states without unwinding.
                        assert_eq!(
                            level.spawn_falling_block(
                                &mut game.at(lp),
                                invalid,
                                [1.5, 70.0, 2.5],
                                [0.0; 3],
                                Falling::default(),
                            ),
                            Err(LevelWriteError::InvalidState(BlockStateError::UnknownState))
                        );

                        // Live velocity is kept unclamped (past the old 3.9 clamp), and flags are preserved.
                        let mut flags = Falling::default();
                        flags.drop_item = false;
                        flags.hurts = true;
                        let thrown = level
                            .spawn_falling_block(
                                &mut game.at(lp),
                                api_sand,
                                [1.5, 70.0, 2.5],
                                [0.5, 9.0, -9.0],
                                flags,
                            )
                            .unwrap()
                            .unwrap();
                        assert_eq!(
                            game.entity_kind(lp, thrown)
                                .and_then(|kind| kind.id(&game.at_ref(lp)))
                                .as_deref(),
                            Some("minecraft:falling_block")
                        );
                        assert_eq!(game.entity_position(lp, thrown), Some([1.5, 70.0, 2.5]));
                        assert_eq!(
                            game.entity_delta_movement(lp, thrown),
                            Some([0.5, 9.0, -9.0])
                        );
                        let (block, block_base) = falling_row(lp, thrown.id().get()).unwrap();
                        assert_eq!(block.state, sand);
                        assert_eq!(block.start_pos, BlockPos::new(1, 70, 2));
                        assert_eq!(block_base.velocity, Vec3::new(0.5, 9.0, -9.0));
                        assert!(!block.drop_item);
                        assert!(block.damage.hurt_entities);
                        assert_eq!(block.damage.per_distance, 2.0);
                        assert_eq!(block.damage.max, 40);

                        // Anvil keeps its vanilla hurt defaults even with `hurts: false`.
                        let anvil_ref = level
                            .spawn_falling_block(
                                &mut game.at(lp),
                                api_anvil,
                                [2.5, 70.0, 2.5],
                                [0.0; 3],
                                Falling::default(),
                            )
                            .unwrap()
                            .unwrap();
                        let (anvil_row, _) = falling_row(lp, anvil_ref.id().get()).unwrap();
                        assert!(anvil_row.drop_item);
                        assert!(anvil_row.damage.hurt_entities);
                        assert_eq!(anvil_row.damage.per_distance, 2.0);
                        assert_eq!(anvil_row.damage.max, 40);

                        // Air spawns and is discarded on its first tick (FallingBlockEntity.tick).
                        let air_ref = level
                            .spawn_falling_block(
                                &mut game.at(lp),
                                api_air,
                                [3.5, 70.0, 2.5],
                                [0.0; 3],
                                Falling::default(),
                            )
                            .unwrap()
                            .unwrap();
                        let air_key = falling_key(lp, air_ref.id().get()).unwrap();
                        assert_eq!(lp.common.lv.bodies.falling.get(air_key).unwrap().state, air);
                        game.tick_falling_body(lp, air_key).unwrap();
                        assert!(falling_row(lp, air_ref.id().get()).is_none());

                        // No 1,024 per-level quota.
                        for i in 0..1030 {
                            let spawned = game
                                .level_spawn_falling_block(
                                    lp,
                                    level,
                                    sand,
                                    [0.5 + f64::from((i % 16) as u8), 70.0, 0.5],
                                    [0.0; 3],
                                    Falling::default(),
                                )
                                .unwrap();
                            assert!(spawned.is_some(), "falling block {i} should spawn");
                        }
                        assert!(falling_count(lp) >= 1030);

                        // Stale handles and non-finite coordinates or velocity leave no new entity.
                        let count = falling_count(lp);
                        let stale = LevelRef::new(WorldEpoch::new(0), lp.common.lv.dim().key());
                        assert_eq!(
                            stale.spawn_falling_block(
                                &mut game.at(lp),
                                api_sand,
                                [1.5, 70.0, 1.5],
                                [0.0; 3],
                                Falling::default(),
                            ),
                            Err(LevelWriteError::Stale)
                        );
                        for (pos, vel) in [
                            ([f64::NAN, 70.0, 1.5], [0.0; 3]),
                            ([1.5, f64::INFINITY, 1.5], [0.0; 3]),
                            ([1.5, 70.0, 1.5], [0.0, f64::NAN, 0.0]),
                            ([1.5, 70.0, 1.5], [f64::INFINITY, 0.0, 0.0]),
                        ] {
                            assert_eq!(
                                level.spawn_falling_block(
                                    &mut game.at(lp),
                                    api_sand,
                                    pos,
                                    vel,
                                    Falling::default()
                                ),
                                Ok(None),
                                "pos={pos:?} vel={vel:?}"
                            );
                        }
                        assert_eq!(falling_count(lp), count);
                    })
                });
                // Client side refuses statically: ClientGame has no level_spawn_falling_block.
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn fresh_fall_does_not_require_summon_bounds_or_a_loaded_chunk() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::fresh_fall_does_not_require_summon_bounds_or_a_loaded_chunk",
            || {
                use super::super::native_entity_refs::tests::{
                    collect_game_all_entities, collect_game_entities_in,
                };
                use mod_api::{EntityUuid, Falling};

                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.with_turn(|game, lp| {
                        game.server
                            .session
                            .0
                            .install_fixture_root(&lp.lv.save.0.root);
                        game.set_root_dim(lp, Dim::Nether).unwrap();
                        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                        let sand = (&game.at_ref(lp) as &dyn mod_api::Host)
                            .block_state_id("minecraft:sand")
                            .unwrap();
                        assert!(lp.common.lv.world.chunks.is_empty());

                        let unloaded = [1000.5, 70.0, 0.5];
                        let unloaded_chunk = (1000 >> 4, 0);
                        assert!(!lp.common.lv.world.loaded(1000, 0));
                        let hidden = level
                            .spawn_falling_block(
                                &mut game.at(lp),
                                sand,
                                unloaded,
                                [0.0; 3],
                                Falling::default(),
                            )
                            .unwrap()
                            .unwrap();
                        // The returned handle stays valid while the section is hidden, and
                        // does not force-load the column.
                        assert_eq!(game.entity_position(lp, hidden), Some(unloaded));
                        let hidden_uuid = EntityUuid(game.entity_uuid(lp, hidden).unwrap());
                        assert!(!lp.common.lv.world.loaded(1000, 0));

                        // Hidden sections are excluded from level lookup, spatial queries,
                        // ray traces, tracking, and ticking.
                        assert_eq!(game.entity(lp, hidden.id().get()), None);
                        assert_eq!(
                            game.level_entity_by_uuid(
                                lp,
                                game.native_current_level(lp).unwrap(),
                                hidden_uuid
                            ),
                            None
                        );
                        assert!(
                            !collect_game_all_entities(game, lp, level)
                                .unwrap()
                                .contains(&hidden)
                        );
                        assert!(
                            collect_game_entities_in(
                                game,
                                lp,
                                level,
                                [999.0, 69.0, -1.0],
                                [1002.0, 72.0, 2.0]
                            )
                            .unwrap()
                            .is_empty()
                        );
                        assert!(
                            game.level_ray_trace_entities(
                                lp,
                                level,
                                [998.0, 70.5, 0.5],
                                [1003.0, 70.5, 0.5],
                                0.0,
                                None,
                            )
                            .unwrap()
                            .is_empty()
                        );
                        let row = |id: u32| {
                            sunrise_sim::lan::track::TrackKey::Entity(
                                sunrise_sim::lan::track::TrackTag { id },
                            )
                        };
                        let tracked = game
                            .with_lan_live(lp, |_, keys| keys.to_vec())
                            .expect("a hub at rest");
                        assert!(!tracked.contains(&row(hidden.id().get())));
                        game.tick_mobs(lp).unwrap();
                        let (fall, _) = falling_row(lp, hidden.id().get()).unwrap();
                        assert_eq!(
                            fall.age, 0,
                            "an admitted entity in a non-ticking section does not tick"
                        );

                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));

                        let above_summon_bounds = [0.5, 20_000_000.0, 0.5];
                        let high = level
                            .spawn_falling_block(
                                &mut game.at(lp),
                                sand,
                                above_summon_bounds,
                                [0.0; 3],
                                Falling::default(),
                            )
                            .unwrap()
                            .unwrap();
                        assert_eq!(game.entity_position(lp, high), Some(above_summon_bounds));
                        assert_eq!(game.entity(lp, high.id().get()), Some(high));

                        // Once the column becomes accessible, the same admitted entity is
                        // discoverable through every lookup, query, and tracking pass.
                        lp.common.lv.world.chunks.insert(
                            unloaded_chunk,
                            Arc::new(sunrise_level::chunk::Chunk::empty(
                                unloaded_chunk.0,
                                unloaded_chunk.1,
                            )),
                        );
                        assert_eq!(game.entity(lp, hidden.id().get()), Some(hidden));
                        assert_eq!(
                            game.level_entity_by_uuid(
                                lp,
                                game.native_current_level(lp).unwrap(),
                                hidden_uuid
                            ),
                            Some(hidden)
                        );
                        assert!(
                            collect_game_all_entities(game, lp, level)
                                .unwrap()
                                .contains(&hidden)
                        );
                        assert_eq!(
                            collect_game_entities_in(
                                game,
                                lp,
                                level,
                                [999.0, 69.0, -1.0],
                                [1002.0, 72.0, 2.0]
                            )
                            .unwrap(),
                            vec![hidden]
                        );
                        assert_eq!(
                            game.level_ray_trace_entities(
                                lp,
                                level,
                                [998.0, 70.5, 0.5],
                                [1003.0, 70.5, 0.5],
                                0.0,
                                None,
                            )
                            .unwrap()
                            .len(),
                            1
                        );
                        let tracked = game
                            .with_lan_live(lp, |_, keys| keys.to_vec())
                            .expect("a hub at rest");
                        assert!(tracked.contains(&row(hidden.id().get())));
                        assert!(tracked.contains(&row(high.id().get())));
                    })
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn fresh_fall_in_unloaded_column_persists_without_clobbering_disk_entities() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::fresh_fall_in_unloaded_column_persists_without_clobbering_disk_entities",
            || {
                use mod_api::Falling;
                use sunrise_core::nbt::Tag;
                use sunrise_level::world::PendingEntity;
                use sunrise_sim::save::SaveDir;

                let dir = tempfile::tempdir().unwrap();
                let unloaded_chunk = (1000 >> 4, 0);
                let unloaded_pos = [1000.5, 70.0, 0.5];
                let moved_pos = [1050.5, 70.0, 0.5];
                let discarded_pos = [1100.5, 70.0, 0.5];
                let moved_chunk = (1050 >> 4, 0);
                let discarded_chunk = (1100 >> 4, 0);
                let velocity = [0.125, -0.25, 0.0625];
                let existing_uuid = [11, 22, 33, 44];
                let existing_tag = Tag::Compound(
                    [
                        ("id".into(), Tag::String("minecraft:pig".into())),
                        ("UUID".into(), Tag::IntArray(existing_uuid.to_vec())),
                        (
                            "Pos".into(),
                            Tag::List(
                                [1002.5_f64, 64.0, 2.5]
                                    .map(|n| Tag::Double(n.to_bits()))
                                    .to_vec(),
                            ),
                        ),
                    ]
                    .into(),
                );

                let mut saved_fall_uuid = None;
                let mut saved_shape = None;
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        let shape = lp.lv.save.0.shape;
                        saved_shape = Some(shape);
                        lp.lv.save.0 = Arc::new(SaveDir::new(
                            dir.path().to_path_buf(),
                            shape,
                            Some(Default::default()),
                        ));
                        lp.lv
                            .save
                            .0
                            .save_entities(vec![(unloaded_chunk, vec![existing_tag.clone()])])
                            .unwrap();
                        assert!(lp.common.lv.world.chunks.is_empty());
                        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                        let sand = (&game.at_ref(lp) as &dyn mod_api::Host)
                            .block_state_id("minecraft:sand")
                            .unwrap();

                        let mut flags = Falling::default();
                        flags.drop_item = false;
                        flags.hurts = true;
                        let hidden = level
                            .spawn_falling_block(
                                &mut game.at(lp),
                                sand,
                                unloaded_pos,
                                velocity,
                                flags,
                            )
                            .unwrap()
                            .unwrap();
                        assert!(!lp.common.lv.world.loaded(1000, 0));

                        let discarded = level
                            .spawn_falling_block(
                                &mut game.at(lp),
                                sand,
                                discarded_pos,
                                [0.0; 3],
                                Falling::default(),
                            )
                            .unwrap()
                            .unwrap();
                        game.save_entities(lp, true).unwrap();
                        assert_eq!(
                            lp.common.lv.bodies.mobs.len(),
                            1,
                            "saving admitted the prior section records"
                        );
                        saved_fall_uuid = Some(sunrise_sim::lan::playerdata::uuid_ints(
                            game.entity_uuid(lp, hidden).unwrap(),
                        ));

                        // Hold the worker's first snapshots while both sections are still hidden.
                        let old = [unloaded_chunk, discarded_chunk].map(|key| {
                            let (read_gen, records) =
                                lp.lv.save.0.load_entities_with_gen(key.0, key.1).unwrap();
                            (key, read_gen, records)
                        });
                        assert_eq!(old[0].2.len(), 2);
                        assert_eq!(old[1].2.len(), 1);
                        assert!(game.entity_teleport_to(lp, hidden, moved_pos, None));
                        // Teleport follows /tp and can replace velocity; set the expected live
                        // motion through the same handle before saving the moved entity.
                        assert!(
                            hidden
                                .set_delta_movement(&mut game.at(lp), velocity)
                                .is_ok()
                        );
                        assert!(discarded.discard(&mut game.at(lp)));
                        game.save_entities(lp, false).unwrap();
                        lp.lv.save.0.flush().unwrap();

                        // Worker snapshots read before the second save must not re-admit
                        // the discarded block, move its neighbour back, or duplicate the pig.
                        for (key, read_gen, records) in old {
                            lp.common.lv.world.chunks.insert(
                                key,
                                Arc::new(sunrise_level::chunk::Chunk::empty(key.0, key.1)),
                            );
                            lp.common.lv.world.loaded_entities.push(
                                sunrise_level::world::LoadedEntityChunk {
                                    key,
                                    read_gen,
                                    entities: records
                                        .into_iter()
                                        .map(PendingEntity::from_disk_section)
                                        .collect(),
                                },
                            );
                        }
                        game.spawn_loaded_entities(lp);
                        game.native_removals_flush(lp);
                        assert_eq!(falling_count(lp), 1);
                        assert_eq!(game.entity_position(lp, hidden), Some(moved_pos));
                        assert_eq!(lp.common.lv.bodies.mobs.len(), 1);
                    })
                });

                // Reopen and admit the old columns first: neither may resurrect a fall.
                let reopened = SaveDir::new(dir.path().to_path_buf(), saved_shape.unwrap(), None);
                let records = [unloaded_chunk, discarded_chunk, moved_chunk]
                    .map(|key| (key, reopened.load_entities(key.0, key.1).unwrap()));
                assert_eq!(records.each_ref().map(|(_, tags)| tags.len()), [1, 0, 1]);
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        for (key, tags) in records {
                            lp.common.lv.world.chunks.insert(
                                key,
                                Arc::new(sunrise_level::chunk::Chunk::empty(key.0, key.1)),
                            );
                            lp.common.lv.world.queue_entity_nbt(key, tags);
                        }
                        game.spawn_loaded_entities(lp);
                        assert_eq!(lp.common.lv.bodies.mobs.len(), 1);
                        let mob_id = {
                            let lv = &lp.common.lv;
                            let (key, _) = lv.bodies.mobs.iter().next().unwrap();
                            lv.store.base(key).unwrap().id.get()
                        };
                        assert_eq!(game.uuid_for(lp, mob_id), existing_uuid);
                        assert_eq!(falling_count(lp), 1);
                        let sand = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:sand")
                            .unwrap();
                        let restored_id = {
                            let (_, restored, base) = falling_nth(lp, 0);
                            assert_eq!(restored.state, sand);
                            assert_eq!(
                                [base.position().x, base.position().y, base.position().z],
                                moved_pos
                            );
                            assert_eq!(
                                [base.velocity.x, base.velocity.y, base.velocity.z],
                                velocity
                            );
                            assert!(!restored.drop_item);
                            assert!(restored.damage.hurt_entities);
                            base.id.get()
                        };
                        assert_eq!(game.uuid_for(lp, restored_id), saved_fall_uuid.unwrap());
                    })
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn discarded_fresh_fall_is_not_reannounced_on_subsequent_join_flush() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::discarded_fresh_fall_is_not_reannounced_on_subsequent_join_flush",
            || {
                use mod_api::{
                    EntityJoinLevelEvent, EntityLeaveLevelEvent, Falling, Flow, Hooks, ServerHost,
                };

                struct Observer {
                    joins: Arc<Mutex<Vec<u32>>>,
                    leaves: Arc<Mutex<Vec<u32>>>,
                }
                #[mod_api::__subscriptions]
                impl Hooks for Observer {
                    fn entity_join_level(
                        &self,
                        _: &mut dyn ServerHost,
                        event: &mut EntityJoinLevelEvent<'_>,
                    ) -> Flow {
                        if event.kind == "minecraft:falling_block" {
                            self.joins.lock().unwrap().push(event.subject.id().get());
                        }
                        Flow::Continue
                    }
                    fn entity_leave_level(
                        &self,
                        _: mod_api::HostSide<'_>,
                        event: &mut EntityLeaveLevelEvent<'_>,
                    ) {
                        if event.kind == "minecraft:falling_block" {
                            self.leaves.lock().unwrap().push(event.entity);
                        }
                    }
                }

                let joins = Arc::new(Mutex::new(Vec::new()));
                let leaves = Arc::new(Mutex::new(Vec::new()));
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "falling-discard-no-rejoin",
                    Box::new(Observer {
                        joins: joins.clone(),
                        leaves: leaves.clone(),
                    }),
                )]
                .into();

                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        mod_platform::testing::with_mods(mods, || {
                            lp.common
                                .lv
                                .world
                                .chunks
                                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                            let sand = (&game.at_ref(lp) as &dyn mod_api::Host)
                                .block_state_id("minecraft:sand")
                                .unwrap();

                            let first = level
                                .spawn_falling_block(
                                    &mut game.at(lp),
                                    sand,
                                    [1.5, 70.0, 1.5],
                                    [0.0; 3],
                                    Falling::default(),
                                )
                                .unwrap()
                                .unwrap();
                            assert!(first.discard(&mut game.at(lp)));
                            // Deferred removal keeps the row in `the falling column` until the
                            // sweep; a join flush or another spawn before that sweep must
                            // never re-announce the discarded entity.
                            assert!(falling_row(lp, first.id().get()).is_some());
                            game.native_joins_flush(lp, false, 0);
                            let second = level
                                .spawn_falling_block(
                                    &mut game.at(lp),
                                    sand,
                                    [2.5, 70.0, 1.5],
                                    [0.0; 3],
                                    Falling::default(),
                                )
                                .unwrap()
                                .unwrap();
                            game.native_joins_flush(lp, false, 0);
                            game.native_joins_skip(lp);
                            game.native_leaves_flush(lp);

                            assert_eq!(
                                *joins.lock().unwrap(),
                                vec![first.id().get(), second.id().get()]
                            );
                            assert_eq!(*leaves.lock().unwrap(), vec![first.id().get()]);
                            assert_eq!(falling_count(lp), 1);
                            assert_eq!(falling_nth(lp, 0).2.id.get(), second.id().get());
                        });
                    })
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn parked_falling_spawn_uses_the_destination_journal() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::parked_falling_spawn_uses_the_destination_journal",
            || {
                use mod_api::{EntityJoinLevelEvent, Falling, Flow, Hooks, ServerHost};

                struct Listener(Arc<Mutex<Vec<String>>>);
                #[mod_api::__subscriptions]
                impl Hooks for Listener {
                    fn entity_join_level(
                        &self,
                        _: &mut dyn ServerHost,
                        event: &mut EntityJoinLevelEvent<'_>,
                    ) -> Flow {
                        if event.kind == "minecraft:falling_block" {
                            self.0.lock().unwrap().push(event.dimension.to_owned());
                        }
                        Flow::Continue
                    }
                }

                let heard = Arc::new(Mutex::new(Vec::new()));
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "parked-falling-join",
                    Box::new(Listener(heard.clone())),
                )]
                .into();
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        mod_platform::testing::with_mods(mods, || {
                            game.server
                                .session
                                .0
                                .install_fixture_root(&lp.lv.save.0.root);
                            let home = lp.common.lv.dim();
                            let level = game.level(lp, home.id()).unwrap();
                            let sand = (&game.at_ref(lp) as &dyn mod_api::Host)
                                .block_state_id("minecraft:sand")
                                .unwrap();
                            let at = [1.5, 70.0, 1.5];
                            game.storage_scope(lp, |game, lp, _| {
                                game.set_root_dim(lp, Dim::Nether).unwrap();
                                let pending = level
                                    .spawn_falling_block(
                                        &mut game.at(lp),
                                        sand,
                                        at,
                                        [0.0; 3],
                                        Falling::default(),
                                    )
                                    .unwrap()
                                    .unwrap();
                                assert_eq!(lp.common.lv.dim(), Dim::Nether);
                                assert_eq!(falling_count(lp), 0);
                                assert!(heard.lock().unwrap().is_empty());
                                game.set_root_dim(lp, home).unwrap();
                                assert_eq!(game.entity_position(lp, pending), Some(at));
                                ((), false)
                            });
                            assert_eq!(falling_count(lp), 0);
                            assert!(heard.lock().unwrap().is_empty());

                            game.set_root_dim(lp, Dim::Nether).unwrap();
                            let joined = game.storage_scope(lp, |game, lp, _| {
                                let joined = level
                                    .spawn_falling_block(
                                        &mut game.at(lp),
                                        sand,
                                        at,
                                        [0.0; 3],
                                        Falling::default(),
                                    )
                                    .unwrap()
                                    .unwrap();
                                assert_eq!(lp.common.lv.dim(), Dim::Nether);
                                assert_eq!(falling_count(lp), 0);
                                assert!(heard.lock().unwrap().is_empty());
                                (joined, true)
                            });
                            assert_eq!(*heard.lock().unwrap(), [home.id()]);
                            game.set_root_dim(lp, home).unwrap();
                            assert_eq!(game.entity_position(lp, joined), Some(at));
                            assert_eq!(falling_count(lp), 1);
                        });
                    })
                });
            },
        );
    }

    /// `EntityJoinLevelEvent.getEntity`: the join listener reads the joining entity through its
    /// own handle even where `Host::entity` cannot find it (a hidden section).
    #[test]
    #[ignore = "daily"]
    fn a_join_listener_reads_a_falling_block_entering_a_hidden_column_by_its_subject() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::a_join_listener_reads_a_falling_block_entering_a_hidden_column_by_its_subject",
            || {
                use mod_api::{EntityJoinLevelEvent, Falling, Flow, Hooks, Host, ServerHost};

                struct Listener(Arc<Mutex<Vec<(bool, Option<[f64; 3]>)>>>);
                #[mod_api::__subscriptions]
                impl Hooks for Listener {
                    fn entity_join_level(
                        &self,
                        host: &mut dyn ServerHost,
                        event: &mut EntityJoinLevelEvent<'_>,
                    ) -> Flow {
                        if event.kind == "minecraft:falling_block" {
                            let host: &dyn Host = host;
                            self.0.lock().unwrap().push((
                                host.entity(event.subject.id().get()).is_some(),
                                event.subject.position(host),
                            ));
                        }
                        Flow::Continue
                    }
                }

                let heard = Arc::new(Mutex::new(Vec::new()));
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "hidden-join-subject",
                    Box::new(Listener(heard.clone())),
                )]
                .into();
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        mod_platform::testing::with_mods(mods, || {
                            game.server
                                .session
                                .0
                                .install_fixture_root(&lp.lv.save.0.root);
                            let at = [1000.5, 70.0, 0.5];
                            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                            let sand = (&game.at_ref(lp) as &dyn mod_api::Host)
                                .block_state_id("minecraft:sand")
                                .unwrap();
                            level
                                .spawn_falling_block(
                                    &mut game.at(lp),
                                    sand,
                                    at,
                                    [0.0; 3],
                                    Falling::default(),
                                )
                                .unwrap()
                                .unwrap();
                        });
                    })
                });
                assert_eq!(*heard.lock().unwrap(), [(false, Some([1000.5, 70.0, 0.5]))]);
            },
        );
    }

    /// `PersistentEntitySectionManager.storeChunkSections`: a column whose old entity record
    /// cannot be read is left untouched, and the save says it was incomplete.
    #[test]
    #[ignore = "daily"]
    fn a_save_with_an_unreadable_old_entity_record_reports_the_incomplete_column() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::a_save_with_an_unreadable_old_entity_record_reports_the_incomplete_column",
            || {
                use mod_api::Falling;
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        let root = tempfile::tempdir().unwrap();
                        game.server.session.0.install_fixture_root(root.path());
                        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                        let sand = (&game.at_ref(lp) as &dyn mod_api::Host)
                            .block_state_id("minecraft:sand")
                            .unwrap();
                        // Column (62, 0), outside the kept terrain; its region file's entry for it
                        // holds a record that cannot be decoded.
                        let region = lp.lv.save.0.root.join("entities");
                        std::fs::create_dir_all(&region).unwrap();
                        // One sector at offset 2: a length, an unknown compression type, garbage.
                        let mut file = vec![0u8; 8192 + 4096];
                        file[120..124].copy_from_slice(&[0, 0, 2, 1]);
                        file[8192..8197].copy_from_slice(&[0, 0, 0, 64, 99]);
                        std::fs::write(region.join("r.1.0.mca"), file).unwrap();
                        level
                            .spawn_falling_block(
                                &mut game.at(lp),
                                sand,
                                [1000.5, 70.0, 0.5],
                                [0.0; 3],
                                Falling::default(),
                            )
                            .unwrap()
                            .unwrap();
                        let error = game.save_entities(lp, true).unwrap_err();
                        assert!(error.to_string().contains("1 column"), "{error}");
                        assert!(game.entity_save_complete(lp).is_err());
                    })
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn natural_falling_join_veto_runs_before_the_next_scheduled_tick() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::natural_falling_join_veto_runs_before_the_next_scheduled_tick",
            || {
                use mod_api::{BlockUpdateFlags, EntityJoinLevelEvent, Flow, Hooks, ServerHost};
                use sunrise_core::ticks::TickPriority;
                use sunrise_gameplay_common::game::GameGameExt1 as _;
                use sunrise_world::level::LevelAccess;

                const FIRST: BlockPos = BlockPos::new(1, 70, 1);
                const SECOND: BlockPos = BlockPos::new(3, 70, 1);
                struct Listener(Arc<Mutex<Vec<[f64; 3]>>>);
                #[mod_api::__subscriptions]
                impl Hooks for Listener {
                    fn entity_join_level(
                        &self,
                        host: &mut dyn ServerHost,
                        event: &mut EntityJoinLevelEvent<'_>,
                    ) -> Flow {
                        if event.kind != "minecraft:falling_block" {
                            return Flow::Continue;
                        }
                        self.0.lock().unwrap().push(event.pos);
                        let level = host.level(event.dimension).unwrap();
                        let stone = host.block_state_id("minecraft:stone").unwrap();
                        assert_eq!(
                            level.set_block(
                                host,
                                [SECOND.x, SECOND.y - 1, SECOND.z],
                                stone,
                                BlockUpdateFlags::NONE,
                            ),
                            Ok(true)
                        );
                        Flow::Cancel
                    }
                }

                let joins = Arc::new(Mutex::new(Vec::new()));
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "natural-falling-veto",
                    Box::new(Listener(joins.clone())),
                )]
                .into();
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        mod_platform::testing::with_mods(mods, || {
                            for x in -1..=1 {
                                for z in -1..=1 {
                                    let mut chunk = sunrise_level::chunk::Chunk::empty(x, z);
                                    chunk.lit = true;
                                    lp.common.lv.world.chunks.insert((x, z), Arc::new(chunk));
                                }
                            }
                            lp.lv.chunk_ticking.tickets.update(Some(
                                sunrise_sim::ticket_levels::Sources {
                                    forced: vec![(0, 0)],
                                    ..Default::default()
                                },
                            ));
                            let registry = game.pack.assets.registry;
                            let sand = registry.default_state("minecraft:sand").unwrap();
                            let air = registry.default_state("minecraft:air").unwrap();
                            let stone = registry.default_state("minecraft:stone").unwrap();
                            for pos in [FIRST, SECOND] {
                                lp.common.lv.world.set(pos.x, pos.y, pos.z, sand).unwrap();
                            }
                            game.with_level(lp, |b, level, ticks| {
                                ticks
                                    .add_chunk(
                                        FIRST.chunk(),
                                        Default::default(),
                                        Default::default(),
                                    )
                                    .unwrap();
                                for (pos, priority) in
                                    [(FIRST, TickPriority::High), (SECOND, TickPriority::Normal)]
                                {
                                    ticks.schedule_block(
                                        level.game_time(),
                                        pos,
                                        b.block(sand),
                                        0,
                                        priority,
                                    );
                                }
                            });

                            game.tick_scheduled(lp).unwrap();
                            assert_eq!(lp.common.lv.world.block(FIRST.x, FIRST.y, FIRST.z), air);
                            assert_eq!(
                                lp.common.lv.world.block(SECOND.x, SECOND.y, SECOND.z),
                                sand
                            );
                            assert_eq!(
                                lp.common.lv.world.block(SECOND.x, SECOND.y - 1, SECOND.z),
                                stone
                            );
                            assert_eq!(falling_count(lp), 0);
                            game.native_joins_flush(lp, false, 0);
                            assert_eq!(*joins.lock().unwrap(), [[1.5, 70.0, 1.5]]);
                        });
                    })
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn toss_listener_gets_the_falling_join_veto_before_its_spawn_returns() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::toss_listener_gets_the_falling_join_veto_before_its_spawn_returns",
            || {
                use mod_api::{
                    EntityJoinLevelEvent, Falling, Flow, Hooks, ItemTossEvent, ServerHost,
                };

                struct Listener(Arc<Mutex<Vec<&'static str>>>);
                #[mod_api::__subscriptions]
                impl Hooks for Listener {
                    fn item_toss(&self, host: &mut dyn ServerHost, _: &mut ItemTossEvent) -> Flow {
                        let level = host.level("minecraft:overworld").unwrap();
                        let sand = host.block_state_id("minecraft:sand").unwrap();
                        assert_eq!(
                            level.spawn_falling_block(
                                host,
                                sand,
                                [1.5, 70.0, 1.5],
                                [0.0; 3],
                                Falling::default()
                            ),
                            Ok(None)
                        );
                        self.0.lock().unwrap().push("spawn returned");
                        Flow::Continue
                    }
                    fn entity_join_level(
                        &self,
                        _: &mut dyn ServerHost,
                        event: &mut EntityJoinLevelEvent<'_>,
                    ) -> Flow {
                        match event.kind {
                            "minecraft:falling_block" => {
                                self.0.lock().unwrap().push("falling join");
                                Flow::Cancel
                            }
                            "minecraft:item" => {
                                self.0.lock().unwrap().push("item join");
                                Flow::Continue
                            }
                            _ => Flow::Continue,
                        }
                    }
                }

                let order = Arc::new(Mutex::new(Vec::new()));
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "toss-falling-veto",
                    Box::new(Listener(order.clone())),
                )]
                .into();
                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        mod_platform::testing::with_mods(mods, || {
                            let item = sunrise_items::items::ItemStack::new("minecraft:dirt", 1);
                            let tossed = game.toss_item(lp, item, [0.5, 70.0, 0.5], [0.0; 3], None);
                            assert!(tossed.is_some());
                            assert_eq!(falling_count(lp), 0);
                            game.native_joins_flush(lp, false, 0);
                            assert_eq!(
                                *order.lock().unwrap(),
                                ["falling join", "spawn returned", "item join"]
                            );
                        });
                    })
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn level_spawn_falling_block_joins_cancel_and_roll_back_in_transactions() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_falling::tests::level_spawn_falling_block_joins_cancel_and_roll_back_in_transactions",
            || {
                use mod_api::{
                    EntityConstructingEvent, EntityJoinLevelEvent, Falling, Flow, Holder, HostSide,
                    ServerHost,
                };
                use std::sync::atomic::{AtomicBool, Ordering};

                struct Listener {
                    heard: Arc<Mutex<Vec<String>>>,
                    cancel: Arc<AtomicBool>,
                }
                #[mod_api::__subscriptions]
                impl mod_api::Hooks for Listener {
                    fn entity_constructing(
                        &self,
                        _: HostSide<'_>,
                        event: &mut EntityConstructingEvent,
                    ) {
                        if let Holder::Entity(_) = event.holder {
                            self.heard
                                .lock()
                                .unwrap()
                                .push(format!("construct {}", event.kind));
                        }
                    }
                    fn entity_join_level(
                        &self,
                        _: &mut dyn ServerHost,
                        event: &mut EntityJoinLevelEvent<'_>,
                    ) -> Flow {
                        self.heard
                            .lock()
                            .unwrap()
                            .push(format!("join {} {}", event.kind, event.loaded_from_disk));
                        if self.cancel.load(Ordering::Relaxed) {
                            Flow::Cancel
                        } else {
                            Flow::Continue
                        }
                    }
                }

                let heard = Arc::new(Mutex::new(Vec::new()));
                let cancel = Arc::new(AtomicBool::new(false));
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "falling-listener",
                    Box::new(Listener {
                        heard: heard.clone(),
                        cancel: cancel.clone(),
                    }),
                )]
                .into();

                super::super::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        mod_platform::testing::with_mods(mods, || {
                            lp.common
                                .lv
                                .world
                                .chunks
                                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                            let sand = game
                                .pack
                                .assets
                                .registry
                                .default_state("minecraft:sand")
                                .unwrap();

                            // Normal spawn runs construct + join and keeps the falling block.
                            let kept = game
                                .level_spawn_falling_block(
                                    lp,
                                    level,
                                    sand,
                                    [1.5, 70.0, 1.5],
                                    [0.0; 3],
                                    Falling::default(),
                                )
                                .unwrap()
                                .unwrap();
                            assert!(falling_row(lp, kept.id().get()).is_some());
                            game.native_joins_flush(lp, false, 0);
                            assert_eq!(
                                *heard.lock().unwrap(),
                                [
                                    "construct minecraft:falling_block",
                                    "join minecraft:falling_block false",
                                ]
                            );
                            heard.lock().unwrap().clear();

                            // Cancelled join removes the falling block and returns Ok(None).
                            cancel.store(true, Ordering::Relaxed);
                            let count = falling_count(lp);
                            assert_eq!(
                                game.level_spawn_falling_block(
                                    lp,
                                    level,
                                    sand,
                                    [2.5, 70.0, 1.5],
                                    [0.0; 3],
                                    Falling::default(),
                                ),
                                Ok(None)
                            );
                            assert_eq!(falling_count(lp), count);
                            assert_eq!(
                                *heard.lock().unwrap(),
                                [
                                    "construct minecraft:falling_block",
                                    "join minecraft:falling_block false",
                                ]
                            );
                            heard.lock().unwrap().clear();
                            cancel.store(false, Ordering::Relaxed);

                            // Aborted transaction removes the falling block and never announces join.
                            let aborted = game.storage_scope(lp, |game, lp, _| {
                                let aborted = game
                                    .level_spawn_falling_block(
                                        lp,
                                        level,
                                        sand,
                                        [3.5, 70.0, 1.5],
                                        [0.0; 3],
                                        Falling::default(),
                                    )
                                    .unwrap()
                                    .unwrap();
                                assert!(falling_row(lp, aborted.id().get()).is_some());
                                assert_eq!(
                                    *heard.lock().unwrap(),
                                    ["construct minecraft:falling_block"]
                                );
                                (aborted, false)
                            });
                            assert!(falling_row(lp, aborted.id().get()).is_none());
                            assert_eq!(
                                *heard.lock().unwrap(),
                                ["construct minecraft:falling_block"]
                            );
                            heard.lock().unwrap().clear();

                            // Committed transaction announces join at commit and keeps the falling block.
                            let committed = game.storage_scope(lp, |game, lp, _| {
                                let committed = game
                                    .level_spawn_falling_block(
                                        lp,
                                        level,
                                        sand,
                                        [4.5, 70.0, 1.5],
                                        [0.0; 3],
                                        Falling::default(),
                                    )
                                    .unwrap()
                                    .unwrap();
                                assert_eq!(
                                    *heard.lock().unwrap(),
                                    ["construct minecraft:falling_block"]
                                );
                                (committed, true)
                            });
                            assert!(falling_row(lp, committed.id().get()).is_some());
                            assert_eq!(
                                *heard.lock().unwrap(),
                                [
                                    "construct minecraft:falling_block",
                                    "join minecraft:falling_block false",
                                ]
                            );
                        });
                    })
                });
            },
        );
    }
}
