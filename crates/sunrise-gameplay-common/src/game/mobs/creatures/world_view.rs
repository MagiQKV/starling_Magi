//! The immutable world view used by mob simulation.
use super::*;
use crate::game::{GameGameExt1 as _, Side as _};
use sunrise_sim::mobs::world::{BEES_STAY_IN_HIVE, EnvInputs, MONSTERS_BURN, MobEnv};
use sunrise_world::environment_attributes::Attribute;

/// Side-specific inputs supplied to [`Game::mob_world_base_with`] by server or client.
pub struct MobWorldSideParams<'s> {
    pub side: &'s dyn sunrise_sim::motion::SideLevel,
    /// The world's frozen variant registries; a side with none passes none.
    pub variant_tables: Option<&'s sunrise_sim::mobs::variants::VariantTables>,
    pub trading_players: Option<&'s dyn sunrise_sim::mobs::villager_brain::TradingPlayers>,
    pub player: Option<PlayerView>,
    pub player_identity: Option<([i32; 4], u32)>,
    pub leash_boats: &'s [(u32, sunrise_sim::mobs::leash::HolderState)],
    pub teams: sunrise_sim::mobs::teams::TeamsView<'s>,
    pub armor_stands: Option<&'s dyn sunrise_sim::mobs::ArmorStandRows>,
    /// The level's riding graph by wire id: the server's store, or the client's replicas.
    pub rides: &'s dyn sunrise_sim::mobs::MobRides,
    pub lid_openers: &'s std::collections::HashMap<(i32, i32, i32), i32>,
    pub mod_effects: Option<&'s dyn sunrise_sim::mobs::ModEffectTicks>,
    pub mob_hooks: Option<&'s dyn sunrise_sim::mobs::MobHooks>,
    pub goal_host: Option<&'s dyn sunrise_sim::mobs::part_goals::GoalHost>,
    pub asks_animal_tame: bool,
    pub asks_living_destroy_block: bool,
    pub asks_baby_spawn: bool,
    pub who_lookup: Option<&'s dyn sunrise_sim::mobs::WhoLookup>,
    pub difficulty: sunrise_sim::mobs::spawning::LocalDifficulty,
}

pub trait WorldViewExt<'__sg>: crate::game::SideGame<'__sg> {
    fn mob_world_base_with<'s>(
        &'s self,
        lp: &'s crate::game::Turn<Self::TurnSide>,
        others: &'s [Seen],
        params: MobWorldSideParams<'s>,
    ) -> MobWorld<'s>
    where
        '__sg: 's,
    {
        let levels = self.weather_levels(lp, 1.0);
        let (raining, thundering) = sunrise_level::world::weather_flags(levels);
        let environment = self.dim_environment(lp);
        let dimension_type = self.dimension_type(lp);
        let clocks = if self
            .side_state()
            .side_remote_named_clock_time("minecraft:overworld")
            .is_some()
        {
            let layout = std::sync::Arc::clone(self.ui.clocks.layout());
            let totals: std::sync::Arc<[i64]> = self
                .ui
                .clocks
                .iter()
                .map(|(_, name, total, _)| {
                    self.side_state()
                        .side_remote_named_clock_time(name)
                        .unwrap_or(total)
                })
                .collect();
            sunrise_world::clock_layout::ClockValues::new(layout, totals)
                .expect("one total per layout clock")
        } else {
            self.ui.clocks.loot_values()
        };
        let clock = |name: &str| {
            self.side_state()
                .side_remote_named_clock_time(name)
                .unwrap_or_else(|| clocks.total_by_name(name).unwrap_or(0))
        };
        let dimension_bool = |attribute: &Attribute| {
            sunrise_sim::mobs::world::dimension_bool(environment, attribute, levels, &clock)
        };
        let monsters_burn = dimension_bool(&MONSTERS_BURN);
        let bees_stay_in_hive = dimension_bool(&BEES_STAY_IN_HIVE);
        let sky_darken = self.sky_darken(lp);
        let env = MobEnv {
            sky_darken,
            bees_stay_in_hive,
            inputs: Some(EnvInputs {
                environment,
                rain: levels.0,
                thunder: levels.1,
                clocks,
                dim: dimension_type,
                biome_zoom: Some(self.side_state().streaming_state(lp).biome_zoom),
            }),
        };
        let nearest_player = params
            .player
            .as_ref()
            .filter(|p| !p.spectator)
            .map(|p| p.position);
        MobWorld {
            side: params.side,
            variant_tables: params.variant_tables,
            mob_maps: self.mob_maps(),
            section_writer: None,
            trading_players: params.trading_players,
            professions: self.stations().professions.as_ref(),
            loop_context: &self.loop_context,
            world: &lp.common.lv.world,
            chunk_cursor: None,
            registry: self.pack.assets.registry,
            facts: self.res.facts(),
            fluid_tables: &self.motion.fluids,
            attributes: self.motion.attributes(),
            movement: &self.motion.blocks,
            collision: self.collision,
            suffocation: self.level_suffocation(),
            data: self.res.mob_data(),
            controlling_player_movement: None,
            nearest_player,
            player: params.player,
            player_identity: params.player_identity,
            player_selection: None,
            others,
            live_mobs: None,
            dragon: self.dragon_target(lp),
            armor_stands: params.armor_stands,
            leash_boats: params.leash_boats,
            others_grid: None,
            others_index: None,
            passenger_objects: &[],
            rides: params.rides,
            others_villagers: None,
            others_solid: None,
            daylight: !dimension_type.has_fixed_time && sky_darken < 4,
            monsters_burn,
            env,
            game_time: self.level_data.game_time,
            day_time: self.day_time(&lp.common.lv),
            raining,
            thundering,
            level: self.level_key(&lp.common),
            block_tags: &self.items().block_tags,
            block_tag_flags: self.items().block_tag_flags.bits(),
            landing: &self.motion.landing,
            biomes: world_biomes!(self),
            mob_griefing: self
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING),
            universal_anger: self
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::UNIVERSAL_ANGER),
            mob_drops: self
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::MOB_DROPS),
            pvp: self
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::PVP),
            max_entity_cramming: self
                .ui
                .rules
                .int_at(sunrise_game_data::gamerules::vanilla::MAX_ENTITY_CRAMMING),
            dimension_type,
            world_seed: self.level.seed,
            sea_level: lp.common.lv.dim().sea_level(),
            teams: params.teams,
            items: Some(self.items()),
            tags: self
                .side_world_tables()
                .map(|tables| &**tables.tag_generation()),
            lid_openers: params.lid_openers,
            mod_effects: params.mod_effects,
            mob_hooks: params.mob_hooks,
            goal_host: params.goal_host,
            asks_animal_tame: params.asks_animal_tame,
            asks_living_destroy_block: params.asks_living_destroy_block,
            asks_baby_spawn: params.asks_baby_spawn,
            who_lookup: params.who_lookup,
            border: Some(lp.common.lv.border.geometry()),
            difficulty: params.difficulty,
        }
    }

    /// `Level.getEntity`: revenge goals must resolve the dragon too.
    fn dragon_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
    ) -> Option<(u32, sunrise_sim::mobs::TargetInfo)> {
        let d = lp
            .common
            .lv
            .bodies
            .dragons
            .iter()
            .next()
            .map(|(_, d)| d)
            .filter(|d| d.alive())?;
        let p = d.position;
        let bounds = Aabb::new(
            Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
            Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
        );
        Some((
            d.id,
            sunrise_sim::mobs::TargetInfo {
                position: p,
                eye_y: p.y + 6.8,
                bounds,
                hitbox: bounds,
                alive: true,
                can_be_seen_as_enemy: true,
                is_player: false,
                creative: false,
                passenger: false,
            },
        ))
    }
}
impl<'__sg, T: crate::game::SideGame<'__sg>> WorldViewExt<'__sg> for T {}

use crate::game::tables::GameItems as _;

use crate::game::tables::WorldTablesExt as _;

use crate::game::weather::WeatherGameExt as _;

use crate::game::side_ops::tables::TablesSideGameExt as _;

use crate::game::end_common::EndGameExt as _;

use crate::game::side_ops::world::SideOps as _;
