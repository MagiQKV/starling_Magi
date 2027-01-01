#![cfg(any(test, feature = "parity-fixtures"))]
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_sim::store::key::EntityKey;
#[cfg(test)]
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    occupant::ServerOccupant,
};

#[cfg(test)]
#[path = "minecarts/hit.rs"]
pub(crate) mod hit;
#[cfg(test)]
#[path = "minecarts/lifetime_tests.rs"]
pub(crate) mod lifetime_tests;

#[cfg(test)]
#[path = "minecarts/minecart_tnt_tests.rs"]
pub(crate) mod minecart_tnt_tests;

#[cfg(test)]
#[path = "minecarts/tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

#[cfg(test)]
fn mounted_on(lp: &ServerTurn, rider: EntityKey) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .riding()
        .vehicle_of(ServerOccupant::Entity(rider))?
        .entity_key()
}

#[cfg(test)]
fn position_of(lp: &ServerTurn, id: u32) -> Vec3 {
    lp.common
        .lv
        .store
        .base(entity_key(lp, id).unwrap())
        .unwrap()
        .position()
}

#[cfg(test)]
fn base_at(id: u32, kind: mod_api::EntityTypeKey, at: Vec3, velocity: Vec3) -> EntityBase {
    let mut base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    base.velocity = velocity;
    base
}

#[cfg(test)]
pub(crate) fn tick_all_carts(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
) {
    let keys: Vec<EntityKey> = lp
        .common
        .lv
        .bodies
        .carts
        .iter()
        .map(|(key, _)| key)
        .collect();
    for key in keys {
        game.tick_cart_body(lp, key).unwrap();
    }
}

pub(crate) fn set_velocity(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    key: EntityKey,
    velocity: Vec3,
) {
    let id = lp.common.lv.store.base(key).unwrap().id.get();
    let entity = game.entity(lp, id).unwrap();
    let _ = entity.set_delta_movement(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        [velocity.x, velocity.y, velocity.z],
    );
}

pub(crate) fn set_position(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    key: EntityKey,
    to: Vec3,
) {
    let id = lp.common.lv.store.base(key).unwrap().id.get();
    let entity = game.entity(lp, id).unwrap();
    game.entity_set_pos(lp, entity, [to.x, to.y, to.z]).unwrap();
}

#[cfg(test)]
pub(crate) mod tnt_impact_tests {
    use super::{base_at, tick_all_carts};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::minecarts::cart_key;
    use sunrise_sim::store::cold::ColdBase;
    use {
        sunrise_gameplay_common::game::minecarts::CartKind,
        sunrise_gameplay_common::game::minecarts::Minecart,
    };

    /// Ticks a moving TNT cart until it stops or blows up; true when it
    /// blew up.
    fn runs_into_the_wall(rails: bool, at: Vec3, velocity: Vec3) -> bool {
        let mut result = false;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let registry = game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let rail = registry.default_state("minecraft:rail").unwrap();
                let mut east_west = registry.state(rail).unwrap().clone();
                east_west
                    .properties
                    .insert("shape".into(), "east_west".into());
                let rail = registry.id(&east_west).unwrap();
                for x in 0..16 {
                    for z in 0..16 {
                        lp.common.lv.world.set(x, 63, z, stone).unwrap();
                    }
                }
                for z in 0..16 {
                    lp.common.lv.world.set(9, 64, z, stone).unwrap();
                    lp.common.lv.world.set(9, 65, z, stone).unwrap();
                }
                if rails {
                    for x in 1..9 {
                        lp.common.lv.world.set(x, 64, 8, rail).unwrap();
                    }
                }
                let key = game.admit_new_cart(
                    lp,
                    base_at(1, cart_key(CartKind::Tnt), at, velocity),
                    ColdBase::new(),
                    Minecart::new(CartKind::Tnt, at),
                );
                let mut cart = lp.common.lv.bodies.carts.get(key).unwrap().clone();
                for _ in 0..40 {
                    if !game.tick_cart(
                        lp,
                        key,
                        &mut cart,
                        [0.0; 2],
                        &mut sunrise_gameplay::game::server_side::minecarts_server::CartIndex::default(
                        ),
                    ) {
                        result = true;
                        break;
                    }
                }
            })
        });
        result
    }

    #[test]
    #[ignore = "daily"]
    fn a_powered_rail_pushes_a_resting_cart_away_from_soul_sand() {
        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            let registry = game.pack.assets.registry;
            let rail = registry.default_state("minecraft:powered_rail").unwrap();
            let mut state = registry.state(rail).unwrap().clone();
            state.properties.insert("shape".into(), "east_west".into());
            state.properties.insert("powered".into(), "true".into());
            let rail = registry.id(&state).unwrap();
            lp.common.lv.world.set(5, 64, 8, rail).unwrap();
            for (block, pushed) in [
                ("minecraft:soul_sand", true),
                ("minecraft:stone", true),
                ("minecraft:oak_slab", false),
            ] {
                let id = registry.default_state(block).unwrap();
                lp.common.lv.world.set(4, 64, 8, id).unwrap();
                let push = game.redstone_direction(
                    lp,
                    [5, 64, 8],
                    sunrise_gameplay_common::game::minecarts::Shape::EastWest,
                );
                assert_eq!(push.x == 1.0, pushed, "{block}");
            }
        })
    }

    #[test]
    #[ignore = "daily"]
    fn a_tnt_cart_stopped_head_on_by_a_wall_does_not_blow_up() {
        // OldMinecartBehavior.moveAlongTrack: the move zeroes the blocked x
        // and the track's re-pointing scales what is left, so MinecartTNT
        // reads no speed at the wall.
        assert!(!runs_into_the_wall(
            true,
            Vec3::new(3.5, 64.0, 8.5),
            Vec3::new(0.4, 0.0, 0.0)
        ));
    }

    #[test]
    #[ignore = "daily"]
    fn a_tnt_cart_off_its_rails_glancing_off_a_wall_blows_up() {
        // comeOffTrack keeps the delta the move resolved: the wall zeroes x,
        // z goes on at over a tenth of a block a tick.
        assert!(runs_into_the_wall(
            false,
            Vec3::new(8.3, 64.0, 4.5),
            Vec3::new(0.4, 0.0, 0.4)
        ));
    }

    #[test]
    #[ignore = "daily"]
    fn a_cart_on_a_slope_presses_a_plate_at_its_temporary_position() {
        // OldMinecartBehavior.moveAlongTrack places the cart at the rail's top
        // height, moves it horizontally (Entity.move records the step) and settles
        // it on the slope; the tick's applyEffectsFromBlocks still sweeps the step.
        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let plate = registry
                .default_state("minecraft:oak_pressure_plate")
                .unwrap();
            let rail = registry.default_state("minecraft:rail").unwrap();
            let mut slope = registry.state(rail).unwrap().clone();
            slope
                .properties
                .insert("shape".into(), "ascending_east".into());
            let rail = registry.id(&slope).unwrap();
            for x in 0..16 {
                for z in 0..16 {
                    lp.common.lv.world.set(x, 63, z, stone).unwrap();
                }
            }
            lp.common.lv.world.set(5, 64, 8, rail).unwrap();
            lp.common.lv.world.set(6, 64, 8, stone).unwrap();
            lp.common.lv.world.set(6, 65, 8, plate).unwrap();
            let at = Vec3::new(5.5, 64.5, 8.5);
            let key = game.admit_new_cart(
                lp,
                base_at(
                    1,
                    cart_key(CartKind::Rideable),
                    at,
                    Vec3::new(0.4, 0.0, 0.0),
                ),
                ColdBase::new(),
                Minecart::new(CartKind::Rideable, at),
            );
            let mut cart = lp.common.lv.bodies.carts.get(key).unwrap().clone();
            assert!(game.tick_cart(
                lp,
                key,
                &mut cart,
                [0.0; 2],
                &mut sunrise_gameplay::game::server_side::minecarts_server::CartIndex::default()
            ));
            let powered = registry
                .state(lp.common.lv.world.block(6, 65, 8))
                .unwrap()
                .properties
                .get("powered")
                .cloned();
            assert_eq!(
                powered.as_deref(),
                Some("true"),
                "{:?}",
                registry.state(lp.common.lv.world.block(6, 65, 8))
            );
        });
    }

    /// A cart blocked by a fence on a slope sits below the plate on the fence,
    /// but `AbstractMinecart.move` sweeps its blocks while it is still at the
    /// rail's top height, so the plate clocks on and off.
    #[test]
    #[ignore = "daily"]
    fn a_cart_resting_against_a_fence_keeps_toggling_the_plate_above_it() {
        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let fence = registry.default_state("minecraft:oak_fence").unwrap();
            let plate = registry
                .default_state("minecraft:oak_pressure_plate")
                .unwrap();
            let rail = registry.default_state("minecraft:rail").unwrap();
            let mut slope = registry.state(rail).unwrap().clone();
            slope
                .properties
                .insert("shape".into(), "ascending_east".into());
            let slope = registry.id(&slope).unwrap();
            for x in 0..16 {
                for z in 0..16 {
                    lp.common.lv.world.set(x, 62, z, stone).unwrap();
                }
            }
            lp.common.lv.world.set(0, 64, 8, fence).unwrap();
            lp.common.lv.world.set(0, 65, 8, plate).unwrap();
            lp.common.lv.world.set(1, 63, 8, stone).unwrap();
            lp.common.lv.world.set(1, 64, 8, slope).unwrap();
            lp.common.lv.world.set(2, 64, 8, stone).unwrap();
            lp.common.lv.world.set(2, 65, 8, rail).unwrap();
            let at = Vec3::new(1.9, 64.9, 8.5);
            game.admit_new_cart(
                lp,
                base_at(1, cart_key(CartKind::Rideable), at, Vec3::ZERO),
                ColdBase::new(),
                Minecart::new(CartKind::Rideable, at),
            );
            // Scheduled ticks and carts only run in lit, surrounded chunks near a
            // player.
            game.server.settings.simulation_distance = 4;
            game.server.settings.render_distance = 12;
            game.hold_console_body(
                lp,
                Box::new(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    Vec3::new(8.5, 70.0, 12.5),
                )),
            );
            for cx in -2..=2 {
                for cz in -2..=2 {
                    if (cx, cz) != (0, 0) {
                        let mut chunk = sunrise_level::chunk::Chunk::empty(cx, cz);
                        chunk.lit = true;
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((cx, cz), std::sync::Arc::new(chunk));
                        lp.common
                            .lv
                            .block_ticks
                            .add_empty_chunk(sunrise_core::position::ChunkPos::new(cx, cz))
                            .unwrap();
                    }
                }
            }
            let mut center = (**lp.common.lv.world.chunks.get(&(0, 0)).unwrap()).clone();
            center.lit = true;
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), std::sync::Arc::new(center));
            game.update_chunk_tickets(lp);
            let mut edges = 0;
            let mut last = false;
            for _ in 0..200 {
                game.level_data.game_time += 1;
                tick_all_carts(game, lp);
                game.tick_blocks(lp).unwrap();
                let on = registry
                    .state(lp.common.lv.world.block(0, 65, 8))
                    .unwrap()
                    .properties
                    .get("powered")
                    .is_some_and(|v| v == "true");
                if on != last {
                    edges += 1;
                    last = on;
                }
            }
            assert!(edges >= 4, "the plate changed {edges} times in 200 ticks");
        });
    }
}

#[cfg(test)]
pub(crate) mod cart_push_tests {
    use super::{base_at, entity_key, mounted_on, set_velocity};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::server_side::actors::ActorRef;
    use sunrise_gameplay_common::game::minecarts::cart_key;
    use sunrise_items::items::ItemStack;
    use sunrise_sim::save::PendingContainerLoot;
    use sunrise_sim::store::cold::ColdBase;
    use {
        sunrise_gameplay_common::game::minecarts::CartKind,
        sunrise_gameplay_common::game::minecarts::Minecart,
    };

    /// Two chest carts pushed apart (`OldMinecartBehavior.pushAndPickupEntities`):
    /// the push runs on copies of the ticked cart, and the one still holding
    /// its mineshaft roll keeps the roll, so it is saved as its loot table.
    #[test]
    #[ignore = "daily"]
    fn a_pushed_chest_cart_keeps_its_pending_loot() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                for x in 4..13 {
                    for z in 4..13 {
                        lp.common.lv.world.set(x, 63, z, stone).unwrap();
                    }
                }
                let items = vec![Some(ItemStack::new("minecraft:rail", 12)); 27];
                let loot = PendingContainerLoot {
                    table: sunrise_core::nbt::Tag::String(
                        "minecraft:chests/abandoned_mineshaft".into(),
                    ),
                    seed: Some(sunrise_core::nbt::Tag::Long(42)),
                };
                let at = Vec3::new(8.3, 64.0, 8.5);
                let mut rolled = Minecart::new(CartKind::Chest, at);
                rolled.items = items;
                rolled.loot = Some(loot.clone());
                game.admit_new_cart(
                    lp,
                    base_at(1, cart_key(CartKind::Chest), at, Vec3::ZERO),
                    ColdBase::new(),
                    rolled,
                );
                // Facing along X (yaw 0) and 0.4 apart on X: the old behaviour pushes.
                let at = Vec3::new(8.7, 64.0, 8.5);
                game.admit_new_cart(
                    lp,
                    base_at(2, cart_key(CartKind::Chest), at, Vec3::ZERO),
                    ColdBase::new(),
                    Minecart::new(CartKind::Chest, at),
                );
                for _ in 0..5 {
                    game.tick_entities_walk(lp, true).unwrap();
                }
                let cart = |id| {
                    lp.common
                        .lv
                        .bodies
                        .carts
                        .get(entity_key(lp, id).unwrap())
                        .unwrap()
                };
                let x = |id| {
                    lp.common
                        .lv
                        .store
                        .base(entity_key(lp, id).unwrap())
                        .unwrap()
                        .position()
                        .x
                };
                assert!(
                    x(2) - x(1) > 0.4,
                    "the carts were pushed apart: {} {}",
                    x(1),
                    x(2)
                );
                assert_eq!(cart(1).loot.as_ref(), Some(&loot));
                assert_eq!(cart(2).loot, None);
            });
        });
    }

    /// `OldMinecartBehavior.pushAndPickupEntities` for carts: a moving rideable
    /// cart only pushes what `EntitySelector.pushableBy(cart)` allows, by its
    /// own team's collision rule and the target's; a still cart keeps vanilla's
    /// unfiltered minecart push.
    #[test]
    #[ignore = "daily"]
    fn a_moving_carts_team_rules_which_carts_it_pushes() {
        use sunrise_game_data::scoreboard::CollisionRule;
        use sunrise_gameplay_common::game::commands_common::Target;

        /// Puts a cart on a team of its own, as `/team join` would.
        fn on_a_team(
            game: &mut sunrise_gameplay::game::ServerGame<'_>,
            lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
            id: u32,
            rule: CollisionRule,
        ) {
            let name = game
                .holder_name(lp, Target::Cart(id))
                .expect("a cart's UUID");
            let team = format!("cart-{id}");
            game.score.board.add_team(&team).collision_rule = rule;
            game.score.board.add_to_team(&name, &team);
        }
        /// Pushes with cart `pusher` moving at `velocity`, and returns the
        /// target's velocity afterwards.
        fn push_apart(
            game: &mut sunrise_gameplay::game::ServerGame<'_>,
            lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
            pusher: usize,
            target: usize,
            velocity: Vec3,
        ) -> Vec3 {
            let keys: Vec<_> = lp
                .common
                .lv
                .bodies
                .carts
                .iter()
                .map(|(key, _)| key)
                .collect();
            let (pusher_key, target_key) = (keys[pusher], keys[target]);
            set_velocity(game, lp, target_key, Vec3::ZERO);
            set_velocity(game, lp, pusher_key, velocity);
            let mut index =
                sunrise_gameplay::game::server_side::minecarts_server::CartIndex::default();
            game.push_from_cart(lp, pusher_key, &mut index);
            lp.common.lv.store.base(target_key).unwrap().velocity
        }

        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        // Cart 2 moves east, into cart 1's box; yaw 0 faces east, along the push.
        game.with_turn(|game, lp| {
            let at = Vec3::new(8.5, 64.0, 8.5);
            game.admit_new_cart(
                lp,
                base_at(1, cart_key(CartKind::Rideable), at, Vec3::ZERO),
                ColdBase::new(),
                Minecart::new(CartKind::Rideable, at),
            );
            let at = Vec3::new(8.1, 64.0, 8.5);
            game.admit_new_cart(
                lp,
                base_at(2, cart_key(CartKind::Rideable), at, Vec3::ZERO),
                ColdBase::new(),
                Minecart::new(CartKind::Rideable, at),
            );
            let east = Vec3::new(0.2, 0.0, 0.0);
            // No teams: the moving cart pushes the still one.
            assert_ne!(
                push_apart(game, lp, 1, 0, east),
                Vec3::ZERO,
                "the moving cart pushes the still one"
            );
            // The target's `never` rule holds the push back.
            on_a_team(game, lp, 1, CollisionRule::Never);
            assert_eq!(
                push_apart(game, lp, 1, 0, east),
                Vec3::ZERO,
                "the target's collisionRule never keeps it off"
            );
            // The moving cart's own rule does too.
            game.score.board.remove_team("cart-1");
            on_a_team(game, lp, 2, CollisionRule::Never);
            assert_eq!(
                push_apart(game, lp, 1, 0, east),
                Vec3::ZERO,
                "the moving cart's collisionRule never keeps it off"
            );
            // Allies with `pushOwnTeam` do not push each other.
            game.score.board.remove_team("cart-2");
            on_a_team(game, lp, 1, CollisionRule::PushOwnTeam);
            let name = game
                .holder_name(lp, Target::Cart(2))
                .expect("a cart's UUID");
            game.score.board.add_to_team(&name, "cart-1");
            assert_eq!(
                push_apart(game, lp, 1, 0, east),
                Vec3::ZERO,
                "pushOwnTeam keeps allies apart"
            );
            // A still cart is vanilla's else branch: no team filter at all.
            assert_ne!(
                push_apart(game, lp, 1, 0, Vec3::ZERO),
                Vec3::ZERO,
                "a still cart pushes the minecart in its box whatever the teams"
            );
        });
    }

    /// `EntitySelector.pushableBy(cart)` for mobs: a moving rideable cart on a
    /// `never` team neither boards nor pushes the cow in its path.
    #[test]
    #[ignore = "daily"]
    fn a_moving_carts_team_keeps_it_from_boarding_a_cow() {
        use sunrise_game_data::scoreboard::CollisionRule;
        use sunrise_gameplay_common::game::commands_common::Target;
        use sunrise_sim::mobs::Mob;

        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            let kind = game.res.mob_types().get("minecraft:cow").cloned().unwrap();
            let cart_at = Vec3::new(8.5, 64.0, 8.5);
            let cart = game.admit_new_cart(
                lp,
                base_at(
                    2,
                    cart_key(CartKind::Rideable),
                    cart_at,
                    Vec3::new(0.2, 0.0, 0.0),
                ),
                ColdBase::new(),
                Minecart::new(CartKind::Rideable, cart_at),
            );
            let at = Vec3::new(8.5, 64.0, 8.5);
            let cow = Mob::new(kind, 0.0);
            let cow_key = game.admit_new_mob(
                lp,
                base_at(7, cow.kind.type_key, at, Vec3::ZERO),
                ColdBase::new(),
                cow,
            );
            let mut index =
                sunrise_gameplay::game::server_side::minecarts_server::CartIndex::default();
            game.push_from_cart(lp, cart, &mut index);
            assert_eq!(
                mounted_on(lp, cow_key),
                Some(cart),
                "the cow boards the empty moving cart"
            );
            game.stop_riding_actor(
                lp,
                ActorRef::Entity(mod_api::EntityId::new(7).unwrap()),
                true,
            )
            .unwrap();
            set_velocity(game, lp, cow_key, Vec3::ZERO);
            // The cart's own `never` rule: no boarding and no push.
            let name = game
                .holder_name(lp, Target::Cart(2))
                .expect("a cart's UUID");
            game.score.board.add_team("cart-2").collision_rule = CollisionRule::Never;
            game.score.board.add_to_team(&name, "cart-2");
            set_velocity(game, lp, cart, Vec3::new(0.2, 0.0, 0.0));
            let mut index =
                sunrise_gameplay::game::server_side::minecarts_server::CartIndex::default();
            game.push_from_cart(lp, cart, &mut index);
            assert_eq!(
                mounted_on(lp, cow_key),
                None,
                "the cart's collisionRule never keeps the cow off"
            );
            assert_eq!(
                lp.common.lv.store.base(cow_key).unwrap().velocity,
                Vec3::ZERO,
                "and the cow is not pushed either"
            );
        });
    }
}

#[cfg(test)]
pub(crate) mod container_drop_tests {
    use super::base_at;
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_core::random::{LegacyRandom, RandomSource};
    use sunrise_gameplay::game::server_side::minecarts_server::CartHit;
    use sunrise_gameplay_common::game::boats_common::{Boat, boat_keys};
    use sunrise_gameplay_common::game::minecarts::cart_key;
    use sunrise_items::items::ItemStack;
    use sunrise_sim::store::cold::ColdBase;
    use {
        sunrise_gameplay_common::game::minecarts::CartKind,
        sunrise_gameplay_common::game::minecarts::Minecart,
    };

    /// Advances `r` past the draws a spill takes from the level random, as
    /// vanilla's `Containers.dropContents` takes them: for each slot
    /// (`Containers.dropItemStack`) its spot, then for each pile the split
    /// size and the triangle motion. Every count here is at most 10, so a
    /// slot with items is a single pile.
    fn vanilla_spill_draws(r: &mut impl RandomSource, counts: &[u32]) {
        for &count in counts {
            for _ in 0..3 {
                r.next_double();
            }
            if count > 0 {
                let _ = r.next_int_bound(21);
                for _ in 0..3 {
                    r.triangle(0.0, 0.114_850_001_711_398_36);
                }
            }
        }
    }

    /// A chest boat or chest minecart broken with entity_drops on spills its
    /// slots in `remove` and then the emptied container again in
    /// `chestVehicleDestroyed`; the hull item takes the item entity's own
    /// random. The level random must end where vanilla's does.
    #[test]
    #[ignore = "daily"]
    fn a_broken_chest_vehicle_draws_the_level_random_like_vanilla() {
        let mut slots = vec![None; 27];
        slots[0] = Some(ItemStack::new("minecraft:diamond", 5));
        slots[4] = Some(ItemStack::new("minecraft:dirt", 8));
        let mut counts = vec![0; 27];
        counts[0] = 5;
        counts[4] = 8;
        for boat in [true, false] {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    assert!(
                        game.ui
                            .rules
                            .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS)
                    );
                    let at = Vec3::new(8.5, 64.0, 8.5);
                    let key = if boat {
                        let mut b = Boat::new(Arc::from("oak"), at, 0.0);
                        b.chest = true;
                        b.items = slots.clone();
                        game.server.next_entity = game.server.next_entity.max(1);
                        let base = base_at(1, boat_keys("oak").unwrap()[1], at, Vec3::ZERO);
                        game.admit_new_boat(lp, base, ColdBase::new(), b)
                    } else {
                        let mut c = Minecart::new(CartKind::Chest, at);
                        c.items = slots.clone();
                        game.server.next_entity = game.server.next_entity.max(1);
                        let base = base_at(1, cart_key(CartKind::Chest), at, Vec3::ZERO);
                        game.admit_new_cart(lp, base, ColdBase::new(), c)
                    };
                    lp.common.lv.world.random.get_mut().set_seed(1234);
                    if boat {
                        assert_eq!(game.hurt_boat_result(lp, key, 100.0, false), Some(true));
                        assert!(lp.common.lv.bodies.boats.iter().next().is_none());
                    } else {
                        assert!(game.hurt_cart_result(
                            lp,
                            key,
                            100.0,
                            false,
                            false,
                            CartHit::default()
                        ));
                        assert!(lp.common.lv.bodies.carts.iter().next().is_none());
                    }
                    let mut expected = LegacyRandom::new(1234);
                    vanilla_spill_draws(&mut expected, &counts);
                    vanilla_spill_draws(&mut expected, &[0; 27]);
                    assert_eq!(
                        lp.common.lv.world.random.get_mut().next_long(),
                        expected.next_long(),
                        "boat: {boat}"
                    );
                    // The two piles and the hull item.
                    assert_eq!(lp.common.lv.bodies.items.iter().len(), 3, "boat: {boat}");
                });
            });
        }
    }
}

#[cfg(test)]
pub(crate) mod rejected_passenger_tests {
    use super::{base_at, entity_key, mounted_on, position_of, set_position};
    use sunrise_core::nbt::Tag;
    use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, Vec3, cart_key};
    use sunrise_sim::store::cold::ColdBase;
    use {
        sunrise_gameplay::game::native_entity_refs::tests::with_game,
        sunrise_gameplay_common::game::commands_common::Target,
        sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _,
    };

    fn pig(uuid: i32, children: Vec<Tag>) -> Tag {
        Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(vec![0, 2175, 0, uuid])),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(8.0f64.to_bits()),
                    Tag::Double(64.0f64.to_bits()),
                    Tag::Double(8.0f64.to_bits()),
                ]),
            ),
            ("Passengers", Tag::List(children)),
        ])
    }

    #[test]
    #[ignore = "daily"]
    fn rejected_cart_passenger_occupies_capacity_physics_pickup_and_interaction() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let cart = 5000;
                let at = Vec3::new(8.0, 64.0, 8.0);
                let cart_entity = game.admit_new_cart(
                    lp,
                    base_at(cart, cart_key(CartKind::Rideable), at, Vec3::ZERO),
                    ColdBase::new(),
                    Minecart::new(CartKind::Rideable, at),
                );
                game.load_mob(lp, pig(1, vec![]), None).unwrap();
                let mobs = lp.common.lv.bodies.mobs.iter().len();
                assert!(
                    game.load_mob(lp, pig(1, vec![pig(2, vec![])]), Some(cart))
                        .is_none()
                );
                assert_eq!(lp.common.lv.bodies.mobs.iter().len(), mobs);
                assert!(!game.has_seated_passengers(lp, cart));
                let candidate = game.load_mob(lp, pig(3, vec![]), None).unwrap();
                let mut copy = lp.common.lv.bodies.carts.get(cart_entity).unwrap().clone();
                assert_eq!(
                    game.natural_slowdown(
                        &mut copy,
                        Vec3::new(1.0, 0.0, 0.0),
                        game.has_seated_passengers(lp, cart),
                        0.96
                    )
                    .x,
                    0.96
                );
                assert!(game.start_riding_target(
                    lp,
                    Target::Mob(candidate),
                    Target::Cart(cart),
                    false
                ));
                assert_eq!(
                    mounted_on(lp, entity_key(lp, candidate).unwrap()),
                    entity_key(lp, cart)
                );
                assert_eq!(game.side_player_vehicle(lp), None);
                let mut camel = pig(4, vec![]);
                if let Tag::Compound(c) = &mut camel {
                    c.insert("id".into(), Tag::String("minecraft:camel".into()));
                }
                let camel = game.load_mob(lp, camel, None).unwrap();
                for _ in 0..3 {
                    assert!(game.load_mob(lp, pig(1, vec![]), Some(camel)).is_none());
                }
                assert!(game.seated_passengers(lp, camel).is_empty());
                set_position(game, lp, cart_entity, Vec3::new(40.0, 70.0, 40.0));
                let mut active = lp.common.lv.bodies.carts.get(cart_entity).unwrap().clone();
                active.yaw = 90.0;
                active.flipped = true;
                game.activate_cart(lp, cart_entity, &mut active, true);
                assert_eq!(position_of(lp, cart), Vec3::new(40.0, 70.0, 40.0));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn cart_destruction_ejects_rejected_rider_and_snaps_frozen_descendant() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let at = Vec3::new(8.0, 70.0, 8.0);
                game.admit_new_cart(
                    lp,
                    base_at(5000, cart_key(CartKind::Rideable), at, Vec3::ZERO),
                    ColdBase::new(),
                    Minecart::new(CartKind::Rideable, at),
                );
                let resident = game.load_mob(lp, pig(1, vec![]), None).unwrap();
                let mobs = lp.common.lv.bodies.mobs.iter().len();
                assert!(
                    game.load_mob(lp, pig(1, vec![pig(2, vec![])]), Some(5000))
                        .is_none()
                );
                assert_eq!(lp.common.lv.bodies.mobs.iter().len(), mobs);
                assert!(!game.has_seated_passengers(lp, 5000));
                assert!(
                    game.kill_vehicle_object(
                        lp,
                        sunrise_gameplay::game::commands::Target::Cart(5000)
                    )
                );
                assert_eq!(lp.common.lv.bodies.mobs.iter().len(), mobs);
                assert_eq!(mounted_on(lp, entity_key(lp, resident).unwrap()), None);
                assert_eq!(position_of(lp, resident), Vec3::new(8.0, 64.0, 8.0));
            });
        });
    }
}

#[cfg(test)]
pub(crate) mod hook_mutation_regressions {
    use std::sync::{Arc, Mutex};
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::cold::ColdBase;
    use {
        super::{base_at, entity_key, mounted_on, set_position},
        crate::game::minecarts::*,
        sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, Vec3, cart_key},
    };

    struct MutateRider {
        pub discard: bool,
        heard: Arc<Mutex<Vec<(u32, bool)>>>,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for MutateRider {
        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            self.heard
                .lock()
                .unwrap()
                .push((event.entity, event.mounting));
            if !event.mounting && event.entity == 72 {
                if self.discard {
                    assert!(host.entity(72).unwrap().discard(host));
                } else {
                    let later = host.entity(73).unwrap();
                    let replacement = host.entity(74).unwrap();
                    assert!(later.start_riding(host, replacement, true).is_ok());
                }
            }
            mod_api::Flow::Continue
        }
    }
    #[test]
    #[ignore = "daily"]
    fn activator_preserves_a_later_passengers_callback_reparenting() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "mutate_rider",
            Box::new(MutateRider {
                discard: false,
                heard: heard.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    let at = Vec3::ZERO;
                    game.admit_new_cart(
                        lp,
                        base_at(71, cart_key(CartKind::Rideable), at, Vec3::ZERO),
                        ColdBase::new(),
                        Minecart::new(CartKind::Rideable, at),
                    );
                    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    for id in [72, 73, 74] {
                        let mob = Mob::new(kind.clone(), 0.0);
                        game.admit_new_mob(
                            lp,
                            base_at(id, kind.type_key, Vec3::ZERO, Vec3::ZERO),
                            ColdBase::new(),
                            mob,
                        );
                    }
                    for id in [72, 73] {
                        assert!(game.start_riding_target(
                            lp,
                            Target::Mob(id),
                            Target::Cart(71),
                            true
                        ));
                    }
                    let cart = entity_key(lp, 71).unwrap();
                    let mut active = lp.common.lv.bodies.carts.get(cart).unwrap().clone();
                    game.activate_cart(lp, cart, &mut active, true);
                    assert_eq!(
                        mounted_on(lp, entity_key(lp, 73).unwrap()),
                        entity_key(lp, 74)
                    );
                    assert_eq!(
                        heard
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|&&(id, mounting)| id == 73 && !mounting)
                            .count(),
                        1,
                        "only the callback's deliberate reparenting dismounts this rider"
                    );
                });
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn activator_does_not_snap_a_rider_discarded_by_its_callback() {
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "mutate_rider",
            Box::new(MutateRider {
                discard: true,
                heard: Arc::default(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    let at = Vec3::ZERO;
                    game.admit_new_cart(
                        lp,
                        base_at(71, cart_key(CartKind::Rideable), at, Vec3::ZERO),
                        ColdBase::new(),
                        Minecart::new(CartKind::Rideable, at),
                    );
                    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    let original = Vec3::new(2.0, 60.0, 3.0);
                    let rider = Mob::new(kind.clone(), 0.0);
                    game.admit_new_mob(
                        lp,
                        base_at(72, kind.type_key, original, Vec3::ZERO),
                        ColdBase::new(),
                        rider,
                    );
                    let child = Mob::new(kind.clone(), 0.0);
                    game.admit_new_mob(
                        lp,
                        base_at(73, kind.type_key, original, Vec3::ZERO),
                        ColdBase::new(),
                        child,
                    );
                    assert!(game.start_riding_target(lp, Target::Mob(72), Target::Cart(71), true));
                    assert!(game.start_riding_target(lp, Target::Mob(73), Target::Mob(72), true));
                    let cart = entity_key(lp, 71).unwrap();
                    set_position(game, lp, cart, Vec3::new(40.0, 70.0, 40.0));
                    for id in [72, 73] {
                        let key = entity_key(lp, id).unwrap();
                        set_position(game, lp, key, original);
                    }
                    let mut active = lp.common.lv.bodies.carts.get(cart).unwrap().clone();
                    game.activate_cart(lp, cart, &mut active, true);
                    assert!(
                        lp.common
                            .lv
                            .store
                            .base(entity_key(lp, 72).unwrap())
                            .unwrap()
                            .is_removed()
                    );
                    assert_eq!(position_of(lp, 72), original);
                    assert_eq!(position_of(lp, 73), original);
                });
            });
        });
    }
    struct DiscardDamagedVehicle(Arc<Mutex<usize>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for DiscardDamagedVehicle {
        fn vehicle_damage(
            &self,
            host: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::VehicleDamageEvent<'_>,
        ) -> mod_api::Flow {
            assert!(host.entity(71).unwrap().discard(host));
            mod_api::Flow::Continue
        }
        fn vehicle_destroy(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::VehicleDestroyEvent<'_>,
        ) {
            *self.0.lock().unwrap() += 1;
        }
    }
    #[test]
    #[ignore = "daily"]
    fn a_damage_callback_discard_does_not_also_destroy_or_drop_the_vehicle() {
        for cart in [false, true] {
            let destroyed = Arc::new(Mutex::new(0));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "discard_damaged",
                Box::new(DiscardDamagedVehicle(destroyed.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
                    game.with_turn(|game, lp| {
                        game.options.dedicated = Some(Vec::new());
                        game.ui.rules.set(
                            "entity_drops",
                            sunrise_game_data::gamerules::Value::Bool(true),
                        );
                        let key = if cart {
                            game.admit_new_cart(
                                lp,
                                base_at(71, cart_key(CartKind::Rideable), Vec3::ZERO, Vec3::ZERO),
                                ColdBase::new(),
                                Minecart::new(CartKind::Rideable, Vec3::ZERO),
                            )
                        } else {
                            game.admit_new_boat(
                                lp,
                                base_at(
                                    71,
                                    sunrise_gameplay_common::game::boats_common::boat_keys("oak")
                                        .unwrap()[0],
                                    Vec3::ZERO,
                                    Vec3::ZERO,
                                ),
                                ColdBase::new(),
                                sunrise_gameplay_common::game::boats_common::Boat::new(
                                    "oak".into(),
                                    Vec3::ZERO,
                                    0.0,
                                ),
                            )
                        };
                        if cart {
                            game.hurt_cart(
                                lp,
                                key,
                                5.0,
                                false,
                                false,
                                sunrise_gameplay::game::server_side::minecarts_server::CartHit::default(
                                ),
                            );
                        } else {
                            game.hurt_boat(lp, key, 5.0, false);
                        }
                        assert_eq!(*destroyed.lock().unwrap(), 0);
                        assert!(
                            lp.common.lv.bodies.items.iter().next().is_none(),
                            "discard must not create the vehicle item"
                        );
                        game.native_removals_flush(lp);
                        assert_eq!(*destroyed.lock().unwrap(), 0);
                        assert!(lp.common.lv.bodies.items.iter().next().is_none());
                        assert!(game.entity(lp, 71).is_none());
                    });
                });
            });
        }
    }
}

#[cfg(test)]
pub(crate) mod cart_cost_bench {
    use super::{base_at, tick_all_carts};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::game_tests::tests::server_game;
    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::minecarts::cart_key;
    use sunrise_sim::store::cold::ColdBase;
    use {
        sunrise_gameplay_common::game::minecarts::CartKind,
        sunrise_gameplay_common::game::minecarts::Minecart,
    };

    /// Times `tick_carts` with many parked carts and some moving ones:
    /// `CARTS_PARKED` (default 600) carts each on its own rail piece, and
    /// `CARTS_MOVING` (default 100) on powered tracks. Prints the ms per tick.
    #[test]
    #[ignore = "a timing, needs prepared resources in SUNRISE_TEST_RESOURCES"]
    fn tick_carts_with_many_parked_carts() {
        let n = |key: &str, default: usize| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let (parked, moving) = (n("CARTS_PARKED", 600), n("CARTS_MOVING", 100));
        let mut resources = None;
        let mut fixture = server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.server.settings.simulation_distance = 6;
            game.server.settings.render_distance = 12;
            game.hold_console_body(
                lp,
                Box::new(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    Vec3::new(8.5, 80.0, 12.5),
                )),
            );
            for cx in -3..=3 {
                for cz in -3..=3 {
                    if (cx, cz) != (0, 0) {
                        let mut chunk = sunrise_level::chunk::Chunk::empty(cx, cz);
                        chunk.lit = true;
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((cx, cz), std::sync::Arc::new(chunk));
                        lp.common
                            .lv
                            .block_ticks
                            .add_empty_chunk(sunrise_core::position::ChunkPos::new(cx, cz))
                            .unwrap();
                    }
                }
            }
            game.update_chunk_tickets(lp);
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let rail = registry.default_state("minecraft:rail").unwrap();
            let powered = registry.default_state("minecraft:powered_rail").unwrap();
            let with = |base: sunrise_world::registry::BlockStateId, shape: &str, on: bool| {
                let mut s = registry.state(base).unwrap().clone();
                s.properties.insert("shape".into(), shape.into());
                if on {
                    s.properties.insert("powered".into(), "true".into());
                }
                registry.id(&s).unwrap()
            };
            let (rail_ns, rail_ew) = (
                with(rail, "north_south", false),
                with(powered, "east_west", true),
            );
            for x in -30..46 {
                for z in -30..46 {
                    lp.common.lv.world.set(x, 63, z, stone).unwrap();
                    lp.common.lv.world.set(x, 69, z, stone).unwrap();
                }
            }
            let mut id = 1;
            'park: for x in (-28..44).step_by(2) {
                for z in (-28..44).step_by(2) {
                    if id as usize > parked {
                        break 'park;
                    }
                    lp.common.lv.world.set(x, 64, z, rail_ns).unwrap();
                    let at = Vec3::new(f64::from(x) + 0.5, 64.0, f64::from(z) + 0.5);
                    game.admit_new_cart(
                        lp,
                        base_at(id, cart_key(CartKind::Rideable), at, Vec3::ZERO),
                        ColdBase::new(),
                        Minecart::new(CartKind::Rideable, at),
                    );
                    id += 1;
                }
            }
            for lane in 0..10 {
                let z = -28 + lane * 6;
                for x in -30..46 {
                    lp.common.lv.world.set(x, 70, z, rail_ew).unwrap();
                }
                for k in 0..moving.div_ceil(10) {
                    if id as usize > parked + moving {
                        break;
                    }
                    let at = Vec3::new(-29.5 + f64::from(k as i32) * 3.0, 70.0, f64::from(z) + 0.5);
                    game.admit_new_cart(
                        lp,
                        base_at(
                            id,
                            cart_key(CartKind::Rideable),
                            at,
                            Vec3::new(0.3, 0.0, 0.0),
                        ),
                        ColdBase::new(),
                        Minecart::new(CartKind::Rideable, at),
                    );
                    id += 1;
                }
            }
            let chicken = game
                .res
                .mob_types()
                .get("minecraft:chicken")
                .unwrap()
                .clone();
            for k in 0..n("MOBS", 3000) {
                let (x, z) = (
                    -30.0 + (k % 76) as f64 + 0.5,
                    -30.0 + ((k / 76) % 76) as f64 + 0.5,
                );
                let at = Vec3::new(x, 75.0, z);
                game.admit_new_mob(
                    lp,
                    base_at(1000 + k as u32, chicken.type_key, at, Vec3::ZERO),
                    ColdBase::new(),
                    sunrise_sim::mobs::Mob::new(chicken.clone(), 0.0),
                );
            }
            let total = lp.common.lv.bodies.carts.iter().len();
            let (warm, ticks) = (5, n("TICKS", 40));
            let mut spent = std::time::Duration::ZERO;
            for t in 0..warm + ticks {
                game.level_data.game_time += 1;
                let start = std::time::Instant::now();
                tick_all_carts(game, lp);
                if t >= warm {
                    spent += start.elapsed();
                }
            }
            eprintln!(
                "tick_carts: {total} carts ({parked} parked, {moving} moving): {:.3} ms/tick",
                spent.as_secs_f64() * 1e3 / ticks as f64
            );
        });
    }
}
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
