use super::*;
use sunrise_gameplay_common::game::creatures::knockback::apply_player_knockback;

impl crate::game::ServerGame<'_> {
    /// `LivingEntity.knockback` on the player: pushed `power` away from the
    /// direction (`xd`, `zd`), less its knockback resistance, and up only from
    /// the ground.
    pub fn knock_back_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        power: f64,
        xd: f64,
        zd: f64,
        source: HurtSource<'_>,
        attack: &Attack,
        damage: f32,
    ) {
        self.knock_back_player_full(lp, power, xd, zd, source, attack, damage, false);
    }

    /// Full living knockback entry. Effect pushes enter here directly.
    pub fn knock_back_player_full(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        power: f64,
        xd: f64,
        zd: f64,
        source: HurtSource<'_>,
        attack: &Attack,
        _damage: f32,
        _comes_from_effect: bool,
    ) {
        // No attacker named: the mob the player was last hurt by.
        let credited;
        let attack = if attack.attacker == 0
            && let Some((Who::Mob(id), _)) = self.player_hurt_by(lp)
        {
            credited = self.attack_of(lp, id as i32);
            &credited
        } else {
            attack
        };
        let plan = self.prepare_knockback_credit(
            lp,
            lp.common.pl.player.as_ref().map_or(0, |p| p.entity_id),
            None,
            attack,
        );
        let mut credit = plan.lend(
            sunrise_sim::store::key::EntityKey::from_parts(0, 0),
            &mut lp.common.lv.bodies.living,
        );
        if let Some(p) = lp.common.pl.player.as_mut() {
            crate::game::entity_server::damage_level_of!(
                lp; self, attack, &mut credit, None => level
            );
            apply_player_knockback(p, level, power, (xd, zd), source);
        }
    }
}
