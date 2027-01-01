//! Container geometry constructed by the screen build seam.
use super::screen_build::ContainerLayout;
use super::{Creative, Screen};
use sunrise_client::inventory_effects::EffectsLayout;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static LAYOUT_CONSTRUCTIONS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Selectors read by slot_position; item contents and scroll do not move slots.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::game) struct SlotInputs {
    count: usize,
    craft_size: usize,
    creative_inventory: bool,
    creative_tab: bool,
    station: Option<(std::mem::Discriminant<super::stations::Kind>, usize)>,
    container: Option<std::mem::Discriminant<sunrise_level::containers::BlockEntity>>,
    machine: Option<bool>,
    crafter: bool,
    mount: Option<(usize, bool, bool)>,
    rows: Option<usize>,
    native: Option<(u64, u32, Option<f32>, Option<f32>)>,
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    fn native_slot_inputs(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<(u64, u32, Option<f32>, Option<f32>)> {
        self.shown_native_screen(lp).map(|s| {
            (
                s.layout_revision,
                s.slot_move_count(),
                self.native_screen_inventory_x(lp),
                self.native_screen_inventory_y(lp),
            )
        })
    }

    pub fn container_layout(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &sunrise_client::hud::HudBatch,
    ) -> ContainerLayout {
        self.container_layout_in(lp, batch.size())
    }

    #[inline(always)]
    pub fn container_layout_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
    ) -> ContainerLayout {
        self.build_container_layout_in(lp, gui, self.container_layout_inputs_in(lp, gui))
    }

    #[allow(dead_code)]
    pub(in crate::game::client_side) fn build_container_layout(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &sunrise_client::hud::HudBatch,
        inputs: ContainerLayout,
    ) -> ContainerLayout {
        self.build_container_layout_in(lp, batch.size(), inputs)
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn build_container_layout_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
        mut inputs: ContainerLayout,
    ) -> ContainerLayout {
        #[cfg(any(test, feature = "test-support"))]
        LAYOUT_CONSTRUCTIONS.with(|count| count.set(count.get() + 1));
        // Slot moves made since the last build apply from this one, to the
        // boxes below and to everything drawn until the next.
        if let Some(screen) = self.shown_native_screen(lp) {
            screen.commit_slot_moves();
        }
        let origin = inputs.origin;
        let slots = self
            .slots(lp)
            .into_iter()
            .map(|slot| {
                let (x, y) = self.slot_position(lp, slot);
                (slot, [origin.0 + x - 1.0, origin.1 + y - 1.0, 18.0, 18.0])
            })
            .collect();
        inputs.effects = inputs
            .shows_effects
            .then(|| {
                self.inventory_effects_rect_in(
                    lp,
                    gui,
                    [inputs.origin.0, inputs.origin.1],
                    inputs.image[2],
                    &inputs.effects_layout,
                )
            })
            .flatten();
        inputs.slots = slots;
        inputs
    }

    /// The open container screen's layout from the game's state: the panel it
    /// draws, the book and effect panels beside it, the creative tab rows and
    /// every slot's hover box. The build calls it when it makes the layout;
    /// nothing else does.
    #[allow(dead_code)]
    pub(in crate::game::client_side) fn container_layout_inputs(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &sunrise_client::hud::HudBatch,
    ) -> ContainerLayout {
        self.container_layout_inputs_in(lp, batch.size())
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn container_layout_inputs_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
    ) -> ContainerLayout {
        let image = self.container_image_parts_in(lp, gui);
        let origin = self.inventory_origin_unbuilt_in(lp, gui);
        // A title over the inventory draws no book or effects of its own.
        let covered = self.client.screen == Screen::Inventory && self.client.title.0.is_some();
        let book = (!covered)
            .then(|| self.recipe_book_rect_in(lp, gui))
            .flatten();
        let shows_effects = !covered
            && match self.client.screen {
                Screen::Creative => true,
                Screen::Inventory => {
                    lp.common.pl.container.is_none()
                        && lp.common.pl.craft_size == 2
                        && !self.mount_active()
                }
                _ => false,
            };
        let space = Self::effects_space_in(gui, [origin.0, origin.1], image[2]);
        let effects_layout = if shows_effects {
            self.inventory_effects_layout(lp, &space, image)
        } else {
            EffectsLayout::vanilla(space.available())
        };
        let tabs = (self.client.screen == Screen::Creative).then(|| {
            [
                [
                    image[0],
                    image[1] - Creative::TAB_ROW_DEPTH,
                    image[2],
                    Creative::TAB_ROW_DEPTH,
                ],
                [
                    image[0],
                    image[1] + image[3],
                    image[2],
                    Creative::TAB_ROW_DEPTH,
                ],
            ]
        });
        ContainerLayout {
            slot_inputs: SlotInputs {
                count: self.slot_count(lp),
                craft_size: lp.common.pl.craft_size,
                creative_inventory: self.creative_inventory_open(),
                creative_tab: self.creative_tab_open(),
                station: lp
                    .common
                    .pl
                    .station
                    .as_ref()
                    .map(|s| (std::mem::discriminant(&s.kind), s.inputs.len())),
                container: self
                    .common
                    .container_kind(&lp.common)
                    .map(std::mem::discriminant),
                machine: self.machine_layout_selector(lp),
                crafter: self.common.crafter_open(&lp.common),
                mount: self.mount_layout_inputs(),
                rows: self.chest_rows(lp),
                native: self.native_slot_inputs(lp),
            },
            image,
            origin,
            book,
            effects: None,
            shows_effects,
            effects_revision: {
                use std::hash::{Hash, Hasher};
                let mut hash = std::collections::hash_map::DefaultHasher::new();
                for effect in &lp.common.pl.potion_effects.list {
                    effect.id.hash(&mut hash);
                    effect.duration.hash(&mut hash);
                    effect.amplifier.hash(&mut hash);
                }
                hash.finish()
            },
            effects_layout,
            tabs,
            slots: Vec::new(),
        }
    }
}
