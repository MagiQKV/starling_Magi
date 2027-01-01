//! Leave notices owed by a level lifetime, delivered at safe boundaries only (I-SET.8); R-A has no producers.
use crate::game::ServerGame;
use crate::game::server_side::ServerTurn;
use std::cell::Cell;
use sunrise_gameplay_common::game::native_hooks::entity_leave_level::GameHooks as _;
use sunrise_gameplay_common::game::transactions::LevelKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum DrainReport {
    Drained(u32),
    Deferred,
    Reentrant,
    Empty,
}

thread_local! {
    static DRAINS: Cell<u32> = const { Cell::new(0) };
}

/// One drain in progress on this thread; guards against reentrant drains and closes during leave hooks.
struct DrainGuard;

impl DrainGuard {
    fn enter() -> Self {
        DRAINS.with(|depth| depth.set(depth.get() + 1));
        Self
    }

    fn active() -> bool {
        DRAINS.with(Cell::get) > 0
    }
}

impl Drop for DrainGuard {
    fn drop(&mut self) {
        DRAINS.with(|depth| depth.set(depth.get() - 1));
    }
}

/// A leave hook is running on this thread: a close started from it is refused before any step runs.
pub(in crate::game) fn departures_draining() -> bool {
    DrainGuard::active()
}

fn kind_name(record: sunrise_sim::store::departures::LiveRecord) -> Option<mod_api::RegistryName> {
    mod_api::__private::entity_type_key_id(record.kind)
}

fn take_live_entity(lp: &mut ServerTurn, id: u32) -> bool {
    if let Ok(i) = lp.common.lv.persist.live.binary_search_by_key(&id, |l| l.0) {
        lp.common.lv.persist.live.remove(i);
        true
    } else {
        false
    }
}

impl ServerGame<'_> {
    fn stage_pending_departures(&mut self, lp: &mut ServerTurn, instance: u64) -> bool {
        if !lp.common.lv.store.departures().released().is_empty() {
            self.server
                .pending_departures
                .entry(instance)
                .or_default()
                .extend(lp.common.lv.store.departures_mut().drain_released());
        }
        self.server
            .pending_departures
            .get(&instance)
            .is_some_and(|queue| !queue.is_empty())
    }

    fn pop_pending_departure(
        &mut self,
        instance: u64,
    ) -> Option<sunrise_sim::store::departures::DepartureEvent> {
        let event = self
            .server
            .pending_departures
            .get_mut(&instance)
            .and_then(std::collections::VecDeque::pop_front);
        if self
            .server
            .pending_departures
            .get(&instance)
            .is_some_and(std::collections::VecDeque::is_empty)
        {
            self.server.pending_departures.remove(&instance);
        }
        event
    }

    /// Tells the installed level's owed departures, each at most once, in removal order.
    pub(in crate::game) fn drain_departures(&mut self, lp: &mut ServerTurn) -> DrainReport {
        if DrainGuard::active() {
            return DrainReport::Reentrant;
        }
        if !self.common.transactions.is_empty() {
            return DrainReport::Deferred;
        }
        let key = LevelKey::of(&lp.common.lv);
        if !self.stage_pending_departures(lp, key.instance) {
            return DrainReport::Empty;
        }
        let _guard = DrainGuard::enter();
        let mut told = 0;
        while let Some(event) = self.pop_pending_departure(key.instance) {
            let record = event.record();
            let id = record.id.wire() as u32;
            if take_live_entity(lp, id)
                && let Some(kind) = kind_name(record)
            {
                self.native_entity_leave_level(lp, key.dim.id(), id, &kind);
                told += 1;
            }
            if lp.common.lv.instance_id() != key.instance {
                log::error!(
                    "a leave hook left {} installed elsewhere; the rest wait",
                    key.dim.id()
                );
                return DrainReport::Deferred;
            }
            self.stage_pending_departures(lp, key.instance);
        }
        DrainReport::Drained(told)
    }

    /// Stop and faulted-close only: drains released departures with each hook in its own `catch_unwind`.
    pub(in crate::game) fn drain_departures_contained(
        &mut self,
        lp: &mut ServerTurn,
        key: LevelKey,
    ) -> DrainReport {
        if lp.common.lv.instance_id() != key.instance {
            return DrainReport::Deferred;
        }
        if !self.stage_pending_departures(lp, key.instance) {
            return DrainReport::Empty;
        }
        let _guard = DrainGuard::enter();
        let mut told = 0;
        while let Some(event) = self.pop_pending_departure(key.instance) {
            let record = event.record();
            let id = record.id.wire() as u32;
            if take_live_entity(lp, id)
                && let Some(kind) = kind_name(record)
            {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.native_entity_leave_level(lp, key.dim.id(), id, &kind);
                }));
                told += u32::from(outcome.is_ok());
            }
            if lp.common.lv.instance_id() != key.instance {
                log::error!(
                    "a leave hook left {} installed elsewhere during its close",
                    key.dim.id()
                );
                return DrainReport::Deferred;
            }
            self.stage_pending_departures(lp, key.instance);
        }
        DrainReport::Drained(told)
    }
}
