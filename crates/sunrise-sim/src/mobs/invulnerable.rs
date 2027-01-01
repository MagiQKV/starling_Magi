//! Who may hurt a mob: `LivingEntity.isInvulnerableTo`'s `Entity.isInvulnerableToBase` term,
//! and the dead-or-removed guard every damage hook runs after (`LivingIncomingDamageEvent`).
use super::{Damage, Mob, MobSyncedRef, Who};
use crate::store::base::EntityBase;
use sunrise_game_data::tags::{DamageTypeTag, TagGeneration};

impl Mob {
    /// `Ghast.isReflectedFireball`: a player returning a `LargeFireball` gets
    /// past a ghast's fire immunity, regardless of the damage type.
    pub(super) fn reflected_fireball(
        &self,
        source: &Damage,
        attack: &crate::health::Attack,
    ) -> bool {
        &*self.kind.id == "minecraft:ghast"
            && source.attacker == Some(Who::Player)
            && attack.direct_is_large_fireball(source)
    }

    /// `Entity.isInvulnerableToBase`'s invulnerability term: `Invulnerable` or
    /// `invulnerable_time` left, which only #bypasses_invulnerability or a blow a creative
    /// player caused (`DamageSource.isCreativePlayer`) gets past.
    pub fn is_invulnerable_to(
        &self,
        base: &EntityBase,
        source: &Damage,
        tags: &TagGeneration,
    ) -> bool {
        self.is_invulnerable(base)
            && !self.creative_attacker
            && !source.has(DamageTypeTag::BypassesInvulnerability, tags)
    }
    /// `LivingEntity.isInvulnerableTo` and dead or removed: only #bypasses_invulnerability or a
    /// creative player's blow gets past the flag. The guard every damage hook runs after
    /// (`LivingIncomingDamageEvent`).
    pub fn refuses_damage(
        &self,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        source: &Damage,
        tags: &TagGeneration,
    ) -> bool {
        self.extra.client_side
            || !synced.alive()
            || base.is_removed()
            || self.is_invulnerable_to(base, source, tags)
            || (source.has(DamageTypeTag::IsFire, tags) && self.fire_immune())
    }
}
