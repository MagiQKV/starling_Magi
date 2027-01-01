//! Spears (`KineticWeapon`): holding the use button charges the spear, and
//! from `delay_ticks` on every living entity along the view that the
//! player's speed allows is stabbed: the damage grows with the speed
//! relative to the target, the knockback and the dismount need the
//! attacker's own speed, and each condition runs out after its time
//! (`Item.use`, `ItemStack.onUseTick`, `KineticWeapon.damageEntities`,
//! `Player.stabAttack`). The hit's feedback (`onKineticHit`) reaches the
//! players around as entity event 2. A left click jabs instead
//! (`PiercingWeapon.attack`), which Lunge turns into a dash.
use sunrise_core::geometry::Aabb;
#[allow(unused_imports)]
pub use sunrise_sim::spear_sim::hits_in_reach;
use sunrise_sim::store::key::EntityKey;
use {
    sunrise_sim::attack_strength::delay, sunrise_sim::spear_sim::HIT_FEEDBACK_TICKS,
    sunrise_sim::spear_sim::Kinetic,
};

/// The key of this window's own player in `Game::kinetic_feedback`.
pub const OWN: i32 = i32::MIN;

/// What a stab reaches: a mob by store key or another player by `stab_players` index.
#[derive(Clone, Copy)]
pub enum Target {
    Mob(EntityKey),
    Player(usize),
}

impl crate::game::CommonGame<'_> {
    /// Record `LivingEntity.onKineticHit` if the feedback cooldown has elapsed.
    pub fn kinetic_hit_feedback(&mut self, _lp: &mut crate::game::CommonTurn, entity: i32) -> bool {
        let now = self.level_data.game_time;
        if self
            .kinetic_feedback
            .get(&entity)
            .is_none_or(|&t| now - t > HIT_FEEDBACK_TICKS)
        {
            self.kinetic_feedback.insert(entity, now);
            return true;
        }
        false
    }
}

pub trait SpearGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// The keyed boxes of the mobs a spear can hit: alive, not the vehicle ridden (`PiercingWeapon.canHitEntity`).
    fn hittable_mob_boxes(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        vehicle: Option<u32>,
    ) -> Vec<(EntityKey, Aabb)> {
        lp.common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let base = self.side_entity_base(lp, key)?;
                (self.side_mob_synced(lp, key)?.alive()
                    && !base.is_removed()
                    && vehicle != Some(base.id.get()))
                .then(|| (key, m.bounds(base)))
            })
            .collect()
    }

    /// `Player.cannotAttackWithItem` for the held item: a spear needs its
    /// `minimum_attack_charge` of 1, counting `tolerance` ticks more than the
    /// `ticker` ticks charged.
    fn cannot_attack_with_item(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        ticker: i32,
        tolerance: i32,
    ) -> bool {
        self.held(&lp.common)
            .is_some_and(|s| Kinetic::of(&s.item).is_some())
            && (ticker + tolerance) as f32 / delay(self.main_hand_attack_speed(lp)) < 1.0
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> SpearGameExt1<'__sg> for G {}

use crate::game::held_items::HeldItemsGameExt1 as _;

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;
