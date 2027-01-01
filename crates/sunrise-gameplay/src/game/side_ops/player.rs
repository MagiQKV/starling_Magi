#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_command_guest(&self, conn: u32) -> Option<&Guest> {
        self.lan.as_ref()?.hub.guest(conn)
    }
    fn side_command_guest_view<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Option<sunrise_sim::lan::GuestRead<'a>> {
        use sunrise_sim::lan::PlayerProgress as _;
        let row = self.lan.as_ref()?.hub.guest(conn)?;
        let (player, body, progress, mode) = if self.players.actor() == Some(row.player) {
            crate::game::server_side::players::turn_all_view(
                &lp.common.pl,
                &lp.pl,
                &self.players.header(row.player)?.attachments,
            )
        } else {
            self.players.all_view(row.player)?
        };
        Some(sunrise_sim::lan::GuestRead {
            row,
            player,
            body,
            progress,
            mode,
        })
    }
    fn side_command_guest_motion(&self, conn: u32) -> Option<&PlayerMotion> {
        use sunrise_sim::lan::PlayerBodies as _;
        let key = <Self as SideOps>::side_command_guest(self, conn)?.player;
        self.players.body_view(key)?.body.motion()
    }
    fn side_command_guest_tick_count(&self, conn: u32) -> Option<i32> {
        use sunrise_sim::lan::PlayerBodies as _;
        let guest = <Self as SideOps>::side_command_guest(self, conn)?;
        Some(self.players.body_view(guest.player).map_or(0, |body| {
            body.body
                .motion()
                .map(|motion| motion.health.tick_count)
                .or(body.carry.carried_tick_count)
                .unwrap_or(0)
        }))
    }
    fn side_other_entity_kind<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<&'a str> {
        let lv = &lp.common.lv;
        crate::game::commands::body_by_id(&lv.store, &lv.bodies.others, id)
            .map(|other| other.kind.as_str())
    }
    fn side_other_entity_rotation(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<[f32; 2]> {
        let lv = &lp.common.lv;
        crate::game::commands::body_by_id(&lv.store, &lv.bodies.others, id)
            .map(|other| [other.yaw, other.pitch])
    }
    fn side_filtered_command_player_target(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        uuid: [i32; 4],
    ) -> Option<Target> {
        let player = game.player(lp, sunrise_sim::lan::playerdata::ints_uuid(uuid))?;
        game.native_entity_target(lp, game.server_player_body(lp, player)?.entity())
    }
    fn side_remote_player_name(&self, id: u32) -> Option<&str> {
        None
    }

    fn side_wear_glider(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        points: u32,
    ) {
        game.server_wear_glider(lp, points)
    }
    fn side_on_inventory_item_added(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        stack: &ItemStack,
    ) {
        game.server_on_inventory_item_added(stack)
    }
    fn side_reset_attack_strength(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        game.server_reset_attack_strength(lp)
    }
    fn side_main_hand_attack_speed(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> f64 {
        game.server_main_hand_attack_speed(lp)
    }
    fn side_known_player_movement(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Vec3 {
        game.server_known_player_movement(lp)
    }
    fn side_apply_equipment(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        game.server_apply_equipment(lp)
    }
    fn side_recipe_book<'a>(
        lp: &'a crate::game::server_side::ServerTurn,
        game: &'a Self::Game<'_>,
    ) -> &'a sunrise_sim::recipe_book::Settings {
        &lp.pl.data.recipe_book
    }
    fn side_recipe_book_mut<'a>(
        lp: &'a mut crate::game::server_side::ServerTurn,
        game: &'a mut Self::Game<'_>,
    ) -> &'a mut sunrise_sim::recipe_book::Settings {
        &mut lp.pl.data.recipe_book
    }
    fn side_may_build(lp: &crate::game::server_side::ServerTurn, game: &Self::Game<'_>) -> bool {
        game.server_may_build(lp)
    }
    fn side_instabuild(lp: &crate::game::server_side::ServerTurn, game: &Self::Game<'_>) -> bool {
        game.server_instabuild(lp)
    }
    fn side_player_info_game_mode(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<GameMode> {
        game.server_player_info_game_mode(lp)
    }
    fn side_player_abilities(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerAbilities> {
        game.server_player_abilities(lp, player)
    }
    fn side_own_entity_id(lp: &crate::game::server_side::ServerTurn, game: &Self::Game<'_>) -> i32 {
        game.server_own_entity_id(lp)
    }
    fn side_player_vehicle(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<u32> {
        game.server_acting_vehicle_id(lp)
    }
    fn side_guest_vehicle(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        conn: u32,
    ) -> Option<u32> {
        let read = <Self as SideOps>::side_command_guest_view(&game.server, lp, conn)?;
        let guard = read.body.body.current_guard()?;
        let key = read.row.player;
        game.server_vehicle_id_of(
            lp,
            sunrise_sim::lan::player_record::PlayerBody { key, guard },
        )
    }
    fn side_own_profile_uuid(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<u128> {
        game.server_own_profile_uuid(lp)
    }
    fn side_own_profile_name(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> String {
        game.server_own_profile_name(lp)
    }
    fn side_local_player(game: &Self::Game<'_>) -> Option<PlayerRef> {
        game.server_local_player()
    }
    fn side_remove_local_player_body(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        game.server_remove_local_player_body(lp)
    }
    fn side_aim(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<([f64; 3], [f64; 3])> {
        game.server_aim(lp)
    }
    fn side_pick(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<Hit> {
        game.server_pick(lp)
    }
    fn side_pick_unfiltered(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<Hit> {
        game.server_pick_unfiltered(lp)
    }
    fn side_mob_hit(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        game.server_mob_hit(lp)
    }
    fn side_block_distance(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<f64> {
        game.server_block_distance(lp)
    }
    fn side_frame_hit(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)> {
        game.server_frame_hit(lp)
    }
    fn side_boat_hit(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)> {
        game.server_boat_hit(lp)
    }
    fn side_cart_hit(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)> {
        game.server_cart_hit(lp)
    }
    fn side_armor_stand_hit(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        game.server_armor_stand_hit(lp)
    }
    fn side_painting_hit(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)> {
        game.server_painting_hit(lp)
    }
    fn side_dragon_hit(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<(u32, f64)> {
        game.server_dragon_hit(lp)
    }
    fn side_uses_stored_pick(game: &Self::Game<'_>) -> bool {
        game.server_uses_stored_pick()
    }
    fn side_pick_shares_vehicle(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.server_pick_shares_vehicle(lp, id)
    }
    fn side_refresh_client_pick(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        partial: f32,
    ) {
        game.server_refresh_client_pick(partial)
    }
    fn side_release_tick_targets(game: &mut Self::Game<'_>) {
        game.server_release_tick_targets()
    }
    #[cfg(any(test, feature = "test-support"))]
    fn side_set_test_forced_hit(game: &mut Self::Game<'_>, hit: Option<Hit>) {
        game.server_set_test_forced_hit(hit)
    }
    fn side_reset_client_item_use(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        game.server_reset_client_item_use()
    }
    fn side_tick_client_item_use(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        game.server_tick_client_item_use()
    }
    fn side_client_display_position(game: &Self::Game<'_>, entity: EntityRef) -> Option<[f64; 3]> {
        game.server_client_display_position(entity)
    }
    fn side_entity_position(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        game.server_entity_position(lp, entity)
    }
    fn side_client_copy_box(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
        position: Vec3,
        vanilla: Aabb,
    ) -> Aabb {
        game.server_client_copy_box(id, position, vanilla)
    }
    fn side_native_entity_read_target(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<Target> {
        game.server_native_entity_read_target(lp, entity)
    }
    fn side_level(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        dimension: &str,
    ) -> Option<LevelRef> {
        game.server_level(lp, dimension)
    }
    fn side_native_current_level(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<LevelRef> {
        game.server_native_current_level(lp)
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
        game.server_move_remote_interaction(id, position, has_path, rotation, packet, snap_old)
    }
    fn side_move_remote_hook(
        game: &mut Self::Game<'_>,
        id: u32,
        position: [f64; 3],
        on_ground: bool,
    ) -> bool {
        game.server_move_remote_hook(id, position, on_ground)
    }
    fn side_has_remote_text_display(game: &Self::Game<'_>, id: i32) -> bool {
        game.server_has_remote_text_display(id)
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

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
