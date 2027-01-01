//! Breeding completion: credit, partner cooldown and heart delivery.
use super::*;

impl crate::game::CommonGame<'_> {
    /// `Rabbit.getBreedOffspring`: a fresh biome variant
    /// (`Rabbit.getRandomRabbitVariant`, from the level's random) one time in
    /// twenty, else a parent's colour by the breeding parent's own coin toss.
    /// Called before the child exists, where vanilla draws it; None for any
    /// other species.
    pub fn bred_rabbit_variant(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        biome_zoom: sunrise_core::biome::BiomeZoom,
        parent: sunrise_sim::store::key::EntityKey,
        p: &Mob,
        p_base: &sunrise_sim::store::base::EntityBase,
        q: Option<&Mob>,
    ) -> Option<u8> {
        if p.species() != Species::Rabbit {
            return None;
        }
        let own = p.extra.variant;
        // `partner instanceof Rabbit`: a partner of another species draws no coin.
        let mate = q
            .filter(|q| q.species() == Species::Rabbit)
            .map(|q| q.extra.variant);
        let at = p_base.position().components().map(|c| c.floor() as i32);
        let facts = self.biome_facts(lp, biome_zoom, at[0], at[1], at[2]);
        let fresh = sunrise_sim::mobs::rabbit::random_variant(
            facts.white_rabbit,
            facts.gold_rabbit,
            lp.lv.world.random.get_mut(),
        );
        let Some(m) = lp.lv.bodies.mobs.get_mut(parent) else {
            return Some(own);
        };
        let chosen = if m.random.next_int_bound(20).unwrap_or(1) == 0 {
            fresh
        } else {
            // The coin is drawn only for a rabbit partner.
            match mate {
                Some(mate) if m.random.next_boolean() => mate,
                _ => own,
            }
        };
        Some(chosen)
    }
}
