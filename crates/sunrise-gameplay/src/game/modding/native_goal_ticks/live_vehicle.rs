//! Passenger reads over the mob tick's disjoint live entity loan.
use super::GoalCx;
use crate::game::native_entity_riding::visit_passenger_tree;
use mod_api::{EntityReadError, EntityRef, LivingRef};
use std::ops::ControlFlow;
use sunrise_sim::mobs::{MobRead, part_goals::GoalHost};

impl GoalCx<'_, '_> {
    pub(super) fn r_entity_dismount_location(
        &self,
        vehicle: EntityRef,
        passenger: LivingRef,
    ) -> Option<[f64; 3]> {
        if self.lookup_entity(vehicle.id().get())? != vehicle
            || self.lookup_living(passenger.entity()).is_none()
        {
            return None;
        }
        self.w.goal_host?.mob_dismount_location(
            self.entity_row(vehicle).map(|read| (read.mob, read.base)),
            vehicle.id().get(),
            self.entity_row(passenger.entity()),
            passenger.entity(),
        )
    }
    /// Resolve vehicle links through the loan before asking the game for an
    /// entity that remains in place (such as a player or a boat).
    fn scoped_root_vehicle(&self, entity: EntityRef) -> Option<EntityRef> {
        if self.lookup_entity(entity.id().get())? != entity {
            return None;
        }
        let mut root = entity;
        for _ in 0..64 {
            let vehicle = if self.entity_mob(root).is_some() {
                self.r_entity_vehicle(root)
            } else {
                mod_api::__private::backend_read(self.host, |backend| backend.entity_vehicle(root))
                    .flatten()
            };
            match vehicle {
                Some(vehicle) => root = vehicle,
                None => break,
            }
        }
        Some(root)
    }

    pub(super) fn r_entity_root_vehicle(&self, entity: EntityRef) -> Option<EntityRef> {
        self.scoped_root_vehicle(entity)
    }

    pub(super) fn r_entity_is_passenger_of_same_vehicle(
        &self,
        entity: EntityRef,
        other: EntityRef,
    ) -> Option<bool> {
        Some(self.scoped_root_vehicle(entity)? == self.scoped_root_vehicle(other)?)
    }

    fn passenger_loan(
        &self,
        entity: EntityRef,
    ) -> Result<(MobRead<'_>, &dyn GoalHost), EntityReadError> {
        let host = self.w.goal_host.ok_or(EntityReadError::Unavailable)?;
        let vehicle = self.live_entity_for_read(entity)?;
        self.w.live_mobs.ok_or(EntityReadError::Unavailable)?;
        Ok((vehicle, host))
    }

    fn scoped_passengers<'a>(
        &'a self,
        vehicle: u32,
        host: &'a dyn GoalHost,
    ) -> impl Iterator<Item = EntityRef> + 'a {
        let mut after = None;
        std::iter::from_fn(move || {
            let id = host.next_passenger_seat(vehicle, after)?;
            after = Some(id);
            Some(id)
        })
        .filter_map(move |id| self.lookup_entity(id))
    }

    pub(super) fn r_entity_visit_passengers(
        &self,
        entity: EntityRef,
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, EntityReadError> {
        let (_, host) = self.passenger_loan(entity)?;
        Ok(self
            .scoped_passengers(entity.id().get(), host)
            .try_for_each(visit))
    }

    pub(super) fn r_entity_is_vehicle(&self, entity: EntityRef) -> Option<bool> {
        self.r_entity_visit_passengers(entity, &mut |_| ControlFlow::Break(()))
            .ok()
            .map(|result| result.is_break())
    }

    pub(super) fn r_entity_visit_indirect_passengers(
        &self,
        entity: EntityRef,
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, EntityReadError> {
        let (_, host) = self.passenger_loan(entity)?;
        Ok(visit_passenger_tree(
            entity.id().get(),
            |vehicle, after| host.next_passenger_seat(vehicle, after),
            |rider| host.passenger_vehicle(rider),
            |rider| {
                self.lookup_entity(rider)
                    .map_or(ControlFlow::Continue(()), &mut *visit)
            },
        ))
    }

    pub(super) fn r_entity_controlling_passenger(&self, entity: EntityRef) -> Option<LivingRef> {
        let (vehicle, host) = self.passenger_loan(entity).ok()?;
        let first = self.scoped_passengers(entity.id().get(), host).next()?;
        if let Some(rider) = self.entity_mob(first) {
            let tagged = self.w.entity_tag_bit(
                &rider.mob.kind,
                sunrise_items::items::EntityTypeTags::NON_CONTROLLING_RIDER,
            );
            return (!vehicle.synced.no_ai() && !tagged).then(|| LivingRef::new(first));
        }
        // The game only lets a player control this kind when the relevant
        // saddle, steering item or harness is present.
        if self.host.mob(first).is_some() || self.host.living(first).is_none() {
            return None;
        }
        host.mob_player_controls(vehicle.mob, first.id().get())
            .then(|| LivingRef::new(first))
    }
}
