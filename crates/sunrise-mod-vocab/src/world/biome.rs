//! Moved here from the game so mods can name it.
#[allow(unused_imports)]
use crate::*;
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(sunrise_mod_api_macros::Wire)]
pub struct SpawnEntry {
    pub entity: String,
    pub weight: u32,
    pub min: u32,
    pub max: u32,
    /// A `ConstantInt` count (sampling draws nothing).
    pub constant: bool,
}
/// A biome's colours as a mod may change them (`biome_colors`), each
/// 0xRRGGBB: what tints grass (before the dark forest's modifier; the swamp's
/// noise colours replace it), leaves and vines, dry foliage (leaf litter) and
/// water.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(sunrise_mod_api_macros::Wire)]
pub struct BiomeColors {
    pub grass: u32,
    pub foliage: u32,
    pub dry_foliage: u32,
    pub water: u32,
}
/// One spawn category of a biome's natural spawns (`MobSpawnSettings`): what
/// `level_biome_spawners` reads.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(sunrise_mod_api_macros::Wire)]
pub struct BiomeSpawners {
    /// The category (`monster`, `creature`, `ambient`, `axolotls`, `water_creature`...).
    pub category: String,
    /// The category's spawners, in the biome file's order.
    pub entries: Vec<SpawnEntry>,
}
/// Biome colours read by `level_biome_effects`, each 0xRRGGBB.
/// Sky and fog preserve omitted declarations as `None`; water fog includes a global default.
/// These are not dimension-resolved colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(sunrise_mod_api_macros::Wire)]
pub struct BiomeEffects {
    /// `minecraft:visual/sky_color`.
    pub sky: Option<u32>,
    /// `minecraft:visual/fog_color`.
    pub fog: Option<u32>,
    /// `effects.water_color`.
    pub water: u32,
    /// `minecraft:visual/water_fog_color`, defaulting to 0x050533 when omitted.
    /// A dimension may override this global default.
    pub water_fog: u32,
}
/// `Biome.Precipitation`: what a biome gives at a position via [`LevelRef::biome_precipitation_at`](crate::LevelRef::biome_precipitation_at).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: the vanilla enum has exactly these three; the game builds it with a literal and mods only read it
#[derive(sunrise_mod_api_macros::Wire)]
pub enum Precipitation {
    /// `NONE`: the biome has no precipitation (`has_precipitation: false`).
    None,
    /// `RAIN`: the height-adjusted temperature at the position is at least 0.15.
    Rain,
    /// `SNOW`: colder than 0.15 at the position (including altitude drop above `sea_level + 17`).
    Snow,
}
/// A biome's position-free `Biome.ClimateSettings`; read height-adjusted climate via [`LevelRef::biome_temperature_at`](crate::LevelRef::biome_temperature_at) and [`LevelRef::biome_precipitation_at`](crate::LevelRef::biome_precipitation_at).
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(sunrise_mod_api_macros::Wire)]
pub struct BiomeProperties {
    /// `temperature`: the base temperature.
    pub temperature: f32,
    /// `downfall`.
    pub downfall: f32,
    /// `has_precipitation`: whether it rains or snows here at all.
    pub has_precipitation: bool,
    /// `temperature_modifier: frozen` (the frozen oceans).
    pub frozen: bool,
}
