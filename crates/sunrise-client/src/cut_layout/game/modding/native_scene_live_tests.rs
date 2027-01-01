//! Living screen scenes (`native_scene_live`): the input checks and caps, the frame's
//! animating budget, the catch-up bound, the particles' facing, and (daily, with the
//! game's resources) the block-only fast path, a lit furnace's particles replayed, paused,
//! stepped and caught up, the live particle cap, the budget's last state, entity refusals
//! and two mods' scenes of the same id.
use glam::Vec3;
use mod_api::{
    Compound, GuiEntity, SCENE_CATCH_UP, SCENE_MAX_ANIMATING, SCENE_MAX_BOXES, SCENE_MAX_ENTITIES,
    SCENE_MAX_LINES, SCENE_MAX_PARTICLES, Scene, SceneBox, SceneClock, SceneEntity, SceneError,
    SceneLine, SceneParticle, SceneView,
};
use sunrise_world::registry::BlockStateId;
use {
    sunrise_client_gameplay::game::client_side::native_scene::SceneBlock,
    sunrise_client_gameplay::game::client_side::native_scene::scene_matrix,
    sunrise_client_gameplay::game::client_side::native_scene_live::LiveScenes,
    sunrise_client_gameplay::game::client_side::native_scene_live::check,
    sunrise_client_gameplay::game::client_side::native_scene_live::facing_viewer,
    sunrise_client_gameplay::game::client_side::native_scene_live::lives,
    sunrise_client_gameplay::game::client_side::native_scene_live::scene_key,
    sunrise_client_gameplay::game::client_side::native_scene_live::ticks_to_run,
};

fn cow(pos: [f64; 3]) -> SceneEntity {
    SceneEntity::new(GuiEntity::kind("minecraft:cow"), pos)
}

/// Smoke, by the key the game's resources resolved (a game must be loaded).
fn smoke(pos: [f64; 3], velocity: [f64; 3]) -> SceneParticle {
    let key = mod_api::__private::particle_named_key("minecraft:smoke").expect("smoke's key");
    SceneParticle::new(mod_api::ParticleOptions::simple(key), pos, velocity)
}

const RECT: [f32; 4] = [10.0, 10.0, 110.0, 90.0];

fn view() -> SceneView {
    SceneView::new([0.5, 0.5, 0.5], 30.0, 25.0, 20.0)
}

#[test]
fn a_particle_faces_the_viewer_upright_through_any_turn() {
    for (yaw, pitch) in [(0.0, 0.0), (30.0, 25.0), (-135.0, 60.0), (210.0, -10.0)] {
        let v = SceneView::new([0.0; 3], yaw, pitch, 16.0);
        let m = scene_matrix(RECT, v);
        let q = facing_viewer(v);
        let up = m.transform_vector3(q * Vec3::Y);
        let right = m.transform_vector3(q * Vec3::X);
        // Flat to the screen: no depth across the quad; up the screen and to the right.
        assert!(up.z.abs() < 1e-3 && right.z.abs() < 1e-3, "{yaw} {pitch}");
        assert!(
            (up.y + 16.0).abs() < 1e-3 && up.x.abs() < 1e-3,
            "{yaw} {pitch}: {up}"
        );
        assert!(
            (right.x - 16.0).abs() < 1e-3 && right.y.abs() < 1e-3,
            "{yaw} {pitch}"
        );
    }
}

#[test]
fn the_caps_and_mod_input_are_refused_whole_and_named() {
    assert_eq!(SCENE_MAX_ENTITIES, 16);
    assert_eq!(SCENE_MAX_PARTICLES, 512);
    assert_eq!(SCENE_MAX_LINES, 4096);
    assert_eq!(SCENE_MAX_BOXES, 4096);
    assert_eq!(SCENE_MAX_ANIMATING, 4);
    assert_eq!(mod_api::SCENE_ANIMATE_PICKS, 64);
    let clock = SceneClock::new(1, 0, 0.0);
    let ok = Scene::new(Vec::new())
        .with_clock(clock)
        .with_entities(vec![cow([0.5, 1.0, 0.5])]);
    assert_eq!(check(RECT, &ok, view()), Ok(clock));
    // Sixteen entities are a scene; seventeen are refused by their own name.
    let mut crowd = ok.clone();
    crowd.entities = vec![cow([0.0; 3]); 16];
    assert_eq!(check(RECT, &crowd, view()), Ok(clock));
    crowd.entities.push(cow([0.0; 3]));
    assert_eq!(
        check(RECT, &crowd, view()),
        Err(SceneError::TooManyEntities)
    );
    let mut nan_rect = RECT;
    nan_rect[2] = f32::NAN;
    assert_eq!(check(nan_rect, &ok, view()), Err(SceneError::BadView));
    let turned = SceneView::new([0.0; 3], f32::INFINITY, 0.0, 20.0);
    assert_eq!(check(RECT, &ok, turned), Err(SceneError::BadView));
    for scale in [0.0, -0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let bad_scale = SceneView::new([0.5, 0.5, 0.5], 30.0, 25.0, scale);
        assert_eq!(
            check(RECT, &ok, bad_scale),
            Err(SceneError::BadView),
            "scale {scale}"
        );
    }
    let mut far = ok.clone();
    far.entities.push(cow([3.0e7 + 1.0, 0.0, 0.0]));
    assert_eq!(
        check(RECT, &far, view()),
        Err(SceneError::BadEntity { index: 1 })
    );
    let mut spun = ok.clone();
    spun.entities[0] = cow([0.0; 3]).turned(0.0, f32::NAN, 0.0);
    assert_eq!(
        check(RECT, &spun, view()),
        Err(SceneError::BadEntity { index: 0 })
    );
    let mut clockless = ok.clone();
    clockless.clock = None;
    assert_eq!(check(RECT, &clockless, view()), Err(SceneError::NoClock));
    let mut nan_clock = ok;
    nan_clock.clock = Some(SceneClock::new(1, 0, f32::NAN));
    assert_eq!(check(RECT, &nan_clock, view()), Err(SceneError::BadClock));
}

#[test]
fn only_a_scene_with_entities_particles_or_animating_blocks_lives() {
    let blocks = Scene::new(Vec::new());
    assert!(!lives(&blocks));
    assert!(!lives(
        &blocks
            .clone()
            .with_clock(SceneClock::new(1, 5, 0.0).animate_blocks(false))
    ));
    assert!(lives(
        &blocks.clone().with_clock(SceneClock::new(1, 5, 0.0))
    ));
    assert!(lives(&blocks.with_entities(vec![cow([0.0; 3])])));
}

#[test]
fn four_scenes_animate_a_frame_and_a_fifth_waits_for_the_next() {
    let mut scenes = LiveScenes::default();
    for id in 0..4 {
        assert!(scenes.admit(7, "guide", id), "scene {id}");
    }
    assert!(!scenes.admit(7, "guide", 4), "a fifth in the same frame");
    // Another mod's scene of an id already admitted is another scene.
    assert!(!scenes.admit(7, "ponder", 0));
    // A scene drawn twice in a frame counts once.
    assert!(scenes.admit(7, "guide", 2));
    assert!(scenes.admit(8, "guide", 4), "the next frame");
    assert_eq!(scenes.len(), 0, "admitting keeps no scene");
}

#[test]
fn a_clock_runs_the_ticks_between_and_a_long_jump_starts_over_from_the_last_twenty() {
    assert_eq!(SCENE_CATCH_UP, 20);
    assert_eq!(ticks_to_run(5, 5), None, "paused");
    assert_eq!(ticks_to_run(5, 4), None, "behind: the caller starts over");
    assert_eq!(ticks_to_run(5, 6), Some((false, 6, 6)), "one step");
    assert_eq!(
        ticks_to_run(5, 25),
        Some((false, 6, 25)),
        "twenty, caught up"
    );
    assert_eq!(ticks_to_run(5, 26), Some((true, 7, 26)), "twenty-one: over");
    assert_eq!(ticks_to_run(5, 1000), Some((true, 981, 1000)));
    assert_eq!(
        ticks_to_run(0, u64::MAX),
        Some((true, u64::MAX - 19, u64::MAX))
    );
}

#[test]
fn a_scene_starts_over_when_its_blocks_change() {
    let blocks = |state| {
        vec![SceneBlock {
            pos: [0, 0, 0],
            state: BlockStateId(state),
            entity: None,
        }]
    };
    assert_eq!(scene_key(&blocks(5)), scene_key(&blocks(5)));
    assert_ne!(scene_key(&blocks(6)), scene_key(&blocks(5)));
    let mut moved = blocks(5);
    moved[0].pos = [1, 0, 0];
    assert_ne!(scene_key(&moved), scene_key(&blocks(5)));
}

/// The game's lit furnace state, as the API names it.
fn lit_furnace(game: &sunrise_client_gameplay::game::ClientGame<'_>) -> mod_api::BlockState {
    use sunrise_gameplay_common::game::api_values::TryIntoApi as _;
    let registry = game.pack.assets.registry;
    let first = registry
        .default_state("minecraft:furnace")
        .expect("a furnace")
        .0;
    let lit = (first.saturating_sub(8)..first + 8)
        .map(BlockStateId)
        .find(|&id| {
            registry.state(id).is_some_and(|s| {
                s.name == "minecraft:furnace"
                    && s.properties.get("lit").is_some_and(|v| v == "true")
            })
        })
        .expect("a lit furnace");
    lit.try_into_api().expect("the furnace's state")
}

/// Draws `scene` as `DrawContext::draw_scene` does: the result and the vertices drawn.
fn draw(
    game: &sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &sunrise_client_gameplay::game::ClientTurn,
    scene: &Scene,
    view: SceneView,
) -> (Result<(), SceneError>, usize) {
    let mut batch = sunrise_client::hud::HudBatch::scratch([320, 240]);
    let result =
        sunrise_client_gameplay::game::client_side::api_values_client::aggregates::scene_blocks(
            &scene.blocks,
        )
        .and_then(|prepared| game.native_draw_scene(lp, &mut batch, RECT, &prepared, scene, view));
    (result, batch.vertices.len())
}

/// A lit furnace's scene `id` run from tick 0 to each of `ticks` in turn, one frame each.
fn run(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    scene: &Scene,
    ticks: impl IntoIterator<Item = u64>,
) {
    for tick in ticks {
        let mut at = scene.clone();
        at.clock.as_mut().unwrap().tick = tick;
        game.client.frames += 1;
        assert_eq!(draw(game, lp, &at, view()).0, Ok(()), "tick {tick}");
    }
}

/// #6416: a scene block at either end of the `i32` positions, whose faces cull toward the edge,
/// draws through `draw_scene` without overflowing (the neighbour past the edge is no position,
/// so the face is kept), viewed from the outward side.
#[test]
#[ignore = "daily"]
fn a_scene_block_at_the_i32_edge_draws_without_overflow() {
    use sunrise_gameplay_common::game::api_values::TryIntoApi as _;
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .try_into_api()
                .unwrap();
            let at_origin = Scene::new(vec![mod_api::SceneBlock::new([0, 0, 0], stone, None)]);
            let (result, drawn) = draw(game, lp, &at_origin, view());
            assert_eq!(result, Ok(()));
            assert!(drawn > 0, "a stone block draws");
            // Each edge, seen from outside it: east of +x, below -y, south of +z, west of -x.
            for (pos, yaw, pitch) in [
                ([i32::MAX, 0, 0], 90.0, 0.0),
                ([0, i32::MIN, 0], 0.0, -89.0),
                ([0, 0, i32::MAX], 0.0, 0.0),
                ([i32::MIN, 0, 0], -90.0, 0.0),
            ] {
                let scene = Scene::new(vec![mod_api::SceneBlock::new(pos, stone, None)]);
                let centre = pos.map(|v| v as f32 + 0.5);
                let (result, drawn) =
                    draw(game, lp, &scene, SceneView::new(centre, yaw, pitch, 20.0));
                assert_eq!(result, Ok(()), "{pos:?}");
                // The same block at the origin, seen from the same relative view, emits every face
                // of a lone block; the edge block must emit as many, the face past the edge included.
                let (_, at_origin_drawn) = draw(
                    game,
                    lp,
                    &at_origin,
                    SceneView::new([0.5, 0.5, 0.5], yaw, pitch, 20.0),
                );
                assert_eq!(
                    drawn, at_origin_drawn,
                    "{pos:?} keeps the face past the edge"
                );
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_scene_of_blocks_alone_keeps_no_state_and_reads_no_clock() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let blocks = vec![mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None)];
            let alone = Scene::new(blocks.clone());
            let (result, drawn) = draw(game, lp, &alone, view());
            assert_eq!(result, Ok(()));
            assert!(drawn > 0, "the furnace is drawn");
            assert_eq!(game.client.live_scenes.0.borrow().len(), 0);
            let still =
                Scene::new(blocks).with_clock(SceneClock::new(3, 40, 0.5).animate_blocks(false));
            assert_eq!(draw(game, lp, &still, view()), (Ok(()), drawn));
            assert_eq!(
                game.client.live_scenes.0.borrow().len(),
                0,
                "a clock that animates nothing"
            );
            assert_eq!(game.scene_tick("", 3), None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_scene_accepts_4096_blocks_and_refuses_4097_without_drawing_or_changing_state() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let furnace = mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None);
            // Literal boundary counts keep the expectation independent of the cap constant.
            let blocks = (0..4096)
                .map(|i| {
                    mod_api::SceneBlock::new([i % 16, i / 256, (i / 16) % 16], furnace.state, None)
                })
                .collect();
            let accepted = Scene::new(blocks);
            let (result, drawn) = draw(game, lp, &accepted, view());
            assert_eq!(result, Ok(()), "4096 blocks are accepted");
            assert!(drawn > 0, "the accepted scene actually draws its blocks");

            // Keep a running scene so refusal must preserve existing state, not just
            // leave an already empty cache empty.
            let live = Scene::new(vec![furnace.clone()]).with_clock(SceneClock::new(41, 0, 0.0));
            run(game, lp, &live, 0..=30);
            let particles = game.scene_particles("", 41);
            assert!(!particles.is_empty(), "the running furnace has particles");
            let kept = game.client.live_scenes.0.borrow().len();
            assert_eq!(game.scene_tick("", 41), Some(30));

            let mut refused = accepted.with_clock(SceneClock::new(41, 31, 0.0));
            refused.blocks.push(furnace);
            assert_eq!(refused.blocks.len(), 4097);
            assert_eq!(
                draw(game, lp, &refused, view()),
                (Err(SceneError::TooManyBlocks), 0)
            );
            assert_eq!(
                game.client.live_scenes.0.borrow().len(),
                kept,
                "no scene added or removed"
            );
            assert_eq!(
                game.scene_tick("", 41),
                Some(30),
                "no clock advance or replacement"
            );
            assert_eq!(
                game.scene_particles("", 41),
                particles,
                "no particle mutation"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_furnaces_particles_replay_pause_step_and_start_over_from_the_last_twenty_ticks() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let blocks = vec![mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None)];
            let scene = Scene::new(blocks).with_clock(SceneClock::new(11, 0, 0.0));
            // Forty ticks of flames and smoke, then the same forty from a fresh start.
            run(game, lp, &scene, 0..=40);
            let first = game.scene_particles("", 11);
            assert!(
                !first.is_empty(),
                "a lit furnace's animate ticks make particles"
            );
            assert_eq!(game.scene_tick("", 11), Some(40));
            game.client.live_scenes.0.borrow_mut().clear();
            run(game, lp, &scene, 0..=40);
            assert_eq!(
                game.scene_particles("", 11),
                first,
                "the same ticks, the same particles"
            );
            // Paused: the same tick again moves nothing, a later frame too.
            run(game, lp, &scene, [40, 40]);
            assert_eq!(game.scene_particles("", 11), first);
            // Stepped by one: every particle that lived on is a tick older.
            run(game, lp, &scene, [41]);
            let stepped = game.scene_particles("", 11);
            assert_eq!(game.scene_tick("", 11), Some(41));
            let oldest =
                |ps: &[([f64; 3], [f64; 3], i32)]| ps.iter().map(|p| p.2).max().unwrap_or(0);
            assert!(oldest(&stepped) <= oldest(&first) + 1);
            assert_ne!(stepped, first);
            // A long jump starts over from no particles and runs only the last twenty ticks:
            // nothing older than twenty, and what a scene started at 980 shows at 1000.
            run(game, lp, &scene, [1000]);
            let jumped = game.scene_particles("", 11);
            assert_eq!(game.scene_tick("", 11), Some(1000));
            assert!(jumped.iter().all(|p| p.2 <= 20), "{jumped:?}");
            game.client.live_scenes.0.borrow_mut().clear();
            run(game, lp, &scene, [980, 1000]);
            assert_eq!(game.scene_particles("", 11), jumped);
            // The view never changes what lives, an extreme finite centre included.
            game.client.live_scenes.0.borrow_mut().clear();
            let far = SceneView::new([f32::MAX, -f32::MAX, f32::MAX], 0.0, 0.0, 20.0);
            for tick in [980, 1000] {
                let mut at = scene.clone();
                at.clock.as_mut().unwrap().tick = tick;
                game.client.frames += 1;
                let _ = draw(game, lp, &at, far);
            }
            assert_eq!(game.scene_tick("", 11), Some(1000));
            assert_eq!(game.scene_particles("", 11), jumped);

            // Nonpositive and nonfinite scales fail up front with `BadView` without creating or
            // advancing kept state, without consuming the frame's animating budget, and before the
            // scene table is borrowed.
            let bad_scales = [0.0, -0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
            game.client.frames += 1;
            let kept_before = game.client.live_scenes.0.borrow().len();
            let mut next_tick = scene.clone();
            next_tick.clock.as_mut().unwrap().tick = 1001;
            let fresh_scene =
                Scene::new(scene.blocks.clone()).with_clock(SceneClock::new(91, 0, 0.0));
            for scale in bad_scales {
                let bad = SceneView::new([0.5, 0.5, 0.5], 30.0, 25.0, scale);
                assert_eq!(
                    draw(game, lp, &fresh_scene, bad),
                    (Err(SceneError::BadView), 0),
                    "fresh scene scale {scale}"
                );
                assert_eq!(game.scene_tick("", 91), None, "fresh scale {scale}");
                assert_eq!(
                    draw(game, lp, &next_tick, bad),
                    (Err(SceneError::BadView), 0),
                    "active scene scale {scale}"
                );
                assert_eq!(game.scene_tick("", 11), Some(1000), "active scale {scale}");
                assert_eq!(
                    game.scene_particles("", 11),
                    jumped,
                    "active particles scale {scale}"
                );
                assert_eq!(game.client.live_scenes.0.borrow().len(), kept_before);
            }
            // Input validation runs ahead of the mutable scene-table borrow so borrow contention
            // cannot mask a `BadView` refusal.
            {
                let _held = game.client.live_scenes.0.borrow_mut();
                let zero = SceneView::new([0.5, 0.5, 0.5], 30.0, 25.0, 0.0);
                assert_eq!(
                    draw(game, lp, &next_tick, zero),
                    (Err(SceneError::BadView), 0)
                );
                assert_eq!(
                    draw(game, lp, &next_tick, view()),
                    (Err(SceneError::Unavailable), 0)
                );
            }
            // None of the refused bad-scale draws spent an animating budget slot: all four slots in
            // this frame are still available to other scenes.
            for id in 92..96 {
                let other =
                    Scene::new(scene.blocks.clone()).with_clock(SceneClock::new(id, 0, 0.0));
                assert_eq!(draw(game, lp, &other, view()).0, Ok(()), "budget slot {id}");
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_scene_holds_at_most_512_live_particles_the_blocks_own_counted() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let blocks = vec![mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None)];
            let puffs = |n| vec![smoke([0.5, 1.5, 0.5], [0.0; 3]); n];
            let scene = Scene::new(blocks).with_clock(SceneClock::new(21, 0, 0.0));
            let too_many = scene.clone().with_particles(puffs(513));
            assert_eq!(
                draw(game, lp, &too_many, view()).0,
                Err(SceneError::TooManyParticles)
            );
            assert_eq!(game.scene_tick("", 21), None, "nothing kept");
            run(game, lp, &scene.clone().with_particles(puffs(512)), [0, 1]);
            assert_eq!(game.scene_particles("", 21).len(), 512);
            // More smoke and the furnace's own flames on the next ticks: still 512.
            run(game, lp, &scene.with_particles(puffs(512)), [2, 3]);
            assert_eq!(game.scene_particles("", 21).len(), 512);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_fifth_animating_scene_draws_its_last_state_and_is_refused_by_name() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let blocks = vec![mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None)];
            let scene = |id| Scene::new(blocks.clone()).with_clock(SceneClock::new(id, 0, 0.0));
            run(game, lp, &scene(4), 0..=30);
            let last = game.scene_particles("", 4);
            game.client.frames += 1;
            for id in 0..4 {
                let mut at = scene(id);
                at.clock.as_mut().unwrap().tick = 31;
                assert_eq!(draw(game, lp, &at, view()).0, Ok(()), "scene {id}");
            }
            let mut fifth = scene(4);
            fifth.clock.as_mut().unwrap().tick = 31;
            let (result, drawn) = draw(game, lp, &fifth, view());
            assert_eq!(result, Err(SceneError::TooManyScenes));
            assert!(drawn > 0, "its blocks and last state are drawn");
            assert_eq!(
                game.scene_tick("", 4),
                Some(30),
                "its clock did not advance"
            );
            assert_eq!(game.scene_particles("", 4), last);
            // A fresh over-budget scene with an invalid `Kind` still takes the blocks-only fallback
            // draw path and returns `TooManyScenes` rather than preparing `Kind` entities.
            let bare = draw(game, lp, &Scene::new(blocks.clone()), view()).1;
            assert!(bare > 0, "the furnace draws on its own");
            let fresh_over_budget = Scene::new(blocks)
                .with_clock(SceneClock::new(5, 31, 0.0))
                .with_entities(vec![SceneEntity::new(
                    GuiEntity::kind("minecraft:arrow"),
                    [0.5, 1.0, 0.5],
                )]);
            assert_eq!(
                draw(game, lp, &fresh_over_budget, view()),
                (Err(SceneError::TooManyScenes), bare)
            );
            assert_eq!(game.scene_tick("", 5), None, "over-budget scene not kept");
            game.client.frames += 1;
            assert_eq!(draw(game, lp, &fifth, view()).0, Ok(()));
            assert_eq!(game.scene_tick("", 4), Some(31));
        });
    });
}

#[test]
#[ignore = "daily"]
fn scene_entities_are_drawn_and_refused_as_draw_context_entity_refuses_them() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
        let blocks = vec![mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None)];
        let clock = SceneClock::new(31, 0, 0.0).animate_blocks(false);
        let bare = draw(game, lp, &Scene::new(blocks.clone()), view()).1;
        let with_cow = Scene::new(blocks.clone())
            .with_clock(clock)
            .with_entities(vec![cow([1.5, 0.0, 0.5])]);
        let (result, drawn) = draw(game, lp, &with_cow, view());
        assert_eq!(result, Ok(()));
        assert!(drawn > bare, "the cow's model is drawn");
        let refused = |entities: Vec<SceneEntity>| {
            let scene = Scene::new(blocks.clone())
                .with_clock(clock)
                .with_entities(entities);
            draw(game, lp, &scene, view())
        };
        let arrow = SceneEntity::new(GuiEntity::kind("minecraft:arrow"), [0.0; 3]);
        assert_eq!(
            refused(vec![arrow]),
            (Err(SceneError::UnknownType { index: 0 }), 0)
        );
        let mut pig = Compound::new();
        pig.insert("id".into(), mod_api::Tag::String("minecraft:pig".into()));
        let not_a_cow = SceneEntity::new(GuiEntity::with_data("minecraft:cow", pig), [0.0; 3]);
        assert_eq!(
            refused(vec![cow([0.0; 3]), not_a_cow]),
            (Err(SceneError::BadData { index: 1 }), 0)
        );
        let gone = mod_api::EntityRef::new(
            mod_api::WorldEpoch::new(0),
            mod_api::EntityId::new(u32::MAX).unwrap(),
            mod_api::Incarnation::ENTITY,
        );
        let stale = SceneEntity::new(GuiEntity::existing(gone), [0.0; 3]);
        assert_eq!(
            refused(vec![stale.clone()]),
            (Err(SceneError::NoEntity { index: 0 }), 0)
        );
        // `Existing` validation stays ahead of `Kind` preparation and ahead of the mutable
        // scene-table borrow.
        let arrow = SceneEntity::new(GuiEntity::kind("minecraft:arrow"), [0.0; 3]);
        assert_eq!(
            refused(vec![arrow.clone(), stale.clone()]),
            (Err(SceneError::NoEntity { index: 1 }), 0)
        );
        {
            let _held = game.client.live_scenes.0.borrow_mut();
            assert_eq!(
                refused(vec![arrow, stale]),
                (Err(SceneError::NoEntity { index: 1 }), 0)
            );
        }

        // Real `GuiEntity::Existing` actor mixed with `GuiEntity::Kind` on a fresh scene is
        // placed in its original slot, drawn alongside the `Kind` actors, refreshed on kept
        // frames, and refused if the live entity is later removed.
        use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
        let (client, _server) = sunrise_protocol::connection::Pipe::pair();
        game.connect_local(lp, client, "SceneExistingTest").unwrap();
        game.client.remote.as_mut().unwrap().logged_in = true;
        let pig_id: u32 = 77_001;
        game.spawn_entity(lp, pig_id as i32, "minecraft:pig", [0.5, 64.0, 0.5], [0.0; 3]);
        game.pick_section_sync_id(lp, pig_id);
        let pig_ref = game.entity(lp, pig_id).expect("live client pig handle");
        let existing_pig = SceneEntity::new(GuiEntity::existing(pig_ref), [0.5, 1.0, 0.5]);
        let cow_only = drawn - bare;
        let pig_only_scene = Scene::new(blocks.clone())
            .with_clock(SceneClock::new(32, 0, 0.0).animate_blocks(false))
            .with_entities(vec![existing_pig.clone()]);
        let (pig_res, pig_drawn) = draw(game, lp, &pig_only_scene, view());
        assert_eq!(pig_res, Ok(()));
        let pig_only = pig_drawn - bare;
        assert!(pig_only > 0, "the existing pig's model is drawn");

        let mixed_scene = Scene::new(blocks.clone())
            .with_clock(SceneClock::new(33, 0, 0.0).animate_blocks(false))
            .with_entities(vec![
                cow([1.5, 0.0, 0.5]),
                existing_pig.clone(),
                cow([-0.5, 0.0, 0.5]),
            ]);
        let (mixed_res, mixed_drawn) = draw(game, lp, &mixed_scene, view());
        assert_eq!(mixed_res, Ok(()));
        assert_eq!(
            mixed_drawn,
            bare + cow_only * 2 + pig_only,
            "fresh scene draws both Kind cows and the reused Existing pig"
        );
        // Kept-frame refresh picks up live client state changes on the `Existing` slot.
        let pig_key = lp
            .common
            .lv
            .store
            .by_id(mod_api::EntityId::new(pig_id).unwrap())
            .unwrap()
            .entity_key()
            .unwrap();
        {
            let store = &game.client.replica_store;
            let mob = lp.common.lv.bodies.mobs.get(pig_key).unwrap();
            let pig_base = *store.base(pig_key).unwrap();
            let mut work = sunrise_sim::mobs::MobSyncedWork::lend(
                store.base(pig_key).unwrap(),
                store.cold(pig_key).unwrap(),
                store.body(pig_key).unwrap(),
            )
            .unwrap();
            work.set_invisible(true);
            let mut edit = game.client.replica_store.edit();
            let mut synced = edit
                .synced(sunrise_sim::store::occupant::ClientOccupant(pig_key))
                .unwrap();
            work.write_back(mob, &pig_base, &mut synced);
        }
        game.client.frames += 1;
        let mut next_mixed = mixed_scene.clone();
        next_mixed.clock.as_mut().unwrap().tick = 1;
        let (refreshed_res, refreshed_drawn) = draw(game, lp, &next_mixed, view());
        assert_eq!(refreshed_res, Ok(()));
        assert_eq!(
            refreshed_drawn,
            bare + cow_only * 2,
            "kept frame refreshes Existing actor state in place"
        );
        // Removing the live entity refuses the scene without drawing.
        let mut edit = game.client.replica_store.edit();
        assert!(
            edit.remove(pig_key, sunrise_sim::store::base::RemovalReason::Discarded)
                .is_some()
        );
        edit.commit();
        assert_eq!(
            draw(game, lp, &next_mixed, view()),
            (Err(SceneError::NoEntity { index: 1 }), 0)
        );
    });
    });
}

#[test]
#[ignore = "daily"]
fn two_mods_scenes_of_the_same_id_keep_their_own_state() {
    use mod_api::content::crash::{ModCall, enter_native_mod};
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp2| {
            let blocks = vec![mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None)];
            let scene = Scene::new(blocks.clone()).with_clock(SceneClock::new(1, 0, 0.0));
            let as_mod = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                          lp: &mut sunrise_client_gameplay::game::ClientTurn,
                          id: &'static str,
                          ticks: Vec<u64>| {
                let _guard = enter_native_mod(ModCall {
                    id,
                    hook: "menu_screen_draw",
                    part: None,
                });
                run(game, lp, &scene, ticks);
            };
            as_mod(game, lp2, "guide", (0..=30).collect::<Vec<u64>>());
            as_mod(game, lp2, "ponder", vec![0]);
            assert_eq!(game.scene_tick("guide", 1), Some(30));
            assert_eq!(game.scene_tick("ponder", 1), Some(0));
            assert!(!game.scene_particles("guide", 1).is_empty());
            assert!(game.scene_particles("ponder", 1).is_empty());
        });
    });
}

/// Boot a client game from the prepared test root for daily scene annotation tests.
fn with_prepared_client_game(
    test: impl FnOnce(&mut sunrise_client_gameplay::game::ClientGame<'_>),
) {
    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::STREAMING_INPUTS,
        sunrise_core::prepared_test_support::SERVER_INPUTS,
        &["entity-models.json", "gameplay-facts.json"],
    ]);
    crate::game::server_side::native_entity_refs::tests::with_game_role_client(
        root,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
        test,
    );
}

/// A scene of blocks, lines, and boxes alone draws its annotations and keeps no live state (#6045).
#[test]
#[ignore = "daily"]
fn a_scene_of_blocks_lines_and_boxes_alone_keeps_no_state() {
    with_prepared_client_game(|game| {
        game.with_here(|game, lp| {
            let blocks = vec![mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None)];
            let (bare_result, bare) = draw(game, lp, &Scene::new(blocks.clone()), view());
            assert_eq!(bare_result, Ok(()));
            assert!(bare > 0, "the furnace draws");
            let with_annotations = Scene::new(blocks)
                .with_lines(vec![
                    SceneLine::new([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0xFFFF_FFFF, 2.0),
                    SceneLine::new([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0xFFFF_0000, 2.0)
                        .always_on_top(true),
                ])
                .with_boxes(vec![
                    SceneBox::filled([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0x4000_FF00),
                    SceneBox::outline([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0xFF00_00FF, 2.0),
                ]);
            let (result, drawn) = draw(game, lp, &with_annotations, view());
            assert_eq!(result, Ok(()));
            assert!(drawn > bare, "the lines and boxes draw beyond the blocks");
            assert_eq!(
                game.client.live_scenes.0.borrow().len(),
                0,
                "no live scene slot"
            );
        });
    });
}

/// Depth-tested opaque, depth-tested translucent, and `always_on_top` lines draw in order and share identical fractional scissor bounds (#6045).
#[test]
#[ignore = "daily"]
fn always_on_top_primitives_draw_over_the_scenes_depth_and_clip_to_its_box() {
    with_prepared_client_game(|game| {
        game.with_here(|game, lp| {
            let (depth_argb, translucent_argb, top_argb) = (0xFFFF_0000, 0x8000_00FF, 0xFF00_FF00);
            let rect = [10.4, 10.6, 110.4, 90.6];
            let scene = Scene::new(Vec::new()).with_lines(vec![
                SceneLine::new([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], depth_argb, 2.0),
                SceneLine::new([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], translucent_argb, 2.0),
                SceneLine::new([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], top_argb, 2.0).always_on_top(true),
            ]);
            let mut batch = sunrise_client::hud::HudBatch::scratch([320, 240]);
            let prepared =
            sunrise_client_gameplay::game::client_side::api_values_client::aggregates::scene_blocks(
                &scene.blocks,
            )
            .unwrap();
            assert_eq!(
                game.native_draw_scene(lp, &mut batch, rect, &prepared, &scene, view()),
                Ok(())
            );
            let at = |color: u32| -> Vec<usize> {
                batch
                    .vertices
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| v.color == color)
                    .map(|(i, _)| i)
                    .collect()
            };
            let depth_at = at(sunrise_client::hud_layout::abgr(depth_argb));
            let translucent_at = at(sunrise_client::hud_layout::abgr(translucent_argb));
            let top_at = at(sunrise_client::hud_layout::abgr(top_argb));
            assert_eq!(depth_at.len(), 6, "the opaque depth-tested line's quad");
            assert_eq!(
                translucent_at.len(),
                6,
                "the translucent depth-tested line's quad"
            );
            assert_eq!(top_at.len(), 6, "the always-on-top line's quad");
            let runs = batch.runs();
            let (opaque_range, _) = runs
                .iter()
                .find(|(_, b)| matches!(b, sunrise_client::hud::Blend::Depth(_)))
                .expect("the scene's opaque depth pass");
            let (tr_range, _) = runs
                .iter()
                .find(|(_, b)| matches!(b, sunrise_client::hud::Blend::DepthTranslucent(_, false)))
                .expect("the scene's translucent depth continuation");
            assert!(
                (opaque_range.start as usize..opaque_range.end as usize).contains(&depth_at[0]),
                "the opaque line is inside the opaque depth pass"
            );
            assert!(
                (tr_range.start as usize..tr_range.end as usize).contains(&translucent_at[0]),
                "the translucent line follows in the depth-tested translucent pass"
            );
            assert!(
                top_at.iter().all(|&i| i as u32 >= tr_range.end),
                "the always-on-top line follows the depth pass"
            );
            for (size, zoom) in [([320, 240], 1.0), ([640, 480], 2.0)] {
                let scissors: Vec<[u32; 4]> = runs
                    .iter()
                    .flat_map(|(range, blend)| {
                        batch
                            .scissored_intervals(range.clone(), *blend, size, zoom)
                            .map(|(_, scissor)| scissor)
                    })
                    .collect();
                assert_eq!(scissors.len(), 3, "opaque, translucent, and overlay runs");
                assert_eq!(scissors[0], scissors[1]);
                assert_eq!(scissors[0], scissors[2]);
            }
            let clip = batch
                .scissors_in(top_at[0] as u32..top_at[5] as u32 + 1)
                .next()
                .unwrap()
                .1;
            assert_eq!(clip, Some(rect), "clipped to the scene's box");
        });
    });
}

/// A stateless scene's bad lines and boxes are refused by name without drawing and `BadView` takes precedence (#6045).
#[test]
#[ignore = "daily"]
fn a_stateless_scenes_bad_lines_and_boxes_are_refused_by_name_without_drawing() {
    with_prepared_client_game(|game| {
        game.with_here(|game, lp| {
            let blocks = vec![mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None)];
            let ok = Scene::new(blocks);
            let prepare =
            sunrise_client_gameplay::game::client_side::api_values_client::aggregates::scene_blocks;
            let draw_scene = |scene: Scene| {
                let mut batch = sunrise_client::hud::HudBatch::scratch([320, 240]);
                let prepared = prepare(&scene.blocks).unwrap();
                let result =
                    game.native_draw_scene(lp, &mut batch, RECT, &prepared, &scene, view());
                (result, batch.vertices.len())
            };
            let too_many_lines = vec![SceneLine::new([0.0; 3], [1.0, 0.0, 0.0], 0xFF, 2.0); 4097];
            assert_eq!(
                draw_scene(ok.clone().with_lines(too_many_lines)),
                (Err(SceneError::TooManyLines), 0)
            );
            let too_many_boxes = vec![SceneBox::filled([0.0; 3], [1.0; 3], 0xFF); 4097];
            assert_eq!(
                draw_scene(ok.clone().with_boxes(too_many_boxes)),
                (Err(SceneError::TooManyBoxes), 0)
            );
            assert_eq!(
                draw_scene(ok.clone().with_lines(vec![SceneLine::new(
                    [f32::NAN, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    0xFF,
                    2.0
                )])),
                (Err(SceneError::BadLine { index: 0 }), 0)
            );
            assert_eq!(
                draw_scene(ok.clone().with_boxes(vec![SceneBox::filled(
                    [0.0, 2.0, 0.0],
                    [1.0, 1.0, 1.0],
                    0xFF
                )])),
                (Err(SceneError::BadBox { index: 0 }), 0)
            );
            // A bad view is `BadView` before a bad primitive, and draws nothing.
            let bad_line = SceneLine::new([f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], 0xFF, 2.0);
            let bad_scene = ok.with_lines(vec![bad_line]);
            let mut batch = sunrise_client::hud::HudBatch::scratch([320, 240]);
            let prepared = prepare(&bad_scene.blocks).unwrap();
            let zero = SceneView::new([0.5, 0.5, 0.5], 30.0, 25.0, 0.0);
            assert_eq!(
                game.native_draw_scene(lp, &mut batch, RECT, &prepared, &bad_scene, zero),
                Err(SceneError::BadView)
            );
            assert_eq!(batch.vertices.len(), 0);
            assert_eq!(game.client.live_scenes.0.borrow().len(), 0);
            // An overflowing `always_on_top` line alongside valid blocks refuses whole with zero vertices left in `batch`.
            let overflowing_top = Scene::new(vec![mod_api::SceneBlock::new(
                [0, 0, 0],
                lit_furnace(game),
                None,
            )])
            .with_lines(vec![
                SceneLine::new([0.0, 0.0, 0.0], [f32::MAX, 0.0, 0.0], 0xFF, 2.0)
                    .always_on_top(true),
            ]);
            assert_eq!(draw_scene(overflowing_top), (Err(SceneError::BadView), 0));
        });
    });
}

/// An annotation projection overflow on a live scene fails with `BadView` before touching live state or frame budget (#6045).
#[test]
#[ignore = "daily"]
fn a_live_scenes_annotation_projection_overflow_preserves_state_and_budget() {
    with_prepared_client_game(|game| {
        game.with_here(|game, lp| {
            let blocks = vec![mod_api::SceneBlock::new([0, 0, 0], lit_furnace(game), None)];
            let live = Scene::new(blocks.clone()).with_clock(SceneClock::new(51, 0, 0.0));
            run(game, lp, &live, 0..=30);
            let particles_before = game.scene_particles("", 51);
            assert!(!particles_before.is_empty(), "live furnace has particles");
            let kept_before = game.client.live_scenes.0.borrow().len();

            game.client.frames += 1;
            let overflow_view = SceneView::new([0.5, 0.5, 0.5], 30.0, 25.0, 16.0);
            let overflow_line =
                SceneLine::new([0.0, 0.0, 0.0], [f32::MAX, 0.0, 0.0], 0xFFFF_FFFF, 2.0);

            let mut next_tick = live.clone().with_lines(vec![overflow_line]);
            next_tick.clock.as_mut().unwrap().tick = 31;
            assert_eq!(
                draw(game, lp, &next_tick, overflow_view),
                (Err(SceneError::BadView), 0)
            );
            assert_eq!(game.scene_tick("", 51), Some(30), "existing tick preserved");
            assert_eq!(
                game.scene_particles("", 51),
                particles_before,
                "existing particles preserved"
            );
            assert_eq!(game.client.live_scenes.0.borrow().len(), kept_before);

            let fresh_overflow = Scene::new(blocks.clone())
                .with_clock(SceneClock::new(52, 0, 0.0))
                .with_lines(vec![overflow_line]);
            assert_eq!(
                draw(game, lp, &fresh_overflow, overflow_view),
                (Err(SceneError::BadView), 0)
            );
            assert_eq!(game.scene_tick("", 52), None, "fresh scene not inserted");
            assert_eq!(game.client.live_scenes.0.borrow().len(), kept_before);

            // Annotation projection validation runs ahead of the mutable scene-table borrow.
            {
                let _held = game.client.live_scenes.0.borrow_mut();
                assert_eq!(
                    draw(game, lp, &next_tick, overflow_view),
                    (Err(SceneError::BadView), 0)
                );
            }

            // All four animating budget slots remain available on retry in the same frame.
            let retry_line = SceneLine::new([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0xFFFF_FFFF, 2.0);
            let mut retry_existing = live.with_lines(vec![retry_line]);
            retry_existing.clock.as_mut().unwrap().tick = 31;
            assert_eq!(draw(game, lp, &retry_existing, overflow_view).0, Ok(()));
            assert_eq!(game.scene_tick("", 51), Some(31));
            for id in 61..64 {
                let other = Scene::new(blocks.clone())
                    .with_clock(SceneClock::new(id, 0, 0.0))
                    .with_lines(vec![retry_line]);
                assert_eq!(
                    draw(game, lp, &other, overflow_view).0,
                    Ok(()),
                    "budget slot {id}"
                );
            }
        });
    });
}
