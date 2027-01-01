//! The live level as a feature-placement world (`ServerLevel` passed to
//! `Feature.place`): reads and writes go through the behaviour library, so
//! features placed by saplings, fungi and bone meal get vanilla's
//! `Level.setBlock` update semantics for the flags they request.
use super::{LevelAccess, Sim, data::state_flags, update::rel};
use crate::{
    fluid::{FluidKind, FluidState},
    heightmap::HeightmapType,
    registry::BlockStateId,
    worldgen::{
        anchor::WorldGenerationContext,
        biome::BiomeId,
        feature::FeatureWorld,
        live::LiveFeatures,
        placement::{LayerBlock, PlacementContext, PlacementQueryError},
    },
};
use sunrise_core::{geometry::Direction, position::BlockPos, random::RandomSource};

pub(crate) struct LevelFeatureWorld<'s, 'a, L: LevelAccess + ?Sized> {
    pub sim: &'s mut Sim<'a, L>,
    pub features: &'s LiveFeatures,
    /// The entities a structure template placed (`add_entity`), for the caller
    /// to spawn.
    pub entities: Vec<sunrise_core::nbt::Compound>,
}

fn pos([x, y, z]: [i32; 3]) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// `RandomizableContainer.setBlockEntityLootTable` on a live level: a
/// randomizable container takes the table and a seed drawn from `random`;
/// any other block draws nothing.
fn set_container_loot_table<L: LevelAccess + ?Sized>(
    level: &mut L,
    registry: &crate::registry::BlockRegistry,
    at: BlockPos,
    state: BlockStateId,
    table: &str,
    random: &mut impl RandomSource,
) {
    if let Some(nbt) = crate::worldgen::loot_table_nbt(registry, state, table, random) {
        level.load_block_entity(at, nbt);
    }
}

impl<L: LevelAccess + ?Sized> LevelFeatureWorld<'_, '_, L> {
    fn sea(&self) -> i32 {
        self.sim.level.sea_level()
    }
    fn in_tag(&self, state: BlockStateId, tag: &str) -> bool {
        let name = tag.trim_start_matches('#');
        self.sim
            .b
            .tag(name)
            .is_some_and(|set| set.contains(self.sim.b.block(state)))
    }
}

impl<L: LevelAccess + ?Sized> FeatureWorld for LevelFeatureWorld<'_, '_, L> {
    type Error = PlacementQueryError;
    fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, Self::Error> {
        Ok(self.sim.state(pos(position)))
    }
    fn set_block(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> Result<bool, Self::Error> {
        Ok(self.sim.set_block(pos(position), state, flags))
    }
}

impl<L: LevelAccess + ?Sized> PlacementContext for LevelFeatureWorld<'_, '_, L> {
    fn block_registry(&self) -> Option<&'static crate::registry::BlockRegistry> {
        Some(self.features.registry())
    }
    fn has_template_liquid_override(&self, state: BlockStateId) -> bool {
        self.sim.level.has_place_liquid_part(state)
    }
    fn place_template_liquid(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
        fluid: FluidState,
    ) -> Option<bool> {
        self.sim
            .level
            .place_liquid(self.sim.ticks, pos(position), state, fluid)
    }
    /// `BlockEntity.loadWithComponents` on the block a template just placed.
    fn set_block_entity(
        &mut self,
        position: [i32; 3],
        nbt: sunrise_core::nbt::Compound,
    ) -> Result<(), PlacementQueryError> {
        self.sim.level.load_block_entity(pos(position), nbt);
        Ok(())
    }
    fn ensure_template_block_entity(
        &mut self,
        position: [i32; 3],
    ) -> Result<(), PlacementQueryError> {
        self.sim.level.ensure_default_block_entity(pos(position));
        Ok(())
    }
    fn add_entity(&mut self, nbt: sunrise_core::nbt::Compound) -> Result<(), PlacementQueryError> {
        self.entities.push(nbt);
        Ok(())
    }
    /// `StructureTemplate.updateShapeAtEdge` for one face.
    fn update_shape_at_face(
        &mut self,
        position: [i32; 3],
        direction: Direction,
        flags: i32,
    ) -> Result<(), PlacementQueryError> {
        let place = pos(position);
        let neighbour_pos = rel(place, direction);
        let state = self.sim.state(place);
        let neighbour = self.sim.state(neighbour_pos);
        let new_state = self
            .sim
            .update_shape(state, place, direction, neighbour_pos, neighbour);
        if new_state != state {
            self.sim.set_block(place, new_state, flags & !1);
        }
        let new_neighbour = self.sim.update_shape(
            neighbour,
            neighbour_pos,
            direction.opposite(),
            place,
            new_state,
        );
        if new_neighbour != neighbour {
            self.sim.set_block(neighbour_pos, new_neighbour, flags & !1);
        }
        Ok(())
    }
    /// `StructureTemplate.placeInWorld`'s pass over a placed block:
    /// `Block.updateFromNeighbourShapes`, written with `flags` when it
    /// changes, then `ServerLevel.updateNeighborsAt` for the new block.
    fn update_from_neighbour_shapes(
        &mut self,
        position: [i32; 3],
        flags: i32,
    ) -> Result<(), PlacementQueryError> {
        let place = pos(position);
        let state = self.sim.state(place);
        let new_state = self.sim.update_from_neighbour_shapes(state, place);
        if new_state != state {
            self.sim.set_block(place, new_state, flags);
        }
        let block = self.sim.b.block(new_state);
        self.sim.update_neighbors_at(place, block);
        Ok(())
    }
    fn set_section_block(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
    ) -> Result<(), PlacementQueryError> {
        self.sim.level.set_raw(pos(position), state);
        Ok(())
    }
    /// LevelChunk.setBlockState without neighbour or shape updates.
    fn set_chunk_block(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
    ) -> Result<(), PlacementQueryError> {
        self.sim.set_block(pos(position), state, 2 | 16);
        Ok(())
    }
    fn collision_full_block(
        &mut self,
        state: BlockStateId,
        _position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.b.full_collision(state))
    }
    fn world_seed(&mut self) -> Result<i64, PlacementQueryError> {
        Ok(self.sim.level.world_seed())
    }
    fn level_key(&mut self) -> Result<sunrise_core::level_key::LevelKey, PlacementQueryError> {
        Ok(self.sim.level.level_key())
    }
    fn state_collision_empty(
        &mut self,
        state: BlockStateId,
        _position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.b.has_flag(state, state_flags::COLLISION_EMPTY))
    }
    fn can_occlude(&mut self, state: BlockStateId) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.b.has_flag(state, state_flags::CAN_OCCLUDE))
    }
    /// `MonsterRoomFeature.place`: create only the missing live entity;
    /// the feature already chose its type and wrote its spawner block.
    fn configure_spawner(
        &mut self,
        position: [i32; 3],
        entity: &str,
    ) -> Result<(), PlacementQueryError> {
        let at = pos(position);
        if self
            .sim
            .b
            .instance_of(self.sim.state(at), super::classes::Class::Spawner)
        {
            self.sim
                .level
                .create_feature_spawner(at, crate::worldgen::cave::dungeon_spawner_nbt(entity));
        }
        Ok(())
    }
    fn monster_room_mobs(
        &self,
    ) -> Option<std::sync::Arc<crate::worldgen::weighted::OptionalWeightedList<String>>> {
        self.sim.b.monster_room_mobs().current()
    }
    /// BeehiveDecorator's bees go into the nest's block entity (the tree
    /// checked the nest is there).
    fn store_beehive_occupants(
        &mut self,
        position: [i32; 3],
        ticks_in_hive: &[i32],
    ) -> Result<(), PlacementQueryError> {
        let nbt = crate::worldgen::tree::beehive_occupants(ticks_in_hive);
        self.sim.level.load_block_entity(pos(position), nbt);
        Ok(())
    }
    /// `RandomizableContainer.setBlockEntityLootTable`, as generation does it.
    fn set_block_entity_loot_table(
        &mut self,
        position: [i32; 3],
        table: &str,
        random: &mut impl RandomSource,
    ) -> Result<(), PlacementQueryError> {
        let at = pos(position);
        let state = self.sim.state(at);
        set_container_loot_table(
            &mut *self.sim.level,
            self.features.registry(),
            at,
            state,
            table,
            random,
        );
        Ok(())
    }
    fn block_brightness(&mut self, position: [i32; 3]) -> Result<i32, PlacementQueryError> {
        Ok(self.sim.level.block_light(pos(position)))
    }
    fn fluid_state(&mut self, position: [i32; 3]) -> Result<FluidState, PlacementQueryError> {
        Ok(self.sim.fluid_at(pos(position)))
    }
    fn destroy_block_without_entity(
        &mut self,
        position: [i32; 3],
        drop_resources: bool,
    ) -> Result<bool, PlacementQueryError> {
        Ok(self
            .sim
            .destroy_block(pos(position), drop_resources, super::flags::UPDATE_LIMIT))
    }
    fn sea_level(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.sea())
    }
    fn schedule_fluid_tick(
        &mut self,
        position: [i32; 3],
        fluid: FluidKind,
        delay: i32,
    ) -> Result<(), PlacementQueryError> {
        self.sim.schedule_fluid_tick(pos(position), fluid, delay);
        Ok(())
    }
    /// Live chunks are already post-processed.
    fn mark_postprocessing(&mut self, _position: [i32; 3]) -> Result<(), PlacementQueryError> {
        Ok(())
    }
    fn water_at(&mut self, position: [i32; 3]) -> Result<bool, PlacementQueryError> {
        let kind = self.sim.fluid_at(pos(position)).kind();
        Ok(self.sim.b.is_water_fluid(kind))
    }
    fn attachment_at(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let neighbour = self.sim.state(rel(pos(position), direction));
        Ok(self.sim.b.multiface_can_attach(neighbour, direction))
    }
    fn next_world_boolean(&mut self) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.random().next_boolean())
    }
    fn next_world_float(&mut self) -> Result<f32, PlacementQueryError> {
        Ok(self.sim.random().next_float())
    }
    fn next_world_int(&mut self, bound: i32) -> Result<i32, PlacementQueryError> {
        self.sim
            .random()
            .next_int_bound(bound)
            .map_err(|e| PlacementQueryError::Failed(e.to_string()))
    }
    fn schedule_block_tick(
        &mut self,
        position: [i32; 3],
        block: BlockStateId,
        delay: i32,
    ) -> Result<(), PlacementQueryError> {
        let block = self.sim.b.block(block);
        self.sim.schedule_tick(pos(position), block, delay);
        Ok(())
    }
    fn block_survives(
        &mut self,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.can_survive(state, pos(position)))
    }
    fn state_face_sturdy(
        &mut self,
        state: BlockStateId,
        _position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.b.is_face_sturdy(state, direction))
    }
    fn face_sturdy(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.sim.state(pos(position));
        Ok(self.sim.b.is_face_sturdy(state, direction))
    }
    fn center_sturdy(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.sim.state(pos(position));
        Ok(self.sim.b.is_face_sturdy_center(state, direction))
    }
    fn unobstructed_block(&mut self, position: [i32; 3]) -> Result<bool, PlacementQueryError> {
        let stone = self.sim.b.default_of(self.sim.b.named.stone);
        Ok(self.sim.level.is_unobstructed(pos(position), stone))
    }
    fn biome_identity(&mut self, position: [i32; 3]) -> Result<BiomeId, PlacementQueryError> {
        self.sim
            .level
            .biome_name(pos(position))
            .and_then(|name| self.features.biome_id(name))
            .ok_or(PlacementQueryError::Unavailable)
    }
    fn biome_key(&mut self, position: [i32; 3]) -> Result<mod_api::BiomeKey, PlacementQueryError> {
        self.sim
            .level
            .biome_name(pos(position))
            .and_then(|name| {
                self.sim
                    .b
                    .mod_biome_keys()
                    .current()
                    .view(name)
                    .ok()
                    .map(|view| view.key().clone())
            })
            .ok_or(PlacementQueryError::Unavailable)
    }
    fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
        Ok(self.sim.state(pos(position)))
    }
    fn block_matches_tag(
        &mut self,
        position: [i32; 3],
        tag: &str,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.sim.state(pos(position));
        Ok(self.in_tag(state, tag))
    }
    fn state_matches_tag(
        &mut self,
        state: BlockStateId,
        tag: &str,
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.in_tag(state, tag))
    }
    fn max_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.sim.level.max_y() - 1)
    }
    fn layer_block(&mut self, position: [i32; 3]) -> Result<LayerBlock, PlacementQueryError> {
        let state = self.sim.state(pos(position));
        let b = self.sim.b;
        let block = b.block(state);
        Ok(
            if b.is_air(state) || block == b.named.water || block == b.named.lava {
                LayerBlock::Empty
            } else if b.table.name(state) == "minecraft:bedrock" {
                LayerBlock::Bedrock
            } else {
                LayerBlock::Ground
            },
        )
    }
    fn generation(&self) -> WorldGenerationContext {
        let min_y = self.sim.level.min_y();
        WorldGenerationContext::new(min_y, self.sim.level.max_y() - min_y, self.sea())
    }
    fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.sim.level.min_y())
    }
    /// `Level.getHeight(type, x, z)`: one above the highest matching block.
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Result<i32, PlacementQueryError> {
        let (min, max) = (self.sim.level.min_y(), self.sim.level.max_y());
        for y in (min..max).rev() {
            let state = self.sim.state(BlockPos::new(x, y, z));
            let fluid = self.sim.b.fluid(state).kind() != FluidKind::Empty;
            let matches = match kind {
                HeightmapType::WorldSurface | HeightmapType::WorldSurfaceWg => {
                    !self.sim.b.is_air(state)
                }
                HeightmapType::OceanFloor | HeightmapType::OceanFloorWg => {
                    self.in_tag(state, "minecraft:blocks_motion_in_heightmap")
                }
                HeightmapType::MotionBlocking => {
                    fluid || self.in_tag(state, "minecraft:blocks_motion_in_heightmap")
                }
                HeightmapType::MotionBlockingNoLeaves => {
                    fluid || self.in_tag(state, "minecraft:blocks_motion_in_heightmap_no_leaves")
                }
            };
            if matches {
                return Ok(y + 1);
            }
        }
        Ok(min)
    }
}

#[cfg(test)]
mod dungeon_spawner_default_tests {
    use super::*;
    use sunrise_core::random::{LegacyRandom, LevelRandom};
    struct Unbound {
        random: LevelRandom,
        loads: usize,
    }
    impl crate::level::BlockEntityNeighbors for Unbound {}
    impl LevelAccess for Unbound {
        fn block_state(&self, _: BlockPos) -> BlockStateId {
            BlockStateId(0)
        }
        fn set_raw(&mut self, _: BlockPos, _: BlockStateId) -> Option<BlockStateId> {
            panic!("default callback must not write")
        }
        fn is_loaded(&self, _: BlockPos) -> bool {
            true
        }
        fn random(&mut self) -> &mut LevelRandom {
            &mut self.random
        }
        fn game_time(&self) -> i64 {
            0
        }
        fn load_block_entity(&mut self, _: BlockPos, _: sunrise_core::nbt::Compound) {
            self.loads += 1;
        }
    }
    #[test]
    fn unbound_level_keeps_the_optional_creation_callback_noop() {
        let mut level = Unbound {
            random: LevelRandom::for_level(LegacyRandom::new(173)),
            loads: 0,
        };
        let before = level.random.clone().next_long();
        level.create_feature_spawner(
            BlockPos::new(1, 2, 3),
            crate::worldgen::cave::dungeon_spawner_nbt("minecraft:zombie"),
        );
        assert_eq!(level.loads, 0);
        assert_eq!(level.random.next_long(), before);
    }
}
#[cfg(test)]
mod container_loot_table_tests {
    use super::*;
    use crate::registry::BlockRegistry;
    use sunrise_core::{
        nbt::Tag,
        random::{LegacyRandom, LevelRandom, RandomSource},
    };

    struct Recording {
        random: LevelRandom,
        loads: Vec<(BlockPos, sunrise_core::nbt::Compound)>,
    }

    impl crate::level::BlockEntityNeighbors for Recording {}

    impl LevelAccess for Recording {
        fn block_state(&self, _: BlockPos) -> BlockStateId {
            BlockStateId(0)
        }
        fn set_raw(&mut self, _: BlockPos, _: BlockStateId) -> Option<BlockStateId> {
            panic!("container loot table must not write a block state")
        }
        fn is_loaded(&self, _: BlockPos) -> bool {
            true
        }
        fn random(&mut self) -> &mut LevelRandom {
            &mut self.random
        }
        fn game_time(&self) -> i64 {
            0
        }
        fn load_block_entity(&mut self, pos: BlockPos, nbt: sunrise_core::nbt::Compound) {
            self.loads.push((pos, nbt));
        }
    }

    fn registry() -> &'static BlockRegistry {
        let names = ["minecraft:air", "minecraft:chest", "minecraft:furnace"];
        let rows: Vec<serde_json::Value> = names
            .iter()
            .map(|name| {
                serde_json::json!([name, name.ends_with("air"), false, "", {"id": name, "properties": {}}])
            })
            .collect();
        let defaults: serde_json::Map<String, serde_json::Value> = names
            .iter()
            .enumerate()
            .map(|(index, name)| ((*name).to_owned(), serde_json::json!(index)))
            .collect();
        let facts = serde_json::json!({"states": rows, "defaults": defaults});
        Box::leak(Box::new(
            BlockRegistry::from_facts_json(facts.to_string().as_bytes()).unwrap(),
        ))
    }

    #[test]
    fn a_live_chest_takes_the_table_and_one_seed_draw() {
        let registry = registry();
        let at = BlockPos::new(1, 2, 3);
        let mut level = Recording {
            random: LevelRandom::for_level(LegacyRandom::new(9)),
            loads: Vec::new(),
        };
        let mut random = LegacyRandom::new(9);
        set_container_loot_table(
            &mut level,
            registry,
            at,
            registry.default_state("minecraft:chest").unwrap(),
            "minecraft:chests/simple_dungeon",
            &mut random,
        );

        assert_eq!(level.loads.len(), 1);
        assert_eq!(level.loads[0].0, at);
        let nbt = &level.loads[0].1;
        assert_eq!(
            nbt.get_str("id"),
            Some(&Tag::String("minecraft:chest".into()))
        );
        assert_eq!(
            nbt.get_str("LootTable"),
            Some(&Tag::String("minecraft:chests/simple_dungeon".into()))
        );
        let mut expected = LegacyRandom::new(9);
        assert_eq!(
            nbt.get_str("LootTableSeed"),
            Some(&Tag::Long(expected.next_long()))
        );
        let mut advanced = LegacyRandom::new(9);
        advanced.next_long();
        assert_eq!(random.next_long(), advanced.next_long());
    }

    #[test]
    fn a_live_non_container_draws_no_seed() {
        let registry = registry();
        for name in ["minecraft:furnace", "minecraft:air"] {
            let mut level = Recording {
                random: LevelRandom::for_level(LegacyRandom::new(9)),
                loads: Vec::new(),
            };
            let mut random = LegacyRandom::new(9);
            set_container_loot_table(
                &mut level,
                registry,
                BlockPos::new(1, 2, 3),
                registry.default_state(name).unwrap(),
                "minecraft:chests/simple_dungeon",
                &mut random,
            );
            assert!(
                level.loads.is_empty(),
                "{name} should not load a block entity"
            );
            assert_eq!(
                random.next_long(),
                LegacyRandom::new(9).next_long(),
                "{name}"
            );
        }
    }
}
