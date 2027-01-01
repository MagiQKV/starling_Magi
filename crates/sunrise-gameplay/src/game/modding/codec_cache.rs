//! The level's attachment codec context, rebuilt only when an input it reads changes.
use crate::game::ServerGame;
use crate::game::server_side::ServerTurn;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use sunrise_command::args::Registries;
use sunrise_game_data::gamerules::RuleRegistry;
use sunrise_game_data::tags::TagGeneration;
use sunrise_gameplay_common::game::native_registry_entries::{
    CodecNetworkRegistries, CodecRegistrySnapshot, LazyServerSync, codec_context_from_snapshot,
};
use sunrise_items::items::Items;
use sunrise_mod_runtime::attachments::SharedCodecContext;
use sunrise_sim::lan::data::SyncData;
use sunrise_world::item_defaults::ItemData;
use sunrise_world::loot::bind::LootGeneration;
use sunrise_world::registry::BlockRegistry;
use sunrise_world::worldgen::generator::GeneratorData;
use sunrise_world::worldgen::live::LiveFeatures;

struct LazyInputs<'a> {
    resources: &'a Path,
    item_data: &'a Arc<ItemData>,
    loot_generation: Arc<LootGeneration>,
    tag_generation: &'a Arc<TagGeneration>,
}

struct LazyKey {
    resources: PathBuf,
    item_data: Arc<ItemData>,
    loot_generation: Arc<LootGeneration>,
    tag_generation: Arc<TagGeneration>,
}

struct CodecInputs<'a> {
    block_registry: &'static BlockRegistry,
    block_registries: &'a Arc<Registries>,
    datapacks: Option<&'a Arc<mod_api::DatapackRegistrySet>>,
    rules: &'a Arc<RuleRegistry>,
    live_features: Option<Arc<LiveFeatures>>,
    generator: Option<Arc<GeneratorData>>,
    sync: Option<Arc<SyncData>>,
    lazy: Option<LazyInputs<'a>>,
    items: Arc<Items>,
}

struct CodecKey {
    block_registry: &'static BlockRegistry,
    block_registries: Arc<Registries>,
    datapacks: Option<Arc<mod_api::DatapackRegistrySet>>,
    rules: Arc<RuleRegistry>,
    live_features: Option<Arc<LiveFeatures>>,
    generator: Option<Arc<GeneratorData>>,
    sync: Option<Arc<SyncData>>,
    lazy: Option<LazyKey>,
    items: Arc<Items>,
}

fn same<T: ?Sized>(key: Option<&Arc<T>>, input: Option<&Arc<T>>) -> bool {
    match (key, input) {
        (Some(key), Some(input)) => Arc::ptr_eq(key, input),
        (None, None) => true,
        _ => false,
    }
}

impl CodecKey {
    fn new(inputs: &CodecInputs<'_>) -> Self {
        Self {
            block_registry: inputs.block_registry,
            block_registries: Arc::clone(inputs.block_registries),
            datapacks: inputs.datapacks.cloned(),
            rules: Arc::clone(inputs.rules),
            live_features: inputs.live_features.clone(),
            generator: inputs.generator.clone(),
            sync: inputs.sync.clone(),
            lazy: inputs.lazy.as_ref().map(|lazy| LazyKey {
                resources: lazy.resources.to_path_buf(),
                item_data: Arc::clone(lazy.item_data),
                loot_generation: Arc::clone(&lazy.loot_generation),
                tag_generation: Arc::clone(lazy.tag_generation),
            }),
            items: Arc::clone(&inputs.items),
        }
    }

    fn matches(&self, inputs: &CodecInputs<'_>) -> bool {
        std::ptr::eq(self.block_registry, inputs.block_registry)
            && Arc::ptr_eq(&self.block_registries, inputs.block_registries)
            && same(self.datapacks.as_ref(), inputs.datapacks)
            && Arc::ptr_eq(&self.rules, inputs.rules)
            && same(self.live_features.as_ref(), inputs.live_features.as_ref())
            && same(self.generator.as_ref(), inputs.generator.as_ref())
            && same(self.sync.as_ref(), inputs.sync.as_ref())
            && Arc::ptr_eq(&self.items, &inputs.items)
            && match (&self.lazy, &inputs.lazy) {
                (None, None) => true,
                (Some(key), Some(lazy)) => {
                    key.resources.as_path() == lazy.resources
                        && Arc::ptr_eq(&key.item_data, lazy.item_data)
                        && Arc::ptr_eq(&key.loot_generation, &lazy.loot_generation)
                        && Arc::ptr_eq(&key.tag_generation, lazy.tag_generation)
                }
                _ => false,
            }
    }
}

fn build_codec_context(inputs: &CodecInputs<'_>) -> SharedCodecContext {
    let lazy = inputs.lazy.as_ref().map(|lazy| {
        LazyServerSync::new(
            lazy.resources.to_path_buf(),
            Arc::clone(lazy.item_data),
            Arc::clone(&inputs.items),
            Arc::clone(&lazy.loot_generation),
            crate::game::loot_facts::owned_generation_sources(
                Arc::clone(lazy.tag_generation),
                &inputs.items,
            ),
        )
    });
    codec_context_from_snapshot(Arc::new(CodecRegistrySnapshot {
        is_client: false,
        block_registry: inputs.block_registry,
        block_registries: Arc::clone(inputs.block_registries),
        datapacks: inputs.datapacks.cloned(),
        rules: Arc::clone(inputs.rules),
        live_features: inputs.live_features.clone(),
        generator: inputs.generator.clone(),
        network: CodecNetworkRegistries::Server {
            sync: inputs.sync.clone(),
            lazy,
            items: Arc::clone(&inputs.items),
        },
    }))
}

#[derive(Default)]
pub(in crate::game) struct CodecContextCache {
    entry: Option<(CodecKey, SharedCodecContext)>,
    misses: AtomicU64,
}

impl CodecContextCache {
    #[cfg(test)]
    pub(in crate::game) fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }
}

impl ServerGame<'_> {
    fn codec_inputs<'a>(&'a self, lp: &ServerTurn, sync: Option<Arc<SyncData>>) -> CodecInputs<'a> {
        let tables = self.server.world_tables.0.as_ref();
        let items = tables.map_or_else(
            || self.common.res.shared_items(),
            |tables| Arc::clone(&tables.items),
        );
        let lazy = tables.filter(|_| sync.is_none()).map(|tables| LazyInputs {
            resources: &self.common.options.resources,
            item_data: &self.common.res.core.item_data,
            loot_generation: items.loot_generation_arc(),
            tag_generation: tables.tag_generation(),
        });
        CodecInputs {
            block_registry: self.common.pack.assets.registry,
            block_registries: &self.common.pack.block_registries,
            datapacks: self.common.mods.datapack_registries.as_ref(),
            rules: &self.common.level.rule_registry,
            live_features: self.common.res.behaviours().live_features(),
            generator: self.registry_generator_data(lp),
            sync,
            lazy,
            items,
        }
    }

    /// The negotiated registries a LAN host serves, the one sync every codec key and reader reads.
    pub(in crate::game) fn lan_codec_sync(&self) -> Option<Arc<SyncData>> {
        self.server
            .lan
            .as_ref()
            .map(|host| host.hub.lan.shared.sync())
    }

    /// The only writer: rebuilds on a key mismatch, then installs into the level save, the levels and the hub.
    pub(in crate::game) fn refresh_codec_cache(&mut self, lp: &mut ServerTurn) {
        let inputs = self.codec_inputs(lp, self.lan_codec_sync());
        if matches!(&lp.lv.codec_cache.entry, Some((key, _)) if key.matches(&inputs)) {
            return;
        }
        let context = build_codec_context(&inputs);
        let key = CodecKey::new(&inputs);
        lp.lv.codec_cache.entry = Some((key, context.clone()));
        lp.lv.save.0.install_codec_context(context.clone());
        self.server
            .levels
            .0
            .install_attachment_codec_context(context.clone());
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.attachment_codec_context = context;
        }
    }

    /// The cached context on a key match, else a fresh uncached one counted as a miss.
    pub(in crate::game) fn cached_attachment_codec_context(
        &self,
        lp: &ServerTurn,
        sync: Option<Arc<SyncData>>,
    ) -> SharedCodecContext {
        let inputs = self.codec_inputs(lp, sync);
        let cache = &lp.lv.codec_cache;
        match &cache.entry {
            Some((key, context)) if key.matches(&inputs) => context.clone(),
            _ => {
                cache.misses.fetch_add(1, Ordering::Relaxed);
                build_codec_context(&inputs)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::server_side::native_guest_turn_tests::with_guests;

    #[test]
    fn same_is_pointer_identity_and_presence() {
        let first = Arc::new(7_u32);
        let equal_other = Arc::new(7_u32);
        assert!(same(Some(&first), Some(&Arc::clone(&first))));
        assert!(!same(Some(&first), Some(&equal_other)));
        assert!(!same(Some(&first), None));
        assert!(!same(None, Some(&first)));
        assert!(same::<u32>(None, None));
    }

    #[test]
    #[ignore = "daily"]
    fn key_misses_when_any_one_input_changes_alone() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                game.refresh_codec_cache(lp);
                let cold = lp.lv.codec_cache.misses();
                let _ = game.server_attachment_codec_context(lp);
                assert_eq!(lp.lv.codec_cache.misses(), cold, "unchanged inputs hit");

                let registries = Arc::clone(&game.common.pack.block_registries);
                game.common.pack.block_registries = Arc::new(Registries::default());
                let _ = game.server_attachment_codec_context(lp);
                assert_eq!(lp.lv.codec_cache.misses(), cold + 1, "block_registries");
                game.common.pack.block_registries = registries;

                let rules = Arc::clone(&game.common.level.rule_registry);
                game.common.level.rule_registry = Arc::new(RuleRegistry::default());
                let _ = game.server_attachment_codec_context(lp);
                assert_eq!(lp.lv.codec_cache.misses(), cold + 2, "rules");
                game.common.level.rule_registry = rules;

                let datapacks = game.common.mods.datapack_registries.clone();
                if let Some(set) = datapacks.as_deref() {
                    game.common.mods.datapack_registries = Some(Arc::new(set.clone()));
                    let _ = game.server_attachment_codec_context(lp);
                    assert_eq!(lp.lv.codec_cache.misses(), cold + 3, "datapacks");
                    game.common.mods.datapack_registries = datapacks;
                }
                let before = lp.lv.codec_cache.misses();

                let items = game
                    .server
                    .world_tables
                    .0
                    .as_ref()
                    .map(|tables| Arc::clone(&tables.items));
                if let Some(items) = items {
                    let tables = game.server.world_tables.0.as_mut().unwrap();
                    tables.items = Arc::new(Items::clone(&items));
                    let _ = game.server_attachment_codec_context(lp);
                    assert_eq!(lp.lv.codec_cache.misses(), before + 1, "items");
                    game.server.world_tables.0.as_mut().unwrap().items = items;
                }

                if game.server.lan.is_some() {
                    let inputs = game.codec_inputs(lp, game.lan_codec_sync());
                    let key = CodecKey::new(&inputs);
                    assert!(key.matches(&inputs));
                    let moved = CodecInputs {
                        sync: None,
                        ..inputs
                    };
                    assert!(!key.matches(&moved), "sync dropped alone");
                }

                game.common.pack.block_registries = Arc::new(Registries::default());
                game.refresh_codec_cache(lp);
                let refreshed = lp.lv.codec_cache.misses();
                let _ = game.server_attachment_codec_context(lp);
                assert_eq!(lp.lv.codec_cache.misses(), refreshed, "refresh rehits");
            });
        });
    }
}
