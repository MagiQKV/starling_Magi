//! The hotbar's `GuiGraphicsExtractor.extractSlot`: the item model followed by decorations.
use crate::game::ClientGame;
use sunrise_client::hud::HudBatch;
use sunrise_client::hud_layout::{GuiItems, HotbarInputs, hotbar, paint_items};
use sunrise_items::equipment::OFFHAND;
use sunrise_items::items::ItemStack;
use sunrise_sim::store::key::EntityKey;

/// Whose hotbar the slots come from: the local player, a live remote player, or a detached camera player.
#[derive(Clone, Copy)]
pub(crate) enum HotbarSource {
    Own,
    Mob(EntityKey),
    DetachedCamera,
}

impl ClientGame<'_> {
    pub(in crate::game) fn draw_item_hotbar(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        [w, h]: [i32; 2],
        inputs: &HotbarInputs,
        source: HotbarSource,
    ) {
        let draws = hotbar(w, h, inputs);
        paint_items(
            batch,
            &self.client.gui.atlas,
            &draws,
            &mut HotbarItems {
                game: self,
                source,
                lp,
            },
        );
    }
}

/// A hotbar's slots (0-8) and off hand (40), drawn for `GuiDraw::Item`.
struct HotbarItems<'a, 'g> {
    game: &'a ClientGame<'g>,
    source: HotbarSource,
    pub lp: &'a crate::game::ClientTurn,
}
impl HotbarItems<'_, '_> {
    fn stack<'a>(&'a self, lp: &'a crate::game::ClientTurn, slot: u32) -> Option<&'a ItemStack> {
        match (self.source, slot) {
            (HotbarSource::Own, 40) => lp.common.pl.offhand.as_ref(),
            (HotbarSource::Own, 0..=8) => lp.common.pl.inventory.get(slot as usize)?.as_ref(),
            (HotbarSource::Mob(key), 40) => {
                lp.common.lv.bodies.mobs.get(key)?.extra.slot_stack(OFFHAND)
            }
            (HotbarSource::Mob(key), 0) => {
                lp.common.lv.bodies.mobs.get(key)?.extra.main_hand_stack()
            }
            (HotbarSource::DetachedCamera, 40) => self
                .game
                .detached_camera_hud()
                .and_then(|hud| hud.offhand.as_ref()),
            (HotbarSource::DetachedCamera, 0) => self
                .game
                .detached_camera_hud()
                .and_then(|hud| hud.main_hand.as_ref()),
            _ => None,
        }
    }
}
impl GuiItems for HotbarItems<'_, '_> {
    fn item(&mut self, batch: &mut HudBatch, slot: u32, x: i32, y: i32, seed: i32) {
        if let Some(stack) = self.stack(self.lp, slot) {
            self.game
                .draw_item_model(self.lp, batch, stack, x as f32, y as f32, seed);
        }
    }
    fn decorations(&mut self, batch: &mut HudBatch, slot: u32, x: i32, y: i32) {
        if let Some(stack) = self.stack(self.lp, slot) {
            self.game
                .draw_item_decorations(self.lp, batch, stack, x as f32, y as f32, None);
        }
    }
}
