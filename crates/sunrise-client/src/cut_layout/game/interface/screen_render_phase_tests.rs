//! Resource-backed Game screen hooks rendered by the real software-Vulkan HUD pipeline.
use mod_api::{
    ClientHost, Hooks, ModEntry, ScreenRenderBackgroundEvent, ScreenRenderForegroundEvent,
};
use mod_platform::testing::with_mods;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use sunrise_client::{
    gfx::entity_pixel_test::render_hud,
    hud::{HudBatch, rgba},
};
use sunrise_gameplay_common::game::Screen;
use sunrise_items::items::ItemStack;
use sunrise_level::{chunk::Chunk, containers::BlockEntity};

const SIZE: [u32; 2] = [320, 240];
const POS: (i32, i32, i32) = (0, 0, 0);
const GREEN: [u8; 4] = [0, 255, 0, 255];
const MAGENTA: [u8; 4] = [255, 0, 255, 255];

struct PaintPhases(Arc<AtomicU8>);

#[mod_api::__subscriptions]
impl Hooks for PaintPhases {
    fn screen_render_background(
        &self,
        _: &dyn ClientHost,
        event: &mut ScreenRenderBackgroundEvent<'_>,
    ) {
        if self.0.load(Ordering::Relaxed) == 1 {
            let [x, y, _, _] = event.screen.rect;
            // ContainerScreen's first slot: its panel edge surrounds the item.
            event.draw.fill([x + 7.0, y + 17.0, 18.0, 18.0], 0xFF00FF00);
        }
    }

    fn screen_render_foreground(
        &self,
        _: &dyn ClientHost,
        event: &mut ScreenRenderForegroundEvent<'_>,
    ) {
        if self.0.load(Ordering::Relaxed) == 2 {
            event.draw.fill([0.0, 0.0, 320.0, 240.0], 0xFFFF00FF);
        }
    }
}

fn chest(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> (u32, u32) {
    game.client.title.0 = None;
    game.client.screen = Screen::Inventory;
    game.client.chat_ui.hide_gui = true;
    lp.common.pl.container = Some(POS);
    lp.common.pl.craft_size = 2;
    game.level.recipe_book.open = [false; 4];
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:chest")
        .unwrap();
    lp.common.lv.world.set(POS.0, POS.1, POS.2, state).unwrap();
    let mut items = vec![None; 27];
    items[0] = Some(ItemStack::new("minecraft:stone", 1));
    lp.common
        .lv
        .world
        .block_entities
        .insert(POS, BlockEntity::Chest(items));
    let batch = HudBatch::scratch(SIZE);
    let (x, y) = game.inventory_origin(lp, &batch);
    let (sx, sy) = game.slot_position(lp, 300);
    assert_eq!((sx, sy), (8.0, 18.0));
    game.client.cursor = (x + sx + 8.0, y + sy + 8.0);
    ((x + sx) as u32, (y + sy) as u32)
}

fn frame(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> Vec<u8> {
    // Exercise the actual Game dispatch, including its Pre/Post orchestration,
    // rather than manufacturing an equivalent sequence of render operations.
    let batch = game.hud_layers(lp, SIZE);
    render_hud(&batch, &game.client.gui.atlas, SIZE).expect("software Vulkan screen draw")
}

fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    pixels[((y * SIZE[0] + x) * 4) as usize..][..4]
        .try_into()
        .unwrap()
}

fn overlay_reference(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    carried: bool,
) -> Vec<u8> {
    let mut batch = HudBatch::scratch(SIZE);
    batch.fill(
        &game.client.gui.atlas,
        0.0,
        0.0,
        320.0,
        240.0,
        rgba(255, 0, 255, 255),
    );
    if carried {
        game.draw_carried(lp, &mut batch);
    } else {
        game.draw_slot_tooltip(lp, &mut batch);
    }
    render_hud(&batch, &game.client.gui.atlas, SIZE).expect("software Vulkan overlay reference")
}

#[test]
#[ignore = "daily"]
fn chest_render_phases_cover_panel_but_preserve_items_tooltips_and_carried_stack() {
    let mut no_subscriber = None;
    with_mods(Vec::new().into(), || {
        sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                chest(game, lp);
                no_subscriber = Some(frame(game, lp));
            });
        });
    });
    let no_subscriber = no_subscriber.unwrap();
    let mode = Arc::new(AtomicU8::new(0));
    with_mods(
        vec![ModEntry::new(
            "phase-pixels",
            Box::new(PaintPhases(mode.clone())),
        )]
        .into(),
        || {
            sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (x, y) = chest(game, lp);
                    let baseline = frame(game, lp);
                    assert_eq!(
                        baseline, no_subscriber,
                        "an idle listener leaves the default picture unchanged"
                    );
                    mode.store(1, Ordering::Relaxed);
                    let background = frame(game, lp);
                    assert_ne!(pixel(&baseline, x - 1, y - 1), GREEN);
                    assert_eq!(
                        pixel(&background, x - 1, y - 1),
                        GREEN,
                        "Background covers the panel's slot edge"
                    );
                    assert_ne!(pixel(&baseline, x + 8, y + 8), GREEN);
                    assert_eq!(
                        pixel(&background, x + 8, y + 8),
                        pixel(&baseline, x + 8, y + 8),
                        "the actual slot item covers Background"
                    );
                    mode.store(2, Ordering::Relaxed);
                    let foreground = frame(game, lp);
                    let tooltip = overlay_reference(game, lp, false);
                    assert!(
                        tooltip.as_chunks::<4>().0.iter().any(|p| *p != MAGENTA),
                        "the real tooltip rendered pixels"
                    );
                    assert_eq!(foreground, tooltip, "the real tooltip covers Foreground");
                    lp.common.pl.carried = Some(ItemStack::new("minecraft:stone", 1));
                    let foreground = frame(game, lp);
                    let carried = overlay_reference(game, lp, true);
                    assert_ne!(
                        pixel(&carried, x + 8, y + 8),
                        MAGENTA,
                        "the real carried item rendered pixels"
                    );
                    assert_eq!(
                        foreground, carried,
                        "the actual dragged stack covers Foreground"
                    );
                });
            });
        },
    );
}
