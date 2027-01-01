use std::sync::{Arc, Mutex};
use sunrise_gameplay::game::native_entity_refs::tests::{with_game, with_resident_game};
use sunrise_mod_runtime::attachments::{
    AttachmentType, Attachments, HasAttachmentLifetime, Holder, index::AttachmentIndex,
};

// Use the real NBT spawn loader: each spawn files one body under a fresh store id, behind the earlier ones.
macro_rules! spawn_cases {
    ($($name:ident: $kind:literal, $nbt:literal, $($field:ident).+;)*) => {$ (
        #[test]
        #[ignore = "needs prepared resources in SUNRISE_TEST_RESOURCES"]
        fn $name() {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.summon_with_nbt(lp, $kind, [0.5, 70.0, 0.5], $nbt).unwrap();
                    let prefix: Vec<_> = lp.common$(.$field)+.iter().map(|(key, _)| key).collect();
                    assert_eq!(prefix.len(), 1);
                    game.summon_with_nbt(lp, $kind, [4.5, 70.0, 0.5], $nbt).unwrap();
                    let both: Vec<_> = lp.common$(.$field)+.iter().map(|(key, _)| key).collect();
                    assert_eq!(both.len(), 2);
                    assert_eq!(both[0], prefix[0]);
                    let ids: Vec<_> = both
                        .iter()
                        .map(|&key| lp.common.lv.store.base(key).unwrap().id.get())
                        .collect();
                    assert_ne!(ids[0], ids[1]);
                });
            });
        }
    )*};
}

spawn_cases! {
    spawns_mob_bodies: "minecraft:pig", "{}", lv.bodies.mobs;
    spawns_item_bodies: "minecraft:item", "{Item:{id:\"minecraft:stone\",count:1}}", lv.bodies.items;
    spawns_boat_bodies: "minecraft:oak_boat", "{}", lv.bodies.boats;
    spawns_cart_bodies: "minecraft:minecart", "{}", lv.bodies.carts;
    spawns_stand_bodies: "minecraft:armor_stand", "{}", lv.bodies.armor_stands;
    spawns_tnt_bodies: "minecraft:tnt", "{fuse:80s}", lv.bodies.tnts;
    spawns_falling_bodies: "minecraft:falling_block", "{BlockState:{Name:\"minecraft:sand\"},Time:1}", lv.bodies.falling;
    spawns_orb_bodies: "minecraft:experience_orb", "{Value:3s}", lv.bodies.orbs;
    spawns_projectile_bodies: "minecraft:arrow", "{}", lv.bodies.projectiles;
    spawns_rocket_bodies: "minecraft:firework_rocket", "{LifeTime:20}", lv.bodies.rockets;
    spawns_trident_bodies: "minecraft:trident", "{}", lv.bodies.tridents;
}

static VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "restore_lifetime",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync_codec: None,
};

#[test]
#[ignore = "daily"]
fn two_boats_keep_both_owners_bound_and_old_batches_immutable() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let index = Arc::new(Mutex::new(AttachmentIndex::default()));
            let key = ("test".into(), "restore_lifetime".into());
            let mut values = Attachments::default();
            game.summon_with_nbt(lp, "minecraft:oak_boat", [0.5, 70.0, 0.5], "{}")
                .unwrap();
            let original_key = lp.common.lv.bodies.boats.iter().next().unwrap().0;
            let original = lp.common.lv.store.base(original_key).unwrap().id.get();
            let holder = game.entity(lp, original).unwrap();
            VALUE
                .set(&mut values, Holder::Entity(original), 10)
                .unwrap();
            let boat = lp.common.lv.bodies.boats.get_mut(original_key).unwrap();
            boat.attachment_lifetime().bind(&mut values, &index, holder);
            let registration = boat.attachment_lifetime().registration().unwrap();
            let before = index.lock().unwrap().snapshot(&key);
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            game.summon_with_nbt(lp, "minecraft:oak_boat", [4.5, 70.0, 0.5], "{}")
                .unwrap();
            let spawned_key = lp
                .common
                .lv
                .bodies
                .boats
                .iter()
                .map(|(k, _)| k)
                .find(|&k| k != original_key)
                .unwrap();
            let spawned = lp.common.lv.store.base(spawned_key).unwrap().id.get();
            let holder = game.entity(lp, spawned).unwrap();
            let mut spawned_values = Attachments::default();
            VALUE
                .set(&mut spawned_values, Holder::Entity(spawned), 20)
                .unwrap();
            let boat = lp.common.lv.bodies.boats.get_mut(spawned_key).unwrap();
            boat.attachment_lifetime()
                .bind(&mut spawned_values, &index, holder);
            let spawn_registration = boat.attachment_lifetime().registration().unwrap();
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .boats
                    .iter()
                    .map(|(k, _)| lp.common.lv.store.base(k).unwrap().id.get())
                    .collect::<Vec<_>>(),
                [original, spawned]
            );
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 2);
            for (k, expected) in [
                (original_key, registration),
                (spawned_key, spawn_registration),
            ] {
                let actual = lp
                    .common
                    .lv
                    .bodies
                    .boats
                    .get_mut(k)
                    .unwrap()
                    .attachment_lifetime()
                    .registration()
                    .unwrap();
                assert!(expected.same_registration(&actual));
            }
            assert_eq!(VALUE.get(&mut values, Holder::Entity(original)), Ok(10));
            assert_eq!(
                VALUE.get(&mut spawned_values, Holder::Entity(spawned)),
                Ok(20)
            );
            VALUE
                .set(&mut values, Holder::Entity(original), 30)
                .unwrap();
            let after = index.lock().unwrap().snapshot(&key);
            assert_eq!(after.len(), 2);
            drop(lp.common.lv.bodies.boats.remove(original_key));
            let surviving = index.lock().unwrap().snapshot(&key);
            assert_eq!(surviving.len(), 1);
            assert_eq!(surviving[0].holder, holder);
            assert_eq!(before.len(), 1);
            assert_eq!(before[0].entry.read(&VALUE), Ok(&10));
            assert_eq!(after.len(), 2);
            assert_eq!(
                VALUE.get(&mut spawned_values, Holder::Entity(spawned)),
                Ok(20)
            );
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
