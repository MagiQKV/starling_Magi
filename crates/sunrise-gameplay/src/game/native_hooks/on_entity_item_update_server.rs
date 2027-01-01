use super::*;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::store::base::EntityBase;
use sunrise_sim::store::key::EntityKey;

/// `IItemExtension.onEntityItemUpdate`: a dropped item is about to tick; `canceled` skips its movement and merging this tick.
pub(in crate::game) fn native_on_entity_item_update(
    call: mod_api::__private::OnEntityItemUpdateCall<'_>,
) {
    crate::game::native_hooks::fire::fire_on_entity_item_update(call);
}

pub(in crate::game) struct ResidentDroppedItem<'g, 'w> {
    pub(in crate::game) game: &'g mut crate::game::ServerGame<'w>,
    pub(in crate::game) subject: mod_api::ItemEntityRef,
    pub(in crate::game) key: EntityKey,
    pub lp: &'g mut crate::game::server_side::ServerTurn,
}

impl ResidentDroppedItem<'_, '_> {
    fn base(&self) -> &EntityBase {
        self.lp
            .common
            .lv
            .store
            .base(self.key)
            .expect("live item entity key")
    }

    fn item(&self) -> &ItemEntity {
        self.lp
            .common
            .lv
            .bodies
            .items
            .get(self.key)
            .expect("live item entity key")
    }
}

pub struct ItemEntityTickAccess<'g, 'w> {
    pub at: crate::game::server_side::ServerAt<'g, 'w>,
    pub subject: mod_api::ItemEntityRef,
}

impl<'g, 'w> ItemEntityTickAccess<'g, 'w> {
    pub fn new(
        lp: &'g mut crate::game::server_side::ServerTurn,
        game: &'g mut crate::game::ServerGame<'w>,
        subject: mod_api::ItemEntityRef,
    ) -> Self {
        Self {
            at: crate::game::server_side::ServerAt { g: game, lp },
            subject,
        }
    }

    /// The subject's row key while the handle still finds it: a removal marks it gone at the call, before its row leaves the store.
    fn live_key(&self) -> Option<EntityKey> {
        let target = Target::Item(self.subject.entity().id().get());
        if self.at.g.target_removed(&*self.at.lp, &target) {
            return None;
        }
        self.at.g.native_item_entity_key(&*self.at.lp, self.subject)
    }
}

impl mod_api::ItemEntityServerAccess for ItemEntityTickAccess<'_, '_> {
    fn with_view(&mut self, call: &mut dyn FnMut(mod_api::ItemEntitySubjectView<'_>)) {
        let Some(key) = self.live_key() else {
            return;
        };
        let mut data = ResidentDroppedItem {
            game: &mut *self.at.g,
            subject: self.subject,
            key,
            lp: &mut *self.at.lp,
        };
        call(mod_api::ItemEntitySubjectView::new(self.subject, &mut data));
    }

    fn host(&mut self) -> &mut dyn mod_api::ServerHost {
        &mut self.at
    }

    fn with_current_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn mod_api::ItemEntityServerAccess,
            &'loan mod_api::TransactionContext,
        ),
    ) -> Result<(), mod_api::TransactionUnavailable> {
        let frame = self
            .at
            .g
            .current_storage_frame()
            .ok_or(mod_api::TransactionUnavailable)?;
        frame.lend(|tx| callback(self, tx));
        Ok(())
    }

    fn with_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn mod_api::ItemEntityServerAccess,
            &'loan mod_api::TransactionContext,
        ) -> bool,
    ) -> Result<bool, mod_api::TransactionScopeError> {
        let subject = self.subject;
        self.at
            .g
            .scoped_storage(&mut *self.at.lp, |game, lp, tx| {
                let mut child = ItemEntityTickAccess::new(lp, game, subject);
                callback(&mut child, tx).then_some(())
            })
            .map(|settled| settled.is_some())
    }
}

impl mod_api::ResidentItemEntity for ResidentDroppedItem<'_, '_> {
    fn position(&self) -> [f64; 3] {
        let p = self.base().position();
        [p.x, p.y, p.z]
    }
    fn delta_movement(&self) -> [f64; 3] {
        let v = self.base().velocity;
        [v.x, v.y, v.z]
    }
    fn with_stack(&self, call: &mut dyn for<'a> FnMut(mod_api::ItemStackView<'a>)) {
        use sunrise_gameplay_common::game::api_values::{project_stack, stack_read_metadata};
        let stack = &self.item().stack;
        let Ok(metadata) = stack_read_metadata(stack) else {
            return;
        };
        let project = |metadata| project_stack(stack, metadata).ok();
        call(mod_api::ItemStackView::resident(metadata, &project));
    }
    fn pickup_delay(&self) -> i32 {
        self.item().pickup_delay
    }
    fn age(&self) -> i32 {
        self.item().age
    }
    fn target(&self) -> Option<u128> {
        self.item()
            .target
            .map(sunrise_sim::lan::playerdata::ints_uuid)
    }
    fn owner(&self) -> Option<mod_api::EntityRef> {
        self.game.item_entity_owner(self.lp, self.subject)
    }
    fn set_stack(
        &mut self,
        stack: Option<mod_api::ItemStack>,
    ) -> Result<bool, mod_api::StackWriteError> {
        use sunrise_gameplay_common::game::api_values::TryIntoEngine;
        let stack = stack.try_into_engine(self.game.res.items())?;
        self.game
            .journal_set_item_entity_at(&mut *self.lp, self.key, stack);
        Ok(true)
    }
    fn set_pickup_delay(&mut self, ticks: i32) -> bool {
        self.game
            .journal_set_item_pickup_delay(&mut *self.lp, self.key, ticks);
        true
    }
    fn set_target(&mut self, target: Option<u128>) -> bool {
        self.game.journal_set_item_target(
            &mut *self.lp,
            self.key,
            target.map(sunrise_sim::lan::playerdata::uuid_ints),
        );
        true
    }
    fn set_delta_movement(&mut self, velocity: [f64; 3]) -> bool {
        if !velocity.iter().all(|v| v.is_finite()) {
            return false;
        }
        let current = self.base().velocity;
        let (_, kept) = self.game.journal_item_fields(&mut *self.lp, self.key);
        if let Some(kept) = kept {
            kept.velocity.get_or_insert(current);
        }
        let mut edit = self.game.edit_server(&mut *self.lp);
        let Some((mut actor, _)) = edit.turn_view(self.key) else {
            return false;
        };
        actor.set_velocity(sunrise_core::geometry::Vec3::new(
            velocity[0],
            velocity[1],
            velocity[2],
        ));
        true
    }
}

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// Asks the parts of the item entity `key` names whether its tick ends here; an item no part listens to is told nothing.
    pub(crate) fn item_update_halts(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some(item) = lp.common.lv.bodies.items.get(key) else {
            return false;
        };
        if !mod_api::__private::item_listens(mod_api::HookId::OnEntityItemUpdate, &item.stack.item)
        {
            return false;
        }
        let Some(epoch) = self.common.native_lifecycle.epoch() else {
            return false;
        };
        let Some(base) = lp.common.lv.store.base(key) else {
            return false;
        };
        let subject = mod_api::ItemEntityRef::new(mod_api::EntityRef::new(
            epoch,
            base.id,
            mod_api::Incarnation::ENTITY,
        ));
        // Hold the entry's routing identity across callbacks, even if a part changes the stack.
        let item_id = item.stack.item.clone();
        let item_key = mod_api::__private::item_key(&item_id);
        let mut canceled = false;
        let mut access = ItemEntityTickAccess::new(lp, self, subject);
        if access.live_key() != Some(key) {
            return false;
        }
        native_on_entity_item_update(mod_api::__private::OnEntityItemUpdateCall {
            subject: mod_api::ItemEntityServerScope::with_key(&mut access, &item_id, item_key),
            canceled: &mut canceled,
        });
        canceled
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod on_entity_item_update_tests {
    use super::*;

    /// One stack of `item` at rest on the floor, a pickup delay of 20 ticks.
    pub fn rest(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &str,
        x: f64,
        z: f64,
    ) -> u32 {
        game.spawn_item(lp, ItemStack::new(item, 1), [x, 64.0, z], [0.0; 3], 20);
        game.server.ticked_entities_through = game.server.next_entity;
        let store = &lp.common.lv.store;
        lp.common
            .lv
            .bodies
            .items
            .iter()
            .filter_map(|(key, _)| store.base(key))
            .map(|base| base.id.get())
            .max()
            .expect("the spawned item")
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
