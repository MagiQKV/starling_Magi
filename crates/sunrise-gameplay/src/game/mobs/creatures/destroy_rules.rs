//! Whether an entity may destroy a block: the block's parts' answer to vanilla's per-block
//! rule (`canEntityDestroy`), then the mods' veto (`LivingDestroyBlockEvent`).

impl crate::game::ServerGame<'_> {
    /// `IBlockExtension.canEntityDestroy` of the block at `pos` for the entity `entity`:
    /// `vanilla`, the entity's own rule, unless the block's parts answer otherwise on a
    /// logical server. A panicking part is contained with a warning, and `vanilla` stands.
    pub(in crate::game) fn entity_may_destroy(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: u32,
        pos: [i32; 3],
        vanilla: bool,
    ) -> bool {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if !sunrise_gameplay_common::game::api_values::block_state::block_listens(
            mod_api::HookId::CanEntityDestroy,
            state,
        ) {
            return vanilla;
        }
        let Some(epoch) = self.common.native_lifecycle.epoch() else {
            return vanilla;
        };
        let mut may_destroy = None;
        let at = sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let Some(id) = mod_api::EntityId::new(entity) else {
            return vanilla;
        };
        let entity = mod_api::EntityRef::new(epoch, id, mod_api::Incarnation::ENTITY);
        if let Err(error) = sunrise_level::crash::contain(|| {
            self.native_can_entity_destroy(lp, at, state, entity, &mut may_destroy);
        }) {
            log::warn!("can_entity_destroy callback failed: {error}");
            return vanilla;
        }
        may_destroy.unwrap_or(vanilla)
    }
    /// `LivingDestroyBlockEvent` for the mob `id` about to destroy the block at
    /// `pos`: false when a mod canceled. Nothing is built when no mod is loaded.
    pub(in crate::game) fn mob_may_destroy(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        pos: [i32; 3],
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::LivingDestroyBlock) {
            return true;
        }
        let Some(kind) = self
            .mob_object(lp, id)
            .map(sunrise_gameplay_common::game::native_hooks::mob_kind)
        else {
            return true;
        };
        self.may_destroy(lp, id, &kind, pos)
    }
    /// Asks the mods whether the entity `id` of type `kind` may destroy the block at `pos`.
    pub(in crate::game) fn may_destroy(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
        pos: [i32; 3],
    ) -> bool {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let mut cancel = false;
        self.native_living_destroy_block(lp, id, kind, pos, state, &mut cancel);
        !cancel
    }
}
