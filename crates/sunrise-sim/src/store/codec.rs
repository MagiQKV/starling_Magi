use super::{
    base::{
        BaseFlags, EntityBase, SHARED_FLAG_GLOWING, SYNCED_BIT_CUSTOM_NAME_VISIBLE,
        SYNCED_BIT_NO_GRAVITY, SYNCED_BIT_SILENT,
    },
    cold::ColdBase,
    tags::{LiveTagsMut, TagAuthority},
};
use crate::entity_nbt::{
    clamp_loaded_motion, clamp_loaded_position, clamp_loaded_rotation, flag_value, short_value,
    uuid_value, valid_custom_name_tag,
};
use crate::save::ownership::{CommitId, OccPath, RecordGen, Uuid};
use crate::save::{doubles, float, floats, read_doubles};
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::{Compound, JavaString, Tag, clone_tag, numeric_int};
use sunrise_core::position::{BlockPos, ChunkPos};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SavePurpose {
    ChunkSave,
    PlayerLogout,
    Structure,
    Inspect { with_id: bool },
    Transfer,
    Clone,
}

impl SavePurpose {
    pub const ALL: [SavePurpose; 7] = [
        Self::ChunkSave,
        Self::PlayerLogout,
        Self::Structure,
        Self::Inspect { with_id: false },
        Self::Inspect { with_id: true },
        Self::Transfer,
        Self::Clone,
    ];

    pub const fn route(self) -> SaveRoute {
        match self {
            Self::ChunkSave => SaveRoute {
                purpose: self,
                select: OccurrenceSelection::SectionRoots,
                top: TopEncode::Save,
                eligibility: Eligibility::ChunkRoot,
                on_refusal: RefusalOutput::Omit,
            },
            Self::PlayerLogout => SaveRoute {
                purpose: self,
                select: OccurrenceSelection::RootVehicle,
                top: TopEncode::Save,
                eligibility: Eligibility::SolePlayerRoot,
                on_refusal: RefusalOutput::Omit,
            },
            Self::Structure => SaveRoute {
                purpose: self,
                select: OccurrenceSelection::TypedBox,
                top: TopEncode::Save,
                eligibility: Eligibility::EverySelected,
                on_refusal: RefusalOutput::EmptyTopRow,
            },
            Self::Inspect { with_id } => SaveRoute {
                purpose: self,
                select: OccurrenceSelection::RequestedLive { mounted: true },
                top: TopEncode::SaveWithoutId { with_id },
                eligibility: Eligibility::AnyLive,
                on_refusal: RefusalOutput::Omit,
            },
            Self::Transfer | Self::Clone => SaveRoute {
                purpose: self,
                select: OccurrenceSelection::RequestedLive { mounted: true },
                top: TopEncode::SaveWithoutId { with_id: false },
                eligibility: Eligibility::AnyLive,
                on_refusal: RefusalOutput::Omit,
            },
        }
    }
}

/// The top-level operation of one traversal; nested rows always use `SaveAsPassenger`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TopEncode {
    /// Vanilla `Entity.save`: id plus `saveWithoutId`; a passenger refuses.
    Save,
    /// Vanilla `saveWithoutId`, mounted or not.
    SaveWithoutId { with_id: bool },
    /// Vanilla `saveAsPassenger`: refuses a non-saving removal reason or a missing encode id.
    SaveAsPassenger,
}

impl TopEncode {
    pub const fn can_refuse(self) -> bool {
        matches!(self, Self::Save | Self::SaveAsPassenger)
    }
}

/// How a passenger row is encoded under any route.
pub const NESTED_TOP: TopEncode = TopEncode::SaveAsPassenger;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefusalOutput {
    Omit,
    /// Keeps the top-level row with its position, block pos and an empty compound.
    EmptyTopRow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OccurrenceSelection {
    SectionRoots,
    RootVehicle,
    TypedBox,
    RequestedLive { mounted: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Eligibility {
    /// Not a passenger, saving removal reason, not a sole-player tree, not owned elsewhere by K11.O.
    ChunkRoot,
    /// `root != player && count_player_passengers(root) == 1`.
    SolePlayerRoot,
    EverySelected,
    AnyLive,
}

/// Declares occurrence selection and the top-level operation for one purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SaveRoute {
    pub purpose: SavePurpose,
    pub select: OccurrenceSelection,
    pub top: TopEncode,
    pub eligibility: Eligibility,
    pub on_refusal: RefusalOutput,
}

impl SaveRoute {
    pub const fn can_refuse(&self) -> bool {
        self.top.can_refuse()
    }

    /// The row a refused top-level occurrence leaves, or none when the route never refuses.
    pub const fn refusal_output(&self) -> Option<RefusalOutput> {
        if self.can_refuse() {
            Some(self.on_refusal)
        } else {
            None
        }
    }
}

const _: () = {
    let mut i = 0;
    while i < SavePurpose::ALL.len() {
        let route = SavePurpose::ALL[i].route();
        assert!(route.can_refuse() || matches!(route.on_refusal, RefusalOutput::Omit));
        assert!(!matches!(route.top, TopEncode::SaveAsPassenger));
        i += 1;
    }
    assert!(matches!(
        SavePurpose::Structure.route().on_refusal,
        RefusalOutput::EmptyTopRow
    ));
    assert!(matches!(
        SavePurpose::Inspect { with_id: true }.route().top,
        TopEncode::SaveWithoutId { with_id: true }
    ));
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BranchId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(pub u64);

/// A persistent occurrence a retained branch hangs from; `E` is the live entity id of the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Anchor<E> {
    Live(E),
    Branch(BranchId),
    Root { chunk: ChunkPos, rank: u32 },
}

/// The sibling occurrence a retained branch followed in its source record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SiblingMark<E> {
    Live(E),
    Branch(BranchId),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RecordOrigin {
    Region { chunk: ChunkPos, rev: u64 },
    Pending { rev: u64 },
    LegacyTerrain,
    Generated,
    PlayerFile { player: Uuid, rev: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Provenance {
    pub origin: RecordOrigin,
    pub path: OccPath,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetainedBranch<E> {
    pub id: BranchId,
    pub anchor: Anchor<E>,
    pub after: Option<SiblingMark<E>>,
    pub ordinal: u16,
    pub tag: Compound,
    pub intake: Provenance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanState {
    Staged,
    Published,
    Committing(CommitId),
    Durable(Revision),
    Retired,
}

/// How one decoded root ended; refused and opaque nodes keep their compound as a retained branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeOutcome<E, W> {
    Accepted(E),
    Refused { why: W, branch: BranchId },
    Opaque { branch: BranchId },
}

pub struct PlanRoot<E> {
    pub uuid: Uuid,
    pub outcome: NodeOutcome<E, ()>,
}

pub struct RecordPlan<E> {
    pub source: Provenance,
    pub revision: u64,
    pub roots: Vec<PlanRoot<E>>,
    pub state: PlanState,
    pub target: Option<RecordGen>,
}

impl<E> RecordPlan<E> {
    /// A chunk whose plan is `Committing` keeps the previous generation authoritative.
    pub const fn previous_generation_authoritative(&self) -> bool {
        matches!(self.state, PlanState::Committing(_))
    }
}

/// Opaque roots and the branches anchored to them, in captured root rank.
pub struct SectionLedger<E> {
    pub roots: Vec<RetainedBranch<E>>,
}

impl<E> Default for SectionLedger<E> {
    fn default() -> Self {
        Self { roots: Vec::new() }
    }
}

impl<E> SectionLedger<E> {
    pub fn new() -> Self {
        Self::default()
    }

    /// One past the highest branch id the ledger holds, starting at 1.
    pub fn next_branch_id(&self) -> BranchId {
        BranchId(
            self.roots
                .iter()
                .map(|b| b.id.0)
                .max()
                .map_or(1, |top| top + 1),
        )
    }

    /// Keeps `(chunk, rank, ordinal)` order; a branch that is not root-anchored sorts last.
    pub fn insert_root(&mut self, branch: RetainedBranch<E>) {
        debug_assert!(matches!(branch.anchor, Anchor::Root { .. }));
        let key = root_key(&branch);
        let at = self.roots.partition_point(|held| root_key(held) <= key);
        self.roots.insert(at, branch);
    }

    pub fn roots_for_chunk(&self, chunk: ChunkPos) -> impl Iterator<Item = &RetainedBranch<E>> {
        self.roots.iter().filter(move |b| in_chunk(b, chunk))
    }

    /// Takes the chunk's opaque roots out of the ledger, in rank order, to write or re-admit them.
    pub fn drain_chunk(&mut self, chunk: ChunkPos) -> Vec<RetainedBranch<E>> {
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.roots)
            .into_iter()
            .partition(|b| in_chunk(b, chunk));
        self.roots = kept;
        taken
    }

    /// A chunk dropped without a write: the ledger forgets its roots and hands them back.
    pub fn remove_chunk(&mut self, chunk: ChunkPos) -> Vec<RetainedBranch<E>> {
        self.drain_chunk(chunk)
    }
}

fn in_chunk<E>(branch: &RetainedBranch<E>, chunk: ChunkPos) -> bool {
    matches!(&branch.anchor, Anchor::Root { chunk: at, .. } if *at == chunk)
}

fn root_key<E>(branch: &RetainedBranch<E>) -> (i32, i32, u32, u16) {
    match &branch.anchor {
        Anchor::Root { chunk, rank } => (chunk.x, chunk.z, *rank, branch.ordinal),
        _ => (i32::MAX, i32::MAX, u32::MAX, branch.ordinal),
    }
}

/// One emitted passenger slot of a parent: a live seat or a retained branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Occurrence<E> {
    Live(E),
    Retained(BranchId),
}

impl<E> From<SiblingMark<E>> for Occurrence<E> {
    fn from(mark: SiblingMark<E>) -> Self {
        match mark {
            SiblingMark::Live(e) => Self::Live(e),
            SiblingMark::Branch(b) => Self::Retained(b),
        }
    }
}

/// The one passenger order of every route: live seats in graph order, each retained branch after its `after` sibling, else after the nearest earlier branch, else first.
pub fn merge_passenger_order<E: Copy + PartialEq>(
    live: &[E],
    retained: &[RetainedBranch<E>],
) -> Vec<Occurrence<E>> {
    let mut emitted: Vec<Occurrence<E>> = live.iter().copied().map(Occurrence::Live).collect();
    let mut pending: Vec<&RetainedBranch<E>> = retained.iter().collect();
    pending.sort_by_key(|b| (b.ordinal, b.id));
    let mut placed: Vec<&RetainedBranch<E>> = Vec::with_capacity(pending.len());
    for branch in pending {
        let slot = insertion_slot(&emitted, &placed, branch);
        emitted.insert(slot, Occurrence::Retained(branch.id));
        placed.push(branch);
    }
    emitted
}

fn insertion_slot<E: Copy + PartialEq>(
    emitted: &[Occurrence<E>],
    placed: &[&RetainedBranch<E>],
    branch: &RetainedBranch<E>,
) -> usize {
    let position_of = |occurrence: Occurrence<E>| emitted.iter().position(|o| *o == occurrence);
    if let Some(at) = branch.after.and_then(|mark| position_of(mark.into())) {
        let mut slot = at + 1;
        while let Some(Occurrence::Retained(id)) = emitted.get(slot)
            && placed
                .iter()
                .any(|p| p.id == *id && p.after == branch.after)
        {
            slot += 1;
        }
        return slot;
    }
    placed
        .iter()
        .rev()
        .find(|earlier| earlier.ordinal < branch.ordinal)
        .and_then(|earlier| position_of(Occurrence::Retained(earlier.id)))
        .map_or(0, |at| at + 1)
}

/// Position data the `EmptyTopRow` output keeps for a refused structure row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmptyRowAnchor {
    pub pos: [f64; 3],
    pub block_pos: BlockPos,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decoded<T> {
    Known(T),
    Opaque,
    Disabled,
    Invalid,
}

/// Fields of the entity body in vanilla `saveWithoutId` order, with `Entity.load` clamps; never selects, admits or retains.
pub trait BaseCodec {
    type Body;
    type Error;

    fn write_base(&self, body: &Self::Body, out: &mut Compound);
    fn read_base(&self, tag: &Compound, body: &mut Self::Body) -> Result<(), Self::Error>;
}

/// One family's leaf codec; `finalize` runs on every load route including `/data merge`.
pub trait FamilyCodec<T> {
    const OWNS: &'static [&'static str];

    fn write_fields(value: &T, out: &mut Compound);
    fn read_fields(tag: &Compound) -> Decoded<T>;
    fn finalize(value: &mut T);
}

/// Top-level keys `Entity.saveWithoutId` and `Entity.load` own; any other key of a record is kept verbatim.
pub const BASE_KNOWN_KEYS: &[&str] = &[
    "id",
    "Pos",
    "Motion",
    "Rotation",
    "FallDistance",
    "fall_distance",
    "Fire",
    "Air",
    "OnGround",
    "Invulnerable",
    "PortalCooldown",
    "UUID",
    "CustomName",
    "CustomNameVisible",
    "Silent",
    "NoGravity",
    "Glowing",
    "TicksFrozen",
    "HasVisualFire",
    "Tags",
    "Passengers",
    "data",
    "sunrise:attachments",
    "neoforge:attachments",
];

/// Every top-level entry whose key is not in `known_keys`, in compound traversal order; a key that is not valid UTF-8 has no `String` form and is not captured.
pub fn capture_unknown_top_level(tag: &Compound, known_keys: &[&str]) -> Vec<(String, Tag)> {
    tag.iter()
        .filter_map(|(key, value)| {
            let key = key.to_string().ok()?;
            (!known_keys.contains(&key.as_str())).then(|| (key, clone_tag(value)))
        })
        .collect()
}

/// Writes the captured entries after the known keys, never replacing a key `out` already holds.
pub fn write_unknown_top_level(unknown: &[(String, Tag)], out: &mut Compound) {
    for (key, value) in unknown {
        let key = JavaString::from(key.as_str());
        if !out.contains_key(&key) {
            out.insert(key, clone_tag(value));
        }
    }
}

/// Borrowed view of preserved unknown NBT on an entity row: a complete raw image or filtered entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnknownNbtView<'a> {
    Raw(&'a Tag),
    Filtered(&'a [(String, Tag)]),
}

/// Emits genuine unknown top-level keys from a raw compound in original order, preserving non-UTF8 keys and skipping base and family-owned keys.
pub fn write_unknown_from_raw(raw: &Tag, family_known_keys: &[&str], out: &mut Compound) {
    let Tag::Compound(fields) = raw else {
        return;
    };
    for (key, value) in fields.iter() {
        if key.to_string().ok().is_some_and(|name| {
            BASE_KNOWN_KEYS.contains(&name.as_str()) || family_known_keys.contains(&name.as_str())
        }) {
            continue;
        }
        if !out.contains_key(key) {
            out.insert(key.clone(), clone_tag(value));
        }
    }
}

/// Emits preserved unknown top-level entries from either a raw image or filtered entries without overwriting keys already in `out`.
pub fn write_unknown_overlay(
    unknown: UnknownNbtView<'_>,
    family_known_keys: &[&str],
    out: &mut Compound,
) {
    match unknown {
        UnknownNbtView::Raw(raw) => write_unknown_from_raw(raw, family_known_keys, out),
        UnknownNbtView::Filtered(entries) => write_unknown_top_level(entries, out),
    }
}

fn read_tag_list(tag: &Compound) -> Vec<JavaString> {
    match tag.get_str("Tags") {
        Some(Tag::List(items)) => items
            .iter()
            .filter_map(|item| match item {
                Tag::String(tag) => Some(tag.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `Entity.load` into a new body: a fresh default-capacity set, tags inserted in NBT order with no cap.
pub fn load_tags_fresh(tag: &Compound, cold: &mut ColdBase) {
    cold.set_initial_tags(TagAuthority::load_fresh(read_tag_list(tag)));
}

/// `Entity.load` on a live body: the existing set keeps its bucket count and the write is journaled.
pub fn reload_tags_in_place(tag: &Compound, live: &mut LiveTagsMut<'_>) {
    live.reload_in_place(read_tag_list(tag));
}

/// `Entity.saveWithoutId`: the tags in set traversal order, left out when empty.
pub fn write_tags(cold: &ColdBase, out: &mut Compound) {
    let tags = TagAuthority::encode_in_order(cold.tags());
    if !tags.is_empty() {
        out.insert(
            "Tags".into(),
            Tag::List(tags.into_iter().map(Tag::String).collect()),
        );
    }
}

/// The base fields of a store body (`EntityBase` and its `ColdBase`) in `saveWithoutId` order with `Entity.load` clamps.
pub struct EntityBaseCodec;

impl EntityBaseCodec {
    /// Writes `base`, `cold` tags, and the typed unknown-NBT overlay (`Raw` or `Filtered`) in `saveWithoutId` order.
    pub fn write_base_with_unknown(
        &self,
        base: &EntityBase,
        cold: &ColdBase,
        unknown: UnknownNbtView<'_>,
        family_known_keys: &[&str],
        out: &mut Compound,
    ) {
        let position = base.position();
        out.insert("Pos".into(), doubles(&[position.x, position.y, position.z]));
        let motion = base.velocity;
        out.insert("Motion".into(), doubles(&[motion.x, motion.y, motion.z]));
        out.insert("Rotation".into(), floats(&[base.yaw, base.pitch]));
        out.insert(
            "fall_distance".into(),
            Tag::Double(base.fall_distance.to_bits()),
        );
        out.insert("Fire".into(), Tag::Short(base.fire_ticks as i16));
        let synced = base.synced();
        out.insert("Air".into(), Tag::Short(synced.air as i16));
        let flag = |on: bool| Tag::Byte(i8::from(on));
        out.insert(
            "OnGround".into(),
            flag(base.flags.contains(BaseFlags::ON_GROUND)),
        );
        out.insert(
            "Invulnerable".into(),
            flag(base.flags.contains(BaseFlags::INVULNERABLE)),
        );
        out.insert("PortalCooldown".into(), Tag::Int(base.portal_cooldown));
        out.insert("UUID".into(), Tag::IntArray(base.uuid.to_vec()));
        if let Some(name) = cold.custom_name() {
            out.insert("CustomName".into(), clone_tag(name));
        }
        for (key, on) in [
            ("CustomNameVisible", synced.custom_name_visible()),
            ("Silent", synced.silent()),
            ("NoGravity", synced.no_gravity()),
            ("Glowing", synced.shared_flag(SHARED_FLAG_GLOWING)),
        ] {
            if on {
                out.insert(key.into(), flag(true));
            }
        }
        if synced.ticks_frozen > 0 {
            out.insert("TicksFrozen".into(), Tag::Int(synced.ticks_frozen));
        }
        if base.flags.contains(BaseFlags::HAS_VISUAL_FIRE) {
            out.insert("HasVisualFire".into(), flag(true));
        }
        write_tags(cold, out);
        write_unknown_overlay(unknown, family_known_keys, out);
    }
}

impl BaseCodec for EntityBaseCodec {
    type Body = (EntityBase, ColdBase);
    type Error = ();

    fn write_base(&self, body: &Self::Body, out: &mut Compound) {
        let (base, cold) = body;
        self.write_base_with_unknown(
            base,
            cold,
            UnknownNbtView::Filtered(&cold.unknown_nbt),
            &[],
            out,
        );
    }

    fn read_base(&self, tag: &Compound, body: &mut Self::Body) -> Result<(), ()> {
        let (base, cold) = body;
        let [x, y, z] = read_doubles::<3>(tag.get_str("Pos")).ok_or(())?;
        let position = clamp_loaded_position(Vec3::new(x, y, z));
        if !position.is_finite() {
            return Err(());
        }
        base.set_position_raw(position);
        let motion = read_doubles::<3>(tag.get_str("Motion"))
            .map_or(Vec3::ZERO, |m| Vec3::new(m[0], m[1], m[2]));
        base.velocity = clamp_loaded_motion(motion);
        let rotation = read_doubles::<2>(tag.get_str("Rotation"))
            .map_or([0.0; 2], |r| [r[0] as f32, r[1] as f32]);
        [base.yaw, base.pitch] = clamp_loaded_rotation(rotation);
        base.fall_distance = float(tag.get_str("fall_distance")).unwrap_or(0.0);
        base.fire_ticks = short_value(tag.get_str("Fire"), 0);
        let flag = |key: &str| flag_value(tag.get_str(key), false);
        base.flags.set(BaseFlags::ON_GROUND, flag("OnGround"));
        base.flags
            .set(BaseFlags::INVULNERABLE, flag("Invulnerable"));
        base.flags
            .set(BaseFlags::HAS_VISUAL_FIRE, flag("HasVisualFire"));
        base.portal_cooldown = tag
            .get_str("PortalCooldown")
            .and_then(numeric_int)
            .unwrap_or(0);
        if let Some(uuid) = tag.get_str("UUID").and_then(uuid_value) {
            base.uuid = uuid;
        }
        let synced = base.synced_mut();
        synced.air = short_value(tag.get_str("Air"), synced.air);
        synced.set_bit_raw(SYNCED_BIT_CUSTOM_NAME_VISIBLE, flag("CustomNameVisible"));
        synced.set_bit_raw(SYNCED_BIT_SILENT, flag("Silent"));
        synced.set_bit_raw(SYNCED_BIT_NO_GRAVITY, flag("NoGravity"));
        if flag("Glowing") {
            synced.shared_flags |= SHARED_FLAG_GLOWING;
        } else {
            synced.shared_flags &= !SHARED_FLAG_GLOWING;
        }
        synced.ticks_frozen = tag
            .get_str("TicksFrozen")
            .and_then(numeric_int)
            .unwrap_or(0);
        cold.custom_name = tag
            .get_str("CustomName")
            .filter(|name| valid_custom_name_tag(name))
            .map(|name| std::sync::Arc::new(clone_tag(name)));
        load_tags_fresh(tag, cold);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(
        id: u64,
        anchor: Anchor<u32>,
        after: Option<SiblingMark<u32>>,
        ordinal: u16,
    ) -> RetainedBranch<u32> {
        RetainedBranch {
            id: BranchId(id),
            anchor,
            after,
            ordinal,
            tag: Compound::new(),
            intake: Provenance {
                origin: RecordOrigin::Generated,
                path: OccPath::new(),
            },
        }
    }

    fn at(live: u32) -> Anchor<u32> {
        Anchor::Live(live)
    }

    #[test]
    fn retained_branches_follow_their_sibling_else_the_nearest_earlier_branch_else_lead() {
        let retained = [
            branch(1, at(0), Some(SiblingMark::Live(2)), 1),
            branch(2, at(0), Some(SiblingMark::Branch(BranchId(1))), 2),
            branch(3, at(0), Some(SiblingMark::Live(9)), 0),
            branch(4, at(0), Some(SiblingMark::Live(3)), 4),
            branch(5, at(0), Some(SiblingMark::Live(3)), 5),
        ];
        let merged = merge_passenger_order(&[1, 2, 3], &retained);
        let retained_id = |id| Occurrence::Retained(BranchId(id));
        assert_eq!(
            merged,
            [
                retained_id(3),
                Occurrence::Live(1),
                Occurrence::Live(2),
                retained_id(1),
                retained_id(2),
                Occurrence::Live(3),
                retained_id(4),
                retained_id(5),
            ]
        );
    }

    #[test]
    fn a_missing_sibling_falls_back_to_the_earlier_branch_in_ordinal_order() {
        let retained = [
            branch(7, at(0), Some(SiblingMark::Live(8)), 3),
            branch(6, at(0), Some(SiblingMark::Live(8)), 1),
        ];
        let merged = merge_passenger_order(&[1], &retained);
        assert_eq!(
            merged,
            [
                Occurrence::Retained(BranchId(6)),
                Occurrence::Retained(BranchId(7)),
                Occurrence::Live(1),
            ]
        );
    }

    #[test]
    fn the_ledger_keeps_roots_in_chunk_and_rank_order_and_hands_a_chunk_back() {
        let root = |id, x, rank, ordinal| {
            branch(
                id,
                Anchor::Root {
                    chunk: ChunkPos::new(x, 0),
                    rank,
                },
                None,
                ordinal,
            )
        };
        let mut ledger = SectionLedger::<u32>::new();
        assert_eq!(ledger.next_branch_id(), BranchId(1));
        ledger.insert_root(root(3, 1, 0, 0));
        ledger.insert_root(root(1, 0, 2, 0));
        ledger.insert_root(root(2, 0, 1, 0));
        assert_eq!(ledger.next_branch_id(), BranchId(4));
        let ids = |ledger: &SectionLedger<u32>, x| -> Vec<u64> {
            ledger
                .roots_for_chunk(ChunkPos::new(x, 0))
                .map(|b| b.id.0)
                .collect()
        };
        assert_eq!(ids(&ledger, 0), [2, 1]);
        let drained: Vec<u64> = ledger
            .drain_chunk(ChunkPos::new(0, 0))
            .iter()
            .map(|b| b.id.0)
            .collect();
        assert_eq!(drained, [2, 1]);
        assert!(ids(&ledger, 0).is_empty());
        assert_eq!(ids(&ledger, 1), [3]);
        assert_eq!(ledger.remove_chunk(ChunkPos::new(1, 0)).len(), 1);
        assert!(ledger.roots.is_empty());
    }

    #[test]
    fn unknown_top_level_keys_are_kept_and_never_replace_a_written_key() {
        let tag = Compound::from_iter([
            ("Pos".into(), Tag::Int(1)),
            ("mod:extra".into(), Tag::Int(2)),
        ]);
        let unknown = capture_unknown_top_level(&tag, BASE_KNOWN_KEYS);
        assert_eq!(unknown, [("mod:extra".to_owned(), Tag::Int(2))]);
        let mut out = Compound::new();
        out.insert("mod:extra".into(), Tag::Int(9));
        write_unknown_top_level(&unknown, &mut out);
        assert_eq!(out.get_str("mod:extra"), Some(&Tag::Int(9)));
        let mut fresh = Compound::new();
        write_unknown_top_level(&unknown, &mut fresh);
        assert_eq!(fresh.get_str("mod:extra"), Some(&Tag::Int(2)));
    }

    #[test]
    fn unknown_from_raw_preserves_non_utf8_order_and_skips_known_keys() {
        let non_utf8 = JavaString(vec![0xD800, u16::from(b'k')]);
        assert!(non_utf8.to_string().is_err());

        let mut raw_fields = Compound::new();
        raw_fields.insert("CustomName".into(), Tag::String("deleted".into()));
        raw_fields.insert("Item".into(), Tag::Int(7));
        raw_fields.insert("mod:existing".into(), Tag::Int(1));
        raw_fields.insert("mod:BB".into(), Tag::Int(2));
        raw_fields.insert("mod:Aa".into(), Tag::Int(3));
        raw_fields.insert(non_utf8.clone(), Tag::Int(4));
        raw_fields.insert("".into(), Tag::Int(5));
        let raw = Tag::Compound(raw_fields);

        let mut out = Compound::new();
        out.insert("mod:existing".into(), Tag::Int(99));
        write_unknown_overlay(UnknownNbtView::Raw(&raw), &["Item"], &mut out);

        assert_eq!(out.get_str("CustomName"), None);
        assert_eq!(out.get_str("Item"), None);
        assert_eq!(out.get_str("mod:existing"), Some(&Tag::Int(99)));
        assert_eq!(out.get(&non_utf8), Some(&Tag::Int(4)));
        assert_eq!(out.get_str(""), Some(&Tag::Int(5)));
        let bucket_order: Vec<&JavaString> = out
            .keys()
            .filter(|k| **k == JavaString::from("mod:BB") || **k == JavaString::from("mod:Aa"))
            .collect();
        assert_eq!(
            bucket_order,
            [&JavaString::from("mod:BB"), &JavaString::from("mod:Aa")]
        );

        let mut rev_fields = Compound::new();
        rev_fields.insert("mod:Aa".into(), Tag::Int(1));
        rev_fields.insert("mod:BB".into(), Tag::Int(2));
        let mut rev_out = Compound::new();
        write_unknown_from_raw(&Tag::Compound(rev_fields), &[], &mut rev_out);
        let rev_keys: Vec<&JavaString> = rev_out.keys().collect();
        assert_eq!(
            rev_keys,
            [&JavaString::from("mod:Aa"), &JavaString::from("mod:BB")]
        );

        let mut non_compound_out = Compound::new();
        write_unknown_from_raw(&Tag::Int(123), &[], &mut non_compound_out);
        write_unknown_overlay(UnknownNbtView::Raw(&Tag::End), &[], &mut non_compound_out);
        assert!(non_compound_out.is_empty());
    }

    #[test]
    fn write_base_with_unknown_uses_raw_view_without_serializing_wrapper() {
        let base = EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            mod_api::__private::entity_types::PIG,
            [1, 2, 3, 4],
            Vec3::ZERO,
            crate::store::base::DEFAULT_MAX_AIR,
        );
        let non_utf8 = JavaString(vec![0xD800, u16::from(b'x')]);
        let mut raw_fields = Compound::new();
        raw_fields.insert("CustomName".into(), Tag::String("deleted".into()));
        raw_fields.insert("Item".into(), Tag::Int(10));
        raw_fields.insert("mod:extra".into(), Tag::Int(20));
        raw_fields.insert(non_utf8.clone(), Tag::Int(30));

        let mut cold = ColdBase::new();
        cold.unknown_nbt
            .push((String::new(), Tag::Compound(raw_fields)));
        let raw = &cold.unknown_nbt[0].1;

        let mut out = Compound::new();
        EntityBaseCodec.write_base_with_unknown(
            &base,
            &cold,
            UnknownNbtView::Raw(raw),
            &["Item"],
            &mut out,
        );
        assert_eq!(out.get_str(""), None);
        assert_eq!(out.get_str("CustomName"), None);
        assert_eq!(out.get_str("Item"), None);
        assert_eq!(out.get_str("mod:extra"), Some(&Tag::Int(20)));
        assert_eq!(out.get(&non_utf8), Some(&Tag::Int(30)));

        let mut filtered_cold = ColdBase::new();
        filtered_cold
            .unknown_nbt
            .push(("mod:kept".to_owned(), Tag::Int(7)));
        let mut filtered_out = Compound::new();
        EntityBaseCodec.write_base(&(base, filtered_cold), &mut filtered_out);
        assert_eq!(filtered_out.get_str("mod:kept"), Some(&Tag::Int(7)));
    }
}
