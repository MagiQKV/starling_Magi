#[cfg(feature = "client")]
#[allow(unused_variables)]
impl SideOps for crate::game::client_side::ClientState {
    type Game<'g> = crate::game::ClientGame<'g>;

    fn side_parked_chunk_state(&self, dimension: &str) -> Option<&ChunkState> {
        None
    }
    fn side_parked_block_shapes(
        &self,
        dimension: mod_api::DimensionKey,
    ) -> Option<(&World, &FxHashMap<[i32; 3], Shulker>)> {
        None
    }
    fn side_parked_target_visible(&self, dim: Dim, target: &Target) -> Option<bool> {
        None
    }
    fn side_server_resident_entity(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<ServerResident> {
        None
    }
    fn side_remote_sea_level(&self) -> Option<i32> {
        self.remote.as_ref().map(|r| r.sea_level)
    }
    fn side_remote_named_clock_time(&self, name: &str) -> Option<i64> {
        self.remote
            .as_ref()
            .map(|remote| remote.named_clock_time(name))
    }
    fn side_remote_environment(&self) -> Option<&Environment> {
        self.remote.as_ref()?.level_environment.as_deref()
    }
    fn side_constructing_dimension_facts(
        &self,
        level: mod_api::LevelRef,
    ) -> Option<Option<&DimensionFacts>> {
        Some(self.remote.as_ref()?.constructing(level)?.facts.as_deref())
    }
    fn side_remote_dimension_context(&self) -> Option<(&str, Option<&DimensionFacts>)> {
        self.remote
            .as_ref()
            .map(|r| (r.level.as_str(), r.level_facts.as_deref()))
    }
    fn side_client_has_integrated(&self) -> bool {
        self.integrated.is_some()
    }

    fn side_with_level_access<R>(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        placement_preview: bool,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        game.client_with_level_access(lp, placement_preview, f)
    }
    fn side_after_with_level(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        game.client_after_with_level()
    }
    fn side_set_block_live(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
        create_entity: bool,
    ) -> bool {
        game.client_set_block_live(lp, pos, state, flags, create_entity)
    }
    fn side_update_chunk_tickets(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        game.client_update_chunk_tickets()
    }
    fn side_section_mesh_pending_in(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        section: (i32, i32, i32),
    ) -> bool {
        game.client_section_mesh_pending_in(lp, section)
    }
    fn side_landing_change_cancelled(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        player: Option<u128>,
        position: BlockPos,
        from: BlockStateId,
        to: BlockStateId,
    ) -> bool {
        game.client_landing_change_cancelled(player, position, from, to)
    }
    fn side_tick(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) -> Result<()> {
        game.client_tick(lp)
    }
    fn side_drop_stack_from_eyes(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        stack: ItemStack,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        game.client_drop_stack_from_eyes(stack, thrown_from_hand)
    }
    fn side_give_experience_points(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        points: i32,
    ) {
        game.client_give_experience_points(points)
    }
    fn side_active_level_ref(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        epoch: mod_api::WorldEpoch,
    ) -> Option<mod_api::LevelRef> {
        game.client_active_level_ref(epoch)
    }
    fn side_recipes<'__side_g>(game: &'__side_g Self::Game<'_>) -> &'__side_g Recipes {
        game.client_recipes()
    }
    fn side_game_side_meta<'a>(
        common: &sunrise_gameplay_common::game::CommonTurn,
        pl: &'a crate::game::ClientPlayer,
        game: &'a Self::Game<'_>,
    ) -> sunrise_gameplay_common::game::native_surface::SideMeta<'a> {
        game.client_side_meta(common, pl)
    }
}
use sunrise_core::position::BlockPos;
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::GameLevel;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::side_ops::world::{ServerResident, SideOps};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk_streamer::ChunkState;
use sunrise_level::environment::Environment;
use sunrise_level::fast_hash::FxHashMap;
use sunrise_level::shulker_box::Shulker;
use sunrise_level::world::World;
use sunrise_sim::crafting::Recipes;
use sunrise_world::dimension_type::DimensionFacts;
use sunrise_world::level::Behaviours;
use sunrise_world::level::Ticks;
use sunrise_world::registry::BlockStateId;
