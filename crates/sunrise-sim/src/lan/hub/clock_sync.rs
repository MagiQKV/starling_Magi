//! Clock publication: the full time packet, the clock rows every send reads, and the negotiated wire ids (I-CLK.3, I-CLK.4).
use super::*;
use sunrise_world::clock_layout::{ClockId, ClockLayout};

/// The negotiated registry every clock wire id comes from.
pub(super) const WORLD_CLOCK_REGISTRY: &str = "minecraft:world_clock";

/// A level's clock binding is a layout id; `None` is a level whose dimension type declares no clock.
pub type ClockBinding = Option<ClockId>;

/// Every layout clock's negotiated `minecraft:world_clock` id; only the Overworld's is mandatory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockWireMap {
    layout: u64,
    wire: Box<[Option<i32>]>,
    overworld: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClockPublishError {
    MissingOverworld,
    UnboundWire(Box<str>),
    LayoutMismatch { expected: u64, got: u64 },
}

impl ClockWireMap {
    /// Resolves every layout clock against the negotiated `minecraft:world_clock` registry.
    pub fn resolve(layout: &ClockLayout, sync: &SyncData) -> Result<Self, ClockPublishError> {
        let wire_of = |id: ClockId| sync.id(WORLD_CLOCK_REGISTRY, layout.name(id));
        let overworld = wire_of(ClockId::OVERWORLD).ok_or(ClockPublishError::MissingOverworld)?;
        Ok(Self {
            layout: layout.id(),
            wire: layout.ids().map(wire_of).collect(),
            overworld,
        })
    }

    #[inline]
    pub fn wire(&self, id: ClockId) -> Option<i32> {
        self.wire.get(id.index()).copied().flatten()
    }

    #[inline]
    pub fn overworld(&self) -> i32 {
        self.overworld
    }

    pub fn layout(&self) -> u64 {
        self.layout
    }
}

/// Why a replacement registry kept the negotiated clock ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockRemapRefused {
    WireIdsChanged,
    MissingOverworld,
}

/// Everything a published snapshot depends on; an unchanged key publishes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSyncKey {
    pub hub: levels::HubIdentity,
    pub world: u64,
    pub layout: u64,
    pub clocks: u64,
    pub advance_time: bool,
    pub wire: u64,
}

/// What one snapshot publication reads: its key, its layout and the clock values `fill(id) = (total, partial, rate)`.
pub struct ClockSeed<'a, F> {
    pub key: ClockSyncKey,
    pub layout: &'a ClockLayout,
    pub fill: F,
}

/// The clock rows of the last publication, in wire-id order; game time is never stored here.
#[derive(Default)]
pub struct ClockWireSnapshot {
    key: Option<ClockSyncKey>,
    map: Option<ClockWireMap>,
    names: Vec<(Box<str>, ClockId)>,
    rows: Vec<play::ClockState>,
    overworld_row: Option<usize>,
    told: u64,
}

impl ClockWireSnapshot {
    pub fn map(&self) -> Option<&ClockWireMap> {
        self.map.as_ref()
    }

    /// The layout name of `id` as last published, for refusals.
    pub(super) fn name_of(&self, id: ClockId) -> Option<&str> {
        self.names.get(id.index()).map(|(name, _)| &**name)
    }

    pub(super) fn resolve_name(&self, name: &str) -> Option<ClockId> {
        self.names
            .iter()
            .find(|(known, _)| &**known == name)
            .map(|&(_, id)| id)
    }

    /// Takes `map` as the live map of `layout`; its rows stay empty until the next publication.
    fn install(&mut self, layout: &ClockLayout, map: ClockWireMap) {
        self.names = layout
            .ids()
            .map(|id| (Box::from(layout.name(id)), id))
            .collect();
        self.rows = Vec::with_capacity(layout.len());
        self.overworld_row = None;
        self.key = None;
        self.map = Some(map);
    }

    /// Rewrites the rows in place from `fill` under the held map; false when `key` is already published.
    fn fill_rows(
        &mut self,
        key: ClockSyncKey,
        layout: &ClockLayout,
        fill: impl Fn(ClockId) -> (i64, f32, f32),
    ) -> bool {
        if self.key == Some(key) {
            return false;
        }
        let map = self.map.as_ref().expect("a map was resolved before");
        self.rows.clear();
        for id in layout.ids() {
            let Some(clock) = map.wire(id) else {
                continue;
            };
            let (total_ticks, partial_tick, rate) = fill(id);
            self.rows.push(play::ClockState {
                clock,
                total_ticks,
                partial_tick,
                rate,
            });
        }
        self.rows.sort_unstable_by_key(|row| row.clock);
        self.overworld_row = self
            .rows
            .binary_search_by_key(&map.overworld, |row| row.clock)
            .ok();
        self.key = Some(key);
        true
    }

    /// A complete snapshot of `layout` with its rows filled, built without touching any live one.
    pub(super) fn candidate(
        layout: &ClockLayout,
        sync: &SyncData,
        key: ClockSyncKey,
        fill: impl Fn(ClockId) -> (i64, f32, f32),
    ) -> Result<Self, ClockPublishError> {
        let map = ClockWireMap::resolve(layout, sync)?;
        let mut snapshot = Self::default();
        snapshot.install(layout, map);
        snapshot.fill_rows(key, layout, fill);
        Ok(snapshot)
    }

    pub(super) fn row(&self, id: ClockId) -> Option<&play::ClockState> {
        if id == ClockId::OVERWORLD {
            return self.overworld_row.and_then(|at| self.rows.get(at));
        }
        let wire = self.map.as_ref()?.wire(id)?;
        let at = self
            .rows
            .binary_search_by_key(&wire, |row| row.clock)
            .ok()?;
        self.rows.get(at)
    }

    /// Whether the snapshot carries the Overworld row and the row of `binding`, so a row bound to it can go live.
    pub(super) fn ready(&self, binding: ClockBinding) -> bool {
        self.overworld_row.is_some() && binding.is_none_or(|id| self.row(id).is_some())
    }

    /// Whether `new` negotiates the same clock ids as the live map; the live map is kept either way.
    pub(super) fn check_remap(&self, new: &SyncData) -> Result<(), ClockRemapRefused> {
        let Some(map) = &self.map else {
            return Ok(());
        };
        let layout = ClockLayout::new(self.names.iter().skip(2).map(|(name, _)| name.clone()));
        match ClockWireMap::resolve(&layout, new) {
            Err(_) => Err(ClockRemapRefused::MissingOverworld),
            Ok(candidate) if candidate.wire == map.wire && candidate.overworld == map.overworld => {
                Ok(())
            }
            Ok(_) => Err(ClockRemapRefused::WireIdsChanged),
        }
    }
}

/// The time-only `SetTime` body: the game time and no clocks.
pub(in crate::lan) fn game_time_body(game_time: i64) -> Vec<u8> {
    let mut body = Vec::new();
    play::encode_set_time(&mut body, game_time, &[]);
    body
}

impl Hub {
    /// Resolves `layout` against the negotiated registry when no map of it is live; rows stay empty until `publish_clocks`.
    pub fn resolve_clock_map(&mut self, layout: &ClockLayout) -> Result<(), ClockPublishError> {
        if self
            .clocks
            .map
            .as_ref()
            .is_some_and(|map| map.layout == layout.id())
        {
            return Ok(());
        }
        let map = ClockWireMap::resolve(layout, &self.sync)?;
        let mut remapped = Vec::new();
        for (idx, row) in self.levels.rows().iter().enumerate() {
            if row.state != levels::HubRowState::Live {
                continue;
            }
            let Some(old_id) = row.binding else {
                continue;
            };
            let name = self.clocks.name_of(old_id).ok_or_else(|| {
                ClockPublishError::UnboundWire(format!("clock #{}", old_id.index()).into())
            })?;
            let new_id = layout
                .resolve(name)
                .ok_or_else(|| ClockPublishError::UnboundWire(name.into()))?;
            if map.wire(new_id).is_none() {
                return Err(ClockPublishError::UnboundWire(name.into()));
            }
            remapped.push((idx, Some(new_id)));
        }
        self.clocks.install(layout, map);
        for (idx, binding) in remapped {
            self.levels.rows_mut()[idx].binding = binding;
        }
        Ok(())
    }

    /// Rewrites the clock rows in place from `fill(id) = (total, partial, rate)`; publishes nothing on any error.
    pub fn publish_clocks(
        &mut self,
        key: ClockSyncKey,
        layout: &ClockLayout,
        fill: impl Fn(ClockId) -> (i64, f32, f32),
    ) -> Result<bool, ClockPublishError> {
        if key.hub != self.identity() || key.layout != layout.id() {
            return Err(ClockPublishError::LayoutMismatch {
                expected: layout.id(),
                got: key.layout,
            });
        }
        self.resolve_clock_map(layout)?;
        Ok(self.clocks.fill_rows(key, layout, fill))
    }

    /// Installs a changed layout's complete snapshot and remapped live bindings atomically; the last tell is kept.
    #[allow(clippy::boxed_local)] // callers hold the staged snapshot boxed
    pub(super) fn install_clocks(
        &mut self,
        mut next: Box<ClockWireSnapshot>,
        remapped: Vec<(usize, ClockBinding)>,
    ) {
        next.told = self.clocks.told;
        self.clocks = *next;
        for (idx, binding) in remapped {
            self.levels.rows_mut()[idx].binding = binding;
        }
    }

    pub(in crate::lan) fn clock_rows(&self) -> &[play::ClockState] {
        &self.clocks.rows
    }

    pub(in crate::lan) fn clock_row(&self, id: ClockId) -> Option<&play::ClockState> {
        self.clocks.row(id)
    }

    /// The published rows a full sync of `dimension` sends, or `None` when that level's required state is missing: no validated map, no Overworld row, no live row for the level, or no row for its bound clock.
    pub(in crate::lan) fn level_clock_rows(&self, dimension: &str) -> Option<&[play::ClockState]> {
        self.clocks.overworld_row?;
        let level = self.level(self.level_of(dimension)?)?;
        if let Some(id) = level.binding {
            self.clock_row(id)?;
        }
        Some(self.clock_rows())
    }

    /// Tells every player and viewer the full clock state when `changes` is not what was last told; true when it did.
    pub fn announce_clock_changes(&mut self, changes: u64, game_time: i64) -> bool {
        if self.clocks.told == changes {
            return false;
        }
        self.broadcast_clock_change(changes, game_time);
        true
    }

    /// `ServerClockManager.modifyClock`: one full sync to every player and every viewer, whatever was told before.
    pub fn broadcast_clock_change(&mut self, changes: u64, game_time: i64) {
        self.clocks.told = changes;
        let mut body = Vec::new();
        play::encode_set_time(&mut body, game_time, self.clock_rows());
        for g in self.online_players() {
            g.sender.send(body.clone());
        }
        self.send_to_every_view(&body);
    }

    /// PlayerList.sendLevelInfo; `load_start` false holds back
    /// LEVEL_CHUNKS_LOAD_START for a player who has no position yet
    /// ([`Self::land`] sends it).
    pub(in crate::lan) fn send_level_info(
        &mut self,
        i: usize,
        ctx: &TickCtx,
        load_start: bool,
        viewed_weather: Option<weather::State>,
    ) {
        let spawn = ctx.spawn;
        let g = &self.guests[i];
        if self.sync_attachments {
            queue_snapshots(
                &mut self.attachment_snapshots,
                g.uuid,
                [Holder::Level, Holder::Player(g.uuid)],
            );
        }
        g.send(&C::InitializeBorder(crate::lan::border::initialize(
            ctx.border,
        )));
        if g.participates_online() {
            match self.level_clock_rows(&g.dimension) {
                Some(rows) => {
                    let mut body = Vec::new();
                    play::encode_set_time(&mut body, ctx.game_time, rows);
                    g.sender.send(body);
                }
                // I-CLK.7: never an empty clock list for a level that requires clocks.
                None => log::error!(
                    "{} is sent no time: {}'s clock state is not published",
                    g.name,
                    g.dimension
                ),
            }
        }
        g.send(&self.default_spawn(spawn, ctx.spawn_angle, ctx.spawn_dimension));
        let weather = weather::state(ctx.world, &g.dimension);
        if let Some(previous) = viewed_weather {
            // Unlike a fresh ClientLevel, a promoted view may still hold the old strengths.
            weather::send_updates(Some(previous), weather, |packet| g.send(packet));
        } else if weather.0 {
            // PlayerList uses the getters for a fresh world, including thunder scaled by rain.
            let (rain, thunder) = ctx.world.weather.levels(1.0);
            weather::send_updates(None, (true, rain, thunder), |packet| g.send(packet));
        }
        if load_start {
            g.send(&C::GameEvent(play::GameEvent {
                event: game_event::LEVEL_CHUNKS_LOAD_START,
                param: 0.0,
            }));
        }
        // TickRateManager.updateJoiningPlayer.
        g.send(&ticking_state(ctx.tick_rate, ctx.tick_frozen));
        g.send(&C::TickingStep(play::TickingStep {
            steps: ctx.tick_steps.remaining,
        }));
    }
}
