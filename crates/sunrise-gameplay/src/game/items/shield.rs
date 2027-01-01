//! Shields and other `blocks_attacks` items: raising them (`ShieldItem.use`,
//! from either hand), `LivingEntity.getItemBlockingWith` and
//! `applyItemBlocking` inputs, and what follows a block: item damage,
//! the block sound, attacker knockback (`blockedByItem`) and axes disabling
//! the shield (`Player.blockUsingItem`, `BlocksAttacks.disable`).
use crate::game::ServerGame;
use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::held_items::block_delay_passed;
#[allow(unused_imports)]
use sunrise_items::items::ItemStack;
use sunrise_sim::health::Attack;
#[allow(unused_imports)]
use sunrise_sim::health::{BlockOutcome, Blocking, HurtSource};
use sunrise_world::blocking_rules::{BlockingRules, DamageReduction, ItemDamageFunction};

/// `Inventory.SLOT_OFFHAND`: the `using` slot of an off-hand item.
pub use super::held_items::OFFHAND_SLOT;

impl ServerGame<'_> {
    /// `AbstractArrow.onHitEntity` on the player: a piercing arrow passes item blocking, whoever
    /// shot it, because `applyItemBlocking` reads the direct entity's pierce level.
    pub(in crate::game::server_side) fn arrow_hits_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        amount: f32,
        p: &sunrise_sim::projectiles::Projectile,
    ) -> bool {
        lp.pl.combat.0.piercing_hit = p.arrow.as_ref().is_some_and(|a| a.pierce > 0);
        self.mob_hits_player(
            lp,
            amount,
            [p.previous.x, p.previous.y, p.previous.z],
            "minecraft:arrow",
        )
    }
    /// `ShieldItem.use` (ItemUtils.startUsingInstantly) for the hand at `slot`;
    /// false when that hand holds no blocking item or it is on cooldown.
    pub fn raise_shield(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: usize,
    ) -> bool {
        let Some(stack) = self.common.stack_in(&lp.common, slot) else {
            return false;
        };
        if self.blocks_attacks(lp, stack).is_none() {
            return false;
        }
        if lp.pl.shield_cooldown == 0 {
            self.start_using_item(lp);
        }
        true
    }

    /// `LivingEntity.getItemBlockingWith`: the blocking component of the active
    /// item after its use delay, shared by damage and the player's body turn.
    pub(in crate::game) fn player_blocking_component(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<std::borrow::Cow<'_, sunrise_items::items::BlocksAttacks>> {
        let (slot, ticks) = lp.common.pl.using?;
        let component = self.blocks_attacks(lp, self.common.stack_in(&lp.common, slot)?)?;
        block_delay_passed(&component, ticks).then_some(component)
    }
    /// `LivingEntity.getItemBlockingWith` and the inputs of `applyItemBlocking`
    /// for an attack from `from` (`DamageSource.getSourcePosition`).
    pub fn player_blocking(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        from: Option<[f64; 3]>,
        damage_type: &str,
        pierce: bool,
    ) -> Option<Blocking> {
        let component = self.player_blocking_component(lp)?;
        let tags = &self.stations().enchantments.damage_tags;
        let matches = |spec: &str| match spec.strip_prefix('#') {
            Some(tag) => tags.get(tag).is_some_and(|t| t.contains(damage_type)),
            None => spec == damage_type,
        };
        let p = lp.common.pl.player.as_ref()?;
        // LivingEntity.applyItemBlocking: Math.acos of the flattened direction against
        // calculateViewVector(0, yHeadRot), or (float)Math.PI with no source position.
        let angle = match from {
            Some(src) => sunrise_world::view_direction::blocking_angle(
                sunrise_core::geometry::Vec3::new(src[0], src[1], src[2]),
                p.position,
                lp.common.pl.yaw,
            ),
            None => sunrise_world::view_direction::BLOCKING_FALLBACK_ANGLE,
        };
        let (threshold, base, factor) = component.item_damage;
        Some(Blocking {
            rules: BlockingRules {
                delay_seconds: component.delay_seconds,
                disable_scale: component.disable_scale,
                reductions: component
                    .reductions
                    .iter()
                    .map(|r| DamageReduction {
                        horizontal_angle: r.horizontal_angle,
                        types: r.types.as_ref().map(|t| t.iter().any(|s| matches(s))),
                        base: r.base,
                        factor: r.factor,
                    })
                    .collect(),
                item_damage: ItemDamageFunction {
                    threshold,
                    base,
                    factor,
                },
            },
            bypassed: component.bypassed_by.as_deref().is_some_and(matches),
            pierce,
            angle,
        })
    }
    /// After a hurt with the shield raised: `hurtBlockingItem`, `onBlocked`
    /// and, for melee from a mob, `blockUsingItem`. `source` is the hit's.
    pub fn after_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        outcome: BlockOutcome,
        (attacker, projectile): (Option<u32>, bool),
        source: HurtSource<'_>,
        attack: &Attack,
    ) {
        let Some((slot, _)) = lp.common.pl.using else {
            return;
        };
        let Some(stack) = self.common.stack_in(&lp.common, slot).cloned() else {
            return;
        };
        let Some(component) = self
            .blocks_attacks(lp, &stack)
            .map(std::borrow::Cow::into_owned)
        else {
            return;
        };
        let at = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        if outcome.sound
            && let Some(sound) = &component.block_sound
        {
            let pitch = 0.8 + lp.common.lv.world.random.get_mut().next_float() * 0.4;
            if let Some(at) = at {
                self.server_play_sound(sound, at, 1.0, pitch);
            }
        }
        // BlocksAttacks.hurtBlockingItem counts use even when nothing is blocked.
        if !outcome.blocking_item_used {
            return;
        }
        // `ItemStack.hurtAndBreak` does nothing for `hasInfiniteMaterials`, its
        // `ITEM_USED` award included: a creative player's shield counts no use.
        if self.common.is_logical_server() && !lp.common.pl.creative {
            self.award_stat(lp, "used", &stack.item, 1);
        }
        // Component wear can apply even when no damage was blocked. A mod's wear
        // override applies only when the hook leaves the hit blocked.
        let item_damage = outcome.shield_damage;
        if item_damage > 0 && !lp.common.pl.creative {
            let (updated, broken) = self.damage_stack(lp, &stack, item_damage, true);
            if self.common.stack_in(&lp.common, slot) == Some(&stack) {
                *self.common.stack_in_mut(&mut lp.common, slot) = updated;
                if let Some(broken) = broken {
                    lp.common.pl.using = None;
                    // ItemStack.hurtAndBreak: onEquippedItemBroken for the hand it was used from.
                    let hand = if slot == OFFHAND_SLOT {
                        sunrise_core::equipment_slot::EquipmentSlot::OffHand
                    } else {
                        sunrise_core::equipment_slot::EquipmentSlot::MainHand
                    };
                    self.player_equipment_broke(lp, hand, &broken);
                    self.player_item_destroyed(
                        lp,
                        &stack,
                        self.common.item_slot_hand(&lp.common, slot),
                    );
                    self.award_stat(lp, "broken", &broken.item, 1);
                    return;
                }
            }
        }
        // LivingEntity.blockUsingItem: only once something was stopped.
        if outcome.blocked <= 0.0 || projectile {
            return;
        }
        let Some(id) = attacker else {
            // Another player's melee hit has no mob behind it.
            if let Some((from, disable)) = lp.pl.combat.0.player_attacker {
                let fully = outcome.fully_blocked;
                let attacker = ([from[0], from[2]], disable);
                self.blocked_by_attacker(
                    lp,
                    &component,
                    attacker,
                    fully,
                    at,
                    source,
                    attack,
                    outcome.blocked,
                );
            }
            return;
        };
        let fully = outcome.fully_blocked;
        let lv = &lp.common.lv;
        let Some((key, m, base)) = mod_api::EntityId::new(id)
            .and_then(|e| lv.store.by_id(e)?.entity_key())
            .and_then(|key| Some((key, lv.bodies.mobs.get(key)?, lv.store.base(key)?)))
        else {
            return;
        };
        let feet = base.position();
        let (mx, mz) = (feet.x, feet.z);
        // LivingEntity.getSecondsToDisableBlocking: the held weapon's value;
        // Warden overrides it with a flat 5 seconds.
        let disable = if m.species() == sunrise_sim::mobs::Species::Warden {
            5.0
        } else {
            m.extra
                .main_hand_id()
                .and_then(|item| self.items().get(item))
                .map_or(0.0, |i| i.disable_blocking_seconds)
        };
        // Ravager.blockedByItem: stunned half the time (the defender pushed
        // apart), else the defender flung away; no roar in progress.
        if m.species() == sunrise_sim::mobs::Species::Ravager {
            let mut events = Vec::new();
            let roaring = m.extra.anim_ticks != 0;
            let stunned = match (
                lp.common.lv.bodies.mobs.get_mut(key),
                lp.common.lv.store.base(key),
            ) {
                (Some(m), Some(base)) => sunrise_sim::mobs::ravager::blocked(m, base, &mut events),
                _ => false,
            };
            if !roaring && let Some(p) = lp.common.pl.player.as_mut() {
                let (xd, zd) = (p.position.x - mx, p.position.z - mz);
                let push = if stunned {
                    // Entity.push(entity): apart by 0.05 per block of overlap.
                    let d = (xd * xd + zd * zd).sqrt().max(0.01);
                    let k = (1.0 / d).min(1.0) * 0.05;
                    sunrise_core::geometry::Vec3::new(xd / d * k, 0.0, zd / d * k)
                } else {
                    let dd = (xd * xd + zd * zd).max(0.001);
                    sunrise_core::geometry::Vec3::new(xd / dd * 4.0, 0.2, zd / dd * 4.0)
                };
                p.velocity = p.velocity.add_vector(push);
            }
            let _ = self.handle_mob_events(lp, events);
            return;
        }
        self.blocked_by_attacker(
            lp,
            &component,
            ([mx, mz], disable),
            fully,
            at,
            source,
            attack,
            outcome.blocked,
        );
    }

    /// What a blocked melee hit does to the defender once the shield took
    /// it: `LivingEntity.blockedByItem` knocks them back unless fully
    /// blocked, then `Player.blockUsingItem` disables the shield. `attacker`
    /// is where the attacker stands (x, z) and its seconds of disabling.
    fn blocked_by_attacker(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        component: &sunrise_items::items::BlocksAttacks,
        ([mx, mz], disable): ([f64; 2], f32),
        fully: bool,
        at: Option<[f64; 3]>,
        source: HurtSource<'_>,
        attack: &Attack,
        damage: f32,
    ) {
        // LivingEntity.blockedByItem: defender.knockback(0.5, defender - attacker,
        // source), which moves the defender along -(xd, zd).
        if !fully && let Some(p) = lp.common.pl.player.as_ref() {
            let (xd, zd) = (p.position.x - mx, p.position.z - mz);
            self.knock_back_player(lp, 0.5, xd, zd, source, attack, damage);
        }
        // BlocksAttacks.disable: item cooldown and stopUsingItem.
        let ticks = disable * component.disable_scale;
        let ticks = if ticks > 0.0 {
            (ticks * 20.0).round() as u32
        } else {
            0
        };
        if ticks > 0 {
            if let (Some(player), Some(name)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
            ) {
                self.native_player_shield_disable(lp, player, &name, ticks);
            }
            let used = lp
                .common
                .pl
                .using
                .and_then(|(slot, _)| self.common.stack_in(&lp.common, slot))
                .cloned();
            let item = used.as_ref().map(|stack| stack.item.clone());
            let mut cancel = false;
            if let (Some(player), Some(name), Some(item)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
                item,
            ) {
                self.native_player_item_cooldown(
                    lp,
                    player,
                    &name,
                    &item,
                    ticks as i32,
                    &mut cancel,
                );
            }
            if !cancel {
                lp.pl.shield_cooldown = ticks;
                // ItemCooldowns.addCooldown(stack, ticks) on the shield's group: a guest is
                // sent it (ServerItemCooldowns), which keeps the shield down on their screen,
                // and the 0 that ends it.
                if let Some(stack) = &used {
                    let default = self
                        .items()
                        .get(&stack.item)
                        .and_then(|i| i.use_cooldown.clone());
                    let group = sunrise_items::cooldowns::group(stack, default.as_ref());
                    self.add_cooldown(lp, group, ticks as i32);
                }
            }
            self.stop_active_item_use(lp);
            if let Some(sound) = &component.disabled_sound {
                let pitch = 0.8 + lp.common.lv.world.random.get_mut().next_float() * 0.4;
                if let Some(at) = at {
                    self.server_play_sound(sound, at, 0.8, pitch);
                }
            }
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
