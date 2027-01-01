//! Level-owned K-P1 capabilities: the shared reads and the mutating effects of a loot roll, as structs of disjoint borrows.
use sunrise_core::{geometry::Vec3, identifier::Identifier, position::BlockPos};
use sunrise_world::loot::LootStackAccess;
use sunrise_world::loot::access::{
    BlockFacts, ClockValues, EnvAttr, EnvValue, HolderSetRef, LevelFacts, LootEffects, LootError,
    LootLevelReads, LootNbtRead, MapId, MapSpec, WeatherFacts,
};

pub trait LootBlockSource {
    fn block(&self, at: BlockPos) -> BlockFacts<'_>;
}

pub trait LootBiomeSource {
    fn biome_in(&self, at: BlockPos, set: HolderSetRef) -> bool;
}

pub trait LootEnvSource {
    fn env(&self, attr: EnvAttr, at: Vec3) -> EnvValue;
}

pub trait LootStorageSource {
    fn storage(&self, id: &Identifier) -> Option<&dyn LootNbtRead>;
}

pub trait LootScoreSource {
    fn score(&self, holder: &str, objective: &str) -> Option<i32>;
}

pub trait LootSmeltingSource {
    fn smelting_result(
        &self,
        input: &dyn LootStackAccess,
    ) -> Result<Option<(Identifier, i32)>, LootError>;
}

pub trait LootLocationSource {
    fn location_matches(&self, predicate: &serde_json::Value, at: Vec3) -> Result<bool, LootError>;
}

/// `LootLevelReads` as shared borrows of the level's own parts: no field reaches a random stream.
pub struct LevelLootReads<'a> {
    pub level: LevelFacts<'a>,
    pub clocks: &'a ClockValues,
    pub weather: WeatherFacts,
    pub blocks: &'a dyn LootBlockSource,
    pub biomes: &'a dyn LootBiomeSource,
    pub env: &'a dyn LootEnvSource,
    pub storage: &'a dyn LootStorageSource,
    pub scores: &'a dyn LootScoreSource,
    pub smelting: Option<&'a dyn LootSmeltingSource>,
    pub locations: Option<&'a dyn LootLocationSource>,
}

impl LootLevelReads for LevelLootReads<'_> {
    fn level(&self) -> LevelFacts<'_> {
        self.level
    }

    fn clocks(&self) -> &ClockValues {
        self.clocks
    }

    fn weather(&self) -> WeatherFacts {
        self.weather
    }

    fn block(&self, at: BlockPos) -> BlockFacts<'_> {
        self.blocks.block(at)
    }

    fn biome_in(&self, at: BlockPos, set: HolderSetRef) -> bool {
        self.biomes.biome_in(at, set)
    }

    fn env(&self, attr: EnvAttr, at: Vec3) -> EnvValue {
        self.env.env(attr, at)
    }

    fn storage(&self, id: &Identifier) -> Option<&dyn LootNbtRead> {
        self.storage.storage(id)
    }

    fn score(&self, holder: &str, objective: &str) -> Option<i32> {
        self.scores.score(holder, objective)
    }

    fn smelting_result(
        &self,
        input: &dyn LootStackAccess,
    ) -> Result<Option<(Identifier, i32)>, LootError> {
        match self.smelting {
            Some(source) => source.smelting_result(input),
            None => Err(LootError::Effect("smelting_result is not supplied".into())),
        }
    }

    fn location_matches(&self, predicate: &serde_json::Value, at: Vec3) -> Result<bool, LootError> {
        match self.locations {
            Some(source) => source.location_matches(predicate, at),
            None => Err(LootError::Effect("location_matches is not supplied".into())),
        }
    }
}

/// `findNearestMapStructure`, which may load structure-start chunks.
pub trait LootStructureSearch {
    fn nearest(
        &mut self,
        tag: HolderSetRef,
        from: BlockPos,
        radius: i32,
        skip_known: bool,
    ) -> Option<BlockPos>;
}

/// Creates the filled map an `exploration_map` function asked for.
pub trait LootMapSource {
    fn create(&mut self, spec: MapSpec) -> Result<MapId, LootError>;
}

/// `LootEffects` as two unique borrows of the level's own parts, apart from the reads and the sequences.
pub struct LevelLootEffects<'a> {
    pub structures: &'a mut dyn LootStructureSearch,
    pub maps: &'a mut dyn LootMapSource,
}

impl LootEffects for LevelLootEffects<'_> {
    fn nearest_structure(
        &mut self,
        tag: HolderSetRef,
        from: BlockPos,
        radius: i32,
        skip_known: bool,
    ) -> Option<BlockPos> {
        self.structures.nearest(tag, from, radius, skip_known)
    }

    fn create_map(&mut self, spec: MapSpec) -> Result<MapId, LootError> {
        self.maps.create(spec)
    }
}
