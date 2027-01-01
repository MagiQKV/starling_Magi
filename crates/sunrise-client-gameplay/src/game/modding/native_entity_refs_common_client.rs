use mod_api::{EntityReadError, EntityRef, LevelRef};
use {
    crate::game::client_side::remote_client::Remote,
    crate::game::client_side::remote_client::general::RemoteGeneral,
    crate::game::client_side::text_displays::Shows,
    sunrise_gameplay_common::game::commands_common::Target,
};

impl crate::game::ClientGame<'_> {
    /// The window's live level and network id for a handle in its current world generation.
    pub(in crate::game) fn native_client_entity_context(
        &self,
        entity: EntityRef,
    ) -> Result<(&Remote, i32), EntityReadError> {
        let remote = self
            .client
            .remote
            .as_ref()
            .filter(|remote| remote.has_level())
            .ok_or(EntityReadError::Unavailable)?;
        let epoch = self
            .common
            .native_lifecycle
            .epoch()
            .ok_or(EntityReadError::Unavailable)?;
        if epoch != entity.epoch() {
            return Err(EntityReadError::Stale);
        }
        Ok((remote, entity.wire_id()))
    }

    /// An entity tracked by the remote client but absent from local entity lists.
    pub(in crate::game) fn native_client_tracked(
        &self,
        entity: EntityRef,
    ) -> Option<(&str, [f64; 3])> {
        let (_, id) = self.native_client_entity_context(entity).ok()?;
        let (kind, position) = self.client.tracked_entity(id)?;
        if Shows::from_kind(kind).is_some() {
            return Some((kind, self.side_client_display_position(entity)?));
        }
        Some((kind, position))
    }

    /// The client level in place as a handle: the level this window shows and ticks.
    pub(in crate::game) fn client_level_handle(&self) -> Option<LevelRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        let remote = self.client.remote.as_ref().filter(|r| r.has_level())?;
        Some(LevelRef::new(epoch, remote.level_key))
    }

    pub(in crate::game) fn native_client_general(
        &self,
        entity: EntityRef,
    ) -> Option<&RemoteGeneral> {
        let (remote, id) = self.native_client_entity_context(entity).ok()?;
        remote.general.rows.get(&id)
    }

    /// What a handle names on a client: the local player or an entity tracked by the server.
    pub fn native_client_entity_target(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<Target> {
        self.native_client_entity_body_target(lp, entity).ok()
    }

    /// Resolve a projected body without mistaking packet-only tracking for a retired handle.
    pub(in crate::game) fn native_client_entity_body_target(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Result<Target, EntityReadError> {
        let (remote, id) = self.native_client_entity_context(entity)?;
        // A replica that took over the wire id (a respawn, a reused id) has a new serial: an older handle is stale.
        if self
            .client_entity_ref_by_wire(entity.id().get())
            .is_some_and(|current| current != entity)
        {
            return Err(EntityReadError::Stale);
        }
        if id == remote.entity_id {
            return lp
                .common
                .pl
                .player
                .as_ref()
                .map(|_| Target::Player)
                .ok_or(EntityReadError::Unavailable);
        }
        // The server tracks the dragon alone; its parts are the client's own copies of it.
        let dragon = lp
            .common
            .lv
            .bodies
            .dragons
            .iter()
            .next()
            .and_then(|(key, _)| self.client.replicas.wire_of_key(key));
        if dragon.is_some_and(|dragon| {
            sunrise_gameplay_common::game::dragon_common::dragon_part_index(
                dragon.get(),
                entity.id().get(),
            )
            .is_some()
        }) {
            return Ok(Target::DragonPart(entity.id().get()));
        }
        // General rows live outside the replica store, so check them before `tracked_entity`.
        if remote.general.rows.contains_key(&id) {
            return Ok(Target::General(entity.id().get()));
        }
        let (kind, _) = self
            .client
            .tracked_entity(id)
            .ok_or(EntityReadError::Stale)?;
        if Shows::from_kind(kind).is_some() {
            // Displays have their own client bodies; never resolve one through another store.
            return Err(EntityReadError::Unavailable);
        }
        match self.client_level_entity(lp, id) {
            Some(Target::Mob(_))
                if !self.client_entity_key(entity).is_some_and(|key| {
                    lp.common.lv.bodies.mobs.contains(key)
                        && self
                            .client
                            .replica_store
                            .view()
                            .base(key)
                            .is_some_and(|base| !base.is_removed())
                }) =>
            {
                Err(EntityReadError::Unavailable)
            }
            Some(target) => Ok(target),
            None => Err(EntityReadError::Unavailable),
        }
    }

    /// Resolve a tracked client entity's typed target across every body store a client holds.
    pub(in crate::game::client_side) fn client_level_entity(
        &self,
        lp: &crate::game::ClientTurn,
        id: i32,
    ) -> Option<Target> {
        let uid = id as u32;
        if let Some(key) = self.client.replicas.key_by_wire_i32(id) {
            let bodies = &lp.common.lv.bodies;
            if bodies.dragons.contains(key) {
                return Some(Target::Dragon(uid));
            }
            if bodies.mobs.contains(key) {
                return Some(Target::Mob(uid));
            }
            if bodies.items.contains(key) {
                return Some(Target::Item(uid));
            }
            if bodies.orbs.contains(key) {
                return Some(Target::Orb(uid));
            }
            if bodies.boats.contains(key) {
                return Some(Target::Boat(uid));
            }
            if bodies.carts.contains(key) {
                return Some(Target::Cart(uid));
            }
            if bodies.armor_stands.contains(key) {
                return Some(Target::Stand(uid));
            }
            if bodies.tnts.contains(key) {
                return Some(Target::Tnt(uid));
            }
            if bodies.falling.contains(key) {
                return Some(Target::Falling(uid));
            }
            if bodies.projectiles.contains(key) {
                return Some(Target::Projectile(uid));
            }
            if bodies.rockets.contains(key) {
                return Some(Target::Rocket(uid));
            }
            if bodies.eyes.contains(key) {
                return Some(Target::Eye(uid));
            }
            if bodies.tridents.contains(key) {
                return Some(Target::Trident(uid));
            }
            if bodies.crystals.contains(key) {
                return Some(Target::Crystal(uid));
            }
            if bodies.cushions.contains(key) {
                return Some(Target::Cushion(uid));
            }
            if bodies.item_frames.contains(key) {
                return Some(Target::Frame(uid));
            }
            if bodies.paintings.contains(key) {
                return Some(Target::Painting(uid));
            }
            if bodies.fangs.contains(key) {
                return Some(Target::Fangs(uid));
            }
            if bodies.bolts.contains(key) {
                return Some(Target::Bolt(uid));
            }
            if bodies.clouds.contains(key) {
                return Some(Target::Cloud(uid));
            }
            if bodies.ominous_spawners.contains(key) {
                return Some(Target::Spawner(uid));
            }
        }
        if self.client.interactions.contains_key(&id) {
            return Some(Target::Other(uid));
        }
        None
    }
}

use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
