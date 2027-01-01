//! Resident-world landing, registered block reactions and fall-damage requests.
//! Health, sound/particle playback and network delivery remain event consumers.
use crate::{
    Result,
    collisions::SceneCollisions,
    motion::{MotionEvent, MotionWorld},
};
use std::{collections::BTreeMap, fs, path::Path};
use sunrise_core::{
    geometry::{Aabb, Vec3, VoxelShape},
    position::BlockPos,
    random::RandomSource,
};
use sunrise_world::native_load_context::LoopContext;
use sunrise_world::{
    block_entity_push::BlockPushWorld,
    block_landing::{
        BlockFall, BlockLandingRegistry, BlockLandingWorld, DamageSourceOwner, FallDamageCall,
        FallDamageTail, FallDefinition, FarmlandTrample, LandingDamage, LandingDefinition,
        LandingEntityKind, LandingEvent, LandingSound,
    },
    entity_obstruction::EntityIdentity,
    fall_damage::FallDamageWorld,
    living_fall::{self, LivingFallWorld},
    living_landing::LivingLandingWorld,
    movement_properties::MovementProperties,
    registry::BlockStateId,
};

/// A living entity is about to handle a fall (`LivingFallEvent`). Mods may
/// change the distance and damage multiplier, or cancel fall handling.
#[inline(never)]
pub fn native_living_fall(
    context: &LoopContext,
    entity: u32,
    kind: &str,
    distance: &mut f64,
    multiplier: &mut f32,
    cancel: &mut bool,
) {
    crate::native_client_hooks::living_fall(context, entity, kind, distance, multiplier, cancel);
}

pub fn load(root: &Path, properties: &MovementProperties<'_>) -> Result<BlockLandingRegistry> {
    // LOOKUP
    let raw: BTreeMap<String, serde_json::Value> =
        serde_json::from_slice(&fs::read(root.join("landing-definitions.json"))?)?;
    // LOOKUP
    let mut definitions = BTreeMap::new();
    // ORDER-FREE: each definition is keyed by block name, so file order never shows.
    for (name, d) in raw {
        let float = |key: &str| -> Result<f32> {
            Ok(f32::from_bits(u32::from_str_radix(
                d[key].as_str().ok_or("missing landing float")?,
                16,
            )?))
        };
        let fall = match d["fall"].as_str().ok_or("missing landing family")? {
            "Block" => FallDefinition::Default,
            "HayBlock" => FallDefinition::Hay,
            "HoneyBlock" => FallDefinition::Honey {
                volume: float("volume")?,
                pitch: float("pitch")?,
            },
            "SlimeBlock" => FallDefinition::Slime,
            "PowderSnowBlock" => FallDefinition::PowderSnow,
            "PointedDripstoneBlock" => FallDefinition::PointedDripstone,
            "FarmlandBlock" => FallDefinition::Farmland {
                base_block: d["base"].as_str().ok_or("missing farmland base")?.into(),
            },
            "TurtleEggBlock" => FallDefinition::TurtleEgg,
            _ => return Err("unsupported landing family".into()),
        };
        definitions.insert(
            name,
            LandingDefinition {
                fall,
                shelf_mushroom_bounce: d["bounce"].as_bool().ok_or("missing bounce flag")?,
            },
        );
    }
    Ok(BlockLandingRegistry::new(properties, &definitions)?)
}
#[derive(Clone, Copy, Debug)]
pub enum SceneSound {
    Block(LandingSound),
    SmallFall,
    BigFall,
}
impl SceneSound {
    /// The sound event of `LivingEntity.getFallDamageSound` for a player, if
    /// this is one of the two fall sounds.
    pub fn player_fall_sound(self) -> Option<&'static str> {
        match self {
            Self::BigFall => Some("minecraft:entity.player.big_fall"),
            Self::SmallFall => Some("minecraft:entity.player.small_fall"),
            Self::Block(_) => None,
        }
    }
    /// The sound event a block plays where it is (`Level.playSound(null, pos,
    /// ..)`, which every player hears), if this is one: a turtle egg breaking
    /// (`TurtleEggBlock.decreaseEggs`), a shelf mushroom bouncing.
    pub fn block_sound(self) -> Option<&'static str> {
        match self {
            Self::Block(LandingSound::TurtleEggBreak) => Some("minecraft:entity.turtle.egg_break"),
            Self::Block(LandingSound::ShelfMushroomBounce) => {
                Some("minecraft:block.shelf_mushroom.bounce")
            }
            _ => None,
        }
    }
    /// `HoneyBlock.fallOn`: `entity.playSound` of the slide, and of the block's
    /// own fall sound when the landing still hurts. A player's `playSound`
    /// skips that player; their client plays the same event itself.
    pub fn honey_landing_sound(self) -> Option<&'static str> {
        match self {
            Self::Block(LandingSound::HoneySlide) => Some("minecraft:block.honey_block.slide"),
            Self::Block(LandingSound::HoneyFall) => Some("minecraft:block.honey_block.fall"),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::SmallFall => "small",
            Self::BigFall => "big",
            Self::Block(v) => match v {
                LandingSound::HoneySlide => "honey-slide",
                LandingSound::HoneyFall => "honey-fall",
                LandingSound::TurtleEggBreak => "egg-break",
                LandingSound::ShelfMushroomBounce => "mushroom",
            },
        }
    }
}
/// `HoneyBlock.showParticles`: a slide (entity event 53) sheds 5 honey-block
/// crumbs, a landing (entity event 54) sheds 10.
pub fn honey_particle_count(event: i8) -> Option<u32> {
    match event {
        53 => Some(5),
        54 => Some(10),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
pub enum FallEvent {
    Particles {
        state: BlockStateId,
        position: Vec3,
        count: i32,
        speed: f64,
    },
    HitGround {
        position: Vec3,
        state: BlockStateId,
    },
    Statistic(i32),
    /// `Player.causeFallDamage` returned early for a player who may fly: the
    /// fall's distance and damage multiplier (`PlayerFlyableFallEvent`).
    FlyableFall {
        distance: f64,
        multiplier: f32,
    },
    Damage {
        source: LandingDamage,
        amount: f32,
    },
    Sound {
        sound: SceneSound,
        position: Option<BlockPos>,
        volume: f32,
        pitch: f32,
    },
    BlockFallSound {
        position: BlockPos,
        state: BlockStateId,
    },
    Broadcast(u8),
    Write {
        position: BlockPos,
        /// The block it replaced, so a mod that cancels the change
        /// (`native_entity_change_block_pre`) can have it put back.
        from: BlockStateId,
        state: BlockStateId,
        flags: u32,
    },
    Destroy {
        position: BlockPos,
        drops: bool,
        /// The block it destroyed, for `Level.destroyBlock`'s level event 2001.
        state: BlockStateId,
    },
    BlockEvent {
        kind: LandingEvent,
        position: BlockPos,
        state: BlockStateId,
        with_entity: bool,
    },
    LevelEvent {
        event: i32,
        position: BlockPos,
        data: i32,
    },
}
impl FallEvent {
    /// Exact-bit diagnostic representation shared by the headless scene probe.
    pub fn trace(self) -> String {
        fn p(v: BlockPos) -> String {
            format!("{},{},{}", v.x, v.y, v.z)
        }
        fn v(v: Vec3) -> String {
            format!(
                "{:016x},{:016x},{:016x}",
                v.x.to_bits(),
                v.y.to_bits(),
                v.z.to_bits()
            )
        }
        match self {
            Self::Particles {
                state,
                position,
                count,
                speed,
            } => format!(
                "particles {} {} {} {:016x}",
                state.0,
                v(position),
                count,
                speed.to_bits()
            ),
            Self::HitGround { position, state } => format!("hit {} {}", v(position), state.0),
            Self::Statistic(n) => format!("stat {n}"),
            Self::FlyableFall {
                distance,
                multiplier,
            } => format!(
                "flyable {:016x} {:08x}",
                distance.to_bits(),
                multiplier.to_bits()
            ),
            Self::Damage { source, amount } => format!(
                "damage {} {:08x}",
                if source == LandingDamage::Fall {
                    "fall"
                } else {
                    "stalagmite"
                },
                amount.to_bits()
            ),
            Self::Sound {
                sound,
                position,
                volume,
                pitch,
            } => format!(
                "sound {} {} {:08x} {:08x}",
                sound.name(),
                position.map_or_else(|| "entity".into(), p),
                volume.to_bits(),
                pitch.to_bits()
            ),
            Self::BlockFallSound { .. } => "block-fall-sound".into(),
            Self::Broadcast(event) => format!("broadcast {event}"),
            Self::Write {
                position,
                state,
                flags,
                ..
            } => format!("write {} {} {}", p(position), state.0, flags),
            Self::Destroy {
                position, drops, ..
            } => format!("destroy {} {}", p(position), drops),
            Self::BlockEvent {
                kind,
                position,
                state,
                with_entity,
            } => format!(
                "event {} {} {} {}",
                if kind == LandingEvent::BlockChange {
                    "change"
                } else {
                    "destroy"
                },
                p(position),
                state.0,
                with_entity
            ),
            Self::LevelEvent {
                event,
                position,
                data,
            } => format!("level-event {} {} {}", event, p(position), data),
        }
    }
}
impl MotionWorld<'_, '_, '_> {
    fn mod_block_fall(
        &mut self,
        state: BlockStateId,
        position: BlockPos,
        distance: f64,
        multiplier: f32,
    ) -> (f64, f32) {
        crate::block_contact::fall(
            &mut crate::health::DamageLevel::of(
                &mut *self.scene,
                self.game_time,
                self.assets.registry,
                self.tag_items,
                self.block_registries,
                self.damage_hooks,
                self.damage_tags,
                &crate::mobs::EmptyRides,
            ),
            crate::block_contact::Contact {
                entity: self.player.entity_id,
                kind: "minecraft:player",
                state,
                position,
            },
            distance,
            multiplier,
        )
    }
    fn fall_event(&mut self, event: FallEvent) {
        self.player.events.push(MotionEvent::Fall(event));
    }
    fn player_fall_damage(
        &mut self,
        distance: f64,
        multiplier: f32,
        source: LandingDamage,
        contact: Option<(BlockStateId, BlockPos, f64)>,
    ) -> Result<bool> {
        // Player.causeFallDamage exempts players with the mayfly ability,
        // including creative players who are currently walking.
        if self.player.may_fly {
            if let Some((state, position, original_distance)) = contact {
                self.mod_block_fall(state, position, original_distance, 0.0);
            }
            // Only for mods' `player_flyable_fall`: without them the landing
            // stays as vanilla traces it.
            if !self.player.replaying && crate::native_client_hooks::has_mods() {
                self.fall_event(FallEvent::FlyableFall {
                    distance,
                    multiplier,
                });
            }
            return Ok(false);
        }
        // Record centimeters before delegating to LivingEntity.
        if distance >= 2.0 || distance.is_nan() {
            let scaled = distance * 100.0;
            let floor = scaled.floor();
            let rounded = (if scaled - floor >= 0.5 {
                floor + 1.0
            } else {
                floor
            }) as i64;
            self.fall_event(FallEvent::Statistic(rounded as i32));
        }
        let mut distance = distance;
        let mut multiplier = multiplier;
        let mut cancel = false;
        if !self.player.replaying {
            native_living_fall(
                self.loop_context,
                self.player.entity_id as u32,
                "minecraft:player",
                &mut distance,
                &mut multiplier,
                &mut cancel,
            );
        }
        // A canceled fall still lands on the block (`Block.fallOn`).
        if cancel {
            if let Some((state, position, original_distance)) = contact {
                self.mod_block_fall(state, position, original_distance, 0.0);
            }
            return Ok(false);
        }
        living_fall::cause_living_fall_damage(
            &mut FallCall {
                world: self,
                source,
                contact,
            },
            distance,
            multiplier,
        )
    }
    /// `Entity.propagateFallToPassengers`: the call on this player, whose
    /// vehicle fell `distance` blocks at `multiplier`, so the player takes
    /// `Player.causeFallDamage` of it.
    pub fn cause_mount_fall(&mut self, distance: f64, multiplier: f32) -> Result<bool> {
        BlockLandingWorld::cause_fall_damage(self, distance, multiplier, LandingDamage::Fall)
    }
}
/// The owner must handle the trample or settle the hurt before the landing can continue.
pub enum PlayerLandingPause {
    Trample(FarmlandTrample),
    Damage(PlayerLandingTail),
}

/// The selected block reaction and ground-hit tail, with no borrow of the player or level.
pub struct PlayerLandingTail {
    state: BlockStateId,
    tail: FallDamageTail,
    damaged: bool,
}

impl MotionWorld<'_, '_, '_> {
    pub(crate) fn block_fall(
        &mut self,
        state: BlockStateId,
        position: BlockPos,
        distance: f64,
        handoff: bool,
    ) -> Result<Option<PlayerLandingPause>> {
        match self
            .resources
            .landing
            .begin_fall_on(
                self,
                state,
                position,
                LandingEntityKind::Player,
                distance,
                handoff,
            )
            .map_err(|err| err.to_string())?
        {
            BlockFall::Done => {
                // Some landing rules never call causeFallDamage.
                if crate::block_contact::fall_listens(state) {
                    self.mod_block_fall(state, position, distance, 0.0);
                }
                Ok(None)
            }
            BlockFall::Trample(trample) => Ok(Some(PlayerLandingPause::Trample(trample))),
            BlockFall::Damage(call) => self
                .apply_block_fall_damage(state, position, distance, call, handoff)
                .map(|tail| tail.map(PlayerLandingPause::Damage)),
        }
    }

    fn apply_block_fall_damage(
        &mut self,
        state: BlockStateId,
        position: BlockPos,
        distance: f64,
        call: FallDamageCall,
        handoff: bool,
    ) -> Result<Option<PlayerLandingTail>> {
        let contact =
            crate::block_contact::fall_listens(state).then_some((state, position, distance));
        let previous = std::mem::replace(&mut self.player.block_landing, contact);
        let was_dead = self.player.health.dead;
        let damaged = call.apply(self);
        self.player.block_landing = previous;
        let damaged = damaged.map_err(|err| err.to_string())?;
        let tail = call.tail();
        // Death still needs its owner when no mod listens to Post.
        if handoff && (self.hit_needs_owner() || (!was_dead && self.player.health.dead)) {
            return Ok(Some(PlayerLandingTail {
                state,
                tail,
                damaged,
            }));
        }
        tail.after_hurt(self, damaged)
            .map_err(|err| err.to_string())?;
        Ok(None)
    }

    /// Resume `FarmlandBlock.fallOn` after the game's lift and write (or refusal),
    /// still using the original block's superclass call and part contact.
    pub fn finish_trample_fall(
        &mut self,
        trample: FarmlandTrample,
    ) -> Result<Option<PlayerLandingTail>> {
        let tail = self.apply_block_fall_damage(
            trample.state,
            trample.position,
            trample.distance,
            trample.damage_call(),
            true,
        )?;
        if tail.is_none() {
            sunrise_world::living_landing::finish_living_landing(self, trample.state)?;
        }
        Ok(tail)
    }

    /// Finish the selected block reaction and the ground hit after death or protection and Post.
    pub fn finish_guest_landing(&mut self, tail: PlayerLandingTail) -> Result<()> {
        tail.tail
            .after_hurt(self, tail.damaged)
            .map_err(|err| err.to_string())?;
        sunrise_world::living_landing::finish_living_landing(self, tail.state)
    }
}
impl FallDamageWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    type State = BlockStateId;
    fn is_in_water(&mut self) -> Result<bool> {
        Ok(self.player.fluids.was_touching_water)
    }
    fn fall_distance(&self) -> f64 {
        self.player.fall_distance
    }
    fn set_fall_distance(&mut self, value: f64) {
        self.player.fall_distance = value;
    }
    fn fall_on(&mut self, state: BlockStateId, position: BlockPos, distance: f64) -> Result<()> {
        self.block_fall(state, position, distance, false)
            .map(|_| ())
    }

    fn position(&self) -> Vec3 {
        self.player.position
    }
    fn supporting_block(&self) -> Option<BlockPos> {
        self.player.ground.supporting_block
    }
    fn block_state(&mut self, p: BlockPos) -> Result<BlockStateId> {
        Ok(self.scene.block(p.x, p.y, p.z))
    }
    fn hit_ground(&mut self, position: Vec3, state: BlockStateId) -> Result<()> {
        self.fall_event(FallEvent::HitGround { position, state });
        Ok(())
    }
    fn reset_fall_distance(&mut self) -> Result<()> {
        self.player.reset_fall_distance();
        Ok(())
    }
}
impl LivingLandingWorld for MotionWorld<'_, '_, '_> {
    fn update_fluid_interaction(&mut self) -> Result<bool> {
        self.update_fluids()
    }
    fn is_server_level(&self) -> bool {
        true
    }
    fn on_changed_block(&mut self, _: BlockPos) -> Result<()> {
        Ok(())
    } // empty equipment
    fn safe_fall_distance(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:safe_fall_distance")
    }
    fn state_is_air(&mut self, state: BlockStateId) -> Result<bool> {
        Ok(self.scene.is_air(state))
    }
    fn block_position(&mut self) -> Result<BlockPos> {
        Ok(BlockPos::containing(self.player.position))
    }
    fn landing_particles(
        &mut self,
        state: BlockStateId,
        position: Vec3,
        count: i32,
        speed: f64,
    ) -> Result<()> {
        self.fall_event(FallEvent::Particles {
            state,
            position,
            count,
            speed,
        });
        Ok(())
    }
    fn clear_last_climbable_position(&mut self) {
        self.player.last_climbable = None;
    }
}
impl BlockPushWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn collision_shape(&mut self, state: BlockStateId, p: BlockPos) -> Result<VoxelShape> {
        let mut world = SceneCollisions {
            world: self.scene,
            binding: self.collision_binding,
            subject: None,
        };
        self.collision_binding
            .collision_shape(&mut world, state, [p.x, p.y, p.z])
            .map_err(|e| e.to_string().into())
    }
    fn entities(&mut self, bounds: Aabb) -> Result<Vec<EntityIdentity>> {
        Ok(if bounds.intersects(self.player.bounds()) {
            vec![EntityIdentity(0)]
        } else {
            vec![]
        })
    }
    fn entity_bounds(&self, _: EntityIdentity) -> Aabb {
        self.player.bounds()
    }
    fn teleport_relative(&mut self, _: EntityIdentity, movement: Vec3) -> Result<()> {
        self.player.position = Vec3::new(
            self.player.position.x + movement.x,
            self.player.position.y + movement.y,
            self.player.position.z + movement.z,
        );
        Ok(())
    }
}
impl BlockLandingWorld for MotionWorld<'_, '_, '_> {
    type DamageSource = LandingDamage;
    type Sound = SceneSound;
    fn is_server_level(&self) -> bool {
        // A remote client's world is a client level: it never tramples,
        // the server's block change and teleport do it (FarmlandBlock.fallOn
        // and TurtleEggBlock.fallOn check `level instanceof ServerLevel`).
        !self.player.client_side
    }
    fn is_client_side(&mut self) -> Result<bool> {
        Ok(self.player.client_side)
    }
    fn random_float(&mut self) -> Result<f32> {
        Ok(self.player.random.next_float())
    }
    fn random_int(&mut self, bound: i32) -> Result<i32> {
        Ok(self.player.random.next_int_bound(bound)?)
    }
    fn under_spawn_protection(&mut self, _: BlockPos) -> Result<bool> {
        Ok(false)
    }
    fn mob_griefing(&mut self) -> Result<bool> {
        Ok(true)
    }
    fn entity_dimensions(&self) -> (f32, f32) {
        (self.player.dimensions.width, self.player.dimensions.height)
    }
    fn suppressing_bounce(&mut self) -> Result<bool> {
        Ok(self.player.shift_key_down)
    }
    fn damage_source(
        &mut self,
        _: DamageSourceOwner,
        kind: LandingDamage,
    ) -> Result<LandingDamage> {
        Ok(kind)
    }
    fn cause_fall_damage(
        &mut self,
        distance: f64,
        multiplier: f32,
        source: LandingDamage,
    ) -> Result<bool> {
        let contact = self.player.block_landing.take();
        self.player_fall_damage(distance, multiplier, source, contact)
    }
    fn known_sound(&self, s: LandingSound) -> SceneSound {
        SceneSound::Block(s)
    }
    fn living_fall_sound(&mut self, big: bool) -> Result<SceneSound> {
        Ok(if big {
            SceneSound::BigFall
        } else {
            SceneSound::SmallFall
        })
    }
    fn entity_sound(&mut self, sound: SceneSound, volume: f32, pitch: f32) -> Result<()> {
        self.fall_event(FallEvent::Sound {
            sound,
            position: None,
            volume,
            pitch,
        });
        Ok(())
    }
    fn block_sound(
        &mut self,
        position: BlockPos,
        sound: SceneSound,
        volume: f32,
        pitch: f32,
    ) -> Result<()> {
        self.fall_event(FallEvent::Sound {
            sound,
            position: Some(position),
            volume,
            pitch,
        });
        Ok(())
    }
    fn broadcast_entity_event(&mut self, event: u8) -> Result<()> {
        self.fall_event(FallEvent::Broadcast(event));
        Ok(())
    }
    fn destroy_block(&mut self, position: BlockPos, drops: bool) -> Result<bool> {
        let air = self
            .assets
            .registry
            .default_state("minecraft:air")
            .ok_or("missing air")?;
        let state = self.scene.block(position.x, position.y, position.z);
        self.scene.set(position.x, position.y, position.z, air)?;
        self.fall_event(FallEvent::Destroy {
            position,
            drops,
            state,
        });
        Ok(true)
    }
    fn set_block(&mut self, position: BlockPos, state: BlockStateId, flags: u32) -> Result<bool> {
        let from = self.scene.block(position.x, position.y, position.z);
        self.scene.set(position.x, position.y, position.z, state)?;
        self.fall_event(FallEvent::Write {
            position,
            from,
            state,
            flags,
        });
        Ok(true)
    }
    fn block_event(
        &mut self,
        kind: LandingEvent,
        position: BlockPos,
        state: BlockStateId,
        with_entity: bool,
    ) -> Result<()> {
        self.fall_event(FallEvent::BlockEvent {
            kind,
            position,
            state,
            with_entity,
        });
        Ok(())
    }
    fn level_event(&mut self, event: i32, position: BlockPos, data: i32) -> Result<()> {
        self.fall_event(FallEvent::LevelEvent {
            event,
            position,
            data,
        });
        Ok(())
    }
}
struct FallCall<'a, 'p, 'w, 'r> {
    world: &'a mut MotionWorld<'p, 'w, 'r>,
    source: LandingDamage,
    contact: Option<(BlockStateId, BlockPos, f64)>,
}
impl LivingFallWorld for FallCall<'_, '_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    type Sound = SceneSound;
    fn impact_position(&self) -> Option<Vec3> {
        self.world.player.impulse.impact_position
    }
    fn y(&self) -> f64 {
        self.world.player.position.y
    }
    fn reset_impulse(&mut self) -> Result<()> {
        self.world.player.impulse.reset();
        Ok(())
    }
    fn try_reset_impulse(&mut self) -> Result<()> {
        self.world.player.impulse.try_reset();
        Ok(())
    }
    fn immune_to_fall_damage(&mut self) -> Result<bool> {
        Ok(false)
    } // player type
    fn propagate_fall_to_passengers(&mut self, _: f64, _: f32) -> Result<()> {
        Ok(())
    } // no passengers
    fn safe_fall_distance(&mut self) -> Result<f64> {
        self.world.player.attribute("minecraft:safe_fall_distance")
    }
    fn fall_damage_multiplier(&mut self) -> Result<f64> {
        self.world
            .player
            .attribute("minecraft:fall_damage_multiplier")
    }
    fn modify_fall(&mut self, distance: f64, multiplier: f32) -> Result<(f64, f32)> {
        Ok(self
            .contact
            .map_or((distance, multiplier), |(state, position, _)| {
                self.world
                    .mod_block_fall(state, position, distance, multiplier)
            }))
    }
    fn fall_sound(&mut self, big: bool) -> Result<SceneSound> {
        self.world.living_fall_sound(big)
    }
    fn play_fall_sound(&mut self, sound: SceneSound) -> Result<()> {
        self.world.entity_sound(sound, 1.0, 1.0)
    }
    /// `LivingEntity.playBlockFallSound`. The server keeps no Silent flag for a player,
    /// so its `isSilent()` return is the landing client's (`remote::fall_sound`).
    fn play_block_fall_sound(&mut self) -> Result<()> {
        let p = self.world.player.position;
        let position = BlockPos::containing(Vec3::new(p.x, p.y - 0.20000000298023224, p.z));
        let state = self.world.scene.block(position.x, position.y, position.z);
        if !self.world.scene.is_air(state) {
            self.world
                .fall_event(FallEvent::BlockFallSound { position, state });
        }
        Ok(())
    }
    fn hurt(&mut self, amount: f32) -> Result<()> {
        self.world.fall_event(FallEvent::Damage {
            source: self.source,
            amount,
        });
        let resources = self.world.health;
        let rules = self.world.health_rules;
        self.world.player.hurt(
            &mut crate::health::DamageLevel::of(
                self.world.scene,
                self.world.game_time,
                self.world.assets.registry,
                self.world.tag_items,
                self.world.block_registries,
                self.world.damage_hooks,
                self.world.damage_tags,
                &crate::mobs::EmptyRides,
            )
            .with_player_equipment(self.world.side.player_equipment())
            .with_reads(self.world.side.hit_reads()),
            resources,
            rules,
            resources.landing_source(self.source),
            amount,
        )?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fall_sounds_map_to_player_events() {
        assert_eq!(
            SceneSound::BigFall.player_fall_sound(),
            Some("minecraft:entity.player.big_fall")
        );
        assert_eq!(
            SceneSound::SmallFall.player_fall_sound(),
            Some("minecraft:entity.player.small_fall")
        );
        assert_eq!(
            SceneSound::Block(LandingSound::HoneyFall).player_fall_sound(),
            None
        );
    }

    /// The sounds a block plays where it is; the honey block's are the
    /// entity's own (`Entity.playSound`) and the fall sounds the player's.
    #[test]
    fn block_sounds_map_to_block_events() {
        assert_eq!(
            SceneSound::Block(LandingSound::TurtleEggBreak).block_sound(),
            Some("minecraft:entity.turtle.egg_break")
        );
        assert_eq!(
            SceneSound::Block(LandingSound::ShelfMushroomBounce).block_sound(),
            Some("minecraft:block.shelf_mushroom.bounce")
        );
        assert_eq!(
            SceneSound::Block(LandingSound::HoneySlide).block_sound(),
            None
        );
        assert_eq!(SceneSound::BigFall.block_sound(), None);
    }

    /// `HoneyBlock.fallOn` plays the slide, then the block's fall sound when
    /// the landing hurts. `showSlideParticles` is entity event 53 (5 crumbs);
    /// `showJumpParticles` is entity event 54 (10).
    #[test]
    fn a_honey_landing_names_its_sounds_and_particle_counts() {
        assert_eq!(
            SceneSound::Block(LandingSound::HoneySlide).honey_landing_sound(),
            Some("minecraft:block.honey_block.slide")
        );
        assert_eq!(
            SceneSound::Block(LandingSound::HoneyFall).honey_landing_sound(),
            Some("minecraft:block.honey_block.fall")
        );
        assert_eq!(SceneSound::SmallFall.honey_landing_sound(), None);
        assert_eq!(honey_particle_count(53), Some(5));
        assert_eq!(honey_particle_count(54), Some(10));
        assert_eq!(honey_particle_count(46), None);
    }
}
