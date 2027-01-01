//! `entity_size` (`EntityEvent.Size`): vanilla's `Entity.refreshDimensions` lets a listener
//! change the size it just computed, whenever the pose changes and from the constructor; a
//! player's standing, crouching and swimming candidates are also resolved before its motion, for
//! the pose fit tests.
//! Sunrise computes a mob's size from its state (`Mob::dims`) and keeps a player's in its body
//! (`PlayerMotion::refresh_dimensions`), so the hook is asked here instead: a pass tells it each
//! entity whose pose or vanilla size changed since it was last asked (or that was never asked,
//! the constructor's call), and keeps the answer on the entity (`pose::SizeAnswer`) for as long
//! as that pose and vanilla size hold. The server's mobs are asked before and after their ticks,
//! and its other entities (items, minecarts, boats, projectiles, armor stands, TNT, falling
//! blocks, orbs, rockets, tridents, displays, markers, interactions, end crystals...) at the same
//! passes, standing, each keeping the answer its box takes; a guest's body once per server tick,
//! with its candidates, before its motion; the client's own body for its candidates before its
//! tick and for its current pose after it.
//! A client's copy of any server entity (a mob, a minecart, an armor stand, a display...) asks
//! where a client's `refreshDimensions` runs: from its constructor, before `entity_constructing`;
//! after a synched value that refreshes it (`Entity.onSyncedDataUpdated(DATA_POSE)`, and a
//! kind's own: a baby flag, a cube's size, an armor stand's flags, an interaction's width);
//! and from its tick, where a mob applies a new `minecraft:scale`
//! (`LivingEntity.refreshDirtyAttributes`) and a shulker moves its lid
//! (`Shulker.onPeekAmountChange`). A mob keeps its answer, and other copies keep theirs on
//! their tracking row (`remote::Tracked`); the copy's box follows it.

use crate::game::ServerGame;
use mod_api::Pose;
use sunrise_gameplay_common::game::entity::Entity;
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_sim::lan::PlayerBodies;
use sunrise_sim::pose::SizeAnswer;
use sunrise_sim::store::{column::SlotColumn, key::EntityKey, occupant::ServerOccupant};

type ServerTurn = crate::game::server_side::ServerTurn;

impl ServerGame<'_> {
    /// The server's mobs whose pose or size changed since they were last asked.
    pub(in crate::game) fn native_mob_sizes(&mut self, lp: &mut ServerTurn) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            let (pose, vanilla, previous) = (m.pose(), m.vanilla_dims(), m.size_answer);
            let Some((id, at)) = lp
                .common
                .lv
                .store
                .base(key)
                .map(|base| (base.id.get(), base.position()))
            else {
                continue;
            };
            if let Some(answer) = self.ask_entity_size(lp, id, pose, vanilla, previous)
                && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
            {
                m.size_answer = Some(answer);
                let (width, height, eye) = m.dims();
                let bounds = m.bounds_at(at);
                self.edit_server(lp).set_bounds(
                    ServerOccupant::Entity(key),
                    width as f32,
                    height as f32,
                    eye as f32,
                    bounds,
                );
            }
        }
    }

    /// The server's entities other than mobs whose vanilla size changed since they were last
    /// asked, or that were never asked (the constructor's call), standing.
    pub(in crate::game) fn native_entity_sizes(&mut self, lp: &mut ServerTurn) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        self.ask_column_sizes(lp, |b| &mut b.items);
        self.ask_column_sizes(lp, |b| &mut b.orbs);
        self.ask_column_sizes(lp, |b| &mut b.boats);
        self.ask_column_sizes(lp, |b| &mut b.carts);
        self.ask_column_sizes(lp, |b| &mut b.armor_stands);
        self.ask_column_sizes(lp, |b| &mut b.tnts);
        self.ask_column_sizes(lp, |b| &mut b.falling);
        self.ask_column_sizes(lp, |b| &mut b.projectiles);
        self.ask_column_sizes(lp, |b| &mut b.rockets);
        self.ask_column_sizes(lp, |b| &mut b.tridents);
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .others
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            let Some(e) = lp.common.lv.bodies.others.get(key) else {
                continue;
            };
            let previous = e.size_answer;
            let Some(vanilla) = e.vanilla_dimensions() else {
                continue;
            };
            let Some(id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
                continue;
            };
            if let Some(answer) = self.ask_entity_size(lp, id, Pose::Standing, vanilla, previous)
                && let Some(e) = lp.common.lv.bodies.others.get_mut(key)
            {
                e.size_answer = Some(answer);
                if let Some(bounds) = e.display_marker_or_interaction_bounds() {
                    self.edit_server(lp).set_bounds(
                        ServerOccupant::Entity(key),
                        0.0,
                        0.0,
                        0.0,
                        bounds,
                    );
                }
            }
        }
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .crystals
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            let Some(c) = lp.common.lv.bodies.crystals.get(key) else {
                continue;
            };
            let previous = c.size_answer;
            let vanilla = sunrise_gameplay_common::game::dragon_common::Crystal::DIMENSIONS;
            let Some(id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
                continue;
            };
            if let Some(answer) = self.ask_entity_size(lp, id, Pose::Standing, vanilla, previous)
                && let Some(c) = lp.common.lv.bodies.crystals.get_mut(key)
            {
                c.size_answer = Some(answer);
                let bounds = c.bounds();
                self.edit_server(lp)
                    .set_bounds(ServerOccupant::Entity(key), 0.0, 0.0, 0.0, bounds);
            }
        }
    }

    /// One family's bodies that keep a size answer: ask each, standing, and keep the answer.
    fn ask_column_sizes<T: Entity>(
        &mut self,
        lp: &mut ServerTurn,
        column: fn(&mut LevelBodies) -> &mut SlotColumn<T>,
    ) {
        let asked: Vec<(EntityKey, [f32; 3], Option<SizeAnswer>)> =
            column(&mut lp.common.lv.bodies)
                .iter()
                .filter_map(|(key, e)| Some((key, e.vanilla_dimensions()?, e.size_answer())))
                .collect();
        for (key, vanilla, previous) in asked {
            let Some(id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
                continue;
            };
            let Some(at) = lp.common.lv.store.base(key).map(|base| base.position()) else {
                continue;
            };
            if let Some(answer) = self.ask_entity_size(lp, id, Pose::Standing, vanilla, previous)
                && let Some(e) = column(&mut lp.common.lv.bodies).get_mut(key)
            {
                e.set_size_answer(answer);
                let bounds = e.bounds_at(at);
                self.edit_server(lp)
                    .set_bounds(ServerOccupant::Entity(key), 0.0, 0.0, 0.0, bounds);
            }
        }
    }

    /// Each guest's body on the server, once a tick.
    pub(in crate::game::server_side) fn native_guest_sizes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::EntitySize) {
            return;
        }
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let asked: Vec<_> = host
            .hub
            .guests
            .as_slice()
            .iter()
            .filter_map(|guest| {
                let body = players.body_view(guest.player)?.body.motion()?;
                let answer = self.ask_body_size(lp, guest.entity_id as u32, body);
                Some((
                    guest.player,
                    answer,
                    self.body_fit_sizes(
                        lp,
                        guest.entity_id as u32,
                        body,
                        answer.or(body.size_answer),
                    ),
                ))
            })
            .collect();
        let mut players = crate::game::server_side::players::ServerPlayers::new(
            &mut self.server.players,
            &mut lp.common.pl,
            &mut lp.pl,
        );
        for (key, answer, fit_sizes) in asked {
            if let Some(mut parts) = players.body_parts(key)
                && let Some(body) = parts.body.motion_mut()
            {
                if let Some(answer) = answer {
                    sunrise_gameplay_common::game::CommonGame::apply_body_size(body, answer);
                }
                body.pose_fit_sizes = fit_sizes;
            }
        }
    }
}

use sunrise_gameplay_common::game::entity_sizes_common::EntitySizesCommonGameExt1 as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use crate::game::native_entity_refs::tests::with_game;
    use mod_api::{EntitySizeEvent, Hooks, Host, Pose};
    use std::sync::{Arc, Mutex};
    use sunrise_gameplay_common::game::{
        SideGame as _, collision_source::CollisionSourceGameExt1 as _,
        entity_sizes_common::EntitySizesCommonGameExt1 as _,
    };

    pub(in crate::game) type Calls = Arc<Mutex<Vec<(Pose, [f32; 3], [f32; 3])>>>;

    pub(in crate::game) struct Grow(pub(in crate::game) Calls);

    #[mod_api::__subscriptions]
    impl Hooks for Grow {
        fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push((event.pose, event.old_size, *event.size));
            event.size[0] *= 2.0;
            event.size[1] *= 2.0;
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_listeners_size_sizes_the_mobs_box_until_vanilla_changes_it() {
        let calls = Calls::default();
        let mods = vec![mod_api::ModEntry::new(
            "grow",
            Box::new(Grow(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let id = game
                        .spawn_mob_spawned(
                            lp,
                            "cow",
                            [1.0, 70.0, 3.0],
                            sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                        )
                        .unwrap();
                    let key = super::super::native_mob_refs::mob_key(lp, id).unwrap();
                    let vanilla = mob_at(lp, key).vanilla_dims();
                    game.native_mob_sizes(lp);
                    let grown = [vanilla[0] * 2.0, vanilla[1] * 2.0, vanilla[2]];
                    let m = &mob_at(lp, key);
                    assert_eq!((m.width(), m.height()), (grown[0], grown[1]));
                    assert_eq!(m.eye_height(), f64::from(vanilla[2]));
                    assert!(
                        (m.bounds(base_of(lp, key)).size().y - f64::from(grown[1])).abs() < 1e-9
                    );
                    // Asked once for a pose and vanilla size, from the constructor's.
                    game.native_mob_sizes(lp);
                    assert_eq!(
                        calls.lock().unwrap().as_slice(),
                        &[(m_pose(game, lp, key), vanilla, vanilla)]
                    );
                    // Grown down to a baby: asked again, from the size it had.
                    game.with_mob_turn(lp, key, |t| {
                        sunrise_sim::mobs::finalize::set_baby(t.mob, t.base, t.synced, true)
                    })
                    .unwrap();
                    game.native_mob_sizes(lp);
                    let calls = calls.lock().unwrap();
                    assert_eq!(calls.len(), 2);
                    assert_eq!(calls[1].1, grown);
                    assert_eq!(calls[1].2, mob_at(lp, key).vanilla_dims());
                })
            })
        });
    }

    pub(in crate::game) struct SetSize(pub(in crate::game) Arc<Mutex<[f32; 3]>>);

    #[mod_api::__subscriptions]
    impl Hooks for SetSize {
        fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
            *event.size = *self.0.lock().unwrap();
        }
    }

    #[test]
    #[ignore = "daily"]
    fn invalid_size_answers_leave_the_mobs_default_box() {
        let size = Arc::new(Mutex::new([1.0; 3]));
        let mods = vec![mod_api::ModEntry::new(
            "set_size",
            Box::new(SetSize(size.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let id = game
                        .spawn_mob_spawned(
                            lp,
                            "cow",
                            [1.0, 70.0, 3.0],
                            sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                        )
                        .unwrap();
                    let key = super::super::native_mob_refs::mob_key(lp, id).unwrap();
                    let vanilla = mob_at(lp, key).vanilla_dims();
                    let default_dims = mob_at(lp, key).dims();
                    for invalid in [
                        f32::NAN,
                        f32::INFINITY,
                        f32::NEG_INFINITY,
                        -1.0,
                        32.001,
                        1e30,
                    ] {
                        for axis in 0..3 {
                            let mut answer = vanilla;
                            answer[axis] = invalid;
                            *size.lock().unwrap() = answer;
                            mob_mut(lp, key).size_answer = None;
                            game.native_mob_sizes(lp);
                            let mob = &mob_at(lp, key);
                            assert_eq!(mob.size_answer.unwrap().effective(), vanilla, "{answer:?}");
                            assert_eq!(mob.dims(), default_dims, "{answer:?}");
                        }
                    }
                    // The reported crash input must never become a pathfinding extent.
                    *size.lock().unwrap() = [1e30; 3];
                    mob_mut(lp, key).size_answer = None;
                    game.native_mob_sizes(lp);
                    assert_eq!(mob_at(lp, key).dims(), default_dims);
                    // Both endpoints are valid: zero-size entities are vanilla too.
                    for accepted in [0.0, 32.0] {
                        *size.lock().unwrap() = [accepted; 3];
                        mob_mut(lp, key).size_answer = None;
                        game.native_mob_sizes(lp);
                        assert_eq!(
                            mob_at(lp, key).dims(),
                            (accepted.into(), accepted.into(), accepted.into())
                        );
                    }
                    *size.lock().unwrap() = [0.0; 3];
                    mob_mut(lp, key).size_answer = None;
                    for _ in 0..4 {
                        game.native_mob_sizes(lp);
                        let mob = &mob_at(lp, key);
                        let path_mob = mob.path_mob(base_of(lp, key), synced_of(lp, key));
                        assert_eq!((path_mob.width, path_mob.height), (0.0, 0.0));
                        let view = game.at_ref(lp);
                        let world = view.mob_world_base(&[]);
                        assert!(world.no_collision(mob.bounds(base_of(lp, key))));
                        use sunrise_sim::mobs::path::{Evaluator, Finder};
                        for evaluator in [Evaluator::Walk, Evaluator::Swim { breach: true }] {
                            let finder = Finder::new(&world, &path_mob, evaluator);
                            let _ = finder.walk_path_type(1, 70, 3);
                            let _ = finder.find(&[[3, 70, 3]], 8.0, 0, 32);
                        }
                    }
                })
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn partial_collision_sizes_complete_navigation() {
        // Resource loading and the shared mod fixture lock are not navigation.
        // Start the deadline only once the fixture is ready, while keeping it
        // outside the worker so a saturated collision loop still fails boundedly.
        let (ready, started) = std::sync::mpsc::channel();
        let (done, result) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let size = Arc::new(Mutex::new([0.0; 3]));
            let mods = vec![mod_api::ModEntry::new(
                "set_size",
                Box::new(SetSize(size.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        ready.send(()).unwrap();
                        use sunrise_sim::mobs::path::{Evaluator, Finder, PathType};
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                        let registry = &game.pack.assets.registry;
                        let stone = registry.default_state("minecraft:stone").unwrap();
                        let fence = registry.default_state("minecraft:oak_fence").unwrap();
                        for x in 0..4 {
                            for z in 0..4 {
                                lp.common.lv.world.set(x, 69, z, stone).unwrap();
                            }
                        }
                        lp.common.lv.world.set(0, 70, 0, fence).unwrap();
                        // At the block corner, even subnormal widths remain represented
                        // in the box's x/z extents; the fence post is not on the route.
                        let id = game
                            .spawn_mob_spawned(
                                lp,
                                "cow",
                                [0.0, 70.0, 0.0],
                                sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                            )
                            .unwrap();
                        let key = super::super::native_mob_refs::mob_key(lp, id).unwrap();
                        let vanilla = mob_at(lp, key).vanilla_dims();
                        for answer in [[0.0; 3], [1e-30; 3], [1e-45; 3], vanilla] {
                            *size.lock().unwrap() = answer;
                            mob_mut(lp, key).size_answer = None;
                            game.native_mob_sizes(lp);
                            let mut mob =
                                mob_at(lp, key).path_mob(base_of(lp, key), synced_of(lp, key));
                            mob.on_ground = true;
                            let view = game.at_ref(lp);
                            let world = view.mob_world_base(&[]);
                            let finder = Finder::new(&world, &mob, Evaluator::Walk);
                            assert_eq!(finder.walk_path_type(0, 70, 0), PathType::Fence);
                            let path = finder.find(&[[2, 70, 0]], 8.0, 0, 32);
                            assert!(path.is_some(), "{answer:?}");
                        }
                        let id = game
                            .spawn_mob_spawned(
                                lp,
                                "silverfish",
                                [0.99, 70.0, 0.921591],
                                sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                            )
                            .unwrap();
                        let key = super::super::native_mob_refs::mob_key(lp, id).unwrap();
                        mob_mut(lp, key).extra.model_scale = 0.0625;
                        *size.lock().unwrap() = mob_at(lp, key).vanilla_dims();
                        game.native_mob_sizes(lp);
                        let mut mob =
                            mob_at(lp, key).path_mob(base_of(lp, key), synced_of(lp, key));
                        mob.on_ground = true;
                        assert!((mob.width - 0.025).abs() < 1e-8);
                        assert!((mob.height - 0.01875).abs() < 1e-8);
                        let view = game.at_ref(lp);
                        let world = view.mob_world_base(&[]);
                        let finder = Finder::new(&world, &mob, Evaluator::Walk);
                        assert_eq!(finder.walk_path_type(0, 70, 0), PathType::Fence);
                        assert!(finder.find(&[[-1, 70, 0]], 8.0, 0, 32).is_some());
                    })
                });
            });
            done.send(()).unwrap();
        });
        started.recv().expect("navigation fixture must initialize");
        result
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("partial-collision navigation must finish within 30 seconds");
        worker.join().unwrap();
    }

    pub(in crate::game) struct ShortCrouch(pub(in crate::game) Arc<std::sync::atomic::AtomicUsize>);

    #[mod_api::__subscriptions]
    impl Hooks for ShortCrouch {
        fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if event.pose == Pose::Crouching {
                event.size[1] = event.size[0] / 0.6 * 0.8;
                event.size[2] = event.size[0];
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn pose_fit_uses_the_resolved_crouch_size_including_cloned_motion() {
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::{
            motion::{MotionWorld, PlayerMotion},
            pose::Pose as MotionPose,
        };
        for subscribed in [false, true] {
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mods: mod_api::Mods = if subscribed {
                vec![mod_api::ModEntry::new(
                    "short_crouch",
                    Box::new(ShortCrouch(calls.clone())),
                )]
                .into()
            } else {
                Vec::new().into()
            };
            mod_platform::testing::with_mods(mods, || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap();
                        lp.common.lv.world.set(0, 65, 0, stone).unwrap();
                        let console = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5));
                        game.hold_console_body(lp, Box::new(console));
                        crate::game::native_entity_refs::tests::bind_local_player(game, lp, 1, 1);
                        let mut body = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5));
                        body.shift_key_down = true;
                        body.pose_fit_sizes = game.body_fit_sizes(lp, 1, &body, None);
                        assert_eq!(body.pose_fit_sizes.iter().any(Option::is_some), subscribed);
                        assert_eq!(
                            calls.load(std::sync::atomic::Ordering::Relaxed),
                            if subscribed { 3 } else { 0 }
                        );
                        body.size_answer = body.pose_fit_sizes[0];
                        body.pose_fit_sizes = game.body_fit_sizes(lp, 1, &body, body.size_answer);
                        assert_eq!(
                            calls.load(std::sync::atomic::Ordering::Relaxed),
                            if subscribed { 5 } else { 0 }
                        );
                        // Motion snapshots own their candidate answers, not a pointer into Game.
                        let mut restored = body.clone();
                        assert_eq!(restored.pose_fit_sizes, body.pose_fit_sizes);
                        body.pose_fit_sizes = [None; 3];
                        let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                        let side = game_side!(lp; game);
                        let mut world = MotionWorld {
                            side: &side,
                            entities: &[],
                            player: &mut restored,
                            scene: &mut lp.common.lv.world,
                            assets: &game.common.pack.assets,
                            collision_binding: game.common.collision,
                            resources: game.common.motion,
                            game_time: game.common.level_data.game_time,
                            health_rules: game.common.level_data.health_rules,
                            health: &game.common.health_resources,
                            tag_items: None,
                            damage_tags: &damage_tags,
                            loop_context: &game.common.loop_context,
                            damage_hooks: &game.common.damage_hooks,
                            block_registries: Some(&game.common.pack.block_registries),
                        };
                        assert_eq!(
                            world.can_fit_pose(MotionPose::Crouching).unwrap(),
                            subscribed
                        );
                        world.update_local_crouching().unwrap();
                        assert_eq!(world.player.local_crouching, subscribed);
                        world.update_player_pose().unwrap();
                        assert_eq!(
                            world.player.pose,
                            if subscribed {
                                MotionPose::Crouching
                            } else {
                                MotionPose::Swimming
                            }
                        );
                        if subscribed {
                            assert_eq!(world.player.dimensions.height, 0.8);
                            // A scale change after prefill refuses the old candidate answer.
                            let key = world.player.attributes.key("minecraft:scale").unwrap();
                            let handle = world
                                .player
                                .attributes
                                .get_instance(Some(key))
                                .unwrap()
                                .unwrap();
                            world
                                .player
                                .attributes
                                .edit(&handle, |value, observer| {
                                    value.set_base_value(0.9, observer)
                                })
                                .unwrap();
                            assert!(!world.can_fit_pose(MotionPose::Crouching).unwrap());
                        }
                    })
                })
            });
        }
    }

    pub(in crate::game::server_side) fn m_pose(
        _game: &crate::game::ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) -> Pose {
        mob_at(lp, key).pose()
    }

    pub(in crate::game::server_side) fn mob_at(
        lp: &crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) -> &sunrise_sim::mobs::Mob {
        lp.common.lv.bodies.mobs.get(key).unwrap()
    }

    pub(in crate::game::server_side) fn base_of(
        lp: &crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) -> &sunrise_sim::store::base::EntityBase {
        lp.common.lv.store.base(key).unwrap()
    }

    pub(in crate::game::server_side) fn synced_of(
        lp: &crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) -> sunrise_sim::mobs::MobSyncedRef<'_> {
        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap()
    }

    pub(in crate::game::server_side) fn mob_mut(
        lp: &mut crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) -> &mut sunrise_sim::mobs::Mob {
        lp.common.lv.bodies.mobs.get_mut(key).unwrap()
    }

    pub(in crate::game::server_side) fn admit(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: sunrise_core::geometry::Vec3,
        insert: impl FnOnce(
            &mut sunrise_gameplay_common::game::resident_state::LevelBodies,
            sunrise_sim::store::key::EntityKey,
        ),
    ) -> (u32, sunrise_sim::store::key::EntityKey) {
        use sunrise_core::geometry::{Aabb, Vec3};
        use sunrise_sim::store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
            entity_store::FamilyBody,
        };
        let id = game.take_entity_id();
        let kind = mod_api::__private::resolved_entity_type_key(kind).unwrap();
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        let bounds = Aabb::new(at, Vec3::new(at.x + 1.0, at.y + 1.0, at.z + 1.0));
        let key = crate::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            insert,
        )
        .unwrap();
        if let Some(real) = body_box(&lp.common.lv.bodies, key, at) {
            game.edit_server(lp).set_bounds(
                sunrise_sim::store::occupant::ServerOccupant::Entity(key),
                0.0,
                0.0,
                0.0,
                real,
            );
        }
        (id, key)
    }

    fn body_box(
        bodies: &sunrise_gameplay_common::game::resident_state::LevelBodies,
        key: sunrise_sim::store::key::EntityKey,
        at: sunrise_core::geometry::Vec3,
    ) -> Option<sunrise_core::geometry::Aabb> {
        use sunrise_gameplay_common::game::entity::Entity;
        bodies
            .items
            .get(key)
            .map(|e| e.bounds_at(at))
            .or_else(|| bodies.orbs.get(key).map(|e| e.bounds_at(at)))
            .or_else(|| bodies.boats.get(key).map(|e| e.bounds_at(at)))
            .or_else(|| bodies.carts.get(key).map(|e| e.bounds_at(at)))
            .or_else(|| bodies.armor_stands.get(key).map(|e| e.bounds_at(at)))
            .or_else(|| bodies.tnts.get(key).map(|e| e.bounds_at(at)))
            .or_else(|| bodies.falling.get(key).map(|e| e.bounds_at(at)))
            .or_else(|| bodies.projectiles.get(key).map(|e| e.bounds_at(at)))
            .or_else(|| bodies.rockets.get(key).map(|e| e.bounds_at(at)))
            .or_else(|| bodies.tridents.get(key).map(|e| e.bounds_at(at)))
    }

    /// Each client-copy test boots the normal resource loader, which replaces process-wide
    /// tables (block namespaces, points of interest): run it in a fresh child process.
    pub(in crate::game) fn in_fresh_process(test: &str) -> bool {
        crate::game::native_entity_refs::tests::run_fresh_cases(
            &format!("game::server_side::entity_sizes::tests::{test}"),
            "SUNRISE_TEST_CLIENT_COPY_SIZE",
            &[test],
        )
    }

    /// What a client's listeners saw: each `entity_size` call as (entity, pose, old size, new
    /// size), and the order of the size and constructing calls.
    #[derive(Default)]
    pub(in crate::game) struct Seen {
        pub(in crate::game) sizes: Vec<(u32, Pose, [f32; 3], [f32; 3])>,
        pub(in crate::game) order: Vec<String>,
    }

    /// Records every call, and doubles the width and height.
    pub(in crate::game) struct Log(pub(in crate::game) Arc<Mutex<Seen>>);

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

    /// The listener's answer for `size`: width and height doubled.
    fn doubled([width, height, eye]: [f32; 3]) -> [f32; 3] {
        [width * 2.0, height * 2.0, eye]
    }

    /// A server game with `Log` listening (`seen`), or with no listener at all.
    pub(in crate::game::server_side) fn with_server(
        listen: bool,
        test: impl FnOnce(
            &mut crate::game::ServerGame<'_>,
            &mut crate::game::server_side::ServerTurn,
            &Mutex<Seen>,
        ),
    ) {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let mods: mod_api::Mods = if listen {
            vec![mod_api::ModEntry::new("log", Box::new(Log(seen.clone())))].into()
        } else {
            Vec::new().into()
        };
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| game.with_turn(|game, lp| test(game, lp, &seen)))
        });
    }

    /// The box `EntityDimensions.makeBoundingBox` makes for `width` by `height` at `at`.
    pub(in crate::game::server_side) fn made_box(
        at: sunrise_core::geometry::Vec3,
        [width, height, _]: [f32; 3],
    ) -> [[f64; 3]; 2] {
        let half = f64::from(width / 2.0);
        [
            [at.x - half, at.y, at.z - half],
            [at.x + half, at.y + f64::from(height), at.z + half],
        ]
    }

    pub(in crate::game::server_side) fn corners(b: sunrise_core::geometry::Aabb) -> [[f64; 3]; 2] {
        let (lo, hi) = (b.min_position(), b.max_position());
        [[lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]]
    }

    /// The server asks for every family, not only mobs (`EntityEvent.Size` from each
    /// constructor): an item, two minecarts, an armor stand, a snowball and a block display,
    /// each from its type's size, standing; a leash knot, whose box doesn't follow its size,
    /// isn't asked. Their boxes take the answer, and so does what a minecart collides with
    /// (another cart's box, `Mover::Cart`). An armor stand turned small asks again; nothing
    /// asks twice for a size already answered.
    #[test]
    #[ignore = "daily"]
    fn server_entities_ask_and_their_boxes_take_the_answer() {
        use sunrise_core::geometry::Vec3;
        use sunrise_gameplay_common::game::collision_source::Mover;
        use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart};
        use sunrise_sim::entities::ArmorStand;
        use sunrise_sim::projectiles::{Projectile, ProjectileKind};
        if in_fresh_process("server_entities_ask_and_their_boxes_take_the_answer") {
            return;
        }
        with_server(true, |game, lp, seen| {
            let (cart_at, other_at) = (Vec3::new(8.5, 70.0, 8.5), Vec3::new(10.0, 70.0, 8.5));
            let (cart_id, cart_key) = admit(game, lp, "minecraft:minecart", cart_at, |b, key| {
                b.carts
                    .insert(key, Minecart::new(CartKind::Rideable, cart_at));
            });
            let (other_id, other_key) =
                admit(game, lp, "minecraft:minecart", other_at, |b, key| {
                    b.carts
                        .insert(key, Minecart::new(CartKind::Rideable, other_at));
                });
            game.spawn_item(
                lp,
                sunrise_items::items::ItemStack::new("minecraft:stone", 1),
                [4.5, 70.0, 4.5],
                [0.0; 3],
                0,
            );
            let item_key = lp
                .common
                .lv
                .bodies
                .items
                .iter()
                .last()
                .map(|(key, _)| key)
                .unwrap();
            let item = base_of(lp, item_key).id.get();
            let stand_at = Vec3::new(2.5, 70.0, 6.5);
            let (stand_id, stand_key) =
                admit(game, lp, "minecraft:armor_stand", stand_at, |b, key| {
                    b.armor_stands.insert(key, ArmorStand::new(stand_at, 0.0));
                });
            let shot_at = Vec3::new(2.5, 70.0, 2.5);
            let shot = Projectile::new(ProjectileKind::Snowball, shot_at, None);
            let (shot_id, shot_key) = admit(game, lp, "minecraft:snowball", shot_at, |b, key| {
                b.projectiles.insert(key, shot);
            });
            let mut display_id = 0;
            for kind in ["minecraft:leash_knot", "minecraft:block_display"] {
                let at = Vec3::new(6.5, 70.0, 2.5);
                let other = crate::game::commands::OtherEntity {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    id: 0,
                    kind: kind.into(),
                    position: at,
                    yaw: 0.0,
                    pitch: 0.0,
                    knot_check: None,
                    interaction: None,
                };
                let (id, entry_key) = admit(game, lp, kind, at, |b, key| {
                    b.others.insert(key, other);
                });
                lp.common.lv.bodies.others.get_mut(entry_key).unwrap().id = id;
                if kind == "minecraft:block_display" {
                    display_id = id;
                }
            }
            game.native_entity_sizes(lp);
            // EntityType.ITEM: 0.25 by 0.25, eyes 0.2125; MINECART: 0.98 by 0.7, eyes 0.595;
            // ARMOR_STAND: 0.5 by 1.975, eyes 1.7775; SNOWBALL: 0.25 by 0.25, eyes 0.2125.
            let (item_size, cart, stand) = (
                [0.25, 0.25, 0.2125],
                [0.98, 0.7, 0.595],
                [0.5, 1.975, 1.7775],
            );
            let standing = |id, size| (id, Pose::Standing, size, size);
            assert_eq!(
                seen.lock().unwrap().sizes,
                [
                    standing(item, item_size),
                    standing(cart_id, cart),
                    standing(other_id, cart),
                    standing(stand_id, stand),
                    standing(shot_id, item_size),
                    // EntityType.BLOCK_DISPLAY: none. The knot isn't asked.
                    standing(display_id, [0.0; 3]),
                ]
            );
            let store = &lp.common.lv.store;
            let cart_box = made_box(cart_at, doubled(cart));
            assert_eq!(corners(store.bounds(cart_key).unwrap()), cart_box);
            let item_at = store.base(item_key).unwrap().position();
            assert_eq!(
                corners(store.bounds(item_key).unwrap()),
                made_box(item_at, doubled(item_size))
            );
            assert_eq!(
                corners(store.bounds(shot_key).unwrap()),
                made_box(shot_at, doubled(item_size))
            );
            assert_eq!(
                corners(store.bounds(stand_key).unwrap()),
                made_box(stand_at, doubled(stand))
            );
            // The other cart moves against the first one's answered box.
            let other_area = store
                .bounds(other_key)
                .unwrap()
                .inflate(Vec3::new(2.0, 2.0, 2.0));
            let solids = game.entity_collisions(
                lp,
                Mover::Cart {
                    id: other_id,
                    area: other_area,
                },
            );
            assert!(solids.iter().any(|b| corners(*b) == cart_box), "{solids:?}");
            // The same sizes again: nothing to ask. ArmorStand.setSmall refreshes its size.
            game.native_entity_sizes(lp);
            assert_eq!(seen.lock().unwrap().sizes.len(), 6);
            lp.common
                .lv
                .bodies
                .armor_stands
                .get_mut(stand_key)
                .unwrap()
                .small = true;
            game.native_entity_sizes(lp);
            assert_eq!(
                seen.lock().unwrap().sizes.last(),
                Some(&(
                    stand_id,
                    Pose::Standing,
                    doubled(stand),
                    [0.25, 0.9875, 0.9875]
                ))
            );
        });
    }

    /// A falling block's landing hurts what its box covers (`FallingBlockEntity.causeFallDamage`
    /// selects by `getBoundingBox`): an anvil whose answer doubled it hits a pig a block away,
    /// which its vanilla 0.98-wide box doesn't reach.
    #[test]
    #[ignore = "daily"]
    fn a_resized_falling_anvil_hits_what_its_answer_covers() {
        use sunrise_core::geometry::Vec3;
        if in_fresh_process("a_resized_falling_anvil_hits_what_its_answer_covers") {
            return;
        }
        with_server(true, |game, lp, _| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
            let at = Vec3::new(8.5, 64.0, 8.5);
            let pig = game
                .spawn_mob_spawned(
                    lp,
                    "pig",
                    [9.5, 64.0, 8.5],
                    sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let pig_key = super::super::native_mob_refs::mob_key(lp, pig).unwrap();
            let health = synced_of(lp, pig_key).health();
            let anvil = sunrise_gameplay_common::game::FallingBlock {
                size_answer: None,
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                blocks_building: true,
                state: game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:anvil")
                    .unwrap(),
                start_pos: sunrise_core::position::BlockPos::containing(at),
                previous: at,
                age: 1,
                no_gravity: false,
                portal: Default::default(),
                drop_item: true,
                fall_distance: 2.0,
                ground: sunrise_world::ground_support::GroundState::from_ground_flag(true),
                fire_ticks: 0,
                sync_delta: sunrise_sim::store::entity_store::SyncBits::EMPTY,
                stuck: Vec3::ZERO,
                damage: sunrise_sim::falling_block::Damage::anvil(),
                saved: None,
            };
            let (_, anvil_key) = admit(game, lp, "minecraft:falling_block", at, |b, key| {
                b.falling.insert(key, anvil);
            });
            game.native_entity_sizes(lp);
            let mut anvil = lp.common.lv.bodies.falling.remove(anvil_key).unwrap();
            game.falling_block_impact(lp, anvil_key, &mut anvil);
            let hurt = synced_of(lp, pig_key).health();
            assert!(hurt < health, "{hurt} < {health}");
        });
    }

    /// `AgeableMob.setAge` crossing to grown up refreshes the size (`DATA_BABY_ID` →
    /// `refreshDimensions`): a server calf that grows up in its tick asks once, from the size
    /// it had as a calf.
    #[test]
    #[ignore = "daily"]
    fn a_server_calf_asks_when_it_grows_up() {
        if in_fresh_process("a_server_calf_asks_when_it_grows_up") {
            return;
        }
        with_server(true, |game, lp, seen| {
            crate::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                lp,
                sunrise_core::position::ChunkPos::new(0, 0),
            );
            let id = game
                .spawn_mob_spawned(
                    lp,
                    "cow",
                    [8.5, 70.0, 8.5],
                    sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let key = super::super::native_mob_refs::mob_key(lp, id).unwrap();
            game.with_mob_turn(lp, key, |t| {
                sunrise_sim::mobs::finalize::set_baby(t.mob, t.base, t.synced, true)
            })
            .unwrap();
            let calf = mob_at(lp, key).vanilla_dims();
            // One tick from growing up (`AgeableMob.aiStep`: ++age).
            mob_mut(lp, key).extra.age = -1;
            game.native_mob_sizes(lp);
            game.tick_creature_entities(lp).unwrap();
            let key = super::super::native_mob_refs::mob_key(lp, id).unwrap();
            assert!(!mob_at(lp, key).is_baby(), "the calf grew up in its tick");
            // EntityType.COW: 0.9 by 1.4, eyes 1.3.
            let cow = [0.9, 1.4, 1.3];
            let calls: Vec<_> = seen
                .lock()
                .unwrap()
                .sizes
                .iter()
                .filter(|call| call.0 == id)
                .copied()
                .collect();
            assert_eq!(
                calls,
                [
                    (id, Pose::Standing, calf, calf),
                    (id, Pose::Standing, doubled(calf), cow),
                ]
            );
            assert_eq!(mob_at(lp, key).height(), 1.4_f32 * 2.0);
        });
    }

    /// No listener, no call: the server's entities keep no answer and their vanilla boxes.
    #[test]
    #[ignore = "daily"]
    fn without_a_listener_the_server_asks_nothing() {
        use sunrise_core::geometry::Vec3;
        use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart};
        if in_fresh_process("without_a_listener_the_server_asks_nothing") {
            return;
        }
        with_server(false, |game, lp, _| {
            let at = Vec3::new(8.5, 70.0, 8.5);
            let (_, cart_key) = admit(game, lp, "minecraft:minecart", at, |b, key| {
                b.carts.insert(key, Minecart::new(CartKind::Rideable, at));
            });
            game.native_mob_sizes(lp);
            game.native_entity_sizes(lp);
            assert_eq!(
                lp.common.lv.bodies.carts.get(cart_key).unwrap().size_answer,
                None
            );
            assert_eq!(
                corners(lp.common.lv.store.bounds(cart_key).unwrap()),
                made_box(at, [0.98, 0.7, 0.0])
            );
        });
    }
}
