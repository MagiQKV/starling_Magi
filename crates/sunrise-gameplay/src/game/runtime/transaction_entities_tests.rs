//! Entities added and removed inside a transaction (#796), on a real `Game`: an abort takes
//! back what the action spawned and undoes what it removed, telling no one; a commit announces
//! joins and runs removals at the root commit; and a spawn refuses near the end of the ids.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU8, Ordering},
};

use mod_api::{
    AttachmentDescriptor, AttachmentKey, EntityConstructingEvent, EntityJoinLevelEvent,
    EntityLeaveLevelEvent, EntityRef, Flow, Hooks, HostSide, HostTransaction, RemovalReason,
    ServerHost,
};
use sunrise_core::nbt::{Tag, parse_snbt};
use sunrise_gameplay_common::game::commands_common::{body_by_id, entity_key_of};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_mod_runtime::attachments::Holder;
use sunrise_sim::mobs::StoredEffect;
use sunrise_sim::store::key::EntityKey;

use super::{Dim, commands::Target, lan_entities::ENTITY_ID_HEADROOM};
use crate::game::server_side::{ServerAt, ServerTurn};

type Game<'g> = crate::game::ServerGame<'g>;

fn at<'a, 'g>(game: &'a mut Game<'g>, lp: &'a mut ServerTurn) -> ServerAt<'a, 'g> {
    ServerAt { g: game, lp }
}

fn mark_key() -> AttachmentKey<i32> {
    mod_api::testing::attachment_key("journal", "mark")
}

/// What the observer heard, in order.
#[derive(Debug, Default, PartialEq)]
struct Heard {
    constructed: Vec<u32>,
    joined: Vec<u32>,
    /// The joined entities told `loaded_from_disk`.
    from_disk: Vec<u32>,
    left: Vec<u32>,
    /// Every join (`true`) and leave (`false`) in the order heard.
    order: Vec<(bool, u32)>,
}

static HEARD: Mutex<Heard> = Mutex::new(Heard {
    constructed: Vec::new(),
    joined: Vec::new(),
    from_disk: Vec::new(),
    left: Vec::new(),
    order: Vec::new(),
});

/// The entity whose join the observer answers with a spawn of its own, what it spawned, and an
/// entity it removes in a transaction of its own that it commits around the spawn.
static ON_JOIN: Mutex<(Option<u32>, Vec<u32>, Option<EntityRef>)> =
    Mutex::new((None, Vec::new(), None));

/// The entity a nested commit removed, still waiting for its removal to run, and then what
/// `entity_kind` answered the listener of the next join for it.
static PENDING: Mutex<Option<EntityRef>> = Mutex::new(None);
static KIND_OF_PENDING: Mutex<Option<Option<String>>> = Mutex::new(None);

/// Where the observer is in the nested script of
/// `a_level_commit_told_inside_another_levels_commit_keeps_its_own_batch`: 0 is off.
static NEST: AtomicU8 = AtomicU8::new(0);

/// Hears construction, joins and leaves; marks each entity it constructs; keeps sheep and
/// snowballs out.
struct Observer;
#[mod_api::__subscriptions]
impl Hooks for Observer {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_attachment_type(AttachmentDescriptor::new("journal:mark", || 0i32))
            .unwrap();
    }
    fn entity_constructing(&self, host: HostSide<'_>, event: &mut EntityConstructingEvent) {
        if let (HostSide::Server(host), Holder::Entity(id)) = (host, event.holder) {
            HEARD.lock().unwrap().constructed.push(id);
            mark_key().set(host, event.holder, 1).unwrap();
        }
    }
    fn entity_join_level(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EntityJoinLevelEvent<'_>,
    ) -> Flow {
        let subject = event.subject.id().get();
        let mut heard = HEARD.lock().unwrap();
        heard.joined.push(subject);
        heard.order.push((true, subject));
        if event.loaded_from_disk {
            heard.from_disk.push(subject);
        }
        drop(heard);
        let pending = PENDING.lock().unwrap().take();
        if let Some(entity) = pending {
            *KIND_OF_PENDING.lock().unwrap() = Some(
                entity
                    .kind(host)
                    .and_then(|key| key.id(host))
                    .map(|name| name.as_str().to_owned()),
            );
        }
        let answers = {
            let mut on_join = ON_JOIN.lock().unwrap();
            (on_join.0 == Some(subject)).then(|| on_join.0.take())
        };
        if answers.is_some() {
            let removes = ON_JOIN.lock().unwrap().2.take();
            let level = host.level("minecraft:overworld").unwrap();
            if let Some(entity) = removes {
                host.transaction(|host, _| {
                    let spawned = level
                        .summon(host, "minecraft:pig", [1.5, 70.0, 1.5], Default::default())
                        .unwrap()
                        .map(|spawned| spawned.id().get());
                    ON_JOIN.lock().unwrap().1.extend(spawned);
                    entity.remove(host, RemovalReason::Discarded);
                    *PENDING.lock().unwrap() = Some(entity);
                    Ok::<_, ()>(())
                })
                .unwrap();
            } else {
                let spawned = level
                    .summon(host, "minecraft:pig", [1.5, 70.0, 1.5], Default::default())
                    .unwrap()
                    .map(|spawned| spawned.id().get());
                ON_JOIN.lock().unwrap().1.extend(spawned);
            }
        }
        let stage = NEST.load(Ordering::SeqCst);
        match (stage, event.kind) {
            // A's commit tells a pig: a command in the nether spawns a zombie, told at once.
            (1, "minecraft:pig") => {
                NEST.store(2, Ordering::SeqCst);
                host.commands().run_command(
                    "execute in minecraft:the_nether run summon minecraft:zombie 1.5 70 1.5",
                );
            }
            // Its listener commits a nether transaction of its own that spawned a cow.
            (2, "minecraft:zombie") => {
                NEST.store(3, Ordering::SeqCst);
                host.transaction(|host, _| {
                    host.commands().run_command(
                        "execute in minecraft:the_nether run summon minecraft:cow 1.5 70 1.5",
                    );
                    Ok::<_, ()>(())
                })
                .unwrap();
            }
            // The cow's join is told while that commit runs: a command in the overworld
            // spawns a chicken, which A's commit still holds.
            (3, "minecraft:cow") => {
                NEST.store(0, Ordering::SeqCst);
                host.commands().run_command(
                    "execute in minecraft:overworld run summon minecraft:chicken 1.5 70 1.5",
                );
            }
            _ => {}
        }
        if matches!(event.kind, "minecraft:sheep" | "minecraft:snowball") {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
    fn entity_leave_level(&self, _: mod_api::HostSide<'_>, event: &mut EntityLeaveLevelEvent<'_>) {
        let mut heard = HEARD.lock().unwrap();
        heard.left.push(event.entity);
        heard.order.push((false, event.entity));
    }
}

/// Runs the test `name` with the observer installed, in a fresh process (installed mods are
/// process-wide), on a dedicated server's overworld with chunk 0 0 loaded.
fn with_observer(name: &str, test: impl FnOnce(&mut Game<'_>, &mut ServerTurn)) {
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
    if run_fresh_cases(name, "SUNRISE_TRANSACTION_ENTITIES_CHILD", &["valid"]) {
        return;
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("journal", Box::new(Observer))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                game.native_joins_skip(lp);
                test(game, lp);
            });
        });
    });
}

/// Summons `kind` with `nbt` at 1.5 70 1.5: its id.
fn summon(game: &mut Game<'_>, lp: &mut ServerTurn, kind: &str, nbt: &str) -> Option<u32> {
    let (Tag::Compound(nbt), _) = parse_snbt(nbt).unwrap() else {
        panic!("not a compound");
    };
    let dim = lp.common.lv.dim().id();
    let level = game.level(lp, dim).unwrap();
    game.level_summon(lp, level, kind, [1.5, 70.0, 1.5], nbt)
        .unwrap()
        .map(|entity| entity.id().get())
}

/// The key of the live mob with wire id `id`.
fn mob_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    entity_key_of(&lp.common.lv.store, id).filter(|&key| lp.common.lv.bodies.mobs.contains(key))
}

/// Whether the boat with wire id `id` still holds its row in the level's boat column.
fn boat_row(lp: &ServerTurn, id: u32) -> bool {
    let lv = &lp.common.lv;
    body_by_id(&lv.store, &lv.bodies.boats, id).is_some()
}

/// Takes what the observer heard so far.
fn heard() -> Heard {
    std::mem::take(&mut *HEARD.lock().unwrap())
}

/// A boat with an announced cow riding it.
fn boat_with_rider(game: &mut Game<'_>, lp: &mut ServerTurn) -> (EntityRef, EntityRef) {
    let boat = summon(game, lp, "minecraft:oak_boat", "{}").unwrap();
    let cow = summon(game, lp, "minecraft:cow", "{}").unwrap();
    let (boat, cow) = (
        game.entity(lp, boat).unwrap(),
        game.entity(lp, cow).unwrap(),
    );
    assert!(game.entity_start_riding(lp, cow, boat, true).is_ok());
    heard();
    (boat, cow)
}

#[test]
#[ignore = "daily"]
fn a_spawn_then_abort_leaves_no_entity_map_or_hook() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_spawn_then_abort_leaves_no_entity_map_or_hook";
    with_observer(NAME, |game, lp| {
        let (mobs, next) = (
            lp.common.lv.bodies.mobs.iter().len(),
            game.server.next_entity,
        );
        let pig = game.storage_scope(lp, |game, lp, _| {
            let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
            assert!(
                game.entity(lp, pig).is_some(),
                "in the level inside the action"
            );
            assert_eq!(
                mark_key().get(&mut at(game, lp), Holder::Entity(pig), Clone::clone),
                Ok(1)
            );
            assert_eq!(heard().constructed, [pig], "constructed at the spawn call");
            (pig, false)
        });

        assert_eq!(game.entity(lp, pig), None);
        assert_eq!(lp.common.lv.bodies.mobs.iter().len(), mobs);
        assert!(!game.entity_attachments.contains_key(&pig));
        assert_eq!(game.entity_uuid_in_level(lp, pig), None);
        game.native_joins_flush(lp, false, 0);
        game.native_leaves_flush(lp);
        assert_eq!(heard(), Heard::default(), "no join and no leave");
        assert_eq!(game.server.next_entity, next + 1, "its id is burnt");
    });
}

#[test]
#[ignore = "daily"]
fn a_mob_removed_in_a_transaction_leaves_once_at_the_root_commit() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_mob_removed_in_a_transaction_leaves_once_at_the_root_commit";
    with_observer(NAME, |game, lp| {
        let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
        game.native_joins_flush(lp, false, 0);
        assert_eq!(heard().joined, [pig]);

        // A removal the transaction takes back never leaves.
        game.storage_scope(lp, |game, lp, _| {
            let entity = game.entity(lp, pig).unwrap();
            assert!(game.entity_discard(lp, entity));
            assert!(
                heard().left.is_empty(),
                "the leave waits for the root commit"
            );
            ((), false)
        });
        assert!(game.entity(lp, pig).is_some(), "the abort brings it back");
        game.native_leaves_flush(lp);
        assert!(heard().left.is_empty(), "an aborted removal is never told");

        // A committed one leaves at the root commit, and once.
        game.storage_scope(lp, |game, lp, _| {
            let entity = game.entity(lp, pig).unwrap();
            assert!(game.entity_discard(lp, entity));
            assert!(
                heard().left.is_empty(),
                "the leave waits for the root commit"
            );
            ((), true)
        });
        assert_eq!(game.entity(lp, pig), None);
        assert_eq!(heard().left, [pig], "told at the root commit");
        game.native_leaves_flush(lp);
        assert!(
            heard().left.is_empty(),
            "the later sweep does not tell it again"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_spawn_joins_at_the_root_commit() {
    const NAME: &str =
        "game::server_side::transaction_entities_tests::a_spawn_joins_at_the_root_commit";
    with_observer(NAME, |game, lp| {
        let pig = game.storage_scope(lp, |game, lp, _| {
            let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
            game.native_joins_flush(lp, false, 0);
            assert!(heard().joined.is_empty(), "the join waits");
            (pig, true)
        });
        assert_eq!(heard().joined, [pig]);
        assert!(game.entity(lp, pig).is_some());
        assert_eq!(
            mark_key().get(&mut at(game, lp), Holder::Entity(pig), Clone::clone),
            Ok(1)
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_join_cancelled_at_commit_leaves_a_stale_handle() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_join_cancelled_at_commit_leaves_a_stale_handle";
    with_observer(NAME, |game, lp| {
        assert_eq!(
            summon(game, lp, "minecraft:sheep", "{}"),
            None,
            "kept out at once"
        );
        heard();
        let sheep_before = lp.common.lv.bodies.mobs.iter().len();
        let sheep = game.storage_scope(lp, |game, lp, _| {
            let sheep =
                summon(game, lp, "minecraft:sheep", "{}").expect("the handle comes back at once");
            assert!(game.entity(lp, sheep).is_some());
            (sheep, true)
        });
        assert_eq!(game.entity(lp, sheep), None);
        assert_eq!(lp.common.lv.bodies.mobs.iter().len(), sheep_before);
        game.native_leaves_flush(lp);
        let heard = heard();
        assert_eq!(heard.joined, [sheep]);
        assert!(heard.left.is_empty(), "never announced, so it never leaves");
    });
}

/// `LevelRef::spawn_entity` of a thrown projectile: its join is told at the call outside a
/// transaction, so a mod keeping it out refuses the call, and at the root commit inside one,
/// with only that spawn in the transaction.
#[test]
#[ignore = "daily"]
fn a_thrown_spawn_joins_at_the_call_or_the_root_commit() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_thrown_spawn_joins_at_the_call_or_the_root_commit";
    with_observer(NAME, |game, lp| {
        use mod_api::{EntitySpawn, Identifier, SpawnBody};
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        let thrown = |game: &mut Game<'_>, lp: &mut ServerTurn, kind: &str| {
            let key = game.item_key(&Identifier::parse(kind).unwrap()).unwrap();
            let item = mod_api::ItemStack::new(key, 1).unwrap();
            let spawn = EntitySpawn::new(SpawnBody::Thrown { item });
            game.level_spawn_entity(lp, level, kind, [1.5, 70.0, 1.5], &spawn)
        };
        let projectiles = lp.common.lv.bodies.projectiles.iter().len();
        let next = game.server.next_entity;
        assert_eq!(
            thrown(game, lp, "minecraft:snowball"),
            None,
            "kept out at once"
        );
        assert_eq!(heard().joined, [next + 1]);
        assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), projectiles);
        let egg = thrown(game, lp, "minecraft:egg").unwrap();
        assert_eq!(heard().joined, [egg.id().get()]);

        let (held, kept_out) = game.storage_scope(lp, |game, lp, _| {
            let held = thrown(game, lp, "minecraft:egg").unwrap();
            let kept_out =
                thrown(game, lp, "minecraft:snowball").expect("the handle comes back at once");
            assert!(heard().joined.is_empty(), "the joins wait");
            ((held, kept_out), true)
        });
        assert_eq!(heard().joined, [held.id().get(), kept_out.id().get()]);
        assert!(game.entity(lp, held.id().get()).is_some());
        assert_eq!(game.entity(lp, kept_out.id().get()), None);
    });
}

#[test]
#[ignore = "daily"]
fn outside_a_transaction_joins_and_leaves_are_told_at_the_call() {
    const NAME: &str = "game::server_side::transaction_entities_tests::outside_a_transaction_joins_and_leaves_are_told_at_the_call";
    with_observer(NAME, |game, lp| {
        let next = game.server.next_entity;
        let boat = summon(game, lp, "minecraft:oak_boat", "{}").unwrap();
        assert_eq!(boat, next + 1);
        assert_eq!(
            heard(),
            Heard {
                constructed: vec![boat],
                joined: vec![boat],
                from_disk: vec![],
                left: vec![],
                order: vec![(true, boat)],
            }
        );
        let entity = game.entity(lp, boat).unwrap();
        assert!(game.entity_discard(lp, entity));
        assert_eq!(heard().left, [boat]);
    });
}

#[test]
#[ignore = "daily"]
fn a_removal_then_abort_keeps_the_row_map_and_rider() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_removal_then_abort_keeps_the_row_map_and_rider";
    with_observer(NAME, |game, lp| {
        let (boat, cow) = boat_with_rider(game, lp);
        let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
        let pig = game.entity(lp, pig).unwrap();
        mark_key()
            .set(&mut at(game, lp), Holder::Entity(boat.id().get()), 7)
            .unwrap();
        heard();
        game.storage_scope(lp, |game, lp, _| {
            assert!(game.entity_discard(lp, boat));
            assert!(game.entity_remove(lp, pig, RemovalReason::Killed));
            assert_eq!(game.entity(lp, boat.id().get()), None, "stale at once");
            assert_eq!(game.entity(lp, pig.id().get()), None);
            assert!(!game.entity_discard(lp, boat), "not removed twice");
            assert!(boat_row(lp, boat.id().get()), "the row stays");
            let mount = |lp: &ServerTurn| game.seated_passenger_vehicle(lp, cow.id().get());
            assert_eq!(mount(lp), Some(boat.id().get()), "the rider stays on");
            ((), false)
        });

        assert_eq!(game.entity(lp, boat.id().get()), Some(boat));
        assert_eq!(game.entity(lp, pig.id().get()), Some(pig));
        assert_eq!(
            mark_key().get(
                &mut at(game, lp),
                Holder::Entity(boat.id().get()),
                Clone::clone
            ),
            Ok(7)
        );
        assert_eq!(game.entity_vehicle(lp, cow), Some(boat));
        assert!(lp.common.lv.persist.removals.is_empty());
        game.native_leaves_flush(lp);
        assert_eq!(heard(), Heard::default());
    });
}

#[test]
#[ignore = "daily"]
fn a_removal_then_commit_runs_each_effect_once() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_removal_then_commit_runs_each_effect_once";
    with_observer(NAME, |game, lp| {
        let (boat, cow) = boat_with_rider(game, lp);
        game.storage_scope(lp, |game, lp, _| {
            assert!(game.entity_discard(lp, boat));
            ((), true)
        });

        assert_eq!(game.entity(lp, boat.id().get()), None);
        assert_eq!(game.entity_vehicle(lp, cow), None, "the rider got off");
        let boat_target = Target::Boat(boat.id().get());
        let queued = lp.common.lv.persist.removals.iter();
        assert_eq!(queued.filter(|(t, _)| *t == boat_target).count(), 1);
        game.native_leaves_flush(lp);
        assert!(!boat_row(lp, boat.id().get()));
        assert_eq!(heard().left, [boat.id().get()], "told once");
    });
}

#[test]
#[ignore = "daily"]
fn a_killed_mobs_oozing_spawns_only_at_commit() {
    const NAME: &str =
        "game::server_side::transaction_entities_tests::a_killed_mobs_oozing_spawns_only_at_commit";
    with_observer(NAME, |game, lp| {
        let zombie = summon(game, lp, "minecraft:zombie", "{}").unwrap();
        let key = mob_key(lp, zombie).unwrap();
        let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
        mob.extra
            .effects
            .push(StoredEffect::new("minecraft:oozing", 600, 0));
        let slimes = |lp: &ServerTurn| {
            let slime = sunrise_sim::mobs::Species::Slime;
            (lp.common.lv.bodies.mobs.iter())
                .filter(|(_, m)| m.species() == slime)
                .count()
        };
        let zombie = game.entity(lp, zombie).unwrap();
        game.storage_scope(lp, |game, lp, _| {
            assert!(game.entity_remove(lp, zombie, RemovalReason::Killed));
            assert_eq!(slimes(lp), 0);
            ((), true)
        });
        assert_eq!(slimes(lp), 2);
        let lv = &lp.common.lv;
        assert!(lv.bodies.mobs.iter().any(|(key, _)| {
            lv.store
                .base(key)
                .is_some_and(|base| base.is_removed() && base.id == zombie.id())
        }));
    });
}

#[test]
#[ignore = "daily"]
fn a_nested_commit_goes_with_its_parents_abort() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_nested_commit_goes_with_its_parents_abort";
    with_observer(NAME, |game, lp| {
        let (boat, cow) = boat_with_rider(game, lp);
        let pig = game.storage_scope(lp, |game, lp, _| {
            let pig = game.storage_scope(lp, |game, lp, _| {
                let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
                assert!(game.entity_discard(lp, boat));
                (pig, true)
            });
            assert!(game.entity(lp, pig).is_some());
            (pig, false)
        });

        assert_eq!(game.entity(lp, pig), None);
        assert_eq!(game.entity(lp, boat.id().get()), Some(boat));
        assert_eq!(game.entity_vehicle(lp, cow), Some(boat));
        game.native_joins_flush(lp, false, 0);
        game.native_leaves_flush(lp);
        assert_eq!(heard().joined, Vec::<u32>::new());
    });
}

#[test]
#[ignore = "daily"]
fn a_nested_abort_takes_back_only_its_own() {
    const NAME: &str =
        "game::server_side::transaction_entities_tests::a_nested_abort_takes_back_only_its_own";
    with_observer(NAME, |game, lp| {
        let (boat, cow) = boat_with_rider(game, lp);
        let (kept, dropped) = game.storage_scope(lp, |game, lp, _| {
            let kept = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let dropped = game.storage_scope(lp, |game, lp, _| {
                let dropped = summon(game, lp, "minecraft:pig", "{}").unwrap();
                assert!(game.entity_discard(lp, boat));
                (dropped, false)
            });
            assert_eq!(game.entity(lp, dropped), None);
            assert_eq!(game.entity(lp, boat.id().get()), Some(boat));
            ((kept, dropped), true)
        });

        assert!(game.entity(lp, kept).is_some());
        assert_eq!(game.entity_vehicle(lp, cow), Some(boat));
        game.native_leaves_flush(lp);
        assert_eq!(
            heard(),
            Heard {
                constructed: vec![kept, dropped],
                joined: vec![kept],
                from_disk: vec![],
                left: vec![],
                order: vec![(true, kept)],
            }
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_spawned_then_removed_entity_never_joins_or_leaves() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_spawned_then_removed_entity_never_joins_or_leaves";
    with_observer(NAME, |game, lp| {
        let kept = game.storage_scope(lp, |game, lp, _| {
            let boat = summon(game, lp, "minecraft:oak_boat", "{}").unwrap();
            let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let kept = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let entity = game.entity(lp, boat).unwrap();
            assert!(game.entity_discard(lp, entity));
            let entity = game.entity(lp, pig).unwrap();
            assert!(game.entity_discard(lp, entity));
            (kept, true)
        });
        game.native_leaves_flush(lp);
        game.native_joins_flush(lp, false, 0);
        let heard = heard();
        assert_eq!(heard.joined, [kept]);
        assert!(heard.left.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn another_writer_sees_the_spawn_and_its_writes_roll_back() {
    const NAME: &str = "game::server_side::transaction_entities_tests::another_writer_sees_the_spawn_and_its_writes_roll_back";
    with_observer(NAME, |game, lp| {
        let witness = summon(game, lp, "minecraft:cow", "{}").unwrap();
        let pig = game.storage_scope(lp, |game, lp, _| {
            let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
            // A second mod, lent the host inside the same action.
            let mut host_at = at(game, lp);
            let host: &mut dyn ServerHost = &mut host_at;
            assert!(host.entity(pig).is_some(), "it sees the spawn");
            mark_key().set(host, Holder::Entity(pig), 5).unwrap();
            mark_key().set(host, Holder::Entity(witness), 5).unwrap();
            (pig, false)
        });

        assert_eq!(game.entity(lp, pig), None);
        assert!(!game.entity_attachments.contains_key(&pig));
        assert_eq!(
            mark_key().get(&mut at(game, lp), Holder::Entity(witness), Clone::clone),
            Ok(1)
        );
    });
}

#[test]
#[ignore = "daily"]
fn ids_never_go_back_and_a_stale_handle_names_no_later_entity() {
    const NAME: &str = "game::server_side::transaction_entities_tests::ids_never_go_back_and_a_stale_handle_names_no_later_entity";
    with_observer(NAME, |game, lp| {
        let (aborted, handle) = game.storage_scope(lp, |game, lp, _| {
            let aborted = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let handle = game.entity(lp, aborted).unwrap();
            ((aborted, handle), false)
        });
        let next = summon(game, lp, "minecraft:pig", "{}").unwrap();
        assert_eq!(next, aborted + 1);
        assert!(game.server.next_entity >= next);
        assert_eq!(game.native_entity_target(lp, handle), None);
        assert_eq!(game.entity(lp, aborted), None);
    });
}

#[test]
#[ignore = "daily"]
fn late_id_kinds_spawned_then_aborted_are_removed() {
    const NAME: &str = "game::server_side::transaction_entities_tests::late_id_kinds_spawned_then_aborted_are_removed";
    with_observer(NAME, |game, lp| {
        let counts = |lp: &ServerTurn| {
            let bodies = &lp.common.lv.bodies;
            [
                bodies.tnts.iter().len(),
                bodies.falling.iter().len(),
                bodies.rockets.iter().len(),
                bodies.tridents.iter().len(),
                bodies.projectiles.iter().len(),
            ]
        };
        let before = counts(lp);
        game.storage_scope(lp, |game, lp, _| {
            for (kind, nbt) in [
                ("minecraft:tnt", "{fuse:80s}"),
                (
                    "minecraft:falling_block",
                    "{BlockState:{Name:\"minecraft:sand\"},Time:1}",
                ),
                ("minecraft:firework_rocket", "{LifeTime:20}"),
                ("minecraft:trident", "{}"),
                ("minecraft:arrow", "{}"),
            ] {
                summon(game, lp, kind, nbt).unwrap();
            }
            assert_eq!(counts(lp), before.map(|n| n + 1));
            ((), false)
        });
        assert_eq!(counts(lp), before);
        game.native_joins_flush(lp, false, 0);
        assert!(heard().joined.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn a_traveller_arriving_inside_an_aborted_action_stays() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_traveller_arriving_inside_an_aborted_action_stays";
    with_observer(NAME, |game, lp| {
        game.set_root_dim(lp, Dim::Nether).unwrap();
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let item = summon(
            game,
            lp,
            "minecraft:item",
            "{Item:{id:\"minecraft:diamond\",count:3}}",
        );
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        let diamonds = |lp: &ServerTurn| {
            (lp.common.lv.bodies.items.iter())
                .filter(|(_, d)| &*d.stack.item == "minecraft:diamond")
                .count()
        };
        game.storage_scope(lp, |game, lp, _| {
            // As `/execute in the_nether run tp …` does from inside the action.
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert!(game.teleport_to_level(
                lp,
                Target::Item(item.unwrap()),
                Dim::Overworld,
                [1.5, 70.0, 1.5],
                None
            ));
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert_eq!(diamonds(lp), 0, "the crossing waits for the outer boundary");
            ((), false)
        });
        game.drain_transfers(lp);
        assert_eq!(
            diamonds(lp),
            1,
            "arrived, and not taken out with the spawns"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_hook_teleport_into_another_level_follows_its_transaction() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_hook_teleport_into_another_level_follows_its_transaction";
    with_observer(NAME, |game, lp| {
        use crate::game::server_side::journal_level_write::JournalLevelWrite;
        use mod_api::LevelWriteHost;
        game.set_root_dim(lp, Dim::Nether).unwrap();
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
        let entity = game.entity(lp, pig).unwrap();
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        for commit in [false, true] {
            game.storage_scope(lp, |game, lp, _| {
                let mut journal = JournalLevelWrite::new(lp, game, level).unwrap();
                let writer: &mut dyn LevelWriteHost = &mut journal;
                assert!(writer.entity_teleport_to_level(
                    entity,
                    "minecraft:the_nether",
                    [1.5, 70.0, 1.5],
                    None
                ));
                ((), commit)
            });
            game.drain_transfers(lp);
            assert_eq!(
                mob_key(lp, pig).is_some(),
                !commit,
                "an abort keeps the pig here and a commit sends it on"
            );
        }
        game.set_root_dim(lp, Dim::Nether).unwrap();
        assert_eq!(
            lp.common.lv.bodies.mobs.iter().count(),
            1,
            "the committed move arrived"
        );
    });
}

#[test]
#[ignore = "daily"]
fn an_aborted_spawn_is_in_no_tracking_pass() {
    const NAME: &str =
        "game::server_side::transaction_entities_tests::an_aborted_spawn_is_in_no_tracking_pass";
    with_observer(NAME, |game, lp| {
        // Above the guest's fixed entity id.
        game.server.next_entity = 100;
        let _rx = crate::game::server_side::lan::world_spawn_sync_tests::host_for(game, lp);
        let tracked = |game: &mut Game<'_>, lp: &mut ServerTurn, id: u32| {
            let row =
                sunrise_sim::lan::track::TrackKey::Entity(sunrise_sim::lan::track::TrackTag { id });
            game.with_lan_live(lp, |_, keys| keys.contains(&row))
                .expect("a hub at rest")
        };
        let aborted = game.storage_scope(lp, |game, lp, _| {
            let aborted = summon(game, lp, "minecraft:pig", "{}").unwrap();
            (aborted, false)
        });
        let committed = game.storage_scope(lp, |game, lp, _| {
            let committed = summon(game, lp, "minecraft:pig", "{}").unwrap();
            (committed, true)
        });
        assert!(!tracked(game, lp, aborted));
        assert!(tracked(game, lp, committed));
    });
}

/// One mod spawn function, called with everything it needs: whether it spawned.
type Spawn = fn(&mut Game<'_>, &mut ServerTurn, Fixture) -> bool;

#[derive(Clone, Copy)]
struct Fixture {
    level: mod_api::LevelRef,
    mob: EntityRef,
}

#[test]
#[ignore = "daily"]
fn exhausted_ids_refuse_every_mod_spawn() {
    const NAME: &str =
        "game::server_side::transaction_entities_tests::exhausted_ids_refuse_every_mod_spawn";
    let rows: [(&str, Spawn); 14] = [
        ("summon", |game, lp, _| {
            summon(game, lp, "minecraft:pig", "{}").is_some()
        }),
        ("level_spawn_falling_block", |game, lp, f| {
            let sand = (game.pack.assets.registry)
                .default_state("minecraft:sand")
                .unwrap();
            game.level_spawn_falling_block(
                lp,
                f.level,
                sand,
                [1.5, 72.0, 1.5],
                [0.0; 3],
                Default::default(),
            )
            .unwrap()
            .is_some()
        }),
        ("entity_spawn_at_location", |game, lp, f| {
            let stack = ItemStack::new("minecraft:stone", 1);
            game.entity_spawn_at_location(lp, f.mob, stack, 0.0)
                .is_some()
        }),
        ("drop_at", |game, lp, _| {
            let before = lp.common.lv.bodies.items.iter().len();
            game.drop_at(lp, [1, 70, 1], ItemStack::new("minecraft:stone", 1));
            lp.common.lv.bodies.items.iter().len() > before
        }),
        ("level_spawn_mob", |game, lp, f| {
            let reason = mod_api::SpawnReason::Command;
            (game.level_spawn_mob(lp, f.level, "minecraft:cow", [1.5, 70.0, 1.5], reason)).is_some()
        }),
        ("level_spawn_entity", |game, lp, f| {
            let reason = mod_api::SpawnReason::Command;
            let spawn = mod_api::EntitySpawn::new(mod_api::SpawnBody::Living { reason });
            (game.level_spawn_entity(lp, f.level, "minecraft:cow", [1.5, 70.0, 1.5], &spawn))
                .is_some()
        }),
        ("level_block_drops", |game, lp, f| {
            game.level_block_drops(lp, f.level, [1, 70, 1], None, None)
                .is_some()
        }),
        ("level_explode", |game, lp, f| {
            let none = mod_api::ExplosionInteraction::None;
            let settings = mod_api::ExplosionSettings::default();
            (game.level_explode(
                lp,
                f.level,
                None,
                [1.5, 70.0, 14.5],
                1.0,
                false,
                none,
                settings,
            ))
            .is_ok()
        }),
        ("level_pop_resource", |game, lp, f| {
            let stack = ItemStack::new("minecraft:stone", 1);
            game.level_pop_resource(lp, f.level, [1, 70, 1], stack)
                .is_some()
        }),
        ("level_spawn_item", |game, lp, f| {
            let stack = ItemStack::new("minecraft:stone", 1);
            (game.level_spawn_item(lp, f.level, 1.5, 70.0, 1.5, stack, 10)).is_some()
        }),
        ("level_spawn_item_with_motion", |game, lp, f| {
            let stack = ItemStack::new("minecraft:stone", 1);
            game.level_spawn_item_with_motion(lp, f.level, 1.5, 70.0, 1.5, stack, [0.0; 3], 10)
                .is_some()
        }),
        ("living_drop", |game, lp, f| {
            let living = game.living(lp, f.mob).unwrap();
            let stack = ItemStack::new("minecraft:stone", 1);
            game.living_drop(lp, living, stack, true, false).is_some()
        }),
        ("player_drop_stack", |game, lp, _| {
            let player = game.player(lp, 123).unwrap();
            let stack = ItemStack::new("minecraft:stone", 1);
            game.player_drop_stack(lp, player, stack, false).is_none()
        }),
        ("spawn_projectile_from_rotation", |game, lp, f| {
            // An egg: the observer keeps snowballs out, and a refused join gives no handle.
            let owner = game.living(lp, f.mob).unwrap();
            let egg = mod_api::Identifier::parse("minecraft:egg").unwrap();
            let stack = ItemStack::new("minecraft:egg", 1);
            (game.spawn_projectile_from_rotation(lp, owner, &egg, &stack, 0.0, 1.5, 1.0)).is_some()
        }),
    ];
    with_observer(NAME, |game, lp| {
        let player = sunrise_sim::motion::PlayerMotion::new(
            game.motion,
            sunrise_core::geometry::Vec3::new(1.5, 70.0, 1.5),
        );
        let console_body = Box::new(player);
        game.with_console_body(lp, console_body, |game, lp| {
            crate::game::native_entity_refs::tests::bind_local_player(game, lp, 20, 123);
            game.server.serving = Some(crate::game::server_side::integrated::Serving::fixture(0));
            let mob = summon(game, lp, "minecraft:zombie", "{}").unwrap();
            let dim = lp.common.lv.dim().id();
            let fixture = Fixture {
                level: game.level(lp, dim).unwrap(),
                mob: game.entity(lp, mob).unwrap(),
            };
            // Each spawns below the headroom; ids only ever go up.
            let last = u32::MAX - ENTITY_ID_HEADROOM;
            game.server.next_entity = last - 1024;
            for (name, spawn) in rows {
                assert!(spawn(game, lp, fixture), "{name} spawns below the headroom");
            }
            assert!(!game.native_lifecycle.ids_exhausted_told);
            game.server.next_entity = last;
            for (name, spawn) in rows {
                let entities = game.live_entity_ids(lp).len();
                assert!(!spawn(game, lp, fixture), "{name} refuses");
                assert_eq!(game.server.next_entity, last, "{name} takes no id");
                assert_eq!(
                    game.live_entity_ids(lp).len(),
                    entities,
                    "{name} adds nothing"
                );
            }
            assert!(game.native_lifecycle.ids_exhausted_told);
        })
    });
}

#[test]
#[ignore = "daily"]
fn exhausted_ids_stop_the_tick_spawners() {
    const NAME: &str =
        "game::server_side::transaction_entities_tests::exhausted_ids_stop_the_tick_spawners";
    with_observer(NAME, |game, lp| {
        game.server.next_entity = u32::MAX - ENTITY_ID_HEADROOM - 1;
        game.tick_spawners(lp);
        assert!(!game.native_lifecycle.ids_exhausted_told);
        game.server.next_entity = u32::MAX - ENTITY_ID_HEADROOM;
        game.tick_spawners(lp);
        assert!(game.native_lifecycle.ids_exhausted_told, "named in the log");
        assert_eq!(game.server.next_entity, u32::MAX - ENTITY_ID_HEADROOM);
    });
}

#[test]
#[ignore = "daily"]
fn an_aborted_spawn_puts_back_the_raw_record_it_wrote_over() {
    const NAME: &str = "game::server_side::transaction_entities_tests::an_aborted_spawn_puts_back_the_raw_record_it_wrote_over";
    with_observer(NAME, |game, lp| {
        // Crystals are kept as raw records by kind and position: a second one at the same place
        // writes over the first's.
        let own = summon(game, lp, "minecraft:end_crystal", r#"{Tags:["own"]}"#).unwrap();
        game.storage_scope(lp, |game, lp, _| {
            summon(game, lp, "minecraft:end_crystal", r#"{Tags:["aborted"]}"#).unwrap();
            ((), false)
        });

        assert!(game.entity(lp, own).is_some());
        let saved = game.entity_chunks(lp, &std::collections::HashSet::from([(0, 0)]), false);
        let tags: Vec<_> = saved
            .iter()
            .flat_map(|(_, records)| records)
            .filter_map(|record| record.get("Tags").cloned())
            .collect();
        let own_tags = Tag::List(vec![Tag::String("own".into())]);
        assert_eq!(tags, [own_tags], "the crystal is saved with its own record");
    });
}

#[test]
#[ignore = "daily"]
fn a_held_join_keeps_loaded_from_disk() {
    const NAME: &str =
        "game::server_side::transaction_entities_tests::a_held_join_keeps_loaded_from_disk";
    with_observer(NAME, |game, lp| {
        let fresh = game.storage_scope(lp, |game, lp, _| {
            let fresh = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let (saved, _) = parse_snbt(r#"{id:"minecraft:cow",Pos:[1.5d,70.0d,1.5d]}"#).unwrap();
            game.spawn_loaded_entity(lp, (0, 0), saved);
            assert!(heard().joined.is_empty(), "both joins wait");
            (fresh, true)
        });

        let heard = heard();
        assert_eq!(heard.joined.len(), 2);
        assert_eq!(heard.joined[0], fresh, "in the order they were added");
        assert_eq!(
            heard.from_disk,
            [heard.joined[1]],
            "only the saved cow came from disk"
        );
    });
}

#[test]
#[ignore = "daily"]
fn commit_tells_the_joins_before_the_effects_of_the_removals() {
    const NAME: &str = "game::server_side::transaction_entities_tests::commit_tells_the_joins_before_the_effects_of_the_removals";
    with_observer(NAME, |game, lp| {
        let zombie = summon(game, lp, "minecraft:zombie", "{}").unwrap();
        let key = mob_key(lp, zombie).unwrap();
        let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
        mob.extra
            .effects
            .push(StoredEffect::new("minecraft:oozing", 600, 0));
        let zombie = game.entity(lp, zombie).unwrap();
        heard();
        let pig = game.storage_scope(lp, |game, lp, _| {
            assert!(game.entity_remove(lp, zombie, RemovalReason::Killed));
            let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
            (pig, true)
        });

        let heard = heard();
        assert_eq!(
            heard.joined.len(),
            3,
            "the pig, then the two slimes the death spawns"
        );
        assert_eq!(heard.joined[0], pig, "the tentative entity joins first");
        assert!(heard.joined[1..].iter().all(|id| *id > pig));
    });
}

#[test]
#[ignore = "daily"]
fn a_pending_boat_removal_is_hidden_from_selectors_until_it_commits() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_pending_boat_removal_is_hidden_from_selectors_until_it_commits";
    with_observer(NAME, |game, lp| {
        let boat = summon(game, lp, "minecraft:oak_boat", "{}").unwrap();
        let handle = game.entity(lp, boat).unwrap();
        let target = Target::Boat(boat);
        assert!(game.level_candidates(lp, false).contains(&target));

        game.storage_scope(lp, |game, lp, _| {
            assert!(game.entity_discard(lp, handle));
            assert_eq!(game.entity(lp, boat), None, "the handle is stale");
            assert!(
                !game.level_candidates(lp, false).contains(&target),
                "selectors do not find it"
            );
            assert!(!game.global_selector_candidates(lp, false).contains(&target));
            ((), false)
        });
        assert_eq!(game.entity(lp, boat), Some(handle));
        assert!(
            game.level_candidates(lp, false).contains(&target),
            "an abort brings it back"
        );

        game.storage_scope(lp, |game, lp, _| {
            assert!(game.entity_discard(lp, handle));
            ((), true)
        });
        assert_eq!(game.entity(lp, boat), None);
        assert!(
            !game.level_candidates(lp, false).contains(&target),
            "a commit removed it"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_spawn_a_join_listener_makes_during_the_commit_joins_once_after_it() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_spawn_a_join_listener_makes_during_the_commit_joins_once_after_it";
    with_observer(NAME, |game, lp| {
        let (a, b) = game.storage_scope(lp, |game, lp, _| {
            let a = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let b = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let entity = game.entity(lp, b).unwrap();
            assert!(game.entity_discard(lp, entity));
            ON_JOIN.lock().unwrap().0 = Some(a);
            ((a, b), true)
        });

        let spawned = ON_JOIN.lock().unwrap().1.clone();
        let [c] = spawned[..] else {
            panic!("the listener spawned one entity, not {spawned:?}")
        };
        let told = heard();
        assert_eq!(
            told.joined,
            [a, c],
            "a, then c once, and never the removed b"
        );
        assert!(told.left.is_empty(), "b never leaves: {:?}", told.left);
        game.native_joins_flush(lp, false, 0);
        game.native_leaves_flush(lp);
        assert_eq!(heard(), Heard::default(), "nothing is told twice");
        assert!(game.entity(lp, c).is_some());
        assert_eq!(game.entity(lp, b), None);
    });
}

#[test]
#[ignore = "daily"]
fn a_transaction_covers_another_levels_spawns_and_undoes_them_on_abort() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_transaction_covers_another_levels_spawns_and_undoes_them_on_abort";
    with_observer(NAME, |game, lp| {
        game.set_root_dim(lp, Dim::Nether).unwrap();
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        let rolled_back = game.storage_scope(lp, |game, lp, _| {
            // As `/execute in the_nether run summon …` does from inside the action.
            game.set_root_dim(lp, Dim::Nether).unwrap();
            let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
            assert!(
                heard().joined.is_empty(),
                "another level's spawn waits for the root commit"
            );
            assert!(game.entity(lp, pig).is_some());
            let entity = game.entity(lp, pig).unwrap();
            assert!(game.entity_discard(lp, entity));
            assert_eq!(game.entity(lp, pig), None);
            assert!(
                heard().left.is_empty(),
                "a spawn discarded inside the transaction never leaves"
            );
            let cow = summon(game, lp, "minecraft:cow", "{}").unwrap();
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            (cow, false)
        });

        game.set_root_dim(lp, Dim::Nether).unwrap();
        assert_eq!(
            game.entity(lp, rolled_back),
            None,
            "an abort undoes spawns in every level the transaction wrote"
        );
        let told = heard();
        assert!(told.joined.is_empty() && told.left.is_empty());
        game.set_root_dim(lp, Dim::Overworld).unwrap();
    });
}

#[test]
#[ignore = "daily"]
fn a_level_holds_its_spawns_for_its_own_transaction_under_another_levels() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_level_holds_its_spawns_for_its_own_transaction_under_another_levels";
    with_observer(NAME, |game, lp| {
        let pig = game.storage_scope(lp, |game, lp, _| {
            // As a command run `in` the nether that opens a transaction of its own does.
            game.set_root_dim(lp, Dim::Nether).unwrap();
            let pig = game.storage_scope(lp, |game, lp, _| {
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                // The nether's transaction is the innermost; the overworld's still holds this spawn.
                let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
                assert!(game.entity(lp, pig).is_some());
                assert!(
                    heard().joined.is_empty(),
                    "held for the overworld's transaction"
                );
                game.set_root_dim(lp, Dim::Nether).unwrap();
                (pig, true)
            });
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert!(heard().joined.is_empty(), "still held");
            (pig, false)
        });

        assert_eq!(
            game.entity(lp, pig),
            None,
            "taken back with the overworld's abort"
        );
        game.native_joins_flush(lp, false, 0);
        assert_eq!(heard(), Heard::default(), "and never told");
    });
}

#[test]
#[ignore = "daily"]
fn a_nested_commit_from_a_join_listener_tells_its_join_before_its_removal() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_nested_commit_from_a_join_listener_tells_its_join_before_its_removal";
    with_observer(NAME, |game, lp| {
        // A boat, not a mob: a mob reads as removed by its flag, not by the pending list.
        let d = summon(game, lp, "minecraft:oak_boat", "{}").unwrap();
        game.native_joins_flush(lp, false, 0);
        heard();
        let a = game.storage_scope(lp, |game, lp, _| {
            let a = summon(game, lp, "minecraft:pig", "{}").unwrap();
            // a's join listener commits a transaction of its own that spawns c and removes d.
            {
                let mut on_join = ON_JOIN.lock().unwrap();
                on_join.0 = Some(a);
                on_join.2 = game.entity(lp, d);
            }
            (a, true)
        });

        let c = ON_JOIN.lock().unwrap().1[0];
        assert_eq!(
            heard().order,
            [(true, a), (true, c), (false, d)],
            "c's join is told before d's removal takes effect, and nothing twice"
        );
        assert_eq!(
            KIND_OF_PENDING.lock().unwrap().take(),
            Some(None),
            "d reads as gone to c's join listener while its removal waits"
        );
        assert_eq!(game.entity(lp, d), None);
        game.native_joins_flush(lp, false, 0);
        game.native_leaves_flush(lp);
        assert_eq!(heard(), Heard::default());
    });
}

#[test]
#[ignore = "daily"]
fn a_level_commit_told_inside_another_levels_commit_keeps_its_own_batch() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_level_commit_told_inside_another_levels_commit_keeps_its_own_batch";
    with_observer(NAME, |game, lp| {
        game.set_allow_commands(true);
        game.build_registries();
        assert!(game.run_command(lp, "difficulty normal"));
        let _rx = crate::game::server_side::lan::world_spawn_sync_tests::host_for(game, lp);
        let host = game.server.lan.as_mut().unwrap();
        host.hub
            .guests
            .remove_where(&mut game.server.players, |_| false);
        heard();
        game.set_root_dim(lp, Dim::Nether).unwrap();
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        let (a, b) = game.storage_scope(lp, |game, lp, _| {
            let a = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let b = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let entity = game.entity(lp, b).unwrap();
            assert!(game.entity_discard(lp, entity));
            NEST.store(1, Ordering::SeqCst);
            ((a, b), true)
        });

        let told = heard();
        assert_eq!(NEST.load(Ordering::SeqCst), 0, "the script ran to its end");
        assert_eq!(
            told.joined.len(),
            4,
            "a, the zombie, the cow, the chicken: {told:?}"
        );
        assert_eq!(told.joined[0], a);
        assert!(!told.joined.contains(&b), "the removed b is never told");
        assert!(told.left.is_empty(), "and never leaves: {:?}", told.left);
        game.native_joins_flush(lp, false, 0);
        game.native_leaves_flush(lp);
        assert_eq!(heard(), Heard::default(), "nothing is told twice");
    });
}

#[test]
#[ignore = "daily"]
fn a_block_break_at_the_commit_never_announces_a_mob_the_transaction_removed() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_block_break_at_the_commit_never_announces_a_mob_the_transaction_removed";
    with_observer(NAME, |game, lp| {
        // A poppy the pour of water breaks: `level_place_fluid` makes its drops at the call and
        // `After::FluidWrite` spawns them at the root commit (`commit_fluid_write`, `flush_spill`),
        // whose item join flushes joins as the commit's own effect.
        let at = [2, 65, 2];
        let poppy = (game.pack.assets.registry)
            .default_state("minecraft:poppy")
            .unwrap();
        lp.common.lv.world.set(at[0], at[1], at[2], poppy).unwrap();
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        let water = mod_api::__private::fluid_key("minecraft:water").unwrap();
        let items = lp.common.lv.bodies.items.iter().len();
        let pig = game
            .storage_transaction(lp, |game, lp, tx| {
                let pig = summon(game, lp, "minecraft:pig", "{}").unwrap();
                let entity = game.entity(lp, pig).unwrap();
                assert!(game.entity_discard(lp, entity));
                assert_eq!(
                    game.level_place_fluid(lp, level, at, water, None, false, tx),
                    Ok(true)
                );
                assert_eq!(
                    lp.common.lv.bodies.items.iter().len(),
                    items,
                    "the drop waits for the commit"
                );
                Ok::<_, ()>(pig)
            })
            .unwrap();
        assert_eq!(
            lp.common.lv.bodies.items.iter().len(),
            items + 1,
            "the broken poppy dropped"
        );
        let told = heard();
        assert!(
            !told.joined.contains(&pig),
            "the removed pig is never told: {told:?}"
        );
        assert_eq!(
            told.joined.len(),
            1,
            "only the dropped item joins: {told:?}"
        );
        game.native_leaves_flush(lp);
        assert!(heard().left.is_empty(), "and the pig never leaves");
    });
}

#[test]
#[ignore = "daily"]
fn an_exhausted_level_pop_draws_nothing_from_the_level_random() {
    use sunrise_core::random::RandomSource;
    const NAME: &str = "game::server_side::transaction_entities_tests::an_exhausted_level_pop_draws_nothing_from_the_level_random";
    with_observer(NAME, |game, lp| {
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        game.server.next_entity = u32::MAX - ENTITY_ID_HEADROOM;
        let expected = lp.common.lv.world.random.get().clone().next_long();
        let stack = ItemStack::new("minecraft:stone", 1);
        assert!(
            game.level_pop_resource(lp, level, [1, 70, 1], stack)
                .is_none()
        );
        assert_eq!(
            lp.common.lv.world.random.get().clone().next_long(),
            expected
        );
        assert_eq!(game.server.next_entity, u32::MAX - ENTITY_ID_HEADROOM);
    });
}

#[test]
#[ignore = "daily"]
fn a_parked_levels_pending_removal_is_hidden_from_another_level_until_it_aborts() {
    const NAME: &str = "game::server_side::transaction_entities_tests::a_parked_levels_pending_removal_is_hidden_from_another_level_until_it_aborts";
    with_observer(NAME, |game, lp| {
        game.set_root_dim(lp, Dim::Nether).unwrap();
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        let boat = summon(game, lp, "minecraft:oak_boat", "{}").unwrap();
        let target = super::commands::Target::Boat(boat);
        mark_key()
            .set(&mut at(game, lp), Holder::Entity(boat), 7)
            .unwrap();
        // Parked, nothing pending: the boat is found and visible (else the checks below prove
        // nothing).
        game.set_root_dim(lp, Dim::Nether).unwrap();
        assert!(
            game.side_server_resident_entity(lp, boat).is_some(),
            "the parked boat is in the resident table"
        );
        assert!(game.resident_source_target_visible(lp, mod_api::DimensionKey::OVERWORLD, target));
        // An attachment is reached through the level in place only (`attachment_slot` asks the
        // resident table for `self.dim`), so from the nether the overworld boat's is out of reach,
        // pending removal or not.
        assert!(
            mark_key()
                .get(&mut at(game, lp), Holder::Entity(boat), Clone::clone)
                .is_err()
        );
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        game.storage_scope(lp, |game, lp, _| {
            let entity = game.entity(lp, boat).unwrap();
            assert!(game.entity_discard(lp, entity));
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert!(
                game.side_server_resident_entity(lp, boat).is_none(),
                "the parked level's boat reads as gone while its removal is pending"
            );
            assert!(!game.resident_source_target_visible(
                lp,
                mod_api::DimensionKey::OVERWORLD,
                target
            ));
            assert!(
                mark_key()
                    .get(&mut at(game, lp), Holder::Entity(boat), Clone::clone)
                    .is_err()
            );
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            ((), false)
        });
        game.set_root_dim(lp, Dim::Nether).unwrap();
        assert!(
            game.side_server_resident_entity(lp, boat).is_some(),
            "the abort put it back"
        );
        assert!(game.resident_source_target_visible(lp, mod_api::DimensionKey::OVERWORLD, target));
        assert!(
            mark_key()
                .get(&mut at(game, lp), Holder::Entity(boat), Clone::clone)
                .is_err()
        );
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        assert_eq!(
            mark_key().get(&mut at(game, lp), Holder::Entity(boat), Clone::clone),
            Ok(7),
            "kept by the abort"
        );
    });
}

#[test]
#[ignore = "daily"]
fn each_spawn_in_a_transaction_is_constructed_at_its_own_call_and_joins_at_the_commit() {
    const NAME: &str = "game::server_side::transaction_entities_tests::each_spawn_in_a_transaction_is_constructed_at_its_own_call_and_joins_at_the_commit";
    with_observer(NAME, |game, lp| {
        let (a, b) = game.storage_scope(lp, |game, lp, _| {
            let a = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let told = heard();
            assert_eq!(told.constructed, [a], "a is constructed at its call");
            assert!(told.joined.is_empty(), "and its join is held");
            let b = summon(game, lp, "minecraft:pig", "{}").unwrap();
            let told = heard();
            assert_eq!(
                told.constructed,
                [b],
                "b is constructed at its call, once and alone"
            );
            assert!(told.joined.is_empty(), "and its join is held");
            ((a, b), true)
        });
        let told = heard();
        assert_eq!(told.joined, [a, b], "both join at the commit, in order");
        assert!(told.constructed.is_empty(), "nothing is constructed twice");
    });
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt3 as _;

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

use sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt as _;
