use crate::game::server_side::native_entity_refs::tests::with_client_game;
use std::sync::Arc;
use sunrise_client_gameplay::game::ClientGame;
use sunrise_client_gameplay::game::native_hooks::particle_count_tests::frame_scene;
use sunrise_client_render::gfx::ScreenshotRequest;
use sunrise_client_render::graphics::IrisCompat;
use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
use sunrise_gameplay_common::game::{Screen, tables::GameItems as _};
use sunrise_shaders::RenderLayer;
use sunrise_world::registry::BlockStateId;

const NAME: &str = "cut_layout::game::pack_layer_frame_tests::layer_rules_move_states_between_the_packs_terrain_programs";
const FLAT_NAME: &str = "cut_layout::game::pack_layer_frame_tests::layer_rules_move_states_between_the_packs_terrain_programs_with_flat_draws";
const SHADOW_NAME: &str = "cut_layout::game::pack_layer_frame_tests::layer_rules_move_states_between_the_packs_shadow_programs";
const FLAT_SHADOW_NAME: &str = "cut_layout::game::pack_layer_frame_tests::layer_rules_move_states_between_the_packs_shadow_programs_with_flat_draws";
const CASE: &str = "SUNRISE_PACK_LAYER_FRAME_CASE";

const VERTEX: &str = "#version 120\nvoid main() {\n    gl_Position = ftransform();\n}\n";
pub(super) const RED: [u8; 4] = [255, 0, 0, 255];
pub(super) const GREEN: [u8; 4] = [0, 255, 0, 255];

/// A fragment stage writing `rgb`, opaque: a pixel tells which program drew it.
fn fragment(rgb: &str) -> String {
    format!("#version 120\nvoid main() {{\n    gl_FragData[0] = vec4({rgb}, 1.0);\n}}\n")
}

fn write_pack(root: &std::path::Path, rules: &str) {
    write_files(
        root,
        &[
            ("block.properties", rules.into()),
            ("gbuffers_terrain.vsh", VERTEX.into()),
            ("gbuffers_terrain.fsh", fragment("1.0, 0.0, 0.0")),
            ("gbuffers_water.vsh", VERTEX.into()),
            ("gbuffers_water.fsh", fragment("0.0, 1.0, 0.0")),
        ],
    );
}

pub(super) fn write_files(root: &std::path::Path, files: &[(&str, String)]) {
    let shaders = root.join("shaders");
    std::fs::create_dir_all(&shaders).unwrap();
    for (name, text) in files {
        std::fs::write(shaders.join(name), text).unwrap();
    }
}

/// The frame's pixels, RGBA, and its width.
pub(super) fn drawn_frame(
    game: &mut ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> (Vec<u8>, usize) {
    game.client.renderer.0.as_mut().unwrap().screenshot = Some(ScreenshotRequest {
        path: "unused.png".into(),
        size: None,
        scaled: false,
        background: false,
    });
    game.render_with(
        lp,
        |renderer: &mut sunrise_client_render::gfx::Renderer, frame| renderer.render(frame, None),
    )
    .unwrap();
    let result = game
        .client
        .renderer
        .0
        .as_mut()
        .unwrap()
        .screenshot_result
        .take();
    let mut pending = result.unwrap().unwrap();
    let image = pending.image_mut();
    (std::mem::take(&mut image.rgba), image.width as usize)
}

pub(super) fn slabs_drawn(
    game: &mut ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> [[u8; 4]; 2] {
    let (pixels, width) = drawn_frame(game, lp);
    let height = pixels.len() / 4 / width;
    let at =
        |x: usize, y: usize| -> [u8; 4] { pixels[(y * width + x) * 4..][..4].try_into().unwrap() };
    [at(width / 2, height * 5 / 6), at(width / 2, height / 6)]
}

/// Meshes and uploads every section waiting, without drawing a frame (no pack is polled).
pub(super) fn settle(
    game: &mut ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) {
    let started = std::time::Instant::now();
    loop {
        game.client_update_world(lp);
        if !game.client.streaming.busy() && game.test_pending_uploads_empty() {
            return;
        }
        assert!(started.elapsed().as_secs() < 30, "sections still meshing");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The state of `name` with every `properties` pair.
pub(super) fn state(game: &ClientGame<'_>, name: &str, properties: &[(&str, &str)]) -> u32 {
    let registry = game.pack.assets.registry;
    (0..registry.len() as u32)
        .find(|&i| {
            registry.state(BlockStateId(i)).is_some_and(|s| {
                s.name == name
                    && properties
                        .iter()
                        .all(|(k, v)| s.properties.get(*k).map(String::as_str) == Some(*v))
            })
        })
        .unwrap()
}

fn slab(game: &ClientGame<'_>, name: &str, kind: &str) -> u32 {
    state(game, name, &[("type", kind), ("waterlogged", "false")])
}

/// Frames until the pack runs and every section meshed since it loaded is drawn.
pub(super) fn pack_frames<T>(
    game: &mut ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    read: fn(&mut ClientGame<'_>, &mut sunrise_client_gameplay::game::ClientTurn) -> T,
) -> T {
    for _ in 0..200 {
        drawn_frame(game, lp);
        settle(game, lp);
        if game.test_requested_shader_pack_running(lp) {
            return read(game, lp);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the pack never ran");
}

type Scene = (
    winit::event_loop::EventLoop<()>,
    sunrise_protocol::connection::ConnReader,
    sunrise_protocol::connection::ConnWriter,
);

fn scene(
    game: &mut ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    flat: bool,
) -> Option<Scene> {
    scene_of(game, lp, flat, |game| {
        [
            slab(game, "minecraft:oak_slab", "bottom"),
            slab(game, "minecraft:oak_slab", "top"),
        ]
    })
}

/// [`scene`] with the block states `blocks` gives north and south of the player.
pub(super) fn scene_of(
    game: &mut ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    flat: bool,
    blocks: impl FnOnce(&ClientGame<'_>) -> [u32; 2],
) -> Option<Scene> {
    let (reader, writer) = crate::game::remote::tests::connect_menu_test(game, lp);
    game.client.remote.as_mut().unwrap().logged_in = true;
    let event_loop = frame_scene(game, lp);
    if game
        .client
        .renderer
        .0
        .as_mut()
        .unwrap()
        .set_flat_draws(flat)
        .is_err()
    {
        return None;
    }

    sunrise_client_render::sprites::set_labpbr_maps(true);
    game.client.screen = Screen::Playing;
    game.client.chat_ui.hide_gui = true;
    game.client.screen_fx.vignette_brightness = 0.0;
    game.set_day_time(&lp.common.lv, 6000);
    lp.common.pl.pitch = 90.0;
    lp.common.pl.yaw = 0.0;
    game.client.view.fov_modifier = 1.0;
    game.client.view.old_fov_modifier = 1.0;
    let player = lp.common.pl.player.as_mut().unwrap();
    player.position = sunrise_core::geometry::Vec3::new(8.5, 64.0, 8.5);
    game.previous_position = player.position;
    let [bottom, top] = blocks(game);
    // The title screen's streamer is paused; a server's columns are never generated here.
    game.client.streaming.paused = false;
    game.client.streaming.remote = true;
    game.client.streaming.radius = 1;
    for cx in -1..=1 {
        for cz in -1..=1 {
            let mut chunk = sunrise_level::chunk::Chunk::empty(cx, cz);
            chunk.lit = true;
            if (cx, cz) == (0, 0) {
                chunk.set(8, 61, 7, bottom);
                chunk.set(8, 61, 9, top);
            }
            game.client
                .streaming
                .insert_remote(&mut lp.common.lv.world, chunk);
        }
    }
    settle(game, lp);
    Some((event_loop, reader, writer))
}

#[test]
#[ignore = "daily"]
fn layer_rules_move_states_between_the_packs_terrain_programs() {
    terrain_layer_rule_frames(NAME, false);
}

#[test]
#[ignore = "daily"]
fn layer_rules_move_states_between_the_packs_terrain_programs_with_flat_draws() {
    terrain_layer_rule_frames(FLAT_NAME, true);
}

fn terrain_layer_rule_frames(name: &str, flat: bool) {
    if run_fresh_cases(name, CASE, &[if flat { "flat" } else { "sections" }]) {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let pack = scratch.path().join("layers");
    write_pack(&pack, "layer.translucent=oak_slab:type=bottom\n");
    let other = scratch.path().join("cutout");
    write_pack(&other, "layer.cutout=oak_slab:type=bottom oak_log\n");
    let tagged = scratch.path().join("tagged");
    write_pack(&tagged, "layer.translucent=%slabs:type=bottom\n");
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let Some(_event_loop) = scene(game, lp, flat) else {
                sunrise_client_render::gfx::test_gpu::skip_or_fail(format_args!(
                    "{name}: this adapter has no flat section draws"
                ));
                return;
            };
            let bottom = slab(game, "minecraft:oak_slab", "bottom");
            let top = slab(game, "minecraft:oak_slab", "top");
            let native = slabs_drawn(game, lp);
            for pixel in native {
                assert!(pixel != RED && pixel != GREEN, "{native:?}");
            }

            let pack_name = pack.to_str().unwrap();
            // Skip Auto's scan; wait for the load worker so the next frame starts the pipeline build.
            game.client
                .settings
                .sunrise
                .set_iris_compat(pack_name, IrisCompat::Off);
            game.client.settings.sunrise.shader_pack = pack_name.to_owned();
            drawn_frame(game, lp);
            game.test_wait_shader_pack_load();
            drawn_frame(game, lp);
            assert!(game.client.pack_ids.is_some(), "the pack loads");
            settle(game, lp);
            assert!(
                game.client
                    .renderer
                    .0
                    .as_ref()
                    .unwrap()
                    .shader_pack_kind()
                    .is_none(),
                "the sections were uploaded while the pack was pending"
            );
            assert_eq!(
                pack_frames(game, lp, slabs_drawn),
                [GREEN, RED],
                "the bottom slab blended by gbuffers_water"
            );
            let overrides = &game.client.streaming.layer_overrides;
            assert_eq!(overrides[bottom as usize], Some(RenderLayer::Translucent));
            assert_eq!(overrides[top as usize], None);

            // Reloaded with the other state named.
            write_pack(&pack, "layer.translucent=oak_slab:type=top\n");
            game.test_open_shader_options();
            game.test_save_shader_options();
            assert_eq!(
                pack_frames(game, lp, slabs_drawn),
                [RED, GREEN],
                "reloaded: the rules swapped"
            );

            // Another pack: cut out, both drawn by gbuffers_terrain; the oak log keeps its layer.
            game.client.settings.sunrise.shader_pack = other.to_str().unwrap().to_owned();
            assert_eq!(
                pack_frames(game, lp, slabs_drawn),
                [RED, RED],
                "cutout stays in gbuffers_terrain"
            );
            let log = state(game, "minecraft:oak_log", &[("axis", "y")]);
            let overrides = &game.client.streaming.layer_overrides;
            assert_eq!(overrides[bottom as usize], Some(RenderLayer::Cutout));
            assert_eq!(overrides[log as usize], None, "a full opaque cube");

            // A tag's rule, then the world's tags without oak slabs in `minecraft:slabs`.
            game.client.settings.sunrise.shader_pack = tagged.to_str().unwrap().to_owned();
            assert_eq!(
                pack_frames(game, lp, slabs_drawn),
                [GREEN, RED],
                "through %slabs"
            );
            let mut items = game.items().clone();
            items
                .block_tags
                .get_mut("minecraft:slabs")
                .unwrap()
                .remove("minecraft:oak_slab");
            items.rebuild_block_tag_flags(items.block_state_names());
            game.server_items = Some(Arc::new(items));
            assert_eq!(
                pack_frames(game, lp, slabs_drawn),
                [RED, RED],
                "the tags changed"
            );
            let birch = slab(game, "minecraft:birch_slab", "bottom");
            let overrides = &game.client.streaming.layer_overrides;
            assert_eq!(overrides[bottom as usize], None);
            assert_eq!(
                overrides[birch as usize],
                Some(RenderLayer::Translucent),
                "the tag's other slabs still move"
            );

            game.client.settings.sunrise.shader_pack = String::new();
            drawn_frame(game, lp);
            settle(game, lp);
            drawn_frame(game, lp);
            assert!(game.client.streaming.layer_overrides.is_empty());
            settle(game, lp);
            assert_eq!(slabs_drawn(game, lp), native);
        });
    });
}

fn shadow_drawn(
    game: &mut ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> [u8; 4] {
    let (pixels, width) = drawn_frame(game, lp);
    let height = pixels.len() / 4 / width;
    pixels[(height / 2 * width) * 4..][..4].try_into().unwrap()
}

#[test]
#[ignore = "daily"]
fn layer_rules_move_states_between_the_packs_shadow_programs() {
    shadow_layer_rule_frames(SHADOW_NAME, false);
}

#[test]
#[ignore = "daily"]
fn layer_rules_move_states_between_the_packs_shadow_programs_with_flat_draws() {
    shadow_layer_rule_frames(FLAT_SHADOW_NAME, true);
}

fn shadow_layer_rule_frames(name: &str, flat: bool) {
    if run_fresh_cases(name, CASE, &[if flat { "flat" } else { "sections" }]) {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let final_fsh = "#version 120\n\
        const int shadowMapResolution = 64;\nconst float shadowDistance = 16.0;\n\
        uniform sampler2D shadowcolor0;\nvoid main() {\n    vec2 found = vec2(0.0);\n\
        if (gl_FragCoord.x < 1.0) {\n        for (int y = 0; y < 64; y++) {\n\
        for (int x = 0; x < 64; x++) {\n\
        vec4 c = texture2D(shadowcolor0, (vec2(x, y) + 0.5) / 64.0);\n\
        if (c == vec4(1.0, 0.0, 0.0, 1.0)) found.x = 1.0;\n\
        if (c == vec4(0.0, 1.0, 0.0, 1.0)) found.y = 1.0;\n        }\n        }\n    }\n\
        gl_FragData[0] = vec4(found, 0.0, 1.0);\n}\n";
    let packs = [
        ("none", "block.5=stone\n"),
        ("bottom", "layer.translucent=oak_slab:type=bottom\n"),
        ("both", "layer.translucent=oak_slab\n"),
    ]
    .map(|(name, rules)| {
        let root = scratch.path().join(name);
        write_files(
            &root,
            &[
                ("block.properties", rules.into()),
                ("shadow.vsh", VERTEX.into()),
                ("shadow.fsh", fragment("1.0, 0.0, 0.0")),
                ("shadow_water.vsh", VERTEX.into()),
                ("shadow_water.fsh", fragment("0.0, 1.0, 0.0")),
                ("shadow_entities.vsh", VERTEX.into()),
                ("shadow_entities.fsh", fragment("0.0, 0.0, 1.0")),
                ("shadow_block.vsh", VERTEX.into()),
                ("shadow_block.fsh", fragment("0.0, 0.0, 1.0")),
                (
                    "final.vsh",
                    "#version 120\nvoid main() { gl_Position = ftransform(); }\n".into(),
                ),
                ("final.fsh", final_fsh.into()),
            ],
        );
        root
    });
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let Some(_event_loop) = scene(game, lp, flat) else {
                sunrise_client_render::gfx::test_gpu::skip_or_fail(format_args!(
                    "{name}: this adapter has no flat section draws"
                ));
                return;
            };
            let expected = [[255, 0, 0, 255], [255, 255, 0, 255], [0, 255, 0, 255]];
            for (root, expected) in packs.iter().zip(expected) {
                game.client.settings.sunrise.shader_pack = root.to_str().unwrap().to_owned();
                assert_eq!(
                    pack_frames(game, lp, shadow_drawn),
                    expected,
                    "{}",
                    root.display()
                );
            }
        })
    });
}
