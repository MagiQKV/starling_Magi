use super::{R, err};
use crate::game::commands::place::{read_template_data, template_resource};
use sunrise_core::nbt::Tag;
use sunrise_sim::save::root::RelPath;

impl crate::game::ServerGame<'_> {
    /// `PlaceCommand.checkLoaded`: every chunk of the inclusive range.
    pub(in crate::game::server_side) fn place_check_loaded(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        min: [i32; 2],
        max: [i32; 2],
    ) -> R<()> {
        let dimension = self
            .server
            .command_source
            .as_ref()
            .map_or(lp.common.lv.dim(), |s| s.dim());
        for cx in min[0]..=max[0] {
            for cz in min[1]..=max[1] {
                if dimension != lp.common.lv.dim()
                    || !lp.common.lv.world.chunks.contains_key(&(cx, cz))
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
        let saved = RelPath::new(&format!("generated/{ns}/structure/{path}.nbt"))
            .ok()
            .zip(self.server.session.root().ok())
            .and_then(|(rel, root)| root.read_dat(&rel).ok().flatten());
        let resource = template_resource(&self.server.fns.0.data, ns, path);
        saved.or_else(|| read_template_data(std::path::Path::new(""), resource))
    }
}
