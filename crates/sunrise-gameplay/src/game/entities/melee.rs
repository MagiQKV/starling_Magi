//! A player's melee attack (`Player.attack`): the attack strength, critical and sweep attacks, and
//! what a hit on a target that is not a mob does.
use super::*;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use sunrise_sim::store::key::EntityKey;

/// Whether `key` still names a mob the level holds, not yet removed.
pub(in crate::game) fn live_mob(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> bool {
    let lv = &lp.common.lv;
    lv.bodies.mobs.contains(key) && lv.store.base(key).is_some_and(|base| !base.is_removed())
}

impl crate::game::ServerGame<'_> {
    /// `Player.getAttackStrengthScale(0.5)`.
    pub(in crate::game) fn attack_strength_scale(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> f32 {
        self.attack_strength_scale_at(lp, 0.5)
            .expect("finite partial tick")
    }

    /// `Player.getAttackStrengthScale(partial)` for the player in place.
    /// Returns `None` for a non-finite partial tick; finite partials are not restricted.
    pub(in crate::game) fn attack_strength_scale_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        partial: f32,
    ) -> Option<f32> {
        if !partial.is_finite() {
            return None;
        }
        let delay = sunrise_sim::attack_strength::delay(self.main_hand_attack_speed(lp));
        Some(((lp.pl.attack_ticks as f32 + partial) / delay).clamp(0.0, 1.0))
    }

    /// Sets the player in place's `attackStrengthTicker` to the fewest ticks for which
    /// `getAttackStrengthScale(0.5)` is 1.0 with the main hand's attack speed.
    pub(in crate::game::server_side) fn charge_attack_fully(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let delay = sunrise_sim::attack_strength::delay(self.main_hand_attack_speed(lp));
        // The cast saturates: with no attack speed the delay is infinite and no ticker reaches it.
        lp.pl.attack_ticks = (delay - 0.5).ceil() as i32;
    }

    /// `Player.isSweepAttack`: a charged, grounded sword hit below the movement
    /// limit, which `native_sweep_attack` may force or stop for the hit on `target`.
    pub(in crate::game) fn sweep_attack_position(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        scale: f32,
        crit: bool,
        target: &str,
    ) -> Option<[f64; 3]> {
        // Player.getSpeed: the movement speed attribute as it is now (the
        // field is only refreshed by the local movement step, never for a
        // server's player).
        let p = lp.common.pl.player.as_mut()?;
        if let Ok(speed) = p.attribute("minecraft:movement_speed") {
            p.speed = speed as f32;
        }
        if !self.sweep_decision(lp, scale, crit, target) {
            return None;
        }
        let p = lp.common.pl.player.as_ref()?;
        // Mth.sin / Mth.cos of yRot * (PI / 180), from its sine table.
        use sunrise_core::geometry::trig;
        let yaw = f64::from(lp.common.pl.yaw * trig::DEG_TO_RAD);
        Some([
            p.position.x - f64::from(trig::sin(yaw)),
            p.position.y + f64::from(p.dimensions.height) * 0.5,
            p.position.z + f64::from(trig::cos(yaw)),
        ])
    }

    /// `critical_hit` around the box `area` of entity `id` (`magic`: the
    /// enchanted hit instead of the crit).
    pub(in crate::game) fn area_critical_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
        area: Aabb,
        magic: bool,
    ) {
        let (feet, size) = (area.bottom_center(), area.size());
        self.critical_hit(
            lp,
            self.server.players.actor_conn(),
            id,
            [feet.x, feet.y, feet.z],
            size.x,
            size.y,
            magic,
        );
    }

    /// Player.attack with the attack-strength charge, crits and knockback.
    pub fn attack(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> bool {
        if self.common.spectator(&lp.common) {
            return false;
        }
        if let Some(hit) = self.server_crosshair_entity_hit(lp) {
            let lv = &lp.common.lv;
            let hit_id = u32::try_from(hit.id).ok();
            let hit_key = hit_id
                .and_then(mod_api::EntityId::new)
                .and_then(|id| lv.store.by_id(id)?.entity_key());
            if hit_key.is_some_and(|key| lv.bodies.falling.contains(key)) {
                return false;
            }
            if let (Some(tnt_id), true) = (
                hit_id,
                hit_key.is_some_and(|key| lv.bodies.tnts.contains(key)),
            ) {
                self.strike_general_row(lp, tnt_id, "minecraft:tnt");
                return true;
            }
        }
        // A painting nearer than the targeted block and mob breaks instead.
        if let Some((key, d)) = self.painting_hit(lp)
            && self.mob_hit(lp).is_none_or(|m| d < m.1)
            && self.before_block(lp, d)
        {
            // `BlockAttachedEntity.hurtServer` refuses first through `isInvulnerableToBase`.
            let painting = lp.common.lv.store.base(key).map(|base| base.id.get());
            if let Some(id) = painting
                && self.native_player_hit_invulnerable(lp, id, "minecraft:painting")
            {
                lp.pl.attack_ticks = 0;
            } else {
                self.break_painting(lp, key, true);
            }
            return true;
        }
        // A ghast's fireball or a wind charge in front: turned back.
        if self.attack_redirectable(lp) {
            return true;
        }
        if self.attack_frame(lp)
            || self.attack_armor_stand(lp)
            || self.attack_cushion(lp)
            || self.attack_boat(lp)
            || self.attack_cart(lp)
            || self.attack_dragon(lp)
            || self.attack_general_row(lp)
        {
            return true;
        }
        let Some((key, distance, _)) = self.mob_hit(lp) else {
            return false;
        };
        if !self.before_block(lp, distance) || !self.held_range_allows(lp, distance) {
            return false;
        }
        self.attack_mob(lp, key);
        // Minecraft.startAttack swings after the attack.
        self.swing_arm(lp);
        true
    }
}

impl crate::game::ServerGame<'_> {
    /// Whether the ray picked a general row and consumed the click.
    pub(in crate::game::server_side) fn attack_general_row(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let Some((eye, direction)) = self.aim(lp) else {
            return false;
        };
        let catalog = sunrise_gameplay_common::game::general::general_type_catalog();
        let lv = &lp.common.lv;
        let Some((id, kind, distance)) = lv
            .bodies
            .general
            .iter()
            .filter(|(_, row)| catalog.pickable(row.type_slot))
            .filter_map(|(key, row)| {
                let hit = sunrise_gameplay_common::game::ray_box(
                    eye,
                    direction,
                    lp.common.pl.entity_reach,
                    lv.store.bounds(key)?,
                )?;
                Some((
                    lv.store.base(key)?.id.get(),
                    catalog.key(row.type_slot),
                    hit,
                ))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))
        else {
            return false;
        };
        if !self.before_block(lp, distance)
            || !self.held_range_allows(lp, distance)
            || self.mob_hit(lp).is_some_and(|(_, d, _)| d <= distance)
        {
            return false;
        }
        self.strike_general_row(lp, id, kind);
        true
    }

    /// `Player.attack` on a general row: its type's part answers `hurtServer`. A refused
    /// blow still spends the charge and plays the no-damage sound.
    pub(in crate::game) fn strike_general_row(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
    ) {
        let ((amount, scale, _, _), admitted) =
            self.melee_damage_with_admission(lp, kind, false, Some(id));
        // Player.onAttack: the blow starts the attack strength again, hurt or not.
        lp.pl.attack_ticks = 0;
        if admitted {
            if scale > 0.9 && lp.common.pl.player.as_ref().is_some_and(|p| p.sprinting) {
                self.server_play_at_feet(lp, "minecraft:entity.player.attack.knockback");
            }
            self.sweep_decision(lp, scale, false, kind);
            use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
            let attacker = self.own_entity_id(lp);
            let source = sunrise_sim::health::HurtSource {
                damage_type: "minecraft:player_attack",
                causing: attacker,
                direct: attacker,
                position: None,
                direct_type: Some("minecraft:player"),
            };
            if !self.hurt_general_row_by(lp, id, amount, source, lp.common.pl.creative) {
                self.server_play_at_feet(lp, "minecraft:entity.player.attack.nodamage");
            }
        }
        self.post_piercing_attack(lp);
        self.swing_arm(lp);
    }
}

impl crate::game::ServerGame<'_> {
    /// `Player.attack` on a mob: the damage, knockback, sweep, particles and
    /// sounds.
    pub fn attack_mob(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        let attack = self.attack_of(lp, lp.common.pl.player.as_ref().map_or(0, |p| p.entity_id));
        let lv = &lp.common.lv;
        let Some((id, target_kind)) = lv
            .bodies
            .mobs
            .get(key)
            .zip(lv.store.base(key))
            .map(|(mob, base)| (base.id.get(), mob.kind.id.clone()))
        else {
            return;
        };
        let target_kind = format!("minecraft:{}", target_kind.trim_start_matches("minecraft:"));
        let ((amount, scale, crit, magic), admitted) =
            self.melee_damage_with_admission(lp, &target_kind, true, Some(id));
        // Player.onAttack: the hit starts the attack strength again, hurt or not.
        lp.pl.attack_ticks = 0;
        if !admitted {
            // Player.attack skips the hurt and its whole tail when the hit has neither
            // base nor enchantment damage (`baseDamage > 0.0F || magicBoost > 0.0F`):
            // no hurt, no `causeExtraKnockback`, no `setLastHurtMob`, no exhaustion.
            return;
        }
        let sweep = self.sweep_attack_position(lp, scale, crit, &target_kind);
        let knockback_attack =
            scale > 0.9 && lp.common.pl.player.as_ref().is_some_and(|p| p.sprinting);
        let player = lp.common.pl.player.as_ref();
        let from = player.map(|p| [p.position.x, p.position.y, p.position.z]);
        if knockback_attack && let Some(at) = from {
            self.server_play_sound("minecraft:entity.player.attack.knockback", at, 1.0, 1.0);
        }
        let Some(old_health) =
            sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                .map(|r| r.synced.health())
        else {
            return;
        };
        let source = match from {
            Some(f) => self.attack_source(lp, f),
            None => sunrise_sim::mobs::Damage::of(sunrise_sim::mobs::DamageKind::Generic),
        };
        let (landed, _) = self.hurt_by_player(lp, key, amount, source);
        if !live_mob(lp, key) {
            if landed {
                self.remember_player_target(lp, Some(id));
            }
            return;
        }
        if landed {
            let victim =
                sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                    .map(|r| self.mob_entity(lp, r.mob, r.base, r.synced));
            if let Some(victim) = victim {
                self.player_hit(
                    lp,
                    &victim,
                    sunrise_gameplay_common::game::creatures::damage_type(source.kind, true),
                    None,
                    amount,
                );
            }
        }
        let Some((alive, health)) =
            sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                .map(|r| (r.synced.alive(), r.synced.health()))
        else {
            return;
        };
        if let Some(p) = lp.common.pl.player.as_mut() {
            if p.attack_log.len() >= 64 {
                p.attack_log.remove(0);
            }
            p.attack_log.push(sunrise_sim::health::AttackRecord {
                game_time: p.health.game_time(),
                target: target_kind.clone(),
                id,
                killed: landed && !alive,
                amount,
                scale,
                crit,
                landed,
                dealt: old_health - health,
            });
        }
        if landed {
            let (knockback, _) = self.extra_knockback(lp, &target_kind, id, scale, None);
            if knockback > 0.0 {
                let (xd, zd) = self.extra_knockback_direction(lp);
                let aim = self.attacker_aim(lp, source.attacker);
                let plan = self.prepare_knockback_credit(lp, id as i32, None, &attack);
                let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                if let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) {
                    mob.attacker_aim = aim;
                }
                let lent = lend_mob_synced(&lp.common.lv.store, key);
                crate::game::server_side::entity_server::damage_level_of!(lp;
                    self,
                    &attack,
                    &mut credit,
                    None => level
                );
                if let Some(mut base) = lp.common.lv.store.base(key).copied()
                    && let Some(mut synced) = lent
                {
                    if let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) {
                        mob.knockback_full(
                            &mut base,
                            &mut synced,
                            level,
                            f64::from(knockback),
                            xd,
                            zd,
                            &source,
                            amount,
                            true,
                        );
                        mob.attacker_aim = None;
                    }
                    self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                }
                self.common
                    .stop_sprint_after_extra_knockback(&mut lp.common);
            }
            let lv = &lp.common.lv;
            let (Some(mob), Some(base), Some(health)) = (
                lv.bodies.mobs.get(key),
                lv.store.base(key),
                sunrise_sim::mobs::mob_synced_ref(&lv.store, key).map(|s| s.health()),
            ) else {
                return;
            };
            let actual = old_health - health; // Player.damageStatsAndHearts
            // Player.attack: crit emitter and damage indicator hearts.
            let at = base.position();
            let (feet, width, height) = ([at.x, at.y, at.z], mob.kind.width, mob.kind.height);
            self.award_custom_stat(
                lp,
                "damage_dealt",
                sunrise_core::jmath::round_f32(actual * 10.0),
            );
            if crit {
                self.critical_hit(
                    lp,
                    self.server.players.actor_conn(),
                    id as i32,
                    feet,
                    width,
                    height,
                    false,
                );
            }
            // Player.attackVisualEffects: magicCrit when the enchantments added damage.
            if magic {
                self.critical_hit(
                    lp,
                    self.server.players.actor_conn(),
                    id as i32,
                    feet,
                    width,
                    height,
                    true,
                );
            }
            if actual > 2.0 {
                // The players a server serves are sent them too.
                self.server_send_particles(
                    sunrise_sim::lan::server_effects::ServerQueuedParticle {
                        dimension: lp.common.lv.dim().id(),
                        particle: sunrise_sim::lan::server_effects::ServerParticle::simple(
                            sunrise_level::particle_options::ParticleType::DamageIndicator,
                        ),
                        at: [feet[0], feet[1] + height * 0.5, feet[2]],
                        spread: [0.1, 0.0, 0.1],
                        speed: [0.2; 3],
                        count: (actual * 0.5) as u32 as i32,
                        randomization: 0,
                        except: None,
                    },
                    lp,
                );
            }
            let sound = if crit {
                "minecraft:entity.player.attack.crit"
            } else if scale > 0.9 {
                "minecraft:entity.player.attack.strong"
            } else {
                "minecraft:entity.player.attack.weak"
            };
            // Player.playServerSideSound: at the player. A critical hit a mod
            // let sweep has both sounds (attackVisualEffects).
            if let Some(at) = sweep {
                let lv = &lp.common.lv;
                let Some(bounds) = lv
                    .bodies
                    .mobs
                    .get(key)
                    .zip(lv.store.base(key))
                    .map(|(mob, base)| mob.bounds(base))
                else {
                    return;
                };
                let target = (bounds, mace::Spared::Mob(id));
                self.sweep_attack(lp, at, from, Some(target), scale);
            }
            if (crit || sweep.is_none())
                && let Some(at) = from
            {
                self.server_play_sound(sound, at, 1.0, 1.0);
            }
            self.remember_player_target(lp, Some(id));
            // The hurt or death sound the mob raised (getHurtSound / getDeathSound,
            // its voice pitch from its own random). A sweep's own hurt/death
            // listeners may have changed the entity list.
            if !live_mob(lp, key) {
                return;
            }
            let queued = lp
                .common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .map(|mob| std::mem::take(&mut mob.outbox))
                .unwrap_or_default();
            let mut infested = Vec::new();
            for event in queued {
                match event {
                    sunrise_sim::mobs::MobEvent::Sound(s, at, volume, pitch) => {
                        self.server_play_sound(&format!("minecraft:{s}"), at, volume, pitch);
                    }
                    sunrise_sim::mobs::MobEvent::Infested { at, velocities } => {
                        infested.push((at, velocities))
                    }
                    other => {
                        // Left for the end of the tick.
                        if let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) {
                            mob.outbox.push(other);
                        }
                    }
                }
            }
            for (at, velocities) in infested {
                self.spawn_infested(lp, at, velocities);
            }
            if live_mob(lp, key) {
                self.weapon_hit(lp, key, source);
            }
            // Player.attack: causeFoodExhaustion(0.1F) only when the hit hurt
            // (inside `if (wasHurt)`), after damageStatsAndHearts.
            if let Some(p) = lp.common.pl.player.as_mut()
                && !lp.common.pl.creative
            {
                p.cause_food_exhaustion(0.1);
            }
        } else {
            if let Some(at) = from {
                self.server_play_sound("minecraft:entity.player.attack.nodamage", at, 1.0, 1.0);
            }
        }
    }
    /// `Player.attack`'s damage against `target_kind` (with the attack
    /// strength and whether it is a critical hit): the weapon and effects
    /// scaled by the attack strength, a mace's smash, the critical hit, then
    /// enchantments.
    pub(in crate::game::server_side) fn melee_damage(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target_kind: &str,
        living: bool,
        victim: Option<u32>,
    ) -> (f32, f32, bool, bool) {
        self.melee_damage_with_admission(lp, target_kind, living, victim)
            .0
    }
    /// Player.attack admits its hurt/tail before the item's damage bonus. Keep
    /// that predicate with the one damage evaluation, including its RNG draws.
    pub(in crate::game::server_side) fn melee_damage_with_admission(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target_kind: &str,
        living: bool,
        victim: Option<u32>,
    ) -> ((f32, f32, bool, bool), bool) {
        let hand_damage = self.attack_damage(lp);
        // Riptide's spin replaces the attack damage attribute.
        let spin = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or(0.0, |p| p.auto_spin_attack_dmg);
        let damage = if spin > 0.0 { spin } else { hand_damage };
        let scale = self.attack_strength_scale(lp);
        // getEnchantedDamage(target, damage, source) - damage, taken before the
        // attack strength scales the base damage.
        let enchant_bonus = self.enchanted_damage(lp, target_kind, damage, victim) - damage;
        let mut amount = damage * (0.2 + scale * scale * 0.8);
        // Player.attack decides the critical hit only for a hit with base or
        // enchantment damage: checked before the mace's smash bonus is added.
        let damaging = amount > 0.0 || enchant_bonus * scale > 0.0;
        // Item.getAttackDamageBonus (a mace's smash), before the critical hit.
        amount += self.smash_damage_bonus(lp, target_kind, victim);
        let riding = self.server_acting_vehicle_id(lp).is_some();
        let vanilla_crit = living && self.common.critical_attack(&lp.common, scale, riding);
        let mut crit = vanilla_crit;
        let mut multiplier = if vanilla_crit { 1.5 } else { 1.0 };
        if living && damaging {
            sunrise_gameplay_common::game::native_hooks::base::GameHooks::native_critical_hit(
                self,
                lp,
                target_kind,
                vanilla_crit,
                &mut crit,
                &mut multiplier,
            );
        }
        if crit {
            amount *= multiplier;
        }
        // Enchantment damage (sharpness, smite, bane) scaled by the attack strength.
        amount += enchant_bonus * scale;
        ((amount, scale, crit, enchant_bonus * scale > 0.0), damaging)
    }
}

impl crate::game::ServerGame<'_> {
    /// `Player.attack` after a target that is not a mob took the hit:
    /// the sprint knockback sound, a living target's critical hit (`living`:
    /// its entity id; `crit`: whether `melee_damage` decided the hit critical,
    /// mods' `critical_hit` included), the `sweep` decided before the hit
    /// (`sweep_before_hit`) around the target's box `area` and the strong or weak sound.
    pub(in crate::game) fn attack_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        area: Aabb,
        sweep: Option<[f64; 3]>,
        living: Option<i32>,
        crit: bool,
        spared: mace::Spared,
        magic: Option<i32>,
    ) {
        let scale = self.attack_strength_scale(lp);
        let full = scale > 0.9;
        let player = lp.common.pl.player.as_ref();
        let from = player.map(|p| [p.position.x, p.position.y, p.position.z]);
        if full
            && player.is_some_and(|p| p.sprinting)
            && let Some(at) = from
        {
            self.server_play_sound("minecraft:entity.player.attack.knockback", at, 1.0, 1.0);
        }
        let crit = living.is_some() && crit;
        if let Some(at) = sweep {
            self.sweep_attack(lp, at, from, Some((area, spared)), scale);
        }
        if crit {
            if let Some(at) = from {
                self.server_play_sound("minecraft:entity.player.attack.crit", at, 1.0, 1.0);
            }
            if let Some(id) = living {
                self.area_critical_hit(lp, id, area, false);
            }
        } else if sweep.is_none() {
            let sound = if full {
                "minecraft:entity.player.attack.strong"
            } else {
                "minecraft:entity.player.attack.weak"
            };
            if let Some(at) = from {
                self.server_play_sound(sound, at, 1.0, 1.0);
            }
        }
        // Player.magicCrit: the enchantments added damage.
        if let Some(id) = magic {
            self.area_critical_hit(lp, id, area, true);
        }
    }
    /// `Player.doSweepAttack` after a successful hit, in vanilla's order: the
    /// sweep sound, the victims around `target` (its box, and the mob that
    /// was hit, when there is one) and then the arc.
    pub(in crate::game) fn sweep_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        from: Option<[f64; 3]>,
        target: Option<(Aabb, mace::Spared)>,
        scale: f32,
    ) {
        if let Some(at) = from {
            self.server_play_sound("minecraft:entity.player.attack.sweep", at, 1.0, 1.0);
        }
        if let Some((area, mob)) = target {
            self.sweep_damage(lp, area, mob, scale);
        }
        // Player.sweepAttack's `sendParticles(SWEEP_ATTACK, ..., 0, dx, 0, dz, 0)`:
        // the offset is the one from the player to the particle.
        let origin = from.unwrap_or(at);
        let spread = [at[0] - origin[0], 0.0, at[2] - origin[2]];
        self.server_send_particles(
            sunrise_sim::lan::server_effects::ServerQueuedParticle {
                dimension: lp.common.lv.dim().id(),
                particle: sunrise_sim::lan::server_effects::ServerParticle::simple(
                    sunrise_level::particle_options::ParticleType::SweepAttack,
                ),
                at,
                spread,
                speed: [0.0; 3],
                count: 0,
                randomization: 0,
                except: None,
            },
            lp,
        );
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
