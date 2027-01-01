//! The client's replica riding graph by the server's wire ids, as the mob code reads it.
use super::replicas::ReplicaRegistry;
use mod_api::EntityId;
use sunrise_sim::mobs::MobRides;
use sunrise_sim::store::{entity_store::StoreView, occupant::ClientOccupant};

/// The replica store's riding graph, the local player's seat included, keyed through the replica wire maps.
#[derive(Clone, Copy)]
pub(in crate::game) struct ClientMobRides<'a> {
    store: StoreView<'a, ClientOccupant>,
    replicas: &'a ReplicaRegistry,
}

impl ClientMobRides<'_> {
    fn occupant(&self, id: u32) -> Option<ClientOccupant> {
        self.replicas.key_by_wire_i32(id as i32).map(ClientOccupant)
    }

    fn wire(&self, o: ClientOccupant) -> Option<u32> {
        self.replicas.wire_of_key(o.key()).map(EntityId::get)
    }
}

impl MobRides for ClientMobRides<'_> {
    fn vehicle(&self, id: u32) -> Option<u32> {
        let vehicle = self.store.riding().vehicle_of(self.occupant(id)?)?;
        self.wire(vehicle)
    }

    fn first_passenger(&self, id: u32) -> Option<u32> {
        let passenger = self.store.riding().first_passenger(self.occupant(id)?)?;
        self.wire(passenger)
    }

    fn passenger_count(&self, id: u32) -> usize {
        self.occupant(id).map_or(0, |vehicle| {
            self.store.riding().passengers_of(vehicle).len()
        })
    }
}

impl crate::game::ClientGame<'_> {
    /// The replica riding graph by wire id.
    pub(in crate::game) fn mob_rides(&self) -> ClientMobRides<'_> {
        ClientMobRides {
            store: self.client.replica_store.view(),
            replicas: &self.client.replicas,
        }
    }
}

/// The replica riding graph for a mob world that outlives any one `ClientMobRides`.
impl MobRides for crate::game::ClientGame<'_> {
    fn vehicle(&self, id: u32) -> Option<u32> {
        self.mob_rides().vehicle(id)
    }

    fn first_passenger(&self, id: u32) -> Option<u32> {
        self.mob_rides().first_passenger(id)
    }

    fn passenger_count(&self, id: u32) -> usize {
        self.mob_rides().passenger_count(id)
    }
}
