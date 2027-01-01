#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_has_remote(&self) -> bool {
        false
    }

    fn side_use_prediction(&self) -> Option<UsePrediction> {
        None
    }

    fn side_fire_pending_block_entity_loads(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        {
            game.server_fire_pending_block_entity_loads(lp);
        }
    }
    fn side_creative_holders(game: &Self::Game<'_>) -> Option<Holders> {
        game.server_creative_holders()
    }
    fn side_creative_catalog<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> &'__side_g Arc<Catalog> {
        game.server_creative_catalog()
    }
    fn side_reset_creative_screen(game: &mut Self::Game<'_>) {
        {}
    }
    fn side_publish_creative_order(_game: &Self::Game<'_>, _lists: &[Arc<TabContents>]) {}

    fn side_sync_native_setting_ui_row(
        _game: &mut Self::Game<'_>,
        _owner: &str,
        _spec: &mod_api::SettingSpec,
        _value: mod_api::SettingValue,
    ) {
    }

    fn side_ask_swim_eligibility(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        check: SwimmingCheck,
    ) -> Option<bool> {
        game.server_ask_swim_eligibility(lp, check)
    }
    fn side_acting_id(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) -> u128 {
        game.server_acting_id(lp)
    }
    fn side_player_capture(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        uuid: u128,
    ) -> Option<PlayerCapture> {
        game.server_player_capture(lp, uuid)
    }
    fn side_clicker(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) -> (u128, i32) {
        game.server_clicker(lp)
    }
    fn side_acting_or_local_player(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<PlayerRef> {
        game.server_acting_or_local_player(lp)
    }
    fn side_chunks_loaded(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        {
            game.server_chunks_loaded(lp);
        }
    }
    fn side_chunks_unloaded(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        unloaded: &[Arc<Chunk>],
    ) {
        {
            game.server_chunks_unloaded(lp, unloaded);
        }
    }
    fn side_apply_after_use_components(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        stack: &ItemStack,
    ) {
        {
            game.server_apply_after_use_components(lp, stack);
        }
    }
}
impl crate::game::ServerGame<'_> {
    /// The record, body, level and eye of the player `uuid` names, as they are now.
    pub(in crate::game) fn server_player_capture(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: u128,
    ) -> Option<PlayerCapture> {
        let player = self.record_of_uuid(lp, uuid)?;
        let (acting, acting_body) = self.acting_record(lp)?;
        let (body, target) = if player == acting {
            (acting_body, Target::Player)
        } else {
            let conn = self.server.players.identity(player)?.conn;
            let guest = self.server.lan.as_ref()?.hub.guest(conn)?;
            (
                crate::game::state_seam::PlayerId::guest(guest).journal_guard(),
                Target::Guest(conn),
            )
        };
        let dim = self.target_level(lp, target);
        let instance = self.server.levels.0.level_instance(&lp.common.lv, dim)?;
        let eye = match target {
            Target::Player => self.common.eye_position(&lp.common),
            _ => None,
        }
        .or_else(|| {
            let at = self.target_position(lp, target)?;
            Some([
                at[0],
                at[1] + self.server_target_eye_height(lp, target),
                at[2],
            ])
        })?;
        Some(PlayerCapture {
            player,
            body,
            level: LevelKey { dim, instance },
            eye,
        })
    }
}
use mod_api::PlayerRef;
use mod_api::SwimmingCheck;
use std::sync::Arc;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::side_ops::modapi_hooks::{SideOps, UsePrediction};
use sunrise_gameplay_common::game::transactions::{LevelKey, PlayerCapture};
use sunrise_items::creative_catalog::Catalog;
use sunrise_items::creative_catalog::Holders;
use sunrise_items::creative_catalog::TabContents;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
