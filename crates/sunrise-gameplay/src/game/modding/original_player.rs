//! The old `ServerPlayer` retained across `restoreFrom`, independently of its replacement.
use super::Dim;
use mod_api::{
    ActiveEffect, AttachmentError, AttachmentStore, Attachments, Holder, InventoryView, LevelRef,
    OriginalPlayerAccess, PlayerExperience,
};
use std::sync::{Arc, Mutex};
use sunrise_core::nbt::Compound;
use sunrise_gameplay_common::game::player_state::{
    CloneScope, OriginalAttachmentSlot, ScopedPlayer,
};
use sunrise_items::equipment::Equipment;
use sunrise_items::items::ItemStack;
use sunrise_mod_runtime::attachments::{
    AttachmentBinding, AttachmentLoan, AttachmentStoreKey, AttachmentStoreWrite,
};

struct RetainedOriginalAttachments {
    slot: Arc<Mutex<OriginalAttachmentSlot>>,
    decode_context: sunrise_mod_runtime::attachments::SharedCodecContext,
}

impl RetainedOriginalAttachments {
    fn new(
        map: Attachments,
        decode_context: sunrise_mod_runtime::attachments::SharedCodecContext,
    ) -> Self {
        Self {
            slot: Arc::new(Mutex::new(OriginalAttachmentSlot::new(map))),
            decode_context,
        }
    }
}

impl AttachmentStore for RetainedOriginalAttachments {
    fn holds(
        &mut self,
        holder: Holder,
        key: &AttachmentStoreKey<'_>,
    ) -> Result<bool, AttachmentError> {
        mod_api::__private::validate_attachment_key(key)?;
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        AttachmentStore::holds(&mut slot.map, holder, key)
    }

    fn lend_decoded(
        &mut self,
        holder: Holder,
        key: &AttachmentStoreKey<'_>,
        read: AttachmentLoan<'_>,
    ) -> Result<(), AttachmentError> {
        mod_api::__private::validate_attachment_key(key)?;
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        AttachmentStore::lend_decoded(&mut slot.map, holder, key, read)
    }

    fn binding(
        &mut self,
        holder: Holder,
        key: &AttachmentStoreKey<'_>,
    ) -> Result<Option<AttachmentBinding>, AttachmentError> {
        mod_api::__private::validate_attachment_key(key)?;
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        AttachmentStore::binding(&mut slot.map, holder, key)
    }

    fn store(
        &mut self,
        holder: Holder,
        write: AttachmentStoreWrite<'_>,
    ) -> Result<(), AttachmentError> {
        mod_api::__private::validate_attachment_key(write.key())?;
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        slot.journal_current();
        AttachmentStore::store(&mut slot.map, holder, write)
    }

    fn discard(
        &mut self,
        holder: Holder,
        key: &AttachmentStoreKey<'_>,
    ) -> Result<(), AttachmentError> {
        mod_api::__private::validate_attachment_key(key)?;
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        slot.journal_current();
        AttachmentStore::discard(&mut slot.map, holder, key)
    }

    fn queue_sync(
        &mut self,
        holder: Holder,
        key: &AttachmentStoreKey<'_>,
    ) -> Result<(), AttachmentError> {
        mod_api::__private::validate_attachment_key(key)?;
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        slot.journal_current();
        AttachmentStore::queue_sync(&mut slot.map, holder, key)
    }

    fn decode_context(&mut self) -> sunrise_mod_runtime::attachments::SharedCodecContext {
        self.decode_context.clone()
    }
}

/// Pre-copy state of the original `ServerPlayer`, lent directly to `player_clone`.
pub struct RetainedOriginalPlayer {
    uuid: u128,
    position: [f64; 3],
    dimension: String,
    level: Option<LevelRef>,
    health: f32,
    experience: PlayerExperience,
    effects: Vec<ActiveEffect>,
    inventory: Vec<Option<ItemStack>>,
    armor: [Option<ItemStack>; 4],
    offhand: Option<ItemStack>,
    equipment: Equipment,
    persistent_data: Option<Compound>,
    attachments: RetainedOriginalAttachments,
}

impl OriginalPlayerAccess for RetainedOriginalPlayer {
    fn uuid(&self) -> u128 {
        self.uuid
    }

    fn position(&self) -> [f64; 3] {
        self.position
    }

    fn dimension(&self) -> &str {
        &self.dimension
    }

    fn level(&self) -> Option<LevelRef> {
        self.level
    }

    fn health(&self) -> f32 {
        self.health
    }

    fn experience(&self) -> PlayerExperience {
        self.experience
    }

    fn effects(&self) -> &[ActiveEffect] {
        &self.effects
    }

    fn with_inventory(&self, read: &mut dyn for<'a> FnMut(InventoryView<'a>)) {
        sunrise_gameplay_common::game::native_server::lend_inventory_view(
            &self.inventory,
            &self.armor,
            &self.offhand,
            &self.equipment,
            read,
        );
    }

    fn persistent_data(&self) -> Option<&Compound> {
        self.persistent_data.as_ref()
    }

    fn attachments(&mut self) -> &mut dyn AttachmentStore {
        &mut self.attachments
    }
}

impl crate::game::ServerGame<'_> {
    /// Make the callback's player addressable without publishing it in a level's player list
    /// or entity table. This also covers construction and the post-clone set-spawn event.
    pub fn with_cloning_player<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        scope: CloneScope,
        run: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        let guest = self.command_guest(conn)?;
        let identity = ScopedPlayer {
            uuid: guest.uuid,
            conn,
            entity: matches!(scope, CloneScope::LendBody).then_some(guest.entity_id as u32),
        };
        self.common.player_state.cloning_players.push(identity);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(self, lp)));
        self.common.player_state.cloning_players.pop();
        match result {
            Ok(result) => Some(result),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    /// Common `ServerPlayer.restoreFrom` boundary for death respawn (`was_death = true`)
    /// and End credits return (`was_death = false`).
    ///
    /// Expects old-player removal/menu-close work to have completed against the old state
    /// and the destination level to be admitted. Copies eligible
    /// attachments into a fresh replacement map unconditionally, retains the old player
    /// when `player_clone` is listened, assigns the replacement's destination dimension
    /// without placing it, reinitializes the replacement `ServerPlayer`, and dispatches
    /// `player_clone` with both holders journaled to `host.transaction`; without `hooks` (recovery) no mod code runs.
    pub(in crate::game::server_side) fn restore_cloned_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        removed: &mut crate::game::server_side::respawn_scope::RemovedPlayer,
        destination: Dim,
        hooks: bool,
        restore_replacement: impl FnOnce(
            &mut sunrise_sim::lan::guest::Guest,
            &mut sunrise_sim::lan::PlayerParts<'_>,
            &mut sunrise_sim::lan::BodyParts<'_>,
            &mut sunrise_sim::lan::ProgressParts<'_>,
            &mut sunrise_sim::lan::ModeParts<'_>,
        ),
        after_clone: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) -> bool {
        let (conn, was_death) = (removed.conn, removed.was_death);
        let Some((uuid, name, key)) = self
            .command_guest(conn)
            .map(|g| (g.uuid, g.name.clone(), g.player))
        else {
            return false;
        };
        debug_assert!(
            self.transactions.is_empty(),
            "respawn must not replace an open journal's player"
        );
        let mut original = if hooks {
            let _ = self.with_cloning_player(lp, conn, CloneScope::Constructing, |game, lp| {
                game.reinitialize_server_player(lp, uuid, conn);
            });
            let previous = self.place_retained_attachments(lp, removed, key, uuid);
            self.retain_original_player(lp, conn, previous)
        } else {
            None
        };
        // NeoForge's clone keeps only the `PlayerPersisted` part of a mod's saved compound.
        self.keep_only_player_persisted(conn);
        if self
            .install_guest_body(conn, |g, _, _| g.dimension = destination.id().to_owned())
            .is_none()
            || self
                .restore_replacement_record(conn, restore_replacement)
                .is_none()
        {
            return false;
        }
        if was_death && let Some(portal) = self.guest_portal(conn) {
            *portal = Default::default();
        }
        self.with_cloning_player(lp, conn, CloneScope::LendBody, |game, lp| {
            if let Some(original) = &mut original {
                game.transactions
                    .push_retained_original(Arc::clone(&original.attachments.slot));
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.native_player_clone(
                        lp,
                        uuid,
                        &name,
                        was_death,
                        mod_api::OriginalPlayer::new(original),
                    );
                }));
                game.transactions.pop_retained_original();
                if let Err(panic) = result {
                    std::panic::resume_unwind(panic);
                }
            }
            if hooks {
                after_clone(game, lp);
            }
        })
        .is_some()
    }

    /// Run the replacement's restore over its row and its whole record (items, body, progression).
    fn restore_replacement_record(
        &mut self,
        conn: u32,
        restore: impl FnOnce(
            &mut sunrise_sim::lan::guest::Guest,
            &mut sunrise_sim::lan::PlayerParts<'_>,
            &mut sunrise_sim::lan::BodyParts<'_>,
            &mut sunrise_sim::lan::ProgressParts<'_>,
            &mut sunrise_sim::lan::ModeParts<'_>,
        ),
    ) -> Option<()> {
        let host = self.server.lan.as_mut()?;
        let key = host.hub.guest(conn)?.player;
        let (record, attachments) = self.server.players.record_and_attachments_mut(key)?;
        let (mut player, mut body, mut progress, mut mode) = record.all(attachments);
        host.hub.update_guest(conn, |g| {
            restore(g, &mut player, &mut body, &mut progress, &mut mode)
        })
    }

    /// `ServerPlayer.restoreFrom`: retain the old player's state before replacing any data.
    pub fn retain_original_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
        detached_attachments: Attachments,
    ) -> Option<RetainedOriginalPlayer> {
        if !mod_api::__private::listened(mod_api::HookId::PlayerClone) {
            return None;
        }
        let guest = self.command_guest_read(lp, conn)?;
        let items = guest.player.items;
        Some(RetainedOriginalPlayer {
            uuid: guest.uuid,
            position: guest.position(),
            dimension: guest.dimension.clone(),
            level: self.level(lp, &guest.dimension),
            health: guest.body.body.health(),
            experience: PlayerExperience::from(mod_api::__private::built::PlayerExperience {
                level: guest.progress.experience.level,
                progress: guest.progress.experience.progress,
                total: guest.progress.experience.total,
            }),
            effects: guest
                .progress
                .effects
                .list
                .iter()
                .map(sunrise_gameplay_common::game::native_living_body::active_effect)
                .collect(),
            inventory: items.inventory.to_vec(),
            armor: items.armor.clone(),
            offhand: items.offhand.clone(),
            equipment: items.equipment.clone(),
            persistent_data: super::native_player_persistent_data::persistent_data_compound(
                guest.progress.data.persistent.as_ref(),
            )
            .cloned(),
            attachments: RetainedOriginalAttachments::new(
                detached_attachments,
                self.attachment_codec_context(lp),
            ),
        })
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
