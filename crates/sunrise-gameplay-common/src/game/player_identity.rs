//! Common player identity wrappers dispatching via `side_ops::player`.
use mod_api::PlayerRef;

pub trait PlayerIdentityGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// Wire entity id of the acting server player or connected window player (0 if absent).
    fn own_entity_id(&self, lp: &crate::game::Turn<Self::TurnSide>) -> i32 {
        self.side_own_entity_id(lp)
    }

    /// The acting or window player's UUID, as servers know it.
    fn own_uuid(&self, lp: &crate::game::Turn<Self::TurnSide>) -> u128 {
        self.own_profile_uuid(lp).unwrap_or_default()
    }

    /// Profile UUID of the acting server player (or legacy local body) / connected client.
    fn own_profile_uuid(&self, lp: &crate::game::Turn<Self::TurnSide>) -> Option<u128> {
        self.side_own_profile_uuid(lp)
    }

    /// Profile name of the acting server player or connected window player.
    fn own_profile_name(&self, lp: &crate::game::Turn<Self::TurnSide>) -> String {
        self.side_own_profile_name(lp)
    }

    /// Logged-in window player handle (`None` on server roles).
    fn local_player(&self) -> Option<PlayerRef> {
        self.side_local_player()
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> PlayerIdentityGameExt1<'__sg> for G {}

use crate::game::side_ops::player::PlayerSideGameExt as _;
