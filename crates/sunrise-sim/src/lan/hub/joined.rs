//! Entities that join a level between tracking passes (`ChunkMap.addEntity`): admitted at their add point or a delivery point via K9 admission.
use super::{
    GuestTrack, Hub, HubSource, HubWorld, StackEncoder, StorePass, WorldTrackSource,
    attachments_of, entity_type, levels::HubLevelId,
};
use crate::lan::{
    Body, PlayerBodies,
    entity::{RowKey, TrackSource},
    guest::Guest,
    player_record::PlayerBody,
    track::{LevelAtRest, TrackOrder, TrackOutput, TrackingView},
};
use sunrise_mod_runtime::attachments::{Attachments, Holder};

impl Hub {
    /// `ChunkMap.addEntity` for late arrivals on a store-backed level (`keys` in admission order); it also sends queued removals, so call it after the events they follow.
    pub fn note_joined_in_store(
        &mut self,
        level: HubLevelId,
        pass: StorePass<'_, '_>,
        keys: &[RowKey],
        entity_attachments: Option<&crate::fast_hash::FxHashMap<u32, Attachments>>, // LOOKUP
        players: &mut impl PlayerBodies,
    ) {
        self.levels[level].store_backed = true;
        if keys.is_empty() && pass.stream.is_empty() {
            return;
        }
        let StorePass {
            order,
            stream,
            rest,
            world,
        } = pass;
        self.note_joined_with_order(
            level,
            order,
            stream,
            rest,
            HubWorld::Store(world),
            keys,
            entity_attachments,
            players,
        );
    }

    /// `ChunkMap.addEntity` at a store-backed add point: rows and pairings of `keys` (in order) go to `view`'s sink, undelivered. Unless `watched`, no guest is scanned and every key only gets its row.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_joined_in_store(
        &mut self,
        level: HubLevelId,
        view: &mut TrackingView<'_, PlayerBody>,
        world: &mut dyn WorldTrackSource<'_>,
        keys: &[RowKey],
        watched: bool,
        players: &impl PlayerBodies,
    ) {
        self.levels[level].store_backed = true;
        if keys.is_empty() {
            return;
        }
        let mut riders = std::mem::take(&mut self.track_riders);
        let mut outs = std::mem::take(&mut self.entity_out);
        let mut viewer_meta = std::mem::take(&mut self.track_viewer_conns);
        let mut no_views: [Vec<Body>; 0] = [];
        let dimension = self.row(level).key.id();
        let viewers = if watched {
            self.fill_rider_wires(players, &mut riders);
            self.fill_level_viewers(dimension, false, &mut viewer_meta, &mut outs);
            let (viewers, _) = self.guests.tracking_viewers_and_views(
                |g: &Guest| g.watches_level(dimension),
                outs.iter_mut(),
                false,
                false,
                (dimension, &mut no_views),
                players,
            );
            viewers
        } else {
            riders.clear();
            riders.extend(self.console_rider);
            viewer_meta.clear();
            Vec::new()
        };
        debug_assert_eq!(viewer_meta.len(), viewers.len());
        {
            let mut no_guests: [GuestTrack; 0] = [];
            let mut source = HubSource {
                world: HubWorld::Store(world),
                players,
                guests: &mut no_guests,
                riders: &riders,
                stacks: StackEncoder {
                    sync: &self.sync,
                    ids: &self.item_ids,
                    items: &self.encoder.items,
                },
            };
            let row = &mut self.levels[level].entities;
            row.range_percent = Some(self.entity_range_percent);
            let (types, sync) = (&mut self.entity_types, &self.sync);
            row.admit_k9_keys(
                view,
                keys,
                &mut source,
                &viewers,
                &viewer_meta,
                false,
                |kind, custom| entity_type(types, sync, kind, custom),
            );
        }
        drop(viewers);
        self.track_riders = riders;
        self.track_viewer_conns = viewer_meta;
        self.entity_out = outs;
    }

    /// `ChunkMap.addEntity` for late arrivals on a standalone level: `keys` are `source`'s admitted rows in order.
    pub fn note_joined(
        &mut self,
        level: HubLevelId,
        keys: &[RowKey],
        source: &mut impl TrackSource,
        entity_attachments: Option<&crate::fast_hash::FxHashMap<u32, Attachments>>, // LOOKUP
        players: &mut impl PlayerBodies,
    ) {
        if keys.is_empty() {
            return;
        }
        if self.levels[level].is_store_backed() {
            self.missing_store_pass(level);
            return;
        }
        let mut order = std::mem::take(&mut self.levels[level].standalone_order);
        let mut stream = std::mem::take(&mut self.levels[level].standalone_stream);
        let rest = LevelAtRest::assert_at_rest(0).expect("hub level tracker at rest");
        self.note_joined_with_order(
            level,
            &mut order,
            &mut stream,
            &rest,
            HubWorld::Standalone(source),
            keys,
            entity_attachments,
            players,
        );
        self.levels[level].standalone_order = order;
        self.levels[level].standalone_stream = stream;
    }

    /// Admits `keys`, then publishes the whole stream in order to the level's guests and remote viewers; remote views start the arrivals in their next capped visibility pass.
    #[allow(clippy::too_many_arguments)]
    fn note_joined_with_order(
        &mut self,
        level: HubLevelId,
        order: &mut TrackOrder<PlayerBody>,
        stream: &mut Vec<TrackOutput>,
        rest: &LevelAtRest,
        mut world: HubWorld<'_, '_>,
        keys: &[RowKey],
        entity_attachments: Option<&crate::fast_hash::FxHashMap<u32, Attachments>>, // LOOKUP
        players: &mut impl PlayerBodies,
    ) {
        self.apply_pending_k9_removals(level, order, rest);
        let consult_client_tracker = matches!(world, HubWorld::Standalone(_));
        let mut riders = std::mem::take(&mut self.track_riders);
        self.fill_rider_wires(&*players, &mut riders);
        let dimension = self.row(level).key.id();
        let watches = |g: &Guest| g.watches_level(dimension);
        let mut outs = std::mem::take(&mut self.entity_out);
        let mut views = self.view_outs(level);
        let mut viewer_meta = std::mem::take(&mut self.track_viewer_conns);
        self.fill_level_viewers(dimension, !views.is_empty(), &mut viewer_meta, &mut outs);
        let (mut viewers, player_attachments) = self.guests.tracking_viewers_and_views(
            watches,
            outs.iter_mut(),
            false,
            self.sync_attachments,
            (dimension, &mut views),
            &*players,
        );
        debug_assert_eq!(viewer_meta.len(), viewers.len());
        let attachment_lookup =
            |holder: Holder| attachments_of(holder, &player_attachments, entity_attachments);
        let attachments: Option<&crate::lan::entity::InitialAttachmentLookup<'_>> =
            self.sync_attachments.then_some(&attachment_lookup);
        {
            let mut no_guests: [GuestTrack; 0] = [];
            let mut source = HubSource {
                world: world.reborrow(),
                players: &*players,
                guests: &mut no_guests,
                riders: &riders,
                stacks: StackEncoder {
                    sync: &self.sync,
                    ids: &self.item_ids,
                    items: &self.encoder.items,
                },
            };
            let row = &mut self.levels[level].entities;
            row.range_percent = Some(self.entity_range_percent);
            let (types, sync) = (&mut self.entity_types, &self.sync);
            row.admit_k9_batch(
                order,
                stream,
                rest,
                keys,
                &mut source,
                &self.attachment_codec_context,
                &mut viewers,
                &viewer_meta,
                attachments,
                consult_client_tracker,
                |kind, custom| entity_type(types, sync, kind, custom),
            );
        }
        drop(viewers);
        drop(player_attachments);
        self.drain_retired_k9(order);
        self.track_riders = riders;
        self.track_viewer_conns = viewer_meta;
        self.send_level_outputs(level, &mut outs, views);
        self.entity_out = outs;
    }
}
