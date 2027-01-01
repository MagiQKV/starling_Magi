use super::join_raid_before_admission;
use sunrise_core::nbt::Tag;
use sunrise_sim::mobs::raider;
use sunrise_sim::store::base::BaseFlags;

#[test]
#[ignore = "daily"]
fn a_raid_spawned_raider_is_admitted_on_the_ground() {
    crate::game::native_entity_refs::tests::with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let mut mob = game
                .create_event_mob(
                    lp,
                    "minecraft:pillager",
                    [0.5, 65.0, 0.5],
                    false,
                    raider::Reason::Event,
                )
                .expect("a pillager is created");
            join_raid_before_admission(&mut mob, 7, 2);
            let joined = game.insert_spawned_mob(lp, mob).expect("admitted");
            game.lan_add_joined_batch(lp, &joined.keys);
            let id = joined.id;
            let key = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .map(|(key, _)| key)
                .find(|&key| {
                    lp.common
                        .lv
                        .store
                        .base(key)
                        .is_some_and(|b| b.id.get() == id)
                })
                .expect("the raider is live");
            let base = lp.common.lv.store.base(key).unwrap();
            assert!(base.flags.contains(BaseFlags::ON_GROUND));
            let state = raider::state(lp.common.lv.bodies.mobs.get(key).unwrap()).unwrap();
            assert_eq!((state.raid_id, state.wave), (Some(7), 2));
            let saved = game.mob_own_nbt(lp, key);
            assert_eq!(saved.get("OnGround"), Some(&Tag::Byte(1)));
        });
    });
}
