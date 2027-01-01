use crate::game::ClientGame;
use sunrise_core::geometry::trig::{self, Mth as _};
use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::fangs_common::fang_attack_pitch;
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_sim::mobs::anim::Poses;

/// One of the twelve `crit` particles `EvokerFangs.tick` spawns on a client
/// when `lifeTicks` hits 14. The box is 0.5 wide (`getBbWidth() * 0.5`).
pub fn fang_crit(random: &mut impl RandomSource, pos: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let half = 0.5 * 0.5;
    let x = pos[0] + (random.next_double() * 2.0 - 1.0) * half;
    let y = pos[1] + 0.05 + random.next_double();
    let z = pos[2] + (random.next_double() * 2.0 - 1.0) * half;
    let xd = (random.next_double() * 2.0 - 1.0) * 0.3;
    let yd = 0.3 + random.next_double() * 0.3;
    let zd = (random.next_double() * 2.0 - 1.0) * 0.3;
    ([x, y + 1.0, z], [xd, yd, zd])
}

fn p_zrot(p: &mut Poses, part: &str, v: f32) {
    p.zrot(part, v);
}

impl ClientGame<'_> {
    /// `EvokerFangsRenderer`: the jaws snapping up and closing.
    pub(in crate::game) fn fangs_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<sunrise_client_render::render_geometry::Vertex>,
    ) {
        let Some(model) = self.client.entity_models.evoker_fangs.as_ref() else {
            return;
        };
        let Some(r) = self
            .client
            .gui
            .atlas
            .sprites
            .get("entity/illager/evoker_fangs")
            .copied()
        else {
            return;
        };
        let partial = alpha as f32;
        let store = self.client.replica_store.view();
        for (key, f) in lp.common.lv.bodies.fangs.iter() {
            let (Some(base), Some(wire)) = (store.base(key), self.client.replicas.wire_of_key(key))
            else {
                continue;
            };
            if !f.started || self.hides_as_camera(lp, wire.get()) {
                continue;
            }
            // getAnimationProgress.
            let i = f.life - 2;
            let bite = if i <= 0 {
                1.0
            } else {
                1.0 - (i as f32 - partial) / 20.0
            };
            if bite == 0.0 {
                continue;
            }
            let mut poses = Poses::new(model);
            let amount = (bite * 2.0).min(1.0);
            let amount = 1.0 - amount * amount * amount;
            let pi = std::f32::consts::PI;
            p_zrot(&mut poses, "upper_jaw", pi - amount * 0.35 * pi);
            p_zrot(&mut poses, "lower_jaw", pi + amount * 0.35 * pi);
            poses.get("base")[1] -= (bite + (bite * 2.7).msin()) * 7.2;
            let pre = if bite > 0.9 { (1.0 - bite) / 0.1 } else { 1.0 };
            let root = poses.get("root");
            root[1] = 24.0 - 20.0 * pre;
            root[6] = pre;
            root[7] = pre;
            root[8] = pre;
            let pos = base.position();
            let at = [pos.x, pos.y, pos.z];
            let light = lp.common.lv.world.light(
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            );
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let base_matrix =
                glam::Mat4::from_translation((glam::DVec3::from_array(at) - camera).as_vec3())
                    * glam::Mat4::from_rotation_y((90.0 - base.yaw) * trig::DEG_TO_RAD)
                    * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
                    * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
            sunrise_client::mobs::render::draw(
                model,
                base_matrix,
                &poses,
                [r.u0, r.v0, r.u1, r.v1],
                0xFFFF_FFFF,
                packed,
                0,
                out,
            );
        }
    }
    /// `EvokerFangs.handleEntityEvent`: only event 4 starts a client attack.
    /// `playLocalSound` at `nextFloat() * 0.2 + 0.85`. The fangs this client
    /// tracks carry no Silent flag, so the sound always plays.
    pub(in crate::game::client_side) fn remote_fangs_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        event: i8,
    ) {
        let sound = self
            .client
            .replicas
            .key_by_wire_i32(id as i32)
            .and_then(|key| {
                if event != 4 {
                    return None;
                }
                let at = self.client.replica_store.view().base(key)?.position();
                let f = lp.common.lv.bodies.fangs.get_mut(key)?;
                f.started = true;
                let random = self
                    .client
                    .replica_store
                    .random_mut(key)
                    .expect("a fang replica carries its random");
                let pitch = fang_attack_pitch(random);
                Some(([at.x, at.y, at.z], pitch))
            });
        if let Some((pos, pitch)) = sound {
            self.play_audio_unshared(
                lp,
                "minecraft:entity.evoker_fangs.attack",
                Some(pos),
                1.0,
                pitch,
            );
        }
    }
    /// `EvokerFangs.tick`: clients only advance animation, never damage or discard.
    /// At life 14, twelve `crit` particles (`ATTACK_TRIGGER_TICKS`).
    pub(in crate::game::client_side) fn tick_remote_fangs(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let mut bursts = Vec::new();
        {
            let store = &mut self.client.replica_store;
            for (key, f) in lp.common.lv.bodies.fangs.iter_mut() {
                let Some(p) = store.base(key).map(|base| base.position()) else {
                    continue;
                };
                if f.started {
                    f.life -= 1;
                    if f.life == 14 {
                        let random = store
                            .random_mut(key)
                            .expect("a fang replica carries its random");
                        let mut crits = Vec::with_capacity(12);
                        for _ in 0..12 {
                            crits.push(fang_crit(random, [p.x, p.y, p.z]));
                        }
                        bursts.push(crits);
                    }
                }
            }
        }
        let crit = ParticleOptions::simple(ParticleType::Crit);
        for crits in bursts {
            for (at, velocity) in crits {
                self.client.particles.0.add(&crit, at, velocity);
            }
        }
    }
}
