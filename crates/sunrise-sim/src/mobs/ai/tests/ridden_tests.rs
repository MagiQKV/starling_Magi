use super::*;
use crate::mobs::world::with_prepared_test_world;

/// #2920: a saddled horse ridden forward, ticked on the server; with `client` its rider's client moves it (`travelRidden` without `canSimulateMovement`): it only turns to the rider's look and stops.
fn ridden(client: bool) -> (Mob, EntityBase, MobSyncedWork) {
    let mut out = None;
    with_prepared_test_world(&[], |w, types| {
        let kind = std::sync::Arc::new(types.types["minecraft:horse"].clone());
        let mut m = Mob::new(kind, 0.0);
        let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
        let mut synced = MobSyncedWork::for_mob(&m, None);
        m.set_saddle(Some(crate::items::ItemStack::new("minecraft:saddle", 1)));
        m.persistent = true;
        m.rider = Some(super::super::equine::Rider {
            forward: 1.0,
            yaw: 90.0,
            client,
            ..Default::default()
        });
        let (mut test_level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
        let level = &mut test_level.level();
        for _ in 0..5 {
            let old_pos = m.server_old().pos;
            tick(
                &mut MobTurn {
                    mob: &mut m,
                    base: &mut base,
                    synced: &mut synced,
                },
                old_pos,
                w,
                level,
                &mut events,
            );
        }
        out = Some((m, base, synced));
    });
    out.unwrap()
}

#[test]
#[ignore = "daily"]
fn the_server_leaves_a_horse_to_its_riders_client() {
    let (_, moved_base, _) = ridden(false);
    // The host's own ride: the horse walks west and falls through the air.
    assert!(moved_base.position().x < 0.4, "{:?}", moved_base.position());
    assert!(
        moved_base.position().y < 64.0,
        "{:?}",
        moved_base.position()
    );
    let (_held, held_base, _) = ridden(true);
    assert_eq!(held_base.position(), Vec3::new(0.5, 64.0, 0.5));
    assert_eq!(held_base.velocity, Vec3::ZERO);
    assert_eq!(held_base.yaw, 90.0, "tickRidden still turns it");
}
