//! Entity Part state (#796 stage 3) on real entities: one value each, kept with its entity
//! through edits, transactions, removal, unloading, reloading and changes of level.
use std::{
    collections::HashSet,
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex},
};
use sunrise_gameplay_common::game::GameGameExt1;

use mod_api::{
    AttachmentDescriptor, AttachmentKey, EntityPart, EntityPartState, EntityRef, EntityResidency,
    Hooks, HostTransaction, Incarnation, PartStateError, Registrar, ServerHost, WorldEpoch,
    edit_part_state, read_state,
};
use sunrise_core::{
    geometry::Vec3,
    nbt::{Compound, Tag},
};
use sunrise_level::chunk::Chunk;
use sunrise_mod_runtime::attachments::{
    AttachmentCodec, AttachmentError, AttachmentType, Attachments, Holder,
};

use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_sim::store::family::Family;

fn i32_codec() -> mod_api::AttachmentCodec<i32> {
    mod_api::AttachmentCodec {
        encode: |n, _| Ok(Some([("n".into(), Tag::Int(*n))].into())),
        decode: |saved: &Compound, _| match saved.get_str("n") {
            Some(Tag::Int(n)) => Ok(*n),
            _ => Err(AttachmentError::Decode),
        },
    }
}

static CHARGE: AttachmentType<i32> = AttachmentType {
    namespace: "part_state",
    name: "charge",
    default: || 0,
    codec: Some(AttachmentCodec {
        encode: |n, _| Ok(Some([("n".into(), Tag::Int(*n))].into())),
        decode: |saved: &Compound, _| match saved.get_str("n") {
            Some(Tag::Int(n)) => Ok(*n),
            _ => Err(AttachmentError::Decode),
        },
    }),
    copy_on_death: false,
    sync_codec: None,
};

/// Keeps a charge on each entity of its types.
#[derive(Clone)]
struct Charge {
    charge: AttachmentKey<i32>,
}
#[mod_api::sunrise_part]
impl EntityPart for Charge {
    fn register_goals(
        &self,
        _host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterGoalsEvent<'_, '_>,
    ) {
        let _ = event;
    }
}
impl EntityPartState for Charge {
    type Data = i32;
    fn state_key(&self) -> &AttachmentKey<i32> {
        &self.charge
    }
}

#[derive(Clone)]
struct StateKeys {
    charge: Charge,
    /// Kept for the session only: no codec.
    scratch: AttachmentKey<i32>,
}

/// Declares the general type `part_state:robot` and attaches `Charge` with state to two mob
/// types and to the robot; the `refused` case also attaches it to the refused kind `refused`.
struct StateMod {
    refused: Option<&'static str>,
    keys: Arc<Mutex<Option<StateKeys>>>,
}
#[mod_api::__subscriptions]
impl Hooks for StateMod {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let charge = r
            .register_attachment_type(
                AttachmentDescriptor::new("part_state:charge", || 0_i32).serialize(i32_codec()),
            )
            .unwrap();
        let scratch = r
            .register_attachment_type(AttachmentDescriptor::new("part_state:scratch", || 0_i32))
            .unwrap();
        let part = Charge { charge };
        *self.keys.lock().unwrap() = Some(StateKeys {
            charge: part.clone(),
            scratch,
        });
        r.declare_general_entity(
            "robot",
            mod_api::GeneralEntityCategory::Misc,
            0.8,
            1.9,
            None,
            mod_api::GeneralSavePolicy::Save,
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
        for kind in ["minecraft:cow", "minecraft:pig", "part_state:robot"]
            .into_iter()
            .chain(self.refused)
        {
            r.entity_part_with_state(kind, part.clone()).unwrap();
        }
    }
}

/// Libtest name of a `#[test]` in this module, derived from `module_path!()`.
macro_rules! test_name {
    ($test:ident) => {{
        let _: fn() = $test;
        let module = module_path!()
            .split_once("::")
            .map_or(module_path!(), |(_, path)| path);
        format!("{module}::{}", stringify!($test))
    }};
}

/// Runs the test `name` in a fresh process (installed mods are process-wide) with `StateMod`
/// installed, on a dedicated server's overworld with chunk 0 0 loaded.
fn with_state_mod(
    name: &str,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &StateKeys),
) {
    if super::native_entity_refs::tests::run_fresh_cases(
        name,
        "SUNRISE_ENTITY_PART_STATE_CHILD",
        &["valid"],
    ) {
        return;
    }
    let keys = Arc::new(Mutex::new(None));
    with_mod(
        StateMod {
            refused: None,
            keys: keys.clone(),
        },
        |game| {
            let state_keys = game.with_turn(|game, lp| {
                let state_keys = keys.lock().unwrap().clone().expect("StateMod registered");
                // Registration is over once the game is built: the test runs in the world's phase.
                game.options.dedicated = Some(Vec::new());
                game.native_level_opened(lp, Dim::Overworld);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                game.native_joins_skip(lp);
                state_keys
            });
            test(game, &state_keys);
        },
    );
}

/// `test` on a game with `state_mod` installed. The registration phase is scoped around the
/// whole fixture, since the game fixture registers the installed mods again and a general type
/// is only declared while that phase is current.
fn with_mod(state_mod: StateMod, test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_platform::__private::RegistrationGuard::open();
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("part_state", Box::new(state_mod))].into();
    mod_platform::testing::with_mods(mods, || {
        super::native_entity_refs::tests::with_game(test);
    });
}

/// A saved mob of `kind` with `uuid` at 1 70 3, in chunk 0 0.
fn mob_tag(kind: &str, uuid: i32) -> Tag {
    Tag::compound([
        ("id", Tag::String(kind.into())),
        ("UUID", Tag::IntArray(vec![uuid, 0, 0, 1])),
        (
            "Pos",
            Tag::List(
                [1.0f64, 70.0, 3.0]
                    .map(|n| Tag::Double(n.to_bits()))
                    .to_vec(),
            ),
        ),
    ])
}

/// The Nether, with the chunk the fixtures' mobs stand in: a mob is visible to the entity
/// getter only in an accessible section (`PersistentEntitySectionManager.getEntityGetter`).
fn enter_nether(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    game.set_root_dim(lp, Dim::Nether).unwrap();
    if !lp.common.lv.world.chunks.contains_key(&(0, 0)) {
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    }
}

/// A fresh mob of `kind` in the level the game is in, and its handle.
fn mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    uuid: i32,
) -> EntityRef {
    let id = game.load_mob(lp, mob_tag(kind, uuid), None).unwrap();
    game.entity(lp, id).unwrap()
}

fn drop_body(lp: &mut sunrise_gameplay::game::server_side::ServerTurn, family: Family, id: u32) {
    let key = lp
        .common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id).unwrap())
        .unwrap()
        .entity_key()
        .unwrap();
    lp.common.lv.bodies.remove(family, key);
}

fn load_transferred_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    tag: Tag,
    state: sunrise_gameplay::game::server_side::entity_initialization::TransferredEntityState,
) -> u32 {
    let id = game.load_mob(lp, tag, None).unwrap();
    game.adopt_transferred_entity_state(lp, id, state);
    id
}

fn general_row_id(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> u32 {
    let (key, _) = lp.common.lv.bodies.general.iter().next().unwrap();
    lp.common.lv.store.base(key).unwrap().id.get()
}

/// A saved `part_state:robot` record with `uuid`.
fn robot_tag(uuid: i32) -> Tag {
    sunrise_gameplay_common::game::general::GeneralEntityRecord {
        position: [0.5, 64.0, 0.5],
        velocity: [0.0; 3],
        rotation: [0.0, 90.0],
        owner: None,
        custom_name: None,
        custom_name_visible: false,
        base: Default::default(),
        on_ground: false,
        fall_distance: 0.0,
        uuid: [uuid, 0, 0, 2],
        envelope: sunrise_gameplay_common::game::general::GeneralTypeEnvelope {
            type_key: "part_state:robot".to_owned(),
            payload_version: 1,
            payload_bytes: Vec::new(),
        },
        passengers: Vec::new(),
    }
    .to_tag()
}

fn stored(
    charge: &Charge,
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    entity: EntityRef,
) -> Option<i32> {
    charge
        .state_existing(
            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
            entity,
            |value| value.cloned(),
        )
        .unwrap()
}

/// What `level`'s attachment index holds for `CHARGE`, by entity id.
fn indexed(game: &sunrise_gameplay::game::ServerGame<'_>, level: Dim) -> Vec<(u32, i32)> {
    let Some(index) = game.attachment_indexes.get(&level) else {
        return Vec::new();
    };
    let mut rows: Vec<_> = index
        .lock()
        .unwrap()
        .snapshot(&("part_state".into(), "charge".into()))
        .iter()
        .map(|row| {
            let mod_api::AttachmentHolder::Entity(entity) = row.holder else {
                panic!("not an entity row");
            };
            (entity.id().get(), *row.entry.read(&CHARGE).unwrap())
        })
        .collect();
    rows.sort();
    rows
}

#[test]
#[ignore = "daily"]
fn entity_part_state_is_per_entity_through_edits_transactions_and_panics() {
    let name = test_name!(entity_part_state_is_per_entity_through_edits_transactions_and_panics);
    with_state_mod(&name, |game, keys| {
        game.with_turn(|game, lp| {
            let charge = &keys.charge;
            let (a, b) = (
                mob(game, lp, "minecraft:cow", 11),
                mob(game, lp, "minecraft:cow", 12),
            );
            // Reads insert nothing: an entity no edit reached keeps no map at all.
            assert_eq!(
                a.residency(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                EntityResidency::InPlace
            );
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    Clone::clone
                ),
                Ok(0)
            );
            assert_eq!(stored(charge, game, lp, a), None);
            assert!(!game.entity_attachments.contains_key(&a.id().get()));
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    a,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            assert_eq!(
                (stored(charge, game, lp, a), stored(charge, game, lp, b)),
                (Some(7), None)
            );
            assert_eq!(
                indexed(game, Dim::Overworld),
                [(a.id().get(), 7)],
                "bound at first store"
            );

            // A handle of another world open is refused, and creates nothing.
            let foreign = EntityRef::new(
                WorldEpoch::new(a.epoch().get() + 1),
                b.id(),
                Incarnation::ENTITY,
            );
            assert_eq!(
                foreign.residency(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                EntityResidency::Gone
            );
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    foreign,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    foreign,
                    |_, _tx, n| *n = 1
                ),
                Err(PartStateError::Stale)
            );
            assert!(!game.entity_attachments.contains_key(&b.id().get()));

            // An inner edit commits into the outer transaction, which then aborts: the value goes
            // back, and with it the save gate.
            let aborted: Result<(), mod_api::TransactionError<()>> =
                (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, _| {
                        assert_eq!(charge.edit_state(host, a, |_, _tx, n| *n = 11), Ok(()));
                        assert_eq!(
                            charge.state(host, a, Clone::clone),
                            Ok(11),
                            "later steps see it"
                        );
                        assert!(
                            !sunrise_gameplay_common::game::transactions::save_gate_settled(),
                            "no save while it is tentative"
                        );
                        Err(())
                    });
            assert_eq!(aborted, Err(mod_api::TransactionError::Aborted(())));
            assert_eq!(stored(charge, game, lp, a), Some(7));
            assert!(sunrise_gameplay_common::game::transactions::save_gate_settled());
            assert_eq!(indexed(game, Dim::Overworld), [(a.id().get(), 7)]);

            // A panic inside an edit leaves no default behind.
            let host: &mut dyn ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            let panicked = std::panic::catch_unwind(AssertUnwindSafe(|| {
                charge.edit_state(host, b, |_, _tx, n| {
                    *n = 5;
                    panic!("edit fails");
                })
            }));
            assert!(panicked.is_err());
            assert!(game.transactions.is_empty());
            assert_eq!(stored(charge, game, lp, b), None);

            // The same state can't be edited from inside its own edit; another key can.
            let inner = charge.edit_state(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                a,
                |host, _tx, n| {
                    *n = 10;
                    (
                        charge.edit_state(host, a, |_, _tx, n| *n = 99),
                        edit_part_state(host, a, &keys.scratch, |_, _tx, n| *n = 1),
                    )
                },
            );
            assert_eq!(inner, Ok((Err(PartStateError::Reentrant), Ok(()))));
            assert_eq!(stored(charge, game, lp, a), Some(10));
            assert_eq!(
                read_state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    &keys.scratch,
                    |value| value.cloned()
                ),
                Ok(Some(1))
            );

            // An undecodable saved value refuses before the closure runs and keeps its bytes.
            let mut saved = Attachments::default();
            CHARGE.set(&mut saved, Holder::Level, 0).unwrap();
            let mut raw = saved
                .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                .unwrap();
            let Some(Tag::Compound(names)) = raw.get_str_mut("part_state") else {
                unreachable!()
            };
            let Some(Tag::Compound(entry)) = names.get_str_mut("charge") else {
                unreachable!()
            };
            entry.insert(
                "value".into(),
                Tag::Compound([("n".into(), Tag::String("ten".into()))].into()),
            );
            game.entity_attachments
                .insert(b.id().get(), Attachments::from_nbt(raw.clone()));
            game.bind_resident_entity_attachments(lp, b.id().get())
                .unwrap();
            let decode = PartStateError::Attachment {
                namespace: "part_state",
                name: "charge",
                error: AttachmentError::Decode,
            };
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    b,
                    Clone::clone
                ),
                Err(decode.clone())
            );
            let mut ran = false;
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    b,
                    |_, _tx, _| ran = true
                ),
                Err(decode)
            );
            assert!(!ran);
            assert_eq!(
                game.entity_attachments[&b.id().get()]
                    .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                    .unwrap(),
                raw
            );

            // A mob out of its list for its own tick can't be reached until it is back.
            game.server.held_out.push(a.id().get());
            assert_eq!(
                a.residency(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                EntityResidency::Busy
            );
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    Clone::clone
                ),
                Err(PartStateError::HolderBusy)
            );
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    a,
                    |_, _tx, n| *n = 1
                ),
                Err(PartStateError::HolderBusy)
            );
            game.server.held_out.pop();
            assert_eq!(
                a.residency(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                EntityResidency::InPlace
            );
            assert_eq!(stored(charge, game, lp, a), Some(10));

            // A handle answers only in its own level.
            enter_nether(game, lp);
            assert_eq!(
                a.residency(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                EntityResidency::OtherLevel
            );
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    Clone::clone
                ),
                Ok(10)
            );
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    a,
                    |_, _tx, n| *n = 1
                ),
                Ok(())
            );
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert_eq!(
                a.residency(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                EntityResidency::InPlace
            );
            assert_eq!(stored(charge, game, lp, a), Some(1));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_removed_or_unloaded_entity_is_stale_and_a_reloaded_one_reads_its_saved_value() {
    let name =
        test_name!(a_removed_or_unloaded_entity_is_stale_and_a_reloaded_one_reads_its_saved_value);
    with_state_mod(&name, |game, keys| {
        game.with_turn(|game, lp| {
            let charge = &keys.charge;
            // No declaration means no allocation: a mob type no Part keeps state on gets no
            // attachment map and no index row from its spawn, a tick and a save.
            let sheep = mob(game, lp, "minecraft:sheep", 20);
            lp.lv.chunk_ticking.tickets.update(None);
            game.tick_creature_entities(lp).unwrap();
            let saved = game.entity_chunks(lp, &HashSet::from([(0, 0)]), false);
            assert!(
                saved
                    .iter()
                    .flat_map(|(_, tags)| tags)
                    .any(|tag| sunrise_sim::entity_nbt::uuid(tag) == Some([20, 0, 0, 1])),
                "saved"
            );
            assert!(
                game.entity(lp, sheep.id().get()).is_some(),
                "still in its level"
            );
            assert!(!game.entity_attachments.contains_key(&sheep.id().get()));
            assert!(indexed(game, Dim::Overworld).is_empty(), "no index row");

            // Removed, then a new cow: the old handle is stale, the new one reads the default.
            let gone = mob(game, lp, "minecraft:cow", 21);
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    gone,
                    |_, _tx, n| *n = 3
                ),
                Ok(())
            );
            assert!(game.entity_discard(lp, gone));
            game.native_removals_flush(lp);
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    gone,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            let again = mob(game, lp, "minecraft:cow", 22);
            assert_ne!(again.id().get(), gone.id().get());
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    again,
                    Clone::clone
                ),
                Ok(0)
            );

            // Unloaded by the residency owner's walk, which writes each map into the entity's NBT
            // before the rows go, then loaded back from that NBT under a fresh id.
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    again,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            assert_eq!(
                edit_part_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    again,
                    &keys.scratch,
                    |_, _tx, n| *n = 4
                ),
                Ok(())
            );
            let saved = game.entity_chunks(lp, &HashSet::from([(0, 0)]), true);
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    again,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert!(indexed(game, Dim::Overworld).is_empty());
            let saved = saved
                .into_iter()
                .flat_map(|(_, tags)| tags)
                .find(|tag| sunrise_sim::entity_nbt::uuid(tag) == Some([22, 0, 0, 1]))
                .unwrap();
            game.entity_attachments.remove(&again.id().get());
            lp.common
                .lv
                .world
                .loaded_entities
                .push(sunrise_level::world::LoadedEntityChunk {
                    key: (0, 0),
                    read_gen: sunrise_level::world::EntityReadGen::NonDisk,
                    entities: vec![saved.into()],
                });
            game.spawn_loaded_entities(lp);
            assert_eq!(
                lp.common.lv.bodies.mobs.iter().len(),
                1,
                "the reloaded cow alone"
            );
            let reloaded = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .map(|(key, _)| key)
                .next()
                .and_then(|key| lp.common.lv.store.base(key))
                .unwrap()
                .id;
            let reloaded = game.entity(lp, reloaded.get()).unwrap();
            assert_ne!(reloaded, again);
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    again,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert_eq!(stored(charge, game, lp, reloaded), Some(7));
            assert_eq!(
                read_state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    reloaded,
                    &keys.scratch,
                    |value| value.cloned()
                ),
                Ok(None),
                "session only"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_spawn_or_removal_inside_an_aborted_action_keeps_the_bindings() {
    let name = test_name!(a_spawn_or_removal_inside_an_aborted_action_keeps_the_bindings);
    with_state_mod(&name, |game, keys| {
        game.with_turn(|game, lp| {
            let charge = &keys.charge;
            let cow = mob(game, lp, "minecraft:cow", 31);
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    cow,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );

            // Removed inside an action: stale at once, but bound until the root commits; the abort
            // brings it back with its value.
            let pig = game.storage_scope(lp, |game, lp, _| {
                assert!(game.entity_discard(lp, cow));
                assert_eq!(
                    charge.state(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        cow,
                        Clone::clone
                    ),
                    Err(PartStateError::Stale)
                );
                assert_eq!(
                    charge.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        cow,
                        |_, _tx, n| *n = 1
                    ),
                    Err(PartStateError::Stale)
                );
                assert_eq!(
                    indexed(game, Dim::Overworld),
                    [(cow.id().get(), 7)],
                    "nothing retired yet"
                );
                // A spawn inside it exists at once and keeps state; the abort removes both.
                let (Tag::Compound(nbt), _) = sunrise_core::nbt::parse_snbt("{}").unwrap() else {
                    unreachable!()
                };
                let level = game.level(lp, Dim::Overworld.id()).unwrap();
                let pig = game
                    .level_summon(lp, level, "minecraft:pig", [1.5, 70.0, 1.5], nbt)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    charge.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        pig,
                        |_, _tx, n| *n = 5
                    ),
                    Ok(())
                );
                assert_eq!(
                    indexed(game, Dim::Overworld),
                    [(cow.id().get(), 7), (pig.id().get(), 5)]
                );
                (pig, false)
            });
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    cow,
                    Clone::clone
                ),
                Ok(7)
            );
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    pig,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert!(!game.entity_attachments.contains_key(&pig.id().get()));
            assert_eq!(indexed(game, Dim::Overworld), [(cow.id().get(), 7)]);

            // A nested removal committed into its parent still waits; the root commit retires it.
            game.storage_scope(lp, |game, lp, _| {
                game.storage_scope(lp, |game, lp, _| {
                    assert!(game.entity_discard(lp, cow));
                    ((), true)
                });
                assert_eq!(indexed(game, Dim::Overworld), [(cow.id().get(), 7)]);
                ((), true)
            });
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    cow,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            // The removal ran at the root commit; its row goes when the mob does, at the sweep.
            game.native_removals_flush(lp);
            lp.lv.chunk_ticking.tickets.update(None);
            game.tick_creature_entities(lp).unwrap();
            assert!(lp.common.lv.bodies.mobs.iter().all(|(key, _)| {
                lp.common
                    .lv
                    .store
                    .base(key)
                    .is_some_and(|base| base.id != cow.id())
            }));
            assert!(indexed(game, Dim::Overworld).is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_lone_mob_or_general_row_moves_under_a_new_id_and_a_ridden_pig_keeps_its_handle() {
    let name = test_name!(
        a_lone_mob_or_general_row_moves_under_a_new_id_and_a_ridden_pig_keeps_its_handle
    );
    with_state_mod(&name, |game, keys| {
        game.with_turn(|game, lp| {
            let charge = &keys.charge;
            // A lone mob: rebuilt under a new id in the other level, its state with it.
            let cow = mob(game, lp, "minecraft:cow", 41);
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    cow,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            let state = game.take_transferred_entity_state(lp, cow.id().get());
            drop_body(lp, Family::Mob, cow.id().get());
            game.detach_entity(lp, cow.id().get());
            assert!(indexed(game, Dim::Overworld).is_empty());
            enter_nether(game, lp);
            let moved = load_transferred_mob(game, lp, mob_tag("minecraft:cow", 41), state);
            let moved = game.entity(lp, moved).unwrap();
            assert_ne!(moved, cow);
            assert_eq!(stored(charge, game, lp, moved), Some(7));
            assert_eq!(indexed(game, Dim::Nether), [(moved.id().get(), 7)]);
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    cow,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    cow,
                    |_, _tx, n| *n = 1
                ),
                Err(PartStateError::Stale)
            );
            assert!(
                !game.entity_attachments.contains_key(&cow.id().get()),
                "no map on the old handle"
            );
            game.set_root_dim(lp, Dim::Overworld).unwrap();

            // A general row: bound at its first store, then moved with its binding.
            let next = game.server.next_entity;
            game.spawn_loaded_entity(lp, (0, 0), robot_tag(42));
            let robot = general_row_id(lp);
            assert!(robot > next);
            let robot = game.entity(lp, robot).unwrap();
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    robot,
                    Clone::clone
                ),
                Ok(0)
            );
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    robot,
                    |_, _tx, n| *n = 9
                ),
                Ok(())
            );
            assert_eq!(
                indexed(game, Dim::Overworld),
                [(robot.id().get(), 9)],
                "first store"
            );
            let state = game.take_transferred_entity_state(lp, robot.id().get());
            drop_body(lp, Family::General, robot.id().get());
            game.detach_entity(lp, robot.id().get());
            enter_nether(game, lp);
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.spawn_loaded_entity(lp, (0, 0), robot_tag(42));
            let arrived = general_row_id(lp);
            game.adopt_transferred_entity_state(lp, arrived, state);
            let arrived = game.entity(lp, arrived).unwrap();
            assert_ne!(arrived, robot);
            assert_eq!(stored(charge, game, lp, arrived), Some(9));
            assert_eq!(
                indexed(game, Dim::Nether),
                [(moved.id().get(), 7), (arrived.id().get(), 9)],
                "bound on transfer adopt"
            );
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    robot,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );

            // A saddled pig a player rides keeps its id across: a guest on it steps into a portal
            // with it, the carrier path starts the guest's trip and parks the pig, and the arrival
            // (`arrive_vehicle`, what the trip's arrival runs once the exit is found) brings it to
            // the other level under the same handle.
            let rider = sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
            let mut tag = mob_tag("minecraft:pig", 43);
            if let Tag::Compound(map) = &mut tag {
                map.insert(
                    "equipment".into(),
                    Tag::compound([(
                        "saddle",
                        Tag::compound([("id", Tag::String("minecraft:saddle".into()))]),
                    )]),
                );
                map.insert("NoAI".into(), Tag::Byte(1));
            }
            let pig = game.load_mob(lp, tag, None).unwrap();
            let pig = game.entity(lp, pig).unwrap();
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    pig,
                    |_, _tx, n| *n = 5
                ),
                Ok(())
            );
            let conn = game.server.lan.as_ref().unwrap().hub.guests[0].conn;
            assert_eq!(game.player(lp, 123), Some(rider));
            assert!(game.start_riding_target(
                lp,
                Target::Guest(conn),
                Target::Mob(pig.id().get()),
                true
            ));
            super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                lp,
                sunrise_core::position::ChunkPos::new(0, 0),
            );
            lp.lv.chunk_ticking.tickets.add_portal((0, 0));
            game.update_chunk_tickets(lp);
            lp.lv
                .portal_states
                .entities
                .entry(pig.id().get())
                .or_default()
                .set_inside(
                    sunrise_core::position::BlockPos::new(1, 70, 3),
                    sunrise_sim::nether_portal::ENTITY_DELAY,
                );
            game.handle_entity_portals(lp);
            game.carry_riders_through_portals(lp);
            assert!(
                game.on_server_trip(conn),
                "the rider's trip carries the pig"
            );
            assert!(
                game.vehicle_waits_in(Dim::Overworld),
                "the pig waits for it"
            );
            assert_eq!(
                stored(charge, game, lp, pig),
                Some(5),
                "still in its level while it waits"
            );
            enter_nether(game, lp);
            let departure = sunrise_gameplay::game::server_side::levels::LevelId::loaded(
                lp,
                game,
                Dim::Overworld,
            )
            .unwrap();
            let arrival = sunrise_gameplay::game::server_side::levels::LevelId::loaded(
                lp,
                game,
                lp.common.lv.dim(),
            )
            .unwrap();
            game.arrive_vehicle(
                lp,
                departure,
                arrival,
                pig.id().get(),
                Vec3::new(1.0, 70.0, 3.0),
                0.0,
                sunrise_gameplay::game::server_side::server_travel::TravelCause::NetherPortal,
                &[],
            );
            assert_eq!(game.side_guest_vehicle(lp, conn), Some(pig.id().get()));
            assert_eq!(game.entity(lp, pig.id().get()), Some(pig));
            assert_eq!(stored(charge, game, lp, pig), Some(5));
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    pig,
                    |_, _tx, n| *n += 1
                ),
                Ok(())
            );
            assert_eq!(stored(charge, game, lp, pig), Some(6));
            assert!(indexed(game, Dim::Nether).contains(&(pig.id().get(), 6)));
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    pig,
                    Clone::clone
                ),
                Ok(6)
            );
            assert!(indexed(game, Dim::Overworld).is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_transfer_inside_an_aborted_action_leaves_the_state_with_the_entity() {
    let name = test_name!(a_transfer_inside_an_aborted_action_leaves_the_state_with_the_entity);
    with_state_mod(&name, |game, keys| {
        game.with_turn(|game, lp| {
            let charge = &keys.charge;
            let cow = mob(game, lp, "minecraft:cow", 51);
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    cow,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            let moved = game.storage_scope(lp, |game, lp, _| {
                assert_eq!(
                    charge.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        cow,
                        |_, _tx, n| *n = 9
                    ),
                    Ok(())
                );
                let state = game.take_transferred_entity_state(lp, cow.id().get());
                drop_body(lp, Family::Mob, cow.id().get());
                game.detach_entity(lp, cow.id().get());
                assert_eq!(
                    indexed(game, Dim::Overworld),
                    [(cow.id().get(), 9)],
                    "the source index keeps its row until the root closes"
                );
                enter_nether(game, lp);
                let moved = load_transferred_mob(game, lp, mob_tag("minecraft:cow", 51), state);
                let moved = game.entity(lp, moved).unwrap();
                assert_eq!(stored(charge, game, lp, moved), Some(9));
                assert_eq!(
                    charge.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        moved,
                        |_, _tx, n| *n = 11
                    ),
                    Ok(())
                );
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                (moved, false)
            });

            // Travel is not undone: the map stays with the cow under its new id, with the writes the
            // action made rolled back; the old handle stays stale and its row is gone.
            assert!(indexed(game, Dim::Overworld).is_empty());
            assert_eq!(
                charge.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    cow,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert!(!game.entity_attachments.contains_key(&cow.id().get()));
            enter_nether(game, lp);
            assert_eq!(stored(charge, game, lp, moved), Some(7));
            assert_eq!(indexed(game, Dim::Nether), [(moved.id().get(), 7)]);

            // Two transfers in one action, A to B and B to C: the second take keeps B's map as it
            // is then (9), but the abort restores what the action first found (7), at C.
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            let a = mob(game, lp, "minecraft:cow", 52);
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    a,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            let (b, c) = game.storage_scope(lp, |game, lp, _| {
                assert_eq!(
                    charge.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        a,
                        |_, _tx, n| *n = 9
                    ),
                    Ok(())
                );
                let state = game.take_transferred_entity_state(lp, a.id().get());
                drop_body(lp, Family::Mob, a.id().get());
                game.detach_entity(lp, a.id().get());
                enter_nether(game, lp);
                let b = load_transferred_mob(game, lp, mob_tag("minecraft:cow", 52), state);
                let b = game.entity(lp, b).unwrap();
                assert_eq!(stored(charge, game, lp, b), Some(9));
                let state = game.take_transferred_entity_state(lp, b.id().get());
                drop_body(lp, Family::Mob, b.id().get());
                game.detach_entity(lp, b.id().get());
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let c = load_transferred_mob(game, lp, mob_tag("minecraft:cow", 52), state);
                let c = game.entity(lp, c).unwrap();
                assert_eq!(stored(charge, game, lp, c), Some(9));
                ((b, c), false)
            });

            assert!(game.transactions.is_empty());
            assert_eq!(
                stored(charge, game, lp, c),
                Some(7),
                "the value the action first found"
            );
            assert_eq!(indexed(game, Dim::Overworld), [(c.id().get(), 7)]);
            for stale in [a, b] {
                assert_eq!(
                    charge.state(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        stale,
                        Clone::clone
                    ),
                    Err(PartStateError::Stale)
                );
                assert!(
                    !game.entity_attachments.contains_key(&stale.id().get()),
                    "nothing left behind"
                );
            }
            enter_nether(game, lp);
            assert_eq!(
                indexed(game, Dim::Nether),
                [(moved.id().get(), 7)],
                "no row for B"
            );

            // Taken inside an action that is rolled back before the arrival is adopted, as a portal
            // arrival waits for a later pass: the arrival carries what the action first found.
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            let late = mob(game, lp, "minecraft:cow", 53);
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    late,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            let state = game.storage_scope(lp, |game, lp, _| {
                assert_eq!(
                    charge.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        late,
                        |_, _tx, n| *n = 9
                    ),
                    Ok(())
                );
                let state = game.take_transferred_entity_state(lp, late.id().get());
                drop_body(lp, Family::Mob, late.id().get());
                game.detach_entity(lp, late.id().get());
                (state, false)
            });
            assert!(game.transactions.is_empty());
            assert_eq!(
                indexed(game, Dim::Overworld),
                [(c.id().get(), 7)],
                "its row retired"
            );
            assert!(!game.entity_attachments.contains_key(&late.id().get()));
            enter_nether(game, lp);
            let arrived = load_transferred_mob(game, lp, mob_tag("minecraft:cow", 53), state);
            let arrived = game.entity(lp, arrived).unwrap();
            assert_eq!(
                stored(charge, game, lp, arrived),
                Some(7),
                "not the aborted 9"
            );
            assert_eq!(
                indexed(game, Dim::Nether),
                [(moved.id().get(), 7), (arrived.id().get(), 7)]
            );

            // Both at once: A to B adopted inside the action, then B taken again and the action
            // rolled back before C arrives. The arrival carries what the action first found at A.
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            let first = mob(game, lp, "minecraft:cow", 54);
            assert_eq!(
                charge.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    first,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            let (state, second) = game.storage_scope(lp, |game, lp, _| {
                assert_eq!(
                    charge.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        first,
                        |_, _tx, n| *n = 9
                    ),
                    Ok(())
                );
                let state = game.take_transferred_entity_state(lp, first.id().get());
                drop_body(lp, Family::Mob, first.id().get());
                game.detach_entity(lp, first.id().get());
                enter_nether(game, lp);
                let second = load_transferred_mob(game, lp, mob_tag("minecraft:cow", 54), state);
                let second = game.entity(lp, second).unwrap();
                assert_eq!(stored(charge, game, lp, second), Some(9));
                let state = game.take_transferred_entity_state(lp, second.id().get());
                drop_body(lp, Family::Mob, second.id().get());
                game.detach_entity(lp, second.id().get());
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                ((state, second), false)
            });
            assert!(game.transactions.is_empty());
            let third = load_transferred_mob(game, lp, mob_tag("minecraft:cow", 54), state);
            let third = game.entity(lp, third).unwrap();
            assert_eq!(
                stored(charge, game, lp, third),
                Some(7),
                "not the aborted 9"
            );
            for stale in [first, second] {
                assert_eq!(
                    charge.state(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        stale,
                        Clone::clone
                    ),
                    Err(PartStateError::Stale)
                );
                assert!(
                    !game.entity_attachments.contains_key(&stale.id().get()),
                    "nothing left behind"
                );
            }
            assert_eq!(
                indexed(game, Dim::Overworld),
                [(c.id().get(), 7), (third.id().get(), 7)]
            );
            enter_nether(game, lp);
            assert_eq!(
                indexed(game, Dim::Nether),
                [(moved.id().get(), 7), (arrived.id().get(), 7)],
                "no row for B"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn entity_part_state_on_a_player_a_vanilla_family_or_an_unknown_type_refuses_the_load() {
    let name = test_name!(
        entity_part_state_on_a_player_a_vanilla_family_or_an_unknown_type_refuses_the_load
    );
    const CHILD: &str = "SUNRISE_ENTITY_PART_STATE_KIND";
    if super::native_entity_refs::tests::run_fresh_cases(
        &name,
        CHILD,
        &["player", "boat", "minecart", "unknown"],
    ) {
        return;
    }
    let (kind, reason) = match std::env::var(CHILD).unwrap().as_str() {
        "player" => (
            "minecraft:player",
            "players: respawn identity is not decided",
        ),
        "boat" => ("minecraft:oak_boat", "no entity part runs on this kind"),
        "minecart" => ("minecraft:minecart", "no entity part runs on this kind"),
        _ => ("part_state:nothing", "no such entity type"),
    };
    let loaded = std::panic::catch_unwind(AssertUnwindSafe(|| {
        with_mod(
            StateMod {
                refused: Some(kind),
                keys: Arc::new(Mutex::new(None)),
            },
            |_| {},
        );
    }));
    let panic = loaded.expect_err("the load is refused");
    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    let refusal = format!(
        "part_state: entity part {}::Charge on {kind}: state part_state:charge of type i32 \
         refused: entity type {kind}: {reason}",
        module_path!()
    );
    assert!(message.contains("Mod parts refused:"), "{message}");
    assert!(message.contains(&refusal), "{message}");
    // The accepted kinds of the same mod are not named.
    for accepted in ["minecraft:cow", "minecraft:pig", "part_state:robot"] {
        assert!(!message.contains(&format!("on {accepted}:")), "{message}");
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
