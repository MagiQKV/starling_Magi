use crate::game::ServerGame;
use sunrise_gameplay_common::game::{api_values, cauldron_interactions::Callback};
use sunrise_sim::first_person_sim::Hand;

impl ServerGame<'_> {
    /// Invoke a mod's authoritative cauldron interaction on the server.
    pub(in crate::game::server_side) fn use_mod_cauldron(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        under_water: bool,
        callback: &Callback,
    ) -> sunrise_sim::cauldron::Outcome {
        use mod_api::{CauldronDecision, CauldronUse};
        use sunrise_gameplay_common::game::api_values::TryIntoApi;
        use sunrise_sim::cauldron::Outcome;
        let Some(guard) = callback.guard.as_ref() else {
            log::warn!(
                "cauldron interaction for mod {} has no installed owner",
                callback.owner
            );
            return Outcome::Consume;
        };
        let input = (|| -> std::result::Result<CauldronUse, String> {
            let held = self
                .common
                .held(&lp.common)
                .cloned()
                .ok_or_else(|| "missing held stack".to_owned())?;
            let before = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            let index = api_values::block_state::current()
                .map_err(|err| format!("block state index unavailable: {err:?}"))?;
            let state = index
                .to_api(before)
                .map_err(|err| format!("block state {before:?} unavailable: {err:?}"))?;
            let epoch = self
                .common
                .native_lifecycle
                .epoch()
                .ok_or_else(|| "no active world epoch".to_owned())?;
            let player_id = self.native_acting_id(lp);
            let player = match self.player(lp, player_id) {
                Some(player) => player,
                None => {
                    // A fake player can be the acting body without an online-player entry.
                    let record = self
                        .server
                        .players
                        .actor()
                        .and_then(|key| self.server.players.record_token(key))
                        .ok_or_else(|| "no acting player record".to_owned())?;
                    mod_api::__private::game::player_ref(epoch, record, player_id)
                }
            };
            let level = self.level_ref(epoch, lp.common.lv.dim().key());
            let held = held
                .try_into_api()
                .map_err(|err| format!("held stack projection failed: {err:?}"))?;
            Ok(CauldronUse {
                level,
                pos,
                state,
                player,
                hand: match self.common.hand {
                    Hand::Main => mod_api::Hand::Main,
                    Hand::Off => mod_api::Hand::Off,
                },
                held,
                underwater: under_water,
                creative: lp.common.pl.creative,
            })
        })();
        let input = match input {
            Ok(input) => input,
            Err(why) => {
                log::warn!(
                    "cauldron interaction input refused for mod {}: {why}",
                    callback.owner
                );
                return Outcome::Consume;
            }
        };
        let decision = guard.call(|| {
            callback.handler.interact(
                &mut crate::game::server_side::ServerAt {
                    g: &mut *self,
                    lp: &mut *lp,
                },
                &input,
            )
        });
        match decision {
            Ok(CauldronDecision::Success) => Outcome::Success,
            Ok(CauldronDecision::Consume) => Outcome::Consume,
            Ok(_) => Outcome::Pass,
            Err(why) => {
                log::warn!("cauldron interaction refused: {why:?}");
                Outcome::Consume
            }
        }
    }
}

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
