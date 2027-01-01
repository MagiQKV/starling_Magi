use crate::game::commands_common::Target;
use mod_api::EntityRef;
use sunrise_core::{
    geometry::{Aabb, Axis, Vec3},
    position::BlockPos,
};
use sunrise_sim::store::base::BaseFlags;

/// `Entity.calculateViewVector` for a look turned `pitch_offset` degrees down: the unit
/// vector along `yaw` and `pitch + pitch_offset`.
pub fn turned_view_vector(yaw: f32, pitch: f32, pitch_offset: f32) -> [f64; 3] {
    let v = sunrise_world::view_direction::view_vector(pitch + pitch_offset, yaw);
    [v.x, v.y, v.z]
}

/// `Entity.getOnPos()`: the supporting block when there is one, else the block `1.0E-5F`
/// under the feet at `position`.
pub fn on_block_position(support: Option<BlockPos>, position: Vec3) -> [i32; 3] {
    match support {
        Some(p) => [p.x, p.y, p.z],
        None => [
            position.x.floor() as i32,
            (position.y - f64::from(1.0e-5_f32)).floor() as i32,
            position.z.floor() as i32,
        ],
    }
}

pub fn corners(b: Aabb) -> [[f64; 3]; 2] {
    let axes = [Axis::X, Axis::Y, Axis::Z];
    [axes.map(|a| b.min(a)), axes.map(|a| b.max(a))]
}

pub trait NativeEntityMotionValuesGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// The connection of the guest a target names: the acting guest for the player in place.
    fn native_target_conn(
        &self,
        _lp: &crate::game::Turn<Self::TurnSide>,
        t: Target,
    ) -> Option<u32> {
        match t {
            Target::Player => crate::game::Side::actor_conn(self.side_state()),
            Target::Guest(conn) => Some(conn),
            _ => None,
        }
    }

    /// The server's copy of the player a target names.
    fn native_target_guest<'a>(
        &'a self,
        lp: &crate::game::Turn<Self::TurnSide>,
        t: Target,
    ) -> Option<&'a sunrise_sim::lan::guest::Guest>
    where
        '__sg: 'a,
    {
        self.command_guest(self.native_target_conn(lp, t)?)
    }

    /// Whether the entity stands on a block (`Entity.onGround`). API 379.
    fn entity_on_ground(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<bool> {
        let t = self.native_entity_read_target(lp, entity)?;
        if t == Target::Player
            && let Some(p) = lp.common.pl.player.as_ref()
        {
            return Some(p.ground.on_ground);
        }
        if let Some(g) = self
            .native_target_conn(lp, t)
            .and_then(|conn| self.command_guest_read(lp, conn))
        {
            return Some(g.body.body.on_ground());
        }
        if let Target::Hook(id) = t
            && let Some(on_ground) = self.side_fishing_hook_on_ground(lp, id)
        {
            return Some(on_ground);
        }
        Some(
            self.side_entity_key(lp, entity)
                .and_then(|key| self.side_entity_base(lp, key))
                .is_some_and(|base| base.flags.contains(BaseFlags::ON_GROUND)),
        )
    }

    /// The unit vector that points up out of the entity's head
    /// (`Entity.getUpVector`): its view vector turned a quarter of a turn
    /// toward the zenith.
    fn entity_up_vector(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let [yaw, pitch] = self.entity_rotation(lp, entity)?;
        Some(turned_view_vector(yaw, pitch, -90.0))
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeEntityMotionValuesGameExt1<'__sg> for G {}

use crate::game::side_ops::items::ItemsSideGameExt as _;

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

use crate::game::commands_common::CommandsCommonGameExt2 as _;

use crate::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use crate::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
