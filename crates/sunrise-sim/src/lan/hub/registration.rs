//! Level rows: validated, staged registration bound to one instance (§3.6), and fixture registration by name.
use super::clock_sync::{ClockBinding, ClockPublishError, ClockSeed, ClockWireSnapshot};
use super::levels::{HubIdentity, HubLevel, HubLevelId, HubRowState};
use super::*;
use crate::chunk::LevelShape;
use crate::store::level_lifetime::LevelInstance;
use sunrise_world::clock_layout::ClockId;

/// A dimension's wire and registry name: it addresses hub rows.
pub type DimName = sunrise_core::level_key::LevelKey;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistrationError {
    UnknownDimensionType(DimName),
    UnknownClock(Box<str>),
    UnknownShape(DimName),
    /// No validated clock wire map is live: the negotiated registry lacks the mandatory Overworld clock, or none was resolved.
    Clocks(ClockPublishError),
}

/// Why a row's publication step was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowRefused {
    /// Another hub's id, an older `row_gen`, or no such row.
    Stale,
    NotStaged(HubRowState),
    ClockConflict,
}

pub(super) struct StagedClocks {
    layout: u64,
    binding_name: Option<Box<str>>,
    replace: Option<Box<ClockWireSnapshot>>,
}

/// The clock state a row's commit publishes: the live snapshot of an unchanged layout, or a changed layout's complete replacement.
enum PreparedClocks {
    Live,
    Replace(Box<ClockWireSnapshot>),
}

/// A validated row not yet published: it names no row and holds no lifetime until [`Hub::commit_prepared_row`].
#[must_use]
pub struct PreparedRow {
    name: DimName,
    dimension_type: i32,
    shape: LevelShape,
    clock: ClockBinding,
    clocks: PreparedClocks,
    hub: HubIdentity,
    sync: u64,
}

impl Hub {
    /// The negotiated dimension type and configured shape of `name`; a level the hub was not configured with is refused.
    fn level_facts(&self, name: DimName) -> Result<(i32, LevelShape), RegistrationError> {
        let dimension_type = self
            .sync
            .id(
                "minecraft:dimension_type",
                self.config.levels.dimension_type(name.id()),
            )
            .ok_or(RegistrationError::UnknownDimensionType(name))?;
        let shape = self
            .config
            .levels
            .try_get(name.id())
            .ok_or(RegistrationError::UnknownShape(name))?;
        Ok((dimension_type, shape))
    }

    /// Fixture registration: the row for `key`, live at once with no clock validation; a known key gets its shape and dimension type refreshed.
    #[cfg(any(test, feature = "test-support"))]
    pub fn register_level(&mut self, key: sunrise_core::level_key::LevelKey) -> HubLevelId {
        let (dimension_type, shape) = self.level_facts(key).unwrap_or_else(|error| {
            panic!("the hub cannot register level {}: {error:?}", key.id())
        });
        if let Some(&id) = self.level_ids.get(key.id()) {
            let row = &mut self.levels[id];
            row.dimension_type = dimension_type;
            row.shape = shape;
            return id;
        }
        let id = self
            .levels
            .push(HubLevel::new(key, dimension_type, shape, HubRowState::Live));
        self.level_ids.insert(key.id(), id);
        id
    }

    /// Refuses any row while `clocks` holds no validated wire map, and a clock the negotiated registry does not carry; `None` (a level with no clock) is bound.
    fn check_clock_bound(
        clocks: &ClockWireSnapshot,
        clock: ClockBinding,
    ) -> Result<(), RegistrationError> {
        let Some(map) = clocks.map() else {
            return Err(RegistrationError::Clocks(
                ClockPublishError::MissingOverworld,
            ));
        };
        let Some(id) = clock else {
            return Ok(());
        };
        if map.wire(id).is_some() {
            return Ok(());
        }
        let name = clocks
            .name_of(id)
            .map_or_else(|| format!("clock #{}", id.index()), str::to_owned);
        Err(RegistrationError::UnknownClock(name.into()))
    }

    fn plan_live_clock_remap(
        &self,
        next: &ClockWireSnapshot,
        skip_name: Option<DimName>,
    ) -> Result<Vec<(usize, ClockBinding)>, RegistrationError> {
        let mut remapped = Vec::new();
        for (idx, row) in self.levels.rows().iter().enumerate() {
            if row.state != HubRowState::Live || Some(row.key) == skip_name {
                continue;
            }
            let Some(old_id) = row.binding else {
                continue;
            };
            let name = self.clocks.name_of(old_id).ok_or_else(|| {
                RegistrationError::UnknownClock(format!("clock #{}", old_id.index()).into())
            })?;
            let new_id = next
                .resolve_name(name)
                .ok_or_else(|| RegistrationError::UnknownClock(name.into()))?;
            Self::check_clock_bound(next, Some(new_id))?;
            if !next.ready(Some(new_id)) {
                return Err(RegistrationError::UnknownClock(name.into()));
            }
            remapped.push((idx, Some(new_id)));
        }
        Ok(remapped)
    }

    /// Validates `seed` for a row bound to `clock` and builds its clock state: a changed layout's candidate is complete and held aside, and only an unchanged layout refreshes its live rows in place.
    fn prepare_clocks(
        &mut self,
        seed: ClockSeed<'_, impl Fn(ClockId) -> (i64, f32, f32)>,
        clock: ClockBinding,
        skip_name: Option<DimName>,
    ) -> Result<PreparedClocks, RegistrationError> {
        let ClockSeed { key, layout, fill } = seed;
        if key.hub != self.identity() || key.layout != layout.id() {
            return Err(RegistrationError::Clocks(
                ClockPublishError::LayoutMismatch {
                    expected: layout.id(),
                    got: key.layout,
                },
            ));
        }
        let not_ready = || RegistrationError::Clocks(ClockPublishError::MissingOverworld);
        if self
            .clocks
            .map()
            .is_some_and(|map| map.layout() == layout.id())
        {
            Self::check_clock_bound(&self.clocks, clock)?;
            self.publish_clocks(key, layout, fill)
                .map_err(RegistrationError::Clocks)?;
            return if self.clocks.ready(clock) {
                Ok(PreparedClocks::Live)
            } else {
                Err(not_ready())
            };
        }
        let next = ClockWireSnapshot::candidate(layout, &self.sync, key, fill)
            .map_err(RegistrationError::Clocks)?;
        Self::check_clock_bound(&next, clock)?;
        if !next.ready(clock) {
            return Err(not_ready());
        }
        let _ = self.plan_live_clock_remap(&next, skip_name)?;
        Ok(PreparedClocks::Replace(Box::new(next)))
    }

    /// Binds `level` to `clock`; an unbound clock is refused and the row keeps its binding.
    pub fn bind_level_clock(
        &mut self,
        level: HubLevelId,
        clock: ClockBinding,
    ) -> Result<(), RegistrationError> {
        Self::check_clock_bound(&self.clocks, clock)?;
        self.levels
            .row_any_mut(level)
            .expect("the caller holds an id this hub handed out")
            .binding = clock;
        Ok(())
    }

    /// The one validated publication of a level row at startup: [`Self::prepare_row`], then [`Self::commit_prepared_row`]. Any refusal publishes nothing.
    pub fn register_row(
        &mut self,
        name: DimName,
        instance: LevelInstance,
        seed: ClockSeed<'_, impl Fn(ClockId) -> (i64, f32, f32)>,
        clock: ClockBinding,
    ) -> Result<HubLevelId, RegistrationError> {
        let prepared = self.prepare_row(name, seed, clock)?;
        Ok(self.commit_prepared_row(prepared, instance))
    }

    /// Validates a row for `name` and readies its clock snapshot without touching any row: the wire map resolves (Overworld mandatory), the binding is checked and the snapshot of `seed` is built, so the committed row never goes live over empty clocks. A refusal leaves every live snapshot as it was.
    pub fn prepare_row(
        &mut self,
        name: DimName,
        seed: ClockSeed<'_, impl Fn(ClockId) -> (i64, f32, f32)>,
        clock: ClockBinding,
    ) -> Result<PreparedRow, RegistrationError> {
        let (dimension_type, shape) = self.level_facts(name)?;
        let clocks = self.prepare_clocks(seed, clock, Some(name))?;
        Ok(PreparedRow {
            name,
            dimension_type,
            shape,
            clock,
            clocks,
            hub: self.identity(),
            sync: self.sync_generation,
        })
    }

    /// Publishes a prepared row live for `instance` at once: a known name keeps its slot under a new `row_gen`. Call it with no hub change since `prepare_row`; callback-free and infallible.
    pub fn commit_prepared_row(
        &mut self,
        prepared: PreparedRow,
        instance: LevelInstance,
    ) -> HubLevelId {
        debug_assert!(
            prepared.hub == self.identity() && prepared.sync == self.sync_generation,
            "a prepared row outlived its hub's negotiated registries"
        );
        let PreparedRow {
            name,
            dimension_type,
            shape,
            clock,
            clocks,
            ..
        } = prepared;
        if let PreparedClocks::Replace(next) = clocks {
            let remapped = self
                .plan_live_clock_remap(&next, Some(name))
                .expect("live bindings stayed valid between prepare_row and commit_prepared_row");
            self.install_clocks(next, remapped);
        }
        let id = match self.level_ids.get(name.id()) {
            Some(&old) => {
                self.levels
                    .rebind_at(old.index(), dimension_type, shape, HubRowState::Live)
            }
            None => self.levels.push(HubLevel::new(
                name,
                dimension_type,
                shape,
                HubRowState::Live,
            )),
        };
        let row = self
            .levels
            .row_any_mut(id)
            .expect("the row was just committed");
        row.instance = Some(instance);
        row.binding = clock;
        self.level_ids.insert(name.id(), id);
        id
    }

    /// Retires the row `id` names whatever its state, once its level's lifetime ended: its `row_gen` never resolves again, so no lookup accepts it. A stale or retired id retires nothing.
    pub fn retire_row(&mut self, id: HubLevelId) {
        if let Some(row) = self.levels.row_any_mut(id)
            && row.state != HubRowState::Quarantined
        {
            Self::quarantine(row);
        }
    }

    fn quarantine(row: &mut HubLevel) {
        row.state = HubRowState::Quarantined;
        row.row_gen = row
            .row_gen
            .checked_add(1)
            .expect("hub row generations exhausted");
    }

    /// Stages `name`'s row for `instance` from the hub's own level configuration (§3.3 open step 3): views, tracking and joins skip it until `commit_row`. It takes the same clock-ready `seed` as [`Self::prepare_row`], and a changed layout's snapshot installs only at `commit_row`.
    pub fn stage_row(
        &mut self,
        name: DimName,
        instance: LevelInstance,
        seed: ClockSeed<'_, impl Fn(ClockId) -> (i64, f32, f32)>,
        clock: ClockBinding,
    ) -> Result<HubLevelId, RegistrationError> {
        let (dimension_type, shape) = self.level_facts(name)?;
        let staged_layout = seed.layout.id();
        let binding_name = match clock {
            None => None,
            Some(id) => {
                if id.index() >= seed.layout.len() {
                    return Err(RegistrationError::UnknownClock(
                        format!("clock #{}", id.index()).into(),
                    ));
                }
                Some(Box::from(seed.layout.name(id)))
            }
        };
        let clocks = self.prepare_clocks(seed, clock, Some(name))?;
        let id = match self.level_ids.get(name.id()) {
            Some(&old) => {
                self.levels
                    .rebind_at(old.index(), dimension_type, shape, HubRowState::Staged)
            }
            None => self.levels.push(HubLevel::new(
                name,
                dimension_type,
                shape,
                HubRowState::Staged,
            )),
        };
        let row = self
            .levels
            .row_any_mut(id)
            .expect("the row was just staged");
        row.instance = Some(instance);
        row.binding = clock;
        self.level_ids.insert(name.id(), id);
        self.staged_clocks
            .retain(|(staged, _)| staged.index() != id.index());
        let replace = match clocks {
            PreparedClocks::Live => None,
            PreparedClocks::Replace(next) => Some(next),
        };
        self.staged_clocks.push((
            id,
            StagedClocks {
                layout: staged_layout,
                binding_name,
                replace,
            },
        ));
        Ok(id)
    }

    fn take_staged_clocks(&mut self, id: HubLevelId) -> Option<StagedClocks> {
        let at = self
            .staged_clocks
            .iter()
            .position(|(staged, _)| *staged == id)?;
        Some(self.staged_clocks.swap_remove(at).1)
    }

    /// Publishes a staged row (`Staged -> Live`) with the clock snapshot it was staged with; callback-free.
    pub fn commit_row(&mut self, id: HubLevelId) -> Result<(), RowRefused> {
        let (row_key, row_binding) = match self.levels.row_any(id) {
            None => return Err(RowRefused::Stale),
            Some(row) if row.state != HubRowState::Staged => {
                return Err(RowRefused::NotStaged(row.state));
            }
            Some(row) => (row.key, row.binding),
        };
        let staged_at = self
            .staged_clocks
            .iter()
            .position(|(staged, _)| *staged == id);
        if let Some(at) = staged_at {
            if let Some(next) = self.staged_clocks[at].1.replace.as_deref() {
                if next.check_remap(&self.sync).is_err()
                    || Self::check_clock_bound(next, row_binding).is_err()
                    || !next.ready(row_binding)
                {
                    return Err(RowRefused::ClockConflict);
                }
                let remapped = self
                    .plan_live_clock_remap(next, Some(row_key))
                    .map_err(|_| RowRefused::ClockConflict)?;
                let next = self
                    .staged_clocks
                    .swap_remove(at)
                    .1
                    .replace
                    .expect("checked staged replacement snapshot");
                self.install_clocks(next, remapped);
                self.levels
                    .row_any_mut(id)
                    .expect("validated staged row")
                    .state = HubRowState::Live;
                return Ok(());
            }
            if self.clocks.check_remap(&self.sync).is_err() {
                return Err(RowRefused::ClockConflict);
            }
            let same_layout = self
                .clocks
                .map()
                .is_some_and(|map| map.layout() == self.staged_clocks[at].1.layout);
            let final_binding = if same_layout {
                if Self::check_clock_bound(&self.clocks, row_binding).is_err()
                    || !self.clocks.ready(row_binding)
                {
                    return Err(RowRefused::ClockConflict);
                }
                row_binding
            } else {
                match self.staged_clocks[at].1.binding_name.as_deref() {
                    None => {
                        if !self.clocks.ready(None) {
                            return Err(RowRefused::ClockConflict);
                        }
                        None
                    }
                    Some(name) => {
                        let new_id = self
                            .clocks
                            .resolve_name(name)
                            .ok_or(RowRefused::ClockConflict)?;
                        if Self::check_clock_bound(&self.clocks, Some(new_id)).is_err()
                            || !self.clocks.ready(Some(new_id))
                        {
                            return Err(RowRefused::ClockConflict);
                        }
                        Some(new_id)
                    }
                }
            };
            self.staged_clocks.swap_remove(at);
            let row = self.levels.row_any_mut(id).expect("validated staged row");
            row.binding = final_binding;
            row.state = HubRowState::Live;
            return Ok(());
        }
        if self.clocks.check_remap(&self.sync).is_err()
            || Self::check_clock_bound(&self.clocks, row_binding).is_err()
            || !self.clocks.ready(row_binding)
        {
            return Err(RowRefused::ClockConflict);
        }
        self.levels
            .row_any_mut(id)
            .expect("validated staged row")
            .state = HubRowState::Live;
        Ok(())
    }

    /// Retires a staged row that never published (`Staged -> Quarantined`); its `row_gen` never resolves again.
    pub fn quarantine_row(&mut self, id: HubLevelId) -> Result<(), RowRefused> {
        let row = self.levels.row_any_mut(id).ok_or(RowRefused::Stale)?;
        match row.state {
            HubRowState::Staged => Self::quarantine(row),
            state => return Err(RowRefused::NotStaged(state)),
        }
        drop(self.take_staged_clocks(id));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::hub::clock_sync::ClockSyncKey;
    use sunrise_world::clock_layout::ClockLayout;

    fn clock_hub(clocks: &[&str]) -> Hub {
        let mut sync = SyncData::empty();
        sync.dynamic.registries.insert(
            "minecraft:dimension_type".into(),
            [
                "minecraft:overworld",
                "minecraft:the_nether",
                "minecraft:the_end",
            ]
            .into_iter()
            .map(|n| (n.to_owned(), None))
            .collect(),
        );
        sync.dynamic.registries.insert(
            "minecraft:world_clock".into(),
            clocks.iter().map(|n| ((*n).to_owned(), None)).collect(),
        );
        let (hub, _rx, _slab) = super::super::tests::hub_with_sync(sync);
        hub
    }

    fn seed<'a>(
        hub: &Hub,
        layout: &'a ClockLayout,
        clocks_gen: u64,
    ) -> ClockSeed<'a, impl Fn(ClockId) -> (i64, f32, f32) + 'a> {
        ClockSeed {
            key: ClockSyncKey {
                hub: hub.identity(),
                world: 1,
                layout: layout.id(),
                clocks: clocks_gen,
                advance_time: true,
                wire: hub.sync_generation(),
            },
            layout,
            fill: move |id| match layout.name(id) {
                "minecraft:overworld" => (100, 0.0, 1.0),
                "minecraft:the_end" => (200, 0.0, 1.0),
                "demo:a" => (300, 0.0, 1.0),
                "demo:z" => (400, 0.0, 1.0),
                _ => (500, 0.0, 1.0),
            },
        }
    }

    #[test]
    fn replacing_clock_layout_remaps_existing_live_bindings_atomically() {
        let mut hub = clock_hub(&[
            "minecraft:overworld",
            "minecraft:the_end",
            "demo:a",
            "demo:z",
        ]);
        let l1 = ClockLayout::new([Box::from("demo:z")]);
        let z1 = l1.resolve("demo:z").unwrap();
        let ow = hub
            .register_row(
                DimName::OVERWORLD,
                LevelInstance::new(1).unwrap(),
                seed(&hub, &l1, 1),
                Some(z1),
            )
            .unwrap();
        assert_eq!(hub.levels[ow].binding, Some(z1));
        assert_eq!(hub.clock_row(z1).unwrap().total_ticks, 400);

        let l2 = ClockLayout::new([Box::from("demo:a"), Box::from("demo:z")]);
        let a2 = l2.resolve("demo:a").unwrap();
        let z2 = l2.resolve("demo:z").unwrap();
        assert_ne!(z1, z2);
        let nether = hub
            .register_row(
                DimName::NETHER,
                LevelInstance::new(2).unwrap(),
                seed(&hub, &l2, 2),
                Some(a2),
            )
            .unwrap();

        assert_eq!(hub.levels[ow].binding, Some(z2));
        assert_eq!(hub.clocks.name_of(z2), Some("demo:z"));
        assert_eq!(hub.clock_row(z2).unwrap().total_ticks, 400);
        assert_eq!(hub.levels[nether].binding, Some(a2));
        assert_eq!(hub.clock_row(a2).unwrap().total_ticks, 300);
    }

    #[test]
    fn replacing_clock_layout_refuses_when_existing_live_clock_is_missing() {
        let mut hub = clock_hub(&[
            "minecraft:overworld",
            "minecraft:the_end",
            "demo:a",
            "demo:z",
        ]);
        let l1 = ClockLayout::new([Box::from("demo:z")]);
        let z1 = l1.resolve("demo:z").unwrap();
        let ow = hub
            .register_row(
                DimName::OVERWORLD,
                LevelInstance::new(1).unwrap(),
                seed(&hub, &l1, 1),
                Some(z1),
            )
            .unwrap();

        let l2 = ClockLayout::new([Box::from("demo:a")]);
        let a2 = l2.resolve("demo:a").unwrap();
        let err = hub
            .prepare_row(DimName::NETHER, seed(&hub, &l2, 2), Some(a2))
            .err()
            .expect("dropping a live clock must be refused");
        assert_eq!(err, RegistrationError::UnknownClock("demo:z".into()));
        assert_eq!(hub.levels[ow].binding, Some(z1));
        assert_eq!(hub.clocks.name_of(z1), Some("demo:z"));
    }

    #[test]
    fn staged_commit_remaps_and_validates_live_rows_across_callback_boundary() {
        let mut hub = clock_hub(&[
            "minecraft:overworld",
            "minecraft:the_end",
            "demo:a",
            "demo:m",
            "demo:z",
        ]);
        let l1 = ClockLayout::new([Box::from("demo:z")]);
        let z1 = l1.resolve("demo:z").unwrap();
        let ow = hub
            .register_row(
                DimName::OVERWORLD,
                LevelInstance::new(1).unwrap(),
                seed(&hub, &l1, 1),
                Some(z1),
            )
            .unwrap();

        let l2 = ClockLayout::new([Box::from("demo:a"), Box::from("demo:z")]);
        let a2 = l2.resolve("demo:a").unwrap();
        let z2 = l2.resolve("demo:z").unwrap();
        let staged = hub
            .stage_row(
                DimName::NETHER,
                LevelInstance::new(2).unwrap(),
                seed(&hub, &l2, 2),
                Some(a2),
            )
            .unwrap();

        // While staged, the live snapshot and existing binding stay on l1.
        assert_eq!(hub.levels[ow].binding, Some(z1));

        // A callback commits a third live row bound to demo:m, which l2 lacks.
        let l3 = ClockLayout::new([Box::from("demo:m"), Box::from("demo:z")]);
        let m3 = l3.resolve("demo:m").unwrap();
        let z3 = l3.resolve("demo:z").unwrap();
        let end = hub
            .register_row(
                DimName::END,
                LevelInstance::new(3).unwrap(),
                seed(&hub, &l3, 3),
                Some(m3),
            )
            .unwrap();
        assert_eq!(hub.levels[ow].binding, Some(z3));
        assert_eq!(hub.levels[end].binding, Some(m3));

        // Committing the stale staged snapshot must refuse without corrupting live rows.
        assert_eq!(hub.commit_row(staged), Err(RowRefused::ClockConflict));
        assert_eq!(hub.levels[ow].binding, Some(z3));
        assert_eq!(hub.levels[end].binding, Some(m3));
        assert_eq!(hub.clocks.name_of(m3), Some("demo:m"));
        assert_eq!(
            hub.levels.row_any(staged).unwrap().state,
            HubRowState::Staged
        );

        // Quarantining the refused row and staging a compatible layout remaps all live rows.
        hub.quarantine_row(staged).unwrap();
        let l4 = ClockLayout::new([
            Box::from("demo:a"),
            Box::from("demo:m"),
            Box::from("demo:z"),
        ]);
        let a4 = l4.resolve("demo:a").unwrap();
        let m4 = l4.resolve("demo:m").unwrap();
        let z4 = l4.resolve("demo:z").unwrap();
        let staged2 = hub
            .stage_row(
                DimName::NETHER,
                LevelInstance::new(4).unwrap(),
                seed(&hub, &l4, 4),
                Some(a4),
            )
            .unwrap();
        assert_ne!(z2, z4);
        hub.commit_row(staged2).unwrap();
        assert_eq!(hub.levels[ow].binding, Some(z4));
        assert_eq!(hub.levels[end].binding, Some(m4));
        assert_eq!(hub.levels[staged2].binding, Some(a4));
        assert_eq!(hub.clocks.name_of(z4), Some("demo:z"));
    }

    #[test]
    fn staged_row_without_replacement_remaps_if_live_layout_shifts_before_commit() {
        let mut hub = clock_hub(&[
            "minecraft:overworld",
            "minecraft:the_end",
            "demo:a",
            "demo:z",
        ]);
        let l1 = ClockLayout::new([Box::from("demo:z")]);
        let z1 = l1.resolve("demo:z").unwrap();
        let _ow = hub
            .register_row(
                DimName::OVERWORLD,
                LevelInstance::new(1).unwrap(),
                seed(&hub, &l1, 1),
                Some(ClockId::OVERWORLD),
            )
            .unwrap();

        let staged = hub
            .stage_row(
                DimName::NETHER,
                LevelInstance::new(2).unwrap(),
                seed(&hub, &l1, 2),
                Some(z1),
            )
            .unwrap();

        let l2 = ClockLayout::new([Box::from("demo:a"), Box::from("demo:z")]);
        let a2 = l2.resolve("demo:a").unwrap();
        let z2 = l2.resolve("demo:z").unwrap();
        let _end = hub
            .register_row(
                DimName::END,
                LevelInstance::new(3).unwrap(),
                seed(&hub, &l2, 3),
                Some(a2),
            )
            .unwrap();

        hub.commit_row(staged).unwrap();
        assert_eq!(hub.levels[staged].binding, Some(z2));
        assert_eq!(hub.clocks.name_of(z2), Some("demo:z"));
        assert_eq!(hub.clock_row(z2).unwrap().total_ticks, 400);
    }

    #[test]
    fn stage_row_rejects_out_of_layout_clock_id_without_panicking() {
        let mut hub = clock_hub(&["minecraft:overworld", "minecraft:the_end", "demo:z"]);
        let builtin = ClockLayout::builtin();
        let with_z = ClockLayout::new([Box::from("demo:z")]);
        let foreign_id = with_z.resolve("demo:z").unwrap();

        assert!(matches!(
            hub.stage_row(
                DimName::OVERWORLD,
                LevelInstance::new(1).unwrap(),
                seed(&hub, &builtin, 1),
                Some(ClockId::NONE),
            ),
            Err(RegistrationError::UnknownClock(_))
        ));
        assert!(matches!(
            hub.stage_row(
                DimName::OVERWORLD,
                LevelInstance::new(2).unwrap(),
                seed(&hub, &builtin, 2),
                Some(foreign_id),
            ),
            Err(RegistrationError::UnknownClock(_))
        ));
    }

    #[test]
    fn commit_row_refuses_staged_replacement_when_replace_sync_moves_staged_clock_wire_id() {
        let mut hub = clock_hub(&["minecraft:overworld", "minecraft:the_end", "demo:z"]);
        let builtin = ClockLayout::builtin();
        let _ow = hub
            .register_row(
                DimName::OVERWORLD,
                LevelInstance::new(1).unwrap(),
                seed(&hub, &builtin, 1),
                Some(ClockId::OVERWORLD),
            )
            .unwrap();

        let with_z = ClockLayout::new([Box::from("demo:z")]);
        let z = with_z.resolve("demo:z").unwrap();
        let staged = hub
            .stage_row(
                DimName::NETHER,
                LevelInstance::new(2).unwrap(),
                seed(&hub, &with_z, 2),
                Some(z),
            )
            .unwrap();

        let mut moved = SyncData::empty();
        moved.dynamic.registries.insert(
            "minecraft:dimension_type".into(),
            [
                "minecraft:overworld",
                "minecraft:the_nether",
                "minecraft:the_end",
            ]
            .into_iter()
            .map(|n| (n.to_owned(), None))
            .collect(),
        );
        moved.dynamic.registries.insert(
            "minecraft:world_clock".into(),
            [
                "minecraft:overworld",
                "minecraft:the_end",
                "demo:a",
                "demo:z",
            ]
            .into_iter()
            .map(|n| (n.to_owned(), None))
            .collect(),
        );
        assert_eq!(hub.replace_sync(std::sync::Arc::new(moved)), Ok(()));

        assert_eq!(hub.commit_row(staged), Err(RowRefused::ClockConflict));
        assert_eq!(
            hub.levels.row_any(staged).unwrap().state,
            HubRowState::Staged
        );
        assert!(hub.clock_row(z).is_none());

        hub.quarantine_row(staged).unwrap();
        let restaged = hub
            .stage_row(
                DimName::NETHER,
                LevelInstance::new(3).unwrap(),
                seed(&hub, &with_z, 3),
                Some(z),
            )
            .unwrap();
        hub.commit_row(restaged).unwrap();
        assert_eq!(hub.clock_row(z).unwrap().clock, 3);
    }
}
