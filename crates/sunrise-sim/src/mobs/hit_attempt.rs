//! Observe base/species invulnerability once per living hit attempt, before equipment.
use super::*;
use sunrise_game_data::tags::{DamageTypeTag, EntityTypeTag, TagGeneration};

impl Mob {
    pub(super) fn remember_accepted_hit(
        &mut self,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        level: &DamageLevel<'_>,
        source: &Damage,
        accepted: bool,
    ) {
        if accepted {
            self.death_canceled = false;
            self.accepted_hit =
                level.accepted_hit(crate::health::Hurting::Mob(self, base, synced, source));
        }
    }
    /// WitherBoss refuses its friends after asking isInvulnerableTo, not at the caller.
    pub(super) fn attacker_allows_damage(&self, source: &Damage, tags: &TagGeneration) -> bool {
        !source
            .attacker_species
            .is_some_and(|attacker| wither::shielded_from_id(self.species(), attacker, tags))
    }

    /// Observe the complete attempt once; an explicit allow overrides an initial refusal.
    pub(super) fn invulnerable_to_attempt(
        &self,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        level: &mut DamageLevel<'_>,
        source: &Damage,
    ) -> (bool, bool) {
        let vanilla = self.base_damage_immune(base, level, source);
        let immune = level.invulnerability_check(
            crate::health::Hurting::Mob(self, base, synced, source),
            vanilla,
        );
        (immune, vanilla && !immune)
    }

    /// `Entity.isInvulnerableToBase`, with the species' short-circuit rules.
    pub(super) fn base_damage_immune(
        &self,
        base: &EntityBase,
        level: &DamageLevel<'_>,
        source: &Damage,
    ) -> bool {
        use sunrise_world::damage_immunity::ImmunityTag;

        let tags = level.damage_tags();
        let bypasses = source.has(DamageTypeTag::BypassesInvulnerability, tags);
        let reflected = self.reflected_fireball(source, level.attack());
        let digging =
            self.species() == Species::Warden && warden::digging_or_emerging(self) && !bypasses;
        // Ghast.isInvulnerableTo can short-circuit the shared living predicate.
        let flagged_ghast =
            self.species() == Species::Ghast && self.is_invulnerable_to(base, source, tags);
        digging
            || if reflected || flagged_ghast {
                base.is_removed() || flagged_ghast
            } else {
                crate::health::BodyImmunity {
                    removed: base.is_removed(),
                    invulnerable: self.is_invulnerable(base),
                    creative_source: self.creative_attacker,
                    fire_immune: self.fire_immune(),
                    fall_immune: self.in_entity_tag(EntityTypeTag::FallDamageImmune, tags),
                    source_has_tag: |tag| match tag {
                        ImmunityTag::BypassesInvulnerability => bypasses,
                        ImmunityTag::Fire => source.has(DamageTypeTag::IsFire, tags),
                        ImmunityTag::Fall => source.has(DamageTypeTag::IsFall, tags),
                        _ => false,
                    },
                }
                .vanilla()
            }
    }

    /// `EnchantmentHelper.isImmuneToDamage`: evaluate active enchantments in worn slots.
    pub(super) fn enchantment_immune(&self, level: &mut DamageLevel<'_>, source: &Damage) -> bool {
        use sunrise_items::equipment::{HEAD, SLOT_NAMES};

        let Some(items) = level.tags() else {
            return false;
        };
        let attack = level.attack();
        let source = crate::health::mob_source(source, attack);
        let context = attack.enchantment_context(source, &self.kind.id);
        let gear = gear::gear(self);
        let equipment = SLOT_NAMES
            .into_iter()
            .enumerate()
            .filter_map(|(slot, name)| {
                let stack = self
                    .extra
                    .slot_stack(slot)
                    .filter(|stack| stack.count != 0)?;
                let levels = gear
                    .filter(|_| slot <= HEAD)
                    .map(|gear| gear.slots[finalize::gear_slot(slot)].as_slice())
                    .filter(|levels| !levels.is_empty())
                    .unwrap_or_else(|| stack.enchantments());
                Some((levels, name))
            });
        let enchantments = &items.enchantments;
        let Ok(random) = level.random() else {
            return false;
        };
        enchantments.is_damage_immune(enchantments.damage_immunities(equipment), &context, random)
    }
}
