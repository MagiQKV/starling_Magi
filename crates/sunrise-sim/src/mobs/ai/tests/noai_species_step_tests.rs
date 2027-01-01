use super::*;
use std::sync::Arc;

/// `Bee.aiStep`, `WanderingTrader.aiStep`, `Guardian.aiStep` and `Camel.tick` run without AI: one tick counts a NoAI bee's `CannotEnterHiveTicks` and a trader's `DespawnDelay` down, flops a guardian on land, and stands a camel sitting in water up (vanilla 26.3, #2658).
#[test]
#[ignore = "daily"]
fn noai_mobs_still_run_their_own_ai_step() {
    crate::mobs::world::with_prepared_built_test_world(
        &[],
        |world, registry| {
            for cx in 0..2 {
                world
                    .chunks
                    .insert((cx, 0), Arc::new(crate::chunk::Chunk::empty(cx, 0)));
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            let water = registry.default_state("minecraft:water").unwrap();
            for x in 0..32 {
                for z in 0..16 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
            world.set(24, 64, 8, water).unwrap();
        },
        |w, types| {
            let mob = |id: &str, x: f64| {
                let kind = Arc::new(types.types[id].clone());
                let mut m = Mob::new(kind, 0.0);
                m.persistent = true;
                let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(x, 64.0, 8.5));
                base.flags.insert(BaseFlags::ON_GROUND);
                let mut synced = MobSyncedWork::for_mob(&m, None);
                synced.set_no_ai(true);
                (m, base, synced)
            };
            let (mut level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
            let (mut bee, mut bee_base, mut bee_synced) = mob("minecraft:bee", 2.5);
            super::super::bee::st(&mut bee).stay_out_of_hive = 20;
            let old_pos = bee.server_old().pos;
            assert!(tick(
                &mut MobTurn {
                    mob: &mut bee,
                    base: &mut bee_base,
                    synced: &mut bee_synced,
                },
                old_pos,
                w,
                &mut level.level(),
                &mut events
            ));
            assert_eq!(super::super::bee::get(&bee).unwrap().stay_out_of_hive, 19);

            let (mut trader, mut trader_base, mut trader_synced) =
                mob("minecraft:wandering_trader", 8.5);
            trader.extra.ints[5] = 20;
            let old_pos = trader.server_old().pos;
            assert!(tick(
                &mut MobTurn {
                    mob: &mut trader,
                    base: &mut trader_base,
                    synced: &mut trader_synced,
                },
                old_pos,
                w,
                &mut level.level(),
                &mut events
            ));
            assert_eq!(trader.extra.ints[5], 19);

            let (mut guardian, mut guardian_base, mut guardian_synced) =
                mob("minecraft:guardian", 14.5);
            let old_pos = guardian.server_old().pos;
            assert!(tick(
                &mut MobTurn {
                    mob: &mut guardian,
                    base: &mut guardian_base,
                    synced: &mut guardian_synced,
                },
                old_pos,
                w,
                &mut level.level(),
                &mut events
            ));
            assert_eq!(guardian_base.velocity.y, 0.5);
            assert!(!guardian_base.flags.contains(BaseFlags::ON_GROUND));

            let (mut camel, mut camel_base, mut camel_synced) = mob("minecraft:camel", 24.5);
            camel.extra.camel_sitting = true;
            let old_pos = camel.server_old().pos;
            assert!(tick(
                &mut MobTurn {
                    mob: &mut camel,
                    base: &mut camel_base,
                    synced: &mut camel_synced,
                },
                old_pos,
                w,
                &mut level.level(),
                &mut events
            ));
            assert!(camel_base.flags.contains(BaseFlags::IN_WATER));
            assert!(!super::super::camel::sitting(&camel));
        },
    );
}

/// A saved NoAI bee with an extreme hive and anger deadline ticks without overflowing.
#[test]
#[ignore = "daily"]
fn a_saved_noai_bee_with_extreme_hive_and_anger_ticks() {
    use sunrise_core::nbt::Tag;
    crate::mobs::world::with_prepared_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:bee"].clone());
        let fresh = Mob::new(kind.clone(), 0.0);
        let mut fresh_base = crate::mobs::living::test_base(&fresh, 1, Vec3::ZERO);
        let fresh_synced = MobSyncedWork::for_mob(&fresh, None);
        fresh_base.uuid = [1, 2, 3, 4];
        let mut saved = crate::entity_nbt::mob_to_nbt(
            &fresh,
            &fresh_base,
            fresh_synced.read(),
            None,
            None,
            |_| None,
            &Default::default(),
        );
        let Tag::Compound(map) = &mut saved else {
            panic!("a mob saves a compound");
        };
        map.insert("NoAI".into(), Tag::Byte(1));
        map.insert(
            "hive_pos".into(),
            Tag::IntArray(vec![i32::MIN, 64, i32::MIN]),
        );
        map.insert("anger_end_time".into(), Tag::Long(i64::MAX));
        let mob_types = super::super::HashMap::from([(kind.id.clone(), kind)]);
        let (mut bee_base, mut bee, mut bee_synced) =
            crate::entity_nbt::mob_from_nbt(&saved, &mob_types, 1, None).unwrap();
        assert!(bee_synced.no_ai());
        bee_base.tick_count = 19;
        let mut w = w.clone();
        w.game_time = -1;
        assert!(super::super::bee::angry(&bee, &w));
        let (mut level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
        let old_pos = bee.server_old().pos;
        assert!(tick(
            &mut MobTurn {
                mob: &mut bee,
                base: &mut bee_base,
                synced: &mut bee_synced,
            },
            old_pos,
            &w,
            &mut level.level(),
            &mut events
        ));
        let b = super::super::bee::get(&bee).unwrap();
        assert_eq!(b.hive, None, "a hive 2^31 blocks away is too far");
        assert_eq!(b.anger_end, i64::MAX);
    });
}

/// A saved `TicksFrozen` at an int extreme thaws with Java's wrapping `Math.max(0, ticks - 2)`.
#[test]
#[ignore = "daily"]
fn a_saved_noai_bee_with_extreme_ticks_frozen_thaws_like_vanilla() {
    use sunrise_core::nbt::Tag;
    crate::mobs::world::with_prepared_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:bee"].clone());
        let mob_types = super::super::HashMap::from([(kind.id.clone(), kind.clone())]);
        for (saved_ticks, thawed) in [(i32::MIN, i32::MAX - 1), (i32::MAX, i32::MAX - 2)] {
            let fresh = Mob::new(kind.clone(), 0.0);
            let mut fresh_base = crate::mobs::living::test_base(&fresh, 1, Vec3::ZERO);
            let fresh_synced = MobSyncedWork::for_mob(&fresh, None);
            fresh_base.uuid = [1, 2, 3, 4];
            let mut saved = crate::entity_nbt::mob_to_nbt(
                &fresh,
                &fresh_base,
                fresh_synced.read(),
                None,
                None,
                |_| None,
                &Default::default(),
            );
            let Tag::Compound(map) = &mut saved else {
                panic!("a mob saves a compound");
            };
            map.insert("NoAI".into(), Tag::Byte(1));
            map.insert("TicksFrozen".into(), Tag::Int(saved_ticks));
            let (mut bee_base, mut bee, mut bee_synced) =
                crate::entity_nbt::mob_from_nbt(&saved, &mob_types, 1, None).unwrap();
            assert!(bee_synced.no_ai());
            assert_eq!(bee_synced.ticks_frozen(), saved_ticks);
            let (mut level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
            let old_pos = bee.server_old().pos;
            tick(
                &mut MobTurn {
                    mob: &mut bee,
                    base: &mut bee_base,
                    synced: &mut bee_synced,
                },
                old_pos,
                w,
                &mut level.level(),
                &mut events,
            );
            assert_eq!(bee_synced.ticks_frozen(), thawed);
        }
    });
}
