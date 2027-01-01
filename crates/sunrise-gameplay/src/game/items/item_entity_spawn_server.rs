use crate::game::ServerGame;
use crate::game::server_side::lan_entities::advance_entity_id_counter;
use sunrise_core::geometry::Vec3;
use sunrise_core::random::{EntityRandom, LegacyRandom};
use sunrise_gameplay_common::game::spill_common as spill;
use sunrise_items::items::ItemStack;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::entity_store::FamilyBody;

impl ServerGame<'_> {
    /// `new ItemEntity(..)`: the item at the end of `dropped`, not yet joined
    /// (`join_item_entity`). Returns its motion.
    pub fn push_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: ItemStack,
        position: [f64; 3],
        velocity: Option<[f64; 3]>,
        pickup_delay: i32,
        random: Option<spill::ItemRandom>,
    ) -> [f64; 3] {
        let random = random.unwrap_or_else(|| spill::prepare_item_random(velocity));
        advance_entity_id_counter(&mut self.server.next_entity);
        let p = Vec3::new(position[0], position[1], position[2]);
        let velocity = velocity.unwrap_or(random.velocity);
        let mut base = EntityBase::new(
            mod_api::EntityId::new(self.server.next_entity)
                .expect("the id counter mints non-zero ids"),
            mod_api::__private::entity_types::ITEM,
            random.uuid,
            p,
            DEFAULT_MAX_AIR,
        );
        base.velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        base.yaw = random.yaw;
        let mut item = ItemEntity::new(stack, p, random.bob);
        item.pickup_delay = pickup_delay;
        let item = random.state.apply(item);
        let bounds = item.bounds_at(p);
        let Some(key) = crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            ColdBase::with_random(EntityRandom::own(LegacyRandom::from(random.own))),
            bounds,
            FamilyBody::for_kind(mod_api::__private::entity_types::ITEM),
            &[],
            true,
            move |bodies, key| {
                bodies.items.insert(key, item);
            },
        ) else {
            // PersistentEntitySectionManager.addEntityUuid: addFreshEntity refuses an item whose UUID the server already holds.
            log::warn!(
                "UUID of added entity already exists: {}",
                self.server.next_entity
            );
            return velocity;
        };
        self.sync_item_slots(lp, key, true);
        self.wake_hoppers_near_dropped_item(lp, self.server.next_entity);
        velocity
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYER_UUID: u128 = 0x0123_4567_89ab_cdef_0fed_cba9_8765_4321;

    #[test]
    #[ignore = "daily"]
    fn an_item_whose_uuid_a_player_holds_is_refused_without_a_panic() {
        use crate::game::native_entity_refs::tests::{bind_local_player, with_game};
        with_game(|game| {
            game.with_turn(|game, lp| {
                let body =
                    sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5));
                game.hold_console_body(lp, Box::new(body));
                bind_local_player(game, lp, 900, PLAYER_UUID);
                assert!(
                    lp.common.lv.store.by_uuid(PLAYER_UUID).is_none(),
                    "the level directory does not hold the player's UUID"
                );
                let mut random = spill::prepare_item_random(Some([0.0; 3]));
                random.uuid = sunrise_sim::lan::playerdata::uuid_ints(PLAYER_UUID);
                let before = lp.common.lv.store.len();
                let velocity = game.push_item_entity(
                    lp,
                    ItemStack::new("minecraft:stone", 1),
                    [0.5, 64.0, 0.5],
                    Some([0.0; 3]),
                    0,
                    Some(random),
                );
                assert_eq!(velocity, [0.0; 3]);
                assert_eq!(lp.common.lv.store.len(), before);
            });
        });
    }
}
