use sunrise_gameplay_common::game::creatures::MobEvent;
use sunrise_items::items::ItemStack;

#[test]
#[ignore = "daily"]
fn body_armor_guards_and_break_event_are_preserved() {
    use sunrise_core::equipment_slot::EquipmentSlot;
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };
    with_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game.res.mob_types().get("minecraft:horse").unwrap().clone();
            let mob = Mob::new(kind, 0.0);
            let base = EntityBase::new(
                mod_api::EntityId::new(21).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 21],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
            game.start_audio_capture();
            let sword = ItemStack::new("minecraft:diamond_sword", 1);
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .unwrap()
                .set_equipment_stack(EquipmentSlot::Body as usize, Some(sword.clone()));
            game.hurt_mob_armor(
                lp,
                21,
                4.0,
                &sunrise_sim::health::NO_ATTACK.player_source("minecraft:generic", 0),
            );
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .unwrap()
                    .item_by_slot(EquipmentSlot::Body),
                Some(sword)
            );
            let resistant = ItemStack::new("minecraft:netherite_chestplate", 1);
            assert!(
                !game
                    .stack_can_be_hurt_by(&resistant, "minecraft:lava")
                    .unwrap()
            );
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .unwrap()
                .set_equipment_stack(EquipmentSlot::Body as usize, Some(resistant.clone()));
            game.hurt_mob_armor(
                lp,
                21,
                4.0,
                &sunrise_sim::health::NO_ATTACK.player_source("minecraft:lava", 0),
            );
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .unwrap()
                    .item_by_slot(EquipmentSlot::Body),
                Some(resistant)
            );
            let source = mod_api::ItemDamageSource {
                damage_type: mod_api::Identifier::parse("minecraft:lava").unwrap(),
                direct: None,
                causing: None,
                position: None,
            };
            let mut vulnerable = ItemStack::new("minecraft:netherite_chestplate", 1);
            vulnerable.data_mut().set_other(
                "!minecraft:damage_resistant",
                Some(sunrise_core::nbt::Tag::compound(
                    [] as [(&str, sunrise_core::nbt::Tag); 0]
                )),
            );
            assert_eq!(
                game.item_resource_can_be_hurt_by(&vulnerable, &source),
                Some(true)
            );
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .unwrap()
                .set_equipment_stack(EquipmentSlot::Body as usize, Some(vulnerable));
            game.hurt_mob_armor(
                lp,
                21,
                4.0,
                &sunrise_sim::health::NO_ATTACK.player_source("minecraft:lava", 0),
            );
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .unwrap()
                    .item_by_slot(EquipmentSlot::Body)
                    .unwrap()
                    .damage,
                1
            );
            let mut resistant = ItemStack::new("minecraft:netherite_chestplate", 1);
            resistant.data_mut().set_other(
                "minecraft:damage_resistant",
                Some(sunrise_core::nbt::Tag::compound([(
                    "types",
                    sunrise_core::nbt::Tag::String("#minecraft:is_fire".into()),
                )])),
            );
            assert_eq!(
                game.item_resource_can_be_hurt_by(&resistant, &source),
                Some(false)
            );
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .unwrap()
                .set_equipment_stack(EquipmentSlot::Body as usize, Some(resistant));
            game.hurt_mob_armor(
                lp,
                21,
                4.0,
                &sunrise_sim::health::NO_ATTACK.player_source("minecraft:lava", 0),
            );
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .unwrap()
                    .item_by_slot(EquipmentSlot::Body)
                    .unwrap()
                    .damage,
                0
            );
            let mut armor = ItemStack::new("minecraft:wolf_armor", 1);
            armor.damage = game.items().get(&armor.item).unwrap().max_damage - 1;
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .unwrap()
                .set_equipment_stack(EquipmentSlot::Body as usize, Some(armor));
            game.hurt_mob_armor(
                lp,
                21,
                4.0,
                &sunrise_sim::health::NO_ATTACK.player_source("minecraft:generic", 0),
            );
            assert!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .unwrap()
                    .item_by_slot(EquipmentSlot::Body)
                    .is_none()
            );
            assert_eq!(
                lp.lv.lan_queues.entity_events.last().map(|event| event.1),
                Some(65)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn sun_protection_uses_mob_draw_and_broadcasts_break() {
    use sunrise_core::equipment_slot::EquipmentSlot;
    use sunrise_core::{geometry::Vec3, random::RandomSource};
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };
    with_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mob = Mob::new(kind, 0.0);
            let base = EntityBase::new(
                mod_api::EntityId::new(21).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 21],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
            let mut helmet = ItemStack::new("minecraft:diamond_helmet", 1);
            helmet.damage = game.items().get(&helmet.item).unwrap().max_damage - 1;
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .unwrap()
                .set_equipment_stack(EquipmentSlot::Head as usize, Some(helmet));
            game.start_audio_capture();
            while lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .unwrap()
                .random
                .clone()
                .next_int_bound(2)
                != Ok(1)
            {
                let _ = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .unwrap()
                    .random
                    .next_int_bound(2);
            }
            game.wear_sun_protection(lp, 21);
            assert!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .unwrap()
                    .item_by_slot(EquipmentSlot::Head)
                    .is_none()
            );
            assert_eq!(
                lp.lv.lan_queues.entity_events.last().map(|event| event.1),
                Some(49)
            );
        });
    });
}
use mod_api::EquipmentSlot;
use std::sync::{Arc, Mutex};
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use {
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
    sunrise_gameplay_common::game::answered_wear, sunrise_gameplay_common::game::durability_damage,
};

/// The live entity `id` names in this level.
fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn entry(slot: EquipmentSlot, new_damage: f32) -> mod_api::ArmorHurt {
    mod_api::ArmorHurt {
        slot,
        stack: mod_api::ItemStack::new(
            mod_api::__private::item_key("minecraft:diamond_helmet").unwrap(),
            1,
        )
        .unwrap(),
        damage: 2.0,
        new_damage,
    }
}

/// A mod that clears the entries, or removes one, leaves vanilla's wear (no panic).
#[test]
fn a_cleared_armor_hurt_entry_keeps_vanilla_wear() {
    mod_platform::testing::with_mods(Vec::<mod_api::ModEntry>::new().into(), || {
        mod_api::__private::resolve_items(["minecraft:diamond_helmet"]).unwrap();
        assert_eq!(answered_wear(&[], EquipmentSlot::Body, 3), 3);
        let entries = [entry(EquipmentSlot::Head, 5.0)];
        assert_eq!(answered_wear(&entries, EquipmentSlot::Chest, 2), 2);
        assert_eq!(answered_wear(&entries, EquipmentSlot::Head, 2), 5);
        assert_eq!(
            answered_wear(&[entry(EquipmentSlot::Head, -1.0)], EquipmentSlot::Head, 2),
            0
        );
    });
}

/// `(int) Math.max(1.0F, damage / 4.0F)`.
#[test]
fn durability_damage_is_vanillas() {
    assert_eq!(durability_damage(0.5) as u32, 1);
    assert_eq!(durability_damage(8.0) as u32, 2);
    assert_eq!(durability_damage(11.9) as u32, 2);
}

/// `LivingRef::hurt_armor`: a mob's named pieces wear as `doHurtEquipment` wears them.
#[test]
#[ignore = "daily"]
fn a_mobs_named_armor_slots_wear_from_a_hit() {
    use sunrise_gameplay::game::native_entity_refs::tests::with_resident_game;
    let heard = Arc::new(Mutex::new(Heard::default()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "armor_probe",
        Box::new(ArmorProbe(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                use sunrise_core::geometry::Vec3;
                use sunrise_sim::mobs::Mob;
                use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
                let kind = game.res.mob_types().get("minecraft:zombie").unwrap();
                let mob = Mob::new(kind.clone(), 0.0);
                let base = EntityBase::new(
                    mod_api::EntityId::new(21).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 21],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let key =
                    game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
                let living = game.living(lp, game.entity(lp, 21).unwrap()).unwrap();
                let max = |game: &sunrise_gameplay::game::ServerGame<'_>, item: &str| {
                    game.items()
                        .get(&ItemStack::new(item, 1).item)
                        .unwrap()
                        .max_damage
                };
                let mut boots = ItemStack::new("minecraft:diamond_boots", 1);
                boots.damage = max(game, "minecraft:diamond_boots") - 1;
                let worn = [
                    (
                        EquipmentSlot::Head,
                        ItemStack::new("minecraft:iron_helmet", 1),
                    ),
                    (
                        EquipmentSlot::Chest,
                        ItemStack::new("minecraft:netherite_chestplate", 1),
                    ),
                    (
                        EquipmentSlot::Legs,
                        ItemStack::new("minecraft:iron_leggings", 1),
                    ),
                    (EquipmentSlot::Feet, boots),
                    (
                        EquipmentSlot::MainHand,
                        ItemStack::new("minecraft:diamond_sword", 1),
                    ),
                ];
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                for (slot, stack) in &worn {
                    mob.set_equipment_stack(*slot as usize, Some(stack.clone()));
                }
                game.start_audio_capture();
                let slots = worn.each_ref().map(|(slot, _)| *slot);
                let hit = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                           lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                           damage_type: &str,
                           damage: f32| {
                    living.hurt_armor(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        damage_type,
                        damage,
                        &slots,
                    )
                };
                let wear = |lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                    let mob = lp.common.lv.bodies.mobs.get(key).unwrap();
                    slots.map(|slot| mob.item_by_slot(slot).map(|stack| stack.damage))
                };
                let fresh = wear(lp);
                let boots_damage = fresh[3];

                assert!(!hit(game, lp, "minecraft:no_such_type", 10.0));
                assert!(hit(game, lp, "minecraft:generic", 10.0));
                assert!(hit(game, lp, "minecraft:mob_attack", 0.0));
                assert_eq!(wear(lp), fresh);
                assert!(heard.lock().unwrap().calls.is_empty());

                heard.lock().unwrap().cancel = true;
                assert!(hit(game, lp, "minecraft:mob_attack", 10.0));
                assert_eq!(wear(lp), fresh);
                heard.lock().unwrap().cancel = false;
                // A sword is not `equippable`, so it is never offered to the hook.
                assert_eq!(
                    heard.lock().unwrap().calls.pop().unwrap(),
                    (
                        None,
                        "minecraft:zombie".to_owned(),
                        "minecraft:mob_attack".to_owned(),
                        vec![
                            (EquipmentSlot::Head, 2.5),
                            (EquipmentSlot::Chest, 2.5),
                            (EquipmentSlot::Legs, 2.5),
                            (EquipmentSlot::Feet, 2.5),
                        ]
                    )
                );

                // Netherite resists fire; the other pieces wear max(1, 1 / 4).
                assert!(hit(game, lp, "minecraft:lava", 1.0));
                assert_eq!(wear(lp), [Some(1), Some(0), Some(1), None, Some(0)]);
                assert_eq!(
                    lp.lv.lan_queues.entity_events.last().map(|event| event.1),
                    Some(52),
                    "the boots at their last point broke (was {boots_damage:?})"
                );

                assert!(hit(game, lp, "minecraft:mob_attack", 10.0));
                assert_eq!(wear(lp), [Some(3), Some(2), Some(3), None, Some(0)]);

                heard.lock().unwrap().new_damage = Some(5.0);
                assert!(hit(game, lp, "minecraft:mob_attack", 10.0));
                assert_eq!(wear(lp), [Some(8), Some(7), Some(8), None, Some(0)]);
            });
        });
    });
}

/// A zombie in iron boots at their last point and an iron helmet, in a resident game.
fn with_armored_zombie(
    heard: &Arc<Mutex<Heard>>,
    test: impl FnOnce(
        &mut sunrise_gameplay::game::ServerGame<'_>,
        &mut sunrise_gameplay::game::server_side::ServerTurn,
        sunrise_sim::store::key::EntityKey,
        mod_api::LivingRef,
    ),
) {
    use sunrise_gameplay::game::native_entity_refs::tests::with_resident_game;
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "armor_probe",
        Box::new(ArmorProbe(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                use sunrise_core::geometry::Vec3;
                use sunrise_sim::mobs::Mob;
                use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
                let kind = game.res.mob_types().get("minecraft:zombie").unwrap();
                let mob = Mob::new(kind.clone(), 0.0);
                let base = EntityBase::new(
                    mod_api::EntityId::new(21).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 21],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let key =
                    game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
                let living = game.living(lp, game.entity(lp, 21).unwrap()).unwrap();
                let mut boots = ItemStack::new("minecraft:iron_boots", 1);
                boots.damage = game.items().get(&boots.item).unwrap().max_damage - 1;
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                mob.set_equipment_stack(
                    EquipmentSlot::Head as usize,
                    Some(ItemStack::new("minecraft:iron_helmet", 1)),
                );
                mob.set_equipment_stack(EquipmentSlot::Feet as usize, Some(boots));
                game.start_audio_capture();
                test(game, lp, key, living);
            });
        });
    });
}

/// The wear of a zombie's helmet and boots, and how many entity events were queued.
fn helmet_boots_wear(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    key: sunrise_sim::store::key::EntityKey,
) -> ([Option<u32>; 2], usize) {
    let mob = lp.common.lv.bodies.mobs.get(key).unwrap();
    let damage = |slot| mob.item_by_slot(slot).map(|stack| stack.damage);
    (
        [damage(EquipmentSlot::Head), damage(EquipmentSlot::Feet)],
        lp.lv.lan_queues.entity_events.len(),
    )
}

/// Wear is irrevocable, so `hurt_armor` refuses inside a transaction instead of letting an abort
/// restore a piece that already broke in front of the clients.
#[test]
#[ignore = "daily"]
fn hurt_armor_refuses_inside_a_transaction() {
    use mod_api::HostTransaction as _;
    let heard = Arc::new(Mutex::new(Heard::default()));
    with_armored_zombie(&heard, |game, lp, key, living| {
        let slots = [EquipmentSlot::Head, EquipmentSlot::Feet];
        let before = helmet_boots_wear(lp, key);
        let mut at = sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
        let inside = at.transaction(|at, _| {
            let edited = living.set_equipment(at, EquipmentSlot::MainHand, None);
            assert_eq!(edited, Ok(true));
            let wore = living.hurt_armor(at, "minecraft:mob_attack", 10.0, &slots);
            Err::<bool, _>(wore)
        });
        assert!(matches!(
            inside,
            Err(mod_api::TransactionError::Aborted(false))
        ));
        assert_eq!(helmet_boots_wear(lp, key), before);
        let mut at = sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
        assert!(living.hurt_armor(&mut at, "minecraft:mob_attack", 10.0, &slots));
        let (wear, events) = helmet_boots_wear(lp, key);
        assert_eq!(
            wear,
            [Some(2), None],
            "outside it the helmet wears and the boots break"
        );
        assert!(events > before.1);
    });
}

/// Frames moved aside by `while_suspended` still hold undo images, so `hurt_armor` refuses then too.
#[test]
#[ignore = "daily"]
fn hurt_armor_refuses_while_transactions_are_suspended() {
    use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
    let heard = Arc::new(Mutex::new(Heard::default()));
    with_armored_zombie(&heard, |game, lp, key, living| {
        let slots = [EquipmentSlot::Head, EquipmentSlot::Feet];
        let before = helmet_boots_wear(lp, key);
        let wore = game.storage_scope(lp, |game, lp, _| {
            let wore = game.while_suspended(lp, |game, lp| {
                let mut at = sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                living.hurt_armor(&mut at, "minecraft:mob_attack", 10.0, &slots)
            });
            (wore, false)
        });
        assert!(!wore);
        assert_eq!(helmet_boots_wear(lp, key), before);
    });
}

/// A listener's own `hurt_armor` call on the hit being heard is refused, so it cannot recurse.
#[test]
#[ignore = "daily"]
fn hurt_armor_refuses_inside_an_armor_hurt_listener() {
    let heard = Arc::new(Mutex::new(Heard::default()));
    with_armored_zombie(&heard, |game, lp, key, living| {
        heard.lock().unwrap().reenter = Some(living);
        let slots = [EquipmentSlot::Head, EquipmentSlot::Feet];
        let mut at = sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
        assert!(living.hurt_armor(&mut at, "minecraft:mob_attack", 10.0, &slots));
        let heard = heard.lock().unwrap();
        assert_eq!(
            heard.reentered,
            [false],
            "the nested call is refused, not run again"
        );
        assert_eq!(heard.calls.len(), 1, "the hit is heard once");
        assert_eq!(helmet_boots_wear(lp, key).0, [Some(2), None]);
    });
}

/// What `armor_hurt` heard, and what it answers.
#[derive(Default)]
struct Heard {
    cancel: bool,
    new_damage: Option<f32>,
    /// A mob to wear again from inside the hook, and what each such call answered.
    reenter: Option<mod_api::LivingRef>,
    reentered: Vec<bool>,
    calls: Vec<(Option<u128>, String, String, Vec<(EquipmentSlot, f32)>)>,
}

struct ArmorProbe(Arc<Mutex<Heard>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for ArmorProbe {
    fn armor_hurt(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::ArmorHurtEvent<'_>,
    ) -> mod_api::Flow {
        let mut heard = self.0.lock().unwrap();
        heard.calls.push((
            event.player,
            event.kind.to_string(),
            event.source.damage_type.to_string(),
            event.entries.iter().map(|e| (e.slot, e.damage)).collect(),
        ));
        // Bounded so a missing guard shows as a failed assert, not a stack overflow.
        let reenter = heard.reenter.filter(|_| heard.calls.len() < 4);
        drop(heard);
        if let Some(living) = reenter {
            let slots = [EquipmentSlot::Head, EquipmentSlot::Feet];
            let answer = living.hurt_armor(host, "minecraft:mob_attack", 10.0, &slots);
            self.0.lock().unwrap().reentered.push(answer);
        }
        let heard = self.0.lock().unwrap();
        if let Some(new_damage) = heard.new_damage {
            for entry in event.entries.iter_mut() {
                entry.new_damage = new_damage;
            }
        }
        if heard.cancel {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
}

/// Without a canceled break the effects play; with no break applied the
/// `otherwise` events do (a canceled break plays no sound and the ravager jumps).
#[test]
#[ignore = "daily"]
fn a_break_effect_follows_only_an_applied_break() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let id = game
                .spawn_mob(
                    lp,
                    "minecraft:ravager",
                    [0.5, 70.0, 0.5],
                    false,
                    sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let jump =
                |_game: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, id).unwrap())
                        .unwrap()
                        .ai
                        .jumping
                };
            let ifbroke = || MobEvent::IfBroke {
                mob: id,
                effects: Vec::new(),
                otherwise: vec![MobEvent::Jump { mob: id }],
            };
            // No break of this mob in the batch: the otherwise events run.
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(entity_key(lp, id).unwrap())
                .unwrap()
                .ai
                .jumping = false;
            game.handle_mob_events(lp, vec![ifbroke()]).unwrap();
            assert!(jump(game, lp));
            // An applied break (no mod cancels): the effects run, the jump does not.
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(entity_key(lp, id).unwrap())
                .unwrap()
                .ai
                .jumping = false;
            game.handle_mob_events(
                lp,
                vec![
                    MobEvent::BreakBlock {
                        pos: [0, 200, 0],
                        drop: false,
                        by: Some(id),
                        breaker: None,
                    },
                    ifbroke(),
                ],
            )
            .unwrap();
            assert!(!jump(game, lp));
        });
    });
}

/// An enderman's pick-up is refused when the block is no longer the one decided on.
#[test]
#[ignore = "daily"]
fn an_enderman_does_not_take_a_changed_block() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let id = game
                .spawn_mob(
                    lp,
                    "minecraft:enderman",
                    [0.5, 70.0, 0.5],
                    false,
                    sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let dirt = game
                .pack
                .assets
                .registry
                .default_state("minecraft:dirt")
                .unwrap();
            let pos = [0, 64, 0];
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            lp.common.lv.world.set(0, 64, 0, dirt).unwrap();
            let key = entity_key(lp, id).unwrap();
            game.with_mob_synced(lp, key, |w| {
                w.species_mut().unwrap().set_carried(Some(
                    sunrise_sim::store::synced::types::SlotBlockState(stone.0 as i32),
                ))
            })
            .unwrap();
            game.handle_mob_events(
                lp,
                vec![MobEvent::TakeBlock {
                    mob: id,
                    pos,
                    state: stone,
                }],
            )
            .unwrap();
            assert_eq!(lp.common.lv.world.block(0, 64, 0), dirt);
            assert!(
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, id).unwrap())
                    .unwrap()
                    .species()
                    .and_then(|s| s.carried())
                    .flatten()
                    .is_none()
            );
        });
    });
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_components::NativeComponentsGameExt1 as _;
