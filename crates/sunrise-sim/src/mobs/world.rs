//! What mobs read from the level: block solidity, ray clipping for line of
//! sight (`ClipContext.Block.COLLIDER`), sky visibility, light-dependent
//! values and the positions of other entities.
use super::{MobWorld, Seen, Who, data};
use crate::blocks::{BlockFacts, Fluid, VisualShape};
use std::sync::LazyLock;
use sunrise_core::{
    biome::BiomeZoom,
    geometry::{Aabb, ShapeOp, Vec3, VoxelShape, block_floor_height, traverse_blocks},
    position::BlockPos,
};
use sunrise_level::{
    chunk_cursor::ChunkCursor,
    collisions::{CursorSceneCollisions, PowderSnowSubject},
    environment::{Environment, Sample},
};
use sunrise_world::{
    block_collision::{BlockCollisionRegistry, DynamicCollisionWorld},
    clock_layout::ClockValues,
    dimension_type::DimensionFacts,
    environment_attributes::{Attribute, AttributeMap, Value, attribute},
    registry::BlockStateId,
};

/// `EnvironmentAttributes.BEES_STAY_IN_HIVE`, resolved once.
pub static BEES_STAY_IN_HIVE: LazyLock<&'static Attribute> = LazyLock::new(|| {
    attribute("gameplay/bees_stay_in_hive").expect("bees_stay_in_hive is a registered attribute")
});
/// `EnvironmentAttributes.MONSTERS_BURN`, resolved once.
pub static MONSTERS_BURN: LazyLock<&'static Attribute> = LazyLock::new(|| {
    attribute("gameplay/monsters_burn").expect("monsters_burn is a registered attribute")
});

/// Live level inputs that evaluate environment attributes, weather, clocks and dimension lighting.
#[derive(Clone)]
pub struct EnvInputs<'a> {
    pub environment: &'a Environment,
    pub rain: f32,
    pub thunder: f32,
    pub clocks: ClockValues,
    pub dim: &'a DimensionFacts,
    pub biome_zoom: Option<BiomeZoom>,
}

impl std::fmt::Debug for EnvInputs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvInputs")
            .field("rain", &self.rain)
            .field("thunder", &self.thunder)
            .field("clocks", &self.clocks)
            .field("dim", &self.dim.id)
            .field("biome_zoom", &self.biome_zoom)
            .finish_non_exhaustive()
    }
}

impl EnvInputs<'_> {
    /// Evaluates a dimension-level environment attribute using the live weather and clocks.
    pub fn dimension_value(&self, attribute: &Attribute) -> Option<Value> {
        let clock = |name: &str| self.clocks.total_by_name(name).unwrap_or(0);
        let sample = Sample {
            rain: self.rain,
            thunder: self.thunder,
            ..Sample::default()
        };
        self.environment.value_at(attribute, &sample, &clock)
    }

    /// Evaluates a dimension-level boolean attribute using the live weather and clocks.
    pub fn dimension_bool(&self, attribute: &Attribute) -> bool {
        matches!(self.dimension_value(attribute), Some(Value::Bool(true)))
    }

    /// Evaluates a positional environment attribute with the resolved biome maps at the sample point.
    pub fn value_at(
        &self,
        attribute: &Attribute,
        biome: Option<&AttributeMap>,
        post_biome: Option<&AttributeMap>,
    ) -> Option<Value> {
        let clock = |name: &str| self.clocks.total_by_name(name).unwrap_or(0);
        let sample = Sample {
            rain: self.rain,
            thunder: self.thunder,
            biome,
            post_biome,
            ..Sample::default()
        };
        self.environment.value_at(attribute, &sample, &clock)
    }

    /// Computes `Level.getSkyDarken` from `gameplay/sky_light_level`, weather and clocks.
    pub fn sky_darken(&self) -> i32 {
        let clock = |name: &str| self.clocks.total_by_name(name).unwrap_or(0);
        sunrise_level::environment::sky_darken_with_clock(
            self.environment,
            self.rain,
            self.thunder,
            &clock,
        )
    }
}

/// What the level's environment says to mobs, sampled once or evaluated live through `inputs`.
#[derive(Clone, Debug)]
pub struct MobEnv<'a> {
    /// `Level.getSkyDarken`.
    pub sky_darken: i32,
    /// `EnvironmentAttributes.BEES_STAY_IN_HIVE` at the level.
    pub bees_stay_in_hive: bool,
    /// Live environment, weather, clocks and dimension inputs for positional and dimensional queries.
    pub inputs: Option<EnvInputs<'a>>,
}

impl<'a> MobEnv<'a> {
    /// Samples level-wide values from live `EnvInputs` and retains them for positional queries.
    pub fn from_inputs(inputs: EnvInputs<'a>) -> Self {
        Self {
            sky_darken: inputs.sky_darken(),
            bees_stay_in_hive: inputs.dimension_bool(&BEES_STAY_IN_HIVE),
            inputs: Some(inputs),
        }
    }

    /// Fixed-value environment for isolated fixtures without a loaded `Environment`.
    pub const fn fixed(sky_darken: i32, bees_stay_in_hive: bool) -> Self {
        Self {
            sky_darken,
            bees_stay_in_hive,
            inputs: None,
        }
    }
}

/// `EnvironmentAttributeSystem.getDimensionValue` of a boolean attribute at the level's weather and clocks.
pub fn dimension_bool(
    environment: &Environment,
    attribute: &Attribute,
    (rain, thunder): (f32, f32),
    clock: &dyn Fn(&str) -> i64,
) -> bool {
    let at = Sample {
        rain,
        thunder,
        ..Sample::default()
    };
    matches!(
        environment.value_at(attribute, &at, clock),
        Some(Value::Bool(true))
    )
}

/// Where a target entity is this tick.
#[derive(Clone, Copy, Debug)]
pub struct TargetInfo {
    pub position: Vec3,
    pub eye_y: f64,
    pub bounds: Aabb,
    /// `LivingEntity.getHitbox`: `bounds` cut below the seat of a rider.
    pub hitbox: Aabb,
    pub alive: bool,
    pub can_be_seen_as_enemy: bool,
    pub is_player: bool,
    pub creative: bool,
    /// `isPassenger`.
    pub passenger: bool,
}
thread_local! {
    static NEAR_BUF_POOL: std::cell::RefCell<Vec<Vec<u32>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The selected object and whether it was a passenger for the cramming count.
/// A paused round also pins the mob's join so it cannot push a replacement.
pub(super) type PushTarget = (Who, bool, Option<crate::store::key::EntityKey>);
thread_local! {
    static PUSH_TARGETS: std::cell::RefCell<Vec<PushTarget>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// This thread's list for `push_entities`, empty: a crowd would otherwise allocate one for
/// every mob on every tick. Taken out, so a call that reaches it again meanwhile gets its own.
pub(super) fn take_push_targets() -> Vec<PushTarget> {
    let mut targets = PUSH_TARGETS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    targets.clear();
    targets
}
/// Keep `targets` for the next [`take_push_targets`].
pub(super) fn give_push_targets(targets: Vec<PushTarget>) {
    PUSH_TARGETS.with(|t| *t.borrow_mut() = targets);
}

pub struct NearIter<'a> {
    others: &'a [Seen],
    indices: Option<Vec<u32>>,
    pos: usize,
    fallback: Option<std::slice::Iter<'a, Seen>>,
}

impl<'a> Iterator for NearIter<'a> {
    type Item = &'a Seen;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(indices) = &self.indices
            && self.pos < indices.len()
        {
            let idx = indices[self.pos];
            self.pos += 1;
            return Some(&self.others[idx as usize]);
        }
        if let Some(all) = &mut self.fallback {
            return all.next();
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        if let Some(indices) = &self.indices {
            let rem = indices.len().saturating_sub(self.pos);
            (rem, Some(rem))
        } else if let Some(all) = &self.fallback {
            all.size_hint()
        } else {
            (0, Some(0))
        }
    }
}

impl Drop for NearIter<'_> {
    fn drop(&mut self) {
        if let Some(mut buf) = self.indices.take() {
            buf.clear();
            NEAR_BUF_POOL.with(|pool| {
                if let Ok(mut pool) = pool.try_borrow_mut()
                    && pool.len() < 8
                {
                    pool.push(buf);
                }
            });
        }
    }
}

/// Chunk and section cache for raycast block traversals.
/// Caches the current section to avoid section index checks and hashmap lookups
/// for consecutive voxels in the same 16x16x16 section.
#[derive(Default)]
struct RaycastBlockCache<'b> {
    chunks: [Option<((i32, i32), Option<&'b crate::chunk::Chunk>)>; 4],
    section_key: (i32, i32, i32),
    section: Option<&'b crate::chunk::Section>,
    section_uniform_air: bool,
}

/// Single non-spectator player position helper for creature ticking despawn checks.
pub fn single_player_pos(players: impl IntoIterator<Item = (Vec3, bool)>) -> Option<Option<Vec3>> {
    let mut non_spec = players.into_iter().filter(|(_, spec)| !*spec);
    match (non_spec.next(), non_spec.next()) {
        (Some((pos, _)), None) => Some(Some(pos)),
        (None, _) => Some(None),
        _ => None,
    }
}

impl<'b> RaycastBlockCache<'b> {
    #[inline]
    fn new() -> Self {
        Self {
            chunks: [None, None, None, None],
            section_key: (i32::MIN, i32::MIN, i32::MIN),
            section: None,
            section_uniform_air: false,
        }
    }

    #[inline]
    fn block(&mut self, w: &MobWorld<'b>, x: i32, y: i32, z: i32) -> BlockStateId {
        let world = w.world;
        let (cx, cy, cz) = (x >> 4, y >> 4, z >> 4);
        if (cx, cy, cz) == self.section_key {
            if self.section_uniform_air {
                return world.air;
            }
            if let Some(sec) = self.section {
                return BlockStateId(sec.get(crate::chunk::index(x & 15, y, z & 15)));
            }
            return world.air;
        }

        self.section_key = (cx, cy, cz);
        let slot = ((cx as usize).wrapping_mul(5) ^ (cz as usize)) & 3;
        let chunk = match self.chunks[slot] {
            Some(((ccx, ccz), c)) if ccx == cx && ccz == cz => c,
            _ => {
                let c = w.chunk_at(cx, cz);
                self.chunks[slot] = Some(((cx, cz), c));
                c
            }
        };

        match chunk {
            Some(c) => match c.section_index(y) {
                Some(s) => {
                    let sec = c.sections[s].as_ref();
                    self.section = Some(sec);
                    self.section_uniform_air = sec.is_uniform(world.air.0);
                    if self.section_uniform_air {
                        world.air
                    } else {
                        BlockStateId(sec.get(crate::chunk::index(x & 15, y, z & 15)))
                    }
                }
                None => {
                    self.section = None;
                    self.section_uniform_air = true;
                    world.air
                }
            },
            None => {
                self.section = None;
                self.section_uniform_air = true;
                world.air
            }
        }
    }
}

/// What `Level.precipitationAt` reads of the mobs' level.
impl sunrise_world::level::weather::PrecipitationReads for MobWorld<'_> {
    fn is_raining(&self) -> bool {
        self.raining
    }
    fn can_see_sky(&self, pos: BlockPos) -> bool {
        MobWorld::can_see_sky(self, pos.x, pos.y, pos.z)
    }
    fn motion_blocking_y(&self, pos: BlockPos) -> i32 {
        self.motion_blocking_height(pos.x, pos.z)
    }
    /// `Biome.getPrecipitationAt`: none in a column not loaded or a biome without
    /// precipitation, else snow below 0.15.
    fn biome_precipitation(&self, pos: BlockPos) -> sunrise_world::level::PrecipitationKind {
        use sunrise_world::level::PrecipitationKind;
        let Some(chunk) = self.chunk_at(pos.x >> 4, pos.z >> 4) else {
            return PrecipitationKind::None;
        };
        let biome = self.biomes.get(chunk.biome(pos.x, pos.y, pos.z));
        if !biome.precipitation {
            PrecipitationKind::None
        } else if biome.temperature_at(pos, self.sea_level) >= 0.15 {
            PrecipitationKind::Rain
        } else {
            PrecipitationKind::Snow
        }
    }
}

/// Returns `cursor` when it reads `world`, panicking in all builds on mismatch.
#[inline]
fn bound_cursor_for<'a>(
    world: &'a crate::world::World,
    cursor: Option<&'a ChunkCursor<'a>>,
) -> Option<&'a ChunkCursor<'a>> {
    cursor.inspect(|cursor| {
        assert!(
            std::ptr::eq(cursor.world(), world),
            "ChunkCursor bound to a different World"
        );
    })
}

impl<'a> MobWorld<'a> {
    /// The tick's cursor when one is bound; panics on a cursor of another world.
    #[inline]
    fn bound_cursor(&self) -> Option<&'a ChunkCursor<'a>> {
        bound_cursor_for(self.world, self.chunk_cursor)
    }
    /// The loaded chunk at chunk coordinates, through the tick's cursor when one is bound.
    #[inline]
    pub fn chunk_at(&self, cx: i32, cz: i32) -> Option<&'a crate::chunk::Chunk> {
        match self.bound_cursor() {
            Some(cursor) => cursor.chunk(cx, cz),
            None => self.world.chunk_at(cx, cz),
        }
    }
    /// `getBlockState`: air in a column not loaded.
    #[inline]
    pub fn block_at(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        match self.bound_cursor() {
            Some(cursor) => cursor.block(x, y, z),
            None => self.world.block(x, y, z),
        }
    }
    /// The published light at a block, `sky << 4 | block`.
    #[inline]
    pub fn light_at(&self, x: i32, y: i32, z: i32) -> u8 {
        match self.bound_cursor() {
            Some(cursor) => cursor.light(x, y, z),
            None => self.world.light(x, y, z),
        }
    }
    /// `getNoiseBiome` at a block: `None` where the chunk isn't loaded.
    #[inline]
    pub fn noise_biome_at(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        match self.bound_cursor() {
            Some(cursor) => cursor.noise_biome(x, y, z),
            None => self.world.noise_biome(x, y, z),
        }
    }
    /// `getBiome` through `zoom`: `None` where the picked cell's chunk isn't loaded.
    #[inline]
    pub fn biome_at(&self, zoom: BiomeZoom, x: i32, y: i32, z: i32) -> Option<u16> {
        match self.bound_cursor() {
            Some(cursor) => cursor.biome_at(zoom, x, y, z),
            None => self.world.biome_at(zoom, x, y, z),
        }
    }
    /// Whether a block of the box `lo..=hi` may match, from the section palettes it reaches.
    #[inline]
    pub fn may_hold(
        &self,
        lo: [i32; 3],
        hi: [i32; 3],
        matches: impl FnMut(BlockStateId) -> bool,
    ) -> bool {
        match self.bound_cursor() {
            Some(cursor) => cursor.may_hold(lo, hi, matches),
            None => self.world.may_hold(lo, hi, matches),
        }
    }
    /// The block collision scene over this level, colliding as `subject` for powder snow.
    #[inline]
    pub fn collision_scene<'c>(
        &'c self,
        subject: Option<PowderSnowSubject<'c>>,
    ) -> CursorSceneCollisions<'c, 'a, 'a> {
        match self.bound_cursor() {
            Some(cursor) => CursorSceneCollisions::new(cursor, self.collision, subject),
            None => CursorSceneCollisions::direct(self.world, self.collision, subject),
        }
    }
}

impl MobWorld<'_> {
    /// `Level.getEntity(uuid)`: the entity a UUID a mob stored names, while it
    /// is in the level. Nothing when this world keeps no entity UUIDs, or when
    /// nothing loaded answers to it.
    pub fn who_by_uuid(&self, uuid: [i32; 4]) -> Option<Who> {
        self.who_lookup?.who_by_uuid(uuid)
    }
    /// `LivingEntity.setPosToBed` / `AbstractBedBlock.getSleepHeight`: the
    /// same part selection and outline-height math as Game's bed route.
    pub(super) fn sleeping_position(&self, head: [i32; 3]) -> Option<Vec3> {
        use crate::bed_geometry::{SleepOn, pos_to_bed, shape_top, slept_on};
        let state = self.block_at(head[0], head[1], head[2]);
        let facts = self.facts.get(state);
        if !facts.has_class("AbstractBedBlock") {
            return None;
        }
        let part = self.prop(head[0], head[1], head[2], "part")?;
        if !matches!(part, "head" | "foot") {
            return None;
        }
        let facing = self.prop(head[0], head[1], head[2], "facing")?;
        if !matches!(facing, "north" | "south" | "east" | "west") {
            return None;
        }
        let forward = crate::stand_up::bed_forward(Some(facing));
        let foot = [head[0] - forward[0], head[1], head[2] - forward[2]];
        let on = slept_on(
            &facts.name,
            Some(part),
            Some((
                self.block_name(foot[0], foot[1], foot[2]),
                self.prop(foot[0], foot[1], foot[2], "part"),
            )),
        )?;
        let at = match on {
            SleepOn::Head => head,
            SleepOn::Foot => foot,
        };
        let outline = self.facts.get(self.block_at(at[0], at[1], at[2]));
        // Bed outlines are static. Without an offset context, do not invent
        // a position for a custom outline that requires one.
        if outline.outline_offset {
            return None;
        }
        let boxes: Vec<[f64; 6]> = outline
            .outline
            .iter()
            .map(|b| std::array::from_fn(|i| f64::from(at[i % 3]) + b[i]))
            .collect();
        shape_top(boxes, f64::from(at[1])).map(|height| pos_to_bed(head, height))
    }
    /// The biome's base temperature at a position.
    pub fn temperature(&self, x: i32, y: i32, z: i32) -> f32 {
        self.chunk_at(x >> 4, z >> 4)
            .map_or(0.8, |c| self.biomes.get(c.biome(x, y, z)).temperature)
    }
    /// `Heightmap.Types.MOTION_BLOCKING`: above the highest blocking block.
    pub fn motion_blocking_height(&self, x: i32, z: i32) -> i32 {
        let top = self.world.top_y();
        let chunk = self.chunk_at(x >> 4, z >> 4);
        (self.world.bottom_y()..top)
            .rev()
            .find(|&y| {
                let f = self.facts.get(self.world.block_with_chunk(x, y, z, chunk));
                f.full_collision || f.fluid != crate::blocks::Fluid::None
            })
            .map_or(self.world.bottom_y(), |y| y + 1)
    }
    /// BlockState.isSolid (the legacy solid flag).
    pub fn solid(&self, x: i32, y: i32, z: i32) -> bool {
        self.data.state(self.block_at(x, y, z)).flags & data::SOLID != 0
    }
    /// `BlockGetter.getBlockFloorHeight(pos)`: how high the block's collision
    /// shape stands, or how far into it the block below reaches up, minus one
    /// (negative infinity with neither).
    pub fn block_floor_height(&self, x: i32, y: i32, z: i32) -> f64 {
        let mut scene = self.collision_scene(None);
        let mut shape = |y: i32| {
            self.collision
                .collision_shape(&mut scene, self.block_at(x, y, z), [x, y, z])
                .unwrap_or_else(|_| VoxelShape::empty())
        };
        let here = shape(y);
        let below = shape(y - 1);
        block_floor_height(&here, || &below)
    }
    pub fn fluid(&self, x: i32, y: i32, z: i32) -> Fluid {
        self.facts.get(self.block_at(x, y, z)).fluid
    }
    pub fn block_name(&self, x: i32, y: i32, z: i32) -> &str {
        &self.facts.get(self.block_at(x, y, z)).name
    }
    /// A block state property's value.
    pub fn prop(&self, x: i32, y: i32, z: i32, key: &str) -> Option<&str> {
        self.registry
            .state(self.block_at(x, y, z))
            .and_then(|s| s.properties.get(key))
            .map(String::as_str)
    }
    pub fn has_tag(&self, tag: &str, block: &str) -> bool {
        self.block_tags.get(tag).is_some_and(|s| s.contains(block))
    }
    /// `EntityType.is`: membership in the level's bound tag generation, else the item tables' tags.
    pub fn entity_has(&self, tag: &str, id: &str) -> bool {
        let typed = self.tags.and_then(|tags| {
            let tag = sunrise_game_data::tags::EntityTypeTag::from_id(tag)?;
            let key = mod_api::__private::entity_types::vanilla_key(id)?;
            Some(Self::generation_has(tags, tag, key))
        });
        typed.unwrap_or_else(|| {
            self.items
                .is_some_and(|items| items.entity_type_tags.contains(tag, id))
        })
    }
    /// `EntityType.is` for a generated tag and a type key, over the level's bound generation.
    pub fn entity_type_has(
        &self,
        tag: sunrise_game_data::tags::EntityTypeTag,
        key: mod_api::EntityTypeKey,
    ) -> bool {
        self.tags
            .is_some_and(|tags| Self::generation_has(tags, tag, key))
    }
    fn generation_has(
        tags: &sunrise_game_data::tags::TagGeneration,
        tag: sunrise_game_data::tags::EntityTypeTag,
        key: mod_api::EntityTypeKey,
    ) -> bool {
        tags.entity_row(key)
            .is_some_and(|row| tags.entity_has(tag, row))
    }
    /// Membership in a prebound gameplay tag, indexed by the mob type's registry slot.
    #[inline]
    pub fn entity_tag_bit(&self, kind: &super::MobType, bit: u32) -> bool {
        self.items.is_some_and(|items| {
            items
                .entity_type_tags
                .has_bit(kind.flags.entity_tag_slot, bit)
        })
    }
    /// The state's [`crate::items::BlockTagFlags`]: 0 when this view carries
    /// no table.
    #[inline]
    pub fn state_flags(&self, state: BlockStateId) -> u16 {
        self.block_tag_flags
            .get(state.0 as usize)
            .copied()
            .unwrap_or(0)
    }
    /// Whether the state carries `flag` ([`crate::items::BlockTagFlags`]).
    #[inline]
    pub(crate) fn state_flag(&self, state: BlockStateId, flag: u16) -> bool {
        self.state_flags(state) & flag != 0
    }
    /// Whether the block at `(x, y, z)` carries `flag`
    /// ([`crate::items::BlockTagFlags`]): [`Self::has_tag`] without the tag
    /// hash.
    #[inline]
    pub(crate) fn block_flag(&self, x: i32, y: i32, z: i32, flag: u16) -> bool {
        self.state_flag(self.block_at(x, y, z), flag)
    }
    /// `findBlocksInBoxByManhattanDistance(at, range_xz, range_y).filterState(..).findFirst()`:
    /// the first block `matches` accepts (given its position and name), going
    /// out from `at` by Manhattan distance as `BlockPos.withinBoxByManhattanDistance` does.
    pub(crate) fn nearest_block(
        &self,
        at: [i32; 3],
        range_xz: i32,
        range_y: i32,
        matches: impl Fn([i32; 3], &str) -> bool,
    ) -> Option<[i32; 3]> {
        // Visiting order: distance, then x, then y, then +z before -z.
        let mut best: Option<((i32, i32, i32, bool), [i32; 3])> = None;
        for dx in -range_xz..=range_xz {
            for dy in -range_y..=range_y {
                for dz in -range_xz..=range_xz {
                    let key = (dx.abs() + dy.abs() + dz.abs(), dx, dy, dz < 0);
                    if best.is_some_and(|(k, _)| k <= key) {
                        continue;
                    }
                    let p = [at[0] + dx, at[1] + dy, at[2] + dz];
                    let state = self.block_at(p[0], p[1], p[2]);
                    if !self.facts.is_air(state) && matches(p, &self.facts.get(state).name) {
                        best = Some((key, p));
                    }
                }
            }
        }
        best.map(|(_, p)| p)
    }
    /// Level.clip with COLLIDER shapes (optionally stopping at any fluid): true on a miss.
    pub fn clear_between(&self, from: Vec3, to: Vec3, fluids_block: bool) -> bool {
        self.clear_between_for(None, from, to, fluids_block)
    }
    /// The same for an entity whose `getY()` is `feet_y`: `ClipContext` hands
    /// its `CollisionContext.of(entity)` to every block, so scaffolding is
    /// solid for a viewer above it and open for one below.
    fn clear_between_for(
        &self,
        feet_y: Option<f64>,
        from: Vec3,
        to: Vec3,
        fluids_block: bool,
    ) -> bool {
        let context = feet_y.map(sunrise_world::collision_context::CollisionContext::position);
        let mut scene = self.collision_scene(None);
        let mut cache = RaycastBlockCache::new();
        let result = traverse_blocks(from, to, 512, |p: BlockPos| {
            let state = cache.block(self, p.x, p.y, p.z);
            if fluids_block && self.facts.get(state).fluid != Fluid::None {
                return Some(());
            }
            if cache.section_uniform_air || self.facts.is_air(state) {
                return None;
            }
            if !self.collision.may_collide(state) {
                return None;
            }
            // Scaffolding, liquids (a strider stands on lava) and powder snow
            // take the entity's context; every other state has its cached shape.
            let is_contextual = context.is_some() && self.collision.has_context_rule(state);
            if !is_contextual && let Ok(Some(shape)) = self.collision.static_shape(state) {
                return shape.clip(from, to, p).map(|_| ());
            }
            let shape = match &context {
                Some(context) => self
                    .collision
                    .collision_shape_with_context(&mut scene, state, p, context),
                None => self
                    .collision
                    .collision_shape(&mut scene, state, [p.x, p.y, p.z]),
            }
            .ok()?;
            shape.clip(from, to, p).map(|_| ())
        });
        matches!(result, Ok(None))
    }
    /// Level.clip with OUTLINE shapes and no fluids for a mob (`getShape`
    /// with its random offset, `CollisionContext.of(mob)`): the block the
    /// segment first hits, if it does.
    pub fn outline_hit(&self, from: Vec3, to: Vec3) -> Option<[i32; 3]> {
        use sunrise_world::collision_context::EntityContextKind;
        let mut cache = RaycastBlockCache::new();
        let result = traverse_blocks(from, to, 512, |p: BlockPos| {
            let state = cache.block(self, p.x, p.y, p.z);
            if cache.section_uniform_air || self.facts.is_air(state) {
                return None;
            }
            let f = self.facts.get(state);
            let o = if f.outline_offset {
                f.offset_at(p.x, p.z)
            } else {
                [0.0; 3]
            };
            let published = sunrise_level::collisions::published_outline(
                self.world,
                self.collision,
                state,
                [p.x, p.y, p.z],
            );
            let cached = self.collision.cached_shapes();
            let context = published
                .is_none()
                .then(|| cached.context_outline_shape(state, EntityContextKind::Living))
                .flatten();
            let o = if context.is_some() {
                self.collision.cached_shapes().shape_offset(
                    state,
                    sunrise_world::collision::ShapeChannel::ContextOutline,
                    [p.x, p.y, p.z],
                )
            } else {
                o
            };
            let o = Vec3::new(o[0], o[1], o[2]);
            let hit = match published.or(context) {
                Some(shape) => {
                    VoxelShape::clip_boxes(shape.boxes().iter().map(|b| b.move_by(o)), from, to, p)
                }
                None => VoxelShape::clip_boxes(
                    f.outline.iter().map(|b| {
                        Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5]))
                            .move_by(o)
                    }),
                    from,
                    to,
                    p,
                ),
            };
            hit.map(|_| [p.x, p.y, p.z])
        });
        result.ok().flatten()
    }
    /// Level.clip with VISUAL shapes and no fluids: true on a miss.
    pub(crate) fn visual_clear_between(&self, from: Vec3, to: Vec3) -> bool {
        self.visual_clip(from, to) == Some(None)
    }
    /// Level.clip with VISUAL shapes and no fluids: the block the segment
    /// first hits, if it does.
    pub fn visual_hit(&self, from: Vec3, to: Vec3) -> Option<[i32; 3]> {
        self.visual_clip(from, to).flatten()
    }
    fn visual_clip(&self, from: Vec3, to: Vec3) -> Option<Option<[i32; 3]>> {
        let mut scene = self.collision_scene(None);
        let cache = std::cell::RefCell::new(RaycastBlockCache::new());
        let state = |x, y, z| cache.borrow_mut().block(self, x, y, z);
        visual_clip(self.facts, self.collision, &mut scene, &state, from, to)
    }
    /// Level.clip with COLLIDER shapes and no fluids: where the segment
    /// first hits a block, if it does.
    pub(crate) fn clip_block(&self, from: Vec3, to: Vec3) -> Option<Vec3> {
        let mut scene = self.collision_scene(None);
        let mut cache = RaycastBlockCache::new();
        let result = traverse_blocks(from, to, 512, |p: BlockPos| {
            let state = cache.block(self, p.x, p.y, p.z);
            if cache.section_uniform_air || self.facts.is_air(state) {
                return None;
            }
            if !self.collision.may_collide(state) {
                return None;
            }
            if let Ok(Some(shape)) = self.collision.static_shape(state) {
                return shape.clip(from, to, p).map(|hit| hit.location);
            }
            let shape = self
                .collision
                .collision_shape(&mut scene, state, [p.x, p.y, p.z])
                .ok()?;
            shape.clip(from, to, p).map(|hit| hit.location)
        });
        result.ok().flatten()
    }
    /// Level.clip with COLLIDER shapes and no fluids: the block the segment
    /// first hits, if it does.
    pub(crate) fn clip_block_at(&self, from: Vec3, to: Vec3) -> Option<[i32; 3]> {
        let mut scene = self.collision_scene(None);
        let mut cache = RaycastBlockCache::new();
        let result = traverse_blocks(from, to, 512, |p: BlockPos| {
            let state = cache.block(self, p.x, p.y, p.z);
            if cache.section_uniform_air || self.facts.is_air(state) {
                return None;
            }
            if !self.collision.may_collide(state) {
                return None;
            }
            if let Ok(Some(shape)) = self.collision.static_shape(state) {
                return shape.clip(from, to, p).map(|_| [p.x, p.y, p.z]);
            }
            let shape = self
                .collision
                .collision_shape(&mut scene, state, [p.x, p.y, p.z])
                .ok()?;
            shape.clip(from, to, p).map(|_| [p.x, p.y, p.z])
        });
        result.ok().flatten()
    }
    /// The bounds of the block's collision shape, relative to the block.
    pub(crate) fn collision_bounds(&self, p: [i32; 3]) -> Option<sunrise_core::geometry::Aabb> {
        self.collision_bounds_of(self.block_at(p[0], p[1], p[2]), p)
    }
    /// The same for `state` standing at `p` (a block that was there).
    pub(crate) fn collision_bounds_of(
        &self,
        state: sunrise_world::registry::BlockStateId,
        p: [i32; 3],
    ) -> Option<sunrise_core::geometry::Aabb> {
        let mut scene = self.collision_scene(None);
        self.collision
            .collision_shape(&mut scene, state, p)
            .ok()?
            .bounds()
    }
    /// `Block.isFaceFull(state.getCollisionShape(level, pos), Direction.UP)`:
    /// the state at `p` covers its whole top face, as a full block does, as a
    /// top slab and upside-down stairs do, and as a 14/16 snow layer does not.
    pub fn top_face_full(&self, p: [i32; 3]) -> bool {
        let state = self.block_at(p[0], p[1], p[2]);
        if self.facts.get(state).full_collision && !self.collision.publishes_shapes(state) {
            return true;
        }
        let mut scene = self.collision_scene(None);
        let Ok(shape) = self.collision.collision_shape(&mut scene, state, p) else {
            return false;
        };
        shape
            .face_shape(sunrise_core::geometry::Direction::Up)
            .is_ok_and(|face| {
                VoxelShape::block()
                    .join_is_not_empty(&face, ShapeOp::XOR)
                    .is_ok_and(|differs| !differs)
            })
    }
    /// LivingEntity.hasLineOfSight: eye to eye within 128 blocks.
    pub fn line_of_sight(&self, from_eye: Vec3, to: Vec3) -> bool {
        self.line_of_sight_for(None, from_eye, to)
    }
    /// The same for a viewer standing at `feet_y` (its collision context).
    pub fn line_of_sight_for(&self, feet_y: Option<f64>, from_eye: Vec3, to: Vec3) -> bool {
        let d =
            (to.x - from_eye.x).powi(2) + (to.y - from_eye.y).powi(2) + (to.z - from_eye.z).powi(2);
        if d > 128.0 * 128.0 {
            return false;
        }
        self.clear_between_for(feet_y, from_eye, to, false)
    }
    #[inline]
    fn env_dim(&self) -> &DimensionFacts {
        self.env
            .inputs
            .as_ref()
            .map_or(self.dimension_type, |inputs| inputs.dim)
    }
    #[inline]
    pub(crate) fn has_skylight(&self) -> bool {
        self.env_dim().height.has_skylight
    }
    /// `Level.environmentAttributes().getValue(attr, at)`.
    pub fn env(&self, attr: &Attribute, at: Vec3) -> Option<Value> {
        let inputs = self.env.inputs.as_ref()?;
        let (x, y, z) = (
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        );
        let biome_id = if attr.full_resolution_biomes() {
            inputs
                .biome_zoom
                .and_then(|zoom| self.biome_at(zoom, x, y, z))
                .or_else(|| self.noise_biome_at(x, y, z))
        } else {
            self.noise_biome_at(x, y, z)
        };
        let (biome, post_biome) = match biome_id {
            Some(id) => {
                let info = self.biomes.get(id);
                let map = inputs
                    .environment
                    .biome(&info.name)
                    .unwrap_or(&info.attributes);
                let post = inputs.environment.biome_post(&info.name);
                (Some(map), post)
            }
            None => (None, None),
        };
        inputs.value_at(attr, biome, post_biome)
    }
    /// Evaluates a boolean environment attribute at `at` when live `EnvInputs` are present.
    pub fn env_bool(&self, attr: &Attribute, at: Vec3) -> Option<bool> {
        if let Some(Value::Bool(value)) = self.env(attr, at) {
            Some(value)
        } else {
            None
        }
    }
    /// `LevelReader.getBrightness(LightLayer.SKY, at)`: 0 in dimensions without sky light.
    pub fn sky_light(&self, at: BlockPos) -> u8 {
        if !self.has_skylight() {
            return 0;
        }
        self.light_at(at.x, at.y, at.z) >> 4
    }
    /// `Level.isBrightOutside`: bright sky in a dimension without fixed time.
    pub fn is_bright_outside(&self) -> bool {
        !self.env_dim().has_fixed_time && self.sky_darken() < 4
    }
    /// Dark sky outside in a dimension without fixed time.
    pub fn is_dark_outside(&self) -> bool {
        !self.env_dim().has_fixed_time && !self.is_bright_outside()
    }
    /// Level.canSeeSky: sky light 15 at the position (no roof above).
    pub fn can_see_sky(&self, x: i32, y: i32, z: i32) -> bool {
        self.sky_light(BlockPos::new(x, y, z)) == 15
    }
    /// Level.precipitationAt (`sunrise_world::level::weather::precipitation_at`): raining, open
    /// to the sky, nothing motion blocking above, then the biome's precipitation at the
    /// position: `Some(true)` rain, `Some(false)` snow, `None` nothing.
    pub fn precipitation_at(&self, x: i32, y: i32, z: i32) -> Option<bool> {
        use sunrise_world::level::PrecipitationKind;
        match sunrise_world::level::weather::precipitation_at(self, BlockPos::new(x, y, z)) {
            PrecipitationKind::Rain => Some(true),
            PrecipitationKind::Snow => Some(false),
            PrecipitationKind::None => None,
        }
    }
    /// `Entity.isInClouds`: a dimension whose `visual/cloud_color` is transparent has no clouds.
    pub(crate) fn in_clouds(&self, y: f64, height: f64) -> bool {
        let dimension = self.env_dim();
        if dimension.cloud_color_alpha == 0.0 {
            return false;
        }
        let bottom = dimension.cloud_height;
        if y + height < f64::from(bottom) {
            return false;
        }
        // `cloudBottom + 4.0F`, added in f32 as vanilla does.
        y <= f64::from(bottom + 4.0)
    }
    /// Level.isRainingAt: the precipitation at the position is rain, not snow
    /// or none.
    pub fn raining_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.precipitation_at(x, y, z) == Some(true)
    }
    /// `Level.getLightLevelDependentMagicValue`: dimension brightness curve at the raw light level.
    pub fn brightness(&self, x: i32, y: i32, z: i32) -> f32 {
        let light = self.light_at(x, y, z);
        let sky = if self.has_skylight() {
            i32::from(light >> 4) - self.sky_darken()
        } else {
            0
        };
        let level = sky.max(i32::from(light & 15)).clamp(0, 15) as f32;
        // `DimensionType.getBrightness`: the curve lerped to 1 by the dimension's ambient light.
        let f = level / 15.0;
        let curved = f / (4.0 - 3.0 * f);
        curved + (1.0 - curved) * self.env_dim().ambient_light
    }
    /// `Level.getSkyDarken`.
    pub fn sky_darken(&self) -> i32 {
        self.env.sky_darken
    }
    pub(crate) fn target_info(&self, who: Who) -> Option<TargetInfo> {
        if let Some((id, target)) = self.dragon
            && who == Who::Mob(id)
        {
            return Some(target);
        }
        match who {
            Who::Player => self.selected_player().map(|p| TargetInfo {
                position: p.position,
                eye_y: p.eye[1],
                bounds: p.bounds,
                // A riding player's seat is `Avatar.DEFAULT_VEHICLE_ATTACHMENT`
                // (0.6) above its feet.
                hitbox: if p.passenger {
                    let (lo, hi) = (p.bounds.min_position(), p.bounds.max_position());
                    let y = (p.position.y + f64::from(0.6_f32)).max(lo.y);
                    Aabb::new(Vec3::new(lo.x, y, lo.z), hi)
                } else {
                    p.bounds
                },
                alive: p.alive,
                can_be_seen_as_enemy: true,
                is_player: true,
                creative: p.creative,
                passenger: p.passenger,
            }),
            Who::Mob(id) => self
                .seen(id)
                .map(|s| TargetInfo {
                    position: s.position,
                    eye_y: s.eye_y,
                    bounds: s.bounds,
                    hitbox: s.hitbox,
                    alive: s.alive,
                    can_be_seen_as_enemy: !s.playing_dead,
                    is_player: false,
                    creative: false,
                    passenger: s.passenger,
                })
                .or_else(|| {
                    let (s, base) = self.armor_stands?.armor_stand(id)?;
                    let (width, height, eye) = s.probe_dimensions();
                    let half = width / 2.0;
                    let at = base.position();
                    let bounds = Aabb::new(
                        Vec3::new(at.x - half, at.y, at.z - half),
                        Vec3::new(at.x + half, at.y + height, at.z + half),
                    );
                    Some(TargetInfo {
                        position: at,
                        eye_y: at.y + eye,
                        bounds,
                        hitbox: bounds,
                        alive: s.health > 0.0,
                        can_be_seen_as_enemy: false,
                        is_player: false,
                        creative: false,
                        passenger: false,
                    })
                }),
        }
    }
    /// The other mobs whose boxes may meet `area` (callers test the boxes),
    /// in snapshot order: through the grid when there is one, else all.
    pub(crate) fn others_near(&self, area: Aabb) -> NearIter<'_> {
        let mut buf = NEAR_BUF_POOL.with(|pool| {
            pool.try_borrow_mut()
                .ok()
                .and_then(|mut p| p.pop())
                .unwrap_or_default()
        });
        let indexed = self
            .others_grid
            .is_some_and(|grid| grid.candidates(area, &mut buf));
        if indexed {
            NearIter {
                others: self.others,
                indices: Some(buf),
                pos: 0,
                fallback: None,
            }
        } else {
            buf.clear();
            NEAR_BUF_POOL.with(|pool| {
                if let Ok(mut pool) = pool.try_borrow_mut()
                    && pool.len() < 8
                {
                    pool.push(buf);
                }
            });
            NearIter {
                others: self.others,
                indices: None,
                pos: 0,
                fallback: Some(self.others.iter()),
            }
        }
    }
    /// A passenger edge can name an object refused level residency.
    /// Keep this separate from combat and spatial lookup through `seen`.
    pub(crate) fn passenger_object(&self, id: u32) -> Option<&Seen> {
        self.seen(id)
            .or_else(|| self.passenger_objects.iter().find(|s| s.id == id))
    }
    pub fn seen(&self, id: u32) -> Option<&Seen> {
        match self.others_index {
            Some(index) => index
                .get(&id)
                .and_then(|&i| self.others.get(i as usize))
                .filter(|s| s.id == id),
            None => self.others.iter().find(|s| s.id == id),
        }
    }
    /// Living mobs of the given species within `range` of `from`, nearest first.
    pub fn nearby<'s>(
        &'s self,
        from: Vec3,
        range: f64,
        pred: impl Fn(&Seen) -> bool + 's,
    ) -> impl Iterator<Item = &'s Seen> + 's {
        // A position within `range` puts the box's bottom face in this area
        // (one block wider, as the box test is strict).
        let r = range + 1.0;
        let area = Aabb::new(
            Vec3::new(from.x - r, from.y - r, from.z - r),
            Vec3::new(from.x + r, from.y + r, from.z + r),
        );
        let mut v: Vec<(f64, &Seen)> = self
            .others_near(area)
            .filter(|s| {
                s.alive
                    && (s.position.x - from.x).abs() <= range
                    && (s.position.y - from.y).abs() <= range
                    && (s.position.z - from.z).abs() <= range
            })
            .filter(move |s| pred(s))
            .map(|s| {
                let d = (s.position.x - from.x).powi(2)
                    + (s.position.y - from.y).powi(2)
                    + (s.position.z - from.z).powi(2);
                (d, s)
            })
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.into_iter().map(|(_, s)| s)
    }
}

/// Level.clip with VISUAL shapes and no fluids: the block the segment first
/// hits, None inside when it hits nothing and outside when the segment is
/// too long to walk. Glass and copper grates (`TransparentBlock`), bars and panes
/// (`IronBarsBlock`) and powder snow have no visual shape; mud and soul sand
/// look like full blocks; fences and snow layers use their outline.
pub fn visual_clip<W: DynamicCollisionWorld>(
    facts: &BlockFacts,
    collision: &BlockCollisionRegistry,
    scene: &mut W,
    state: &dyn Fn(i32, i32, i32) -> BlockStateId,
    from: Vec3,
    to: Vec3,
) -> Option<Option<[i32; 3]>> {
    let full = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0));
    let result = traverse_blocks(from, to, 512, |p: BlockPos| {
        let id = state(p.x, p.y, p.z);
        if facts.is_air(id) {
            return None;
        }
        let state_facts = facts.get(id);
        match state_facts.visual_shape() {
            VisualShape::Empty => return None,
            VisualShape::Outline => {
                return VoxelShape::clip_boxes(
                    state_facts.outline.iter().map(|b| {
                        Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5]))
                    }),
                    from,
                    to,
                    p,
                )
                .map(|_| [p.x, p.y, p.z]);
            }
            VisualShape::Block => {
                return full
                    .move_by(Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z)))
                    .clip(from, to)
                    .map(|_| [p.x, p.y, p.z]);
            }
            VisualShape::Collision => {}
        }
        if let Ok(Some(shape)) = collision.static_shape(id) {
            return shape.clip(from, to, p).map(|_| [p.x, p.y, p.z]);
        }
        let shape = collision.collision_shape(scene, id, [p.x, p.y, p.z]).ok()?;
        shape.clip(from, to, p).map(|_| [p.x, p.y, p.z])
    });
    result.ok()
}

/// Runs `f` with an empty overworld (`others` its mobs) and the mob types,
/// both from the extracted vanilla data; false, without running it, when
/// that data is missing.
#[cfg(test)]
pub(crate) fn with_test_world(
    others: &[Seen],
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    with_built_test_world(others, |_, _| {}, f)
}
/// `with_test_world` with `build` placing blocks first.
#[cfg(test)]
pub(crate) fn with_built_test_world(
    others: &[Seen],
    build: impl FnOnce(&mut crate::world::World, &sunrise_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    with_built_test_world_rules(others, true, true, build, f)
}
/// `with_built_test_world` with the `mob_griefing` game rule the world reports.
#[cfg(test)]
pub(crate) fn with_built_test_world_rules(
    others: &[Seen],
    mob_griefing: bool,
    mob_drops: bool,
    build: impl FnOnce(&mut crate::world::World, &sunrise_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    let Some(resources) = TestResources::vanilla() else {
        crate::test_fixtures::report_missing();
        return false;
    };
    run_test_world(resources, others, mob_griefing, mob_drops, build, f)
}
/// `with_test_world` on the cached prepared root, panicking when prepared data is missing.
#[cfg(test)]
pub(crate) fn with_prepared_test_world(
    others: &[Seen],
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) {
    with_prepared_built_test_world(others, |_, _| {}, f);
}
/// `with_built_test_world` on the cached prepared root.
#[cfg(test)]
pub(crate) fn with_prepared_built_test_world(
    others: &[Seen],
    build: impl FnOnce(&mut crate::world::World, &sunrise_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) {
    with_prepared_built_test_world_rules(others, true, true, build, f);
}
/// `with_built_test_world_rules` on the cached prepared root.
#[cfg(test)]
pub(crate) fn with_prepared_built_test_world_rules(
    others: &[Seen],
    mob_griefing: bool,
    mob_drops: bool,
    build: impl FnOnce(&mut crate::world::World, &sunrise_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) {
    assert!(
        run_test_world(
            TestResources::prepared(),
            others,
            mob_griefing,
            mob_drops,
            build,
            f,
        ),
        "prepared mob test resources"
    );
}
/// The same mob world loaded from a content mod's resource root.
#[cfg(any(test, feature = "test-support"))]
pub fn with_resource_test_world(
    root: &std::path::Path,
    others: &[Seen],
    mob_griefing: bool,
    mob_drops: bool,
    build: impl FnOnce(&mut crate::world::World, &sunrise_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    // A mod's root is a scratch folder the test wrote: read it as it is now.
    let Some(resources) = TestResources::load(root) else {
        crate::test_fixtures::report_missing();
        return false;
    };
    run_test_world(&resources, others, mob_griefing, mob_drops, build, f)
}
/// What every mob test world reads from its resource root. Tests only read
/// it (each builds its own `World` over it), so the vanilla root's copy is
/// loaded once per test process: the load took most of a mob test's time.
#[cfg(any(test, feature = "test-support"))]
struct TestResources {
    assets: crate::assets::Assets,
    facts: BlockFacts,
    motion: crate::motion::MotionResources,
    data: super::MobData,
    types: super::MobTypes,
    biomes: crate::biome::Biomes,
    items: crate::items::Items,
    collision: std::sync::Arc<BlockCollisionRegistry<'static>>,
    suffocation: sunrise_world::suffocation::SuffocationRegistry<'static>,
}
#[cfg(any(test, feature = "test-support"))]
impl TestResources {
    /// `None` when `root` has no prepared vanilla data.
    fn load(root: &std::path::Path) -> Option<Self> {
        if !root.join("entity-types.json").exists()
            || !root.join("movement-properties.nbt").exists()
        {
            return None;
        }
        let assets = crate::assets::Assets::load(root).unwrap();
        let registry = assets.registry;
        let facts = BlockFacts::load(root, registry).unwrap();
        let motion = crate::motion::MotionResources::load(root, &assets).unwrap();
        let source = sunrise_assets::resource_source::ResourceRoot::directory(root.to_path_buf());
        let data = super::MobData::load(&source, facts.states.len()).unwrap();
        let types = super::MobTypes::load(root).unwrap();
        let biomes = crate::biome::Biomes::load(&source).unwrap();
        let defaults = sunrise_world::item_defaults::read(root).unwrap();
        let items = crate::items::Items::load(
            root,
            registry,
            &facts,
            &sunrise_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap();
        let collision = std::sync::Arc::new(crate::collisions::load(root, registry).unwrap());
        let suffocation =
            super::suffocation::bind(collision.clone(), &motion.causes_suffocation).unwrap();
        Some(Self {
            assets,
            facts,
            motion,
            data,
            types,
            biomes,
            items,
            collision,
            suffocation,
        })
    }
}
#[cfg(test)]
impl TestResources {
    /// The checkout's prepared vanilla data, loaded on first use; `None`
    /// when it is missing.
    fn vanilla() -> Option<&'static Self> {
        static VANILLA: std::sync::OnceLock<Option<TestResources>> = std::sync::OnceLock::new();
        VANILLA
            .get_or_init(|| {
                let root = std::env::var_os("SUNRISE_TEST_RESOURCES")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../../.local/sunrise-client")
                            .join(sunrise_core::VANILLA_VERSION)
                    });
                Self::load(&root)
            })
            .as_ref()
    }
    /// Cached mob resources from `prepared_test_root`; panics when the root is missing or stale.
    fn prepared() -> &'static Self {
        static PREPARED: std::sync::OnceLock<TestResources> = std::sync::OnceLock::new();
        PREPARED.get_or_init(|| {
            let root = crate::prepared_test_root::prepared_root(&[&[
                "entity-types.json",
                "movement-properties.nbt",
            ]]);
            Self::load(&root).expect("prepared mob test resources")
        })
    }
}
/// A built test world with the generic damage key installed for its mocked contact Part.
#[cfg(test)]
pub(crate) fn with_built_contact_test_world(
    build: impl FnOnce(&mut crate::world::World, &sunrise_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes, mod_api::DamageTypeKey),
) -> bool {
    with_contact_test_mods(|key| {
        with_built_test_world(&[], build, |world, types| {
            f(world, types, *key.get().unwrap())
        })
    })
}
/// `with_built_contact_test_world` on the cached prepared root.
#[cfg(test)]
pub(crate) fn with_prepared_built_contact_test_world(
    build: impl FnOnce(&mut crate::world::World, &sunrise_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes, mod_api::DamageTypeKey),
) {
    with_contact_test_mods(|key| {
        with_prepared_built_test_world(&[], build, |world, types| {
            f(world, types, *key.get().unwrap())
        })
    })
}
/// Installs the mocked contact Part and its generic damage key for `run`.
#[cfg(test)]
fn with_contact_test_mods<R>(
    run: impl FnOnce(std::sync::Arc<std::sync::OnceLock<mod_api::DamageTypeKey>>) -> R,
) -> R {
    struct Contact(std::sync::Arc<std::sync::OnceLock<mod_api::DamageTypeKey>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Contact {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let requested = r.damage_type_key("minecraft:generic");
            assert_eq!(*self.0.get_or_init(|| requested), requested);
        }
    }
    let key = std::sync::Arc::new(std::sync::OnceLock::new());
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "contact",
        Box::new(Contact(key.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        run(key)
    })
}

/// Runs `f` over a fresh `World` (`build` places its blocks) on `resources`.
#[cfg(any(test, feature = "test-support"))]
fn run_test_world(
    resources: &TestResources,
    others: &[Seen],
    mob_griefing: bool,
    mob_drops: bool,
    build: impl FnOnce(&mut crate::world::World, &sunrise_world::registry::BlockRegistry),
    f: impl FnOnce(&MobWorld<'_>, &super::MobTypes),
) -> bool {
    let TestResources {
        assets,
        facts,
        motion,
        data,
        types,
        biomes,
        items,
        collision,
        suffocation,
    } = resources;
    let registry = assets.registry;
    let air = registry.default_state("minecraft:air").unwrap();
    let mut world = crate::world::World::new(air, 0);
    build(&mut world, registry);
    let lid_openers = std::collections::HashMap::new();
    let board = crate::scoreboard::Scoreboard::default();
    let w = MobWorld {
        side: &crate::block_contact::DrySide(&motion.health.damage),
        variant_tables: None,
        mob_maps: crate::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
        goal_host: None,
        teams: super::TeamsView::new(&board, &super::teams::NoActors),
        professions: crate::mobs::villager::profession_table(),
        loop_context: crate::test_resources::server_loop_context(),
        world: &world,
        chunk_cursor: None,
        registry,
        facts,
        fluid_tables: &motion.fluids,
        attributes: motion.attributes(),
        movement: &motion.blocks,
        collision,
        suffocation,
        data,
        player: None,
        player_identity: None,
        player_selection: None,
        controlling_player_movement: None,
        nearest_player: None,
        others,
        live_mobs: None,
        dragon: None,
        armor_stands: None,
        leash_boats: &[],
        who_lookup: None,
        others_grid: None,
        others_index: None,
        passenger_objects: &[],
        rides: &super::EmptyRides,
        others_villagers: None,
        others_solid: None,
        daylight: true,
        monsters_burn: false,
        env: MobEnv {
            sky_darken: 0,
            bees_stay_in_hive: true,
            inputs: None,
        },
        game_time: 1000,
        day_time: 18000,
        raining: false,
        thundering: false,
        level: sunrise_core::LevelKey::OVERWORLD,
        block_tags: &items.block_tags,
        block_tag_flags: items.block_tag_flags.bits(),
        landing: &motion.landing,
        biomes,
        mob_griefing,
        universal_anger: false,
        pvp: false,
        mob_drops,
        max_entity_cramming: 24,
        difficulty: super::spawning::LocalDifficulty::new(2, 18000, 0, 0.0),
        dimension_type: sunrise_world::dimension_type::DimensionFacts::overworld(),
        world_seed: 0,
        sea_level: 63,
        items: Some(items),
        tags: None,
        lid_openers: &lid_openers,
        mod_effects: None,
        mob_hooks: None,
        asks_animal_tame: false,
        asks_living_destroy_block: false,
        asks_baby_spawn: false,
        border: None,
        section_writer: None,
        trading_players: None,
    };
    f(&w, types);
    true
}
/// A player standing at `position` in survival, as mobs see one.
#[cfg(test)]
pub(crate) fn test_player(position: Vec3) -> super::PlayerView {
    super::PlayerView {
        position,
        bounds: Aabb::new(
            Vec3::new(position.x - 0.3, position.y, position.z - 0.3),
            Vec3::new(position.x + 0.3, position.y + 1.8, position.z + 0.3),
        ),
        eye: [position.x, position.y + 1.62, position.z],
        alive: true,
        invulnerable: false,
        creative: false,
        sneaking: false,
        swimming: false,
        look: [0.0; 3],
        main_hand: None,
        off_hand: None,
        head: None,
        chest: None,
        legs: None,
        feet: None,
        armor_cover: 0.0,
        invisible: false,
        spectator: false,
        gold_armor: false,
        hurt_by: None,
        last_hurt: None,
        velocity: Vec3::ZERO,
        yaw: 0.0,
        sprinting: false,
        riding: false,
        hero: false,
        effects: Vec::new(),
        uuid: [0; 4],
        remote: false,
        sleeping: false,
        sleep_timer: 0,
        passenger: false,
        riding_vehicle: None,
        vehicle: None,
    }
}

#[cfg(test)]
mod scaffolding_sight_tests {
    use super::*;

    /// ScaffoldingBlock.getCollisionShape: a viewer below the block sees
    /// through it, one above does not (issue 9607).
    #[test]
    #[ignore = "daily"]
    fn scaffolding_blocks_sight_only_from_above() {
        let ran = super::with_built_test_world(
            &[],
            |world, registry| {
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                let scaffolding = registry.default_state("minecraft:scaffolding").unwrap();
                world.set(0, 65, 0, scaffolding).unwrap();
            },
            |w, _| {
                let below = Vec3::new(0.5, 64.0 + 1.62, 0.5);
                let above = Vec3::new(0.5, 66.0 + 1.62, 0.5);
                assert!(w.line_of_sight_for(Some(64.0), below, above));
                assert!(!w.line_of_sight_for(Some(66.0), above, below));
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    /// `ClipContext.Block.VISUAL` (Creaking's `isLookingAtMe`): a fence and a snow layer use their
    /// outline, not the 24 px / one-layer-shorter collision shape; powder snow has none.
    #[test]
    #[ignore = "daily"]
    fn visual_sight_uses_the_fence_outline_and_skips_powder_snow() {
        use sunrise_core::nbt::Tag;
        let ran = super::with_built_test_world(
            &[],
            |world, registry| {
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                let snow4 = registry
                    .saved_state_id(&Tag::compound([
                        ("id", Tag::String("minecraft:snow".into())),
                        (
                            "properties",
                            Tag::compound([("layers", Tag::String("4".into()))]),
                        ),
                    ]))
                    .unwrap();
                for (x, name) in [(0, "oak_fence"), (2, "powder_snow")] {
                    let id = registry
                        .default_state(&format!("minecraft:{name}"))
                        .unwrap();
                    world.set(x, 65, 0, id).unwrap();
                }
                world.set(4, 65, 0, snow4).unwrap();
            },
            |w, _| {
                let see = |x: f64, y0: f64, y1: f64| {
                    w.visual_clear_between(Vec3::new(x, y0, 0.5), Vec3::new(x, y1, 0.5))
                };
                // Fence: outline top 66.0, collision top 66.5.
                assert!(see(0.5, 67.0, 66.2));
                assert!(!see(0.5, 67.0, 65.5));
                // Enters the fence's cell below its outline top, crosses the collider above it and
                // misses the outline.
                assert!(
                    w.visual_clear_between(Vec3::new(0.1, 65.9, 0.5), Vec3::new(0.5, 66.3, 0.5))
                );
                // Powder snow never blocks a visual ray.
                assert!(see(2.5, 66.5, 65.1));
                // Four layers: outline top 65.5, collision top 65.375.
                assert!(!see(4.5, 66.0, 65.45));
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    /// A part that answers for the viewer is asked through the sight fast path, which reads a
    /// state's cached shape unless the state has a contextual rule: glass blocks sight, and
    /// opens for a viewer the part lets through.
    #[test]
    #[ignore = "daily"]
    fn a_part_answers_for_the_viewer_through_the_sight_fast_path() {
        use crate::native_client_hooks::test_hooks::{COLLISION_ANSWER, install, loop_context};
        use sunrise_world::{block_collision::BlockCollisionRegistry, part_collision::InParts};
        install();
        let ran = super::with_built_test_world(
            &[],
            |world, registry| {
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                let glass = registry.default_state("minecraft:glass").unwrap();
                world.set(0, 65, 0, glass).unwrap();
            },
            |w, _| {
                let glass = w.world.block(0, 65, 0);
                let from = Vec3::new(0.5, 64.0 + 1.62, 0.5);
                let to = Vec3::new(0.5, 67.0, 0.5);
                let see = || w.line_of_sight_for(Some(64.0), from, to);
                let marked: &BlockCollisionRegistry<'_> = w.collision;
                // Not opted in: the cached cube blocks sight, parts or not.
                COLLISION_ANSWER
                    .with_borrow_mut(|answer| *answer = Some(Box::new(|_| Some(Vec::new()))));
                let context = std::sync::Arc::new(loop_context());
                let parts = std::rc::Rc::new(crate::collision_parts::ModParts::new(context));
                let _in = InParts::enter(parts.clone());
                assert!(!see());
                // Opted in, the part lets this viewer through: the fast path asked it.
                marked.set_part_states([glass]);
                parts.begin_tick(&std::sync::Arc::new(loop_context()), "minecraft:overworld");
                assert!(see());
                // Opted in, the part keeps the shape: sight is blocked again.
                COLLISION_ANSWER.with_borrow_mut(|answer| *answer = Some(Box::new(|_| None)));
                parts.begin_tick(&std::sync::Arc::new(loop_context()), "minecraft:overworld");
                assert!(!see());
                marked.set_part_states([]);
            },
        );
        assert!(ran, "vanilla data is missing");
    }
}

#[cfg(test)]
mod cursor_identity_tests {
    #[test]
    #[should_panic(expected = "ChunkCursor bound to a different World")]
    fn a_cursor_of_another_world_is_refused() {
        let world = crate::world::World::new(super::BlockStateId(0), 0);
        let other = crate::world::World::new(super::BlockStateId(0), 0);
        let cursor = other.chunk_cursor(0, 0);
        let _ = super::bound_cursor_for(&world, Some(&cursor));
    }

    #[test]
    fn a_cursor_of_the_same_world_is_accepted() {
        let world = crate::world::World::new(super::BlockStateId(0), 0);
        let cursor = world.chunk_cursor(0, 0);
        assert!(super::bound_cursor_for(&world, None).is_none());
        let bound = super::bound_cursor_for(&world, Some(&cursor)).expect("bound cursor");
        assert!(std::ptr::eq(bound, &cursor));
    }
}

#[cfg(test)]
mod missing_data_report_tests {
    #[test]
    #[ignore = "daily"]
    fn missing_mob_data_reports_one_counted_skip_per_test() {
        const CHILD: &str = "SUNRISE_MISSING_MOB_DATA_REPORT_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let root = std::env::temp_dir().join(format!(
                "sunrise-missing-mob-data-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            for _ in 0..2 {
                assert!(!super::with_resource_test_world(
                    &root,
                    &[],
                    true,
                    true,
                    |_, _| panic!("missing data must not build the world"),
                    |_, _| panic!("missing data must not run the case"),
                ));
            }
            std::fs::remove_dir(root).unwrap();
            return;
        }
        let test = concat!(
            module_path!(),
            "::missing_mob_data_reports_one_counted_skip_per_test"
        )
        .split_once("::")
        .unwrap()
        .1;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--include-ignored", "--exact", test]) // Deliberately keep libtest's default capture.
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.matches("skipped: no vanilla data").count(),
            1,
            "{stderr}"
        );
        assert!(stderr.contains("skipped tests=1"), "{stderr}");
        assert!(stderr.contains(test), "{stderr}");
    }
}

#[cfg(test)]
mod env_witness_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use sunrise_assets::resource_source::{Resource, ResourceSource};
    use sunrise_world::clock_layout::ClockLayout;

    fn overworld_env() -> &'static Environment {
        static ENV: std::sync::OnceLock<Environment> = std::sync::OnceLock::new();
        ENV.get_or_init(|| {
            let files = ResourceSource::indexed(BTreeMap::from([
                (
                    "data/minecraft/dimension_type/overworld.json".into(),
                    Resource::bytes(
                        r#"{"has_skylight": true, "has_ceiling": false, "timelines": ["minecraft:day"], "attributes": {}}"#
                            .as_bytes()
                            .to_vec(),
                    ),
                ),
                (
                    "data/minecraft/timeline/day.json".into(),
                    Resource::bytes(
                        r#"{
                            "clock": "minecraft:overworld",
                            "period_ticks": 24000,
                            "tracks": {
                                "minecraft:gameplay/bees_stay_in_hive": {
                                    "modifier": "or",
                                    "keyframes": [
                                        {"ticks": 12542, "value": true},
                                        {"ticks": 23460, "value": false}
                                    ]
                                },
                                "minecraft:gameplay/sky_light_level": {
                                    "keyframes": [
                                        {"ticks": 0, "value": 15.0},
                                        {"ticks": 18000, "value": 4.0}
                                    ]
                                }
                            }
                        }"#
                        .as_bytes()
                        .to_vec(),
                    ),
                ),
            ]));
            Environment::load_dimension(&files, "overworld").unwrap()
        })
    }

    fn clocks_at(overworld_ticks: i64) -> ClockValues {
        ClockValues::new(ClockLayout::builtin(), Arc::from([overworld_ticks, 0_i64])).unwrap()
    }

    #[test]
    fn env_inputs_evaluates_bees_stay_in_hive_at_rain_0_1_and_night() {
        let environment = overworld_env();
        let overworld = DimensionFacts::overworld();

        let clear_day = MobEnv::from_inputs(EnvInputs {
            environment,
            rain: 0.0,
            thunder: 0.0,
            clocks: clocks_at(6000),
            dim: overworld,
            biome_zoom: None,
        });
        assert!(!clear_day.bees_stay_in_hive);
        assert!(clear_day.sky_darken < 4);

        let light_rain = MobEnv::from_inputs(EnvInputs {
            environment,
            rain: 0.1,
            thunder: 0.0,
            clocks: clocks_at(6000),
            dim: overworld,
            biome_zoom: None,
        });
        assert!(light_rain.bees_stay_in_hive);

        let clear_night = MobEnv::from_inputs(EnvInputs {
            environment,
            rain: 0.0,
            thunder: 0.0,
            clocks: clocks_at(18000),
            dim: overworld,
            biome_zoom: None,
        });
        assert!(clear_night.bees_stay_in_hive);
        assert_eq!(clear_night.sky_darken, 11);
    }

    #[test]
    #[ignore = "daily"]
    fn mob_world_sky_light_honours_has_skylight_in_overworld_end_and_nether() {
        let root = crate::prepared_test_root::prepared_root(&[]);
        let ran = super::with_resource_test_world(
            &root,
            &[],
            true,
            true,
            |world, _| {
                let mut chunk = crate::chunk::Chunk::empty(0, 0);
                let section = chunk.section_index(65).unwrap();
                Arc::make_mut(&mut chunk.sections[section]).light =
                    crate::chunk::Light::Uniform(0xA3);
                world.chunks.insert((0, 0), Arc::new(chunk));
            },
            |w, _| {
                let at = BlockPos::new(0, 65, 0);
                let mut overworld = w.clone();
                overworld.dimension_type = DimensionFacts::overworld();
                assert_eq!(overworld.sky_light(at), 10);

                let mut end = w.clone();
                end.dimension_type = DimensionFacts::vanilla("minecraft:the_end").unwrap();
                assert!(end.dimension_type.height.has_skylight);
                assert_eq!(end.sky_light(at), 10);

                let mut nether = w.clone();
                nether.dimension_type = DimensionFacts::vanilla("minecraft:the_nether").unwrap();
                assert!(!nether.dimension_type.height.has_skylight);
                assert_eq!(nether.sky_light(at), 0);
                assert!(!nether.can_see_sky(0, 65, 0));
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    #[test]
    #[ignore = "daily"]
    fn mob_world_is_bright_outside_respects_sky_darken_and_fixed_time() {
        let root = crate::prepared_test_root::prepared_root(&[]);
        let ran = super::with_resource_test_world(
            &root,
            &[],
            true,
            true,
            |_, _| {},
            |w, _| {
                let mut day = w.clone();
                day.dimension_type = DimensionFacts::overworld();
                day.env = MobEnv::fixed(0, false);
                assert!(day.is_bright_outside());
                assert!(!day.is_dark_outside());

                day.env.sky_darken = 3;
                assert!(day.is_bright_outside());

                day.env.sky_darken = 4;
                assert!(!day.is_bright_outside());
                assert!(day.is_dark_outside());

                for fixed_dim in ["minecraft:the_end", "minecraft:the_nether"] {
                    let mut fixed = w.clone();
                    fixed.dimension_type = DimensionFacts::vanilla(fixed_dim).unwrap();
                    fixed.env = MobEnv::fixed(0, false);
                    assert!(!fixed.is_bright_outside(), "{fixed_dim} has fixed time");
                    assert!(!fixed.is_dark_outside(), "{fixed_dim} has fixed time");
                }
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    #[test]
    #[ignore = "daily"]
    fn mob_world_env_evaluates_bees_stay_in_hive_at_rain_0_1_and_night() {
        let environment = overworld_env();
        let pos = Vec3::new(0.5, 65.0, 0.5);
        let root = crate::prepared_test_root::prepared_root(&[]);
        let ran = super::with_resource_test_world(
            &root,
            &[],
            true,
            true,
            |world, _| {
                world
                    .chunks
                    .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            },
            |w, _| {
                let mut clear_day = w.clone();
                clear_day.env = MobEnv::from_inputs(EnvInputs {
                    environment,
                    rain: 0.0,
                    thunder: 0.0,
                    clocks: clocks_at(6000),
                    dim: DimensionFacts::overworld(),
                    biome_zoom: None,
                });
                assert_eq!(
                    clear_day.env(&BEES_STAY_IN_HIVE, pos),
                    Some(Value::Bool(false))
                );
                assert!(!crate::mobs::bee::bees_stay_in_hive_at(&clear_day, pos));

                let mut light_rain = w.clone();
                light_rain.raining = false;
                light_rain.env = MobEnv::from_inputs(EnvInputs {
                    environment,
                    rain: 0.1,
                    thunder: 0.0,
                    clocks: clocks_at(6000),
                    dim: DimensionFacts::overworld(),
                    biome_zoom: None,
                });
                assert_eq!(
                    light_rain.env(&BEES_STAY_IN_HIVE, pos),
                    Some(Value::Bool(true))
                );
                assert!(crate::mobs::bee::bees_stay_in_hive_at(&light_rain, pos));

                let mut clear_night = w.clone();
                clear_night.env = MobEnv::from_inputs(EnvInputs {
                    environment,
                    rain: 0.0,
                    thunder: 0.0,
                    clocks: clocks_at(18000),
                    dim: DimensionFacts::overworld(),
                    biome_zoom: None,
                });
                assert_eq!(
                    clear_night.env(&BEES_STAY_IN_HIVE, pos),
                    Some(Value::Bool(true))
                );
                assert!(crate::mobs::bee::bees_stay_in_hive_at(&clear_night, pos));
                assert!(!clear_night.is_bright_outside());
            },
        );
        assert!(ran, "vanilla data is missing");
    }
}
