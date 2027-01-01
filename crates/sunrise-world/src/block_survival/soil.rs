//! Soil (`IBlockExtension.canSustainPlant`) and plant ground-hook dispatch for survival rules.
use super::{BlockSurvivalRegistry, SurvivalError, SurvivalWorld, relative};
use crate::{native_survival_hooks::SurvivalAnswer, registry::BlockStateId};
use sunrise_core::geometry::Direction;

impl BlockSurvivalRegistry<'_> {
    /// Whether `state`'s block is already at `position`: all a disabled mod's rule allows.
    pub(super) fn retains_block<W: SurvivalWorld>(
        &self,
        world: &mut W,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<bool, SurvivalError<W::Error>> {
        Ok(self.same_block(self.read(world, position)?, state))
    }

    /// `IBlockExtension.canSustainPlant` of `ground` at `ground_position` for `state` at `plant_position` on `facing`.
    pub(super) fn soil_decision<W: SurvivalWorld>(
        &self,
        world: &mut W,
        state: BlockStateId,
        plant_position: [i32; 3],
        ground: BlockStateId,
        ground_position: [i32; 3],
        facing: Direction,
    ) -> Result<Option<bool>, SurvivalError<W::Error>> {
        if !world.asks_can_sustain_plant() {
            return Ok(None);
        }
        match world.part_can_sustain_plant(state, ground, ground_position, facing) {
            SurvivalAnswer::Unanswered => Ok(None),
            SurvivalAnswer::Answer(sustains) => Ok(Some(sustains)),
            SurvivalAnswer::Inert => self.retains_block(world, state, plant_position).map(Some),
        }
    }

    /// `soil_decision` for a plant standing directly on `below` at `below_position`.
    pub(super) fn soil_below<W: SurvivalWorld>(
        &self,
        world: &mut W,
        state: BlockStateId,
        position: [i32; 3],
        below: BlockStateId,
        below_position: [i32; 3],
    ) -> Result<Option<bool>, SurvivalError<W::Error>> {
        self.soil_decision(world, state, position, below, below_position, Direction::Up)
    }

    /// Reads the soil at `offset` from `position`, asks its Part on `offset.opposite()`, else runs `fallback`.
    pub(super) fn soil_or<W: SurvivalWorld>(
        &self,
        world: &mut W,
        state: BlockStateId,
        position: [i32; 3],
        offset: Direction,
        fallback: impl FnOnce(BlockStateId) -> bool,
    ) -> Result<bool, SurvivalError<W::Error>> {
        let ground_position = relative(position, offset);
        let ground = self.read(world, ground_position)?;
        Ok(self
            .soil_decision(
                world,
                state,
                position,
                ground,
                ground_position,
                offset.opposite(),
            )?
            .unwrap_or_else(|| fallback(ground)))
    }

    /// The soil's decision for a crop at `position`, reading the ground only when a soil Part listens.
    pub(super) fn crop_soil_decision<W: SurvivalWorld>(
        &self,
        world: &mut W,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<Option<bool>, SurvivalError<W::Error>> {
        if !world.asks_can_sustain_plant() {
            return Ok(None);
        }
        let below = relative(position, Direction::Down);
        let ground = self.read(world, below)?;
        self.soil_decision(world, state, position, ground, below, Direction::Up)
    }

    /// Standing vegetation survival: the soil's Part first, then the plant's ground hook.
    pub(super) fn may_place_on<W: SurvivalWorld>(
        &self,
        world: &mut W,
        state: BlockStateId,
        ground: BlockStateId,
        ground_position: [i32; 3],
        rule: impl FnOnce(&mut W) -> Result<bool, SurvivalError<W::Error>>,
    ) -> Result<bool, SurvivalError<W::Error>> {
        if let Some(sustains) = self.soil_decision(
            world,
            state,
            relative(ground_position, Direction::Up),
            ground,
            ground_position,
            Direction::Up,
        )? {
            return Ok(sustains);
        }
        self.plant_may_place_on(world, state, ground, ground_position, rule)
    }

    /// Plant ground-hook check without the soil: the plant's Part first, then `rule`.
    pub(super) fn plant_may_place_on<W: SurvivalWorld>(
        &self,
        world: &mut W,
        state: BlockStateId,
        ground: BlockStateId,
        ground_position: [i32; 3],
        rule: impl FnOnce(&mut W) -> Result<bool, SurvivalError<W::Error>>,
    ) -> Result<bool, SurvivalError<W::Error>> {
        if world.asks_parts() {
            match world.part_may_place_on(state, ground, ground_position) {
                SurvivalAnswer::Unanswered => {}
                SurvivalAnswer::Answer(may) => return Ok(may),
                SurvivalAnswer::Inert => {
                    return self.retains_block(
                        world,
                        state,
                        relative(ground_position, Direction::Up),
                    );
                }
            }
        }
        rule(world)
    }
}
