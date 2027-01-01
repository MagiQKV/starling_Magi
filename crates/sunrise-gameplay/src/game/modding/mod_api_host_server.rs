use super::mod_api_host::world_attachments;
use crate::game::ServerGame;
use mod_api::AttachmentAccess;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::resident_state::{has_saved_binding, holder_family_name};
use sunrise_mod_runtime::attachments::{ATTACHMENTS_KEY, AttachmentLevel, attachment_compound};
use sunrise_sim::store::{family::Family, key::EntityKey, occupant::ServerOccupant};

/// The key and family of the entity wire id `id` names in the acting level, removed or not.
fn level_entity_family(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<(EntityKey, Family)> {
    let key = super::commands::entity_key_of(&lp.common.lv.store, id)?;
    let family = store_family(lp.common.lv.store.base(key)?.kind)?;
    Some((key, family))
}

impl ServerGame<'_> {
    /// Attachment membership uses physical presence (except removed entities), not the
    /// command resolver's pending-removal masks. Limit resolution to this level.
    pub fn attachment_entity_exists(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        let Some(entity) = mod_api::EntityId::new(id) else {
            return false;
        };
        match lp.common.lv.store.by_id(entity) {
            Some(ServerOccupant::Entity(key)) => lp
                .common
                .lv
                .store
                .base(key)
                .is_some_and(|base| !base.is_removed()),
            Some(ServerOccupant::Player(_)) => false,
            None => self.level_dragon_part(lp, id).is_some(),
        }
    }

    /// The attachments of entities that left the level, dropped: each tick
    /// while any entity has some. Only those entities are looked at, and
    /// nothing else of the entities' memory changes.
    pub fn prune_entity_attachments(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.common.entity_attachments.is_empty() {
            return;
        }
        let dir = self.server.levels.0.directory();
        let here = lp.common.lv.instance_id();
        let mut gone = Vec::new();
        for &id in self.common.entity_attachments.keys() {
            let in_other_level = mod_api::EntityId::new(id)
                .and_then(|eid| dir.route(eid))
                .is_some_and(|level| level.get() != here);
            if !in_other_level && !self.attachment_entity_exists(lp, id) {
                gone.push(id);
            }
        }
        for id in gone {
            self.forget_entity_initialization(lp, mod_api::Holder::Entity(id));
            self.common.entity_attachments.remove(&id);
        }
    }

    pub(in crate::game) fn native_authoritative(&self) -> bool {
        self.common.is_logical_server()
    }

    /// Access a holder's attachment map, to lend to a mod: a server's, whose
    /// synced changes are sent at the pass's end, or a client's copy of what
    /// its server synced.
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn attachment_map<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> Result<&'a mut mod_api::Attachments, mod_api::AttachmentError> {
        self.side_attachment_map(lp, holder, access)
    }

    pub(in crate::game) fn attachment_map_read<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        holder: mod_api::Holder,
    ) -> Result<Option<&'a mod_api::Attachments>, mod_api::AttachmentError> {
        if !self.native_authoritative() {
            return Err(mod_api::AttachmentError::MissingHolder);
        }
        match self.resolve_attachment_slot(lp, holder)? {
            LocalAttachmentSlot::Entity(id) => Ok(self.common.entity_attachments.get(&id)),
            LocalAttachmentSlot::ActingPlayer => Ok(self
                .server
                .players
                .installed_header()
                .map(|header| &*header.attachments)),
            LocalAttachmentSlot::Guest(conn) => {
                let host = self
                    .server
                    .lan
                    .as_ref()
                    .ok_or(mod_api::AttachmentError::MissingHolder)?;
                let key = crate::game::server_side::players::Players::key_of(host, conn)
                    .ok_or(mod_api::AttachmentError::MissingHolder)?;
                self.server
                    .players
                    .header(key)
                    .map(|header| Some(&*header.attachments))
                    .ok_or(mod_api::AttachmentError::MissingHolder)
            }
            LocalAttachmentSlot::World => {
                super::mod_api_host::world_attachment_ref(&lp.common.lv.world, holder)
            }
        }
    }

    /// Runs `f` on the attachment store of the level a handle names, installed or parked; its writes journal under that level.
    pub(in crate::game) fn in_attachment_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: AttachmentLevel<'_>,
        f: &mut dyn FnMut(&mut dyn mod_api::AttachmentStore),
    ) -> Result<bool, mod_api::AttachmentError> {
        use mod_api::AttachmentError::MissingHolder;
        let level = *level
            .downcast_ref::<mod_api::LevelRef>()
            .ok_or(MissingHolder)?;
        if !self.native_authoritative() {
            return Err(MissingHolder);
        }
        self.in_handle_level(lp, level, MissingHolder, MissingHolder, |g, lp| {
            f(&mut crate::game::server_side::ServerAt { g, lp });
            Ok(true)
        })
    }

    /// `attachment_map` without recording the holder for the sync. Inside a transaction, the
    /// map is kept as it was on its first access, so an abort puts it back.
    pub fn attachment_map_quiet<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> Result<&'a mut mod_api::Attachments, mod_api::AttachmentError> {
        if !self.native_authoritative() {
            return Err(mod_api::AttachmentError::MissingHolder);
        }
        self.journal_attachments(lp, holder);
        self.attachment_slot(lp, holder, access)
    }

    /// Bind first-store contents to their real owner, including writes made before
    /// insertion by EntityConstructing listeners. Never invent a temporary owner.
    pub fn bind_resident_entity_attachments(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Result<(), mod_api::AttachmentError> {
        use mod_api::AttachmentError;
        let id = std::num::NonZeroU32::new(id).ok_or(AttachmentError::MissingHolder)?;
        let part = self.level_dragon_part(lp, id.get()).is_some();
        let slot = level_entity_family(lp, id.get())
            .filter(|&(key, family)| {
                has_saved_binding(family)
                    && lp
                        .common
                        .lv
                        .store
                        .base(key)
                        .is_some_and(|base| !base.is_removed())
            })
            .filter(|&(key, family)| {
                !lp.common
                    .lv
                    .bodies
                    .attachment_lifetime_mut(family, key)
                    .is_some_and(|slot| slot.is_bound())
            });
        if (slot.is_none() && !part) || !self.common.entity_attachments.contains_key(&id.get()) {
            return Ok(());
        }
        let Some((key, family)) = slot else {
            return Ok(());
        };
        let level = self
            .level(lp, lp.common.lv.dim().id())
            .ok_or(AttachmentError::MissingHolder)?;
        let holder = mod_api::AttachmentHolder::Entity(mod_api::EntityRef::new(
            level.epoch(),
            mod_api::EntityId::new(id.get()).ok_or(AttachmentError::MissingHolder)?,
            mod_api::Incarnation::ENTITY,
        ));
        let index = self
            .common
            .attachment_indexes
            .entry(lp.common.lv.dim())
            .or_default()
            .clone();
        let mut map = self.common.entity_attachments.remove(&id.get()).unwrap();
        if let Some(slot) = lp.common.lv.bodies.attachment_lifetime_mut(family, key)
            && !slot.is_bound()
        {
            slot.bind(&mut map, &index, holder);
        }
        self.common.entity_attachments.insert(id.get(), map);
        Ok(())
    }

    /// The exact parked player addressed by a holder, including before placement. Shared
    /// with the journal so rollback restores the map used by the attachment operation.
    pub(in crate::game) fn attachment_player_connection(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: u128,
    ) -> Option<u32> {
        let conn = self
            .common
            .entity_initialization
            .constructing_player_connection(uuid)
            .or_else(|| self.cloning_guest(uuid).map(|guest| guest.conn))
            .or_else(|| {
                let host = self.server.lan.as_ref()?;
                Some(host.hub.holder_guest(uuid, lp.common.lv.dim().id())?.conn)
            })?;
        (!self.server.players.conn_in_action(conn)).then_some(conn)
    }
}

enum LocalAttachmentSlot {
    Entity(u32),
    ActingPlayer,
    Guest(u32),
    World,
}

impl crate::game::ServerGame<'_> {
    /// Where `holder`'s attachment map lives now: an entity's by its object ID, a player's where
    /// their state is (swapped in for a guest's turn, or kept beside), the world's others.
    pub fn attachment_slot<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> Result<&'a mut mod_api::Attachments, mod_api::AttachmentError> {
        use mod_api::AttachmentError;
        match self.resolve_attachment_slot(lp, holder)? {
            LocalAttachmentSlot::Entity(id) => {
                if access == AttachmentAccess::Store {
                    if lp
                        .common
                        .lv
                        .persist
                        .contains_removal(&super::commands::Target::Painting(id))
                    {
                        return Err(AttachmentError::MissingHolder);
                    }
                    if !self.common.entity_initialization.is_constructing(holder) {
                        self.common.entity_attachments.entry(id).or_default();
                        self.bind_resident_entity_attachments(lp, id)?;
                    }
                }
                Ok(self.common.entity_attachments.entry(id).or_default())
            }
            LocalAttachmentSlot::ActingPlayer => {
                if access == AttachmentAccess::Store
                    && let Some(conn) = self.server.players.actor_conn()
                {
                    self.bind_player_attachments(lp, conn, true);
                }
                self.server
                    .players
                    .installed_header_mut()
                    .map(|header| &mut *header.attachments)
                    .ok_or(AttachmentError::MissingHolder)
            }
            LocalAttachmentSlot::Guest(conn) => {
                if access == AttachmentAccess::Store {
                    self.bind_player_attachments(lp, conn, true);
                }
                let host = self
                    .server
                    .lan
                    .as_ref()
                    .ok_or(AttachmentError::MissingHolder)?;
                self.server
                    .players
                    .guest_header_mut(host, conn)
                    .map(|header| &mut *header.attachments)
                    .ok_or(AttachmentError::MissingHolder)
            }
            LocalAttachmentSlot::World => world_attachments(&mut lp.common.lv.world, holder),
        }
    }

    fn resolve_attachment_slot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        holder: mod_api::Holder,
    ) -> Result<LocalAttachmentSlot, mod_api::AttachmentError> {
        use mod_api::AttachmentError;
        if let mod_api::Holder::Entity(id) = holder {
            if !self.common.entity_initialization.is_constructing(holder) {
                let wire = mod_api::EntityId::new(id).ok_or(AttachmentError::MissingHolder)?;
                match lp.common.lv.store.by_id(wire) {
                    Some(ServerOccupant::Player(_)) => {
                        return Err(AttachmentError::UnsupportedHolder("player"));
                    }
                    None if self.level_dragon_part(lp, id).is_some() => {
                        return Err(AttachmentError::UnsupportedHolder("dragonpart"));
                    }
                    None => return Err(AttachmentError::MissingHolder),
                    Some(ServerOccupant::Entity(_)) => {}
                }
                let (key, family) =
                    level_entity_family(lp, id).ok_or(AttachmentError::MissingHolder)?;
                if lp
                    .common
                    .lv
                    .bodies
                    .attachment_lifetime_mut(family, key)
                    .is_none()
                {
                    return Err(AttachmentError::UnsupportedHolder(holder_family_name(
                        family,
                    )));
                }
            }
            if !self.common.entity_initialization.is_constructing(holder)
                && !self.attachment_entity_exists(lp, id)
            {
                return Err(AttachmentError::MissingHolder);
            }
            self.initialize_entity_on_access(lp, holder);
            let store = &lp.common.lv.store;
            attachment_compound(
                super::commands::entity_key_of(store, id)
                    .and_then(|key| store.raw(key))
                    .and_then(|tag| tag.get(ATTACHMENTS_KEY)),
            )?;
            return Ok(LocalAttachmentSlot::Entity(id));
        }
        if let mod_api::Holder::Player(uuid) = holder {
            if self.server.players.actor_uuid() == Some(uuid) {
                return Ok(LocalAttachmentSlot::ActingPlayer);
            }
            let conn = self
                .attachment_player_connection(lp, uuid)
                .ok_or(AttachmentError::MissingHolder)?;
            if self.server.players.conn_in_action(conn) {
                return Err(AttachmentError::MissingHolder);
            }
            return Ok(LocalAttachmentSlot::Guest(conn));
        }
        Ok(LocalAttachmentSlot::World)
    }
}

use sunrise_gameplay_common::game::side_ops::modapi::ModapiSideGameExt as _;

use sunrise_gameplay_common::game::entity_initialization_common::EntityInitializationCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "daily"]
    fn prune_entity_attachments_walks_attachments_with_zero_alloc_when_none_pruned() {
        use crate::game::native_entity_refs::tests::{
            prepare_entity_ticking_neighborhood, with_resident_game,
        };
        use std::collections::HashSet;
        use sunrise_core::position::ChunkPos;
        use sunrise_gameplay_common::game::{Dim, creatures::SpawnSite};

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let parked_dim_mob = game
                    .spawn_mob(
                        lp,
                        "minecraft:pig",
                        [2.5, 64.0, 2.5],
                        true,
                        SpawnSite::Plain,
                    )
                    .unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let live_mob = game
                    .spawn_mob(
                        lp,
                        "minecraft:pig",
                        [4.5, 64.0, 4.5],
                        true,
                        SpawnSite::Plain,
                    )
                    .unwrap();
                let gone = game.take_entity_id();
                for id in [live_mob, gone] {
                    game.common.entity_attachments.entry(id).or_default();
                }
                game.common
                    .entity_attachments
                    .entry(parked_dim_mob)
                    .or_default();

                assert!(!game.attachment_entity_exists(lp, parked_dim_mob));
                assert!(game.attachment_entity_exists(lp, live_mob));
                assert!(!game.attachment_entity_exists(lp, gone));

                game.prune_entity_attachments(lp);
                let survivors: HashSet<u32> =
                    game.common.entity_attachments.keys().copied().collect();
                assert_eq!(survivors, HashSet::from([live_mob, parked_dim_mob]));

                let ((), allocs) = sunrise_threads::allocation_count::measure(|| {
                    game.prune_entity_attachments(lp);
                });
                assert_eq!(allocs, 0);
            });
        });
    }
}
