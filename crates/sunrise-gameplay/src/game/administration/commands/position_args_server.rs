use super::{Context, R, err};

impl crate::game::ServerGame<'_> {
    /// BlockPosArgument.getLoadedBlockPos.
    pub(in crate::game::server_side) fn block_pos_arg(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        ctx: &Context,
        name: &str,
    ) -> R<[i32; 3]> {
        let c = self
            .coords(ctx, name)
            .ok_or_else(|| err("argument.pos.missing.int", &[]))?;
        // BlockPos.containing(getPosition)
        let p = self.resolve_coords(lp, &c).map(|v| v.floor() as i32);
        let dimension = self
            .server
            .command_source
            .as_ref()
            .map_or(lp.common.lv.dim(), |s| s.dim());
        if dimension != lp.common.lv.dim()
            || !lp
                .common
                .lv
                .world
                .chunks
                .contains_key(&(p[0] >> 4, p[2] >> 4))
        {
            return Err(err("argument.pos.unloaded", &[]));
        }
        if p[1] < lp.common.lv.world.bottom_y() || p[1] >= lp.common.lv.world.top_y() {
            return Err(err("argument.pos.outofworld", &[]));
        }
        Ok(p)
    }
}
