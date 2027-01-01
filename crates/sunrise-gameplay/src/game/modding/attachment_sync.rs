//! Attachment sync (docs/modding/src/how-to/native-mods.md, "Server attachments"): the server
//! sends the synced values of the holders a level pass lent to mods, and whole
//! snapshots to the players who started seeing a holder; a client keeps them.
//!
//! The channel is an engine declaration in the negotiated payload table
//! (`raw_payloads::engine`): a message goes only to a player whose connection offered it
//! and who sees the holder. It is prepared against the current epoch and published at
//! the root commit, in order with the player's other packets.
use crate::game::ServerGame;
use mod_api::{PayloadBytes, PayloadId, PayloadSendError};
use sunrise_mod_runtime::attachments::{Attachments, Holder, attachment_sync_watermark};
use sunrise_protocol::attachment_sync::{self, Message};
use sunrise_sim::lan::{
    conn::PlayerSender,
    entity::{project_attachment_sync, report_attachment_sync_refusal},
    hub::AttachmentSnapshot,
};
use sunrise_sim::raw_payloads::Endpoint;

impl ServerGame<'_> {
    /// The messages that give a player `holder`'s synced attachments whole: its
    /// own, and for a chunk those of its block entities. A player holder with
    /// none still gives one, to drop what the client holds.
    pub fn attachment_snapshot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        holder: Holder,
    ) -> Vec<Message> {
        let codec_context = self.server_attachment_codec_context(lp);
        let changes = match holder {
            // Read in place: a chunk lent to a mod is copied and saved.
            Holder::Chunk([x, z]) => lp
                .common
                .lv
                .world
                .chunks
                .get(&(x, z))
                .and_then(|chunk| chunk.saved.as_ref())
                .map(|extras| {
                    extras.attachments.synced(project_attachment_sync(
                        holder,
                        codec_context.clone(),
                        true,
                    ))
                }),
            // Read in place: lending the map would give the entity one.
            Holder::Entity(id) => self.common.entity_attachments.get(&id).map(|map| {
                map.synced(project_attachment_sync(holder, codec_context.clone(), true))
            }),
            _ => self
                .attachment_map_read(lp, holder)
                .ok()
                .flatten()
                .map(|map| {
                    map.synced(project_attachment_sync(holder, codec_context.clone(), true))
                }),
        }
        .unwrap_or_default();
        let mut holders = vec![(holder, changes)];
        if let Holder::Chunk([x, z]) = holder {
            holders.extend(
                lp.common
                    .lv
                    .world
                    .block_entities
                    .chunk_attachments(x, z)
                    .into_iter()
                    .map(|((x, y, z), map)| {
                        let holder = Holder::BlockEntity([x, y, z]);
                        (
                            holder,
                            map.synced(project_attachment_sync(
                                holder,
                                codec_context.clone(),
                                true,
                            )),
                        )
                    }),
            );
        }
        holders
            .into_iter()
            .filter(|(holder, changes)| !changes.is_empty() || matches!(holder, Holder::Player(_)))
            .map(|(holder, changes)| Message {
                holder,
                replace: true,
                changes,
            })
            .collect()
    }

    /// The holders players started seeing are sent whole to them, in the pass
    /// of the level they are in (another's stay queued), then the block
    /// entities a piston landed whole to the players who see them, then the
    /// accepted updates since the last pass to the players who see those holders.
    pub(in crate::game) fn flush_attachment_sync(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let landings = std::mem::take(&mut lp.common.lv.world.attachment_landings);
        let snapshots = self
            .server
            .lan
            .as_mut()
            .map(|host| std::mem::take(&mut host.hub.attachment_snapshots))
            .unwrap_or_default();
        // Colliders: the changes first, to those who already track the entity; the players who
        // just started to are sent the whole collider below instead.
        let fresh = Self::fresh_collider_pairs(
            &snapshots
                .iter()
                .map(|s| (s.player, s.holder))
                .collect::<Vec<_>>(),
        );
        if self.server.lan.is_some() {
            self.flush_collider_sync(lp, &fresh);
        }
        let mut delta_cutoffs = sunrise_core::fast_hash::FxHashMap::default(); // LOOKUP
        for snapshot in snapshots {
            let AttachmentSnapshot {
                player,
                holder,
                paired_sync_from,
            } = snapshot;
            let collider_entity = match holder {
                Holder::Entity(id) => Some(id),
                _ => None,
            };
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            let hub = &mut host.hub;
            let Some(guest) = hub.online_players().find(|g| g.uuid == player) else {
                continue;
            };
            // Each channel is its own: a peer with only the collider channel still gets the
            // collider.
            let reads = guest.negotiated_attachment_sync();
            let reads_collider = collider_entity.is_some() && guest.negotiated_collider_sync();
            if !reads && !reads_collider {
                continue;
            }
            if guest.dimension != lp.common.lv.dim().id() {
                hub.attachment_snapshots.push(snapshot);
                continue;
            }
            // Both non-player entities' (`Holder::Entity`) and tracked players'
            // (`Holder::Player`) initial non-empty synced attachments were already sent
            // atomically inside `ServerEntity::pairing`'s `BundleDelimiter` bundle; keep
            // `Holder::Entity` snapshots here for collider sync only. The recipient's own
            // `Holder::Player(uuid)` from `send_level_info` still sends with `replace: true`
            // even when empty, clearing stale replica fields on join or respawn.
            if reads {
                if let Some((paired, from)) = paired_sync_from {
                    delta_cutoffs.insert((player, paired), from);
                } else if !matches!(holder, Holder::Entity(_)) {
                    delta_cutoffs.insert((player, holder), attachment_sync_watermark());
                }
            }
            let messages = if reads && !matches!(holder, Holder::Entity(_)) {
                self.attachment_snapshot(lp, holder)
            } else {
                Vec::new()
            };
            let sender = self
                .server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == player))
                .map(|guest| guest.sender.clone());
            if let Some(sender) = sender {
                for message in &messages {
                    self.send_attachment_sync(lp, std::slice::from_ref(&sender), message);
                }
                if let (true, Some(id)) = (reads_collider, collider_entity) {
                    self.send_collider_snapshot(lp, &sender, id);
                }
            }
        }
        // A landed block entity is a new holder: what its clients held of it
        // went with their moving piston's copy.
        for holder in landings {
            let senders = self.server.lan.as_ref().map_or_else(Vec::new, |host| {
                host.hub.attachment_recipients(lp.lv.hub_level(), holder)
            });
            if senders.is_empty() {
                continue;
            }
            for message in self.attachment_snapshot(lp, holder) {
                self.send_attachment_sync(lp, &senders, &message);
            }
        }
        let syncs = std::mem::take(&mut lp.common.lv.world.attachment_syncs);
        if syncs.is_empty() {
            return;
        }
        let mut recipients = Vec::new();
        let mut ordered = Vec::new();
        let codec_context = self.server_attachment_codec_context(lp);
        for holder in syncs {
            if !self
                .attachment_map_read(lp, holder)
                .ok()
                .flatten()
                .is_some_and(Attachments::has_pending_sync)
            {
                continue;
            }
            let senders: Vec<_> = self
                .server
                .lan
                .as_ref()
                .into_iter()
                .flat_map(|host| {
                    host.hub
                        .attachment_recipient_rows(lp.lv.hub_level(), holder)
                })
                .map(|guest| (guest.uuid, guest.sender.clone()))
                .collect();
            let Ok(map) =
                self.attachment_map_quiet(lp, holder, mod_api::AttachmentAccess::Existing)
            else {
                continue;
            };
            if senders.is_empty() {
                map.discard_sync_changes();
                continue;
            }
            if !matches!(holder, Holder::BlockEntity(_)) {
                let index = recipients.len();
                recipients.push((holder, senders));
                ordered.extend(
                    map.take_ordered_sync()
                        .into_iter()
                        .map(|change| (index, change)),
                );
                continue;
            }
            let changes = map.take_sync_changes(project_attachment_sync(
                holder,
                codec_context.clone(),
                false,
            ));
            if changes.is_empty() {
                continue;
            }
            let message = Message {
                holder,
                replace: false,
                changes,
            };
            self.send_attachment_sync(lp, senders.iter().map(|(_, sender)| sender), &message);
        }
        // Do not merge unrelated writes into one frame: project and send each
        // accepted update in its original order, even across different holders.
        ordered.sort_unstable_by_key(|(_, change)| change.order());
        for (index, pending) in ordered {
            let (holder, senders) = &recipients[index];
            let order = pending.order();
            let mut senders = senders
                .iter()
                .filter(|(player, _)| {
                    delta_cutoffs
                        .get(&(*player, *holder))
                        .is_none_or(|from| order >= *from)
                })
                .map(|(_, sender)| sender)
                .peekable();
            if senders.peek().is_none() {
                continue;
            }
            let Some(change) = pending.project(project_attachment_sync(
                *holder,
                codec_context.clone(),
                false,
            )) else {
                continue;
            };
            self.send_attachment_sync(
                lp,
                senders,
                &Message {
                    holder: *holder,
                    replace: false,
                    changes: vec![change],
                },
            );
        }
    }

    /// Queue `message` for each of `senders` through the negotiated transport. A peer
    /// that has the channel absent, or is between epochs, is sent nothing and that is no
    /// error. Every other refusal is named in the log: a message
    /// past the connection's frame limits or one that cannot be written is not sent and the
    /// player stays joined; a full outgoing queue closes the connection, as a full queue
    /// did before, since the replica would miss the update.
    fn send_attachment_sync<'sender>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        senders: impl IntoIterator<Item = &'sender PlayerSender>,
        message: &Message,
    ) {
        let mut senders = senders.into_iter().peekable();
        if senders.peek().is_none() {
            return;
        }
        let body = match attachment_sync::encode_retaining(message, |change, error| {
            report_attachment_sync_refusal(
                message.holder,
                format_args!(
                    "{}:{}: {error}",
                    change.namespace.to_string_lossy(),
                    change.name.to_string_lossy()
                ),
            );
        }) {
            Ok(Some(body)) => Ok(body),
            Ok(None) => return,
            Err(error) => Err(error.to_string()),
        };
        for sender in senders {
            let Err(error) = self.queue_attachment_sync(lp, sender, &body) else {
                continue;
            };
            if !refused(&error) {
                continue;
            }
            log::warn!(
                "Sunrise: attachment sync for {:?} not sent: {error:?}",
                message.holder
            );
            if matches!(error, PayloadSendError::Backpressure) {
                sender.close();
            }
        }
    }

    /// Queue one encoded message (or its encoding failure) for one connection: the
    /// transport's typed answer, `FrameTooLarge` past the connection's frame limits.
    fn queue_attachment_sync(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        sender: &PlayerSender,
        body: &Result<Vec<u8>, String>,
    ) -> Result<(), PayloadSendError> {
        let body = body
            .as_ref()
            .map_err(|reason| PayloadSendError::EncodeFailed(reason.clone()))?;
        self.queue_current_payload(
            lp,
            Endpoint::server(sender.clone()),
            &PayloadId(attachment_sync::CHANNEL.into()),
            PayloadBytes(body.clone()),
        )
        .map(|_| ())
    }
}

/// Whether a send error is a refusal to name, not a peer without the channel or a
/// connection between epochs.
fn refused(error: &PayloadSendError) -> bool {
    !matches!(
        error,
        PayloadSendError::UnsupportedPeer(_)
            | PayloadSendError::NotNegotiated
            | PayloadSendError::WrongProtocol(_)
            | PayloadSendError::StaleEpoch
            | PayloadSendError::Disconnected
    )
}

use sunrise_gameplay_common::game::payload_transport::PayloadTransportGameExt1 as _;
