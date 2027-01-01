use crate::game::{Hit, commands_common::Target, remote::movement::MovePacket};
use mod_api::{EntityRef, LevelRef, PlayerAbilities, PlayerRef};
use sunrise_command::args::GameMode;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_items::items::ItemStack;
use sunrise_sim::{lan::guest::Guest, motion::PlayerMotion, store::key::EntityKey};
use sunrise_world::stepped_interpolation::PosRot;

pub trait PlayerSideGameExt<'__sg>: crate::game::SideGame<'__sg> {
    #[inline(always)]
    fn side_filtered_command_player_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        uuid: [i32; 4],
    ) -> Option<Target> {
        <Self::State as SideOps>::side_filtered_command_player_target(lp, self, uuid)
    }

    // Hands, inventory & equipment (6).
    #[inline(always)]
    fn side_wear_glider(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, points: u32) {
        <Self::State as SideOps>::side_wear_glider(lp, self, points)
    }
    #[inline(always)]
    fn side_on_inventory_item_added(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        stack: &ItemStack,
    ) {
        <Self::State as SideOps>::side_on_inventory_item_added(lp, self, stack)
    }
    #[inline(always)]
    fn side_reset_attack_strength(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        <Self::State as SideOps>::side_reset_attack_strength(lp, self)
    }
    #[inline(always)]
    fn side_main_hand_attack_speed(&self, lp: &crate::game::Turn<Self::TurnSide>) -> f64 {
        <Self::State as SideOps>::side_main_hand_attack_speed(lp, self)
    }
    #[inline(always)]
    fn side_known_player_movement(&self, lp: &crate::game::Turn<Self::TurnSide>) -> Vec3 {
        <Self::State as SideOps>::side_known_player_movement(lp, self)
    }
    #[inline(always)]
    fn side_apply_equipment(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        <Self::State as SideOps>::side_apply_equipment(lp, self)
    }
    #[inline(always)]
    fn recipe_book<'a>(
        &'a self,
        lp: &'a crate::game::Turn<Self::TurnSide>,
    ) -> &'a sunrise_sim::recipe_book::Settings {
        <Self::State as SideOps>::side_recipe_book(lp, self)
    }
    #[inline(always)]
    fn recipe_book_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::Turn<Self::TurnSide>,
    ) -> &'a mut sunrise_sim::recipe_book::Settings {
        <Self::State as SideOps>::side_recipe_book_mut(lp, self)
    }

    // Game mode & abilities (4).
    #[inline(always)]
    fn side_may_build(&self, lp: &crate::game::Turn<Self::TurnSide>) -> bool {
        <Self::State as SideOps>::side_may_build(lp, self)
    }
    #[inline(always)]
    fn side_instabuild(&self, lp: &crate::game::Turn<Self::TurnSide>) -> bool {
        <Self::State as SideOps>::side_instabuild(lp, self)
    }
    #[inline(always)]
    fn side_player_info_game_mode(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
    ) -> Option<GameMode> {
        <Self::State as SideOps>::side_player_info_game_mode(lp, self)
    }
    #[inline(always)]
    fn side_player_abilities(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<PlayerAbilities> {
        <Self::State as SideOps>::side_player_abilities(lp, self, player)
    }

    // Player identity & residency (6).
    #[inline(always)]
    fn side_own_entity_id(&self, lp: &crate::game::Turn<Self::TurnSide>) -> i32 {
        <Self::State as SideOps>::side_own_entity_id(lp, self)
    }
    /// The wire id of the vehicle this side's player rides directly: the acting player's on a server, the local one's on a client.
    #[inline(always)]
    fn side_player_vehicle(&self, lp: &crate::game::Turn<Self::TurnSide>) -> Option<u32> {
        <Self::State as SideOps>::side_player_vehicle(lp, self)
    }
    /// The wire id of the vehicle the guest `conn` rides directly; a client has no guests.
    #[inline(always)]
    fn side_guest_vehicle(&self, lp: &crate::game::Turn<Self::TurnSide>, conn: u32) -> Option<u32> {
        <Self::State as SideOps>::side_guest_vehicle(lp, self, conn)
    }
    #[inline(always)]
    fn side_own_profile_uuid(&self, lp: &crate::game::Turn<Self::TurnSide>) -> Option<u128> {
        <Self::State as SideOps>::side_own_profile_uuid(lp, self)
    }
    #[inline(always)]
    fn side_own_profile_name(&self, lp: &crate::game::Turn<Self::TurnSide>) -> String {
        <Self::State as SideOps>::side_own_profile_name(lp, self)
    }
    #[inline(always)]
    fn side_local_player(&self) -> Option<PlayerRef> {
        <Self::State as SideOps>::side_local_player(self)
    }
    #[inline(always)]
    fn side_remove_local_player_body(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        <Self::State as SideOps>::side_remove_local_player_body(lp, self)
    }

    // Aim, raycast & targeting (16; includes 1 #[cfg(test)]).
    #[inline(always)]
    fn side_aim(&self, lp: &crate::game::Turn<Self::TurnSide>) -> Option<([f64; 3], [f64; 3])> {
        <Self::State as SideOps>::side_aim(lp, self)
    }
    #[inline(always)]
    fn side_pick(&self, lp: &mut crate::game::Turn<Self::TurnSide>) -> Option<Hit> {
        <Self::State as SideOps>::side_pick(lp, self)
    }
    #[inline(always)]
    fn side_pick_unfiltered(&self, lp: &crate::game::Turn<Self::TurnSide>) -> Option<Hit> {
        <Self::State as SideOps>::side_pick_unfiltered(lp, self)
    }
    #[inline(always)]
    fn side_mob_hit(
        &self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        <Self::State as SideOps>::side_mob_hit(lp, self)
    }
    #[inline(always)]
    fn side_block_distance(&self, lp: &mut crate::game::Turn<Self::TurnSide>) -> Option<f64> {
        <Self::State as SideOps>::side_block_distance(lp, self)
    }
    #[inline(always)]
    fn side_frame_hit(
        &self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
    ) -> Option<(EntityKey, f64)> {
        <Self::State as SideOps>::side_frame_hit(lp, self)
    }
    #[inline(always)]
    fn side_boat_hit(
        &self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
    ) -> Option<(EntityKey, f64)> {
        <Self::State as SideOps>::side_boat_hit(lp, self)
    }
    #[inline(always)]
    fn side_cart_hit(
        &self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
    ) -> Option<(EntityKey, f64)> {
        <Self::State as SideOps>::side_cart_hit(lp, self)
    }
    #[inline(always)]
    fn side_armor_stand_hit(
        &self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        <Self::State as SideOps>::side_armor_stand_hit(lp, self)
    }
    #[inline(always)]
    fn side_painting_hit(
        &self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
    ) -> Option<(EntityKey, f64)> {
        <Self::State as SideOps>::side_painting_hit(lp, self)
    }
    #[inline(always)]
    fn side_dragon_hit(&self, lp: &mut crate::game::Turn<Self::TurnSide>) -> Option<(u32, f64)> {
        <Self::State as SideOps>::side_dragon_hit(lp, self)
    }
    #[inline(always)]
    fn side_uses_stored_pick(&self) -> bool {
        <Self::State as SideOps>::side_uses_stored_pick(self)
    }
    #[inline(always)]
    fn side_pick_shares_vehicle(&self, lp: &crate::game::Turn<Self::TurnSide>, id: u32) -> bool {
        <Self::State as SideOps>::side_pick_shares_vehicle(lp, self, id)
    }
    #[inline(always)]
    fn side_refresh_client_pick(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        partial: f32,
    ) {
        <Self::State as SideOps>::side_refresh_client_pick(lp, self, partial)
    }
    #[allow(dead_code)]
    #[inline(always)]
    fn side_release_tick_targets(&mut self) {
        <Self::State as SideOps>::side_release_tick_targets(self)
    }
    #[cfg(any(test, feature = "test-support"))]
    #[inline(always)]
    fn side_set_test_forced_hit(&mut self, hit: Option<Hit>) {
        <Self::State as SideOps>::side_set_test_forced_hit(self, hit)
    }

    // Client item-use hooks from common remote handlers (2).
    #[inline(always)]
    fn side_reset_client_item_use(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        <Self::State as SideOps>::side_reset_client_item_use(lp, self)
    }
    #[inline(always)]
    fn side_tick_client_item_use(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        <Self::State as SideOps>::side_tick_client_item_use(lp, self)
    }

    // Dual-role entity & level lookups (6).
    #[inline(always)]
    fn side_client_display_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        <Self::State as SideOps>::side_client_display_position(self, entity)
    }
    #[inline(always)]
    fn side_entity_position(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        <Self::State as SideOps>::side_entity_position(lp, self, entity)
    }
    #[inline(always)]
    fn side_client_copy_box(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
        position: Vec3,
        vanilla: Aabb,
    ) -> Aabb {
        <Self::State as SideOps>::side_client_copy_box(lp, self, id, position, vanilla)
    }
    #[inline(always)]
    fn side_native_entity_read_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<Target> {
        <Self::State as SideOps>::side_native_entity_read_target(lp, self, entity)
    }
    #[inline(always)]
    fn side_level(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        dimension: &str,
    ) -> Option<LevelRef> {
        <Self::State as SideOps>::side_level(lp, self, dimension)
    }
    #[inline(always)]
    fn side_native_current_level(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
    ) -> Option<LevelRef> {
        <Self::State as SideOps>::side_native_current_level(lp, self)
    }

    // Client-only entity motion helpers called by common remote/motion.rs (3).
    #[inline(always)]
    fn side_move_remote_interaction(
        &mut self,
        id: i32,
        position: [f64; 3],
        has_path: bool,
        rotation: Option<(f32, f32)>,
        packet: MovePacket,
        snap_old: Option<PosRot>,
    ) -> bool {
        <Self::State as SideOps>::side_move_remote_interaction(
            self, id, position, has_path, rotation, packet, snap_old,
        )
    }
    #[inline(always)]
    fn side_move_remote_hook(&mut self, id: u32, position: [f64; 3], on_ground: bool) -> bool {
        <Self::State as SideOps>::side_move_remote_hook(self, id, position, on_ground)
    }
    #[inline(always)]
    fn side_has_remote_text_display(&self, id: i32) -> bool {
        <Self::State as SideOps>::side_has_remote_text_display(self, id)
    }
}
impl<'__sg, T: crate::game::SideGame<'__sg>> PlayerSideGameExt<'__sg> for T {}

// Generated by Shape G codemod from side_* role dispatchers.
pub trait SideOps: Sized + crate::game::HasTurn {
    type Game<'g>;

    fn side_command_guest(&self, conn: u32) -> Option<&Guest>;
    fn side_command_guest_view<'a>(
        &'a self,
        lp: &'a crate::game::Turn<Self::TurnSide>,
        conn: u32,
    ) -> Option<sunrise_sim::lan::GuestRead<'a>>;
    fn side_command_guest_motion(&self, conn: u32) -> Option<&PlayerMotion>;
    fn side_command_guest_tick_count(&self, conn: u32) -> Option<i32>;
    fn side_other_entity_kind<'__side_g>(
        &self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        id: u32,
    ) -> Option<&'__side_g str>;
    fn side_other_entity_rotation(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
    ) -> Option<[f32; 2]>;
    fn side_filtered_command_player_target(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        uuid: [i32; 4],
    ) -> Option<Target>;
    fn side_remote_player_name(&self, id: u32) -> Option<&str>;

    fn side_wear_glider(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        points: u32,
    );
    fn side_on_inventory_item_added(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        stack: &ItemStack,
    );
    fn side_reset_attack_strength(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
    );
    fn side_main_hand_attack_speed(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> f64;
    fn side_known_player_movement(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Vec3;
    fn side_apply_equipment(lp: &mut crate::game::Turn<Self::TurnSide>, game: &mut Self::Game<'_>);
    fn side_recipe_book<'a>(
        lp: &'a crate::game::Turn<Self::TurnSide>,
        game: &'a Self::Game<'_>,
    ) -> &'a sunrise_sim::recipe_book::Settings;
    fn side_recipe_book_mut<'a>(
        lp: &'a mut crate::game::Turn<Self::TurnSide>,
        game: &'a mut Self::Game<'_>,
    ) -> &'a mut sunrise_sim::recipe_book::Settings;
    fn side_may_build(lp: &crate::game::Turn<Self::TurnSide>, game: &Self::Game<'_>) -> bool;
    fn side_instabuild(lp: &crate::game::Turn<Self::TurnSide>, game: &Self::Game<'_>) -> bool;
    fn side_player_info_game_mode(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<GameMode>;
    fn side_player_abilities(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerAbilities>;
    fn side_own_entity_id(lp: &crate::game::Turn<Self::TurnSide>, game: &Self::Game<'_>) -> i32;
    fn side_player_vehicle(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<u32>;
    fn side_guest_vehicle(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        conn: u32,
    ) -> Option<u32>;
    fn side_own_profile_uuid(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<u128>;
    fn side_own_profile_name(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> String;
    fn side_local_player(game: &Self::Game<'_>) -> Option<PlayerRef>;
    fn side_remove_local_player_body(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
    );
    fn side_aim(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<([f64; 3], [f64; 3])>;
    fn side_pick(lp: &mut crate::game::Turn<Self::TurnSide>, game: &Self::Game<'_>) -> Option<Hit>;
    fn side_pick_unfiltered(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<Hit>;
    fn side_mob_hit(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64, [f64; 3])>;
    fn side_block_distance(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<f64>;
    fn side_frame_hit(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)>;
    fn side_boat_hit(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)>;
    fn side_cart_hit(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)>;
    fn side_armor_stand_hit(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64, [f64; 3])>;
    fn side_painting_hit(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<(EntityKey, f64)>;
    fn side_dragon_hit(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<(u32, f64)>;
    fn side_uses_stored_pick(game: &Self::Game<'_>) -> bool;
    fn side_pick_shares_vehicle(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool;
    fn side_refresh_client_pick(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        partial: f32,
    );
    fn side_release_tick_targets(game: &mut Self::Game<'_>);
    // A default body: this crate can have the feature on while the side crate that implements it does not.
    #[cfg(any(test, feature = "test-support"))]
    fn side_set_test_forced_hit(game: &mut Self::Game<'_>, hit: Option<Hit>) {
        let _ = (game, hit);
    }
    fn side_reset_client_item_use(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
    );
    fn side_tick_client_item_use(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
    );
    fn side_client_display_position(game: &Self::Game<'_>, entity: EntityRef) -> Option<[f64; 3]>;
    fn side_entity_position(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<[f64; 3]>;
    fn side_client_copy_box(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        id: u32,
        position: Vec3,
        vanilla: Aabb,
    ) -> Aabb;
    fn side_native_entity_read_target(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<Target>;
    fn side_level(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        dimension: &str,
    ) -> Option<LevelRef>;
    fn side_native_current_level(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<LevelRef>;
    fn side_move_remote_interaction(
        game: &mut Self::Game<'_>,
        id: i32,
        position: [f64; 3],
        has_path: bool,
        rotation: Option<(f32, f32)>,
        packet: MovePacket,
        snap_old: Option<PosRot>,
    ) -> bool;
    fn side_move_remote_hook(
        game: &mut Self::Game<'_>,
        id: u32,
        position: [f64; 3],
        on_ground: bool,
    ) -> bool;
    fn side_has_remote_text_display(game: &Self::Game<'_>, id: i32) -> bool;
}
