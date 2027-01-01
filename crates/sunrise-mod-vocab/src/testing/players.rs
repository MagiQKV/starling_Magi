//! The players fake: who is online, their inventories, and what the game told them.
use super::FAKE_EPOCH;
use crate::{
    EntityId, GameMode, GameProfile, Hand, Incarnation, ItemPlace, ItemStack, LevelRef,
    PlayerBodyRef, PlayerRecord, PlayerRef, Players, Text, WorldEpoch,
    entity::types::profile_adapter::game_profile,
};
use std::collections::BTreeMap;
use sunrise_core::profile::AccountProperty;

// no wire: owned test data backing a borrowed profile, not a transported value.
/// Owned login data that a custom test host can lend from its player-profile read.
// exhaustive: all fields are private.
pub struct GameProfileFixture {
    uuid: u128,
    name: String,
    properties: Vec<AccountProperty>,
}

impl GameProfileFixture {
    /// Set up a profile with `(name, value, signature)` tuples in login order.
    /// Pass `[]` for a profile with no login properties.
    pub fn new(
        uuid: u128,
        name: impl Into<String>,
        properties: impl IntoIterator<Item = (String, String, Option<String>)>,
    ) -> Self {
        Self {
            uuid,
            name: name.into(),
            properties: properties
                .into_iter()
                .map(|(name, value, signature)| AccountProperty {
                    name,
                    value,
                    signature,
                })
                .collect(),
        }
    }

    /// Lend the profile to the code under test without copying its login data.
    pub fn profile(&self) -> GameProfile<'_> {
        game_profile(self.uuid, &self.name, &self.properties)
    }
}

/// The off hand's inventory slot (`ItemPlace::PlayerSlot`).
const OFF_HAND: i32 = -106;

// no wire: in-process testing harness state, not a mod boundary payload.
/// The players online in a test world, by UUID, and the one whose action is running.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct FakePlayers {
    players: BTreeMap<u128, FakePlayer>,
    /// The player whose command or action is running (`Players::acting_player`).
    pub acting: Option<u128>,
}

impl FakePlayers {
    /// Player `uuid` online as entity `entity` in `level`, joined if missing.
    pub fn join(&mut self, uuid: u128, entity: u32, level: LevelRef) -> &mut FakePlayer {
        self.players.entry(uuid).or_insert_with(|| FakePlayer {
            entity,
            level,
            name: format!("Player{entity}"),
            slots: BTreeMap::new(),
            selected_slot: 0,
            given: Vec::new(),
            action_bar: Vec::new(),
            game_mode: GameMode::Survival,
            record: PlayerRecord::new(u64::from(entity).max(1)).expect("a nonzero record"),
            infinite_materials: false,
            permission_level: 0,
        })
    }
    /// Player `uuid`, if online.
    pub fn get(&self, uuid: u128) -> Option<&FakePlayer> {
        self.players.get(&uuid)
    }
    /// Player `uuid` to change, if online.
    pub fn get_mut(&mut self, uuid: u128) -> Option<&mut FakePlayer> {
        self.players.get_mut(&uuid)
    }

    pub(super) fn handle(&self, uuid: u128) -> Option<PlayerRef> {
        Some(self.get(uuid)?.handle(uuid))
    }
    pub(super) fn resolve(&self, player: PlayerRef) -> Option<&FakePlayer> {
        let uuid = player.uuid();
        let online = self.get(uuid)?;
        (online.handle(uuid) == player).then_some(online)
    }
    pub(super) fn resolve_body(&self, player: PlayerRef) -> Option<PlayerBodyRef> {
        self.resolve(player)?.body_handle(player.uuid())
    }
    pub(super) fn handles(&self) -> Vec<PlayerRef> {
        self.players
            .keys()
            .filter_map(|&uuid| self.handle(uuid))
            .collect()
    }
    /// The online player who is entity `entity`, and their UUID.
    pub(super) fn by_entity(&self, entity: u32) -> Option<(u128, &FakePlayer)> {
        self.players
            .iter()
            .find(|(_, player)| player.entity == entity)
            .map(|(&uuid, player)| (uuid, player))
    }
    /// The online player `place` belongs to, and the slot it is.
    pub(super) fn place(&mut self, place: &ItemPlace) -> Option<(&mut FakePlayer, i32)> {
        match *place {
            ItemPlace::PlayerSlot { player, slot } => Some((self.players.get_mut(&player)?, slot)),
            ItemPlace::PlayerHand { player, hand } => {
                let player = self.players.get_mut(&player)?;
                let slot = match hand {
                    Hand::Main => player.selected_slot as i32,
                    Hand::Off => OFF_HAND,
                };
                Some((player, slot))
            }
            _ => None,
        }
    }
}

// no wire: in-process testing harness state, not a mod boundary payload.
/// An online player: their identity, inventory, game mode, and permission level,
/// and what the game handed or showed them. A new player is in survival with no
/// infinite materials and permission level 0.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct FakePlayer {
    /// Their entity id.
    pub entity: u32,
    /// The level they are in.
    pub level: LevelRef,
    /// Their name, `Player<entity>` until set.
    pub name: String,
    /// Their inventory by slot number: 0..36 (0..9 the hotbar), the armour 100..=103, the off
    /// hand -106.
    pub slots: BTreeMap<i32, ItemStack>,
    /// The hotbar slot their main hand holds.
    pub selected_slot: usize,
    /// What an insert into one of their places could not fit there, in order: the game puts it
    /// into their inventory or drops it.
    pub given: Vec<ItemStack>,
    /// The lines shown above their hotbar, in order.
    pub action_bar: Vec<Text>,
    pub(super) game_mode: GameMode,
    record: PlayerRecord,
    /// The `instabuild` ability (`Player.hasInfiniteMaterials`). Set it after
    /// [`Self::set_game_mode`] to override the mode's default independently.
    pub infinite_materials: bool,
    /// Their live command permission level. `PlayerRef::can_use_game_master_blocks`
    /// requires level 2 or higher and `infinite_materials`, regardless of game mode.
    /// Use levels 0 through 4 to model a real player; the fixture returns the configured
    /// value unchanged.
    pub permission_level: u8,
}

impl FakePlayer {
    fn handle(&self, uuid: u128) -> PlayerRef {
        PlayerRef::new(WorldEpoch::new(FAKE_EPOCH), self.record, uuid)
    }

    fn body_handle(&self, uuid: u128) -> Option<PlayerBodyRef> {
        let id = EntityId::new(self.entity)?;
        Some(PlayerBodyRef::new(
            self.handle(uuid),
            id,
            Incarnation::ENTITY,
        ))
    }

    /// Set the fixture's game mode and reset `instabuild` to the mode's default:
    /// true only in creative (`GameType.updatePlayerAbilities`). Leaves permission unchanged.
    pub fn set_game_mode(&mut self, mode: GameMode) {
        self.game_mode = mode;
        self.infinite_materials = mode == GameMode::Creative;
    }

    /// The stack in their main hand.
    pub fn main_hand(&self) -> Option<&ItemStack> {
        self.slots.get(&(self.selected_slot as i32))
    }

    /// Puts up to `amount` into slot `slot`, up to `max_stack`; the rest is given to them.
    /// How much went: all of it. The give log records transfer remainders, not resident slots.
    pub(super) fn insert(
        &mut self,
        slot: i32,
        resource: &crate::ItemResource,
        amount: u32,
        max_stack: u32,
    ) -> u32 {
        let held = self.slots.get(&slot);
        let room = match held {
            Some(held) if !resource.matches(held) => 0,
            Some(held) => max_stack.saturating_sub(held.count()),
            None => max_stack,
        };
        let put = room.min(amount);
        if put > 0 {
            let count = held.map_or(0, ItemStack::count) + put;
            self.slots
                .extend(resource.to_stack(count).map(|stack| (slot, stack)));
        }
        self.given.extend(resource.to_stack(amount - put));
        amount
    }
    /// Takes up to `amount` of this resource out of slot `slot`; how many came.
    pub(super) fn extract(
        &mut self,
        slot: i32,
        resource: &crate::ItemResource,
        amount: u32,
    ) -> u32 {
        let std::collections::btree_map::Entry::Occupied(entry) = self.slots.entry(slot) else {
            return 0;
        };
        if !resource.matches(entry.get()) {
            return 0;
        }
        let (slot, stack) = entry.remove_entry();
        let split = stack.split(amount);
        self.slots
            .extend(split.remainder.map(|stack| (slot, stack)));
        split.taken.as_ref().map_or(0, ItemStack::count)
    }
}

impl Players for FakePlayers {
    fn server_players(&self) -> Vec<PlayerRef> {
        self.handles()
    }
    fn acting_player(&self) -> Option<PlayerRef> {
        self.handle(self.acting?)
    }
}
