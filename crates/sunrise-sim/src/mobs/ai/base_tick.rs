//! Mob `baseTick`: air supply, breathing, drowning/drying, freezing, and swing timers.
use super::*;

/// LivingEntity.updateSwingTime.
pub fn tick_swing(m: &mut Mob) {
    let duration = m.swing_duration();
    if m.ai.swinging {
        m.ai.swing_time += 1;
        if m.ai.swing_time >= duration {
            m.ai.swing_time = 0;
            m.ai.swinging = false;
            m.ai.swing_duration = 0;
            m.extra.swing_right_arm = None;
            m.extra.swing_stab = false;
        }
    } else {
        m.ai.swing_time = 0;
    }
    m.anim.attack_anim = m.ai.swing_time as f32 / duration as f32;
}
/// `baseTick` (see `hand.rs`) refills a breather's air by 4, then `Axolotl.handleAirSupply` (a mob with AI): water or rain fills it, anywhere else it runs down from the pre-tick value, and at -20 the axolotl dries out.
pub(super) fn axolotl_air_step(
    m: &Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
) -> AirStep {
    let breathes = base.flags.contains(BaseFlags::IN_WATER) || in_rain(m, base, w);
    AirStep::own(synced.air(), crate::mobs::axolotl::MAX_AIR, breathes)
}
/// `Nautilus.baseTick`: the living `baseTick` refills the air of this water breather, then `handleAirSupply` (see `breathing.rs`; a mob with AI) takes it back out of water, where the nautilus dries out.
pub(super) fn nautilus_air_step(base: &EntityBase, synced: &mut MobSyncedWork) -> Option<AirStep> {
    const MAX_AIR: i32 = 300;
    if !synced.alive() {
        synced.set_air(MAX_AIR);
        return None;
    }
    Some(AirStep::own(
        synced.air(),
        MAX_AIR,
        base.flags.contains(BaseFlags::IN_WATER),
    ))
}
/// Apply `breath` to the air `step` decided on, and what running out of air does.
pub(super) fn finish_air(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    step: AirStep,
    damage: AirDamage,
    breath: Breath,
) {
    let mut air = synced.air();
    let drowning = step.finish(w.loop_context, base.id.get(), &m.kind.id, &mut air, breath);
    synced.set_air(air);
    let Some(drowning) = drowning else {
        return;
    };
    match damage {
        AirDamage::Generic => {
            events.push(MobEvent::Drown {
                mob: base.id.get(),
                at: [base.position().x, base.position().y, base.position().z],
                bubbles: drowning.bubbles,
            });
            if let Some(amount) = drowning.damage {
                m.damage(base, synced, level, amount, Damage::of(DamageKind::Drown));
                hurt_teleports(m, base, synced, w, events);
            }
        }
        AirDamage::Drown | AirDamage::DryOut => {
            if let Some(amount) = drowning.damage {
                let kind = if matches!(damage, AirDamage::Drown) {
                    DamageKind::Drown
                } else {
                    DamageKind::DryOut
                };
                m.damage(base, synced, level, amount, Damage::of(kind));
            }
        }
    }
}
/// `LivingEntity.canBreatheUnderwater`: the live tag, plus the separate overrides for a baby happy ghast or a sulfur cube carrying a block.
pub(super) fn can_breathe_under_water(m: &Mob, w: &MobWorld<'_>) -> bool {
    w.entity_tag_bit(
        &m.kind,
        crate::items::EntityTypeTags::CAN_BREATHE_UNDER_WATER,
    ) || m.species() == Species::HappyGhast && m.is_baby()
        || m.species() == Species::SulfurCube && crate::mobs::sulfur_cube::has_body(m)
}

/// `IronGolem.decreaseAirSupply` hands back the air it is given (`iload_1; ireturn`), so a golem under water is in `baseTick`'s drowning branch with a consume of 0: it never loses a bubble, never reaches the -20 that hurts, and never refills either, though the tag does not list its type.
pub(super) fn keeps_its_air(m: &Mob) -> bool {
    m.species() == Species::IronGolem
}

/// `LivingEntity.decreaseAirSupply` starts with `getAttribute(OXYGEN_BONUS)`, and `AttributeMap.getInstance` makes the instance, which `AttributeMap.pack` saves from then on.
pub(super) fn make_oxygen_bonus(m: &mut Mob, w: &MobWorld) {
    if m.extra.oxygen_bonus_made {
        return;
    }
    m.extra.oxygen_bonus_made = true;
    let seed: Vec<_> = if m.extra.live.built().is_none() {
        crate::entity_nbt::attribute_entries(m)
            .into_iter()
            .map(|(_, entry)| entry)
            .collect()
    } else {
        Vec::new()
    };
    let kind = m.kind.clone();
    m.extra.live.edit(
        w.attributes,
        &kind.id,
        "minecraft:oxygen_bonus",
        true,
        move || seed,
        |_, _| Ok(()),
    );
}

/// `base_tick` finished, or stopped at its air update for the owner to ask the mods (`living_breathe`) with a host.
pub(super) enum BaseTick {
    Done,
    Air(AirPause),
    AfterDamage { next: BaseStage },
}

pub(super) fn base_tick(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> BaseTick {
    if m.first_tick {
        crate::mobs::villager::refresh_sleeping_position(m, base, w);
    }
    // Entity.canSpawnSprintParticle / spawnSprintParticle (a dashing cat or ocelot): a server level drops the particle, but its spot is drawn from the mob's random first. `IronGolem.canSpawnSprintParticle`: moving, and a one in five draw, sprinting or not.
    let spawn = if m.species() == Species::IronGolem {
        let horizontal = base.velocity.x * base.velocity.x + base.velocity.z * base.velocity.z;
        horizontal > f64::from(2.500_000_3e-7_f32) && m.random.next_int_bound(5).unwrap_or(1) == 0
    } else {
        synced.sprinting()
            && !base.flags.contains(BaseFlags::IN_WATER)
            && !base.flags.contains(BaseFlags::IN_LAVA)
            && synced.alive()
    };
    if spawn {
        let at = m.block_on_legacy(base, w);
        let state = w.world.block(at[0], at[1], at[2]);
        if w.facts.get(state).render_shape != crate::blocks::RenderShape::Invisible {
            let _ = (m.random.next_double(), m.random.next_double());
        }
    }
    // Entity.baseTick: `wasInPowderSnow` keeps last tick's walk, and `isInPowderSnow` waits for this tick's walk to set it.
    m.was_in_powder_snow = m.in_powder_snow;
    m.in_powder_snow = false;
    m.was_eye_in_water = m.fluids.eye_in_water;
    m.update_fluids(base, synced.read(), w, events);
    if m.species() == Species::Drowned {
        crate::mobs::undead::drowned_update_swimming(m, base, synced.read(), w);
    }
    // Entity.baseTick counts burn damage and the timer before a wet mob is put out.
    if base.fire_ticks > 0 && m.fire_immune() {
        base.fire_ticks = 0;
    }
    let burning = base.fire_ticks > 0;
    // `Entity.isInLava` is false on the first tick, so a mob loaded in lava burns then.
    if burning
        && base.fire_ticks % 20 == 0
        && (m.first_tick || !base.flags.contains(BaseFlags::IN_LAVA))
    {
        m.damage(base, synced, level, 1.0, Damage::of(DamageKind::OnFire));
        hurt_teleports(m, base, synced, w, events);
        if m.hurt_needs_owner() {
            return BaseTick::AfterDamage {
                next: BaseStage::AfterBurn,
            };
        }
    }
    continue_base_tick(m, base, synced, w, level, events, BaseStage::AfterBurn)
}

pub(super) fn continue_base_tick(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    mut next: BaseStage,
) -> BaseTick {
    loop {
        next = match next {
            BaseStage::AfterBurn => {
                if base.fire_ticks > 0 {
                    base.fire_ticks -= 1;
                }
                // Entity.checkBelowWorld: LivingEntity.onBelowWorld hurts 4 a tick.
                if base.position().y < f64::from(w.world.bottom_y() - 64) {
                    m.damage(base, synced, level, 4.0, Damage::of(DamageKind::OutOfWorld));
                    hurt_teleports(m, base, synced, w, events);
                    if m.hurt_needs_owner() {
                        return BaseTick::AfterDamage {
                            next: BaseStage::AfterVoid,
                        };
                    }
                }
                BaseStage::AfterVoid
            }
            BaseStage::AfterVoid => {
                m.first_tick = false;
                if !synced.alive() {
                    next = BaseStage::Effects;
                    continue;
                }
                // LivingEntity.baseTick: a suffocating shape intersects the eye. Entity.isInWall is false under noPhysics, which Vex.tick holds while it ticks.
                let mut scene = crate::collisions::SceneCollisions {
                    world: w.world,
                    binding: w.collision,
                    subject: None,
                };
                // A collider box at the eyes is a wall as well: the crush a moving collider gives.
                let in_collider = m.species() != Species::Vex
                    && sunrise_world::moving_colliders::overlaps(
                        sunrise_world::entity_obstruction::EntityIdentity(u64::from(base.id.get())),
                        eye_bounds(
                            m.width(),
                            [base.position().x, m.eye_y(base), base.position().z],
                        ),
                    );
                if in_collider
                    || m.species() != Species::Vex
                        && in_wall(
                            m.width(),
                            [base.position().x, m.eye_y(base), base.position().z],
                            |x, y, z, eye_bounds| {
                                let p = [x, y, z];
                                let state = w.world.block(x, y, z);
                                if !w
                                    .suffocation
                                    .is_suffocating(&mut scene, state, p)
                                    .unwrap_or(false)
                                {
                                    return false;
                                }
                                w.collision
                                    .collision_shape(&mut scene, state, p)
                                    .ok()
                                    .is_some_and(|shape| {
                                        let Ok(eye_shape) = VoxelShape::from_box(*eye_bounds)
                                        else {
                                            return false;
                                        };
                                        shape
                                            .moved(Vec3::new(
                                                f64::from(x),
                                                f64::from(y),
                                                f64::from(z),
                                            ))
                                            .join_is_not_empty(&eye_shape, ShapeOp::AND)
                                            .unwrap_or(false)
                                    })
                            },
                        )
                {
                    m.damage(base, synced, level, 1.0, Damage::of(DamageKind::InWall));
                    hurt_teleports(m, base, synced, w, events);
                    if m.hurt_needs_owner() {
                        return BaseTick::AfterDamage {
                            next: BaseStage::Air,
                        };
                    }
                }
                BaseStage::Air
            }
            BaseStage::Air => {
                // Air supply and drowning (WaterAnimal.handleAirSupply for aquatic mobs). Axolotl.baseTick and Nautilus.baseTick: NoAI skips only their own handleAirSupply, so a NoAI one takes LivingEntity.baseTick's path below, under the liveness check made before the in-wall hurt.
                let step = if m.species() == Species::Axolotl && !synced.no_ai() {
                    Some((
                        axolotl_air_step(m, base, synced.read(), w),
                        AirDamage::DryOut,
                    ))
                } else if m.species() == Species::Nautilus && !synced.no_ai() {
                    nautilus_air_step(base, synced).map(|step| (step, AirDamage::DryOut))
                } else if m.kind.flags.needs_water && m.species() != Species::Nautilus {
                    Some((
                        AirStep::own(synced.air(), 300, base.flags.contains(BaseFlags::IN_WATER)),
                        AirDamage::Drown,
                    ))
                } else {
                    // LivingEntity.baseTick / MobEffectUtil: bubble columns and breathing effects protect submerged mobs. Nautilus alone holds air rather than refilling it; Water Breathing or Conduit Power still refill.
                    let submerged = m.fluids.eye_in_water
                        && w.block_name(
                            base.position().x.floor() as i32,
                            m.eye_y(base).floor() as i32,
                            base.position().z.floor() as i32,
                        ) != "minecraft:bubble_column";
                    let water_breathing = m.has_effect("minecraft:water_breathing")
                        || m.has_effect("minecraft:conduit_power");
                    let nautilus = m.has_effect("minecraft:breath_of_the_nautilus");
                    let drowns = submerged
                        && !can_breathe_under_water(m, w)
                        && !water_breathing
                        && !nautilus;
                    if drowns && !keeps_its_air(m) {
                        make_oxygen_bonus(m, w);
                    }
                    let held = submerged && nautilus && !water_breathing;
                    let max = m.max_air_supply();
                    let vanilla = Breath {
                        can_breathe: !drowns,
                        consume: if keeps_its_air(m) { 0 } else { 1 },
                        // `increaseAirSupply`: four a tick, except the dolphin's own, which hands back the whole 4800 maximum however little air it has.
                        refill: if drowns || held {
                            0
                        } else if m.species() == Species::Dolphin {
                            max.saturating_sub(synced.air())
                        } else {
                            4
                        },
                    };
                    Some((
                        AirStep::generic(synced.air(), max, vanilla),
                        AirDamage::Generic,
                    ))
                };
                if let Some((step, damage)) = step {
                    // The owner asks `living_breathe` with its host between deciding and applying.
                    if crate::breathing::heard() {
                        return BaseTick::Air(AirPause {
                            mob: base.id.get(),
                            step,
                            join: base.key(),
                            damage,
                        });
                    }
                    finish_air(
                        m,
                        base,
                        synced,
                        w,
                        level,
                        events,
                        step,
                        damage,
                        step.vanilla,
                    );
                    if m.hurt_needs_owner() {
                        return BaseTick::AfterDamage {
                            next: BaseStage::Effects,
                        };
                    }
                }
                BaseStage::Effects
            }
            BaseStage::Effects | BaseStage::EffectCountdown(_) => {
                let cursor = match next {
                    BaseStage::EffectCountdown(cursor) => cursor,
                    _ => {
                        if m.species() == Species::Illusioner {
                            crate::mobs::illusioner::tick(m, base, events);
                        }
                        if matches!(m.species(), Species::Evoker | Species::Illusioner) {
                            crate::mobs::illager::cast_particles(m, base, events);
                        }
                        level.tick_player_memory(m, base);
                        if let Some((id, _)) = m.last_hurt_mob {
                            let alive = if id == base.id.get() {
                                synced.alive()
                            } else if let Some(other) = w.live_mobs.and_then(|live| live.find(id)) {
                                other.synced.alive()
                            } else {
                                w.target_info(Who::Mob(id)).map_or_else(
                                    || w.side.living_target_alive(id),
                                    |target| target.alive,
                                )
                            };
                            if !alive {
                                m.last_hurt_mob = None;
                            }
                        }
                        crate::mobs::hurt_by::base_tick(m, base, w);
                        EffectPass::new(m)
                    }
                };
                // LivingEntity.baseTick runs tickEffects after the timers count down.
                if let Some(cursor) = tick_effects_until_hurt(
                    m,
                    base,
                    synced,
                    w.loop_context,
                    level,
                    w.mod_effects,
                    &mut |m, base, synced| hurt_teleports(m, base, synced, w, events),
                    true,
                    cursor,
                ) {
                    return BaseTick::AfterDamage {
                        next: BaseStage::EffectCountdown(cursor),
                    };
                }
                BaseStage::Finish
            }
            BaseStage::Finish => {
                if !synced.alive() {
                    m.death_time += 1;
                }
                // Hurt sounds of the damage above come before the ambient sound.
                events.append(&mut m.outbox);
                // Mob.baseTick: ambient sounds.
                if synced.alive() {
                    let roll = m.random.next_int_bound(1000).unwrap_or(999);
                    let t = m.ambient_timer;
                    // `ambientSoundTime++` and `-getAmbientSoundInterval()`, in int arithmetic.
                    m.ambient_timer = m.ambient_timer.wrapping_add(1);
                    if roll < t {
                        let ridden =
                            m.rider.is_some() || w.rides.first_passenger(base.id.get()).is_some();
                        m.ambient_timer = m.ambient_interval(ridden).wrapping_neg();
                        crate::mobs::entity_sounds::ambient(m, base, synced.read(), w, events);
                    }
                }
                // Entity.baseTick ends with Leashable.tickLeash.
                crate::mobs::leash::tick(m, base, synced.read(), w, events);
                return BaseTick::Done;
            }
        };
    }
}
/// `aiStep`'s freezing (see `inventory_tick.rs`), after movement and the block walk and before cramming and the water's hurt, on `isInPowderSnow` as the tick's block walk left it (`m.in_powder_snow`).
pub(super) fn freeze_tick(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    let in_snow = m.in_powder_snow;
    if !in_snow && synced.ticks_frozen() == 0 {
        return;
    }
    let can_freeze = can_freeze(m, w);
    if !in_snow || !can_freeze {
        synced.set_ticks_frozen(synced.ticks_frozen().wrapping_sub(2).max(0));
    }
    if base.tick_count.is_multiple_of(40) && synced.is_fully_frozen() && can_freeze {
        m.damage(base, synced, level, 1.0, Damage::of(DamageKind::Freeze));
        // Enderman.hurtServer and Shulker.hurtServer teleport inside the hurt (#1697).
        hurt_teleports(m, base, synced, w, events);
    }
}
