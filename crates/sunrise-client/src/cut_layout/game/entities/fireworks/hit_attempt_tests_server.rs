use mod_api::EntityId;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_command::args::GameMode;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::fireworks::Rocket;
use sunrise_gameplay_common::game::fireworks::hit_attempt_tests::Probe;
use sunrise_items::firework::FireworkExplosion;
use sunrise_sim::mobs::Who;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};
use sunrise_sim::{
    motion::PlayerMotion,
    projectiles::{Hit, Projectile, ProjectileKind, ThrownType},
};
use {
    sunrise_gameplay::game::native_entity_refs::tests::bind_local_player,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

pub(crate) fn fresh_player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    mode: GameMode,
) {
    lp.common
        .pl
        .player
        .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
    bind_local_player(game, lp, 7, 7);
    game.server.players.forged_actor().name = Some("attempts".into());
    lp.pl.permission = 4;
    game.set_game_mode(lp, GameMode::Survival);
    game.set_game_mode(lp, mode);
    game.remove_player_effects(lp, None);
}

fn admit_shot(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    shot: &Projectile,
    at: Vec3,
) -> EntityKey {
    let kind = shot.kind.type_key();
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    let bounds = shot.bounds_at(at);
    let held = shot.clone();
    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.projectiles.insert(key, held);
        },
    )
    .unwrap()
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

#[test]
#[ignore = "daily"]
fn remaining_hit_callers_observe_refusals_and_zero_damage() {
    let count = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "remaining_attempts",
        Box::new(Probe(count.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let check = |expected, case| {
                    assert_eq!(count.swap(0, Ordering::Relaxed), expected, "{case}")
                };
                let mut next_id = 910;
                for mode in [GameMode::Creative, GameMode::Survival] {
                    fresh_player(game, lp, mode);
                    let skull = Projectile::new(
                        ProjectileKind::WitherSkull { dangerous: false },
                        Vec3::ZERO,
                        None,
                    );
                    let skull_key = admit_shot(game, lp, next_id, &skull, Vec3::ZERO);
                    next_id += 1;
                    game.projectile_hit(
                        lp,
                        skull_key,
                        &skull,
                        Hit::Entity {
                            who: Who::Player,
                            at: Vec3::ZERO,
                        },
                    )
                    .unwrap();
                    check(2, "skull impact and its separate explosion each ask once");
                    let health = lp.common.pl.player.as_ref().unwrap().health.health();
                    if mode == GameMode::Creative {
                        assert_eq!(health, 20.0);
                    } else {
                        assert!(health < 20.0);
                    }
                }
                for (mode, attached, dead, loaded, expected) in [
                    (GameMode::Creative, true, false, true, 1),
                    (GameMode::Spectator, true, false, true, 1),
                    (GameMode::Survival, true, true, true, 1),
                    (GameMode::Creative, false, false, true, 1),
                    (GameMode::Spectator, false, false, true, 0),
                    (GameMode::Survival, false, true, true, 1),
                    (GameMode::Survival, false, false, false, 1),
                    (GameMode::Survival, false, false, true, 1),
                ] {
                    fresh_player(game, lp, mode);
                    if dead {
                        lp.common
                            .pl
                            .player
                            .as_mut()
                            .unwrap()
                            .set_health(0.0, false)
                            .unwrap();
                    }
                    lp.common.pl.player.as_mut().unwrap().client_loaded = loaded;
                    let mut rocket = Rocket::remote(Vec3::ZERO);
                    rocket.attached = attached;
                    std::sync::Arc::make_mut(&mut rocket.explosions)
                        .push(FireworkExplosion::default());
                    game.explode_rocket(lp, (900, Vec3::ZERO), &rocket);
                    check(
                        expected,
                        "rocket explosion: attached target versus spectator-filtered splash query",
                    );
                    let health = lp.common.pl.player.as_ref().unwrap().health.health();
                    assert_eq!(
                        health,
                        if dead {
                            0.0
                        } else if mode == GameMode::Survival && loaded {
                            13.0
                        } else {
                            20.0
                        }
                    );
                }
                fresh_player(game, lp, GameMode::Spectator);
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let corpse = sunrise_sim::mobs::Mob::new(kind, 0.0);
                let mut corpse_synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&corpse, None);
                corpse_synced.set_health(0.0);
                let base = EntityBase::new(
                    EntityId::new(903).unwrap(),
                    corpse.kind.type_key,
                    [0, 0, 0, 903],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob_with_synced(lp, base, ColdBase::new(), corpse, &corpse_synced);
                let mut rocket = Rocket::remote(Vec3::ZERO);
                std::sync::Arc::make_mut(&mut rocket.explosions).push(FireworkExplosion::default());
                game.explode_rocket(lp, (902, Vec3::ZERO), &rocket);
                check(
                    1,
                    "resident dead mob is included in the rocket splash query",
                );
                assert_eq!(
                    sunrise_sim::mobs::mob_synced_ref(
                        &lp.common.lv.store,
                        entity_key(lp, 903).unwrap()
                    )
                    .unwrap()
                    .health(),
                    0.0
                );
                lp.common.lv.bodies.mobs = Default::default();

                fresh_player(game, lp, GameMode::Spectator);
                game.build_registries();
                game.set_allow_commands(true);
                game.server.chat_capture = Some(Vec::new());
                assert!(!game.run_command(
                    lp,
                    "damage 00000000-0000-0000-0000-000000000007 4 minecraft:generic"
                ));
                let feedback = game.server.chat_capture.take().unwrap();
                assert_eq!(
                    count.swap(0, Ordering::Relaxed),
                    1,
                    "spectator damage command asks before its error: {feedback:?}"
                );
                assert_eq!(lp.common.pl.player.as_ref().unwrap().health.health(), 20.0);

                static ZERO: ThrownType = ThrownType {
                    id: "remaining:zero",
                    item: "minecraft:snowball",
                    damage: 0.0,
                    slot: 0,
                    key: mod_api::__private::entity_types::MARKER,
                };
                for mode in [GameMode::Survival, GameMode::Creative] {
                    for kind in [
                        ProjectileKind::Snowball,
                        ProjectileKind::Egg,
                        ProjectileKind::EnderPearl,
                        ProjectileKind::Thrown(&ZERO),
                    ] {
                        fresh_player(game, lp, mode);
                        let shot = Projectile::new(kind, Vec3::ZERO, None);
                        let shot_key = admit_shot(game, lp, next_id, &shot, Vec3::ZERO);
                        next_id += 1;
                        game.projectile_hit(
                            lp,
                            shot_key,
                            &shot,
                            Hit::Entity {
                                who: Who::Player,
                                at: Vec3::ZERO,
                            },
                        )
                        .unwrap();
                        check(
                            1,
                            "zero-damage projectile still enters the player predicate",
                        );
                        assert_eq!(lp.common.pl.player.as_ref().unwrap().health.health(), 20.0);
                    }
                }
                fresh_player(game, lp, GameMode::Survival);
                assert!(
                    game.native_acting_player(lp).is_some(),
                    "fixture pearl owner has a live handle"
                );
                let mut pearl = Projectile::new(
                    ProjectileKind::EnderPearl,
                    Vec3::new(2.0, 1.0, 0.0),
                    Some(Who::Player),
                );
                pearl.previous = Vec3::new(2.0, 1.0, 0.0);
                let pearl_key = admit_shot(game, lp, next_id, &pearl, Vec3::new(2.0, 1.0, 0.0));
                game.projectile_hit(
                    lp,
                    pearl_key,
                    &pearl,
                    Hit::Entity {
                        who: Who::Player,
                        at: Vec3::ZERO,
                    },
                )
                .unwrap();
                check(
                    2,
                    "zero collision and listener-zeroed teleport fall damage are separate attempts",
                );
                assert_eq!(lp.common.pl.player.as_ref().unwrap().health.health(), 20.0);
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().position,
                    pearl.previous
                );

                // A blast's entity query includes resident dead and not-yet-loaded
                // network players, unlike the combat-target helper formerly used here.
                use sunrise_sim::lan::{NetConfig, hub::HubConfig};
                game.lan_host(
                    lp,
                    sunrise_gameplay::game::lan::LanSettings {
                        port: 0,
                        guest_commands: false,
                        force_game_mode: false,
                    },
                    NetConfig {
                        announce: false,
                        ..NetConfig::lan(0, "attempts".into(), 2)
                    },
                    HubConfig {
                        default_game_mode: 0,
                        guest_commands: false,
                        force_game_mode: false,
                        hardcore: false,
                        view_distance: 10,
                        simulation_distance: 10,
                        allow_flight: false,
                        seed: 0,
                        max_players: 20,
                        integrated: false,
                        levels: Default::default(),
                        level_seeds: Default::default(),
                    },
                )
                .unwrap();
                let (mut guest, _packets) =
                    sunrise_gameplay_common::game::server_side::native_sound_refs::tests::guest(
                        88, 88, [0.0; 3],
                    );
                guest.player = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: guest.conn,
                        uuid: guest.uuid,
                        entity_id: guest.entity_id,
                        fake: guest.is_fake(),
                        name: guest.name.as_str().into(),
                    },
                )
                .unwrap();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(guest, &mut game.server.players);
                // The egg hits above may hatch chicks (`ThrownEgg.onHit`, drawn from the level's
                // random); they would be splash targets too, so only the guest stays near the blast.
                lp.common.lv.bodies.mobs = Default::default();
                for dead in [true, false] {
                    fresh_player(game, lp, GameMode::Spectator); // excluded from splash
                    let mut body = Box::new(PlayerMotion::new(game.motion, Vec3::ZERO));
                    if dead {
                        body.set_health(0.0, false).unwrap();
                    }
                    let key = game
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(88)
                        .unwrap()
                        .player;
                    {
                        let mut parts = game.server.players.get_mut(key).unwrap().body_parts();
                        parts.body.take();
                        parts.body.install(|_| body);
                        if dead {
                            parts.body.set_health(0.0);
                        }
                        parts.death.dead = dead;
                    }
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update_connection(88, |guest| {
                            guest.loaded = dead;
                            guest.loading = !dead;
                        })
                        .unwrap();
                    let mut rocket = Rocket::remote(Vec3::ZERO);
                    std::sync::Arc::make_mut(&mut rocket.explosions)
                        .push(FireworkExplosion::default());
                    game.explode_rocket(lp, (901, Vec3::ZERO), &rocket);
                    check(
                        1,
                        "resident dead or unloaded guest is still a rocket damage target",
                    );
                }
            })
        })
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
