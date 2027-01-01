use crate::game::creatures::projectiles_120_124_tests::PLAIN_FIREWORK_ITEM;
use crate::game::creatures::projectiles_120_124_tests::STAR_FIREWORK_ITEM;
use crate::game::creatures::projectiles_120_124_tests::Target124;
use crate::game::creatures::projectiles_120_124_tests::clear_arena;
use crate::game::creatures::projectiles_120_124_tests::land_positions_match;
use crate::game::creatures::projectiles_120_124_tests::load_witness;
use crate::game::creatures::projectiles_120_124_tests::setup_game;
use crate::game::creatures::projectiles_120_124_tests::vec_bits;
use crate::game::creatures::projectiles_120_124_tests::*;
use std::collections::BTreeMap;
use sunrise_core::random::RandomSource;

pub(crate) fn alive_124(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    t: Target124,
) -> bool {
    match t {
        Target124::Boat(id) => live(lp, &lp.common.lv.bodies.boats, id).is_some(),
        Target124::Cart(id) => live(lp, &lp.common.lv.bodies.carts, id).is_some(),
        Target124::Frame(id) => live(lp, &lp.common.lv.bodies.item_frames, id).is_some(),
        Target124::Painting(id) => live(lp, &lp.common.lv.bodies.paintings, id).is_some(),
        Target124::Falling(id) => live(lp, &lp.common.lv.bodies.falling, id).is_some(),
        Target124::Knot(id) => {
            live(lp, &lp.common.lv.bodies.knots, id).is_some()
                || live(lp, &lp.common.lv.bodies.others, id).is_some()
        }
        Target124::Cushion(id) => live(lp, &lp.common.lv.bodies.cushions, id).is_some(),
        Target124::Crystal(id) => live(lp, &lp.common.lv.bodies.crystals, id).is_some(),
        Target124::Tnt(id) => live(lp, &lp.common.lv.bodies.tnts, id).is_some(),
        Target124::Stand(id) => live(lp, &lp.common.lv.bodies.armor_stands, id).is_some(),
    }
}

pub(crate) fn run_witness_firework_rocket_targets_124() {
    let witness = load_witness();
    let mut resources = None;
    let mut fixture = setup_game(&mut resources);
    let game = fixture.game_mut();
    let mut failures = Vec::new();

    game.with_turn(|game, lp| {for case in &witness.gap_124_fireworks {
        let label = format!("124 {}", case.case);
        clear_arena(game, lp, 10);
        lp.common.lv.world.random.get_mut().set_seed(witness.level_seed);

        if case.case == "item_frame" || case.case == "painting" {
            let _ = game.run_command(lp, "fill 4 64 2 4 66 6 minecraft:stone");
        }
        if case.case == "leash_knot" {
            let _ = game.run_command(lp, "setblock 3 64 4 minecraft:oak_fence");
        }
        if case.case == "armor_stand_blast_nearby" {
            let _ = game.run_command(lp, "fill 6 64 3 6 66 5 minecraft:stone");
        }

        let mut targets: BTreeMap<String, Target124> = BTreeMap::new(); // LOOKUP
        match case.case.as_str() {
            "oak_boat" | "oak_boat_no_star" => {
                assert!(game.run_command(lp, "summon minecraft:oak_boat 3.5 64.0 4.5 {}"));
                targets.insert(
                    "boat".into(),
                    Target124::Boat(newest_id(lp, &lp.common.lv.bodies.boats)),
                );
            }
            "minecart" => {
                assert!(game.run_command(lp, "summon minecraft:minecart 3.5 64.0 4.5 {}"));
                targets.insert(
                    "minecart".into(),
                    Target124::Cart(newest_id(lp, &lp.common.lv.bodies.carts)),
                );
            }
            "item_frame" => {
                assert!(game.run_command(
                    lp, r#"summon minecraft:item_frame 3.5 64.5 4.5 {block_pos:[I;3,64,4],Facing:4b,Item:{id:"minecraft:diamond",count:1}}"#
                ));
                targets.insert(
                    "frame".into(),
                    Target124::Frame(newest_id(lp, &lp.common.lv.bodies.item_frames)),
                );
            }
            "painting" => {
                assert!(game.run_command(
                    lp, r#"summon minecraft:painting 3.5 64.5 4.5 {block_pos:[I;3,64,4],facing:1b,variant:"minecraft:kebab"}"#
                ));
                targets.insert(
                    "painting".into(),
                    Target124::Painting(newest_id(lp, &lp.common.lv.bodies.paintings)),
                );
            }
            "falling_block" => {
                assert!(game.run_command(
                    lp, r#"summon minecraft:falling_block 3.5 65.0 4.5 {BlockState:"minecraft:sand",Time:1,Motion:[0.0d,0.0d,0.0d]}"#
                ));
                targets.insert(
                    "falling".into(),
                    Target124::Falling(newest_id(lp, &lp.common.lv.bodies.falling)),
                );
            }
            "leash_knot" => {
                assert!(game.run_command(lp, "summon minecraft:leash_knot 3.5 64.375 4.5 {}"));
                targets.insert(
                    "knot".into(),
                    Target124::Knot(newest_id(lp, &lp.common.lv.bodies.others)),
                );
            }
            "cushion" => {
                assert!(game.run_command(
                    lp, r#"summon minecraft:cushion 3.5 64.0 4.5 {block_pos:[I;3,64,4],color:"white"}"#
                ));
                targets.insert(
                    "cushion".into(),
                    Target124::Cushion(newest_id(lp, &lp.common.lv.bodies.cushions)),
                );
            }
            "end_crystal" => {
                assert!(game.run_command(lp, "summon minecraft:end_crystal 4.25 64.0 4.5 {}"));
                targets.insert(
                    "crystal".into(),
                    Target124::Crystal(newest_id(lp, &lp.common.lv.bodies.crystals)),
                );
            }
            "tnt" => {
                assert!(game.run_command(lp, "summon minecraft:tnt 3.5 64.0 4.5 {fuse:80}"));
                targets.insert(
                    "tnt".into(),
                    Target124::Tnt(newest_id(lp, &lp.common.lv.bodies.tnts)),
                );
            }
            "armor_stand" => {
                assert!(game.run_command(lp, "summon minecraft:armor_stand 3.5 64.0 4.5 {}"));
                targets.insert(
                    "stand".into(),
                    Target124::Stand(newest_id(lp, &lp.common.lv.bodies.armor_stands)),
                );
            }
            "armor_stand_marker" => {
                assert!(game.run_command(lp, "summon minecraft:armor_stand 3.5 64.0 4.5 {Marker:1b}"));
                targets.insert(
                    "stand".into(),
                    Target124::Stand(newest_id(lp, &lp.common.lv.bodies.armor_stands)),
                );
            }
            "armor_stand_blast_nearby" => {
                assert!(game.run_command(lp, "summon minecraft:armor_stand 5.5 64.0 4.5 {}"));
                targets.insert(
                    "normal".into(),
                    Target124::Stand(newest_id(lp, &lp.common.lv.bodies.armor_stands)),
                );
                assert!(
                    game.run_command(lp, "summon minecraft:armor_stand 3.5 64.0 6.5 {Invisible:1b}")
                );
                targets.insert(
                    "invisible".into(),
                    Target124::Stand(newest_id(lp, &lp.common.lv.bodies.armor_stands)),
                );
                assert!(game.run_command(lp, "summon minecraft:armor_stand 3.5 64.0 2.5 {Marker:1b}"));
                targets.insert(
                    "marker".into(),
                    Target124::Stand(newest_id(lp, &lp.common.lv.bodies.armor_stands)),
                );
                assert!(game.run_command(lp, "summon minecraft:armor_stand 7.5 64.0 4.5 {}"));
                targets.insert(
                    "occluded".into(),
                    Target124::Stand(newest_id(lp, &lp.common.lv.bodies.armor_stands)),
                );
                assert!(game.run_command(lp, "summon minecraft:armor_stand 9.5 64.0 4.5 {}"));
                targets.insert(
                    "far".into(),
                    Target124::Stand(newest_id(lp, &lp.common.lv.bodies.armor_stands)),
                );
            }
            other => panic!("unexpected case {other}"),
        }

        let rocket_cmd = if case.case == "armor_stand_blast_nearby" {
            format!(
                "summon minecraft:firework_rocket 3.5 64.5 4.5 {{LifeTime:1,ShotAtAngle:1b,Motion:[0.0d,0.0d,0.0d],FireworksItem:{STAR_FIREWORK_ITEM}}}"
            )
        } else {
            let plain = matches!(
                case.case.as_str(),
                "oak_boat_no_star" | "item_frame" | "painting" | "leash_knot"
            );
            let item = if plain {
                PLAIN_FIREWORK_ITEM
            } else {
                STAR_FIREWORK_ITEM
            };
            format!(
                "summon minecraft:firework_rocket 1.5 {} 4.5 {{LifeTime:20,ShotAtAngle:1b,Motion:[1.0d,0.0d,0.0d],FireworksItem:{item}}}",
                case.spawn_y
            )
        };
        assert!(game.run_command(lp, &rocket_cmd), "{rocket_cmd}");
        let rocket_id = newest_id(lp, &lp.common.lv.bodies.rockets);
        seed_entity_random(lp, rocket_id, witness.proj_seed);

        for exp in &case.ticks {
            let (events, sounds) = step_recording(game, lp);
            let rocket = live(lp, &lp.common.lv.bodies.rockets, rocket_id);
            if rocket.is_some() != exp.rocket_alive {
                failures.push(format!(
                    "{label} t={}: rocket_alive expected {} got {}",
                    exp.tick,
                    exp.rocket_alive,
                    rocket.is_some()
                ));
                break;
            }
            if let Some((base, _)) = rocket
                && (vec_bits(base.position()) != exp.rocket_pos_bits
                    || vec_bits(base.velocity) != exp.rocket_vel_bits)
            {
                failures.push(format!(
                    "{label} t={}: pos/vel expected {:?}/{:?} got {:?}/{:?}",
                    exp.tick,
                    exp.rocket_pos_bits,
                    exp.rocket_vel_bits,
                    vec_bits(base.position()),
                    vec_bits(base.velocity)
                ));
                break;
            }
            let got_alive: BTreeMap<String, bool> = targets // LOOKUP
                .iter()
                .map(|(k, &t)| (k.clone(), alive_124(&*game, lp, t)))
                .collect();
            if got_alive != exp.targets_alive {
                failures.push(format!(
                    "{label} t={}: targets_alive expected {:?} got {got_alive:?}",
                    exp.tick, exp.targets_alive
                ));
                break;
            }
            let mut got_drops: Vec<String> = lp.common.lv
                .bodies
                .items
                .iter()
                .map(|(_, d)| d.stack.item.to_string())
                .collect();
            got_drops.sort();
            if got_drops != exp.drops {
                failures.push(format!(
                    "{label} t={}: drops expected {:?} got {got_drops:?}",
                    exp.tick, exp.drops
                ));
                break;
            }
            if let Err(msg) = land_positions_match(&events, &exp.game_events) {
                failures.push(format!("{label} t={}: {msg}", exp.tick));
                break;
            }
            let exp_expl = exp
                .game_events
                .iter()
                .filter(|e| e.id == "minecraft:explode")
                .count();
            let got_expl = events
                .iter()
                .filter(|&&(e, _, _)| e == "minecraft:explode")
                .count();
            if got_expl != exp_expl {
                failures.push(format!(
                    "{label} t={}: explode count expected {exp_expl} got {got_expl}",
                    exp.tick
                ));
                break;
            }
            let exp_break = exp
                .sounds
                .iter()
                .filter(|s| s.as_str() == "minecraft:entity.armor_stand.break")
                .count();
            let got_break = sounds
                .get("minecraft:entity.armor_stand.break")
                .copied()
                .unwrap_or(0);
            if got_break != exp_break {
                failures.push(format!(
                    "{label} t={}: armor_stand.break count expected {exp_break} got {got_break}",
                    exp.tick
                ));
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "gap #124 failures:\n{}",
        failures.join("\n")
    );});
}

pub(crate) fn clear_others(
    _game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    lp.common.lv.bodies.others = Default::default();
}
