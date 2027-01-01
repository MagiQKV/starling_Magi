use crate::game::ServerGame;
use sunrise_level::particle_options::ParticleType;

impl ServerGame<'_> {
    /// `ServerLevel.sendParticles` of a simple particle.
    pub(in crate::game) fn send_particles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: ParticleType,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    ) {
        self.server_send_particles(
            sunrise_sim::lan::server_effects::ServerQueuedParticle {
                dimension: lp.common.lv.dim().id(),
                particle: sunrise_sim::lan::server_effects::ServerParticle::simple(kind),
                at,
                spread,
                speed: [speed; 3],
                count: count as i32,
                randomization: 0,
                except: None,
            },
            lp,
        );
    }
}
