//! Borrow the storage a player's active guest turn actually owns.

use super::super::PlayerProgress;
use super::super::guest_list::GuestList;
use crate::{advancements::Progress, recipe_book::Settings};
use std::collections::BTreeSet;

/// The advancement fields swapped together when entering and leaving a guest.
pub struct AdvancementState<'a> {
    pub progress: &'a mut Progress,
    pub changed: &'a mut BTreeSet<usize>,
    pub unlocked: &'a mut Vec<String>,
    pub book: &'a mut Settings,
    pub disk_loaded: bool,
}

/// The acting connection's live storage; every other player's is its record's.
pub struct AdvancementOwners<'a, P: PlayerProgress> {
    live: Option<(u32, AdvancementState<'a>)>,
    players: &'a mut P,
}

impl<'a, P: PlayerProgress> AdvancementOwners<'a, P> {
    /// No player is acting: every guest resolves through its record.
    pub fn at_rest(players: &'a mut P) -> Self {
        Self {
            live: None,
            players,
        }
    }

    /// `actor` is the acting connection; its state is `live`.
    pub fn active(actor: u32, live: AdvancementState<'a>, players: &'a mut P) -> Self {
        Self {
            live: Some((actor, live)),
            players,
        }
    }

    /// The actor's live state, or the record's progress with `book: &mut data.recipe_book`.
    pub fn state<'b>(
        &'b mut self,
        guests: &'b GuestList,
        index: usize,
    ) -> Option<AdvancementState<'b>> {
        let guest = guests.get(index)?;
        if let Some((actor, live)) = self.live.as_mut()
            && *actor == guest.conn
        {
            return Some(AdvancementState {
                progress: live.progress,
                changed: live.changed,
                unlocked: live.unlocked,
                book: live.book,
                disk_loaded: live.disk_loaded,
            });
        }
        let parts = self.players.progress_parts(guest.player)?;
        let disk_loaded = parts.data.disk_loaded;
        Some(AdvancementState {
            progress: parts.advancements,
            changed: parts.advancements_changed,
            unlocked: parts.recipes_unlocked,
            book: &mut parts.data.recipe_book,
            disk_loaded,
        })
    }
}
