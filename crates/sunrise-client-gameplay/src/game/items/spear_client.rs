use crate::game::ClientGame;
use sunrise_gameplay_common::game::spear::OWN;
use sunrise_sim::spear_sim::Kinetic;

impl ClientGame<'_> {
    /// A sound at the player's feet.
    pub(in crate::game) fn client_play_at_feet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        sound: &str,
    ) {
        if let Some(p) = lp.common.pl.player.as_ref() {
            let at = [p.position.x, p.position.y, p.position.z];
            self.play_audio(lp, sound, Some(at), 1.0, 1.0);
        }
    }
    /// `getTicksSinceLastKineticHitFeedback` of this window's player.
    pub(in crate::game) fn kinetic_hit_ticks(
        &self,
        _lp: &crate::game::ClientTurn,
        partial: f32,
    ) -> f32 {
        self.common
            .kinetic_feedback
            .get(&OWN)
            .map_or(0.0, |&t| (self.level_data.game_time - t) as f32 + partial)
    }
    /// `LivingEntity.handleEntityEvent(2)` on a server's client: the
    /// player `id` (this one, or another) was hit by the spear it uses.
    pub(in crate::game) fn remote_kinetic_hit(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
    ) {
        let own = self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == id);
        let (item, at) = if own {
            let item = lp
                .common
                .pl
                .using
                .and_then(|(slot, _)| self.common.stack_in(&lp.common, slot))
                .map(|s| s.item.clone());
            let at = lp.common.pl.player.as_ref().map(|p| p.position);
            (item, at)
        } else {
            let mob = self.client.replicas.key_by_wire_i32(id).and_then(|key| {
                let row = sunrise_sim::mobs::mob_read(
                    &lp.common.lv.bodies.mobs,
                    &self.client.replica_store,
                    key,
                )?;
                Some((row, row.base.position()))
            });
            let mob = mob.filter(|(row, _)| row.mob.extra.using_item > 0);
            let item = mob.and_then(|(row, _)| {
                if row.synced.using_off_hand() {
                    sunrise_sim::mobs::finalize::item(row.mob, sunrise_sim::mobs::finalize::OFFHAND)
                } else {
                    sunrise_sim::mobs::finalize::item(
                        row.mob,
                        sunrise_sim::mobs::finalize::MAINHAND,
                    )
                }
            });
            (item, mob.map(|(_, at)| at))
        };
        if let (Some(kinetic), Some(at)) = (item.as_deref().and_then(Kinetic::of), at)
            && self
                .common
                .kinetic_hit_feedback(&mut lp.common, if own { OWN } else { id })
        {
            self.play_audio_unshared(lp, kinetic.hit_sound, Some(at.components()), 1.0, 1.0);
        }
    }
}
