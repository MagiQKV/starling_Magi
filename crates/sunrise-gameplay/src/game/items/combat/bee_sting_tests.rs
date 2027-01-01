//! `Bee.doHurtTarget`: the stinger, the calm-down and the sting sound follow
//! only a hit that landed. A creative player, a raised shield and an
//! invulnerable mob refuse it, and the bee keeps its stinger.
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::SideGame as _;
use sunrise_sim::mobs::{Mob, Who, ai::do_hurt_target, goals::Cx};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

pub fn spawn(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    kind: &str,
    position: Vec3,
) -> u32 {
    let kind = game.common.res.mob_types().get(kind).unwrap().clone();
    let mob = Mob::new(kind, 0.0);
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        position,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob);
    id
}

/// One `Bee.doHurtTarget` from the bee, then the game's event handling.
pub fn sting(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    bee_id: u32,
    who: Who,
) {
    let key = game.mob_key_by_id(lp, bee_id).unwrap();
    let mut bee = lp.common.lv.bodies.mobs.remove(key).unwrap();
    let mut base = lp.common.lv.store.base(key).copied().unwrap();
    let mut synced = crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced(
        &lp.common.lv.store,
        key,
    )
    .unwrap();
    let mut test_level = sunrise_sim::health::TestLevel::new(0);
    let mut events = Vec::new();
    {
        let at = game.at_ref(lp);
        let w = at.mob_world_base(&[]);
        let mut cx = Cx {
            base: &mut base,
            synced: &mut synced,
            w: &w,
            level: &mut test_level.level(),
            events: &mut events,
        };
        do_hurt_target(&mut bee, who, &mut cx);
    }
    lp.common.lv.bodies.mobs.insert(key, bee);
    game.settle_mob_row(lp, key, Some(&base), Some(&synced));
    game.handle_mob_events(lp, events).unwrap();
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
