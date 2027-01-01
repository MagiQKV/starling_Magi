#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
use sunrise_sim::mobs::Who;
#[cfg(test)]
#[path = "native_projectiles/impact_probe.rs"]
pub(crate) mod impact_probe;

#[cfg(test)]
#[path = "native_projectiles/impact_panic_tests.rs"]
mod impact_panic_tests;

#[cfg(test)]
mod pearl_hit_tests {
    use super::*;
    use sunrise_gameplay_common::game::dragon_common::SPECIAL;
    use sunrise_sim::projectiles::Hit;

    /// `ender_pearl_teleport`'s hit fields: a block and its face normal, or an
    /// entity with the cell of its hit point and no face.
    #[test]
    #[ignore = "daily"]
    fn a_pearl_tells_the_block_face_or_the_entity_it_hit() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let wall = Hit::Block {
                    pos: [4, 70, -2],
                    at: Vec3::new(4.0, 70.5, -1.5),
                    face: [-1, 0, 0],
                };
                assert_eq!(
                    game.pearl_hit(lp, wall),
                    (None, [4, 70, -2], [-1, 0, 0], [4.0, 70.5, -1.5])
                );
                let cow = Hit::Entity {
                    who: Who::Mob(42),
                    at: Vec3::new(1.25, 64.5, -0.5),
                };
                assert_eq!(
                    game.pearl_hit(lp, cow),
                    (Some(42), [1, 64, -1], [0; 3], [1.25, 64.5, -0.5])
                );
            });
        });
    }

    /// A dragon part is the dragon and the local player is its own entity.
    #[test]
    #[ignore = "daily"]
    fn a_pearl_names_the_dragon_for_a_part_and_the_local_player_by_its_own_id() {
        use sunrise_gameplay_common::game::dragon_common::Dragon;
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let mut dragon = Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 225009;
                game.admit_dragon(lp, dragon, None);
                let at = Vec3::new(1.5, 64.5, -0.5);
                let part = Hit::Entity {
                    who: Who::Mob(SPECIAL + 2),
                    at,
                };
                assert_eq!(
                    game.pearl_hit(lp, part),
                    (Some(225009), [1, 64, -1], [0; 3], [1.5, 64.5, -0.5])
                );
                let player = Hit::Entity {
                    who: Who::Player,
                    at,
                };
                // The local player is the entity the game gives it, here as the game reports it.
                let own = game.own_entity_id(lp) as u32;
                assert_eq!(game.pearl_hit(lp, player).0, Some(own));
            });
        });
    }

    /// A listener hears the hit through `native_pearl_teleport` and its write comes back.
    #[test]
    #[ignore = "daily"]
    fn a_listening_mod_hears_the_pearls_hit_and_its_target_comes_back() {
        use mod_api::{EnderPearlTeleportEvent, Flow, Hooks, ModEntry, ServerHost};
        use std::sync::{Arc, Mutex};
        use sunrise_gameplay_common::game::dragon_common::Dragon;
        type Heard = Arc<Mutex<Vec<(Option<u32>, [i32; 3])>>>;
        struct Hear(Heard);
        #[mod_api::__subscriptions]
        impl Hooks for Hear {
            fn ender_pearl_teleport(
                &self,
                _: &mut dyn ServerHost,
                event: &mut EnderPearlTeleportEvent<'_>,
            ) -> Flow {
                self.0
                    .lock()
                    .unwrap()
                    .push((event.hit_entity, event.hit_block));
                *event.target = [1.0, 2.0, 3.0];
                Flow::Continue
            }
        }
        let heard = Heard::default();
        let mods: mod_api::Mods = vec![ModEntry::new("hear", Box::new(Hear(heard.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    let mut dragon = Dragon::new(
                        Vec3::ZERO,
                        0.0,
                        sunrise_level::random_source::fresh_entity_random(),
                    );
                    dragon.id = 225009;
                    game.admit_dragon(lp, dragon, None);
                    let owner = mod_api::EntityRef::new(
                        mod_api::WorldEpoch::new(1),
                        mod_api::EntityId::new(7).unwrap(),
                        mod_api::Incarnation::ENTITY,
                    );
                    let hit = Hit::Entity {
                        who: Who::Mob(SPECIAL + 2),
                        at: Vec3::new(1.5, 64.5, -0.5),
                    };
                    let (target, damage, cancel) = game.native_pearl_teleport(
                        lp,
                        owner,
                        9,
                        Vec3::ZERO,
                        Vec3::new(8.0, 70.0, 8.0),
                        0.0,
                        hit,
                    );
                    assert_eq!((target, damage, cancel), ([1.0, 2.0, 3.0], 0.0, false));
                    assert_eq!(*heard.lock().unwrap(), [(Some(225009), [1, 64, -1])]);
                });
            });
        });
    }
}
