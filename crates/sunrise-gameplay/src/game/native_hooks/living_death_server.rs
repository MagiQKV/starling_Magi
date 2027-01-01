use super::*;

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// A veto skips the dragon's dying transition, kill credit, and post hook.
    pub(in crate::game) fn dragon_death_canceled(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dragon: u32,
        source: &HurtSource<'_>,
        weapon: Option<&sunrise_items::items::ItemStack>,
    ) -> bool {
        if !mod_api::__private::enabled_listened(mod_api::HookId::LivingDeath) {
            return false;
        }
        let weapon = weapon.and_then(|stack| stack.try_into_api().ok());
        let mut cancel = false;
        self.native_living_death(
            lp,
            dragon,
            "minecraft:ender_dragon",
            source,
            weapon.as_ref(),
            &mut cancel,
        );
        cancel
    }
    /// `LivingEntity.die`: a veto skips its whole tail, without supplying revive health.
    pub(crate) fn mob_death_canceled(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        mob: &sunrise_sim::mobs::Mob,
    ) -> bool {
        if mob.death_canceled {
            return true;
        }
        if !mod_api::__private::listened(mod_api::HookId::LivingDeath) {
            return false;
        }
        let accepted = mob
            .accepted_hit
            .as_ref()
            .filter(|hit| hit.belongs_to(mob.last_damage));
        let (_, causing) = self.mob_damage_source(lp, id, mob);
        let attack = self.attack_of(lp, causing as i32);
        let fallback = mob.last_damage.map_or(
            HurtSource {
                damage_type: "minecraft:generic",
                causing: 0,
                direct: 0,
                position: None,
                direct_type: None,
            },
            |(damage, _)| mob_source(&damage, &attack),
        );
        let source = accepted.map_or(fallback, |hit| hit.source());
        let weapon = accepted
            .and_then(|hit| hit.weapon.as_ref())
            .or_else(|| attack.weapon_of(source.direct));
        let weapon = weapon.and_then(|stack| stack.try_into_api().ok());
        let kind = super::mob_kind(mob);
        let mut cancel = false;
        self.native_living_death(lp, id, &kind, &source, weapon.as_ref(), &mut cancel);
        if cancel
            && let Some(key) = crate::game::server_side::native_mob_refs::mob_key(lp, id)
            && let Some(health) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                .map(|synced| synced.health())
            && let Some(body) = crate::game::server_side::native_mob_refs::mob_body_mut(lp, id)
        {
            body.death_canceled = health <= 0.0;
            if !body.death_canceled {
                body.death_time = 0;
                self.clear_living_died(lp, id);
            }
        }
        cancel
    }
}

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// `LivingEntity.die`: the complete accepted killing source and its weapon,
    /// before any loot, experience or death message. Cancelling leaves health
    /// exactly where the listener left it; an unhealed body ticks away without loot.
    pub(in crate::game) fn native_living_death(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: u32,
        kind: &str,
        source: &HurtSource<'_>,
        weapon: Option<&mod_api::ItemStack>,
        cancel: &mut bool,
    ) {
        self.fire_living_death(lp, entity, kind, source, weapon, cancel);
    }
}
