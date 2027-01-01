#![cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
pub(crate) mod tests {
    use std::ops::ControlFlow;
    use sunrise_gameplay_common::game::api_values::TryIntoApi;
    use {
        crate::game::native_state_shapes::*,
        sunrise_gameplay_common::game::native_state_shapes::BlockShapeKind,
    };

    fn admit_stand(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        at: sunrise_core::geometry::Vec3,
        marker: bool,
    ) -> sunrise_sim::store::key::EntityKey {
        let mut stand = sunrise_sim::entities::ArmorStand::new(at, 0.0);
        stand.marker = marker;
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mod_api::__private::entity_types::ARMOR_STAND,
            [0, 0, 0, id as i32],
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        game.admit_new_armor_stand(lp, base, sunrise_sim::store::cold::ColdBase::new(), stand)
    }

    /// `BlockState.getVisualShape`: nothing for glass, iron bars and powder snow, a full
    /// block for soul sand and mud, the outline for a snow layer and a fence, the collision
    /// shape for any other block.
    #[test]
    #[ignore = "daily"]
    fn visual_shape_follows_vanilla_overrides() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, "minecraft:overworld").unwrap();
                for (block, expected) in [
                    ("minecraft:glass", Vec::new()),
                    ("minecraft:iron_bars", Vec::new()),
                    ("minecraft:powder_snow", Vec::new()),
                    ("minecraft:soul_sand", vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]),
                    ("minecraft:mud", vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]),
                    ("minecraft:snow", vec![[0.0, 0.0, 0.0, 1.0, 0.125, 1.0]]),
                    (
                        "minecraft:oak_fence",
                        vec![[0.375, 0.0, 0.375, 0.625, 1.0, 0.625]],
                    ),
                    ("minecraft:stone_slab", vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]),
                ] {
                    let state = game.pack.assets.registry.default_state(block).unwrap();
                    let mut boxes = Vec::new();
                    assert_eq!(
                        level.visit_block_shape(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            state.try_into_api().unwrap(),
                            [0, 64, 0],
                            BlockShapeKind::Visual,
                            &mut |bounds| {
                                boxes.push(bounds);
                                ControlFlow::Continue(())
                            }
                        ),
                        Some(ControlFlow::Continue(())),
                        "{block}"
                    );
                    assert_eq!(boxes, expected, "{block}");
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn supplied_shape_state_does_not_replace_world_state() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let pos = [0, 64, 0];
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                let slab = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone_slab")
                    .unwrap();
                let before = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                assert_ne!(before, stone);
                for kind in [BlockShapeKind::Outline, BlockShapeKind::Collision] {
                    for (state, expected) in [
                        (stone, vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]),
                        (slab, vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]),
                        (before, Vec::new()),
                    ] {
                        let mut boxes = Vec::new();
                        assert_eq!(
                            level.visit_block_shape(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                },
                                state.try_into_api().unwrap(),
                                pos,
                                kind,
                                &mut |bounds| {
                                    boxes.push(bounds);
                                    ControlFlow::Continue(())
                                }
                            ),
                            Some(ControlFlow::Continue(()))
                        );
                        assert_eq!(boxes, expected);
                    }
                }
                assert_eq!(lp.common.lv.world.block(pos[0], pos[1], pos[2]), before);
            });
        });
    }

    /// `CollisionGetter.isUnobstructed(state, pos, CollisionContext.empty())`: a standing armor
    /// stand blocks a full block, does not block a slab whose top is below the stand's feet, a
    /// marker stand blocks nothing, and a state with no collision shape is never obstructed. A
    /// parked level is read, a stale handle is `Err(Stale)` and a client is `Err(Unavailable)`.
    /// Runs in its own process: `with_game` publishes process-wide game tables.
    #[test]
    #[ignore = "daily"]
    fn is_unobstructed_tests_the_supplied_states_shape_against_building_entities() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::is_unobstructed_tests_the_supplied_states_shape_against_building_entities",
            is_unobstructed_tests_the_supplied_states_shape_isolated,
        );
    }

    fn is_unobstructed_tests_the_supplied_states_shape_isolated() {
        use mod_api::LevelReadError;
        use sunrise_core::geometry::Vec3;
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let pos = [0, 64, 0];
                let state = |name: &str| {
                    let id = game.pack.assets.registry.default_state(name).unwrap();
                    id.try_into_api().unwrap()
                };
                let (stone, slab, air) = (
                    state("minecraft:stone"),
                    state("minecraft:stone_slab"),
                    state("minecraft:air"),
                );
                for state in [stone, slab, air] {
                    assert_eq!(
                        level.is_unobstructed(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            pos,
                            state
                        ),
                        Ok(true)
                    );
                }
                // Feet at y 64.6: above the slab's top (64.5), inside the full block.
                admit_stand(game, lp, 9101, Vec3::new(0.5, 64.6, 0.5), false);
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        stone
                    ),
                    Ok(false)
                );
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        slab
                    ),
                    Ok(true)
                );
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        air
                    ),
                    Ok(true)
                );
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [4, 64, 0],
                        stone
                    ),
                    Ok(true)
                );
                // Feet at y 64.4: inside the slab's shape too.
                lp.common.lv.bodies.armor_stands = Default::default();
                admit_stand(game, lp, 9102, Vec3::new(0.5, 64.4, 0.5), false);
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        slab
                    ),
                    Ok(false)
                );
                // `Entity.blocksBuilding` is false for a marker armor stand.
                lp.common.lv.bodies.armor_stands = Default::default();
                admit_stand(game, lp, 9103, Vec3::new(0.5, 64.4, 0.5), true);
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        stone
                    ),
                    Ok(true)
                );
                lp.common.lv.bodies.armor_stands = Default::default();

                let stale = mod_api::LevelRef::new(
                    mod_api::WorldEpoch::new(level.epoch().get() + 1),
                    level.dimension(),
                );
                assert_eq!(
                    stale.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        stone
                    ),
                    Err(LevelReadError::Stale)
                );
                // The Overworld stays readable while parked, its blockers with it.
                admit_stand(game, lp, 9104, Vec3::new(0.5, 64.6, 0.5), false);
                game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                    .unwrap();
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        stone
                    ),
                    Ok(false)
                );
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [4, 64, 0],
                        stone
                    ),
                    Ok(true)
                );
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        stone
                    ),
                    Err(LevelReadError::Unavailable)
                );
            });
        });
    }

    /// `ServerPlayer.die` leaves the player in the level: its body blocks building until
    /// `LivingEntity.tickDeath` removes it at death tick 20 (`EntityGetter.isUnobstructed`
    /// skips only removed entities and spectators).
    /// Runs in its own process: `with_game` publishes process-wide game tables.
    #[test]
    #[ignore = "daily"]
    fn is_unobstructed_counts_a_dead_guest_until_its_body_is_removed() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::is_unobstructed_counts_a_dead_guest_until_its_body_is_removed",
            is_unobstructed_counts_a_dead_guest_isolated,
        );
    }

    fn is_unobstructed_counts_a_dead_guest_isolated() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let pos = [0, 64, 0];
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        stone
                    ),
                    Ok(true)
                );
                sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                fn set(game: &mut sunrise_gameplay::game::ServerGame<'_>, death_time: u32) {
                    let key = game
                        .server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| {
                            guest.dimension =
                                sunrise_gameplay_common::game::Dim::Overworld.id().into();
                            guest.loaded = true;
                            guest.player
                        });
                    let mut body = game.server.players.get_mut(key).unwrap().body_parts();
                    body.body.set_position([0.5, 64.0, 0.5]);
                    body.body.set_health(0.0);
                    body.death.dead = true;
                    body.death.death_time = death_time;
                }
                for death_time in [0, 19] {
                    set(game, death_time);
                    assert_eq!(
                        level.is_unobstructed(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            pos,
                            stone
                        ),
                        Ok(false),
                        "death tick {death_time}"
                    );
                }
                set(game, 20);
                assert_eq!(
                    level.is_unobstructed(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        pos,
                        stone
                    ),
                    Ok(true)
                );
            });
        });
    }

    /// A mob's button press and lever pull run the vanilla activation, and the prediction matches it.
    /// Runs in its own process: `with_game` publishes process-wide game tables.
    #[test]
    #[ignore = "daily"]
    fn a_mob_presses_and_pulls_with_vanilla_activation_and_the_power_is_predicted() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_mob_presses_and_pulls_with_vanilla_activation_and_the_power_is_predicted",
            a_mob_uses_switches_isolated,
        );
    }

    fn a_mob_uses_switches_isolated() {
        use mod_api::{BlockUpdateFlags, LevelReadError, LevelWriteError, SpawnReason};
        use sunrise_gameplay::game::server_side::{ServerAt, ServerAtRef};
        sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let registry = game.pack.assets.registry;
                let state = |name: &str, props: &[(&str, &str)]| {
                    props.iter().fold(
                        registry.default_state(name).unwrap(),
                        |state, &(key, value)| {
                            sunrise_gameplay_common::game::native_hooks::property_change(
                                registry, state, key, value,
                            )
                            .unwrap_or(state)
                        },
                    )
                };
                let wall = [("face", "wall"), ("facing", "west")];
                let (button, lever) = (
                    state("minecraft:stone_button", &wall),
                    state("minecraft:lever", &wall),
                );
                let stone = state("minecraft:stone", &[]);
                let door =
                    |half| state("minecraft:iron_door", &[("half", half), ("facing", "west")]);
                let (switch, support, lower) = ([0, 65, 0], [1, 65, 0], [2, 64, 0]);
                let upper = [2, 65, 0];
                let layout = [
                    ([2, 63, 0], stone),
                    (support, stone),
                    (switch, button),
                    (lower, door("lower")),
                    (upper, door("upper")),
                ];
                for (pos, placed) in layout {
                    let placed = placed.try_into_api().unwrap();
                    level
                        .set_block(
                            &mut ServerAt { g: game, lp },
                            pos,
                            placed,
                            BlockUpdateFlags::KNOWN_SHAPE,
                        )
                        .unwrap();
                }
                let flag = |game: &sunrise_gameplay::game::ServerGame<'_>,
                            lp: &sunrise_gameplay::game::server_side::ServerTurn,
                            pos: [i32; 3],
                            key: &str| {
                    let id = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                    game.pack.assets.registry.state(id).unwrap().properties[key] == "true"
                };
                let predict =
                    |game: &sunrise_gameplay::game::ServerGame<'_>,
                     lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                        level.switch_would_power(&ServerAtRef { g: game, lp }, switch, lower)
                    };
                let pig = level
                    .spawn_mob(
                        &mut ServerAt { g: game, lp },
                        "minecraft:pig",
                        [0.5, 64.0, 2.5],
                        SpawnReason::Command,
                    )
                    .unwrap();

                assert_eq!(predict(game, lp), Ok(true));
                assert!(!flag(game, lp, switch, "powered") && !flag(game, lp, lower, "open"));
                assert_eq!(
                    level.press_button(&mut ServerAt { g: game, lp }, switch, Some(pig)),
                    Ok(true)
                );
                assert!(flag(game, lp, switch, "powered"));
                assert!(flag(game, lp, lower, "open") && flag(game, lp, upper, "open"));
                let at = sunrise_core::position::BlockPos::new(switch[0], switch[1], switch[2]);
                let block = game.common.res.behaviours().table.block(button);
                assert!(lp.common.lv.block_ticks.has_block_tick(at, block));
                assert_eq!(
                    level.press_button(&mut ServerAt { g: game, lp }, switch, Some(pig)),
                    Ok(false)
                );
                assert_eq!(
                    level.pull_lever(&mut ServerAt { g: game, lp }, switch, Some(pig)),
                    Ok(false)
                );
                assert!(level.block_tick(&mut ServerAt { g: game, lp }, switch));
                assert!(!flag(game, lp, switch, "powered") && !flag(game, lp, lower, "open"));

                level
                    .set_block(
                        &mut ServerAt { g: game, lp },
                        switch,
                        lever.try_into_api().unwrap(),
                        BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
                    )
                    .unwrap();
                for on in [true, false] {
                    assert_eq!(predict(game, lp), Ok(on));
                    assert_eq!(
                        level.pull_lever(&mut ServerAt { g: game, lp }, switch, None),
                        Ok(true)
                    );
                    assert_eq!(flag(game, lp, switch, "powered"), on);
                    assert_eq!(flag(game, lp, lower, "open"), on);
                }

                let gone = level
                    .spawn_mob(
                        &mut ServerAt { g: game, lp },
                        "minecraft:pig",
                        [0.5, 64.0, 3.5],
                        SpawnReason::Command,
                    )
                    .unwrap();
                assert!(game.entity_discard(lp, gone));
                assert_eq!(
                    level.pull_lever(&mut ServerAt { g: game, lp }, switch, Some(gone)),
                    Ok(false)
                );
                assert!(!flag(game, lp, switch, "powered"));

                let far = [1_000_000, 64, 1_000_000];
                assert_eq!(
                    level.pull_lever(&mut ServerAt { g: game, lp }, far, None),
                    Ok(false)
                );
                assert_eq!(
                    level.switch_would_power(&ServerAtRef { g: game, lp: &*lp }, switch, far),
                    Err(LevelReadError::Unavailable)
                );
                assert_eq!(
                    level.switch_would_power(&ServerAtRef { g: game, lp: &*lp }, support, lower),
                    Ok(false)
                );
                let stale = mod_api::LevelRef::new(
                    mod_api::WorldEpoch::new(level.epoch().get() + 1),
                    level.dimension(),
                );
                assert_eq!(
                    stale.pull_lever(&mut ServerAt { g: game, lp }, switch, None),
                    Err(LevelWriteError::Stale)
                );
                assert_eq!(
                    stale.switch_would_power(&ServerAtRef { g: game, lp: &*lp }, switch, lower),
                    Err(LevelReadError::Stale)
                );
            });
        });
    }

    /// A proposed state's collision boxes answer for the entity, and a refusal is never an empty shape.
    /// Runs in its own process: `with_game` publishes process-wide game tables.
    #[test]
    #[ignore = "daily"]
    fn a_proposed_states_collision_answers_the_entity_and_reports_errors() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_proposed_states_collision_answers_the_entity_and_reports_errors",
            proposed_state_collision_isolated,
        );
    }

    fn proposed_state_collision_isolated() {
        use mod_api::{CollisionContext, LevelReadError, SpawnReason};
        use sunrise_gameplay::game::server_side::{ServerAt, ServerAtRef};
        sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let pig = level
                    .spawn_mob(
                        &mut ServerAt { g: game, lp },
                        "minecraft:pig",
                        [0.5, 64.0, 0.5],
                        SpawnReason::Command,
                    )
                    .unwrap();
                let scaffolding = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:scaffolding")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                let shape = |game: &sunrise_gameplay::game::ServerGame<'_>,
                             lp: &sunrise_gameplay::game::server_side::ServerTurn,
                             level: mod_api::LevelRef,
                             pos: [i32; 3],
                             context: CollisionContext| {
                    let mut boxes = Vec::new();
                    level
                        .visit_state_collision(
                            &ServerAtRef { g: game, lp },
                            scaffolding,
                            pos,
                            context,
                            &mut |bounds| {
                                boxes.push(bounds);
                                ControlFlow::Continue(())
                            },
                        )
                        .map(|_| boxes)
                };
                let entity = CollisionContext::Entity(pig);
                let stood_on = shape(game, lp, level, [0, 64, 0], CollisionContext::Empty).unwrap();
                assert!(!stood_on.is_empty());
                assert_eq!(shape(game, lp, level, [0, 64, 0], entity), Ok(Vec::new()));
                assert_eq!(shape(game, lp, level, [0, 63, 0], entity), Ok(stood_on));
                assert_eq!(
                    lp.common.lv.world.block(0, 64, 0),
                    game.pack
                        .assets
                        .registry
                        .default_state("minecraft:air")
                        .unwrap()
                );
                let mut visits = 0;
                assert_eq!(
                    level.visit_state_collision(
                        &ServerAtRef { g: game, lp: &*lp },
                        scaffolding,
                        [0, 64, 0],
                        CollisionContext::Empty,
                        &mut |_| {
                            visits += 1;
                            ControlFlow::Break(())
                        },
                    ),
                    Ok(ControlFlow::Break(()))
                );
                assert_eq!(visits, 1);

                for pos in [[1_000_000, 64, 1_000_000], [0, 100_000, 0]] {
                    assert_eq!(
                        shape(game, lp, level, pos, entity),
                        Err(LevelReadError::Unavailable)
                    );
                }
                let stale = mod_api::LevelRef::new(
                    mod_api::WorldEpoch::new(level.epoch().get() + 1),
                    level.dimension(),
                );
                assert_eq!(
                    shape(game, lp, stale, [0, 64, 0], entity),
                    Err(LevelReadError::Stale)
                );
                assert!(game.entity_discard(lp, pig));
                assert_eq!(
                    shape(game, lp, level, [0, 64, 0], entity),
                    Err(LevelReadError::Stale)
                );
            });
        });
    }

    /// Puts a wall lever at `[0, 65, 0]` on stone at `[1, 65, 0]`; returns the lever position.
    fn place_wall_lever(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        level: mod_api::LevelRef,
    ) -> [i32; 3] {
        use mod_api::BlockUpdateFlags;
        use sunrise_gameplay::game::server_side::ServerAt;
        let registry = game.pack.assets.registry;
        let lever = [("face", "wall"), ("facing", "west")].iter().fold(
            registry.default_state("minecraft:lever").unwrap(),
            |state, &(key, value)| {
                sunrise_gameplay_common::game::native_hooks::property_change(
                    registry, state, key, value,
                )
                .unwrap_or(state)
            },
        );
        let stone = registry.default_state("minecraft:stone").unwrap();
        for (pos, placed) in [([1, 65, 0], stone), ([0, 65, 0], lever)] {
            level
                .set_block(
                    &mut ServerAt { g: game, lp },
                    pos,
                    placed.try_into_api().unwrap(),
                    BlockUpdateFlags::KNOWN_SHAPE,
                )
                .unwrap();
        }
        [0, 65, 0]
    }

    fn lever_powered(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> bool {
        let id = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        game.pack.assets.registry.state(id).unwrap().properties["powered"] == "true"
    }

    /// A switch use inside any open or suspended transaction is refused before it writes, whatever it holds.
    #[test]
    #[ignore = "daily"]
    fn a_switch_use_inside_a_transaction_is_refused_before_it_writes() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_switch_use_inside_a_transaction_is_refused_before_it_writes",
            switch_in_transaction_isolated,
        );
    }

    fn switch_in_transaction_isolated() {
        use mod_api::{HostTransaction, LevelWriteError, ServerHost, TransactionError};
        use sunrise_gameplay::game::server_side::ServerAt;
        sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let lever = place_wall_lever(game, lp, level);
                let held: Result<(), TransactionError<()>> = (&mut ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, _| {
                        assert_eq!(
                            level.pull_lever(host, lever, None),
                            Err(LevelWriteError::Unsettled)
                        );
                        Err(())
                    });
                assert_eq!(held, Err(TransactionError::Aborted(())));
                assert!(!lever_powered(game, lp, lever));
                // A frame moved aside by a suspension still holds state a listener could reach.
                game.common.transactions.frames.push(Box::default());
                let parked = game.common.transactions.suspend();
                assert!(game.common.transactions.is_empty());
                assert_eq!(
                    level.pull_lever(&mut ServerAt { g: game, lp }, lever, None),
                    Err(LevelWriteError::Unsettled)
                );
                assert!(!lever_powered(game, lp, lever));
                game.common.transactions.resume(parked);
                game.common.transactions.frames.pop();
                assert_eq!(
                    level.pull_lever(&mut ServerAt { g: game, lp }, lever, None),
                    Ok(true)
                );
                assert!(lever_powered(game, lp, lever));
            });
        });
    }

    /// A dead LAN guest is no actor: the switch is left as it was, not flipped with its event dropped.
    #[test]
    #[ignore = "daily"]
    fn a_dead_guest_cannot_use_a_switch() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_dead_guest_cannot_use_a_switch",
            dead_guest_switch_isolated,
        );
    }

    fn dead_guest_switch_isolated() {
        use sunrise_gameplay::game::server_side::ServerAt;
        use sunrise_gameplay_common::game::SideGame as _;
        sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let lever = place_wall_lever(game, lp, level);
                let guest = sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                let actor = guest.body(&game.at_ref(lp)).unwrap().entity();
                let set_dead = |game: &mut sunrise_gameplay::game::ServerGame<'_>, dead: bool| {
                    let key = game
                        .server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| {
                            guest.dimension =
                                sunrise_gameplay_common::game::Dim::Overworld.id().into();
                            guest.loaded = true;
                            guest.player
                        });
                    let mut body = game.server.players.get_mut(key).unwrap().body_parts();
                    body.body.set_position([0.5, 65.0, 0.5]);
                    body.body.set_health(if dead { 0.0 } else { 20.0 });
                    body.death.dead = dead;
                };
                set_dead(game, true);
                assert_eq!(
                    level.pull_lever(&mut ServerAt { g: game, lp }, lever, Some(actor)),
                    Ok(false)
                );
                assert!(!lever_powered(game, lp, lever));
                set_dead(game, false);
                assert_eq!(
                    level.pull_lever(&mut ServerAt { g: game, lp }, lever, Some(actor)),
                    Ok(true)
                );
                assert!(lever_powered(game, lp, lever));
            });
        });
    }

    /// A collision query names the entity in the requested level, not in the one installed.
    #[test]
    #[ignore = "daily"]
    fn a_state_collision_resolves_the_entity_in_the_requested_level() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_state_collision_resolves_the_entity_in_the_requested_level",
            collision_entity_level_isolated,
        );
    }

    fn collision_entity_level_isolated() {
        use mod_api::{CollisionContext, LevelReadError, SpawnReason};
        use sunrise_gameplay::game::server_side::{ServerAt, ServerAtRef};
        use sunrise_gameplay_common::game::{Dim, SideGame as _};
        sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let overworld = game.level(lp, "minecraft:overworld").unwrap();
                let overworld_pig = overworld
                    .spawn_mob(
                        &mut ServerAt { g: game, lp },
                        "minecraft:pig",
                        [0.5, 64.0, 0.5],
                        SpawnReason::Command,
                    )
                    .unwrap();
                let marker = overworld
                    .summon(
                        &mut ServerAt { g: game, lp },
                        "minecraft:marker",
                        [0.5, 64.0, 0.5],
                        Default::default(),
                    )
                    .unwrap()
                    .expect("the marker joins");
                let scaffolding = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:scaffolding")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                let shape = |game: &sunrise_gameplay::game::ServerGame<'_>,
                             lp: &sunrise_gameplay::game::server_side::ServerTurn,
                             level: mod_api::LevelRef,
                             entity: mod_api::EntityRef| {
                    level.visit_state_collision(
                        &ServerAtRef { g: game, lp },
                        scaffolding,
                        [0, 64, 0],
                        CollisionContext::Entity(entity),
                        &mut |_| ControlFlow::Continue(()),
                    )
                };
                assert_eq!(
                    shape(game, lp, overworld, overworld_pig),
                    Ok(ControlFlow::Continue(()))
                );
                game.set_root_dim(lp, Dim::Nether).unwrap();
                let nether = game.level(lp, "minecraft:the_nether").unwrap();
                sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                let nether_pig = nether
                    .spawn_mob(
                        &mut ServerAt { g: game, lp },
                        "minecraft:pig",
                        [0.5, 64.0, 0.5],
                        SpawnReason::Command,
                    )
                    .unwrap();
                assert_eq!(
                    shape(game, lp, nether, nether_pig),
                    Ok(ControlFlow::Continue(()))
                );
                // A live mob of a parked level answers from that level's own body.
                assert_eq!(
                    shape(game, lp, overworld, overworld_pig),
                    Ok(ControlFlow::Continue(()))
                );
                // An entity with no body of its own is read at its position, parked or not.
                assert_eq!(
                    shape(game, lp, overworld, marker),
                    Ok(ControlFlow::Continue(()))
                );
                // The installed level's mob supplies no facts to another level.
                assert_eq!(
                    shape(game, lp, overworld, nether_pig),
                    Err(LevelReadError::Unavailable)
                );
                assert_eq!(
                    shape(game, lp, nether, overworld_pig),
                    Err(LevelReadError::Unavailable)
                );
                // A player is server-wide, so only the level it is in may name it.
                let guest = sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                let guest_ref = guest.body(&game.at_ref(lp)).unwrap().entity();
                let key = game
                    .server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| {
                        guest.dimension = Dim::Nether.id().into();
                        guest.loaded = true;
                        guest.player
                    });
                let mut body = game.server.players.get_mut(key).unwrap().body_parts();
                body.body.set_position([0.5, 64.0, 0.5]);
                assert_eq!(
                    shape(game, lp, overworld, guest_ref),
                    Err(LevelReadError::Unavailable)
                );
                assert_eq!(
                    shape(game, lp, nether, guest_ref),
                    Ok(ControlFlow::Continue(()))
                );
            });
        });
    }

    /// A handle to the local player from before a same-level respawn is stale, not the new body.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_state_collision_refuses_the_local_player_handle_from_before_a_respawn() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_state_collision_refuses_the_local_player_handle_from_before_a_respawn",
            collision_respawned_player_isolated,
        );
    }

    #[cfg(feature = "client")]
    fn collision_respawned_player_isolated() {
        use mod_api::{CollisionContext, LevelReadError};
        use sunrise_client_gameplay::game::client_side::{
            ClientAtRef,
            native_client_session::tests::{
                local_player_handle, logged_client, respawn_logged_client,
            },
        };
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let scaffolding = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:scaffolding")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                let before = local_player_handle(game);
                respawn_logged_client(game);
                let after = local_player_handle(game);
                assert_ne!(before, after, "the respawn mints a new serial");
                let shape = |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                             lp: &sunrise_client_gameplay::game::ClientTurn,
                             entity| {
                    level.visit_state_collision(
                        &ClientAtRef { g: game, lp },
                        scaffolding,
                        [0, 64, 0],
                        CollisionContext::Entity(entity),
                        &mut |_| ControlFlow::Continue(()),
                    )
                };
                assert_eq!(shape(game, lp, before), Err(LevelReadError::Stale));
                assert_ne!(shape(game, lp, after), Err(LevelReadError::Stale));
            });
        });
    }

    /// A handle to an entity whose wire id was reused is stale, not the entity now holding the id.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_state_collision_refuses_a_handle_whose_wire_id_was_reused() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_state_collision_refuses_a_handle_whose_wire_id_was_reused",
            collision_reused_wire_isolated,
        );
    }

    #[cfg(feature = "client")]
    fn collision_reused_wire_isolated() {
        use mod_api::{CollisionContext, LevelReadError};
        use sunrise_client_gameplay::game::client_side::{
            ClientAtRef,
            native_client_session::tests::{logged_client, replica_handle},
        };
        use sunrise_protocol::packets::play::{self, Clientbound as C};
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let scaffolding = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:scaffolding")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                let kind = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:item")
                    .unwrap();
                let add = |uuid| {
                    C::AddEntity(play::AddEntity {
                        id: 31,
                        uuid,
                        kind,
                        position: [0.5, 64.0, 0.5],
                        velocity: [0.0; 3],
                        yaw: 0,
                        pitch: 0,
                        head_yaw: 0,
                        data: 0,
                    })
                };
                game.handle_packet(lp, add(31)).unwrap();
                let old = replica_handle(game, 31);
                game.handle_packet(
                    lp,
                    C::RemoveEntities(play::RemoveEntities { ids: vec![31] }),
                )
                .unwrap();
                game.handle_packet(lp, add(32)).unwrap();
                let new = replica_handle(game, 31);
                assert_ne!(old, new, "the reused id mints a new serial");
                let shape = |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                             lp: &sunrise_client_gameplay::game::ClientTurn,
                             entity| {
                    level.visit_state_collision(
                        &ClientAtRef { g: game, lp },
                        scaffolding,
                        [0, 64, 0],
                        CollisionContext::Entity(entity),
                        &mut |_| ControlFlow::Continue(()),
                    )
                };
                assert_eq!(shape(game, lp, old), Err(LevelReadError::Stale));
                assert_ne!(shape(game, lp, new), Err(LevelReadError::Stale));
            });
        });
    }

    /// A listener that discards the actor between the switch and its event does not lose the event.
    #[test]
    #[ignore = "daily"]
    fn a_switch_event_is_delivered_after_a_listener_discards_the_actor() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_switch_event_is_delivered_after_a_listener_discards_the_actor",
            switch_event_after_discard_isolated,
        );
    }

    fn switch_event_after_discard_isolated() {
        use mod_api::{BlockUpdateFlags, EntityRef, SpawnReason};
        use std::sync::{Arc, Mutex};
        use sunrise_gameplay::game::server_side::ServerAt;
        #[derive(Default)]
        struct Listener {
            heard: Mutex<Vec<(String, Option<u32>)>>,
            actor: Mutex<Option<EntityRef>>,
        }
        struct Discarder(Arc<Listener>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Discarder {
            fn vanilla_game_event(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::VanillaGameEventEvent<'_>,
            ) -> mod_api::Flow {
                self.0
                    .heard
                    .lock()
                    .unwrap()
                    .push((event.event.to_owned(), event.cause));
                if event.event == "minecraft:block_open"
                    && let Some(actor) = self.0.actor.lock().unwrap().take()
                {
                    assert!(actor.discard(host));
                }
                mod_api::Flow::Continue
            }
        }
        let listener = Arc::new(Listener::default());
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "discarder",
                Box::new(Discarder(listener.clone())),
            )]
            .into(),
            || {
                sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
                    game.with_turn(|game, lp| {
                        let level = game.level(lp, "minecraft:overworld").unwrap();
                        let registry = game.pack.assets.registry;
                        let state = |name: &str, props: &[(&str, &str)]| {
                            props.iter().fold(
                                registry.default_state(name).unwrap(),
                                |state, &(key, value)| {
                                    sunrise_gameplay_common::game::native_hooks::property_change(
                                        registry, state, key, value,
                                    )
                                    .unwrap_or(state)
                                },
                            )
                        };
                        let door = |half| {
                            state("minecraft:iron_door", &[("half", half), ("facing", "west")])
                        };
                        let stone = state("minecraft:stone", &[]);
                        let lever =
                            state("minecraft:lever", &[("face", "wall"), ("facing", "west")]);
                        let switch = [0, 65, 0];
                        for (pos, placed) in [
                            ([2, 63, 0], stone),
                            ([1, 65, 0], stone),
                            (switch, lever),
                            ([2, 64, 0], door("lower")),
                            ([2, 65, 0], door("upper")),
                        ] {
                            level
                                .set_block(
                                    &mut ServerAt { g: game, lp },
                                    pos,
                                    placed.try_into_api().unwrap(),
                                    BlockUpdateFlags::KNOWN_SHAPE,
                                )
                                .unwrap();
                        }
                        let pig = level
                            .spawn_mob(
                                &mut ServerAt { g: game, lp },
                                "minecraft:pig",
                                [0.5, 64.0, 2.5],
                                SpawnReason::Command,
                            )
                            .unwrap();
                        *listener.actor.lock().unwrap() = Some(pig);
                        listener.heard.lock().unwrap().clear();
                        assert_eq!(
                            level.pull_lever(&mut ServerAt { g: game, lp }, switch, Some(pig)),
                            Ok(true)
                        );
                        let heard = listener.heard.lock().unwrap().clone();
                        let at = |name: &str| heard.iter().position(|(event, _)| event == name);
                        let (open, activate) =
                            (at("minecraft:block_open"), at("minecraft:block_activate"));
                        assert!(open.is_some(), "the door opened: {heard:?}");
                        assert!(
                            listener.actor.lock().unwrap().is_none(),
                            "the listener discarded the actor"
                        );
                        assert!(
                            open < activate,
                            "the activation follows the opening: {heard:?}"
                        );
                        assert_eq!(heard[activate.unwrap()].1, Some(pig.id().get()));
                    });
                });
            },
        );
    }

    /// A listener that removes the fake player behind a switch use does not turn the use's event into the caller's.
    #[test]
    #[ignore = "daily"]
    fn a_switch_event_keeps_its_fake_player_after_a_listener_removes_it() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_switch_event_keeps_its_fake_player_after_a_listener_removes_it",
            switch_event_after_fake_removed_isolated,
        );
    }

    fn switch_event_after_fake_removed_isolated() {
        use mod_api::PlayerRef;
        use std::sync::{Arc, Mutex};
        use sunrise_gameplay::game::server_side::ServerAt;
        use sunrise_gameplay_common::game::SideGame as _;
        #[derive(Default)]
        struct Listener {
            heard: Mutex<Vec<(String, Option<u32>)>>,
            fake: Mutex<Option<PlayerRef>>,
        }
        struct Remover(Arc<Listener>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Remover {
            fn vanilla_game_event(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::VanillaGameEventEvent<'_>,
            ) -> mod_api::Flow {
                self.0
                    .heard
                    .lock()
                    .unwrap()
                    .push((event.event.to_owned(), event.cause));
                if event.event == "minecraft:block_open"
                    && let Some(fake) = self.0.fake.lock().unwrap().take()
                {
                    assert!(fake.remove_fake(host));
                }
                mod_api::Flow::Continue
            }
        }
        let listener = Arc::new(Listener::default());
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "remover",
                Box::new(Remover(listener.clone())),
            )]
            .into(),
            || {
                sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
                    game.with_turn(|game, lp| {
                        let level = game.level(lp, "minecraft:overworld").unwrap();
                        let (lever, _) = place_door_lever(game, lp, level);
                        sunrise_gameplay::game::native_guest_turn_tests::open_fixture_hub(game, lp);
                        let fake = game.fake_player(lp, level, 4242, "switcher").unwrap();
                        let actor = fake.body(&game.at_ref(lp)).unwrap().entity();
                        *listener.fake.lock().unwrap() = Some(fake);
                        listener.heard.lock().unwrap().clear();
                        assert_eq!(
                            level.pull_lever(&mut ServerAt { g: game, lp }, lever, Some(actor)),
                            Ok(true)
                        );
                        let heard = listener.heard.lock().unwrap().clone();
                        assert!(
                            listener.fake.lock().unwrap().is_none(),
                            "the listener removed the fake: {heard:?}"
                        );
                        let activate = heard
                            .iter()
                            .find(|(event, _)| event == "minecraft:block_activate")
                            .unwrap_or_else(|| panic!("the activation was heard: {heard:?}"));
                        assert_eq!(activate.1, Some(actor.id().get()));
                    });
                });
            },
        );
    }

    /// A listener that drains the shared level event queue while the switch's effects flush does not take the use's event with it.
    #[test]
    #[ignore = "daily"]
    fn a_switch_event_survives_a_listener_that_drains_the_event_queue() {
        sunrise_gameplay_common::game::in_own_process(
            "game::native_state_shapes::tests::a_switch_event_survives_a_listener_that_drains_the_event_queue",
            switch_event_after_drain_isolated,
        );
    }

    fn switch_event_after_drain_isolated() {
        use mod_api::{BlockUpdateFlags, SpawnReason};
        use std::sync::{Arc, Mutex};
        use sunrise_gameplay::game::server_side::ServerAt;
        #[derive(Default)]
        struct Listener {
            heard: Mutex<Vec<(String, Option<u32>)>>,
            level: Mutex<Option<(mod_api::LevelRef, mod_api::BlockState)>>,
            actor: Mutex<Option<mod_api::EntityRef>>,
            drained: Mutex<u32>,
        }
        struct Drainer(Arc<Listener>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Drainer {
            fn vanilla_game_event(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::VanillaGameEventEvent<'_>,
            ) -> mod_api::Flow {
                self.0
                    .heard
                    .lock()
                    .unwrap()
                    .push((event.event.to_owned(), event.cause));
                if event.event == "minecraft:block_open"
                    && let Some(actor) = self.0.actor.lock().unwrap().take()
                {
                    assert!(actor.discard(host));
                }
                mod_api::Flow::Continue
            }
            fn entity_join_level(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::EntityJoinLevelEvent<'_>,
            ) -> mod_api::Flow {
                if event.kind == "minecraft:item"
                    && let Some((level, stone)) = *self.0.level.lock().unwrap()
                {
                    *self.0.drained.lock().unwrap() += 1;
                    let _ = level.set_block(host, [3, 63, 3], stone, BlockUpdateFlags::KNOWN_SHAPE);
                }
                mod_api::Flow::Continue
            }
        }
        let listener = Arc::new(Listener::default());
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "drainer",
                Box::new(Drainer(listener.clone())),
            )]
            .into(),
            || {
                sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
                    game.with_turn(|game, lp| {
                        let level = game.level(lp, "minecraft:overworld").unwrap();
                        let (lever, _) = place_door_lever(game, lp, level);
                        let pig = level
                            .spawn_mob(
                                &mut ServerAt { g: game, lp },
                                "minecraft:pig",
                                [0.5, 64.0, 2.5],
                                SpawnReason::Command,
                            )
                            .unwrap();
                        // A drop waiting to be flushed when the use's effects are.
                        game.server.spill.0.spawns.push(
                            sunrise_gameplay_common::game::spill_common::Spawn {
                                random: None,
                                stack: sunrise_items::items::ItemStack::new("minecraft:dirt", 1),
                                pos: [0.5, 66.0, 0.5],
                                motion: None,
                                delay: 10,
                            },
                        );
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap()
                            .try_into_api()
                            .unwrap();
                        *listener.level.lock().unwrap() = Some((level, stone));
                        *listener.actor.lock().unwrap() = Some(pig);
                        listener.heard.lock().unwrap().clear();
                        assert_eq!(
                            level.pull_lever(&mut ServerAt { g: game, lp }, lever, Some(pig)),
                            Ok(true)
                        );
                        assert_eq!(*listener.drained.lock().unwrap(), 1, "the drop joined");
                        assert!(
                            listener.actor.lock().unwrap().is_none(),
                            "the actor was discarded"
                        );
                        let heard = listener.heard.lock().unwrap().clone();
                        let activate = heard
                            .iter()
                            .find(|(event, _)| event == "minecraft:block_activate")
                            .unwrap_or_else(|| panic!("the activation was heard: {heard:?}"));
                        assert_eq!(activate.1, Some(pig.id().get()));
                    });
                });
            },
        );
    }

    /// A lever with an iron door it opens, as the discard test lays them out.
    fn place_door_lever(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        level: mod_api::LevelRef,
    ) -> ([i32; 3], [i32; 3]) {
        use mod_api::BlockUpdateFlags;
        use sunrise_gameplay::game::server_side::ServerAt;
        let registry = game.pack.assets.registry;
        let state = |name: &str, props: &[(&str, &str)]| {
            props.iter().fold(
                registry.default_state(name).unwrap(),
                |state, &(key, value)| {
                    sunrise_gameplay_common::game::native_hooks::property_change(
                        registry, state, key, value,
                    )
                    .unwrap_or(state)
                },
            )
        };
        let door = |half| state("minecraft:iron_door", &[("half", half), ("facing", "west")]);
        let stone = state("minecraft:stone", &[]);
        let lever = state("minecraft:lever", &[("face", "wall"), ("facing", "west")]);
        let switch = [0, 65, 0];
        for (pos, placed) in [
            ([2, 63, 0], stone),
            ([1, 65, 0], stone),
            (switch, lever),
            ([2, 64, 0], door("lower")),
            ([2, 65, 0], door("upper")),
        ] {
            level
                .set_block(
                    &mut ServerAt { g: game, lp },
                    pos,
                    placed.try_into_api().unwrap(),
                    BlockUpdateFlags::KNOWN_SHAPE,
                )
                .unwrap();
        }
        (switch, [2, 64, 0])
    }
}
