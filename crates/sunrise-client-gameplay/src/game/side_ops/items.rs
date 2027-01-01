#[cfg(feature = "client")]
#[allow(unused_variables)]
impl SideOps for crate::game::client_side::ClientState {
    type Game<'g> = crate::game::ClientGame<'g>;

    fn side_redirectable_projectile_tag(&self, kind: &str) -> Option<bool> {
        let remote = self.remote.as_ref()?;
        let tags = remote.registries.tags.get("minecraft:entity_type")?;
        let ids = remote.builtin.get("minecraft:entity_type")?;
        Some(
            tags.get("minecraft:redirectable_projectile")
                .is_some_and(|members| ids.id(kind).is_some_and(|id| members.contains(&id))),
        )
    }
    fn side_hooked_target_pose(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<(Vec3, f64)> {
        if game
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id as u32 == id)
        {
            return lp
                .common
                .pl
                .player
                .as_ref()
                .map(|p| (p.position, f64::from(p.dimensions.height)));
        }
        let key = game.client.replicas.key_by_wire_i32(id as i32)?;
        let view = game.client.replica_store.view();
        Some((view.base(key)?.position(), view.bounds(key)?.size().y))
    }
    fn side_command_hook_rotation(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<[f32; 2]> {
        client_fishing_hook_by_id(lp, game, id).map(|hook| [hook.yaw, hook.pitch])
    }
    fn side_fishing_hook_on_ground(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<bool> {
        client_fishing_hook_by_id(lp, game, id).map(|hook| hook.ground.on_ground)
    }

    fn side_emit_consume(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        consumable: &ItemConsumable,
        stack: &ItemStack,
        count: i32,
    ) {
        {
            game.client_emit_consume(lp, consumable, stack, count);
        }
    }
    fn side_move_bobber_response(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        id: u32,
        position: Vec3,
        ground: &mut sunrise_world::ground_support::GroundState,
        wanted: Vec3,
        moved: Vec3,
        velocity: &mut Vec3,
    ) {
        {
            game.client_move_bobber_response(lp, id, position, ground, wanted, moved, velocity);
        }
    }
    fn side_consume_held_slot(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        amount: u32,
    ) {
        {
            game.client_consume_held_slot(lp, amount);
        }
    }
    fn side_on_start_using_item(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        stack: &ItemStack,
    ) {
        {
            game.client_on_start_using_item(stack);
        }
    }
    fn side_apply_use_cooldown(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        stack: &ItemStack,
    ) {
        {
            game.client_apply_use_cooldown(lp, stack);
        }
    }
    fn side_item_pick(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> Option<Hit> {
        game.client_item_pick(lp)
    }
    fn side_bucket_liquid_user_entity_id(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<u32> {
        game.client_bucket_liquid_user_entity_id(lp)
    }
    fn side_in_rain(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        at: Vec3,
        top: f64,
    ) -> bool {
        game.client_in_rain(lp, at, top)
    }
    fn side_projectile_player_uuid(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
    ) -> Option<u128> {
        game.client_projectile_player_uuid()
    }
    fn side_acting_player_ref(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<mod_api::PlayerRef> {
        game.client_acting_player_ref()
    }
    fn side_destroy_progress_player_ref(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<mod_api::PlayerRef> {
        game.client_acting_player_ref()
    }
    fn side_current_level_ref(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<mod_api::LevelRef> {
        game.client_current_level_ref()
    }
}

#[cfg(feature = "client")]
fn client_fishing_hook_by_id<'a>(
    lp: &'a crate::game::ClientTurn,
    game: &crate::game::ClientGame<'_>,
    id: u32,
) -> Option<&'a sunrise_gameplay_common::game::fishing_common::Hook> {
    let owner = game.client_own_profile_uuid()?;
    let (key, hook) = game.common.own_hook(&lp.common, owner)?;
    (game.client.replica_store.view().base(key)?.id.get() == id).then_some(hook)
}
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Hit;
use sunrise_gameplay_common::game::item_use_common::ItemConsumable;
use sunrise_gameplay_common::game::side_ops::items::SideOps;
use sunrise_items::items::ItemStack;
