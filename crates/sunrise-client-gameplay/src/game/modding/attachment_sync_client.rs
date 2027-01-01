//! Client-side synced attachment reception and index binding.
use crate::game::ClientGame;
use sunrise_mod_runtime::attachments::{Attachments, Holder};
use sunrise_protocol::attachment_sync::Message;

impl ClientGame<'_> {
    /// Apply an already decoded sync in play packet order, when its holder should exist.
    pub fn remote_attachment_sync(&mut self, lp: &mut crate::game::ClientTurn, message: Message) {
        let Some(remote) = self.client.remote.as_ref() else {
            return;
        };
        match message.holder {
            Holder::Entity(id) => {
                let id_i32 = id as i32;
                let known = id_i32 == remote.entity_id
                    || self.client.tracked_entity(id_i32).is_some()
                    || lp.common.lv.bodies.dragons.iter().any(|(_, d)| {
                        sunrise_gameplay_common::game::dragon_common::dragon_part_index(d.id, id)
                            .is_some()
                    });
                if !known {
                    log::warn!("Sunrise: received attachment sync for unknown entity {id}");
                    return;
                }
            }
            Holder::Player(uuid)
                if uuid != remote.profile() && remote.player_entity(uuid).is_none() =>
            {
                log::warn!("Sunrise: received attachment sync for unknown player {uuid:032x}");
                return;
            }
            _ => {}
        }
        let codec_context =
            sunrise_gameplay_common::game::side_ops::modapi::ModapiSideGameExt::side_attachment_codec_context(
                self, lp,
            );
        let remote = self.client.remote.as_mut().unwrap();
        let map = remote.attachments.entry(message.holder).or_default();
        if message.replace {
            map.replace_contents(Attachments::default());
        }
        for change in message.changes {
            map.apply_sync(change);
        }
        if let Holder::Entity(id) = message.holder {
            remote
                .general
                .attachments_arrived(id as i32, map, codec_context);
        }
        self.bind_remote_attachment(lp, message.holder);
    }

    /// Publish a synced copy once its scoped client holder can be named.
    pub(in crate::game) fn bind_remote_attachment(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        holder: Holder,
    ) {
        use mod_api::{AttachmentHolder as H, ChunkRef};
        let Some(remote) = &self.client.remote else {
            return;
        };
        let Some(level) = self.level(lp, &remote.level) else {
            return;
        };
        let scoped = match holder {
            Holder::Entity(id) => {
                let Some(entity) = self.client_entity_ref_by_wire(id) else {
                    return;
                };
                H::Entity(entity)
            }
            Holder::Player(uuid) => {
                let Some(player) = self.client_player_ref(uuid) else {
                    return;
                };
                H::Player(player)
            }
            Holder::Chunk(pos) => H::Chunk(ChunkRef::new(level, pos)),
            Holder::BlockEntity(pos) => {
                let Some(world) = self.client_view_world(lp, level) else {
                    return;
                };
                let Some(entity) =
                    sunrise_gameplay_common::game::native_block_entity_read::world_block_entity(
                        world, level, pos,
                    )
                else {
                    return;
                };
                H::BlockEntity(entity)
            }
            Holder::Level => H::Level(level),
            _ => return,
        };
        if let Some(map) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.attachments.get_mut(&holder))
            && !map.has_index_binding()
        {
            map.bind_index(
                self.common
                    .attachment_indexes
                    .entry(lp.common.lv.dim())
                    .or_default(),
                scoped,
            );
        }
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
