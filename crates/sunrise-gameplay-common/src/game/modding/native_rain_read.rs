use crate::game::{Dim, mod_api_host_common::weather_for_level};
use mod_api::{LevelDimensionShape, LevelDimensionType, LevelRef};
use sunrise_core::{
    dimension::Dimension as LevelDimension,
    position::BlockPos,
    random::{LegacyRandom, LevelRandom},
};
use sunrise_level::world::World;
use sunrise_world::{level::LevelAccess, registry::BlockStateId};

pub fn weather_for_world(world: &World, is_end: bool) -> (f32, f32) {
    weather_for_level(world.shape, is_end, world.weather.levels(1.0))
}

pub use sunrise_level::world::weather_flags;

/// `Level.isRainingAt` over `world`, the column of the level in dimension `dim`.
pub fn rain_at(
    world: &World,
    facts: &sunrise_items::blocks::BlockFacts,
    biomes: &sunrise_level::biome::Biomes,
    biome_zoom: sunrise_core::biome::BiomeZoom,
    behaviours: &sunrise_world::level::Behaviours,
    dim: Dim,
    game_time: i64,
    pos: BlockPos,
) -> bool {
    rain_at_with_fallback(
        world, facts, biomes, biome_zoom, behaviours, dim, game_time, pos, false,
    )
}

/// `Level.isRainingAt` over `world`, selecting client plains fallback when the zoomed column is absent.
pub fn rain_at_with_fallback(
    world: &World,
    facts: &sunrise_items::blocks::BlockFacts,
    biomes: &sunrise_level::biome::Biomes,
    biome_zoom: sunrise_core::biome::BiomeZoom,
    behaviours: &sunrise_world::level::Behaviours,
    dim: Dim,
    game_time: i64,
    pos: BlockPos,
    client_plains_fallback: bool,
) -> bool {
    let view = RainView {
        world,
        facts,
        biomes,
        biome_zoom,
        client_plains_fallback,
        dimension: dim.level(),
        raining: weather_flags(weather_for_world(world, dim == Dim::End)).0,
        game_time,
        random: LevelRandom::for_level(LegacyRandom::new(0)),
    };
    behaviours.is_raining_at(&view, pos)
}

/// A read-only view of one level's column for `Level.isRainingAt`.
struct RainView<'a> {
    world: &'a World,
    facts: &'a sunrise_items::blocks::BlockFacts,
    biomes: &'a sunrise_level::biome::Biomes,
    /// `BiomeManager`'s zoom of this level, for `LevelReader::getBiome`.
    biome_zoom: sunrise_core::biome::BiomeZoom,
    client_plains_fallback: bool,
    dimension: LevelDimension,
    raining: bool,
    game_time: i64,
    /// `LevelAccess::random` asks for a generator; the read draws none.
    random: LevelRandom,
}

impl sunrise_world::level::BlockEntityNeighbors for RainView<'_> {}

impl LevelAccess for RainView<'_> {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.world.block(pos.x, pos.y, pos.z)
    }
    fn set_raw(&mut self, _pos: BlockPos, _state: BlockStateId) -> Option<BlockStateId> {
        None
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.world.loaded(pos.x, pos.z)
    }
    fn random(&mut self) -> &mut LevelRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        self.game_time
    }
    fn min_y(&self) -> i32 {
        self.world.shape.min_y
    }
    fn max_y(&self) -> i32 {
        self.world.shape.max_y()
    }
    fn sky_light(&self, pos: BlockPos) -> i32 {
        i32::from(self.world.light(pos.x, pos.y, pos.z) >> 4)
    }
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.world.world_surface(x, z, |s| self.facts.is_air(s))
    }
    fn biome_name(&self, pos: BlockPos) -> Option<&str> {
        self.world.biome_name_at_loaded_or(
            self.biome_zoom,
            self.biomes,
            pos.x,
            pos.y,
            pos.z,
            self.client_plains_fallback,
        )
    }
    fn is_raining(&self) -> bool {
        self.raining
    }
    fn dimension(&self) -> LevelDimension {
        self.dimension
    }
}

pub trait NativeRainReadGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `Level.getSkyDarken` for an active or parked level, without switching dimensions.
    fn level_get_sky_darken(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Option<i32> {
        let world = self.native_level_read_world(lp, level)?;
        if level.dimension() == self.native_level_key(lp) {
            return Some(self.sky_darken(lp));
        }
        Some(self.sky_darken_in(lp, world, Dim::try_from_id(level.dimension_id())?))
    }

    /// Dimension shape of a loaded server level, including parked levels.
    fn level_dimension_shape(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Option<LevelDimensionShape> {
        let shape = self.native_level_world(lp, level)?.shape;
        Some(LevelDimensionShape::new(
            shape.min_y,
            shape.height,
            shape.logical_height,
            shape.sky_light,
            shape.has_ceiling,
        ))
    }

    /// The level's dimension type with its gameplay attributes, from the facts the game uses.
    fn level_dimension_type<'a>(
        &'a self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Option<LevelDimensionType<'a>>
    where
        '__sg: 'a,
    {
        use crate::game::side_ops::world::SideOps as _;
        use sunrise_world::dimension_type::DimensionFacts;
        use sunrise_world::dimension_type::{CardinalLight, Skybox};
        use sunrise_world::worldgen::value_provider::IntProvider;
        let key = sunrise_core::LevelKey::parse(level.dimension_id()).ok()?;
        let facts =
            if let Some(pending) = self.side_state().side_constructing_dimension_facts(level) {
                pending.unwrap_or_else(|| DimensionFacts::of_builtin_level(key))
            } else {
                self.native_level_read_world(lp, level)?;
                self.dimension_facts_for(key)
            };
        Some(LevelDimensionType {
            id: &facts.id,
            min_y: facts.height.min_y,
            height: facts.height.height,
            logical_height: facts.height.logical_height,
            has_skylight: facts.height.has_skylight,
            has_ceiling: facts.height.has_ceiling,
            has_fixed_time: facts.has_fixed_time,
            has_ender_dragon_fight: facts.has_ender_dragon_fight,
            coordinate_scale: facts.coordinate_scale,
            ambient_light: facts.ambient_light,
            infiniburn: &facts.infiniburn,
            monster_spawn_light_level: match facts.monster_spawn_light_level {
                IntProvider::Constant(n) => Some((n, n)),
                IntProvider::Uniform { min, max } => Some((min, max)),
                _ => None,
            },
            monster_spawn_block_light_limit: facts.monster_spawn_block_light_limit,
            skybox: match facts.skybox {
                Skybox::None => "none",
                Skybox::Overworld => "overworld",
                Skybox::End => "end",
            },
            cardinal_light: match facts.cardinal_light {
                CardinalLight::Default => "default",
                CardinalLight::Nether => "nether",
            },
            water_evaporates: facts.water_evaporates,
            fast_lava: facts.fast_lava,
            respawn_anchor_works: facts.respawn_anchor_works,
            nether_portal_spawns_piglin: facts.nether_portal_spawns_piglin,
            piglins_zombify: facts.piglins_zombify,
            snow_golem_melts: facts.snow_golem_melts,
            can_start_raid: facts.can_start_raid,
            sky_light_level: facts.sky_light_level,
            timelines: &facts.timelines,
            default_clock: facts.default_clock.as_deref(),
            bed_can_sleep: facts.bed_rule.can_sleep.name(),
            bed_can_set_spawn: facts.bed_rule.can_set_spawn.name(),
            bed_destroy_on_use: facts.bed_rule.destroy_on_use,
            bed_destroy_on_leave: facts.bed_rule.destroy_on_leave,
            straw_bed_can_sleep: facts.straw_bed_rule.can_sleep.name(),
            straw_bed_can_set_spawn: facts.straw_bed_rule.can_set_spawn.name(),
            straw_bed_destroy_on_use: facts.straw_bed_rule.destroy_on_use,
            straw_bed_destroy_on_leave: facts.straw_bed_rule.destroy_on_leave,
        })
    }

    fn level_read_is_raining(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Option<bool> {
        Some(weather_flags(self.level_weather(lp, level)?).0)
    }

    /// The rain and thunder levels, each 0.0 to 1.0 (`Level.getRainLevel`,
    /// `getThunderLevel` at partial tick 1.0): both 0 in a level with no weather.
    /// Reads any open server level or the client's current synchronized level;
    /// None for a stale handle, an unavailable level or a client not logged in.
    fn level_weather(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Option<(f32, f32)> {
        let world = self.native_level_read_world(lp, level)?;
        Some(weather_for_world(
            world,
            level.dimension() == Dim::End.key(),
        ))
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeRainReadGameExt1<'__sg> for G {}

use crate::game::GameGameExt1 as _;
use crate::game::weather::WeatherGameExt as _;

use crate::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use crate::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use sunrise_core::biome::{BiomeZoom, obfuscate_seed};
    use sunrise_core::fast_hash::FxHashMap;
    use sunrise_items::blocks::BlockFacts;
    use sunrise_level::biome::Biomes;
    use sunrise_level::chunk::Chunk;

    #[test]
    fn rain_view_biome_name_follows_the_biome_zoom() {
        let mut world = World::new(BlockStateId(0), 12345);
        for (cx, biome) in [(0, 0), (1, 1)] {
            let mut chunk = Chunk::empty(cx, 0);
            for qy in 0..chunk.sections.len() as i32 * 4 {
                for qz in 0..4 {
                    for qx in 0..4 {
                        chunk.set_biome_cell(qx, qy, qz, biome);
                    }
                }
            }
            world.chunks.insert((cx, 0), Arc::new(chunk));
        }
        let biomes = Biomes::from_jsons(&[
            ("minecraft:plains", json!({})),
            ("minecraft:desert", json!({})),
        ]);
        let facts = BlockFacts {
            states: Vec::new(),
            air: BlockStateId(0),
            woods: FxHashMap::default(),      // LOOKUP
            sign_texts: FxHashMap::default(), // LOOKUP
        };
        let view = RainView {
            world: &world,
            facts: &facts,
            biomes: &biomes,
            biome_zoom: BiomeZoom::new(obfuscate_seed(12345)),
            client_plains_fallback: true,
            dimension: LevelDimension::Overworld,
            raining: true,
            game_time: 0,
            random: LevelRandom::for_level(LegacyRandom::new(0)),
        };
        // Block (16, 64, 8) lies in chunk (1, 0) (desert), but zoom picks chunk (0, 0) (plains).
        assert_eq!(world.noise_biome(16, 64, 8), Some(1));
        assert_eq!(
            view.biome_name(BlockPos::new(16, 64, 8)),
            Some("minecraft:plains")
        );
        assert_eq!(
            view.biome_name(BlockPos::new(17, 64, 8)),
            Some("minecraft:desert")
        );
        assert_eq!(view.biome_name(BlockPos::new(40, 64, 8)), None);
        // With winning chunk (0, 0) absent and queried chunk (1, 0) loaded, client falls back to plains.
        world.chunks.remove(&(0, 0));
        let client_view = RainView {
            world: &world,
            facts: &facts,
            biomes: &biomes,
            biome_zoom: BiomeZoom::new(obfuscate_seed(12345)),
            client_plains_fallback: true,
            dimension: LevelDimension::Overworld,
            raining: true,
            game_time: 0,
            random: LevelRandom::for_level(LegacyRandom::new(0)),
        };
        assert_eq!(
            client_view.biome_name(BlockPos::new(16, 64, 8)),
            Some("minecraft:plains")
        );
    }
}
