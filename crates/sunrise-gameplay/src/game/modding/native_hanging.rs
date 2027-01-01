//! Turning hanging entities for mods: a painting's or item frame's facing
//! (`entity_set_hanging_direction`) and an item frame's item (`entity_set_item_frame_rotation`).
use super::commands::Target;
use super::frames::item_frame_on_item_changed;
use super::paintings::{hanging_box, hanging_origin};
use mod_api::EntityRef;
use sunrise_core::geometry::{Direction, Vec3};
use sunrise_gameplay_common::game::frames_common::center;
use sunrise_sim::store::occupant::ServerOccupant;

impl crate::game::ServerGame<'_> {
    /// `HangingEntity.setDirection`: the facing, from which the yaw, pitch and bounds follow.
    pub fn entity_set_hanging_direction(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        direction: Direction,
    ) -> bool {
        let pos = match self.native_entity_target(lp, entity) {
            Some(Target::Frame(id)) => {
                let Some(key) = self.riding_wire_key(lp, id) else {
                    return false;
                };
                let Some(frame) = lp.common.lv.bodies.item_frames.get_mut(key) else {
                    return false;
                };
                frame.facing = data_3d(direction);
                let pos = frame.pos;
                let at_center = center(frame);
                let origin = Vec3::new(at_center[0], at_center[1], at_center[2]);
                let [yaw, pitch] = frame.entity_rotation();
                self.edit_server_with_bodies(lp, |edit, bodies| {
                    let at = ServerOccupant::Entity(key);
                    let _ = edit.set_position(at, origin);
                    if let Some((mut actor, _)) = edit.turn_view(key) {
                        actor.set_rotation(yaw, pitch);
                    }
                    item_frame_on_item_changed(edit, bodies, at);
                });
                self.sync_frame_slots(lp, key);
                pos
            }
            Some(Target::Painting(id)) => {
                let Some(facing) = data_2d(direction) else {
                    return false;
                };
                let Some(key) = self.riding_wire_key(lp, id) else {
                    return false;
                };
                let Some(painting) = lp.common.lv.bodies.paintings.get_mut(key) else {
                    return false;
                };
                painting.facing = facing;
                let pos = painting.pos;
                let origin = hanging_origin(pos, painting.step());
                let yaw = f32::from(painting.facing & 3) * 90.0;
                let bounds = hanging_box(painting.bounds());
                let mut edit = self.edit_server(lp);
                let at = ServerOccupant::Entity(key);
                let _ = edit.set_position(at, origin);
                if let Some((mut actor, _)) = edit.turn_view(key) {
                    actor.set_rotation(yaw, 0.0);
                }
                edit.set_bounds(at, 0.0, 0.0, 0.0, bounds);
                drop(edit);
                self.sync_painting_slots(lp, key);
                pos
            }
            _ => return false,
        };
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        true
    }

    /// `ItemFrame.setRotation`: `rotation % 8`, then the comparators reading the frame.
    pub fn entity_set_item_frame_rotation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        rotation: u8,
    ) -> bool {
        let Some(Target::Frame(id)) = self.native_entity_target(lp, entity) else {
            return false;
        };
        let Some(key) = self.riding_wire_key(lp, id) else {
            return false;
        };
        let Some(frame) = lp.common.lv.bodies.item_frames.get_mut(key) else {
            return false;
        };
        frame.rotation = (rotation % 8) as i8;
        let pos = frame.pos;
        self.sync_frame_slots(lp, key);
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        self.frame_output_changed(lp, pos);
        true
    }
}

/// `Direction.get3DDataValue`: down 0, up 1, north 2, south 3, west 4, east 5.
fn data_3d(direction: Direction) -> u8 {
    match direction {
        Direction::Down => 0,
        Direction::Up => 1,
        Direction::North => 2,
        Direction::South => 3,
        Direction::West => 4,
        Direction::East => 5,
    }
}

/// `Direction.get2DDataValue` (south 0, west 1, north 2, east 3), the value a painting keeps;
/// None for up and down.
fn data_2d(direction: Direction) -> Option<u8> {
    match direction {
        Direction::South => Some(0),
        Direction::West => Some(1),
        Direction::North => Some(2),
        Direction::East => Some(3),
        Direction::Down | Direction::Up => None,
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
