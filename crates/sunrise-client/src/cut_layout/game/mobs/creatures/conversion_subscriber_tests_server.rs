use mod_api::{self, EntityId, Hooks, LivingConversionPostEvent, ModEntry, ServerHost};
use std::sync::Arc;
use std::sync::Mutex;
use sunrise_core::geometry::Vec3;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;

#[test]
#[ignore = "daily"]
fn post_only_listener_is_subscribed_without_a_pre_listener() {
    struct DefaultMod;
    #[mod_api::__subscriptions]
    impl Hooks for DefaultMod {}
    struct PostOnly(Arc<Mutex<Vec<(u32, u32)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for PostOnly {
        fn living_conversion_post(
            &self,
            _: &mut dyn ServerHost,
            event: &mut LivingConversionPostEvent<'_>,
        ) {
            assert_eq!(event.kind, "minecraft:zombie");
            assert_eq!(event.converted_kind, "minecraft:drowned");
            self.0.lock().unwrap().push((event.entity, event.converted));
        }
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![
        ModEntry::new("default", Box::new(DefaultMod)),
        ModEntry::new("post", Box::new(PostOnly(seen.clone()))),
    ]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                for _ in 0..2 {
                    game.server.next_entity += 1;
                    let id = game.server.next_entity;
                    let mob = Mob::new(zombie.clone(), 0.0);
                    let base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::new(0.5, 64.0, 0.5),
                        DEFAULT_MAX_AIR,
                    );
                    let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    let from = lp.common.lv.bodies.mobs.get(key).unwrap().clone();
                    let converted = game
                        .convert_to(
                            lp,
                            key,
                            &from,
                            "minecraft:drowned",
                            sunrise_sim::mobs::conversion::Params::KEEP_ALL,
                            false,
                            |_, _lp, _| {},
                        )
                        .unwrap();
                    let events = seen.lock().unwrap();
                    assert_eq!(events.last(), Some(&(id, converted)));
                }
                assert!(!mod_api::__private::listened(
                    mod_api::HookId::LivingConversionPre
                ));
                assert_eq!(seen.lock().unwrap().len(), 2);
            });
        });
    });
}
