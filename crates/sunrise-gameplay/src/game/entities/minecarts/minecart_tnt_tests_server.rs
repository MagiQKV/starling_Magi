use super::super::*;
use super::{CartKind, Minecart, cart_key};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
    cold::ColdBase,
    key::EntityKey,
};

/// A lone TNT cart at (0.5, 64, 0.5); a silent one keeps `Silent:1b` where
/// `Entity.saveWithoutId` does.
pub fn tnt_cart(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    silent: bool,
) {
    let old: Vec<EntityKey> = lp
        .common
        .lv
        .bodies
        .carts
        .iter()
        .map(|(key, _)| key)
        .collect();
    for key in old {
        game.edit_server(lp).remove(key, RemovalReason::Discarded);
        lp.common.lv.bodies.carts.remove(key);
    }
    let at = Vec3::new(0.5, 64.0, 0.5);
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        cart_key(CartKind::Tnt),
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_cart(lp, base, ColdBase::new(), Minecart::new(CartKind::Tnt, at));
    lp.lv.lan_queues.entity_events.clear();
    if silent {
        let updated = game.update_entity_base(
            lp,
            sunrise_gameplay_common::game::commands_common::Target::Cart(id),
            |b| b.silent = true,
        );
        assert!(updated);
    }
}
