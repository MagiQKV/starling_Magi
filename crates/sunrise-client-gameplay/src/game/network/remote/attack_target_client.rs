use super::*;

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `Player.attack`'s damage and `getAttackStrengthScale(0.5)` on this
    /// client.
    pub(in crate::game) fn remote_attack_damage(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> (f32, f32) {
        // `getAttackStrengthScale(0.5)`: here the ticker is `hand_strength`'s
        // (`attack_ticks` only counts in the local world), and the attack
        // speed is the player's synced attribute, which a server may change.
        let speed = self
            .own_attribute(lp, "minecraft:attack_speed")
            .unwrap_or_else(|| self.main_hand_attack_speed(lp));
        let strength = self.client.hand_strength.scale(0.5, speed);
        // Player.attack's damage: a riptide spin's, or this client's own
        // ATTACK_DAMAGE, which the held item and effects don't change here.
        let spin = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or(0.0, |p| p.auto_spin_attack_dmg);
        let damage = if spin > 0.0 {
            spin
        } else {
            self.own_attribute(lp, "minecraft:attack_damage")
                .map_or(1.0, |v| v as f32)
        };
        (damage, strength)
    }

    /// `Minecraft.startAttack`'s range check and `MultiPlayerGameMode.attack`'s send and prediction.
    pub fn remote_attack_entity(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        distance: f64,
    ) -> bool {
        if !self.held_range_allows(lp, distance) {
            return false;
        }
        self.send(lp, S::Attack(play::Attack { id }));
        let key = self.client.replicas.key_by_wire_i32(id);
        if let Some((key, mob)) =
            key.and_then(|key| Some((key, lp.common.lv.bodies.mobs.get(key)?)))
        {
            let kind = format!("minecraft:{}", mob.kind.id.trim_start_matches("minecraft:"));
            self.remote_sweep_event(lp, &kind, true);
            self.remote_player_attack(lp, key);
        } else if let Some(projectile) =
            key.and_then(|key| lp.common.lv.bodies.projectiles.get(key))
        {
            if !self.projectile_redirectable(projectile) {
                let bullet = matches!(
                    projectile.kind,
                    sunrise_sim::projectiles::ProjectileKind::ShulkerBullet { .. }
                );
                self.remote_sweep_event(lp, "minecraft:shulker_bullet", false);
                if bullet {
                    self.remote_object_attack(lp);
                }
            }
        } else if let Some((kind, living)) = self.remote_attacked_object(lp, id) {
            self.remote_sweep_event(lp, &kind, living);
            // A boat, a minecart or an End crystal; an armor stand is
            // living, and its hurtClient is false.
            if !living {
                self.remote_object_attack(lp);
            }
        } else if let Some(kind) = self
            .client
            .remote
            .as_ref()
            .and_then(|r| r.general.rows.get(&id))
            .map(|row| row.kind())
        {
            // A row reaches Player.attack but hurtClient is false.
            self.remote_sweep_event(lp, kind, false);
        }
        self.reset_attack_strength(lp);
        if let Some(remote) = self.client.remote.as_mut()
            && lp.common.pl.abilities.instabuild
        {
            remote.destroy_delay = 5;
        }
        true
    }
    /// The attacker's side of `causeExtraKnockback` after a hit whose
    /// `hurtClient` is true on this client (another player, a boat, a
    /// minecart, an End crystal, a shulker bullet): with any knockback, the
    /// 0.6 horizontal speed cut and the sprint stop, which that tick's
    /// `sendChanges` sends. Without it the next move outruns the server's
    /// player.
    pub(in crate::game) fn remote_attacker_knockback(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        damage: f32,
        strength: f32,
    ) {
        let knockback = self
            .own_attribute(lp, "minecraft:attack_knockback")
            .map_or(0.0, |v| v as f32);
        let sprinting = lp.common.pl.player.as_ref().is_some_and(|p| p.sprinting);
        if sunrise_sim::attack_strength::attacker_slows_after_hit(
            damage, knockback, strength, sprinting,
        ) {
            self.common.attacker_slowdown(&mut lp.common);
        }
    }
    /// A hit on a boat, minecart, End crystal or shulker bullet: their
    /// `hurtClient` is true (`VehicleEntity`, `EndCrystal` for any source but
    /// the dragon, `ShulkerBullet`), so `Player.attack` reaches
    /// `causeExtraKnockback` here as for a player.
    pub(in crate::game) fn remote_object_attack(&mut self, lp: &mut crate::game::ClientTurn) {
        let (damage, strength) = self.remote_attack_damage(lp);
        self.remote_attacker_knockback(lp, damage, strength);
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
