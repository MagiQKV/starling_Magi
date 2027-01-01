use super::Hit;
use sunrise_game_data::Result;
use sunrise_items::items::ItemStack;

impl crate::game::ServerGame<'_> {
    /// `CampfireBlock.useItemOn` with `held` in the hand that acts, the block
    /// at `pos` clicked: true when it doused a lit campfire (SUCCESS).
    pub fn use_campfire_douse(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: &Hit,
        held: Option<&ItemStack>,
    ) -> Result<bool> {
        let pos = hit.pos;
        let (Some(used), Some(mut state)) = (held.cloned(), self.campfire_to_douse(lp, pos, held))
        else {
            return Ok(false);
        };
        state.properties.insert("lit".into(), "false".into());
        let Ok(unlit) = self.common.pack.assets.registry.resolve(&state) else {
            return Ok(false);
        };
        let Some(unlit) = self.modified_campfire(lp, hit, &used, unlit) else {
            return Ok(false);
        };
        // Level event 1009 (SOUND_EXTINGUISH_FIRE) goes to every player.
        self.server_level_event_at(lp, 1009, pos, 0);
        self.post_block_game_event(lp, "minecraft:block_change", pos, self.sculk_actor(), None);
        self.level_set(lp, pos, unlit)?;
        self.damage_held(lp, 1);
        // ServerPlayerGameMode.useItemOn: the action was consumed.
        self.trigger_block(lp, "minecraft:item_used_on_block", pos, &used);
        Ok(true)
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::campfire_douse::CampfireDouseGameExt1 as _;
