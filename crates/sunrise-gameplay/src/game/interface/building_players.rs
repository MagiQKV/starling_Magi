//! Live player boxes that block placement in a dimension while another player acts.
use super::Dim;
use crate::game::server_side::players::Member;
use sunrise_core::geometry::Aabb;
use sunrise_sim::lan::GuestRead;

impl crate::game::ServerGame<'_> {
    /// Bodies of the players other than the actor that block building in `dim`, read live, allocation-free.
    pub fn building_boxes(&self, dim: Dim) -> impl Iterator<Item = Aabb> + '_ {
        let players = &self.server.players;
        let actor = players.actor();
        let hub_rows = self
            .server
            .lan
            .iter()
            .flat_map(|host| host.hub.guests.simulation_iter())
            .filter_map(move |g| {
                if actor == Some(g.player) {
                    return None;
                }
                if let Some(susp) = players.suspension(Member::Player(g.player)) {
                    if susp.level != dim || g.is_fake() {
                        return None;
                    }
                    let record = players.get(g.player)?;
                    if record.mode_view().spectator() {
                        return None;
                    }
                    let body = record.common.player.as_deref()?;
                    return (!body.health.dead_or_dying()).then(|| body.bounds());
                }
                if Dim::try_from_id(&g.dimension) != Some(dim) {
                    return None;
                }
                let read = GuestRead::of(g, players)?;
                (read.participates_in_player_simulation()
                    && read.placed
                    && read.loaded
                    && read.blocks_building())
                .then(|| read.bounds())
            });
        let console = players
            .suspension(Member::Console)
            .filter(|s| s.level == dim)
            .and_then(|_| {
                let record = players.console()?;
                if record.mode_view().spectator() {
                    return None;
                }
                let body = record.common.player.as_deref()?;
                (!body.health.dead_or_dying()).then(|| body.bounds())
            })
            .into_iter();
        hub_rows.chain(console)
    }
}
