use super::key::{EntityKey, Occupant};
use crate::lan::player_record::PlayerBody;

/// What a server level's store, sections, tick list and riding graph hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ServerOccupant {
    Entity(EntityKey),
    Player(PlayerBody),
}

impl ServerOccupant {
    pub const fn entity_key(self) -> Option<EntityKey> {
        match self {
            Self::Entity(key) => Some(key),
            Self::Player(_) => None,
        }
    }

    pub const fn player(self) -> Option<PlayerBody> {
        match self {
            Self::Entity(_) => None,
            Self::Player(body) => Some(body),
        }
    }
}

impl From<EntityKey> for ServerOccupant {
    fn from(key: EntityKey) -> Self {
        Self::Entity(key)
    }
}

impl From<PlayerBody> for ServerOccupant {
    fn from(body: PlayerBody) -> Self {
        Self::Player(body)
    }
}

impl Occupant for ServerOccupant {}

/// What a client replica store holds: one slot per replica.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClientOccupant(pub EntityKey);

impl ClientOccupant {
    pub const fn key(self) -> EntityKey {
        self.0
    }
}

impl From<EntityKey> for ClientOccupant {
    fn from(key: EntityKey) -> Self {
        Self(key)
    }
}

impl Occupant for ClientOccupant {}
