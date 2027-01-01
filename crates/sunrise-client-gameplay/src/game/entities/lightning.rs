//! Lightning (`ServerLevel.tickThunder`, `LightningBolt`,
//! `LightningBoltRenderer`): strikes on the highest motion-blocking block or
//! a living entity under open sky nearby, skeleton trap horses, fire,
//! `thunderHit` (damage and burning, charged creepers, zombified piglins,
//! witches, mooshroom colours, turtles, burnt items), lightning rods, the sky
//! flash, the sounds and the branching additive bolt.
#[cfg(feature = "client")]
use super::replicas::ReplicaColumn;
use crate::game::ClientGame;
use mod_api::__private::entity_types as vt;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::random::{EntityRandom, RandomSource};
use sunrise_gameplay_common::game::lightning_common::Bolt;
#[cfg(feature = "client")]
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;

#[cfg(feature = "client")]
impl ClientGame<'_> {
    /// `ClientLevel.addEntity` for a server's lightning bolt: on a client it
    /// only flashes, sounds and draws (`LightningBolt.tick` off the server).
    pub fn spawn_remote_bolt(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        at: [f64; 3],
    ) -> bool {
        let (bolt, random, _) = Bolt::new(true);
        let at = Vec3::new(at[0], at[1], at[2]);
        let key =
            self.admit_object_replica(lp, id, vt::LIGHTNING_BOLT, at, [0.0; 2], Aabb::new(at, at));
        self.put_bolt(lp, key, bolt, random)
    }
    /// `spawn_remote_bolt` on the replica `AddEntity` admitted at `key`.
    pub fn place_remote_bolt(&mut self, lp: &mut crate::game::ClientTurn, key: EntityKey) -> bool {
        let (bolt, random, _) = Bolt::new(true);
        self.put_bolt(lp, key, bolt, random)
    }
    fn put_bolt(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        bolt: Bolt,
        random: EntityRandom,
    ) -> bool {
        if let Some(own) = self.client.replica_store.random_mut(key) {
            *own = random;
        }
        lp.common.lv.bodies.bolts.insert(key, bolt);
        if let Err(err) = self
            .client
            .replicas
            .finish_placement(key, ReplicaColumn::Body(Family::Bolt))
        {
            lp.common.lv.bodies.bolts.remove(key);
            log::warn!("Sunrise: finish_placement(Bolt) failed: {err}");
            return false;
        }
        self.client.lightning_seen[0] += 1;
        true
    }
    /// Client-side `LightningBolt.tick`: thunder/impact sounds and sky flash.
    pub fn client_tick_bolts(&mut self, lp: &mut crate::game::ClientTurn) {
        let keys: Vec<EntityKey> = lp.common.lv.bodies.bolts.iter().map(|(k, _)| k).collect();
        for key in keys {
            let Some(base) = self.client.replica_store.base(key) else {
                continue;
            };
            let (position, silent) = (base.position(), base.synced().silent());
            let at = [position.x, position.y, position.z];
            let Some(b) = lp.common.lv.bodies.bolts.get(key) else {
                continue;
            };
            if b.life == 2 && !silent {
                let Some(random) = self.client.replica_store.random_mut(key) else {
                    continue;
                };
                let (thunder_pitch, impact_pitch) = (
                    0.8 + random.next_float() * 0.2,
                    0.5 + random.next_float() * 0.2,
                );
                self.play_audio(
                    lp,
                    "minecraft:entity.lightning_bolt.thunder",
                    Some(at),
                    10000.0,
                    thunder_pitch,
                );
                self.play_audio(
                    lp,
                    "minecraft:entity.lightning_bolt.impact",
                    Some(at),
                    2.0,
                    impact_pitch,
                );
            }
            if !lp.common.lv.bodies.bolts.contains(key) {
                continue;
            }
            enum Step {
                Discard,
                Reflash,
                Active,
                Idle,
            }
            let Some(b) = lp.common.lv.bodies.bolts.get_mut(key) else {
                continue;
            };
            let Some(random) = self.client.replica_store.random_mut(key) else {
                continue;
            };
            b.life -= 1;
            let step = if b.life < 0 && b.flashes == 0 {
                Step::Discard
            } else if b.life < 0 && b.life < -random.next_int_bound(10).unwrap_or(0) {
                b.flashes -= 1;
                b.life = 1;
                b.seed = random.next_long();
                Step::Reflash
            } else if b.life >= 0 {
                Step::Active
            } else {
                Step::Idle
            };
            if matches!(step, Step::Discard) {
                lp.common.lv.bodies.bolts.remove(key);
                continue;
            }
            if matches!(step, Step::Reflash | Step::Active) {
                if self.common.flash == 0 {
                    self.client.lightning_seen[1] += 1;
                }
                self.common.flash = 2;
            }
        }
    }
    /// `LightningBolt.shouldRenderAtSqrDistance`: a bolt is drawn within 64
    /// blocks times the view scale of the camera, and past that only its sky
    /// flash and thunder remain. Simulation-order render inputs; seeded
    /// geometry lives in the renderer.
    pub fn bolt_instances(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
    ) -> Vec<sunrise_client::gfx::lightning::Bolt> {
        let range = 64.0 * self.view_scale();
        lp.common
            .lv
            .bodies
            .bolts
            .iter()
            .filter_map(|(key, b)| {
                let base = self.client.replica_store.base(key)?;
                let position = base.position();
                let at = glam::DVec3::new(position.x, position.y, position.z);
                (!self.hides_as_camera(lp, base.id.get())
                    && at.distance_squared(camera) < range * range)
                    .then_some(sunrise_client::gfx::lightning::Bolt {
                        at: [position.x, position.y, position.z],
                        seed: b.seed,
                    })
            })
            .collect()
    }
}

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod tests {
    use mod_api::EntityId;
    use std::sync::Arc;
    use sunrise_sim::mobs::{Anim, Brain, Mob, MobType, Species};
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};

    /// `Pig.thunderHit`: striking a pig with lightning converts it to a zombified
    /// piglin while preserving age (#7510).
    #[test]
    fn a_baby_pig_hit_by_lightning_becomes_a_baby_zombified_piglin() {
        let make_pig = |baby: bool| {
            let kind = Arc::new(MobType {
                type_key: mod_api::__private::entity_types::PIG,
                id: "minecraft:pig".into(),
                species: Species::Pig,
                width: 0.9,
                height: 0.9,
                eye_height: 0.85,
                category: "creature".into(),
                max_health: 10.0,
                speed: 0.25,
                flying_speed: 0.02,
                attack_damage: 0.0,
                attack_knockback: 0.0,
                follow_range: 16.0,
                step_height: 0.6,
                armor: 0.0,
                armor_toughness: 0.0,
                knockback_resistance: 0.0,
                jump_strength: 0.42,
                attributes: Default::default(),
                item_stack_limits: Default::default(),
                attribute_bounds: Default::default(),
                gravity: 0.08,
                safe_fall_distance: 3.0,
                fall_damage_multiplier: 1.0,
                water_efficiency: 0.0,
                water_slowdown: 0.8,
                air_speed: 0.02,
                baby_scale: 0.5,
                head_rot_speed: 10.0,
                max_head_x_rot: 40.0,
                max_head_y_rot: 75.0,
                ambient_interval: 80,
                flags: Default::default(),
                brain: Brain::Passive,
                anim: Anim::Quadruped,
                sounds: ["", "", ""],
                sound_overrides: Default::default(),
                food: Default::default(),
                tempt: Default::default(),
                passenger_attachments: Vec::new(),
            });
            let mut pig = Mob::new(kind, 45.0);
            if baby {
                pig.extra.age = -24000;
            }
            pig
        };

        let adult_pig = make_pig(false);
        assert!(!adult_pig.is_baby());
        let baby_pig = make_pig(true);
        assert!(baby_pig.is_baby());
        let mut kind = (*adult_pig.kind).clone();
        kind.species = Species::ZombifiedPiglin;
        kind.id = "minecraft:zombified_piglin".into();
        kind.type_key = mod_api::__private::entity_types::ZOMBIFIED_PIGLIN;
        let params = sunrise_sim::mobs::conversion::Params {
            keep_equipment: false,
            preserve_can_pick_up_loot: true,
        };
        let base_of = |mob: &Mob, id: u32, yaw: f32| {
            let mut base = EntityBase::new(
                EntityId::new(id).expect("nonzero test id"),
                mob.kind.type_key,
                [0; 4],
                sunrise_core::geometry::Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            base.yaw = yaw;
            base
        };
        for (pig, baby) in [(&adult_pig, false), (&baby_pig, true)] {
            let mut zombified = Mob::new(Arc::new(kind.clone()), 0.0);
            let mut zombified_base = base_of(&zombified, 2, 0.0);
            let mut zombified_synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&zombified, None);
            let mut pig = pig.clone();
            let pig_base = base_of(&pig, 1, 45.0);
            let pig_synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&pig, None);
            sunrise_sim::mobs::conversion::single(
                &pig,
                &pig_base,
                pig_synced.read(),
                &mut zombified,
                &mut zombified_base,
                &mut zombified_synced,
                params,
            );
            sunrise_sim::mobs::conversion::pig_thunder_hit(&mut pig, &mut zombified);
            assert_eq!(zombified.is_baby(), baby);
            assert_eq!(zombified_base.yaw, 45.0);
            assert!(zombified.persistent);
        }
    }
}

// A conversion keeps the old mob's state; lives here for the lightning's.
