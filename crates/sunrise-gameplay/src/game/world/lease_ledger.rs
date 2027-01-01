//! The server's lease ledger: every lease token names one slot here, which holds a pin on its exact lifetime (I-SET.1).
use super::level_life::{LevelPin, SlotFault};
use super::levels::Levels;
use sunrise_gameplay_common::game::transactions::LevelKey;
use sunrise_gameplay_common::game::transactions::lease::{
    LeaseFault, LeaseHost, LeaseMint, LevelLeaseToken, lease_leaks,
};

/// Room kept for leaked tokens so the leak path never allocates.
const LEAK_RESERVE: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum LeaseOwnerTag {
    Journal,
    Plan,
    Deferred,
    Immediate,
    Orphan,
}

struct LeaseSlot {
    generation: u32,
    pin: Option<LevelPin>,
    owner: LeaseOwnerTag,
}

pub(in crate::game) struct LeaseLedger {
    slots: Vec<LeaseSlot>,
    free: Vec<u32>,
}

impl Default for LeaseLedger {
    fn default() -> Self {
        lease_leaks::reserve(LEAK_RESERVE);
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }
}

impl LeaseLedger {
    fn slot(&self, slot: u32, generation: u32) -> Result<&LeaseSlot, LeaseFault> {
        let found = self
            .slots
            .get(slot as usize)
            .ok_or(LeaseFault::UnknownSlot)?;
        if found.generation != generation {
            return Err(LeaseFault::StaleGeneration);
        }
        Ok(found)
    }

    fn hold(&mut self, pin: LevelPin, owner: LeaseOwnerTag) -> (u32, u32) {
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                self.slots.push(LeaseSlot {
                    generation: 0,
                    pin: None,
                    owner,
                });
                u32::try_from(self.slots.len() - 1).expect("lease slots fit u32")
            }
        };
        let slot = &mut self.slots[index as usize];
        slot.pin = Some(pin);
        slot.owner = owner;
        (index, slot.generation)
    }

    fn free_slot(&mut self, index: u32) -> Option<(LevelPin, LeaseOwnerTag)> {
        let slot = self.slots.get_mut(index as usize)?;
        let pin = slot.pin.take()?;
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(index);
        Some((pin, slot.owner))
    }

    /// Turn rest and stop: releases every slot named by `lease_leaks` and reports each as a slot-local fault.
    pub(in crate::game) fn reconcile_leaks(&mut self, levels: &mut Levels) -> usize {
        let mut leaked = Vec::new();
        lease_leaks::drain(|slot, generation| leaked.push((slot, generation)));
        let mut released = 0;
        for (slot, generation) in leaked {
            if self.slot(slot, generation).is_err() {
                continue;
            }
            if let Some((pin, owner)) = self.free_slot(slot) {
                let key = pin.key();
                drop(pin);
                log::error!(
                    "a {owner:?} lease on {} leaked without release",
                    key.dim.id()
                );
                levels.mark_faulted(key, SlotFault::LeaseBroken { owner });
                released += 1;
            }
        }
        released
    }

    pub(in crate::game) fn held(&self) -> usize {
        self.slots.len() - self.free.len()
    }
}

/// The `LeaseHost` the server hands to gameplay-common: the ledger plus the registry it pins through.
pub(in crate::game) struct ServerLeases<'a> {
    ledger: &'a mut LeaseLedger,
    levels: &'a mut Levels,
    owner: LeaseOwnerTag,
}

impl<'a> ServerLeases<'a> {
    pub(in crate::game) fn new(
        ledger: &'a mut LeaseLedger,
        levels: &'a mut Levels,
        owner: LeaseOwnerTag,
    ) -> Self {
        Self {
            ledger,
            levels,
            owner,
        }
    }
}

impl LeaseHost for ServerLeases<'_> {
    fn lease(&mut self, key: LevelKey) -> Option<LevelLeaseToken> {
        let pin = self.levels.pin_key(key).ok()?;
        let (slot, generation) = self.ledger.hold(pin, self.owner);
        Some(LevelLeaseToken::mint(
            &LeaseMint::for_host(self),
            key,
            slot,
            generation,
        ))
    }

    fn lease_again(&mut self, of: &LevelLeaseToken) -> Result<LevelLeaseToken, LeaseFault> {
        let key = self.resolve(of)?;
        let (slot, generation) = of.slot();
        let pin = self
            .ledger
            .slot(slot, generation)?
            .pin
            .clone()
            .ok_or(LeaseFault::LifetimeEnded)?;
        let (slot, generation) = self.ledger.hold(pin, self.owner);
        Ok(LevelLeaseToken::mint(
            &LeaseMint::for_host(self),
            key,
            slot,
            generation,
        ))
    }

    fn release(&mut self, token: LevelLeaseToken) -> Result<LevelKey, LeaseFault> {
        let checked = self.resolve(&token);
        let (key, slot, _) = token.retire(&LeaseMint::for_host(self));
        checked?;
        self.ledger
            .free_slot(slot)
            .ok_or(LeaseFault::LifetimeEnded)?;
        Ok(key)
    }

    fn resolve(&self, token: &LevelLeaseToken) -> Result<LevelKey, LeaseFault> {
        let (slot, generation) = token.slot();
        let pin = self
            .ledger
            .slot(slot, generation)?
            .pin
            .as_ref()
            .ok_or(LeaseFault::LifetimeEnded)?;
        let key = pin.key();
        if key != token.key() || key.dim != token.key().dim {
            return Err(LeaseFault::KeyMismatch);
        }
        if pin.life().phase() == super::level_life::LifePhase::Retired {
            return Err(LeaseFault::LifetimeEnded);
        }
        Ok(key)
    }
}
