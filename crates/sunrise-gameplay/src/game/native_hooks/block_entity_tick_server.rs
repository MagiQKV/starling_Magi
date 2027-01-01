use super::*;
use mod_api::{
    BlockEntityAccess, BlockEntityItemError, BlockEntityRef, BlockEntityScope, BlockEntityView,
    ResidentBlockEntity, ServerHost, TransactionContext, TransactionScopeError,
    TransactionUnavailable,
};
use std::collections::HashMap;
use sunrise_core::nbt::{Compound, JavaString, Tag};
use sunrise_gameplay_common::game::{
    api_values::{TryIntoApi, TryIntoEngine},
    transactions::OpenTransactions,
};
use sunrise_gameplay_common::hoppers::HopperState;
use sunrise_items::items::Items;
use sunrise_level::{
    block_entities::BlockEntityLoan, chunk_map::ChunkMap, fast_hash::FxHashMap,
    world::ModifiedChunks,
};

/// Dispatch the one resident server ticker; the scope owns access to the Host.
pub(in crate::game) fn native_block_entity_tick(
    kind: mod_api::BlockEntityTypeKey,
    subject: mod_api::BlockEntityScope<'_>,
) {
    crate::game::native_hooks::fire::fire_block_entity_tick(kind, subject);
}

pub(in crate::game) fn valid_tick_subject(block: &str, entity: &EngineBlockEntity) -> bool {
    sunrise_game_data::block_entity_types::valid(block, entity.id()) == Some(true)
}

#[derive(Clone, Copy)]
pub enum Loan {
    // Reuse the ticker's validity result for this instance and state.
    Tick(Option<BlockStateId>),
    Menu(BlockStateId),
    OnLoad,
}

pub struct ResidentBlockEntityAccess<'g, 'w> {
    pub at: crate::game::server_side::ServerAt<'g, 'w>,
    pub(in crate::game) subject: Option<BlockEntityRef>,
    pub(in crate::game) loan: Loan,
    pub(in crate::game) items_changed: bool,
}

impl<'g, 'w> ResidentBlockEntityAccess<'g, 'w> {
    pub fn new(
        lp: &'g mut crate::game::server_side::ServerTurn,
        game: &'g mut crate::game::ServerGame<'w>,
        subject: Option<BlockEntityRef>,
        loan: Loan,
    ) -> Self {
        Self {
            at: crate::game::server_side::ServerAt { g: game, lp },
            subject,
            loan,
            items_changed: false,
        }
    }

    pub(in crate::game) fn on_load(
        lp: &'g mut crate::game::server_side::ServerTurn,
        game: &'g mut crate::game::ServerGame<'w>,
        subject: BlockEntityRef,
    ) -> Self {
        Self::new(lp, game, Some(subject), Loan::OnLoad)
    }
}

pub(in crate::game) struct ServerBlockEntityData<'a> {
    pub(in crate::game) level: sunrise_gameplay_common::game::transactions::LevelKey,
    pub(in crate::game) pos: Pos,
    pub(in crate::game) loan: BlockEntityLoan<'a>,
    pub(in crate::game) slot_count: usize,
    pub(in crate::game) items: &'a Items,
    pub(in crate::game) journal: &'a mut OpenTransactions,
    pub(in crate::game) chunks: &'a ChunkMap,
    pub(in crate::game) names: &'a FxHashMap<Pos, Tag>, // LOOKUP
    pub(in crate::game) hoppers: &'a HashMap<Pos, HopperState>,
    pub(in crate::game) menu: Option<(&'a mut ModifiedChunks, &'a mut bool)>,
    pub(in crate::game) dirty: bool,
}

impl ServerBlockEntityData<'_> {
    pub(in crate::game) fn entity(&self) -> &EngineBlockEntity {
        self.loan.entity
    }

    pub(in crate::game) fn edit(&mut self, saved: bool) -> &mut EngineBlockEntity {
        self.dirty |= saved;
        self.journal.journal_block_entity_loan(
            self.level,
            self.pos,
            &self.loan,
            self.chunks,
            self.names.get(&self.pos),
            self.hoppers.get(&self.pos).copied(),
        );
        self.loan.entity
    }
}

impl Drop for ServerBlockEntityData<'_> {
    fn drop(&mut self) {
        if self.dirty
            && let Some((modified, _)) = &mut self.menu
        {
            let (x, _, z) = self.pos;
            self.journal
                .mark_scoped_menu_write(self.level, (x >> 4, z >> 4), modified);
        }
    }
}

impl ResidentBlockEntity for ServerBlockEntityData<'_> {
    fn id(&self) -> &str {
        self.entity().id()
    }
    fn data_slots(&self) -> &[i32] {
        &self.entity().data
    }

    fn set_data_slot(&mut self, slot: u32, value: i32) -> bool {
        let index = slot as usize;
        if self
            .entity()
            .data
            .get(index)
            .is_none_or(|old| *old == value)
        {
            return false;
        }
        self.edit(false).data[index] = value;
        true
    }

    fn set_data_slots(&mut self, data: &[i32]) -> bool {
        if self.entity().data == data {
            return false;
        }
        let dest = &mut self.edit(false).data;
        dest.clear();
        dest.extend_from_slice(data);
        true
    }

    fn nbt(&self) -> &Compound {
        &self.entity().nbt
    }

    fn set_nbt(&mut self, key: JavaString, value: Option<Tag>) -> bool {
        let is_items = key.0.iter().copied().eq("Items".encode_utf16());
        if ["id", "x", "y", "z", sunrise_level::containers::SHAPES_KEY]
            .iter()
            .any(|reserved| key.0.iter().copied().eq(reserved.encode_utf16()))
            || (is_items && self.slot_count > 0)
            || value.as_ref().is_some_and(|tag| {
                matches!(tag, Tag::End) || sunrise_game_data::nbt_path::too_deep(tag, 1)
            })
        {
            return false;
        }
        let unchanged = if is_items && !self.entity().items.is_empty() {
            sunrise_sim::save::block_entity_encode::mod_items(self.entity(), self.items) == value
        } else {
            self.entity().nbt.get(&key) == value.as_ref()
        };
        if unchanged {
            return false;
        }
        let entity = self.edit(true);
        if is_items {
            entity.items.clear();
        }
        match value {
            Some(tag) => {
                entity.nbt.insert(key, tag);
            }
            None => {
                entity.nbt.remove(&key);
            }
        }
        true
    }

    fn item_slots(&self) -> usize {
        self.slot_count
    }

    fn item_slot(&self, slot: u32) -> Option<(&str, u32)> {
        let index = slot as usize;
        if index >= self.slot_count {
            return None;
        }
        let stack = self.entity().items.get(index)?.as_ref()?;
        Some((&stack.item, stack.count))
    }

    fn copy_item_slot(&self, slot: u32) -> Option<mod_api::ItemStack> {
        self.entity()
            .items
            .get(slot as usize)?
            .as_ref()?
            .try_into_api()
            .ok()
    }

    fn set_item_slot(
        &mut self,
        slot: u32,
        stack: Option<mod_api::ItemStack>,
    ) -> Result<bool, BlockEntityItemError> {
        let index = slot as usize;
        let slots = self.slot_count;
        if index >= slots {
            return Err(BlockEntityItemError::SlotOutOfBounds {
                slot,
                slots: slots as u32,
            });
        }
        let stack = stack
            .as_ref()
            .map(|stack| stack.try_into_engine(self.items))
            .transpose()?;
        let entity = self.entity();
        if entity.items.get(index).and_then(Option::as_ref) == stack.as_ref()
            && !entity.has_opaque_item_slot(index)
        {
            return Ok(false);
        }
        if let Some((_, changed)) = &mut self.menu {
            **changed = true;
        }
        let entity = self.edit(true);
        *entity.item_slot_mut(index) = stack;
        Ok(true)
    }

    fn set_client_update_fields(&mut self, fields: Compound) {
        if !fields.is_empty() || self.entity().has_client_update_fields() {
            self.edit(false).set_client_update_fields(fields);
        }
    }
}

impl BlockEntityAccess for ResidentBlockEntityAccess<'_, '_> {
    fn with_view(&mut self, call: &mut dyn FnMut(BlockEntityView<'_>)) {
        use mod_api::__private::game::Fields;
        let Some(subject) = self.subject else { return };
        let target = subject.fields();
        let [x, y, z] = target.position;
        if self.at.g.handle_dim(self.at.lp, target.level) != Ok(self.at.lp.common.lv.dim())
            || !self.at.lp.common.lv.world.loaded(x, z)
        {
            return;
        }
        let live_state = self.at.lp.common.lv.world.block(x, y, z);
        if matches!(self.loan, Loan::Menu(admitted) if admitted != live_state) {
            return;
        }
        let Ok(state) = live_state.try_into_api() else {
            return;
        };
        let slot_count = self
            .at
            .lp
            .common
            .lv
            .world
            .block_entities
            .mod_container(live_state.0)
            .map_or(0, |c| c.slots);
        let pos = (x, y, z);
        let level =
            sunrise_gameplay_common::game::transactions::LevelKey::of(&self.at.lp.common.lv);
        let common = &mut self.at.g.common;
        let Some(loan) = self
            .at
            .lp
            .common
            .lv
            .world
            .block_entities
            .loan_mod_entity(pos, target.generation)
        else {
            return;
        };
        if let Loan::Tick(checked) = &mut self.loan
            && *checked != Some(live_state)
        {
            if !valid_tick_subject(&common.res.facts().get(live_state).name, loan.entity) {
                return;
            }
            *checked = Some(live_state);
        }
        let mut data = ServerBlockEntityData {
            level,
            pos,
            loan,
            slot_count,
            items: common.res.items(),
            journal: &mut common.transactions,
            chunks: &self.at.lp.common.lv.world.chunks,
            names: &self.at.lp.common.lv.world.block_names,
            hoppers: &self.at.lp.lv.hoppers,
            menu: matches!(self.loan, Loan::Menu(_)).then_some((
                &mut self.at.lp.common.lv.world.modified,
                &mut self.items_changed,
            )),
            dirty: false,
        };
        call(BlockEntityView::new(subject, state, &mut data));
    }

    fn host(&mut self) -> &mut dyn ServerHost {
        &mut self.at
    }

    fn with_current_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn BlockEntityAccess,
            &'loan TransactionContext,
        ),
    ) -> Result<(), TransactionUnavailable> {
        let frame = self
            .at
            .g
            .current_storage_frame()
            .ok_or(TransactionUnavailable)?;
        frame.lend(|tx| callback(self, tx));
        Ok(())
    }

    fn with_transaction_scope(
        &mut self,
        call: &mut dyn for<'loan> FnMut(
            &'loan mut dyn BlockEntityAccess,
            &'loan TransactionContext,
        ) -> bool,
    ) -> Result<bool, TransactionScopeError> {
        let (subject, loan) = (self.subject, self.loan);
        let committed = self.at.g.scoped_storage(&mut *self.at.lp, |game, lp, tx| {
            let mut child = ResidentBlockEntityAccess::new(lp, game, subject, loan);
            call(&mut child, tx).then_some(child.items_changed)
        })?;
        if let Some(changed) = committed {
            self.items_changed |= changed;
        }
        Ok(committed.is_some())
    }
}

impl crate::game::ServerGame<'_> {
    /// The resident mod block entity and admitted block state behind a menu callback.
    pub fn resident_block_entity_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> Option<(BlockEntityRef, BlockStateId)> {
        let level = self.level(lp, lp.common.lv.dim().id())?;
        let handle = self.block_entity(lp, level, [pos.0, pos.1, pos.2])?;
        matches!(
            lp.common.lv.world.block_entities.get(&pos),
            Some(BlockEntity::Mod(_))
        )
        .then(|| (handle, lp.common.lv.world.block(pos.0, pos.1, pos.2)))
    }
    /// `LevelChunk.BoundTickingBlockEntity.tick` for a resident mod block entity.
    /// Returns whether a ticker ran, so skipped rows have no after-slot: one whose only ticker a
    /// panic switched off is skipped like one of a mod that is off (#7314).
    pub(crate) fn tick_mod_block_entity_loaded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> bool {
        use sunrise_level::block_entities::Ticking;

        self.ensure_block_entity_tables(lp);
        let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get(&pos) else {
            return false;
        };
        let Some(kind) = entity.tick_kind() else {
            return false;
        };
        let Some(generation) = lp.common.lv.world.block_entities.generation(&pos) else {
            return false;
        };
        let live_state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
        // A typed ticker is only bound to a registered type with a numeric id.
        let numeric = entity.numeric_id().expect("registered ticker type");
        match lp
            .common
            .lv
            .world
            .block_entities
            .mod_ticking(live_state.0, numeric)
        {
            Ticking::Yes => {}
            Ticking::Idle => return false,
            Ticking::No => {
                if let Some(id) = lp
                    .common
                    .lv
                    .world
                    .block_entities
                    .record_invalid_mod_tick(pos, generation)
                {
                    let block = &self.common.res.facts().get(live_state).name;
                    log::warn!("Block entity {id} at {pos:?} cannot tick on {block}");
                }
                return false;
            }
        }
        // No live ticker (its mod off, or poisoned by an earlier panic): nothing ticks it.
        if !mod_api::__private::block_entity_ticker_runs(kind) {
            return false;
        }
        let Some(level) = self.level(lp, lp.common.lv.dim().id()) else {
            return false;
        };
        let subject =
            mod_api::__private::game::block_entity_ref(level, [pos.0, pos.1, pos.2], generation);
        let mut access =
            ResidentBlockEntityAccess::new(lp, self, Some(subject), Loan::Tick(Some(live_state)));
        native_block_entity_tick(kind, BlockEntityScope::new(&mut access));
        lp.common
            .lv
            .world
            .block_entities
            .clear_ticker_warning(pos, generation);
        true
    }
}

impl<'g, 'w> ResidentBlockEntityAccess<'g, 'w> {
    pub fn blockless(
        lp: &'g mut crate::game::server_side::ServerTurn,
        game: &'g mut crate::game::ServerGame<'w>,
    ) -> Self {
        Self::new(lp, game, None, Loan::OnLoad)
    }
    pub fn for_handle(
        lp: &'g mut crate::game::server_side::ServerTurn,
        game: &'g mut crate::game::ServerGame<'w>,
        subject: BlockEntityRef,
        state: BlockStateId,
    ) -> Self {
        Self::new(lp, game, Some(subject), Loan::Menu(state))
    }
    pub fn items_changed(&self) -> bool {
        self.items_changed
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
