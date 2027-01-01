#[cfg(feature = "client")]
#[allow(unused_variables)]
impl SideOps for crate::game::client_side::ClientState {
    type Game<'g> = crate::game::ClientGame<'g>;

    fn side_command_guest(&self, conn: u32) -> Option<&Guest> {
        None
    }
    fn side_command_guest_view<'a>(
        &'a self,
        lp: &'a crate::game::ClientTurn,
        conn: u32,
    ) -> Option<sunrise_sim::lan::GuestRead<'a>> {
        None
    }
    fn side_command_guest_motion(&self, conn: u32) -> Option<&PlayerMotion> {
        None
    }
    fn side_command_guest_tick_count(&self, conn: u32) -> Option<i32> {
        None
    }
    fn side_other_entity_kind<'__side_g>(
        &self,
        lp: &'__side_g crate::game::ClientTurn,
        id: u32,
    ) -> Option<&'__side_g str> {
        None
    }
    fn side_other_entity_rotation(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> Option<[f32; 2]> {
        None
    }
    fn side_filtered_command_player_target(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        uuid: [i32; 4],
    ) -> Option<Target> {
        None
    }
    fn side_remote_player_name(&self, id: u32) -> Option<&str> {
        let r = self.remote.as_ref()?;
        r.level_player_name(id as i32, &r.player_uuid(id)?)
    }

    fn side_wear_glider(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>, points: u32) {
        game.client_wear_glider(points)
    }
    fn side_on_inventory_item_added(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        stack: &ItemStack,
    ) {
        game.client_on_inventory_item_added(lp, stack)
    }
    fn side_reset_attack_strength(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        game.client_reset_attack_strength()
    }
    fn side_main_hand_attack_speed(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> f64 {
        game.client_main_hand_attack_speed(lp)
    }
    fn side_known_player_movement(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> Vec3 {
        game.client_known_player_movement(lp)
    }
    fn side_apply_equipment(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        game.client_apply_equipment(lp)
    }
    fn side_recipe_book<'a>(
        lp: &'a crate::game::ClientTurn,
        game: &'a Self::Game<'_>,
    ) -> &'a sunrise_sim::recipe_book::Settings {
        &game.common.level.recipe_book
    }
    fn side_recipe_book_mut<'a>(
        lp: &'a mut crate::game::ClientTurn,
        game: &'a mut Self::Game<'_>,
    ) -> &'a mut sunrise_sim::recipe_book::Settings {
        &mut game.common.level.recipe_book
    }
    fn side_may_build(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> bool {
        game.client_may_build(lp)
    }
    fn side_instabuild(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> bool {
        game.client_instabuild(lp)
    }
    fn side_player_info_game_mode(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<GameMode> {
        game.client_player_info_game_mode()
    }
    fn side_player_abilities(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerAbilities> {
        game.client_player_abilities(lp, player)
    }
    fn side_own_entity_id(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> i32 {
        game.client_own_entity_id(lp)
    }
    fn side_player_vehicle(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> Option<u32> {
        game.local_vehicle()
    }
    fn side_guest_vehicle(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        conn: u32,
    ) -> Option<u32> {
        None
    }
    fn side_own_profile_uuid(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> Option<u128> {
        game.client_own_profile_uuid()
    }
    fn side_own_profile_name(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> String {
        game.client_own_profile_name()
    }
    fn side_local_player(game: &Self::Game<'_>) -> Option<PlayerRef> {
        game.client_local_player()
    }
    fn side_remove_local_player_body(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        game.client_remove_local_player_body(lp)
    }
    fn side_aim(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<([f64; 3], [f64; 3])> {
        game.client_aim(lp)
    }
    fn side_pick(lp: &mut crate::game::ClientTurn, game: &Self::Game<'_>) -> Option<Hit> {
        game.client_pick(lp)
    }
    fn side_pick_unfiltered(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> Option<Hit> {
        game.client_pick_unfiltered(lp)
    }
    fn side_mob_hit(
        lp: &mut crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        game.client_mob_hit(lp)
    }
    fn side_block_distance(lp: &mut crate::game::ClientTurn, game: &Self::Game<'_>) -> Option<f64> {
        game.client_block_distance(lp)
    }
    fn side_frame_hit(
        lp: &mut crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)> {
        game.client_frame_hit(lp)
    }
    fn side_boat_hit(
        lp: &mut crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)> {
        game.client_boat_hit(lp)
    }
    fn side_cart_hit(
        lp: &mut crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)> {
        game.client_cart_hit(lp)
    }
    fn side_armor_stand_hit(
        lp: &mut crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        game.client_armor_stand_hit(lp)
    }
    fn side_painting_hit(
        lp: &mut crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)> {
        game.client_painting_hit(lp)
    }
    fn side_dragon_hit(
        lp: &mut crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<(u32, f64)> {
        game.client_dragon_hit(lp)
    }
    fn side_uses_stored_pick(game: &Self::Game<'_>) -> bool {
        game.client_uses_stored_pick()
    }
    fn side_pick_shares_vehicle(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.client_pick_shares_vehicle(lp, id)
    }
    fn side_refresh_client_pick(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        partial: f32,
    ) {
        game.client_refresh_client_pick(lp, partial)
    }
    fn side_release_tick_targets(game: &mut Self::Game<'_>) {
        game.client_release_tick_targets()
    }
    #[cfg(any(test, feature = "test-support"))]
    fn side_set_test_forced_hit(game: &mut Self::Game<'_>, hit: Option<Hit>) {
        game.client_set_test_forced_hit(hit)
    }
    fn side_reset_client_item_use(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        game.client_reset_client_item_use(lp)
    }
    fn side_tick_client_item_use(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        game.client_tick_client_item_use(lp)
    }
    fn side_client_display_position(game: &Self::Game<'_>, entity: EntityRef) -> Option<[f64; 3]> {
        game.client_client_display_position(entity)
    }
    fn side_entity_position(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        game.client_entity_position(lp, entity)
    }
    fn side_client_copy_box(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
        position: Vec3,
        vanilla: Aabb,
    ) -> Aabb {
        game.client_client_copy_box(lp, id, position, vanilla)
    }
    fn side_native_entity_read_target(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<Target> {
        game.client_native_entity_read_target(lp, entity)
    }
    fn side_level(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        dimension: &str,
    ) -> Option<LevelRef> {
        game.client_level(dimension)
    }
    fn side_native_current_level(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<LevelRef> {
        game.client_native_current_level()
    }
    fn side_move_remote_interaction(
        game: &mut Self::Game<'_>,
        id: i32,
        position: [f64; 3],
        has_path: bool,
        rotation: Option<(f32, f32)>,
        packet: MovePacket,
        snap_old: Option<PosRot>,
    ) -> bool {
        game.client_move_remote_interaction(id, position, has_path, rotation, packet, snap_old)
    }
    fn side_move_remote_hook(
        _game: &mut Self::Game<'_>,
        _id: u32,
        _position: [f64; 3],
        _on_ground: bool,
    ) -> bool {
        false
    }
    fn side_has_remote_text_display(game: &Self::Game<'_>, id: i32) -> bool {
        game.client_has_remote_text_display(id)
    }
}
use mod_api::EntityRef;
use mod_api::LevelRef;
use mod_api::PlayerAbilities;
use mod_api::PlayerRef;
use sunrise_command::args::GameMode;
use sunrise_core::geometry::Aabb;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Hit;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::remote::movement::MovePacket;
use sunrise_gameplay_common::game::side_ops::player::SideOps;
use sunrise_items::items::ItemStack;
use sunrise_sim::lan::guest::Guest;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::key::EntityKey;
use sunrise_world::stepped_interpolation::PosRot;
