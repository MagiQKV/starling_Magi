//! Recorded projectile weapons and the death-loot producer.
use super::*;

impl crate::game::CommonGame<'_> {
    /// `DamageSources.arrow` / `trident`: type and tags follow the actual projectile.
    pub fn projectile_damage_kind(&self, shot: &Projectile) -> DamageKind {
        match shot.kind {
            ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. } => {
                DamageKind::Arrow
            }
            ProjectileKind::SmallFireball | ProjectileKind::LargeFireball { .. } => {
                DamageKind::Fireball
            }
            _ => DamageKind::Thrown,
        }
    }
    pub fn set_projectile_source(attack: &mut Attack, shot: u32, shot_proj: &Projectile) {
        attack.projectile = Some(shot as i32);
        attack.enchantment_direct = Some(sunrise_sim::health::EnchantmentActor {
            id: shot as i32,
            kind: shot_proj.entity_type().into(),
            motion: None,
        });
        attack.projectile_kind = Self::projectile_direct_entity(&shot_proj.kind);
        attack.projectile_type = Some(shot_proj.entity_type());
    }
    /// Classify a projectile's vanilla `DamageSource.getDirectEntity()` family.
    pub fn projectile_direct_entity(kind: &ProjectileKind) -> sunrise_sim::health::DirectEntity {
        match kind {
            ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. } => {
                sunrise_sim::health::DirectEntity::Arrow
            }
            ProjectileKind::LargeFireball { .. } => {
                sunrise_sim::health::DirectEntity::LargeFireball
            }
            _ => sunrise_sim::health::DirectEntity::Projectile,
        }
    }
}
