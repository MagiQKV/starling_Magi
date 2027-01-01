//! `living_equipment_change` for a server's players and mobs (#3417, debt p3-39):
//! borrow-based comparison without blanket equipment cloning, all eight
//! `EquipmentSlot`s matching vanilla `LivingEntity.collectEquipmentChanges` and
//! `PlayerEquipment`, lazy `ItemStackView` delivery, and minimal history retention.
use std::sync::{Arc, Mutex};

use mod_api::{self, EntityId, EquipmentSlot, Hooks, LivingEquipmentChangeEvent, ServerHost};
use sunrise_core::geometry::Vec3;
use sunrise_items::equipment::{BODY, CHEST, SADDLE};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{Mob, finalize};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

/// What each call saw: the entity id, its resolved kind, the slot, and projected stacks.
type Heard = Vec<(
    u32,
    Option<String>,
    EquipmentSlot,
    Option<mod_api::ItemStack>,
    Option<mod_api::ItemStack>,
)>;

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn mob_at(lp: &ServerTurn, id: u32) -> &Mob {
    lp.common
        .lv
        .bodies
        .mobs
        .get(entity_key(lp, id).unwrap())
        .unwrap()
}

fn mob_at_mut(lp: &mut ServerTurn, id: u32) -> &mut Mob {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.mobs.get_mut(key).unwrap()
}

struct Counter {
    heard: Arc<Mutex<Heard>>,
}
#[mod_api::__subscriptions]
impl Hooks for Counter {
    fn living_equipment_change(
        &self,
        host: &mut dyn ServerHost,
        event: &mut LivingEquipmentChangeEvent<'_>,
    ) {
        let kind = event
            .entity
            .entity()
            .kind(host)
            .and_then(|kind| kind.id(host))
            .map(|id| id.as_str().to_owned());
        self.heard.lock().unwrap().push((
            event.entity.id().get(),
            kind,
            event.slot,
            event.from.as_ref().and_then(|stack| stack.project()),
            event.to.as_ref().and_then(|stack| stack.project()),
        ));
    }
}

struct Quiet;
#[mod_api::__subscriptions]
impl Hooks for Quiet {}

fn with_counter(
    listens: bool,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Mutex<Heard>),
) {
    let heard = Arc::new(Mutex::new(Heard::new()));
    let entry = if listens {
        mod_api::ModEntry::new(
            "counter",
            Box::new(Counter {
                heard: heard.clone(),
            }),
        )
    } else {
        mod_api::ModEntry::new("quiet", Box::new(Quiet))
    };
    let mods: mod_api::Mods = vec![entry].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.with_turn(|_game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            });
            test(game, &heard)
        })
    });
}

fn api(stack: &ItemStack) -> Option<mod_api::ItemStack> {
    Some(stack.try_into_api().unwrap())
}

/// Guest 12's player record, where its items live.
fn record<'a>(
    game: &'a mut sunrise_gameplay::game::ServerGame<'_>,
) -> &'a mut sunrise_gameplay::game::server_side::PlayerRecord {
    let host = game.server.lan.as_ref().unwrap();
    game.server.players.by_conn_mut(host, 12).unwrap()
}

fn take(heard: &Mutex<Heard>) -> Heard {
    std::mem::take(&mut *heard.lock().unwrap())
}

fn player(
    slot: EquipmentSlot,
    from: Option<mod_api::ItemStack>,
    to: Option<mod_api::ItemStack>,
) -> Heard {
    vec![(12, Some("minecraft:player".into()), slot, from, to)]
}

#[test]
#[ignore = "daily"]
fn a_players_hotbar_selection_pickup_and_helmet_are_each_one_change() {
    with_counter(true, |game, heard| {
        game.with_turn(|game, lp| {
            let sword = ItemStack::new("minecraft:iron_sword", 1);
            let stone = ItemStack::new("minecraft:stone", 1);
            let helmet = ItemStack::new("minecraft:iron_helmet", 1);
            let body = ItemStack::new("minecraft:diamond_horse_armor", 1);
            let saddle = ItemStack::new("minecraft:saddle", 1);
            // Both guests start empty-handed in slot 0: counting from empty, nothing changed
            // and no history table is allocated.
            game.tick_guests(lp);
            assert_eq!(take(heard), Heard::new());
            assert!(
                game.server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .server
                    .last_equipment
                    .is_none()
            );

            // Selecting hotbar slot 1, which holds a sword, moves it into the main hand.
            let held = record(game);
            held.common.inventory[1] = Some(sword.clone());
            held.common.selected = 1;
            game.tick_guests(lp);
            assert_eq!(
                take(heard),
                player(EquipmentSlot::MainHand, None, api(&sword))
            );

            // Back to the empty slot 0, then a stone picked up into it.
            record(game).common.selected = 0;
            game.tick_guests(lp);
            assert_eq!(
                take(heard),
                player(EquipmentSlot::MainHand, api(&sword), None)
            );
            assert!(
                game.server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .server
                    .last_equipment
                    .is_none()
            );

            record(game).common.inventory[0] = Some(stone.clone());
            game.tick_guests(lp);
            assert_eq!(
                take(heard),
                player(EquipmentSlot::MainHand, None, api(&stone))
            );

            // A helmet put on from the inventory screen (`armor` runs head to feet).
            record(game).common.armor[0] = Some(helmet.clone());
            game.tick_guests(lp);
            assert_eq!(take(heard), player(EquipmentSlot::Head, None, api(&helmet)));

            // Body and saddle slots follow vanilla `PlayerEquipment` / `EquipmentSlot.VALUES`.
            let worn = record(game);
            worn.common.equipment[BODY] = Some(body.clone());
            worn.common.equipment[SADDLE] = Some(saddle.clone());
            game.tick_guests(lp);
            assert_eq!(
                take(heard),
                vec![
                    (
                        12,
                        Some("minecraft:player".into()),
                        EquipmentSlot::Body,
                        None,
                        api(&body)
                    ),
                    (
                        12,
                        Some("minecraft:player".into()),
                        EquipmentSlot::Saddle,
                        None,
                        api(&saddle)
                    ),
                ]
            );

            // A tick with no change tells nothing.
            game.tick_guests(lp);
            assert_eq!(take(heard), Heard::new());
        });
    });
}

#[test]
#[ignore = "daily"]
fn item_use_completion_reports_equipment_change_in_same_server_tick() {
    with_counter(true, |game, heard| {
        game.with_turn(|game, lp| {
            let apple = ItemStack::new("minecraft:golden_apple", 1);
            let held = record(game);
            held.common.inventory[0] = Some(apple.clone());
            held.common.selected = 0;
            game.tick_guests(lp);
            assert_eq!(
                take(heard),
                player(EquipmentSlot::MainHand, None, api(&apple))
            );

            let duration = game
                .as_player(lp, 12, |g, lp| {
                    assert!(g.start_using_item(lp));
                    lp.common.pl.use_duration
                })
                .unwrap();
            assert_eq!(duration, 32);

            for _ in 0..(duration - 1) {
                game.tick_guests(lp);
            }
            assert_eq!(take(heard), Heard::new());
            assert!(record(game).common.inventory[0].is_some());

            // On the final use tick, `tick_using` finishes consuming the apple and
            // `detect_guest_equipment_updates` reports the emptied MainHand in the
            // same server tick, before dropping the empty history box.
            game.tick_guests(lp);
            assert!(record(game).common.inventory[0].is_none());
            assert_eq!(
                take(heard),
                player(EquipmentSlot::MainHand, api(&apple), None)
            );
            assert!(
                game.server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .server
                    .last_equipment
                    .is_none()
            );

            game.tick_guests(lp);
            assert_eq!(take(heard), Heard::new());
        });
    });
}

#[test]
#[ignore = "daily"]
fn spectator_touching_unloaded_chunk_skips_equipment_change_hook() {
    with_counter(true, |game, heard| {
        game.with_turn(|game, lp| {
            let helmet = ItemStack::new("minecraft:iron_helmet", 1);
            lp.common.lv.world.chunks.clear();
            record(game).common.armor[0] = Some(helmet.clone());
            let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
            let mut body = game.server.players.get_mut(key).unwrap().body_parts();
            body.body.set_position([8.5, 64.0, 8.5]);
            game.server
                .players
                .get_mut(key)
                .unwrap()
                .mode_parts()
                .set_mode(sunrise_core::game_mode::GameMode::Spectator);

            // Spectator touching an unloaded chunk skips `ServerPlayer.doTick`'s
            // body (`super.tick()` -> `detectEquipmentUpdates`).
            game.tick_guests(lp);
            assert_eq!(take(heard), Heard::new());
            assert!(
                game.server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .server
                    .last_equipment
                    .is_none()
            );

            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.tick_guests(lp);
            assert_eq!(take(heard), player(EquipmentSlot::Head, None, api(&helmet)));
            assert!(
                game.server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .server
                    .last_equipment
                    .is_some()
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn players_advance_equipment_history_without_a_subscriber() {
    with_counter(false, |game, heard| {
        game.with_turn(|game, lp| {
            let worn = record(game);
            worn.common.inventory[1] = Some(ItemStack::new("minecraft:iron_sword", 1));
            worn.common.selected = 1;
            worn.common.armor[0] = Some(ItemStack::new("minecraft:iron_helmet", 1));
            game.tick_guests(lp);
            assert_eq!(take(heard), Heard::new());
            assert!(
                game.server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .server
                    .last_equipment
                    .is_some()
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn mobs_compare_equipment_by_borrow_and_retain_only_changed_slots() {
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(
        "cut_layout::game::player_equipment_change_tests::mobs_compare_equipment_by_borrow_and_retain_only_changed_slots",
        "SUNRISE_MOB_EQUIPMENT_HISTORY_CASE",
        &["toggle"],
    ) {
        return;
    }
    with_counter(true, |game, heard| {
        game.with_turn(|game, lp| {
            use sunrise_sim::mobs::armor;

            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            for (id, x) in [(41, 3.0), (42, 6.0)] {
                let mob = Mob::new(zombie.clone(), 0.0);
                let mut synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&mob, None);
                synced.set_no_ai(true);
                synced.set_no_gravity(true);
                let base = EntityBase::new(
                    EntityId::new(id).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, id as i32],
                    Vec3::new(x, 64.0, 5.0),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
            }

            // Naked mobs emit nothing and allocate no equipment history.
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(take(heard), Heard::new());
            assert!(!mob_at(lp, 41).extra.live.has_worn());
            assert!(!mob_at(lp, 42).extra.live.has_worn());
            let bare = armor::values(mob_at(lp, 42));

            // Equip mob 42 with a damaged enchanted chestplate (gear overlay on stored stack).
            let mut chest = ItemStack::new("minecraft:iron_chestplate", 1);
            chest.damage = 3;
            chest.set_crafting_enchantments(vec![(Arc::from("minecraft:protection"), 2)]);
            finalize::set_item_stack(mob_at_mut(lp, 42), CHEST, chest.clone());

            game.tick_creature_entities(lp).unwrap();
            assert_eq!(
                take(heard),
                vec![(
                    42,
                    Some("minecraft:zombie".into()),
                    EquipmentSlot::Chest,
                    None,
                    api(&chest),
                )]
            );
            // Unchanged mob 41 still allocates no history; mob 42 retains only chest.
            assert!(!mob_at(lp, 41).extra.live.has_worn());
            assert!(mob_at(lp, 42).extra.live.has_worn());
            let wearing_iron = armor::values(mob_at(lp, 42));
            assert!(wearing_iron.0 > bare.0);

            // An unchanged tick with overlaid gear reports nothing.
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(take(heard), Heard::new());

            // The same comparison still refreshes armor and advances history
            // when the subscriber is disabled. Enabling it does not replay that change.
            let diamond = ItemStack::new("minecraft:diamond_chestplate", 1);
            assert!(mod_api::__private::set_mod_enabled("counter", false));
            mob_at_mut(lp, 42).set_equipment_stack(CHEST, Some(diamond.clone()));
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(take(heard), Heard::new());
            assert!(armor::values(mob_at(lp, 42)).0 > wearing_iron.0);
            assert!(mod_api::__private::set_mod_enabled("counter", true));
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(take(heard), Heard::new());

            // A handle write applies armor immediately without consuming the
            // body's next notification; its previous value is the silent change.
            let mob = game.living(lp, game.entity(lp, 42).unwrap()).unwrap();
            assert!(game.living_set_equipment(lp, mob, EquipmentSlot::Chest, None));
            assert_eq!(armor::values(mob_at(lp, 42)), bare);
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(
                take(heard),
                vec![(
                    42,
                    Some("minecraft:zombie".into()),
                    EquipmentSlot::Chest,
                    api(&diamond),
                    None,
                )]
            );
            assert!(!mob_at(lp, 42).extra.live.has_worn());
        });
    });
}
