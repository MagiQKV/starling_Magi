//! Save visibility while authoritative rows are lent out.

impl crate::game::ServerGame<'_> {
    /// Keep a held-out entity inaccessible until its copy has been stored back.
    pub fn with_entity_held_out<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        action: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> R {
        let _save_lease = sunrise_gameplay_common::game::transactions::SaveGateLease::enter();
        if mod_api::__private::mods().is_empty() {
            return action(self, lp);
        }
        self.server.held_out.push(id);
        let result = action(self, lp);
        self.server.held_out.pop();
        result
    }

    /// Lets a shared callback read the held entity without a later mutable callback touching it before its tick stores it back.
    pub fn with_held_entity_read<R>(&mut self, id: u32, action: impl FnOnce(&Self) -> R) -> R {
        let held = self.server.held_out.last() == Some(&id);
        if held {
            self.server.held_out.pop();
        }
        let result = action(self);
        if held {
            self.server.held_out.push(id);
        }
        result
    }
}
