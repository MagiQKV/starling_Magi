//! Block-contact walking, honey sliding, in-wall suffocation, and powder-snow/fire temperature tracking.
use super::*;
use smallvec::SmallVec;
use sunrise_world::entity_move::MovementRecord;

/// `pushEntities` (cramming) and the water's hurt (#1760). `isInPowderSnow` was cleared by `baseTick` (see `client_ambient.rs`); the walk's FREEZE effect sets it for a powder snow cell on the tick's path, so a hurt that teleports the mob during the walk keeps it.
#[cfg(test)]
pub(super) fn walk_and_freeze(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    effects_from_blocks(m, base, synced, w, level, events);
    if synced.alive() {
        freeze_tick(m, base, synced, w, level, events);
    }
}
/// `aiStep` (see `inventory_tick.rs`) -> `Entity.applyEffectsFromBlocks` for the blocks that hurt, hold or slide a mob: the cactus (`CactusBlock.entityInside`, 1), the cobweb (stuck at 0.25, 0.05, 0.25), the sweet berry bush (`SweetBerryBushBlock.entityInside`: stuck at 0.8, 0.75, 0.8, and a grown bush pricks for 1 when the mob moved at least 0.003 on X or Z this tick) and the honey block (`honey_slide`). The blocks are those vanilla's own sweep reaches along the mob's move this tick, on the shared inside walk; a part's contact fires mid-walk there.
#[cfg(test)]
pub(crate) fn effects_from_blocks(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    effects_from_blocks_since(m, base, synced, w, level, events, None);
}

/// [`effects_from_blocks`] for a tick that began at `start` (`None`: the server mirror).
#[cfg(test)]
pub(super) fn effects_from_blocks_since(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    start: Option<OldLiving>,
) {
    let mut walk = start_block_walk(m, base, synced, w, level, events, start);
    walk.run(m, base, synced, w, level, events, false);
    flush_mob_inside_hostless(m, base, synced, w, level, events, walk.effects);
    walk.temperature.finish(m, base, synced.read(), w, events);
}

pub(super) fn flush_mob_inside_hostless(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    mut effects: mod_api::InsideEffects,
) {
    if effects.is_empty() {
        return;
    }
    let mut access = MobInsideAccess {
        m,
        base,
        synced,
        w,
        level,
        events,
    };
    effects.apply_and_clear(&mut access);
}

pub(super) fn start_block_walk(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    start: Option<OldLiving>,
) -> MobBlockWalk {
    // Entity.applyEffectsFromBlocks fixes the tick's movements before stepOn: a hurt below that teleports an enderman or a shulker leaves the scan on the path it had. A stepOn teleport (snapTo) has rewritten the mob's live fields by the time the walk below reads them, so the walk reads these.
    let tick_to = base.position();
    let mut movements: SmallVec<[MovementRecord; 4]> = m.moves.records().iter().copied().collect();
    m.moves.clear();
    // The recorded moves, closed to where the mob is; the pose the tick began at only when it recorded none.
    match movements.last() {
        None => movements.push(MovementRecord {
            from: pose_since(m, start).pos,
            to: tick_to,
            original: None,
        }),
        Some(last) if last.to.distance_squared(tick_to) > f64::from(9.999_999_4e-11_f32) => {
            movements.push(MovementRecord {
                from: last.to,
                to: tick_to,
                original: None,
            })
        }
        _ => {}
    }
    // Block.stepOn for the block under a mob on the ground (`getOnPosLegacy`): MagmaBlock.stepOn's hot floor, 1 damage (a mob never sneaks).
    if base.flags.contains(BaseFlags::ON_GROUND) && synced.alive() {
        // 0.2 below the feet, or the supporting block when the centre is over its edge.
        let [x, y, z] = m.block_on_legacy(base, w);
        let carefully = matches!(m.species(), Species::Cat | Species::Ocelot)
            && m.extra.pose == crate::mobs::sync::CROUCHING;
        let state = w.world.block(x, y, z);
        if !carefully
            && w.block_name(x, y, z) == "minecraft:slime_block"
            && let Some(scale) = crate::entities::slime_step_on_scale(base.velocity.y)
        {
            base.velocity.x *= scale;
            base.velocity.z *= scale;
        }
        if !carefully && w.block_name(x, y, z) == "minecraft:magma_block" {
            m.damage(base, synced, level, 1.0, Damage::of(DamageKind::HotFloor));
            // Enderman.hurtServer finishes before stepOn returns; the scan below still uses the movements captured before that hurt.
            hurt_teleports(m, base, synced, w, events);
        }
        // TurtleEggBlock.stepOn: unless it steps carefully, an egg under it breaks one time in a hundred (`destroyEgg`), unless it is a turtle or a bat or mob griefing is off (`canDestroyEgg`); the roll is the level's and comes only after those checks.
        if !carefully
            && w.block_name(x, y, z) == "minecraft:turtle_egg"
            && !matches!(m.species(), Species::Turtle | Species::Bat)
            && w.can_grief(base.id.get())
            && level
                .random()
                .is_ok_and(|random| random.next_int_bound(100).unwrap_or(1) == 0)
        {
            events.push(MobEvent::CrackTurtleEgg { pos: [x, y, z] });
        }
        if crate::block_contact::step_listens(state) {
            use crate::block_contact::{Contact, StepContact, StepLevel};
            let step = StepContact {
                contact: Contact {
                    entity: base.id.get() as i32,
                    kind: &m.kind.id,
                    state,
                    position: sunrise_core::position::BlockPos::new(x, y, z),
                },
                carefully,
                bounds: m.bounds_at(base.position()),
            };
            let view =
                if w.loop_context.side() == sunrise_world::native_load_context::LoopSide::Server {
                    StepLevel::Server(level)
                } else {
                    StepLevel::Client(crate::motion::FrictionLevel {
                        world: w.world,
                        registry: w.registry,
                        context: w.loop_context,
                        side: w.side,
                        coefficient: &|id| Some(w.movement.get(id).ok()?.coefficients.friction),
                    })
                };
            for write in crate::block_contact::step_on(view, step, &mut base.velocity) {
                if !synced.alive() {
                    break;
                }
                apply_entity_write(m, base, synced, w, level, events, write);
            }
        }
    }
    fn apply_entity_write(
        m: &mut Mob,
        base: &mut EntityBase,
        synced: &mut MobSyncedWork,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
        write: mod_api::EntityWrite,
    ) {
        let triple = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
        match write {
            mod_api::EntityWrite::Push(v) => {
                base.velocity = base.velocity.add_vector(triple(v));
            }
            mod_api::EntityWrite::SetMovement(v) => base.velocity = triple(v),
            mod_api::EntityWrite::StuckIn(v) => {
                base.fall_distance = 0.0;
                m.stuck_multiplier = triple(v);
            }
            mod_api::EntityWrite::Hurt {
                damage_type,
                amount,
            } => {
                if let Some(named) =
                    crate::mobs::NamedDamage::from_contact_key(w.side.damage_types(), damage_type)
                {
                    m.damage(
                        base,
                        synced,
                        level,
                        amount,
                        Damage::of(DamageKind::Named(named)),
                    );
                    // The hurt's own teleport, inside it (#1697).
                    hurt_teleports(m, base, synced, w, events);
                }
            }
            mod_api::EntityWrite::ResetFallDistance => base.fall_distance = 0.0,
            mod_api::EntityWrite::SetFireTicks(ticks) => base.fire_ticks = ticks,
            mod_api::EntityWrite::AddEffect {
                effect,
                duration,
                amplifier,
            } => {
                // `LivingEntity.addEffect`, as the write's contract names: one instance an effect, its attribute modifiers stored.
                if let Some(id) = mod_api::__private::effect_key_id(effect) {
                    m.add_effect(synced, id, duration, i32::from(amplifier));
                }
            }
        }
    }
    // `Entity.checkInsideBlocks` itself, the shared walk: each axis of the move in vanilla's order, a 16-iteration budget, one visited set, the alive check. The mob's own per-block moments run mid-walk where vanilla runs them, and the part's contact fires there too, staged. (This is the parity change: the 0.2-block sampling over every box cell this replaced visited blocks in another order; the walk's own commit carries it.)
    MobBlockWalk {
        movements,
        stationary: None,
        stationary_done: false,
        travel: Default::default(),
        visited: Default::default(),
        effects: Default::default(),
        temperature: InsideTemperature::read(m, base, synced.read()),
        start,
    }
}

#[derive(Debug)]
pub(super) struct MobBlockWalk {
    pub(super) movements: SmallVec<[MovementRecord; 4]>,
    pub(super) stationary: Option<crate::block_contact::BoxCellSweep>,
    pub(super) stationary_done: bool,
    pub(super) travel: crate::block_contact::MovementSweep,
    pub(super) visited: crate::fast_hash::FxHashSet<i64>, // LOOKUP
    pub(super) effects: mod_api::InsideEffects,
    pub(super) temperature: InsideTemperature,
    pub(super) start: Option<OldLiving>,
}

impl MobBlockWalk {
    pub(super) fn run(
        &mut self,
        m: &mut Mob,
        base: &mut EntityBase,
        synced: &mut MobSyncedWork,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
        pause_damage: bool,
    ) -> bool {
        let mut inside = MobInside {
            m,
            base,
            synced,
            w,
            level,
            events,
            start: self.start,
        };
        let halt = |inside: &MobInside<'_, '_, '_>| pause_damage && inside.m.hurt_needs_owner();
        // Begin at the old box before sweeping the captured movement. The two passes share the visited set and the collector's first step.
        if !self.stationary_done {
            let walk = self.stationary.get_or_insert_with(|| {
                let start = self.movements[0].from;
                let bounds = inside
                    .m
                    .bounds_at(start)
                    .deflate(Vec3::new(1e-5, 1e-5, 1e-5));
                crate::block_contact::BoxCellSweep::new(bounds, start)
            });
            if matches!(
                walk.run(&mut inside, &mut self.visited, &mut self.effects, halt),
                Ok(false)
            ) {
                return false;
            }
            self.stationary_done = true;
        }
        // Stationary mobs whose deflated box held no contacting block or fluid already checked every cell the zero-length move would re-sweep.
        let at = self.movements[0].from;
        if self.visited.is_empty() && self.movements.iter().all(|mv| mv.from == at && mv.to == at) {
            return true;
        }
        !matches!(
            self.travel.run(
                &mut inside,
                &self.movements,
                &mut self.visited,
                &mut self.effects,
                halt
            ),
            Ok(false)
        )
    }
}

/// Hostless backing for [`mod_api::InsideEntityView`] used only in standalone mob unit tests without a live `Game`. Game-owned mob ticks pause and flush through `Game::flush_mob_inside_live` with a live level loan.
pub(in crate::mobs) struct MobInsideAccess<'a, 'w, 'l> {
    pub(in crate::mobs) m: &'a mut Mob,
    pub(in crate::mobs) base: &'a mut EntityBase,
    pub(in crate::mobs) synced: &'a mut MobSyncedWork,
    pub(in crate::mobs) w: &'a MobWorld<'w>,
    pub(in crate::mobs) level: &'a mut DamageLevel<'l>,
    pub(in crate::mobs) events: &'a mut Vec<MobEvent>,
}

impl MobInsideAccess<'_, '_, '_> {
    pub(super) fn in_loaded_world(&self, pos: [i32; 3]) -> bool {
        let layout = self.w.world.layout();
        pos[1] >= layout.min_y()
            && pos[1] < layout.max_y()
            && self
                .w
                .world
                .chunks
                .contains_key(&(pos[0] >> 4, pos[2] >> 4))
    }

    pub(super) fn current_block(
        &self,
        pos: [i32; 3],
    ) -> Option<sunrise_world::registry::BlockStateId> {
        if !self.in_loaded_world(pos) {
            return None;
        }
        Some(self.w.world.block(pos[0], pos[1], pos[2]))
    }
}

impl mod_api::InsideEntityAccess for MobInsideAccess<'_, '_, '_> {
    fn id(&self) -> u32 {
        self.base.id.get()
    }

    fn kind(&self) -> &str {
        &self.m.kind.id
    }

    fn is_alive(&self) -> bool {
        self.synced.alive()
    }

    fn position(&self) -> [f64; 3] {
        self.base.position().components()
    }

    fn bounding_box(&self) -> [[f64; 3]; 2] {
        let b = self.m.bounds(self.base);
        let (lo, hi) = (b.min_position(), b.max_position());
        [[lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]]
    }

    fn delta_movement(&self) -> [f64; 3] {
        [
            self.base.velocity.x,
            self.base.velocity.y,
            self.base.velocity.z,
        ]
    }

    fn fire_ticks(&self) -> i32 {
        self.base.fire_ticks
    }

    fn is_on_fire(&self) -> bool {
        self.m.is_on_fire(self.base)
    }

    fn fall_distance(&self) -> f64 {
        self.base.fall_distance
    }

    fn block_state(&self, pos: [i32; 3]) -> Option<mod_api::BlockState> {
        self.current_block(pos)
            .and_then(crate::block_contact::state_to_api)
    }

    fn push(&mut self, delta: [f64; 3]) -> bool {
        if !delta.iter().all(|v| v.is_finite()) {
            return false;
        }
        self.base.velocity = self
            .base
            .velocity
            .add_vector(Vec3::new(delta[0], delta[1], delta[2]));
        true
    }

    fn set_delta_movement(&mut self, velocity: [f64; 3]) -> bool {
        if !velocity.iter().all(|v| v.is_finite()) {
            return false;
        }
        self.base.velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        true
    }

    fn make_stuck_in_block(&mut self, speed_multiplier: [f64; 3]) -> bool {
        if !speed_multiplier.iter().all(|v| v.is_finite()) {
            return false;
        }
        self.base.fall_distance = 0.0;
        self.m.stuck_multiplier = Vec3::new(
            speed_multiplier[0],
            speed_multiplier[1],
            speed_multiplier[2],
        );
        true
    }

    fn reset_fall_distance(&mut self) {
        self.base.fall_distance = 0.0;
    }

    fn set_remaining_fire_ticks(&mut self, ticks: i32) {
        self.base.fire_ticks = ticks;
    }

    fn add_effect(&mut self, effect: mod_api::EffectKey, duration: i32, amplifier: u8) -> bool {
        let Some(def) = mod_api::__private::effect_index(effect)
            .and_then(sunrise_game_data::potions::effect_by_index)
        else {
            return false;
        };
        self.m
            .try_add_effect(self.synced, def.id, duration, i32::from(amplifier))
    }

    fn hurt_with_source(
        &mut self,
        damage_type: &str,
        amount: f32,
        direct: Option<mod_api::EntityRef>,
        causing: Option<mod_api::EntityRef>,
    ) -> bool {
        if !amount.is_finite() || amount < 0.0 || direct.is_some() || causing.is_some() {
            return false;
        }
        let Some(kind) = crate::health::resolve_damage_kind(None, damage_type) else {
            return false;
        };
        let hurt = self
            .m
            .damage(self.base, self.synced, self.level, amount, Damage::of(kind));
        // The hurt's own teleport, inside it (#1697).
        hurt_teleports(self.m, self.base, self.synced, self.w, self.events);
        hurt
    }

    fn set_block(&mut self, _pos: [i32; 3], _state: mod_api::BlockState) -> bool {
        false
    }

    fn destroy_block(&mut self, _pos: [i32; 3], _drop: bool) -> bool {
        false
    }

    fn apply_effect(&mut self, effect: mod_api::InsideEffect) {
        match effect {
            mod_api::InsideEffect::Freeze => {
                self.m.in_powder_snow = true;
                if can_freeze(self.m, self.w) {
                    self.synced.set_ticks_frozen(
                        (self.synced.ticks_frozen() + 1)
                            .min(crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE),
                    );
                }
            }
            mod_api::InsideEffect::ClearFreeze => {
                self.synced.set_ticks_frozen(0);
            }
            mod_api::InsideEffect::FireIgnite => {
                self.m.fire_ignite_contact(self.base, self.synced);
            }
            mod_api::InsideEffect::LavaIgnite => {
                if !self.m.fire_immune() {
                    self.m.ignite_for_ticks(self.base, self.synced, 300);
                }
            }
            mod_api::InsideEffect::Extinguish => {
                self.base.fire_ticks = self.base.fire_ticks.min(0);
            }
        }
    }

    fn apply_builtin(&mut self, action: mod_api::__private::BuiltinInsideAction) {
        match action {
            mod_api::__private::BuiltinInsideAction::PowderSnowMelt(pos) => {
                if self.m.is_on_fire(self.base) && self.w.can_grief(self.base.id.get()) {
                    self.events.push(MobEvent::BreakBlock {
                        pos,
                        drop: false,
                        by: None,
                        breaker: None,
                    });
                }
            }
            mod_api::__private::BuiltinInsideAction::LayeredCauldronExtinguish { .. } => {}
            mod_api::__private::BuiltinInsideAction::FireHurt(damage) => {
                self.hurt_with_source("minecraft:in_fire", damage, None, None);
            }
            mod_api::__private::BuiltinInsideAction::LavaHurt => {
                if !self.m.fire_immune()
                    && self.hurt_with_source("minecraft:lava", 4.0, None, None)
                    && !self.synced.silent()
                {
                    self.events.push(MobEvent::Sound(
                        "entity.generic.burn",
                        self.base.position().components(),
                        0.4,
                        2.0 + self.m.random.next_float() * 0.4,
                    ));
                }
            }
        }
    }
}

/// The mob's view of the shared inside walk: its box, its life, the level's blocks, its own `entityInside` moments (kept as their own code, run mid-walk where vanilla runs them), and the part's contact, fired mid-walk over the level random host the mob's tick already holds.
pub(super) struct MobInside<'a, 'w, 'l> {
    pub(super) m: &'a mut Mob,
    pub(super) base: &'a mut EntityBase,
    pub(super) synced: &'a mut MobSyncedWork,
    pub(super) w: &'a MobWorld<'w>,
    pub(super) level: &'a mut DamageLevel<'l>,
    pub(super) events: &'a mut Vec<MobEvent>,
    pub(super) start: Option<OldLiving>,
}

impl crate::block_contact::InsideWalk for MobInside<'_, '_, '_> {
    type Effects = mod_api::InsideEffects;
    type Error = ();
    fn bounds_at(&self, at: Vec3) -> sunrise_core::geometry::Aabb {
        self.m.bounds_at(at)
    }
    fn is_alive(&self) -> bool {
        self.synced.alive()
    }
    fn block(&self, at: sunrise_core::position::BlockPos) -> sunrise_world::registry::BlockStateId {
        self.w.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: sunrise_world::registry::BlockStateId) -> bool {
        self.w.facts.is_air(state)
    }
    fn inside_shape(
        &mut self,
        state: sunrise_world::registry::BlockStateId,
        at: sunrise_core::position::BlockPos,
    ) -> crate::block_contact::InsideShape {
        self.w
            .registry
            .state(state)
            .map_or(crate::block_contact::InsideShape::Full, |def| {
                crate::block_contact::cauldron_inside_shape(self.w.collision, state, def, at)
            })
    }
    fn collided_with_fluid(
        &self,
        at: sunrise_core::position::BlockPos,
        from: Vec3,
        to: Vec3,
    ) -> bool {
        crate::entities::swept_fluid_contact(
            self.w.world,
            self.w.fluid_tables,
            at,
            self.bounds_at(from),
            to.subtract(from),
        )
    }
    fn fluid_inside(
        &mut self,
        at: sunrise_core::position::BlockPos,
        _: i32,
        effects: &mut mod_api::InsideEffects,
    ) -> Result<(), ()> {
        crate::block_contact::queue_fluid_effects(
            effects,
            self.w.fluid_tables.fluid(self.block(at)).kind(),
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
        let (x, y, z) = (at.x, at.y, at.z);
        let p = [x, y, z];
        // The parts' contacts, mid-walk: generated dispatch isolates each part into its own staged collector and absorbs it only on normal return.
        if let Some(hooks) = crate::block_contact::HOOKS.get()
            && let Some(dimension) = crate::block_contact::current_level()
            && (hooks.inside_listens)(state)
        {
            let id = self.base.id.get() as i32;
            (hooks.inside_fire)(
                self.level,
                dimension,
                id,
                &self.m.kind.id,
                state,
                at,
                precise,
                effects,
            );
        }
        let name = &*self.w.facts.get(state).name;
        crate::block_contact::queue_block_effects(effects, name, state, at);
        match name {
            "minecraft:cactus" => {
                self.m.damage(
                    self.base,
                    self.synced,
                    self.level,
                    1.0,
                    Damage::of(DamageKind::Cactus),
                );
                // The hurt's own teleport, inside it, as magma's (#1697).
                hurt_teleports(self.m, self.base, self.synced, self.w, self.events);
            }
            // CampfireBlock.entityInside: a lit campfire hurts a living entity by its fire damage (1, soul 2).
            name @ ("minecraft:campfire" | "minecraft:soul_campfire")
                if self.w.prop(x, y, z, "lit") == Some("true") =>
            {
                let damage = if name == "minecraft:campfire" {
                    1.0
                } else {
                    2.0
                };
                self.m.damage(
                    self.base,
                    self.synced,
                    self.level,
                    damage,
                    Damage::of(DamageKind::Campfire),
                );
                // The hurt's own teleport, inside it, as magma's (#1697).
                hurt_teleports(self.m, self.base, self.synced, self.w, self.events);
            }
            // WebBlock.entityInside -> makeStuckInBlock, which a spider ignores for cobwebs and a wither always.
            "minecraft:cobweb" if !COBWEB_IGNORERS.contains(&self.m.species()) => {
                self.base.fall_distance = 0.0;
                self.m.stuck_multiplier = if self.m.has_effect("minecraft:weaving") {
                    Vec3::new(0.5, 0.25, 0.5)
                } else {
                    Vec3::new(0.25, f64::from(0.05_f32), 0.25)
                };
            }
            "minecraft:sweet_berry_bush"
                if !matches!(self.m.species(), Species::Fox | Species::Bee) =>
            {
                if self.m.species() != Species::Wither {
                    self.base.fall_distance = 0.0;
                    self.m.stuck_multiplier =
                        Vec3::new(f64::from(0.8_f32), 0.75, f64::from(0.8_f32));
                }
                // SweetBerryBushBlock.entityInside: a client-authoritative mount's rider's known movement, else the move since the old pose.
                let moved = self.w.controlling_player_movement.unwrap_or_else(|| {
                    pose_since(self.m, self.start)
                        .pos
                        .subtract(self.base.position())
                });
                if self.w.prop(x, y, z, "age") != Some("0")
                    && moved.horizontal_distance_squared() > 0.0
                    && (moved.x.abs() >= f64::from(0.003_f32)
                        || moved.z.abs() >= f64::from(0.003_f32))
                {
                    self.m.damage(
                        self.base,
                        self.synced,
                        self.level,
                        1.0,
                        Damage::of(DamageKind::SweetBerryBush),
                    );
                    // The hurt's own teleport, inside it, as magma's (#1697).
                    hurt_teleports(self.m, self.base, self.synced, self.w, self.events);
                }
            }
            // PowderSnowBlock.entityInside: a living entity is stuck (and forgets its fall) only while the block at its own feet is powder snow.
            "minecraft:powder_snow"
                if self.w.block_name(
                    self.base.position().x.floor() as i32,
                    self.base.position().y.floor() as i32,
                    self.base.position().z.floor() as i32,
                ) == "minecraft:powder_snow" =>
            {
                if self.m.species() != Species::Wither {
                    self.base.fall_distance = 0.0;
                    self.m.stuck_multiplier =
                        Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32));
                }
                let known_movement = self
                    .w
                    .controlling_player_movement
                    .unwrap_or(self.base.velocity);
                if let Ok(random) = self.level.random()
                    && let Some(velocity) = powder_snow_particle_velocity(known_movement, random)
                {
                    self.events.push(MobEvent::PowderSnowParticle {
                        at: [
                            self.base.position().x,
                            f64::from(y + 1),
                            self.base.position().z,
                        ],
                        velocity,
                    });
                }
            }
            "minecraft:honey_block" => {
                honey_slide(
                    self.m,
                    self.base,
                    self.synced.read(),
                    p,
                    self.level,
                    self.events,
                );
            }
            _ => {}
        }
        Ok(())
    }
}

/// `HoneyBlock.entityInside` for a mob: a falling mob beside the honey block at `p` slides down it (`isSlidingDown`, `doSlideMovement`, `maybeDoSlideEffects`).
pub(super) fn honey_slide(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    p: [i32; 3],
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    let old_delta_y = |dy: f64| dy / f64::from(0.98_f32) + 0.08;
    let new_delta_y = |dy: f64| (dy - 0.08) * f64::from(0.98_f32);
    let [x, y, z] = p.map(f64::from);
    let pos = base.position();
    if base.flags.contains(BaseFlags::ON_GROUND)
        || pos.y > y + 0.9375 - 1.0e-7
        || old_delta_y(base.velocity.y) >= -0.08
    {
        return;
    }
    let dx = (x + 0.5 - pos.x).abs();
    let dz = (z + 0.5 - pos.z).abs();
    let overlap = 0.4375 + f64::from(m.width()) / 2.0;
    if dx + 1.0e-7 <= overlap && dz + 1.0e-7 <= overlap {
        return;
    }
    // doSlideMovement
    let v = base.velocity;
    let old = old_delta_y(v.y);
    base.velocity = if old < -0.13 {
        let factor = -0.05 / old;
        Vec3::new(v.x * factor, new_delta_y(-0.05), v.z * factor)
    } else {
        Vec3::new(v.x, new_delta_y(-0.05), v.z)
    };
    base.fall_distance = 0.0;
    // maybeDoSlideEffects: the slide sound (one time in five, unless silent), then the server's entity event 53 (one time in five).
    let Ok(random) = level.random() else {
        return;
    };
    let sound = random.next_int_bound(5).unwrap_or(1) == 0;
    if sound && !synced.silent() {
        events.push(MobEvent::Sound(
            "block.honey_block.slide",
            [pos.x, pos.y, pos.z],
            1.0,
            1.0,
        ));
    }
    if random.next_int_bound(5).unwrap_or(1) == 0 {
        events.push(MobEvent::EntityEvent {
            mob: base.id.get(),
            event: 53,
            at: [pos.x, pos.y, pos.z],
        });
    }
}
/// The thin box at a body's eyes `Entity.isInWall` tests: 0.8 of the width wide (a float multiplication) and 1e-6 high.
pub(super) fn eye_bounds(width: f32, eye: [f64; 3]) -> Aabb {
    let side = f64::from(width * 0.8_f32);
    let half = [side / 2.0, 1.0e-6 / 2.0, side / 2.0];
    let lo = [0, 1, 2].map(|i| eye[i] - half[i]);
    let hi = [0, 1, 2].map(|i| eye[i] + half[i]);
    Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    )
}
/// `Entity.isInWall` (minus the noPhysics early-out, which the caller applies): visit every cell covered by the thin eye box and ask whether a suffocating collision shape actually intersects it. Width multiplication is a float.
pub(super) fn in_wall(
    width: f32,
    eye: [f64; 3],
    mut intersects: impl FnMut(i32, i32, i32, &Aabb) -> bool,
) -> bool {
    let bounds = eye_bounds(width, eye);
    let lo = [
        bounds.min(Axis::X),
        bounds.min(Axis::Y),
        bounds.min(Axis::Z),
    ];
    let hi = [
        bounds.max(Axis::X),
        bounds.max(Axis::Y),
        bounds.max(Axis::Z),
    ];
    let c0 = lo.map(|v| v.floor() as i32);
    let c1 = hi.map(|v| v.floor() as i32);
    (c0[0]..=c1[0])
        .any(|x| (c0[1]..=c1[1]).any(|y| (c0[2]..=c1[2]).any(|z| intersects(x, y, z, &bounds))))
}
/// The state read after stepOn, just before `Entity.checkInsideBlocks`.
#[derive(Debug)]
pub(super) struct InsideTemperature {
    pub(super) burning: bool,
    pub(super) freezing: bool,
    pub(super) fire_ticks: i32,
}

impl InsideTemperature {
    pub(super) fn read(m: &Mob, base: &EntityBase, synced: MobSyncedRef<'_>) -> Self {
        Self {
            burning: m.is_on_fire(base),
            freezing: synced.ticks_frozen() > 0,
            fire_ticks: base.fire_ticks,
        }
    }

    pub(super) fn finish(
        self,
        m: &mut Mob,
        base: &mut EntityBase,
        synced: MobSyncedRef<'_>,
        w: &MobWorld,
        events: &mut Vec<MobEvent>,
    ) {
        if in_rain(m, base, w) {
            base.fire_ticks = base.fire_ticks.min(0);
        }
        if w.loop_context.side() == sunrise_world::native_load_context::LoopSide::Server {
            if self.burning && !m.is_on_fire(base) || self.freezing && synced.ticks_frozen() == 0 {
                events.push(MobEvent::Sound(
                    "entity.generic.extinguish_fire",
                    base.position().components(),
                    0.7,
                    1.6 + (m.random.next_float() - m.random.next_float()) * 0.4,
                ));
            }
            if !m.is_on_fire(base) && base.fire_ticks <= self.fire_ticks {
                base.fire_ticks = 0;
            }
        }
    }
}
