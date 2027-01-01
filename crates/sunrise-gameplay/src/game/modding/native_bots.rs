//! Server-side player bots for mods (docs/native-mods.md, "Server hooks for plugin ports: player
//! bots"): a mod that drives a server player itself (a fake client sending its own moves) asks
//! where the player's movement code would take them in one tick, and which block shapes are in
//! a box. Nothing runs unless a mod calls it, and neither changes the player or the level.
use super::{glide_wear, shield, worn_boots};
use mod_api::{PlayerInput, SimulatedMove};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::tables::GameItems as _;
use sunrise_items::items::ItemStack;
use sunrise_level::world::World;
use sunrise_sim::lan::player_record::PlayerBody;
use sunrise_sim::motion::{MotionWorld, PlayerMotion};
use sunrise_sim::sprint::Keys;
use sunrise_sim::store::occupant::ServerOccupant;

/// The keys a bot's input presses: the direction flags by sign (sprint and the server's input
/// packet read them), and the exact move vector when it isn't a key's (a stick's).
fn input_keys(input: &PlayerInput) -> Option<Keys> {
    if !(input.forward.is_finite() && input.strafe.is_finite()) {
        return None;
    }
    let forward = input.forward.clamp(-1.0, 1.0);
    let strafe = input.strafe.clamp(-1.0, 1.0);
    let key = |v: f32| v == 0.0 || v.abs() == 1.0;
    Some(Keys {
        forward: forward > 0.0,
        backward: forward < 0.0,
        left: strafe > 0.0,
        right: strafe < 0.0,
        jump: input.jump,
        shift: input.sneak,
        sprint: input.sprint,
        analog: (!key(forward) || !key(strafe)).then_some([strafe, forward]),
    })
}

/// `LocalPlayer.aiStep`'s sprint: it needs a forward impulse (`hasForwardImpulse`).
fn sprints(input: &PlayerInput) -> bool {
    input.sprint && input.forward > 1.0e-5
}

// Native mods use these; nothing in Sunrise does.
impl crate::game::ServerGame<'_> {
    /// One tick of the server player `uuid`'s own movement from `input`, as their client would
    /// play it (`LocalPlayer.aiStep` and `Player.travel`): walking and strafing (`forward` and
    /// `strafe`, -1..1), jumping, sneaking (slower, and held at edges), sprinting (with a
    /// forward input only), looking `yaw` and `pitch`; gravity, friction, block speed factors,
    /// stepping up, swimming and climbing use the client's movement tick. The simulator reads
    /// the player's current gear and item use. It starts where the player is now, with
    /// `input.velocity` when given (the last simulated velocity, which the server doesn't keep),
    /// otherwise it uses the server's copy. Nothing is changed: the player stays where they are
    /// until the mod moves them (a
    /// move packet from its bot, `native_teleport_player`), and the level is only read.
    ///
    /// None off a server, for a player not here (another level than the one in place, a
    /// guest out of reach inside another player's hook, where the hub is taken out), dead, a
    /// spectator or riding, an input that is not a number, and when the movement code fails.
    /// API @API:player_bots@.
    pub(in crate::game) fn player_simulate_move(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: mod_api::PlayerRef,
        input: PlayerInput,
    ) -> Option<SimulatedMove> {
        if !self.native_authoritative() || !(input.yaw.is_finite() && input.pitch.is_finite()) {
            return None;
        }
        if input
            .velocity
            .is_some_and(|v| !v.iter().all(|c| c.is_finite()))
        {
            return None;
        }
        let keys = input_keys(&input)?;
        self.player_name(lp, player)?;
        let (mut body, unswapped) = self.native_bot_body(lp, player.uuid())?;
        body.yaw = input.yaw;
        body.pitch = input.pitch.clamp(-90.0, 90.0);
        if let Some([x, y, z]) = input.velocity {
            body.velocity = Vec3::new(x, y, z);
        }
        // Game.sync_player_body's part that depends on the blocks.
        body.nudge = sunrise_gameplay_common::game::closest_space_nudge(
            &body,
            &lp.common.lv.world,
            self.common.collision,
            self.level_suffocation(),
        );
        let sprinting = sprints(&input) && !body.item_use_slows_sprint;
        let mut side = server_game_side!(lp; self);
        if let Some(conn) = unswapped {
            let guest = self.server.lan.as_ref()?.hub.guest(conn)?;
            let record = self.server.players.get(guest.player)?;
            side.player_equipment = acting_equipment!(record.common);
        }
        MotionWorld {
            side: &side,
            entities: &[],
            player: &mut body,
            scene: &mut lp.common.lv.world,
            assets: &self.common.pack.assets,
            collision_binding: self.common.collision,
            resources: self.common.motion,
            game_time: self.common.level_data.game_time,
            health_rules: self.common.level_data.health_rules,
            health: &self.common.health_resources,
            tag_items: Some(server_world_items!(self)),
            damage_tags: server_damage_tags!(self),
            loop_context: &self.common.loop_context,
            damage_hooks: &self.common.damage_hooks,
            block_registries: Some(&self.common.pack.block_registries),
        }
        .replayed_tick(keys, sprinting)
        .ok()?;
        let (p, v) = (body.position, body.velocity);
        let mut result = SimulatedMove::default();
        result.position = [p.x, p.y, p.z];
        result.velocity = [v.x, v.y, v.z];
        result.on_ground = body.ground.on_ground;
        result.horizontal_collision = body.collision.horizontal;
        result.sprinting = body.sprinting;
        Some(result)
    }

    /// A copy of server player `uuid`'s body in the level in place, and the connection to lend
    /// equipment from if the guest's state has not been swapped into Game.
    fn native_bot_body(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: u128,
    ) -> Option<(PlayerMotion, Option<u32>)> {
        if self.server.players.actor_uuid() == Some(uuid) {
            self.server.players.actor_conn()?;
            let p = lp.common.pl.player.as_ref()?;
            let mut body = (p.health.health() > 0.0
                && !p.spectator
                && self.server_acting_vehicle_id(lp).is_none())
            .then(|| p.clone())?;
            body.glider = self.common.glider_worn(&lp.common);
            body.leather_boots = worn_boots::leather_boots(&lp.common.pl.armor);
            let using = lp
                .common
                .pl
                .using
                .and_then(|(slot, _)| self.common.stack_in(&lp.common, slot));
            self.set_bot_item_use(&mut body, using);
            return Some((body, None));
        }
        if self.server.players.actor_conn().is_some() {
            return None;
        }
        let host = self.server.lan.as_ref()?;
        let (g, record) = host.hub.guests.iter().find_map(|g| {
            let record = self
                .server
                .players
                .get(g.player)
                .expect("a guest outside any turn has its record at rest");
            let view = record.body_view();
            (g.placed
                && !view.death.dead
                && g.uuid == uuid
                && g.dimension == lp.common.lv.dim().id()
                && view.body.current_guard().is_some_and(|guard| {
                    let rider = ServerOccupant::Player(PlayerBody {
                        key: g.player,
                        guard,
                    });
                    !lp.common.lv.store.riding().is_passenger(rider)
                })
                && !record.mode_view().spectator())
            .then_some((g, record))
        })?;
        let view = record.body_view();
        let mut body = view.body.motion()?.clone();
        let [x, y, z] = view.body.position();
        body.position = Vec3::new(x, y, z);
        body.ground.on_ground = view.body.on_ground();
        body.yaw = view.yaw;
        body.pitch = view.pitch;
        body.sprinting = view.body.sprinting();
        let mode = record.mode_view();
        body.may_fly = mode.creative();
        body.flying = mode.abilities.flying;
        body.flying_speed = mode.abilities.flying_speed;
        body.fall_flying = view.body.fall_flying();
        let items = record.view().items;
        body.glider = glide_wear::gliding_slots(
            self.common.res.items(),
            items.armor,
            record.view().main_hand(),
            items.offhand.as_ref(),
        )
        .next()
        .is_some();
        body.leather_boots = worn_boots::leather_boots(items.armor);
        let using = record.using().and_then(|(slot, _)| {
            if slot == shield::OFFHAND_SLOT {
                items.offhand.as_ref()
            } else {
                items.inventory.get(slot)?.as_ref()
            }
        });
        self.set_bot_item_use(&mut body, using);
        Some((body, Some(g.conn)))
    }

    /// A simulated copy reads the current stack rather than inheriting an earlier use.
    fn set_bot_item_use(&self, body: &mut PlayerMotion, using: Option<&ItemStack>) {
        let item = using.and_then(|stack| self.common.res.items().get(&stack.item));
        body.item_use_speed = item.map(|item| item.use_speed);
        body.item_use_slows_sprint = item.is_some_and(|item| !item.can_sprint);
    }

    pub(in crate::game) fn server_collision_scan_world<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        level: mod_api::LevelRef,
    ) -> Option<(&'a World, bool)> {
        (self.handle_dim(lp, level) == Ok(lp.common.lv.dim()))
            .then_some((&lp.common.lv.world, false))
    }
}

#[cfg(test)]
use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_gameplay_common::game::native_bots_common::aabb_of;

    fn input(forward: f32, strafe: f32) -> PlayerInput {
        let mut input = PlayerInput::default();
        input.forward = forward;
        input.strafe = strafe;
        input
    }

    #[test]
    fn keys_follow_the_signs() {
        let k = input_keys(&input(1.0, -1.0)).unwrap();
        assert!(k.forward && !k.backward && k.right && !k.left);
        assert!(
            k.analog.is_none(),
            "full keys use the keyboard's own vector"
        );
        let k = input_keys(&input(-1.0, 0.0)).unwrap();
        assert!(k.backward && !k.forward && !k.left && !k.right);
    }

    #[test]
    fn partial_input_is_a_stick() {
        let k = input_keys(&input(0.5, 0.0)).unwrap();
        assert!(k.forward);
        assert_eq!(k.analog, Some([0.0, 0.5]));
        let k = input_keys(&input(3.0, -7.0)).unwrap();
        assert!(k.analog.is_none(), "clamped to full keys");
    }

    #[test]
    fn non_numbers_are_refused() {
        assert!(input_keys(&input(f32::NAN, 0.0)).is_none());
        assert!(input_keys(&input(0.0, f32::INFINITY)).is_none());
    }

    #[test]
    fn sprint_needs_forward() {
        let mut i = input(0.0, 1.0);
        i.sprint = true;
        assert!(!sprints(&i));
        i.forward = -1.0;
        assert!(!sprints(&i));
        i.forward = 1.0;
        assert!(sprints(&i));
        i.sprint = false;
        assert!(!sprints(&i));
    }

    #[test]
    #[ignore = "daily"]
    fn guest_equipment_and_item_use_shape_native_movement() {
        use crate::game::native_entity_refs::tests::with_game;
        use sunrise_items::items::ItemStack;
        use sunrise_level::chunk::Chunk;
        use {
            crate::game::server_side::native_item_places::tests::open_to_lan,
            sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
        };

        with_game(|game| {
            game.with_turn(|game, lp| {
                open_to_lan(game, lp);
                lp.lv
                    .streaming
                    .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(1, 63, 1, stone).unwrap();
                let mut guest = guest(1);
                guest.loaded = true;
                let uuid = guest.uuid;
                crate::game::server_side::native_guest_turn_tests::list_guest(game, guest);
                let body = PlayerMotion::new(game.motion, Vec3::new(1.5, 64.0, 1.5));
                crate::game::server_side::native_guest_turn_tests::give_guest_body(
                    game, 1, body, true,
                );
                let host = game.server.lan.as_ref().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, 1)
                    .unwrap()
                    .common
                    .offhand = Some(ItemStack::new("minecraft:bow", 1));
                let player = game.player(lp, uuid).unwrap();

                let run =
                    |game: &mut crate::game::ServerGame<'_>,
                     lp: &mut crate::game::server_side::ServerTurn| {
                        let mut forward = input(1.0, 0.0);
                        forward.sprint = true;
                        game.player_simulate_move(lp, player, forward).unwrap()
                    };
                let free = run(game, lp);
                game.as_player(lp, 1, |_game, lp| {
                    lp.common.pl.using = Some((shield::OFFHAND_SLOT, 0))
                })
                .unwrap();
                let using = run(game, lp);
                assert!(free.sprinting && !using.sprinting);
                assert!(using.position[2] > 1.5 && using.position[2] < free.position[2]);

                game.as_player(lp, 1, |_game, lp| lp.common.pl.using = None)
                    .unwrap();
                crate::game::server_side::native_guest_turn_tests::with_guest_body(
                    game,
                    1,
                    |parts| {
                        parts.body.set_position([1.5, 80.0, 1.5]);
                        parts.body.set_on_ground(false);
                    },
                );
                let jump =
                    |game: &mut crate::game::ServerGame<'_>,
                     lp: &mut crate::game::server_side::ServerTurn| {
                        let mut jump = input(0.0, 0.0);
                        jump.jump = true;
                        jump.velocity = Some([0.0, -0.4, 0.0]);
                        game.player_simulate_move(lp, player, jump).unwrap()
                    };
                let fall = jump(game, lp);
                let host = game.server.lan.as_ref().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, 1)
                    .unwrap()
                    .common
                    .armor[1] = Some(ItemStack::new("minecraft:elytra", 1));
                let glide = jump(game, lp);
                assert_eq!(fall.velocity[2], 0.0);
                assert!(glide.velocity[2] > 0.0 && glide.velocity[1] > fall.velocity[1]);
                let host = game.server.lan.as_ref().unwrap();
                let live = game.server.players.by_conn(host, 1).unwrap().body_view();
                assert!(!live.body.motion().unwrap().fall_flying);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_movement_preview_uses_the_guests_damage_immunity() {
        use crate::game::native_entity_refs::tests::with_game;
        use std::cell::Cell;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::health::DamageHooks;
        use {
            crate::game::server_side::native_item_places::tests::open_to_lan,
            sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
        };

        // The movement result doesn't expose health. Observe committed damage to the
        // simulated body through its game-owned hook table, not through the live guest.
        thread_local! {
            static HITS: Cell<u32> = const { Cell::new(0) };
        }
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_bots::tests::guest_movement_preview_uses_the_guests_damage_immunity",
            || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        open_to_lan(game, lp);
                        // The fixture hasn't opened a world to bind its item predicates to the
                        // level's damage types yet.
                        let mut items = world_items!(game).clone();
                        std::sync::Arc::make_mut(&mut items.enchantments)
                            .bind_damage_catalog(&game.health_resources.damage);
                        game.server_items = Some(std::sync::Arc::new(items));
                        lp.lv
                            .streaming
                            .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                        let magma = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:magma_block")
                            .unwrap();
                        lp.common.lv.world.set(1, 63, 1, magma).unwrap();
                        let at = Vec3::new(1.5, 64.0, 1.5);
                        let mut guest = guest(1);
                        guest.loaded = true;
                        let mut body = PlayerMotion::new(game.motion, at);
                        body.entity_id = guest.entity_id;
                        let uuid = guest.uuid;
                        crate::game::server_side::native_guest_turn_tests::list_guest(game, guest);
                        crate::game::server_side::native_guest_turn_tests::give_guest_body(
                            game, 1, body, true,
                        );
                        let player = game.player(lp, uuid).unwrap();
                        game.damage_hooks = DamageHooks {
                            post: Some(|_, _, _| HITS.with(|hits| hits.set(hits.get() + 1))),
                            ..DamageHooks::NONE
                        };
                        let preview = |game: &mut crate::game::ServerGame<'_>,
                                       lp: &mut crate::game::server_side::ServerTurn| {
                            let mut falling = input(0.0, 0.0);
                            falling.velocity = Some([0.0, -0.08, 0.0]);
                            let preview = game.player_simulate_move(lp, player, falling).unwrap();
                            assert!(preview.on_ground);
                            HITS.replace(0)
                        };
                        assert_eq!(preview(game, lp), 1, "magma hurts the unprotected preview");

                        let mut boots = ItemStack::new("minecraft:leather_boots", 1);
                        boots.enchant("minecraft:frost_walker", 1);
                        let host = game.server.lan.as_ref().unwrap();
                        game.server
                            .players
                            .by_conn_mut(host, 1)
                            .unwrap()
                            .common
                            .armor[3] = Some(boots);
                        assert_eq!(game.server.players.actor_conn(), None);
                        assert_eq!(
                            preview(game, lp),
                            0,
                            "only the unswapped guest wears Frost Walker"
                        );
                    });
                })
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn player_simulate_move_hears_living_travel_edits() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::{Flow, Hooks, LivingTravelEvent, LoopContext};
        use sunrise_level::chunk::Chunk;
        use {
            crate::game::server_side::native_item_places::tests::open_to_lan,
            sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
        };

        struct Boost;
        #[mod_api::__subscriptions]
        impl Hooks for Boost {
            fn living_travel(
                &self,
                _: &dyn LoopContext,
                event: &mut LivingTravelEvent<'_>,
            ) -> Flow {
                event.velocity[0] += 0.5;
                Flow::Continue
            }
        }

        with_game(|game| {
            game.with_turn(|game, lp| {
                open_to_lan(game, lp);
                lp.lv
                    .streaming
                    .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                let mut guest = guest(1);
                guest.loaded = true;
                let uuid = guest.uuid;
                crate::game::server_side::native_guest_turn_tests::list_guest(game, guest);
                let body = PlayerMotion::new(game.motion, Vec3::new(1.5, 64.0, 1.5));
                crate::game::server_side::native_guest_turn_tests::give_guest_body(
                    game, 1, body, false,
                );
                let player = game.player(lp, uuid).unwrap();

                let plain = game
                    .player_simulate_move(lp, player, input(0.0, 0.0))
                    .unwrap();
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new("boost", Box::new(Boost))].into();
                let boosted = mod_platform::testing::with_mods(mods, || {
                    game.player_simulate_move(lp, player, input(0.0, 0.0))
                        .unwrap()
                });
                assert!(
                    (boosted.position[0] - (plain.position[0] + 0.5)).abs() < 1e-6,
                    "expected living_travel velocity edit in simulated move: plain={:?} boosted={:?}",
                    plain.position,
                    boosted.position
                );
            });
        });
    }

    #[test]
    fn boxes_round_trip_and_bad_boxes_are_refused() {
        let b = [0.0, 1.0, 2.0, 3.0, 4.5, 6.0];
        let bounds = aabb_of(b).unwrap();
        assert_eq!(bounds.min_position().components(), [0.0, 1.0, 2.0]);
        assert_eq!(bounds.max_position().components(), [3.0, 4.5, 6.0]);
        assert!(aabb_of([1.0, 0.0, 0.0, 0.0, 1.0, 1.0]).is_none());
        assert!(aabb_of([0.0, f64::NAN, 0.0, 1.0, 1.0, 1.0]).is_none());
    }
}
