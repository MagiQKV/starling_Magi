use super::*;
use crate::mobs::{finalize, sensor_scan_tests::kind};
use std::sync::Arc;
use sunrise_core::geometry::Vec3;

fn baby(species: Species, id: &str, speed: f64) -> (Mob, EntityBase, MobSyncedWork) {
    let mut k = kind();
    let km = Arc::make_mut(&mut k);
    km.id = id.into();
    km.species = species;
    km.speed = speed;
    km.attributes = Arc::new(super::super::HashMap::from([(
        "minecraft:movement_speed".to_owned(),
        speed,
    )]));
    let mut m = Mob::new(k, 0.0);
    let mut base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
    let mut synced = MobSyncedWork::for_mob(&m, None);
    finalize::set_baby(&mut m, &mut base, &mut synced, true);
    (m, base, synced)
}

/// #11994: movement reads the transient `minecraft:baby` modifier itself: `Zombie.SPEED_MODIFIER_BABY` +0.5 and `Piglin.SPEED_MODIFIER_BABY` +0.2 (`ADD_MULTIPLIED_BASE`), and none once `/attribute ... modifier remove` took it away, until the next `setBaby`.
#[test]
fn a_babys_speed_follows_its_baby_modifier() {
    let (mut zombie, mut zombie_base, mut zombie_synced) =
        baby(Species::Zombie, "minecraft:zombie", 0.23);
    // 0.23 + 0.23 x 0.5.
    assert_eq!(
        zombie.movement_speed(zombie_synced.read()),
        0.345_000_000_000_000_03
    );
    zombie
        .extra
        .attributes
        .get_or_insert_default()
        .baby_speed_removed = true;
    assert_eq!(
        zombie.movement_speed(zombie_synced.read()),
        0.23,
        "removed with /attribute"
    );
    finalize::set_baby(&mut zombie, &mut zombie_base, &mut zombie_synced, true);
    assert_eq!(
        zombie.movement_speed(zombie_synced.read()),
        0.345_000_000_000_000_03,
        "setBaby adds it back"
    );
    // The piglin's is 0.2F widened to a double, not the zombie's 0.5: 0.35 + 0.35 x 0.20000000298023224.
    let (piglin, _, piglin_synced) = baby(Species::Piglin, "minecraft:piglin", 0.35);
    assert_eq!(
        piglin.movement_speed(piglin_synced.read()),
        0.420_000_001_043_081_3
    );
    let (mut adult, mut adult_base, mut adult_synced) =
        baby(Species::Zombie, "minecraft:zombie", 0.23);
    finalize::set_baby(&mut adult, &mut adult_base, &mut adult_synced, false);
    assert_eq!(adult.movement_speed(adult_synced.read()), 0.23);
}
