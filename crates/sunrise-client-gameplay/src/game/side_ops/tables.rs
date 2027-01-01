#[cfg(feature = "client")]
#[allow(unused_variables)]
impl SideOps for crate::game::client_side::ClientState {
    type Game<'g> = crate::game::ClientGame<'g>;

    fn side_remote_synced_timelines(&self) -> Option<sunrise_level::environment::TimelineTable> {
        self.remote.as_ref().map(|remote| remote.synced_timelines())
    }
    fn side_remote_world_clock_ids(&self) -> Option<Vec<String>> {
        let remote = self.remote.as_ref()?;
        Some(
            remote
                .registries
                .registries
                .get("minecraft:world_clock")
                .map_or_else(Vec::new, |entries| {
                    entries.iter().map(|(name, _)| name.clone()).collect()
                }),
        )
    }

    fn side_game_tag_items<'a>(&'a self, res: &'a Resources) -> Option<&'a Items> {
        self.remote.as_ref()?.tags.as_ref()
    }
    fn side_level_features<'a>(&'a self, enabled: &'a Arc<[String]>) -> &'a Arc<[String]> {
        match &self.remote {
            Some(remote) => &remote.features,
            None => sunrise_gameplay_common::game::tables::default_client_features(),
        }
    }
    fn side_remote_tags_present(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|r| !r.registries.tags.is_empty())
    }
    fn side_remote_limited_crafting(&self) -> bool {
        self.remote.as_ref().is_some_and(|r| r.do_limited_crafting)
    }
    fn side_publish_cauldron_registrations(&self, table: &cauldron_interactions::Table) {}
    fn side_worldgen_publisher(
        &self,
    ) -> Option<&sunrise_gameplay_common::game::native_worldgen_parts::Publisher> {
        None
    }
    fn side_remote_enchantments(&self) -> Option<&Arc<Enchantments>> {
        self.remote.as_ref()?.enchantments.as_ref()
    }
    fn side_remote_item_registry(&self) -> Option<Option<&Ids>> {
        Some(self.remote.as_ref()?.builtin.get("minecraft:item"))
    }
    fn side_install_lan_loop_context(&mut self, context: &Arc<LoopContext>) {}

    fn side_world_tables<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> Option<&'__side_g WorldTables> {
        game.client_world_tables()
    }
    fn side_data_maps<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> Option<&'__side_g sunrise_gameplay_common::game::native_data_maps_common::DataMaps> {
        game.client
            .remote
            .as_ref()
            .filter(|remote| remote.client_data_maps_received)
            .map(|remote| &remote.client_data_maps)
    }
    fn side_biome_keys<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> Option<&'__side_g mod_api::__private::BiomeKeys> {
        game.client
            .remote
            .as_ref()
            .and_then(|remote| remote.biome_keys.as_deref())
    }
    fn side_professions<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> Option<&'__side_g sunrise_sim::mobs::villager::ResolvedProfessions> {
        game.client
            .remote
            .as_ref()
            .map(|remote| remote.professions.as_ref())
    }
    fn side_transformers<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> Option<&'__side_g sunrise_sim::block_transform::Transformers> {
        game.client
            .remote
            .as_ref()
            .and_then(|remote| remote.client_effective_transformers.as_deref())
    }
    fn side_acting_player_uuid(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<u128> {
        game.client_acting_player_uuid()
    }
    fn side_tags_ready(game: &Self::Game<'_>) -> bool {
        game.client_tags_ready()
    }
    fn side_resolve_enchant_particles(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) {
        {
            game.client_resolve_enchant_particles(lp);
        }
    }
    fn side_resolve_block_paths(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) {
        {}
    }
    fn side_resolve_primary_items_server(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        support: sunrise_world::enchantment_answers::Answers,
    ) {
        {}
    }
    fn side_clear_loot_enchantment_answers(game: &Self::Game<'_>) {
        {}
    }
    fn side_clear_random_tick_sections(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
    ) {
        {}
    }
}
use std::sync::Arc;
use sunrise_gameplay_common::game::Resources;
use sunrise_gameplay_common::game::WorldTables;
use sunrise_gameplay_common::game::cauldron_interactions;
use sunrise_gameplay_common::game::side_ops::tables::SideOps;
use sunrise_items::enchant::Enchantments;
use sunrise_items::items::Items;
use sunrise_protocol::registry::Ids;
use sunrise_world::native_load_context::LoopContext;
