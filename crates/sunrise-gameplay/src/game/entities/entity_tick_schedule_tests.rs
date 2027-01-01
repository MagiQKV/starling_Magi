use super::{
    ServerGame,
    creatures_server::BORROWED_MOB_YIELDS,
    dispense_fixture,
    native_entity_refs::tests::{
        bind_local_player, prepare_entity_ticking_neighborhood, with_game_at,
    },
};
use mod_api::{
    EntitySpawn, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks, HostSide, ItemPart,
    SpawnBody,
};
use std::sync::{Arc, Mutex};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    nbt::{JavaString, Tag, parse_snbt},
    position::ChunkPos,
    random::{EntityRandom, LegacyRandom, LevelRandom, RandomSource},
};
use sunrise_gameplay_common::game::{
    Dim,
    chat_common::ChatCommonGameExt1 as _,
    commands_common::{Target, entity_uuid_of, target_id},
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    test_fixtures::run_with_game_stack,
};
use sunrise_items::items::ItemStack;
use sunrise_level::spans;
use sunrise_sim::{
    entities::ArmorStand,
    entity_nbt::mob_to_nbt,
    lan::{BodyParts, PlayerBodies as _},
    mobs::{Mob, MobSyncedRef, MobSyncedWork, Seen, mob_synced_ref},
    motion::PlayerMotion,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        column::SlotColumn,
        entity_store::FamilyBody,
        key::EntityKey,
        occupant::ServerOccupant,
    },
};

type Turn = crate::game::server_side::ServerTurn;

fn ordered<T>(column: &SlotColumn<T>) -> Vec<(EntityKey, &T)> {
    column.iter().collect()
}

fn base_of(lp: &Turn, key: EntityKey) -> &EntityBase {
    lp.common.lv.store.base(key).expect("a live base")
}

fn synced_of(lp: &Turn, key: EntityKey) -> MobSyncedRef<'_> {
    mob_synced_ref(&lp.common.lv.store, key).expect("a live mob has synced slots")
}

fn row_id(lp: &Turn, key: EntityKey) -> u32 {
    base_of(lp, key).id.get()
}

fn key_of(lp: &Turn, id: u32) -> EntityKey {
    match lp
        .common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id).expect("non-zero entity id"))
    {
        Some(ServerOccupant::Entity(key)) => key,
        _ => panic!("no entity {id} in the level store"),
    }
}

const ROW: &str = "schedule_fixture:row";
const FALLING: &str = r#"{BlockState:{Name:"minecraft:sand"},Time:1}"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Pre(u32),
    Post(u32),
    Spawned(bool),
    Moved([Option<bool>; 4]),
    Edited(bool),
}

struct Birth {
    after: u32,
    kind: &'static str,
    x: f64,
    z: f64,
    nbt: &'static str,
}

enum MobEdit {
    Velocity(u32),
    Invisible(u32),
    Discard(u32),
    Baby(u32),
    Move(u32),
    Transfer(u32),
}

#[derive(Default)]
struct Schedule {
    events: Vec<Event>,
    cancel: Option<u32>,
    births: Vec<Birth>,
    samples: Vec<(u32, [u32; 4])>,
    cut_markers: Vec<(u32, &'static str)>,
    mob_edits: Vec<(u32, MobEdit)>,
}

type Witness = Arc<Mutex<Schedule>>;

struct Listen(Witness);

#[mod_api::__subscriptions]
impl Hooks for Listen {
    fn register(&self, registrar: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        registrar
            .declare_general_entity(
                "row",
                mod_api::GeneralEntityCategory::Misc,
                0.8,
                1.0,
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
    }

    fn entity_tick_pre(&self, side: HostSide<'_>, event: &mut EntityTickPreEvent<'_>) -> Flow {
        let HostSide::Server(host) = side else {
            return Flow::Continue;
        };
        let mut witness = self.0.lock().unwrap();
        witness.events.push(Event::Pre(event.entity));
        if let Some((_, name)) = witness
            .cut_markers
            .iter()
            .find(|(id, _)| *id == event.entity)
        {
            let _marker = spans::guard(name);
        }
        if let Some((_, bodies)) = witness.samples.iter().find(|(at, _)| *at == event.entity) {
            let moved = bodies.map(|id| {
                host.entity(id)
                    .and_then(|entity| entity.position(host))
                    .map(|position| position[1] < 100.0)
            });
            witness.events.push(Event::Moved(moved));
        }
        if witness.cancel == Some(event.entity) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn entity_tick_post(&self, side: HostSide<'_>, event: &mut EntityTickPostEvent<'_>) {
        let HostSide::Server(host) = side else {
            return;
        };
        let (births, edits) = {
            let mut witness = self.0.lock().unwrap();
            witness.events.push(Event::Post(event.entity));
            let births = witness
                .births
                .extract_if(.., |birth| birth.after == event.entity)
                .collect::<Vec<_>>();
            let edits = witness
                .mob_edits
                .extract_if(.., |(after, _)| *after == event.entity)
                .collect::<Vec<_>>();
            (births, edits)
        };
        for (_, edit) in edits {
            let changed = match edit {
                MobEdit::Velocity(id) => host.entity(id).is_some_and(|entity| {
                    entity.set_delta_movement(host, [0.125, 0.0, 0.0]).is_ok()
                }),
                MobEdit::Invisible(id) => host
                    .entity(id)
                    .is_some_and(|entity| entity.set_invisible(host, true)),
                MobEdit::Discard(id) => host.entity(id).is_some_and(|entity| entity.discard(host)),
                MobEdit::Move(id) => host.entity(id).is_some_and(|entity| {
                    entity
                        .move_by(host, [8.0, 0.0, 0.0], mod_api::MoveCause::SelfMovement)
                        .is_ok_and(|moved| moved == [8.0, 0.0, 0.0])
                }),
                MobEdit::Transfer(id) => host.entity(id).is_some_and(|entity| {
                    entity.teleport_to_level(host, "minecraft:the_nether", [2.5, 100.0, 2.5], None)
                }),
                MobEdit::Baby(id) => host
                    .entity(id)
                    .and_then(|entity| host.mob(entity))
                    .is_some_and(|mob| mob.set_baby(host, true)),
            };
            self.0.lock().unwrap().events.push(Event::Edited(changed));
        }
        for birth in births {
            let (Tag::Compound(nbt), _) = parse_snbt(birth.nbt).unwrap() else {
                panic!("spawn data for {}", birth.kind);
            };
            let level = host.level(event.dimension).expect("open level");
            let at = [birth.x, 100.0, birth.z];
            let spawned = if birth.kind == ROW {
                level.spawn_entity(host, ROW, at, &EntitySpawn::new(SpawnBody::General))
            } else {
                level
                    .summon(host, birth.kind, at, nbt)
                    .expect("summon from the tick callback")
            };
            let spawned = spawned.is_some();
            self.0.lock().unwrap().events.push(Event::Spawned(spawned));
        }
    }
}

fn with_schedule(
    test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn, &Witness)
    + Send
    + 'static,
) {
    run_with_game_stack(move || {
        let witness = Witness::default();
        mod_platform::__private::initialize().expect("mod API runtime");
        let _registration = mod_platform::__private::RegistrationGuard::open();
        let entry = mod_api::ModEntry::new("schedule_fixture", Box::new(Listen(witness.clone())));
        mod_platform::testing::with_mods(Arc::from([entry]), || {
            with_level(|game, lp| test(game, lp, &witness));
        });
    });
}

fn with_level(test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn)) {
    with_level_membership(true, test);
}

fn with_parked_level(
    test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn),
) {
    with_level_membership(false, test);
}

fn with_level_membership(
    _membership: bool,
    test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn),
) {
    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::SERVER_INPUTS,
        sunrise_core::prepared_test_support::WORLDGEN_INPUTS,
    ]);
    with_game_at(root, |game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            game.build_registries();
            prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
            game.set_difficulty_forced(lp, 2);
            for command in ["forceload add 0 0", "gamerule spawn_mobs false"] {
                assert!(
                    game.as_console(lp, |g, lp| g.run_command(lp, command)),
                    "{command}"
                );
            }
            game.sync_tick_chunks(lp);
            assert!(game.entity_ticking_area(lp)(4, 4));
            game.server.next_entity = 100;
            test(game, lp);
        });
    });
}

fn cast_bobber(game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) {
    game.hold_console_body(
        lp,
        Box::new(PlayerMotion::new(game.motion, Vec3::new(2.5, 100.0, 5.5))),
    );
    bind_local_player(game, lp, 99, 99);
    let rod = ItemStack::new("minecraft:fishing_rod", 1);
    lp.common.pl.offhand = Some(rod.clone());
    assert!(game.use_fishing_rod(lp, &rod));
    assert_eq!(bobber_ticks(lp), 0);
}

fn bobber_ticks(lp: &Turn) -> i32 {
    let (_, hook) = lp
        .common
        .lv
        .bodies
        .hooks
        .iter()
        .next()
        .expect("a cast bobber");
    hook.tick_count
}

fn summon(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    kind: &str,
    x: f64,
    z: f64,
    nbt: &str,
) -> Target {
    game.summon_with_nbt(lp, kind, [x, 100.0, z], nbt)
        .unwrap()
        .unwrap_or_else(|| panic!("summon {kind}"))
}

fn spawn_row(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    x: f64,
    z: f64,
) -> Target {
    let level = game
        .level(&*lp, lp.common.lv.dim().id())
        .expect("open level");
    let row = game
        .level_spawn_entity(
            lp,
            level,
            ROW,
            [x, 100.0, z],
            &EntitySpawn::new(SpawnBody::General),
        )
        .expect("spawn general row");
    Target::General(row.id().get())
}

fn id(target: Target) -> u32 {
    target_id(target).expect("numbered entity")
}

fn marker(game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) -> u32 {
    id(summon(game, lp, "minecraft:marker", 0.5, 0.5, "{}"))
}

fn events(witness: &Witness) -> Vec<Event> {
    std::mem::take(&mut witness.lock().unwrap().events)
}

fn turns(ids: &[u32]) -> Vec<Event> {
    ids.iter()
        .flat_map(|&id| [Event::Pre(id), Event::Post(id)])
        .collect()
}

fn level_phases(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    running: bool,
) -> Vec<&'static str> {
    let _frame = spans::record_frame();
    spans::take_raw();
    game.tick_world(lp, running).unwrap();
    spans::take_raw()
        .into_iter()
        .filter(|span| span.depth == 0 || span.name.starts_with("marker_"))
        .map(|span| span.name)
        .collect()
}

#[test]
#[ignore = "daily"]
fn level_batches_keep_their_ordered_cuts_and_resume_interleaved_mobs() {
    with_schedule(|game, lp, witness| {
        let frame = id(summon(
            game,
            lp,
            "minecraft:item_frame",
            10.0,
            8.0,
            "{Facing:3b}",
        ));
        let painting = id(summon(
            game,
            lp,
            "minecraft:painting",
            12.0,
            8.0,
            "{facing:0b}",
        ));
        let before_stands = marker(game, lp);
        let early_stand = id(summon(game, lp, "minecraft:armor_stand", 3.5, 3.5, "{}"));
        let before_boats = marker(game, lp);
        let boat = id(summon(game, lp, "minecraft:oak_boat", 3.5, 8.5, "{}"));
        let before_carts = marker(game, lp);
        let cart = id(summon(game, lp, "minecraft:minecart", 7.5, 8.5, "{}"));
        let before_fishing = marker(game, lp);
        cast_bobber(game, lp);
        let (bobber_key, _) = lp.common.lv.bodies.hooks.iter().next().unwrap();
        let bobber = row_id(lp, bobber_key);
        let before_tridents = marker(game, lp);
        let trident = id(summon(game, lp, "minecraft:trident", 13.5, 13.5, "{}"));
        let before_rockets = marker(game, lp);
        let rocket = id(summon(
            game,
            lp,
            "minecraft:firework_rocket",
            2.5,
            12.5,
            "{LifeTime:100}",
        ));
        let before_items = marker(game, lp);
        let item = id(summon(
            game,
            lp,
            "minecraft:item",
            6.5,
            12.5,
            r#"{Item:{id:"minecraft:stone",count:1},PickupDelay:100s}"#,
        ));
        let before_mobs = marker(game, lp);
        assert!(game.as_console(lp, |g, lp| {
            g.run_command(lp, "setblock 9 99 2 minecraft:stone")
        }));
        let shulker = id(summon(game, lp, "minecraft:shulker", 9.5, 2.5, "{NoAI:1b}"));
        let interleaved_stand = id(summon(game, lp, "minecraft:armor_stand", 4.5, 4.5, "{}"));
        let cow = id(summon(game, lp, "minecraft:cow", 12.5, 2.5, "{NoAI:1b}"));
        let before_projectiles = marker(game, lp);
        let arrow = id(summon(game, lp, "minecraft:arrow", 13.5, 5.5, "{}"));
        let before_general = marker(game, lp);
        let general = id(spawn_row(game, lp, 7.5, 4.5));
        let remainder = marker(game, lp);

        witness.lock().unwrap().births.extend([
            Birth {
                after: shulker,
                kind: "minecraft:cow",
                x: 14.5,
                z: 2.5,
                nbt: "{NoAI:1b}",
            },
            Birth {
                after: shulker,
                kind: "minecraft:arrow",
                x: 14.5,
                z: 6.5,
                nbt: "{}",
            },
        ]);
        witness.lock().unwrap().cut_markers.extend([
            (before_fishing, "marker_before_fishing"),
            (before_tridents, "marker_before_tridents"),
            (before_rockets, "marker_before_rockets"),
            (before_items, "marker_before_items"),
        ]);
        let yields_before = BORROWED_MOB_YIELDS.get();
        let phases = level_phases(game, lp, true);
        let expected = [
            turns(&[
                frame,
                painting,
                before_stands,
                early_stand,
                before_boats,
                boat,
                before_carts,
                cart,
                before_fishing,
                bobber,
                before_tridents,
                trident,
                before_rockets,
                rocket,
                before_items,
                item,
                before_mobs,
                shulker,
            ]),
            vec![Event::Spawned(true), Event::Spawned(true)],
            turns(&[
                interleaved_stand,
                cow,
                before_projectiles,
                arrow,
                before_general,
                general,
                remainder,
            ]),
        ]
        .concat();
        assert_eq!(events(witness), expected);
        let stands = ordered(&lp.common.lv.bodies.armor_stands);
        assert_eq!(base_of(lp, stands[0].0).tick_count, 1);
        assert_eq!(base_of(lp, stands[1].0).tick_count, 1);
        assert_eq!(ordered(&lp.common.lv.bodies.rockets)[0].1.life, 1);
        assert_eq!(bobber_ticks(lp), 1);
        assert_eq!(ordered(&lp.common.lv.bodies.items)[0].1.age, 1);
        assert_eq!(
            BORROWED_MOB_YIELDS.get() - yields_before,
            0,
            "the walk yields between whole mob turns, never inside a lent stretch"
        );

        let phase_order = [
            "mods_joins_flush",
            "share_spawn_conditions",
            "tick_effects",
            "tick_using",
            "postprocess_chunks",
            "tick_blocks",
            "mods_joins_flush",
            "spawn_raids",
            "tick_thunder",
            "spawn_natural",
            "tick_chunk_map",
            "tick_block_events",
            "tick_lecterns",
            "tick_maps",
            "marker_before_fishing",
            "marker_before_tridents",
            "marker_before_rockets",
            "marker_before_items",
            "tick_entities",
            "recheck_golem_openers",
            "mod_viewers",
            "entity_portals",
            "tick_end",
            "end_gateways",
            "end_gateways",
            "mods_joins_flush",
            "mods_leaves_flush",
            "tick_lan",
            "tick_sleep",
            "sleep_status",
            "sleep_status",
            "tick_moving_pistons",
            "tick_block_entities",
            "tick_sculk_entities",
            "tick_sculk_blocks",
            "tick_block_entity_servers",
            "settle_hurt_teleports",
            "spawn_loaded_entities",
            "tick_game_tests",
            "publish_boss_bars",
        ];
        assert_eq!(phases, phase_order);

        let joined_cow = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| row_id(lp, key))
            .find(|&id| id != shulker && id != cow)
            .unwrap();
        let joined_arrow = lp
            .common
            .lv
            .bodies
            .projectiles
            .iter()
            .map(|(key, _)| row_id(lp, key))
            .find(|&id| id != arrow)
            .unwrap();
        let ages =
            |lp: &Turn| [shulker, cow, joined_cow].map(|id| base_of(lp, key_of(lp, id)).tick_count);
        assert_eq!(
            ages(lp),
            [1, 1, 0],
            "the mob pass pauses at the shulker's births and resumes at the cow"
        );
        game.tick_world(lp, true).unwrap();
        let resumed: Vec<_> = events(witness).into_iter().filter(|event| {
            matches!(event, Event::Pre(id) | Event::Post(id) if [joined_cow, joined_arrow, before_projectiles, before_general].contains(id))
        }).collect();
        assert_eq!(
            resumed,
            turns(&[before_projectiles, before_general, joined_cow, joined_arrow])
        );
        assert_eq!(
            ages(lp),
            [2, 2, 1],
            "the joined cow ticks from the next pass"
        );
    });
}

#[test]
#[ignore = "daily"]
fn general_roots_and_foreign_riders_keep_their_separate_walks_on_cancel() {
    with_schedule(|game, lp, witness| {
        let boat = summon(game, lp, "minecraft:oak_boat", 5.5, 10.5, "{}");
        let foreign_second = spawn_row(game, lp, 5.5, 10.5);
        let foreign_first = spawn_row(game, lp, 5.5, 10.5);
        let sibling = spawn_row(game, lp, 2.5, 2.5);
        let child = spawn_row(game, lp, 2.5, 2.5);
        let grandchild = spawn_row(game, lp, 2.5, 2.5);
        let root = spawn_row(game, lp, 2.5, 2.5);

        for (rider, vehicle) in [
            (foreign_first, boat),
            (foreign_second, boat),
            (child, root),
            (grandchild, child),
            (sibling, root),
        ] {
            assert!(
                game.start_riding_target(lp, rider, vehicle, true),
                "{rider:?} -> {vehicle:?}"
            );
        }
        witness.lock().unwrap().cancel = Some(id(root));
        witness.lock().unwrap().births.push(Birth {
            after: id(child),
            kind: ROW,
            x: 6.5,
            z: 6.5,
            nbt: "{}",
        });

        game.tick_world(lp, true).unwrap();
        assert_eq!(
            events(witness),
            [
                turns(&[id(boat), id(foreign_first), id(foreign_second)]),
                vec![Event::Pre(id(root))],
                turns(&[id(child)]),
                vec![Event::Spawned(true)],
                turns(&[id(grandchild), id(sibling)]),
            ]
            .concat(),
        );
        let rows = ordered(&lp.common.lv.bodies.general);
        assert_eq!(rows.len(), 7);
        assert_eq!(
            rows.iter()
                .map(|(key, _)| base_of(lp, *key).tick_count)
                .collect::<Vec<_>>(),
            [1, 1, 1, 1, 1, 0, 0]
        );
        let joined = row_id(lp, rows.last().unwrap().0);
        witness.lock().unwrap().cancel = None;

        game.tick_world(lp, true).unwrap();
        assert_eq!(
            events(witness),
            turns(&[
                id(boat),
                id(foreign_first),
                id(foreign_second),
                id(root),
                id(child),
                id(grandchild),
                id(sibling),
                joined,
            ]),
        );
    });
}

#[test]
#[ignore = "daily"]
fn boat_cursor_sees_its_append_and_painting_snapshot_defers_its_append() {
    with_schedule(|game, lp, witness| {
        let first = id(summon(
            game,
            lp,
            "minecraft:painting",
            12.0,
            8.0,
            "{facing:0b}",
        ));
        let second = id(summon(
            game,
            lp,
            "minecraft:painting",
            8.0,
            8.0,
            "{facing:0b}",
        ));
        let boat = id(summon(game, lp, "minecraft:oak_boat", 3.5, 8.5, "{}"));
        witness.lock().unwrap().births.extend([
            Birth {
                after: first,
                kind: "minecraft:painting",
                x: 4.0,
                z: 8.0,
                nbt: "{facing:0b}",
            },
            Birth {
                after: boat,
                kind: "minecraft:oak_boat",
                x: 8.5,
                z: 12.5,
                nbt: "{}",
            },
        ]);
        game.tick_world(lp, true).unwrap();
        let painted = row_id(lp, ordered(&lp.common.lv.bodies.paintings)[2].0);
        let afloat = row_id(lp, ordered(&lp.common.lv.bodies.boats)[1].0);
        assert_eq!(
            events(witness),
            [
                turns(&[first]),
                vec![Event::Spawned(true)],
                turns(&[second, boat]),
                vec![Event::Spawned(true)],
            ]
            .concat(),
        );
        assert_eq!(
            lp.common
                .lv
                .bodies
                .paintings
                .iter()
                .map(|(_, p)| p.ticks)
                .collect::<Vec<_>>(),
            [1, 1, 0]
        );

        game.tick_world(lp, true).unwrap();
        assert_eq!(
            events(witness),
            turns(&[first, second, boat, painted, afloat])
        );
        assert_eq!(
            lp.common
                .lv
                .bodies
                .paintings
                .iter()
                .map(|(_, p)| p.ticks)
                .collect::<Vec<_>>(),
            [2, 2, 1]
        );
    });
}

#[test]
#[ignore = "daily"]
fn tnt_and_falling_blocks_wait_for_their_side_of_the_announcement_cut() {
    with_schedule(|game, lp, witness| {
        let old_tnt = id(summon(game, lp, "minecraft:tnt", 2.5, 2.5, "{fuse:80s}"));
        let between_early = marker(game, lp);
        let old_fall = id(summon(
            game,
            lp,
            "minecraft:falling_block",
            5.5,
            2.5,
            FALLING,
        ));
        let frozen = level_phases(game, lp, false);
        assert_eq!(
            frozen,
            [
                "mods_joins_flush",
                "share_spawn_conditions",
                "tick_effects",
                "tick_using",
                "postprocess_chunks",
                "save_chunks_eagerly",
                "tick_chunk_map",
                "tick_entities",
                "mods_joins_flush",
                "mods_leaves_flush",
                "tick_lan",
                "tick_sleep",
                "sleep_status",
                "sleep_status",
                "spawn_loaded_entities",
                "publish_boss_bars",
            ]
        );
        assert_eq!(ordered(&lp.common.lv.bodies.tnts)[0].1.fuse, 80);
        assert_eq!(ordered(&lp.common.lv.bodies.falling)[0].1.age, 1);
        assert!(events(witness).is_empty());

        let late_tnt = id(summon(game, lp, "minecraft:tnt", 8.5, 2.5, "{fuse:80s}"));
        let late_fall = id(summon(
            game,
            lp,
            "minecraft:falling_block",
            11.5,
            2.5,
            FALLING,
        ));
        let after_early = marker(game, lp);
        {
            let mut witness = witness.lock().unwrap();
            let bodies = [old_tnt, old_fall, late_tnt, late_fall];
            witness
                .samples
                .extend([(between_early, bodies), (after_early, bodies)]);
            witness.births.extend([
                Birth {
                    after: after_early,
                    kind: "minecraft:tnt",
                    x: 8.5,
                    z: 8.5,
                    nbt: "{fuse:80s}",
                },
                Birth {
                    after: after_early,
                    kind: "minecraft:falling_block",
                    x: 11.5,
                    z: 8.5,
                    nbt: FALLING,
                },
            ]);
        }

        game.tick_world(lp, true).unwrap();
        assert_eq!(
            events(witness),
            [
                turns(&[old_tnt]),
                vec![
                    Event::Pre(between_early),
                    Event::Moved([Some(true), Some(false), Some(false), Some(false)]),
                    Event::Post(between_early),
                ],
                turns(&[old_fall, late_tnt, late_fall]),
                vec![
                    Event::Pre(after_early),
                    Event::Moved([Some(true), Some(true), Some(true), Some(true)]),
                    Event::Post(after_early),
                    Event::Spawned(true),
                    Event::Spawned(true),
                ],
            ]
            .concat(),
        );
        assert_eq!(
            lp.common
                .lv
                .bodies
                .tnts
                .iter()
                .map(|(_, t)| t.fuse)
                .collect::<Vec<_>>(),
            [79, 79, 80]
        );
        assert_eq!(
            lp.common
                .lv
                .bodies
                .falling
                .iter()
                .map(|(_, f)| f.age)
                .collect::<Vec<_>>(),
            [2, 2, 1]
        );

        witness.lock().unwrap().samples.clear();
        let born = |lp: &Turn| {
            let bodies = &lp.common.lv.bodies;
            [
                row_id(lp, ordered(&bodies.tnts).last().unwrap().0),
                row_id(lp, ordered(&bodies.falling).last().unwrap().0),
            ]
        };
        let [born_tnt, born_fall] = born(lp);
        game.tick_world(lp, true).unwrap();
        assert_eq!(
            events(witness),
            turns(&[
                old_tnt,
                between_early,
                old_fall,
                late_tnt,
                late_fall,
                after_early,
                born_tnt,
                born_fall,
            ])
        );
        assert_eq!(
            lp.common
                .lv
                .bodies
                .tnts
                .iter()
                .map(|(_, t)| t.fuse)
                .collect::<Vec<_>>(),
            [78, 78, 79]
        );
        assert_eq!(
            lp.common
                .lv
                .bodies
                .falling
                .iter()
                .map(|(_, f)| f.age)
                .collect::<Vec<_>>(),
            [3, 3, 2]
        );
        assert!(!mod_api::__private::mods().is_empty());
        prepare_landings(game, lp);
        game.tick_world(lp, true).unwrap();
        assert_eq!(lp.common.lv.bodies.falling.len(), 3);
        assert_landings(game, lp);
    });
}

fn prepare_landings(game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) {
    for x in [2, 5] {
        let support = format!("setblock {x} 99 13 minecraft:stone");
        assert!(game.as_console(lp, |g, lp| g.run_command(lp, &support)));
        summon(
            game,
            lp,
            "minecraft:falling_block",
            f64::from(x) + 0.5,
            13.5,
            FALLING,
        );
    }
}

fn assert_landings(game: &ServerGame<'_>, lp: &crate::game::server_side::ServerTurn) {
    let sand = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    assert_eq!(
        [
            lp.common.lv.world.block(2, 100, 13),
            lp.common.lv.world.block(5, 100, 13)
        ],
        [sand, sand]
    );
}

#[test]
#[ignore = "daily"]
fn quiet_batches_tick_each_live_row_and_compact_landed_blocks() {
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            with_level(|game, lp| {
                assert!(mod_api::__private::mods().is_empty());
                for x in [3.0, 7.0] {
                    summon(game, lp, "minecraft:painting", x, 6.0, "{facing:0b}");
                    summon(game, lp, "minecraft:item_frame", x, 9.0, "{Facing:3b}");
                    summon(game, lp, "minecraft:trident", x, 12.0, "{}");
                }
                assert!(game.as_console(lp, |g, lp| {
                    g.run_command(lp, "setblock 9 99 2 minecraft:stone")
                }));
                summon(game, lp, "minecraft:shulker", 9.5, 2.5, "{NoAI:1b}");
                summon(game, lp, "minecraft:armor_stand", 4.5, 4.5, "{}");
                summon(game, lp, "minecraft:cow", 12.5, 2.5, "{NoAI:1b}");
                prepare_landings(game, lp);

                let yields_before = BORROWED_MOB_YIELDS.get();
                let phases = level_phases(game, lp, true);
                let batches = ["tick_entities", "tick_end"];
                assert_eq!(
                    phases
                        .into_iter()
                        .filter(|name| batches.contains(name))
                        .collect::<Vec<_>>(),
                    batches
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .paintings
                        .iter()
                        .map(|(_, p)| p.ticks)
                        .collect::<Vec<_>>(),
                    [1, 1]
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .item_frames
                        .iter()
                        .map(|(_, f)| f.ticks)
                        .collect::<Vec<_>>(),
                    [1, 1]
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .tridents
                        .iter()
                        .map(|(_, t)| t.age)
                        .collect::<Vec<_>>(),
                    [1, 1]
                );
                let stand = ordered(&lp.common.lv.bodies.armor_stands)[0].0;
                assert_eq!(base_of(lp, stand).tick_count, 1);
                assert_eq!(BORROWED_MOB_YIELDS.get() - yields_before, 0);
                assert!(lp.common.lv.bodies.falling.is_empty());
                assert_landings(game, lp);
            });
        })
    });
}

const QUIET_MOB: &str = "{NoAI:1b,NoGravity:1b,PersistenceRequired:1b}";
const QUIET_STAND: &str = "{NoGravity:1b}";

fn projection_items(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    field_backed: bool,
) {
    let items = game.common.res.shared_items();
    game.common.server_items = field_backed.then(|| Arc::clone(&items));
    assert!(std::ptr::eq(game.common.res.items(), items.as_ref()));
    *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(173));
    assert!(game.as_console(lp, |g, lp| {
        g.run_command(lp, "gamerule random_tick_speed 0")
    }));
}

fn reseed_entities(_game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) {
    let lv = &mut *lp.common.lv;
    let keys: Vec<_> = lv
        .bodies
        .mobs
        .iter()
        .map(|(key, _)| key)
        .chain(lv.bodies.armor_stands.iter().map(|(key, _)| key))
        .collect();
    for key in keys {
        let seed = i64::from(lv.store.base(key).expect("a live base").id.get());
        if let Some(mob) = lv.bodies.mobs.get_mut(key) {
            mob.random = LegacyRandom::new(seed);
        }
        if let Some(own) = lv.store.random_mut(key) {
            *own = EntityRandom::own(LegacyRandom::new(seed));
        }
    }
}

struct ProjectionOutcome {
    mobs: Vec<(u32, u32, Tag, Seen, [i64; 2])>,
    level_random: [i64; 2],
}

impl ProjectionOutcome {
    fn read(game: &ServerGame<'_>, lp: &crate::game::server_side::ServerTurn) -> Self {
        let items = game.common.res.items();
        let rides = game.mob_rides(lp);
        Self {
            mobs: lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .map(|(key, mob)| {
                    let base = base_of(lp, key);
                    let mut random = mob.random.clone();
                    let synced = synced_of(lp, key);
                    let mut seen = mob.seen(base, synced, &rides, None, items);
                    // Absolute section serials are allocated process-wide.
                    seen.section.at = 0;
                    let mut saved = mob_to_nbt(mob, base, synced, None, None, |_| None, items);
                    // Each spawn draws a fresh random UUID.
                    if let Tag::Compound(compound) = &mut saved {
                        compound.remove(&JavaString::from("UUID"));
                    }
                    (
                        base.id.get(),
                        base.tick_count,
                        saved,
                        seen,
                        std::array::from_fn(|_| random.next_long()),
                    )
                })
                .collect(),
            level_random: {
                let mut random = lp.common.lv.world.random.get().clone();
                std::array::from_fn(|_| random.next_long())
            },
        }
    }

    fn assert_same(&self, other: &Self) {
        assert_eq!(self.level_random, other.level_random);
        assert_eq!(self.mobs.len(), other.mobs.len());
        for ((id, age, saved, seen, rng), (old_id, old_age, old_saved, old_seen, old_rng)) in
            self.mobs.iter().zip(&other.mobs)
        {
            assert_eq!((id, age, rng), (old_id, old_age, old_rng));
            assert_eq!(saved, old_saved, "mob {id}");
            assert_eq!(seen.kind.id, old_seen.kind.id);
            let mut seen = seen.clone();
            seen.kind = Arc::clone(&old_seen.kind);
            seen.assert_same_projection(old_seen);
        }
    }
}

fn ordered_projection_outcome(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    witness: &Witness,
    field_backed: bool,
) -> ProjectionOutcome {
    projection_items(game, lp, field_backed);
    assert!(game.as_console(lp, |g, lp| {
        g.run_command(lp, "setblock 2 99 2 minecraft:stone")
    }));
    let shulker = id(summon(game, lp, "minecraft:shulker", 2.5, 2.5, QUIET_MOB));
    let mut expected = vec![shulker];
    let mut mobs = vec![shulker];
    for x in [5.5, 8.5, 11.5] {
        expected.push(id(summon(
            game,
            lp,
            "minecraft:armor_stand",
            x,
            5.5,
            QUIET_STAND,
        )));
        let pig = id(summon(game, lp, "minecraft:pig", x, 2.5, QUIET_MOB));
        expected.push(pig);
        mobs.push(pig);
    }
    reseed_entities(game, lp);
    game.tick_world(lp, true).unwrap();
    assert_eq!(events(witness), turns(&expected));
    let mut resident: Vec<_> = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .map(|(key, _)| row_id(lp, key))
        .collect();
    resident.sort_unstable();
    assert_eq!(resident, mobs);
    assert!(
        lp.common
            .lv
            .bodies
            .armor_stands
            .iter()
            .all(|(key, _)| base_of(lp, key).tick_count == 1)
    );
    ProjectionOutcome::read(game, lp)
}

#[test]
#[ignore = "daily"]
fn clean_mob_cuts_match_legacy_refreshes() {
    sunrise_gameplay_common::game::in_own_process(
        "game::entity_tick_schedule_tests::clean_mob_cuts_match_legacy_refreshes",
        || run_with_game_stack(check_clean_mob_cuts),
    );
}

fn check_clean_mob_cuts() {
    let witness = Witness::default();
    mod_platform::__private::initialize().expect("mod API runtime");
    let _registration = mod_platform::__private::RegistrationGuard::open();
    let entry = mod_api::ModEntry::new("schedule_fixture", Box::new(Listen(witness.clone())));
    mod_platform::testing::with_mods(Arc::from([entry]), || {
        let mut field_backed = None;
        with_level(|game, lp| {
            field_backed = Some(ordered_projection_outcome(game, lp, &witness, true))
        });
        let field_backed = field_backed.unwrap();
        with_level(|game, lp| {
            ordered_projection_outcome(game, lp, &witness, false).assert_same(&field_backed)
        });
    });
    mod_platform::testing::with_mods(Arc::from([]), || {
        with_parked_level(check_parked_guest_view);
        with_parked_level(check_parked_guest_read_order);
        check_parked_guest_regressions();
    });
    drop(_registration);
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "guest_armour",
        Box::new(GuestArmourMod),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        check_parked_armour_callback();
    });
}

struct GuestArmourMod;

#[derive(Clone)]
struct GuestArmourPart;

static ARMOUR_WEARER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[mod_api::__subscriptions]
impl Hooks for GuestArmourMod {
    fn register(&self, registrar: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let key = registrar.item_key("minecraft:leather_boots");
        registrar.item_part(key, GuestArmourPart);
    }
}

#[mod_api::sunrise_part]
impl ItemPart for GuestArmourPart {
    fn makes_piglins_neutral(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::MakesPiglinsNeutralEvent<'_>,
    ) {
        ARMOUR_WEARER.store(
            event.wearer.id().get(),
            std::sync::atomic::Ordering::Relaxed,
        );
        event.neutral = true;
    }
}

fn guest_record<'a>(
    game: &'a mut ServerGame<'_>,
    index: usize,
) -> &'a mut crate::game::server_side::PlayerRecord {
    let key = game.server.lan.as_ref().unwrap().hub.guests[index].player;
    game.server
        .players
        .get_mut(key)
        .expect("a parked guest's record is at rest")
}

fn check_parked_armour_callback() {
    use std::sync::atomic::Ordering::Relaxed;

    for (item, loans, wearer) in [
        ("minecraft:leather_boots", 1, 10_001),
        ("minecraft:iron_boots", 0, 0),
    ] {
        assert_guest_resume_pair("armour part", loans, |game, _| {
            ARMOUR_WEARER.store(0, Relaxed);
            guest_record(game, 0).common.armor[3] = Some(ItemStack::new(item, 1));
            assert_eq!(ARMOUR_WEARER.load(Relaxed), 0);
        });
        assert_eq!(ARMOUR_WEARER.swap(0, Relaxed), wearer);
    }
}

fn check_parked_guest_view(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;

    prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 4));
    let receivers = install_bench_guests(game, lp, 1);
    let first = game.lan_guest_views(lp);
    receivers[0].try_iter().for_each(drop);
    let before = guest_table_state(game, lp);
    let n = GUEST_VIEW_LOANS.get();
    let parked = game.resume_guest_views(lp);
    assert_eq!(GUEST_VIEW_LOANS.get(), n, "settled guest");
    assert_eq!(format!("{parked:?}"), format!("{first:?}"));
    assert_eq!(guest_table_state(game, lp), before);
    assert_eq!(
        receivers[0].try_iter().count(),
        0,
        "quiet collection packets"
    );

    let capture = crate::tick_profile::capture_guest_views();
    let attachments = sunrise_perf_format::counter("mob_guest_views", &[("path", "attachments")]);
    game.bind_player_attachments(lp, 1, true);
    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
    let header = game.server.players.header(key).unwrap();
    assert!(header.attachments.registration().is_some());
    let n = GUEST_VIEW_LOANS.get();
    let attached = attachments.get();
    assert_eq!(game.resume_guest_views(lp).len(), 1);
    assert_eq!(GUEST_VIEW_LOANS.get(), n + 1);
    assert_eq!(attachments.get(), attached + 1);
    drop(capture);
    game.server
        .players
        .header_mut(key)
        .unwrap()
        .attachments
        .retire();

    {
        let effects = &mut guest_record(game, 0).common.potion_effects;
        effects.add(sunrise_level::effects::EffectInstance::new(
            "invisibility",
            100,
            0,
        ));
        effects.add(sunrise_level::effects::EffectInstance::new(
            "hero_of_the_village",
            100,
            0,
        ));
    }
    {
        let mode = guest_record(game, 0).mode_parts();
        *mode.sleeping = Some([4, 100, 70]);
        *mode.sleep_timer = 26;
    }
    {
        let mut body = guest_record(game, 0).body_parts();
        body.presence.sneaking = true;
        body.body.set_sprinting(true);
        body.presence.previous_position[0] -= 3.0;
        let mut at = body.body.view().position();
        at[2] += 1.0;
        body.body.set_position(at);
        *body.yaw += 30.0;
        *body.pitch -= 14.0;
        let (yaw, pitch) = (*body.yaw, *body.pitch);
        let motion = body.body.motion_mut().unwrap();
        motion.swimming = true;
        motion.yaw = yaw;
        motion.pitch = pitch;
        motion.main_hand = Some(Arc::from("minecraft:iron_pickaxe"));
        motion.health.invulnerable_time = 11;
        motion.health.last_hurt_mob = Some((1234, 15));
    }
    let mut tool = ItemStack::new("minecraft:iron_pickaxe", 1);
    tool.damage = 7;
    let record = guest_record(game, 0);
    let selected = record.common.selected;
    record.common.inventory[selected] = Some(tool);
    record.common.offhand = Some(ItemStack::new("minecraft:torch", 1));
    game.server
        .players
        .by_conn_mut(game.server.lan.as_ref().unwrap(), 1)
        .unwrap()
        .server
        .combat
        .0
        .record_mut()
        .unwrap()
        .last_hurt_by = Some((
        (1235, sunrise_game_data::text::Text::literal("zombie")),
        game.level_data.game_time,
    ));
    let n = GUEST_VIEW_LOANS.get();
    let parked = game.resume_guest_views(lp);
    assert_eq!(GUEST_VIEW_LOANS.get(), n);
    assert!(parked[0].1.sneaking && parked[0].1.swimming);
    assert_eq!(parked[0].1.velocity.x, 3.0);
    assert!(parked[0].1.invisible && parked[0].1.invulnerable && !parked[0].1.hero);
    assert_eq!(parked[0].1.last_hurt, Some((1234, 15)));
    assert!(game.as_console(lp, |g, lp| g.run_command(lp, "team add guest_team")));
    assert!(game.as_console(lp, |g, lp| g.run_command(lp, "team join guest_team guest1")));
    *guest_record(game, 0).mode_parts().sleeping = None;
    {
        use sunrise_sim::pose::Pose;
        let mut body = guest_record(game, 0).body_parts();
        body.body.set_fall_flying(true);
        let motion = body.body.motion_mut().unwrap();
        motion.pose = Pose::FallFlying;
        motion.dimensions = motion.pose.dimensions(motion.scale);
    }
    let n = GUEST_VIEW_LOANS.get();
    let _ = game.resume_guest_views(lp);
    assert_eq!(GUEST_VIEW_LOANS.get(), n);
    for (item, gold) in [
        ("minecraft:golden_helmet", true),
        ("minecraft:iron_helmet", false),
    ] {
        let mut stack = ItemStack::new(item, 1);
        stack.damage = 1;
        guest_record(game, 0).common.armor[0] = Some(stack);
        let n = GUEST_VIEW_LOANS.get();
        let actual = game.resume_guest_views(lp);
        assert_eq!(GUEST_VIEW_LOANS.get(), n);
        assert_eq!(actual[0].1.gold_armor, gold);
        assert_eq!(actual[0].1.armor_cover, 0.25);
    }
    assert_eq!(guest_table_state(game, lp), before);
}

fn check_parked_guest_read_order(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;
    use sunrise_core::position::BlockPos;
    use sunrise_world::level::LandingWrite;

    prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 4));
    let _receivers = install_bench_guests(game, lp, 2);
    let legacy = game.lan_guest_views(lp);
    let at = BlockPos::new(2, 99, 70);
    let old = lp.common.lv.world.block(at.x, at.y, at.z);
    sunrise_sim::block_contact::landed(old, at, vec![LandingWrite::DestroyBlock { drop: false }]);
    let n = GUEST_VIEW_LOANS.get();
    let actual = game.resume_guest_views(lp);
    assert_eq!(
        GUEST_VIEW_LOANS.get(),
        n + 1,
        "only first guest drains the contact"
    );
    assert!(!sunrise_sim::block_contact::has_pending());
    assert_ne!(lp.common.lv.world.block(at.x, at.y, at.z), old);
    assert_eq!(format!("{actual:?}"), format!("{legacy:?}"));

    let n = GUEST_VIEW_LOANS.get();
    let capture = crate::tick_profile::capture_guest_views();
    let refused = sunrise_perf_format::counter("mob_guest_views", &[("path", "refused")]);
    let refusals = refused.get();
    let nested = game
        .as_player(lp, 1, |game, lp| game.resume_guest_views(lp))
        .unwrap();
    drop(capture);
    assert_eq!(refused.get(), refusals + 1);
    assert_eq!(nested.iter().map(|g| g.0).collect::<Vec<_>>(), [2]);
    assert_eq!(
        GUEST_VIEW_LOANS.get(),
        n + 2,
        "nested collection uses the real lookup"
    );
}

fn check_parked_guest_regressions() {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;
    use sunrise_gameplay_common::game::held_items::OFFHAND_SLOT;
    use sunrise_protocol::{buf::Reader, packets::play::Clientbound as Packet};
    use sunrise_sim::lan::Out;

    for case in [
        "yaw",
        "pitch",
        "flying",
        "walking",
        "walking_finite",
        "offhand",
    ] {
        let mut expected = None;
        for forced in [true, false] {
            with_parked_level(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 4));
                let receivers = install_bench_guests(game, lp, 1);
                game.lan_guest_views(lp);
                let before = guest_table_state(game, lp);
                receivers[0].try_iter().for_each(drop);
                if case == "offhand" {
                    let record = guest_record(game, 0);
                    record.common.selected = OFFHAND_SLOT;
                    record.common.offhand = Some(ItemStack::new("minecraft:shield", 1));
                }
                {
                    let mode = guest_record(game, 0).mode_parts();
                    match case {
                        "flying" => mode.abilities.flying_speed = f32::NAN,
                        "walking" => mode.abilities.walking_speed = f32::NAN,
                        "walking_finite" => mode.abilities.walking_speed = 0.2,
                        _ => {}
                    }
                }
                let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                let mut body = game.server.players.body_parts(key).unwrap();
                match case {
                    "yaw" => {
                        *body.yaw = f32::NAN;
                        let yaw = *body.yaw;
                        body.body.motion_mut().unwrap().yaw = yaw;
                    }
                    "pitch" => {
                        *body.pitch = f32::NAN;
                        let pitch = *body.pitch;
                        body.body.motion_mut().unwrap().pitch = pitch;
                    }
                    "flying" => body.body.motion_mut().unwrap().flying_speed = f32::NAN,
                    _ => {}
                }
                let n = GUEST_VIEW_LOANS.get();
                let views = if forced {
                    game.lan_guest_views(lp)
                } else {
                    game.resume_guest_views(lp)
                };
                assert_eq!(
                    GUEST_VIEW_LOANS.get() - n,
                    usize::from(forced || !matches!(case, "offhand" | "walking_finite")),
                    "{case}"
                );
                assert_eq!(views.len(), 1);
                if case == "offhand" {
                    assert_eq!(views[0].1.main_hand.as_deref(), Some("minecraft:shield"));
                }

                assert_eq!(guest_table_state(game, lp), before, "{case}");
                let g = &game.server.lan.as_ref().unwrap().hub.guests[0];
                let parts = game.server.players.get(g.player).unwrap().body_view();
                let mode = game.server.players.get(g.player).unwrap().mode_view();
                let body = parts.body.motion().unwrap();
                let packets = receivers[0]
                    .try_iter()
                    .flat_map(|packet| match packet {
                        Out::Packet(bytes) => vec![bytes],
                        Out::Packets(bodies) => bodies,
                        Out::Disconnect(_) => panic!("unexpected disconnect"),
                    })
                    .collect::<Vec<_>>();
                let mut teleport = 0;
                let mut abilities = 0;
                for bytes in &packets {
                    let mut reader = Reader::new(bytes);
                    let id = reader.varint().unwrap();
                    match Packet::decode(id, reader.rest()).unwrap() {
                        Packet::PlayerPosition(_) => teleport += 1,
                        Packet::PlayerAbilities(_) => abilities += 1,
                        _ => {}
                    }
                }
                assert_eq!(
                    teleport,
                    usize::from(matches!(case, "yaw" | "pitch")),
                    "{case}"
                );
                assert_eq!(
                    abilities,
                    usize::from(matches!(case, "flying" | "walking")),
                    "{case}"
                );
                let snapshot = (
                    format!("{views:?}"),
                    [
                        parts.yaw,
                        parts.pitch,
                        mode.abilities.flying_speed,
                        mode.abilities.walking_speed,
                        body.yaw,
                        body.pitch,
                        body.flying_speed,
                    ]
                    .map(f32::to_bits),
                    (
                        g.teleport_counter,
                        g.awaiting_teleport,
                        parts.presence.previous_position,
                        parts.body.position(),
                    ),
                    (
                        game.server.players.get(g.player).unwrap().common.selected,
                        body.main_hand.clone(),
                    ),
                    packets,
                );
                if let Some(expected) = &expected {
                    assert_eq!(&snapshot, expected, "{case}");
                } else {
                    expected = Some(snapshot);
                }
            });
        }
    }
}

fn guest_table_state(game: &ServerGame<'_>, lp: &Turn) -> Option<ServerOccupant> {
    guest_table_state_at(game, lp, 0)
}

fn guest_table_state_at(game: &ServerGame<'_>, lp: &Turn, index: usize) -> Option<ServerOccupant> {
    let guest = &game.server.lan.as_ref().unwrap().hub.guests[index];
    let id = mod_api::EntityId::new(guest.entity_id as u32).expect("a non-zero guest id");
    lp.common.lv.store.by_id(id)
}

#[test]
#[ignore = "daily"]
fn mob_cuts_keep_callback_edits_removals_and_births() {
    with_schedule(|game, lp, witness| {
        projection_items(game, lp, true);
        assert!(game.as_console(lp, |g, lp| {
            g.run_command(lp, "setblock 2 99 2 minecraft:stone")
        }));
        let shulker = id(summon(game, lp, "minecraft:shulker", 2.5, 2.5, QUIET_MOB));
        let pig = id(summon(game, lp, "minecraft:pig", 4.5, 2.5, QUIET_MOB));
        let horse = id(summon(game, lp, "minecraft:horse", 7.5, 2.5, QUIET_MOB));
        let removed = id(summon(game, lp, "minecraft:cow", 13.5, 2.5, QUIET_MOB));
        let mut expected = turns(&[shulker, pig, horse, removed]);
        let mut cuts = Vec::new();
        for x in [1.5, 3.5, 5.5, 7.5, 9.5, 11.5, 13.5, 15.5] {
            let stand = id(summon(
                game,
                lp,
                "minecraft:armor_stand",
                x,
                6.5,
                QUIET_STAND,
            ));
            let tail = id(summon(game, lp, "minecraft:pig", x, 10.5, QUIET_MOB));
            expected.extend(turns(&[stand]));
            match cuts.len() {
                1..=4 | 6 => expected.push(Event::Edited(true)),
                5 => expected.push(Event::Spawned(true)),
                _ => {}
            }
            expected.extend(turns(&[tail]));
            cuts.push(stand);
        }
        let horse_key = key_of(lp, horse);
        let rides = game.mob_rides(lp);
        let wide = lp
            .common
            .lv
            .bodies
            .mobs
            .get(horse_key)
            .unwrap()
            .seen(
                base_of(lp, horse_key),
                synced_of(lp, horse_key),
                &rides,
                None,
                game.common.res.items(),
            )
            .bounds;
        {
            let mut record = witness.lock().unwrap();
            record.mob_edits.extend([
                (cuts[1], MobEdit::Velocity(pig)),
                (cuts[2], MobEdit::Invisible(pig)),
                (cuts[3], MobEdit::Baby(horse)),
                (cuts[4], MobEdit::Discard(removed)),
                (cuts[6], MobEdit::Invisible(pig)),
            ]);
            record.births.push(Birth {
                after: cuts[5],
                kind: "minecraft:pig",
                x: 4.5,
                z: 14.5,
                nbt: QUIET_MOB,
            });
        }
        game.tick_world(lp, true).unwrap();
        assert_eq!(events(witness), expected);
        let pig_key = key_of(lp, pig);
        let pig_base = base_of(lp, pig_key);
        assert_eq!(pig_base.velocity.x.to_bits(), 0.125_f64.to_bits());
        let rides = game.mob_rides(lp);
        let pig = lp.common.lv.bodies.mobs.get(pig_key).unwrap();
        assert!(
            pig.seen(
                pig_base,
                synced_of(lp, pig_key),
                &rides,
                None,
                game.common.res.items()
            )
            .invisible
        );
        let horse_base = base_of(lp, horse_key);
        let horse = lp.common.lv.bodies.mobs.get(horse_key).unwrap();
        let horse = horse.seen(
            horse_base,
            synced_of(lp, horse_key),
            &rides,
            None,
            game.common.res.items(),
        );
        assert!(horse.baby);
        let narrow = horse.bounds;
        assert!(narrow.size().x < wide.size().x);
        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .iter()
                .all(|(key, _)| row_id(lp, key) != removed || base_of(lp, key).is_removed())
        );
        let child_key = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(key, _)| base_of(lp, *key).position().z == 14.5)
            .unwrap()
            .0;
        assert_eq!(base_of(lp, child_key).tick_count, 0);
    });
}

fn falling_stand(game: &mut ServerGame<'_>, lp: &mut Turn, stand: u32) {
    let key = key_of(lp, stand);
    let mut edit = game.edit_server(lp);
    let (mut actor, _) = edit.turn_view(key).expect("a live stand");
    actor.set_velocity(Vec3::new(0.0, -0.25, 0.0));
    actor.set_fall_distance(1.0);
}

#[test]
#[ignore = "daily"]
fn built_in_stand_effects_between_mob_turns() {
    const FROST_BOOTS: &str = r#"{equipment:{feet:{id:"minecraft:leather_boots",count:1,components:{"minecraft:enchantments":{"minecraft:frost_walker":2}}}}}"#;
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            with_level(|game, lp| {
                projection_items(game, lp, true);
                for command in [
                    "setblock 2 99 2 minecraft:stone",
                    "setblock 5 99 5 minecraft:stone",
                    "fill 8 98 8 12 98 12 minecraft:stone",
                    "fill 8 99 8 12 99 12 minecraft:water",
                    "setblock 10 99 10 minecraft:stone",
                    "setblock 14 99 4 minecraft:stone",
                    "setblock 14 100 4 minecraft:turtle_egg[eggs=4]",
                ] {
                    assert!(
                        game.as_console(lp, |g, lp| g.run_command(lp, command)),
                        "{command}"
                    );
                }
                summon(game, lp, "minecraft:shulker", 2.5, 2.5, QUIET_MOB);
                summon(game, lp, "minecraft:warden", 5.5, 8.5, QUIET_MOB);
                summon(game, lp, "minecraft:armor_stand", 3.5, 6.5, QUIET_STAND);
                summon(game, lp, "minecraft:pig", 2.5, 11.5, QUIET_MOB);
                let falling = id(summon(game, lp, "minecraft:armor_stand", 5.5, 5.5, "{}"));
                falling_stand(game, lp, falling);
                summon(game, lp, "minecraft:pig", 5.5, 11.5, QUIET_MOB);
                let frosty = id(summon(
                    game,
                    lp,
                    "minecraft:armor_stand",
                    10.5,
                    10.5,
                    FROST_BOOTS,
                ));
                falling_stand(game, lp, frosty);
                summon(game, lp, "minecraft:pig", 9.5, 14.5, QUIET_MOB);
                game.summon_with_nbt(lp, "minecraft:armor_stand", [14.5, 100.5, 4.5], "{}")
                    .unwrap()
                    .expect("stand above the eggs");
                summon(game, lp, "minecraft:pig", 13.5, 11.5, QUIET_MOB);

                reseed_entities(game, lp);
                let eggs = lp.common.lv.world.block(14, 100, 4);
                dispense_fixture::start_recording();
                game.tick_world(lp, true).unwrap();
                let effects = dispense_fixture::stop_recording();
                assert!(
                    effects
                        .iter()
                        .any(|line| line == "G 5,100,5 minecraft:hit_ground"),
                    "{effects:?}"
                );
                assert!(
                    ordered(&lp.common.lv.bodies.armor_stands)[1]
                        .1
                        .ground
                        .on_ground
                );
                assert_eq!(
                    game.pack
                        .assets
                        .registry
                        .state(lp.common.lv.world.block(11, 99, 10))
                        .unwrap()
                        .name,
                    "minecraft:frosted_ice",
                );
                for _ in 0..500 {
                    if lp.common.lv.world.block(14, 100, 4) != eggs {
                        break;
                    }
                    game.tick_world(lp, true).unwrap();
                }
                assert_ne!(lp.common.lv.world.block(14, 100, 4), eggs);
            });
        });
    });
}

fn direct_bench_bodies(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    mobs: usize,
    stands: usize,
    cuts: usize,
) {
    let shulker = game
        .common
        .res
        .mob_types()
        .get("minecraft:shulker")
        .unwrap()
        .clone();
    let pig = game
        .common
        .res
        .mob_types()
        .get("minecraft:pig")
        .unwrap()
        .clone();
    let position = |i: usize| {
        Vec3::new(
            0.5 + 2.0 * (i % 32) as f64,
            100.0 + 4.0 * (i / 1024) as f64,
            0.5 + 2.0 * (i / 32 % 32) as f64,
        )
    };
    let insert_stand =
        |game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn, stand_index| {
            game.server.next_entity += 1;
            let id = game.server.next_entity;
            let at = position(stand_index + 2048);
            let mut stand = ArmorStand::new(at, 0.0);
            stand.no_gravity = true;
            let bounds = stand.bounds_at(at);
            let kind = mod_api::__private::entity_types::ARMOR_STAND;
            let cold = ColdBase::with_random(EntityRandom::own(LegacyRandom::new(i64::from(id))));
            admit_body(
                game,
                lp,
                (id, kind, at),
                cold,
                bounds,
                move |bodies, key| {
                    bodies.armor_stands.insert(key, stand);
                },
            );
        };
    let mut stand_index = 0;
    for i in 0..mobs {
        if i > 0 && i <= cuts {
            let end = stands * i / cuts;
            while stand_index < end {
                insert_stand(game, lp, stand_index);
                stand_index += 1;
            }
        }
        game.server.next_entity += 1;
        let id = game.server.next_entity;
        let kind = if i == 0 {
            Arc::clone(&shulker)
        } else {
            Arc::clone(&pig)
        };
        let mut mob = Mob::with_random(kind, 0.0, LegacyRandom::new(i64::from(id)));
        mob.persistent = true;
        let mut synced = MobSyncedWork::for_mob(&mob, Some(world_variants!(game)));
        synced.set_no_ai(true);
        synced.set_no_gravity(true);
        let base = EntityBase::new(
            mod_api::EntityId::new(id).expect("a non-zero entity id"),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            position(i),
            DEFAULT_MAX_AIR,
        );
        let cold = ColdBase::with_random(EntityRandom::own(mob.random.clone()));
        game.admit_new_mob_with_synced(lp, base, cold, mob, &synced);
    }
    for i in stand_index..stands {
        insert_stand(game, lp, i);
    }
}

fn admit_body(
    game: &mut ServerGame<'_>,
    lp: &mut Turn,
    (id, kind, at): (u32, mod_api::EntityTypeKey, Vec3),
    cold: ColdBase,
    bounds: Aabb,
    insert: impl FnOnce(&mut sunrise_gameplay_common::game::resident_state::LevelBodies, EntityKey),
) -> EntityKey {
    let base = EntityBase::new(
        mod_api::EntityId::new(id).expect("a non-zero entity id"),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    crate::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        cold,
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        insert,
    )
    .expect("a fresh id and uuid")
}

fn install_bench_guests(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    count: u32,
) -> Vec<std::sync::mpsc::Receiver<sunrise_sim::lan::Out>> {
    use crate::game::server_side::lan::LanSettings;
    use sunrise_gameplay_common::game::server_side::native_item_places::tests::guest;
    use sunrise_sim::lan::{NetConfig, PlayerSender, hub::HubConfig};

    game.lan_host(
        lp,
        LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            ..NetConfig::lan(0, String::new(), count as usize)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            allow_flight: false,
            seed: 0,
            max_players: count as usize,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    assert!(game.as_console(lp, |g, lp| {
        g.run_command(lp, "fill 2 99 70 22 99 70 minecraft:stone")
    }));
    (1..=count)
        .map(|conn| {
            let mut guest = guest(conn);
            let (tx, rx) = std::sync::mpsc::channel();
            guest.sender = PlayerSender::new(tx, Arc::default());
            guest.entity_id = 10_000 + conn as i32;
            guest.dimension = lp.common.lv.dim().id().to_owned();
            guest.loaded = true;
            guest.loading = false;
            guest.load_timeout = 0;
            crate::game::server_side::native_guest_turn_tests::list_guest(game, guest);
            guest_record(game, conn as usize - 1).body_parts().seed([
                f64::from(2 * conn) + 0.5,
                100.0,
                70.5,
            ]);
            let at = Vec3::new(f64::from(2 * conn) + 0.5, 100.0, 70.5);
            let body = PlayerMotion::new(game.motion, at);
            crate::game::server_side::native_guest_turn_tests::give_admitted_guest_body(
                game, lp, conn, body, true,
            );
            rx
        })
        .collect()
}

fn seat_guest_on(
    game: &mut ServerGame<'_>,
    lp: &mut Turn,
    key: sunrise_sim::lan::PlayerKey,
    vehicle: u32,
) {
    use crate::game::server_side::{actors::ActorRef, ride_transitions::RideCause};
    let rider = game
        .server
        .players
        .player_body_of(key)
        .expect("a settled guest body");
    let vehicle = mod_api::EntityId::new(vehicle).expect("a non-zero entity id");
    game.start_riding_actor(
        lp,
        ActorRef::Player(rider),
        ActorRef::Entity(vehicle),
        true,
        RideCause::Load,
    )
    .expect("the guest boards its vehicle");
}

fn equip_parked_guests(game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) {
    use sunrise_gameplay_common::game::boats_common::Boat;
    let at = Vec3::new(2.5, 100.0, 70.5);
    let mut boat = Boat::new("oak".into(), at, 0.0);
    boat.no_gravity = true;
    let base = EntityBase::new(
        mod_api::EntityId::new(20_001).expect("a non-zero entity id"),
        mod_api::__private::entity_types::OAK_BOAT,
        [0, 0, 0, 20_001],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_boat(lp, base, ColdBase::new(), boat);
    let keys: Vec<_> = game
        .server
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guests
        .as_slice()
        .iter()
        .map(|g| g.player)
        .collect();
    for key in keys {
        let common = &mut game.server.players.get_mut(key).unwrap().common;
        common.armor = [
            "minecraft:iron_helmet",
            "minecraft:diamond_chestplate",
            "minecraft:golden_leggings",
            "minecraft:leather_boots",
        ]
        .map(|item| Some(ItemStack::new(item, 1)));
        let mut tool = ItemStack::new("minecraft:iron_pickaxe", 1);
        tool.damage = 7;
        let selected = common.selected;
        common.inventory[selected] = Some(tool);
        common.offhand = Some(ItemStack::new("minecraft:shield", 1));
        common
            .potion_effects
            .add(sunrise_level::effects::EffectInstance::new(
                "invisibility",
                -1,
                0,
            ));
    }
    let seats: Vec<_> = game
        .server
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guests
        .as_slice()
        .iter()
        .map(|g| (g.conn, g.player))
        .collect();
    for (conn, key) in seats {
        if conn == 1 {
            seat_guest_on(game, lp, key, 20_001);
        } else {
            game.server
                .players
                .body_parts(key)
                .unwrap()
                .presence
                .sneaking = true;
        }
    }
    game.guest_boarded(lp, 1, None);
}

fn seed_shulker_cut(game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) {
    projection_items(game, lp, true);
    assert!(game.as_console(lp, |g, lp| {
        g.run_command(lp, "setblock 2 99 2 minecraft:stone")
    }));
    summon(game, lp, "minecraft:shulker", 2.5, 2.5, QUIET_MOB);
    summon(game, lp, "minecraft:armor_stand", 2.5, 7.5, QUIET_STAND);
}

#[test]
#[ignore = "daily"]
fn mob_projection_repairs_a_move_across_grid_columns() {
    with_schedule(|game, lp, witness| {
        seed_shulker_cut(game, lp);
        let moved = id(summon(game, lp, "minecraft:pig", 3.5, 11.5, QUIET_MOB));
        let moved_key = key_of(lp, moved);
        game.edit_server(lp)
            .turn_view(moved_key)
            .expect("a live mob")
            .0
            .set_no_physics(true);
        let cut = id(summon(
            game,
            lp,
            "minecraft:armor_stand",
            7.5,
            7.5,
            QUIET_STAND,
        ));
        summon(game, lp, "minecraft:pig", 14.5, 2.5, QUIET_MOB);
        witness
            .lock()
            .unwrap()
            .mob_edits
            .push((cut, MobEdit::Move(moved)));
        game.tick_world(lp, true).unwrap();
        assert!(
            events(witness).contains(&Event::Edited(true)),
            "cross-column move"
        );
        assert_eq!(
            base_of(lp, moved_key).position().x,
            11.5,
            "cross-column destination"
        );
    });
}

#[test]
#[ignore = "daily"]
fn mob_projection_reuse_shrinks_grid_reach_after_a_mob_turn() {
    with_schedule(|game, lp, _| {
        seed_shulker_cut(game, lp);
        let fish = id(summon(
            game,
            lp,
            "minecraft:pufferfish",
            7.5,
            11.5,
            QUIET_MOB,
        ));
        summon(game, lp, "minecraft:armor_stand", 7.5, 7.5, QUIET_STAND);
        summon(game, lp, "minecraft:pig", 14.5, 2.5, QUIET_MOB);
        let fish = key_of(lp, fish);
        {
            let mob = lp.common.lv.bodies.mobs.get_mut(fish).unwrap();
            Arc::make_mut(&mut mob.kind).width = 2.0;
            mob.extra.size = 2;
            mob.extra.counter2 = 61;
        }
        let before = lp
            .common
            .lv
            .bodies
            .mobs
            .get(fish)
            .unwrap()
            .bounds(base_of(lp, fish))
            .size()
            .x;
        game.tick_world(lp, true).unwrap();
        let fish_body = lp.common.lv.bodies.mobs.get(fish).unwrap();
        assert_eq!(fish_body.extra.size, 1, "pufferfish deflated");
        assert!(
            fish_body.bounds(base_of(lp, fish)).size().x < before,
            "the widest mob shrank"
        );
    });
}

#[test]
#[ignore = "daily"]
fn mob_projection_keeps_the_riders_grant_to_the_next_owner() {
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            with_level(|game, lp| {
                seed_shulker_cut(game, lp);
                let rider = id(summon(
                    game,
                    lp,
                    "minecraft:zombie",
                    6.5,
                    11.5,
                    "{NoGravity:1b,PersistenceRequired:1b,IsBaby:1b}",
                ));
                summon(game, lp, "minecraft:armor_stand", 7.5, 7.5, QUIET_STAND);
                let owner = id(summon(
                    game,
                    lp,
                    "minecraft:chicken",
                    7.5,
                    11.5,
                    "{NoGravity:1b,PersistenceRequired:1b,IsChickenJockey:1b}",
                ));
                assert!(game.try_mount_mob(lp, rider, owner));
                game.tick_world(lp, true).unwrap();
                assert_eq!(
                    lp.common
                        .lv
                        .store
                        .riding()
                        .vehicle_of(key_of(lp, rider).into()),
                    Some(key_of(lp, owner).into()),
                    "the rider keeps its seat on the next owner"
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn mob_projection_rebuilds_after_visiting_a_departed_row() {
    with_schedule(|game, lp, witness| {
        seed_shulker_cut(game, lp);
        summon(game, lp, "minecraft:pig", 5.5, 2.5, QUIET_MOB);
        let transfer = id(summon(
            game,
            lp,
            "minecraft:armor_stand",
            5.5,
            7.5,
            QUIET_STAND,
        ));
        let departing = id(summon(game, lp, "minecraft:cow", 8.5, 11.5, QUIET_MOB));
        summon(game, lp, "minecraft:armor_stand", 8.5, 7.5, QUIET_STAND);
        summon(game, lp, "minecraft:pig", 14.5, 2.5, QUIET_MOB);
        witness
            .lock()
            .unwrap()
            .mob_edits
            .push((transfer, MobEdit::Transfer(departing)));

        game.tick_world(lp, true).unwrap();
        let tape = events(witness);
        assert!(tape.contains(&Event::Edited(true)), "cross-level departure");
        assert!(
            tape.contains(&Event::Pre(departing)),
            "the departing row is visited before the transfer boundary"
        );
        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .iter()
                .all(|(key, _)| row_id(lp, key) != departing),
            "departed from the source list"
        );
    });
}

#[test]
#[ignore = "daily"]
fn mob_projection_keeps_a_split_parent_until_owning_removal() {
    #[derive(Clone, Default)]
    struct ObserveSplit(Arc<Mutex<Vec<u32>>>);

    #[mod_api::__subscriptions]
    impl Hooks for ObserveSplit {
        fn mob_split(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::MobSplitEvent<'_>,
        ) -> Flow {
            let position = host
                .entity(event.parent)
                .and_then(|entity| entity.position(host));
            assert_eq!(
                position,
                Some([5.5, 100.0, 11.5]),
                "split parent stays resident through the retain"
            );
            self.0.lock().unwrap().push(event.parent);
            Flow::Cancel
        }
    }

    run_with_game_stack(|| {
        let witness = ObserveSplit::default();
        let entry = mod_api::ModEntry::new("schedule_split", Box::new(witness.clone()));
        mod_platform::testing::with_mods(Arc::from([entry]), || {
            with_level(|game, lp| {
                seed_shulker_cut(game, lp);
                let parent = id(summon(
                    game,
                    lp,
                    "minecraft:slime",
                    5.5,
                    11.5,
                    "{Size:2,NoAI:1b,NoGravity:1b,PersistenceRequired:1b}",
                ));
                let parent_key = key_of(lp, parent);
                game.with_mob_synced(lp, parent_key, |synced| synced.set_health(0.0))
                    .expect("the split parent is a mob");
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(parent_key)
                    .unwrap()
                    .death_time = 19;
                game.latch_entity_died(lp, parent_key);
                summon(game, lp, "minecraft:armor_stand", 7.5, 7.5, QUIET_STAND);
                let tail = id(summon(game, lp, "minecraft:pig", 14.5, 2.5, QUIET_MOB));

                game.tick_world(lp, true).unwrap();
                assert_eq!(
                    *witness.0.lock().unwrap(),
                    [parent],
                    "split dispatches once before the final removal"
                );
                let resident = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .filter(|(key, _)| {
                        lp.common
                            .lv
                            .store
                            .base(*key)
                            .is_some_and(|base| !base.is_removed())
                    })
                    .count();
                assert_eq!(resident, 2, "the parent leaves and no children join");
                let tail_key = key_of(lp, tail);
                assert_eq!(
                    base_of(lp, tail_key).tick_count,
                    1,
                    "the mob pass resumes after special removal"
                );
                let later_stand = ordered(&lp.common.lv.bodies.armor_stands)[1].0;
                assert_eq!(
                    base_of(lp, later_stand).tick_count,
                    1,
                    "the later stand still runs"
                );
            });
        });
    });
}

fn with_forced_guest_views<T>(forced: bool, run: impl FnOnce() -> T) -> T {
    use crate::game::server_side::lan_mobs::FORCE_GUEST_VIEW_LOAN;
    struct RestoreMode(bool);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            FORCE_GUEST_VIEW_LOAN.set(self.0);
        }
    }
    let _restore = RestoreMode(FORCE_GUEST_VIEW_LOAN.replace(forced));
    run()
}

fn guest_packet_bodies(rx: &std::sync::mpsc::Receiver<sunrise_sim::lan::Out>) -> Vec<Vec<u8>> {
    use sunrise_sim::lan::Out;
    rx.try_iter()
        .flat_map(|packet| match packet {
            Out::Packet(bytes) => vec![bytes],
            Out::Packets(packets) => packets,
            Out::Disconnect(reason) => panic!("guest disconnected: {reason:?}"),
        })
        .collect()
}

fn parked_guest_state(
    g: &sunrise_sim::lan::guest::Guest,
    record: &crate::game::server_side::PlayerRecord,
    vehicle: Option<u32>,
) -> String {
    let parts = record.body_view();
    let mode = record.mode_view();
    let motion = parts.body.motion().map(|p| {
        format!(
            "{:?}",
            (
                (
                    p.position.components().map(f64::to_bits),
                    p.velocity.components().map(f64::to_bits),
                    p.ground,
                    p.pose,
                    p.dimensions
                ),
                (
                    [p.yaw, p.pitch, p.flying_speed].map(f32::to_bits),
                    p.health.health().to_bits(),
                    p.health.food.food,
                    p.health.food.saturation.to_bits()
                ),
                (
                    p.spectator,
                    p.local_spectator,
                    p.invulnerable,
                    p.is_passenger,
                    p.flying,
                    p.may_fly,
                    p.main_hand.as_deref()
                ),
                (
                    p.swimming,
                    p.fall_flying,
                    p.sprinting,
                    p.teleported,
                    p.teleported_delta,
                    p.collision_exclusions.boxes(),
                    &p.events,
                    p.client_loaded,
                    p.health.indicated_dir.map(f32::to_bits),
                    p.border.as_ref().map(|b| (
                        b.status(),
                        b.center().map(f64::to_bits),
                        b.absolute_max(),
                        b.size().to_bits()
                    ))
                ),
            )
        )
    });
    format!(
        "{:?}",
        (
            (
                g.conn,
                g.entity_id,
                g.uuid,
                &g.dimension,
                mode.game_mode(),
                mode.previous_mode.map(|m| m.id()),
                parts.death.dead,
                g.loaded,
                g.placed
            ),
            (
                parts.body.position().map(f64::to_bits),
                parts.presence.previous_position.map(f64::to_bits),
                parts.body.on_ground(),
                vehicle,
                g.vehicle_good,
                parts.body.collision_exclusions().boxes(),
                mode.respawn_saved,
                mode.sleeping,
                mode.sleep_timer
            ),
            (
                [
                    parts.yaw,
                    parts.pitch,
                    parts.body.health(),
                    parts.body.saturation(),
                    mode.abilities.flying_speed,
                    mode.abilities.walking_speed
                ]
                .map(f32::to_bits),
                mode.abilities.flags(),
                mode.abilities.may_build,
                parts.body.food(),
                g.teleport_counter,
                g.awaiting_teleport
            ),
            (
                record.common.selected,
                &record.common.inventory,
                &record.common.armor,
                &record.common.offhand,
                &record.common.potion_effects.list
            ),
            motion,
        )
    )
}

#[test]
#[ignore = "daily"]
fn parked_guest_views_match_full_turns_across_level_tick() {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            let mut expected = None;
            for forced in [true, false] {
                with_parked_level(|game, lp| {
                    projection_items(game, lp, true);
                    for x in [0, 1] {
                        prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(x, 4));
                    }
                    assert!(
                        game.as_console(lp, |g, lp| g.run_command(lp, "forceload add 0 48 31 79"))
                    );
                    assert!(game.as_console(lp, |g, lp| {
                        g.run_command(lp, "setblock 0 99 0 minecraft:stone")
                    }));
                    game.sync_tick_chunks(lp);
                    direct_bench_bodies(game, lp, 4, 3, 3);
                    let receivers = install_bench_guests(game, lp, 3);
                    equip_parked_guests(game, lp);
                    let guest_keys: Vec<(u32, _)> = game
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guests
                        .iter()
                        .map(|g| (g.conn, g.player))
                        .collect();
                    for (conn, key) in guest_keys {
                        let id = match conn {
                            2 => 1,
                            3 => 3,
                            _ => 0,
                        };
                        let mode = sunrise_core::game_mode::GameMode::from_id(id).unwrap();
                        let mut parts = game.server.players.get_mut(key).unwrap().mode_parts();
                        parts.change_game_mode(mode);
                        parts.abilities.update_for_mode(id);
                    }

                    with_forced_guest_views(true, || game.tick_world(lp, true).unwrap());
                    let residency = (0..3)
                        .map(|i| guest_table_state_at(game, lp, i))
                        .collect::<Vec<_>>();
                    for rx in &receivers {
                        guest_packet_bodies(rx);
                    }
                    let before = GUEST_VIEW_LOANS.get();
                    with_forced_guest_views(forced, || game.tick_world(lp, true).unwrap());
                    assert_eq!(
                        GUEST_VIEW_LOANS.get() - before,
                        if forced { 12 } else { 3 },
                        "guest loans during the level tick"
                    );
                    for (i, before) in residency.iter().enumerate() {
                        assert_eq!(
                            guest_table_state_at(game, lp, i),
                            *before,
                            "guest {i} residency"
                        );
                    }
                    let packets = receivers
                        .iter()
                        .map(guest_packet_bodies)
                        .collect::<Vec<_>>();
                    let state = game
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guests
                        .iter()
                        .map(|g| {
                            parked_guest_state(
                                g,
                                game.server.players.get(g.player).unwrap(),
                                game.server_player_vehicle_id(lp, g.player),
                            )
                        })
                        .collect::<Vec<_>>();
                    let outcome = ProjectionOutcome::read(game, lp);
                    let views = with_forced_guest_views(forced, || game.resume_guest_views(lp));
                    assert_eq!(views.len(), 3);
                    assert!(views[0].1.vehicle.is_some());
                    assert_eq!(
                        views[0].1.chest.as_deref(),
                        Some("minecraft:diamond_chestplate")
                    );
                    assert_eq!(
                        views[0].1.legs.as_deref(),
                        Some("minecraft:golden_leggings")
                    );
                    assert!(views[1].1.creative && !views[1].1.spectator);
                    assert!(views[2].1.creative && views[2].1.spectator);
                    let guests = (state, packets, format!("{views:?}"));
                    if let Some((projection, (states, streams, views))) = &expected {
                        outcome.assert_same(projection);
                        assert_eq!(
                            &guests.0, states,
                            "guest and motion state after the level tick"
                        );
                        assert_eq!(&guests.2, views, "final guest views");
                        for (guest, (actual, legacy)) in guests
                            .1
                            .iter()
                            .zip(streams as &Vec<Vec<Vec<u8>>>)
                            .enumerate()
                        {
                            assert_eq!(actual.len(), legacy.len(), "guest {guest} packet count");
                            for (index, (actual, legacy)) in actual.iter().zip(legacy).enumerate() {
                                assert!(
                                    actual == legacy,
                                    "guest {guest} packet {index} differs: actual prefix {:?}, expected {:?}",
                                    actual.get(..actual.len().min(16)),
                                    legacy.get(..legacy.len().min(16))
                                );
                            }
                        }
                    } else {
                        expected = Some((outcome, guests));
                    }
                });
            }
        });
    });
}

fn assert_guest_resume_pair(
    case: &str,
    expected_loans: usize,
    edit: impl Fn(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn),
) {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;

    let mut expected = None;
    for forced in [true, false] {
        with_parked_level(|game, lp| {
            prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 4));
            let receivers = install_bench_guests(game, lp, 1);
            game.lan_guest_views(lp);
            let before_residency = guest_table_state(game, lp);
            edit(game, lp);
            let edit_packets = guest_packet_bodies(&receivers[0]);
            let before = GUEST_VIEW_LOANS.get();
            let label = match (forced, case, expected_loans) {
                (true, "armour part", _) => Some("first"),
                (false, "armour part", 1) => Some("armour_callback"),
                (false, "armour part", 0) => Some("parked"),
                (false, "missing border", _) => Some("border"),
                (false, "rotation", _) => Some("pending_effect"),
                (false, "runtime id mirror", _) => Some("other"),
                _ => None,
            };
            let counter = label
                .map(|path| sunrise_perf_format::counter("mob_guest_views", &[("path", path)]));
            let old_count = counter.as_ref().map(|counter| counter.get());
            let capture = counter
                .as_ref()
                .map(|_| crate::tick_profile::capture_guest_views());
            let views = with_forced_guest_views(forced, || game.resume_guest_views(lp));
            let loans = GUEST_VIEW_LOANS.get() - before;
            drop(capture);
            if let Some(counter) = counter {
                assert_eq!(
                    counter.get(),
                    old_count.unwrap() + 1,
                    "{case} capture path {label:?}"
                );
            }
            let packets = guest_packet_bodies(&receivers[0]);
            let block = lp.common.lv.world.block(2, 99, 70);
            let score = game
                .common
                .score
                .board
                .score("guest1", "jumps")
                .map(|score| score.value);
            match case {
                "off hand" => assert_eq!(views[0].1.main_hand.as_deref(), Some("minecraft:shield")),
                "zero selected count" => {
                    assert_eq!(views[0].1.main_hand.as_deref(), Some("minecraft:stick"))
                }
                "expired attacker" => assert!(views[0].1.hurt_by.is_none()),
                "zero health" => assert!(!views[0].1.alive),
                "permanent immunity" | "ability immunity" => assert!(views[0].1.invulnerable),
                "nautilus" | "zombie nautilus" => {
                    assert!(
                        views[0]
                            .1
                            .vehicle
                            .as_ref()
                            .is_some_and(|vehicle| vehicle.nautilus)
                    );
                }
                "ordinary mob vehicle" => {
                    assert!(views[0].1.riding_vehicle.is_some());
                    assert!(views[0].1.vehicle.is_none());
                }
                "queued ender menu" => assert!(
                    game.server.lan.as_ref().unwrap().hub.guests[0]
                        .menu
                        .is_some(),
                    "the real turn opens the queued ender menu"
                ),
                "rotation" => {
                    use sunrise_protocol::{buf::Reader, packets::play::Clientbound as Packet};
                    let rotations = |bodies: &[Vec<u8>]| {
                        bodies
                            .iter()
                            .filter_map(|bytes| {
                                let mut reader = Reader::new(bytes);
                                let id = reader.varint().unwrap();
                                match Packet::decode(id, reader.rest()).unwrap() {
                                    Packet::PlayerRotation(rotation) => Some(rotation),
                                    _ => None,
                                }
                            })
                            .collect::<Vec<_>>()
                    };
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    let at = game.server.players.get(key).unwrap().body_view();
                    let forced = rotations(edit_packets.as_slice());
                    assert!(
                        matches!(&forced[..], [r] if r.yaw == at.yaw && r.pitch == at.pitch && !r.relative_yaw && !r.relative_pitch),
                        "the guest's own forced rotation reaches its wire once, not {}",
                        forced.len()
                    );
                    assert!(
                        rotations(packets.as_slice()).is_empty(),
                        "the host's pending forced rotation stays out of the guest's lent turn"
                    );
                }
                "stat objective" => assert_eq!(score, Some(1), "jump score increments"),
                "landing contact" => assert_eq!(
                    block,
                    game.pack
                        .assets
                        .registry
                        .default_state("minecraft:air")
                        .unwrap(),
                    "queued contact destroys the support"
                ),
                _ => {}
            }
            let host = game.server.lan.as_ref().unwrap();
            let guest = &host.hub.guests[0];
            if case == "teleported delta" {
                assert_eq!(
                    game.server
                        .players
                        .get(guest.player)
                        .unwrap()
                        .body_view()
                        .body
                        .motion()
                        .unwrap()
                        .teleported_delta,
                    [false; 3],
                    "the real turn consumes pending teleport axes"
                );
            }
            assert_eq!(
                guest_table_state(game, lp),
                before_residency,
                "{case} residency"
            );
            if let "minecraft:entity_interaction_range" | "minecraft:block_interaction_range" = case
            {
                let attrs = &game
                    .server
                    .players
                    .get(guest.player)
                    .unwrap()
                    .body_view()
                    .body
                    .motion()
                    .unwrap()
                    .attributes;
                let handle = attrs.lookup(attrs.key_ref(case)).unwrap();
                assert!(!attrs.instance(&handle).unwrap().is_dirty(), "{case} cache");
                assert_eq!(attrs.cached_value_of(case).unwrap(), 8.0, "{case} reach");
            }
            let hooks = lp
                .common
                .lv
                .bodies
                .hooks
                .iter()
                .map(|(key, _)| row_id(lp, key))
                .collect::<Vec<_>>();
            let outcome = (
                format!("{views:?}"),
                parked_guest_state(
                    guest,
                    game.server.players.get(guest.player).unwrap(),
                    game.server_player_vehicle_id(lp, guest.player),
                ),
                block,
                score,
                packets,
                hooks,
                (
                    game.server.players.contains_conn(host, 1),
                    game.server
                        .players
                        .by_conn(host, 1)
                        .unwrap()
                        .server
                        .combat
                        .0
                        .record()
                        .is_some(),
                    game.server
                        .players
                        .by_conn(host, 1)
                        .unwrap()
                        .server
                        .menu_publications
                        .pending(),
                    game.server.teleport_notes.len(),
                ),
            );
            if let Some(legacy) = &expected {
                assert_eq!(&outcome, legacy, "{case} outcome");
            } else {
                expected = Some(outcome);
            }
            assert_eq!(
                loans,
                if forced && !views.is_empty() {
                    1
                } else {
                    expected_loans
                },
                "{case} guest loans"
            );
        });
    }
}

#[test]
#[ignore = "daily"]
fn parked_guest_fallback_edits_match_full_turns() {
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            type GuestEdit = fn(
                &mut sunrise_sim::lan::guest::Guest,
                &mut BodyParts<'_>,
                &mut sunrise_sim::lan::ModeParts<'_>,
            );
            let motion_edits: &[GuestEdit] = &[
                |_, b, _| {
                    b.body.motion_mut().unwrap().teleported_delta[0] = true;
                },
                |_, b, _| b.body.motion_mut().unwrap().health.indicated_dir = Some(5.0),
                |_, b, _| b.body.motion_mut().unwrap().border = None,
                |_, b, _| b.body.stage(),
                |_, b, _| {
                    b.body.motion_mut().unwrap().main_hand = Some(Arc::from("minecraft:stick"))
                },
                |g, b, _| {
                    let loaded = !g.client_loaded(b.view());
                    b.body.motion_mut().unwrap().client_loaded = loaded;
                },
                |_, b, _| b.body.motion_mut().unwrap().entity_id = 0,
                |_, b, _| {
                    let yaw = *b.yaw + 1.0;
                    b.body.motion_mut().unwrap().yaw = yaw;
                },
                |_, b, _| {
                    let pitch = *b.pitch + 1.0;
                    b.body.motion_mut().unwrap().pitch = pitch;
                },
                |_, b, m| b.body.motion_mut().unwrap().spectator = !m.view().spectator(),
                |_, b, m| b.body.motion_mut().unwrap().local_spectator = !m.view().spectator(),
                |_, b, m| b.body.motion_mut().unwrap().may_fly = !m.abilities.may_fly,
                |_, b, m| b.body.motion_mut().unwrap().flying = !m.abilities.flying,
                |_, b, m| {
                    b.body.motion_mut().unwrap().flying_speed = m.abilities.flying_speed * 2.0
                },
                |_, b, m| b.body.motion_mut().unwrap().invulnerable = !m.abilities.invulnerable,
                |_, b, _| b.body.motion_mut().unwrap().is_passenger = true,
                |_, b, _| {
                    let food = b.body.view().food() - 1;
                    b.body.motion_mut().unwrap().health.food.food = food;
                },
                |_, b, _| {
                    let saturation = b.body.view().saturation() + 0.25;
                    b.body.motion_mut().unwrap().health.food.saturation = saturation;
                },
                |g, b, _| g.vehicle_good = Some(b.body.view().position()),
                |g, _, _| g.released = true,
                |g, _, _| g.respawning = true,
                |g, _, _| {
                    g.handover = Some(sunrise_sim::lan::arrivals::Handover {
                        id: 43,
                        since: 0,
                        record: serde_json::value::to_raw_value(&serde_json::Value::Null).unwrap(),
                    })
                },
                |_, b, _| {
                    b.body.take();
                },
                |_, b, _| b.body.motion_mut().unwrap().teleported = true,
                |_, b, _| {
                    b.body.motion_mut().unwrap().events.push(
                        sunrise_sim::motion::MotionEvent::FallDistanceReset(Vec3::ZERO),
                    )
                },
                |_, b, _| {
                    b.body
                        .motion_mut()
                        .unwrap()
                        .border
                        .as_mut()
                        .unwrap()
                        .set_center([2.0, 0.0])
                        .unwrap()
                },
                |_, b, _| {
                    b.body
                        .motion_mut()
                        .unwrap()
                        .border
                        .as_mut()
                        .unwrap()
                        .set_size(90.0)
                        .unwrap()
                },
                |_, b, _| {
                    b.body
                        .motion_mut()
                        .unwrap()
                        .border
                        .as_mut()
                        .unwrap()
                        .set_absolute_max(100)
                        .unwrap()
                },
                |_, b, _| {
                    b.body
                        .motion_mut()
                        .unwrap()
                        .border
                        .as_mut()
                        .unwrap()
                        .lerp_size_between(90.0, 100.0, 20)
                        .unwrap()
                },
                |_, b, _| {
                    b.body
                        .collision_exclusions_mut()
                        .set(&[[1.0, 99.0, 70.0, 2.0, 100.0, 71.0]])
                        .unwrap()
                },
                |_, b, _| {
                    b.body
                        .motion_mut()
                        .unwrap()
                        .collision_exclusions
                        .set(&[[1.0, 99.0, 70.0, 2.0, 100.0, 71.0]])
                        .unwrap()
                },
                |_, _, m| {
                    *m.respawn_saved =
                        Some(("minecraft:the_nether".into(), [1, 80, 1], 0.0, 0.0, true))
                },
            ];
            let names = [
                "teleported delta",
                "hurt direction",
                "missing border",
                "pending bodyless",
                "held mirror",
                "loaded mirror",
                "runtime id mirror",
                "yaw mirror",
                "pitch mirror",
                "spectator mirror",
                "local spectator mirror",
                "may fly mirror",
                "flying mirror",
                "flying speed mirror",
                "invulnerability mirror",
                "passenger mirror",
                "food mirror",
                "saturation mirror",
                "vehicle good",
                "released guest",
                "respawning guest",
                "handover",
                "missing motion",
                "teleported",
                "motion events",
                "border center",
                "border size",
                "border absolute max",
                "moving border",
                "guest collision exclusions",
                "motion collision exclusions",
                "foreign respawn point",
            ];
            assert_eq!(names.len(), motion_edits.len());
            fn edit_guest(game: &mut ServerGame<'_>, edit: GuestEdit) {
                let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                let (record, attachments) =
                    game.server.players.record_and_attachments_mut(key).unwrap();
                let (_, mut body, _, mut mode) = record.all(attachments);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |g| edit(g, &mut body, &mut mode));
            }
            for (case, edit) in names.into_iter().zip(motion_edits) {
                assert_guest_resume_pair(case, 1, |game, _| edit_guest(game, *edit));
            }
            let loanless_edits: [(&str, GuestEdit); 3] = [
                ("sleep mirror", |_, _, m| {
                    *m.sleeping = m.sleeping.is_none().then_some([4, 100, 70])
                }),
                ("previous mode", |_, _, m| {
                    *m.previous_mode = Some(sunrise_core::game_mode::GameMode::Adventure)
                }),
                ("current mode", |_, _, m| {
                    m.set_mode(sunrise_core::game_mode::GameMode::Adventure)
                }),
            ];
            for (case, edit) in loanless_edits {
                assert_guest_resume_pair(case, 0, |game, _| edit_guest(game, edit));
            }
            type GameEdit = fn(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn);
            let edits: &[(&str, GameEdit)] = &[
                ("rotation", |g, lp| {
                    use crate::game::server_side::lan_mobs::set_pending_guest_view_rotation;
                    g.as_player(lp, 1, |_, lp| set_pending_guest_view_rotation(lp))
                        .expect("the guest's own action runs");
                    set_pending_guest_view_rotation(lp)
                }),
                ("menu publication", |g, lp| {
                    std::mem::forget(g.hold_menu_opens(lp, 1));
                }),
                ("craft item", |g, _| {
                    g.server
                        .players
                        .by_conn_mut(g.server.lan.as_ref().unwrap(), 1)
                        .unwrap()
                        .common
                        .craft_grid[0] = Some(ItemStack::new("minecraft:stick", 1));
                }),
                ("teleport note", |g, lp| {
                    g.server.teleport_notes.push(
                        crate::game::server_side::server_travel::TeleportNote {
                            conn: 1,
                            uuid: 123,
                            name: String::from("guest1"),
                            from: [0.0; 3],
                            to: [1.0; 3],
                            dimension: lp.common.lv.dim().id().to_owned(),
                        },
                    );
                }),
                ("stat objective", |g, lp| {
                    assert!(g.as_console(lp, |g, lp| g.run_command(
                        lp,
                        "scoreboard objectives add jumps minecraft.custom:minecraft.jump"
                    )));
                    g.server
                        .players
                        .by_conn_mut(g.server.lan.as_ref().unwrap(), 1)
                        .unwrap()
                        .common
                        .stats
                        .events
                        .push((
                            "minecraft:custom".into(),
                            "minecraft:jump".into(),
                            sunrise_gameplay_common::stats::StatScoreOp::Add(1),
                        ));
                }),
                ("landing contact", |_, lp| {
                    let at = sunrise_core::position::BlockPos::new(2, 99, 70);
                    sunrise_sim::block_contact::landed(
                        lp.common.lv.world.block(at.x, at.y, at.z),
                        at,
                        vec![sunrise_world::level::LandingWrite::DestroyBlock { drop: false }],
                    );
                }),
                ("missing play", |g, _| {
                    *g.server
                        .players
                        .by_conn_mut(g.server.lan.as_ref().unwrap(), 1)
                        .unwrap() = crate::game::server_side::players::PlayerRecord::for_guest();
                }),
                ("missing combat", |g, _| {
                    g.server
                        .players
                        .by_conn_mut(g.server.lan.as_ref().unwrap(), 1)
                        .unwrap()
                        .server
                        .combat
                        .0 = Default::default();
                }),
                ("invalid craft size", |g, _| {
                    g.server
                        .players
                        .by_conn_mut(g.server.lan.as_ref().unwrap(), 1)
                        .unwrap()
                        .common
                        .craft_grid
                        .pop();
                }),
                ("open ender chest", |_, lp| {
                    let pos = (2, 99, 70);
                    lp.common.lv.world.block_entities.insert(
                        pos,
                        sunrise_level::containers::BlockEntity::Chest(vec![None; 27]),
                    );
                    lp.pl.ender_open =
                        crate::game::server_side::lan_actions_server::ender_open::PendingEnderOpen::capture(
                            &lp.common.lv,
                            pos,
                        );
                }),
                ("moving level border", |_, lp| {
                    let size = lp.common.lv.border.size();
                    lp.common
                        .lv
                        .border
                        .lerp_between(size, size * 0.5, 20)
                        .unwrap();
                    assert_eq!(lp.common.lv.border.size(), size);
                }),
                ("queued ender menu", |g, _| {
                    let title = sunrise_sim::lan::data::component_nbt(
                        &sunrise_game_data::text::Text::literal("guest ender chest").component(),
                    );
                    guest_record(g, 0).server.out.ender_menus.push(title);
                    assert!(g.server.lan.as_ref().unwrap().hub.guests[0].menu.is_none());
                }),
                ("empty advancement tree", |g, _| {
                    g.common.adv.remote_tree = None;
                    g.common.adv.tree = Arc::default();
                }),
            ];
            for (case, edit) in edits {
                assert_guest_resume_pair(case, 1, edit);
            }
            for (case, outer) in [("guest fishing hook", false), ("outer fishing hook", true)] {
                assert_guest_resume_pair(case, 1, |game, lp| {
                    if outer {
                        cast_bobber(game, lp);
                    } else {
                        game.as_player(lp, 1, |game, lp| {
                            assert!(
                                game.use_fishing_rod(
                                    lp,
                                    &ItemStack::new("minecraft:fishing_rod", 1)
                                )
                            );
                        })
                        .unwrap();
                    }
                    assert_eq!(lp.common.lv.bodies.hooks.iter().count(), 1);
                });
            }
            for attribute in [
                "minecraft:entity_interaction_range",
                "minecraft:block_interaction_range",
            ] {
                assert_guest_resume_pair(attribute, 1, |game, _| {
                    let mut body = guest_record(game, 0).body_parts();
                    let attributes = &mut body.body.motion_mut().unwrap().attributes;
                    let handle = attributes
                        .get_instance(attributes.key(attribute))
                        .unwrap()
                        .unwrap();
                    attributes
                        .edit(&handle, |instance, observer| {
                            instance.set_base_value(8.0, observer)
                        })
                        .unwrap();
                    assert!(
                        attributes.instance(&handle).unwrap().is_dirty(),
                        "{attribute}"
                    );
                });
            }
            assert_guest_resume_pair("interrupted turns", 1, |game, _| {
                let key = crate::game::server_side::players::Players::key_of(
                    game.server.lan.as_ref().unwrap(),
                    1,
                )
                .unwrap();
                game.server.players.mark_fault(key);
            });
            assert_guest_resume_pair("local player residency", 0, |game, lp| {
                game.hold_console_body(
                    lp,
                    Box::new(PlayerMotion::new(game.motion, Vec3::new(2.5, 100.0, 5.5))),
                );
                bind_local_player(game, lp, 99, 99);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn parked_guest_view_fields_match_full_turns() {
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            type GameEdit = fn(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn);
            let edits: &[(&str, GameEdit)] = &[
                ("off hand", |game, _| {
                    game.common.hand = sunrise_sim::first_person_sim::Hand::Off;
                    guest_record(game, 0).common.offhand =
                        Some(ItemStack::new("minecraft:shield", 1));
                }),
                ("zero selected count", |game, _| {
                    let common = &mut guest_record(game, 0).common;
                    common.selected = 5;
                    let mut stack = ItemStack::new("minecraft:stick", 1);
                    stack.count = 0;
                    common.inventory[5] = Some(stack);
                }),
                ("expired attacker", |game, _lp| {
                    game.server
                        .players
                        .by_conn_mut(game.server.lan.as_ref().unwrap(), 1)
                        .unwrap()
                        .server
                        .combat
                        .0
                        .record_mut()
                        .unwrap()
                        .last_hurt_by = Some((
                        (1234, sunrise_game_data::text::Text::literal("zombie")),
                        game.level_data.game_time - 101,
                    ));
                }),
                ("zero health", |game, _| {
                    let mut body = guest_record(game, 0).body_parts();
                    body.body.set_health(0.0);
                    let p = body.body.motion_mut().unwrap();
                    p.set_health(0.0, false).unwrap();
                    p.events.clear();
                }),
                ("permanent immunity", |game, _| {
                    guest_record(game, 0)
                        .body_parts()
                        .body
                        .motion_mut()
                        .unwrap()
                        .health
                        .permanently_invulnerable = true;
                }),
                ("ability immunity", |game, _| {
                    guest_record(game, 0).mode_parts().abilities.invulnerable = true;
                    guest_record(game, 0)
                        .body_parts()
                        .body
                        .motion_mut()
                        .unwrap()
                        .invulnerable = true;
                }),
            ];
            for (case, kind) in [
                ("nautilus", "minecraft:nautilus"),
                ("zombie nautilus", "minecraft:zombie_nautilus"),
                ("ordinary mob vehicle", "minecraft:pig"),
            ] {
                assert_guest_resume_pair(case, 0, |game, lp| {
                    let vehicle = id(summon(game, lp, kind, 2.5, 70.5, QUIET_MOB));
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    seat_guest_on(game, lp, key, vehicle);
                    guest_record(game, 0)
                        .body_parts()
                        .body
                        .motion_mut()
                        .unwrap()
                        .is_passenger = true;
                });
            }
            for (case, edit) in edits {
                assert_guest_resume_pair(case, 0, edit);
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn parked_guest_collection_reads_later_guests_after_the_earlier_turn() {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;
    use sunrise_sim::lan::guest::GuestKind;

    #[derive(Clone, Default)]
    struct MoveSecond(Arc<Mutex<Vec<u128>>>);

    #[mod_api::__subscriptions]
    impl Hooks for MoveSecond {
        fn player_teleported(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::PlayerTeleportedEvent<'_>,
        ) {
            self.0.lock().unwrap().push(event.player);
            if event.player == 123 {
                let second = host.entity(10_002).expect("second guest is still present");
                assert!(second.teleport_to(host, [9.5, 100.0, 70.5], None));
            }
        }
    }

    run_with_game_stack(|| {
        let witness = MoveSecond::default();
        let entry = mod_api::ModEntry::new("schedule_guest_order", Box::new(witness.clone()));
        mod_platform::testing::with_mods(Arc::from([entry]), || {
            let mut expected = None;
            for forced in [true, false] {
                with_parked_level(|game, lp| {
                    prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 4));
                    let receivers = install_bench_guests(game, lp, 7);
                    let guests = &mut game.server.lan.as_mut().unwrap().hub.guests;
                    guests.update(2, |g| g.dimension = "minecraft:the_nether".to_owned());
                    guests.update(3, |g| g.kind = GuestKind::Fake);
                    guests.update(4, |g| g.loaded = false);
                    guests.update(6, |g| g.placed = false);
                    guest_record(game, 5).body_parts().death.dead = true;
                    assert_eq!(
                        game.lan_guest_views(lp)
                            .iter()
                            .map(|view| view.0)
                            .collect::<Vec<_>>(),
                        [1, 2]
                    );
                    let before = GUEST_VIEW_LOANS.get();
                    assert_eq!(game.resume_guest_views(lp).len(), 2);
                    assert_eq!(
                        GUEST_VIEW_LOANS.get() - before,
                        0,
                        "both Overworld guests must be eligible before the queued teleport"
                    );
                    for rx in &receivers {
                        guest_packet_bodies(rx);
                    }
                    game.server.teleport_notes.push(
                        crate::game::server_side::server_travel::TeleportNote {
                            conn: 1,
                            uuid: 123,
                            name: "guest1".into(),
                            from: [2.5, 100.0, 69.5],
                            to: [2.5, 100.0, 70.5],
                            dimension: lp.common.lv.dim().id().to_owned(),
                        },
                    );

                    let views = with_forced_guest_views(forced, || game.resume_guest_views(lp));
                    assert_eq!(views.iter().map(|view| view.0).collect::<Vec<_>>(), [1, 2]);
                    assert_eq!(
                        views[1].1.position.components(),
                        [9.5, 100.0, 70.5],
                        "guest 2 must be sampled after guest 1's exit callback"
                    );
                    let hooks = std::mem::take(&mut *witness.0.lock().unwrap());
                    assert_eq!(hooks.first(), Some(&123));
                    let packets = receivers
                        .iter()
                        .map(guest_packet_bodies)
                        .collect::<Vec<_>>();
                    assert!(!packets[1].is_empty(), "guest 2 receives the teleport");
                    assert!(
                        packets[2].is_empty(),
                        "cross-level guest is not sent a teleport"
                    );
                    let state = game
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guests
                        .iter()
                        .map(|g| {
                            parked_guest_state(
                                g,
                                game.server.players.get(g.player).unwrap(),
                                game.server_player_vehicle_id(lp, g.player),
                            )
                        })
                        .collect::<Vec<_>>();
                    let outcome = (format!("{views:?}"), hooks, state, packets);
                    if let Some(legacy) = &expected {
                        assert_eq!(&outcome, legacy);
                    } else {
                        expected = Some(outcome);
                    }
                });
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn ordered_body_pairing_preserves_first_turn_clocks() {
    use sunrise_core::position::BlockPos;
    use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
    use sunrise_sim::lan::{Out, playerdata::ints_uuid};

    with_schedule(|game, lp, _| {
        let old_at = [2.5, 100.0, 2.5];
        game.add_primed_tnt(lp, BlockPos::new(2, 100, 2), 0.0, 80, None, None);
        let old = row_id(lp, ordered(&lp.common.lv.bodies.tnts)[0].0);
        let old_uuid = entity_uuid_of(&lp.common.lv.store, old).unwrap();
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        let fall_at = [5.5, 100.0, 2.5];
        const FALLING_UUID: [i32; 4] = [-67292236, -1226554377, -1557423164, 1502284904];
        let falling = sunrise_sim::save::with_test_uuid_counter(0x5EED_5EED_5EED_5EED, || {
            game.spawn_falling_block_entity(
                lp,
                sand,
                Vec3::new(fall_at[0], fall_at[1], fall_at[2]),
                Vec3::ZERO,
                true,
                Default::default(),
            )
        })
        .unwrap();

        game.tick_world(lp, false).unwrap();
        assert_eq!(ordered(&lp.common.lv.bodies.tnts)[0].1.fuse, 80);
        assert_eq!(ordered(&lp.common.lv.bodies.falling)[0].1.age, 0);
        assert_eq!(
            entity_uuid_of(&lp.common.lv.store, falling),
            Some(FALLING_UUID)
        );

        let rx = crate::game::server_side::lan::world_spawn_sync_tests::host_for(game, lp);
        let mut guest_key = None;
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.dimension = Dim::Overworld.id().into();
            g.center = Some((0, 0));
            g.sent_chunks.insert((0, 0));
            guest_key = Some(g.player);
        });
        game.server
            .players
            .get_mut(guest_key.unwrap())
            .unwrap()
            .body_parts()
            .body
            .set_position(old_at);
        let late_at = [8.5, 100.0, 2.5];
        let late = id(summon(
            game,
            lp,
            "minecraft:tnt",
            late_at[0],
            late_at[2],
            "{fuse:80s,UUID:[I;51,52,53,54]}",
        ));

        game.tick_world(lp, true).unwrap();
        let mut pairs = Vec::new();
        let mut packet_ids = Vec::new();
        for out in rx.try_iter() {
            let bodies = match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => Vec::new(),
            };
            for body in bodies {
                let mut reader = Reader::new(&body);
                let packet = Clientbound::decode(reader.varint().unwrap(), reader.rest()).unwrap();
                match packet {
                    Clientbound::BundleDelimiter(_) => packet_ids.push(0),
                    Clientbound::AddEntity(add) => {
                        packet_ids.push(add.id);
                        if [old, falling, late].contains(&(add.id as u32)) {
                            pairs.push(add);
                        }
                    }
                    Clientbound::SetEntityData(meta) => packet_ids.push(meta.id),
                    _ => {}
                }
            }
        }

        // ChunkMap.addEntity pairs late (103) on admission, then ChunkMap.tick pairs old (101, slot 14) and falling (102, slot 12) in fastutil order.
        assert_eq!(
            pairs.iter().map(|a| a.id as u32).collect::<Vec<_>>(),
            [late, old, falling]
        );
        assert!(
            packet_ids
                .windows(4)
                .any(|w| w == [0, falling as i32, falling as i32, 0])
        );
        let find = |id| {
            let mut adds = pairs.iter().filter(|a| a.id == id as i32);
            let a = adds.next().expect("body should pair");
            assert!(adds.next().is_none());
            a
        };
        assert_eq!(find(old).uuid, ints_uuid(old_uuid));
        assert_eq!(find(falling).uuid, ints_uuid(FALLING_UUID));
        assert_eq!(
            entity_uuid_of(&lp.common.lv.store, falling),
            Some(FALLING_UUID)
        );
        assert_eq!(find(late).uuid, ints_uuid([51, 52, 53, 54]));
        assert_eq!(find(falling).data, sand.0 as i32);
        let old_moved = [2.5, 100.0 + (f64::from(0.2f32) - 0.04), 2.48];
        let tnts = ordered(&lp.common.lv.bodies.tnts);
        let falls = ordered(&lp.common.lv.bodies.falling);
        assert_eq!(base_of(lp, tnts[0].0).position().components(), old_moved);
        assert_eq!(find(old).position, old_at);
        assert_eq!(
            base_of(lp, falls[0].0).position().components(),
            [5.5, 99.96, 2.5]
        );
        assert_eq!(find(falling).position, fall_at);
        assert_eq!(find(late).position, late_at);
        assert_ne!(base_of(lp, tnts[1].0).position().components(), late_at);
        assert_eq!(tnts[0].1.fuse, 79);
        assert_eq!(tnts[1].1.fuse, 79);
        assert_eq!(falls[0].1.age, 1);
    });
}
