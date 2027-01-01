//! The light a mob is drawn with.
use crate::game::ClientGame;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::key::EntityKey;

impl ClientGame<'_> {
    /// `EntityRenderer.getPackedLightCoords`: the light `mob` is drawn with at `alpha`; None without a replica.
    pub(in crate::game::client_side) fn mob_packed_light(
        &self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
        mob: &Mob,
        alpha: f64,
    ) -> Option<u32> {
        let id = self.client.replicas.wire_of_key(key)?;
        let base = self.client.replica_store.base(key)?;
        let old = self.client.replicas.old_living(key)?;
        Some(sunrise_client_gameplay::mob_light::packed_light(
            &lp.common.lv.world,
            mob,
            base,
            old,
            alpha,
            self.tracked_entity_on_fire(id.get()),
        ))
    }
}
