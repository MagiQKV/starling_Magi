//! The window's own ambient effects of entities, which a client makes for
//! itself (`level().isClientSide()` branches): endermen's and endermites'
//! portal particles, blazes' smoke and burn, eyes of ender's trail. They run
//! on the game that has the window, following a server, never on
//! a server: nothing of them goes over the network.
use crate::game::ClientGame;
use mod_api::EntityRef;
use sunrise_client::particles::ParticleLevel;
use sunrise_client_gameplay::mob_ambient as ambient;
use sunrise_core::{
    geometry::Vec3,
    random::{EntityRandom, RandomSource},
};
use sunrise_items::blocks::RenderShape;
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_protocol::entity_data::Particle;
use sunrise_sim::mobs::MobEvent;
use sunrise_sim::motion::{LAVA, WATER};
use sunrise_sim::pose::Pose;
use sunrise_sim::store::entity_store::FamilyBody;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::synced::types::SlotParticles;

impl ClientGame<'_> {
    pub(in crate::game::client_side) fn tick_client_ambient(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        if self.common.options.dedicated.is_some() {
            return;
        }
        // A window simulating the world already runs `WitherBoss.aiStep`.
        // One following a server does not: `Level.addParticle` on the server
        // draws nothing, so the smoke, the powered effect and the charge
        // cloud have to be made here.
        let following = self.client.remote.is_some();
        let mut events = Vec::new();
        let random = self.client.particles.0.level_random();
        let store = &self.client.replica_store;
        for (key, m) in lp.common.lv.bodies.mobs.iter_mut() {
            let Some(base) = store.base(key) else {
                continue;
            };
            if base.is_removed() {
                continue;
            }
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(store, key) else {
                continue;
            };
            let Some(old) = self.client.replicas.old_living(key) else {
                continue;
            };
            ambient::client_ai_step(m, base, old, synced, &mut events);
            ambient::client_particles(m, base, random, &mut events);
            if following && m.species() == sunrise_sim::mobs::Species::Wither {
                sunrise_sim::mobs::wither::head_particles(m, base, synced, random, &mut events);
            }
        }
        for event in events {
            match event {
                MobEvent::ParticleAt { kind, at, velocity } => {
                    if let Some(ty) = ParticleType::from_name(kind) {
                        self.client
                            .particles
                            .0
                            .add(&ParticleOptions::simple(ty), at, velocity);
                    }
                }
                MobEvent::Particles { kind, at, count: 0 } => {
                    if let Some(ty) = ParticleType::from_name(kind) {
                        self.client
                            .particles
                            .0
                            .add(&ParticleOptions::simple(ty), at, [0.0; 3]);
                    }
                }
                MobEvent::ParticleColored {
                    at,
                    color: [r, g, b],
                } => {
                    self.client.particles.0.add(
                        &ParticleOptions::colored(ParticleType::EntityEffect, [r, g, b, 1.0]),
                        at,
                        [0.0; 3],
                    );
                }
                // Each guest of a LAN host makes its own.
                MobEvent::LocalSound(name, at, volume, pitch) => self.play_audio_unshared(
                    lp,
                    &format!("minecraft:{name}"),
                    Some(at),
                    volume,
                    pitch,
                ),
                _ => {}
            }
        }
        self.eye_particles(lp);
        self.panda_effects(lp);
        self.sprint_dust(lp);
        self.effect_swirls(lp);
    }

    /// `Entity.baseTick`'s `spawnSprintParticle` on a client: dust of the
    /// block under a sprinting player's feet streams back from them every
    /// tick, for the window's own player and for the other players it sees.
    fn sprint_dust(&mut self, lp: &mut crate::game::ClientTurn) {
        // Each runner's feet, movement, supporting block, box width and index
        // in `mobs` (none for the window's own player).
        let mut runners: Vec<(Vec3, Vec3, Option<[i32; 3]>, f64, Option<EntityKey>)> = Vec::new();
        // Entity.canSpawnSprintParticle.
        if let Some(p) = lp.common.pl.player.as_ref()
            && p.sprinting
            && !p.spectator
            && p.pose != Pose::Crouching
            && !p.health.dead_or_dying()
            && !p.fluids.was_touching_water
            && !p.is_in_lava()
            && p.fluid_height(WATER) <= 0.0
            && p.fluid_height(LAVA) <= 0.0
        {
            let support = p.ground.supporting_block.map(|b| [b.x, b.y, b.z]);
            runners.push((p.position, p.velocity, support, f64::from(0.6f32), None));
        }
        // IronGolem.canSpawnSprintParticle replaces the sprinting test: one
        // tick in five while it moves at all, in water or not, drawn from the
        // golem's own random as its client copy's Entity.baseTick does.
        let store = &self.client.replica_store;
        let poses = &self.client.replicas;
        for (key, m) in lp.common.lv.bodies.mobs.iter_mut() {
            if &*m.kind.id != "minecraft:iron_golem" {
                continue;
            }
            let (Some(base), Some(pose)) = (store.base(key), poses.live_pose(key)) else {
                continue;
            };
            let position = base.position();
            let movement = position.subtract(pose.old_pos);
            let moving =
                movement.x * movement.x + movement.z * movement.z > f64::from(2.5000003E-7_f32);
            if moving && m.random.next_int_bound(5).unwrap_or(1) == 0 {
                runners.push((position, movement, None, f64::from(m.width()), Some(key)));
            }
        }
        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            let (Some(base), Some(pose)) = (store.base(key), poses.live_pose(key)) else {
                continue;
            };
            let position = base.position();
            // Another player's fluids aren't known here: none where they stand.
            let feet = [
                position.x.floor() as i32,
                position.y.floor() as i32,
                position.z.floor() as i32,
            ];
            if &*m.kind.id == "minecraft:iron_golem" {
                continue;
            }
            let movement = position.subtract(pose.old_pos);
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(store, key) else {
                continue;
            };
            if synced.sprinting()
                && !synced.crouching()
                && synced.alive()
                && &*m.kind.id == "minecraft:player"
                && self
                    .common
                    .res
                    .facts()
                    .get(lp.common.lv.world.block(feet[0], feet[1], feet[2]))
                    .fluid_level
                    == 0
            {
                runners.push((position, movement, None, f64::from(0.6f32), Some(key)));
            }
        }
        for (position, movement, support, width, mob) in runners {
            self.sprint_particle(lp, position, movement, support, width, |game, lp| {
                // this.random: a mob's own, so one walking out of sight leaves
                // the particles' random alone. The window's player has none of
                // its own here; the particles' random stands in for it.
                let r = match mob {
                    Some(key) => &mut lp.common.lv.bodies.mobs.get_mut(key)?.random,
                    None => game.client.particles.0.random(),
                };
                Some((r.next_double(), r.next_double()))
            });
        }
    }

    /// Spawn sprint particles when called explicitly by a client mod. A
    /// valid entity returns true even if the block beneath it is invisible.
    /// Returns false for stale, untracked, server-side, or unsupported entities.
    pub(in crate::game) fn entity_sprint_particles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity: EntityRef,
    ) -> bool {
        use sunrise_gameplay_common::game::commands_common::Target;
        let Some(target) = self.native_client_entity_target(lp, entity) else {
            return false;
        };
        let Some([x, y, z]) = self.entity_position(lp, entity) else {
            return false;
        };
        let Some([vx, vy, vz]) = self.entity_delta_movement(lp, entity) else {
            return false;
        };
        let Some([min, max]) = self.entity_bounding_box(lp, entity) else {
            return false;
        };
        let mob = match target {
            Target::Mob(id) => match self.client.replicas.key_by_wire_i32(id as i32) {
                Some(key) => Some(key),
                None => return false,
            },
            _ => None,
        };
        let support = match target {
            Target::Player => lp
                .common
                .pl
                .player
                .as_ref()
                .and_then(|p| p.ground.supporting_block)
                .map(|p| [p.x, p.y, p.z]),
            Target::Mob(_) => mob
                .and_then(|key| lp.common.lv.bodies.mobs.get(key))
                .and_then(|m| m.ground.supporting_block)
                .map(|p| [p.x, p.y, p.z]),
            _ => None,
        };
        self.sprint_particle(
            lp,
            Vec3::new(x, y, z),
            Vec3::new(vx, vy, vz),
            support,
            max[0] - min[0],
            |game, lp| {
                let random = match mob {
                    Some(key) => &mut lp.common.lv.bodies.mobs.get_mut(key)?.random,
                    None => game.client.particles.0.random(),
                };
                Some((random.next_double(), random.next_double()))
            },
        );
        true
    }

    /// `Entity.spawnSprintParticle`: one dust crumb of the block under the
    /// feet at `position` (`getOnPosLegacy`), thrown back against `movement`,
    /// unless that block is invisible. `offsets` draws the two random
    /// `nextDouble`s for x and z (the entity's random in vanilla).
    pub(in crate::game::client_side) fn sprint_particle(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        position: Vec3,
        movement: Vec3,
        support: Option<[i32; 3]>,
        width: f64,
        offsets: impl FnOnce(&mut Self, &mut crate::game::ClientTurn) -> Option<(f64, f64)>,
    ) {
        // Entity.getOnPosLegacy: getOnPos(0.2).
        let below = (position.y - f64::from(0.2f32)).floor() as i32;
        let tall = |game: &Self, s: [i32; 3]| {
            let name = game.block_name(lp, s);
            [
                "minecraft:fences",
                "minecraft:walls",
                "minecraft:fence_gates",
            ]
            .iter()
            .any(|tag| game.named_block_in_tag(tag, &name))
        };
        let at = match support {
            Some(s) if tall(self, s) => s,
            Some(s) => [s[0], below, s[2]],
            None => [position.x.floor() as i32, below, position.z.floor() as i32],
        };
        let state = lp.common.lv.world.block(at[0], at[1], at[2]);
        if self.common.res.facts().get(state).render_shape == RenderShape::Invisible {
            return;
        }
        let Some((sprite, tint)) = self.particle_sprite(lp, state, at) else {
            return;
        };
        let Some((rx, rz)) = offsets(self, lp) else {
            return;
        };
        let mut x = position.x + (rx - 0.5) * width;
        let mut z = position.z + (rz - 0.5) * width;
        // Clamped into the block when the feet are in another column.
        if position.x.floor() as i32 != at[0] {
            x = x.clamp(f64::from(at[0]), f64::from(at[0]) + 1.0);
        }
        if position.z.floor() as i32 != at[2] {
            z = z.clamp(f64::from(at[2]), f64::from(at[2]) + 1.0);
        }
        self.client.particles.0.add(
            &ParticleOptions::block(ParticleType::Block, sprite, tint)
                .with_source(&self.common.res.facts().get(state).name),
            [x, position.y + 0.1, z],
            [movement.x * -4.0, 1.5, movement.z * -4.0],
        );
    }

    /// `LivingEntity.tickEffects` on a client: each living replica's swirl, from its synced slots 10 and 11.
    pub fn effect_swirls(&mut self, lp: &mut crate::game::ClientTurn) {
        self.ensure_item_particle_sprites(lp);
        let mut drawn: Vec<(Particle, [f64; 3])> = Vec::new();
        let invisible = self.own_invisible(lp);
        if let Some(p) = lp.common.pl.player.as_mut()
            && let Some((local, _)) = self.client.replicas.local()
            && let Some(swirl) = self.client.replica_store.body(local).and_then(|body| {
                let size = || {
                    (
                        f64::from(p.dimensions.width),
                        f64::from(p.dimensions.height),
                    )
                };
                Swirl::of(body, p.position, size, invisible)
            })
            && let Some((pick, at)) = swirl.draw(&mut p.random)
            && let Some(particle) = self.swirl_particle(local, pick)
        {
            drawn.push((particle, at));
        }
        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
            else {
                continue;
            };
            if !synced.alive() {
                continue;
            }
            let invisible = synced.invisible();
            let Some(base) = self.client.replica_store.base(key) else {
                continue;
            };
            let feet = base.position();
            let Some(body) = self.client.replica_store.body(key) else {
                continue;
            };
            let size = || (f64::from(m.width()), f64::from(m.height()));
            let Some(swirl) = Swirl::of(body, feet, size, invisible) else {
                continue;
            };
            let Some(random) = self.client.replica_store.random_mut(key) else {
                continue;
            };
            let Some((pick, at)) = swirl.draw(random) else {
                continue;
            };
            if let Some(particle) = self.swirl_particle(key, pick) {
                drawn.push((particle, at));
            }
        }
        for (particle, at) in drawn {
            let Some(options) = self.received_particle(lp, &particle, at) else {
                continue;
            };
            let level = ParticleLevel::new(
                &lp.common.lv.world,
                self.common.res.facts(),
                self.common.collision,
            );
            self.client
                .particles
                .0
                .add_with(Some(&level), &options, at, [1.0; 3], false, false);
        }
    }

    /// The `pick`th particle of replica `key`'s synced `DATA_EFFECT_PARTICLES`.
    fn swirl_particle(&self, key: EntityKey, pick: usize) -> Option<Particle> {
        let list = self.client.replica_store.body(key)?.effect_particles()?;
        list.0.get(pick).map(|entry| entry.value().0.clone())
    }
}

/// What `LivingEntity.tickEffects`' client branch draws around one entity.
#[derive(Clone, Copy)]
struct Swirl {
    feet: Vec3,
    size: (f64, f64),
    count: usize,
    ambient: bool,
    invisible: bool,
}

impl Swirl {
    /// The swirl of a replica's synced `DATA_EFFECT_PARTICLES` and `DATA_EFFECT_AMBIENCE_ID`; none while no particle is listed.
    fn of(
        body: &FamilyBody,
        feet: Vec3,
        size: impl FnOnce() -> (f64, f64),
        invisible: bool,
    ) -> Option<Self> {
        let count = body.effect_particles().map_or(0, SlotParticles::len);
        if count == 0 {
            return None;
        }
        Some(Self {
            feet,
            size: size(),
            count,
            ambient: body.effect_ambient()?,
            invisible,
        })
    }

    /// One tick on the entity's own `random`: the gate, the particle pick, then the three position draws; the picked index and place when it fires.
    fn draw(&self, r: &mut EntityRandom) -> Option<(usize, [f64; 3])> {
        let Self {
            feet,
            size,
            count,
            ambient,
            invisible,
        } = *self;
        let bound = if invisible { 15 } else { 4 } * if ambient { 5 } else { 1 };
        let Ok(0) = r.next_int_bound(bound) else {
            return None;
        };
        let pick = r.next_int_bound(count as i32).unwrap_or_default() as usize;
        let x = feet.x + size.0 * (2.0 * r.next_double() - 1.0) * 0.5;
        let y = feet.y + size.1 * r.next_double();
        let z = feet.z + size.0 * (2.0 * r.next_double() - 1.0) * 0.5;
        Some((pick, [x, y, z]))
    }
}

#[cfg(test)]
mod effect_swirl_tests {
    use super::Swirl;
    use crate::game::client_side::replicas::ReplicaReceiveTarget;
    use mod_api::{__private::entity_types as vt, EntityId};
    use sunrise_core::{
        LevelKey,
        geometry::{Aabb, Vec3},
        random::{EntityRandom, LegacyRandom, RandomSource},
    };
    use sunrise_protocol::entity_data::{Particle, Particles, Value, serializer};
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::{EntityStore, FamilyBody, MobBody},
        level_lifetime::LevelLives,
        occupant::ClientOccupant,
        synced::{
            receive::{ReceiveCallbacks, WireSyncedEntry, apply_entity_data},
            types::{Identified, SlotParticle, SlotParticles},
        },
    };

    fn body(ids: &[i32], ambient: bool) -> FamilyBody {
        let list = SlotParticles(
            ids.iter()
                .map(|&id| Identified::fresh(SlotParticle(Particle { id, data: None })))
                .collect(),
        );
        let mob =
            MobBody::for_kind(vt::ZOMBIE).init_effect_particles(Identified::fresh(list), ambient);
        FamilyBody::Mob(mob)
    }

    fn swirl(body: &FamilyBody) -> Option<Swirl> {
        Swirl::of(body, Vec3::new(0.5, 64.0, 0.5), || (0.6, 1.8), false)
    }

    fn fires(seed: i64, bound: i32) -> bool {
        LegacyRandom::new(seed).next_int_bound(bound).unwrap() == 0
    }

    #[test]
    fn the_synced_slots_alone_decide_whether_and_how_the_swirl_draws() {
        assert!(swirl(&body(&[], true)).is_none());
        let seed = (0..).find(|&s| fires(s, 4) && !fires(s, 20)).unwrap();
        let plain = swirl(&body(&[7, 8, 9], false)).unwrap();
        let mut r = EntityRandom::own(LegacyRandom::new(seed));
        let mut twin = LegacyRandom::new(seed);
        assert_eq!(twin.next_int_bound(4).unwrap(), 0);
        let pick = twin.next_int_bound(3).unwrap() as usize;
        let x = 0.5 + 0.6 * (2.0 * twin.next_double() - 1.0) * 0.5;
        let y = 64.0 + 1.8 * twin.next_double();
        let z = 0.5 + 0.6 * (2.0 * twin.next_double() - 1.0) * 0.5;
        assert_eq!(plain.draw(&mut r), Some((pick, [x, y, z])));
        assert_eq!(r.state(), twin.state());
        let ambient = swirl(&body(&[7, 8, 9], true)).unwrap();
        let mut r = EntityRandom::own(LegacyRandom::new(seed));
        let mut twin = LegacyRandom::new(seed);
        assert_ne!(twin.next_int_bound(20).unwrap(), 0);
        assert_eq!(ambient.draw(&mut r), None);
        assert_eq!(r.state(), twin.state());
    }

    #[test]
    fn metadata_only_slots_on_player_replica_drive_the_swirl_and_rng() {
        struct Assigned;
        impl ReceiveCallbacks<ReplicaReceiveTarget<'_>> for Assigned {
            fn on_assign(&mut self, _: &mut ReplicaReceiveTarget<'_>, _: u8) {}
            fn on_batch_end(&mut self, _: &mut ReplicaReceiveTarget<'_>) {}
        }
        let mut store =
            EntityStore::<ClientOccupant>::new(LevelLives::default().open(LevelKey::OVERWORLD));
        let pos = Vec3::new(0.5, 64.0, 0.5);
        let base = EntityBase::new(
            EntityId::new(1).expect("nonzero"),
            vt::PLAYER,
            [0, 0, 0, 1],
            pos,
            DEFAULT_MAX_AIR,
        );
        let bounds = Aabb::new(pos, pos.add_vector(Vec3::new(0.6, 1.8, 0.6)));
        let mut edit = store.edit();
        let key = edit
            .spawn(base, ColdBase::new(), bounds, true)
            .expect("fresh store");
        edit.commit();
        assert!(swirl(store.body(key).expect("player replica")).is_none());
        let list: Particles = [7, 8, 9]
            .into_iter()
            .map(|id| Particle { id, data: None })
            .collect::<Vec<_>>()
            .into();
        let mut target = ReplicaReceiveTarget::new(&mut store, key, vt::PLAYER);
        apply_entity_data(
            &mut target,
            [
                WireSyncedEntry {
                    index: 10,
                    serializer: serializer::PARTICLES,
                    value: Value::Particles(list),
                },
                WireSyncedEntry {
                    index: 11,
                    serializer: serializer::BOOLEAN,
                    value: Value::Bool(false),
                },
            ],
            &mut Assigned,
        )
        .expect("slots 10 and 11 apply");
        let seed = (0..).find(|&s| fires(s, 4) && !fires(s, 20)).unwrap();
        let mut r = EntityRandom::own(LegacyRandom::new(seed));
        let mut twin = LegacyRandom::new(seed);
        assert_eq!(twin.next_int_bound(4).unwrap(), 0);
        let pick = twin.next_int_bound(3).unwrap() as usize;
        let x = 0.5 + 0.6 * (2.0 * twin.next_double() - 1.0) * 0.5;
        let y = 64.0 + 1.8 * twin.next_double();
        let z = 0.5 + 0.6 * (2.0 * twin.next_double() - 1.0) * 0.5;
        assert_eq!(
            swirl(store.body(key).expect("player replica"))
                .expect("nonempty slot 10")
                .draw(&mut r),
            Some((pick, [x, y, z]))
        );
        assert_eq!(r.state(), twin.state());
        let mut target = ReplicaReceiveTarget::new(&mut store, key, vt::PLAYER);
        apply_entity_data(
            &mut target,
            [WireSyncedEntry {
                index: 11,
                serializer: serializer::BOOLEAN,
                value: Value::Bool(true),
            }],
            &mut Assigned,
        )
        .expect("slot 11 applies");
        let mut r = EntityRandom::own(LegacyRandom::new(seed));
        let mut twin = LegacyRandom::new(seed);
        assert_ne!(twin.next_int_bound(20).unwrap(), 0);
        assert_eq!(
            swirl(store.body(key).expect("player replica"))
                .expect("ambient slot 10")
                .draw(&mut r),
            None
        );
        assert_eq!(r.state(), twin.state());
        let mut target = ReplicaReceiveTarget::new(&mut store, key, vt::PLAYER);
        apply_entity_data(
            &mut target,
            [WireSyncedEntry {
                index: 10,
                serializer: serializer::PARTICLES,
                value: Value::Particles(Particles::new()),
            }],
            &mut Assigned,
        )
        .expect("empty slot 10 applies");
        assert!(swirl(store.body(key).expect("player replica")).is_none());
    }
}

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
mod sprint_handle_tests {
    use mod_api::{ClientHost, EntityId, EntityRef, Incarnation, WorldEpoch};
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::motion::PlayerMotion;

    #[test]
    #[ignore = "daily"]
    fn client_entity_sprint_particles_use_the_local_block_and_reject_stale_handles() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
            let _server = super::super::native_client_session::tests::logged_client(game, lp);
            lp.common.pl.player.set_live(PlayerMotion::new(
                game.motion,
                Vec3::new(0.5, 64.0, 0.5),
            ));
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common.lv.world.set(0, 63, 0, stone).unwrap();
            assert_eq!(lp.common.lv.world.block(0, 63, 0), stone);
            assert!(
                game.particle_sprite(lp, stone, [0, 63, 0]).is_some(),
                "stone sprite missing"
            );
            game.client.particles.0.requested = Some(Vec::new());
            use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
            let entity = game.entity(lp, 7).unwrap();
            let host: &mut dyn ClientHost = &mut crate::game::client_side::ClientAt { g: &mut *game, lp: &mut *lp };
            assert!(entity.sprint_particles(host));
            let requests = game.client.particles.0.requested.as_ref().unwrap();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].1[1], 64.1);
            let stale = EntityRef::new(WorldEpoch::new(0), EntityId::new(7).unwrap(), Incarnation::ENTITY);
            assert!(!stale.sprint_particles(&mut crate::game::client_side::ClientAt { g: &mut *game, lp: &mut *lp }));
            game.client.remote.as_mut().unwrap().logged_in = false;
            assert!(!entity.sprint_particles(&mut crate::game::client_side::ClientAt { g: &mut *game, lp: &mut *lp }));
            assert_eq!(game.client.particles.0.requested.as_ref().unwrap().len(), 1);
        })
        });
    }
}
