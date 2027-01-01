use crate::game::ClientGame;
use sunrise_items::blocks::RenderShape;
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_sim::mobs::{Species, breeze};
use sunrise_sim::store::key::EntityKey;

impl ClientGame<'_> {
    pub fn tick_breeze_effects(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(camera) = lp.common.pl.player.as_ref().map(|p| p.position) else {
            return;
        };
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect();
        let store = self.client.replica_store.view();
        for key in keys {
            let (Some(m), Some(base), Some(synced)) = (
                lp.common.lv.bodies.mobs.get(key),
                store.base(key),
                sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key),
            ) else {
                continue;
            };
            let p = base.position();
            if m.species() != Species::Breeze
                || !synced.alive()
                || p.distance_squared(camera) > 32.0 * 32.0
            {
                continue;
            }
            let pose = breeze::pose(m);
            let (amount, jump_trail) = match pose {
                breeze::SLIDING => (20, false),
                breeze::LONG_JUMPING => (3, true),
                _ => (1, false),
            };
            let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            if jump_trail {
                mob.extra.scratch[1] += 1;
                if mob.extra.scratch[1] > 5 {
                    continue;
                }
            } else {
                mob.extra.scratch[1] = 0;
            }
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            let (block, state) = self.common.breeze_ground(&lp.common, m, base);
            // `emitGroundParticles` skips an invisible block; the jump trail
            // (`emitJumpTrailParticles`) does not ask.
            if !jump_trail
                && self.common.res.facts().get(state).render_shape == RenderShape::Invisible
            {
                continue;
            }
            let Some((sprite, tint)) = self.particle_sprite(lp, state, block) else {
                continue;
            };
            let at = if jump_trail {
                let v = base.velocity;
                [p.x + v.x, p.y + v.y + f64::from(0.1_f32), p.z + v.z]
            } else {
                [p.x, p.y, p.z]
            };
            // `ClientLevel.addParticle` with no speed: each crumb's own
            // generator draws its lifetime, its little push and the quarter of
            // the block's sprite it shows, never the level's random.
            let options = ParticleOptions::block(ParticleType::Block, sprite, tint);
            for _ in 0..amount {
                self.client.particles.0.add(&options, at, [0.0; 3]);
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    pub fn set_test_particle_camera(game: &mut crate::game::ClientGame<'_>, camera: [f64; 3]) {
        game.client.particles.0.camera = camera;
    }

    pub fn made_block_particles(game: &crate::game::ClientGame<'_>) -> u64 {
        game.client
            .particles
            .0
            .made()
            .get("block")
            .copied()
            .unwrap_or(0)
    }
}
