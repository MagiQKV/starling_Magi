use super::{ServerAt, ServerAtRef};
use mod_api::{EntityId, PlayerRecord};
use sunrise_sim::{
    lan::{BodyState, PlayerKey, player_record::PlayerBody},
    store::{
        entity_store::EntityStore, key::EntityKey, level_lifetime::LevelInstance,
        occupant::ServerOccupant, owner::ServerTarget,
    },
};

/// An exact server actor: it resolves only while the same incarnation still holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActorRef {
    Entity(EntityId),
    Player(PlayerBody),
    Part { dragon: EntityId, part: u8 },
}

/// Where an exact actor lives now, bound to the exact opened level storage instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Located {
    pub level: LevelInstance,
    pub at: ServerOccupant,
    pub part: Option<u8>,
}

/// Why a handle no longer names anything: vanilla's removed `Entity` object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActorResolveError {
    UnknownWire,
    Removed,
    Replaced,
    BodyReplaced,
    RecordExpired,
    LevelClosed,
}

/// The server's minting and exact-resolution seam; a wire id or UUID is looked up only at ingress.
pub trait Actors {
    /// The exact handle of whatever holds `id` now: directory, then part table, then player bodies.
    fn mint_by_wire(&self, id: EntityId) -> Option<ActorRef>;

    /// The exact handle of the entity or player body in `level` with this UUID.
    fn mint_by_uuid(&self, level: LevelInstance, uuid: u128) -> Option<ActorRef>;

    /// `Err` for a removed entity (tentative included), a body with another guard, or a closed level.
    fn resolve_exact(&self, actor: ActorRef) -> Result<Located, ActorResolveError>;

    /// The live key of an exact record; `Err(RecordExpired)` once that slot generation is gone.
    fn resolve_player_record(&self, record: PlayerRecord) -> Result<PlayerKey, ActorResolveError>;

    /// The record's current body, with its current guard.
    fn mint_player_body(&self, key: PlayerKey) -> Option<PlayerBody>;
}

impl<'g> ServerAt<'_, 'g> {
    /// The shared view this turn's exact actor handles are minted and resolved through.
    pub(in crate::game) fn actors(&self) -> ServerAtRef<'_, 'g> {
        ServerAtRef {
            g: &*self.g,
            lp: &*self.lp,
        }
    }
}

impl ServerAtRef<'_, '_> {
    /// The store holding exactly `level`: the installed one, or a parked level's.
    fn store_of(&self, level: LevelInstance) -> Option<&EntityStore<ServerOccupant>> {
        let installed = &self.lp.common.lv.store;
        if installed.instance() == level {
            return Some(installed);
        }
        self.g
            .server
            .levels
            .0
            .parked_level_by_instance(level)
            .map(|(common, _)| &common.store)
    }

    /// The body state of `key`'s record: at rest, suspended, or in this turn when it acts.
    fn body_state(&self, key: PlayerKey) -> Option<&BodyState> {
        let players = &self.g.server.players;
        if let Some(record) = players.get(key) {
            return Some(&record.common.player);
        }
        let in_turn = match players.actor() {
            Some(actor) => actor == key,
            None => key == PlayerKey::CONSOLE,
        };
        in_turn.then_some(&self.lp.common.pl.player)
    }

    fn live_player_body(&self, level: LevelInstance, body: PlayerBody) -> bool {
        let levels = &self.g.server.levels.0;
        self.body_state(body.key)
            .is_some_and(|state| state.current_guard() == Some(body.guard))
            && levels
                .player_homes()
                .home(body.key)
                .is_some_and(|home| home.body == body && home.level == level)
    }

    pub(in crate::game) fn target(&self, id: EntityId) -> Option<ServerTarget> {
        let levels = &self.g.server.levels.0;
        let level = levels.directory().route(id)?;
        if !levels.lives().is_open(level) {
            return None;
        }
        self.store_of(level)?.resolve_in(level, id)
    }

    /// The live entity `id` names, located in its open level.
    fn locate_entity(&self, id: EntityId) -> Result<(LevelInstance, EntityKey), ActorResolveError> {
        let levels = &self.g.server.levels.0;
        let Some(level) = levels.directory().route(id) else {
            return Err(ActorResolveError::Removed);
        };
        if !levels.lives().is_open(level) {
            return Err(ActorResolveError::LevelClosed);
        }
        let store = self.store_of(level).ok_or(ActorResolveError::LevelClosed)?;
        let entry = match store.resolve_in(level, id) {
            Some(ServerTarget::Entity(entry)) => entry,
            Some(ServerTarget::Part(_)) => return Err(ActorResolveError::Replaced),
            None => return Err(ActorResolveError::Removed),
        };
        let ServerOccupant::Entity(key) = entry.occupant else {
            return Err(ActorResolveError::Replaced);
        };
        if !store.view().is_live(key) {
            return Err(ActorResolveError::Removed);
        }
        Ok((entry.level, key))
    }
}

impl Actors for ServerAtRef<'_, '_> {
    fn mint_by_wire(&self, id: EntityId) -> Option<ActorRef> {
        match self.target(id)? {
            ServerTarget::Entity(entry) => match entry.occupant {
                ServerOccupant::Entity(key) => self
                    .store_of(entry.level)?
                    .is_live(key)
                    .then_some(ActorRef::Entity(id)),
                ServerOccupant::Player(body) => {
                    (self.store_of(entry.level)?.player_body(body).is_some()
                        && self.live_player_body(entry.level, body))
                    .then_some(ActorRef::Player(body))
                }
            },
            ServerTarget::Part(alias) => Some(ActorRef::Part {
                dragon: alias.dragon,
                part: alias.part,
            }),
        }
    }

    fn mint_by_uuid(&self, level: LevelInstance, uuid: u128) -> Option<ActorRef> {
        if !self.g.server.levels.0.lives().is_open(level) {
            return None;
        }
        let store = self.store_of(level)?;
        match store.directory().by_uuid(uuid)? {
            ServerOccupant::Entity(key) => {
                if !store.is_live(key) {
                    return None;
                }
                store.base(key).map(|base| ActorRef::Entity(base.id))
            }
            ServerOccupant::Player(body) => (store.player_body(body).is_some()
                && self.live_player_body(level, body))
            .then_some(ActorRef::Player(body)),
        }
    }

    fn resolve_exact(&self, actor: ActorRef) -> Result<Located, ActorResolveError> {
        match actor {
            ActorRef::Entity(id) => {
                let (level, key) = self.locate_entity(id)?;
                Ok(Located {
                    level,
                    at: ServerOccupant::Entity(key),
                    part: None,
                })
            }
            ActorRef::Part { dragon, part } => {
                let (level, key) = self.locate_entity(dragon)?;
                let store = self.store_of(level).ok_or(ActorResolveError::LevelClosed)?;
                if !store.parts_of(key).any(|entry| entry.part == part) {
                    return Err(ActorResolveError::Removed);
                }
                Ok(Located {
                    level,
                    at: ServerOccupant::Entity(key),
                    part: Some(part),
                })
            }
            ActorRef::Player(body) => {
                let state = self
                    .body_state(body.key)
                    .ok_or(ActorResolveError::RecordExpired)?;
                if state.current_guard() != Some(body.guard) {
                    return Err(ActorResolveError::BodyReplaced);
                }
                let levels = &self.g.server.levels.0;
                let home = levels
                    .player_homes()
                    .home(body.key)
                    .filter(|home| home.body == body)
                    .ok_or(ActorResolveError::BodyReplaced)?;
                if !levels.lives().is_open(home.level) {
                    return Err(ActorResolveError::LevelClosed);
                }
                Ok(Located {
                    level: home.level,
                    at: ServerOccupant::Player(body),
                    part: None,
                })
            }
        }
    }

    fn resolve_player_record(&self, record: PlayerRecord) -> Result<PlayerKey, ActorResolveError> {
        self.g
            .server
            .players
            .key_of_token(record)
            .ok_or(ActorResolveError::RecordExpired)
    }

    fn mint_player_body(&self, key: PlayerKey) -> Option<PlayerBody> {
        let guard = self.body_state(key)?.current_guard()?;
        Some(PlayerBody { key, guard })
    }
}
