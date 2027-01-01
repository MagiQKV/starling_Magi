use crate::game::ClientGame;
use sunrise_sim::mobs::zombie_villager;

impl ClientGame<'_> {
    /// `ZombieVillager.handleEntityEvent(16)`: only the client plays the cure sound.
    pub(in crate::game::client_side) fn zombie_villager_cure_sound(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        if let Some(key) = self.client.replicas.key_by_wire_i32(id as i32)
            && let Some(base) = self.client.replica_store.base(key)
            && let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
            && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
            && let Some(sunrise_sim::mobs::MobEvent::Sound(name, at, volume, pitch)) =
                zombie_villager::cure_sound(m, base, synced)
        {
            self.play_audio_unshared(lp, &format!("minecraft:{name}"), Some(at), volume, pitch);
        }
    }
}
