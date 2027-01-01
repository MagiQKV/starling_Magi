use crate::game::ServerGame;
use std::{
    collections::{HashSet, VecDeque},
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::saving::CLOSING_SNAPSHOT_BUDGET;
use sunrise_gameplay_common::game::saving::CLOSING_SNAPSHOTS_PER_FRAME;
use sunrise_gameplay_common::game::saving::ClosingSave;
use sunrise_gameplay_common::game::saving::SNAPSHOT_BUDGET;
use sunrise_gameplay_common::game::saving::SNAPSHOTS_PER_FRAME;
use sunrise_gameplay_common::game::saving::Stage;

impl ServerGame<'_> {
    #[inline(always)]
    #[allow(dead_code)]
    pub(in crate::game) fn poll_closing_save_chunks_server(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &mut VecDeque<(i32, i32)>,
        per_frame: usize,
        budget: Duration,
    ) -> Result<Option<VecDeque<(i32, i32)>>> {
        let started = Instant::now();
        for _ in 0..per_frame {
            let Some(&key) = keys.front() else { break };
            // ChunkMap.save consumes the dirty mark before capturing the snapshot.
            lp.common.lv.world.modified.remove(&key);
            let chunks = self.with_entities(lp, lp.common.lv.world.chunks.get(&key));
            lp.lv.save.0.save_later(
                &chunks,
                self.common.pack.assets.registry,
                world_biomes!(self),
            )?;
            keys.pop_front();
            if started.elapsed() >= budget {
                break;
            }
        }
        if keys.is_empty() {
            Ok(Some(self.prepare_entity_save(lp).into_iter().collect()))
        } else {
            Ok(None)
        }
    }
    #[inline(always)]
    #[allow(dead_code)]
    pub(in crate::game) fn poll_closing_save_entities_server(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &mut VecDeque<(i32, i32)>,
        refused: &mut Vec<String>,
        per_frame: usize,
        budget: Duration,
    ) -> Result<Option<Receiver<std::io::Result<()>>>> {
        let started = Instant::now();
        for _ in 0..per_frame {
            let Some(&key) = keys.front() else { break };
            let mut chunks = self.entity_chunks(lp, &HashSet::from([key]), false);
            let publications = self.entity_chunk_publications(lp, &mut chunks)?;
            refused.extend(
                publications
                    .refused
                    .iter()
                    .map(|(_, error)| error.to_string()),
            );
            lp.lv
                .save
                .0
                .save_entities_later_owned(chunks, publications.ready)?;
            keys.pop_front();
            if started.elapsed() >= budget {
                break;
            }
        }
        if keys.is_empty() {
            self.prune_entity_memory(lp);
            self.save_raids(lp);
            lp.lv
                .save
                .0
                .save_attachments(&lp.common.lv.world.attachments)?;
            self.save_chunk_tickets(lp)?;
            self.save_entity_metadata(lp)?;
            self.save_game_metadata(lp)?;
            Ok(Some(lp.lv.save.0.flush_later()?))
        } else {
            Ok(None)
        }
    }
    #[inline(always)]
    #[allow(dead_code)]
    pub(in crate::game) fn poll_closing_save_flush_server(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Result<Receiver<std::io::Result<()>>> {
        lp.lv.save.0.flush_later()
    }
    /// Save the level's chunk tickets: `/forceload`'s in vanilla's `chunk_tickets.dat`, the
    /// mods' in Sunrise's own `mod_chunk_tickets.dat`.
    pub fn save_chunk_tickets(&self, lp: &crate::game::server_side::ServerTurn) -> Result<()> {
        if self.server.startup_ticket_restore_pending {
            return Ok(());
        }
        lp.lv.save.0.save_chunk_tickets(
            lp.lv.streaming.commanded(),
            lp.lv.chunk_ticking.tickets.portal_tickets(),
        )?;
        lp.lv.save.0.save_mod_tickets(
            lp.lv.streaming.mod_tickets(),
            mod_api::__private::game::ticket_controller_id,
        )
    }
    /// Save the level in place: its changed chunks, its entities and its raids.
    pub fn save_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wait: bool,
    ) -> Result<()> {
        self.admit_level_save(lp)?;
        // No save holds a player vehicle: a mob a mod seated on a player gets off first.
        self.eject_player_riders(lp, None);
        self.save_border(lp);
        self.save_chunk_tickets(lp)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match lp
                .lv
                .streaming
                .prepare_save(&mut lp.common.lv.world, wait, deadline)
            {
                sunrise_level::chunk_streamer::SaveStep::Full(chunk) => {
                    self.save_late_full_chunk(lp, chunk);
                }
                sunrise_level::chunk_streamer::SaveStep::Protos(protos) => {
                    lp.lv.streaming.finish_save(protos, wait);
                    break;
                }
                sunrise_level::chunk_streamer::SaveStep::Pending => unreachable!(),
            }
        }
        let keys: Vec<_> = lp.common.lv.world.modified.iter().copied().collect();
        lp.lv
            .save
            .0
            .save_attachments(&lp.common.lv.world.attachments)?;
        // ChunkMap.save calls tryMarkSaved before creating the snapshot. A record failure
        // finishes this attempt and does not put the mark back.
        for key in &keys {
            lp.common.lv.world.modified.remove(key);
        }
        let chunks = self.with_entities(
            lp,
            keys.iter().filter_map(|k| lp.common.lv.world.chunks.get(k)),
        );
        lp.lv.save.0.save_later(
            &chunks,
            self.common.pack.assets.registry,
            world_biomes!(self),
        )?;
        // Prepare entities while the chunk writer runs, then use one barrier.
        if !wait {
            lp.common.lv.world.modified.autosaved(&keys, Instant::now());
        }
        // `EntityStorage` reports a refused chunk alone: the rest of the level still saves.
        let entities = self.save_entities(lp, false);
        self.save_raids(lp);
        if wait {
            lp.lv.save.0.flush()?;
        }
        self.retry_legacy_portal_file();
        if mod_api::__private::listened(mod_api::HookId::LevelSave) {
            self.native_level_save(lp, lp.common.lv.dim().id());
        }
        entities
    }

    #[allow(dead_code)]
    pub(in crate::game) fn begin_server_control_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        all: bool,
        reply: std::sync::mpsc::Sender<String>,
    ) -> Result<ClosingSave> {
        if all {
            lp.common
                .lv
                .world
                .modified
                .extend(lp.common.lv.world.chunks.keys().copied());
        }
        Ok(ClosingSave {
            quit: false,
            close: false,
            reply: Some(reply),
            started: Instant::now(),
            stage: Stage::Generation,
            refused: Vec::new(),
        })
    }

    /// Advance a server-owned staged save by one step. Returns `Ok(true)` once finished.
    #[allow(dead_code)]
    pub fn poll_server_closing_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        save: &mut ClosingSave,
    ) -> Result<bool> {
        let defers = !matches!(save.stage, Stage::Server | Stage::Quit)
            && save.started.elapsed() < Duration::from_secs(30);
        if defers && self.defer_chunk_disk_save() {
            return Ok(false);
        }
        let (per_frame, budget) = if save.close {
            (CLOSING_SNAPSHOTS_PER_FRAME, CLOSING_SNAPSHOT_BUDGET)
        } else {
            (SNAPSHOTS_PER_FRAME, SNAPSHOT_BUDGET)
        };
        let result = (|| -> Result<bool> {
            match &mut save.stage {
                Stage::Quit | Stage::Server => Ok(true),
                Stage::Generation => {
                    if save.started.elapsed() > Duration::from_secs(30) {
                        return Err("chunk generation did not finish before saving".into());
                    }
                    let deadline = Instant::now() + budget;
                    loop {
                        match lp
                            .lv
                            .streaming
                            .prepare_poll_save(&mut lp.common.lv.world, deadline)
                        {
                            sunrise_level::chunk_streamer::SaveStep::Pending => break,
                            sunrise_level::chunk_streamer::SaveStep::Full(chunk) => {
                                self.save_late_full_chunk(lp, chunk);
                            }
                            sunrise_level::chunk_streamer::SaveStep::Protos(protos) => {
                                if lp.lv.streaming.submit_protos(protos) {
                                    save.stage = Stage::Chunks(
                                        lp.common.lv.world.modified.iter().copied().collect(),
                                    );
                                }
                                break;
                            }
                        }
                    }
                    Ok(false)
                }
                Stage::Chunks(keys) => {
                    if let Some(entities) =
                        self.poll_closing_save_chunks_server(lp, keys, per_frame, budget)?
                    {
                        save.stage = Stage::Entities(entities);
                    }
                    Ok(false)
                }
                Stage::Entities(keys) => {
                    if let Some(flush) = self.poll_closing_save_entities_server(
                        lp,
                        keys,
                        &mut save.refused,
                        per_frame,
                        budget,
                    )? {
                        save.stage = Stage::Writes(Some(flush));
                    }
                    Ok(false)
                }
                Stage::Writes(flush) => {
                    let Some(receive) = flush else {
                        *flush = Some(self.poll_closing_save_flush_server(lp)?);
                        return Ok(false);
                    };
                    if !self.finish_player_autosaves(lp, false)? {
                        return Ok(false);
                    }
                    let result = match receive.try_recv() {
                        Ok(result) => result,
                        Err(TryRecvError::Empty) => return Ok(false),
                        Err(TryRecvError::Disconnected) => {
                            Err(std::io::Error::other("the region writer stopped"))
                        }
                    };
                    *flush = None;
                    result?;
                    self.entity_save_complete(lp)?;
                    if !save.refused.is_empty() {
                        return Err(save.refused.join("; ").into());
                    }
                    Ok(true)
                }
            }
        })();
        match result {
            Ok(true) => {
                if let Some(reply) = save.reply.take() {
                    let _ = reply.send(serde_json::json!({ "ok": true }).to_string());
                }
                Ok(true)
            }
            Err(error) => {
                if let Some(reply) = save.reply.take() {
                    let _ =
                        reply.send(serde_json::json!({ "error": error.to_string() }).to_string());
                }
                Err(error)
            }
            Ok(false) => Ok(false),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_begin_server_control_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        all: bool,
        reply: std::sync::mpsc::Sender<String>,
    ) -> Result<ClosingSave> {
        self.begin_server_control_save(lp, all, reply)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_poll_server_closing_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        save: &mut ClosingSave,
    ) -> Result<bool> {
        self.poll_server_closing_save(lp, save)
    }
}
