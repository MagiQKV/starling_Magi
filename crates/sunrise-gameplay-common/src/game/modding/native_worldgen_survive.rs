//! The survival Parts while a region generates, read from the server's published generation (`native_worldgen_parts`), never a game thread's tables.
use super::native_world_read_common::{api_fluid_state, block_face_direction, engine_fluid_kind};
use super::native_worldgen::WorkerResources;
use super::{native_block_states, native_hooks, native_worldgen_parts};
use mod_api::{
    BlockFace, BlockKey, BlockMetadata, BlockState, DimensionKey, FeatureFlags, FluidKey,
    FluidState, HookId, Identifier, ItemKey, LevelHost, LevelSide, LightLayer, SupportType, TagKey,
    TagMembers, Tags,
};
use sunrise_core::{
    dimension::Dimension, geometry::Direction, level_key::LevelKey, position::BlockPos,
};
use sunrise_world::block_support::SupportType as EngineSupport;
use sunrise_world::native_survival_hooks::{
    NativeSurvivalHooks, SurvivalAnswer, SurvivalHookMask, SurvivalRead,
};
use sunrise_world::registry::{BlockRegistry, BlockStateId as EngineState};

/// The callbacks the executable installs.
pub const HOOKS: NativeSurvivalHooks = NativeSurvivalHooks {
    listened,
    can_survive,
    can_sustain_plant,
    may_place_on,
};

/// Which survival hooks at least one Part of the active generation answers.
pub fn listened() -> SurvivalHookMask {
    native_worldgen_parts::survival_mask()
}

fn can_survive(level: &dyn SurvivalRead, state: EngineState, pos: [i32; 3]) -> SurvivalAnswer {
    ask(level, HookId::CanSurvive, state, |view, answer, inert| {
        let Ok(state) = view.resources.index.to_api(state) else {
            return;
        };
        mod_api::dispatch_can_survive(
            LevelSide::Server(view),
            view.level_dimension(),
            block_pos(pos),
            state,
            answer,
            inert,
        );
    })
}

pub fn can_sustain_plant(
    level: &dyn SurvivalRead,
    state: EngineState,
    ground: EngineState,
    ground_pos: [i32; 3],
    facing: Direction,
) -> SurvivalAnswer {
    ask(
        level,
        HookId::CanSustainPlant,
        ground,
        |view, answer, inert| {
            let Some((state, ground)) = view.states(state, ground) else {
                return;
            };
            mod_api::dispatch_can_sustain_plant(
                LevelSide::Server(view),
                view.level_dimension(),
                state,
                ground,
                block_pos(ground_pos),
                facing,
                answer,
                inert,
            );
        },
    )
}

fn may_place_on(
    level: &dyn SurvivalRead,
    state: EngineState,
    ground: EngineState,
    ground_pos: [i32; 3],
) -> SurvivalAnswer {
    ask(level, HookId::MayPlaceOn, state, |view, answer, inert| {
        let Some((state, ground)) = view.states(state, ground) else {
            return;
        };
        mod_api::dispatch_may_place_on(
            LevelSide::Server(view),
            view.level_dimension(),
            state,
            ground,
            block_pos(ground_pos),
            answer,
            inert,
        );
    })
}

/// Dispatches `hook` to the published Parts of `asked`'s block; a panicking Part counts as no answer.
fn ask(
    level: &dyn SurvivalRead,
    hook: HookId,
    asked: EngineState,
    dispatch: impl FnOnce(&WorkerLevel<'_>, &mut Option<bool>, &mut bool),
) -> SurvivalAnswer {
    let registry = level.registry();
    let Ok(resources) = WorkerResources::get(registry) else {
        return SurvivalAnswer::Unanswered;
    };
    native_worldgen_parts::in_feature(|| {
        let Some(published) = native_worldgen_parts::current_published() else {
            return SurvivalAnswer::Unanswered;
        };
        if !std::ptr::eq(registry, published.registry)
            || !published.survival_listens(hook)
            || !resources.index.worldgen_listens(hook, asked)
        {
            return SurvivalAnswer::Unanswered;
        }
        let view = WorkerLevel {
            level,
            registry,
            resources,
            published: &published,
        };
        let (mut answer, mut inert) = (None, false);
        mod_api::__private::with_worldgen_parts(|| dispatch(&view, &mut answer, &mut inert));
        match answer {
            _ if inert => SurvivalAnswer::Inert,
            Some(answer) => SurvivalAnswer::Answer(answer),
            None => SurvivalAnswer::Unanswered,
        }
    })
}

fn block_pos([x, y, z]: [i32; 3]) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// The region being generated as a server's level: without light, block entities, weather or time it reads dark, absent, dry or unknown.
struct WorkerLevel<'a> {
    level: &'a dyn SurvivalRead,
    registry: &'static BlockRegistry,
    resources: &'static WorkerResources,
    published: &'a native_worldgen_parts::Published,
}

impl WorkerLevel<'_> {
    fn level_dimension(&self) -> Dimension {
        Dimension::of_level(self.level.level_key().unwrap_or(LevelKey::OVERWORLD))
    }
    fn states(&self, state: EngineState, ground: EngineState) -> Option<(BlockState, BlockState)> {
        let index = &self.resources.index;
        Some((index.to_api(state).ok()?, index.to_api(ground).ok()?))
    }
    fn engine_state(&self, state: BlockState) -> Option<EngineState> {
        self.resources.index.to_engine(state).ok()
    }
}

impl LevelHost for WorkerLevel<'_> {
    fn block_face_sturdy(
        &self,
        pos: [i32; 3],
        face: BlockFace,
        support: SupportType,
    ) -> Option<bool> {
        let support = match support {
            SupportType::Full => EngineSupport::Full,
            SupportType::Center => EngineSupport::Center,
            SupportType::Rigid => EngineSupport::Rigid,
            _ => return None,
        };
        self.level
            .face_sturdy(pos, block_face_direction(face), support)
    }
    fn can_see_sky(&self, _: [i32; 3]) -> Option<bool> {
        Some(false)
    }
    fn block_entity_data(&self, _: mod_api::BlockEntityRef) -> Option<mod_api::Compound> {
        None
    }
    fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
        self.resources
            .index
            .to_api(self.level.block_state(pos)?)
            .ok()
    }
    fn state_block(&self, state: BlockState) -> Option<&str> {
        Some(&*self.registry.state(self.engine_state(state)?)?.name)
    }
    /// `minecraft:oak_stairs[facing=east]`, unnamed properties at default; an unknown property or value is refused.
    fn block_state_id(&self, name: &str) -> Option<BlockState> {
        let (block, properties) = match name.split_once('[') {
            Some((block, rest)) => (block, rest.strip_suffix(']')?),
            None => (name, ""),
        };
        let block = Identifier::parse(block).ok()?;
        let mut state = self.registry.default_state(block.as_str())?;
        for property in properties
            .split(',')
            .filter(|property| !property.is_empty())
        {
            let (key, value) = property.split_once('=')?;
            state = native_hooks::with_property(self.registry, state, key, value)?;
        }
        self.resources.index.to_api(state).ok()
    }
    fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
        BlockState::of(self.resources.metadata, block, &[]).ok()
    }
    fn state_string(&self, state: BlockState) -> Option<String> {
        self.registry
            .state(self.engine_state(state)?)
            .map(native_block_states::serialize)
    }
    fn min_y(&self) -> i32 {
        self.level.build_height().0
    }
    fn height(&self) -> i32 {
        let (min, max) = self.level.build_height();
        max - min
    }
    fn tags(&self) -> &dyn Tags {
        self
    }
    fn fluid_state(&self, pos: [i32; 3]) -> Option<FluidState> {
        self.level
            .is_loaded(pos)
            .then(|| self.level.fluid_state(pos))
            .flatten()
            .and_then(api_fluid_state)
    }
    fn state_with_property(&self, state: BlockState, key: &str, value: &str) -> Option<BlockState> {
        let state =
            native_hooks::with_property(self.registry, self.engine_state(state)?, key, value)?;
        self.resources.index.to_api(state).ok()
    }
    /// No light engine has run, as the region's own rules read it (`MushroomBlock.canSurvive`).
    fn brightness(&self, _: LightLayer, _: [i32; 3]) -> i32 {
        0
    }
    fn raw_brightness(&self, _: [i32; 3], _: i32) -> i32 {
        0
    }
    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        self.level.is_loaded(pos)
    }
    fn is_raining_at(&self, _: [i32; 3]) -> bool {
        false
    }
    fn dimension(&self) -> Option<DimensionKey> {
        self.level
            .level_key()
            .map(|key| mod_api::__private::dimension_key(key.id()))
    }
    fn enabled_features(&self) -> FeatureFlags {
        self.published.features.clone()
    }
    fn collision_shape(&self, pos: [i32; 3]) -> Option<mod_api::VoxelShape> {
        self.level
            .collision_shape(pos)
            .map(mod_api::__private::voxel_shape_from_core)
    }
}

/// The published block tags and the region's fluid tags; a worker has no other registry's tags.
impl Tags for WorkerLevel<'_> {
    fn key(&self, id: &Identifier) -> Option<TagKey> {
        mod_api::__private::tag_key(id)
    }
    fn is_in_tag(&self, _: ItemKey, _: TagKey<ItemKey>) -> Option<bool> {
        None
    }
    fn item_tags(&self, _: ItemKey) -> Option<Vec<Identifier>> {
        None
    }
    fn item_tag_names(&self) -> Option<Vec<Identifier>> {
        None
    }
    fn block_in_tag(&self, block: BlockKey, tag: TagKey<BlockKey>) -> Option<bool> {
        let tags = self.published.block_tags.as_ref()?;
        let block = self.resources.metadata.name(block).ok()?;
        mod_api::__private::with_tag_name(tag.untyped(), |tag| Some(tags.contains(block, tag?)))
    }
    fn fluid_in_tag(&self, fluid: FluidKey, tag: TagKey<FluidKey>) -> Option<bool> {
        let fluid = engine_fluid_kind(fluid)?;
        mod_api::__private::with_tag_name(tag.untyped(), |tag| {
            Some(self.level.fluid_in_tag(tag?, fluid))
        })
    }
    fn items(&self, _: TagKey<ItemKey>) -> TagMembers<ItemKey> {
        TagMembers::Unavailable
    }
    fn fluids(&self, _: TagKey<FluidKey>) -> TagMembers<FluidKey> {
        TagMembers::Unavailable
    }
    fn blocks(&self, _: TagKey<BlockKey>) -> TagMembers<BlockKey> {
        TagMembers::Unavailable
    }
}

#[cfg(test)]
#[path = "native_worldgen_survive/tests.rs"]
mod tests;
