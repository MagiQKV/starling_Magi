//! Primed TNT, falling blocks, projectiles, tridents, firework rockets and
//! end crystals on a server's client (`ClientPacketListener.handleAddEntity`
//! and `handleSetEntityData`): the server simulates them, the client draws
//! them where it says and interpolates their moves.
use super::{
    FallingBlock,
    fireworks::{Rocket, fireworks_of},
};
use sunrise_client_render::particles::ParticleLevel;
use sunrise_core::{geometry::Vec3, position::BlockPos, random::RandomSource};
use sunrise_gameplay_common::game::native_ticks::TickRound;
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_protocol::entity_data::Value;
use sunrise_sim::projectiles::{Projectile, ProjectileKind, ProjectileWorld};
use sunrise_sim::thrown_trident::ThrownTrident;
use sunrise_world::registry::BlockStateId;

#[cfg(feature = "client")]
use super::remote_objects::{Placement, Slot};
#[cfg(feature = "client")]
use super::replicas::{ClientRetire, LivePose, ReplicaColumn, ReplicaId};
#[cfg(feature = "client")]
use mod_api::{__private::entity_types as vt, EntityId};
#[cfg(feature = "client")]
use sunrise_core::{geometry::Aabb, random::EntityRandom};
#[cfg(feature = "client")]
use sunrise_gameplay_common::game::collision_source::{CollisionSourceGameExt1 as _, Mover};
#[cfg(feature = "client")]
use sunrise_gameplay_common::game::end_state::EyeOfEnder;
#[cfg(feature = "client")]
use sunrise_gameplay_common::game::fangs_common::Fangs;
#[cfg(feature = "client")]
use sunrise_gameplay_common::game::resident_state::LevelBodies;
#[cfg(feature = "client")]
use sunrise_items::equipment::{MAINHAND, OFFHAND};
#[cfg(feature = "client")]
use sunrise_items::items::ItemStack;
#[cfg(feature = "client")]
use sunrise_sim::entities::arrows::ArrowBody;
#[cfg(feature = "client")]
use sunrise_sim::mobs::Who;
#[cfg(feature = "client")]
use sunrise_sim::store::{
    classes_generated::{
        AbstractArrowC, AreaEffectCloudC, ArrowC, EndCrystalC, EntityC, EyeOfEnderC,
        FallingBlockEntityC, FireballC, FireworkRocketEntityC, PrimedTntC,
        ThrowableItemProjectileC, ThrownTridentC, WitherSkullC, kind_spec,
    },
    column::SlotColumn,
    family::Family,
    key::EntityKey,
    occupant::ClientOccupant,
    sim_caps::{Retire, RetireReason},
};

#[allow(unused_imports)]
pub(in crate::game) use sunrise_client_gameplay::remote::projectiles::{
    RemoteCloud, TRIDENT, cloud_client_tick, default_cloud_particle, projectile_kind,
    remote_projectile_item, remote_projectile_power, remote_projectile_step,
    shulker_bullet_trail_at,
};
#[allow(unused_imports)]
#[cfg(test)]
pub(in crate::game) use sunrise_client_gameplay::remote::projectiles::{
    remote_bullet_tick, remote_projectile_tick,
};

#[cfg(feature = "client")]
const SMALL_FAMILIES: &[Family] = &[
    Family::Projectile,
    Family::Trident,
    Family::Rocket,
    Family::Fangs,
    Family::EyeOfEnder,
];
#[cfg(feature = "client")]
const HEAVY_FAMILIES: &[Family] = &[Family::Tnt, Family::Falling, Family::Crystal];

/// A replica's pose at the start of its tick.
#[cfg(feature = "client")]
#[derive(Clone, Copy)]
struct Pose {
    id: u32,
    at: Vec3,
    vel: Vec3,
}

/// Where a replica ended its tick, committed to the store once the world views drop.
#[cfg(feature = "client")]
struct Flight {
    key: EntityKey,
    id: u32,
    at: Vec3,
    vel: Vec3,
    rotation: Option<[f32; 2]>,
    live: Option<LivePose>,
    fire_ticks: Option<i32>,
}

#[cfg(feature = "client")]
fn column_keys<T>(column: &SlotColumn<T>) -> Vec<EntityKey> {
    column.iter().map(|(key, _)| key).collect()
}

/// `EntityType.TRIDENT` is 0.5 x 0.5.
#[cfg(feature = "client")]
fn trident_bounds(at: Vec3) -> Aabb {
    Aabb::new(
        Vec3::new(at.x - 0.25, at.y, at.z - 0.25),
        Vec3::new(at.x + 0.25, at.y + 0.5, at.z + 0.25),
    )
}

/// `EvokerFangs`' 0.5 x 0.8 box at `at`.
#[cfg(feature = "client")]
fn fangs_bounds(at: Vec3) -> Aabb {
    Aabb::new(
        Vec3::new(at.x - 0.25, at.y, at.z - 0.25),
        Vec3::new(at.x + 0.25, at.y + f64::from(0.8_f32), at.z + 0.25),
    )
}

/// `ThrownSplashPotion`, `ThrownLingeringPotion` and `ThrownExperienceBottle`: the projectile a server's thrown item is.
#[cfg(feature = "client")]
fn thrown_item_kind(kind: &str) -> Option<ProjectileKind> {
    match kind {
        "minecraft:experience_bottle" => Some(ProjectileKind::ExperienceBottle),
        "minecraft:splash_potion" | "minecraft:lingering_potion" => {
            Some(ProjectileKind::potion(ItemStack::new(kind, 1)))
        }
        _ => None,
    }
}

/// Maps a validated `PrimedTnt.DATA_BLOCK_STATE_ID` value to `PrimedTnt.block_state`,
/// storing `None` for the default `minecraft:tnt` state.
#[cfg(feature = "client")]
fn tnt_block_state(
    state: BlockStateId,
    registry: &sunrise_world::registry::BlockRegistry,
) -> Option<BlockStateId> {
    (Some(state) != registry.default_state("minecraft:tnt")).then_some(state)
}

/// `AbstractHurtingProjectile.getTrailParticle`: smoke for every one of them
/// but the wind charges (no trail) and the dragon's fireball (its own).
pub(in crate::game) fn has_smoke_trail(kind: &ProjectileKind) -> bool {
    matches!(
        kind,
        ProjectileKind::SmallFireball
            | ProjectileKind::LargeFireball { .. }
            | ProjectileKind::WitherSkull { .. }
    )
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    fn projectile_key(&self, id: u32) -> Option<EntityKey> {
        self.client.replicas.key_by_wire_i32(id as i32)
    }

    fn replica_at(&self, key: EntityKey) -> Option<Vec3> {
        self.client
            .replica_store
            .view()
            .base(key)
            .map(|base| base.position())
    }
    /// Makes the store's pose the previous tick's and returns it.
    fn begin_replica_tick(&mut self, key: EntityKey) -> Option<Pose> {
        let id = self.client.replicas.wire_of_key(key).map(EntityId::get)?;
        let (at, vel, yaw, pitch) = {
            let view = self.client.replica_store.view();
            let base = view.base(key)?;
            (base.position(), base.velocity, base.yaw, base.pitch)
        };
        let pose = self.client.replicas.live_pose_mut(key)?;
        (pose.old_pos, pose.old_yaw, pose.old_pitch) = (at, yaw, pitch);
        Some(Pose { id, at, vel })
    }

    fn begin_ticks(&mut self, keys: Vec<EntityKey>) -> Vec<(EntityKey, Pose)> {
        keys.into_iter()
            .filter_map(|key| self.begin_replica_tick(key).map(|pose| (key, pose)))
            .collect()
    }

    /// A copy of the replica's own random, drawn from while the world views borrow the game and stored back after.
    fn replica_random(&mut self, key: EntityKey) -> Option<EntityRandom> {
        self.client.replica_store.random_mut(key).map(|r| r.clone())
    }

    fn store_replica_random(&mut self, key: EntityKey, random: EntityRandom) {
        if let Some(slot) = self.client.replica_store.random_mut(key) {
            *slot = random;
        }
    }

    fn commit_flights(&mut self, flights: impl IntoIterator<Item = Flight>) {
        let mut edit = self.client.replica_store.edit();
        for flight in flights {
            if let Some(live) = flight.live {
                self.client.replicas.set_live_pose(flight.key, live);
            }
            let _ = edit.set_position(ClientOccupant(flight.key), flight.at);
            if let Some((mut actor, _)) = edit.turn_view(flight.key) {
                actor.set_velocity(flight.vel);
                if let Some([yaw, pitch]) = flight.rotation {
                    actor.set_rotation(yaw, pitch);
                }
                if let Some(fire) = flight.fire_ticks {
                    actor.set_fire_ticks(fire);
                }
            }
        }
    }

    fn set_replica_velocity(&mut self, key: EntityKey, velocity: Vec3) {
        let mut edit = self.client.replica_store.edit();
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(velocity);
        }
    }

    fn set_replica_rotation(&mut self, key: EntityKey, yaw: f32, pitch: f32) {
        let mut edit = self.client.replica_store.edit();
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_rotation(yaw, pitch);
        }
    }

    /// Runs `work` with one family's column taken out of the level, then puts it back with whatever spawned meanwhile.
    fn with_column_taken<T, R>(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        column: fn(&mut LevelBodies) -> &mut SlotColumn<T>,
        work: impl FnOnce(&mut Self, &mut crate::game::ClientTurn, &mut SlotColumn<T>) -> R,
    ) -> R {
        let mut taken = std::mem::take(column(&mut lp.common.lv.bodies));
        let out = work(self, lp, &mut taken);
        let mut spawned = std::mem::replace(column(&mut lp.common.lv.bodies), taken);
        for key in column_keys(&spawned) {
            if let Some(body) = spawned.remove(key) {
                column(&mut lp.common.lv.bodies).insert(key, body);
            }
        }
        out
    }

    /// Retires the previous occupant of `id` when its body lives in one of `families`, a mod thrown projectile by its projectile body.
    fn retire_replica_in(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        families: &[Family],
    ) -> bool {
        let Some(key) = self.projectile_key(id) else {
            return false;
        };
        let held = self
            .client
            .replica_store
            .view()
            .base(key)
            .and_then(|base| kind_spec(base.kind))
            .is_some_and(|spec| families.contains(&spec.family))
            || (families.contains(&Family::Projectile)
                && lp.common.lv.bodies.projectiles.contains(key));
        held && self.retire_replica(lp, id as i32)
    }

    fn projectile_positions<'a>(
        &'a self,
        lp: &'a crate::game::ClientTurn,
    ) -> impl Iterator<Item = (&'a Projectile, Vec3)> + 'a {
        lp.common
            .lv
            .bodies
            .projectiles
            .iter()
            .filter_map(move |(key, p)| Some((p, self.replica_at(key)?)))
    }

    /// `ProjectileUtil.getHitResultOnMoveVector`'s candidates on a client: the replica mobs and the local player.
    fn projectile_targets(&self, lp: &crate::game::ClientTurn) -> Vec<(Who, Aabb)> {
        let view = self.client.replica_store.view();
        let mut targets: Vec<(Who, Aabb)> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter(|(key, _)| {
                sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, *key)
                    .is_some_and(|synced| synced.alive())
            })
            .filter_map(|(key, m)| {
                let id = self.client.replicas.wire_of_key(key).map(EntityId::get)?;
                Some((Who::Mob(id), m.bounds_at(view.base(key)?.position())))
            })
            .collect();
        if let Some(p) = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|p| !p.health.dead_or_dying() && !self.common.spectator(&lp.common))
        {
            let half = f64::from(p.dimensions.width) / 2.0;
            targets.push((
                Who::Player,
                Aabb::new(
                    Vec3::new(p.position.x - half, p.position.y, p.position.z - half),
                    Vec3::new(
                        p.position.x + half,
                        p.position.y + f64::from(p.dimensions.height),
                        p.position.z + half,
                    ),
                ),
            ));
        }
        targets
    }

    /// `FireworkRocketEntity.tick` for a rocket attached to another player: a glide's boost of that player's replica velocity, and the rocket at the hand with that motion.
    fn follow_other_player(
        &mut self,
        lp: &crate::game::ClientTurn,
        target: u32,
    ) -> Option<(Vec3, Vec3)> {
        let key = self.projectile_key(target)?;
        let m = lp.common.lv.bodies.mobs.get(key)?;
        let synced = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)?;
        let (at, velocity, yaw, pitch) = {
            let base = self.client.replica_store.view().base(key)?;
            (base.position(), base.velocity, base.yaw, base.pitch)
        };
        if !synced.fall_flying() {
            return Some((at, velocity));
        }
        let look = sunrise_world::view_direction::view_vector(pitch, yaw);
        let boosted = Vec3::new(
            velocity.x + look.x * 0.1 + (look.x * 1.5 - velocity.x) * 0.5,
            velocity.y + look.y * 0.1 + (look.y * 1.5 - velocity.y) * 0.5,
            velocity.z + look.z * 0.1 + (look.z * 1.5 - velocity.z) * 0.5,
        );
        let is_rocket = |slot| {
            m.extra
                .slot_stack(slot)
                .is_some_and(|s| &*s.item == "minecraft:firework_rocket")
        };
        let offhand_only = is_rocket(OFFHAND) && !is_rocket(MAINHAND);
        let arm = if offhand_only == synced.main_hand_left() {
            80.0
        } else {
            -80.0
        };
        let side = sunrise_world::view_direction::view_vector(0.0, m.head_yaw + arm);
        self.set_replica_velocity(key, boosted);
        Some((
            at.add_vector(Vec3::new(side.x * 0.5, side.y * 0.5, side.z * 0.5)),
            boosted,
        ))
    }

    /// `Arrow.handleEntityEvent(0)`: a tipped arrow stuck for 600 ticks bursts into twenty particles in its colour.
    pub(in crate::game::client_side) fn remote_arrow_puff(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        let Some((key, at)) = self
            .projectile_key(id)
            .and_then(|key| Some((key, self.replica_at(key)?)))
        else {
            return;
        };
        let color = lp
            .common
            .lv
            .bodies
            .projectiles
            .get_mut(key)
            .and_then(|p| p.arrow.as_mut())
            .map(|a| std::mem::replace(&mut a.effect_color, -1));
        let Some(color) = color else {
            return;
        };
        self.arrow_makeparticle(at, color, 20);
    }

    /// Clears any prior projectile under `packet.id` and spawns the new remote projectile.
    pub fn spawn_remote_projectile(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        kind: &str,
        packet: &sunrise_protocol::packets::play::AddEntity,
        rotation: (f32, f32),
    ) -> bool {
        self.remove_remote_projectile(lp, packet.id as u32);
        let placed = self.place_remote_projectile(lp, Slot::Fresh, kind, packet, rotation);
        placed != Placement::NotFamily
    }

    /// `handleSetEntityData` for these types: what changes how they look.
    pub fn remote_projectile_data(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        values: &[(u8, i32, Value)],
    ) {
        let id = id as u32;
        self.remote_hook_data(lp, id, values);
        if let Some(at) = self
            .client
            .remote_clouds
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.at)
        {
            // AreaEffectCloud.DATA_RADIUS, DATA_WAITING and DATA_PARTICLE.
            for (index, _, value) in values {
                let particle = match value {
                    Value::Particle(p) if *index == AreaEffectCloudC::DATA_PARTICLE.index() => {
                        self.received_particle(lp, p, at)
                    }
                    _ => None,
                };
                let Some(c) = self.client.remote_clouds.iter_mut().find(|c| c.id == id) else {
                    return;
                };
                match value {
                    Value::Float(r) if *index == AreaEffectCloudC::DATA_RADIUS.index() => {
                        c.radius = *r;
                    }
                    Value::Bool(w) if *index == AreaEffectCloudC::DATA_WAITING.index() => {
                        c.waiting = *w;
                    }
                    Value::Particle(_) if *index == AreaEffectCloudC::DATA_PARTICLE.index() => {
                        if let Some(particle) = particle {
                            c.particle = particle;
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        let key = self.projectile_key(id);
        if let Some(key) = key.filter(|&key| lp.common.lv.bodies.rockets.contains(key)) {
            for (index, _, value) in values {
                let Some(r) = lp.common.lv.bodies.rockets.get_mut(key) else {
                    break;
                };
                match value {
                    // Entity.DATA_SILENT: suppresses client burst blast and twinkle sounds.
                    Value::Bool(silent) if *index == EntityC::DATA_SILENT.index() => {
                        r.silent = *silent;
                    }
                    // FireworkRocketEntity.DATA_ID_FIREWORKS_ITEM: its explosions for `createFireworks`.
                    Value::Item(stack)
                        if *index == FireworkRocketEntityC::DATA_ID_FIREWORKS_ITEM.index() =>
                    {
                        if let Some(stack) = self.to_stack(stack) {
                            let (_, explosions) = fireworks_of(&stack);
                            r.explosions = explosions.into();
                            r.item = stack.into();
                        }
                    }
                    // DATA_ATTACHED_TO_TARGET (OptionalInt: the id plus 1).
                    Value::Id(v)
                        if *index == FireworkRocketEntityC::DATA_ATTACHED_TO_TARGET.index() =>
                    {
                        r.attached_to = (*v != 0).then(|| v.wrapping_sub(1) as u32);
                    }
                    // DATA_SHOT_AT_ANGLE.
                    Value::Bool(a)
                        if *index == FireworkRocketEntityC::DATA_SHOT_AT_ANGLE.index() =>
                    {
                        r.angled = *a;
                    }
                    _ => {}
                }
            }
        }
        let Some(key) = key else {
            return;
        };
        // Fireball / ThrowableItemProjectile DATA_ITEM_STACK; wire None is an explicit empty stack.
        if let Some(wire) = values.iter().find_map(|(index, _, value)| match value {
            Value::Item(stack)
                if *index == ThrowableItemProjectileC::DATA_ITEM_STACK.index()
                    || *index == FireballC::DATA_ITEM_STACK.index() =>
            {
                Some(stack)
            }
            _ => None,
        }) && let Some(stack) = match wire {
            None => Some(ItemStack::new("minecraft:air", 0)),
            Some(_) => self.to_stack(wire),
        } {
            let projectiles = &mut lp.common.lv.bodies.projectiles;
            if let Some(p) = projectiles
                .get_mut(key)
                .filter(|p| matches!(p.kind, ProjectileKind::Potion(..)))
            {
                p.set_thrown_item(Some(stack));
            } else {
                remote_projectile_item(projectiles, key, stack);
            }
        }
        for (index, _, value) in values {
            let bodies = &mut lp.common.lv.bodies;
            if let Some(t) = bodies.tnts.get_mut(key) {
                // PrimedTnt.DATA_FUSE_ID and DATA_BLOCK_STATE_ID.
                match value {
                    Value::Bool(no_gravity) if *index == EntityC::DATA_NO_GRAVITY.index() => {
                        t.no_gravity = *no_gravity;
                    }
                    Value::Int(fuse) if *index == PrimedTntC::DATA_FUSE_ID.index() => {
                        t.fuse = *fuse;
                    }
                    Value::Id(raw) if *index == PrimedTntC::DATA_BLOCK_STATE_ID.index() => {
                        t.block_state = tnt_block_state(
                            BlockStateId(*raw as u32),
                            self.common.pack.assets.registry,
                        );
                    }
                    _ => {}
                }
            } else if let Some(f) = bodies.falling.get_mut(key) {
                // FallingBlockEntity.DATA_START_POS (the model's seed).
                match value {
                    Value::Bool(no_gravity) if *index == EntityC::DATA_NO_GRAVITY.index() => {
                        f.no_gravity = *no_gravity;
                    }
                    Value::Pos(p) if *index == FallingBlockEntityC::DATA_START_POS.index() => {
                        f.start_pos = BlockPos::new(p[0], p[1], p[2]);
                    }
                    _ => {}
                }
            } else if let Some(c) = bodies.crystals.get_mut(key) {
                // EndCrystal.DATA_BEAM_TARGET and DATA_SHOW_BOTTOM.
                match value {
                    Value::OptPos(beam) if *index == EndCrystalC::DATA_BEAM_TARGET.index() => {
                        c.beam = *beam;
                    }
                    Value::Bool(show) if *index == EndCrystalC::DATA_SHOW_BOTTOM.index() => {
                        c.show_bottom = *show;
                    }
                    _ => {}
                }
            } else if let Some(t) = bodies.tridents.get_mut(key) {
                // AbstractArrow.ID_FLAGS, IN_GROUND, and ThrownTrident.ID_LOYALTY.
                match value {
                    Value::Bool(no_gravity) if *index == EntityC::DATA_NO_GRAVITY.index() => {
                        t.no_gravity = *no_gravity;
                    }
                    Value::Byte(flags) if *index == AbstractArrowC::ID_FLAGS.index() => {
                        t.critical = flags & 1 != 0;
                        t.no_physics = flags & 2 != 0;
                    }
                    Value::Bool(in_ground) if *index == AbstractArrowC::IN_GROUND.index() => {
                        t.in_ground = *in_ground;
                    }
                    Value::Byte(loyalty) if *index == ThrownTridentC::ID_LOYALTY.index() => {
                        t.loyalty = u32::from(*loyalty as u8);
                    }
                    _ => {}
                }
            } else if let Some(e) = bodies.eyes.get_mut(key) {
                // EyeOfEnder.DATA_ITEM_STACK: the item it is drawn as.
                if let Value::Item(stack) = value
                    && *index == EyeOfEnderC::DATA_ITEM_STACK.index()
                    && let Some(stack) = self.to_stack(stack)
                {
                    e.item = stack.into();
                }
            } else if let Some(p) = bodies.projectiles.get_mut(key) {
                match (&mut p.kind, value) {
                    // Entity.DATA_SHARED_FLAGS_ID's FLAG_ONFIRE: the flag goes off when the server's fire is out.
                    (_, Value::Byte(flags)) if *index == EntityC::DATA_SHARED_FLAGS_ID.index() => {
                        if let Some(a) = p.arrow.as_mut() {
                            a.synced_fire = flags & 1 != 0;
                        } else {
                            p.synced_fire = flags & 1 != 0;
                        }
                    }
                    (_, Value::Int(air_supply))
                        if *index == EntityC::DATA_AIR_SUPPLY_ID.index() =>
                    {
                        p.air_supply = *air_supply;
                    }
                    // AbstractArrow.ID_FLAGS (critical) and IN_GROUND.
                    (
                        ProjectileKind::Arrow { critical, .. }
                        | ProjectileKind::SpectralArrow { critical, .. },
                        Value::Byte(flags),
                    ) if *index == AbstractArrowC::ID_FLAGS.index() => {
                        *critical = flags & 1 != 0;
                        if let Some(a) = p.arrow.as_mut() {
                            a.no_physics = flags & 2 != 0;
                        }
                    }
                    (_, Value::Bool(no_gravity)) if *index == EntityC::DATA_NO_GRAVITY.index() => {
                        p.no_gravity = *no_gravity;
                    }
                    (
                        ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. },
                        Value::Bool(in_ground),
                    ) if *index == AbstractArrowC::IN_GROUND.index() => {
                        // AbstractArrow.onSyncedDataUpdated: IN_GROUND turning true after the first tick starts the shake.
                        if *in_ground
                            && !p.stuck
                            && p.age > 0
                            && let Some(a) = p.arrow.as_mut()
                            && a.shake <= 0
                        {
                            a.shake = 7;
                        }
                        p.stuck = *in_ground;
                        if let Some(a) = p.arrow.as_mut() {
                            a.in_ground = *in_ground;
                        }
                    }
                    // Arrow.ID_EFFECT_COLOR.
                    (
                        ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. },
                        Value::Int(color),
                    ) if *index == ArrowC::ID_EFFECT_COLOR.index() => {
                        if let Some(a) = p.arrow.as_mut() {
                            a.effect_color = *color;
                        }
                    }
                    // WitherSkull.DATA_DANGEROUS.
                    (ProjectileKind::WitherSkull { dangerous }, Value::Bool(d))
                        if *index == WitherSkullC::DATA_DANGEROUS.index() =>
                    {
                        *dangerous = *d;
                    }
                    _ => {}
                }
            }
        }
    }

    /// A move's rotation for a projectile or trident.
    pub(in crate::game) fn turn_remote_projectile(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        rotation: Option<(f32, f32)>,
    ) {
        let (id, Some((yaw, pitch))) = (id as u32, rotation) else {
            return;
        };
        let Some(key) = self.projectile_key(id) else {
            return;
        };
        let bodies = &mut lp.common.lv.bodies;
        if let Some(p) = bodies.projectiles.get_mut(key) {
            (p.yaw, p.pitch) = (yaw, pitch);
        } else if let Some(t) = bodies.tridents.get_mut(key) {
            (t.yaw, t.pitch) = (yaw, pitch);
        } else {
            return;
        }
        self.set_replica_rotation(key, yaw, pitch);
    }

    /// What a Loyalty trident reads off its owner: this game's player or a mob the server sent.
    pub(in crate::game::client_side) fn remote_return_owner(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> Option<crate::game::client_side::trident_client::ReturnOwner> {
        use crate::game::client_side::trident_client::ReturnOwner;
        if self.remote_player_id() == Some(id) {
            let player = lp.common.pl.player.as_ref()?;
            let eye = self.common.eye_position(&lp.common)?;
            return Some(ReturnOwner {
                eye: Vec3::new(eye[0], eye[1], eye[2]),
                alive: player.health.health() > 0.0,
                is_player: true,
                width: player.dimensions.width,
            });
        }
        let key = self.projectile_key(id)?;
        let m = lp.common.lv.bodies.mobs.get(key)?;
        let synced = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)?;
        let at = self.replica_at(key)?;
        Some(ReturnOwner {
            eye: Vec3::new(at.x, at.y + m.eye_height(), at.z),
            alive: synced.alive(),
            is_player: false,
            width: m.width(),
        })
    }

    /// This client's own player's entity id on the server.
    pub(in crate::game::client_side) fn remote_player_id(&self) -> Option<u32> {
        self.client.remote.as_ref().map(|r| r.entity_id as u32)
    }

    /// `FireworkRocketEntity.tick` for the rockets attached to this client's own player, once the player has moved.
    pub(in crate::game) fn tick_own_rockets(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(me) = self.remote_player_id() else {
            return;
        };
        if !self.common.clock.runs_normally() || lp.common.pl.player.is_none() {
            return;
        }
        let attached: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .rockets
            .iter()
            .filter(|(_, r)| r.attached_to == Some(me))
            .map(|(key, _)| key)
            .collect();
        if attached.is_empty() {
            return;
        }
        for (key, pose) in self.begin_ticks(attached) {
            let (mut at, mut vel) = (pose.at, pose.vel);
            self.follow_own_player(lp, &mut at, &mut vel);
            self.pick_section_move(pose.id, at.components());
            self.commit_flights([Flight {
                key,
                id: pose.id,
                at,
                vel,
                rotation: None,
                live: None,
                fire_ticks: None,
            }]);
            self.rocket_spark(lp, key);
        }
    }

    /// One tick of interpolation, as `tick_remote_objects`.
    pub fn tick_remote_projectiles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mut step: impl FnMut(u32, Vec3) -> Vec3,
    ) {
        self.tick_remote_fangs(lp);
        self.tick_remote_tnts(lp);
        self.tick_remote_falling(lp);
        let mut round = self.native_tick_round(lp);
        let bubbles = self.projectile_bubbles(lp);
        let mut arrow_events = Vec::new();
        if round.told_listening() {
            self.tick_remote_projectiles_told(lp, &mut round, &mut arrow_events);
        } else {
            self.tick_remote_projectiles_fast(lp, &mut arrow_events);
        }
        for (at, event) in arrow_events {
            self.client_arrow_event(lp, at, event);
        }
        self.arrow_effect_particles(lp);
        let trails: Vec<Vec3> = self
            .projectile_positions(lp)
            .filter(|(p, _)| has_smoke_trail(&p.kind))
            .map(|(_, at)| at)
            .collect();
        self.smoke_trails(trails);
        self.dragon_breath_trails(lp);
        self.shulker_bullet_trails(lp);
        self.throwable_bubbles(bubbles);
        self.tick_remote_rockets(lp);
        self.tick_remote_crystals(lp, &mut step);
        self.tick_remote_hooks(lp);
        self.tick_remote_eyes(lp);
        self.tick_remote_clouds(lp);
    }

    /// `PrimedTnt.tick` on a client: it falls, bounces and burns its fuse down, and a client discards it at zero; only the server explodes it.
    fn tick_remote_tnts(&mut self, lp: &mut crate::game::ClientTurn) {
        let keys = column_keys(&lp.common.lv.bodies.tnts);
        let poses = self.begin_ticks(keys);
        let mut flights = Vec::with_capacity(poses.len());
        let mut expired: Vec<(EntityKey, u32)> = Vec::new();
        self.with_column_taken(
            lp,
            |bodies| &mut bodies.tnts,
            |game, lp, tnts| {
                let entities = game.entity_collisions(lp, Mover::Passive);
                let (world, collision, assets, facts, fluids, border, blocks) = (
                    &lp.common.lv.world,
                    game.common.collision,
                    &game.common.pack.assets,
                    game.common.res.facts(),
                    &game.common.res.motion().fluids,
                    Some(lp.common.lv.border.geometry()),
                    Some(&game.common.res.motion().blocks),
                );
                let side_server = game.client_side_meta(&lp.common, &lp.pl);
                let side = client_game_side!(lp; game, side_server);
                for (key, pose) in poses {
                    let Some(t) = tnts.get_mut(key) else {
                        continue;
                    };
                    let (mut at, mut vel) = (pose.at, pose.vel);
                    let area = t
                        .bounds_at(at)
                        .expand_towards(vel)
                        .inflate(Vec3::new(1.0, 1.0, 1.0));
                    let near: Vec<Aabb> = entities
                        .iter()
                        .copied()
                        .filter(|solid| solid.intersects(area))
                        .collect();
                    let _ = t.tick_among(
                        (pose.id, &mut at, &mut vel),
                        world,
                        collision,
                        assets,
                        facts,
                        fluids,
                        &game.common.loop_context,
                        border,
                        blocks,
                        Some(&side),
                        &near,
                    );
                    let mut retire = ClientRetire::default();
                    if t.fuse <= 0 {
                        retire.retire(RetireReason::Discarded);
                    }
                    if retire.is_retired() {
                        expired.push((key, pose.id));
                    }
                    flights.push(Flight {
                        key,
                        id: pose.id,
                        at,
                        vel,
                        rotation: None,
                        live: None,
                        fire_ticks: None,
                    });
                }
            },
        );
        for flight in &flights {
            if !expired.iter().any(|&(key, _)| key == flight.key) {
                self.pick_section_move(flight.id, flight.at.components());
            }
        }
        self.commit_flights(flights);
        for (_, id) in expired {
            self.retire_replica(lp, id as i32);
            self.client.client_pick.sections.get_mut().remove(id);
        }
        // PrimedTnt.tick: while the fuse is lit, a client adds one SMOKE particle at (x, y + 0.5, z).
        let smoking: Vec<Vec3> = column_keys(&lp.common.lv.bodies.tnts)
            .into_iter()
            .filter_map(|key| self.replica_at(key))
            .collect();
        let smoke = ParticleOptions::simple(ParticleType::Smoke);
        for p in smoking {
            self.client
                .particles
                .0
                .add(&smoke, [p.x, p.y + 0.5, p.z], [0.0; 3]);
        }
    }

    /// Clients simulate motion and drag; only the server places/removes the landing block.
    fn tick_remote_falling(&mut self, lp: &mut crate::game::ClientTurn) {
        let keys = column_keys(&lp.common.lv.bodies.falling);
        let poses = self.begin_ticks(keys);
        self.with_column_taken(
            lp,
            |bodies| &mut bodies.falling,
            |game, lp, falling| {
                for (key, pose) in poses {
                    let Some(f) = falling.get_mut(key) else {
                        continue;
                    };
                    game.commit_flights([Flight {
                        key,
                        id: pose.id,
                        at: pose.at,
                        vel: pose.vel,
                        rotation: None,
                        live: None,
                        fire_ticks: None,
                    }]);
                    if game
                        .client_fall_step(lp, key, f)
                        .is_ok_and(|retired| retired)
                    {
                        falling.remove(key);
                        continue;
                    }
                    if let Some(at) = game.replica_at(key) {
                        game.pick_section_move(pose.id, at.components());
                    }
                }
            },
        );
    }

    fn projectile_bubbles(&self, lp: &crate::game::ClientTurn) -> Vec<([f64; 3], [f64; 3])> {
        let view = self.client.replica_store.view();
        lp.common
            .lv
            .bodies
            .projectiles
            .iter()
            .filter_map(|(key, p)| {
                let base = view.base(key)?;
                p.water_bubbles(base.position(), base.velocity)
            })
            .collect()
    }

    fn fly_projectile(
        &self,
        key: EntityKey,
        pose: Pose,
        p: &mut Projectile,
        random: &mut EntityRandom,
        arrow_scene: &sunrise_sim::entities::arrows::ArrowScene<'_, '_>,
        world: &impl ProjectileWorld,
        arrow_events: &mut Vec<(Vec3, sunrise_sim::entities::arrows::ArrowEvent)>,
    ) -> (Flight, bool) {
        let (mut at, mut vel) = (pose.at, pose.vel);
        let body = ArrowBody {
            id: pose.id,
            pos: &mut at,
            vel: &mut vel,
            random,
        };
        let discarded = remote_projectile_step(p, body, arrow_scene, world, arrow_events);
        self.pick_section_move(pose.id, at.components());
        let flight = Flight {
            key,
            id: pose.id,
            at,
            vel,
            rotation: Some([p.yaw, p.pitch]),
            live: None,
            fire_ticks: None,
        };
        (flight, discarded)
    }

    fn fly_trident(
        &self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
        pose: Pose,
        t: &mut ThrownTrident,
        scene: &sunrise_sim::entities::arrows::ArrowScene<'_, '_>,
        world: &impl ProjectileWorld,
        events: &mut Vec<(Vec3, sunrise_sim::entities::arrows::ArrowEvent)>,
    ) -> Option<(Flight, bool)> {
        let (mut at, mut vel) = (pose.at, pose.vel);
        let mut live = self.client.replicas.live_pose(key)?.clone();
        if let Some(base) = self.client.replica_store.view().base(key) {
            t.fire_ticks = base.fire_ticks;
        }
        let owner = self.remote_return_owner(lp, t.owner);
        let discarded = crate::game::client_side::trident_client::remote_tick(
            t,
            &mut live,
            (&mut at, &mut vel),
            scene,
            world,
            owner,
            events,
        );
        self.pick_section_move(pose.id, at.components());
        let flight = Flight {
            key,
            id: pose.id,
            at,
            vel,
            rotation: Some([t.yaw, t.pitch]),
            live: Some(live),
            fire_ticks: Some(t.fire_ticks),
        };
        Some((flight, discarded))
    }

    /// Projectiles tick on the client too and fly on between the tracker's updates; no hook is told.
    fn tick_remote_projectiles_fast(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        arrow_events: &mut Vec<(Vec3, sunrise_sim::entities::arrows::ArrowEvent)>,
    ) {
        let keys = column_keys(&lp.common.lv.bodies.projectiles);
        let projectile_poses = self.begin_ticks(keys);
        let mut drawn: Vec<(EntityKey, Pose, EntityRandom)> = projectile_poses
            .into_iter()
            .filter_map(|(key, pose)| Some((key, pose, self.replica_random(key)?)))
            .collect();
        let keys = column_keys(&lp.common.lv.bodies.tridents);
        let trident_poses = self.begin_ticks(keys);
        let mut flights = Vec::with_capacity(drawn.len() + trident_poses.len());
        let mut randoms = Vec::with_capacity(drawn.len());
        let mut discarded = Vec::new();
        let targets = self.projectile_targets(lp);
        self.with_column_taken(
            lp,
            |bodies| &mut bodies.projectiles,
            |game, lp, projectiles| {
                game.with_column_taken(
                    lp,
                    |bodies| &mut bodies.tridents,
                    |game, lp, tridents| {
                        let rain = game.arrow_rain(lp);
                        let arrow_scene = game.client_arrow_scene(lp, &rain);
                        let side = game.client_mob_side(lp);
                        let actors = crate::game::client_side::scoreboard_client::ClientActors::new(
                            &game.client,
                            &lp.common.lv,
                        );
                        let w = game.client_mob_world_base(lp, &[], &side, &actors);
                        let world = super::creatures::ProjWorld {
                            w: &w,
                            targets: &targets,
                            border: Some(lp.common.lv.border.bounds()),
                        };
                        for (key, pose, mut random) in drawn.drain(..) {
                            if let Some(p) = projectiles.get_mut(key) {
                                let (flight, gone) = game.fly_projectile(
                                    key,
                                    pose,
                                    p,
                                    &mut random,
                                    &arrow_scene,
                                    &world,
                                    arrow_events,
                                );
                                flights.push(flight);
                                if gone {
                                    discarded.push(pose.id);
                                }
                            }
                            randoms.push((key, random));
                        }
                        for (key, pose) in trident_poses {
                            if let Some(t) = tridents.get_mut(key)
                                && let Some((flight, gone)) = game.fly_trident(
                                    lp,
                                    key,
                                    pose,
                                    t,
                                    &arrow_scene,
                                    &world,
                                    arrow_events,
                                )
                            {
                                flights.push(flight);
                                if gone {
                                    discarded.push(pose.id);
                                }
                            }
                        }
                    },
                );
            },
        );
        let visited: Vec<u32> = flights.iter().map(|flight| flight.id).collect();
        self.commit_flights(flights);
        for (key, random) in randoms {
            self.store_replica_random(key, random);
        }
        for id in visited {
            self.count_client_tick(id);
        }
        for id in discarded {
            self.retire_replica(lp, id as i32);
            self.client.client_pick.sections.get_mut().remove(id);
        }
    }

    pub fn remove_remote_projectile(&mut self, lp: &mut crate::game::ClientTurn, id: u32) {
        self.retire_replica_in(lp, id, HEAVY_FAMILIES);
        self.remove_remote_small_projectiles(lp, id);
    }

    pub(in crate::game::client_side) fn remove_remote_small_projectiles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        self.retire_replica_in(lp, id, SMALL_FAMILIES);
        self.client.remote_clouds.retain(|c| c.id != id);
        self.remove_remote_hook(lp, id);
    }

    /// Every one a server sent (a new connection, level or dimension).
    pub fn clear_remote_projectiles(&mut self, lp: &mut crate::game::ClientTurn) {
        let bodies = &lp.common.lv.bodies;
        let held: Vec<(Family, EntityKey)> = [
            (Family::Fangs, column_keys(&bodies.fangs)),
            (Family::Tnt, column_keys(&bodies.tnts)),
            (Family::Falling, column_keys(&bodies.falling)),
            (Family::Projectile, column_keys(&bodies.projectiles)),
            (Family::Trident, column_keys(&bodies.tridents)),
            (Family::Rocket, column_keys(&bodies.rockets)),
            (Family::EyeOfEnder, column_keys(&bodies.eyes)),
            (Family::Crystal, column_keys(&bodies.crystals)),
            (Family::Dragon, column_keys(&bodies.dragons)),
        ]
        .into_iter()
        .flat_map(|(family, keys)| keys.into_iter().map(move |key| (family, key)))
        .collect();
        for (family, key) in held {
            match self.client.replicas.wire_of_key(key) {
                Some(wire) => {
                    self.retire_replica(lp, wire.get() as i32);
                }
                None => {
                    lp.common.lv.bodies.remove(family, key);
                }
            }
        }
        self.client.remote_clouds.clear();
        self.clear_remote_hooks(lp);
    }

    /// Their kind and place, for client `status` (including remote fishing hooks).
    pub(in crate::game) fn client_projectiles_status(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec<serde_json::Value> {
        let mut out = self.projectiles_status(lp);
        out.extend(self.hooks_status(lp));
        out
    }

    /// Subscribed path: each projectile and trident is bracketed by its own Pre and Post hooks, which run with every column in place.
    pub(in crate::game::client_side) fn tick_remote_projectiles_told(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        round: &mut TickRound,
        arrow_events: &mut Vec<(Vec3, sunrise_sim::entities::arrows::ArrowEvent)>,
    ) {
        for key in column_keys(&lp.common.lv.bodies.projectiles) {
            let Some(kind) = lp
                .common
                .lv
                .bodies
                .projectiles
                .get(key)
                .map(Projectile::entity_type)
            else {
                continue;
            };
            let Some(id) = self.client.replicas.wire_of_key(key).map(EntityId::get) else {
                continue;
            };
            if round.pre() {
                let mut ticks = true;
                told_visit(self, lp, id, |game, lp| {
                    ticks = game.native_tick_pre_one(lp, round, id, kind);
                    ticks
                });
                if !ticks || !lp.common.lv.bodies.projectiles.contains(key) {
                    continue;
                }
            } else {
                self.count_client_tick(id);
            }
            let mut discarded = false;
            if let Some((flight, gone)) = self.step_told_projectile(lp, key, arrow_events) {
                self.commit_flights([flight]);
                discarded = gone;
            }
            if round.post() {
                self.native_tick_post_one(lp, round, id, kind);
            }
            if discarded {
                self.retire_replica(lp, id as i32);
                self.client.client_pick.sections.get_mut().remove(id);
            }
        }
        for key in column_keys(&lp.common.lv.bodies.tridents) {
            if !lp.common.lv.bodies.tridents.contains(key) {
                continue;
            }
            let Some(id) = self.client.replicas.wire_of_key(key).map(EntityId::get) else {
                continue;
            };
            if round.pre() {
                let mut ticks = true;
                told_visit(self, lp, id, |game, lp| {
                    ticks = game.native_tick_pre_one(lp, round, id, TRIDENT);
                    ticks
                });
                if !ticks || !lp.common.lv.bodies.tridents.contains(key) {
                    continue;
                }
            } else {
                self.count_client_tick(id);
            }
            let mut discarded = false;
            if let Some((flight, gone)) = self.step_told_trident(lp, key, arrow_events) {
                self.commit_flights([flight]);
                discarded = gone;
            }
            if round.post() {
                self.native_tick_post_one(lp, round, id, TRIDENT);
            }
            if discarded {
                self.retire_replica(lp, id as i32);
                self.client.client_pick.sections.get_mut().remove(id);
            }
        }
    }

    fn step_told_projectile(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        arrow_events: &mut Vec<(Vec3, sunrise_sim::entities::arrows::ArrowEvent)>,
    ) -> Option<(Flight, bool)> {
        let pose = self.begin_replica_tick(key)?;
        let mut random = self.replica_random(key)?;
        let flight = self.with_column_taken(
            lp,
            |bodies| &mut bodies.projectiles,
            |game, lp, projectiles| {
                let p = projectiles.get_mut(key)?;
                let rain = game.arrow_rain(lp);
                let scene = game.client_arrow_scene(lp, &rain);
                let side = game.client_mob_side(lp);
                let actors = crate::game::client_side::scoreboard_client::ClientActors::new(
                    &game.client,
                    &lp.common.lv,
                );
                let targets = game.projectile_targets(lp);
                let w = game.client_mob_world_base(lp, &[], &side, &actors);
                let world = super::creatures::ProjWorld {
                    w: &w,
                    targets: &targets,
                    border: Some(lp.common.lv.border.bounds()),
                };
                Some(game.fly_projectile(key, pose, p, &mut random, &scene, &world, arrow_events))
            },
        );
        self.store_replica_random(key, random);
        flight
    }

    fn step_told_trident(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        arrow_events: &mut Vec<(Vec3, sunrise_sim::entities::arrows::ArrowEvent)>,
    ) -> Option<(Flight, bool)> {
        let pose = self.begin_replica_tick(key)?;
        self.with_column_taken(
            lp,
            |bodies| &mut bodies.tridents,
            |game, lp, tridents| {
                let t = tridents.get_mut(key)?;
                let rain = game.arrow_rain(lp);
                let scene = game.client_arrow_scene(lp, &rain);
                let side = game.client_mob_side(lp);
                let actors = crate::game::client_side::scoreboard_client::ClientActors::new(
                    &game.client,
                    &lp.common.lv,
                );
                let w = game.client_mob_world_base(lp, &[], &side, &actors);
                let world = super::creatures::ProjWorld {
                    w: &w,
                    targets: &[],
                    border: Some(lp.common.lv.border.bounds()),
                };
                game.fly_trident(lp, key, pose, t, &scene, &world, arrow_events)
            },
        )
    }

    /// `FireworkRocketEntity.tick`: a rocket attached to another entity follows it, and every rocket leaves its spark trail on a client.
    fn tick_remote_rockets(&mut self, lp: &mut crate::game::ClientTurn) {
        let me = self.remote_player_id();
        let keys = column_keys(&lp.common.lv.bodies.rockets);
        let poses = self.begin_ticks(keys);
        self.with_column_taken(
            lp,
            |bodies| &mut bodies.rockets,
            |game, lp, rockets| {
                for (key, pose) in poses {
                    let Some(r) = rockets.get_mut(key) else {
                        continue;
                    };
                    let (mut at, mut vel) = (pose.at, pose.vel);
                    let side_server = game.client_side_meta(&lp.common, &lp.pl);
                    r.remote_step(
                        pose.id,
                        &mut at,
                        &mut vel,
                        game.common
                            .body_motion(&lp.common, &client_game_side!(lp; game, side_server)),
                    );
                    let mut sparks = true;
                    if let Some(target) = r.attached_to {
                        if me == Some(target) {
                            sparks = false;
                        } else if let Some((to, motion)) = game.follow_other_player(lp, target) {
                            (at, vel) = (to, motion);
                        }
                    }
                    game.pick_section_move(pose.id, at.components());
                    game.commit_flights([Flight {
                        key,
                        id: pose.id,
                        at,
                        vel,
                        rotation: None,
                        live: None,
                        fire_ticks: None,
                    }]);
                    if sparks {
                        game.rocket_spark(lp, key);
                    }
                }
            },
        );
    }

    /// `ClientLevel.tickNonPassenger`'s `setOldPosAndRot`, then the interpolation step.
    fn tick_remote_crystals(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        step: &mut impl FnMut(u32, Vec3) -> Vec3,
    ) {
        for key in column_keys(&lp.common.lv.bodies.crystals) {
            let Some(pose) = self.begin_replica_tick(key) else {
                continue;
            };
            let Some(c) = lp.common.lv.bodies.crystals.get_mut(key) else {
                continue;
            };
            c.previous = pose.at;
            c.time += 1;
            let to = step(c.id, pose.at);
            c.position = to;
            self.commit_flights([Flight {
                key,
                id: pose.id,
                at: to,
                vel: pose.vel,
                rotation: None,
                live: None,
                fire_ticks: None,
            }]);
        }
    }
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `Arrow.tick` and `SpectralArrow.tick` on a client: tipped arrows shed entity-effect swirls, spectral ones sparkle.
    pub(in crate::game::client_side) fn arrow_effect_particles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let mut sparkles: Vec<Vec3> = Vec::new();
        let mut puffs: Vec<(Vec3, i32, u32)> = Vec::new();
        for (p, at) in self.projectile_positions(lp) {
            let Some(a) = p.arrow.as_ref().filter(|_| p.is_arrow()) else {
                continue;
            };
            if p.is_spectral_arrow() {
                if !p.stuck {
                    sparkles.push(at);
                }
                continue;
            }
            let count = match (p.stuck, a.in_ground_time % 5) {
                (true, 0) => 1,
                (true, _) => 0,
                (false, _) => 2,
            };
            puffs.push((at, a.effect_color, count));
        }
        let options = ParticleOptions::simple(ParticleType::Effect);
        for at in sparkles {
            self.client
                .particles
                .0
                .add(&options, [at.x, at.y, at.z], [0.0; 3]);
        }
        for (at, color, count) in puffs {
            self.arrow_makeparticle(at, color, count);
        }
    }
    /// `Arrow.makeParticle`: `count` entity-effect swirls in `color` (ARGB, -1 for none) inside the arrow's 0.5 box.
    pub(in crate::game::client_side) fn arrow_makeparticle(
        &mut self,
        at: Vec3,
        color: i32,
        count: u32,
    ) {
        // `EntityType.ARROW` is 0.5 x 0.5.
        const SIZE: f64 = 0.5;
        if color == -1 {
            return;
        }
        // ColorParticleOption.create(ENTITY_EFFECT, colour): ARGB as floats.
        let channel = |shift: u32| (color as u32 >> shift & 255) as f32 / 255.0;
        let options = ParticleOptions::colored(
            ParticleType::EntityEffect,
            [channel(16), channel(8), channel(0), channel(24)],
        );
        for _ in 0..count {
            // getRandomX(0.5), getRandomY, getRandomZ(0.5).
            let r = self.client.particles.0.random();
            let x = at.x + SIZE * (2.0 * r.next_double() - 1.0) * 0.5;
            let y = at.y + SIZE * r.next_double();
            let z = at.z + SIZE * (2.0 * r.next_double() - 1.0) * 0.5;
            self.client.particles.0.add(&options, [x, y, z], [0.0; 3]);
        }
    }
    /// `DragonFireball.getTrailParticle`: dragon breath at each fireball.
    pub(in crate::game) fn dragon_breath_trails(&mut self, lp: &mut crate::game::ClientTurn) {
        let trail = ParticleOptions::simple(ParticleType::DragonBreath);
        let at: Vec<Vec3> = self
            .projectile_positions(lp)
            .filter(|(p, _)| p.kind == ProjectileKind::DragonFireball)
            .map(|(_, at)| at)
            .collect();
        for p in at {
            self.client
                .particles
                .0
                .add(&trail, [p.x, p.y + 0.5, p.z], [0.0; 3]);
        }
    }
    /// `ShulkerBullet.tick` on a client: two `END_ROD` particles in its 0.3125 box.
    pub(in crate::game::client_side) fn shulker_bullet_trails(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let bullets: Vec<Vec3> = self
            .projectile_positions(lp)
            .filter(|(p, _)| matches!(p.kind, ProjectileKind::ShulkerBullet { .. }))
            .map(|(_, at)| at)
            .collect();
        let options = ParticleOptions::simple(ParticleType::EndRod);
        for at in bullets {
            for _ in 0..2 {
                let p = shulker_bullet_trail_at(at, self.client.particles.0.random());
                self.client.particles.0.add(&options, p, [0.0; 3]);
            }
        }
    }
    /// `AbstractHurtingProjectile.createParticleTrail`: one smoke puff half a block above each position.
    pub(in crate::game) fn smoke_trails(&mut self, at: impl IntoIterator<Item = Vec3>) {
        let smoke = ParticleOptions::simple(ParticleType::Smoke);
        for p in at {
            self.client
                .particles
                .0
                .add(&smoke, [p.x, p.y + 0.5, p.z], [0.0; 3]);
        }
    }
    fn finish_projectile_placement(
        &mut self,
        replica: ReplicaId,
        key: EntityKey,
        col: ReplicaColumn,
    ) -> bool {
        match self.client.replicas.finish_placement_for(replica, key, col) {
            Ok(()) => true,
            Err(err) => {
                log::warn!("Sunrise: remote projectile placement failed for {col:?}: {err}");
                false
            }
        }
    }
    /// `recreateFromPacket` for these types on `slot`'s replica; `NotFamily` when `kind` isn't one of them.
    pub(in crate::game::client_side) fn place_remote_projectile(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: Slot,
        kind: &str,
        packet: &sunrise_protocol::packets::play::AddEntity,
        rotation: (f32, f32),
    ) -> Placement {
        let id = packet.id as u32;
        let position = packet.position;
        let velocity = packet.velocity;
        let data = packet.data;
        let at = Vec3::new(position[0], position[1], position[2]);
        let velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        let (yaw, pitch) = rotation;
        match kind {
            "minecraft:evoker_fangs" => {
                let Some((replica, key)) = self.slot_replica(
                    lp,
                    slot,
                    id,
                    vt::EVOKER_FANGS,
                    at,
                    [yaw, 0.0],
                    fangs_bounds(at),
                ) else {
                    return Placement::Refused;
                };
                lp.common.lv.bodies.fangs.insert(key, Fangs::new(0, 0));
                if !self.finish_projectile_placement(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::Fangs),
                ) {
                    lp.common.lv.bodies.fangs.remove(key);
                    return Placement::Refused;
                }
            }
            "minecraft:tnt" => {
                let tnt = sunrise_gameplay_common::game::tnt_common::PrimedTnt {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    no_gravity: false,
                    previous: at,
                    fuse: 80,
                    ticks: 0,
                    ground: Default::default(),
                    fall_distance: 0.0,
                    stuck: Vec3::ZERO,
                    in_water: false,
                    owner: None,
                    guest: None,
                    power: 4.0,
                    used_portal: false,
                    block_state: None,
                };
                let Some((replica, key)) =
                    self.slot_replica(lp, slot, id, vt::TNT, at, [yaw, pitch], tnt.bounds_at(at))
                else {
                    return Placement::Refused;
                };
                lp.common.lv.bodies.tnts.insert(key, tnt);
                if !self.finish_projectile_placement(replica, key, ReplicaColumn::Body(Family::Tnt))
                {
                    lp.common.lv.bodies.tnts.remove(key);
                    return Placement::Refused;
                }
                self.set_replica_velocity(key, velocity);
            }
            // FallingBlockEntity.recreateFromPacket: the block state is the data.
            "minecraft:falling_block" => {
                let falling = FallingBlock {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    state: BlockStateId(data.max(0) as u32),
                    blocks_building: true,
                    start_pos: BlockPos::containing(at),
                    previous: at,
                    age: 0,
                    no_gravity: false,
                    portal: Default::default(),
                    drop_item: true,
                    fall_distance: 0.0,
                    ground: Default::default(),
                    fire_ticks: 0,
                    sync_delta: Default::default(),
                    stuck: Vec3::ZERO,
                    damage: Default::default(),
                    saved: None,
                };
                let bounds = sunrise_sim::falling_block::bounds(at);
                let Some((replica, key)) =
                    self.slot_replica(lp, slot, id, vt::FALLING_BLOCK, at, [0.0; 2], bounds)
                else {
                    return Placement::Refused;
                };
                lp.common.lv.bodies.falling.insert(key, falling);
                if !self.finish_projectile_placement(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::Falling),
                ) {
                    lp.common.lv.bodies.falling.remove(key);
                    return Placement::Refused;
                }
                self.set_replica_velocity(key, velocity);
            }
            "minecraft:trident" => {
                let mut t = ThrownTrident::remote(at, yaw, pitch);
                // Projectile.getAddEntityPacket: the owner's id is the data.
                t.owner = data as u32;
                let Some((replica, key)) = self.slot_replica(
                    lp,
                    slot,
                    id,
                    vt::TRIDENT,
                    at,
                    [yaw, pitch],
                    trident_bounds(at),
                ) else {
                    return Placement::Refused;
                };
                lp.common.lv.bodies.tridents.insert(key, t);
                if !self.finish_projectile_placement(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::Trident),
                ) {
                    lp.common.lv.bodies.tridents.remove(key);
                    return Placement::Refused;
                }
                self.set_replica_velocity(key, velocity);
            }
            "minecraft:firework_rocket" => {
                let rocket = Rocket::remote(at);
                let bounds = Rocket::bounds_at(at);
                let Some((replica, key)) =
                    self.slot_replica(lp, slot, id, vt::FIREWORK_ROCKET, at, [0.0; 2], bounds)
                else {
                    return Placement::Refused;
                };
                lp.common.lv.bodies.rockets.insert(key, rocket);
                if !self.finish_projectile_placement(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::Rocket),
                ) {
                    lp.common.lv.bodies.rockets.remove(key);
                    return Placement::Refused;
                }
                self.set_replica_velocity(key, velocity);
            }
            "minecraft:area_effect_cloud" => {
                let uuid = sunrise_sim::lan::playerdata::uuid_ints(packet.uuid);
                let Some((replica, key)) = self.constructing_slot_replica(
                    lp,
                    slot,
                    id,
                    uuid,
                    vt::AREA_EFFECT_CLOUD,
                    at,
                    [yaw, pitch],
                ) else {
                    return Placement::Refused;
                };
                self.client.remote_clouds.push(RemoteCloud {
                    id,
                    at: position,
                    radius: 3.0,
                    waiting: false,
                    particle: default_cloud_particle(),
                    random: sunrise_level::random_source::entity(),
                });
                if !self.finish_projectile_placement(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::Cloud),
                ) {
                    self.client.remote_clouds.pop();
                    return Placement::Refused;
                }
            }
            // EyeOfEnder's item stays the default ender eye until its DATA_ITEM_STACK arrives.
            "minecraft:eye_of_ender" => {
                let bounds = crate::game::client_side::end_client::eye_bounds(at);
                let Some((replica, key)) =
                    self.slot_replica(lp, slot, id, vt::EYE_OF_ENDER, at, [yaw, pitch], bounds)
                else {
                    return Placement::Refused;
                };
                lp.common.lv.bodies.eyes.insert(
                    key,
                    EyeOfEnder {
                        attachment_lifetime: Default::default(),
                        target: None,
                        life: 0,
                        survive: false,
                        item: ItemStack::new("minecraft:ender_eye", 1).into(),
                    },
                );
                if !self.finish_projectile_placement(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::EyeOfEnder),
                ) {
                    lp.common.lv.bodies.eyes.remove(key);
                    return Placement::Refused;
                }
                self.set_replica_velocity(key, velocity);
            }
            // FishingHook.recreateFromPacket: the owner's id is the data.
            "minecraft:fishing_bobber" => {
                let uuid = sunrise_sim::lan::playerdata::uuid_ints(packet.uuid);
                return self.place_remote_hook(lp, slot, id, uuid, at, velocity, data);
            }
            "minecraft:end_crystal" => {
                // EndCrystal's constructor starts `time` from its own random: under `SUNRISE_STILL` the position seeds it.
                let drawn = sunrise_sim::mobs::entity_random(id, at)
                    .next_int_bound(100_000)
                    .unwrap_or(0);
                let time = sunrise_gameplay_common::game::dragon_common::Crystal::start_time(
                    at,
                    drawn,
                    self.common.clock.still(),
                );
                let crystal =
                    sunrise_gameplay_common::game::dragon_common::Crystal::new(id, at, true, time);
                let bounds = crystal.bounds();
                let Some((replica, key)) =
                    self.slot_replica(lp, slot, id, vt::END_CRYSTAL, at, [0.0; 2], bounds)
                else {
                    return Placement::Refused;
                };
                lp.common.lv.bodies.crystals.insert(key, crystal);
                if !self.finish_projectile_placement(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::Crystal),
                ) {
                    lp.common.lv.bodies.crystals.remove(key);
                    return Placement::Refused;
                }
            }
            _ => {
                let custom_arrow = sunrise_sim::projectiles::arrow_type(kind);
                let Some(k) = thrown_item_kind(kind)
                    .or_else(|| projectile_kind(kind))
                    .or_else(|| {
                        custom_arrow.map(|arrow| ProjectileKind::Arrow {
                            base_damage: arrow.base_damage,
                            critical: false,
                            effect: None,
                        })
                    })
                else {
                    return Placement::NotFamily;
                };
                let is_llama_spit = k == ProjectileKind::LlamaSpit;
                // Projectile.getAddEntityPacket: the owner's id is the data; an arrow's own scene keeps none.
                let arrow = matches!(
                    k,
                    ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. }
                );
                let owner = (data > 0 && !arrow).then(|| {
                    if self.remote_player_id() == Some(data as u32) {
                        Who::Player
                    } else {
                        Who::Mob(data as u32)
                    }
                });
                let mut p = Projectile::new(k, at, owner);
                p.arrow_type = custom_arrow;
                p.yaw = yaw;
                p.pitch = pitch;
                if let Some(a) = p.arrow.as_mut()
                    && !p.stuck
                {
                    a.spawn_pos = Some(at);
                    a.spawn_velocity = Some(velocity);
                    a.spawn_rot = Some((p.pitch, p.yaw));
                }
                let bounds = p.bounds_at(at);
                let Some((replica, key)) =
                    self.slot_replica(lp, slot, id, p.type_key(), at, [yaw, pitch], bounds)
                else {
                    return Placement::Refused;
                };
                lp.common.lv.bodies.projectiles.insert(key, p);
                if !self.finish_projectile_placement(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::Projectile),
                ) {
                    lp.common.lv.bodies.projectiles.remove(key);
                    return Placement::Refused;
                }
                self.set_replica_velocity(key, velocity);
                if is_llama_spit {
                    self.client
                        .particles
                        .0
                        .llama_spit_burst(position, [velocity.x, velocity.y, velocity.z]);
                }
            }
        }
        Placement::Placed
    }
    pub(in crate::game::client_side) fn throwable_bubbles(
        &mut self,
        at: Vec<([f64; 3], [f64; 3])>,
    ) {
        let bubble = ParticleOptions::simple(ParticleType::Bubble);
        for (position, speed) in at {
            for _ in 0..4 {
                self.client.particles.0.add(&bubble, position, speed);
            }
        }
    }
    /// `AreaEffectCloud.clientTick` for each cloud a server tracks.
    pub(in crate::game::client_side) fn tick_remote_clouds(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let level = ParticleLevel::new(
            &lp.common.lv.world,
            self.common.res.facts(),
            self.common.collision,
        );
        for c in &mut self.client.remote_clouds {
            cloud_client_tick(
                &mut self.client.particles.0,
                &level,
                c.at,
                c.radius,
                c.waiting,
                &c.particle,
                &mut c.random,
            );
        }
    }
}

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;
    use sunrise_items::items::ItemStack;
    use sunrise_sim::mobs::Who;

    /// A world with nothing in it: the client tick of a projectile only needs the blocks around it.
    struct Empty;
    impl ProjectileWorld for Empty {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
    }

    /// An upward bubble column at (0, 100, 0) with water over it.
    struct Column;
    impl ProjectileWorld for Column {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
        fn bubble_column(&self, p: [i32; 3]) -> Option<(bool, bool)> {
            (p == [0, 100, 0]).then_some((false, false))
        }
    }

    /// `ShulkerBullet.tick` applies block effects on the client too: a bullet in a bubble column gets 0.06 up and its fall reset.
    #[test]
    fn a_client_shulker_bullet_in_a_bubble_column_is_pushed_up() {
        let mut pos = Vec3::new(0.5, 100.1, 0.5);
        let mut vel = Vec3::ZERO;
        let mut p = Projectile::new(
            ProjectileKind::ShulkerBullet {
                target: Some(Who::Player),
                dir: None,
                steps: 0,
                delta: [0.0; 3],
            },
            pos,
            None,
        );
        p.fall_distance = 5.0;
        remote_bullet_tick(&mut p, &mut pos, &mut vel, &Column);
        assert_eq!(vel, Vec3::new(0.0, 0.06, 0.0));
        assert_eq!(p.fall_distance, 0.0);
        assert!(p.bubble_surfaces.is_empty());
    }

    fn tick_remote(
        p: &mut Projectile,
        pos: &mut Vec3,
        vel: &mut Vec3,
        w: &impl ProjectileWorld,
    ) -> bool {
        let mut random = sunrise_core::random::LegacyRandom::new(1);
        remote_projectile_tick(p, pos, vel, w, &mut random)
    }

    /// A thrown item as a server's client tracks it: the spawn position and the motion the server gave it.
    fn thrown(kind: ProjectileKind) -> (Projectile, Vec3, Vec3) {
        let at = Vec3::new(0.0, 100.0, 0.0);
        (
            Projectile::new(kind, at, None),
            at,
            Vec3::new(1.5, 0.0, 0.0),
        )
    }

    fn key(slot: u32) -> EntityKey {
        EntityKey::from_parts(slot, 1)
    }

    /// The projectiles a server tracks, each under the key of its slot.
    fn tracked(rows: impl IntoIterator<Item = (u32, ProjectileKind)>) -> SlotColumn<Projectile> {
        let mut column = SlotColumn::new();
        for (slot, kind) in rows {
            column.insert(key(slot), thrown(kind).0);
        }
        column
    }

    #[test]
    fn a_shulker_bullet_trail_stays_inside_its_box() {
        let at = Vec3::new(10.0, 20.0, 30.0);
        let mut random = sunrise_core::random::LegacyRandom::new(1);
        for _ in 0..32 {
            let [x, y, z] = shulker_bullet_trail_at(at, &mut random);
            assert!((x - at.x).abs() <= 0.3125 * 0.5 + 1e-12, "{x}");
            assert!((0.0..0.3125 + 1e-12).contains(&(y - at.y)), "{y}");
            assert!((z - at.z).abs() <= 0.3125 * 0.5 + 1e-12, "{z}");
        }
    }

    /// A thrown egg, an ender pearl and a wind charge (#1762) fly on between the server's updates, as vanilla's no-op interpolation does.
    #[test]
    fn a_thrown_item_flies_on_between_the_server_updates() {
        for kind in [
            ProjectileKind::Egg,
            ProjectileKind::EnderPearl,
            ProjectileKind::WindCharge,
        ] {
            let (mut p, mut pos, mut vel) = thrown(kind);
            tick_remote(&mut p, &mut pos, &mut vel, &Empty);
            assert!(pos.x > 1.0, "the projectile did not fly on: {p:?}");
            // A second tick moves it further: it keeps flying, not a hop.
            let first = pos.x;
            tick_remote(&mut p, &mut pos, &mut vel, &Empty);
            assert!(pos.x > first, "the projectile stopped: {p:?}");
        }
    }

    #[test]
    fn a_thrown_item_falls_and_drags_like_a_throwable_projectile() {
        // ThrowableProjectile.tick: gravity 0.03, then the air drag 0.99F widened to a double.
        let drag = f64::from(0.99_f32);
        let (mut p, mut pos, mut vel) = thrown(ProjectileKind::Egg);
        tick_remote(&mut p, &mut pos, &mut vel, &Empty);
        assert!((vel.x - 1.5 * drag).abs() < 1e-9, "{p:?}");
        assert!((vel.y - (-0.03 * drag)).abs() < 1e-9, "{p:?}");
        // A wind charge keeps its speed (AbstractWindCharge: acceleration 0, inertia 1).
        let (mut p, mut pos, mut vel) = thrown(ProjectileKind::WindCharge);
        tick_remote(&mut p, &mut pos, &mut vel, &Empty);
        assert!((vel.x - 1.5).abs() < 1e-9, "{p:?}");
        assert!((vel.y - 0.0).abs() < 1e-9, "{p:?}");
    }

    #[test]
    fn a_power_packet_gives_a_fireball_the_power_its_next_tick_uses() {
        // ClientPacketListener.handleProjectilePowerPacket: the fireball in slot 12 gets the power the server sends.
        let mut column = tracked([(12, ProjectileKind::LargeFireball { power: 1 })]);
        remote_projectile_power(&mut column, key(12), 0.5);
        assert_eq!(column.get(key(12)).unwrap().acceleration, 0.5);
        // AbstractHurtingProjectile.applyInertia: (1.5 + 0.5) * (double) 0.95f.
        let (_, mut pos, mut vel) = thrown(ProjectileKind::LargeFireball { power: 1 });
        tick_remote(column.get_mut(key(12)).unwrap(), &mut pos, &mut vel, &Empty);
        assert_eq!(vel.x, 1.899_999_976_158_142);
    }

    #[test]
    fn a_power_packet_ignores_an_arrow_an_unknown_id_and_a_thrown_item() {
        // Vanilla's instanceof AbstractHurtingProjectile: an arrow and a thrown egg are none, and nothing is in slot 99.
        let mut column = tracked([
            (
                3,
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
            ),
            (4, ProjectileKind::Egg),
            (12, ProjectileKind::LargeFireball { power: 1 }),
        ]);
        remote_projectile_power(&mut column, key(3), 0.5);
        remote_projectile_power(&mut column, key(4), 0.5);
        remote_projectile_power(&mut column, key(99), 0.5);
        assert_eq!(
            column
                .iter()
                .map(|(_, p)| p.acceleration)
                .collect::<Vec<_>>(),
            [0.1; 3]
        );
    }

    #[test]
    fn a_guest_draws_a_fireball_as_the_item_the_server_sends() {
        // handleSetEntityData of Fireball.DATA_ITEM_STACK: the fire charge it defaults to until the server says otherwise.
        let mut column = tracked([
            (12, ProjectileKind::LargeFireball { power: 1 }),
            (13, ProjectileKind::SmallFireball),
            (14, ProjectileKind::Snowball),
        ]);
        remote_projectile_item(&mut column, key(12), ItemStack::new("minecraft:diamond", 4));
        assert_eq!(
            column
                .get(key(12))
                .unwrap()
                .item
                .as_ref()
                .map(|i| (&*i.item, i.count)),
            Some(("minecraft:diamond", 1)),
            "one of it, as `setItem` keeps"
        );
        // The default fire charge goes back when the server sends an empty stack.
        remote_projectile_item(&mut column, key(13), ItemStack::new("minecraft:air", 1));
        assert_eq!(
            column
                .get(key(13))
                .unwrap()
                .item
                .as_ref()
                .map(|i| (&*i.item, i.count)),
            Some(("minecraft:fire_charge", 1))
        );
        // A snowball is no `Fireball`, but a `ThrowableItemProjectile` with its own item (#6916).
        remote_projectile_item(&mut column, key(14), ItemStack::new("minecraft:diamond", 4));
        assert_eq!(column.get(key(14)).unwrap().item, None);
        assert_eq!(
            column.get(key(14)).unwrap().drawn_item(),
            Some(ItemStack::new("minecraft:diamond", 1))
        );
        remote_projectile_item(&mut column, key(14), ItemStack::new("minecraft:air", 0));
        assert_eq!(column.get(key(14)).unwrap().drawn_item(), None);
        assert_eq!(column.get(key(14)).unwrap().item_sprite(), None);
        remote_projectile_item(
            &mut column,
            key(14),
            ItemStack::new("minecraft:snowball", 1),
        );
        assert_eq!(column.get(key(14)).unwrap().drawn_item(), None);
        assert_eq!(
            column.get(key(14)).unwrap().item_sprite(),
            Some("item/snowball")
        );
    }
}

/// The visit of one entity told alone: a passenger counts before its Pre, a root once `pre` let it through.
#[cfg(feature = "client")]
pub(in crate::game::client_side) fn told_visit(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    id: u32,
    pre: impl FnOnce(&mut crate::game::ClientGame<'_>, &mut crate::game::ClientTurn) -> bool,
) {
    let passenger = game.client_passenger(id);
    if passenger {
        game.count_client_tick(id);
    }
    if pre(game, lp) && !passenger {
        game.count_client_tick(id);
    }
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::fireworks::FireworksGameExt1 as _;

use sunrise_gameplay_common::game::native_ticks::NativeTicksGameExt1 as _;

use sunrise_gameplay_common::game::remote::RemoteStatusGameExt1 as _;

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod nested_spawn_tests {
    use super::*;

    fn spawn(
        game: &mut crate::game::ClientGame<'_>,
        lp: &mut crate::game::ClientTurn,
        kind: &str,
        data: i32,
        id: u32,
    ) {
        assert!(game.spawn_remote_projectile(
            lp,
            kind,
            &sunrise_protocol::packets::play::AddEntity {
                id: id as i32,
                uuid: u128::from(id),
                kind: 0,
                position: [3.5, 80.0, 3.5],
                velocity: [1.0, 0.0, 0.0],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data
            },
            (0.0, 0.0),
        ));
    }
    fn falling(game: &mut crate::game::ClientGame<'_>, lp: &mut crate::game::ClientTurn, id: u32) {
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        spawn(game, lp, "minecraft:falling_block", sand.0 as i32, id);
    }
    #[test]
    #[ignore = "daily"]
    fn client_falling_block_keeps_collision_bounce_through_drag() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                use std::sync::Arc;
                let slime = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:slime_block")
                    .unwrap();
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                lp.common.lv.world.set(4, 63, 4, slime).unwrap();
                falling(game, lp, 48);
                let key = game.client.replicas.key_by_wire_i32(48).unwrap();
                {
                    let mut edit = game.client.replica_store.edit();
                    let _ = edit.set_position(ClientOccupant(key), Vec3::new(4.5, 64.25, 4.5));
                    let (mut actor, _) = edit.turn_view(key).unwrap();
                    actor.set_velocity(Vec3::new(0.0, -0.96, 0.0));
                }
                game.tick_remote_projectiles(lp, |_, p| p);
                let view = game.client.replica_store.view();
                let base = view.base(key).unwrap();
                assert_eq!(base.position().y.to_bits(), 64.0_f64.to_bits());
                assert_eq!(base.velocity.y.to_bits(), 0.7878808308504466_f64.to_bits());
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .falling
                        .get(key)
                        .unwrap()
                        .ground
                        .on_ground
                );
            })
        });
    }
}

#[cfg(test)]
mod firework_attach_high_bit_tests {
    use super::*;
    use sunrise_protocol::entity_data::serializer;

    /// A player id above `i32::MAX` as the wire's unsigned int holds it.
    const ME: u32 = 0x8000_0002;
    const ROCKET: u32 = 7;

    fn set_attachment(
        game: &mut crate::game::ClientGame<'_>,
        lp: &mut crate::game::ClientTurn,
        value: i32,
    ) {
        game.remote_projectile_data(
            lp,
            ROCKET as i32,
            &[(9, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(value))],
        );
    }

    fn attached(game: &crate::game::ClientGame<'_>, lp: &crate::game::ClientTurn) -> Option<u32> {
        let key = game.client.replicas.key_by_wire_i32(ROCKET as i32).unwrap();
        lp.common.lv.bodies.rockets.get(key).unwrap().attached_to
    }

    /// `handleSetEntityData`'s `DATA_ATTACHED_TO_TARGET` (the stored id plus one, 0 for
    /// none) keeps the whole unsigned id: `i32::MIN` is `0x7fff_ffff` plus one, and a
    /// rocket attached to `0x8000_0002` is the local player's.
    #[test]
    #[ignore = "daily"]
    fn attached_rocket_metadata_keeps_high_bit_ids() {
        // The platform's init array only installs under `deps/`; a test binary elsewhere in
        // the target tree (and `--exact` runs) needs it explicitly, as `install` is idempotent.
        mod_platform::__private::test_platform::install();
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, client, "HighBitRocket").unwrap();
                game.client.remote.as_mut().unwrap().entity_id = ME as i32;
                let rocket = sunrise_gameplay_common::game::fireworks::Rocket::remote(Vec3::ZERO);
                let key = game.admit_object_replica(
                    lp,
                    ROCKET,
                    mod_api::__private::entity_types::FIREWORK_ROCKET,
                    Vec3::ZERO,
                    [0.0; 2],
                    sunrise_gameplay_common::game::fireworks::Rocket::bounds_at(Vec3::ZERO),
                );
                lp.common.lv.bodies.rockets.insert(key, rocket);
                game.client
                    .replicas
                    .finish_placement(key, ReplicaColumn::Body(Family::Rocket))
                    .unwrap();

                set_attachment(game, lp, 0);
                assert_eq!(attached(game, lp), None, "0 clears the attachment");

                set_attachment(game, lp, i32::MIN);
                assert_eq!(attached(game, lp), Some(0x7fff_ffff));

                set_attachment(game, lp, ME.wrapping_add(1) as i32);
                assert_eq!(attached(game, lp), Some(ME));
                assert_eq!(
                    attached(game, lp),
                    Some(game.client.remote.as_ref().unwrap().entity_id as u32),
                    "the rocket attached to 0x8000_0002 is the local player's"
                );
            })
        });
    }
}

#[cfg(all(test, feature = "client"))]
mod tnt_block_state_sync_tests {
    use super::*;
    use crate::game::ClientGame;
    use sunrise_core::nbt::Tag;
    use sunrise_protocol::{
        entity_data::serializer,
        packets::play::{self, Clientbound as C},
    };
    use sunrise_world::registry::BlockRegistry;

    #[test]
    fn tnt_block_state_maps_default_air_and_custom_states() {
        let unstable = Tag::compound([
            ("id", Tag::String("minecraft:tnt".into())),
            (
                "properties",
                Tag::compound([("unstable", Tag::String("true".into()))]),
            ),
        ]);
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_world::DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    Tag::String("minecraft:air".into()),
                    Tag::String("minecraft:tnt".into()),
                    Tag::String("minecraft:stone".into()),
                    unstable,
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:tnt", Tag::Int(1)),
                    ("minecraft:stone", Tag::Int(2)),
                ]),
            ),
        ]))
        .unwrap();

        assert_eq!(
            tnt_block_state(BlockStateId(2), &registry),
            Some(BlockStateId(2))
        );
        assert_eq!(
            tnt_block_state(BlockStateId(3), &registry),
            Some(BlockStateId(3))
        );
        assert_eq!(tnt_block_state(BlockStateId(1), &registry), None);
        assert_eq!(
            tnt_block_state(BlockStateId(0), &registry),
            Some(BlockStateId(0))
        );
    }

    #[test]
    #[ignore = "daily"]
    fn primed_tnt_block_state_syncs_from_packet_to_client_replica() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            concat!(
                module_path!(),
                "::primed_tnt_block_state_syncs_from_packet_to_client_replica"
            )
            .split_once("::")
            .unwrap()
            .1,
            "SUNRISE_TNT_BLOCK_STATE_SYNC_CLIENT_CHILD",
            &["tnt-replica"],
        ) {
            return;
        }
        let root = crate::prepared_test_root::prepared_root(&[
            sunrise_core::prepared_test_support::STREAMING_INPUTS,
            sunrise_core::prepared_test_support::SERVER_INPUTS,
            &["entity-models.json", "gameplay-facts.json"],
        ]);
        crate::game::native_entity_refs::tests::with_game_role_client(
            root,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
            |game| {
                game.with_here(|game, lp| {
                use std::time::{Duration, Instant};
                use sunrise_client_lib::{multiplayer::Screen, title::Mode};
                use sunrise_protocol::{
                    connection::Connection,
                    packets::{Empty, configuration as cfg, play::Serverbound as S},
                };

                let connect = |game: &mut ClientGame<'_>, lp: &mut crate::game::ClientTurn| {
                    let mut server = Connection::local(
                        crate::game::client_side::native_client_session::tests::logged_client(game, lp),
                    );
                    server
                        .reader
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    crate::game::client_side::native_client_session::tests::finish_login(
                        game,
                        lp,
                        &mut server,
                    );
                    server
                        .reader
                        .set_read_timeout(Some(Duration::from_millis(20)))
                        .unwrap();
                    server
                };
                let sync_ping = |game: &mut ClientGame<'_>, lp: &mut crate::game::ClientTurn, server: &mut Connection, ping: i32| {
                    server
                        .send(&C::Ping(cfg::Ping { id: ping }).encode())
                        .unwrap();
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while Instant::now() < deadline {
                        game.poll_remote(lp).unwrap();
                        while let Ok((id, body)) = server.recv() {
                            if matches!(S::decode(id, &body), Ok(S::Pong(p)) if p.id == ping) {
                                return;
                            }
                        }
                        std::thread::yield_now();
                    }
                    panic!("client did not answer Ping({ping})");
                };
                let assert_decoder_disconnect =
                    |game: &mut ClientGame<'_>,
                     lp: &mut crate::game::ClientTurn,
                     server: &mut Connection,
                     forbidden_pong: Option<i32>| {
                        let mut saw_forbidden_pong = false;
                        let deadline = Instant::now() + Duration::from_secs(5);
                        while game.client.remote.is_some() && Instant::now() < deadline {
                            game.poll_remote(lp).unwrap();
                            while let Ok((id, body)) = server.recv() {
                                if let Some(ping) = forbidden_pong
                                    && matches!(S::decode(id, &body), Ok(S::Pong(p)) if p.id == ping)
                                {
                                    saw_forbidden_pong = true;
                                }
                            }
                            std::thread::yield_now();
                        }
                        assert!(
                            game.client.remote.is_none(),
                            "invalid BLOCK_STATE wire id must disconnect the session"
                        );
                        assert!(
                            !saw_forbidden_pong,
                            "bundle trailing Ping must not run after BLOCK_STATE decode error"
                        );
                        let Some(Mode::Multiplayer(Screen::Disconnected { reason, .. })) =
                            game.client.title.0.as_ref().map(|t| &t.mode)
                        else {
                            panic!("missing Disconnected screen after invalid BLOCK_STATE decode");
                        };
                        assert_ne!(
                            reason.translation_key(),
                            Some("disconnect.packetError"),
                            "invalid BLOCK_STATE must fail at wire decode, not handler level"
                        );
                        assert!(
                            reason.plain().contains(
                                "io.netty.handler.codec.DecoderException: Failed to decode packet 'clientbound/minecraft:set_entity_data'"
                            ),
                            "unexpected disconnect reason: {}",
                            reason.plain()
                        );
                    };

                let mut server = connect(game, lp);
                let tnt_kind = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:tnt")
                    .unwrap();
                let id = 420_i32;
                server
                    .send(
                        &C::AddEntity(play::AddEntity {
                            id,
                            uuid: 0x6870_0001,
                            kind: tnt_kind,
                            position: [4.5, 64.0, 4.5],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, lp, &mut server, 1);

                let registry = game.common.pack.assets.registry;
                let default_tnt = registry.default_state("minecraft:tnt").unwrap();
                let mut unstable_state = registry.state(default_tnt).unwrap().clone();
                unstable_state
                    .properties
                    .insert("unstable".into(), "true".into());
                let unstable_tnt = registry.id(&unstable_state).unwrap();
                let stone = registry.default_state("minecraft:stone").unwrap();
                let air = registry.default_state("minecraft:air").unwrap();
                let out_of_range = registry.len() as i32;
                assert_ne!(stone, default_tnt);
                assert_ne!(unstable_tnt, default_tnt);

                fn tnt<'a>(
                    game: &ClientGame<'_>,
                    lp: &'a crate::game::ClientTurn,
                    id: i32,
                ) -> &'a sunrise_gameplay_common::game::tnt_common::PrimedTnt {
                    let key = game.client.replicas.key_by_wire_i32(id).unwrap();
                    lp.common
                        .lv
                        .bodies
                        .tnts
                        .get(key)
                        .expect("client replica primed TNT")
                }
                assert_eq!(tnt(game, lp, id).block_state, None);
                assert_eq!(
                    tnt(game, lp, id).block_state_nbt(registry),
                    Tag::String("minecraft:tnt".into())
                );

                server
                    .send(
                        &C::SetEntityData(play::SetEntityData {
                            id,
                            values: vec![
                                (8, serializer::INT, Value::Int(35)),
                                (9, serializer::BLOCK_STATE, Value::Id(stone.0 as i32)),
                            ],
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, lp, &mut server, 2);
                assert_eq!(tnt(game, lp, id).fuse, 35);
                assert_eq!(tnt(game, lp, id).block_state, Some(stone));
                assert_eq!(
                    tnt(game, lp, id).block_state_nbt(registry),
                    Tag::String("minecraft:stone".into())
                );

                // Non-default TNT blockstate property (`unstable=true`) is preserved.
                server
                    .send(
                        &C::SetEntityData(play::SetEntityData {
                            id,
                            values: vec![(
                                9,
                                serializer::BLOCK_STATE,
                                Value::Id(unstable_tnt.0 as i32),
                            )],
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, lp, &mut server, 3);
                assert_eq!(tnt(game, lp, id).block_state, Some(unstable_tnt));

                // Air (`0`) is an explicit non-default block state, distinct from `minecraft:tnt`.
                server
                    .send(
                        &C::SetEntityData(play::SetEntityData {
                            id,
                            values: vec![(9, serializer::BLOCK_STATE, Value::Id(air.0 as i32))],
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, lp, &mut server, 4);
                assert_eq!(tnt(game, lp, id).block_state, Some(air));
                assert_eq!(
                    tnt(game, lp, id).block_state_nbt(registry),
                    Tag::String("minecraft:air".into())
                );

                // Reverting to default TNT maps back to `None`.
                server
                    .send(
                        &C::SetEntityData(play::SetEntityData {
                            id,
                            values: vec![(
                                9,
                                serializer::BLOCK_STATE,
                                Value::Id(default_tnt.0 as i32),
                            )],
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, lp, &mut server, 5);
                assert_eq!(tnt(game, lp, id).block_state, None);
                assert_eq!(
                    tnt(game, lp, id).block_state_nbt(registry),
                    Tag::String("minecraft:tnt".into())
                );

                // Viewed-level `SetEntityData` runs also enforce the active block-state upper bound
                // so out-of-range positive IDs cannot be stored in viewed entities.
                std::sync::Arc::make_mut(&mut game.client.remote.as_mut().unwrap().registries)
                    .registries
                    .entry("minecraft:dimension_type".into())
                    .or_default()
                    .push(("minecraft:the_nether".into(), None));
                let viewed_payload = |raw: &[u8]| -> Vec<u8> {
                    let mut r = sunrise_protocol::buf::Reader::new(raw);
                    let pkt_id = r.varint().unwrap();
                    match C::decode(pkt_id, r.rest()).unwrap() {
                        C::CustomPayload(p) => p.data,
                        other => panic!("expected CustomPayload, got {other:?}"),
                    }
                };
                let viewed_level =
                    sunrise_protocol::viewed_levels::Level::Bound { slot: 0, epoch: 1 };
                let open_viewed = viewed_payload(&sunrise_protocol::viewed_levels::open(
                    viewed_level,
                    4,
                    &play::SpawnInfo {
                        dimension_type: 0,
                        dimension: "minecraft:the_nether".into(),
                        seed: 1,
                        game_type: 0,
                        previous_game_type: None,
                        debug: false,
                        flat: false,
                        last_death: None,
                        portal_cooldown: 0,
                        sea_level: 63,
                    },
                ));
                game.route_viewed_levels(lp, &open_viewed).unwrap();
                let mut valid_viewed_run = sunrise_protocol::viewed_levels::Run::new(
                    viewed_level,
                    &C::AddEntity(play::AddEntity {
                        id: 90,
                        uuid: 90,
                        kind: tnt_kind,
                        position: [0.5, 64.0, 0.5],
                        velocity: [0.0; 3],
                        pitch: 0,
                        yaw: 0,
                        head_yaw: 0,
                        data: 0,
                    })
                    .encode(),
                )
                .unwrap();
                valid_viewed_run
                    .push(
                        &C::SetEntityData(play::SetEntityData {
                            id: 90,
                            values: vec![(9, serializer::BLOCK_STATE, Value::Id(stone.0 as i32))],
                        })
                        .encode(),
                    )
                    .unwrap();
                game.route_viewed_levels(lp, &viewed_payload(&valid_viewed_run.finish()))
                    .unwrap();
                assert_eq!(
                    game.client
                        .remote
                        .as_ref()
                        .unwrap()
                        .viewed
                        .get(0)
                        .unwrap()
                        .entities
                        .get(90)
                        .unwrap()
                        .values
                        .get(&9),
                    Some(&(serializer::BLOCK_STATE, Value::Id(stone.0 as i32)))
                );
                let bad_viewed_run = sunrise_protocol::viewed_levels::Run::new(
                    viewed_level,
                    &C::SetEntityData(play::SetEntityData {
                        id: 90,
                        values: vec![(9, serializer::BLOCK_STATE, Value::Id(out_of_range))],
                    })
                    .encode(),
                )
                .unwrap();
                assert_eq!(
                    game.route_viewed_levels(lp, &viewed_payload(&bad_viewed_run.finish())),
                    Err(
                        crate::game::client_side::viewed_worlds::routing::RouteError::Codec(
                            sunrise_protocol::viewed_levels::ViewedLevelsError::MalformedPacket(
                                sunrise_protocol::ids::play::clientbound::SET_ENTITY_DATA,
                            )
                        )
                    )
                );
                assert_eq!(
                    game.client
                        .remote
                        .as_ref()
                        .unwrap()
                        .viewed
                        .get(0)
                        .unwrap()
                        .entities
                        .get(90)
                        .unwrap()
                        .values
                        .get(&9),
                    Some(&(serializer::BLOCK_STATE, Value::Id(stone.0 as i32)))
                );

                // Invalid BLOCK_STATE id for a present entity fails wire decoding before bundle
                // assembly (`IdMap.byIdOrThrow` -> DecoderException), never delivering the bundle.
                // Frame the full bundle into one buffer so the receive thread closing immediately
                // after the invalid frame cannot race a trailing write with BrokenPipe.
                let mut wire = Vec::new();
                for packet in [
                    C::BundleDelimiter(Empty),
                    C::SetEntityData(play::SetEntityData {
                        id,
                        values: vec![
                            (8, serializer::INT, Value::Int(12)),
                            (9, serializer::BLOCK_STATE, Value::Id(out_of_range)),
                        ],
                    }),
                    C::Ping(cfg::Ping { id: 99 }),
                    C::BundleDelimiter(Empty),
                ] {
                    let contents = server.writer.contents(&packet.encode()).unwrap();
                    server.writer.frame_into(&contents, &mut wire);
                }
                server.writer.write_raw(&wire).unwrap();
                assert_decoder_disconnect(game, lp, &mut server, Some(99));

                // Invalid BLOCK_STATE ids addressed to an absent entity also fail wire decoding
                // before entity lookup.
                for invalid in [-5_i32, out_of_range] {
                    let mut server = connect(game, lp);
                    server
                        .send(
                            &C::SetEntityData(play::SetEntityData {
                                id: 9999,
                                values: vec![(9, serializer::BLOCK_STATE, Value::Id(invalid))],
                            })
                            .encode(),
                        )
                        .unwrap();
                    assert_decoder_disconnect(game, lp, &mut server, None);
                }
            })
            },
        );
    }
}

#[cfg(all(test, feature = "client"))]
mod mod_thrown_replica_tests {
    use super::*;
    use sunrise_protocol::{entity_data::serializer, packets::play};
    use sunrise_sim::store::entity_store::FamilyBody;

    const ID: i32 = 612;

    /// A mod thrown projectile is admitted once with its projectile body, takes its item slot, and leaves no body behind.
    #[test]
    #[ignore = "daily"]
    fn a_mod_thrown_projectile_keeps_its_projectile_body_from_add_entity_to_removal() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            concat!(
                module_path!(),
                "::a_mod_thrown_projectile_keeps_its_projectile_body_from_add_entity_to_removal"
            )
            .split_once("::")
            .unwrap()
            .1,
            "SUNRISE_MOD_THROWN_REPLICA_CHILD",
            &["bolt"],
        ) {
            return;
        }
        mod_platform::__private::test_platform::install();
        mod_api::__private::resolve_entity_types(
            vt::VANILLA_NAMES.iter().copied().chain(["ruby:bolt"]),
            |_| None,
        )
        .unwrap();
        assert!(sunrise_sim::projectiles::register_thrown_types([(
            "ruby:bolt".into(),
            "minecraft:snowball".into(),
            0.0,
        )]));
        sunrise_sim::projectiles::bind_thrown_type_keys(
            mod_api::__private::resolved_entity_type_key,
        )
        .unwrap();
        let bolt = mod_api::__private::resolved_entity_type_key("ruby:bolt").unwrap();
        assert!(kind_spec(bolt).is_none());
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, client, "ModThrown").unwrap();
                game.client.remote.as_mut().unwrap().logged_in = true;

                let packet = play::AddEntity {
                    id: ID,
                    uuid: 0x6120,
                    kind: 0,
                    position: [2.5, 64.0, 2.5],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                };
                game.add_entity_of_kind(lp, packet, "ruby:bolt");
                let key = game
                    .client
                    .replicas
                    .key_by_wire_i32(ID)
                    .expect("the bolt's replica");
                assert_eq!(game.client.replica_store.base(key).unwrap().kind, bolt);
                assert!(matches!(
                    game.client.replica_store.body(key),
                    Some(FamilyBody::Projectile(_))
                ));
                assert!(lp.common.lv.bodies.projectiles.contains(key));

                let admitted = game
                    .client
                    .replicas
                    .mint_by_wire(EntityId::from_wire(ID).unwrap())
                    .unwrap()
                    .serial;
                assert_eq!(
                    admitted.next(),
                    Some(game.client.replica_serials.mint()),
                    "AddEntity admitted the replica more than once"
                );

                game.apply_set_entity_data_packet(
                    lp,
                    play::SetEntityData {
                        id: ID,
                        values: vec![(8, serializer::ITEM_STACK, Value::Item(None))],
                    },
                )
                .expect("a mod thrown projectile has the item slot");

                game.apply_remove_entities_packet(lp, play::RemoveEntities { ids: vec![ID] });
                assert!(game.client.replicas.key_by_wire_i32(ID).is_none());
                assert!(!lp.common.lv.bodies.projectiles.contains(key));
            });
        });
    }
    /// A content arrow is placed on the client as the arrow it is: the mod's own type on its replica and its body, with its item and damage.
    #[test]
    #[ignore = "daily"]
    fn a_content_arrow_is_placed_as_its_own_type_with_its_damage() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            concat!(
                module_path!(),
                "::a_content_arrow_is_placed_as_its_own_type_with_its_damage"
            )
            .split_once("::")
            .unwrap()
            .1,
            "SUNRISE_MOD_ARROW_REPLICA_CHILD",
            &["dart"],
        ) {
            return;
        }
        mod_platform::__private::test_platform::install();
        let mod_home = tempfile::tempdir().unwrap();
        let mod_root = mod_home.path().join("ruby");
        std::fs::create_dir_all(mod_root.join("data/ruby/sunrise/item")).unwrap();
        std::fs::create_dir_all(mod_root.join("data/ruby/sunrise/entity_type")).unwrap();
        std::fs::write(
            mod_root.join("sunrise-mod.toml"),
            "id = \"ruby\"\nname = \"Ruby\"\nversion = \"1.0.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n",
        )
        .unwrap();
        std::fs::write(
            mod_root.join("data/ruby/sunrise/item/shaft.json"),
            r#"{"template":"minecraft:stick"}"#,
        )
        .unwrap();
        std::fs::write(
            mod_root.join("data/ruby/sunrise/entity_type/dart.json"),
            r#"{"template":"minecraft:arrow","item":"ruby:shaft","base_damage":3.5}"#,
        )
        .unwrap();
        let mut sources = sunrise_gameplay_common::game::mods::ModsState {
            dev: vec![mod_root],
            ..Default::default()
        };
        sources.select(mod_home.path(), &Default::default());
        let base = crate::game::native_entity_refs::tests::fixture_root();
        let root = sunrise_gameplay_common::game::mods::content_root(&base, &sources).unwrap();
        assert!(sunrise_sim::lan::track::templates().contains(&("ruby:dart", "minecraft:arrow")));
        assert!(sunrise_sim::projectiles::is_declared_arrow_id("ruby:dart"));
        crate::game::native_entity_refs::tests::with_game_role_client(
            root.prepared().to_owned(),
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
            |game| {
                let dart = mod_api::__private::resolved_entity_type_key("ruby:dart").unwrap();
                game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "ModArrow").unwrap();
                    game.client.remote.as_mut().unwrap().logged_in = true;

                    let packet = play::AddEntity {
                        id: ID,
                        uuid: 0x6121,
                        kind: 0,
                        position: [2.5, 64.0, 2.5],
                        velocity: [0.0; 3],
                        pitch: 0,
                        yaw: 0,
                        head_yaw: 0,
                        data: 0,
                    };
                    game.add_entity_of_kind(lp, packet, "ruby:dart");
                    let key = game
                        .client
                        .replicas
                        .key_by_wire_i32(ID)
                        .expect("the dart's replica");
                    assert_eq!(game.client.replica_store.base(key).unwrap().kind, dart);
                    assert!(matches!(
                        game.client.replica_store.body(key),
                        Some(FamilyBody::Arrow(_))
                    ));
                    let arrow = lp.common.lv.bodies.projectiles.get(key).unwrap();
                    assert!(arrow.is_arrow());
                    assert_eq!((arrow.entity_type(), arrow.type_key()), ("ruby:dart", dart));
                    assert!(matches!(
                        arrow.kind,
                        ProjectileKind::Arrow {
                            base_damage: 3.5,
                            ..
                        }
                    ));
                    assert_eq!(
                        arrow.arrow_texture(),
                        sunrise_sim::projectiles::ArrowTexture::Custom(
                            "ruby:entity/projectiles/dart"
                        )
                    );
                    assert!(
                        !game
                            .client
                            .gui
                            .atlas
                            .sprites
                            .contains_key("ruby:entity/projectiles/dart")
                    );
                    let missing =
                        game.client.gui.atlas.sprites[sunrise_client::hud::MISSING_SPRITE];
                    assert_eq!(
                        crate::game::client_side::creatures_client::resolve_arrow_sprite(
                            &game.client.gui.atlas,
                            arrow.arrow_texture(),
                        ),
                        Some(missing)
                    );
                });
            },
        );
    }
}
