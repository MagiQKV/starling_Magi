//! Special item renderers in the real game: dropped-item draw and outline submission, and when
//! the renderer is called (on the client's frame, outside lifted passes and action transactions).
//! Each test runs in its own process and changes the game's stick into a special model.
#[cfg(test)]
use bytemuck;
use mod_api::{
    ClientHost, SpecialModelCollector, SpecialModelContext, SpecialModelFactory,
    SpecialModelGeometry, SpecialModelQuad, SpecialModelRenderer, SpecialModelStack,
    SpecialModelTints,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use sunrise_assets::item_model::DisplayContext;
use sunrise_client::item_render::{ItemRenderState, OwnedSpecialModelFactory};

/// One directly submitted quad goes through the real dropped-item draw and its outline copy.
#[test]
#[ignore = "daily"]
fn a_special_dropped_item_outlines_only_its_committed_world_vertices() {
    use sunrise_client::{hud::Rect, item_render::GlintFrame, mesher::Vertex};
    use sunrise_core::{geometry::Vec3, nbt::Tag};
    use sunrise_items::items::ItemStack;
    use sunrise_level::chunk::{Chunk, Light, index};
    use sunrise_protocol::connection::Pipe;
    use sunrise_sim::entities::ItemEntity;

    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::client_side::native_special_renderers::frame_tests::a_special_dropped_item_outlines_only_its_committed_world_vertices",
        || {
            crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    const ID: u32 = 1_900_000_101;
                    let (client, _server) = Pipe::pair();
                    game.connect_local(lp, client, "SpecialOutlineTest")
                        .unwrap();
                    game.client
                        .remote
                        .as_mut()
                        .unwrap()
                        .glowing
                        .insert(ID as i32);
                    install_special_stick(game);
                    game.client.gui.atlas.sprites.insert(
                        "block/stone".into(),
                        Rect {
                            u0: 0.0,
                            v0: 0.0,
                            u1: 1.0,
                            v1: 1.0,
                            w: 16,
                            h: 16,
                        },
                    );
                    game.client.glint_frame = GlintFrame {
                        millis: 0,
                        speed: 0.5,
                        alpha: 0.75,
                        sprite: true,
                    };

                    // Light the eye's cell (y = 65), not the feet's cell (y = 64).
                    let mut chunk = Chunk::empty(0, 0);
                    let section = chunk.section_index(65).unwrap();
                    let mut light = Box::new([0; 4096]);
                    light[index(0, 65, 0)] = 0xA5;
                    Arc::make_mut(&mut chunk.sections[section]).light = Light::packed(light);
                    lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
                    let mut stick = ItemStack::new("minecraft:stick", 1);
                    stick
                        .data_mut()
                        .set_other("minecraft:enchantment_glint_override", Some(Tag::Byte(1)));
                    let at = Vec3::new(0.5, 64.875, 0.5);
                    let item = ItemEntity::new(stick, at, 0.0);
                    let bounds = item.bounds_at(at);
                    let key = game.admit_object_replica(
                        lp,
                        ID,
                        mod_api::__private::entity_types::ITEM,
                        at,
                        [0.0; 2],
                        bounds,
                    );
                    lp.common.lv.bodies.items.insert(key, item);

                    // Pre-existing geometry is not part of the glowing item's silhouette.
                    let prefix = Vertex {
                        pos: [2.0, 3.0, 4.0],
                        uv: [0.0; 2],
                        layer: 0,
                        color: 0xFF00_00FF,
                        light: 0,
                        normal: [0; 4],
                        glint_uv: [0.0; 2],
                    };
                    let mut vertices = vec![prefix];
                    game.dropped_item_geometry(
                        lp,
                        glam::DVec3::new(0.0, 64.0, 0.0),
                        0.0,
                        &mut vertices,
                        &[key],
                    );
                    assert_eq!(vertices.len(), 5, "one committed quad plus the prefix");
                    assert_eq!(
                        bytemuck::bytes_of(&vertices[0]),
                        bytemuck::bytes_of(&prefix)
                    );
                    let drawn = &vertices[1..];
                    assert!(drawn.iter().all(|v| v.light == 0x50A0)); // block 5, sky 10
                    assert!(drawn.iter().all(|v| v.layer & 0xFFFF == 7)); // solid foil overlay
                    assert_ne!(drawn[1].glint_uv, [0.0; 2]);

                    let outline = game.client.glowing_vertices.borrow();
                    assert_eq!(outline.len(), 4);
                    for (outline, vertex) in outline.iter().zip(drawn) {
                        assert_eq!(outline.pos, vertex.pos);
                        assert_eq!(outline.uv, vertex.uv);
                        assert_eq!(outline.light, 0x50A0);
                        assert_eq!(outline.color, 0xFFFF_FFFF); // unteamed glowing item
                        assert_eq!(outline.normal, [0; 4]);
                    }
                })
            });
        },
    );
}

/// The stack counts the renderer was asked about, in order.
static ASKED: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Draws a stick for every stack.
struct Stick(SpecialModelGeometry);
impl SpecialModelRenderer for Stick {
    type Argument = u32;

    fn extract_argument(
        &self,
        _: &dyn ClientHost,
        stack: &SpecialModelStack<'_>,
        _: &SpecialModelContext,
    ) -> u32 {
        stack.count()
    }

    fn submit(
        &self,
        count: &u32,
        _: &SpecialModelContext,
        collector: &mut SpecialModelCollector<'_>,
    ) -> Result<(), String> {
        ASKED.lock().unwrap().push(*count);
        collector.submit_model(
            &self.0,
            SpecialModelTints::Untinted,
            mod_api::SpecialModelSubmitOptions::default(),
        )
    }
}

/// How many times the renderer was asked about a stack of `count`.
pub(crate) fn asked(count: u32) -> usize {
    ASKED
        .lock()
        .unwrap()
        .iter()
        .filter(|&&c| c == count)
        .count()
}

/// Installs a special renderer for sticks in this game's item definitions. The fixture submits
/// its own quad and needs no display transforms from a client-only model library.
pub(crate) fn install_special_stick(game: &mut sunrise_client_gameplay::game::ClientGame<'_>) {
    let factories = BTreeMap::from([(
        mod_api::Identifier::parse("test:stick").unwrap(),
        OwnedSpecialModelFactory::new(
            "test",
            SpecialModelFactory::new(
                |_| Ok(()),
                |(), bake| {
                    bake.bake_geometry(&[SpecialModelQuad::new(
                        [
                            [0.0, 0.0, 0.0],
                            [1.0, 0.0, 0.0],
                            [1.0, 1.0, 0.0],
                            [0.0, 1.0, 0.0],
                        ],
                        [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                        "minecraft:block/stone",
                    )])
                    .map(Stick)
                },
            ),
        ),
    )]);
    let definition = game.client.client_pack.item_renderer.decode_definition(
        r#"{"model":{"type":"minecraft:special","base":"minecraft:builtin/missing","model":{"type":"test:stick"}}}"#,
        &sunrise_client::item_render::ItemProviderTables {
            special: Some(&factories),
            ..Default::default()
        },
    ).unwrap();
    let renderer = Arc::get_mut(&mut game.client.client_pack.item_renderer)
        .expect("the game's item renderer is shared");
    Arc::make_mut(&mut renderer.models)
        .definitions
        .insert("minecraft:stick".into(), definition);
    game.pack.item_models = Arc::clone(&renderer.models);
}

/// A stick of `count` resolved as a frame resolves a held item (`ItemModelResolver.updateForTopItem`).
pub(crate) fn draw_stick(
    game: &sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &sunrise_client_gameplay::game::ClientTurn,
    count: u32,
) -> ItemRenderState {
    game.resolve_item(
        lp,
        &sunrise_items::items::ItemStack::new("minecraft:stick", count),
        DisplayContext::ThirdPersonRightHand,
        None,
        0,
    )
}

const COUNT: u32 = 6;

/// Row 6: a frame's resolve asks the special renderer, but ticking a zombie holding the stick never does.
#[test]
#[ignore = "daily"]
fn a_special_renderer_is_never_asked_inside_a_lifted_pass() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::client_side::native_special_renderers::frame_tests::a_special_renderer_is_never_asked_inside_a_lifted_pass",
        a_special_renderer_is_never_asked_inside_a_lifted_pass_isolated,
    );
}

fn a_special_renderer_is_never_asked_inside_a_lifted_pass_isolated() {
    let mut stick_definition = None;
    crate::game::server_side::native_entity_refs::tests::with_client_game(|client| {
        client.with_here(|client, lp| {
            install_special_stick(client);
            stick_definition = client
                .pack
                .item_models
                .definitions
                .get("minecraft:stick")
                .cloned();
            let before = asked(COUNT);
            draw_stick(client, lp, COUNT);
            assert_eq!(asked(COUNT), before + 1, "the frame's resolve didn't ask");
        });
    });
    let stick_definition = stick_definition.unwrap();
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            const ZOMBIE: u32 = 1_900_000_100;
            Arc::make_mut(&mut game.pack.item_models)
                .definitions
                .insert("minecraft:stick".into(), stick_definition.clone());
            let asked_by_the_frame = asked(COUNT);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
            mob.extra.equipment.set(
                sunrise_items::equipment::MAINHAND,
                Some(sunrise_items::items::ItemStack::new(
                    "minecraft:stick",
                    COUNT,
                )),
            );
            let mut synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&mob, None);
            synced.set_no_ai(true);
            let base = sunrise_sim::store::base::EntityBase::new(
                mod_api::EntityId::new(ZOMBIE).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, ZOMBIE as i32],
                sunrise_core::geometry::Vec3::new(0.5, 80.0, 0.5),
                sunrise_sim::store::base::DEFAULT_MAX_AIR,
            );
            let zombie_key = game.admit_new_mob_with_synced(
                lp,
                base,
                sunrise_sim::store::cold::ColdBase::new(),
                mob,
                &synced,
            );
            if !lp.common.lv.world.chunks.contains_key(&(0, 0)) {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
            }
            game.tick_creature_entities(lp).unwrap();
            let age = lp.common.lv.store.base(zombie_key).unwrap().tick_count;
            assert_eq!(age, 1, "the zombie didn't tick");
            assert_eq!(
                asked(COUNT),
                asked_by_the_frame,
                "the renderer was asked in the tick"
            );
        });
    });
}
