//! A player's statistics and recipe book for native server mods, through a
//! `PlayerRef` (docs/modding/src/how-to/native-mods.md): `ServerStatsCounter` and
//! `ServerRecipeBook`. Reads return None for a stale handle or a player who
//! isn't online here. Writes return false (or None) for those, for a dead
//! player, and, inside another player's turn, for anyone but that player.
use super::{advancements::progress_snapshot, stats::Stats};
use core::ops::ControlFlow;
use mod_api::{
    AdvancementError, AdvancementProgress, EntityReadError, Identifier, PlayerRef, StatType,
};
use sunrise_gameplay_common::game::transactions::DeferredEffect;
use sunrise_gameplay_common::stats::StatValues;
use sunrise_sim::advancements::Progress;

use super::native_namespaced_id::namespaced;

impl crate::game::ServerGame<'_> {
    /// The player's statistics, including the counter held by a nested turn.
    fn native_player_stats<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&'a Stats> {
        Some(&self.player_handle_view(lp, player)?.common().stats)
    }

    /// The value of statistic `stat_type` for `key` (`minecraft:stone`,
    /// `minecraft:jump`...), as `ServerStatsCounter.getValue`: 0 when never
    /// counted.
    pub fn player_stat(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
        stat_type: StatType,
        key: &str,
    ) -> Option<i32> {
        let ty = stat_type.path();
        Some(
            self.native_player_stats(lp, player)?
                .get(ty, &namespaced(key)),
        )
    }
    /// `ServerStatsCounter.toJson` for this player's live counter.
    pub(in crate::game) fn player_statistics(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<String> {
        if !self.common.is_logical_server() {
            return None;
        }
        Some(self.native_player_stats(lp, player)?.to_json().to_string())
    }

    /// The player's live advancement progress, including progress held by a nested turn.
    /// `None` while the engine has not loaded that player's advancements.
    fn native_player_advancements<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<&'a Progress> {
        let view = self.player_handle_view(lp, player)?;
        let loaded = if self.player_in_turn(view.key()) {
            view.common().adv_loaded
        } else {
            view.server().data.disk_loaded
        };
        loaded.then_some(&view.common().adv_progress)
    }

    /// `ServerPlayer.getAdvancements().getOrStartProgress(holder)` for one loaded
    /// advancement.
    pub(in crate::game) fn player_advancement_progress(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
        id: &Identifier,
    ) -> Option<AdvancementProgress> {
        if !self.common.is_logical_server() {
            return None;
        }
        let progress = self.native_player_advancements(lp, player)?;
        let advancement = self.common.adv.tree.get(id.as_str())?;
        Some(progress_snapshot(advancement, progress))
    }

    /// `PlayerAdvancements.award(holder, criterion)` (or all remaining criteria when
    /// `criterion` is `None`, matching `AdvancementCommands.Action.GRANT`).
    pub(in crate::game) fn player_award_advancement(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        id: &Identifier,
        criterion: Option<&str>,
    ) -> Result<bool, AdvancementError> {
        self.player_change_advancement(lp, player, id, criterion, true)
    }

    /// `PlayerAdvancements.revoke(holder, criterion)` (or all obtained criteria when
    /// `criterion` is `None`, matching `AdvancementCommands.Action.REVOKE`).
    pub(in crate::game) fn player_revoke_advancement(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        id: &Identifier,
        criterion: Option<&str>,
    ) -> Result<bool, AdvancementError> {
        self.player_change_advancement(lp, player, id, criterion, false)
    }

    fn player_change_advancement(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        id: &Identifier,
        criterion: Option<&str>,
        grant: bool,
    ) -> Result<bool, AdvancementError> {
        if !self.common.is_logical_server() {
            return Err(AdvancementError::NotServer);
        }
        if !self.native_player_writable(lp, player) {
            return Err(AdvancementError::PlayerUnavailable);
        }
        let target = self
            .server_player_body(lp, player)
            .and_then(|body| self.native_entity_target(lp, body.entity()))
            .ok_or(AdvancementError::PlayerUnavailable)?;
        let tree = self.advancement_tree();
        let Some(index) = tree.find_id(id.as_str()) else {
            return Err(AdvancementError::UnknownAdvancement);
        };
        if let Some(name) = criterion
            && !tree.list[index].criteria.iter().any(|c| c.name == name)
        {
            return Err(AdvancementError::UnknownCriterion);
        }
        if self.has_open_transaction() {
            let progress = self
                .native_player_advancements(lp, player)
                .ok_or(AdvancementError::PlayerUnavailable)?;
            let snapshot = progress_snapshot(&tree.list[index], progress);
            let would_change = match (grant, criterion) {
                (true, Some(name)) => snapshot
                    .criteria
                    .iter()
                    .any(|c| c.name == name && c.obtained_at.is_none()),
                (true, None) => !snapshot.done,
                (false, Some(name)) => snapshot
                    .criteria
                    .iter()
                    .any(|c| c.name == name && c.obtained_at.is_some()),
                (false, None) => snapshot.criteria.iter().any(|c| c.obtained_at.is_some()),
            };
            let record = self
                .server_player_key(lp, player)
                .ok_or(AdvancementError::PlayerUnavailable)?;
            self.defer_effect(
                lp,
                DeferredEffect::ChangeAdvancement {
                    player: record,
                    id: id.as_str().to_owned(),
                    criterion: criterion.map(str::to_owned),
                    grant,
                },
            );
            return Ok(would_change);
        }
        self.for_player(lp, target, |game, lp| {
            game.load_advancements(lp);
            let Some(index) = game.common.adv.tree.find_id(id.as_str()) else {
                return Err(AdvancementError::UnknownAdvancement);
            };
            if let Some(name) = criterion
                && !game.common.adv.tree.list[index]
                    .criteria
                    .iter()
                    .any(|c| c.name == name)
            {
                return Err(AdvancementError::UnknownCriterion);
            }
            Ok(if grant {
                game.grant_advancement(lp, index, criterion)
            } else {
                game.revoke_advancement(lp, index, criterion)
            })
        })
        .ok_or(AdvancementError::PlayerUnavailable)?
    }

    /// Apply a deferred `PlayerRef::award_advancement` / `revoke_advancement` at root commit.
    pub(in crate::game) fn apply_deferred_advancement_change(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        id: &str,
        criterion: Option<&str>,
        grant: bool,
    ) {
        if !self.common.is_logical_server() || !self.native_player_writable(lp, player) {
            return;
        }
        let Some(target) = self
            .server_player_body(lp, player)
            .and_then(|body| self.native_entity_target(lp, body.entity()))
        else {
            return;
        };
        let _ = self.for_player(lp, target, |game, lp| {
            game.load_advancements(lp);
            let Some(index) = game.common.adv.tree.find_id(id) else {
                return;
            };
            if let Some(name) = criterion
                && !game.common.adv.tree.list[index]
                    .criteria
                    .iter()
                    .any(|c| c.name == name)
            {
                return;
            }
            if grant {
                game.grant_advancement(lp, index, criterion);
            } else {
                game.revoke_advancement(lp, index, criterion);
            }
        });
    }

    /// Decode with the server's registries before entering the player's turn. Inside a
    /// transaction the replacement waits for the root commit, as the game's own deferred
    /// statistics do, so counters and criterion scores never outlive an abort apart.
    pub(in crate::game) fn player_set_statistics(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        snapshot: &str,
    ) -> bool {
        if !self.common.is_logical_server() {
            return false;
        }
        let Some(values) = Stats::decode_snapshot(snapshot, |registry, id| {
            self.stat_registry_contains(registry, id)
        }) else {
            return false;
        };
        if self.has_open_transaction() {
            if !self.native_player_writable(lp, player) {
                return false;
            }
            let Some(record) = self.server_player_key(lp, player) else {
                return false;
            };
            self.defer_effect(
                lp,
                DeferredEffect::RestoreStatistics(record, Box::new(values)),
            );
            return true;
        }
        self.restore_player_statistics(lp, player, values)
    }
    /// The replacement itself, in the player's turn.
    pub(in crate::game) fn restore_player_statistics(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        values: StatValues,
    ) -> bool {
        self.native_as_player_handle(lp, player, |game, lp| {
            // A local counter loads lazily; guest turns already own their counter.
            if game.server.players.actor_conn().is_none() {
                game.load_stats(lp);
            }
            lp.common.pl.stats.replace_values(values);
        })
    }
    /// Whether `native_as_player_handle` would run for `player` now.
    fn native_player_writable(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> bool {
        let Some(view) = self.player_handle_view(lp, player) else {
            return false;
        };
        self.player_in_turn(view.key())
            || self.player_key_row(view.key()).is_some_and(|guest| {
                !view.body().death.dead && !self.server.players.conn_suspended(guest.conn)
            })
    }

    /// `Player.awardStat(stat, amount)`: adds `amount`, as the game does
    /// for its own counts, so `player_stat_award` hears it and may rewrite or cancel
    /// it, and scoreboard criteria follow. False for a player it can't
    /// reach.
    pub(in crate::game) fn player_award_stat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        stat_type: StatType,
        key: &str,
        amount: i32,
    ) -> bool {
        let ty = stat_type.path();
        let key = namespaced(key);
        self.native_player_current(lp, player)
            && self.native_as_player_handle(lp, player, |game, lp| {
                game.award_stat(lp, ty, &key, amount)
            })
    }
    /// `Player.resetStat`: sets the statistic back to 0, which scoreboard
    /// criteria follow. False for a player it can't reach.
    pub(in crate::game) fn player_reset_stat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        stat_type: StatType,
        key: &str,
    ) -> bool {
        let ty = stat_type.path();
        let key = namespaced(key);
        self.native_player_current(lp, player)
            && self
                .native_as_player_handle(lp, player, |_game, lp| lp.common.pl.stats.reset(ty, &key))
    }

    /// Whether the player's recipe book knows `recipe`
    /// (`ServerRecipeBook.contains`).
    pub fn player_has_discovered_recipe(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
        recipe: &str,
    ) -> Option<bool> {
        if !self.native_player_current(lp, player) {
            return None;
        }
        let id = namespaced(recipe);
        Some(match self.native_player_resting(lp, player) {
            Some(g) => g.progress.data.recipe_book.recipes.contains(&id),
            None => lp.pl.data.recipe_book.recipes.contains(&id),
        })
    }
    /// `ServerPlayer.awardRecipes`, as `/recipe give` does: the recipes
    /// unlock in the player's book, with their toasts and the
    /// `player_recipe_discovered` hook, and the client hears of them.
    /// Unknown ids are skipped. The number of recipe displays added, None
    /// for a player it can't reach.
    pub(in crate::game) fn player_award_recipes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        recipes: &[&str],
    ) -> Option<i32> {
        self.native_player_change_recipes(lp, player, true, recipes)
    }
    /// `ServerPlayer.resetRecipes`, as `/recipe take` does. The number of
    /// recipe displays taken out, None for a player it can't reach.
    pub(in crate::game) fn player_reset_recipes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        recipes: &[&str],
    ) -> Option<i32> {
        self.native_player_change_recipes(lp, player, false, recipes)
    }
    fn native_player_change_recipes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        give: bool,
        recipes: &[&str],
    ) -> Option<i32> {
        if !self.native_player_current(lp, player) {
            return None;
        }
        // `awardRecipes` takes recipes the server has: an id no recipe has
        // would otherwise go into the book.
        let index = &self.stations().recipe_index;
        let ids: Vec<String> = recipes
            .iter()
            .map(|r| namespaced(r))
            .filter(|id| index.contains(id))
            .collect();
        let mut count = 0;
        self.native_as_player_handle(lp, player, |game, lp| {
            count = game.change_recipes(lp, give, &ids);
        })
        .then_some(count)
    }
}

impl crate::game::ServerGame<'_> {
    /// Whether `player` still names the same player on this server.
    pub(in crate::game) fn native_player_current(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> bool {
        self.player_handle_view(lp, player).is_some_and(|view| {
            self.player_in_turn(view.key()) || self.player_key_row(view.key()).is_some()
        })
    }

    /// The guest record `player` reads from outside their turn, or None
    /// when their state is in the game (they act, or they are the host).
    pub(in crate::game) fn native_player_resting<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<sunrise_sim::lan::GuestRead<'a>> {
        let view = self.player_handle_view(lp, player)?;
        if self.player_in_turn(view.key()) {
            return None;
        }
        Some(self.parked_guest_read(self.player_key_row(view.key())?))
    }

    /// Every recipe the player's recipe book knows (`ServerRecipeBook.recipes`), qualified ids in
    /// order.
    pub(in crate::game) fn player_visit_discovered_recipes(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
        visit: &mut dyn FnMut(&str) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, EntityReadError> {
        if !self.common.is_logical_server() {
            return Err(EntityReadError::Unavailable);
        }
        let view = self
            .player_handle_view(lp, player)
            .ok_or(EntityReadError::Stale)?;
        let book = &view.server().data.recipe_book.recipes;
        Ok(book.iter().map(String::as_str).try_for_each(visit))
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
