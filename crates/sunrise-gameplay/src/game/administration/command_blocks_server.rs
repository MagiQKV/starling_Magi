//! Server-side command-block execution, ticks, chaining, and edit packet handling.
use super::command_blocks_common::Pos;
use super::commands::execute::Source;
use sunrise_core::position::BlockPos;
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::command_blocks::{
    CommandBlockEdit, CommandBlockTransition, command_block_mut, conditional, facing_step,
    facing_yaw, mark_condition_met, offset, set_powered,
};
use sunrise_gameplay_common::game::{
    journal_level_effects::PendingWrite,
    transactions::{After, LevelKey, TransactionsGameExt as _},
};
use sunrise_items::items::ItemStack;
use sunrise_level::command_block::{self, CommandBlock, Mode};
use sunrise_protocol::packets::play::{self, Clientbound as C};
use {
    sunrise_core::nbt::Tag,
    sunrise_world::{chunk::BlockState, level::flags},
};

impl crate::game::ServerGame<'_> {
    /// `Commands.performPrefixedCommand` for a `BaseCommandBlock` at game master level.
    pub(in crate::game::server_side) fn run_as_game_master(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        command: &str,
        source: Source,
    ) -> i32 {
        // performPrefixedCommand: a leading slash is allowed.
        let line = command.strip_prefix('/').unwrap_or(command).to_owned();
        let outer = self.server.cmds.0.results.replace(Vec::new());
        let origin = source.clone();
        let ran = self.with_source_permission(2, |g| {
            g.with_source(lp, source, |g, lp| g.run_command(lp, &line))
        });
        if let Err(refused) = ran {
            let previous = self.server.command_source.replace(origin);
            self.command_failure(lp, refused.command_error().message);
            self.server.command_source = previous;
        }
        let results = std::mem::replace(&mut self.server.cmds.0.results, outer).unwrap_or_default();
        results.iter().filter(|(success, _)| *success).count() as i32
    }

    pub(in crate::game::server_side) fn schedule_command_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        if self.captures_placement(LevelKey::of(&lp.common.lv)) {
            let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
            let block = self.res.behaviours().block(state);
            self.after_commit(
                lp,
                After::LevelWrite(Box::new(PendingWrite::BlockTick(
                    lp.common.lv.dim(),
                    at,
                    block,
                    1,
                    sunrise_core::ticks::TickPriority::Normal,
                ))),
            );
        } else {
            self.with_level(lp, |b, level, ticks| b.schedule_tick(level, ticks, at, 1));
        }
    }

    /// `isAutomatic` of the command block at `pos`, before new data loads.
    pub(in crate::game::server_side) fn command_block_auto(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> bool {
        self.common
            .command_block(&lp.common, pos)
            .is_some_and(|c| c.auto)
    }

    /// `CommandBlockEntity.loadAdditional`: schedule first tick when turning automatic.
    pub(in crate::game::server_side) fn command_block_loaded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        was_auto: bool,
    ) {
        let Some(c) = self.common.command_block(&lp.common, pos) else {
            return;
        };
        let (auto, powered) = (c.auto, c.powered);
        let mode = self
            .common
            .block_state_at(&lp.common, pos)
            .and_then(|s| Mode::of_block(&s.name));
        if !was_auto && auto && !powered && mode.is_some_and(|m| m != Mode::Sequence) {
            self.schedule_command_block_tick(lp, pos);
        }
    }

    /// `CommandBlockEntity.scheduleTick`.
    pub(in crate::game::server_side) fn schedule_command_block_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        mark_condition_met(
            &mut lp.common.lv.world,
            self.common.pack.assets.registry,
            pos,
        );
        self.schedule_command_block(lp, pos);
    }

    pub(in crate::game::server_side) fn update_output_signal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        self.with_level(lp, |b, level, ticks| {
            b.update_neighbour_for_output_signal(level, ticks, at)
        });
    }

    /// `CommandBlock.setPlacedBy`: apply default flags unless item carried block entity data.
    pub(in crate::game) fn command_block_placed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        stack: Option<&ItemStack>,
    ) {
        let defaults = !stack.is_some_and(|stack| {
            stack.carries_component(
                self.items().get(&stack.item),
                sunrise_sim::block_entity_item::BLOCK_ENTITY_DATA,
            )
        });
        let feedback = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SEND_COMMAND_FEEDBACK);
        let Some(name) = self
            .common
            .block_state_at(&lp.common, pos)
            .map(|s| s.name.as_str())
        else {
            return;
        };
        let saved = |c: &CommandBlock| (c.track_output, c.auto, c.powered, c.condition_met);
        let before = self.common.command_block(&lp.common, pos).map(saved);
        let staged = self.captures_placement(LevelKey::of(&lp.common.lv));
        if staged {
            self.journal_block_entity(lp, pos);
        }
        let auto = command_block::automatic_block(name);
        if defaults && let Some(c) = command_block_mut(&mut lp.common.lv.world, pos) {
            c.track_output = feedback;
            c.auto = auto;
        }
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        let signal = self.with_level(lp, |b, level, ticks| {
            b.has_neighbor_signal(level, ticks, at)
        });
        let registry = self.common.pack.assets.registry;
        if let Some((was, auto)) = set_powered(&mut lp.common.lv.world, registry, pos, signal)
            && signal
            && !was
            && !auto
            && !command_block::automatic_block(name)
        {
            self.schedule_command_block(lp, pos);
        }
        if self.common.command_block(&lp.common, pos).map(saved) != before {
            let chunk = (pos.0 >> 4, pos.2 >> 4);
            if staged {
                self.journal_chunk_save(lp, chunk);
            } else {
                lp.common.lv.world.modified.insert(chunk);
            }
        }
    }

    /// `CommandBlock.tick`.
    pub fn command_block_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
    ) {
        let key = (pos.x, pos.y, pos.z);
        let Some(state) = self.common.block_state_at(&lp.common, key) else {
            return;
        };
        let Some(mode) = Mode::of_block(&state.name) else {
            return;
        };
        let Some(was_met) = self
            .common
            .command_block(&lp.common, key)
            .map(|c| c.condition_met)
        else {
            return;
        };
        if mode == Mode::Auto {
            mark_condition_met(
                &mut lp.common.lv.world,
                self.common.pack.assets.registry,
                key,
            );
        }
        match command_block::tick_action(mode, was_met, conditional(state)) {
            Some(true) => self.command_block_execute(lp, key, state),
            Some(false) => {
                if let Some(c) = command_block_mut(&mut lp.common.lv.world, key) {
                    c.success_count = 0;
                }
            }
            None => {}
        }
        if let Some(c) = self.common.command_block(&lp.common, key)
            && command_block::repeats(mode, c.powered, c.auto)
        {
            self.schedule_command_block(lp, key);
        }
        self.update_output_signal(lp, key);
    }

    /// `CommandBlock.execute`: run the block's command, then the chain in front.
    pub(in crate::game::server_side) fn command_block_execute(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        state: &BlockState,
    ) {
        let has_command = self
            .common
            .command_block(&lp.common, pos)
            .is_some_and(|c| !c.command.is_empty());
        if has_command {
            self.perform_command_block(lp, pos);
        } else if let Some(c) = command_block_mut(&mut lp.common.lv.world, pos) {
            c.success_count = 0;
        }
        self.execute_chain(lp, pos, facing_step(state));
    }

    /// `CommandBlock.executeChain`: run chain command blocks in front up to the sequence limit.
    pub(in crate::game::server_side) fn execute_chain(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        start: Pos,
        mut step: [i32; 3],
    ) {
        let registry = self.common.pack.assets.registry;
        let limit = self
            .common
            .ui
            .rules
            .int_at(sunrise_game_data::gamerules::vanilla::MAX_COMMAND_SEQUENCE_LENGTH);
        let mut remaining = limit;
        let mut pos = start;
        while remaining > 0 {
            remaining -= 1;
            pos = offset(pos, step);
            let Some(state) = self.common.block_state_at(&lp.common, pos) else {
                break;
            };
            if Mode::of_block(&state.name) != Some(Mode::Sequence) {
                break;
            }
            let Some(c) = self.common.command_block(&lp.common, pos) else {
                break;
            };
            if c.powered || c.auto {
                if mark_condition_met(&mut lp.common.lv.world, registry, pos) {
                    if !self.perform_command_block(lp, pos) {
                        break;
                    }
                    self.update_output_signal(lp, pos);
                } else if conditional(state)
                    && let Some(c) = command_block_mut(&mut lp.common.lv.world, pos)
                {
                    c.success_count = 0;
                }
            }
            step = facing_step(state);
        }
        if remaining <= 0 {
            log::warn!(
                "Command Block chain tried to execute more than {} steps!",
                limit.max(0)
            );
        }
    }

    /// `BaseCommandBlock.performCommand`: runs the block's command at game master level.
    pub(in crate::game::server_side) fn perform_command_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> bool {
        let game_time = self.level_data.game_time;
        let Some(c) = command_block_mut(&mut lp.common.lv.world, pos) else {
            return false;
        };
        if c.last_execution == game_time {
            return false;
        }
        if c.command.eq_ignore_ascii_case("Searge") {
            c.last_output = Some(Text::literal("#itzlipofutzli"));
            c.success_count = 1;
            return true;
        }
        c.success_count = 0;
        let command = c.command.clone();
        if self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::COMMAND_BLOCKS_WORK)
            && !command.is_empty()
        {
            if let Some(c) = command_block_mut(&mut lp.common.lv.world, pos) {
                c.last_output = None;
            }
            let Some(state) = self.common.block_state_at(&lp.common, pos) else {
                return false;
            };
            let here = self.installed_level_id(lp);
            let source = Source {
                entity: None,
                pos: [
                    f64::from(pos.0) + 0.5,
                    f64::from(pos.1) + 0.5,
                    f64::from(pos.2) + 0.5,
                ],
                rot: [facing_yaw(state), 0.0],
                eyes: false,
                silent: false,
                store: None,
                level: here,
                origin: here,
                origin_player: false,
                native_output: None,
                teleport_level: None,
                block: Some(pos),
                cart: None,
            };
            let successes = self.run_as_game_master(lp, &command, source);
            if let Some(c) = command_block_mut(&mut lp.common.lv.world, pos) {
                c.success_count = successes;
            }
        }
        if let Some(c) = command_block_mut(&mut lp.common.lv.world, pos) {
            c.last_execution = if c.update_last_execution {
                game_time
            } else {
                -1
            };
        }
        true
    }

    /// `CloseableCommandBlockSource.sendSystemMessage`: stamp and store the block's last output.
    pub(in crate::game::server_side) fn command_block_output(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        format: impl FnOnce(Text) -> Text,
    ) {
        if let Some(c) = command_block_mut(&mut lp.common.lv.world, pos)
            && c.track_output
        {
            let time = chrono::Local::now().format("[%H:%M:%S] ").to_string();
            c.last_output = Some(format(Text::literal(time)));
        }
    }

    /// `CommandSourceStack.sendSuccess` for a command block.
    pub(in crate::game::server_side) fn command_block_success(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        message: Text,
    ) {
        if self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SEND_COMMAND_FEEDBACK)
        {
            self.command_block_output(lp, pos, |timestamp| timestamp.append(message));
        }
    }

    /// `ServerGamePacketListenerImpl.handleSetCommandBlock` for a guest.
    pub(in crate::game::server_side) fn lan_set_command_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: play::SetCommandBlock,
    ) {
        let Some(g) = self.command_guest_read(lp, conn) else {
            return;
        };
        let allowed = g.mode.abilities.instabuild && g.mode.permission >= 2;
        let edit = CommandBlockEdit {
            pos: (p.pos[0], p.pos[1], p.pos[2]),
            command: p.command,
            track_output: p.flags & 1 != 0,
            mode: Mode::from_ordinal(p.mode),
            conditional: p.flags & 2 != 0,
            auto: p.flags & 4 != 0,
        };
        // The confirmation (`advMode.setCommand.success`) is the editing player's alone.
        self.as_player_messaged(lp, conn, |game, lp| {
            if allowed {
                game.apply_command_block(lp, &edit);
            } else {
                game.server_system_message(lp, Text::translate("advMode.notAllowed", &[]));
            }
        });
    }

    /// `ServerPlayer.openCommandBlock`: send BlockEntityData and OPEN_COMMAND_BLOCK_CHANNEL.
    pub(in crate::game::server_side) fn lan_open_command_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        pos: Pos,
    ) {
        if !self
            .command_guest_read(lp, conn)
            .is_some_and(|g| g.mode.abilities.instabuild && g.mode.permission >= 2)
        {
            return;
        }
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(block) = self.common.command_block(&lp.common, pos) else {
            return;
        };
        let tag = Tag::compound(block.save());
        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2).0;
        let Some(kind) = host.hub.encoder.entity_type(state) else {
            return;
        };
        host.hub.send_to(
            conn,
            &C::BlockEntityData(play::BlockEntityData {
                pos: [pos.0, pos.1, pos.2],
                kind,
                tag,
            }),
        );
        host.hub.send_to(
            conn,
            &C::CustomPayload(sunrise_protocol::packets::configuration::CustomPayload {
                channel: sunrise_sim::lan::data::OPEN_COMMAND_BLOCK_CHANNEL.into(),
                data: sunrise_sim::lan::data::encode_open_command_block([pos.0, pos.1, pos.2]),
            }),
        );
    }

    /// What `handleSetCommandBlock` does once the player may edit the block.
    pub fn apply_command_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        s: &CommandBlockEdit,
    ) {
        let pos = s.pos;
        let registry = self.common.pack.assets.registry;
        let Some(current) = self.common.block_state_at(&lp.common, pos) else {
            return;
        };
        let Some(old_mode) = Mode::of_block(&current.name) else {
            return;
        };
        if self.common.command_block(&lp.common, pos).is_none() {
            return;
        }
        // The mode is the block, the conditional flag its state; the block entity stays.
        let mut wanted = current.clone();
        wanted.name = s.mode.block().to_owned();
        wanted
            .properties
            .insert("conditional".into(), s.conditional.to_string());
        if let Ok(id) = registry.resolve(&wanted)
            && wanted != *current
        {
            let old = lp.common.lv.world.block(pos.0, pos.1, pos.2);
            let (lease, entity) = lp.common.lv.world.block_entities.take(&pos).unzip();
            let at = BlockPos::new(pos.0, pos.1, pos.2);
            let lease = self.with_level(lp, |b, level, ticks| {
                level.command_block_transition = lease.map(|lease| CommandBlockTransition {
                    lease,
                    old,
                    new: id,
                    available: old_mode != s.mode,
                });
                b.set_block(level, ticks, at, id, flags::UPDATE_CLIENTS);
                level
                    .command_block_transition
                    .take()
                    .map(|change| change.lease)
            });
            if let Some((lease, entity)) = lease.zip(entity) {
                lp.common.lv.world.block_entities.put(lease, entity);
            }
            let _ = self.server_process_level_events(lp);
        }
        let command = s.command.clone();
        let Some(c) = command_block_mut(&mut lp.common.lv.world, pos) else {
            return;
        };
        c.set_command(&command);
        c.track_output = s.track_output;
        if !s.track_output {
            c.last_output = None;
        }
        // CommandBlockEntity.setAutomatic, then onModeSwitch.
        let (was_auto, powered) = (c.auto, c.powered);
        c.auto = s.auto;
        if !was_auto && s.auto && !powered && s.mode != Mode::Sequence {
            self.schedule_command_block_tick(lp, pos);
        }
        if old_mode != s.mode && s.mode == Mode::Auto && (powered || s.auto) {
            self.schedule_command_block_tick(lp, pos);
        }
        if !command.is_empty() {
            let key = if self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::COMMAND_BLOCKS_WORK)
            {
                "advMode.setCommand.success"
            } else {
                "advMode.setCommand.disabled"
            };
            self.server_system_message(lp, Text::translate(key, &[Text::literal(command)]));
        }
        // `BaseCommandBlock.onUpdated`: save and notify clients and comparators.
        self.mark_block_entity_updated(lp, pos);
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

#[cfg(test)]
mod mode_switch_tests {
    use super::*;
    use sunrise_level::containers::BlockEntity;

    #[test]
    #[ignore = "daily"]
    fn mode_switch_preserves_command_entity_output_and_state() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.with_turn(|game, lp| {
                let pos = (1, 64, 1);
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let old = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:command_block")
                    .unwrap();
                lp.common.lv.world.set(pos.0, pos.1, pos.2, old).unwrap();
                let mut command = CommandBlock::default();
                command.set_command("say preserved");
                command.powered = true;
                command.last_output = Some(Text::literal("previous output"));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(pos, BlockEntity::CommandBlock(Box::new(command)));
                for (mode, conditional) in [
                    (Mode::Sequence, false),
                    (Mode::Auto, false),
                    (Mode::Redstone, false),
                    (Mode::Redstone, true),
                ] {
                    game.apply_command_block(
                        lp,
                        &CommandBlockEdit {
                            pos,
                            command: "say updated".into(),
                            track_output: true,
                            mode,
                            conditional,
                            auto: false,
                        },
                    );
                    let entity = game
                        .common
                        .command_block(&lp.common, pos)
                        .expect("state change kept the instance");
                    assert_eq!(entity.command, "say updated");
                    assert_eq!(entity.last_output_string(), "previous output");
                    assert!(entity.powered);
                    assert_eq!(
                        game.common.block_state_at(&lp.common, pos).unwrap().name,
                        mode.block()
                    );
                    assert_eq!(
                        game.common
                            .block_state_at(&lp.common, pos)
                            .unwrap()
                            .properties["conditional"],
                        conditional.to_string()
                    );
                }
            });
        });
    }
}
