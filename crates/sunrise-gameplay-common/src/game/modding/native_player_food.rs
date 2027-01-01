//! Player food and experience reads for native mods (`PlayerRef`).
use mod_api::{PlayerExperience, PlayerRef};
use sunrise_sim::entities::Experience;

pub trait NativePlayerFoodGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `FoodData.needsFood`: the food level is below 20.
    fn player_needs_food(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<bool> {
        Some(self.player_food(lp, player)?.level < 20)
    }

    /// `FoodData.hasEnoughFood`: the food level is above 6, enough to sprint.
    fn player_has_enough_food(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<bool> {
        Some(self.player_food(lp, player)?.level as f32 > 6.0)
    }

    /// `Player.canEat(always)`: an invulnerable player (creative), `always`
    /// (food that can always be eaten) or a food level below 20.
    fn player_can_eat(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
        always: bool,
    ) -> Option<bool> {
        let invulnerable = self.player_abilities(lp, player)?.invulnerable;
        Some(invulnerable || always || self.player_needs_food(lp, player)?)
    }

    /// `Player.experienceLevel`, `experienceProgress` and `totalExperience`.
    fn player_experience(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<PlayerExperience> {
        Some(match self.player_read_both(lp, player)? {
            super::native_server::PlayerRead::Guest(g) => {
                PlayerExperience::from(mod_api::__private::built::PlayerExperience {
                    level: g.progress.experience.level,
                    progress: g.progress.experience.progress,
                    total: g.progress.experience.total,
                })
            }
            super::native_server::PlayerRead::Acting { .. } => {
                PlayerExperience::from(mod_api::__private::built::PlayerExperience {
                    level: lp.common.pl.experience.level,
                    progress: lp.common.pl.experience.progress,
                    total: lp.common.pl.experience.total,
                })
            }
        })
    }

    /// `Player.getXpNeededForNextLevel`: the points the current level needs to fill.
    fn player_xp_needed_for_next_level(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<i32> {
        Some(Experience::needed(
            self.player_experience(lp, player)?.level,
        ))
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativePlayerFoodGameExt1<'__sg> for G {}

use crate::game::game_mode_common::GameModeCommonGameExt1 as _;

use crate::game::native_server::NativeServerGameExt1 as _;
