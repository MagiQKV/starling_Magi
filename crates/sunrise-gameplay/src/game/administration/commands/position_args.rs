//! Block position argument validation for command execution.
use super::{Context, Dim, R, err};

impl crate::game::ServerGame<'_> {
    /// `CloneCommands.clone`'s two `Level.hasChunksAt` calls, each in its own
    /// box's level: every chunk column between the corners must be loaded, and
    /// the box only has to overlap the build height (`LevelReader.hasChunksAt`,
    /// over `Level.getMinY()`/`getMaxY()`, not the chunks' wider column). The
    /// corners are walked in the order given, as vanilla's loop is.
    pub(in crate::game::server_side) fn clone_boxes_loaded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        boxes: [(Dim, [i32; 3], [i32; 3]); 2],
    ) -> R<()> {
        for (dim, a, b) in boxes {
            self.in_clone_level(lp, dim, |_, lp| {
                let (min_y, max_y) = (
                    lp.common.lv.world.shape.min_y,
                    lp.common.lv.world.shape.max_y(),
                );
                if !(b[1] >= min_y
                    && a[1] < max_y
                    && (a[0] >> 4..=b[0] >> 4).all(|x| {
                        (a[2] >> 4..=b[2] >> 4)
                            .all(|z| lp.common.lv.world.chunks.contains_key(&(x, z)))
                    }))
                {
                    return Err(err("argument.pos.unloaded", &[]));
                }
                Ok(())
            })?;
        }
        Ok(())
    }
    /// `Level.setBlock`'s gate (`isInValidBounds`, the build height and not the
    /// chunks' wider column, and the chunk is resident): a write it refuses
    /// changes nothing, so `CloneCommands.clone` does not count it.
    pub(in crate::game::server_side) fn clone_writable(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> bool {
        pos[1] >= lp.common.lv.world.shape.min_y
            && pos[1] < lp.common.lv.world.shape.max_y()
            && lp
                .common
                .lv
                .world
                .chunks
                .contains_key(&(pos[0] >> 4, pos[2] >> 4))
    }
    /// BlockPosArgument.getSpawnablePos: no loaded-chunk or build-height check,
    /// only `Level.isInSpawnableBounds` (upper bounds exclusive).
    pub(in crate::game) fn spawnable_pos_arg(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        ctx: &Context,
        name: &str,
    ) -> R<[i32; 3]> {
        let c = self
            .coords(ctx, name)
            .ok_or_else(|| err("argument.pos.missing.int", &[]))?;
        let p = self.resolve_coords(lp, &c).map(|v| v.floor() as i32);
        if !(-30_000_000..30_000_000).contains(&p[0])
            || !(-30_000_000..30_000_000).contains(&p[2])
            || !(-20_000_000..20_000_000).contains(&p[1])
        {
            return Err(err("argument.pos.outofbounds", &[]));
        }
        Ok(p)
    }
}
