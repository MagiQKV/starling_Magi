//! Server adapter for `Entity.xo`, `yo`, `zo`, `yRotO`, `xRotO`, and `Entity.isAlive`.
use crate::game::ServerGame;
use mod_api::EntityRef;
use sunrise_gameplay_common::game::commands_common::{CommandsCommonGameExt2 as _, Target};
use sunrise_gameplay_common::game::native_entity_previous_common::{
    NativeEntityPreviousCommonGameExt as _, Old, column_old,
};
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
use sunrise_sim::store::key::EntityKey;

impl ServerGame<'_> {
    fn native_entity_read_row(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<(Target, Option<EntityKey>)> {
        let (target, location) = self.native_entity_target_with_location(lp, entity)?;
        Some((
            target,
            location.and_then(|location| location.occupant.entity_key()),
        ))
    }

    fn target_old(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Target,
        key: Option<EntityKey>,
    ) -> Option<Old> {
        let current = || {
            Some(Old {
                position: self.target_position(lp, target)?,
                rotation: self.target_rotation(lp, target),
            })
        };
        match target {
            // A server's player snaps every move it accepts, so at every hook moment the old
            // values match its current position and rotation.
            Target::Player | Target::Guest(_) => current(),
            Target::General(_) => {
                column_old(&lp.common.lv.bodies.general, &lp.common.lv.store, key)
            }
            Target::Hook(id) => {
                let (_, hook, _) = self.fishing_hook_by_id(lp, id)?;
                Some(Old {
                    position: hook.previous.components(),
                    rotation: [hook.previous_yaw, hook.previous_pitch],
                })
            }
            Target::Frame(_)
            | Target::Painting(_)
            | Target::Other(_)
            | Target::Cushion(_)
            | Target::Cloud(_)
            | Target::Bolt(_)
            | Target::Fangs(_)
            | Target::Spawner(_)
            | Target::Knot(_)
            | Target::Eye(_) => current(),
            _ => self.target_old_resident(lp, target, key),
        }
    }

    /// `Entity.xo`, `yo`, `zo` of the entity a handle names.
    pub fn entity_previous_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let (target, key) = self.native_entity_read_row(lp, entity)?;
        Some(self.target_old(lp, target, key)?.position)
    }

    /// `Entity.yRotO`, `xRotO` of the entity a handle names.
    pub fn entity_previous_rotation(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<[f32; 2]> {
        let (target, key) = self.native_entity_read_row(lp, entity)?;
        Some(self.target_old(lp, target, key)?.rotation)
    }

    /// `Entity.isAlive` of the entity a handle names.
    pub fn entity_is_alive(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let (target, key) = self.native_entity_read_row(lp, entity)?;
        self.target_alive_common(lp, target, key)
    }
}
