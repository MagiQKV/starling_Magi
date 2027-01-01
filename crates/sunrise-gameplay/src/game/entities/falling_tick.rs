//! `FallingBlockEntity.tick` as one scheduled turn: its move, its landing or drop, and the parts' notice of a tick it ends in the air.
use crate::game::{ServerGame, server_side::ServerTurn};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
};
use sunrise_gameplay_common::game::{FallStep, FallingBlock, collision_source::Mover};
use sunrise_sim::store::key::EntityKey;
use sunrise_world::registry::BlockStateId;

/// Whether the falling block `key` still has its store row and its body.
fn falling_live(lp: &ServerTurn, key: EntityKey) -> bool {
    lp.common
        .lv
        .store
        .base(key)
        .is_some_and(|base| !base.is_removed())
        && lp.common.lv.bodies.falling.contains(key)
}

impl ServerGame<'_> {
    /// `FallingBlockEntity.tick` after `baseTick` for the falling block `key`; an error from its collision search leaves its position and age as they were.
    pub fn tick_falling_body(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let Some(base) = lp
            .common
            .lv
            .store
            .base(key)
            .filter(|base| !base.is_removed())
        else {
            return Ok(());
        };
        let (id, at, velocity) = (base.id.get(), base.position(), base.velocity);
        let Some(f) = lp.common.lv.bodies.falling.get(key).cloned() else {
            return Ok(());
        };
        let area = f.bounds_at(at).expand_towards(velocity);
        let mut entities = Vec::new();
        sunrise_sim::entities::ObstacleGrid::new(self.entity_collisions(lp, Mover::Passive))
            .near(area.inflate(Vec3::new(1.0, 1.0, 1.0)), &mut entities);
        self.with_entity_held_out(lp, id, |game, lp| {
            game.advance_falling(lp, key, f, velocity, &entities)
        })
    }

    /// Ticks the unbound state clone `f` of the block `key` and stores it back, so a failed move leaves the resident body as it was.
    fn advance_falling(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        mut f: FallingBlock,
        mut velocity: Vec3,
        entities: &[Aabb],
    ) -> sunrise_game_data::Result<()> {
        let Some(id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
            return Ok(());
        };
        let step = self.fall_step(lp, key, &mut f, &mut velocity, entities)?;
        if !falling_live(lp, key) {
            return Ok(());
        }
        self.put_falling_state(lp, key, &f);
        self.put_body_velocity(lp, key, velocity);
        if matches!(step, FallStep::Falling) {
            self.store_falling_back(lp, key, f);
            return Ok(());
        }
        match self.finish_falling_step(lp, key, step, f) {
            Some(kept) if falling_live(lp, key) => {
                // Entity.scale(getAirDrag()) ends the tick of a block that stays.
                let velocity = sunrise_sim::entity_rules::scale_air_drag(velocity);
                self.put_body_velocity(lp, key, velocity);
                self.store_falling_back(lp, key, kept);
            }
            _ if falling_live(lp, key) => self.discard_falling(lp, key, id),
            _ => {}
        }
        Ok(())
    }

    /// Puts the ticked block back in its column and tells its parts it ended the tick in the air.
    fn store_falling_back(&mut self, lp: &mut ServerTurn, key: EntityKey, mut f: FallingBlock) {
        let state = f.state;
        if let Some(slot) = lp.common.lv.bodies.falling.get_mut(key) {
            std::mem::swap(&mut f.attachment_lifetime, &mut slot.attachment_lifetime);
            *slot = f;
        }
        self.notify_falling_tick(lp, key, state);
    }

    /// Tells the parts that listen to `state` that the falling block `key` ended its tick still falling.
    fn notify_falling_tick(&mut self, lp: &mut ServerTurn, key: EntityKey, state: BlockStateId) {
        if !sunrise_gameplay_common::game::api_values::block_state::block_listens(
            mod_api::HookId::FallingTick,
            state,
        ) {
            return;
        }
        let Some(epoch) = self.common.native_lifecycle.epoch() else {
            return;
        };
        let Some((id, p)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.id, base.position()))
        else {
            return;
        };
        let pos = BlockPos::new(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
        self.native_falling_tick(
            lp,
            state,
            pos,
            mod_api::EntityRef::new(epoch, id, mod_api::Incarnation::ENTITY),
        );
    }
}

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;
