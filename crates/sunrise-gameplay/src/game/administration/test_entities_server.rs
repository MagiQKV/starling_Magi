use crate::game::ServerGame;
use sunrise_core::bounding_box::BoundingBox;
use sunrise_gameplay::test_entities::{Aabb, intersects, standing};
use sunrise_sim::store::{base::RemovalReason, key::EntityKey};

impl ServerGame<'_> {
    /// `level.getEntitiesOfClass(Entity.class, bounds, mob -> !(mob instanceof
    /// Player)).forEach(Entity::discard)`: every entity but a player whose box
    /// meets `bounds` is removed without dying or dropping anything.
    pub(in crate::game) fn discard_entities_in(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        bounds: Aabb,
    ) {
        let lv = &lp.common.lv;
        let position = |key: EntityKey| {
            lv.store
                .base(key)
                .filter(|base| !base.is_removed())
                .map(|base| {
                    let v = base.position();
                    [v.x, v.y, v.z]
                })
        };
        let meets = |key: EntityKey, width: f64, height: f64| {
            position(key).is_some_and(|p| intersects(standing(p, width, height), bounds))
        };
        let mut gone: Vec<EntityKey> = Vec::new();
        gone.extend(
            lv.bodies
                .mobs
                .iter()
                .filter(|(key, m)| meets(*key, f64::from(m.width()), f64::from(m.height())))
                .map(|(key, _)| key),
        );
        // EntityType.ITEM and EXPERIENCE_ORB.
        gone.extend(
            lv.bodies
                .items
                .iter()
                .filter(|(key, _)| meets(*key, 0.25, 0.25))
                .map(|(key, _)| key),
        );
        gone.extend(
            lv.bodies
                .orbs
                .iter()
                .filter(|(key, _)| meets(*key, 0.5, 0.5))
                .map(|(key, _)| key),
        );
        gone.extend(
            lv.bodies
                .projectiles
                .iter()
                .filter(|(key, _)| meets(*key, 0.5, 0.5))
                .map(|(key, _)| key),
        );
        gone.extend(
            lv.bodies
                .armor_stands
                .iter()
                .filter(|(key, a)| {
                    // ArmorStand.getDimensions: a marker has none, a small one is half scale.
                    let (w, h) = match (a.marker, a.small) {
                        (true, _) => (0.0, 0.0),
                        (_, true) => (0.25, 0.9875),
                        _ => (0.5, 1.975),
                    };
                    meets(*key, w, h)
                })
                .map(|(key, _)| key),
        );
        gone.extend(
            lv.bodies
                .item_frames
                .iter()
                .filter(|(_, f)| intersects(f.bounds(), bounds))
                .map(|(key, _)| key),
        );
        gone.extend(
            lv.bodies
                .paintings
                .iter()
                .filter(|(_, p)| intersects(p.bounds(), bounds))
                .map(|(key, _)| key),
        );
        let (boat_w, boat_h) = (
            sunrise_gameplay_common::game::boats_common::WIDTH,
            sunrise_gameplay_common::game::boats_common::HEIGHT,
        );
        let boats: Vec<EntityKey> = lv
            .bodies
            .boats
            .iter()
            .filter(|(key, _)| meets(*key, boat_w, boat_h))
            .map(|(key, _)| key)
            .collect();
        let (cart_w, cart_h) = (super::minecarts::WIDTH, super::minecarts::HEIGHT);
        gone.extend(
            lv.bodies
                .carts
                .iter()
                .filter(|(key, _)| meets(*key, cart_w, cart_h))
                .map(|(key, _)| key),
        );
        // EntityType.END_CRYSTAL is 2 by 2.
        gone.extend(
            lv.bodies
                .crystals
                .iter()
                .filter(|(key, _)| meets(*key, 2.0, 2.0))
                .map(|(key, _)| key),
        );
        // Entities Sunrise does not simulate have no box of their own: the position decides.
        gone.extend(
            lv.bodies
                .others
                .iter()
                .filter(|(key, _)| {
                    position(*key)
                        .is_some_and(|p| (0..3).all(|i| p[i] >= bounds.0[i] && p[i] < bounds.1[i]))
                })
                .map(|(key, _)| key),
        );
        for &key in &boats {
            self.boat_removed(lp, key);
        }
        let mut edit = self.edit_server(lp);
        for key in boats.into_iter().chain(gone) {
            edit.remove(key, RemovalReason::Discarded);
        }
    }

    /// `ServerLevel.setChunkForced(x, z, true)` for the chunks of `area`
    /// (`TestInstanceBlockEntity.forceLoadChunks`).
    pub(in crate::game) fn force_load_test_chunks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        area: &BoundingBox,
    ) {
        let (x0, x1) = (area.min[0] >> 4, area.max[0] >> 4);
        let (z0, z1) = (area.min[2] >> 4, area.max[2] >> 4);
        lp.lv
            .streaming
            .set_forced_area((x0, z0), (x1, z1), true, |_, _, _| {});
    }
}
