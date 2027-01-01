use super::level_sounds_common::LevelSound;
use crate::game::ClientGame;
use mod_api::SoundSource;
use sunrise_sim::first_person_sim::Hand;
use sunrise_sim::mobs::sheep_dye;
use sunrise_sim::store::key::EntityKey;

impl ClientGame<'_> {
    /// Whether `interact_sheep_dye` would act on a client, on a copy of the sheep.
    pub(in crate::game::client_side) fn sheep_would_take_dye(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        hand: Hand,
    ) -> bool {
        let Some(mut stack) = self.with_hand(lp, hand, |g, lp| g.held(&lp.common).cloned()) else {
            return false;
        };
        let Some(mob) = lp.common.lv.bodies.mobs.get(key) else {
            return false;
        };
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
        else {
            return false;
        };
        sheep_dye::interact(&mut mob.clone(), synced, &mut stack, true)
    }

    /// Client-side sheep dyeing prediction: plays local sound and leaves wool/dye to server sync.
    pub(in crate::game) fn client_interact_sheep_dye(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        hand: Hand,
    ) -> bool {
        let Some(mut stack) = self.with_hand(lp, hand, |g, lp| g.held(&lp.common).cloned()) else {
            return false;
        };
        let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return false;
        };
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
        else {
            return false;
        };
        if !sheep_dye::interact(mob, synced, &mut stack, true) {
            return false;
        }
        let Some(base) = self.client.replica_store.base(key) else {
            return false;
        };
        if !base.synced().silent() {
            let position = base.position();
            let at = [position.x, position.y, position.z];
            self.play_client_local_sound(
                lp,
                LevelSound::new("minecraft:item.dye.use", at, 1.0, 1.0)
                    .in_source(SoundSource::Players),
            );
        }
        true
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
