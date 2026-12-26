use super::{R, err};
use crate::game::commands::place::{read_template_data, template_resource};
use sunrise_core::nbt::Tag;

impl crate::game::ServerGame<'_> {
    /// `PlaceCommand.checkLoaded`: every chunk of the inclusive range.
    pub(in crate::game::server_side) fn place_check_loaded(
        &self,
        min: [i32; 2],
        max: [i32; 2],
    ) -> R<()> {
        let dimension = self
            .server
            .command_source
            .as_ref()
            .map_or(self.common.dim, |s| s.dimension);
        for cx in min[0]..=max[0] {
            for cz in min[1]..=max[1] {
                if dimension != self.common.dim || !self.common.world.chunks.contains_key(&(cx, cz))
                {
                    return Err(err("argument.pos.unloaded", &[]));
                }
            }
        }
        Ok(())
    }
    /// Reads a saved world template first, then the selected filtered data-pack view.
    pub fn read_template_tag(&self, id: &str) -> Option<Tag> {
        use sunrise_assets::resource_source::stays_inside;
        let (ns, path) = id.split_once(':').unwrap_or(("minecraft", id));
        if !stays_inside(ns) || !stays_inside(path) {
            return None;
        }
        let saved = self
            .server
            .world_root
            .join("generated")
            .join(ns)
            .join("structures")
            .join(format!("{path}.nbt"));
        let resource = template_resource(&self.server.fns.0.data, ns, path);
        read_template_data(&saved, resource)
    }
}
