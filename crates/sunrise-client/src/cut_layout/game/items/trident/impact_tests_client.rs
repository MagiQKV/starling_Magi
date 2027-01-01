use crate::game::server_side::trident::impact_tests::{aim_trident_at_wall, trident_key};
use mod_api::EntityId;
use std::sync::atomic::Ordering;
use sunrise_core::geometry::Vec3;
use sunrise_core::random::{EntityRandom, LegacyRandom};
use sunrise_sim::entities::arrows::Pickup;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};
use sunrise_sim::thrown_trident::ThrownTrident;
use {
    crate::game::server_side::native_projectiles::impact_probe::Action,
    crate::game::server_side::native_projectiles::impact_probe::with_probe,
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
};

#[test]
#[ignore = "daily"]
fn a_discarded_trident_does_not_apply_its_captured_impact() {
    const CASE: &str = "SUNRISE_TRIDENT_DISCARD_CASE";
    if run_fresh_cases(
        "cut_layout::game::client_side::trident_client::impact_tests::a_discarded_trident_does_not_apply_its_captured_impact",
        CASE,
        &["block", "entity"],
    ) {
        return;
    }
    let pig = std::env::var(CASE).as_deref() == Ok("entity");
    // Probe returns Continue. A live hit would stick in the block or damage the pig.
    with_probe(Action::Discard, true, |game, observed| {
        game.with_turn(|game, lp| {
            if pig {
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
            let water = game
                .pack
                .assets
                .registry
                .default_state("minecraft:water")
                .unwrap();
            lp.common.lv.world.set(1, 64, 0, water).unwrap();
            let at = Vec3::new(0.5, 64.5, 0.5);
            let mut base = EntityBase::new(
                EntityId::new(71).unwrap(),
                mod_api::__private::entity_types::TRIDENT,
                [0, 0, 0, 71],
                at,
                DEFAULT_MAX_AIR,
            );
            base.velocity = Vec3::new(4.0, 0.0, 0.0);
            let mut t = ThrownTrident::remote(at, 0.0, 0.0);
            t.fire_ticks = 100;
            t.owner = 7;
            t.left_owner = true;
            t.loyalty = 1;
            t.pickup = Pickup::Allowed;
            game.spawn_trident(lp, base, t, EntityRandom::own(LegacyRandom::new(0)));
            let handle = game.entity(lp, 71).unwrap();
            game.native_joins_skip(lp);
            game.start_audio_capture();
            game.tick_entities_walk(lp, true).unwrap();
            assert!(game.entity_position(lp, handle).is_none());
            let key = trident_key(lp).unwrap();
            assert_eq!(lp.common.lv.bodies.tridents.get(key).unwrap().fire_ticks, 0);
            game.native_leaves_flush(lp);
            game.tick_entities_walk(lp, true).unwrap();
            game.native_leaves_flush(lp);
            assert!(lp.common.lv.bodies.tridents.iter().len() == 0);
            assert!(lp.common.lv.bodies.items.is_empty());
            assert_eq!(*observed.leaves.lock().unwrap(), [71]);
            assert_eq!(observed.lands.load(Ordering::Relaxed), 0);
            assert_eq!(observed.deaths.load(Ordering::Relaxed), 0);
            let hits = observed.hits.lock().unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].projectile, 71);
            assert_eq!(hits[0].kind, "minecraft:trident");
            assert_eq!(hits[0].entity, pig.then_some(72));
            assert_eq!(hits[0].projectile_pos, hits[0].at);
            if pig {
                let pig_key = lp
                    .common
                    .lv
                    .store
                    .by_id(EntityId::new(72).unwrap())
                    .unwrap()
                    .entity_key()
                    .unwrap();
                let pig_health = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, pig_key)
                    .unwrap()
                    .health();
                assert_eq!(pig_health, 10.0);
            } else {
                assert_eq!(hits[0].block, [2, 64, 0]);
            }
            let sounds = &game.server.pending_sounds;
            assert_eq!(
                sounds
                    .iter()
                    .filter(|sound| { sound.event == "minecraft:entity.generic.extinguish_fire" })
                    .count(),
                1
            );
            assert!(sounds.iter().all(|sound| {
                !matches!(
                    sound.event.as_str(),
                    "minecraft:item.trident.hit"
                        | "minecraft:item.trident.hit_ground"
                        | "minecraft:item.trident.return"
                )
            }));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_refused_trident_contact_keeps_the_contact_and_finishes_the_tick() {
    const CASE: &str = "SUNRISE_TRIDENT_REFUSAL_CASE";
    if run_fresh_cases(
        "cut_layout::game::client_side::trident_client::impact_tests::a_refused_trident_contact_keeps_the_contact_and_finishes_the_tick",
        CASE,
        &["cancel", "clear"],
    ) {
        return;
    }
    let action = if std::env::var(CASE).as_deref() == Ok("cancel") {
        Action::Cancel
    } else {
        Action::ClearBlockOnImpact
    };
    with_probe(action, true, |game, observed| {
        game.with_turn(|game, lp| {
            let handle = aim_trident_at_wall(game, lp);
            game.start_audio_capture();
            game.tick_entities_walk(lp, true).unwrap();
            let hits = observed.hits.lock().unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].at, [2.0, 64.5, 0.5]);
            assert_eq!(game.entity_position(lp, handle), Some([2.0, 64.5, 0.5]));
            let key = trident_key(lp).unwrap();
            let live = lp.common.lv.bodies.tridents.get(key).unwrap();
            assert_eq!(
                lp.common.lv.store.base(key).unwrap().velocity,
                Vec3::new(4.0 * f64::from(0.99_f32), -0.05, 0.0)
            );
            assert_eq!(live.shake, 0);
            assert!(!live.in_ground);
            assert!(live.has_been_shot, "base tick still ran");
            assert_eq!(observed.lands.load(Ordering::Relaxed), 0);
            assert!(!game.server.pending_sounds.iter().any(|sound| matches!(
                sound.event.as_str(),
                "minecraft:item.trident.hit" | "minecraft:item.trident.hit_ground"
            )));
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
