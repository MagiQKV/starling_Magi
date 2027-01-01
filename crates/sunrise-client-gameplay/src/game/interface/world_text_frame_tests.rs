//! Frame tests for pack-driven world text with and without Improved Transparency.
use super::lightmap_expression_tests::{corner_of as corner, frame};
use super::{native_entity_refs::tests::with_client_game, resource_tables_client::UiResources};
use crate::game::client_side::replicas::ReplicaReceiveTarget;
use crate::game::native_hooks::particle_count_tests::frame_scene;
use mod_api::__private::entity_types as vt;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
use sunrise_protocol::entity_data::{Value, serializer};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::synced::receive::{ReceiveCallbacks, WireSyncedEntry, apply_entity_data};

const NAME: &str = "game::client_side::world_text_frame_tests::a_packs_text_draws_world_text_with_and_without_improved_transparency";
const CASE: &str = "SUNRISE_WORLD_TEXT_FRAME_CASE";

/// The shader covers the frame and assigns different colors and depths to opaque and translucent text.
const TEXT: [(&str, &str); 2] = [
    (
        "assets/minecraft/shaders/core/text.vsh",
        "#version 330\nlayout(location = 0) in vec3 Position;\nlayout(location = 1) in vec4 Color;\n\
         layout(location = 0) flat out vec4 vertexColor;\nvoid main() {\n    \
         int corner = gl_VertexID % 3;\n    vec2 uv = vec2((corner << 1) & 2, corner & 2);\n    \
         bool blue = Color.b > 0.99 && Color.g < 0.01;\n    \
         float depth = Color.a > 0.99 ? 0.25 : blue ? 0.9 : 0.75;\n    \
         gl_Position = vec4(uv * 2.0 - 1.0 + 0.0 * Position.xy, depth, 1.0);\n    \
         vertexColor = Color;\n}\n",
    ),
    (
        "assets/minecraft/shaders/core/text.fsh",
        "#version 330\n#include <minecraft:oit.glsl>\n\
         layout(location = 0) flat in vec4 vertexColor;\n\
         #ifndef OIT_ALPHA_ONLY\nlayout(location = 0) out vec4 fragColor;\n#endif\nvoid main() {\n\
         #if defined(IS_GUI) || defined(IS_SEE_THROUGH)\n    discard;\n\
         #elif defined(OIT_ALPHA_ONLY)\n    executeAlphaOnlyPhase(gl_FragCoord.z, 1.0);\n\
         #elif defined(OIT_ACCUMULATE)\n    \
         fragColor = sampleColorForAccumulation(vec4(1.0, 0.0, 1.0, 1.0));\n\
         #else\n    fragColor = vertexColor.a > 0.99 ? vec4(0.0, 1.0, 0.0, 1.0) \
         : vertexColor.b > 0.99 && vertexColor.g < 0.01 ? vec4(0.0, 0.0, 1.0, 0.5) \
         : vec4(1.0, vertexColor.gb, 1.0);\n#endif\n}\n",
    ),
];

const GREEN: [u8; 3] = [0, 255, 0];
const RED: [u8; 3] = [255, 0, 0];
const MAGENTA: [u8; 3] = [255, 0, 255];
const WHITE: [u8; 3] = [255, 255, 255];

/// Spawns the text display `wire` as a replica at the test's spot, as the tracker admits one.
fn spawn_display(game: &mut crate::game::ClientGame<'_>, wire: u32) {
    let id = mod_api::EntityId::new(wire).unwrap();
    let at = Vec3::new(0.5, 65.5, 3.5);
    let base = EntityBase::new(id, vt::TEXT_DISPLAY, [0; 4], at, DEFAULT_MAX_AIR);
    let key = game
        .client
        .replica_store
        .edit()
        .spawn(base, ColdBase::new(), Aabb::new(at, at), true)
        .expect("a free display replica");
    let _ = game
        .client
        .replicas
        .attach(&mut game.client.replica_serials, id, key);
    game.client.replicas.set_live_pose(
        key,
        crate::game::client_side::replicas::LivePose::new(at, 0.0, 0.0),
    );
    game.admit_display(key, crate::game::text_displays::Shows::Text);
}

/// Writes `values` into display `wire`'s replica, as `SynchedEntityData.assignValues` does.
fn write_display(game: &mut crate::game::ClientGame<'_>, wire: i32, values: &[(u8, i32, Value)]) {
    struct Assigned;
    impl ReceiveCallbacks<ReplicaReceiveTarget<'_>> for Assigned {
        fn on_assign(&mut self, _: &mut ReplicaReceiveTarget<'_>, _: u8) {}
        fn on_batch_end(&mut self, _: &mut ReplicaReceiveTarget<'_>) {}
    }
    let key = game.client.replicas.key_by_wire_i32(wire).unwrap();
    let entries = values
        .iter()
        .map(|(index, serializer, value)| WireSyncedEntry {
            index: *index,
            serializer: *serializer,
            value: value.clone(),
        });
    let mut target =
        ReplicaReceiveTarget::new(&mut game.client.replica_store, key, vt::TEXT_DISPLAY);
    assert!(
        apply_entity_data(&mut target, entries, &mut Assigned).is_ok(),
        "display data is accepted"
    );
    // The render latch the display's on-assign effect raises (`display_latch_render_state`).
    game.client
        .replicas
        .ensure_presentation_mut(key)
        .latches
        .update_render_state = true;
}

/// Each transparency mode checks a text display and its name tag in a fresh process.
#[test]
#[ignore = "daily"]
fn a_packs_text_draws_world_text_with_and_without_improved_transparency() {
    let cases = ["classic", "improved_transparency", "world_view"];
    if run_fresh_cases(NAME, CASE, &cases) {
        return;
    }
    let case = std::env::var(CASE).unwrap();
    if case == "world_view" {
        return a_world_view_draws_the_name_tag();
    }
    let improved = case == "improved_transparency";
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let pack = super::pack_clouds_frame_tests::pack(&TEXT);
            game.client.gui = UiResources::load(&pack, std::path::Path::new("")).unwrap();
            let text = &game.client.gui.atlas.text_shaders;
            assert!(
                text.world.is_some() && text.oit.is_some(),
                "the pack's text"
            );
            let _event_loop = frame_scene(game, lp);
            let renderer = game.client.renderer.0.as_mut().unwrap();
            renderer.improved_transparency = improved;
            if improved
                && !renderer
                    .device
                    .features()
                    .contains(wgpu::Features::FLOAT32_BLENDABLE)
            {
                // `oit::supported`: Improved Transparency needs blendable float targets.
                sunrise_client_render::gfx::test_gpu::skip_or_fail(
                    "this adapter lacks Improved Transparency (FLOAT32_BLENDABLE)",
                );
                return;
            }
            let sy = lp.common.lv.world.shape.column().section_index(65).unwrap() as i32;
            game.client.settings.chunk_fade = 0.0;
            game.client
                .renderer
                .0
                .as_mut()
                .unwrap()
                .upload((0, sy, 0), &sunrise_client::mesher::SectionMesh::default());
            // The world alone (F1): the GUI's text draws nothing anyway.
            game.client.chat_ui.hide_gui = true;
            let empty = corner(game, lp, frame);
            let translucent = if improved { MAGENTA } else { RED };

            // A text display in front of the camera, as a server's would arrive.
            spawn_display(game, 1);
            write_display(
                game,
                1,
                &[(
                    23,
                    serializer::COMPONENT,
                    Value::Text(Tag::String("W".into())),
                )],
            );
            game.consume_display_latches();
            game.tick_displays(lp, game.clock.runs_normally());
            assert_eq!(
                corner(game, lp, frame),
                translucent,
                "a display's background"
            );

            // No text and no background: nothing drawn.
            write_display(
                game,
                1,
                &[
                    (
                        23,
                        serializer::COMPONENT,
                        Value::Text(Tag::String("".into())),
                    ),
                    (25, serializer::INT, Value::Int(0)),
                ],
            );
            game.consume_display_latches();
            game.tick_displays(lp, game.clock.runs_normally());
            assert_eq!(corner(game, lp, frame), empty, "an empty display");

            write_display(
                game,
                1,
                &[
                    (
                        2,
                        serializer::OPTIONAL_COMPONENT,
                        Value::OptText(Some(Tag::String("Tag".into()))),
                    ),
                    (3, serializer::BOOLEAN, Value::Bool(true)),
                ],
            );
            game.consume_display_latches();
            game.tick_displays(lp, game.clock.runs_normally());
            assert_eq!(corner(game, lp, frame), GREEN, "a name tag");

            write_display(game, 1, &[(0, serializer::BYTE, Value::Byte(0x02))]);
            game.consume_display_latches();
            game.tick_displays(lp, game.clock.runs_normally());
            let discrete = if improved { MAGENTA } else { WHITE };
            assert_eq!(corner(game, lp, frame), discrete, "a discrete name tag");

            if !improved {
                write_display(
                    game,
                    1,
                    &[
                        (
                            23,
                            serializer::COMPONENT,
                            Value::Text(Tag::String("W".into())),
                        ),
                        (25, serializer::INT, Value::Int(0x8000_00FFu32 as i32)),
                    ],
                );
                game.consume_display_latches();
                game.tick_displays(lp, game.clock.runs_normally());
                // Half blue over the tag's white glyphs: (0.5, 0.5, 1); a unorm byte rounds 127.5
                // either way, so one step of tolerance. Drawn the other way round, the background's
                // nearer depth hides the tag and the frame is half blue over the green text: (0, 128,
                // 128).
                let over_the_tag = corner(game, lp, frame);
                let expected = [128u8, 128, 255];
                assert!(
                    over_the_tag
                        .iter()
                        .zip(expected)
                        .all(|(got, want)| got.abs_diff(want) <= 1),
                    "name tags before texts: {over_the_tag:?}, expected {expected:?} within 1"
                );
            }
        })
    });
}

/// An opaque depth-tested name tag without a background can draw as solid.
#[test]
fn a_name_tag_copy_is_solid_only_when_opaque_on_no_background() {
    use super::names::name_tag_layer;
    use sunrise_client::gfx::{NAME_TAG_OVERLAY, NAME_TAG_SOLID_OVERLAY};
    assert_eq!(name_tag_layer(true, 0xFF, 0), NAME_TAG_SOLID_OVERLAY);
    assert_eq!(
        name_tag_layer(true, 0xFF, 0x00FF_FFFF),
        NAME_TAG_SOLID_OVERLAY
    );
    assert_eq!(name_tag_layer(true, 0xFF, 0x4000_0000), NAME_TAG_OVERLAY);
    assert_eq!(name_tag_layer(true, 0xFE, 0), NAME_TAG_OVERLAY);
    assert_eq!(name_tag_layer(true, 0x20, 0x4000_0000), NAME_TAG_OVERLAY);
    // Without a pack's text, both copies stay the native entity layer.
    assert_eq!(name_tag_layer(false, 0xFF, 0), 0);
    assert_eq!(name_tag_layer(false, 0x20, 0x4000_0000), 0);
}

/// Readback of the world view requested by the test's mod.
static VIEW_PICTURE: std::sync::Mutex<Option<(wgpu::Buffer, wgpu::Device, u32)>> =
    std::sync::Mutex::new(None);

/// A mod's world view from the player's eye shows a name tag over an otherwise empty display.
fn a_world_view_draws_the_name_tag() {
    use sunrise_client_render::render_slots::{self, Slots, WorldView, WorldViewDrawn, WorldViews};
    fn ask(views: &mut WorldViews) {
        let eye = glam::DVec3::new(0.5, 65.5, 0.5);
        views
            .push(WorldView::new(1, eye, 0.0, 0.0, 70.0, [64, 64]))
            .unwrap();
    }
    fn drawn(view: &mut WorldViewDrawn<'_>) {
        let row = (view.size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = view.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * view.size[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        view.encoder.copy_texture_to_buffer(
            view.color.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            view.color.size(),
        );
        *VIEW_PICTURE.lock().unwrap() = Some((buffer, view.device.clone(), row));
    }
    render_slots::install(Slots {
        world_views: ask,
        world_views_hooked: || true,
        world_view_drawn: drawn,
        world_drawn: |_| {},
        hand_drawn: |_| {},
        render_needs: |_| {},
        world_drawn_hooked: || false,
    });
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let pack = super::pack_clouds_frame_tests::pack(&TEXT);
            game.client.gui = UiResources::load(&pack, std::path::Path::new("")).unwrap();
            let _event_loop = frame_scene(game, lp);
            assert!(
                game.client
                    .renderer
                    .0
                    .as_ref()
                    .unwrap()
                    .draws_pack_world_text()
            );
            let sy = lp.common.lv.world.shape.column().section_index(65).unwrap() as i32;
            game.client.settings.chunk_fade = 0.0;
            game.client
                .renderer
                .0
                .as_mut()
                .unwrap()
                .upload((0, sy, 0), &sunrise_client::mesher::SectionMesh::default());
            game.client.chat_ui.hide_gui = true;
            // The view's picture after a frame.
            let picture = |game: &mut crate::game::ClientGame<'_>,
                           lp: &mut crate::game::ClientTurn| {
                *VIEW_PICTURE.lock().unwrap() = None;
                frame(game, lp).unwrap();
                game.client.renderer.0.as_mut().unwrap().wait_submissions();
                let (buffer, device, _) =
                    VIEW_PICTURE.lock().unwrap().take().expect("the view drew");
                buffer
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, |r| r.unwrap());
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                buffer.slice(..).get_mapped_range().unwrap().to_vec()
            };
            // An empty display, with no background: then named.
            spawn_display(game, 1);
            write_display(
                game,
                1,
                &[
                    (
                        23,
                        serializer::COMPONENT,
                        Value::Text(Tag::String("".into())),
                    ),
                    (25, serializer::INT, Value::Int(0)),
                ],
            );
            game.consume_display_latches();
            game.tick_displays(lp, game.clock.runs_normally());
            let unnamed = picture(game, lp);
            write_display(
                game,
                1,
                &[
                    (
                        2,
                        serializer::OPTIONAL_COMPONENT,
                        Value::OptText(Some(Tag::String("Tag".into()))),
                    ),
                    (3, serializer::BOOLEAN, Value::Bool(true)),
                ],
            );
            game.consume_display_latches();
            game.tick_displays(lp, game.clock.runs_normally());
            let named = picture(game, lp);
            assert!(named != unnamed, "the view shows the name tag");
        })
    });
}
