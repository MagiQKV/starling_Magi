//! Merchant handles for villagers temporarily lent to an AI tick.
use super::GoalCx;
use mod_api::{MerchantOffer, MerchantRef, PlayerRef};
use sunrise_sim::mobs::{Mob, Species, villager::VILLAGER_TYPES};
use sunrise_sim::store::base::EntityBase;

impl GoalCx<'_, '_> {
    fn lent_merchant(&self, merchant: MerchantRef) -> Option<(&Mob, &EntityBase)> {
        let read = self.entity_row(merchant.entity())?;
        let (mob, base) = (read.mob, read.base);
        (self.w.goal_host?.merchant_is_live(base)
            && matches!(mob.species(), Species::Villager | Species::WanderingTrader))
        .then_some((mob, base))
    }

    pub(super) fn r_merchant_offers(&self, merchant: MerchantRef) -> Option<Vec<MerchantOffer>> {
        let (mob, base) = self.lent_merchant(merchant)?;
        self.w.goal_host?.merchant_offers_lent(mob, base)
    }

    pub(super) fn r_merchant_trading_player(&self, merchant: MerchantRef) -> Option<PlayerRef> {
        let (mob, base) = self.lent_merchant(merchant)?;
        self.w.goal_host?.merchant_trading_player_lent(mob, base)
    }

    pub(super) fn r_merchant_profession(&self, merchant: MerchantRef) -> Option<String> {
        let (mob, _) = self.lent_merchant(merchant)?;
        (mob.species() == Species::Villager).then(|| mob.extra.profession.id())
    }

    pub(super) fn r_merchant_level(&self, merchant: MerchantRef) -> Option<i32> {
        let (mob, base) = self.lent_merchant(merchant)?;
        if mob.species() != Species::Villager {
            return None;
        }
        Some(
            self.w
                .goal_host?
                .merchant_trade_state_lent(mob, base)
                .1
                .max(1),
        )
    }

    pub(super) fn r_merchant_villager_type(&self, merchant: MerchantRef) -> Option<String> {
        let (mob, _) = self.lent_merchant(merchant)?;
        (mob.species() == Species::Villager).then(|| {
            let name = VILLAGER_TYPES[mob.extra.variant as usize % VILLAGER_TYPES.len()];
            format!("minecraft:{name}")
        })
    }

    pub(super) fn r_merchant_xp(&self, merchant: MerchantRef) -> Option<i32> {
        let (mob, base) = self.lent_merchant(merchant)?;
        if mob.species() != Species::Villager {
            return None;
        }
        Some(self.w.goal_host?.merchant_trade_state_lent(mob, base).0)
    }
}
