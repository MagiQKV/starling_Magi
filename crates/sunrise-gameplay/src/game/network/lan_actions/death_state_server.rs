use crate::game::server_side::players::{ServerPlayers, ServerPlayersRef};
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_gameplay_common::game::lan_actions::death_state::FatalSource;
use sunrise_sim::lan::PlayerBodies as _;

impl crate::game::ServerGame<'_> {
    /// A veto belongs to the guest's living body, not its replaceable combat history.
    pub(in crate::game::server_side) fn guest_death_canceled(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        fatal: Option<&FatalSource>,
    ) -> bool {
        let Some(guest) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.get(gi))
        else {
            return false;
        };
        let (entity, key) = (guest.entity_id as u32, guest.player);
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        if players
            .body_view(key)
            .is_some_and(|body| body.death.death_canceled)
        {
            return true;
        }
        let Some(fatal) =
            fatal.filter(|_| mod_api::__private::listened(mod_api::HookId::LivingDeath))
        else {
            return false;
        };
        let source = fatal.source();
        let weapon = fatal.weapon().and_then(|stack| stack.try_into_api().ok());
        let mut cancel = false;
        self.native_living_death(
            lp,
            entity,
            "minecraft:player",
            &source,
            weapon.as_ref(),
            &mut cancel,
        );
        if cancel {
            let mut players =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            if let Some(mut body) = players.body_parts(key) {
                if let Some(motion) = body.body.motion_mut() {
                    motion.health.dead = false;
                }
                body.death.death_canceled = body.body.view().health() <= 0.0;
                if !body.death.death_canceled {
                    body.death.death_time = 0;
                }
            }
        }
        cancel
    }
    /// The fatal source of a guest's death, read before `living_death` and
    /// kept for the drops and the death's tail.
    pub(in crate::game::server_side) fn guest_fatal_source(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        gi: usize,
        conn: u32,
    ) -> FatalSource {
        let (damage_type, causing) = self.guest_damage_source(lp, conn);
        let guest = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.get(gi));
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let parts = guest.and_then(|guest| players.body_view(guest.player));
        let body = parts.and_then(|parts| parts.body.motion());
        let accepted = body
            .and_then(|body| body.health.accepted_hit.as_ref())
            .or(parts.and_then(|parts| parts.carry.carried_hit.as_ref()))
            .filter(|hit| {
                damage_type != "minecraft:generic_kill" || hit.source().damage_type == damage_type
            })
            .cloned();
        FatalSource {
            accepted,
            damage_type,
            causing,
        }
    }
}
