use super::{
    commands::Target,
    lan::LanSettings,
    lan_actions_server::GuestPlay,
    natural_spawning::NaturalAdmission,
    resident_walk::{
        MembershipBody, MembershipScratch, MembershipSources, ProjectionMode, WalkEntry, WalkError,
        project_membership_sources, walk_all,
    },
};
use crate::game::{
    ServerGame,
    native_entity_refs::tests::{
        bind_local_player, prepare_entity_ticking_neighborhood, with_game_at,
    },
};
use mod_api::{
    EntityJoinLevelEvent, Flow, GeneralEntityCategory, GeneralSavePolicy, Hooks, ModEntry,
    Registrar, RegistrationContext, ServerHost,
};
use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI32, AtomicUsize},
    },
};
use sunrise_core::{
    geometry::Vec3,
    nbt::{Compound, Tag, parse_snbt},
    position::BlockPos,
    random::LegacyRandom,
};
use sunrise_gameplay_common::game::{
    Dim, FallingBlock,
    boats_common::Boat,
    dragon_common::{Breath, Crystal, Dragon, dragon_part_id},
    entity::{EntityHandle, JoinOrderError, entity_lists_of},
    entity_memory::{EntityMemory, ExceptionalMembership, OffLevel, RemovedVehicle},
    fireworks::Rocket,
    fishing_common::Hook,
    general::{GeneralEntityRecord, GeneralTypeEnvelope, general_type_catalog, quarantined_kind},
    lightning_common::Bolt,
    minecarts::{CartKind, Minecart},
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    potions_common::ThrownPotion,
    tnt_common::PrimedTnt,
    transactions::{TransactionsGameExt as _, entities::Removal},
};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::{
    entities::{ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting},
    entity_nbt::saved_with_chunk,
    join_seq::{
        JoinSeq, Joined as _, ListStamp, RestoreOrder,
        residency::{
            EntitySubtype, IdentityDetails, Kind, MembershipOp, Owner, Source,
            table::{
                DirectoryRoute, GuestMembership, Location, MembershipAddress,
                MembershipAvailability, MembershipPolicy, MembershipQualifiers, MembershipRecord,
                MembershipState, MembershipStorage, RetainedReason, SaveRoute, TurnRoute,
            },
        },
    },
    lan::{
        Joined, NetConfig, PlayerSender,
        guest::{Guest, GuestKind},
        hub::HubConfig,
    },
    mobs::Mob,
    motion::PlayerMotion,
    projectiles::{Projectile, ProjectileKind},
    thrown_trident::ThrownTrident,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyTag {
    Mob,
    Item,
    Orb,
    Projectile,
    Stand,
    Frame,
    Painting,
    Boat,
    Cart,
    Other,
    Fangs,
    Crystal,
    Dragon,
    Tnt,
    Falling,
    Rocket,
    Trident,
    Spawner,
    Cloud,
    Bolt,
    Cushion,
    Knot,
    General,
    InPlacePlayer,
    Guest,
    DisplacedPlayer,
    Hook,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SaveExpectation {
    Exact(SaveRoute),
    ConditionalEncoder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExpectedRow {
    address: MembershipAddress,
    state: MembershipState,
    availability: MembershipAvailability,
    directory: DirectoryRoute,
    ordered: bool,
    turn: TurnRoute,
    save: SaveExpectation,
    pairing: bool,
    join_hook: bool,
    leave_hook: bool,
    always_ticking: bool,
    freeze_exempt: bool,
    qualifiers: MembershipQualifiers,
    body: Option<(BodyTag, u32, JoinSeq)>,
}

struct PassiveSnapshot {
    dim: Dim,
    next_entity: u32,
    uuids_len: usize,
    joined_seq: JoinSeq,
    live_len: usize,
    removals_len: usize,
    stamps: [ListStamp; 22],
    dragon: Option<(u32, JoinSeq)>,
    journal_ops: Vec<MembershipOp>,
    join_allocations: u64,
    observer: sunrise_sim::join_seq::residency::Journal,
}

#[inline(always)]
fn with_resident_game(test: impl FnOnce(&mut ServerGame<'_>)) {
    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::SERVER_INPUTS,
        sunrise_core::prepared_test_support::WORLDGEN_INPUTS,
    ]);
    with_game_at(root, |game| {
        prepare_entity_ticking_neighborhood(game, sunrise_core::position::ChunkPos::new(0, 0));
        test(game);
    });
}

std::thread_local! {
    static BATCH_JOIN_PROBE: std::cell::Cell<Option<(u32, bool)>> = const { std::cell::Cell::new(None) };
}

#[inline(always)]
pub(super) fn probe_batch_admission(game: &ServerGame<'_>, id: u32) {
    let Some((expected_id, committing)) = BATCH_JOIN_PROBE.get() else {
        return;
    };
    if expected_id != id {
        return;
    }
    BATCH_JOIN_PROBE.set(None);
    assert_eq!(!game.common.transactions.committing.is_empty(), committing);
    assert!(!game.common.native_lifecycle.admitting_joins.contains(&id));
    let mut scratch = MembershipScratch::default();
    let entries = project_membership_sources(
        game,
        game.common.dim,
        ProjectionMode::Walk,
        &mut scratch,
        &mut |_, _| {},
    )
    .unwrap();
    let row = entries
        .iter()
        .find(|row| row.member.id == NonZeroU32::new(id))
        .unwrap();
    assert_eq!(row.member.location.join, game.common.persist.joined_seq);
    assert!(row.member.qualifiers.provisional_admission);
    assert!(!row.member.policy.ordered);
}

#[inline(always)]
fn sources_for<'g>(game: &'g ServerGame<'_>, dim: Dim) -> Option<MembershipSources<'g>> {
    if dim == game.common.dim {
        Some(MembershipSources {
            entities: &game.common.entities,
            others: &game.server.others.0,
            persist: &game.common.persist,
            world: &game.common.world,
            tickets: &game.server.chunk_ticking.tickets,
            transactions: &game.common.transactions,
            native_lifecycle: &game.common.native_lifecycle,
        })
    } else {
        game.parked_membership_sources(dim)
    }
}

#[inline(always)]
fn list_stamps(sources: &MembershipSources<'_>) -> [ListStamp; 22] {
    [
        sources.entities.dropped.stamp(),
        sources.entities.mobs.stamp(),
        sources.entities.projectiles.stamp(),
        sources.entities.orbs.stamp(),
        sources.entities.falling.stamp(),
        sources.entities.paintings.stamp(),
        sources.entities.item_frames.stamp(),
        sources.entities.armor_stands.stamp(),
        sources.entities.cushions.stamp(),
        sources.entities.boats.stamp(),
        sources.entities.carts.stamp(),
        sources.entities.bolts.stamp(),
        sources.entities.crystals.stamp(),
        sources.entities.breath_clouds.stamp(),
        sources.entities.tridents.stamp(),
        sources.entities.rockets.stamp(),
        sources.entities.ominous_spawners.stamp(),
        sources.entities.tnts.stamp(),
        sources.entities.knots.stamp(),
        sources.entities.general.rows.stamp(),
        sources.entities.fangs.list.stamp(),
        sources.others.stamp(),
    ]
}

#[inline(always)]
fn capture_passive(game: &ServerGame<'_>, dim: Dim) -> PassiveSnapshot {
    let sources = sources_for(game, dim).expect("passive snapshot requires a loaded level");
    let producer = game.common.resident_entities.table.borrow().producer();
    let mut journal_ops = Vec::new();
    producer.copy_membership_ops_into(&mut journal_ops);
    let observer = producer.observe_structural_events();
    observer.drain_into(&mut Vec::new());
    PassiveSnapshot {
        dim: game.common.dim,
        next_entity: game.server.next_entity,
        uuids_len: sources.persist.uuids.len(),
        joined_seq: sources.persist.joined_seq,
        live_len: sources.persist.live.len(),
        removals_len: sources.persist.removals.len(),
        stamps: list_stamps(&sources),
        dragon: sources
            .entities
            .dragon
            .as_ref()
            .map(|dragon| (dragon.id, dragon.join_seq())),
        journal_ops,
        join_allocations: JoinSeq::thread_allocations(),
        observer,
    }
}

#[inline(always)]
fn assert_passive_unchanged(game: &ServerGame<'_>, dim: Dim, before: PassiveSnapshot) {
    let sources = sources_for(game, dim).expect("loaded level disappeared during walk");
    assert_eq!(game.common.dim, before.dim, "walk swapped active level");
    assert_eq!(
        game.server.next_entity, before.next_entity,
        "walk advanced entity ID counter"
    );
    assert_eq!(
        sources.persist.uuids.len(),
        before.uuids_len,
        "walk created or removed saved UUIDs"
    );
    assert_eq!(
        sources.persist.joined_seq, before.joined_seq,
        "walk mutated joined_seq"
    );
    assert_eq!(
        sources.persist.live.len(),
        before.live_len,
        "walk mutated live join cache"
    );
    assert_eq!(
        sources.persist.removals.len(),
        before.removals_len,
        "walk mutated pending removals"
    );
    assert_eq!(
        list_stamps(&sources),
        before.stamps,
        "walk advanced a list write stamp"
    );
    assert_eq!(
        sources
            .entities
            .dragon
            .as_ref()
            .map(|dragon| (dragon.id, dragon.join_seq())),
        before.dragon,
        "walk altered dragon slot"
    );
    let mut ops_after = Vec::new();
    game.common
        .resident_entities
        .table
        .borrow()
        .producer()
        .copy_membership_ops_into(&mut ops_after);
    assert_eq!(
        ops_after, before.journal_ops,
        "walk drained or mutated the residency journal"
    );
    let mut emitted = Vec::new();
    before.observer.drain_into(&mut emitted);
    assert!(
        emitted.is_empty(),
        "walk emitted structural observer events: {emitted:?}"
    );
    assert_eq!(
        JoinSeq::thread_allocations(),
        before.join_allocations,
        "walk advanced the join counter"
    );
}

#[inline(always)]
fn body_identity(body: MembershipBody<'_>) -> (BodyTag, u32, JoinSeq) {
    match body {
        MembershipBody::Mob(e) => (BodyTag::Mob, e.core.id, e.join_seq()),
        MembershipBody::Item(e) => (BodyTag::Item, e.core.id, e.join_seq()),
        MembershipBody::Orb(e) => (BodyTag::Orb, e.core.id, e.join_seq()),
        MembershipBody::Projectile(e) => (BodyTag::Projectile, e.core.id, e.join_seq()),
        MembershipBody::Stand(e) => (BodyTag::Stand, e.core.id, e.join_seq()),
        MembershipBody::Frame(e) => (BodyTag::Frame, e.id, e.join_seq()),
        MembershipBody::Painting(e) => (BodyTag::Painting, e.id, e.join_seq()),
        MembershipBody::Boat(e) => (BodyTag::Boat, e.core.id, e.join_seq()),
        MembershipBody::Cart(e) => (BodyTag::Cart, e.core.id, e.join_seq()),
        MembershipBody::Other(e) => (BodyTag::Other, e.id, e.join_seq()),
        MembershipBody::Fangs(e) => (BodyTag::Fangs, e.id, e.join_seq()),
        MembershipBody::Crystal(e) => (BodyTag::Crystal, e.id, e.join_seq()),
        MembershipBody::Dragon(e) => (BodyTag::Dragon, e.id, e.join_seq()),
        MembershipBody::Tnt(e) => (BodyTag::Tnt, e.core.id, e.join_seq()),
        MembershipBody::Falling(e) => (BodyTag::Falling, e.core.id, e.join_seq()),
        MembershipBody::Rocket(e) => (BodyTag::Rocket, e.core.id, e.join_seq()),
        MembershipBody::Trident(e) => (BodyTag::Trident, e.core.id, e.join_seq()),
        MembershipBody::Spawner(e) => (BodyTag::Spawner, e.id, e.join_seq()),
        MembershipBody::Cloud(e) => (BodyTag::Cloud, e.id, e.join_seq()),
        MembershipBody::Bolt(e) => (BodyTag::Bolt, e.id, e.join_seq()),
        MembershipBody::Cushion(e) => (BodyTag::Cushion, e.id, e.join_seq()),
        MembershipBody::Knot(e) => (BodyTag::Knot, e.id, e.join_seq()),
        MembershipBody::General(e) => (BodyTag::General, e.core.id, e.join_seq()),
        MembershipBody::InPlacePlayer(p) => (
            BodyTag::InPlacePlayer,
            p.entity_id as u32,
            JoinSeq::UNJOINED,
        ),
        MembershipBody::Guest(g) => (BodyTag::Guest, g.entity_id as u32, g.residency.join()),
        MembershipBody::DisplacedPlayer(p) => (
            BodyTag::DisplacedPlayer,
            p.entity_id as u32,
            JoinSeq::UNJOINED,
        ),
        MembershipBody::Hook(h) => (BodyTag::Hook, h.id(), h.join_seq()),
    }
}

#[inline(always)]
fn transaction_removes(sources: &MembershipSources<'_>, dim: Dim, id: u32) -> bool {
    let open = sources.transactions.iter().any(|level| {
        level.dimension == Some(dim)
            && level.lifetimes.removals.iter().any(
                |removal| matches!(removal, Removal::Other(e) | Removal::Kill(e) if e.id() == id),
            )
    });
    open || sources.transactions.committing.iter().any(|commit| {
        commit.dimension == dim && commit.removed.contains(&id) && commit.removing != Some(id)
    })
}

#[inline(always)]
fn target_for_kind(kind: Kind, id: u32) -> Option<Target> {
    if id == 0 {
        return None;
    }
    Some(match kind {
        Kind::Mob => Target::Mob(id),
        Kind::Item => Target::Item(id),
        Kind::Orb => Target::Orb(id),
        Kind::Projectile => Target::Projectile(id),
        Kind::Stand => Target::Stand(id),
        Kind::Frame => Target::Frame(id),
        Kind::Painting => Target::Painting(id),
        Kind::Boat => Target::Boat(id),
        Kind::Cart => Target::Cart(id),
        Kind::Other => Target::Other(id),
        Kind::Fangs => Target::Fangs(id),
        Kind::Crystal => Target::Crystal(id),
        Kind::Dragon => Target::Dragon(id),
        Kind::Tnt => Target::Tnt(id),
        Kind::Falling => Target::Falling(id),
        Kind::Rocket => Target::Rocket(id),
        Kind::Trident => Target::Trident(id),
        Kind::Spawner => Target::Spawner(id),
        Kind::Cloud => Target::Cloud(id),
        Kind::Bolt => Target::Bolt(id),
        Kind::Cushion => Target::Cushion(id),
        Kind::Knot => Target::Knot(id),
        Kind::General => Target::General(id),
        Kind::DragonPart => Target::DragonPart(id),
        Kind::Hook => Target::Hook(id),
        Kind::Player => Target::Player,
    })
}

#[inline(always)]
fn qualifiers_for(
    sources: &MembershipSources<'_>,
    dim: Dim,
    kind: Kind,
    id: u32,
    mob_removed: bool,
) -> MembershipQualifiers {
    let target = target_for_kind(kind, id);
    let level_removal = target.is_some_and(|t| sources.persist.removals.contains(&t));
    let destroying_vehicle =
        target.is_some_and(|t| sources.persist.destroying_vehicles.contains(&t));
    let transaction_removal = id != 0 && transaction_removes(sources, dim, id);
    let provisional_admission = id != 0
        && (sources.native_lifecycle.held_joins.contains(&id)
            || sources.native_lifecycle.admitting_joins.contains(&id)
            || sources.native_lifecycle.membership_admissions.contains(&id));
    MembershipQualifiers {
        mob_removed,
        level_removal,
        destroying_vehicle,
        transaction_removal,
        provisional_admission,
        guest: None,
    }
}

#[derive(Clone, Copy, Default)]
struct RowOverrides {
    mob_removed: bool,
    turn: Option<TurnRoute>,
    save: Option<SaveExpectation>,
    pairing: Option<bool>,
    hooks: Option<bool>,
}

#[inline(always)]
fn expected_ordinary(
    dim: Dim,
    sources: &MembershipSources<'_>,
    kind: Kind,
    id_join: (u32, JoinSeq),
    body_tag: BodyTag,
    overrides: RowOverrides,
) -> ExpectedRow {
    let (id, join) = id_join;
    let qualifiers = qualifiers_for(sources, dim, kind, id, overrides.mob_removed);
    let non_zero = NonZeroU32::new(id);
    let default_hooks = !matches!(
        kind,
        Kind::Fangs | Kind::Spawner | Kind::Cloud | Kind::Bolt | Kind::Knot
    );
    let hooks = overrides.hooks.unwrap_or(default_hooks);
    let turn = overrides.turn.unwrap_or(match kind {
        Kind::Knot => TurnRoute::None,
        Kind::Other => TurnRoute::ListenerOnly,
        _ => TurnRoute::Simulated,
    });
    let save = overrides.save.unwrap_or(match kind {
        Kind::Bolt | Kind::Knot => SaveExpectation::Exact(SaveRoute::None),
        Kind::Projectile | Kind::Cloud | Kind::General => SaveExpectation::ConditionalEncoder,
        _ => SaveExpectation::Exact(SaveRoute::Always),
    });
    let pairing = overrides.pairing.unwrap_or(true);
    let ordered = !qualifiers.mob_removed
        && !qualifiers.level_removal
        && !qualifiers.destroying_vehicle
        && !qualifiers.transaction_removal
        && !qualifiers.provisional_admission;
    let (directory, pairing, join_hook, leave_hook) = if non_zero.is_some() {
        (DirectoryRoute::Ordinary, pairing, hooks, hooks)
    } else {
        (DirectoryRoute::None, false, false, false)
    };
    ExpectedRow {
        address: MembershipAddress {
            location: Location {
                owner: Owner {
                    dimension: dim.key(),
                    kind,
                },
                join,
                source: Source::Ordinary,
            },
            id: non_zero,
            storage: MembershipStorage::Bound,
        },
        state: if non_zero.is_some() {
            MembershipState::Resident
        } else {
            MembershipState::PendingId
        },
        availability: MembershipAvailability::Present,
        directory,
        ordered,
        turn,
        save,
        pairing,
        join_hook,
        leave_hook,
        always_ticking: false,
        freeze_exempt: false,
        qualifiers,
        body: Some((body_tag, id, join)),
    }
}

#[inline(always)]
fn expected_lent(dim: Dim, kind: Kind, id: u32, join: JoinSeq) -> ExpectedRow {
    let non_zero = NonZeroU32::new(id);
    ExpectedRow {
        address: MembershipAddress {
            location: Location {
                owner: Owner {
                    dimension: dim.key(),
                    kind,
                },
                join,
                source: Source::Ordinary,
            },
            id: non_zero,
            storage: MembershipStorage::Bound,
        },
        state: if non_zero.is_some() {
            MembershipState::Loaned
        } else {
            MembershipState::PendingId
        },
        availability: MembershipAvailability::Taken,
        directory: if non_zero.is_some() {
            DirectoryRoute::Ordinary
        } else {
            DirectoryRoute::None
        },
        ordered: true,
        turn: TurnRoute::None,
        save: SaveExpectation::Exact(SaveRoute::None),
        pairing: false,
        join_hook: false,
        leave_hook: false,
        always_ticking: false,
        freeze_exempt: false,
        qualifiers: MembershipQualifiers::default(),
        body: None,
    }
}

#[inline(always)]
fn raw_storage_census(
    game: &ServerGame<'_>,
    dim: Dim,
    extra_lent: &[ExpectedRow],
) -> Vec<ExpectedRow> {
    let sources = sources_for(game, dim).expect("oracle requires loaded level");
    let key = dim.key();
    let mut rows = Vec::new();
    let entities = sources.entities;

    let plain = RowOverrides::default();
    for e in &entities.dropped {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Item,
            (e.core.id, e.join_seq()),
            BodyTag::Item,
            plain,
        ));
    }
    for e in &entities.mobs {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Mob,
            (e.core.id, e.join_seq()),
            BodyTag::Mob,
            RowOverrides {
                mob_removed: e.removed,
                ..plain
            },
        ));
    }
    for e in &entities.projectiles {
        let save = if saved_with_chunk(e) {
            SaveExpectation::ConditionalEncoder
        } else {
            SaveExpectation::Exact(SaveRoute::None)
        };
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Projectile,
            (e.core.id, e.join_seq()),
            BodyTag::Projectile,
            RowOverrides {
                save: Some(save),
                ..plain
            },
        ));
    }
    for e in &entities.orbs {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Orb,
            (e.core.id, e.join_seq()),
            BodyTag::Orb,
            plain,
        ));
    }
    for e in &entities.falling {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Falling,
            (e.core.id, e.join_seq()),
            BodyTag::Falling,
            plain,
        ));
    }
    for e in &entities.paintings {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Painting,
            (e.id, e.join_seq()),
            BodyTag::Painting,
            plain,
        ));
    }
    for e in &entities.item_frames {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Frame,
            (e.id, e.join_seq()),
            BodyTag::Frame,
            plain,
        ));
    }
    for e in &entities.armor_stands {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Stand,
            (e.core.id, e.join_seq()),
            BodyTag::Stand,
            plain,
        ));
    }
    for e in &entities.cushions {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Cushion,
            (e.id, e.join_seq()),
            BodyTag::Cushion,
            plain,
        ));
    }
    for e in &entities.boats {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Boat,
            (e.core.id, e.join_seq()),
            BodyTag::Boat,
            plain,
        ));
    }
    for e in &entities.carts {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Cart,
            (e.core.id, e.join_seq()),
            BodyTag::Cart,
            plain,
        ));
    }
    for e in &entities.bolts {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Bolt,
            (e.id, e.join_seq()),
            BodyTag::Bolt,
            plain,
        ));
    }
    if let Some(d) = entities.dragon.as_ref() {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Dragon,
            (d.id, d.join_seq()),
            BodyTag::Dragon,
            plain,
        ));
        if d.id != 0 {
            for offset in 0..8u8 {
                let part_id = dragon_part_id(d.id, usize::from(offset));
                let mut qualifiers =
                    qualifiers_for(&sources, dim, Kind::DragonPart, part_id, false);
                if sources.persist.removals.contains(&Target::Dragon(d.id)) {
                    qualifiers.level_removal = true;
                }
                rows.push(ExpectedRow {
                    address: MembershipAddress {
                        location: Location {
                            owner: Owner {
                                dimension: key,
                                kind: Kind::DragonPart,
                            },
                            join: d.join_seq(),
                            source: Source::DragonPart(offset),
                        },
                        id: NonZeroU32::new(part_id),
                        storage: MembershipStorage::Bound,
                    },
                    state: MembershipState::Auxiliary,
                    availability: MembershipAvailability::MetadataOnly,
                    directory: DirectoryRoute::Part,
                    ordered: false,
                    turn: TurnRoute::None,
                    save: SaveExpectation::Exact(SaveRoute::None),
                    pairing: false,
                    join_hook: false,
                    leave_hook: false,
                    always_ticking: false,
                    freeze_exempt: false,
                    qualifiers,
                    body: None,
                });
            }
        }
    }
    for e in &entities.crystals {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Crystal,
            (e.id, e.join_seq()),
            BodyTag::Crystal,
            plain,
        ));
    }
    for e in &entities.breath_clouds {
        let save = if e.potion.is_some() {
            SaveExpectation::ConditionalEncoder
        } else {
            SaveExpectation::Exact(SaveRoute::None)
        };
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Cloud,
            (e.id, e.join_seq()),
            BodyTag::Cloud,
            RowOverrides {
                save: Some(save),
                ..plain
            },
        ));
    }
    for e in &entities.tridents {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Trident,
            (e.core.id, e.join_seq()),
            BodyTag::Trident,
            plain,
        ));
    }
    for e in &entities.rockets {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Rocket,
            (e.core.id, e.join_seq()),
            BodyTag::Rocket,
            plain,
        ));
    }
    for e in &entities.ominous_spawners {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Spawner,
            (e.id, e.join_seq()),
            BodyTag::Spawner,
            plain,
        ));
    }
    for e in &entities.tnts {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Tnt,
            (e.core.id, e.join_seq()),
            BodyTag::Tnt,
            plain,
        ));
    }
    for e in &entities.knots {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Knot,
            (e.id, e.join_seq()),
            BodyTag::Knot,
            plain,
        ));
    }
    let catalog = general_type_catalog();
    for e in &entities.general.rows {
        let save = if catalog.save_policy(e.type_slot) == GeneralSavePolicy::NoSave {
            SaveExpectation::Exact(SaveRoute::None)
        } else {
            SaveExpectation::ConditionalEncoder
        };
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::General,
            (e.core.id, e.join_seq()),
            BodyTag::General,
            RowOverrides {
                save: Some(save),
                ..plain
            },
        ));
    }
    for e in &entities.fangs.list {
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Fangs,
            (e.id, e.join_seq()),
            BodyTag::Fangs,
            plain,
        ));
    }
    for e in sources.others.iter() {
        let quarantined = quarantined_kind(&e.kind);
        let turn = if quarantined {
            TurnRoute::None
        } else if matches!(
            e.kind.as_str(),
            "minecraft:leash_knot" | "minecraft:eye_of_ender"
        ) {
            TurnRoute::Simulated
        } else {
            TurnRoute::ListenerOnly
        };
        let save = if e.kind == "minecraft:leash_knot" {
            SaveExpectation::Exact(SaveRoute::None)
        } else {
            SaveExpectation::Exact(SaveRoute::Always)
        };
        let pairing = !quarantined && e.kind != "minecraft:marker";
        let hooks = !quarantined;
        rows.push(expected_ordinary(
            dim,
            &sources,
            Kind::Other,
            (e.id, e.join_seq()),
            BodyTag::Other,
            RowOverrides {
                mob_removed: false,
                turn: Some(turn),
                save: Some(save),
                pairing: Some(pairing),
                hooks: Some(hooks),
            },
        ));
    }

    // Local player actor and displaced stack.
    if let Some(loc) = game.common.resident_entities.local_player.location()
        && loc.owner.dimension == key
        && let Some(identity) = game.common.resident_entities.local_player.identity()
    {
        let id = identity.id.get();
        let (availability, body) = if game.server.lan_acting.is_none() {
            match game.common.player.as_ref() {
                Some(player) if player.entity_id as u32 == id => (
                    MembershipAvailability::Present,
                    Some((BodyTag::InPlacePlayer, id, JoinSeq::UNJOINED)),
                ),
                _ => (MembershipAvailability::Taken, None),
            }
        } else if let Some(displaced) = game
            .server
            .lan_displaced_players
            .0
            .iter()
            .find(|d| d.body.as_ref().is_some_and(|b| b.entity_id as u32 == id))
        {
            (
                MembershipAvailability::Present,
                Some((
                    BodyTag::DisplacedPlayer,
                    displaced.body.as_ref().unwrap().entity_id as u32,
                    JoinSeq::UNJOINED,
                )),
            )
        } else {
            (MembershipAvailability::Taken, None)
        };
        let present = availability == MembershipAvailability::Present;
        rows.push(ExpectedRow {
            address: MembershipAddress {
                location: loc,
                id: Some(identity.id),
                storage: MembershipStorage::Bound,
            },
            state: MembershipState::ActorOwned,
            availability,
            directory: DirectoryRoute::Actor,
            ordered: true,
            turn: if present {
                TurnRoute::Actor
            } else {
                TurnRoute::None
            },
            save: if present {
                SaveExpectation::Exact(SaveRoute::Actor)
            } else {
                SaveExpectation::Exact(SaveRoute::None)
            },
            pairing: false,
            join_hook: false,
            leave_hook: false,
            always_ticking: present,
            freeze_exempt: present,
            qualifiers: MembershipQualifiers::default(),
            body,
        });
    }

    // Guest actors.
    if let Some(host) = game.server.lan.as_ref() {
        for guest in host.hub.guests.iter() {
            if guest.released || guest.respawning {
                continue;
            }
            let Some(loc) = guest.residency.location() else {
                continue;
            };
            if loc.owner.dimension != key {
                continue;
            }
            let Some(identity) = guest.residency.identity() else {
                continue;
            };
            let id = identity.id.get();
            let (availability, body) = if game.server.lan_acting == Some(guest.conn) {
                match game.common.player.as_ref() {
                    Some(player) if player.entity_id as u32 == id => (
                        MembershipAvailability::Present,
                        Some((BodyTag::InPlacePlayer, id, JoinSeq::UNJOINED)),
                    ),
                    _ => (MembershipAvailability::Taken, None),
                }
            } else if game.server.lan_guest_swaps.contains(&guest.conn) {
                match game
                    .server
                    .lan_displaced_players
                    .0
                    .iter()
                    .find(|d| d.body.as_ref().is_some_and(|b| b.entity_id as u32 == id))
                {
                    Some(displaced) => (
                        MembershipAvailability::Present,
                        Some((
                            BodyTag::DisplacedPlayer,
                            displaced.body.as_ref().unwrap().entity_id as u32,
                            JoinSeq::UNJOINED,
                        )),
                    ),
                    None => (MembershipAvailability::Taken, None),
                }
            } else {
                (
                    MembershipAvailability::Present,
                    Some((BodyTag::Guest, id, guest.residency.join())),
                )
            };
            let gm = GuestMembership {
                kind: guest.kind,
                placed: guest.placed,
                held: guest.held,
                respawning: guest.respawning,
                released: guest.released,
            };
            let active_network = availability == MembershipAvailability::Present
                && guest.kind == GuestKind::Network
                && guest.placed
                && !guest.held;
            rows.push(ExpectedRow {
                address: MembershipAddress {
                    location: loc,
                    id: Some(identity.id),
                    storage: MembershipStorage::Bound,
                },
                state: MembershipState::ActorOwned,
                availability,
                directory: DirectoryRoute::Actor,
                ordered: guest.placed && !guest.held,
                turn: if active_network {
                    TurnRoute::Actor
                } else {
                    TurnRoute::None
                },
                save: if active_network {
                    SaveExpectation::Exact(SaveRoute::Actor)
                } else {
                    SaveExpectation::Exact(SaveRoute::None)
                },
                pairing: active_network,
                join_hook: false,
                leave_hook: false,
                always_ticking: active_network,
                freeze_exempt: active_network,
                qualifiers: MembershipQualifiers {
                    guest: Some(gm),
                    ..MembershipQualifiers::default()
                },
                body,
            });
        }
    }

    // Active fishing hook in `common.hook`.
    if let Some(hook) = game.common.hook.as_ref()
        && let Some(loc) = game.common.hook.resident_location()
        && loc.owner.dimension == key
    {
        let non_zero = NonZeroU32::new(hook.id());
        rows.push(ExpectedRow {
            address: MembershipAddress {
                location: loc,
                id: non_zero,
                storage: MembershipStorage::Bound,
            },
            state: MembershipState::ActorOwned,
            availability: MembershipAvailability::Present,
            directory: if non_zero.is_some() {
                DirectoryRoute::Actor
            } else {
                DirectoryRoute::None
            },
            ordered: true,
            turn: TurnRoute::Actor,
            save: SaveExpectation::Exact(SaveRoute::None),
            pairing: non_zero.is_some(),
            join_hook: false,
            leave_hook: false,
            always_ticking: false,
            freeze_exempt: false,
            qualifiers: MembershipQualifiers::default(),
            body: Some((BodyTag::Hook, hook.id(), hook.join_seq())),
        });
    }

    // Guest fishing hooks in `lan.play[conn].hook`.
    if let Some(host) = game.server.lan.as_ref() {
        for (&conn, play) in &host.play {
            if game.server.lan_acting == Some(conn) {
                continue;
            }
            if let Some(hook) = play.hook.as_ref()
                && let Some(loc) = play.hook.resident_location()
                && loc.owner.dimension == key
            {
                let non_zero = NonZeroU32::new(hook.id());
                rows.push(ExpectedRow {
                    address: MembershipAddress {
                        location: loc,
                        id: non_zero,
                        storage: MembershipStorage::Bound,
                    },
                    state: MembershipState::ActorOwned,
                    availability: MembershipAvailability::Present,
                    directory: if non_zero.is_some() {
                        DirectoryRoute::Actor
                    } else {
                        DirectoryRoute::None
                    },
                    ordered: true,
                    turn: TurnRoute::Actor,
                    save: SaveExpectation::Exact(SaveRoute::None),
                    pairing: non_zero.is_some(),
                    join_hook: false,
                    leave_hook: false,
                    always_ticking: false,
                    freeze_exempt: false,
                    qualifiers: MembershipQualifiers::default(),
                    body: Some((BodyTag::Hook, hook.id(), hook.join_seq())),
                });
            }
        }
    }

    // Exceptional owners: refused admission (`persist.off_level`).
    for (&id, off) in &sources.persist.off_level {
        let (kind, join) = match off {
            OffLevel::Mob(m) => (Kind::Mob, m.join_seq()),
            OffLevel::Boat(b) => (Kind::Boat, b.join_seq()),
            OffLevel::Cart(c) => (Kind::Cart, c.join_seq()),
        };
        rows.push(ExpectedRow {
            address: MembershipAddress {
                location: Location {
                    owner: Owner {
                        dimension: key,
                        kind,
                    },
                    join,
                    source: Source::Ordinary,
                },
                id: NonZeroU32::new(id),
                storage: MembershipStorage::Retained(RetainedReason::RefusedAdmission),
            },
            state: MembershipState::Retained(RetainedReason::RefusedAdmission),
            availability: MembershipAvailability::MetadataOnly,
            directory: DirectoryRoute::None,
            ordered: false,
            turn: TurnRoute::None,
            save: SaveExpectation::Exact(SaveRoute::Conditional),
            pairing: false,
            join_hook: false,
            leave_hook: false,
            always_ticking: false,
            freeze_exempt: false,
            qualifiers: MembershipQualifiers::default(),
            body: None,
        });
    }

    // Exceptional owners: removed vehicles (`persist.removed_vehicles`).
    for (&id, removed) in &sources.persist.removed_vehicles {
        let (kind, join) = match removed {
            RemovedVehicle::Boat(b) => (Kind::Boat, b.join_seq()),
            RemovedVehicle::Cart(c) => (Kind::Cart, c.join_seq()),
            RemovedVehicle::Mob { .. } => (Kind::Mob, JoinSeq::UNJOINED),
        };
        rows.push(ExpectedRow {
            address: MembershipAddress {
                location: Location {
                    owner: Owner {
                        dimension: key,
                        kind,
                    },
                    join,
                    source: Source::Ordinary,
                },
                id: NonZeroU32::new(id),
                storage: MembershipStorage::Retained(RetainedReason::RemovedVehicle),
            },
            state: MembershipState::Retained(RetainedReason::RemovedVehicle),
            availability: MembershipAvailability::MetadataOnly,
            directory: DirectoryRoute::None,
            ordered: false,
            turn: TurnRoute::None,
            save: SaveExpectation::Exact(SaveRoute::None),
            pairing: false,
            join_hook: false,
            leave_hook: false,
            always_ticking: false,
            freeze_exempt: false,
            qualifiers: MembershipQualifiers::default(),
            body: None,
        });
    }

    // Exceptional owners: gateway-owned pearl in transit (`end.arrivals`, End only).
    if dim == Dim::End {
        for arrival in &game.common.end.arrivals {
            if let sunrise_gameplay_common::game::end_state::Arriving::Pearl(pearl) =
                &arrival.traveller
            {
                rows.push(ExpectedRow {
                    address: MembershipAddress {
                        location: Location {
                            owner: Owner {
                                dimension: key,
                                kind: Kind::Projectile,
                            },
                            join: pearl.join_seq(),
                            source: Source::Ordinary,
                        },
                        id: NonZeroU32::new(pearl.core.id),
                        storage: MembershipStorage::Transferred,
                    },
                    state: MembershipState::Transferred {
                        destination: Some(Location {
                            owner: Owner {
                                dimension: key,
                                kind: Kind::Projectile,
                            },
                            join: pearl.join_seq(),
                            source: Source::Ordinary,
                        }),
                    },
                    availability: MembershipAvailability::MetadataOnly,
                    directory: DirectoryRoute::None,
                    ordered: false,
                    turn: TurnRoute::None,
                    save: SaveExpectation::Exact(SaveRoute::None),
                    pairing: false,
                    join_hook: false,
                    leave_hook: false,
                    always_ticking: false,
                    freeze_exempt: false,
                    qualifiers: MembershipQualifiers::default(),
                    body: None,
                });
            }
        }
    }

    rows.extend_from_slice(extra_lent);
    rows
}

#[inline(always)]
fn assert_policy_matches(expected: &ExpectedRow, actual: &MembershipPolicy, context: &str) {
    assert_eq!(actual.directory, expected.directory, "{context}: directory");
    assert_eq!(actual.ordered, expected.ordered, "{context}: ordered");
    assert_eq!(actual.turn, expected.turn, "{context}: turn");
    match expected.save {
        SaveExpectation::Exact(want) => assert_eq!(actual.save, want, "{context}: save"),
        SaveExpectation::ConditionalEncoder => assert!(
            actual.save == SaveRoute::Conditional,
            "{context}: expected conditional save, got {:?}",
            actual.save
        ),
    }
    assert_eq!(actual.pairing, expected.pairing, "{context}: pairing");
    assert_eq!(actual.join_hook, expected.join_hook, "{context}: join_hook");
    assert_eq!(
        actual.leave_hook, expected.leave_hook,
        "{context}: leave_hook"
    );
    assert_eq!(
        actual.always_ticking, expected.always_ticking,
        "{context}: always_ticking"
    );
    assert_eq!(
        actual.freeze_exempt, expected.freeze_exempt,
        "{context}: freeze_exempt"
    );
}

#[inline(always)]
fn assert_entry_matches(expected: &ExpectedRow, entry: &WalkEntry, context: &str) {
    assert_eq!(
        entry.member.address(),
        expected.address,
        "{context}: address"
    );
    assert_eq!(
        entry.availability, expected.availability,
        "{context}: availability"
    );
    assert_eq!(entry.member.state, expected.state, "{context}: state");
    assert_eq!(
        entry.member.qualifiers, expected.qualifiers,
        "{context}: qualifiers"
    );
    assert_policy_matches(expected, &entry.member.policy, context);
}

#[inline(always)]
fn assert_oracle_matches(game: &ServerGame<'_>, dim: Dim, expected: &[ExpectedRow], context: &str) {
    let mut scratch = MembershipScratch::default();

    let passive_proj = capture_passive(game, dim);
    let mut visited: HashMap<MembershipAddress, (WalkEntry, (BodyTag, u32, JoinSeq))> =
        HashMap::new();
    let projected = {
        let mut visit = |entry: WalkEntry, body: MembershipBody<'_>| {
            let addr = entry.member.address();
            let known_uuid = match &body {
                MembershipBody::Hook(hook) => Some(hook.uuid),
                MembershipBody::Guest(guest) => {
                    Some(sunrise_sim::lan::playerdata::uuid_ints(guest.uuid))
                }
                MembershipBody::Projectile(projectile) => projectile.uuid,
                MembershipBody::General(row) => Some(row.uuid),
                MembershipBody::Spawner(row) => Some(row.uuid),
                _ => None,
            };
            if let Some(known_uuid) = known_uuid {
                assert_eq!(
                    entry.member.details.known_uuid,
                    Some(known_uuid),
                    "{context}: live identity UUID"
                );
            }
            let ident = body_identity(body);
            assert!(
                visited.insert(addr, (entry, ident)).is_none(),
                "{context}: visitor received duplicate body for {addr:?}"
            );
        };
        project_membership_sources(game, dim, ProjectionMode::Walk, &mut scratch, &mut visit)
            .unwrap_or_else(|err| panic!("{context}: project_membership_sources failed: {err:?}"))
            .to_vec()
    };
    assert_passive_unchanged(game, dim, passive_proj);

    let mut by_addr: HashMap<MembershipAddress, WalkEntry> = HashMap::new();
    for entry in &projected {
        let addr = entry.member.address();
        assert!(
            by_addr.insert(addr, *entry).is_none(),
            "{context}: duplicate projected entry for {addr:?}"
        );
    }

    let expected_map: HashMap<MembershipAddress, ExpectedRow> =
        expected.iter().map(|row| (row.address, *row)).collect();
    assert_eq!(
        expected_map.len(),
        expected.len(),
        "{context}: oracle fixture itself has duplicate addresses"
    );

    assert_eq!(
        visited.len(),
        expected.iter().filter(|row| row.body.is_some()).count(),
        "{context}: unexpected visitor addresses"
    );
    for (addr, want) in &expected_map {
        let got = by_addr
            .get(addr)
            .unwrap_or_else(|| panic!("{context}: missing projected row {addr:?}"));
        assert_entry_matches(want, got, context);
        match want.body {
            Some(want_body) => {
                let (visit_entry, got_body) = visited
                    .get(addr)
                    .unwrap_or_else(|| panic!("{context}: visitor missed present row {addr:?}"));
                assert_eq!(visit_entry, got, "{context}: visitor WalkEntry mismatch");
                assert_eq!(
                    got_body.0, want_body.0,
                    "{context}: visitor MembershipBody variant mismatch for {addr:?}"
                );
                assert_eq!(
                    got_body.1, want_body.1,
                    "{context}: visitor body ID mismatch for {addr:?}"
                );
                if !matches!(
                    want_body.0,
                    BodyTag::InPlacePlayer | BodyTag::DisplacedPlayer
                ) {
                    assert_eq!(
                        got_body.2, want_body.2,
                        "{context}: visitor body join mismatch for {addr:?}"
                    );
                }
            }
            None => {
                assert!(
                    !visited.contains_key(addr),
                    "{context}: visitor received unavailable/metadata-only row {addr:?}"
                );
            }
        }
    }
    for addr in by_addr.keys() {
        assert!(
            expected_map.contains_key(addr),
            "{context}: unexpected extra projected row {addr:?}"
        );
    }

    let physical: Vec<MembershipAddress> = scratch
        .physical_rows()
        .map(|e| e.member.address())
        .collect();
    let mut want_physical: Vec<MembershipAddress> = expected
        .iter()
        .filter(|r| r.availability == MembershipAvailability::Present)
        .map(|r| r.address)
        .collect();
    let mut got_physical = physical;
    want_physical.sort_by_key(|a| (a.location.join, a.id));
    got_physical.sort_by_key(|a| (a.location.join, a.id));
    assert_eq!(
        got_physical, want_physical,
        "{context}: physical_rows mismatch"
    );

    let passive_walk = capture_passive(game, dim);
    let ordered_copy = walk_all(game, dim, &mut scratch)
        .unwrap_or_else(|err| panic!("{context}: walk_all failed: {err:?}"))
        .to_vec();
    assert_passive_unchanged(game, dim, passive_walk);

    // Hold ordered_rows() and view() simultaneously to verify disjoint scratch borrows.
    let ordered_slice = scratch.ordered_rows();
    let view = scratch.view();
    assert_eq!(ordered_slice, ordered_copy.as_slice());
    assert_eq!(view.dimension(), Some(dim.key()));
    assert_eq!(
        view.records().count(),
        expected_map.len(),
        "{context}: point view population"
    );

    let mut want_ordered: Vec<&ExpectedRow> = expected.iter().filter(|r| r.ordered).collect();
    want_ordered.sort_by_key(|r| r.address.location.join);
    assert_eq!(
        ordered_slice.len(),
        want_ordered.len(),
        "{context}: walk_all count mismatch (got {}, want {})",
        ordered_slice.len(),
        want_ordered.len()
    );
    let mut prev_join = JoinSeq::UNJOINED;
    for (got, want) in ordered_slice.iter().zip(want_ordered.iter()) {
        assert_entry_matches(want, got, context);
        let join = got.member.location.join;
        assert!(
            join > prev_join,
            "{context}: walk_all not strictly ascending in join order ({join:?} <= {prev_join:?})"
        );
        prev_join = join;
        if let Some(id) = want.address.id
            && want.address.storage == MembershipStorage::Bound
        {
            assert_eq!(
                view.by_id(id).map(|r| r.address()),
                Some(want.address),
                "{context}: view.by_id mismatch for {id}"
            );
        }
        if want.address.storage == MembershipStorage::Bound
            && want.address.location.join.is_joined()
            && want.address.location.owner.kind != Kind::DragonPart
        {
            assert_eq!(
                view.by_owner_join(want.address.location.owner, want.address.location.join)
                    .map(|r| r.address()),
                Some(want.address),
                "{context}: view.by_owner_join mismatch for {:?}",
                want.address
            );
        }
    }
    for want in expected {
        assert!(
            view.get(want.address).is_some(),
            "{context}: view.get missing {:?}",
            want.address
        );
        if let Source::DragonPart(offset) = want.address.location.source {
            assert_eq!(
                view.by_part(
                    want.address.location.owner,
                    want.address.location.join,
                    offset
                )
                .map(|r| r.address()),
                Some(want.address),
                "{context}: view.by_part mismatch for offset {offset}"
            );
        }
    }
}

#[inline(always)]
fn make_item(id: u32, pos: Vec3) -> ItemEntity {
    ItemEntity {
        size_answer: None,
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        random: LegacyRandom::new(0),
        rotation: [0.0, 0.0],
        core: sunrise_sim::entity_core::EntityCore::new(id, pos, Vec3::ZERO),
        no_gravity: false,
        health: 5,
        fire_ticks: 0,
        synced_fire: false,
        stack: ItemStack::new("minecraft:stone", 1),
        thrower: None,
        target: None,
        previous: pos,
        ground: sunrise_world::ground_support::GroundState::from_ground_flag(true),
        vertical_collision: false,
        age: 0,
        stack_revision: 0,
        lifespan: ItemEntity::LIFETIME,
        pickup_delay: 0,
        bob_offset: 0.0,
        ticks: 0,
        needs_sync: false,
        stuck: Vec3::ZERO,
        was_touching_water: false,
    }
}

#[inline(always)]
fn make_tnt(id: u32, pos: Vec3, fuse: i32) -> PrimedTnt {
    PrimedTnt {
        size_answer: None,
        attachment_lifetime: Default::default(),
        rotation: [0.0; 2],
        core: sunrise_sim::entity_core::EntityCore::new(id, pos, Vec3::ZERO),
        no_gravity: false,
        previous: pos,
        fuse,
        ticks: 0,
        ground: Default::default(),
        fall_distance: 0.0,
        stuck: Vec3::ZERO,
        in_water: false,
        owner: None,
        guest: None,
        power: 4.0,
        used_portal: false,
        block_state: None,
    }
}

#[inline(always)]
fn make_falling(game: &ServerGame<'_>, id: u32, pos: Vec3) -> FallingBlock {
    FallingBlock {
        size_answer: None,
        attachment_lifetime: Default::default(),
        rotation: [0.0; 2],
        core: sunrise_sim::entity_core::EntityCore::new(id, pos, Vec3::ZERO),
        state: game.common.world.air,
        blocks_building: false,
        start_pos: Default::default(),
        previous: pos,
        age: 0,
        no_gravity: false,
        portal: Default::default(),
        drop_item: false,
        fall_distance: 0.0,
        ground: Default::default(),
        fire_ticks: 0,
        sync_velocity: false,
        stuck: Vec3::ZERO,
        damage: Default::default(),
        saved: None,
    }
}

#[inline(always)]
fn make_painting(id: u32, pos: [i32; 3]) -> Painting {
    Painting {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id,
        pos,
        facing: 2,
        variant: Some(std::sync::Arc::from("minecraft:kebab")),
        asset: None,
        width: 1,
        height: 1,
        check_interval: 0,
        ticks: 0,
    }
}

#[inline(always)]
fn make_frame(id: u32, pos: [i32; 3]) -> ItemFrame {
    ItemFrame {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id,
        pos,
        facing: 2,
        glow: false,
        item: None,
        rotation: 0,
        drop_chance: 1.0,
        fixed: false,
        invisible: false,
        check_interval: 0,
        ticks: 0,
        custom_name: None,
        random: LegacyRandom::new(0),
    }
}

#[inline(always)]
fn make_cushion(id: u32, pos: Vec3) -> Cushion {
    Cushion {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id,
        position: pos,
        pos: [
            pos.x.floor() as i32,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        ],
        yaw: 0.0,
        color: 0,
        check_interval: 0,
        custom_name: None,
    }
}

#[inline(always)]
fn make_dragon_breath(id: u32, at: [f64; 3]) -> Breath {
    Breath {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id,
        at,
        motion: [0.0; 3],
        fall_distance: 0.0,
        fire_ticks: 0,
        first_tick: true,
        radius: 3.0,
        age: 0,
        duration: 40,
        from_dragon: true,
        victims: Vec::new(),
        potion: None,
    }
}

#[inline(always)]
fn make_pig(game: &ServerGame<'_>, id: u32, pos: Vec3) -> Mob {
    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    Mob::new(id, kind, pos, 0.0)
}

#[inline(always)]
fn make_sheep(game: &ServerGame<'_>, id: u32, pos: Vec3) -> Mob {
    let kind = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
    Mob::new(id, kind, pos, 0.0)
}

#[inline(always)]
fn parse_tag(snbt: &str) -> Tag {
    parse_snbt(snbt).unwrap().0
}

#[inline(always)]
fn start_test_lan_host(game: &mut ServerGame<'_>) {
    game.lan_host(
        LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            ..NetConfig::lan(0, String::new(), 2)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: game.dim.id().to_owned(),
            allow_flight: true,
            seed: 0,
            max_players: 8,
            integrated: true,
            levels: game.server.level_shapes.clone(),
            level_seeds: game.server.levels.0.runtime.seeds(),
        },
    )
    .unwrap();
}

#[inline(always)]
fn make_network_guest(conn: u32, entity_id: u32, uuid: u128, name: &str, at: [f64; 3]) -> Guest {
    let (tx, _rx) = std::sync::mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn,
            uuid,
            name: name.to_owned(),
            properties: Vec::new(),
            info: ClientInformation::new(8),
            brand: String::new(),
            sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        entity_id as i32,
        at,
        10,
    );
    guest.placed = true;
    guest
}

struct DeclareGeneralTypes;

#[mod_api::__subscriptions]
impl Hooks for DeclareGeneralTypes {
    #[inline(always)]
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for (path, save_policy) in [
            ("saved", GeneralSavePolicy::Save),
            ("nosave", GeneralSavePolicy::NoSave),
        ] {
            r.declare_general_entity(
                path,
                GeneralEntityCategory::Misc,
                0.8,
                1.9,
                Some([1.0, 1.25, 0.0]),
                save_policy,
                true,
                false,
                false,
                None,
                8,
                3,
                1,
                &[],
            )
            .unwrap();
        }
    }
}

#[inline(always)]
fn with_declared_general_types(
    extra_mod: Option<ModEntry>,
    test: impl FnOnce(&mut ServerGame<'_>),
) {
    mod_platform::__private::initialize().expect("mod API runtime required");
    let _phase = mod_platform::__private::RegistrationGuard::open();
    let mut mods = vec![ModEntry::new("walkoracle", Box::new(DeclareGeneralTypes))];
    mods.extend(extra_mod);
    mod_platform::testing::with_mods(mods.into(), || {
        with_resident_game(test);
    });
}

#[inline(always)]
fn push_general_row(game: &mut ServerGame<'_>, type_key: &str, uuid: [i32; 4]) -> u32 {
    let slot = general_type_catalog()
        .slot(type_key)
        .expect("declared general type slot");
    let tag = Tag::compound([("id", Tag::String(type_key.into()))]);
    game.insert_general_row(
        slot,
        GeneralEntityRecord {
            position: [0.5, 64.0, 0.5],
            velocity: [0.0; 3],
            rotation: [0.0; 2],
            uuid,
            owner: None,
            custom_name: None,
            custom_name_visible: false,
            base: Default::default(),
            on_ground: false,
            fall_distance: 0.0,
            envelope: GeneralTypeEnvelope {
                type_key: type_key.to_owned(),
                payload_version: 0,
                payload_bytes: Vec::new(),
            },
            passengers: Vec::new(),
        },
        &tag,
        None,
        None,
    )
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn all_bound_families_and_actors_match_raw_storage_oracle() {
    with_declared_general_types(None, |game| {
        let mut scratch = MembershipScratch::default();
        assert_eq!(
            walk_all(game, Dim::Nether, &mut scratch),
            Err(WalkError::AbsentDimension(Dim::Nether))
        );
        assert!(
            walk_all(game, Dim::Overworld, &mut scratch)
                .unwrap()
                .is_empty()
        );

        let pos = Vec3::new(1.5, 64.0, 1.5);
        game.common.player = Some(PlayerMotion::new(game.common.motion, pos));
        bind_local_player(game, 1, 0x101);

        let local_hook_id = game.take_entity_id();
        game.install_fishing_hook(Hook::remote(local_hook_id, pos, [10, 11, 12, 13]));

        let item_id = game.take_entity_id();
        game.common.entities.dropped.push(make_item(item_id, pos));
        let mob_id = game.take_entity_id();
        game.common.entities.mobs.push(make_pig(game, mob_id, pos));
        let mut proj = Projectile::new(ProjectileKind::Snowball, pos, None);
        proj.core.id = game.take_entity_id();
        game.common.entities.projectiles.push(proj);
        let orb_id = game.take_entity_id();
        game.common
            .entities
            .orbs
            .push(ExperienceOrb::new(orb_id, pos, Vec3::ZERO, 3));
        let fall_id = game.take_entity_id();
        game.common
            .entities
            .falling
            .push(make_falling(game, fall_id, pos));
        let paint_id = game.take_entity_id();
        game.common
            .entities
            .paintings
            .push(make_painting(paint_id, [1, 64, 1]));
        let frame_id = game.take_entity_id();
        game.common
            .entities
            .item_frames
            .push(make_frame(frame_id, [2, 64, 1]));
        let stand_id = game.take_entity_id();
        game.common
            .entities
            .armor_stands
            .push(ArmorStand::new(stand_id, pos, 0.0));
        let cushion_id = game.take_entity_id();
        game.common
            .entities
            .cushions
            .push(make_cushion(cushion_id, pos));
        let boat_id = game.take_entity_id();
        game.common
            .entities
            .boats
            .push(Boat::new(boat_id, Arc::from("oak"), pos, 0.0));
        let cart_id = game.take_entity_id();
        game.common
            .entities
            .carts
            .push(Minecart::new(cart_id, CartKind::Chest, pos));
        game.spawn_bolt([1.5, 64.0, 1.5], true);
        let dragon_id = game.take_entity_id();
        game.server.next_entity += 8;
        let mut dragon = Dragon::new(pos, 0.0, 1);
        dragon.id = dragon_id;
        game.replace_resident_dragon(dragon);
        let crystal_id = game.take_entity_id();
        game.common
            .entities
            .crystals
            .push(Crystal::new(crystal_id, pos, false, 0));
        let cloud_id = game.take_entity_id();
        game.common
            .entities
            .breath_clouds
            .push(make_dragon_breath(cloud_id, [1.5, 64.0, 1.5]));
        let trident_id = game.take_entity_id();
        game.common
            .entities
            .tridents
            .push(ThrownTrident::remote(trident_id, pos, 0.0, 0.0));
        let rocket_id = game.take_entity_id();
        game.common
            .entities
            .rockets
            .push(Rocket::remote(rocket_id, pos, Vec3::ZERO));
        game.add_ominous_item_spawner(ItemStack::new("minecraft:stone", 1), [1.5, 64.0, 1.5], 60);
        let tnt_id = game.take_entity_id();
        game.common.entities.tnts.push(make_tnt(tnt_id, pos, 80));
        let _knot_id = game.tie_knot([3, 64, 3]);
        let _general_id = push_general_row(game, "walkoracle:saved", [20, 21, 22, 23]);
        game.add_fangs([1.5, 64.0, 1.5], 0.0, 5, mob_id);
        game.load_other(
            parse_tag("{Pos:[1.5d,64.0d,1.5d]}"),
            "minecraft:text_display",
        )
        .unwrap();

        // Add network guest, guest hook, and placed fake guest.
        start_test_lan_host(game);
        let net_guest_id = game.take_entity_id();
        let fake_guest_id = game.take_entity_id();
        let guest_hook_id = game.take_entity_id();
        let fake_motion = PlayerMotion::new(game.common.motion, pos);
        {
            let host = game.server.lan.as_mut().unwrap();
            host.hub.guests.push(make_network_guest(
                7,
                net_guest_id,
                0x202,
                "guest_net",
                [2.5, 64.0, 2.5],
            ));
            host.hub.guests.push(Guest::connectionless(
                8,
                0x303,
                "guest_fake".to_owned(),
                fake_guest_id as i32,
                [3.5, 64.0, 3.5],
                fake_motion,
            ));
            let mut play = GuestPlay::default();
            let mut hook = Hook::remote(guest_hook_id, pos, [30, 31, 32, 33]);
            hook.caster = Some(7);
            play.hook.replace(hook);
            host.play.insert(7, play);
        }
        game.reset_entity_residency();
        {
            let host = game.server.lan.as_mut().unwrap();
            let guest_join = host.hub.guests[host.hub.guests.connection_index(7).unwrap()]
                .residency
                .join();
            host.play
                .get_mut(&7)
                .unwrap()
                .hook
                .as_mut()
                .unwrap()
                .caster_generation = guest_join;
        }

        // Unbound vectors stay outside membership and consume no JoinSeq.
        let join_before_vectors = JoinSeq::thread_allocations();
        game.common.potions.thrown.push(ThrownPotion {
            id: 0,
            stack: ItemStack::new("minecraft:splash_potion", 1),
            previous: pos,
            position: pos,
            velocity: Vec3::ZERO,
            age: 0,
            owner: None,
            thrower: None,
            guest: None,
            left_owner: false,
            last_deflected_by: None,
            random: LegacyRandom::new(0),
        });
        game.common
            .end
            .add_remote_eye(0, [1.5, 64.0, 1.5], [0.0; 3]);
        assert_eq!(JoinSeq::thread_allocations(), join_before_vectors);

        let expected = raw_storage_census(game, Dim::Overworld, &[]);
        // 23 level families + 8 dragon parts + local player + local hook + 2 guests + guest hook = 36 rows.
        assert_eq!(expected.len(), 36);
        assert_oracle_matches(game, Dim::Overworld, &expected, "all_bound_families");

        let next_id_before_assignment = game.server.next_entity;
        game.lan_assign_ids();
        assert_eq!(JoinSeq::thread_allocations(), join_before_vectors);
        assert_eq!(game.server.next_entity - next_id_before_assignment, 2);
        assert_ne!(game.common.potions.thrown[0].id, 0);
        assert_ne!(game.common.end.eyes[0].id, 0);

        // Contended table borrow must report TableBusy without panicking.
        let _busy = game.common.resident_entities.table.borrow_mut();
        assert_eq!(
            walk_all(game, Dim::Overworld, &mut scratch),
            Err(WalkError::TableBusy)
        );
    });
}

#[inline(always)]
fn legacy_kind(game: &ServerGame<'_>, handle: EntityHandle) -> (Kind, u32) {
    match handle {
        EntityHandle::Mob(i) => (Kind::Mob, game.common.entities.mobs[i].core.id),
        EntityHandle::Item(i) => (Kind::Item, game.common.entities.dropped[i].core.id),
        EntityHandle::Boat(i) => (Kind::Boat, game.common.entities.boats[i].core.id),
        EntityHandle::Cart(i) => (Kind::Cart, game.common.entities.carts[i].core.id),
        EntityHandle::ArmorStand(i) => (Kind::Stand, game.common.entities.armor_stands[i].core.id),
        EntityHandle::Tnt(i) => (Kind::Tnt, game.common.entities.tnts[i].core.id),
        EntityHandle::Falling(i) => (Kind::Falling, game.common.entities.falling[i].core.id),
        EntityHandle::Orb(i) => (Kind::Orb, game.common.entities.orbs[i].core.id),
        EntityHandle::Projectile(i) => (
            Kind::Projectile,
            game.common.entities.projectiles[i].core.id,
        ),
        EntityHandle::Rocket(i) => (Kind::Rocket, game.common.entities.rockets[i].core.id),
        EntityHandle::Trident(i) => (Kind::Trident, game.common.entities.tridents[i].core.id),
        EntityHandle::General(i) => (Kind::General, game.common.entities.general.rows[i].core.id),
    }
}

#[inline(always)]
fn is_twelve(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Mob
            | Kind::Item
            | Kind::Boat
            | Kind::Cart
            | Kind::Stand
            | Kind::Tnt
            | Kind::Falling
            | Kind::Orb
            | Kind::Projectile
            | Kind::Rocket
            | Kind::Trident
            | Kind::General
    )
}

#[inline(always)]
fn assert_recorded_legacy_order(game: &ServerGame<'_>, expected: &[ExpectedRow]) {
    let mut legacy = Vec::new();
    let status = entity_lists_of!(&game.common).walk_in_join_order(|handle, join| {
        let (kind, id) = legacy_kind(game, handle);
        let id = NonZeroU32::new(id);
        if expected.iter().any(|row| {
            row.ordered
                && row.address.location.owner.kind == kind
                && row.address.location.join == join
                && row.address.id == id
        }) {
            legacy.push((kind, id, join));
        }
    });
    let mut scratch = MembershipScratch::default();
    let ordered: Vec<_> = walk_all(game, game.common.dim, &mut scratch)
        .unwrap()
        .iter()
        .filter(|row| is_twelve(row.member.location.owner.kind))
        .map(|row| {
            (
                row.member.location.owner.kind,
                row.member.id,
                row.member.location.join,
            )
        })
        .collect();
    match status {
        Ok(()) => assert_eq!(legacy, ordered),
        Err(JoinOrderError::OutOfOrder(_)) => {
            let mut ordered = ordered.iter();
            for prior in &legacy {
                assert!(
                    ordered.any(|current| current == prior),
                    "legacy successful prefix diverged"
                );
            }
        }
        Err(error) => panic!("numbered tick fixture has invalid legacy rows: {error:?}"),
    }
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn twelve_family_restriction_matches_legacy_join_order_walk_and_survives_spawns_first_restore() {
    with_declared_general_types(None, |game| {
        let pos = Vec3::new(0.5, 64.0, 0.5);
        let id = |game: &mut ServerGame<'_>| game.take_entity_id();

        let i_id = id(game);
        game.common.entities.dropped.push(make_item(i_id, pos));
        let m1_id = id(game);
        game.common.entities.mobs.push(make_pig(game, m1_id, pos));
        let p_off = id(game);
        game.common
            .entities
            .paintings
            .push(make_painting(p_off, [0, 64, 0]));
        let b_id = id(game);
        game.common
            .entities
            .boats
            .push(Boat::new(b_id, Arc::from("oak"), pos, 0.0));
        let c_id = id(game);
        game.common
            .entities
            .carts
            .push(Minecart::new(c_id, CartKind::Rideable, pos));
        let s_id = id(game);
        game.common
            .entities
            .armor_stands
            .push(ArmorStand::new(s_id, pos, 0.0));
        let t_id = id(game);
        game.common.entities.tnts.push(make_tnt(t_id, pos, 80));
        let f_id = id(game);
        game.common
            .entities
            .falling
            .push(make_falling(game, f_id, pos));
        let o_id = id(game);
        game.common
            .entities
            .orbs
            .push(ExperienceOrb::new(o_id, pos, Vec3::ZERO, 5));
        let mut proj = Projectile::new(ProjectileKind::Snowball, pos, None);
        proj.core.id = id(game);
        game.common.entities.projectiles.push(proj);
        let r_id = id(game);
        game.common
            .entities
            .rockets
            .push(Rocket::remote(r_id, pos, Vec3::ZERO));
        let tr_id = id(game);
        game.common
            .entities
            .tridents
            .push(ThrownTrident::remote(tr_id, pos, 0.0, 0.0));
        let _g_id = push_general_row(game, "walkoracle:saved", [40, 41, 42, 43]);
        let crystal_id = id(game);
        game.common
            .entities
            .crystals
            .push(Crystal::new(crystal_id, pos, false, 0));

        let mut legacy = Vec::new();
        entity_lists_of!(&game.common)
            .walk_in_join_order(|handle, join| {
                let (kind, eid) = legacy_kind(game, handle);
                legacy.push((kind, NonZeroU32::new(eid), join));
            })
            .expect("initial twelve families are strictly join-ordered");
        assert_eq!(legacy.len(), 12);

        let mut scratch = MembershipScratch::default();
        let restricted: Vec<_> = walk_all(game, Dim::Overworld, &mut scratch)
            .unwrap()
            .iter()
            .filter(|entry| is_twelve(entry.member.location.owner.kind))
            .map(|entry| {
                (
                    entry.member.location.owner.kind,
                    entry.member.id,
                    entry.member.location.join,
                )
            })
            .collect();
        assert_eq!(restricted, legacy);

        // Reorder `mobs` physically via SpawnsFirst restore: newer mob sits at index 0.
        let taken = game.common.entities.mobs.lift();
        let m2_id = id(game);
        game.common.entities.mobs.push(make_sheep(game, m2_id, pos));
        game.common
            .entities
            .mobs
            .restore(taken, RestoreOrder::SpawnsFirst);
        assert!(game.common.entities.mobs[0].core.join > game.common.entities.mobs[1].core.join);

        let mut prefix = Vec::new();
        let err = entity_lists_of!(&game.common).walk_in_join_order(|handle, join| {
            let (kind, eid) = legacy_kind(game, handle);
            prefix.push((kind, NonZeroU32::new(eid), join));
        });
        assert!(
            matches!(err, Err(JoinOrderError::OutOfOrder(EntityHandle::Mob(1)))),
            "expected OutOfOrder on restored mob, got {err:?}"
        );
        let mut expected_prefix: Vec<_> = legacy
            .into_iter()
            .filter(|tuple| tuple.0 != Kind::Mob)
            .collect();
        expected_prefix.push((
            Kind::Mob,
            NonZeroU32::new(m2_id),
            game.common.entities.mobs[0].join_seq(),
        ));
        assert_eq!(prefix, expected_prefix);

        let expected = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected,
            "after_spawns_first_restore",
        );
        let mob_ids_in_walk: Vec<u32> = walk_all(game, Dim::Overworld, &mut scratch)
            .unwrap()
            .iter()
            .filter(|e| e.member.location.owner.kind == Kind::Mob)
            .map(|e| e.member.id.unwrap().get())
            .collect();
        assert_eq!(
            mob_ids_in_walk,
            [m1_id, m2_id],
            "walk_all must follow JoinSeq order, not SpawnsFirst Vec order"
        );
    });
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn pending_zero_id_row_stays_ordered_and_promotes_without_duplication() {
    with_resident_game(|game| {
        let pos = Vec3::new(0.5, 64.0, 0.5);
        let anchor_before = game.take_entity_id();
        game.common
            .entities
            .mobs
            .push(make_pig(game, anchor_before, pos));

        game.common.entities.tnts.push(make_tnt(0, pos, 80));
        game.common
            .entities
            .falling
            .push(make_falling(game, 0, pos));
        game.common
            .entities
            .projectiles
            .push(Projectile::new(ProjectileKind::Snowball, pos, None));
        game.common
            .entities
            .tridents
            .push(ThrownTrident::remote(0, pos, 0.0, 0.0));
        game.common
            .entities
            .rockets
            .push(Rocket::remote(0, pos, Vec3::ZERO));
        game.common
            .entities
            .crystals
            .push(Crystal::new(0, pos, false, 0));
        game.common
            .entities
            .bolts
            .push(Bolt::new(0, [0.5, 64.0, 0.5], true).0);
        game.common
            .add_remote_ominous_item_spawner(0, [0.5, 64.0, 0.5]);
        game.common
            .entities
            .breath_clouds
            .push(make_dragon_breath(0, [0.5, 64.0, 0.5]));

        let anchor_after = game.take_entity_id();
        game.common
            .entities
            .boats
            .push(Boat::new(anchor_after, Arc::from("oak"), pos, 0.0));

        assert!(!capture_passive(game, Dim::Overworld).journal_ops.is_empty());
        let expected_before = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(game, Dim::Overworld, &expected_before, "pending_zero_ids");

        // Extract a zero-ID projectile: it stays PendingId with Taken availability.
        let proj_join = game.common.entities.projectiles[0].join_seq();
        let _lease = game.common.entities.projectiles.extraction_lease();
        let taken_proj = game.common.entities.projectiles.extract(proj_join).unwrap();
        let lent_pending = expected_lent(Dim::Overworld, Kind::Projectile, 0, proj_join);
        let expected_lent_proj = raw_storage_census(game, Dim::Overworld, &[lent_pending]);
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected_lent_proj,
            "pending_zero_id_extracted",
        );
        game.common.entities.projectiles.put_back(0, taken_proj);
        drop(_lease);

        let joins_before: Vec<JoinSeq> = raw_storage_census(game, Dim::Overworld, &[])
            .into_iter()
            .filter(|r| r.ordered)
            .map(|r| r.address.location.join)
            .collect();

        let allocations_before_assignment = JoinSeq::thread_allocations();
        let next_id_before_assignment = game.server.next_entity;
        game.lan_assign_ids();
        assert_eq!(JoinSeq::thread_allocations(), allocations_before_assignment);
        assert_eq!(game.server.next_entity - next_id_before_assignment, 9);

        let expected_after = raw_storage_census(game, Dim::Overworld, &[]);
        assert!(
            expected_after.iter().all(|r| r.address.id.is_some()),
            "every pending row should now have a live ID"
        );
        assert_oracle_matches(game, Dim::Overworld, &expected_after, "promoted_zero_ids");

        let mut scratch = MembershipScratch::default();
        let ordered = walk_all(game, Dim::Overworld, &mut scratch).unwrap();
        let joins_after: Vec<JoinSeq> = ordered.iter().map(|e| e.member.location.join).collect();
        let mut sorted_before = joins_before;
        sorted_before.sort();
        assert_eq!(
            joins_after, sorted_before,
            "ID promotion must preserve exact join order without duplication"
        );
        assert!(
            scratch.view().records().all(|r| r.id.is_some()),
            "no stale PendingId record may remain after promotion"
        );
    });
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn lent_mob_and_nested_lift_report_taken_not_resident_and_preserve_spawn_availability() {
    with_resident_game(|game| {
        let pos = Vec3::new(0.5, 64.0, 0.5);
        let m1_id = game.take_entity_id();
        let m2_id = game.take_entity_id();
        let b_id = game.take_entity_id();
        game.common.entities.mobs.push(make_pig(game, m1_id, pos));
        game.common
            .entities
            .boats
            .push(Boat::new(b_id, Arc::from("oak"), pos, 0.0));
        game.common.entities.mobs.push(make_sheep(game, m2_id, pos));
        let m1_join = game.common.entities.mobs[0].join_seq();
        let m2_join = game.common.entities.mobs[1].join_seq();

        // Single extraction: m1 is Taken/Loaned at its original ordinal before boat and m2.
        {
            let _lease = game.common.entities.mobs.extraction_lease();
            let lent_m1 = game.common.entities.mobs.extract(m1_join).unwrap();
            let lent_row = expected_lent(Dim::Overworld, Kind::Mob, m1_id, m1_join);
            let expected = raw_storage_census(game, Dim::Overworld, &[lent_row]);
            assert_oracle_matches(game, Dim::Overworld, &expected, "single_extracted_mob");
            game.common.entities.mobs.put_back(0, lent_m1);
        }
        let restored = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(game, Dim::Overworld, &restored, "after_put_back");

        // Whole-list lift + nested spawn inside lifted owner.
        let mut lifted = game.common.entities.mobs.lift();
        let m3_id = game.take_entity_id();
        game.common.entities.mobs.push(make_pig(game, m3_id, pos));
        // Remove m2 from the lifted buffer; its membership is retired while m1 stays Loaned.
        let m2_idx = lifted.locate(m2_join).unwrap();
        let _removed_m2 = lifted.remove(m2_idx);
        let expected_lifted = raw_storage_census(
            game,
            Dim::Overworld,
            &[expected_lent(Dim::Overworld, Kind::Mob, m1_id, m1_join)],
        );
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected_lifted,
            "lifted_list_with_nested_spawn",
        );

        game.common
            .entities
            .mobs
            .restore(lifted, RestoreOrder::SurvivorsFirst);
        let final_expected = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(game, Dim::Overworld, &final_expected, "after_lift_restore");
    });
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn policy_routes_match_production_predicates_across_subtypes_and_states() {
    with_declared_general_types(None, |game| {
        let pos = Vec3::new(0.5, 64.0, 0.5);

        // OtherEntity subtypes: ordinary display, marker, explicit knot, summoned eye, quarantined.
        game.load_other(
            parse_tag("{Pos:[0.5d,64.0d,0.5d]}"),
            "minecraft:text_display",
        )
        .unwrap();
        game.load_other(parse_tag("{Pos:[0.5d,64.0d,0.5d]}"), "minecraft:marker")
            .unwrap();
        game.load_other(parse_tag("{Pos:[0.5d,64.0d,0.5d]}"), "minecraft:leash_knot")
            .unwrap();
        game.load_other(
            parse_tag("{Pos:[0.5d,64.0d,0.5d]}"),
            "minecraft:eye_of_ender",
        )
        .unwrap();
        game.load_other(parse_tag("{Pos:[0.5d,64.0d,0.5d]}"), "missingmod:widget")
            .unwrap();

        // Breath subtypes: dragon breath (no potion -> no save) vs potion cloud (saves).
        let db_id = game.take_entity_id();
        game.common
            .entities
            .breath_clouds
            .push(make_dragon_breath(db_id, [0.5, 64.0, 0.5]));
        game.load_potion_cloud(&parse_tag(
            r#"{Pos:[0.5d,64.0d,0.5d],Radius:3.0f,Duration:40,potion_contents:{potion:"minecraft:healing"}}"#,
        ))
        .unwrap();

        // Projectile subtypes: saved snowball vs unsaved trident projectile and arrow without state.
        let mut saved_proj = Projectile::new(ProjectileKind::Snowball, pos, None);
        saved_proj.core.id = game.take_entity_id();
        assert!(saved_with_chunk(&saved_proj));
        game.common.entities.projectiles.push(saved_proj);

        let mut unsaved_proj = Projectile::new(ProjectileKind::Trident, pos, None);
        unsaved_proj.core.id = game.take_entity_id();
        assert!(!saved_with_chunk(&unsaved_proj));
        game.common.entities.projectiles.push(unsaved_proj);

        // GeneralRow subtypes: Save vs NoSave.
        let _saved_gen = push_general_row(game, "walkoracle:saved", [50, 51, 52, 53]);
        let _nosave_gen = push_general_row(game, "walkoracle:nosave", [54, 55, 56, 57]);

        // Natural knot, bolt, fangs, ominous spawner.
        let _nat_knot = game.tie_knot([4, 64, 4]);
        game.spawn_bolt([0.5, 64.0, 0.5], true);
        game.add_fangs([0.5, 64.0, 0.5], 0.0, 0, 0);
        game.add_ominous_item_spawner(ItemStack::new("minecraft:stone", 1), [0.5, 64.0, 0.5], 60);

        // Independent negative visibility qualifiers: mob_removed, level_removal, destroying_vehicle, held_joins.
        let removed_mob_id = game.take_entity_id();
        let mut removed_mob = make_pig(game, removed_mob_id, pos);
        removed_mob.removed = true;
        game.common.entities.mobs.push(removed_mob);

        let removed_boat_id = game.take_entity_id();
        game.common
            .entities
            .boats
            .push(Boat::new(removed_boat_id, Arc::from("oak"), pos, 0.0));
        game.common
            .persist
            .removals
            .push(Target::Boat(removed_boat_id));

        let destroying_cart_id = game.take_entity_id();
        game.common
            .entities
            .carts
            .push(Minecart::new(destroying_cart_id, CartKind::Rideable, pos));
        game.common
            .persist
            .destroying_vehicles
            .insert(Target::Cart(destroying_cart_id));

        let provisional_stand_id = game.take_entity_id();
        game.common
            .entities
            .armor_stands
            .push(ArmorStand::new(provisional_stand_id, pos, 0.0));
        game.common
            .native_lifecycle
            .held_joins
            .push(provisional_stand_id);

        // Local player + all guest states: placed network, placed fake, unplaced, held, respawning, released.
        game.common.player = Some(PlayerMotion::new(game.common.motion, pos));
        let local_id = game.take_entity_id();
        bind_local_player(game, local_id, 0xA01);
        start_test_lan_host(game);
        let g_placed_id = game.take_entity_id();
        let g_fake_id = game.take_entity_id();
        let g_unplaced_id = game.take_entity_id();
        let g_held_id = game.take_entity_id();
        let g_respawn_id = game.take_entity_id();
        let g_released_id = game.take_entity_id();
        let fake_motion = PlayerMotion::new(game.common.motion, pos);
        {
            let host = game.server.lan.as_mut().unwrap();
            host.hub.guests.push(make_network_guest(
                10,
                g_placed_id,
                0xB01,
                "placed",
                [1.0, 64.0, 1.0],
            ));
            host.hub.guests.push(Guest::connectionless(
                11,
                0xB02,
                "fake".to_owned(),
                g_fake_id as i32,
                [2.0, 64.0, 2.0],
                fake_motion,
            ));
            let mut unplaced =
                make_network_guest(12, g_unplaced_id, 0xB03, "unplaced", [3.0, 64.0, 3.0]);
            unplaced.placed = false;
            host.hub.guests.push(unplaced);

            let mut held = make_network_guest(13, g_held_id, 0xB04, "held", [4.0, 64.0, 4.0]);
            held.held = true;
            host.hub.guests.push(held);

            let mut respawning =
                make_network_guest(14, g_respawn_id, 0xB05, "respawning", [5.0, 64.0, 5.0]);
            respawning.placed = false;
            respawning.respawning = true;
            host.hub.guests.push(respawning);

            let mut released =
                make_network_guest(15, g_released_id, 0xB06, "released", [6.0, 64.0, 6.0]);
            released.placed = false;
            released.released = true;
            host.hub.guests.push(released);
            host.play.insert(10, GuestPlay::default());
        }
        game.reset_entity_residency();

        let guest_list = &game.server.lan.as_ref().unwrap().hub.guests;
        assert_eq!(
            guest_list[guest_list.connection_index(10).unwrap()]
                .residency
                .location()
                .unwrap()
                .source,
            Source::Guest(10)
        );
        let expected = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected,
            "policy_subtypes_and_states",
        );

        let idle_guest = &game.server.lan.as_ref().unwrap().hub.guests;
        assert!(
            idle_guest[idle_guest.connection_index(10).unwrap()]
                .motion
                .is_none()
        );

        // Probe inside a guest swap: local player becomes DisplacedPlayer, guest becomes InPlacePlayer, no alias duplication.
        game.with_guest_swap(10, Dim::Overworld, |game| {
            let expected_swapped = raw_storage_census(game, Dim::Overworld, &[]);
            assert_oracle_matches(game, Dim::Overworld, &expected_swapped, "inside_guest_swap");
            let frame = &mut game.server.lan_displaced_players.0[0];
            let original_dim = std::mem::replace(&mut frame.dimension, Dim::Nether);
            let mut scratch = MembershipScratch::default();
            assert!(matches!(
                walk_all(game, Dim::Overworld, &mut scratch),
                Err(WalkError::Source { error: sunrise_sim::join_seq::residency::table::MembershipSourceError::Mismatch { .. }, .. })
            ));
            game.server.lan_displaced_players.0[0].dimension = original_dim;
        })
        .unwrap();

        let expected_after_swap = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected_after_swap,
            "after_guest_swap",
        );
    });
    with_resident_game(|game| {
        let pos = Vec3::new(0.5, 64.0, 0.5);
        game.common.player = Some(PlayerMotion::new(game.common.motion, pos));
        let local_id = game.take_entity_id();
        bind_local_player(game, local_id, 0xC01);
        let local_hook = game.take_entity_id();
        game.install_fishing_hook(Hook::remote(local_hook, pos, [1, 2, 3, 4]));
        start_test_lan_host(game);
        let guest_a = game.take_entity_id();
        let guest_b = game.take_entity_id();
        let host = game.server.lan.as_mut().unwrap();
        for (conn, id, uuid) in [(16, guest_a, 0xC02), (17, guest_b, 0xC03)] {
            host.hub.guests.push(make_network_guest(
                conn,
                id,
                uuid,
                "nested",
                [0.5, 64.0, 0.5],
            ));
            host.play.insert(conn, GuestPlay::default());
        }
        game.reset_entity_residency();
        let hook_a = game.take_entity_id();
        game.with_guest_swap(16, Dim::Overworld, |game| {
            game.install_fishing_hook(Hook::remote(hook_a, pos, [5, 6, 7, 8]));
            game.with_guest_swap(17, Dim::Overworld, |game| {
                let mut scratch = MembershipScratch::default();
                let mut actors = Vec::new();
                let rows = project_membership_sources(
                    game,
                    Dim::Overworld,
                    ProjectionMode::Walk,
                    &mut scratch,
                    &mut |entry, body| {
                        if entry.member.location.owner.kind == Kind::Player {
                            actors.push((entry.member.id.unwrap().get(), body_identity(body).0));
                        }
                    },
                )
                .unwrap();
                actors.sort_unstable_by_key(|actor| actor.0);
                assert_eq!(
                    actors,
                    [
                        (local_id, BodyTag::DisplacedPlayer),
                        (guest_a, BodyTag::DisplacedPlayer),
                        (guest_b, BodyTag::InPlacePlayer)
                    ]
                );
                for id in [local_hook, hook_a] {
                    let hook = rows
                        .iter()
                        .find(|row| row.member.id == NonZeroU32::new(id))
                        .unwrap();
                    assert_eq!(hook.availability, MembershipAvailability::Taken);
                    assert_eq!(hook.member.state, MembershipState::ActorOwned);
                }
            })
            .unwrap();
        })
        .unwrap();

        let mut scratch = MembershipScratch::default();
        game.enter_command_level(Dim::Nether).unwrap();
        assert!(
            walk_all(game, Dim::Overworld, &mut scratch)
                .unwrap()
                .iter()
                .any(|row| {
                    row.member.id == NonZeroU32::new(hook_a)
                        && row.availability == MembershipAvailability::Present
                })
        );
        assert!(
            !walk_all(game, Dim::Nether, &mut scratch)
                .unwrap()
                .iter()
                .any(|row| row.member.id == NonZeroU32::new(hook_a))
        );
        game.enter_command_level(Dim::Overworld).unwrap();
        let host = game.server.lan.as_mut().unwrap();
        let index = host.hub.guests.connection_index(17).unwrap();
        host.hub
            .guests
            .update(index, |guest| guest.respawning = true);
        assert!(
            !walk_all(game, Dim::Overworld, &mut scratch)
                .unwrap()
                .iter()
                .any(|row| row.member.id == NonZeroU32::new(guest_b))
        );
        let host = game.server.lan.as_mut().unwrap();
        host.hub.guests.update(index, |guest| {
            guest.respawning = false;
            guest.released = true;
        });
        assert!(
            !walk_all(game, Dim::Overworld, &mut scratch)
                .unwrap()
                .iter()
                .any(|row| row.member.id == NonZeroU32::new(guest_b))
        );
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(index, |guest| guest.released = false);
        assert!(
            walk_all(game, Dim::Overworld, &mut scratch)
                .unwrap()
                .iter()
                .any(|row| row.member.id == NonZeroU32::new(guest_b))
        );
    });
    with_resident_game(|game| {
        game.common.options.dedicated = Some(Vec::new());
        game.common.player = None;
        game.common.resident_entities.local_player.retire();
        start_test_lan_host(game);
        let guest_id = game.take_entity_id();
        let hook_id = game.take_entity_id();
        let host = game.server.lan.as_mut().unwrap();
        host.hub.guests.push(make_network_guest(
            19,
            guest_id,
            0xC04,
            "dedicated",
            [0.5, 64.0, 0.5],
        ));
        host.play.insert(19, GuestPlay::default());
        game.reset_entity_residency();
        game.with_guest_swap(19, Dim::Overworld, |game| {
            let mut scratch = MembershipScratch::default();
            game.install_fishing_hook(Hook::remote(hook_id, Vec3::new(0.5, 64.0, 0.5), [1; 4]));
            let present = |rows: &[WalkEntry]| rows.iter().any(|row| row.member.id == NonZeroU32::new(hook_id));
            assert!(present(walk_all(game, Dim::Overworld, &mut scratch).unwrap()));
            let recorded = project_membership_sources(game, Dim::Overworld, ProjectionMode::Recorder, &mut scratch, &mut |_, _| {}).unwrap();
            assert!(!present(recorded));

            let hook = game.common.hook.as_mut().unwrap();
            let generation = std::mem::replace(&mut hook.caster_generation, JoinSeq::UNJOINED);
            assert!(matches!(walk_all(game, Dim::Overworld, &mut scratch), Err(WalkError::Source {
                error: sunrise_sim::join_seq::residency::table::MembershipSourceError::Mismatch { .. }, ..
            })));
            game.common.hook.as_mut().unwrap().caster_generation = generation;
        }).unwrap();
    });
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn callback_vetoed_admission_and_provisional_probe_inside_callback() {
    struct VetoSheep {
        heard: Arc<Mutex<Vec<(String, u32)>>>,
        spawn_on_pig: Arc<Mutex<bool>>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for VetoSheep {
        #[inline(always)]
        fn entity_join_level(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            self.heard
                .lock()
                .unwrap()
                .push((event.kind.to_owned(), event.subject.id()));
            if event.kind == "minecraft:sheep" {
                return Flow::Cancel;
            }
            if event.kind == "minecraft:pig" {
                let mut should_spawn = self.spawn_on_pig.lock().unwrap();
                if *should_spawn {
                    *should_spawn = false;
                    drop(should_spawn);
                    let level = host.level(event.dimension).unwrap();
                    let _ = level.summon(host, "minecraft:cow", [2.5, 64.0, 2.5], Compound::new());
                }
            }
            Flow::Continue
        }
    }

    let heard = Arc::new(Mutex::new(Vec::new()));
    let spawn_on_pig = Arc::new(Mutex::new(true));
    let mod_entry = ModEntry::new(
        "veto_sheep",
        Box::new(VetoSheep {
            heard: heard.clone(),
            spawn_on_pig,
        }),
    );

    mod_platform::testing::with_mods(vec![mod_entry].into(), || {
        with_resident_game(|game| {
            game.common.options.dedicated = Some(Vec::new());
            game.native_joins_skip();
            let pos = Vec3::new(0.5, 64.0, 0.5);

            // 1. Provisional admission probe before and during admitting_joins.
            let pig_id = game.take_entity_id();
            game.common.entities.mobs.push(make_pig(game, pig_id, pos));
            game.common.native_lifecycle.admitting_joins.push(pig_id);
            let expected_provisional = raw_storage_census(game, Dim::Overworld, &[]);
            assert_oracle_matches(
                game,
                Dim::Overworld,
                &expected_provisional,
                "provisional_admitting_join",
            );
            game.common.native_lifecycle.admitting_joins.pop();

            assert!(game.native_joins_flush(false, pig_id));
            let cow_id = {
                let notices = heard.lock().unwrap();
                assert_eq!(notices.iter().filter(|(_, id)| *id == pig_id).count(), 1);
                let mut cows = notices.iter().filter(|(kind, _)| kind == "minecraft:cow");
                let id = cows.next().expect("pig callback did not summon a cow").1;
                assert!(cows.next().is_none());
                id
            };
            assert!(
                game.common
                    .entities
                    .mobs
                    .iter()
                    .any(|row| row.core.id == cow_id)
            );

            // 2. Callback-vetoed natural-spawning candidate: stays detached in server.natural_admission.
            let sheep_id = game.take_entity_id();
            game.common
                .entities
                .mobs
                .push(make_sheep(game, sheep_id, pos));
            let sheep_join = game.common.entities.mobs.last().unwrap().join_seq();
            game.server.natural_admission = Some(NaturalAdmission::Placed {
                level: Dim::Overworld,
                id: sheep_id,
                join: sheep_join,
            });

            let before_flush = raw_storage_census(game, Dim::Overworld, &[]);
            assert_oracle_matches(game, Dim::Overworld, &before_flush, "before_vetoed_flush");

            BATCH_JOIN_PROBE.set(Some((sheep_id, false)));
            let kept = game.native_joins_flush(false, sheep_id);
            assert!(
                !kept,
                "sheep join should be vetoed by callback: {:?}",
                heard.lock().unwrap()
            );
            assert_eq!(BATCH_JOIN_PROBE.get(), None, "batch join was never probed");
            assert!(
                matches!(
                    game.server.natural_admission,
                    Some(NaturalAdmission::Detached(_))
                ),
                "vetoed natural candidate must be detached"
            );
            assert!(
                heard
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(k, id)| k == "minecraft:sheep" && *id == sheep_id),
                "callback must have observed vetoed sheep"
            );

            let mut expected_after_veto = raw_storage_census(game, Dim::Overworld, &[]);
            expected_after_veto.push(ExpectedRow {
                address: MembershipAddress {
                    location: Location {
                        owner: Owner {
                            dimension: Dim::Overworld.key(),
                            kind: Kind::Mob,
                        },
                        join: sheep_join,
                        source: Source::Ordinary,
                    },
                    id: NonZeroU32::new(sheep_id),
                    storage: MembershipStorage::Retained(RetainedReason::DetachedNaturalCandidate),
                },
                state: MembershipState::Retained(RetainedReason::DetachedNaturalCandidate),
                availability: MembershipAvailability::MetadataOnly,
                directory: DirectoryRoute::None,
                ordered: false,
                turn: TurnRoute::None,
                save: SaveExpectation::Exact(SaveRoute::None),
                pairing: false,
                join_hook: false,
                leave_hook: false,
                always_ticking: false,
                freeze_exempt: false,
                qualifiers: MembershipQualifiers::default(),
                body: None,
            });
            assert_oracle_matches(
                game,
                Dim::Overworld,
                &expected_after_veto,
                "after_vetoed_flush_with_detached_candidate",
            );

            // Retiring the detached candidate clears it from membership.
            game.server.natural_admission = None;
            let after_retire = raw_storage_census(game, Dim::Overworld, &[]);
            assert_oracle_matches(
                game,
                Dim::Overworld,
                &after_retire,
                "after_detached_candidate_retired",
            );
            let queued_id = game.take_entity_id();
            game.common
                .entities
                .mobs
                .push(make_sheep(game, queued_id, pos));
            let queued_join = game.common.entities.mobs.last().unwrap().join_seq();
            game.server.natural_admission = Some(NaturalAdmission::Placed {
                level: Dim::Overworld,
                id: queued_id,
                join: queued_join,
            });
            BATCH_JOIN_PROBE.set(Some((queued_id, true)));
            game.storage_scope(|game, _| {
                assert!(game.native_joins_flush(false, queued_id));
                assert_eq!(BATCH_JOIN_PROBE.get(), Some((queued_id, true)));
                let mut scratch = MembershipScratch::default();
                let entries = project_membership_sources(
                    game,
                    Dim::Overworld,
                    ProjectionMode::Walk,
                    &mut scratch,
                    &mut |_, _| {},
                )
                .unwrap();
                let queued = entries
                    .iter()
                    .find(|entry| entry.member.id == NonZeroU32::new(queued_id))
                    .unwrap();
                assert!(
                    queued.member.qualifiers.provisional_admission && !queued.member.policy.ordered
                );
                ((), true)
            });
            assert_eq!(BATCH_JOIN_PROBE.get(), None);
            assert!(matches!(
                game.server.natural_admission,
                Some(NaturalAdmission::Detached(_))
            ));
            assert_eq!(
                heard
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(_, id)| *id == queued_id)
                    .count(),
                1
            );
        })
    });
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn open_transaction_removal_and_rollback_keep_membership_truthful() {
    with_resident_game(|game| {
        let pos = Vec3::new(0.5, 64.0, 0.5);
        let boat_id = game.take_entity_id();
        let mob_id = game.take_entity_id();
        let stand_id = game.take_entity_id();
        game.common
            .entities
            .boats
            .push(Boat::new(boat_id, Arc::from("oak"), pos, 0.0));
        game.common.entities.mobs.push(make_pig(game, mob_id, pos));
        game.common
            .entities
            .armor_stands
            .push(ArmorStand::new(stand_id, pos, 0.0));

        let before = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(game, Dim::Overworld, &before, "before_transaction");

        // Open transaction, discard boat (Removal::Other) and mob (mob.removed), probe inside, then abort.
        game.storage_scope(|game, _| {
            let boat_ref = game.entity(boat_id).unwrap();
            let mob_ref = game.entity(mob_id).unwrap();
            assert!(game.entity_discard(boat_ref));
            assert!(game.entity_discard(mob_ref));

            let inside_expected = raw_storage_census(game, Dim::Overworld, &[]);
            assert!(
                inside_expected
                    .iter()
                    .any(|r| r.address.id == NonZeroU32::new(boat_id)
                        && r.qualifiers.transaction_removal
                        && !r.ordered),
                "oracle must see transaction_removal qualifier on discarded boat"
            );
            assert!(
                inside_expected
                    .iter()
                    .any(|r| r.address.id == NonZeroU32::new(mob_id)
                        && r.qualifiers.mob_removed
                        && !r.ordered),
                "oracle must see mob_removed qualifier on discarded mob"
            );
            assert_oracle_matches(game, Dim::Overworld, &inside_expected, "inside_open_tx");
            ((), false)
        });

        let after_abort = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &before,
            "rollback_restores_original_rows",
        );
        assert_oracle_matches(game, Dim::Overworld, &after_abort, "after_tx_abort");

        // Commit removal of the boat and verify it disappears cleanly.
        game.storage_scope(|game, _| {
            let boat_ref = game.entity(boat_id).unwrap();
            assert!(game.entity_discard(boat_ref));
            let inside_commit = raw_storage_census(game, Dim::Overworld, &[]);
            assert_oracle_matches(game, Dim::Overworld, &inside_commit, "inside_committing_tx");
            ((), true)
        });

        let logically_removed = raw_storage_census(game, Dim::Overworld, &[]);
        assert!(
            logically_removed
                .iter()
                .any(|row| row.address.id == NonZeroU32::new(boat_id)
                    && row.qualifiers.level_removal
                    && !row.ordered)
        );
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &logically_removed,
            "after_commit_before_sweep",
        );
        game.native_removals_flush();
        let after_commit = raw_storage_census(game, Dim::Overworld, &[]);
        assert!(
            after_commit
                .iter()
                .all(|r| r.address.id != NonZeroU32::new(boat_id)),
            "committed removal must retire the boat"
        );
        assert_oracle_matches(game, Dim::Overworld, &after_commit, "after_tx_commit");
    });
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn exceptional_owners_and_passenger_tree_match_oracle() {
    with_resident_game(|game| {
        let pos = Vec3::new(0.5, 64.0, 0.5);

        // 1. Refused admission (`persist.off_level`): conflicting UUID keeps decoded mob off-level.
        let live_id = game.take_entity_id();
        game.common.entities.mobs.push(make_pig(game, live_id, pos));
        game.common.persist.uuids.insert(live_id, [9, 8, 7, 6]);
        let refused_id = game
            .load_mob(
                parse_tag(r#"{id:"minecraft:pig",Pos:[1.5d,64.0d,1.5d],UUID:[I;9,8,7,6]}"#),
                None,
            )
            .unwrap();
        assert!(game.common.persist.off_level.contains_key(&refused_id));

        let mut memory = EntityMemory::default();
        let removed_id = NonZeroU32::new(900).unwrap();
        let removed_join = JoinSeq::next();
        memory.insert_removed_vehicle(
            Dim::Overworld.key(),
            removed_id.get(),
            RemovedVehicle::Mob {
                position: pos,
                kind: "minecraft:villager".into(),
            },
            (Kind::Mob, removed_join, EntitySubtype::Merchant),
        );
        memory.uuids.insert(removed_id.get(), [8, 7, 6, 5]);
        let mut table =
            sunrise_sim::join_seq::residency::table::EntityTable::new(Default::default());
        table.reset_with_membership(true);
        let journal = table.producer();
        let mut scratch = sunrise_sim::join_seq::residency::table::MembershipSnapshot::default();
        memory.bind_exceptional_membership(&journal, Dim::Overworld.key());
        memory.bind_exceptional_membership(&journal, Dim::Nether.key());
        assert!(
            table
                .membership_snapshot(Dim::Overworld.key(), &mut scratch)
                .by_id(removed_id)
                .is_none()
        );
        let view = table.membership_snapshot(Dim::Nether.key(), &mut scratch);
        let removed = view.by_id(removed_id).unwrap();
        assert_eq!(removed.location.join, removed_join);
        assert_eq!(
            removed.details,
            IdentityDetails {
                known_uuid: Some([8, 7, 6, 5]),
                subtype: EntitySubtype::Merchant
            }
        );

        let mut detached = ExceptionalMembership::publish(
            None,
            Some(MembershipRecord::retained(
                removed.location,
                NonZeroU32::new(901).unwrap(),
                removed.details,
                RetainedReason::DetachedNaturalCandidate,
            )),
        );
        detached.rebind(&journal);
        let view = table.membership_snapshot(Dim::Nether.key(), &mut scratch);
        assert_eq!(
            view.by_id(NonZeroU32::new(901).unwrap()).unwrap().state,
            MembershipState::Retained(RetainedReason::DetachedNaturalCandidate)
        );

        // 2. Passenger tree + removed vehicle (`persist.removed_vehicles`).
        let boat_id = game.take_entity_id();
        let rider_id = game.take_entity_id();
        game.common
            .entities
            .boats
            .push(Boat::new(boat_id, Arc::from("oak"), pos, 0.0));
        let mut rider = make_sheep(game, rider_id, pos);
        rider.extra.mount = Some(boat_id);
        rider.extra.passenger = true;
        game.common.entities.mobs.push(rider);

        let expected_mounted = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected_mounted,
            "mounted_tree_and_refused_off_level",
        );

        let removed_boat = game.common.entities.boats.remove(0);
        game.retain_removed_vehicle(boat_id, RemovedVehicle::Boat(removed_boat));
        assert!(game.common.persist.removed_vehicles.contains_key(&boat_id));
        let expected_removed_vehicle = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected_removed_vehicle,
            "retained_removed_vehicle_with_live_rider",
        );

        // Dismount rider and release retained vehicle.
        let rider_idx = game
            .common
            .entities
            .mobs
            .iter()
            .position(|m| m.core.id == rider_id)
            .unwrap();
        game.common.entities.mobs[rider_idx].extra.mount = None;
        game.common.entities.mobs[rider_idx].extra.passenger = false;
        game.release_removed_vehicle(boat_id);
        assert!(!game.common.persist.removed_vehicles.contains_key(&boat_id));
        let expected_released = raw_storage_census(game, Dim::Overworld, &[]);
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected_released,
            "after_removed_vehicle_released",
        );

        game.remove_vehicle_rows(&[refused_id]);
        assert!(!game.common.persist.off_level.contains_key(&refused_id));
        for route in ["logout", "portal", "teleport"] {
            let root = game.take_entity_id();
            let refused = game.take_entity_id();
            game.common
                .entities
                .boats
                .push(Boat::new(root, Arc::from("oak"), pos, 0.0));
            let mut rider = make_pig(game, refused, pos);
            rider.extra.mount = Some(root);
            rider.extra.passenger = true;
            game.retain_refused_admission(refused, OffLevel::Mob(rider));
            assert_eq!(game.vehicle_tree_ids(root), [root, refused]);
            match route {
                "logout" => game.remove_vehicle_tree(root),
                "portal" => game.remove_portal_vehicle_tree(root),
                _ => game.extract_vehicle_rows_for_reconstruction(game.vehicle_tree_ids(root)),
            }
            assert!(!game.common.persist.off_level.contains_key(&refused));
            let after_discard = raw_storage_census(game, Dim::Overworld, &[]);
            assert_oracle_matches(game, Dim::Overworld, &after_discard, route);
        }

        // 3. Gateway arrival in End: owned pearl (`Transferred`) vs `Arriving::Live` reference (one resident row).
        game.enter_command_level(Dim::End).unwrap();
        let end_mob_id = game.take_entity_id();
        game.common
            .entities
            .mobs
            .push(make_pig(game, end_mob_id, pos));
        let mut pearl = Projectile::new(ProjectileKind::EnderPearl, pos, None);
        pearl.core.id = game.take_entity_id();
        let pearl_id = pearl.core.id;
        game.common.entities.projectiles.push(pearl);

        // Gateway beyond radius 512 targets END_SPAWN (chunk 6, 0), which is unloaded so both arrivals queue.
        let far_gateway = BlockPos::new(600, 64, 0);
        game.send_through_gateway(pearl_id, far_gateway);
        game.send_through_gateway(end_mob_id, far_gateway);
        assert_eq!(game.common.end.arrivals.len(), 2);
        assert!(game.common.entities.projectiles.is_empty());

        let pearl_arrival = game
            .common
            .end
            .arrivals
            .iter()
            .find(|arrival| {
                matches!(
                    arrival.traveller,
                    sunrise_gameplay_common::game::end_state::Arriving::Pearl(_)
                )
            })
            .unwrap()
            .clone();
        let mut cloned = pearl_arrival;
        let mut table =
            sunrise_sim::join_seq::residency::table::EntityTable::new(Default::default());
        table.reset_with_membership(true);
        cloned.bind_membership(&table.producer());
        let address = raw_storage_census(game, Dim::End, &[])
            .into_iter()
            .find(|row| row.address.id == NonZeroU32::new(pearl_id))
            .unwrap()
            .address;
        let mut scratch = sunrise_sim::join_seq::residency::table::MembershipSnapshot::default();
        let view = table.membership_snapshot(Dim::End.key(), &mut scratch);
        assert_eq!(
            view.get(address).unwrap().state,
            MembershipState::Transferred {
                destination: Some(address.location)
            }
        );

        let expected_end = raw_storage_census(game, Dim::End, &[]);
        assert_oracle_matches(
            game,
            Dim::End,
            &expected_end,
            "end_gateway_pearl_vs_live_arrival",
        );
    });
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn parked_level_oracle_matches_without_swapping_and_isolates_dimensions() {
    with_resident_game(|game| {
        let pos = Vec3::new(0.5, 64.0, 0.5);

        // Populate Overworld with bound families, dragon+parts, pending zero-ID row, passenger tree, and retained vehicle.
        let ow_mob_id = game.take_entity_id();
        game.common
            .entities
            .mobs
            .push(make_pig(game, ow_mob_id, pos));
        let ow_boat_id = game.take_entity_id();
        game.common
            .entities
            .boats
            .push(Boat::new(ow_boat_id, Arc::from("oak"), pos, 0.0));
        let ow_rider_id = game.take_entity_id();
        let mut ow_rider = make_sheep(game, ow_rider_id, pos);
        ow_rider.extra.mount = Some(ow_boat_id);
        ow_rider.extra.passenger = true;
        game.common.entities.mobs.push(ow_rider);
        let ow_item_id = game.take_entity_id();
        game.common
            .entities
            .dropped
            .push(make_item(ow_item_id, pos));
        let ow_dragon_id = game.take_entity_id();
        game.server.next_entity += 8;
        let mut ow_dragon = Dragon::new(pos, 0.0, 2);
        ow_dragon.id = ow_dragon_id;
        game.replace_resident_dragon(ow_dragon);
        game.common
            .entities
            .projectiles
            .push(Projectile::new(ProjectileKind::Snowball, pos, None));
        game.load_other(parse_tag("{Pos:[0.5d,64.0d,0.5d]}"), "minecraft:marker")
            .unwrap();
        let ret_boat_id = game.take_entity_id();
        let ret_rider_id = game.take_entity_id();
        game.common
            .entities
            .boats
            .push(Boat::new(ret_boat_id, Arc::from("oak"), pos, 0.0));
        let mut ret_rider = make_pig(game, ret_rider_id, pos);
        ret_rider.extra.mount = Some(ret_boat_id);
        ret_rider.extra.passenger = true;
        game.common.entities.mobs.push(ret_rider);
        let removed_boat = game.common.entities.boats.remove(1);
        game.retain_removed_vehicle(ret_boat_id, RemovedVehicle::Boat(removed_boat));

        // Park Overworld by entering Nether; populate Nether with distinct entities.
        game.enter_command_level(Dim::Nether).unwrap();
        assert_eq!(game.common.dim, Dim::Nether);
        let n_stand_id = game.take_entity_id();
        game.common
            .entities
            .armor_stands
            .push(ArmorStand::new(n_stand_id, pos, 0.0));
        let n_orb_id = game.take_entity_id();
        game.common
            .entities
            .orbs
            .push(ExperienceOrb::new(n_orb_id, pos, Vec3::ZERO, 7));

        let expected_overworld = raw_storage_census(game, Dim::Overworld, &[]);
        let expected_nether = raw_storage_census(game, Dim::Nether, &[]);
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected_overworld,
            "parked_overworld_while_in_nether",
        );
        assert_eq!(
            game.common.dim,
            Dim::Nether,
            "probing parked level must not swap active dimension"
        );
        assert_oracle_matches(
            game,
            Dim::Nether,
            &expected_nether,
            "active_nether_isolated_from_overworld",
        );

        let mut scratch = MembershipScratch::default();
        assert_eq!(
            walk_all(game, Dim::End, &mut scratch),
            Err(WalkError::AbsentDimension(Dim::End))
        );

        // Open End as a loaded empty dimension and confirm it returns Ok(&[]), not AbsentDimension.
        game.enter_command_level(Dim::End).unwrap();
        assert!(walk_all(game, Dim::End, &mut scratch).unwrap().is_empty());
        assert_oracle_matches(
            game,
            Dim::Overworld,
            &expected_overworld,
            "parked_overworld_while_in_empty_end",
        );
        assert_oracle_matches(
            game,
            Dim::Nether,
            &expected_nether,
            "parked_nether_while_in_empty_end",
        );
    });
}

#[test]
#[ignore = "daily"]
#[inline(always)]
fn recorded_ticks_of_small_scene_match_oracle_every_tick() {
    with_resident_game(|game| {
        let pos = Vec3::new(0.5, 65.0, 0.5);
        // Place solid floor under the origin so falling entities stay stable across ticks.
        let stone = game
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -2..=2 {
            for z in -2..=2 {
                let _ = game.common.world.set(x, 63, z, stone);
            }
        }
        // Add an extra unloaded-ticket far chunk to verify non-ticking chunk members stay in walk_all.
        game.common
            .world
            .chunks
            .insert((32, 32), Arc::new(Chunk::empty(32, 32)));

        game.common.player = Some(PlayerMotion::new(game.common.motion, pos));
        bind_local_player(game, 1, 0xF01);
        let hook_id = game.take_entity_id();
        game.install_fishing_hook(Hook::remote(hook_id, pos, [60, 61, 62, 63]));

        let pig_id = game.take_entity_id();
        game.common.entities.mobs.push(make_pig(game, pig_id, pos));
        let item_id = game.take_entity_id();
        game.common.entities.dropped.push(make_item(item_id, pos));
        let orb_id = game.take_entity_id();
        game.common
            .entities
            .orbs
            .push(ExperienceOrb::new(orb_id, pos, Vec3::ZERO, 4));
        let boat_id = game.take_entity_id();
        game.common
            .entities
            .boats
            .push(Boat::new(boat_id, Arc::from("oak"), pos, 0.0));
        let rider_id = game.take_entity_id();
        let mut rider = make_sheep(game, rider_id, pos);
        rider.extra.mount = Some(boat_id);
        rider.extra.passenger = true;
        game.common.entities.mobs.push(rider);
        game.common.entities.tnts.push(make_tnt(0, pos, 100));
        game.common
            .entities
            .projectiles
            .push(Projectile::new(ProjectileKind::Snowball, pos, None));
        let stand_id = game.take_entity_id();
        game.common
            .entities
            .armor_stands
            .push(ArmorStand::new(stand_id, pos, 0.0));
        let far_stand_id = game.take_entity_id();
        game.common.entities.armor_stands.push(ArmorStand::new(
            far_stand_id,
            Vec3::new(512.5, 65.0, 512.5),
            0.0,
        ));
        game.load_other(
            parse_tag("{Pos:[0.5d,65.0d,0.5d]}"),
            "minecraft:text_display",
        )
        .unwrap();
        let _knot_id = game.tie_knot([1, 64, 1]);
        game.add_ominous_item_spawner(ItemStack::new("minecraft:stone", 1), [0.5, 66.0, 0.5], 120);

        use sunrise_sim::ticket_levels::{FULL, PortalTicket, Sources};
        game.server
            .chunk_ticking
            .tickets
            .restore_portal(vec![PortalTicket {
                chunk: (32, 32),
                level: i32::from(FULL),
                ticks_left: 100,
            }]);
        game.server.chunk_ticking.tickets.update(Some(Sources {
            players: vec![(0, 0)],
            view_distance: 2,
            simulation_distance: 2,
            ..Sources::default()
        }));
        assert!(game.common.world.chunks.contains_key(&(32, 32)));
        assert!(
            !game
                .server
                .chunk_ticking
                .tickets
                .levels()
                .entity_ticking_at(512, 512)
        );
        for tick in 0..5 {
            let before = raw_storage_census(game, Dim::Overworld, &[]);
            assert_recorded_legacy_order(game, &before);
            assert_oracle_matches(
                game,
                Dim::Overworld,
                &before,
                &format!("scene_before_tick_{tick}"),
            );
            game.tick_world(true).unwrap();
            let after = raw_storage_census(game, Dim::Overworld, &[]);
            assert_recorded_legacy_order(game, &after);
            assert!(
                after
                    .iter()
                    .any(|r| r.address.id == NonZeroU32::new(far_stand_id) && r.ordered),
                "non-ticking chunk entity must remain in walk_all at tick {tick}"
            );
            assert_oracle_matches(
                game,
                Dim::Overworld,
                &after,
                &format!("scene_after_tick_{tick}"),
            );
        }
    });
}
