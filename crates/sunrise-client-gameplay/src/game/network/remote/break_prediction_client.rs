pub(in crate::game) use super::prediction_state::{Prediction, RemovedEntity};
use super::*;
use crate::game::native_connection_groups::{GroupUpdates, ReceivedGroup, check_group_updates};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::native_hooks::player_destroyed_block::GameHooks as _;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    pub(in crate::game::client_side) fn check_active_group_updates(
        &self,
        lp: &crate::game::ClientTurn,
        groups: &GroupUpdates,
        limit: usize,
    ) -> sunrise_protocol::Result<()> {
        check_group_updates(
            &lp.common.lv.world,
            groups.iter().filter_map(|(&pos, &group)| {
                (!self
                    .client
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.predictions.contains_key(&pos)))
                .then_some((pos, group))
            }),
            limit,
        )
    }
    /// Retire the synced copy from the live holder; retain it only with a removed
    /// prediction entity from the block the server still believes is here.
    pub(in crate::game::client_side) fn retire_client_block_entity(
        &mut self,
        pos: [i32; 3],
        previous: BlockStateId,
        removed: Option<BlockEntity>,
    ) {
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        let mut attachments = r.attachments.remove(&Holder::BlockEntity(pos));
        if let (Some(p), Some(entity)) = (r.predictions.get_mut(&pos), removed)
            && p.removed_entity.is_none()
            && self.common.res.facts().get(p.state).name
                == self.common.res.facts().get(previous).name
        {
            if let Some(attachments) = &mut attachments {
                attachments.take_index_binding();
                attachments.retire();
            }
            p.removed_entity = Some(Box::new(RemovedEntity {
                state: previous,
                entity,
                attachments,
            }));
        }
    }
    /// `MultiPlayerGameMode.stopDestroyBlock`: aborts the break and starts the attack strength
    /// again, if one is running (`if (!isDestroying) return;`), and says whether it did. Only the
    /// progress goes: `destroyBlockPos` and `destroyingItem` keep the target, so a dig resumed on
    /// the same block sends no START and the server's clock runs on (#4124).
    pub(in crate::game) fn stop_remote_mining(&mut self, lp: &mut crate::game::ClientTurn) -> bool {
        let kept = self.client.remote.as_mut().and_then(|r| {
            if !std::mem::take(&mut r.is_destroying) {
                return None;
            }
            let (pos, face, _) = r.destroying?;
            r.destroying = Some((pos, face, 0.0));
            r.destroying
        });
        let Some((pos, _, _)) = kept else {
            return false;
        };
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        self.tutorial_destroy(lp, state, -1.0);
        self.send(
            lp,
            S::PlayerAction(play::PlayerAction {
                action: 2,
                pos,
                direction: 0,
                sequence: 0,
            }),
        );
        self.native_client_break_progress(lp, self.own_entity_id(lp), pos, -1);
        self.reset_attack_strength(lp);
        true
    }
    /// `handleLevelChunkWithLight` writes the column directly, unlike verified block
    /// updates. When a pending correction carries group data, that newer authoritative
    /// snapshot supersedes the correction (including absence). Predictions without a
    /// group correction retain vanilla's acknowledgement behaviour.
    pub(in crate::game::client_side) fn supersede_group_predictions(
        &mut self,
        chunk: &sunrise_level::chunk::Chunk,
    ) {
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        for (&[x, y, z], prediction) in &mut r.predictions {
            if prediction.group.is_some()
                && (x >> 4, z >> 4) == (chunk.x, chunk.z)
                && chunk.section_index(y).is_some()
            {
                prediction.state = chunk.block(x & 15, y, z & 15);
                prediction.group = Some(ReceivedGroup(chunk.connection_cell(x & 15, y, z & 15)));
                prediction.removed_entity = None;
                prediction.entity_data.clear();
            }
        }
    }

    /// MultiPlayerGameMode.destroyBlock: the predicted break.
    pub fn predict_break(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
        state: BlockStateId,
        sequence: i32,
    ) {
        self.touch_vibrate(crate::game::client_side::touch::BREAK_BUZZ);

        // Starling: the phone's controller feels it too (game/starling/pad.rs).
        self.pad_feedback(sunrise_client::input_source::Feedback::BlockBroken);
        self.tutorial_destroy(lp, state, 1.0);
        // Block.playerWillDestroy's destroy event (particles and the break
        // sound), which BaseFireBlock skips: the server's extinguish sound
        // is all a player hears.
        if !self
            .common
            .res
            .facts()
            .get(state)
            .has_class("BaseFireBlock")
        {
            self.play_break_sound(lp, pos, state);
            self.destroy_particles(lp, pos, state);
        }
        // Run the local shape updates over the removal, including the fluid left behind.
        // Keep every resulting write under the break's sequence, so packet reconciliation
        // can correct them without running the local rules again.
        let broken = pos;
        let [x, y, z] = pos;
        let pos = BlockPos::new(x, y, z);
        let (mut changes, order) = self.with_level(lp, |b, base, ticks| {
            let mut level = DryLevel::new(base);
            level.reads = Some(ticks);
            level.notice_order = Some(Default::default());
            b.remove_block(
                &mut level,
                &mut sunrise_world::level::Ticks::default(),
                pos,
                false,
            );
            (
                level.changed,
                level.notice_order.unwrap_or_default().into_inner(),
            )
        });
        // Apply every final state before publishing anything. Emit one notice per net
        // change, in the simulation's after-shape order (the last notice for each position).
        let mut applied = Vec::with_capacity(changes.len());
        let mut removed = false;
        for at in order.into_iter().rev() {
            if let Some(state) = changes.remove(&at) {
                let pos = [at.x, at.y, at.z];
                if let Some(previous) = self.predict_block(lp, pos, state, sequence) {
                    removed |= pos == broken && previous != state;
                    applied.push((pos, previous, state));
                }
            }
        }
        for (pos, previous, state) in applied.into_iter().rev() {
            self.finish_client_block_write(lp, pos, Some(previous), state, true);
        }
        if removed && mod_api::__private::listened(mod_api::HookId::PlayerDestroyedBlock) {
            self.native_player_destroyed_block(lp, broken, state, None);
        }
        self.set_client_mining(lp, None);
    }

    /// The blocks a use changed, kept under its sequence until acknowledgement.
    pub fn predict_blocks(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        changes: &[(BlockPos, BlockStateId)],
        seq: i32,
    ) {
        for &(p, state) in changes {
            let pos = [p.x, p.y, p.z];
            let previous = self.predict_block(lp, pos, state, seq);
            self.finish_client_block_write(lp, pos, previous, state, true);
        }
    }

    pub(in crate::game) fn predict_block(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
        state: BlockStateId,
        seq: i32,
    ) -> Option<BlockStateId> {
        let [x, y, z] = pos;
        let before = lp.common.lv.world.block(x, y, z);
        let here = self.player_position(lp);
        if let Some(r) = self.client.remote.as_mut() {
            let p = r
                .predictions
                .entry(pos)
                .and_modify(|e| e.sequence = e.sequence.max(seq))
                .or_insert(Prediction {
                    sequence: seq,
                    state: before,
                    player_pos: here,
                    removed_entity: None,
                    group: None,
                    writes: Vec::new(),
                    entity_data: Vec::new(),
                });
            match p.writes.iter_mut().find(|w| w.0 == seq) {
                Some(write) => write.1 = state,
                None => {
                    p.writes.push((seq, state));
                    p.writes.sort_by_key(|w| w.0);
                }
            }
            // A delayed older use leaves the newer use's block showing.
            if p.writes.last().is_some_and(|w| w.0 != seq) {
                return None;
            }
        }
        self.write_client_block(lp, pos, state, None)
    }

    /// ClientLevel.setServerVerifiedBlockState: a predicted block keeps its on-screen
    /// state until acknowledgement, but remembers the server's update for then.
    #[sunrise_mod_api_macros::replaceable]
    pub fn server_block(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
        state: i32,
        group: Option<ReceivedGroup>,
    ) {
        // An unknown state (a server with mods we lack) reads as air, as in its chunks.
        let state = state.max(0) as u32;
        let state = BlockStateId(if sunrise_level::chunk::known_block_state(state) {
            state
        } else {
            0
        });
        if let Some(p) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.predictions.get_mut(&pos))
        {
            if self.common.res.facts().get(p.state).name != self.common.res.facts().get(state).name
            {
                p.entity_data.clear();
            }
            p.state = state;
            if group.is_some() {
                p.group = group;
            }
            if let Some(removed) = &p.removed_entity
                && self.common.res.facts().get(removed.state).name
                    != self.common.res.facts().get(state).name
            {
                p.removed_entity = None;
            }
            return;
        }
        let previous = self.write_client_block(lp, pos, state, None);
        if let Some(group) = group {
            group.apply(&mut lp.common.lv.world, pos);
        }
        self.finish_client_block_write(lp, pos, previous, state, false);
    }

    /// BlockStatePredictionHandler.endPredictionsUpTo: settle the server's known
    /// state and restore data before the correction notice. Confirmations are silent.
    pub fn end_predictions(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        sequence: i32,
    ) -> Result<()> {
        let Some(r) = self.client.remote.as_mut() else {
            return Ok(());
        };
        let settled: Vec<_> = r
            .predictions
            .extract_if(|_, p| p.sequence <= sequence)
            .collect();
        for p in r.predictions.values_mut() {
            p.writes.retain(|w| w.0 > sequence);
        }
        self.settle_cells(lp, sequence, settled)
    }

    /// Takes back the writes of the one use `sequence`, which gets no ack; other uses' writes stay.
    pub(in crate::game) fn abandon_predictions(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        sequence: i32,
    ) -> Result<()> {
        let Some(r) = self.client.remote.as_mut() else {
            return Ok(());
        };
        let (mut emptied, mut reshown) = (Vec::new(), Vec::new());
        for (&pos, p) in &mut r.predictions {
            let Some(at) = p.writes.iter().position(|w| w.0 == sequence) else {
                continue;
            };
            let was_shown = at + 1 == p.writes.len();
            p.writes.remove(at);
            match p.writes.last() {
                None => emptied.push(pos),
                Some(&(top, state)) => {
                    p.sequence = top;
                    if was_shown {
                        reshown.push((pos, state));
                    }
                }
            }
        }
        let settled: Vec<_> = emptied
            .into_iter()
            .filter_map(|pos| r.predictions.remove_entry(&pos))
            .collect();
        for (pos, state) in reshown {
            let previous = self.write_client_block(lp, pos, state, None);
            self.finish_client_block_write(lp, pos, previous, state, true);
        }
        self.settle_cells(lp, sequence, settled)
    }

    /// Puts each settled cell back to what the server last said of it.
    fn settle_cells(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        sequence: i32,
        settled: Vec<([i32; 3], Prediction)>,
    ) -> Result<()> {
        let last_teleport = self
            .client
            .remote
            .as_ref()
            .map_or(-1, |r| r.last_teleport_sequence);
        let updates = settled.iter().filter_map(|&([x, y, z], ref prediction)| {
            prediction
                .group
                .filter(|_| lp.common.lv.world.is_loaded_at(x, y, z))
                .map(|group| ([x, y, z], group))
        });
        if let Err(error) = check_group_updates(
            &lp.common.lv.world,
            updates,
            self.connection_group_limit(lp),
        ) {
            return self.refuse_remote_input(lp, error);
        }
        for (pos, prediction) in settled {
            let [x, y, z] = pos;
            let state = prediction.state;
            let changed = lp.common.lv.world.block(x, y, z) != state;
            // A cell that went to another block and back holds a new entity; the saved one returns.
            let previous = (changed || prediction.removed_entity.is_some())
                .then(|| self.write_client_block(lp, pos, state, prediction.removed_entity))
                .flatten();
            if let Some(group) = prediction.group {
                group.apply(&mut lp.common.lv.world, pos);
            }
            for (kind, source, tag) in prediction.entity_data {
                self.remote_block_entity_data(lp, pos, kind, source, &tag);
            }
            if !changed {
                continue;
            }
            self.finish_client_block_write(lp, pos, previous, state, false);
            // ClientLevel.syncBlockState: the returning block may now hold the player.
            let meets = self.block_meets_player(lp, pos, state);
            if let Some(at) = snap_target(prediction.player_pos, last_teleport, sequence, meets) {
                self.snap_player_to(lp, at);
            }
        }
        Ok(())
    }

    pub(in crate::game) fn write_client_block(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
        state: BlockStateId,
        restored: Option<Box<RemovedEntity>>,
    ) -> Option<BlockStateId> {
        let [x, y, z] = pos;
        let previous = lp.common.lv.world.block(x, y, z);
        if !lp.common.lv.world.loaded(x, z) || lp.common.lv.world.set(x, y, z, state).is_err() {
            return None;
        }
        if previous != state
            && let Some(chunk) = lp.common.lv.world.chunks.get_mut(&(x >> 4, z >> 4))
        {
            Arc::make_mut(chunk)
                .update_packet_motion_blocking(pos, &self.common.pack.assets.properties);
        }
        // LevelChunk.setBlockState drops the old pot only when the block changes;
        // a new state of the same pot keeps its event-driven wobble.
        if self.client.be_anims.pots.contains_key(&pos)
            && self.common.res.facts().get(previous).name != self.common.res.facts().get(state).name
        {
            self.client.be_anims.pots.remove(&pos);
        }
        if let Some(restored) = restored {
            let RemovedEntity {
                entity,
                attachments,
                ..
            } = *restored;
            lp.common.lv.world.block_entities.replace((x, y, z), entity);
            if let Some(remote) = self.client.remote.as_mut() {
                let holder = Holder::BlockEntity(pos);
                if let Some(attachments) = attachments {
                    // A fresh sync received from the server takes precedence over saved data.
                    remote.attachments.entry(holder).or_insert(attachments);
                }
                self.bind_remote_attachment(lp, holder);
            }
        } else {
            self.sync_block_entity(lp, (x, y, z), Some(previous), state);
        }
        Some(previous)
    }

    pub(in crate::game) fn finish_client_block_write(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
        previous: Option<BlockStateId>,
        state: BlockStateId,
        predicted: bool,
    ) {
        if let Some(previous) = previous {
            self.client_block_written(lp, pos, previous, state, predicted);
        }
    }

    pub(in crate::game) fn veto_mining_prediction(
        &self,
        lp: &crate::game::ClientTurn,
        pos: [i32; 3],
        face: [i32; 3],
        starting: bool,
        progress: f32,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::ClientMiningPredict) {
            return false;
        }
        let mut canceled = false;
        self.native_client_mining_predict(
            lp,
            mod_api::ClientMiningPrediction {
                pos,
                face,
                starting,
                progress: progress.clamp(0.0, 1.0),
            },
            &mut canceled,
        );
        canceled
    }

    /// `Player.blockActionRestricted` for the block at `pos`: a spectator
    /// never breaks, an adventure player only with a main-hand item whose
    /// `can_break` matches the block (`ItemStack.canBreakBlockInAdventureMode`).
    /// A predicate this client could not decode (exact components) only
    /// tells that the server gave one, and the server sends the block back
    /// if it does not match.
    pub(in crate::game) fn remote_break_restricted(
        &self,
        lp: &crate::game::ClientTurn,
        pos: [i32; 3],
    ) -> bool {
        use sunrise_protocol::item::{WirePatch, component::CAN_BREAK};
        if self
            .common
            .held(&lp.common)
            .and_then(|s| s.data())
            .is_some_and(|d| d.other("minecraft:can_break").is_some())
        {
            return self.block_action_restricted(lp, pos);
        }
        self.common.spectator(&lp.common)
            || (!self.may_build(lp)
                && !self
                    .common
                    .held(&lp.common)
                    .and_then(|s| s.wire_patch())
                    .is_some_and(|p| WirePatch::adds(&p, CAN_BREAK)))
    }

    pub(in crate::game) fn request_remote_mining_stop(&mut self) {
        if let Some(r) = self.client.remote.as_mut() {
            r.stop_mining = true;
        }
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
