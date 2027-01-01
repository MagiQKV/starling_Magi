//! Falling block entities (`FallingBlockEntity.tick`): the move (`fall_step`), its landing's end (`finish_falling_step`) and the drop (`drop_falling_block`).
use super::*;
use crate::game::deflect::with_flag;
use sunrise_sim::store::{
    base::{BaseFlags, EntityBase, RemovalReason, SHARED_FLAG_ON_FIRE},
    classes_generated::{EntityC, FallingBlockEntityC},
    cold::ColdBase,
    entity_store::{FamilyBody, SyncBits},
    family::Family,
    key::EntityKey,
    occupant::ServerOccupant,
};

/// `FallingBlockEntity.teleport`'s `fromOrToEnd`: the source and destination differ and one is the End.
fn crosses_end(source: Dim, destination: Dim) -> bool {
    source != destination && (source == Dim::End || destination == Dim::End)
}

impl crate::game::ServerGame<'_> {
    /// The end of a piston's `Entity.move(MoverType.PISTON, …)` for falling block `key` after a step of `moved`: `checkFallDamage`.
    pub(in crate::game) fn finish_falling_piston_move(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        moved: Vec3,
    ) {
        let Some(mut f) = lp.common.lv.bodies.falling.get(key).cloned() else {
            return;
        };
        let Some(at) = lp.common.lv.store.base(key).map(|base| base.position()) else {
            return;
        };
        if moved.y < 0.0 {
            f.fall_distance -= f64::from(moved.y as f32);
        }
        if f.ground.on_ground {
            self.falling_block_impact(lp, key, &mut f);
            if f.fall_distance > 0.0 {
                self.post_landing_event(lp, at, f.bounds_at(at), false);
            }
            f.fall_distance = 0.0;
        }
        self.put_falling_state(lp, key, &f);
        if let Some(slot) = lp.common.lv.bodies.falling.get_mut(key) {
            *slot = f;
        }
    }

    /// Admits a falling block the server built into the level's store, with its body in the falling column.
    pub fn admit_new_falling(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        base: EntityBase,
        cold: ColdBase,
        body: FallingBlock,
    ) -> EntityKey {
        let bounds = body.bounds_at(base.position());
        let kind = base.kind;
        let (start_pos, no_gravity) = (
            [body.start_pos.x, body.start_pos.y, body.start_pos.z],
            body.no_gravity,
        );
        let key = crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies, key| {
                bodies.falling.insert(key, body);
            },
        )
        .expect("a new falling block's id and UUID are free in its pinned level");
        self.put_falling_synced(lp, key, start_pos, no_gravity);
        key
    }

    /// Files `FallingBlockEntity.DATA_START_POS` and `Entity.DATA_NO_GRAVITY` into the store row of falling block `key`.
    pub(in crate::game) fn put_falling_synced(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        start_pos: [i32; 3],
        no_gravity: bool,
    ) {
        let mut edit = self.edit_server(lp);
        let on_fire = edit
            .base(key)
            .is_some_and(|b| b.fire_ticks > 0 || b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
        let Some(mut synced) = edit.synced(ServerOccupant::Entity(key)) else {
            return;
        };
        if let Some(mut view) = synced.view::<FallingBlockEntityC>() {
            view.set(FallingBlockEntityC::DATA_START_POS, start_pos);
        }
        if let Some(mut view) = synced.view::<EntityC>() {
            let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
            view.set(
                EntityC::DATA_SHARED_FLAGS_ID,
                with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire),
            );
            view.set(EntityC::DATA_NO_GRAVITY, no_gravity);
        }
    }

    /// Files the base state a falling block's body owns (fall distance, fire, ground) into its store row.
    pub(in crate::game) fn put_falling_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        f: &FallingBlock,
    ) {
        let mut edit = self.edit_server(lp);
        let on_fire = f.fire_ticks > 0
            || edit
                .base(key)
                .is_some_and(|b| b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_fall_distance(f.fall_distance);
            actor.set_fire_ticks(f.fire_ticks);
            actor.set_on_ground(f.ground.on_ground);
        }
        if let Some(mut synced) = edit.synced(ServerOccupant::Entity(key))
            && let Some(mut view) = synced.view::<EntityC>()
        {
            let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
            let next = with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire);
            if next != shared {
                view.set(EntityC::DATA_SHARED_FLAGS_ID, next);
            }
        }
    }

    /// `Entity.discard` of the falling block `key`: its departure, its store row and its body.
    pub(in crate::game) fn discard_falling(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        _id: u32,
    ) {
        crate::game::record_departure!(
            lp.common.lv.dim(),
            _id,
            "minecraft:falling_block",
            Some("discarded")
        );
        self.edit_server(lp).remove(key, RemovalReason::Discarded);
        lp.common.lv.bodies.remove(Family::Falling, key);
    }

    /// The landing work of a falling block's tick: nothing for one gone, its item for one that dropped, or the landing decision for one on the ground (returning the block when it stays).
    pub(in crate::game) fn finish_falling_step(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        step: FallStep,
        owner: FallingBlock,
    ) -> Option<FallingBlock> {
        match step {
            FallStep::Gone => None,
            FallStep::Dropped(at) => {
                self.drop_falling_block(lp, owner.state, at);
                None
            }
            FallStep::Landed(pos) => {
                let _span = sunrise_level::spans::guard("falling_landing");
                self.finish_falling_block(lp, key, owner, pos)
            }
            FallStep::Falling => unreachable!(),
        }
    }

    /// One `FallingBlockEntity.tick` move of `f`, the block `key`, which files its position at once and leaves its new motion in `velocity`.
    pub(in crate::game) fn fall_step(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        f: &mut FallingBlock,
        velocity: &mut Vec3,
        entities: &[Aabb],
    ) -> Result<FallStep> {
        let Some(base) = lp.common.lv.store.base(key) else {
            return Ok(FallStep::Gone);
        };
        let (id, from, root) = (
            base.id.get(),
            base.position(),
            crate::game::server_side::actors::ActorRef::Entity(base.id),
        );
        if self.common.res.facts().is_air(f.state) {
            return Ok(FallStep::Gone);
        }
        if self.awaits_end_crossing(lp, root) {
            return Ok(FallStep::Falling);
        }
        f.previous = from;
        f.age = f.age.wrapping_add(1);
        velocity.y -= sunrise_sim::entity_rules::EntityRules::get_gravity(f);
        let wanted = *velocity;
        // The falling block's Entity.move goes through the move gate (#2414), armed before the stuck multiplier.
        let mut gate = sunrise_sim::move_gate::armed(
            &self.common.loop_context,
            id,
            "minecraft:falling_block",
            MoverType::SelfMovement,
            wanted,
        );
        let mut wanted = gate.delta();
        // Entity.move: a cobweb it was in scales this move, which then starts from rest.
        if f.stuck.length_squared() > 1.0e-7 {
            wanted = wanted.multiply(f.stuck);
            f.stuck = Vec3::ZERO;
            *velocity = Vec3::ZERO;
        }
        let scene = collisions::SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: Some(collisions::PowderSnowSubject {
                fall_distance: f.fall_distance,
                falling_block: true,
                ..Default::default()
            }),
        };
        // Entity.isDescending is isShiftKeyDown, which a falling block never is.
        let context = CollisionContext::for_entity(
            CollisionEntity {
                identity: EntityIdentity(u64::from(id)),
                kind: sunrise_world::collision_context::EntityContextKind::Other,
                y: from.y,
                descending: false,
                main_hand: None,
            },
            false,
        );
        // Entity.collide: the world border's walls and the entities that `canBeCollidedWith` it stop it too.
        let mut collisions = collisions::EntityCollisions {
            blocks: scene,
            entities,
            border: Some((lp.common.lv.border.geometry(), [from.x, from.z])),
        };
        let movement = sunrise_sim::move_gate::entities_resolve_with_context(
            &mut gate,
            &mut collisions,
            f.bounds_at(from),
            wanted,
            0.0,
            false,
            context,
        )?;
        let recorded = sunrise_sim::entities::move_applies(wanted, movement);
        let next = if recorded {
            Vec3::new(
                from.x + movement.x,
                from.y + movement.y,
                from.z + movement.z,
            )
        } else {
            from
        };
        if movement.y < 0.0 {
            f.fall_distance -= f64::from(movement.y as f32);
        }
        let body = sunrise_sim::motion::BodyMotion {
            world: &lp.common.lv.world,
            collision: self.common.collision,
            facts: self.common.res.facts(),
            blocks: Some(&self.common.res.motion().blocks),
            context: &self.common.loop_context,
            side: None,
        };
        if !gate.skipped() {
            body.record_move(
                sunrise_sim::motion::BodyCollision {
                    footprint: (next, f.bounds_at(next)),
                    movement: (wanted, movement),
                    authoritative: true,
                    context,
                    subject: Some(collisions::PowderSnowSubject {
                        fall_distance: f.fall_distance,
                        falling_block: true,
                        ..Default::default()
                    }),
                },
                &mut f.ground,
            );
        }
        let effect = body.legacy_contact(next, &f.ground);
        // Its move is filed at once, also for one that lands or drops.
        self.put_body_position(lp, key, next);
        if f.ground.on_ground {
            self.falling_block_impact(lp, key, f);
            if f.fall_distance > 0.0 {
                self.post_landing_event(lp, next, f.bounds_at(next), false);
            }
            f.fall_distance = 0.0;
        }
        let entity = (id, "minecraft:falling_block");
        let response = self
            .common
            .body_motion(&lp.common, &game_side!(lp; self))
            .restitute(
                entity,
                sunrise_sim::motion::BodyMove {
                    wanted,
                    moved: movement,
                    effect,
                },
                sunrise_sim::entity_rules::EntityRules::get_gravity(f),
                0.98_f32,
                *velocity,
                f.fall_distance,
            );
        *velocity = self.finish_body_restitution(lp, entity, next, response);
        let side = game_side!(lp; self);
        let body = self.common.body_motion(&lp.common, &side);
        body.apply_block_speed(next, velocity);
        let writes = self.body_step_on(lp, entity, (next, f.bounds_at(next)), &f.ground, velocity);
        super::entity::apply_contact_writes(
            writes,
            velocity,
            Some(&mut f.fall_distance),
            Some(&mut f.stuck),
            Some(&mut f.fire_ticks),
        );
        // applyEffectsFromBlocks: a cobweb makes it stuck, a bubble column lifts or drags it; the move is recorded unless it was blocked short of a tiny one.
        let world = &lp.common.lv.world;
        let facts = self.common.res.facts();
        let (registry, collision) = (self.common.pack.assets.registry, self.common.collision);
        let mut tops = Vec::new();
        let stuck = sunrise_sim::falling_block::apply_effects_from_blocks(
            from,
            next,
            recorded.then_some(wanted),
            velocity,
            &mut f.fall_distance,
            &mut tops,
            |p| {
                use sunrise_sim::falling_block::Inside;
                let name = &*facts.get(world.block(p.x, p.y, p.z)).name;
                if name == "minecraft:cobweb" {
                    Inside::Cobweb
                } else if name == "minecraft:powder_snow" {
                    Inside::PowderSnow
                } else if let Some(column) =
                    sunrise_sim::motion::bubble_column_at(world, registry, facts, collision, p)
                {
                    Inside::BubbleColumn(column)
                } else {
                    Inside::Nothing
                }
            },
        );
        if let Some(multiplier) = stuck {
            f.stuck = multiplier;
        }
        // Lava or a lava cauldron: LAVA_IGNITE, `lavaHurt` (`markHurt`); then EXTINGUISH.
        let fluids = &self.common.res.motion().fluids;
        let in_lava = sunrise_sim::entities::lava_contacts(
            from,
            next,
            recorded.then_some(wanted),
            sunrise_sim::falling_block::bounds,
            |p| sunrise_sim::entities::LavaCell::at(world, registry, fluids, p),
        ) > 0;
        let in_water = || {
            sunrise_sim::entities::fluid_contacts(
                from,
                next,
                recorded.then_some(wanted),
                sunrise_sim::falling_block::bounds,
                |p| {
                    let water = sunrise_world::fluid::FluidKind::Water;
                    sunrise_sim::entities::fluid_height(world, fluids, p, water)
                },
            ) > 0
        };
        let previous_fire = f.fire_ticks;
        let mut fire = previous_fire;
        if in_lava {
            fire = fire.max(300);
        }
        if fire > 0 && in_water() {
            fire = 0;
        }
        if fire <= 0 && fire <= previous_fire {
            fire = 0;
        }
        f.fire_ticks = fire;
        // lavaHurt runs on the server alone; `isInvulnerableToBase` reads the saved `Invulnerable`.
        if in_lava {
            let vanilla = self.saved_refuses_damage(lp, id, "minecraft:lava", false);
            if !self.refuses_lava_hurt(lp, id, "minecraft:falling_block", vanilla) {
                f.request_sync(SyncBits::VELOCITY);
            }
        }
        for pos in tops {
            self.bubble_column_particles(lp, pos);
        }
        self.entity_powder_snow_particles(lp, from, next, f.bounds_at(next), *velocity, false);
        // FallingBlockEntity.tick handles its portal after the move's block effects; a crossing it records keeps the block falling in its level until the transfer drains.
        let Some(destination) = self.falling_through_portal(lp, key, f) else {
            return Ok(self.fall_landing(lp, f, velocity, next));
        };
        Ok(self.fall_crossing(lp, key, f, velocity, next, destination))
    }

    /// `FallingBlockEntity.teleport`: only a crossing into or out of the End keeps the source's landing tick (`forceTickAfterTeleportToDuplicate`), run on a copy so the traveller stays whole for the arrival copy.
    fn fall_crossing(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        f: &FallingBlock,
        velocity: &Vec3,
        next: Vec3,
        destination: Dim,
    ) -> FallStep {
        if crosses_end(lp.common.lv.dim(), destination) {
            let (mut source, mut source_velocity) = (f.clone(), *velocity);
            let step = self.fall_landing(lp, &mut source, &mut source_velocity, next);
            if !matches!(step, FallStep::Falling) {
                self.finish_falling_step(lp, key, step, source);
            }
        }
        FallStep::Falling
    }

    /// Whether the falling block `root` waits to cross into or out of the End: its source landing already ran, so it holds still until the transfer drains.
    fn awaits_end_crossing(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        root: crate::game::server_side::actors::ActorRef,
    ) -> bool {
        let source = lp.common.lv.dim();
        let pending = &self.server.portals.pending;
        pending
            .iter()
            .any(|p| p.root == root && crosses_end(source, p.plan.dim))
    }

    /// The rest of `FallingBlockEntity.tick` after its portal: the drop out of the world, the landing decision and the air drag.
    fn fall_landing(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: &mut FallingBlock,
        velocity: &mut Vec3,
        next: Vec3,
    ) -> FallStep {
        let y = next.y.floor() as i32;
        let outside = y <= lp.common.lv.world.bottom_y() || y >= lp.common.lv.world.top_y();
        if !f.ground.on_ground && (f.age > 100 && outside || f.age > 600) {
            let entity_drops = self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS);
            return if f.drop_item && entity_drops {
                FallStep::Dropped(next)
            } else {
                FallStep::Gone
            };
        }
        if f.ground.on_ground {
            let pos = [
                next.x.floor() as i32,
                next.y.floor() as i32,
                next.z.floor() as i32,
            ];
            // On the ground, before the landing decision.
            *velocity = velocity.multiply(Vec3::new(0.7, -0.5, 0.7));
            let at = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            if &*self.common.res.facts().get(at).name != "minecraft:moving_piston" {
                return FallStep::Landed(pos);
            }
        }
        // Entity.scale(getAirDrag()): 0.98F, widened before it scales motion.
        *velocity = sunrise_sim::entity_rules::scale_air_drag(*velocity);
        FallStep::Falling
    }

    /// `Entity.spawnAtLocation`: an item entity where the block was.
    pub(in crate::game::server_side) fn drop_falling_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        state: BlockStateId,
        at: Vec3,
    ) {
        let item = self.common.res.facts().get(state).item.clone();
        if &*item != "minecraft:air" {
            // new ItemEntity(level, x, y, z, stack): the motion is from the item's own random, not the level's.
            let stack = ItemStack {
                item,
                count: 1,
                damage: 0,
                extra: None,
            };
            self.spawn_item_own(lp, stack, [at.x, at.y, at.z], 10);
        }
    }
}

use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::server_side::{
        actors::ActorRef,
        nether_portal::{PendingPortal, Plan},
        server_travel::TravelCause,
    };
    use sunrise_core::position::BlockPos;

    fn resting_sand(state: BlockStateId, at: Vec3) -> FallingBlock {
        let mut block = FallingBlock {
            size_answer: None,
            ground: Default::default(),
            fire_ticks: 0,
            sync_delta: SyncBits::EMPTY,
            attachment_lifetime: Default::default(),
            rotation: [0.0; 2],
            state,
            blocks_building: true,
            start_pos: BlockPos::new(0, 65, 0),
            previous: at,
            age: 0,
            no_gravity: false,
            portal: Default::default(),
            drop_item: false,
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            damage: Default::default(),
            saved: None,
        };
        block.ground.on_ground = true;
        block
    }

    /// A sand block at rest on the ground crossing towards `destination`: whether its source landing placed the block, and whether the traveller stayed live and whole.
    fn crossing_lands(destination: Dim) -> (bool, bool) {
        let mut outcome = (false, false);
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let sand = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sand")
                    .unwrap();
                let at = Vec3::new(0.5, 65.0, 0.5);
                let base = EntityBase::new(
                    mod_api::EntityId::new(71).unwrap(),
                    mod_api::__private::entity_types::FALLING_BLOCK,
                    [0, 0, 0, 71],
                    at,
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                let body = resting_sand(sand, at);
                let key = game.admit_new_falling(lp, base, ColdBase::new(), body.clone());
                let velocity = Vec3::new(0.0, -0.5, 0.0);
                let step = game.fall_crossing(lp, key, &body, &velocity, at, destination);
                let placed = lp.common.lv.world.block(0, 65, 0) == sand;
                let live = lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .is_some_and(|base| !base.is_removed())
                    && lp.common.lv.bodies.falling.contains(key);
                outcome = (placed, live && matches!(step, FallStep::Falling));
            });
        });
        outcome
    }

    #[test]
    #[ignore = "daily"]
    fn a_block_crossing_into_the_end_lands_in_its_source_and_stays_for_its_copy() {
        assert_eq!(crossing_lands(Dim::End), (true, true));
    }

    #[test]
    #[ignore = "daily"]
    fn a_block_crossing_through_a_nether_portal_does_not_land_in_its_source() {
        assert_eq!(crossing_lands(Dim::Nether), (false, true));
    }

    #[test]
    #[ignore = "daily"]
    fn only_a_block_waiting_on_an_end_crossing_holds_still() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let root = ActorRef::Entity(mod_api::EntityId::new(71).unwrap());
                let plan_to = |dim, end| Plan {
                    dim,
                    approximate: BlockPos::new(0, 64, 0),
                    entry_x_axis: true,
                    offset: Vec3::ZERO,
                    width: 0.98,
                    height: 0.98,
                    end,
                    from_end: false,
                };
                assert!(!game.awaits_end_crossing(lp, root));
                let nether = plan_to(Dim::Nether, false);
                let cause = TravelCause::of_plan(&nether);
                game.server.portals.pending.push(PendingPortal {
                    root,
                    plan: nether,
                    cause,
                });
                assert!(!game.awaits_end_crossing(lp, root));
                let end = plan_to(Dim::End, true);
                let cause = TravelCause::of_plan(&end);
                game.server.portals.pending.clear();
                game.server.portals.pending.push(PendingPortal {
                    root,
                    plan: end,
                    cause,
                });
                assert!(game.awaits_end_crossing(lp, root));
            });
        });
    }
}
