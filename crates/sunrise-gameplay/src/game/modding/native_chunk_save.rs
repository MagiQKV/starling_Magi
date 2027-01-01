//! Server-level binding and save admission for chunk disk callbacks.
use super::*;

impl crate::game::ServerGame<'_> {
    /// Bind a newly opened level's save directory before publishing its streamer.
    /// `Persistent` and the server share this directory; only its submitted records
    /// become disk jobs.
    pub(in crate::game::server_side) fn bind_chunk_disk_worker(
        &self,
        save: &sunrise_sim::save::SaveDir,
        dim: super::Dim,
    ) {
        if self.common.options.execution_role.is_client()
            || (!mod_api::__private::listened(mod_api::HookId::ChunkDataLoad)
                && !mod_api::__private::listened(mod_api::HookId::ChunkDataSave))
        {
            return;
        }
        if let (Some(world), Some(resources)) = (
            self.common.native_lifecycle.epoch(),
            sunrise_world::native_worldgen_hooks::context(),
        ) {
            save.set_chunk_disk_context(
                world,
                mod_api::Identifier::parse(dim.id()).expect("registered dimension"),
                resources,
            );
        }
    }

    pub(in crate::game::server_side) fn install_save_codec_context(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        save: &sunrise_sim::save::SaveDir,
    ) {
        save.install_codec_context(self.server_attachment_codec_context(lp));
    }

    pub fn refresh_attachment_codec_context(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.refresh_codec_cache(lp);
        let codec = self.server_attachment_codec_context(lp);
        lp.lv.save.0.install_codec_context(codec.clone());
        self.server
            .levels
            .0
            .install_attachment_codec_context(codec.clone());
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.attachment_codec_context = codec;
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// Defer eager saves, streaming/unload and closing-save polling at their
    /// gameplay call sites while an action savepoint holds an entity pass open.
    /// With no save listener these call sites do not take this deferral path.
    pub(in crate::game) fn defer_chunk_disk_save(&mut self) -> bool {
        if self.common.options.execution_role.is_client()
            || !mod_api::__private::listened(mod_api::HookId::ChunkDataSave)
        {
            return false;
        }
        sunrise_gameplay_common::game::CommonGame::admit_entity_save().is_err()
    }

    /// `ChunkMap.saveChunksEagerly`: snapshot only while the tick and writer
    /// have room. NBT encoding, compression and durable writes stay on workers.
    pub fn save_chunks_eagerly(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.save_chunks_eagerly_at(lp, Instant::now());
    }

    pub fn save_chunks_eagerly_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        now: Instant,
    ) {
        // No world open: the save is `Game::new`'s placeholder under the working directory.
        if lp.common.lv.world.carrier_fences.is_broken()
            || self.server.session.0.root().is_err()
            || self.server.hold_server
            || self.common.clock.sprinting()
            || self
                .server
                .server_lists
                .0
                .as_ref()
                .is_some_and(|lists| !lists.lock().unwrap().autosave)
        {
            return;
        }
        if self.defer_chunk_disk_save() {
            return;
        }
        let deadline = self
            .server
            .server_tick_deadline
            .unwrap_or_else(|| Instant::now() + self.common.clock.tick_duration());
        let mut modified = std::mem::take(&mut lp.common.lv.world.modified);
        modified.save_eagerly(
            now,
            || Instant::now() < deadline && lp.lv.save.0.active_chunk_writes() < 128,
            // Only a lit column is a LevelChunk. An unlit one stays queued.
            |key| lp.common.lv.world.chunks.get(&key).map(|chunk| chunk.lit),
            |key, _| {
                let chunks = self.with_entities(lp, [&lp.common.lv.world.chunks[&key]]);
                match lp.lv.save.0.save_later(
                    &chunks,
                    self.common.pack.assets.registry,
                    world_biomes!(self),
                ) {
                    Ok(_) => true,
                    Err(e) => {
                        log::warn!("Sunrise: failed to save changed chunks: {e}");
                        false
                    }
                }
            },
        );
        lp.common.lv.world.modified = modified;
    }
}
