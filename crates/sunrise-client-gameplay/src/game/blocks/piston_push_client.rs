//! Client-side local player movement, piston prediction (local player + driven boats),
//! shulker/shulker-box lid prediction (local player + all intersecting boats), and
//! moving-collider carry/shove prediction for the local player.
use super::move_gate::MoveWho;
use mod_api::__private::entity_types as vt;
use sunrise_core::geometry::{
    Aabb, Axis, COLLISION_EPSILON, Direction, Vec3, entity_collision_bounds,
};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::collision_source::Mover;
use sunrise_gameplay_common::game::entity::Entity;
use sunrise_gameplay_common::game::piston_push::{
    Body, Lid, Push, PushTarget, ShulkerPush,
    carrying::{
        SUPPORT_PROBE, cancel_shove_velocity, collect_sweeps, support_of, sweep_displacement,
        upright_tilt_clearance,
    },
    pushed_movement, shulker_lid,
};
use sunrise_level::collisions::{EntityCollisions, SceneCollisions, with_piston_noclip};
use sunrise_sim::entity_rules::EntityRules;
use sunrise_sim::motion::{BodyCollision, BodyMotion, BodyMove, MotionWorld};
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;
use sunrise_world::collision_context::CollisionContext;
use sunrise_world::entity_obstruction::EntityIdentity;
use sunrise_world::moving_colliders::{self, Prepared, Shove};
use sunrise_world::world_movement::{CollisionCheckRequest, no_world_collision};
use sunrise_world::{
    entity_move::MoverType, level::data::PushReaction, move_gate::MoveGate, piston_push,
};

thread_local! {
    static CLIENT_CARRY_HEIGHTS: std::cell::RefCell<Vec<f64>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl crate::game::ClientGame<'_> {
    /// Client arm of [`Game::side_move_local_player`]: `Entity.move(mover, …)`
    /// for the window's local player (no server guest-landing handoff).
    pub(in crate::game) fn client_move_local_player(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mover: MoverType,
        movement: Vec3,
        auto_jump: bool,
    ) -> sunrise_game_data::Result<Option<Vec3>> {
        let Some(player) = lp.common.pl.player.as_ref() else {
            return Ok(None);
        };
        let before = player.position;
        let entities = self.entity_collisions(lp, Mover::Player);
        let section_scope = self.player_section_scope(lp);
        let side_server = self.client_side_meta(&lp.common, &lp.pl);
        let Some(player) = lp.common.pl.player.as_mut() else {
            return Ok(None);
        };
        let side = client_game_side!(lp; self, side_server);
        let _sections = section_scope.map(|scope| scope.begin(&mut self.common.native_lifecycle));
        let tag_items = self
            .common
            .server_items
            .as_deref()
            .unwrap_or_else(|| self.common.res.items());
        let mut world = MotionWorld {
            side: &side,
            entities: &entities,
            player,
            scene: &mut lp.common.lv.world,
            assets: &self.common.pack.assets,
            collision_binding: self.common.collision,
            resources: self.common.motion,
            game_time: self.common.level_data.game_time,
            health_rules: self.common.level_data.health_rules,
            health: &self.common.health_resources,
            loop_context: &self.common.loop_context,
            damage_hooks: &self.common.damage_hooks,
            tag_items: Some(tag_items),
            damage_tags: self
                .client
                .remote
                .as_ref()
                .and_then(|r| r.tag_generation())
                .expect("a client level has synced tags"),
            block_registries: Some(&self.common.pack.block_registries),
        };
        let _ = world.move_ordinary(&mut MoveGate::new(), mover, movement, auto_jump, false)?;
        Ok(lp
            .common
            .pl
            .player
            .as_ref()
            .map(|player| player.position.subtract(before)))
    }

    /// Client arm of [`Game::side_push_piston_entities`]: predicts moving-piston
    /// pushes for the local player and client-driven boats, preserving collision,
    /// slime bounce, retracting-base correction, honey riding, and progressive
    /// piston collision advancement.
    pub(in crate::game) fn client_push_piston_entities(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pushes: Vec<Push>,
    ) {
        let Some(reach) = pushes
            .iter()
            .map(|(p, ..)| {
                let low = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
                Aabb::new(
                    low.add_vector(Vec3::new(-2.0, -2.0, -2.0)),
                    low.add_vector(Vec3::new(3.0, 3.0, 3.0)),
                )
            })
            .reduce(|a, b| a.union_bounds(b))
        else {
            return;
        };
        let index = self.common.build_piston_index(&lp.common);
        let player_step = lp
            .common
            .pl
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:step_height").ok())
            .map_or(0.6, |v| v as f32);
        let mut targets = Vec::new();
        if let Some(p) = lp.common.pl.player.as_ref().filter(|p| !p.spectator)
            && p.bounds().intersects(reach)
        {
            targets.push(PushTarget {
                hint: MoveWho::Player,
                id: p.entity_id as u32,
            });
        }
        let store = self.client.replica_store.view();
        for (key, boat) in lp.common.lv.bodies.boats.iter() {
            let Some(wire) = self.client.replicas.wire_of_key(key) else {
                continue;
            };
            if self.controls_boat(key)
                && boat.is_alive()
                && boat.get_piston_push_reaction() != PushReaction::IgnoreEntity
                && store.bounds(key).is_some_and(|b| b.intersects(reach))
            {
                targets.push(PushTarget {
                    hint: MoveWho::Entity(key),
                    id: wire.get(),
                });
            }
        }
        for push in pushes {
            let pos = push.0;
            self.client_push_for_piston(lp, push, &targets, player_step);
            self.common
                .advance_piston_collision(&mut lp.common, pos, &index);
        }
    }

    fn client_push_for_piston(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        (pos, piston, new_progress): Push,
        targets: &[PushTarget],
        player_step: f32,
    ) {
        let delta_progress = f64::from(new_progress - piston.progress);
        if delta_progress <= 0.0 {
            return;
        }
        let Some(bindings) = self.common.collision.pistons() else {
            return;
        };
        let Ok(state) = bindings.collision_related_state(piston.shape_state()) else {
            return;
        };
        let mut scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        let Ok(shape) =
            self.common
                .collision
                .collision_shape(&mut scene, state, [pos.x, pos.y, pos.z])
        else {
            return;
        };
        if shape.is_empty() {
            return;
        }
        let movement = piston.movement_direction();
        let boxes: Vec<Aabb> = shape.boxes().to_vec();
        let facts = self.common.res.facts();
        let slime = &*facts.get(piston.moved_state).name == "minecraft:slime_block";
        let honey = &*facts.get(piston.moved_state).name == "minecraft:honey_block";
        let sticky_top = if honey {
            let mut scene = SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: None,
            };
            self.common
                .collision
                .collision_shape(&mut scene, piston.moved_state, [pos.x, pos.y, pos.z])
                .ok()
                .and_then(|s| s.bounds())
                .map_or(0.0, |b| b.max_position().y)
        } else {
            0.0
        };
        let search = shape.bounds().map(|bounds| {
            piston_push::movement_search_area(
                piston_push::move_by_position_and_progress(pos, bounds, piston.shape_state()),
                movement,
                delta_progress,
            )
        });
        for &selected in targets {
            let Some(target) = self.client_resolve_push_target(lp, selected) else {
                continue;
            };
            let Some(body) = self.client_piston_body(lp, target, Some(pos), player_step) else {
                continue;
            };
            if search.is_some_and(|area| !area.intersects(body.bounds)) {
                continue;
            }
            let amount = piston_push::collided_amount(
                &boxes,
                pos,
                piston.shape_state(),
                new_progress,
                movement,
                body.bounds,
            );
            if slime && search.is_some_and(|area| area.intersects(body.bounds)) {
                self.client_bounce(lp, target, movement);
            }
            if amount > 0.0 {
                let step = piston_push::step_vector(movement);
                self.client_move_piston_target(
                    lp,
                    selected,
                    target,
                    body,
                    step.scale(amount),
                    movement,
                );
                if !piston.extending
                    && piston.source
                    && let Some(target) = self.client_resolve_push_target(lp, selected)
                    && let Some(after) = self.client_piston_body(lp, target, Some(pos), player_step)
                    && let Some(fix) = piston_push::fix_within_piston_base(
                        pos,
                        after.bounds,
                        movement,
                        delta_progress,
                    )
                {
                    let back = piston_push::step_vector(movement.opposite());
                    self.client_move_piston_target(
                        lp,
                        selected,
                        target,
                        after,
                        back.scale(fix),
                        movement,
                    );
                }
            }
        }
        // Vanilla selects honey passengers after all collided entities have moved.
        if honey && movement.normal()[1] == 0 {
            let area = piston_push::sticky_area(pos, piston.shape_state(), sticky_top);
            for &selected in targets {
                let Some(target) = self.client_resolve_push_target(lp, selected) else {
                    continue;
                };
                let Some(body) = self.client_piston_body(lp, target, Some(pos), player_step) else {
                    continue;
                };
                if piston_push::sticky_entity_selected(
                    area,
                    body.bounds,
                    body.piston_reaction,
                    body.on_ground,
                    body.supported,
                    body.position,
                ) {
                    self.client_move_piston_target(
                        lp,
                        selected,
                        target,
                        body,
                        piston_push::step_vector(movement).scale(delta_progress),
                        movement,
                    );
                }
            }
        }
    }

    fn client_resolve_push_target(
        &self,
        lp: &crate::game::ClientTurn,
        selected: PushTarget,
    ) -> Option<MoveWho> {
        match selected.hint {
            MoveWho::Player => lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|p| p.entity_id as u32 == selected.id)
                .map(|_| MoveWho::Player),
            MoveWho::Entity(_) => self.client_resolve_boat(lp, selected).map(MoveWho::Entity),
            _ => None,
        }
    }

    /// The boat a pick names, while its key is still live and its wire id still matches.
    fn client_resolve_boat(
        &self,
        lp: &crate::game::ClientTurn,
        selected: PushTarget,
    ) -> Option<EntityKey> {
        let MoveWho::Entity(key) = selected.hint else {
            return None;
        };
        let live = lp.common.lv.bodies.boats.contains(key)
            && self
                .client
                .replicas
                .wire_of_key(key)
                .is_some_and(|wire| wire.get() == selected.id)
            && self
                .client
                .replica_store
                .view()
                .base(key)
                .is_some_and(|base| !base.is_removed());
        live.then_some(key)
    }

    fn client_piston_body(
        &self,
        lp: &crate::game::ClientTurn,
        target: MoveWho,
        pos: Option<BlockPos>,
        player_step: f32,
    ) -> Option<Body> {
        let body = match target {
            MoveWho::Player => {
                let p = lp.common.pl.player.as_ref()?;
                if p.spectator {
                    return None;
                }
                Body {
                    bounds: p.bounds(),
                    position: p.position,
                    on_ground: p.ground.on_ground,
                    step_height: player_step,
                    piston_reaction: PushReaction::PushPull,
                    supported: pos.is_some() && p.ground.supporting_block == pos,
                }
            }
            MoveWho::Entity(key) => {
                if !lp.common.lv.bodies.boats.get(key)?.is_alive() {
                    return None;
                }
                self.common.listed_body(
                    self.client.replica_store.view(),
                    &lp.common.lv.bodies,
                    key,
                    pos,
                )?
            }
            _ => return None,
        };
        (body.piston_reaction != PushReaction::IgnoreEntity).then_some(body)
    }

    fn client_bounce(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        target: MoveWho,
        movement: Direction,
    ) {
        match target {
            MoveWho::Player => {
                if let Some(p) = lp.common.pl.player.as_mut() {
                    p.velocity = piston_push::bounce_velocity(movement, p.velocity);
                }
            }
            MoveWho::Entity(key) => {
                let Some(velocity) = self
                    .client
                    .replica_store
                    .view()
                    .base(key)
                    .map(|base| base.velocity)
                else {
                    return;
                };
                self.client_set_boat_velocity(
                    key,
                    piston_push::bounce_velocity(movement, velocity),
                );
            }
            _ => {}
        }
    }

    fn client_move_piston_target(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        selected: PushTarget,
        target: MoveWho,
        body: Body,
        movement: Vec3,
        piston_direction: Direction,
    ) {
        if target == MoveWho::Player {
            with_piston_noclip(piston_direction, || {
                let _ = self.client_move_local_player(lp, MoverType::Piston, movement, false);
            });
            return;
        }
        let MoveWho::Entity(target_key) = target else {
            return;
        };
        let mut gate = self.entity_move_store(lp, target, MoverType::Piston, movement);
        if gate.skipped() {
            return;
        }
        let movement = gate.resolved();
        let Some(limited) = self
            .common
            .limit_listed_piston(&mut lp.common, target_key, movement)
        else {
            return;
        };
        if limited == Vec3::ZERO {
            return;
        }
        with_piston_noclip(piston_direction, || {
            let resolved = pushed_movement(
                &mut gate,
                selected.id,
                SceneCollisions {
                    world: &lp.common.lv.world,
                    binding: self.common.collision,
                    subject: None,
                },
                lp.common.lv.border.geometry(),
                [body.position.x, body.position.z],
                body.bounds,
                limited,
                body.step_height,
                body.on_ground,
                None,
                &[],
            )
            .unwrap_or(Vec3::ZERO);
            let moved = resolved.length_squared() > 1.0e-7
                || limited.length_squared() - resolved.length_squared() < 1.0e-7;
            if moved && let Some(key) = self.client_resolve_boat(lp, selected) {
                self.client_move_boat_store(lp, key, MoverType::Piston, resolved);
            }
            if let Some(key) = self.client_resolve_boat(lp, selected) {
                self.client_finish_boat_ground_and_restitution(
                    lp, selected, key, limited, resolved,
                );
            }
        });
    }

    /// Moves a boat's base through the store, the one place its position is written.
    fn client_move_boat_store(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        mover: MoverType,
        delta: Vec3,
    ) {
        let store_gate = self.entity_move_store(lp, MoveWho::Entity(key), mover, delta);
        let mut edit = self.client.replica_store.edit();
        edit.move_entity(ClientOccupant(key), &store_gate);
        edit.commit();
    }

    fn client_set_boat_velocity(&mut self, key: EntityKey, velocity: Vec3) {
        let mut edit = self.client.replica_store.edit();
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_velocity(velocity);
        }
        edit.commit();
    }

    fn client_set_boat_fall_distance(&mut self, key: EntityKey, fall: f64) {
        let mut edit = self.client.replica_store.edit();
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_fall_distance(fall);
        }
        edit.commit();
    }

    fn client_finish_boat_ground_and_restitution(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        selected: PushTarget,
        key: EntityKey,
        wanted: Vec3,
        moved: Vec3,
    ) {
        let authoritative = self.controls_boat(key);
        let Some(id) = self.client.replicas.wire_of_key(key).map(|wire| wire.get()) else {
            return;
        };
        let motion = BodyMotion {
            world: &lp.common.lv.world,
            collision: self.common.collision,
            facts: self.common.res.facts(),
            blocks: Some(&self.common.res.motion().blocks),
            context: &self.common.loop_context,
            side: None,
        };
        let store = self.client.replica_store.view();
        let (Some(base), Some(bounds)) = (store.base(key), store.bounds(key)) else {
            return;
        };
        let at = base.position();
        let context = BodyMotion::entity_context(id, at);
        if let Some(boat) = lp.common.lv.bodies.boats.get_mut(key) {
            motion.record_move(
                BodyCollision {
                    footprint: (at, bounds),
                    movement: (wanted, moved),
                    authoritative,
                    context,
                    subject: None,
                },
                &mut boat.ground,
            );
        }
        let differs = sunrise_world::entity_move::different;
        if !authoritative
            || !(wanted.y != moved.y || differs(wanted.x, moved.x) || differs(wanted.z, moved.z))
        {
            return;
        }
        let side_server = self.client_side_meta(&lp.common, &lp.pl);
        let Some(boat) = lp.common.lv.bodies.boats.get(key) else {
            return;
        };
        let Some(base) = self.client.replica_store.view().base(key) else {
            return;
        };
        let (feet, velocity, fall) = (base.position(), base.velocity, base.fall_distance);
        let kind = boat.shared_type_name();
        let effect = self
            .common
            .body_motion(&lp.common, &client_game_side!(lp; self, side_server))
            .legacy_contact(feet, &boat.ground);
        let response = self
            .common
            .body_motion(&lp.common, &client_game_side!(lp; self, side_server))
            .restitute(
                (id, &kind),
                BodyMove {
                    wanted,
                    moved,
                    effect,
                },
                boat.get_gravity(),
                1.0_f32,
                velocity,
                fall,
            );
        let velocity = self.client_finish_body_restitution((id, &kind), feet, response);
        if let Some(key) = self.client_resolve_boat(lp, selected) {
            self.client_set_boat_velocity(key, velocity);
        }
    }

    /// Root vehicle of `id` in the client's riding graph.
    fn client_vehicle_root(&self, id: u32) -> u32 {
        let Some(key) = self.client.replicas.key_by_wire_i32(id as i32) else {
            return id;
        };
        let root = self
            .client
            .replica_store
            .view()
            .riding()
            .root_of(ClientOccupant(key))
            .key();
        self.client
            .replicas
            .wire_of_key(root)
            .map_or(id, |wire| wire.get())
    }

    fn client_lid_root(&self, lid: Lid) -> Option<u32> {
        let id = lid.shulker()?;
        Some(self.client_vehicle_root(id))
    }

    /// `Lid::spares` for `target`, reading a shulker target's kind from the replica store.
    fn client_lid_spares(
        &self,
        lid: Lid,
        root: Option<u32>,
        target: MoveWho,
        no_physics: bool,
    ) -> bool {
        let is_shulker = matches!(target, MoveWho::Entity(key) if self.client.replica_store.base(key).is_some_and(|base| base.kind == vt::SHULKER));
        lid.spares(root, is_shulker, self.client_push_root(target), no_physics)
    }

    fn client_push_root(&self, target: MoveWho) -> Option<u32> {
        match target {
            MoveWho::Player => self.local_vehicle().map(|v| self.client_vehicle_root(v)),
            MoveWho::Entity(key) => self
                .client
                .replicas
                .wire_of_key(key)
                .map(|wire| self.client_vehicle_root(wire.get())),
            _ => None,
        }
    }

    /// A lid's mover is simulated on both sides: the client displaces its
    /// player and all boats the lid meets, not only the boat it drives.
    /// Restitution still belongs to the side simulating each boat.
    pub fn lid_push_local(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        lid: Lid,
        area: Aabb,
        movement: Vec3,
    ) {
        let root = self.client_lid_root(lid);
        let store = self.client.replica_store.view();
        let boats: Vec<PushTarget> = lp
            .common
            .lv
            .bodies
            .boats
            .iter()
            .filter_map(|(key, _)| {
                let base = store.base(key)?;
                let bounds = store.bounds(key)?;
                if base.is_removed() || !bounds.intersects(area) {
                    return None;
                }
                Some(PushTarget {
                    hint: MoveWho::Entity(key),
                    id: self.client.replicas.wire_of_key(key)?.get(),
                })
            })
            .collect();
        if lp
            .common
            .pl
            .player
            .as_ref()
            .is_some_and(|p| !p.spectator && p.bounds().intersects(area))
            && !self.client_lid_spares(lid, root, MoveWho::Player, false)
        {
            let _ = self.client_move_local_player(lp, lid.mover(), movement, false);
        }
        for selected in boats {
            let Some(key) = self.client_resolve_boat(lp, selected) else {
                continue;
            };
            let target = MoveWho::Entity(key);
            let Some(body) = self.common.listed_body(
                self.client.replica_store.view(),
                &lp.common.lv.bodies,
                key,
                None,
            ) else {
                continue;
            };
            if lid == Lid::Box && body.piston_reaction == PushReaction::IgnoreEntity {
                continue;
            }
            let no_physics = self
                .common
                .pushed_no_physics(self.client.replica_store.view(), target);
            if !self.client_lid_spares(lid, root, target, no_physics) {
                self.client_move_lid_boat(
                    lp,
                    lid.mover(),
                    selected,
                    key,
                    body,
                    movement,
                    no_physics,
                );
            }
        }
    }

    fn client_move_lid_boat(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mover: MoverType,
        selected: PushTarget,
        key: EntityKey,
        body: Body,
        movement: Vec3,
        no_physics: bool,
    ) {
        let target = MoveWho::Entity(key);
        let mut gate = self.entity_move_store(lp, target, mover, movement);
        if gate.skipped() {
            return;
        }
        let movement = gate.resolved();
        if no_physics {
            self.client_move_boat_store(lp, key, mover, movement);
            if let Some(key) = self.client_resolve_boat(lp, selected) {
                self.record_boat_lid_movement(lp, key, movement);
            }
            return;
        }
        let Some(id) = self.client.replicas.wire_of_key(key).map(|wire| wire.get()) else {
            return;
        };
        let area = entity_collision_bounds(movement, body.bounds, body.step_height).inflate(
            Vec3::new(COLLISION_EPSILON, COLLISION_EPSILON, COLLISION_EPSILON),
        );
        let entities = self.entity_collisions(lp, Mover::Boat { id, area });
        let Ok(moved) = pushed_movement(
            &mut gate,
            id,
            SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: None,
            },
            lp.common.lv.border.geometry(),
            [body.position.x, body.position.z],
            body.bounds,
            movement,
            body.step_height,
            body.on_ground,
            None,
            &entities,
        ) else {
            return;
        };
        let placed = moved.length_squared() > 1.0e-7
            || movement.length_squared() - moved.length_squared() < 1.0e-7;
        if placed {
            let Some(fall_before) = self
                .client
                .replica_store
                .view()
                .base(key)
                .map(|base| base.fall_distance)
            else {
                return;
            };
            let fall =
                self.common
                    .vehicle_fall_reset(&lp.common, fall_before, body.position, moved);
            self.client_set_boat_fall_distance(key, fall);
            self.client_move_boat_store(lp, key, mover, moved);
        }
        let Some(key) = self.client_resolve_boat(lp, selected) else {
            return;
        };
        if placed {
            self.record_boat_lid_movement(lp, key, moved);
        }
        let authoritative = self.controls_boat(key);
        if authoritative
            && self
                .client
                .replica_store
                .view()
                .riding()
                .vehicle_of(ClientOccupant(key))
                .is_none()
        {
            let Some(boat) = lp.common.lv.bodies.boats.get(key) else {
                return;
            };
            let Some(base) = self.client.replica_store.view().base(key) else {
                return;
            };
            let fall = self
                .common
                .boat_fall(&lp.common, boat, base.position(), moved.y);
            self.client_set_boat_fall_distance(key, fall);
        }
        self.client_finish_boat_ground_and_restitution(lp, selected, key, movement, moved);
    }

    /// [`Self::lid_push_local`] for this tick's shulker box lids.
    pub fn push_shulker_local(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pushes: Vec<ShulkerPush>,
    ) {
        for (_, facing, lid) in pushes {
            let (movement, area) = shulker_lid(facing, lid);
            self.lid_push_local(lp, Lid::Box, area, movement);
        }
    }

    /// Notes, on a client, the collider carrying the player and how old the client's copy of it
    /// is, for the hint sent with the next position report.
    pub(in crate::game) fn observe_carry_age(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        start: &Prepared,
    ) {
        let carrier = (!start.is_empty())
            .then(|| {
                let p = lp.common.pl.player.as_ref()?;
                if p.spectator || !p.ground.on_ground || self.remote_riding() {
                    return None;
                }
                support_of(start, p.bounds(), p.entity_id as u32)
            })
            .flatten()
            .and_then(|id| Some((id, self.client_collider_now_frame(id)?)));
        if let Some(remote) = self.client.remote.as_mut() {
            remote.carry_age.observe(carrier);
        }
    }

    /// Client arm of [`Game::side_carry_pass`]: carries and shoves only the local
    /// player using client collider frames and the previous tick's snapshot.
    pub(in crate::game) fn client_carry_pass(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        start: &Prepared,
    ) {
        let last = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.collider_shove_start.take())
            .filter(|(level, _)| *level == lp.common.lv.dim());
        let before = last.as_ref().map_or(start, |(_, placed)| placed);
        if !before.is_empty()
            && before.placed().any(|p| {
                self.client_collider_now_frame(p.id)
                    .is_some_and(|now| now != p.collider.frame)
            })
        {
            let mut carried_support = None;
            if !self.remote_riding()
                && let Some((player_id, bounds)) = lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .filter(|p| !p.spectator && p.ground.on_ground)
                    .map(|p| (p.entity_id as u32, p.bounds()))
                && let Some(support) = support_of(before, bounds, player_id)
            {
                carried_support = Some(support);
                let now = self.client_placed_moving_colliders(lp);
                {
                    let _scope = moving_colliders::Scope::enter_level(
                        self.client_collider_level(),
                        now.clone(),
                    );
                    if let (Some(before_p), Some(after_p)) = (
                        before.placed().find(|p| p.id == support),
                        now.placed().find(|p| p.id == support),
                    ) && let Some(bounds) = lp
                        .common
                        .pl
                        .player
                        .as_ref()
                        .filter(|p| !p.spectator)
                        .map(|p| p.bounds())
                    {
                        let centre = bounds.center();
                        let contact = Vec3::new(centre.x, bounds.min(Axis::Y), centre.z);
                        let rigid = after_p
                            .collider
                            .frame
                            .to_world(before_p.collider.frame.to_local(contact))
                            .subtract(contact);
                        let turned = !before_p.collider.frame.same_turn(&after_p.collider.frame);
                        let carried = if turned {
                            CLIENT_CARRY_HEIGHTS.with(|cell| {
                                let mut heights = cell.borrow_mut();
                                upright_tilt_clearance(
                                    &after_p.collider,
                                    bounds,
                                    rigid,
                                    &mut heights,
                                )
                            })
                        } else {
                            rigid
                        };
                        if carried.length_squared() >= 1.0e-18 {
                            let _shove = Shove::enter(player_id, support);
                            let _ = self.client_move_local_player(
                                lp,
                                MoverType::Carried,
                                carried,
                                false,
                            );
                        }
                        let grounded = lp
                            .common
                            .pl
                            .player
                            .as_ref()
                            .filter(|p| !p.spectator)
                            .is_some_and(|p| {
                                self.client_carried_body_grounded(
                                    lp,
                                    player_id,
                                    p.position,
                                    p.bounds(),
                                )
                            });
                        if let Some(player) = lp.common.pl.player.as_mut() {
                            player.ground.on_ground = grounded;
                        }
                    }
                }
                self.client_position_riders(lp);
            }
            self.client_shove_pass(lp, before, carried_support);
        }
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| !r.colliders.is_empty())
        {
            let now = self.client_placed_moving_colliders(lp);
            if let Some(remote) = self.client.remote.as_mut() {
                remote.collider_shove_start = Some((lp.common.lv.dim(), now));
            }
        }
    }

    fn client_carried_body_grounded(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
        position: Vec3,
        bounds: Aabb,
    ) -> bool {
        use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;
        let entities = self.entity_collisions(lp, Mover::Player);
        let mut collisions = EntityCollisions::with_border(
            SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: None,
            },
            lp.common.lv.border.geometry(),
            [position.x, position.z],
        );
        collisions.entities = &entities;
        let mut clear = |test| {
            no_world_collision(
                &mut collisions,
                CollisionCheckRequest {
                    entity: EntityIdentity(u64::from(id)),
                    context: CollisionContext::position(bounds.min(Axis::Y)),
                    bounds: test,
                    candidate_budget: 1_000_000,
                },
            )
        };
        clear(bounds).is_ok_and(|clear| clear)
            && clear(bounds.move_by(Vec3::new(0.0, -SUPPORT_PROBE, 0.0))).is_ok_and(|clear| !clear)
    }

    fn client_shove_pass(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        start: &Prepared,
        carried_support: Option<u32>,
    ) {
        let end = self.client_placed_moving_colliders(lp);
        let sweeps = collect_sweeps(start, &end);
        if sweeps.is_empty() {
            return;
        }

        let mut current = end.clone();
        let mut shoved = false;
        for (after, kind, swept) in sweeps {
            if self.remote_riding() {
                break;
            }
            let Some((player_id, before_pos, bounds)) = lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|p| !p.spectator)
                .map(|p| (p.entity_id as u32, p.position, p.bounds()))
            else {
                break;
            };
            let source = after.id;
            if after.exempt.contains(&player_id) || carried_support == Some(source) {
                continue;
            }
            if !swept.intersects(bounds) {
                continue;
            }
            if let Some(movement) = sweep_displacement(&after.collider, kind, bounds) {
                {
                    let _scope = moving_colliders::Scope::enter_level(
                        self.client_collider_level(),
                        current.clone(),
                    );
                    let _shove = Shove::enter(player_id, source);
                    let _ = self.client_move_local_player(lp, MoverType::Carried, movement, false);
                }
                shoved = true;
                if let Some(player) = lp.common.pl.player.as_mut() {
                    let moved = player.position.subtract(before_pos);
                    if moved != Vec3::ZERO {
                        let rise = after.collider.frame.origin.y - kind.before().frame.origin.y;
                        let normal = movement.normalize();
                        player.velocity =
                            cancel_shove_velocity(player.velocity, normal, movement.y, rise);
                    }
                }
                if current.placed().any(|p| p.exempt.contains(&player_id)) {
                    self.client_position_riders(lp);
                    current = self.client_placed_moving_colliders(lp);
                }
            }
        }
        if shoved {
            self.client_position_riders(lp);
        }
    }
}

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::player::PlayerGameExt1 as _;

use sunrise_gameplay_common::game::move_gate::MoveGateGameExt1 as _;
