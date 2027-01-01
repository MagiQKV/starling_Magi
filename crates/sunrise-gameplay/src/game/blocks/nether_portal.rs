//! Nether portals for the player and the other entities:
//! `Entity.setAsInsidePortal` / `handlePortal` with `PortalProcessor`,
//! `NetherPortalBlock.getPortalTransitionTime` and `getPortalDestination`
//! (`PortalForcer` through `sunrise_world::level::portal_travel`), and
//! `LocalPlayer.handlePortalTransitionEffect`. Items and mobs also go through
//! End portals here (`EndPortalBlock.entityInside` / `getPortalDestination`);
//! the player's End portals are game/world/end.rs's.
use super::actors::ActorRef;
use super::server_travel::TravelCause;
use super::{Dim, Result};
use crate::game::entity_server::ServerEntity as _;
use crate::game::server_side::transfer::{TransferCause, TransferIntent};
use crate::game::{server_side::levels::LevelId, state_seam::LevelWrite};
use mod_api::EntityId;
use std::collections::BTreeSet;
use sunrise_core::{
    geometry::{Aabb, Axis, Vec3},
    position::BlockPos,
};
use sunrise_gameplay::teleport_transition::{TeleportMotion, Transition, cart_known_movement_with};
use sunrise_gameplay_common::game::block_props::BlockPropsGameExt2 as _;
use sunrise_gameplay_common::game::entity::Entity as _;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_level::fast_hash::{FxHashMap, FxHashSet};
use sunrise_level::world::{EntityReadGen, LoadedEntityChunk};
use sunrise_sim::mobs::{Species, spawn_rules};
use sunrise_sim::nether_portal::{ENTITY_DELAY, PLAYER_DELAY, PortalState};
use sunrise_sim::store::{
    base::EntityBase, family::Family, key::EntityKey, occupant::ServerOccupant, owner::ServerTarget,
};
use sunrise_world::level::flags as level_flags;
use {
    sunrise_core::nbt::Tag,
    sunrise_world::level::portal_travel::{
        BorderBounds, FoundRectangle, closest_portal, collision_free_position, exit_position,
        largest_rectangle_around, relative_position,
    },
};

/// Maps `$f` over the live body of `$key` when its family is one the portal passes read through `ServerEntity`.
macro_rules! server_entity {
    ($bodies:expr, $store:expr, $family:expr, $key:expr, |$e:ident| $out:expr) => {{
        let bodies = $bodies;
        let store = $store;
        let key = $key;
        sunrise_gameplay_common::level_body!(
            walked,
            get,
            bodies,
            $family,
            key,
            mob = own(sunrise_sim::mobs::mob_read(&bodies.mobs, store, key)),
            $e => $out
        )
    }};
}

/// The portal reads of a mob row beside its base and synced slots, which `server_entity!` takes in place of a `ServerEntity` body.
trait MobPortal {
    fn is_vehicle(&self) -> bool;
    fn portal_after_move(&self) -> bool;
    fn portal_from(&self) -> Option<Vec3>;
    fn portal_sweeps(&self, base: &EntityBase) -> bool;
    fn portal_size(&self) -> Option<(f32, f32)>;
    fn sweeps_portals(&self) -> bool;
    fn can_use_portal(
        &self,
        base: &EntityBase,
        lp: &crate::game::server_side::ServerTurn,
        game: &crate::game::ServerGame<'_>,
    ) -> bool;
}

impl MobPortal for sunrise_sim::mobs::MobRead<'_> {
    fn is_vehicle(&self) -> bool {
        false
    }
    fn portal_after_move(&self) -> bool {
        false
    }
    fn portal_from(&self) -> Option<Vec3> {
        None
    }
    fn portal_sweeps(&self, _base: &EntityBase) -> bool {
        true
    }
    fn portal_size(&self) -> Option<(f32, f32)> {
        Some((self.mob.width(), self.mob.height()))
    }
    fn sweeps_portals(&self) -> bool {
        true
    }
    fn can_use_portal(
        &self,
        _base: &EntityBase,
        lp: &crate::game::server_side::ServerTurn,
        game: &crate::game::ServerGame<'_>,
    ) -> bool {
        game.mob_portal_eligible(lp, *self)
    }
}

/// The storage family of a live entity's kind.
fn family_of(base: &EntityBase) -> Option<Family> {
    store_family(base.kind)
}

/// The store key of entity `id` in the level in place.
fn entity_key_here(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    match lp.common.lv.store.by_id(EntityId::new(id)?)? {
        ServerOccupant::Entity(key) => Some(key),
        ServerOccupant::Player(_) => None,
    }
}

/// `VehicleEntity.getDimensionChangingDelay`: boats and minecarts.
pub(in crate::game) const VEHICLE_DELAY: i32 = 10;
/// `Projectile.getDimensionChangingDelay`.
pub(in crate::game) const PROJECTILE_DELAY: i32 = 2;

/// One level's loaded state the portal search reads: the level in place or a parked one.
pub struct PortalSide<'a> {
    pub(in crate::game) dim: Dim,
    pub world: &'a sunrise_level::world::World,
    pub(in crate::game) border: &'a sunrise_level::worldborder::WorldBorder,
}

impl PortalSide<'_> {
    /// `PortalForcer`'s search radius in blocks: 16 into the Nether, 128 out of it.
    pub(in crate::game) fn search_radius(to_nether: bool) -> i32 {
        if to_nether { 16 } else { 128 }
    }
    /// The chunks the search of `radius` around chunk (`cx`, `cz`) reads.
    pub(in crate::game) fn search_chunks(
        cx: i32,
        cz: i32,
        radius: i32,
    ) -> impl Iterator<Item = (i32, i32)> {
        let reach = radius.div_euclid(16) + 1;
        (cz - reach..=cz + reach).flat_map(move |z| (cx - reach..=cx + reach).map(move |x| (x, z)))
    }
    pub(in crate::game::server_side) fn bounds_of(
        border: &sunrise_level::worldborder::WorldBorder,
    ) -> BorderBounds {
        let [min_x, min_z, max_x, max_z] = border.bounds();
        BorderBounds {
            min_x,
            min_z,
            max_x,
            max_z,
        }
    }
}

/// Where in its portal a traveller stood, and where its exit is to be found.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub dim: Dim,
    /// The border-clamped, scaled position (`approximateExitPos`).
    pub approximate: BlockPos,
    pub(in crate::game) entry_x_axis: bool,
    pub(in crate::game) offset: Vec3,
    pub(in crate::game) width: f32,
    pub(in crate::game) height: f32,
    /// Through an End portal: `approximate` is the End's spawn point, or the
    /// world spawn in its level.
    pub(in crate::game) end: bool,
    /// Through an End portal out of the End, to the world spawn's level, which may be the End
    /// itself: no platform is built there.
    pub(in crate::game) from_end: bool,
}

impl Plan {
    /// `EndPortalBlock.getPortalDestination` for an entity other than a
    /// player in `from`: the End's spawn point, or out of the End the
    /// world spawn `world_spawn` in its level `spawn_level` (`respawnData.dimension()`).
    pub fn end_portal(
        from: Dim,
        spawn_level: Dim,
        world_spawn: BlockPos,
        width: f32,
        height: f32,
    ) -> Self {
        let from_end = from == Dim::End;
        let (dim, approximate) = if from_end {
            (spawn_level, world_spawn)
        } else {
            let [x, y, z] = sunrise_gameplay_common::game::end_state::END_SPAWN;
            (Dim::End, BlockPos::new(x, y, z))
        };
        Self {
            dim,
            approximate,
            entry_x_axis: true,
            offset: Vec3::ZERO,
            width,
            height,
            end: true,
            from_end,
        }
    }
}

/// What the arriving root's motion becomes once its transfer commits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::game) enum ArrivalMotion {
    Keep,
    /// Turned about y by a Nether portal's rotation, in degrees.
    Turn(f32),
    Set(Vec3),
}

/// What a portal crossing applies to its root after the commit, beside its `Transition`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::game) struct ArrivalEffects {
    pub(in crate::game) motion: ArrivalMotion,
}

/// A portal crossing waiting for its destination chunks; the traveller stays live in its source level until then.
#[derive(Clone, Copy, Debug)]
pub struct PendingPortal {
    pub root: ActorRef,
    pub plan: Plan,
    pub cause: TravelCause,
}

/// A pending crossing imported one-way from a legacy `data/sunrise_portal_arrivals.dat` file.
#[derive(Clone, Debug)]
pub struct LegacyPortalArrival {
    pub plan: Plan,
    pub tag: Tag,
    /// The file entry it was decoded from, written back until its landing is on disk.
    entry: Tag,
    /// The chunk an earlier run landed it in: that landing may already be saved there.
    landed: Option<(i32, i32)>,
    tree: LegacyTree,
    /// Its landing's record was not proven durable in this run, so it lands again only after a reopen.
    waits: bool,
    retirement: Retirement,
}

impl LegacyPortalArrival {
    /// Whether it still lands in `dim`: not waiting for a reopen, nor for its file entry to retire.
    fn lands_in(&self, dim: Dim) -> bool {
        self.plan.dim == dim && !self.waits && self.retirement == Retirement::Kept
    }
}

/// How far a legacy entry whose landing is durably held has left the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retirement {
    /// The file keeps listing it.
    Kept,
    /// Its landing is durable, and the next rewrite that succeeds leaves it out and releases its tree.
    Pending,
}

/// A legacy tree whose file entry is retired, waiting for its level's portal step to join from the opaque record that kept it.
#[derive(Debug)]
struct ReleasedLegacy {
    dim: Dim,
    chunk: (i32, i32),
    tree: LegacyTree,
}

/// What a legacy landing becomes once its chunk's record was written with its tree.
#[derive(Debug, PartialEq, Eq)]
enum LegacySettled {
    /// Durable and gone from the file: the tree is released to join the level.
    Admit,
    /// Durable, but the file still lists it: the tree stays an opaque record of its chunk, kept from the chunk loader until a rewrite retires it.
    Pin,
    /// Not proven durable: the file keeps it and nothing joins.
    Wait,
}

/// The key a legacy file entry carries once its tree was landed, holding the landing chunk.
const LEGACY_LANDED: &str = "sunrise:landed";

/// The identity of a legacy entity tree: its root's UUID and the UUIDs of every member, root included.
#[derive(Clone, Debug)]
struct LegacyTree {
    root: u128,
    members: BTreeSet<u128>, // ORDER: ascending UUID; readers only group or test members
}

impl LegacyTree {
    fn of(tag: &Tag) -> Option<Self> {
        let root = sunrise_sim::store::base::uuid_to_u128(sunrise_sim::entity_nbt::uuid(tag)?);
        let mut members = BTreeSet::new(); // ORDER: ascending UUID; readers only group or test members
        tree_uuids(tag, &mut members);
        Some(Self { root, members })
    }

    /// Whether `saved` is a root with this tree's root UUID, whole or not.
    fn is_root(&self, saved: &Tag) -> bool {
        sunrise_sim::entity_nbt::uuid(saved).map(sunrise_sim::store::base::uuid_to_u128)
            == Some(self.root)
    }

    /// Whether `saved` is this tree's root with every member in its tree.
    fn is_whole(&self, saved: &Tag) -> bool {
        let mut held = BTreeSet::new(); // LOOKUP
        tree_uuids(saved, &mut held);
        self.is_root(saved) && self.members.is_subset(&held)
    }

    /// The one proof of a legacy landing's custody: `chunk`'s durable entity record holds this whole tree as a root.
    fn durably_held(
        &self,
        save: &sunrise_sim::save::SaveDir,
        chunk: (i32, i32),
    ) -> sunrise_sim::Result<bool> {
        let (_, roots) = save.durable_entities(chunk.0, chunk.1)?;
        Ok(roots.iter().any(|saved| self.is_whole(saved)))
    }
}

/// A raised crossing's portal facts, read back while the transfer boundary drains it.
#[derive(Debug, Default)]
struct TransferNote {
    cause: Option<TravelCause>,
    effects: Option<ArrivalEffects>,
    remount: Vec<u32>,
    root_asked: bool,
}

/// Per-level entity portal processes and cooldowns exchanged on level swap.
#[derive(Default)]
pub struct PortalLevelState {
    /// Items and mobs, by entity id.
    pub entities: FxHashMap<u32, PortalState>, // LOOKUP
}

/// The server's entity portal state.
#[derive(Default)]
pub struct Portals {
    /// Positions before this tick's moves, by entity id.
    pub(in crate::game) before: FxHashMap<u32, Vec3>, // LOOKUP
    /// Set for an entity walk over a level with no portal or End gateway, which sweeps nothing.
    skip_before: bool,
    pub pending: Vec<PendingPortal>,
    pub legacy_arrivals: Vec<LegacyPortalArrival>,
    legacy_imported: bool,
    /// Whether this world's legacy file is on disk and rewritten from `legacy_arrivals`.
    legacy_on_disk: bool,
    /// Whether the last rewrite of the legacy file failed and is due again.
    legacy_stale: bool,
    /// The legacy trees retired from the file that still wait to join their levels.
    released: Vec<ReleasedLegacy>,
    /// A test's stand-in for a legacy file rewrite that fails while it retires an entry.
    #[cfg(any(test, feature = "test-support"))]
    refuse_retirement: bool,
    transfers: FxHashMap<ActorRef, TransferNote>, // LOOKUP
    /// The vehicles server players ride that went through a portal this
    /// tick, in their level, with their entry: they carry their riders
    /// (`tick_server_travel`).
    pub(in crate::game) carrying: Vec<(Dim, u32, BlockPos)>,
    /// What a carrying minecart moved by when its portal was handled, at the
    /// start of its tick: its motion is what crosses (`arrive_vehicle`).
    pub(in crate::game) carried_motion: FxHashMap<u32, Vec3>, // LOOKUP
    /// The cooldown a carrying vehicle left with. Vanilla's copy arrives in
    /// the same tick (`Entity.restoreFrom`), so the source level ticking
    /// while the destination loads must not run it down.
    pub carried_cooldown: FxHashMap<u32, i32>, // LOOKUP
    /// Where a carrying vehicle stood then: its plan is taken from there
    /// (`vehicle_plan`), as vanilla's is, not from where its rider's own tick
    /// has moved it on to since.
    pub(in crate::game) carried_at: FxHashMap<u32, Vec3>, // LOOKUP
    pub(in crate::game) present: FxHashSet<u32>, // LOOKUP
}

impl Portals {
    /// Starts a level's entity walk: last tick's positions go, and a level that cannot sweep a portal records none.
    pub(in crate::game) fn begin_entity_walk(&mut self, level_may_sweep: bool) {
        self.before.clear();
        self.skip_before = !level_may_sweep;
    }

    /// Records where entity `id` stands as its tick starts; an entity that has not moved since the last record writes nothing.
    fn note_before(&mut self, id: u32, at: Vec3) {
        if self.skip_before {
            return;
        }
        let same = |a: Vec3, b: Vec3| {
            a.x.to_bits() == b.x.to_bits()
                && a.y.to_bits() == b.y.to_bits()
                && a.z.to_bits() == b.z.to_bits()
        };
        match self.before.get_mut(&id) {
            Some(recorded) if same(*recorded, at) => {}
            Some(recorded) => *recorded = at,
            None => {
                self.before.insert(id, at);
            }
        }
    }

    /// Whether `root` already waits for its destination or for its transfer to drain.
    pub(in crate::game) fn is_pending(&self, root: ActorRef) -> bool {
        self.transfers.contains_key(&root) || self.pending.iter().any(|p| p.root == root)
    }

    fn note(&mut self, root: ActorRef) -> &mut TransferNote {
        self.transfers.entry(root).or_default()
    }

    fn forget_carried(&mut self, root: ActorRef) {
        if let ActorRef::Entity(id) = root {
            let id = id.get();
            self.carried_cooldown.remove(&id);
            self.carried_motion.remove(&id);
            self.carried_at.remove(&id);
        }
    }

    /// Records a crossing whose root the mods were already asked about; false when one is already raised, which only gains `riders` to board it again.
    pub(in crate::game) fn note_asked(
        &mut self,
        root: ActorRef,
        cause: TravelCause,
        effects: Option<ArrivalEffects>,
        riders: &[u32],
    ) -> bool {
        let fresh = !self.is_pending(root);
        let note = self.note(root);
        note.remount.extend_from_slice(riders);
        if fresh {
            note.cause = Some(cause);
            note.root_asked = true;
            note.effects = effects;
        }
        fresh
    }

    /// Drops what a refused or dropped transfer of `root` left here.
    pub(in crate::game) fn forget_transfer(&mut self, root: ActorRef) {
        self.transfers.remove(&root);
        self.forget_carried(root);
    }

    /// The cause a portal raised `root`'s transfer with, for its `entity_travel_to_dimension` veto.
    pub(in crate::game) fn travel_cause(&self, root: ActorRef) -> Option<TravelCause> {
        self.transfers.get(&root).and_then(|note| note.cause)
    }

    /// Whether the mods were already asked about `root` itself before its transfer was raised.
    pub(in crate::game) fn root_asked(&self, root: ActorRef) -> bool {
        self.transfers
            .get(&root)
            .is_some_and(|note| note.root_asked)
    }

    /// The motion and TNT flag `root` takes on arrival, once.
    pub(in crate::game) fn take_arrival_effects(
        &mut self,
        root: ActorRef,
    ) -> Option<ArrivalEffects> {
        self.transfers.get_mut(&root)?.effects.take()
    }

    /// The guests that ride `root` again once it has arrived; ends its note.
    pub(in crate::game) fn take_remount(&mut self, root: ActorRef) -> Vec<u32> {
        self.forget_carried(root);
        self.transfers
            .remove(&root)
            .map_or_else(Vec::new, |note| note.remount)
    }

    /// Imports any legacy `data/sunrise_portal_arrivals.dat` entries once; the file keeps each entry until its destination level's save holds it.
    pub(in crate::game) fn import_legacy_from_root(
        &mut self,
        root: &sunrise_sim::save::root::RootHandle,
    ) -> usize {
        if self.legacy_imported {
            return 0;
        }
        self.legacy_imported = true;
        let rel = legacy_arrivals_rel();
        let tag = match root.read_dat(&rel) {
            Ok(Some(tag)) => tag,
            Ok(None) => return 0,
            Err(e) => {
                log::warn!("legacy portal arrivals were not read: {e}");
                return 0;
            }
        };
        let Some(Tag::List(list)) = tag.get("arrivals") else {
            log::warn!("legacy portal arrivals file is malformed: missing arrivals list");
            return 0;
        };
        let mut imported = Vec::with_capacity(list.len());
        for entry in list {
            let Some(arrival) = legacy_arrival_from_tag(entry) else {
                log::warn!("legacy portal arrivals file has a malformed entry; keeping file");
                return 0;
            };
            imported.push(arrival);
        }
        let count = imported.len();
        self.legacy_arrivals.extend(imported);
        self.legacy_on_disk = true;
        if count == 0 {
            self.publish_legacy_file(root);
        }
        count
    }

    /// Records durably that legacy arrival `i` lands in `chunk`, before any save can hold the landing; false when the file was not rewritten, so it must not land yet.
    fn mark_legacy_landing(
        &mut self,
        root: &sunrise_sim::save::root::RootHandle,
        i: usize,
        chunk: (i32, i32),
    ) -> bool {
        let arrival = &mut self.legacy_arrivals[i];
        let (was_entry, was_landed) = (arrival.entry.clone(), arrival.landed);
        if let Tag::Compound(fields) = &mut arrival.entry {
            fields.insert(LEGACY_LANDED.into(), Tag::IntArray(vec![chunk.0, chunk.1]));
        }
        arrival.landed = Some(chunk);
        if self.publish_legacy_file(root) {
            return true;
        }
        let arrival = &mut self.legacy_arrivals[i];
        arrival.entry = was_entry;
        arrival.landed = was_landed;
        false
    }

    /// Settles marked legacy arrival `i` after its chunk's record was written with its tree: it leaves the file only on the proof a reopen replays by.
    fn settle_legacy_landing(
        &mut self,
        root: &sunrise_sim::save::root::RootHandle,
        i: usize,
        save: &sunrise_sim::save::SaveDir,
    ) -> LegacySettled {
        let held = self.legacy_landing_held(i, save).unwrap_or_else(|e| {
            log::warn!("legacy portal arrival custody was not read: {e}");
            false
        });
        if !held {
            log::warn!("legacy portal arrival waits for a reopen: its landing is not on disk");
            self.legacy_arrivals[i].waits = true;
            return LegacySettled::Wait;
        }
        if self.retire_saved_legacy(root, i) {
            LegacySettled::Admit
        } else {
            LegacySettled::Pin
        }
    }

    /// Where the legacy entry whose tree's root is `root` now stands.
    fn legacy_index(&self, root: u128) -> Option<usize> {
        self.legacy_arrivals
            .iter()
            .position(|a| a.tree.root == root)
    }

    /// Whether a root the chunk loader reads for `dim` is the tree of a landed legacy entry the file still lists: it stays an opaque record of its chunk until the entry retires.
    pub(in crate::game) fn holds_legacy_root(&self, dim: Dim, saved: &Tag) -> bool {
        self.legacy_arrivals
            .iter()
            .any(|a| a.landed.is_some() && a.plan.dim == dim && a.tree.is_root(saved))
    }

    /// Whether `save` durably holds legacy arrival `i`'s earlier landing, in the chunk it was marked with.
    fn legacy_landing_held(
        &self,
        i: usize,
        save: &sunrise_sim::save::SaveDir,
    ) -> sunrise_sim::Result<bool> {
        let arrival = &self.legacy_arrivals[i];
        match arrival.landed {
            Some(chunk) => arrival.tree.durably_held(save, chunk),
            None => Ok(false),
        }
    }

    /// Retires legacy arrival `i`, whose landing its destination durably holds: it leaves `legacy_arrivals` for `released` only once the file no longer lists it; false while the rewrite fails, which the next level save retries.
    fn retire_saved_legacy(
        &mut self,
        root: &sunrise_sim::save::root::RootHandle,
        i: usize,
    ) -> bool {
        self.legacy_arrivals[i].retirement = Retirement::Pending;
        self.publish_legacy_file(root)
    }

    /// Rewrites the legacy file again when its last rewrite failed.
    pub(in crate::game) fn retry_legacy_file(
        &mut self,
        root: &sunrise_sim::save::root::RootHandle,
    ) {
        if self.legacy_stale {
            self.publish_legacy_file(root);
        }
    }

    /// Rewrites the legacy file to the entries not yet held by a durable record, removing it once none are left, and releases the retired ones; false when the write failed, which the next level save retries.
    fn publish_legacy_file(&mut self, root: &sunrise_sim::save::root::RootHandle) -> bool {
        if self.legacy_on_disk {
            let entries: Vec<Tag> = self
                .legacy_arrivals
                .iter()
                .filter(|arrival| arrival.retirement != Retirement::Pending)
                .map(|arrival| arrival.entry.clone())
                .collect();
            let left = !entries.is_empty();
            match self.write_legacy_file(root, entries) {
                Ok(()) => self.legacy_on_disk = left,
                Err(e) => {
                    log::warn!("legacy portal arrivals file was not updated: {e}");
                    self.legacy_stale = true;
                    return false;
                }
            }
        }
        self.legacy_stale = false;
        let (retired, kept) = std::mem::take(&mut self.legacy_arrivals)
            .into_iter()
            .partition(|arrival| arrival.retirement == Retirement::Pending);
        self.legacy_arrivals = kept;
        self.released.extend(
            retired
                .into_iter()
                .filter_map(|arrival: LegacyPortalArrival| {
                    Some(ReleasedLegacy {
                        dim: arrival.plan.dim,
                        chunk: arrival.landed?,
                        tree: arrival.tree,
                    })
                }),
        );
        true
    }

    fn write_legacy_file(
        &self,
        root: &sunrise_sim::save::root::RootHandle,
        entries: Vec<Tag>,
    ) -> std::result::Result<(), sunrise_sim::save::root::RootWriteError> {
        let rel = legacy_arrivals_rel();
        #[cfg(any(test, feature = "test-support"))]
        if self.refuse_retirement
            && self
                .legacy_arrivals
                .iter()
                .any(|arrival| arrival.retirement == Retirement::Pending)
        {
            return Err(sunrise_sim::save::root::RootWriteError::Io {
                rel,
                error: "the test refuses the retiring rewrite".into(),
            });
        }
        if entries.is_empty() {
            root.remove(&rel)
        } else {
            root.write_dat_durable(&rel, Tag::compound([("arrivals", Tag::List(entries))]))
        }
    }

    /// The trees released for `dim`, taken out to join that level.
    fn take_released(&mut self, dim: Dim) -> Vec<ReleasedLegacy> {
        let (mine, rest) = std::mem::take(&mut self.released)
            .into_iter()
            .partition(|released| released.dim == dim);
        self.released = rest;
        mine
    }
}

/// The UUIDs of the entity tree `tag`: its root and its passengers at any depth.
fn tree_uuids(tag: &Tag, into: &mut BTreeSet<u128>) {
    if let Some(uuid) = sunrise_sim::entity_nbt::uuid(tag) {
        into.insert(sunrise_sim::store::base::uuid_to_u128(uuid));
    }
    if let Some(Tag::List(riders)) = tag.get("Passengers") {
        for rider in riders {
            tree_uuids(rider, into);
        }
    }
}

pub(in crate::game::server_side) fn rotate_y(v: Vec3, degrees: f32) -> Vec3 {
    // Vec3.yRot((float)Math.toRadians(degrees))
    let angle = f64::from(sunrise_core::jmath::to_radians(f64::from(degrees)) as f32);
    let (cos, sin) = (
        f64::from(sunrise_core::geometry::trig::cos(angle)),
        f64::from(sunrise_core::geometry::trig::sin(angle)),
    );
    Vec3::new(v.x * cos + v.z * sin, v.y, v.z * cos - v.x * sin)
}
/// Whether a projectile is an arrow, which goes through a portal like the
/// other entities.
pub(in crate::game::server_side) fn is_arrow(p: &sunrise_sim::projectiles::Projectile) -> bool {
    matches!(
        p.kind,
        sunrise_sim::projectiles::ProjectileKind::Arrow { .. }
            | sunrise_sim::projectiles::ProjectileKind::SpectralArrow { .. }
    )
}
/// The projectiles besides arrows that a portal sends on: the thrown items
/// and fireballs a chunk saves. A pearl has its own rules (it keeps its owner's
/// dimension) and a wind charge is not saved, so both stay.
pub(in crate::game::server_side) fn is_portal_projectile(
    p: &sunrise_sim::projectiles::Projectile,
) -> bool {
    use sunrise_sim::projectiles::ProjectileKind;
    !is_arrow(p)
        && !matches!(
            p.kind,
            ProjectileKind::EnderPearl
                | ProjectileKind::WindCharge
                | ProjectileKind::BreezeWindCharge
        )
        && sunrise_sim::entity_nbt::saved_with_chunk(p)
}
/// Width and height of a projectile that goes through a portal.
pub(in crate::game::server_side) fn projectile_box(
    p: &sunrise_sim::projectiles::Projectile,
) -> (f32, f32) {
    if is_arrow(p) {
        (
            sunrise_sim::entities::arrows::WIDTH,
            sunrise_sim::entities::arrows::HEIGHT,
        )
    } else {
        let size = p.kind.size() as f32;
        (size, size)
    }
}
pub fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.iter().map(|v| Tag::Double(v.to_bits())).collect())
}
/// Whether a `width` by `height` box moving from `from` to `to` meets the End
/// portal at `pos`: `Entity.collidedWithShapeMovingFrom` against its
/// entity-inside shape, y 6/16..12/16 of the block.
pub(in crate::game::server_side) fn touches_end_portal(
    from: Vec3,
    to: Vec3,
    width: f32,
    height: f32,
    pos: BlockPos,
) -> bool {
    let half = f64::from(width) / 2.0;
    let start = Aabb::new(
        Vec3::new(from.x - half, from.y, from.z - half),
        Vec3::new(from.x + half, from.y + f64::from(height), from.z + half),
    );
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let shape = Aabb::new(
        Vec3::new(x, y + 0.375, z),
        Vec3::new(x + 1.0, y + 0.75, z + 1.0),
    );
    start.collided_along_vector(to.subtract(from), &[shape])
}
/// `PositionMoveRotation.calculateAbsolute` for an End portal's transition
/// of an entity facing `[yaw, pitch]`: into the End it faces west and keeps
/// its pitch (`Relative.X_ROT`); out of it both turn by the world spawn's
/// angles (`Relative.ROTATION`). The pitch stays within ±90.
pub(in crate::game) fn end_portal_rotation(
    into_end: bool,
    [yaw, pitch]: [f32; 2],
    spawn: [f32; 2],
) -> [f32; 2] {
    let (yaw, pitch) = if into_end {
        // Direction.WEST.toYRot().
        (90.0, pitch)
    } else {
        (yaw + spawn[0], pitch + spawn[1])
    };
    [yaw, pitch.clamp(-90.0, 90.0)]
}

fn legacy_arrivals_rel() -> sunrise_sim::save::root::RelPath {
    sunrise_sim::save::root::RelPath::new("data/sunrise_portal_arrivals.dat")
        .expect("a plain relative path")
}

/// Decodes one legacy `sunrise_portal_arrivals.dat` entry matching the pre-Giga schema.
fn legacy_arrival_from_tag(a: &Tag) -> Option<LegacyPortalArrival> {
    let int = |k: &str| match a.get(k) {
        Some(Tag::Int(v)) => Some(*v),
        _ => None,
    };
    let float = |k: &str| match a.get(k) {
        Some(Tag::Float(v)) => Some(f32::from_bits(*v)),
        _ => None,
    };
    let double = |k: &str| match a.get(k) {
        Some(Tag::Double(v)) => Some(f64::from_bits(*v)),
        _ => None,
    };
    let dim = Dim::named(&sunrise_sim::save::text(a.get("dimension"))?);
    let (Some(x), Some(y), Some(z), Some(tag)) = (int("x"), int("y"), int("z"), a.get("entity"))
    else {
        return None;
    };
    // The pre-Giga writer kept whole `Entity.saveWithoutId` trees, so a root without its UUID is malformed.
    let tree = LegacyTree::of(tag)?;
    let landed = match a.get(LEGACY_LANDED) {
        None => None,
        Some(Tag::IntArray(chunk)) if chunk.len() == 2 => Some((chunk[0], chunk[1])),
        Some(_) => return None,
    };
    Some(LegacyPortalArrival {
        plan: Plan {
            dim,
            approximate: BlockPos::new(x, y, z),
            entry_x_axis: int("x_axis").unwrap_or(1) != 0,
            offset: Vec3::new(
                double("right").unwrap_or(0.5),
                double("up").unwrap_or(0.0),
                double("forward").unwrap_or(0.0),
            ),
            width: float("width").unwrap_or(0.25),
            height: float("height").unwrap_or(0.25),
            end: int("end").unwrap_or(0) != 0,
            from_end: int("from_end").map_or(dim != Dim::End, |v| v != 0),
        },
        tag: tag.clone(),
        entry: a.clone(),
        landed,
        tree,
        waits: false,
        retirement: Retirement::Kept,
    })
}

fn move_legacy_passengers(tag: &mut Tag, by: Vec3, turn: f32) {
    let Tag::Compound(c) = tag else {
        return;
    };
    let Some(Tag::List(riders)) = c.get_mut(&"Passengers".into()) else {
        return;
    };
    for rider in riders {
        if let Some(at) = sunrise_sim::entity_nbt::position(rider) {
            let [yaw, pitch] = sunrise_sim::entity_nbt::rotation(rider);
            if let Tag::Compound(r) = rider {
                r.insert(
                    "Pos".into(),
                    doubles([at.x + by.x, at.y + by.y, at.z + by.z]),
                );
                r.insert(
                    "Rotation".into(),
                    Tag::List(vec![
                        Tag::Float((yaw + turn).to_bits()),
                        Tag::Float(pitch.to_bits()),
                    ]),
                );
            }
        }
        move_legacy_passengers(rider, by, turn);
    }
}

fn set_legacy_arrival_pose(
    tag: &mut Tag,
    at: Vec3,
    motion: Vec3,
    [yaw, pitch]: [f32; 2],
    yaw_turn: f32,
) {
    if let Some(was) = sunrise_sim::entity_nbt::position(tag) {
        move_legacy_passengers(tag, at.subtract(was), yaw_turn);
    }
    if let Tag::Compound(c) = tag {
        c.insert("Pos".into(), doubles([at.x, at.y, at.z]));
        c.insert("Motion".into(), doubles([motion.x, motion.y, motion.z]));
        c.insert(
            "Rotation".into(),
            Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(pitch.to_bits())]),
        );
    }
}

fn preserve_legacy_arrival_cooldown(tag: &mut Tag) {
    if let Tag::Compound(fields) = tag
        && !matches!(fields.get(&"PortalCooldown".into()), Some(Tag::Int(delay)) if *delay > 0)
    {
        fields.insert("PortalCooldown".into(), Tag::Int(ENTITY_DELAY));
    }
}

impl crate::game::ServerGame<'_> {
    /// The world border's extent.
    pub(in crate::game::server_side) fn border_bounds(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> BorderBounds {
        self.border_bounds_of(lp, lp.common.lv.dim())
    }
    /// The extent of `dim`'s own border (`ServerLevel.getWorldBorder`), the level in place or a
    /// parked one.
    pub(in crate::game::server_side) fn border_bounds_of(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> BorderBounds {
        let border = if dim == lp.common.lv.dim() {
            &lp.common.lv.border
        } else {
            self.server
                .levels
                .0
                .home(dim)
                .map(|l| &l.common.border)
                .unwrap_or(&lp.common.lv.border)
        };
        PortalSide::bounds_of(border)
    }
    /// The level in place as a side of the portal search.
    pub(in crate::game::server_side) fn in_place_side<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> PortalSide<'a> {
        PortalSide {
            dim: lp.common.lv.dim(),
            world: &lp.common.lv.world,
            border: &lp.common.lv.border,
        }
    }
    /// The loaded level of `dim` as a side of the portal search: the level in place or a
    /// parked one, None for a level that is not open. Reads no saved data.
    pub fn portal_side<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> Option<PortalSide<'a>> {
        if dim == lp.common.lv.dim() {
            return Some(self.in_place_side(lp));
        }
        Some(PortalSide {
            dim,
            world: self.server.levels.0.home(dim).map(|l| &l.common.world)?,
            border: self.server.levels.0.home(dim).map(|l| &l.common.border)?,
        })
    }
    /// `ServerLevel.isAllowedToEnterPortal`.
    pub(in crate::game) fn may_enter(&self, target: Dim) -> bool {
        target != Dim::Nether
            || self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::ALLOW_ENTERING_NETHER_USING_PORTALS)
    }
    /// The plan of an entity of `width` by `height` at `at` going through the
    /// portal at `entry` (`getDimensionTransitionFromExit` and the scaled,
    /// clamped exit of `getPortalDestination`).
    pub fn portal_plan(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        self.portal_plan_from(
            lp,
            &self.in_place_side(lp),
            entry,
            at,
            width,
            height,
            reset_forward,
        )
    }
    /// [`Self::portal_plan`] for a portal in `side`'s level.
    pub(in crate::game) fn portal_plan_from(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        side: &PortalSide<'_>,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        let target = if side.dim == Dim::Nether {
            Dim::Overworld
        } else {
            Dim::Nether
        };
        let state = side.world.block(entry.x, entry.y, entry.z);
        let b = self.common.res.behaviours();
        let (entry_x_axis, offset) = match b.portal_axis(state) {
            Some(x_axis) => {
                let area = largest_rectangle_around(
                    entry,
                    if x_axis { Axis::X } else { Axis::Z },
                    21,
                    Axis::Y,
                    21,
                    |p| side.world.block(p.x, p.y, p.z) == state,
                );
                let mut offset = relative_position(area, x_axis, at, width, height);
                if reset_forward {
                    offset.z = 0.0;
                }
                (x_axis, offset)
            }
            None => (true, Vec3::new(0.5, 0.0, 0.0)),
        };
        // DimensionType.getTeleportationScale: the coordinate scales of the two levels.
        let scale = sunrise_world::dimension_type::DimensionFacts::teleportation_scale(
            self.common.dimension_type_of(side.dim),
            self.common.dimension_type_of(target),
        );
        Plan {
            dim: target,
            // getPortalDestination clamps to the border of the level it leads to.
            approximate: self
                .border_bounds_of(lp, target)
                .clamp(at.x * scale, at.y, at.z * scale),
            entry_x_axis,
            offset,
            width,
            height,
            end: false,
            from_end: false,
        }
    }
    /// Whether a crossing of `plan` may be recorded: the rule on entering its dimension; the mods are asked when its transfer drains.
    pub(in crate::game::server_side) fn may_travel_through(&self, plan: &Plan) -> bool {
        self.may_enter(plan.dim)
    }
    /// The plan of an item or mob going through the portal block at `entry`:
    /// an End portal's fixed destination, else the Nether portal's.
    pub(in crate::game::server_side) fn entity_plan(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        if !self.is_end_portal(lp.common.lv.world.block(entry.x, entry.y, entry.z)) {
            return self.portal_plan(lp, entry, at, width, height, reset_forward);
        }
        let spawn = self.common.level.world_spawn.unwrap_or_else(|| {
            lp.common.pl.spawn.map_or([0, 64, 0], |s| {
                [s.x.floor() as i32, s.y.floor() as i32, s.z.floor() as i32]
            })
        });
        Plan::end_portal(
            lp.common.lv.dim(),
            self.world_spawn_level(),
            BlockPos::new(spawn[0], spawn[1], spawn[2]),
            width,
            height,
        )
    }
    pub(in crate::game::server_side) fn is_end_portal(
        &self,
        state: sunrise_world::registry::BlockStateId,
    ) -> bool {
        &*self.common.res.facts().get(state).name == "minecraft:end_portal"
    }
    /// Where an item or mob through an End portal lands once `plan`'s level
    /// has loaded around it: the bottom centre of the End's spawn point,
    /// above the platform built below it (`EndPlatformFeature.createEndPlatform`);
    /// out of the End, the top of the world spawn's column in its level
    /// (`Entity.adjustSpawnLocation`).
    pub(in crate::game::server_side) fn end_portal_exit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        plan: &Plan,
    ) -> Vec3 {
        let p = plan.approximate;
        let centre = Vec3::new(f64::from(p.x) + 0.5, f64::from(p.y), f64::from(p.z) + 0.5);
        if !plan.from_end {
            // In the End the arrival only builds the platform: no spawn search.
            if let Err(e) = self.end_arrival(lp, true, centre, &mut None) {
                log::error!("End platform: {e}");
            }
            return centre;
        }
        let y = self.common.motion_top(&lp.common, p.x, p.z);
        Vec3::new(centre.x, f64::from(y), centre.z)
    }
    /// The nether portal blocks of the chunks within `radius` of `center`
    /// in `side` (the points of interest `PortalForcer` searches): loaded
    /// chunks as they are; the others as saved in `save` (each read once until
    /// it is saved again), or none without one; chunks never generated have none.
    pub(in crate::game::server_side) fn portal_blocks(
        &self,
        side: &PortalSide<'_>,
        save: Option<&sunrise_sim::save::SaveDir>,
        center: BlockPos,
        radius: i32,
    ) -> Vec<BlockPos> {
        let b = self.common.res.behaviours();
        let is_portal = |state| b.portal_axis(state).is_some();
        let (cx, cz) = (center.x >> 4, center.z >> 4);
        let mut out = Vec::new();
        for (x, z) in PortalSide::search_chunks(cx, cz, radius) {
            match side.world.chunks.get(&(x, z)) {
                Some(c) => out.extend(c.blocks_where(is_portal)),
                None => {
                    if let Some(save) = save {
                        out.extend_from_slice(&save.saved_portal_blocks(
                            x,
                            z,
                            self.common.pack.assets.registry,
                            world_biomes!(self),
                            is_portal,
                        ));
                    }
                }
            }
        }
        out
    }
    /// `PortalForcer.findClosestPortalPosition` and the rectangle around it,
    /// for `plan` in the loaded dimension; builds nothing.
    pub(in crate::game::server_side) fn find_exit_portal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        plan: &Plan,
    ) -> Option<(BlockPos, FoundRectangle)> {
        self.find_portal_in(&self.in_place_side(lp), Some(&lp.lv.save.0), plan)
    }
    /// [`Self::find_exit_portal`] in `side`'s level, reading the chunks that are not
    /// loaded from `save` when it is given.
    pub(in crate::game) fn find_portal_in(
        &self,
        side: &PortalSide<'_>,
        save: Option<&sunrise_sim::save::SaveDir>,
        plan: &Plan,
    ) -> Option<(BlockPos, FoundRectangle)> {
        let to_nether = plan.dim == Dim::Nether;
        let radius = PortalSide::search_radius(to_nether);
        let border = PortalSide::bounds_of(side.border);
        let portals = self.portal_blocks(side, save, plan.approximate, radius);
        let (min_section, max_section) = if to_nether { (0, 15) } else { (-4, 19) };
        let found = closest_portal(
            &portals,
            plan.approximate,
            to_nether,
            &border,
            min_section,
            max_section,
        )?;
        let state = side.world.block(found.x, found.y, found.z);
        let x_axis = self
            .common
            .res
            .behaviours()
            .portal_axis(state)
            .unwrap_or(true);
        let rectangle = largest_rectangle_around(
            found,
            if x_axis { Axis::X } else { Axis::Z },
            21,
            Axis::Y,
            21,
            |p| side.world.block(p.x, p.y, p.z) == state,
        );
        Some((found, rectangle))
    }
    /// The exit portal of `plan` in the loaded dimension: the closest one
    /// within reach, else one built by `PortalForcer.createPortal`.
    pub fn nether_exit_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        plan: &Plan,
    ) -> Option<FoundRectangle> {
        if let Some((found, rectangle)) = self.find_exit_portal(lp, plan) {
            // NetherPortalBlock.getExitPortal: the ticket goes on the chunk
            // of the portal found.
            if let Some(level) = LevelId::loaded(lp, self, lp.common.lv.dim()) {
                self.place_portal_ticket(lp, level, (found.x >> 4, found.z >> 4));
            }
            return Some(rectangle);
        }
        let created = self.create_exit_portal(lp, plan);
        if let Some(exit) = created {
            // A portal built for the entity: the ticket goes on the chunk it
            // arrives in (`TeleportTransition.PLACE_PORTAL_TICKET`).
            let (at, _) = self.arrival(lp, plan, exit);
            if let Some(level) = LevelId::loaded(lp, self, lp.common.lv.dim()) {
                self.place_portal_ticket(lp, level, Self::chunk_of(at));
            }
        }
        created
    }
    /// `PortalForcer.createPortal` for `plan` in the loaded dimension, then the
    /// `portal_create` hook, which hears a portal whose blocks are in the world.
    pub(in crate::game) fn create_exit_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        plan: &Plan,
    ) -> Option<FoundRectangle> {
        let to_nether = plan.dim == Dim::Nether;
        let border = self.border_bounds(lp);
        let logical = if to_nether { 128 } else { 384 };
        let (approximate, x_axis) = (plan.approximate, plan.entry_x_axis);
        let created = self.with_level(lp, |b, level, ticks| {
            b.create_portal(level, ticks, approximate, x_axis, &border, logical)
        });
        let _ = self.server_process_level_events(lp);
        if let Some(exit) = created {
            let dim = if to_nether {
                "minecraft:the_nether"
            } else {
                "minecraft:overworld"
            };
            let corner = exit.min_corner;
            self.native_portal_create(lp, dim, [corner.x, corner.y, corner.z]);
        }
        created
    }
    /// `ChunkPos.containing`: the chunk a position is in.
    pub(in crate::game::server_side) fn chunk_of(at: Vec3) -> (i32, i32) {
        ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4)
    }
    /// `Entity.placePortalTicket`: a `TicketType.PORTAL` ticket of radius 3
    /// on `chunk` in the destination level, which keeps the area running for 300
    /// ticks with no player in it (the entity that just came through ticks
    /// there, and goes back through the portal when its cooldown ends).
    /// Only a server holds levels with tickets of their own.
    pub(in crate::game) fn place_portal_ticket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelId,
        chunk: (i32, i32),
    ) {
        if !self.common.options.execution_role.is_client()
            && let Some(mut level) = LevelWrite::resolve(lp, self, level)
        {
            level.add_portal(chunk);
        }
    }

    /// `NetherPortalBlock.createDimensionTransition`: the arrival position
    /// and the yaw turned by.
    pub fn arrival(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        plan: &Plan,
        exit: FoundRectangle,
    ) -> (Vec3, f32) {
        self.arrival_in(&self.in_place_side(lp), plan, exit)
    }
    /// [`Self::arrival`] in `side`'s level.
    pub(in crate::game) fn arrival_in(
        &self,
        side: &PortalSide<'_>,
        plan: &Plan,
        exit: FoundRectangle,
    ) -> (Vec3, f32) {
        let b = self.common.res.behaviours();
        let corner = exit.min_corner;
        let exit_x_axis = b
            .portal_axis(side.world.block(corner.x, corner.y, corner.z))
            .unwrap_or(true);
        let (bottom, rotation) = exit_position(
            exit,
            exit_x_axis,
            plan.entry_x_axis,
            plan.offset,
            plan.width,
            plan.height,
        );
        let border = PortalSide::bounds_of(side.border);
        let at = collision_free_position(bottom, plan.width, plan.height, &border, |p| {
            b.collision_shape(side.world.block(p.x, p.y, p.z))
                .map(|s| s.moved(Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z))))
        });
        (at, rotation)
    }

    // ---- the player ----

    /// Where to wait for the destination of `plan` to load, once its level
    /// is open: the portal its points of interest lead to, or the
    /// approximate exit.
    pub(in crate::game::server_side) fn arrival_centre(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        plan: &Plan,
    ) -> Vec3 {
        let to_nether = plan.dim == Dim::Nether;
        let portals = self.portal_blocks(
            &self.in_place_side(lp),
            Some(&lp.lv.save.0),
            plan.approximate,
            PortalSide::search_radius(to_nether),
        );
        let (min_section, max_section) = if to_nether { (0, 15) } else { (-4, 19) };
        let border = self.border_bounds(lp);
        let found = closest_portal(
            &portals,
            plan.approximate,
            to_nether,
            &border,
            min_section,
            max_section,
        );
        let centre = found.unwrap_or(plan.approximate);
        Vec3::new(
            f64::from(centre.x) + 0.5,
            f64::from(centre.y),
            f64::from(centre.z) + 0.5,
        )
    }

    // ---- other entities ----

    /// `Entity.handlePortal` at the start of the items' and mobs' ticks: one that stayed in a portal goes through once its destination loads.
    pub fn handle_entity_portals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.handle_portals(lp, false, false);
    }
    /// `Entity.handlePortal` of the boats and minecarts, run before they move from where they ended the last tick.
    pub fn handle_vehicle_portals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.handle_portals(lp, true, false);
    }
    /// `Entity.handlePortal` for one pass of the entity-ticking entities in store order: `vehicles` takes the boats and minecarts, `after_move` the kinds that meet blocks before their base tick.
    pub fn handle_portals(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicles: bool,
        after_move: bool,
    ) {
        if !self.common.is_logical_server() {
            return;
        }
        self.import_legacy_portal_arrivals();
        if vehicles {
            self.server.portals.before.clear();
        }
        let entity_ticking = self.entity_ticking_area(lp);
        let mut present = std::mem::take(&mut self.server.portals.present);
        present.clear();
        let mut keys = Vec::new();
        let tracked = &lp.lv.portal_states.entities;
        for (key, base) in lp.common.lv.store.iter_live_bases() {
            let id = base.id.get();
            if tracked.contains_key(&id) {
                present.insert(id);
            }
            let Some(family) = family_of(base) else {
                continue;
            };
            let at = base.position();
            let in_pass = server_entity!(
                &lp.common.lv.bodies,
                &lp.common.lv.store,
                family,
                key,
                |e| { e.is_vehicle() == vehicles && e.portal_after_move() == after_move }
            );
            if in_pass == Some(true) && entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
                keys.push(key);
            }
        }
        lp.lv
            .portal_states
            .entities
            .retain(|id, _| present.contains(id));
        present.clear();
        self.server.portals.present = present;
        for key in keys {
            self.handle_entity_portal(lp, key);
        }
    }
    /// The `handlePortal` step of `Entity.baseTick` for one occupant of the tick walk; a player's portal is its trip's, and the kinds that meet blocks before their base tick are handled after the sweep (`find_entity_portals`).
    pub(in crate::game) fn base_handle_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: ServerOccupant,
    ) {
        if let ServerOccupant::Entity(key) = at
            && self.common.is_logical_server()
            && !self.meets_portal_after_move(lp, key)
        {
            self.import_legacy_portal_arrivals();
            self.handle_entity_portal(lp, key);
        }
    }
    /// Whether the live entity `key` meets blocks before its base tick (`AbstractArrow`, `ThrowableProjectile`, `AbstractHurtingProjectile`).
    fn meets_portal_after_move(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some(family) = lp.common.lv.store.base(key).and_then(family_of) else {
            return false;
        };
        server_entity!(
            &lp.common.lv.bodies,
            &lp.common.lv.store,
            family,
            key,
            |e| e.portal_after_move()
        ) == Some(true)
    }
    /// Starts the level's entity walk: whether it holds a portal block (an End level may hold a gateway, which no palette scan sees) decides if entities record where their tick starts.
    pub(in crate::game) fn begin_level_entity_walk(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let mut portal_sections = std::mem::take(&mut lp.common.lv.portal_sections);
        let may_sweep =
            lp.common.lv.dim() == Dim::End || self.level_may_hold_portal(lp, &mut portal_sections);
        lp.common.lv.portal_sections = portal_sections;
        self.server.portals.begin_entity_walk(may_sweep);
    }
    /// One entity's `Entity.handlePortal`: where its tick starts, then its portal process, which sends it on when it ends.
    fn handle_entity_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return;
        };
        let (id, at) = (base.id.get(), base.position());
        let Some(family) = family_of(base) else {
            return;
        };
        let Some((sweeps, from_before)) = server_entity!(
            &lp.common.lv.bodies,
            &lp.common.lv.store,
            family,
            key,
            |e| { (e.sweeps_portals(), e.portal_from().is_none()) }
        ) else {
            return;
        };
        if sweeps && from_before {
            self.server.portals.note_before(id, at);
        }
        if !lp.lv.portal_states.entities.contains_key(&id) {
            return;
        }
        // SulfurCube.tickFuse runs first: a cube it removed neither counts down nor travels.
        if lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .is_some_and(sunrise_sim::mobs::sulfur_cube::removes_before_portal_tick)
        {
            return;
        }
        let allowed = {
            let (game, turn): (&Self, &crate::game::server_side::ServerTurn) = (&*self, &*lp);
            sweeps
                && server_entity!(
                    &turn.common.lv.bodies,
                    &turn.common.lv.store,
                    family,
                    key,
                    |e| e.can_use_portal(base, turn, game)
                ) == Some(true)
        };
        let delay = self.dimension_changing_delay(lp, id);
        let Some(state) = lp.lv.portal_states.entities.get_mut(&id) else {
            return;
        };
        let leaving = state.handle(allowed, 0, delay);
        if state.cooldown == 0 && state.process.is_none() {
            lp.lv.portal_states.entities.remove(&id);
        }
        if let Some(entry) = leaving {
            self.leave_through_portal(lp, key, id, entry);
        }
    }
    /// `Entity.teleportCrossDimension` carries the passengers: a vehicle server players ride waits for their trips, any other entity crosses with its riders.
    fn leave_through_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
        entry: BlockPos,
    ) {
        let carried = self.server.lan.as_ref().is_some_and(|host| {
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            host.hub
                .guests
                .iter()
                .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &players))
                .any(|guest| {
                    self.server_player_vehicle_id(lp, guest.row.player)
                        .is_some_and(|mount| self.vehicle_tree_contains_mount(lp, id, mount))
                })
        });
        if !carried {
            self.send_through_portal(lp, id, entry);
            return;
        }
        let cooldown = lp
            .lv
            .portal_states
            .entities
            .get(&id)
            .map_or(0, |s| s.cooldown);
        let portals = &mut self.server.portals;
        portals.carried_cooldown.insert(id, cooldown);
        if let Some(base) = lp.common.lv.store.base(key) {
            let family = family_of(base);
            if family == Some(Family::Cart) {
                portals.carried_motion.insert(id, base.velocity);
            }
            if matches!(family, Some(Family::Cart | Family::Boat | Family::Mob)) {
                portals.carried_at.insert(id, base.position());
            }
        }
        portals.carrying.push((lp.common.lv.dim(), id, entry));
    }
    /// `Entity.load`: the saved `PortalCooldown` (an entity that just came
    /// through stands in its exit portal for 300 ticks without going back).
    pub(in crate::game::server_side) fn restore_portal_cooldown(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        tag: &Tag,
    ) {
        if let Some(cooldown) = tag
            .get("PortalCooldown")
            .and_then(sunrise_game_data::nbt_path::int_value)
            && cooldown != 0
        {
            lp.lv.portal_states.entities.insert(
                id,
                PortalState {
                    cooldown,
                    process: None,
                },
            );
        }
    }
    /// `Entity.load` on a live entity (`/data merge`): `portalCooldown` is the
    /// compound's (0 when it has none), and the portal process is kept.
    pub(in crate::game::server_side) fn merge_portal_cooldown(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        tag: &Tag,
    ) {
        if let Some(portal) = lp.lv.portal_states.entities.get_mut(&id) {
            portal.cooldown = tag
                .get("PortalCooldown")
                .and_then(sunrise_game_data::nbt_path::int_value)
                .unwrap_or(0);
        } else {
            self.restore_portal_cooldown(lp, id, tag);
        }
    }
    /// `Entity.saveWithoutId` writes the live `PortalCooldown`: the countdown
    /// `Entity.processPortalCooldown` ticks down, not the value the entity was
    /// loaded with. Every entity that can stand in a portal takes it from the
    /// portal state, as the projectile writer does. An entity the portal
    /// state does not know is not on a cooldown, and writes 0.
    pub(in crate::game::server_side) fn save_portal_cooldown(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        tag: &mut Tag,
    ) {
        let cooldown = lp
            .lv
            .portal_states
            .entities
            .get(&id)
            .map_or(0, |s| s.cooldown);
        sunrise_sim::nether_portal::put_portal_cooldown(tag, cooldown);
    }
    /// `Entity.saveWithoutId`: the modeled non-arrow projectile codecs
    /// share the live cooldown between command reads and chunk writes.
    pub(in crate::game::server_side) fn save_projectile_portal_cooldown(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        projectile: &sunrise_sim::projectiles::Projectile,
        tag: &mut Tag,
    ) {
        if projectile.arrow.is_none()
            && let Tag::Compound(fields) = tag
        {
            let cooldown = lp
                .lv
                .portal_states
                .entities
                .get(&id)
                .map_or(0, |portal| portal.cooldown);
            fields.insert("PortalCooldown".into(), Tag::Int(cooldown));
        }
    }
    /// `Entity.getDimensionChangingDelay`, by class: boats and minecarts
    /// (`VehicleEntity`) always 10, projectiles (`Projectile`) 2; any other
    /// entity takes its first passenger's delay when that is a server player
    /// (`Player.getDimensionChangingDelay`), else 300.
    pub fn dimension_changing_delay(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> i32 {
        let store = &lp.common.lv.store;
        let occupant = EntityId::new(id).and_then(|id| store.by_id(id));
        let family = match occupant {
            Some(ServerOccupant::Entity(key)) => store.base(key).and_then(family_of),
            _ => None,
        };
        let player = self.server.players.actor_entity() == Some(id)
            || self
                .server
                .lan
                .iter()
                .flat_map(|h| &h.hub.guests)
                .any(|g| g.entity_id as u32 == id);
        match family {
            Some(Family::Boat | Family::Cart) => VEHICLE_DELAY,
            _ if player => VEHICLE_DELAY,
            Some(Family::Projectile | Family::Trident | Family::Rocket) => PROJECTILE_DELAY,
            _ if occupant.is_some_and(|o| {
                store
                    .riding()
                    .passengers_of(o)
                    .first()
                    .is_some_and(|rider| matches!(rider, ServerOccupant::Player(_)))
            }) =>
            {
                PLAYER_DELAY
            }
            _ => ENTITY_DELAY,
        }
    }
    /// `Entity.setAsInsidePortal` on an entity that is still on its portal
    /// cooldown, whatever the portal: the cooldown restarts and it stays.
    pub(in crate::game::server_side) fn restart_portal_cooldown(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        if lp
            .lv
            .portal_states
            .entities
            .get(&id)
            .is_some_and(|state| state.cooldown > 0)
        {
            self.set_portal_cooldown(lp, id);
            true
        } else {
            false
        }
    }
    /// `Entity.setPortalCooldown`: assign the passenger-dependent delay,
    /// leaving the existing portal process intact.
    pub fn set_portal_cooldown(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        let delay = self.dimension_changing_delay(lp, id);
        lp.lv.portal_states.entities.entry(id).or_default().cooldown = delay;
    }
    /// The rest of `NetherPortalBlock.randomTick` after a won roll: with a
    /// player close enough for spawning, a zombified piglin spawns on the block
    /// under the portal column when it is a valid spawn, plays its ambient
    /// sound (`EntityType.spawn`) and waits out a portal cooldown.
    pub fn portal_spawn(&mut self, lp: &mut crate::game::server_side::ServerTurn, pos: [i32; 3]) {
        // ChunkMap.anyPlayerCloseEnoughForSpawning: a non-spectator within 128
        // blocks of the chunk centre.
        let centre = [
            f64::from((pos[0] >> 4) * 16 + 8),
            f64::from((pos[2] >> 4) * 16 + 8),
        ];
        let close = self.level_players_iter(lp).any(|p| {
            let (dx, dz) = (p.position.x - centre[0], p.position.z - centre[1]);
            !p.spectator && dx * dx + dz * dz < 16384.0
        });
        if !close {
            return;
        }
        let facts = self.common.res.facts();
        let mut y = pos[1];
        while &*facts.get(lp.common.lv.world.block(pos[0], y, pos[2])).name
            == "minecraft:nether_portal"
        {
            y -= 1;
        }
        // `BlockState.isValidSpawn(level, pos, ZOMBIFIED_PIGLIN)`: the same
        // per-state table the natural spawns read, so glowstone's 15 light and
        // bedrock's `isValidSpawn(never)` both refuse it.
        let mob_at = crate::game::server_side::ServerAtRef {
            g: &*self,
            lp: &*lp,
        };
        let w = mob_at.mob_world_base(&[]);
        if !spawn_rules::is_valid_spawn(Species::ZombifiedPiglin, &w, pos[0], y, pos[2]) {
            return;
        }
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(y + 1),
            f64::from(pos[2]) + 0.5,
        ];
        if let Some(id) = self.spawn_mob(
            lp,
            "minecraft:zombified_piglin",
            at,
            false,
            sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                sunrise_sim::mobs::spawn_rules::Reason::Structure,
            ),
        ) {
            // `EntityType.spawn` calls `Mob.playAmbientSound` once the mob is in
            // the level, before the cooldown below.
            let _ = self.mob_ambient(lp, id);
            // setPortalCooldown: the new piglin does not travel at once.
            self.set_portal_cooldown(lp, id);
        }
    }
    /// `Entity.canUsePortal(false)` for a primed TNT: it carries no mob.
    pub(in crate::game::server_side) fn tnt_can_use_portal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        entity_key_here(lp, id).is_some_and(|key| {
            lp.common
                .lv
                .store
                .riding()
                .passengers_of(ServerOccupant::Entity(key))
                .is_empty()
        })
    }
    /// `canUsePortal(false)` of a boat or minecart: it is nobody's passenger;
    /// the mobs riding it, and on a server the players, cross with it.
    pub(in crate::game::server_side) fn vehicle_can_use_portal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        // The window's player is moved by its own trip, not by the vehicle's.
        if self.server_acting_vehicle_id(lp) == Some(id) {
            return false;
        }
        // Mob riders always go along; server players only on a server.
        !self.ridden_by_guest(lp, id) || self.common.carries_riders()
    }
    /// The vehicles that went through a portal in `dim` with server players
    /// on them.
    pub(in crate::game::server_side) fn take_carrying(&mut self, dim: Dim) -> Vec<(u32, BlockPos)> {
        let (here, other) = std::mem::take(&mut self.server.portals.carrying)
            .into_iter()
            .partition(|(d, ..)| *d == dim);
        self.server.portals.carrying = other;
        here.into_iter().map(|(_, id, entry)| (id, entry)).collect()
    }
    /// The plan of vehicle `id` through the portal at `entry`: from its own
    /// position and size (`getPortalDestination(level, vehicle)`). A boat or
    /// minecart, like a mob, lands in the middle of the exit portal's depth
    /// (`AbstractBoat` and `AbstractMinecart.getRelativePortalPosition`).
    pub(in crate::game::server_side) fn vehicle_plan(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        entry: BlockPos,
    ) -> Option<Plan> {
        let key = entity_key_here(lp, id)?;
        let base = lp.common.lv.store.base(key)?;
        let (width, height) = match family_of(base)? {
            Family::Mob => {
                let m = lp.common.lv.bodies.mobs.get(key)?;
                (m.width(), m.height())
            }
            Family::Boat => (
                sunrise_gameplay_common::game::boats_common::WIDTH as f32,
                sunrise_gameplay_common::game::boats_common::HEIGHT as f32,
            ),
            Family::Cart => (
                super::minecarts::WIDTH as f32,
                super::minecarts::HEIGHT as f32,
            ),
            _ => return None,
        };
        let at = self
            .server
            .portals
            .carried_at
            .get(&id)
            .copied()
            .unwrap_or(base.position());
        Some(self.entity_plan(lp, entry, at, width, height, true))
    }
    /// `NetherPortalBlock.entityInside` and `EndPortalBlock.entityInside`
    /// for the items, mobs, empty boats and minecarts, and arrows that moved
    /// this tick: the portal blocks their box swept through (an End portal's
    /// transition time is 0 too).
    pub fn find_entity_portals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.find_portals(lp, None);
        // AbstractArrow, ThrowableProjectile and AbstractHurtingProjectile apply
        // block effects before calling Entity.tick, so their refreshed cooldown
        // is decremented (or their new portal handled) in this same tick.
        self.handle_portals(lp, false, true);
    }
    /// The same for the vehicles server players ride, once `tick_guests` has
    /// moved them: a ridden vehicle moves with its rider, after the other
    /// entities were swept, so without this pass its portal is found a tick
    /// late, from where it has already moved on to.
    pub fn find_ridden_vehicle_portals(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ridden: &[u32],
    ) {
        if !ridden.is_empty() {
            self.find_portals(lp, Some(ridden));
        }
    }
    pub(in crate::game::server_side) fn find_portals(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        only: Option<&[u32]>,
    ) {
        if !self.common.is_logical_server() {
            return;
        }
        let ridden = if only.is_none() {
            self.guest_vehicles(lp)
        } else {
            Vec::new()
        };
        let mut portal_sections = std::mem::take(&mut lp.common.lv.portal_sections);
        // No loaded section has a portal state in its palette (nearly always): no sweep can meet one.
        if !self.level_may_hold_portal(lp, &mut portal_sections) {
            lp.common.lv.portal_sections = portal_sections;
            return;
        }
        // Only the entities in entity-ticking chunks move, so only they can have swept into a portal.
        let entity_ticking = self.entity_ticking_area(lp);
        let mut inside: Vec<(u32, BlockPos, i32)> = Vec::new();
        let (game, turn): (&Self, &crate::game::server_side::ServerTurn) = (&*self, &*lp);
        for (key, base) in turn.common.lv.store.iter_live_bases() {
            let Some(family) = family_of(base) else {
                continue;
            };
            let (id, to) = (base.id.get(), base.position());
            if !entity_ticking(to.x.floor() as i32, to.z.floor() as i32) {
                continue;
            }
            let swept_later = match only {
                Some(ids) => !ids.contains(&id),
                None => ridden.contains(&id),
            };
            if swept_later {
                continue;
            }
            let swept = server_entity!(
                &turn.common.lv.bodies,
                &turn.common.lv.store,
                family,
                key,
                |e| {
                    if !e.sweeps_portals()
                        || !e.portal_sweeps(base)
                        || !e.can_use_portal(base, turn, game)
                    {
                        return None;
                    }
                    let (width, height) = e.portal_size()?;
                    Some((e.portal_from(), width, height))
                }
            );
            let Some(Some((from, width, height))) = swept else {
                continue;
            };
            // The first portal block its box swept through since the start of its tick.
            let from =
                from.unwrap_or_else(|| game.server.portals.before.get(&id).copied().unwrap_or(to));
            if let Some(pos) =
                game.swept_portal(turn, from, to, width, height, &mut portal_sections)
            {
                inside.push((id, pos, game.dimension_changing_delay(turn, id)));
            }
        }
        lp.common.lv.portal_sections = portal_sections;
        for (id, pos, delay) in inside {
            lp.lv
                .portal_states
                .entities
                .entry(id)
                .or_default()
                .set_inside(pos, delay);
        }
    }
    /// The first nether or End portal block an entity box swept through
    /// (`Entity.checkInsideBlocks`, whose first portal sets the entry).
    pub(in crate::game::server_side) fn swept_portal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        from: Vec3,
        to: Vec3,
        width: f32,
        height: f32,
        portal_sections: &mut sunrise_sim::portal_sections::PortalSections,
    ) -> Option<BlockPos> {
        let half = f64::from(width) / 2.0;
        let bounds = sunrise_core::geometry::Aabb::new(
            Vec3::new(to.x - half, to.y, to.z - half),
            Vec3::new(to.x + half, to.y + f64::from(height), to.z + half),
        )
        .deflate(Vec3::new(
            f64::from(1.0e-5_f32),
            f64::from(1.0e-5_f32),
            f64::from(1.0e-5_f32),
        ));
        // Every block the sweep visits lies in the box covering both ends.
        let reach = bounds
            .union_bounds(bounds.move_by(from.subtract(to)))
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        if !self.may_hold_portal(lp, reach, portal_sections) {
            return None;
        }
        let mut found = None;
        let _ = sunrise_core::geometry::sweep_intersected_blocks(
            from,
            to,
            bounds,
            1_000_000,
            |p, _| {
                let state = lp.common.lv.world.block(p.x, p.y, p.z);
                if self.common.res.behaviours().portal_axis(state).is_some()
                    || (self.is_end_portal(state) && touches_end_portal(from, to, width, height, p))
                {
                    found = Some(p);
                    return false;
                }
                true
            },
        );
        found
    }
    /// Whether a section `reach` touches has a nether or End portal state in
    /// its palette: without one, no block there is a portal. Palette answers are
    /// kept per chunk across ticks (`portal_sections`); a box over many
    /// sections is not checked.
    pub(in crate::game::server_side) fn may_hold_portal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        reach: sunrise_core::geometry::Aabb,
        sections: &mut sunrise_sim::portal_sections::PortalSections,
    ) -> bool {
        use sunrise_level::section_mask::SectionMask;
        let (min, max) = (reach.min_position(), reach.max_position());
        if !min.is_finite() || !max.is_finite() {
            return true;
        }
        let (min, max) = (BlockPos::containing(min), BlockPos::containing(max));
        let top = lp.common.lv.world.layout().sections() as i32 - 1;
        let (x0, x1) = (min.x >> 4, max.x >> 4);
        let (z0, z1) = (min.z >> 4, max.z >> 4);
        let (y0, y1) = (
            ((min.y - lp.common.lv.world.bottom_y()) >> 4).clamp(0, top),
            ((max.y - lp.common.lv.world.bottom_y()) >> 4).clamp(0, top),
        );
        let count = (i64::from(x1) - i64::from(x0) + 1)
            * (i64::from(y1) - i64::from(y0) + 1)
            * (i64::from(z1) - i64::from(z0) + 1);
        if count > 64 {
            return true;
        }
        let y_mask = SectionMask::below(y1 as usize + 1).from(y0 as usize);
        let chunks = &lp.common.lv.world.chunks;
        (x0..=x1).any(|cx| {
            (z0..=z1).any(|cz| {
                chunks.get(&(cx, cz)).is_some_and(|chunk| {
                    let portals = sections.get((cx, cz), chunk, |v| self.is_portal_state(v));
                    !(portals & y_mask).is_empty()
                })
            })
        })
    }
    /// [`Self::may_hold_portal`] for the whole level: whether any loaded section has
    /// a nether or End portal state in its palette.
    pub(in crate::game::server_side) fn level_may_hold_portal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        sections: &mut sunrise_sim::portal_sections::PortalSections,
    ) -> bool {
        lp.common.lv.world.chunks.iter().any(|(&key, chunk)| {
            !sections
                .get(key, chunk, |v| self.is_portal_state(v))
                .is_empty()
        })
    }
    /// A nether or End portal state, by its id in a palette.
    pub(in crate::game::server_side) fn is_portal_state(&self, v: u32) -> bool {
        let state = sunrise_world::registry::BlockStateId(v);
        self.common.res.behaviours().portal_axis(state).is_some() || self.is_end_portal(state)
    }
    /// `Entity.handlePortal`'s teleport: the cooldown the arriving copy keeps, the crossing recorded until its destination loads, and the `entity_portal` hook.
    pub fn send_through_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        entry: BlockPos,
    ) {
        let Some(root) = EntityId::new(id).map(ActorRef::Entity) else {
            return;
        };
        let Some(key) = entity_key_here(lp, id) else {
            return;
        };
        if self.server.portals.is_pending(root) {
            return;
        }
        let Some(plan) = self.portal_plan_of(lp, key, entry) else {
            return;
        };
        if !self.may_travel_through(&plan) {
            return;
        }
        if lp
            .common
            .lv
            .store
            .base(key)
            .and_then(family_of)
            .is_some_and(|family| matches!(family, Family::Boat | Family::Cart))
        {
            self.common.release_vehicle_container(&mut lp.common, id);
        }
        // setPortalCooldown before the teleport; the source keeps ticking while the destination loads, so the copy's is carried.
        self.set_portal_cooldown(lp, id);
        let cooldown = self.dimension_changing_delay(lp, id);
        self.server.portals.carried_cooldown.insert(id, cooldown);
        self.server.portals.pending.push(PendingPortal {
            root,
            plan,
            cause: super::server_travel::TravelCause::of_plan(&plan),
        });
        self.native_entity_portal(lp, lp.common.lv.dim().id(), id, [entry.x, entry.y, entry.z]);
    }
    /// The plan of the live entity `key` through the portal at `entry`, from its own box (`getPortalDestination`).
    fn portal_plan_of(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        entry: BlockPos,
    ) -> Option<Plan> {
        let base = lp.common.lv.store.base(key)?;
        let family = family_of(base);
        let size = family
            .and_then(|family| {
                server_entity!(
                    &lp.common.lv.bodies,
                    &lp.common.lv.store,
                    family,
                    key,
                    |e| e.portal_size()
                )
            })
            .flatten();
        let (width, height) = match size {
            Some(size) => size,
            None => {
                let epoch = self.common.native_lifecycle.epoch()?;
                let entity = mod_api::EntityRef::new(epoch, base.id, mod_api::Incarnation::ENTITY);
                let [width, height] = self.entity_dimensions(lp, entity)?;
                (width as f32, height as f32)
            }
        };
        let reset_forward = matches!(
            family,
            Some(Family::Mob | Family::Boat | Family::Cart | Family::ArmorStand)
        );
        Some(self.entity_plan(lp, entry, base.position(), width, height, reset_forward))
    }
    /// The live base of `root`, in the level in place or a parked one.
    fn actor_base<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        root: ActorRef,
    ) -> Option<&'a EntityBase> {
        let ActorRef::Entity(id) = root else {
            return None;
        };
        let levels = &self.server.levels.0;
        let level = levels.directory().route(id)?;
        let store = if lp.common.lv.store.lifetime().instance == level {
            &lp.common.lv.store
        } else {
            levels
                .parked_level_by_instance(level)
                .map(|(common, _)| &common.store)?
        };
        let ServerTarget::Entity(entry) = store.resolve_in(level, id)? else {
            return None;
        };
        let ServerOccupant::Entity(key) = entry.occupant else {
            return None;
        };
        store.base(key).filter(|base| !base.is_removed())
    }

    /// Imports any legacy `data/sunrise_portal_arrivals.dat` entries once per world; the file goes once every entry's landing is saved.
    pub(in crate::game) fn import_legacy_portal_arrivals(&mut self) {
        if self.server.portals.legacy_imported || !self.common.is_logical_server() {
            return;
        }
        let Ok(root) = self.server.session.0.root() else {
            return;
        };
        self.server.portals.import_legacy_from_root(root);
    }

    /// Called after every level save: a legacy file rewrite that failed is tried again, as a retiring entry's landing was proven durable before.
    pub(in crate::game) fn retry_legacy_portal_file(&mut self) {
        if let Ok(root) = self.server.session.0.root() {
            self.server.portals.retry_legacy_file(root);
        }
    }

    /// Whether a portal crossing still needs this level, without collecting its chunks.
    pub(in crate::game) fn has_portal_arrivals(&self, dim: Dim) -> bool {
        self.server
            .portals
            .pending
            .iter()
            .any(|p| p.plan.dim == dim)
            || self
                .server
                .portals
                .legacy_arrivals
                .iter()
                .any(|a| a.lands_in(dim))
    }
    /// The chunks of the crossings still waiting to land in `dim`, for the streaming `extra` areas that light them (vanilla's portal ticket).
    pub(in crate::game::server_side) fn arrival_chunks(&self, dim: Dim) -> Vec<(i32, i32)> {
        self.server
            .portals
            .pending
            .iter()
            .filter(|p| p.plan.dim == dim)
            .map(|p| (p.plan.approximate.x >> 4, p.plan.approximate.z >> 4))
            .chain(
                self.server
                    .portals
                    .legacy_arrivals
                    .iter()
                    .filter(|a| a.lands_in(dim))
                    .flat_map(|a| {
                        let at = (a.plan.approximate.x >> 4, a.plan.approximate.z >> 4);
                        std::iter::once(at).chain(a.landed)
                    }),
            )
            .collect()
    }
    /// `ServerLevel.addDuringTeleport` for the crossings into the level in place: raised before its entities tick, they join at the next transfer drain.
    pub(in crate::game::server_side) fn land_portal_arrivals(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if !self.common.is_logical_server() {
            return;
        }
        self.import_legacy_portal_arrivals();
        let portals = &self.server.portals;
        if portals.pending.is_empty()
            && portals.legacy_arrivals.is_empty()
            && portals.released.is_empty()
        {
            return;
        }
        sunrise_level::spans::time("resolve_arrivals", || self.resolve_arrivals(lp));
    }
    /// The crossings into the level in place whose exit area is lit: their exit portal (found or built) or End destination, rotation and motion, raised as transfers.
    pub fn resolve_arrivals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if !self.common.is_logical_server() {
            return;
        }
        self.import_legacy_portal_arrivals();
        let to = lp.common.lv.store.lifetime();
        let mut i = 0;
        while i < self.server.portals.pending.len() {
            let PendingPortal { root, plan, cause } = self.server.portals.pending[i];
            let (cx, cz) = (plan.approximate.x >> 4, plan.approximate.z >> 4);
            let ready = plan.dim == lp.common.lv.dim()
                && (-1..=1).all(|dz| (-1..=1).all(|dx| lp.lv.streaming.is_lit(cx + dx, cz + dz)));
            if !ready {
                i += 1;
                continue;
            }
            self.server.portals.pending.remove(i);
            let Some((velocity, rotation, family)) = self
                .actor_base(lp, root)
                .map(|base| (base.velocity, [base.yaw, base.pitch], family_of(base)))
            else {
                self.server.portals.forget_transfer(root);
                continue;
            };
            let cart = family == Some(Family::Cart);
            // `PositionMoveRotation.of(this)` takes a cart's `getKnownMovement`.
            let known = if cart {
                cart_known_movement_with(velocity, self.minecart_improvements())
            } else {
                velocity
            };
            let (at, rotation, motion) = if plan.end {
                let at = self.end_portal_exit(lp, &plan);
                // EndPortalBlock.getPortalDestination: PLACE_PORTAL_TICKET.
                if let Some(level) = LevelId::loaded(lp, self, lp.common.lv.dim()) {
                    self.place_portal_ticket(lp, level, Self::chunk_of(at));
                }
                let rotation = end_portal_rotation(
                    !plan.from_end,
                    rotation,
                    self.common.level.world_spawn_angle,
                );
                let motion = if cart {
                    ArrivalMotion::Set(known)
                } else {
                    ArrivalMotion::Keep
                };
                (at, rotation, motion)
            } else {
                let exit = sunrise_level::spans::time("exit_portal", || {
                    self.nether_exit_portal(lp, &plan)
                });
                let Some(exit) = exit else {
                    self.server.portals.forget_transfer(root);
                    continue;
                };
                let (at, turn) = self.arrival(lp, &plan, exit);
                let motion = if cart {
                    ArrivalMotion::Set(rotate_y(known, -turn))
                } else {
                    ArrivalMotion::Turn(turn)
                };
                (at, [rotation[0] + turn, rotation[1]], motion)
            };
            let note = self.server.portals.note(root);
            note.cause = Some(cause);
            note.effects = Some(ArrivalEffects { motion });
            self.request_transfer(
                lp,
                TransferIntent {
                    root,
                    to,
                    at: Transition::to_level(at, TeleportMotion::Keep, Some(rotation)),
                    cause: if plan.end {
                        TransferCause::End
                    } else {
                        TransferCause::Portal
                    },
                },
            );
        }
        if !self.server.portals.legacy_arrivals.is_empty() {
            self.resolve_legacy_arrivals(lp);
        }
        self.admit_released_legacy(lp);
    }

    /// The legacy arrivals into the level in place whose exit area is lit: each is marked in the legacy file, written durably into its landing chunk's record and kept there as an opaque record until the file no longer lists it; one an earlier run's save durably holds only retires.
    fn resolve_legacy_arrivals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let dim = lp.common.lv.dim();
        let landing: Vec<u128> = self
            .server
            .portals
            .legacy_arrivals
            .iter()
            .filter(|a| a.lands_in(dim))
            .map(|a| a.tree.root)
            .collect();
        for uuid in landing {
            // A file rewrite releases every retired entry, so each step finds its entry again.
            let Some(i) = self.server.portals.legacy_index(uuid) else {
                continue;
            };
            let (plan, landed) = {
                let arrival = &self.server.portals.legacy_arrivals[i];
                (arrival.plan, arrival.landed)
            };
            let lit = |(cx, cz): (i32, i32)| {
                (-1..=1).all(|dz| (-1..=1).all(|dx| lp.lv.streaming.is_lit(cx + dx, cz + dz)))
            };
            if let Some(chunk) = landed {
                if !lit(chunk) {
                    continue;
                }
                match self.server.portals.legacy_landing_held(i, &lp.lv.save.0) {
                    Ok(false) => {}
                    Ok(true) => {
                        if let Ok(root) = self.server.session.0.root() {
                            self.server.portals.retire_saved_legacy(root, i);
                        }
                        continue;
                    }
                    Err(e) => {
                        log::warn!("legacy portal arrival waits: its landing was not read: {e}");
                        continue;
                    }
                }
            }
            if !lit((plan.approximate.x >> 4, plan.approximate.z >> 4)) {
                continue;
            }
            let (motion, [yaw, pitch]) = {
                let tag = &self.server.portals.legacy_arrivals[i].tag;
                (
                    sunrise_sim::entity_nbt::motion(tag),
                    sunrise_sim::entity_nbt::rotation(tag),
                )
            };
            let was_yaw = yaw;
            let (at, motion, [yaw, pitch]) = if plan.end {
                let at = self.end_portal_exit(lp, &plan);
                if let Some(level) = LevelId::loaded(lp, self, lp.common.lv.dim()) {
                    self.place_portal_ticket(lp, level, Self::chunk_of(at));
                }
                let turn = end_portal_rotation(
                    !plan.from_end,
                    [yaw, pitch],
                    self.common.level.world_spawn_angle,
                );
                (at, motion, turn)
            } else {
                let exit = sunrise_level::spans::time("exit_portal", || {
                    self.nether_exit_portal(lp, &plan)
                });
                let Some(exit) = exit else {
                    continue;
                };
                let (at, rotation) = self.arrival(lp, &plan, exit);
                (at, rotate_y(motion, -rotation), [yaw + rotation, pitch])
            };
            let chunk = Self::chunk_of(at);
            let marked = match self.server.session.0.root() {
                Ok(root) => self.server.portals.mark_legacy_landing(root, i, chunk),
                Err(_) => false,
            };
            let Some(i) = self.server.portals.legacy_index(uuid).filter(|_| marked) else {
                continue;
            };
            let tree = self.server.portals.legacy_arrivals[i].tree.clone();
            let mut tag = self.server.portals.legacy_arrivals[i].tag.clone();
            set_legacy_arrival_pose(&mut tag, at, motion, [yaw, pitch], yaw - was_yaw);
            preserve_legacy_arrival_cooldown(&mut tag);
            if let Err(e) = self.commit_legacy_landing(lp, chunk, &tree, tag.clone()) {
                log::warn!("legacy portal arrival landing was not written: {e}");
            }
            let Ok(root) = self.server.session.0.root() else {
                continue;
            };
            if self
                .server
                .portals
                .settle_legacy_landing(root, i, &lp.lv.save.0)
                != LegacySettled::Wait
            {
                let kept = lp.common.lv.persist.unknown.entry(chunk).or_default();
                kept.retain(|saved| !tree.is_root(saved));
                kept.push(tag);
            }
        }
    }

    /// The released legacy trees of the level in place leave the opaque records of their chunks and join as fresh adds; one already gone with its chunk joins when the chunk loader reads it again.
    fn admit_released_legacy(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.server.portals.released.is_empty() {
            return;
        }
        for ReleasedLegacy { chunk, tree, .. } in
            self.server.portals.take_released(lp.common.lv.dim())
        {
            let Some(kept) = lp.common.lv.persist.unknown.get_mut(&chunk) else {
                continue;
            };
            let Some(at) = kept.iter().position(|saved| tree.is_whole(saved)) else {
                continue;
            };
            let mut tag = kept.remove(at);
            kept.retain(|saved| !tree.is_root(saved));
            if kept.is_empty() {
                lp.common.lv.persist.unknown.remove(&chunk);
            }
            super::persist::mark_fresh(&mut tag);
            let mut waiting = std::mem::take(&mut lp.common.lv.world.loaded_entities);
            lp.common.lv.world.loaded_entities.push(LoadedEntityChunk {
                key: chunk,
                read_gen: EntityReadGen::NonDisk,
                entities: vec![sunrise_level::world::PendingEntity::from(tag)],
            });
            sunrise_level::spans::time("spawn_legacy_arrivals", || self.spawn_loaded_entities(lp));
            waiting.append(&mut lp.common.lv.world.loaded_entities);
            lp.common.lv.world.loaded_entities = waiting;
        }
    }

    /// Writes `tag` into `chunk`'s entity record in place of any root with its tree's root UUID, beside what the level holds there, and waits until that one record is on disk.
    fn commit_legacy_landing(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        chunk: (i32, i32),
        tree: &LegacyTree,
        tag: Tag,
    ) -> Result<()> {
        if !lp.common.lv.world.chunks.contains_key(&chunk) {
            return Err("the landing chunk is not loaded".into());
        }
        // The chunk's own queued records join first, or its record would be written without them.
        let queued = &mut lp.common.lv.world.loaded_entities;
        if queued.iter().any(|queued| queued.key == chunk) {
            let (mine, mut waiting): (Vec<_>, Vec<_>) = std::mem::take(queued)
                .into_iter()
                .partition(|queued| queued.key == chunk);
            lp.common.lv.world.loaded_entities = mine;
            self.spawn_loaded_entities(lp);
            waiting.append(&mut lp.common.lv.world.loaded_entities);
            lp.common.lv.world.loaded_entities = waiting;
        }
        let keys = [chunk].into_iter().collect();
        let (mut chunks, _) =
            self.snapshot_entity_chunks(lp, &keys, super::persist::EntitySnapshot::Landing);
        let Some((_, tags)) = chunks.iter_mut().find(|(key, _)| *key == chunk) else {
            return Err("the landing chunk's entity record was not captured".into());
        };
        tags.retain(|saved| !tree.is_root(saved));
        tags.push(tag);
        let publications = self.entity_chunk_publications(lp, &mut chunks)?;
        if let Some(refusal) = publications.refusal() {
            return Err(refusal.into());
        }
        lp.lv
            .save
            .0
            .save_entities_owned(chunks, publications.ready)?;
        lp.lv.save.0.flush()?;
        Ok(())
    }

    /// `FallingBlockEntity.tick`: block effects mark its portal, then `Entity.handlePortal` records its crossing before the landing branch runs; the block keeps falling in its level until the crossing drains.
    pub(in crate::game::server_side) fn falling_through_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        f: &mut super::FallingBlock,
    ) -> Option<Dim> {
        if !self.common.is_logical_server() {
            return None;
        }
        let (id, at) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.id, base.position()))?;
        let mut sections = std::mem::take(&mut lp.common.lv.portal_sections);
        let entry = self.swept_portal(lp, f.previous, at, 0.98, 0.98, &mut sections);
        lp.common.lv.portal_sections = sections;
        let delay = self.dimension_changing_delay(lp, id.get());
        if let Some(entry) = entry {
            f.portal.set_inside(entry, delay);
        }
        let entry = f.portal.handle(true, 0, delay)?;
        let root = ActorRef::Entity(id);
        if self.server.portals.is_pending(root) {
            return None;
        }
        let plan = self.entity_plan(lp, entry, at, 0.98, 0.98, false);
        if !self.may_travel_through(&plan) {
            return None;
        }
        self.server.portals.pending.push(PendingPortal {
            root,
            plan,
            cause: super::server_travel::TravelCause::of_plan(&plan),
        });
        Some(plan.dim)
    }
}

impl crate::game::ServerGame<'_> {}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use super::*;

    /// `Entity.setPortalCooldown` sets only the cooldown; the restart and
    /// the portal process use the same delay.
    pub fn portal_cooldown_keeps_the_process(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        entry: BlockPos,
        expected: i32,
    ) {
        lp.lv.portal_states.entities.insert(
            id,
            PortalState {
                cooldown: 0,
                process: Some(sunrise_sim::nether_portal::Process {
                    entry,
                    time: 7,
                    inside: true,
                }),
            },
        );
        game.set_portal_cooldown(lp, id);
        let state = lp.lv.portal_states.entities.get_mut(&id).unwrap();
        assert_eq!(state.cooldown, expected);
        let process = state.process.unwrap();
        assert_eq!(process.entry, entry);
        assert_eq!(process.time, 7);
        assert!(process.inside);
        state.cooldown = 1;
        assert!(game.restart_portal_cooldown(lp, id));
        assert_eq!(lp.lv.portal_states.entities[&id].cooldown, expected);
        let delay = game.dimension_changing_delay(lp, id);
        let state = lp.lv.portal_states.entities.get_mut(&id).unwrap();
        assert_eq!(state.handle(true, 0, delay), Some(entry));
        assert_eq!(state.cooldown, expected);
        assert_eq!(state.handle(true, 0, delay), None);
        assert_eq!(state.cooldown, expected - 1);
    }

    #[cfg(test)]
    #[test]
    fn positions_before_the_tick_do_not_outlive_the_walk_that_took_them() {
        let (gone, stayed) = (7, 9);
        let mut portals = Portals::default();
        portals.begin_entity_walk(true);
        portals.note_before(gone, Vec3::new(1.0, 2.0, 3.0));
        portals.note_before(stayed, Vec3::new(4.0, 5.0, 6.0));
        assert_eq!(portals.before.len(), 2);
        portals.begin_entity_walk(true);
        assert!(portals.before.is_empty());
        portals.note_before(stayed, Vec3::new(4.5, 5.0, 6.0));
        assert_eq!(portals.before.get(&stayed), Some(&Vec3::new(4.5, 5.0, 6.0)));
        assert!(!portals.before.contains_key(&gone));
        portals.begin_entity_walk(false);
        portals.note_before(gone, Vec3::new(1.0, 2.0, 3.0));
        assert!(portals.before.is_empty());
    }

    #[cfg(test)]
    #[test]
    fn end_portals_lead_to_the_end_spawn_and_back_to_the_world_spawn() {
        let spawn = BlockPos::new(-7, 70, 12);
        for from in [Dim::Overworld, Dim::Nether] {
            let plan = Plan::end_portal(from, Dim::Nether, spawn, 0.9, 1.4);
            assert_eq!(plan.dim, Dim::End);
            assert_eq!(plan.approximate, BlockPos::new(100, 50, 0));
            assert!(plan.end && !plan.from_end);
        }
        // Out of the End: to the world spawn, in the level it was set in, the End's own too.
        for level in [Dim::Overworld, Dim::Nether, Dim::End] {
            let plan = Plan::end_portal(Dim::End, level, spawn, 0.25, 0.25);
            assert_eq!(plan.dim, level);
            assert_eq!(plan.approximate, spawn);
            assert!(plan.from_end);
        }
    }

    #[cfg(test)]
    #[test]
    fn the_end_portal_shape_takes_falling_items_and_standing_mobs() {
        let portal = BlockPos::new(0, 100, 3);
        let at = |y| Vec3::new(0.5, y, 3.5);
        // A dropped item falling through the slab, or in it.
        assert!(touches_end_portal(
            at(100.6),
            at(100.56),
            0.25,
            0.25,
            portal
        ));
        // One tick's fall across the whole slab, in it at neither end.
        assert!(touches_end_portal(at(101.0), at(99.9), 0.25, 0.25, portal));
        // Resting below the slab (on the floor) or above it.
        assert!(!touches_end_portal(
            at(100.0),
            at(100.0),
            0.25,
            0.25,
            portal
        ));
        assert!(!touches_end_portal(
            at(100.8),
            at(100.8),
            0.25,
            0.25,
            portal
        ));
        // A cow standing in the portal block.
        assert!(touches_end_portal(at(100.0), at(100.0), 0.9, 1.4, portal));
        // Beside it.
        let beside = Vec3::new(2.0, 100.0, 3.5);
        assert!(!touches_end_portal(beside, beside, 0.9, 1.4, portal));
    }

    #[cfg(test)]
    #[test]
    fn end_portals_turn_entities_like_their_teleport_transition() {
        // Into the End: facing west, pitch kept.
        assert_eq!(
            end_portal_rotation(true, [-30.0, 20.0], [45.0, 10.0]),
            [90.0, 20.0]
        );
        // Out of it: turned by the world spawn's yaw and pitch, pitch clamped.
        assert_eq!(
            end_portal_rotation(false, [-30.0, 20.0], [45.0, 10.0]),
            [15.0, 30.0]
        );
        assert_eq!(
            end_portal_rotation(false, [0.0, 80.0], [0.0, 30.0]),
            [0.0, 90.0]
        );
    }

    #[cfg(test)]
    const COW: [i32; 4] = [1, 2, 3, 4];
    #[cfg(test)]
    const BOAT: [i32; 4] = [5, 6, 7, 8];
    #[cfg(test)]
    const PIG: [i32; 4] = [9, 10, 11, 12];

    #[cfg(test)]
    fn legacy_payload() -> Tag {
        let nether_entity = Tag::compound([
            ("id", Tag::String("minecraft:cow".into())),
            ("UUID", Tag::IntArray(COW.to_vec())),
            ("PortalCooldown", Tag::Int(300)),
        ]);
        let end_entity = Tag::compound([
            ("id", Tag::String("minecraft:oak_boat".into())),
            ("UUID", Tag::IntArray(BOAT.to_vec())),
            (
                "Passengers",
                Tag::List(vec![Tag::compound([
                    ("id", Tag::String("minecraft:pig".into())),
                    ("UUID", Tag::IntArray(PIG.to_vec())),
                ])]),
            ),
        ]);
        let nether_entry = Tag::compound([
            ("dimension", Tag::String("minecraft:the_nether".into())),
            ("x", Tag::Int(12)),
            ("y", Tag::Int(64)),
            ("z", Tag::Int(-8)),
            ("x_axis", Tag::Int(0)),
            ("right", Tag::Double(0.25f64.to_bits())),
            ("up", Tag::Double(0.5f64.to_bits())),
            ("forward", Tag::Double(0.0f64.to_bits())),
            ("width", Tag::Float(0.9f32.to_bits())),
            ("height", Tag::Float(1.4f32.to_bits())),
            ("end", Tag::Int(0)),
            ("from_end", Tag::Int(0)),
            ("entity", nether_entity),
        ]);
        let end_entry = Tag::compound([
            ("dimension", Tag::String("minecraft:the_end".into())),
            ("x", Tag::Int(100)),
            ("y", Tag::Int(50)),
            ("z", Tag::Int(0)),
            ("x_axis", Tag::Int(1)),
            ("right", Tag::Double(0.0f64.to_bits())),
            ("up", Tag::Double(0.0f64.to_bits())),
            ("forward", Tag::Double(0.0f64.to_bits())),
            ("width", Tag::Float(1.375f32.to_bits())),
            ("height", Tag::Float(0.5625f32.to_bits())),
            ("end", Tag::Int(1)),
            ("from_end", Tag::Int(0)),
            ("entity", end_entity),
        ]);
        Tag::compound([("arrivals", Tag::List(vec![nether_entry, end_entry]))])
    }

    #[cfg(test)]
    fn legacy_world() -> (tempfile::TempDir, sunrise_sim::save::root::RootHandle) {
        let dir = tempfile::TempDir::new().unwrap();
        let ownership = sunrise_sim::save::ownership_log::WorldOwnership::open(dir.path())
            .unwrap()
            .shared();
        let root = sunrise_sim::save::root::RootHandle::bound(dir.path().to_path_buf(), ownership);
        root.write_dat(&legacy_arrivals_rel(), legacy_payload())
            .unwrap();
        (dir, root)
    }

    #[cfg(test)]
    fn level_save(
        root: &sunrise_sim::save::root::RootHandle,
        dim: Dim,
    ) -> sunrise_sim::save::SaveDir {
        use sunrise_core::level_key::LevelKey;
        use sunrise_sim::save::LevelShape;
        let (key, shape) = match dim {
            Dim::Nether => (LevelKey::NETHER, LevelShape::NETHER),
            Dim::End => (LevelKey::END, LevelShape::END),
            _ => (LevelKey::OVERWORLD, LevelShape::OVERWORLD),
        };
        sunrise_sim::save::SaveDir::new_bound(&root.level_storage(key).unwrap(), shape, None)
    }

    #[cfg(test)]
    fn rider(tag: &Tag) -> Tag {
        match tag.get("Passengers") {
            Some(Tag::List(riders)) => riders[0].clone(),
            _ => panic!("the tree lost its rider"),
        }
    }

    #[cfg(test)]
    fn reopen(root: &sunrise_sim::save::root::RootHandle) -> Portals {
        let mut portals = Portals::default();
        portals.import_legacy_from_root(root);
        portals
    }

    #[cfg(test)]
    fn file_entries(root: &sunrise_sim::save::root::RootHandle) -> Option<usize> {
        match root
            .read_dat(&legacy_arrivals_rel())
            .unwrap()?
            .get("arrivals")
        {
            Some(Tag::List(entries)) => Some(entries.len()),
            _ => panic!("the legacy file lost its arrivals list"),
        }
    }

    #[cfg(test)]
    fn arrival_into(portals: &Portals, dim: Dim) -> usize {
        portals
            .legacy_arrivals
            .iter()
            .position(|a| a.plan.dim == dim)
            .unwrap()
    }

    #[cfg(test)]
    #[test]
    fn legacy_portal_arrivals_import_and_keep_the_dat_file() {
        let missing_dir = tempfile::TempDir::new().unwrap();
        let missing_root =
            sunrise_sim::save::root::RootHandle::new(missing_dir.path().to_path_buf());
        let mut portals = Portals::default();
        assert_eq!(portals.import_legacy_from_root(&missing_root), 0);
        assert!(portals.legacy_arrivals.is_empty());
        assert!(portals.publish_legacy_file(&missing_root));
        assert!(!missing_root.exists(&legacy_arrivals_rel()));

        // A gzipped file imports every arrival and stays on disk until their landings are saved.
        let (_gzip_dir, gzip_root) = legacy_world();
        let rel = legacy_arrivals_rel();
        let mut portals = Portals::default();
        assert_eq!(portals.import_legacy_from_root(&gzip_root), 2);
        assert_eq!(portals.legacy_arrivals.len(), 2);
        assert_eq!(portals.legacy_arrivals[0].plan.dim, Dim::Nether);
        assert_eq!(
            portals.legacy_arrivals[0].plan.approximate,
            BlockPos::new(12, 64, -8)
        );
        assert!(!portals.legacy_arrivals[0].plan.entry_x_axis);
        assert!(!portals.legacy_arrivals[0].plan.end);
        assert_eq!(portals.legacy_arrivals[0].landed, None);
        assert_eq!(portals.legacy_arrivals[1].plan.dim, Dim::End);
        assert!(portals.legacy_arrivals[1].plan.end);
        assert!(!portals.legacy_arrivals[1].plan.from_end);
        assert_eq!(file_entries(&gzip_root), Some(2));

        // A raw uncompressed file imports the same way and is kept too.
        let raw_dir = tempfile::TempDir::new().unwrap();
        let raw_path = raw_dir.path().join(rel.as_str());
        std::fs::create_dir_all(raw_path.parent().unwrap()).unwrap();
        let raw_bytes = sunrise_core::nbt::write_named(
            &sunrise_core::nbt::NamedTag {
                name: "".into(),
                tag: legacy_payload(),
            },
            sunrise_core::nbt::Limits::saved(),
        )
        .unwrap();
        std::fs::write(&raw_path, raw_bytes).unwrap();
        let raw_root = sunrise_sim::save::root::RootHandle::new(raw_dir.path().to_path_buf());
        let mut portals = Portals::default();
        assert_eq!(portals.import_legacy_from_root(&raw_root), 2);
        assert_eq!(portals.legacy_arrivals.len(), 2);
        assert!(raw_path.exists());

        // Corrupt bytes do not panic and keep the legacy file on disk.
        let corrupt_dir = tempfile::TempDir::new().unwrap();
        let corrupt_path = corrupt_dir.path().join(rel.as_str());
        std::fs::create_dir_all(corrupt_path.parent().unwrap()).unwrap();
        std::fs::write(&corrupt_path, b"not-valid-nbt").unwrap();
        let corrupt_root =
            sunrise_sim::save::root::RootHandle::new(corrupt_dir.path().to_path_buf());
        let mut portals = Portals::default();
        assert_eq!(portals.import_legacy_from_root(&corrupt_root), 0);
        assert!(portals.legacy_arrivals.is_empty());
        assert!(corrupt_path.exists());

        // A root without its UUID cannot be told apart from its saved landing, so the file is refused and kept.
        let (_bare_dir, bare_root) = legacy_world();
        let mut payload = legacy_payload();
        if let Some(Tag::List(entries)) = payload.get_mut("arrivals")
            && let Some(Tag::Compound(entity)) = entries[0].get_mut("entity")
        {
            entity.remove(&"UUID".into());
        }
        bare_root.write_dat(&rel, payload).unwrap();
        let mut portals = Portals::default();
        assert_eq!(portals.import_legacy_from_root(&bare_root), 0);
        assert!(portals.legacy_arrivals.is_empty());
        assert_eq!(file_entries(&bare_root), Some(2));
    }

    #[cfg(test)]
    #[test]
    fn legacy_arrivals_survive_a_reopen_before_they_land() {
        let (_dir, root) = legacy_world();
        let portals = reopen(&root);
        assert_eq!(portals.legacy_arrivals.len(), 2);
        let portals = reopen(&root);
        assert_eq!(portals.legacy_arrivals.len(), 2);
        assert!(portals.legacy_arrivals.iter().all(|a| a.landed.is_none()));
        assert_eq!(file_entries(&root), Some(2));
    }

    #[cfg(test)]
    #[test]
    fn a_legacy_landing_not_yet_saved_lands_again_after_a_reopen() {
        let (_dir, root) = legacy_world();
        let (overworld, nether) = (
            level_save(&root, Dim::Overworld),
            level_save(&root, Dim::Nether),
        );
        let mut portals = reopen(&root);
        let i = arrival_into(&portals, Dim::Nether);
        assert!(portals.mark_legacy_landing(&root, i, (0, -1)));
        let landed = portals.legacy_arrivals[i].tag.clone();
        assert_eq!(sunrise_sim::entity_nbt::uuid(&landed), Some(COW));
        // Another level's flushed save does not hold the Nether landing.
        overworld
            .save_entities(vec![((0, -1), vec![landed])])
            .unwrap();
        assert_eq!(
            portals.settle_legacy_landing(&root, i, &nether),
            LegacySettled::Wait
        );
        assert_eq!(file_entries(&root), Some(2));
        // The run stopped before the Nether saved: the cow is still in the file, marked, and lands again.
        let reopened = reopen(&root);
        assert_eq!(reopened.legacy_arrivals.len(), 2);
        let i = arrival_into(&reopened, Dim::Nether);
        let cow = &reopened.legacy_arrivals[i];
        assert_eq!(cow.landed, Some((0, -1)));
        assert_eq!(sunrise_sim::entity_nbt::uuid(&cow.tag), Some(COW));
        assert!(!reopened.legacy_landing_held(i, &nether).unwrap());
        let end = &reopened.legacy_arrivals[arrival_into(&reopened, Dim::End)];
        assert_eq!(end.landed, None);
    }

    #[cfg(test)]
    #[test]
    fn a_saved_legacy_landing_is_not_replayed_and_the_file_retires() {
        let (_dir, root) = legacy_world();
        let (nether, end) = (level_save(&root, Dim::Nether), level_save(&root, Dim::End));
        let mut portals = reopen(&root);
        let i = arrival_into(&portals, Dim::End);
        assert!(portals.mark_legacy_landing(&root, i, (6, 0)));
        let boat = portals.legacy_arrivals[i].tag.clone();
        // The End's save held the boat and its pig, then the run stopped before the file was rewritten.
        end.save_entities(vec![((6, 0), vec![boat])]).unwrap();
        let mut reopened = reopen(&root);
        let i = arrival_into(&reopened, Dim::End);
        assert_eq!(reopened.legacy_arrivals[i].landed, Some((6, 0)));
        assert!(reopened.legacy_landing_held(i, &end).unwrap());
        assert!(reopened.retire_saved_legacy(&root, i));
        assert_eq!(reopened.legacy_arrivals.len(), 1);
        assert_eq!(file_entries(&root), Some(1));

        // The cow lands now: once its record is on disk the file goes before the cow joins and can walk off.
        assert!(reopened.mark_legacy_landing(&root, 0, (0, -1)));
        let cow = reopened.legacy_arrivals[0].tag.clone();
        assert_eq!(
            reopened.settle_legacy_landing(&root, 0, &nether),
            LegacySettled::Wait
        );
        assert_eq!(file_entries(&root), Some(1));
        let mut reopened = reopen(&root);
        nether.save_entities(vec![((0, -1), vec![cow])]).unwrap();
        assert_eq!(
            reopened.settle_legacy_landing(&root, 0, &nether),
            LegacySettled::Admit
        );
        assert_eq!(file_entries(&root), None);
        assert!(reopen(&root).legacy_arrivals.is_empty());
    }

    #[cfg(test)]
    #[test]
    fn a_legacy_landing_whose_record_was_refused_stays_in_the_file() {
        let (_dir, root) = legacy_world();
        let end = level_save(&root, Dim::End);
        let mut portals = reopen(&root);
        let i = arrival_into(&portals, Dim::End);
        assert!(portals.mark_legacy_landing(&root, i, (6, 0)));
        let boat = portals.legacy_arrivals[i].tag.clone();
        // The landing chunk's record cannot be encoded: the flush succeeds and reports the refused record.
        let unencodable = (0..=sunrise_core::nbt::DISK_WRITE_NESTING_GUARD)
            .fold(Tag::Int(0), |nested, _| Tag::List(vec![nested]));
        end.save_entities_later(vec![((6, 0), vec![boat.clone(), unencodable])])
            .unwrap();
        end.flush().unwrap();
        assert_eq!(end.record_save_failures(), 1);
        assert_eq!(
            portals.settle_legacy_landing(&root, i, &end),
            LegacySettled::Wait
        );
        assert_eq!(file_entries(&root), Some(2));
        let mut reopened = reopen(&root);
        let i = arrival_into(&reopened, Dim::End);
        assert_eq!(reopened.legacy_arrivals[i].landed, Some((6, 0)));
        assert!(!reopened.legacy_landing_held(i, &end).unwrap());

        // The next run's record that holds the boat with its pig retires the entry.
        end.save_entities(vec![((6, 0), vec![boat])]).unwrap();
        assert_eq!(
            reopened.settle_legacy_landing(&root, i, &end),
            LegacySettled::Admit
        );
        assert_eq!(file_entries(&root), Some(1));
        assert_eq!(reopen(&root).legacy_arrivals[0].plan.dim, Dim::Nether);
    }

    #[cfg(test)]
    #[test]
    fn a_lone_passenger_uuid_does_not_stand_for_an_unsaved_legacy_landing() {
        let (_dir, root) = legacy_world();
        let end = level_save(&root, Dim::End);
        let mut portals = reopen(&root);
        let i = arrival_into(&portals, Dim::End);
        assert!(portals.mark_legacy_landing(&root, i, (6, 0)));
        let boat = portals.legacy_arrivals[i].tag.clone();
        // The run stopped before the End saved; its record already held the pig's UUID, alone and on another vehicle.
        let pig = rider(&boat);
        let minecart = Tag::compound([
            ("id", Tag::String("minecraft:minecart".into())),
            ("UUID", Tag::IntArray(vec![13, 14, 15, 16])),
            ("Passengers", Tag::List(vec![pig.clone()])),
        ]);
        end.save_entities(vec![((6, 0), vec![pig, minecart])])
            .unwrap();
        let reopened = reopen(&root);
        let i = arrival_into(&reopened, Dim::End);
        assert_eq!(reopened.legacy_arrivals[i].landed, Some((6, 0)));
        assert!(!reopened.legacy_landing_held(i, &end).unwrap());
        // Nor does the boat saved without its pig, so its retirement waits too.
        let mut bare = boat.clone();
        if let Tag::Compound(fields) = &mut bare {
            fields.remove(&"Passengers".into());
        }
        end.save_entities(vec![((6, 0), vec![bare])]).unwrap();
        assert!(!reopened.legacy_landing_held(i, &end).unwrap());
        let j = arrival_into(&portals, Dim::End);
        assert_eq!(
            portals.settle_legacy_landing(&root, j, &end),
            LegacySettled::Wait
        );
        assert_eq!(file_entries(&root), Some(2));
        end.save_entities(vec![((6, 0), vec![boat])]).unwrap();
        assert!(reopened.legacy_landing_held(i, &end).unwrap());
    }

    #[cfg(test)]
    #[test]
    fn an_unproven_legacy_landing_is_neither_retired_nor_admitted() {
        let (_dir, root) = legacy_world();
        let end = level_save(&root, Dim::End);
        let mut portals = reopen(&root);
        let i = arrival_into(&portals, Dim::End);
        assert!(portals.mark_legacy_landing(&root, i, (6, 0)));
        let boat = portals.legacy_arrivals[i].tag.clone();
        // An earlier save left the boat alone in the chunk; the pig has no live row to account for it.
        let mut bare = boat.clone();
        if let Tag::Compound(fields) = &mut bare {
            fields.remove(&"Passengers".into());
        }
        end.save_entities(vec![((6, 0), vec![bare])]).unwrap();
        // The landing's record holding the whole tree is refused while the flush succeeds.
        let unencodable = (0..=sunrise_core::nbt::DISK_WRITE_NESTING_GUARD)
            .fold(Tag::Int(0), |nested, _| Tag::List(vec![nested]));
        end.save_entities_later(vec![((6, 0), vec![boat, unencodable])])
            .unwrap();
        end.flush().unwrap();
        assert_eq!(end.record_save_failures(), 1);
        assert_eq!(
            portals.settle_legacy_landing(&root, i, &end),
            LegacySettled::Wait
        );
        assert!(portals.legacy_arrivals[i].waits);
        assert_eq!(portals.legacy_arrivals.len(), 2);
        assert_eq!(file_entries(&root), Some(2));
        let reopened = reopen(&root);
        let i = arrival_into(&reopened, Dim::End);
        assert_eq!(reopened.legacy_arrivals[i].landed, Some((6, 0)));
        assert!(!reopened.legacy_arrivals[i].waits);
        assert!(!reopened.legacy_landing_held(i, &end).unwrap());
    }

    #[cfg(test)]
    #[test]
    fn a_legacy_landing_that_later_moves_is_never_replayed() {
        let (_dir, root) = legacy_world();
        let nether = level_save(&root, Dim::Nether);
        let mut portals = reopen(&root);
        let i = arrival_into(&portals, Dim::Nether);
        assert!(portals.mark_legacy_landing(&root, i, (0, -1)));
        let cow = portals.legacy_arrivals[i].tag.clone();
        // The landing's record commits in (0, -1) and the run stops before the file is rewritten: the reopen finds the cow there.
        nether
            .save_entities(vec![((0, -1), vec![cow.clone()])])
            .unwrap();
        let crashed = reopen(&root);
        let j = arrival_into(&crashed, Dim::Nether);
        assert_eq!(crashed.legacy_arrivals[j].landed, Some((0, -1)));
        assert!(crashed.legacy_landing_held(j, &nether).unwrap());
        // The cow joins only once the file no longer lists it, so its walk into (1, -1) and that chunk's commit come after.
        assert_eq!(
            portals.settle_legacy_landing(&root, i, &nether),
            LegacySettled::Admit
        );
        assert_eq!(file_entries(&root), Some(1));
        nether
            .save_entities(vec![((1, -1), vec![cow]), ((0, -1), Vec::new())])
            .unwrap();
        let (_, moved) = nether.durable_entities(1, -1).unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(sunrise_sim::entity_nbt::uuid(&moved[0]), Some(COW));
        let reopened = reopen(&root);
        assert_eq!(reopened.legacy_arrivals.len(), 1);
        assert_eq!(reopened.legacy_arrivals[0].plan.dim, Dim::End);
    }

    #[cfg(test)]
    const LANDING: (i32, i32) = (0, 0);

    /// A legacy file whose one arrival carries the boat and its pig out of the End into the Overworld's (0, 0), marked landed there when `landed`.
    #[cfg(test)]
    fn overworld_arrival(landed: bool) -> Tag {
        let pig = Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(PIG.to_vec())),
            ("Pos", doubles([0.5, 64.5, 0.5])),
        ]);
        let boat = Tag::compound([
            ("id", Tag::String("minecraft:oak_boat".into())),
            ("UUID", Tag::IntArray(BOAT.to_vec())),
            ("Pos", doubles([0.5, 64.0, 0.5])),
            ("Passengers", Tag::List(vec![pig])),
        ]);
        let mut entry = Tag::compound([
            ("dimension", Tag::String("minecraft:overworld".into())),
            ("x", Tag::Int(8)),
            ("y", Tag::Int(64)),
            ("z", Tag::Int(8)),
            ("end", Tag::Int(1)),
            ("from_end", Tag::Int(1)),
            ("entity", boat),
        ]);
        if landed && let Tag::Compound(fields) = &mut entry {
            fields.insert(
                LEGACY_LANDED.into(),
                Tag::IntArray(vec![LANDING.0, LANDING.1]),
            );
        }
        Tag::compound([("arrivals", Tag::List(vec![entry]))])
    }

    /// A booted Overworld whose save publishes through the world's log, with the legacy file in place and the landing area lit.
    #[cfg(test)]
    fn with_legacy_overworld(
        file: Tag,
        test: impl FnOnce(
            &mut crate::game::ServerGame<'_>,
            &mut crate::game::server_side::ServerTurn,
            sunrise_sim::save::root::RootHandle,
        ),
    ) {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                let root = game.server.session.0.root().unwrap().clone();
                lp.lv.save.0 = std::sync::Arc::new(level_save(&root, Dim::Overworld));
                root.write_dat(&legacy_arrivals_rel(), file).unwrap();
                for x in -2..=2 {
                    for z in -2..=2 {
                        lp.lv.streaming.insert_remote(
                            &mut lp.common.lv.world,
                            sunrise_level::chunk::Chunk::empty(x, z),
                        );
                    }
                }
                test(game, lp, root);
            });
        });
    }

    #[cfg(test)]
    fn live(lp: &crate::game::server_side::ServerTurn, uuid: [i32; 4]) -> Vec<EntityKey> {
        lp.common
            .lv
            .store
            .iter_live_bases()
            .filter(|(_, base)| base.uuid == uuid)
            .map(|(key, _)| key)
            .collect()
    }

    /// The boat and its pig are live once each, the pig riding the boat.
    #[cfg(test)]
    fn assert_one_boat_with_its_pig(lp: &crate::game::server_side::ServerTurn) {
        let (boats, pigs) = (live(lp, BOAT), live(lp, PIG));
        assert_eq!((boats.len(), pigs.len()), (1, 1), "one boat and one pig");
        assert_eq!(
            lp.common
                .lv
                .store
                .riding()
                .vehicle_of(ServerOccupant::Entity(pigs[0])),
            Some(ServerOccupant::Entity(boats[0]))
        );
    }

    /// The roots with the boat's UUID in `chunk`'s durable record, each with its passengers' UUIDs.
    #[cfg(test)]
    fn durable_boats(lp: &crate::game::server_side::ServerTurn) -> Vec<Vec<[i32; 4]>> {
        let (_, roots) = lp.lv.save.0.durable_entities(LANDING.0, LANDING.1).unwrap();
        roots
            .iter()
            .filter(|saved| sunrise_sim::entity_nbt::uuid(saved) == Some(BOAT))
            .map(|saved| match saved.get("Passengers") {
                Some(Tag::List(riders)) => riders
                    .iter()
                    .filter_map(sunrise_sim::entity_nbt::uuid)
                    .collect(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// The landing chunk unloads through the level's unload snapshot, its eviction save and its removal.
    #[cfg(test)]
    fn evict_landing(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let keys = std::collections::HashSet::from([LANDING]);
        let (mut chunks, refused) = game.unloading_entity_snapshots(lp, &keys);
        assert!(refused.is_empty());
        let publications = game.entity_chunk_publications(lp, &mut chunks).unwrap();
        assert!(publications.refused.is_empty());
        lp.lv
            .save
            .0
            .save_entities_owned(chunks, publications.ready)
            .unwrap();
        game.remove_unloading_entities(lp, &keys);
        assert!(!lp.common.lv.persist.unknown.contains_key(&LANDING));
    }

    /// The landing chunk's records queued as its column load queues them, without admitting them.
    #[cfg(test)]
    fn queue_landing_load(lp: &mut crate::game::server_side::ServerTurn) {
        let tags = lp.lv.save.0.load_entities(LANDING.0, LANDING.1).unwrap();
        lp.common.lv.world.loaded_entities.push(LoadedEntityChunk {
            key: LANDING,
            read_gen: EntityReadGen::NonDisk,
            entities: tags
                .into_iter()
                .map(sunrise_level::world::PendingEntity::from_disk_section)
                .collect(),
        });
    }

    /// The landing chunk loads again through the chunk loader's admission.
    #[cfg(test)]
    fn reload_landing(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        queue_landing_load(lp);
        game.spawn_loaded_entities(lp);
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_legacy_tree_whose_file_entry_cannot_retire_never_joins_until_it_does() {
        with_legacy_overworld(overworld_arrival(false), |game, lp, root| {
            game.import_legacy_portal_arrivals();
            game.server.portals.refuse_retirement = true;
            game.land_portal_arrivals(lp);
            // The landing is durable but the file still lists it: nothing joins, and the tree stays the chunk's opaque record.
            assert_eq!(durable_boats(lp), vec![vec![PIG]]);
            assert_eq!(file_entries(&root), Some(1));
            assert!(live(lp, BOAT).is_empty() && live(lp, PIG).is_empty());
            // The chunk unloads with the tree, and the chunk loader keeps it opaque when the chunk loads again.
            evict_landing(game, lp);
            assert_eq!(durable_boats(lp), vec![vec![PIG]]);
            reload_landing(game, lp);
            assert!(live(lp, BOAT).is_empty() && live(lp, PIG).is_empty());
            assert_eq!(lp.common.lv.persist.unknown[&LANDING].len(), 1);
            game.land_portal_arrivals(lp);
            assert!(live(lp, BOAT).is_empty());
            // The run stops before the rewrite: a reopen finds the marked landing, retires nothing yet and admits nothing.
            evict_landing(game, lp);
            game.server.portals = Portals {
                refuse_retirement: true,
                ..Portals::default()
            };
            game.import_legacy_portal_arrivals();
            reload_landing(game, lp);
            game.land_portal_arrivals(lp);
            assert!(live(lp, BOAT).is_empty() && live(lp, PIG).is_empty());
            assert_eq!(file_entries(&root), Some(1));
            // A level save retries the rewrite; once the file no longer lists the arrival the tree joins once.
            game.server.portals.refuse_retirement = false;
            game.retry_legacy_portal_file();
            assert_eq!(file_entries(&root), None);
            game.land_portal_arrivals(lp);
            assert_one_boat_with_its_pig(lp);
            assert!(!lp.common.lv.persist.unknown.contains_key(&LANDING));
            game.save_entities(lp, true).unwrap();
            assert_eq!(durable_boats(lp), vec![vec![PIG]]);
            evict_landing(game, lp);
            reload_landing(game, lp);
            assert_one_boat_with_its_pig(lp);
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_retried_legacy_landing_replaces_the_bare_boat_an_earlier_record_held() {
        with_legacy_overworld(overworld_arrival(true), |game, lp, root| {
            // An earlier run marked the landing and its chunk's record kept the boat without its pig.
            let bare = Tag::compound([
                ("id", Tag::String("minecraft:oak_boat".into())),
                ("UUID", Tag::IntArray(BOAT.to_vec())),
                ("Pos", doubles([8.5, 64.0, 8.5])),
            ]);
            lp.lv
                .save
                .0
                .save_entities(vec![(LANDING, vec![bare])])
                .unwrap();
            queue_landing_load(lp);
            game.land_portal_arrivals(lp);
            assert_eq!(durable_boats(lp), vec![vec![PIG]]);
            assert_eq!(file_entries(&root), None);
            assert_one_boat_with_its_pig(lp);
            evict_landing(game, lp);
            reload_landing(game, lp);
            assert_one_boat_with_its_pig(lp);
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_legacy_landing_leaves_a_mob_riding_a_player_seated() {
        for refused in [true, false] {
            with_legacy_overworld(overworld_arrival(false), |game, lp, root| {
                use sunrise_gameplay_common::game::SideGame as _;
                use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
                let player = crate::game::native_player_death::tests::add_guest(game, lp);
                let player = player.body(&game.at_ref(lp)).unwrap().entity();
                let kind = game
                    .common
                    .res
                    .mob_types()
                    .get("minecraft:pig")
                    .unwrap()
                    .clone();
                let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
                let base = EntityBase::new(
                    EntityId::new(150).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 150],
                    Vec3::new(0.5, 66.0, 0.5),
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                let key =
                    game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
                let rider = game.entity(lp, 150).unwrap();
                assert_eq!(game.entity_ride_player(lp, rider, player, true), Ok(()));
                // Another column's load stays queued for its own step.
                let elsewhere = (5, 5);
                lp.common.lv.world.loaded_entities.push(LoadedEntityChunk {
                    key: elsewhere,
                    read_gen: EntityReadGen::NonDisk,
                    entities: Vec::new(),
                });
                if refused {
                    let unencodable = (0..=sunrise_core::nbt::DISK_WRITE_NESTING_GUARD)
                        .fold(Tag::Int(0), |nested, _| Tag::List(vec![nested]));
                    lp.common
                        .lv
                        .persist
                        .unknown
                        .entry(LANDING)
                        .or_default()
                        .push(unencodable);
                }
                game.land_portal_arrivals(lp);
                let seat = lp
                    .common
                    .lv
                    .store
                    .riding()
                    .vehicle_of(ServerOccupant::Entity(key));
                assert!(
                    seat.is_some_and(|seat| seat.player().is_some()),
                    "still seated"
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .loaded_entities
                        .iter()
                        .any(|queued| queued.key == elsewhere)
                );
                if refused {
                    assert_eq!(file_entries(&root), Some(1));
                    assert!(live(lp, BOAT).is_empty());
                } else {
                    assert_eq!(file_entries(&root), None);
                    assert_one_boat_with_its_pig(lp);
                }
            });
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// PortalShape: an obsidian frame around 2..=21 by 3..=21 empty blocks.
    pub(in crate::game::server_side) fn portal_shape(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        start: [i32; 3],
        x_axis: bool,
    ) -> Option<([i32; 3], i32, i32)> {
        let name = |p: [i32; 3]| {
            self.common
                .res
                .facts()
                .get(lp.common.lv.world.block(p[0], p[1], p[2]))
                .name
                .clone()
        };
        let empty = |p: [i32; 3]| {
            let n = name(p);
            matches!(
                &*n,
                "minecraft:air"
                    | "minecraft:cave_air"
                    | "minecraft:fire"
                    | "minecraft:soul_fire"
                    | "minecraft:nether_portal"
            )
        };
        let frame = |p: [i32; 3]| &*name(p) == "minecraft:obsidian";
        let d = if x_axis { [1, 0, 0] } else { [0, 0, 1] };
        let mut bottom = start;
        let mut n = 0;
        while empty([bottom[0], bottom[1] - 1, bottom[2]]) && n < 21 {
            bottom[1] -= 1;
            n += 1;
        }
        if !frame([bottom[0], bottom[1] - 1, bottom[2]]) {
            return None;
        }
        let mut left = bottom;
        n = 0;
        while empty([left[0] - d[0], left[1], left[2] - d[2]]) && n < 21 {
            left = [left[0] - d[0], left[1], left[2] - d[2]];
            n += 1;
        }
        if !frame([left[0] - d[0], left[1], left[2] - d[2]]) {
            return None;
        }
        let mut width = 0;
        while width <= 21 {
            let p = [left[0] + d[0] * width, left[1], left[2] + d[2] * width];
            if !empty(p) || !frame([p[0], p[1] - 1, p[2]]) {
                break;
            }
            width += 1;
        }
        if !(2..=21).contains(&width)
            || !frame([left[0] + d[0] * width, left[1], left[2] + d[2] * width])
        {
            return None;
        }
        let mut height = 0;
        'rows: while height <= 21 {
            let y = left[1] + height;
            if !frame([left[0] - d[0], y, left[2] - d[2]])
                || !frame([left[0] + d[0] * width, y, left[2] + d[2] * width])
            {
                break;
            }
            for i in 0..width {
                if !empty([left[0] + d[0] * i, y, left[2] + d[2] * i]) {
                    break 'rows;
                }
            }
            height += 1;
        }
        let top_ok =
            (0..width).all(|i| frame([left[0] + d[0] * i, left[1] + height, left[2] + d[2] * i]));
        ((3..=21).contains(&height) && top_ok).then_some((left, width, height))
    }
    /// BaseFireBlock.onPlace: lighting fire inside a frame creates a portal,
    /// only in the Overworld and the Nether (`inPortalDimension`).
    pub(in crate::game::server_side) fn try_light_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [i32; 3],
    ) -> Result<bool> {
        if !matches!(lp.common.lv.dim(), Dim::Overworld | Dim::Nether) {
            return Ok(false);
        }
        for x_axis in [true, false] {
            if let Some((origin, width, height)) = self.portal_shape(lp, at, x_axis) {
                let d = if x_axis { [1, 0, 0] } else { [0, 0, 1] };
                let registry = &self.common.pack.assets.registry;
                let Some(default) = registry.default_state("minecraft:nether_portal") else {
                    return Ok(false);
                };
                let mut portal = registry.state(default).cloned().ok_or("portal state")?;
                portal
                    .properties
                    .insert("axis".into(), if x_axis { "x" } else { "z" }.into());
                let id = registry.resolve(&portal).unwrap_or(default);
                // PortalShape.createPortalBlocks uses BlockPos.betweenClosed:
                // X varies fastest, then Y, then Z.
                let first = BlockPos::new(origin[0], origin[1], origin[2]);
                let last = BlockPos::new(
                    origin[0] + d[0] * (width - 1),
                    origin[1] + height - 1,
                    origin[2] + d[2] * (width - 1),
                );
                for pos in BlockPos::between_closed(first, last).expect("portal size is bounded") {
                    self.level_set_with_flags(
                        lp,
                        [pos.x, pos.y, pos.z],
                        id,
                        level_flags::UPDATE_CLIENTS | level_flags::UPDATE_KNOWN_SHAPE,
                    )?;
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
}

use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
