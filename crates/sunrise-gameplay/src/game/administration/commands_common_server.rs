use crate::game::ServerGame;
use sunrise_core::nbt::Tag;

impl ServerGame<'_> {
    /// `BlockEntity.saveWithoutMetadata` of the block entity at `pos`, without id or position.
    pub(in crate::game) fn block_entity_tag(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Option<Tag> {
        let e = lp
            .common
            .lv
            .world
            .block_entities
            .get(&(pos[0], pos[1], pos[2]))?;
        let name = self.common.data_block_name(&lp.common, pos);
        let mut tag = self.encode_live_block_entity(
            lp,
            (pos[0], pos[1], pos[2]),
            e,
            &name,
            self.common.res.items(),
        );
        if let Tag::Compound(c) = &mut tag {
            for key in ["id", "x", "y", "z", "keepPacked"] {
                c.remove(&key.into());
            }
        }
        Some(tag)
    }
}

use sunrise_gameplay_common::game::native_hooks::block_entity_save_additional::BlockEntitySaveAdditionalGameExt1 as _;
