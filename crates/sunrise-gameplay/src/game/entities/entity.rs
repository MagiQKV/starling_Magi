use super::commands::Target;
use super::persist::ChunkKey;
use std::collections::HashSet;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::nbt::Tag;
use sunrise_core::position::BlockPos;
use sunrise_core::random::EntityRandom;
use sunrise_core::random::RandomSource as _;
use sunrise_gameplay_common::game::entity::{Entity, armor_stand_size};
use sunrise_gameplay_common::game::entity_common::item_can_burn;
use sunrise_gameplay_common::game::native_entity_refs_common::{
    NativeEntityRefsCommonGameExt1 as _, NativeEntityRefsCommonGameExt5 as _,
};
use sunrise_gameplay_common::game::resident_memory::{is_removal_pending, resolve_entity_key};
use sunrise_gameplay_common::game::{
    FallingBlock, boats_common::Boat, fireworks::Rocket, minecarts::Minecart, tnt_common::PrimedTnt,
};
use sunrise_sim::entities::{ArmorStand, ExperienceOrb, ItemEntity};
use sunrise_sim::projectiles::{Projectile, ProjectileKind};
use sunrise_sim::store::base::{EntityBase, u128_to_uuid};
use sunrise_sim::store::entity_store::SyncBits;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::thrown_trident::ThrownTrident;

/// The store key of the live non-player entity `id` in the level in place.
fn entity_key_of(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

/// The entity random of the live item or projectile `id`, which its tick keeps in the store.
fn entity_random_of(lp: &mut crate::game::server_side::ServerTurn, id: u32) -> &mut EntityRandom {
    let key = entity_key_of(lp, id).expect("a live entity has a store key");
    lp.common
        .lv
        .store
        .random_mut(key)
        .expect("a live entity keeps its random")
}

/// The loose motion of an item mid-tick, which the tick commits to its base once it ends.
pub struct ItemMotion<'a> {
    pub id: u32,
    pub pos: Vec3,
    pub vel: &'a mut Vec3,
    pub fall: &'a mut f64,
    pub fire: &'a mut i32,
    pub ticks: u32,
}

/// The loose motion of a projectile mid-tick: its place, motion and entity random.
pub struct ProjectileMotion<'a> {
    pub id: u32,
    pub pos: Vec3,
    pub vel: &'a mut Vec3,
    pub random: &'a mut EntityRandom,
}

/// What `Entity.thunderHit` does to a kind: it sets the entity on fire and
/// calls `hurtServer(lightning_bolt, 5)`, so a kind whose `hurtServer` does
/// nothing (projectiles, rockets, TNT, falling blocks, armor stands here) stays
/// untouched. A strike runs the stages in this order.
pub(in crate::game::server_side) trait ServerEntity: Entity {
    /// The kind's serializer overlays its object-owned attachments itself (for
    /// recursive object trees); the common save walk must not encode them twice.
    #[allow(dead_code)]
    const SERIALIZES_ATTACHMENTS: bool = false;
    /// The entity type's registry key, written once at construction into the entity's base kind.
    // Not `expect`: the staged SDK build makes this trait public, where the lint never fires.
    #[allow(dead_code, reason = "consumed by typed entity hooks and tick walk")]
    fn type_key(&self) -> mod_api::EntityTypeKey;
    /// Saves entity `index` of this kind into its chunk's entity list: the
    /// chunk and the NBT when it lies in `keys` and is saved with its chunk.
    /// Required, so a new kind states how it saves.
    #[allow(dead_code)]
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)>;
    /// Loads a saved entity whose type id is `kind` as this kind and joins it to
    /// the world, or hands `tag` back when `kind` is not one this kind loads.
    /// Required, so a new kind states how it loads: it cannot be saved and then
    /// dropped silently on the way back in.
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag>;
    /// Width and height of the box a portal sweep follows, or None for a kind
    /// the game does not carry through portals (so far falling blocks; fishing
    /// hooks are off the walk, and `FishingHook.canUsePortal` is false in
    /// vanilla).
    fn portal_size(&self) -> Option<(f32, f32)> {
        None
    }
    /// Whether [`Self::portal_size`] is Some, without working the size out (a
    /// mob's depends on its age, scale and pose).
    fn sweeps_portals(&self) -> bool {
        self.portal_size().is_some()
    }
    /// `Entity.canUsePortal(false)` for a kind in `portal_size`. A kind that
    /// cannot stays tracked, so its cooldown and process run out.
    fn can_use_portal(
        &self,
        _base: &EntityBase,
        _lp: &crate::game::server_side::ServerTurn,
        _game: &crate::game::ServerGame<'_>,
    ) -> bool {
        true
    }
    /// Whether movement applies portal block effects before Entity's base tick.
    fn portal_after_move(&self) -> bool {
        false
    }
    /// Where it stood at the start of its tick, for the kinds that store it
    /// (None: `portals.before` has it).
    fn portal_from(&self) -> Option<Vec3> {
        None
    }
    /// Whether this tick's movement can have entered a portal block: a stuck
    /// arrow or a trident in the ground that did not move enters none.
    fn portal_sweeps(&self, _base: &EntityBase) -> bool {
        true
    }
}

/// Whether this projectile still lives its list's tick: an arrow's state was
/// not removed. A thrown projectile leaves its list through the batch's own
/// keep flags, not a field of its own.
pub(in crate::game::server_side) fn shot_alive(shot: &Projectile) -> bool {
    !shot.destroyed && shot.arrow.as_ref().is_none_or(|a| !a.removed)
}

/// The item's view of the shared inside walk: its box, its life, the batch's
/// blocks, and the part's contact, fired mid-walk over a lent level. An item
/// has no per-block vanilla arms of its own in the walk: its fire, lava and
/// cactus contacts are its own tick's (`ItemEntity::environment_tick`), kept
/// where they were.
pub(in crate::game) struct ItemInside<'a, 'g> {
    pub(in crate::game) game: &'a mut crate::game::ServerGame<'g>,
    pub(in crate::game) item: &'a mut ItemEntity,
    pub(in crate::game) id: u32,
    pub(in crate::game) pos: Vec3,
    pub lp: &'a mut crate::game::server_side::ServerTurn,
}

impl sunrise_sim::block_contact::InsideWalk for ItemInside<'_, '_> {
    type Effects = mod_api::InsideEffects;
    type Error = ();
    fn bounds_at(&self, at: Vec3) -> Aabb {
        let b = self.item.bounds_at(self.pos);
        let d = at.subtract(self.pos);
        Aabb::new(
            b.min_position().add_vector(d),
            b.max_position().add_vector(d),
        )
    }
    fn is_alive(&self) -> bool {
        self.item.health > 0
    }
    fn block(&self, at: sunrise_core::position::BlockPos) -> sunrise_world::registry::BlockStateId {
        self.lp.common.lv.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: sunrise_world::registry::BlockStateId) -> bool {
        self.game.pack.assets.registry.state(state).is_none_or(|d| {
            matches!(
                d.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        })
    }
    fn inside_shape(
        &mut self,
        state: sunrise_world::registry::BlockStateId,
        at: BlockPos,
    ) -> sunrise_sim::block_contact::InsideShape {
        self.game.common.pack.assets.registry.state(state).map_or(
            sunrise_sim::block_contact::InsideShape::Full,
            |def| {
                sunrise_sim::block_contact::cauldron_inside_shape(
                    self.game.common.collision,
                    state,
                    def,
                    at,
                )
            },
        )
    }
    fn collided_with_fluid(&self, at: BlockPos, from: Vec3, to: Vec3) -> bool {
        sunrise_sim::entities::swept_fluid_contact(
            &self.lp.common.lv.world,
            &self.game.common.res.motion().fluids,
            at,
            self.bounds_at(from),
            to.subtract(from),
        )
    }
    fn fluid_inside(
        &mut self,
        at: BlockPos,
        _: i32,
        effects: &mut mod_api::InsideEffects,
    ) -> Result<(), ()> {
        sunrise_sim::block_contact::queue_fluid_effects(
            effects,
            self.game
                .common
                .res
                .motion()
                .fluids
                .fluid(self.block(at))
                .kind(),
        );
        Ok(())
    }
    fn entity_inside(
        &mut self,
        at: sunrise_core::position::BlockPos,
        state: sunrise_world::registry::BlockStateId,
        _step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> std::result::Result<(), ()> {
        let id = self.id;
        self.game.fire_batch_inside(
            self.lp,
            id as i32,
            "minecraft:item",
            state,
            at,
            precise,
            effects,
        );
        let block = &*self.game.common.res.facts().get(state).name;
        sunrise_sim::block_contact::queue_block_effects(effects, block, state, at);
        if block == "minecraft:cactus" {
            self.game.hurt_lent_item_entity(
                &mut *self.lp,
                self.item,
                (id, self.pos),
                1.0,
                "minecraft:cactus",
                None,
                None,
                None,
            );
        }
        Ok(())
    }
}

/// The projectile's view of the shared inside walk, the item's shape of it.
/// `builtins` is set for the kinds whose own tick applies block effects
/// ([`Projectile::applies_block_effects`]): their fire, lava, water, cauldrons
/// and powder snow queue here. An arrow's run in its own collector, and llama
/// spit takes none, so the walk gives those only the parts' contacts.
pub(in crate::game) struct ProjectileInside<'a, 'g> {
    pub(in crate::game) game: &'a mut crate::game::ServerGame<'g>,
    pub(in crate::game) shot: &'a mut Projectile,
    pub(in crate::game) builtins: bool,
    pub(in crate::game) id: u32,
    pub(in crate::game) pos: Vec3,
    pub lp: &'a mut crate::game::server_side::ServerTurn,
}

impl sunrise_sim::block_contact::InsideWalk for ProjectileInside<'_, '_> {
    type Effects = mod_api::InsideEffects;
    type Error = ();
    fn bounds_at(&self, at: Vec3) -> Aabb {
        let b = self.shot.bounds_at(self.pos);
        let d = at.subtract(self.pos);
        Aabb::new(
            b.min_position().add_vector(d),
            b.max_position().add_vector(d),
        )
    }
    fn is_alive(&self) -> bool {
        shot_alive(self.shot)
    }
    fn block(&self, at: sunrise_core::position::BlockPos) -> sunrise_world::registry::BlockStateId {
        self.lp.common.lv.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: sunrise_world::registry::BlockStateId) -> bool {
        self.game.pack.assets.registry.state(state).is_none_or(|d| {
            matches!(
                d.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        })
    }
    fn inside_shape(
        &mut self,
        state: sunrise_world::registry::BlockStateId,
        at: BlockPos,
    ) -> sunrise_sim::block_contact::InsideShape {
        self.game.common.pack.assets.registry.state(state).map_or(
            sunrise_sim::block_contact::InsideShape::Full,
            |def| {
                sunrise_sim::block_contact::cauldron_inside_shape(
                    self.game.common.collision,
                    state,
                    def,
                    at,
                )
            },
        )
    }
    fn collided_with_fluid(&self, at: BlockPos, from: Vec3, to: Vec3) -> bool {
        self.builtins
            && sunrise_sim::entities::swept_fluid_contact(
                &self.lp.common.lv.world,
                &self.game.common.res.motion().fluids,
                at,
                self.bounds_at(from),
                to.subtract(from),
            )
    }
    fn fluid_inside(
        &mut self,
        at: BlockPos,
        _: i32,
        effects: &mut mod_api::InsideEffects,
    ) -> Result<(), ()> {
        sunrise_sim::block_contact::queue_fluid_effects(
            effects,
            self.game
                .common
                .res
                .motion()
                .fluids
                .fluid(self.block(at))
                .kind(),
        );
        Ok(())
    }
    fn entity_inside(
        &mut self,
        at: sunrise_core::position::BlockPos,
        state: sunrise_world::registry::BlockStateId,
        _step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> std::result::Result<(), ()> {
        let (id, kind) = (self.id, self.shot.entity_type());
        self.game
            .fire_batch_inside(self.lp, id as i32, kind, state, at, precise, effects);
        if self.builtins {
            let block = &*self.game.common.res.facts().get(state).name;
            sunrise_sim::block_contact::queue_block_effects(effects, block, state, at);
        }
        Ok(())
    }
}

/// Engine backing for [`mod_api::InsideEntityView`] while flushing an item's
/// `InsideEffects` collector.
struct ItemInsideAccess<'a, 'g> {
    game: &'a mut crate::game::ServerGame<'g>,
    item: &'a mut ItemEntity,
    motion: ItemMotion<'a>,
    pub lp: &'a mut crate::game::server_side::ServerTurn,
}

impl mod_api::InsideEntityAccess for ItemInsideAccess<'_, '_> {
    #[inline]
    fn id(&self) -> u32 {
        self.motion.id
    }

    #[inline]
    fn kind(&self) -> &str {
        "minecraft:item"
    }

    #[inline]
    fn is_alive(&self) -> bool {
        self.item.health > 0
    }

    #[inline]
    fn position(&self) -> [f64; 3] {
        [self.motion.pos.x, self.motion.pos.y, self.motion.pos.z]
    }

    #[inline]
    fn bounding_box(&self) -> [[f64; 3]; 2] {
        let b = self.item.bounds_at(self.motion.pos);
        let (lo, hi) = (b.min_position(), b.max_position());
        [[lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]]
    }

    #[inline]
    fn delta_movement(&self) -> [f64; 3] {
        [self.motion.vel.x, self.motion.vel.y, self.motion.vel.z]
    }

    #[inline]
    fn fire_ticks(&self) -> i32 {
        *self.motion.fire
    }

    #[inline]
    fn is_on_fire(&self) -> bool {
        *self.motion.fire > 0 && item_can_burn(self.game, self.item)
    }

    #[inline]
    fn fall_distance(&self) -> f64 {
        *self.motion.fall
    }

    #[inline]
    fn block_state(&self, pos: [i32; 3]) -> Option<mod_api::BlockState> {
        use sunrise_gameplay_common::game::api_values::TryIntoApi as _;
        let level = self.game.level(&*self.lp, self.lp.common.lv.dim().id())?;
        self.game
            .level_block_state(&*self.lp, level, pos)
            .and_then(|id| id.try_into_api().ok())
    }

    #[inline]
    fn push(&mut self, delta: [f64; 3]) -> bool {
        if !delta.iter().all(|v| v.is_finite()) {
            return false;
        }
        *self.motion.vel = self
            .motion
            .vel
            .add_vector(Vec3::new(delta[0], delta[1], delta[2]));
        true
    }

    #[inline]
    fn set_delta_movement(&mut self, velocity: [f64; 3]) -> bool {
        if !velocity.iter().all(|v| v.is_finite()) {
            return false;
        }
        *self.motion.vel = Vec3::new(velocity[0], velocity[1], velocity[2]);
        true
    }

    #[inline]
    fn make_stuck_in_block(&mut self, speed_multiplier: [f64; 3]) -> bool {
        if !speed_multiplier.iter().all(|v| v.is_finite()) {
            return false;
        }
        *self.motion.fall = 0.0;
        *self.motion.vel = Vec3::new(
            self.motion.vel.x * speed_multiplier[0],
            self.motion.vel.y * speed_multiplier[1],
            self.motion.vel.z * speed_multiplier[2],
        );
        true
    }

    #[inline]
    fn reset_fall_distance(&mut self) {
        *self.motion.fall = 0.0;
    }

    #[inline]
    fn set_remaining_fire_ticks(&mut self, ticks: i32) {
        *self.motion.fire = ticks;
    }

    #[inline]
    fn add_effect(&mut self, _effect: mod_api::EffectKey, _duration: i32, _amplifier: u8) -> bool {
        false
    }

    #[inline]
    fn hurt_with_source(
        &mut self,
        damage_type: &str,
        amount: f32,
        direct: Option<mod_api::EntityRef>,
        causing: Option<mod_api::EntityRef>,
    ) -> bool {
        let subject_pos = self.position();
        let id = self.motion.id;
        let Some((direct, causing, from)) = self.game.resolve_inside_damage_sources(
            self.lp,
            id,
            Target::Item(id),
            subject_pos,
            direct,
            causing,
        ) else {
            return false;
        };
        self.game.hurt_lent_item_entity(
            &mut *self.lp,
            self.item,
            (id, self.motion.pos),
            amount,
            damage_type,
            direct,
            causing,
            from,
        )
    }

    #[inline]
    fn set_block(&mut self, pos: [i32; 3], state: mod_api::BlockState) -> bool {
        use sunrise_gameplay_common::game::api_values::TryIntoEngine as _;
        let Some(level) = self.game.level(&*self.lp, self.lp.common.lv.dim().id()) else {
            return false;
        };
        let Ok(id) = state.try_into_engine(&*self.game) else {
            return false;
        };
        let flags = mod_api::BlockUpdateFlags::NEIGHBORS | mod_api::BlockUpdateFlags::CLIENTS;
        self.game
            .level_set_block(&mut *self.lp, level, pos, id, flags)
            .unwrap_or(false)
    }

    #[inline]
    fn destroy_block(&mut self, pos: [i32; 3], drop: bool) -> bool {
        let Some(level) = self.game.level(&*self.lp, self.lp.common.lv.dim().id()) else {
            return false;
        };
        self.game
            .level_destroy_block(&mut *self.lp, level, pos, drop, None, None, false)
            .is_some()
    }

    #[inline]
    fn apply_effect(&mut self, effect: mod_api::InsideEffect) {
        match effect {
            mod_api::InsideEffect::Extinguish => {
                *self.motion.fire = (*self.motion.fire).min(0);
            }
            mod_api::InsideEffect::FireIgnite => {
                if item_can_burn(self.game, self.item) {
                    if *self.motion.fire < 0 {
                        *self.motion.fire += 1;
                    }
                    if *self.motion.fire >= 0 {
                        *self.motion.fire = (*self.motion.fire).max(160);
                    }
                }
            }
            mod_api::InsideEffect::LavaIgnite => {
                if item_can_burn(self.game, self.item) {
                    *self.motion.fire = (*self.motion.fire).max(300);
                }
            }
            mod_api::InsideEffect::Freeze | mod_api::InsideEffect::ClearFreeze => {}
        }
    }

    #[inline]
    fn apply_builtin(&mut self, action: mod_api::__private::BuiltinInsideAction) {
        use mod_api::__private::BuiltinInsideAction as Action;
        match action {
            Action::PowderSnowMelt(pos) => {
                if self.is_on_fire()
                    && self.game.can_entity_grief(&*self.lp, Some(self.motion.id))
                    && let Some(level) = self.game.level(&*self.lp, self.lp.common.lv.dim().id())
                {
                    self.game.level_destroy_block(
                        &mut *self.lp,
                        level,
                        pos,
                        false,
                        None,
                        None,
                        false,
                    );
                }
            }
            Action::LayeredCauldronExtinguish {
                pos: [x, y, z],
                state,
            } => {
                if self.is_on_fire() {
                    self.game.cauldron_extinguish_at(
                        &mut *self.lp,
                        BlockPos::new(x, y, z),
                        sunrise_world::registry::BlockStateId(state),
                    );
                }
            }
            Action::FireHurt(damage) => {
                self.game.hurt_lent_item_entity(
                    &mut *self.lp,
                    self.item,
                    (self.motion.id, self.motion.pos),
                    damage,
                    "minecraft:in_fire",
                    None,
                    None,
                    None,
                );
            }
            Action::LavaHurt => {
                if item_can_burn(self.game, self.item)
                    && self.game.hurt_lent_item_entity(
                        &mut *self.lp,
                        self.item,
                        (self.motion.id, self.motion.pos),
                        4.0,
                        "minecraft:lava",
                        None,
                        None,
                        None,
                    )
                    && (self.item.health <= 0 || self.motion.ticks.is_multiple_of(10))
                {
                    let pitch = 2.0 + entity_random_of(self.lp, self.motion.id).next_float() * 0.4;
                    self.game.server_play_sound(
                        "minecraft:entity.generic.burn",
                        self.motion.pos.components(),
                        0.4,
                        pitch,
                    );
                }
            }
        }
    }
}

/// Engine backing for [`mod_api::InsideEntityView`] while flushing a projectile's
/// `InsideEffects` collector.
struct ProjectileInsideAccess<'a, 'g> {
    game: &'a mut crate::game::ServerGame<'g>,
    shot: &'a mut Projectile,
    motion: ProjectileMotion<'a>,
    pub lp: &'a mut crate::game::server_side::ServerTurn,
}

impl mod_api::InsideEntityAccess for ProjectileInsideAccess<'_, '_> {
    #[inline]
    fn id(&self) -> u32 {
        self.motion.id
    }

    #[inline]
    fn kind(&self) -> &str {
        self.shot.entity_type()
    }

    #[inline]
    fn is_alive(&self) -> bool {
        shot_alive(self.shot)
    }

    #[inline]
    fn position(&self) -> [f64; 3] {
        [self.motion.pos.x, self.motion.pos.y, self.motion.pos.z]
    }

    #[inline]
    fn bounding_box(&self) -> [[f64; 3]; 2] {
        let b = self.shot.bounds_at(self.motion.pos);
        let (lo, hi) = (b.min_position(), b.max_position());
        [[lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]]
    }

    #[inline]
    fn delta_movement(&self) -> [f64; 3] {
        [self.motion.vel.x, self.motion.vel.y, self.motion.vel.z]
    }

    #[inline]
    fn fire_ticks(&self) -> i32 {
        self.shot.fire_ticks
    }

    #[inline]
    fn is_on_fire(&self) -> bool {
        self.shot.burning()
    }

    #[inline]
    fn fall_distance(&self) -> f64 {
        self.shot.fall_distance
    }

    #[inline]
    fn block_state(&self, pos: [i32; 3]) -> Option<mod_api::BlockState> {
        use sunrise_gameplay_common::game::api_values::TryIntoApi as _;
        let level = self.game.level(&*self.lp, self.lp.common.lv.dim().id())?;
        self.game
            .level_block_state(&*self.lp, level, pos)
            .and_then(|id| id.try_into_api().ok())
    }

    #[inline]
    fn push(&mut self, delta: [f64; 3]) -> bool {
        if !delta.iter().all(|v| v.is_finite()) {
            return false;
        }
        *self.motion.vel = self
            .motion
            .vel
            .add_vector(Vec3::new(delta[0], delta[1], delta[2]));
        true
    }

    #[inline]
    fn set_delta_movement(&mut self, velocity: [f64; 3]) -> bool {
        if !velocity.iter().all(|v| v.is_finite()) {
            return false;
        }
        *self.motion.vel = Vec3::new(velocity[0], velocity[1], velocity[2]);
        true
    }

    #[inline]
    fn make_stuck_in_block(&mut self, speed_multiplier: [f64; 3]) -> bool {
        if !speed_multiplier.iter().all(|v| v.is_finite()) {
            return false;
        }
        self.shot.fall_distance = 0.0;
        *self.motion.vel = Vec3::new(
            self.motion.vel.x * speed_multiplier[0],
            self.motion.vel.y * speed_multiplier[1],
            self.motion.vel.z * speed_multiplier[2],
        );
        true
    }

    #[inline]
    fn reset_fall_distance(&mut self) {
        self.shot.fall_distance = 0.0;
    }

    #[inline]
    fn set_remaining_fire_ticks(&mut self, ticks: i32) {
        self.shot.fire_ticks = ticks;
    }

    #[inline]
    fn add_effect(&mut self, _effect: mod_api::EffectKey, _duration: i32, _amplifier: u8) -> bool {
        false
    }

    #[inline]
    fn hurt_with_source(
        &mut self,
        damage_type: &str,
        amount: f32,
        direct: Option<mod_api::EntityRef>,
        causing: Option<mod_api::EntityRef>,
    ) -> bool {
        if !amount.is_finite()
            || amount < 0.0
            || self
                .game
                .common
                .health_resources
                .damage
                .id(damage_type)
                .is_none()
        {
            return false;
        }
        let subject_pos = self.position();
        let id = self.motion.id;
        let Some((direct, causing, from)) = self.game.resolve_inside_damage_sources(
            self.lp,
            id,
            Target::Projectile(id),
            subject_pos,
            direct,
            causing,
        ) else {
            return false;
        };
        self.game.hurt_lent_projectile(
            &mut *self.lp,
            (&mut *self.shot, id),
            damage_type,
            direct,
            causing,
            from,
        )
    }

    #[inline]
    fn set_block(&mut self, pos: [i32; 3], state: mod_api::BlockState) -> bool {
        use sunrise_gameplay_common::game::api_values::TryIntoEngine as _;
        let Some(level) = self.game.level(&*self.lp, self.lp.common.lv.dim().id()) else {
            return false;
        };
        let Ok(id) = state.try_into_engine(&*self.game) else {
            return false;
        };
        let flags = mod_api::BlockUpdateFlags::NEIGHBORS | mod_api::BlockUpdateFlags::CLIENTS;
        self.game
            .level_set_block(&mut *self.lp, level, pos, id, flags)
            .unwrap_or(false)
    }

    #[inline]
    fn destroy_block(&mut self, pos: [i32; 3], drop: bool) -> bool {
        let Some(level) = self.game.level(&*self.lp, self.lp.common.lv.dim().id()) else {
            return false;
        };
        self.game
            .level_destroy_block(&mut *self.lp, level, pos, drop, None, None, false)
            .is_some()
    }

    #[inline]
    fn apply_effect(&mut self, effect: mod_api::InsideEffect) {
        match effect {
            mod_api::InsideEffect::Extinguish => {
                self.shot.fire_ticks = self.shot.fire_ticks.min(0);
            }
            mod_api::InsideEffect::FireIgnite => {
                if self.shot.fire_ticks < 0 {
                    self.shot.fire_ticks += 1;
                }
                if self.shot.fire_ticks >= 0 {
                    self.shot.fire_ticks = self.shot.fire_ticks.max(160);
                }
            }
            mod_api::InsideEffect::LavaIgnite => {
                self.shot.fire_ticks = self.shot.fire_ticks.max(300);
            }
            mod_api::InsideEffect::Freeze | mod_api::InsideEffect::ClearFreeze => {}
        }
    }

    #[inline]
    fn apply_builtin(&mut self, action: mod_api::__private::BuiltinInsideAction) {
        use mod_api::__private::BuiltinInsideAction as Action;
        match action {
            // PowderSnowBlock.entityInside: the `mob_griefing` rule (a projectile
            // is no player) and the projectile's `mayInteract`.
            Action::PowderSnowMelt([x, y, z]) => {
                if self.shot.burning()
                    && self.game.can_entity_grief(&*self.lp, None)
                    && self.game.projectile_may_interact(
                        &*self.lp,
                        self.shot,
                        BlockPos::new(x, y, z),
                    )
                    && let Some(level) = self.game.level(&*self.lp, self.lp.common.lv.dim().id())
                {
                    self.game.level_destroy_block(
                        &mut *self.lp,
                        level,
                        [x, y, z],
                        false,
                        None,
                        None,
                        false,
                    );
                }
            }
            Action::LayeredCauldronExtinguish {
                pos: [x, y, z],
                state,
            } => {
                let pos = BlockPos::new(x, y, z);
                if self.shot.burning()
                    && self.game.projectile_may_interact(&*self.lp, self.shot, pos)
                {
                    self.game.cauldron_extinguish_at(
                        &mut *self.lp,
                        pos,
                        sunrise_world::registry::BlockStateId(state),
                    );
                }
            }
            Action::FireHurt(_) => {
                self.builtin_hurt("minecraft:in_fire");
            }
            Action::LavaHurt => {
                // Entity.lavaHurt: the burn plays when `hurtServer` returned true,
                // which only a shulker bullet's does (unless silent).
                if self.builtin_hurt("minecraft:lava")
                    && !self.game.entity_silent(&*self.lp, self.motion.id)
                {
                    let pitch = 2.0 + self.motion.random.next_float() * 0.4;
                    self.game.server_play_sound(
                        "minecraft:entity.generic.burn",
                        [self.motion.pos.x, self.motion.pos.y, self.motion.pos.z],
                        0.4,
                        pitch,
                    );
                }
            }
        }
    }
}

impl ProjectileInsideAccess<'_, '_> {
    /// `hurtServer` from a block: `ShulkerBullet`'s plays its hurt, sends its
    /// crits and destroys it (true); `AbstractHurtingProjectile`'s does nothing;
    /// `Projectile`'s marks the thrown kinds hurt, whatever the damage. Only
    /// the bullet's is true.
    fn builtin_hurt(&mut self, damage_type: &str) -> bool {
        let lp = &mut *self.lp;
        match self.shot.kind {
            ProjectileKind::ShulkerBullet { .. } => {
                if self.shot.destroyed {
                    return false;
                }
                let at = [self.motion.pos.x, self.motion.pos.y, self.motion.pos.z];
                let silent = self.game.entity_silent(lp, self.motion.id);
                let ctx = sunrise_level::sculk::Context {
                    owner: self.shot.owner,
                    owner_uuid: self
                        .shot
                        .owner_ref
                        .as_ref()
                        .map(|owner| u128_to_uuid(owner.uuid())),
                    ..self.game.entity_event_context(lp, self.motion.id, None)
                };
                self.shot.destroyed = true;
                self.game.shulker_bullet_hurt(lp, at, silent);
                self.game
                    .post_game_event(lp, "minecraft:entity_damage", at, ctx);
                true
            }
            _ if self.shot.is_fireball()
                || matches!(
                    self.shot.kind,
                    ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
                ) =>
            {
                false
            }
            _ => self.game.hurt_lent_projectile(
                lp,
                (&mut *self.shot, self.motion.id),
                damage_type,
                None,
                None,
                None,
            ),
        }
    }
}

/// Split a contact batch's typed hurt writes from the writes
/// `apply_contact_writes` handles. The hurt names the registered damage type
/// and is applied by `ServerGame::vehicle_contact_hurt` on the vehicle's own tick.
pub(in crate::game) fn split_contact_hurts(
    writes: Vec<mod_api::EntityWrite>,
) -> (Vec<mod_api::EntityWrite>, Vec<(&'static str, f32)>) {
    let mut rest = Vec::with_capacity(writes.len());
    let mut hurts = Vec::new();
    for write in writes {
        match write {
            mod_api::EntityWrite::Hurt {
                damage_type,
                amount,
            } => {
                if let Some(name) =
                    mod_api::__private::parts_installation::damage_type_name(damage_type)
                {
                    hurts.push((name, amount));
                }
            }
            other => rest.push(other),
        }
    }
    (rest, hurts)
}

/// What one step of a vehicle's `Entity.checkInsideBlocks` walk met. `InsideBlockEffectApplier.StepBasedCollector` groups a pass's effects by the walk's `iteration` (`advanceStep`). At `applyAndClear` it applies the steps in order, each in `InsideBlockEffectType` order (FREEZE, CLEAR_FREEZE, FIRE_IGNITE, LAVA_IGNITE, EXTINGUISH, each block's `runBefore` and `runAfter` beside its type), and stops at a dead entity.
#[derive(Debug, Default)]
pub(in crate::game) struct InsideStep {
    /// Powder snow (`PowderSnowBlock::entityInside`): FREEZE, and a melt run before EXTINGUISH, which it applies too.
    pub(in crate::game) snow: Vec<BlockPos>,
    /// Each fire block's `fireDamage` (`BaseFireBlock.entityInside`: CLEAR_FREEZE, FIRE_IGNITE, then its `inFire` hurt).
    pub(in crate::game) fire: Vec<f32>,
    /// Lava blocks (`LavaFluid::entityInside`, `LavaCauldronBlock::entityInside`: CLEAR_FREEZE, LAVA_IGNITE, then a `lavaHurt` each).
    pub(in crate::game) lava: usize,
    /// Water (`WaterFluid.entityInside`: EXTINGUISH).
    pub(in crate::game) water: bool,
}

impl InsideStep {
    /// CLEAR_FREEZE: lava or fire met in this step.
    pub(in crate::game) fn thaws(&self) -> bool {
        self.lava > 0 || !self.fire.is_empty()
    }
    /// EXTINGUISH: water or powder snow met in this step.
    pub(in crate::game) fn extinguishes(&self) -> bool {
        self.water || !self.snow.is_empty()
    }
    /// Empty it for another walk, keeping the room its lists have.
    fn reset(&mut self) {
        self.snow.clear();
        self.fire.clear();
        self.lava = 0;
        self.water = false;
    }
}

/// A typed contact hurt for a vehicle: queued by a boat's tick for the stored row, or landed on a minecart in the middle of its tick ([`crate::game::ServerGame::hurt_ticked_cart`]).
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct ContactHurt {
    pub(in crate::game) target: Target,
    pub(in crate::game) damage_type: &'static str,
    pub(in crate::game) amount: f32,
    /// `Entity::lavaHurt`: the burn sound follows a hurt that went through.
    pub(in crate::game) lava: bool,
}

impl ContactHurt {
    /// `Entity::lavaHurt` on `target`: 4 lava damage.
    pub(in crate::game) fn lava(target: Target) -> Self {
        Self {
            target,
            damage_type: "minecraft:lava",
            amount: 4.0,
            lava: true,
        }
    }
}

/// A minecart that a block hurt took out of the level in the middle of its tick. Vanilla goes on with the removed cart's tick: past its later block passes and track steps, `AbstractMinecart.tick`'s own lava check (whose `lavaHurt` plays the burn sound, since `VehicleEntity.hurtServer` returns true for a removed vehicle) and the subclass ticks (a spawner minecart's spawn) still run.
#[derive(Clone, Debug)]
pub(in crate::game) struct BrokenCart {
    pub(in crate::game) id: u32,
    /// `Silent`, read while the cart was still in the level.
    pub(in crate::game) silent: bool,
    /// Whether its row is still listed, removed, until its tick ends.
    pub(in crate::game) kept: bool,
    /// Without a kept row: where the cart was and its random as the last hurt left them.
    pub(in crate::game) left: Option<(Vec3, EntityRandom)>,
}

/// The ticked copy of a minecart and its stored row trade places; the row keeps its own attachment lifetime (as `store_cart_back` does), so trading twice puts both back.
pub(in crate::game) fn trade_with_row(stored: &mut Minecart, ticked: &mut Minecart) {
    use sunrise_mod_runtime::attachments::HasAttachmentLifetime as _;
    std::mem::swap(stored, ticked);
    std::mem::swap(stored.attachment_lifetime(), ticked.attachment_lifetime());
}

/// The ticked copy of the minecart `key` trades places with its stored row ([`trade_with_row`]); false when no row is stored.
fn trade_cart_row(
    lp: &mut crate::game::server_side::ServerTurn,
    key: EntityKey,
    ticked: &mut Minecart,
) -> bool {
    lp.common
        .lv
        .bodies
        .carts
        .get_mut(key)
        .map(|stored| trade_with_row(stored, ticked))
        .is_some()
}

/// The store key of the boat or minecart `target` while its body is listed, removed or not.
fn vehicle_row_key(lp: &crate::game::server_side::ServerTurn, target: Target) -> Option<EntityKey> {
    let (Target::Boat(id) | Target::Cart(id)) = target else {
        return None;
    };
    let key = entity_key_of(lp, id)?;
    let bodies = &lp.common.lv.bodies;
    let listed = match target {
        Target::Boat(_) => bodies.boats.contains(key),
        _ => bodies.carts.contains(key),
    };
    listed.then_some(key)
}

/// The vehicle's position and its own random (`Entity::random`), which its sounds draw their pitch from.
fn vehicle_sound_state(
    lp: &crate::game::server_side::ServerTurn,
    target: Target,
) -> Option<(Vec3, EntityRandom)> {
    let key = vehicle_row_key(lp, target)?;
    let store = &lp.common.lv.store;
    Some((
        store.base(key)?.position(),
        store.cold(key)?.random.clone()?,
    ))
}

/// One vehicle walk's [`InsideStep`]s in order; steps past them keep their lists' room for reuse.
#[derive(Default)]
pub(in crate::game) struct VehicleSteps {
    steps: Vec<InsideStep>,
    /// How many of `steps` this walk filled.
    len: usize,
    last: Option<i32>,
    open: bool,
}

impl VehicleSteps {
    /// A walk's steps over `kept`, the steps an earlier walk handed back.
    fn reusing(kept: Vec<InsideStep>) -> Self {
        Self {
            steps: kept,
            ..Self::default()
        }
    }
    /// The step the walk is in.
    fn current(&mut self) -> &mut InsideStep {
        if !self.open || self.len == 0 {
            match self.steps.get_mut(self.len) {
                Some(kept) => kept.reset(),
                None => self.steps.push(InsideStep::default()),
            }
            self.len += 1;
            self.open = true;
        }
        &mut self.steps[self.len - 1]
    }
}

impl std::ops::Deref for VehicleSteps {
    type Target = [InsideStep];
    fn deref(&self) -> &[InsideStep] {
        &self.steps[..self.len]
    }
}

impl<'a> IntoIterator for &'a VehicleSteps {
    type Item = &'a InsideStep;
    type IntoIter = std::slice::Iter<'a, InsideStep>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl std::fmt::Debug for VehicleSteps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl sunrise_sim::block_contact::StepCollector for VehicleSteps {
    /// `StepBasedCollector.advanceStep`: a step other than the last one flushes it.
    fn advance_step(&mut self, step: i32) {
        if self.last != Some(step) {
            self.last = Some(step);
            self.open = false;
        }
    }
}

/// The inside shapes [`VehicleInside`] gives that are one full-width box in block space.
#[derive(Clone, Copy)]
enum Column {
    /// `PowderSnowBlock.FALLING_COLLISION_SHAPE`.
    FallingPowderSnow,
    /// `EndPortalBlock.SHAPE`.
    EndPortal,
    /// `TripWireBlock.AABB` (attached).
    AttachedTripwire,
    /// `TripWireBlock.NOT_ATTACHED_AABB`.
    Tripwire,
}

/// The shape of a [`Column`], built once, so a walk through one allocates nothing.
fn column_shape(column: Column) -> &'static sunrise_core::geometry::VoxelShape {
    use sunrise_core::geometry::VoxelShape;
    static SHAPES: std::sync::OnceLock<[VoxelShape; 4]> = std::sync::OnceLock::new();
    let shapes = SHAPES.get_or_init(|| {
        [
            (0.0, f64::from(0.9_f32)),
            (6.0 / 16.0, 12.0 / 16.0),
            (1.0 / 16.0, 2.5 / 16.0),
            (0.0, 8.0 / 16.0),
        ]
        .map(|(low, high)| {
            VoxelShape::from_box(Aabb::new(
                Vec3::new(0.0, low, 0.0),
                Vec3::new(1.0, high, 1.0),
            ))
            .expect("valid column box")
        })
    });
    &shapes[column as usize]
}

/// What [`crate::game::ServerGame::vehicle_inside_steps`] keeps from one pass to the next.
#[derive(Debug, Default)]
pub(in crate::game) struct VehicleWalkBuffers {
    movements: Vec<sunrise_world::entity_move::MovementRecord>,
    visited: sunrise_level::fast_hash::FxHashSet<i64>, // LOOKUP
    steps: Vec<InsideStep>,
}

/// A boat's or minecart's view of the shared inside walk (`Entity.checkInsideBlocks`, [`sunrise_sim::block_contact::sweep_movements`]): the walk decides which cells the vehicle is inside and where its steps fall, as for every kind (a cell whose inside or fluid shape the move touches is visited and advances the step, whether or not the vehicle acts on it); this view collects the effects vehicles act on so far: lava when `with_lava`, fire blocks when `with_fire`, water and powder snow.
struct VehicleInside<'a, 'g, B> {
    game: &'a crate::game::ServerGame<'g>,
    lp: &'a crate::game::server_side::ServerTurn,
    bounds_at: B,
    with_lava: bool,
    with_fire: bool,
    /// `fallDistance`, which picks powder snow's inside shape.
    fall_distance: f64,
}

impl<B: Fn(Vec3) -> Aabb> sunrise_sim::block_contact::InsideWalk for VehicleInside<'_, '_, B> {
    type Effects = VehicleSteps;
    type Error = std::convert::Infallible;
    /// `makeBoundingBox(to).deflate(1.0E-5F)`.
    const DEFLATE: f64 = 1.0e-5_f32 as f64;
    fn bounds_at(&self, at: Vec3) -> Aabb {
        (self.bounds_at)(at)
    }
    /// A vehicle's hurts wait for `applyAndClear`, so it lives through the walk.
    fn is_alive(&self) -> bool {
        true
    }
    fn block(&self, at: BlockPos) -> sunrise_world::registry::BlockStateId {
        self.lp.common.lv.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: sunrise_world::registry::BlockStateId) -> bool {
        self.game
            .common
            .pack
            .assets
            .registry
            .state(state)
            .is_none_or(|d| {
                matches!(
                    d.name.as_str(),
                    "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
                )
            })
    }
    /// `getEntityInsideCollisionShape` for a vehicle: the whole block but for the filled cauldrons, powder snow while the vehicle falls faster than 2.5 (`PowderSnowBlock.FALLING_COLLISION_SHAPE`; otherwise its collision shape is empty for a vehicle, so the whole block), and the end portal's and tripwire's outline (`getShape`).
    fn inside_shape(
        &mut self,
        state: sunrise_world::registry::BlockStateId,
        at: BlockPos,
    ) -> sunrise_sim::block_contact::InsideShape {
        use sunrise_sim::block_contact::InsideShape;
        let Some(def) = self.game.common.pack.assets.registry.state(state) else {
            return InsideShape::Full;
        };
        match def.name.as_str() {
            "minecraft:powder_snow" if self.fall_distance > 2.5 => {
                InsideShape::Fixed(column_shape(Column::FallingPowderSnow))
            }
            "minecraft:end_portal" => InsideShape::Fixed(column_shape(Column::EndPortal)),
            "minecraft:tripwire" => {
                if def.properties.get("attached").is_some_and(|v| v == "true") {
                    InsideShape::Fixed(column_shape(Column::AttachedTripwire))
                } else {
                    InsideShape::Fixed(column_shape(Column::Tripwire))
                }
            }
            _ => sunrise_sim::block_contact::cauldron_inside_shape(
                self.game.common.collision,
                state,
                def,
                at,
            ),
        }
    }
    fn collided_with_fluid(&self, at: BlockPos, from: Vec3, to: Vec3) -> bool {
        sunrise_sim::entities::swept_fluid_contact(
            &self.lp.common.lv.world,
            &self.game.common.res.motion().fluids,
            at,
            (self.bounds_at)(from),
            to.subtract(from),
        )
    }
    /// `LavaCauldronBlock`, `PowderSnowBlock` and `BaseFireBlock.entityInside`.
    fn entity_inside(
        &mut self,
        at: BlockPos,
        state: sunrise_world::registry::BlockStateId,
        _step: i32,
        _precise: bool,
        effects: &mut VehicleSteps,
    ) -> Result<(), Self::Error> {
        let Some(def) = self.game.common.pack.assets.registry.state(state) else {
            return Ok(());
        };
        match def.name.as_str() {
            "minecraft:lava_cauldron" if self.with_lava => effects.current().lava += 1,
            "minecraft:powder_snow" => effects.current().snow.push(at),
            _ => {
                if self.with_fire
                    && let Some(damage) = self.game.fire_damage_at(self.lp, [at.x, at.y, at.z])
                {
                    effects.current().fire.push(damage);
                }
            }
        }
        Ok(())
    }
    /// `LavaFluid` and `WaterFluid.entityInside`.
    fn fluid_inside(
        &mut self,
        at: BlockPos,
        _step: i32,
        effects: &mut VehicleSteps,
    ) -> Result<(), Self::Error> {
        use sunrise_world::fluid::FluidKind;
        let state = self.block(at);
        match self.game.common.res.motion().fluids.fluid(state).kind() {
            FluidKind::Water | FluidKind::FlowingWater => effects.current().water = true,
            FluidKind::Lava | FluidKind::FlowingLava if self.with_lava => {
                effects.current().lava += 1;
            }
            _ => {}
        }
        Ok(())
    }
}

impl crate::game::ServerGame<'_> {
    /// The steps of one `applyEffectsFromBlocks` of a vehicle over `moves` (`Entity.checkInsideBlocks` through the shared walk, [`VehicleInside`]): lava when `with_lava`, fire blocks when `with_fire`, water and powder snow. `fall_distance` is the vehicle's.
    pub(in crate::game) fn vehicle_inside_steps(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        moves: &[sunrise_sim::entities::Movement],
        bounds_at: impl Fn(Vec3) -> Aabb,
        fall_distance: f64,
        with_lava: bool,
        with_fire: bool,
    ) -> VehicleSteps {
        // The buffers come back with their room, so a pass allocates only for what it meets.
        let mut buffers = self.server.vehicle_walk.take();
        buffers.movements.clear();
        buffers.movements.extend(moves.iter().map(|m| {
            sunrise_world::entity_move::MovementRecord {
                from: m.from,
                to: m.to,
                original: m.wanted,
            }
        }));
        buffers.visited.clear();
        let mut walk = VehicleInside {
            game: self,
            lp,
            bounds_at,
            with_lava,
            with_fire,
            fall_distance,
        };
        let mut steps = VehicleSteps::reusing(std::mem::take(&mut buffers.steps));
        let _ = sunrise_sim::block_contact::sweep_movements(
            &mut walk,
            &buffers.movements,
            &mut buffers.visited,
            &mut steps,
        );
        self.server.vehicle_walk.set(buffers);
        steps
    }

    /// Hands [`Self::vehicle_inside_steps`]'s steps back, lists and all, for the next pass.
    pub(in crate::game) fn reuse_inside_steps(&self, steps: VehicleSteps) {
        let mut buffers = self.server.vehicle_walk.take();
        buffers.steps = steps.steps;
        self.server.vehicle_walk.set(buffers);
    }

    /// A contact hurt queued by a vehicle tick: [`Self::apply_vehicle_contact_hurts`] runs it on the stored row once the ticked copy is back.
    pub(in crate::game) fn queue_vehicle_contact_hurts(
        &mut self,
        target: Target,
        hurts: impl IntoIterator<Item = (&'static str, f32)>,
    ) {
        self.server
            .vehicle_contact_hurts
            .extend(hurts.into_iter().map(|(damage_type, amount)| ContactHurt {
                target,
                damage_type,
                amount,
                lava: false,
            }));
    }

    /// Run the contact hurts a vehicle tick queued for `target`, after `store_*_back`. Returns true when a hit took the vehicle out of the level, so its tick must stop; the hurts after it don't run.
    pub(in crate::game) fn apply_vehicle_contact_hurts(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
    ) -> bool {
        let mut queued = std::mem::take(&mut self.server.vehicle_contact_hurts);
        let mut gone = false;
        for hurt in queued.drain(..) {
            if hurt.target != target {
                self.server.vehicle_contact_hurts.push(hurt);
            } else if !gone {
                gone = self.run_vehicle_hurt(lp, hurt, &mut None);
            }
        }
        gone
    }

    /// One block-contact hurt on the stored vehicle. A block contact's own hurt goes through the replacement point it always had ([`Self::vehicle_contact_hurt`]); only `lavaHurt` adds its sound. `last` becomes where the vehicle was and its random before the hit, as the burn sound left them. Returns true when the vehicle is no longer in the level.
    fn run_vehicle_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hurt: ContactHurt,
        last: &mut Option<(Vec3, EntityRandom)>,
    ) -> bool {
        *last = vehicle_sound_state(lp, hurt.target);
        if hurt.lava {
            self.vehicle_block_hurt(lp, hurt.target, hurt.damage_type, hurt.amount, Some(last))
        } else {
            self.vehicle_contact_hurt(lp, hurt.target, hurt.damage_type, hurt.amount)
        }
    }

    /// `VehicleEntity.hurtServer` for the hurts a minecart's `applyEffectsFromBlocks` (its `stepOn`, then each effect of `InsideBlockEffectApplier.applyAndClear`) or its own lava check applies, in the middle of its tick, in order, stopping at a broken cart (`applyAndClear` stops at a dead entity). The ticked copy `c` of the cart `key` trades places with the stored row first, so the hurt, and the mods it calls, work on the cart as its tick has left it, and trades back after, so `c` has what the hurt changed: the damage and shake, a TNT cart's primed fuse. Neither is cloned: the row keeps the older state it had until the tick stores `c` back. The rest of the tick goes on from there, so a fuse the hurt primed counts down in the same tick (`MinecartTNT.tick`). The ticked copy carries the cart's rolled loot (`tick_carts_now` takes it off the stored row for the tick): it goes to the stored row with `c`, so a hurt that breaks a chest or hopper cart unpacks and drops it, and comes back with `c` when the cart lives on. Returns false when a hurt took the cart out of the level. Its drops and removal effects come at the hurt, but its row stays in the level, removed (`is_removal_pending`), until its tick ends (`take_destroyed_vehicle_row`): `c` takes it back as the hurts left it, [`BrokenCart`] notes it for the rest of the tick, which goes on ([`Self::tick_cart`]), and with no row kept it holds where the cart was and its random as the last hurt left them. A cart already on its way out (its removal pending) takes no hurt and counts as gone too (`Entity.isAffectedByBlocks`, `applyAndClear` stops at a dead entity). A cart that is not in the level (a copy ticked on its own) takes no hurt and lives on.
    pub(in crate::game) fn hurt_ticked_cart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        hurts: &mut dyn Iterator<Item = ContactHurt>,
    ) -> bool {
        let mut hurts = hurts.peekable();
        if hurts.peek().is_none() {
            return true;
        }
        let Some(id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
            return true;
        };
        if !lp.common.lv.bodies.carts.contains(key) {
            return true;
        }
        if is_removal_pending(
            &lp.common.lv.store,
            &lp.common.lv.persist,
            &Target::Cart(id),
        ) {
            return false;
        }
        // Read while the cart is still in the level.
        let silent = self.entity_silent(lp, id);
        trade_cart_row(lp, key, c);
        let outer = self.server.hurt_cart.replace((id, false));
        // The stored row is the cart as it is now; `c` takes back a mod's changes from the hurt.
        let held = self.server.held_out.last() == Some(&id);
        if held {
            self.server.held_out.pop();
        }
        let mut last = None;
        let mut gone = false;
        for hurt in hurts {
            gone = self.run_vehicle_hurt(lp, hurt, &mut last);
            if gone {
                break;
            }
        }
        if held {
            self.server.held_out.push(id);
        }
        let kept =
            std::mem::replace(&mut self.server.hurt_cart, outer).is_some_and(|(_, kept)| kept);
        if !gone || kept {
            // A broken cart's row stays listed until its tick ends.
            trade_cart_row(lp, key, c);
            if !gone {
                return true;
            }
        } else if let Some(stored) = lp.common.lv.bodies.carts.get_mut(key) {
            // Removed some other way, still listed: the row keeps the cart and its loot for that.
            let loot = stored.loot.take();
            let cart = stored.clone();
            stored.loot = loot;
            *c = cart;
        }
        let left = if kept { None } else { last };
        self.server.broken_cart = Some(BrokenCart {
            id,
            silent,
            kept,
            left,
        });
        false
    }

    /// `VehicleEntity.hurtServer` from a block contact's `EntityWrite::Hurt`: the registered type with no causing or direct entity, through the same invulnerability observation as `/damage`. A refused hit changes no health and plays no sound. Returns true when the vehicle is no longer in the level.
    pub fn vehicle_contact_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        damage_type: &str,
        amount: f32,
    ) -> bool {
        self.vehicle_block_hurt(lp, target, damage_type, amount, None)
    }

    /// [`Self::vehicle_contact_hurt`], and for a `lava` hurt (`Entity::lavaHurt`, Some) the burn sound once the hit went through, unless the vehicle is silent. Its pitch comes from the vehicle's own random, or from `lava`'s copy of it (where the vehicle was and its random before the hit) once the hit took it out of the level.
    fn vehicle_block_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        damage_type: &str,
        amount: f32,
        lava: Option<&mut Option<(Vec3, EntityRandom)>>,
    ) -> bool {
        let id = match target {
            Target::Boat(id) | Target::Cart(id) => id,
            _ => return false,
        };
        // A hurt-broken cart keeps its row until its tick ends, out of the level: no more hurts.
        let present = |lp: &crate::game::server_side::ServerTurn| {
            vehicle_row_key(lp, target).is_some()
                && !(matches!(target, Target::Cart(_))
                    && is_removal_pending(&lp.common.lv.store, &lp.common.lv.persist, &target))
        };
        if !present(&*lp) {
            return true;
        }
        let registry = &self.common.health_resources.damage;
        let Some(kind) = registry.id(damage_type) else {
            return !present(&*lp);
        };
        let ignites = registry.in_tag(kind, "minecraft:is_fire")
            || registry.in_tag(kind, "minecraft:is_explosion");
        let entity_kind = vehicle_row_key(&*lp, target).and_then(|key| match target {
            Target::Boat(_) => lp.common.lv.bodies.boats.get(key).map(|b| b.entity_type()),
            _ => lp
                .common
                .lv
                .bodies
                .carts
                .get(key)
                .map(|c| c.kind.id().to_owned()),
        });
        let Some(entity_kind) = entity_kind else {
            return !present(&*lp);
        };
        let vanilla = self.saved_refuses_damage(lp, id, damage_type, false);
        let source = sunrise_sim::health::HurtSource {
            damage_type,
            causing: 0,
            direct: 0,
            direct_type: None,
            position: None,
        };
        if damage_level_of!(lp; self, lp.pl.combat.0.attack(), no_push, None).invulnerability_check(
            sunrise_sim::health::Hurting::Entity(id as i32, &entity_kind, source),
            vanilla,
        ) {
            return !present(&*lp);
        }
        let sound = lava.is_some() && !self.entity_silent(lp, id);
        // Whether `hurtServer` returned true; a hit a mod cancels counts as refused.
        let accepted = match (target, vehicle_row_key(&*lp, target)) {
            (Target::Boat(_), Some(key)) => self.hurt_boat_result(lp, key, amount, false).is_some(),
            (Target::Cart(_), Some(key)) => self.hurt_cart_result(
                lp,
                key,
                amount,
                false,
                ignites,
                super::minecarts_server::CartHit::default(),
            ),
            _ => false,
        };
        // `lavaHurt` plays the sound where the vehicle was hurt, broken or not.
        if sound
            && accepted
            && let Some(Some((p, random))) = lava
        {
            let pitch = match vehicle_row_key(&*lp, target)
                .and_then(|key| lp.common.lv.store.random_mut(key))
            {
                Some(own) => super::boats::lava_hurt_pitch(own),
                None => super::boats::lava_hurt_pitch(random),
            };
            self.burn_sound([p.x, p.y, p.z], pitch);
        }
        !present(&*lp)
    }
}

impl crate::game::ServerGame<'_> {
    /// `Block.fallOn` effects for bodies whose `causeFallDamage` does nothing.
    pub(in crate::game) fn nonliving_fall_on(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        feet: Vec3,
        contact: sunrise_sim::motion::BodyContact,
    ) {
        // FarmlandBlock draws the level's float before checking LivingEntity.
        match &*self.common.res.facts().get(contact.state).name {
            "minecraft:farmland" => {
                lp.common.lv.world.random.get_mut().next_float();
            }
            "minecraft:honey_block" => {
                let at = [feet.x, feet.y, feet.z];
                if !self.entity_silent(lp, id) {
                    self.server_play_sound("minecraft:block.honey_block.slide", at, 1.0, 1.0);
                }
                self.lan_entity_event(lp, id as i32, 54, at);
            }
            _ => {}
        }
    }

    /// Finish a body bounce before the caller changes the live entity's delta movement.
    pub(in crate::game) fn finish_body_restitution(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        (id, kind): (u32, &str),
        feet: Vec3,
        response: sunrise_sim::motion::BodyRestitution,
    ) -> Vec3 {
        let Some(bounce) = response.bounce else {
            return response.velocity;
        };
        if !matches!(kind, "minecraft:item" | "minecraft:tnt")
            && self.common.motion.landing.has_shelf_bounce(bounce.state)
        {
            let pos = bounce.position;
            self.server_play_sound(
                "minecraft:block.shelf_mushroom.bounce",
                [
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                ],
                1.0,
                1.0,
            );
        }
        let rides = crate::game::server_side::mob_rides::ServerMobRides::from_parts(
            lp.common.lv.store.view(),
            self.server.levels.0.directory(),
            &self.server.players,
        );
        let movement = sunrise_sim::block_contact::bounce(
            &mut sunrise_sim::health::DamageLevel::of(
                &mut lp.common.lv.world,
                self.common.level_data.game_time,
                self.common.pack.assets.registry,
                Some(server_world_items!(self)),
                Some(&self.common.pack.block_registries),
                &self.common.damage_hooks,
                server_damage_tags!(self),
                &rides,
            )
            .with_clocks(self.common.ui.clocks.loot_values())
            .no_push(),
            sunrise_sim::block_contact::Contact {
                entity: id as i32,
                kind,
                state: bounce.state,
                position: bounce.position,
            },
            bounce.fall_distance,
            response.velocity,
        );
        let context = self.entity_event_context(lp, id, None);
        self.post_game_event(lp, "minecraft:bounce", [feet.x, feet.y, feet.z], context);
        if let Some(key) = resolve_entity_key(&lp.common.lv.store, id) {
            self.edit_server(lp).request_sync(key, SyncBits::POSITION);
        }
        movement
    }

    #[inline(always)]
    pub(in crate::game) fn server_finish_body_restitution(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: (u32, &str),
        feet: Vec3,
        response: sunrise_sim::motion::BodyRestitution,
    ) -> Vec3 {
        self.finish_body_restitution(lp, entity, feet, response)
    }

    pub(in crate::game) fn server_body_step_on(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: (u32, &str),
        footprint: (Vec3, Aabb),
        ground: &sunrise_world::ground_support::GroundState,
        velocity: &mut Vec3,
    ) -> Vec<mod_api::EntityWrite> {
        use sunrise_sim::block_contact::{StepLevel, step_listens, step_on};
        let side = game_side!(lp; self);
        let motion = self.common.body_motion(&lp.common, &side);
        let Some(step) = motion.step_contact(entity, footprint, ground, velocity) else {
            return Vec::new();
        };
        if !step_listens(step.contact.state) {
            return Vec::new();
        }
        let rides = crate::game::server_side::mob_rides::ServerMobRides::from_parts(
            lp.common.lv.store.view(),
            self.server.levels.0.directory(),
            &self.server.players,
        );
        let mut level = sunrise_sim::health::DamageLevel::of(
            &mut lp.common.lv.world,
            self.common.level_data.game_time,
            self.common.pack.assets.registry,
            Some(server_world_items!(self)),
            Some(&self.common.pack.block_registries),
            &self.common.damage_hooks,
            server_damage_tags!(self),
            &rides,
        )
        .with_clocks(self.common.ui.clocks.loot_values());
        step_on(StepLevel::Server(&mut level), step, velocity)
    }

    pub(in crate::game) fn server_item_fall_on(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        on: BlockPos,
        distance: f64,
    ) {
        self.item_fall_on(lp, id, on, distance);
    }

    pub(in crate::game) fn server_item_post_move_contacts(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &mut ItemEntity,
        (id, pos, vel, fall, fire, ticks): (u32, Vec3, &mut Vec3, &mut f64, &mut i32, u32),
        client: bool,
    ) -> bool {
        let mut motion = ItemMotion {
            id,
            pos,
            vel,
            fall,
            fire,
            ticks,
        };
        for write in self.server_body_step_on(
            lp,
            (id, "minecraft:item"),
            (pos, item.bounds_at(pos)),
            &item.ground,
            &mut *motion.vel,
        ) {
            self.apply_item_write(lp, item, &mut motion, write);
            if item.health <= 0 {
                return false;
            }
        }
        if !client {
            self.sweep_item_inside(lp, item, motion);
            if item.health <= 0 {
                return false;
            }
        }
        true
    }
}

/// One `ItemEntity.tick`, with the fluid push and the bubble column decided by
/// the `Entity` defaults every kind shares: fluids, move, column, settle,
/// fluids again. Returns false when the item should be removed. A server's tick
/// runs the halves itself, with the landing's `Block.fallOn` between them.
impl crate::game::ServerGame<'_> {
    /// Tick an item owned by the caller. The two results are ordinary survival
    /// and explicit consumption by a block-contact handler. `escape_speed`:
    /// the item is inside a block and moves without physics this tick, pushed
    /// out at this speed.
    /// The item's `Entity.checkInsideBlocks`, run at its batch with the part's
    /// contact fired mid-walk: the shared sweep over the item's move, the staged
    /// fire over a lent level (as `item_fall_on` lends one), and the flush of
    /// the queued writes into this item, its own tick. Nothing runs without a
    /// listening part: one `any_inside` test is the whole cost.
    pub fn sweep_item_inside(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &mut ItemEntity,
        motion: ItemMotion<'_>,
    ) {
        use mod_api::InsideEntityAccess as _;
        let fire_before = *motion.fire;
        let burning_before = fire_before > 0 && item_can_burn(self, item);
        let mut effects = mod_api::InsideEffects::default();
        let mut inside = ItemInside {
            game: self,
            item,
            id: motion.id,
            pos: motion.pos,
            lp: &mut *lp,
        };
        let movement = sunrise_world::entity_move::MovementRecord {
            from: inside.item.previous,
            to: motion.pos,
            original: None,
        };
        let mut visited = std::mem::take(&mut inside.game.server.inside_visited_scratch);
        visited.clear();
        let _ = sunrise_sim::block_contact::sweep_movements(
            &mut inside,
            &[movement],
            &mut visited,
            &mut effects,
        );
        let ItemInside {
            game,
            item,
            lp: inside_lp,
            ..
        } = inside;
        visited.clear();
        game.server.inside_visited_scratch = visited;
        // `applyAndClear`: the queued effects and callbacks apply in the
        // collector's order, in this item's tick, until it is destroyed.
        let mut access = ItemInsideAccess {
            game,
            item,
            motion,
            lp: inside_lp,
        };
        effects.apply_and_clear(&mut access);
        let at = access.motion.pos;
        if access
            .game
            .rain_falls_on(&*access.lp, at, access.item.bounds_at(at).max_position().y)
        {
            *access.motion.fire = (*access.motion.fire).min(0);
        }
        if !access.is_on_fire() {
            if burning_before {
                let random = entity_random_of(&mut *access.lp, access.motion.id);
                let pitch = 1.6 + (random.next_float() - random.next_float()) * 0.4;
                access.game.server_play_sound(
                    "minecraft:entity.generic.extinguish_fire",
                    at.components(),
                    0.7,
                    pitch,
                );
            }
            if *access.motion.fire <= fire_before {
                *access.motion.fire = 0;
            }
        }
    }

    /// Apply a contact Part's write to the moving item. Items hold a multiplier
    /// for the next move (`makeStuckInBlock`), but keep no active effects.
    pub(in crate::game::server_side) fn apply_item_write(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &mut ItemEntity,
        motion: &mut ItemMotion<'_>,
        write: mod_api::EntityWrite,
    ) {
        let triple = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
        match write {
            mod_api::EntityWrite::Push(v) => {
                *motion.vel = motion.vel.add_vector(triple(v));
            }
            mod_api::EntityWrite::SetMovement(v) => *motion.vel = triple(v),
            mod_api::EntityWrite::StuckIn(v) => {
                item.stuck = triple(v);
                *motion.fall = 0.0;
            }
            mod_api::EntityWrite::Hurt {
                damage_type,
                amount,
            } => {
                if let Some(name) =
                    mod_api::__private::parts_installation::damage_type_name(damage_type)
                {
                    self.hurt_lent_item_entity(
                        lp,
                        item,
                        (motion.id, motion.pos),
                        amount,
                        name,
                        None,
                        None,
                        None,
                    );
                }
            }
            mod_api::EntityWrite::ResetFallDistance => *motion.fall = 0.0,
            mod_api::EntityWrite::SetFireTicks(ticks) => *motion.fire = ticks,
            mod_api::EntityWrite::AddEffect { .. } => {}
        }
    }

    /// The projectile's `Entity.checkInsideBlocks`, the same batch sweep the
    /// item's is: the shared walk over its move, the staged fire over a lent
    /// level, and the flush into this projectile's own tick.
    pub fn sweep_projectile_inside(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        shot: &mut Projectile,
        motion: ProjectileMotion<'_>,
    ) {
        // A client's copy takes no block effects of its own: its fire is the
        // server's flag, and the blocks are the server's.
        let builtins = shot.applies_block_effects() && self.is_logical_server();
        if !builtins
            && !sunrise_sim::block_contact::HOOKS
                .get()
                .is_some_and(|hooks| (hooks.any_inside)())
        {
            return;
        }
        let (fire_before, was_on_fire) = (shot.fire_ticks, shot.burning());
        let mut effects = mod_api::InsideEffects::default();
        let mut inside = ProjectileInside {
            game: self,
            shot,
            builtins,
            id: motion.id,
            pos: motion.pos,
            lp: &mut *lp,
        };
        let movement = sunrise_world::entity_move::MovementRecord {
            from: inside.shot.previous,
            to: motion.pos,
            original: None,
        };
        let mut visited = std::mem::take(&mut inside.game.server.inside_visited_scratch);
        visited.clear();
        let _ = sunrise_sim::block_contact::sweep_movements(
            &mut inside,
            &[movement],
            &mut visited,
            &mut effects,
        );
        let ProjectileInside {
            game,
            shot,
            lp: inside_lp,
            ..
        } = inside;
        visited.clear();
        game.server.inside_visited_scratch = visited;
        let mut access = ProjectileInsideAccess {
            game,
            shot,
            motion,
            lp: inside_lp,
        };
        effects.apply_and_clear(&mut access);
        let ProjectileInsideAccess {
            game,
            shot,
            motion,
            lp: access_lp,
        } = access;
        if !builtins || !shot_alive(shot) {
            return;
        }
        let at = motion.pos;
        let in_rain = game.rain_falls_on(&*access_lp, at, shot.bounds_at(at).max_position().y);
        if let Some(pitch) =
            shot.finish_block_effects(motion.random, fire_before, was_on_fire, in_rain)
        {
            game.server_play_sound(
                "minecraft:entity.generic.extinguish_fire",
                [at.x, at.y, at.z],
                0.7,
                pitch,
            );
        }
    }

    /// `Projectile.mayInteract` as NeoForge has it: a player owner's
    /// `ServerPlayer.mayInteract` (inside the world border, not under spawn
    /// protection), yes with no owner (or one that is gone), else
    /// `canEntityGrief` for the owner.
    pub(in crate::game) fn projectile_may_interact(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        shot: &Projectile,
        pos: BlockPos,
    ) -> bool {
        let guest = match self.resolved_projectile_owner(lp, shot.owner, shot.guest) {
            None => return true,
            Some(sunrise_sim::mobs::Who::Player) => shot.guest,
            Some(sunrise_sim::mobs::Who::Mob(id)) => match self.lan_guest_conn_by_id(id) {
                Some(conn) => Some(conn),
                None => return self.can_entity_grief(lp, Some(id)),
            },
        };
        let protection = guest
            .zip(self.server.lan.as_ref())
            .and_then(|(conn, host)| self.spawn_protection_for(host, host.hub.guest(conn)?.uuid));
        lp.common
            .lv
            .border
            .geometry()
            .is_within_bounds(f64::from(pos.x), f64::from(pos.z), 0.0)
            && !protection.is_some_and(|radius| {
                self.spawn_protects(radius, lp.common.lv.dim().id(), [pos.x, pos.y, pos.z])
            })
    }

    /// Resolve optional direct/causing source handles against the live level during
    /// an inside-block callback flush, including the currently swept subject (whose row
    /// may be temporarily lent out of its table). Returns `None` if an explicitly
    /// supplied handle is stale or unresolvable so the caller reports `false` without
    /// dropping attribution or rolling back sibling operations.
    pub(in crate::game) fn resolve_inside_damage_sources(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        subject_id: u32,
        subject_target: Target,
        subject_pos: [f64; 3],
        direct: Option<mod_api::EntityRef>,
        causing: Option<mod_api::EntityRef>,
    ) -> Option<(Option<Target>, Option<Target>, Option<[f64; 3]>)> {
        let resolve = |handle: mod_api::EntityRef| {
            let id = handle.id().get();
            let resolved = if !self.is_logical_server()
                || self.common.native_lifecycle.epoch() != Some(handle.epoch())
            {
                None
            } else if id == subject_id {
                Some((subject_target, Some(subject_pos)))
            } else {
                self.native_entity_target(lp, handle)
                    .filter(|&target| self.target_level(lp, target) == lp.common.lv.dim())
                    .map(|target| (target, self.target_position(lp, target)))
            };
            resolved.ok_or_else(|| {
                log::warn!(
                    "entity_inside: cannot resolve damage source {id} in the swept entity's level"
                );
            })
        };
        let direct = direct.map(resolve).transpose().ok()?;
        let causing = causing.map(resolve).transpose().ok()?;
        Some((
            direct.map(|(target, _)| target),
            causing.map(|(target, _)| target),
            direct.and_then(|(_, pos)| pos),
        ))
    }

    /// `Projectile.hurtServer`: always returns `false`, marking non-immune
    /// projectiles hurt (`sync_delta` gets `VELOCITY`, `Entity.markHurt`).
    pub(in crate::game) fn hurt_lent_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        (shot, id): (&mut Projectile, u32),
        damage_type: &str,
        direct: Option<Target>,
        causing: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        let creative = self.creative_source_of(lp, causing);
        let vanilla = self.saved_refuses_damage(lp, id, damage_type, creative);
        let source = sunrise_sim::health::HurtSource {
            damage_type,
            causing: causing
                .and_then(|t| self.network_entity_id(lp, t))
                .unwrap_or(0),
            direct: direct
                .and_then(|t| self.network_entity_id(lp, t))
                .unwrap_or(0),
            position,
            direct_type: None,
        };
        if !self.native_nonliving_invulnerable(lp, id, shot.entity_type(), source, vanilla) {
            shot.sync_delta.insert(SyncBits::VELOCITY);
        }
        false
    }

    /// An `entity_inside` part's contact for a kind the batch ticks, fired
    /// mid-walk over a lent level, the whole callback staged: only an answering
    /// callback's writes join the walk, and a panic there is contained, leaving
    /// the batch's rows and the level as they were. The level is lent and given
    /// back per contact, as `item_fall_on` lends its own (#2194's carrier
    /// discipline).
    pub(in crate::game::server_side) fn fire_batch_inside(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: i32,
        kind: &'static str,
        state: sunrise_world::registry::BlockStateId,
        at: sunrise_core::position::BlockPos,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) {
        let Some(dimension) = sunrise_sim::block_contact::current_level() else {
            return;
        };
        if !sunrise_sim::block_contact::HOOKS
            .get()
            .is_some_and(|hooks| (hooks.inside_listens)(state))
        {
            return;
        }
        let mut lent = match sunrise_sim::health::LentLevel::take(&mut lp.common.lv.world) {
            Ok(lent) => lent,
            Err(refusal) => {
                log::warn!(
                    "Sunrise: entity {entity} inside contact skipped, level random is lent: {refusal:?}"
                );
                return;
            }
        };
        let rides = crate::game::server_side::mob_rides::ServerMobRides::from_parts(
            lp.common.lv.store.view(),
            self.server.levels.0.directory(),
            &self.server.players,
        );
        let mut level = sunrise_sim::health::DamageLevel::lent(
            &lp.common.lv.world,
            self.common.level_data.game_time,
            self.common.pack.assets.registry,
            &mut lent,
            Some(server_world_items!(self)),
            Some(&self.common.pack.block_registries),
            &self.common.damage_hooks,
            server_damage_tags!(self),
            &rides,
        )
        .with_clocks(self.common.ui.clocks.loot_values())
        .with_effects(crate::game::entity_server::hit_effects_of!(lp; self, None))
        .with_reads(crate::game::entity_server::hit_reads_of!(lp; self));
        if let Some(hooks) = sunrise_sim::block_contact::HOOKS.get() {
            (hooks.inside_fire)(
                &mut level, dimension, entity, kind, state, at, precise, effects,
            );
        }
        if let Err(refusal) = lent.give_back(&mut lp.common.lv.world) {
            log::error!(
                "Sunrise: entity {entity} inside contact could not settle the level random: {refusal:?}"
            );
        }
    }
}

/// The backing slots and pending loot roll of container entity `id`, edited where they sit: no loot roll, no resize, no journal.
pub(in crate::game) fn raw_entity_slots_mut<R>(
    level: &mut sunrise_gameplay_common::game::CommonLevel,
    id: u32,
    boat_loot_out: Option<
        &mut Vec<(
            sunrise_sim::store::key::EntityKey,
            Option<sunrise_sim::save::PendingContainerLoot>,
        )>,
    >,
    edit: impl FnOnce(
        &mut Vec<Option<sunrise_items::items::ItemStack>>,
        &mut Option<sunrise_sim::save::PendingContainerLoot>,
    ) -> R,
) -> Option<R> {
    use sunrise_level::containers::BlockEntity;
    let chest_key = (
        i32::MAX - 15,
        sunrise_gameplay_common::game::minecarts::CART_KEY_Y,
        id as i32,
    );
    let entity = level
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()?;
    if let Some(cart) = level
        .bodies
        .carts
        .get_mut(entity)
        .filter(|c| c.kind.slots() > 0)
    {
        if !matches!(
            level.world.block_entities.get(&chest_key),
            Some(BlockEntity::Chest(_))
        ) {
            return Some(edit(&mut cart.items, &mut cart.loot));
        }
        let mut loot = cart.loot.take();
        let Some(BlockEntity::Chest(open)) = level.world.block_entities.get_mut(&chest_key) else {
            unreachable!("the open chest was just found")
        };
        let out = edit(open, &mut loot);
        cart.loot = loot;
        return Some(out);
    }
    if let Some(boat) = level.bodies.boats.get_mut(entity).filter(|b| b.chest) {
        let mut loot = level
            .store
            .raw(entity)
            .and_then(sunrise_sim::save::PendingContainerLoot::from_tag);
        let before = loot.clone();
        let out = match level.world.block_entities.get_mut(&chest_key) {
            Some(BlockEntity::Chest(open)) => edit(open, &mut loot),
            _ => edit(&mut boat.items, &mut loot),
        };
        if loot != before
            && let Some(boat_loot_out) = boat_loot_out
        {
            boat_loot_out.push((entity, loot));
        }
        return Some(out);
    }
    let chested = sunrise_sim::mobs::mob_synced_ref(&level.store, entity)
        .and_then(|synced| synced.species())
        .and_then(|species| species.chested())
        .unwrap_or(false);
    let mob = level.bodies.mobs.get_mut(entity).filter(|_| chested)?;
    Some(edit(&mut mob.extra.items, &mut None))
}

/// `level` with `effects` attached: the effects come first so they read the level's dimension before `level` borrows its world.
pub(in crate::game) fn effects_first<'a>(
    effects: sunrise_sim::health::HitEffects<'a>,
    level: sunrise_sim::health::DamageLevel<'a>,
) -> sunrise_sim::health::DamageLevel<'a> {
    level.with_effects(effects)
}

/// What a hit lends its listeners besides the level ([`sunrise_client::health::HitEffects`]):
/// the level sound queue and sound-seed stream, and the entity the site lends (`$lend`: an
/// `Option<`[`HitLend`](sunrise_client::health::HitLend)`>`, `None` where nothing is lent). Only field borrows of
/// `$game`, so it composes with the borrows of [`damage_level_of`].
macro_rules! hit_effects_of {
    // A site whose `$game` is borrowed whole queues into its own `$sounds`, which it appends to
    // `creatures.lan_sounds` once the level is dropped (the seeds are still drawn at the call).
    ($lp:expr; $game:ident, $lend:expr, in $sounds:expr) => {
        sunrise_sim::health::HitEffects::new(
            &mut $sounds,
            $game.server.lan.as_ref().map(|lan| &lan.hub),
            $lp.common.lv.dim().id(),
            $game.common.native_lifecycle.epoch(),
            $lend,
        )
    };
    ($lp:expr; $game:ident, $lend:expr) => {
        crate::game::entity_server::hit_effects_of!($lp; $game, $lend; $lp.common.lv.dim())
    };
    // A site holding a field of the level mutably names the dimension it read before.
    ($lp:expr; $game:ident, $lend:expr; $dim:expr) => {
        sunrise_sim::health::HitEffects::new(
            &mut $game.server.pending_native_sounds,
            $game.server.lan.as_ref().map(|lan| &lan.hub),
            $dim.id(),
            $game.common.native_lifecycle.epoch(),
            $lend,
        )
    };
}
/// What a hit's listeners need from `$game` to name and read the living entities the hit lends
/// ([`HitReads`](sunrise_client::health::HitReads)), as field-level borrows; none before the
/// world has an epoch. It asks nothing: the views it backs exist only inside a callback the
/// hit dispatches, behind that callback's own subscription check.
macro_rules! hit_reads_of {
    ($lp:expr; $game:expr) => {
        $game
            .common
            .native_lifecycle
            .epoch()
            .map(|epoch| sunrise_sim::health::HitReads {
                epoch,
                living_types: $game.common.res.living_type_keys(),
                attributes: $game.common.motion.attributes(),
                player_effects: Some(&$lp.common.pl.potion_effects),
                player_equipment: acting_equipment!($lp.common.pl),
                player_uuid: $game.server.players.actor_uuid(),
                player_incarnation:
                    $crate::game::server_side::world_ops_server::acting_player_incarnation(
                        &$game.server.players,
                        &$game.server.levels.0,
                    ),
                player_attachments: $game
                    .server
                    .players
                    .installed_header()
                    .map(|header| &*header.attachments),
                entity_attachments: Some(&*$game.common.entity_attachments),
            })
    };
}
#[allow(unused_imports)]
pub(in crate::game) use hit_reads_of;
/// A hit's one decision about its causing entity id `$causing` (0 for none): `(id, a `HitHost` listens, the causer's store key when it is a mob, the parked guest it may be)`; without a listener it looks nothing up.
macro_rules! causer_decision {
    ($lp:expr; $game:ident, $causing:expr) => {{
        let causing: i32 = $causing;
        let listened = causing != 0 && sunrise_sim::health::hit_host_listened();
        let mob = listened
            .then(|| {
                let id = mod_api::EntityId::new(u32::try_from(causing).ok()?)?;
                let key = $lp.common.lv.store.by_id(id)?.entity_key()?;
                $lp.common.lv.bodies.mobs.contains(key).then_some(key)
            })
            .flatten();
        let in_place = $lp
            .common
            .pl
            .player
            .as_ref()
            .is_some_and(|p| p.entity_id == causing);
        let parked = (listened && mob.is_none() && !in_place)
            .then(|| $game.native_parked_causer($lp, causing))
            .flatten();
        (causing, listened, mob, parked)
    }};
}
#[allow(unused_imports)]
pub(in crate::game) use causer_decision;
/// Binds `$victim` (the mob at store key `$key`) and `$lend` (an `Option<HitLend>` of the causer `$decision` lends its listeners) in the caller's scope; the causer's base is a copy kept beside them.
macro_rules! victim_and_causer {
    ($lp:expr; $game:ident, $key:expr, $causing:expr, $decision:expr => $victim:ident, $lend:ident) => {
        let (key, causing): (sunrise_sim::store::key::EntityKey, i32) = ($key, $causing);
        let (_, listened, mob, parked): (
            i32,
            bool,
            Option<sunrise_sim::store::key::EntityKey>,
            Option<u32>,
        ) = $decision;
        let causer_base = mob.filter(|&other| other != key).map(|other| {
            $lp.common
                .lv
                .store
                .base(other)
                .copied()
                .expect("a causer mob has its base")
        });
        let ($victim, $lend) = match mob {
            Some(other) if other != key => {
                let (victim, causer) = $lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get_pair_mut(key, other)
                    .expect("the victim and its causer are two mobs");
                (
                    victim,
                    sunrise_sim::health::HitLend::mob(
                        causer,
                        causer_base.as_ref().expect("a causer mob has its base"),
                        sunrise_sim::mobs::mob_synced_ref(&$lp.common.lv.store, other)
                            .expect("a causer mob has its synced slots"),
                    ),
                )
            }
            Some(_) => (
                $lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .expect("the victim is a mob"),
                None,
            ),
            None => (
                $lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .expect("the victim is a mob"),
                if listened {
                    sunrise_sim::health::HitLend::attacking_player(
                        $lp.common.pl.player.as_deref_mut(),
                        causing,
                        &$lp.common.pl.potion_effects,
                        acting_equipment!($lp.common.pl),
                    )
                    .or_else(|| {
                        sunrise_sim::health::HitLend::parked_guest(
                            $game.server.lan.as_ref().map(|lan| &lan.hub),
                            parked?,
                            &$game.server.players,
                        )
                    })
                } else {
                    None
                },
            ),
        };
    };
}
#[allow(unused_imports)]
pub(in crate::game) use victim_and_causer;
/// Binds `$lend` in the caller's scope to the causer `$decision` lends its listeners when the player in place is hit: a mob of the level (its base a copy) or a parked guest's record.
macro_rules! player_victim_causer {
    ($lp:expr; $game:ident, $decision:expr => $lend:ident) => {
        let (causing, _, mob, parked): (
            i32,
            bool,
            Option<sunrise_sim::store::key::EntityKey>,
            Option<u32>,
        ) = $decision;
        let mut causer_base = mob.and_then(|key| $lp.common.lv.store.base(key).copied());
        let $lend = match mob {
            Some(key) => causer_base
                .as_mut()
                .filter(|base| base.id.get() as i32 == causing)
                .and_then(|base| {
                    sunrise_sim::health::HitLend::mob(
                        $lp.common.lv.bodies.mobs.get_mut(key)?,
                        base,
                        sunrise_sim::mobs::mob_synced_ref(&$lp.common.lv.store, key)?,
                    )
                }),
            None => parked.and_then(|conn| {
                sunrise_sim::health::HitLend::parked_guest(
                    $game.server.lan.as_ref().map(|lan| &lan.hub),
                    conn,
                    &$game.server.players,
                )
            }),
        };
    };
}
#[allow(unused_imports)]
pub(in crate::game) use player_victim_causer;
/// The level `$game` ticks, lent to a hit's damage hooks with its block registry and merged
/// tag tables, so a mob or the player beside them can take the hit. `$attack` is the
/// [`Attack`](sunrise_client::health::Attack) the site took first. Every site names what it
/// lends, in one place: its credit (a per-victim plan's loan, `prepare_knockback_credit`, or
/// `no_push` for a site that never makes a living push: a damage type tagged `no_knockback`, or
/// a check that pushes nothing), and the entity whose own random its listeners may draw
/// (`$lend`: the attacker the site holds a live borrow of, built with `HitLend`, or `None` where
/// it cannot lend one).
macro_rules! damage_level_at {
    ($dim:expr; $lp:expr; $game:ident, $attack:expr, no_push, $lend:expr $(, $equipment:expr)? => $level:ident) => {
        let __rides = crate::game::server_side::mob_rides::ServerMobRides::from_parts(
            $lp.common.lv.store.view(),
            $game.server.levels.0.directory(),
            &$game.server.players,
        );
        let $level = &mut crate::game::entity_server::effects_first(
            crate::game::entity_server::hit_effects_of!($lp; $game, $lend; $dim),
            sunrise_sim::health::DamageLevel::of(
                &mut $lp.common.lv.world,
                $game.common.level_data.game_time,
                $game.common.pack.assets.registry,
                Some(server_world_items!($game)),
                Some(&$game.common.pack.block_registries),
                &$game.common.damage_hooks,
                server_damage_tags!($game),
                &__rides,
            )
            .attacked_by($attack)
            .no_push()
            .with_variants(world_variants!($game))
            .with_clocks($game.common.ui.clocks.loot_values())
            .with_mob_hurt_handoff(&mut $game.server.paused_mob_hurt.0),
        )
        .with_reads(crate::game::entity_server::hit_reads_of!($lp; $game))
        $(.with_player_equipment($equipment))?;
    };
    ($dim:expr; $lp:expr; $game:ident, $attack:expr, $credit:expr, $lend:expr => $level:ident) => {
        let __rides = crate::game::server_side::mob_rides::ServerMobRides::from_parts(
            $lp.common.lv.store.view(),
            $game.server.levels.0.directory(),
            &$game.server.players,
        );
        let $level = &mut crate::game::entity_server::effects_first(
            crate::game::entity_server::hit_effects_of!($lp; $game, $lend; $dim),
            sunrise_sim::health::DamageLevel::of(
                &mut $lp.common.lv.world,
                $game.common.level_data.game_time,
                $game.common.pack.assets.registry,
                Some(server_world_items!($game)),
                Some(&$game.common.pack.block_registries),
                &$game.common.damage_hooks,
                server_damage_tags!($game),
                &__rides,
            )
            .attacked_by($attack)
            .with_knockback_credit($credit)
            .with_variants(world_variants!($game))
            .with_clocks($game.common.ui.clocks.loot_values())
            .with_mob_hurt_handoff(&mut $game.server.paused_mob_hurt.0),
        )
        .with_reads(crate::game::entity_server::hit_reads_of!($lp; $game));
    };
    ($dim:expr; $lp:expr; $game:ident, $attack:expr, no_push, $lend:expr $(, $equipment:expr)?) => {
        &mut crate::game::entity_server::effects_first(
            crate::game::entity_server::hit_effects_of!($lp; $game, $lend; $dim),
            sunrise_sim::health::DamageLevel::of(
                &mut $lp.common.lv.world,
                $game.common.level_data.game_time,
                $game.common.pack.assets.registry,
                Some(server_world_items!($game)),
                Some(&$game.common.pack.block_registries),
                &$game.common.damage_hooks,
                server_damage_tags!($game),
                &crate::game::server_side::mob_rides::ServerMobRides::from_parts(
                    $lp.common.lv.store.view(),
                    $game.server.levels.0.directory(),
                    &$game.server.players,
                ),
            )
            .attacked_by($attack)
            .no_push()
            .with_variants(world_variants!($game))
            .with_clocks($game.common.ui.clocks.loot_values())
            .with_mob_hurt_handoff(&mut $game.server.paused_mob_hurt.0),
        )
        .with_reads(crate::game::entity_server::hit_reads_of!($lp; $game))
        $(.with_player_equipment($equipment))?
    };
    ($dim:expr; $lp:expr; $game:ident, $attack:expr, $credit:expr, $lend:expr) => {
        &mut crate::game::entity_server::effects_first(
            crate::game::entity_server::hit_effects_of!($lp; $game, $lend; $dim),
            sunrise_sim::health::DamageLevel::of(
                &mut $lp.common.lv.world,
                $game.common.level_data.game_time,
                $game.common.pack.assets.registry,
                Some(server_world_items!($game)),
                Some(&$game.common.pack.block_registries),
                &$game.common.damage_hooks,
                server_damage_tags!($game),
                &crate::game::server_side::mob_rides::ServerMobRides::from_parts(
                    $lp.common.lv.store.view(),
                    $game.server.levels.0.directory(),
                    &$game.server.players,
                ),
            )
            .attacked_by($attack)
            .with_knockback_credit($credit)
            .with_variants(world_variants!($game))
            .with_clocks($game.common.ui.clocks.loot_values())
            .with_mob_hurt_handoff(&mut $game.server.paused_mob_hurt.0),
        )
        .with_reads(crate::game::entity_server::hit_reads_of!($lp; $game))
    };
}
macro_rules! damage_level_of {
    ($lp:expr; $game:ident, $attack:expr, no_push, $lend:expr $(, $equipment:expr)? => $level:ident) => {
        crate::game::entity_server::damage_level_at!(
            $lp.common.lv.store.level(); $lp; $game, $attack, no_push, $lend $(, $equipment)? => $level
        );
    };
    ($lp:expr; $game:ident, $attack:expr, $credit:expr, $lend:expr => $level:ident) => {
        crate::game::entity_server::damage_level_at!(
            $lp.common.lv.store.level(); $lp; $game, $attack, $credit, $lend => $level
        );
    };
    ($lp:expr; $game:ident, $attack:expr, no_push, $lend:expr $(, $equipment:expr)?) => {
        crate::game::entity_server::damage_level_at!(
            $lp.common.lv.store.level(); $lp; $game, $attack, no_push, $lend $(, $equipment)?
        )
    };
    ($lp:expr; $game:ident, $attack:expr, $credit:expr, $lend:expr) => {
        crate::game::entity_server::damage_level_at!(
            $lp.common.lv.store.level(); $lp; $game, $attack, $credit, $lend
        )
    };
}
#[allow(unused_imports)]
pub(in crate::game) use damage_level_at;
#[allow(unused_imports)]
pub(in crate::game) use damage_level_of;
/// `$game`'s [`PlayerResolver`](sunrise_client::health::PlayerResolver),
/// borrowing only the fields it reads (`Game::acting_uuid`'s).
macro_rules! player_resolver {
    ($lp:expr; $game:ident) => {
        sunrise_sim::health::PlayerResolver {
            in_place: $lp.common.pl.player.is_some().then(|| {
                $game
                    .server
                    .players
                    .actor_uuid()
                    .map(sunrise_sim::lan::playerdata::uuid_ints)
                    .or($game.common.level.player_uuid)
                    .unwrap_or_default()
            }),
            hub: $game.server.lan.as_ref().map(|lan| &lan.hub),
        }
    };
}
#[allow(unused_imports)]
pub(in crate::game) use hit_effects_of;
#[allow(unused_imports)]
pub(in crate::game) use player_resolver;

/// The type ids the minecart kind loads.
pub(in crate::game::server_side) fn loads_as_cart(kind: &str) -> bool {
    super::minecarts::CartKind::from_id(kind).is_some()
}
/// The type id the primed TNT kind loads.
pub(in crate::game::server_side) fn loads_as_tnt(kind: &str) -> bool {
    kind == "minecraft:tnt"
}

impl crate::game::ServerGame<'_> {
    /// The type ids the mob kind loads.
    pub(in crate::game::server_side) fn loads_as_mob(&self, kind: &str) -> bool {
        self.common.res.mob_types().contains_key(kind)
    }
    /// The type ids the boat kind loads.
    pub(in crate::game::server_side) fn loads_as_boat(&self, kind: &str) -> bool {
        sunrise_gameplay_common::game::boats_common::registered_boat(
            kind,
            &self.common.res.items().component_registry,
        )
        .is_some()
    }
    /// Whether `load_listed` loads `kind` as a vehicle that takes its mob
    /// riders (`take_mob_passengers`): a mob, boat, minecart or primed TNT.
    pub(in crate::game::server_side) fn listed_kind_takes_riders(&self, kind: &str) -> bool {
        self.loads_as_mob(kind)
            || self.loads_as_boat(kind)
            || loads_as_cart(kind)
            || loads_as_tnt(kind)
    }

    /// Loads a saved entity as the first kind that claims its type id: `Err` hands the compound back when none does.
    pub fn load_listed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        type Loader = fn(
            &mut crate::game::server_side::ServerTurn,
            &mut crate::game::ServerGame<'_>,
            &str,
            Option<[i32; 4]>,
            Option<[i32; 4]>,
            Tag,
        ) -> Result<(), Tag>;
        const LOADERS: [Loader; 12] = [
            <sunrise_sim::mobs::MobEntityMut<'static> as ServerEntity>::load_nbt,
            <ItemEntity as ServerEntity>::load_nbt,
            <Boat as ServerEntity>::load_nbt,
            <Minecart as ServerEntity>::load_nbt,
            <ArmorStand as ServerEntity>::load_nbt,
            <PrimedTnt as ServerEntity>::load_nbt,
            <FallingBlock as ServerEntity>::load_nbt,
            <ExperienceOrb as ServerEntity>::load_nbt,
            <Projectile as ServerEntity>::load_nbt,
            <Rocket as ServerEntity>::load_nbt,
            <ThrownTrident as ServerEntity>::load_nbt,
            <sunrise_gameplay_common::game::general::GeneralRow as ServerEntity>::load_nbt,
        ];
        let mut tag = tag;
        for load in LOADERS {
            match load(lp, self, kind, uuid, player_uuid, tag) {
                Ok(()) => return Ok(()),
                Err(back) => tag = back,
            }
        }
        Err(tag)
    }

    /// The ids of every live entity in the level and of their dragon parts.
    pub(in crate::game::server_side) fn live_entity_ids(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> HashSet<u32> {
        let store = &lp.common.lv.store;
        let mut alive = HashSet::with_capacity(store.live_count());
        for (key, base) in store.iter_live_bases() {
            alive.insert(base.id.get());
            alive.extend(store.parts_of(key).map(|part| part.part_id.get()));
        }
        alive
    }
}

impl ServerEntity for sunrise_sim::mobs::MobEntityMut<'_> {
    const SERIALIZES_ATTACHMENTS: bool = true;
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        self.mob.kind.type_key
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_mob(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        _uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !game.loads_as_mob(kind) {
            return Err(tag);
        }
        game.load_mob(lp, tag, None);
        Ok(())
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((self.mob.width(), self.mob.height()))
    }
    fn sweeps_portals(&self) -> bool {
        true
    }
    fn can_use_portal(
        &self,
        base: &EntityBase,
        lp: &crate::game::server_side::ServerTurn,
        game: &crate::game::ServerGame<'_>,
    ) -> bool {
        game.mob_portal_eligible(
            lp,
            sunrise_sim::mobs::MobRead {
                mob: &*self.mob,
                base,
                synced: self.synced,
            },
        )
    }
}

impl ServerEntity for ItemEntity {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        mod_api::__private::entity_types::ITEM
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_item(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !(kind == "minecraft:item") {
            return Err(tag);
        }
        game.load_item(lp, tag, uuid);
        Ok(())
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((0.25, 0.25))
    }
}

impl ServerEntity for ExperienceOrb {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        mod_api::__private::entity_types::EXPERIENCE_ORB
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_orb(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !(kind == "minecraft:experience_orb") {
            return Err(tag);
        }
        game.load_orb(lp, tag, uuid);
        Ok(())
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((0.5, 0.5))
    }
}

impl ServerEntity for Boat {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        self.kind()
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_boat(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !game.loads_as_boat(kind) {
            return Err(tag);
        }
        game.load_boat(lp, tag, uuid, kind);
        Ok(())
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((
            super::boats_common::WIDTH as f32,
            super::boats_common::HEIGHT as f32,
        ))
    }
    fn can_use_portal(
        &self,
        base: &EntityBase,
        lp: &crate::game::server_side::ServerTurn,
        game: &crate::game::ServerGame<'_>,
    ) -> bool {
        game.vehicle_can_use_portal(lp, base.id.get())
    }
}

impl ServerEntity for Minecart {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        sunrise_gameplay_common::game::minecarts::cart_key(self.kind)
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_cart(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !loads_as_cart(kind) {
            return Err(tag);
        }
        game.load_cart(lp, tag, uuid, kind);
        Ok(())
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((
            super::minecarts::WIDTH as f32,
            super::minecarts::HEIGHT as f32,
        ))
    }
    fn can_use_portal(
        &self,
        base: &EntityBase,
        lp: &crate::game::server_side::ServerTurn,
        game: &crate::game::ServerGame<'_>,
    ) -> bool {
        game.vehicle_can_use_portal(lp, base.id.get())
    }
}

impl ServerEntity for ArmorStand {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        mod_api::__private::entity_types::ARMOR_STAND
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_armor_stand(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !(kind == "minecraft:armor_stand") {
            return Err(tag);
        }
        game.load_armor_stand(lp, tag, uuid);
        Ok(())
    }
    /// `ArmorStand.getDefaultDimensions`: the box a portal sweep follows, and
    /// the size its exit is placed by. `ArmorStand.readAdditionalSaveData`
    /// makes a stand without `hasPhysics` (a marker or a `NoGravity` one)
    /// `noPhysics`, so `Entity.isAffectedByBlocks` never runs its sweep and it
    /// enters no portal; a marker's box is `MARKER_DIMENSIONS`, 0 by 0, too.
    fn portal_size(&self) -> Option<(f32, f32)> {
        if self.marker || self.no_gravity {
            return None;
        }
        let (width, height) = armor_stand_size(self);
        Some((width as f32, height as f32))
    }
}

impl ServerEntity for PrimedTnt {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        mod_api::__private::entity_types::TNT
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_tnt(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !loads_as_tnt(kind) {
            return Err(tag);
        }
        game.load_tnt(lp, tag, uuid);
        Ok(())
    }
    /// `PrimedTnt` is 0.98 across.
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((0.98, 0.98))
    }
    fn can_use_portal(
        &self,
        base: &EntityBase,
        lp: &crate::game::server_side::ServerTurn,
        game: &crate::game::ServerGame<'_>,
    ) -> bool {
        game.tnt_can_use_portal(lp, base.id.get())
    }
}

impl ServerEntity for FallingBlock {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        mod_api::__private::entity_types::FALLING_BLOCK
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_falling(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !(kind == "minecraft:falling_block") {
            return Err(tag);
        }
        game.load_falling(lp, tag, uuid);
        Ok(())
    }
}

impl ServerEntity for Projectile {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        Projectile::type_key(self)
    }
    fn portal_after_move(&self) -> bool {
        !matches!(
            self.kind,
            sunrise_sim::projectiles::ProjectileKind::LlamaSpit
                | sunrise_sim::projectiles::ProjectileKind::ShulkerBullet { .. }
        )
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_projectile(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        match kind {
            "minecraft:arrow" | "minecraft:spectral_arrow" => {
                game.load_arrow(lp, kind, tag, uuid, player_uuid);
            }
            id if sunrise_sim::projectiles::arrow_type(id).is_some() => {
                game.load_arrow(lp, kind, tag, uuid, player_uuid);
            }
            "minecraft:llama_spit" | "minecraft:shulker_bullet" => {
                game.load_spit_or_bullet(lp, kind, tag, uuid, player_uuid);
            }
            "minecraft:fireball"
            | "minecraft:small_fireball"
            | "minecraft:dragon_fireball"
            | "minecraft:wind_charge"
            | "minecraft:breeze_wind_charge"
            | "minecraft:wither_skull" => {
                game.load_fireball(lp, kind, tag, uuid, player_uuid);
            }
            id if sunrise_sim::entity_nbt::throwable_kind(id).is_some() => {
                game.load_throwable(lp, kind, tag, uuid, player_uuid);
            }
            _ => return Err(tag),
        }
        Ok(())
    }
    /// Arrows and the thrown items and fireballs a chunk saves.
    fn portal_size(&self) -> Option<(f32, f32)> {
        (super::nether_portal::is_arrow(self) || super::nether_portal::is_portal_projectile(self))
            .then(|| super::nether_portal::projectile_box(self))
    }
    fn portal_from(&self) -> Option<Vec3> {
        Some(self.previous)
    }
    fn portal_sweeps(&self, base: &EntityBase) -> bool {
        !super::nether_portal::is_arrow(self) || !self.stuck || self.previous != base.position()
    }
}

impl ServerEntity for Rocket {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        mod_api::__private::entity_types::FIREWORK_ROCKET
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_rocket(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !(kind == "minecraft:firework_rocket") {
            return Err(tag);
        }
        game.load_rocket(lp, tag, uuid, player_uuid);
        Ok(())
    }
    /// A rocket that carries its owner stays.
    fn portal_size(&self) -> Option<(f32, f32)> {
        (self.attached_to.is_none() && !self.attached).then_some((0.25, 0.25))
    }
    fn portal_from(&self) -> Option<Vec3> {
        Some(self.previous)
    }
}

impl ServerEntity for ThrownTrident {
    #[inline(always)]
    fn type_key(&self) -> mod_api::EntityTypeKey {
        mod_api::__private::entity_types::TRIDENT
    }
    fn portal_after_move(&self) -> bool {
        true
    }
    fn save_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        key: sunrise_sim::store::key::EntityKey,
        keys: &HashSet<ChunkKey>,
    ) -> Option<(ChunkKey, Tag)> {
        game.save_trident(lp, key, keys)
    }
    fn load_nbt(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
        kind: &str,
        uuid: Option<[i32; 4]>,
        _player_uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> Result<(), Tag> {
        if !(kind == "minecraft:trident") {
            return Err(tag);
        }
        game.load_trident(lp, tag, uuid);
        Ok(())
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((0.5, 0.5))
    }
    fn portal_from(&self) -> Option<Vec3> {
        Some(self.previous)
    }
    fn portal_sweeps(&self, base: &EntityBase) -> bool {
        !self.in_ground || self.previous != base.position()
    }
}

#[cfg(test)]
pub(in crate::game) mod no_gravity_stand_tests {
    use super::Entity as _;
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::entities::ArmorStand;
    use sunrise_sim::store::base::EntityBase;

    #[test]
    fn a_no_gravity_stand_is_not_swept_for_the_blocks_it_is_in() {
        let at = Vec3::new(0.5, 100.0, 0.5);
        let base = EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            mod_api::__private::entity_types::ARMOR_STAND,
            [0; 4],
            at,
            300,
        );
        let mut stand = ArmorStand::new(at, 0.0);
        // A resting stand presses a plate (measured beside the real server)...
        assert!(stand.sweeps_blocks_inside() && stand.triggers_blocks(&base));
        // ...a NoGravity one does not, nor does a marker.
        stand.no_gravity = true;
        assert!(!stand.sweeps_blocks_inside());
        stand.no_gravity = false;
        stand.marker = true;
        assert!(!stand.triggers_blocks(&base));
    }
}

#[cfg(test)]
pub(in crate::game) mod load_claim_tests {
    /// `Mob` is first in `load_listed` and claims every id in `mob_types`;
    /// the old load tried every other kind first. Both agree only while no
    /// mob species shares an id with another kind, which this checks.
    #[test]
    fn no_mob_species_is_an_id_another_kind_loads() {
        let others = [
            "minecraft:item",
            "minecraft:experience_orb",
            "minecraft:arrow",
            "minecraft:spectral_arrow",
            "minecraft:llama_spit",
            "minecraft:shulker_bullet",
            "minecraft:fireball",
            "minecraft:small_fireball",
            "minecraft:wind_charge",
            "minecraft:breeze_wind_charge",
            "minecraft:falling_block",
            "minecraft:trident",
            "minecraft:firework_rocket",
            "minecraft:tnt",
            "minecraft:armor_stand",
            "minecraft:ominous_item_spawner",
            "minecraft:ender_dragon",
            "minecraft:end_crystal",
            "minecraft:item_frame",
            "minecraft:glow_item_frame",
            "minecraft:cushion",
            "minecraft:painting",
        ];
        for def in sunrise_sim::mobs::species::ALL {
            let id = format!("minecraft:{}", def.name);
            assert!(!others.contains(&id.as_str()), "{id}");
            assert!(
                sunrise_sim::entity_nbt::throwable_kind(&id).is_none(),
                "{id}"
            );
            assert!(
                sunrise_gameplay_common::game::boats_common::any_boat_wood(&id).is_none(),
                "{id}"
            );
            assert!(
                super::super::minecarts::CartKind::from_id(&id).is_none(),
                "{id}"
            );
        }
    }
}

#[cfg(test)]
pub(in crate::game) mod trident_selector_tests {
    use super::Entity as _;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_sim::store::base::EntityBase;
    use sunrise_sim::thrown_trident::ThrownTrident;

    /// `@e`, `/kill` and `/data` reach a thrown trident like any other entity
    /// (`EntityTypeTest.forClass(Entity.class)`: every entity in the level).
    #[test]
    fn a_thrown_trident_is_a_selector_target() {
        let at = Vec3::new(0.5, 100.0, 0.5);
        let base = EntityBase::new(
            mod_api::EntityId::new(9).unwrap(),
            mod_api::__private::entity_types::TRIDENT,
            [0; 4],
            at,
            300,
        );
        let t = ThrownTrident::remote(at, 0.0, 0.0);
        assert_eq!(t.selector_target(&base), Some(Target::Trident(9)));
    }
}

#[cfg(test)]
pub(in crate::game) mod type_key_tests {
    use super::ServerEntity;
    use mod_api::__private::entity_types as types;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::{
        boats_common::Boat,
        fireworks::Rocket,
        minecarts::{CartKind, Minecart},
    };
    use sunrise_sim::{
        entities::{ArmorStand, ExperienceOrb, ItemEntity},
        mobs::Mob,
        projectiles::{Projectile, ProjectileKind},
        thrown_trident::ThrownTrident,
    };

    #[test]
    fn type_key_per_family() {
        let at = Vec3::new(0.5, 64.0, 0.5);
        assert_eq!(
            ServerEntity::type_key(&Boat::new("oak".into(), at, 0.0)),
            types::OAK_BOAT
        );
        let chest = Boat::new("bamboo".into(), at, 0.0).with_chest();
        assert_eq!(ServerEntity::type_key(&chest), types::BAMBOO_CHEST_RAFT);
        assert_eq!(
            ServerEntity::type_key(&Minecart::new(CartKind::Hopper, at)),
            types::HOPPER_MINECART
        );
        let arrow = ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        };
        assert_eq!(
            ServerEntity::type_key(&Projectile::new(arrow, at, None)),
            types::ARROW
        );
        let spectral = ProjectileKind::SpectralArrow {
            base_damage: 2.0,
            critical: false,
        };
        assert_eq!(
            ServerEntity::type_key(&Projectile::new(spectral, at, None)),
            types::SPECTRAL_ARROW
        );
        assert_eq!(
            ServerEntity::type_key(&ThrownTrident::remote(at, 0.0, 0.0)),
            types::TRIDENT
        );
        assert_eq!(
            ServerEntity::type_key(&Rocket::remote(at)),
            types::FIREWORK_ROCKET
        );
        assert_eq!(
            ServerEntity::type_key(&ExperienceOrb::new(at, 1)),
            types::EXPERIENCE_ORB
        );
        assert_eq!(
            ServerEntity::type_key(&ArmorStand::new(at, 0.0)),
            types::ARMOR_STAND
        );
        let item = ItemEntity::new(
            sunrise_items::items::ItemStack::new("minecraft:stick", 1),
            at,
            0.0,
        );
        assert_eq!(ServerEntity::type_key(&item), types::ITEM);
        let mut mob = Mob::new(sunrise_sim::mobs::sensor_scan_tests::kind(), 0.0);
        let synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&mob, None);
        let body = sunrise_sim::mobs::MobEntityMut {
            mob: &mut mob,
            synced: synced.read(),
        };
        assert_eq!(ServerEntity::type_key(&body), types::COW);
    }
}

use sunrise_gameplay_common::game::block_props::BlockPropsGameExt2 as _;
