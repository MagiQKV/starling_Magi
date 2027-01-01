use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn eligible_trader_llama_delay_advances_in_actual_no_ai_tick() {
    let root = crate::prepared_test_root::prepared_root(&[&[
        "entity-types.json",
        "movement-properties.nbt",
        "sunrise-resources.json",
        "facts.json",
        "block-tags.json",
    ]]);
    let mut differences = Vec::new();
    let ran = crate::mobs::world::with_resource_test_world(
        &root,
        &[],
        true,
        true,
        |_, _| {},
        |w, types| {
            let kind = Arc::new(types.types["minecraft:trader_llama"].clone());
            let fresh = || {
                let mut mob = Mob::new(kind.clone(), 0.0);
                let mob_base = crate::mobs::living::test_base(&mob, 1, Vec3::new(4.5, 200.0, 4.5));
                let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
                mob_synced.set_no_ai(true);
                mob_synced.set_no_gravity(true);
                mob_synced.set_silent(true);
                mob.extra.ints[0] = 5;
                (mob, mob_base, mob_synced)
            };

            let mut trader = Mob::new(
                Arc::new(types.types["minecraft:wandering_trader"].clone()),
                0.0,
            );

            let trader_base =
                crate::mobs::living::test_base(&trader, 50, Vec3::new(30.5, 200.0, 30.5));
            let trader_synced = MobSyncedWork::for_mob(&trader, None);
            trader.extra.ints[5] = 13;
            let cow = Mob::new(Arc::new(types.types["minecraft:cow"].clone()), 0.0);
            let cow_base = crate::mobs::living::test_base(&cow, 51, Vec3::new(40.5, 200.0, 40.5));
            let cow_synced = MobSyncedWork::for_mob(&cow, None);
            let seen = [
                trader.seen(
                    &trader_base,
                    trader_synced.read(),
                    &crate::mobs::EmptyRides,
                    None,
                    &crate::items::Items::empty(),
                ),
                cow.seen(
                    &cow_base,
                    cow_synced.read(),
                    &crate::mobs::EmptyRides,
                    None,
                    &crate::items::Items::empty(),
                ),
            ];
            assert_eq!(seen[0].delay, 13);
            let view = MobWorld {
                side: crate::motion::dry_side(),
                variant_tables: None,
                others: &seen,
                ..w.clone()
            };
            for guard in [
                "tame",
                "persistent",
                "age-lock",
                "rider",
                "other-mob-leash",
                "player-leash",
            ] {
                let (mut mob, mob_base, mut mob_synced) = fresh();
                match guard {
                    "tame" => mob.extra.tame = true,
                    "persistent" => mob.persistent = true,
                    "age-lock" => {
                        mob_synced.set_age_locked(true);
                    }
                    "rider" => mob.rider = Some(super::super::equine::Rider::default()),
                    "other-mob-leash" => {
                        mob.extra.leash = Some(super::super::leash::Holder::Mob(51))
                    }
                    "player-leash" => mob.extra.leash = Some(super::super::leash::Holder::Player),
                    _ => unreachable!(),
                }
                super::super::caravan::trader_llama_tick(&mut mob, &mut mob_synced, &view);
                assert_eq!(mob.extra.ints[0], 5, "{guard}");
                assert!(
                    !mob_base.is_removed() && mob_synced.pending_removal().is_none(),
                    "{guard}"
                );
            }
            let (mut linked, _, mut linked_synced) = fresh();
            linked.extra.leash = Some(super::super::leash::Holder::Mob(50));
            super::super::caravan::trader_llama_tick(&mut linked, &mut linked_synced, &view);
            assert_eq!(linked.extra.ints[0], 12, "trader delay minus one");

            for initial in [0, 5, 47999] {
                let (mut mob, mut mob_base, mut mob_synced) = fresh();
                mob.extra.ints[0] = initial;
                mob_synced.set_health(mob.attrs.max_health - 2.0);
                let health = mob_synced.health();
                let steps = if initial == 0 { 1 } else { 5 };
                for elapsed in 1..=steps {
                    let mut expected_random = mob.random.clone();
                    expected_random.next_int_bound(1000).unwrap(); // Existing Mob.baseTick ambient draw only.
                    let mut test_level = crate::health::TestLevel::new(0);
                    let mut events = Vec::new();
                    let old_pos = mob.server_old().pos;
                    tick(
                        &mut MobTurn {
                            mob: &mut mob,
                            base: &mut mob_base,
                            synced: &mut mob_synced,
                        },
                        old_pos,
                        w,
                        &mut test_level.level(),
                        &mut events,
                    );
                    assert_eq!(mob_base.tick_count, elapsed as u32, "actual tick reached");
                    assert_eq!(
                        mob_synced.health(),
                        health,
                        "NoAI must not run unrelated llama healing"
                    );
                    assert_eq!(
                        mob.random.state(),
                        expected_random.state(),
                        "NoAI must not add the healing draw"
                    );
                    let expected = initial - elapsed;
                    let removed = mob_base.is_removed() || mob_synced.pending_removal().is_some();
                    if mob.extra.ints[0] != expected || removed != (expected <= 0) {
                        differences.push((initial, elapsed, expected, mob.extra.ints[0], removed));
                    }
                }
            }
            // The normal-AI caller already reaches the same timer.
            let (mut normal, mut normal_base, mut normal_synced) = fresh();
            normal_synced.set_no_ai(false);
            normal_synced.set_health(normal.attrs.max_health);
            let mut events = Vec::new();
            let old_pos = normal.server_old().pos;
            tick(
                &mut MobTurn {
                    mob: &mut normal,
                    base: &mut normal_base,
                    synced: &mut normal_synced,
                },
                old_pos,
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
            assert_eq!(normal.extra.ints[0], 4);
        },
    );
    assert!(
        ran,
        "prepared resources must actually admit the mob tick world"
    );
    assert!(
        differences.is_empty(),
        "NoAI trader timer mismatch: {differences:?}"
    );
}
