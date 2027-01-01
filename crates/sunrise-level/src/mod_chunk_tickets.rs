//! The chunk tickets native mods hold through their ticket controllers
//! (NeoForge's `TicketController`): one ticket per (controller, owner, chunk),
//! so two machines in one chunk don't release
//! each other's. `Streaming` keeps the union with `/forceload`'s chunks in its
//! `forced` set, which is all loading and ticking read.
use crate::fast_hash::FxHashMap;
pub use mod_api::world::mod_chunk_tickets::{ModTicket, TicketOwner};
use std::collections::BTreeSet;

/// The tickets of one level.
#[derive(Debug, Default)]
pub struct ModTickets {
    held: BTreeSet<ModTicket>, // LOOKUP
    /// Read from the save, not yet validated: they hold nothing until
    /// `take_loaded` hands them out and the survivors are inserted.
    loaded: Vec<ModTicket>,
    /// Per chunk: how many tickets hold it, and how many of those force natural spawning.
    per_chunk: FxHashMap<(i32, i32), (u32, u32)>, // LOOKUP
}

impl ModTickets {
    /// Tickets read from a save, whose controllers are registered (the save
    /// drops the others): they wait in the loaded set for validation and hold
    /// nothing yet. Tickets already held are unaffected.
    pub fn stage_saved(&mut self, saved: Vec<ModTicket>) {
        self.loaded = saved;
    }
    /// Hold `ticket`: true when it was new.
    pub fn insert(&mut self, ticket: ModTicket) -> bool {
        let (chunk, spawning) = (ticket.chunk, ticket.natural_spawning);
        let new = self.held.insert(ticket);
        if new {
            let counts = self.per_chunk.entry(chunk).or_default();
            counts.0 += 1;
            counts.1 += u32::from(spawning);
        }
        new
    }
    /// Release `ticket`: true when it was held.
    pub fn remove(&mut self, ticket: &ModTicket) -> bool {
        let held = self.held.remove(ticket);
        if held && let Some(counts) = self.per_chunk.get_mut(&ticket.chunk) {
            counts.0 -= 1;
            counts.1 -= u32::from(ticket.natural_spawning);
            if counts.0 == 0 {
                self.per_chunk.remove(&ticket.chunk);
            }
        }
        held
    }
    /// Whether any mod holds `chunk`.
    pub fn holds(&self, chunk: (i32, i32)) -> bool {
        self.per_chunk.contains_key(&chunk)
    }
    /// Whether a ticket that forces natural spawning holds `chunk`
    /// (`TicketStorage.shouldForceNaturalSpawning`).
    pub fn forces_natural_spawning(&self, chunk: (i32, i32)) -> bool {
        self.per_chunk
            .get(&chunk)
            .is_some_and(|counts| counts.1 > 0)
    }
    /// The chunks any mod holds.
    pub fn chunks(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.per_chunk.keys().copied() // ORDER-FREE: only counted by a test
    }
    /// The loaded tickets still to validate, taken out of the store.
    pub fn take_loaded(&mut self) -> Vec<ModTicket> {
        std::mem::take(&mut self.loaded)
    }
    /// Whether tickets loaded from the save wait for validation.
    pub fn has_loaded(&self) -> bool {
        !self.loaded.is_empty()
    }
    /// The tickets `controller` holds, in order.
    pub fn of_controller(&self, controller: u32) -> impl Iterator<Item = &ModTicket> {
        self.held.iter().filter(move |t| t.controller == controller) // ORDER-FREE: sorted keys
    }
    /// Every ticket to save, the loaded ones not yet validated included.
    pub fn to_save(&self) -> impl Iterator<Item = &ModTicket> {
        self.held.iter().chain(&self.loaded) // ORDER-FREE: sorted keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::world::mod_chunk_tickets::{ControllerTickets, TicketSet, TicketValidation};
    use std::collections::BTreeMap;

    fn ticket(controller: u32, owner: TicketOwner, chunk: (i32, i32)) -> ModTicket {
        ModTicket {
            controller,
            owner,
            chunk,
            natural_spawning: false,
        }
    }

    #[test]
    fn a_chunk_is_held_while_any_ticket_holds_it() {
        let mut tickets = ModTickets::default();
        let (a, b) = (TicketOwner::Block([1, 2, 3]), TicketOwner::Entity(9));
        assert!(tickets.insert(ticket(0, a, (0, 0))));
        assert!(!tickets.insert(ticket(0, a, (0, 0))));
        assert!(tickets.insert(ticket(0, b, (0, 0))));
        // The same owner under another controller is another ticket.
        assert!(tickets.insert(ticket(1, a, (0, 0))));
        assert!(tickets.remove(&ticket(0, a, (0, 0))));
        assert!(!tickets.remove(&ticket(0, a, (0, 0))));
        assert!(tickets.holds((0, 0)));
        assert_eq!(tickets.of_controller(0).count(), 1);
        assert!(tickets.remove(&ticket(0, b, (0, 0))));
        assert!(tickets.remove(&ticket(1, a, (0, 0))));
        assert!(!tickets.holds((0, 0)));
        assert_eq!(tickets.chunks().count(), 0);
    }

    #[test]
    fn natural_spawning_is_forced_while_any_such_ticket_holds_the_chunk() {
        let mut tickets = ModTickets::default();
        let owner = TicketOwner::Entity(1);
        let spawning = ModTicket {
            natural_spawning: true,
            ..ticket(0, owner, (2, 2))
        };
        assert!(tickets.insert(ticket(0, owner, (2, 2))));
        assert!(tickets.holds((2, 2)) && !tickets.forces_natural_spawning((2, 2)));
        // The same owner holds both kinds apart.
        assert!(tickets.insert(spawning.clone()));
        assert!(tickets.forces_natural_spawning((2, 2)));
        assert!(tickets.remove(&spawning));
        assert!(tickets.holds((2, 2)) && !tickets.forces_natural_spawning((2, 2)));
    }

    #[test]
    fn saved_tickets_wait_for_validation_and_hold_nothing_yet() {
        let saved = vec![ticket(0, TicketOwner::Entity(1), (4, 4))];
        let mut tickets = ModTickets::default();
        tickets.stage_saved(saved);
        assert!(tickets.has_loaded() && !tickets.holds((4, 4)));
        assert_eq!(tickets.to_save().count(), 1);
        for ticket in tickets.take_loaded() {
            tickets.insert(ticket);
        }
        assert!(tickets.holds((4, 4)));
    }

    fn set(plain: &[[i32; 2]], spawning: &[[i32; 2]]) -> TicketSet {
        TicketSet {
            non_natural_spawning: plain.to_vec(),
            natural_spawning: spawning.to_vec(),
        }
    }

    #[test]
    fn validation_shows_and_removes_the_controllers_staged_tickets() {
        let (block, kept_block, entity) = (
            TicketOwner::Block([1, 2, 3]),
            TicketOwner::Block([2, 3, 4]),
            TicketOwner::Entity(9),
        );
        let expected_blocks = BTreeMap::from([
            ([1, 2, 3], set(&[[0, 0], [0, 1]], &[])),
            ([2, 3, 4], set(&[[2, 2]], &[])),
        ]);
        let expected_entities = BTreeMap::from([(9, set(&[[5, 5]], &[]))]);
        let mut rows = vec![
            ticket(0, block, (0, 0)),
            ticket(0, block, (0, 1)),
            ticket(0, kept_block, (2, 2)),
            ticket(0, entity, (5, 5)),
        ];
        {
            let mut v = ControllerTickets::new(&mut rows);
            assert_eq!(v.block_tickets(), &expected_blocks);
            assert_eq!(v.entity_tickets(), &expected_entities);
            assert!(v.remove_block_ticket([1, 2, 3], [0, 1], false));
            assert!(!v.remove_block_ticket([1, 2, 3], [0, 1], false));
            assert_eq!(v.block_tickets(), &expected_blocks);
            assert_eq!(v.entity_tickets(), &expected_entities);
            assert_eq!(v.remove_entity_tickets(9), 1);
            assert_eq!(v.remove_entity_tickets(9), 0);
            assert_eq!(v.entity_tickets(), &expected_entities);
            assert_eq!(v.remove_block_tickets([1, 2, 3]), 1);
            assert_eq!(v.remove_block_tickets([1, 2, 3]), 0);
            assert_eq!(v.block_tickets(), &expected_blocks);
            v.publish_removals();
        }
        assert_eq!(rows, [ticket(0, kept_block, (2, 2))]);
    }

    #[test]
    fn validation_removes_either_kind_apart_and_remove_all_removes_both() {
        let owner = TicketOwner::Block([4, 5, 6]);
        let plain = ticket(0, owner, (3, 3));
        let spawning = ModTicket {
            natural_spawning: true,
            ..ticket(0, owner, (3, 3))
        };
        let expected_block = BTreeMap::from([([4, 5, 6], set(&[[3, 3]], &[[3, 3]]))]);
        let mut rows = vec![plain.clone(), spawning.clone()];
        {
            let mut v = ControllerTickets::new(&mut rows);
            assert_eq!(v.block_tickets(), &expected_block);
            // A singular removal takes the kind it names and leaves the other,
            // while the lent original map stays fixed for the invocation.
            assert!(v.remove_block_ticket([4, 5, 6], [3, 3], true));
            assert!(!v.remove_block_ticket([4, 5, 6], [3, 3], true));
            assert_eq!(v.block_tickets(), &expected_block);
            v.publish_removals();
        }
        assert_eq!(rows.as_slice(), std::slice::from_ref(&plain));

        rows.push(spawning.clone());
        {
            let mut v = ControllerTickets::new(&mut rows);
            assert_eq!(v.block_tickets(), &expected_block);
            assert!(v.remove_block_ticket([4, 5, 6], [3, 3], true));
            assert!(v.remove_block_ticket([4, 5, 6], [3, 3], false));
            assert!(!v.remove_block_ticket([4, 5, 6], [3, 3], false));
            assert_eq!(v.block_tickets(), &expected_block);
            v.publish_removals();
        }
        assert!(rows.is_empty());

        // The other order.
        rows.extend([plain.clone(), spawning.clone()]);
        {
            let mut v = ControllerTickets::new(&mut rows);
            assert!(v.remove_block_ticket([4, 5, 6], [3, 3], false));
            assert!(!v.remove_block_ticket([4, 5, 6], [3, 3], false));
            assert_eq!(v.block_tickets(), &expected_block);
            v.publish_removals();
        }
        assert_eq!(rows, [spawning]);

        // Remove-all takes both and keeps the original map intact.
        rows.push(plain);
        {
            let mut v = ControllerTickets::new(&mut rows);
            assert_eq!(v.remove_block_tickets([4, 5, 6]), 2);
            assert_eq!(v.remove_block_tickets([4, 5, 6]), 0);
            assert_eq!(v.block_tickets(), &expected_block);
            v.publish_removals();
        }
        assert!(rows.is_empty());

        let entity = TicketOwner::Entity(7);
        let entity_plain = ticket(0, entity, (1, 1));
        let entity_spawning = ModTicket {
            natural_spawning: true,
            ..ticket(0, entity, (1, 1))
        };
        let expected_entity = BTreeMap::from([(7, set(&[[1, 1]], &[[1, 1]]))]);
        rows.extend([entity_plain.clone(), entity_spawning]);
        {
            let mut v = ControllerTickets::new(&mut rows);
            assert_eq!(v.entity_tickets(), &expected_entity);
            assert!(v.remove_entity_ticket(7, [1, 1], true));
            assert!(!v.remove_entity_ticket(7, [1, 1], true));
            assert_eq!(v.entity_tickets(), &expected_entity);
            v.publish_removals();
        }
        assert_eq!(rows, [entity_plain]);
    }
}
