//! Real rocket tick coverage for impact payloads and canceled explosions.
use crate::game::server_side::native_projectiles::impact_probe::{Action, point, with_probe};
use mod_api::EntityId;
use sunrise_core::geometry::Vec3;
use sunrise_core::random::{EntityRandom, LegacyRandom};
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_gameplay_common::game::fireworks::Rocket;
use sunrise_items::firework::FireworkExplosion;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::Who;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn mob_health(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> f32 {
    let key = entity_key(lp, id).unwrap();
    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
        .unwrap()
        .health()
}

fn admit_rocket(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    (at, velocity): (Vec3, Vec3),
    rocket: Rocket,
) -> EntityKey {
    let kind = mod_api::__private::entity_types::FIREWORK_ROCKET;
    let mut base = EntityBase::new(
        EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    base.velocity = velocity;
    let bounds = rocket.bounds_of(at);
    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::with_random(EntityRandom::own(LegacyRandom::new(0))),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.rockets.insert(key, rocket);
        },
    )
    .unwrap()
}

fn armed_rocket(at: Vec3, lifetime: i32) -> Rocket {
    let mut r = Rocket::remote(at);
    r.angled = true;
    r.owner = Some(Who::Player);
    r.left_owner = true;
    r.lifetime = lifetime;
    std::sync::Arc::make_mut(&mut r.explosions).push(FireworkExplosion::default());
    r
}

pub(crate) fn launch(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    lifetime: i32,
) -> EntityKey {
    let at = Vec3::new(0.5, 64.5, 0.5);
    let velocity = Vec3::new(4.0, 0.0, 0.0);
    admit_rocket(game, lp, 71, (at, velocity), armed_rocket(at, lifetime))
}

#[test]
#[ignore = "daily"]
fn rocket_hits_report_geometry_and_cancellation_skips_the_explosion() {
    for entity in [false, true] {
        for action in [Action::Allow, Action::Cancel] {
            with_probe(action, true, |game, observed| {
                game.with_turn(|game, lp| {
                    if entity {
                        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                        let mob = Mob::new(kind, 0.0);
                        let base = EntityBase::new(
                            EntityId::new(72).unwrap(),
                            mob.kind.type_key,
                            [0, 0, 0, 72],
                            Vec3::new(3.0, 64.0, 0.5),
                            DEFAULT_MAX_AIR,
                        );
                        game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    } else {
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap();
                        lp.common.lv.world.set(2, 64, 0, stone).unwrap();
                    }
                    let key = launch(game, lp, 100);
                    game.tick_rocket_body(lp, key).unwrap();
                    let hits = observed.hits.lock().unwrap();
                    assert_eq!(hits.len(), 1);
                    let hit = &hits[0];
                    assert_eq!(hit.projectile, 71);
                    assert_eq!(hit.kind, "minecraft:firework_rocket");
                    assert_eq!(hit.owner, 7);
                    assert_eq!(hit.dimension, "minecraft:overworld");
                    if entity {
                        assert_eq!(hit.entity, Some(72));
                        assert_eq!(hit.entity_kind, "minecraft:pig");
                        point(hit.at, [2.55, 64.5, 0.5]);
                    } else {
                        assert_eq!(hit.entity, None);
                        assert_eq!(hit.block, [2, 64, 0]);
                        assert_eq!(hit.face, [-1, 0, 0]);
                        point(hit.at, [2.0, 64.5, 0.5]);
                    }
                    if matches!(action, Action::Cancel) {
                        assert_eq!(lp.common.lv.bodies.rockets.iter().len(), 1);
                        assert!(game.entity(lp, 71).is_some());
                        assert_eq!(lp.common.lv.bodies.rockets.get(key).unwrap().life, 1);
                        if entity {
                            assert_eq!(mob_health(lp, 72), 10.0);
                        }
                    } else {
                        assert_eq!(lp.common.lv.bodies.rockets.iter().len(), 0);
                        if entity {
                            assert!(mob_health(lp, 72) < 10.0);
                        }
                    }
                })
            });
        }
    }
}

#[test]
#[ignore = "daily"]
fn rockets_skip_misses_deflections_and_a_closed_gate_but_keep_lifetime_expiry() {
    for case in 0..5 {
        let action = if case == 4 {
            Action::Allow
        } else {
            Action::Cancel
        };
        with_probe(action, case != 2, |game, observed| {
            game.with_turn(|game, lp| {
                if case == 1 {
                    let kind = game
                        .res
                        .mob_types()
                        .get("minecraft:breeze")
                        .unwrap()
                        .clone();
                    let mob = Mob::new(kind, 0.0);
                    let base = EntityBase::new(
                        EntityId::new(72).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, 72],
                        Vec3::new(3.0, 64.0, 0.5),
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mob);
                } else if case >= 2 {
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    lp.common.lv.world.set(2, 64, 0, stone).unwrap();
                }
                let key = launch(game, lp, if case >= 3 { 0 } else { 100 });
                if case == 4 {
                    // A plain rocket still reports its block hit, but does not
                    // explode on that hit even when it is allowed.
                    let rocket = lp.common.lv.bodies.rockets.get_mut(key).unwrap();
                    rocket.explosions = Default::default();
                    rocket.lifetime = 100;
                }
                game.tick_rocket_body(lp, key).unwrap();
                assert_eq!(observed.hits.lock().unwrap().len(), usize::from(case >= 3));
                let remaining = lp.common.lv.bodies.rockets.iter().len();
                match case {
                    1 => {
                        assert_eq!(remaining, 1);
                        assert_eq!(lp.common.lv.store.base(key).unwrap().velocity.x, -2.0);
                    }
                    2 | 3 => assert_eq!(remaining, 0),
                    _ => assert_eq!(remaining, 1),
                }
            })
        });
    }
}

/// Disabling the last `projectile_impact` subscriber during one rocket's impact stops a second hitting rocket's tick from preparing or dispatching an impact.
#[test]
#[ignore = "daily"]
fn rocket_impact_rechecks_subscriptions_per_impact_moment() {
    use mod_api::{Flow, Hooks, ModEntry, ProjectileImpactEvent, ServerHost};
    use std::sync::{Arc, Mutex};
    use sunrise_core::position::ChunkPos;
    use sunrise_gameplay::game::ROCKET_IMPACT_PREPARES;
    use sunrise_gameplay::game::native_entity_refs::tests::{
        bind_local_player, run_fresh_cases, with_game,
    };
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::motion::PlayerMotion;

    if run_fresh_cases(
        "cut_layout::game::fireworks::impact::tests::rocket_impact_rechecks_subscriptions_per_impact_moment",
        "SUNRISE_ROCKET_IMPACT_SUBSCRIPTION_CASE",
        &["disable"],
    ) {
        return;
    }

    struct DisableOnFirst(Arc<Mutex<Vec<u32>>>);
    #[mod_api::__subscriptions]
    impl Hooks for DisableOnFirst {
        fn projectile_impact(
            &self,
            _: &mut dyn ServerHost,
            event: &mut ProjectileImpactEvent<'_>,
        ) -> Flow {
            self.0.lock().unwrap().push(event.projectile);
            assert!(mod_api::__private::set_mod_enabled(
                "disable_on_first_rocket",
                false
            ));
            Flow::Continue
        }
    }

    let seen: Arc<Mutex<Vec<u32>>> = Arc::default();
    let mods: mod_api::Mods = vec![ModEntry::new(
        "disable_on_first_rocket",
        Box::new(DisableOnFirst(seen.clone())),
    )]
    .into();
    let mut prepares = 0;
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(0, 0))
                    .unwrap();
                game.build_registries();
                game.set_allow_commands(true);
                assert!(game.run_command(lp, "forceload add 0 0"));
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 8.5)));
                bind_local_player(game, lp, 7, 7);
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(2, 64, 0, stone).unwrap();
                let at = Vec3::new(0.5, 64.5, 0.5);
                let keys = [71u32, 72].map(|id| {
                    let velocity = Vec3::new(4.0, 0.0, 0.0);
                    admit_rocket(game, lp, id, (at, velocity), armed_rocket(at, 100))
                });
                ROCKET_IMPACT_PREPARES.with(|count| count.set(0));
                for key in keys {
                    game.tick_rocket_body(lp, key).unwrap();
                }
                prepares = ROCKET_IMPACT_PREPARES.with(std::cell::Cell::get);
                assert_eq!(lp.common.lv.bodies.rockets.iter().len(), 0);
            });
        });
    });
    assert_eq!(*seen.lock().unwrap(), [71]);
    assert_eq!(
        prepares, 1,
        "second rocket checked native_hears_impacts at its own impact moment and skipped preparation"
    );
}

#[test]
#[ignore = "daily"]
fn a_crowd_of_rockets_ticks_in_place_keeping_order_and_identity() {
    with_probe(Action::Allow, true, |game, _| {
        game.with_turn(|game, lp| {
            let keys: Vec<EntityKey> = (0..6u32)
                .map(|id| {
                    let at = Vec3::new(0.5 + f64::from(id) * 4.0, 90.5, 0.5);
                    let mut r = Rocket::remote(at);
                    r.angled = true;
                    r.left_owner = true;
                    r.lifetime = 100;
                    admit_rocket(game, lp, 100 + id, (at, Vec3::new(0.0, 0.2, 0.0)), r)
                })
                .collect();
            let ids = |lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                keys.iter()
                    .filter(|key| lp.common.lv.bodies.rockets.contains(**key))
                    .map(|key| lp.common.lv.store.base(*key).unwrap().id.get())
                    .collect::<Vec<_>>()
            };
            for tick in 1..=3 {
                for key in &keys {
                    game.tick_rocket_body(lp, *key).unwrap();
                }
                // Continuing flights keep every resident's identity and order.
                assert_eq!(ids(lp), [100, 101, 102, 103, 104, 105]);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .rockets
                        .iter()
                        .map(|(key, _)| key)
                        .collect::<Vec<_>>(),
                    keys
                );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .rockets
                        .iter()
                        .all(|(_, r)| r.life == tick)
                );
            }
            // Expired rockets permanently leave the column, the others stay put.
            lp.common
                .lv
                .bodies
                .rockets
                .get_mut(keys[2])
                .unwrap()
                .lifetime = 0;
            for key in &keys {
                game.tick_rocket_body(lp, *key).unwrap();
            }
            assert_eq!(lp.common.lv.bodies.rockets.iter().len(), 5);
            assert_eq!(ids(lp), [100, 101, 103, 104, 105]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn rocket_section_listener_reads_the_advanced_position() {
    with_probe(Action::ReadSectionPosition, false, |game, observed| {
        game.with_turn(|game, lp| {
            let at = Vec3::new(0.5, 79.5, 0.5);
            let rocket = armed_rocket(at, 100);
            let key = admit_rocket(game, lp, 71, (at, Vec3::new(0.0, 1.0, 0.0)), rocket);
            game.tick_rocket_body(lp, key).unwrap();

            let pos = lp.common.lv.store.base(key).unwrap().position();
            assert!(pos.y >= 80.0);
            assert_eq!(
                *observed.section_positions.lock().unwrap(),
                [Some([pos.x, pos.y, pos.z])]
            );
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
