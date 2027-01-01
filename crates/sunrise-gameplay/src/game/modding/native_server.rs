#[cfg(any(test, feature = "test-support"))]
pub mod fake_action_tests {
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;

    #[cfg(test)]
    use sunrise_gameplay_common::game::native_server::fake_action_tests::on_top;

    #[cfg(test)]
    use mod_api::{ActionOutcome, ActionRefused, FakeEffect, PlayerAction};

    use mod_api::PlayerRef;

    #[cfg(test)]
    use mod_api::Hand;

    use sunrise_items::items::ItemStack;

    /// A server with a real guest (uuid 1) and a fake (uuid 2) standing at (0.5, 64, 0.5) on
    /// a stone floor, holding `item`, in game mode `mode`: the fake's handle and both conns.
    pub fn fake(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        item: Option<&str>,
        mode: i32,
    ) -> (PlayerRef, u32, u32) {
        crate::game::server_side::bossbars::audience_tests::add_real_and_fake(game, lp);
        game.options.dedicated = Some(Vec::new());
        for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let mut chunk = sunrise_level::chunk::Chunk::empty(x, z);
            chunk.lit = true;
            lp.common
                .lv
                .world
                .chunks
                .insert((x, z), std::sync::Arc::new(chunk));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -3..=3 {
            for z in -3..=3 {
                lp.common.lv.world.set(x, 63, z, stone).unwrap();
            }
        }
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        let player = game.fake_player(lp, level, 2, "fake").unwrap();
        let mode = sunrise_core::game_mode::GameMode::from_id(mode).unwrap();
        let host = game.server.lan.as_ref().unwrap();
        let conn = |uuid| {
            host.hub
                .guests
                .iter()
                .find(|g| g.uuid == uuid)
                .unwrap()
                .conn
        };
        let (fake, real) = (conn(2), conn(1));
        let keys: Vec<_> = host.hub.guests.iter().map(|g| g.player).collect();
        for key in keys {
            let record = game
                .server
                .players
                .get_mut(key)
                .expect("a listed guest has a record at rest");
            let mut modes = record.mode_parts();
            modes.set_mode(mode);
            modes.abilities.update_for_mode(mode.id());
            record.body_parts().body.set_position([0.5, 64.0, 0.5]);
            let record = record.parts();
            let slot = *record.selected;
            record.items.inventory[slot] = item.map(|i| ItemStack::new(i, 1));
        }
        (player, fake, real)
    }
    /// `edit` on the body of every guest at rest.
    #[cfg(test)]
    pub(in crate::game) fn each_body(
        game: &mut crate::game::ServerGame<'_>,
        mut edit: impl FnMut(&mut sunrise_sim::lan::BodyParts<'_>),
    ) {
        let host = game.server.lan.as_ref().unwrap();
        let keys: Vec<_> = host.hub.guests.iter().map(|g| g.player).collect();
        for key in keys {
            edit(&mut game.server.players.get_mut(key).unwrap().body_parts());
        }
    }
    pub fn place(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: &str,
    ) {
        // `name[key=value,...]`, as a command writes a state.
        let (name, props) = state.split_once('[').unwrap_or((state, "]"));
        let properties = props
            .trim_end_matches(']')
            .split(',')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        let state = sunrise_world::chunk::BlockState {
            name: name.into(),
            properties,
        };
        let id = game.pack.assets.registry.resolve(&state).unwrap();
        lp.common.lv.world.set(pos[0], pos[1], pos[2], id).unwrap();
    }
    pub fn held(game: &crate::game::ServerGame<'_>, uuid: u128) -> Option<ItemStack> {
        let host = game.server.lan.as_ref().unwrap();
        let g = host.hub.guests.iter().find(|g| g.uuid == uuid).unwrap();
        let record = game
            .server
            .players
            .get(g.player)
            .expect("a listed guest has a record at rest")
            .view();
        record.items.inventory[record.selected].clone()
    }
    /// A mob of `species` at `at`, entity id `id`, and its handle.
    fn spawn_mob(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        species: &str,
        id: u32,
        at: [f64; 3],
    ) -> mod_api::EntityRef {
        let kind = game.res.mob_types().get(species).unwrap().clone();
        let [x, y, z] = at;
        let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            sunrise_core::geometry::Vec3::new(x, y, z),
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        let key = game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
        game.server_entity_ref(lp, key).unwrap()
    }
    /// A wandering trader at `at`, entity id `id`, and its handle.
    pub fn trader(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: [f64; 3],
    ) -> mod_api::EntityRef {
        spawn_mob(game, lp, "minecraft:wandering_trader", id, at)
    }
    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_fake_uses_items_through_the_players_own_path() {
        use crate::game::native_entity_refs::tests::with_game;
        // A log on stone: placed, one used up.
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, Some("minecraft:oak_log"), 0);
                assert_eq!(
                    game.player_perform_action(lp, player, on_top([1, 63, 0])),
                    Ok(ActionOutcome::Consumed)
                );
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let log = game.level_block_property(lp, level, [1, 64, 0], "axis");
                assert_eq!(log, Some("y"), "placed on a top face, standing");
                assert_eq!(held(game, 2), None);
            });
        });
        // A bucket clicked on a block passes, as vanilla's does (BucketItem has no useOn), and
        // empties when used, by its ray from the eyes (looking straight down here).
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, Some("minecraft:water_bucket"), 0);
                each_body(game, |body| *body.pitch = 90.0);
                assert_eq!(
                    game.player_perform_action(lp, player, on_top([1, 63, 0])),
                    Ok(ActionOutcome::Passed)
                );
                let water = PlayerAction::UseItem { hand: Hand::Main };
                assert_eq!(
                    game.player_perform_action(lp, player, water),
                    Ok(ActionOutcome::Consumed)
                );
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert_eq!(
                    game.level_block(lp, level, [0, 64, 0])
                        .and_then(mod_api::__private::block_key_id),
                    Some("minecraft:water")
                );
                assert_eq!(
                    held(game, 2).map(|s| s.item.to_string()).as_deref(),
                    Some("minecraft:bucket")
                );
            });
        });
        // A pearl thrown into the air: one used up.
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, Some("minecraft:ender_pearl"), 0);
                let pearl = PlayerAction::UseItem { hand: Hand::Main };
                assert_eq!(
                    game.player_perform_action(lp, player, pearl),
                    Ok(ActionOutcome::Consumed)
                );
                assert_eq!(held(game, 2), None);
            });
        });
    }
    /// A zombie standing at `at`, entity id `id`, and its handle.
    pub fn zombie(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: [f64; 3],
    ) -> mod_api::EntityRef {
        spawn_mob(game, lp, "minecraft:zombie", id, at)
    }
    #[cfg(test)]
    pub(in crate::game) fn health(
        _game: &crate::game::ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> f32 {
        crate::game::native_mob_refs::mob_read_row(lp, id)
            .unwrap()
            .synced
            .health()
    }
    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_fake_attacks_through_the_players_own_path() {
        use crate::game::native_entity_refs::tests::with_game;
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, fake_conn, _) = fake(game, lp, None, 0);
                each_body(game, |body| *body.yaw = -90.0);
                // A fist does 1 (the attack damage attribute's base), scaled by the attack strength
                // of a player that hasn't waited (`getAttackStrengthScale(0.5)`: 0.5 of a 5-tick
                // delay, 0.1, so 0.2 + 0.1² × 0.8 = 0.208), then by a zombie's 2 armour
                // (`CombatRules.getDamageAfterAbsorb`: 1 - (2 - 0.208 / 2) / 25).
                let near = zombie(game, lp, 5000, [2.0, 64.0, 0.5]);
                let full = health(game, lp, 5000);
                assert_eq!(
                    game.player_perform_action(lp, player, PlayerAction::Attack { target: near }),
                    Ok(ActionOutcome::Consumed)
                );
                let dealt = 0.208f32 * (1.0 - (2.0 - 0.208 / 2.0) / 25.0);
                assert!((full - health(game, lp, 5000) - dealt).abs() < 1e-4);
                // No mob takes the fake as the player to answer.
                let bound = sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
                    &lp.common.lv.store,
                    5000,
                )
                .and_then(|key| lp.common.lv.bodies.living(key)?.selected)
                .and_then(|inc| {
                    game.server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guests
                        .by_incarnation(inc)
                        .map(|g| g.conn)
                });
                assert_ne!(bound, Some(fake_conn));
                assert_eq!(bound, None);
                // Ten blocks off is past the attack range; the fake itself isn't a target, nor is
                // an id no entity has.
                let far = zombie(game, lp, 5001, [10.5, 64.0, 0.5]);
                assert_eq!(
                    game.player_perform_action(lp, player, PlayerAction::Attack { target: far }),
                    Err(ActionRefused::OutOfReach)
                );
                assert_eq!(health(game, lp, 5001), full);
                assert_eq!(
                    game.player_perform_action(
                        lp,
                        player,
                        PlayerAction::Attack {
                            target: game.server_player_body(lp, player).unwrap().entity()
                        }
                    ),
                    Err(ActionRefused::InvalidTarget)
                );
                let nobody = mod_api::EntityRef::new(
                    game.native_lifecycle.epoch().unwrap(),
                    mod_api::EntityId::new(6000).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    game.player_perform_action(lp, player, PlayerAction::Attack { target: nobody }),
                    Err(ActionRefused::InvalidTarget)
                );
            });
        });
    }
    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_fake_breaks_blocks_at_once_by_the_game_modes_rules() {
        use crate::game::native_entity_refs::tests::with_game;
        let level_block = |game: &mut crate::game::ServerGame<'_>,
                           lp: &mut crate::game::server_side::ServerTurn,
                           pos| {
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            game.level_block(lp, level, pos)
        };
        // Survival, bare-handed: stone breaks at once, with no digging time.
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, None, 0);
                let pos = [1, 63, 0];
                assert_eq!(
                    game.player_perform_action(lp, player, PlayerAction::BreakBlock { pos }),
                    Ok(ActionOutcome::Consumed)
                );
                assert_eq!(
                    level_block(game, lp, pos).and_then(mod_api::__private::block_key_id),
                    Some("minecraft:air")
                );
                // Air breaks nothing; bedrock, which no digging breaks (destroy time -1), stays;
                // ten blocks off is out of reach.
                assert_eq!(
                    game.player_perform_action(lp, player, PlayerAction::BreakBlock { pos }),
                    Ok(ActionOutcome::Passed)
                );
                place(game, lp, [-1, 63, 0], "minecraft:bedrock");
                assert_eq!(
                    game.player_perform_action(
                        lp,
                        player,
                        PlayerAction::BreakBlock { pos: [-1, 63, 0] }
                    ),
                    Ok(ActionOutcome::Passed)
                );
                assert_eq!(
                    level_block(game, lp, [-1, 63, 0]).and_then(mod_api::__private::block_key_id),
                    Some("minecraft:bedrock")
                );
                place(game, lp, [3, 64, 3], "minecraft:stone");
                each_body(game, |body| body.body.set_position([-6.5, 64.0, -6.5]));
                assert_eq!(
                    game.player_perform_action(
                        lp,
                        player,
                        PlayerAction::BreakBlock { pos: [3, 64, 3] }
                    ),
                    Err(ActionRefused::OutOfReach)
                );
            });
        });
        // Creative breaks what survival can't dig.
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, None, 1);
                place(game, lp, [1, 63, 0], "minecraft:bedrock");
                assert_eq!(
                    game.player_perform_action(
                        lp,
                        player,
                        PlayerAction::BreakBlock { pos: [1, 63, 0] }
                    ),
                    Ok(ActionOutcome::Consumed)
                );
                assert_eq!(
                    level_block(game, lp, [1, 63, 0]).and_then(mod_api::__private::block_key_id),
                    Some("minecraft:air")
                );
            });
        });
        // Adventure mode can't break a block (blockActionRestricted), and a sword in creative
        // breaks nothing (canDestroyBlock).
        for (mode, item) in [(2, None), (1, Some("minecraft:iron_sword"))] {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let (player, ..) = fake(game, lp, item, mode);
                    let pos = [1, 63, 0];
                    assert_eq!(
                        game.player_perform_action(lp, player, PlayerAction::BreakBlock { pos }),
                        Ok(ActionOutcome::Passed),
                        "game mode {mode}, holding {item:?}"
                    );
                    assert_eq!(
                        level_block(game, lp, pos).and_then(mod_api::__private::block_key_id),
                        Some("minecraft:stone")
                    );
                });
            });
        }
    }
    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_fakes_effects_are_stopped_where_they_start() {
        use crate::game::native_entity_refs::tests::with_game;
        // A chest's menu (Game::open_menu).
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, None, 0);
                place(game, lp, [1, 64, 0], "minecraft:chest");
                assert_eq!(
                    game.player_perform_action(lp, player, on_top([1, 64, 0])),
                    Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
                );
            });
        });
        // A bed (Game::try_sleep).
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, None, 0);
                place(
                    game,
                    lp,
                    [1, 64, 0],
                    "minecraft:red_bed[facing=north,part=foot]",
                );
                place(
                    game,
                    lp,
                    [1, 64, -1],
                    "minecraft:red_bed[facing=north,part=head]",
                );
                assert_eq!(
                    game.player_perform_action(lp, player, on_top([1, 64, 0])),
                    Ok(ActionOutcome::EffectBlocked(FakeEffect::Sleep))
                );
            });
        });
        // A spectator's chest, the menu that bypasses Game::open_menu (spectator_open_menu).
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, None, 3);
                place(game, lp, [1, 64, 0], "minecraft:chest");
                assert_eq!(
                    game.player_perform_action(lp, player, on_top([1, 64, 0])),
                    Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
                );
            });
        });
        // A sign placed opens no editor (open_sign_editor), but the sign is placed.
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (player, ..) = fake(game, lp, Some("minecraft:oak_sign"), 0);
                assert_eq!(
                    game.player_perform_action(lp, player, on_top([1, 63, 0])),
                    Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
                );
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert_eq!(
                    game.level_block(lp, level, [1, 64, 0])
                        .and_then(mod_api::__private::block_key_id),
                    Some("minecraft:oak_sign")
                );
            });
        });
        // Boarding (native_may_board, every boarding path's gate): refused for the fake only.
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (_, fake_conn, real_conn) = fake(game, lp, None, 0);
                assert_eq!(
                    game.as_player(lp, fake_conn, |g, lp| g.native_may_board(lp, 99)),
                    Some(false)
                );
                assert_eq!(
                    game.as_player(lp, real_conn, |g, lp| g.native_may_board(lp, 99)),
                    Some(true)
                );
            });
        });
    }
}
