use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;
use sunrise_core::geometry::Vec3;

pub trait GameHooks<'g>: crate::game::SideGame<'g> {
    /// `Entity.positionRider` as the vehicle type's entity part answers it. Both sides.
    fn native_rider_position(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        call: mod_api::__private::RiderPositionCall<'_>,
        kind: &str,
    ) {
        crate::game::native_hooks::fire::FireHooks::fire_rider_position(self, lp, call, kind);
    }

    /// Ask a mod-declared vehicle type where to place this rider, or leave the default in force.
    fn rider_position_override(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        slot: usize,
        vehicle: u32,
        passenger: u32,
    ) -> Option<Vec3> {
        let kind = crate::game::general::general_type_catalog().key(slot);
        if !mod_api::__private::entity_part_hooked(
            mod_api::HookId::RiderPosition,
            "rider_position",
            kind,
        ) {
            return None;
        }
        let vehicle = self.side_mint_entity(lp, vehicle)?;
        let passenger = self.side_mint_entity(lp, passenger)?;
        let mut position = None;
        self.native_rider_position(
            lp,
            mod_api::__private::RiderPositionCall {
                vehicle,
                passenger,
                position: &mut position,
            },
            kind,
        );
        let [x, y, z] = position?;
        if ![x, y, z].iter().all(|c| c.is_finite()) {
            log::warn!("rider_position on {kind} answered a position that is not finite");
            return None;
        }
        Some(Vec3::new(x, y, z))
    }
}

impl<'g, G: crate::game::SideGame<'g>> GameHooks<'g> for G {}
