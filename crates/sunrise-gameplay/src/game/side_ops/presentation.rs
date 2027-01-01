#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_swing_hand(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        hand: Hand,
        animation: SwingAnimation,
    ) -> bool {
        game.server_swing_hand(lp, hand, animation)
    }
    fn side_fake_action_unswung(game: &Self::Game<'_>) -> bool {
        game.server.fake_action.0.unswung()
    }
    fn side_predicted_swing(game: &mut Self::Game<'_>) {
        game.note_predicted_swing();
    }
    fn side_sound_event_names(game: &Self::Game<'_>) -> Vec<String> {
        game.server_sound_event_names()
    }
    fn side_sync_pack_tag_ids(game: &mut Self::Game<'_>) {
        {
            game.server_sync_pack_tag_ids();
        }
    }
    fn side_sync_hub_clocks(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        {
            game.server_sync_hub_clocks(lp);
        }
    }
    fn side_has_singleplayer_server(game: &Self::Game<'_>) -> bool {
        game.server_has_singleplayer_server()
    }
    fn side_is_published(game: &Self::Game<'_>) -> bool {
        game.server_is_lan_published()
    }
    fn side_clear_lod(game: &mut Self::Game<'_>) {
        {
            game.server_clear_lod();
        }
    }
    fn side_clear_render_caches(game: &mut Self::Game<'_>) {
        {
            game.server_clear_render_caches();
        }
    }
    fn side_expire_cracks(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        {
            game.server_expire_cracks();
        }
    }
    fn side_update_spawner_display(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        key: (i32, i32, i32),
    ) -> bool {
        game.server_update_spawner_display(key)
    }
    fn side_memory_inputs(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> MemoryInputs {
        game.server_memory_inputs(lp)
    }
    fn side_memory_report(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> MemoryReport {
        game.server_memory_report(lp)
    }
    fn side_test_holder_padding(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        pos: (i32, i32, i32),
    ) -> i32 {
        game.server_test_holder_padding(lp, pos)
    }
    fn side_test_rotation(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        pos: (i32, i32, i32),
    ) -> Rotation {
        game.server_test_rotation(lp, pos)
    }
    fn side_pick_camera_id(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<u32> {
        game.server_pick_camera_id(lp)
    }
    fn side_live_remote_camera_id(game: &Self::Game<'_>) -> Option<u32> {
        game.server_live_remote_camera_id()
    }
    fn side_is_pick_camera(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.server_is_pick_camera(lp, id)
    }
    fn side_outline_camera_kind(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> EntityContextKind {
        game.server_outline_camera_kind()
    }
    fn side_close_container(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        {
            game.close_container_server(lp);
        }
    }
}
use sunrise_gameplay_common::game::memory_common::MemoryInputs;
use sunrise_gameplay_common::game::memory_common::MemoryReport;
use sunrise_gameplay_common::game::side_ops::presentation::SideOps;
use sunrise_sim::first_person_sim::Hand;
use sunrise_sim::first_person_sim::SwingAnimation;
use sunrise_world::collision_context::EntityContextKind;
use sunrise_world::worldgen::structure::Rotation;
