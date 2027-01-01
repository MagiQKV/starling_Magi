use crate::game::creatures::projectile_batch_tests::WindContinuationObserved;
use crate::game::creatures::projectile_batch_tests::WindContinuationObserver;
use crate::game::creatures::projectile_batch_tests::assert_boat_matches_witness;
use crate::game::creatures::projectile_batch_tests::assert_vec3_bits;
use crate::game::creatures::projectile_batch_tests::load_wind_continuation_witness_26_3;
use crate::game::creatures::projectile_batch_tests::wind_continuation_witness_26_3;
#[cfg(test)]
use crate::game::server_side::native_projectiles::impact_probe::{Action, with_probe};
use mod_api::EntityId;
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::Ordering;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases;
use sunrise_level::chunk::Chunk;
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::projectiles::ProjectileKind;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn add_projectile_with_id(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    projectile: Projectile,
    velocity: Vec3,
) -> EntityKey {
    let kind = mod_api::__private::resolved_entity_type_key(projectile.entity_type()).unwrap();
    let position = projectile.previous;
    let mut base = EntityBase::new(
        EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        position,
        DEFAULT_MAX_AIR,
    );
    base.velocity = velocity;
    let bounds = projectile.bounds_at(position);
    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        sunrise_sim::store::entity_store::FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.projectiles.insert(key, projectile);
        },
    )
    .unwrap()
}

#[test]
#[ignore = "daily"]
fn a_first_shot_listener_can_clear_the_eggs_captured_block_before_landing() {
    if run_fresh_cases(
        "cut_layout::game::server_side::creatures_server::projectile_batch_tests::a_first_shot_listener_can_clear_the_eggs_captured_block_before_landing",
        "SUNRISE_PROJECTILE_BATCH_CASE",
        &["clear-on-shoot"],
    ) {
        return;
    }
    with_probe(
        Action::ClearBlockOnShoot([2, 64, 0]),
        true,
        |game, observed| {
            game.with_turn(|game, lp| {
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(2, 64, 0, stone).unwrap();
                let egg = Projectile::new(ProjectileKind::Egg, Vec3::new(0.5, 64.5, 0.5), None);
                let egg_key = add_projectile_with_id(game, lp, 71, egg, Vec3::new(3.0, 0.0, 0.0));
                let handle = game.entity(lp, 71).unwrap();
                game.tick_projectiles(lp).unwrap();
                let hits = observed.hits.lock().unwrap();
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].block, [2, 64, 0]);
                assert_ne!(lp.common.lv.world.block(2, 64, 0), stone);
                assert_eq!(observed.lands.load(Ordering::Relaxed), 0);
                assert!(lp.lv.lan_queues.entity_events.is_empty());
                assert_eq!(game.entity(lp, 71), Some(handle));
                assert_eq!(
                    lp.common
                        .lv
                        .store
                        .base(egg_key)
                        .unwrap()
                        .position()
                        .components(),
                    hits[0].at
                );
            });
        },
    );
}

pub(crate) fn run_continuing_wind_charge_keeps_tick_order_and_skips_relaunch_in_batched_pass() {
    let witness = load_wind_continuation_witness_26_3();
    const CASE: &str = "SUNRISE_PROJECTILE_BATCH_CASE";
    if run_fresh_cases(
        "cut_layout::game::creatures::projectile_batch_tests::continuing_wind_charge_keeps_tick_order_and_skips_relaunch_in_batched_pass",
        CASE,
        &["main", "ctrl4", "reversed", "mixed-batch"],
    ) {
        return;
    }
    let case = std::env::var(CASE).unwrap();
    let observed = Arc::new(WindContinuationObserved::default());
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "wind-continuation-observer",
        Box::new(WindContinuationObserver {
            spawn_on_shoot: case == "mixed-batch",
            observed: observed.clone(),
        }),
    )]
    .into();
    mod_api::testing::engine_platform::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                for cz in 0..=2 {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, cz), Arc::new(Chunk::empty(0, cz)));
                    lp.common
                        .lv
                        .block_ticks
                        .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, cz))
                        .unwrap();
                }
                game.build_registries();
                game.set_allow_commands(true);
                assert!(game.run_command(lp, "forceload add 0 0 15 47"));
                let state = |name: &str| game.pack.assets.registry.default_state(name).unwrap();
                // The witness's default flat world: the boats rest on its grass, as the walk ticks them.
                let flat = [
                    (-64, state("minecraft:bedrock")),
                    (-63, state("minecraft:dirt")),
                    (-62, state("minecraft:dirt")),
                    (-61, state("minecraft:grass_block")),
                ];
                for (y, block) in flat {
                    for x in 0..=15 {
                        for z in 0..=47 {
                            lp.common.lv.world.set(x, y, z, block).unwrap();
                        }
                    }
                }
                game.server.next_entity = 100;
                let (z, breakers, boat_tag, w6_tag, a2_tag) = match case.as_str() {
                    "ctrl4" => (24.5, 4_u32, "boat_ctrl4", "w6_ctrl4", None),
                    "reversed" => (40.5, 5_u32, "boat_rev", "w6_rev", Some("a2_rev")),
                    _ => (8.5, 5_u32, "boat_main", "w6_main", Some("a2_main")),
                };
                let boat_at = Vec3::new(4.5, -60.0, z);
                let boat = sunrise_gameplay_common::game::boats_common::Boat::new(
                    Arc::from("oak"),
                    boat_at,
                    0.0,
                );
                let boat_base = EntityBase::new(
                    EntityId::new(71).unwrap(),
                    boat.kind(),
                    [0, 0, 0, 71],
                    boat_at,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_boat(lp, boat_base, ColdBase::new(), boat);
                for i in 0..breakers {
                    let mut p =
                        Projectile::new(ProjectileKind::WindCharge, Vec3::new(4.5, -59.2, z), None);
                    p.acceleration = 0.0;
                    add_projectile_with_id(game, lp, 80 + i, p, Vec3::new(0.0, -0.5, 0.0));
                }
                let make_w6 = || {
                    let mut w6 = Projectile::new(
                        ProjectileKind::BreezeWindCharge,
                        Vec3::new(3.5, -59.7, z),
                        None,
                    );
                    w6.acceleration = 0.0;
                    w6
                };
                let make_a2 = || {
                    Projectile::new(
                        ProjectileKind::Arrow {
                            base_damage: 2.0,
                            critical: false,
                            effect: None,
                        },
                        Vec3::new(8.0, -58.6, z),
                        None,
                    )
                };
                if case == "reversed" {
                    add_projectile_with_id(game, lp, 86, make_a2(), Vec3::new(0.0, -0.2, 0.0));
                    add_projectile_with_id(game, lp, 85, make_w6(), Vec3::new(1.5, 0.0, 0.0));
                } else {
                    add_projectile_with_id(game, lp, 85, make_w6(), Vec3::new(1.5, 0.0, 0.0));
                    if a2_tag.is_some() {
                        add_projectile_with_id(game, lp, 86, make_a2(), Vec3::new(0.0, -0.2, 0.0));
                    }
                }
                game.native_joins_skip(lp);
                assert_boat_matches_witness(&witness, game, lp, 0, boat_tag);
                game.tick_entities_walk(lp, true).unwrap();
                if case != "reversed" {
                    assert!(
                        observed.alone_ticks.lock().unwrap().contains(&85),
                        "w6 must fire entity_tick_post on its own tick"
                    );
                }
                if case == "ctrl4" {
                    assert!(wind_continuation_witness_26_3(&witness, 1, w6_tag).is_none());
                    assert!(lp.common.lv.bodies.projectiles.iter().len() == 0);
                    assert_boat_matches_witness(&witness, game, lp, 1, boat_tag);
                    for tick in 2..=4 {
                        game.tick_entities_walk(lp, true).unwrap();
                        assert!(wind_continuation_witness_26_3(&witness, tick, w6_tag).is_none());
                        assert!(lp.common.lv.bodies.projectiles.iter().len() == 0);
                        assert_boat_matches_witness(&witness, game, lp, tick, boat_tag);
                    }
                    assert!(observed.launches.lock().unwrap().is_empty());
                    return;
                }
                let spawned = (case == "mixed-batch").then(|| {
                    assert!(*observed.buffered.lock().unwrap());
                    let (key, _) = lp
                        .common
                        .lv
                        .bodies
                        .projectiles
                        .iter()
                        .find(|(key, _)| {
                            lp.common.lv.store.base(*key).unwrap().position().x == 12.5
                        })
                        .expect("nested snowball admitted");
                    lp.common.lv.store.base(key).unwrap().id.get()
                });
                let expected_ids: Vec<u32> = match (case.as_str(), spawned) {
                    ("reversed", None) => vec![86, 85],
                    // EntityTickList.add during forEach appends after the listed survivors.
                    (_, Some(id)) => vec![85, 86, id],
                    (_, None) => vec![85, 86],
                };
                let actual_ids: Vec<u32> = lp
                    .common
                    .lv
                    .store
                    .tick_list()
                    .iter_live()
                    .filter_map(|o| o.entity_key())
                    .filter(|key| lp.common.lv.bodies.projectiles.contains(*key))
                    .map(|key| lp.common.lv.store.base(key).unwrap().id.get())
                    .collect();
                assert_eq!(actual_ids, expected_ids);
                let expected_launches: Vec<u32> = spawned.into_iter().collect();
                assert_eq!(*observed.launches.lock().unwrap(), expected_launches);
                let a2_tag = a2_tag.unwrap();
                let check_tick = |game: &sunrise_gameplay::game::ServerGame<'_>,
                                  lp: &sunrise_gameplay::game::server_side::ServerTurn,
                                  tick: usize| {
                    assert_boat_matches_witness(&witness, game, lp, tick, boat_tag);
                    let (w6_pos, w6_mot) =
                        wind_continuation_witness_26_3(&witness, tick, w6_tag).expect("w6 alive");
                    let (a2_pos, a2_mot) =
                        wind_continuation_witness_26_3(&witness, tick, a2_tag).expect("a2 alive");
                    let w6 = lp
                        .common
                        .lv
                        .store
                        .base(entity_key(lp, 85).unwrap())
                        .unwrap();
                    let a2 = lp
                        .common
                        .lv
                        .store
                        .base(entity_key(lp, 86).unwrap())
                        .unwrap();
                    assert_vec3_bits(w6.position(), w6_pos, "w6 pos");
                    assert_vec3_bits(w6.velocity, w6_mot, "w6 motion");
                    assert_vec3_bits(a2.position(), a2_pos, "a2 pos");
                    assert_vec3_bits(a2.velocity, a2_mot, "a2 motion");
                };
                check_tick(game, lp, 1);
                for tick in 2..=4 {
                    game.tick_entities_walk(lp, true).unwrap();
                    check_tick(game, lp, tick);
                }
                assert_eq!(*observed.launches.lock().unwrap(), expected_launches);
            });
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
