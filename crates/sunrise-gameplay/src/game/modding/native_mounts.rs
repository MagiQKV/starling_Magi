//! Mounting for native mods (`native_entity_mount`: NeoForge's `EntityMountEvent`). Each place
//! the acting player or a mob gets on or off a vehicle asks `native_may_board` or
//! `native_may_leave` first, and does nothing when a mod says no.
use super::commands::{Target, entity_key_of};
use crate::game::native_hooks::mob_kind;
use sunrise_gameplay_common::game::resident_memory::{
    enter_preparing_vehicle_removal, leave_preparing_vehicle_removal,
};
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn retire_vehicle_registration(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Target,
    ) {
        match target {
            Target::Boat(id) => {
                if let Some(boat) = self.boat_object(lp, id) {
                    boat.attachment_lifetime.retire();
                }
            }
            Target::Cart(id) => {
                if let Some(cart) = self.cart_object(lp, id) {
                    cart.attachment_lifetime.retire();
                }
            }
            _ => {}
        }
    }

    /// Run effects before `Entity.setRemoved`. Keep the entity accessible to
    /// callbacks, but refuse another removal of it while the effects run.
    pub(in crate::game::server_side) fn with_removal_preparation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        effects: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) -> Option<()> {
        if self.target_removed(lp, &target)
            || !self.with_store_and_persist(lp, |edit, persist| {
                enter_preparing_vehicle_removal(edit, persist, target)
            })
        {
            return None;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| effects(self, lp)));
        self.with_store_and_persist(lp, |edit, persist| {
            leave_preparing_vehicle_removal(edit, persist, &target);
        });
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
        Some(())
    }

    pub(in crate::game::server_side) fn with_vehicle_removal_effects<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        effects: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
        remove: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        self.with_removal_preparation(lp, target, effects)?;
        self.with_destroying_vehicle(lp, target, remove)
    }

    /// `Entity.setRemoved` makes a vehicle invisible before notifying riders.
    /// The owning list is kept stable while callbacks run.
    pub(in crate::game::server_side) fn with_destroying_vehicle<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        action: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        let id = self.network_entity_id(lp, target)? as u32;
        let y = self.target_position(lp, target)?[1];
        let entered = !sunrise_gameplay_common::game::resident_memory::is_preparing_vehicle_removal(
            &lp.common.lv.store,
            &lp.common.lv.persist,
            &target,
        ) && {
            self.ensure_host_store_scope(lp);
            let pin = self
                .server
                .levels
                .0
                .pin_lifetime(lp.common.lv.store.lifetime())
                .expect("installed level lifetime is open");
            let lv = &mut lp.common.lv;
            let mut edit = lv
                .store
                .edit_server_direct(self.server.levels.0.directory_mut(), pin);
            sunrise_gameplay_common::game::resident_memory::enter_destroying_vehicle(
                &mut edit,
                &mut lv.persist,
                target,
            )
        };
        if !entered {
            return None;
        }
        self.retire_vehicle_registration(lp, target);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let notified = sunrise_gameplay_common::game::resident_memory::take_vehicle_notified(
                &mut self.edit_server(lp),
                id,
            );
            if !notified {
                self.dismount_removed_passengers(lp, id, y);
            }
            action(self, lp)
        }));
        {
            self.ensure_host_store_scope(lp);
            let pin = self
                .server
                .levels
                .0
                .pin_lifetime(lp.common.lv.store.lifetime())
                .expect("installed level lifetime is open");
            let lv = &mut lp.common.lv;
            let mut edit = lv
                .store
                .edit_server_direct(self.server.levels.0.directory_mut(), pin);
            sunrise_gameplay_common::game::resident_memory::leave_destroying_vehicle(
                &mut edit,
                &mut lv.persist,
                &target,
            );
        }
        match result {
            Ok(value) => Some(value),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Whether this game is a server whose mounts the mods hear: the server thread or a
    /// dedicated server, never a client.
    fn native_hears_mounts(&self) -> bool {
        self.server.serving.is_some() || self.common.options.dedicated.is_some()
    }

    /// The entity id of the acting player: a guest's while their action runs (kept with the
    /// action, as the hub is often out of `lan` then), else none (0).
    pub(in crate::game) fn native_acting_entity(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
    ) -> u32 {
        match self.server.players.actor_conn() {
            Some(conn) => self.server.players.actor_entity().unwrap_or_else(|| {
                let guests = self.lan_guest_entities();
                guests.iter().find(|g| g.0 == conn).map_or(0, |g| g.1)
            }),
            None => 0,
        }
    }

    /// The type of the mob or general row with entity id `id`.
    fn native_body_kind(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<String> {
        let key = entity_key_of(&lp.common.lv.store, id)?;
        let bodies = &lp.common.lv.bodies;
        if let Some(mob) = bodies.mobs.get(key) {
            return Some(mob_kind(mob));
        }
        bodies.general.get(key).map(|row| {
            super::general::general_type_catalog()
                .key(row.type_slot)
                .to_owned()
        })
    }

    /// The type of the vehicle with entity id `id`.
    fn native_vehicle_kind(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> String {
        let key = entity_key_of(&lp.common.lv.store, id);
        let bodies = &lp.common.lv.bodies;
        if let Some(b) = self.boat_object(lp, id) {
            b.entity_type()
        } else if let Some(c) = self.cart_object(lp, id) {
            c.kind.id().into()
        } else if key.is_some_and(|key| bodies.cushions.contains(key)) {
            "minecraft:cushion".into()
        } else if let Some(kind) = Self::native_body_kind(lp, id) {
            kind
        } else if key.is_some_and(|key| bodies.tnts.contains(key)) {
            "minecraft:tnt".into()
        } else if key.is_some_and(|key| bodies.armor_stands.contains(key)) {
            self.target_type(lp, Target::Stand(id))
        } else if key.is_some_and(|key| bodies.others.contains(key)) {
            self.target_type(lp, Target::Other(id))
        } else if self.player_vehicle(lp, id).is_some() {
            "minecraft:player".into()
        } else {
            String::new()
        }
    }

    /// `native_entity_mount` for `rider` (the acting player when `None`) and `vehicle`: whether
    /// the mounting or dismounting goes ahead.
    fn native_mount_allowed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: Option<u32>,
        vehicle: u32,
        mounting: bool,
    ) -> bool {
        if !self.native_hears_mounts()
            || !mod_api::__private::listened(mod_api::HookId::EntityMount)
        {
            return true;
        }
        let entity = rider.unwrap_or_else(|| self.native_acting_entity(lp));
        let notification = (entity, vehicle, mounting);
        // A callback can discard the vehicle before this edge is unlinked.
        // Its cleanup must not dispatch the identical in-flight request again.
        if !lp.common.lv.persist.enter_mount_notification(notification) {
            return false;
        }
        let kind = match rider {
            Some(id) => Self::native_body_kind(lp, id).unwrap_or_default(),
            None => "minecraft:player".into(),
        };
        let vehicle_kind = self.native_vehicle_kind(lp, vehicle);
        let mut canceled = false;
        self.native_entity_mount(
            lp,
            mod_api::__private::EntityMountCall {
                dimension: lp.common.lv.dim().id(),
                entity,
                kind: &kind,
                vehicle,
                vehicle_kind: &vehicle_kind,
                mounting,
                canceled: &mut canceled,
            },
        );
        lp.common.lv.persist.leave_mount_notification(notification);
        !canceled
    }

    /// The acting player is about to board `vehicle`: false when a mod canceled it.
    pub fn native_may_board(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> bool {
        // A fake player boards nothing: every boarding path asks here first.
        if self.fake_blocks(lp, mod_api::FakeEffect::Ride) {
            return false;
        }
        self.native_mount_allowed(lp, None, vehicle, true)
    }

    /// The acting player is about to get off `vehicle`: false when a mod canceled it.
    pub(in crate::game) fn native_may_leave(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> bool {
        self.native_mount_allowed(lp, None, vehicle, false)
    }

    /// The non-player `rider` is about to board (`mounting`) or leave `vehicle`: false when a mod
    /// canceled it.
    pub(in crate::game::server_side) fn native_mob_may_ride(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: u32,
        vehicle: u32,
        mounting: bool,
    ) -> bool {
        self.native_mount_allowed(lp, Some(rider), vehicle, mounting)
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
