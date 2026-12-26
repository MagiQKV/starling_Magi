use crate::game::ServerGame;
use std::sync::Arc;
use sunrise_sim::lan::data::SyncData;

impl ServerGame<'_> {
    pub(in crate::game) fn server_registry_sync(&self) -> Option<Arc<SyncData>> {
        self.common.native_lifecycle.epoch()?;
        self.server
            .lan
            .as_ref()
            .map(|host| host.hub.lan.shared.sync())
            .or_else(|| {
                // The same lazy, frozen/current table the server's next connection receives. Never
                // reconstruct a dynamic registry from the prepared files at a mod call boundary.
                sunrise_gameplay_common::game::lan_common::sync::sync_data(
                    &self.common.options.resources,
                    &self.common.res.core.item_data,
                    self.items(),
                    &self.pack_files(),
                )
                .ok()
            })
    }

    pub(in crate::game) fn server_attachment_codec_context(
        &self,
    ) -> sunrise_mod_runtime::attachments::SharedCodecContext {
        let sync = self
            .server
            .lan
            .as_ref()
            .map(|host| host.hub.lan.shared.sync());
        self.server_attachment_codec_context_with_sync(sync)
    }

    pub(in crate::game) fn server_attachment_codec_context_with_sync(
        &self,
        sync: Option<Arc<SyncData>>,
    ) -> sunrise_mod_runtime::attachments::SharedCodecContext {
        use sunrise_gameplay_common::game::native_registry_entries::{
            CodecNetworkRegistries, CodecRegistrySnapshot, LazyServerSync,
            codec_context_from_snapshot,
        };
        let items = self
            .server
            .world_tables
            .0
            .as_ref()
            .map(|tables| tables.items.clone())
            .unwrap_or_else(|| self.common.res.shared_items());
        let lazy = sync.is_none().then(|| {
            LazyServerSync::new(
                self.common.options.resources.clone(),
                self.common.res.core.item_data.clone(),
                items.clone(),
            )
        });
        codec_context_from_snapshot(Arc::new(CodecRegistrySnapshot {
            is_client: false,
            block_registry: self.common.pack.assets.registry,
            block_registries: Arc::clone(&self.common.pack.block_registries),
            datapacks: self.common.mods.datapack_registries.clone(),
            rules: self.common.level.rule_registry.clone(),
            live_features: self.common.res.behaviours().live_features(),
            generator: self.registry_generator_data(),
            network: CodecNetworkRegistries::Server { sync, lazy, items },
        }))
    }

    pub(in crate::game) fn attachment_codec_context(
        &self,
    ) -> sunrise_mod_runtime::attachments::SharedCodecContext {
        self.server_attachment_codec_context()
    }

    pub(in crate::game) fn registry_generator_data(
        &self,
    ) -> Option<Arc<sunrise_world::worldgen::generator::GeneratorData>> {
        self.common
            .end
            .locator()
            .map(|terrain| Arc::clone(terrain.generator_data()))
            .or_else(|| {
                self.common
                    .res
                    .behaviours()
                    .live_features()
                    .map(|features| Arc::clone(features.data()))
            })
    }
}

#[cfg(test)]
pub(in crate::game) use sunrise_gameplay_common::game::native_registry_entries::load_registry_tags;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;
