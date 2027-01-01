//! Mob status-effect ticking (`tick_effects`, `EffectPass`, and suspended hurt/expiry steps).
use super::*;

/// Run the effect pass without pausing for a damage owner, for the effect tests. A hurt it deals leaves its teleport pending.
#[cfg(any(test, feature = "test-support"))]
pub fn tick_effects(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    context: &LoopContext,
    level: &mut DamageLevel<'_>,
    mods: Option<&dyn crate::mobs::ModEffectTicks>,
) {
    tick_effects_hurting(m, base, synced, context, level, mods, &mut |_, _, _| {});
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn tick_effects_hurting(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    context: &LoopContext,
    level: &mut DamageLevel<'_>,
    mods: Option<&dyn crate::mobs::ModEffectTicks>,
    after_effect: &mut dyn FnMut(&mut Mob, &mut EntityBase, &mut MobSyncedWork),
) {
    let pass = EffectPass::new(m);
    tick_effects_until_hurt(
        m,
        base,
        synced,
        context,
        level,
        mods,
        after_effect,
        false,
        pass,
    );
}

#[derive(Debug)]
pub(super) struct EffectPass {
    pub(super) index: usize,
    pub(super) end: usize,
    pub(super) max_absorption: f32,
    pub(super) interrupted: Option<SuspendedEffect>,
    pub(super) stop_after_current: bool,
}

impl EffectPass {
    pub(super) fn new(m: &Mob) -> Self {
        Self {
            index: 0,
            end: m.extra.effects.len(),
            max_absorption: crate::mobs::armor::max_absorption(m),
            interrupted: None,
            stop_after_current: false,
        }
    }

    pub(super) fn detached_expiry_of(
        m: &Mob,
        i: usize,
        effect: &'static str,
        expired: bool,
    ) -> Option<(usize, i32)> {
        let active = m.extra.effects.get(i).filter(|e| e.id == effect)?;
        active.registry_index.and_then(|index| {
            if expired {
                return Some((index, active.amplifier));
            }
            if active.duration != 1 {
                return None;
            }
            match m.extra.effect_chains.iter().find(|e| e.id == active.id) {
                Some(hidden) if hidden.duration == -1 || hidden.duration > 1 => None,
                Some(hidden) => Some((index, hidden.amplifier)),
                None => Some((index, active.amplifier)),
            }
        })
    }

    pub(super) fn suspend(
        mut self,
        m: &mut Mob,
        i: usize,
        end: usize,
        mut tick: EffectTick,
    ) -> Self {
        // Removing the active effect does not stop its in-flight tickServer. Keep the expiry inputs in case there is no longer a live row to finish.
        if tick.detached_expiry.is_none() {
            tick.detached_expiry = Self::detached_expiry_of(m, i, tick.effect, tick.expired);
        }
        let effects = &mut m.extra.effects;
        // A stamp belongs to the instance, not the index where the vector stores it.
        for (index, effect) in effects.iter_mut().enumerate() {
            effect.pass_slot = index + 1;
        }
        self.index = i;
        self.end = end;
        self.interrupted = Some(SuspendedEffect {
            instance: (i < effects.len()).then_some(i + 1),
            instances: effects.len(),
            revision: m.extra.effects_revision,
            tick,
        });
        self
    }
}

#[derive(Debug)]
pub(super) struct SuspendedEffect {
    pub(super) instance: Option<usize>,
    pub(super) instances: usize,
    pub(super) revision: u64,
    pub(super) tick: EffectTick,
}

#[derive(Debug)]
pub(super) struct EffectTick {
    pub(super) effect: &'static str,
    pub(super) expired: bool,
    pub(super) changes: std::vec::IntoIter<crate::mobs::MobEffectAction>,
    pub(super) detached_expiry: Option<(usize, i32)>,
}
/// `LivingEntity.tickEffects`: each active effect's `MobEffectInstance.tickServer`. `after_effect` runs after each effect's tick, before its countdown, so a hurt the tick dealt finishes there: `hurtServer` teleports inside the hurt, before the next effect's hurt draws (#1608).
pub(super) fn tick_effects_until_hurt(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    context: &LoopContext,
    level: &mut DamageLevel<'_>,
    mods: Option<&dyn crate::mobs::ModEffectTicks>,
    after_effect: &mut dyn FnMut(&mut Mob, &mut EntityBase, &mut MobSyncedWork),
    pause_hurt: bool,
    mut pass: EffectPass,
) -> Option<EffectPass> {
    // LivingEntity.tickEffects ticks each active effect with the mob's list still in place: the damage a Poison or Wither tick deals reads the list it finds (Resistance softens the hit, Infested spawns silverfish, a totem adds its effects to it). An effect a tick appends ticks from the next tick on.
    let mut first = pass.end;
    let holder = base.id.get();
    // Finish expiry before the next callback reads the holder. A cancelled expiry keeps even a zero-duration instance; hidden promotion happens before this.
    let finish_expiry = |m: &mut Mob,
                         synced: &mut MobSyncedWork,
                         registered: Option<(usize, i32)>,
                         remove: Option<&str>| {
        let mut cancel = false;
        if let (Some(mods), Some((index, amplifier))) = (mods, registered) {
            mods.effect_expired(holder, index, amplifier, &mut cancel);
        }
        // NeoForge posts Expired before iterator.remove(), even if removal will fail because a callback already invalidated the iterator.
        if let Some(id) = remove.filter(|_| !cancel) {
            m.retain_effects(synced, |effect| effect.id != id);
            true
        } else {
            false
        }
    };
    let mut i = pass.index;
    if pass.interrupted.is_none() {
        for (index, stored) in m.extra.effects.iter_mut().enumerate() {
            stored.pass_slot = index + 1;
        }
    }
    while pass.interrupted.is_some() || (i < m.extra.effects.len() && i < first) {
        // Track slot, revision, and len so structural edits relocate by `pass_slot` and stop the pass (#4190).
        let mut tick_edit: Option<(usize, u64, usize)> = None;
        let reconcile_tick_edit =
            |m: &Mob, pass: &mut EffectPass, i: &mut usize, edit: Option<(usize, u64, usize)>| {
                let Some((instance_slot, revision, instances)) = edit else {
                    return;
                };
                let effects = &m.extra.effects;
                let changed = m.extra.effects_revision != revision
                    || effects.len() != instances
                    || effects
                        .get(*i)
                        .is_none_or(|effect| effect.pass_slot != instance_slot);
                if changed {
                    pass.stop_after_current = true;
                    *i = effects
                        .iter()
                        .position(|effect| effect.pass_slot == instance_slot)
                        .unwrap_or(effects.len());
                }
            };
        let tick = if let Some(SuspendedEffect {
            instance,
            instances,
            revision,
            tick,
        }) = pass.interrupted.take()
        {
            let effects = &m.extra.effects;
            // LivingEntity catches the iterator's concurrent-modification exception. The interrupted instance finishes first, but a structurally edited list is not advanced. An in-place update does not invalidate the iterator.
            pass.stop_after_current |= m.extra.effects_revision != revision
                || effects.len() != instances
                || effects
                    .iter()
                    .enumerate()
                    .any(|(index, effect)| effect.pass_slot != index + 1);
            i = instance
                .and_then(|slot| effects.iter().position(|effect| effect.pass_slot == slot))
                .unwrap_or(effects.len());
            tick
        } else {
            let (effect, amp) = (m.extra.effects[i].id, m.extra.effects[i].amplifier);
            // MobEffectInstance.tickServer: an infinite (-1) effect times its ticks by the mob's tickCount and never counts down.
            let infinite = m.extra.effects[i].duration == -1;
            // MobEffectInstance.tickServer: without remaining duration the instance ticks nothing; resolve its expiry before the next instance.
            if !infinite && m.extra.effects[i].duration <= 0 {
                let registered = m.extra.effects[i].registry_index.map(|index| (index, amp));
                if finish_expiry(m, synced, registered, Some(effect)) {
                    first -= 1;
                } else {
                    i += 1;
                }
                continue;
            }
            let detached_if_expiring = EffectPass::detached_expiry_of(m, i, effect, false);
            let detached_if_refused = m.extra.effects[i].registry_index.map(|index| (index, amp));
            tick_edit = Some((
                m.extra.effects[i].pass_slot,
                m.extra.effects_revision,
                m.extra.effects.len(),
            ));
            let count = if infinite {
                base.tick_count as i32
            } else {
                m.extra.effects[i].duration
            };
            let interval = |period: i32| period.wrapping_shr(amp as u32).max(1);
            // A refused mod effect expires before the next effect ticks.
            let mut expired = false;
            let mut changes = Vec::new();
            match effect {
                "minecraft:poison"
                    if count % interval(25) == 0
                        && !m.kind.flags.undead
                        && synced.health() > 1.0 =>
                {
                    m.damage(base, synced, level, 1.0, Damage::of(DamageKind::Magic));
                }
                "minecraft:wither" if count % interval(40) == 0 => {
                    // WitherMobEffect.applyEffectTick: damageSources().wither().
                    m.damage(base, synced, level, 1.0, Damage::of(DamageKind::Wither));
                }
                // InstantenousMobEffect: applied on every tick it has time left (`/effect give` keeps the effect listed for its few ticks; the hit frames let a harming one through once).
                "minecraft:instant_damage" | "minecraft:instant_health" if count >= 1 => {
                    m.apply_heal_or_harm(
                        base,
                        synced,
                        context,
                        level,
                        effect == "minecraft:instant_damage",
                        m.kind.flags.undead,
                        amp,
                        1.0,
                    );
                }
                "minecraft:regeneration"
                    if count % interval(50) == 0 && !m.kind.flags.undead && synced.alive() =>
                {
                    m.heal(base, synced, context, &|| level.reads(), 1.0);
                }
                // AbsorptionMobEffect.applyEffectTick (asked on every tick): false once the absorption is used up, so tickServer drops the effect before it counts down.
                "minecraft:absorption" if m.absorption <= 0.0 => {
                    expired = true;
                }
                id if sunrise_game_data::potions::is_mod_effect(id) => {
                    if let Some(mods) = mods
                        && let Some(index) = m.extra.effects[i].registry_index
                    {
                        let tick = mods.tick_mod_effect(index, m, base, synced.read(), count, amp);
                        expired = !tick.keep;
                        changes = tick.actions;
                    }
                }
                _ => {}
            }
            after_effect(m, base, synced);
            let tick = EffectTick {
                effect,
                expired,
                changes: changes.into_iter(),
                detached_expiry: if expired {
                    detached_if_refused
                } else {
                    detached_if_expiring
                },
            };
            if pause_hurt && m.hurt_needs_owner() {
                reconcile_tick_edit(m, &mut pass, &mut i, tick_edit);
                return Some(pass.suspend(m, i, first, tick));
            }
            tick
        };
        let EffectTick {
            effect,
            expired,
            mut changes,
            detached_expiry,
        } = tick;
        while let Some(change) = changes.next() {
            match change {
                crate::mobs::MobEffectAction::Heal(amount) => {
                    m.heal(base, synced, context, &|| level.reads(), amount);
                }
                crate::mobs::MobEffectAction::Hurt(kind, amount) => {
                    m.damage(base, synced, level, amount, Damage::of(kind));
                    after_effect(m, base, synced);
                    if pause_hurt && m.hurt_needs_owner() {
                        reconcile_tick_edit(m, &mut pass, &mut i, tick_edit);
                        return Some(pass.suspend(
                            m,
                            i,
                            first,
                            EffectTick {
                                effect,
                                expired,
                                changes,
                                detached_expiry,
                            },
                        ));
                    }
                }
            }
        }
        // LivingEntity.tickEffects catches CME: finish current countdown by `pass_slot`, skip removal, end pass.
        reconcile_tick_edit(m, &mut pass, &mut i, tick_edit);
        if m.extra.effects.get(i).is_some_and(|e| e.id == effect) {
            if !expired {
                if let Some(hidden) = m.extra.effect_chains.iter_mut().find(|e| e.id == effect) {
                    hidden.tick_down();
                }
                if m.extra.effects[i].duration != -1 {
                    m.extra.effects[i].duration -= 1;
                }
            } else if !pass.stop_after_current {
                m.extra.effects[i].duration = 0;
            }
            if !expired
                && m.extra.effects[i].duration == 0
                && let Some(chain) = m.extra.effect_chains.iter().position(|e| e.id == effect)
            {
                let mut hidden = m.extra.effect_chains.remove(chain);
                if effect == "minecraft:absorption" {
                    m.absorption = m.absorption.min(4.0 * (hidden.amplifier + 1) as f32);
                }
                m.extra.effects[i].update_from_instance(&hidden);
                // `tickServer`'s onExpire: `onEffectUpdated(instance, true, null)`, the modifiers of the amplifier that is active now.
                let def = m.extra.effects[i]
                    .registry_index
                    .and_then(sunrise_game_data::potions::effect_by_index);
                m.set_effect_modifiers(synced, effect, def, Some(hidden.amplifier));
                m.extra.ambient_effects.retain(|e| *e != effect);
                if hidden.ambient {
                    m.extra.ambient_effects.push(effect);
                }
                m.extra.hidden_effects.retain(|e| *e != effect);
                if !hidden.visible {
                    m.extra.hidden_effects.push(effect);
                }
                if let Some(next) = hidden.hidden.take() {
                    m.extra.effect_chains.push(*next);
                }
                m.effects_dirty = true;
            }
        }
        let removed = if let Some(active) = m.extra.effects.get(i).filter(|e| e.id == effect) {
            if expired || (active.duration <= 0 && active.duration != -1) {
                let registered = active.registry_index.map(|index| (index, active.amplifier));
                finish_expiry(
                    m,
                    synced,
                    registered,
                    (!pass.stop_after_current).then_some(effect),
                )
            } else {
                // LivingEntity.tickEffects refreshes a surviving effect every 600 ticks.
                m.effects_dirty |= active.duration > 0 && active.duration % 600 == 0;
                false
            }
        } else {
            finish_expiry(m, synced, detached_expiry, None)
        };
        if removed {
            // Removal shifts the next original effect into this slot. Shrink the original-pass boundary too, so newly appended effects still wait.
            first -= 1;
        } else {
            i += 1;
        }
        if pass.stop_after_current {
            break;
        }
    }
    let max_absorption = crate::mobs::armor::max_absorption(m);
    if max_absorption != pass.max_absorption {
        m.absorption = m.absorption.min(max_absorption);
    }
    None
}
