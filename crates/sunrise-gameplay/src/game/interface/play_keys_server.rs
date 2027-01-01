impl crate::game::ServerGame<'_> {
    /// handlePlayerAction SWAP_ITEM_WITH_OFFHAND for the window's own player
    /// with no server: the mods hear it as a server's players
    /// (`player_swap_hands`), and may stop it or change what each hand gets.
    /// Then setItemInHand for the off hand, then the main hand. The stacks are
    /// copied only for a listener: `heard` holds the old main and off hands.
    #[allow(dead_code)]
    pub fn own_swap_hands(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.common.spectator(&lp.common) {
            return;
        }
        let heard = mod_api::__private::listened(mod_api::HookId::PlayerSwapHands).then(|| {
            (
                lp.common.pl.inventory[lp.common.pl.selected].clone(),
                lp.common.pl.offhand.clone(),
            )
        });
        if let Some((old_main, old_off)) = &heard {
            let (mut to_main, mut to_off, mut cancel) = (old_off.clone(), old_main.clone(), false);
            let (uuid, name) = (self.own_uuid(lp), self.own_profile_name(lp));
            self.native_player_swap_hands(lp, uuid, &name, &mut to_main, &mut to_off, &mut cancel);
            if cancel {
                return;
            }
            (
                lp.common.pl.inventory[lp.common.pl.selected],
                lp.common.pl.offhand,
            ) = (to_main, to_off);
        } else {
            std::mem::swap(
                &mut lp.common.pl.offhand,
                &mut lp.common.pl.inventory[lp.common.pl.selected],
            );
        }
        let (offhand, main) = (
            lp.common.pl.offhand.clone(),
            lp.common.pl.inventory[lp.common.pl.selected].clone(),
        );
        let (old_main, old_off) = match &heard {
            Some((old_main, old_off)) => (old_main.as_ref(), old_off.as_ref()),
            None => (offhand.as_ref(), main.as_ref()),
        };
        self.player_on_equip(lp, "offhand", old_off, offhand.as_ref());
        self.player_on_equip(lp, "mainhand", old_main, main.as_ref());
        // handlePlayerAction ends with stopUsingItem.
        if lp.common.pl.using.is_some() {
            self.stop_active_item_use(lp);
        }
    }
}

#[cfg(test)]
#[cfg(any())]
pub(in crate::game) mod swap_hands_tests {
    use crate::game::client_side::play_keys::swap_hands_tests::Torch;
    use crate::game::native_entity_refs::tests::with_game;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use sunrise_items::items::ItemStack;

    /// The swap through a LAN host's registered connection: the packet goes
    /// through the hub's inbox and the game's packet pass
    /// (`tick_lan_packets`), and what the guest's client is sent comes off
    /// its sender. The hook is heard once a press; a cancel sends the client
    /// both hands as they were, and a listener's stack reaches its off-hand
    /// slot.
    #[test]
    #[ignore = "daily"]
    fn a_guest_swap_through_its_connection_is_heard_once_and_sends_the_hands() {
        use crate::game::play_ping_tests::{fixture, output};
        use sunrise_protocol::packets::play::{self, Clientbound as C, Serverbound as S};
        let (cancel, calls) = (
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicUsize::new(0)),
        );
        let torch = Torch(Arc::clone(&cancel), Arc::clone(&calls));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("torch", Box::new(torch))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut resources = None;
            let (mut game, receivers) = fixture(&mut resources);
            let key = game.side.lan.as_ref().unwrap().hub.guests[0].player;
            let selected = game.side.players.get(key).unwrap().common.selected;
            let common = &mut game.side.players.get_mut(key).unwrap().common;
            common.inventory[selected] = Some(ItemStack::new("minecraft:diamond_sword", 1));
            common.offhand = None;
            // One press through the connection's inbox; the hands (main, off)
            // in the last inventory the client was sent.
            let press = |game: &mut crate::game::ServerGame<'_>| {
                let swap = S::PlayerAction(play::PlayerAction {
                    action: 7,
                    pos: [0; 3],
                    direction: 0,
                    sequence: 0,
                });
                let host = game.server.lan.as_mut().unwrap();
                host.hub
                    .guests
                    .update_connection(1, |g| {
                        g.inbox
                            .push_back(sunrise_sim::lan::guest::InboxItem::Packet(swap, None))
                    })
                    .unwrap();
                game.server.level_pass.first = false;
                {
                    let _holding = sunrise_sim::lan::Holding::start();
                    game.tick_lan_ingress();
                }
                output(&receivers[0])
                    .into_iter()
                    .filter_map(|p| match p {
                        C::ContainerSetContent(c) if c.container == 0 => {
                            Some((c.items[36 + selected].clone(), c.items[45].clone()))
                        }
                        _ => None,
                    })
                    .next_back()
                    .expect("the client was sent its inventory")
            };
            let hub = &mut game.side.lan.as_mut().unwrap().hub;
            let sword = hub.stack(&Some(ItemStack::new("minecraft:diamond_sword", 1)));
            let torch = hub.stack(&Some(ItemStack::new("minecraft:torch", 1)));
            assert!(sword.is_some() && torch.is_some());
            // Cancelled: both hands as they were.
            assert_eq!(press(&mut game), (sword.clone(), None));
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            let common = &game.side.players.get(key).unwrap().common;
            assert_eq!(
                common.inventory[selected].as_ref().map(|s| &*s.item),
                Some("minecraft:diamond_sword")
            );
            assert!(common.offhand.is_none());
            // A listener's torch for the off hand: the sword is gone and the
            // client is sent the torch.
            cancel.store(false, Ordering::SeqCst);
            assert_eq!(press(&mut game), (None, torch));
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            let common = &game.side.players.get(key).unwrap().common;
            assert!(common.inventory[selected].is_none());
            assert_eq!(
                common.offhand.as_ref().map(|s| &*s.item),
                Some("minecraft:torch")
            );
        });
    }
}

use sunrise_gameplay_common::game::player_equip::PlayerEquipGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
