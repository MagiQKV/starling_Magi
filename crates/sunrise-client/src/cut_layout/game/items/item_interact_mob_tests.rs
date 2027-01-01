//! Run alone with private prepared resources: installs process-wide trait mods.
use crate::settings::Settings;
use mod_api::{
    self, EntityId, EntityInteractEvent, Hooks, HostSide, InteractionResult, ItemInteractMobEvent,
    ItemPart, Registrar, RegistrationContext,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, Ordering},
};
use sunrise_gameplay::game::server_side::ServerAt;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_level::chunk::Chunk;
use sunrise_sim::{
    merchant::{ItemCost, MerchantOffer, Trader},
    mobs::Mob,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    },
};
use {
    crate::game::*,
    sunrise_gameplay_common::game::{
        Hand, Instant, InteractTarget, ItemStack, Options, PathBuf, PlayerMotion, Progress, Vec3,
        World, execution_role,
    },
};

#[derive(Clone, Default)]
struct Probe {
    pub calls: Arc<Mutex<Vec<(i32, String, String)>>>,
    answer: Arc<AtomicU8>,
    hands: Arc<Mutex<Vec<mod_api::Hand>>>,
    claim_entity: Arc<AtomicBool>,
    discard: Arc<AtomicBool>,
}
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for item in ["minecraft:stick", "minecraft:paper"] {
            let key = r.item_key(item);
            r.item_part(key, self.clone());
        }
    }
    fn entity_interact(
        &self,
        _: HostSide<'_>,
        event: &mut EntityInteractEvent<'_>,
    ) -> Option<InteractionResult> {
        self.hands.lock().unwrap().push(event.hand);
        if self.claim_entity.load(Ordering::Relaxed) {
            Some(InteractionResult::SuccessServer)
        } else {
            None
        }
    }
}
#[mod_api::sunrise_part]
impl ItemPart for Probe {
    fn item_interact_mob(
        &self,
        host: HostSide<'_>,
        event: &mut ItemInteractMobEvent<'_>,
    ) -> Option<InteractionResult> {
        let HostSide::Server(host) = host else {
            return None;
        };
        let stack = event.stack;
        assert!(stack.count() > 0);
        self.calls.lock().unwrap().push((
            event.entity,
            event.kind.into(),
            mod_api::__private::item_key_id(stack.item())
                .unwrap()
                .to_string(),
        ));
        let answer = self.answer.load(Ordering::Relaxed);
        if answer != 0 && self.discard.load(Ordering::Relaxed) {
            let entity = host.entity(event.entity as u32).unwrap();
            assert!(entity.remove(host, mod_api::RemovalReason::Discarded));
        }
        match answer {
            0 => None,
            1 => Some(InteractionResult::Consume),
            _ => Some(InteractionResult::SuccessServer),
        }
    }
}
fn setup(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    probe: &Probe,
    kind: &str,
    id: u32,
) -> EntityKey {
    lp.common.lv.bodies.mobs = Default::default();
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let mob = Mob::new(kind, 0.0);
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        Vec3::new(0.5, 64.0, 2.5),
        DEFAULT_MAX_AIR,
    );
    let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
    lp.common.pl.station = None;
    lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:stick", 2));
    lp.common.pl.offhand = Some(ItemStack::new("minecraft:paper", 3));
    lp.common.pl.swing = Default::default();
    lp.common.pl.swings_started = 0;
    game.side_release_tick_targets();
    game.stop_riding(lp);
    probe.calls.lock().unwrap().clear();
    probe.answer.store(1, Ordering::Relaxed);
    probe.claim_entity.store(false, Ordering::Relaxed);
    probe.discard.store(false, Ordering::Relaxed);
    key
}
fn target(id: i32) -> Option<InteractTarget> {
    Some(InteractTarget {
        id,
        location: [0.0, 1.0, 0.0],
    })
}

#[test]
#[ignore = "daily"]
fn actual_item_interact_mob_fallback_priority_and_filters() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::item_interact_mob_tests::actual_item_interact_mob_fallback_priority_and_filters",
        actual_item_interact_mob_fallback_priority_and_filters_isolated,
    );
}

fn actual_item_interact_mob_fallback_priority_and_filters_isolated() {
    let root = PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let probe = Probe::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("item", Box::new(probe.clone()))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        sunrise_gameplay_common::game::test_fixtures::prepare_game_boot(
            &root,
            mod_platform::__private::part_tests::register_game_keys,
        );
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = execution_role::ExecutionRole::IntegratedServer;
        mod_api::__private::mark_game_thread();
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            game.native_lifecycle
                .begin_open(Some(mod_api::Authority::IntegratedServer));
            sunrise_gameplay::game::native_entity_refs::tests::resolve_parts(game, lp).unwrap();
            game.replace_world_for_test(lp, World::new(game.res.facts().air, 1));
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
            lp.common.pl.yaw = 0.0;
            lp.common.pl.pitch = 0.0;
            lp.common.pl.selected = 0;
            game.set_mode_id(lp, 0);

            // The actual click sequence must distinguish identical stacks, including
            // empty hands. A claimed main-hand interaction ends before the off hand.
            for occupied in [false, true] {
                for claimed in [false, true] {
                    setup(game, lp, &probe, "minecraft:zombie", 42);
                    lp.common.pl.inventory[0] =
                        occupied.then(|| ItemStack::new("minecraft:stick", 1));
                    lp.common.pl.offhand = lp.common.pl.inventory[0].clone();
                    probe.answer.store(0, Ordering::Relaxed);
                    probe.claim_entity.store(claimed, Ordering::Relaxed);
                    probe.hands.lock().unwrap().clear();
                    game.use_item_as_player(lp).unwrap();
                    let expected = if claimed {
                        vec![mod_api::Hand::Main]
                    } else {
                        vec![mod_api::Hand::Main, mod_api::Hand::Off]
                    };
                    assert_eq!(*probe.hands.lock().unwrap(), expected);
                }
            }

            // A custom item willing to own every mob still cannot preempt trading.
            let villager = setup(game, lp, &probe, "minecraft:villager", 42);
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(villager)
                .unwrap()
                .extra
                .trade = Some(Box::new(Trader {
                offers: vec![MerchantOffer {
                    base_cost_a: ItemCost {
                        stack: ItemStack::new("minecraft:emerald", 1),
                    },
                    cost_b: None,
                    result: ItemStack::new("minecraft:bread", 1),
                    uses: 0,
                    max_uses: 12,
                    reward_exp: true,
                    special_price_diff: 0,
                    demand: 0,
                    price_multiplier: 0.0,
                    xp: 1,
                }],
                ..Default::default()
            }));
            assert!(game.interact_entity(lp, target(42)).unwrap());
            assert!(probe.calls.lock().unwrap().is_empty());
            assert!(!lp.common.lv.store.base(villager).unwrap().is_removed());
            assert_eq!(
                lp.common
                    .pl
                    .station
                    .as_ref()
                    .unwrap()
                    .merchant
                    .as_ref()
                    .unwrap()
                    .mob,
                Some(42)
            );

            // Existing API 29 owns the earlier phase and retains its usual swing.
            setup(game, lp, &probe, "minecraft:zombie", 42);
            probe.claim_entity.store(true, Ordering::Relaxed);
            assert!(game.interact_entity(lp, target(42)).unwrap());
            assert!(probe.calls.lock().unwrap().is_empty());
            assert_eq!(lp.common.pl.swings_started, 1);
            for (answer, consumed, swings) in [(0, false, 0), (1, true, 0), (2, true, 1)] {
                setup(game, lp, &probe, "minecraft:zombie", 42);
                probe.answer.store(answer, Ordering::Relaxed);
                assert_eq!(game.interact_entity(lp, target(42)).unwrap(), consumed);
                assert_eq!(lp.common.pl.swings_started, swings);
                assert_eq!(
                    *probe.calls.lock().unwrap(),
                    [(42, "minecraft:zombie".into(), "minecraft:stick".into())]
                );
            }

            // An ordinary mob with no own item action reaches the fallback exactly
            // once. The mod may discard it with no loot and end without an arm swing.
            let blaze = setup(game, lp, &probe, "minecraft:blaze", 42);
            probe.discard.store(true, Ordering::Relaxed);
            assert!(game.interact_entity(lp, None).unwrap());
            assert!(lp.common.lv.store.base(blaze).unwrap().is_removed());
            assert_eq!(lp.common.lv.bodies.items.iter().len(), 0);
            assert_eq!(lp.common.pl.swings_started, 0);
            assert_eq!(probe.calls.lock().unwrap().len(), 1);
            assert_eq!(lp.common.pl.inventory[0].as_ref().unwrap().count, 2);

            // Panda's early false is still a normal pass into the outer fallback.
            setup(game, lp, &probe, "minecraft:panda", 42);
            assert!(game.interact_entity(lp, target(42)).unwrap());
            assert_eq!(probe.calls.lock().unwrap().len(), 1);
            assert_eq!(lp.common.pl.swings_started, 0);

            setup(game, lp, &probe, "minecraft:zombie", 42);
            assert!(
                game.with_hand(lp, Hand::Off, |g, lp| g.interact_entity(lp, target(42)))
                    .unwrap()
            );
            assert_eq!(probe.calls.lock().unwrap()[0].2, "minecraft:paper");
            assert_eq!(game.hand, Hand::Main);
            assert_eq!(lp.common.pl.inventory[0].as_ref().unwrap().count, 2);
            assert_eq!(lp.common.pl.offhand.as_ref().unwrap().count, 3);
            assert_eq!(lp.common.pl.swings_started, 0);

            for invalid in ["dead", "removed", "riding", "wrong_id", "empty", "zero"] {
                let zombie = setup(game, lp, &probe, "minecraft:zombie", 42);
                match invalid {
                    "dead" => game
                        .with_mob_synced(lp, zombie, |w| {
                            w.set_health(0.0);
                        })
                        .unwrap(),
                    "removed" => assert!(game.entity(lp, 42).unwrap().remove(
                        &mut ServerAt { g: game, lp },
                        mod_api::RemovalReason::Discarded
                    )),
                    "riding" => {
                        assert!(game.start_riding_target(lp, Target::Player, Target::Mob(42), true))
                    }
                    "empty" => lp.common.pl.inventory[0] = None,
                    "zero" => lp.common.pl.inventory[0].as_mut().unwrap().count = 0,
                    _ => {}
                }
                assert!(
                    !game
                        .interact_entity(lp, target(if invalid == "wrong_id" { 99 } else { 42 }))
                        .unwrap(),
                    "{invalid}"
                );
                assert!(probe.calls.lock().unwrap().is_empty(), "{invalid}");
            }
            let zombie = setup(game, lp, &probe, "minecraft:zombie", 42);
            game.with_mob_synced(lp, zombie, |w| {
                w.set_health(0.0);
            })
            .unwrap();
            assert!(!game.interact_entity(lp, None).unwrap());
            assert!(probe.calls.lock().unwrap().is_empty());

            // Local selection is occluded; a validated server packet keeps its exact
            // entity ID, independent of the acting player's camera and local ray.
            setup(game, lp, &probe, "minecraft:blaze", 42);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common.lv.world.set(0, 65, 1, stone).unwrap();
            assert!(!game.interact_entity(lp, None).unwrap());
            assert!(probe.calls.lock().unwrap().is_empty());
            assert!(game.interact_entity(lp, target(42)).unwrap());
            assert_eq!(probe.calls.lock().unwrap().len(), 1);
            setup(game, lp, &probe, "minecraft:zombie", 42);
            game.set_mode_id(lp, 3);
            assert_eq!(game.use_item_as_player(lp).unwrap(), None);
            assert!(probe.calls.lock().unwrap().is_empty());
        });
    });
}

use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
