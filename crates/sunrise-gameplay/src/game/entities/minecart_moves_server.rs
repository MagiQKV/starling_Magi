use super::minecarts::Minecart;
use crate::game::ServerGame;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::collision_source::Mover;
use sunrise_level::collisions::SceneCollisions;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::move_gate::{MoveGate as StoreMoveGate, MoveOutcome};
use sunrise_sim::store::occupant::ServerOccupant;

impl ServerGame<'_> {
    /// Entity.move for a cart: collisions zero the blocked components, the world border's walls among them (`CollisionGetter.borderCollision`, asked for every entity). `sense` is set when an `OldMinecartBehavior` pass here senses blocks.
    pub fn move_cart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        delta: Vec3,
        sense: bool,
    ) -> bool {
        self.move_cart_colliding(lp, key, c, delta, sense).0
    }
    /// [`Self::move_cart`], and whether the move's Y was cut short (`Entity.move`'s `verticalCollision`, on the move the gate and the stuck multiplier left).
    pub(in crate::game::server_side) fn move_cart_colliding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        delta: Vec3,
        sense: bool,
    ) -> (bool, bool) {
        let Some((id, mut position, mut velocity)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.id.get(), base.position(), base.velocity))
        else {
            return (false, false);
        };
        let mut vertical = false;
        // #2414: `AbstractMinecart.move` passes SELF for the cart's own tick.
        let mut gate = sunrise_sim::move_gate::armed(
            &self.common.loop_context,
            id,
            c.kind.id(),
            sunrise_world::entity_move::MoverType::SelfMovement,
            delta,
        );
        let mut delta = gate.delta();
        // Entity.move: a stuck multiplier scales this move and zeroes the velocity.
        if c.stuck.length_squared() > 1.0e-7 {
            delta = delta.multiply(c.stuck);
            c.stuck = Vec3::ZERO;
            velocity = Vec3::ZERO;
        }
        let scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        // A zero move stays zero whatever surrounds it, so a cart at rest gathers no entity boxes.
        let entities = if delta.length_squared() == 0.0 {
            Vec::new()
        } else {
            let area = c.bounds_at(position).inflate(Vec3::new(2.0, 2.0, 2.0));
            self.entity_collisions(lp, Mover::Cart { id, area })
        };
        let mut scene = sunrise_level::collisions::EntityCollisions {
            blocks: scene,
            entities: &entities,
            border: Some((lp.common.lv.border.geometry(), [position.x, position.z])),
        };
        if let Ok(moved) = sunrise_sim::move_gate::entities_resolve(
            &mut gate,
            &mut scene,
            c.bounds_at(position),
            delta,
            0.0,
            c.ground.on_ground,
        ) {
            let from = position;
            // `Entity.move` compares Y exactly (`Mth.equal` is only for X and Z).
            vertical = delta.y != moved.y;
            let landed_bounds = c.bounds_at(Vec3::new(
                position.x + moved.x,
                position.y + moved.y,
                position.z + moved.z,
            ));
            let store_gate = StoreMoveGate::from_world(&gate, moved, Some(landed_bounds));
            if let MoveOutcome::Moved(record) = self
                .edit_server(lp)
                .move_entity(ServerOccupant::Entity(key), &store_gate)
            {
                position = record.to_pos;
            }
            // `Entity.move` records it unless blocked; only `NewMinecartBehavior` sweeps it.
            if self.minecart_improvements()
                && (moved.length_squared() > 1.0e-7
                    || delta.length_squared() - moved.length_squared() < 1.0e-7)
            {
                c.recorded_moves.push(sunrise_sim::entities::Movement {
                    from,
                    to: position,
                    wanted: Some(delta),
                });
            }
            let side = game_side!(lp; self);
            let motion = sunrise_sim::motion::BodyMotion {
                world: &lp.common.lv.world,
                collision: self.common.collision,
                facts: self.common.res.facts(),
                blocks: Some(&self.common.motion.blocks),
                context: &self.common.loop_context,
                side: Some(&side),
            };
            if !gate.skipped() {
                motion.record_move(
                    sunrise_sim::motion::BodyCollision {
                        footprint: (position, c.bounds_at(position)),
                        movement: (delta, moved),
                        authoritative: true,
                        context: sunrise_sim::motion::BodyMotion::entity_context(id, position),
                        subject: None,
                    },
                    &mut c.ground,
                );
            }
            let effect = motion.legacy_contact(position, &c.ground);
            let (fall_distance, landing) = self.cart_move_fall(lp, c, (id, position), from, moved);
            c.fall_distance = fall_distance;
            if landing.is_some()
                && (!self.finish_cart_landing(lp, landing, effect, |game, lp, power| {
                    game.explode_cart(lp, key, c, power)
                }) || !lp.common.lv.bodies.carts.contains(key)
                    || lp
                        .common
                        .lv
                        .persist
                        .contains_removal(&super::commands::Target::Cart(id)))
            {
                return (false, vertical);
            }
            let entity = (id, c.kind.id());
            let response = self
                .common
                .body_motion(&lp.common, &game_side!(lp; self))
                .restitute(
                    entity,
                    sunrise_sim::motion::BodyMove {
                        wanted: delta,
                        moved,
                        effect,
                    },
                    sunrise_sim::entity_rules::EntityRules::get_gravity(c),
                    0.95_f32,
                    velocity,
                    c.fall_distance,
                );
            velocity = self.finish_body_restitution(lp, entity, position, response);
            self.common
                .body_motion(&lp.common, &game_side!(lp; self))
                .apply_block_speed(position, &mut velocity);
        }
        self.set_cart_velocity(lp, key, velocity);
        // OldMinecartBehavior applies block effects here and at tick end. NewMinecartBehavior applies them after recording each track step. A hurt that breaks the cart there ends the move.
        if !self.minecart_improvements() {
            return (
                self.cart_block_effects(lp, key, c, position, sense),
                vertical,
            );
        }
        (true, vertical)
    }

    /// Publish a cart's velocity into its base.
    fn set_cart_velocity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        velocity: Vec3,
    ) {
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(velocity);
        }
    }
}

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;

use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;
