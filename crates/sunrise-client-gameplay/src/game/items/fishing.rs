#[cfg(test)]
pub(crate) mod tests {

    /// `FishingHookRenderer.getPlayerHandPos` in first person on HotSpot 25.0.4.1: the camera at
    /// yaw 30 looking straight up, fov 70 on 854 x 480, the right arm mid-swing (0.5). The
    /// offset from the eye, as double bits.
    #[test]
    fn the_rod_hand_stays_on_the_near_plane_looking_straight_up() {
        let mut camera = sunrise_client::camera::Camera::default();
        camera.set_rotation(30.0, -90.0);
        let plane = camera.near_plane(70.0, 854.0, 480.0);
        assert_eq!(
            crate::game::client_side::fishing_client::near_plane_hand(plane, 70.0, 1.0, 0.5)
                .to_array()
                .map(f64::to_bits),
            [
                0xbfdc_771f_22e0_62d8,
                0x3fe5_6f4f_fc00_3d1e,
                0x3fc5_139d_516c_7487,
            ]
        );
    }
    #[test]
    fn removing_one_of_two_remote_hooks_clears_owner_fishing() {
        use crate::game::client_side::replicas::ReplicaRegistry;
        use sunrise_core::LevelKey;
        use sunrise_sim::lan::view_transition::{RoleBinding, ViewEpoch, ViewRole};
        use sunrise_sim::store::key::EntityKey;

        let mut replicas = ReplicaRegistry::new(RoleBinding {
            role: ViewRole::Active,
            epoch: ViewEpoch::new(1),
            level: LevelKey::OVERWORLD,
        });
        let first = EntityKey::from_parts(1, 1);
        let second = EntityKey::from_parts(2, 1);
        let other = EntityKey::from_parts(3, 1);
        replicas.register_remote_hook_owner(first, 7);
        replicas.register_remote_hook_owner(second, 7);
        replicas.register_remote_hook_owner(other, 12);
        assert!(!replicas.hook_owner(first).unwrap().owner_fishing);
        assert!(replicas.hook_owner(second).unwrap().owner_fishing);
        assert!(replicas.hook_owner(other).unwrap().owner_fishing);
        assert!(replicas.clear_remote_hook_owner(first).is_some());
        assert_eq!(replicas.iter_hook_owners().count(), 2);
        assert!(
            !replicas
                .iter_hook_owners()
                .any(|(_, m)| m.owner == 7 && m.owner_fishing)
        );
        assert!(
            replicas
                .iter_hook_owners()
                .any(|(_, m)| m.owner == 12 && m.owner_fishing)
        );
    }
}
