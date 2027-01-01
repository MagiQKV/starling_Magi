use sunrise_core::nbt::Tag;
use sunrise_gameplay::world_clock::WorldClock;
use sunrise_gameplay_common::game::clocks::{
    ClockId, ClocksGameExt1 as _, SavedClock, WorldClocks,
};
use sunrise_sim::lan::hub::clock_sync::{ClockSeed, ClockSyncKey};
use sunrise_sim::lan::hub::registration::PreparedRow;
use sunrise_sim::save::root::RelPath;

const WORLD_CLOCKS_DAT: &str = "data/minecraft/world_clocks.dat";

impl crate::game::ServerGame<'_> {
    /// The clock snapshot a hub publication reads: its key under `hub` at wire generation `wire`, and the live clock values.
    pub(in crate::game) fn clock_seed<'a>(
        hub: sunrise_sim::lan::hub::levels::HubIdentity,
        wire: u64,
        common: &'a sunrise_gameplay_common::game::CommonGame<'_>,
    ) -> ClockSeed<'a, impl Fn(ClockId) -> (i64, f32, f32) + 'a> {
        let clocks = &common.ui.clocks;
        let advancing = common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ADVANCE_TIME);
        ClockSeed {
            key: ClockSyncKey {
                hub,
                world: common
                    .native_lifecycle
                    .epoch()
                    .map_or(0, |epoch| epoch.get()),
                layout: clocks.layout_id(),
                clocks: clocks.epoch(),
                advance_time: advancing,
                wire,
            },
            layout: clocks.layout(),
            fill: move |id| {
                let state = clocks.state(id);
                let rate = if advancing && !state.paused {
                    state.rate
                } else {
                    0.0
                };
                (clocks.total(id), state.partial, rate)
            },
        }
    }

    /// Validates `dim`'s hub row and readies its clock snapshot without touching any row, so a refusal leaves every live row as it was; commit it with `commit_prepared_row`.
    pub(in crate::game) fn hub_prepare_level(
        hub: &mut sunrise_sim::lan::hub::Hub,
        common: &sunrise_gameplay_common::game::CommonGame<'_>,
        dim: sunrise_gameplay_common::game::Dim,
        clock: ClockId,
    ) -> sunrise_game_data::Result<PreparedRow> {
        let binding = (clock != ClockId::NONE).then_some(clock);
        let seed = Self::clock_seed(hub.identity(), hub.sync_generation(), common);
        hub.prepare_row(
            sunrise_core::level_key::LevelKey::from_interned_id(dim.id()),
            seed,
            binding,
        )
        .map_err(|why| format!("{} cannot be registered: {why:?}", dim.id()).into())
    }

    /// Publishes `dim`'s hub row for level instance `instance` live through [`Self::hub_prepare_level`], else nothing is published.
    pub(in crate::game) fn hub_register_level(
        hub: &mut sunrise_sim::lan::hub::Hub,
        common: &sunrise_gameplay_common::game::CommonGame<'_>,
        dim: sunrise_gameplay_common::game::Dim,
        clock: ClockId,
        instance: u64,
    ) -> sunrise_game_data::Result<sunrise_sim::lan::hub::levels::HubLevelId> {
        let instance = Self::hub_level_instance(dim, instance)?;
        let prepared = Self::hub_prepare_level(hub, common, dim, clock)?;
        Ok(hub.commit_prepared_row(prepared, instance))
    }

    pub(in crate::game) fn hub_level_instance(
        dim: sunrise_gameplay_common::game::Dim,
        instance: u64,
    ) -> sunrise_game_data::Result<sunrise_sim::store::level_lifetime::LevelInstance> {
        sunrise_sim::store::level_lifetime::LevelInstance::new(instance)
            .ok_or_else(|| format!("{} has no level instance", dim.id()).into())
    }

    /// Fixture registration for hubs whose registries may carry no clocks: the row is live at once and a refused binding is only logged.
    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::game) fn hub_register_fixture_level(
        hub: &mut sunrise_sim::lan::hub::Hub,
        clocks: &WorldClocks,
        dim: sunrise_gameplay_common::game::Dim,
        clock: ClockId,
    ) -> sunrise_sim::lan::hub::levels::HubLevelId {
        let id = hub.register_level(sunrise_core::level_key::LevelKey::from_interned_id(
            dim.id(),
        ));
        if let Err(error) = hub.resolve_clock_map(clocks.layout()) {
            log::warn!("the fixture's world clock ids cannot be resolved: {error:?}");
        }
        let binding = (clock != ClockId::NONE).then_some(clock);
        if let Err(error) = hub.bind_level_clock(id, binding) {
            log::warn!("fixture level {} follows no clock: {error:?}", dim.id());
        }
        id
    }

    /// Rewrites the hub's clock rows when anything they depend on changed; false when no hub runs or it refused.
    fn publish_hub_clocks(&mut self) -> bool {
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        let seed = Self::clock_seed(
            host.hub.identity(),
            host.hub.sync_generation(),
            &self.common,
        );
        match host.hub.publish_clocks(seed.key, seed.layout, seed.fill) {
            Ok(_) => true,
            Err(error) => {
                log::error!("the world clocks were not published: {error:?}");
                false
            }
        }
    }

    /// Publishes the clock rows, then tells every player and viewer of a modification made since the last tell.
    pub(in crate::game) fn server_sync_hub_clocks(
        &mut self,
        _lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if !self.publish_hub_clocks() {
            return;
        }
        let changes = self.common.ui.clocks.changes();
        let game_time = self.common.level_data.game_time;
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.announce_clock_changes(changes, game_time);
        }
    }

    /// `ADVANCE_TIME` flipped: one full sync now, with this tick's game time, even under `/tick freeze`.
    pub(in crate::game) fn clocks_rule_changed(
        &mut self,
        _lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if !self.publish_hub_clocks() {
            return;
        }
        let changes = self.common.ui.clocks.changes();
        let game_time = self.common.level_data.game_time;
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.broadcast_clock_change(changes, game_time);
        }
    }

    pub(in crate::game) fn load_world_clocks(
        &mut self,
        _lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let registry: Vec<Box<str>> = self.server_world_tables().map_or_else(Vec::new, |tables| {
            tables
                .packed_registries
                .entries()
                .filter(|(registry, _, admitted)| *registry == "minecraft:world_clock" && *admitted)
                .map(|(_, id, _)| Box::<str>::from(id))
                .collect()
        });
        let mut clocks = WorldClocks::new(self.common.frozen_clock_layout(registry));
        clocks.set_total(ClockId::OVERWORLD, self.common.level.day_time);
        clocks.set_total(
            ClockId::END,
            self.common
                .level
                .end_clock
                .unwrap_or(self.common.level.time),
        );
        match self.read_world_clocks_dat() {
            Ok(Some(Tag::Compound(saved))) => {
                // Built-in totals were already applied through `level.dat`'s decode.
                for (name, c) in &saved {
                    let name = name.to_string_lossy();
                    let Some(id) = clocks.resolve(&name) else {
                        log::warn!(
                            "world_clocks.dat names {name}, which no clock registry, mod or dimension defines; it is kept unchanged"
                        );
                        clocks.keep_unknown_saved(name.as_str().into(), SavedClock(c.clone()));
                        continue;
                    };
                    let mut state = WorldClock::default();
                    if let Some(Tag::Float(r)) = c.get("rate") {
                        state.rate = f32::from_bits(*r);
                    }
                    if let Some(Tag::Float(p)) = c.get("partial_tick") {
                        state.partial = f32::from_bits(*p);
                    }
                    if let Some(Tag::Byte(p)) = c.get("paused") {
                        state.paused = *p != 0;
                    }
                    *clocks.state_mut(id) = state;
                    if id != ClockId::OVERWORLD && id != ClockId::END {
                        let total = match c.get("total_ticks") {
                            Some(Tag::Long(t)) => *t,
                            _ => 0,
                        };
                        clocks.set_total(id, total);
                    }
                }
            }
            Ok(_) => {}
            Err(error) => log::error!("the world clocks were not read: {error}"),
        }
        self.common.ui.clocks = clocks;
    }

    /// The `data` compound of `world_clocks.dat`; `None` when the file or the compound is missing.
    fn read_world_clocks_dat(&self) -> sunrise_game_data::Result<Option<Tag>> {
        let root = self.server.session.0.root()?;
        let saved = root.read_dat(&RelPath::new(WORLD_CLOCKS_DAT)?)?;
        Ok(saved.and_then(|root| root.get("data").cloned()))
    }

    /// Save the clock beside level.dat (Level.write saves the game rules).
    pub fn save_world_state(
        &mut self,
        _lp: &mut crate::game::server_side::ServerTurn,
    ) -> sunrise_game_data::Result<()> {
        let root = self.server.session.0.root()?.clone();
        let rel = RelPath::new(WORLD_CLOCKS_DAT)?;
        let existing = root.read_dat(&rel)?;
        let mut data = match existing.as_ref().and_then(|r| r.get("data")) {
            Some(d @ Tag::Compound(_)) => d.clone(),
            _ => Tag::Compound(Default::default()),
        };
        for (_, name, total, c) in self.common.ui.clocks.iter() {
            let mut clock = match data.get(name) {
                Some(c @ Tag::Compound(_)) => c.clone(),
                _ => Tag::Compound(Default::default()),
            };
            if let Tag::Compound(map) = &mut clock {
                map.insert("total_ticks".into(), Tag::Long(total));
                for (key, value, default) in [
                    (
                        "partial_tick",
                        Tag::Float(c.partial.to_bits()),
                        c.partial == 0.0,
                    ),
                    ("rate", Tag::Float(c.rate.to_bits()), c.rate == 1.0),
                    ("paused", Tag::Byte(i8::from(c.paused)), !c.paused),
                ] {
                    if default {
                        map.remove(&key.into());
                    } else {
                        map.insert(key.into(), value);
                    }
                }
            }
            if let Tag::Compound(map) = &mut data {
                map.insert(name.into(), clock);
            }
        }
        if let Tag::Compound(map) = &mut data {
            for (name, saved) in self.common.ui.clocks.unknown_saved() {
                map.insert((&**name).into(), saved.0.clone());
            }
        }
        let root_tag = Tag::compound([
            ("data", data),
            ("DataVersion", Tag::Int(sunrise_world::DATA_VERSION)),
        ]);
        root.write_dat(&rel, root_tag)?;
        Ok(())
    }

    pub(in crate::game) fn write_level_dat_clocks(
        &mut self,
        _lp: &crate::game::server_side::ServerTurn,
    ) {
        self.common.level.day_time = self.common.ui.clocks.total(ClockId::OVERWORLD);
        self.common.level.end_clock = Some(self.common.ui.clocks.total(ClockId::END));
    }

    /// Advance every world clock (`ServerClockManager.tick`) when `advance_time` allows it.
    pub fn advance_clock(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ADVANCE_TIME)
        {
            self.common.ui.clocks.advance();
        }
        self.sync_hub_clocks(lp);
    }

    /// `ServerClockInstance.packNetworkState`: overworld clock rate sent to clients.
    pub(in crate::game) fn network_clock_rate(&self) -> f32 {
        let overworld = self.common.ui.clocks.state(ClockId::OVERWORLD);
        if self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ADVANCE_TIME)
            && !overworld.paused
        {
            overworld.rate
        } else {
            0.0
        }
    }
}
