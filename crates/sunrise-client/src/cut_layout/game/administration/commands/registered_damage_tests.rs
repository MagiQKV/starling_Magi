#[cfg(test)]
use sunrise_entity_data::damage::test_generation;
#[cfg(test)]
use sunrise_game_data::tags::DamageTypeTag;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::combat_common::PlayerCredit;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_sim::mobs::Who;
#[cfg(test)]
use sunrise_sim::{
    health::{damage_type, source_damage_type},
    mobs::{Damage, DamageKind, NamedDamage, gear},
};
#[cfg(test)]
use sunrise_world::damage_source::Catalog;

use mod_api::EntityId;
use sunrise_sim::store::key::EntityKey;

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn set_credit(
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    credit: Option<PlayerCredit>,
) {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.ensure_living_mut(key).credit = credit;
}

fn has_credit(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> bool {
    entity_key(lp, id)
        .and_then(|key| lp.common.lv.bodies.living(key))
        .is_some_and(|cold| cold.credit.is_some())
}

fn newest_tnt_id(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> u32 {
    lp.common
        .lv
        .bodies
        .tnts
        .iter()
        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
        .max()
        .unwrap()
}

#[path = "registered_damage_tests/creaking_borrowed.rs"]
pub(crate) mod creaking_borrowed;

#[test]
fn formerly_aliased_types_keep_their_id_and_registry_tags() {
    let registry_backed = ["minecraft:indirect_magic", "minecraft:fly_into_wall"];
    let named: [(&'static str, &[DamageTypeTag]); 7] = [
        (
            "minecraft:dragon_breath",
            &[DamageTypeTag::BypassesArmor, DamageTypeTag::NoKnockback],
        ),
        (
            "minecraft:mob_projectile",
            &[
                DamageTypeTag::IsProjectile,
                DamageTypeTag::SulfurCubeWithBlockImmuneTo,
            ],
        ),
        (
            "minecraft:unattributed_fireball",
            &[DamageTypeTag::IsFire, DamageTypeTag::IsProjectile],
        ),
        (
            "minecraft:explosion",
            &[DamageTypeTag::IsExplosion, DamageTypeTag::NoKnockback],
        ),
        (
            "minecraft:player_explosion",
            &[DamageTypeTag::IsExplosion, DamageTypeTag::NoKnockback],
        ),
        (
            "minecraft:bad_respawn_point",
            &[DamageTypeTag::IsExplosion, DamageTypeTag::NoKnockback],
        ),
        (
            "minecraft:ender_pearl",
            &[
                DamageTypeTag::IsFall,
                DamageTypeTag::BypassesArmor,
                DamageTypeTag::NoKnockback,
            ],
        ),
    ];
    // The explosion and fireball types are built into the test generation; the others are registered on top.
    let built_in = [
        "minecraft:explosion",
        "minecraft:player_explosion",
        "minecraft:unattributed_fireball",
    ];
    let registered: Vec<_> = named
        .iter()
        .filter(|(id, _)| !built_in.contains(id))
        .copied()
        .collect();
    let damage_tags = test_generation(&registered);
    // Model only the tags relevant to these cases. The raw tag fixture and
    // expected flags are separate so an omitted or misread tag fails the test.
    let types: Vec<_> = named
        .iter()
        .map(|(id, _)| *id)
        .chain(registry_backed)
        .map(|id| {
            serde_json::json!({
                "id": id, "message_id": "test", "exhaustion": "00000000",
                "scaling": "never", "effects": "hurt", "death_message_type": "default"
            })
        })
        .collect();
    let tags = serde_json::json!({
        "minecraft:bypasses_armor": r#"{"values":["dragon_breath","ender_pearl","fly_into_wall","indirect_magic"]}"#,
        "minecraft:no_knockback": r#"{"values":["dragon_breath","explosion","player_explosion","bad_respawn_point","ender_pearl","fly_into_wall"]}"#,
        "minecraft:witch_resistant_to": r#"{"values":["indirect_magic"]}"#,
        "minecraft:is_projectile": r#"{"values":["mob_projectile","unattributed_fireball"]}"#,
        "minecraft:is_fire": r#"{"values":["unattributed_fireball"]}"#,
        "minecraft:is_explosion": r#"{"values":["explosion","player_explosion","bad_respawn_point"]}"#,
        "minecraft:is_fall": r#"{"values":["ender_pearl"]}"#,
        "minecraft:sulfur_cube_with_block_immune_to": r#"{"values":["mob_projectile"]}"#,
    });
    let types = serde_json::json!({"data_version": sunrise_world::DATA_VERSION, "types": types});
    let catalog = Catalog::from_json(&types, &tags).unwrap();

    for (id, expected_tags) in named {
        let kind = sunrise_gameplay::game::ServerGame::damage_kind(&catalog, id);
        assert_eq!(kind, DamageKind::Named(NamedDamage::new(id)));
        assert_eq!(damage_type(kind, false), id);
        assert_eq!(damage_type(kind, true), id);
        for tag in expected_tags {
            assert!(Damage::of(kind).has(*tag, &damage_tags), "{id} {tag:?}");
        }
    }
    let collision = Damage::of(sunrise_gameplay::game::ServerGame::damage_kind(
        &catalog,
        "minecraft:fly_into_wall",
    ));
    assert!(
        collision.has(DamageTypeTag::BypassesArmor, &damage_tags)
            && collision.has(DamageTypeTag::NoKnockback, &damage_tags)
    );
    assert!(!collision.has(DamageTypeTag::PanicCauses, &damage_tags));
    let magic = Damage::of(sunrise_gameplay::game::ServerGame::damage_kind(
        &catalog,
        "minecraft:indirect_magic",
    ));
    assert!(
        magic.has(DamageTypeTag::BypassesArmor, &damage_tags)
            && magic.has(DamageTypeTag::WitchResistantTo, &damage_tags)
    );
    assert!(!magic.has(DamageTypeTag::NoKnockback, &damage_tags));
}

#[test]
#[ignore = "daily"]
fn every_world_damage_type_round_trips_with_or_without_an_attacker() {
    with_game(|game| {
        let catalog = &game.health_resources.damage;
        for (_, definition) in catalog.entries() {
            let kind = sunrise_gameplay::game::ServerGame::damage_kind(catalog, &definition.name);
            assert_eq!(damage_type(kind, false), definition.name);
            assert_eq!(damage_type(kind, true), definition.name);
        }
    });
}

#[test]
#[ignore = "daily"]
fn damage_command_uses_the_worlds_fall_tags() {
    with_game(|game| {
        game.build_registries();
        game.with_turn(|game, lp| {
            game.as_console(lp, |game, lp| {
                for (id, ty, health) in [
                    (1, "minecraft:ender_pearl", 7.4),
                    (2, "minecraft:fly_into_wall", 5.0),
                ] {
                    assert!(game.run_command(
                        lp,
                        &format!("summon pig 0.5 64 0.5 {{UUID:[I;83,0,0,{id}],NoAI:1b}}")
                    ));
                    let pig_id = game.mob_by_uuid(lp, [83, 0, 0, id]).unwrap();
                    let pig = game.mob_object_mut(lp, pig_id).unwrap();
                    pig.extra.set_slot_id(
                        sunrise_core::equipment_slot::EquipmentSlot::Feet as usize,
                        Some("minecraft:leather_boots".into()),
                    );
                    gear::upgrade(pig, gear::FEET, "minecraft:feather_falling", 4);
                    assert!(game.run_command(
                        lp,
                        &format!("damage 00000053-0000-0000-0000-{id:012x} 5 {ty}")
                    ));
                    let pig = game.mob_object(lp, pig_id).unwrap();
                    assert_eq!(
                        sunrise_sim::mobs::mob_synced_ref(
                            &lp.common.lv.store,
                            entity_key(lp, pig_id).unwrap()
                        )
                        .unwrap()
                        .health(),
                        health,
                        "{ty}"
                    );
                    assert_eq!(source_damage_type(pig.last_damage.unwrap().0), ty);
                }
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn damage_command_keeps_explicit_explosion_with_an_attacker() {
    with_game(|game| {
        game.build_registries();
        game.with_turn(|game, lp| {
        game.as_console(lp, |game, lp| {
            assert!(game.run_command(lp, "summon pig 0.5 64 0.5 {UUID:[I;83,0,0,1],NoAI:1b}"));
            assert!(game.run_command(lp, "summon pig 2.5 64 0.5 {UUID:[I;83,0,0,2],NoAI:1b}"));
            assert!(game.run_command(
                lp,
                "damage 00000053-0000-0000-0000-000000000001 1 minecraft:explosion by 00000053-0000-0000-0000-000000000002"
            ));
            let first = game.mob_by_uuid(lp, [83, 0, 0, 1]).unwrap();
            let second = game.mob_by_uuid(lp, [83, 0, 0, 2]).unwrap();
            let hit = game.mob_object(lp, first).unwrap().last_damage.unwrap().0;
            assert_eq!(hit.attacker, Some(Who::Mob(second)));
            assert_eq!(source_damage_type(hit), "minecraft:explosion");
        });
        });
    });
}

#[test]
#[ignore = "daily"]
fn projectile_and_command_targets_classify_actual_direct_entity_families() {
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_sim::{
        health::{Attack, DirectEntity},
        mobs::{Damage, DamageKind, Who},
        projectiles::{Projectile, ProjectileKind},
    };

    with_game(|game| {
        game.with_turn(|game, lp| {
            setup_live_damage_world(game, lp);
            let spawn = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                         lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                         kind: ProjectileKind,
                         owner: Option<Who>,
                         n: i32| {
                spawn_test_projectile(game, lp, kind, Vec3::ZERO, owner, [87, 0, 0, n])
            };
            let large_id = spawn(
                game,
                lp,
                ProjectileKind::LargeFireball { power: 1 },
                Some(Who::Player),
                1,
            );
            let small_id = spawn(
                game,
                lp,
                ProjectileKind::SmallFireball,
                Some(Who::Player),
                2,
            );
            let arrow_id = spawn(
                game,
                lp,
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Some(Who::Player),
                3,
            );
            let snowball_id = spawn(game, lp, ProjectileKind::Snowball, Some(Who::Mob(5)), 4);
            let large = Projectile::new(
                ProjectileKind::LargeFireball { power: 1 },
                Vec3::ZERO,
                Some(Who::Player),
            );
            let small =
                Projectile::new(ProjectileKind::SmallFireball, Vec3::ZERO, Some(Who::Player));

            // Only LargeFireball is DirectEntity::LargeFireball; SmallFireball stays a plain Projectile.
            let mut large_attack = Attack {
                attacker: 7,
                ..Default::default()
            };
            sunrise_gameplay_common::game::CommonGame::set_projectile_source(
                &mut large_attack,
                large_id,
                &large,
            );
            let mut small_attack = Attack {
                attacker: 7,
                ..Default::default()
            };
            sunrise_gameplay_common::game::CommonGame::set_projectile_source(
                &mut small_attack,
                small_id,
                &small,
            );
            let fireball = Damage {
                kind: DamageKind::Fireball,
                attacker: Some(Who::Player),
                from: None,
                direct: None,
                direct_on_fire: false,
                attacker_species: None,
            };
            assert_eq!(large_attack.projectile_kind, DirectEntity::LargeFireball);
            assert!(large_attack.direct_is_large_fireball(&fireball));
            assert!(!large_attack.is_direct(&fireball));
            assert_eq!(small_attack.projectile_kind, DirectEntity::Projectile);
            assert!(!small_attack.direct_is_large_fireball(&fireball));
            assert!(small_attack.direct_entity(&fireball).is_projectile());
            assert!(!small_attack.is_direct(&fireball));

            // `/damage` target classification matches vanilla entity class families.
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Player),
                    &lp.common.lv
                ),
                DirectEntity::Living
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Mob(5)),
                    &lp.common.lv
                ),
                DirectEntity::Living
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Stand(6)),
                    &lp.common.lv
                ),
                DirectEntity::Living
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Dragon(7)),
                    &lp.common.lv
                ),
                DirectEntity::Living
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Projectile(large_id)),
                    &lp.common.lv
                ),
                DirectEntity::LargeFireball
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Projectile(small_id)),
                    &lp.common.lv
                ),
                DirectEntity::Projectile
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Projectile(arrow_id)),
                    &lp.common.lv
                ),
                DirectEntity::Arrow
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Projectile(snowball_id)),
                    &lp.common.lv
                ),
                DirectEntity::Projectile
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Trident(20)),
                    &lp.common.lv
                ),
                DirectEntity::Arrow
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Rocket(21)),
                    &lp.common.lv
                ),
                DirectEntity::Projectile
            );
            assert_eq!(
                sunrise_gameplay::game::ServerGame::target_direct_entity(
                    Some(Target::Hook(22)),
                    &lp.common.lv
                ),
                DirectEntity::Projectile
            );
            for other in [
                None,
                Some(Target::Tnt(30)),
                Some(Target::Item(31)),
                Some(Target::Cloud(32)),
                Some(Target::Fangs(33)),
                Some(Target::Boat(34)),
                Some(Target::Crystal(35)),
            ] {
                assert_eq!(
                    sunrise_gameplay::game::ServerGame::target_direct_entity(other, &lp.common.lv),
                    DirectEntity::Other,
                    "{other:?}"
                );
            }
        });
    });
}

use crate::game::server_side::commands_server::world_cmds::registered_damage_tests::{
    setup_live_damage_world, spawn_test_projectile,
};

#[test]
#[ignore = "daily"]
fn live_damage_and_blast_creaking_reactions_and_timed_player_credit() {
    run_live_damage_and_blast_creaking_reactions_and_timed_player_credit();
}

pub(crate) fn run_live_damage_and_blast_creaking_reactions_and_timed_player_credit() {
    use mod_api::{ExplosionInteraction, ExplosionSettings};
    use sunrise_core::{geometry::Vec3, position::BlockPos};
    use sunrise_sim::{mobs::creaking, projectiles::ProjectileKind};
    use {
        sunrise_gameplay_common::game::combat_common::PlayerCredit,
        sunrise_gameplay_common::game::commands_common::Target,
        sunrise_gameplay_common::game::side_ops::events::{
            TEST_POSTED_EVENT_ORDER, TEST_POSTED_EVENTS,
        },
    };

    if sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases(
        "cut_layout::game::server_side::commands::world_cmds::registered_damage_tests::live_damage_and_blast_creaking_reactions_and_timed_player_credit",
        "SUNRISE_CREAKING_LIVE_DAMAGE_CHILD",
        &["live-damage"],
    ) {
        return;
    }
    with_game(|game| {
        game.with_turn(|game, lp| {
        setup_live_damage_world(game, lp);
        assert!(game.run_command(lp, "forceload add 0 0"));
        assert!(game.run_command(lp, "time set 13000"));
        assert!(
            game.run_command(lp, "summon creaking 4.5 64 4.5 {UUID:[I;85,0,0,1],NoAI:1b,NoGravity:1b}")
        );
        let creaking_id = game.mob_by_uuid(lp, [85, 0, 0, 1]).unwrap();
        let start_health = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, creaking_id).unwrap()).unwrap().health();
        // Its protecting heart: awake between pale oak logs, naming this creaking.
        for command in [
            "setblock 8 63 8 minecraft:pale_oak_log[axis=y]",
            "setblock 8 64 8 minecraft:creaking_heart[axis=y,creaking_heart_state=awake]{creaking:[I;85,0,0,1]}",
            "setblock 8 65 8 minecraft:pale_oak_log[axis=y]",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
        creaking::set_transient(game.mob_object_mut(lp, creaking_id).unwrap(), [8, 64, 8]);
        // `CreakingHeartBlockEntity.creakingHurt` from its protector starts the 100-tick emitter.
        use sunrise_level::containers::BlockEntity::CreakingHeart;
        let heart_emitter = |lp: &sunrise_gameplay::game::server_side::ServerTurn| match lp.common.lv
            .world
            .block_entities
            .get(&(8, 64, 8))
        {
            Some(CreakingHeart(heart)) => heart.emitter,
            _ => panic!("the protecting heart is gone"),
        };
        let clear_emitter = |lp: &mut sunrise_gameplay::game::server_side::ServerTurn| match lp.common.lv
            .world
            .block_entities
            .get_mut(&(8, 64, 8))
        {
            Some(CreakingHeart(heart)) => heart.emitter = 0,
            _ => panic!("the protecting heart is gone"),
        };

        assert!(game.run_command(lp, "summon pig 6.5 64 4.5 {UUID:[I;85,0,0,2],NoAI:1b,NoGravity:1b}"));
        let arrow_id = spawn_test_projectile(
            game,
            lp, ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Vec3::new(5.5, 64.8, 4.5),
            None,
            [85, 0, 0, 3],
        );
        game.add_primed_tnt(lp, BlockPos::new(4, 64, 4), 0.0, 80, None, None);
        let unowned_tnt_id = newest_tnt_id(lp);

        assert!(
            game.run_command(lp, "summon wolf 6.5 64 5.5 {UUID:[I;85,0,0,5],NoAI:1b,NoGravity:1b}")
        );
        {
            let wolf_id = game.mob_by_uuid(lp, [85, 0, 0, 5]).unwrap();
            let wolf = game.mob_object_mut(lp, wolf_id).unwrap();
            wolf.extra.tame = true;
            wolf.extra.owner = game.common.level.player_uuid;
        }
        assert!(
            game.run_command(lp, "summon wolf 6.5 64 6.5 {UUID:[I;85,0,0,6],NoAI:1b,NoGravity:1b}")
        );
        {
            let wolf_id = game.mob_by_uuid(lp, [85, 0, 0, 6]).unwrap();
            let wolf = game.mob_object_mut(lp, wolf_id).unwrap();
            wolf.extra.tame = true;
            wolf.extra.owner = None;
        }

        let clear_anim = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
            let c = game.mob_object_mut(lp, creaking_id).unwrap();
            c.extra.ints[0] = 0;
        };
        let creaking_state = |game: &sunrise_gameplay::game::ServerGame<'_>, lp: &sunrise_gameplay::game::server_side::ServerTurn| {
            let c = game.mob_object(lp, creaking_id).unwrap();
            (sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, creaking_id).unwrap()).unwrap().health(), c.extra.ints[0], c.ai.last_hurt_by_player)
        };

        // Vary damage type with fixed direct living and projectile entities: valid reactions return true.
        for ty in [
            "minecraft:generic",
            "minecraft:magic",
            "minecraft:explosion",
        ] {
            for direct in [
                "00000055-0000-0000-0000-000000000002",
                "00000055-0000-0000-0000-000000000003",
            ] {
                clear_anim(game, lp);
                assert!(
                    game.run_command(lp, &format!(
                        "damage 00000055-0000-0000-0000-000000000001 4 {ty} by {direct}"
                    )),
                    "{ty} by {direct}"
                );
                assert_eq!(
                    creaking_state(game, lp),
                    (start_health, 8, 0),
                    "{ty} by {direct}"
                );
            }
        }

        // Vary entities with fixed mob_attack / mob_projectile: non-living/entityless hits return false.
        for ty in ["minecraft:mob_attack", "minecraft:mob_projectile"] {
            clear_anim(game, lp);
            assert!(
                !game.run_command(lp, &format!(
                    "damage 00000055-0000-0000-0000-000000000001 4 {ty}"
                )),
                "entityless {ty}"
            );
            assert_eq!(creaking_state(game, lp), (start_health, 0, 0));

            clear_anim(game, lp);
            assert!(
                !game.run_command(lp, &format!(
                    "damage 00000055-0000-0000-0000-000000000001 4 {ty} by 00000055-0000-0000-0000-000000000004"
                )),
                "tnt {ty}"
            );
            assert_eq!(creaking_state(game, lp), (start_health, 0, 0));
        }

        // A player hit posts ENTITY_ACTION before the heart reacts; `creakingHurt` places
        // and sounds the resin before the Creaking sways.
        assert_eq!(heart_emitter(lp), 0);
        TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
        game.start_audio_capture();
        clear_anim(game, lp);
        assert!(
            game.run_command(
                lp, "damage 00000055-0000-0000-0000-000000000001 2 minecraft:generic by @p"
            )
        );
        assert_eq!(creaking_state(game, lp), (start_health, 8, 100));
        assert_eq!(heart_emitter(lp), 100);
        assert_eq!(
            lp.lv.lan_queues.entity_events,
            [(creaking_id as i32, 66)]
        );
        let events = TEST_POSTED_EVENTS.with(|events| events.borrow_mut().take().unwrap());
        assert_eq!(
            events.first(),
            Some(&(
                "minecraft:entity_action",
                [4.5, 64.0, 4.5],
                Some(Who::Mob(creaking_id))
            ))
        );
        assert!(!events[1..].is_empty());
        assert!(
            events[1..]
                .iter()
                .all(|(event, _, source)| *event == "minecraft:block_place" && source.is_none())
        );
        let sounds = &game.server.pending_sounds;
        assert_eq!(
            sounds.last().unwrap().event,
            "minecraft:entity.creaking.sway"
        );
        assert!(
            sounds[..sounds.len() - 1]
                .iter()
                .all(|sound| sound.event == "minecraft:block.resin.place")
        );
        assert_eq!(sounds.len(), events.len());

        // Ownerless follow-up reacts while the timer is live and refuses once it expires.
        clear_anim(game, lp);
        assert!(
            game.run_command(lp, "damage 00000055-0000-0000-0000-000000000001 1 minecraft:generic")
        );
        assert_eq!(creaking_state(game, lp), (start_health, 8, 100));

        clear_anim(game, lp);
        game.mob_object_mut(lp, creaking_id).unwrap().ai.last_hurt_by_player = 0;
        set_credit(lp, creaking_id, None);
        assert!(
            !game.run_command(lp, "damage 00000055-0000-0000-0000-000000000001 1 minecraft:generic")
        );
        assert_eq!(creaking_state(game, lp), (start_health, 0, 0));

        // Tame wolf owned by a live player sets player credit; an ownerless tame wolf clears it.
        clear_anim(game, lp);
        assert!(game.run_command(
            lp, "damage 00000055-0000-0000-0000-000000000001 2 minecraft:generic by 00000055-0000-0000-0000-000000000005"
        ));
        assert_eq!(creaking_state(game, lp), (start_health, 8, 100));

        clear_anim(game, lp);
        assert!(game.run_command(
            lp, "damage 00000055-0000-0000-0000-000000000001 2 minecraft:generic by 00000055-0000-0000-0000-000000000006"
        ));
        assert_eq!(creaking_state(game, lp), (start_health, 8, 0));

        // Live blasts: unowned TNT does not trigger without player credit, triggers with live
        // remembered player credit, and player-lit TNT replaces stale offline player credit.
        clear_anim(game, lp);
        clear_emitter(lp);
        set_credit(lp, creaking_id, None);
        game.native_explode(
            lp, Some((unowned_tnt_id, Target::Tnt(unowned_tnt_id))),
            [4.5, 64.0, 4.5],
            3.0,
            false,
            ExplosionInteraction::None,
            ExplosionSettings::default(),
        )
        .unwrap();
        assert_eq!(creaking_state(game, lp), (start_health, 0, 0));
        assert_eq!(heart_emitter(lp), 0);

        assert!(
            game.run_command(
                lp, "damage 00000055-0000-0000-0000-000000000001 1 minecraft:generic by @p"
            )
        );
        clear_anim(game, lp);
        clear_emitter(lp);
        game.native_explode(
            lp, Some((unowned_tnt_id, Target::Tnt(unowned_tnt_id))),
            [4.5, 64.0, 4.5],
            3.0,
            false,
            ExplosionInteraction::None,
            ExplosionSettings::default(),
        )
        .unwrap();
        assert_eq!(creaking_state(game, lp), (start_health, 8, 100));
        assert_eq!(heart_emitter(lp), 100);

        clear_anim(game, lp);
        clear_emitter(lp);
        game.mob_object_mut(lp, creaking_id).unwrap().ai.last_hurt_by_player = 50;
        set_credit(lp, creaking_id, Some(PlayerCredit(777)));
        game.add_primed_tnt(lp, BlockPos::new(4, 64, 4), 0.0, 80, Some(Who::Player), None);
        let player_tnt_id = newest_tnt_id(lp);
        game.native_explode(
            lp, Some((player_tnt_id, Target::Tnt(player_tnt_id))),
            [4.5, 64.0, 4.5],
            3.0,
            false,
            ExplosionInteraction::None,
            ExplosionSettings::default(),
        )
        .unwrap();
        assert_eq!(creaking_state(game, lp), (start_health, 8, 100));
        assert_eq!(heart_emitter(lp), 100);

        // The arrow's impact sound follows the Creaking's reaction to the live collision.
        // The heart is already emitting; observe the impact and the next real mob tick.
        clear_anim(game, lp);
        lp.common.load_ticking_neighbourhood(0, 0);
        game.update_chunk_tickets(lp);
        assert!(game.entity_ticking_area(lp)(4, 4));
        assert!(entity_key(lp, arrow_id).is_some_and(|key| lp.common.lv.bodies.projectiles.contains(key)));
        game.entity(lp, arrow_id)
            .unwrap()
            .set_delta_movement(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                [-1.0, 0.0, 0.0],
            )
            .unwrap();
        game.server.pending_sounds.clear();
        lp.lv.lan_queues.entity_events.clear();
        TEST_POSTED_EVENT_ORDER.with(|order| *order.borrow_mut() = Some(Vec::new()));
        let reaction = |game: &sunrise_gameplay::game::ServerGame<'_>, lp: &sunrise_gameplay::game::server_side::ServerTurn| {
            let sounds = &game.server.pending_sounds;
            let is_hit_sound = |event: &str| {
                matches!(
                    event,
                    "minecraft:entity.creaking.sway" | "minecraft:entity.arrow.hit"
                )
            };
            let flashes = lp.lv.lan_queues.entity_events.as_slice();
            let is_flash = |event: &(i32, i8)| *event == (creaking_id as i32, 66);
            let action = TEST_POSTED_EVENT_ORDER.with(|order| {
                order
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .iter()
                    .filter(|(event, source, _, _)| {
                        *event == "minecraft:entity_action"
                            && *source == Some(Who::Mob(creaking_id))
                    })
                    .map(|(_, _, flash_cursor, sound_cursor)| {
                        [
                            flashes[..*flash_cursor]
                                .iter()
                                .filter(|e| is_flash(e))
                                .count(),
                            sounds[..*sound_cursor]
                                .iter()
                                .filter(|s| is_hit_sound(&s.event))
                                .count(),
                        ]
                    })
                    .collect::<Vec<_>>()
            });
            serde_json::json!({
                "action": action,
                "flashes": flashes.iter().filter(|e| is_flash(e)).count(),
                "sounds": sounds.iter().filter(|s| is_hit_sound(&s.event)).map(|s| &s.event).collect::<Vec<_>>(),
                "emitter": heart_emitter(lp),
                "animation": creaking_state(game, lp).1,
            })
        };
        game.tick_projectiles(lp).unwrap();
        let impact = reaction(game, lp);
        assert_eq!(
            impact,
            serde_json::json!({
                "action": [[1, 0]], "flashes": 1,
                "sounds": ["minecraft:entity.creaking.sway", "minecraft:entity.arrow.hit"],
                "emitter": 100, "animation": 8,
            })
        );
        let creaking_key = entity_key(lp, creaking_id).unwrap();
        game.with_mob_synced(lp, creaking_key, |w| w.set_no_ai(false));
        game.tick_creature_entities(lp).unwrap();
        let next_tick = reaction(game, lp);
        TEST_POSTED_EVENT_ORDER.with(|order| *order.borrow_mut() = None);
        let mut expected = impact.clone();
        expected["animation"] = 7.into();
        assert_eq!(
            next_tick, expected,
            "the mob tick must not replay the hurt reaction"
        );
        if let Some(path) = std::env::var_os("SUNRISE_CREAKING_HIT_ORDER_OUTPUT") {
            std::fs::write(path, serde_json::json!([impact, next_tick]).to_string()).unwrap();
        }
    })
    });
}

#[test]
#[ignore = "daily"]
fn live_damage_and_blast_ghast_reflected_fireball() {
    use mod_api::{ExplosionInteraction, ExplosionSettings};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_sim::projectiles::ProjectileKind;

    with_game(|game| {
        game.with_turn(|game, lp| {
        setup_live_damage_world(game, lp);
        assert!(
            game.run_command(lp, "summon pig 10.5 64 4.5 {UUID:[I;86,0,0,1],NoAI:1b,NoGravity:1b}")
        );
        let pig_id = game.mob_by_uuid(lp, [86, 0, 0, 1]).unwrap();
        let player_large_id = spawn_test_projectile(
            game,
            lp, ProjectileKind::LargeFireball { power: 1 },
            Vec3::new(4.5, 64.0, 4.5),
            Some(Who::Player),
            [86, 0, 0, 2],
        );
        let _small_id = spawn_test_projectile(
            game,
            lp, ProjectileKind::SmallFireball,
            Vec3::new(4.5, 64.0, 4.5),
            Some(Who::Player),
            [86, 0, 0, 3],
        );
        let _pig_large_id = spawn_test_projectile(
            game,
            lp, ProjectileKind::LargeFireball { power: 1 },
            Vec3::new(4.5, 64.0, 4.5),
            Some(Who::Mob(pig_id)),
            [86, 0, 0, 4],
        );

        let spawn_ghast = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                           n: u32,
                           health: f32|
         -> (u32, String) {
            assert!(game.run_command(lp, &format!(
                "summon ghast 4.5 64 4.5 {{UUID:[I;86,0,0,{n}],NoAI:1b,NoGravity:1b}}"
            )));
            let id = game.mob_by_uuid(lp, [86, 0, 0, n as i32]).unwrap();
            let key = entity_key(lp, id).unwrap();
            game.with_mob_synced(lp, key, |w| w.set_health(health));
            (id, format!("00000056-0000-0000-0000-{n:012x}"))
        };

        // Vary damage type with fixed reflected LargeFireball from @p: every type deals 1000.
        for (i, ty) in [
            "minecraft:fireball",
            "minecraft:unattributed_fireball",
            "minecraft:in_fire",
            "minecraft:generic",
        ]
        .into_iter()
        .enumerate()
        {
            let (id, uuid) = spawn_ghast(game, lp, 10 + i as u32, 10.0);
            assert!(
                game.run_command(lp, &format!(
                    "damage {uuid} 1 {ty} by 00000056-0000-0000-0000-000000000002 from @p"
                )),
                "{ty}"
            );
            assert_eq!(sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, id).unwrap()).unwrap().health(), 0.0, "{ty}");
        }

        // Reflected LargeFireball still returns true under Fire Resistance and on hurt cooldown.
        let (resist_id, resist_uuid) = spawn_ghast(game, lp, 20, 10.0);
        let resist_key = entity_key(lp, resist_id).unwrap();
        game.with_mob_turn(lp, resist_key, |t| t.mob.add_effect(t.synced, "minecraft:fire_resistance", -1, 0));
        assert!(game.run_command(lp, &format!(
            "damage {resist_uuid} 1 minecraft:fireball by 00000056-0000-0000-0000-000000000002 from @p"
        )));
        assert_eq!(sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, resist_id).unwrap()).unwrap().health(), 10.0);

        let (cool_id, cool_uuid) = spawn_ghast(game, lp, 21, 2000.0);
        assert!(game.run_command(lp, &format!(
            "damage {cool_uuid} 1 minecraft:generic by 00000056-0000-0000-0000-000000000002 from @p"
        )));
        assert_eq!(sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, cool_id).unwrap()).unwrap().health(), 1000.0);
        assert!(game.run_command(lp, &format!(
            "damage {cool_uuid} 1 minecraft:generic by 00000056-0000-0000-0000-000000000002 from @p"
        )));
        assert_eq!(sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, cool_id).unwrap()).unwrap().health(), 1000.0);

        // Vary entities with fixed minecraft:fireball: SmallFireball, direct player, and non-player
        // LargeFireball are all refused by fire immunity.
        let (immune_id, immune_uuid) = spawn_ghast(game, lp, 22, 10.0);
        for args in [
            "by 00000056-0000-0000-0000-000000000003 from @p",
            "by @p",
            "by 00000056-0000-0000-0000-000000000004 from 00000056-0000-0000-0000-000000000001",
        ] {
            assert!(
                !game.run_command(lp, &format!("damage {immune_uuid} 1 minecraft:fireball {args}")),
                "{args}"
            );
            assert_eq!(sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, immune_id).unwrap()).unwrap().health(), 10.0, "{args}");
        }

        // Live blasts: a player-owned LargeFireball blast deals 1000 damage to a Ghast, while a
        // mob-owned LargeFireball blast deals ordinary explosion damage.
        let (blast_player_id, _) = spawn_ghast(game, lp, 30, 500.0);
        game.native_explode(
            lp, Some((player_large_id, Target::Projectile(player_large_id))),
            [4.5, 64.0, 4.5],
            3.0,
            false,
            ExplosionInteraction::None,
            ExplosionSettings::default(),
        )
        .unwrap();
        assert_eq!(sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, blast_player_id).unwrap()).unwrap().health(), 0.0);

        // Spawn a fresh pig-owned fireball because the player's blast claimed the original.
        let pig_large_after = spawn_test_projectile(
            game,
            lp, ProjectileKind::LargeFireball { power: 1 },
            Vec3::new(4.5, 64.0, 4.5),
            Some(Who::Mob(pig_id)),
            [86, 0, 0, 5],
        );
        let (blast_mob_id, _) = spawn_ghast(game, lp, 31, 500.0);
        game.native_explode(
            lp, Some((pig_large_after, Target::Projectile(pig_large_after))),
            [4.5, 64.0, 4.5],
            3.0,
            false,
            ExplosionInteraction::None,
            ExplosionSettings::default(),
        )
        .unwrap();
        // At the centre (distance 0, exposure 1) a radius-3 blast deals (1 + 1) / 2 * 7 * 6 + 1.
        assert_eq!(sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, blast_mob_id).unwrap()).unwrap().health(), 457.0);
    });
    });
}

#[cfg(test)]
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
