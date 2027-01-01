use super::*;
use sunrise_core::{connection_kind::ConnectionKind, geometry::Direction, position::BlockPos};
use sunrise_world::level::{BlockId, LevelAccess, PlacementContext, Ticks};

use crate::game::mod_api_host::{FireOddsLevel, PredictedLevel};
use crate::game::side_ops::world::WorldSideGameExt as _;
use std::cell::RefCell;

/// The live level behind a prediction, providing mod dispatch when it has a game host.
pub trait PredictionBase: LevelAccess {
    fn fire_odds_level<'a>(
        &'a self,
        _prediction: &'a dyn PredictedLevel,
    ) -> Option<FireOddsLevel<'a>> {
        None
    }
}

/// Scratch state for client prediction or a server placement preview: reads
/// go to the world, writes stay here and are dropped.
pub struct DryLevel<'w> {
    pub(in crate::game) base: &'w dyn PredictionBase,
    pub changed: sunrise_world::level::PreviewBlocks,
    // LOOKUP
    pub(in crate::game) removed_entities: sunrise_level::fast_hash::FxHashSet<BlockPos>,
    /// For a predicted break, the order in which the simulation reaches the after-shape notices.
    pub notice_order: Option<RefCell<Vec<BlockPos>>>,
    pub(in crate::game) random: sunrise_core::random::LevelRandom,
    /// The sounds the use plays (a door's creak).
    pub sounds: Vec<DrySound>,
    /// Whether the predicted block use ate a slice of cake (`PlayerEffect::EatCake`).
    pub ate_cake: bool,
    /// The server owns liquid-container writes, including a part's replacement.
    pub filled_container: bool,
    /// The live level's ticks a mod's placement and survival hooks read, where the guess
    /// schedules into scratch ones; `None` where it runs on the live ticks.
    pub reads: Option<&'w sunrise_world::level::Ticks>,
    /// Whether the guess asks mods' placement and survival hooks: a click does, a look at what
    /// a click would do (the controller guide) leaves them to the templates' rules.
    pub asks_mods: bool,
}

pub trait DryLevelGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// Capture the simulation's portion of `setPlacedBy` on the staged level.
    fn capture_placed_by(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: BlockPos,
        state: BlockStateId,
    ) -> (
        Vec<sunrise_world::level::ticks::PlacementOperation>,
        sunrise_core::random::LevelRandom,
    ) {
        self.side_with_level_access(lp, true, |behaviours, level, ticks| {
            let random = level.random().clone();
            let mut dry = DryLevel::new(level);
            dry.random = random;
            let operations =
                behaviours.capture_placement_operations(&mut dry, ticks, |b, dry, ticks| {
                    b.set_placed_by_state(dry, ticks, pos, state);
                });
            (operations, dry.random)
        })
    }

    /// Ask for the candidate state without spending the level random or scheduling live ticks.
    /// A directional context's `replace_clicked` is read from the level; a question vanilla
    /// throws on is refused (`Behaviours::state_for_resolved_placement`).
    fn preview_state_for_placement(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        block: BlockId,
        context: &PlacementContext,
    ) -> std::result::Result<Option<BlockStateId>, sunrise_world::level::DirectionalRefusal> {
        self.side_with_level_access(lp, true, |behaviours, level, ticks| {
            let random = level.random().clone();
            let mut dry = DryLevel::new(level);
            dry.random = random;
            dry.reads = Some(ticks);
            behaviours.state_for_resolved_placement(&mut dry, ticks, block, context)
        })
    }

    /// The `PlaceContext` of a player's click with `item`: what vanilla's
    /// `new BlockPlaceContext(player, hand, stack, hit)` reads from the player
    /// and the hit. `sneaking` is the side's own `isSecondaryUseActive`.
    fn block_place_context(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        hit: &crate::game::Hit,
        item: &str,
        sneaking: bool,
    ) -> sunrise_world::level::PlaceContext {
        let face = match hit.face {
            [0, 1, 0] => Direction::Up,
            [0, -1, 0] => Direction::Down,
            [0, 0, -1] => Direction::North,
            [0, 0, 1] => Direction::South,
            [-1, 0, 0] => Direction::West,
            _ => Direction::East,
        };
        sunrise_world::level::PlaceContext {
            clicked_pos: BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
            face,
            hit: sunrise_core::geometry::Vec3::new(hit.point[0], hit.point[1], hit.point[2]),
            inside: hit.inside,
            source: sunrise_world::level::PlacementSource::Player {
                yaw: lp.common.pl.yaw,
                pitch: lp.common.pl.pitch,
                sneaking,
                rotation: None,
            },
            item: item.to_owned(),
            can_use_game_master_blocks: self.can_use_game_master_blocks(&lp.common),
        }
    }

    /// `new BlockPlaceContext(...).canPlace()` (`Behaviours::can_place`) against the live
    /// level. It reads block states only, so it takes the placement preview level (no trigger
    /// snapshots, entity or container state, or effect drains) behind a scratch level whose
    /// writes, of which it makes none, would be dropped.
    fn preview_can_place(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        context: &sunrise_world::level::PlaceContext,
    ) -> std::result::Result<bool, sunrise_world::level::DirectionalRefusal> {
        self.with_placement_preview_level(lp, |behaviours, level, ticks| {
            let mut dry = DryLevel::new(level);
            dry.reads = Some(ticks);
            behaviours.can_place(&mut dry, ticks, context)
        })
    }

    /// `RedStoneOreBlock.useItemOn`'s placement gate, on the server and in
    /// client prediction: `stack.getItem() instanceof BlockItem &&
    /// new BlockPlaceContext(player, hand, stack, hit).canPlace()`. The item's
    /// `BlockItem` binding is `ItemInfo.block`; the item's own
    /// `updatePlacementContext` (the `placement_context` hook) is not asked,
    /// as vanilla builds a plain context here.
    fn redstone_ore_passes_to_placement(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        hit: &crate::game::Hit,
        held: Option<&sunrise_items::items::ItemStack>,
        sneaking: bool,
    ) -> bool {
        let Some(stack) = held.filter(|s| {
            self.res
                .items()
                .get(&s.item)
                .is_some_and(|i| i.block.is_some())
        }) else {
            return false;
        };
        let ctx = self.block_place_context(lp, hit, &stack.item, sneaking);
        // A player's context always resolves (only a directional one can be refused).
        self.preview_can_place(lp, &ctx) == Ok(true)
    }

    /// Trace the optional initial write and state-level callback off the live world.
    /// Both steps use the same scratch level so the callback sees the write's shape updates.
    fn preview_set_placed_by(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: BlockPos,
        state: BlockStateId,
        write_flags: Option<i32>,
    ) -> sunrise_world::level::PreviewBlocks {
        self.with_level(lp, |behaviours, level, _| {
            let random = level.random().clone();
            let mut dry = DryLevel::new(level);
            dry.random = random;
            dry.asks_mods = false;
            let mut ticks = Ticks::default();
            if let Some(flags) = write_flags
                && !behaviours.set_block(&mut dry, &mut ticks, pos, state, flags)
            {
                return dry.changed;
            }
            let placed = dry.block_state(pos);
            if behaviours.block(placed) == behaviours.block(state) {
                behaviours.set_placed_by_state(&mut dry, &mut ticks, pos, placed);
            }
            dry.changed
        })
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> DryLevelGameExt1<'__sg> for G {}

#[cfg(any(test, feature = "test-support"))]
pub trait DryLevelGameExt2<'__sg>: crate::game::SideGame<'__sg> {
    fn check_dry_fire_odds_view(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        stage: impl FnOnce(&sunrise_world::level::Behaviours, &mut dyn LevelAccess, &mut Ticks),
        check: impl FnOnce(&dyn mod_api::LevelHost),
    ) {
        self.with_level(lp, |behaviours, base, _| {
            let mut dry = DryLevel::new(base);
            stage(behaviours, &mut dry, &mut Ticks::default());
            check(
                &base
                    .fire_odds_level(&dry)
                    .expect("game prediction has a host"),
            );
        });
    }
}
#[cfg(any(test, feature = "test-support"))]
impl<'__sg, G: crate::game::SideGame<'__sg>> DryLevelGameExt2<'__sg> for G {}

impl sunrise_world::level::BlockEntityNeighbors for DryLevel<'_> {}

impl PredictedLevel for DryLevel<'_> {
    #[inline]
    fn block_entity_removed(&self, pos: BlockPos) -> bool {
        self.removed_entities.contains(&pos)
    }
}

impl sunrise_world::level::LevelAccess for DryLevel<'_> {
    #[inline]
    fn can_place_liquid(
        &self,
        pos: sunrise_core::position::BlockPos,
        state: BlockStateId,
        fluid: sunrise_world::fluid::FluidKind,
        user: sunrise_world::level::LiquidUser,
    ) -> Option<bool> {
        self.base.can_place_liquid(pos, state, fluid, user)
    }
    #[inline]
    fn place_liquid(
        &mut self,
        _: &mut sunrise_world::level::Ticks,
        _: sunrise_core::position::BlockPos,
        _: BlockStateId,
        _: sunrise_world::fluid::FluidState,
    ) -> Option<bool> {
        self.filled_container = true;
        None
    }
    #[inline]
    fn before_smoke_source(&self, state: BlockStateId, smoke: &mut Option<bool>) {
        self.base.before_smoke_source(state, smoke);
    }
    #[inline]
    fn before_fire_odds(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        face: Direction,
        odds: &mut Option<(i32, i32)>,
    ) {
        if let Some(level) = self.base.fire_odds_level(self) {
            level.native_fire_odds(
                sunrise_world::level::LevelAccess::dimension(level.base),
                state,
                pos,
                face,
                odds,
            );
        }
    }
    #[inline]
    fn cake_can_eat(&self, vanilla: bool) -> bool {
        self.base.cake_can_eat(vanilla)
    }
    #[inline]
    fn emit(&mut self, event: sunrise_world::level::LevelEvent) {
        match event {
            sunrise_world::level::LevelEvent::Sound {
                pos,
                sound,
                source,
                volume,
                pitch,
            } => {
                let source = match source {
                    // Block-use prediction already plays uncategorized sounds on Blocks.
                    None
                    | Some(
                        sunrise_world::level::LevelSoundSource::Blocks
                        | sunrise_world::level::LevelSoundSource::BlockPlacement { .. },
                    ) => mod_api::SoundSource::Blocks,
                };
                self.sounds.push((pos, sound, source, volume, pitch));
            }
            sunrise_world::level::LevelEvent::Player {
                effect: sunrise_world::level::PlayerEffect::EatCake,
                ..
            } => {
                self.ate_cake = true;
            }
            _ => {}
        }
    }
    #[inline]
    fn block_state(&self, pos: sunrise_core::position::BlockPos) -> BlockStateId {
        self.changed
            .get(&pos)
            .copied()
            .unwrap_or_else(|| self.base.block_state(pos))
    }
    #[inline]
    fn set_raw(
        &mut self,
        pos: sunrise_core::position::BlockPos,
        state: BlockStateId,
    ) -> Option<BlockStateId> {
        let previous = self.block_state(pos);
        self.changed.insert(pos, state);
        Some(previous)
    }
    #[inline]
    fn observes_block_state_change(&self, _: BlockStateId, _: BlockStateId) -> bool {
        self.notice_order.is_some()
    }
    #[inline]
    fn observe_block_state_change(&self, pos: BlockPos, _: BlockStateId, _: BlockStateId) {
        if let Some(order) = &self.notice_order {
            order.borrow_mut().push(pos);
        }
    }
    #[inline]
    fn is_loaded(&self, pos: sunrise_core::position::BlockPos) -> bool {
        self.base.is_loaded(pos)
    }
    /// `Level.isClientSide`: the preview keeps its live level's side.
    #[inline]
    fn is_client_side(&self) -> bool {
        self.base.is_client_side()
    }
    #[inline]
    fn has_native_block_entity(&self, state: BlockStateId) -> bool {
        self.base.has_native_block_entity(state)
    }
    #[inline]
    fn has_mod_block_entity(&self, pos: BlockPos) -> bool {
        !self.block_entity_removed(pos) && self.base.has_mod_block_entity(pos)
    }
    #[inline]
    fn remove_block_entity(&mut self, pos: BlockPos, _: BlockStateId, _: bool) -> u8 {
        // The simulation decides what survives a state write. Record its removal
        // without running live entity effects or touching the base.
        self.removed_entities.insert(pos);
        0
    }
    #[inline]
    fn shulker_is_closed(&self, pos: BlockPos) -> Option<bool> {
        if self.block_entity_removed(pos) {
            return None;
        }
        self.base.shulker_is_closed(pos)
    }
    #[inline]
    fn published_collision_shape(
        &self,
        pos: sunrise_core::position::BlockPos,
        state: sunrise_world::registry::BlockStateId,
    ) -> Option<sunrise_core::geometry::VoxelShape> {
        if self.block_entity_removed(pos) {
            return None;
        }
        self.base.published_collision_shape(pos, state)
    }
    #[inline]
    fn min_y(&self) -> i32 {
        self.base.min_y()
    }
    #[inline]
    fn max_y(&self) -> i32 {
        self.base.max_y()
    }
    #[inline]
    fn block_light(&self, pos: sunrise_core::position::BlockPos) -> i32 {
        self.base.block_light(pos)
    }
    #[inline]
    fn sky_light(&self, pos: sunrise_core::position::BlockPos) -> i32 {
        self.base.sky_light(pos)
    }
    #[inline]
    fn sky_darken(&self) -> i32 {
        self.base.sky_darken()
    }
    #[inline]
    fn is_raining(&self) -> bool {
        self.base.is_raining()
    }
    #[inline]
    fn biome_name(&self, pos: BlockPos) -> Option<&str> {
        self.base.biome_name(pos)
    }
    #[inline]
    fn sea_level(&self) -> i32 {
        self.base.sea_level()
    }
    #[inline]
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        // The motion-blocking scan reads staged states; start above both the
        // live surface and any blocks staged above it in this column.
        self.changed
            .keys()
            .filter(|pos| pos.x == x && pos.z == z)
            .fold(self.base.world_surface(x, z), |top, pos| top.max(pos.y + 1))
    }
    #[inline]
    fn is_unobstructed(&self, pos: sunrise_core::position::BlockPos, state: BlockStateId) -> bool {
        self.base.is_unobstructed(pos, state)
    }
    #[inline]
    fn within_world_border(&self, pos: BlockPos) -> bool {
        self.base.within_world_border(pos)
    }
    #[inline]
    fn redstone_experiments(&self) -> bool {
        self.base.redstone_experiments()
    }
    #[inline]
    fn block_entity_signal(&self, pos: BlockPos, state: BlockStateId, direction: Direction) -> i32 {
        self.base.block_entity_signal(pos, state, direction)
    }
    #[inline]
    fn has_signal_hook(&self) -> bool {
        self.asks_mods && self.base.has_signal_hook()
    }
    #[inline]
    fn adjust_signal_source(&self, state: BlockStateId, vanilla: bool) -> bool {
        if self.asks_mods {
            self.base.adjust_signal_source(state, vanilla)
        } else {
            vanilla
        }
    }
    #[inline]
    fn adjust_signal(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
        direct: bool,
        vanilla: i32,
    ) -> i32 {
        if self.asks_mods {
            self.base
                .adjust_signal(pos, state, direction, direct, vanilla)
        } else {
            vanilla
        }
    }
    #[inline]
    fn has_weak_power_hook(&self) -> bool {
        self.asks_mods && self.base.has_weak_power_hook()
    }
    #[inline]
    fn adjust_should_check_weak_power(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_should_check_weak_power(pos, state, direction, vanilla)
    }
    #[inline]
    fn has_redstone_wire_connection_hook(&self) -> bool {
        self.asks_mods && self.base.has_redstone_wire_connection_hook()
    }
    #[inline]
    fn adjust_should_redstone_wire_connect_to(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Option<Direction>,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_should_redstone_wire_connect_to(pos, state, direction, vanilla)
    }
    #[inline]
    fn has_connection_hook(&self) -> bool {
        self.asks_mods && self.base.has_connection_hook()
    }
    #[inline]
    fn adjust_can_be_connected_to(
        &self,
        kind: ConnectionKind,
        pos: BlockPos,
        state: BlockStateId,
        connector: BlockStateId,
        direction: Direction,
        face_solid: bool,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_can_be_connected_to(kind, pos, state, connector, direction, face_solid, vanilla)
    }
    #[inline]
    fn adjust_connects_to(
        &self,
        kind: ConnectionKind,
        pos: BlockPos,
        state: BlockStateId,
        neighbour: BlockStateId,
        direction: Direction,
        face_solid: bool,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_connects_to(kind, pos, state, neighbour, direction, face_solid, vanilla)
    }
    #[inline]
    fn fence_gate_in_wall(&self, state: BlockStateId) -> Option<bool> {
        self.asks_mods
            .then(|| self.base.fence_gate_in_wall(state))
            .flatten()
    }
    #[inline]
    fn random(&mut self) -> &mut sunrise_core::random::LevelRandom {
        &mut self.random
    }
    /// A mod's bone meal answer is read, never grown here: the preview asks
    /// the level it stands in for, as `isValidBonemealTarget` is read on both
    /// sides.
    #[inline]
    fn is_valid_bonemeal_target(
        &self,
        pos: sunrise_core::position::BlockPos,
        state: BlockStateId,
    ) -> Option<bool> {
        self.base.is_valid_bonemeal_target(pos, state)
    }
    /// A mod's placement and survival answers are the level's, asked as
    /// vanilla's client prediction asks them, over this guess's writes: a
    /// neighbour's shape update after the first one reads the blocks the guess
    /// set.
    #[allow(clippy::option_option)]
    #[inline]
    fn before_state_for_placement(
        &self,
        ticks: &sunrise_world::level::Ticks,
        _: Option<&sunrise_world::level::PreviewBlocks>,
        state: BlockStateId,
        context: &sunrise_world::level::PlacementContext,
        fluid: sunrise_world::fluid::FluidState,
        answer: &mut Option<Option<BlockStateId>>,
    ) {
        if self.asks_mods {
            self.base.before_state_for_placement(
                self.reads.unwrap_or(ticks),
                Some(&self.changed),
                state,
                context,
                fluid,
                answer,
            );
        }
    }
    #[inline]
    fn before_can_survive(
        &self,
        ticks: &sunrise_world::level::Ticks,
        _: Option<&sunrise_world::level::PreviewBlocks>,
        pos: sunrise_core::position::BlockPos,
        state: BlockStateId,
        survives: &mut Option<bool>,
    ) -> bool {
        self.asks_mods
            && self.base.before_can_survive(
                self.reads.unwrap_or(ticks),
                Some(&self.changed),
                pos,
                state,
                survives,
            )
    }
    #[inline]
    fn before_can_sustain_plant(
        &self,
        ticks: &sunrise_world::level::Ticks,
        _: Option<&sunrise_world::level::PreviewBlocks>,
        query: sunrise_world::level::SoilQuery,
        sustains: &mut Option<bool>,
    ) -> bool {
        self.asks_mods
            && self.base.before_can_sustain_plant(
                self.reads.unwrap_or(ticks),
                Some(&self.changed),
                query,
                sustains,
            )
    }
    #[inline]
    fn asks_can_sustain_plant(&self) -> bool {
        self.asks_mods && self.base.asks_can_sustain_plant()
    }
    #[inline]
    fn before_may_place_on(
        &self,
        ticks: &sunrise_world::level::Ticks,
        _: Option<&sunrise_world::level::PreviewBlocks>,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: sunrise_core::position::BlockPos,
        may: &mut Option<bool>,
    ) -> bool {
        self.asks_mods
            && self.base.before_may_place_on(
                self.reads.unwrap_or(ticks),
                Some(&self.changed),
                state,
                ground,
                ground_pos,
                may,
            )
    }
    #[inline]
    fn must_survive(&self, item: &str) -> Option<bool> {
        if self.asks_mods {
            self.base.must_survive(item)
        } else {
            None
        }
    }
    #[inline]
    fn game_time(&self) -> i64 {
        self.base.game_time()
    }
}

impl PredictionBase for crate::game::GameLevel<'_> {
    #[inline]
    fn fire_odds_level<'a>(
        &'a self,
        prediction: &'a dyn PredictedLevel,
    ) -> Option<FireOddsLevel<'a>> {
        Some(FireOddsLevel {
            base: self,
            prediction: Some(prediction),
        })
    }
}

impl<'w> DryLevel<'w> {
    pub fn new(base: &'w dyn PredictionBase) -> Self {
        Self {
            base,
            changed: HashMap::new(),
            removed_entities: Default::default(),
            notice_order: None,
            random: sunrise_core::random::LevelRandom::for_level(
                sunrise_core::random::LegacyRandom::new(0),
            ),
            sounds: Vec::new(),
            ate_cake: false,
            filled_container: false,
            reads: None,
            asks_mods: true,
        }
    }
}

use crate::game::GameGameExt1 as _;
