//! A level's blocks, height and time through a `LevelRef`
//! (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387). Server reads
//! reach any loaded level; both-side reads also reach the client's current level.
//! A handle of an earlier open or an unloaded block reads `None` (or `false`).
use crate::game::ServerGame;
use crate::game::server_side::levels::LevelId;
use core::ops::ControlFlow;
use mod_api::world::mod_chunk_tickets::ModTicket;
use mod_api::{
    BlockHit, BlockShapeKind, BlockTransformPreview, ChunkRef, ChunkStatus, ClipBlock, ClipFluid,
    ClipOutcome, CollisionContext, GlobalPos, Hand, Identifier, LevelReadError, LevelRef, MapState,
    PlayerRef, RespawnData, TicketController, TicketOwner,
};
use sunrise_core::{geometry::Direction, position::BlockPos};
use sunrise_gameplay_common::game::irrevocable_gate::SharedResources;
use sunrise_gameplay_common::game::native_level_refs_common::{block_pos, horizontal_in_bounds};
use sunrise_gameplay_common::game::native_level_signals::ReadLevel;
use sunrise_gameplay_common::game::native_state_shapes::NativeStateShapesGameExt1 as _;
use sunrise_gameplay_common::game::side_ops::world::SideOps as _;
use sunrise_gameplay_common::game::transactions::LevelKey;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk_streamer::ChunkStreamer;
use sunrise_level::world::World;
use sunrise_world::registry::BlockStateId;

/// Whether chunk `pos` lies inside the world (`/forceload`'s 30 million block bound).
fn chunk_in_world(pos: [i32; 2]) -> bool {
    const LIMIT: i32 = 30_000_000 >> 4;
    pos.iter().all(|c| (-LIMIT..LIMIT).contains(c))
}

/// A mod's registry id or `#tag`, namespaced as a command argument is.
fn normalized_selector(id: &str) -> String {
    use sunrise_command::args::normalized;
    match id.strip_prefix('#') {
        Some(tag) => format!("#{}", normalized(tag)),
        None => normalized(id).into_owned(),
    }
}

impl<'g> ServerGame<'g> {
    pub(in crate::game) fn level_add_water_ticket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        min: [i32; 3],
        max: [i32; 3],
    ) -> Option<mod_api::WaterTicket> {
        self.native_level_world(lp, level)?;
        let owner = mod_api::content::crash::current_native_mod()
            .and_then(|id| mod_api::__private::mod_index(id).map(|index| (id, index)));
        let world = if level.dimension() == lp.common.lv.dim().key() {
            &mut lp.common.lv.world
        } else {
            self.server
                .levels
                .0
                .home_mut_of(level.dimension_id())
                .map(|l| &mut l.common.world)?
        };
        world
            .water_tickets
            .add(min, max, || match owner {
                None => Ok(None),
                Some((id, index)) => mod_api::__private::mod_index_on(index)
                    .then_some(Some(id))
                    .ok_or(()),
            })
            .map(|id| mod_api::__private::game::water_ticket(level, id))
    }

    pub(in crate::game) fn water_ticket_remove(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ticket: mod_api::WaterTicket,
    ) -> bool {
        let level = ticket.level();
        if self.native_level_world(lp, level).is_none() {
            return false;
        }
        let world = if level.dimension() == lp.common.lv.dim().key() {
            &mut lp.common.lv.world
        } else if let Some(world) = self
            .server
            .levels
            .0
            .home_mut_of(level.dimension_id())
            .map(|l| &mut l.common.world)
        {
            world
        } else {
            return false;
        };
        world
            .water_tickets
            .remove(mod_api::__private::game::water_ticket_id(ticket))
    }

    /// `FarmlandWaterManager.removeTickets`: invalidate watered-area tickets whose master chunk
    /// is `chunk` when that chunk unloads on the server.
    pub(in crate::game) fn unload_water_tickets_chunk(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        chunk: [i32; 2],
    ) {
        if self.native_level_world(lp, level).is_none() {
            return;
        }
        let world = if level.dimension() == lp.common.lv.dim().key() {
            &mut lp.common.lv.world
        } else if let Some(world) = self
            .server
            .levels
            .0
            .home_mut_of(level.dimension_id())
            .map(|l| &mut l.common.world)
        {
            world
        } else {
            return;
        };
        world.water_tickets.unload_chunk(chunk);
    }

    /// Runs `f` with `level` installed (switching only when it is parked); no transaction refusal: writes journal under the target's key.
    pub(in crate::game) fn in_handle_level<R, E>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        unavailable: E,
        stale: E,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> Result<R, E>,
    ) -> Result<R, E> {
        let dim = match self.handle_dim(lp, level) {
            Ok(dim) => dim,
            Err(LevelReadError::Unavailable) => return Err(unavailable),
            Err(_) => return Err(stale),
        };
        if dim == lp.common.lv.dim() {
            return f(self, lp);
        }
        let Some(level_id) = LevelId::loaded(lp, self, dim) else {
            return Err(unavailable);
        };
        match self.run_in_level(lp, level_id, f) {
            Ok(r) => r,
            Err(_) => Err(unavailable),
        }
    }

    pub(in crate::game) fn level_has_water_ticket(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> bool {
        self.native_level_world(lp, level)
            .is_some_and(|world| world.water_tickets.contains(pos))
    }

    /// `ServerLevel.findClosestBiome3d`, using the same generator query as `/locate biome`.
    pub(in crate::game) fn level_find_closest_biome(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        biome: &str,
        parameters: mod_api::BiomeSearch,
    ) -> Option<mod_api::BiomeSearchResult> {
        let world = self.native_level_world(lp, level)?;
        if parameters.radius < 0
            || parameters.horizontal_step <= 0
            || parameters.vertical_step <= 0
            || world.shape.max_y() <= world.shape.min_y
        {
            return None;
        }
        let terrain = if level.dimension() == lp.common.lv.dim().key() {
            lp.common.lv.end.locator()
        } else {
            self.server
                .levels
                .0
                .home_of(level.dimension_id())
                .and_then(|l| l.common.end.locator())
        }?;
        let selector = normalized_selector(biome);
        let allowed = |name: &str| self.biome_matches(&selector, name);
        let query = sunrise_world::worldgen::generator::BiomeSearch {
            allowed: &allowed,
            origin: parameters.origin,
            radius: parameters.radius,
            horizontal: parameters.horizontal_step,
            vertical: parameters.vertical_step,
            // Resident columns are padded to the Overworld's storage span.
            // BiomeSource searches use the dimension's build range instead.
            min_y: world.shape.min_y,
            max_y: world.shape.max_y() - 1,
        };
        terrain
            .find_closest_biome(&query)
            .map(|(biome, position)| mod_api::BiomeSearchResult::new(biome, position))
    }

    /// `ServerLevel.findNearestMapStructure` without skipping known starts, through
    /// the generator search `/locate structure` runs.
    pub(in crate::game) fn level_find_nearest_structure(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        structure: &str,
        parameters: mod_api::StructureSearch,
    ) -> Option<mod_api::StructureSearchResult> {
        self.native_level_world(lp, level)?;
        // Vanilla `Level.isInWorldBoundsHorizontal` (-30_000_000..30_000_000).
        if parameters.radius < 0 || !horizontal_in_bounds(parameters.origin) {
            return None;
        }
        let terrain = if level.dimension() == lp.common.lv.dim().key() {
            lp.common.lv.end.locator()
        } else {
            self.server
                .levels
                .0
                .home_of(level.dimension_id())
                .and_then(|l| l.common.end.locator())
        }?;
        let names = self.structure_names(&normalized_selector(structure));
        terrain
            .locate(&names, parameters.origin, parameters.radius)
            .map(|(structure, position)| mod_api::StructureSearchResult::new(structure, position))
    }

    /// `StructureManager.getStructureWithPieceAt`, through the active or parked level's
    /// generator starts.
    pub(in crate::game) fn level_structures_with_piece_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        structure: &str,
    ) -> Option<Vec<String>> {
        self.native_structures_at(lp, level, pos, structure, true)
    }

    /// `StructureManager.getStructureAt`, the start's bounding box instead of a piece's.
    pub(in crate::game) fn level_structures_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        structure: &str,
    ) -> Option<Vec<String>> {
        self.native_structures_at(lp, level, pos, structure, false)
    }

    /// The structures `structure` names whose start reaches `pos` from the loaded chunk's
    /// references: inside a piece where `piece`, inside the start's box otherwise.
    fn native_structures_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        structure: &str,
        piece: bool,
    ) -> Option<Vec<String>> {
        let world = self.native_level_world(lp, level)?;
        world.chunks.get(&(pos[0] >> 4, pos[2] >> 4))?;
        let names = self.structure_names(&normalized_selector(structure));
        let active = level.dimension() == lp.common.lv.dim().key();
        let locator = || {
            if active {
                lp.common.lv.end.locator()
            } else {
                self.server
                    .levels
                    .0
                    .home_of(level.dimension_id())
                    .and_then(|l| l.common.end.locator())
            }
        };
        let wanted = |id: &str| names.iter().any(|name| name == id);
        Some(
            sunrise_gameplay_common::structures::structures_reaching_in(
                world, &locator, pos, &wanted,
            )
            .into_iter()
            .filter(|(_, in_piece)| !piece || *in_piece)
            .map(|(name, _)| name)
            .collect(),
        )
    }

    /// The authoritative server's `LevelReader.getBiome`, including parked levels.
    pub(in crate::game) fn level_biome_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<String> {
        if !self.common.is_logical_server() {
            return None;
        }
        self.native_read_biome(lp, level, pos)
    }

    /// The border of a resident server level, through the handle's lifetime check.
    fn level_border<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<&'a sunrise_level::worldborder::WorldBorder> {
        self.native_level_world(lp, level)?;
        if level.dimension() == lp.common.lv.dim().key() {
            Some(&lp.common.lv.border)
        } else {
            Some(
                &self
                    .server
                    .levels
                    .0
                    .home_of(level.dimension_id())?
                    .common
                    .border,
            )
        }
    }
    pub(in crate::game) fn level_world_border(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<[f64; 4]> {
        Some(self.level_border(lp, level)?.bounds())
    }
    /// `WorldBorder.getDamagePerBlock` and `getSafeZone` of a resident server level.
    pub(in crate::game) fn level_world_border_damage(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<(f64, f64)> {
        let border = self.level_border(lp, level)?;
        Some((border.damage_per_block, border.safe_zone))
    }
    /// `WorldBorder.getWarningBlocks` and `getWarningTime` of a resident server level.
    pub(in crate::game) fn level_world_border_warning(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<(i32, i32)> {
        let border = self.level_border(lp, level)?;
        Some((border.warning_distance, border.warning_time))
    }
    /// Whether this chunk is loaded; false on a client or for a stale handle.
    pub fn chunk_loaded(&self, lp: &crate::game::server_side::ServerTurn, chunk: ChunkRef) -> bool {
        self.is_logical_server() && self.chunk(lp, chunk.level(), chunk.pos()).is_some()
    }
    /// The status of a loaded chunk. Proto chunks are not exposed here.
    pub(in crate::game) fn chunk_status(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        chunk: ChunkRef,
    ) -> Option<ChunkStatus> {
        self.is_logical_server()
            .then(|| self.chunk(lp, chunk.level(), chunk.pos()))
            .flatten()
            .map(|_| ChunkStatus::Full)
    }
    /// A handle for chunk `pos` of an open level, loaded or not, so a mod can
    /// force an unloaded chunk. None for a stale handle, on a client, and for
    /// a chunk outside the world (`ChunkPos` past 30 million blocks).
    pub fn level_chunk_ref(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 2],
    ) -> Option<ChunkRef> {
        self.native_level_world(lp, level)?;
        chunk_in_world(pos).then_some(ChunkRef::new(level, pos))
    }
    /// `Level.getChunk(x, z)`: load or generate chunk `pos` to FULL, blocking the server tick
    /// until it is there, under a one-tick `UNKNOWN` ticket (`Game::load_full_chunk`).
    /// `Unloaded` for a stale handle, on a client, for a chunk past `ChunkPos.isValid`, and when
    /// the level's generation is paused or stopped; `Failed` when a generation it needs panicked.
    pub(in crate::game) fn level_load_chunk(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 2],
    ) -> Result<(), mod_api::ChunkLoadError> {
        if self.native_level_streaming(lp, level).is_err() {
            return Err(mod_api::ChunkLoadError::Unloaded);
        }
        let parked = (level.dimension() != lp.common.lv.dim().key()).then_some(level);
        self.load_full_chunk(lp, parked, (pos[0], pos[1]))
    }
    /// Whether `/forceload` holds the chunk (`ServerLevel.getForcedChunks`),
    /// loaded or not; a mod's own ticket on it does not count. None for a stale handle or on a client.
    pub fn chunk_forced(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        chunk: ChunkRef,
    ) -> Option<bool> {
        let [x, z] = chunk.pos();
        Some(
            self.native_level_streaming(lp, chunk.level())
                .ok()?
                .commanded()
                .contains(&(x, z)),
        )
    }
    /// `/forceload add` or `remove` of one chunk (`ServerLevel.setChunkForced`):
    /// true when the forced set changed. A forced chunk is kept loaded and
    /// entity ticking, saved with the level, and the level keeps ticking
    /// without a player. This is the world's own `/forceload` state, not a
    /// ticket the mod owns: the chunk stays forced across restarts, and after
    /// the mod is unloaded or removed, until `set_forced(false)` or
    /// `/forceload remove` clears it. A newly forced chunk loads before
    /// returning, or when streaming starts if it is still paused.
    /// False for a stale handle, on a client, outside the world, or when
    /// adding after generation has stopped.
    pub fn chunk_set_forced(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        chunk: ChunkRef,
        forced: bool,
    ) -> bool {
        if self.native_level_streaming(lp, chunk.level()).is_err() || !chunk_in_world(chunk.pos()) {
            return false;
        }
        let [x, z] = chunk.pos();
        if chunk.level().dimension() == lp.common.lv.dim().key() {
            lp.lv
                .streaming
                .set_forced_loaded(&mut lp.common.lv.world, x, z, forced)
        } else {
            self.server
                .levels
                .0
                .force_parked_chunk(chunk.level().dimension_id(), x, z, forced)
                .unwrap_or(false)
        }
    }
    fn mod_ticket_streaming_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        dim: super::Dim,
    ) -> Option<&'a mut ChunkStreamer> {
        if dim == lp.common.lv.dim() {
            Some(&mut lp.lv.streaming)
        } else {
            self.server
                .levels
                .0
                .home_mut_of(dim.id())
                .map(|l| &mut l.server.streaming)
        }
    }

    /// The mods validate the chunk tickets `dim`'s level loaded from its save,
    /// controller by controller (`LoadingValidationCallback.validateTickets`),
    /// and the survivors take hold. Tickets a mod added since the load (in
    /// `level_load`, say) are not candidates, and a controller registered
    /// without a validator keeps all of its tickets. Nothing is built while no
    /// mod listens.
    pub fn validate_mod_chunk_tickets(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: super::Dim,
    ) {
        let Some(level) = self.level(lp, dim.id()) else {
            return;
        };
        let Some(streaming) = self.mod_ticket_streaming_mut(lp, dim) else {
            return;
        };
        let loaded = streaming.take_loaded_tickets();
        if loaded.is_empty() {
            return;
        }
        #[cfg(not(any(test, feature = "test-support")))]
        let ready = self
            .server
            .ticket_activation
            .expect("startup prepared ticket activation")
            .validate(
                &mut crate::game::server_side::ServerAt {
                    g: &mut *self,
                    lp: &mut *lp,
                },
                level,
                loaded,
            );
        #[cfg(any(test, feature = "test-support"))]
        let ready = {
            let fixture_activation = mod_api::__private::game::TicketActivation::for_test_scope();
            match fixture_activation
                .as_ref()
                .or(self.server.ticket_activation)
            {
                Some(activation) => activation.validate(
                    &mut crate::game::server_side::ServerAt {
                        g: &mut *self,
                        lp: &mut *lp,
                    },
                    level,
                    loaded,
                ),
                None => loaded,
            }
        };
        if let Some(streaming) = self.mod_ticket_streaming_mut(lp, dim) {
            for ticket in ready {
                streaming.set_mod_forced(ticket, true);
            }
        }
    }
    /// The chunk ticket of `controller` for `owner` on `chunk`
    /// (`TicketController.forceChunk`): true when the controller's tickets
    /// changed. The controller must be the calling mod's own.
    /// A chunk stays forced, entity ticking and saved, and its level keeps
    /// ticking, while any ticket or `/forceload` holds it. With
    /// `natural_spawning` the chunk joins the spawning chunks (inhabited
    /// time, thunder, a spawn attempt) while it lies in the spawning area of a
    /// player (`ChunkMap.collectSpawningChunks`); the local mob cap still lets
    /// mobs spawn only with a non-spectator within 128 blocks. One
    /// owner holds a plain and a natural-spawning ticket on a chunk apart. Tickets are
    /// scoped by (controller, owner, chunk), so two owners in one chunk, or
    /// two controllers, release separately. They are saved in
    /// `data/sunrise/mod_chunk_tickets.dat` under the controller's id; when
    /// the world loads, those of a controller no loaded mod registers are
    /// discarded. False outside a mod's hook, for another mod's controller, on
    /// a client, for a chunk outside the world and for a level the server has
    /// not opened.
    pub fn chunk_set_mod_forced(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        chunk: ChunkRef,
        controller: TicketController,
        owner: mod_api::TicketOwner,
        forced: bool,
        natural_spawning: bool,
    ) -> bool {
        let Some(slot) = mod_api::__private::game::ticket_controller_slot(controller) else {
            return false;
        };
        if self.native_level_streaming(lp, chunk.level()).is_err() || !chunk_in_world(chunk.pos()) {
            return false;
        }
        let [x, z] = chunk.pos();
        let ticket = ModTicket {
            controller: slot,
            owner,
            chunk: (x, z),
            natural_spawning,
        };
        let dimension = chunk.level().dimension_id();
        let streaming = if dimension == lp.common.lv.dim().id() {
            &mut lp.lv.streaming
        } else if let Some(streaming) = self
            .server
            .levels
            .0
            .home_mut_of(dimension)
            .map(|l| &mut l.server.streaming)
        {
            streaming
        } else {
            return false;
        };
        streaming.set_mod_forced(ticket, forced)
    }
    /// Visit the tickets of the registry-issued controller, regardless of callback owner.
    pub(in crate::game) fn level_visit_mod_forced_chunks(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        controller: TicketController,
        visit: &mut dyn FnMut(TicketOwner, [i32; 2], bool) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, LevelReadError> {
        let slot = mod_api::__private::game::ticket_controller_slot(controller)
            .ok_or(LevelReadError::Unavailable)?;
        Ok(self
            .native_level_streaming(lp, level)?
            .mod_tickets()
            .of_controller(slot)
            .try_for_each(|t| visit(t.owner, [t.chunk.0, t.chunk.1], t.natural_spawning)))
    }
    /// Visit commanded tickets in `ForceLoadCommand.listForceLoad` order.
    pub(in crate::game) fn level_visit_forced_chunks(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        visit: &mut dyn FnMut([i32; 2]) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, LevelReadError> {
        Ok(self
            .native_level_streaming(lp, level)?
            .commanded_in_order()
            .map(|(x, z)| [x, z])
            .try_for_each(visit))
    }

    /// The block state ID at `pos` (`Level.getBlockState`), without formatting a string.
    /// None for a chunk that isn't loaded or a `y` outside the world. On a client, the state
    /// the server sent for a column the client holds, of its own level or a viewed one.
    pub(in crate::game) fn server_level_view_world<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<&'a World> {
        self.native_level_world(lp, level)
    }

    /// Visit the supplied state's block-local shape against the named resident level.
    pub(in crate::game) fn level_visit_block_shape(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        state: BlockStateId,
        pos: [i32; 3],
        kind: BlockShapeKind,
        visit: &mut dyn FnMut([f64; 6]) -> ControlFlow<()>,
    ) -> Option<ControlFlow<()>> {
        if !self.level_handle_current(lp, level) {
            return None;
        }
        let (world, shulkers) = if lp.common.lv.dim().key() == level.dimension() {
            (&lp.common.lv.world, &lp.lv.anims.shulkers)
        } else {
            self.server.side_parked_block_shapes(level.dimension())?
        };
        Some(self.visit_state_shape(lp, world, shulkers, state, pos, kind, visit))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn collect_level_block_shape(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        state: BlockStateId,
        pos: [i32; 3],
        kind: BlockShapeKind,
    ) -> Option<Vec<[f64; 6]>> {
        let mut boxes = Vec::new();
        let _ = self.level_visit_block_shape(lp, level, state, pos, kind, &mut |bounds| {
            boxes.push(bounds);
            ControlFlow::Continue(())
        })?;
        Some(boxes)
    }

    /// Whether `level` names the level now open under its id: the world open it was made in, and
    /// for a runtime level the open it was given. A handle of an earlier open or a level closed by
    /// server shutdown reads as stale.
    pub(in crate::game) fn server_level_handle_current(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> bool {
        self.common.native_lifecycle.epoch() == Some(level.epoch())
            && level.generation()
                == self
                    .server
                    .levels
                    .0
                    .runtime
                    .generation_of(level.dimension_id())
            && !(self.common.is_logical_server()
                && self
                    .server
                    .levels
                    .0
                    .is_shell(super::Dim::from_key(level.dimension())))
            && (!self.common.is_logical_server()
                || self
                    .server
                    .levels
                    .0
                    .incarnation(super::Dim::from_key(level.dimension()))
                    .is_some())
    }

    pub(in crate::game) fn level_handle_current(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> bool {
        self.server_level_handle_current(lp, level)
    }

    pub(in crate::game) fn server_level_datapack_set(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<std::sync::Arc<mod_api::DatapackRegistrySet>> {
        self.native_level_world(lp, level)?;
        self.common.mods.datapack_registries.clone()
    }

    /// `BlockState.isRedstoneConductor(level, pos)` of the block at `pos`. None for a stale
    /// handle, a client or an unloaded `pos`.
    pub(in crate::game) fn level_is_redstone_conductor(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        let state = self.level_block_state(lp, level, pos)?;
        Some(self.common.res.behaviours().is_redstone_conductor(state))
    }
    /// Preview a held tool's transformation without changing the block or stack. The existing
    /// block-tool hook fires with `simulated` true; listeners must not mutate the level in a
    /// simulation. The player must be live in the level in place, and the block must be loaded;
    /// parked levels cannot provide the hook's level context. A stale handle, invalid face,
    /// unavailable player or level, or no transformation returns None.
    pub(in crate::game) fn level_block_transform(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        player: PlayerRef,
        hand: Hand,
        stack: &ItemStack,
        pos: [i32; 3],
        hit: BlockHit,
    ) -> Option<BlockTransformPreview> {
        let world = self.native_level_read_world(lp, level)?;
        if level.dimension() != lp.common.lv.dim().key()
            || !world.is_loaded_at(pos[0], pos[1], pos[2])
            || !matches!(
                hit.face,
                [1, 0, 0] | [-1, 0, 0] | [0, 1, 0] | [0, -1, 0] | [0, 0, 1] | [0, 0, -1]
            )
        {
            return None;
        }
        let view = self.player_handle_view(lp, player)?;
        let (offhand, sneaking) = if self.player_in_turn(view.key()) {
            if lp.common.lv.dim().key() != level.dimension() {
                return None;
            }
            (view.common().offhand.as_ref(), self.server_acting_sneak(lp))
        } else {
            if self.player_key_row(view.key())?.dimension != level.dimension_id() {
                return None;
            }
            (
                view.items().items.offhand.as_ref(),
                view.body().presence.sneaking,
            )
        };
        let blocking = !sneaking && offhand.is_some_and(|s| self.blocks_attacks(lp, s).is_some());
        let hit = super::Hit {
            pos,
            face: hit.face,
            point: hit.point,
            inside: hit.inside,
        };
        let (state, sound, loot, durability, particle, _) = self.block_transform_in(
            lp,
            stack,
            &hit,
            super::TransformContext {
                world,
                player: Some(self.server_player_body(lp, player)?.id().get()),
                hand,
                blocking,
                simulated: true,
            },
        )?;
        use sunrise_gameplay_common::game::api_values::TryIntoApi;
        Some(BlockTransformPreview::new(
            state.try_into_api().ok()?,
            sound,
            loot,
            durability,
            particle,
        ))
    }
    /// `f` over the game's own `SignalGetter` for the handle's level, installed or parked; `None` for a stale handle or a client.
    fn native_level_signals<R>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        f: impl FnOnce(&sunrise_world::level::Signals<'_, ReadLevel<'_, 'g, ServerGame<'g>>>) -> R,
    ) -> Option<R> {
        let parts = self.handle_parts(lp, level).ok()?;
        let view = ReadLevel::new(lp, self, level, &parts.common.world);
        Some(f(&self
            .common
            .res
            .behaviours()
            .signals(&view, &parts.common.block_ticks)))
    }
    /// How strongly the block at `pos` powers the block on its `direction` side, power it
    /// conducts included (`SignalGetter.getSignal(pos, direction)`, as a block reads its
    /// neighbour `pos` that lies `direction` from it), 0 to 15. None for another level, a stale
    /// handle or a client. Takes a shared host and opens no transaction.
    pub(in crate::game) fn level_signal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        direction: Direction,
    ) -> Option<i32> {
        self.native_level_signals(lp, level, |s| s.signal(block_pos(pos), direction))
    }
    /// The strong power alone that the block at `pos` gives that way
    /// (`SignalGetter.getDirectSignal(pos, direction)`), 0 to 15. None as for `signal`.
    pub(in crate::game) fn level_direct_signal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        direction: Direction,
    ) -> Option<i32> {
        self.native_level_signals(lp, level, |s| s.direct_signal(block_pos(pos), direction))
    }
    /// The strongest strong power reaching the block at `pos` from its six neighbours
    /// (`SignalGetter.getDirectSignalTo`), 0 to 15. None as for `signal`.
    pub(in crate::game) fn level_direct_signal_to(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<i32> {
        self.native_level_signals(lp, level, |s| s.direct_signal_to(block_pos(pos)))
    }
    /// The strongest power reaching the block at `pos` from its six neighbours
    /// (`SignalGetter.getBestNeighborSignal`, what a dispenser or a piston reads), 0 to 15.
    /// None as for `signal`.
    pub(in crate::game) fn level_best_neighbor_signal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<i32> {
        self.native_level_signals(lp, level, |s| s.best_neighbor_signal(block_pos(pos)))
    }
    /// Whether any neighbour powers the block at `pos` (`SignalGetter.hasNeighborSignal`),
    /// asking no side past the first that does. False where `signal` is None.
    pub(in crate::game) fn level_has_neighbor_signal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> bool {
        self.native_level_signals(lp, level, |s| s.has_neighbor_signal(block_pos(pos)))
            .unwrap_or(false)
    }

    /// `LevelLightEngine.checkBlock` at `pos`, queued with the level's light edits: the next
    /// update asks a `dynamic_light` block's parts again (`ask_edited_light_emission`) and
    /// relights the cell, which `LightTables::differs` lets through for such a state set to
    /// itself. A check already queued there since the last ask queues nothing, as vanilla's
    /// queue is a set; journaled positions defer to commit and drop on abort. False if stale or unloaded.
    pub fn level_check_light(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> bool {
        let Ok(parts) = self.handle_parts(lp, level) else {
            return false;
        };
        let world = &parts.common.world;
        if world.carrier_fences.locks_cell(&pos)
            || !world.loaded(pos[0], pos[2])
            || !world.shape.contains_y(pos[1])
        {
            return false;
        }
        self.in_handle_level(lp, level, (), (), |game, lp| {
            let at = (pos[0], pos[1], pos[2]);
            let key = LevelKey::of(&lp.common.lv);
            let transactions = &mut game.common.transactions;
            let has_image = |frame: &sunrise_gameplay_common::game::transactions::Frame| {
                frame.levels.get(key).is_some_and(|journal| {
                    journal.blocks.contains_key(&at)
                        || journal.block_entities.contains_key(&at)
                        || journal.slots.keys().any(|(slot_at, _)| *slot_at == at)
                        || journal.energy_only.contains_key(&at)
                })
            };
            let owner = if transactions.frames.iter().any(|frame| has_image(frame)) {
                transactions.last_mut()
            } else {
                transactions.suspended.iter_mut().find_map(|stack| {
                    stack
                        .iter()
                        .any(|frame| has_image(frame))
                        .then(|| stack.last_mut().map(Box::as_mut))
                        .flatten()
                })
            };
            match owner {
                Some(frame) => {
                    frame.levels.entry(key).light_pending.insert(at);
                }
                None => game.common.queue_light_check(&mut lp.common, pos),
            }
            Ok(())
        })
        .is_ok()
    }
    /// The capability generation at `pos`, in an active or parked level. None for a stale
    /// handle, a client, an unloaded position and one outside build height.
    pub(in crate::game) fn level_capability_generation(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        [x, y, z]: [i32; 3],
    ) -> Option<u64> {
        let world = self.native_level_world(lp, level)?;
        (world.loaded(x, z) && world.shape.contains_y(y))
            .then(|| world.capability_generations.get((x, y, z)))
    }
    /// Moves the capability generation at `pos` on at once, inside a transaction too. False for a stale handle, on a client and for a position that isn't loaded.
    pub(in crate::game) fn level_invalidate_capabilities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        [x, y, z]: [i32; 3],
    ) -> bool {
        let Ok(parts) = self.handle_parts_mut(lp, level) else {
            return false;
        };
        let world = &mut parts.common.world;
        if !world.loaded(x, z) || !world.shape.contains_y(y) {
            return false;
        }
        world.capability_generations.invalidate((x, y, z));
        true
    }
    /// Register a push-invalidated `(pos_valid, session_valid)` flag pair for a `BlockCapabilityCache` at `at` on the handle's own world, when its level is open and the position loaded; inside a frame the flag is also armed on it.
    pub(in crate::game) fn level_register_capability_listener(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: mod_api::BlockSide,
    ) -> Option<(
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    )> {
        let [x, y, z] = at.pos;
        let pos = (x, y, z);
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let parts = self.handle_parts_mut(lp, at.level).ok()?;
        let world = &mut parts.common.world;
        if !world.loaded(x, z) || !world.shape.contains_y(y) {
            return None;
        }
        world.capability_generations.register_listener(pos, &flag);
        world
            .block_entities
            .register_capability_listener(pos, &flag);
        let transactions = &mut self.common.transactions;
        if let Some(frame) = transactions.last_mut() {
            frame.armed_caches.push(flag.clone());
        }
        // Attach to every suspended stack so nested suspensions still expire on an older abort.
        for stack in &mut transactions.suspended {
            if let Some(frame) = stack.last_mut() {
                frame.armed_caches.push(flag.clone());
            }
        }
        Some((flag, self.common.native_lifecycle.session_retired_flag()))
    }
    /// `LivingEntity.hasLineOfSight`'s clip between two points (collider shapes, no fluids):
    /// whether it misses. None as for `level_clip`.
    pub(in crate::game) fn level_line_of_sight(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
    ) -> Option<bool> {
        match self
            .level_clip(
                lp,
                level,
                from,
                to,
                ClipBlock::Collider,
                ClipFluid::None,
                CollisionContext::Empty,
            )
            .ok()?
        {
            ClipOutcome::Miss => Some(true),
            ClipOutcome::Hit(_) => Some(false),
            _ => None,
        }
    }
    /// Whether `level` is a current handle on the server: what the world's own data (its
    /// respawn data and maps, shared by its levels) needs.
    fn native_world_data_allowed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> bool {
        self.common.is_logical_server() && self.level_handle_current(lp, level)
    }
    /// `LevelData.getRespawnData`: the world spawn and its facing. None on a client, for a
    /// stale handle, and before the world has chosen its spawn.
    pub(in crate::game) fn level_respawn_data(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<RespawnData> {
        if !self.native_world_data_allowed(lp, level) {
            return None;
        }
        let [yaw, pitch] = self.common.level.world_spawn_angle;
        let [x, y, z] = self.common.level.world_spawn?;
        let dimension = self
            .common
            .level
            .world_spawn_dimension
            .as_deref()
            .unwrap_or("minecraft:overworld");
        Some(RespawnData {
            position: GlobalPos::new(Identifier::parse(dimension).ok()?, BlockPos::new(x, y, z)),
            yaw,
            pitch,
        })
    }
    /// `/setworldspawn`'s write (`set_world_spawn`) in the handle's level. False for a stale
    /// handle, a client, a non-finite angle and a position outside the spawnable bounds.
    pub(in crate::game) fn level_set_respawn_data(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        yaw: f32,
        pitch: f32,
    ) -> bool {
        if !self.native_world_data_allowed(lp, level)
            || !(yaw.is_finite() && pitch.is_finite())
            || self.level_in_spawnable_bounds(lp, level, pos) != Some(true)
        {
            return false;
        }
        let Some(dim) = super::Dim::try_from_id(level.dimension_id()) else {
            return false;
        };
        self.set_world_spawn(lp, dim, pos, [yaw, pitch]);
        true
    }
    /// Visit map `id`'s world-shared saved data (`ServerLevel.getMapData`).
    pub(in crate::game) fn level_visit_map_data(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        id: i32,
        visit: &mut dyn FnMut(MapState<'_>),
    ) -> Result<Option<()>, LevelReadError> {
        if !self.common.is_logical_server() {
            return Err(LevelReadError::Unavailable);
        }
        if !self.level_handle_current(lp, level) {
            return Err(LevelReadError::Stale);
        }
        Ok(self.with_map(id, |map| {
            visit(MapState {
                center: map.center,
                scale: map.scale,
                dimension: &map.dimension,
                locked: map.locked,
                tracking: map.tracking,
                unlimited: map.unlimited,
                colors: &map.colors,
            });
        }))
    }
    /// Repaint map `id` (`MapData::paint`). False for another length, a stale handle, a
    /// client, a map nothing made and a map whose pixels are all as given.
    pub(in crate::game) fn level_set_map_data(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        id: i32,
        colors: &[u8],
    ) -> bool {
        if !self.native_world_data_allowed(lp, level) {
            return false;
        }
        self.map(id)
            .and_then(|map| map.paint(colors))
            .unwrap_or(false)
    }
    /// Queue the level to be saved at the start of the next server tick. False for a stale
    /// handle and on a client.
    pub(in crate::game) fn level_request_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> bool {
        if self.native_level_world(lp, level).is_none() {
            return false;
        }
        let Some(dim) = super::Dim::try_from_id(level.dimension_id()) else {
            return false;
        };
        self.server.levels.0.request_save(dim);
        true
    }
    /// Irrevocable: runs at once; refused with `false` while an open transaction holds state it could touch. The due tick path for the block at `pos` now (`Behaviours::due_block_tick`). False too for a stale handle, a client and an unloaded or out-of-height position.
    pub(in crate::game) fn level_block_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> bool {
        let at = block_pos(pos);
        self.native_irrevocable_tick(lp, level, pos, |b, level, ticks| {
            b.due_block_tick(level, ticks, at)
        })
    }
    /// Irrevocable: runs at once; refused with `false` while an open transaction holds state it could touch. The flow step of the fluid at `pos` now (`Behaviours::scheduled_fluid_tick`, the body of a due fluid tick). False as for `level_block_tick`.
    pub(in crate::game) fn level_fluid_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> bool {
        let at = block_pos(pos);
        self.native_irrevocable_tick(lp, level, pos, |b, level, ticks| {
            b.scheduled_fluid_tick(level, ticks, at)
        })
    }
    /// `LevelRef::press_button`; see `Behaviours::press_button`.
    pub(in crate::game) fn level_press_button(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        actor: Option<mod_api::EntityRef>,
    ) -> Result<bool, mod_api::LevelWriteError> {
        self.native_use_switch(
            lp,
            level,
            pos,
            actor,
            sunrise_world::level::Behaviours::is_unpressed_button,
            |b, level, ticks, at, by| b.press_button(level, ticks, at, by),
        )
    }
    /// `LevelRef::pull_lever`; see `Behaviours::pull_lever`.
    pub(in crate::game) fn level_pull_lever(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        actor: Option<mod_api::EntityRef>,
    ) -> Result<bool, mod_api::LevelWriteError> {
        self.native_use_switch(
            lp,
            level,
            pos,
            actor,
            sunrise_world::level::Behaviours::is_lever,
            |b, level, ticks, at, by| b.pull_lever(level, ticks, at, by),
        )
    }
    /// Runs a button or lever use in the handle's level with `actor` as its game event source.
    fn native_use_switch(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        actor: Option<mod_api::EntityRef>,
        usable: fn(&sunrise_world::level::Behaviours, BlockStateId) -> bool,
        use_switch: fn(
            &sunrise_world::level::Behaviours,
            &mut sunrise_gameplay_common::game::GameLevel<'_>,
            &mut sunrise_world::level::Ticks,
            sunrise_core::position::BlockPos,
            mod_api::GameEventContext,
        ) -> bool,
    ) -> Result<bool, mod_api::LevelWriteError> {
        self.in_handle_level(
            lp,
            level,
            mod_api::LevelWriteError::Unavailable,
            mod_api::LevelWriteError::Stale,
            |game, lp| {
                if !game.native_level_write_position(lp, level, pos)? {
                    return Ok(false);
                }
                let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                if !usable(game.common.res.behaviours(), state)
                    || actor.is_some_and(|actor| game.game_event_actor_target(lp, actor).is_none())
                {
                    return Ok(false);
                }
                // The strict gate misses frames moved aside by a suspension, so look at those too.
                if game.common.transactions.open_frames().next().is_some() {
                    return Err(mod_api::LevelWriteError::Unsettled);
                }
                // The game event runs arbitrary listeners with the whole server, so no frame or commit may be open anywhere.
                game.admit_irrevocable_strict(
                    lp,
                    Some(LevelKey::of(&lp.common.lv)),
                    SharedResources::RAND_SEQUENCES.union(SharedResources::SNAPSHOT_JOURNALS),
                )
                .map_err(|_| mod_api::LevelWriteError::Unsettled)?;
                // Freeze the source now: a listener may discard it before its own event is delivered.
                let cause = match actor {
                    Some(actor) => match game.capture_game_event_cause(lp, actor) {
                        Some(cause) => Some(cause),
                        None => return Ok(false),
                    },
                    None => None,
                };
                let by = mod_api::GameEventContext {
                    source_entity: actor,
                    affected_state: None,
                };
                let mut used = false;
                game.while_suspended(lp, |game, lp| {
                    // Take the use's events inside the level access: the flush after it runs listeners that may drain the shared queue.
                    let (switched, events) = game.with_level(lp, |b, level, ticks| {
                        let queued = level.events.len();
                        let switched = use_switch(b, level, ticks, block_pos(pos), by);
                        let events = if switched {
                            level.events.split_off(queued)
                        } else {
                            Vec::new()
                        };
                        (switched, events)
                    });
                    used = switched;
                    if switched {
                        let _ = game.server_process_events(lp, events, cause);
                    }
                });
                Ok(used)
            },
        )
    }
    /// `LevelRef::switch_would_power`; see `Behaviours::powered_after_use`.
    pub(in crate::game) fn level_switch_would_power(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        switch: [i32; 3],
        target: [i32; 3],
    ) -> Result<bool, LevelReadError> {
        let parts = self.handle_parts(lp, level)?;
        let world = &parts.common.world;
        if [switch, target]
            .iter()
            .any(|&[x, y, z]| !world.loaded(x, z) || !world.shape.contains_y(y))
        {
            return Err(LevelReadError::Unavailable);
        }
        let view = ReadLevel::new(lp, self, level, world);
        Ok(self
            .common
            .res
            .behaviours()
            .powered_after_use(
                &view,
                &parts.common.block_ticks,
                block_pos(switch),
                block_pos(target),
            )
            .unwrap_or(false))
    }
    /// Runs `tick` in the handle's level, entered when it is parked, with every open frame suspended; false when a frame overlaps it.
    fn native_irrevocable_tick<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        tick: impl FnOnce(
            &sunrise_world::level::Behaviours,
            &mut sunrise_gameplay_common::game::GameLevel<'_>,
            &mut sunrise_world::level::Ticks,
        ) -> R,
    ) -> bool {
        self.in_handle_level(lp, level, (), (), |game, lp| {
            if !game.native_level_tick_allowed(lp, pos)
                || game.common.transactions.overlaps(lp.common.lv.dim())
            {
                return Err(());
            }
            game.while_suspended(lp, |game, lp| {
                game.with_level(lp, |b, level, ticks| tick(b, level, ticks));
                let _ = game.server_process_level_events(lp);
            });
            Ok(())
        })
        .is_ok()
    }
    /// Whether a mod may queue a tick at `pos` of the handle's level: `Err` for a stale handle or a client; false for a cell a carrier transfer holds, as for every mod write. Neither the height nor residency is checked here: `LevelTicks.schedule` needs only the chunk's tick container, which the queue checks.
    fn level_tick_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Result<bool, mod_api::LevelWriteError> {
        let parts = self.handle_parts(lp, level)?;
        Ok(!parts.common.world.carrier_fences.locks_cell(&pos))
    }
    /// `ScheduledTickAccess.scheduleTick(pos, block, delay, priority)` in the handle's level, installed or parked: inside a transaction the tick is queued at commit, else at once. Its delay counts from publication on the installed clock.
    pub(in crate::game) fn level_schedule_block_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        block: mod_api::BlockKey,
        delay: i32,
        priority: mod_api::TickPriority,
    ) -> Result<bool, mod_api::LevelWriteError> {
        use mod_api::LevelTicksHost as _;
        if !self.level_tick_position(lp, level, pos)? {
            return Ok(false);
        }
        if let Some(queued) =
            super::journal_level_write::JournalLevelWrite::open(lp, self, level, |host| {
                host.schedule_block_tick_with_priority(pos, block, delay, priority)
            })
        {
            return Ok(queued);
        }
        let time = self.common.level_data.game_time;
        let behaviours = self.common.res.behaviours();
        let parts = self
            .server
            .levels
            .0
            .parts_mut(lp, super::Dim::from_key(level.dimension()));
        Ok(parts.is_some_and(|parts| {
            sunrise_gameplay_common::game::api_values::schedule_block_tick(
                &mut parts.common.block_ticks,
                behaviours,
                time,
                pos,
                block,
                delay,
                priority,
            )
        }))
    }
    /// `ScheduledTickAccess.scheduleTick(pos, fluid, delay, priority)` in the handle's level, as `level_schedule_block_tick`.
    pub(in crate::game) fn level_schedule_fluid_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        fluid: mod_api::FluidKey,
        delay: i32,
        priority: mod_api::TickPriority,
    ) -> Result<bool, mod_api::LevelWriteError> {
        if !self.level_tick_position(lp, level, pos)? {
            return Ok(false);
        }
        let Some(kind) =
            sunrise_gameplay_common::game::native_world_read_common::engine_fluid_kind(fluid)
        else {
            return Ok(false);
        };
        if let Some(queued) =
            super::journal_level_write::JournalLevelWrite::open(lp, self, level, |host| {
                host.schedule_fluid_kind_tick(pos, kind, delay, priority)
            })
        {
            return Ok(queued);
        }
        let time = self.common.level_data.game_time;
        let parts = self
            .server
            .levels
            .0
            .parts_mut(lp, super::Dim::from_key(level.dimension()));
        Ok(parts.is_some_and(|parts| {
            sunrise_gameplay_common::game::api_values::schedule_fluid_tick(
                &mut parts.common.block_ticks,
                time,
                pos,
                kind,
                delay,
                priority,
            )
        }))
    }
    /// Irrevocable: runs at once; refused with `false` while an open transaction holds state it could touch. `tickChunk`'s random tick of `pos` now (`Behaviours::random_tick`). False as for `level_block_tick`.
    pub(in crate::game) fn level_block_random_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> bool {
        let at = block_pos(pos);
        self.native_irrevocable_tick(lp, level, pos, |b, level, ticks| {
            b.random_tick(level, ticks, at)
        })
    }
    /// Whether a tick may run at `pos` of the installed level: a loaded position inside the build height.
    fn native_level_tick_allowed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> bool {
        lp.common.lv.world.loaded(pos[0], pos[2]) && lp.common.lv.world.shape.contains_y(pos[1])
    }
    /// `ServerLevel.findLightningTargetAround` (`lightning_target`) for the column at `pos` of the handle's level. None for a stale handle, a client and an unloaded column.
    pub(in crate::game) fn level_lightning_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<[i32; 3]> {
        self.in_handle_level(lp, level, (), (), |game, lp| {
            game.lightning_target(lp, pos[0], pos[2]).ok_or(())
        })
        .ok()
    }
    /// The time of the level's own clock (its dimension type's `default_clock`) in ticks: what the
    /// level's sky, spawning and beds go by, and what `/time` sets there. None for a level without
    /// a default clock, a stale handle and a client.
    pub fn level_clock_time(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<i64> {
        self.native_level_read_world(lp, level)?;
        if !self.common.is_logical_server() {
            return None;
        }
        let dim = super::Dim::try_from_id(level.dimension_id())?;
        let name = self.common.dimension_type_of(dim).default_clock.as_ref()?;
        self.common.ui.clocks.total_by_name(name)
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;
