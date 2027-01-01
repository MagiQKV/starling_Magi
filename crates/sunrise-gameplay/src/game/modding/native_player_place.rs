//! Placement-state reads, placement writes and the `Block.setPlacedBy` step.
use mod_api::{
    BlockFace, BlockUpdateFlags, HookId, LevelRef, LevelWriteError, PlayerRef,
    PlayerWorldRefusal as Refusal,
};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::{
    api_values::block_state::block_listens, irrevocable_gate::SharedResources,
    native_world_read_common::block_face_direction, transactions::LevelKey,
};
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_world::{level::classes::Class, registry::BlockStateId};

/// A placement's write flags: neighbours and clients told, shapes updated unless known.
fn placement_flags(update_neighbour_shapes: bool) -> BlockUpdateFlags {
    let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
    if update_neighbour_shapes {
        flags
    } else {
        flags | BlockUpdateFlags::KNOWN_SHAPE
    }
}

impl crate::game::ServerGame<'_> {
    /// The one block write (`level_set_block`, its block entity included) with a placement's
    /// flags, then `Block.setPlacedBy` in the player's turn; nothing else of `BlockItem.place`.
    pub fn player_place_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
        face: BlockFace,
        update_neighbour_shapes: bool,
    ) -> Result<(), Refusal> {
        if !self.common.is_logical_server() {
            return Err(Refusal::Client);
        }
        if self.common.pack.assets.registry.state(state).is_none() {
            return Err(Refusal::UnknownState);
        }
        self.in_handle_level(
            lp,
            level,
            Refusal::StaleLevel,
            Refusal::StaleLevel,
            |game, lp| {
                game.validate_placement_player(lp, player)?;
                let [x, y, z] = pos;
                if !lp.common.lv.world.shape.contains_y(y)
                    || !(-30_000_000..30_000_000).contains(&x)
                    || !(-30_000_000..30_000_000).contains(&z)
                {
                    return Err(Refusal::OutOfWorld { pos });
                }
                if !lp.common.lv.world.loaded(x, z) {
                    return Err(Refusal::NotLoaded { pos });
                }
                if lp.common.lv.world.block(x, y, z) == state {
                    return Err(Refusal::Unchanged);
                }
                let flags = placement_flags(update_neighbour_shapes);
                if !game
                    .placement_allowed(lp, pos, state, Some(flags))
                    .map_err(|_| Refusal::Canceled)?
                {
                    return Err(Refusal::Fenced);
                }
                let listens = mod_api::__private::listened(HookId::EntityPlace);
                if !listens
                    && game.common.transactions.frames.is_empty()
                    && !block_listens(HookId::SetPlacedBy, state)
                {
                    if !game
                        .level_set_block(lp, level, pos, state, flags)
                        .map_err(|_| Refusal::Stale)?
                    {
                        return Err(Refusal::Unchanged);
                    }
                    return game
                        .native_as_player_handle(lp, player, |game, lp| {
                            game.run_mod_placement_callback(lp, pos, state, None);
                        })
                        .then_some(())
                        .ok_or(Refusal::Stale);
                }

                game.storage_transaction(lp, |game, lp, _| {
                    use super::journal_level_write::JournalLevelWrite;
                    game.begin_placement_capture(lp);
                    if !JournalLevelWrite::new(lp, game, level)
                        .ok_or(Refusal::StaleLevel)?
                        .write_block(pos, state, flags.bits())
                    {
                        return Err(Refusal::Unchanged);
                    }
                    let mut callback = Ok(());
                    if !game.native_as_player_handle(lp, player, |game, lp| {
                        callback = game.stage_placement_callback(lp, level, pos, state, None);
                    }) {
                        return Err(Refusal::Stale);
                    }
                    callback?;
                    if !listens {
                        return Ok(());
                    }
                    let writes = game.placement_footprint(lp);
                    let (at, placed) = writes[0];
                    let [dx, dy, dz] = block_face_direction(face).opposite().normal();
                    let against = lp.common.lv.world.block(x + dx, y + dy, z + dz);
                    let placer = game
                        .server_player_body(lp, player)
                        .ok_or(Refusal::Stale)?
                        .entity();
                    if game.placement_canceled(
                        lp,
                        Some(placer),
                        at,
                        placed,
                        against,
                        writes[1..].iter().copied(),
                    ) {
                        return Err(Refusal::Canceled);
                    }
                    let dim = game
                        .handle_dim(lp, level)
                        .map_err(|_| Refusal::StaleLevel)?;
                    if dim != lp.common.lv.dim() {
                        return Err(Refusal::OtherLevel);
                    }
                    game.validate_placement_player(lp, player)?;
                    if writes.into_iter().any(|(at, state)| {
                        !lp.common.lv.world.is_loaded_at(at.x, at.y, at.z)
                            || lp
                                .common
                                .lv
                                .world
                                .carrier_fences
                                .locks_cell(&[at.x, at.y, at.z])
                            || lp.common.lv.world.block(at.x, at.y, at.z) != state
                    }) {
                        return Err(Refusal::PlacementChanged);
                    }
                    Ok(())
                })
            },
        )
    }

    fn validate_placement_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<(), Refusal> {
        let view = self.player_handle_view(lp, player).ok_or(Refusal::Stale)?;
        let (dead, same_level) = if self.player_in_turn(view.key()) {
            (
                view.body()
                    .body
                    .motion()
                    .is_none_or(|p| p.health.health() <= 0.0),
                self.acting_in_level_in_place(lp),
            )
        } else {
            let guest = self.player_key_row(view.key()).ok_or(Refusal::Stale)?;
            if self.server.players.conn_suspended(guest.conn) {
                return Err(Refusal::Stale);
            }
            (
                view.body().death.dead,
                guest.dimension == lp.common.lv.dim().id(),
            )
        };
        if dead {
            Err(Refusal::Dead)
        } else if !same_level {
            Err(Refusal::OtherLevel)
        } else {
            Ok(())
        }
    }

    pub(in crate::game) fn publish_placement_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effect: sunrise_world::level::ticks::PlacementEffect,
    ) {
        self.with_level(lp, |b, level, ticks| {
            b.publish_placement_effect(level, ticks, effect)
        });
        let _ = self.server_process_level_events(lp);
    }

    /// Run both pieces of `Block.setPlacedBy` before offering a veto. The simulation
    /// records its ordered writes and effects; the game and Part then read those
    /// writes and use the same savepoint for any further edits.
    fn stage_placement_callback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
        stack: Option<&ItemStack>,
    ) -> Result<(), Refusal> {
        use super::journal_level_write::JournalLevelWrite;
        use sunrise_gameplay_common::game::transactions::After;
        use sunrise_world::level::ticks::PlacementOperation;
        let [x, y, z] = pos;
        let (operations, random) = self.capture_placed_by(lp, BlockPos::new(x, y, z), state);
        if (random.state(), random.cached_gaussian())
            != (
                lp.common.lv.world.random.get().state(),
                lp.common.lv.world.random.get().cached_gaussian(),
            )
        {
            self.journal_set_level_random(lp, random);
        }
        for operation in operations {
            match operation {
                PlacementOperation::Write(cell, state, flags) => {
                    if !JournalLevelWrite::new(lp, self, level)
                        .ok_or(Refusal::StaleLevel)?
                        .write_block([cell.x, cell.y, cell.z], state, flags)
                    {
                        return Err(Refusal::PlacementChanged);
                    }
                }
                PlacementOperation::Effect(effect) => {
                    self.after_commit(lp, After::PlacementEffect(Box::new(effect)));
                }
            }
        }
        self.set_placed_by(lp, pos, None, stack)
            .map_err(|_| Refusal::PlacementChanged)
    }

    /// A chosen state written as a placement writes it, then `Block.setPlacedBy`, with no
    /// player: the write and the extra halves are those of `player_place_block`. `Ok(false)`
    /// when the write was refused or changed nothing.
    pub fn level_place_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
        update_neighbour_shapes: bool,
    ) -> Result<bool, LevelWriteError> {
        let flags = placement_flags(update_neighbour_shapes);
        if !self.native_level_write_position(lp, level, pos)?
            || lp.common.lv.world.block(pos[0], pos[1], pos[2]) == state
            || !self.placement_allowed(lp, pos, state, Some(flags))?
        {
            return Ok(false);
        }
        if !self.level_set_block(lp, level, pos, state, flags)? {
            return Ok(false);
        }
        self.run_mod_placement_callback(lp, pos, state, None);
        Ok(true)
    }
    /// `Block.setPlacedBy` of a block already standing at `pos`, with no placer. Its stack
    /// is consulted, not placed: the caller has already loaded any block entity data.
    pub(in crate::game) fn level_set_placed_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        stack: Option<&ItemStack>,
    ) -> Result<bool, LevelWriteError> {
        if !self.native_level_write_position(lp, level, pos)? {
            return Ok(false);
        }
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if !self.placement_allowed(lp, pos, state, None)? {
            return Ok(false);
        }
        self.run_mod_placement_callback(lp, pos, state, stack);
        Ok(true)
    }

    fn placement_allowed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
        write_flags: Option<BlockUpdateFlags>,
    ) -> Result<bool, LevelWriteError> {
        if lp.common.lv.world.carrier_fences.has_locked_cells() {
            let at = BlockPos::new(pos[0], pos[1], pos[2]);
            if lp.common.lv.world.carrier_fences.locks_cell(&pos)
                || self
                    .preview_set_placed_by(lp, at, state, write_flags.map(|flags| flags.bits()))
                    .keys()
                    .any(|p| {
                        lp.common
                            .lv
                            .world
                            .carrier_fences
                            .locks_cell(&[p.x, p.y, p.z])
                    })
            {
                return Ok(false);
            }
        }
        if self.wither_spawn_pattern(lp, pos, state).is_some()
            && self
                .admit_irrevocable_strict(
                    lp,
                    Some(LevelKey::of(&lp.common.lv)),
                    SharedResources::RAND_SEQUENCES.union(SharedResources::SNAPSHOT_JOURNALS),
                )
                .is_err()
        {
            return Err(LevelWriteError::Unsettled);
        }
        Ok(true)
    }

    /// Chosen-state mod placements did not run the simulation's block-item placement.
    /// Apply its state-only callbacks before the same game-level step used by an item.
    fn run_mod_placement_callback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        expected: BlockStateId,
        stack: Option<&ItemStack>,
    ) {
        let [x, y, z] = pos;
        let placed = lp.common.lv.world.block(x, y, z);
        let behaviours = self.common.res.behaviours();
        if behaviours.block(placed) != behaviours.block(expected) {
            return;
        }
        if self.captures_placement(LevelKey::of(&lp.common.lv)) {
            if let Some(level) = self.level(lp, lp.common.lv.dim().id()) {
                let _ = self.stage_placement_callback(lp, level, pos, placed, stack);
            }
            return;
        }
        self.with_level(lp, |b, level, ticks| {
            b.set_placed_by_state(level, ticks, BlockPos::new(x, y, z), placed);
        });
        let _ = self.set_placed_by(lp, pos, None, stack);
        let _ = self.server_process_level_events(lp);
    }

    /// The game-level part of `Block.setPlacedBy`, once the state-only part has run.
    /// A supplied player is already the acting player. A supplied stack is read only.
    pub(in crate::game) fn set_placed_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        placer: Option<PlayerRef>,
        stack: Option<&ItemStack>,
    ) -> sunrise_game_data::Result<()> {
        let [x, y, z] = pos;
        let key = (x, y, z);
        let placed = lp.common.lv.world.block(x, y, z);
        if self.common.res.behaviours().data(placed).is(Class::Jukebox) {
            if let Some(stack) = stack {
                self.jukebox_placed(lp, pos, stack);
            }
        } else {
            match lp.common.lv.world.block_entities.get(&key) {
                Some(BlockEntity::CommandBlock(_)) => self.command_block_placed(lp, key, stack),
                // StructureBlock.createdBy accepts any living placer; this route's placers are players.
                Some(BlockEntity::StructureBlock(_)) if placer.is_some() => {
                    self.structure_block_placed(lp, key)
                }
                // The sign editor is a ServerPlayer side effect, not a block-state or NBT write.
                Some(BlockEntity::Sign(sign))
                    if placer.is_some()
                        && !sign.waxed
                        && sign.front.has_editable_text()
                        && !self.fake_blocks(lp, mod_api::FakeEffect::Menu) =>
                {
                    self.server_request_sign_editor(lp, key, true);
                }
                _ => {}
            }
        }
        self.check_wither_spawn(lp, pos)?;
        if self.common.is_logical_server()
            && block_listens(HookId::SetPlacedBy, placed)
            && let Some(level) = self.level(lp, lp.common.lv.dim().id())
        {
            let placer = match placer {
                Some(player) => Some(
                    self.server_player_body(lp, player)
                        .ok_or("placer has no body")?
                        .entity(),
                ),
                None => None,
            };
            self.native_set_placed_by(lp, level, pos, placed, placer, stack);
        }
        Ok(())
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::remote::dry_level::DryLevelGameExt1 as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
