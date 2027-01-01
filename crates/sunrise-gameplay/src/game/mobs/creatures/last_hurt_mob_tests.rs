use mod_api::LivingRef;
use sunrise_gameplay_common::game::creatures::{Hit, Mob, Projectile, ProjectileKind, Vec3, Who};
use sunrise_sim::store::{
    base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
};

pub const PLAYER: u32 = 20;
pub const PIG: u32 = 71;
pub const MOB: u32 = 72;
pub const WOLF: u32 = 73;
pub const PLAYER_AGE: i32 = 39;
pub const MOB_AGE: u32 = 117;

pub fn living(
    game: &crate::game::ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> LivingRef {
    game.living(lp, game.entity(lp, id).expect("admitted entity"))
        .expect("living entity")
}

pub fn add_mob(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    kind: &str,
    x: f64,
) {
    let kind = game.common.res.mob_types().get(kind).unwrap().clone();
    let mob = Mob::new(kind, 0.0);
    let mut base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        Vec3::new(x, 80.0, 0.5),
        DEFAULT_MAX_AIR,
    );
    base.flags.set(BaseFlags::ON_GROUND, true);
    let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
    game.with_mob_synced(lp, key, |w| {
        w.set_no_ai(true);
        w.set_no_gravity(true);
    });
}

pub fn shoot(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    owner: Who,
    kind: ProjectileKind,
) {
    let first = lp.common.lv.bodies.mobs.iter().next().unwrap().0;
    let at = lp.common.lv.store.base(first).unwrap().position();
    let shot = Projectile::new(kind, at, Some(owner));
    let mut base = EntityBase::new(
        mod_api::EntityId::new(77).unwrap(),
        shot.kind.type_key(),
        [0, 0, 0, 77],
        at,
        DEFAULT_MAX_AIR,
    );
    base.velocity = Vec3::new(0.0, 0.0, 2.0);
    let (kind, bounds) = (base.kind, shot.bounds_at(at));
    let held = shot.clone();
    let key = crate::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.projectiles.insert(key, held);
        },
    )
    .unwrap();
    game.apply_projectile_hit(
        lp,
        key,
        &shot,
        Hit::Entity {
            who: Who::Mob(PIG),
            at,
        },
    )
    .unwrap();
}

pub fn arrow() -> ProjectileKind {
    ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: false,
        effect: None,
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
