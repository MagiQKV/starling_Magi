use super::Target;
use sunrise_sim::store::key::EntityKey;

fn held(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

pub fn target_exists(
    _game: &crate::game::ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    target: Target,
) -> bool {
    let bodies = &lp.common.lv.bodies;
    match target {
        Target::Other(id) => held(lp, id).is_some_and(|key| bodies.others.contains(key)),
        Target::Eye(id) => held(lp, id).is_some_and(|key| bodies.eyes.contains(key)),
        Target::Fangs(id) => held(lp, id).is_some_and(|key| bodies.fangs.contains(key)),
        Target::Spawner(id) => {
            held(lp, id).is_some_and(|key| bodies.ominous_spawners.contains(key))
        }
        Target::Cloud(id) => held(lp, id).is_some_and(|key| bodies.clouds.contains(key)),
        Target::Projectile(id) => held(lp, id).is_some_and(|key| bodies.projectiles.contains(key)),
        _ => false,
    }
}

pub fn tick_fire_entities(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) {
    game.server.ticked_entities_through = u32::MAX;
    let ticking = game.entity_ticking_area(lp);
    let eyes: Vec<EntityKey> = lp
        .common
        .lv
        .bodies
        .eyes
        .iter()
        .filter(|(key, _)| {
            lp.common.lv.store.base(*key).is_some_and(|b| {
                let at = b.position();
                ticking(at.x.floor() as i32, at.z.floor() as i32)
            })
        })
        .map(|(key, _)| key)
        .collect();
    for key in eyes {
        game.tick_eye(lp, key);
    }
    game.tick_fangs_now(lp).unwrap();
    let spawners: Vec<EntityKey> = lp
        .common
        .lv
        .bodies
        .ominous_spawners
        .iter()
        .map(|(key, _)| key)
        .collect();
    for key in spawners {
        game.tick_ominous_spawner_body(lp, key).unwrap();
    }
    let clouds: Vec<EntityKey> = lp
        .common
        .lv
        .bodies
        .clouds
        .iter()
        .map(|(key, _)| key)
        .collect();
    for key in clouds {
        game.tick_cloud_body(lp, key).unwrap();
    }
    game.tick_projectiles_now(lp).unwrap();
}
