#![cfg(test)]
//! A stick's `ItemPart` answers `should_cause_reequip_animation` and
//! `should_cause_block_break_reset` (`IItemExtension.shouldCauseReequipAnimation`,
//! `shouldCauseBlockBreakReset`) on the local player's client.
use mod_api::{
    ClientHost, EquipmentSlot, Hooks, ItemPart, Registrar, RegistrationContext,
    ShouldCauseBlockBreakResetEvent, ShouldCauseReequipAnimationEvent,
};
use std::sync::Mutex;
use sunrise_items::items::ItemStack;

/// What the part answers: `None` leaves vanilla's answer.
pub(crate) static REEQUIP: Mutex<Option<bool>> = Mutex::new(None);
pub(crate) static RESET: Mutex<Option<bool>> = Mutex::new(None);
/// What the part was asked: `(old count, stack count, hand, slot, slot_changed, vanilla_reequip)`.
pub(crate) static REEQUIP_ASKED: Mutex<Vec<(u32, u32, mod_api::Hand, EquipmentSlot, bool, bool)>> =
    Mutex::new(Vec::new());
pub(crate) static RESET_ASKED: Mutex<Vec<bool>> = Mutex::new(Vec::new());

#[derive(Clone)]
pub(in crate::game) struct Stick;
#[mod_api::sunrise_part]
impl ItemPart for Stick {
    fn should_cause_reequip_animation(
        &self,
        _: &dyn ClientHost,
        event: &mut ShouldCauseReequipAnimationEvent<'_>,
    ) {
        REEQUIP_ASKED.lock().unwrap().push((
            event.old.count(),
            event.stack.count(),
            event.hand,
            event.slot,
            event.slot_changed,
            event.reequip,
        ));
        if let Some(answer) = *REEQUIP.lock().unwrap() {
            event.reequip = answer;
        }
    }
    fn should_cause_block_break_reset(
        &self,
        _: &dyn ClientHost,
        event: &mut ShouldCauseBlockBreakResetEvent<'_>,
    ) {
        RESET_ASKED
            .lock()
            .unwrap()
            .push(event.stack.components().is_some());
        if let Some(answer) = *RESET.lock().unwrap() {
            event.reset = answer;
        }
    }
}
pub(crate) struct Parts;
#[mod_api::__subscriptions]
impl Hooks for Parts {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let key = r.item_key("minecraft:stick");
        r.item_part(key, Stick);
    }
}

/// Runs `body` on a game whose stick has the part.
pub(crate) fn with_stick_part(
    body: impl FnOnce(&mut sunrise_client_gameplay::game::ClientGame<'_>),
) {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("hands", Box::new(Parts))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        crate::game::server_side::native_entity_refs::tests::with_client_game(body);
    });
}

/// Puts `main` in slot 0, selects it, and ticks until the attack strength is
/// full and the hand is up.
pub(crate) fn settle(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    main: ItemStack,
) {
    lp.common.pl.inventory[0] = Some(main);
    lp.common.pl.selected = 0;
    for _ in 0..20 {
        game.tick_hand(lp);
    }
    assert_eq!(game.client.heights.main, 1.0);
    REEQUIP_ASKED.lock().unwrap().clear();
}

/// The main hand's height over the next six ticks, and the stick count it
/// shows after each.
pub(crate) fn dip(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> Vec<(f32, u32)> {
    (0..6)
        .map(|_| {
            game.tick_hand(lp);
            let shown = game.client.visible_hands[0]
                .1
                .as_ref()
                .map_or(0, |s| s.count);
            (game.client.heights.main, shown)
        })
        .collect()
}

pub(crate) fn close(got: &[(f32, u32)], want: &[(f32, u32)]) {
    assert_eq!(got.len(), want.len(), "{got:?}");
    for (g, w) in got.iter().zip(want) {
        assert!(
            (g.0 - w.0).abs() < 1e-6 && g.1 == w.1,
            "{got:?} != {want:?}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn a_part_decides_whether_the_hand_lowers_for_a_new_stack() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::client_side::hand_part_tests::a_part_decides_whether_the_hand_lowers_for_a_new_stack",
        || {
            with_stick_part(|game| {
                game.with_here(|game, lp| {
                    let stick = |count| ItemStack::new("minecraft:stick", count);
                    let apple = |count| ItemStack::new("minecraft:apple", count);

                    // Slot 0 -> slot 1 with equal sticks: shown immediately, slot_changed true once then false.
                    *REEQUIP.lock().unwrap() = None;
                    settle(game, lp, stick(1));
                    lp.common.pl.inventory[1] = Some(stick(1));
                    lp.common.pl.selected = 1;
                    close(&dip(game, lp)[..2], &[(1.0, 1), (1.0, 1)]);
                    assert_eq!(
                        REEQUIP_ASKED.lock().unwrap().drain(..).collect::<Vec<_>>()[..2],
                        [
                            (
                                1,
                                1,
                                mod_api::Hand::Main,
                                EquipmentSlot::MainHand,
                                true,
                                false
                            ),
                            (
                                1,
                                1,
                                mod_api::Hand::Main,
                                EquipmentSlot::MainHand,
                                false,
                                false
                            ),
                        ]
                    );

                    // Equal stacks in the same slot are still asked on non-busy ticks.
                    REEQUIP_ASKED.lock().unwrap().clear();
                    game.tick_hand(lp);
                    assert_eq!(
                        REEQUIP_ASKED.lock().unwrap().drain(..).collect::<Vec<_>>(),
                        [(
                            1,
                            1,
                            mod_api::Hand::Main,
                            EquipmentSlot::MainHand,
                            false,
                            false
                        )]
                    );

                    // One-shot `true` override lowers the hand to 0.6 and recovers to 1.0 once cleared.
                    settle(game, lp, stick(1));
                    lp.common.pl.selected = 1;
                    *REEQUIP.lock().unwrap() = Some(true);
                    game.tick_hand(lp);
                    assert!((game.client.heights.main - 0.6).abs() < 1e-6);
                    *REEQUIP.lock().unwrap() = None;
                    game.tick_hand(lp);
                    assert!((game.client.heights.main - 1.0).abs() < 1e-6);

                    // Damage-only replacement keeps vanilla `reequip = false`; another component starts `reequip = true`.
                    settle(game, lp, stick(1));
                    let mut worn = stick(1);
                    worn.damage = 3;
                    lp.common.pl.inventory[0] = Some(worn);
                    game.hand_stack_replaced(lp, 0);
                    game.tick_hand(lp);
                    assert_eq!(
                        REEQUIP_ASKED.lock().unwrap().drain(..).collect::<Vec<_>>(),
                        [(
                            1,
                            1,
                            mod_api::Hand::Main,
                            EquipmentSlot::MainHand,
                            false,
                            false
                        )]
                    );
                    let mut named = stick(1);
                    named.data_mut().custom_name =
                        Some(sunrise_core::nbt::Tag::String("Wand".into()));
                    lp.common.pl.inventory[0] = Some(named);
                    game.hand_stack_replaced(lp, 0);
                    game.tick_hand(lp);
                    assert_eq!(
                        REEQUIP_ASKED.lock().unwrap().drain(..).collect::<Vec<_>>(),
                        [(
                            1,
                            1,
                            mod_api::Hand::Main,
                            EquipmentSlot::MainHand,
                            false,
                            true
                        )]
                    );

                    // From one stick to two in the same slot: vanilla dips, and the part's `false` shows them at once.
                    settle(game, lp, stick(1));
                    lp.common.pl.inventory[0] = Some(stick(2));
                    game.hand_stack_replaced(lp, 0);
                    close(&dip(game, lp)[..2], &[(0.6, 1), (0.2, 1)]);
                    assert_eq!(
                        REEQUIP_ASKED.lock().unwrap()[0],
                        (
                            1,
                            2,
                            mod_api::Hand::Main,
                            EquipmentSlot::MainHand,
                            false,
                            true
                        )
                    );
                    *REEQUIP.lock().unwrap() = Some(false);
                    settle(game, lp, stick(1));
                    lp.common.pl.inventory[0] = Some(stick(2));
                    game.hand_stack_replaced(lp, 0);
                    close(&dip(game, lp)[..1], &[(1.0, 2)]);
                    *REEQUIP.lock().unwrap() = None;

                    // Main hand is asked before off hand with matching EquipmentSlots, and off hand always gets slot_changed == false.
                    lp.common.pl.offhand = Some(stick(3));
                    settle(game, lp, stick(1));
                    lp.common.pl.inventory[1] = Some(stick(1));
                    lp.common.pl.selected = 1;
                    game.tick_hand(lp);
                    assert_eq!(
                        REEQUIP_ASKED.lock().unwrap().drain(..).collect::<Vec<_>>(),
                        [
                            (
                                1,
                                1,
                                mod_api::Hand::Main,
                                EquipmentSlot::MainHand,
                                true,
                                false
                            ),
                            (
                                3,
                                3,
                                mod_api::Hand::Off,
                                EquipmentSlot::OffHand,
                                false,
                                false
                            ),
                        ]
                    );
                    lp.common.pl.offhand = None;

                    // Shown item's parts are asked, not incoming item's parts (stick -> apple asks Stick; apple -> stick asks nothing).
                    settle(game, lp, stick(1));
                    lp.common.pl.inventory[0] = Some(apple(4));
                    game.hand_stack_replaced(lp, 0);
                    game.tick_hand(lp);
                    assert_eq!(
                        REEQUIP_ASKED.lock().unwrap().drain(..).collect::<Vec<_>>(),
                        [(
                            1,
                            4,
                            mod_api::Hand::Main,
                            EquipmentSlot::MainHand,
                            false,
                            true
                        )]
                    );
                    settle(game, lp, apple(4));
                    lp.common.pl.inventory[0] = Some(stick(2));
                    game.hand_stack_replaced(lp, 0);
                    game.tick_hand(lp);
                    assert!(REEQUIP_ASKED.lock().unwrap().is_empty());

                    // Empty held or shown stacks skip parts without updating the previous nonempty main-hand slot.
                    settle(game, lp, stick(1));
                    lp.common.pl.inventory[2] = None;
                    lp.common.pl.inventory[1] = Some(stick(1));
                    lp.common.pl.selected = 2;
                    game.tick_hand(lp);
                    assert!(REEQUIP_ASKED.lock().unwrap().is_empty());
                    lp.common.pl.selected = 0;
                    game.tick_hand(lp);
                    assert_eq!(
                        REEQUIP_ASKED.lock().unwrap().drain(..).collect::<Vec<_>>(),
                        [(
                            1,
                            1,
                            mod_api::Hand::Main,
                            EquipmentSlot::MainHand,
                            false,
                            false
                        )]
                    );
                    settle(game, lp, stick(1));
                    lp.common.pl.selected = 2;
                    game.tick_hand(lp);
                    assert!(REEQUIP_ASKED.lock().unwrap().is_empty());
                    lp.common.pl.selected = 1;
                    game.tick_hand(lp);
                    assert_eq!(
                        REEQUIP_ASKED.lock().unwrap().drain(..).collect::<Vec<_>>(),
                        [(
                            1,
                            1,
                            mod_api::Hand::Main,
                            EquipmentSlot::MainHand,
                            true,
                            false
                        )]
                    );
                    lp.common.pl.inventory[0] = None;
                    lp.common.pl.selected = 0;
                    for _ in 0..10 {
                        game.tick_hand(lp);
                    }
                    assert!(game.client.visible_hands[0].1.is_none());
                    lp.common.pl.inventory[0] = Some(stick(1));
                    game.tick_hand(lp);
                    assert!(REEQUIP_ASKED.lock().unwrap().is_empty());

                    // Busy hands (paddling a controlled boat) skip parts while vanilla immediate replacements still run.
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "HandPart").unwrap();
                    crate::game::remote::tests::spawn_menu_test(game, lp);
                    let boat_at = sunrise_core::geometry::Vec3::new(0.5, 64.0, 0.5);
                    let boat = sunrise_gameplay_common::game::boats_common::Boat::new(
                        "oak".into(),
                        boat_at,
                        0.0,
                    );
                    let boat_key = game.admit_object_replica(
                        lp,
                        71,
                        boat.kind(),
                        boat_at,
                        [0.0, 0.0],
                        boat.bounds_at(boat_at),
                    );
                    lp.common.lv.bodies.boats.insert(boat_key, boat);
                    game.remote_set_passengers(lp, 71, vec![7]);
                    game.seat_local_on(71);
                    settle(game, lp, stick(1));
                    lp.common.pl.inventory[1] = Some(stick(1));
                    game.client
                        .keys
                        .override_down(winit::keyboard::KeyCode::KeyW, true);
                    lp.common.pl.selected = 1;
                    game.tick_hand(lp);
                    assert!(REEQUIP_ASKED.lock().unwrap().is_empty());
                    assert_eq!(game.client.visible_hands[0].0, 1);
                    assert!((game.client.heights.main - 0.6).abs() < 1e-6);
                    game.client.keys.clear_overrides();
                    game.unseat_local();
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_part_decides_whether_a_changed_stick_restarts_the_break() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::client_side::hand_part_tests::a_part_decides_whether_a_changed_stick_restarts_the_break",
        || {
            with_stick_part(|game| {
                game.with_here(|game, lp| {
                    lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:stick", 1));
                    lp.common.pl.selected = 0;
                    let began = game.main_hand_key(&lp.common);
                    // The same stick, a few more of it or a little damage: the same break,
                    // and the part sees it asked.
                    assert!(game.same_destroying_item(lp, &began));
                    lp.common.pl.inventory[0].as_mut().unwrap().count = 3;
                    assert!(game.same_destroying_item(lp, &began));
                    assert_eq!(*RESET_ASKED.lock().unwrap(), [false, false]);

                    // The stick gains a component (a name): vanilla restarts the break.
                    lp.common.pl.inventory[0]
                        .as_mut()
                        .unwrap()
                        .data_mut()
                        .custom_name = Some(sunrise_core::nbt::Tag::String("Wand".into()));
                    assert!(!game.same_destroying_item(lp, &began));
                    // The part's `false` keeps it going; it saw the stick the break began with.
                    *RESET.lock().unwrap() = Some(false);
                    assert!(game.same_destroying_item(lp, &began));
                    assert_eq!(*RESET_ASKED.lock().unwrap(), [false, false, false, false]);
                    // A break begun with an empty hand asks nothing.
                    RESET_ASKED.lock().unwrap().clear();
                    assert!(!game.same_destroying_item(lp, &None));
                    assert!(RESET_ASKED.lock().unwrap().is_empty());
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn without_a_part_the_break_compares_item_and_components() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:stick", 1));
            lp.common.pl.selected = 0;
            let began = game.main_hand_key(&lp.common);
            // A use shrinks the stack in place: the same break.
            lp.common.pl.inventory[0].as_mut().unwrap().count = 5;
            assert!(game.same_destroying_item(lp, &began));
            // The server's new stack with more wear: a damage component apart, so it restarts.
            lp.common.pl.inventory[0].as_mut().unwrap().damage = 2;
            assert!(!game.same_destroying_item(lp, &began));
            lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:diamond_pickaxe", 1));
            assert!(!game.same_destroying_item(lp, &began));
            lp.common.pl.inventory[0] = None;
            assert!(!game.same_destroying_item(lp, &began));
            assert!(game.same_destroying_item(lp, &None));
        });
    });
}

#[test]
#[ignore = "daily"]
fn remote_mining_component_update_restarts_unless_the_part_refuses() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::client_side::hand_part_tests::remote_mining_component_update_restarts_unless_the_part_refuses",
        || {
            for keep in [false, true] {
                with_stick_part(|game| {
                    game.with_here(|game, lp| {
                        use std::sync::Arc;
                        use sunrise_core::geometry::Vec3;
                        use sunrise_level::chunk::Chunk;
                        use sunrise_protocol::packets::play;
                        use sunrise_sim::motion::PlayerMotion;
                        *RESET.lock().unwrap() = keep.then_some(false);
                        // Play packets are suppressed until login/configuration finishes.
                        let (mut peer, _writer) =
                            crate::game::remote::tests::connect_menu_test(game, lp);
                        peer.set_read_timeout(Some(std::time::Duration::from_millis(50)))
                            .unwrap();
                        game.set_local_mode(lp, sunrise_command::args::GameMode::Survival);
                        let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 3.5));
                        player.ground.on_ground = true;
                        lp.common.pl.player.set_live(player);
                        lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:stick", 1));
                        lp.common.pl.selected = 0;
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap();
                        lp.common.lv.world.set(0, 64, 0, stone).unwrap();
                        game.set_test_forced_hit(Some(sunrise_gameplay_common::game::Hit {
                            pos: [0, 64, 0],
                            face: [0, 1, 0],
                            point: [0.5, 65.0, 0.5],
                            inside: false,
                        }));
                        game.refresh_client_pick(lp, 1.0);
                        game.set_test_forced_hit(None);
                        for _ in 0..4 {
                            game.remote_continue_attack(lp, true);
                        }
                        let before = lp.common.pl.mining.as_ref().unwrap().progress;
                        while peer.recv().is_ok() {}
                        lp.common.pl.inventory[0]
                            .as_mut()
                            .unwrap()
                            .data_mut()
                            .custom_name = Some(sunrise_core::nbt::Tag::String("Wand".into()));
                        game.remote_continue_attack(lp, true);
                        let mut actions = Vec::new();
                        while let Ok((id, bytes)) = peer.recv() {
                            if let Ok(play::Serverbound::PlayerAction(action)) =
                                play::Serverbound::decode(id, &bytes)
                            {
                                actions.push(action.action);
                            }
                        }
                        let after = lp.common.pl.mining.as_ref().unwrap().progress;
                        if keep {
                            assert!(actions.is_empty());
                            assert!((after - before - 1.0 / 150.0).abs() < 1e-6);
                        } else {
                            assert_eq!(actions, [2, 0]);
                            assert_eq!(after, 0.0);
                        }
                    })
                });
            }
        },
    );
}

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
