use super::*;
use crate::mobs::warden::{Pose, set_pose};
use crate::mobs::world::{test_player, with_prepared_test_world};

#[test]
#[ignore = "daily"]
fn a_warden_in_the_ground_does_not_take_collision_pushes() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    with_prepared_test_world(&[], |world, types| {
        let mob = |id, kind: &str, x| {
            let m = Mob::new(std::sync::Arc::new(types.types[kind].clone()), 0.0);
            let base = crate::mobs::living::test_base(&m, id, Vec3::new(x, 64.0, 0.5));
            let synced = MobSyncedWork::for_mob(&m, None);
            (m, base, synced)
        };
        for pose in [Pose::Emerging, Pose::Digging, Pose::Standing] {
            let (mut warden, mut warden_base, mut warden_synced) = mob(1, "minecraft:warden", 0.5);
            set_pose(&mut warden, &warden_base, pose);
            let standing = pose == Pose::Standing;
            assert_eq!(
                warden.pushable(
                    warden_synced.read(),
                    warden_base.id.get(),
                    &crate::mobs::EmptyRides
                ),
                standing,
                "{pose:?}"
            );
            assert_eq!(
                warden
                    .seen(
                        &warden_base,
                        warden_synced.read(),
                        &crate::mobs::EmptyRides,
                        None,
                        &crate::items::Items::empty()
                    )
                    .pushable,
                standing,
                "{pose:?}"
            );

            // The warden's tick: an overlapping mob must not move it.
            let (mut cow, mut cow_base, mut cow_synced) = mob(2, "minecraft:cow", 1.0);
            let others = [cow.seen(
                &cow_base,
                cow_synced.read(),
                &crate::mobs::EmptyRides,
                None,
                &crate::items::Items::empty(),
            )];
            let mut w = world.clone();
            w.others = &others;
            let mut events = Vec::new();
            push_entities(
                &mut warden,
                &mut warden_base,
                &mut warden_synced,
                &w,
                level,
                &mut events,
            );
            assert_eq!(warden_base.velocity.x != 0.0, standing, "mob: {pose:?}");
            // Non-pushable is not an early return: it still pushes others.
            assert!(events.iter().any(|e| matches!(
                e,
                MobEvent::Push {
                    target: Who::Mob(2),
                    ..
                }
            )));

            // The other mob's tick: the warden's Seen must exclude it.
            let others = [warden.seen(
                &warden_base,
                warden_synced.read(),
                &crate::mobs::EmptyRides,
                None,
                &crate::items::Items::empty(),
            )];
            w.others = &others;
            events.clear();
            push_entities(
                &mut cow,
                &mut cow_base,
                &mut cow_synced,
                &w,
                level,
                &mut events,
            );
            let pushes_warden = events.iter().any(|e| {
                matches!(
                    e,
                    MobEvent::Push {
                        target: Who::Mob(1),
                        ..
                    }
                )
            });
            assert_eq!(pushes_warden, standing, "other tick: {pose:?}");

            // The player branch of the warden's tick has its own target path.
            w.others = &[];
            w.player = Some(test_player(Vec3::new(1.0, 64.0, 0.5)));
            warden_base.velocity = Vec3::ZERO;
            events.clear();
            push_entities(
                &mut warden,
                &mut warden_base,
                &mut warden_synced,
                &w,
                level,
                &mut events,
            );
            assert_eq!(warden_base.velocity.x != 0.0, standing, "player: {pose:?}");
        }
    });
}
