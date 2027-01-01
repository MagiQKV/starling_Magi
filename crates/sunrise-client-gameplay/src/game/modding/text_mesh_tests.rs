//! Retained text (#7264): `ClientTextClientHost::prepare_text` lays a line out once, and
//! `GuiCanvas::draw_text_mesh` and `WorldDrawContext::draw_text_mesh` draw exactly the vertices
//! `GuiCanvas::text` and `WorldDrawContext::text` draw for the same text and options.
//!
//! The fixture registers game keys and the test platform in its process, and the glyph tests
//! reset the font's cache: each test runs alone in a fresh child (`run_fresh_cases`).
use super::native_entity_refs::tests::{run_fresh_cases, with_client_game};
use super::native_text_meshes::kept as kept_in;
use super::world_name_tag_tests::{CAMERA, face_south};
use crate::game::ClientGame;
use crate::game::host::draw::GameWorldDrawContext;
use glam::{Mat4, Vec3};
use mod_api::client::hud_layout::PoseOp;
use mod_api::{
    ClientHost, DrawError, GuiCanvas, GuiDrawError, Text, TextMeshError, TextMeshRef,
    WorldDrawContext, WorldTextOptions,
};
use sunrise_client::hud::{HudBatch, HudVertex};
use sunrise_client::{mesher::Vertex, world_geometry::WorldGeometry};

/// Four blocks in front of the camera.
const ORIGIN: [f64; 3] = [0.5, 70.5, 0.5];
const ARABIC: &str = "مرحبا بالعالم، هذا سطر من كلمات الأغنية";
const THAI: &str = "สวัสดีชาวโลก นี่คือเนื้อเพลงหนึ่งบรรทัด";
const MODULE: &str = "game::client_side::text_mesh_tests::";

/// Right-to-left joined Arabic, Thai with its combining marks, plain Latin, and Latin in bold,
/// italic and underlined spans (`§` codes).
fn lines() -> [Text; 4] {
    [
        Text::literal(ARABIC),
        Text::literal(THAI),
        Text::literal("Retained text, drawn every frame"),
        Text::literal("§lBold§r and §oitalic§r, §nunderlined§r"),
    ]
}

/// Run the test called `name` alone in a fresh child; true in the parent, which is done.
fn in_child(name: &str) -> bool {
    run_fresh_cases(
        &format!("{MODULE}{name}"),
        "SUNRISE_TEXT_MESH_CHILD",
        &["run"],
    )
}

/// `m` as the row-major 3×4 a pose is given in.
fn rows(m: Mat4) -> [f32; 12] {
    m.transpose().to_cols_array()[..12].try_into().unwrap()
}

/// A name tag's text scale, rolled a little: a font pixel 0.025 blocks, y up in the world.
fn pose() -> [f32; 12] {
    rows(Mat4::from_rotation_z(0.3) * Mat4::from_scale(Vec3::new(0.025, -0.025, 0.025)))
}

fn bytes<T: bytemuck::Pod>(vertices: &[T]) -> &[u8] {
    bytemuck::cast_slice(vertices)
}

fn view<'a, 'g>(
    game: &'a ClientGame<'g>,
    lp: &'a crate::game::ClientTurn,
) -> crate::game::client_side::ClientAtRef<'a, 'g> {
    crate::game::client_side::ClientAtRef { g: game, lp }
}

fn prepare(
    game: &ClientGame<'_>,
    lp: &crate::game::ClientTurn,
    text: &Text,
    options: WorldTextOptions,
) -> Result<TextMeshRef, TextMeshError> {
    let host: &dyn ClientHost = &view(game, lp);
    host.prepare_text(text, options)
}

/// Whether `mesh`'s GUI and world forms keep their quads; `None` once it is released.
fn kept(game: &ClientGame<'_>, mesh: TextMeshRef) -> Option<[bool; 2]> {
    kept_in(&game.client.text_meshes.borrow(), mesh)
}

/// One GUI group's result and batch.
fn gui_batch(
    game: &ClientGame<'_>,
    lp: &crate::game::ClientTurn,
    draw: &mut dyn FnMut(&mut dyn GuiCanvas) -> Result<(), GuiDrawError>,
) -> (Result<(), GuiDrawError>, HudBatch) {
    let mut batch = HudBatch::scratch([854, 480]);
    let result = game.draw_gui_canvas(lp, &mut batch, None, draw);
    (result, batch)
}

/// One GUI group's result and what it painted.
fn gui(
    game: &ClientGame<'_>,
    lp: &crate::game::ClientTurn,
    draw: &mut dyn FnMut(&mut dyn GuiCanvas) -> Result<(), GuiDrawError>,
) -> (Result<(), GuiDrawError>, Vec<HudVertex>) {
    let (result, batch) = gui_batch(game, lp, draw);
    (result, batch.vertices)
}

/// One view's result and labels: what it draws with the name tags, then over everything.
fn world(
    game: &ClientGame<'_>,
    lp: &crate::game::ClientTurn,
    draw: impl FnOnce(&mut dyn WorldDrawContext) -> Result<f32, DrawError>,
) -> (Result<f32, DrawError>, [Vec<Vertex>; 2]) {
    let mut geometry = WorldGeometry::default();
    geometry.reset(CAMERA, Mat4::IDENTITY, [0.5, 0.5]);
    let result = draw(&mut GameWorldDrawContext::new(lp, game, &mut geometry));
    (result, geometry.labels().map(<[Vertex]>::to_vec))
}

fn draw_world(
    game: &ClientGame<'_>,
    lp: &crate::game::ClientTurn,
    mesh: TextMeshRef,
    argb: u32,
) -> (Result<f32, DrawError>, [Vec<Vertex>; 2]) {
    world(game, lp, |draw| {
        draw.draw_text_mesh(mesh, ORIGIN, pose(), argb)
    })
}

fn draw_gui(
    game: &ClientGame<'_>,
    lp: &crate::game::ClientTurn,
    mesh: TextMeshRef,
) -> (Result<(), GuiDrawError>, Vec<HudVertex>) {
    gui(game, lp, &mut |canvas| {
        canvas.draw_text_mesh(mesh, u32::MAX)
    })
}

fn enter(owner: &'static str) -> impl Drop {
    mod_platform::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
        id: owner,
        hook: "test",
        part: None,
    })
}

/// Each vertex's packed colour (`0xAABBGGRR`, the batches' order) after a fade, from the table
/// of the line's colours written out by hand.
fn assert_faded(faded: &[u32], plain: &[u32], table: &[(u32, u32)]) {
    assert_eq!(faded.len(), plain.len());
    for (&faded, &plain) in faded.iter().zip(plain) {
        let expected = table
            .iter()
            .find(|(from, _)| *from == plain)
            .unwrap_or_else(|| panic!("an unexpected colour {plain:#010X}"))
            .1;
        assert_eq!(faded, expected, "{plain:#010X} faded");
    }
}

#[test]
#[ignore = "daily"]
fn a_prepared_mesh_draws_the_vertices_the_per_frame_text_draws() {
    if in_child("a_prepared_mesh_draws_the_vertices_the_per_frame_text_draws") {
        return;
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            face_south(game, lp);
            let game = &*game;
            let lp = &*lp;
            let outline = WorldTextOptions::default().with_outline(0xFF20_1000);
            let world_options = [
                WorldTextOptions::default(),
                WorldTextOptions::default()
                    .with_shadow()
                    .with_background(0x4000_0000)
                    .with_light(0x50),
                outline,
                outline.with_glowing().with_color(0xFFE0_C040),
                outline.with_see_through().with_background(0x4000_0000),
            ];
            let squeeze = [
                PoseOp::Translate(3.0, 4.0),
                PoseOp::Scale(1.5, 0.75),
                PoseOp::Translate(-3.0, -4.0),
            ];
            for text in lines() {
                for options in world_options {
                    // Centred as a mod centres a line: half its width to the left.
                    let options = options.with_at([-37.5, 0.0]);
                    let mesh = prepare(game, lp, &text, options).unwrap();
                    assert_eq!(kept(game, mesh), Some([true, true]));
                    let (expected, expected_labels) =
                        world(game, lp, |draw| draw.text(ORIGIN, pose(), &text, options));
                    let (drawn, labels) = draw_world(game, lp, mesh, u32::MAX);
                    assert!(expected.is_ok());
                    assert_eq!(drawn, expected);
                    assert!(expected_labels.iter().any(|label| !label.is_empty()));
                    for (label, expected) in labels.iter().zip(&expected_labels) {
                        assert_eq!(bytes(label), bytes(expected));
                    }
                    mesh.destroy(&view(game, lp)).unwrap();
                }
                for shadow in [false, true] {
                    let base = WorldTextOptions::default()
                        .with_at([12.0, 30.5])
                        .with_color(0xFFE0_C040);
                    let options = if shadow { base.with_shadow() } else { base };
                    let mesh = prepare(game, lp, &text, options).unwrap();
                    assert_eq!(kept(game, mesh), Some([true, true]));
                    let (expected_result, expected) = gui(game, lp, &mut |canvas| {
                        canvas.scope(&squeeze, None, &mut |c: &mut dyn GuiCanvas| {
                            c.text(&text, options.at, options.color, shadow)
                        })
                    });
                    let (result, drawn) = gui(game, lp, &mut |canvas| {
                        canvas.scope(&squeeze, None, &mut |c: &mut dyn GuiCanvas| {
                            c.draw_text_mesh(mesh, u32::MAX)
                        })
                    });
                    assert_eq!(expected_result, Ok(()));
                    assert_eq!(result, Ok(()));
                    assert!(!expected.is_empty());
                    assert_eq!(bytes(&drawn), bytes(&expected));
                    mesh.destroy(&view(game, lp)).unwrap();
                }
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_fade_multiplies_the_alpha_and_moves_nothing() {
    if in_child("a_fade_multiplies_the_alpha_and_moves_nothing") {
        return;
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            face_south(game, lp);
            let game = &*game;
            let lp = &*lp;
            let text = Text::literal("Fading line");
            // 0xFFE0C040 is packed 0xFF40C0E0; its shadow (ARGB.scaleRGB(color, 0.25)) 0xFF103038.
            let options = WorldTextOptions::default()
                .with_at([12.0, 30.5])
                .with_color(0xFFE0_C040)
                .with_shadow();
            let mesh = prepare(game, lp, &text, options).unwrap();
            let (_, plain) = gui(game, lp, &mut |c| {
                c.text(&text, options.at, options.color, true)
            });
            let (faded_result, faded) = gui(game, lp, &mut |c| c.draw_text_mesh(mesh, 0x80FF_FFFF));
            assert_eq!(faded_result, Ok(()));
            for (faded, plain) in faded.iter().zip(&plain) {
                assert_eq!(faded.pos, plain.pos);
                assert_eq!(faded.uv, plain.uv);
            }
            let colors = |v: &[HudVertex]| v.iter().map(|v| v.color).collect::<Vec<_>>();
            assert_faded(
                &colors(&faded),
                &colors(&plain),
                &[(0xFF40_C0E0, 0x8040_C0E0), (0xFF10_3038, 0x8010_3038)],
            );
            // A transparent fade, or a transparent line, draws nothing, as GuiCanvas::text skips it.
            let (result, drawn) = gui(game, lp, &mut |c| c.draw_text_mesh(mesh, 0x00FF_FFFF));
            assert_eq!(result, Ok(()));
            assert!(drawn.is_empty());
            let clear = prepare(game, lp, &text, options.with_color(0x00E0_C040)).unwrap();
            assert_eq!(kept(game, clear), Some([true, true]));
            assert!(
                gui(game, lp, &mut |c| c.text(
                    &text,
                    options.at,
                    0x00E0_C040,
                    true
                ))
                .1
                .is_empty()
            );
            let (result, drawn) = draw_gui(game, lp, clear);
            assert_eq!(result, Ok(()));
            assert!(drawn.is_empty());

            // In the world, the ring 0xFF201000 is packed 0xFF001020.
            let world_options = options.with_outline(0xFF20_1000).with_at([-20.0, 0.0]);
            let mesh = prepare(game, lp, &text, world_options).unwrap();
            let (_, [plain, _]) = world(game, lp, |d| d.text(ORIGIN, pose(), &text, world_options));
            let (width, [faded, _]) = draw_world(game, lp, mesh, 0x80FF_FFFF);
            assert!(width.is_ok());
            for (faded, plain) in faded.iter().zip(&plain) {
                assert_eq!(
                    (faded.pos, faded.uv, faded.light),
                    (plain.pos, plain.uv, plain.light)
                );
            }
            let colors = |v: &[Vertex]| v.iter().map(|v| v.color).collect::<Vec<_>>();
            assert_faded(
                &colors(&faded),
                &colors(&plain),
                &[(0xFF40_C0E0, 0x8040_C0E0), (0xFF00_1020, 0x8000_1020)],
            );
            // A world draw has no transparent skip (WorldDrawContext::text has none either): a
            // zero-alpha fade submits every quad, with alpha 0 and the colour kept.
            let (_, [gone, _]) = draw_world(game, lp, mesh, 0x00FF_FFFF);
            assert_faded(
                &colors(&gone),
                &colors(&plain),
                &[(0xFF40_C0E0, 0x0040_C0E0), (0xFF00_1020, 0x0000_1020)],
            );
        })
    });
}

#[test]
#[ignore = "daily"]
fn obfuscated_and_inline_object_text_is_laid_out_again_at_each_draw() {
    if in_child("obfuscated_and_inline_object_text_is_laid_out_again_at_each_draw") {
        return;
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            face_south(game, lp);
            let game = &*game;
            let lp = &*lp;
            // Obfuscated glyphs change on every draw: Font.getGlyph picks a random glyph of the
            // same width from any of the font's providers, a space's included, so their UVs,
            // bearings and even their quad count vary between two draws of the same line. The
            // width, the five plain glyphs drawn first, and every quad's colour, light and layer
            // are the per-frame draw's.
            let secret = Text::literal("Plain §kSecret");
            let options = WorldTextOptions::default().with_outline(0xFF00_0000);
            let mesh = prepare(game, lp, &secret, options).unwrap();
            assert_eq!(kept(game, mesh), Some([false, false]));
            let (expected, [expected_world, expected_through]) =
                world(game, lp, |draw| draw.text(ORIGIN, pose(), &secret, options));
            let (drawn, [labels, through]) = draw_world(game, lp, mesh, u32::MAX);
            assert!(expected.is_ok());
            assert_eq!(drawn, expected);
            assert!(through.is_empty() && expected_through.is_empty());
            let first = |v: &[Vertex]| {
                v[..5 * 4]
                    .iter()
                    .map(|v| (v.pos, v.uv, v.color))
                    .collect::<Vec<_>>()
            };
            assert_eq!(first(&labels), first(&expected_world));
            // White text (packed 0xFFFFFFFF) in black rings (packed 0xFF000000).
            for v in labels.iter().chain(&expected_world) {
                assert!(
                    matches!(v.color, 0xFFFF_FFFF | 0xFF00_0000),
                    "{:#010X}",
                    v.color
                );
                assert_eq!(
                    (v.light, v.layer),
                    (expected_world[0].light, expected_world[0].layer)
                );
            }
            let (expected_result, expected) = gui(game, lp, &mut |c| {
                c.text(&secret, options.at, options.color, false)
            });
            let (result, drawn) = draw_gui(game, lp, mesh);
            assert_eq!((result, expected_result), (Ok(()), Ok(())));
            let first = |v: &[HudVertex]| {
                v[..5 * 6]
                    .iter()
                    .map(|v| (v.pos, v.uv, v.color))
                    .collect::<Vec<_>>()
            };
            assert_eq!(first(&drawn), first(&expected));
            assert!(
                drawn
                    .iter()
                    .chain(&expected)
                    .all(|v| v.color == 0xFFFF_FFFF && v.text == 1)
            );

            // A player head asks the frame for its profile: the GUI form is drawn from the text,
            // the world one (which never asks) keeps its quads.
            use mod_api::text::{TextContent, TextObject, TextProfile};
            let mut profile = TextProfile::default();
            profile.name = Some("MeshHead".into());
            let mut head = Text::new(TextContent::Object(TextObject::Player {
                profile,
                hat: true,
                fallback: None,
            }));
            head.children.push(Text::literal(" beside a head"));
            let options = WorldTextOptions::default().with_at([10.0, 20.0]);
            let mesh = prepare(game, lp, &head, options).unwrap();
            assert_eq!(kept(game, mesh), Some([false, true]));
            let (expected_result, expected) = gui_batch(game, lp, &mut |c| {
                c.text(&head, options.at, options.color, false)
            });
            let (result, drawn) = gui_batch(game, lp, &mut |c| c.draw_text_mesh(mesh, u32::MAX));
            assert_eq!((result, expected_result), (Ok(()), Ok(())));
            assert_eq!(drawn.inline_profiles.len(), 1);
            assert_eq!(drawn.inline_profiles, expected.inline_profiles);
            assert_eq!(bytes(&drawn.vertices), bytes(&expected.vertices));
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_mesh_is_stale_after_a_resource_reload_and_when_its_glyphs_move() {
    if in_child("a_mesh_is_stale_after_a_resource_reload_and_when_its_glyphs_move") {
        return;
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            face_south(game, lp);
            let text = Text::literal(ARABIC);
            let options = WorldTextOptions::default().with_outline(0xFF00_0000);
            let mesh = prepare(game, lp, &text, options).unwrap();
            assert!(draw_world(game, lp, mesh, u32::MAX).0.is_ok());
            assert_eq!(draw_gui(game, lp, mesh).0, Ok(()));
            // A language change: a translated line keeps the old language's words and direction,
            // so it is released and stale, as on the resource reload vanilla's switch is.
            let translated = prepare(
                game,
                lp,
                &Text::translate("menu.singleplayer", Vec::new()),
                options,
            )
            .unwrap();
            assert!(draw_world(game, lp, translated, u32::MAX).0.is_ok());
            game.load_language("de_de");
            assert_eq!(kept(game, translated), None);
            assert_eq!(kept(game, mesh), None);
            assert_eq!(
                draw_world(game, lp, translated, u32::MAX).0,
                Err(DrawError::StaleTextMesh)
            );
            assert_eq!(
                draw_gui(game, lp, translated).0,
                Err(GuiDrawError::StaleTextMesh)
            );
            let mesh = prepare(game, lp, &text, options).unwrap();
            assert!(draw_world(game, lp, mesh, u32::MAX).0.is_ok());
            // A resource reload, as F3+T applies one: the meshes are released with it.
            let listeners = game.register_client_reload_listeners(
                lp,
                &game
                    .capture_candidate_settings(&game.options.resources)
                    .unwrap(),
            );
            let staged = super::packs::stage_pack(
                &game.options.resources,
                &[],
                &[],
                &game.mods,
                listeners,
                &[],
                &game.pack.assets,
                &game.res,
                game.client_res(),
                &game.client.client_pack.context,
                false,
                false,
                &sunrise_gameplay_common::game::Progress::new(),
            )
            .unwrap();
            game.apply_staged_pack(lp, staged).unwrap();
            let game = &*game;
            let lp = &*lp;
            assert_eq!(kept(game, mesh), None);
            let (stale, drawn) = draw_world(game, lp, mesh, u32::MAX);
            assert_eq!(stale, Err(DrawError::StaleTextMesh));
            assert!(drawn.iter().all(Vec::is_empty));
            let (stale, drawn) = draw_gui(game, lp, mesh);
            assert_eq!(stale, Err(GuiDrawError::StaleTextMesh));
            assert!(drawn.is_empty());
            assert_eq!(mesh.destroy(&view(game, lp)), Err(TextMeshError::Stale));
            // The glyphs move in the atlas (a font option changed, the glyph cache filled up, or a
            // new renderer's atlas started without them: `build_renderer` resets the cache): the
            // mesh names their old places, so it is stale too, and destroying it releases it.
            let moved = prepare(game, lp, &text, options).unwrap();
            game.client.gui.atlas.font.reset_cache();
            assert_eq!(
                draw_world(game, lp, moved, u32::MAX).0,
                Err(DrawError::StaleTextMesh)
            );
            assert_eq!(
                draw_gui(game, lp, moved).0,
                Err(GuiDrawError::StaleTextMesh)
            );
            assert_eq!(moved.destroy(&view(game, lp)), Err(TextMeshError::Stale));
            assert_eq!(kept(game, moved), None);
            // A mesh whose glyphs moved is released by the next prepare, even when not destroyed.
            let left = prepare(game, lp, &text, options).unwrap();
            game.client.gui.atlas.font.reset_cache();
            let fresh = prepare(game, lp, &text, options).unwrap();
            assert_eq!(kept(game, left), None);
            // Prepared again under the new glyphs, it draws.
            assert!(draw_world(game, lp, fresh, u32::MAX).0.is_ok());
            assert_eq!(draw_gui(game, lp, fresh).0, Ok(()));
        })
    });
}

#[test]
#[ignore = "daily"]
fn destroy_disabling_the_mod_and_refusals_retire_or_keep_meshes() {
    if in_child("destroy_disabling_the_mod_and_refusals_retire_or_keep_meshes") {
        return;
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
        use sunrise_gameplay_common::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;
        face_south(game, lp);
        let game = &*game;
        let lp = &*lp;
        let text = Text::literal("Line");
        let options = WorldTextOptions::default();
        let mesh = prepare(game, lp, &text, options).unwrap();
        mesh.destroy(&view(game, lp)).unwrap();
        assert_eq!(mesh.destroy(&view(game, lp)), Err(TextMeshError::Stale));
        assert_eq!(
            draw_world(game, lp, mesh, u32::MAX).0,
            Err(DrawError::StaleTextMesh)
        );
        assert_eq!(draw_gui(game, lp, mesh).0, Err(GuiDrawError::StaleTextMesh));
        // The slot is reused, but the destroyed handle stays stale.
        let reused = prepare(game, lp, &text, options).unwrap();
        assert_ne!(reused, mesh);
        assert_eq!(draw_gui(game, lp, mesh).0, Err(GuiDrawError::StaleTextMesh));
        assert_eq!(draw_gui(game, lp, reused).0, Ok(()));
        reused.destroy(&view(game, lp)).unwrap();

        // Disabling a mod (the effective set the game's switches hand the client) retires its
        // meshes and no one else's.
        const OWNER: &str = "disabled_text_owner";
        let owned: Vec<TextMeshRef> = {
            let _entered = enter(OWNER);
            (0..3)
                .map(|_| prepare(game, lp, &text, options).unwrap())
                .collect()
        };
        let other = prepare(game, lp, &text, options).unwrap();
        game.side_retire_disabled_instance_groups(&std::collections::BTreeSet::from(
            [OWNER.into()],
        ));
        for mesh in owned {
            assert_eq!(kept(game, mesh), None);
            assert_eq!(draw_gui(game, lp, mesh).0, Err(GuiDrawError::StaleTextMesh));
        }
        assert_eq!(draw_gui(game, lp, other).0, Ok(()));

        // A draw whose origin or pose is not finite is refused, with nothing drawn.
        let mut nan = pose();
        nan[5] = f32::NAN;
        for (origin, pose) in [([f64::NAN, 70.5, 0.5], pose()), (ORIGIN, nan)] {
            let (refused, drawn) = world(game, lp, |d| d.draw_text_mesh(other, origin, pose, u32::MAX));
            assert_eq!(refused, Err(DrawError::NonFinite));
            assert!(drawn.iter().all(Vec::is_empty));
        }

        // Refused: a start that is not finite, text GuiCanvas::text refuses, and a call inside
        // a GUI group.
        assert_eq!(
            prepare(game, lp, &text, options.with_at([f32::NAN, 0.0])),
            Err(TextMeshError::NonFinite)
        );
        let mut invalid = Text::literal("Not representable");
        invalid.metadata =
            mod_api::Tag::compound([("test:nonfinite", mod_api::Tag::Double(f64::NAN.to_bits()))]);
        assert_eq!(
            prepare(game, lp, &invalid, options),
            Err(TextMeshError::Text(mod_api::text::TextFormError::NonFinite))
        );
        let (inside, _) = gui(game, lp, &mut |_| {
            assert_eq!(
                prepare(game, lp, &text, options),
                Err(TextMeshError::InDrawGroup)
            );
            Ok(())
        });
        assert_eq!(inside, Ok(()));
    })
    });
}
