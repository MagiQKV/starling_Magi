use mod_api::{EntityId, EntityRef, Incarnation, LivingRef};
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::MOB;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::MOB_AGE;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::PIG;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::PLAYER;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::PLAYER_AGE;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::WOLF;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::add_mob;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::arrow;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::living;
use sunrise_gameplay::game::creatures::last_hurt_mob_tests::shoot;
use sunrise_gameplay_common::game::Dim;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::Damage;
use sunrise_sim::mobs::MobEvent;
use sunrise_sim::mobs::Who;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::projectiles::ProjectileKind;
use sunrise_sim::store::base::BaseFlags;
use sunrise_sim::store::key::EntityKey;
use {
    sunrise_gameplay::game::native_entity_refs::tests::bind_local_player,
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

#[test]
#[ignore = "daily"]
fn last_hurt_mob_follows_the_attacking_entity() {
    const CASE: &str = "SUNRISE_LAST_HURT_MOB_CASE";
    if run_fresh_cases(
        "cut_layout::game::server_side::creatures_server::last_hurt_mob_tests::last_hurt_mob_follows_the_attacking_entity",
        CASE,
        &[
            "arrow",
            "wind_charge",
            "melee",
            "spear_order",
            "other_level",
            "wolf",
        ],
    ) {
        return;
    }
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            game.options.dedicated = Some(Vec::new());
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            assert!(game.entity_ticking_area(lp)(1, 0));
            game.level_data.game_time = 6000;
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 80.0, 0.5)));
            bind_local_player(game, lp, PLAYER, 123);
            lp.common.pl.player.as_mut().unwrap().health.tick_count = PLAYER_AGE;
            add_mob(game, lp, PIG, "minecraft:pig", 4.0);
            let pig_key = entity_key(lp, PIG).unwrap();
            let player = living(game, lp, PLAYER);
            let pig = game.entity(lp, PIG).unwrap();
            assert_eq!(
                player
                    .entity()
                    .tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                Some(PLAYER_AGE)
            );
            assert_eq!(
                player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                living(game, lp, PIG).last_hurt_mob(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                ),
                None
            );

            match std::env::var(CASE).unwrap().as_str() {
                "arrow" => {
                    game.with_mob_turn(lp, pig_key, |t| {
                        t.base.flags.set(BaseFlags::INVULNERABLE, true)
                    })
                    .unwrap();
                    let health = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, pig_key)
                        .unwrap()
                        .health();
                    shoot(game, lp, Who::Player, arrow());
                    assert_eq!(
                        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, pig_key)
                            .unwrap()
                            .health(),
                        health,
                        "the pig refused damage"
                    );
                    assert_eq!(
                        player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((pig, PLAYER_AGE))
                    );
                    lp.common.pl.player.as_mut().unwrap().health.tick_count += 200;
                    game.tick_mob_effects(lp);
                    assert_eq!(
                        player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((pig, PLAYER_AGE)),
                        "no expiry"
                    );
                    game.with_mob_synced(lp, pig_key, |w| w.set_health(0.0))
                        .unwrap();
                    assert_eq!(
                        player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None,
                        "dead targets read as absent immediately"
                    );
                    game.tick_mob_effects(lp);
                    game.with_mob_synced(lp, pig_key, |w| w.set_health(health))
                        .unwrap();
                    assert_eq!(
                        player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None,
                        "the player's base tick cleared it"
                    );
                    let stale = LivingRef::new(EntityRef::new(
                        player.entity().epoch(),
                        EntityId::new(111).unwrap(),
                        Incarnation::ENTITY,
                    ));
                    assert_eq!(
                        stale.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None
                    );
                }
                "wind_charge" => {
                    add_mob(game, lp, MOB, "minecraft:breeze", 2.0);
                    let breeze_key = entity_key(lp, MOB).unwrap();
                    game.with_mob_turn(lp, breeze_key, |t| t.base.tick_count = MOB_AGE)
                        .unwrap();
                    game.with_mob_turn(lp, pig_key, |t| {
                        t.base.flags.set(BaseFlags::INVULNERABLE, true)
                    })
                    .unwrap();
                    let health = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, pig_key)
                        .unwrap()
                        .health();
                    shoot(game, lp, Who::Mob(MOB), ProjectileKind::BreezeWindCharge);
                    let breeze = living(game, lp, MOB);
                    assert_eq!(
                        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, pig_key)
                            .unwrap()
                            .health(),
                        health,
                        "the pig refused damage"
                    );
                    assert_eq!(
                        breeze.entity().tick_count(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some(MOB_AGE as i32)
                    );
                    assert_eq!(
                        breeze.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((pig, MOB_AGE as i32))
                    );
                    assert_eq!(
                        player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None,
                        "the shooter was the breeze"
                    );
                    game.with_mob_synced(lp, pig_key, |w| w.set_health(0.0))
                        .unwrap();
                    assert_eq!(
                        breeze.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None
                    );
                    game.tick_creature_entities(lp).unwrap();
                    let breeze = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, MOB).unwrap())
                        .unwrap();
                    assert_eq!(breeze.last_hurt_mob, None, "the mob's base tick cleared it");
                }
                "melee" => {
                    game.with_mob_turn(lp, pig_key, |t| {
                        t.base.flags.set(BaseFlags::INVULNERABLE, true)
                    })
                    .unwrap();
                    lp.pl.attack_ticks = 20;
                    game.attack_mob(lp, pig_key);
                    assert_eq!(
                        player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None,
                        "a refused hit cannot set it"
                    );
                    game.with_mob_turn(lp, pig_key, |t| {
                        t.base.flags.set(BaseFlags::INVULNERABLE, false)
                    })
                    .unwrap();
                    lp.pl.attack_ticks = 20;
                    game.attack_mob(lp, pig_key);
                    assert_eq!(
                        player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((pig, PLAYER_AGE))
                    );

                    add_mob(game, lp, MOB, "minecraft:zombie", 3.0);
                    let zombie_key = entity_key(lp, MOB).unwrap();
                    game.with_mob_turn(lp, zombie_key, |t| t.base.tick_count = MOB_AGE)
                        .unwrap();
                    let zombie = living(game, lp, MOB);
                    let swing = MobEvent::AttackMob {
                        target: PIG,
                        amount: 1.0,
                        source: Damage::mob(MOB, [3.0, 80.0, 0.5]),
                        remember_target: true,
                    };
                    game.with_mob_turn(lp, pig_key, |t| {
                        t.base.flags.set(BaseFlags::INVULNERABLE, true)
                    })
                    .unwrap();
                    game.handle_mob_events(lp, vec![swing.clone()]).unwrap();
                    assert_eq!(
                        zombie.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None
                    );
                    game.with_mob_turn(lp, pig_key, |t| {
                        t.base.flags.set(BaseFlags::INVULNERABLE, false)
                    })
                    .unwrap();
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(pig_key)
                        .unwrap()
                        .invulnerable = 0;
                    game.handle_mob_events(lp, vec![swing]).unwrap();
                    assert_eq!(
                        zombie.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((pig, MOB_AGE as i32))
                    );
                }
                "spear_order" => {
                    add_mob(game, lp, MOB, "minecraft:zombie", 3.0);
                    let zombie_key = entity_key(lp, MOB).unwrap();
                    game.with_mob_turn(lp, zombie_key, |t| t.base.tick_count = MOB_AGE)
                        .unwrap();
                    let zombie = living(game, lp, MOB);
                    let stab = |target, contact, attempted_damage, otherwise_affected| {
                        vec![MobEvent::StabMemory {
                            attacker: MOB,
                            target,
                            contact,
                            attempted_damage,
                            otherwise_affected,
                        }]
                    };
                    // The pig was the second contact; the player's row, the first contact, is
                    // delivered after it with that player's actions and must not overwrite it.
                    game.handle_mob_events(lp, stab(Who::Mob(PIG), 1, false, true))
                        .unwrap();
                    game.handle_mob_events(lp, stab(Who::Player, 0, false, true))
                        .unwrap();
                    assert_eq!(
                        zombie.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((pig, MOB_AGE as i32))
                    );
                    // A later contact whose only effect was a refused hurt writes nothing.
                    lp.pl.combat.0.hit_landed = false;
                    game.handle_mob_events(lp, stab(Who::Player, 2, true, false))
                        .unwrap();
                    assert_eq!(
                        zombie.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((pig, MOB_AGE as i32))
                    );
                    // A later contact that pushed the player is the last one.
                    game.handle_mob_events(lp, stab(Who::Player, 2, false, true))
                        .unwrap();
                    assert_eq!(
                        zombie.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((player.entity(), MOB_AGE as i32))
                    );
                }
                "other_level" => {
                    lp.pl.attack_ticks = 20;
                    game.attack_mob(lp, pig_key);
                    assert_eq!(
                        player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((pig, PLAYER_AGE))
                    );
                    game.set_root_dim(lp, Dim::Nether).unwrap();
                    game.tick_mob_effects(lp);
                    assert_eq!(
                        lp.common.pl.player.as_ref().unwrap().health.last_hurt_mob,
                        Some((PIG, PLAYER_AGE)),
                        "the pig is alive in the level the player left"
                    );
                    game.set_root_dim(lp, Dim::Overworld).unwrap();
                    assert_eq!(
                        player.last_hurt_mob(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some((pig, PLAYER_AGE))
                    );
                }
                "wolf" => {
                    add_mob(game, lp, WOLF, "minecraft:wolf", 1.5);
                    let owner = game.acting_uuid(lp);
                    let wolf_key = entity_key(lp, WOLF).unwrap();
                    game.with_mob_turn(lp, wolf_key, |t| {
                        sunrise_sim::mobs::tame::set_tame(t.mob, t.synced, true);
                        t.mob.extra.owner = Some(owner);
                        t.synced.set_no_ai(false);
                    })
                    .unwrap();
                    game.tick_creature_entities(lp).unwrap();
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get(entity_key(lp, WOLF).unwrap())
                            .unwrap()
                            .ai
                            .target
                            .is_none()
                    );
                    shoot(game, lp, Who::Player, arrow());
                    for _ in 0..2 {
                        game.tick_creature_entities(lp).unwrap();
                    }
                    let wolf = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, WOLF).unwrap())
                        .unwrap();
                    assert_eq!(wolf.ai.target, Some(Who::Mob(PIG)));
                }
                case => panic!("unexpected fixture case {case}"),
            }
        })
    });
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
