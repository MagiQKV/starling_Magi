//! The pushes of `LivingEntity.pushEntities`: the stack a mob rides.
use super::MobWorld;

/// `Entity.getRootVehicle` of `id`: the bottom of its stack of vehicles
/// (itself when it rides nothing).
pub(super) fn root_vehicle(w: &MobWorld, id: u32) -> u32 {
    let mut root = id;
    // A stack of riders is short; the bound only guards a broken loop.
    for _ in 0..16 {
        let Some(v) = w.rides.vehicle(root) else {
            break;
        };
        root = v;
    }
    root
}
