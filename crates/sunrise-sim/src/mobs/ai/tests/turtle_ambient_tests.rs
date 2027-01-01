use super::*;
use std::sync::Arc;

fn turtle() -> (Mob, EntityBase, MobSyncedWork) {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:turtle".into();
    k.species = Species::Turtle;
    let m = Mob::new(kind, 0.0);
    let base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
    let synced = MobSyncedWork::for_mob(&m, None);
    (m, base, synced)
}

/// `Turtle.getAmbientSound`: land ambient only for an adult on the ground and out of water.
#[test]
fn a_turtle_is_silent_in_water_in_the_air_and_as_a_baby() {
    let (m, mut base, _) = turtle();
    base.flags.set(BaseFlags::ON_GROUND, true);
    assert!(!turtle_ambient_silent(&m, &base));
    base.flags.set(BaseFlags::ON_GROUND, false);
    assert!(turtle_ambient_silent(&m, &base));
    base.flags.set(BaseFlags::ON_GROUND, true);
    base.flags.insert(BaseFlags::IN_WATER);
    assert!(turtle_ambient_silent(&m, &base));
}
