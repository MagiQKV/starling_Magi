#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_sim::projectiles::Hit;
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::projectiles::ProjectileKind;
#[cfg(test)]
#[path = "tests/wind_charged_tests.rs"]
pub(crate) mod wind_charged_tests;

#[cfg(test)]
#[path = "tests/wind_dragon_tests.rs"]
pub(crate) mod wind_dragon_tests;

#[cfg(test)]
pub(crate) mod tests {

    use super::*;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;

    /// Real player and breeze wind charges post `explosion_detonate` before
    /// knockback (even when `mob_griefing` disables breeze block triggers),
    /// applying edited block and entity lists to both phases.
    #[test]
    #[ignore = "daily"]
    fn a_wind_charge_posts_detonate_and_applies_edited_blocks_and_entities() {
        use mod_api::{
            EntityId, EntityRef, ExplosionDetonateEvent, ExplosionKnockbackEvent, Hooks,
            Incarnation, ServerHost,
        };
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };
        use sunrise_core::position::ChunkPos;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::mobs::Mob;
        use sunrise_sim::store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
        };

        const FIRST: u32 = 900;
        const SPARED: u32 = 901;
        const SECOND: u32 = 902;
        const NEAR_LEVER: [i32; 3] = [5, 70, 8];
        const FAR_LEVER: [i32; 3] = [12, 70, 8];

        #[derive(Clone, Default)]
        struct EditWind {
            detonates: Arc<AtomicUsize>,
            incoming_entities: Arc<Mutex<Vec<Vec<u32>>>>,
            knockback_order: Arc<Mutex<Vec<u32>>>,
            knockback_saw_edited_blocks: Arc<Mutex<Vec<bool>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for EditWind {
            fn explosion_detonate(
                &self,
                _: &mut dyn ServerHost,
                event: &mut ExplosionDetonateEvent<'_>,
            ) {
                self.detonates.fetch_add(1, Ordering::Relaxed);
                assert!(event.blocks.contains(&NEAR_LEVER), "{:?}", event.blocks);
                assert!(!event.blocks.contains(&FAR_LEVER), "{:?}", event.blocks);
                event.blocks.retain(|p| *p != NEAR_LEVER);
                event.blocks.push(FAR_LEVER);

                let ids: Vec<u32> = event.entities.iter().map(|e| e.id().get()).collect();
                self.incoming_entities.lock().unwrap().push(ids);
                let epoch = event.entities[0].epoch();
                event.entities.clear();
                event.entities.push(EntityRef::new(
                    epoch,
                    EntityId::new(SECOND).unwrap(),
                    Incarnation::ENTITY,
                ));
                event.entities.push(EntityRef::new(
                    epoch,
                    EntityId::new(FIRST).unwrap(),
                    Incarnation::ENTITY,
                ));
                event.entities.push(EntityRef::new(
                    epoch,
                    EntityId::new(424242).unwrap(),
                    Incarnation::ENTITY,
                ));
            }

            fn explosion_knockback(
                &self,
                _: &mut dyn ServerHost,
                event: &mut ExplosionKnockbackEvent<'_>,
            ) {
                if let Some(id) = event.entity {
                    self.knockback_order.lock().unwrap().push(id);
                    self.knockback_saw_edited_blocks.lock().unwrap().push(
                        !event.blocks.contains(&NEAR_LEVER) && event.blocks.contains(&FAR_LEVER),
                    );
                }
            }
        }

        let probe = EditWind::default();
        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("edit_wind", Box::new(probe.clone()))].into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.build_registries();
                    game.set_allow_commands(true);
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    lp.common
                        .lv
                        .block_ticks
                        .add_empty_chunk(ChunkPos::new(0, 0))
                        .unwrap();
                    assert!(game.run_command(lp, "setblock 5 69 8 minecraft:stone"));
                    assert!(game.run_command(lp, "setblock 12 69 8 minecraft:stone"));
                    assert!(game.run_command(
                        lp,
                        "setblock 5 70 8 minecraft:lever[face=floor,powered=false]"
                    ));
                    assert!(game.run_command(
                        lp,
                        "setblock 12 70 8 minecraft:lever[face=floor,powered=false]"
                    ));

                    let zombie = game
                        .res
                        .mob_types()
                        .get("minecraft:zombie")
                        .unwrap()
                        .clone();
                    for (id, pos) in [
                        (FIRST, Vec3::new(6.0, 70.0, 8.5)),
                        (SPARED, Vec3::new(5.25, 70.0, 9.25)),
                        (SECOND, Vec3::new(4.5, 70.0, 8.5)),
                    ] {
                        let mob = Mob::new(zombie.clone(), 0.0);
                        let base = EntityBase::new(
                            EntityId::new(id).unwrap(),
                            mob.kind.type_key,
                            [0, 0, 0, id as i32],
                            pos,
                            DEFAULT_MAX_AIR,
                        );
                        game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    }

                    let powered = |game: &sunrise_gameplay::game::ServerGame<'_>,
                                   lp: &sunrise_gameplay::game::server_side::ServerTurn,
                                   pos: [i32; 3]| {
                        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                        game.pack
                            .assets
                            .registry
                            .state(state)
                            .and_then(|s| s.properties.get("powered").cloned())
                    };
                    let vel_of = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                                  lp: &sunrise_gameplay::game::server_side::ServerTurn,
                                  id: u32| {
                        let key = lp
                            .common
                            .lv
                            .store
                            .by_id(EntityId::new(id).unwrap())
                            .and_then(|occupant| occupant.entity_key())
                            .unwrap();
                        lp.common.lv.store.base(key).unwrap().velocity
                    };

                    let at = Vec3::new(5.0, 70.5, 8.5);
                    let (player_key, player_id) = game
                        .add_projectile(
                            lp,
                            Projectile::new(ProjectileKind::WindCharge, at, None),
                            Vec3::ZERO,
                            sunrise_sim::save::Constructed::from_random(
                                sunrise_core::random::EntityRandom::own(
                                    sunrise_core::random::LegacyRandom::new(0),
                                ),
                            ),
                        )
                        .unwrap();
                    let player_charge = lp
                        .common
                        .lv
                        .bodies
                        .projectiles
                        .get(player_key)
                        .unwrap()
                        .clone();
                    game.wind_charge_hit(
                        lp,
                        player_key,
                        &player_charge,
                        Hit::Block {
                            pos: [4, 70, 8],
                            at,
                            face: [1, 0, 0],
                        },
                    )
                    .unwrap();

                    assert_eq!(probe.detonates.load(Ordering::Relaxed), 1);
                    assert!(
                        !probe.incoming_entities.lock().unwrap()[0].contains(&player_id),
                        "direct wind charge source is excluded from Detonate entities"
                    );
                    assert_eq!(
                        powered(game, lp, NEAR_LEVER).as_deref(),
                        Some("false"),
                        "spared lever stays unpowered"
                    );
                    assert_eq!(
                        powered(game, lp, FAR_LEVER).as_deref(),
                        Some("true"),
                        "listener-added lever is triggered"
                    );
                    assert_eq!(
                        vel_of(game, lp, SPARED),
                        Vec3::ZERO,
                        "spared entity is not pushed"
                    );
                    assert_ne!(vel_of(game, lp, SECOND), Vec3::ZERO);
                    assert_ne!(vel_of(game, lp, FIRST), Vec3::ZERO);
                    assert_eq!(*probe.knockback_order.lock().unwrap(), [SECOND, FIRST]);
                    assert_eq!(
                        *probe.knockback_saw_edited_blocks.lock().unwrap(),
                        [true, true]
                    );

                    // Breeze wind charge with mob_griefing disabled still posts Detonate before
                    // knockback and honours edited entity lists while skipping block triggers.
                    assert!(game.ui.rules.set(
                        "mob_griefing",
                        sunrise_game_data::gamerules::Value::Bool(false),
                    ));
                    let second_before = vel_of(game, lp, SECOND);
                    let first_before = vel_of(game, lp, FIRST);
                    probe.knockback_order.lock().unwrap().clear();
                    probe.knockback_saw_edited_blocks.lock().unwrap().clear();
                    let (breeze_key, _) = game
                        .add_projectile(
                            lp,
                            Projectile::new(ProjectileKind::BreezeWindCharge, at, None),
                            Vec3::ZERO,
                            sunrise_sim::save::Constructed::from_random(
                                sunrise_core::random::EntityRandom::own(
                                    sunrise_core::random::LegacyRandom::new(0),
                                ),
                            ),
                        )
                        .unwrap();
                    let breeze_charge = lp
                        .common
                        .lv
                        .bodies
                        .projectiles
                        .get(breeze_key)
                        .unwrap()
                        .clone();
                    game.wind_charge_hit(
                        lp,
                        breeze_key,
                        &breeze_charge,
                        Hit::Block {
                            pos: [4, 70, 8],
                            at,
                            face: [1, 0, 0],
                        },
                    )
                    .unwrap();

                    assert_eq!(probe.detonates.load(Ordering::Relaxed), 2);
                    assert_eq!(
                        powered(game, lp, NEAR_LEVER).as_deref(),
                        Some("false"),
                        "breeze charge skips block triggers when mob_griefing is false"
                    );
                    assert_eq!(
                        powered(game, lp, FAR_LEVER).as_deref(),
                        Some("true"),
                        "far lever unchanged when mob_griefing is false"
                    );
                    assert_eq!(vel_of(game, lp, SPARED), Vec3::ZERO);
                    assert_ne!(vel_of(game, lp, SECOND), second_before);
                    assert_ne!(vel_of(game, lp, FIRST), first_before);
                    assert_eq!(*probe.knockback_order.lock().unwrap(), [SECOND, FIRST]);
                    assert_eq!(
                        *probe.knockback_saw_edited_blocks.lock().unwrap(),
                        [true, true]
                    );
                });
            });
        });
    }
}
