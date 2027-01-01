use super::native_entity_refs::tests::with_client_game;
use super::native_shaders::{
    PackValidation, RefusalSignature, RefusedCheck, fingerprint, outcome, read_chosen_sidecar,
    remember_outcome,
};
use super::shader_packs::settle_shader_pack;
use crate::game::native_hooks::particle_count_tests::frame_scene;
use crate::game::{ClientGame, ClientTurn};
use std::path::Path;
use sunrise_client_render::gfx::{Renderer, ShaderPackBuildTestMode};
use sunrise_client_render::graphics::IrisCompat;
use sunrise_client_render::mesher::{SectionMesh, TerrainSource, TerrainVertex};
use sunrise_gameplay_common::game::clocks::ClockId;
use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases_with_env;
use sunrise_gameplay_common::game::{CommonLevel, Dim};
use sunrise_mod_package::mod_list::{Installed, NativePage};
use sunrise_shaders::{RenderLayer, Tonemap};

const NAME: &str = "game::client_side::shader_pack_load_tests::async_shader_pack_lifecycle";
const CASE: &str = "SUNRISE_SHADER_PACK_LOAD_CASE";
const HDR_CASES: &[&str] = &["hdr", "memo-refused", "refused-retry-inputs"];
const CASES: &[&str] = &[
    "switch",
    "immediate",
    "cancel-build",
    "cancel-building-event",
    "refuse-build",
    "gpu-spawn-failure",
    "open-failure",
    "unsupported",
    "load-fail",
    "load-panic",
    "load-spawn-failure",
    "off",
    "late-failure",
    "cancel-world",
    "cancel-resources",
    "cancel-options",
    "cancel-mods",
    "cancel-renderer",
    "dimensions",
    "unread-readme",
    "stale-edit",
    "stale-build",
    "refresh-readme-vs-edit",
];

const VERTEX: &str = "#version 120\n#define TEST_AO\n#ifdef TEST_AO\n#endif\nvarying vec4 glcolor;\nvoid main() {\n    gl_Position = ftransform();\n    glcolor = gl_Color;\n}\n";
const FRAGMENT: &str =
    "#version 120\nvarying vec4 glcolor;\nvoid main() {\n    gl_FragData[0] = glcolor;\n}\n";
const FINAL_VSH: &str = "#version 120\nvoid main() {\n    gl_Position = ftransform();\n}\n";
const FINAL_FSH: &str = "#version 120\nvoid main() {\n    gl_FragColor = vec4(1.0);\n}\n";

type Layout = (bool, bool, bool, bool);

fn write_programs(folder: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("gbuffers_terrain.vsh"), VERTEX).unwrap();
    std::fs::write(folder.join("gbuffers_terrain.fsh"), FRAGMENT).unwrap();
}

fn write_ids(shaders: &Path, id: i32) {
    for (file, body) in [
        (
            "block.properties",
            format!("block.{id}=stone\nlayer.translucent=oak_slab:type=bottom\n"),
        ),
        ("item.properties", format!("item.{id}=stick\n")),
        ("entity.properties", format!("entity.{id}=zombie\n")),
    ] {
        std::fs::write(shaders.join(file), body).unwrap();
    }
}

fn write_pack(pack: &Path, id: i32, properties: &str) {
    let shaders = pack.join("shaders");
    write_programs(&shaders);
    std::fs::write(shaders.join("shaders.properties"), properties).unwrap();
    write_ids(&shaders, id);
}

fn frame(game: &mut ClientGame<'_>, lp: &mut ClientTurn) {
    let camera = glam::DVec3::new(0.5, 65.5, 0.5);
    game.shader_pack_inputs(lp, camera, camera, 0.0, &Default::default());
}

fn pick(game: &mut ClientGame<'_>, path: &Path) {
    game.client.settings.sunrise.shader_pack = path.to_str().unwrap().to_owned();
}

fn assert_pick(game: &ClientGame<'_>, path: &Path) {
    assert_eq!(
        game.client.settings.sunrise.shader_pack,
        path.to_str().unwrap()
    );
}

fn auto_outcome(path: &Path) -> Option<bool> {
    outcome(path, IrisCompat::Auto)
}

fn set_dim(lp: &mut ClientTurn, dim: Dim) {
    CommonLevel::replace_lifetime_for_test(&mut lp.common.lv, dim, ClockId::OVERWORLD);
}

fn extra_dim(name: &str) -> Dim {
    Dim::Extra(mod_api::__private::dimension_key(name))
}

fn renderer<'a>(game: &'a ClientGame<'_>) -> &'a Renderer {
    game.client.renderer.0.as_deref().unwrap()
}

fn renderer_mut<'a>(game: &'a mut ClientGame<'_>) -> &'a mut Renderer {
    game.client.renderer.0.as_deref_mut().unwrap()
}

fn layout(game: &ClientGame<'_>) -> Layout {
    renderer(game).shader_pack_section_layout()
}

fn stone_state(game: &ClientGame<'_>) -> u32 {
    game.common
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap()
        .0
}

fn assert_stone_id(game: &ClientGame<'_>, expected: Option<i32>) {
    assert_eq!(
        renderer(game).pack_block_id_for_test(stone_state(game)),
        expected
    );
}

fn assert_boundary(game: &ClientGame<'_>, expected: Option<(i32, bool)>, notices: u64) {
    let ids = game.client.pack_ids.as_ref();
    let st = &game.client.streaming;
    assert_eq!(ids.is_some(), expected.is_some());
    assert_eq!(st.shader_pack, expected.is_some());
    assert_eq!(st.shader_pack_lighting, expected.is_some());
    assert_eq!(st.separate_ao, expected.is_some_and(|(_, ao)| ao));
    if let Some((id, ao)) = expected {
        let ids = ids.expect("a translated pack publishes ids");
        assert_eq!(ids.block_state_id(stone_state(game) as usize), Some(id));
        assert_eq!(ids.named.items.get("minecraft:stick"), Some(&id));
        assert_eq!(ids.named.entities.get("minecraft:zombie"), Some(&id));
        assert_eq!(ids.separate_ao, ao);
        assert!(st.layer_overrides.contains(&Some(RenderLayer::Translucent)));
    } else {
        assert!(st.layer_overrides.is_empty());
    }
    assert_eq!(game.client.chat_ui.chat.received, notices);
}

fn finish_load(
    game: &mut ClientGame<'_>,
    lp: &mut ClientTurn,
    expected: (i32, bool),
    notices: u64,
) {
    game.test_wait_shader_pack_load();
    let watch = renderer(game).pack_build_watch();
    watch.hold();
    frame(game, lp);
    assert_boundary(game, Some(expected), notices);
    let building = layout(game);
    assert!(renderer(game).shader_pack_build_pending());
    assert_eq!(renderer(game).shader_pack_kind(), None);
    assert_stone_id(game, Some(expected.0));
    watch.release();
    renderer_mut(game).wait_shader_pack_build_for_test();
    assert_boundary(game, Some(expected), notices);
    assert_eq!(layout(game), building);
    frame(game, lp);
    assert!(!game.test_requested_shader_pack_running(lp));
    game.test_wait_shader_pack_load();
    frame(game, lp);
    assert_boundary(game, Some(expected), notices);
    assert!(game.test_requested_shader_pack_running(lp));
    assert_eq!(renderer(game).shader_pack_kind(), Some("iris"));
    assert_stone_id(game, Some(expected.0));
    assert_eq!(layout(game), building);
    assert_eq!(
        auto_outcome(Path::new(&game.client.settings.sunrise.shader_pack)),
        Some(true)
    );
}

fn upload_test_section(game: &mut ClientGame<'_>) {
    let mut mesh = SectionMesh::default();
    mesh.solid.extend(
        [[0., 1., 0.], [0., 1., 1.], [1., 1., 1.], [1., 1., 0.]]
            .into_iter()
            .zip([[0., 0.], [0., 1.], [1., 1.], [1., 0.]])
            .map(|(pos, uv)| TerrainVertex::new(pos, uv, 0, u32::MAX, 0xf0f0)),
    );
    mesh.solid_sources
        .push(TerrainSource::new(stone_state(game), [0, 0, 0], 0, false));
    mesh.sort_solid();
    renderer_mut(game).upload((0, 4, 0), &mesh);
    assert_eq!(renderer(game).resident_sections(), 1);
}

fn assert_running_a(game: &ClientGame<'_>, old_layout: Layout, revision: u64, notices: u64) {
    assert_boundary(game, Some((41, true)), notices);
    assert_eq!(layout(game), old_layout);
    assert_eq!(renderer(game).block_entity_revision(), revision);
    assert_eq!(renderer(game).shader_pack_kind(), Some("iris"));
    assert_stone_id(game, Some(41));
}

fn assert_stopped(game: &ClientGame<'_>, vanilla: Layout, notices: u64) {
    assert_boundary(game, None, notices);
    assert_eq!(layout(game), vanilla);
    assert!(!game.client.native_shaders.translation.is_loading());
    assert_eq!(renderer(game).shader_pack_kind(), None);
    assert_stone_id(game, None);
    assert!(game.client.native_shaders.running.is_empty());
    assert!(game.client.streaming.translucent_layers.is_empty());
}

fn notify_mods_changed(game: &mut ClientGame<'_>) {
    let r = game.client.renderer.0.as_deref_mut();
    game.client.native_shaders.translation.mods_changed(r);
}

fn run_validate_cases(game: &mut ClientGame<'_>, lp: &mut ClientTurn, case: &str, a: &Path) {
    let shaders = a.join("shaders");
    std::fs::write(a.join("README.md"), "root readme before\n").unwrap();
    std::fs::write(shaders.join("README.md"), "shaders readme before\n").unwrap();
    std::fs::write(shaders.join("final.vsh"), FINAL_VSH).unwrap();
    std::fs::write(shaders.join("final.fsh"), FINAL_FSH).unwrap();
    let notices = game.client.chat_ui.chat.received;
    pick(game, a);
    if case == "stale-build" {
        frame(game, lp);
        game.test_wait_shader_pack_load();
        let watch = renderer(game).pack_build_watch();
        watch.hold();
        frame(game, lp);
        assert_boundary(game, Some((41, true)), notices);
        assert!(renderer(game).shader_pack_build_pending());
        std::fs::write(
            shaders.join("final.fsh"),
            "#version 120\nvoid main() {\n    gl_FragColor = vec4(0.25, 0.25, 0.25, 1.0);\n}\n",
        )
        .unwrap();
        write_ids(&shaders, 99);
        watch.release();
        renderer_mut(game).wait_shader_pack_build_for_test();
        frame(game, lp);
        assert!(!game.test_requested_shader_pack_running(lp));
        assert_eq!(renderer(game).shader_pack_kind(), None);
        game.test_wait_shader_pack_load();
        frame(game, lp);
        assert_boundary(game, None, notices);
        assert!(!renderer(game).shader_pack_build_pending());
        assert!(game.client.native_shaders.translation.is_loading());
        finish_load(game, lp, (99, true), notices);
        assert_pick(game, a);
        return;
    }
    let gate = game.test_block_next_shader_pack_before_validate();
    frame(game, lp);
    gate.wait_entered();
    if case == "unread-readme" {
        std::fs::write(a.join("README.md"), "edited root readme while paused\n").unwrap();
        std::fs::write(
            shaders.join("README.md"),
            "edited shaders readme while paused\n",
        )
        .unwrap();
        gate.release();
        finish_load(game, lp, (41, true), notices);
        assert_pick(game, a);
        return;
    }
    std::fs::write(
        shaders.join("final.fsh"),
        "#version 120\nvoid main() {\n    gl_FragColor = vec4(0.5, 0.5, 0.5, 1.0);\n}\n",
    )
    .unwrap();
    write_ids(&shaders, 88);
    gate.release();
    game.test_wait_shader_pack_load();
    frame(game, lp);
    // Stale read files trigger a retry instead of handing off stale outputs.
    assert!(!renderer(game).shader_pack_build_pending());
    assert!(game.client.native_shaders.translation.is_loading());
    finish_load(game, lp, (88, true), notices);
    assert_pick(game, a);
}

fn try_failure_case(
    game: &mut ClientGame<'_>,
    lp: &mut ClientTurn,
    case: &str,
    a: &Path,
    b: &Path,
    vanilla: Layout,
    notices: u64,
) -> bool {
    match case {
        "open-failure" | "memo-refused" | "unsupported" => {
            pick(game, b);
            let (clear_pick, remembered) = match case {
                "open-failure" => {
                    std::fs::remove_dir_all(b).unwrap();
                    (false, Some(false))
                }
                "memo-refused" => {
                    let selected = b.to_str().unwrap();
                    let chosen_path =
                        ClientGame::shader_packs_dir().join(sunrise_shaders::chosen_file(selected));
                    let (_, chosen_stamp, chosen_hash) = read_chosen_sidecar(&chosen_path).unwrap();
                    let (_, gpu) = renderer(game).prepare_pack_atlases();
                    let mut mod_programs = gpu.mod_program_names();
                    mod_programs.sort();
                    let sig = RefusalSignature {
                        iris_compat: IrisCompat::Auto,
                        dimension_id: "minecraft:overworld",
                        legacy_dimension: 0,
                        served_hdr: None,
                        chosen_hash,
                        mod_programs,
                        renderer_layout: renderer(game).shader_pack_input_layout(),
                        base_macros: gpu.base_macros().clone(),
                    };
                    remember_outcome(
                        b,
                        PackValidation {
                            path: b.to_path_buf(),
                            check: RefusedCheck::Hash(fingerprint(b)),
                            chosen_path,
                            chosen_stamp,
                        },
                        Some(sig),
                        IrisCompat::Auto,
                        false,
                    );
                    (false, Some(false))
                }
                _ => {
                    std::fs::write(b.join("sunrise-shaders.toml"), "").unwrap();
                    (true, None)
                }
            };
            frame(game, lp);
            game.test_wait_shader_pack_load();
            frame(game, lp);
            assert_stopped(game, vanilla, notices + u64::from(clear_pick));
            assert_eq!(auto_outcome(b), remembered);
            if clear_pick {
                assert!(game.client.settings.sunrise.shader_pack.is_empty());
            } else {
                assert_pick(game, b);
            }
            frame(game, lp);
            assert_stopped(game, vanilla, notices + u64::from(clear_pick));
            true
        }
        "load-spawn-failure" => {
            pick(game, b);
            game.test_fail_next_shader_pack_spawn();
            frame(game, lp);
            assert_stopped(game, vanilla, notices);
            assert_eq!(auto_outcome(b), None);
            assert_pick(game, b);
            frame(game, lp);
            assert_stopped(game, vanilla, notices);
            true
        }
        "load-fail" | "load-panic" => {
            pick(game, b);
            let gate = game.test_block_next_shader_pack_load();
            frame(game, lp);
            gate.wait_entered();
            if case == "load-fail" {
                gate.fail();
            } else {
                gate.panic();
            }
            game.test_wait_shader_pack_load();
            frame(game, lp);
            assert_stopped(game, vanilla, notices + 1);
            if case == "load-panic" {
                set_dim(lp, Dim::Nether);
            }
            frame(game, lp);
            assert_stopped(game, vanilla, notices + 1);
            assert_eq!(auto_outcome(a), Some(true));
            assert_eq!(auto_outcome(b), Some(false));
            assert!(game.client.settings.sunrise.shader_pack.is_empty());
            true
        }
        "refuse-build" | "gpu-spawn-failure" => {
            pick(game, b);
            let refused = case == "refuse-build";
            let mode = if refused {
                ShaderPackBuildTestMode::Refuse
            } else {
                ShaderPackBuildTestMode::SpawnFailure
            };
            renderer_mut(game).set_shader_pack_build_test_mode(mode);
            if !refused {
                game.set_translucent_layers(lp, vec![true]);
            }
            frame(game, lp);
            game.test_wait_shader_pack_load();
            frame(game, lp);
            assert_stopped(game, vanilla, notices + u64::from(refused));
            assert_eq!(auto_outcome(b), refused.then_some(false));
            if refused {
                assert!(game.client.settings.sunrise.shader_pack.is_empty());
            } else {
                assert_pick(game, b);
            }
            frame(game, lp);
            assert_stopped(game, vanilla, notices + u64::from(refused));
            true
        }
        "refused-retry-inputs" => {
            pick(game, b);
            renderer_mut(game).set_shader_pack_build_test_mode(ShaderPackBuildTestMode::Refuse);
            frame(game, lp);
            game.test_wait_shader_pack_load();
            frame(game, lp);
            assert_stopped(game, vanilla, notices + 1);
            assert_eq!(auto_outcome(b), Some(false));
            let loads = renderer(game).test_hooks.pack_loads;
            pick(game, b);
            frame(game, lp);
            game.test_wait_shader_pack_load();
            frame(game, lp);
            assert_eq!(renderer(game).test_hooks.pack_loads, loads);
            assert_stopped(game, vanilla, notices + 1);
            set_dim(lp, Dim::Nether);
            frame(game, lp);
            finish_load(game, lp, (72, true), notices + 1);
            assert_eq!(renderer(game).test_hooks.pack_loads, loads + 1);
            set_dim(lp, Dim::Overworld);
            renderer_mut(game).set_shader_pack_build_test_mode(ShaderPackBuildTestMode::Refuse);
            frame(game, lp);
            game.test_wait_shader_pack_load();
            frame(game, lp);
            assert_stopped(game, vanilla, notices + 2);
            assert_eq!(auto_outcome(b), Some(false));
            pick(game, b);
            game.test_open_shader_options();
            game.client
                .settings
                .shader_options
                .as_mut()
                .unwrap()
                .chosen
                .insert("TEST_AO".into(), "false".into());
            game.test_save_shader_options();
            frame(game, lp);
            finish_load(game, lp, (72, false), notices + 2);
            true
        }
        _ => false,
    }
}

#[test]
#[ignore = "daily"]
fn async_shader_pack_lifecycle() {
    if std::env::var_os(CASE).is_none() {
        run_fresh_cases_with_env(NAME, CASE, HDR_CASES, 1, &[("SUNRISE_HDR_FRAME", "float")]);
        run_fresh_cases_with_env(NAME, CASE, CASES, 1, &[]);
        return;
    }
    let case = std::env::var(CASE).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let (a, b, c) = (
        scratch.path().join("native-first"),
        scratch.path().join("native-second"),
        scratch.path().join("third"),
    );
    write_pack(&a, 41, "separateAo = true\n");
    write_pack(&b, 72, "separateAo = false\nbufferObject.0 = 64\n");
    if case == "hdr" {
        write_pack(&a, 41, "separateAo = true\nsunrise.hdr = true\n");
        write_pack(
            &b,
            72,
            "separateAo = false\nsunrise.hdr = true\nsunrise.hdr.tonemap = sunrise\n",
        );
    } else if matches!(case.as_str(), "late-failure" | "cancel-building-event") {
        write_pack(&c, 93, "separateAo = false\n");
    } else if case == "refused-retry-inputs" {
        std::fs::write(
            b.join("shaders/shaders.properties"),
            "#ifdef TEST_AO\nseparateAo = true\n#else\nseparateAo = false\n#endif\n",
        )
        .unwrap();
    } else if case == "cancel-options" {
        std::fs::write(
            a.join("shaders/shaders.properties"),
            "#ifdef TEST_AO\nseparateAo = true\n#else\nseparateAo = false\n#endif\n",
        )
        .unwrap();
    } else if case == "dimensions" {
        let shaders = a.join("shaders");
        std::fs::write(
            shaders.join("dimension.properties"),
            "dimension.first = test:first\ndimension.second = test:second\n",
        )
        .unwrap();
        write_programs(&shaders.join("first"));
        write_programs(&shaders.join("second"));
    }

    with_client_game(|game| {
        game.with_here(|game, lp| {
            sunrise_client::sprites::set_labpbr_maps(true);
            let _event_loop = frame_scene(game, lp);
            renderer_mut(game).set_flat_draws(false).unwrap();
            renderer_mut(game).set_packed_layout(true);
            frame(game, lp);
            let notices = game.client.chat_ui.chat.received;
            let vanilla = layout(game);
            assert_boundary(game, None, notices);

            if matches!(case.as_str(), "unread-readme" | "stale-edit" | "stale-build") {
                run_validate_cases(game, lp, &case, &a);
                return;
            }
            if case == "refresh-readme-vs-edit" {
                let shaders = a.join("shaders");
                std::fs::write(a.join("README.md"), "root before\n").unwrap();
                std::fs::write(shaders.join("README.md"), "shaders before\n").unwrap();
                std::fs::write(shaders.join("final.vsh"), FINAL_VSH).unwrap();
                std::fs::write(shaders.join("final.fsh"), FINAL_FSH).unwrap();
            }
            if case == "dimensions" {
                set_dim(lp, extra_dim("test:first"));
            }
            if case == "cancel-mods" {
                game.client.settings.mods.installed.push(Installed {
                    id: "second".into(),
                    title: "Second".into(),
                    description: String::new(),
                    problem: None,
                    dev: false,
                    native: Some(NativePage::default()),
                });
            }

            pick(game, &a);
            if case == "immediate" {
                renderer_mut(game)
                    .set_shader_pack_build_test_mode(ShaderPackBuildTestMode::Immediate);
                frame(game, lp);
                assert_boundary(game, None, notices);
                assert_eq!(layout(game), vanilla);
                assert!(game.client.native_shaders.translation.is_loading());
                assert!(!renderer(game).shader_pack_build_pending());
                game.test_wait_shader_pack_load();
                frame(game, lp);
                assert_boundary(game, Some((41, true)), notices);
                assert!(game.test_requested_shader_pack_running(lp));
                assert_eq!(renderer(game).shader_pack_kind(), Some("iris"));
                assert_stone_id(game, Some(41));
                assert_eq!(auto_outcome(&a), Some(true));
                return;
            }
            if case == "hdr" {
                settle_shader_pack(game, lp, (0, Some(Tonemap::Pack)));
                assert_eq!(renderer(game).pack_hdr, Some(Tonemap::Pack));
            } else {
                let gate = game.test_block_next_shader_pack_load();
                frame(game, lp);
                gate.wait_entered();
                assert!(game.client.native_shaders.translation.is_loading());
                assert_boundary(game, None, notices);
                assert_eq!(layout(game), vanilla);
                gate.release();
                finish_load(game, lp, (41, true), notices);
            }

            let old_layout = layout(game);
            assert_ne!(old_layout, vanilla);
            upload_test_section(game);
            let old_inputs = renderer(game).shader_pack_inputs_for_test();
            let old_revision = renderer(game).block_entity_revision();
            assert!(old_inputs.0 && old_inputs.1 == Some(true));
            if try_failure_case(game, lp, &case, &a, &b, vanilla, notices) {
                return;
            }
            if case == "refresh-readme-vs-edit" {
                let loads = renderer(game).test_hooks.pack_loads;
                let shaders = a.join("shaders");
                std::fs::write(a.join("README.md"), "edited root readme\n").unwrap();
                std::fs::write(shaders.join("README.md"), "edited shaders readme\n").unwrap();
                game.client.native_shaders.pick_hdr.get_mut().forget();
                let r = game.client.renderer.0.as_deref_mut();
                game.client.native_shaders.translation.pack_files_changed(r);
                frame(game, lp);
                game.test_wait_shader_pack_load();
                frame(game, lp);
                assert!(game.test_requested_shader_pack_running(lp));
                assert_eq!(renderer(game).test_hooks.pack_loads, loads);
                assert_running_a(game, old_layout, old_revision, notices);
                std::fs::write(
                    shaders.join("final.fsh"),
                    "#version 120\nvoid main() {\n    gl_FragColor = vec4(0.4, 0.4, 0.4, 1.0);\n}\n",
                )
                .unwrap();
                write_ids(&shaders, 84);
                game.client.native_shaders.pick_hdr.get_mut().forget();
                let r = game.client.renderer.0.as_deref_mut();
                game.client.native_shaders.translation.pack_files_changed(r);
                frame(game, lp);
                game.test_wait_shader_pack_load();
                frame(game, lp);
                assert!(game.client.native_shaders.translation.is_loading());
                finish_load(game, lp, (84, true), notices);
                assert_eq!(renderer(game).test_hooks.pack_loads, loads + 1);
                std::fs::write(
                    shaders.join("final.fsh"),
                    "#version 120\nvoid main() {\n    gl_FragColor = vec4(0.6, 0.6, 0.6, 1.0); // auto\n}\n",
                )
                .unwrap();
                write_ids(&shaders, 105);
                std::thread::sleep(std::time::Duration::from_millis(1100));
                frame(game, lp);
                assert!(!game.test_requested_shader_pack_running(lp));
                assert!(!game.client.native_shaders.translation.is_loading());
                game.test_wait_shader_pack_load();
                frame(game, lp);
                assert!(game.client.native_shaders.translation.is_loading());
                finish_load(game, lp, (105, true), notices);
                assert_eq!(renderer(game).test_hooks.pack_loads, loads + 2);
                return;
            }

            let target = if matches!(case.as_str(), "cancel-options" | "dimensions") {
                &a
            } else {
                &b
            };
            pick(game, target);
            if case == "dimensions" {
                set_dim(lp, extra_dim("test:second"));
            } else if case == "cancel-options" {
                let r = game.client.renderer.0.as_deref_mut();
                game.client.native_shaders.translation.pick_changed(r);
            }

            let next = game.test_block_next_shader_pack_load();
            frame(game, lp);
            next.wait_entered();
            assert_running_a(game, old_layout, old_revision, notices);
            assert_eq!(renderer(game).resident_sections(), 1);
            assert_eq!(renderer(game).shader_pack_inputs_for_test(), old_inputs);
            assert_eq!(game.client.native_shaders.running, a.to_str().unwrap());

            match case.as_str() {
                "switch" | "dimensions" => {
                    next.release();
                    let expected = if case == "dimensions" {
                        (41, true)
                    } else {
                        (72, false)
                    };
                    finish_load(game, lp, expected, notices);
                    let inputs = renderer(game).shader_pack_inputs_for_test();
                    assert_eq!(inputs.0, expected.1);
                    assert_eq!(inputs.1, Some(expected.1));
                    assert_eq!(inputs.3.buffer_objects, u32::from(case == "switch"));
                }
                "hdr" => {
                    assert_eq!(renderer(game).pack_hdr, Some(Tonemap::Pack));
                    next.release();
                    game.test_wait_shader_pack_load();
                    frame(game, lp);
                    assert_eq!(renderer(game).pack_hdr, Some(Tonemap::Sunrise));
                    settle_shader_pack(game, lp, (0, Some(Tonemap::Sunrise)));
                    assert_boundary(game, Some((72, false)), notices);
                    assert_eq!(renderer(game).shader_pack_kind(), Some("iris"));
                    assert_eq!(auto_outcome(&b), Some(true));
                }
                "cancel-build" => {
                    let watch = renderer(game).pack_build_watch();
                    watch.hold();
                    next.release();
                    game.test_wait_shader_pack_load();
                    frame(game, lp);
                    assert_boundary(game, Some((72, false)), notices);
                    assert!(renderer(game).shader_pack_build_pending());
                    assert_stone_id(game, Some(72));
                    game.set_translucent_layers(lp, vec![true]);
                    assert_eq!(*game.client.streaming.translucent_layers, [true]);
                    game.client.settings.sunrise.shader_pack.clear();
                    frame(game, lp);
                    watch.release();
                    assert_stopped(game, vanilla, notices);
                    assert_eq!(auto_outcome(&b), None);
                    assert!(game.client.settings.sunrise.shader_pack.is_empty());
                }
                "cancel-building-event" => {
                    let watch = renderer(game).pack_build_watch();
                    watch.hold();
                    next.release();
                    game.test_wait_shader_pack_load();
                    frame(game, lp);
                    assert_boundary(game, Some((72, false)), notices);
                    assert!(renderer(game).shader_pack_build_pending());
                    pick(game, &c);
                    let r = game.client.renderer.0.as_deref_mut();
                    game.client.native_shaders.translation.pick_changed(r);
                    let gate = game.test_block_next_shader_pack_load();
                    frame(game, lp);
                    gate.wait_entered();
                    assert_boundary(game, None, notices);
                    assert_eq!(renderer(game).shader_pack_kind(), None);
                    gate.release();
                    game.test_wait_shader_pack_load();
                    frame(game, lp);
                    assert_boundary(game, Some((93, false)), notices);
                    assert!(renderer(game).shader_pack_build_pending());
                    game.reset_client_world(lp, 1);
                    let gate2 = game.test_block_next_shader_pack_load();
                    frame(game, lp);
                    gate2.wait_entered();
                    assert_boundary(game, None, notices);
                    assert_eq!(renderer(game).shader_pack_kind(), None);
                    watch.release();
                    gate2.release();
                    finish_load(game, lp, (93, false), notices);
                }
                "off" | "cancel-mods" => {
                    if case == "off" {
                        game.client.settings.sunrise.shader_pack.clear();
                    } else {
                        game.client.settings.mods.disabled.insert("second".into());
                        notify_mods_changed(game);
                    }
                    frame(game, lp);
                    assert_stopped(game, vanilla, notices);
                    next.fail();
                    game.test_wait_shader_pack_load();
                    frame(game, lp);
                    assert_stopped(game, vanilla, notices);
                    assert_eq!(auto_outcome(&b), None);
                    if case == "cancel-mods" {
                        assert_pick(game, &b);
                        game.client.settings.mods.disabled.remove("second");
                        notify_mods_changed(game);
                        frame(game, lp);
                        finish_load(game, lp, (72, false), notices);
                    }
                }
                "late-failure" => {
                    pick(game, &c);
                    frame(game, lp);
                    assert_running_a(game, old_layout, old_revision, notices);
                    next.fail();
                    game.test_wait_shader_pack_load();
                    assert_eq!(auto_outcome(&b), None);
                    assert_pick(game, &c);
                    finish_load(game, lp, (93, false), notices);
                }
                "cancel-world" => {
                    game.reset_client_world(lp, 1);
                    next.fail();
                    game.test_wait_shader_pack_load();
                    assert_running_a(game, old_layout, old_revision, notices);
                    assert_eq!(auto_outcome(&b), None);
                    frame(game, lp);
                    finish_load(game, lp, (72, false), notices);
                }
                "cancel-resources" => {
                    game.reload_packs(lp);
                    frame(game, lp);
                    assert_running_a(game, old_layout, old_revision, notices);
                    next.fail();
                    let mut reload = game
                        .client
                        .pack_reload
                        .0
                        .take()
                        .expect("resource reload started");
                    let staged = reload.handle.take().unwrap().join().unwrap().unwrap();
                    game.apply_staged_pack(lp, staged).unwrap();
                    game.test_wait_shader_pack_load();
                    assert_eq!(auto_outcome(&b), None);
                    frame(game, lp);
                    finish_load(game, lp, (72, false), notices);
                }
                "cancel-options" => {
                    game.test_open_shader_options();
                    game.client
                        .settings
                        .shader_options
                        .as_mut()
                        .unwrap()
                        .chosen
                        .insert("TEST_AO".into(), "false".into());
                    game.test_save_shader_options();
                    next.fail();
                    game.test_wait_shader_pack_load();
                    assert_eq!(auto_outcome(&a), Some(true));
                    frame(game, lp);
                    finish_load(game, lp, (41, false), notices);
                }
                "cancel-renderer" => {
                    let window = game.client.renderer.0.as_ref().unwrap().window().clone();
                    let replacement = game.new_renderer(window).unwrap();
                    game.set_renderer(replacement);
                    next.fail();
                    game.test_wait_shader_pack_load();
                    frame(game, lp);
                    assert_boundary(game, None, notices);
                    assert_eq!(auto_outcome(&b), None);
                    finish_load(game, lp, (72, false), notices);
                }
                other => panic!("unknown shader pack case {other}"),
            }
        });
    });
}

#[test]
fn panic_pack_guard_captures_read_files_for_in_place_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let shaders = dir.path().join("shaders");
    std::fs::create_dir_all(&shaders).unwrap();
    std::fs::write(dir.path().join("README.md"), "before\n").unwrap();
    std::fs::write(shaders.join("final.fsh"), "#version 120\nvoid main() {}\n").unwrap();
    let inputs =
        super::shader_pack_load::test_capture_panic_inputs(dir.path()).expect("captured on unwind");
    let validation = super::native_shaders::PackValidation::from_inputs(
        dir.path().to_path_buf(),
        Some(inputs),
        dir.path().join("pack.txt"),
        super::native_shaders::SidecarStamp::Missing,
    );
    std::fs::write(dir.path().join("README.md"), "after\n").unwrap();
    assert!(validation.unchanged_on_disk());
    std::fs::write(shaders.join("final.fsh"), "#version 120\n// fixed\n").unwrap();
    assert!(!validation.unchanged_on_disk());
}
