use crate::game::ClientGame;
use sunrise_client_render::{block_entity_reach::Reach, render_geometry::Vertex};
use sunrise_world::{piston_shape::MovingPistonState, registry::BlockStateId};

impl ClientGame<'_> {
    /// One `MovingBlockRenderState`: the baked model at `at` (camera-relative),
    /// seeded by its block position `seed`, tinted per face with the block
    /// colours there and lit as `ModelBlockRenderer.tesselateFlat` lights a
    /// lone block at `seed`: each face from the cell it looks at. Not from
    /// the moving piston's own cell, which is dark once the block it placed
    /// stands there (#3002).
    pub(in crate::game::client_side) fn moving_block_vertices(
        &self,
        lp: &crate::game::ClientTurn,
        state: BlockStateId,
        seed: sunrise_core::position::BlockPos,
        at: glam::DVec3,
        out: &mut Vec<Vertex>,
    ) {
        let chunks = &lp.common.lv.world.chunks;
        let (cx, cz) = (seed.x >> 4, seed.z >> 4);
        let region: [[Option<&sunrise_level::chunk::Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| {
                chunks
                    .get(&(cx + dx as i32 - 1, cz + dz as i32 - 1))
                    .map(|c| &**c)
            })
        });
        let tint = self.client.client_pack.context.mesh.tables.block_tints(
            state,
            [seed.x, seed.y, seed.z],
            &region,
            world_biomes!(self),
            self.client.streaming.biome_zoom,
            self.client.streaming.biome_blend,
            self.client.streaming.nether_shading,
        );
        let tables = &self.client.client_pack.context.mesh.tables;
        let light = |quad: &sunrise_assets::bake::ModelQuad| {
            let coords = tables.flat_light(state, [seed.x, seed.y, seed.z], quad, |p| {
                lp.common.lv.world.light(p[0], p[1], p[2])
            });
            // Light coords (block << 4 | sky << 20) as the vertex packs them.
            (coords >> 16 & 0xF0) | ((coords & 0xF0) << 8)
        };
        self.tinted_block_model_vertices(
            state,
            sunrise_core::random::position_seed(seed),
            glam::Mat4::from_translation(at.as_vec3()),
            light,
            false,
            tint,
            out,
        );
    }
    /// The moved block and, for a retracting piston, its extended base.
    pub(in crate::game::client_side) fn moving_piston_blocks(
        &self,
        piston: MovingPistonState,
        partial: f32,
    ) -> Option<(BlockStateId, Option<BlockStateId>)> {
        let facts = self.common.res.facts();
        if facts.is_air(piston.moved_state) {
            return None;
        }
        let progress = piston.interpolated_progress(partial);
        let name = &*facts.get(piston.moved_state).name;
        // Vanilla tests `progress <= 4.0`: a moving head is always drawn so.
        if name == "minecraft:piston_head" {
            let short = if progress <= 0.5 { "true" } else { "false" };
            return Some((
                self.common
                    .with_props(piston.moved_state, &[("short", short)])?,
                None,
            ));
        }
        if piston.source && !piston.extending {
            let registry = &self.common.pack.assets.registry;
            let facing = registry
                .state(piston.moved_state)?
                .properties
                .get("facing")?
                .clone();
            let kind = if name == "minecraft:sticky_piston" {
                "sticky"
            } else {
                "normal"
            };
            let short = if progress >= 0.5 { "true" } else { "false" };
            let head = self.common.with_props(
                registry.default_state("minecraft:piston_head")?,
                &[("type", kind), ("facing", &facing), ("short", short)],
            )?;
            let base = self
                .common
                .with_props(piston.moved_state, &[("extended", "true")])?;
            return Some((head, Some(base)));
        }
        Some((piston.moved_state, None))
    }
    /// `PistonHeadRenderer.extractRenderState` and `submit`.
    pub fn moving_piston_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        let partial = alpha as f32;
        let live = lp
            .common
            .lv
            .world
            .moving_pistons
            .iter()
            .map(|&(p, s)| (p, s, false));
        // A piston that just finished bridges the frames until the chunk mesh
        // shows the block it placed; drawn over that mesh, it z-fights (#3002).
        let finished = lp
            .common
            .lv
            .world
            .moving_piston_fallback
            .iter()
            .filter(|(p, _)| self.section_mesh_pending(lp, *p))
            .map(|&(p, s)| (p, s, true));
        let states: Vec<_> = live.chain(finished).collect();
        for (p, piston, placed) in states {
            // A finished one stands in for the chunk mesh, which has no reach.
            if !placed && !Reach::Piston.should_render(p, camera, 0) {
                continue;
            }
            let Some((block, base)) = self.moving_piston_blocks(piston, partial) else {
                continue;
            };
            // Its own motion run, by the cell it moves to (fixed while it moves), for a shader
            // pack's `at_velocity`; a finished one keeps that key until the chunk mesh takes over.
            self.mark_motion(out.len(), super::motion_at(Self::MOTION_MOVING_BLOCK, p));
            let step = piston.movement_direction().normal();
            let at = sunrise_core::position::BlockPos::new(p[0], p[1], p[2]);
            // `createMovingBlock`'s block position (seed, tint and light): the
            // cell the block moves from. A finished one stands in for the
            // chunk mesh's block at `p`, so it is drawn as that block.
            let from = if placed {
                at
            } else {
                sunrise_core::position::BlockPos::new(
                    p[0] - step[0],
                    p[1] - step[1],
                    p[2] - step[2],
                )
            };
            let offset = piston.interpolated_offset(partial);
            let corner = glam::DVec3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
            let moved = corner + glam::Vec3::from_array(offset).as_dvec3();
            self.moving_block_vertices(lp, block, from, moved - camera, out);
            if let Some(base) = base {
                self.moving_block_vertices(lp, base, at, corner - camera, out);
            }
        }
        self.mark_motion(out.len(), 0);
    }
    /// Whether the chunk mesh doesn't show the blocks at `p` yet (edited,
    /// meshing, or waiting for its upload).
    pub(in crate::game::client_side) fn section_mesh_pending(
        &self,
        lp: &crate::game::ClientTurn,
        p: [i32; 3],
    ) -> bool {
        self.common
            .section_of(&lp.common, p)
            .is_some_and(|section| self.section_mesh_pending_in(lp, section))
    }
    /// [`Self::section_mesh_pending`] for a section already found.
    pub(in crate::game) fn section_mesh_pending_in(
        &self,
        lp: &crate::game::ClientTurn,
        section: (i32, i32, i32),
    ) -> bool {
        lp.common.lv.world.dirty_sections.contains(&section)
            || self.client.streaming.is_meshing(section)
            || self.section_upload_pending(section)
    }
    /// Whether a mesh of the section waits for its upload.
    pub(in crate::game::client_side) fn section_upload_pending(
        &self,
        section: (i32, i32, i32),
    ) -> bool {
        self.client
            .pending_uploads
            .0
            .iter()
            .any(|upload| upload.key == section)
    }
}
