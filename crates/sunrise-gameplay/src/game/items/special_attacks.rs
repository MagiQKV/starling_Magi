//! Accepted melee hits on special targets and their shared attacker tail.
use super::{dragon::Hurt, *};
use crate::game::server_side::minecarts_server::CartHit;
use sunrise_sim::mobs::DamageKind;

impl crate::game::ServerGame<'_> {
    /// Player.attack's cost after an accepted special-entity hurt. Hanging
    /// decorations consume their hit in skipAttackInteraction, before this tail.
    pub(in crate::game::server_side) fn special_attack_exhaustion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if let Some(player) = lp.common.pl.player.as_mut() {
            player.cause_food_exhaustion(0.1);
        }
    }
    /// The attacker's side of Player.causeExtraKnockback, including when the
    /// accepted target was removed by its hurt implementation.
    pub(in crate::game::server_side) fn special_attack_slowdown(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        knockback: f32,
    ) {
        if knockback > 0.0 {
            self.common.attacker_slowdown(&mut lp.common);
        }
    }

    pub(in crate::game::server_side) fn attack_dragon(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let Some((id, d)) = self.dragon_hit(lp) else {
            return false;
        };
        if !self.before_block(lp, d) || self.mob_hit(lp).is_some_and(|m| m.1 < d) {
            return false;
        }
        let dragon = dragon_entity_id(lp);
        // A dragon part is no LivingEntity: `canCriticalAttack` is false.
        let (amount, scale, _, _) = self.melee_damage(lp, "minecraft:ender_dragon", false, dragon);
        self.swing_arm(lp);
        // The part's box.
        let area = self
            .common
            .special_targets(&lp.common)
            .into_iter()
            .find(|(part, _)| *part == id)
            .map(|(_, b)| b);
        // The sweep and the sounds read the charge, which the hit then spends.
        let sweep = self.sweep_before_hit(lp, "minecraft:ender_dragon", false);
        let hurt = self.hit_special(lp, id, amount, true, DamageKind::PlayerAttack, None);
        if let (Some(area), Hurt::Landed { .. }) = (area, hurt) {
            let (knockback, _) = self.extra_knockback(
                lp,
                "minecraft:ender_dragon",
                dragon.unwrap_or(0),
                scale,
                None,
            );
            self.attack_effects(
                lp,
                area,
                sweep,
                None,
                false,
                super::mace::Spared::Nothing,
                None,
            );
            self.remember_player_target(lp, None);
            // Player.itemAttackInteraction hands hurtEnemy the part's parentMob before post-attack enchantments.
            let dragon_hit = if id >= sunrise_gameplay_common::game::dragon_common::SPECIAL
                && let Some(stack) = self.common.held(&lp.common)
                && mod_api::__private::item_listens(mod_api::HookId::HurtEnemy, &stack.item)
                && let Some((key, _)) = lp.common.lv.bodies.dragons.iter().next()
            {
                Some((stack.clone(), key))
            } else {
                None
            };
            if let Some((stack, key)) = dragon_hit {
                self.native_hurt_enemy_event(lp, &stack, key);
            }
            self.post_attack_dragon_burst(lp);
            self.special_attack_slowdown(lp, knockback);
            self.special_attack_exhaustion(lp);
        }
        lp.pl.attack_ticks = 0;
        true
    }
    /// `VehicleEntity.hurtServer` from the player's attack.
    pub(in crate::game::server_side) fn attack_cart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let Some((key, d)) = self.cart_hit(lp) else {
            return false;
        };
        if !self.before_block(lp, d) || self.mob_hit(lp).is_some_and(|m| m.1 < d) {
            return false;
        }
        let burning = self
            .common
            .held(&lp.common)
            .is_some_and(|s| s.enchantment_level("minecraft:fire_aspect") > 0);
        let lv = &lp.common.lv;
        let (Some(area), Some(base), Some(cart)) = (
            lv.store.bounds(key),
            lv.store.base(key),
            lv.bodies.carts.get(key),
        ) else {
            return false;
        };
        // Player.attack's full damage against the cart's entity type.
        let id = base.id.get() as i32;
        let kind = cart.kind.id();
        let (damage, scale, _, magic) = self.melee_damage(lp, kind, false, Some(id as u32));
        let sweep = self.sweep_before_hit(lp, kind, false);
        let attacker = self.own_entity_id(lp);
        let source = sunrise_sim::health::HurtSource {
            damage_type: "minecraft:player_attack",
            causing: attacker,
            direct: attacker,
            position: None,
            direct_type: None,
        };
        let vanilla = self.saved_refuses_damage(
            lp,
            id as u32,
            "minecraft:player_attack",
            lp.common.pl.creative,
        );
        if !crate::game::entity_server::damage_level_of!(lp;
            self,
            lp.pl.combat.0.attack(),
            no_push,
            None
        )
        .invulnerability_check(
            sunrise_sim::health::Hurting::Entity(id, kind, source),
            vanilla,
        ) && self.hurt_cart_result(
            lp,
            key,
            damage,
            lp.common.pl.creative,
            burning,
            CartHit::player(),
        ) && damage > 0.0
        {
            let (knockback, _) =
                self.extra_knockback(lp, kind, id as u32, scale, Some("minecraft:player_attack"));
            self.special_attack_slowdown(lp, knockback);
            self.remember_player_target(lp, None);
            self.special_attack_exhaustion(lp);
        }
        self.vehicle_attack_sounds(lp, area, sweep, magic.then_some(id));
        // Player.onAttack: the hit starts the attack strength again.
        lp.pl.attack_ticks = 0;
        self.swing_arm(lp);
        true
    }
}

/// The first dragon's entity id, the one a player's attack and its damage log name.
fn dragon_entity_id(lp: &crate::game::server_side::ServerTurn) -> Option<u32> {
    let lv = &lp.common.lv;
    let (key, _) = lv.bodies.dragons.iter().next()?;
    Some(lv.store.base(key)?.id.get())
}

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
