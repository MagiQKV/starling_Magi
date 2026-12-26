//! Retained text (`ClientTextClientHost::prepare_text`): a line laid out once, as the per-frame
//! GUI and world text calls lay it out on each call, and drawn every frame from its quads.
use super::native_block_entity_draw::WorldTextLayout;
use super::native_custom_geometry::{check_world_text, submit_world_text, world_text_look};
use super::native_instance_groups::OwnedSlots;
use crate::game::ClientGame;
use mod_api::__private::game::Fields;
use mod_api::{DrawError, Text, TextMeshError, TextMeshRef, WorldTextOptions};
use sunrise_client::font::draws_obfuscated;
use sunrise_client::hud::{HudBatch, HudVertex};
use sunrise_client::hud_layout::abgr;
use sunrise_client::world_geometry::WorldGeometry;
use sunrise_gameplay_common::game::api_values::TryIntoEngine as _;

type EngineText = sunrise_game_data::text::Text;

/// What a GUI draw of a mesh paints (`GuiCanvas::text` of the mesh's text and options).
pub(in crate::game) enum GuiForm {
    /// The line's quads at the options' `at`, before the canvas's pose.
    Kept(Vec<HudVertex>),
    /// The text, laid out again at each draw: obfuscated glyphs change on every draw, and an
    /// inline object adds pictures, blends or player profiles to the frame's batch.
    Live(EngineText),
}

/// What a world draw of a mesh poses (`WorldDrawContext::text` of the mesh's text and options).
enum WorldForm {
    /// The line's quads in font pixels, before the pose.
    Kept(WorldTextLayout),
    /// The text, laid out again at each draw, for its obfuscated glyphs.
    Live(EngineText),
}

pub(in crate::game) struct TextMesh {
    /// `Font::epoch` when the glyphs were laid out: the mesh names their places in the atlas.
    epoch: u64,
    pub(in crate::game) options: WorldTextOptions,
    pub(in crate::game) gui: GuiForm,
    world: WorldForm,
}

/// The client's text meshes, cleared on a resource reload and retired with their mod.
pub(in crate::game) type TextMeshStorage = OwnedSlots<TextMesh>;

/// The live mesh `handle` names, laid out under the font's current `epoch`.
pub(in crate::game) fn text_mesh(
    storage: &TextMeshStorage,
    handle: TextMeshRef,
    epoch: u64,
) -> Option<&TextMesh> {
    let fields = handle.fields();
    storage
        .get(fields.generation, fields.slot)
        .filter(|m| m.epoch == epoch)
}

/// Whether `handle`'s GUI and world forms keep their quads, for tests.
#[cfg(test)]
pub(in crate::game) fn kept(storage: &TextMeshStorage, handle: TextMeshRef) -> Option<[bool; 2]> {
    let fields = handle.fields();
    let mesh = storage.get(fields.generation, fields.slot)?;
    Some([
        matches!(mesh.gui, GuiForm::Kept(_)),
        matches!(mesh.world, WorldForm::Kept(_)),
    ])
}

impl ClientGame<'_> {
    /// Lay a line out once for the GUI and the world (`ClientTextClientHost::prepare_text`).
    pub(in crate::game) fn prepare_text(
        &self,
        text: &Text,
        options: WorldTextOptions,
    ) -> Result<TextMeshRef, TextMeshError> {
        if !options.at.iter().all(|v| v.is_finite()) {
            return Err(TextMeshError::NonFinite);
        }
        let font = &self.client.gui.atlas.font;
        if font.drawing() {
            return Err(TextMeshError::InDrawGroup);
        }
        let gui_text: EngineText = text.try_into_engine(&()).map_err(TextMeshError::Text)?;
        let gui = self.gui_text_form(gui_text, options);
        let world_text = sunrise_client_lib::api_text::to_engine_inprocess(text);
        let world = if draws_obfuscated(&world_text) {
            WorldForm::Live(world_text)
        } else {
            WorldForm::Kept(self.world_text_layout(
                &world_text,
                options.at,
                world_text_look(options),
            ))
        };
        let epoch = font.epoch();
        let mut storage = self.client.text_meshes.borrow_mut();
        // Meshes whose glyphs moved are stale for good: release them.
        storage.retain(|m| m.epoch == epoch);
        let (generation, slot) = storage.insert(
            mod_api::content::crash::current_native_mod(),
            TextMesh {
                epoch,
                options,
                gui,
                world,
            },
        );
        Ok(mod_api::__private::built::text_mesh_ref(generation, slot))
    }

    /// `GuiCanvas::text`'s quads for `text` at `options.at` in `options.color`, with its shadow,
    /// painted outside any draw scope so its glyphs stay in the atlas; they upload with the
    /// frame (`text_patches`).
    fn gui_text_form(&self, text: EngineText, options: WorldTextOptions) -> GuiForm {
        // GuiGraphicsExtractor.text skips a line whose default alpha is zero: nothing to keep.
        if options.color >> 24 == 0 {
            return GuiForm::Kept(Vec::new());
        }
        if draws_obfuscated(&text) {
            return GuiForm::Live(text);
        }
        let mut batch = HudBatch::scratch([1, 1]);
        batch.text_styled(
            &self.client.gui.atlas,
            &text,
            options.at[0],
            options.at[1],
            abgr(options.color),
            options.shadow,
        );
        self.client
            .text_patches
            .borrow_mut()
            .append(&mut batch.patches);
        if batch.pictures.is_empty()
            && batch.blends.is_empty()
            && batch.inline_profiles.is_empty()
            && batch.dynamic_commands.is_empty()
        {
            GuiForm::Kept(batch.vertices)
        } else {
            GuiForm::Live(text)
        }
    }

    /// Retire a text mesh (`TextMeshRef::destroy`). A mesh whose glyphs moved is released too,
    /// but answers stale, as its draws do.
    pub(in crate::game) fn text_mesh_destroy(
        &self,
        handle: TextMeshRef,
    ) -> Result<(), TextMeshError> {
        let epoch = self.client.gui.atlas.font.epoch();
        let fields = handle.fields();
        match self
            .client
            .text_meshes
            .borrow_mut()
            .take(fields.generation, fields.slot)
        {
            Some(mesh) if mesh.epoch == epoch => Ok(()),
            _ => Err(TextMeshError::Stale),
        }
    }

    /// Draw a text mesh under `pose` at `origin` as `native_world_text` draws its text
    /// (`WorldDrawContext::draw_text_mesh`), each vertex's colour multiplied by ARGB `argb`.
    pub(in crate::game) fn native_draw_text_mesh(
        &self,
        draw: &mut WorldGeometry,
        handle: TextMeshRef,
        origin: [f64; 3],
        pose: [f32; 12],
        argb: u32,
    ) -> Result<f32, DrawError> {
        let storage = self.client.text_meshes.borrow();
        let mesh = text_mesh(&storage, handle, self.client.gui.atlas.font.epoch())
            .ok_or(DrawError::StaleTextMesh)?;
        check_world_text(draw, origin, pose, mesh.options.at)?;
        match &mesh.world {
            WorldForm::Kept(layout) => {
                submit_world_text(draw, origin, pose, layout, mesh.options, argb)
            }
            WorldForm::Live(text) => {
                let layout =
                    self.world_text_layout(text, mesh.options.at, world_text_look(mesh.options));
                submit_world_text(draw, origin, pose, &layout, mesh.options, argb)
            }
        }
    }
}
