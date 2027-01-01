#[cfg(feature = "client")]
#[allow(unused_variables)]
impl SideOps for crate::game::client_side::ClientState {
    type Game<'g> = crate::game::ClientGame<'g>;

    fn side_has_remote(&self) -> bool {
        self.remote.is_some()
    }

    fn side_use_prediction(&self) -> Option<UsePrediction> {
        self.remote.as_ref()?.use_prediction
    }

    fn side_fire_pending_block_entity_loads(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
    ) {
        {
            game.client_fire_pending_block_entity_loads(lp);
        }
    }
    fn side_creative_holders(game: &Self::Game<'_>) -> Option<Holders> {
        game.client_creative_holders()
    }
    fn side_creative_catalog<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> &'__side_g Arc<Catalog> {
        game.client_creative_catalog()
    }
    fn side_reset_creative_screen(game: &mut Self::Game<'_>) {
        {
            game.client_reset_creative_screen();
        }
    }
    fn side_publish_creative_order(game: &Self::Game<'_>, lists: &[Arc<TabContents>]) {
        sunrise_hooks::items::engine::set_creative_order(
            game.client.creative_screen.0.stock_order(lists),
        );
    }

    fn side_sync_native_setting_ui_row(
        game: &mut Self::Game<'_>,
        owner: &str,
        spec: &mod_api::SettingSpec,
        value: mod_api::SettingValue,
    ) {
        game.sync_native_setting_ui_row(owner, spec, value);
    }

    fn side_ask_swim_eligibility(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        check: SwimmingCheck,
    ) -> Option<bool> {
        game.client_ask_swim_eligibility(lp, check)
    }
    fn side_acting_id(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) -> u128 {
        game.client_acting_id(lp)
    }
    fn side_player_capture(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        uuid: u128,
    ) -> Option<PlayerCapture> {
        if uuid != game.client_acting_id(lp) {
            return None;
        }
        let guard = lp.common.pl.player.current_guard()?;
        Some(PlayerCapture {
            player: PlayerKey::CONSOLE,
            body: BodyGuard::Console(sunrise_sim::lan::player_record::PlayerBody {
                key: PlayerKey::CONSOLE,
                guard,
            }),
            level: LevelKey::of(&lp.common.lv),
            eye: game.common.eye_position(&lp.common)?,
        })
    }
    fn side_clicker(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) -> (u128, i32) {
        game.client_clicker(lp)
    }
    fn side_acting_or_local_player(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<PlayerRef> {
        game.client_acting_or_local_player()
    }
    fn side_chunks_loaded(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        {
            game.client_chunks_loaded(lp);
        }
    }
    fn side_chunks_unloaded(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        unloaded: &[Arc<Chunk>],
    ) {
        {
            game.client_chunks_unloaded(unloaded);
        }
    }
    fn side_apply_after_use_components(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        stack: &ItemStack,
    ) {
        {
            game.client_apply_after_use_components(lp, stack);
        }
    }
}
use mod_api::PlayerRef;
use mod_api::SwimmingCheck;
use std::sync::Arc;
use sunrise_gameplay_common::game::side_ops::modapi_hooks::{SideOps, UsePrediction};
use sunrise_gameplay_common::game::transactions::{BodyGuard, LevelKey, PlayerCapture, PlayerKey};
use sunrise_items::creative_catalog::Catalog;
use sunrise_items::creative_catalog::Holders;
use sunrise_items::creative_catalog::TabContents;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
