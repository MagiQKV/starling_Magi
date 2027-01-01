#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_redirectable_projectile_tag(&self, kind: &str) -> Option<bool> {
        None
    }
    fn side_hooked_target_pose(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<(Vec3, f64)> {
        let lv = &lp.common.lv;
        let key = mod_api::EntityId::new(id).and_then(|e| lv.store.by_id(e)?.entity_key())?;
        let at = lv.store.base(key)?.position();
        Some((at, lv.store.bounds(key)?.size().y))
    }
    fn side_command_hook_rotation(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<[f32; 2]> {
        game.fishing_hook_by_id(lp, id)
            .map(|(_, hook, _)| [hook.yaw, hook.pitch])
    }
    fn side_fishing_hook_on_ground(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<bool> {
        game.fishing_hook_by_id(lp, id)
            .map(|(_, hook, _)| hook.ground.on_ground)
    }

    fn side_emit_consume(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        consumable: &ItemConsumable,
        stack: &ItemStack,
        count: i32,
    ) {
        {
            game.server_emit_consume(lp, consumable, stack, count);
        }
    }
    fn side_move_bobber_response(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        id: u32,
        position: Vec3,
        ground: &mut sunrise_world::ground_support::GroundState,
        wanted: Vec3,
        moved: Vec3,
        velocity: &mut Vec3,
    ) {
        {
            game.server_move_bobber_response(lp, id, position, ground, wanted, moved, velocity);
        }
    }
    fn side_consume_held_slot(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        amount: u32,
    ) {
        {
            game.server_consume_held_slot(lp, amount);
        }
    }
    fn side_on_start_using_item(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        stack: &ItemStack,
    ) {
        {
            game.server_on_start_using_item(lp, stack);
        }
    }
    fn side_apply_use_cooldown(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        stack: &ItemStack,
    ) {
        {
            game.server_apply_use_cooldown(lp, stack);
        }
    }
    fn side_item_pick(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<Hit> {
        game.server_item_pick(lp)
    }
    fn side_bucket_liquid_user_entity_id(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<u32> {
        game.server_bucket_liquid_user_entity_id(lp)
    }
    fn side_in_rain(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        at: Vec3,
        top: f64,
    ) -> bool {
        game.server_in_rain(lp, at, top)
    }
    fn side_projectile_player_uuid(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) -> Option<u128> {
        game.server_projectile_player_uuid(lp)
    }
    fn side_acting_player_ref(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<mod_api::PlayerRef> {
        game.server_acting_player_ref(lp)
    }
    fn side_destroy_progress_player_ref(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<mod_api::PlayerRef> {
        game.native_acting_player(lp)
    }
    fn side_current_level_ref(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<mod_api::LevelRef> {
        game.server_current_level_ref(lp)
    }
}
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Hit;
use sunrise_gameplay_common::game::item_use_common::ItemConsumable;
use sunrise_gameplay_common::game::side_ops::items::SideOps;
use sunrise_items::items::ItemStack;
