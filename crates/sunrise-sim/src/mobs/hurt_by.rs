//! The mob that last hurt a mob (`LivingEntity.lastHurtByMob`): its record in
//! `Ai`, its end in `baseTick`, and what a hit or a stop being angry does to it.
use super::ai::Ai;
use super::{Damage, Mob, MobWorld, Species, Who};
use crate::store::base::EntityBase;
use sunrise_game_data::tags::{DamageTypeTag, TagGeneration};

// `LivingEntity.lastHurtByMob` is a lazy `EntityReference`: a record read back
// from `last_hurt_by_mob` stays the bare UUID (`Ai::last_hurt_by_ref`) until the
// game resolves it into `last_hurt_by`. `getLastHurtByMob` answers nothing for
// it and `baseTick` does not end it; its timestamp keeps aging.
impl Ai {
    /// `LivingEntity.setLastHurtByMob(who)`: the new record replaces a
    /// reference read back that was not resolved.
    pub fn hurt_by(&mut self, who: Who, tick: i32) {
        self.last_hurt_by = Some(who);
        self.last_hurt_by_ref = None;
        self.last_hurt_by_time = tick;
    }
    /// `LivingEntity.setLastHurtByMob(null)`, which also stamps the time.
    pub fn forget_hurt_by(&mut self, tick: i32) {
        self.last_hurt_by = None;
        self.last_hurt_by_ref = None;
        self.last_hurt_by_time = tick;
    }
}
impl Mob {
    /// The last hurting entity within vanilla's inclusive hundred-tick credit window.
    /// Resolving the reference and remembered-player precedence belong to the game.
    pub fn recent_hurt_by(&self, base: &EntityBase) -> Option<Who> {
        self.ai
            .last_hurt_by
            .filter(|_| (base.tick_count as i32).wrapping_sub(self.ai.last_hurt_by_time) <= 100)
    }
}

/// `LivingEntity.resolveMobResponsibleForDamage` and
/// `resolvePlayerResponsibleForDamage` after a hit landed: a mob's hit names
/// its attacker, unless the type is in `#no_anger` (`DamageTypeTagsProvider`
/// holds `mob_attack_no_aggro` alone, a goat's ram), which skips only the mob
/// record: a player's hit still counts for the kill credit.
pub(super) fn resolve(m: &mut Mob, base: &EntityBase, source: &Damage, tags: &TagGeneration) {
    let Some(who) = source.attacker else { return };
    if !source.has(DamageTypeTag::NoAnger, tags) {
        m.ai.hurt_by(who, base.tick_count as i32);
    }
    if who == Who::Player {
        m.ai.last_hurt_by_player = 100;
    }
}
/// The species' hooks that run before `LivingEntity.hurtServer`'s guards:
/// `Guardian.hurtServer`'s spikes answer its attacker even for a blow the
/// guardian then refuses.
pub(super) fn before_hurt(m: &mut Mob, base: &EntityBase, source: &Damage) {
    if matches!(m.species(), Species::Guardian | Species::ElderGuardian) {
        super::guardian::hurt_server(m, base, source);
    }
}
/// `LivingEntity.baseTick`'s hurt timers: `hurtTime` and `invulnerableTime`
/// count down, and the mob that hurt it is forgotten once it is not alive or
/// after more than 100 ticks. One that is not in the level
/// (`getLastHurtByMob` is null) goes on.
pub(super) fn base_tick(m: &mut Mob, base: &EntityBase, w: &MobWorld) {
    if m.hurt_time > 0 {
        m.hurt_time -= 1;
    }
    if m.invulnerable > 0 {
        m.invulnerable -= 1;
    }
    if let Some(who) = m.ai.last_hurt_by
        && let Some(by) = w.target_info(who)
        && (!by.alive || (base.tick_count as i32).wrapping_sub(m.ai.last_hurt_by_time) > 100)
    {
        m.ai.forget_hurt_by(base.tick_count as i32);
    }
}
