//! Observable fire state, sounds and ordered random draws through typed handles.
#![cfg(test)]
use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::{
    geometry::Vec3,
    random::{EntityRandom, LegacyRandom, RandomSource},
};
use sunrise_gameplay::game::native_entity_refs::tests::with_resident_game;
use sunrise_gameplay::game::native_guest_turn_tests::with_resident_guests;
use sunrise_items::items::ItemStack;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
};
use sunrise_sim::{
    entities::{ArmorStand, ItemEntity},
    mobs::{Mob, MobEvent},
    motion::PlayerMotion,
};

// java.util.Random(1234): first floats .6465821266174316, .2597898840904236,
// then .9513576626777649. Java float arithmetic gives pitch bits 0x3fe09a90.
const FIRST: f32 = 0.6465821;
const THIRD: f32 = 0.95135766;
const PITCH: u32 = 0x3fe09a90;

#[test]
#[ignore = "daily"]
fn extinguish_fire_uses_mob_kind_immunity_and_own_random_unlike_silent_clear() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            let mob = Mob::new(kind, 0.0);
            let base = EntityBase::new(
                EntityId::new(21).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 21],
                Vec3::new(3.0, 64.0, 5.0),
                DEFAULT_MAX_AIR,
            );
            let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
            let entity = game.entity(lp, 21).unwrap();
            for (ticks, immune) in [(72, false), (0, false), (-12, false), (72, true)] {
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                Arc::make_mut(&mut mob.kind).flags.fire_immune = immune;
                mob.random = LegacyRandom::new(1234);
                mob.outbox.clear();
                assert!(entity.set_remaining_fire_ticks(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    ticks
                ));
                assert!(entity.extinguish_fire(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
                assert_eq!(
                    entity.fire_ticks(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ticks.min(0))
                );
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                if ticks > 0 && !immune {
                    assert_eq!(mob.outbox.len(), 1);
                    let MobEvent::Sound(event, at, volume, pitch) = &mob.outbox[0] else {
                        panic!("expected extinguish sound");
                    };
                    assert_eq!(*event, "entity.generic.extinguish_fire");
                    assert_eq!(*at, [3.0, 64.0, 5.0]);
                    assert_eq!(*volume, 0.7);
                    assert_eq!(pitch.to_bits(), PITCH);
                    assert_eq!(mob.random.next_float(), THIRD);
                } else {
                    assert!(mob.outbox.is_empty());
                    assert_eq!(mob.random.next_float(), FIRST);
                }
            }
            let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
            Arc::make_mut(&mut mob.kind).flags.fire_immune = false;
            mob.random = LegacyRandom::new(1234);
            mob.outbox.clear();
            assert!(entity.set_remaining_fire_ticks(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                72
            ));
            assert!(
                entity
                    .clear_fire(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
            );
            assert_eq!(
                entity.fire_ticks(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0)
            );
            assert!(lp.common.lv.bodies.mobs.get(key).unwrap().outbox.is_empty());
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .unwrap()
                    .random
                    .next_float(),
                FIRST
            );
            lp.common.lv.bodies.mobs = Default::default();
            assert!(
                !entity.extinguish_fire(&mut sunrise_gameplay::game::server_side::ServerAt {
                    g: game,
                    lp
                })
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn extinguish_fire_preserves_player_guest_stand_and_item_sound_routes() {
    with_resident_guests(|game| {
        game.with_turn(|game, lp| {
            let at = Vec3::new(3.0, 64.0, 5.0);
            let mut body = PlayerMotion::new(game.motion, at);
            body.entity_id = 7;
            game.hold_console_body(lp, Box::new(body));
            // The joined-guest fixture starts before its lazy motion body exists.
            game.for_player(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Guest(12),
                |_, _lp| {},
            )
            .unwrap();
            let stand_base = EntityBase::new(
                EntityId::new(22).unwrap(),
                mod_api::__private::resolved_entity_type_key("minecraft:armor_stand").unwrap(),
                [0, 0, 0, 22],
                at,
                DEFAULT_MAX_AIR,
            );
            game.admit_new_armor_stand(lp, stand_base, ColdBase::new(), ArmorStand::new(at, 0.0));
            let item = ItemEntity::new(ItemStack::new("minecraft:stone", 1), at, 0.0);
            let item_bounds = item.bounds_at(at);
            let item_key = sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
                game,
                lp,
                EntityBase::new(
                    EntityId::new(23).unwrap(),
                    mod_api::__private::entity_types::ITEM,
                    [0, 0, 0, 23],
                    at,
                    DEFAULT_MAX_AIR,
                ),
                ColdBase::new(),
                item_bounds,
                FamilyBody::for_kind(mod_api::__private::entity_types::ITEM),
                &[],
                true,
                move |bodies, key| {
                    bodies.items.insert(key, item);
                },
            )
            .unwrap();
            for (id, source) in [(7, 7), (12, 7), (22, 6), (23, 8)] {
                let entity = game.entity(lp, id).unwrap();
                for ticks in [72, 0, -12] {
                    assert!(
                        entity.set_remaining_fire_ticks(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            ticks
                        ),
                        "entity {id}, ticks {ticks}"
                    );
                    game.server.effect_rng = LegacyRandom::new(1234);
                    *lp.common.lv.store.random_mut(item_key).unwrap() =
                        EntityRandom::own(LegacyRandom::new(1234));
                    game.start_audio_capture();
                    let actor = game.server.players.actor_conn();
                    assert!(entity.extinguish_fire(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    ));
                    assert_eq!(game.server.players.actor_conn(), actor);
                    assert_eq!(
                        entity.fire_ticks(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(ticks.min(0))
                    );
                    let captured = &game.server.pending_sounds;
                    if ticks > 0 {
                        assert_eq!(captured.len(), 1);
                        let sound = &captured[0];
                        assert_eq!(sound.event, "minecraft:entity.generic.extinguish_fire");
                        assert_eq!(sound.position, [3.0, 64.0, 5.0]);
                        assert_eq!(sound.source, source);
                        assert_eq!(sound.volume, 0.7);
                        assert_eq!(sound.pitch.to_bits(), PITCH);
                    } else {
                        assert!(captured.is_empty());
                    }
                    assert_eq!(
                        game.server.effect_rng.next_float(),
                        if ticks > 0 && id != 23 { THIRD } else { FIRST }
                    );
                    assert_eq!(
                        lp.common
                            .lv
                            .store
                            .random_mut(item_key)
                            .unwrap()
                            .next_float(),
                        if ticks > 0 && id == 23 { THIRD } else { FIRST }
                    );
                }
            }
            let entity = game.entity(lp, 23).unwrap();
            lp.common.lv.bodies.items.get_mut(item_key).unwrap().stack =
                ItemStack::new("minecraft:netherite_ingot", 1);
            assert!(entity.set_remaining_fire_ticks(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                72
            ));
            *lp.common.lv.store.random_mut(item_key).unwrap() =
                EntityRandom::own(LegacyRandom::new(1234));
            game.server.effect_rng = LegacyRandom::new(1234);
            game.start_audio_capture();
            assert!(
                entity.extinguish_fire(&mut sunrise_gameplay::game::server_side::ServerAt {
                    g: game,
                    lp
                })
            );
            assert_eq!(lp.common.lv.store.base(item_key).unwrap().fire_ticks, 0);
            assert!(game.server.pending_sounds.is_empty());
            assert_eq!(
                lp.common
                    .lv
                    .store
                    .random_mut(item_key)
                    .unwrap()
                    .next_float(),
                FIRST
            );
            assert_eq!(game.server.effect_rng.next_float(), FIRST);
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
