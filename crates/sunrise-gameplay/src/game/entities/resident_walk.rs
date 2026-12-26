use super::entity_residency::{level_target, locate_dragon_part, visit_level_bodies};
use super::player_membership::project_actor_membership;
use crate::game::ServerGame;
use mod_api::{__private::GeneralEntityTypeDeclaration, GeneralSavePolicy};
use std::num::NonZeroU32;
use sunrise_core::{fast_hash::FxHashSet, nbt::Tag};
use sunrise_gameplay_common::{
    game::{
        Dim, FallingBlock,
        boats_common::Boat,
        commands_common::{OtherEntity, Target},
        dragon_common::{Breath, Crystal, Dragon},
        entity_memory::EntityMemory,
        entity_store::EntityStore,
        fangs_common::Fangs,
        fireworks::Rocket,
        fishing_common::Hook,
        general::GeneralRow,
        lightning_common::Bolt,
        minecarts::{CartKind, Minecart},
        native_lifecycle_common::NativeLifecycle,
        ominous_item_spawner_common::OminousItemSpawner,
        tnt_common::PrimedTnt,
        transactions::{
            OpenTransactions,
            entities::{Announcement, Removal, Step},
        },
    },
    leash_knot::Knot,
};
use sunrise_level::world::World;
use sunrise_sim::{
    entities::{ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting},
    entity_nbt::saved_with_chunk,
    join_seq::{
        ResidentList,
        residency::{
            EntitySubtype, Kind, Source,
            table::{
                MembershipAddress, MembershipAvailability, MembershipRecord, MembershipSnapshot,
                MembershipSourceError, MembershipStorage, MembershipView, SaveRoute, TurnRoute,
            },
        },
    },
    lan::guest::Guest,
    mobs::{Mob, Species},
    motion::PlayerMotion,
    projectiles::Projectile,
    thrown_trident::ThrownTrident,
    ticket_levels::ChunkTickets,
};

/// Shared level sources and game-wide transaction/admission records for one projection.
pub struct MembershipSources<'game> {
    pub entities: &'game EntityStore,
    pub others: &'game ResidentList<OtherEntity>,
    pub persist: &'game EntityMemory,
    pub world: &'game World,
    pub tickets: &'game ChunkTickets,
    pub transactions: &'game OpenTransactions,
    pub native_lifecycle: &'game NativeLifecycle,
}

/// A value descriptor with source-derived qualifiers, effective routes and physical availability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkEntry {
    pub member: MembershipRecord,
    pub availability: MembershipAvailability,
}

/// The ordered walk requires a loaded level, a shared table borrow and valid numbered sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkError {
    TableBusy,
    AbsentDimension(Dim),
    Unjoined(MembershipAddress),
    Source {
        address: MembershipAddress,
        error: MembershipSourceError,
    },
}

/// Whether to project current membership or use the recorder's historical source and visibility predicates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionMode {
    Walk,
    Recorder,
}

/// Body references passed only to a projection visitor, including player bodies displaced by a guest turn.
pub enum MembershipBody<'body> {
    Mob(&'body Mob),
    Item(&'body ItemEntity),
    Orb(&'body ExperienceOrb),
    Projectile(&'body Projectile),
    Stand(&'body ArmorStand),
    Frame(&'body ItemFrame),
    Painting(&'body Painting),
    Boat(&'body Boat),
    Cart(&'body Minecart),
    Other(&'body OtherEntity),
    Fangs(&'body Fangs),
    Crystal(&'body Crystal),
    Dragon(&'body Dragon),
    Tnt(&'body PrimedTnt),
    Falling(&'body FallingBlock),
    Rocket(&'body Rocket),
    Trident(&'body ThrownTrident),
    Spawner(&'body OminousItemSpawner),
    Cloud(&'body Breath),
    Bolt(&'body Bolt),
    Cushion(&'body Cushion),
    Knot(&'body Knot),
    General(&'body GeneralRow),
    InPlacePlayer(&'body PlayerMotion),
    Guest(&'body Guest),
    DisplacedPlayer(&'body PlayerMotion),
    Hook(&'body Hook),
}

/// A passive visit to a validated present body whose borrow ends with that call.
pub type MembershipVisitor<'visit> =
    dyn for<'body> FnMut(WalkEntry, MembershipBody<'body>) + 'visit;

/// Owns the prepared point view and source/ordered descriptors for one read phase.
#[derive(Default)]
pub struct MembershipScratch {
    snapshot: MembershipSnapshot,
    projected: Vec<WalkEntry>,
    ordered: Vec<WalkEntry>,
    seen: FxHashSet<MembershipAddress>,
}

impl MembershipScratch {
    /// Borrow the last prepared point view from scratch until refresh, independently of the game's borrows.
    #[inline(always)]
    pub fn view(&self) -> &MembershipView {
        self.snapshot.view()
    }

    /// Share the last ordered result and point view until refresh without borrowing the game.
    #[inline(always)]
    pub fn ordered_rows(&self) -> &[WalkEntry] {
        &self.ordered
    }

    /// Borrow present physical descriptors from scratch until refresh, independently of the game's borrows.
    #[inline(always)]
    pub fn physical_rows(&self) -> impl Iterator<Item = &WalkEntry> + '_ {
        self.projected
            .iter()
            .filter(|entry| entry.availability == MembershipAvailability::Present)
    }
}

/// Use shared game reads after releasing the snapshot's table borrow; only scratch remains borrowed by the join-ordered result.
#[inline(always)]
pub fn walk_all<'scratch>(
    game: &ServerGame<'_>,
    dim: Dim,
    scratch: &'scratch mut MembershipScratch,
) -> Result<&'scratch [WalkEntry], WalkError> {
    project_membership_sources(game, dim, ProjectionMode::Walk, scratch, &mut |_, _| {})?;
    scratch.ordered.extend(
        scratch
            .projected
            .iter()
            .copied()
            .filter(|entry| entry.member.policy.ordered),
    );
    scratch
        .ordered
        .sort_unstable_by_key(|entry| (entry.member.location.join, entry.member.id));
    Ok(&scratch.ordered)
}

/// Use shared game reads after releasing the table borrow, visit present bodies within each call, and return unsorted descriptors borrowed only from scratch.
#[inline(always)]
pub fn project_membership_sources<'scratch>(
    game: &ServerGame<'_>,
    dim: Dim,
    mode: ProjectionMode,
    scratch: &'scratch mut MembershipScratch,
    visit: &mut MembershipVisitor<'_>,
) -> Result<&'scratch [WalkEntry], WalkError> {
    scratch.projected.clear();
    scratch.ordered.clear();
    scratch.seen.clear();
    let sources = if dim == game.common.dim {
        MembershipSources {
            entities: &game.common.entities,
            others: &game.server.others.0,
            persist: &game.common.persist,
            world: &game.common.world,
            tickets: &game.server.chunk_ticking.tickets,
            transactions: &game.common.transactions,
            native_lifecycle: &game.common.native_lifecycle,
        }
    } else {
        game.parked_membership_sources(dim)
            .ok_or(WalkError::AbsentDimension(dim))?
    };
    let dimension = dim.key();
    {
        let table = game
            .common
            .resident_entities
            .table
            .try_borrow()
            .map_err(|_| WalkError::TableBusy)?;
        table.membership_snapshot(dimension, &mut scratch.snapshot);
    }
    let view = scratch.snapshot.view();
    let projected = &mut scratch.projected;
    let mut level = LevelProjection {
        dim,
        sources: &sources,
        mode,
        general_types: None,
    };
    visit_level_bodies(&sources, dimension, |row| {
        let observed = row.address;
        let recorded = view.get(observed).copied();
        if mode == ProjectionMode::Walk {
            if !observed.location.join.is_joined() {
                return Err(WalkError::Unjoined(observed));
            }
            if recorded.is_none() {
                return Err(unrecorded_body(view, observed));
            }
        }
        scratch.seen.insert(observed);
        let member = recorded.unwrap_or_else(|| {
            MembershipRecord::bound(observed.location, observed.id, Default::default())
        });
        let entry = level.entry(member, MembershipAvailability::Present, Some(&row.body));
        visit(entry, row.body);
        projected.push(entry);
        Ok(())
    })?;

    for &member in view.records() {
        let address = member.address();
        let at = member.location;
        if scratch.seen.contains(&address) {
            continue;
        }
        let observed = match (address.storage, at.owner.kind) {
            (MembershipStorage::Bound, Kind::Player | Kind::Hook) => continue,
            (MembershipStorage::Bound, Kind::DragonPart) => locate_dragon_part(&sources, at),
            _ => None,
        };
        if mode == ProjectionMode::Walk
            && address.storage == MembershipStorage::Bound
            && !at.join.is_joined()
        {
            return Err(WalkError::Unjoined(address));
        }
        let availability = match view.availability(address, observed) {
            Ok(availability) => availability,
            Err(_) if mode == ProjectionMode::Recorder => continue,
            Err(error) => return Err(WalkError::Source { address, error }),
        };
        projected.push(level.entry(member, availability, None));
    }
    project_actor_membership(game, dim, &sources, mode, view, projected, visit)?;
    Ok(projected)
}

#[inline(always)]
fn unrecorded_body(view: &MembershipView, observed: MembershipAddress) -> WalkError {
    let owner = observed.location.owner;
    let bound = |member: &MembershipRecord| {
        let address = member.address();
        (address.storage == MembershipStorage::Bound).then_some(address)
    };
    let candidate = view
        .by_owner_join(owner, observed.location.join)
        .and_then(bound)
        .or_else(|| view.by_id(observed.id?).and_then(bound));
    match candidate {
        Some(address) => WalkError::Source {
            address,
            error: MembershipSourceError::Mismatch { observed },
        },
        None => WalkError::Source {
            address: observed,
            error: MembershipSourceError::UnknownAddress,
        },
    }
}

struct LevelProjection<'a, 'game> {
    dim: Dim,
    sources: &'a MembershipSources<'game>,
    mode: ProjectionMode,
    general_types: Option<Vec<&'static GeneralEntityTypeDeclaration>>,
}

impl LevelProjection<'_, '_> {
    #[inline(always)]
    fn entry(
        &mut self,
        mut member: MembershipRecord,
        availability: MembershipAvailability,
        body: Option<&MembershipBody<'_>>,
    ) -> WalkEntry {
        if member.address().storage == MembershipStorage::Bound {
            let kind = member.location.owner.kind;
            let id = member.id.map_or(0, NonZeroU32::get);
            let target = level_target(kind, id);
            let persist = self.sources.persist;
            if id != 0 || self.mode == ProjectionMode::Recorder {
                member.qualifiers.level_removal |= persist.removals.contains(&target);
                if let Source::DragonPart(offset) = member.location.source {
                    let root_id = id.wrapping_sub(1).wrapping_sub(u32::from(offset));
                    member.qualifiers.level_removal |=
                        persist.removals.contains(&Target::Dragon(root_id));
                }
                member.qualifiers.destroying_vehicle |=
                    persist.destroying_vehicles.contains(&target);
            }
            if id != 0 {
                member.qualifiers.transaction_removal |= self.transaction_removal(id);
            }
            if let Some(body) = body {
                self.body_facts(&mut member, id, body);
            } else if id != 0 {
                member.details.known_uuid = member
                    .details
                    .known_uuid
                    .or_else(|| persist.uuids.get(&id).copied());
            }
            let provisional = self.provisional_admission(member, id, availability);
            member.qualifiers.provisional_admission |= provisional;
        }
        member.state = member.state_at(availability);
        member.policy = member.effective_policy(availability);
        WalkEntry {
            member,
            availability,
        }
    }

    #[inline(always)]
    fn body_facts(&mut self, member: &mut MembershipRecord, id: u32, body: &MembershipBody<'_>) {
        let live_uuid = match body {
            MembershipBody::Projectile(row) => row.uuid,
            MembershipBody::Falling(row) => row.saved.as_ref().map(|saved| saved.0),
            MembershipBody::Spawner(row) => Some(row.uuid),
            MembershipBody::General(row) => Some(row.uuid),
            _ => None,
        };
        let persist = self.sources.persist;
        member.details.known_uuid = match self.mode {
            ProjectionMode::Walk if id == 0 => live_uuid.or(member.details.known_uuid),
            ProjectionMode::Walk => live_uuid
                .or(member.details.known_uuid)
                .or_else(|| persist.uuids.get(&id).copied()),
            ProjectionMode::Recorder => live_uuid
                .or_else(|| persist.uuids.get(&id).copied())
                .or_else(|| {
                    let Tag::IntArray(words) = persist.raw.get(&id)?.get("UUID")? else {
                        return None;
                    };
                    words.as_slice().try_into().ok()
                }),
        };
        match body {
            MembershipBody::Mob(row) => {
                member.qualifiers.mob_removed |= row.removed;
                member.details.subtype =
                    if matches!(row.species(), Species::Villager | Species::WanderingTrader) {
                        EntitySubtype::Merchant
                    } else {
                        EntitySubtype::Ordinary
                    };
            }
            MembershipBody::Cart(row) => {
                member.details.subtype = match row.kind {
                    CartKind::Chest => EntitySubtype::ChestCart,
                    CartKind::Furnace => EntitySubtype::FurnaceCart,
                    CartKind::Hopper => EntitySubtype::HopperCart,
                    CartKind::Tnt => EntitySubtype::TntCart,
                    CartKind::CommandBlock => EntitySubtype::CommandCart,
                    _ => EntitySubtype::Ordinary,
                };
            }
            MembershipBody::Other(row) => {
                let kind = row.kind.as_str();
                member.details.subtype = match kind {
                    "minecraft:block_display" => EntitySubtype::BlockDisplay,
                    "minecraft:item_display" => EntitySubtype::ItemDisplay,
                    "minecraft:text_display" => EntitySubtype::TextDisplay,
                    _ => EntitySubtype::Ordinary,
                };
                if kind
                    .split_once(':')
                    .is_some_and(|(ns, _)| ns != "minecraft")
                {
                    member.policy.turn = TurnRoute::None;
                    member.policy.pairing = false;
                    member.policy.join_hook = false;
                    member.policy.leave_hook = false;
                } else if kind == "minecraft:leash_knot" {
                    member.policy.turn = if row.knot_check.is_some() {
                        TurnRoute::Simulated
                    } else {
                        TurnRoute::None
                    };
                    member.policy.save = SaveRoute::None;
                } else if kind == "minecraft:eye_of_ender" {
                    member.policy.turn = if row.eye.is_some() {
                        TurnRoute::Simulated
                    } else {
                        TurnRoute::None
                    };
                } else if matches!(kind, "minecraft:marker" | "marker") {
                    member.policy.pairing = false;
                }
            }
            MembershipBody::Projectile(row) if !saved_with_chunk(row) => {
                member.policy.save = SaveRoute::None;
            }
            MembershipBody::Cloud(row) if row.potion.is_none() => {
                member.policy.save = SaveRoute::None;
            }
            MembershipBody::General(row) => {
                let declaration = self.general_type(row.type_slot);
                if declaration.is_none_or(|decl| decl.save_policy == GeneralSavePolicy::NoSave) {
                    member.policy.save = SaveRoute::None;
                }
                member.policy.pairing &= declaration.is_some_and(|decl| decl.tracking_chunks > 0);
            }
            _ => {}
        }
    }

    #[inline(always)]
    fn general_type(&mut self, slot: usize) -> Option<&'static GeneralEntityTypeDeclaration> {
        // Borrow the declarations in catalog order without initializing its thread-local cache.
        let types = self.general_types.get_or_insert_with(|| {
            let mut types: Vec<_> = mod_api::__private::general_entity_type_declarations()
                .iter()
                .collect();
            types.sort_unstable_by(|a, b| (&a.mod_id, &a.id).cmp(&(&b.mod_id, &b.id)));
            types
        });
        types.get(slot).copied()
    }

    #[inline(always)]
    fn transaction_removal(&self, id: u32) -> bool {
        let transactions = self.sources.transactions;
        transactions.levels.iter().any(|level| {
            level.dimension == Some(self.dim)
                && level.lifetimes.removals.iter().any(|removal| {
                    matches!(removal, Removal::Other(entity) | Removal::Kill(entity) if entity.id() == id)
                })
        }) || transactions.committing.iter().any(|commit| {
            commit.dimension == self.dim
                && commit.removed.contains(&id)
                && commit.removing != Some(id)
        })
    }

    #[inline(always)]
    fn provisional_admission(
        &self,
        member: MembershipRecord,
        id: u32,
        availability: MembershipAvailability,
    ) -> bool {
        if id == 0 {
            return false;
        }
        let lifecycle = self.sources.native_lifecycle;
        if lifecycle.held_joins.contains(&id)
            || lifecycle.admitting_joins.contains(&id)
            || lifecycle.membership_admissions.contains(&id)
        {
            return true;
        }
        let persist = self.sources.persist;
        let join = member.location.join;
        if (member.location.owner.kind == Kind::Other
            && availability == MembershipAvailability::Taken)
            || !member.policy.join_hook
            || !join.is_joined()
            || persist.live.binary_search_by_key(&id, |row| row.0).is_ok()
            || persist.admitted_joins.contains(&(join, id))
        {
            return false;
        }
        let awaiting = |notice: &Announcement| match *notice {
            Announcement::FreshJoin { id: pending, .. } => pending == id,
            Announcement::Joins { through, .. } => join > persist.joined_seq && join <= through,
            _ => false,
        };
        let transactions = self.sources.transactions;
        transactions.levels.iter().any(|level| {
            level.dimension == Some(self.dim) && level.lifetimes.announcements.iter().any(awaiting)
        }) || transactions.committing.iter().any(|commit| {
            commit.dimension == self.dim
                && commit
                    .queue
                    .iter()
                    .any(|step| matches!(step, Step::Tell(announcement) if awaiting(announcement)))
        })
    }
}
