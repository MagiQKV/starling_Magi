use crate::game::ClientGame;
use mod_api::TransactionLifecycle;
use sunrise_gameplay_common::game::Screen;
use sunrise_gameplay_common::game::transactions::{
    After, ClosingPhase, Frame, Kept, KeptPlayer, LevelKey, PlayerKey, Pos, StorageSettlement,
    entities,
};
use sunrise_level::block_entities::BlockEntityIdentity;

impl ClientGame<'_> {
    pub(in crate::game) fn abort_abandoned_transactions(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        depth: usize,
    ) {
        while self.common.transactions.frames.len() > depth {
            let _ = self.close_storage_transaction(lp, false);
        }
    }

    pub(in crate::game) fn client_tx_close_storage_transaction(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        commit: bool,
    ) -> Option<StorageSettlement> {
        let mut top = self.common.transactions.frames.pop()?;
        let refused = commit
            && top.packets.is_some()
            && sunrise_sim::lan::conn::transaction_packets::Scope::refused();
        let commit = commit && !refused;
        let owned = top.owned_scratch.take().and_then(|id| {
            top.scratch_kept.remove(&id);
            self.common.transactions.scratch.remove(&id)
        });
        self.common
            .transactions
            .attachment_query_scopes
            .leave(top.parent_attachment_query_scope);
        let closing = if self.common.transactions.frames.is_empty() {
            TransactionLifecycle::RootClosing
        } else {
            TransactionLifecycle::Closing
        };
        let outer = self.common.transactions.closing.replace(closing);
        let key = LevelKey::of(&lp.common.lv);
        let retire = !self.has_open_transaction()
            && entities::committing_in(&mut self.common.transactions.committing, key).is_none();
        let guard = ClosingPhase::new(self, outer);
        #[cfg(any(test, feature = "test-support"))]
        guard
            .game
            .trace_storage_attempt(if commit { "commit" } else { "abort" }.into());
        if let Some(scope) = top.packets.take()
            && commit
            && let Some(packets) = scope.finish()
        {
            top.captured_packets.push(packets);
        }
        guard
            .game
            .transactions
            .close_retained_originals(top.frame, commit);
        if commit {
            guard.game.common.score.commit_frame();
        } else {
            guard.game.common.score.abort_frame(top.board.take());
        }
        let transactions = &mut guard.game.common.transactions;
        match (commit, transactions.frames.last_mut()) {
            (true, Some(outer)) => {
                let scratch = &transactions.scratch;
                merge_nested_client_frame(outer, *top, |id| scratch.contains_key(&id));
            }
            (true, None) => guard.game.client_tx_root_commit(lp, *top),
            (false, _) => guard.game.client_tx_roll_back(lp, *top),
        }
        if retire {
            guard.game.common.transactions.release_hold(key);
            lp.common.lv.world.block_entities.publish_retirement();
        }
        Some(if commit {
            StorageSettlement::Committed(owned)
        } else if refused {
            StorageSettlement::Refused
        } else {
            StorageSettlement::Aborted
        })
    }

    pub(in crate::game::client_side) fn client_tx_root_commit(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        frame: Frame,
    ) {
        for packets in frame.captured_packets {
            packets.publish();
        }
        for tagged in frame.after {
            self.client_tx_run_after(lp, tagged.after);
        }
    }

    pub(in crate::game::client_side) fn client_tx_roll_back(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mut frame: Frame,
    ) {
        self.common
            .scratch_roll_back(std::mem::take(&mut frame.scratch_kept));
        frame.after.clear();
        frame.captured_packets.clear();
        for mut journal in frame.levels.drain() {
            debug_assert!(journal.key == LevelKey::of(&lp.common.lv));
            let removed = std::mem::take(&mut journal.removed_block_entities);
            for (pos, kept) in journal.block_entities.drain(..) {
                let was_removed = removed.contains_key(&pos);
                kept.restore_client(&mut lp.common.lv.world, was_removed, pos);
            }
            for ((pos, slot), kept) in journal.slots.drain() {
                if lp.common.lv.world.block_entities.generation(&pos) != kept.generation {
                    continue;
                }
                if let Some(target) = lp
                    .common
                    .lv
                    .world
                    .block_entities
                    .get_mut(&pos)
                    .and_then(|entity| entity.slots_mut().get_mut(slot))
                {
                    *target = kept.stack;
                }
            }
            for (pos, block) in journal.blocks.drain(..) {
                lp.common
                    .lv
                    .world
                    .set_stored(pos.0, pos.1, pos.2, block.state);
            }
            for ((x, y, z), cell) in journal.connection_groups.drain() {
                lp.common.lv.world.set_connection_cell_stored(x, y, z, cell);
            }
        }
        for (owner, kept) in frame.players {
            if owner == PlayerKey::CONSOLE {
                lp.common.pl.inventory = kept.inventory;
                lp.common.pl.armor = kept.armor;
                lp.common.pl.offhand = kept.offhand;
                lp.common.pl.equipment = kept.equipment;
                lp.common.pl.carried = kept.carried;
            }
        }
    }

    pub(in crate::game) fn client_tx_run_after(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        after: After,
    ) {
        match after {
            After::Payload(payload) => payload.publish(),
            After::Packet(packet, owner) => self.publish_mod_packet(packet, owner),
            After::ClientMenuClose { menu, prepared } => {
                if self.client.screen == Screen::Inventory
                    && self.native_client_menu_name(menu).is_some()
                {
                    if let Some(packet) = prepared {
                        self.publish_mod_packet(packet, None);
                    }
                    self.clear_container_screen_state(lp);
                    self.remote_close_local(lp);
                    self.set_screen(lp, Screen::Playing);
                    self.capture(lp, true);
                }
            }
            After::Block(_)
            | After::BulkBlocks(..)
            | After::ConnectionCell(..)
            | After::Changed(_)
            | After::ChangedWithoutHook(_)
            | After::ChangedHolder { .. } => {}
            other => {
                debug_assert!(
                    false,
                    "server-only After variant replayed on Client role: {:?}",
                    std::mem::discriminant(&other)
                );
            }
        }
    }

    pub(in crate::game) fn client_tx_container_change_effect(
        &self,
        pos: (i32, i32, i32),
        holder: Option<BlockEntityIdentity>,
    ) -> After {
        match holder {
            Some(holder) => After::ChangedHolder {
                holder,
                silent: false,
            },
            None => After::Changed(pos),
        }
    }

    pub(in crate::game) fn client_tx_journal_player(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        _uuid: u128,
    ) {
        self.common.transactions.note_player_write();
        let Some(frame) = self.common.transactions.last_mut() else {
            return;
        };
        frame.keep_player(
            PlayerKey::CONSOLE,
            &[],
            self.common.level.player_extra.as_ref(),
            || KeptPlayer {
                inventory: lp.common.pl.inventory.clone(),
                armor: lp.common.pl.armor.clone(),
                offhand: lp.common.pl.offhand.clone(),
                equipment: lp.common.pl.equipment.clone(),
                carried: lp.common.pl.carried.clone(),
            },
        );
    }

    pub(in crate::game) fn client_tx_journal_block_entity(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: Pos,
    ) {
        self.common.transactions.writes = self.common.transactions.writes.wrapping_add(1);
        let key = LevelKey::of(&lp.common.lv);
        let Some(frame) = self.common.transactions.last_mut() else {
            return;
        };
        frame
            .levels
            .entry(key)
            .block_entities
            .entry(pos)
            .or_insert_with(|| Kept::capture_client(&lp.common.lv.world, pos));
    }

    pub(in crate::game) fn client_tx_journal_menus(&mut self, _player: mod_api::PlayerRef) {
        self.common.transactions.note_player_write();
    }
}

fn merge_nested_client_frame(
    outer: &mut Frame,
    mut top: Frame,
    scratch_is_live: impl Fn(u64) -> bool,
) {
    for mut journal in top.levels.drain() {
        outer.levels.entry(journal.key).merge_child(&mut journal);
    }
    for (id, kept) in top.scratch_kept {
        if scratch_is_live(id) {
            outer.scratch_kept.entry(id).or_insert(kept);
        }
    }
    for (owner, kept) in top.players {
        outer.players.entry(owner).or_insert(kept);
    }
    for (holder, kept) in top.player_attachments {
        outer.player_attachments.entry(holder).or_insert(kept);
    }
    if let Some(board) = top.board.take() {
        outer.board.get_or_insert(board);
    }
    outer.captured_packets.extend(top.captured_packets);
    outer.after.extend(top.after);
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_gameplay_common::game::scoreboard_common::ScoreState;

    #[test]
    fn nested_client_commit_preserves_board_before_image_for_outer_abort() {
        let mut score = ScoreState::default();
        score.board.add_team("red");
        score.settle_at_rest();
        let (team_before, rollback_before) = (score.team_revision(), score.rollback_revision());

        score.open_frame();
        let mut outer = Frame::default();

        score.open_frame();
        let inner = Frame {
            board: Some(score.board.clone()),
            ..Default::default()
        };
        score.board.add_team("blue");
        score.commit_frame();
        merge_nested_client_frame(&mut outer, inner, |_| false);
        assert!(outer.board.is_some());

        score.open_frame();
        let second_inner = Frame {
            board: Some(score.board.clone()),
            ..Default::default()
        };
        score.board.add_team("green");
        score.commit_frame();
        merge_nested_client_frame(&mut outer, second_inner, |_| false);

        score.abort_frame(outer.board.take());
        assert_eq!(score.team_revision(), team_before);
        assert!(score.rollback_revision() > rollback_before);
        assert!(score.board.team("red").is_some());
        assert!(score.board.team("blue").is_none());
        assert!(score.board.team("green").is_none());
    }

    #[test]
    #[ignore = "daily"]
    fn client_nested_commit_then_outer_abort_restores_scoreboard() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                game.common.score.board.add_team("red");
                game.common.score.settle_at_rest();
                let team_before = game.common.score.team_revision();
                let rollback_before = game.common.score.rollback_revision();

                let _outer = game.open_storage_transaction(lp);
                let _inner = game.open_storage_transaction(lp);
                game.journal_scoreboard();
                game.common.score.board.add_team("blue");
                assert!(game.close_storage_transaction(lp, true).is_some());
                assert!(game.common.score.board.team("blue").is_some());
                assert_eq!(game.common.score.team_revision(), team_before);

                assert!(game.close_storage_transaction(lp, false).is_some());
                assert!(game.common.score.board.team("red").is_some());
                assert!(game.common.score.board.team("blue").is_none());
                assert_eq!(game.common.score.team_revision(), team_before);
                assert!(game.common.score.rollback_revision() > rollback_before);
            });
        });
    }
}
