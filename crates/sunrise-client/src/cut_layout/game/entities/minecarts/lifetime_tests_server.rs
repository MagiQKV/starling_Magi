use crate::game::minecarts::lifetime_tests::VALUE;
use crate::game::minecarts::lifetime_tests::assert_vehicle_residency_retired;
use crate::game::minecarts::tick_all_carts;
use std::sync::Arc;
use std::sync::Mutex;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, cart_key};
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_mod_runtime::attachments::{
    Attachments, HasAttachmentLifetime, Holder, index::AttachmentIndex,
};
use sunrise_sim::sprint::Keys;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn entity_base(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &EntityBase {
    lp.common
        .lv
        .store
        .base(entity_key(lp, id).unwrap())
        .unwrap()
}

fn cart(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &Minecart {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.carts.get(key).unwrap()
}

fn cart_mut(lp: &mut sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &mut Minecart {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.carts.get_mut(key).unwrap()
}

fn cart_ids(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> Vec<u32> {
    lp.common
        .lv
        .bodies
        .carts
        .iter()
        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
        .collect()
}

fn admit_cart(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    cart: Minecart,
    velocity: Vec3,
) -> EntityKey {
    let mut base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        cart_key(cart.kind),
        [0, 0, 0, id as i32],
        cart.previous,
        DEFAULT_MAX_AIR,
    );
    base.velocity = velocity;
    game.admit_new_cart(lp, base, ColdBase::new(), cart)
}

#[test]
#[ignore = "daily"]
fn a_bound_cart_survives_the_parked_level_swap() {
    bound_cart_case(CartKind::Rideable, |game, lp| {
        game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
            .unwrap();
        assert_eq!(lp.common.lv.bodies.carts.iter().len(), 0);
        let parked = game
            .server
            .levels
            .0
            .home_mut(sunrise_gameplay_common::game::Dim::Overworld)
            .unwrap();
        let (parked_key, _) = parked.common.bodies.carts.iter().next().unwrap();
        assert_eq!(parked.common.store.base(parked_key).unwrap().id.get(), 71);
        game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
            .unwrap();
        assert_eq!(cart_ids(lp).first(), Some(&71));
    });
}

pub(crate) fn bound_cart_case(
    kind: CartKind,
    action: impl FnOnce(
        &mut sunrise_gameplay::game::ServerGame<'_>,
        &mut sunrise_gameplay::game::server_side::ServerTurn,
    ),
) {
    super::super::native_entity_refs::tests::with_resident_game(|game| {
        game.with_turn(|game, lp| {
            lp.lv.chunk_ticking.tickets.update(None);
            admit_cart(
                game,
                lp,
                71,
                Minecart::new(kind, Vec3::new(0.5, 70.0, 0.5)),
                Vec3::ZERO,
            );
            let holder = {
                let host: &dyn mod_api::Host =
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                host.entity(71).unwrap()
            };
            let index = Arc::new(Mutex::new(AttachmentIndex::default()));
            let mut values = Attachments::default();
            VALUE.set(&mut values, Holder::Entity(71), 10).unwrap();
            let original = {
                let cart = cart_mut(lp, 71);
                cart.attachment_lifetime().bind(&mut values, &index, holder);
                cart.attachment_lifetime().registration().unwrap()
            };
            let key = ("test".into(), "cart_lifetime".into());
            let before = index.lock().unwrap().snapshot(&key);
            assert_eq!(before.len(), 1);
            action(game, lp);
            let current = cart_mut(lp, 71)
                .attachment_lifetime()
                .registration()
                .unwrap();
            assert!(original.same_registration(&current));
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            assert_eq!(VALUE.get(&mut values, Holder::Entity(71)), Ok(10));
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            game.server.next_entity = game.server.next_entity.max(72);
            let existing = cart_ids(lp);
            game.summon_with_nbt(lp, "minecraft:minecart", [8.5, 70.0, 0.5], "{}")
                .unwrap();
            let spawned = *cart_ids(lp)
                .iter()
                .find(|id| !existing.contains(id))
                .unwrap();
            assert_ne!(spawned, 71);
            let spawned_holder = game.entity(lp, spawned).unwrap();
            let mut spawned_values = Attachments::default();
            VALUE
                .set(&mut spawned_values, Holder::Entity(spawned), 40)
                .unwrap();
            let spawned_registration = {
                let cart = cart_mut(lp, spawned);
                cart.attachment_lifetime()
                    .bind(&mut spawned_values, &index, spawned_holder);
                cart.attachment_lifetime().registration().unwrap()
            };
            let mut ids = cart_ids(lp);
            ids.sort_unstable();
            let mut expected = existing.clone();
            expected.push(spawned);
            expected.sort_unstable();
            assert_eq!(ids, expected);
            for (id, expected) in [(71, original), (spawned, spawned_registration)] {
                let actual = cart_mut(lp, id)
                    .attachment_lifetime()
                    .registration()
                    .unwrap();
                assert!(expected.same_registration(&actual));
            }
            VALUE.set(&mut values, Holder::Entity(71), 20).unwrap();
            let after = index.lock().unwrap().snapshot(&key);
            assert_eq!(after.len(), 2);
            assert_eq!(
                after
                    .iter()
                    .find(|row| row.holder == holder)
                    .unwrap()
                    .entry
                    .read(&VALUE),
                Ok(&20)
            );
            assert_eq!(
                VALUE.get(&mut spawned_values, Holder::Entity(spawned)),
                Ok(40)
            );
            let live = game.entity(lp, 71).unwrap();
            assert!(game.entity_remove(lp, live, mod_api::RemovalReason::Discarded));
            let clone = cart(lp, 71).clone();
            let key71 = entity_key(lp, 71).unwrap();
            assert!(!game.store_cart_back(&mut lp.common, key71, clone));
            game.native_removals_flush(lp);
            assert!(entity_key(lp, 71).is_none());
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            VALUE.set(&mut values, Holder::Entity(71), 30).unwrap();
            let surviving = index.lock().unwrap().snapshot(&key);
            assert_eq!(surviving.len(), 1);
            assert_eq!(surviving[0].holder, spawned_holder);
            let spawned_key = entity_key(lp, spawned).unwrap();
            drop(lp.common.lv.bodies.carts.remove(spawned_key));
            assert!(index.lock().unwrap().snapshot(&key).is_empty());
            assert_eq!(before[0].entry.read(&VALUE), Ok(&10));
            assert_eq!(
                after
                    .iter()
                    .find(|row| row.holder == holder)
                    .unwrap()
                    .entry
                    .read(&VALUE),
                Ok(&20)
            );
            assert_eq!(
                after
                    .iter()
                    .find(|row| row.holder == spawned_holder)
                    .unwrap()
                    .entry
                    .read(&VALUE),
                Ok(&40)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn disabled_tnt_rule_discards_primed_carts_but_keeps_unprimed_ticks() {
    for ridden in [false, true] {
        for primed in [false, true] {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    lp.lv.chunk_ticking.tickets.update(None);
                    assert!(game.ui.rules.set(
                        "tnt_explodes",
                        sunrise_game_data::gamerules::Value::Bool(false),
                    ));
                    let start = Vec3::new(0.5, 64.25, 0.5);
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    lp.common.lv.world.chunks.insert(
                        (0, 0),
                        std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                    );
                    lp.common.lv.world.set(0, 63, 0, stone).unwrap();
                    let mut tnt_cart = Minecart::new(CartKind::Tnt, start);
                    tnt_cart.no_gravity = true;
                    tnt_cart.tick_count = 9;
                    tnt_cart.fuse = if primed { 0 } else { -1 };
                    // MinecartTNT.causeFallDamage attempts a blast on this landing.
                    tnt_cart.fall_distance = 10.0;
                    admit_cart(game, lp, 71, tnt_cart, Vec3::new(0.4, -1.0, 0.0));
                    if ridden {
                        game.hold_console_body(
                            lp,
                            Box::new(sunrise_sim::motion::PlayerMotion::new(game.motion, start)),
                        );
                        super::super::native_entity_refs::tests::bind_local_player(
                            game, lp, 70, 70,
                        );
                        assert!(game.start_riding_target(
                            lp,
                            Target::Player,
                            Target::Cart(71),
                            true
                        ));
                        assert!(game.tick_cart_riding(lp, Keys::default()));
                    } else {
                        tick_all_carts(game, lp);
                    }
                    if primed {
                        // Vanilla discards an already-primed cart even though no blast runs.
                        assert_eq!(lp.common.lv.bodies.carts.iter().len(), 0);
                        assert_vehicle_residency_retired(lp, 71);
                        if ridden {
                            assert_eq!(game.side_player_vehicle(lp), None);
                        }
                    } else {
                        assert_eq!(lp.common.lv.bodies.carts.iter().len(), 1);
                        assert_eq!(cart(lp, 71).tick_count, 10);
                        assert_ne!(entity_base(lp, 71).position(), start);
                        assert_eq!(cart(lp, 71).fall_distance.to_bits(), 0.0_f64.to_bits());
                        if ridden {
                            assert_eq!(game.side_player_vehicle(lp), Some(71));
                            assert!(game.tick_cart_riding(lp, Keys::default()));
                        } else {
                            tick_all_carts(game, lp);
                        }
                        assert_eq!(cart(lp, 71).tick_count, 11);
                        // A burning arrow cannot explode this unprimed cart, but
                        // MinecartTNT.hurtServer still forwards its ordinary damage.
                        let before = cart(lp, 71).damage;
                        let key = entity_key(lp, 71).unwrap();
                        game.arrow_hits_cart(lp, key, 1.0, Vec3::ZERO, true, false, None, None);
                        assert_eq!(cart(lp, 71).damage, before + 10.0);
                    }
                })
            });
        }
    }
}

#[test]
#[ignore = "daily"]
fn terminal_vehicle_damage_and_native_removal_retire_residency() {
    for cart_case in [false, true] {
        for mode in 0..3 {
            super::super::native_entity_refs::tests::with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    lp.lv.chunk_ticking.tickets.update(None);
                    game.summon_with_nbt(
                        lp,
                        if cart_case {
                            "minecraft:minecart"
                        } else {
                            "minecraft:oak_boat"
                        },
                        [0.5, 70.0, 0.5],
                        "{}",
                    )
                    .unwrap();
                    let id = if cart_case {
                        cart_ids(lp)[0]
                    } else {
                        let (boat_key, _) = lp.common.lv.bodies.boats.iter().next().unwrap();
                        lp.common.lv.store.base(boat_key).unwrap().id.get()
                    };
                    assert!(entity_key(lp, id).is_some());
                    let key = entity_key(lp, id).unwrap();
                    if mode == 0 {
                        if cart_case {
                            game.hurt_cart(
                            lp, key,
                            5.0,
                            true,
                            false,
                            sunrise_gameplay::game::server_side::minecarts_server::CartHit::default(
                            ),
                        );
                        } else {
                            assert!(game.hurt_boat(lp, key, 5.0, true));
                        }
                    } else {
                        let entity = game.entity(lp, id).unwrap();
                        assert!(game.entity_remove(
                            lp,
                            entity,
                            if mode == 1 {
                                mod_api::RemovalReason::Discarded
                            } else {
                                mod_api::RemovalReason::Killed
                            }
                        ));
                        game.native_removals_flush(lp);
                    }
                    assert_vehicle_residency_retired(lp, id);
                });
            });
        }
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
