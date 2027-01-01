//! The server's riding graph by wire id, as the mob code reads it.
use crate::game::server_side::{ServerTurn, players::Players};
use mod_api::EntityId;
use sunrise_sim::mobs::MobRides;
use sunrise_sim::store::{
    entity_store::StoreView,
    key::EntityKey,
    level_lifetime::LevelInstance,
    occupant::ServerOccupant,
    owner::{ServerDirectory, ServerTarget},
};

/// One level's riding graph over its store, with wire ids from the server directory and player records.
#[derive(Clone, Copy)]
pub(in crate::game) struct ServerMobRides<'a> {
    store: StoreView<'a, ServerOccupant>,
    directory: &'a ServerDirectory,
    players: &'a Players,
    known: Option<(u32, LevelInstance, EntityKey)>,
}

impl<'a> ServerMobRides<'a> {
    /// The riding graph over a level's store and the server's directory and players, for a caller that already borrows those apart.
    pub(in crate::game) fn from_parts(
        store: StoreView<'a, ServerOccupant>,
        directory: &'a ServerDirectory,
        players: &'a Players,
    ) -> Self {
        Self {
            store,
            directory,
            players,
            known: None,
        }
    }

    /// Resolves wire id `wire_id` straight to `key` when `instance` matches this store, for a caller that already holds the entity's row.
    pub(in crate::game) fn with_known_key(
        mut self,
        wire_id: u32,
        instance: LevelInstance,
        key: EntityKey,
    ) -> Self {
        self.known = Some((wire_id, instance, key));
        self
    }

    /// The occupant of this level wire id `id` names now; none for a dragon part or another level.
    fn occupant(&self, id: u32) -> Option<ServerOccupant> {
        if let Some((known_id, known_instance, known_key)) = self.known
            && known_id == id
            && known_instance == self.store.instance()
            && self
                .store
                .base(known_key)
                .is_some_and(|base| base.id.get() == id)
        {
            return Some(ServerOccupant::Entity(known_key));
        }
        let id = EntityId::new(id)?;
        let instance = self.store.instance();
        if self.directory.route(id)? != instance {
            return None;
        }
        match self.store.resolve_in(instance, id)? {
            ServerTarget::Entity(entry) => Some(entry.occupant),
            ServerTarget::Part(_) => None,
        }
    }

    /// The occupant for a row key issued by `instance`; none for a foreign level or once the row is gone.
    fn live_entity_occupant(
        &self,
        instance: LevelInstance,
        key: EntityKey,
    ) -> Option<ServerOccupant> {
        (instance == self.store.instance() && self.store.base(key).is_some())
            .then_some(ServerOccupant::Entity(key))
    }

    /// The wire id of an occupant of this level.
    fn wire(&self, o: ServerOccupant) -> Option<u32> {
        match o {
            ServerOccupant::Entity(key) => self.store.base(key).map(|base| base.id.get()),
            ServerOccupant::Player(body) => self
                .players
                .identity(body.key)
                .map(|identity| identity.entity_id as u32),
        }
    }
}

impl MobRides for ServerMobRides<'_> {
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

    fn uses_key_lookup(&self) -> bool {
        true
    }

    fn vehicle_of_key(&self, instance: LevelInstance, key: EntityKey) -> Option<u32> {
        let occupant = self.live_entity_occupant(instance, key)?;
        let vehicle = self.store.riding().vehicle_of(occupant)?;
        self.wire(vehicle)
    }

    fn first_passenger_of_key(&self, instance: LevelInstance, key: EntityKey) -> Option<u32> {
        let occupant = self.live_entity_occupant(instance, key)?;
        let passenger = self.store.riding().first_passenger(occupant)?;
        self.wire(passenger)
    }

    fn passenger_count_of_key(&self, instance: LevelInstance, key: EntityKey) -> usize {
        self.live_entity_occupant(instance, key)
            .map_or(0, |vehicle| {
                self.store.riding().passengers_of(vehicle).len()
            })
    }
}

impl crate::game::ServerGame<'_> {
    /// The riding graph of `lp`'s level by wire id.
    pub(in crate::game) fn mob_rides<'a>(&'a self, lp: &'a ServerTurn) -> ServerMobRides<'a> {
        ServerMobRides {
            store: lp.common.lv.store.view(),
            directory: self.server.levels.0.directory(),
            players: &self.server.players,
            known: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::LevelKey;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::EntityStore,
        level_lifetime::{LevelLives, LevelRegistryPin},
        riding::{RideRules, RidingGraph, authority::Side},
    };

    struct OpenRideRules;

    impl RideRules<ServerOccupant> for OpenRideRules {
        fn side(&self) -> Side {
            Side::Server
        }
        fn is_player(&self, _o: ServerOccupant) -> bool {
            false
        }
        fn same_level(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
            true
        }
        fn accepts_passengers(&self, _vehicle: ServerOccupant) -> bool {
            true
        }
        fn can_ride(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
            true
        }
        fn can_add_passenger(
            &self,
            _graph: &RidingGraph<ServerOccupant>,
            _vehicle: ServerOccupant,
            _rider: ServerOccupant,
        ) -> bool {
            true
        }
    }

    fn spawn_entity(
        lives: &LevelLives,
        dir: &mut ServerDirectory,
        store: &mut EntityStore<ServerOccupant>,
        id: u32,
    ) -> EntityKey {
        let base = EntityBase::new(
            EntityId::new(id).expect("nonzero entity id"),
            mod_api::__private::entity_types::PIG,
            [0, 0, 0, id as i32],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        let pin = lives.pin(store.lifetime()).expect("open level");
        store
            .edit_server_direct(dir, pin)
            .spawn(
                base,
                ColdBase::new(),
                Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0)),
                false,
            )
            .expect("spawn")
    }

    #[test]
    fn keyed_and_known_lookups_reject_foreign_level_keys_on_slot_collision() {
        let mut lives = LevelLives::default();
        let life_a = lives.open(LevelKey::OVERWORLD);
        let life_b = lives.open(LevelKey::NETHER);
        let mut dir = ServerDirectory::default();
        let players = Players::default();
        let mut store_a = EntityStore::new(life_a);
        let mut store_b = EntityStore::new(life_b);

        let key_a0 = spawn_entity(&lives, &mut dir, &mut store_a, 10);
        let key_a1 = spawn_entity(&lives, &mut dir, &mut store_a, 11);
        let pin_a = lives.pin(store_a.lifetime()).expect("open level a");
        store_a
            .edit_server_direct(&mut dir, pin_a)
            .start_riding(
                ServerOccupant::Entity(key_a0),
                ServerOccupant::Entity(key_a1),
                true,
                &OpenRideRules,
            )
            .expect("attach in level a");

        let key_b0 = spawn_entity(&lives, &mut dir, &mut store_b, 20);
        let key_b1 = spawn_entity(&lives, &mut dir, &mut store_b, 21);
        let pin_b = lives.pin(store_b.lifetime()).expect("open level b");
        store_b
            .edit_server_direct(&mut dir, pin_b)
            .start_riding(
                ServerOccupant::Entity(key_b1),
                ServerOccupant::Entity(key_b0),
                true,
                &OpenRideRules,
            )
            .expect("attach in level b");

        assert_eq!(key_a0, key_b0);
        assert_ne!(store_a.instance(), store_b.instance());

        let rides_b = ServerMobRides::from_parts(store_b.view(), &dir, &players);
        assert_eq!(rides_b.vehicle_of_key(store_b.instance(), key_b1), Some(20));
        assert_eq!(
            rides_b.first_passenger_of_key(store_b.instance(), key_b0),
            Some(21)
        );
        assert_eq!(
            rides_b.passenger_count_of_key(store_b.instance(), key_b0),
            1
        );

        assert_eq!(rides_b.vehicle_of_key(store_a.instance(), key_a0), None);
        assert_eq!(
            rides_b.first_passenger_of_key(store_a.instance(), key_a0),
            None
        );
        assert_eq!(
            rides_b.passenger_count_of_key(store_a.instance(), key_a0),
            0
        );
        assert_eq!(rides_b.vehicle_of_key(store_a.instance(), key_a1), None);

        let empty_dir = ServerDirectory::default();
        let rides_b_foreign = ServerMobRides::from_parts(store_b.view(), &empty_dir, &players)
            .with_known_key(20, store_a.instance(), key_b0);
        assert_eq!(rides_b_foreign.first_passenger(20), None);
        assert_eq!(rides_b_foreign.passenger_count(20), 0);

        let rides_b_local = ServerMobRides::from_parts(store_b.view(), &empty_dir, &players)
            .with_known_key(20, store_b.instance(), key_b0);
        assert_eq!(rides_b_local.first_passenger(20), Some(21));
        assert_eq!(rides_b_local.passenger_count(20), 1);
    }
}
