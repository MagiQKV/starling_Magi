//! `register_entity_renderers` for living types (#860 stage 3): a renderer registered for a type
//! drawn as a mob draws in place of the type's model and vanilla layers, reading the living
//! frame; the mods' layers and the render hook pair still run around it, a canceled
//! `render_living_pre` skips it, and a failing renderer leaves the type its own model until a
//! resource reload resolves it again.
#![cfg(feature = "client")]
use mod_api::{
    BlockEntityDrawContext, EntityId, EntityRenderLayer, EntityRenderState, EntityRenderer,
    FrameModel, Hooks, LayerTarget, Pose, RegisterEntityLayersEvent, RegisterEntityRenderersEvent,
    RegistrationContext, RenderLivingPostEvent, RenderLivingPreEvent,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};
use sunrise_client::mesher::Vertex;
use sunrise_sim::mobs::{Mob, MobSyncedWork, OldLiving};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};

/// What the scene's mod heard, in order, and the entities whose `render_living_pre` it cancels.
#[derive(Default)]
struct Heard {
    pub events: Vec<String>,
    cancel: Vec<u32>,
}

type Shared = Arc<Mutex<Heard>>;

/// One stone quad a block wide, `height` blocks above the entity's feet.
fn raised_quad(draw: &mut dyn BlockEntityDrawContext, height: f32) {
    let (low, high) = (height, height + 1.0);
    let corners = [
        [0.0, high, 0.0],
        [0.0, low, 0.0],
        [1.0, low, 0.0],
        [1.0, high, 0.0],
    ];
    draw.quad("block/stone", corners, [0.0, 0.0, 16.0, 16.0], 0xFF_FFFF);
}

/// The zombie's renderer: draws a quad 100 blocks up and records the living frame it read.
struct Zombie(Shared);
impl EntityRenderer for Zombie {
    fn submit(
        &self,
        entity: &EntityRenderState,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        let living = entity.living.ok_or("no living frame")?;
        self.0.lock().unwrap().events.push(format!(
            "renderer {} body {} baby {} {:?}",
            entity.id, living.body_rot, living.is_baby, living.pose
        ));
        raised_quad(draw, 100.0);
        Ok(())
    }
}

/// The skeleton's renderer: refuses its first call with an `Err`, then draws a quad 400 blocks
/// up; `calls` counts the calls.
#[derive(Default)]
struct Flaky {
    pub calls: AtomicU32,
}
impl EntityRenderer for Flaky {
    fn submit(
        &self,
        _: &EntityRenderState,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        let first = self.calls.fetch_add(1, Ordering::Relaxed) == 0;
        raised_quad(draw, 400.0);
        if first {
            return Err("refused its first frame".into());
        }
        Ok(())
    }
}

/// Records whether the body model was present. When a replacement drew, adds a raised quad.
struct Layer(Shared);
impl EntityRenderLayer for Layer {
    fn submit(
        &self,
        entity: &EntityRenderState,
        model: Option<&dyn FrameModel>,
        draw: &mut dyn BlockEntityDrawContext,
        _: &mut dyn mod_api::StockLayerDraw,
    ) -> Result<(), String> {
        let event = format!("layer {} model {}", entity.id, model.is_some());
        self.0.lock().unwrap().events.push(event);
        if model.is_none() {
            raised_quad(draw, 200.0);
        }
        Ok(())
    }
}

/// The scene's mod: the zombie's and the skeleton's renderers, a layer on the zombie, and the
/// living render hook pair.
struct Scene {
    pub heard: Shared,
    skeleton: Arc<Flaky>,
}

#[mod_api::__subscriptions]
impl Hooks for Scene {
    fn register_entity_renderers(
        &self,
        _: &RegistrationContext,
        event: &mut RegisterEntityRenderersEvent<'_>,
    ) {
        let zombie = Arc::new(Zombie(self.heard.clone()));
        event.renderers.register("minecraft:zombie".into(), zombie);
        let skeleton = self.skeleton.clone();
        event
            .renderers
            .register("minecraft:skeleton".into(), skeleton);
    }
    fn register_entity_layers(
        &self,
        _: &RegistrationContext,
        event: &mut RegisterEntityLayersEvent<'_>,
    ) {
        let layer = Arc::new(Layer(self.heard.clone()));
        for kind in ["minecraft:zombie", "minecraft:cow"] {
            let target = LayerTarget::Entity(kind.into());
            event.layers.add(target, layer.clone()).unwrap();
        }
    }
    fn render_living_pre(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut RenderLivingPreEvent<'_>,
    ) -> mod_api::Flow {
        let mut heard = self.heard.lock().unwrap();
        heard.events.push(format!("living_pre {}", event.entity.id));
        event.cancelled = heard.cancel.contains(&event.entity.id);
        mod_api::Flow::Continue
    }
    fn render_living_post(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut RenderLivingPostEvent<'_>,
    ) {
        let mut heard = self.heard.lock().unwrap();
        heard.events.push(format!(
            "living_post {} model {}",
            event.entity.id,
            event.model.is_some()
        ));
    }
}

/// The camera, south of the entity and looking at it.
const CAMERA: glam::DVec3 = glam::DVec3::new(0.5, 64.0, -4.5);

/// How high above the entity's feet (at y 64) a vertex is, in blocks.
fn above(v: &Vertex) -> f32 {
    v.pos[1] - (64.0 - CAMERA.y) as f32
}

/// The heights the quads `out` holds start at, in order.
fn quads(out: &[Vertex]) -> Vec<f32> {
    out.chunks(4)
        .map(|quad| quad.iter().map(above).fold(f32::MAX, f32::min).round())
        .collect()
}

/// One frame of the level's mobs with only a mob of `kind`, id `id`, its body turned 30 degrees.
fn frame(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    kind: &str,
    id: u32,
) -> Vec<Vertex> {
    lp.common.lv.bodies.mobs = Default::default();
    game.spawn_entity(lp, id as i32, kind, [0.5, 64.0, 0.5], [30.0, 0.0, 30.0]);
    game.prepare_entity_culling(lp);
    let mut out = Vec::new();
    game.mob_geometry(lp, CAMERA, 1.0, &mut out);
    out
}

fn bare_base(mob: &Mob, id: u32) -> EntityBase {
    EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        sunrise_core::geometry::Vec3::ZERO,
        DEFAULT_MAX_AIR,
    )
}

fn pose_of(
    mob: &Mob,
    pos: sunrise_core::geometry::Vec3,
) -> sunrise_client_gameplay::game::client_side::replicas::OwnedPose {
    sunrise_client_gameplay::game::client_side::replicas::OwnedPose {
        pos,
        old_pos: pos,
        yaw: 0.0,
        old_yaw: 0.0,
        pitch: 0.0,
        old_pitch: 0.0,
        head_yaw: 0.0,
        old_head_yaw: 0.0,
        eye_height: 0.0,
        kind: mob.kind.type_key,
    }
}

fn events(heard: &Shared) -> Vec<String> {
    std::mem::take(&mut heard.lock().unwrap().events)
}

/// Runs `check` on a client game with prepared resources and the [`Scene`] mod, resolved as the
/// first load does. In a child process running only `test`: the registrations are kept once per
/// process.
fn in_scene(
    test: &str,
    check: impl FnOnce(&mut sunrise_client_gameplay::game::ClientGame<'_>, &Shared, &Flaky),
) {
    if std::env::var_os("SUNRISE_LIVING_RENDERERS_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("cut_layout::game::native_living_renderers_tests::{test}"),
                "--include-ignored",
                "--nocapture",
            ])
            .env("SUNRISE_LIVING_RENDERERS_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let heard = Shared::default();
    let skeleton = Arc::new(Flaky::default());
    let scene = Scene {
        heard: heard.clone(),
        skeleton: skeleton.clone(),
    };
    let mods = vec![mod_api::ModEntry::new("scene", Box::new(scene))].into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_client_gameplay::game::client_side::mods_client::register_entity_renderers(
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
        );
        crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                game.resolve_entity_renderers(lp);
            });
            check(game, &heard, &skeleton);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_registered_living_type_draws_its_renderer_in_place_of_its_model() {
    in_scene(
        "a_registered_living_type_draws_its_renderer_in_place_of_its_model",
        |game, heard, _| {
            game.with_here(|game, lp| {
                let zombie = frame(game, lp, "minecraft:zombie", 91);
                assert_eq!(
                    quads(&zombie),
                    [100.0, 200.0],
                    "the renderer's quad, then the layer's, and no vanilla model"
                );
                assert_eq!(
                    events(heard),
                    [
                        "living_pre 91",
                        "renderer 91 body 30 baby false Standing",
                        "layer 91 model false",
                        "living_post 91 model false"
                    ]
                );
                let cow = frame(game, lp, "minecraft:cow", 92);
                assert!(!cow.is_empty(), "an unregistered type draws its model");
                assert!(cow.iter().all(|v| above(v) < 3.0), "{cow:?}");
                assert_eq!(
                    events(heard),
                    [
                        "living_pre 92",
                        "layer 92 model true",
                        "living_post 92 model true"
                    ]
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_screens_entity_keeps_the_layers_beside_a_registered_renderer() {
    in_scene(
        "a_screens_entity_keeps_the_layers_beside_a_registered_renderer",
        |game, heard, _| {
            game.with_here(|game, lp| {
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let at = sunrise_core::geometry::Vec3::new(0.5, 64.0, 0.5);
                let zombie = Mob::remote(kind, 0.0);
                let base = sunrise_sim::store::base::EntityBase::new(
                    mod_api::EntityId::new(93).unwrap(),
                    zombie.kind.type_key,
                    [0, 0, 0, 93],
                    at,
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                let synced = MobSyncedWork::for_mob(&zombie, None);
                let mut out = Vec::new();
                game.gui_entity_geometry(
                    lp,
                    &zombie,
                    &base,
                    OldLiving {
                        pos: at,
                        yaw: base.yaw,
                        pitch: base.pitch,
                        head_yaw: zombie.head_yaw,
                        body_yaw: zombie.body_yaw,
                    },
                    synced.read(),
                    93,
                    &pose_of(&zombie, at),
                    &mut out,
                );
                // Seen from its feet: the renderer's quad 100 up, then the layer's 200 up.
                let heights: Vec<f32> = out
                    .chunks(4)
                    .map(|q| q.iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min).round())
                    .collect();
                assert_eq!(
                    heights,
                    [100.0, 200.0],
                    "both geometries, and no vanilla model"
                );
                let heard = events(heard);
                assert_eq!(heard.len(), 2, "{heard:?}");
                assert!(heard[0].starts_with("renderer 93 "), "{heard:?}");
                assert_eq!(heard[1], "layer 93 model false");
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_canceled_living_pre_skips_a_registered_renderer() {
    in_scene(
        "a_canceled_living_pre_skips_a_registered_renderer",
        |game, heard, _| {
            game.with_here(|game, lp| {
                heard.lock().unwrap().cancel.push(91);
                let zombie = frame(game, lp, "minecraft:zombie", 91);
                assert_eq!(zombie.len(), 0, "{zombie:?}");
                assert_eq!(events(heard), ["living_pre 91"]);
            });
        },
    );
}

/// A renderer returning `Err` falls back to the type's own model for that frame only and stays
/// active for later frames and after a resource reload.
#[test]
#[ignore = "daily"]
fn a_failed_renderer_falls_back_to_the_model_for_that_frame_only() {
    in_scene(
        "a_failed_renderer_falls_back_to_the_model_for_that_frame_only",
        |game, _, skeleton| {
            game.with_here(|game, lp| {
                let drawn = frame(game, lp, "minecraft:skeleton", 93);
                assert!(!drawn.is_empty(), "the failing frame: its own model");
                assert!(
                    drawn.iter().all(|v| above(v) < 3.0),
                    "the failing frame: no quad kept: {drawn:?}"
                );
                assert_eq!(skeleton.calls.load(Ordering::Relaxed), 1);

                let drawn = frame(game, lp, "minecraft:skeleton", 93);
                assert_eq!(
                    skeleton.calls.load(Ordering::Relaxed),
                    2,
                    "asked again on the next frame"
                );
                assert_eq!(quads(&drawn), [400.0], "its quad alone, no bow or model");

                sunrise_client_gameplay::game::client_side::model_baking_completed_tests::reload(
                    game, lp,
                );
                let drawn = frame(game, lp, "minecraft:skeleton", 93);
                assert_eq!(skeleton.calls.load(Ordering::Relaxed), 3, "resolved again");
                assert_eq!(quads(&drawn), [400.0], "its quad alone, no bow or model");
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_sleeping_or_baby_frame_reads_as_the_model_lays_it() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:villager")
            .unwrap()
            .clone();
        let mut villager = Mob::new(kind, 0.0);
        // A baby asleep in a bed facing east.
        villager.extra.age = -24000;
        villager.extra.ints[1] = 4;
        let synced = MobSyncedWork::for_mob(&villager, None);
        let base = bare_base(&villager, 94);
        let state = sunrise_client_gameplay::game::native_mob_draw::entity_render_state(
            &villager,
            &base,
            OldLiving {
                pos: base.position(),
                yaw: base.yaw,
                pitch: base.pitch,
                head_yaw: villager.head_yaw,
                body_yaw: villager.body_yaw,
            },
            synced.read(),
            94,
            None,
            false,
            &pose_of(&villager, sunrise_core::geometry::Vec3::ZERO),
            0.5,
            glam::DVec3::ZERO,
        );
        let living = state.living.unwrap();
        assert_eq!(living.pose, Pose::Sleeping);
        assert_eq!(living.bed_orientation, Some(mod_api::Direction::East));
        assert!(living.is_baby);
        assert_eq!(living.age_scale, 0.5);
    });
}

#[test]
#[ignore = "daily"]
fn own_yaw_is_independent_of_body_rotation_across_a_wrap() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut mob = Mob::new(kind, 10.0);
        mob.body_yaw = 50.0;
        mob.head_yaw = 90.0;
        let synced = MobSyncedWork::for_mob(&mob, None);
        let base = bare_base(&mob, 95);
        let old = OldLiving {
            pos: base.position(),
            yaw: 350.0,
            pitch: 0.0,
            head_yaw: 70.0,
            body_yaw: 30.0,
        };
        let state = sunrise_client_gameplay::game::native_mob_draw::entity_render_state(
            &mob,
            &base,
            old,
            synced.read(),
            95,
            None,
            false,
            &pose_of(&mob, sunrise_core::geometry::Vec3::ZERO),
            0.5,
            glam::DVec3::ZERO,
        );
        assert_eq!(state.yaw, 360.0); // The shortest interpolation reaches 0 degrees modulo 360.
        assert_eq!(state.living.unwrap().body_rot, 40.0);
        assert_eq!(state.living.unwrap().y_rot, 40.0);
    });
}

#[test]
#[ignore = "daily"]
fn extracted_living_signs_death_time_and_hurt_overlay_are_literal() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut mob = Mob::new(kind, 0.0);
        mob.body_yaw = 20.0;
        mob.head_yaw = 50.0;
        let mut synced = MobSyncedWork::for_mob(&mob, None);
        synced.set_custom_name(Some(sunrise_sim::store::synced::types::SlotComponent(
            sunrise_protocol::text::literal("Dinnerbone"),
        )));
        let base = bare_base(&mob, 96);
        let old = OldLiving {
            pos: base.position(),
            yaw: base.yaw,
            pitch: 15.0,
            head_yaw: 50.0,
            body_yaw: 20.0,
        };
        let frame = |mob: &Mob| {
            sunrise_client_gameplay::game::native_mob_draw::entity_render_state(
                mob,
                &base,
                old,
                synced.read(),
                96,
                None,
                false,
                &pose_of(mob, sunrise_core::geometry::Vec3::ZERO),
                0.5,
                glam::DVec3::ZERO,
            )
            .living
            .unwrap()
        };
        let living = frame(&mob);
        assert_eq!((living.y_rot, living.x_rot), (-30.0, -15.0));
        assert!(living.is_upside_down);
        assert_eq!(living.death_time, 0.0);
        assert!(!living.has_red_overlay);
        mob.hurt_time = 2;
        assert!(frame(&mob).has_red_overlay);
        mob.hurt_time = 0;
        mob.death_time = 7;
        assert_eq!(frame(&mob).death_time, 7.5);
        assert!(frame(&mob).has_red_overlay);
    });
}
