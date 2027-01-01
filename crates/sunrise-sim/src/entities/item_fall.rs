//! A dropped item's construction and its fall distance (`Entity.fallDistance`).
use super::{ItemEntity, ItemStep};
use crate::items::ItemStack;
use crate::store::entity_store::SyncBits;
use sunrise_core::geometry::Vec3;

impl ItemEntity {
    /// A fresh `ItemEntity`: full health, no age, delay or owner, not yet ticked.
    pub fn new(stack: ItemStack, position: Vec3, bob_offset: f32) -> Self {
        Self {
            size_answer: None,
            attachment_lifetime: Default::default(),
            no_gravity: false,
            health: 5,
            thrower: None,
            target: None,
            stack,
            previous: position,
            ground: Default::default(),
            vertical_collision: false,
            age: 0,
            synced_fire: false,
            stack_revision: 0,
            lifespan: Self::LIFETIME,
            pickup_delay: 0,
            bob_offset,
            sync_delta: SyncBits::EMPTY,
            stuck: Vec3::ZERO,
            was_touching_water: false,
        }
    }
    /// `Entity.move`'s fall bookkeeping after the item's move: `reset_clip`
    /// is the cast of a move of a block or more over fall-resetting blocks
    /// and water (the fall it leaves), then `checkFallDamage` adds the drop,
    /// narrowed to a float, outside water and ends the fall on the ground.
    pub fn check_fall(
        &mut self,
        fall_distance: &mut f64,
        step: &mut ItemStep,
        reset_clip: impl FnOnce(f64, Vec3, Vec3) -> f64,
    ) {
        let Some((from, moved, applied)) = step.fall_move else {
            return;
        };
        *fall_distance = if applied {
            reset_clip(step.prior_fall, from, moved)
        } else {
            step.prior_fall
        };
        if !self.was_touching_water && moved.y < 0.0 {
            *fall_distance -= f64::from(moved.y as f32);
        }
        if self.ground.on_ground {
            if let Some((_, distance)) = &mut step.landed {
                *distance = *fall_distance;
            }
            *fall_distance = 0.0;
        }
    }
    /// `Entity.baseTick`: lava halves the fall each tick.
    pub fn lava_fall(fall_distance: &mut f64, in_lava: bool) {
        if in_lava {
            *fall_distance *= 0.5;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::position::BlockPos;

    #[test]
    fn clipping_a_reset_block_resets_before_the_move_and_landing_notice() {
        let mut item = ItemEntity::new(ItemStack::new("minecraft:stone", 1), Vec3::ZERO, 0.0);
        let mut fall_distance = 0.0;
        item.ground.on_ground = true;
        let mut step = ItemStep {
            old_velocity: Vec3::ZERO,
            restitution: None,
            landed: Some((BlockPos::new(0, 0, 0), 12.0)),
            movement: Some(Vec3::new(0.0, -2.0, 0.0)),
            vertical_contact: None,
            fall_move: Some((Vec3::new(0.5, 3.0, 0.5), Vec3::new(0.0, -2.0, 0.0), true)),
            prior_fall: 10.0,
        };
        item.check_fall(&mut fall_distance, &mut step, |fall, _, _| {
            assert_eq!(fall, 10.0);
            0.0
        });
        assert_eq!(step.landed(), Some((BlockPos::new(0, 0, 0), 2.0)));
        assert_eq!(fall_distance, 0.0);
    }
}
