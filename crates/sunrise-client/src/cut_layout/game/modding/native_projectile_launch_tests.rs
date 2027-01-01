//! Owner launch boundary regression with vanilla's deterministic sequence.
#![cfg(test)]
use mod_api::{EntityId, Identifier};
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_gameplay::game::native_entity_refs::tests::with_resident_game;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::Mob;
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

fn projectile_of(lp: &ServerTurn, id: EntityId) -> (&EntityBase, &Projectile) {
    let key = lp.common.lv.store.by_id(id).unwrap().entity_key().unwrap();
    (
        lp.common.lv.store.base(key).unwrap(),
        lp.common.lv.bodies.projectiles.get(key).unwrap(),
    )
}

#[test]
#[ignore = "daily"]
fn owner_launch_sets_owner_before_insertion_and_uses_projectile_random() {
    // Opt in only in a fresh child; never mutate the parallel parent's environment.
    if sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases(
        "cut_layout::game::server_side::native_projectile_launch_tests::owner_launch_sets_owner_before_insertion_and_uses_projectile_random",
        "SUNRISE_TEST_SEEDS",
        &["1"],
    ) {
        return;
    }
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut mob = Mob::new(kind, 0.0);
            mob.set_server_old_pos(Vec3::new(-0.2, 63.7, 0.4));
            let base = EntityBase::new(
                EntityId::new(21).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 21],
                Vec3::new(0.0, 64.0, 0.0),
                DEFAULT_MAX_AIR,
            );
            game.admit_new_mob(lp, base, ColdBase::new(), mob);
            let source = game.entity(lp, 21).unwrap();
            let owner = game.living(lp, source).unwrap();
            game.entity_uuid(lp, source).unwrap();
            let mut level_before = lp.common.lv.world.random.get().clone();
            let stack = ItemStack::new("minecraft:snowball", 64);
            let eye = game.entity_eye_position(lp, source).unwrap();
            let entity_type = Identifier::parse("minecraft:snowball").unwrap();
            // This thread's next unique seed is 1234 (odd multiplier inverse),
            // independent of world RNG and any draws during resource loading.
            sunrise_level::random_source::set_thread_uniquifier(2709830126447559882).unwrap();
            let shot = game
                .spawn_projectile_from_rotation(lp, owner, &entity_type, &stack, 0.0, 1.5, 1.0)
                .unwrap();
            assert_eq!(game.projectile_owner(lp, shot), Some(source));
            let (base, projectile) = projectile_of(lp, shot.entity().id());
            assert_eq!(projectile.item.as_ref().unwrap().count, 1);
            assert_eq!(stack.count, 64);
            assert_eq!(base.position().y, eye[1] - 0.10000000149011612);
            // Computed with an independent implementation of the documented
            // java.util.Random algorithm, not from the game's output: seed 1234,
            // four next(32) advances for the UUID's two nextLong calls, then
            // twelve advances for the shot's six nextDouble calls. The following
            // double uses advances 17 and 18. Include the owner's inherited motion.
            assert!((base.velocity.x - 0.2103198363925326).abs() < 1e-12);
            assert!((base.velocity.y - 0.3034130508130313).abs() < 1e-12);
            assert!((base.velocity.z - 1.093012354329919).abs() < 1e-12);
            let key = lp
                .common
                .lv
                .store
                .by_id(shot.entity().id())
                .unwrap()
                .entity_key()
                .unwrap();
            let mut random = lp
                .common
                .lv
                .store
                .cold(key)
                .unwrap()
                .random
                .as_ref()
                .unwrap()
                .clone();
            assert_eq!(random.next_double(), 0.9468595742485053);
            assert_eq!(
                lp.common.lv.world.random.get_mut().next_long(),
                level_before.next_long()
            );
            let count = lp.common.lv.bodies.projectiles.iter().len();
            assert!(
                game.spawn_projectile_from_rotation(
                    lp,
                    owner,
                    &entity_type,
                    &stack,
                    0.0,
                    f32::NAN,
                    1.0
                )
                .is_none()
            );
            let unknown = Identifier::parse("test:unknown").unwrap();
            assert!(
                game.spawn_projectile_from_rotation(lp, owner, &unknown, &stack, 0.0, 1.5, 1.0)
                    .is_none()
            );
            assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), count);
            // Flame's projectile_spawned Ignite(100) runs once the snowball is in
            // the level: 100 seconds, 2000 ticks.
            let mut enchanted = stack.clone();
            enchanted.enchant("minecraft:flame", 1);
            let shot = game
                .spawn_projectile_from_rotation(lp, owner, &entity_type, &enchanted, 0.0, 1.5, 1.0)
                .unwrap();
            let (_, projectile) = projectile_of(lp, shot.entity().id());
            assert_eq!(projectile.fire_ticks, 2000);
            assert_eq!(enchanted.count, 64);
            let potion = ItemStack::new("minecraft:splash_potion", 16);
            let potion_type = Identifier::parse("minecraft:splash_potion").unwrap();
            let shot = game
                .spawn_projectile_from_rotation(lp, owner, &potion_type, &potion, 0.0, 1.5, 1.0)
                .unwrap();
            let (_, projectile) = projectile_of(lp, shot.entity().id());
            match &projectile.kind {
                sunrise_sim::projectiles::ProjectileKind::Potion(stack, false) => {
                    assert_eq!(stack.count, 1)
                }
                _ => panic!("expected splash potion payload"),
            }
            assert_eq!(potion.count, 16);
            let wind = Identifier::parse("minecraft:wind_charge").unwrap();
            let wind_stack = ItemStack::new("minecraft:wind_charge", 1);
            let shot = game
                .spawn_projectile_from_rotation(lp, owner, &wind, &wind_stack, 0.0, 1.5, 1.0)
                .unwrap();
            assert_eq!(game.entity_position(lp, shot.entity()).unwrap()[1], eye[1]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn owner_launch_reports_explicit_guest_to_join_listeners() {
    // Opt in only in a fresh child; never mutate the parallel parent process's environment.
    if sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases(
        "cut_layout::game::server_side::native_projectile_launch_tests::owner_launch_reports_explicit_guest_to_join_listeners",
        "SUNRISE_TEST_SEEDS",
        &["1"],
    ) {
        return;
    }
    use mod_api::{EntityJoinLevelEvent, Flow, Hooks, ModEntry, ServerHost};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    struct Observe {
        owners: Arc<Mutex<Vec<Option<u128>>>>,
        cancel: Arc<AtomicBool>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Observe {
        fn entity_join_level(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            if event.kind == "minecraft:snowball" {
                let projectile = host.projectile(event.subject).unwrap();
                let owner = projectile.owner(host).unwrap();
                self.owners.lock().unwrap().push(owner.uuid(host));
                if self.cancel.load(Ordering::Relaxed) {
                    return Flow::Cancel;
                }
            }
            Flow::Continue
        }
    }
    let observed = Arc::new(Mutex::new(Vec::new()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mods = vec![ModEntry::new(
        "observe",
        Box::new(Observe {
            owners: observed.clone(),
            cancel: cancel.clone(),
        }),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                // A mod reaches the shot only in an accessible section.
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                let source = game.entity(lp, 12).unwrap();
                let owner = game.living(lp, source).unwrap();
                let previous_actor = game.server.players.actor_conn();
                let stack = ItemStack::new("minecraft:snowball", 1);
                let kind = Identifier::parse("minecraft:snowball").unwrap();
                let shot = game
                    .spawn_projectile_from_rotation(lp, owner, &kind, &stack, 0.0, 1.5, 1.0)
                    .unwrap();
                assert_eq!(game.projectile_owner(lp, shot), Some(source));
                assert_eq!(game.server.players.actor_conn(), previous_actor);
                assert_eq!(*observed.lock().unwrap(), [Some(12)]);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| {
                        guest.dimension = "minecraft:the_nether".to_owned();
                    })
                    .unwrap();
                let count = lp.common.lv.bodies.projectiles.iter().len();
                let mut before = lp.common.lv.world.random.get().clone();
                sunrise_level::random_source::set_thread_uniquifier(2709830126447559882).unwrap();
                assert!(
                    game.spawn_projectile_from_rotation(lp, owner, &kind, &stack, 0.0, 1.5, 1.0)
                        .is_none()
                );
                assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), count);
                assert_eq!(
                    lp.common.lv.world.random.get_mut().next_long(),
                    before.next_long()
                );
                assert_eq!(
                    sunrise_level::random_source::create().next_double(),
                    0.6465821602909256
                );
                assert_eq!(observed.lock().unwrap().len(), 1);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| {
                        guest.dimension = "minecraft:overworld".to_owned();
                    })
                    .unwrap();
                cancel.store(true, Ordering::Relaxed);
                assert!(
                    game.spawn_projectile_from_rotation(lp, owner, &kind, &stack, 0.0, 1.5, 1.0)
                        .is_none()
                );
                assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), count);
                game.native_joins_flush(lp, false, 0);
                assert_eq!(*observed.lock().unwrap(), [Some(12), Some(12)]);
            });
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
