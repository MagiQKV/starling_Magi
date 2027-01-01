//! Client local and creative menu pickup route for `item_stacked_on_other`.
use super::*;
use std::rc::Rc;
use sunrise_gameplay_common::game::stacked_on_other::{
    Pickup, local_pickup_id, stacked_listened_for_side, stacked_listens_for_side,
};
use sunrise_sim::menu::{Env, Input};

impl crate::game::ClientGame<'_> {
    /// The clicks `menu_ops` was asked for, when they resolve to a pickup of a slot of the local
    /// or creative menu.
    pub(in crate::game::client_side) fn stacked_menu_ops(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        ops: &[(Option<usize>, i32, Input)],
    ) -> Option<bool> {
        if self.client.remote.is_some() && self.client.screen != Screen::Creative {
            return None;
        }
        let server = self.common.is_logical_server();
        if !stacked_listened_for_side(server) || ops.is_empty() {
            return None;
        }
        let is_single_pickup = matches!(ops, [(Some(slot), _, Input::Pickup)] if *slot != 200);
        let is_quick_craft = ops.iter().all(|&(_, _, input)| input == Input::QuickCraft)
            && !ops.iter().any(|&(slot, _, _)| slot == Some(200));
        if !is_single_pickup && !is_quick_craft {
            return None;
        }
        self.stacked_menu_gesture(lp, ops)
    }

    fn stacked_menu_gesture(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        ops: &[(Option<usize>, i32, Input)],
    ) -> Option<bool> {
        let server = self.common.is_logical_server();
        let mut found = None;
        let mut mapped = Vec::new();
        let modeled = self.menu_session(lp, |menu, env, to_menu| {
            let mut clicks = Vec::with_capacity(ops.len());
            for &(slot, button, input) in ops {
                let menu_slot = match slot {
                    Some(g) => {
                        if g == 200 && input != Input::QuickMove {
                            return None;
                        }
                        to_menu(g)? as i32
                    }
                    None => -999,
                };
                clicks.push((menu_slot, button, input));
            }
            let (last, prefix) = clicks.split_last()?;
            for &(slot, button, input) in prefix {
                if menu.click(env, slot, button, input).is_err() {
                    return Some(false);
                }
            }
            found = menu.stacked_click(env, last.0, last.1, last.2);
            mapped = clicks;
            Some(false)
        });
        let mut frozen = found
            .filter(|_| modeled)
            .filter(|frozen| stacked_listens_for_side(server, frozen))?;
        let handled = Rc::new(std::cell::Cell::new(false));
        let result = handled.clone();
        // The click runs on the engine's menu at its own index...
        let (carried, resolved_slot, primary) =
            (frozen.carried.clone(), frozen.slot, frozen.primary);
        // ...but the Parts are told the slot of the menu a `MenuRef` names. On a creative item or
        // search tab that is the player's `InventoryMenu`, not the screen's `ItemPickerMenu`, whose
        // hotbar slots 45..54 are the inventory menu's 36..45.
        if self.creative_tab_open() {
            frozen.slot = ops
                .iter()
                .zip(&mapped)
                .find_map(|(&(game_slot, ..), &(menu_slot, ..))| {
                    (menu_slot == frozen.slot as i32).then_some(game_slot)?
                })
                .and_then(|game_slot| Self::menu_slot_index("inventory", game_slot))?;
        }
        let clicks = mapped;
        let pickup = self.stacked_pickup(
            lp,
            local_pickup_id(),
            frozen.clone(),
            move |_game, lp| (lp.common.pl.carried == carried).then(|| frozen.clone()),
            |game, lp, carried, clicked| {
                let mut took = false;
                let _ = game.menu_session(lp, |menu, env, _| {
                    if let Some((_, prefix)) = clicks.split_last() {
                        for &(slot, button, input) in prefix {
                            if menu.click(env, slot, button, input).is_err() {
                                return Some(false);
                            }
                        }
                    }
                    took = menu.probe_carried_vanilla_override(
                        env,
                        resolved_slot,
                        primary,
                        carried,
                        clicked,
                    );
                    Some(false)
                });
                took
            },
            |game, lp, answer| {
                let player = game.native_acting_id(lp);
                game.journal_player(lp, player);
                if let Some(key) = lp.common.pl.container {
                    game.journal_block_entity(lp, key);
                }
                result.set(game.menu_session(lp, |menu, env, _| {
                    let Some((last, prefix)) = clicks.split_last() else {
                        return Some(false);
                    };
                    for &(slot, button, input) in prefix {
                        if menu.click(env, slot, button, input).is_err() {
                            return Some(false);
                        }
                    }
                    let env = Env {
                        stacked: answer,
                        ..*env
                    };
                    menu.click(&env, last.0, last.1, last.2)
                        .map(|()| true)
                        .ok()
                        .or(Some(false))
                }));
            },
        );
        Some(pickup == Pickup::Refused || handled.get())
    }
}

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::stacked_on_other::StackedOnOtherGameExt1 as _;
