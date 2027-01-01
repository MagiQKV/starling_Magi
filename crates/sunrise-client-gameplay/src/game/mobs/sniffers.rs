//! Sniffers on the client side: digging particles, block hit sound, and searching sound.
use crate::game::ClientGame;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::native_block_sounds::NativeBlockSoundsGameExt1 as _;
#[allow(unused_imports)]
use sunrise_sim::mobs::{Mob, Species, sniffer};
use sunrise_sim::store::key::EntityKey;

impl ClientGame<'_> {
    /// The sniffer's client-side effects: `Sniffer.emitDiggingParticles`
    /// and `playSearchingSound`.
    pub fn tick_sniffer_client(&mut self, lp: &mut crate::game::ClientTurn) {
        assert!(
            !self.is_logical_server(),
            "tick_sniffer_client called on Server role"
        );
        let mut players: Vec<Vec3> = Vec::new();
        if let Some(p) = lp.common.pl.player.as_ref()
            && !p.health.dead_or_dying()
        {
            players.push(p.position);
        }
        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            let Some(base) = self.client.replica_store.base(key) else {
                continue;
            };
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
            else {
                continue;
            };
            if &*m.kind.id == "minecraft:player" && synced.alive() && !base.is_removed() {
                players.push(base.position());
            }
        }
        if players.is_empty() {
            return;
        }
        let sniffers: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in sniffers {
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            let Some(base) = self.client.replica_store.base(key) else {
                continue;
            };
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
            else {
                continue;
            };
            let position = base.position();
            if m.species() != Species::Sniffer
                || !synced.alive()
                || !players
                    .iter()
                    .any(|&p| position.distance_squared(p) <= 32.0 * 32.0)
            {
                continue;
            }
            let Some(id) = self.client.replicas.wire_of_key(key).map(|w| w.get()) else {
                continue;
            };
            let at = [position.x, position.y, position.z];
            if sniffer::state(m) == sniffer::SEARCHING && base.tick_count.is_multiple_of(20) {
                self.play_audio(lp, "minecraft:entity.sniffer.searching", Some(at), 1.0, 1.0);
                continue;
            }
            if !sniffer::digging(m) {
                continue;
            }
            let age = base.tick_count;
            if let Some(ms) = m.anim.states[3].millis(age as f32)
                && ms > 1700
                && ms < 6000
            {
                let head = sniffer::head_block(m, base);
                let ground = [head[0], head[1] - 1, head[2]];
                let below = lp.common.lv.world.block(ground[0], ground[1], ground[2]);
                if self.common.res.facts().get(below).render_shape
                    != sunrise_items::blocks::RenderShape::Invisible
                {
                    if self
                        .particle_sprite(lp, below, [head[0], head[1] - 1, head[2]])
                        .is_some()
                    {
                        let dust = [
                            f64::from(head[0]) + 0.5,
                            f64::from(head[1]) + 0.5 - f64::from(0.65_f32),
                            f64::from(head[2]) + 0.5,
                        ];
                        self.client_landing_dust(
                            lp,
                            below,
                            Vec3::new(dust[0], dust[1], dust[2]),
                            30,
                            0.0,
                        );
                    }
                    if age.is_multiple_of(10) {
                        let Some(kind) = lp
                            .common
                            .lv
                            .bodies
                            .mobs
                            .get(key)
                            .map(|m| m.kind.id.as_str())
                        else {
                            continue;
                        };
                        let sniffer = Some((id, kind));
                        let hit = self
                            .selected_block_sound(
                                lp,
                                &crate::game::client_side::ClientAtRef { g: self, lp: &*lp },
                                ground,
                                below,
                                sniffer,
                                mod_api::BlockSoundCause::Dig,
                            )
                            .event;
                        self.play_audio(lp, hit.as_str(), Some(at), 0.5, 0.5);
                    }
                }
            }
        }
    }
}
