use crate::game::remote::interaction_event_tests::*;
use mod_api::{self, InteractionResult as Answer, LogicalSide, UsePhase};
use std::sync::Arc;
use sunrise_gameplay_common::game::api_values::TryIntoApi as _;
use sunrise_gameplay_common::game::native_hooks::{
    ModGameExt1 as _, SharedGameExt1 as _, StaleBlockClick,
};
use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::first_person_sim::Hand;

#[path = "mapping_press_tests_client.rs"]
pub(crate) mod mapping_press_tests;

impl<'g> InteractionSide<'g> for sunrise_client_gameplay::game::ClientGame<'g> {
    const IS_CLIENT: bool = true;
    const LOGICAL_SIDE: LogicalSide = LogicalSide::Client;
    fn set_interaction_mode(
        game: &mut Self,
        lp: &mut SideTurn<'g, Self>,
        mode: sunrise_command::args::GameMode,
    ) {
        game.set_local_mode(lp, mode);
    }
    fn interaction_use_block_hand(
        game: &mut Self,
        lp: &mut SideTurn<'g, Self>,
        hand: Hand,
    ) -> bool {
        game.remote_use_item_on(lp, hand, mod_api::InteractionAttempt::Press, None)
    }
    fn interaction_use_air_hand(game: &mut Self, lp: &mut SideTurn<'g, Self>, hand: Hand) -> bool {
        game.remote_use_item(lp, hand)
    }
    fn interaction_use_item_as_player(game: &mut Self, lp: &mut SideTurn<'g, Self>) -> bool {
        game.remote_use_item(lp, Hand::Main)
    }
    fn interaction_set_sneak(game: &mut Self, _lp: &mut SideTurn<'g, Self>, sneak: bool) {
        game.set_mapping_held("key.sneak", sneak);
        if let Some(remote) = game.client.remote.as_mut() {
            if sneak {
                remote.last_input |= sunrise_gameplay_common::game::remote::SHIFT_INPUT;
            } else {
                remote.last_input &= !sunrise_gameplay_common::game::remote::SHIFT_INPUT;
            }
        }
    }
    fn interaction_clear_guest_use(_game: &mut Self) {}
    fn interaction_reset_use_failed(_game: &mut Self) {}
}

#[test]
#[ignore = "daily"]
fn client_block_part_replaces_the_template_for_either_hand() {
    let observer = Observer::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "block_prediction",
        Box::new(observer.clone()),
    )]
    .into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_interaction_client_game(|game, lp| {
            let lever = game
                .pack
                .assets
                .registry
                .default_state("minecraft:lever")
                .unwrap();
            lp.common.lv.world.set(0, 64, 0, lever).unwrap();
            game.set_test_forced_hit(Some(hit()));
            lp.common.pl.offhand = Some(ItemStack::new("minecraft:stick", 1));
            let block = Step::Phase(UsePhase::Block, LogicalSide::Client);
            for hand in [Hand::Main, Hand::Off] {
                for (answer, ends, swings) in [
                    (Answer::Success, true, 1),
                    (Answer::SuccessServer, true, 0),
                    (Answer::Consume, true, 0),
                    (Answer::Pass, false, 0),
                    (Answer::Fail, false, 0),
                ] {
                    *observer.0.lock().unwrap() = Controls {
                        expected_hand: Some(hand),
                        block_part_answer: Some(answer),
                        record_empty: true,
                        ..Controls::default()
                    };
                    let before = lp.common.pl.swings_started;
                    assert_eq!(
                        game.remote_use_item_on(lp, hand, mod_api::InteractionAttempt::Press, None),
                        ends,
                        "{hand:?} {answer:?}"
                    );
                    assert_eq!(lp.common.pl.swings_started - before, swings);
                    assert_eq!(lp.common.lv.world.block(0, 64, 0), lever);
                    let state = observer.0.lock().unwrap();
                    assert_eq!(state.use_item_on_packets, 1);
                    assert_eq!(state.use_item_packets, 0);
                    let mut expected = vec![block.clone(), Step::BlockPart];
                    if !ends {
                        expected.push(Step::Phase(UsePhase::ItemAfterBlock, LogicalSide::Client));
                    }
                    assert_eq!(state.steps, expected);
                }
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_empty_block_part_runs_only_for_the_selected_main_hand_fallback() {
    let observer = Observer::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "empty_prediction",
        Box::new(observer.clone()),
    )]
    .into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_interaction_client_game(|game, lp| {
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let lever = game
                .with_props(
                    registry.default_state("minecraft:lever").unwrap(),
                    &[("face", "floor")],
                )
                .unwrap();
            lp.common.lv.world.set(0, 63, 0, stone).unwrap();
            lp.common.lv.world.set(0, 64, 0, lever).unwrap();
            game.set_test_forced_hit(Some(hit()));
            lp.common.pl.offhand = Some(ItemStack::new("minecraft:stick", 1));
            for hand in [Hand::Main, Hand::Off] {
                for (event_answer, part_answer) in [
                    (None, None),
                    (None, Some(Answer::TryWithEmptyHand)),
                    (Some(Answer::TryWithEmptyHand), Some(Answer::Fail)),
                ] {
                    *observer.0.lock().unwrap() = Controls {
                        expected_hand: Some(hand),
                        block_answer: event_answer,
                        block_part_answer: part_answer,
                        record_empty: true,
                        empty_part_answer: Some(Answer::SuccessServer),
                        ..Controls::default()
                    };
                    let before = lp.common.pl.swings_started;
                    assert_eq!(
                        game.remote_use_item_on(lp, hand, mod_api::InteractionAttempt::Press, None),
                        hand == Hand::Main
                    );
                    assert_eq!(lp.common.pl.swings_started, before);
                    assert_eq!(lp.common.lv.world.block(0, 64, 0), lever);
                    let state = observer.0.lock().unwrap();
                    assert_eq!(state.use_item_on_packets, 1);
                    let mut expected = vec![Step::Phase(UsePhase::Block, LogicalSide::Client)];
                    if event_answer.is_none() {
                        expected.push(Step::BlockPart);
                    }
                    expected.push(if hand == Hand::Main {
                        Step::EmptyPart(Hand::Main, true)
                    } else {
                        Step::Phase(UsePhase::ItemAfterBlock, LogicalSide::Client)
                    });
                    assert_eq!(state.steps, expected);
                }
            }
            // The empty-hand Part replaces the lever's toggle even when its
            // answer falls through. The selected item phase and Part run next.
            for answer in [Answer::Pass, Answer::Fail, Answer::TryWithEmptyHand] {
                *observer.0.lock().unwrap() = Controls {
                    record_empty: true,
                    empty_part_answer: Some(answer),
                    client_use_on_answer: Some(Answer::Consume),
                    ..Controls::default()
                };
                let before = lp.common.pl.swings_started;
                assert!(
                    game.remote_use_item_on(
                        lp,
                        Hand::Main,
                        mod_api::InteractionAttempt::Press,
                        None
                    ),
                    "{answer:?}"
                );
                assert_eq!(lp.common.pl.swings_started, before);
                assert_eq!(lp.common.lv.world.block(0, 64, 0), lever);
                let state = observer.0.lock().unwrap();
                assert_eq!(state.use_item_on_packets, 1);
                assert_eq!(state.use_item_packets, 0);
                assert_eq!(
                    state.steps,
                    [
                        Step::Phase(UsePhase::Block, LogicalSide::Client),
                        Step::BlockPart,
                        Step::EmptyPart(Hand::Main, true),
                        Step::Phase(UsePhase::ItemAfterBlock, LogicalSide::Client),
                        Step::UseOnPart(LogicalSide::Client),
                    ],
                    "{answer:?}",
                );
            }
            // When neither Part answers, the ordinary lever prediction still runs.
            *observer.0.lock().unwrap() = Controls::default();
            let before = lp.common.pl.swings_started;
            assert!(game.remote_use_item_on(
                lp,
                Hand::Main,
                mod_api::InteractionAttempt::Press,
                None
            ));
            assert_eq!(lp.common.pl.swings_started - before, 1);
            assert_ne!(lp.common.lv.world.block(0, 64, 0), lever);
            assert_eq!(observer.0.lock().unwrap().use_item_on_packets, 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_unrepresentable_held_stack_defers_to_client_block_prediction() {
    let observer = Observer::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "refused_prediction",
        Box::new(observer.clone()),
    )]
    .into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_interaction_client_game(|game, lp| {
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let lever = game
                .with_props(
                    registry.default_state("minecraft:lever").unwrap(),
                    &[("face", "floor")],
                )
                .unwrap();
            lp.common.lv.world.set(0, 63, 0, stone).unwrap();
            lp.common.lv.world.set(0, 64, 0, lever).unwrap();
            game.set_test_forced_hit(Some(hit()));
            let selected = lp.common.pl.selected;
            lp.common.pl.inventory[selected] = Some(ItemStack::new("minecraft:stick", 0));
            *observer.0.lock().unwrap() = Controls {
                record_first: true,
                record_empty: true,
                first_part_answer: Some(Answer::Consume),
                block_part_answer: Some(Answer::Consume),
                empty_part_answer: Some(Answer::Consume),
                ..Controls::default()
            };
            let before = lp.common.pl.swings_started;
            assert!(game.remote_use_item_on(
                lp,
                Hand::Main,
                mod_api::InteractionAttempt::Press,
                None
            ));
            assert_eq!(lp.common.pl.swings_started - before, 1);
            assert_ne!(lp.common.lv.world.block(0, 64, 0), lever);
            let state = observer.0.lock().unwrap();
            assert!(state.steps.is_empty());
            assert_eq!(state.use_item_on_packets, 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_stale_client_block_click_discards_the_part_decision() {
    with_interaction_client_game(|game, lp| {
        let registry = game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let lever = registry.default_state("minecraft:lever").unwrap();
        for replace_target in [true, false] {
            lp.common.lv.world.set(0, 64, 0, lever).unwrap();
            let selected = lp.common.pl.selected;
            lp.common.pl.inventory[selected] = Some(ItemStack::new("minecraft:stick", 1));
            let held = lp.common.pl.inventory[selected].clone();
            let click = game.block_click(lp, &hit(), Hand::Main, None);
            let mut calls = 0;
            let answer = game.with_block_click_part(
                lp,
                &click,
                lever,
                held.as_ref(),
                |_game, lp, answer| {
                    calls += 1;
                    if replace_target {
                        lp.common.lv.world.set(0, 64, 0, stone).unwrap();
                    } else {
                        let selected = lp.common.pl.selected;
                        lp.common.pl.inventory[selected].as_mut().unwrap().count += 1;
                    }
                    *answer = Some(Answer::Success);
                },
            );
            assert_eq!(calls, 1);
            assert_eq!(answer, Err(StaleBlockClick));
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_slot_changing_client_part_keeps_the_original_slot_for_the_block_request() {
    use crate::game::client_side::native_hotbar_slot::hotbar_slot_tests::{logged_in, sent};
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use sunrise_protocol::packets::play::{self, Serverbound as S};

    let observer = Observer::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "slot_changing_part",
        Box::new(observer.clone()),
    )]
    .into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let mut reader = logged_in(game, lp);
                game.set_local_mode(lp, sunrise_command::args::GameMode::Creative);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let lever = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:lever")
                    .unwrap();
                lp.common.lv.world.set(0, 64, 0, lever).unwrap();
                game.set_test_forced_hit(Some(hit()));
                lp.common.pl.selected = 2;
                lp.common.pl.inventory[2] = Some(ItemStack::new("minecraft:stick", 1));
                lp.common.pl.inventory[4] = Some(ItemStack::new("minecraft:stone", 1));
                lp.common.pl.offhand = Some(ItemStack::new("minecraft:shield", 1));
                *observer.0.lock().unwrap() = Controls {
                    block_part_select_slot: Some(4),
                    block_part_answer: Some(Answer::Success),
                    ..Controls::default()
                };
                let before = lp.common.pl.swings_started;
                game.remote_use(lp, mod_api::InteractionAttempt::Press);

                assert_eq!(
                    lp.common.pl.selected, 4,
                    "the local selection still changes"
                );
                assert_eq!(
                    lp.common.pl.swings_started, before,
                    "the stale answer must not swing"
                );
                assert_eq!(lp.common.lv.world.block(0, 64, 0), lever);
                let packets = sent(&mut reader);
                assert!(
                    matches!(
                        packets.as_slice(),
                        [S::SetCarriedItem(play::SetCarriedItem { slot: 2 }), S::UseItemOn(request)]
                            if request.hand == 0
                                && request.pos == [0, 64, 0]
                                && request.face == 1
                                && request.cursor == [0.5, 1.0, 0.5]
                                && !request.inside
                                && !request.world_border
                                && request.sequence == 1
                    ),
                    "expected the original slot followed by one unchanged request: {packets:?}",
                );
                let state = observer.0.lock().unwrap();
                assert_eq!(state.click_hands, [Hand::Main]);
                assert_eq!(
                    state.steps,
                    [
                        Step::Phase(UsePhase::Block, LogicalSide::Client),
                        Step::BlockPart
                    ],
                    "the stale decision must not retry or fall through",
                );
            });
        });
    });
}

/// Predicts a block write from each block-use site, and a held stack change the next Part must see.
#[derive(Clone, Default)]
struct Predicting {
    log: Arc<std::sync::Mutex<Vec<&'static str>>>,
    cancel_send: Arc<std::sync::atomic::AtomicBool>,
    pass: Arc<std::sync::atomic::AtomicBool>,
    /// Counts of the stack the item's own use saw.
    seen: Arc<std::sync::Mutex<Vec<u32>>>,
    /// The ItemAfterBlock listener puts this item in the hand instead of a smaller stack.
    swap_item: Arc<std::sync::Mutex<Option<ItemStack>>>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for Predicting {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let lever = r.block_key("minecraft:lever");
        r.block_part(lever, self.clone());
        for item in ["minecraft:stick", "minecraft:blaze_rod"] {
            let item = r.item_key(item);
            r.item_part(item, self.clone());
        }
    }
    fn right_click_block(
        &self,
        host: mod_api::HostSide<'_>,
        _: &mut mod_api::RightClickBlockEvent<'_>,
    ) -> mod_api::Flow {
        if let mod_api::HostSide::Client(host) = host {
            let wrote = predict_stone(host, [2, 64, 0]);
            let name = if wrote {
                "right_click_block"
            } else {
                "right_click_block refused"
            };
            self.log.lock().unwrap().push(name);
        }
        mod_api::Flow::Continue
    }
    fn use_item_on_block(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut mod_api::UseItemOnBlockEvent<'_>,
    ) -> mod_api::Flow {
        if event.phase == UsePhase::ItemAfterBlock
            && let mod_api::HostSide::Client(host) = host
        {
            self.log.lock().unwrap().push("item_after_block");
            if let Some(swap) = self.swap_item.lock().unwrap().clone() {
                let swap = swap.try_into_api().unwrap();
                assert!(host.predict_set_inventory_slot(0, Some(swap)));
            } else {
                assert_eq!(event.click.stack.unwrap().count(), 5);
                let mut held = event.click.stack.unwrap().clone();
                held.set_count(3).unwrap();
                assert!(host.predict_set_inventory_slot(0, Some(held)));
            }
        }
        mod_api::Flow::Continue
    }
    fn client_packet_send(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut mod_api::ClientPacketSendEvent<'_>,
    ) -> mod_api::Flow {
        let cancel = self.cancel_send.load(std::sync::atomic::Ordering::SeqCst);
        if cancel && event.packet.id.path() == "use_item_on" {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
}

fn predict_stone(host: &mut dyn mod_api::ClientHost, pos: [i32; 3]) -> bool {
    let stone = host.block_state_id("minecraft:stone").unwrap();
    host.predict_set_block(
        pos,
        stone,
        mod_api::BlockUpdateFlags::NEIGHBORS | mod_api::BlockUpdateFlags::CLIENTS,
    )
}

#[mod_api::sunrise_part]
impl mod_api::BlockPart for Predicting {
    fn use_item_on(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut mod_api::UseItemOnEvent<'_>,
    ) -> Option<Answer> {
        let mod_api::HostSide::Client(host) = host else {
            return None;
        };
        assert!(predict_stone(host, event.click.pos));
        let mut held = event.click.stack.unwrap().clone();
        held.set_count(5).unwrap();
        assert!(host.predict_set_inventory_slot(0, Some(held.clone())));
        assert!(host.predict_set_inventory_slot(7, Some(held)));
        assert!(!host.predict_set_inventory_slot(43, None));
        self.log.lock().unwrap().push("use_item_on");
        Some(Answer::TryWithEmptyHand)
    }
    fn use_without_item(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut mod_api::UseWithoutItemEvent<'_>,
    ) -> Option<Answer> {
        let mod_api::HostSide::Client(host) = host else {
            return None;
        };
        assert_eq!(event.click.stack.unwrap().count(), 5);
        assert!(predict_stone(host, [1, 64, 0]));
        self.log.lock().unwrap().push("use_without_item");
        let passes = self.pass.load(std::sync::atomic::Ordering::SeqCst);
        Some(if passes {
            Answer::Pass
        } else {
            Answer::Success
        })
    }
}

#[mod_api::sunrise_part]
impl mod_api::ItemPart for Predicting {
    fn use_on(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut mod_api::UseOnEvent<'_>,
    ) -> Option<Answer> {
        if matches!(host, mod_api::HostSide::Client(_)) {
            self.seen.lock().unwrap().push(event.stack.count());
        }
        None
    }
}

type Game<'g> = sunrise_client_gameplay::game::ClientGame<'g>;
type Turn = sunrise_client_gameplay::game::ClientTurn;

fn with_predicting_game(plan: &Predicting, test: impl FnOnce(&mut Game<'_>, &mut Turn)) {
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("predicting", Box::new(plan.clone()))].into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        let root = crate::prepared_test_root::prepared_root(&[]);
        with_interaction_client_game_at(root, test);
    });
}

fn states(game: &Game<'_>) -> [sunrise_world::registry::BlockStateId; 4] {
    [
        "minecraft:stone",
        "minecraft:lever",
        "minecraft:oak_planks",
        "minecraft:air",
    ]
    .map(|name| game.pack.assets.registry.default_state(name).unwrap())
}

fn lever_scene(game: &mut Game<'_>, lp: &mut Turn) {
    let [_, lever, ..] = states(game);
    lp.common.lv.world.set(0, 64, 0, lever).unwrap();
    game.set_test_forced_hit(Some(hit()));
}

fn click(game: &mut Game<'_>, lp: &mut Turn) -> bool {
    game.remote_use_item_on(lp, Hand::Main, mod_api::InteractionAttempt::Press, None)
}

fn at(lp: &Turn, x: i32) -> sunrise_world::registry::BlockStateId {
    lp.common.lv.world.block(x, 64, 0)
}

fn count(lp: &Turn, slot: usize) -> Option<u32> {
    lp.common.pl.inventory[slot].as_ref().map(|s| s.count)
}

fn serve(game: &mut Game<'_>, lp: &mut Turn, packet: sunrise_protocol::packets::play::Clientbound) {
    game.handle_packet(lp, packet).unwrap();
}

fn block_update(
    game: &mut Game<'_>,
    lp: &mut Turn,
    pos: [i32; 3],
    state: sunrise_world::registry::BlockStateId,
) {
    use sunrise_protocol::packets::play::{BlockUpdate, Clientbound};
    let state = state.0 as i32;
    serve(
        game,
        lp,
        Clientbound::BlockUpdate(BlockUpdate { pos, state }),
    );
}

fn ack(game: &mut Game<'_>, lp: &mut Turn, sequence: i32) {
    use sunrise_protocol::packets::play::{BlockChangedAck, Clientbound};
    serve(
        game,
        lp,
        Clientbound::BlockChangedAck(BlockChangedAck { sequence }),
    );
}

fn sequence_of(game: &Game<'_>) -> i32 {
    game.client.remote.as_ref().unwrap().sequence
}

#[test]
#[ignore = "daily"]
fn client_block_use_writes_are_predicted_and_settled_by_the_ack() {
    let plan = Predicting::default();
    with_predicting_game(&plan, |game, lp| {
        let [stone, lever, planks, air] = states(game);
        lever_scene(game, lp);
        assert_eq!(lp.common.pl.selected, 0);
        let swings = lp.common.pl.swings_started;

        assert!(click(game, lp));
        assert_eq!(
            *plan.log.lock().unwrap(),
            ["right_click_block", "use_item_on", "use_without_item"]
        );
        assert_eq!([at(lp, 0), at(lp, 1), at(lp, 2)], [stone; 3]);
        assert_eq!([count(lp, 0), count(lp, 7)], [Some(5); 2]);
        assert_eq!(lp.common.pl.swings_started - swings, 1);
        let synced = &game.client.remote.as_ref().unwrap().synced;
        assert_eq!(synced[0], lp.common.pl.inventory[0], "no creative edit");
        assert_eq!(synced[7], lp.common.pl.inventory[7], "no creative edit");

        // Outside a use prediction the writes are refused.
        let flags = mod_api::BlockUpdateFlags::NEIGHBORS;
        assert!(!game.predict_set_block(lp, [3, 64, 0], stone, flags));
        assert!(!game.predict_set_inventory_slot(lp, 0, None));
        assert_eq!(at(lp, 3), air);

        // The server agrees on one write, disagrees on another and says nothing of the third;
        // the slots wait for the server's slot sync, as in vanilla.
        let sequence = sequence_of(game);
        block_update(game, lp, [0, 64, 0], stone);
        block_update(game, lp, [2, 64, 0], planks);
        for (ack_of, blocks, stacks) in [
            (sequence - 1, [stone, stone, stone], [Some(5); 2]),
            (sequence, [stone, air, planks], [Some(5); 2]),
        ] {
            ack(game, lp, ack_of);
            assert_eq!([at(lp, 0), at(lp, 1), at(lp, 2)], blocks, "ack {ack_of}");
            assert_eq!([count(lp, 0), count(lp, 7)], stacks, "ack {ack_of}");
        }
        assert_ne!(at(lp, 0), lever);
        let synced = &game.client.remote.as_ref().unwrap().synced;
        assert_eq!(synced[0], lp.common.pl.inventory[0], "no creative edit");
        assert_eq!(synced[7], lp.common.pl.inventory[7], "no creative edit");
    });
}

#[test]
#[ignore = "daily"]
fn the_ack_settles_blocks_only_and_a_predicted_slot_waits_for_the_server_slot_sync() {
    use sunrise_protocol::packets::play::{Clientbound, ContainerSetSlot};
    with_predicting_game(&Predicting::default(), |game, lp| {
        lever_scene(game, lp);
        lp.common.pl.inventory[7] = Some(ItemStack::new("minecraft:apple", 2));
        assert!(click(game, lp));
        assert_eq!([count(lp, 0), count(lp, 7)], [Some(5); 2]);
        let sequence = sequence_of(game);
        ack(game, lp, sequence);
        assert_eq!(
            [count(lp, 0), count(lp, 7)],
            [Some(5); 2],
            "no slot rollback"
        );

        // The server's slot sync says what each slot holds.
        for (slot, stack) in [
            (36, ItemStack::new("minecraft:stick", 1)),
            (43, ItemStack::new("minecraft:apple", 1)),
        ] {
            let item = game.to_network(&Some(stack));
            let packet = ContainerSetSlot {
                container: 0,
                state: 0,
                slot,
                item,
            };
            serve(game, lp, Clientbound::ContainerSetSlot(packet));
        }
        assert_eq!([count(lp, 0), count(lp, 7)], [Some(1); 2]);
    });
}

#[test]
#[ignore = "daily"]
fn a_canceled_use_request_settles_its_predictions_at_once() {
    let plan = Predicting::default();
    plan.cancel_send
        .store(true, std::sync::atomic::Ordering::SeqCst);
    with_predicting_game(&plan, |game, lp| {
        let [stone, lever, _, air] = states(game);
        lever_scene(game, lp);
        assert!(click(game, lp));
        assert_eq!(
            *plan.log.lock().unwrap(),
            ["right_click_block", "use_item_on", "use_without_item"]
        );
        assert_eq!([at(lp, 0), at(lp, 1), at(lp, 2)], [lever, air, air]);
        assert_eq!([count(lp, 0), count(lp, 7)], [Some(5); 2]);

        // Nothing waits for an ack, so a server update shows at once.
        block_update(game, lp, [1, 64, 0], stone);
        assert_eq!(at(lp, 1), stone);
    });
}

#[test]
#[ignore = "daily"]
fn a_delayed_use_never_lowers_the_pending_sequence_of_a_cell() {
    with_predicting_game(&Predicting::default(), |game, lp| {
        let [stone, _, planks, air] = states(game);
        let flags = mod_api::BlockUpdateFlags::NEIGHBORS;
        let pos = [4, 64, 0];
        for (sequence, state) in [(5, stone), (4, planks)] {
            let wrote = game.with_use_prediction(lp, sequence, [0, 64, 0], |game, lp| {
                game.predict_set_block(lp, pos, state, flags)
            });
            assert!(wrote);
        }
        assert_eq!(
            at(lp, 4),
            stone,
            "the delayed older use leaves the newer one showing"
        );
        block_update(game, lp, pos, air);
        ack(game, lp, 4);
        assert_eq!(at(lp, 4), stone, "the newer use still waits");
        ack(game, lp, 5);
        assert_eq!(at(lp, 4), air);
    });
}

#[test]
#[ignore = "daily"]
fn a_cell_that_went_to_another_block_and_back_keeps_its_block_entity() {
    use sunrise_level::containers::BlockEntity;
    with_predicting_game(&Predicting::default(), |game, lp| {
        let [stone, ..] = states(game);
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let flags = mod_api::BlockUpdateFlags::NEIGHBORS;
        lp.common.lv.world.set(4, 64, 0, chest).unwrap();
        let mut slots = vec![None; 27];
        slots[0] = Some(ItemStack::new("minecraft:apple", 3));
        let entities = &mut lp.common.lv.world.block_entities;
        entities.insert((4, 64, 0), BlockEntity::Chest(slots.clone()));

        game.with_use_prediction(lp, 1, [0, 64, 0], |game, lp| {
            for state in [stone, chest] {
                assert!(game.predict_set_block(lp, [4, 64, 0], state, flags));
            }
        });
        block_update(game, lp, [4, 64, 0], chest);
        ack(game, lp, 1);
        assert_eq!(at(lp, 4), chest);
        let kept = lp.common.lv.world.block_entities.get(&(4, 64, 0));
        assert!(matches!(kept, Some(BlockEntity::Chest(found)) if *found == slots));
    });
}

#[test]
#[ignore = "daily"]
fn an_item_part_after_the_block_sees_the_stack_the_block_part_wrote() {
    let plan = Predicting::default();
    plan.pass.store(true, std::sync::atomic::Ordering::SeqCst);
    with_predicting_game(&plan, |game, lp| {
        lever_scene(game, lp);
        click(game, lp);
        let log = plan.log.lock().unwrap();
        assert_eq!(log.last(), Some(&"item_after_block"), "{log:?}");
        assert_eq!(
            *plan.seen.lock().unwrap(),
            [3],
            "the item's own use sees the stack the listener wrote"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_spectators_click_opens_no_write_scope() {
    let plan = Predicting::default();
    with_predicting_game(&plan, |game, lp| {
        game.set_local_mode(lp, sunrise_command::args::GameMode::Spectator);
        lever_scene(game, lp);
        let [_, _, _, air] = states(game);
        click(game, lp);
        assert_eq!(*plan.log.lock().unwrap(), ["right_click_block refused"]);
        assert_eq!(at(lp, 2), air);
    });
}

#[test]
#[ignore = "daily"]
fn a_click_outside_the_world_border_predicts_nothing_and_takes_no_sequence() {
    let plan = Predicting::default();
    with_predicting_game(&plan, |game, lp| {
        lever_scene(game, lp);
        lp.common.lv.border.set_center([1000.0, 1000.0]).unwrap();
        lp.common.lv.border.set_size(100.0).unwrap();
        let sequence = sequence_of(game);
        assert!(click(game, lp));
        assert!(plan.log.lock().unwrap().is_empty());
        assert_eq!(sequence_of(game), sequence);
    });
}

#[test]
#[ignore = "daily"]
fn a_use_request_the_writer_refuses_settles_its_predictions_at_once() {
    let plan = Predicting::default();
    with_predicting_game(&plan, |game, lp| {
        let [stone, lever, _, air] = states(game);
        lever_scene(game, lp);
        // A session that cannot send: no ack will come.
        let remote = game.client.remote.as_mut().unwrap();
        remote.session = sunrise_client::net::Session::replay("no writer");
        assert!(click(game, lp));
        assert_eq!([at(lp, 0), at(lp, 1), at(lp, 2)], [lever, air, air]);
        assert_eq!([count(lp, 0), count(lp, 7)], [Some(5); 2]);
        block_update(game, lp, [1, 64, 0], stone);
        assert_eq!(at(lp, 1), stone);
    });
}

#[test]
#[ignore = "daily"]
fn a_server_block_entity_update_before_the_ack_reaches_the_kept_entity() {
    use mod_api::BlockEntityDataSource::UpdatePacket;
    use sunrise_core::nbt::Tag;
    use sunrise_level::containers::BlockEntity;
    with_predicting_game(&Predicting::default(), |game, lp| {
        let [stone, ..] = states(game);
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let flags = mod_api::BlockUpdateFlags::NEIGHBORS;
        let remote = game.client.remote.as_mut().unwrap();
        std::sync::Arc::make_mut(&mut remote.builtin)
            .registries
            .insert(
                "minecraft:block_entity_type".into(),
                sunrise_protocol::registry::Ids::from_names(vec!["minecraft:chest".to_owned()]),
            );
        let stack = |n| Some(ItemStack::new("minecraft:apple", n));
        let mut item = Tag::from(&ItemStack::new("minecraft:apple", 7));
        let Tag::Compound(fields) = &mut item else {
            panic!("a stack is a compound")
        };
        fields.insert("Slot".into(), Tag::Byte(0));
        let update = Tag::compound([("Items", Tag::List(vec![item]))]);

        // One cell went to stone and back to a chest, the other is stone until the ack.
        for x in [4, 5] {
            lp.common.lv.world.set(x, 64, 0, chest).unwrap();
            let mut slots = vec![None; 27];
            slots[0] = stack(3);
            let entities = &mut lp.common.lv.world.block_entities;
            entities.insert((x, 64, 0), BlockEntity::Chest(slots));
        }
        game.with_use_prediction(lp, 1, [0, 64, 0], |game, lp| {
            assert!(game.predict_set_block(lp, [4, 64, 0], stone, flags));
            assert!(game.predict_set_block(lp, [4, 64, 0], chest, flags));
            assert!(game.predict_set_block(lp, [5, 64, 0], stone, flags));
        });
        for x in [4, 5] {
            game.remote_block_entity_data(lp, [x, 64, 0], 0, UpdatePacket, &update);
            block_update(game, lp, [x, 64, 0], chest);
        }
        ack(game, lp, 1);
        for x in [4, 5] {
            assert_eq!(at(lp, x), chest);
            let kept = lp.common.lv.world.block_entities.get(&(x, 64, 0));
            let found = matches!(kept, Some(BlockEntity::Chest(items)) if items[0] == stack(7));
            assert!(found, "x {x}: {kept:?}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn abandoning_one_use_keeps_the_writes_of_another_use_on_the_same_cells() {
    let plan = Predicting::default();
    with_predicting_game(&plan, |game, lp| {
        let [stone, lever, _, air] = states(game);
        lever_scene(game, lp);
        assert!(click(game, lp));
        let first = sequence_of(game);

        // A second use of the same cells, whose request a mod cancels.
        for (x, state) in [(0, lever), (1, air), (2, air)] {
            lp.common.lv.world.set(x, 64, 0, state).unwrap();
        }
        plan.cancel_send
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(click(game, lp));
        assert_eq!(sequence_of(game), first + 1);
        assert_eq!([at(lp, 0), at(lp, 1), at(lp, 2)], [stone; 3]);

        ack(game, lp, first);
        assert_eq!([at(lp, 0), at(lp, 1), at(lp, 2)], [lever, air, air]);
    });
}

#[test]
#[ignore = "daily"]
fn the_items_predicted_in_a_creative_use_are_no_creative_edits() {
    let plan = Predicting::default();
    let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
    *plan.swap_item.lock().unwrap() = Some(water);
    with_predicting_game(&plan, |game, lp| {
        let dirt = game
            .pack
            .assets
            .registry
            .default_state("minecraft:dirt")
            .unwrap();
        lp.common.lv.world.set(0, 64, 0, dirt).unwrap();
        game.set_test_forced_hit(Some(hit()));
        assert!(lp.common.pl.creative);

        // The listener puts a water potion in the hand; the click pours it and the game
        // adds the bottle to another slot. Neither is the player's edit.
        click(game, lp);
        let bottle = |s: &ItemStack| &*s.item == "minecraft:glass_bottle";
        assert!(lp.common.pl.inventory.iter().flatten().any(bottle));
        let synced = &game.client.remote.as_ref().unwrap().synced;
        assert_eq!(
            synced[..36],
            lp.common.pl.inventory[..36],
            "no creative edit"
        );
    });
}

#[test]
#[ignore = "daily"]
fn an_item_a_listener_put_in_the_hand_waits_out_its_cooldown() {
    let plan = Predicting::default();
    plan.pass.store(true, std::sync::atomic::Ordering::SeqCst);
    *plan.swap_item.lock().unwrap() = Some(ItemStack::new("minecraft:blaze_rod", 1));
    with_predicting_game(&plan, |game, lp| {
        lever_scene(game, lp);
        let group = std::sync::Arc::from("minecraft:blaze_rod");
        lp.common.pl.cooldowns.add(group, 40);
        click(game, lp);
        assert_eq!(count(lp, 0), Some(1), "the listener's stack is in the hand");
        assert!(
            plan.seen.lock().unwrap().is_empty(),
            "no use of the item on cooldown"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_block_entity_the_server_made_authoritative_gets_its_data_at_the_ack() {
    use mod_api::BlockEntityDataSource::UpdatePacket;
    use sunrise_core::nbt::Tag;
    use sunrise_level::containers::BlockEntity;
    with_predicting_game(&Predicting::default(), |game, lp| {
        let [stone, _, planks, _] = states(game);
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let remote = game.client.remote.as_mut().unwrap();
        std::sync::Arc::make_mut(&mut remote.builtin)
            .registries
            .insert(
                "minecraft:block_entity_type".into(),
                sunrise_protocol::registry::Ids::from_names(vec!["minecraft:chest".to_owned()]),
            );
        let mut item = Tag::from(&ItemStack::new("minecraft:apple", 7));
        let Tag::Compound(fields) = &mut item else {
            panic!("a stack is a compound")
        };
        fields.insert("Slot".into(), Tag::Byte(0));
        let update = Tag::compound([("Items", Tag::List(vec![item]))]);

        // Stone shows a predicted block while the server's chest and its contents arrive.
        lp.common.lv.world.set(4, 64, 0, stone).unwrap();
        let flags = mod_api::BlockUpdateFlags::NEIGHBORS;
        game.with_use_prediction(lp, 1, [0, 64, 0], |game, lp| {
            assert!(game.predict_set_block(lp, [4, 64, 0], planks, flags));
        });
        block_update(game, lp, [4, 64, 0], chest);
        game.remote_block_entity_data(lp, [4, 64, 0], 0, UpdatePacket, &update);
        assert_eq!(at(lp, 4), planks);
        ack(game, lp, 1);
        assert_eq!(at(lp, 4), chest);
        let kept = lp.common.lv.world.block_entities.get(&(4, 64, 0));
        let apples = Some(ItemStack::new("minecraft:apple", 7));
        let found = matches!(kept, Some(BlockEntity::Chest(items)) if items[0] == apples);
        assert!(found, "{kept:?}");
    });
}

#[derive(Clone, Default)]
struct EdibleBlockMod {
    bites: std::sync::Arc<std::sync::atomic::AtomicU32>,
    refused: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for EdibleBlockMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let lever = r.block_key("minecraft:lever");
        r.block_part(lever, self.clone());
    }
}

#[mod_api::sunrise_part]
impl mod_api::BlockPart for EdibleBlockMod {
    fn use_without_item(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut mod_api::UseWithoutItemEvent<'_>,
    ) -> Option<Answer> {
        let mod_api::HostSide::Client(host) = host else {
            return None;
        };
        let can_eat = host
            .player(event.click.player)
            .and_then(|p| p.can_eat(host, false))
            .unwrap_or(false);
        if !can_eat {
            self.refused
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Some(Answer::Pass);
        }
        assert!(host.predict_feed(2, 0.1));
        assert!(predict_stone(host, event.click.pos));
        self.bites.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(Answer::Success)
    }
}

fn register_local_player(game: &mut Game<'_>, lp: &mut Turn) -> mod_api::PlayerRef {
    use sunrise_client::level_loading::Reason;
    use sunrise_client_gameplay::game::client_side::remote_client::session_state::RemoteDimensionEntry;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
    use sunrise_protocol::packets::play::{
        Clientbound, GameEvent, PlayerInfo, PlayerInfoUpdate, SpawnInfo,
    };
    let spawn = SpawnInfo {
        dimension_type: 0,
        dimension: "minecraft:overworld".into(),
        seed: 0,
        game_type: 0,
        previous_game_type: None,
        debug: false,
        flat: true,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    };
    let remote = game.client.remote.as_mut().unwrap();
    remote.entity_id = 7;
    remote.profile = 42;
    game.enter_remote_dimension(lp, &spawn, RemoteDimensionEntry::Login, Reason::Other);
    let remote = game.client.remote.as_mut().unwrap();
    remote.logged_in = true;
    lp.common
        .pl
        .player
        .set_live(sunrise_sim::motion::PlayerMotion::new(
            game.motion,
            Vec3::new(0.5, 64.0, 3.5),
        ));
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    serve(
        game,
        lp,
        Clientbound::PlayerInfoUpdate(PlayerInfoUpdate {
            actions: 0x01 | 0x04 | 0x08,
            entries: vec![PlayerInfo {
                uuid: 42,
                name: Some("InteractionTest".into()),
                game_mode: Some(0),
                listed: Some(true),
                ..PlayerInfo::default()
            }],
        }),
    );
    serve(
        game,
        lp,
        Clientbound::GameEvent(GameEvent {
            event: 3,
            param: 0.0,
        }),
    );
    game.local_player().unwrap()
}

fn set_remote_gamemode(game: &mut Game<'_>, lp: &mut Turn, mode: f32) {
    use sunrise_protocol::packets::play::{Clientbound, GameEvent};
    serve(
        game,
        lp,
        Clientbound::GameEvent(GameEvent {
            event: 3,
            param: mode,
        }),
    );
}

fn set_health(game: &mut Game<'_>, lp: &mut Turn, food: i32, saturation: f32) {
    use sunrise_protocol::packets::play::{Clientbound, SetHealth};
    serve(
        game,
        lp,
        Clientbound::SetHealth(SetHealth {
            health: 20.0,
            food,
            saturation,
        }),
    );
}

fn client_food(lp: &Turn) -> (i32, f32) {
    let f = lp.common.pl.player.as_ref().unwrap().health.food;
    (f.food, f.saturation)
}

#[test]
#[ignore = "daily"]
fn predict_feed_updates_food_saturation_reads_and_clamps_like_java() {
    use sunrise_gameplay_common::game::native_player_food::NativePlayerFoodGameExt1 as _;
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

    with_predicting_game(&Predicting::default(), |game, lp| {
        let player = register_local_player(game, lp);

        // Outside a predicted use, predict_feed returns false and changes nothing.
        set_health(game, lp, 17, 1.0);
        assert!(!game.predict_feed(lp, 2, 0.1));
        assert_eq!(client_food(lp), (17, 1.0));

        // Food 17 -> 19, visible immediately to client reads and HUD.
        game.with_use_prediction(lp, 1, [0, 64, 0], |game, lp| {
            assert!(game.predict_feed(lp, 2, 0.1));
            let expected_sat = 1.0_f32 + 2.0_f32 * 0.1_f32 * 2.0_f32;
            assert_eq!(client_food(lp), (19, expected_sat));
            assert_eq!(game.player_needs_food(lp, player), Some(true));
            assert_eq!(game.player_can_eat(lp, player, false), Some(true));
            let read = game.player_food(lp, player).unwrap();
            assert_eq!(read.level, 19);
            assert_eq!(read.saturation, expected_sat);
        });
        // Remote health mirror also holds the predicted values so later ticks keep them.
        let (_, remote_food, remote_sat) = game.client.remote.as_ref().unwrap().health;
        assert_eq!((remote_food, remote_sat), client_food(lp));

        // Food 19 -> clamp at 20; needs_food and can_eat(false) become false.
        game.with_use_prediction(lp, 2, [0, 64, 0], |game, lp| {
            assert!(game.predict_feed(lp, 2, 0.1));
            assert_eq!(client_food(lp).0, 20);
            assert_eq!(game.player_needs_food(lp, player), Some(false));
            assert_eq!(game.player_can_eat(lp, player, false), Some(false));
        });

        // Saturation clamps to the updated food level with Java float arithmetic.
        set_health(game, lp, 10, 9.5);
        game.with_use_prediction(lp, 3, [0, 64, 0], |game, lp| {
            assert!(game.predict_feed(lp, 2, 1.0));
            assert_eq!(client_food(lp), (12, 12.0));
            let read = game.player_food(lp, player).unwrap();
            assert_eq!((read.level, read.saturation), (12, 12.0));
        });

        // Creative mode: invulnerable player can still eat at food 20 and clamps at 20.
        set_remote_gamemode(game, lp, 1.0);
        set_health(game, lp, 20, 5.0);
        assert_eq!(game.player_can_eat(lp, player, false), Some(true));
        game.with_use_prediction(lp, 4, [0, 64, 0], |game, lp| {
            assert!(game.predict_feed(lp, 2, 0.1));
            assert_eq!(client_food(lp), (20, 5.0_f32 + 2.0_f32 * 0.1_f32 * 2.0_f32));
        });
        set_remote_gamemode(game, lp, 0.0);

        // Absent local player body returns false cleanly.
        let saved_player = std::mem::take(&mut lp.common.pl.player);
        game.with_use_prediction(lp, 5, [0, 64, 0], |game, lp| {
            assert!(!game.predict_feed(lp, 2, 0.1));
        });
        lp.common.pl.player = saved_player;
    });
}

#[test]
#[ignore = "daily"]
fn predict_feed_two_bites_before_reply_and_set_health_between_click_and_ack() {
    let edible = EdibleBlockMod::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "edible_pred",
        Box::new(edible.clone()),
    )]
    .into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        let root = crate::prepared_test_root::prepared_root(&[]);
        with_interaction_client_game_at(root, |game, lp| {
            let _player = register_local_player(game, lp);
            let [stone, lever, ..] = states(game);
            lever_scene(game, lp);
            lp.common.pl.inventory[0] = None;
            lp.common.pl.offhand = None;
            set_health(game, lp, 17, 1.0);

            // Bite 1: 17 -> 19 before any server reply.
            assert!(click(game, lp));
            let seq1 = sequence_of(game);
            let sat1 = 1.0_f32 + 2.0_f32 * 0.1_f32 * 2.0_f32;
            assert_eq!(client_food(lp), (19, sat1));
            assert_eq!(at(lp, 0), stone);

            // Restore lever locally to represent a second clickable slice while seq1 is still in flight.
            lp.common.lv.world.set(0, 64, 0, lever).unwrap();
            // Bite 2: 19 -> 20 before seq1 reply arrives.
            assert!(click(game, lp));
            let seq2 = sequence_of(game);
            let sat2 = sat1 + 2.0_f32 * 0.1_f32 * 2.0_f32;
            assert_eq!(client_food(lp), (20, sat2));

            // Bite 3 at food 20 (survival): refused by can_eat(false).
            lp.common.lv.world.set(0, 64, 0, lever).unwrap();
            let _ = click(game, lp);
            assert_eq!(edible.bites.load(std::sync::atomic::Ordering::SeqCst), 2);
            assert_eq!(edible.refused.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(client_food(lp), (20, sat2));

            // Accepted ack for seq1 and refused ack for seq2 (no server SetHealth):
            // block acks do NOT undo predicted food, matching Java.
            block_update(game, lp, [0, 64, 0], stone);
            ack(game, lp, seq1);
            assert_eq!(client_food(lp), (20, sat2));
            ack(game, lp, seq2);
            assert_eq!(client_food(lp), (20, sat2));

            // Server SetHealth arriving between a click and its ack sets the real values
            // and the later block ack keeps them.
            lp.common.lv.world.set(0, 64, 0, lever).unwrap();
            set_health(game, lp, 17, 1.0);
            assert!(click(game, lp));
            let seq3 = sequence_of(game);
            assert_eq!(client_food(lp), (19, sat1));
            set_health(game, lp, 14, 0.5);
            assert_eq!(client_food(lp), (14, 0.5));
            ack(game, lp, seq3);
            assert_eq!(client_food(lp), (14, 0.5));
        });
    });
}

#[test]
#[ignore = "daily"]
fn vanilla_cake_predicts_food_and_block_state_on_client() {
    let root = crate::prepared_test_root::prepared_root(&[]);
    with_interaction_client_game_at(root, |game, lp| {
        game.set_local_mode(lp, sunrise_command::args::GameMode::Survival);
        let registry = game.pack.assets.registry;
        let cake0 = registry.default_state("minecraft:cake").unwrap();
        let cake1 = game.with_props(cake0, &[("bites", "1")]).unwrap();
        let cake2 = game.with_props(cake0, &[("bites", "2")]).unwrap();
        let cake6 = game.with_props(cake0, &[("bites", "6")]).unwrap();
        let candle_cake = registry.default_state("minecraft:candle_cake").unwrap();
        let air = registry.default_state("minecraft:air").unwrap();

        lp.common.pl.inventory[0] = None;
        lp.common.pl.offhand = None;
        game.set_test_forced_hit(Some(hit()));

        // Survival food 17 -> two bites before reply -> third bite refused at food 20.
        lp.common.lv.world.set(0, 64, 0, cake0).unwrap();
        set_health(game, lp, 17, 1.0);
        assert!(click(game, lp));
        let seq1 = sequence_of(game);
        let sat1 = 1.0_f32 + 2.0_f32 * 0.1_f32 * 2.0_f32;
        assert_eq!(at(lp, 0), cake1);
        assert_eq!(client_food(lp), (19, sat1));

        assert!(click(game, lp));
        let seq2 = sequence_of(game);
        let sat2 = sat1 + 2.0_f32 * 0.1_f32 * 2.0_f32;
        assert_eq!(at(lp, 0), cake2);
        assert_eq!(client_food(lp), (20, sat2));

        // Food 20 in survival: cake bite is refused, block and food stay unchanged.
        let _ = click(game, lp);
        assert_eq!(at(lp, 0), cake2);
        assert_eq!(client_food(lp), (20, sat2));

        // Server accepts bite 1 and refuses bite 2: ack reverts the block to cake1,
        // food waits for SetHealth (no undo on ack), then SetHealth corrects it.
        block_update(game, lp, [0, 64, 0], cake1);
        ack(game, lp, seq1);
        ack(game, lp, seq2);
        assert_eq!(at(lp, 0), cake1);
        assert_eq!(client_food(lp), (20, sat2));
        set_health(game, lp, 19, sat1);
        assert_eq!(client_food(lp), (19, sat1));

        // Final slice (bites=6 -> air) predicts removal and food.
        lp.common.lv.world.set(0, 64, 0, cake6).unwrap();
        set_health(game, lp, 17, 1.0);
        assert!(click(game, lp));
        assert_eq!(at(lp, 0), air);
        assert_eq!(client_food(lp), (19, sat1));

        // Candle cake predicts cake[bites=1] and food.
        lp.common.lv.world.set(0, 64, 0, candle_cake).unwrap();
        set_health(game, lp, 17, 1.0);
        assert!(click(game, lp));
        assert_eq!(at(lp, 0), cake1);
        assert_eq!(client_food(lp), (19, sat1));

        // Creative mode at food 20 still predicts cake bite and saturation clamp.
        game.set_local_mode(lp, sunrise_command::args::GameMode::Creative);
        lp.common.lv.world.set(0, 64, 0, cake0).unwrap();
        set_health(game, lp, 20, 5.0);
        assert!(click(game, lp));
        assert_eq!(at(lp, 0), cake1);
        assert_eq!(client_food(lp), (20, 5.0_f32 + 2.0_f32 * 0.1_f32 * 2.0_f32));
        game.set_local_mode(lp, sunrise_command::args::GameMode::Survival);
    });
}
