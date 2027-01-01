//! The general rows' own tick, run by the unified entity walk (`ordered_tick.rs`) after its `baseTick`.

use crate::game::ServerGame;
use mod_api::{EntityId, EntityRef, Incarnation};
use sunrise_gameplay_common::game::{
    commands_common::Target, general::general_type_catalog, transactions::TransactionsGameExt as _,
};
use sunrise_sim::store::{base::BaseFlags, key::EntityKey, occupant::ServerOccupant};

impl ServerGame<'_> {
    /// One general row's turn after `baseTick`: its type's subscribed tick behavior, contained in a transaction.
    pub fn tick_general_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        if !self.base_tick_general_row(lp, key) {
            return Ok(());
        }
        if !mod_api::__private::has_part_hook(mod_api::HookId::GeneralEntityTick) {
            return Ok(());
        }
        let (Some(row), Some(base)) = (
            lp.common.lv.bodies.general.get(key),
            lp.common.lv.store.base(key).filter(|b| !b.is_removed()),
        ) else {
            return Ok(());
        };
        let (slot, id) = (row.type_slot, base.id);
        let Some(epoch) = self.common.native_lifecycle.epoch() else {
            return Ok(());
        };
        let kind = general_type_catalog().key(slot);
        if !mod_api::__private::entity_part_hooked(
            mod_api::HookId::GeneralEntityTick,
            "general_entity_tick",
            kind,
        ) {
            return Ok(());
        }
        let kind_key = mod_api::__private::resolved_entity_type_key(kind);
        self.dispatch_general_tick(lp, kind, kind_key, epoch, id);
        if let Some((on_ground, no_physics, [yaw, pitch], fall_distance)) = lp
            .common
            .lv
            .bodies
            .general
            .get(key)
            .map(|r| (r.on_ground, r.no_physics, r.rotation, r.fall_distance))
            && let Some((mut actor, _)) = self.edit_server(lp).turn_view(key)
        {
            actor.set_on_ground(on_ground);
            actor.set_rotation(yaw, pitch);
            actor.set_fall_distance(fall_distance);
            actor.flags_mut().set(BaseFlags::NO_PHYSICS, no_physics);
        }
        Ok(())
    }

    /// Per-turn base tick with level fluids and fire damage; returns false once the row is discarded or gone.
    fn base_tick_general_row(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return false;
        };
        let (id, at, mut velocity) = (base.id, base.position(), base.velocity);
        let mounted = (lp.common.lv.store.riding())
            .vehicle_of(ServerOccupant::Entity(key))
            .is_some();
        let lv = &mut lp.common.lv;
        let min_y = lv.world.layout().min_y();
        let Some(row) = lv.bodies.general.get_mut(key) else {
            return false;
        };
        let slot = row.type_slot;
        let bounds = row.bounds_at(at);
        let (_, height) = general_type_catalog().dimensions(slot);
        let alive = row.base_tick(
            (at, &mut velocity),
            bounds,
            height,
            (mounted, min_y),
            |bounds, at, eye, velocity| {
                sunrise_sim::entities::scan_entity_fluids(
                    bounds,
                    at,
                    eye,
                    velocity,
                    &lv.world,
                    &self.common.res.motion().fluids,
                    &self.common.loop_context,
                )
            },
        );
        let ticks = row.tick_count as u32;
        let on_ground = row.on_ground;
        let no_physics = row.no_physics;
        let [yaw, pitch] = row.rotation;
        let fall_distance = row.fall_distance;
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(velocity);
            actor.set_on_ground(on_ground);
            actor.set_rotation(yaw, pitch);
            actor.set_fall_distance(fall_distance);
            actor.flags_mut().set(BaseFlags::NO_PHYSICS, no_physics);
            *actor.tick_count_mut() = ticks;
        }
        let target = Target::General(id.get());
        if !alive {
            match self.common.native_lifecycle.epoch() {
                Some(epoch) => self.remove_target_now(
                    lp,
                    EntityRef::new(epoch, id, Incarnation::ENTITY),
                    target,
                ),
                None => {
                    self.edit_server(lp).set_life_bits(
                        key,
                        sunrise_sim::store::entity_store::RuntimeBits::REMOVAL_PENDING,
                    );
                    lp.common.lv.persist.push_removal(target, Some(key));
                }
            }
            return false;
        }
        self.general_row_fire_step(lp, key, id.get())
    }

    /// General row fire tick: immune types clear fire, otherwise every twentieth tick outside lava hurts before decrementing; returns false once removed.
    fn general_row_fire_step(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
    ) -> bool {
        let Some(row) = lp.common.lv.bodies.general.get_mut(key) else {
            return false;
        };
        if row.base.fire_ticks <= 0 {
            return true;
        }
        if general_type_catalog().fire_immune(row.type_slot) {
            row.base.fire_ticks = 0;
            return true;
        }
        if row.base.fire_ticks % 20 == 0 && !row.fluids.in_lava {
            let source = sunrise_sim::health::HurtSource {
                damage_type: "minecraft:on_fire",
                causing: 0,
                direct: 0,
                position: None,
                direct_type: None,
            };
            self.hurt_general_row_by(lp, id, 1.0, source, false);
        }
        if crate::game::ordered_tick::entity_removed(lp, key) {
            return false;
        }
        match lp.common.lv.bodies.general.get_mut(key) {
            Some(row) => {
                row.base.fire_ticks -= 1;
                true
            }
            None => false,
        }
    }

    /// One row's subscribed behavior, contained: a panic aborts the row's writes without unbalancing the walk.
    fn dispatch_general_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        kind_key: Option<mod_api::EntityTypeKey>,
        epoch: mod_api::WorldEpoch,
        id: EntityId,
    ) {
        let failures = mod_api::runtime::isolated_failures();
        let _ = self.storage_transaction(lp, |game, lp, _| {
            game.tick_general_row_scoped(
                lp,
                kind,
                kind_key,
                EntityRef::new(epoch, id, Incarnation::ENTITY),
            );
            if mod_api::runtime::isolated_failures() == failures {
                Ok(())
            } else {
                Err(())
            }
        });
    }
}
