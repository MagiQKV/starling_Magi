use mod_api::__private::game::*;
use mod_api::*;
use sunrise_gameplay_common::game::api_values::{TryIntoApi, TryIntoEnginePreservingCount};
use sunrise_gameplay_common::game::item_snapshot::ItemSnapshotGameExt1 as _;

sunrise_gameplay_common::impl_shared_phase_contexts!(crate::game::server_side::ServerAt<'_, '_>);
sunrise_gameplay_common::impl_shared_phase_contexts!(crate::game::server_side::ServerAtRef<'_, '_>);
use sunrise_gameplay_common::game::SideGame as _;

impl Host for crate::game::server_side::ServerAt<'_, '_> {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
}
impl Host for crate::game::server_side::ServerAtRef<'_, '_> {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
    fn is_client_side(&self) -> bool {
        // This game is the logical server's: the integrated server thread or a dedicated one.
        false
    }
}

impl ServerHost for crate::game::server_side::ServerAt<'_, '_> {
    fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
        Some(BackendMutRef::of(self))
    }

    fn with_current_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(&'loan mut dyn ServerHost, &'loan TransactionContext),
    ) -> Result<(), TransactionUnavailable> {
        let frame = self
            .g
            .current_storage_frame()
            .ok_or(TransactionUnavailable)?;
        frame.lend(|tx| callback(self, tx));
        Ok(())
    }

    fn with_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn ServerHost,
            &'loan TransactionContext,
        ) -> bool,
    ) -> Result<bool, TransactionScopeError> {
        self.g
            .scoped_storage(&mut *self.lp, |game, lp, tx| {
                callback(&mut game.at(lp), tx).then_some(())
            })
            .map(|settled| settled.is_some())
    }

    fn with_scratch_stack_scope(
        &mut self,
        stack: ItemStack,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn ServerHost,
            &'loan TransactionContext,
            &'loan ItemPlace,
        ) -> bool,
    ) -> Result<Option<Option<ItemStack>>, ScratchScopeError> {
        let engine_stack = self
            .g
            .stack_boundary_items()
            .ok_or(StackWriteError::Unavailable)
            .and_then(|items| stack.try_into_engine_preserving_count(&items))
            .map_err(ScratchScopeError::Stack)?;
        let taken = self
            .g
            .scratch_scope(
                &mut *self.lp,
                Some(engine_stack.item.clone()),
                engine_stack,
                |game, lp, tx, place| callback(&mut game.at(lp), tx, place),
            )
            .map_err(ScratchScopeError::Transaction)?;
        Ok(taken.map(|taken| taken.stack.and_then(|stack| stack.try_into_api().ok())))
    }

    fn with_scratch_slots_scope(
        &mut self,
        stack: ItemStack,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn ServerHost,
            &'loan TransactionContext,
            &'loan ItemPlace,
        ) -> bool,
    ) -> Result<Option<(Option<ItemStack>, Option<ItemStack>)>, ScratchScopeError> {
        let engine_stack = self
            .g
            .stack_boundary_items()
            .ok_or(StackWriteError::Unavailable)
            .and_then(|items| stack.try_into_engine_preserving_count(&items))
            .map_err(ScratchScopeError::Stack)?;
        let taken = self
            .g
            .scratch_scope(&mut *self.lp, None, engine_stack, |game, lp, tx, place| {
                callback(&mut game.at(lp), tx, place)
            })
            .map_err(ScratchScopeError::Transaction)?;
        Ok(taken.map(|taken| {
            (
                taken.stack.and_then(|stack| stack.try_into_api().ok()),
                taken.overflow.and_then(|stack| stack.try_into_api().ok()),
            )
        }))
    }

    fn transaction_matches(&self, expected: Option<&TransactionContext>) -> bool {
        match (self.g.current_storage_frame(), expected) {
            (Some(frame), Some(tx)) => frame.matches(tx),
            (None, None) => true,
            _ => false,
        }
    }

    fn enlist_snapshot_journal(
        &mut self,
        tx: &TransactionContext,
        id: mod_api::__private::SnapshotJournalId,
        capture: &mut dyn FnMut() -> mod_api::__private::SnapshotEntry,
    ) -> Result<(), InvalidTransactionContext> {
        if !self.g.transaction_context_is_current(tx) {
            return Err(InvalidTransactionContext);
        }
        let Some(level) = self.g.common.transactions.last_mut() else {
            return Err(InvalidTransactionContext);
        };
        level.snapshot_journals.enlist(id, capture);
        Ok(())
    }
}

impl Backend for crate::game::server_side::ServerAt<'_, '_> {}
impl Backend for crate::game::server_side::ServerAtRef<'_, '_> {}
impl BackendMut for crate::game::server_side::ServerAt<'_, '_> {}
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::transactions::scratch::ScratchGameExt1 as _;

sunrise_gameplay_common::game::native_tags::impl_tags!(
    crate::game::server_side::ServerAt<'_, '_>,
    view,
    sunrise_gameplay_common::game::tables::WorldTablesExt::native_tag_items(&*view.g),
    sunrise_gameplay_common::game::tables::WorldTablesExt::loaded_biome_keys(&*view.g),
    sunrise_gameplay_common::game::side_ops::modapi_modding::ModapiModdingSideGameExt::side_custom_tag_source(&*view.g)
);

sunrise_gameplay_common::game::native_tags::impl_tags!(
    crate::game::server_side::ServerAtRef<'_, '_>,
    view,
    sunrise_gameplay_common::game::tables::WorldTablesExt::native_tag_items(view.g),
    sunrise_gameplay_common::game::tables::WorldTablesExt::loaded_biome_keys(view.g),
    sunrise_gameplay_common::game::side_ops::modapi_modding::ModapiModdingSideGameExt::side_custom_tag_source(view.g)
);

include!(concat!(env!("OUT_DIR"), "/game_host_generated.rs"));

pub(crate) mod services;
