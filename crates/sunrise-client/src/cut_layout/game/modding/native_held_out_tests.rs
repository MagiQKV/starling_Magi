use std::sync::{Arc, Mutex};

use mod_api::{
    self, EntityId, EntityMountEvent, EntityRef, Flow, Hooks, ItemSpawnEvent, ServerHost,
};
use sunrise_core::geometry::Vec3;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{Mob, leash::Holder, transport_items};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

use {
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
    sunrise_gameplay_common::game::boats_common::Boat,
    sunrise_gameplay_common::game::commands_common::entity_key_of,
    sunrise_gameplay_common::game::minecarts::CartKind,
    sunrise_gameplay_common::game::minecarts::Minecart,
};

#[derive(Default)]
struct Observation {
    pub handles: Vec<EntityRef>,
    reads: Vec<Vec<Option<[f64; 3]>>>,
    results: Vec<Vec<bool>>,
}

struct Observer(Arc<Mutex<Observation>>);
impl Observer {
    fn observe(&self, host: &mut dyn ServerHost) {
        let mut state = self.0.lock().unwrap();
        let reads = state
            .handles
            .iter()
            .map(|e| e.delta_movement(host))
            .collect();
        let results = state
            .handles
            .iter()
            .map(|e| e.set_delta_movement(host, [2.0, 0.0, 0.0]).is_ok())
            .collect();
        state.reads.push(reads);
        state.results.push(results);
    }
}
#[mod_api::__subscriptions]
impl Hooks for Observer {
    fn item_spawn(&self, host: &mut dyn ServerHost, _: &mut ItemSpawnEvent<'_>) {
        self.observe(host);
    }
    fn entity_mount(&self, host: &mut dyn ServerHost, _: &mut EntityMountEvent<'_>) -> Flow {
        self.observe(host);
        Flow::Continue
    }
}

fn with_observer(
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Arc<Mutex<Observation>>),
) {
    let state = Arc::new(Mutex::new(Observation::default()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "observer",
        Box::new(Observer(state.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|_, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            });
            test(game, &state);
        })
    });
}

#[test]
#[ignore = "daily"]
fn boat_tick_refuses_a_write_from_a_leash_drop_hook() {
    with_observer(|game, state| {
        game.with_turn(|game, lp| {
            let mut boat = Boat::new("oak".into(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            boat.leash = Some(Holder::Knot([0, 64, 0]));
            let base = EntityBase::new(
                EntityId::new(100).unwrap(),
                boat.kind(),
                [0, 0, 0, 100],
                Vec3::new(0.5, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            game.admit_new_boat(lp, base, ColdBase::new(), boat);
            let handle = game.entity(lp, 100).unwrap();
            state.lock().unwrap().handles.push(handle);
            let boat = entity_key_of(&lp.common.lv.store, 100).unwrap();
            game.tick_boat_body(lp, boat).unwrap();
            assert_eq!(state.lock().unwrap().reads.as_slice(), &[vec![None]]);
            assert_eq!(state.lock().unwrap().results.as_slice(), &[vec![false]]);
            assert!(
                handle
                    .set_delta_movement(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [2.0, 0.0, 0.0]
                    )
                    .is_ok()
            );
            assert_eq!(
                handle.delta_movement(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([2.0, 0.0, 0.0])
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn statue_conversion_refuses_a_write_from_an_item_spawn_hook() {
    with_observer(|game, state| {
        game.with_turn(|game, lp| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:copper_golem")
                .unwrap()
                .clone();
            let mut golem = Mob::new(kind, 0.0);
            transport_items::set_held(&mut golem, Some(ItemStack::new("minecraft:diamond", 1)));
            let base = EntityBase::new(
                EntityId::new(101).unwrap(),
                golem.kind.type_key,
                [0, 0, 0, 101],
                Vec3::new(0.5, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            game.admit_new_mob(lp, base, ColdBase::new(), golem);
            let handle = game.entity(lp, 101).unwrap();
            state.lock().unwrap().handles.push(handle);
            assert!(
                handle
                    .set_delta_movement(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [2.0, 0.0, 0.0]
                    )
                    .is_ok()
            );
            assert_eq!(
                handle.delta_movement(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([2.0, 0.0, 0.0])
            );
            game.golem_become_statue(lp, 101);
            assert_eq!(state.lock().unwrap().reads.as_slice(), &[vec![None]]);
            assert_eq!(state.lock().unwrap().results.as_slice(), &[vec![false]]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn cart_tick_refuses_a_write_from_a_mount_hook() {
    with_observer(|game, state| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            let cart = Minecart::new(CartKind::Rideable, Vec3::new(0.5, 64.0, 0.5));
            let mut cart_base = EntityBase::new(
                EntityId::new(102).unwrap(),
                mod_api::__private::resolved_entity_type_key("minecraft:minecart").unwrap(),
                [0, 0, 0, 102],
                Vec3::new(0.5, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            cart_base.velocity = Vec3::new(0.5, 0.0, 0.0);
            game.admit_new_cart(lp, cart_base, ColdBase::new(), cart);
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let pig = Mob::new(kind, 0.0);
            let pig_base = EntityBase::new(
                EntityId::new(103).unwrap(),
                pig.kind.type_key,
                [0, 0, 0, 103],
                Vec3::new(0.7, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            game.admit_new_mob(lp, pig_base, ColdBase::new(), pig);
            let handle = game.entity(lp, 102).unwrap();
            state.lock().unwrap().handles.push(handle);
            let cart = entity_key_of(&lp.common.lv.store, 102).unwrap();
            game.tick_cart_body(lp, cart).unwrap();
            assert_eq!(state.lock().unwrap().reads.as_slice(), &[vec![None]]);
            assert_eq!(state.lock().unwrap().results.as_slice(), &[vec![false]]);
            assert!(
                handle
                    .set_delta_movement(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [2.0, 0.0, 0.0]
                    )
                    .is_ok()
            );
            assert_eq!(
                handle.delta_movement(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([2.0, 0.0, 0.0])
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn leash_interaction_keeps_the_stored_boat_writable() {
    with_observer(|game, state| {
        game.with_turn(|game, lp| {
            let mut boat = Boat::new("oak".into(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            boat.leash = Some(Holder::Knot([0, 64, 0]));
            let base = EntityBase::new(
                EntityId::new(106).unwrap(),
                boat.kind(),
                [0, 0, 0, 106],
                Vec3::new(0.5, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            game.admit_new_boat(lp, base, ColdBase::new(), boat);
            let handle = game.entity(lp, 106).unwrap();
            state.lock().unwrap().handles.push(handle);
            let boat = entity_key_of(&lp.common.lv.store, 106).unwrap();
            game.drop_boat_leashes(lp, &[boat]);
            assert_eq!(state.lock().unwrap().results.as_slice(), &[vec![true]]);
            assert_eq!(
                handle.delta_movement(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([2.0, 0.0, 0.0])
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn nested_held_out_entities_both_refuse() {
    with_observer(|game, state| {
        game.with_turn(|game, lp| {
            let cart = Minecart::new(CartKind::Rideable, Vec3::new(0.5, 64.0, 0.5));
            let cart_base = EntityBase::new(
                EntityId::new(104).unwrap(),
                mod_api::__private::resolved_entity_type_key("minecraft:minecart").unwrap(),
                [0, 0, 0, 104],
                Vec3::new(0.5, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            game.admit_new_cart(lp, cart_base, ColdBase::new(), cart);
            let mut boat = Boat::new("oak".into(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            boat.leash = Some(Holder::Knot([0, 64, 0]));
            let boat_base = EntityBase::new(
                EntityId::new(105).unwrap(),
                boat.kind(),
                [0, 0, 0, 105],
                Vec3::new(0.5, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            game.admit_new_boat(lp, boat_base, ColdBase::new(), boat);
            let handles = [game.entity(lp, 104).unwrap(), game.entity(lp, 105).unwrap()];
            state.lock().unwrap().handles.extend(handles);
            game.with_entity_held_out(lp, 104, |game, lp| {
                let boat = entity_key_of(&lp.common.lv.store, 105).unwrap();
                game.tick_boat_body(lp, boat).unwrap();
                assert!(
                    handles[0]
                        .set_delta_movement(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            [2.0, 0.0, 0.0]
                        )
                        .is_err()
                );
                assert!(
                    handles[1]
                        .set_delta_movement(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            [2.0, 0.0, 0.0]
                        )
                        .is_ok()
                );
            });
            assert_eq!(state.lock().unwrap().reads.as_slice(), &[vec![None, None]]);
            assert_eq!(
                state.lock().unwrap().results.as_slice(),
                &[vec![false, false]]
            );
            for handle in handles {
                assert!(
                    handle
                        .set_delta_movement(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            [2.0, 0.0, 0.0]
                        )
                        .is_ok()
                );
            }
        })
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
