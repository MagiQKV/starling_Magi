//! The client ticks of what a server's client tracks as projectiles and area effect clouds.
use sunrise_client::items::ItemStack;
use sunrise_client::particles::{ParticleEngine, ParticleLevel, ParticleOptions, ParticleType};
use sunrise_client::projectiles::{Hit, Projectile, ProjectileKind, ProjectileWorld};
use sunrise_core::{
    geometry::{Vec3, trig},
    random::{LegacyRandom, RandomSource},
};
use sunrise_sim::entities::arrows::{ArrowBody, ArrowEvent, ArrowScene, tick_client};
use sunrise_sim::store::{column::SlotColumn, key::EntityKey};

/// An `AreaEffectCloud` a server tracks: what its client tick reads.
pub struct RemoteCloud {
    pub id: u32,
    pub at: [f64; 3],
    pub radius: f32,
    pub waiting: bool,
    pub particle: ParticleOptions,
    pub random: LegacyRandom,
}

/// `AreaEffectCloud.DEFAULT_PARTICLE`: a white entity effect.
pub fn default_cloud_particle() -> ParticleOptions {
    ParticleOptions::colored(ParticleType::EntityEffect, [1.0; 4])
}

/// `AreaEffectCloud.clientTick`: while waiting, now and then two particles
/// near the middle; then about one per square block of the disc, drifting
/// (an entity effect stays still).
pub fn cloud_client_tick(
    particles: &mut ParticleEngine,
    level: &ParticleLevel<'_>,
    at: [f64; 3],
    radius: f32,
    waiting: bool,
    particle: &ParticleOptions,
    random: &mut LegacyRandom,
) {
    if waiting && random.next_boolean() {
        return;
    }
    let (count, spread) = if waiting {
        (2, 0.2)
    } else {
        (
            (std::f32::consts::PI * radius * radius).ceil() as i32,
            radius,
        )
    };
    for _ in 0..count {
        let angle = random.next_float() * std::f32::consts::TAU;
        let distance = random.next_float().sqrt() * spread;
        let at = [
            at[0] + f64::from(trig::cos(f64::from(angle)) * distance),
            at[1],
            at[2] + f64::from(trig::sin(f64::from(angle)) * distance),
        ];
        let default;
        let (options, velocity) = if particle.ty == ParticleType::EntityEffect {
            let options = if waiting && random.next_boolean() {
                default = default_cloud_particle();
                &default
            } else {
                particle
            };
            (options, [0.0; 3])
        } else if waiting {
            (particle, [0.0; 3])
        } else {
            let v = [
                (0.5 - random.next_double()) * 0.15,
                f64::from(0.01f32),
                (0.5 - random.next_double()) * 0.15,
            ];
            (particle, v)
        };
        // The no-flag overload: always-show thinning, without a limiter override.
        particles.add_always_visible_with_level(level, options, at, velocity);
    }
}

/// The projectile a type id names, as Sunrise models it.
pub fn projectile_kind(kind: &str) -> Option<ProjectileKind> {
    Some(match kind {
        "minecraft:arrow" => ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        "minecraft:spectral_arrow" => ProjectileKind::SpectralArrow {
            base_damage: 2.0,
            critical: false,
        },
        "minecraft:snowball" => ProjectileKind::Snowball,
        "minecraft:egg" => ProjectileKind::Egg,
        "minecraft:ender_pearl" => ProjectileKind::EnderPearl,
        "minecraft:small_fireball" => ProjectileKind::SmallFireball,
        "minecraft:fireball" => ProjectileKind::LargeFireball { power: 1 },
        "minecraft:dragon_fireball" => ProjectileKind::DragonFireball,
        "minecraft:llama_spit" => ProjectileKind::LlamaSpit,
        "minecraft:wind_charge" => ProjectileKind::WindCharge,
        "minecraft:breeze_wind_charge" => ProjectileKind::BreezeWindCharge,
        // Homing state stays on the server; the client interpolates its positions.
        "minecraft:shulker_bullet" => ProjectileKind::ShulkerBullet {
            target: Some(sunrise_client::mobs::Who::Player),
            dir: None,
            steps: 0,
            delta: [0.0; 3],
        },
        "minecraft:wither_skull" => ProjectileKind::WitherSkull { dangerous: false },
        _ => ProjectileKind::Thrown(sunrise_client::projectiles::thrown_type(kind)?),
    })
}

/// `ShulkerBullet.tick` on a server's client: the fluid current, the move, the bubble-column push along the sweep and `rotateTowardsMovement(0.5)`; true once it is below the world.
pub fn remote_bullet_tick(
    p: &mut Projectile,
    pos: &mut Vec3,
    vel: &mut Vec3,
    w: &impl ProjectileWorld,
) -> bool {
    p.set_old_pos_and_rot(*pos);
    p.age += 1;
    *vel = w.pushed_by_currents(p.bounds_at(*pos), *vel);
    let from = *pos;
    *pos = pos.add_vector(*vel);
    p.bubble_columns_along(w, *pos, vel, from);
    p.bubble_surfaces.clear();
    p.turn_bullet(*vel);
    pos.y < w.below_world_y()
}

/// The tridents' type, as the tick hooks name it.
pub const TRIDENT: &str = "minecraft:trident";

/// One projectile's tick on a client: arrows run through the scene, bullets and others through the world view, whose entity boxes (the owner's apart, `canHitEntity`) are its targets; true when the replica is discarded.
pub fn remote_projectile_step(
    p: &mut Projectile,
    body: ArrowBody<'_>,
    arrow_scene: &ArrowScene<'_, '_>,
    world: &impl ProjectileWorld,
    arrow_events: &mut Vec<(Vec3, ArrowEvent)>,
) -> bool {
    let ArrowBody {
        id,
        pos,
        vel,
        random,
    } = body;
    match p.kind {
        ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. } => {
            let body = ArrowBody {
                id,
                pos: &mut *pos,
                vel: &mut *vel,
                random,
            };
            let _ = tick_client(p, body, arrow_scene);
            if let Some(a) = p.arrow.as_mut() {
                arrow_events.extend(
                    std::mem::take(&mut a.events)
                        .into_iter()
                        .map(|event| (*pos, event)),
                );
            }
            false
        }
        ProjectileKind::ShulkerBullet { .. } => remote_bullet_tick(p, pos, vel, world),
        _ => remote_projectile_tick(p, pos, vel, world, random),
    }
}

/// `tick_remote` on the replica's own random; true when the projectile is discarded (in water for spit, below the world or past its age), which a predicted hit is not: only the server discards on a hit.
pub fn remote_projectile_tick(
    p: &mut Projectile,
    pos: &mut Vec3,
    vel: &mut Vec3,
    w: &impl ProjectileWorld,
    random: &mut impl RandomSource,
) -> bool {
    let (alive, hit) = p.tick_remote(w, pos, vel, random);
    !alive && matches!(hit, Hit::None)
}

/// `Entity.getRandomX(0.5)` / `getRandomY` / `getRandomZ(0.5)` for a shulker
/// bullet (`EntityType.SHULKER_BULLET` is 0.3125 x 0.3125).
pub fn shulker_bullet_trail_at(at: Vec3, random: &mut impl RandomSource) -> [f64; 3] {
    const SIZE: f64 = 0.3125;
    [
        at.x + SIZE * (2.0 * random.next_double() - 1.0) * 0.5,
        at.y + SIZE * random.next_double(),
        at.z + SIZE * (2.0 * random.next_double() - 1.0) * 0.5,
    ]
}

/// Applies `DATA_ITEM_STACK` (entry 8) for fireballs and non-potion throwables on a remote client.
pub fn remote_projectile_item(
    projectiles: &mut SlotColumn<Projectile>,
    key: EntityKey,
    stack: ItemStack,
) {
    if let Some(p) = projectiles.get_mut(key) {
        match p.kind {
            ProjectileKind::Potion(..) => {}
            _ if p.kind.is_throwable_item() => p.set_thrown_item_wire(stack),
            _ => p.set_item(stack),
        }
    }
}

/// `handleProjectilePowerPacket`: the power a hurting projectile accelerates by; any other body is ignored.
pub fn remote_projectile_power(
    projectiles: &mut SlotColumn<Projectile>,
    key: EntityKey,
    power: f64,
) {
    if let Some(p) = projectiles.get_mut(key)
        && matches!(
            p.kind,
            ProjectileKind::SmallFireball
                | ProjectileKind::LargeFireball { .. }
                | ProjectileKind::DragonFireball
                | ProjectileKind::WitherSkull { .. }
                | ProjectileKind::WindCharge
                | ProjectileKind::BreezeWindCharge
        )
        && power.is_finite()
    {
        p.acceleration = power;
    }
}
