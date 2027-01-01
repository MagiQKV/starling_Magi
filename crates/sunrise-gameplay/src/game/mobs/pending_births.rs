//! The engine side of pending children for `mob_split` and `baby_entity_spawn`:
//! constructs the children on the stack, lends them to listeners via scoped editors
//! (`SplitChildList` / `BabyChildSlot`), and inserts whatever survives in order if not cancelled.
//!
//! Nothing here replays construction or draws randomness: a cancel or empty output keeps every
//! draw construction already made and spawns no child, and unwinding drops pending state via RAII.

use super::native_pending_children::{BabyChildSlot, ChildConstraint, PendingMob, SplitChildList};
use crate::game::ServerGame;
use crate::game::server_side::lan_entities::{advance_entity_id_counter, commit_next_entity_id};
use crate::game::server_side::natural_spawning::NewMob;
use mod_api::{BabyEntitySpawnChild, MobSplitChildren, UnspawnedMob, UnspawnedMobError};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use sunrise_sim::{
    mobs::{Mob, MobSyncedRef},
    store::base::EntityBase,
};

static NEXT_CHILD_ACTION: AtomicU64 = AtomicU64::new(1);

/// Result of dispatching `baby_entity_spawn`: distinguishes cancellation (which resets both
/// parents per NeoForge's `Animal.spawnChildFromBreeding` / `Fox.FoxBreedGoal.breed`) from
/// an uncanceled empty slot (which skips breeding finalization without resetting parents).
pub(in crate::game::server_side) enum BreedOutcome {
    Accepted(Option<(PendingMob, u64)>),
    Cancelled,
}

impl ServerGame<'_> {
    /// Run construction with the holder reachable, but retire only this unpublished mob's
    /// metadata if dispatch unwinds. Unrelated Host writes stay in the level.
    pub(in crate::game::server_side) fn initialize_unpublished_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
    ) {
        let run = catch_unwind(AssertUnwindSafe(|| {
            self.initialize_entity(lp, mod_api::Holder::Entity(id), kind);
        }));
        if let Err(panic) = run {
            self.forget_entity(lp, id);
            resume_unwind(panic);
        }
    }

    /// Move constructor state out of the level before lending a proposed child. Dropping
    /// the owned value now discards just this child's unpublished data.
    fn stash_pending_child(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        new: NewMob,
        action: u64,
    ) -> PendingMob {
        let NewMob {
            base,
            cold,
            mob,
            synced,
            ..
        } = new;
        let id = base.id.get();
        let uuid = Some(base.uuid);
        let (attachments, initialized) = self.take_pending_state(lp, id);
        PendingMob {
            mob,
            base,
            cold,
            synced,
            uuid,
            attachments,
            initialized,
            origin_reservation: Some((action, id)),
            dimension: lp.common.lv.dim(),
            resources: self.common.res.clone(),
            attributes: self.common.motion.attributes().clone(),
        }
    }

    fn take_pending_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> (sunrise_mod_runtime::attachments::Attachments, bool) {
        let mut attachments = self
            .common
            .entity_attachments
            .remove(&id)
            .unwrap_or_default();
        attachments.unbind_index();
        let initialized = self
            .common
            .entity_initialization
            .initialized
            .remove(&mod_api::Holder::Entity(id));
        self.forget_entity(lp, id);
        (attachments, initialized)
    }

    /// Reborrow the active server Host through the scoped editor to run the constructor now,
    /// not if and when the caller puts this detached mob in a slot or list.
    pub(in crate::game) fn initialize_pending_child(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        child: UnspawnedMob,
        action: u64,
    ) -> Result<UnspawnedMob, UnspawnedMobError> {
        let mut child = child
            .into_any()
            .downcast::<PendingMob>()
            .map_err(|_| UnspawnedMobError::Invalid)?;
        if child.dimension != lp.common.lv.dim() || child.origin_reservation.is_some() {
            return Err(UnspawnedMobError::Invalid);
        }
        let id = self
            .server
            .next_entity
            .checked_add(1)
            .ok_or(UnspawnedMobError::Unsupported)?;
        self.server.next_entity = id;
        let kind = sunrise_gameplay_common::game::native_hooks::mob_kind(&child.mob);
        self.initialize_unpublished_mob(lp, id, &kind);
        (child.attachments, child.initialized) = self.take_pending_state(lp, id);
        child.origin_reservation = Some((action, id));
        Ok(UnspawnedMob::new(child))
    }

    /// Publish one pending child's constructor state immediately before it is offered to the level.
    pub(in crate::game::server_side) fn issue_pending_child(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        child: PendingMob,
        action: u64,
    ) -> NewMob {
        let PendingMob {
            mob,
            synced,
            mut base,
            cold,
            attachments,
            initialized,
            origin_reservation,
            ..
        } = child;
        // Reuse the ID only in its originating action; a child reattached elsewhere gets a fresh one.
        let reused = origin_reservation
            .filter(|&(origin, id)| {
                origin == action
                    && mod_api::EntityId::new(id)
                        .is_none_or(|eid| lp.common.lv.store.by_id(eid).is_none())
                    && !self.common.entity_attachments.contains_key(&id)
                    && self.mob_key_by_id(lp, id).is_none()
            })
            .map(|(_, id)| id);
        let id = match reused {
            Some(id) => id,
            None => commit_next_entity_id(&mut self.server.next_entity),
        };
        base.id = mod_api::EntityId::new(id).expect("an issued entity id is nonzero");
        if !attachments.is_empty() {
            self.common
                .entity_attachments
                .entry(id)
                .or_default()
                .replace_contents(attachments);
        }
        if initialized {
            self.common
                .entity_initialization
                .initialized
                .insert(mod_api::Holder::Entity(id));
        }
        NewMob {
            base,
            cold,
            mob,
            synced,
            rides: Vec::new(),
            created: Vec::new(),
        }
    }

    /// Construct each original split proposal, including its own UUID and the parent's yaw draw.
    fn split_proposal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dying: &mut Mob,
        dying_base: &EntityBase,
        dying_synced: MobSyncedRef<'_>,
        index: u32,
        action: u64,
    ) -> Option<PendingMob> {
        advance_entity_id_counter(&mut self.server.next_entity);
        let id = self.server.next_entity;
        let (random, uuid) = sunrise_sim::mobs::living_random();
        let mut child = Self::unadmitted_mob(
            id,
            uuid,
            dying_base.position(),
            Mob::with_random(dying.kind.clone(), 0.0, random),
        )?;
        let kind = &dying.kind.id;
        self.initialize_unpublished_mob(lp, id, kind);
        sunrise_sim::mobs::cube::split_child(
            dying,
            dying_base,
            dying_synced,
            &mut child.mob,
            &mut child.base,
            &mut child.synced,
            index,
        );
        Some(self.stash_pending_child(lp, child, action))
    }

    /// NeoForge's `AbstractCubeMob.remove` collects the whole proposal list before admission.
    /// The unedited list fits inline; only a split listener needs a growable list.
    pub fn split_cube_children(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dying: &mut Mob,
        base: &EntityBase,
        dying_synced: MobSyncedRef<'_>,
    ) {
        let drawn = sunrise_sim::mobs::cube::split_count(dying);
        let action = NEXT_CHILD_ACTION.fetch_add(1, Ordering::Relaxed);
        let mob_type = dying.kind.clone();
        let kind = &mob_type.id;
        if !mod_api::__private::listened(mod_api::HookId::MobSplit) {
            // AbstractCubeMob.getSplitCount yields 2–4; SulfurCube.getSplitCount yields 0 or 2.
            let mut proposals: [Option<PendingMob>; 4] = std::array::from_fn(|_| None);
            for i in 0..drawn {
                proposals[i as usize] =
                    self.split_proposal(lp, dying, base, dying_synced, i, action);
            }
            self.admit_split_children(lp, proposals.into_iter().flatten(), action);
            return;
        }
        let dimension = lp.common.lv.dim();
        let resources = self.common.res.clone();
        let attributes = self.common.motion.attributes().clone();
        let (parent, size) = (base.id.get(), dying.extra.size);
        let mut pending = (0..drawn)
            .filter_map(|i| self.split_proposal(lp, dying, base, dying_synced, i, action))
            .collect();
        let mut cancel = false;
        {
            let mut editor = SplitChildList {
                action,
                children: &mut pending,
                resources,
                attributes,
                dimension,
            };
            self.native_mob_split(
                lp,
                mod_api::__private::MobSplitCall {
                    dimension: dimension.id(),
                    parent,
                    kind,
                    size,
                    child_size: size / 2,
                    children: MobSplitChildren::new(&mut editor),
                    cancel: &mut cancel,
                },
            );
        }
        #[cfg(any(test, feature = "test-support"))]
        escaping_fault::reach(escaping_fault::At::SplitDispatched, parent);
        if !cancel {
            self.admit_split_children(lp, pending, action);
        }
    }

    fn admit_split_children(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        children: impl IntoIterator<Item = PendingMob>,
        action: u64,
    ) {
        for child in children {
            // A failure admitting one child leaves earlier joins alone and drops the rest
            // with their unpublished state, with no state on the level to clean up.
            let NewMob {
                base,
                cold,
                mob,
                synced,
                rides,
                ..
            } = self.issue_pending_child(lp, child, action);
            let id = base.id.get();
            let key = self.admit_new_mob_with_synced(lp, base, cold, mob, &synced);
            self.seat_pending_rides(lp, &rides);
            if self.announce_fresh_join(lp, key, id) {
                self.lan_add_joined(lp, key);
            }
        }
    }

    /// Hold the child off-table through breeding credit and any preceding admissions.
    pub(in crate::game::server_side) fn stash_breeding_child(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        child: NewMob,
    ) -> (PendingMob, u64) {
        let action = NEXT_CHILD_ACTION.fetch_add(1, Ordering::Relaxed);
        (self.stash_pending_child(lp, child, action), action)
    }

    /// `Animal.spawnChildFromBreeding` / `Fox.FoxBreedGoal.breed` once the proposed `baby`
    /// (if any) is constructed: lends it in a stack-local optional slot to `baby_entity_spawn`
    /// listeners and distinguishes cancellation from an uncanceled empty slot.
    pub(in crate::game::server_side) fn breed_with_listeners(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        parent: u32,
        partner: u32,
        player: (Option<u128>, Option<i32>),
        baby: Option<NewMob>,
        constraint: ChildConstraint,
    ) -> BreedOutcome {
        let dimension = lp.common.lv.dim();
        let resources = self.common.res.clone();
        let attributes = self.common.motion.attributes().clone();
        let action = NEXT_CHILD_ACTION.fetch_add(1, Ordering::Relaxed);
        let mut slot = baby.map(|baby| self.stash_pending_child(lp, baby, action));
        let mut cancel = false;
        {
            let mut editor = BabyChildSlot {
                action,
                slot: &mut slot,
                resources,
                attributes,
                dimension,
                constraint,
            };
            self.native_baby_entity_spawn(
                lp,
                mod_api::__private::BabyEntitySpawnCall {
                    dimension: dimension.id(),
                    parent,
                    partner,
                    player: player.0,
                    player_entity_id: player.1,
                    child: BabyEntitySpawnChild::new(&mut editor),
                    cancel: &mut cancel,
                },
            );
        }
        #[cfg(any(test, feature = "test-support"))]
        escaping_fault::reach(escaping_fault::At::BabyDispatched, parent);
        if cancel {
            return BreedOutcome::Cancelled;
        }
        BreedOutcome::Accepted(slot.map(|kept| (kept, action)))
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod escaping_fault {
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum At {
        Constructed,
        Admission,
        SplitDispatched,
        BabyDispatched,
    }

    thread_local! {
        static ARMED: Cell<Option<(At, u32)>> = const { Cell::new(None) };
    }

    /// Fail at an engine checkpoint, not from inside a mod callback. The unique payload
    /// lets the fixture distinguish an exercised cleanup path from an unrelated assertion.
    pub(in crate::game) fn reach(at: At, id: u32) {
        if ARMED.get() == Some((at, id)) {
            ARMED.set(None);
            resume_unwind(Box::new((at, id)));
        }
    }

    pub fn expect(at: At, id: u32, run: impl FnOnce()) {
        let previous = ARMED.replace(Some((at, id)));
        let result = catch_unwind(AssertUnwindSafe(run));
        ARMED.set(previous);
        let payload = result.expect_err("engine checkpoint did not unwind");
        assert_eq!(payload.downcast_ref::<(At, u32)>(), Some(&(at, id)));
    }
}

use sunrise_gameplay_common::game::entity_initialization_common::EntityInitializationCommonGameExt1 as _;
