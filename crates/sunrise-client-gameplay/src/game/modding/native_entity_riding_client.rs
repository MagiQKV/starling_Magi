use mod_api::{EntityReadError, EntityRef};
use std::ops::ControlFlow;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::entity_type_rows::entity_type_rows;
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;

impl crate::game::ClientGame<'_> {
    /// Resolve the client's riding key for a handle the riding gate accepts.
    fn riding_read(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Result<EntityKey, EntityReadError> {
        let (remote, id) = self.native_client_entity_context(entity)?;
        if id == remote.entity_id
            || self.client.tracked_entity(id).is_some()
            || lp
                .common
                .lv
                .bodies
                .dragons
                .iter()
                .next()
                .and_then(|(key, _)| self.client.replicas.wire_of_key(key))
                .is_some_and(|dragon| {
                    dragon.get() != 0
                        && id != 0
                        && sunrise_gameplay_common::game::dragon_common::dragon_part_index(
                            dragon.get(),
                            entity.id().get(),
                        )
                        .is_some()
                        && !lp
                            .common
                            .lv
                            .persist
                            .contains_removal(&Target::Dragon(dragon.get()))
                        && !self.target_removed(lp, &Target::DragonPart(entity.id().get()))
                })
        {
            return self.client_entity_key(entity).ok_or(EntityReadError::Stale);
        }
        Err(EntityReadError::Stale)
    }

    /// What the entity rides (`Entity.getVehicle`), if its vehicle has a handle.
    pub(in crate::game) fn entity_vehicle(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<EntityRef> {
        let key = self.riding_read(lp, entity).ok()?;
        let vehicle = self
            .client
            .replica_store
            .view()
            .riding()
            .vehicle_of(ClientOccupant(key))?;
        self.client_entity_ref(vehicle.key())
    }

    /// Whether the entity rides another object, even one without a handle.
    pub(in crate::game) fn entity_is_passenger(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let key = self.riding_read(lp, entity).ok()?;
        Some(
            self.client
                .replica_store
                .view()
                .riding()
                .is_passenger(ClientOccupant(key)),
        )
    }

    /// Whether the HUD draws this entity's hearts while the local player rides it
    /// (`Entity.showVehicleHealth`, which is `instanceof LivingEntity`): on a client, the
    /// local player is one and a tracked entity answers from its type's row.
    pub(in crate::game) fn entity_shows_vehicle_health(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        match self.native_client_entity_target(lp, entity) {
            Some(Target::Player) => Some(true),
            Some(Target::DragonPart(_)) => Some(false),
            _ => {
                let (kind, _) = self.native_client_tracked(entity)?;
                let rows = entity_type_rows(&self.common.options.resources);
                Some(rows.is_living(kind))
            }
        }
    }

    /// The lowest vehicle under the entity (`Entity.getRootVehicle`): the
    /// entity itself when it rides nothing. Off-level intermediaries are traversed;
    /// an off-level root or a cycle returns no handle, never a descendant substitute.
    pub(in crate::game) fn entity_root_vehicle(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<EntityRef> {
        let key = self.riding_read(lp, entity).ok()?;
        let riding = self.client.replica_store.view().riding();
        let root = riding.root_of(ClientOccupant(key));
        if riding.is_passenger(root) {
            return None;
        }
        self.client_entity_ref(root.key())
    }

    /// `Entity.getPassengers`: resident handles in packet order on the client.
    pub(in crate::game) fn entity_visit_passengers(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, EntityReadError> {
        let key = self.riding_read(lp, entity)?;
        let riding = self.client.replica_store.view().riding();
        let result = riding
            .passengers_of(ClientOccupant(key))
            .iter()
            .filter_map(|rider| self.client_entity_ref(rider.key()))
            .try_for_each(visit);
        Ok(result)
    }

    /// Whether any object rides the entity, even one without a handle.
    pub(in crate::game) fn entity_is_vehicle(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let key = self.riding_read(lp, entity).ok()?;
        Some(
            self.client
                .replica_store
                .view()
                .riding()
                .has_passengers(ClientOccupant(key)),
        )
    }
}
