#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_process_level_events(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) -> Result<()> {
        game.server_process_level_events(lp)
    }
    fn side_level_event_at(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        id: i32,
        pos: [i32; 3],
        data: i32,
    ) {
        {
            game.server_level_event_at(lp, id, pos, data);
        }
    }
    fn side_update_world(lp: &mut crate::game::server_side::ServerTurn, game: &mut Self::Game<'_>) {
        {
            game.server_update_world(lp);
        }
    }
    fn side_post_block_game_event(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        event: &'static str,
        pos: [i32; 3],
        actor: Option<Who>,
        state: Option<BlockStateId>,
    ) {
        {
            game.server_post_block_game_event(lp, event, pos, actor, state);
        }
    }
    fn side_post_game_event(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        event: &'static str,
        pos: [f64; 3],
        ctx: SculkContext,
    ) {
        {
            game.server_post_game_event(lp, event, pos, ctx);
        }
    }
    fn side_sculk_actor(game: &Self::Game<'_>) -> Option<Who> {
        game.server_sculk_actor()
    }
    fn side_tick_bell(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        pos: [i32; 3],
        tags: &sunrise_items::items::EntityTypeTags,
    ) {
        {
            game.server_tick_bell(lp, pos, tags);
        }
    }
    fn side_award_stat(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        category: &str,
        item: &str,
        amount: i32,
    ) {
        {
            game.server_award_stat(lp, category, item, amount);
        }
    }
    fn side_award_custom_stat(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        key: &str,
        amount: i32,
    ) {
        {
            game.server_award_custom_stat(lp, key, amount);
        }
    }
    fn side_container_changed(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        key: (i32, i32, i32),
    ) {
        {
            game.server_container_changed(lp, key);
        }
    }
    fn side_tx_close_storage_transaction(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        commit: bool,
    ) -> Option<transactions::StorageSettlement> {
        game.server_tx_close_storage_transaction(lp, commit)
    }
    fn side_tx_run_after(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        after: transactions::After,
    ) {
        {
            game.server_tx_run_after(lp, after);
        }
    }
    fn side_tx_container_change_effect(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        pos: (i32, i32, i32),
        holder: Option<BlockEntityIdentity>,
    ) -> transactions::After {
        game.server_tx_container_change_effect(lp, pos, holder)
    }
    fn side_tx_journal_player(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        uuid: u128,
    ) {
        {
            game.server_tx_journal_player(lp, uuid);
        }
    }
    fn side_tx_invalidate_placement_hopper(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        pos: (i32, i32, i32),
    ) {
        lp.lv.hoppers.remove(&pos);
    }
    fn side_tx_journal_block_entity(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        pos: (i32, i32, i32),
    ) {
        {
            game.server_tx_journal_block_entity(lp, pos);
        }
    }
    fn side_tx_journal_menus(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        player: mod_api::PlayerRef,
    ) {
        {
            game.server_tx_journal_menus(lp, player);
        }
    }
}
use sunrise_gameplay_common::game::Result;
use sunrise_gameplay_common::game::side_ops::events::SideOps;
use sunrise_gameplay_common::game::transactions;
use sunrise_level::block_entities::BlockEntityIdentity;
use sunrise_level::sculk::Context as SculkContext;
use sunrise_sim::mobs::Who;
use sunrise_world::registry::BlockStateId;
