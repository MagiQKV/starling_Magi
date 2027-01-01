use super::*;
use sunrise_gameplay_common::game::resident_memory::is_destroying_vehicle;

impl crate::game::ServerGame<'_> {
    /// `MinecartTNT.explode`: with explosions off, only a primed cart is discarded.
    pub fn explode_cart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
        c: &mut Minecart,
        speed_sqr: f64,
    ) -> bool {
        let explodes = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES);
        if !explodes && c.fuse < 0 {
            return false;
        }
        let Some((id, position)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.id.get(), base.position()))
        else {
            return true;
        };
        let target = super::super::commands::Target::Cart(id);
        if is_destroying_vehicle(&lp.common.lv.store, &lp.common.lv.persist, &target) {
            return true;
        }
        let power = if explodes {
            let speed = speed_sqr.sqrt().min(5.0);
            let draw = lp
                .common
                .lv
                .store
                .random_mut(key)
                .expect("a minecart carries its own random")
                .next_double();
            (f64::from(c.explosion_power)
                + f64::from(c.explosion_speed_factor) * draw * 1.5 * speed) as f32
        } else {
            0.0
        };
        let at = [position.x, position.y, position.z];
        // Publish the tick state and random draw before dismount hooks; a hurt-broken cart (`MinecartTNT.tick` still explodes it) keeps its removed row, which takes them too, and the attachment lifetime moves to the replacement.
        if !self.hurt_broke(id) && lp.common.lv.persist.contains_removal(&target) {
            return true;
        }
        if let Some(resident) = lp.common.lv.bodies.carts.get_mut(key) {
            let mut published = c.clone();
            published.attachment_lifetime = std::mem::take(&mut resident.attachment_lifetime);
            *resident = published;
        }
        // The cart is gone before the blast looks for entities, so it can't hit itself.
        let silent = explodes && self.entity_silent(lp, id);
        if self
            .with_destroying_vehicle(lp, target, |game, lp| {
                if lp.common.lv.bodies.carts.contains(key) {
                    game.score_destroyed_vehicle_once(lp, id);
                    game.release_vehicle_container(&mut lp.common, id);
                    game.edit_server(lp)
                        .remove(key, sunrise_sim::store::base::RemovalReason::Killed);
                    lp.common
                        .lv
                        .bodies
                        .remove(sunrise_sim::store::family::Family::Cart, key);
                    crate::game::record_departure!(
                        lp.common.lv.dim(),
                        id,
                        c.kind.id(),
                        Some("killed")
                    );
                }
            })
            .is_none()
        {
            return true;
        }
        if !explodes {
            return true;
        }
        // ExplosionInteraction.TNT: the tnt_explosion_drop_decay rule.
        let interaction =
            self.destroy_type(sunrise_game_data::gamerules::vanilla::TNT_EXPLOSION_DROP_DECAY);
        // MinecartTNT.isPrimed (fuse > -1): an unprimed cart blows rails up like any blast.
        lp.pl.combat.0.rail_proof_blast = c.fuse >= 0;
        lp.pl.combat.0.explosion_in_water = self.bounds_in_water(lp, c.bounds_at(position));
        lp.pl.combat.0.explosion_direct = Some((id, "minecraft:tnt_minecart"));
        let _ = self.with_hive_emptying_blast(lp, |g, lp| {
            g.server_explode_from(
                lp,
                at,
                power,
                interaction,
                false,
                super::super::explosion::ExplosionSource::default()
                    .with_silence(silent)
                    .with_entity(
                        id,
                        "minecraft:tnt_minecart",
                        sunrise_sim::health::DirectEntity::Other,
                    ),
            )
        });
        lp.pl.combat.0.explosion_direct = None;
        lp.pl.combat.0.explosion_in_water = false;
        lp.pl.combat.0.rail_proof_blast = false;
        true
    }
}
