//! Server-side player food and experience writes for native mods.
use crate::game::ServerGame;
use mod_api::PlayerRef;
use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_sim::entities::Experience;
use sunrise_sim::lan::{BodyCell, PlayerKey};

/// `ServerPlayer.setExperiencePoints` on one experience record.
fn set_experience_points(experience: &mut Experience, points: i32) {
    let limit = Experience::needed(experience.level) as f32;
    let max = (limit - 1.0) / limit;
    // Mth.clamp delegates to Math.min for the upper bound, preserving NaN.
    let progress = points as f32 / limit;
    experience.progress = if progress < 0.0 {
        0.0
    } else if progress.is_nan() {
        progress
    } else {
        progress.min(max)
    };
}

impl ServerGame<'_> {
    /// A class (c) food write through `write_player_food`'s action boundary; refused for a dead or departing record.
    fn native_player_write(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        write: impl FnOnce(&mut BodyCell<'_>),
    ) -> bool {
        let Some(key) = self.player_handle_key(lp, player) else {
            return false;
        };
        {
            let Ok(view) = self.view_player_mut(lp, key) else {
                return false;
            };
            if view.body().is_none_or(|body| body.death.dead) {
                return false;
            }
        }
        self.write_player_food(lp, key, write).is_ok()
    }

    /// A living suspended record's experience, written with no turn.
    fn write_suspended_experience(
        &mut self,
        key: PlayerKey,
        write: impl FnOnce(&mut Experience),
    ) -> bool {
        let Some(record) = self.server.players.get_mut(key) else {
            return false;
        };
        if record.body_view().death.dead {
            return false;
        }
        write(&mut record.common.experience);
        true
    }

    /// `FoodData.eat(nutrition, saturationModifier)`.
    pub fn player_feed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        nutrition: i32,
        saturation_modifier: f32,
    ) -> bool {
        self.native_player_write(lp, player, |body| {
            body.edit_food(|food| food.eat(nutrition, saturation_modifier));
        })
    }

    /// `Player.causeFoodExhaustion`.
    pub(in crate::game) fn player_add_exhaustion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        amount: f32,
    ) -> bool {
        self.native_player_write(lp, player, |body| body.cause_food_exhaustion(amount))
    }

    /// `FoodData.setFoodLevel`.
    pub fn player_set_food_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        level: i32,
    ) -> bool {
        self.native_player_write(lp, player, |body| body.edit_food(|food| food.food = level))
    }

    /// `FoodData.setSaturation`.
    pub(in crate::game) fn player_set_saturation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        saturation: f32,
    ) -> bool {
        self.native_player_write(lp, player, |body| {
            body.edit_food(|food| food.saturation = saturation);
        })
    }

    /// Sets the exhaustion as it is (Paper's `HumanEntity#setExhaustion`).
    pub(in crate::game) fn player_set_exhaustion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        exhaustion: f32,
    ) -> bool {
        self.native_player_write(lp, player, |body| body.set_exhaustion(exhaustion))
    }

    /// `ServerPlayer.setExperiencePoints`.
    pub(in crate::game) fn player_set_experience_points(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        points: i32,
    ) -> bool {
        self.native_experience_write(
            lp,
            player,
            |_game, lp| set_experience_points(&mut lp.common.pl.experience, points),
            |experience| set_experience_points(experience, points),
        )
    }

    /// `ServerPlayer.setExperienceLevels`.
    pub fn player_set_experience_levels(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        levels: i32,
    ) -> bool {
        self.native_as_player_handle(lp, player, |game, lp| {
            game.set_experience_levels(lp, levels)
        })
    }

    /// `Player.totalExperience`.
    pub fn player_set_total_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        total: i32,
    ) -> bool {
        self.native_experience_write(
            lp,
            player,
            |_game, lp| lp.common.pl.experience.total = total,
            |experience| experience.total = total,
        )
    }

    /// A plain experience write: an action on a resting record, direct on a suspended one.
    fn native_experience_write(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        action: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
        suspended: impl FnOnce(&mut Experience),
    ) -> bool {
        let Some(key) = self.player_handle_key(lp, player) else {
            return false;
        };
        if self.server.players.is_suspended(key) {
            return self.write_suspended_experience(key, suspended);
        }
        self.native_as_player_handle(lp, player, action)
    }

    /// `ServerPlayer.giveExperiencePoints`: adds or takes signed points. Mending is part of
    /// `ExperienceOrb.playerTouch`, not this write.
    pub fn player_give_experience_points(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        points: i32,
    ) -> bool {
        self.native_as_player_handle(lp, player, |game, lp| {
            game.give_experience_points(lp, points)
        })
    }

    /// `ExperienceOrb.repairPlayerItems` for `player` (#5593): the orb pickup's Mending, the
    /// points left over.
    pub fn player_repair_items_with_xp(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        points: i32,
    ) -> Option<i32> {
        let mut rest = None;
        self.native_as_player_handle(lp, player, |game, lp| rest = Some(game.mending(lp, points)));
        rest
    }

    /// `Player.giveExperienceLevels`.
    pub fn player_give_levels(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        levels: i32,
    ) -> bool {
        self.native_as_player_handle(lp, player, |game, lp| game.give_levels(lp, levels))
    }
}
