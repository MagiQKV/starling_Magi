use super::*;
use crate::mobs::MobTypes;
use std::sync::Arc;

/// `Animal.mobInteract` (#2780): food grows a tamed baby cat or wolf (`canAgeUp`), so `Wolf.mobInteract` and `Cat.mobInteract` see the click consumed and do not make it sit. Only an adult that cannot breed now, or an age-locked baby, leaves the food to the sit toggle.
#[test]
#[ignore = "daily"]
fn food_grows_a_tamed_baby_cat_or_wolf() {
    let root = crate::prepared_test_root::prepared_root(&[&["entity-types.json"]]);
    let data = MobTypes::load(&root).unwrap();
    let mut level = crate::health::TestLevel::new(0);
    for id in ["minecraft:wolf", "minecraft:cat"] {
        let kind = Arc::new(data.types.get(id).unwrap().clone());
        let mut m = Mob::new(kind, 0.0);
        let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.0, 4.0, 0.0));
        let mut synced = MobSyncedWork::for_mob(&m, None);
        m.extra.tame = true;
        m.extra.age = -24000;
        assert!(
            takes_food(&m, synced.read()),
            "{id}: a tamed baby takes its food"
        );
        assert!(
            feed_animal(&mut m, &mut base, &mut synced, level.random(), None).is_some(),
            "{id}"
        );
        // getSpeedUpSecondsWhenFeeding(24000): a tenth of 1200 seconds.
        assert_eq!(m.extra.age, -24000 + 120 * 20, "{id}: grew a tenth");
        assert_eq!(m.extra.in_love, 0, "{id}: a baby does not fall in love");

        synced.set_age_locked(true);
        assert!(
            !takes_food(&m, synced.read()),
            "{id}: an age-locked baby cannot grow"
        );
        synced.set_age_locked(false);

        m.extra.age = 0;
        assert!(takes_food(&m, synced.read()), "{id}: an adult can breed");
        m.extra.in_love = 600;
        assert!(!takes_food(&m, synced.read()), "{id}: already in love");
        m.extra.in_love = 0;
        m.extra.age = 6000;
        assert!(!takes_food(&m, synced.read()), "{id}: breeding cooldown");
    }
}

/// `Animal.mobInteract`'s growing branch is `canAgeUp()` — `isBaby() && !isAgeLocked()` — and a species `canBeABaby` says is never a baby does not grow when fed, however negative its `Age` is: a frog spawned with `Age` at `getBabyStartAge` keeps its food. A cow at the same age takes it and grows a tenth.
#[test]
fn a_mob_that_cannot_be_a_baby_never_takes_the_food_that_grows_it() {
    let mob = |id: &str, species: Species, age: i32| {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.id = id.into();
        k.species = species;
        let mut m = Mob::new(kind, 0.0);
        m.extra.age = age;
        let base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
        let synced = MobSyncedWork::for_mob(&m, None);
        (m, base, synced)
    };
    let mut level = crate::health::TestLevel::new(0);
    let (mut frog, mut frog_base, mut frog_synced) = mob("minecraft:frog", Species::Frog, -24_000);
    assert!(!frog.is_baby());
    assert!(
        !takes_food(&frog, frog_synced.read()),
        "a frog is never a baby"
    );
    assert!(
        feed_animal(
            &mut frog,
            &mut frog_base,
            &mut frog_synced,
            level.random(),
            None
        )
        .is_none()
    );
    assert_eq!(frog.extra.age, -24_000, "it does not grow");

    let (mut cow, mut cow_base, mut cow_synced) = mob("minecraft:cow", Species::Cow, -24_000);
    assert!(cow.is_baby());
    assert!(takes_food(&cow, cow_synced.read()));
    assert!(
        feed_animal(
            &mut cow,
            &mut cow_base,
            &mut cow_synced,
            level.random(),
            None
        )
        .is_some()
    );
    assert_eq!(cow.extra.age, -24_000 + 120 * 20, "it grows a tenth");
}

/// `Turtle.canFallInLove` (#8612): a turtle that already carries an egg cannot fall in love, so `Animal.mobInteract` refuses its food — it is neither eaten nor turned into love mode.
#[test]
#[ignore = "daily"]
fn a_turtle_carrying_an_egg_refuses_its_food() {
    let root = crate::prepared_test_root::prepared_root(&[&["entity-types.json"]]);
    let data = MobTypes::load(&root).unwrap();
    let mut level = crate::health::TestLevel::new(0);
    let kind = Arc::new(data.types.get("minecraft:turtle").unwrap().clone());
    let mut m = Mob::new(kind, 0.0);
    let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.0, 4.0, 0.0));
    let mut synced = MobSyncedWork::for_mob(&m, None);
    m.extra.age = 0;

    m.extra.flag = true;
    assert!(crate::mobs::turtle::has_egg(&m));
    assert!(
        !takes_food(&m, synced.read()),
        "an egg-carrying turtle refuses its food"
    );
    assert!(
        feed_animal(&mut m, &mut base, &mut synced, level.random(), None).is_none(),
        "and does not enter love mode"
    );
    assert_eq!(m.extra.in_love, 0);

    m.extra.flag = false;
    assert!(
        takes_food(&m, synced.read()),
        "a turtle without an egg takes it"
    );
    assert!(feed_animal(&mut m, &mut base, &mut synced, level.random(), None).is_some());
    assert_eq!(m.extra.in_love, 600);
}
