//! Pillager patrols (`PatrolSpawner`), the raid omen, and raids (`Raids`):
//! their waves, boss bar, victory and the raiders' bookkeeping. The rules are
//! `sunrise_client::patrol` and `sunrise_client::raid`; this is the game's
//! side of them.
use super::Dim;
use super::spawner::{open_level_random, settle_level_random};
use std::collections::HashSet;
use sunrise_core::nbt::Tag;
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_gameplay::village_siege::{SiegeLevel, VillageSiege};
use sunrise_gameplay_common::game::CommonLevel;
use sunrise_level::{
    effects::{EffectInstance, OmenTick, TickingEffect},
    fast_hash::{FxHashMap, FxHashSet},
    random_source,
};
use sunrise_sim::mobs::villager as mobs_villager;
use sunrise_sim::store::{base::EntityBase, key::EntityKey};
use sunrise_sim::{
    lan::playerdata::ints_uuid,
    mobs::{
        Mob, MobRead, MobSyncedRef, Species, mob_read, mob_synced_ref, raider,
        spawn_rules::{self, SpawnLevel},
        spawn_selection::{Heightmap, NaturalLevel},
    },
    patrol::{GameplayAttributes, Member, PatrolLevel, PatrolSpawner},
    raid::{self, Action, BarName, RaidLevel, RaidPlayer, RaiderInfo, RaiderType, Raids, Spawn},
};

/// `Raid.joinRaid` on a raider not yet admitted: its raid, wave and `setOnGround(true)`, so the first save and network image carry them.
pub(in crate::game::server_side) fn join_raid_before_admission(
    mob: &mut crate::game::server_side::natural_spawning::NewMob,
    raid_id: i32,
    wave: i32,
) {
    let s = raider::state_mut(&mut mob.mob);
    s.raid_id = Some(raid_id);
    s.wave = wave;
    s.can_join_raid = true;
    s.ticks_outside_raid = 0;
    s.active_raid = true;
    s.registered = true;
    mob.base
        .flags
        .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
}

/// Per-level raid state exchanged on level swap (`ServerLevel.getRaids`).
#[derive(Default)]
pub struct RaidLevelState {
    /// The raids of the dimension the player is in, and that dimension.
    pub raids: Raids,
    pub(in crate::game) loaded: Option<Dim>,
    /// Raids read before their first raid tick, whose randoms that tick seeds
    /// (their ids and positions in the file).
    pub(in crate::game) unseeded: Option<Vec<(i32, usize)>>,
    /// The last raider hurt each raid's bar has seen (`Raider.hurtServer`).
    pub(in crate::game) bar_hurts: FxHashMap<i32, u64>, // LOOKUP
    /// Beds near each raid's centre, rescanned now and then (`HOME` points
    /// of interest for `RaiderMoveThroughVillageGoal`).
    pub(in crate::game) homes: FxHashMap<i32, (i64, std::sync::Arc<Vec<[i32; 3]>>)>, // LOOKUP
}

impl RaidLevelState {
    pub fn raids(&self, dimension: &str) -> Option<&Raids> {
        self.loaded
            .filter(|dim| dim.id() == dimension)
            .map(|_| &self.raids)
    }
    pub fn raids_mut(&mut self, dimension: &str) -> Option<&mut Raids> {
        self.loaded
            .filter(|dim| dim.id() == dimension)
            .map(|_| &mut self.raids)
    }
}

/// Patrol and raid state owned by the game.
pub struct Raiding {
    pub(in crate::game) patrol: PatrolSpawner,
    pub siege: VillageSiege,
    /// `ServerPlayer.raidOmenPosition`, loaded on first use.
    pub(in crate::game) omen_position: Option<[i32; 3]>,
    pub(in crate::game) omen_loaded: bool,
}

impl Raiding {
    /// A state and the level half that used to sit between its `siege` and `omen_position`,
    /// built in that order: their hash maps draw thread-local RandomStates.
    pub fn with_level() -> (Self, RaidLevelState) {
        let patrol = Default::default();
        let siege = Default::default();
        let level = RaidLevelState::default();
        (
            Self {
                patrol,
                siege,
                omen_position: Default::default(),
                omen_loaded: Default::default(),
            },
            level,
        )
    }
}

/// A level's living raid members with their bases and synced slots, in mob-column order.
pub(in crate::game::server_side) fn members(
    lv: &CommonLevel,
    id: i32,
) -> impl Iterator<Item = MobRead<'_>> {
    lv.bodies.mobs.iter().filter_map(move |(key, _)| {
        lv.store.base(key).filter(|b| !b.is_removed())?;
        let r = mob_read(&lv.bodies.mobs, &lv.store, key)?;
        (r.synced.alive() && raider::state(r.mob).is_some_and(|s| s.raid_id == Some(id)))
            .then_some(r)
    })
}

#[allow(unused_imports)]
pub(in crate::game) use sunrise_gameplay::custom_spawner::{section, sections_to_village};

/// The level as a raid sees it, with this tick's village data.
pub struct Lvl<'a, 'g> {
    pub game: &'a crate::game::ServerGame<'g>,
    pub difficulty: i32,
    pub centers: &'a HashSet<(i32, i32, i32)>,
    pub lp: &'a crate::game::server_side::ServerTurn,
}
impl RaidLevel for Lvl<'_, '_> {
    fn difficulty(&self) -> i32 {
        self.difficulty
    }
    fn has_chunk_at(&self, p: [i32; 3]) -> bool {
        self.lp
            .common
            .lv
            .world
            .chunks
            .contains_key(&(p[0] >> 4, p[2] >> 4))
    }
    fn has_chunks_at(&self, x0: i32, z0: i32, x1: i32, z1: i32) -> bool {
        (x0 >> 4..=x1 >> 4).all(|cx| {
            (z0 >> 4..=z1 >> 4).all(|cz| self.lp.common.lv.world.chunks.contains_key(&(cx, cz)))
        })
    }
    fn sections_to_village(&self, p: [i32; 3]) -> i32 {
        sections_to_village(self.centers, section(p))
    }
    fn surface_height(&self, x: i32, z: i32) -> i32 {
        self.game.surface_height(self.lp, x, z)
    }
    /// `ServerLevel.isPositionEntityTicking`: a loaded chunk whose entities
    /// tick (`canPositionTick`) in entity ticking range, not merely loaded.
    fn is_position_entity_ticking(&self, p: [i32; 3]) -> bool {
        self.has_chunk_at(p)
            && self
                .lp
                .lv
                .chunk_ticking
                .tickets
                .levels()
                .entity_ticking_at(p[0], p[2])
    }
    fn ravager_can_spawn(&self, [x, y, z]: [i32; 3]) -> bool {
        let g = self.game;
        let view = crate::game::server_side::ServerAtRef { g, lp: self.lp };
        let w = view.mob_world_base(&[]);
        spawn_rules::is_spawn_position_ok("minecraft:ravager", Species::Ravager, &w, x, y, z)
            || w.block_name(x, y - 1, z) == "minecraft:snow"
                && g.res.facts().is_air(self.lp.common.lv.world.block(x, y, z))
    }
    fn players(&self) -> Vec<RaidPlayer> {
        // The players of the level in place: a server has none of its own.
        self.game
            .level_players_iter(self.lp)
            .map(|p| RaidPlayer {
                uuid: p.uuid,
                position: [p.position.x, p.position.y, p.position.z],
                block: block_of(p.position),
                alive: p.alive,
            })
            .collect()
    }
}

/// The game level as the patrol spawner reads it.
pub(in crate::game) struct PatrolCx<'a, 'g, 'h> {
    pub(in crate::game) level: &'h super::natural_spawning::GameLevel<'a, 'g>,
    pub(in crate::game) centers: HashSet<(i32, i32, i32)>,
    pub(in crate::game) can_spawn: &'h dyn Fn(&crate::game::ServerGame<'_>, [i32; 3]) -> bool,
    pub lp: &'h crate::game::server_side::ServerTurn,
}
impl SpawnLevel for PatrolCx<'_, '_, '_> {
    #[inline]
    fn within_world_border(&self, x: i32, z: i32) -> bool {
        self.level.within_world_border(x, z)
    }
    #[inline]
    fn state(&self, x: i32, y: i32, z: i32) -> sunrise_world::registry::BlockStateId {
        self.level.state(x, y, z)
    }
    #[inline]
    fn facts(&self) -> &sunrise_items::blocks::BlockFacts {
        self.level.facts()
    }
    #[inline]
    fn mob_data(&self) -> &sunrise_sim::mobs::data::MobData {
        self.level.mob_data()
    }
    #[inline]
    fn block_tag(&self, tag: &str, block: &str) -> bool {
        self.level.block_tag(tag, block)
    }
    #[inline]
    fn biome_tag(&self, tag: &str, x: i32, y: i32, z: i32) -> bool {
        self.level.biome_tag(tag, x, y, z)
    }
    #[inline]
    fn sky_light(&self, x: i32, y: i32, z: i32) -> i32 {
        self.level.sky_light(x, y, z)
    }
    #[inline]
    fn block_light(&self, x: i32, y: i32, z: i32) -> i32 {
        self.level.block_light(x, y, z)
    }
    #[inline]
    fn sky_darken(&self) -> i32 {
        SpawnLevel::sky_darken(self.level)
    }
    #[inline]
    fn thundering(&self) -> bool {
        self.level.thundering()
    }
    #[inline]
    fn sea_level(&self) -> i32 {
        self.level.sea_level()
    }
    #[inline]
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.level.world_surface(x, z)
    }
    #[inline]
    fn peaceful(&self) -> bool {
        self.level.peaceful()
    }
    #[inline]
    fn dimension_type(&self) -> &sunrise_world::dimension_type::DimensionFacts {
        self.level.dimension_type()
    }
    #[inline]
    fn surface_slime_chance(&self, x: i32, y: i32, z: i32) -> f32 {
        self.level.surface_slime_chance(x, y, z)
    }
    #[inline]
    fn world_seed(&self) -> i64 {
        self.level.world_seed()
    }
    #[inline]
    fn player_near(&self, x: f64, y: f64, z: f64, distance: f64) -> bool {
        self.level.player_near(x, y, z, distance)
    }
}
impl PatrolLevel for PatrolCx<'_, '_, '_> {
    #[inline]
    fn spawn_patrols(&self) -> bool {
        self.level
            .game
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_PATROLS)
    }
    #[inline]
    fn bright_outside(&self) -> bool {
        !self.level.game.dimension_type(self.lp).has_fixed_time
            && WeatherGameExt::sky_darken(self.level.game, self.lp) < 4
    }
    /// `PatrolSpawner.tick` picks from `level.players()`: the local player
    /// and every guest in the level.
    #[inline]
    fn patrol_players(&self) -> Vec<([i32; 3], bool)> {
        self.level
            .players()
            .iter()
            .map(|p| (block_of(p.position), p.spectator))
            .collect()
    }
    #[inline]
    fn sections_to_village(&self, pos: [i32; 3]) -> i32 {
        sections_to_village(&self.centers, section(pos))
    }
    #[inline]
    fn has_chunk(&self, cx: i32, cz: i32) -> bool {
        self.lp.common.lv.world.chunks.contains_key(&(cx, cz))
    }
    #[inline]
    fn can_pillager_patrol_spawn(&self, pos: [i32; 3]) -> bool {
        (self.can_spawn)(self.level.game, pos)
    }
    #[inline]
    fn effective_difficulty(&self, pos: [i32; 3]) -> f32 {
        self.level
            .game
            .local_difficulty(
                &self.lp.common,
                [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
            )
            .effective
    }
    #[inline]
    fn motion_blocking_no_leaves(&self, x: i32, z: i32) -> i32 {
        self.level
            .heightmap(Heightmap::MotionBlockingNoLeaves, x, z)
    }
}

pub(in crate::game::server_side) fn block_of(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}

impl crate::game::ServerGame<'_> {
    /// `Heightmap.Types.WORLD_SURFACE`: the first free block above the
    /// highest non-air one.
    pub(in crate::game::server_side) fn surface_height(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        x: i32,
        z: i32,
    ) -> i32 {
        let top = if lp.common.lv.dim() == Dim::Nether {
            127
        } else {
            319
        };
        (lp.common.lv.world.bottom_y()..=top)
            .rev()
            .find(|&y| {
                !self
                    .common
                    .res
                    .facts()
                    .is_air(lp.common.lv.world.block(x, y, z))
            })
            .map_or(lp.common.lv.world.bottom_y(), |y| y + 1)
    }
    /// Every claimed village point of interest (job sites, beds, bells).
    pub(in crate::game::server_side) fn village_pois(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<[i32; 3]> {
        let mut out: Vec<[i32; 3]> = Vec::new();
        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            if m.species() != Species::Villager
                || !mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
            {
                continue;
            }
            for p in [m.extra.home, m.extra.bed, m.extra.meeting]
                .into_iter()
                .flatten()
            {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }
    pub fn difficulty_id(&self, _lp: &crate::game::server_side::ServerTurn) -> i32 {
        use sunrise_world::food::Difficulty;
        match self.level_data.health_rules.difficulty {
            Difficulty::Peaceful => 0,
            Difficulty::Easy => 1,
            Difficulty::Normal => 2,
            Difficulty::Hard => 3,
        }
    }
    pub(in crate::game::server_side) fn player_block(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<[i32; 3]> {
        lp.common.pl.player.as_ref().map(|p| block_of(p.position))
    }
    /// `dimensions/<dimension>/data/minecraft/raids.dat`: each dimension
    /// keeps its own raids.
    pub(in crate::game::server_side) fn raids_rel(dim: Dim) -> sunrise_sim::save::root::RelPath {
        crate::game::server_side::world_session::dimension_rel(dim.id(), "data/minecraft/raids.dat")
    }
    #[cfg(test)]
    pub(in crate::game::server_side) fn raids_path(&self, dim: Dim) -> std::path::PathBuf {
        self.with_world_dir(|world| world.join(Self::raids_rel(dim).as_str()))
            .expect("a world is open")
    }
    /// The raids of the player's dimension, seeded (the previous dimension's
    /// saved first).
    pub(in crate::game::server_side) fn load_raids(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.read_raids(lp);
        if let Some(order) = lp.lv.raiding.unseeded.take() {
            let seed = random_source::unique_seed();
            lp.lv.raiding.raids.seed_loaded(seed, &order);
        }
    }
    /// Reads the active dimension's raids from its file, saving the previous dimension first.
    pub fn read_raids(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.read_raids_for(lp, lp.common.lv.dim());
    }
    /// Reads `dim`'s raids from its file before startup finishes adopting that dimension.
    pub fn read_raids_for(&mut self, lp: &mut crate::game::server_side::ServerTurn, dim: Dim) {
        if lp.lv.raiding.loaded == Some(dim) {
            return;
        }
        if lp.lv.raiding.loaded.is_some() {
            self.save_raids(lp);
        }
        lp.lv.raiding.loaded = Some(dim);
        lp.lv.raiding.bar_hurts.clear();
        lp.lv.raiding.homes.clear();
        let (raids, order) = match self
            .read_world_dat(&Self::raids_rel(dim))
            .and_then(|tag| tag.get("data").cloned())
        {
            Some(data) => Raids::from_nbt_unseeded(&data),
            None => (Raids::default(), Vec::new()),
        };
        lp.lv.raiding.raids = raids;
        lp.lv.raiding.unseeded = Some(order);
    }
    /// `Raids` as its dimension's `raids.dat`, when it changed.
    pub fn save_raids(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(dim) = lp.lv.raiding.loaded else {
            return;
        };
        if !lp.lv.raiding.raids.dirty || !self.common.is_logical_server() {
            return;
        }
        let tag = sunrise_core::nbt::Tag::compound([
            ("data", lp.lv.raiding.raids.to_nbt()),
            (
                "DataVersion",
                sunrise_core::nbt::Tag::Int(sunrise_world::DATA_VERSION),
            ),
        ]);
        if self.write_world_dat(&Self::raids_rel(dim), tag).is_ok() {
            lp.lv.raiding.raids.dirty = false;
        }
        self.save_raid_omen_position();
    }
    /// `ServerPlayer.raidOmenPosition` from the player data.
    pub(in crate::game::server_side) fn load_raid_omen_position(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if self.server.raiding.0.omen_loaded {
            return;
        }
        self.server.raiding.0.omen_loaded = true;
        use sunrise_sim::lan::PlayerProgress as _;
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let owner_extra = self
            .server
            .lan
            .as_ref()
            .and_then(|host| {
                let uuid = host.owner.as_ref()?.uuid;
                host.hub.guests.iter().find(|g| g.uuid == uuid)
            })
            .and_then(|g| players.progress_view(g.player))
            .map(|p| &p.data.persistent)
            .unwrap_or(&lp.pl.data.persistent);
        let tag = owner_extra
            .as_ref()
            .and_then(|p| p.get("raid_omen_position"))
            .or_else(|| {
                self.common
                    .level
                    .player_extra
                    .as_ref()
                    .and_then(|p| p.get("raid_omen_position"))
            });
        self.server.raiding.0.omen_position = match tag {
            Some(sunrise_core::nbt::Tag::IntArray(v)) if v.len() == 3 => Some([v[0], v[1], v[2]]),
            _ => None,
        };
    }
    /// Writes `raid_omen_position` into the player data being saved.
    pub(in crate::game::server_side) fn save_raid_omen_position(&mut self) {
        if !self.server.raiding.0.omen_loaded {
            return;
        }
        let extra = self
            .common
            .level
            .player_extra
            .get_or_insert_with(|| sunrise_core::nbt::Tag::Compound(Default::default()));
        if let sunrise_core::nbt::Tag::Compound(map) = extra {
            match self.server.raiding.0.omen_position {
                Some(p) => {
                    map.insert(
                        "raid_omen_position".into(),
                        sunrise_core::nbt::Tag::IntArray(p.to_vec()),
                    );
                }
                None => {
                    map.remove(&"raid_omen_position".into());
                }
            }
        }
    }
    /// The world's attributes (`WorldTables::gameplay`); a game with no world has none.
    pub(in crate::game::server_side) fn gameplay_attributes(
        &self,
    ) -> std::sync::Arc<GameplayAttributes> {
        self.server
            .world_tables
            .0
            .as_ref()
            .map(|tables| tables.gameplay.clone())
            .unwrap_or_default()
    }
    /// A boolean gameplay attribute at a position (dimension, biome, then
    /// the timelines at the overworld clock).
    pub(in crate::game::server_side) fn gameplay_attribute(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: &str,
        at: [i32; 3],
    ) -> bool {
        let attributes = self.gameplay_attributes();
        let biome = lp
            .common
            .lv
            .world
            .noise_biome(at[0], at[1], at[2])
            .map(|id| self.common.res.biomes().get(id).name.as_str())
            .unwrap_or_default();
        attributes.value(
            key,
            &self.dimension_type(lp).id,
            biome,
            self.day_time(&lp.common.lv),
        )
    }

    /// `BadOmenMobEffect` and `RaidOmenMobEffect.applyEffectTick` for the
    /// player's effect tick: Bad Omen inside a village becomes Raid Omen,
    /// whose last tick starts or extends a raid where it began.
    pub(in crate::game) fn omen_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        e: TickingEffect,
    ) -> OmenTick {
        if self.common.spectator(&lp.common) || lp.common.pl.player.is_none() {
            return OmenTick::Continue;
        }
        let Some(pos) = self.player_block(lp) else {
            return OmenTick::Continue;
        };
        self.load_raids(lp);
        self.load_raid_omen_position(lp);
        match e.id {
            "bad_omen" => {
                if self.difficulty_id(lp) != 0
                    && sections_to_village(&self.village_centers(lp), section(pos)) <= 1
                    && lp
                        .lv
                        .raiding
                        .raids
                        .nearby(pos)
                        .is_none_or(|(_, r)| r.omen_level < raid::MAX_OMEN_LEVEL)
                {
                    self.server.raiding.0.omen_position = Some(pos);
                    return OmenTick::Add(EffectInstance::new("raid_omen", 600, e.amplifier));
                }
                OmenTick::Continue
            }
            "raid_omen" => match self.server.raiding.0.omen_position.take() {
                Some(at) => {
                    self.create_or_extend_raid(lp, at, Some(e.amplifier));
                    OmenTick::Remove
                }
                None => OmenTick::Continue,
            },
            _ => OmenTick::Continue,
        }
    }
    /// `Raids.createOrExtendRaid`: not for spectators, with the `raids` rule
    /// and where raids may start; the raid centres on the occupied village
    /// points of interest within 64 blocks.
    pub fn create_or_extend_raid(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [i32; 3],
        amplifier: Option<i32>,
    ) -> Option<i32> {
        if self.common.spectator(&lp.common)
            || !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::RAIDS)
            || !self.gameplay_attribute(lp, sunrise_sim::patrol::CAN_START_RAID, at)
        {
            return None;
        }
        self.load_raids(lp);
        let center = raid::raid_center(at, &self.village_pois(lp));
        // The new raid's own random: `RandomSource.create()`, not the level's.
        let seed = random_source::unique_seed();
        let difficulty = self.difficulty_id(lp);
        let (id, triggered) = lp
            .lv
            .raiding
            .raids
            .create_or_extend(center, difficulty, amplifier, seed);
        if triggered {
            self.award_custom_stat(lp, "raid_trigger", 1);
            self.trigger_player(lp, "minecraft:voluntary_exile");
            if let Some(level) = self.level(lp, lp.common.lv.dim().id()) {
                self.native_raid_state_change(
                    lp,
                    mod_api::RaidRef::new(level, id),
                    center,
                    "triggered",
                );
            }
        }
        Some(id)
    }
    /// The raids of the level in place, once they are read (`read_raids`).
    pub(in crate::game::server_side) fn raids_in_place<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> Option<&'a Raids> {
        lp.lv.raiding.raids(lp.common.lv.dim().id())
    }
    /// `ServerLevel.getRaidAt`.
    pub(in crate::game::server_side) fn raiding_nearby(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: [i32; 3],
    ) -> Option<i32> {
        lp.lv.raiding.raids.nearby(at).map(|(id, _)| id)
    }
    /// `/raid start`: a raid in the local village at the given omen level.
    pub fn raid_command_create(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [i32; 3],
        omen_level: i32,
    ) -> bool {
        self.load_raids(lp);
        let Some(id) = self.create_or_extend_raid(lp, at, None) else {
            return false;
        };
        if let Some(r) = lp.lv.raiding.raids.get_mut(id) {
            r.omen_level = omen_level;
        }
        lp.lv.raiding.raids.dirty = true;
        true
    }
    pub fn raid_command_stop(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: i32) {
        if let Some(center) = lp.lv.raiding.raids.stop(id)
            && let Some(level) = self.level(lp, lp.common.lv.dim().id())
        {
            self.native_raid_state_change(lp, mod_api::RaidRef::new(level, id), center, "stopped");
        }
    }
    pub(in crate::game::server_side) fn raid_set_omen(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
        level: i32,
    ) -> i32 {
        lp.lv.raiding.raids.set_omen_level(id, level).unwrap_or(0)
    }
    pub(in crate::game::server_side) fn raid_glow(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
    ) {
        let lv = &lp.common.lv;
        let targets: Vec<u32> = lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let base = lv.store.base(key)?;
                raider::state(m)
                    .is_some_and(|s| s.raid_id == Some(id))
                    .then(|| base.id.get())
            })
            .collect();
        for mob_id in targets {
            self.add_mob_effect(
                lp,
                mob_id,
                sunrise_level::effects::EffectInstance::new("glowing", 1000, 1),
                None,
            );
        }
    }
    /// The `/raid check` summary line.
    pub(in crate::game::server_side) fn raid_status_text(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: i32,
    ) -> String {
        let Some(r) = lp.lv.raiding.raids.get(id) else {
            return String::new();
        };
        let members: Vec<_> = self.raid_members(lp, id).collect();
        let health: f32 = members.iter().fold(0.0, |a, r| a + r.synced.health());
        // Java's string concatenation of the floats: `20.0`, not `20`.
        format!(
            "Num groups spawned: {} Raid omen level: {} Num mobs: {} Raid health: {} / {}",
            r.groups_spawned,
            r.omen_level,
            members.len(),
            sunrise_core::java_number::float_to_string(health),
            sunrise_core::java_number::float_to_string(r.total_health)
        )
    }
    /// A raid's members (`groupRaiderMap`): the living raiders it counts.
    pub fn raid_members<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        id: i32,
    ) -> impl Iterator<Item = MobRead<'a>> {
        members(&lp.common.lv, id)
    }
    /// `getHealthOfLivingRaiders`, leaving out one raider.
    pub(in crate::game::server_side) fn remaining_raider_health(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: i32,
        except: Option<u32>,
    ) -> f32 {
        self.raid_members(lp, id)
            .filter(|r| Some(r.base.id.get()) != except)
            .fold(0.0, |a, r| a + r.synced.health())
    }
    /// The bar update the last hurt raider of a raid asked for
    /// (`Raider.hurtServer` runs `updateBossbar` before the damage).
    pub(in crate::game::server_side) fn flush_raid_bar(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
    ) {
        let seen = lp.lv.raiding.bar_hurts.get(&id).copied().unwrap_or(0);
        let last = self
            .raid_members(lp, id)
            .filter_map(|r| {
                raider::state(r.mob).map(|s| (s.hurt_seq, r.base.id.get(), s.pre_hurt_health))
            })
            .filter(|h| h.0 > seen)
            .max_by_key(|h| h.0);
        let Some((seq, mob, before)) = last else {
            return;
        };
        let living = self.remaining_raider_health(lp, id, Some(mob)) + before;
        if let Some(r) = lp.lv.raiding.raids.get_mut(id) {
            r.update_bossbar(living);
        }
        lp.lv.raiding.bar_hurts.insert(id, seq);
    }

    /// The members of every raid, for `Raids.tick`.
    pub(in crate::game::server_side) fn raider_infos(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> FxHashMap<i32, Vec<RaiderInfo>> {
        let mut out: FxHashMap<i32, Vec<RaiderInfo>> = FxHashMap::default(); // LOOKUP
        let lv = &lp.common.lv;
        for (key, m) in lv.bodies.mobs.iter() {
            let Some(base) = lv.store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            let Some(synced) = mob_synced_ref(&lv.store, key).filter(|s| s.alive()) else {
                continue;
            };
            let Some(s) = raider::state(m) else { continue };
            let Some(id) = s.raid_id else { continue };
            let position = block_of(base.position());
            out.entry(id).or_default().push(RaiderInfo {
                id: base.id.get(),
                wave: s.wave,
                health: synced.health(),
                position,
                tick_count: base.tick_count as i32,
                no_action_time: m.ai.no_action_time,
                ticks_outside: s.ticks_outside_raid,
                removed: false,
                other_dimension: false,
                in_level: true,
                patrol_leader: s.patrol_leader,
            });
        }
        out
    }
    /// Raiders loaded with a `RaidId` join their raid
    /// (`readAdditionalSaveData`: `addWaveMob` without counting health, and
    /// the wave's leader).
    pub(in crate::game::server_side) fn register_loaded_raiders(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let lv = &lp.common.lv;
        let pending: Vec<(EntityKey, u32, i32, i32, f32, bool)> = lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let base = lv.store.base(key).filter(|b| !b.is_removed())?;
                let synced = mob_synced_ref(&lv.store, key)?;
                let s = raider::state(m).filter(|_| synced.alive())?;
                (!s.registered).then_some(())?;
                Some((
                    key,
                    base.id.get(),
                    s.raid_id?,
                    s.wave,
                    synced.health(),
                    s.patrol_leader,
                ))
            })
            .collect();
        for (key, mob, id, wave, health, leader) in pending {
            let living = self.remaining_raider_health(lp, id, None);
            let known = match lp.lv.raiding.raids.get_mut(id) {
                Some(r) => {
                    r.add_wave_mob(health, false, living);
                    if leader {
                        r.set_leader(wave, mob);
                    }
                    lp.lv.raiding.raids.dirty = true;
                    true
                }
                None => false,
            };
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                let s = raider::state_mut(m);
                s.registered = true;
                if !known {
                    s.raid_id = None;
                }
            }
        }
    }
    /// `ServerLevel.tick` for the raids and their raiders.
    pub fn tick_raids(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if !self.common.is_logical_server() {
            return;
        }
        self.load_raids(lp);
        self.register_loaded_raiders(lp);
        for id in lp.lv.raiding.raids.ids() {
            self.flush_raid_bar(lp, id);
        }
        let centers = self.village_centers(lp);
        let infos = self.raider_infos(lp);
        let old_states: Vec<_> = lp
            .lv
            .raiding
            .raids
            .ids()
            .into_iter()
            .filter_map(|id| {
                lp.lv
                    .raiding
                    .raids
                    .get(id)
                    .map(|r| (id, (r.status, r.center)))
            })
            .collect();
        let mut raids = std::mem::replace(
            &mut lp.lv.raiding.raids,
            sunrise_sim::raid::Raids::empty_placeholder(),
        );
        let actions = {
            let lvl = Lvl {
                game: self,
                difficulty: self.difficulty_id(lp),
                centers: &centers,
                lp: &*lp,
            };
            let members = |id: i32| infos.get(&id).cloned().unwrap_or_default();
            raids.tick(
                &lvl,
                self.common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::RAIDS),
                &members,
            )
        };
        lp.lv.raiding.raids = raids;
        for (id, (old, _)) in old_states {
            if let Some(r) = lp.lv.raiding.raids.get(id)
                && r.status != old
                && let Some(level) = self.level(lp, lp.common.lv.dim().id())
            {
                self.native_raid_state_change(
                    lp,
                    mod_api::RaidRef::new(level, id),
                    r.center,
                    r.status.name(),
                );
            }
        }
        for (id, action) in actions {
            self.apply_raid_action(lp, id, action);
        }
        self.sync_raiders(lp, &centers);
        let infos = self.raider_infos(lp);
        self.sync_villager_raids(lp, &infos);
    }
    pub fn apply_raid_action(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
        action: Action,
    ) {
        match action {
            Action::Spawn { pos, wave, spawns } => self.spawn_wave(lp, id, pos, wave, &spawns),
            Action::Horn { pos, seed } => self.raid_horn(lp, id, pos, seed),
            Action::Remove { id: mob } => {
                if let Some(m) = self.mob_object_mut(lp, mob) {
                    let s = raider::state_mut(m);
                    s.raid_id = None;
                    s.active_raid = false;
                }
            }
            Action::SetOutside { id: mob, ticks } => {
                if let Some(m) = self.mob_object_mut(lp, mob) {
                    raider::state_mut(m).ticks_outside_raid = ticks;
                }
            }
            Action::Victory { heroes, amplifier } => {
                self.for_each_raid_hero(lp, &heroes, |g, lp| {
                    let mut effect =
                        EffectInstance::new("hero_of_the_village", raid::HERO_DURATION, amplifier);
                    effect.visible = false;
                    g.add_player_effect(lp, effect);
                    g.award_custom_stat(lp, "raid_win", 1);
                    g.trigger_player(lp, "minecraft:hero_of_the_village");
                })
            }
        }
    }

    /// Raid.tick resolves and rewards each living hero in the set's traversal
    /// order, not in the level's player order.
    pub(in crate::game::server_side) fn for_each_raid_hero(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        heroes: &[[i32; 4]],
        mut reward: impl FnMut(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) {
        for &hero in heroes {
            let uuid = ints_uuid(hero);
            let acting_uuid = self
                .server
                .players
                .actor_uuid()
                .or_else(|| self.common.level.player_uuid.map(ints_uuid));
            if let Some(p) = lp.common.pl.player.as_ref()
                && acting_uuid == Some(uuid)
            {
                if !self.server.players.actor_fake()
                    && !self.common.spectator(&lp.common)
                    && !p.health.dead_or_dying()
                {
                    reward(self, lp);
                }
                continue;
            }
            let hero_guest = {
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                self.server.lan.as_ref().and_then(|host| {
                    let level = lp.lv.hub_level();
                    host.hub.guests.iter().enumerate().find_map(|(i, g)| {
                        let g = sunrise_sim::lan::GuestRead::of(g, &players)?;
                        (g.uuid == uuid
                            && host.hub.here(level, &g)
                            && g.loaded
                            && !g.body.death.dead
                            && g.body.body.health() > 0.0
                            && !g.spectator())
                        .then_some((i, g.conn))
                    })
                })
            };
            if let Some((i, conn)) = hero_guest {
                let _ = self.as_player_at(lp, i, conn, &mut reward);
            }
        }
    }
    /// `Raid.playSound`: the horn, 13 blocks from each player toward the wave,
    /// for everyone within 64 blocks or in the raid. One seed for every packet
    /// (`SoundSource.NEUTRAL`, volume 64, pitch 1).
    pub(in crate::game::server_side) fn raid_horn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
        pos: [i32; 3],
        seed: i64,
    ) {
        let in_raid = lp.lv.raiding.raids.get(id).is_some_and(|r| r.bar.player);
        let (rx, rz) = (f64::from(pos[0]) + 0.5, f64::from(pos[2]) + 0.5);
        // The raid tracks one participant (`bar.player`): the first player in
        // the level. Everyone else is heard by distance alone.
        let local_first = lp.common.pl.player.is_some();
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let dim = lp.common.lv.dim().id();
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let spotted: Vec<(u32, [f64; 3], bool)> = host
            .hub
            .guests
            .iter()
            .filter_map(|g| {
                let g = sunrise_sim::lan::GuestRead::of(g, &players)?;
                Some((g.conn, g.position(), g.placed && g.dimension == dim))
            })
            .collect();
        let neutral = sunrise_level::sim_settings::SOUND_SOURCES
            .iter()
            .position(|s| *s == "neutral")
            .unwrap_or(0) as i32;
        let mut first_guest = !local_first;
        for (conn, position, here) in spotted {
            if !here {
                continue;
            }
            let participating = std::mem::replace(&mut first_guest, false) && in_raid;
            let Some(at) = raid::horn_at(position, rx, rz, participating) else {
                continue;
            };
            let packet =
                host.hub
                    .sound_packet("minecraft:event.raid.horn", at, 64.0, 1.0, neutral, seed);
            host.hub.send_to(conn, &packet);
        }
    }
    /// `Raid.spawnGroup`: a wave of raiders at `pos`, the leader wearing the
    /// banner, ravagers carrying their riders.
    pub(in crate::game::server_side) fn spawn_wave(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        raid_id: i32,
        pos: [i32; 3],
        wave: i32,
        spawns: &[Spawn],
    ) {
        let odds = lp
            .lv
            .raiding
            .raids
            .get(raid_id)
            .map_or(0.0, raid::Raid::enchant_odds);
        for sp in spawns {
            let Some(id) = self.spawn_raider(lp, sp.kind, pos, raid_id, wave, sp.leader, odds)
            else {
                continue;
            };
            if sp.leader
                && let Some(r) = lp.lv.raiding.raids.get_mut(raid_id)
            {
                r.set_leader(wave, id);
            }
            if let Some(kind) = sp.rider
                && let Some(rider) = self.spawn_raider(lp, kind, pos, raid_id, wave, false, odds)
            {
                self.mount_mob(lp, rider, id);
            }
        }
        self.native_raid_spawn_wave(lp, raid_id, pos, wave, spawns.len());
    }
    /// `Raid.joinRaid` for a new raider: placed at the block's centre one above, finalized for an event, joined and grounded before admission, its raid buffs applied, then added (`addFreshEntityWithPassengers`).
    pub(in crate::game::server_side) fn spawn_raider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: RaiderType,
        pos: [i32; 3],
        raid_id: i32,
        wave: i32,
        leader: bool,
        odds: f32,
    ) -> Option<u32> {
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 1.0,
            f64::from(pos[2]) + 0.5,
        ];
        let mut mob =
            self.create_event_mob(lp, kind.entity(), at, leader, raider::Reason::Event)?;
        join_raid_before_admission(&mut mob, raid_id, wave);
        let joined = self.insert_spawned_mob(lp, mob)?;
        self.apply_raid_buffs(lp, joined.id, kind, wave, odds);
        self.lan_add_joined_batch(lp, &joined.keys);
        Some(joined.id)
    }
    /// `EntityType.create` then `finalizeSpawn` for a patrol or a raid, then admission.
    pub(in crate::game::server_side) fn spawn_event_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        leader: bool,
        reason: raider::Reason,
    ) -> Option<u32> {
        let mob = self.create_event_mob(lp, kind, at, leader, reason)?;
        let joined = self.insert_spawned_mob(lp, mob)?;
        self.lan_add_joined_batch(lp, &joined.keys);
        Some(joined.id)
    }
    /// `EntityType.create` then `finalizeSpawn` for a patrol or a raid, not yet admitted: default rotation, and a leader set before finalizing wears the banner.
    pub(in crate::game::server_side) fn create_event_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        leader: bool,
        reason: raider::Reason,
    ) -> Option<crate::game::server_side::natural_spawning::NewMob> {
        let mut mob = self.create_mob_reason(
            lp,
            kind,
            at,
            false,
            sunrise_gameplay_common::game::creatures::SpawnSite::Raw,
            Some(0.0),
        )?;
        let id = mob.base.id.get();
        if leader {
            raider::set_patrol_leader(&mut mob.mob, true);
            if reason == raider::Reason::Patrol {
                // findPatrolTarget runs before placement: the target is around the world origin.
                raider::find_patrol_target_from(&mut mob.mob, [0, 0, 0]);
            }
        }
        let spawn_reason = if reason == raider::Reason::Patrol {
            sunrise_sim::mobs::spawn_rules::Reason::Patrol
        } else {
            sunrise_sim::mobs::spawn_rules::Reason::Event
        };
        if !self.finalize_with(lp, &mut mob, spawn_reason, None) {
            return self.discard_unjoined_mob(lp, id);
        }
        Some(mob)
    }

    /// Per-tick raid bookkeeping of every raider (and the ravagers they
    /// ride): the raid's state for the goals, joining and recruiting,
    /// the banner of a fallen captain, idle time.
    pub(in crate::game::server_side) fn sync_raiders(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        centers: &HashSet<(i32, i32, i32)>,
    ) {
        let now = self.level_data.game_time;
        let lv = &lp.common.lv;
        let golems: FxHashSet<u32> = lv // LOOKUP
            .bodies
            .mobs
            .iter()
            .filter(|(_, m)| m.species() == Species::IronGolem)
            .filter_map(|(key, _)| lv.store.base(key).map(|b| b.id.get()))
            .collect();
        // Living leaders and carried riders.
        let mut leaders: FxHashSet<(i32, i32)> = FxHashSet::default(); // LOOKUP
        let mut ridden: FxHashSet<u32> = FxHashSet::default(); // LOOKUP
        let mut positions: Vec<(EntityKey, u32, Vec3, bool)> = Vec::new();
        let rides = self.mob_rides(lp);
        for (key, m) in lv.bodies.mobs.iter() {
            let Some(s) = raider::state(m) else { continue };
            let Some(base) = lv.store.base(key) else {
                continue;
            };
            if !mob_synced_ref(&lv.store, key).is_some_and(|s| s.alive()) {
                continue;
            }
            if let (Some(id), true) = (s.raid_id, s.patrol_leader) {
                leaders.insert((id, s.wave));
            }
            if let Some(v) = sunrise_sim::mobs::MobRides::vehicle(&rides, base.id.get()) {
                ridden.insert(v);
            }
            positions.push((key, base.id.get(), base.position(), s.active_raid));
        }
        let banners: Vec<(EntityKey, u32, Vec3)> = lv
            .bodies
            .items
            .iter()
            .filter(|(_, e)| {
                &*e.stack.item == raider::BANNER
                    && e.stack.data().is_some_and(|d| d.ominous_banner)
                    && e.pickup_delay == 0
            })
            .filter_map(|(key, _)| {
                let base = lv.store.base(key)?;
                Some((key, base.id.get(), base.position()))
            })
            .collect();
        let mut taken: Vec<EntityKey> = Vec::new();
        let mut collectors: Vec<(EntityKey, u32)> = Vec::new();
        let mut recruit: Vec<(i32, Vec3)> = Vec::new();
        let mut joins: Vec<(u32, i32, f32)> = Vec::new();
        let mut new_leaders: Vec<(i32, i32, u32)> = Vec::new();
        let homes = self.raid_homes(lp);
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            let Some(base) = lp.common.lv.store.base(key) else {
                continue;
            };
            let (mob_id, position) = (base.id.get(), base.position());
            let Some(synced) = mob_synced_ref(&lp.common.lv.store, key) else {
                continue;
            };
            let (alive, health) = (synced.alive(), synced.health());
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            let species = m.species();
            if !raider::is_raider(species) {
                continue;
            }
            let block = block_of(position);
            let in_village = sections_to_village(centers, section(block)) <= 1;
            let has_rider = ridden.contains(&mob_id);
            let target_golem =
                matches!(m.ai.target, Some(sunrise_sim::mobs::Who::Mob(t)) if golems.contains(&t));
            let target_player = m.ai.target == Some(sunrise_sim::mobs::Who::Player);
            let range = m.attrs.follow_range;
            let raids = &mut lp.lv.raiding.raids;
            let wears_banner = m.extra.head_id() == Some(raider::BANNER);
            let s = m.extra.raider.get_or_insert_with(Box::default);
            s.rider = has_rider;
            s.in_village = in_village;
            // Vindicator.customServerAiStep: `ServerLevel.isRaided`.
            s.raided = species == Species::Vindicator && raids.nearby(block).is_some();
            if s.raid_id.is_some_and(|id| raids.get(id).is_none()) {
                s.raid_id = None;
                s.ticks_outside_raid = 0;
            }
            match s.raid_id.and_then(|id| raids.get(id)) {
                Some(r) => {
                    s.active_raid = r.active;
                    s.raid_over = r.is_over();
                    s.raid_loss = r.is_loss();
                    s.raid_center = r.center;
                    s.homes = s.raid_id.and_then(|id| homes.get(&id).cloned());
                }
                None => {
                    s.active_raid = false;
                    s.raid_over = false;
                    s.raid_loss = false;
                    s.homes = None;
                    s.banner_at = None;
                }
            }
            if !alive {
                continue;
            }
            // Raider.aiStep: a raider fighting a player or golem in a raid is
            // never idle. The per-tick growth (+1 serverAiStep, +2
            // Raider.updateNoActionTime) is added by the mob's own step.
            if s.raid_id.is_some() && (target_player || target_golem) {
                m.ai.no_action_time = 0;
            }
            // Raider.aiStep: join the raid the raider stands in.
            if s.raid_id.is_none()
                && s.can_join_raid
                && now % 20 == 0
                && m.ai.no_action_time <= 2400
                && let Some((id, _)) = raids.nearby(block)
            {
                joins.push((mob_id, id, health));
            }
            // PathfindToRaidGoal.tick: recruitNearby, only while the goal runs.
            if std::mem::take(&mut s.recruit_due)
                && s.active_raid
                && let Some(id) = s.raid_id
            {
                recruit.push((id, position));
            }
            // ObtainRaidLeaderBannerGoal.
            s.banner_at = None;
            if let Some(id) = s.raid_id
                && s.active_raid
                && !s.raid_over
                && raider::can_be_leader(species)
                && !wears_banner
                && raids.get(id).is_some_and(|r| r.leader(s.wave).is_none())
                && !leaders.contains(&(id, s.wave))
            {
                let in_reach = |(i, _, p): &&(EntityKey, u32, Vec3)| {
                    !taken.contains(i)
                        && (p.x - position.x).abs() <= range
                        && (p.z - position.z).abs() <= range
                        && (p.y - position.y).abs() <= 8.0
                };
                let by_distance = |a: &&(EntityKey, u32, Vec3), b: &&(EntityKey, u32, Vec3)| {
                    a.2.distance_squared(position)
                        .total_cmp(&b.2.distance_squared(position))
                };
                // The unreachable cache only picks the navigation target;
                // a banner next to the raider is still picked up.
                let near = banners
                    .iter()
                    .filter(in_reach)
                    .filter(|(_, item, _)| {
                        !s.unreachable_banners
                            .iter()
                            .any(|&(b, until)| b == *item && now < until)
                    })
                    .min_by(by_distance);
                let nearest = banners.iter().filter(in_reach).min_by(by_distance);
                let adjacent =
                    nearest.filter(|(_, _, p)| p.distance_squared(position) < 1.414 * 1.414);
                if let Some((i, item, p)) = adjacent.or(near) {
                    s.banner_at = Some([p.x, p.y, p.z]);
                    s.banner_item = *item;
                    if p.distance_squared(position) < 1.414 * 1.414 {
                        // pickUpItem: the banner becomes the wave's leader.
                        taken.push(*i);
                        collectors.push((*i, mob_id));
                        leaders.insert((id, s.wave));
                        new_leaders.push((id, s.wave, mob_id));
                        s.banner_at = None;
                        s.patrol_leader = true;
                        s.patrolling = true;
                        // wear_banner: head id + ominous stack for SetEquipment (#4567).
                        raider::wear_banner(m);
                    }
                }
            }
        }
        for (key, mob) in collectors {
            let Some(item) = lp.common.lv.bodies.items.get(key).cloned() else {
                continue;
            };
            self.server_mob_take_item(lp, key, &item, mob);
        }
        for key in taken {
            self.remove_dropped(lp, key);
        }
        for (id, wave, mob) in new_leaders {
            if let Some(r) = lp.lv.raiding.raids.get_mut(id) {
                r.set_leader(wave, mob);
            }
        }
        // PathfindToRaidGoal.recruitNearby: raiders nearby in no active raid
        // join this one at its current wave.
        for (id, at) in recruit {
            for (mkey, mid, p, active) in &positions {
                if !active
                    && (p.x - at.x).abs() <= 16.0
                    && (p.y - at.y).abs() <= 16.0
                    && (p.z - at.z).abs() <= 16.0
                    && let Some(r) = mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, *mkey)
                    && raider::state(r.mob)
                        .is_some_and(|s| s.can_join_raid && s.raid_id != Some(id))
                    && r.synced.alive()
                    && r.mob.ai.no_action_time <= 2400
                {
                    joins.push((*mid, id, r.synced.health()));
                }
            }
        }
        for (mob, id, health) in joins {
            self.join_raid(lp, mob, id, health);
        }
    }
    /// `Raid.joinRaid` for a raider already in the world: it counts toward
    /// the bar and takes the raid's current wave.
    pub(in crate::game::server_side) fn join_raid(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
        id: i32,
        health: f32,
    ) {
        let Some(wave) = lp.lv.raiding.raids.get(id).map(|r| r.groups_spawned) else {
            return;
        };
        let Some(m) = self.mob_object_mut(lp, mob) else {
            return;
        };
        let s = raider::state_mut(m);
        if s.raid_id == Some(id) {
            return;
        }
        s.raid_id = Some(id);
        s.wave = wave;
        s.can_join_raid = true;
        s.ticks_outside_raid = 0;
        s.registered = true;
        let living = self.remaining_raider_health(lp, id, None);
        if let Some(r) = lp.lv.raiding.raids.get_mut(id) {
            r.add_wave_mob(health, true, living);
        }
        lp.lv.raiding.raids.dirty = true;
    }
    /// Beds within 64 blocks of each raid's centre (the `HOME` points of
    /// interest), rescanned every five seconds.
    pub(in crate::game::server_side) fn raid_homes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> FxHashMap<i32, std::sync::Arc<Vec<[i32; 3]>>> {
        let now = self.level_data.game_time;
        let bed_tag = self.common.res.items().block_tags.get("minecraft:beds");
        let ids: Vec<(i32, [i32; 3])> = lp
            .lv
            .raiding
            .raids
            .map
            .iter()
            .filter(|(_, r)| r.active && !r.is_over() && r.started)
            .map(|(id, r)| (*id, r.center))
            .collect();
        // ORDER-FREE: the predicate is a pure membership test.
        lp.lv
            .raiding
            .homes
            .retain(|id, _| ids.iter().any(|(i, _)| i == id));
        for (id, c) in ids {
            if lp
                .lv
                .raiding
                .homes
                .get(&id)
                .is_some_and(|(at, _)| now - at < 100)
            {
                continue;
            }
            let mut beds = Vec::new();
            let mut known: FxHashMap<u32, bool> = FxHashMap::default(); // LOOKUP
            for y in c[1] - 32..=c[1] + 32 {
                for z in c[2] - 64..=c[2] + 64 {
                    for x in c[0] - 64..=c[0] + 64 {
                        let state = lp.common.lv.world.block(x, y, z);
                        if self.common.res.facts().is_air(state) {
                            continue;
                        }
                        let bed =
                            *known.entry(state.0).or_insert_with(|| {
                                bed_tag.is_some_and(|tag| {
                                    tag.contains(&*self.common.res.facts().get(state).name)
                                }) && self.common.pack.assets.registry.state(state).is_some_and(
                                    |s| {
                                        s.properties.get("part").map(String::as_str) == Some("head")
                                    },
                                )
                            });
                        if bed {
                            beds.push([x, y, z]);
                        }
                    }
                }
            }
            lp.lv
                .raiding
                .homes
                .insert(id, (now, std::sync::Arc::new(beds)));
        }
        lp.lv
            .raiding
            .homes
            .iter()
            .map(|(id, (_, v))| (*id, v.clone()))
            .collect()
    }
    /// `Raider.die`: the wave loses its leader, the killing player becomes
    /// a hero of the village, and the raider leaves the raid (its health
    /// stays in the bar's total).
    pub(in crate::game::server_side) fn raider_died(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        m: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        by_player: bool,
        killer: Option<u32>,
    ) {
        let Some(s) = raider::state(m) else {
            return;
        };
        let Some(id) = s.raid_id else {
            return;
        };
        let (leader, wave) = (s.patrol_leader, s.wave);
        self.flush_raid_bar(lp, id);
        let mob_id = base.id.get();
        let living = self.remaining_raider_health(lp, id, Some(mob_id));
        let uuid = self.player_uuid_of(lp, killer);
        if let Some(r) = lp.lv.raiding.raids.get_mut(id) {
            if leader {
                r.remove_leader(wave);
            }
            if by_player && let Some(uuid) = uuid {
                r.add_hero(uuid);
            }
            r.remove_from_raid(synced.health(), false, living);
            lp.lv.raiding.raids.dirty = true;
        }
        if let Some(dead) = self.mob_object_mut(lp, mob_id) {
            raider::state_mut(dead).raid_id = None;
        }
    }

    /// What `getRaidAt` tells each villager where it stands (its brain's
    /// `SetRaidStatus`, `ResetRaidStatus`, `ReactToBell` and raid packages
    /// read it).
    pub(in crate::game::server_side) fn sync_villager_raids(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        infos: &FxHashMap<i32, Vec<RaiderInfo>>, // LOOKUP
    ) {
        let raids = &lp.lv.raiding.raids;
        let mut ongoing = Vec::new();
        let lv = &lp.common.lv;
        let villagers: Vec<(EntityKey, u32, [i32; 3])> = lv
            .bodies
            .mobs
            .iter()
            .filter(|(_, m)| m.species() == Species::Villager)
            .filter_map(|(key, _)| {
                let base = lv.store.base(key)?;
                Some((key, base.id.get(), block_of(base.position())))
            })
            .collect();
        for (key, id, at) in villagers {
            let no_ai = mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.no_ai());
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            let (status, wave) = match raids.nearby(at) {
                Some((id, r)) => {
                    let alive = infos.get(&id).map_or(0, Vec::len);
                    let wave = r.has_first_wave_spawned() && !r.is_between_waves(alive);
                    let status = if r.is_victory() {
                        mobs_villager::RAID_VICTORY
                    } else if r.is_loss() {
                        mobs_villager::RAID_LOSS
                    } else if wave {
                        mobs_villager::RAID
                    } else {
                        mobs_villager::PRE_RAID
                    };
                    (status, wave)
                }
                None => (mobs_villager::RAID_NONE, false),
            };
            let ext = mobs_villager::ext_mut(m);
            ext.raid = status;
            ext.raid_wave = wave;
            if !no_ai && matches!(status, mobs_villager::PRE_RAID | mobs_villager::RAID) {
                ongoing.push(id);
            }
        }
        // Villager.customServerAiStep: a 1 in 100 chance each tick, in an
        // ongoing raid, of entity event 42 (`handleEntityEvent` splashes).
        for id in ongoing {
            if self.server.effect_rng.next_int_bound(100) == Ok(0) {
                self.mob_raid_splash(lp, id);
            }
        }
    }
    /// `OminousBottleAmplifier.onConsume`: Bad Omen for 100 minutes at the
    /// bottle's amplifier. The consumable list owns the dispose sound.
    pub(in crate::game::server_side) fn drink_ominous_bottle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &sunrise_items::items::ItemStack,
    ) {
        let amplifier = stack.data().and_then(|d| d.ominous_amplifier).unwrap_or(0);
        let mut effect =
            sunrise_level::effects::EffectInstance::new("bad_omen", 120_000, i32::from(amplifier));
        effect.visible = false;
        self.add_player_effect(lp, effect);
    }
    /// Entity event 42 for villager `id`: the guests get the byte, and this
    /// game draws `AbstractVillager.addParticlesAroundSelf(SPLASH)` itself.
    pub(in crate::game::server_side) fn mob_raid_splash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        let Some((_, _, base)) = self.mob_and_base(lp, id) else {
            return;
        };
        let at = base.position().components();
        self.lan_entity_event(lp, id as i32, 42, at);
        self.common.particles_around_mob(
            id,
            "splash",
            sunrise_level::particle_options::Burst::VILLAGER,
        );
    }

    /// The raid bars a player `uuid` is in (`Raid.getPlayers`): red, notched
    /// in tens. The set is the one `updatePlayers` cached on the last 20-tick
    /// beat, so a viewer joins or leaves it up to 19 ticks late, alive or not
    /// (`validPlayer`'s `isAlive` is only read on a beat). The name is the
    /// translate component the client draws.
    pub fn raid_bars_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: u128,
    ) -> Vec<(i32, Tag, f32)> {
        if lp.common.lv.dim() != Dim::Overworld {
            return Vec::new();
        }
        lp.lv
            .raiding
            .raids
            .ids()
            .into_iter()
            .filter_map(|id| lp.lv.raiding.raids.get(id).map(|raid| (id, raid)))
            .filter(|(_, raid)| {
                raid.bar.players.contains(&uuid) && raid.bar.visible && !raid.is_stopped()
            })
            .map(|(id, raid)| (id, raid_name_tag(raid.bar.name), raid.bar.progress))
            .collect()
    }
    /// A firework a villager launches to celebrate (`CelebrateVillagersSurvivedRaid`).
    pub(in crate::game::server_side) fn villager_firework(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        color: usize,
        flight: u8,
    ) {
        let mut stack = sunrise_items::items::ItemStack::new("minecraft:firework_rocket", 1);
        stack.data_mut().fireworks = Some((
            flight,
            vec![sunrise_items::firework::FireworkExplosion {
                shape: sunrise_items::firework::FireworkShape::Burst,
                colors: vec![sunrise_items::firework::DYE_FIREWORK_COLORS[color & 15].1],
                fade: Vec::new(),
                trail: false,
                twinkle: false,
            }],
        ));
        let mut own = random_source::entity();
        let (base, rocket) =
            self.new_rocket(Vec3::new(at[0], at[1], at[2]), &stack, false, &mut own);
        if let Some(key) = self.spawn_rocket(lp, base, rocket, own) {
            self.lan_add_joined(lp, key);
        }
    }
    /// `BehaviorUtils.throwItem`: a hero's gift tossed toward the player.
    pub(in crate::game::server_side) fn throw_gift(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        table: &str,
        from: [f64; 3],
        to: [f64; 3],
    ) {
        let drops = self
            .roll_table_at(lp, table, None, None, None, 0.0)
            .unwrap_or_default();
        let d = Vec3::new(to[0] - from[0], to[1] - from[1], to[2] - from[2]).normalize();
        for stack in drops {
            self.spawn_item(lp, stack, from, [d.x * 0.3, d.y * 0.3, d.z * 0.3], 10);
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// Sections holding a claimed village point of interest (a job site,
    /// bed or bell a villager has taken): `PoiManager.isVillageCenter`.
    pub fn village_centers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> HashSet<(i32, i32, i32)> {
        let mut out = HashSet::new();
        let view = crate::game::server_side::ServerAtRef { g: self, lp };
        let world = view.mob_world_base(&[]);
        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            if m.species() != Species::Villager
                || !mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
            {
                continue;
            }
            // A remembered HOME is no longer an occupied village POI once its
            // loaded bed head disappears. An unavailable chunk remains unknown.
            let bed = m.extra.bed.filter(|&[x, y, z]| {
                !lp.common.lv.world.loaded(x, z)
                    || sunrise_sim::mobs::villager_brain::poi_at(&world, x, y, z)
                        == Some(sunrise_world::poi::PoiIdentity::Vanilla(
                            sunrise_world::poi::PoiType::Home,
                        ))
            });
            for p in [m.extra.home, bed, m.extra.meeting].into_iter().flatten() {
                out.insert(section(p));
            }
        }
        out
    }
    /// `PatrolSpawner.tick` (`sunrise_client::patrol`) on the game level:
    /// the pillagers it accepts are created after the pass, finalized for a
    /// patrol.
    pub fn tick_patrol_spawner(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let here = lp.common.lv.dim();
        if here != Dim::Overworld {
            return;
        }
        let attributes = self.gameplay_attributes();
        let day_time = self.common.day_time(&lp.common.lv);
        let enemies = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS)
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MONSTERS);
        let mut members: Vec<Member> = Vec::new();
        let mut spawner = std::mem::take(&mut self.server.raiding.0.patrol);
        let ran = match open_level_random(self, lp) {
            Ok(mut scope) => {
                let ran = scope.run(|game, lp, loan| {
                    let biome_ok = |game: &crate::game::ServerGame<'_>, at: [i32; 3]| {
                        let biome = lp
                            .common
                            .lv
                            .world
                            .noise_biome(at[0], at[1], at[2])
                            .map(|id| game.res.biomes().get(id).name.as_str())
                            .unwrap_or_default();
                        attributes.value(
                            sunrise_sim::patrol::CAN_PILLAGER_PATROL_SPAWN,
                            here.id(),
                            biome,
                            day_time,
                        )
                    };
                    let view = crate::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    view.with_natural_level(|natural| {
                        let level = PatrolCx {
                            level: natural,
                            centers: game.village_centers(lp),
                            can_spawn: &biome_ok,
                            lp: &*lp,
                        };
                        let mut spawn =
                            |_: &PatrolCx, m: Member, _: &mut sunrise_core::random::LevelRandom| {
                                members.push(m);
                                true
                            };
                        if let Some(pillager) =
                            game.common.res.mob_types().get("minecraft:pillager")
                        {
                            spawner.tick(&level, enemies, pillager, &mut loan.random, &mut spawn);
                        }
                    });
                });
                settle_level_random(scope, ran)
            }
            Err(error) => Err(error),
        };
        self.server.raiding.0.patrol = spawner;
        if let Err(error) = ran {
            log::error!("pillager patrol skipped: {error}");
            return;
        }
        for m in members {
            let at = [
                f64::from(m.pos[0]),
                f64::from(m.pos[1]),
                f64::from(m.pos[2]),
            ];
            self.spawn_event_mob(
                lp,
                "minecraft:pillager",
                at,
                m.leader,
                raider::Reason::Patrol,
            );
        }
    }
    /// `VillageSiege.tick`, run by `VillageSiege` in `sunrise-gameplay`.
    pub fn tick_village_siege(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let mut siege = std::mem::take(&mut self.server.raiding.0.siege);
        siege.tick(&mut crate::game::server_side::ServerAt {
            g: &mut *self,
            lp: &mut *lp,
        });
        self.server.raiding.0.siege = siege;
    }
    /// `ServerLevel.isVillage`: within one section of a village.
    pub fn is_village(centers: &HashSet<(i32, i32, i32)>, pos: [i32; 3]) -> bool {
        sunrise_gameplay::village_siege::is_village(centers, pos)
    }
    pub fn level_is_village(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: mod_api::LevelRef,
        pos: [i32; 3],
    ) -> Result<bool, mod_api::LevelReadError> {
        let world = self.native_level_world_result(lp, level)?;
        let [x, y, z] = pos;
        if level.dimension() != lp.common.lv.dim().key()
            || !world.loaded(x, z)
            || !world.shape.contains_y(y)
        {
            return Err(mod_api::LevelReadError::Unavailable);
        }
        Ok(Self::is_village(&self.village_centers(lp), pos))
    }
}

impl SiegeLevel for crate::game::server_side::ServerAt<'_, '_> {
    fn day_time(&self) -> i64 {
        self.g.day_time(&self.lp.common.lv)
    }
    fn sky_darken(&self) -> i32 {
        WeatherGameExt::sky_darken(self.g, &*self.lp)
    }
    fn surface_height(&self, x: i32, z: i32) -> i32 {
        crate::game::ServerGame::surface_height(self.g, &*self.lp, x, z)
    }
    fn biome_tag(&self, tag: &str, pos: [i32; 3]) -> bool {
        crate::game::server_side::ServerAtRef {
            g: &*self.g,
            lp: &*self.lp,
        }
        .with_natural_level(|level| level.biome_tag(tag, pos[0], pos[1], pos[2]))
    }
    fn check_zombie_spawn_rules(&mut self, [x, y, z]: [i32; 3]) -> bool {
        let ran = match open_level_random(&mut *self.g, &mut *self.lp) {
            Ok(mut scope) => {
                let ran = scope.run(|game, lp, loan| {
                    spawn_rules::monster_rules(
                        Species::Zombie,
                        &crate::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp,
                        }
                        .mob_world_base(&[]),
                        spawn_rules::Reason::Event,
                        &mut loan.random,
                        x,
                        y,
                        z,
                    )
                });
                settle_level_random(scope, ran)
            }
            Err(error) => Err(error),
        };
        ran.unwrap_or_else(|error| {
            log::error!("village siege zombie rules skipped: {error}");
            false
        })
    }
    fn village_siege_cancelled(&mut self, player: u128, attempted: [f64; 3]) -> bool {
        let mut canceled = false;
        let dimension = self.lp.common.lv.dim().id();
        self.g
            .native_village_siege(&mut *self.lp, dimension, player, attempted, &mut canceled);
        canceled
    }
}

/// `Raid.raidEvent`'s name: the raid title, the remaining-raiders line, or
/// the victory and defeat lines.
pub(in crate::game::server_side) fn raid_name_tag(name: BarName) -> Tag {
    let key = |k: &str| Tag::compound([("translate", Tag::String(k.into()))]);
    match name {
        BarName::Raid => key("event.minecraft.raid"),
        BarName::Victory => key("event.minecraft.raid.victory.full"),
        BarName::Defeat => key("event.minecraft.raid.defeat.full"),
        BarName::Remaining(n) => Tag::compound([
            ("translate", Tag::String("event.minecraft.raid".into())),
            (
                "extra",
                Tag::List(vec![
                    Tag::String(" - ".into()),
                    Tag::compound([
                        (
                            "translate",
                            Tag::String("event.minecraft.raid.raiders_remaining".into()),
                        ),
                        (
                            "with",
                            Tag::List(vec![Tag::String(n.to_string().as_str().into())]),
                        ),
                    ]),
                ]),
            ),
        ]),
    }
}

impl crate::game::ServerGame<'_> {
    /// Read-only command-harness observation of the existing raid state and inputs.
    pub(in crate::game::server_side) fn raid_fixture_state(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        op: &serde_json::Value,
    ) -> sunrise_game_data::Result<serde_json::Value> {
        use serde_json::json;
        let id = op["id"].as_i64().ok_or("raid observation: missing id")? as i32;
        let mut state = json!({"id":id,"present":lp.lv.raiding.raids.get(id).is_some()});
        if let Some(r) = lp.lv.raiding.raids.get(id) {
            state["status"] = json!(r.status.name());
            state["started"] = json!(r.started);
            state["active"] = json!(r.active);
            state["groups_spawned"] = json!(r.groups_spawned);
            state["center"] = json!(r.center);
            // Observe the production answer; never substitute a corrected POI test here.
            state["village"] = json!(Self::is_village(&self.village_centers(lp), r.center));
            if op["members"].as_bool() == Some(true) {
                state["member_present"] = json!(self.raid_members(lp, id).next().is_some());
            }
        }
        let observe = |r: MobRead<'_>| -> sunrise_game_data::Result<serde_json::Value> {
            let (m, base) = (r.mob, r.base);
            let uuid = base.uuid;
            let at = base.position();
            let tag = sunrise_sim::entity_nbt::mob_to_nbt(
                m,
                base,
                r.synced,
                lp.common.lv.store.raw(base.key()),
                Some(self.common.pack.assets.registry),
                |other| {
                    sunrise_gameplay_common::game::commands_common::entity_uuid_of(
                        &lp.common.lv.store,
                        other,
                    )
                },
                self.common.res.items(),
            );
            Ok(
                json!({"uuid":uuid,"type":m.kind.id,"health":r.synced.health(),
                "pos":[at.x,at.y,at.z],"noai":r.synced.no_ai(),
                "home":m.extra.bed.map(|p| p.to_vec()).unwrap_or_default(),
                "raid_id":raider::state(m).and_then(|s|s.raid_id).unwrap_or(-1),
                "nbt":sunrise_game_data::snbt::to_snbt(&tag)}),
            )
        };
        let actors = self
            .raid_members(lp, id)
            .map(observe)
            .collect::<sunrise_game_data::Result<Vec<_>>>()?;
        let mut villagers = Vec::new();
        for uuid in op["villagers"]
            .as_array()
            .ok_or("raid observation: missing villagers")?
        {
            let uuid = u128::from_str_radix(
                &uuid
                    .as_str()
                    .ok_or("raid observation: invalid UUID")?
                    .replace('-', ""),
                16,
            )?;
            let Some(super::commands::Target::Mob(id)) = self.target_by_uuid(lp, uuid) else {
                return Err("raid observation: villager UUID missing/wrong type".into());
            };
            let villager = self
                .mob_key_by_id(lp, id)
                .and_then(|key| mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key))
                .filter(|r| r.mob.species() == Species::Villager)
                .ok_or("raid observation: actor is not a villager")?;
            villagers.push(observe(villager)?);
        }
        let pos: [i32; 3] =
            std::array::from_fn(|i| op["poi"][i].as_i64().unwrap_or(i64::MIN) as i32);
        let loaded = lp.common.lv.world.loaded(pos[0], pos[2]);
        let live_poi = if loaded {
            let view = crate::game::server_side::ServerAtRef { g: self, lp };
            let w = view.mob_world_base(&[]);
            sunrise_sim::mobs::villager_brain::poi_at(&w, pos[0], pos[1], pos[2])
                .and_then(|poi| w.professions.pois.name(poi).map(|name| name.to_string()))
        } else {
            None
        };
        eprintln!(
            "raid input raw: {}",
            json!({"label":op["label"],"id":id,"loaded":loaded,
            "live_poi":live_poi,"claimed_pois":self.village_pois(lp),
            "raid_nbt":sunrise_game_data::snbt::to_snbt(&lp.lv.raiding.raids.to_nbt()),
            "actors":actors,"villagers":villagers})
        );
        Ok(state)
    }
}

use sunrise_gameplay_common::game::weather::WeatherGameExt;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;

#[cfg(test)]
mod join_tests;
