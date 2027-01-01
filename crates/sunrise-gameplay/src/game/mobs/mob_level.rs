//! `Game` as the `MobLevel` mob families run on: each service forwards to the game's own method.

use sunrise_gameplay::mob_level::{MobLevel, MobParts};
use sunrise_sim::{entities::ItemEntity, store::key::EntityKey};

impl crate::game::ServerGame<'_> {
    /// Notify tracking clients of a server-side mob item pickup without client particle bookkeeping.
    pub fn server_mob_take_item(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        item_key: EntityKey,
        item: &ItemEntity,
        collector: u32,
    ) {
        let Some(base) = lp.common.lv.store.base(item_key) else {
            return;
        };
        if let Some(host) = &self.server.lan {
            host.hub.take_item(
                lp.lv.hub_level(),
                base.id.get() as i32,
                collector as i32,
                item.stack.count as i32,
                base.position().components(),
                &crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                ),
            );
        }
    }
}

impl MobLevel for crate::game::server_side::ServerAt<'_, '_> {
    fn parts(&mut self) -> MobParts<'_> {
        MobParts {
            store: &self.lp.common.lv.store,
            mobs: &mut self.lp.common.lv.bodies.mobs,
            dropped: &mut self.lp.common.lv.bodies.items,
            next_entity: self.g.server.next_entity,
            items: server_world_items!(self.g),
            facts: self.g.common.res.facts(),
            world: &mut self.lp.common.lv.world,
            game_time: self.g.common.level_data.game_time,
        }
    }
    fn was_ticked(&self, key: EntityKey) -> bool {
        self.lp.lv.was_ticked(&self.lp.common.lv.bodies, key)
    }
    fn mob_griefing(&self) -> bool {
        self.g
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
    }
    fn entity_grief(&self, entity: u32, rule: bool) -> bool {
        crate::game::ServerGame::entity_grief(self.g, &*self.lp, entity, rule)
    }
    fn spawn_item_own(
        &mut self,
        stack: sunrise_items::items::ItemStack,
        position: [f64; 3],
        pickup_delay: i32,
    ) -> [f64; 3] {
        crate::game::ServerGame::spawn_item_own(
            self.g,
            &mut *self.lp,
            stack,
            position,
            pickup_delay,
        )
    }
    fn just_spawned_item(&mut self) -> Option<&mut ItemEntity> {
        crate::game::ServerGame::just_spawned_item(self.g, &mut *self.lp)
    }
    fn mob_uuid(&mut self, id: u32) -> [i32; 4] {
        crate::game::ServerGame::mob_uuid(self.g, &*self.lp, id)
    }
    fn play_sound(&mut self, event: &str, at: [f64; 3], volume: f32, pitch: f32) {
        self.g.server_play_sound(event, at, volume, pitch);
    }
    fn on_item_pickup(&mut self, mob: EntityKey, item: &ItemEntity) {
        self.g.mob_item_pickup_trigger(&mut *self.lp, mob, item);
    }
    fn take(&mut self, collector: u32, item_key: EntityKey, item: &ItemEntity) {
        self.g
            .server_mob_take_item(&*self.lp, item_key, item, collector);
    }
    fn discard_item(&mut self, key: EntityKey) {
        self.g.remove_dropped(&mut *self.lp, key);
    }
    fn sync_item_stack(&mut self, key: EntityKey) {
        self.g.sync_item_slots(&mut *self.lp, key, true);
    }
}
