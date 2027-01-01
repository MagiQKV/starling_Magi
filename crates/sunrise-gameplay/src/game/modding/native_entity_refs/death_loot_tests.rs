use crate::game::native_entity_refs::tests::{
    bind_local_player, run_fresh_cases, with_resident_game,
};
use crate::game::server_side::ride_transitions::RideCause;
use crate::game::{ServerGame, server_side::ServerTurn};
use mod_api::{
    DeathLootError, EntityId, EntityRef, Identifier, Incarnation, LivingRef, LootDamageSource,
};
use sunrise_core::{
    geometry::Vec3,
    random::{LegacyRandom, LevelRandom, RandomSource as _},
};
use sunrise_gameplay_common::game::{
    SideGame as _, commands_common::entity_id_of,
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    native_server::NativeServerGameExt1 as _,
};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    mobs::{Mob, MobSyncedWork, mob_synced_ref},
    motion::PlayerMotion,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    },
};

fn admit(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    mob: Mob,
    position: Vec3,
) -> EntityKey {
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        position,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

#[test]
#[ignore = "daily"]
fn rolls_live_death_context_without_dropping() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::rolls_live_death_context_without_dropping"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_ROLL_DEATH_LOOT_CHILD",
        &["entity_context"],
    ) {
        return;
    }
    with_resident_game(|game| {
        game.server.serving = Some(crate::game::server_side::integrated::Serving::fixture(0));
        game.with_turn(|game, lp| {
            let files: [(String, Vec<Vec<u8>>); 3] = [
                ("loot_table/test:death_preview".into(), vec![br#"{
                "type":"minecraft:entity","pools":[
                  {"rolls":1,"condition":{"type":"minecraft:entity_properties","entity":"this",
                      "predicate":{"minecraft:entity_type":"minecraft:pig"}},
                   "entries":[{"type":"minecraft:item","name":"minecraft:leather"}]},
                  {"rolls":1,"condition":{"type":"minecraft:killed_by_player"},
                   "entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]},
                  {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot",
                      "modifier":{"type":"minecraft:enchanted_count_increase","enchantment":"minecraft:looting","count":1}}]},
                  {"rolls":1,"condition":{"type":"minecraft:damage_source_properties","predicate":{
                      "tags":[{"id":"minecraft:mob_attack","expected":true}],"is_direct":false,
                      "source_entity":{"minecraft:entity_type":"minecraft:zombie"},
                      "direct_entity":{"minecraft:entity_type":"minecraft:zombie"}}},
                   "entries":[{"type":"minecraft:item","name":"minecraft:paper"}]},
                  {"rolls":0,"bonus_rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:gold_ingot"}]}
                ]}"#.to_vec()]),
                ("loot_table/test:seeded".into(), vec![br#"{
                "type":"minecraft:entity","random_sequence":"test:seeded","pools":[
                  {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond",
                      "modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":4}}}]}
                ]}"#.to_vec()]),
                ("loot_table/test:ridden".into(), vec![br#"{
                "type":"minecraft:entity","pools":[
                  {"rolls":1,"condition":{"type":"minecraft:entity_properties","entity":"this",
                      "predicate":{"minecraft:vehicle":{"minecraft:entity_type":"minecraft:zombie"}}},
                   "entries":[{"type":"minecraft:item","name":"minecraft:saddle"}]}
                ]}"#.to_vec()]),
            ];
            game.install_test_loot_overlay(&files).unwrap();
            let console_body = Box::new(PlayerMotion::new(game.motion, Vec3::ZERO));
            game.with_console_body(lp, console_body, |game, lp| {
                bind_local_player(game, lp, 11, 123);
                let credited = game.player(lp, 123).unwrap();
                let player_entity = game.entity(lp, 11).unwrap();
                assert!(game.living_set_attribute_base(
                    lp,
                    LivingRef::new(player_entity),
                    "minecraft:luck",
                    2.0
                ));

                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mut victim = Mob::new(pig, 0.0);
                victim.extra.death_loot_table = Some("test:death_preview".into());
                victim.extra.death_table_seed = 1;
                let health = MobSyncedWork::for_mob(&victim, None).health();
                let mut killer = Mob::new(zombie.clone(), 0.0);
                let mut sword = ItemStack::new("minecraft:iron_sword", 1);
                sword.enchant("minecraft:looting", 3);
                killer.set_equipment_stack(0, Some(sword));
                let victim_key = admit(game, lp, 12, victim, Vec3::new(8.0, 64.0, 8.0));
                admit(game, lp, 13, killer, Vec3::ZERO);
                admit(game, lp, 14, Mob::new(zombie, 0.0), Vec3::ZERO);
                game.server.next_entity = game.server.next_entity.max(14);
                let victim = game.entity(lp, 12).unwrap();
                let killer = game.entity(lp, 13).unwrap();
                let direct = game.entity(lp, 14).unwrap();
                let mob_attack = Identifier::parse("minecraft:mob_attack").unwrap();
                let source = LootDamageSource::new(&mob_attack, Some(killer), Some(direct));
                let seeded = Identifier::parse("test:seeded").unwrap();
                let mut roll = |table, source, credited| {
                    let stacks = victim
                        .roll_death_loot(&mut game.at(lp), table, source, credited)
                        .unwrap();
                    stacks
                        .iter()
                        .map(|stack| {
                            (
                                mod_api::__private::item_key_id(stack.item()).unwrap(),
                                stack.count(),
                            )
                        })
                        .collect::<Vec<_>>()
                };
                assert_eq!(
                    roll(None, source, None),
                    [
                        ("minecraft:leather", 1),
                        ("minecraft:iron_ingot", 4),
                        ("minecraft:paper", 1),
                    ]
                );
                assert_eq!(
                    roll(None, source, Some(credited)),
                    [
                        ("minecraft:leather", 1),
                        ("minecraft:emerald", 1),
                        ("minecraft:iron_ingot", 4),
                        ("minecraft:paper", 1),
                        ("minecraft:gold_ingot", 1),
                        ("minecraft:gold_ingot", 1),
                    ]
                );
                assert_eq!(
                    roll(None, LootDamageSource::new(&mob_attack, None, None), None),
                    [("minecraft:leather", 1), ("minecraft:iron_ingot", 1),]
                );
                assert_eq!(
                    roll(Some(&seeded), source, None),
                    [("minecraft:diamond", 3)]
                );
                assert_eq!(
                    roll(Some(&seeded), source, None),
                    [("minecraft:diamond", 3)]
                );
                // The victim's vehicle is read as at its death.
                let ridden = Identifier::parse("test:ridden").unwrap();
                let saddles = |game: &mut ServerGame<'_>, lp: &mut ServerTurn| {
                    victim
                        .roll_death_loot(&mut game.at(lp), Some(&ridden), source, None)
                        .unwrap()
                        .iter()
                        .map(|stack| mod_api::__private::item_key_id(stack.item()).unwrap())
                        .collect::<Vec<_>>()
                };
                assert!(saddles(game, lp).is_empty());
                assert!(game.mount_with_cause(lp, 12, 14, RideCause::Load));
                assert_eq!(saddles(game, lp), ["minecraft:saddle"]);
                assert!(game.entity_stop_riding(lp, victim));
                assert!(lp.common.lv.bodies.items.is_empty());
                assert!(lp.common.lv.bodies.orbs.is_empty());
                assert_eq!(
                    mob_synced_ref(&lp.common.lv.store, victim_key).unwrap().health(),
                    health
                );

                game.spawn_item(
                    lp,
                    ItemStack::new("minecraft:stick", 1),
                    [8.0, 64.0, 8.0],
                    [0.0; 3],
                    0,
                );
                let (item_key, _) = lp.common.lv.bodies.items.iter().next().unwrap();
                let item_id = entity_id_of(&lp.common.lv.store, item_key).unwrap();
                let item = game.entity(lp, item_id).unwrap();
                lp.common.lv.bodies.mobs.get_mut(victim_key).unwrap().extra.death_table_seed = 0;
                *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(741));
                let expected_next = lp.common.lv.world.random.get().clone().next_long();
                let unknown_type = Identifier::parse("test:no_damage_type").unwrap();
                let unknown_table = Identifier::parse("test:no_table").unwrap();
                let stale = EntityRef::new(
                    victim.epoch(),
                    EntityId::new(9999).unwrap(),
                    Incarnation::ENTITY,
                );
                assert_eq!(
                    stale.roll_death_loot(&mut game.at(lp), None, source, None),
                    Err(DeathLootError::StaleEntity)
                );
                assert_eq!(
                    item.roll_death_loot(&mut game.at(lp), None, source, None),
                    Err(DeathLootError::NotLiving)
                );
                assert_eq!(
                    victim.roll_death_loot(
                        &mut game.at(lp),
                        None,
                        LootDamageSource::new(&unknown_type, None, None),
                        None
                    ),
                    Err(DeathLootError::UnknownDamageType)
                );
                assert_eq!(
                    victim.roll_death_loot(
                        &mut game.at(lp),
                        Some(&unknown_table),
                        source,
                        None
                    ),
                    Err(DeathLootError::UnknownTable)
                );
                assert_eq!(lp.common.lv.world.random.get_mut().next_long(), expected_next);

                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                assert_eq!(
                    victim.roll_death_loot(&mut game.at(lp), None, source, None),
                    Err(DeathLootError::Unavailable)
                );
            })
        });
    });
}
