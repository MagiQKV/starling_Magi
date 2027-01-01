//! #792 stage 4: the general rows' tick pass through the game fixture. The
//! fixture part advances a per-row counter attachment (#796: the sole
//! per-entity store) and records the callback trace; the tests pin the
//! acceptance matrix's ordering, residency and containment rows against the
//! pass's own contract, with the vanilla orderings cited where they hold.
use mod_api::{
    AttachmentCodec, AttachmentDescriptor, AttachmentError, AttachmentKey, EntityPart,
    EntityTickPreEvent, Flow, GeneralEntityCategory, GeneralEntityTickEvent, GeneralSavePolicy,
    Holder, Hooks, HostSide, Registrar, ServerHost,
};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use sunrise_core::nbt::{Compound, Tag};
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
#[cfg(test)]
use sunrise_gameplay_common::game::general::{
    GeneralEntityRecord, GeneralTypeEnvelope, Vec3, format,
};
use sunrise_gameplay_common::game::general::{general_key, record_from_compound};
use sunrise_sim::store::{key::EntityKey, occupant::ServerOccupant};

/// The fixture counter: an attachment with a codec, so a saved row resumes
/// its count and a quarantined record keeps it in its bytes.
const COUNTER_CODEC: AttachmentCodec<i32> = AttachmentCodec {
    encode: |n, _| Ok(Some([("n".into(), Tag::Int(*n))].into())),
    decode: |tag: &Compound, _| match tag.get_str("n") {
        Some(Tag::Int(n)) => Ok(*n),
        _ => Err(AttachmentError::Decode),
    },
};

fn counter_key() -> AttachmentKey<i32> {
    mod_api::testing::attachment_key("mymod", "counter")
}

/// What the part saw, in call order: each row's id.
type Trace = Arc<Mutex<Vec<u32>>>;

/// The whole pass's global pair and ticks, in call order: a row's id and
/// which moment it heard — the flat rider order and the cancel rules are
/// asserted against this.
type Events = Arc<Mutex<Vec<(u32, &'static str)>>>;

/// What a listener does from inside one row's callback: the liveness tests'
/// mid-pass removals and dismounts, armed by the test before the tick.
enum OnTick {
    Nothing,
    /// From this row's callback, queue the named row's removal
    /// (`entity_remove`: it stays in the list until the sweep).
    Remove(u32),
    /// From this row's callback, take the named row off its vehicle.
    Dismount(u32),
    /// From this row's callback, spawn a robot and publish its id here.
    Spawn(Arc<Mutex<Option<u32>>>),
}

/// The fixture part: `test:counter` of the acceptance matrix. It carries no
/// per-instance state — two rows of one type share this one part, and their
/// counters live apart in their attachments.
struct Counter {
    counter: AttachmentKey<i32>,
    pub trace: Trace,
    events: Events,
    /// Panics on this row's first tick only, after its write: the
    /// containment row's failing subscriber (0 arms nothing — a test sets
    /// its target once its rows have ids).
    panic_on: Arc<std::sync::atomic::AtomicU32>,
    /// What the row's callback does to another row before it records itself.
    action: Arc<Mutex<OnTick>>,
    fired: std::sync::atomic::AtomicBool,
}

#[mod_api::sunrise_part]
impl EntityPart for Counter {
    fn general_entity_tick(&self, event: &mut GeneralEntityTickEvent<'_>) {
        let entity = event
            .subject
            .with_view(|view| view.handle())
            .expect("live resident general entity");
        let host = event.subject.host();
        let holder = Holder::Entity(entity.id().get());
        let value = self.counter.get(host, holder, Clone::clone).unwrap() + 1;
        self.counter.set(host, holder, value).unwrap();
        if self.panicking_on() == Some(entity.id().get())
            && !self.fired.swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            assert_eq!(
                event
                    .subject
                    .with_view(|mut view| view.set_delta_movement([7.0, 8.0, 9.0])),
                Some(true)
            );
            panic!("general entity tick boom");
        }
        let action = std::mem::replace(&mut *self.action.lock().unwrap(), OnTick::Nothing);
        let other = |id: u32| {
            mod_api::EntityRef::new(
                entity.epoch(),
                mod_api::EntityId::new(id).unwrap(),
                mod_api::Incarnation::ENTITY,
            )
        };
        match action {
            OnTick::Nothing => {}
            OnTick::Remove(id) => {
                assert!(other(id).discard(host));
            }
            OnTick::Dismount(id) => {
                assert!(other(id).stop_riding(host));
            }
            OnTick::Spawn(spawned) => {
                let level = host.level("minecraft:overworld").unwrap();
                let general = mod_api::EntitySpawn::new(mod_api::SpawnBody::General);
                let made = level.spawn_entity(host, "mymod:robot", [0.5, 64.0, 0.5], &general);
                *spawned.lock().unwrap() = made.map(|entity| entity.id().get());
            }
        }
        self.events
            .lock()
            .unwrap()
            .push((entity.id().get(), "tick"));
        self.trace.lock().unwrap().push(entity.id().get());
    }
}

impl Counter {
    fn panicking_on(&self) -> Option<u32> {
        let target = self.panic_on.load(std::sync::atomic::Ordering::Relaxed);
        (target != 0).then_some(target)
    }
}

/// Declares the two fixture types and attaches the counter part to
/// `mymod:robot`; `ghost` stays part-free for the zero-callback rows. The
/// same mod listens to the entity tick gates, records the global pair into
/// the events log, cancels the row named by `cancel_on` when armed, and
/// queues the removal of `pre_victim` from `pre_on`'s own Pre.
struct Declare {
    pub trace: Trace,
    events: Events,
    panic_on: Arc<std::sync::atomic::AtomicU32>,
    action: Arc<Mutex<OnTick>>,
    cancel_on: Arc<std::sync::atomic::AtomicU32>,
    pre_on: Arc<std::sync::atomic::AtomicU32>,
    pre_victim: Arc<std::sync::atomic::AtomicU32>,
}

#[mod_api::__subscriptions]
impl Hooks for Declare {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let counter = r
            .register_attachment_type(
                AttachmentDescriptor::new("mymod:counter", || 0i32).serialize(COUNTER_CODEC),
            )
            .unwrap();
        for (path, save) in [("robot", true), ("ghost", false)] {
            r.declare_general_entity(
                path,
                GeneralEntityCategory::Misc,
                0.8,
                1.9,
                None,
                if save {
                    GeneralSavePolicy::Save
                } else {
                    GeneralSavePolicy::NoSave
                },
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
        r.entity_part(
            "mymod:robot",
            Counter {
                counter,
                trace: self.trace.clone(),
                events: self.events.clone(),
                panic_on: self.panic_on.clone(),
                action: self.action.clone(),
                fired: std::sync::atomic::AtomicBool::new(false),
            },
        );
    }
    fn entity_tick_pre(&self, host: HostSide<'_>, event: &mut EntityTickPreEvent<'_>) -> Flow {
        let HostSide::Server(host) = host else {
            panic!("server fixture");
        };
        let entity = event.entity;
        self.events.lock().unwrap().push((entity, "pre"));
        if self.pre_on.load(std::sync::atomic::Ordering::Relaxed) == entity {
            let victim = self.pre_victim.load(std::sync::atomic::Ordering::Relaxed);
            let victim = host
                .entity(victim)
                .expect("the victim is a live row at the remover's Pre");
            assert!(victim.discard(host));
        }
        if self.cancel_on.load(std::sync::atomic::Ordering::Relaxed) == entity {
            return Flow::Cancel;
        }
        Flow::Continue
    }
    fn entity_tick_post(&self, _: HostSide<'_>, event: &mut mod_api::EntityTickPostEvent<'_>) {
        self.events.lock().unwrap().push((event.entity, "post"));
    }
    fn entity_join_level(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityJoinLevelEvent<'_>,
    ) -> Flow {
        SPAWN_HEARD
            .lock()
            .unwrap()
            .push((event.subject.id().get(), "join"));
        let answer = SPAWN_ON_JOIN.swap(false, std::sync::atomic::Ordering::SeqCst);
        if answer && event.kind == "mymod:robot" {
            let level = host.level("minecraft:overworld").unwrap();
            let general = mod_api::EntitySpawn::new(mod_api::SpawnBody::General);
            let other = level.spawn_entity(host, "mymod:robot", [6.5, 65.5, 2.5], &general);
            SPAWN_HEARD
                .lock()
                .unwrap()
                .extend(other.map(|entity| (entity.id().get(), "summoned")));
        }
        Flow::Continue
    }
    fn entities_load(&self, _: &mut dyn ServerHost, _: &mut mod_api::EntitiesLoadEvent<'_>) {
        SPAWN_HEARD.lock().unwrap().push((0, "load"));
    }
}

/// The joins and chunk loads the fixture mod heard, and what it summoned from a join.
static SPAWN_HEARD: Mutex<Vec<(u32, &'static str)>> = Mutex::new(Vec::new());
/// Armed: the next robot's join summons another robot.
static SPAWN_ON_JOIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The store key of the live entity `id` names.
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> EntityKey {
    sunrise_gameplay_common::game::commands_common::entity_key_of(&lp.common.lv.store, id).unwrap()
}

/// A counter fixture game. The registration phase is scoped around the whole
/// fixture: the harness re-runs the mods' `register` while the game builds,
/// and a general type is only declared while that phase is current. The
/// runtime initializes before the scope: a scope entered before the platform
/// installs its instrumentation writes a fallback nobody reads, and the
/// declaration then refuses as frozen.
fn with_counter(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, Levers)) {
    let declare = Declare {
        trace: Arc::default(),
        events: Arc::default(),
        panic_on: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        action: Arc::new(Mutex::new(OnTick::Nothing)),
        cancel_on: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        pre_on: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        pre_victim: Arc::new(std::sync::atomic::AtomicU32::new(0)),
    };
    let levers = Levers {
        trace: declare.trace.clone(),
        events: declare.events.clone(),
        panic_on: declare.panic_on.clone(),
        action: declare.action.clone(),
        cancel_on: declare.cancel_on.clone(),
        pre_on: declare.pre_on.clone(),
        pre_victim: declare.pre_victim.clone(),
    };
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_platform::__private::RegistrationGuard::open();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mymod", Box::new(declare))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                // The fixture speaks as a server, as the vehicle boundary tests
                // make theirs: attachment writes and the entity tick gates answer
                // only an authoritative game.
                game.options.dedicated = Some(Vec::new());
                game.native_level_opened(lp, sunrise_gameplay_common::game::Dim::Overworld);
                game.build_registries();
                sunrise_gameplay_common::game::test_fixtures::fixture_resident_column(
                    &mut lp.common.lv.world,
                    (0, 0),
                );
            });
            // The registration phase ends before the test's own ticks: a
            // part's writes are storage writes, which only a world's phases
            // take, as the server's own tick runs in World.
            test(game, levers)
        })
    });
}

/// The test's handles into the fixture's listeners.
struct Levers {
    pub trace: Trace,
    events: Events,
    panic_on: Arc<std::sync::atomic::AtomicU32>,
    action: Arc<Mutex<OnTick>>,
    cancel_on: Arc<std::sync::atomic::AtomicU32>,
    pre_on: Arc<std::sync::atomic::AtomicU32>,
    pre_victim: Arc<std::sync::atomic::AtomicU32>,
}

/// One record's save tag at `at`, the format `to_tag` writes.
fn record_at(type_key: &str, uuid: [i32; 4], at: [f64; 3], riders: Vec<Tag>) -> Tag {
    let mut tag = GeneralEntityRecord {
        position: at,
        velocity: [0.0; 3],
        rotation: [0.0, 90.0],
        owner: None,
        custom_name: None,
        custom_name_visible: false,
        base: Default::default(),
        on_ground: false,
        fall_distance: 0.0,
        uuid,
        envelope: GeneralTypeEnvelope {
            type_key: type_key.to_owned(),
            payload_version: 3,
            payload_bytes: Vec::new(),
        },
        passengers: Vec::new(),
    }
    .to_tag();
    if let (Tag::Compound(map), false) = (&mut tag, riders.is_empty()) {
        map.insert(format::PASSENGERS.into(), Tag::List(riders));
    }
    tag
}

/// Spawns one tree of `mymod:robot` records and answers its root's row id.
fn spawn_tree(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    root: [i32; 4],
    at: [f64; 3],
    riders: Vec<Tag>,
) -> u32 {
    game.load_listed(
        lp,
        "mymod:robot",
        None,
        None,
        record_at("mymod:robot", root, at, riders),
    )
    .unwrap();
    row_id(lp, row_key_by_uuid(lp, root).unwrap())
}

/// The live general rows' keys in admission order.
fn live_row_keys(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> Vec<EntityKey> {
    let lv = &lp.common.lv;
    lv.bodies
        .general
        .iter()
        .map(|(key, _)| key)
        .filter(|&key| lv.store.base(key).is_some_and(|base| !base.is_removed()))
        .collect()
}

/// The live general row saved under `uuid`.
fn row_key_by_uuid(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    uuid: [i32; 4],
) -> Option<EntityKey> {
    live_row_keys(lp)
        .into_iter()
        .find(|&key| lp.common.lv.bodies.general.get(key).unwrap().uuid == uuid)
}

/// The wire id the store minted for the row at `key`.
fn row_id(lp: &sunrise_gameplay::game::server_side::ServerTurn, key: EntityKey) -> u32 {
    lp.common.lv.store.base(key).unwrap().id.get()
}

/// The live rows' ids in admission order.
fn row_ids(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<u32> {
    live_row_keys(lp)
        .into_iter()
        .map(|key| row_id(lp, key))
        .collect()
}

/// One entity phase over the current level: what `tick_world` does between
/// its ordered runs, driven by hand. The spawn chunks tick with nobody
/// watching, as vanilla's do (`tickets.update(None)`).
fn tick(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    lp.lv.chunk_ticking.tickets.update(None);
    game.tick_entities_walk(lp, true).unwrap();
}

/// A row's counter, read through the same host surface the part writes.
fn counter(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> i32 {
    counter_key()
        .get(
            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
            Holder::Entity(id),
            Clone::clone,
        )
        .unwrap()
}

/// One robot row, its counter already at `value`.
fn seeded_row(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: [i32; 4],
    value: i32,
) -> u32 {
    let id = spawn_tree(game, lp, uuid, [0.5, 64.0, 0.5], Vec::new());
    counter_key()
        .set(
            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
            Holder::Entity(id),
            value,
        )
        .unwrap();
    id
}

/// One tick of `test:counter` (the matrix's single row): 40 becomes 41.
#[test]
#[ignore = "daily"]
fn counter_advances_one_per_tick() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let id = seeded_row(game, lp, [1, 2, 3, 4], 40);
            assert_eq!(counter(game, lp, id), 40);
            tick(game, lp);
            assert_eq!(counter(game, lp, id), 41);
            assert_eq!(*l.trace.lock().unwrap(), [id]);
        });
    });
}

/// Two instances of one type: the part is shared, their counters are not.
#[test]
#[ignore = "daily"]
fn two_rows_share_the_part_but_not_their_counters() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let first = seeded_row(game, lp, [1, 2, 3, 4], 40);
            let second = seeded_row(game, lp, [5, 6, 7, 8], 7);
            tick(game, lp);
            assert_eq!(
                (counter(game, lp, first), counter(game, lp, second)),
                (41, 8)
            );
            assert_eq!(*l.trace.lock().unwrap(), [first, second]);
        });
    });
}

/// A branching tree three generations deep (root, two children, a
/// grandchild under the first): one phase gives each row its 1, in
/// `tickNonPassenger`'s order — the root, then its rider subtree depth-first
/// (`tickPassenger` recurses before the next rider), a rider never a root.
#[test]
#[ignore = "daily"]
fn parent_ticks_before_its_depth_first_rider_subtree() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let grandchild = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
            let rider = record_at(
                "mymod:robot",
                [9, 9, 9, 9],
                [0.5, 64.0, 0.5],
                vec![grandchild],
            );
            let sibling = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(
                game,
                lp,
                [1, 2, 3, 4],
                [0.5, 64.0, 0.5],
                vec![rider, sibling],
            );
            let ids = row_ids(game, lp);
            let (rider_id, grandchild_id, sibling_id) = (ids[1], ids[2], ids[3]);
            tick(game, lp);
            assert_eq!(
                *l.trace.lock().unwrap(),
                [root, rider_id, grandchild_id, sibling_id]
            );
            for id in ids {
                assert_eq!(counter(game, lp, id), 1);
            }
        })
    });
}

/// A row spawned by a callback during the walk first ticks on the next pass (the tick list's passive swap).
#[test]
#[ignore = "daily"]
fn a_row_joined_during_the_tick_span_ticks_the_next_phase() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let first = seeded_row(game, lp, [1, 2, 3, 4], 40);
            let spawned = Arc::new(Mutex::new(None));
            *l.action.lock().unwrap() = OnTick::Spawn(spawned.clone());
            tick(game, lp);
            let late = spawned
                .lock()
                .unwrap()
                .expect("the callback spawned a robot");
            assert_eq!(row_ids(game, lp), [first, late]);
            assert_eq!(*l.trace.lock().unwrap(), [first]);
            assert_eq!(counter(game, lp, late), 0);
            l.trace.lock().unwrap().clear();
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [first, late]);
            assert_eq!(counter(game, lp, late), 1);
        });
    });
}

/// Removing the last of two riders keeps the walk on the root and the remaining rider, once each.
#[test]
#[ignore = "daily"]
fn a_removed_last_rider_leaves_no_stale_index_link() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let first = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
            let second = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(
                game,
                lp,
                [1, 2, 3, 4],
                [0.5, 64.0, 0.5],
                vec![first, second],
            );
            let ids = row_ids(game, lp);
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [root, ids[1], ids[2]]);
            l.trace.lock().unwrap().clear();
            let last = game.entity(lp, ids[2]).unwrap();
            assert!(
                last.discard(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
            );
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [root, ids[1]]);
        });
    });
}

/// Removing the tree's only rider leaves the root with no stale rider link.
#[test]
#[ignore = "daily"]
fn a_removed_only_rider_leaves_no_stale_index_link() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let rider = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(game, lp, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider]);
            let ids = row_ids(game, lp);
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [root, ids[1]]);
            l.trace.lock().unwrap().clear();
            let only = game.entity(lp, ids[1]).unwrap();
            assert!(
                only.discard(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
            );
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [root]);
        });
    });
}

/// A row a listener discarded from an earlier row's callback gets no
/// callback of its own: `entity_remove` queues the removal and invalidates
/// the handle, and the row stays in the list until the sweep — the walk
/// re-checks liveness at every step, so it ticks nothing more.
#[test]
#[ignore = "daily"]
fn a_listener_discarded_row_gets_no_callback() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let first = seeded_row(game, lp, [1, 2, 3, 4], 0);
            let second = seeded_row(game, lp, [5, 6, 7, 8], 0);
            *l.action.lock().unwrap() = OnTick::Remove(second);
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [first]);
            // Still in the list — no sweep has run — but its removal is queued.
            assert_eq!(lp.common.lv.bodies.general.iter().len(), 2);
            assert!(lp.common.lv.persist.contains_removal(
                &sunrise_gameplay_common::game::commands_common::Target::General(second)
            ));
            assert_eq!(counter(game, lp, second), 0, "no callback ran for it");
        });
    });
}

/// A discarded rider is skipped in `tickPassenger`, but `Entity.setRemoved`
/// dismounts its passenger. `ServerLevel.tick` reads the live mount at the
/// former passenger's own later slot, so it ticks after the vehicle's subtree.
#[test]
#[ignore = "daily"]
fn a_discarded_riders_passenger_ticks_at_its_later_root_slot() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let grandchild = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
            let rider = record_at(
                "mymod:robot",
                [9, 9, 9, 9],
                [0.5, 64.0, 0.5],
                vec![grandchild],
            );
            let sibling = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(
                game,
                lp,
                [1, 2, 3, 4],
                [0.5, 64.0, 0.5],
                vec![rider, sibling],
            );
            let ids = row_ids(game, lp);
            *l.action.lock().unwrap() = OnTick::Remove(ids[1]);
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [root, ids[3], ids[2]]);
        });
    });
}

/// `EntityTickList` does not revisit a slot already passed while mounted.
#[test]
#[ignore = "daily"]
fn a_discarded_riders_passenger_waits_if_its_root_slot_passed() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let grandchild = seeded_row(game, lp, [8, 8, 8, 8], 0);
            let rider = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
            let sibling = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(
                game,
                lp,
                [1, 2, 3, 4],
                [0.5, 64.0, 0.5],
                vec![rider, sibling],
            );
            let ids = row_ids(game, lp);
            let rider = game.entity(lp, ids[2]).unwrap();
            game.entity(lp, grandchild)
                .unwrap()
                .start_riding(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    rider,
                    true,
                )
                .unwrap();
            *l.action.lock().unwrap() = OnTick::Remove(rider.id().get());

            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [root, ids[3]]);

            l.trace.lock().unwrap().clear();
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [grandchild, root, ids[3]]);
        });
    });
}

/// A rider a listener took off its vehicle mid-pass walks as a root from
/// this same pass: the vehicle's subtree no longer holds it (the edge's
/// mount check), and the root walk reaches its place after the vehicle.
#[test]
#[ignore = "daily"]
fn a_listener_dismounted_rider_walks_as_a_root_after() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let first = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
            let second = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(
                game,
                lp,
                [1, 2, 3, 4],
                [0.5, 64.0, 0.5],
                vec![first, second],
            );
            let ids = row_ids(game, lp);
            *l.action.lock().unwrap() = OnTick::Dismount(ids[1]);
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [root, ids[2], ids[1]]);
            let store = &lp.common.lv.store;
            let rider = ServerOccupant::Entity(entity_key(lp, ids[1]));
            assert!(
                store.riding().vehicle_of(rider).is_none(),
                "the rider got off"
            );
        });
    });
}

/// A row discarded from another row's Pre never reaches its own: no
/// bookkeeping, no Pre of its own, no callback.
#[test]
#[ignore = "daily"]
fn a_row_discarded_from_an_earlier_pre_ticks_nothing() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let first = seeded_row(game, lp, [1, 2, 3, 4], 0);
            let second = seeded_row(game, lp, [5, 6, 7, 8], 0);
            l.pre_on.store(first, std::sync::atomic::Ordering::Relaxed);
            l.pre_victim
                .store(second, std::sync::atomic::Ordering::Relaxed);
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [first]);
            assert_eq!(counter(game, lp, second), 0);
        });
    });
}

/// The re-entry oracle: vanilla's `EntityTickList.add` appends to the active
/// map's end, and a level's entities re-enter ticking through the section
/// callbacks when their chunk loads again, so a row that left and returned
/// ticks after a row that joined later and never left. Sunrise's join order
/// is that insertion order (Ari's #792 ruling); the row's fresh admission on
/// reload is its re-entry.
#[test]
#[ignore = "daily"]
fn a_reloaded_row_reenters_ticking_behind_later_joins() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let early = spawn_tree(game, lp, [1, 2, 3, 4], [0.5, 64.0, 0.5], Vec::new());
            let late = spawn_tree(game, lp, [5, 6, 7, 8], [1024.5, 64.0, 0.5], Vec::new());
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [early, late]);
            // The early row's chunk unloads (the later row's stays loaded).
            let mut chunks = game.entity_chunks(lp, &HashSet::from([(0, 0)]), true);
            let (_, mut records) = chunks.remove(0);
            assert_eq!(records.len(), 1);
            l.trace.lock().unwrap().clear();
            // It loads back into a fresh join, behind the row that never left.
            game.load_listed(lp, "mymod:robot", None, None, records.remove(0))
                .unwrap();
            let early_id = row_id(lp, row_key_by_uuid(lp, [1, 2, 3, 4]).unwrap());
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [late, early_id]);
        });
    });
}

/// The save row: a row saved at 41 loads back with its counter and ticks 42
/// from the next phase; its old handle — the id is spent, never reused
/// (`next_entity` only rises) — no longer reaches the row.
#[test]
#[ignore = "daily"]
fn a_reloaded_row_resumes_the_counter_and_refuses_its_old_handle() {
    with_counter(|game, _| {
        game.with_turn(|game, lp| {
            let old = seeded_row(game, lp, [1, 2, 3, 4], 41);
            let mut chunks = game.entity_chunks(lp, &HashSet::from([(0, 0)]), true);
            let (_, mut records) = chunks.remove(0);
            game.load_listed(lp, "mymod:robot", None, None, records.remove(0))
                .unwrap();
            let fresh = row_id(lp, row_key_by_uuid(lp, [1, 2, 3, 4]).unwrap());
            assert_ne!(fresh, old);
            assert_eq!(counter(game, lp, fresh), 41);
            assert!(
                counter_key()
                    .get(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Entity(old),
                        Clone::clone
                    )
                    .is_err()
            );
            tick(game, lp);
            assert_eq!(counter(game, lp, fresh), 42);
        });
    });
}

/// The parking row: a parked level's rows persist untouched — the pass only
/// runs for the level in place — and the first tick after it returns gives
/// the next count.
#[test]
#[ignore = "daily"]
fn a_parked_level_holds_the_counter_until_it_returns() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let id = seeded_row(game, lp, [1, 2, 3, 4], 41);
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                .unwrap();
            for _ in 0..10 {
                tick(game, lp);
            }
            assert!(l.trace.lock().unwrap().is_empty(), "nothing ticked");
            // The row's counter reads through its own level's routing, so read it
            // once its level is back in place: ten parked ticks left it, and the
            // first tick after the return takes it.
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                .unwrap();
            assert_eq!(
                counter(game, lp, id),
                41,
                "the parked level's rows do not tick"
            );
            tick(game, lp);
            assert_eq!(counter(game, lp, id), 42);
        });
    });
}

/// The containment row: a native panic in a row's tick rolls the row's
/// writes back (the counter keeps its value) and disables that mod's
/// `general_entity_tick` for the rest of the session, so later rows and
/// later ticks proceed without invoking the disabled callback again.
#[test]
#[ignore = "daily"]
fn a_panicking_row_rolls_back_and_the_next_tick_proceeds() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::general::tick_tests::a_panicking_row_rolls_back_and_the_next_tick_proceeds",
        || {
            with_counter(|game, l| {
                game.with_turn(|game, lp| {
                    let first = seeded_row(game, lp, [1, 2, 3, 4], 41);
                    let second = seeded_row(game, lp, [5, 6, 7, 8], 7);
                    l.panic_on
                        .store(first, std::sync::atomic::Ordering::Relaxed);
                    tick(game, lp);
                    assert_eq!(
                        mod_api::__private::take_hook_panics(),
                        [mod_api::__private::HookPanicReport {
                            mod_id: "mymod",
                            hook: "general_entity_tick",
                        }]
                    );
                    assert!(
                        l.trace.lock().unwrap().is_empty(),
                        "the panicking mod's general_entity_tick is disabled after its first panic"
                    );
                    assert_eq!(
                        counter(game, lp, first),
                        41,
                        "the panic rolled the Host write back"
                    );
                    assert_eq!(
                        lp.common
                            .lv
                            .store
                            .base(entity_key(lp, first))
                            .unwrap()
                            .velocity,
                        sunrise_core::geometry::Vec3::ZERO,
                        "the panic rolled the scoped subject write back"
                    );
                    assert_eq!(counter(game, lp, second), 7);
                    tick(game, lp);
                    assert!(l.trace.lock().unwrap().is_empty());
                    assert_eq!(counter(game, lp, first), 41);
                    assert_eq!(counter(game, lp, second), 7);
                });
            });
        },
    );
}

/// The ruling's flat order: the vehicle's Pre, tick and Post, then each
/// passenger's own triple, then that passenger's passengers, depth first —
/// a branching three-generation tree spells its whole pass out.
#[test]
#[ignore = "daily"]
fn every_row_gets_its_pre_tick_post_in_the_flat_rider_order() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let grandchild = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
            let rider = record_at(
                "mymod:robot",
                [9, 9, 9, 9],
                [0.5, 64.0, 0.5],
                vec![grandchild],
            );
            let sibling = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(
                game,
                lp,
                [1, 2, 3, 4],
                [0.5, 64.0, 0.5],
                vec![rider, sibling],
            );
            let ids = row_ids(game, lp);
            tick(game, lp);
            assert_eq!(
                *l.events.lock().unwrap(),
                [
                    (root, "pre"),
                    (root, "tick"),
                    (root, "post"),
                    (ids[1], "pre"),
                    (ids[1], "tick"),
                    (ids[1], "post"),
                    (ids[2], "pre"),
                    (ids[2], "tick"),
                    (ids[2], "post"),
                    (ids[3], "pre"),
                    (ids[3], "tick"),
                    (ids[3], "post"),
                ]
            );
        });
    });
}

/// The ruling's cancel rules, the vehicle's side: a canceled vehicle Pre
/// skips only the vehicle — no bookkeeping, no tick, no Post — and its
/// passengers still ride their own ticks.
#[test]
#[ignore = "daily"]
fn a_canceled_vehicle_pre_still_ticks_its_passengers() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let rider = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(game, lp, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![rider]);
            let rider_id = row_ids(game, lp)[1];
            tick(game, lp);
            l.events.lock().unwrap().clear();
            l.cancel_on
                .store(root, std::sync::atomic::Ordering::Relaxed);
            tick(game, lp);
            assert_eq!(
                *l.events.lock().unwrap(),
                [
                    (root, "pre"),
                    (rider_id, "pre"),
                    (rider_id, "tick"),
                    (rider_id, "post"),
                ]
            );
            l.cancel_on.store(0, std::sync::atomic::Ordering::Relaxed);
        });
    });
}

/// The ruling's cancel rules, the passenger's side: a canceled passenger
/// Pre skips only its entity tick and its Post — it still follows its
/// vehicle, the bookkeeping runs, and its own passengers still tick. A
/// stack of three covers the depth.
#[test]
#[ignore = "daily"]
fn a_canceled_passenger_still_follows_and_his_passengers_tick() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let bottom = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
            let middle = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], vec![bottom]);
            let root = spawn_tree(game, lp, [1, 2, 3, 4], [0.5, 64.0, 0.5], vec![middle]);
            let ids = row_ids(game, lp);
            tick(game, lp);
            l.events.lock().unwrap().clear();
            l.cancel_on
                .store(ids[1], std::sync::atomic::Ordering::Relaxed);
            tick(game, lp);
            assert_eq!(
                *l.events.lock().unwrap(),
                [
                    (root, "pre"),
                    (root, "tick"),
                    (root, "post"),
                    (ids[1], "pre"),
                    (ids[2], "pre"),
                    (ids[2], "tick"),
                    (ids[2], "post"),
                ]
            );
            // The canceled passenger still follows its vehicle: its bookkeeping
            // ran, and only its own counter stood still.
            assert_eq!(counter(game, lp, ids[1]), 1);
            assert_eq!(counter(game, lp, root), 2);
            assert_eq!(counter(game, lp, ids[2]), 2);
            l.cancel_on.store(0, std::sync::atomic::Ordering::Relaxed);
        });
    });
}

/// A rider removed in its own Pre gets no tick or Post. Its dismounted
/// passenger ticks at its later root slot, after the sibling rider.
#[test]
#[ignore = "daily"]
fn a_riders_removal_in_pre_leaves_its_passengers_later_root_tick() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let bottom = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
            let middle = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], vec![bottom]);
            let sibling = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(
                game,
                lp,
                [1, 2, 3, 4],
                [0.5, 64.0, 0.5],
                vec![middle, sibling],
            );
            let ids = row_ids(game, lp);
            tick(game, lp);
            l.events.lock().unwrap().clear();
            // The middle rider's own Pre discards it.
            l.pre_on.store(ids[1], std::sync::atomic::Ordering::Relaxed);
            l.pre_victim
                .store(ids[1], std::sync::atomic::Ordering::Relaxed);
            tick(game, lp);
            assert_eq!(
                *l.events.lock().unwrap(),
                [
                    (root, "pre"),
                    (root, "tick"),
                    (root, "post"),
                    (ids[1], "pre"),
                    (ids[3], "pre"),
                    (ids[3], "tick"),
                    (ids[3], "post"),
                    (ids[2], "pre"),
                    (ids[2], "tick"),
                    (ids[2], "post"),
                ]
            );
            assert_eq!(counter(game, lp, ids[1]), 1);
            assert_eq!(counter(game, lp, ids[2]), 2);
            assert_eq!(counter(game, lp, root), 2);
        });
    });
}

/// The liveness check still applies when the rider cancels Pre as it is
/// removed. Its former passenger ticks at its own slot, not in that branch.
#[test]
#[ignore = "daily"]
fn a_riders_removal_in_canceled_pre_leaves_its_passengers_later_root_tick() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            let bottom = record_at("mymod:robot", [8, 8, 8, 8], [0.5, 64.0, 0.5], Vec::new());
            let middle = record_at("mymod:robot", [9, 9, 9, 9], [0.5, 64.0, 0.5], vec![bottom]);
            let sibling = record_at("mymod:robot", [7, 7, 7, 7], [0.5, 64.0, 0.5], Vec::new());
            let root = spawn_tree(
                game,
                lp,
                [1, 2, 3, 4],
                [0.5, 64.0, 0.5],
                vec![middle, sibling],
            );
            let ids = row_ids(game, lp);
            tick(game, lp);
            l.events.lock().unwrap().clear();
            // The middle rider's own Pre discards it and cancels itself.
            l.cancel_on
                .store(ids[1], std::sync::atomic::Ordering::Relaxed);
            l.pre_on.store(ids[1], std::sync::atomic::Ordering::Relaxed);
            l.pre_victim
                .store(ids[1], std::sync::atomic::Ordering::Relaxed);
            tick(game, lp);
            assert_eq!(
                *l.events.lock().unwrap(),
                [
                    (root, "pre"),
                    (root, "tick"),
                    (root, "post"),
                    (ids[1], "pre"),
                    (ids[3], "pre"),
                    (ids[3], "tick"),
                    (ids[3], "post"),
                    (ids[2], "pre"),
                    (ids[2], "tick"),
                    (ids[2], "post"),
                ]
            );
            assert_eq!(counter(game, lp, ids[2]), 2);
            assert_eq!(counter(game, lp, root), 2);
            l.cancel_on.store(0, std::sync::atomic::Ordering::Relaxed);
        });
    });
}

/// The zero-callback row, with riders: five hundred two-row trees of a
/// type no part subscribes to cost the pass one walk and no callback — no
/// call, no event, no type lookup (the slot resolved without subscribers
/// before the walk began) — and each tree costs its one edge through the
/// rider index, not a scan of the rows.
#[test]
#[ignore = "daily"]
fn five_hundred_part_free_trees_walk_each_edge_once_and_allocate_nothing() {
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            for index in 0..500u32 {
                let rider = record_at(
                    "mymod:ghost",
                    [index as i32, 1, 0, 0],
                    [0.5, 64.0, 0.5],
                    Vec::new(),
                );
                game.load_listed(
                    lp,
                    "mymod:ghost",
                    None,
                    None,
                    record_at(
                        "mymod:ghost",
                        [index as i32, 0, 0, 0],
                        [0.5, 64.0, 0.5],
                        vec![rider],
                    ),
                )
                .unwrap();
            }
            assert_eq!(live_row_keys(lp).len(), 1000);
            tick(game, lp);
            assert!(l.trace.lock().unwrap().is_empty());
            tick(game, lp);
            assert_eq!(live_row_keys(lp).len(), 1000);
        });
    });
}

/// #3458's first uncovered test, on the tick's own fixture: a row of a
/// missing mod quarantines byte for byte, survives a second save unchanged,
/// and reinstating the mod restores the row with its counter — 41 resumed,
/// 42 on the next tick.
#[test]
#[ignore = "daily"]
fn quarantine_then_reinstall_restores_the_counter() {
    // With the mod: spawn at 41 and save the record out.
    let mut saved = None;
    with_counter(|game, _| {
        game.with_turn(|game, lp| {
            let id = seeded_row(game, lp, [1, 2, 3, 4], 41);
            tick(game, lp);
            assert_eq!(counter(game, lp, id), 42);
            let mut chunks = game.entity_chunks(lp, &HashSet::from([(0, 0)]), true);
            let (_, mut records) = chunks.remove(0);
            saved = Some(records.remove(0));
        });
    });
    let saved = saved.unwrap();
    // Without it: the record quarantines (its namespace belongs to no
    // loaded package), and a save of that chunk writes the very same bytes
    // back.
    with_game(|game| {
        game.with_turn(|game, lp| {
            lp.common.lv.bodies.others = Default::default();
            game.spawn_loaded_entity(lp, (0, 0), saved.clone());
            assert_eq!(lp.common.lv.bodies.others.iter().len(), 1);
            let mut chunks = game.entity_chunks(lp, &HashSet::from([(0, 0)]), false);
            let (_, mut records) = chunks.remove(0);
            assert_eq!(records.remove(0), saved, "the second save keeps the bytes");
        });
    });
    // With the mod again: the row returns as itself, counter and all.
    with_counter(|game, l| {
        game.with_turn(|game, lp| {
            game.load_listed(lp, "mymod:robot", None, None, saved)
                .unwrap();
            let id = row_id(lp, row_key_by_uuid(lp, [1, 2, 3, 4]).unwrap());
            assert_eq!(counter(game, lp, id), 42);
            tick(game, lp);
            assert_eq!(*l.trace.lock().unwrap(), [id]);
            assert_eq!(counter(game, lp, id), 43);
        });
    });
}

/// #3458's second uncovered test: a summon's insertion of a general type —
/// the path `/summon` drives, `spawn_entity_from_nbt` — answers a target
/// whose network id and position read back (a general row's network id is
/// its own id, until stage 5's tracking gives it a connection-local one).
/// The command's own argument parser still names only vanilla entity types;
/// feeding it the declared general types is the negotiation's follow-up.
#[test]
#[ignore = "daily"]
fn summon_answers_a_target_with_a_network_id() {
    with_counter(|game, _| {
        game.with_turn(|game, lp| {
            let mut tag = record_at("mymod:robot", [1, 2, 3, 4], [0.5, 64.0, 0.5], Vec::new());
            if let Tag::Compound(map) = &mut tag {
                map.insert("id".into(), Tag::String("mymod:robot".into()));
            }
            let target = game.spawn_entity_from_nbt(lp, tag).unwrap();
            let ids = row_ids(game, lp);
            assert_eq!(ids.len(), 1);
            let id = ids[0];
            assert_eq!(
                target,
                sunrise_gameplay_common::game::commands_common::Target::General(id)
            );
            assert_eq!(
                game.network_entity_id(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::General(id)
                ),
                Some(id as i32)
            );
            assert_eq!(
                game.target_position(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::General(id)
                ),
                Some([0.5, 64.0, 0.5])
            );
        });
    });
}

/// A general row spawned by `LevelRef::spawn_entity` is admitted as one
/// record and joins as a fresh spawn: no `entities_load` (no save was read),
/// its join told at the call, and the handle names its own row even when a
/// join listener spawns another row of the type before the call returns.
#[test]
#[ignore = "daily"]
fn spawn_entity_returns_its_own_row_when_a_join_spawns_another() {
    use mod_api::{EntitySpawn, SpawnBody};
    with_counter(|game, _| {
        game.with_turn(|game, lp| {
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            SPAWN_HEARD.lock().unwrap().clear();
            SPAWN_ON_JOIN.store(true, std::sync::atomic::Ordering::SeqCst);
            let missile = game
                .level_spawn_entity(
                    lp,
                    level,
                    "mymod:robot",
                    [2.5, 65.5, 2.5],
                    &EntitySpawn::new(SpawnBody::General),
                )
                .unwrap();
            let heard = std::mem::take(&mut *SPAWN_HEARD.lock().unwrap());
            let other = heard
                .iter()
                .find_map(|&(id, what)| (what == "summoned").then_some(id))
                .unwrap_or_else(|| panic!("the listener summoned no second robot: {heard:?}"));
            assert_ne!(other, missile.id().get());
            assert!(heard.contains(&(missile.id().get(), "join")));
            assert!(!heard.iter().any(|&(_, what)| what == "load"), "{heard:?}");
            let row = |id: u32| {
                let key = general_key(&lp.common.lv, id)?;
                lp.common.lv.store.base(key).map(|base| base.position())
            };
            assert_eq!(row(missile.id().get()), Some(Vec3::new(2.5, 65.5, 2.5)));
            assert_eq!(row(other), Some(Vec3::new(6.5, 65.5, 2.5)));
        });
    });
}

/// `LevelRef::spawn_entity` of a general type: one row, through the insertion
/// `/summon` reaches, with a fresh UUID, the spawn's velocity and rotation, the
/// type's declared payload version and its owner, which reads back and saves as
/// `Owner`. No projectile is made. A body of another family, and a general
/// body for a type that isn't general, refuse with nothing spawned.
#[test]
#[ignore = "daily"]
fn spawn_entity_inserts_a_general_row_with_its_owner() {
    use mod_api::{EntitySpawn, SpawnBody};
    with_counter(|game, _| {
        game.with_turn(|game, lp| {
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let reason = mod_api::SpawnReason::Command;
            let living = EntitySpawn::new(SpawnBody::Living { reason });
            let turret = game
                .level_spawn_entity(lp, level, "minecraft:cow", [2.5, 64.0, 2.5], &living)
                .unwrap();
            let mut spawn = EntitySpawn::new(SpawnBody::General);
            spawn.velocity = [0.5, 0.125, -0.25];
            spawn.rotation = Some([90.0, -15.0]);
            spawn.owner = Some(turret);
            let projectiles = lp.common.lv.bodies.projectiles.iter().len();
            let missile = game
                .level_spawn_entity(lp, level, "mymod:robot", [2.5, 65.5, 2.5], &spawn)
                .unwrap();
            assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), projectiles);
            let owner_uuid =
                sunrise_sim::lan::playerdata::uuid_ints(game.entity_uuid(lp, turret).unwrap());
            let keys = live_row_keys(lp);
            assert_eq!(keys.len(), 1);
            let row = lp.common.lv.bodies.general.get(keys[0]).unwrap();
            let base = lp.common.lv.store.base(keys[0]).unwrap();
            assert_eq!(base.id.get(), missile.id().get());
            assert_eq!(base.position(), Vec3::new(2.5, 65.5, 2.5));
            assert_eq!(base.velocity, Vec3::new(0.5, 0.125, -0.25));
            assert_eq!(row.rotation, [90.0, -15.0]);
            assert_eq!(row.payload_version, 1);
            assert!(row.payload_bytes.is_empty());
            assert_eq!(row.owner, Some(owner_uuid));
            assert_eq!(game.entity_owner(lp, missile), Some(turret));
            // The save keeps the owner, and a load reads it back.
            let record = game
                .general_row_record(lp, missile.id().get(), false)
                .unwrap();
            let tag = record.to_tag();
            assert_eq!(tag.get("Owner"), Some(&Tag::IntArray(owner_uuid.to_vec())));
            assert_eq!(record_from_compound(&tag).unwrap().owner, Some(owner_uuid));
            // A row with no owner answers none, and saves no `Owner`.
            let alone = game
                .level_spawn_entity(
                    lp,
                    level,
                    "mymod:robot",
                    [3.5, 65.5, 2.5],
                    &EntitySpawn::new(SpawnBody::General),
                )
                .unwrap();
            assert_eq!(game.entity_owner(lp, alone), None);
            let record = game
                .general_row_record(lp, alone.id().get(), false)
                .unwrap();
            assert_eq!(record.to_tag().get("Owner"), None);
            // Bodies of another family, and a general body for a mob, refuse.
            let rows = live_row_keys(lp).len();
            let mobs = lp.common.lv.bodies.mobs.iter().len();
            let general = EntitySpawn::new(SpawnBody::General);
            assert_eq!(
                game.level_spawn_entity(lp, level, "minecraft:cow", [4.5, 64.0, 2.5], &general),
                None
            );
            assert_eq!(
                game.level_spawn_entity(lp, level, "mymod:robot", [4.5, 64.0, 2.5], &living),
                None
            );
            assert_eq!(
                game.level_spawn_entity(lp, level, "mymod:missing", [4.5, 64.0, 2.5], &general),
                None
            );
            assert_eq!(live_row_keys(lp).len(), rows);
            assert_eq!(lp.common.lv.bodies.mobs.iter().len(), mobs);
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
