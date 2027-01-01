//! Ordered guests with indexes for connection and exact player identity.
use super::{
    GuestLink, PlayerBodies, PlayerSlab,
    bodies::{BodyDirectory, BodyPose, BodyResolution, PlayerBodyId},
    guest::Guest,
};
use crate::fast_hash::FxHashMap;
use std::ops::Deref;

/// Collection-owned mutation keeps identity and material-body indexes current.
/// Ordinary state writes compare only the indexed fields; membership or key
/// changes rebuild indexes while preserving join order and first-match lookup.
#[derive(Default)]
pub struct GuestList {
    rows: Vec<Guest>,
    bodies: BodyDirectory,
    simulation: Vec<usize>,
    connections: FxHashMap<u32, usize>,        // LOOKUP
    identities: FxHashMap<(u128, u32), usize>, // LOOKUP
    /// Block positions currently viewed through an open block-backed mod menu, mapped to row
    /// indexes in join order so external container writes can skip unviewed blocks in O(1).
    block_mod_menus: FxHashMap<crate::block_entities::Pos, Vec<usize>>, // LOOKUP
}
impl GuestList {
    /// The row index of the guest admitted as exactly this connection incarnation.
    pub fn index_of_incarnation(&self, conn: super::track::ConnIncarnation) -> Option<usize> {
        self.rows
            .iter()
            .position(|guest| guest.incarnation() == conn)
    }

    /// The guest admitted as exactly this connection incarnation.
    pub fn by_incarnation(&self, conn: super::track::ConnIncarnation) -> Option<&Guest> {
        self.index_of_incarnation(conn).map(|i| &self.rows[i])
    }

    /// Edit one row without lending a mutable row or slice outside this call.
    /// Indexed-key changes are published before the caller can use the list
    /// again, including when the callback unwinds. Ordinary state writes do
    /// not scan the collection or rebuild its indexes.
    pub fn update<T>(&mut self, index: usize, update: impl FnOnce(&mut Guest) -> T) -> T {
        let before = index_fields(&self.rows[index]);
        let before_block_menu = block_mod_menu_pos(&self.rows[index]);
        let edit = Edit {
            list: self,
            index,
            before,
            before_block_menu,
        };
        update(&mut edit.list.rows[index])
    }

    /// Edit the first guest for a connection using the indexed lookup.
    pub fn update_connection<T>(
        &mut self,
        conn: u32,
        update: impl FnOnce(&mut Guest) -> T,
    ) -> Option<T> {
        let index = self.connection_index(conn)?;
        Some(self.update(index, update))
    }

    /// Edit rows in join order, through the same bounded mutation scope.
    pub fn update_all(&mut self, mut update: impl FnMut(&mut Guest)) {
        for index in 0..self.rows.len() {
            self.update(index, &mut update);
        }
    }

    /// Borrow only the tracker and its read-only view inputs for a tracking pass. The predicate cannot mutate indexed keys, and no whole mutable guest escapes. Then the clients that view level `views.0` from another (#3716, `viewed_levels::entities`), each with its view's tracker, chunks and areas and one of `views.1`, in the guests' order. Also borrows each guest's non-empty attachments map by entity id so tracked players pair with their `Holder::Player` snapshot lazily.
    pub(super) fn tracking_viewers_and_views<'a>(
        &'a mut self,
        visible: impl Fn(&Guest) -> bool,
        outputs: impl IntoIterator<Item = &'a mut Vec<super::Body>>,
        take_moved: bool,
        sync_attachments: bool,
        (dimension, views): (&str, &'a mut [Vec<super::Body>]),
        players: &'a impl PlayerBodies,
    ) -> (
        Vec<super::entity::Viewer<'a>>,
        crate::fast_hash::FxHashMap<i32, (u128, &'a sunrise_mod_runtime::attachments::Attachments)>, // LOOKUP
    ) {
        use super::viewed_levels::entities::tracks_view;
        let viewing = !views.is_empty();
        let attachments_negotiated = sync_attachments
            && self
                .rows
                .iter()
                .any(|g| visible(g) && g.negotiated_attachment_sync());
        let (mut outputs, mut views) = (outputs.into_iter(), views.iter_mut());
        let mut viewers = Vec::with_capacity(outputs.size_hint().0 + views.len());
        let mut player_attachments = crate::fast_hash::FxHashMap::default(); // LOOKUP
        for g in self.rows.iter_mut() {
            let mode = players
                .mode_view(g.player)
                .expect(super::player_parts::NO_RECORD);
            let (spectator, sunrise) = (mode.spectator(), g.is_sunrise());
            let is_visible = visible(g);
            let general_entity = is_visible && g.negotiated_general_entity();
            let attachment_sender =
                (attachments_negotiated && is_visible && g.negotiated_attachment_sync())
                    .then(|| g.sender.clone());
            if attachments_negotiated
                && let Some(map) = players
                    .attachments(g.player)
                    .filter(|map| map.has_index_entries())
            {
                player_attachments.insert(g.entity_id, (g.uuid, &**map));
            }
            let (chunks, sources, far, tracker, out, moved) = if is_visible {
                let Some(out) = outputs.next() else {
                    continue;
                };
                let moved = take_moved && std::mem::take(&mut g.moved);
                let far = &g.viewed.own.sources[..];
                (&g.sent_chunks, None, far, &mut g.tracker, out, moved)
            } else if viewing && tracks_view(g, dimension) {
                let (Some(out), Some(view)) = (views.next(), g.viewed.views.get_mut(dimension))
                else {
                    continue;
                };
                // Its own entity is not in the level: every pair is checked each tick.
                (
                    &view.sent,
                    Some(&view.sources[..]),
                    &[][..],
                    &mut view.tracker,
                    out,
                    true,
                )
            } else {
                continue;
            };
            viewers.push(super::entity::Viewer {
                entity_id: g.entity_id,
                spectator,
                permission: mode.permission,
                sunrise,
                general_entity,
                attachment_sender,
                moved,
                position: players
                    .body_view(g.player)
                    .expect(super::player_parts::NO_RECORD)
                    .body
                    .position(),
                view_distance: g.view_distance,
                chunks,
                sources,
                far,
                tracker,
                out,
            });
        }
        (viewers, player_attachments)
    }

    /// Borrow only queued packets, without exposing the guest's indexed fields.
    pub fn inbox_mut(
        &mut self,
        index: usize,
    ) -> Option<&mut std::collections::VecDeque<super::guest::InboxItem>> {
        Some(&mut self.rows.get_mut(index)?.inbox)
    }

    /// Borrow only the stored menu items at this collection index.
    pub fn native_menu_mut(
        &mut self,
        index: usize,
    ) -> Option<&mut [Option<crate::items::ItemStack>]> {
        Some(&mut self.rows.get_mut(index)?.native_menu)
    }

    /// Borrow a body without exposing the guest's indexed fields or row replacement.
    pub fn motion_mut<'a>(
        &mut self,
        conn: u32,
        players: &'a mut impl PlayerBodies,
    ) -> Option<&'a mut crate::motion::PlayerMotion> {
        let index = self.connection_index(conn)?;
        players
            .body_parts(self.rows[index].player)?
            .body
            .into_motion_mut()
    }

    /// Reorder rows without exposing a mutable slice.
    pub fn swap(&mut self, a: usize, b: usize) {
        self.rows.swap(a, b);
        self.reindex();
    }

    pub fn connection_index(&self, conn: u32) -> Option<usize> {
        self.connections.get(&conn).copied()
    }

    /// The roster row of exactly this body, never a body that a respawn replaced.
    pub fn body_index(&self, id: PlayerBodyId) -> Option<usize> {
        let slot = self.connection_index(id.conn())?;
        (PlayerBodyId::of(self.rows.get(slot)?) == id).then_some(slot)
    }

    pub fn resolve_body(&self, id: PlayerBodyId) -> BodyResolution {
        if let Some(index) = self.body_index(id) {
            BodyResolution::Resident(index)
        } else if self.bodies.is_retained(id) {
            BodyResolution::Retained
        } else {
            BodyResolution::Gone
        }
    }

    /// The body the connection's listener holds: a retained one between a respawn's removal and its adoption.
    pub fn listener_body(&self, conn: u32) -> Option<PlayerBodyId> {
        self.bodies.listener_body(conn)
    }

    /// `ServerLevel.removePlayerImmediately` for a respawn: the listener keeps the old body and the row starts a fresh one.
    pub fn retain_body(&mut self, index: usize, pose: BodyPose) -> PlayerBodyId {
        let id = self.bodies.retain(&mut self.rows[index], pose);
        self.reindex();
        id
    }

    /// `handleClientCommand` taking the body `PlayerList.respawn` returned: the listener moves to the row's body.
    pub fn adopt_body(&mut self, index: usize) {
        let _ = self.bodies.adopt(&self.rows[index]);
    }

    pub fn retained_pose(&self, id: PlayerBodyId) -> Option<BodyPose> {
        Some(self.bodies.retained(id)?.pose)
    }

    /// `ServerPlayer.teleportSetPosition` on the retained old body, as the listener's teleport writes it.
    pub fn write_retained_pose(
        &mut self,
        id: PlayerBodyId,
        write: impl FnOnce(&mut BodyPose),
    ) -> bool {
        let Some(body) = self.bodies.retained_mut(id) else {
            return false;
        };
        write(&mut body.pose);
        true
    }
    pub fn identity_index(&self, uuid: u128, entity: u32) -> Option<usize> {
        self.identities.get(&(uuid, entity)).copied()
    }
    /// Row indexes (in join order) of guests currently viewing a block-backed mod menu at `pos`.
    pub fn block_mod_menu_viewers(&self, pos: crate::block_entities::Pos) -> &[usize] {
        self.block_mod_menus.get(&pos).map_or(&[], Vec::as_slice)
    }
    fn add_block_mod_menu(&mut self, pos: crate::block_entities::Pos, index: usize) {
        let viewers = self.block_mod_menus.entry(pos).or_default();
        if let Err(at) = viewers.binary_search(&index) {
            viewers.insert(at, index);
        }
    }
    fn remove_block_mod_menu(&mut self, pos: crate::block_entities::Pos, index: usize) {
        if let Some(viewers) = self.block_mod_menus.get_mut(&pos) {
            if let Ok(at) = viewers.binary_search(&index) {
                viewers.remove(at);
            }
            if viewers.is_empty() {
                self.block_mod_menus.remove(&pos);
            }
        }
    }
    /// Material player bodies in join order, without visiting connectionless actors.
    pub fn simulation_iter(&self) -> impl Iterator<Item = &Guest> {
        self.simulation_indexed_iter().map(|(_, guest)| guest)
    }
    /// Material players and their collection indexes, without visiting connectionless actors.
    pub fn simulation_indexed_iter(&self) -> impl Iterator<Item = (usize, &Guest)> {
        self.simulation
            .iter()
            .map(|&index| (index, &self.rows[index]))
    }
    pub fn as_slice(&self) -> &[Guest] {
        &self.rows
    }
    pub fn push(&mut self, guest: Guest, slab: &mut impl PlayerSlab) {
        debug_assert!(slab.is_live(guest.player), "a listed row needs a live key");
        slab.set_link(guest.player, GuestLink::Listed);
        let index = self.rows.len();
        self.connections.entry(guest.conn).or_insert(index);
        self.identities
            .entry((guest.uuid, guest.entity_id as u32))
            .or_insert(index);
        if guest.participates_in_player_simulation() {
            self.simulation.push(index);
        }
        if let Some(pos) = block_mod_menu_pos(&guest) {
            self.block_mod_menus.entry(pos).or_default().push(index);
        }
        self.bodies.admit(&guest);
        self.rows.push(guest);
    }
    pub fn extend(&mut self, guests: impl IntoIterator<Item = Guest>, slab: &mut impl PlayerSlab) {
        for guest in guests {
            self.push(guest, slab);
        }
    }
    /// Move a still-resident record out while saving it.
    pub fn take_for_save(&mut self, index: usize, slab: &mut impl PlayerSlab) -> Guest {
        let guest = self.rows.remove(index);
        debug_assert!(slab.is_live(guest.player), "a listed row had a live key");
        slab.set_link(guest.player, GuestLink::Detached);
        self.bodies.forget(guest.conn);
        self.reindex();
        guest
    }

    pub fn remove(&mut self, index: usize, slab: &mut impl PlayerSlab) -> Guest {
        self.take_for_save(index, slab)
    }
    /// Removes, in join order, every row `keep` rejects, each through `remove`'s link protocol; a panicking `keep` leaves the rows decided so far removed.
    pub fn remove_where(
        &mut self,
        slab: &mut impl PlayerSlab,
        mut keep: impl FnMut(&Guest) -> bool,
    ) {
        let mut index = 0;
        while index < self.rows.len() {
            if keep(&self.rows[index]) {
                index += 1;
            } else {
                drop(self.remove(index, slab));
            }
        }
    }
    pub fn insert(&mut self, index: usize, guest: Guest, slab: &mut impl PlayerSlab) {
        debug_assert!(slab.is_live(guest.player), "a listed row needs a live key");
        slab.set_link(guest.player, GuestLink::Listed);
        self.bodies.admit(&guest);
        self.rows.insert(index, guest);
        self.reindex();
    }
    pub fn replace(&mut self, index: usize, guest: Guest, slab: &mut impl PlayerSlab) -> Guest {
        debug_assert!(slab.is_live(guest.player), "a listed row needs a live key");
        slab.set_link(self.rows[index].player, GuestLink::Detached);
        slab.set_link(guest.player, GuestLink::Listed);
        self.bodies.admit(&guest);
        let old = std::mem::replace(&mut self.rows[index], guest);
        if old.conn != self.rows[index].conn {
            self.bodies.forget(old.conn);
        }
        self.reindex();
        old
    }
    fn clear(&mut self) {
        self.rows.clear();
        self.bodies.clear();
        self.simulation.clear();
        self.connections.clear();
        self.identities.clear();
        self.block_mod_menus.clear();
    }
    pub fn reverse(&mut self) {
        self.rows.reverse();
        self.reindex();
    }
    fn reindex(&mut self) {
        self.simulation.clear();
        self.connections.clear();
        self.identities.clear();
        self.block_mod_menus.clear();
        for (index, guest) in self.rows.iter().enumerate() {
            if guest.participates_in_player_simulation() {
                self.simulation.push(index);
            }
            self.connections.entry(guest.conn).or_insert(index);
            self.identities
                .entry((guest.uuid, guest.entity_id as u32))
                .or_insert(index);
            if let Some(pos) = block_mod_menu_pos(guest) {
                self.block_mod_menus.entry(pos).or_default().push(index);
            }
        }
    }
}
impl Drop for GuestList {
    fn drop(&mut self) {
        self.clear();
    }
}
impl Deref for GuestList {
    type Target = [Guest];
    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}
impl<'a> IntoIterator for &'a GuestList {
    type Item = &'a Guest;
    type IntoIter = std::slice::Iter<'a, Guest>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter()
    }
}
// The guard stays private: callers cannot forget it to bypass publication.
struct Edit<'a> {
    list: &'a mut GuestList,
    index: usize,
    before: (u32, u128, i32, bool),
    before_block_menu: Option<crate::block_entities::Pos>,
}
fn index_fields(guest: &Guest) -> (u32, u128, i32, bool) {
    (
        guest.conn,
        guest.uuid,
        guest.entity_id,
        guest.participates_in_player_simulation(),
    )
}
fn block_mod_menu_pos(guest: &Guest) -> Option<crate::block_entities::Pos> {
    let open = guest.menu.as_ref()?;
    open.mod_type?;
    match open.slots {
        super::menu::Slots::Block(pos) => Some(pos),
        _ => None,
    }
}
impl Drop for Edit<'_> {
    fn drop(&mut self) {
        let after = index_fields(&self.list.rows[self.index]);
        let after_block_menu = block_mod_menu_pos(&self.list.rows[self.index]);
        if after != self.before {
            self.list.reindex();
        } else if after_block_menu != self.before_block_menu {
            if let Some(old_pos) = self.before_block_menu {
                self.list.remove_block_mod_menu(old_pos, self.index);
            }
            if let Some(new_pos) = after_block_menu {
                self.list.add_block_mod_menu(new_pos, self.index);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::ThreadSlab;
    fn guest(conn: u32) -> Guest {
        let (tx, _) = std::sync::mpsc::channel();
        Guest::new(
            ThreadSlab::alloc(),
            super::super::Joined {
                conn,
                uuid: u128::from(conn) + 100,
                name: format!("guest{conn}"),
                properties: vec![],
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: "sunrise".into(),
                sender: super::super::PlayerSender::new(tx, Default::default()),
                latency: Default::default(),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32 + 10,
            [0.0, 64.0, 0.0],
            8,
        )
    }
    #[test]
    fn body_index_rejects_a_replacement_at_the_same_connection_and_slot() {
        let mut list = GuestList::default();
        list.push(guest(1), &mut ThreadSlab);
        list.push(guest(2), &mut ThreadSlab);
        let old = PlayerBodyId::of(&list[0]);
        let other = PlayerBodyId::of(&list[1]);
        list.reverse();
        assert_eq!(list.body_index(old), Some(1));
        assert_eq!(list.body_index(other), Some(0));
        let replacement = guest(1);
        let new = PlayerBodyId::of(&replacement);
        list.replace(1, replacement, &mut ThreadSlab);
        assert_eq!(list.body_index(old), None);
        assert_eq!(list.body_index(new), Some(1));
        list.remove(1, &mut ThreadSlab);
        assert_eq!(list.body_index(new), None);
    }

    #[test]
    fn an_exact_body_handle_resolves_the_same_in_every_lifecycle_state() {
        let mut list = GuestList::default();
        list.push(guest(1), &mut ThreadSlab);
        list.push(guest(2), &mut ThreadSlab);
        let resident = PlayerBodyId::of(&list[0]);
        let other = PlayerBodyId::of(&list[1]);
        assert_eq!(list.resolve_body(resident), BodyResolution::Resident(0));

        // In transit to another level: the body stays the same one.
        list.update(0, |g| g.dimension = "minecraft:the_end".into());
        assert_eq!(list.resolve_body(resident), BodyResolution::Resident(0));

        // Removed but retained by its listener: no roster row, a pose its listener's teleport writes.
        let wire_id = list[0].entity_id;
        let died_at = [1.0, 64.0, 1.0];
        list.retain_body(
            0,
            BodyPose {
                position: died_at,
                previous_position: died_at,
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        let fresh = PlayerBodyId::of(&list[0]);
        assert_eq!(list[0].entity_id, wire_id, "the wire id is reused");
        assert_ne!(fresh, resident);
        assert_eq!(list.resolve_body(resident), BodyResolution::Retained);
        assert_eq!(list.body_index(resident), None);
        assert_eq!(list.resolve_body(fresh), BodyResolution::Resident(0));
        assert_eq!(list.retained_pose(resident).unwrap().position, died_at);
        assert!(list.write_retained_pose(resident, |pose| pose.position = [9.0; 3]));
        assert_eq!(list.retained_pose(resident).unwrap().position, [9.0; 3]);
        assert_eq!(list.listener_body(list[0].conn), Some(resident));

        // Released: nothing answers to the old handle, and a late write has no body to land on.
        list.adopt_body(0);
        assert_eq!(list.resolve_body(resident), BodyResolution::Gone);
        assert!(!list.write_retained_pose(resident, |pose| pose.position = [7.0; 3]));
        assert_eq!(list.listener_body(list[0].conn), Some(fresh));

        // Removed from the roster: the connection's last handle goes with it.
        let gone = list.remove(0, &mut ThreadSlab);
        assert_eq!(list.resolve_body(fresh), BodyResolution::Gone);
        assert_eq!(list.listener_body(gone.conn), None);
        assert_eq!(list.resolve_body(other), BodyResolution::Resident(0));
        assert_eq!(list.listener_body(list[0].conn), Some(other));
    }

    fn check(list: &GuestList) {
        for (index, guest) in list.iter().enumerate() {
            assert_eq!(list.connection_index(guest.conn), Some(index));
            assert_eq!(
                list.identity_index(guest.uuid, guest.entity_id as u32),
                Some(index)
            );
        }
    }
    #[test]
    fn connectionless_actors_do_not_expand_the_material_body_index() {
        let mut list = GuestList::default();
        list.push(guest(1), &mut ThreadSlab);
        for conn in 2..=257 {
            let mut fake = guest(conn);
            fake.kind = crate::lan::guest::GuestKind::Fake;
            list.push(fake, &mut ThreadSlab);
        }
        assert_eq!(
            list.simulation_iter().map(|g| g.conn).collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(
            list.simulation_indexed_iter()
                .map(|(i, g)| (i, g.conn))
                .collect::<Vec<_>>(),
            [(0, 1)]
        );
        list.reverse();
        assert_eq!(
            list.simulation_iter().map(|g| g.conn).collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(
            list.simulation_indexed_iter()
                .map(|(i, g)| (i, g.conn))
                .collect::<Vec<_>>(),
            [(256, 1)]
        );
        list.remove(256, &mut ThreadSlab);
        assert_eq!(list.simulation_iter().count(), 0);
        check(&list);
    }

    #[test]
    fn a_panicking_remove_where_preserves_surviving_lookup_indexes() {
        let mut list = GuestList::default();
        list.extend([guest(1), guest(2), guest(3)], &mut ThreadSlab);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            list.remove_where(&mut ThreadSlab, |row| match row.conn {
                1 => false,
                2 => panic!("remove_where predicate failed"),
                _ => true,
            });
        }));
        assert!(result.is_err());
        assert_eq!(list.iter().map(|g| g.conn).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(list.connection_index(1), None);
        assert_eq!(list.identity_index(101, 11), None);
        check(&list);
        assert_eq!(
            list.simulation_indexed_iter()
                .map(|(i, g)| (i, g.conn))
                .collect::<Vec<_>>(),
            [(0, 2), (1, 3)]
        );
    }

    #[test]
    fn membership_changes_keep_both_indexes_and_iteration_order() {
        let mut list = GuestList::default();
        list.extend([guest(1), guest(2), guest(3)], &mut ThreadSlab);
        check(&list);
        let removed = list.remove(1, &mut ThreadSlab);
        check(&list);
        assert_eq!(list.connection_index(2), None);
        assert_eq!(list.identity_index(102, 12), None);
        assert_eq!(list.iter().map(|g| g.conn).collect::<Vec<_>>(), [1, 3]);
        list.insert(1, removed, &mut ThreadSlab);
        check(&list);
        list.replace(0, guest(4), &mut ThreadSlab);
        check(&list);
        assert_eq!(list.connection_index(1), None);
        list.reverse();
        check(&list);
        list.update(0, |guest| {
            guest.placed = true;
            guest.last_action_tick = 42;
        });
        check(&list);
        list.remove_where(&mut ThreadSlab, |g| g.conn != 2);
        check(&list);
        assert_eq!(list.connection_index(2), None);
        assert_eq!(list.identity_index(102, 12), None);
        list.clear();
        assert!(list.is_empty());
        assert_eq!(list.connection_index(3), None);
        assert_eq!(list.identity_index(103, 13), None);
    }

    #[test]
    fn a_guest_is_found_only_by_its_exact_incarnation() {
        let mut list = GuestList::default();
        list.extend([guest(1), guest(2)], &mut ThreadSlab);
        let stale = list[1].incarnation();
        assert_eq!(list.index_of_incarnation(stale), Some(1));
        assert_eq!(list.by_incarnation(stale).map(|g| g.conn), Some(2));
        list.replace(1, guest(2), &mut ThreadSlab);
        assert!(list.by_incarnation(stale).is_none());
        assert_eq!(list.index_of_incarnation(list[1].incarnation()), Some(1));
    }

    #[test]
    fn key_and_kind_changes_repair_lookups_before_return_and_after_unwind() {
        let mut list = GuestList::default();
        list.extend([guest(1), guest(2)], &mut ThreadSlab);
        list.update(0, |row| {
            row.conn = 9;
            row.uuid = 900;
            row.entity_id = 90;
            row.kind = crate::lan::guest::GuestKind::Fake;
        });
        assert_eq!(list.connection_index(1), None);
        assert_eq!(list.identity_index(101, 11), None);
        assert_eq!(list.connection_index(9), Some(0));
        assert_eq!(list.identity_index(900, 90), Some(0));
        assert_eq!(
            list.simulation_iter()
                .map(|row| row.conn)
                .collect::<Vec<_>>(),
            [2]
        );
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            list.update(0, |row| {
                *row = guest(3);
                panic!("mutation fixture");
            });
        }));
        assert!(failed.is_err());
        assert_eq!(list.connection_index(9), None);
        assert_eq!(list.identity_index(900, 90), None);
        assert_eq!(list.connection_index(3), Some(0));
        assert_eq!(
            list.simulation_iter()
                .map(|row| row.conn)
                .collect::<Vec<_>>(),
            [3, 2]
        );
    }

    #[test]
    fn duplicate_keys_keep_first_match_after_supported_reorders_and_replacement() {
        let mut list = GuestList::default();
        list.extend([guest(1), guest(2), guest(1)], &mut ThreadSlab);
        list.swap(0, 1);
        assert_eq!(list.connection_index(1), Some(1));
        assert_eq!(list.identity_index(101, 11), Some(1));
        list.update(0, |row| *row = guest(1));
        assert_eq!(list.connection_index(1), Some(0));
        list.remove(0, &mut ThreadSlab);
        assert_eq!(list.connection_index(1), Some(0));
        list.replace(0, guest(4), &mut ThreadSlab);
        assert_eq!(list.connection_index(1), Some(1));
        list.update_all(|row| row.last_action_tick += 1);
        assert!(list.iter().all(|row| row.last_action_tick == 1));
        assert_eq!(list.connection_index(1), Some(1));
    }

    #[test]
    fn block_mod_menu_index_tracks_open_close_rebind_leave_and_unwind() {
        use super::super::menu::{Menu, Slots};
        use crate::containers::ModMenuType;

        let layout: &'static ModMenuType = Box::leak(Box::new(ModMenuType {
            id: "guest_test:machine",
            owner: "guest_test",
            slots: 3,
            player_inventory: true,
            player_equipment: false,
            data_slots: 0,
            owned_slots: None,
            results: vec![2],
            inputs: vec![0, 1],
            crafting: None,
            links: None,
        }));
        let block_menu = |pos: crate::block_entities::Pos| Menu {
            window: 1,
            active_chest: None,
            kind: 0,
            registry_id: layout.id.into(),
            pos: Some(pos),
            slots: Slots::Block(pos),
            size: layout.slots,
            state: 0,
            sent: Vec::new(),
            drag: None,
            sent_data: Vec::new(),
            reported_unsent_data_len: None,
            blockless_data: Vec::new(),
            mod_type: Some(layout),
            craft: None,
            links: Vec::new(),
            asks_still_valid: false,
            block_openers: None,
            opener_block: None,
            opening_item: None,
            removed: false,
            slot_changed_seen: None,
        };
        let owned_menu = || Menu {
            window: 2,
            active_chest: None,
            kind: 0,
            registry_id: layout.id.into(),
            pos: None,
            slots: Slots::Native,
            size: layout.slots,
            state: 0,
            sent: Vec::new(),
            drag: None,
            sent_data: Vec::new(),
            reported_unsent_data_len: None,
            blockless_data: Vec::new(),
            mod_type: Some(layout),
            craft: None,
            links: Vec::new(),
            asks_still_valid: false,
            block_openers: None,
            opener_block: None,
            opening_item: None,
            removed: false,
            slot_changed_seen: None,
        };

        let pos_a = (4, 64, -2);
        let pos_b = (9, 64, 1);
        let mut list = GuestList::default();
        let mut g1 = guest(1);
        g1.menu = Some(block_menu(pos_a));
        list.push(g1, &mut ThreadSlab);
        list.push(guest(2), &mut ThreadSlab);
        list.push(guest(3), &mut ThreadSlab);
        assert_eq!(list.block_mod_menu_viewers(pos_a), &[0]);
        assert!(list.block_mod_menu_viewers(pos_b).is_empty());

        // Second viewer opens the same block; third opens a blockless owned menu (not indexed).
        list.update(2, |g| g.menu = Some(block_menu(pos_a)));
        list.update(1, |g| g.menu = Some(owned_menu()));
        assert_eq!(list.block_mod_menu_viewers(pos_a), &[0, 2]);

        // Rebind viewer 0 to pos_b; old entry retains only viewer 2.
        list.update(0, |g| g.menu = Some(block_menu(pos_b)));
        assert_eq!(list.block_mod_menu_viewers(pos_a), &[2]);
        assert_eq!(list.block_mod_menu_viewers(pos_b), &[0]);

        // Closing viewer 2 removes pos_a completely.
        list.update(2, |g| g.menu = None);
        assert!(list.block_mod_menu_viewers(pos_a).is_empty());

        // Panic unwind inside update still repairs the index.
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            list.update(0, |g| {
                g.menu = Some(block_menu(pos_a));
                panic!("unwind menu update");
            });
        }));
        assert!(failed.is_err());
        assert_eq!(list.block_mod_menu_viewers(pos_a), &[0]);
        assert!(list.block_mod_menu_viewers(pos_b).is_empty());

        // Removing a guest shifts row indexes and clears removed viewer entries.
        list.update(2, |g| g.menu = Some(block_menu(pos_b)));
        list.remove(0, &mut ThreadSlab);
        assert!(list.block_mod_menu_viewers(pos_a).is_empty());
        assert_eq!(list.block_mod_menu_viewers(pos_b), &[1]);

        list.clear();
        assert!(list.block_mod_menu_viewers(pos_b).is_empty());
    }
}
