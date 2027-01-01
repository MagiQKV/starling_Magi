//! Native display handles read and write the synced `DisplaySlots`/`TextDisplaySlots` of their entity.
use super::commands::Target;
use crate::game::persist::display::{
    ALIGN_LEFT, ALIGN_RIGHT, DEFAULT_BACKGROUND, SEE_THROUGH, SHADOW,
};
use mod_api::{
    Billboard, DisplayKind, DisplayRef, EntityRef, ItemDisplayContext, ItemStackView,
    TextAlignment, Transformation,
};
use sunrise_game_data::scoreboard::{component_tag, tag_to_json};
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::api_values::{project_stack, stack_read_metadata};
use sunrise_items::items::ItemStack;
use sunrise_sim::store::classes_generated::{
    BlockDisplayC, DisplayC, ItemDisplayC, TextDisplayC, TextDisplaySlots,
};
use sunrise_sim::store::entity_store::DisplayBody;
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_sim::store::synced::types::{SlotBlockState, SlotComponent};
use sunrise_sim::store::synced::write::ViewMut;
use sunrise_world::registry::BlockStateId;

impl crate::game::ServerGame<'_> {
    fn resident_display_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<sunrise_sim::store::key::EntityKey> {
        let (Target::Other(_), Some(resident)) =
            self.native_entity_target_with_location(lp, display.entity())?
        else {
            return None;
        };
        let ServerOccupant::Entity(key) = resident.occupant else {
            return None;
        };
        Some(key)
    }

    fn display_body<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<&'a DisplayBody> {
        let key = self.resident_display_key(lp, display)?;
        lp.common.lv.store.body(key)?.display_body()
    }

    fn display_text_slots<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<&'a TextDisplaySlots> {
        self.display_body(lp, display)?.text()
    }

    fn display_view_edit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        edit: impl FnOnce(&mut ViewMut<'_, ServerOccupant, DisplayC>) -> bool,
    ) -> bool {
        let Some(key) = self.resident_display_key(lp, display) else {
            return false;
        };
        let mut turn = self.edit_server(lp);
        match turn.synced(ServerOccupant::Entity(key)) {
            Some(mut synced) => match synced.view::<DisplayC>() {
                Some(mut view) => edit(&mut view),
                None => false,
            },
            None => false,
        }
    }

    fn display_text_view_edit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        edit: impl FnOnce(&mut ViewMut<'_, ServerOccupant, TextDisplayC>) -> bool,
    ) -> bool {
        let Some(key) = self.resident_display_key(lp, display) else {
            return false;
        };
        let mut turn = self.edit_server(lp);
        match turn.synced(ServerOccupant::Entity(key)) {
            Some(mut synced) => match synced.view::<TextDisplayC>() {
                Some(mut view) => edit(&mut view),
                None => false,
            },
            None => false,
        }
    }

    fn display_block_view_edit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        edit: impl FnOnce(&mut ViewMut<'_, ServerOccupant, BlockDisplayC>) -> bool,
    ) -> bool {
        let Some(key) = self.resident_display_key(lp, display) else {
            return false;
        };
        let mut turn = self.edit_server(lp);
        match turn.synced(ServerOccupant::Entity(key)) {
            Some(mut synced) => match synced.view::<BlockDisplayC>() {
                Some(mut view) => edit(&mut view),
                None => false,
            },
            None => false,
        }
    }

    fn display_item_view_edit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        edit: impl FnOnce(&mut ViewMut<'_, ServerOccupant, ItemDisplayC>) -> bool,
    ) -> bool {
        let Some(key) = self.resident_display_key(lp, display) else {
            return false;
        };
        let mut turn = self.edit_server(lp);
        match turn.synced(ServerOccupant::Entity(key)) {
            Some(mut synced) => match synced.view::<ItemDisplayC>() {
                Some(mut view) => edit(&mut view),
                None => false,
            },
            None => false,
        }
    }

    pub fn display(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<DisplayRef> {
        let display = DisplayRef::new(entity);
        self.display_body(lp, display)?;
        Some(display)
    }

    pub(in crate::game) fn display_kind(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<DisplayKind> {
        let key = self.resident_display_key(lp, display)?;
        Some(match lp.common.lv.bodies.others.get(key)?.kind.as_str() {
            "minecraft:block_display" => DisplayKind::Block,
            "minecraft:item_display" => DisplayKind::Item,
            "minecraft:text_display" => DisplayKind::Text,
            _ => return None,
        })
    }

    pub(in crate::game) fn display_transformation(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<Transformation> {
        let d = self.display_body(lp, display)?.display();
        Some(Transformation {
            translation: d.data_translation_id,
            left_rotation: d.data_left_rotation_id,
            scale: d.data_scale_id,
            right_rotation: d.data_right_rotation_id,
        })
    }

    pub fn display_set_transformation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: Transformation,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set(DisplayC::DATA_TRANSLATION_ID, value.translation);
            view.set(DisplayC::DATA_LEFT_ROTATION_ID, value.left_rotation);
            view.set(DisplayC::DATA_SCALE_ID, value.scale);
            view.set(DisplayC::DATA_RIGHT_ROTATION_ID, value.right_rotation);
            true
        })
    }

    pub(in crate::game) fn display_billboard(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<Billboard> {
        let stored = self
            .display_body(lp, display)?
            .display()
            .data_billboard_render_constraints_id;
        Billboard::ALL.get(usize::try_from(stored).ok()?).copied()
    }

    pub(in crate::game) fn display_set_billboard(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: Billboard,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set(DisplayC::DATA_BILLBOARD_RENDER_CONSTRAINTS_ID, value as i8);
            true
        })
    }

    pub(in crate::game) fn display_brightness(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<(u8, u8)> {
        let packed = self
            .display_body(lp, display)?
            .display()
            .data_brightness_override_id;
        (packed != -1).then_some((((packed >> 4) & 0xF) as u8, ((packed >> 20) & 0xF) as u8))
    }

    pub(in crate::game) fn display_set_brightness(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: Option<(u8, u8)>,
    ) -> bool {
        // `Brightness.CODEC`: the two light levels range from 0 to 15.
        if value.is_some_and(|(block, sky)| block > 15 || sky > 15) {
            return false;
        }
        let packed = value.map_or(-1, |(block, sky)| {
            (i32::from(block) << 4) | (i32::from(sky) << 20)
        });
        self.display_view_edit(lp, display, |view| {
            view.set(DisplayC::DATA_BRIGHTNESS_OVERRIDE_ID, packed);
            true
        })
    }

    pub(in crate::game) fn display_view_range(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<f32> {
        Some(self.display_body(lp, display)?.display().data_view_range_id)
    }

    pub(in crate::game) fn display_set_view_range(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: f32,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set(DisplayC::DATA_VIEW_RANGE_ID, value);
            true
        })
    }

    pub(in crate::game) fn display_shadow_radius(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<f32> {
        Some(
            self.display_body(lp, display)?
                .display()
                .data_shadow_radius_id,
        )
    }

    pub fn display_set_shadow_radius(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: f32,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set(DisplayC::DATA_SHADOW_RADIUS_ID, value);
            true
        })
    }

    pub(in crate::game) fn display_shadow_strength(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<f32> {
        Some(
            self.display_body(lp, display)?
                .display()
                .data_shadow_strength_id,
        )
    }

    pub(in crate::game) fn display_set_shadow_strength(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: f32,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set(DisplayC::DATA_SHADOW_STRENGTH_ID, value);
            true
        })
    }

    pub(in crate::game) fn display_width(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<f32> {
        Some(self.display_body(lp, display)?.display().data_width_id)
    }

    pub(in crate::game) fn display_set_width(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: f32,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set(DisplayC::DATA_WIDTH_ID, value);
            true
        })
    }

    pub(in crate::game) fn display_height(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<f32> {
        Some(self.display_body(lp, display)?.display().data_height_id)
    }

    pub(in crate::game) fn display_set_height(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: f32,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set(DisplayC::DATA_HEIGHT_ID, value);
            true
        })
    }

    pub(in crate::game) fn display_glow_color_override(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<i32> {
        Some(
            self.display_body(lp, display)?
                .display()
                .data_glow_color_override_id,
        )
    }

    pub(in crate::game) fn display_set_glow_color_override(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: i32,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set(DisplayC::DATA_GLOW_COLOR_OVERRIDE_ID, value);
            true
        })
    }

    pub(in crate::game) fn display_interpolation_duration(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<i32> {
        Some(
            self.display_body(lp, display)?
                .display()
                .data_transformation_interpolation_duration_id,
        )
    }

    pub fn display_set_interpolation_duration(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: i32,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set(
                DisplayC::DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID,
                value,
            );
            true
        })
    }

    pub(in crate::game) fn display_start_interpolation(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<i32> {
        Some(
            self.display_body(lp, display)?
                .display()
                .data_transformation_interpolation_start_delta_ticks_id,
        )
    }

    pub fn display_set_start_interpolation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: i32,
    ) -> bool {
        self.display_view_edit(lp, display, |view| {
            view.set_forced(
                DisplayC::DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID,
                value,
            );
            true
        })
    }

    pub(in crate::game) fn display_teleport_duration(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<i32> {
        Some(
            self.display_body(lp, display)?
                .display()
                .data_pos_rot_interpolation_duration_id,
        )
    }

    pub fn display_set_teleport_duration(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: i32,
    ) -> bool {
        // Same range as in `Display.readAdditionalSaveData`.
        self.display_view_edit(lp, display, |view| {
            view.set(
                DisplayC::DATA_POS_ROT_INTERPOLATION_DURATION_ID,
                value.clamp(0, 59),
            );
            true
        })
    }

    pub(in crate::game) fn display_text(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<Text> {
        let tag = &self.display_text_slots(lp, display)?.data_text_id.0;
        Some(Text::from(tag_to_json(tag)))
    }

    pub(in crate::game) fn display_set_text(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: Text,
    ) -> bool {
        let tag = component_tag(&value.component_view());
        self.display_text_view_edit(lp, display, |view| {
            view.set(TextDisplayC::DATA_TEXT_ID, SlotComponent(tag));
            true
        })
    }

    pub(in crate::game) fn display_line_width(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<i32> {
        Some(self.display_text_slots(lp, display)?.data_line_width_id)
    }

    pub(in crate::game) fn display_set_line_width(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: i32,
    ) -> bool {
        self.display_text_view_edit(lp, display, |view| {
            view.set(TextDisplayC::DATA_LINE_WIDTH_ID, value);
            true
        })
    }

    pub(in crate::game) fn display_background(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<i32> {
        Some(
            self.display_text_slots(lp, display)?
                .data_background_color_id,
        )
    }

    pub(in crate::game) fn display_set_background(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: i32,
    ) -> bool {
        self.display_text_view_edit(lp, display, |view| {
            view.set(TextDisplayC::DATA_BACKGROUND_COLOR_ID, value);
            true
        })
    }

    pub(in crate::game) fn display_text_opacity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<i8> {
        Some(self.display_text_slots(lp, display)?.data_text_opacity_id)
    }

    pub(in crate::game) fn display_set_text_opacity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: i8,
    ) -> bool {
        self.display_text_view_edit(lp, display, |view| {
            view.set(TextDisplayC::DATA_TEXT_OPACITY_ID, value);
            true
        })
    }

    fn display_text_flag(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
        bit: i8,
    ) -> Option<bool> {
        Some(self.display_text_slots(lp, display)?.data_style_flags_id & bit != 0)
    }

    fn display_set_text_flag(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        bit: i8,
        on: bool,
    ) -> bool {
        self.display_text_view_edit(lp, display, |view| {
            let flags = view.get(TextDisplayC::DATA_STYLE_FLAGS_ID);
            view.set(
                TextDisplayC::DATA_STYLE_FLAGS_ID,
                if on { flags | bit } else { flags & !bit },
            );
            true
        })
    }

    pub(in crate::game) fn display_text_shadow(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<bool> {
        self.display_text_flag(lp, display, SHADOW)
    }

    pub(in crate::game) fn display_set_text_shadow(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: bool,
    ) -> bool {
        self.display_set_text_flag(lp, display, SHADOW, value)
    }

    pub(in crate::game) fn display_see_through(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<bool> {
        self.display_text_flag(lp, display, SEE_THROUGH)
    }

    pub(in crate::game) fn display_set_see_through(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: bool,
    ) -> bool {
        self.display_set_text_flag(lp, display, SEE_THROUGH, value)
    }

    pub(in crate::game) fn display_default_background(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<bool> {
        self.display_text_flag(lp, display, DEFAULT_BACKGROUND)
    }

    pub(in crate::game) fn display_set_default_background(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: bool,
    ) -> bool {
        self.display_set_text_flag(lp, display, DEFAULT_BACKGROUND, value)
    }

    pub(in crate::game) fn display_alignment(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<TextAlignment> {
        let flags = self.display_text_slots(lp, display)?.data_style_flags_id;
        Some(if flags & ALIGN_LEFT != 0 {
            TextAlignment::Left
        } else if flags & ALIGN_RIGHT != 0 {
            TextAlignment::Right
        } else {
            TextAlignment::Center
        })
    }

    pub(in crate::game) fn display_set_alignment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: TextAlignment,
    ) -> bool {
        let align = match value {
            TextAlignment::Center => 0,
            TextAlignment::Left => ALIGN_LEFT,
            TextAlignment::Right => ALIGN_RIGHT,
            _ => return false,
        };
        self.display_text_view_edit(lp, display, |view| {
            let flags = view.get(TextDisplayC::DATA_STYLE_FLAGS_ID);
            view.set(
                TextDisplayC::DATA_STYLE_FLAGS_ID,
                (flags & !(ALIGN_LEFT | ALIGN_RIGHT)) | align,
            );
            true
        })
    }

    pub(in crate::game) fn display_block_state(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<BlockStateId> {
        let slot = self.display_body(lp, display)?.block()?.data_block_state_id;
        Some(BlockStateId(slot.0 as u32))
    }

    pub(in crate::game) fn display_set_block_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        state: BlockStateId,
    ) -> bool {
        self.display_block_view_edit(lp, display, |view| {
            view.set(
                BlockDisplayC::DATA_BLOCK_STATE_ID,
                SlotBlockState(state.0 as i32),
            );
            true
        })
    }

    pub(in crate::game) fn display_item_stack(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
        read: &mut dyn for<'a> FnMut(ItemStackView<'a>),
    ) -> Option<()> {
        let stack = self.display_body(lp, display)?.item_stack()?;
        let metadata = stack_read_metadata(stack).ok()?;
        let project = |metadata| project_stack(stack, metadata).ok();
        read(ItemStackView::resident(metadata, &project));
        Some(())
    }

    pub(in crate::game) fn display_set_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: Option<ItemStack>,
    ) -> bool {
        let Some(key) = self.resident_display_key(lp, display) else {
            return false;
        };
        let normalized = value.filter(|item| item.count != 0 && &*item.item != "minecraft:air");
        let slot_assign = self.display_item_assign(&normalized);
        let mut turn = self.edit_server(lp);
        let stored = turn
            .body_live(key)
            .is_some_and(|mut body| body.set_display_item_stack(normalized));
        stored
            && match turn.synced(ServerOccupant::Entity(key)) {
                Some(mut synced) => match synced.view::<ItemDisplayC>() {
                    Some(mut view) => {
                        view.assign(ItemDisplayC::DATA_ITEM_STACK_ID, slot_assign);
                        true
                    }
                    None => false,
                },
                None => false,
            }
    }

    pub(in crate::game) fn display_item_context(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        display: DisplayRef,
    ) -> Option<ItemDisplayContext> {
        let id = self.display_body(lp, display)?.item()?.data_item_display_id;
        ItemDisplayContext::ALL
            .get(usize::try_from(id).ok()?)
            .copied()
    }

    pub(in crate::game) fn display_set_item_context(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        display: DisplayRef,
        value: ItemDisplayContext,
    ) -> bool {
        let Some(id) = ItemDisplayContext::ALL.iter().position(|c| *c == value) else {
            return false;
        };
        self.display_item_view_edit(lp, display, |view| {
            view.set(ItemDisplayC::DATA_ITEM_DISPLAY_ID, id as i8);
            true
        })
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
