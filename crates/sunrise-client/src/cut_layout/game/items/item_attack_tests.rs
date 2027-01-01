//! The held item's say on a player's blow and swing: `ItemPart::on_left_click_entity` and
//! `ItemPart::on_entity_swing` heard by a trait mod through the game's own paths.
use mod_api::{
    self, Flow, Hooks, HostSide, HostTransaction, HurtEnemyEvent, InventoryTickEvent, ItemPart,
    OnEntitySwingEvent, OnLeftClickEntityEvent, Registrar, RegistrationContext, ServerHost,
};
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::{with_game, with_game_at};
use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
use sunrise_gameplay_common::game::creatures::SpawnSite;
use sunrise_sim::store::key::EntityKey;
use {
    sunrise_items::items::ItemStack, sunrise_sim::first_person_sim::Hand,
    sunrise_sim::first_person_sim::SwingAnimation, sunrise_sim::motion::PlayerMotion,
};

/// What the Parts heard, and what they answer.
#[derive(Default)]
struct Heard {
    pub cancel_attack: bool,
    cancel_swing: bool,
    /// Each blow asked about: the player, the target, its kind and the item held.
    attacks: Vec<(u128, i32, String, String)>,
    /// Each hit that landed (`hurt_enemy`): the target and its kind.
    hits: Vec<(u32, String)>,
    /// Each swing asked about: the swinging entity, the hand and the item in it.
    swings: Vec<(Option<i32>, Hand, String)>,
}

#[derive(Clone, Default)]
struct Probe(Arc<Mutex<Heard>>);

fn item(stack: &mod_api::ItemStackView<'_>) -> String {
    mod_api::__private::item_key_id(stack.item())
        .unwrap()
        .to_owned()
}

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for item in ["minecraft:iron_sword", "minecraft:stick"] {
            let key = r.item_key(item);
            r.item_part(key, self.clone());
        }
    }
}
#[mod_api::sunrise_part]
impl ItemPart for Probe {
    fn on_left_click_entity(
        &self,
        _: &mut dyn ServerHost,
        event: &mut OnLeftClickEntityEvent<'_>,
    ) -> Flow {
        let mut heard = self.0.lock().unwrap();
        heard.attacks.push((
            event.player,
            event.entity,
            event.kind.to_owned(),
            item(&event.stack),
        ));
        if heard.cancel_attack {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
    fn hurt_enemy(&self, _: &mut dyn ServerHost, event: &mut HurtEnemyEvent<'_>) {
        self.0
            .lock()
            .unwrap()
            .hits
            .push((event.entity, event.kind.to_owned()));
    }

    fn inventory_tick(&self, host: &mut dyn ServerHost, event: &mut InventoryTickEvent<'_>) {
        if event.selected
            && mod_api::__private::item_key_id(event.item) == Some("minecraft:iron_sword")
        {
            let before = event
                .place
                .with_stack(host, |stack| stack.damage())
                .unwrap();
            host.transaction(|host, tx| {
                event
                    .place
                    .edit(host, tx, |stack| stack.set_damage(before + 1))
            })
            .unwrap();
            assert_eq!(
                event.place.with_stack(host, |stack| stack.damage()),
                Some(before + 1)
            );
        }
    }
    fn on_entity_swing(&self, _: HostSide<'_>, event: &mut OnEntitySwingEvent<'_>) -> Flow {
        let mut heard = self.0.lock().unwrap();
        heard
            .swings
            .push((event.entity, event.hand, item(&event.stack)));
        if heard.cancel_swing {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

fn with_probe(probe: &Probe, test: impl FnOnce()) {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "attack_probe",
        Box::new(probe.clone()),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        test();
    });
}

/// Guest 12's held stack.
fn held(game: &sunrise_gameplay::game::ServerGame<'_>) -> ItemStack {
    let guest = game.server.lan.as_ref().unwrap().hub.guest(12).unwrap();
    let common = &game.server.players.get(guest.player).unwrap().common;
    common.inventory[common.selected].clone().unwrap()
}

fn hold(game: &mut sunrise_gameplay::game::ServerGame<'_>, item: &str) {
    let key = game
        .server
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guest(12)
        .unwrap()
        .player;
    let common = &mut game.server.players.get_mut(key).unwrap().common;
    common.inventory[common.selected] = Some(ItemStack::new(item, 1));
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn health(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> f32 {
    let key = entity_key(lp, id).unwrap();
    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
        .unwrap()
        .health()
}

/// A guest's blow on a mob goes `guest_attack` → `attack_entity` → the held item's Part: a
/// cancel leaves the mob unhurt, `hurt_enemy` silent and the sword unworn, while an item
/// without the Part, or a Part that lets the blow through, hits as before.
#[test]
#[ignore = "daily"]
fn a_part_cancels_the_blow_before_it_lands() {
    let probe = Probe::default();
    with_probe(&probe, || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .spawn_mob(
                        lp,
                        "minecraft:zombie",
                        [3.5, 64.0, 6.5],
                        true,
                        SpawnSite::Raw,
                    )
                    .unwrap();
                let other = game
                    .spawn_mob(
                        lp,
                        "minecraft:zombie",
                        [2.0, 64.0, 6.0],
                        true,
                        SpawnSite::Raw,
                    )
                    .unwrap();
                let gi = game.guest_index(12).unwrap();
                let full = health(game, lp, zombie);

                // The Part cancels: the target keeps its health, no hit lands and the
                // sword takes no wear.
                probe.0.lock().unwrap().cancel_attack = true;
                hold(game, "minecraft:iron_sword");
                assert!(!game.guest_attack(lp, 12, gi, zombie as i32).unwrap());
                assert_eq!(health(game, lp, zombie), full);
                assert_eq!(held(game).damage, 0);
                {
                    let heard = probe.0.lock().unwrap();
                    assert_eq!(
                        heard.attacks,
                        [(
                            12,
                            zombie as i32,
                            "minecraft:zombie".to_owned(),
                            "minecraft:iron_sword".to_owned()
                        )]
                    );
                    assert!(heard.hits.is_empty(), "heard {:?}", heard.hits);
                }

                // An item without the Part hits as before, and the Part is not asked.
                hold(game, "minecraft:stone_sword");
                assert!(game.guest_attack(lp, 12, gi, other as i32).unwrap());
                assert!(health(game, lp, other) < full);
                assert_eq!(probe.0.lock().unwrap().attacks.len(), 1);

                // The Part lets the blow through: the hit lands, `hurt_enemy` hears it
                // and the sword wears.
                probe.0.lock().unwrap().cancel_attack = false;
                let key = entity_key(lp, zombie).unwrap();
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                Arc::make_mut(&mut mob.kind).id = "attack_probe:sparring_mob".into();
                hold(game, "minecraft:iron_sword");
                assert!(game.guest_attack(lp, 12, gi, zombie as i32).unwrap());
                assert!(health(game, lp, zombie) < full);
                assert_eq!(held(game).damage, 1);
                let heard = probe.0.lock().unwrap();
                assert_eq!(heard.attacks.len(), 2);
                assert_eq!(
                    heard.hits,
                    [(zombie, "attack_probe:sparring_mob".to_owned())]
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn inventory_tick_edits_the_acting_guests_live_slot() {
    with_probe(&Probe::default(), || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                hold(game, "minecraft:iron_sword");
                game.as_player(lp, 12, |game, lp| game.native_inventory_ticks(lp))
                    .unwrap();
                assert_eq!(held(game).damage, 1);
            });
        });
    });
}

/// `hurt_enemy` hears a hit on an Ender Dragon part as the dragon (`parentMob`), and a hit on a mob as before.
#[test]
#[ignore = "daily"]
fn hurt_enemy_hears_a_hit_on_a_dragon_part_as_the_dragon() {
    use sunrise_gameplay_common::game::dragon_common::{Crystal, Dragon, Phase};
    let probe = Probe::default();
    with_probe(&probe, || {
        let root = crate::prepared_test_root::prepared_root(&[]);
        with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5));
                player.entity_id = 7;
                game.hold_console_body(lp, Box::new(player));
                lp.common.pl.pitch = -90.0;
                lp.common.pl.inventory[lp.common.pl.selected] =
                    Some(ItemStack::new("minecraft:iron_sword", 1));

                // Admit a live dragon out of reach, and an End Crystal right above the player.
                let mut dragon = Dragon::new(
                    Vec3::new(0.5, 90.0, 0.5),
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 15;
                let dragon_key = game.admit_dragon(lp, dragon, None).unwrap();

                // Punching an End Crystal while a dragon is alive must not fire `hurt_enemy` as the dragon.
                let crystal_key = game
                    .admit_crystal(
                        lp,
                        Crystal::new(30, Vec3::new(0.5, 66.0, 0.5), false, 0),
                        [0, 0, 0, 30],
                    )
                    .unwrap();
                lp.pl.attack_ticks = 100;
                assert!(game.attack(lp));
                assert!(!lp.common.lv.bodies.crystals.contains(crystal_key));
                assert!(probe.0.lock().unwrap().hits.is_empty());

                // Move the dragon's body part just above the player's eyes while the dragon itself stays elsewhere.
                lp.common
                    .lv
                    .bodies
                    .dragons
                    .get_mut(dragon_key)
                    .unwrap()
                    .parts[2]
                    .0 = Vec3::new(0.5, 66.0, 0.5);
                lp.pl.attack_ticks = 100;
                assert!(game.attack(lp));
                assert!(lp.common.lv.bodies.dragons.get(dragon_key).unwrap().health < 200.0);
                assert_eq!(
                    probe.0.lock().unwrap().hits,
                    [(15, "minecraft:ender_dragon".to_owned())]
                );

                // A refused hit on a dying dragon must not fire `hurt_enemy`.
                lp.common
                    .lv
                    .bodies
                    .dragons
                    .get_mut(dragon_key)
                    .unwrap()
                    .phase = Phase::Dying {
                    target: None,
                    time: 0,
                };
                lp.pl.attack_ticks = 100;
                assert!(game.attack(lp));
                assert_eq!(
                    probe.0.lock().unwrap().hits,
                    [(15, "minecraft:ender_dragon".to_owned())]
                );

                // A zombie in the same place: heard as the zombie.
                lp.common.lv.bodies.dragons.remove(dragon_key);
                let zombie = game
                    .spawn_mob(
                        lp,
                        "minecraft:zombie",
                        [0.5, 66.0, 0.5],
                        true,
                        SpawnSite::Raw,
                    )
                    .unwrap();
                lp.pl.attack_ticks = 100;
                assert!(game.attack(lp));
                assert_eq!(
                    probe.0.lock().unwrap().hits,
                    [
                        (15, "minecraft:ender_dragon".to_owned()),
                        (zombie, "minecraft:zombie".to_owned())
                    ]
                );
            });
        });
    });
}

/// `swing_hand` asks the item in that hand first: a cancel starts no swing, a pass swings as
/// before, and a hand holding an item without the Part is not asked.
#[test]
#[ignore = "daily"]
fn a_part_keeps_the_swing_from_starting() {
    let probe = Probe::default();
    with_probe(&probe, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5));
                player.entity_id = 7;
                lp.common.pl.player.set_live(player);
                lp.common.pl.inventory[lp.common.pl.selected] =
                    Some(ItemStack::new("minecraft:stick", 1));
                lp.common.pl.offhand = Some(ItemStack::new("minecraft:stone", 1));

                // Not canceled: the swing starts as before.
                game.swing_hand(lp, Hand::Main, SwingAnimation::DEFAULT);
                assert_eq!(lp.common.pl.swings_started, 1);
                assert!(lp.common.pl.swing.current.is_some());
                assert_eq!(
                    probe.0.lock().unwrap().swings,
                    [(Some(7), Hand::Main, "minecraft:stick".to_owned())]
                );

                // Canceled: no swing starts.
                lp.common.pl.swing = Default::default();
                lp.common.pl.swings_started = 0;
                probe.0.lock().unwrap().cancel_swing = true;
                game.swing_hand(lp, Hand::Main, SwingAnimation::DEFAULT);
                assert_eq!(lp.common.pl.swings_started, 0);
                assert!(lp.common.pl.swing.current.is_none());
                assert_eq!(probe.0.lock().unwrap().swings.len(), 2);

                // The off hand holds an item without the Part: it swings, unasked.
                game.swing_hand(lp, Hand::Off, SwingAnimation::DEFAULT);
                assert_eq!(lp.common.pl.swings_started, 1);
                assert_eq!(probe.0.lock().unwrap().swings.len(), 2);
            });
        });
    });
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;
