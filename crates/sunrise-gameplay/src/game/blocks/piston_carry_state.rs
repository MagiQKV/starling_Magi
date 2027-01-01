//! Position-owned state follows the payload; observers are invalidated at the owning boundary.
use crate::game::ServerGame;
use crate::game::server_side::lan_crafting::conn_player;
use sunrise_gameplay_common::game::piston_carry_common::PositionChange;
use sunrise_level::world::BlockEntityExtras;

impl ServerGame<'_> {
    /// Runs before with_level returns: no menu, ticker, save or packet sees an old owner.
    pub(in crate::game::server_side) fn finish_piston_position_changes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        changes: Vec<PositionChange>,
    ) {
        if changes.is_empty() {
            return;
        }
        for change in changes {
            match change {
                PositionChange::Carry { from, to, partner } => {
                    for at in [from, to] {
                        let p = [at.0, at.1, at.2];
                        lp.lv.anims.remove_position(p);
                        lp.common.lv.world.shulkers.remove(&p);
                        lp.common.lv.world.chest_openers.remove(&at);
                        lp.lv.lid_openers.remove(&at);
                        lp.lv.lid_opener_entities.remove(&at);
                    }
                    self.server
                        .mod_container_viewers
                        .retain(|(_, at), _| *at != from);
                    if lp
                        .common
                        .lv
                        .world
                        .block_entities
                        .carried(&to)
                        .map(|c| &c.entity)
                        .or_else(|| lp.common.lv.world.block_entities.get(&to))
                        .is_some_and(|e| {
                            matches!(e, sunrise_level::containers::BlockEntity::Jukebox(_))
                        })
                    {
                        self.jukebox_removed(lp, [from.0, from.1, from.2]);
                    }
                    if lp
                        .common
                        .pl
                        .container
                        .is_some_and(|at| at == from || Some(at) == partner)
                    {
                        self.side_close_container(lp);
                    }
                    let players = &self.server.players;
                    let turn = &*lp.pl;
                    let guests: Vec<_> = self
                        .server
                        .lan
                        .iter()
                        .flat_map(|h| {
                            h.hub
                                .guests
                                .simulation_iter()
                                .filter(move |g| {
                                    g.menu.as_ref().is_some_and(|m| match m.slots {
                                        sunrise_sim::lan::menu::Slots::Block(at) => at == from,
                                        sunrise_sim::lan::menu::Slots::Double(a, b) => {
                                            a == from || b == from
                                        }
                                        _ => m.pos == Some(from),
                                    }) || conn_player(players, turn, h, g.conn).is_some_and(|p| {
                                        p.menus
                                            .station
                                            .as_ref()
                                            .is_some_and(|s| s.pos == [from.0, from.1, from.2])
                                    }) || players.by_conn(h, g.conn).is_some_and(|p| {
                                        p.server.lectern.as_ref().is_some_and(|l| l.key == from)
                                    })
                                })
                                .map(|g| g.conn)
                        })
                        .collect();
                    for conn in guests {
                        self.guest_close_menus_and_tell(lp, conn);
                    }
                }
                PositionChange::Land { at } => {
                    if lp.common.lv.world.block_entities.get(&at).is_none() {
                        lp.common
                            .lv
                            .world
                            .set_block_entity_extras(at, BlockEntityExtras::default());
                        lp.common.lv.world.block_names.remove(&at);
                        lp.lv.hoppers.remove(&at);
                    }
                    self.mark_block_entity_updated(lp, at);
                }
            }
        }
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;
