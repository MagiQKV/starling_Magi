use super::level_lifetime::LevelInstance;
use super::occupant::ServerOccupant;
use crate::fast_hash::FxHashMap;
use mod_api::EntityId;

/// An exact hit: the occupant and id, and the level instance that held them when it was minted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OwnerHit {
    pub at: ServerOccupant,
    pub id: EntityId,
    pub level: LevelInstance,
}

/// The two lookups an owner needs from the server's actor resolver.
pub trait OwnerLookup {
    fn still_holds(&self, hit: OwnerHit) -> bool;
    fn mint_by_uuid(&self, level: LevelInstance, uuid: u128) -> Option<OwnerHit>;
}

/// Vanilla `EntityReference`: a UUID plus a cached exact hit, for entity and player owners alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EntityOwner {
    uuid: u128,
    cached: Option<OwnerHit>,
}

impl EntityOwner {
    pub const fn new(uuid: u128) -> Self {
        Self { uuid, cached: None }
    }

    pub const fn uuid(&self) -> u128 {
        self.uuid
    }

    pub const fn cached(&self) -> Option<OwnerHit> {
        self.cached
    }

    /// The cached hit when it is from `level` and still holds, else a re-mint by UUID; a miss clears the cache.
    pub fn resolve(&mut self, lookup: &impl OwnerLookup, level: LevelInstance) -> Option<OwnerHit> {
        if let Some(hit) = self.cached
            && hit.level == level
            && lookup.still_holds(hit)
        {
            return Some(hit);
        }
        self.cached = lookup.mint_by_uuid(level, self.uuid);
        self.cached
    }
}

/// One live directory row: an entity's wire id and UUID, and the exact occupant that holds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DirectoryRow {
    pub id: EntityId,
    pub uuid: u128,
    pub at: ServerOccupant,
}

/// Which existing row an insert would have clashed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryClash {
    Id(ServerOccupant),
    Uuid(ServerOccupant),
}

/// One level's UUID and wire-id lookups; the journal owns removal of a spawn's rows on abort.
#[derive(Clone, Debug, Default)]
pub struct EntityDirectory {
    by_id: FxHashMap<EntityId, ServerOccupant>,
    by_uuid: FxHashMap<u128, ServerOccupant>,
}

impl EntityDirectory {
    pub fn by_id(&self, id: EntityId) -> Option<ServerOccupant> {
        self.by_id.get(&id).copied()
    }

    pub fn by_uuid(&self, uuid: u128) -> Option<ServerOccupant> {
        self.by_uuid.get(&uuid).copied()
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Inserts both rows or neither: a clash leaves the directory untouched.
    pub fn insert(&mut self, row: DirectoryRow) -> Result<(), DirectoryClash> {
        if let Some(&held) = self.by_id.get(&row.id) {
            return Err(DirectoryClash::Id(held));
        }
        if let Some(&held) = self.by_uuid.get(&row.uuid) {
            return Err(DirectoryClash::Uuid(held));
        }
        self.by_id.insert(row.id, row.at);
        self.by_uuid.insert(row.uuid, row.at);
        Ok(())
    }

    /// Removes the rows only if both still name `row.at`, so a rollback never drops a successor's row.
    pub fn remove_exact(&mut self, row: DirectoryRow) -> bool {
        let holds = self.by_id.get(&row.id) == Some(&row.at)
            && self.by_uuid.get(&row.uuid) == Some(&row.at);
        if holds {
            self.by_id.remove(&row.id);
            self.by_uuid.remove(&row.uuid);
        }
        holds
    }

    /// Re-inserts a row a retirement removed; refuses when anything holds either key now.
    pub fn restore(&mut self, row: DirectoryRow) -> Result<(), DirectoryClash> {
        self.insert(row)
    }

    pub fn rows(&self) -> impl Iterator<Item = (EntityId, ServerOccupant)> + '_ {
        self.by_id.iter().map(|(&id, &at)| (id, at))
    }
}

/// What a server-wide wire id names: the exact level instance holding it and its occupant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DirectoryEntry {
    pub level: LevelInstance,
    pub occupant: ServerOccupant,
}

/// A dragon part's own wire id: it resolves to the dragon's exact occupant and the part index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PartAlias {
    pub level: LevelInstance,
    pub dragon: EntityId,
    pub dragon_occupant: ServerOccupant,
    pub part: u8,
}

/// What one wire id resolves to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ServerTarget {
    Entity(DirectoryEntry),
    Part(PartAlias),
}

/// Why a server directory insert was refused; a refusal leaves the directory untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerClash {
    Id(DirectoryEntry),
    Part(PartAlias),
    Uuid(ServerOccupant),
    /// The alias names a dragon row that is not present with that level and occupant.
    DragonAbsent,
    /// The directory binding names a player body that is not registered in the shard store.
    PlayerAbsent,
    Routed {
        id: EntityId,
        level: LevelInstance,
    },
    DuplicateId(EntityId),
    TooManyParts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RouteClash {
    pub id: EntityId,
    pub level: LevelInstance,
}

pub(super) struct RouteReservation<'a> {
    dir: &'a mut ServerDirectory,
    level: LevelInstance,
    ids: Vec<EntityId>,
    committed: bool,
}

impl RouteReservation<'_> {
    fn insert_one(&mut self, id: EntityId) -> Result<(), RouteClash> {
        if let Some(&held) = self.dir.routes.get(&id) {
            return Err(RouteClash { id, level: held });
        }
        self.dir.routes.insert(id, self.level);
        self.ids.push(id);
        Ok(())
    }

    pub(super) fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for RouteReservation<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for &id in &self.ids {
            self.dir.remove_route_exact(id, self.level);
        }
    }
}

/// The server-wide wire-id router: maps every live entity, player or dragon-part id to its exact level instance.
#[derive(Clone, Debug, Default)]
pub struct ServerDirectory {
    routes: FxHashMap<EntityId, LevelInstance>, // LOOKUP
}

impl ServerDirectory {
    pub fn route(&self, id: EntityId) -> Option<LevelInstance> {
        self.routes.get(&id).copied()
    }

    pub fn len(&self) -> usize {
        self.routes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }

    /// Drops every route of a closed level instance and returns how many ids went.
    pub fn retire_level(&mut self, level: LevelInstance) -> usize {
        let before = self.routes.len();
        self.routes.retain(|_, held| *held != level);
        before - self.routes.len()
    }

    pub fn routes(&self) -> impl Iterator<Item = (EntityId, LevelInstance)> + '_ {
        self.routes.iter().map(|(&id, &level)| (id, level))
    }

    pub(super) fn reserve_group(
        &mut self,
        level: LevelInstance,
        id: EntityId,
        parts: &[EntityId],
    ) -> Result<RouteReservation<'_>, RouteClash> {
        let mut reservation = RouteReservation {
            dir: self,
            level,
            ids: Vec::with_capacity(1 + parts.len()),
            committed: false,
        };
        reservation.insert_one(id)?;
        for &part_id in parts {
            reservation.insert_one(part_id)?;
        }
        Ok(reservation)
    }

    pub(super) fn insert_route(
        &mut self,
        id: EntityId,
        level: LevelInstance,
    ) -> Result<(), RouteClash> {
        if let Some(&held) = self.routes.get(&id) {
            return Err(RouteClash { id, level: held });
        }
        self.routes.insert(id, level);
        Ok(())
    }

    pub(super) fn remove_route_exact(&mut self, id: EntityId, level: LevelInstance) -> bool {
        if self.routes.get(&id) == Some(&level) {
            self.routes.remove(&id);
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eid(raw: u32) -> EntityId {
        EntityId::new(raw).expect("nonzero test entity id")
    }

    fn lvl(raw: u64) -> LevelInstance {
        LevelInstance::new(raw).expect("nonzero test level instance")
    }

    #[test]
    fn route_reservation_releases_partial_inserts_on_clash_and_drop() {
        let mut dir = ServerDirectory::default();
        let a = lvl(1);
        let b = lvl(2);
        assert!(dir.is_empty());

        dir.insert_route(eid(10), b).expect("route free");
        assert_eq!(
            dir.reserve_group(a, eid(1), &[eid(2), eid(10), eid(3)])
                .err(),
            Some(RouteClash {
                id: eid(10),
                level: b,
            })
        );
        assert_eq!(dir.route(eid(1)), None);
        assert_eq!(dir.route(eid(2)), None);
        assert_eq!(dir.route(eid(10)), Some(b));

        assert_eq!(
            dir.reserve_group(a, eid(1), &[eid(2), eid(1)]).err(),
            Some(RouteClash {
                id: eid(1),
                level: a,
            })
        );
        assert_eq!(dir.route(eid(1)), None);
        assert_eq!(dir.route(eid(2)), None);

        {
            let _guard = dir.reserve_group(a, eid(1), &[eid(2), eid(3)]).unwrap();
        }
        assert_eq!(dir.route(eid(1)), None);
        assert_eq!(dir.route(eid(2)), None);
        assert_eq!(dir.route(eid(3)), None);
        assert_eq!(dir.len(), 1);

        dir.reserve_group(a, eid(1), &[eid(2), eid(3)])
            .unwrap()
            .commit();
        assert_eq!(dir.len(), 4);
        assert!(!dir.remove_route_exact(eid(1), b));
        assert!(dir.remove_route_exact(eid(1), a));
        assert_eq!(dir.retire_level(a), 2);
        assert_eq!(dir.len(), 1);
        assert_eq!(dir.route(eid(10)), Some(b));
    }
}
