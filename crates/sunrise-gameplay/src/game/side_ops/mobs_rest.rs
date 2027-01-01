#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_cart_rail_direction(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        cart: Option<u32>,
        state: BlockStateId,
        pos: BlockPos,
        text: &str,
        vanilla: minecarts::Shape,
    ) -> minecarts::Shape {
        game.server_cart_rail_direction(lp, cart, state, pos, text, vanilla)
    }
    fn side_remote_general_type_slot(&self, id: u32) -> Option<usize> {
        None
    }
    fn side_move_guest_entity_id(&self, conn: u32) -> Option<u32> {
        self.lan
            .as_ref()?
            .hub
            .guest(conn)
            .map(|g| g.entity_id as u32)
    }
    fn side_boat_client_controlled(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.server_acting_vehicle_id(lp) == Some(id) || game.ridden_by_guest(lp, id)
    }
    fn side_remote_general_rotation(&self, id: u32) -> Option<[f32; 2]> {
        None
    }

    fn side_general_passenger_position(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        vehicle: u32,
        rider: u32,
    ) -> Option<Vec3> {
        game.server_general_passenger_position(lp, vehicle, rider)
    }
    fn side_play_player_bound_sound(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        event: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        except_actor: bool,
    ) {
        {
            game.server_play_player_bound_sound(lp, event, source, volume, pitch, except_actor);
        }
    }
    fn side_player_equipped(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        slot: &str,
        new: Option<&ItemStack>,
    ) {
        {
            game.server_player_equipped(lp, slot, new);
        }
    }
    fn side_boat_can_simulate_movement(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.server_boat_can_simulate_movement(lp, id)
    }
    fn side_boat_has_room(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        boat: EntityKey,
    ) -> bool {
        game.server_boat_has_room(lp, boat)
    }
    fn side_player_boat_seat(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        boat: EntityKey,
    ) -> Vec3 {
        game.server_player_boat_seat(lp, boat)
    }
    fn side_tick_boat_leash(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        id: u32,
        b: &mut Boat,
        pos: Vec3,
        vel: &mut Vec3,
    ) {
        game.server_tick_boat_leash(lp, id, b, pos, vel);
    }
    fn side_finish_body_restitution(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        entity: (u32, &str),
        feet: Vec3,
        response: BodyRestitution,
    ) -> Vec3 {
        game.server_finish_body_restitution(lp, entity, feet, response)
    }
    fn side_body_step_on(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        entity: (u32, &str),
        footprint: (Vec3, Aabb),
        ground: &GroundState,
        velocity: &mut Vec3,
    ) -> Vec<mod_api::EntityWrite> {
        game.server_body_step_on(lp, entity, footprint, ground, velocity)
    }
    fn side_item_fall_on(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        id: u32,
        on: BlockPos,
        distance: f64,
    ) {
        {
            game.server_item_fall_on(lp, id, on, distance);
        }
    }
    fn side_item_post_move_contacts(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        item: &mut ItemEntity,
        entity: (u32, Vec3, &mut Vec3, &mut f64, &mut i32, u32),
        client: bool,
    ) -> bool {
        game.server_item_post_move_contacts(lp, item, entity, client)
    }
    fn side_hurt_lent_item_entity(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        item: &mut ItemEntity,
        entity: (u32, Vec3),
        amount: f32,
        damage_type: &str,
    ) {
        game.hurt_lent_item_entity(lp, item, entity, amount, damage_type, None, None, None);
    }
    fn side_queue_boat_contact_hurts(
        game: &mut Self::Game<'_>,
        id: u32,
        hurts: Vec<(&'static str, f32)>,
    ) {
        game.queue_vehicle_contact_hurts(Target::Boat(id), hurts);
    }
    fn side_set_boat_fire_ticks(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        key: EntityKey,
        ticks: i32,
    ) {
        game.set_store_fire_ticks(lp, key, ticks);
    }
    fn side_apply_boat_contact_hurts(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.apply_vehicle_contact_hurts(lp, Target::Boat(id))
    }
    fn side_boat_collision_root(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        _id: u32,
        target: Target,
    ) -> Option<u32> {
        game.server_boat_collision_root(lp, target)
    }
    fn side_vehicle_solids(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        mover: Mover,
        solids: &Solids,
        each: &mut dyn FnMut(&Candidate, Option<EntityKey>),
    ) {
        {
            game.server_vehicle_solids(lp, mover, solids, each);
        }
    }
    fn side_resident_dragon_part_index(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<usize> {
        game.server_resident_dragon_part_index(lp, id)
    }
    fn side_entity_in(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        room: Aabb,
    ) -> bool {
        game.server_entity_in(lp, room)
    }
    fn side_pick_knot_fence(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<[i32; 3]> {
        game.server_pick_knot_fence(lp, id)
    }
    fn side_own_passenger_index(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        mob_id: u32,
    ) -> usize {
        game.server_own_passenger_index(lp, mob_id)
    }
    fn side_entity_vehicle(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<u32> {
        game.mob_rides(lp).vehicle(id)
    }
    fn side_first_passenger(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<u32> {
        game.mob_rides(lp).first_passenger(id)
    }
    fn side_game_side_fields<'a>(
        common: &sunrise_gameplay_common::game::CommonTurn,
        _pl: &'a Box<crate::game::server_side::ServerPlayer>,
        game: &'a Self::Game<'_>,
    ) -> sunrise_gameplay_common::game::native_surface::SideMeta<'a> {
        game.server_game_side_meta(common)
    }
}
use sunrise_core::geometry::Aabb;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_gameplay_common::game::collision_source::Mover;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::minecarts;
use sunrise_gameplay_common::game::side_ops::mobs_rest::SideOps;
use sunrise_items::items::ItemStack;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::entity_solids::Candidate;
use sunrise_sim::entity_solids::Solids;
use sunrise_sim::mobs::MobRides as _;
use sunrise_sim::motion::BodyRestitution;
use sunrise_sim::store::key::EntityKey;
use sunrise_world::ground_support::GroundState;
use sunrise_world::registry::BlockStateId;
