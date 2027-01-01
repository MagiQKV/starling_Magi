use super::*;
use crate::mobs::world::with_prepared_test_world;

/// The ambient sound one tick of `play_ambient` makes, after `setup`.
fn sound(
    w: &MobWorld<'_>,
    types: &crate::mobs::MobTypes,
    kind: &str,
    setup: impl FnOnce(&mut Mob),
) -> Option<&'static str> {
    let mut m = Mob::new(std::sync::Arc::new(types.types[kind].clone()), 0.0);
    let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
    let synced = MobSyncedWork::for_mob(&m, None);
    setup(&mut m);
    let mut events = Vec::new();
    play_ambient(&mut m, &base, synced.read(), w, &mut events);
    events.into_iter().find_map(|e| match e {
        MobEvent::Sound(s, ..) => Some(s),
        _ => None,
    })
}

/// `Villager.getAmbientSound`: silent while asleep, the trade sound while a player has its menu open, ambient otherwise. `WanderingTrader` only has the trade branch.
#[test]
#[ignore = "daily"]
fn a_villager_is_silent_asleep_and_noisy_while_trading() {
    with_prepared_test_world(&[], |w, types| {
        assert_eq!(
            sound(w, types, "minecraft:villager", |_| {}),
            Some("entity.villager.ambient")
        );
        assert_eq!(
            sound(w, types, "minecraft:villager", |m| m.extra.flag2 = true),
            Some("entity.villager.trade")
        );
        assert_eq!(
            sound(w, types, "minecraft:villager", |m| m.extra.ints[1] = 1),
            None,
            "asleep"
        );
        assert_eq!(
            sound(w, types, "minecraft:villager", |m| {
                m.extra.ints[1] = 1;
                m.extra.flag2 = true;
            }),
            None,
            "sleeping wins over trading"
        );
        let trading = |m: &mut Mob| m.extra.flag2 = true;
        assert_eq!(
            sound(w, types, "minecraft:wandering_trader", trading),
            Some("entity.wandering_trader.trade")
        );
    });
}
