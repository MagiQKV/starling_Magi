#[cfg(feature = "client")]
#[allow(unused_variables)]
impl SideOps for crate::game::client_side::ClientState {
    type Game<'g> = crate::game::ClientGame<'g>;

    fn side_cart_rail_direction(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        cart: Option<u32>,
        state: BlockStateId,
        pos: BlockPos,
        text: &str,
        vanilla: minecarts::Shape,
    ) -> minecarts::Shape {
        game.client_cart_rail_direction(lp, cart, state, pos, text, vanilla)
    }
    fn side_remote_general_type_slot(&self, id: u32) -> Option<usize> {
        self.remote
            .as_ref()?
            .general
            .rows
            .get(&(id as i32))
            .map(|row| row.type_slot)
    }
    fn side_move_guest_entity_id(&self, conn: u32) -> Option<u32> {
        None
    }
    fn side_boat_client_controlled(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.client
            .replicas
            .key_by_wire_i32(id as i32)
            .is_some_and(|k| game.controls_boat(k))
    }
    fn side_remote_general_rotation(&self, id: u32) -> Option<[f32; 2]> {
        let key = self.replicas.key_by_wire_i32(id as i32)?;
        let base = self.replica_store.view().base(key)?;
        Some([base.yaw, base.pitch])
    }

    fn side_general_passenger_position(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        vehicle: u32,
        rider: u32,
    ) -> Option<Vec3> {
        game.client_general_passenger_position(lp, vehicle, rider)
    }
    fn side_play_player_bound_sound(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        event: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        except_actor: bool,
    ) {
        {
            game.client_play_player_bound_sound(lp, event, source, volume, pitch, except_actor);
        }
    }
    fn side_player_equipped(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        slot: &str,
        new: Option<&ItemStack>,
    ) {
        {
            game.client_player_equipped(slot, new);
        }
    }
    fn side_boat_can_simulate_movement(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.client_boat_can_simulate_movement(lp, id)
    }
    fn side_boat_has_room(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        boat: EntityKey,
    ) -> bool {
        game.client_boat_has_room(lp, boat)
    }
    fn side_player_boat_seat(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        boat: EntityKey,
    ) -> Vec3 {
        game.client_player_boat_seat(lp, boat)
    }
    fn side_tick_boat_leash(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        id: u32,
        b: &mut Boat,
        pos: Vec3,
        vel: &mut Vec3,
    ) {
        {
            game.client_tick_boat_leash(b);
        }
    }
    fn side_finish_body_restitution(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        entity: (u32, &str),
        feet: Vec3,
        response: BodyRestitution,
    ) -> Vec3 {
        game.client_finish_body_restitution(entity, feet, response)
    }
    fn side_body_step_on(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        entity: (u32, &str),
        footprint: (Vec3, Aabb),
        ground: &GroundState,
        velocity: &mut Vec3,
    ) -> Vec<mod_api::EntityWrite> {
        game.client_body_step_on(lp, entity, footprint, ground, velocity)
    }
    fn side_item_fall_on(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        id: u32,
        on: BlockPos,
        distance: f64,
    ) {
        {
            game.client_item_fall_on(id, on, distance);
        }
    }
    fn side_item_post_move_contacts(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        item: &mut ItemEntity,
        entity: (u32, Vec3, &mut Vec3, &mut f64, &mut i32, u32),
        client: bool,
    ) -> bool {
        game.client_item_post_move_contacts(lp, item, entity, client)
    }
    fn side_hurt_lent_item_entity(
        _lp: &mut crate::game::ClientTurn,
        _game: &mut Self::Game<'_>,
        _item: &mut ItemEntity,
        _entity: (u32, Vec3),
        _amount: f32,
        _damage_type: &str,
    ) {
    }
    fn side_queue_boat_contact_hurts(
        _game: &mut Self::Game<'_>,
        _id: u32,
        _hurts: Vec<(&'static str, f32)>,
    ) {
    }
    fn side_set_boat_fire_ticks(
        _lp: &mut crate::game::ClientTurn,
        _game: &mut Self::Game<'_>,
        _key: EntityKey,
        _ticks: i32,
    ) {
    }
    fn side_apply_boat_contact_hurts(
        _lp: &mut crate::game::ClientTurn,
        _game: &mut Self::Game<'_>,
        _id: u32,
    ) -> bool {
        false
    }
    fn side_boat_collision_root(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
        target: Target,
    ) -> Option<u32> {
        game.client_boat_collision_root(id, target)
    }
    fn side_vehicle_solids(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        mover: Mover,
        solids: &Solids,
        each: &mut dyn FnMut(&Candidate, Option<EntityKey>),
    ) {
        {
            game.client_vehicle_solids(lp, mover, solids, each);
        }
    }
    fn side_resident_dragon_part_index(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<usize> {
        game.client_resident_dragon_part_index(lp, id)
    }
    fn side_entity_in(lp: &crate::game::ClientTurn, game: &Self::Game<'_>, room: Aabb) -> bool {
        game.client_entity_in(lp, room)
    }
    fn side_pick_knot_fence(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<[i32; 3]> {
        game.client_pick_knot_fence(id)
    }
    fn side_own_passenger_index(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        mob_id: u32,
    ) -> usize {
        game.client_own_passenger_index(mob_id)
    }
    fn side_entity_vehicle(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<u32> {
        game.mob_rides().vehicle(id)
    }
    fn side_first_passenger(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<u32> {
        game.mob_rides().first_passenger(id)
    }
    fn side_game_side_fields<'a>(
        common: &sunrise_gameplay_common::game::CommonTurn,
        pl: &'a crate::game::ClientPlayer,
        game: &'a Self::Game<'_>,
    ) -> sunrise_gameplay_common::game::native_surface::SideMeta<'a> {
        game.client_side_meta(common, pl)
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
