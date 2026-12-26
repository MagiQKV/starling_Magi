use sunrise_core::geometry::Vec3;

pub trait GameHooks<'g>: crate::game::SideGame<'g> {
    /// `Entity.positionRider` as the vehicle type's entity part answers it. Both sides.
    fn native_rider_position(&self, call: mod_api::__private::RiderPositionCall<'_>, kind: &str) {
        crate::game::native_hooks::fire::FireHooks::fire_rider_position(self, call, kind);
    }

    /// Ask a mod-declared vehicle type where to place this rider, or leave the default in force.
    fn rider_position_override(&self, slot: usize, vehicle: u32, passenger: u32) -> Option<Vec3> {
        let epoch = self.common().native_lifecycle.epoch()?;
        let kind = crate::game::general::general_type_catalog().key(slot);
        if !mod_api::__private::entity_part_hooked(
            mod_api::HookId::RiderPosition,
            "rider_position",
            kind,
        ) {
            return None;
        }
        let mut position = None;
        self.native_rider_position(
            mod_api::__private::RiderPositionCall {
                vehicle: mod_api::EntityRef::new(epoch, vehicle),
                passenger: mod_api::EntityRef::new(epoch, passenger),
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
