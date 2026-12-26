use super::{
    ServerGame,
    creatures_server::{BORROWED_MOB_REFRESHES, BORROWED_MOB_YIELDS, FORCE_LEGACY_MOB_REFRESH},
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
    geometry::Vec3,
    nbt::{Tag, parse_snbt},
    position::ChunkPos,
    random::{LegacyRandom, LevelRandom, RandomSource},
};
use sunrise_gameplay_common::game::{
    Dim,
    chat_common::ChatCommonGameExt1 as _,
    commands_common::{Target, target_id},
    creatures::borrowed_tick::MobRefresh,
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    test_fixtures::run_with_game_stack,
};
use sunrise_items::items::ItemStack;
use sunrise_level::spans;
use sunrise_sim::{
    entities::ArmorStand,
    entity_nbt::mob_to_nbt,
    mobs::{Mob, Seen},
    motion::PlayerMotion,
};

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
    refresh_samples: Option<Vec<(u32, [usize; 4])>>,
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
        if let Some(samples) = &mut witness.refresh_samples {
            samples.push((event.entity, BORROWED_MOB_REFRESHES.get()));
        }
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

fn with_schedule(test: impl FnOnce(&mut ServerGame<'_>, &Witness) + Send + 'static) {
    run_with_game_stack(move || {
        let witness = Witness::default();
        mod_platform::__private::initialize().expect("mod API runtime");
        let _registration = mod_platform::__private::RegistrationGuard::open();
        let entry = mod_api::ModEntry::new("schedule_fixture", Box::new(Listen(witness.clone())));
        mod_platform::testing::with_mods(Arc::from([entry]), || {
            with_level(|game| test(game, &witness));
        });
    });
}

fn with_level(test: impl FnOnce(&mut ServerGame<'_>)) {
    with_level_membership(true, test);
}

fn with_parked_level(test: impl FnOnce(&mut ServerGame<'_>)) {
    with_level_membership(false, test);
}

fn with_level_membership(enabled: bool, test: impl FnOnce(&mut ServerGame<'_>)) {
    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::SERVER_INPUTS,
        sunrise_core::prepared_test_support::WORLDGEN_INPUTS,
    ]);
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.native_level_opened(Dim::Overworld);
        game.build_registries();
        game.reset_entity_residency_with_membership(enabled);
        prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
        game.set_difficulty_forced(2);
        for command in ["forceload add 0 0", "gamerule spawn_mobs false"] {
            assert!(game.as_console(|g| g.run_command(command)), "{command}");
        }
        game.sync_tick_chunks();
        assert!(game.entity_ticking_area()(4, 4));
        game.server.next_entity = 100;
        test(game);
    });
}

fn cast_bobber(game: &mut ServerGame<'_>) {
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 100.0, 5.5)));
    bind_local_player(game, 99, 99);
    let rod = ItemStack::new("minecraft:fishing_rod", 1);
    game.offhand = Some(rod.clone());
    assert!(game.use_fishing_rod(&rod));
    assert_eq!(game.hook.as_ref().unwrap().tick_count, 0);
}

fn summon(game: &mut ServerGame<'_>, kind: &str, x: f64, z: f64, nbt: &str) -> Target {
    game.summon_with_nbt(kind, [x, 100.0, z], nbt)
        .unwrap()
        .unwrap_or_else(|| panic!("summon {kind}"))
}

fn spawn_row(game: &mut ServerGame<'_>, x: f64, z: f64) -> Target {
    let level = game.level(game.dim.id()).expect("open level");
    let row = game
        .level_spawn_entity(
            level,
            ROW,
            [x, 100.0, z],
            &EntitySpawn::new(SpawnBody::General),
        )
        .expect("spawn general row");
    Target::General(row.id())
}

fn id(target: Target) -> u32 {
    target_id(target).expect("numbered entity")
}

fn marker(game: &mut ServerGame<'_>) -> u32 {
    id(summon(game, "minecraft:marker", 0.5, 0.5, "{}"))
}

fn events(witness: &Witness) -> Vec<Event> {
    std::mem::take(&mut witness.lock().unwrap().events)
}

fn turns(ids: &[u32]) -> Vec<Event> {
    ids.iter()
        .flat_map(|&id| [Event::Pre(id), Event::Post(id)])
        .collect()
}

fn level_phases(game: &mut ServerGame<'_>, running: bool) -> Vec<&'static str> {
    let _frame = spans::record_frame();
    spans::take_raw();
    game.tick_world(running).unwrap();
    spans::take_raw()
        .into_iter()
        .filter(|span| span.depth == 0 || span.name.starts_with("marker_"))
        .map(|span| span.name)
        .collect()
}

#[test]
#[ignore = "daily"]
fn level_batches_keep_their_ordered_cuts_and_resume_interleaved_mobs() {
    with_schedule(|game, witness| {
        let frame = id(summon(
            game,
            "minecraft:item_frame",
            10.0,
            8.0,
            "{Facing:3b}",
        ));
        let painting = id(summon(game, "minecraft:painting", 12.0, 8.0, "{facing:0b}"));
        let before_stands = marker(game);
        let early_stand = id(summon(game, "minecraft:armor_stand", 3.5, 3.5, "{}"));
        let before_boats = marker(game);
        let boat = id(summon(game, "minecraft:oak_boat", 3.5, 8.5, "{}"));
        let before_carts = marker(game);
        let cart = id(summon(game, "minecraft:minecart", 7.5, 8.5, "{}"));
        let before_fishing = marker(game);
        cast_bobber(game);
        let before_tridents = marker(game);
        let trident = id(summon(game, "minecraft:trident", 13.5, 13.5, "{}"));
        let before_rockets = marker(game);
        summon(
            game,
            "minecraft:firework_rocket",
            2.5,
            12.5,
            "{LifeTime:100}",
        );
        let before_items = marker(game);
        let item = id(summon(
            game,
            "minecraft:item",
            6.5,
            12.5,
            r#"{Item:{id:"minecraft:stone",count:1},PickupDelay:100s}"#,
        ));
        let before_mobs = marker(game);
        assert!(game.as_console(|g| g.run_command("setblock 9 99 2 minecraft:stone")));
        let shulker = id(summon(game, "minecraft:shulker", 9.5, 2.5, "{NoAI:1b}"));
        let interleaved_stand = id(summon(game, "minecraft:armor_stand", 4.5, 4.5, "{}"));
        let cow = id(summon(game, "minecraft:cow", 12.5, 2.5, "{NoAI:1b}"));
        let before_projectiles = marker(game);
        let arrow = id(summon(game, "minecraft:arrow", 13.5, 5.5, "{}"));
        let before_general = marker(game);
        let general = id(spawn_row(game, 7.5, 4.5));
        let remainder = marker(game);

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
        let phases = level_phases(game, true);
        let expected = [
            turns(&[
                painting,
                frame,
                before_stands,
                early_stand,
                before_boats,
                boat,
                before_carts,
                cart,
                before_fishing,
                before_tridents,
                trident,
                before_rockets,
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
        assert_eq!(game.entities.armor_stands[0].tick_count, 1);
        assert_eq!(game.entities.armor_stands[1].tick_count, 1);
        assert_eq!(game.entities.rockets[0].life, 1);
        assert_eq!(game.hook.as_ref().unwrap().tick_count, 1);
        assert_eq!(game.entities.dropped[0].ticks, 1);
        assert!(BORROWED_MOB_YIELDS.get() - yields_before >= 5);

        let phase_order = [
            "mods_joins_flush",
            "share_spawn_conditions",
            "tick_effects",
            "tick_using",
            "postprocess_chunks",
            "tick_lan_packets",
            "tick_blocks",
            "mods_joins_flush",
            "lan_mark_synced",
            "ordered_ticks",
            "tick_paintings",
            "tick_item_frames",
            "ordered_ticks",
            "tick_armor_stands",
            "tick_cushions",
            "portal_arrivals",
            "vehicle_portals",
            "ordered_ticks",
            "tick_boats",
            "ordered_ticks",
            "tick_carts",
            "tick_thunder",
            "tick_lecterns",
            "tick_maps",
            "tick_bolts",
            "marker_before_fishing",
            "ordered_ticks",
            "tick_fishing",
            "marker_before_tridents",
            "ordered_ticks",
            "tick_tridents",
            "marker_before_rockets",
            "ordered_ticks",
            "tick_rockets",
            "tick_ominous_item_spawners",
            "entity_portals",
            "marker_before_items",
            "ordered_ticks",
            "tick_items",
            "hoppers_catch_items",
            "mods_leaves_flush",
            "mods_joins_flush",
            "touch_arrows",
            "spawn_loaded_entities",
            "ordered_ticks",
            "tick_mobs",
            "mods_leaves_flush",
            "recheck_golem_openers",
            "mod_viewers",
            "ordered_ticks",
            "tick_general",
            "ordered_ticks",
            "tick_experience",
            "mods_leaves_flush",
            "entity_portals",
            "mods_joins_flush",
            "mods_leaves_flush",
            "tick_lan",
            "tick_sleep",
            "sleep_status",
            "sleep_status",
            "tick_end",
            "end_gateways",
            "end_gateways",
            "ordered_ticks",
            "late_wind_pushes",
            "tick_moving_pistons",
            "tick_block_entities",
            "tick_sculk_entities",
            "tick_sculk_blocks",
            "tick_block_entity_servers",
            "settle_hurt_teleports",
            "tick_game_tests",
            "publish_boss_bars",
            "lan_note_joined",
        ];
        assert_eq!(phases, phase_order);

        let joined_cow = game
            .entities
            .mobs
            .iter()
            .find(|m| m.core.id != shulker && m.core.id != cow)
            .unwrap()
            .core
            .id;
        let joined_arrow = game
            .entities
            .projectiles
            .iter()
            .find(|p| p.core.id != arrow)
            .unwrap()
            .core
            .id;
        game.tick_world(true).unwrap();
        let resumed: Vec<_> = events(witness).into_iter().filter(|event| {
            matches!(event, Event::Pre(id) | Event::Post(id) if [joined_cow, joined_arrow, before_projectiles, before_general].contains(id))
        }).collect();
        assert_eq!(
            resumed,
            turns(&[joined_cow, before_projectiles, joined_arrow, before_general])
        );
    });
}

#[test]
#[ignore = "daily"]
fn general_roots_and_foreign_riders_keep_their_separate_walks_on_cancel() {
    with_schedule(|game, witness| {
        let boat = summon(game, "minecraft:oak_boat", 5.5, 10.5, "{}");
        let foreign_second = spawn_row(game, 5.5, 10.5);
        let foreign_first = spawn_row(game, 5.5, 10.5);
        let sibling = spawn_row(game, 2.5, 2.5);
        let child = spawn_row(game, 2.5, 2.5);
        let grandchild = spawn_row(game, 2.5, 2.5);
        let root = spawn_row(game, 2.5, 2.5);

        for (rider, vehicle) in [
            (foreign_first, boat),
            (foreign_second, boat),
            (child, root),
            (grandchild, child),
            (sibling, root),
        ] {
            assert!(
                game.start_riding_target(rider, vehicle, true),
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

        game.tick_world(true).unwrap();
        assert_eq!(
            events(witness),
            [
                turns(&[id(boat)]),
                vec![Event::Pre(id(root))],
                turns(&[id(child)]),
                vec![Event::Spawned(true)],
                turns(&[
                    id(grandchild),
                    id(sibling),
                    id(foreign_first),
                    id(foreign_second)
                ]),
            ]
            .concat(),
        );
        let rows = &game.entities.general.rows;
        assert_eq!(rows.len(), 7);
        assert_eq!(
            rows.iter().map(|r| r.tick_count).collect::<Vec<_>>(),
            [1, 1, 1, 1, 1, 0, 0]
        );
        let joined = rows.last().unwrap().core.id;
        witness.lock().unwrap().cancel = None;

        game.tick_world(true).unwrap();
        assert_eq!(
            events(witness),
            turns(&[
                id(boat),
                id(root),
                id(child),
                id(grandchild),
                id(sibling),
                joined,
                id(foreign_first),
                id(foreign_second)
            ]),
        );
    });
}

#[test]
#[ignore = "daily"]
fn boat_cursor_sees_its_append_and_painting_snapshot_defers_its_append() {
    with_schedule(|game, witness| {
        let first = id(summon(game, "minecraft:painting", 12.0, 8.0, "{facing:0b}"));
        let second = id(summon(game, "minecraft:painting", 8.0, 8.0, "{facing:0b}"));
        let boat = id(summon(game, "minecraft:oak_boat", 3.5, 8.5, "{}"));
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
        game.tick_world(true).unwrap();
        let painted = game.entities.paintings[2].id;
        let afloat = game.entities.boats[1].core.id;
        assert_eq!(
            events(witness),
            [
                turns(&[first]),
                vec![Event::Spawned(true)],
                turns(&[second, boat]),
                vec![Event::Spawned(true)],
                turns(&[afloat]),
            ]
            .concat(),
        );
        assert_eq!(
            game.entities
                .paintings
                .iter()
                .map(|p| p.ticks)
                .collect::<Vec<_>>(),
            [1, 1, 0]
        );

        game.tick_world(true).unwrap();
        assert_eq!(
            events(witness),
            turns(&[first, second, painted, boat, afloat])
        );
        assert_eq!(
            game.entities
                .paintings
                .iter()
                .map(|p| p.ticks)
                .collect::<Vec<_>>(),
            [2, 2, 1]
        );
    });
}

#[test]
#[ignore = "daily"]
fn tnt_and_falling_blocks_wait_for_their_side_of_the_announcement_cut() {
    with_schedule(|game, witness| {
        game.server.ordered.late_from = sunrise_sim::join_seq::JoinSeq::MAX;
        let old_tnt = id(summon(game, "minecraft:tnt", 2.5, 2.5, "{fuse:80s}"));
        let between_early = marker(game);
        let old_fall = id(summon(game, "minecraft:falling_block", 5.5, 2.5, FALLING));
        let frozen = level_phases(game, false);
        assert!(frozen.contains(&"tick_lan"));
        assert!(!frozen.contains(&"tick_end"));
        assert_eq!(game.entities.tnts[0].fuse, 80);
        assert_eq!(game.entities.falling[0].age, 1);
        assert!(events(witness).is_empty());

        let late_tnt = id(summon(game, "minecraft:tnt", 8.5, 2.5, "{fuse:80s}"));
        let late_fall = id(summon(game, "minecraft:falling_block", 11.5, 2.5, FALLING));
        let last_late_join = game.entities.falling[1].core.join;
        let after_early = marker(game);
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

        game.tick_world(true).unwrap();
        assert_eq!(
            events(witness),
            [
                Event::Pre(between_early),
                Event::Moved([Some(true), Some(false), Some(false), Some(false)]),
                Event::Post(between_early),
                Event::Pre(after_early),
                Event::Moved([Some(true), Some(true), Some(false), Some(false)]),
                Event::Post(after_early),
                Event::Spawned(true),
                Event::Spawned(true),
            ],
        );
        assert_eq!(
            game.entities
                .tnts
                .iter()
                .map(|t| t.fuse)
                .collect::<Vec<_>>(),
            [79, 79, 80]
        );
        assert_eq!(
            game.entities
                .falling
                .iter()
                .map(|f| f.age)
                .collect::<Vec<_>>(),
            [2, 2, 1]
        );

        // Airborne bodies do not interact here, so their clocks alone cannot reveal the final turn.
        assert_eq!(game.server.ordered.done, Some(last_late_join));

        witness.lock().unwrap().samples.clear();
        game.tick_world(true).unwrap();
        assert_eq!(events(witness), turns(&[between_early, after_early]));
        assert_eq!(
            game.entities
                .tnts
                .iter()
                .map(|t| t.fuse)
                .collect::<Vec<_>>(),
            [78, 78, 79]
        );
        assert_eq!(
            game.entities
                .falling
                .iter()
                .map(|f| f.age)
                .collect::<Vec<_>>(),
            [3, 3, 2]
        );
        assert!(!mod_api::__private::mods().is_empty());
        prepare_landings(game);
        game.tick_world(true).unwrap();
        assert_eq!(game.entities.falling.len(), 3);
        assert_landings(game);
    });
}

fn prepare_landings(game: &mut ServerGame<'_>) {
    for x in [2, 5] {
        let support = format!("setblock {x} 99 13 minecraft:stone");
        assert!(game.as_console(|g| g.run_command(&support)));
        summon(
            game,
            "minecraft:falling_block",
            f64::from(x) + 0.5,
            13.5,
            FALLING,
        );
    }
}

fn assert_landings(game: &ServerGame<'_>) {
    let sand = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    assert_eq!(
        [game.world.block(2, 100, 13), game.world.block(5, 100, 13)],
        [sand, sand]
    );
}

#[test]
#[ignore = "daily"]
fn quiet_batches_tick_each_live_row_and_compact_landed_blocks() {
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            with_level(|game| {
                assert!(mod_api::__private::mods().is_empty());
                for x in [3.0, 7.0] {
                    summon(game, "minecraft:painting", x, 6.0, "{facing:0b}");
                    summon(game, "minecraft:item_frame", x, 9.0, "{Facing:3b}");
                    summon(game, "minecraft:trident", x, 12.0, "{}");
                }
                assert!(game.as_console(|g| g.run_command("setblock 9 99 2 minecraft:stone")));
                summon(game, "minecraft:shulker", 9.5, 2.5, "{NoAI:1b}");
                summon(game, "minecraft:armor_stand", 4.5, 4.5, "{}");
                summon(game, "minecraft:cow", 12.5, 2.5, "{NoAI:1b}");
                prepare_landings(game);

                let yields_before = BORROWED_MOB_YIELDS.get();
                let phases = level_phases(game, true);
                let batches = [
                    "tick_paintings",
                    "tick_item_frames",
                    "tick_armor_stands",
                    "tick_tridents",
                    "tick_mobs",
                    "tick_end",
                ];
                assert_eq!(
                    phases
                        .into_iter()
                        .filter(|name| batches.contains(name))
                        .collect::<Vec<_>>(),
                    batches
                );
                assert_eq!(
                    game.entities
                        .paintings
                        .iter()
                        .map(|p| p.ticks)
                        .collect::<Vec<_>>(),
                    [1, 1]
                );
                assert_eq!(
                    game.entities
                        .item_frames
                        .iter()
                        .map(|f| f.ticks)
                        .collect::<Vec<_>>(),
                    [1, 1]
                );
                assert_eq!(
                    game.entities
                        .tridents
                        .iter()
                        .map(|t| t.age)
                        .collect::<Vec<_>>(),
                    [1, 1]
                );
                assert_eq!(game.entities.armor_stands[0].tick_count, 1);
                assert_eq!(BORROWED_MOB_YIELDS.get() - yields_before, 1);
                assert!(game.entities.falling.is_empty());
                assert_landings(game);
            });
        })
    });
}

const QUIET_MOB: &str = "{NoAI:1b,NoGravity:1b,PersistenceRequired:1b}";
const QUIET_STAND: &str = "{NoGravity:1b}";

fn projection_items(game: &mut ServerGame<'_>, field_backed: bool) {
    assert!(game.server.world_tables.0.as_ref().is_none());
    let items = game.common.res.shared_items();
    game.common.server_items = field_backed.then(|| Arc::clone(&items));
    assert!(std::ptr::eq(game.common.res.items(), items.as_ref()));
    game.world.random = LevelRandom::for_level(LegacyRandom::new(173));
    assert!(game.as_console(|g| g.run_command("gamerule random_tick_speed 0")));
}

fn reseed_entities(game: &mut ServerGame<'_>) {
    for mob in &mut game.entities.mobs {
        mob.random = LegacyRandom::new(i64::from(mob.core.id));
    }
    for stand in &mut game.entities.armor_stands {
        stand.random = LegacyRandom::new(i64::from(stand.core.id));
    }
}

struct ProjectionOutcome {
    mobs: Vec<(u32, u32, Tag, Seen, [i64; 2])>,
    level_random: [i64; 2],
}

impl ProjectionOutcome {
    fn read(game: &ServerGame<'_>) -> Self {
        let items = game.common.res.items();
        Self {
            mobs: game
                .entities
                .mobs
                .iter()
                .map(|mob| {
                    let mut random = mob.random.clone();
                    let mut seen = mob.seen(None, items);
                    // Absolute section serials are allocated process-wide.
                    seen.section.1 = 0;
                    (
                        mob.core.id,
                        mob.age,
                        mob_to_nbt(
                            mob,
                            [0, 0, 0, mob.core.id as i32],
                            None,
                            None,
                            |_| None,
                            items,
                        ),
                        seen,
                        std::array::from_fn(|_| random.next_long()),
                    )
                })
                .collect(),
            level_random: {
                let mut random = game.world.random.clone();
                std::array::from_fn(|_| random.next_long())
            },
        }
    }

    fn assert_same(&self, legacy: &Self) {
        assert_eq!(self.level_random, legacy.level_random);
        assert_eq!(self.mobs.len(), legacy.mobs.len());
        for ((id, age, saved, seen, rng), (old_id, old_age, old_saved, old_seen, old_rng)) in
            self.mobs.iter().zip(&legacy.mobs)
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
    witness: &Witness,
    field_backed: bool,
    legacy: bool,
) -> (ProjectionOutcome, u64) {
    projection_items(game, field_backed);
    assert!(game.as_console(|g| g.run_command("setblock 2 99 2 minecraft:stone")));
    let shulker = id(summon(game, "minecraft:shulker", 2.5, 2.5, QUIET_MOB));
    let mut expected = vec![shulker];
    let mut mobs = vec![shulker];
    for x in [5.5, 8.5, 11.5] {
        expected.push(id(summon(
            game,
            "minecraft:armor_stand",
            x,
            5.5,
            QUIET_STAND,
        )));
        let pig = id(summon(game, "minecraft:pig", x, 2.5, QUIET_MOB));
        expected.push(pig);
        mobs.push(pig);
    }
    reseed_entities(game);
    let before = game.entities.mobs.stamp();
    let counts = refresh_counts(legacy, || game.tick_world(true).unwrap());
    let expected_counts = if field_backed && !legacy {
        [1, 0, 2, 0]
    } else {
        [0, 3, 0, 0]
    };
    assert_eq!(counts, expected_counts, "clean-cut refresh classes");
    let writes = game
        .entities
        .mobs
        .stamp()
        .writes_since(before)
        .expect("same resident mob list");
    assert_eq!(events(witness), turns(&expected));
    assert_eq!(
        game.entities
            .mobs
            .iter()
            .map(|mob| mob.core.id)
            .collect::<Vec<_>>(),
        mobs
    );
    assert!(
        game.entities
            .armor_stands
            .iter()
            .all(|stand| stand.tick_count == 1)
    );
    (ProjectionOutcome::read(game), writes)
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
        let mut legacy = None;
        with_level(|game| legacy = Some(ordered_projection_outcome(game, &witness, true, true)));
        let legacy = legacy.unwrap();
        with_level(|game| {
            let (active, writes) = ordered_projection_outcome(game, &witness, true, false);
            active.assert_same(&legacy.0);
            assert_eq!(writes, legacy.1, "mob list writes across clean stand cuts");
        });
        with_level(|game| {
            ordered_projection_outcome(game, &witness, false, false)
                .0
                .assert_same(&legacy.0)
        });
    });
    mod_platform::testing::with_mods(Arc::from([]), || {
        with_parked_level(check_parked_guest_view);
        with_parked_level(check_parked_guest_read_order);
        with_level(check_membership_guest_loan);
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
        ARMOUR_WEARER.store(event.wearer.id(), std::sync::atomic::Ordering::Relaxed);
        event.neutral = true;
    }
}

fn check_parked_armour_callback() {
    use std::sync::atomic::Ordering::Relaxed;

    for (item, loans, wearer) in [
        ("minecraft:leather_boots", 1, 10_001),
        ("minecraft:iron_boots", 0, 0),
    ] {
        assert_guest_resume_pair("armour part", loans, |game| {
            ARMOUR_WEARER.store(0, Relaxed);
            game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.armor[3] = Some(ItemStack::new(item, 1));
            });
            assert_eq!(ARMOUR_WEARER.load(Relaxed), 0);
        });
        assert_eq!(ARMOUR_WEARER.swap(0, Relaxed), wearer);
    }
}

fn check_parked_guest_view(game: &mut ServerGame<'_>) {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;

    prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 4));
    let receivers = install_bench_guests(game, 1);
    let first = game.lan_guest_views();
    receivers[0].try_iter().for_each(drop);
    let before = guest_table_state(game);
    let n = GUEST_VIEW_LOANS.get();
    let parked = game.resume_guest_views();
    assert_eq!(GUEST_VIEW_LOANS.get(), n, "settled guest");
    assert_eq!(format!("{parked:?}"), format!("{first:?}"));
    assert_eq!(guest_table_state(game), before);
    assert_eq!(
        receivers[0].try_iter().count(),
        0,
        "quiet collection packets"
    );

    use crate::game::server_side::lan_actions_server::building_cache;
    let capture = crate::tick_profile::capture_guest_views();
    let nested =
        sunrise_perf_format::counter("mob_guest_views", &[("path", "nested_building_cache")]);
    let attachments = sunrise_perf_format::counter("mob_guest_views", &[("path", "attachments")]);
    building_cache(game.server.lan.as_ref());
    let n = GUEST_VIEW_LOANS.get();
    let cached = nested.get();
    assert_eq!(game.resume_guest_views().len(), 1);
    assert_eq!(GUEST_VIEW_LOANS.get(), n + 1);
    assert_eq!(nested.get(), cached + 1);
    building_cache(None);

    game.bind_player_attachments(1, true);
    let host = game.server.lan.as_ref().unwrap();
    assert!(host.hub.guests[0].attachments.registration().is_some());
    let n = GUEST_VIEW_LOANS.get();
    let attached = attachments.get();
    assert_eq!(game.resume_guest_views().len(), 1);
    assert_eq!(GUEST_VIEW_LOANS.get(), n + 1);
    assert_eq!(attachments.get(), attached + 1);
    drop(capture);
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .attachments_mut(1)
        .unwrap()
        .retire();

    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.sneaking = true;
        g.sprinting = true;
        g.previous_position[0] -= 3.0;
        g.position[2] += 1.0;
        g.yaw += 30.0;
        g.pitch -= 14.0;
        let mut tool = ItemStack::new("minecraft:iron_pickaxe", 1);
        tool.damage = 7;
        g.inventory[g.selected] = Some(tool);
        g.offhand = Some(ItemStack::new("minecraft:torch", 1));
        g.effects.add(sunrise_level::effects::EffectInstance::new(
            "invisibility",
            100,
            0,
        ));
        g.effects.add(sunrise_level::effects::EffectInstance::new(
            "hero_of_the_village",
            100,
            0,
        ));
        g.bed = Some([4, 100, 70]);
        g.sleeping = true;
        g.sleep_timer = 26;
        let motion = g.motion.as_mut().unwrap();
        motion.swimming = true;
        motion.position = Vec3::new(g.position[0], g.position[1], g.position[2]);
        motion.yaw = g.yaw;
        motion.pitch = g.pitch;
        motion.main_hand = Some(Arc::from("minecraft:iron_pickaxe"));
        motion.health.invulnerable_time = 11;
        motion.health.last_hurt_mob = Some((1234, 15));
    });
    game.server.guest_combat.0.get_mut(&1).unwrap().last_hurt_by = Some((
        (1235, sunrise_game_data::text::Text::literal("zombie")),
        game.common.world.game_time,
    ));
    let n = GUEST_VIEW_LOANS.get();
    let parked = game.resume_guest_views();
    assert_eq!(GUEST_VIEW_LOANS.get(), n);
    assert!(parked[0].1.sneaking && parked[0].1.swimming);
    assert_eq!(parked[0].1.velocity.x, 3.0);
    assert!(parked[0].1.invisible && parked[0].1.invulnerable && !parked[0].1.hero);
    assert_eq!(parked[0].1.last_hurt, Some((1234, 15)));
    assert!(game.as_console(|g| g.run_command("team add guest_team")));
    assert!(game.as_console(|g| g.run_command("team join guest_team guest1")));
    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        use sunrise_sim::pose::Pose;
        g.fall_flying = true;
        g.sleeping = false;
        g.bed = None;
        let motion = g.motion.as_mut().unwrap();
        motion.fall_flying = true;
        motion.pose = Pose::FallFlying;
        motion.dimensions = motion.pose.dimensions(motion.scale);
    });
    let n = GUEST_VIEW_LOANS.get();
    let gliding = game.resume_guest_views();
    assert_eq!(GUEST_VIEW_LOANS.get(), n);
    assert!(gliding[0].1.allies.is_empty());
    for (item, gold) in [
        ("minecraft:golden_helmet", true),
        ("minecraft:iron_helmet", false),
    ] {
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            let mut stack = ItemStack::new(item, 1);
            stack.damage = 1;
            g.armor[0] = Some(stack);
        });
        let n = GUEST_VIEW_LOANS.get();
        let actual = game.resume_guest_views();
        assert_eq!(GUEST_VIEW_LOANS.get(), n);
        assert_eq!(actual[0].1.gold_armor, gold);
        assert_eq!(actual[0].1.armor_cover, 0.25);
    }

    use sunrise_sim::join_seq::residency::{Change, Event};
    let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
    let identity = guest.residency.identity().unwrap();
    let mut table = game.common.resident_entities.table.borrow_mut();
    table.producer().push(Event {
        owner: before.0.owner,
        change: Change::Remove(identity),
    });
    table.drain();
    assert!(!table.is_settled_player(&guest.residency));
    drop(table);
    let n = GUEST_VIEW_LOANS.get();
    assert_eq!(game.resume_guest_views().len(), 1);
    assert_eq!(GUEST_VIEW_LOANS.get(), n + 1);
    let repaired = guest_table_state(game);
    assert_eq!((repaired.0, repaired.1), (before.0, before.1));
    assert!(repaired.2 > before.2, "put-back re-admits a missing row");
}

fn check_parked_guest_read_order(game: &mut ServerGame<'_>) {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;
    use sunrise_core::position::BlockPos;
    use sunrise_world::level::LandingWrite;

    prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 4));
    let _receivers = install_bench_guests(game, 2);
    let legacy = game.lan_guest_views();
    game.common.resident_entities.table.borrow_mut().drain();
    let at = BlockPos::new(2, 99, 70);
    let old = game.common.world.block(at.x, at.y, at.z);
    sunrise_sim::block_contact::landed(old, at, vec![LandingWrite::DestroyBlock { drop: false }]);
    let n = GUEST_VIEW_LOANS.get();
    let actual = game.resume_guest_views();
    assert_eq!(
        GUEST_VIEW_LOANS.get(),
        n + 1,
        "only first guest drains the contact"
    );
    assert!(!sunrise_sim::block_contact::has_pending());
    assert_ne!(game.common.world.block(at.x, at.y, at.z), old);
    assert_eq!(format!("{actual:?}"), format!("{legacy:?}"));

    let n = GUEST_VIEW_LOANS.get();
    let capture = crate::tick_profile::capture_guest_views();
    let refused = sunrise_perf_format::counter("mob_guest_views", &[("path", "refused")]);
    let refusals = refused.get();
    let nested = game.as_guest(1, |game| game.resume_guest_views()).unwrap();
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
    use sunrise_sim::{
        join_seq::{
            JoinSeq,
            residency::{Change, Event},
        },
        lan::Out,
    };

    for case in [
        "remove",
        "extract",
        "yaw",
        "pitch",
        "flying",
        "walking",
        "walking_finite",
        "offhand",
    ] {
        let mut expected = None;
        for forced in [true, false] {
            with_parked_level(|game| {
                prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 4));
                let receivers = install_bench_guests(game, 1);
                game.lan_guest_views();
                let before = guest_table_state(game);
                receivers[0].try_iter().for_each(drop);
                let host = game.server.lan.as_mut().unwrap();
                host.hub.guests.update(0, |g| {
                    let p = g.motion.as_mut().unwrap();
                    match case {
                        "yaw" => {
                            g.yaw = f32::NAN;
                            p.yaw = g.yaw;
                        }
                        "pitch" => {
                            g.pitch = f32::NAN;
                            p.pitch = g.pitch;
                        }
                        "flying" => {
                            g.abilities.flying_speed = f32::NAN;
                            p.flying_speed = g.abilities.flying_speed;
                        }
                        "walking" => g.abilities.walking_speed = f32::NAN,
                        "walking_finite" => g.abilities.walking_speed = 0.2,
                        "offhand" => {
                            g.selected = OFFHAND_SLOT;
                            g.offhand = Some(ItemStack::new("minecraft:shield", 1));
                        }
                        _ => {}
                    }
                });
                let g = &host.hub.guests[0];
                let identity = g.residency.identity().unwrap();
                if let Some(change) = match case {
                    "remove" => Some(Change::Remove(identity)),
                    "extract" => Some(Change::Extract(identity)),
                    _ => None,
                } {
                    game.common
                        .resident_entities
                        .table
                        .borrow()
                        .producer()
                        .push(Event {
                            owner: before.0.owner,
                            change,
                        });
                }

                let n = GUEST_VIEW_LOANS.get();
                let join = JoinSeq::upcoming().get();
                let views = if forced {
                    game.lan_guest_views()
                } else {
                    game.resume_guest_views()
                };
                assert_eq!(
                    GUEST_VIEW_LOANS.get() - n,
                    usize::from(forced || !matches!(case, "offhand" | "walking_finite")),
                    "{case}"
                );
                assert_eq!(
                    JoinSeq::upcoming().get(),
                    join,
                    "{case} drained during sampling"
                );
                assert_eq!(views.len(), 1);
                if case == "offhand" {
                    assert_eq!(views[0].1.main_hand.as_deref(), Some("minecraft:shield"));
                }

                let after = guest_table_state(game);
                assert_eq!((after.0, after.1), (before.0, before.1));
                assert_eq!(after.2 != before.2, case == "remove");
                assert_eq!(
                    JoinSeq::upcoming().get() - join,
                    u64::from(case == "remove")
                );
                let g = &game.server.lan.as_ref().unwrap().hub.guests[0];
                let body = g.motion.as_ref().unwrap();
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
                        g.yaw,
                        g.pitch,
                        g.abilities.flying_speed,
                        g.abilities.walking_speed,
                        body.yaw,
                        body.pitch,
                        body.flying_speed,
                    ]
                    .map(f32::to_bits),
                    (
                        g.teleport_counter,
                        g.awaiting_teleport,
                        g.previous_position,
                        g.position,
                    ),
                    (g.selected, body.main_hand.clone()),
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

fn check_membership_guest_loan(game: &mut ServerGame<'_>) {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;
    use sunrise_sim::join_seq::residency::{Change, Event, MembershipOp};

    prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 4));
    let _receivers = install_bench_guests(game, 1);
    let first = game.lan_guest_views();
    let before = guest_table_state(game);
    let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
    let identity = guest.residency.identity().unwrap();
    let journal = game.common.resident_entities.table.borrow().producer();
    assert!(journal.membership_enabled());
    let n = GUEST_VIEW_LOANS.get();
    let view = game.resume_guest_views();
    assert_eq!(GUEST_VIEW_LOANS.get(), n + 1);
    assert_eq!(format!("{view:?}"), format!("{first:?}"));

    let mut ops = Vec::new();
    journal.copy_membership_ops_into(&mut ops);
    let expected = [Change::Extract(identity), Change::PutBack(identity)];
    assert_eq!(
        ops,
        expected
            .repeat(2)
            .into_iter()
            .map(|change| {
                MembershipOp::Legacy(Event {
                    owner: before.0.owner,
                    change,
                })
            })
            .collect::<Vec<_>>(),
    );
    assert_eq!(guest_table_state(game), before);
}

fn guest_table_state(
    game: &ServerGame<'_>,
) -> (
    sunrise_sim::join_seq::residency::table::Location,
    Option<[i32; 4]>,
    Option<sunrise_sim::join_seq::JoinSeq>,
    Option<sunrise_sim::join_seq::JoinSeq>,
) {
    guest_table_state_at(game, 0)
}

fn guest_table_state_at(
    game: &ServerGame<'_>,
    index: usize,
) -> (
    sunrise_sim::join_seq::residency::table::Location,
    Option<[i32; 4]>,
    Option<sunrise_sim::join_seq::JoinSeq>,
    Option<sunrise_sim::join_seq::JoinSeq>,
) {
    let guest = &game.server.lan.as_ref().unwrap().hub.guests[index];
    let id = guest.entity_id as u32;
    let location = guest.residency.location().unwrap();
    let mut table = game.common.resident_entities.table.borrow_mut();
    let uuid = table.resident_uuid(id);
    let admission = table.admission_order()(id);
    let section = table.section_entry_order()(id);
    assert!(table.is_settled_player(&guest.residency));
    use sunrise_sim::join_seq::residency::table::EntityLookup;
    assert!(matches!(
        table.entity_lookup(&location.owner.dimension, id, |at| game.locate_server_resident_owner(at)),
        EntityLookup::Found { location: found, .. } if found == location
    ));
    (location, uuid, admission, section)
}

#[test]
#[ignore = "daily"]
fn mob_cuts_keep_callback_edits_removals_and_births() {
    with_schedule(|game, witness| {
        projection_items(game, true);
        assert!(game.as_console(|g| g.run_command("setblock 2 99 2 minecraft:stone")));
        let shulker = id(summon(game, "minecraft:shulker", 2.5, 2.5, QUIET_MOB));
        let pig = id(summon(game, "minecraft:pig", 4.5, 2.5, QUIET_MOB));
        let horse = id(summon(game, "minecraft:horse", 7.5, 2.5, QUIET_MOB));
        let removed = id(summon(game, "minecraft:cow", 13.5, 2.5, QUIET_MOB));
        let mut expected = turns(&[shulker, pig, horse, removed]);
        let mut cuts = Vec::new();
        let mut tails = Vec::new();
        for x in [1.5, 3.5, 5.5, 7.5, 9.5, 11.5, 13.5, 15.5] {
            let stand = id(summon(game, "minecraft:armor_stand", x, 6.5, QUIET_STAND));
            let tail = id(summon(game, "minecraft:pig", x, 10.5, QUIET_MOB));
            expected.extend(turns(&[stand]));
            match cuts.len() {
                1..=4 | 6 => expected.push(Event::Edited(true)),
                5 => expected.push(Event::Spawned(true)),
                _ => {}
            }
            expected.extend(turns(&[tail]));
            cuts.push(stand);
            tails.push(tail);
        }
        let wide = game.entities.mobs[2]
            .seen(None, game.common.res.items())
            .bounds;
        {
            let mut record = witness.lock().unwrap();
            record.refresh_samples = Some(Vec::new());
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
        game.tick_world(true).unwrap();
        assert_eq!(events(witness), expected);
        let samples = witness.lock().unwrap().refresh_samples.take().unwrap();
        let at = |id| samples.iter().find(|(target, _)| *target == id).unwrap().1;
        let classes = [
            Some(MobRefresh::Baseline),
            Some(MobRefresh::Repaired),
            Some(MobRefresh::Full),
            Some(MobRefresh::Full),
            None,
            Some(MobRefresh::Full),
            Some(MobRefresh::Full),
            Some(MobRefresh::Reused),
        ];
        for ((stand, next), class) in cuts.into_iter().zip(tails).zip(classes) {
            let before = at(stand);
            let after = at(next);
            let counts = std::array::from_fn(|i| after[i] - before[i]);
            assert_eq!(counts.iter().sum::<usize>(), 1, "stand {stand}: {counts:?}");
            if let Some(class) = class {
                assert_eq!(refresh_count(counts, class), 1, "stand {stand}: {counts:?}");
            } else {
                assert_eq!(
                    refresh_count(counts, MobRefresh::Reused),
                    0,
                    "discarded mob"
                );
            }
        }
        let pig = game
            .entities
            .mobs
            .iter()
            .find(|mob| mob.core.id == pig)
            .unwrap();
        assert_eq!(pig.core.velocity.x.to_bits(), 0.125_f64.to_bits());
        assert!(pig.seen(None, game.common.res.items()).invisible);
        let horse = game
            .entities
            .mobs
            .iter()
            .find(|mob| mob.core.id == horse)
            .unwrap();
        let horse = horse.seen(None, game.common.res.items());
        assert!(horse.baby);
        let narrow = horse.bounds;
        assert!(narrow.size().x < wide.size().x);
        assert!(
            game.entities
                .mobs
                .iter()
                .all(|mob| mob.core.id != removed || mob.removed)
        );
        let child = game
            .entities
            .mobs
            .iter()
            .find(|mob| mob.core.position.z == 14.5)
            .unwrap();
        assert_eq!(child.age, 0);
    });
}

fn refresh_counts(legacy: bool, run: impl FnOnce()) -> [usize; 4] {
    struct RestoreLegacyMode(bool);
    impl Drop for RestoreLegacyMode {
        fn drop(&mut self) {
            FORCE_LEGACY_MOB_REFRESH.set(self.0);
        }
    }

    let before = BORROWED_MOB_REFRESHES.get();
    let _restore = RestoreLegacyMode(FORCE_LEGACY_MOB_REFRESH.replace(legacy));
    run();
    let after = BORROWED_MOB_REFRESHES.get();
    std::array::from_fn(|i| after[i] - before[i])
}

fn refresh_count(counts: [usize; 4], refresh: MobRefresh) -> usize {
    counts[match refresh {
        MobRefresh::Baseline => 0,
        MobRefresh::Full => 1,
        MobRefresh::Reused => 2,
        MobRefresh::Repaired => 3,
    }]
}

#[test]
#[ignore = "daily"]
fn built_in_stand_effects_between_mob_turns() {
    const FROST_BOOTS: &str = r#"{equipment:{feet:{id:"minecraft:leather_boots",count:1,components:{"minecraft:enchantments":{"minecraft:frost_walker":2}}}}}"#;
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            with_level(|game| {
                projection_items(game, true);
                for command in [
                    "setblock 2 99 2 minecraft:stone",
                    "setblock 5 99 5 minecraft:stone",
                    "fill 8 98 8 12 98 12 minecraft:stone",
                    "fill 8 99 8 12 99 12 minecraft:water",
                    "setblock 10 99 10 minecraft:stone",
                    "setblock 14 99 4 minecraft:stone",
                    "setblock 14 100 4 minecraft:turtle_egg[eggs=4]",
                ] {
                    assert!(game.as_console(|g| g.run_command(command)), "{command}");
                }
                summon(game, "minecraft:shulker", 2.5, 2.5, QUIET_MOB);
                summon(game, "minecraft:warden", 5.5, 8.5, QUIET_MOB);
                summon(game, "minecraft:armor_stand", 3.5, 6.5, QUIET_STAND);
                summon(game, "minecraft:pig", 2.5, 11.5, QUIET_MOB);
                summon(game, "minecraft:armor_stand", 5.5, 5.5, "{}");
                game.entities.armor_stands[1].core.velocity.y = -0.25;
                game.entities.armor_stands[1].enchantment_fall_distance = 1.0;
                summon(game, "minecraft:pig", 5.5, 11.5, QUIET_MOB);
                summon(game, "minecraft:armor_stand", 10.5, 10.5, FROST_BOOTS);
                game.entities.armor_stands[2].core.velocity.y = -0.25;
                game.entities.armor_stands[2].enchantment_fall_distance = 1.0;
                summon(game, "minecraft:pig", 9.5, 14.5, QUIET_MOB);
                game.summon_with_nbt("minecraft:armor_stand", [14.5, 100.5, 4.5], "{}")
                    .unwrap()
                    .expect("stand above the eggs");
                summon(game, "minecraft:pig", 13.5, 11.5, QUIET_MOB);

                reseed_entities(game);
                let eggs = game.world.block(14, 100, 4);
                dispense_fixture::start_recording();
                let counts = refresh_counts(false, || game.tick_world(true).unwrap());
                let effects = dispense_fixture::stop_recording();
                assert!(
                    effects
                        .iter()
                        .any(|line| line == "G 5,100,5 minecraft:hit_ground"),
                    "{effects:?}"
                );
                assert_eq!(refresh_count(counts, MobRefresh::Baseline), 1);
                assert!(
                    refresh_count(counts, MobRefresh::Repaired) >= 1,
                    "{counts:?}"
                );
                assert!(game.entities.armor_stands[1].ground.on_ground);
                assert_eq!(
                    game.pack
                        .assets
                        .registry
                        .state(game.world.block(11, 99, 10))
                        .unwrap()
                        .name,
                    "minecraft:frosted_ice",
                );
                for _ in 0..500 {
                    if game.world.block(14, 100, 4) != eggs {
                        break;
                    }
                    game.tick_world(true).unwrap();
                }
                assert_ne!(game.world.block(14, 100, 4), eggs);
            });
        });
    });
}

fn direct_bench_bodies(game: &mut ServerGame<'_>, mobs: usize, stands: usize, cuts: usize) {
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
    let insert_stand = |game: &mut ServerGame<'_>, stand_index| {
        game.server.next_entity += 1;
        let id = game.server.next_entity;
        let mut stand = ArmorStand::new(id, position(stand_index + 2048), 0.0);
        stand.no_gravity = true;
        stand.random = LegacyRandom::new(i64::from(id));
        game.entities.armor_stands.push(stand);
    };
    let mut stand_index = 0;
    for i in 0..mobs {
        if i > 0 && i <= cuts {
            let end = stands * i / cuts;
            while stand_index < end {
                insert_stand(game, stand_index);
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
        let mut mob =
            Mob::with_random(id, kind, position(i), 0.0, LegacyRandom::new(i64::from(id)));
        mob.no_ai = true;
        mob.persistent = true;
        mob.no_gravity = true;
        game.entities.mobs.push(mob);
    }
    for i in stand_index..stands {
        insert_stand(game, i);
    }
}

fn install_bench_guests(
    game: &mut ServerGame<'_>,
    count: u32,
) -> Vec<std::sync::mpsc::Receiver<sunrise_sim::lan::Out>> {
    use crate::game::server_side::lan::LanSettings;
    use sunrise_gameplay_common::game::server_side::native_item_places::tests::guest;
    use sunrise_sim::lan::{NetConfig, PlayerSender, hub::HubConfig};

    game.lan_host(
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
            dimension: game.dim.id().to_owned(),
            allow_flight: false,
            seed: 0,
            max_players: count as usize,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    assert!(game.as_console(|g| g.run_command("fill 2 99 70 22 99 70 minecraft:stone")));
    (1..=count)
        .map(|conn| {
            let mut guest = guest(conn);
            let (tx, rx) = std::sync::mpsc::channel();
            guest.sender = PlayerSender::new(tx, Arc::default());
            guest.entity_id = 10_000 + conn as i32;
            guest.dimension = game.dim.id().to_owned();
            guest.position = [f64::from(2 * conn) + 0.5, 100.0, 70.5];
            guest.previous_position = guest.position;
            guest.on_ground = true;
            guest.loaded = true;
            guest.loading = false;
            guest.load_timeout = 0;
            game.server.lan.as_mut().unwrap().hub.guests.push(guest);
            rx
        })
        .collect()
}

fn equip_parked_guests(game: &mut ServerGame<'_>) {
    use sunrise_gameplay_common::game::boats_common::Boat;
    let mut boat = Boat::new(20_001, "oak".into(), Vec3::new(2.5, 100.0, 70.5), 0.0);
    boat.no_gravity = true;
    game.entities.boats.push(boat);
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update_all(|g| {
            g.armor = [
                "minecraft:iron_helmet",
                "minecraft:diamond_chestplate",
                "minecraft:golden_leggings",
                "minecraft:leather_boots",
            ]
            .map(|item| Some(ItemStack::new(item, 1)));
            let mut tool = ItemStack::new("minecraft:iron_pickaxe", 1);
            tool.damage = 7;
            g.inventory[g.selected] = Some(tool);
            g.offhand = Some(ItemStack::new("minecraft:shield", 1));
            g.effects.add(sunrise_level::effects::EffectInstance::new(
                "invisibility",
                -1,
                0,
            ));
            if g.conn == 1 {
                g.vehicle = Some(20_001);
            } else {
                g.sneaking = true;
            }
        });
    game.guest_boarded(1, None);
}

fn seed_shulker_cut(game: &mut ServerGame<'_>) {
    projection_items(game, true);
    assert!(game.as_console(|g| g.run_command("setblock 2 99 2 minecraft:stone")));
    summon(game, "minecraft:shulker", 2.5, 2.5, QUIET_MOB);
    summon(game, "minecraft:armor_stand", 2.5, 7.5, QUIET_STAND);
}

#[test]
#[ignore = "daily"]
fn mob_projection_repairs_a_move_across_grid_columns() {
    with_schedule(|game, witness| {
        seed_shulker_cut(game);
        let moved = id(summon(game, "minecraft:pig", 3.5, 11.5, QUIET_MOB));
        game.entities.mobs[1].no_physics = true;
        let cut = id(summon(game, "minecraft:armor_stand", 7.5, 7.5, QUIET_STAND));
        summon(game, "minecraft:pig", 14.5, 2.5, QUIET_MOB);
        witness
            .lock()
            .unwrap()
            .mob_edits
            .push((cut, MobEdit::Move(moved)));
        let counts = refresh_counts(false, || game.tick_world(true).unwrap());
        assert!(
            events(witness).contains(&Event::Edited(true)),
            "cross-column move"
        );
        let mob = game
            .entities
            .mobs
            .iter()
            .find(|mob| mob.core.id == moved)
            .unwrap();
        assert_eq!(mob.core.position.x, 11.5, "cross-column destination");
        assert_eq!(counts, [1, 0, 0, 1], "cross-column repair");
    });
}

#[test]
#[ignore = "daily"]
fn mob_projection_reuse_shrinks_grid_reach_after_a_mob_turn() {
    with_schedule(|game, _| {
        seed_shulker_cut(game);
        let fish = id(summon(game, "minecraft:pufferfish", 7.5, 11.5, QUIET_MOB));
        summon(game, "minecraft:armor_stand", 7.5, 7.5, QUIET_STAND);
        summon(game, "minecraft:pig", 14.5, 2.5, QUIET_MOB);
        for mob in &mut game.entities.mobs {
            if mob.core.id == fish {
                Arc::make_mut(&mut mob.kind).width = 2.0;
                mob.extra.size = 2;
                mob.extra.counter2 = 61;
            }
        }
        let before = game
            .entities
            .mobs
            .iter()
            .find(|mob| mob.core.id == fish)
            .unwrap()
            .bounds()
            .size()
            .x;
        let counts = refresh_counts(false, || game.tick_world(true).unwrap());
        let fish = game
            .entities
            .mobs
            .iter()
            .find(|mob| mob.core.id == fish)
            .unwrap();
        assert_eq!(fish.extra.size, 1, "pufferfish deflated");
        assert!(fish.bounds().size().x < before, "the widest mob shrank");
        assert_eq!(counts, [1, 0, 1, 0], "shrink before reuse");
    });
}

#[test]
#[ignore = "daily"]
fn mob_projection_keeps_the_riders_grant_to_the_next_owner() {
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            with_level(|game| {
                seed_shulker_cut(game);
                let rider = id(summon(
                    game,
                    "minecraft:zombie",
                    6.5,
                    11.5,
                    "{NoGravity:1b,PersistenceRequired:1b,IsBaby:1b}",
                ));
                summon(game, "minecraft:armor_stand", 7.5, 7.5, QUIET_STAND);
                let owner = id(summon(
                    game,
                    "minecraft:chicken",
                    7.5,
                    11.5,
                    "{NoGravity:1b,PersistenceRequired:1b,IsChickenJockey:1b}",
                ));
                assert!(game.try_mount_mob(rider, owner));
                let counts = refresh_counts(false, || game.tick_world(true).unwrap());
                assert_eq!(
                    counts,
                    [1, 0, 0, 1],
                    "repair the earlier rider grant to the next owner"
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn mob_projection_rebuilds_after_visiting_a_departed_row() {
    with_schedule(|game, witness| {
        seed_shulker_cut(game);
        summon(game, "minecraft:pig", 5.5, 2.5, QUIET_MOB);
        let transfer = id(summon(game, "minecraft:armor_stand", 5.5, 7.5, QUIET_STAND));
        let departing = id(summon(game, "minecraft:cow", 8.5, 11.5, QUIET_MOB));
        summon(game, "minecraft:armor_stand", 8.5, 7.5, QUIET_STAND);
        summon(game, "minecraft:pig", 14.5, 2.5, QUIET_MOB);
        witness
            .lock()
            .unwrap()
            .mob_edits
            .push((transfer, MobEdit::Transfer(departing)));

        let counts = refresh_counts(false, || game.tick_world(true).unwrap());
        let tape = events(witness);
        assert!(tape.contains(&Event::Edited(true)), "cross-level departure");
        assert!(
            !tape.contains(&Event::Pre(departing)),
            "unvisited departing row"
        );
        assert!(
            game.entities
                .mobs
                .iter()
                .all(|mob| mob.core.id != departing),
            "departed from the source list"
        );
        assert_eq!(
            counts,
            [1, 2, 0, 0],
            "visited tombstone must inhibit reuse on the next cut"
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
            with_level(|game| {
                seed_shulker_cut(game);
                let parent = id(summon(
                    game,
                    "minecraft:slime",
                    5.5,
                    11.5,
                    "{Size:2,NoAI:1b,NoGravity:1b,PersistenceRequired:1b}",
                ));
                game.entities.mobs[1].health = 0.0;
                game.entities.mobs[1].death_time = 19;
                game.server.died.insert(parent);
                summon(game, "minecraft:armor_stand", 7.5, 7.5, QUIET_STAND);
                let tail = id(summon(game, "minecraft:pig", 14.5, 2.5, QUIET_MOB));

                game.tick_world(true).unwrap();
                assert_eq!(
                    *witness.0.lock().unwrap(),
                    [parent],
                    "split dispatches once before the final removal"
                );
                assert_eq!(
                    game.entities.mobs.len(),
                    2,
                    "the parent leaves and no children join"
                );
                assert_eq!(game.entities.mobs[1].core.id, tail);
                assert_eq!(
                    game.entities.mobs[1].age, 1,
                    "the mob pass resumes after special removal"
                );
                assert_eq!(
                    game.entities.armor_stands[1].tick_count, 1,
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

fn parked_guest_state(g: &sunrise_sim::lan::guest::Guest) -> String {
    let motion = g.motion.as_deref().map(|p| {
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
                g.game_mode,
                g.previous_game_mode,
                g.dead,
                g.loaded,
                g.placed
            ),
            (
                g.position.map(f64::to_bits),
                g.previous_position.map(f64::to_bits),
                g.on_ground,
                g.vehicle,
                g.vehicle_good,
                g.collision_exclusions.boxes(),
                &g.respawn_elsewhere,
                g.bed,
                g.sleeping,
                g.sleep_timer
            ),
            (
                [
                    g.yaw,
                    g.pitch,
                    g.health,
                    g.saturation,
                    g.abilities.flying_speed,
                    g.abilities.walking_speed
                ]
                .map(f32::to_bits),
                g.abilities.flags(),
                g.abilities.may_build,
                g.food,
                g.teleport_counter,
                g.awaiting_teleport
            ),
            (
                g.selected,
                &g.inventory,
                &g.armor,
                &g.offhand,
                &g.effects.list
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
                with_parked_level(|game| {
                    projection_items(game, true);
                    for x in [0, 1] {
                        prepare_entity_ticking_neighborhood(game, ChunkPos::new(x, 4));
                    }
                    assert!(game.as_console(|g| g.run_command("forceload add 0 48 31 79")));
                    assert!(game.as_console(|g| g.run_command("setblock 0 99 0 minecraft:stone")));
                    game.sync_tick_chunks();
                    direct_bench_bodies(game, 4, 3, 3);
                    let receivers = install_bench_guests(game, 3);
                    equip_parked_guests(game);
                    for id in game
                        .common
                        .entities
                        .mobs
                        .iter()
                        .map(|m| m.core.id)
                        .chain(
                            game.common
                                .entities
                                .armor_stands
                                .iter()
                                .map(|stand| stand.core.id),
                        )
                        .chain(game.common.entities.boats.iter().map(|boat| boat.core.id))
                    {
                        game.common.persist.uuids.insert(id, [0, 0, 0, id as i32]);
                    }
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update_all(|g| {
                            let mode = match g.conn {
                                2 => 1,
                                3 => 3,
                                _ => 0,
                            };
                            g.change_game_mode(mode);
                            g.abilities.update_for_mode(mode);
                        });

                    with_forced_guest_views(true, || game.tick_world(true).unwrap());
                    let residency = (0..3)
                        .map(|i| guest_table_state_at(game, i))
                        .collect::<Vec<_>>();
                    for rx in &receivers {
                        guest_packet_bodies(rx);
                    }
                    let before = GUEST_VIEW_LOANS.get();
                    let counts = with_forced_guest_views(forced, || {
                        refresh_counts(false, || game.tick_world(true).unwrap())
                    });
                    assert_eq!(counts, [1, 0, 2, 0], "interior stand cuts");
                    assert_eq!(
                        GUEST_VIEW_LOANS.get() - before,
                        if forced { 12 } else { 3 },
                        "guest loans during the level tick"
                    );
                    for (i, before) in residency.iter().enumerate() {
                        assert_eq!(
                            guest_table_state_at(game, i),
                            *before,
                            "guest {i} residency"
                        );
                    }
                    let mut admission_order = [0, 1, 2];
                    admission_order.sort_by_key(|&i| residency[i].2);
                    let mut section_order = [0, 1, 2];
                    section_order.sort_by_key(|&i| residency[i].3);
                    let residents = residency
                        .iter()
                        .map(|(location, uuid, _, _)| (location.owner, location.source, *uuid))
                        .collect::<Vec<_>>();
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
                        .map(parked_guest_state)
                        .collect::<Vec<_>>();
                    let outcome = ProjectionOutcome::read(game);
                    let views = with_forced_guest_views(forced, || game.resume_guest_views());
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
                    let table = (residents, admission_order, section_order);
                    let guests = (state, packets, format!("{views:?}"), table);
                    if let Some((projection, (states, streams, views, legacy_table))) = &expected {
                        outcome.assert_same(projection);
                        assert_eq!(
                            &guests.0, states,
                            "guest and motion state after the level tick"
                        );
                        assert_eq!(&guests.2, views, "final guest views");
                        assert_eq!(&guests.3, legacy_table, "guest residency and table order");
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

fn assert_guest_resume_pair(case: &str, expected_loans: usize, edit: impl Fn(&mut ServerGame<'_>)) {
    use crate::game::server_side::lan_mobs::GUEST_VIEW_LOANS;

    let mut expected = None;
    for forced in [true, false] {
        with_parked_level(|game| {
            prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 4));
            let receivers = install_bench_guests(game, 1);
            game.lan_guest_views();
            let before_residency = guest_table_state(game);
            edit(game);
            let edited_member = case.starts_with("member ").then(|| {
                let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                let identity = guest.residency.identity().unwrap();
                let location = guest.residency.location().unwrap();
                let mut table = game.common.resident_entities.table.borrow_mut();
                let admission = table.admission_order()(identity.id.get()).unwrap();
                (identity, location, admission)
            });
            guest_packet_bodies(&receivers[0]);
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
            let views = with_forced_guest_views(forced, || game.resume_guest_views());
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
            let block = game.world.block(2, 99, 70);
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
                "missing vehicle" => {
                    assert_eq!(views[0].1.riding_vehicle, Some(55_001));
                    assert!(views[0].1.vehicle.is_none());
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
                    assert!(
                        packets.iter().any(|bytes| {
                            let mut reader = Reader::new(bytes);
                            let id = reader.varint().unwrap();
                            matches!(
                                Packet::decode(id, reader.rest()).unwrap(),
                                Packet::PlayerRotation(_)
                            )
                        }),
                        "forced rotation reaches the wire"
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
                    guest.motion.as_ref().unwrap().teleported_delta,
                    [false; 3],
                    "the real turn consumes pending teleport axes"
                );
            }
            if matches!(
                case,
                "missing residency" | "released guest" | "respawning guest"
            ) {
                assert!(guest.residency.identity().is_none(), "{case} identity");
                assert!(guest.residency.location().is_none(), "{case} location");
                let mut table = game.common.resident_entities.table.borrow_mut();
                assert!(
                    table.admission_order()(guest.entity_id as u32).is_none(),
                    "{case} resident admission"
                );
            } else if let Some((identity, location, admission)) = edited_member {
                assert_eq!(
                    guest.residency.identity(),
                    Some(identity),
                    "{case} identity"
                );
                assert_eq!(
                    guest.residency.location(),
                    Some(location),
                    "{case} location"
                );
                let mut table = game.common.resident_entities.table.borrow_mut();
                assert_eq!(
                    table.admission_order()(identity.id.get()),
                    Some(admission),
                    "{case} resident admission"
                );
            } else {
                assert_eq!(
                    guest_table_state(game),
                    before_residency,
                    "{case} residency"
                );
            }
            if let "minecraft:entity_interaction_range" | "minecraft:block_interaction_range" = case
            {
                let attrs = &guest.motion.as_ref().unwrap().attributes;
                let handle = attrs.lookup(attrs.key_ref(case)).unwrap();
                assert!(!attrs.instance(&handle).unwrap().is_dirty(), "{case} cache");
                assert_eq!(attrs.cached_value_of(case).unwrap(), 8.0, "{case} reach");
            }
            let hooks = (
                game.common.hook.as_ref().map(|hook| hook.id),
                host.play
                    .get(&1)
                    .and_then(|p| p.hook.as_ref().map(|hook| hook.id)),
            );
            let outcome = (
                format!("{views:?}"),
                parked_guest_state(guest),
                block,
                score,
                packets,
                hooks,
                (
                    host.play.contains_key(&1),
                    game.server.guest_combat.0.contains_key(&1),
                    game.server.menu_publications.contains_key(&1),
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
            type GuestEdit = fn(&mut sunrise_sim::lan::guest::Guest);
            let motion_edits: &[GuestEdit] = &[
                |g| {
                    g.motion.as_mut().unwrap().teleported_delta[0] = true;
                },
                |g| g.motion.as_mut().unwrap().health.indicated_dir = Some(5.0),
                |g| g.motion.as_mut().unwrap().border = None,
                |g| g.motion.as_mut().unwrap().ground.on_ground = !g.on_ground,
                |g| g.motion.as_mut().unwrap().main_hand = Some(Arc::from("minecraft:stick")),
                |g| g.motion.as_mut().unwrap().client_loaded = !g.client_loaded(),
                |g| g.motion.as_mut().unwrap().position.x += 0.25,
                |g| g.motion.as_mut().unwrap().entity_id = 0,
                |g| g.motion.as_mut().unwrap().yaw = g.yaw + 1.0,
                |g| g.motion.as_mut().unwrap().pitch = g.pitch + 1.0,
                |g| g.motion.as_mut().unwrap().sprinting = true,
                |g| g.motion.as_mut().unwrap().spectator = !g.spectator(),
                |g| g.motion.as_mut().unwrap().local_spectator = !g.spectator(),
                |g| g.motion.as_mut().unwrap().may_fly = !g.abilities.may_fly,
                |g| g.motion.as_mut().unwrap().flying = !g.abilities.flying,
                |g| g.motion.as_mut().unwrap().flying_speed = g.abilities.flying_speed * 2.0,
                |g| g.motion.as_mut().unwrap().fall_flying = !g.fall_flying,
                |g| g.motion.as_mut().unwrap().invulnerable = !g.abilities.invulnerable,
                |g| g.motion.as_mut().unwrap().is_passenger = true,
                |g| g.motion.as_mut().unwrap().health.food.food = g.food - 1,
                |g| g.motion.as_mut().unwrap().health.food.saturation = g.saturation + 0.25,
                |g| g.health -= 1.0,
                |g| g.sleeping = g.bed.is_none(),
                |g| g.vehicle_good = Some(g.position),
                |g| g.previous_game_mode = Some(-42),
                |g| g.game_mode = 42,
                |g| g.residency.retire(),
                |g| g.released = true,
                |g| g.respawning = true,
                |g| {
                    g.handover = Some(sunrise_sim::lan::arrivals::Handover {
                        id: 43,
                        since: 0,
                        record: serde_json::Value::Null,
                    })
                },
                |g| g.motion = None,
                |g| g.motion.as_mut().unwrap().teleported = true,
                |g| {
                    g.motion.as_mut().unwrap().events.push(
                        sunrise_sim::motion::MotionEvent::FallDistanceReset(Vec3::ZERO),
                    )
                },
                |g| {
                    g.motion
                        .as_mut()
                        .unwrap()
                        .border
                        .as_mut()
                        .unwrap()
                        .set_center([2.0, 0.0])
                        .unwrap()
                },
                |g| {
                    g.motion
                        .as_mut()
                        .unwrap()
                        .border
                        .as_mut()
                        .unwrap()
                        .set_size(90.0)
                        .unwrap()
                },
                |g| {
                    g.motion
                        .as_mut()
                        .unwrap()
                        .border
                        .as_mut()
                        .unwrap()
                        .set_absolute_max(100)
                        .unwrap()
                },
                |g| {
                    g.motion
                        .as_mut()
                        .unwrap()
                        .border
                        .as_mut()
                        .unwrap()
                        .lerp_size_between(90.0, 100.0, 20)
                        .unwrap()
                },
                |g| {
                    g.collision_exclusions
                        .set(&[[1.0, 99.0, 70.0, 2.0, 100.0, 71.0]])
                        .unwrap()
                },
                |g| {
                    g.motion
                        .as_mut()
                        .unwrap()
                        .collision_exclusions
                        .set(&[[1.0, 99.0, 70.0, 2.0, 100.0, 71.0]])
                        .unwrap()
                },
                |g| {
                    g.respawn_elsewhere =
                        Some(("minecraft:the_nether".into(), [1, 80, 1], 0.0, 0.0, true))
                },
            ];
            let names = [
                "teleported delta",
                "hurt direction",
                "missing border",
                "ground mirror",
                "held mirror",
                "loaded mirror",
                "position mirror",
                "runtime id mirror",
                "yaw mirror",
                "pitch mirror",
                "sprinting mirror",
                "spectator mirror",
                "local spectator mirror",
                "may fly mirror",
                "flying mirror",
                "flying speed mirror",
                "gliding mirror",
                "invulnerability mirror",
                "passenger mirror",
                "food mirror",
                "saturation mirror",
                "health mirror",
                "sleep mirror",
                "vehicle good",
                "invalid previous mode",
                "invalid current mode",
                "missing residency",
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
            for (case, edit) in names.into_iter().zip(motion_edits) {
                assert_guest_resume_pair(case, 1, |game| {
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, edit);
                });
            }
            type GameEdit = fn(&mut ServerGame<'_>);
            let edits: &[(&str, GameEdit)] = &[
                (
                    "rotation",
                    crate::game::server_side::lan_mobs::set_pending_guest_view_rotation,
                ),
                ("menu publication", |g| {
                    g.server.menu_publications.insert(1, Default::default());
                }),
                ("craft item", |g| {
                    g.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .play
                        .get_mut(&1)
                        .unwrap()
                        .craft_grid[0] = Some(ItemStack::new("minecraft:stick", 1));
                }),
                ("teleport note", |g| {
                    g.server.teleport_notes.push(
                        crate::game::server_side::server_travel::TeleportNote {
                            conn: 1,
                            uuid: 123,
                            name: String::from("guest1"),
                            from: [0.0; 3],
                            to: [1.0; 3],
                            dimension: g.dim.id().to_owned(),
                        },
                    );
                }),
                ("stat objective", |g| {
                    assert!(g.as_console(|g| g.run_command(
                        "scoreboard objectives add jumps minecraft.custom:minecraft.jump"
                    )));
                    g.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .play
                        .get_mut(&1)
                        .unwrap()
                        .stats
                        .events
                        .push((
                            "minecraft:custom".into(),
                            "minecraft:jump".into(),
                            sunrise_gameplay_common::stats::StatScoreOp::Add(1),
                        ));
                }),
                ("landing contact", |g| {
                    let at = sunrise_core::position::BlockPos::new(2, 99, 70);
                    sunrise_sim::block_contact::landed(
                        g.world.block(at.x, at.y, at.z),
                        at,
                        vec![sunrise_world::level::LandingWrite::DestroyBlock { drop: false }],
                    );
                }),
                ("missing play", |g| {
                    g.server.lan.as_mut().unwrap().play.remove(&1);
                }),
                ("missing combat", |g| {
                    g.server.guest_combat.0.remove(&1);
                }),
                ("invalid craft size", |g| {
                    g.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .play
                        .get_mut(&1)
                        .unwrap()
                        .craft_grid
                        .pop();
                }),
                ("open ender chest", |g| {
                    g.server.ender_open = Some((2, 99, 70));
                }),
                ("moving level border", |g| {
                    let size = g.common.border.size();
                    g.common.border.lerp_between(size, size * 0.5, 20).unwrap();
                    assert_eq!(g.common.border.size(), size);
                }),
                ("queued ender menu", |g| {
                    let uuid = g.server.lan.as_ref().unwrap().hub.guests[0].uuid;
                    let host: &dyn mod_api::Host = g;
                    let player = host.player(uuid).unwrap();
                    g.server.lan_guest_swaps.push(1);
                    let opened = g.player_open_ender_chest(
                        player,
                        sunrise_game_data::text::Text::literal("guest ender chest"),
                    );
                    assert_eq!(g.server.lan_guest_swaps.pop(), Some(1));
                    assert!(opened.unwrap());
                    assert!(g.server.lan.as_ref().unwrap().hub.guests[0].menu.is_none());
                }),
                ("empty advancement tree", |g| {
                    g.common.adv.remote_tree = None;
                    g.common.adv.tree = Arc::default();
                }),
            ];
            for (case, edit) in edits {
                assert_guest_resume_pair(case, 1, edit);
            }
            use sunrise_sim::join_seq::residency::{Kind, Owner, Source};
            for (case, runtime_id, source, kind, dimension) in [
                (
                    "member id",
                    10_002,
                    Source::Guest(1),
                    Kind::Player,
                    Dim::Overworld,
                ),
                (
                    "member source",
                    10_001,
                    Source::Guest(2),
                    Kind::Player,
                    Dim::Overworld,
                ),
                (
                    "member kind",
                    10_001,
                    Source::Guest(1),
                    Kind::Other,
                    Dim::Overworld,
                ),
                (
                    "member dimension",
                    10_001,
                    Source::Guest(1),
                    Kind::Player,
                    Dim::Nether,
                ),
            ] {
                assert_guest_resume_pair(case, 1, |game| {
                    let journal = game.common.resident_entities.table.borrow().producer();
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        let owner = Owner {
                            kind,
                            dimension: dimension.key(),
                        };
                        let uuid = g.residency.identity().unwrap().details.known_uuid;
                        assert!(g.residency.bind(&journal, owner, runtime_id, source, uuid));
                    });
                });
            }
            for (case, outer) in [("guest fishing hook", false), ("outer fishing hook", true)] {
                assert_guest_resume_pair(case, 1, |game| {
                    game.as_guest(1, |game| {
                        assert!(game.use_fishing_rod(&ItemStack::new("minecraft:fishing_rod", 1)));
                    })
                    .unwrap();
                    let play = game.server.lan.as_mut().unwrap().play.get_mut(&1).unwrap();
                    assert!(play.hook.is_some());
                    if outer {
                        std::mem::swap(&mut game.common.hook, &mut play.hook);
                    }
                });
            }
            for attribute in [
                "minecraft:entity_interaction_range",
                "minecraft:block_interaction_range",
            ] {
                assert_guest_resume_pair(attribute, 1, |game| {
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        let attributes = &mut g.motion.as_mut().unwrap().attributes;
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
                });
            }
            assert_guest_resume_pair("interrupted turns", 1, |game| {
                game.server.interrupted_turns.push(1)
            });
            assert_guest_resume_pair("local player residency", 1, |game| {
                game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 100.0, 5.5)));
                bind_local_player(game, 99, 99);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn parked_guest_view_fields_match_full_turns() {
    run_with_game_stack(|| {
        mod_platform::testing::with_mods(Arc::from([]), || {
            type GameEdit = fn(&mut ServerGame<'_>);
            let edits: &[(&str, GameEdit)] = &[
                ("off hand", |game| {
                    game.common.hand = sunrise_sim::first_person_sim::Hand::Off;
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        g.offhand = Some(ItemStack::new("minecraft:shield", 1));
                    });
                }),
                ("zero selected count", |game| {
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        g.selected = 5;
                        let mut stack = ItemStack::new("minecraft:stick", 1);
                        stack.count = 0;
                        g.inventory[5] = Some(stack);
                    });
                }),
                ("expired attacker", |game| {
                    game.server.guest_combat.0.get_mut(&1).unwrap().last_hurt_by = Some((
                        (1234, sunrise_game_data::text::Text::literal("zombie")),
                        game.world.game_time - 101,
                    ));
                }),
                ("zero health", |game| {
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        g.health = 0.0;
                        let p = g.motion.as_mut().unwrap();
                        p.set_health(0.0, false).unwrap();
                        p.events.clear();
                    });
                }),
                ("permanent immunity", |game| {
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        g.motion.as_mut().unwrap().health.permanently_invulnerable = true;
                    });
                }),
                ("ability immunity", |game| {
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        g.abilities.invulnerable = true;
                        g.motion.as_mut().unwrap().invulnerable = true;
                    });
                }),
                ("missing vehicle", |game| {
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        g.vehicle = Some(55_001);
                        g.motion.as_mut().unwrap().is_passenger = true;
                    });
                }),
            ];
            for (case, kind) in [
                ("nautilus", "minecraft:nautilus"),
                ("zombie nautilus", "minecraft:zombie_nautilus"),
                ("ordinary mob vehicle", "minecraft:pig"),
            ] {
                assert_guest_resume_pair(case, 0, |game| {
                    let vehicle = id(summon(game, kind, 2.5, 70.5, QUIET_MOB));
                    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                        g.vehicle = Some(vehicle);
                        g.motion.as_mut().unwrap().is_passenger = true;
                    });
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
                with_parked_level(|game| {
                    prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 4));
                    let receivers = install_bench_guests(game, 7);
                    let guests = &mut game.server.lan.as_mut().unwrap().hub.guests;
                    guests.update(2, |g| g.dimension = "minecraft:the_nether".to_owned());
                    guests.update(3, |g| g.kind = GuestKind::Fake);
                    guests.update(4, |g| g.loaded = false);
                    guests.update(5, |g| g.dead = true);
                    guests.update(6, |g| g.placed = false);
                    assert_eq!(
                        game.lan_guest_views()
                            .iter()
                            .map(|view| view.0)
                            .collect::<Vec<_>>(),
                        [1, 2]
                    );
                    game.common.resident_entities.table.borrow_mut().drain();
                    let before = GUEST_VIEW_LOANS.get();
                    assert_eq!(game.resume_guest_views().len(), 2);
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
                            dimension: game.dim.id().to_owned(),
                        },
                    );

                    let views = with_forced_guest_views(forced, || game.resume_guest_views());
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
                        .map(parked_guest_state)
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

    with_schedule(|game, _| {
        let old_at = [2.5, 100.0, 2.5];
        game.add_primed_tnt(BlockPos::new(2, 100, 2), 0.0, 80, None, None);
        let old = game.entities.tnts[0].core.id;
        let old_uuid = [31, 32, 33, 34];
        game.common.persist.uuids.insert(old, old_uuid);
        let sand = game
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        let fall_at = [5.5, 100.0, 2.5];
        let falling = game
            .spawn_falling_block_entity(
                sand,
                Vec3::new(fall_at[0], fall_at[1], fall_at[2]),
                Vec3::ZERO,
                true,
                Default::default(),
            )
            .unwrap();

        game.tick_world(false).unwrap();
        assert_eq!(game.entities.tnts[0].fuse, 80);
        assert_eq!(game.entities.falling[0].age, 0);
        assert!(game.common.persist.uuids.get(&falling).is_none());

        let rx = crate::game::server_side::lan::world_spawn_sync_tests::host_for(game);
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.dimension = Dim::Overworld.id().into();
            g.position = old_at;
            g.center = Some((0, 0));
            g.sent_chunks.insert((0, 0));
        });
        let late_at = [8.5, 100.0, 2.5];
        let late = id(summon(
            game,
            "minecraft:tnt",
            late_at[0],
            late_at[2],
            "{fuse:80s,UUID:[I;51,52,53,54]}",
        ));

        const FALLING_UUID: [i32; 4] = [-67292236, -1226554377, -1557423164, 1502284904];
        sunrise_sim::save::with_test_uuid_counter(0x5EED_5EED_5EED_5EED, || {
            game.tick_world(true).unwrap();
            assert_eq!(
                sunrise_sim::save::random_uuid(),
                [657098037, 723603407, -1403446301, -1901273111]
            );
        });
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

        assert_eq!(
            pairs.iter().map(|a| a.id as u32).collect::<Vec<_>>(),
            [old, late, falling]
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
        assert_eq!(game.common.persist.uuids.get(&falling), Some(&FALLING_UUID));
        assert_eq!(find(late).uuid, ints_uuid([51, 52, 53, 54]));
        assert_eq!(find(falling).data, sand.0 as i32);
        let old_moved = [2.5, 100.0 + (f64::from(0.2f32) - 0.04), 2.48];
        assert_eq!(game.entities.tnts[0].core.position.components(), old_moved);
        assert_eq!(find(old).position, old_moved);
        assert_eq!(
            game.entities.falling[0].core.position.components(),
            [5.5, 99.96, 2.5]
        );
        assert_eq!(find(falling).position, [5.5, 99.96, 2.5]);
        assert_eq!(find(late).position, late_at);
        assert_ne!(game.entities.tnts[1].core.position.components(), late_at);
        assert_eq!(game.entities.tnts[0].fuse, 79);
        assert_eq!(game.entities.tnts[1].fuse, 79);
        assert_eq!(game.entities.falling[0].age, 1);
    });
}
