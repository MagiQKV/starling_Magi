#[cfg(any(test, feature = "test-support"))]
pub mod tests {

    use crate::game::client_side::remote_client::general::RemoteGeneral;

    #[cfg(test)]
    use crate::game::client_side::remote_client::general::tick_remote_general;

    use indexmap::IndexMap;

    #[cfg(test)]
    use crate::game::client_side::replicas::{LivePose, ReplicaRegistry, ReplicaSerials};

    #[cfg(test)]
    use mod_api::EntityId;

    #[cfg(test)]
    use sunrise_core::{LevelKey, geometry::Vec3};

    #[cfg(test)]
    use sunrise_world::{linear_interpolation::LinearInterpolation, stepped_interpolation::PosRot};

    #[cfg(test)]
    use sunrise_sim::{
        lan::view_transition::{RoleBinding, ViewEpoch, ViewRole},
        store::key::EntityKey,
    };

    #[cfg(test)]
    #[test]
    fn a_move_is_reached_in_three_ticks_and_each_tick_keeps_the_one_before() {
        let row = RemoteGeneral::new(
            0,
            1,
            [0.0, 70.0, 0.0],
            [0.0, 0.0],
            mod_api::EntityRenderAttachments::default(),
        );
        let mut rows = IndexMap::from([(5, row)]);
        let mut serials = ReplicaSerials::default();
        let mut replicas = ReplicaRegistry::new(RoleBinding {
            role: ViewRole::Active,
            epoch: ViewEpoch::new(1),
            level: LevelKey::OVERWORLD,
        });
        let key = EntityKey::from_parts(0, 1);
        replicas.attach(&mut serials, EntityId::from_wire(5).unwrap(), key);
        let mut pose = LivePose::new(Vec3::new(0.0, 70.0, 0.0), 0.0, 0.0);
        let mut linear = LinearInterpolation::default();
        linear.interpolate_to(
            PosRot {
                position: [0.0, 70.0, 0.0],
                yaw: 0.0,
                pitch: 0.0,
            },
            Some([3.0, 70.0, 0.0]),
            Some((90.0, 30.0)),
        );
        pose.linear = Some(linear);
        replicas.set_live_pose(key, pose);
        let mut seen = Vec::new();
        for _ in 0..4 {
            tick_remote_general(&mut rows, &mut replicas);
            let r = &rows[&5];
            seen.push((r.previous[0], r.position[0], r.rotation, r.age));
        }
        assert_eq!(seen[0], (0.0, 1.0, [30.0, 10.0], 1));
        assert_eq!(seen[1], (1.0, 2.0, [60.0, 20.0], 2));
        assert_eq!(seen[2], (2.0, 3.0, [90.0, 30.0], 3));
        // Reached: it stays, and only ages.
        assert_eq!(seen[3], (3.0, 3.0, [90.0, 30.0], 4));
    }
    /// The ids of the rows present on the window.
    pub fn row_ids(game: &crate::game::ClientGame<'_>) -> Vec<i32> {
        let mut ids: Vec<i32> = game
            .client
            .remote
            .as_ref()
            .unwrap()
            .general
            .rows
            .keys()
            .copied()
            .collect();
        ids.sort_unstable();
        ids
    }
    pub fn rows(game: &crate::game::ClientGame<'_>) -> IndexMap<i32, RemoteGeneral> {
        game.client.remote.as_ref().unwrap().general.rows.clone()
    }
}
