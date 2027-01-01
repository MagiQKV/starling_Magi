use crate::game::{Result, transactions};
use sunrise_level::{block_entities::BlockEntityIdentity, sculk::Context as SculkContext};
use sunrise_sim::mobs::Who;
use sunrise_world::registry::BlockStateId;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static TEST_POSTED_EVENTS: std::cell::RefCell<
        Option<Vec<(&'static str, [f64; 3], Option<Who>)>>,
    > = const { std::cell::RefCell::new(None) };
    pub static TEST_POSTED_EVENT_ORDER: std::cell::RefCell<
        Option<Vec<(&'static str, Option<Who>, usize, usize)>>,
    > = const { std::cell::RefCell::new(None) };
}

pub trait EventsSideGameExt<'__sg>: crate::game::SideGame<'__sg> {
    // Level events and world update.

    fn side_process_level_events(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
    ) -> Result<()> {
        <Self::State as SideOps>::side_process_level_events(lp, self)
    }

    fn side_level_event_at(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        id: i32,
        pos: [i32; 3],
        data: i32,
    ) {
        <Self::State as SideOps>::side_level_event_at(lp, self, id, pos, data)
    }

    fn side_update_world(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        <Self::State as SideOps>::side_update_world(lp, self)
    }

    // Sculk and game events.

    fn side_post_block_game_event(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        event: &'static str,
        pos: [i32; 3],
        actor: Option<Who>,
        state: Option<BlockStateId>,
    ) {
        <Self::State as SideOps>::side_post_block_game_event(lp, self, event, pos, actor, state)
    }

    #[allow(dead_code)]
    fn side_post_game_event(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        event: &'static str,
        pos: [f64; 3],
        ctx: SculkContext,
    ) {
        <Self::State as SideOps>::side_post_game_event(lp, self, event, pos, ctx)
    }

    fn side_sculk_actor(&self) -> Option<Who> {
        <Self::State as SideOps>::side_sculk_actor(self)
    }

    // Animated block-entity bell hooks.

    #[allow(dead_code)]
    fn side_tick_bell(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: [i32; 3],
        tags: &sunrise_items::items::EntityTypeTags,
    ) {
        <Self::State as SideOps>::side_tick_bell(lp, self, pos, tags)
    }

    // Stats and container notifications for common callers.

    fn side_award_stat(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        category: &str,
        item: &str,
        amount: i32,
    ) {
        <Self::State as SideOps>::side_award_stat(lp, self, category, item, amount)
    }

    fn side_award_custom_stat(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        key: &str,
        amount: i32,
    ) {
        <Self::State as SideOps>::side_award_custom_stat(lp, self, key, amount)
    }

    #[allow(dead_code)]
    fn side_container_changed(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        key: (i32, i32, i32),
    ) {
        <Self::State as SideOps>::side_container_changed(lp, self, key)
    }

    // Transactions and journals.

    fn side_tx_close_storage_transaction(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        commit: bool,
    ) -> Option<transactions::StorageSettlement> {
        <Self::State as SideOps>::side_tx_close_storage_transaction(lp, self, commit)
    }

    fn side_tx_run_after(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        after: transactions::After,
    ) {
        <Self::State as SideOps>::side_tx_run_after(lp, self, after)
    }

    fn side_tx_container_change_effect(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        pos: (i32, i32, i32),
        holder: Option<BlockEntityIdentity>,
    ) -> transactions::After {
        <Self::State as SideOps>::side_tx_container_change_effect(lp, self, pos, holder)
    }

    fn side_tx_journal_player(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, uuid: u128) {
        <Self::State as SideOps>::side_tx_journal_player(lp, self, uuid)
    }

    #[inline(always)]
    fn side_tx_invalidate_placement_hopper(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: (i32, i32, i32),
    ) {
        <Self::State as SideOps>::side_tx_invalidate_placement_hopper(lp, self, pos);
    }

    fn side_tx_journal_block_entity(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: (i32, i32, i32),
    ) {
        <Self::State as SideOps>::side_tx_journal_block_entity(lp, self, pos)
    }

    fn side_tx_journal_menus(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        player: mod_api::PlayerRef,
    ) {
        <Self::State as SideOps>::side_tx_journal_menus(lp, self, player)
    }
}
impl<'__sg, T: crate::game::SideGame<'__sg>> EventsSideGameExt<'__sg> for T {}

// Generated by Shape G codemod from side_* role dispatchers.
pub trait SideOps: Sized + crate::game::HasTurn {
    type Game<'g>;

    fn side_process_level_events(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
    ) -> Result<()>;
    fn side_level_event_at(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        id: i32,
        pos: [i32; 3],
        data: i32,
    );
    fn side_update_world(lp: &mut crate::game::Turn<Self::TurnSide>, game: &mut Self::Game<'_>);
    fn side_post_block_game_event(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        event: &'static str,
        pos: [i32; 3],
        actor: Option<Who>,
        state: Option<BlockStateId>,
    );
    fn side_post_game_event(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        event: &'static str,
        pos: [f64; 3],
        ctx: SculkContext,
    );
    fn side_sculk_actor(game: &Self::Game<'_>) -> Option<Who>;
    fn side_tick_bell(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        pos: [i32; 3],
        tags: &sunrise_items::items::EntityTypeTags,
    );
    fn side_award_stat(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        category: &str,
        item: &str,
        amount: i32,
    );
    fn side_award_custom_stat(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        key: &str,
        amount: i32,
    );
    fn side_container_changed(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        key: (i32, i32, i32),
    );
    fn side_tx_close_storage_transaction(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        commit: bool,
    ) -> Option<transactions::StorageSettlement>;
    fn side_tx_run_after(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        after: transactions::After,
    );
    fn side_tx_container_change_effect(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        pos: (i32, i32, i32),
        holder: Option<BlockEntityIdentity>,
    ) -> transactions::After;
    fn side_tx_journal_player(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        uuid: u128,
    );
    fn side_tx_invalidate_placement_hopper(
        _lp: &mut crate::game::Turn<Self::TurnSide>,
        _game: &mut Self::Game<'_>,
        _pos: (i32, i32, i32),
    ) {
    }
    fn side_tx_journal_block_entity(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        pos: (i32, i32, i32),
    );
    fn side_tx_journal_menus(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        player: mod_api::PlayerRef,
    );
}
