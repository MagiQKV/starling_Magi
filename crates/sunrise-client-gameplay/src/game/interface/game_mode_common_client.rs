use crate::game::ClientGame;
use sunrise_command::args::GameMode;
use sunrise_items::items::ItemStack;

impl ClientGame<'_> {
    /// `MultiPlayerGameMode.canHurtPlayer()` and `hasExperience()` (`localPlayerMode.isSurvival()`).
    pub fn can_hurt_player(&self, lp: &crate::game::ClientTurn) -> bool {
        matches!(lp.common.pl.mode, GameMode::Survival | GameMode::Adventure)
    }
    /// `ItemStack.canPlaceOnBlockInAdventureMode` of the stack a use names.
    pub(in crate::game::client_side) fn stack_can_place_on_in_adventure(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
        clicked: [i32; 3],
    ) -> bool {
        self.stack_adventure_predicate(lp, stack, "minecraft:can_place_on", clicked)
    }
}

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;
