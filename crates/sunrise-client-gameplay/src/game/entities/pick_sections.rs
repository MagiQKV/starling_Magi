//! The client section index shared by spatial queries and crosshair picking.
use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Included};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::mth;
use sunrise_core::position::SectionPos;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::entity::Entity as _;
use sunrise_gameplay_common::game::general::general_type_catalog;
use sunrise_gameplay_common::game::pick_entity_common::knot_bounds;
use sunrise_level::fast_hash::FxHashMap;
use sunrise_sim::store::column::SlotColumn;
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;

use crate::game::client_side::replicas::ReplicaColumn;

pub(in crate::game) use sunrise_gameplay_common::game::pick_entity_common::PickKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::game) struct PickMember {
    pub kind: PickKind,
    pub id: u32,
}

/// The pick kind a placed replica column files under; every other column keeps its direct path.
fn pick_kind_of_column(column: ReplicaColumn) -> Option<PickKind> {
    match column {
        ReplicaColumn::Body(family) => match family {
            Family::Mob => Some(PickKind::Mob),
            Family::Item => Some(PickKind::Item),
            Family::Orb => Some(PickKind::Orb),
            Family::Projectile => Some(PickKind::Projectile),
            Family::Trident => Some(PickKind::Trident),
            Family::Rocket => Some(PickKind::Rocket),
            Family::Tnt => Some(PickKind::Tnt),
            Family::Falling => Some(PickKind::Falling),
            Family::Boat => Some(PickKind::Boat),
            Family::Cart => Some(PickKind::Cart),
            Family::ArmorStand => Some(PickKind::ArmorStand),
            Family::ItemFrame => Some(PickKind::ItemFrame),
            Family::Painting => Some(PickKind::Painting),
            Family::Cushion => Some(PickKind::Cushion),
            Family::Knot => Some(PickKind::LocalKnot),
            Family::Crystal => Some(PickKind::Crystal),
            Family::Dragon => Some(PickKind::Dragon),
            Family::General => Some(PickKind::General),
            Family::EyeOfEnder
            | Family::Hook
            | Family::Bolt
            | Family::Fangs
            | Family::OminousSpawner
            | Family::Cloud
            | Family::Other => None,
        },
        ReplicaColumn::LocalPlayer
        | ReplicaColumn::Display
        | ReplicaColumn::Interaction
        | ReplicaColumn::General
        | ReplicaColumn::BaseOnly => None,
    }
}

fn box_center(b: Aabb) -> [f64; 3] {
    let (lo, hi) = (b.min_position().components(), b.max_position().components());
    [
        (lo[0] + hi[0]) * 0.5,
        (lo[1] + hi[1]) * 0.5,
        (lo[2] + hi[2]) * 0.5,
    ]
}

fn knot_position(block: [i32; 3]) -> [f64; 3] {
    let p = sunrise_sim::mobs::leash::knot_state(block).position;
    [p.x, p.y, p.z]
}

/// Absolute X and the packed section key, ordered like `EntitySectionStorage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SectionKey(i32, i64);

impl SectionKey {
    fn at([x, y, z]: [f64; 3]) -> Self {
        let pos = section_at([x, y, z]);
        Self(pos.x, pos.pack())
    }
}

fn section_at([x, y, z]: [f64; 3]) -> SectionPos {
    SectionPos::new(mth::floor(x) >> 4, mth::floor(y) >> 4, mth::floor(z) >> 4)
}

/// `EntitySectionStorage.forEachAccessibleNonEmptySection` search bounds.
#[derive(Clone, Copy)]
pub(in crate::game) struct SectionSearch {
    min: SectionPos,
    max: SectionPos,
}

impl SectionSearch {
    pub(in crate::game) fn new(bounds: Aabb) -> Self {
        let min = bounds.min_position();
        let max = bounds.max_position();
        Self {
            min: section_at([min.x - 2.0, min.y - 4.0, min.z - 2.0]),
            max: section_at([max.x + 2.0, max.y, max.z + 2.0]),
        }
    }

    /// Only occupied keys, in absolute X and then packed Z/Y order.
    fn sections<'a, T>(
        self,
        sections: &'a BTreeMap<SectionKey, T>, // ORDER: EntitySectionStorage.sectionIds
        after: Option<SectionKey>,
    ) -> impl Iterator<Item = (&'a SectionKey, &'a T)> + 'a {
        let lower = after.map_or(Included(SectionKey(self.min.x, i64::MIN)), Excluded);
        let upper = SectionKey(self.max.x, i64::MAX);
        sections
            .range((lower, Included(upper)))
            .filter(move |(key, _)| {
                let pos = SectionPos::unpack(key.1);
                (self.min.y..=self.max.y).contains(&pos.y)
                    && (self.min.z..=self.max.z).contains(&pos.z)
            })
    }
}

/// Sparse section map matching `EntitySectionStorage`; each section keeps members in filing order.
#[derive(Default)]
pub(in crate::game) struct PickSectionStorage {
    sections: BTreeMap<SectionKey, Vec<PickMember>>, // ORDER: EntitySectionStorage.sectionIds
    /// Each member's kind and section.
    by_id: FxHashMap<u32, (PickKind, SectionKey)>, // LOOKUP
    initialized: bool,
    fingerprint: PickFingerprint,
    scratch_removed: Vec<u32>,
    scratch_added: Vec<(PickMember, [f64; 3])>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PickFingerprint {
    epoch: Option<mod_api::WorldEpoch>,
    dim: Option<Dim>,
    is_remote: bool,
    mobs: (usize, Option<EntityKey>),
    boats: (usize, Option<EntityKey>),
    carts: (usize, Option<EntityKey>),
    armor_stands: (usize, Option<EntityKey>),
    tnts: (usize, Option<EntityKey>),
    falling: (usize, Option<EntityKey>),
    projectiles: (usize, Option<EntityKey>),
    tridents: (usize, Option<EntityKey>),
    rockets: (usize, Option<EntityKey>),
    general: (usize, Option<EntityKey>),
    paintings: (usize, Option<EntityKey>),
    item_frames: (usize, Option<EntityKey>),
    cushions: (usize, Option<EntityKey>),
    interactions: usize,
    remote_general: (usize, Option<i32>),
    local_knots: (usize, Option<EntityKey>),
    crystals: (usize, Option<EntityKey>),
    displays: (usize, Option<i32>),
    items: (usize, Option<EntityKey>),
    orbs: (usize, Option<EntityKey>),
    player: Option<u32>,
    dragon: Option<EntityKey>,
}

fn column_fingerprint<T>(column: &SlotColumn<T>) -> (usize, Option<EntityKey>) {
    (column.len(), column.iter().map(|(key, _)| key).last())
}

impl PickFingerprint {
    fn same_level(self, other: Self) -> bool {
        self.epoch == other.epoch && self.dim == other.dim && self.is_remote == other.is_remote
    }

    #[cfg(feature = "client")]
    fn of(lp: &crate::game::ClientTurn, game: &crate::game::ClientGame<'_>) -> Self {
        let b = &lp.common.lv.bodies;
        Self {
            epoch: game.native_lifecycle.epoch(),
            dim: Some(lp.common.lv.dim()),
            is_remote: game.client.remote.is_some(),
            mobs: column_fingerprint(&b.mobs),
            boats: column_fingerprint(&b.boats),
            carts: column_fingerprint(&b.carts),
            armor_stands: column_fingerprint(&b.armor_stands),
            tnts: column_fingerprint(&b.tnts),
            falling: column_fingerprint(&b.falling),
            projectiles: column_fingerprint(&b.projectiles),
            tridents: column_fingerprint(&b.tridents),
            rockets: column_fingerprint(&b.rockets),
            general: column_fingerprint(&b.general),
            paintings: column_fingerprint(&b.paintings),
            item_frames: column_fingerprint(&b.item_frames),
            cushions: column_fingerprint(&b.cushions),
            interactions: game.client.interactions.len(),
            remote_general: game.client.remote.as_ref().map_or((0, None), |r| {
                (
                    r.general.rows.len(),
                    r.general.rows.keys().next_back().copied(),
                )
            }),
            local_knots: column_fingerprint(&b.knots),
            crystals: column_fingerprint(&b.crystals),
            displays: (
                game.client.display_render.0.len(),
                game.displays().last().map(|d| d.wire),
            ),
            items: column_fingerprint(&b.items),
            orbs: column_fingerprint(&b.orbs),
            player: game.client_section_player(lp).map(|p| p.entity_id as u32),
            dragon: b.dragons.iter().next().map(|(key, _)| key),
        }
    }
}

impl PickSectionStorage {
    pub(in crate::game::client_side) fn clear(&mut self) {
        self.sections.clear();
        self.by_id.clear();
        self.initialized = false;
    }

    fn insert(&mut self, key: SectionKey, member: PickMember) {
        self.sections.entry(key).or_default().push(member);
        self.by_id.insert(member.id, (member.kind, key));
    }

    fn take_out(&mut self, member: PickMember, key: SectionKey) {
        if let Some(bucket) = self.sections.get_mut(&key) {
            if let Some(pos) = bucket.iter().position(|m| *m == member) {
                bucket.remove(pos);
            }
            if bucket.is_empty() {
                self.sections.remove(&key);
            }
        }
    }

    pub(in crate::game::client_side) fn place(&mut self, member: PickMember, at: [f64; 3]) {
        self.remove(member.id);
        self.insert(SectionKey::at(at), member);
    }

    pub(in crate::game::client_side) fn move_id(&mut self, id: u32, to: [f64; 3]) {
        let Some(&(kind, old_key)) = self.by_id.get(&id) else {
            return;
        };
        let new_key = SectionKey::at(to);
        if old_key == new_key {
            return;
        }
        let member = PickMember { kind, id };
        self.take_out(member, old_key);
        self.insert(new_key, member);
    }

    pub(in crate::game::client_side) fn remove(&mut self, id: u32) {
        let Some((kind, old_key)) = self.by_id.remove(&id) else {
            return;
        };
        self.take_out(PickMember { kind, id }, old_key);
    }

    pub(in crate::game::client_side) fn kind_of(&self, id: u32) -> Option<PickKind> {
        self.by_id.get(&id).map(|&(kind, _)| kind)
    }

    #[cfg(feature = "client")]
    fn note_fingerprint(
        &mut self,
        lp: &crate::game::ClientTurn,
        game: &crate::game::ClientGame<'_>,
    ) {
        let fp = PickFingerprint::of(lp, game);
        if !self.fingerprint.same_level(fp) {
            self.clear();
        }
        self.fingerprint = fp;
    }

    /// Reconciles only when the world context or container counts changed outside incremental hooks.
    #[cfg(feature = "client")]
    fn sync_with(&mut self, lp: &crate::game::ClientTurn, game: &crate::game::ClientGame<'_>) {
        let fp = PickFingerprint::of(lp, game);
        if self.initialized && self.fingerprint == fp {
            return;
        }
        if !self.fingerprint.same_level(fp) {
            self.clear();
        } else {
            self.scratch_removed.clear();
            // ORDER-FREE: removals are order-preserving, final state is the same
            for (&id, &(kind, _)) in &self.by_id {
                if game.pick_member_position_of_kind(lp, kind, id).is_none() {
                    self.scratch_removed.push(id);
                }
            }
            for i in 0..self.scratch_removed.len() {
                let id = self.scratch_removed[i];
                self.remove(id);
            }
        }

        self.scratch_added.clear();
        let by_id = &self.by_id;
        let added = &mut self.scratch_added;
        let mut consider = |kind: PickKind, id: u32, pos: [f64; 3]| {
            if !by_id.contains_key(&id) {
                added.push((PickMember { kind, id }, pos));
            }
        };
        visit_section_members(lp, game, &mut consider);

        for i in 0..self.scratch_added.len() {
            let (member, pos) = self.scratch_added[i];
            self.place(member, pos);
        }
        self.scratch_added.clear();
        self.fingerprint = fp;
        self.initialized = true;
    }

    /// `EntitySectionStorage.forEachAccessibleNonEmptySection(bb, consumer)`.
    fn for_each_in_bounds(&self, search: Aabb, mut visit: impl FnMut(PickMember)) {
        if !search
            .min_position()
            .components()
            .into_iter()
            .chain(search.max_position().components())
            .all(f64::is_finite)
        {
            return;
        }
        let search = SectionSearch::new(search);
        for (_, members) in search.sections(&self.sections, None) {
            // ORDER-FREE: sorted keys
            for &member in members {
                visit(member);
            }
        }
    }

    fn candidate_after(
        &self,
        search: SectionSearch,
        after: &mut Option<(SectionKey, usize)>,
    ) -> Option<PickMember> {
        if let Some((key, offset)) = *after
            && let Some(&member) = self
                .sections
                .get(&key)
                .and_then(|members| members.get(offset + 1))
        {
            *after = Some((key, offset + 1));
            return Some(member);
        }
        let (&key, members) = search
            .sections(&self.sections, after.map(|(key, _)| key))
            .next()?;
        *after = Some((key, 0));
        members.first().copied()
    }
}

/// Every entity the section index files, family by family, with its id and position.
#[cfg(feature = "client")]
pub(in crate::game) fn visit_section_members(
    lp: &crate::game::ClientTurn,
    game: &crate::game::ClientGame<'_>,
    consider: &mut impl FnMut(PickKind, u32, [f64; 3]),
) {
    let b = &lp.common.lv.bodies;
    for (key, _) in b
        .mobs
        .iter()
        .filter(|(key, _)| game.is_logical_server() || !b.dragons.contains(*key))
    {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Mob, id, pos);
        }
    }
    for (key, _) in b.boats.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Boat, id, pos);
        }
    }
    for (key, _) in b.carts.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Cart, id, pos);
        }
    }
    for (key, _) in b.armor_stands.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::ArmorStand, id, pos);
        }
    }
    for (key, _) in b.tnts.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Tnt, id, pos);
        }
    }
    for (key, _) in b.falling.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Falling, id, pos);
        }
    }
    for (key, _) in b.projectiles.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Projectile, id, pos);
        }
    }
    for (key, _) in b.tridents.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Trident, id, pos);
        }
    }
    for (key, _) in b.rockets.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Rocket, id, pos);
        }
    }
    for (key, _) in b.general.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::General, id, pos);
        }
    }
    for (key, _) in b.paintings.iter() {
        if let (Some(id), Some(bounds)) = (game.pick_wire(key), game.pick_bounds(key)) {
            consider(PickKind::Painting, id, box_center(bounds));
        }
    }
    for (key, _) in b.item_frames.iter() {
        if let (Some(id), Some(bounds)) = (game.pick_wire(key), game.pick_bounds(key)) {
            consider(PickKind::ItemFrame, id, box_center(bounds));
        }
    }
    for (key, _) in b.cushions.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Cushion, id, pos);
        }
    }
    for (&id, i) in &game.client.interactions {
        consider(
            PickKind::Interaction,
            id as u32,
            [i.position.x, i.position.y, i.position.z],
        );
    }
    if let Some(remote) = &game.client.remote {
        for (&id, row) in &remote.general.rows {
            consider(PickKind::RemoteGeneral, id as u32, row.position);
        }
    }
    for (key, knot) in b.knots.iter() {
        if let Some(id) = game.pick_wire(key) {
            consider(PickKind::LocalKnot, id, knot_position(knot.fence));
        }
    }
    for (key, _) in b.crystals.iter() {
        if let Some((id, pos)) = game.pick_at(key) {
            consider(PickKind::Crystal, id, pos);
        }
    }

    if game.client.remote.is_some() {
        for d in game.displays() {
            consider(
                PickKind::RemoteDisplay,
                d.wire as u32,
                d.position().to_array(),
            );
        }
        for (key, _) in b.items.iter() {
            if let Some((id, pos)) = game.pick_at(key) {
                consider(PickKind::Item, id, pos);
            }
        }
        for (key, _) in b.orbs.iter() {
            if let Some((id, pos)) = game.pick_at(key) {
                consider(PickKind::Orb, id, pos);
            }
        }
        if let Some(p) = game.client_section_player(lp) {
            consider(
                PickKind::LocalPlayer,
                p.entity_id as u32,
                p.position.components(),
            );
        }
        if let Some((key, _)) = b.dragons.iter().next()
            && let Some((id, pos)) = game.pick_at(key)
        {
            consider(PickKind::Dragon, id, pos);
        }
    }
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// Take one candidate per borrow so match checks and nested native reads can use the host.
    pub(in crate::game) fn client_section_candidates(
        &self,
        lp: &crate::game::ClientTurn,
        search: SectionSearch,
    ) -> impl Iterator<Item = PickMember> + '_ {
        self.client
            .client_pick
            .sections
            .borrow_mut()
            .sync_with(lp, self);
        let mut after = None;
        std::iter::from_fn(move || {
            self.client
                .client_pick
                .sections
                .borrow()
                .candidate_after(search, &mut after)
        })
    }

    fn client_section_player<'a>(
        &self,
        lp: &'a crate::game::ClientTurn,
    ) -> Option<&'a sunrise_sim::motion::PlayerMotion> {
        let remote = self.client.remote.as_ref()?;
        lp.common
            .pl
            .player
            .as_ref()
            .filter(|p| p.entity_id == remote.entity_id)
    }

    fn pick_wire(&self, key: EntityKey) -> Option<u32> {
        self.client.replicas.wire_of_key(key).map(|wire| wire.get())
    }

    fn pick_base_vec(&self, key: EntityKey) -> Option<Vec3> {
        self.client
            .replica_store
            .view()
            .base(key)
            .map(|base| base.position())
    }

    fn pick_base_pos(&self, key: EntityKey) -> Option<[f64; 3]> {
        self.pick_base_vec(key).map(|pos| pos.components())
    }

    fn pick_at(&self, key: EntityKey) -> Option<(u32, [f64; 3])> {
        Some((self.pick_wire(key)?, self.pick_base_pos(key)?))
    }

    fn pick_bounds(&self, key: EntityKey) -> Option<Aabb> {
        self.client.replica_store.view().bounds(key)
    }

    /// The replica behind wire id `id`, when its placed column files as `kind`.
    fn pick_family_key(&self, kind: PickKind, id: u32) -> Option<EntityKey> {
        let key = self.client.replicas.key_by_wire_i32(id as i32)?;
        let filed = self.pick_kind_of_key(key)?;
        (filed == kind || (filed == PickKind::LocalKnot && kind == PickKind::RemoteKnot))
            .then_some(key)
    }

    fn pick_kind_of_key(&self, key: EntityKey) -> Option<PickKind> {
        pick_kind_of_column(self.client.replicas.column_of(key)?)
    }

    /// Files or replaces entity `id` at its current section in entry order.
    pub fn pick_section_sync_id(&mut self, lp: &mut crate::game::ClientTurn, id: u32) {
        if let Some((kind, pos)) = self.locate_pick_member(lp, id) {
            let mut storage = self.client.client_pick.sections.borrow_mut();
            storage.note_fingerprint(lp, self);
            storage.place(PickMember { kind, id }, pos);
        }
    }

    /// Updates entity `id`'s section after a position write; no-op within the same section.
    pub(in crate::game) fn pick_section_move(&self, id: u32, to: [f64; 3]) {
        self.client
            .client_pick
            .sections
            .borrow_mut()
            .move_id(id, to);
    }

    /// Updates entity `id`'s section from its live position without scanning unrelated families.
    pub(in crate::game) fn pick_section_sync_moved_id(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        let kind = self.client.client_pick.sections.borrow().kind_of(id);
        let pos = match kind {
            Some(kind) => self.pick_member_position_of_kind(lp, kind, id),
            None => self.locate_pick_member(lp, id).map(|(_, pos)| pos),
        };
        if let Some(pos) = pos {
            self.client
                .client_pick
                .sections
                .borrow_mut()
                .move_id(id, pos);
        }
    }

    /// Removes entity `id` from section storage immediately on discard/removal.
    pub(in crate::game) fn pick_section_remove(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        let mut storage = self.client.client_pick.sections.borrow_mut();
        storage.note_fingerprint(lp, self);
        storage.remove(id);
    }

    /// Clears section storage when changing or resetting a level.
    pub(in crate::game::client_side) fn pick_section_clear(&mut self) {
        self.client.client_pick.sections.borrow_mut().clear();
    }

    /// Updates sections for seated passengers after `position_riders` moves them.
    pub(in crate::game::client_side) fn sync_seated_pick_sections(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let mut storage = self.client.client_pick.sections.borrow_mut();
        if !storage.initialized && storage.by_id.is_empty() {
            return;
        }
        let riding = self.client.replica_store.view().riding();
        for (key, _) in lp.common.lv.bodies.mobs.iter() {
            if riding.is_passenger(ClientOccupant(key))
                && let Some((id, pos)) = self.pick_at(key)
            {
                storage.move_id(id, pos);
            }
        }
        for (key, _) in lp.common.lv.bodies.armor_stands.iter() {
            if riding.vehicle_of(ClientOccupant(key)).is_some()
                && let Some((id, pos)) = self.pick_at(key)
            {
                storage.move_id(id, pos);
            }
        }
        for (&id, i) in &self.client.interactions {
            if i.vehicle.is_some() {
                storage.move_id(id as u32, [i.position.x, i.position.y, i.position.z]);
            }
        }
        if let Some(remote) = &self.client.remote {
            for (&id, row) in &remote.general.rows {
                if self.client.replicas.key_by_wire_i32(id).is_some_and(|key| {
                    self.client
                        .replica_store
                        .view()
                        .riding()
                        .vehicle_of(ClientOccupant(key))
                        .is_some()
                }) {
                    storage.move_id(id as u32, row.position);
                }
            }
        }
    }

    fn locate_pick_member(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> Option<(PickKind, [f64; 3])> {
        if let Some(remote) = &self.client.remote
            && remote.entity_id as u32 == id
        {
            return Some((
                PickKind::LocalPlayer,
                self.pick_member_position_of_kind(lp, PickKind::LocalPlayer, id)?,
            ));
        }
        if self.has_display(id as i32) {
            return Some((
                PickKind::RemoteDisplay,
                self.pick_member_position_of_kind(lp, PickKind::RemoteDisplay, id)?,
            ));
        }
        if let Some(kind) = self
            .client
            .replicas
            .key_by_wire_i32(id as i32)
            .and_then(|key| self.pick_kind_of_key(key))
        {
            return Some((kind, self.pick_member_position_of_kind(lp, kind, id)?));
        }
        if let Some(i) = self.client.interactions.get(&(id as i32)) {
            return Some((
                PickKind::Interaction,
                [i.position.x, i.position.y, i.position.z],
            ));
        }
        if let Some(row) = self
            .client
            .remote
            .as_ref()
            .and_then(|r| r.general.rows.get(&(id as i32)))
        {
            return Some((PickKind::RemoteGeneral, row.position));
        }
        None
    }

    fn pick_member_position_of_kind(
        &self,
        lp: &crate::game::ClientTurn,
        kind: PickKind,
        id: u32,
    ) -> Option<[f64; 3]> {
        match kind {
            PickKind::RemoteDisplay => self.display(id as i32).map(|d| d.position().to_array()),
            PickKind::Item => self
                .pick_family_key(kind, id)
                .and_then(|key| self.pick_base_pos(key)),
            PickKind::LocalPlayer => self
                .client_section_player(lp)
                .filter(|p| p.entity_id as u32 == id)
                .map(|p| p.position.components()),
            PickKind::LocalKnot | PickKind::RemoteKnot => self
                .pick_family_key(kind, id)
                .and_then(|key| lp.common.lv.bodies.knots.get(key))
                .map(|k| knot_position(k.fence)),
            PickKind::Painting | PickKind::ItemFrame => self
                .pick_family_key(kind, id)
                .and_then(|key| self.pick_bounds(key))
                .map(box_center),
            PickKind::Mob
            | PickKind::Boat
            | PickKind::Cart
            | PickKind::ArmorStand
            | PickKind::Tnt
            | PickKind::Falling
            | PickKind::Projectile
            | PickKind::Trident
            | PickKind::Rocket
            | PickKind::General
            | PickKind::Cushion
            | PickKind::Crystal
            | PickKind::Dragon
            | PickKind::Orb => self
                .pick_family_key(kind, id)
                .and_then(|key| self.pick_base_pos(key)),
            PickKind::Interaction => self
                .client
                .interactions
                .get(&(id as i32))
                .map(|e| [e.position.x, e.position.y, e.position.z]),
            PickKind::RemoteGeneral => self
                .client
                .remote
                .as_ref()?
                .general
                .rows
                .get(&(id as i32))
                .map(|e| e.position),
        }
    }

    /// A member's id, box and pick radius; a client's copy of a non-mob entity takes the box of
    /// its `entity_size` answer.
    fn resolve_pick_member(
        &self,
        lp: &crate::game::ClientTurn,
        member: PickMember,
    ) -> Option<(u32, Aabb, f64)> {
        let id = member.id;
        let kind = member.kind;
        let b = &lp.common.lv.bodies;
        match kind {
            PickKind::RemoteDisplay
            | PickKind::Item
            | PickKind::Orb
            | PickKind::LocalPlayer
            | PickKind::Dragon => None,
            PickKind::Mob => {
                let key = self.pick_family_key(kind, id)?;
                let m = b.mobs.get(key)?;
                let bounds = self.pick_bounds(key)?;
                let base = self.client.replica_store.view().base(key)?;
                (!base.is_removed() && !(&*m.kind.id == "minecraft:player" && m.extra.spectator))
                    .then_some((id, bounds, 0.0))
            }
            PickKind::Boat
            | PickKind::Cart
            | PickKind::ArmorStand
            | PickKind::Tnt
            | PickKind::Falling
            | PickKind::Crystal => {
                let key = self.pick_family_key(kind, id)?;
                let pos = self.pick_base_vec(key)?;
                if kind == PickKind::ArmorStand && !b.armor_stands.get(key)?.is_pickable() {
                    return None;
                }
                let bounds = self.client_copy_box(lp, id, pos, self.pick_bounds(key)?);
                Some((id, bounds, 0.0))
            }
            PickKind::Projectile => {
                let key = self.pick_family_key(kind, id)?;
                let p = b.projectiles.get(key)?;
                if !self.projectile_is_pickable(p) {
                    return None;
                }
                let pos = self.pick_base_vec(key)?;
                let bounds = self.client_copy_box(lp, id, pos, self.pick_bounds(key)?);
                Some((id, bounds, self.projectile_pick_radius(p)))
            }
            PickKind::Trident => {
                let key = self.pick_family_key(kind, id)?;
                let t = b.tridents.get(key)?;
                if !self.trident_is_pickable(t) {
                    return None;
                }
                let pos = self.pick_base_vec(key)?;
                let bounds = self.client_copy_box(lp, id, pos, self.pick_bounds(key)?);
                Some((id, bounds, 1.0))
            }
            PickKind::Rocket => {
                let key = self.pick_family_key(kind, id)?;
                if !self.rocket_is_pickable() {
                    return None;
                }
                let pos = self.pick_base_vec(key)?;
                let bounds = self.client_copy_box(lp, id, pos, self.pick_bounds(key)?);
                Some((id, bounds, 1.0))
            }
            PickKind::General => {
                let key = self.pick_family_key(kind, id)?;
                let r = b.general.get(key)?;
                r.is_pickable()
                    .then(|| self.pick_bounds(key).map(|bounds| (id, bounds, 0.0)))
                    .flatten()
            }
            PickKind::Painting | PickKind::ItemFrame | PickKind::Cushion => {
                let key = self.pick_family_key(kind, id)?;
                Some((id, self.pick_bounds(key)?, 0.0))
            }
            PickKind::Interaction => self.client.interactions.get(&(id as i32)).map(|i| {
                (
                    id,
                    self.client_copy_box(lp, id, i.position, i.bounds()),
                    0.0,
                )
            }),
            PickKind::RemoteGeneral => self
                .client
                .remote
                .as_ref()?
                .general
                .rows
                .get(&(id as i32))
                .filter(|row| general_type_catalog().pickable(row.type_slot))
                .map(|row| (id, row.bounds(), 0.0)),
            PickKind::LocalKnot | PickKind::RemoteKnot => {
                let key = self.pick_family_key(kind, id)?;
                let k = b.knots.get(key)?;
                Some((id, knot_bounds(k.fence), 0.0))
            }
        }
    }

    fn live_entity_bounds_for_pick(&self, lp: &crate::game::ClientTurn, id: u32) -> Option<Aabb> {
        if let Some(key) = self.client.replicas.key_by_wire_i32(id as i32) {
            if let Some(k) = lp.common.lv.bodies.knots.get(key) {
                return Some(knot_bounds(k.fence));
            }
            if self.client.replicas.column_of(key) == Some(ReplicaColumn::Body(Family::Dragon))
                && (self.client.remote.is_some() || id != 0)
            {
                let p = self.pick_base_vec(key)?;
                return Some(Aabb::new(
                    Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
                    Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
                ));
            }
            if let Some(bounds) = self.pick_bounds(key) {
                return Some(bounds);
            }
        }
        if let Some(i) = self.client.interactions.get(&(id as i32)) {
            return Some(i.bounds());
        }
        if let Some(row) = self
            .client
            .remote
            .as_ref()
            .and_then(|r| r.general.rows.get(&(id as i32)))
        {
            return Some(row.bounds());
        }
        None
    }

    /// `cameraEntity.getBoundingBox()` at the camera entity's current position.
    pub(in crate::game::client_side) fn pick_camera_bounds(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<Aabb> {
        if let Some(r) = self.client.remote.as_ref()
            && let Some(cam_id) = r.camera
        {
            if let Some(detached) = r
                .detached_camera
                .as_deref()
                .filter(|d| d.entity_id == cam_id as u32)
            {
                let p = detached.camera.position;
                let v = Vec3::new(p[0], p[1], p[2]);
                return Some(Aabb::new(v, v));
            }
            if cam_id == r.entity_id {
                return lp.common.pl.player.as_ref().map(|p| p.bounds());
            }
            return self.live_entity_bounds_for_pick(lp, cam_id as u32);
        }
        lp.common.pl.player.as_ref().map(|p| p.bounds())
    }

    /// `Level.getEntities(cameraEntity, search_box, EntitySelector.CAN_BE_PICKED)`:
    /// visits ordinary entities in `EntitySectionStorage` order (filtered by raw box),
    /// then appends live dragon parts (unless spectating that dragon).
    pub fn for_each_pickable_in_bounds(
        &self,
        lp: &crate::game::ClientTurn,
        search_box: Aabb,
        mut visit: impl FnMut(u32, Aabb, f64),
    ) {
        {
            self.client
                .client_pick
                .sections
                .borrow_mut()
                .sync_with(lp, self);
        }
        {
            let storage = self.client.client_pick.sections.borrow();
            storage.for_each_in_bounds(search_box, |member| {
                if let Some((id, raw_bb, radius)) = self.resolve_pick_member(lp, member)
                    && !self.is_pick_camera(lp, id)
                    && raw_bb.intersects(search_box)
                {
                    visit(id, raw_bb, radius);
                }
            });
        }
        if let Some((key, d)) = lp.common.lv.bodies.dragons.iter().next() {
            let wire = self.pick_wire(key);
            let dragon_id = wire.unwrap_or(0);
            if !self.is_pick_camera(lp, dragon_id) {
                for i in 0..8 {
                    let part_id = match wire {
                        Some(wire) => {
                            sunrise_gameplay_common::game::dragon_common::dragon_part_id(wire, i)
                        }
                        None => sunrise_gameplay_common::game::dragon_common::SPECIAL + i as u32,
                    };
                    let part_bb = d.part_geometry(i).1;
                    if !self.is_pick_camera(lp, part_id) && part_bb.intersects(search_box) {
                        visit(part_id, part_bb, 0.0);
                    }
                }
            }
        }
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(feature = "client")]
#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::ControlFlow;

    #[test]
    fn section_cursor_uses_entry_order_and_refiles_crossings() {
        let mut storage = PickSectionStorage::default();
        for (id, kind, x) in [
            (31, PickKind::RemoteDisplay, 17.0),
            (92, PickKind::RemoteDisplay, 15.5),
            (55, PickKind::Mob, 14.5),
        ] {
            storage.place(PickMember { kind, id }, [x, 65.5, 3.0]);
        }
        let bounds = Aabb::new(
            Vec3::new(-f64::MAX, 64.0, 0.0),
            Vec3::new(f64::MAX, 68.0, 5.0),
        );
        let search = SectionSearch::new(bounds);
        let visit = |storage: &PickSectionStorage, f: &mut dyn FnMut(u32) -> ControlFlow<()>| {
            let mut after = None;
            while let Some(member) = storage.candidate_after(search, &mut after) {
                f(member.id)?;
            }
            ControlFlow::Continue(())
        };
        let collect = |storage: &PickSectionStorage| {
            let mut ids = Vec::new();
            assert_eq!(
                visit(storage, &mut |id| {
                    ids.push(id);
                    ControlFlow::Continue(())
                }),
                ControlFlow::Continue(())
            );
            ids
        };
        assert_eq!(collect(&storage), [92, 55, 31]);
        storage.move_id(92, [15.25, 65.5, 3.0]);
        assert_eq!(collect(&storage), [92, 55, 31]);
        storage.move_id(92, [16.5, 65.5, 3.0]);
        assert_eq!(collect(&storage), [55, 31, 92]);
        let mut seen = Vec::new();
        assert_eq!(
            visit(&storage, &mut |id| {
                seen.push(id);
                ControlFlow::Break(())
            }),
            ControlFlow::Break(())
        );
        assert_eq!(seen, [55]);
    }
}
