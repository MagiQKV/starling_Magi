//! `ItemEntity`'s `Entity.move`: the move step, its collision through the move gate (#2414) and the block effects around it.
use super::*;
use crate::motion::BodyMotion;
impl ItemEntity {
    /// `ItemEntity.tick` up to the blocks' push, then [`ItemEntity::tick_settle`]; `heights` are the fluid push's water and lava heights, `no_physics` moves the item through blocks.
    pub fn tick_move(
        &mut self,
        id: u32,
        pos: &mut Vec3,
        vel: &mut Vec3,
        fall: &mut f64,
        ticks: &mut u32,
        world: &World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry<'_>,
        no_physics: bool,
        heights: (f64, f64),
        entity_boxes: &[Aabb],
        border: Option<&BorderGeometry>,
        blocks: Option<&sunrise_world::movement_properties::BoundMovementProperties>,
        context: &sunrise_world::native_load_context::LoopContext,
    ) -> ItemStep {
        let step = self.tick_move_before_block_effects(
            id,
            (&mut *pos, &mut *vel, &mut *fall, &mut *ticks),
            world,
            facts,
            collision,
            no_physics,
            None,
            heights,
            entity_boxes,
            border,
            blocks,
            context,
        );
        let motion = BodyMotion {
            world,
            collision,
            facts,
            blocks,
            context,
            side: None,
        };
        if let Some(response) = self.move_restitution(id, (*vel, *fall), motion, step) {
            *vel = response.velocity;
        }
        if !no_physics {
            self.apply_move_and_vanilla_step(id, *pos, vel, motion, step);
        }
        self.finish_move_block_effects(*pos, vel, fall, world, facts, step);
        step
    }

    /// `Entity.move` before the owner handles block contact; `escape_speed` is `moveTowardsClosestSpace`'s speed with `no_physics` on a server.
    pub fn tick_move_before_block_effects(
        &mut self,
        id: u32,
        (pos, vel, fall, ticks): (&mut Vec3, &mut Vec3, &mut f64, &mut u32),
        world: &World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry<'_>,
        no_physics: bool,
        escape_speed: Option<f32>,
        (water_height, lava_height): (f64, f64),
        entity_boxes: &[Aabb],
        border: Option<&BorderGeometry>,
        blocks: Option<&BoundMovementProperties>,
        context: &sunrise_world::native_load_context::LoopContext,
    ) -> ItemStep {
        *ticks += 1;
        self.previous = *pos;
        if self.pickup_delay > 0 && !self.has_infinite_pickup_delay() {
            self.pickup_delay -= 1;
        }
        let prior_fall = *fall;
        let old_velocity = *vel;
        // Entity.updateInWaterStateAndDoFluidPushing: touching water resets the fall.
        if water_height > 0.0 {
            *fall = 0.0;
        }
        let in_water = water_height > f64::from(0.1f32);
        if in_water {
            Self::set_fluid_movement(vel, 0.99_f32);
        } else if lava_height > f64::from(0.1f32) {
            Self::set_fluid_movement(vel, 0.95_f32);
        } else {
            vel.y -= self.get_gravity();
        }
        // ItemEntity.tick: out of a block placed on it after gravity, so the escape's 0.75 scales the fallen vertical speed (#12018).
        if let Some(speed) = escape_speed {
            self.move_towards_closest_space(*pos, vel, world, facts, speed);
        }
        let horizontal = vel.x * vel.x + vel.z * vel.z;
        // ItemEntity.tick skips move 3 of 4 ticks while grounded with no horizontal speed; the idle branch still runs the bubble-column push (#4558).
        if !self.ground.on_ground
            || horizontal > 1.0e-5
            || (*ticks).wrapping_add(id).is_multiple_of(4)
        {
            let scene = SceneCollisions {
                world,
                binding: collision,
                subject: None,
            };
            let from = *pos;
            let wanted = *vel;
            // The item's Entity.move goes through the move gate (#2414), armed before its own handling.
            let mut gate = crate::move_gate::armed(
                context,
                id,
                "minecraft:item",
                sunrise_world::entity_move::MoverType::SelfMovement,
                wanted,
            );
            let mut wanted = gate.delta();
            // Entity.move with noPhysics returns before the stuck multiplier, which stays pending for the next move with physics.
            let moved = if no_physics {
                wanted
            } else {
                // Entity.move: a block the item sits in (cobweb, powder snow) scales this move once and stops it.
                if self.stuck.length_squared() > 1.0e-7 {
                    wanted = wanted.multiply(self.stuck);
                    self.stuck = Vec3::ZERO;
                    *vel = Vec3::ZERO;
                }
                // Entity.collide: collidable entities and the world border stop the item too.
                let mut collisions = crate::collisions::EntityCollisions {
                    blocks: scene,
                    entities: entity_boxes,
                    border: border.map(|b| (b, [pos.x, pos.z])),
                };
                crate::move_gate::entities_resolve_with_context(
                    &mut gate,
                    &mut collisions,
                    self.bounds_at(*pos),
                    wanted,
                    0.0,
                    self.ground.on_ground,
                    self.collision_context(id, *pos),
                )
                .unwrap_or(Vec3::ZERO)
            };
            let applied = move_applies(wanted, moved);
            if applied {
                *pos = Vec3::new(pos.x + moved.x, pos.y + moved.y, pos.z + moved.z);
            }
            let physics = !no_physics && !gate.skipped();
            if physics {
                let authoritative =
                    context.side() == sunrise_world::native_load_context::LoopSide::Server;
                if authoritative || wanted.y.abs() > 0.0 {
                    self.vertical_collision = moved.y != wanted.y;
                }
                BodyMotion {
                    world,
                    collision,
                    facts,
                    blocks,
                    context,
                    side: None,
                }
                .record_move(
                    crate::motion::BodyCollision {
                        footprint: (*pos, self.bounds_at(*pos)),
                        movement: (wanted, moved),
                        authoritative,
                        context: self.collision_context(id, *pos),
                        subject: None,
                    },
                    &mut self.ground,
                );
            }
            let restitution = (physics
                && ((wanted.y.abs() > 0.0 && self.vertical_collision)
                    || self.ground.horizontal_collision))
                .then(|| {
                    let effect = BodyMotion {
                        world,
                        collision,
                        facts,
                        blocks,
                        context,
                        side: None,
                    }
                    .legacy_contact(*pos, &self.ground);
                    (wanted, moved, effect)
                });
            let mut landed = None;
            if physics {
                // Entity.checkFallDamage: the move's drop counts out of water, and a landing hands the whole fall to the block below (`getOnPosLegacy`).
                if water_height <= 0.0 && moved.y < 0.0 {
                    *fall -= f64::from(moved.y as f32);
                }
                if self.ground.on_ground {
                    if *fall > 0.0 {
                        landed = restitution.map(|(_, _, contact)| (contact.position, *fall));
                    }
                    *fall = 0.0;
                }
            }
            let vertical_contact = restitution
                .filter(|(wanted, moved, _)| wanted.y != moved.y)
                .map(|(_, _, contact)| contact.position);
            return ItemStep {
                old_velocity,
                vertical_contact,
                restitution,
                movement: Some(moved),
                landed,
                prior_fall,
                fall_move: physics.then_some((from, moved, applied)),
            };
        }
        ItemStep {
            old_velocity,
            landed: None,
            vertical_contact: None,
            movement: None,
            restitution: None,
            prior_fall,
            fall_move: None,
        }
    }

    /// The remainder of `Entity.move` after the owning side's fall check, from the item's velocity and fall distance.
    pub fn move_restitution(
        &self,
        id: u32,
        (vel, fall): (Vec3, f64),
        motion: BodyMotion<'_>,
        step: ItemStep,
    ) -> Option<crate::motion::BodyRestitution> {
        let (wanted, moved, effect) = step.restitution?;
        Some(motion.restitute(
            (id, "minecraft:item"),
            crate::motion::BodyMove {
                wanted,
                moved,
                effect,
            },
            self.get_gravity(),
            0.98_f32,
            vel,
            fall,
        ))
    }

    /// The speed factor from `Entity.move`, which an idle item did not run.
    pub fn apply_move_speed(
        &self,
        pos: Vec3,
        vel: &mut Vec3,
        motion: BodyMotion<'_>,
        step: ItemStep,
    ) {
        if step.movement.is_some() {
            motion.apply_block_speed(pos, vel);
        }
    }

    /// `Entity.move`'s speed and the vanilla step in a stand-alone or worker tick.
    pub fn apply_move_and_vanilla_step(
        &mut self,
        id: u32,
        pos: Vec3,
        vel: &mut Vec3,
        motion: BodyMotion<'_>,
        step: ItemStep,
    ) {
        self.apply_move_speed(pos, vel, motion, step);
        let _ = motion.step_contact(
            (id, "minecraft:item"),
            (pos, self.bounds_at(pos)),
            &self.ground,
            vel,
        );
    }

    /// The item-specific inside effects of a move, after the grounded step.
    pub fn finish_move_block_effects(
        &mut self,
        pos: Vec3,
        vel: &mut Vec3,
        fall: &mut f64,
        world: &World,
        facts: &BlockFacts,
        step: ItemStep,
    ) {
        if step.movement.is_some() {
            self.apply_move_block_effects(pos, vel, fall, world, facts);
        }
    }
}
