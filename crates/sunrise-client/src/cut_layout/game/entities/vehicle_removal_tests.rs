//! Exercise the removal boundary through the live server, including the next actor's tick.
use super::native_entity_refs::tests::with_game;
use mod_api::{Flow, Hooks, HostSide, ServerHost};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    position::ChunkPos,
};
use sunrise_gameplay_common::game::commands_common::Target;
#[cfg(test)]
use sunrise_sim::entities::{ArmorStand, Cushion};
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};

pub(crate) const AT: Vec3 = Vec3::new(4.5, 64.0, 4.5);

fn base_at(id: u32, kind: mod_api::EntityTypeKey, at: Vec3) -> EntityBase {
    EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    )
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

pub(crate) fn push_pig(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) {
    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    let mob = Mob::new(kind, 0.0);
    let base = base_at(id, mob.kind.type_key, AT);
    game.admit_new_mob(lp, base, ColdBase::new(), mob);
}

pub(crate) fn tick_area(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
        game,
        lp,
        ChunkPos::new(0, 0),
    );
    game.build_registries();
    assert!(game.as_console(lp, |g, turn| g.run_command(turn, "forceload add 0 0")));
    game.sync_tick_chunks(lp);
    assert!(game.entity_ticking_area(lp)(4, 4));
}

#[test]
#[ignore = "daily"]
fn nested_blast_skips_the_stand_or_cushion_already_being_removed() {
    use super::hook_meddler_tests::with_meddler;
    for stand in [true, false] {
        with_meddler(
            |host| {
                let level = host.level("minecraft:overworld").unwrap();
                level
                    .explode(
                        host,
                        None,
                        AT.components(),
                        1.0,
                        false,
                        mod_api::ExplosionInteraction::None,
                        Default::default(),
                    )
                    .unwrap();
            },
            |game, gate| {
                game.with_turn(|game, lp| {
                    tick_area(game, lp);
                    game.server.next_entity = 100;
                    push_pig(game, lp, 72);
                    if stand {
                        game.admit_new_armor_stand(
                            lp,
                            base_at(71, mod_api::__private::entity_types::ARMOR_STAND, AT),
                            ColdBase::new(),
                            ArmorStand::new(AT, 0.0),
                        );
                    } else {
                        let cushion = Cushion {
                            attachment_lifetime: Default::default(),
                            pos: [4, 64, 4],
                            yaw: 0.0,
                            color: 0,
                            check_interval: 0,
                            custom_name: None,
                        };
                        let (lo, hi) = cushion.bounds_at(AT);
                        let bounds = Aabb::new(
                            Vec3::new(lo[0], lo[1], lo[2]),
                            Vec3::new(hi[0], hi[1], hi[2]),
                        );
                        let kind = mod_api::__private::entity_types::CUSHION;
                        sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
                            game,
                            lp,
                            base_at(71, kind, AT),
                            ColdBase::new(),
                            bounds,
                            FamilyBody::for_kind(kind),
                            &[],
                            true,
                            |bodies, key| {
                                bodies.cushions.insert(key, cushion);
                            },
                        )
                        .unwrap();
                    }
                    assert!(game.try_mount_mob(lp, 72, 71));
                    let key = entity_key(lp, 71).unwrap();
                    gate.arm();
                    if stand {
                        assert!(game.break_armor_stand_by_anything(
                            lp,
                            key,
                            "minecraft:in_fire",
                            0
                        ));
                    } else {
                        assert!(game.break_cushion_by(lp, key, None));
                    }
                    assert!(gate.fired());
                    assert!(
                        lp.common.lv.bodies.armor_stands.iter().len() == 0
                            && lp.common.lv.bodies.cushions.iter().len() == 0
                    );
                    assert_eq!(game.native_vehicle_id(lp, Target::Mob(72)), None);
                });
            },
        );
    }
}

#[test]
#[ignore = "daily"]
fn stand_equipment_and_below_world_spills_are_visible_at_dismount() {
    use super::hook_meddler_tests::with_meddler;
    use sunrise_gameplay_common::game::boats_common::Boat;
    use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart};
    use sunrise_items::items::ItemStack;

    for case in ["stand", "boat", "cart"] {
        with_meddler(
            move |host| {
                assert!(
                    host.entity(71).is_none(),
                    "the vehicle is logically removed"
                );
                for id in 101..=if case == "boat" { 102 } else { 101 } {
                    assert!(
                        host.entity(id).is_some(),
                        "{case} must drop before dismount"
                    );
                }
            },
            |game, gate| {
                game.with_turn(|game, lp| {
                    game.server.next_entity = 100;
                    let below =
                        Vec3::new(AT.x, f64::from(lp.common.lv.world.shape.min_y - 65), AT.z);
                    let stack = ItemStack::new("minecraft:diamond", 1);
                    push_pig(game, lp, 72);
                    match case {
                        "stand" => {
                            let mut stand = ArmorStand::new(AT, 0.0);
                            stand.equipment[0] = Some(stack);
                            let kind = mod_api::__private::entity_types::ARMOR_STAND;
                            game.admit_new_armor_stand(
                                lp,
                                base_at(71, kind, AT),
                                ColdBase::new(),
                                stand,
                            );
                        }
                        "boat" => {
                            let mut boat = Boat::new("oak".into(), below, 0.0).with_chest();
                            boat.items[0] = Some(stack);
                            boat.leash = Some(sunrise_sim::mobs::leash::Holder::Mob(300));
                            let base = base_at(71, boat.kind(), below);
                            game.admit_new_boat(lp, base, ColdBase::new(), boat);
                        }
                        _ => {
                            let mut cart = Minecart::new(CartKind::Chest, below);
                            cart.items[0] = Some(stack);
                            let kind =
                                mod_api::__private::resolved_entity_type_key(CartKind::Chest.id())
                                    .unwrap();
                            let base = base_at(71, kind, below);
                            game.admit_new_cart(lp, base, ColdBase::new(), cart);
                        }
                    }
                    assert!(game.try_mount_mob(lp, 72, 71));
                    let key = entity_key(lp, 71).unwrap();
                    gate.arm();
                    match case {
                        "stand" => assert!(game.break_armor_stand_by_anything(
                            lp,
                            key,
                            "minecraft:in_fire",
                            0
                        )),
                        "boat" => assert!(game.boat_below_world(lp, key)),
                        _ => {
                            let round = game.native_tick_round(lp);
                            assert!(!game.cart_in_world(
                                lp,
                                key,
                                &round,
                                "minecraft:chest_minecart"
                            ));
                        }
                    }
                    assert!(gate.fired(), "{case}");
                    assert_eq!(game.native_vehicle_id(lp, Target::Mob(72)), None);
                    let dropped = |id: u32| {
                        let key = entity_key(lp, id).unwrap();
                        lp.common
                            .lv
                            .bodies
                            .items
                            .get(key)
                            .unwrap()
                            .stack
                            .item
                            .clone()
                    };
                    assert_eq!(dropped(101).as_ref(), "minecraft:diamond");
                    if case == "boat" {
                        assert_eq!(dropped(102).as_ref(), "minecraft:lead");
                    }
                })
            },
        );
    }
}

#[derive(Default)]
pub(crate) struct Observation {
    pub(in crate::game) veto_dismount: AtomicBool,
    pub(in crate::game) veto_rider_tick: AtomicBool,
    pub(in crate::game) trace: Mutex<Vec<String>>,
}

pub(crate) struct Observe(pub(crate) Arc<Observation>);

#[mod_api::__subscriptions]
impl Hooks for Observe {
    fn entity_mount(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> Flow {
        if event.mounting {
            return Flow::Continue;
        }
        let removed = host
            .entity(if event.entity == 71 {
                event.entity
            } else {
                event.vehicle
            })
            .is_none();
        self.0
            .trace
            .lock()
            .unwrap()
            .push(format!("{}:removed={removed}", event.entity));
        if event.entity == 72 && self.0.veto_dismount.load(Ordering::Relaxed) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn entity_tick_pre(
        &self,
        host: HostSide<'_>,
        event: &mut mod_api::EntityTickPreEvent<'_>,
    ) -> mod_api::Flow {
        if event.entity == 72 && self.0.veto_rider_tick.load(Ordering::Relaxed) {
            return mod_api::Flow::Cancel;
        }
        if event.entity == 74
            && let HostSide::Server(host) = host
        {
            let riding = host
                .entity(72)
                .and_then(|rider| rider.is_passenger(host))
                .unwrap();
            self.0
                .trace
                .lock()
                .unwrap()
                .push(format!("later:riding={riding}"));
        }
        mod_api::Flow::Continue
    }
}

pub(crate) fn with_removal_test_hooks(
    hooks: impl Hooks,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    let entry = mod_api::ModEntry::new("removal-test", Box::new(hooks));
    mod_api::testing::engine_platform::with_mods(Arc::from([entry]), || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                tick_area(game, lp);
                game.server.next_entity = 100;
            });
            test(game);
        });
    });
}

pub(crate) fn arm_death_tick(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) {
    let key =
        sunrise_gameplay_common::game::commands_common::entity_key_of(&lp.common.lv.store, id)
            .unwrap();
    game.with_mob_synced(lp, key, |w| w.set_health(0.0))
        .unwrap();
    let mob = game.mob_object_mut(lp, id).unwrap();
    mob.death_time = 19;
    lp.common.lv.bodies.ensure_living_mut(key).died = true;
}

pub(crate) fn finish_death_on_next_tick(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) {
    arm_death_tick(game, lp, id);
    game.tick_creature_entities(lp).unwrap();
}

#[test]
#[ignore = "daily"]
fn mob_removal_keeps_a_veto_until_the_next_eligible_pre_with_or_without_off_level_objects() {
    let observation = Arc::new(Observation::default());
    observation.veto_dismount.store(true, Ordering::Relaxed);
    observation.veto_rider_tick.store(true, Ordering::Relaxed);
    with_removal_test_hooks(Observe(observation.clone()), |game| {
        game.with_turn(|game, lp| {
            push_pig(game, lp, 71);
            push_pig(game, lp, 72);
            assert!(game.try_mount_mob(lp, 72, 71));
            finish_death_on_next_tick(game, lp, 71);
            assert!(game.entity(lp, 71).is_none());
            assert!(
                sunrise_gameplay_common::game::resident_memory::is_vehicle_notified_id(
                    &lp.common.lv.store,
                    71,
                )
            );
            assert_eq!(game.native_vehicle_id(lp, Target::Mob(72)), Some(71));
            assert_eq!(*observation.trace.lock().unwrap(), ["72:removed=true"]);

            observation.veto_dismount.store(false, Ordering::Relaxed);
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(game.native_vehicle_id(lp, Target::Mob(72)), Some(71));
            assert_eq!(*observation.trace.lock().unwrap(), ["72:removed=true"]);

            observation.veto_rider_tick.store(false, Ordering::Relaxed);
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(game.native_vehicle_id(lp, Target::Mob(72)), None);
            assert!(
                !sunrise_gameplay_common::game::resident_memory::is_vehicle_notified_id(
                    &lp.common.lv.store,
                    71,
                )
            );
            assert_eq!(
                *observation.trace.lock().unwrap(),
                ["72:removed=true", "72:removed=true"]
            );
        });
    });
}

/// The same trace as VanillaVehicleRemovalOracle: the departing pig's own
/// edge first, its direct riders in passenger-list order rather than row order,
/// no recursive dismount, and a later actor already seeing the new topology.
#[test]
#[ignore = "daily"]
fn mob_removal_order_witness() {
    run_mob_removal_order_witness();
}

pub(crate) fn run_mob_removal_order_witness() {
    let observation = Arc::new(Observation::default());
    with_removal_test_hooks(Observe(observation.clone()), |game| {
        game.with_turn(|game, lp| {
            let boat =
                sunrise_gameplay_common::game::boats_common::Boat::new("oak".into(), AT, 0.0);
            let base = base_at(70, boat.kind(), AT);
            game.admit_new_boat(lp, base, ColdBase::new(), boat);
            for id in 71..=75 {
                push_pig(game, lp, id);
            }
            for (rider, vehicle) in [(71, 70), (73, 71), (72, 71), (75, 72)] {
                assert!(game.try_mount_mob(lp, rider, vehicle));
            }
            arm_death_tick(game, lp, 71);
            game.tick_entities_walk(lp, true).unwrap();
            assert!(game.entity(lp, 71).is_none());
            assert_eq!(game.native_vehicle_id(lp, Target::Mob(73)), None);
            assert_eq!(game.native_vehicle_id(lp, Target::Mob(75)), Some(72));
        });
    });
    let trace = observation.trace.lock().unwrap();
    assert_eq!(
        *trace,
        [
            "71:removed=true",
            "73:removed=true",
            "72:removed=true",
            "later:riding=false"
        ]
    );
    if let Some(path) = std::env::var_os("SUNRISE_VEHICLE_REMOVAL_TRACE") {
        std::fs::write(path, trace.join("\n") + "\n").unwrap();
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt2 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_ticks::NativeTicksGameExt1 as _;
