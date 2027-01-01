//! Per-dimension attachment indexes, retained independently of level swaps.

use super::Dim;
use mod_api::{AttachmentHolder, ChunkRef, EntityId, EntityRef, Incarnation, LevelRef};
use std::sync::Arc;
use sunrise_gameplay_common::game::{CommonLevel, attachment_indexes::Indexes};
use sunrise_mod_runtime::attachments::{
    AttachmentLifetime, Holder, observer::IndexedAttachmentObserver,
};

mod players;

impl crate::game::ServerGame<'_> {
    /// Publish saved contents only when an authoritative entity owns their lifetime.
    pub(in crate::game::server_side) fn bind_saved_entity_attachments(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        slot: &mut AttachmentLifetime,
    ) {
        if !self.native_authoritative() {
            return;
        }
        let Some(entity_id) = EntityId::new(id) else {
            return;
        };
        let Some(level) = self.level(lp, lp.common.lv.dim().id()) else {
            return;
        };
        let Some(map) = self
            .common
            .entity_attachments
            .get_mut(&id)
            .filter(|map| map.has_index_entries())
        else {
            return;
        };
        let index = self
            .common
            .attachment_indexes
            .entry(lp.common.lv.dim())
            .or_default();
        slot.bind(
            map,
            index,
            AttachmentHolder::Entity(EntityRef::new(
                level.epoch(),
                entity_id,
                Incarnation::ENTITY,
            )),
        );
    }
}

/// Publish the level's saved maps before listeners observe its load.
pub fn bind_level_attachments(indexes: &mut Indexes, lv: &mut CommonLevel, level: LevelRef) {
    let index = indexes.entry(lv.dim()).or_default();
    lv.world
        .attachments
        .bind_index(index, AttachmentHolder::Level(level));
    lv.world
        .chunks
        .observe_attachments(Arc::new(IndexedAttachmentObserver::new(
            index,
            move |holder| match holder {
                Holder::Chunk(pos) => Some(AttachmentHolder::Chunk(ChunkRef::new(level, pos))),
                _ => None,
            },
        )));
    lv.world
        .block_entities
        .observe_attachments(Arc::new(IndexedAttachmentObserver::new(
            index,
            move |identity: sunrise_level::block_entities::BlockEntityIdentity| {
                Some(AttachmentHolder::BlockEntity(
                    mod_api::__private::game::block_entity_ref(
                        level,
                        identity.position,
                        identity.generation,
                    ),
                ))
            },
        )));
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
