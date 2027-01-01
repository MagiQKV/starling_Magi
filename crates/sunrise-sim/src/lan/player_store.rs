//! A generational slab: values named by [`PlayerKey`], where a stale key finds nothing.
use super::PlayerKey;
#[cfg(any(test, feature = "test-support"))]
use super::{
    BodyCarry, BodyCell, BodyParts, BodyPartsRef, BodyState, DeathState, ENDER_SLOTS,
    INVENTORY_SLOTS, ItemsMut, ItemsRef, ModeParts, ModePartsRef, PlayerBodies, PlayerData,
    PlayerParts, PlayerPartsRef, PlayerPresence, PlayerProgress, PlayerRecords, ProgressParts,
    ProgressPartsRef, SavedRespawn, abilities::PlayerAbilities,
};
#[cfg(any(test, feature = "test-support"))]
use crate::{
    advancements::Progress, effects::PlayerEffects, entities::Experience, items::ItemStack,
};
#[cfg(any(test, feature = "test-support"))]
use std::collections::BTreeSet;
use std::num::NonZeroU32;
#[cfg(any(test, feature = "test-support"))]
use sunrise_core::{game_mode::GameMode, geometry::Vec3};
#[cfg(any(test, feature = "test-support"))]
use sunrise_items::equipment::Equipment;

/// No slot is free and every index is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlabFull;

/// Whether a `GuestList` row currently carries the record's key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestLink {
    Listed,
    Detached,
}

/// What a record keeps from its allocation to its retirement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorIdentity {
    pub conn: u32,
    pub uuid: u128,
    pub entity_id: i32,
    pub fake: bool,
    pub name: Box<str>,
}

/// The hub's view of the owner of the player records: it mints the keys rows carry.
pub trait PlayerSlab {
    fn allocate(&mut self, identity: ActorIdentity) -> Result<PlayerKey, SlabFull>;
    fn is_live(&self, key: PlayerKey) -> bool;
    fn set_link(&mut self, key: PlayerKey, link: GuestLink);
    fn link(&self, key: PlayerKey) -> Option<GuestLink>;
}

/// A fixture player's item state, as a record lends it.
#[cfg(any(test, feature = "test-support"))]
pub struct TestRecord {
    pub inventory: Vec<Option<ItemStack>>,
    pub armor: [Option<ItemStack>; 4],
    pub offhand: Option<ItemStack>,
    pub equipment: Equipment,
    pub carried: Option<ItemStack>,
    pub selected: usize,
    pub craft2: [Option<ItemStack>; 4],
    pub craft2_result: Option<ItemStack>,
    pub inactive_inventory_carried: Option<ItemStack>,
    pub ender: Vec<Option<ItemStack>>,
    pub(super) body: BodyState,
    pub food_heard: (i32, f32),
    pub yaw: f32,
    pub pitch: f32,
    pub known_movement: Vec3,
    pub presence: PlayerPresence,
    pub carry: BodyCarry,
    pub death: DeathState,
    pub experience: Experience,
    pub score: i32,
    pub effects: PlayerEffects,
    pub advancements: Progress,
    pub advancements_changed: BTreeSet<usize>,
    pub recipes_unlocked: Vec<String>,
    pub data: PlayerData,
    pub attachments: sunrise_mod_runtime::attachments::ResidentAttachments,
    /// With `creative`, written only by `ModeParts`.
    pub mode: GameMode,
    pub creative: bool,
    pub previous_mode: Option<GameMode>,
    pub abilities: PlayerAbilities,
    pub permission: u8,
    pub sleeping: Option<[i32; 3]>,
    pub sleep_timer: i32,
    pub woke_from: Option<[i32; 3]>,
    pub spawn: Option<Vec3>,
    pub respawn_saved: Option<SavedRespawn>,
}

#[cfg(any(test, feature = "test-support"))]
impl std::fmt::Debug for TestRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestRecord")
            .field("inventory", &self.inventory)
            .field("armor", &self.armor)
            .field("offhand", &self.offhand)
            .field("equipment", &self.equipment)
            .field("carried", &self.carried)
            .field("selected", &self.selected)
            .field("craft2", &self.craft2)
            .field("craft2_result", &self.craft2_result)
            .field(
                "inactive_inventory_carried",
                &self.inactive_inventory_carried,
            )
            .field("ender", &self.ender)
            .field("food_heard", &self.food_heard)
            .field("yaw", &self.yaw)
            .field("pitch", &self.pitch)
            .field("presence", &self.presence)
            .field("death", &self.death)
            .field("experience", &self.experience)
            .field("score", &self.score)
            .field("effects", &self.effects)
            .field("advancements_changed", &self.advancements_changed)
            .field("recipes_unlocked", &self.recipes_unlocked)
            .field("data", &self.data)
            .field("mode", &self.mode)
            .field("previous_mode", &self.previous_mode)
            .field("abilities", &self.abilities)
            .field("permission", &self.permission)
            .field("sleeping", &self.sleeping)
            .field("sleep_timer", &self.sleep_timer)
            .field("woke_from", &self.woke_from)
            .field("spawn", &self.spawn)
            .field("respawn_saved", &self.respawn_saved)
            .finish_non_exhaustive()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl TestRecord {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            inventory: vec![None; INVENTORY_SLOTS],
            armor: Default::default(),
            offhand: None,
            equipment: Equipment::default(),
            carried: None,
            selected: 0,
            craft2: Default::default(),
            craft2_result: None,
            inactive_inventory_carried: None,
            ender: vec![None; ENDER_SLOTS],
            body: BodyState::default(),
            food_heard: (20, 5.0),
            yaw: 0.0,
            pitch: 0.0,
            known_movement: Vec3::default(),
            presence: PlayerPresence::default(),
            carry: BodyCarry::default(),
            death: DeathState::default(),
            experience: Experience::default(),
            score: 0,
            effects: PlayerEffects::default(),
            advancements: Progress::default(),
            advancements_changed: BTreeSet::new(),
            recipes_unlocked: Vec::new(),
            data: PlayerData::default(),
            attachments: Default::default(),
            mode: GameMode::Survival,
            creative: false,
            previous_mode: None,
            abilities: PlayerAbilities::default(),
            permission: 0,
            sleeping: None,
            sleep_timer: 0,
            woke_from: None,
            spawn: None,
            respawn_saved: None,
        }
    }

    pub fn parts(&mut self) -> PlayerParts<'_> {
        PlayerParts {
            items: ItemsMut {
                inventory: &mut self.inventory,
                armor: &mut self.armor,
                offhand: &mut self.offhand,
                equipment: &mut self.equipment,
                carried: &mut self.carried,
            },
            selected: &mut self.selected,
            craft2: &mut self.craft2,
            craft2_result: &mut self.craft2_result,
            inactive_inventory_carried: &mut self.inactive_inventory_carried,
            ender: &mut self.ender,
        }
    }

    pub fn view(&self) -> PlayerPartsRef<'_> {
        PlayerPartsRef {
            items: ItemsRef {
                inventory: &self.inventory,
                armor: &self.armor,
                offhand: &self.offhand,
                equipment: &self.equipment,
                carried: &self.carried,
            },
            selected: self.selected,
            craft2: &self.craft2,
            craft2_result: &self.craft2_result,
            inactive_inventory_carried: &self.inactive_inventory_carried,
            ender: &self.ender,
        }
    }

    pub fn body_parts(&mut self) -> BodyParts<'_> {
        BodyParts {
            body: BodyCell::new(&mut self.body, &mut self.food_heard),
            yaw: &mut self.yaw,
            pitch: &mut self.pitch,
            known_movement: &mut self.known_movement,
            presence: &mut self.presence,
            carry: &mut self.carry,
            death: &mut self.death,
        }
    }

    pub fn body_view(&self) -> BodyPartsRef<'_> {
        BodyPartsRef {
            body: super::BodyRef::new(&self.body),
            yaw: self.yaw,
            pitch: self.pitch,
            known_movement: self.known_movement,
            presence: &self.presence,
            carry: &self.carry,
            death: self.death,
        }
    }

    pub fn both(&mut self) -> (PlayerParts<'_>, BodyParts<'_>) {
        (
            PlayerParts {
                items: ItemsMut {
                    inventory: &mut self.inventory,
                    armor: &mut self.armor,
                    offhand: &mut self.offhand,
                    equipment: &mut self.equipment,
                    carried: &mut self.carried,
                },
                selected: &mut self.selected,
                craft2: &mut self.craft2,
                craft2_result: &mut self.craft2_result,
                inactive_inventory_carried: &mut self.inactive_inventory_carried,
                ender: &mut self.ender,
            },
            BodyParts {
                body: BodyCell::new(&mut self.body, &mut self.food_heard),
                yaw: &mut self.yaw,
                pitch: &mut self.pitch,
                known_movement: &mut self.known_movement,
                presence: &mut self.presence,
                carry: &mut self.carry,
                death: &mut self.death,
            },
        )
    }

    pub fn progress_parts(&mut self) -> ProgressParts<'_> {
        ProgressParts {
            experience: &mut self.experience,
            score: &mut self.score,
            effects: &mut self.effects,
            advancements: &mut self.advancements,
            advancements_changed: &mut self.advancements_changed,
            recipes_unlocked: &mut self.recipes_unlocked,
            data: &mut self.data,
            attachments: &mut self.attachments,
        }
    }

    pub fn progress_view(&self) -> ProgressPartsRef<'_> {
        ProgressPartsRef {
            experience: self.experience,
            score: self.score,
            effects: &self.effects,
            advancements: &self.advancements,
            advancements_changed: &self.advancements_changed,
            recipes_unlocked: &self.recipes_unlocked,
            data: &self.data,
            attachments: &self.attachments,
        }
    }

    pub fn mode_parts(&mut self) -> ModeParts<'_> {
        ModeParts::new(
            &mut self.mode,
            &mut self.creative,
            &mut self.previous_mode,
            &mut self.abilities,
            &mut self.permission,
            &mut self.sleeping,
            &mut self.sleep_timer,
            &mut self.woke_from,
            &mut self.spawn,
            &mut self.respawn_saved,
        )
    }

    pub fn mode_view(&self) -> ModePartsRef<'_> {
        ModePartsRef {
            mode: self.mode,
            previous_mode: self.previous_mode,
            abilities: self.abilities,
            permission: self.permission,
            sleeping: self.sleeping,
            sleep_timer: self.sleep_timer,
            woke_from: self.woke_from,
            spawn: self.spawn,
            respawn_saved: self.respawn_saved.as_ref(),
        }
    }

    pub fn all(
        &mut self,
    ) -> (
        PlayerParts<'_>,
        BodyParts<'_>,
        ProgressParts<'_>,
        ModeParts<'_>,
    ) {
        (
            PlayerParts {
                items: ItemsMut {
                    inventory: &mut self.inventory,
                    armor: &mut self.armor,
                    offhand: &mut self.offhand,
                    equipment: &mut self.equipment,
                    carried: &mut self.carried,
                },
                selected: &mut self.selected,
                craft2: &mut self.craft2,
                craft2_result: &mut self.craft2_result,
                inactive_inventory_carried: &mut self.inactive_inventory_carried,
                ender: &mut self.ender,
            },
            BodyParts {
                body: BodyCell::new(&mut self.body, &mut self.food_heard),
                yaw: &mut self.yaw,
                pitch: &mut self.pitch,
                known_movement: &mut self.known_movement,
                presence: &mut self.presence,
                carry: &mut self.carry,
                death: &mut self.death,
            },
            ProgressParts {
                experience: &mut self.experience,
                score: &mut self.score,
                effects: &mut self.effects,
                advancements: &mut self.advancements,
                advancements_changed: &mut self.advancements_changed,
                recipes_unlocked: &mut self.recipes_unlocked,
                data: &mut self.data,
                attachments: &mut self.attachments,
            },
            ModeParts::new(
                &mut self.mode,
                &mut self.creative,
                &mut self.previous_mode,
                &mut self.abilities,
                &mut self.permission,
                &mut self.sleeping,
                &mut self.sleep_timer,
                &mut self.woke_from,
                &mut self.spawn,
                &mut self.respawn_saved,
            ),
        )
    }

    pub fn all_view(
        &self,
    ) -> (
        PlayerPartsRef<'_>,
        BodyPartsRef<'_>,
        ProgressPartsRef<'_>,
        ModePartsRef<'_>,
    ) {
        (
            self.view(),
            self.body_view(),
            self.progress_view(),
            self.mode_view(),
        )
    }
}

/// A slab for fixtures: real generational keys, each with a [`TestRecord`].
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct TestSlab(PlayerStore<(GuestLink, TestRecord)>);

#[cfg(any(test, feature = "test-support"))]
impl TestSlab {
    pub fn new() -> Self {
        Self::default()
    }

    /// A fresh live key, not yet listed.
    pub fn alloc(&mut self) -> PlayerKey {
        self.0
            .insert((GuestLink::Detached, TestRecord::new()))
            .expect("a test slab never fills")
    }

    /// A fresh live key whose body values start at `position`.
    pub fn alloc_at(&mut self, position: [f64; 3]) -> PlayerKey {
        let key = self.alloc();
        self.body_parts(key)
            .expect("a fresh key is live")
            .seed(position);
        key
    }

    pub fn record(&self, key: PlayerKey) -> Option<&TestRecord> {
        self.0.get(key).map(|(_, record)| record)
    }

    pub fn record_mut(&mut self, key: PlayerKey) -> Option<&mut TestRecord> {
        self.0.get_mut(key).map(|(_, record)| record)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl PlayerSlab for TestSlab {
    fn allocate(&mut self, _identity: ActorIdentity) -> Result<PlayerKey, SlabFull> {
        self.0.insert((GuestLink::Detached, TestRecord::new()))
    }

    fn is_live(&self, key: PlayerKey) -> bool {
        self.0.contains(key)
    }

    fn set_link(&mut self, key: PlayerKey, link: GuestLink) {
        if let Some((slot, _)) = self.0.get_mut(key) {
            *slot = link;
        }
    }

    fn link(&self, key: PlayerKey) -> Option<GuestLink> {
        self.0.get(key).map(|(link, _)| *link)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl PlayerRecords for TestSlab {
    fn parts(&mut self, key: PlayerKey) -> Option<PlayerParts<'_>> {
        self.record_mut(key).map(TestRecord::parts)
    }

    fn view(&self, key: PlayerKey) -> Option<PlayerPartsRef<'_>> {
        self.record(key).map(TestRecord::view)
    }

    fn mode_parts(&mut self, key: PlayerKey) -> Option<ModeParts<'_>> {
        self.record_mut(key).map(TestRecord::mode_parts)
    }

    fn mode_view(&self, key: PlayerKey) -> Option<ModePartsRef<'_>> {
        self.record(key).map(TestRecord::mode_view)
    }

    fn attachments(
        &self,
        key: PlayerKey,
    ) -> Option<&sunrise_mod_runtime::attachments::ResidentAttachments> {
        self.record(key).map(|record| &record.attachments)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl PlayerBodies for TestSlab {
    fn body_parts(&mut self, key: PlayerKey) -> Option<BodyParts<'_>> {
        self.record_mut(key).map(TestRecord::body_parts)
    }

    fn body_view(&self, key: PlayerKey) -> Option<BodyPartsRef<'_>> {
        self.record(key).map(TestRecord::body_view)
    }

    fn both(&mut self, key: PlayerKey) -> Option<(PlayerParts<'_>, BodyParts<'_>)> {
        self.record_mut(key).map(TestRecord::both)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl PlayerProgress for TestSlab {
    fn progress_parts(&mut self, key: PlayerKey) -> Option<ProgressParts<'_>> {
        self.record_mut(key).map(TestRecord::progress_parts)
    }

    fn progress_view(&self, key: PlayerKey) -> Option<ProgressPartsRef<'_>> {
        self.record(key).map(TestRecord::progress_view)
    }

    fn all(
        &mut self,
        key: PlayerKey,
    ) -> Option<(
        PlayerParts<'_>,
        BodyParts<'_>,
        ProgressParts<'_>,
        ModeParts<'_>,
    )> {
        self.record_mut(key).map(TestRecord::all)
    }

    fn all_view(
        &self,
        key: PlayerKey,
    ) -> Option<(
        PlayerPartsRef<'_>,
        BodyPartsRef<'_>,
        ProgressPartsRef<'_>,
        ModePartsRef<'_>,
    )> {
        self.record(key).map(TestRecord::all_view)
    }
}

/// The slab of the running test's thread, for fixtures that build rows apart from the hub.
#[cfg(test)]
pub(crate) struct ThreadSlab;

#[cfg(test)]
thread_local! {
    static THREAD_SLAB: std::cell::RefCell<TestSlab> = std::cell::RefCell::default();
}

#[cfg(test)]
impl ThreadSlab {
    pub(crate) fn alloc() -> PlayerKey {
        THREAD_SLAB.with_borrow_mut(TestSlab::alloc)
    }
}

#[cfg(test)]
impl PlayerSlab for ThreadSlab {
    fn allocate(&mut self, identity: ActorIdentity) -> Result<PlayerKey, SlabFull> {
        THREAD_SLAB.with_borrow_mut(|slab| slab.allocate(identity))
    }

    fn is_live(&self, key: PlayerKey) -> bool {
        THREAD_SLAB.with_borrow(|slab| slab.is_live(key))
    }

    fn set_link(&mut self, key: PlayerKey, link: GuestLink) {
        THREAD_SLAB.with_borrow_mut(|slab| slab.set_link(key, link));
    }

    fn link(&self, key: PlayerKey) -> Option<GuestLink> {
        THREAD_SLAB.with_borrow(|slab| slab.link(key))
    }
}

enum Slot<T> {
    Vacant {
        generation: NonZeroU32,
        next_free: Option<u32>,
    },
    /// Its generation ran out: the slot is never reused, so no key ever repeats.
    Retired,
    Live {
        generation: NonZeroU32,
        value: T,
    },
}

/// Values by key. Lookups are a bounds check and a generation compare; steady-state inserts and
/// removes reuse freed slots and do not allocate.
pub struct PlayerStore<T> {
    slots: Vec<Slot<T>>,
    free: Option<u32>,
    live: u32,
}

impl<T> Default for PlayerStore<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> PlayerStore<T> {
    pub const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: None,
            live: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.live as usize
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    pub fn insert(&mut self, value: T) -> Result<PlayerKey, SlabFull> {
        if let Some(index) = self.free {
            let Slot::Vacant {
                generation,
                next_free,
            } = self.slots[index as usize]
            else {
                unreachable!("the free list holds vacant slots");
            };
            self.free = next_free;
            self.slots[index as usize] = Slot::Live { generation, value };
            self.live += 1;
            return Ok(PlayerKey::from_parts(index, generation));
        }
        let index = u32::try_from(self.slots.len())
            .ok()
            .filter(|&index| index != u32::MAX)
            .ok_or(SlabFull)?;
        let generation = NonZeroU32::MIN;
        self.slots.push(Slot::Live { generation, value });
        self.live += 1;
        Ok(PlayerKey::from_parts(index, generation))
    }

    /// The value of `key`, or `None` when it was removed, whatever now sits in its slot.
    pub fn remove(&mut self, key: PlayerKey) -> Option<T> {
        self.get(key)?;
        let index = key.index();
        let slot = &mut self.slots[index as usize];
        let Slot::Live { generation, .. } = *slot else {
            unreachable!("checked live above");
        };
        let next = match generation.checked_add(1) {
            Some(generation) => Slot::Vacant {
                generation,
                next_free: self.free,
            },
            None => Slot::Retired,
        };
        let Slot::Live { value, .. } = std::mem::replace(slot, next) else {
            unreachable!("checked live above");
        };
        if !matches!(slot, Slot::Retired) {
            self.free = Some(index);
        }
        self.live -= 1;
        Some(value)
    }

    pub fn get(&self, key: PlayerKey) -> Option<&T> {
        match self.slots.get(key.index() as usize)? {
            Slot::Live { generation, value } if *generation == key.generation() => Some(value),
            _ => None,
        }
    }

    pub fn get_mut(&mut self, key: PlayerKey) -> Option<&mut T> {
        match self.slots.get_mut(key.index() as usize)? {
            Slot::Live { generation, value } if *generation == key.generation() => Some(value),
            _ => None,
        }
    }

    /// Distinct live keys' values at once; `None` if any key is stale or two are the same.
    pub fn get_disjoint_mut<const N: usize>(
        &mut self,
        keys: [PlayerKey; N],
    ) -> Option<[&mut T; N]> {
        for (at, key) in keys.iter().enumerate() {
            self.get(*key)?;
            if keys[..at].contains(key) {
                return None;
            }
        }
        let slots = self
            .slots
            .get_disjoint_mut(keys.map(|key| key.index() as usize))
            .ok()?;
        Some(slots.map(|slot| match slot {
            Slot::Live { value, .. } => value,
            _ => unreachable!("checked live above"),
        }))
    }

    pub fn contains(&self, key: PlayerKey) -> bool {
        self.get(key).is_some()
    }

    /// Live values in slot order.
    pub fn iter(&self) -> impl Iterator<Item = (PlayerKey, &T)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| match slot {
                Slot::Live { generation, value } => {
                    Some((PlayerKey::from_parts(index as u32, *generation), value))
                }
                _ => None,
            })
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (PlayerKey, &mut T)> {
        self.slots
            .iter_mut()
            .enumerate()
            .filter_map(|(index, slot)| match slot {
                Slot::Live { generation, value } => {
                    Some((PlayerKey::from_parts(index as u32, *generation), value))
                }
                _ => None,
            })
    }

    /// Frees every live slot as `remove` does, so every key issued so far finds nothing.
    pub fn clear(&mut self) {
        let keys: Vec<PlayerKey> = self.iter().map(|(key, _)| key).collect();
        for key in keys {
            self.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_found_by_its_key_until_removed() {
        let mut store = PlayerStore::new();
        assert!(store.is_empty());
        let a = store.insert("a").unwrap();
        let b = store.insert("b").unwrap();
        assert_eq!(
            (store.len(), store.get(a), store.get(b)),
            (2, Some(&"a"), Some(&"b"))
        );
        *store.get_mut(b).unwrap() = "bb";
        assert_eq!(store.remove(b), Some("bb"));
        assert_eq!(
            (store.len(), store.get(b), store.contains(a)),
            (1, None, true)
        );
    }

    #[test]
    fn a_removed_key_stays_refused_after_its_slot_is_reused() {
        let mut store = PlayerStore::new();
        let old = store.insert(1).unwrap();
        assert_eq!(store.remove(old), Some(1));
        let new = store.insert(2).unwrap();
        assert_eq!(new.index(), old.index());
        assert_ne!(new, old);
        assert_eq!(store.get(old), None);
        assert_eq!(store.get_mut(old), None);
        assert_eq!(store.remove(old), None);
        assert_eq!(store.get(new), Some(&2));
    }

    #[test]
    fn a_reused_slot_gets_the_next_generation() {
        let mut store = PlayerStore::new();
        let first = store.insert(()).unwrap();
        assert_eq!(first.generation().get(), 1);
        store.remove(first);
        let second = store.insert(()).unwrap();
        store.remove(second);
        let third = store.insert(()).unwrap();
        assert_eq!(
            [second.generation().get(), third.generation().get()],
            [2, 3]
        );
    }

    #[test]
    fn freed_slots_are_reused_most_recent_first_before_the_store_grows() {
        let mut store = PlayerStore::new();
        let keys: Vec<PlayerKey> = (0..3).map(|n| store.insert(n).unwrap()).collect();
        store.remove(keys[0]);
        store.remove(keys[2]);
        assert_eq!(store.insert(10).unwrap().index(), 2);
        assert_eq!(store.insert(11).unwrap().index(), 0);
        assert_eq!(store.insert(12).unwrap().index(), 3);
    }

    #[test]
    fn iteration_visits_live_values_in_slot_order_with_working_keys() {
        let mut store = PlayerStore::new();
        let keys: Vec<PlayerKey> = (0..4).map(|n| store.insert(n * 10).unwrap()).collect();
        store.remove(keys[1]);
        let seen: Vec<(PlayerKey, i32)> = store.iter().map(|(key, value)| (key, *value)).collect();
        assert_eq!(seen, vec![(keys[0], 0), (keys[2], 20), (keys[3], 30)]);
        for (_, value) in store.iter_mut() {
            *value += 1;
        }
        assert_eq!(store.get(keys[2]), Some(&21));
    }

    #[test]
    fn a_slot_at_the_last_generation_retires_and_is_never_reused() {
        let mut store = PlayerStore::new();
        let key = store.insert(1).unwrap();
        store.slots[0] = Slot::Live {
            generation: NonZeroU32::MAX,
            value: 1,
        };
        let last = PlayerKey::from_parts(key.index(), NonZeroU32::MAX);
        assert_eq!(store.remove(last), Some(1));
        assert!(matches!(store.slots[0], Slot::Retired));
        let next = store.insert(2).unwrap();
        assert_eq!(next.index(), 1);
        assert_eq!(store.get(last), None);
    }

    #[test]
    fn disjoint_borrows_refuse_duplicates_and_stale_keys() {
        let mut store = PlayerStore::new();
        let a = store.insert(1).unwrap();
        let b = store.insert(2).unwrap();
        let [x, y] = store.get_disjoint_mut([a, b]).unwrap();
        std::mem::swap(x, y);
        assert_eq!((store.get(a), store.get(b)), (Some(&2), Some(&1)));
        assert!(store.get_disjoint_mut([a, a]).is_none());
        store.remove(b);
        assert!(store.get_disjoint_mut([a, b]).is_none());
    }

    #[test]
    fn clearing_refuses_every_key_issued_before() {
        let mut store = PlayerStore::new();
        let keys: Vec<PlayerKey> = (0..3).map(|n| store.insert(n).unwrap()).collect();
        store.clear();
        assert!(store.is_empty());
        assert!(keys.iter().all(|key| store.get(*key).is_none()));
        let again = store.insert(9).unwrap();
        assert!(keys.iter().all(|key| *key != again));
    }
}
