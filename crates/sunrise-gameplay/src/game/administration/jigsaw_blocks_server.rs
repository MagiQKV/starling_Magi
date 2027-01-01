use crate::game::ServerGame;
use sunrise_gameplay_common::game::jigsaw_blocks::Pos;
use sunrise_level::{
    containers::BlockEntity,
    jigsaw_block::{JigsawBlock, JointType},
};
use sunrise_protocol::packets::play;
use {sunrise_core::nbt::Tag, sunrise_world::worldgen::generator::JigsawQuery};

impl ServerGame<'_> {
    pub(in crate::game) fn jigsaw_block_mut<'a>(
        &mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> Option<&'a mut JigsawBlock> {
        match lp.common.lv.world.block_entities.get_mut(&pos)? {
            BlockEntity::JigsawBlock(b) => Some(b),
            _ => None,
        }
    }

    /// `save::decode_block_entity` for data loaded into the block at `pos`
    /// (`/setblock`, `/data`): a jigsaw without `joint` takes the default its
    /// facing gives (`JigsawBlockEntity.loadAdditional`), which the decode
    /// alone cannot know.
    pub(in crate::game) fn decode_block_entity_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: Pos,
        tag: &Tag,
    ) -> Option<(Pos, BlockEntity)> {
        let (key, mut entity) = sunrise_sim::save::decode_block_entity_replacing(
            tag,
            &self
                .common
                .data_block_name(&lp.common, [pos.0, pos.1, pos.2]),
            lp.common.lv.world.block_entities.get(&pos),
        )?;
        if let BlockEntity::JigsawBlock(b) = &mut entity
            && tag.get("joint").is_none()
            && let Some(front) = self.common.jigsaw_front(&lp.common, pos)
        {
            b.joint = JointType::default_for_front(&front);
        }
        Some((key, entity))
    }

    pub fn apply_set_jigsaw_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &play::SetJigsawBlock,
    ) {
        let pos = (p.pos[0], p.pos[1], p.pos[2]);
        let Some(b) = self.jigsaw_block_mut(lp, pos) else {
            return;
        };
        b.name = p.name.clone();
        b.target = p.target.clone();
        b.pool = p.pool.clone();
        b.final_state = p.final_state.clone();
        // JointType.byName(name, ALIGNED).
        b.joint = JointType::of_serialized_name(&p.joint).unwrap_or(JointType::Aligned);
        b.placement_priority = p.placement_priority;
        b.selection_priority = p.selection_priority;
        self.mark_block_entity_updated(lp, pos);
    }

    /// `handleSetJigsawBlock` for a guest: only a creative player with game
    /// master commands edits the block.
    pub(in crate::game::server_side) fn lan_set_jigsaw_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: play::SetJigsawBlock,
    ) {
        let Some(g) = self.command_guest_read(lp, conn) else {
            return;
        };
        let allowed = g.mode.abilities.instabuild && g.mode.permission >= 2;
        self.as_player(lp, conn, |game, lp| {
            if allowed {
                game.apply_set_jigsaw_block(lp, &p);
            }
        });
    }

    /// `handleJigsawGenerate` for a guest.
    pub(in crate::game) fn lan_jigsaw_generate(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: play::JigsawGenerate,
    ) {
        let Some(g) = self.command_guest_read(lp, conn) else {
            return;
        };
        let allowed = g.mode.abilities.instabuild && g.mode.permission >= 2;
        self.as_player(lp, conn, |game, lp| {
            if allowed {
                game.generate_jigsaw_block(lp, &p);
            }
        });
    }

    /// `JigsawBlockEntity.generate`: the pool is built from the block's
    /// front neighbour, `levels` deep.
    pub(in crate::game) fn generate_jigsaw_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &play::JigsawGenerate,
    ) {
        let pos = (p.pos[0], p.pos[1], p.pos[2]);
        let Some(BlockEntity::JigsawBlock(b)) = lp.common.lv.world.block_entities.get(&pos) else {
            return;
        };
        let (pool, target) = (b.pool.clone(), b.target.clone());
        let Some(front) = self.common.jigsaw_front(&lp.common, pos) else {
            return;
        };
        let step = sunrise_gameplay_common::game::facing_offset(&front);
        let position = [pos.0 + step[0], pos.1 + step[1], pos.2 + step[2]];
        // registry.getOrThrow(pool): an unknown pool throws, ending the packet.
        if !self
            .common
            .ui
            .registries
            .ids("minecraft:worldgen/template_pool")
            .contains(&pool)
        {
            return;
        }
        let Some(terrain) = lp.common.lv.end.locator() else {
            return;
        };
        let query = JigsawQuery {
            pool: &pool,
            target: &target,
            max_depth: p.levels,
            position,
        };
        let keep = p.keep_jigsaws;
        let (_, entities) = self.with_level(lp, |b, level, ticks| {
            b.place_jigsaw(level, ticks, position, keep, || {
                terrain.jigsaw_pieces(&query)
            })
        });
        for entity in entities {
            self.spawn_entity_from_nbt(lp, Tag::Compound(entity));
        }
        let _ = self.server_process_level_events(lp);
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
