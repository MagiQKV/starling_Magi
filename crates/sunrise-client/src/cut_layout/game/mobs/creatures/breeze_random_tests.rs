use sunrise_gameplay_common::game::creatures::{Mob, Projectile, ProjectileKind, Vec3};

use mod_api::EntityId;
use sunrise_core::random::{EntityRandom, LegacyRandom};
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn mob_health(lp: &ServerTurn, id: u32) -> f32 {
    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, id).unwrap())
        .unwrap()
        .health()
}

fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    mob: Mob,
    position: Vec3,
) -> EntityKey {
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        position,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

#[test]
#[ignore = "daily"]
fn projectile_handle_pierce_level_changes_real_hits() {
    sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            for (id, x) in [(11, 1.0), (12, 2.0), (13, 3.0)] {
                admit_mob(
                    game,
                    lp,
                    id,
                    Mob::new(zombie.clone(), 0.0),
                    Vec3::new(x, 64.0, 0.0),
                );
            }
            let shot = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::new(0.0, 64.5, 0.0),
                None,
            );
            let (_, id) = game
                .add_projectile(
                    lp,
                    shot,
                    Vec3::new(4.0, 0.0, 0.0),
                    sunrise_sim::save::Constructed::from_random(EntityRandom::own(
                        LegacyRandom::new(0),
                    )),
                )
                .unwrap();
            let handle = game.projectile(lp, game.entity(lp, id).unwrap()).unwrap();
            assert_eq!(
                handle.pierce_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Ok(0)
            );
            assert_eq!(
                handle.set_pierce_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    1
                ),
                Ok(())
            );
            let health = [11, 12, 13].map(|id| mob_health(lp, id));
            game.tick_projectiles(lp).unwrap();
            assert!(mob_health(lp, 11) < health[0]);
            game.tick_projectiles(lp).unwrap();
            assert!(mob_health(lp, 12) < health[1]);
            assert_eq!(mob_health(lp, 13), health[2]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn breeze_deflection_does_not_draw_from_level_random() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let breeze = game
                .res
                .mob_types()
                .get("minecraft:breeze")
                .unwrap()
                .clone();
            admit_mob(
                game,
                lp,
                1,
                Mob::new(breeze, 0.0),
                Vec3::new(0.0, 64.0, 0.0),
            );
            let projectile =
                Projectile::new(ProjectileKind::Snowball, Vec3::new(-2.0, 64.5, 0.0), None);
            let (key, _) = game
                .add_projectile(
                    lp,
                    projectile,
                    Vec3::new(3.0, 0.0, 0.0),
                    sunrise_sim::save::Constructed::from_random(EntityRandom::own(
                        LegacyRandom::new(0),
                    )),
                )
                .unwrap();
            let before = lp.common.lv.world.random.get().state();
            game.tick_projectiles(lp).unwrap();
            assert!(lp.common.lv.store.base(key).unwrap().velocity.x < 0.0);
            assert_eq!(lp.common.lv.world.random.get().state(), before);
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
