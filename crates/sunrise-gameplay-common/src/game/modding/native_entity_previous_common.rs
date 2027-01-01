//! Shared helpers for previous-tick entity position, rotation and alive queries (`Entity.xo`,
//! `yo`, `zo`, `yRotO`, `xRotO`, `Entity.isAlive`) used by server and client adapters.
use crate::game::commands_common::CommandsCommonGameExt2 as _;
use crate::game::commands_common::Target;
use crate::game::dragon_common::DragonCommonGameExt1 as _;
use crate::game::entity::Entity;
use crate::game::native_living_body::NativeLivingBodyGameExt1 as _;
use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;
use sunrise_sim::store::base::EntityBase;
use sunrise_sim::store::column::SlotColumn;
use sunrise_sim::store::entity_store::EntityStore;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ServerOccupant;

/// What `Entity.setOldPosAndRot` kept when the entity's tick began: `xo`, `yo`, `zo` and
/// `yRotO`, `xRotO`.
#[derive(Clone, Copy)]
pub struct Old {
    pub position: [f64; 3],
    pub rotation: [f32; 2],
}

/// The old values of a body, as its previous-tick fields hold them.
pub fn body_old<T: Entity>(body: &T, base: &EntityBase) -> Old {
    Old {
        position: body.previous_position().components(),
        rotation: body.previous_rotation(base),
    }
}

/// The old values of the body `key` holds in `column`.
pub fn column_old<T: Entity>(
    column: &SlotColumn<T>,
    store: &EntityStore<ServerOccupant>,
    key: Option<EntityKey>,
) -> Option<Old> {
    let key = key?;
    Some(body_old(column.get(key)?, store.base(key)?))
}

pub trait NativeEntityPreviousCommonGameExt<'__sg>: crate::game::SideGame<'__sg> {
    /// Previous position and rotation for resident body kinds shared across both sides.
    fn target_old_resident(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        target: Target,
        key: Option<EntityKey>,
    ) -> Option<Old> {
        match target {
            Target::Mob(_) => {
                let key = key?;
                let mob = lp.common.lv.bodies.mobs.get(key)?;
                lp.common.lv.store.base(key)?;
                let old = mob.server_old();
                Some(Old {
                    position: old.pos.components(),
                    rotation: [old.yaw, old.pitch],
                })
            }
            Target::Item(_) => column_old(&lp.common.lv.bodies.items, &lp.common.lv.store, key),
            Target::Orb(_) => column_old(&lp.common.lv.bodies.orbs, &lp.common.lv.store, key),
            Target::Projectile(_) => {
                column_old(&lp.common.lv.bodies.projectiles, &lp.common.lv.store, key)
            }
            Target::Stand(_) => {
                column_old(&lp.common.lv.bodies.armor_stands, &lp.common.lv.store, key)
            }
            Target::Boat(_) => column_old(&lp.common.lv.bodies.boats, &lp.common.lv.store, key),
            Target::Cart(_) => column_old(&lp.common.lv.bodies.carts, &lp.common.lv.store, key),
            Target::Tnt(_) => column_old(&lp.common.lv.bodies.tnts, &lp.common.lv.store, key),
            Target::Falling(_) => {
                column_old(&lp.common.lv.bodies.falling, &lp.common.lv.store, key)
            }
            Target::Rocket(_) => column_old(&lp.common.lv.bodies.rockets, &lp.common.lv.store, key),
            Target::Trident(_) => {
                column_old(&lp.common.lv.bodies.tridents, &lp.common.lv.store, key)
            }
            Target::Eye(_) => column_old(&lp.common.lv.bodies.eyes, &lp.common.lv.store, key),
            Target::Dragon(_) => {
                let dragon = lp.common.lv.bodies.dragons.get(key?)?;
                Some(Old {
                    position: dragon.previous.components(),
                    rotation: [dragon.previous_yaw, dragon.pitch],
                })
            }
            Target::DragonPart(id) => {
                let (dragon, part) = self.resident_dragon_part(lp, id)?;
                Some(Old {
                    position: dragon.parts[part].1.components(),
                    rotation: self.target_rotation(lp, target),
                })
            }
            Target::Crystal(_) => {
                let crystal = lp.common.lv.bodies.crystals.get(key?)?;
                Some(Old {
                    position: crystal.previous.components(),
                    rotation: crystal.rotation,
                })
            }
            _ => None,
        }
    }

    /// `Entity.isAlive` of the body `key` holds in `column`: not removed, and alive as its kind says.
    fn column_alive<T: Entity>(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        column: &SlotColumn<T>,
        key: Option<EntityKey>,
    ) -> Option<bool> {
        let key = key?;
        let removed = self.side_entity_base(lp, key)?.is_removed();
        Some(!removed && column.get(key)?.is_alive())
    }

    /// `Entity.isAlive` for a resolved `target` and optional resident `key`.
    fn target_alive_common(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        target: Target,
        key: Option<EntityKey>,
    ) -> Option<bool> {
        match target {
            // `LivingEntity.isAlive`: a player's health, synced (`DATA_HEALTH_ID`) on a client.
            Target::Player | Target::Guest(_) => {
                let body = self.native_living_body(lp, target)?;
                Some(crate::game::native_living_body::body_health(body)? > 0.0)
            }
            Target::Dragon(_) => Some(lp.common.lv.bodies.dragons.get(key?)?.health > 0.0),
            Target::Mob(_) => {
                let key = key?;
                lp.common.lv.bodies.mobs.get(key)?;
                let removed = self.side_entity_base(lp, key)?.is_removed();
                let synced = self.side_mob_synced(lp, key)?;
                Some(!removed && synced.alive())
            }
            Target::Item(_) => self.column_alive(lp, &lp.common.lv.bodies.items, key),
            Target::Orb(_) => self.column_alive(lp, &lp.common.lv.bodies.orbs, key),
            Target::Projectile(_) => self.column_alive(lp, &lp.common.lv.bodies.projectiles, key),
            Target::Stand(_) => self.column_alive(lp, &lp.common.lv.bodies.armor_stands, key),
            Target::Boat(_) => self.column_alive(lp, &lp.common.lv.bodies.boats, key),
            Target::Cart(_) => self.column_alive(lp, &lp.common.lv.bodies.carts, key),
            Target::Tnt(_) => self.column_alive(lp, &lp.common.lv.bodies.tnts, key),
            Target::Falling(_) => self.column_alive(lp, &lp.common.lv.bodies.falling, key),
            Target::Rocket(_) => self.column_alive(lp, &lp.common.lv.bodies.rockets, key),
            Target::Trident(_) => self.column_alive(lp, &lp.common.lv.bodies.tridents, key),
            Target::Eye(_) => self.column_alive(lp, &lp.common.lv.bodies.eyes, key),
            // A client keeps a row it shows until the server removes it.
            Target::General(_) => self
                .column_alive(lp, &lp.common.lv.bodies.general, key)
                .or(Some(true)),
            // Not living, and a handle names them only while they are in their level.
            Target::Frame(_)
            | Target::Painting(_)
            | Target::Other(_)
            | Target::Crystal(_)
            | Target::DragonPart(_)
            | Target::Cushion(_)
            | Target::Cloud(_)
            | Target::Bolt(_)
            | Target::Hook(_)
            | Target::Fangs(_)
            | Target::Spawner(_)
            | Target::Knot(_) => Some(true),
        }
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeEntityPreviousCommonGameExt<'__sg> for G {}
