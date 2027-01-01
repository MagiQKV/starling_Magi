//! Client adapter for `Entity.xo`, `yo`, `zo`, `yRotO`, `xRotO`, and `Entity.isAlive`.
use crate::game::ClientGame;
use mod_api::EntityRef;
use sunrise_gameplay_common::game::commands_common::{CommandsCommonGameExt2 as _, Target};
use sunrise_gameplay_common::game::native_entity_previous_common::{
    NativeEntityPreviousCommonGameExt as _, Old,
};
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_sim::store::key::EntityKey;

impl ClientGame<'_> {
    fn native_entity_read_row(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<(Target, Option<EntityKey>)> {
        let target = self.native_client_entity_target(lp, entity)?;
        Some((target, self.client_entity_key(entity)))
    }

    /// The previous tick of the replica `key`, as its live pose kept it.
    fn client_live_old(&self, key: EntityKey) -> Option<Old> {
        let pose = self.client.replicas.live_pose(key)?;
        Some(Old {
            position: pose.old_pos.components(),
            rotation: [pose.old_yaw, pose.old_pitch],
        })
    }

    fn target_old(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
        target: Target,
        key: Option<EntityKey>,
    ) -> Option<Old> {
        let current = || {
            Some(Old {
                position: self.entity_position(lp, entity)?,
                rotation: self.target_rotation(lp, target),
            })
        };
        match target {
            // The client's own player: where the camera and the model ease from (`LocalPlayer`'s
            // xo, yo, zo), and `yRotO`, `xRotO`, which `Entity.turn` moves with the view.
            Target::Player => Some(Old {
                position: self.common.previous_position.components(),
                rotation: [self.client.rope_rot_old.0, self.client.rope_rot_old.1],
            }),
            Target::General(id) => key.and_then(|key| self.client_live_old(key)).or_else(|| {
                // A client's copy of a row its server shows it.
                let row = self
                    .client
                    .remote
                    .as_ref()?
                    .general
                    .rows
                    .get(&(id as i32))?;
                Some(Old {
                    position: row.previous,
                    rotation: row.previous_rotation,
                })
            }),
            Target::Mob(_)
            | Target::Item(_)
            | Target::Orb(_)
            | Target::Projectile(_)
            | Target::Stand(_)
            | Target::Boat(_)
            | Target::Cart(_)
            | Target::Tnt(_)
            | Target::Falling(_)
            | Target::Rocket(_)
            | Target::Trident(_)
            | Target::Eye(_)
            | Target::Dragon(_)
            | Target::Crystal(_) => self.client_live_old(key?),
            Target::DragonPart(_) => self.target_old_resident(lp, target, key),
            Target::Hook(_) => key
                .and_then(|key| self.client_live_old(key))
                .or_else(current),
            Target::Guest(_)
            | Target::Frame(_)
            | Target::Painting(_)
            | Target::Other(_)
            | Target::Cushion(_)
            | Target::Cloud(_)
            | Target::Bolt(_)
            | Target::Fangs(_)
            | Target::Spawner(_)
            | Target::Knot(_) => current(),
        }
    }

    /// `Entity.xo`, `yo`, `zo` of the entity a handle names.
    pub fn entity_previous_position(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        match self.native_entity_read_row(lp, entity) {
            Some((target, key)) => Some(self.target_old(lp, entity, target, key)?.position),
            // An entity a client tracks without a body of its own, as `entity_position` reads it.
            None => {
                let (remote, id) = self.native_client_entity_context(entity).ok()?;
                if let Some(row) = remote.general.rows.get(&id) {
                    return Some(row.previous);
                }
                self.native_client_tracked(entity)?;
                if let Some(display) = self.display(id) {
                    return Some(display.previous_position().to_array());
                }
                self.client
                    .replicas
                    .key_by_wire_i32(id)
                    .filter(|&k| !self.client.replicas.is_local_key(k))
                    .and_then(|k| self.client.replicas.live_pose(k))
                    .map(|pose| pose.old_pos.components())
            }
        }
    }

    /// `Entity.yRotO`, `xRotO` of the entity a handle names.
    pub fn entity_previous_rotation(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<[f32; 2]> {
        let (target, key) = self.native_entity_read_row(lp, entity)?;
        Some(self.target_old(lp, entity, target, key)?.rotation)
    }

    /// `Entity.isAlive` of the entity a handle names.
    pub fn entity_is_alive(&self, lp: &crate::game::ClientTurn, entity: EntityRef) -> Option<bool> {
        let (target, key) = self.native_entity_read_row(lp, entity)?;
        if matches!(target, Target::Dragon(_)) {
            let key = key?;
            let view = self.client.replica_store.view();
            if let Some(body) = view.body(key) {
                return Some(!view.base(key)?.is_removed() && !body.is_dead_or_dying());
            }
        }
        self.target_alive_common(lp, target, key)
    }
}
