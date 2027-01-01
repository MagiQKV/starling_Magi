//! `LivingEntity.detectEquipmentUpdates` runs in the player's tick, after the tick's packets:
//! a slot change and an attack sent in one tick act with the old item's attributes (the
//! attribute swap, #637, #808).
use std::sync::Arc;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::play;
use sunrise_protocol::packets::play::Serverbound as S;
use {
    sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan,
    sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
};

#[test]
#[ignore = "daily"]
fn a_new_slot_takes_its_items_attributes_at_the_guests_tick() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            open_to_lan(game, lp);
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let mut g = guest(1);
            g.loaded = true;
            g.player = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: g.conn,
                    uuid: g.uuid,
                    entity_id: g.entity_id,
                    fake: g.is_fake(),
                    name: g.name.as_str().into(),
                },
            )
            .unwrap();
            {
                let record = game.server.players.get_mut(g.player).unwrap();
                record.body_parts().seed([8.5, 64.0, 8.5]);
                record.common.inventory[0] = Some(ItemStack::new("minecraft:diamond_sword", 1));
                record.common.inventory[1] = Some(ItemStack::new("minecraft:iron_spear", 1));
                record.common.selected = 0;
            }
            let server = &mut game.server;
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .extend([g], &mut server.players);
            game.tick_guests(lp);
            let damage =
                |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    game.as_player(lp, 1, |g, lp| g.attack_damage(lp)).unwrap()
                };
            // The player's 1 and the diamond sword's base_attack_damage of 6.
            assert_eq!(damage(game, lp), 7.0);
            game.lan_guest_packet(lp, 1, S::SetCarriedItem(play::SetCarriedItem { slot: 1 }));
            assert_eq!(
                damage(game, lp),
                7.0,
                "the sword's modifiers stay until the tick"
            );
            game.tick_guests(lp);
            // The iron spear's base_attack_damage is 2.
            assert_eq!(damage(game, lp), 3.0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn gear_swapped_and_swapped_back_before_the_tick_keeps_its_modifiers() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            open_to_lan(game, lp);
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let mut g = guest(1);
            g.loaded = true;
            g.player = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: g.conn,
                    uuid: g.uuid,
                    entity_id: g.entity_id,
                    fake: g.is_fake(),
                    name: g.name.as_str().into(),
                },
            )
            .unwrap();
            {
                let record = game.server.players.get_mut(g.player).unwrap();
                record.body_parts().seed([8.5, 64.0, 8.5]);
                record.common.inventory[0] = Some(ItemStack::new("minecraft:diamond_sword", 1));
                record.common.inventory[1] = Some(ItemStack::new("minecraft:iron_helmet", 1));
                record.common.armor[0] = Some(ItemStack::new("minecraft:diamond_helmet", 1));
                record.common.selected = 0;
            }
            let server = &mut game.server;
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .extend([g], &mut server.players);
            game.tick_guests(lp);
            let damage =
                |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    game.as_player(lp, 1, |g, lp| g.attack_damage(lp)).unwrap()
                };
            assert_eq!(damage(game, lp), 7.0);
            // The hotbar helmet equipped from the hand, then the returned one equipped back:
            // each swap rebuilds the modifiers with a helmet in hand where vanilla waits.
            game.lan_guest_packet(lp, 1, S::SetCarriedItem(play::SetCarriedItem { slot: 1 }));
            for _ in 0..2 {
                game.as_player(lp, 1, |g, lp| {
                    std::mem::swap(&mut lp.common.pl.armor[0], &mut lp.common.pl.inventory[1]);
                    let head = lp.common.pl.armor[0].clone();
                    g.player_equipped(lp, "head", head.as_ref());
                    g.apply_equipment(lp);
                });
            }
            game.lan_guest_packet(lp, 1, S::SetCarriedItem(play::SetCarriedItem { slot: 0 }));
            game.tick_guests(lp);
            assert_eq!(
                damage(game, lp),
                7.0,
                "the sword's modifiers survive a swap undone between ticks"
            );
        });
    });
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::player_equip::PlayerEquipGameExt2 as _;
