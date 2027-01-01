//! Witness-driven parity tests for projectiles hitting non-mob pickable entities (#119).
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use sunrise_core::geometry::Vec3;
use sunrise_core::random::RandomSource;
use sunrise_sim::lan::playerdata::ints_uuid;
use sunrise_sim::mobs::{Who, leash::Holder};
use sunrise_sim::store::{key::EntityKey, owner::EntityOwner};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn newest_id(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    keys: impl Iterator<Item = EntityKey>,
) -> u32 {
    keys.map(|key| lp.common.lv.store.base(key).unwrap().id.get())
        .max()
        .unwrap()
}

fn body_by_id<'a, T>(
    lp: &'a sunrise_gameplay::game::server_side::ServerTurn,
    column: &'a sunrise_sim::store::column::SlotColumn<T>,
    id: u32,
) -> Option<(&'a T, &'a sunrise_sim::store::base::EntityBase)> {
    let key = entity_key(lp, id)?;
    Some((column.get(key)?, lp.common.lv.store.base(key)?))
}

#[derive(Deserialize)]
pub(crate) struct Witness {
    pub(in crate::game) game_version: String,
    pub(in crate::game) projectile_seed: i64,
    pub(in crate::game) level_seed: i64,
    pub(in crate::game) cases: Vec<Case>,
}

#[derive(Deserialize)]
pub(crate) struct Case {
    pub(in crate::game) projectile: String,
    pub(in crate::game) target: String,
    pub(in crate::game) spawn_y: f64,
    pub(in crate::game) target_initial_box: [f64; 6],
    pub(in crate::game) hit_tick: Option<usize>,
    pub(in crate::game) ticks: Vec<TickSnap>,
}

#[derive(Deserialize)]
pub(in crate::game) struct TickSnap {
    pub(in crate::game) tick: usize,
    pub(in crate::game) projectile: ProjSnap,
    pub(in crate::game) target: TargetSnap,
    pub(in crate::game) game_events: Vec<GameEventSnap>,
    pub(in crate::game) drops: Vec<DropSnap>,
}

#[derive(Deserialize)]
pub(in crate::game) struct ProjSnap {
    pub(in crate::game) alive: bool,
    pub(in crate::game) pos_bits: [String; 3],
    pub(in crate::game) vel_bits: [String; 3],
    pub(in crate::game) in_ground: Option<bool>,
    pub(in crate::game) dealt_damage: Option<bool>,
}

#[derive(Deserialize)]
pub(in crate::game) struct TargetSnap {
    pub(in crate::game) alive: bool,
    pub(in crate::game) fire_ticks: i32,
    pub(in crate::game) item: Option<String>,
    pub(in crate::game) block_at_floor: Option<String>,
    pub(in crate::game) pig_leashed: Option<bool>,
}

#[derive(Deserialize)]
pub(in crate::game) struct GameEventSnap {
    pub(in crate::game) id: String,
    pub(in crate::game) pos_bits: [String; 3],
    pub(in crate::game) source: Option<String>,
}

#[derive(Deserialize)]
pub(in crate::game) struct DropSnap {
    pub(in crate::game) item: String,
    pub(in crate::game) count: u32,
}

pub(crate) fn load_witness() -> Witness {
    let dir = std::env::var_os("SUNRISE_PROJECTILE_WITNESS_DIR").unwrap_or_else(|| {
        panic!(
            "SUNRISE_PROJECTILE_WITNESS_DIR is unset; run tools/test_projectile_targets_parity.py"
        )
    });
    let path = PathBuf::from(dir).join("witness.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "failed to read witness {} (record via tools/test_projectile_targets_parity.py): {e}",
            path.display()
        )
    });
    let witness: Witness = serde_json::from_str(&raw).expect("valid 26.3 witness JSON");
    assert_eq!(witness.game_version, "26.3");
    witness
}

pub(crate) fn bits(v: f64) -> String {
    format!("{:016x}", v.to_bits())
}

pub(crate) fn vec_bits(v: Vec3) -> [String; 3] {
    [bits(v.x), bits(v.y), bits(v.z)]
}

pub(crate) fn setup_game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    {
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            lp.common.load_ticking_neighbourhood(0, 0);
            assert!(game.run_command(lp, "forceload add 0 0"));
            assert!(game.run_command(lp, "difficulty normal"));
            // The Java oracle has a live player as the owner of its creative arrows and fireballs.
            let mut player =
                sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 12.5));
            player.client_loaded = true;
            game.hold_console_body(lp, Box::new(player));
            sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(game, lp, 1, 1);
            for command in [
                "gamerule spawn_mobs false",
                "gamerule advance_time false",
                "gamerule advance_weather false",
                "gamerule mob_griefing true",
                "gamerule entity_drops true",
                "gamerule random_tick_speed 0",
            ] {
                let _ = game.run_command(lp, command);
            }
        });
    }
    fixture
}

#[allow(unused_imports)]
pub(crate) use sunrise_gameplay::game::server_side::creatures_server::projectile_targets_tests::clear_entities;

pub(crate) fn reset_arena(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    target: &str,
) {
    clear_entities(game, lp);
    let _ = game.run_command(lp, "fill 0 63 0 9 63 9 minecraft:stone");
    let _ = game.run_command(lp, "fill 0 64 0 9 70 9 minecraft:air");
    let _ = game.run_command(lp, "fill 7 64 2 7 67 6 minecraft:stone");
    let wall = target == "painting"
        || target.starts_with("item_frame")
        || target.starts_with("glow_item_frame");
    if wall {
        let _ = game.run_command(lp, "fill 4 64 2 4 66 6 minecraft:stone");
    }
    if target.starts_with("leash_knot") {
        let _ = game.run_command(lp, "setblock 3 64 4 minecraft:oak_fence");
    }
    game.set_mode(lp, sunrise_command::args::GameMode::Spectator);
    if let Some(p) = lp.common.pl.player.as_mut() {
        p.position = Vec3::new(0.5, 64.0, 12.5);
        p.velocity = Vec3::ZERO;
    }
    game.tick_server(lp, false).unwrap();
}

pub(crate) use sunrise_gameplay::game::server_side::creatures_server::projectile_targets_tests::TrackedTarget;

#[derive(Clone, Copy)]
pub(crate) enum TrackedProj {
    Projectile(u32),
    Trident(u32),
}

#[allow(unused_imports)]
pub(crate) use sunrise_gameplay::game::server_side::creatures_server::projectile_targets_tests::summon_target;

#[allow(unused_imports)]
pub(crate) use sunrise_gameplay::game::server_side::creatures_server::projectile_targets_tests::target_bounds;

pub(crate) fn summon_projectile(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    proj: &str,
    y0: f64,
    proj_seed: i64,
) -> (TrackedProj, Option<u32>) {
    if proj == "arrow_skeleton" {
        assert!(game.run_command(
            lp,
            "summon minecraft:skeleton 0.5 64.0 2.5 {NoAI:1b,Silent:1b}"
        ));
        let skel_id = newest_id(lp, lp.common.lv.bodies.mobs.iter().map(|(key, _)| key));
        let skel_uuid = Some(game.mob_uuid(lp, skel_id));
        let cmd =
            format!("summon minecraft:arrow 1.5 {y0} 4.5 {{pickup:1b,Motion:[1.0d,0.0d,0.0d]}}");
        assert!(game.run_command(lp, &cmd), "{cmd}");
        let id = newest_id(
            lp,
            lp.common.lv.bodies.projectiles.iter().map(|(key, _)| key),
        );
        let key = entity_key(lp, id).unwrap();
        lp.common
            .lv
            .store
            .random_mut(key)
            .unwrap()
            .set_seed(proj_seed);
        let p = lp.common.lv.bodies.projectiles.get_mut(key).unwrap();
        p.owner = Some(Who::Mob(skel_id));
        p.owner_ref = skel_uuid.map(|uuid| EntityOwner::new(ints_uuid(uuid)));
        p.left_owner = true;
        return (TrackedProj::Projectile(id), Some(skel_id));
    }
    let owned = proj.ends_with("_owned") || proj.ends_with("_creative");
    if proj.ends_with("_creative") {
        game.set_mode(lp, sunrise_command::args::GameMode::Creative);
    } else if proj.ends_with("_owned") {
        game.set_mode(lp, sunrise_command::args::GameMode::Survival);
    }
    let base = proj
        .trim_end_matches("_creative")
        .trim_end_matches("_owned");
    let cmd = match base {
        "arrow" => {
            format!("summon minecraft:arrow 1.5 {y0} 4.5 {{pickup:1b,Motion:[1.0d,0.0d,0.0d]}}")
        }
        "spectral_arrow" => format!(
            "summon minecraft:spectral_arrow 1.5 {y0} 4.5 {{pickup:1b,Motion:[1.0d,0.0d,0.0d]}}"
        ),
        "trident" => format!(
            r#"summon minecraft:trident 1.5 {y0} 4.5 {{pickup:1b,Motion:[1.0d,0.0d,0.0d],item:{{id:"minecraft:trident",count:1}}}}"#
        ),
        "snowball" => format!("summon minecraft:snowball 1.5 {y0} 4.5 {{Motion:[1.0d,0.0d,0.0d]}}"),
        "egg" => format!("summon minecraft:egg 1.5 {y0} 4.5 {{Motion:[1.0d,0.0d,0.0d]}}"),
        "ender_pearl" => {
            format!("summon minecraft:ender_pearl 1.5 {y0} 4.5 {{Motion:[1.0d,0.0d,0.0d]}}")
        }
        "wind_charge" => format!(
            "summon minecraft:wind_charge 1.5 {y0} 4.5 {{acceleration_power:0.0d,Motion:[1.0d,0.0d,0.0d]}}"
        ),
        "small_fireball" => format!(
            "summon minecraft:small_fireball 1.5 {y0} 4.5 {{acceleration_power:0.1d,Motion:[1.0d,0.0d,0.0d]}}"
        ),
        "fireball" => format!(
            "summon minecraft:fireball 1.5 {y0} 4.5 {{ExplosionPower:1b,acceleration_power:0.1d,Motion:[1.0d,0.0d,0.0d]}}"
        ),
        other => panic!("unexpected witness projectile {other}"),
    };
    assert!(game.run_command(lp, &cmd), "{cmd}");
    if base == "trident" {
        let id = newest_id(lp, lp.common.lv.bodies.tridents.iter().map(|(key, _)| key));
        let key = entity_key(lp, id).unwrap();
        let owner_uuid = game.level.player_uuid;
        lp.common
            .lv
            .store
            .random_mut(key)
            .unwrap()
            .set_seed(proj_seed);
        let t = lp.common.lv.bodies.tridents.get_mut(key).unwrap();
        if owned {
            t.owner_ref = owner_uuid.map(|uuid| EntityOwner::new(ints_uuid(uuid)));
        }
        (TrackedProj::Trident(id), None)
    } else {
        let id = newest_id(
            lp,
            lp.common.lv.bodies.projectiles.iter().map(|(key, _)| key),
        );
        let key = entity_key(lp, id).unwrap();
        let owner_uuid = game.level.player_uuid;
        lp.common
            .lv
            .store
            .random_mut(key)
            .unwrap()
            .set_seed(proj_seed);
        let p = lp.common.lv.bodies.projectiles.get_mut(key).unwrap();
        if owned {
            p.owner = Some(Who::Player);
            p.owner_ref = owner_uuid.map(|uuid| EntityOwner::new(ints_uuid(uuid)));
        }
        (TrackedProj::Projectile(id), None)
    }
}

#[allow(unused_imports)]
pub(crate) use sunrise_gameplay::game::server_side::creatures_server::projectile_targets_tests::target_alive;

pub(crate) fn check_case(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    case: &Case,
    proj_seed: i64,
    level_seed: i64,
) -> Vec<String> {
    let label = format!("{} x {}", case.target, case.projectile);
    let mut errors = Vec::new();
    reset_arena(game, lp, &case.target);
    lp.common.lv.world.random.get_mut().set_seed(level_seed);

    let tracked_target = summon_target(game, lp, &case.target);
    let box_now = target_bounds(game, lp, tracked_target);
    let actual_box = [
        box_now.min_position().x,
        box_now.min_position().y,
        box_now.min_position().z,
        box_now.max_position().x,
        box_now.max_position().y,
        box_now.max_position().z,
    ];
    for k in 0..6 {
        if actual_box[k].to_bits() != case.target_initial_box[k].to_bits() {
            errors.push(format!(
                "{label}: initial box[{k}] expected {} ({:016x}) got {} ({:016x})",
                case.target_initial_box[k],
                case.target_initial_box[k].to_bits(),
                actual_box[k],
                actual_box[k].to_bits(),
            ));
        }
    }

    let (tracked_proj, skel_id) =
        summon_projectile(game, lp, &case.projectile, case.spawn_y, proj_seed);
    lp.common.lv.world.random.get_mut().set_seed(level_seed);
    let mut seen_drops: std::collections::HashSet<u32> = lp
        .common
        .lv
        .bodies
        .items
        .iter()
        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
        .collect();
    let mut expected_drops: BTreeMap<String, u32> = BTreeMap::new();
    let mut actual_drops: BTreeMap<String, u32> = BTreeMap::new();

    for expected in &case.ticks[1..] {
        sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
            .with(|e| *e.borrow_mut() = Some(Vec::new()));
        game.tick_server(lp, false).unwrap();
        let posted = sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
            .with(|e| e.borrow_mut().take().unwrap_or_default());

        // Record new non-terrain item drops surviving the tick.
        for (key, d) in lp.common.lv.bodies.items.iter() {
            if seen_drops.insert(lp.common.lv.store.base(key).unwrap().id.get()) {
                let item = d.stack.item.to_string();
                if item != "minecraft:oak_fence" && item != "minecraft:cobblestone" {
                    *actual_drops.entry(item).or_default() += d.stack.count;
                }
            }
        }
        for d in &expected.drops {
            if d.item != "minecraft:oak_fence" && d.item != "minecraft:cobblestone" {
                *expected_drops.entry(d.item.clone()).or_default() += d.count;
            }
        }

        // Check projectile alive and bit-exact kinematics while alive.
        match tracked_proj {
            TrackedProj::Projectile(id) => {
                let live = body_by_id(lp, &lp.common.lv.bodies.projectiles, id);
                let alive = live.is_some();
                if alive != expected.projectile.alive {
                    errors.push(format!(
                        "{label} t={}: projectile alive expected {} got {alive}",
                        expected.tick, expected.projectile.alive
                    ));
                }
                if let Some((p, base)) = live {
                    let pos_b = vec_bits(base.position());
                    let vel_b = vec_bits(base.velocity);
                    if pos_b != expected.projectile.pos_bits {
                        errors.push(format!(
                            "{label} t={}: proj pos expected {:?} got {:?} ({:?})",
                            expected.tick,
                            expected.projectile.pos_bits,
                            pos_b,
                            base.position()
                        ));
                    }
                    if vel_b != expected.projectile.vel_bits {
                        errors.push(format!(
                            "{label} t={}: proj vel expected {:?} got {:?} ({:?})",
                            expected.tick, expected.projectile.vel_bits, vel_b, base.velocity
                        ));
                    }
                    if let Some(exp_ig) = expected.projectile.in_ground {
                        let ig = p.arrow.as_ref().is_some_and(|a| a.in_ground);
                        if ig != exp_ig {
                            errors.push(format!(
                                "{label} t={}: arrow in_ground expected {exp_ig} got {ig}",
                                expected.tick
                            ));
                        }
                    }
                }
            }
            TrackedProj::Trident(id) => {
                let live = body_by_id(lp, &lp.common.lv.bodies.tridents, id);
                let alive = live.is_some();
                if alive != expected.projectile.alive {
                    errors.push(format!(
                        "{label} t={}: trident alive expected {} got {alive}",
                        expected.tick, expected.projectile.alive
                    ));
                }
                if let Some((t, base)) = live {
                    let pos_b = vec_bits(base.position());
                    let vel_b = vec_bits(base.velocity);
                    if pos_b != expected.projectile.pos_bits {
                        errors.push(format!(
                            "{label} t={}: trident pos expected {:?} got {:?} ({:?})",
                            expected.tick,
                            expected.projectile.pos_bits,
                            pos_b,
                            base.position()
                        ));
                    }
                    if vel_b != expected.projectile.vel_bits {
                        errors.push(format!(
                            "{label} t={}: trident vel expected {:?} got {:?} ({:?})",
                            expected.tick, expected.projectile.vel_bits, vel_b, base.velocity
                        ));
                    }
                    if let Some(exp_ig) = expected.projectile.in_ground
                        && t.in_ground != exp_ig
                    {
                        errors.push(format!(
                            "{label} t={}: trident in_ground expected {exp_ig} got {}",
                            expected.tick, t.in_ground
                        ));
                    }
                    if let Some(exp_dd) = expected.projectile.dealt_damage
                        && t.dealt_damage != exp_dd
                    {
                        errors.push(format!(
                            "{label} t={}: trident dealt_damage expected {exp_dd} got {}",
                            expected.tick, t.dealt_damage
                        ));
                    }
                }
            }
        }

        // Check target liveness and target-specific state.
        let t_alive = target_alive(game, lp, tracked_target);
        if t_alive != expected.target.alive {
            errors.push(format!(
                "{label} t={}: target alive expected {} got {t_alive}",
                expected.tick, expected.target.alive
            ));
        }
        match tracked_target {
            TrackedTarget::Stand(id) => {
                if let Some((_, base)) = body_by_id(lp, &lp.common.lv.bodies.armor_stands, id)
                    && base.fire_ticks != expected.target.fire_ticks
                {
                    errors.push(format!(
                        "{label} t={}: stand fire_ticks expected {} got {}",
                        expected.tick, expected.target.fire_ticks, base.fire_ticks
                    ));
                }
            }
            TrackedTarget::Frame(id) => {
                if let Some((f, _)) = body_by_id(lp, &lp.common.lv.bodies.item_frames, id) {
                    let item = f.item.as_ref().map(|s| s.item.to_string());
                    if item != expected.target.item {
                        errors.push(format!(
                            "{label} t={}: frame item expected {:?} got {:?}",
                            expected.tick, expected.target.item, item
                        ));
                    }
                }
            }
            TrackedTarget::Falling(_) => {
                if expected.target.block_at_floor.as_deref() == Some("minecraft:sand") {
                    let block = &*game
                        .res
                        .facts()
                        .get(lp.common.lv.world.block(3, 64, 4))
                        .name;
                    if block != "minecraft:sand" {
                        errors.push(format!(
                            "{label} t={}: floor block expected minecraft:sand got {block}",
                            expected.tick
                        ));
                    }
                }
            }
            TrackedTarget::NaturalKnot { pig_id, .. } => {
                if expected.tick == case.ticks.len() - 1
                    && let Some(exp_leashed) = expected.target.pig_leashed
                {
                    let leashed = body_by_id(lp, &lp.common.lv.bodies.mobs, pig_id)
                        .is_some_and(|(m, _)| matches!(m.extra.leash, Some(Holder::Knot(_))));
                    if leashed != exp_leashed {
                        errors.push(format!(
                            "{label} t={}: pig leashed expected {exp_leashed} got {leashed}",
                            expected.tick
                        ));
                    }
                }
            }
            _ => {}
        }

        // Check exact projectile_land positions on every tick (both directions).
        let exp_lands: Vec<&[String; 3]> = expected
            .game_events
            .iter()
            .filter(|g| g.id == "minecraft:projectile_land")
            .map(|g| &g.pos_bits)
            .collect();
        let act_lands: Vec<[String; 3]> = posted
            .iter()
            .filter(|(id, _, _)| *id == "minecraft:projectile_land")
            .map(|(_, at, _)| [bits(at[0]), bits(at[1]), bits(at[2])])
            .collect();
        if act_lands.len() != exp_lands.len()
            || act_lands.iter().zip(&exp_lands).any(|(a, e)| a != *e)
        {
            errors.push(format!(
                "{label} t={}: projectile_land pos_bits expected {exp_lands:?} got {act_lands:?}",
                expected.tick
            ));
        }

        // Check key game events on hit tick (projectile_land, entity_die, block_change + source).
        if case.hit_tick == Some(expected.tick) {
            let important = |id: &str| {
                matches!(
                    id,
                    "minecraft:entity_die" | "minecraft:block_change" | "minecraft:projectile_land"
                )
            };
            let exp_ev: Vec<&GameEventSnap> = expected
                .game_events
                .iter()
                .filter(|g| important(g.id.as_str()))
                .collect();
            let act_ev: Vec<(&str, Option<Who>)> = posted
                .iter()
                .filter(|(id, _, _)| important(id))
                .map(|(id, _, who)| (*id, *who))
                .collect();
            let exp_ids: Vec<&str> = exp_ev.iter().map(|g| g.id.as_str()).collect();
            let act_ids: Vec<&str> = act_ev.iter().map(|(id, _)| *id).collect();
            if act_ids != exp_ids {
                errors.push(format!(
                    "{label} t={}: game_events expected {exp_ids:?} got {act_ids:?}",
                    expected.tick
                ));
            } else {
                for (exp_g, (_, act_who)) in exp_ev.iter().zip(&act_ev) {
                    if exp_g.id == "minecraft:block_change" {
                        let expected_who = match exp_g.source.as_deref() {
                            Some("minecraft:skeleton") => skel_id.map(Who::Mob),
                            Some("player") => Some(Who::Player),
                            _ => None,
                        };
                        if let Some(want) = expected_who
                            && *act_who != Some(want)
                        {
                            errors.push(format!(
                                "{label} t={}: block_change source expected {want:?} got {act_who:?}",
                                expected.tick
                            ));
                        }
                    }
                }
            }
        }
        if !errors.is_empty() {
            break;
        }
    }

    if errors.is_empty() && actual_drops != expected_drops {
        errors.push(format!(
            "{label}: drops expected {expected_drops:?} got {actual_drops:?}"
        ));
    }
    errors
}

pub(crate) fn run_family(filter: impl Fn(&str) -> bool) {
    let witness = load_witness();
    let mut resources = None;
    let mut fixture = setup_game(&mut resources);
    let game = fixture.game_mut();
    let mut failures = Vec::new();
    let mut ran = 0usize;
    game.with_turn(|game, lp| {
        for case in witness.cases.iter().filter(|c| filter(&c.target)) {
            ran += 1;
            failures.extend(check_case(
                game,
                lp,
                case,
                witness.projectile_seed,
                witness.level_seed,
            ));
        }
    });
    assert!(ran > 0, "no witness cases matched filter");
    assert!(
        failures.is_empty(),
        "{} / {ran} witness cases failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
#[ignore = "run by tools/test_projectile_targets_parity.py"]
fn witness_armor_stand_targets() {
    run_witness_armor_stand_targets();
}

pub(crate) fn run_witness_armor_stand_targets() {
    run_family(|t| t.starts_with("armor_stand"));
}

#[test]
#[ignore = "run by tools/test_projectile_targets_parity.py"]
fn witness_painting_and_cushion_targets() {
    run_witness_painting_and_cushion_targets();
}

pub(crate) fn run_witness_painting_and_cushion_targets() {
    run_family(|t| t == "painting" || t == "cushion");
}

#[test]
#[ignore = "run by tools/test_projectile_targets_parity.py"]
fn witness_item_frame_targets() {
    run_witness_item_frame_targets();
}

pub(crate) fn run_witness_item_frame_targets() {
    run_family(|t| t.starts_with("item_frame") || t.starts_with("glow_item_frame"));
}

#[test]
#[ignore = "run by tools/test_projectile_targets_parity.py"]
fn witness_leash_knot_targets() {
    run_witness_leash_knot_targets();
}

pub(crate) fn run_witness_leash_knot_targets() {
    run_family(|t| t.starts_with("leash_knot"));
}

#[test]
#[ignore = "run by tools/test_projectile_targets_parity.py"]
fn witness_falling_block_targets() {
    run_witness_falling_block_targets();
}

pub(crate) fn run_witness_falling_block_targets() {
    run_family(|t| t == "falling_block");
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
