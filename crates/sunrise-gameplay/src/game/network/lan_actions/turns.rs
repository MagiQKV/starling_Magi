use sunrise_sim::lan::GuestRead;

use crate::game::server_side::players::{Member, PlayerRecord};

pub enum CombatPlayer<'a> {
    /// The acting player: its boxes are the turn's (`lp.common.pl`, `lp.pl`).
    Actor,
    /// A player resting or suspended in the host: the console (`row: None`) or a guest.
    Home {
        member: Member,
        record: &'a PlayerRecord,
        row: Option<GuestRead<'a>>,
    },
}
