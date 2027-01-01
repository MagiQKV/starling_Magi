use super::super::lan_crafting::{NO_RECORD, record_view};
use super::*;
use crate::game::server_side::players::{ClickRecord, Players, ServerPlayers, ServerPlayersRef};
use std::cell::RefCell;
use sunrise_gameplay_common::game::{lan_menu_data::ClickReply, stacked_on_other::Pickup};
use sunrise_sim::lan::PlayerRecords as _;
use sunrise_sim::menu::StackedOutcome;

impl crate::game::ServerGame<'_> {
    /// Whether the mods answer the slot rules of the menu guest `conn` has open.
    fn slot_rules_listen(&self, conn: u32) -> bool {
        use sunrise_gameplay_common::game::slot_rules::GameSlotRules;
        self.server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .and_then(|g| g.menu.as_ref())
            .is_some_and(|m| {
                GameSlotRules::listens(self, &m.registry_id)
                    || GameSlotRules::pick_all_listens(self, &m.registry_id)
            })
    }

    /// Run the prepared click with the LAN host lifted out; refused if its row, player or menu changed since.
    pub(in crate::game::server_side) fn hub_click_run(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: &play::ContainerClick,
        prepared: &RefCell<Option<sunrise_sim::lan::containers::PreparedClick>>,
        answer: Option<&StackedOutcome>,
    ) -> Option<(Vec<ItemStack>, Vec<usize>)> {
        let mut click = prepared.take()?;
        let current = {
            let host = self.server.lan.as_ref()?;
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            host.hub.revalidate_click(&mut click, &players)
        };
        if !current {
            self.reply_menu_click(lp, conn, ClickReply::Resend(p.container));
            return None;
        }
        let key = click.player();
        let lands_ender = click.writes_ender();
        // Slot rules read the record through the game, so they get a copy; the click lands it after.
        let mut record = self.slot_rules_listen(conn).then(|| {
            ClickRecord::copy_of(key, record_view(&self.server.players, lp, key), lands_ender)
        });
        let outcome = self.with_lan_lifted(lp, |game, lp, host| match record.as_mut() {
            Some(record) => {
                let at = crate::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let rules = ItemRules(
                    game.items(),
                    &game.stations().enchantments,
                    Some(&at),
                    answer,
                    click.container_insert_rules().to_vec(),
                );
                let outcome = host.hub.run_click(&mut click, p, &rules, record);
                host.hub.write_click(click, &mut lp.common.lv.world, record);
                outcome
            }
            None => {
                let rules = ItemRules(
                    server_world_items!(game),
                    &server_world_stations!(game).enchantments,
                    None,
                    answer,
                    click.container_insert_rules().to_vec(),
                );
                let mut players =
                    ServerPlayers::new(&mut game.server.players, &mut lp.common.pl, &mut lp.pl);
                let outcome = host.hub.run_click(&mut click, p, &rules, &mut players);
                host.hub
                    .write_click(click, &mut lp.common.lv.world, &mut players);
                outcome
            }
        })?;
        if let Some(record) = record {
            let mut players =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            record.land(&mut players.parts(key).expect(NO_RECORD));
        }
        Some(outcome)
    }
    /// `ServerGamePacketListenerImpl.handleContainerClick` for the guest `conn`. The hub reads
    /// what the click may do and the container it clicks; a pickup the mods listen to is then
    /// decided with the game whole (`stacked_pickup`: they are fired with `HostSide`, the LAN host
    /// still in place); and the click itself runs with the host lifted out of the game. Returns
    /// the stacks the click threw out, or `None` for a refused click.
    pub(in crate::game::server_side) fn lan_hub_click(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: &play::ContainerClick,
    ) -> Option<Vec<ItemStack>> {
        let host = self.server.lan.as_mut()?;
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let mut prepared =
            host.hub
                .prepare_click(conn, p, &lp.common.lv.world, false, &mut players)?;
        let frozen = if sunrise_gameplay_common::game::stacked_listened() {
            host.hub
                .stacked_click(&mut prepared, p, &mut players)
                .filter(sunrise_gameplay_common::game::stacked_listens_for)
        } else {
            None
        };
        let route = players.menus_mut(Players::key_of(host, conn)?)?.hub.id();
        // The block entities behind the container the click writes into.
        let blocks: Vec<_> = host
            .hub
            .guest(conn)
            .and_then(|g| g.menu.as_ref())
            .map(|m| match m.slots {
                Slots::Block(key) => vec![key],
                Slots::Double(first, second) => vec![first, second],
                _ => Vec::new(),
            })
            .unwrap_or_default();
        let prepared = RefCell::new(Some(prepared));
        let outcome = RefCell::new(None);
        if let Some(frozen) = frozen {
            let shared = &prepared;
            let outcome_ref = &outcome;
            let (stacks, slot, primary) = (frozen.clone(), frozen.slot, frozen.primary);
            let picked = self.stacked_pickup(
                lp,
                route,
                frozen,
                move |game, lp| {
                    let players =
                        ServerPlayersRef::new(&game.server.players, &lp.common.pl, &lp.pl);
                    let (carried, clicked) = game.server.lan.as_ref()?.hub.click_stacks(
                        conn,
                        slot,
                        &lp.common.lv.world,
                        &players,
                    )?;
                    (carried == stacks.carried && clicked == stacks.clicked).then(|| stacks.clone())
                },
                |game, lp, carried, clicked| {
                    let listened = game.slot_rules_listen(conn);
                    game.with_lan_lifted(lp, |game, lp, host| {
                        let mut prepared = prepared.borrow_mut();
                        let Some(prepared) = prepared.as_mut() else {
                            return false;
                        };
                        let players =
                            ServerPlayersRef::new(&game.server.players, &lp.common.pl, &lp.pl);
                        if !host.hub.revalidate_click(prepared, &players) {
                            return false;
                        }
                        let key = prepared.player();
                        if listened {
                            let at = crate::game::server_side::ServerAtRef {
                                g: &*game,
                                lp: &*lp,
                            };
                            let rules = ItemRules(
                                game.items(),
                                &game.stations().enchantments,
                                Some(&at),
                                None,
                                prepared.container_insert_rules().to_vec(),
                            );
                            let mut record = ClickRecord::copy_of(
                                key,
                                record_view(&game.server.players, lp, key),
                                prepared.writes_ender(),
                            );
                            return host.hub.probe_carried_vanilla_override(
                                prepared,
                                slot,
                                primary,
                                carried,
                                clicked,
                                &rules,
                                &mut record,
                            );
                        }
                        let rules = ItemRules(
                            server_world_items!(game),
                            &server_world_stations!(game).enchantments,
                            None,
                            None,
                            prepared.container_insert_rules().to_vec(),
                        );
                        let mut players = ServerPlayers::new(
                            &mut game.server.players,
                            &mut lp.common.pl,
                            &mut lp.pl,
                        );
                        host.hub.probe_carried_vanilla_override(
                            prepared,
                            slot,
                            primary,
                            carried,
                            clicked,
                            &rules,
                            &mut players,
                        )
                    })
                    .unwrap_or(false)
                },
                move |game, lp, answer| {
                    // What the click writes belongs to the action: the guest's inventory and
                    // cursor, and the container's block entities.
                    game.journal_guest_click(lp, conn);
                    for key in blocks {
                        game.journal_block_entity(lp, key);
                    }
                    *outcome_ref.borrow_mut() = game.hub_click_run(lp, conn, p, shared, answer);
                },
            );
            if matches!(picked, Pickup::Refused) {
                self.reply_menu_click(lp, conn, ClickReply::Resend(p.container));
                return None;
            }
        } else {
            // Plain hub routing writes the parked guest's inventory and cursor directly.
            // A surrounding transaction must keep that storage before the hub takes it.
            if !self.common.transactions.is_empty() {
                let index = self.guest_index(conn)?;
                self.journal_guest_record(lp, index);
            }
            for key in blocks {
                self.journal_block_entity(lp, key);
            }
            *outcome.borrow_mut() = self.hub_click_run(lp, conn, p, &prepared, None);
        }
        let (drops, changed) = outcome.into_inner()?;
        self.reply_predicted_menu_click(lp, conn, p, changed);
        Some(drops)
    }
    /// Run `f` with the LAN host taken out of `self.lan`, then put it back. `f` is given the whole
    /// game (`self.lan` is `None` while it runs) and the host. The host is restored on every
    /// path, including a panic in `f`, which is then propagated: no borrow of the host outlives
    /// the call and the game is not left without it. `None` when there is no host to lift,
    /// which includes a call made while the host is already lifted.
    pub fn with_lan_lifted<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn, &mut LanHost) -> R,
    ) -> Option<R> {
        let mut host = self.server.lan.take()?;
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self, lp, &mut host)));
        debug_assert!(self.server.lan.is_none(), "a lifted LAN host was replaced");
        self.server.lan = Some(host);
        match result {
            Ok(result) => Some(result),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::stacked_on_other::StackedOnOtherGameExt1 as _;
